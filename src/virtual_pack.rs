//! 独立新建角色的虚拟 Option 包构建、冲突规避与 AppleChu VFS 挂载
//!
//! 启动时扫描游戏本体 `data\A000` 与本地真实 `option\A*` 的包名及角色/立绘/作品 ID，
//! 动态分配不与本地真实文件冲突的 `option\Axxx`（严格排除 `A000` 与 `A001`），
//! 在模型目录 `.pack\` 与合并排序目录 `.sort_pack\` 生成资源并经 AppleChu 虚拟挂载，
//! 全程不触碰游戏真实 `option\` 目录

use std::collections::{HashMap, HashSet};
use std::ffi::{c_char, CString};
use std::fs;
use std::path::{Path, PathBuf};

use crate::abi::{host_api, log_info, log_warn};
use crate::config::{CharacterSpec, ModelMountConfig};
use crate::dds_gen::{encode_png_file_to_dxt5_dds, make_unique_placeholder_dds};

const MOUNT_OPTION_PACK_SERVICE: &[u8] = b"applechu.vfs.mount_option_pack\0";
const SLOT_SIZES: [(u8, u32, u32); 3] = [(0, 1080, 1080), (1, 512, 512), (2, 128, 128)];
const AUTO_CHARA_ID_BASE: u32 = 500_010;
const DEFAULT_WORKS_ID: u32 = 9_900;

type MountOptionPackFn = unsafe extern "C" fn(*const c_char, *const c_char) -> i32;

/// 本地真实资源占用清单，用于避免虚拟包名与角色/立绘/作品 ID 撞上已有游戏文件
#[derive(Debug, Default)]
pub struct LocalAssetInventory {
    pub occupied_packs: HashSet<String>,
    pub highest_real_num: u32,
    pub occupied_chara_ids: HashSet<u32>,
    pub occupied_dds_ids: HashSet<u32>,
    pub occupied_works_ids: HashSet<u32>,
}

impl LocalAssetInventory {
    pub fn scan(game_root: &Path) -> Self {
        let mut inv = Self::default();
        // A000 与 A001 始终列入黑名单，绝不分配也绝不挂载
        inv.occupied_packs.insert("A000".to_owned());
        inv.occupied_packs.insert("A001".to_owned());
        inv.highest_real_num = 1;

        let data_a000 = game_root.join("data").join("A000");
        if data_a000.is_dir() {
            inv.scan_pack_contents(&data_a000);
        }

        let option_dir = game_root.join("option");
        if let Ok(rd) = fs::read_dir(&option_dir) {
            for entry in rd.flatten() {
                let path = entry.path();
                if !path.is_dir() {
                    continue;
                }
                let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
                    continue;
                };
                let upper = name.to_ascii_uppercase();
                inv.occupied_packs.insert(upper.clone());
                if let Some(num) = parse_numeric_axxx(&upper) {
                    inv.highest_real_num = inv.highest_real_num.max(num);
                }
                inv.scan_pack_contents(&path);
            }
        }
        inv
    }

    fn scan_pack_contents(&mut self, pack_root: &Path) {
        scan_numeric_subdirs(
            &pack_root.join("chara"),
            "chara",
            &mut self.occupied_chara_ids,
        );
        scan_numeric_subdirs(
            &pack_root.join("ddsImage"),
            "ddsImage",
            &mut self.occupied_dds_ids,
        );
        scan_numeric_subdirs(
            &pack_root.join("charaWorks"),
            "charaWorks",
            &mut self.occupied_works_ids,
        );
    }

    pub fn is_chara_or_dds_occupied(&self, id: u32) -> bool {
        self.occupied_chara_ids.contains(&id) || self.occupied_dds_ids.contains(&id)
    }
}

/// 为所有独立新建角色动态分配无冲突的 `Axxx` 虚拟包与 ID，并挂载到 AppleChu VFS
pub fn prepare_and_mount_packs(
    game_root: &Path,
    res_root: &Path,
    mounts: &mut [ModelMountConfig],
) -> Vec<PathBuf> {
    let has_any_character = mounts.iter().any(|m| m.character.is_some());
    if !has_any_character {
        return Vec::new();
    }

    let inventory = LocalAssetInventory::scan(game_root);
    let mut used_packs = inventory.occupied_packs.clone();
    let mut claimed_chara_ids: HashSet<u32> = HashSet::new();
    let mut shared_works_ids: HashMap<String, u32> = HashMap::new();

    let mut extra_dds_roots = Vec::new();
    let mut custom_works_ids = Vec::new();
    let mut custom_chara_ids = Vec::new();
    let mount_fn = resolve_mount_service();
    let mut warned_missing_service = false;

    for mount in mounts.iter_mut() {
        let Some(chara) = mount.character.as_ref() else {
            continue;
        };
        let pack_dir = mount.model_dir.join(".pack");

        // 1. 解析角色 ID（显式配置若与本地冲突则跳过，绝不覆盖原版；省略时复用已有或自动分配空闲 ID）
        let Some(chara_id) = resolve_character_id(
            &mount.name,
            chara.id,
            &pack_dir,
            &inventory,
            &mut claimed_chara_ids,
        ) else {
            continue;
        };
        mount.target.dds_image_id = Some(chara_id);

        // 2. 解析作品分组 ID（命中本地已有分组时不生成 CharaWorks.xml，避免覆盖原版分组）
        let (works_id, write_works_xml) = resolve_works_id(
            chara.works_id,
            &chara.works_name,
            &inventory,
            &mut shared_works_ids,
        );

        // 3. 动态分配不与 A000/A001 及本地真实 option\A* 冲突的 Axxx 包名
        let pack_name = allocate_model_pack_name(
            &mount.name,
            chara.pack_name.as_deref(),
            &mut used_packs,
            inventory.highest_real_num,
        );

        match ensure_pack_files(
            &mount.model_dir,
            &pack_dir,
            chara,
            chara_id,
            works_id,
            write_works_xml,
        ) {
            Ok(dds_root) => {
                extra_dds_roots.push(dds_root);
                if write_works_xml && !custom_works_ids.contains(&works_id) {
                    custom_works_ids.push(works_id);
                }
                if !custom_chara_ids.contains(&chara_id) {
                    custom_chara_ids.push(chara_id);
                }
                if let Some(f) = mount_fn {
                    mount_single_pack(f, &pack_name, &pack_dir, &mount.name);
                } else if !warned_missing_service {
                    warned_missing_service = true;
                    log_warn(
                        "AppleChu 未提供 applechu.vfs.mount_option_pack 服务，请更新 winhttp.dll 以启用独立角色虚拟挂载",
                    );
                }
            }
            Err(err) => {
                log_warn(&format!(
                    "生成模型 '{}' 独立角色包失败，已跳过: {err}",
                    mount.name
                ));
            }
        }
    }

    // 4. 在字典序高于所有已有包的动态空闲 Axxx 槽位挂载合并排序表，确保自定义分组直接显示在选人界面
    if !custom_works_ids.is_empty() || !custom_chara_ids.is_empty() {
        let sort_pack_name = allocate_sort_pack_name(&mut used_packs);
        let sort_pack_dir = res_root.join(".sort_pack");
        match build_merged_sort_pack(
            game_root,
            &sort_pack_dir,
            &custom_works_ids,
            &custom_chara_ids,
        ) {
            Ok(()) => {
                if let Some(f) = mount_fn {
                    mount_single_pack(f, &sort_pack_name, &sort_pack_dir, "sort_index");
                }
            }
            Err(err) => {
                log_warn(&format!(
                    "生成合并排序表虚拟包 {sort_pack_name} 失败: {err}"
                ));
            }
        }
    }
    extra_dds_roots
}

fn resolve_character_id(
    model_name: &str,
    requested: Option<u32>,
    pack_dir: &Path,
    inventory: &LocalAssetInventory,
    claimed: &mut HashSet<u32>,
) -> Option<u32> {
    if let Some(id) = requested.filter(|&v| v > 0) {
        if inventory.is_chara_or_dds_occupied(id) {
            log_warn(&format!(
                "模型 '{model_name}' 的角色 ID {id} 与本地真实 chara/ddsImage 冲突，已跳过挂载以避免覆盖原版"
            ));
            return None;
        }
        if !claimed.insert(id) {
            log_warn(&format!(
                "模型 '{model_name}' 的角色 ID {id} 与其他 Live2D 模型重复，已跳过挂载"
            ));
            return None;
        }
        return Some(id);
    }

    // 未显式指定 ID 时优先复用 .pack\ 内已有且无冲突的角色 ID，保证多次重启存档 ID 稳定
    if let Some(existing_id) = find_existing_pack_chara_id(pack_dir) {
        if !inventory.is_chara_or_dds_occupied(existing_id) && claimed.insert(existing_id) {
            return Some(existing_id);
        }
    }

    let mut cand = AUTO_CHARA_ID_BASE;
    while cand < 999_990 {
        if !inventory.is_chara_or_dds_occupied(cand) && claimed.insert(cand) {
            return Some(cand);
        }
        cand += 10;
    }
    log_warn(&format!("模型 '{model_name}' 未找到可用的空闲角色 ID"));
    None
}

fn find_existing_pack_chara_id(pack_dir: &Path) -> Option<u32> {
    let mut ids = HashSet::new();
    scan_numeric_subdirs(&pack_dir.join("chara"), "chara", &mut ids);
    ids.into_iter().min()
}

fn resolve_works_id(
    requested: Option<u32>,
    works_name: &str,
    inventory: &LocalAssetInventory,
    shared_by_name: &mut HashMap<String, u32>,
) -> (u32, bool) {
    if let Some(wid) = requested.filter(|&v| v > 0) {
        // 目标 works_id 若已存在于本地游戏数据中，仅引用不生成 CharaWorks.xml，避免覆盖原版分组
        let is_new = !inventory.occupied_works_ids.contains(&wid);
        return (wid, is_new);
    }

    let key = works_name.trim().to_ascii_lowercase();
    if let Some(&wid) = shared_by_name.get(&key) {
        return (wid, true);
    }

    let mut chosen = None;
    for cand in std::iter::once(DEFAULT_WORKS_ID)
        .chain((9800..=9899).rev())
        .chain((8000..=8999).rev())
        .chain(10_000..=99_999)
    {
        if !inventory.occupied_works_ids.contains(&cand)
            && !shared_by_name.values().any(|&v| v == cand)
        {
            chosen = Some(cand);
            break;
        }
    }
    let wid = chosen.unwrap_or(DEFAULT_WORKS_ID);
    shared_by_name.insert(key, wid);
    (wid, true)
}

/// 动态分配不与 A000/A001 及本地真实包冲突的 4 字符 Axxx 包名（不再写死 A9xx）
pub fn allocate_model_pack_name(
    model_name: &str,
    requested: Option<&str>,
    used_packs: &mut HashSet<String>,
    highest_real_num: u32,
) -> String {
    if let Some(raw) = requested.map(str::trim).filter(|s| !s.is_empty()) {
        let upper = raw.to_ascii_uppercase();
        if is_valid_axxx(&upper) && !used_packs.contains(&upper) {
            used_packs.insert(upper.clone());
            return upper;
        }
        log_warn(&format!(
            "模型 '{model_name}' 指定的包名 {raw} 不可用或与本地真实包/保留包冲突，已自动重新分配空闲 Axxx"
        ));
    }

    // 优先紧跟本地最高数字包之后顺延（如本机最大 A189 则分配 A190），再回绕填补 A002.. 空缺
    let start = highest_real_num.saturating_add(1).clamp(2, 998);
    for num in (start..=998).chain(2..start) {
        let cand = format!("A{num:03}");
        if used_packs.insert(cand.clone()) {
            return cand;
        }
    }
    // 若 A002..A998 全满，利用游戏 A??? 允许字母后缀的特性回退至 AL01..AL99
    for num in 1..=99 {
        let cand = format!("AL{num:02}");
        if used_packs.insert(cand.clone()) {
            return cand;
        }
    }
    "AL00".to_owned()
}

/// 为合并排序表动态选择字典序严格高于所有已有包的空闲 Axxx，保证排序表不被前置包覆盖
pub fn allocate_sort_pack_name(used_packs: &mut HashSet<String>) -> String {
    let max_axxx = used_packs
        .iter()
        .filter(|name| name.len() == 4 && name.starts_with('A'))
        .max()
        .cloned()
        .unwrap_or_else(|| "A001".to_owned());

    let start_num = parse_numeric_axxx(&max_axxx)
        .map_or(2, |n| n.saturating_add(1))
        .max(2);
    for num in start_num..=999 {
        let cand = format!("A{num:03}");
        if cand > max_axxx && used_packs.insert(cand.clone()) {
            return cand;
        }
    }
    // 若本地或模型包已占用到 A999，自动使用字典序更大的 AZ01..AZ99（游戏 A??? 扫描兼容非数字后缀）
    for num in 1..=99 {
        let cand = format!("AZ{num:02}");
        if cand > max_axxx && used_packs.insert(cand.clone()) {
            return cand;
        }
    }
    "AZZZ".to_owned()
}

fn is_valid_axxx(upper: &str) -> bool {
    upper.len() == 4
        && upper.starts_with('A')
        && upper != "A000"
        && upper != "A001"
        && upper.bytes().all(|b| b.is_ascii_alphanumeric())
}

fn parse_numeric_axxx(upper: &str) -> Option<u32> {
    let rest = upper.strip_prefix('A')?;
    if rest.len() == 3 && rest.bytes().all(|b| b.is_ascii_digit()) {
        rest.parse::<u32>().ok()
    } else {
        None
    }
}

fn scan_numeric_subdirs(parent: &Path, prefix: &str, out: &mut HashSet<u32>) {
    let Ok(rd) = fs::read_dir(parent) else {
        return;
    };
    let prefix_lower = prefix.to_ascii_lowercase();
    for entry in rd.flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        let lower = name.to_ascii_lowercase();
        if let Some(rest) = lower.strip_prefix(&prefix_lower) {
            if let Ok(id) = rest.parse::<u32>() {
                out.insert(id);
            }
        }
    }
}

/// 基于游戏本体/现有 option 的最新排序表，将新增 works_id 与 chara_id 插入头部生成虚拟排序包
pub fn build_merged_sort_pack(
    game_root: &Path,
    sort_pack_dir: &Path,
    works_ids: &[u32],
    chara_ids: &[u32],
) -> Result<(), String> {
    let works_dir = sort_pack_dir.join("charaWorks");
    let chara_dir = sort_pack_dir.join("chara");
    fs::create_dir_all(&works_dir).map_err(|e| format!("创建排序包 charaWorks 目录失败: {e}"))?;
    fs::create_dir_all(&chara_dir).map_err(|e| format!("创建排序包 chara 目录失败: {e}"))?;

    fs::write(
        sort_pack_dir.join("data.conf"),
        render_data_conf().as_bytes(),
    )
    .map_err(|e| format!("写入排序包 data.conf 失败: {e}"))?;

    for rel in ["charaWorks\\WorksSort.xml", "charaWorks\\WorksNameSort.xml"] {
        if let Some(base_xml) = read_latest_sort_xml(game_root, rel) {
            if let Some(merged) = insert_sort_ids_at_front(&base_xml, works_ids) {
                fs::write(sort_pack_dir.join(rel), merged.as_bytes())
                    .map_err(|e| format!("写入 {rel} 失败: {e}"))?;
            }
        }
    }

    let chara_sort_rel = "chara\\CharaSort.xml";
    if let Some(base_xml) = read_latest_sort_xml(game_root, chara_sort_rel) {
        if let Some(merged) = insert_sort_ids_at_front(&base_xml, chara_ids) {
            fs::write(sort_pack_dir.join(chara_sort_rel), merged.as_bytes())
                .map_err(|e| format!("写入 {chara_sort_rel} 失败: {e}"))?;
        }
    }

    Ok(())
}

fn read_latest_sort_xml(game_root: &Path, rel_path: &str) -> Option<String> {
    let option_dir = game_root.join("option");
    if let Ok(rd) = fs::read_dir(&option_dir) {
        let mut packs: Vec<PathBuf> = rd
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.is_dir())
            .collect();
        packs.sort();
        for pack in packs.into_iter().rev() {
            let cand = pack.join(rel_path);
            if cand.is_file() {
                if let Ok(text) = fs::read_to_string(&cand) {
                    return Some(text);
                }
            }
        }
    }
    let base = game_root.join("data").join("A000").join(rel_path);
    fs::read_to_string(&base).ok()
}

/// 将缺失的 ID 节点插入 `<SortList>` 头部，让自定义分组和角色排在最前且不破坏原版列表
pub fn insert_sort_ids_at_front(xml: &str, ids: &[u32]) -> Option<String> {
    let tag = "<SortList>";
    let pos = xml.find(tag)? + tag.len();
    let mut additions = String::new();
    for &id in ids {
        let needle = format!("<id>{id}</id>");
        if xml.contains(&needle) {
            continue;
        }
        additions.push_str(&format!(
            "\r\n    <StringID>\r\n      <id>{id}</id>\r\n      <str />\r\n      <data />\r\n    </StringID>"
        ));
    }
    if additions.is_empty() {
        return Some(xml.to_owned());
    }
    let mut out = String::with_capacity(xml.len() + additions.len());
    out.push_str(&xml[..pos]);
    out.push_str(&additions);
    out.push_str(&xml[pos..]);
    Some(out)
}

fn resolve_mount_service() -> Option<MountOptionPackFn> {
    let api = host_api()?;
    let get_service = api.get_service?;
    let ptr = unsafe { get_service(MOUNT_OPTION_PACK_SERVICE.as_ptr().cast()) };
    if ptr.is_null() {
        return None;
    }
    Some(unsafe { std::mem::transmute::<*mut std::ffi::c_void, MountOptionPackFn>(ptr) })
}

fn mount_single_pack(
    mount_fn: MountOptionPackFn,
    pack_name: &str,
    pack_dir: &Path,
    model_name: &str,
) {
    let Ok(c_pack) = CString::new(pack_name) else {
        return;
    };
    let Ok(c_dir) = CString::new(pack_dir.to_string_lossy().as_ref()) else {
        return;
    };
    let rc = unsafe { mount_fn(c_pack.as_ptr(), c_dir.as_ptr()) };
    if rc == 0 {
        log_info(&format!(
            "已挂载独立 Live2D 角色包 {pack_name} ('{model_name}') -> {}",
            pack_dir.display()
        ));
    } else {
        log_warn(&format!(
            "挂载虚拟角色包 {pack_name} ('{model_name}') 失败 rc={rc}"
        ));
    }
}

/// 生成 `.pack\` 内缺失的 data.conf / XML / DDS；已存在文件保持不动以尊重用户手工修改
pub fn ensure_pack_files(
    model_dir: &Path,
    pack_dir: &Path,
    chara: &CharacterSpec,
    id: u32,
    works_id: u32,
    write_works_xml: bool,
) -> Result<PathBuf, String> {
    let base = id / 10;
    let var = id % 10;

    let chara_dir = pack_dir.join("chara").join(format!("chara{id:06}"));
    let dds_root = pack_dir.join("ddsImage");
    let dds_dir = dds_root.join(format!("ddsImage{id:06}"));

    fs::create_dir_all(&chara_dir).map_err(|e| format!("创建 chara 目录失败: {e}"))?;
    fs::create_dir_all(&dds_dir).map_err(|e| format!("创建 ddsImage 目录失败: {e}"))?;

    write_if_missing(&pack_dir.join("data.conf"), render_data_conf().as_bytes())?;
    if write_works_xml {
        let works_dir = pack_dir
            .join("charaWorks")
            .join(format!("charaWorks{works_id:06}"));
        fs::create_dir_all(&works_dir).map_err(|e| format!("创建 charaWorks 目录失败: {e}"))?;
        write_if_missing(
            &works_dir.join("CharaWorks.xml"),
            render_chara_works_xml(chara, works_id).as_bytes(),
        )?;
    }
    write_if_missing(
        &chara_dir.join("Chara.xml"),
        render_chara_xml(chara, id, works_id, base, var).as_bytes(),
    )?;
    write_if_missing(
        &dds_dir.join("DDSImage.xml"),
        render_dds_image_xml(id, base, var).as_bytes(),
    )?;

    let custom_pngs = [
        chara.custom_body_png.as_deref(),
        chara.custom_card_png.as_deref(),
        chara.custom_avatar_png.as_deref(),
    ];

    for (size_idx, w, h) in SLOT_SIZES {
        let dds_name = format!("CHU_UI_Character_{base:04}_{var:02}_{size_idx:02}.dds");
        let dds_path = dds_dir.join(dds_name);

        if let Some(png_rel) = custom_pngs[size_idx as usize].filter(|s| !s.is_empty()) {
            let png_path = resolve_rel_path(model_dir, png_rel);
            if png_path.is_file() {
                if needs_png_rebuild(&png_path, &dds_path) {
                    let encoded = encode_png_file_to_dxt5_dds(&png_path, w, h)?;
                    fs::write(&dds_path, encoded)
                        .map_err(|e| format!("写入自定义 DDS 失败 {}: {e}", dds_path.display()))?;
                }
                continue;
            }
            log_warn(&format!(
                "找不到自定义图片 {}，回退为占位 DDS",
                png_path.display()
            ));
        }

        if !dds_path.is_file() {
            let placeholder = make_unique_placeholder_dds(id, size_idx, w, h);
            fs::write(&dds_path, placeholder)
                .map_err(|e| format!("写入占位 DDS 失败 {}: {e}", dds_path.display()))?;
        }
    }

    Ok(dds_root)
}

fn resolve_rel_path(model_dir: &Path, rel: &str) -> PathBuf {
    let p = Path::new(rel);
    if p.is_absolute() {
        p.to_path_buf()
    } else {
        model_dir.join(p)
    }
}

fn needs_png_rebuild(png_path: &Path, dds_path: &Path) -> bool {
    let Ok(dds_meta) = fs::metadata(dds_path) else {
        return true;
    };
    let Ok(png_meta) = fs::metadata(png_path) else {
        return false;
    };
    match (png_meta.modified(), dds_meta.modified()) {
        (Ok(png_t), Ok(dds_t)) => png_t > dds_t,
        _ => false,
    }
}

fn write_if_missing(path: &Path, bytes: &[u8]) -> Result<(), String> {
    if path.is_file() {
        return Ok(());
    }
    fs::write(path, bytes).map_err(|e| format!("写入 {} 失败: {e}", path.display()))
}

fn render_data_conf() -> String {
    "[Version]\r\nName = CHUNITHM\r\nVerMajor   = 2\r\nVerMinor   = 50\r\nVerRelease = 1\r\n"
        .to_owned()
}

fn render_chara_works_xml(chara: &CharacterSpec, works_id: u32) -> String {
    let works_name = xml_escape(&chara.works_name);
    let works_sort = xml_escape(
        chara
            .works_sort_name
            .as_deref()
            .filter(|s| !s.is_empty())
            .unwrap_or(&chara.works_name),
    );
    format!(
        "<?xml version=\"1.0\" encoding=\"utf-8\"?>\r\n\
<CharaWorksData xmlns:xsd=\"http://www.w3.org/2001/XMLSchema\" xmlns:xsi=\"http://www.w3.org/2001/XMLSchema-instance\">\r\n\
  <dataName>charaWorks{works_id:06}</dataName>\r\n\
  <releaseTagName>\r\n\
    <id>0</id>\r\n\
    <str>v1 1.00.00</str>\r\n\
    <data />\r\n\
  </releaseTagName>\r\n\
  <netOpenName>\r\n\
    <id>2900</id>\r\n\
    <str>v2_50 00_0</str>\r\n\
    <data />\r\n\
  </netOpenName>\r\n\
  <name>\r\n\
    <id>{works_id}</id>\r\n\
    <str>{works_name}</str>\r\n\
    <data />\r\n\
  </name>\r\n\
  <sortName>{works_sort}</sortName>\r\n\
  <priority>0</priority>\r\n\
  <ranks />\r\n\
</CharaWorksData>"
    )
}

fn render_chara_xml(chara: &CharacterSpec, id: u32, works_id: u32, base: u32, var: u32) -> String {
    let name = xml_escape(&chara.name);
    let sort_name = xml_escape(
        chara
            .sort_name
            .as_deref()
            .filter(|s| !s.is_empty())
            .unwrap_or(&chara.name),
    );
    let works_name = xml_escape(&chara.works_name);
    let illustrator = xml_escape(&chara.illustrator);

    let mut add_images = String::new();
    for idx in 1..=9 {
        add_images.push_str(&format!(
            "  <addImages{idx}>\r\n\
    <changeImg>false</changeImg>\r\n\
    <charaName>\r\n\
      <id>-1</id>\r\n\
      <str>Invalid</str>\r\n\
      <data />\r\n\
    </charaName>\r\n\
    <image>\r\n\
      <id>-1</id>\r\n\
      <str>Invalid</str>\r\n\
      <data />\r\n\
    </image>\r\n\
    <rank>1</rank>\r\n\
  </addImages{idx}>\r\n"
        ));
    }

    format!(
        "<?xml version=\"1.0\" encoding=\"utf-8\"?>\r\n\
<CharaData xmlns:xsd=\"http://www.w3.org/2001/XMLSchema\" xmlns:xsi=\"http://www.w3.org/2001/XMLSchema-instance\">\r\n\
  <dataName>chara{id:06}</dataName>\r\n\
  <releaseTagName>\r\n\
    <id>0</id>\r\n\
    <str>v1 1.00.00</str>\r\n\
    <data />\r\n\
  </releaseTagName>\r\n\
  <netOpenName>\r\n\
    <id>2900</id>\r\n\
    <str>v2_50 00_0</str>\r\n\
    <data />\r\n\
  </netOpenName>\r\n\
  <disableFlag>false</disableFlag>\r\n\
  <name>\r\n\
    <id>{id}</id>\r\n\
    <str>{name}</str>\r\n\
    <data />\r\n\
  </name>\r\n\
  <explainText />\r\n\
  <sortName>{sort_name}</sortName>\r\n\
  <works>\r\n\
    <id>{works_id}</id>\r\n\
    <str>{works_name}</str>\r\n\
    <data />\r\n\
  </works>\r\n\
  <illustratorName>\r\n\
    <id>1</id>\r\n\
    <str>{illustrator}</str>\r\n\
    <data />\r\n\
  </illustratorName>\r\n\
  <defaultHave>true</defaultHave>\r\n\
  <rareType>0</rareType>\r\n\
  <normCondition>\r\n\
    <conditions />\r\n\
  </normCondition>\r\n\
  <ranking>true</ranking>\r\n\
  <defaultImages>\r\n\
    <id>{id}</id>\r\n\
    <str>chara{base:04}_{var:02}</str>\r\n\
    <data />\r\n\
  </defaultImages>\r\n\
{add_images}\
  <priority>0</priority>\r\n\
  <ranks>\r\n\
    <CharaRankData>\r\n\
      <index>25</index>\r\n\
      <type>1</type>\r\n\
      <rewardSkillSeed>\r\n\
        <rewardSkillSeed>\r\n\
          <id>61000101</id>\r\n\
          <str>【OTHER】限界突破の証×1</str>\r\n\
          <data />\r\n\
        </rewardSkillSeed>\r\n\
      </rewardSkillSeed>\r\n\
      <text>\r\n\
        <flavorTxtFile>\r\n\
          <path />\r\n\
        </flavorTxtFile>\r\n\
      </text>\r\n\
    </CharaRankData>\r\n\
    <CharaRankData>\r\n\
      <index>50</index>\r\n\
      <type>1</type>\r\n\
      <rewardSkillSeed>\r\n\
        <rewardSkillSeed>\r\n\
          <id>61000111</id>\r\n\
          <str>【OTHER】真・限界突破の証×1</str>\r\n\
          <data />\r\n\
        </rewardSkillSeed>\r\n\
      </rewardSkillSeed>\r\n\
      <text>\r\n\
        <flavorTxtFile>\r\n\
          <path />\r\n\
        </flavorTxtFile>\r\n\
      </text>\r\n\
    </CharaRankData>\r\n\
    <CharaRankData>\r\n\
      <index>100</index>\r\n\
      <type>1</type>\r\n\
      <rewardSkillSeed>\r\n\
        <rewardSkillSeed>\r\n\
          <id>61000121</id>\r\n\
          <str>【OTHER】絆・限界突破の証×1</str>\r\n\
          <data />\r\n\
        </rewardSkillSeed>\r\n\
      </rewardSkillSeed>\r\n\
      <text>\r\n\
        <flavorTxtFile>\r\n\
          <path />\r\n\
        </flavorTxtFile>\r\n\
      </text>\r\n\
    </CharaRankData>\r\n\
  </ranks>\r\n\
</CharaData>"
    )
}

fn render_dds_image_xml(id: u32, base: u32, var: u32) -> String {
    format!(
        "<?xml version=\"1.0\" encoding=\"utf-8\"?>\r\n\
<DDSImageData xmlns:xsd=\"http://www.w3.org/2001/XMLSchema\" xmlns:xsi=\"http://www.w3.org/2001/XMLSchema-instance\">\r\n\
  <dataName>ddsImage{id:06}</dataName>\r\n\
  <name>\r\n\
    <id>{id}</id>\r\n\
    <str>chara{base:04}_{var:02}</str>\r\n\
    <data />\r\n\
  </name>\r\n\
  <ddsFile0>\r\n\
    <path>CHU_UI_Character_{base:04}_{var:02}_00.dds</path>\r\n\
  </ddsFile0>\r\n\
  <ddsFile1>\r\n\
    <path>CHU_UI_Character_{base:04}_{var:02}_01.dds</path>\r\n\
  </ddsFile1>\r\n\
  <ddsFile2>\r\n\
    <path>CHU_UI_Character_{base:04}_{var:02}_02.dds</path>\r\n\
  </ddsFile2>\r\n\
  <netOpenName>\r\n\
    <id>2900</id>\r\n\
    <str>v2_50 00_0</str>\r\n\
    <data />\r\n\
  </netOpenName>\r\n\
</DDSImageData>"
    )
}

fn xml_escape(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            _ => out.push(ch),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generates_pack_and_preserves_existing_user_edits() {
        let dir = std::env::temp_dir().join(format!("l2dchu-vpack-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let pack_dir = dir.join(".pack");

        let chara = CharacterSpec {
            id: Some(500010),
            name: "玲".to_owned(),
            sort_name: Some("レイ".to_owned()),
            works_id: Some(9900),
            works_name: "Live2D".to_owned(),
            works_sort_name: None,
            illustrator: "Live2D".to_owned(),
            pack_name: None,
            custom_body_png: None,
            custom_card_png: None,
            custom_avatar_png: None,
        };

        let dds_root = ensure_pack_files(&dir, &pack_dir, &chara, 500010, 9900, true).unwrap();
        assert!(pack_dir.join("data.conf").is_file());
        assert!(pack_dir
            .join("charaWorks/charaWorks009900/CharaWorks.xml")
            .is_file());
        let chara_xml = pack_dir.join("chara/chara500010/Chara.xml");
        assert!(chara_xml.is_file());
        assert!(dds_root.join("ddsImage500010/DDSImage.xml").is_file());
        assert!(dds_root
            .join("ddsImage500010/CHU_UI_Character_50001_00_00.dds")
            .is_file());
        assert!(dds_root
            .join("ddsImage500010/CHU_UI_Character_50001_00_02.dds")
            .is_file());

        // 用户手改 Chara.xml 后再次启动不得覆盖
        fs::write(&chara_xml, "<custom>keep-me</custom>").unwrap();
        ensure_pack_files(&dir, &pack_dir, &chara, 500010, 9900, true).unwrap();
        assert_eq!(
            fs::read_to_string(&chara_xml).unwrap(),
            "<custom>keep-me</custom>"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn merges_custom_ids_into_sort_list_without_duplicates() {
        let base = "<?xml version=\"1.0\" encoding=\"utf-8\"?>\r\n<SerializeSortData>\r\n  <dataName>charaWorks</dataName>\r\n  <SortList>\r\n    <StringID>\r\n      <id>2</id>\r\n      <str />\r\n      <data />\r\n    </StringID>\r\n  </SortList>\r\n</SerializeSortData>";
        let merged = insert_sort_ids_at_front(base, &[9900, 2]).expect("应合并排序表");
        let idx_9900 = merged.find("<id>9900</id>").expect("应包含 9900");
        let idx_2 = merged.find("<id>2</id>").expect("应保留原版 2");
        assert!(idx_9900 < idx_2, "新增 Live2D 分组应排在原版分组之前");
        assert_eq!(
            merged.matches("<id>2</id>").count(),
            1,
            "已有 ID 不得重复插入"
        );
    }

    #[test]
    fn dynamically_allocates_axxx_avoiding_a000_a001_and_local_packs() {
        let mut used: HashSet<String> = ["A000", "A001", "A070", "A071", "A189"]
            .into_iter()
            .map(str::to_owned)
            .collect();

        // 显式请求 A000 / A001 / 已存在的 A189 时必须避开并顺延到空闲 Axxx
        let p1 = allocate_model_pack_name("m1", Some("A001"), &mut used, 189);
        assert_eq!(p1, "A190");
        let p2 = allocate_model_pack_name("m2", Some("A189"), &mut used, 189);
        assert_eq!(p2, "A191");
        let sort_p = allocate_sort_pack_name(&mut used);
        assert_eq!(sort_p, "A192");

        // 本地若已存在 A999，排序包应自动升至字典序更大的 AZ01
        used.insert("A999".to_owned());
        let sort_p2 = allocate_sort_pack_name(&mut used);
        assert_eq!(sort_p2, "AZ01");
    }

    #[test]
    fn rejects_colliding_explicit_chara_id_and_preserves_existing_works() {
        let mut inv = LocalAssetInventory::default();
        inv.occupied_chara_ids.insert(10);
        inv.occupied_works_ids.insert(9000);
        inv.occupied_works_ids.insert(9900);

        let mut claimed = HashSet::new();
        let tmp = std::env::temp_dir().join("l2dchu-nonexistent-pack");
        assert_eq!(
            resolve_character_id("dup", Some(10), &tmp, &inv, &mut claimed),
            None
        );
        let auto_id = resolve_character_id("auto", None, &tmp, &inv, &mut claimed)
            .expect("省略 ID 应自动分配空闲高段 ID");
        assert_eq!(auto_id, AUTO_CHARA_ID_BASE);

        // 显式指定原版 works_id=9000 时仅引用不覆写 CharaWorks.xml
        let mut shared = HashMap::new();
        assert_eq!(
            resolve_works_id(Some(9000), "CHUNITHM", &inv, &mut shared),
            (9000, false)
        );
        // 默认 works_id=9900 已被本地占时应自动避开
        let (wid, is_new) = resolve_works_id(None, "Live2D", &inv, &mut shared);
        assert!(is_new);
        assert_ne!(wid, 9900);
        assert!(!inv.occupied_works_ids.contains(&wid));
    }
}
