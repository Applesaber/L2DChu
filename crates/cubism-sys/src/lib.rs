//! Live2D Cubism Core x86 DLL 动态 FFI 绑定
//!
//! 运行时通过 LoadLibraryW 动态加载官方 Live2DCubismCore.dll，
//! 避免将闭源二进制静态链接进开源仓库并隔离运行时依赖

#![allow(clippy::manual_c_str_literals)]

use std::ffi::{c_char, c_int, c_uint, c_void, OsStr};
use std::os::windows::ffi::OsStrExt;
use std::path::Path;
use std::ptr;

use windows_sys::Win32::Foundation::{FreeLibrary, HMODULE};
use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};

pub const CSM_ALIGNOF_MOC: usize = 64;
pub const CSM_ALIGNOF_MODEL: usize = 16;

// Drawable 静态标志位
pub const CSM_BLEND_ADDITIVE: u8 = 1 << 0;
pub const CSM_BLEND_MULTIPLICATIVE: u8 = 1 << 1;
pub const CSM_IS_DOUBLE_SIDED: u8 = 1 << 2;
pub const CSM_IS_INVERTED_MASK: u8 = 1 << 3;

// Drawable 动态标志位
pub const CSM_IS_VISIBLE: u8 = 1 << 0;
pub const CSM_VISIBILITY_DID_CHANGE: u8 = 1 << 1;
pub const CSM_OPACITY_DID_CHANGE: u8 = 1 << 2;
pub const CSM_DRAW_ORDER_DID_CHANGE: u8 = 1 << 3;
pub const CSM_RENDER_ORDER_DID_CHANGE: u8 = 1 << 4;
pub const CSM_VERTEX_POSITIONS_DID_CHANGE: u8 = 1 << 5;
pub const CSM_BLEND_COLOR_DID_CHANGE: u8 = 1 << 6;

#[repr(C)]
pub struct CsmMoc {
    _private: [u8; 0],
}

#[repr(C)]
pub struct CsmModel {
    _private: [u8; 0],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct CsmVector2 {
    pub x: f32,
    pub y: f32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct CsmVector4 {
    pub x: f32,
    pub y: f32,
    pub z: f32,
    pub w: f32,
}

pub type CsmLogFunction = unsafe extern "C" fn(*const c_char);

// 官方 x86 Live2DCubismCore.dll 在 Win32 下导出使用 __stdcall，必须用 extern "system" 避免栈破坏
pub struct CubismCoreApi {
    module: HMODULE,
    pub get_version: unsafe extern "system" fn() -> c_uint,
    pub get_latest_moc_version: unsafe extern "system" fn() -> c_uint,
    pub get_moc_version: unsafe extern "system" fn(*const c_void, c_uint) -> c_uint,
    pub has_moc_consistency: unsafe extern "system" fn(*mut c_void, c_uint) -> c_int,
    pub set_log_function: unsafe extern "system" fn(Option<CsmLogFunction>),
    pub revive_moc_in_place: unsafe extern "system" fn(*mut c_void, c_uint) -> *mut CsmMoc,
    pub get_sizeof_model: unsafe extern "system" fn(*const CsmMoc) -> c_uint,
    pub initialize_model_in_place:
        unsafe extern "system" fn(*const CsmMoc, *mut c_void, c_uint) -> *mut CsmModel,
    pub update_model: unsafe extern "system" fn(*mut CsmModel),
    pub read_canvas_info:
        unsafe extern "system" fn(*const CsmModel, *mut CsmVector2, *mut CsmVector2, *mut f32),
    pub get_parameter_count: unsafe extern "system" fn(*const CsmModel) -> c_int,
    pub get_parameter_ids: unsafe extern "system" fn(*const CsmModel) -> *const *const c_char,
    pub get_parameter_minimum_values: unsafe extern "system" fn(*const CsmModel) -> *const f32,
    pub get_parameter_maximum_values: unsafe extern "system" fn(*const CsmModel) -> *const f32,
    pub get_parameter_default_values: unsafe extern "system" fn(*const CsmModel) -> *const f32,
    pub get_parameter_values: unsafe extern "system" fn(*mut CsmModel) -> *mut f32,
    pub get_parameter_repeats: unsafe extern "system" fn(*const CsmModel) -> *const c_int,
    pub get_part_count: unsafe extern "system" fn(*const CsmModel) -> c_int,
    pub get_part_ids: unsafe extern "system" fn(*const CsmModel) -> *const *const c_char,
    pub get_part_opacities: unsafe extern "system" fn(*mut CsmModel) -> *mut f32,
    pub get_part_parent_part_indices: unsafe extern "system" fn(*const CsmModel) -> *const c_int,
    pub get_drawable_count: unsafe extern "system" fn(*const CsmModel) -> c_int,
    pub get_drawable_ids: unsafe extern "system" fn(*const CsmModel) -> *const *const c_char,
    pub get_drawable_parent_part_indices:
        unsafe extern "system" fn(*const CsmModel) -> *const c_int,
    pub get_drawable_constant_flags: unsafe extern "system" fn(*const CsmModel) -> *const u8,
    pub get_drawable_dynamic_flags: unsafe extern "system" fn(*const CsmModel) -> *const u8,
    pub get_drawable_texture_indices: unsafe extern "system" fn(*const CsmModel) -> *const c_int,
    pub get_drawable_draw_orders: unsafe extern "system" fn(*const CsmModel) -> *const c_int,
    pub get_drawable_render_orders: unsafe extern "system" fn(*const CsmModel) -> *const c_int,
    pub get_drawable_opacities: unsafe extern "system" fn(*const CsmModel) -> *const f32,
    pub get_drawable_mask_counts: unsafe extern "system" fn(*const CsmModel) -> *const c_int,
    pub get_drawable_masks: unsafe extern "system" fn(*const CsmModel) -> *const *const c_int,
    pub get_drawable_vertex_counts: unsafe extern "system" fn(*const CsmModel) -> *const c_int,
    pub get_drawable_vertex_positions:
        unsafe extern "system" fn(*const CsmModel) -> *const *const CsmVector2,
    pub get_drawable_vertex_uvs:
        unsafe extern "system" fn(*const CsmModel) -> *const *const CsmVector2,
    pub get_drawable_index_counts: unsafe extern "system" fn(*const CsmModel) -> *const c_int,
    pub get_drawable_indices: unsafe extern "system" fn(*const CsmModel) -> *const *const u16,
    pub get_drawable_multiply_colors:
        unsafe extern "system" fn(*const CsmModel) -> *const CsmVector4,
    pub get_drawable_screen_colors: unsafe extern "system" fn(*const CsmModel) -> *const CsmVector4,
    pub reset_drawable_dynamic_flags: unsafe extern "system" fn(*mut CsmModel),
}

// Live2DCubismCore 的函数指针与模块句柄在进程存活期间只读，跨线程共享安全
unsafe impl Send for CubismCoreApi {}
unsafe impl Sync for CubismCoreApi {}

impl Drop for CubismCoreApi {
    fn drop(&mut self) {
        if !self.module.is_null() {
            unsafe {
                FreeLibrary(self.module);
            }
            self.module = ptr::null_mut();
        }
    }
}

unsafe fn load_symbol<T>(module: HMODULE, name: &[u8]) -> Result<T, String> {
    let proc = GetProcAddress(module, name.as_ptr());
    match proc {
        Some(f) => Ok(std::mem::transmute_copy(&f)),
        None => {
            let sym = std::str::from_utf8(name)
                .unwrap_or("?")
                .trim_end_matches('\0');
            Err(format!("缺少导出符号 {sym}"))
        }
    }
}

fn to_wide_null(path: &Path) -> Vec<u16> {
    OsStr::new(path)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

impl CubismCoreApi {
    /// 从指定路径动态加载 Live2DCubismCore.dll 并解析全部必需符号
    pub fn load_from_path(path: &Path) -> Result<Self, String> {
        let wide = to_wide_null(path);
        let module = unsafe { LoadLibraryW(wide.as_ptr()) };
        if module.is_null() {
            return Err(format!("LoadLibraryW 失败: {}", path.display()));
        }

        let res = unsafe { Self::resolve_symbols(module) };
        if res.is_err() {
            unsafe {
                FreeLibrary(module);
            }
        }
        res
    }

    unsafe fn resolve_symbols(module: HMODULE) -> Result<Self, String> {
        // 兼容 Cubism 4/5 导出名：5-r.5 中 render orders 导出为 csmGetRenderOrders
        let get_drawable_render_orders = load_symbol(module, b"csmGetDrawableRenderOrders\0")
            .or_else(|_| load_symbol(module, b"csmGetRenderOrders\0"))?;

        Ok(Self {
            module,
            get_version: load_symbol(module, b"csmGetVersion\0")?,
            get_latest_moc_version: load_symbol(module, b"csmGetLatestMocVersion\0")?,
            get_moc_version: load_symbol(module, b"csmGetMocVersion\0")?,
            has_moc_consistency: load_symbol(module, b"csmHasMocConsistency\0")?,
            set_log_function: load_symbol(module, b"csmSetLogFunction\0")?,
            revive_moc_in_place: load_symbol(module, b"csmReviveMocInPlace\0")?,
            get_sizeof_model: load_symbol(module, b"csmGetSizeofModel\0")?,
            initialize_model_in_place: load_symbol(module, b"csmInitializeModelInPlace\0")?,
            update_model: load_symbol(module, b"csmUpdateModel\0")?,
            read_canvas_info: load_symbol(module, b"csmReadCanvasInfo\0")?,
            get_parameter_count: load_symbol(module, b"csmGetParameterCount\0")?,
            get_parameter_ids: load_symbol(module, b"csmGetParameterIds\0")?,
            get_parameter_minimum_values: load_symbol(module, b"csmGetParameterMinimumValues\0")?,
            get_parameter_maximum_values: load_symbol(module, b"csmGetParameterMaximumValues\0")?,
            get_parameter_default_values: load_symbol(module, b"csmGetParameterDefaultValues\0")?,
            get_parameter_values: load_symbol(module, b"csmGetParameterValues\0")?,
            get_parameter_repeats: load_symbol(module, b"csmGetParameterRepeats\0")?,
            get_part_count: load_symbol(module, b"csmGetPartCount\0")?,
            get_part_ids: load_symbol(module, b"csmGetPartIds\0")?,
            get_part_opacities: load_symbol(module, b"csmGetPartOpacities\0")?,
            get_part_parent_part_indices: load_symbol(module, b"csmGetPartParentPartIndices\0")?,
            get_drawable_count: load_symbol(module, b"csmGetDrawableCount\0")?,
            get_drawable_ids: load_symbol(module, b"csmGetDrawableIds\0")?,
            get_drawable_parent_part_indices: load_symbol(
                module,
                b"csmGetDrawableParentPartIndices\0",
            )?,
            get_drawable_constant_flags: load_symbol(module, b"csmGetDrawableConstantFlags\0")?,
            get_drawable_dynamic_flags: load_symbol(module, b"csmGetDrawableDynamicFlags\0")?,
            get_drawable_texture_indices: load_symbol(module, b"csmGetDrawableTextureIndices\0")?,
            get_drawable_draw_orders: load_symbol(module, b"csmGetDrawableDrawOrders\0")?,
            get_drawable_render_orders,
            get_drawable_opacities: load_symbol(module, b"csmGetDrawableOpacities\0")?,
            get_drawable_mask_counts: load_symbol(module, b"csmGetDrawableMaskCounts\0")?,
            get_drawable_masks: load_symbol(module, b"csmGetDrawableMasks\0")?,
            get_drawable_vertex_counts: load_symbol(module, b"csmGetDrawableVertexCounts\0")?,
            get_drawable_vertex_positions: load_symbol(module, b"csmGetDrawableVertexPositions\0")?,
            get_drawable_vertex_uvs: load_symbol(module, b"csmGetDrawableVertexUvs\0")?,
            get_drawable_index_counts: load_symbol(module, b"csmGetDrawableIndexCounts\0")?,
            get_drawable_indices: load_symbol(module, b"csmGetDrawableIndices\0")?,
            get_drawable_multiply_colors: load_symbol(module, b"csmGetDrawableMultiplyColors\0")?,
            get_drawable_screen_colors: load_symbol(module, b"csmGetDrawableScreenColors\0")?,
            reset_drawable_dynamic_flags: load_symbol(module, b"csmResetDrawableDynamicFlags\0")?,
        })
    }

    pub fn version(&self) -> (u8, u8, u16) {
        let v = unsafe { (self.get_version)() };
        (
            ((v >> 24) & 0xFF) as u8,
            ((v >> 16) & 0xFF) as u8,
            (v & 0xFFFF) as u16,
        )
    }
}

/// 按指定对齐分配的原生内存块，满足 moc(64B) 与 model(16B) 的原地初始化要求
pub struct AlignedBuffer {
    ptr: *mut u8,
    layout: std::alloc::Layout,
}

unsafe impl Send for AlignedBuffer {}

impl AlignedBuffer {
    pub fn new_zeroed(size: usize, align: usize) -> Result<Self, String> {
        let layout = std::alloc::Layout::from_size_align(size.max(1), align)
            .map_err(|e| format!("对齐内存布局无效: {e}"))?;
        let ptr = unsafe { std::alloc::alloc_zeroed(layout) };
        if ptr.is_null() {
            return Err(format!("分配 {size} 字节对齐内存失败"));
        }
        Ok(Self { ptr, layout })
    }

    pub fn from_bytes(bytes: &[u8], align: usize) -> Result<Self, String> {
        let mut buf = Self::new_zeroed(bytes.len(), align)?;
        buf.as_mut_slice().copy_from_slice(bytes);
        Ok(buf)
    }

    pub fn as_mut_ptr(&mut self) -> *mut c_void {
        self.ptr as *mut c_void
    }

    pub fn as_mut_slice(&mut self) -> &mut [u8] {
        unsafe { std::slice::from_raw_parts_mut(self.ptr, self.layout.size()) }
    }

    pub fn len(&self) -> usize {
        self.layout.size()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

impl Drop for AlignedBuffer {
    fn drop(&mut self) {
        unsafe {
            std::alloc::dealloc(self.ptr, self.layout);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn loads_cubism_core_dll_and_queries_version() {
        let dll = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../thirdparty/cubism/x86/Live2DCubismCore.dll");
        if !dll.exists() {
            return;
        }
        let api = CubismCoreApi::load_from_path(&dll).expect("应成功加载 Live2DCubismCore.dll");
        let (major, minor, patch) = api.version();
        assert!(
            major >= 4,
            "期望 Cubism Core >= 4，实际 {major}.{minor}.{patch}"
        );
    }
}
