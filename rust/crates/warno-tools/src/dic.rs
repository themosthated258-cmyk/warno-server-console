//! Eugen `TRAD` UTF-16-LE 本地化字典读取器（对齐 `ndf_data.py::read_dictionary`）。

use std::collections::HashMap;

pub fn read_dictionary_bytes(data: &[u8], label: &str) -> Result<HashMap<u64, String>, String> {
    if data.len() < 8 || &data[0..4] != b"TRAD" {
        return Err(format!("无效 TRAD 字典头: {label}"));
    }
    let count = u32::from_le_bytes(data[4..8].try_into().expect("4 bytes")) as usize;
    let index_end = 8usize
        .checked_add(count.checked_mul(16).ok_or("TRAD 长度溢出")?)
        .ok_or("TRAD 长度溢出")?;
    if index_end > data.len() {
        return Err(format!("TRAD 索引表截断: {label}"));
    }

    let mut out = HashMap::with_capacity(count);
    for i in 0..count {
        let base = 8 + i * 16;
        let key = u64::from_le_bytes(data[base..base + 8].try_into().expect("8 bytes"));
        let offset =
            u32::from_le_bytes(data[base + 8..base + 12].try_into().expect("4 bytes")) as usize;
        let char_len =
            u32::from_le_bytes(data[base + 12..base + 16].try_into().expect("4 bytes")) as usize;
        let byte_len = char_len.checked_mul(2).ok_or("TRAD 字符串长度溢出")?;
        let stop = offset.checked_add(byte_len).ok_or("TRAD 字符串偏移溢出")?;
        if offset < index_end || stop > data.len() || offset % 2 != 0 {
            return Err(format!("TRAD 字典范围非法: {label} entry {i}"));
        }
        let slice = &data[offset..stop];
        let mut units = Vec::with_capacity(char_len);
        for chunk in slice.as_chunks::<2>().0 {
            units.push(u16::from_le_bytes([chunk[0], chunk[1]]));
        }
        let value = String::from_utf16(&units)
            .map_err(|e| format!("TRAD UTF-16 解码失败 ({label} #{i}): {e}"))?;
        if value.contains('\0') {
            return Err(format!("TRAD 字符串含 NUL: {label} {key:#x}"));
        }
        if out.insert(key, value).is_some() {
            return Err(format!("TRAD 键重复: {label} {key:#x}"));
        }
    }
    Ok(out)
}
