//! 3-Pass 纯 GPU Live2D D3D9 渲染器（Mask Atlas → 主预乘网格 → 反预乘+顶部渐隐）

use std::collections::HashMap;
use std::ffi::c_void;
use std::ptr;

use live2d_runtime::framing::{build_projection_matrix, Bounds2D, FramingParams};
use live2d_runtime::{BlendMode, Live2DModel};

use crate::d3d9_ffi::{
    begin_scene, clear, draw_indexed_primitive_up, draw_primitive_up, end_scene, get_render_target,
    release, set_pixel_shader, set_pixel_shader_constant_f, set_render_state, set_render_target,
    set_sampler_state, set_texture, set_vertex_declaration, set_vertex_shader,
    set_vertex_shader_constant_f, set_viewport, state_block_apply, state_block_capture,
    texture_get_surface_level, D3dViewport9, D3DBLEND_DESTCOLOR, D3DBLEND_INVSRCALPHA,
    D3DBLEND_ONE, D3DBLEND_ZERO, D3DCLEAR_TARGET, D3DCULL_CW, D3DCULL_NONE, D3DFILL_SOLID,
    D3DFMT_INDEX16, D3DPT_TRIANGLELIST, D3DPT_TRIANGLESTRIP, D3DRS_ALPHABLENDENABLE,
    D3DRS_ALPHATESTENABLE, D3DRS_COLORWRITEENABLE, D3DRS_CULLMODE, D3DRS_DESTBLEND,
    D3DRS_DESTBLENDALPHA, D3DRS_FILLMODE, D3DRS_FOGENABLE, D3DRS_LIGHTING, D3DRS_SCISSORTESTENABLE,
    D3DRS_SEPARATEALPHABLENDENABLE, D3DRS_SRCBLEND, D3DRS_SRCBLENDALPHA, D3DRS_SRGBWRITEENABLE,
    D3DRS_STENCILENABLE, D3DRS_ZENABLE, D3DRS_ZWRITEENABLE, D3DSAMP_ADDRESSU, D3DSAMP_ADDRESSV,
    D3DSAMP_MAGFILTER, D3DSAMP_MINFILTER, D3DSAMP_MIPFILTER, D3DSAMP_SRGBTEXTURE,
    D3DTADDRESS_CLAMP, D3DTEXF_LINEAR, D3DTEXF_NONE, D3DTEXF_POINT,
};
use crate::rt_pool::{SharedGpuPool, MASK_RT_SIZE};
use crate::shaders::ShaderLibrary;
use crate::texture_loader::ModelTexture;

#[repr(C)]
#[derive(Clone, Copy)]
struct Live2dVertex {
    x: f32,
    y: f32,
    u: f32,
    v: f32,
}

struct MaskContext {
    mask_drawables: Vec<i32>,
    channel: usize,
    u0: f32,
    v0: f32,
    u1: f32,
    v1: f32,
    /// 将模型空间坐标直接映射到 MaskRT UV 空间 (sx, sy, tx, ty)
    uv_transform: [f32; 4],
    /// Pass 1 写 MaskRT 时的行主序投影矩阵
    setup_proj: [f32; 16],
}

pub struct Live2DRenderer {
    shaders: Option<ShaderLibrary>,
    pool: SharedGpuPool,
    vertex_scratch: Vec<Live2dVertex>,
}

impl Live2DRenderer {
    pub fn new() -> Self {
        Self {
            shaders: None,
            pool: SharedGpuPool::new(),
            vertex_scratch: Vec::with_capacity(1024),
        }
    }

    pub unsafe fn on_device_lost(&mut self) {
        self.pool.release_default_pool();
    }

    pub unsafe fn shutdown(&mut self) {
        self.pool.release_all();
        if let Some(mut s) = self.shaders.take() {
            s.release_all();
        }
    }

    /// 在独立状态保护块与 BeginScene/EndScene 内渲染任意数量的 (model, textures, target_rt) 任务
    pub unsafe fn begin_batch(&mut self, device: *mut c_void) -> Result<BatchGuard, String> {
        if self.shaders.is_none() {
            self.shaders = Some(ShaderLibrary::new(device)?);
        }
        self.pool.ensure_common(device)?;

        let sb = self.pool.state_block;
        let captured = if !sb.is_null() {
            state_block_capture(sb) >= 0
        } else {
            false
        };
        let old_rt = get_render_target(device, 0).ok().unwrap_or(ptr::null_mut());

        let begun = begin_scene(device) >= 0;
        if !begun {
            if captured {
                state_block_apply(sb);
            }
            if !old_rt.is_null() {
                release(old_rt);
            }
            return Err("BeginScene 失败".to_owned());
        }

        // 统一初始化基础渲染状态，隔离 Cg / 游戏主循环遗留状态
        set_vertex_declaration(device, self.pool.vertex_decl);
        set_render_state(device, D3DRS_ZENABLE, 0);
        set_render_state(device, D3DRS_ZWRITEENABLE, 0);
        set_render_state(device, D3DRS_STENCILENABLE, 0);
        set_render_state(device, D3DRS_ALPHATESTENABLE, 0);
        set_render_state(device, D3DRS_LIGHTING, 0);
        set_render_state(device, D3DRS_FOGENABLE, 0);
        set_render_state(device, D3DRS_SCISSORTESTENABLE, 0);
        set_render_state(device, D3DRS_FILLMODE, D3DFILL_SOLID);
        set_render_state(device, D3DRS_SRGBWRITEENABLE, 0);
        for s in 0..2 {
            set_sampler_state(device, s, D3DSAMP_ADDRESSU, D3DTADDRESS_CLAMP);
            set_sampler_state(device, s, D3DSAMP_ADDRESSV, D3DTADDRESS_CLAMP);
            set_sampler_state(device, s, D3DSAMP_MINFILTER, D3DTEXF_LINEAR);
            set_sampler_state(device, s, D3DSAMP_MAGFILTER, D3DTEXF_LINEAR);
            set_sampler_state(device, s, D3DSAMP_MIPFILTER, D3DTEXF_NONE);
            set_sampler_state(device, s, D3DSAMP_SRGBTEXTURE, 0);
        }

        Ok(BatchGuard {
            device,
            state_block: if captured { sb } else { ptr::null_mut() },
            old_rt,
        })
    }

    #[allow(clippy::too_many_arguments)]
    pub unsafe fn render_model_to_rt(
        &mut self,
        device: *mut c_void,
        model: &Live2DModel,
        textures: &[ModelTexture],
        target_rt: *mut c_void,
        width: u32,
        height: u32,
        framing: FramingParams,
    ) -> Result<(), String> {
        if target_rt.is_null() || width == 0 || height == 0 {
            return Err("无效的渲染目标".to_owned());
        }
        // 小尺寸头像使用 2x GPU 超采样并在后处理线性缩小，消除 128px 轮廓锯齿
        let ss = if width <= 192 && height <= 192 { 2 } else { 1 };
        let work_w = width * ss;
        let work_h = height * ss;
        let work_rt = self.pool.ensure_work_rt(device, work_w, work_h)?;
        let mask_rt = self.pool.mask_rt;

        // 收集当前帧用到的遮罩组合并分块打包到共享 MaskRT
        let (mask_contexts, drawable_mask_idx) = build_mask_contexts(model);

        if !mask_contexts.is_empty() {
            self.render_mask_pass(device, model, textures, mask_rt, &mask_contexts)?;
        }

        // Pass 2: 将所有可见 Drawable 按预乘 Alpha 渲染到 WorkRT
        let proj = build_projection_matrix(
            model.body_bounds,
            model.head_bounds,
            work_w,
            work_h,
            framing,
        );
        self.render_main_pass(
            device,
            model,
            textures,
            work_rt,
            mask_rt,
            work_w,
            work_h,
            &proj,
            &mask_contexts,
            &drawable_mask_idx,
        )?;

        // Pass 3: 将预乘 WorkRT 反预乘（并按需叠加顶部渐隐）输出到直通 Alpha TargetRT
        let fade_frac = if framing.avatar_mode {
            0.0
        } else {
            framing.top_fade.clamp(0.0, 0.5)
        };
        self.render_post_pass(device, work_rt, target_rt, width, height, ss > 1, fade_frac)?;
        Ok(())
    }

    unsafe fn render_mask_pass(
        &mut self,
        device: *mut c_void,
        model: &Live2DModel,
        textures: &[ModelTexture],
        mask_rt: *mut c_void,
        contexts: &[MaskContext],
    ) -> Result<(), String> {
        let (vs_main, ps_setup_mask) = {
            let s = self.shaders.as_ref().ok_or("着色器未初始化")?;
            (s.vs_main, s.ps_setup_mask)
        };
        let surf = texture_get_surface_level(mask_rt, 0)
            .map_err(|hr| format!("MaskRT GetSurfaceLevel 失败 hr=0x{hr:08X}"))?;
        set_render_target(device, 0, surf);
        release(surf);

        let vp = D3dViewport9 {
            x: 0,
            y: 0,
            width: MASK_RT_SIZE,
            height: MASK_RT_SIZE,
            min_z: 0.0,
            max_z: 1.0,
        };
        set_viewport(device, &vp);
        set_render_state(device, D3DRS_COLORWRITEENABLE, 0x0F);
        clear(device, D3DCLEAR_TARGET, 0x0000_0000);

        set_vertex_shader(device, vs_main);
        set_pixel_shader(device, ps_setup_mask);
        set_render_state(device, D3DRS_CULLMODE, D3DCULL_NONE);
        set_render_state(device, D3DRS_ALPHABLENDENABLE, 1);
        set_render_state(device, D3DRS_SEPARATEALPHABLENDENABLE, 1);
        set_render_state(device, D3DRS_SRCBLEND, D3DBLEND_ONE);
        set_render_state(device, D3DRS_DESTBLEND, D3DBLEND_INVSRCALPHA);
        set_render_state(device, D3DRS_SRCBLENDALPHA, D3DBLEND_ONE);
        set_render_state(device, D3DRS_DESTBLENDALPHA, D3DBLEND_INVSRCALPHA);
        set_texture(device, 1, ptr::null_mut());

        for ctx in contexts {
            // 仅写入该遮罩上下文分配的单一颜色通道，4 组遮罩可共存于同一纹理块
            set_render_state(device, D3DRS_COLORWRITEENABLE, 1u32 << ctx.channel);
            set_vertex_shader_constant_f(device, 0, ctx.setup_proj.as_ptr(), 4);
            set_vertex_shader_constant_f(device, 4, ctx.uv_transform.as_ptr(), 1);

            let mut ch_flag = [0.0f32; 4];
            ch_flag[ctx.channel] = 1.0;
            let bounds = [ctx.u0, ctx.v0, ctx.u1, ctx.v1];
            set_pixel_shader_constant_f(device, 3, ch_flag.as_ptr(), 1);
            set_pixel_shader_constant_f(device, 4, bounds.as_ptr(), 1);

            for &mask_drawable_idx in &ctx.mask_drawables {
                if mask_drawable_idx < 0 || mask_drawable_idx as usize >= model.drawable_count() {
                    continue;
                }
                let d = model.drawable(mask_drawable_idx as usize);
                if d.indices.is_empty() || d.positions.is_empty() {
                    continue;
                }
                let Some(tex) = textures.get(d.texture_index) else {
                    continue;
                };
                set_texture(device, 0, tex.tex);
                self.submit_drawable_mesh(device, d.positions, d.uvs, d.indices);
            }
        }

        set_render_state(device, D3DRS_COLORWRITEENABLE, 0x0F);
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    unsafe fn render_main_pass(
        &mut self,
        device: *mut c_void,
        model: &Live2DModel,
        textures: &[ModelTexture],
        work_rt: *mut c_void,
        mask_rt: *mut c_void,
        width: u32,
        height: u32,
        proj: &[f32; 16],
        mask_contexts: &[MaskContext],
        drawable_mask_idx: &[Option<usize>],
    ) -> Result<(), String> {
        let (vs_main, ps_normal, ps_masked, ps_masked_inverted) = {
            let s = self.shaders.as_ref().ok_or("着色器未初始化")?;
            (s.vs_main, s.ps_normal, s.ps_masked, s.ps_masked_inverted)
        };
        let surf = texture_get_surface_level(work_rt, 0)
            .map_err(|hr| format!("WorkRT GetSurfaceLevel 失败 hr=0x{hr:08X}"))?;
        set_render_target(device, 0, surf);
        release(surf);

        let vp = D3dViewport9 {
            x: 0,
            y: 0,
            width,
            height,
            min_z: 0.0,
            max_z: 1.0,
        };
        set_viewport(device, &vp);
        set_render_state(device, D3DRS_COLORWRITEENABLE, 0x0F);
        clear(device, D3DCLEAR_TARGET, 0x0000_0000);

        set_vertex_shader(device, vs_main);
        set_vertex_shader_constant_f(device, 0, proj.as_ptr(), 4);
        set_render_state(device, D3DRS_ALPHABLENDENABLE, 1);
        set_render_state(device, D3DRS_SEPARATEALPHABLENDENABLE, 1);
        set_texture(device, 1, mask_rt);
        set_sampler_state(device, 0, D3DSAMP_MINFILTER, D3DTEXF_LINEAR);
        set_sampler_state(device, 0, D3DSAMP_MAGFILTER, D3DTEXF_LINEAR);
        set_sampler_state(device, 1, D3DSAMP_MINFILTER, D3DTEXF_LINEAR);
        set_sampler_state(device, 1, D3DSAMP_MAGFILTER, D3DTEXF_LINEAR);

        let default_mask_tf = [0.0f32; 4];

        for &idx in model.sorted_drawable_indices() {
            let d = model.drawable(idx);
            if !d.visible || d.opacity <= 0.001 || d.indices.is_empty() || d.positions.is_empty() {
                continue;
            }
            let Some(tex) = textures.get(d.texture_index) else {
                continue;
            };

            set_render_state(
                device,
                D3DRS_CULLMODE,
                if d.double_sided {
                    D3DCULL_NONE
                } else {
                    D3DCULL_CW
                },
            );

            match d.blend_mode {
                BlendMode::Normal => {
                    set_render_state(device, D3DRS_SRCBLEND, D3DBLEND_ONE);
                    set_render_state(device, D3DRS_DESTBLEND, D3DBLEND_INVSRCALPHA);
                    set_render_state(device, D3DRS_SRCBLENDALPHA, D3DBLEND_ONE);
                    set_render_state(device, D3DRS_DESTBLENDALPHA, D3DBLEND_INVSRCALPHA);
                }
                BlendMode::Additive => {
                    set_render_state(device, D3DRS_SRCBLEND, D3DBLEND_ONE);
                    set_render_state(device, D3DRS_DESTBLEND, D3DBLEND_ONE);
                    set_render_state(device, D3DRS_SRCBLENDALPHA, D3DBLEND_ZERO);
                    set_render_state(device, D3DRS_DESTBLENDALPHA, D3DBLEND_ONE);
                }
                BlendMode::Multiplicative => {
                    set_render_state(device, D3DRS_SRCBLEND, D3DBLEND_DESTCOLOR);
                    set_render_state(device, D3DRS_DESTBLEND, D3DBLEND_INVSRCALPHA);
                    set_render_state(device, D3DRS_SRCBLENDALPHA, D3DBLEND_ZERO);
                    set_render_state(device, D3DRS_DESTBLENDALPHA, D3DBLEND_ONE);
                }
            }

            let base_color = [d.opacity, d.opacity, d.opacity, d.opacity];
            set_pixel_shader_constant_f(device, 0, base_color.as_ptr(), 1);
            set_pixel_shader_constant_f(device, 1, d.multiply_color.as_ptr(), 1);
            set_pixel_shader_constant_f(device, 2, d.screen_color.as_ptr(), 1);

            if let Some(m_idx) = drawable_mask_idx.get(idx).copied().flatten() {
                let ctx = &mask_contexts[m_idx];
                let mut ch_flag = [0.0f32; 4];
                ch_flag[ctx.channel] = 1.0;
                set_vertex_shader_constant_f(device, 4, ctx.uv_transform.as_ptr(), 1);
                set_pixel_shader_constant_f(device, 3, ch_flag.as_ptr(), 1);
                set_pixel_shader(
                    device,
                    if d.inverted_mask {
                        ps_masked_inverted
                    } else {
                        ps_masked
                    },
                );
            } else {
                set_vertex_shader_constant_f(device, 4, default_mask_tf.as_ptr(), 1);
                set_pixel_shader(device, ps_normal);
            }

            set_texture(device, 0, tex.tex);
            self.submit_drawable_mesh(device, d.positions, d.uvs, d.indices);
        }

        set_texture(device, 1, ptr::null_mut());
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    unsafe fn render_post_pass(
        &mut self,
        device: *mut c_void,
        work_rt: *mut c_void,
        target_rt: *mut c_void,
        width: u32,
        height: u32,
        linear_downsample: bool,
        top_fade_frac: f32,
    ) -> Result<(), String> {
        let shaders = self.shaders.as_ref().ok_or("着色器未初始化")?;
        let surf = texture_get_surface_level(target_rt, 0)
            .map_err(|hr| format!("TargetRT GetSurfaceLevel 失败 hr=0x{hr:08X}"))?;
        set_render_target(device, 0, surf);
        release(surf);

        let vp = D3dViewport9 {
            x: 0,
            y: 0,
            width,
            height,
            min_z: 0.0,
            max_z: 1.0,
        };
        set_viewport(device, &vp);
        set_render_state(device, D3DRS_COLORWRITEENABLE, 0x0F);
        set_render_state(device, D3DRS_ALPHABLENDENABLE, 0);
        set_render_state(device, D3DRS_CULLMODE, D3DCULL_NONE);

        set_vertex_shader(device, shaders.vs_post);
        set_pixel_shader(device, shaders.ps_post);
        set_texture(device, 0, work_rt);
        let filter = if linear_downsample {
            D3DTEXF_LINEAR
        } else {
            D3DTEXF_POINT
        };
        set_sampler_state(device, 0, D3DSAMP_MINFILTER, filter);
        set_sampler_state(device, 0, D3DSAMP_MAGFILTER, filter);

        let post_params = [top_fade_frac, 0.0, 0.0, 0.0];
        set_pixel_shader_constant_f(device, 4, post_params.as_ptr(), 1);

        // 补偿 D3D9 NDC 半像素偏移，使全屏采样精确一对一落在 texel 中心
        let dx = -1.0 / (width as f32);
        let dy = 1.0 / (height as f32);
        let quad = [
            Live2dVertex {
                x: -1.0 + dx,
                y: 1.0 + dy,
                u: 0.0,
                v: 0.0,
            },
            Live2dVertex {
                x: 1.0 + dx,
                y: 1.0 + dy,
                u: 1.0,
                v: 0.0,
            },
            Live2dVertex {
                x: -1.0 + dx,
                y: -1.0 + dy,
                u: 0.0,
                v: 1.0,
            },
            Live2dVertex {
                x: 1.0 + dx,
                y: -1.0 + dy,
                u: 1.0,
                v: 1.0,
            },
        ];
        draw_primitive_up(
            device,
            D3DPT_TRIANGLESTRIP,
            2,
            quad.as_ptr().cast(),
            std::mem::size_of::<Live2dVertex>() as u32,
        );
        set_texture(device, 0, ptr::null_mut());
        Ok(())
    }

    unsafe fn submit_drawable_mesh(
        &mut self,
        device: *mut c_void,
        positions: &[live2d_runtime::CsmVector2],
        uvs: &[live2d_runtime::CsmVector2],
        indices: &[u16],
    ) {
        let vcount = positions.len().min(uvs.len());
        let prim_count = indices.len() / 3;
        if vcount == 0 || prim_count == 0 {
            return;
        }
        self.vertex_scratch.clear();
        self.vertex_scratch.reserve(vcount);
        for i in 0..vcount {
            self.vertex_scratch.push(Live2dVertex {
                x: positions[i].x,
                y: positions[i].y,
                u: uvs[i].x,
                v: uvs[i].y,
            });
        }
        draw_indexed_primitive_up(
            device,
            D3DPT_TRIANGLELIST,
            0,
            vcount as u32,
            prim_count as u32,
            indices.as_ptr().cast(),
            D3DFMT_INDEX16,
            self.vertex_scratch.as_ptr().cast(),
            std::mem::size_of::<Live2dVertex>() as u32,
        );
    }
}

impl Default for Live2DRenderer {
    fn default() -> Self {
        Self::new()
    }
}

pub struct BatchGuard {
    device: *mut c_void,
    state_block: *mut c_void,
    old_rt: *mut c_void,
}

impl Drop for BatchGuard {
    fn drop(&mut self) {
        unsafe {
            end_scene(self.device);
            if !self.old_rt.is_null() {
                set_render_target(self.device, 0, self.old_rt);
                release(self.old_rt);
            }
            if !self.state_block.is_null() {
                state_block_apply(self.state_block);
            }
        }
    }
}

fn build_mask_contexts(model: &Live2DModel) -> (Vec<MaskContext>, Vec<Option<usize>>) {
    let count = model.drawable_count();
    let mut key_to_ctx: HashMap<Vec<i32>, usize> = HashMap::new();
    let mut raw_groups: Vec<(Vec<i32>, Bounds2D)> = Vec::new();
    let mut drawable_map = vec![None; count];

    for (i, slot) in drawable_map.iter_mut().enumerate().take(count) {
        let d = model.drawable(i);
        if !d.visible || d.opacity <= 0.001 || d.masks.is_empty() {
            continue;
        }
        let mut key = d.masks.to_vec();
        key.sort_unstable();
        key.dedup();
        let ctx_idx = if let Some(&existing) = key_to_ctx.get(&key) {
            existing
        } else {
            let idx = raw_groups.len();
            key_to_ctx.insert(key.clone(), idx);
            raw_groups.push((key, Bounds2D::empty()));
            idx
        };
        *slot = Some(ctx_idx);
        let bounds = &mut raw_groups[ctx_idx].1;
        for v in d.positions {
            bounds.include(v.x, v.y);
        }
    }

    if raw_groups.is_empty() {
        return (Vec::new(), drawable_map);
    }

    let tile_count = raw_groups.len().div_ceil(4);
    let grid = (tile_count as f32).sqrt().ceil().max(1.0) as usize;
    let tile_step = 1.0 / (grid as f32);
    // 瓦片之间保留 2px 间隙，防止双线性过滤采到相邻瓦片的遮罩
    let margin = 2.0 / (MASK_RT_SIZE as f32);

    let mut contexts = Vec::with_capacity(raw_groups.len());
    for (idx, (mask_drawables, mut bounds)) in raw_groups.into_iter().enumerate() {
        if !bounds.is_valid() {
            bounds = model.body_bounds;
        }
        let pad_x = bounds.width() * 0.05;
        let pad_y = bounds.height() * 0.05;
        let mx0 = bounds.min_x - pad_x;
        let mx1 = bounds.max_x + pad_x;
        let my0 = bounds.min_y - pad_y;
        let my1 = bounds.max_y + pad_y;
        let mw = (mx1 - mx0).max(1e-4);
        let mh = (my1 - my0).max(1e-4);

        let tile = idx / 4;
        let channel = idx % 4;
        let tx = tile % grid;
        let ty = tile / grid;

        let u0 = tx as f32 * tile_step + margin;
        let u1 = (tx + 1) as f32 * tile_step - margin;
        let v0 = ty as f32 * tile_step + margin;
        let v1 = (ty + 1) as f32 * tile_step - margin;
        let uw = (u1 - u0).max(1e-4);
        let vh = (v1 - v0).max(1e-4);

        // u = u0 + (x - mx0) / mw * uw = x * (uw / mw) + (u0 - mx0 * uw / mw)
        // v = v0 + (my1 - y) / mh * vh = y * (-vh / mh) + (v0 + my1 * vh / mh)
        let uv_sx = uw / mw;
        let uv_tx = u0 - mx0 * uv_sx;
        let uv_sy = -vh / mh;
        let uv_ty = v0 + my1 * (vh / mh);

        // clipX = 2*u - 1 - 1/W, clipY = 1 - 2*v + 1/H
        let half_x = -1.0 / (MASK_RT_SIZE as f32);
        let half_y = 1.0 / (MASK_RT_SIZE as f32);
        let cx_s = 2.0 * uv_sx;
        let cx_t = 2.0 * uv_tx - 1.0 + half_x;
        let cy_s = -2.0 * uv_sy;
        let cy_t = 1.0 - 2.0 * uv_ty + half_y;

        let setup_proj = [
            cx_s, 0.0, 0.0, 0.0, 0.0, cy_s, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, cx_t, cy_t, 0.0, 1.0,
        ];

        contexts.push(MaskContext {
            mask_drawables,
            channel,
            u0,
            v0,
            u1,
            v1,
            uv_transform: [uv_sx, uv_sy, uv_tx, uv_ty],
            setup_proj,
        });
    }

    (contexts, drawable_map)
}
