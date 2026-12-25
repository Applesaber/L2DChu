//! 全局共享 D3DPOOL_DEFAULT 渲染目标池（MaskRT 与按尺寸复用的 WorkRT）

use std::collections::HashMap;
use std::ffi::c_void;
use std::ptr;

use crate::d3d9_ffi::{
    create_state_block, create_texture, create_vertex_declaration, release, D3dVertexElement9,
    D3DDECLMETHOD_DEFAULT, D3DDECLTYPE_FLOAT2, D3DDECLUSAGE_POSITION, D3DDECLUSAGE_TEXCOORD,
    D3DFMT_A8R8G8B8, D3DPOOL_DEFAULT, D3DSBT_ALL, D3DUSAGE_RENDERTARGET,
};

pub const MASK_RT_SIZE: u32 = 1024;

pub struct SharedGpuPool {
    pub state_block: *mut c_void,
    pub vertex_decl: *mut c_void,
    pub mask_rt: *mut c_void,
    work_rts: HashMap<(u32, u32), *mut c_void>,
}

impl SharedGpuPool {
    pub fn new() -> Self {
        Self {
            state_block: ptr::null_mut(),
            vertex_decl: ptr::null_mut(),
            mask_rt: ptr::null_mut(),
            work_rts: HashMap::new(),
        }
    }

    pub unsafe fn ensure_common(&mut self, device: *mut c_void) -> Result<(), String> {
        if self.state_block.is_null() {
            if let Ok(sb) = create_state_block(device, D3DSBT_ALL) {
                self.state_block = sb;
            }
        }
        if self.vertex_decl.is_null() {
            let elems = [
                D3dVertexElement9 {
                    stream: 0,
                    offset: 0,
                    ty: D3DDECLTYPE_FLOAT2,
                    method: D3DDECLMETHOD_DEFAULT,
                    usage: D3DDECLUSAGE_POSITION,
                    usage_index: 0,
                },
                D3dVertexElement9 {
                    stream: 0,
                    offset: 8,
                    ty: D3DDECLTYPE_FLOAT2,
                    method: D3DDECLMETHOD_DEFAULT,
                    usage: D3DDECLUSAGE_TEXCOORD,
                    usage_index: 0,
                },
                D3dVertexElement9::END,
            ];
            self.vertex_decl = create_vertex_declaration(device, elems.as_ptr())
                .map_err(|hr| format!("CreateVertexDeclaration 失败 hr=0x{hr:08X}"))?;
        }
        if self.mask_rt.is_null() {
            self.mask_rt = create_texture(
                device,
                MASK_RT_SIZE,
                MASK_RT_SIZE,
                1,
                D3DUSAGE_RENDERTARGET,
                D3DFMT_A8R8G8B8,
                D3DPOOL_DEFAULT,
            )
            .map_err(|hr| format!("创建共享 MaskRT 失败 hr=0x{hr:08X}"))?;
        }
        Ok(())
    }

    pub unsafe fn ensure_work_rt(
        &mut self,
        device: *mut c_void,
        width: u32,
        height: u32,
    ) -> Result<*mut c_void, String> {
        if let Some(&rt) = self.work_rts.get(&(width, height)) {
            return Ok(rt);
        }
        let rt = create_texture(
            device,
            width,
            height,
            1,
            D3DUSAGE_RENDERTARGET,
            D3DFMT_A8R8G8B8,
            D3DPOOL_DEFAULT,
        )
        .map_err(|hr| format!("创建共享 WorkRT({width}x{height}) 失败 hr=0x{hr:08X}"))?;
        self.work_rts.insert((width, height), rt);
        Ok(rt)
    }

    /// 设备 Reset 前必须释放全部 D3DPOOL_DEFAULT 资源，避免 Reset 返回 INVALIDCALL
    pub unsafe fn release_default_pool(&mut self) {
        if !self.state_block.is_null() {
            release(self.state_block);
            self.state_block = ptr::null_mut();
        }
        if !self.mask_rt.is_null() {
            release(self.mask_rt);
            self.mask_rt = ptr::null_mut();
        }
        for (_, rt) in self.work_rts.drain() {
            release(rt);
        }
    }

    pub unsafe fn release_all(&mut self) {
        self.release_default_pool();
        if !self.vertex_decl.is_null() {
            release(self.vertex_decl);
            self.vertex_decl = ptr::null_mut();
        }
    }
}

impl Default for SharedGpuPool {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for SharedGpuPool {
    fn drop(&mut self) {
        unsafe {
            self.release_all();
        }
    }
}
