//! 严格文本 NDF 解析器 + 编译 `.txn` 交叉校验（对齐 `tools/warno_extract/ndf_data.py`）。

use indexmap::IndexMap;
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

use crate::cndf::{CndfVal, CompiledNdf};

static COMMENT_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"'(?:\\.|[^'\\])*'|(?:\x22(?:\\.|[^\x22\\])*\x22)|//[^\r\n]*|/\*[\s\S]*?\*/")
        .expect("comment regex")
});

/// 剥离行/块注释，保留引号字符串与换行符。
pub fn strip_comments(text: &str) -> String {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    COMMENT_RE
        .replace_all(text, |caps: &regex::Captures<'_>| {
            let m = &caps[0];
            if m.starts_with('/') {
                m.chars()
                    .map(|c| if c == '\r' || c == '\n' { c } else { ' ' })
                    .collect::<String>()
            } else {
                m.to_string()
            }
        })
        .into_owned()
}

/// 从 `start`（必须为 `(` / `[` / `{`）找到配对结束符，返回 `(inner, after_end)`。
pub fn balanced(text: &str, start: usize) -> Result<(&str, usize), String> {
    let bytes = text.as_bytes();
    if start >= bytes.len() {
        return Err("NDF 括弧起始越界".to_string());
    }
    let open = bytes[start];
    if !matches!(open, b'(' | b'[' | b'{') {
        return Err(format!("NDF 期望开括弧，实际: {}", open as char));
    }
    let mut stack: Vec<u8> = Vec::new();
    let mut quote: u8 = 0;
    let mut escaped = false;
    let mut pos = start;
    while pos < bytes.len() {
        let ch = bytes[pos];
        if quote != 0 {
            if escaped {
                escaped = false;
            } else if ch == b'\\' {
                escaped = true;
            } else if ch == quote {
                quote = 0;
            }
            pos += 1;
            continue;
        }
        if ch == b'\'' || ch == b'"' {
            quote = ch;
        } else if matches!(ch, b'(' | b'[' | b'{') {
            let close = match ch {
                b'(' => b')',
                b'[' => b']',
                b'{' => b'}',
                _ => unreachable!(),
            };
            stack.push(close);
        } else if matches!(ch, b')' | b']' | b'}') {
            let Some(exp) = stack.pop() else {
                return Err("NDF 括弧不匹配".to_string());
            };
            if exp != ch {
                return Err("NDF 括弧交叉不匹配".to_string());
            }
            if stack.is_empty() {
                return Ok((&text[start + 1..pos], pos + 1));
            }
        }
        pos += 1;
    }
    Err("NDF 未闭合块或字符串".to_string())
}

pub fn parse_blocks(
    text: &str,
    cls: &str,
    exported: bool,
) -> Result<IndexMap<String, String>, String> {
    let prefix = if exported { r"export\s+" } else { "" };
    let pat = format!(r"(?m)^\s*{prefix}(\w+)\s+is\s+{cls}\s*([\[(])");
    let re = Regex::new(&pat).map_err(|e| e.to_string())?;
    let mut out = IndexMap::new();
    for caps in re.captures_iter(text) {
        let name = caps[1].to_string();
        let open_pos = caps.get(2).expect("delim").start();
        let (body, _) = balanced(text, open_pos)?;
        out.insert(name, body.to_string());
    }
    Ok(out)
}

/// 仅提取当前对象顶层字段值（忽略嵌套括弧与字符串内的同名字段）。
pub fn assignment(body: &str, field: &str) -> Option<String> {
    let bytes = body.as_bytes();
    let mut pos = 0;
    let mut depth = 0usize;
    let mut quote: u8 = 0;
    let mut escaped = false;
    while pos < bytes.len() {
        let ch = bytes[pos];
        if quote != 0 {
            if escaped {
                escaped = false;
            } else if ch == b'\\' {
                escaped = true;
            } else if ch == quote {
                quote = 0;
            }
            pos += 1;
            continue;
        }
        if ch == b'\'' || ch == b'"' {
            quote = ch;
            pos += 1;
            continue;
        }
        if matches!(ch, b'(' | b'[' | b'{') {
            depth += 1;
            pos += 1;
            continue;
        }
        if matches!(ch, b')' | b']' | b'}') {
            depth = depth.saturating_sub(1);
            pos += 1;
            continue;
        }
        if depth == 0 && (ch.is_ascii_alphabetic() || ch == b'_') {
            let ident_start = pos;
            while pos < bytes.len() && (bytes[pos].is_ascii_alphanumeric() || bytes[pos] == b'_') {
                pos += 1;
            }
            let ident = &body[ident_start..pos];
            if ident == field {
                let mut cur = pos;
                while cur < bytes.len() && bytes[cur].is_ascii_whitespace() {
                    cur += 1;
                }
                if cur < bytes.len() && bytes[cur] == b'=' {
                    cur += 1;
                    while cur < bytes.len() && bytes[cur].is_ascii_whitespace() {
                        cur += 1;
                    }
                    if body[cur..].starts_with("MAP") {
                        let after = cur + 3;
                        if after < bytes.len()
                            && !bytes[after].is_ascii_alphanumeric()
                            && bytes[after] != b'_'
                        {
                            cur = after;
                            while cur < bytes.len() && bytes[cur].is_ascii_whitespace() {
                                cur += 1;
                            }
                        }
                    }
                    if cur >= bytes.len() {
                        return None;
                    }
                    let start_ch = bytes[cur];
                    if matches!(start_ch, b'[' | b'(') {
                        if let Ok((_, end)) = balanced(body, cur) {
                            return Some(body[cur..end].to_string());
                        }
                        return None;
                    }
                    if start_ch == b'\'' || start_ch == b'"' {
                        let q = start_ch;
                        let mut p = cur + 1;
                        let mut esc = false;
                        while p < bytes.len() {
                            if esc {
                                esc = false;
                            } else if bytes[p] == b'\\' {
                                esc = true;
                            } else if bytes[p] == q {
                                return Some(body[cur..=p].to_string());
                            }
                            p += 1;
                        }
                        return None;
                    }
                    if body[cur..].starts_with("GUID:{")
                        && let Some(end_brace) = body[cur..].find('}')
                    {
                        return Some(body[cur..cur + end_brace + 1].to_string());
                    }
                    let mut p = cur;
                    while p < bytes.len()
                        && !bytes[p].is_ascii_whitespace()
                        && !matches!(bytes[p], b',' | b']' | b')')
                    {
                        p += 1;
                    }
                    return Some(body[cur..p].to_string());
                }
            }
            continue;
        }
        pos += 1;
    }
    None
}

pub fn unquote(raw: &str) -> String {
    let s = raw.trim();
    if s.len() >= 2
        && ((s.starts_with('\'') && s.ends_with('\'')) || (s.starts_with('"') && s.ends_with('"')))
    {
        s[1..s.len() - 1]
            .replace("\\'", "'")
            .replace("\\\"", "\"")
            .replace("\\\\", "\\")
    } else {
        s.to_string()
    }
}

pub fn inline_module<'a>(body: &'a str, cls: &str) -> Result<&'a str, String> {
    let pat = format!(r"\b{cls}\s*\(");
    let re = Regex::new(&pat).map_err(|e| e.to_string())?;
    let m = re
        .find(body)
        .ok_or_else(|| format!("缺少内联模块: {cls}"))?;
    let open = m.end() - 1;
    Ok(balanced(body, open)?.0)
}

pub fn parse_guid_bytes(raw: &str) -> Result<[u8; 16], String> {
    let inner = raw
        .trim()
        .strip_prefix("GUID:{")
        .and_then(|s| s.strip_suffix('}'))
        .ok_or_else(|| format!("非法 GUID: {raw}"))?;
    let hex_str: String = inner.chars().filter(|c| c.is_ascii_hexdigit()).collect();
    if hex_str.len() != 32 {
        return Err(format!("GUID 长度错误: {raw}"));
    }
    let bytes = hex::decode(hex_str).map_err(|e| e.to_string())?;
    Ok(bytes.try_into().expect("16B"))
}

pub fn parse_int_list(raw: &str) -> Vec<i64> {
    let s = raw.trim().trim_start_matches('[').trim_end_matches(']');
    s.split(',')
        .filter_map(|t| t.trim().parse::<i64>().ok())
        .collect()
}

pub fn parse_f64_list(raw: &str) -> Vec<f64> {
    let s = raw.trim().trim_start_matches('[').trim_end_matches(']');
    s.split(',')
        .filter_map(|t| t.trim().parse::<f64>().ok())
        .collect()
}

pub fn has_cjk(s: &str) -> bool {
    s.chars().any(|c| ('\u{3400}'..='\u{9fff}').contains(&c))
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExtractedUnit {
    pub id: u32,
    pub name: String,
    #[serde(rename = "descriptorName")]
    pub descriptor_name: String,
    #[serde(rename = "commandPoints")]
    pub command_points: i64,
    #[serde(rename = "factoryDescriptor")]
    pub factory_descriptor: String,
    pub country: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExtractedPack {
    #[serde(rename = "unitDescriptor")]
    pub unit_descriptor: String,
    #[serde(rename = "availableWithoutTransport")]
    pub available_without_transport: bool,
    #[serde(rename = "numberOfCards")]
    pub number_of_cards: i64,
    #[serde(rename = "numberOfUnitsInPack")]
    pub number_of_units_in_pack: i64,
    #[serde(rename = "numberOfUnitInPackXPMultiplier")]
    pub xp_mult: Vec<f64>,
    #[serde(rename = "availableTransportList")]
    pub transports: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExtractedDivision {
    pub id: u32,
    pub descriptor: String,
    pub cfg: String,
    pub name: String,
    pub zh: String,
    pub alliance: String,
    pub co: u8,
    pub country: String,
    pub playable: bool,
    #[serde(rename = "maxActivationPoints")]
    pub max_ap: Option<i64>,
    pub emblem_texture: String,
    pub costs: IndexMap<String, Vec<i64>>,
    pub packs: Vec<ExtractedPack>,
}

#[allow(dead_code)]
pub struct ExtractedGameData {
    pub units: Vec<ExtractedUnit>,
    pub divisions: Vec<ExtractedDivision>,
    pub unit_names_by_desc: HashMap<String, String>,
    pub unit_ids_by_desc: HashMap<String, u32>,
}

pub fn cfg_from_descriptor(desc: &str) -> String {
    let base = desc
        .strip_prefix("Descriptor_Deck_Division_")
        .unwrap_or(desc);
    base.strip_suffix("_multi").unwrap_or(base).to_string()
}

pub fn alliance_to_coal(alliance: &str) -> u8 {
    let a = alliance.to_ascii_uppercase();
    if a.contains("PACT") || a.contains("WP") || a.contains("SOV") {
        1
    } else {
        0
    }
}

/// 解析全部 12 份基础 NDF + 2 份 `.txn` + 2 份 `.dic`，并与编译对象交叉核对。
pub fn extract_core_game_data(
    ndf_texts: &HashMap<String, String>,
    unit_txn: &[u8],
    div_txn: &[u8],
    us_dic: &HashMap<u64, String>,
    sc_dic: &HashMap<u64, String>,
) -> Result<ExtractedGameData, String> {
    let ser_text = strip_comments(
        ndf_texts
            .get("DeckSerializer.ndf")
            .ok_or("缺少 DeckSerializer.ndf")?,
    );
    let ser = inline_module(&ser_text, "TDeckSerializerEntries")?;

    let pair_re = Regex::new(r"\(([^,]+),\s*(\d+)\)").expect("pair re");
    let mut div_ids: HashMap<String, u32> = HashMap::new();
    let div_ids_raw = assignment(ser, "DivisionIds").ok_or("缺少 DivisionIds")?;
    for caps in pair_re.captures_iter(&div_ids_raw) {
        div_ids.insert(
            caps[1].trim().to_string(),
            caps[2].parse().map_err(|_| "div id parse")?,
        );
    }

    let mut unit_ids: HashMap<String, u32> = HashMap::new();
    let unit_ids_raw = assignment(ser, "UnitIds").ok_or("缺少 UnitIds")?;
    for caps in pair_re.captures_iter(&unit_ids_raw) {
        let key = caps[1]
            .trim()
            .strip_prefix("$/GFX/Unit/")
            .unwrap_or(caps[1].trim());
        let id: u32 = caps[2].parse().map_err(|_| "unit id parse")?;
        unit_ids.insert(key.to_string(), id + 1); // +1 偏移
    }

    // 工厂枚举
    let fac_text = strip_comments(ndf_texts.get("Factories.ndf").ok_or("缺少 Factories.ndf")?);
    let fac_blocks = parse_blocks(&fac_text, "TBaseClass", false)?;
    let fac_body = fac_blocks.get("Factory").ok_or("缺少 Factory enum")?;
    let fac_re = Regex::new(r"\b(\w+)\s+is\s+(\d+)\b").expect("fac re");
    let mut factories: HashMap<String, i32> = HashMap::new();
    for caps in fac_re.captures_iter(fac_body) {
        factories.insert(caps[1].to_string(), caps[2].parse().unwrap_or(0));
    }

    // 编译 Unit.txn
    let unit_compiled = CompiledNdf::parse(unit_txn)?;
    let mut guid_to_uoid: HashMap<[u8; 16], usize> = HashMap::new();
    for oid in unit_compiled.ids_of_class("TEntityDescriptor") {
        if let Some(g) = unit_compiled.objects[oid]
            .1
            .get("DescriptorId")
            .and_then(CndfVal::as_guid)
        {
            guid_to_uoid.insert(g, oid);
        }
    }

    let mut unit_blocks = IndexMap::new();
    for fname in ["TacticalUnits.ndf", "BuildingDescriptors.ndf"] {
        let clean = strip_comments(
            ndf_texts
                .get(fname)
                .ok_or_else(|| format!("缺少 {fname}"))?,
        );
        for (k, v) in parse_blocks(&clean, "TEntityDescriptor", true)? {
            unit_blocks.insert(k, v);
        }
    }

    let mut units = Vec::with_capacity(unit_ids.len());
    let mut unit_names_by_desc = HashMap::new();
    for (desc, &uid) in &unit_ids {
        let body = unit_blocks
            .get(desc)
            .ok_or_else(|| format!("单位文本缺失: {desc}"))?;
        let guid = parse_guid_bytes(&assignment(body, "DescriptorId").ok_or("缺 DescriptorId")?)?;
        let oid = *guid_to_uoid
            .get(&guid)
            .ok_or_else(|| format!("Unit.txn 缺失 GUID: {desc}"))?;
        let modules = match unit_compiled.objects[oid].1.get("ModulesDescriptors") {
            Some(CndfVal::List(l)) => l,
            _ => return Err(format!("Unit.txn 缺失 ModulesDescriptors: {desc}")),
        };
        let mut type_oid = None;
        let mut prod_oid = None;
        let mut ui_oid = None;
        for m in modules {
            if let CndfVal::Ref {
                external: false,
                target,
                cls: Some(c),
            } = m
            {
                match unit_compiled.classes[*c as usize].as_str() {
                    "TTypeUnitModuleDescriptor" => type_oid = Some(*target as usize),
                    "TProductionModuleDescriptor" => prod_oid = Some(*target as usize),
                    "TUnitUIModuleDescriptor" => ui_oid = Some(*target as usize),
                    _ => {}
                }
            }
        }
        let type_oid = type_oid.ok_or_else(|| format!("缺 TTypeUnitModuleDescriptor: {desc}"))?;
        let prod_oid = prod_oid.ok_or_else(|| format!("缺 TProductionModuleDescriptor: {desc}"))?;
        let ui_oid = ui_oid.ok_or_else(|| format!("缺 TUnitUIModuleDescriptor: {desc}"))?;

        let country = unit_compiled.objects[type_oid]
            .1
            .get("MotherCountry")
            .and_then(CndfVal::as_str)
            .unwrap_or("")
            .to_string();
        let fac_int = unit_compiled.objects[prod_oid]
            .1
            .get("FactoryType")
            .and_then(CndfVal::as_i32)
            .unwrap_or(-1);
        let fac_name = factories
            .iter()
            .find(|&(_, &v)| v == fac_int)
            .map(|(k, _)| k.as_str())
            .unwrap_or("Unknown");
        let mut cp: i64 = 0;
        if let Some(CndfVal::Map(entries)) = unit_compiled.objects[prod_oid]
            .1
            .get("ProductionRessourcesNeeded")
        {
            for (k, v) in entries {
                if let (
                    CndfVal::Ref {
                        external: true,
                        target,
                        ..
                    },
                    CndfVal::U32(val),
                ) = (k, v)
                    && unit_compiled.imports.get(target).map(String::as_str)
                        == Some("$/GFX/Resources/Resource_CommandPoints")
                {
                    cp = *val as i64;
                }
            }
        }
        let name_hash = unit_compiled.objects[ui_oid]
            .1
            .get("NameToken")
            .and_then(CndfVal::as_u64)
            .ok_or_else(|| format!("缺 NameToken hash: {desc}"))?;
        let name = us_dic
            .get(&name_hash)
            .ok_or_else(|| format!("UNITS-US.dic 缺失单位名: {desc} {name_hash:#x}"))?
            .clone();
        unit_names_by_desc.insert(desc.clone(), name.clone());
        units.push(ExtractedUnit {
            id: uid,
            name,
            descriptor_name: desc.clone(),
            command_points: cp,
            factory_descriptor: format!("EFactory/{fac_name}"),
            country,
        });
    }
    units.sort_by_key(|u| u.id);

    // 解析 CostMatrix
    let cm_text = strip_comments(
        ndf_texts
            .get("DivisionCostMatrix.ndf")
            .ok_or("缺少 DivisionCostMatrix.ndf")?,
    );
    let cm_pair_re = Regex::new(r"\(Factory/(\w+),\s*(\[[^\]]*\])\)").expect("cm pair");
    let mut matrices: HashMap<String, IndexMap<String, Vec<i64>>> = HashMap::new();
    for (name, body) in parse_blocks(&cm_text, "MAP", false)? {
        let mut map = IndexMap::new();
        for caps in cm_pair_re.captures_iter(&body) {
            map.insert(caps[1].to_string(), parse_int_list(&caps[2]));
        }
        matrices.insert(name, map);
    }

    // 解析 DivisionRules
    let dr_text = strip_comments(
        ndf_texts
            .get("DivisionRules.ndf")
            .ok_or("缺少 DivisionRules.ndf")?,
    );
    let rule_re = Regex::new(r"\bTDeckUniteRule\s*\(").expect("rule re");
    let trans_re = Regex::new(r"\$/GFX/Unit/(\w+)").expect("trans re");
    let mut rules: HashMap<String, Vec<ExtractedPack>> = HashMap::new();
    for (name, body) in parse_blocks(&dr_text, "TDeckDivisionRule", false)? {
        let mut packs = Vec::new();
        for m in rule_re.find_iter(&body) {
            let (blk, _) = balanced(&body, m.end() - 1)?;
            let uref = assignment(blk, "UnitDescriptor").ok_or("rule 缺 UnitDescriptor")?;
            let udesc = uref
                .trim()
                .strip_prefix("$/GFX/Unit/")
                .unwrap_or(uref.trim())
                .to_string();
            let avail_wo = assignment(blk, "AvailableWithoutTransport")
                .is_some_and(|v| v.trim().eq_ignore_ascii_case("true"));
            let ncards = assignment(blk, "MaxPackNumber")
                .and_then(|v| v.trim().parse::<i64>().ok())
                .unwrap_or(0);
            let nunits = assignment(blk, "NumberOfUnitInPack")
                .and_then(|v| v.trim().parse::<i64>().ok())
                .unwrap_or(0);
            let xp_mult = assignment(blk, "NumberOfUnitInPackXPMultiplier")
                .map(|v| parse_f64_list(&v))
                .unwrap_or_else(|| vec![1.0; 4]);
            let transports = assignment(blk, "AvailableTransportList")
                .map(|v| {
                    trans_re
                        .captures_iter(&v)
                        .map(|c| c[1].to_string())
                        .collect()
                })
                .unwrap_or_default();
            packs.push(ExtractedPack {
                unit_descriptor: udesc,
                available_without_transport: avail_wo,
                number_of_cards: ncards,
                number_of_units_in_pack: nunits,
                xp_mult,
                transports,
            });
        }
        rules.insert(name, packs);
    }

    // 编译 Division.txn 获取师 ID -> DivisionName hash
    let div_compiled = CompiledNdf::parse(div_txn)?;
    let ser_roots = div_compiled.ids_of_class("TDeckSerializerEntries");
    let ser_root = *ser_roots
        .first()
        .ok_or("Division.txn 缺 TDeckSerializerEntries")?;
    let mut div_id_to_oid: HashMap<u32, usize> = HashMap::new();
    if let Some(CndfVal::Map(entries)) = div_compiled.objects[ser_root].1.get("DivisionIds") {
        for (k, v) in entries {
            if let (
                CndfVal::Ref {
                    external: false,
                    target,
                    ..
                },
                CndfVal::U32(did),
            ) = (k, v)
            {
                div_id_to_oid.insert(*did, *target as usize);
            }
        }
    }

    let div_text = strip_comments(ndf_texts.get("Divisions.ndf").ok_or("缺少 Divisions.ndf")?);
    let div_blocks = parse_blocks(&div_text, "TDeckDivisionDescriptor", true)?;
    let mut divisions = Vec::with_capacity(div_ids.len());
    for (desc, &did) in &div_ids {
        let body = div_blocks
            .get(desc)
            .ok_or_else(|| format!("师文本缺失: {desc}"))?;
        let alliance = assignment(body, "DivisionCoalition").unwrap_or_default();
        let country = assignment(body, "CountryId")
            .map(|v| unquote(&v))
            .unwrap_or_default();
        let emblem_texture = assignment(body, "EmblemTexture")
            .map(|v| unquote(&v))
            .unwrap_or_default();
        let max_ap =
            assignment(body, "MaxActivationPoints").and_then(|v| v.trim().parse::<i64>().ok());
        let rule_name = assignment(body, "DivisionRule").unwrap_or_else(|| "nil".to_string());
        let matrix_name = assignment(body, "CostMatrix").unwrap_or_default();
        let packs = if rule_name == "nil" {
            Vec::new()
        } else {
            rules.get(&rule_name).cloned().unwrap_or_default()
        };
        let costs = matrices.get(&matrix_name).cloned().unwrap_or_default();
        let playable = !packs.is_empty();

        let (name, zh) = if let Some(&oid) = div_id_to_oid.get(&did) {
            if let Some(hash) = div_compiled.objects[oid]
                .1
                .get("DivisionName")
                .and_then(CndfVal::as_u64)
            {
                let en = us_dic.get(&hash).cloned().unwrap_or_default();
                let sc = sc_dic.get(&hash).cloned().unwrap_or_default();
                let disp = if has_cjk(&sc) { sc } else { en.clone() };
                (
                    if en.is_empty() {
                        format!("Division #{did}")
                    } else {
                        en
                    },
                    disp,
                )
            } else {
                (format!("Division #{did}"), String::new())
            }
        } else {
            (format!("Division #{did}"), String::new())
        };

        divisions.push(ExtractedDivision {
            id: did,
            descriptor: desc.clone(),
            cfg: cfg_from_descriptor(desc),
            name,
            zh,
            co: alliance_to_coal(&alliance),
            alliance,
            country,
            playable,
            max_ap,
            emblem_texture,
            costs,
            packs,
        });
    }
    divisions.sort_by_key(|d| d.id);

    let _unused: HashSet<&str> = HashSet::new();
    Ok(ExtractedGameData {
        units,
        divisions,
        unit_names_by_desc,
        unit_ids_by_desc: unit_ids,
    })
}
