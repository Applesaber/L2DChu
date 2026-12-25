//! 纯 Rust BC3(DXT5) 编码与占位 / 自定义 PNG 转 DDS 工具
//!
//! 独立新建角色时为 `.pack\ddsImage` 生成合法的 DXT5 贴图：
//! - 开启 Live2D 的槽位写入全透明且载荷哈希唯一的占位 DDS，确保不同角色不发生哈希碰撞
//! - 指定自定义 PNG 的槽位（如静态头像 `_02.dds`）缩放并编码为 DXT5 供游戏原生渲染

use std::fs::File;
use std::io::BufReader;
use std::path::Path;

const DDS_HEADER_LEN: usize = 128;
const DDSD_CAPS: u32 = 0x0000_0001;
const DDSD_HEIGHT: u32 = 0x0000_0002;
const DDSD_WIDTH: u32 = 0x0000_0004;
const DDSD_PIXELFORMAT: u32 = 0x0000_1000;
const DDSD_LINEARSIZE: u32 = 0x0008_0000;
const DDPF_FOURCC: u32 = 0x0000_0004;
const DDSCAPS_TEXTURE: u32 = 0x0000_1000;

/// 生成全透明但像素载荷按 (chara_id, size_index) 唯一的 DXT5 DDS
pub fn make_unique_placeholder_dds(
    chara_id: u32,
    size_index: u8,
    width: u32,
    height: u32,
) -> Vec<u8> {
    let blocks_w = width.div_ceil(4);
    let blocks_h = height.div_ceil(4);
    let data_len = (blocks_w as usize) * (blocks_h as usize) * 16;
    let mut out = vec![0u8; DDS_HEADER_LEN + data_len];
    write_dxt5_header(&mut out[..DDS_HEADER_LEN], width, height, data_len as u32);

    // DXT5 块前 8 字节全 0 表示 alpha=0（完全透明），在后 8 字节颜色区写入角色指纹即可保证全透明且载荷哈希唯一
    if data_len >= 16 {
        let sig = &mut out[DDS_HEADER_LEN + 8..DDS_HEADER_LEN + 16];
        sig[0..4].copy_from_slice(&chara_id.to_le_bytes());
        sig[4] = size_index;
        sig[5] = b'L';
        sig[6] = b'2';
        sig[7] = b'D';
    }
    out
}

/// 读取 PNG、按等比居中缩放至目标尺寸并编码为 DXT5 DDS
pub fn encode_png_file_to_dxt5_dds(
    png_path: &Path,
    dst_w: u32,
    dst_h: u32,
) -> Result<Vec<u8>, String> {
    let rgba = load_png_resized_rgba(png_path, dst_w, dst_h)?;
    Ok(encode_rgba_to_dxt5_dds(dst_w, dst_h, &rgba))
}

/// 将 RGBA8 像素缓冲编码为标准 128B 头 + BC3 块数据的 DDS
pub fn encode_rgba_to_dxt5_dds(width: u32, height: u32, rgba: &[u8]) -> Vec<u8> {
    let blocks_w = width.div_ceil(4);
    let blocks_h = height.div_ceil(4);
    let data_len = (blocks_w as usize) * (blocks_h as usize) * 16;
    let mut out = vec![0u8; DDS_HEADER_LEN + data_len];
    write_dxt5_header(&mut out[..DDS_HEADER_LEN], width, height, data_len as u32);

    let mut cursor = DDS_HEADER_LEN;
    for by in 0..blocks_h {
        for bx in 0..blocks_w {
            let mut block = [[0u8; 4]; 16];
            for py in 0..4u32 {
                let sy = (by * 4 + py).min(height.saturating_sub(1));
                for px in 0..4u32 {
                    let sx = (bx * 4 + px).min(width.saturating_sub(1));
                    let idx = ((sy * width + sx) as usize) * 4;
                    if idx + 4 <= rgba.len() {
                        block[(py * 4 + px) as usize] =
                            [rgba[idx], rgba[idx + 1], rgba[idx + 2], rgba[idx + 3]];
                    }
                }
            }
            encode_dxt5_block(&block, &mut out[cursor..cursor + 16]);
            cursor += 16;
        }
    }
    out
}

fn write_dxt5_header(header: &mut [u8], width: u32, height: u32, linear_size: u32) {
    header[0..4].copy_from_slice(b"DDS ");
    header[4..8].copy_from_slice(&124u32.to_le_bytes());
    let flags = DDSD_CAPS | DDSD_HEIGHT | DDSD_WIDTH | DDSD_PIXELFORMAT | DDSD_LINEARSIZE;
    header[8..12].copy_from_slice(&flags.to_le_bytes());
    header[12..16].copy_from_slice(&height.to_le_bytes());
    header[16..20].copy_from_slice(&width.to_le_bytes());
    header[20..24].copy_from_slice(&linear_size.to_le_bytes());
    header[28..32].copy_from_slice(&1u32.to_le_bytes());
    // DDS_PIXELFORMAT (offset 76)
    header[76..80].copy_from_slice(&32u32.to_le_bytes());
    header[80..84].copy_from_slice(&DDPF_FOURCC.to_le_bytes());
    header[84..88].copy_from_slice(b"DXT5");
    // dwCaps (offset 108)
    header[108..112].copy_from_slice(&DDSCAPS_TEXTURE.to_le_bytes());
}

fn encode_dxt5_block(pixels: &[[u8; 4]; 16], dst: &mut [u8]) {
    // 1. Alpha 块 (8 字节): 8 级插值（a0 > a1）
    let mut min_a = 255u8;
    let mut max_a = 0u8;
    for p in pixels {
        min_a = min_a.min(p[3]);
        max_a = max_a.max(p[3]);
    }
    dst[0] = max_a;
    dst[1] = min_a;
    if max_a == min_a {
        dst[2..8].fill(0);
    } else {
        let a0 = max_a as i32;
        let a1 = min_a as i32;
        let palette = [
            a0,
            a1,
            (6 * a0 + a1) / 7,
            (5 * a0 + 2 * a1) / 7,
            (4 * a0 + 3 * a1) / 7,
            (3 * a0 + 4 * a1) / 7,
            (2 * a0 + 5 * a1) / 7,
            (a0 + 6 * a1) / 7,
        ];
        let mut bits: u64 = 0;
        for (i, p) in pixels.iter().enumerate() {
            let a = p[3] as i32;
            let mut best_idx = 0u64;
            let mut best_err = i32::MAX;
            for (k, &cand) in palette.iter().enumerate() {
                let err = (a - cand).abs();
                if err < best_err {
                    best_err = err;
                    best_idx = k as u64;
                }
            }
            bits |= best_idx << (i * 3);
        }
        let le = bits.to_le_bytes();
        dst[2..8].copy_from_slice(&le[..6]);
    }

    // 2. Color 块 (8 字节): RGB565 端点包围盒 + 4 色最近邻索引
    // 仅统计非全透明像素的 RGB 包围盒，避免透明底色污染边缘抗锯齿像素
    let mut min_rgb = [255u8; 3];
    let mut max_rgb = [0u8; 3];
    let mut any_opaque = false;
    for p in pixels {
        if p[3] > 0 {
            any_opaque = true;
            for c in 0..3 {
                min_rgb[c] = min_rgb[c].min(p[c]);
                max_rgb[c] = max_rgb[c].max(p[c]);
            }
        }
    }
    if !any_opaque {
        dst[8..16].fill(0);
        return;
    }

    let mut c0 = pack_rgb565(max_rgb[0], max_rgb[1], max_rgb[2]);
    let mut c1 = pack_rgb565(min_rgb[0], min_rgb[1], min_rgb[2]);
    if c0 < c1 {
        std::mem::swap(&mut c0, &mut c1);
    }
    dst[8..10].copy_from_slice(&c0.to_le_bytes());
    dst[10..12].copy_from_slice(&c1.to_le_bytes());
    if c0 == c1 {
        dst[12..16].fill(0);
        return;
    }

    let p0 = unpack_rgb565(c0);
    let p1 = unpack_rgb565(c1);
    let palette = [
        p0,
        p1,
        [
            (2 * p0[0] + p1[0]) / 3,
            (2 * p0[1] + p1[1]) / 3,
            (2 * p0[2] + p1[2]) / 3,
        ],
        [
            (p0[0] + 2 * p1[0]) / 3,
            (p0[1] + 2 * p1[1]) / 3,
            (p0[2] + 2 * p1[2]) / 3,
        ],
    ];

    let mut color_bits = 0u32;
    for (i, p) in pixels.iter().enumerate() {
        let mut best_idx = 0u32;
        let mut best_dist = i32::MAX;
        for (k, cand) in palette.iter().enumerate() {
            let dr = p[0] as i32 - cand[0];
            let dg = p[1] as i32 - cand[1];
            let db = p[2] as i32 - cand[2];
            let dist = dr * dr + dg * dg + db * db;
            if dist < best_dist {
                best_dist = dist;
                best_idx = k as u32;
            }
        }
        color_bits |= best_idx << (i * 2);
    }
    dst[12..16].copy_from_slice(&color_bits.to_le_bytes());
}

fn pack_rgb565(r: u8, g: u8, b: u8) -> u16 {
    (((r as u16) >> 3) << 11) | (((g as u16) >> 2) << 5) | ((b as u16) >> 3)
}

fn unpack_rgb565(c: u16) -> [i32; 3] {
    let r = ((c >> 11) & 0x1F) as i32;
    let g = ((c >> 5) & 0x3F) as i32;
    let b = (c & 0x1F) as i32;
    [
        (r << 3) | (r >> 2),
        (g << 2) | (g >> 4),
        (b << 3) | (b >> 2),
    ]
}

fn load_png_resized_rgba(path: &Path, dst_w: u32, dst_h: u32) -> Result<Vec<u8>, String> {
    let file = File::open(path).map_err(|e| format!("打开 PNG 失败 {}: {e}", path.display()))?;
    let mut decoder = png::Decoder::new(BufReader::new(file));
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = decoder
        .read_info()
        .map_err(|e| format!("解析 PNG 头失败 {}: {e}", path.display()))?;
    let mut buf = vec![0u8; reader.output_buffer_size()];
    let info = reader
        .next_frame(&mut buf)
        .map_err(|e| format!("解码 PNG 像素失败 {}: {e}", path.display()))?;
    let bytes = &buf[..info.buffer_size()];
    let src_w = info.width;
    let src_h = info.height;
    let pixel_count = (src_w as usize) * (src_h as usize);

    let mut rgba = vec![0u8; pixel_count * 4];
    match info.color_type {
        png::ColorType::Rgba => rgba.copy_from_slice(&bytes[..pixel_count * 4]),
        png::ColorType::Rgb => {
            for i in 0..pixel_count {
                rgba[i * 4] = bytes[i * 3];
                rgba[i * 4 + 1] = bytes[i * 3 + 1];
                rgba[i * 4 + 2] = bytes[i * 3 + 2];
                rgba[i * 4 + 3] = 255;
            }
        }
        png::ColorType::GrayscaleAlpha => {
            for i in 0..pixel_count {
                let g = bytes[i * 2];
                rgba[i * 4] = g;
                rgba[i * 4 + 1] = g;
                rgba[i * 4 + 2] = g;
                rgba[i * 4 + 3] = bytes[i * 2 + 1];
            }
        }
        png::ColorType::Grayscale => {
            for i in 0..pixel_count {
                let g = bytes[i];
                rgba[i * 4] = g;
                rgba[i * 4 + 1] = g;
                rgba[i * 4 + 2] = g;
                rgba[i * 4 + 3] = 255;
            }
        }
        other => return Err(format!("不支持的 PNG 颜色类型: {other:?}")),
    }

    if src_w == dst_w && src_h == dst_h {
        return Ok(rgba);
    }

    // 等比居中缩放至目标方形画布，避免非方形自定义头像被拉伸变形
    let scale = (dst_w as f32 / src_w as f32).min(dst_h as f32 / src_h as f32);
    let fit_w = (src_w as f32 * scale).round().max(1.0) as u32;
    let fit_h = (src_h as f32 * scale).round().max(1.0) as u32;
    let off_x = (dst_w.saturating_sub(fit_w)) / 2;
    let off_y = (dst_h.saturating_sub(fit_h)) / 2;

    let mut out = vec![0u8; (dst_w as usize) * (dst_h as usize) * 4];
    for dy in 0..fit_h {
        let fy = ((dy as f32 + 0.5) * src_h as f32 / fit_h as f32 - 0.5)
            .clamp(0.0, (src_h.saturating_sub(1)) as f32);
        let y0 = fy.floor() as u32;
        let y1 = (y0 + 1).min(src_h - 1);
        let wy = fy - y0 as f32;
        for dx in 0..fit_w {
            let fx = ((dx as f32 + 0.5) * src_w as f32 / fit_w as f32 - 0.5)
                .clamp(0.0, (src_w.saturating_sub(1)) as f32);
            let x0 = fx.floor() as u32;
            let x1 = (x0 + 1).min(src_w - 1);
            let wx = fx - x0 as f32;

            let i00 = ((y0 * src_w + x0) as usize) * 4;
            let i10 = ((y0 * src_w + x1) as usize) * 4;
            let i01 = ((y1 * src_w + x0) as usize) * 4;
            let i11 = ((y1 * src_w + x1) as usize) * 4;
            let dst_i = (((off_y + dy) * dst_w + (off_x + dx)) as usize) * 4;

            for c in 0..4 {
                let top = rgba[i00 + c] as f32 * (1.0 - wx) + rgba[i10 + c] as f32 * wx;
                let bot = rgba[i01 + c] as f32 * (1.0 - wx) + rgba[i11 + c] as f32 * wx;
                out[dst_i + c] = (top * (1.0 - wy) + bot * wy).round().clamp(0.0, 255.0) as u8;
            }
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dds_index::{fnv1a_64, parse_dds_dimensions};

    #[test]
    fn placeholder_dds_has_valid_header_and_unique_payload_hash() {
        let a = make_unique_placeholder_dds(500010, 0, 1080, 1080);
        let b = make_unique_placeholder_dds(500020, 0, 1080, 1080);
        let c = make_unique_placeholder_dds(500010, 2, 128, 128);

        assert_eq!(parse_dds_dimensions(&a), Some((1080, 1080)));
        assert_eq!(a.len(), 128 + (1080 / 4) * (1080 / 4) * 16);
        assert_eq!(parse_dds_dimensions(&c), Some((128, 128)));
        assert_eq!(c.len(), 128 + (128 / 4) * (128 / 4) * 16);
        assert_ne!(fnv1a_64(&a[128..]), fnv1a_64(&b[128..]));
    }

    #[test]
    fn dxt5_encoder_produces_valid_fourcc_and_size() {
        let mut rgba = vec![0u8; 16 * 16 * 4];
        for px in rgba.as_chunks_mut::<4>().0 {
            px[0] = 240;
            px[1] = 120;
            px[2] = 60;
            px[3] = 255;
        }
        let dds = encode_rgba_to_dxt5_dds(16, 16, &rgba);
        assert_eq!(&dds[0..4], b"DDS ");
        assert_eq!(&dds[84..88], b"DXT5");
        assert_eq!(parse_dds_dimensions(&dds), Some((16, 16)));
        assert_eq!(dds.len(), 128 + 4 * 4 * 16);
    }
}
