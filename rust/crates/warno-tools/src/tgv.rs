//! Eugen `.tgv` v3 (`A8B8G8R8_LIN`, ZSTD mip) 解码与 12 核并发 WebP 编码器。

use image::{RgbaImage, imageops};
use std::path::Path;

use crate::cndf::zstd_decompress_exact;

pub fn decode_tgv(data: &[u8]) -> Result<RgbaImage, String> {
    if data.len() < 28 {
        return Err("TGV 头部截断".to_string());
    }
    let version = u32::from_le_bytes(data[0..4].try_into().expect("4B"));
    let typ = u32::from_le_bytes(data[4..8].try_into().expect("4B"));
    let width = u32::from_le_bytes(data[8..12].try_into().expect("4B"));
    let height = u32::from_le_bytes(data[12..16].try_into().expect("4B"));
    let mip_count = u16::from_le_bytes(data[24..26].try_into().expect("2B")) as usize;
    let fmt_len = u16::from_le_bytes(data[26..28].try_into().expect("2B")) as usize;
    if version != 3 || typ != 2 || width == 0 || height == 0 || mip_count == 0 {
        return Err(format!(
            "不支持的 TGV 格式/尺寸: v={version} t={typ} {width}x{height}"
        ));
    }
    let fmt_end = 28 + fmt_len;
    let table_start = fmt_end + 16;
    let table_end = table_start + 8 * mip_count;
    if table_end > data.len() {
        return Err("TGV 目录表越界".to_string());
    }
    let fmt_bytes = &data[28..fmt_end];
    if fmt_bytes != b"A8B8G8R8_LIN" && fmt_bytes != b"A8B8G8R8_LIN\0" {
        return Err("不支持的 TGV 像素格式".to_string());
    }
    let full_size = (width as usize)
        .checked_mul(height as usize)
        .and_then(|v| v.checked_mul(4))
        .ok_or("TGV 尺寸溢出")?;

    for i in 0..mip_count {
        let off = u32::from_le_bytes(
            data[table_start + 4 * i..table_start + 4 * i + 4]
                .try_into()
                .expect("4B"),
        ) as usize;
        let sz = u32::from_le_bytes(
            data[table_start + 4 * mip_count + 4 * i..table_start + 4 * mip_count + 4 * i + 4]
                .try_into()
                .expect("4B"),
        ) as usize;
        if off < table_end || sz < 12 || off + sz > data.len() {
            continue;
        }
        let block = &data[off..off + sz];
        if &block[0..4] != b"ZSTD" {
            continue;
        }
        let expected = u32::from_le_bytes(block[4..8].try_into().expect("4B")) as usize;
        if expected == full_size {
            let raw = zstd_decompress_exact(&block[8..], expected)?;
            return RgbaImage::from_raw(width, height, raw)
                .ok_or_else(|| "构造 RgbaImage 失败".to_string());
        }
    }
    Err("TGV 缺少最高分辨率 mip".to_string())
}

pub fn encode_webp(
    img: &RgbaImage,
    target_w: u32,
    target_h: u32,
    quality: f32,
) -> Result<Vec<u8>, String> {
    let resized = if img.width() == target_w && img.height() == target_h {
        img.clone()
    } else {
        imageops::resize(img, target_w, target_h, imageops::FilterType::Lanczos3)
    };
    let enc = webp::Encoder::from_rgba(resized.as_raw(), resized.width(), resized.height());
    let mem = enc.encode(quality);
    Ok(mem.to_vec())
}

pub fn write_bytes_atomic(path: &Path, data: &[u8]) -> Result<(), String> {
    if let Some(p) = path.parent() {
        std::fs::create_dir_all(p).map_err(|e| e.to_string())?;
    }
    let tmp = path.with_extension("tmp_wt");
    std::fs::write(&tmp, data).map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, path).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        e.to_string()
    })
}
