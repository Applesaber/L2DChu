//! d3dx9_43 纹理创建钩子与 D3D9 SetTexture/Draw 零锁活跃追踪钩子

use std::ffi::{c_char, c_void, CStr};
use std::ptr;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use d3d9_renderer::d3d9_ffi::{D3DFMT_A8R8G8B8, D3D_OK};
use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleA, GetProcAddress};
use windows_sys::Win32::System::Memory::{VirtualProtect, PAGE_EXECUTE_READWRITE};

use crate::abi::{host_api, log_info, log_warn};
use crate::manager::{
    create_replacement_proxy, match_dds_file, match_dds_memory, CURRENT_FRAME, CURRENT_TEX0_PROXY,
};
use crate::proxy_texture::{is_proxy_texture, Live2DProxyTexture};

const D3DRTYPE_TEXTURE: u32 = 3;
const DEVICE_SET_TEXTURE_INDEX: usize = 65;
const DEVICE_DRAW_PRIMITIVE_INDEX: usize = 81;
const DEVICE_DRAW_INDEXED_PRIMITIVE_INDEX: usize = 82;

#[repr(C)]
pub struct D3dxImageInfo {
    pub width: u32,
    pub height: u32,
    pub depth: u32,
    pub mip_levels: u32,
    pub format: u32,
    pub resource_type: u32,
    pub image_file_format: u32,
}

type PfnTexFromFileExA = unsafe extern "system" fn(
    *mut c_void,
    *const c_char,
    u32,
    u32,
    u32,
    u32,
    u32,
    u32,
    u32,
    u32,
    u32,
    *mut D3dxImageInfo,
    *mut c_void,
    *mut *mut c_void,
) -> i32;

type PfnTexFromMemEx = unsafe extern "system" fn(
    *mut c_void,
    *const c_void,
    u32,
    u32,
    u32,
    u32,
    u32,
    u32,
    u32,
    u32,
    u32,
    u32,
    *mut D3dxImageInfo,
    *mut c_void,
    *mut *mut c_void,
) -> i32;

type PfnSetTexture = unsafe extern "system" fn(*mut c_void, u32, *mut c_void) -> i32;
type PfnDrawPrimitive = unsafe extern "system" fn(*mut c_void, u32, u32, u32) -> i32;
type PfnDrawIndexedPrimitive =
    unsafe extern "system" fn(*mut c_void, u32, i32, u32, u32, u32, u32) -> i32;

static D3DX_HOOKED: AtomicBool = AtomicBool::new(false);
static DEVICE_HOOKED: AtomicBool = AtomicBool::new(false);

static ORIG_TEX_FROM_FILE_A: AtomicUsize = AtomicUsize::new(0);
static ORIG_TEX_FROM_MEM: AtomicUsize = AtomicUsize::new(0);
static ORIG_SET_TEXTURE: AtomicUsize = AtomicUsize::new(0);
static ORIG_DRAW_PRIM: AtomicUsize = AtomicUsize::new(0);
static ORIG_DRAW_INDEXED: AtomicUsize = AtomicUsize::new(0);

/// 安装 d3dx9_43 与设备钩子（支持延迟加载，在 Present 首帧自动补挂）
pub unsafe fn ensure_runtime_hooks(device: *mut c_void) {
    if !D3DX_HOOKED.load(Ordering::Acquire) {
        try_install_d3dx_hooks();
    }
    if !device.is_null() && !DEVICE_HOOKED.load(Ordering::Acquire) {
        install_device_hooks(device);
    }
}

pub unsafe fn try_install_d3dx_hooks() {
    let hmod = GetModuleHandleA(b"d3dx9_43.dll\0".as_ptr());
    if hmod.is_null() {
        return;
    }
    if D3DX_HOOKED.swap(true, Ordering::SeqCst) {
        return;
    }

    let Some(api) = host_api() else {
        D3DX_HOOKED.store(false, Ordering::SeqCst);
        return;
    };
    let (Some(hook_create), Some(hook_enable)) = (api.hook_create, api.hook_enable) else {
        log_warn("AppleChu 未提供 hook_create/hook_enable，跳过 d3dx9 钩子");
        return;
    };

    let mut installed = 0usize;
    if let Some(target) = GetProcAddress(hmod, b"D3DXCreateTextureFromFileInMemoryEx\0".as_ptr()) {
        let mut orig = ptr::null_mut();
        if hook_create(
            target as *mut c_void,
            hk_tex_from_mem as *mut c_void,
            &mut orig,
        ) == 0
        {
            // 先写入 trampoline 再启用钩子，避免多线程并发进入钩子时读到空原函数指针
            ORIG_TEX_FROM_MEM.store(orig as usize, Ordering::SeqCst);
            if hook_enable(target as *mut c_void) == 0 {
                installed += 1;
            }
        }
    }
    if let Some(target) = GetProcAddress(hmod, b"D3DXCreateTextureFromFileExA\0".as_ptr()) {
        let mut orig = ptr::null_mut();
        if hook_create(
            target as *mut c_void,
            hk_tex_from_file_a as *mut c_void,
            &mut orig,
        ) == 0
        {
            ORIG_TEX_FROM_FILE_A.store(orig as usize, Ordering::SeqCst);
            if hook_enable(target as *mut c_void) == 0 {
                installed += 1;
            }
        }
    }

    if installed > 0 {
        log_info(&format!(
            "已通过 AppleChu 挂钩 {installed} 个 d3dx9_43 纹理加载入口"
        ));
    } else {
        log_warn("d3dx9_43 纹理加载钩子安装失败");
    }
}

unsafe fn install_device_hooks(device: *mut c_void) {
    if DEVICE_HOOKED.swap(true, Ordering::SeqCst) {
        return;
    }
    let vtbl = *(device as *const *mut usize);
    if vtbl.is_null() {
        DEVICE_HOOKED.store(false, Ordering::SeqCst);
        return;
    }
    patch_vtable_slot(
        vtbl,
        DEVICE_SET_TEXTURE_INDEX,
        hk_set_texture as *const () as usize,
        &ORIG_SET_TEXTURE,
    );
    patch_vtable_slot(
        vtbl,
        DEVICE_DRAW_PRIMITIVE_INDEX,
        hk_draw_primitive as *const () as usize,
        &ORIG_DRAW_PRIM,
    );
    patch_vtable_slot(
        vtbl,
        DEVICE_DRAW_INDEXED_PRIMITIVE_INDEX,
        hk_draw_indexed_primitive as *const () as usize,
        &ORIG_DRAW_INDEXED,
    );
    log_info("已安装 D3D9 SetTexture / Draw 可见性追踪与代理纹理自动解包钩子");
}

unsafe fn patch_vtable_slot(
    vtbl: *mut usize,
    index: usize,
    detour: usize,
    orig_store: &AtomicUsize,
) {
    let slot = vtbl.add(index);
    let current = *slot;
    if current == detour || orig_store.load(Ordering::SeqCst) != 0 {
        return;
    }
    let mut old_prot = 0u32;
    if VirtualProtect(
        slot as *const c_void,
        std::mem::size_of::<usize>(),
        PAGE_EXECUTE_READWRITE,
        &mut old_prot,
    ) != 0
    {
        orig_store.store(current, Ordering::SeqCst);
        *slot = detour;
        let mut tmp = 0u32;
        VirtualProtect(
            slot as *const c_void,
            std::mem::size_of::<usize>(),
            old_prot,
            &mut tmp,
        );
    }
}

unsafe extern "system" fn hk_tex_from_mem(
    device: *mut c_void,
    src_data: *const c_void,
    src_data_size: u32,
    width: u32,
    height: u32,
    mip_levels: u32,
    usage: u32,
    format: u32,
    pool: u32,
    filter: u32,
    mip_filter: u32,
    color_key: u32,
    info: *mut D3dxImageInfo,
    palette: *mut c_void,
    pp_texture: *mut *mut c_void,
) -> i32 {
    // 命中目标角色 DDS 时直接构造 Live2D 代理纹理，避免白白解码原 DDS 再释放
    if !device.is_null() && !src_data.is_null() && src_data_size > 128 && !pp_texture.is_null() {
        let slice = std::slice::from_raw_parts(src_data as *const u8, src_data_size as usize);
        crate::manager::trace_memory_dds_call(slice);
        if let Some(target) = match_dds_memory(slice) {
            if !DEVICE_HOOKED.load(Ordering::Acquire) {
                install_device_hooks(device);
            }
            if let Some(proxy) = create_replacement_proxy(device, &target) {
                *pp_texture = proxy;
                if !info.is_null() {
                    (*info).width = target.width;
                    (*info).height = target.height;
                    (*info).depth = 1;
                    (*info).mip_levels = 1;
                    (*info).format = D3DFMT_A8R8G8B8;
                    (*info).resource_type = D3DRTYPE_TEXTURE;
                }
                return D3D_OK;
            }
        }
    }

    let orig_addr = ORIG_TEX_FROM_MEM.load(Ordering::Acquire);
    if orig_addr == 0 {
        return -1;
    }
    let orig: PfnTexFromMemEx = std::mem::transmute(orig_addr);
    orig(
        device,
        src_data,
        src_data_size,
        width,
        height,
        mip_levels,
        usage,
        format,
        pool,
        filter,
        mip_filter,
        color_key,
        info,
        palette,
        pp_texture,
    )
}

unsafe extern "system" fn hk_tex_from_file_a(
    device: *mut c_void,
    src_file: *const c_char,
    width: u32,
    height: u32,
    mip_levels: u32,
    usage: u32,
    format: u32,
    pool: u32,
    filter: u32,
    mip_filter: u32,
    color_key: u32,
    info: *mut D3dxImageInfo,
    palette: *mut c_void,
    pp_texture: *mut *mut c_void,
) -> i32 {
    if !device.is_null() && !src_file.is_null() && !pp_texture.is_null() {
        if let Ok(path_str) = CStr::from_ptr(src_file).to_str() {
            crate::manager::trace_file_dds_call(path_str);
            if let Some(target) = match_dds_file(path_str) {
                if !DEVICE_HOOKED.load(Ordering::Acquire) {
                    install_device_hooks(device);
                }
                if let Some(proxy) = create_replacement_proxy(device, &target) {
                    *pp_texture = proxy;
                    if !info.is_null() {
                        (*info).width = target.width;
                        (*info).height = target.height;
                        (*info).depth = 1;
                        (*info).mip_levels = 1;
                        (*info).format = D3DFMT_A8R8G8B8;
                        (*info).resource_type = D3DRTYPE_TEXTURE;
                    }
                    return D3D_OK;
                }
            }
        }
    }

    let orig_addr = ORIG_TEX_FROM_FILE_A.load(Ordering::Acquire);
    if orig_addr == 0 {
        return -1;
    }
    let orig: PfnTexFromFileExA = std::mem::transmute(orig_addr);
    orig(
        device, src_file, width, height, mip_levels, usage, format, pool, filter, mip_filter,
        color_key, info, palette, pp_texture,
    )
}

unsafe extern "system" fn hk_set_texture(
    device: *mut c_void,
    stage: u32,
    mut tex: *mut c_void,
) -> i32 {
    if is_proxy_texture(tex) {
        let proxy = &*(tex as *const Live2DProxyTexture);
        proxy.mark_seen(CURRENT_FRAME.load(Ordering::Relaxed));
        if stage == 0 {
            CURRENT_TEX0_PROXY.store(tex as usize, Ordering::Relaxed);
        }
        // 将代理对象解包为原生 D3D9 RT 指针传给驱动
        tex = proxy.inner_rt();
    } else if stage == 0 {
        CURRENT_TEX0_PROXY.store(0, Ordering::Relaxed);
    }

    let orig_addr = ORIG_SET_TEXTURE.load(Ordering::Acquire);
    if orig_addr == 0 {
        return D3D_OK;
    }
    let orig: PfnSetTexture = std::mem::transmute(orig_addr);
    orig(device, stage, tex)
}

#[inline]
unsafe fn touch_bound_proxy() {
    let addr = CURRENT_TEX0_PROXY.load(Ordering::Relaxed);
    if addr != 0 {
        let proxy = &*(addr as *const Live2DProxyTexture);
        proxy.mark_seen(CURRENT_FRAME.load(Ordering::Relaxed));
    }
}

unsafe extern "system" fn hk_draw_primitive(
    device: *mut c_void,
    prim_type: u32,
    start_vertex: u32,
    prim_count: u32,
) -> i32 {
    touch_bound_proxy();
    let orig_addr = ORIG_DRAW_PRIM.load(Ordering::Acquire);
    if orig_addr == 0 {
        return D3D_OK;
    }
    let orig: PfnDrawPrimitive = std::mem::transmute(orig_addr);
    orig(device, prim_type, start_vertex, prim_count)
}

unsafe extern "system" fn hk_draw_indexed_primitive(
    device: *mut c_void,
    prim_type: u32,
    base_vertex: i32,
    min_index: u32,
    num_vertices: u32,
    start_index: u32,
    prim_count: u32,
) -> i32 {
    touch_bound_proxy();
    let orig_addr = ORIG_DRAW_INDEXED.load(Ordering::Acquire);
    if orig_addr == 0 {
        return D3D_OK;
    }
    let orig: PfnDrawIndexedPrimitive = std::mem::transmute(orig_addr);
    orig(
        device,
        prim_type,
        base_vertex,
        min_index,
        num_vertices,
        start_index,
        prim_count,
    )
}
