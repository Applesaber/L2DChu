//! IDirect3DTexture9 COM 代理对象（Live2DProxyTexture）
//!
//! 解决 D3D9 三个核心难题：
//! 1. Reset 安全：游戏以为纹理是 POOL_MANAGED 不会在 Reset 前释放，代理层独自持有 POOL_DEFAULT RT，
//!    可在 on_reset(phase=0) 将内部 RT 引用计数清零并在 phase=1 无缝重建
//! 2. 精确生命周期：游戏 Release 代理至 0 时自动销毁内部 RT 并通知管理器释放模型引用
//! 3. O(1) 识别：比较首字 vtable 指针即可在 SetTexture 热路径零锁识别并解包

use std::ffi::c_void;
use std::ptr;
use std::sync::atomic::{AtomicBool, AtomicPtr, AtomicU32, AtomicU64, Ordering};

use d3d9_renderer::d3d9_ffi::{
    create_texture, release, vtable_entry, D3DFMT_A8R8G8B8, D3DPOOL_DEFAULT, D3DUSAGE_RENDERTARGET,
    D3D_OK,
};

use crate::manager;

const E_NOINTERFACE: i32 = 0x8000_4002u32 as i32;
const D3DERR_INVALIDCALL: i32 = 0x8876_086Cu32 as i32;
const D3DRTYPE_TEXTURE: u32 = 3;

#[repr(C)]
#[derive(Clone, Copy, Eq, PartialEq)]
pub struct Guid {
    pub data1: u32,
    pub data2: u16,
    pub data3: u16,
    pub data4: [u8; 8],
}

const IID_IUNKNOWN: Guid = Guid {
    data1: 0x0000_0000,
    data2: 0x0000,
    data3: 0x0000,
    data4: [0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46],
};
const IID_IDIRECT3DRESOURCE9: Guid = Guid {
    data1: 0x05EE_C05D,
    data2: 0x8F7D,
    data3: 0x4362,
    data4: [0xB9, 0x99, 0xD1, 0xBA, 0xF3, 0x57, 0xC7, 0x04],
};
const IID_IDIRECT3DBASETEXTURE9: Guid = Guid {
    data1: 0x580C_A87E,
    data2: 0x1D3C,
    data3: 0x4D54,
    data4: [0x99, 0x1D, 0xB7, 0xD3, 0xE3, 0xC2, 0x98, 0xCE],
};
const IID_IDIRECT3DTEXTURE9: Guid = Guid {
    data1: 0x85C3_1227,
    data2: 0x3DE5,
    data3: 0x4F00,
    data4: [0x9B, 0x3A, 0xF1, 0x1A, 0xC3, 0x8C, 0x18, 0xB5],
};

#[repr(C)]
struct D3dSurfaceDesc {
    format: u32,
    res_type: u32,
    usage: u32,
    pool: u32,
    multisample_type: u32,
    multisample_quality: u32,
    width: u32,
    height: u32,
}

#[repr(C)]
pub struct ProxyTextureVtbl {
    query_interface: unsafe extern "system" fn(*mut c_void, *const Guid, *mut *mut c_void) -> i32,
    add_ref: unsafe extern "system" fn(*mut c_void) -> u32,
    release: unsafe extern "system" fn(*mut c_void) -> u32,
    get_device: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> i32,
    set_private_data:
        unsafe extern "system" fn(*mut c_void, *const Guid, *const c_void, u32, u32) -> i32,
    get_private_data:
        unsafe extern "system" fn(*mut c_void, *const Guid, *mut c_void, *mut u32) -> i32,
    free_private_data: unsafe extern "system" fn(*mut c_void, *const Guid) -> i32,
    set_priority: unsafe extern "system" fn(*mut c_void, u32) -> u32,
    get_priority: unsafe extern "system" fn(*mut c_void) -> u32,
    preload: unsafe extern "system" fn(*mut c_void),
    get_type: unsafe extern "system" fn(*mut c_void) -> u32,
    set_lod: unsafe extern "system" fn(*mut c_void, u32) -> u32,
    get_lod: unsafe extern "system" fn(*mut c_void) -> u32,
    get_level_count: unsafe extern "system" fn(*mut c_void) -> u32,
    set_autogen_filter_type: unsafe extern "system" fn(*mut c_void, u32) -> i32,
    get_autogen_filter_type: unsafe extern "system" fn(*mut c_void) -> u32,
    generate_mip_sublevels: unsafe extern "system" fn(*mut c_void),
    get_level_desc: unsafe extern "system" fn(*mut c_void, u32, *mut D3dSurfaceDesc) -> i32,
    get_surface_level: unsafe extern "system" fn(*mut c_void, u32, *mut *mut c_void) -> i32,
    lock_rect: unsafe extern "system" fn(*mut c_void, u32, *mut c_void, *const c_void, u32) -> i32,
    unlock_rect: unsafe extern "system" fn(*mut c_void, u32) -> i32,
    add_dirty_rect: unsafe extern "system" fn(*mut c_void, *const c_void) -> i32,
}

static PROXY_VTBL: ProxyTextureVtbl = ProxyTextureVtbl {
    query_interface: proxy_query_interface,
    add_ref: proxy_add_ref,
    release: proxy_release,
    get_device: proxy_get_device,
    set_private_data: proxy_set_private_data,
    get_private_data: proxy_get_private_data,
    free_private_data: proxy_free_private_data,
    set_priority: proxy_set_priority,
    get_priority: proxy_get_priority,
    preload: proxy_preload,
    get_type: proxy_get_type,
    set_lod: proxy_set_lod,
    get_lod: proxy_get_lod,
    get_level_count: proxy_get_level_count,
    set_autogen_filter_type: proxy_set_autogen_filter_type,
    get_autogen_filter_type: proxy_get_autogen_filter_type,
    generate_mip_sublevels: proxy_generate_mip_sublevels,
    get_level_desc: proxy_get_level_desc,
    get_surface_level: proxy_get_surface_level,
    lock_rect: proxy_lock_rect,
    unlock_rect: proxy_unlock_rect,
    add_dirty_rect: proxy_add_dirty_rect,
};

#[repr(C)]
pub struct Live2DProxyTexture {
    vtable: *const ProxyTextureVtbl,
    ref_count: AtomicU32,
    inner_rt: AtomicPtr<c_void>,
    pub device: *mut c_void,
    pub mount_index: usize,
    pub size_index: u8,
    pub width: u32,
    pub height: u32,
    pub last_seen_frame: AtomicU64,
    pub needs_initial_render: AtomicBool,
    pub last_render_sec_bits: AtomicU64,
}

unsafe impl Send for Live2DProxyTexture {}
unsafe impl Sync for Live2DProxyTexture {}

impl Live2DProxyTexture {
    pub unsafe fn create(
        device: *mut c_void,
        mount_index: usize,
        size_index: u8,
        width: u32,
        height: u32,
    ) -> Result<*mut Self, i32> {
        let rt = create_texture(
            device,
            width,
            height,
            1,
            D3DUSAGE_RENDERTARGET,
            D3DFMT_A8R8G8B8,
            D3DPOOL_DEFAULT,
        )?;
        let boxed = Box::new(Self {
            vtable: &PROXY_VTBL,
            ref_count: AtomicU32::new(1),
            inner_rt: AtomicPtr::new(rt),
            device,
            mount_index,
            size_index,
            width,
            height,
            last_seen_frame: AtomicU64::new(0),
            needs_initial_render: AtomicBool::new(true),
            last_render_sec_bits: AtomicU64::new(0),
        });
        Ok(Box::into_raw(boxed))
    }

    #[inline]
    pub fn inner_rt(&self) -> *mut c_void {
        self.inner_rt.load(Ordering::Acquire)
    }

    #[inline]
    pub fn mark_seen(&self, frame: u64) {
        self.last_seen_frame.store(frame, Ordering::Relaxed);
    }

    #[inline]
    pub fn last_render_sec(&self) -> f64 {
        f64::from_bits(self.last_render_sec_bits.load(Ordering::Relaxed))
    }

    #[inline]
    pub fn set_last_render_sec(&self, sec: f64) {
        self.last_render_sec_bits
            .store(sec.to_bits(), Ordering::Relaxed);
    }

    pub unsafe fn release_inner_rt(&self) {
        let old = self.inner_rt.swap(ptr::null_mut(), Ordering::AcqRel);
        if !old.is_null() {
            release(old);
        }
    }

    pub unsafe fn recreate_inner_rt(&self, device: *mut c_void) -> Result<(), i32> {
        self.release_inner_rt();
        let rt = create_texture(
            device,
            self.width,
            self.height,
            1,
            D3DUSAGE_RENDERTARGET,
            D3DFMT_A8R8G8B8,
            D3DPOOL_DEFAULT,
        )?;
        self.inner_rt.store(rt, Ordering::Release);
        self.needs_initial_render.store(true, Ordering::Release);
        Ok(())
    }
}

/// 通过比对首字 COM 虚表地址做 O(1) 零锁识别
#[inline]
pub unsafe fn is_proxy_texture(tex: *mut c_void) -> bool {
    if tex.is_null() {
        return false;
    }
    let vtbl = *(tex as *const usize);
    vtbl == (&PROXY_VTBL as *const ProxyTextureVtbl as usize)
}

#[inline]
unsafe fn as_proxy(this: *mut c_void) -> &'static Live2DProxyTexture {
    &*(this as *const Live2DProxyTexture)
}

unsafe extern "system" fn proxy_query_interface(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> i32 {
    if ppv.is_null() {
        return E_NOINTERFACE;
    }
    if !riid.is_null() {
        let g = *riid;
        if g == IID_IUNKNOWN
            || g == IID_IDIRECT3DRESOURCE9
            || g == IID_IDIRECT3DBASETEXTURE9
            || g == IID_IDIRECT3DTEXTURE9
        {
            proxy_add_ref(this);
            *ppv = this;
            return D3D_OK;
        }
    }
    *ppv = ptr::null_mut();
    E_NOINTERFACE
}

unsafe extern "system" fn proxy_add_ref(this: *mut c_void) -> u32 {
    as_proxy(this).ref_count.fetch_add(1, Ordering::Relaxed) + 1
}

unsafe extern "system" fn proxy_release(this: *mut c_void) -> u32 {
    let prev = as_proxy(this).ref_count.fetch_sub(1, Ordering::Release);
    if prev == 1 {
        std::sync::atomic::fence(Ordering::Acquire);
        let ptr_self = this as *mut Live2DProxyTexture;
        manager::on_proxy_destroyed(ptr_self);
        (*ptr_self).release_inner_rt();
        drop(Box::from_raw(ptr_self));
        0
    } else {
        prev.saturating_sub(1)
    }
}

unsafe extern "system" fn proxy_get_device(this: *mut c_void, pp_dev: *mut *mut c_void) -> i32 {
    let rt = as_proxy(this).inner_rt();
    if rt.is_null() {
        return D3DERR_INVALIDCALL;
    }
    let f: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> i32 =
        std::mem::transmute(vtable_entry(rt, 3));
    f(rt, pp_dev)
}

unsafe extern "system" fn proxy_set_private_data(
    this: *mut c_void,
    guid: *const Guid,
    data: *const c_void,
    size: u32,
    flags: u32,
) -> i32 {
    let rt = as_proxy(this).inner_rt();
    if rt.is_null() {
        return D3DERR_INVALIDCALL;
    }
    let f: unsafe extern "system" fn(*mut c_void, *const Guid, *const c_void, u32, u32) -> i32 =
        std::mem::transmute(vtable_entry(rt, 4));
    f(rt, guid, data, size, flags)
}

unsafe extern "system" fn proxy_get_private_data(
    this: *mut c_void,
    guid: *const Guid,
    data: *mut c_void,
    size: *mut u32,
) -> i32 {
    let rt = as_proxy(this).inner_rt();
    if rt.is_null() {
        return D3DERR_INVALIDCALL;
    }
    let f: unsafe extern "system" fn(*mut c_void, *const Guid, *mut c_void, *mut u32) -> i32 =
        std::mem::transmute(vtable_entry(rt, 5));
    f(rt, guid, data, size)
}

unsafe extern "system" fn proxy_free_private_data(this: *mut c_void, guid: *const Guid) -> i32 {
    let rt = as_proxy(this).inner_rt();
    if rt.is_null() {
        return D3DERR_INVALIDCALL;
    }
    let f: unsafe extern "system" fn(*mut c_void, *const Guid) -> i32 =
        std::mem::transmute(vtable_entry(rt, 6));
    f(rt, guid)
}

unsafe extern "system" fn proxy_set_priority(this: *mut c_void, prio: u32) -> u32 {
    let rt = as_proxy(this).inner_rt();
    if rt.is_null() {
        return 0;
    }
    let f: unsafe extern "system" fn(*mut c_void, u32) -> u32 =
        std::mem::transmute(vtable_entry(rt, 7));
    f(rt, prio)
}

unsafe extern "system" fn proxy_get_priority(this: *mut c_void) -> u32 {
    let rt = as_proxy(this).inner_rt();
    if rt.is_null() {
        return 0;
    }
    let f: unsafe extern "system" fn(*mut c_void) -> u32 = std::mem::transmute(vtable_entry(rt, 8));
    f(rt)
}

unsafe extern "system" fn proxy_preload(this: *mut c_void) {
    let rt = as_proxy(this).inner_rt();
    if !rt.is_null() {
        let f: unsafe extern "system" fn(*mut c_void) = std::mem::transmute(vtable_entry(rt, 9));
        f(rt);
    }
}

unsafe extern "system" fn proxy_get_type(_this: *mut c_void) -> u32 {
    D3DRTYPE_TEXTURE
}

unsafe extern "system" fn proxy_set_lod(this: *mut c_void, lod: u32) -> u32 {
    let rt = as_proxy(this).inner_rt();
    if rt.is_null() {
        return 0;
    }
    let f: unsafe extern "system" fn(*mut c_void, u32) -> u32 =
        std::mem::transmute(vtable_entry(rt, 11));
    f(rt, lod)
}

unsafe extern "system" fn proxy_get_lod(this: *mut c_void) -> u32 {
    let rt = as_proxy(this).inner_rt();
    if rt.is_null() {
        return 0;
    }
    let f: unsafe extern "system" fn(*mut c_void) -> u32 =
        std::mem::transmute(vtable_entry(rt, 12));
    f(rt)
}

unsafe extern "system" fn proxy_get_level_count(_this: *mut c_void) -> u32 {
    1
}

unsafe extern "system" fn proxy_set_autogen_filter_type(this: *mut c_void, ft: u32) -> i32 {
    let rt = as_proxy(this).inner_rt();
    if rt.is_null() {
        return D3D_OK;
    }
    let f: unsafe extern "system" fn(*mut c_void, u32) -> i32 =
        std::mem::transmute(vtable_entry(rt, 14));
    f(rt, ft)
}

unsafe extern "system" fn proxy_get_autogen_filter_type(this: *mut c_void) -> u32 {
    let rt = as_proxy(this).inner_rt();
    if rt.is_null() {
        return 0;
    }
    let f: unsafe extern "system" fn(*mut c_void) -> u32 =
        std::mem::transmute(vtable_entry(rt, 15));
    f(rt)
}

unsafe extern "system" fn proxy_generate_mip_sublevels(_this: *mut c_void) {}

unsafe extern "system" fn proxy_get_level_desc(
    this: *mut c_void,
    level: u32,
    desc: *mut D3dSurfaceDesc,
) -> i32 {
    if desc.is_null() || level != 0 {
        return D3DERR_INVALIDCALL;
    }
    let p = as_proxy(this);
    let rt = p.inner_rt();
    if !rt.is_null() {
        let f: unsafe extern "system" fn(*mut c_void, u32, *mut D3dSurfaceDesc) -> i32 =
            std::mem::transmute(vtable_entry(rt, 17));
        return f(rt, level, desc);
    }
    *desc = D3dSurfaceDesc {
        format: D3DFMT_A8R8G8B8,
        res_type: 1,
        usage: D3DUSAGE_RENDERTARGET,
        pool: D3DPOOL_DEFAULT,
        multisample_type: 0,
        multisample_quality: 0,
        width: p.width,
        height: p.height,
    };
    D3D_OK
}

unsafe extern "system" fn proxy_get_surface_level(
    this: *mut c_void,
    level: u32,
    pp_surf: *mut *mut c_void,
) -> i32 {
    let rt = as_proxy(this).inner_rt();
    if rt.is_null() {
        return D3DERR_INVALIDCALL;
    }
    let f: unsafe extern "system" fn(*mut c_void, u32, *mut *mut c_void) -> i32 =
        std::mem::transmute(vtable_entry(rt, 18));
    f(rt, level, pp_surf)
}

unsafe extern "system" fn proxy_lock_rect(
    this: *mut c_void,
    level: u32,
    lr: *mut c_void,
    rect: *const c_void,
    flags: u32,
) -> i32 {
    let rt = as_proxy(this).inner_rt();
    if rt.is_null() {
        return D3DERR_INVALIDCALL;
    }
    let f: unsafe extern "system" fn(*mut c_void, u32, *mut c_void, *const c_void, u32) -> i32 =
        std::mem::transmute(vtable_entry(rt, 19));
    f(rt, level, lr, rect, flags)
}

unsafe extern "system" fn proxy_unlock_rect(this: *mut c_void, level: u32) -> i32 {
    let rt = as_proxy(this).inner_rt();
    if rt.is_null() {
        return D3DERR_INVALIDCALL;
    }
    let f: unsafe extern "system" fn(*mut c_void, u32) -> i32 =
        std::mem::transmute(vtable_entry(rt, 20));
    f(rt, level)
}

unsafe extern "system" fn proxy_add_dirty_rect(this: *mut c_void, rect: *const c_void) -> i32 {
    let rt = as_proxy(this).inner_rt();
    if rt.is_null() {
        return D3D_OK;
    }
    let f: unsafe extern "system" fn(*mut c_void, *const c_void) -> i32 =
        std::mem::transmute(vtable_entry(rt, 21));
    f(rt, rect)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn proxy_com_identity_and_reset_null_rt_desc() {
        let proxy = Box::into_raw(Box::new(Live2DProxyTexture {
            vtable: &PROXY_VTBL,
            ref_count: AtomicU32::new(1),
            inner_rt: AtomicPtr::new(ptr::null_mut()),
            device: ptr::null_mut(),
            mount_index: 0,
            size_index: 0,
            width: 1080,
            height: 1080,
            last_seen_frame: AtomicU64::new(0),
            needs_initial_render: AtomicBool::new(true),
            last_render_sec_bits: AtomicU64::new(0),
        })) as *mut c_void;

        unsafe {
            assert!(is_proxy_texture(proxy));
            assert!(!is_proxy_texture(ptr::null_mut()));
            assert_eq!(proxy_get_type(proxy), D3DRTYPE_TEXTURE);
            assert_eq!(proxy_get_level_count(proxy), 1);

            // 模拟 Reset 期间 inner_rt 为空时，GetLevelDesc 仍应返回有效尺寸
            let mut desc: D3dSurfaceDesc = std::mem::zeroed();
            assert_eq!(proxy_get_level_desc(proxy, 0, &mut desc), D3D_OK);
            assert_eq!((desc.width, desc.height), (1080, 1080));

            let mut queried = ptr::null_mut();
            assert_eq!(
                proxy_query_interface(proxy, &IID_IDIRECT3DTEXTURE9, &mut queried),
                D3D_OK
            );
            assert_eq!(queried, proxy);
            assert_eq!(proxy_release(queried), 1);
            assert_eq!(proxy_release(proxy), 0);
        }
    }
}
