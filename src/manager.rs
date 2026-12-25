//! 模型资产管理、帧预算调度与设备 Reset 生命周期协调

use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use cubism_sys::CubismCoreApi;
use d3d9_renderer::{load_model_texture, Live2DRenderer, ModelTexture};
use live2d_runtime::{Live2DModel, ModelLoadOptions};
use windows_sys::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};

use crate::abi::{log_error, log_info, log_warn};
use crate::config::{GlobalConfig, ModelMountConfig};
use crate::dds_index::{fnv1a_64, parse_dds_dimensions, DdsIndex, DdsTarget};
use crate::proxy_texture::Live2DProxyTexture;

// 热路径原子变量：供 SetTexture / Draw* 零锁读写，避免在 120FPS 渲染循环加锁
pub static CURRENT_FRAME: AtomicU64 = AtomicU64::new(0);
pub static CURRENT_TEX0_PROXY: AtomicUsize = AtomicUsize::new(0);
static ACTIVE_PROXY_COUNT: AtomicUsize = AtomicUsize::new(0);
static VERBOSE_ENABLED: AtomicBool = AtomicBool::new(false);
static TRACE_MEM_COUNT: AtomicU32 = AtomicU32::new(0);
static TRACE_CHARA_COUNT: AtomicU32 = AtomicU32::new(0);
static TRACE_FILE_COUNT: AtomicU32 = AtomicU32::new(0);

static MANAGER: OnceLock<Mutex<Live2DManager>> = OnceLock::new();

struct LoadedAsset {
    model: Live2DModel,
    textures: Vec<ModelTexture>,
    last_updated_frame: u64,
    last_active_sec: f64,
}

pub struct Live2DManager {
    pub global: GlobalConfig,
    pub res_root: PathBuf,
    pub mounts: Vec<ModelMountConfig>,
    pub dds_index: DdsIndex,
    core: Option<Arc<CubismCoreApi>>,
    assets: Vec<Option<LoadedAsset>>,
    proxies: Vec<usize>,
    renderer: Live2DRenderer,
    last_present_sec: f64,
    last_gc_sec: f64,
}

unsafe impl Send for Live2DManager {}

impl Live2DManager {
    fn new(
        global: GlobalConfig,
        res_root: PathBuf,
        mounts: Vec<ModelMountConfig>,
        dds_index: DdsIndex,
        core: Option<Arc<CubismCoreApi>>,
    ) -> Self {
        let count = mounts.len();
        let mut assets = Vec::with_capacity(count);
        for _ in 0..count {
            assets.push(None);
        }
        Self {
            global,
            res_root,
            mounts,
            dds_index,
            core,
            assets,
            proxies: Vec::new(),
            renderer: Live2DRenderer::new(),
            last_present_sec: 0.0,
            last_gc_sec: 0.0,
        }
    }

    /// 懒加载对应挂载项的模型与贴图（失败返回错误，由调用方回退原版静态 DDS）
    unsafe fn ensure_asset_loaded(
        &mut self,
        device: *mut c_void,
        mount_index: usize,
        now_sec: f64,
    ) -> Result<&mut LoadedAsset, String> {
        if self.assets[mount_index].is_none() {
            let core = self
                .core
                .as_ref()
                .ok_or_else(|| "Live2DCubismCore.dll 未加载".to_owned())?
                .clone();
            let cfg = &self.mounts[mount_index];
            let opts = ModelLoadOptions {
                motion_override: cfg.motion.clone(),
                motion_group: cfg.motion_group.clone(),
                expression_override: cfg.expression.clone(),
            };
            let model = Live2DModel::load(core, &cfg.model_json_path, &opts)?;
            let mut textures = Vec::with_capacity(model.texture_paths.len());
            for tp in &model.texture_paths {
                textures.push(load_model_texture(device, tp, cfg.max_texture_size)?);
            }
            log_info(&format!(
                "已加载 Live2D 模型 '{}' (drawables={}, tex={})",
                cfg.name,
                model.drawable_count(),
                textures.len()
            ));
            self.assets[mount_index] = Some(LoadedAsset {
                model,
                textures,
                last_updated_frame: 0,
                last_active_sec: now_sec,
            });
        }
        let asset = self.assets[mount_index].as_mut().unwrap();
        asset.last_active_sec = now_sec;
        Ok(asset)
    }
}

pub fn init_manager(
    game_root: &Path,
    mods_dir: &Path,
    global: GlobalConfig,
    res_root: PathBuf,
    mut mounts: Vec<ModelMountConfig>,
) -> usize {
    let core_candidates = [
        res_root.join("runtime").join("Live2DCubismCore.dll"),
        res_root.join("Live2DCubismCore.dll"),
        mods_dir.join("Live2DCubismCore.dll"),
    ];
    let mut core = None;
    for cand in &core_candidates {
        if cand.is_file() {
            match CubismCoreApi::load_from_path(cand) {
                Ok(api) => {
                    let (maj, min, pat) = api.version();
                    log_info(&format!(
                        "已加载 Live2DCubismCore v{maj}.{min}.{pat} ({})",
                        cand.display()
                    ));
                    core = Some(Arc::new(api));
                    break;
                }
                Err(err) => {
                    log_error(&format!("加载 {} 失败: {err}", cand.display()));
                }
            }
        }
    }
    if core.is_none() {
        log_warn(&format!(
            "未找到 x86 Live2DCubismCore.dll，请放置于 {}",
            core_candidates[0].display()
        ));
    }

    VERBOSE_ENABLED.store(global.verbose, Ordering::Release);
    // 先扫描本地真实包与 ID、动态分配无冲突的虚拟 Axxx 包和合并排序包，再把 ddsImage 纳入索引
    let extra_dds_roots =
        crate::virtual_pack::prepare_and_mount_packs(game_root, &res_root, &mut mounts);
    let dds_index = DdsIndex::build(game_root, &extra_dds_roots, &mounts);
    let indexed = dds_index.len();
    log_info(&format!(
        "发现 {} 个 Live2D 挂载模型，已索引 {} 张目标 DDS",
        mounts.len(),
        indexed
    ));
    if global.verbose {
        for entry in dds_index.entries() {
            log_info(&format!(
                "  索引目标: {} ({}x{}, ddsImage={:06}, hash={:016X})",
                entry.file_name, entry.width, entry.height, entry.dds_image_id, entry.hash
            ));
        }
    }

    let mgr = Live2DManager::new(global, res_root, mounts, dds_index, core);
    let _ = MANAGER.set(Mutex::new(mgr));
    indexed
}

pub fn trace_memory_dds_call(bytes: &[u8]) {
    if !VERBOSE_ENABLED.load(Ordering::Relaxed) {
        return;
    }
    let Some((w, h)) = parse_dds_dimensions(bytes) else {
        return;
    };
    let total = TRACE_MEM_COUNT.fetch_add(1, Ordering::Relaxed);
    if total == 0 {
        let hash = fnv1a_64(&bytes[128..]);
        log_info(&format!(
            "[trace] 首次 MemEx 调用: {}x{} len={} payload_hash={hash:016X}",
            w,
            h,
            bytes.len()
        ));
    }
    if matches!((w, h), (1080, 1080) | (512, 512) | (128, 128)) {
        let cn = TRACE_CHARA_COUNT.fetch_add(1, Ordering::Relaxed);
        if cn < 20 {
            let hash = fnv1a_64(&bytes[128..]);
            log_info(&format!(
                "[trace] 角色尺寸 MemEx #{cn}: {}x{} len={} payload_hash={hash:016X}",
                w,
                h,
                bytes.len()
            ));
        }
    }
}

pub fn trace_file_dds_call(path: &str) {
    if !VERBOSE_ENABLED.load(Ordering::Relaxed) {
        return;
    }
    let n = TRACE_FILE_COUNT.fetch_add(1, Ordering::Relaxed);
    if n < 20 || path.to_ascii_lowercase().contains("character") {
        log_info(&format!("[trace] FileExA #{n}: {path}"));
    }
}

pub fn match_dds_memory(bytes: &[u8]) -> Option<DdsTarget> {
    let lock = MANAGER.get()?.lock().ok()?;
    lock.dds_index.match_memory(bytes).cloned()
}

pub fn match_dds_file(path: &str) -> Option<DdsTarget> {
    let lock = MANAGER.get()?.lock().ok()?;
    lock.dds_index.match_file_path(path).cloned()
}

/// 为命中的目标 DDS 创建 Live2DProxyTexture 并预加载模型资产
pub unsafe fn create_replacement_proxy(
    device: *mut c_void,
    target: &DdsTarget,
) -> Option<*mut c_void> {
    let mut mgr = MANAGER.get()?.lock().ok()?;
    if !mgr.global.enabled || mgr.core.is_none() {
        return None;
    }
    let now = now_secs();
    if let Err(err) = mgr.ensure_asset_loaded(device, target.mount_index, now) {
        log_warn(&format!(
            "挂载 '{}' 加载失败，回退原图: {err}",
            mgr.mounts[target.mount_index].name
        ));
        return None;
    }

    let proxy = match Live2DProxyTexture::create(
        device,
        target.mount_index,
        target.size_index,
        target.width,
        target.height,
    ) {
        Ok(p) => p,
        Err(hr) => {
            log_warn(&format!(
                "创建 TargetRT({}x{}) 失败 hr=0x{hr:08X}，回退原图",
                target.width, target.height
            ));
            return None;
        }
    };

    mgr.proxies.push(proxy as usize);
    ACTIVE_PROXY_COUNT.store(mgr.proxies.len(), Ordering::Release);
    if mgr.global.verbose {
        log_info(&format!(
            "已接管 {} ({}x{}) -> Live2D '{}'",
            target.file_name, target.width, target.height, mgr.mounts[target.mount_index].name
        ));
    }
    Some(proxy as *mut c_void)
}

/// 代理纹理被游戏 Release 归零时移除注册表并清理当前绑定缓存，防止悬空访问
pub fn on_proxy_destroyed(proxy: *mut Live2DProxyTexture) {
    let addr = proxy as usize;
    let _ = CURRENT_TEX0_PROXY.compare_exchange(addr, 0, Ordering::AcqRel, Ordering::Relaxed);
    if let Some(m) = MANAGER.get() {
        if let Ok(mut mgr) = m.lock() {
            mgr.proxies.retain(|&p| p != addr);
            ACTIVE_PROXY_COUNT.store(mgr.proxies.len(), Ordering::Release);
        }
    }
}

/// AppleChu Present 回调：按可见性与帧时间预算零回读刷新所有活跃 Live2D 纹理
pub unsafe extern "C" fn on_present(device: *mut c_void) {
    let frame = CURRENT_FRAME.fetch_add(1, Ordering::Relaxed) + 1;
    // 确保 d3dx9 钩子与设备钩子在延迟加载场景下也能补挂
    crate::hooks::ensure_runtime_hooks(device);

    if ACTIVE_PROXY_COUNT.load(Ordering::Acquire) == 0 || device.is_null() {
        return;
    }

    let Some(lock) = MANAGER.get() else {
        return;
    };
    let Ok(mut mgr) = lock.lock() else {
        return;
    };
    if !mgr.global.enabled || mgr.proxies.is_empty() {
        return;
    }

    let now = now_secs();
    let dt = if mgr.last_present_sec > 0.0 {
        ((now - mgr.last_present_sec) as f32).clamp(0.0, 0.05)
    } else {
        1.0 / 60.0
    };
    mgr.last_present_sec = now;

    // 筛选本帧需要刷新的活跃代理（首帧优先，其次最近 3 帧内被绑定过且达到 FPS 间隔）
    let mut due: Vec<(*const Live2DProxyTexture, bool)> = Vec::new();
    for &addr in &mgr.proxies {
        let proxy = &*(addr as *const Live2DProxyTexture);
        if proxy.inner_rt().is_null() {
            continue;
        }
        let is_initial = proxy.needs_initial_render.load(Ordering::Acquire);
        let seen = proxy.last_seen_frame.load(Ordering::Relaxed);
        let visible_recently = seen > 0 && frame.saturating_sub(seen) <= 3;
        if !is_initial && !visible_recently {
            continue;
        }
        let fps = mgr.mounts[proxy.mount_index].fps;
        if !is_initial && fps > 0 {
            let min_interval = 1.0 / (fps as f64);
            if now - proxy.last_render_sec() < min_interval {
                continue;
            }
        }
        due.push((proxy as *const Live2DProxyTexture, is_initial));
    }

    if !due.is_empty() {
        // 大立绘与首帧优先渲染，确保帧预算吃紧时先保视觉核心
        due.sort_by_key(|(p, init)| (!*init, (**p).size_index));

        let batch_start = now_secs();
        let budget_sec = (mgr.global.frame_budget_ms / 1000.0).max(0.0005);

        let guard = match mgr.renderer.begin_batch(device) {
            Ok(g) => g,
            Err(err) => {
                if mgr.global.verbose {
                    log_warn(&format!("begin_batch 失败: {err}"));
                }
                return;
            }
        };

        for (i, (proxy_ptr, is_initial)) in due.into_iter().enumerate() {
            // 至少完成第 1 个任务；后续非首帧任务超出帧预算则顺延下一帧防掉帧
            if i > 0 && !is_initial && (now_secs() - batch_start) >= budget_sec {
                break;
            }
            let proxy = &*proxy_ptr;
            let mount_idx = proxy.mount_index;
            if mgr.ensure_asset_loaded(device, mount_idx, now).is_err() {
                continue;
            }
            let framing = mgr.mounts[mount_idx].framing_for_size(proxy.width);
            let target_rt = proxy.inner_rt();
            let width = proxy.width;
            let height = proxy.height;

            // 同角色多张尺寸（1080/512/128）每帧只执行一次姿态与物理更新
            let Live2DManager {
                assets, renderer, ..
            } = &mut *mgr;
            if let Some(asset) = assets[mount_idx].as_mut() {
                if asset.last_updated_frame != frame {
                    asset.model.update(dt);
                    asset.last_updated_frame = frame;
                }
                asset.last_active_sec = now;

                match renderer.render_model_to_rt(
                    device,
                    &asset.model,
                    &asset.textures,
                    target_rt,
                    width,
                    height,
                    framing,
                ) {
                    Ok(()) => {
                        if is_initial && VERBOSE_ENABLED.load(Ordering::Relaxed) {
                            log_info(&format!(
                                "首帧 GPU 渲染完成 ({}x{}, mount={mount_idx})",
                                width, height
                            ));
                        }
                        proxy.needs_initial_render.store(false, Ordering::Release);
                        proxy.set_last_render_sec(now);
                    }
                    Err(err) => {
                        log_warn(&format!(
                            "GPU 渲染失败 ({}x{}, mount={mount_idx}): {err}",
                            width, height
                        ));
                    }
                }
            }
        }
        drop(guard);
    }

    // 每 5 秒检查一次空闲模型，及时释放 32 位进程内存与显存
    if mgr.global.idle_unload_secs > 0.0 && now - mgr.last_gc_sec >= 5.0 {
        mgr.last_gc_sec = now;
        let idle_limit = mgr.global.idle_unload_secs;
        for idx in 0..mgr.assets.len() {
            let should_unload = mgr.assets[idx]
                .as_ref()
                .is_some_and(|a| now - a.last_active_sec > idle_limit);
            if should_unload {
                mgr.assets[idx] = None;
                if mgr.global.verbose {
                    log_info(&format!("已卸载空闲模型 '{}'", mgr.mounts[idx].name));
                }
            }
        }
    }
}

/// AppleChu Reset 回调：phase=0 释放全部 POOL_DEFAULT 资源，phase=1 重建
pub unsafe extern "C" fn on_reset(device: *mut c_void, phase: u32) {
    let Some(lock) = MANAGER.get() else {
        return;
    };
    let Ok(mut mgr) = lock.lock() else {
        return;
    };
    if phase == 0 {
        mgr.renderer.on_device_lost();
        for &addr in &mgr.proxies {
            let proxy = &*(addr as *const Live2DProxyTexture);
            proxy.release_inner_rt();
        }
        log_info("D3D9 Reset 前已释放全部 Live2D 渲染目标");
    } else if phase == 1 && !device.is_null() {
        for &addr in &mgr.proxies {
            let proxy = &*(addr as *const Live2DProxyTexture);
            if let Err(hr) = proxy.recreate_inner_rt(device) {
                log_warn(&format!(
                    "Reset 后重建 TargetRT({}x{}) 失败 hr=0x{hr:08X}",
                    proxy.width, proxy.height
                ));
            }
        }
        log_info("D3D9 Reset 后已重建 Live2D 渲染目标");
    }
}

pub unsafe fn shutdown_manager() {
    CURRENT_TEX0_PROXY.store(0, Ordering::SeqCst);
    if let Some(lock) = MANAGER.get() {
        if let Ok(mut mgr) = lock.lock() {
            mgr.renderer.shutdown();
            for slot in &mut mgr.assets {
                *slot = None;
            }
        }
    }
}

pub fn now_secs() -> f64 {
    static FREQ: AtomicU64 = AtomicU64::new(0);
    unsafe {
        let mut freq = FREQ.load(Ordering::Relaxed);
        if freq == 0 {
            let mut f = 0i64;
            QueryPerformanceFrequency(&mut f);
            freq = f.max(1) as u64;
            FREQ.store(freq, Ordering::Relaxed);
        }
        let mut now = 0i64;
        QueryPerformanceCounter(&mut now);
        (now as f64) / (freq as f64)
    }
}
