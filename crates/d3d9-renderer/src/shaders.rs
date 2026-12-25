//! Live2D D3D9 HLSL 着色器库（利用系统或 AppleChu 已加载的 D3DCompiler_47/43 编译为 vs_2_0 / ps_2_0）

use std::ffi::{c_char, c_void, CStr};
use std::ptr;

use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleA, GetProcAddress, LoadLibraryA};

use crate::d3d9_ffi::{create_pixel_shader, create_vertex_shader, release, vtable_entry};

type PfnD3dCompile = unsafe extern "system" fn(
    src_data: *const c_void,
    src_data_size: usize,
    source_name: *const c_char,
    defines: *const c_void,
    include: *mut c_void,
    entrypoint: *const c_char,
    target: *const c_char,
    flags1: u32,
    flags2: u32,
    code: *mut *mut c_void,
    error_msgs: *mut *mut c_void,
) -> i32;

const HLSL_SOURCE: &str = r#"
// 顶点常量：c0..c3 为主投影矩阵（行主序），c4 为 mask UV 线性映射 (sx, sy, tx, ty)
float4x4 uProject : register(c0);
float4 uMaskTransform : register(c4);

// 像素常量：
// c0 = baseColor (opacity)
// c1 = multiplyColor
// c2 = screenColor
// c3 = channelFlag (mask 通道选择 R/G/B/A)
// c4 = clipBounds (u0, v0, u1, v1) 或 postParams (topFadeFrac, 0, 0, 0)
float4 uBaseColor : register(c0);
float4 uMultiplyColor : register(c1);
float4 uScreenColor : register(c2);
float4 uChannelFlag : register(c3);
float4 uExtra : register(c4);

sampler2D sMain : register(s0);
sampler2D sMask : register(s1);

struct VsIn {
    float2 pos : POSITION0;
    float2 uv  : TEXCOORD0;
};

struct VsOut {
    float4 position : POSITION0;
    float2 uv       : TEXCOORD0;
    float2 maskUv   : TEXCOORD1;
};

VsOut vs_main(VsIn input) {
    VsOut o;
    o.position = mul(float4(input.pos, 0.0, 1.0), uProject);
    // Live2D UV 原点在左下角，D3D9 纹理原点在左上角
    o.uv = float2(input.uv.x, 1.0 - input.uv.y);
    o.maskUv = input.pos * uMaskTransform.xy + uMaskTransform.zw;
    return o;
}

VsOut vs_post(VsIn input) {
    VsOut o;
    o.position = float4(input.pos, 0.0, 1.0);
    o.uv = input.uv;
    o.maskUv = input.uv;
    return o;
}

float4 ps_setup_mask(VsOut input) : COLOR0 {
    float inside = step(uExtra.x, input.maskUv.x)
                 * step(uExtra.y, input.maskUv.y)
                 * step(input.maskUv.x, uExtra.z)
                 * step(input.maskUv.y, uExtra.w);
    float a = tex2D(sMain, input.uv).a * inside;
    return uChannelFlag * a;
}

float4 shade_premult_drawable(float2 uv) {
    float4 texColor = tex2D(sMain, uv);
    texColor.rgb *= uMultiplyColor.rgb;
    texColor.rgb = (texColor.rgb + uScreenColor.rgb * texColor.a) - (texColor.rgb * uScreenColor.rgb);
    return texColor * uBaseColor;
}

float4 ps_normal(VsOut input) : COLOR0 {
    return shade_premult_drawable(input.uv);
}

float4 ps_masked(VsOut input) : COLOR0 {
    float4 color = shade_premult_drawable(input.uv);
    float maskVal = dot(tex2D(sMask, input.maskUv), uChannelFlag);
    return color * maskVal;
}

float4 ps_masked_inverted(VsOut input) : COLOR0 {
    float4 color = shade_premult_drawable(input.uv);
    float maskVal = dot(tex2D(sMask, input.maskUv), uChannelFlag);
    return color * (1.0 - maskVal);
}

float4 ps_post(VsOut input) : COLOR0 {
    float4 c = tex2D(sMain, input.uv);
    float a = c.a;
    // 反预乘时用 saturate 截断，避免双线性采样舍入导致颜色通道溢出
    float invA = (a > 0.0005) ? (1.0 / a) : 0.0;
    float3 straight = saturate(c.rgb * invA);
    float fade = (uExtra.x > 0.0001) ? saturate(input.uv.y / uExtra.x) : 1.0;
    return float4(straight, a * fade);
}
"#;

pub struct ShaderLibrary {
    pub vs_main: *mut c_void,
    pub vs_post: *mut c_void,
    pub ps_setup_mask: *mut c_void,
    pub ps_normal: *mut c_void,
    pub ps_masked: *mut c_void,
    pub ps_masked_inverted: *mut c_void,
    pub ps_post: *mut c_void,
}

impl ShaderLibrary {
    pub unsafe fn new(device: *mut c_void) -> Result<Self, String> {
        let compile_fn = load_d3d_compile()?;

        let vs_main_bc = compile_hlsl(
            compile_fn,
            c"vs_main".to_bytes_with_nul(),
            c"vs_2_0".to_bytes_with_nul(),
        )?;
        let vs_post_bc = compile_hlsl(
            compile_fn,
            c"vs_post".to_bytes_with_nul(),
            c"vs_2_0".to_bytes_with_nul(),
        )?;
        let ps_mask_bc = compile_hlsl(
            compile_fn,
            c"ps_setup_mask".to_bytes_with_nul(),
            c"ps_2_0".to_bytes_with_nul(),
        )?;
        let ps_norm_bc = compile_hlsl(
            compile_fn,
            c"ps_normal".to_bytes_with_nul(),
            c"ps_2_0".to_bytes_with_nul(),
        )?;
        let ps_masked_bc = compile_hlsl(
            compile_fn,
            c"ps_masked".to_bytes_with_nul(),
            c"ps_2_0".to_bytes_with_nul(),
        )?;
        let ps_inv_bc = compile_hlsl(
            compile_fn,
            c"ps_masked_inverted".to_bytes_with_nul(),
            c"ps_2_0".to_bytes_with_nul(),
        )?;
        let ps_post_bc = compile_hlsl(
            compile_fn,
            c"ps_post".to_bytes_with_nul(),
            c"ps_2_0".to_bytes_with_nul(),
        )?;

        let vs_main = create_vertex_shader(device, vs_main_bc.as_ptr())
            .map_err(|hr| format!("CreateVertexShader(vs_main) 失败 hr=0x{hr:08X}"))?;
        let vs_post = create_vertex_shader(device, vs_post_bc.as_ptr())
            .map_err(|hr| format!("CreateVertexShader(vs_post) 失败 hr=0x{hr:08X}"))?;
        let ps_setup_mask = create_pixel_shader(device, ps_mask_bc.as_ptr())
            .map_err(|hr| format!("CreatePixelShader(ps_setup_mask) 失败 hr=0x{hr:08X}"))?;
        let ps_normal = create_pixel_shader(device, ps_norm_bc.as_ptr())
            .map_err(|hr| format!("CreatePixelShader(ps_normal) 失败 hr=0x{hr:08X}"))?;
        let ps_masked = create_pixel_shader(device, ps_masked_bc.as_ptr())
            .map_err(|hr| format!("CreatePixelShader(ps_masked) 失败 hr=0x{hr:08X}"))?;
        let ps_masked_inverted = create_pixel_shader(device, ps_inv_bc.as_ptr())
            .map_err(|hr| format!("CreatePixelShader(ps_masked_inverted) 失败 hr=0x{hr:08X}"))?;
        let ps_post = create_pixel_shader(device, ps_post_bc.as_ptr())
            .map_err(|hr| format!("CreatePixelShader(ps_post) 失败 hr=0x{hr:08X}"))?;

        Ok(Self {
            vs_main,
            vs_post,
            ps_setup_mask,
            ps_normal,
            ps_masked,
            ps_masked_inverted,
            ps_post,
        })
    }

    pub unsafe fn release_all(&mut self) {
        for ptr in [
            &mut self.vs_main,
            &mut self.vs_post,
            &mut self.ps_setup_mask,
            &mut self.ps_normal,
            &mut self.ps_masked,
            &mut self.ps_masked_inverted,
            &mut self.ps_post,
        ] {
            if !ptr.is_null() {
                release(*ptr);
                *ptr = ptr::null_mut();
            }
        }
    }
}

impl Drop for ShaderLibrary {
    fn drop(&mut self) {
        unsafe {
            self.release_all();
        }
    }
}

unsafe fn load_d3d_compile() -> Result<PfnD3dCompile, String> {
    // 优先复用进程内 AppleChu 已加载的 D3DCompiler_43，再回退系统自带的 D3DCompiler_47
    for dll in [
        b"D3DCompiler_43.dll\0".as_slice(),
        b"D3DCompiler_47.dll\0".as_slice(),
    ] {
        let mut h = GetModuleHandleA(dll.as_ptr());
        if h.is_null() {
            h = LoadLibraryA(dll.as_ptr());
        }
        if !h.is_null() {
            if let Some(f) = GetProcAddress(h, c"D3DCompile".as_ptr().cast()) {
                return Ok(std::mem::transmute(f));
            }
        }
    }
    Err("无法加载 D3DCompiler_43.dll 或 D3DCompiler_47.dll".to_owned())
}

unsafe fn blob_bytes(blob: *mut c_void) -> Vec<u32> {
    let get_ptr: unsafe extern "system" fn(*mut c_void) -> *const c_void =
        std::mem::transmute(vtable_entry(blob, 3));
    let get_size: unsafe extern "system" fn(*mut c_void) -> usize =
        std::mem::transmute(vtable_entry(blob, 4));
    let p = get_ptr(blob) as *const u8;
    let sz = get_size(blob);
    let words = sz / 4;
    let mut out = vec![0u32; words];
    ptr::copy_nonoverlapping(p, out.as_mut_ptr() as *mut u8, words * 4);
    out
}

unsafe fn blob_text(blob: *mut c_void) -> String {
    let get_ptr: unsafe extern "system" fn(*mut c_void) -> *const c_char =
        std::mem::transmute(vtable_entry(blob, 3));
    let p = get_ptr(blob);
    if p.is_null() {
        return String::new();
    }
    CStr::from_ptr(p).to_string_lossy().into_owned()
}

unsafe fn compile_hlsl(
    compile_fn: PfnD3dCompile,
    entry: &[u8],
    target: &[u8],
) -> Result<Vec<u32>, String> {
    let mut code = ptr::null_mut();
    let mut err = ptr::null_mut();
    // D3DCOMPILE_PACK_MATRIX_ROW_MAJOR (1 << 3) | D3DCOMPILE_OPTIMIZATION_LEVEL3 (1 << 15)
    let flags = (1 << 3) | (1 << 15);
    let hr = compile_fn(
        HLSL_SOURCE.as_ptr().cast(),
        HLSL_SOURCE.len(),
        c"live2d_shaders.hlsl".as_ptr(),
        ptr::null(),
        ptr::null_mut(),
        entry.as_ptr().cast(),
        target.as_ptr().cast(),
        flags,
        0,
        &mut code,
        &mut err,
    );
    if hr < 0 || code.is_null() {
        let msg = if !err.is_null() {
            let s = blob_text(err);
            release(err);
            s
        } else {
            format!("hr=0x{hr:08X}")
        };
        if !code.is_null() {
            release(code);
        }
        let ep = std::str::from_utf8(entry)
            .unwrap_or("?")
            .trim_end_matches('\0');
        return Err(format!("编译着色器 {ep} 失败: {msg}"));
    }
    if !err.is_null() {
        release(err);
    }
    let words = blob_bytes(code);
    release(code);
    Ok(words)
}
