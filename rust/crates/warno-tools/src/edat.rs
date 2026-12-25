//! Eugen `.dat` (`edat` v2 / v3) 只读前缀树索引读取器（基于 `memmap2` 零拷贝随机读）。

use memmap2::Mmap;
use std::collections::HashMap;
use std::fs::File;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy)]
pub struct EdatEntry {
    pub offset: u64,
    pub length: u64,
}

#[allow(dead_code)]
pub struct Edat {
    pub path: PathBuf,
    pub version: u32,
    pub base: u64,
    pub files: HashMap<String, EdatEntry>,
    mmap: Mmap,
}

fn read_u32_le(data: &[u8], pos: usize) -> Result<u32, String> {
    let slice = data
        .get(pos..pos + 4)
        .ok_or_else(|| format!("edat 越界读取 u32 at {pos}"))?;
    Ok(u32::from_le_bytes(slice.try_into().expect("4 bytes")))
}

fn read_u64_le(data: &[u8], pos: usize) -> Result<u64, String> {
    let slice = data
        .get(pos..pos + 8)
        .ok_or_else(|| format!("edat 越界读取 u64 at {pos}"))?;
    Ok(u64::from_le_bytes(slice.try_into().expect("8 bytes")))
}

impl Edat {
    pub fn open(path: impl AsRef<Path>) -> Result<Self, String> {
        let path = path.as_ref().to_path_buf();
        let file =
            File::open(&path).map_err(|e| format!("打开 edat 失败 ({}): {e}", path.display()))?;
        let file_size = file
            .metadata()
            .map_err(|e| format!("读取 edat 大小失败 ({}): {e}", path.display()))?
            .len();
        // SAFETY: 游戏只读安装目录，仅做只读内存映射
        let mmap = unsafe { Mmap::map(&file) }
            .map_err(|e| format!("mmap edat 失败 ({}): {e}", path.display()))?;
        if mmap.len() < 64 || &mmap[0..4] != b"edat" {
            return Err(format!("不是有效的 edat 文件: {}", path.display()));
        }
        let version = read_u32_le(&mmap, 4)?;
        let (start, size, base) = match version {
            3 => (
                read_u32_le(&mmap, 8)? as usize,
                read_u32_le(&mmap, 12)? as usize,
                read_u64_le(&mmap, 16)?,
            ),
            2 => (
                read_u32_le(&mmap, 25)? as usize,
                read_u32_le(&mmap, 29)? as usize,
                read_u32_le(&mmap, 33)? as u64,
            ),
            other => {
                return Err(format!("不支持的 edat 版本 {other}: {}", path.display()));
            }
        };
        let end = start
            .checked_add(size)
            .ok_or_else(|| format!("edat 索引表溢出: {}", path.display()))?;
        let table = mmap
            .get(start..end)
            .ok_or_else(|| format!("edat 索引表截断: {}", path.display()))?;

        let mut files = HashMap::new();
        walk_tree(table, 0, table.len(), "", base, file_size, &mut files)?;

        Ok(Self {
            path,
            version,
            base,
            files,
            mmap,
        })
    }

    pub fn read_slice(&self, name: &str) -> Result<&[u8], String> {
        let entry = self
            .files
            .get(name)
            .ok_or_else(|| format!("edat 缺少条目 {name}: {}", self.path.display()))?;
        let start = entry.offset as usize;
        let end = start
            .checked_add(entry.length as usize)
            .ok_or_else(|| format!("edat 条目偏移溢出: {name}"))?;
        self.mmap
            .get(start..end)
            .ok_or_else(|| format!("edat 条目越界: {name}"))
    }

    pub fn read_vec(&self, name: &str) -> Result<Vec<u8>, String> {
        Ok(self.read_slice(name)?.to_vec())
    }
}

fn walk_tree(
    table: &[u8],
    mut pos: usize,
    end: usize,
    prefix: &str,
    base: u64,
    file_size: u64,
    out: &mut HashMap<String, EdatEntry>,
) -> Result<(), String> {
    while pos < end {
        let length = read_u32_le(table, pos)? as usize;
        let span = read_u32_le(table, pos + 4)? as usize;
        let stop = if span != 0 { pos + span } else { end };
        if stop > end || stop <= pos {
            return Err(format!("edat 索引节点跨度非法 at {pos}"));
        }
        if length != 0 {
            let part_end = pos + length;
            let raw = table
                .get(pos + 8..part_end)
                .ok_or_else(|| format!("edat 目录前缀越界 at {pos}"))?;
            let trimmed = if raw.last() == Some(&0) {
                &raw[..raw.len() - 1]
            } else {
                raw
            };
            let part =
                std::str::from_utf8(trimmed).map_err(|e| format!("edat 目录 UTF-8 错误: {e}"))?;
            let next_prefix = format!("{prefix}{part}");
            walk_tree(table, part_end, stop, &next_prefix, base, file_size, out)?;
        } else {
            let rel_off = read_u64_le(table, pos + 8)?;
            let count = read_u64_le(table, pos + 16)?;
            let raw_name = table
                .get(pos + 40..stop)
                .ok_or_else(|| format!("edat 文件名越界 at {pos}"))?;
            let name_bytes = raw_name.split(|&b| b == 0).next().unwrap_or(raw_name);
            let name = std::str::from_utf8(name_bytes)
                .map_err(|e| format!("edat 文件名 UTF-8 错误: {e}"))?;
            let abs = base
                .checked_add(rel_off)
                .ok_or_else(|| format!("edat 绝对偏移溢出: {prefix}{name}"))?;
            if abs.saturating_add(count) > file_size {
                return Err(format!("edat 条目越界: {prefix}{name}"));
            }
            out.insert(
                format!("{prefix}{name}"),
                EdatEntry {
                    offset: abs,
                    length: count,
                },
            );
        }
        pos = stop;
    }
    Ok(())
}
