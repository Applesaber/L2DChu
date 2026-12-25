//! D3D9 原生 COM 虚表封装，避免重型绑定依赖并保持与 AppleChu 一致的底层控制

use std::ffi::c_void;
use std::ptr;

pub const D3D_SDK_VERSION: u32 = 32;
pub const D3D_OK: i32 = 0;

pub const D3DFMT_A8R8G8B8: u32 = 21;
pub const D3DFMT_INDEX16: u32 = 101;
pub const D3DPOOL_DEFAULT: u32 = 0;
pub const D3DPOOL_MANAGED: u32 = 1;
pub const D3DPOOL_SYSTEMMEM: u32 = 2;
pub const D3DUSAGE_RENDERTARGET: u32 = 0x0000_0001;
pub const D3DUSAGE_DYNAMIC: u32 = 0x0000_0200;
pub const D3DLOCK_READONLY: u32 = 0x0000_0010;
pub const D3DCLEAR_TARGET: u32 = 0x0000_0001;
pub const D3DSBT_ALL: u32 = 1;
pub const D3DPT_TRIANGLELIST: u32 = 4;
pub const D3DPT_TRIANGLESTRIP: u32 = 5;

pub const D3DRS_ZENABLE: u32 = 7;
pub const D3DRS_FILLMODE: u32 = 8;
pub const D3DRS_ZWRITEENABLE: u32 = 14;
pub const D3DRS_ALPHATESTENABLE: u32 = 15;
pub const D3DRS_SRCBLEND: u32 = 19;
pub const D3DRS_DESTBLEND: u32 = 20;
pub const D3DRS_CULLMODE: u32 = 22;
pub const D3DRS_ALPHABLENDENABLE: u32 = 27;
pub const D3DRS_FOGENABLE: u32 = 28;
pub const D3DRS_STENCILENABLE: u32 = 52;
pub const D3DRS_LIGHTING: u32 = 137;
pub const D3DRS_COLORWRITEENABLE: u32 = 168;
pub const D3DRS_SCISSORTESTENABLE: u32 = 174;
pub const D3DRS_SEPARATEALPHABLENDENABLE: u32 = 206;
pub const D3DRS_SRCBLENDALPHA: u32 = 207;
pub const D3DRS_DESTBLENDALPHA: u32 = 208;
pub const D3DRS_SRGBWRITEENABLE: u32 = 194;

pub const D3DCULL_NONE: u32 = 1;
pub const D3DCULL_CW: u32 = 2;
pub const D3DCULL_CCW: u32 = 3;
pub const D3DFILL_SOLID: u32 = 3;

pub const D3DBLEND_ZERO: u32 = 1;
pub const D3DBLEND_ONE: u32 = 2;
pub const D3DBLEND_SRCALPHA: u32 = 5;
pub const D3DBLEND_INVSRCALPHA: u32 = 6;
pub const D3DBLEND_DESTCOLOR: u32 = 9;

pub const D3DSAMP_ADDRESSU: u32 = 1;
pub const D3DSAMP_ADDRESSV: u32 = 2;
pub const D3DSAMP_MAGFILTER: u32 = 5;
pub const D3DSAMP_MINFILTER: u32 = 6;
pub const D3DSAMP_MIPFILTER: u32 = 7;
pub const D3DSAMP_SRGBTEXTURE: u32 = 11;

pub const D3DTADDRESS_CLAMP: u32 = 3;
pub const D3DTEXF_NONE: u32 = 0;
pub const D3DTEXF_POINT: u32 = 1;
pub const D3DTEXF_LINEAR: u32 = 2;

pub const D3DDECLTYPE_FLOAT2: u8 = 1;
pub const D3DDECLTYPE_UNUSED: u8 = 17;
pub const D3DDECLMETHOD_DEFAULT: u8 = 0;
pub const D3DDECLUSAGE_POSITION: u8 = 0;
pub const D3DDECLUSAGE_TEXCOORD: u8 = 5;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct D3dViewport9 {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
    pub min_z: f32,
    pub max_z: f32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct D3dLockedRect {
    pub pitch: i32,
    pub bits: *mut c_void,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct D3dVertexElement9 {
    pub stream: u16,
    pub offset: u16,
    pub ty: u8,
    pub method: u8,
    pub usage: u8,
    pub usage_index: u8,
}

impl D3dVertexElement9 {
    pub const END: Self = Self {
        stream: 0xFF,
        offset: 0,
        ty: D3DDECLTYPE_UNUSED,
        method: 0,
        usage: 0,
        usage_index: 0,
    };
}

#[inline]
pub unsafe fn vtable_entry(obj: *mut c_void, index: usize) -> *const c_void {
    let vtable = *(obj as *const *const *const c_void);
    *vtable.add(index)
}

#[inline]
pub unsafe fn add_ref(obj: *mut c_void) -> u32 {
    if obj.is_null() {
        return 0;
    }
    let func: unsafe extern "system" fn(*mut c_void) -> u32 =
        std::mem::transmute(vtable_entry(obj, 1));
    func(obj)
}

#[inline]
pub unsafe fn release(obj: *mut c_void) -> u32 {
    if obj.is_null() {
        return 0;
    }
    let func: unsafe extern "system" fn(*mut c_void) -> u32 =
        std::mem::transmute(vtable_entry(obj, 2));
    func(obj)
}

pub unsafe fn create_texture(
    device: *mut c_void,
    width: u32,
    height: u32,
    levels: u32,
    usage: u32,
    format: u32,
    pool: u32,
) -> Result<*mut c_void, i32> {
    let func: unsafe extern "system" fn(
        *mut c_void,
        u32,
        u32,
        u32,
        u32,
        u32,
        u32,
        *mut *mut c_void,
        *mut c_void,
    ) -> i32 = std::mem::transmute(vtable_entry(device, 23));
    let mut out = ptr::null_mut();
    let hr = func(
        device,
        width,
        height,
        levels,
        usage,
        format,
        pool,
        &mut out,
        ptr::null_mut(),
    );
    if hr >= 0 && !out.is_null() {
        Ok(out)
    } else {
        Err(hr)
    }
}

pub unsafe fn get_render_target_data(
    device: *mut c_void,
    rt_surf: *mut c_void,
    sys_surf: *mut c_void,
) -> i32 {
    let func: unsafe extern "system" fn(*mut c_void, *mut c_void, *mut c_void) -> i32 =
        std::mem::transmute(vtable_entry(device, 32));
    func(device, rt_surf, sys_surf)
}

pub unsafe fn create_offscreen_plain_surface(
    device: *mut c_void,
    width: u32,
    height: u32,
    format: u32,
    pool: u32,
) -> Result<*mut c_void, i32> {
    let func: unsafe extern "system" fn(
        *mut c_void,
        u32,
        u32,
        u32,
        u32,
        *mut *mut c_void,
        *mut c_void,
    ) -> i32 = std::mem::transmute(vtable_entry(device, 36));
    let mut out = ptr::null_mut();
    let hr = func(
        device,
        width,
        height,
        format,
        pool,
        &mut out,
        ptr::null_mut(),
    );
    if hr >= 0 && !out.is_null() {
        Ok(out)
    } else {
        Err(hr)
    }
}

pub unsafe fn set_render_target(device: *mut c_void, idx: u32, surf: *mut c_void) -> i32 {
    let func: unsafe extern "system" fn(*mut c_void, u32, *mut c_void) -> i32 =
        std::mem::transmute(vtable_entry(device, 37));
    func(device, idx, surf)
}

pub unsafe fn get_render_target(device: *mut c_void, idx: u32) -> Result<*mut c_void, i32> {
    let func: unsafe extern "system" fn(*mut c_void, u32, *mut *mut c_void) -> i32 =
        std::mem::transmute(vtable_entry(device, 38));
    let mut out = ptr::null_mut();
    let hr = func(device, idx, &mut out);
    if hr >= 0 {
        Ok(out)
    } else {
        Err(hr)
    }
}

pub unsafe fn begin_scene(device: *mut c_void) -> i32 {
    let func: unsafe extern "system" fn(*mut c_void) -> i32 =
        std::mem::transmute(vtable_entry(device, 41));
    func(device)
}

pub unsafe fn end_scene(device: *mut c_void) -> i32 {
    let func: unsafe extern "system" fn(*mut c_void) -> i32 =
        std::mem::transmute(vtable_entry(device, 42));
    func(device)
}

pub unsafe fn clear(device: *mut c_void, flags: u32, color: u32) -> i32 {
    let func: unsafe extern "system" fn(
        *mut c_void,
        u32,
        *const c_void,
        u32,
        u32,
        f32,
        u32,
    ) -> i32 = std::mem::transmute(vtable_entry(device, 43));
    func(device, 0, ptr::null(), flags, color, 1.0, 0)
}

pub unsafe fn set_viewport(device: *mut c_void, vp: &D3dViewport9) -> i32 {
    let func: unsafe extern "system" fn(*mut c_void, *const D3dViewport9) -> i32 =
        std::mem::transmute(vtable_entry(device, 47));
    func(device, vp)
}

pub unsafe fn set_render_state(device: *mut c_void, state: u32, value: u32) -> i32 {
    let func: unsafe extern "system" fn(*mut c_void, u32, u32) -> i32 =
        std::mem::transmute(vtable_entry(device, 57));
    func(device, state, value)
}

pub unsafe fn create_state_block(device: *mut c_void, ty: u32) -> Result<*mut c_void, i32> {
    let func: unsafe extern "system" fn(*mut c_void, u32, *mut *mut c_void) -> i32 =
        std::mem::transmute(vtable_entry(device, 59));
    let mut sb = ptr::null_mut();
    let hr = func(device, ty, &mut sb);
    if hr >= 0 && !sb.is_null() {
        Ok(sb)
    } else {
        Err(hr)
    }
}

pub unsafe fn state_block_capture(sb: *mut c_void) -> i32 {
    let func: unsafe extern "system" fn(*mut c_void) -> i32 =
        std::mem::transmute(vtable_entry(sb, 4));
    func(sb)
}

pub unsafe fn state_block_apply(sb: *mut c_void) -> i32 {
    let func: unsafe extern "system" fn(*mut c_void) -> i32 =
        std::mem::transmute(vtable_entry(sb, 5));
    func(sb)
}

pub unsafe fn set_texture(device: *mut c_void, stage: u32, tex: *mut c_void) -> i32 {
    let func: unsafe extern "system" fn(*mut c_void, u32, *mut c_void) -> i32 =
        std::mem::transmute(vtable_entry(device, 65));
    func(device, stage, tex)
}

pub unsafe fn set_sampler_state(device: *mut c_void, sampler: u32, ty: u32, value: u32) -> i32 {
    let func: unsafe extern "system" fn(*mut c_void, u32, u32, u32) -> i32 =
        std::mem::transmute(vtable_entry(device, 69));
    func(device, sampler, ty, value)
}

pub unsafe fn draw_primitive_up(
    device: *mut c_void,
    prim_type: u32,
    prim_count: u32,
    verts: *const c_void,
    stride: u32,
) -> i32 {
    let func: unsafe extern "system" fn(*mut c_void, u32, u32, *const c_void, u32) -> i32 =
        std::mem::transmute(vtable_entry(device, 83));
    func(device, prim_type, prim_count, verts, stride)
}

#[allow(clippy::too_many_arguments)]
pub unsafe fn draw_indexed_primitive_up(
    device: *mut c_void,
    prim_type: u32,
    min_vertex_index: u32,
    num_vertices: u32,
    prim_count: u32,
    index_data: *const c_void,
    index_fmt: u32,
    vertex_data: *const c_void,
    vertex_stride: u32,
) -> i32 {
    let func: unsafe extern "system" fn(
        *mut c_void,
        u32,
        u32,
        u32,
        u32,
        *const c_void,
        u32,
        *const c_void,
        u32,
    ) -> i32 = std::mem::transmute(vtable_entry(device, 84));
    func(
        device,
        prim_type,
        min_vertex_index,
        num_vertices,
        prim_count,
        index_data,
        index_fmt,
        vertex_data,
        vertex_stride,
    )
}

pub unsafe fn create_vertex_declaration(
    device: *mut c_void,
    elements: *const D3dVertexElement9,
) -> Result<*mut c_void, i32> {
    let func: unsafe extern "system" fn(
        *mut c_void,
        *const D3dVertexElement9,
        *mut *mut c_void,
    ) -> i32 = std::mem::transmute(vtable_entry(device, 86));
    let mut out = ptr::null_mut();
    let hr = func(device, elements, &mut out);
    if hr >= 0 && !out.is_null() {
        Ok(out)
    } else {
        Err(hr)
    }
}

pub unsafe fn set_vertex_declaration(device: *mut c_void, decl: *mut c_void) -> i32 {
    let func: unsafe extern "system" fn(*mut c_void, *mut c_void) -> i32 =
        std::mem::transmute(vtable_entry(device, 87));
    func(device, decl)
}

pub unsafe fn create_vertex_shader(
    device: *mut c_void,
    bytecode: *const u32,
) -> Result<*mut c_void, i32> {
    let func: unsafe extern "system" fn(*mut c_void, *const u32, *mut *mut c_void) -> i32 =
        std::mem::transmute(vtable_entry(device, 91));
    let mut out = ptr::null_mut();
    let hr = func(device, bytecode, &mut out);
    if hr >= 0 && !out.is_null() {
        Ok(out)
    } else {
        Err(hr)
    }
}

pub unsafe fn set_vertex_shader(device: *mut c_void, shader: *mut c_void) -> i32 {
    let func: unsafe extern "system" fn(*mut c_void, *mut c_void) -> i32 =
        std::mem::transmute(vtable_entry(device, 92));
    func(device, shader)
}

pub unsafe fn set_vertex_shader_constant_f(
    device: *mut c_void,
    start_reg: u32,
    data: *const f32,
    vec4_count: u32,
) -> i32 {
    let func: unsafe extern "system" fn(*mut c_void, u32, *const f32, u32) -> i32 =
        std::mem::transmute(vtable_entry(device, 94));
    func(device, start_reg, data, vec4_count)
}

pub unsafe fn create_pixel_shader(
    device: *mut c_void,
    bytecode: *const u32,
) -> Result<*mut c_void, i32> {
    let func: unsafe extern "system" fn(*mut c_void, *const u32, *mut *mut c_void) -> i32 =
        std::mem::transmute(vtable_entry(device, 106));
    let mut out = ptr::null_mut();
    let hr = func(device, bytecode, &mut out);
    if hr >= 0 && !out.is_null() {
        Ok(out)
    } else {
        Err(hr)
    }
}

pub unsafe fn set_pixel_shader(device: *mut c_void, shader: *mut c_void) -> i32 {
    let func: unsafe extern "system" fn(*mut c_void, *mut c_void) -> i32 =
        std::mem::transmute(vtable_entry(device, 107));
    func(device, shader)
}

pub unsafe fn set_pixel_shader_constant_f(
    device: *mut c_void,
    start_reg: u32,
    data: *const f32,
    vec4_count: u32,
) -> i32 {
    let func: unsafe extern "system" fn(*mut c_void, u32, *const f32, u32) -> i32 =
        std::mem::transmute(vtable_entry(device, 109));
    func(device, start_reg, data, vec4_count)
}

pub unsafe fn texture_get_surface_level(tex: *mut c_void, level: u32) -> Result<*mut c_void, i32> {
    let func: unsafe extern "system" fn(*mut c_void, u32, *mut *mut c_void) -> i32 =
        std::mem::transmute(vtable_entry(tex, 18));
    let mut out = ptr::null_mut();
    let hr = func(tex, level, &mut out);
    if hr >= 0 && !out.is_null() {
        Ok(out)
    } else {
        Err(hr)
    }
}

pub unsafe fn texture_lock_rect(
    tex: *mut c_void,
    level: u32,
    flags: u32,
) -> Result<D3dLockedRect, i32> {
    let func: unsafe extern "system" fn(
        *mut c_void,
        u32,
        *mut D3dLockedRect,
        *const c_void,
        u32,
    ) -> i32 = std::mem::transmute(vtable_entry(tex, 19));
    let mut lr = D3dLockedRect {
        pitch: 0,
        bits: ptr::null_mut(),
    };
    let hr = func(tex, level, &mut lr, ptr::null(), flags);
    if hr >= 0 {
        Ok(lr)
    } else {
        Err(hr)
    }
}

pub unsafe fn texture_unlock_rect(tex: *mut c_void, level: u32) -> i32 {
    let func: unsafe extern "system" fn(*mut c_void, u32) -> i32 =
        std::mem::transmute(vtable_entry(tex, 20));
    func(tex, level)
}

pub unsafe fn surface_lock_rect(surf: *mut c_void, flags: u32) -> Result<D3dLockedRect, i32> {
    let func: unsafe extern "system" fn(
        *mut c_void,
        *mut D3dLockedRect,
        *const c_void,
        u32,
    ) -> i32 = std::mem::transmute(vtable_entry(surf, 13));
    let mut lr = D3dLockedRect {
        pitch: 0,
        bits: ptr::null_mut(),
    };
    let hr = func(surf, &mut lr, ptr::null(), flags);
    if hr >= 0 {
        Ok(lr)
    } else {
        Err(hr)
    }
}

pub unsafe fn surface_unlock_rect(surf: *mut c_void) -> i32 {
    let func: unsafe extern "system" fn(*mut c_void) -> i32 =
        std::mem::transmute(vtable_entry(surf, 14));
    func(surf)
}
