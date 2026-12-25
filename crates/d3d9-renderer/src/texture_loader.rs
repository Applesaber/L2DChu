//! PNG 模型贴图解码、自动降采样与预乘 BGRA 上传（D3DPOOL_MANAGED 扛 Reset）

use std::ffi::c_void;
use std::fs::File;
use std::io::BufReader;
use std::path::Path;

use crate::d3d9_ffi::{
    create_texture, release, texture_lock_rect, texture_unlock_rect, D3DFMT_A8R8G8B8,
    D3DPOOL_MANAGED,
};

pub struct ModelTexture {
    pub tex: *mut c_void,
    pub width: u32,
    pub height: u32,
}

unsafe impl Send for ModelTexture {}

impl Drop for ModelTexture {
    fn drop(&mut self) {
        if !self.tex.is_null() {
            unsafe {
                release(self.tex);
            }
            self.tex = std::ptr::null_mut();
        }
    }
}

/// 加载 PNG 贴图并上传到 D3DPOOL_MANAGED 纹理，超过 max_size 时自动盒滤波缩小以控制 32 位显存与内存
pub unsafe fn load_model_texture(
    device: *mut c_void,
    path: &Path,
    max_size: u32,
) -> Result<ModelTexture, String> {
    let file = File::open(path).map_err(|e| format!("打开贴图失败 {}: {e}", path.display()))?;
    let mut decoder = png::Decoder::new(BufReader::new(file));
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = decoder
        .read_info()
        .map_err(|e| format!("读取 PNG 头失败 {}: {e}", path.display()))?;

    let buf_size = reader.output_buffer_size();
    let mut raw = vec![0u8; buf_size];
    let info = reader
        .next_frame(&mut raw)
        .map_err(|e| format!("解码 PNG 像素失败 {}: {e}", path.display()))?;

    let src_w = info.width;
    let src_h = info.height;
    let rgba = to_rgba8(&raw[..info.buffer_size()], src_w, src_h, info.color_type)?;
    // 立刻释放原始 PNG 帧缓冲以减少 32 位进程峰值内存
    drop(raw);

    let (w, h, pixels) = if max_size > 0 && (src_w > max_size || src_h > max_size) {
        downsample_rgba(&rgba, src_w, src_h, max_size)
    } else {
        (src_w, src_h, rgba)
    };

    let tex = create_texture(device, w, h, 1, 0, D3DFMT_A8R8G8B8, D3DPOOL_MANAGED)
        .map_err(|hr| format!("CreateTexture({w}x{h}) 失败 hr=0x{hr:08X}"))?;

    let lr = match texture_lock_rect(tex, 0, 0) {
        Ok(lr) => lr,
        Err(hr) => {
            release(tex);
            return Err(format!("LockRect 失败 hr=0x{hr:08X}"));
        }
    };

    // 上传时转为预乘 Alpha 的 BGRA，避免双线性采样透明边缘出现黑边
    let pitch = lr.pitch as usize;
    let dst_base = lr.bits as *mut u8;
    for y in 0..h as usize {
        let src_row = &pixels[y * (w as usize) * 4..(y + 1) * (w as usize) * 4];
        let dst_row = std::slice::from_raw_parts_mut(dst_base.add(y * pitch), (w as usize) * 4);
        for x in 0..w as usize {
            let s = x * 4;
            let a = src_row[s + 3] as u32;
            dst_row[s] = ((src_row[s + 2] as u32 * a + 127) / 255) as u8;
            dst_row[s + 1] = ((src_row[s + 1] as u32 * a + 127) / 255) as u8;
            dst_row[s + 2] = ((src_row[s] as u32 * a + 127) / 255) as u8;
            dst_row[s + 3] = a as u8;
        }
    }
    texture_unlock_rect(tex, 0);

    Ok(ModelTexture {
        tex,
        width: w,
        height: h,
    })
}

fn to_rgba8(data: &[u8], w: u32, h: u32, color_type: png::ColorType) -> Result<Vec<u8>, String> {
    let px = (w as usize) * (h as usize);
    match color_type {
        png::ColorType::Rgba => Ok(data[..px * 4].to_vec()),
        png::ColorType::Rgb => {
            let mut out = vec![255u8; px * 4];
            for i in 0..px {
                out[i * 4] = data[i * 3];
                out[i * 4 + 1] = data[i * 3 + 1];
                out[i * 4 + 2] = data[i * 3 + 2];
            }
            Ok(out)
        }
        png::ColorType::GrayscaleAlpha => {
            let mut out = vec![0u8; px * 4];
            for i in 0..px {
                let g = data[i * 2];
                out[i * 4] = g;
                out[i * 4 + 1] = g;
                out[i * 4 + 2] = g;
                out[i * 4 + 3] = data[i * 2 + 1];
            }
            Ok(out)
        }
        png::ColorType::Grayscale => {
            let mut out = vec![255u8; px * 4];
            for i in 0..px {
                let g = data[i];
                out[i * 4] = g;
                out[i * 4 + 1] = g;
                out[i * 4 + 2] = g;
            }
            Ok(out)
        }
        other => Err(format!("不支持的 PNG 色彩类型: {other:?}")),
    }
}

/// 按面积加权缩小大尺寸贴图（预乘空间做平均以防止透明边缘渗透黑边）
fn downsample_rgba(src: &[u8], w: u32, h: u32, max_size: u32) -> (u32, u32, Vec<u8>) {
    let scale = (max_size as f32 / w.max(h) as f32).min(1.0);
    let nw = ((w as f32 * scale).round() as u32).max(1);
    let nh = ((h as f32 * scale).round() as u32).max(1);
    let mut dst = vec![0u8; (nw as usize) * (nh as usize) * 4];

    for dy in 0..nh {
        let sy0 = (dy as u64 * h as u64 / nh as u64) as u32;
        let sy1 = (((dy + 1) as u64 * h as u64 / nh as u64) as u32)
            .max(sy0 + 1)
            .min(h);
        for dx in 0..nw {
            let sx0 = (dx as u64 * w as u64 / nw as u64) as u32;
            let sx1 = (((dx + 1) as u64 * w as u64 / nw as u64) as u32)
                .max(sx0 + 1)
                .min(w);
            let mut pr = 0u64;
            let mut pg = 0u64;
            let mut pb = 0u64;
            let mut pa = 0u64;
            let mut count = 0u64;
            for sy in sy0..sy1 {
                for sx in sx0..sx1 {
                    let idx = ((sy * w + sx) as usize) * 4;
                    let a = src[idx + 3] as u64;
                    pr += src[idx] as u64 * a;
                    pg += src[idx + 1] as u64 * a;
                    pb += src[idx + 2] as u64 * a;
                    pa += a;
                    count += 1;
                }
            }
            let out_idx = ((dy * nw + dx) as usize) * 4;
            let avg_a = (pa + count / 2) / count.max(1);
            if let Some(r) = (pr + pa / 2).checked_div(pa) {
                dst[out_idx] = r.min(255) as u8;
                dst[out_idx + 1] = ((pg + pa / 2) / pa).min(255) as u8;
                dst[out_idx + 2] = ((pb + pa / 2) / pa).min(255) as u8;
                dst[out_idx + 3] = avg_a.min(255) as u8;
            }
        }
    }
    (nw, nh, dst)
}
