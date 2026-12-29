//! Eugen `EUG0/CNDF` 编译块与贴图集 (`TextureSmall.atlas`) 解析器（纯 Rust `ruzstd` 解压）。

use ruzstd::decoding::FrameDecoder;
use std::collections::{HashMap, HashSet};

#[derive(Debug, Clone)]
pub struct Reader<'a> {
    pub data: &'a [u8],
    pub pos: usize,
    section: &'a str,
}

impl<'a> Reader<'a> {
    pub fn new(data: &'a [u8], section: &'a str) -> Self {
        Self {
            data,
            pos: 0,
            section,
        }
    }

    pub fn take(&mut self, n: usize) -> Result<&'a [u8], String> {
        let end = self
            .pos
            .checked_add(n)
            .ok_or_else(|| format!("CNDF {} 越界 at {}", self.section, self.pos))?;
        let slice = self
            .data
            .get(self.pos..end)
            .ok_or_else(|| format!("CNDF {} 截断 at {}", self.section, self.pos))?;
        self.pos = end;
        Ok(slice)
    }

    pub fn u8(&mut self) -> Result<u8, String> {
        Ok(self.take(1)?[0])
    }
    pub fn i8(&mut self) -> Result<i8, String> {
        Ok(self.take(1)?[0] as i8)
    }
    pub fn i16(&mut self) -> Result<i16, String> {
        Ok(i16::from_le_bytes(self.take(2)?.try_into().expect("2B")))
    }
    pub fn u16(&mut self) -> Result<u16, String> {
        Ok(u16::from_le_bytes(self.take(2)?.try_into().expect("2B")))
    }
    pub fn i32(&mut self) -> Result<i32, String> {
        Ok(i32::from_le_bytes(self.take(4)?.try_into().expect("4B")))
    }
    pub fn u32(&mut self) -> Result<u32, String> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into().expect("4B")))
    }
    pub fn i64(&mut self) -> Result<i64, String> {
        Ok(i64::from_le_bytes(self.take(8)?.try_into().expect("8B")))
    }
    pub fn u64(&mut self) -> Result<u64, String> {
        Ok(u64::from_le_bytes(self.take(8)?.try_into().expect("8B")))
    }
    pub fn f32(&mut self) -> Result<f32, String> {
        let v = f32::from_le_bytes(self.take(4)?.try_into().expect("4B"));
        if !v.is_finite() {
            return Err(format!("CNDF {} 非法 f32", self.section));
        }
        Ok(v)
    }
    pub fn f64(&mut self) -> Result<f64, String> {
        let v = f64::from_le_bytes(self.take(8)?.try_into().expect("8B"));
        if !v.is_finite() {
            return Err(format!("CNDF {} 非法 f64", self.section));
        }
        Ok(v)
    }
}

pub fn zstd_decompress_exact(frame: &[u8], expected_len: usize) -> Result<Vec<u8>, String> {
    if frame.len() < 4 || frame[0..4] != [0x28, 0xb5, 0x2f, 0xfd] {
        return Err("缺少 ZSTD 帧魔数".to_string());
    }
    let mut dec = FrameDecoder::new();
    let mut out = vec![0u8; expected_len];
    let n = dec
        .decode_all(frame, &mut out)
        .map_err(|e| format!("ZSTD 解压失败: {e}"))?;
    out.truncate(n);
    if out.len() != expected_len {
        return Err(format!(
            "ZSTD 解压长度不一致: 期望 {expected_len}, 实际 {}",
            out.len()
        ));
    }
    Ok(out)
}

pub fn read_cndf_body(data: &[u8]) -> Result<(Vec<u8>, u64), String> {
    if data.len() < 48 {
        return Err("CNDF 头部截断".to_string());
    }
    let magic = &data[0..4];
    let version = u32::from_le_bytes(data[4..8].try_into().expect("4B"));
    let kind = &data[8..12];
    let flags = u32::from_le_bytes(data[12..16].try_into().expect("4B"));
    let toc = u64::from_le_bytes(data[16..24].try_into().expect("8B"));
    let header_size = u64::from_le_bytes(data[24..32].try_into().expect("8B"));
    let total_size = u64::from_le_bytes(data[32..40].try_into().expect("8B"));
    if magic != b"EUG0" || version != 1 || kind != b"CNDF" || flags != 2 || header_size != 40 {
        return Err("不支持的 CNDF 文件头".to_string());
    }
    let raw_size = u32::from_le_bytes(data[40..44].try_into().expect("4B")) as usize;
    if raw_size == 0 || raw_size > 50_000_000 || total_size != (raw_size as u64 + 40) {
        return Err(format!("CNDF 解压长度异常: {raw_size}"));
    }
    let raw = zstd_decompress_exact(&data[44..], raw_size)?;
    Ok((raw, toc))
}

pub fn read_tables(raw: &[u8], toc: u64) -> Result<HashMap<String, &[u8]>, String> {
    let pos = (toc as usize)
        .checked_sub(40)
        .ok_or_else(|| "CNDF TOC 偏移非法".to_string())?;
    if pos + 8 > raw.len() || &raw[pos..pos + 4] != b"TOC0" {
        return Err("CNDF TOC0 魔数错误".to_string());
    }
    let mut r = Reader::new(&raw[pos + 4..], "TOC0");
    let count = r.u32()? as usize;
    if count == 0 || pos + 8 + count * 24 != raw.len() {
        return Err("CNDF TOC0 长度非法".to_string());
    }
    let mut tables = HashMap::with_capacity(count);
    for _ in 0..count {
        let name_raw = r.take(8)?;
        let offset = r.u64()? as usize;
        let size = r.u64()? as usize;
        let end_trim = name_raw.iter().rposition(|&b| b != 0).map_or(0, |i| i + 1);
        let name = std::str::from_utf8(&name_raw[..end_trim])
            .map_err(|e| format!("CNDF 段名非 UTF-8: {e}"))?
            .to_string();
        if name.is_empty() || name.contains('\0') || tables.contains_key(&name) {
            return Err(format!("CNDF 段名重复或非法: {name:?}"));
        }
        let start = offset
            .checked_sub(40)
            .ok_or_else(|| format!("CNDF 段偏移非法: {name}"))?;
        let end = start
            .checked_add(size)
            .ok_or_else(|| format!("CNDF 段长度溢出: {name}"))?;
        if end > pos {
            return Err(format!("CNDF 段越界: {name}"));
        }
        tables.insert(name, &raw[start..end]);
    }
    Ok(tables)
}

pub fn read_strings(data: &[u8], section: &str) -> Result<Vec<String>, String> {
    let mut r = Reader::new(data, section);
    let mut out = Vec::new();
    while r.pos < data.len() {
        let len = r.u32()? as usize;
        let bytes = r.take(len)?;
        let s = std::str::from_utf8(bytes)
            .map_err(|e| format!("CNDF {section} 字符串 UTF-8 错误: {e}"))?
            .to_string();
        out.push(s);
    }
    Ok(out)
}

pub fn read_props(data: &[u8]) -> Result<Vec<(String, usize)>, String> {
    let mut r = Reader::new(data, "PROP");
    let mut out = Vec::new();
    while r.pos < data.len() {
        let len = r.u32()? as usize;
        let bytes = r.take(len)?;
        let s = std::str::from_utf8(bytes)
            .map_err(|e| format!("CNDF PROP 字符串 UTF-8 错误: {e}"))?
            .to_string();
        let owner = r.u32()? as usize;
        out.push((s, owner));
    }
    Ok(out)
}

#[allow(dead_code)]
#[derive(Debug, Clone)]
pub enum CndfVal {
    Bool(bool),
    I8(i8),
    I16(i16),
    U16(u16),
    I32(i32),
    U32(u32),
    I64(i64),
    U64(u64),
    F32(f32),
    F64(f64),
    Str(String),
    Ref {
        external: bool,
        target: u32,
        cls: Option<u32>,
    },
    List(Vec<CndfVal>),
    Map(Vec<(CndfVal, CndfVal)>),
    Pair(Box<(CndfVal, CndfVal)>),
    Guid([u8; 16]),
    Vec2I(i32, i32),
    Vec2F(f32, f32),
    Vec3I(i32, i32, i32),
    Vec3F(f32, f32, f32),
    Vec4F(f32, f32, f32, f32),
    U8x4([u8; 4]),
}

impl CndfVal {
    pub fn as_str(&self) -> Option<&str> {
        match self {
            CndfVal::Str(s) => Some(s.as_str()),
            _ => None,
        }
    }
    pub fn as_u64(&self) -> Option<u64> {
        match self {
            CndfVal::U64(v) => Some(*v),
            _ => None,
        }
    }
    pub fn as_i32(&self) -> Option<i32> {
        match self {
            CndfVal::I32(v) => Some(*v),
            _ => None,
        }
    }
    pub fn as_guid(&self) -> Option<[u8; 16]> {
        match self {
            CndfVal::Guid(g) => Some(*g),
            _ => None,
        }
    }
}

#[allow(dead_code)]
pub struct CompiledNdf {
    pub classes: Vec<String>,
    pub properties: Vec<(String, usize)>,
    pub strings: Vec<String>,
    pub imports: HashMap<u32, String>,
    pub objects: Vec<(usize, HashMap<String, CndfVal>)>,
}

impl CompiledNdf {
    pub fn parse(data: &[u8]) -> Result<Self, String> {
        let (raw, toc) = read_cndf_body(data)?;
        let tables = read_tables(&raw, toc)?;
        let classes = read_strings(tables.get("CLAS").ok_or("缺少 CLAS")?, "CLAS")?;
        let properties = read_props(tables.get("PROP").ok_or("缺少 PROP")?)?;
        let strings = read_strings(tables.get("STRG").ok_or("缺少 STRG")?, "STRG")?;
        let imports = if let (Some(impr), Some(tran)) = (tables.get("IMPR"), tables.get("TRAN")) {
            let tran_strings = read_strings(tran, "TRAN")?;
            let mut map = HashMap::new();
            if !impr.is_empty() {
                parse_impr(impr, 0, impr.len(), "", &tran_strings, &mut map, 0)?;
            }
            map
        } else {
            HashMap::new()
        };

        let obje = tables.get("OBJE").ok_or("缺少 OBJE")?;
        let mut r = Reader::new(obje, "OBJE");
        let mut objects = Vec::new();
        while r.pos < obje.len() {
            let cls = r.u32()? as usize;
            if cls >= classes.len() {
                return Err(format!("CNDF 非法类索引: {cls}"));
            }
            let mut fields = HashMap::new();
            loop {
                let idx = r.u32()?;
                if idx == 0xabab_abab {
                    break;
                }
                let (name, owner) = properties
                    .get(idx as usize)
                    .ok_or_else(|| format!("CNDF 非法属性索引: {idx}"))?;
                if *owner != cls {
                    return Err(format!("CNDF 属性归属错误: {}.{}", classes[cls], name));
                }
                let val = read_value(&mut r, &strings, 0)?;
                fields.insert(name.clone(), val);
            }
            objects.push((cls, fields));
        }

        Ok(Self {
            classes,
            properties,
            strings,
            imports,
            objects,
        })
    }

    pub fn ids_of_class(&self, cls_name: &str) -> Vec<usize> {
        self.objects
            .iter()
            .enumerate()
            .filter_map(|(i, (c, _))| (self.classes[*c] == cls_name).then_some(i))
            .collect()
    }
}

fn parse_impr(
    data: &[u8],
    pos: usize,
    end: usize,
    prefix: &str,
    strings: &[String],
    out: &mut HashMap<u32, String>,
    depth: usize,
) -> Result<(), String> {
    if depth >= 64 || pos + 12 > end {
        return Err("IMPR 节点非法".to_string());
    }
    let sid = u32::from_le_bytes(data[pos..pos + 4].try_into().expect("4B")) as usize;
    let index = u32::from_le_bytes(data[pos + 4..pos + 8].try_into().expect("4B"));
    let count = u32::from_le_bytes(data[pos + 8..pos + 12].try_into().expect("4B")) as usize;
    let start = pos + 12;
    if sid >= strings.len() || start + 4 * count > end {
        return Err("IMPR 字符串或子节点越界".to_string());
    }
    let part = &strings[sid];
    let path = if prefix.is_empty() {
        part.clone()
    } else {
        format!("{prefix}/{part}")
    };
    if index != 0xffff_ffff {
        out.insert(index, path.clone());
    }
    let mut children = Vec::with_capacity(count);
    for i in 0..count {
        let off = u32::from_le_bytes(
            data[start + 4 * i..start + 4 * i + 4]
                .try_into()
                .expect("4B"),
        ) as usize;
        children.push(start + off);
    }
    for (i, &child) in children.iter().enumerate() {
        let child_end = children.get(i + 1).copied().unwrap_or(end);
        parse_impr(data, child, child_end, &path, strings, out, depth + 1)?;
    }
    Ok(())
}

fn read_value(r: &mut Reader<'_>, strings: &[String], depth: usize) -> Result<CndfVal, String> {
    if depth >= 64 {
        return Err("CNDF 值嵌套过深".to_string());
    }
    let typ = r.u32()?;
    match typ {
        0 => Ok(CndfVal::Bool(r.u8()? != 0)),
        1 => Ok(CndfVal::I8(r.i8()?)),
        2 => Ok(CndfVal::I32(r.i32()?)),
        3 => Ok(CndfVal::U32(r.u32()?)),
        4 => Ok(CndfVal::I64(r.i64()?)),
        5 => Ok(CndfVal::F32(r.f32()?)),
        6 => Ok(CndfVal::F64(r.f64()?)),
        7 | 0x1c => {
            let idx = r.u32()? as usize;
            let s = strings
                .get(idx)
                .ok_or_else(|| format!("CNDF STRG 越界: {idx}"))?;
            Ok(CndfVal::Str(s.clone()))
        }
        9 => {
            let marker = r.u32()?;
            match marker {
                0xaaaa_aaaa => Ok(CndfVal::Ref {
                    external: true,
                    target: r.u32()?,
                    cls: None,
                }),
                0xbbbb_bbbb => Ok(CndfVal::Ref {
                    external: false,
                    target: r.u32()?,
                    cls: Some(r.u32()?),
                }),
                other => Err(format!("CNDF 未知引用标记: {other:#x}")),
            }
        }
        0x11 => {
            let count = r.u32()? as usize;
            let mut items = Vec::with_capacity(count.min(4096));
            for _ in 0..count {
                items.push(read_value(r, strings, depth + 1)?);
            }
            Ok(CndfVal::List(items))
        }
        0x12 => {
            let count = r.u32()? as usize;
            let mut items = Vec::with_capacity(count.min(4096));
            for _ in 0..count {
                let k = read_value(r, strings, depth + 1)?;
                let v = read_value(r, strings, depth + 1)?;
                items.push((k, v));
            }
            Ok(CndfVal::Map(items))
        }
        0x18 => Ok(CndfVal::I16(r.i16()?)),
        0x19 => Ok(CndfVal::U16(r.u16()?)),
        0x1a => {
            let bytes: [u8; 16] = r.take(16)?.try_into().expect("16B");
            Ok(CndfVal::Guid(bytes))
        }
        0x1d => Ok(CndfVal::U64(r.u64()?)),
        0x0b => Ok(CndfVal::Vec3F(r.f32()?, r.f32()?, r.f32()?)),
        0x0c => Ok(CndfVal::Vec4F(r.f32()?, r.f32()?, r.f32()?, r.f32()?)),
        0x0d => Ok(CndfVal::U8x4(r.take(4)?.try_into().expect("4B"))),
        0x0e => Ok(CndfVal::Vec3I(r.i32()?, r.i32()?, r.i32()?)),
        0x1f => Ok(CndfVal::Vec2I(r.i32()?, r.i32()?)),
        0x21 => Ok(CndfVal::Vec2F(r.f32()?, r.f32()?)),
        0x22 => {
            let a = read_value(r, strings, depth + 1)?;
            let b = read_value(r, strings, depth + 1)?;
            Ok(CndfVal::Pair(Box::new((a, b))))
        }
        other => Err(format!("不支持的 CNDF 值类型: {other:#x}")),
    }
}

#[derive(Debug, Clone)]
pub struct AtlasSprite {
    pub name: String,
    pub tex: String,
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    pub normalized: bool,
    pub revision: u32,
}

pub fn parse_atlas_bytes(data: &[u8], revision: u32) -> Result<Vec<AtlasSprite>, String> {
    let compiled = CompiledNdf::parse(data)?;
    let has_abspos = compiled.properties.iter().any(|(n, o)| {
        n == "AbsPos" && compiled.classes.get(*o).map(String::as_str) == Some("TTextureSmall")
    });
    let topo_set: HashSet<usize> = compiled
        .ids_of_class("TTextureSmallContainer")
        .into_iter()
        .collect();

    let mut containers: HashMap<usize, (String, i32, i32)> = HashMap::new();
    for oid in &topo_set {
        let fields = &compiled.objects[*oid].1;
        let tex = fields
            .get("TextureFileName")
            .and_then(CndfVal::as_str)
            .ok_or("Atlas 容器缺少 TextureFileName")?
            .to_string();
        let (cw, ch) = match fields.get("Size") {
            Some(CndfVal::Vec2I(w, h)) => (*w, *h),
            _ => return Err("Atlas 容器缺少 Size".to_string()),
        };
        containers.insert(*oid, (tex, cw, ch));
    }

    let mut sprites = Vec::new();
    for oid in compiled.ids_of_class("TTextureSmall") {
        let fields = &compiled.objects[oid].1;
        let name = fields
            .get("TexturePartFileName")
            .and_then(CndfVal::as_str)
            .ok_or("Atlas sprite 缺少 TexturePartFileName")?
            .to_string();
        let target = match fields.get("Container") {
            Some(CndfVal::Ref { target, .. }) => *target as usize,
            _ => return Err(format!("Atlas sprite 缺少 Container: {name}")),
        };
        let (tex, _cw, _ch) = containers
            .get(&target)
            .ok_or_else(|| format!("Atlas container 不存在: {target}"))?;
        let (w, h) = match fields.get("SizeInPixels") {
            Some(CndfVal::Vec2F(w, h)) => (*w, *h),
            _ => return Err(format!("Atlas sprite 缺少 SizeInPixels: {name}")),
        };
        let (min_u, min_v) = match fields.get("MinUV") {
            Some(CndfVal::Vec2F(u, v)) => (*u, *v),
            _ => (0.0, 0.0),
        };
        let (x, y) = if has_abspos {
            match fields.get("AbsPos") {
                Some(CndfVal::Vec2F(ax, ay)) => (*ax, *ay),
                _ => (0.0, 0.0),
            }
        } else {
            (min_u, min_v)
        };
        sprites.push(AtlasSprite {
            name,
            tex: tex.clone(),
            x,
            y,
            w,
            h,
            normalized: !has_abspos,
            revision,
        });
    }
    Ok(sprites)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ruzstd_09_decompresses_valid_frame_and_rejects_corrupt_input() {
        // 标准 RFC 8878 Zstd 帧：magic + FHD(0x20, single-segment 1B FCS) + FCS(11) + raw last block(11B) + "WARNO-CNDF!"
        let mut frame = vec![0x28, 0xb5, 0x2f, 0xfd, 0x20, 11, (11 << 3) | 1, 0x00, 0x00];
        frame.extend_from_slice(b"WARNO-CNDF!");
        let out = zstd_decompress_exact(&frame, 11).expect("ruzstd 0.9 解压合法帧失败");
        assert_eq!(out, b"WARNO-CNDF!");

        assert!(zstd_decompress_exact(b"bad-magic", 4).is_err());
        assert!(zstd_decompress_exact(&frame[..6], 11).is_err());
    }
}
