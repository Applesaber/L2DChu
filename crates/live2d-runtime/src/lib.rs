//! 纯 Rust Live2D Cubism 3/4/5 运行时
//!
//! 组合 cubism-sys Core FFI 与动作/表情/物理/姿态/自动动画求解器，
//! 对上层 D3D9 渲染器输出零拷贝的 Drawable 几何与渲染参数视图

pub mod auto_anim;
pub mod expression;
pub mod framing;
pub mod model_json;
pub mod motion;
pub mod physics;
pub mod pose;

use std::collections::HashMap;
use std::ffi::CStr;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub use cubism_sys::CsmVector2;
use cubism_sys::{
    AlignedBuffer, CsmMoc, CsmModel, CsmVector4, CubismCoreApi, CSM_ALIGNOF_MOC, CSM_ALIGNOF_MODEL,
    CSM_BLEND_ADDITIVE, CSM_BLEND_MULTIPLICATIVE, CSM_IS_DOUBLE_SIDED, CSM_IS_INVERTED_MASK,
    CSM_IS_VISIBLE,
};

use self::auto_anim::AutoAnim;
use self::expression::Expression;
use self::framing::{is_head_related_id, Bounds2D};
use self::model_json::{discover_idle_motion, resolve_asset_path, Model3Json};
use self::motion::MotionClip;
use self::physics::PhysicsRig;
use self::pose::PoseRig;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BlendMode {
    Normal,
    Additive,
    Multiplicative,
}

#[derive(Default)]
pub struct ModelLoadOptions {
    pub motion_override: Option<String>,
    pub motion_group: Option<String>,
    pub expression_override: Option<String>,
}

pub struct DrawableView<'a> {
    pub index: usize,
    pub texture_index: usize,
    pub render_order: i32,
    pub opacity: f32,
    pub visible: bool,
    pub double_sided: bool,
    pub inverted_mask: bool,
    pub blend_mode: BlendMode,
    pub multiply_color: [f32; 4],
    pub screen_color: [f32; 4],
    pub masks: &'a [i32],
    pub positions: &'a [CsmVector2],
    pub uvs: &'a [CsmVector2],
    pub indices: &'a [u16],
}

pub struct Live2DModel {
    core: Arc<CubismCoreApi>,
    _moc_buf: AlignedBuffer,
    _model_buf: AlignedBuffer,
    _moc: *mut CsmMoc,
    model: *mut CsmModel,
    pub texture_paths: Vec<PathBuf>,
    pub canvas_size: (f32, f32),
    pub body_bounds: Bounds2D,
    pub head_bounds: Option<Bounds2D>,
    param_count: usize,
    part_count: usize,
    drawable_count: usize,
    param_mins: Vec<f32>,
    param_maxs: Vec<f32>,
    param_defaults: Vec<f32>,
    saved_params: Vec<f32>,
    eye_blink_indices: Vec<usize>,
    lip_sync_indices: Vec<usize>,
    motion: Option<MotionClip>,
    expression: Option<Expression>,
    physics: Option<PhysicsRig>,
    pose: Option<PoseRig>,
    auto_anim: AutoAnim,
    elapsed_secs: f32,
    sorted_drawables: Vec<usize>,
}

// Live2DModel 仅在持有独占引用（或主渲染线程）中访问，缓冲区均独立拥有
unsafe impl Send for Live2DModel {}

impl Live2DModel {
    pub fn load(
        core: Arc<CubismCoreApi>,
        model_json_path: &Path,
        opts: &ModelLoadOptions,
    ) -> Result<Self, String> {
        let base_dir = model_json_path
            .parent()
            .ok_or_else(|| "无效的 model3.json 路径".to_owned())?;
        let json_bytes = fs::read(model_json_path)
            .map_err(|e| format!("读取 {} 失败: {e}", model_json_path.display()))?;
        let json_str =
            String::from_utf8(json_bytes).map_err(|e| format!("model3.json 非 UTF-8: {e}"))?;
        let model_json: Model3Json = serde_json::from_str(json_str.trim_start_matches('\u{feff}'))
            .map_err(|e| format!("解析 model3.json 失败: {e}"))?;

        let moc_path = resolve_asset_path(base_dir, &model_json.file_references.moc)
            .ok_or_else(|| format!("找不到 moc3 文件: {}", model_json.file_references.moc))?;
        let moc_raw = fs::read(&moc_path)
            .map_err(|e| format!("读取 moc3 失败 {}: {e}", moc_path.display()))?;
        let mut moc_buf = AlignedBuffer::from_bytes(&moc_raw, CSM_ALIGNOF_MOC)?;

        // 校验 moc 一致性，避免损坏模型触发 Cubism Core 内部崩溃
        let consistent =
            unsafe { (core.has_moc_consistency)(moc_buf.as_mut_ptr(), moc_buf.len() as u32) };
        if consistent == 0 {
            return Err(format!(
                "moc3 校验失败（文件可能损坏或版本不兼容）: {}",
                moc_path.display()
            ));
        }

        let moc = unsafe { (core.revive_moc_in_place)(moc_buf.as_mut_ptr(), moc_buf.len() as u32) };
        if moc.is_null() {
            return Err(format!(
                "csmReviveMocInPlace 返回空指针: {}",
                moc_path.display()
            ));
        }

        let model_size = unsafe { (core.get_sizeof_model)(moc) } as usize;
        if model_size == 0 {
            return Err("csmGetSizeofModel 返回 0".to_owned());
        }
        let mut model_buf = AlignedBuffer::new_zeroed(model_size, CSM_ALIGNOF_MODEL)?;
        let model = unsafe {
            (core.initialize_model_in_place)(moc, model_buf.as_mut_ptr(), model_buf.len() as u32)
        };
        if model.is_null() {
            return Err("csmInitializeModelInPlace 返回空指针".to_owned());
        }

        let mut canvas_px = CsmVector2::default();
        let mut origin_px = CsmVector2::default();
        let mut ppu = 1.0f32;
        unsafe {
            (core.read_canvas_info)(model, &mut canvas_px, &mut origin_px, &mut ppu);
        }
        let ppu = if ppu > 1e-4 { ppu } else { 1.0 };
        let canvas_size = (canvas_px.x / ppu, canvas_px.y / ppu);

        let param_count = unsafe { (core.get_parameter_count)(model) }.max(0) as usize;
        let part_count = unsafe { (core.get_part_count)(model) }.max(0) as usize;
        let drawable_count = unsafe { (core.get_drawable_count)(model) }.max(0) as usize;

        let param_map = unsafe { build_id_map((core.get_parameter_ids)(model), param_count) };
        let part_map = unsafe { build_id_map((core.get_part_ids)(model), part_count) };
        let param_mins = unsafe {
            std::slice::from_raw_parts((core.get_parameter_minimum_values)(model), param_count)
        }
        .to_vec();
        let param_maxs = unsafe {
            std::slice::from_raw_parts((core.get_parameter_maximum_values)(model), param_count)
        }
        .to_vec();
        let param_defaults = unsafe {
            std::slice::from_raw_parts((core.get_parameter_default_values)(model), param_count)
        }
        .to_vec();
        let saved_params = param_defaults.clone();
        let mut eye_blink_indices = Vec::new();
        let mut lip_sync_indices = Vec::new();
        for group in &model_json.groups {
            if group.target != "Parameter" {
                continue;
            }
            for id in &group.ids {
                if let Some(&idx) = param_map.get(id) {
                    if group.name == "EyeBlink" {
                        eye_blink_indices.push(idx);
                    } else if group.name == "LipSync" {
                        lip_sync_indices.push(idx);
                    }
                }
            }
        }

        let mut texture_paths = Vec::with_capacity(model_json.file_references.textures.len());
        for rel in &model_json.file_references.textures {
            let p = resolve_asset_path(base_dir, rel)
                .ok_or_else(|| format!("找不到模型贴图: {rel}"))?;
            texture_paths.push(p);
        }

        let physics = model_json
            .file_references
            .physics
            .as_deref()
            .and_then(|rel| resolve_asset_path(base_dir, rel))
            .and_then(|p| PhysicsRig::load_from_path(&p, &param_map).ok());

        let pose = model_json
            .file_references
            .pose
            .as_deref()
            .and_then(|rel| resolve_asset_path(base_dir, rel))
            .and_then(|p| PoseRig::load_from_path(&p, &part_map).ok());

        if let Some(ref pose_rig) = pose {
            let parts = unsafe {
                std::slice::from_raw_parts_mut((core.get_part_opacities)(model), part_count)
            };
            pose_rig.initialize(parts);
        }

        let motion_path = resolve_motion_path(base_dir, &model_json, opts);
        let motion = motion_path
            .as_deref()
            .and_then(|p| MotionClip::load_from_path(p, &param_map, &part_map).ok());

        let expression = resolve_expression_path(base_dir, &model_json, opts)
            .as_deref()
            .and_then(|p| Expression::load_from_path(p, &param_map).ok());

        let auto_anim = AutoAnim::new(&param_map, eye_blink_indices.clone());

        // 首帧更新并扫描包围盒，保证头像与大立绘取景在 t=0 即确定且不随动画漂移
        unsafe {
            (core.update_model)(model);
        }
        let (body_bounds, head_bounds) = unsafe {
            compute_initial_bounds(&core, model, drawable_count, part_count, canvas_size)
        };

        let mut instance = Self {
            core,
            _moc_buf: moc_buf,
            _model_buf: model_buf,
            _moc: moc,
            model,
            texture_paths,
            canvas_size,
            body_bounds,
            head_bounds,
            param_count,
            part_count,
            drawable_count,
            param_mins,
            param_maxs,
            param_defaults,
            saved_params,
            eye_blink_indices,
            lip_sync_indices,
            motion,
            expression,
            physics,
            pose,
            auto_anim,
            elapsed_secs: 0.0,
            sorted_drawables: (0..drawable_count).collect(),
        };
        instance.refresh_render_order();
        Ok(instance)
    }

    pub fn update(&mut self, dt: f32) {
        let clamped_dt = dt.clamp(0.0, 0.05);
        self.elapsed_secs += clamped_dt;

        let params = unsafe {
            std::slice::from_raw_parts_mut(
                (self.core.get_parameter_values)(self.model),
                self.param_count,
            )
        };
        let parts = unsafe {
            std::slice::from_raw_parts_mut(
                (self.core.get_part_opacities)(self.model),
                self.part_count,
            )
        };

        // 每帧从基准参数出发叠加动作/表情/物理，部件透明度保留跨帧 Pose 淡入淡出状态
        params.copy_from_slice(&self.saved_params);

        let has_motion = if let Some(motion) = &self.motion {
            motion.evaluate(
                self.elapsed_secs,
                params,
                parts,
                &self.eye_blink_indices,
                &self.lip_sync_indices,
            );
            true
        } else {
            false
        };

        if let Some(expr) = &self.expression {
            expr.apply(params, &self.param_mins, &self.param_maxs, 1.0);
        }

        self.auto_anim.update(
            self.elapsed_secs,
            clamped_dt,
            has_motion,
            params,
            &self.param_mins,
            &self.param_maxs,
        );

        if let Some(physics) = &mut self.physics {
            physics.update(
                clamped_dt,
                params,
                &self.param_mins,
                &self.param_maxs,
                &self.param_defaults,
            );
        }

        if let Some(pose) = &self.pose {
            pose.update(clamped_dt, parts);
        }

        unsafe {
            (self.core.reset_drawable_dynamic_flags)(self.model);
            (self.core.update_model)(self.model);
        }
        self.refresh_render_order();
    }

    fn refresh_render_order(&mut self) {
        let orders = unsafe {
            std::slice::from_raw_parts(
                (self.core.get_drawable_render_orders)(self.model),
                self.drawable_count,
            )
        };
        self.sorted_drawables.clear();
        self.sorted_drawables.extend(0..self.drawable_count);
        self.sorted_drawables.sort_unstable_by_key(|&i| orders[i]);
    }

    pub fn drawable_count(&self) -> usize {
        self.drawable_count
    }

    pub fn sorted_drawable_indices(&self) -> &[usize] {
        &self.sorted_drawables
    }

    pub fn drawable(&self, index: usize) -> DrawableView<'_> {
        unsafe {
            let const_flags = *(self.core.get_drawable_constant_flags)(self.model).add(index);
            let dyn_flags = *(self.core.get_drawable_dynamic_flags)(self.model).add(index);
            let tex_idx =
                (*(self.core.get_drawable_texture_indices)(self.model).add(index)).max(0) as usize;
            let render_order = *(self.core.get_drawable_render_orders)(self.model).add(index);
            let opacity = *(self.core.get_drawable_opacities)(self.model).add(index);
            let mask_count =
                (*(self.core.get_drawable_mask_counts)(self.model).add(index)).max(0) as usize;
            let mask_ptr = *(self.core.get_drawable_masks)(self.model).add(index);
            let masks = if mask_count > 0 && !mask_ptr.is_null() {
                std::slice::from_raw_parts(mask_ptr, mask_count)
            } else {
                &[]
            };
            let vcount =
                (*(self.core.get_drawable_vertex_counts)(self.model).add(index)).max(0) as usize;
            let pos_ptr = *(self.core.get_drawable_vertex_positions)(self.model).add(index);
            let uv_ptr = *(self.core.get_drawable_vertex_uvs)(self.model).add(index);
            let positions = if vcount > 0 && !pos_ptr.is_null() {
                std::slice::from_raw_parts(pos_ptr, vcount)
            } else {
                &[]
            };
            let uvs = if vcount > 0 && !uv_ptr.is_null() {
                std::slice::from_raw_parts(uv_ptr, vcount)
            } else {
                &[]
            };
            let icount =
                (*(self.core.get_drawable_index_counts)(self.model).add(index)).max(0) as usize;
            let idx_ptr = *(self.core.get_drawable_indices)(self.model).add(index);
            let indices = if icount > 0 && !idx_ptr.is_null() {
                std::slice::from_raw_parts(idx_ptr, icount)
            } else {
                &[]
            };

            let mc = read_vec4(
                (self.core.get_drawable_multiply_colors)(self.model),
                index,
                [1.0, 1.0, 1.0, 1.0],
            );
            let sc = read_vec4(
                (self.core.get_drawable_screen_colors)(self.model),
                index,
                [0.0, 0.0, 0.0, 1.0],
            );

            let blend_mode = if (const_flags & CSM_BLEND_ADDITIVE) != 0 {
                BlendMode::Additive
            } else if (const_flags & CSM_BLEND_MULTIPLICATIVE) != 0 {
                BlendMode::Multiplicative
            } else {
                BlendMode::Normal
            };

            DrawableView {
                index,
                texture_index: tex_idx,
                render_order,
                opacity,
                visible: (dyn_flags & CSM_IS_VISIBLE) != 0,
                double_sided: (const_flags & CSM_IS_DOUBLE_SIDED) != 0,
                inverted_mask: (const_flags & CSM_IS_INVERTED_MASK) != 0,
                blend_mode,
                multiply_color: mc,
                screen_color: sc,
                masks,
                positions,
                uvs,
                indices,
            }
        }
    }

    pub fn has_any_mask(&self) -> bool {
        (0..self.drawable_count).any(|i| !self.drawable(i).masks.is_empty())
    }
}

unsafe fn read_vec4(base: *const CsmVector4, index: usize, fallback: [f32; 4]) -> [f32; 4] {
    if base.is_null() {
        return fallback;
    }
    let v = *base.add(index);
    [v.x, v.y, v.z, v.w]
}

unsafe fn build_id_map(
    ids_ptr: *const *const std::ffi::c_char,
    count: usize,
) -> HashMap<String, usize> {
    let mut map = HashMap::with_capacity(count);
    if ids_ptr.is_null() {
        return map;
    }
    for i in 0..count {
        let p = *ids_ptr.add(i);
        if !p.is_null() {
            if let Ok(s) = CStr::from_ptr(p).to_str() {
                map.insert(s.to_owned(), i);
            }
        }
    }
    map
}

fn resolve_motion_path(
    base_dir: &Path,
    model_json: &Model3Json,
    opts: &ModelLoadOptions,
) -> Option<PathBuf> {
    if let Some(rel) = opts.motion_override.as_deref().filter(|s| !s.is_empty()) {
        if let Some(found) = resolve_asset_path(base_dir, rel) {
            return Some(found);
        }
    }
    if let Some(group_name) = opts.motion_group.as_deref().filter(|s| !s.is_empty()) {
        if let Some(list) = model_json.file_references.motions.get(group_name) {
            for item in list {
                if let Some(found) = resolve_asset_path(base_dir, &item.file) {
                    return Some(found);
                }
            }
        }
    }
    if let Some(list) = model_json.file_references.motions.get("Idle") {
        for item in list {
            if let Some(found) = resolve_asset_path(base_dir, &item.file) {
                return Some(found);
            }
        }
    }
    for list in model_json.file_references.motions.values() {
        for item in list {
            if let Some(found) = resolve_asset_path(base_dir, &item.file) {
                return Some(found);
            }
        }
    }
    discover_idle_motion(base_dir)
}

fn resolve_expression_path(
    base_dir: &Path,
    model_json: &Model3Json,
    opts: &ModelLoadOptions,
) -> Option<PathBuf> {
    let target = opts.expression_override.as_deref()?.trim();
    if target.is_empty() {
        return None;
    }
    if let Some(found) = resolve_asset_path(base_dir, target) {
        return Some(found);
    }
    for exp in &model_json.file_references.expressions {
        if exp.name.eq_ignore_ascii_case(target) {
            if let Some(found) = resolve_asset_path(base_dir, &exp.file) {
                return Some(found);
            }
        }
    }
    None
}

unsafe fn compute_initial_bounds(
    core: &CubismCoreApi,
    model: *const CsmModel,
    drawable_count: usize,
    part_count: usize,
    canvas_size: (f32, f32),
) -> (Bounds2D, Option<Bounds2D>) {
    let mut body = Bounds2D::empty();
    let mut head = Bounds2D::empty();

    let ids_ptr = (core.get_drawable_ids)(model);
    let part_ids_ptr = (core.get_part_ids)(model);
    let part_parents = (core.get_part_parent_part_indices)(model);
    let drawable_parts = (core.get_drawable_parent_part_indices)(model);
    let dyn_flags = (core.get_drawable_dynamic_flags)(model);
    let opacities = (core.get_drawable_opacities)(model);
    let vcounts = (core.get_drawable_vertex_counts)(model);
    let vpos_all = (core.get_drawable_vertex_positions)(model);

    // 预标记所有名称或祖先部件命中头部关键词的 Part，兼容 ArtMesh 无语义命名的模型
    let mut part_is_head = vec![false; part_count];
    if !part_ids_ptr.is_null() {
        for (p, is_head_slot) in part_is_head.iter_mut().enumerate().take(part_count) {
            let mut cur = p as i32;
            for _ in 0..16 {
                if cur < 0 || cur as usize >= part_count {
                    break;
                }
                let pid = *part_ids_ptr.add(cur as usize);
                if !pid.is_null() && CStr::from_ptr(pid).to_str().is_ok_and(is_head_related_id) {
                    *is_head_slot = true;
                    break;
                }
                if part_parents.is_null() {
                    break;
                }
                cur = *part_parents.add(cur as usize);
            }
        }
    }

    for i in 0..drawable_count {
        let visible = (*dyn_flags.add(i) & CSM_IS_VISIBLE) != 0;
        let opacity = *opacities.add(i);
        if !visible || opacity <= 0.01 {
            continue;
        }
        let vc = (*vcounts.add(i)).max(0) as usize;
        let vp = *vpos_all.add(i);
        if vc == 0 || vp.is_null() {
            continue;
        }
        let by_drawable = !ids_ptr.is_null()
            && !(*ids_ptr.add(i)).is_null()
            && CStr::from_ptr(*ids_ptr.add(i))
                .to_str()
                .is_ok_and(is_head_related_id);
        let by_part = !drawable_parts.is_null() && {
            let p_idx = *drawable_parts.add(i);
            p_idx >= 0 && (p_idx as usize) < part_count && part_is_head[p_idx as usize]
        };
        let is_head = by_drawable || by_part;
        let verts = std::slice::from_raw_parts(vp, vc);
        for v in verts {
            body.include(v.x, v.y);
            if is_head {
                head.include(v.x, v.y);
            }
        }
    }

    if !body.is_valid() {
        let hw = (canvas_size.0 * 0.5).max(0.5);
        let hh = (canvas_size.1 * 0.5).max(0.5);
        body = Bounds2D {
            min_x: -hw,
            min_y: -hh,
            max_x: hw,
            max_y: hh,
        };
    }

    // 过滤过于极端（过小或接近整身）的启发式头部框，避免误把全身当成头像
    let valid_head = if head.is_valid()
        && head.height() >= body.height() * 0.08
        && head.height() <= body.height() * 0.55
    {
        Some(head)
    } else {
        None
    };

    (body, valid_head)
}
