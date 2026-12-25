//! WARNO 卡组编解码、卡组保安过滤与完整规则引擎（对齐 `guardcore.py` + `web/deck_engine.py`）。

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as B64;
use indexmap::IndexMap;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::Path;

use crate::models::BannedUnit;
use crate::{CoreError, CoreResult};

pub const CATEGORY_ORDER: &[&str] = &[
    "Logistic", "Infantry", "Art", "Tanks", "Recons", "DCA", "Helis", "Planes",
];

pub fn category_label(cat: &str) -> &'static str {
    match cat {
        "Logistic" => "后勤",
        "Infantry" => "步兵",
        "Art" => "火炮",
        "Tanks" => "坦克",
        "Recons" => "侦察",
        "DCA" => "防空",
        "Helis" => "直升机",
        "Planes" => "飞机",
        _ => "",
    }
}

pub fn vet_label(xp: u32) -> &'static str {
    match xp {
        0 => "新兵",
        1 => "受训",
        2 => "老兵",
        3 => "精英",
        _ => "未知",
    }
}

pub fn coalition_label(coal: Option<i64>) -> &'static str {
    match coal {
        Some(0) => "北约",
        Some(1) => "华约",
        _ => "未知",
    }
}

// ============================================================
//  位级卡组编解码（含 BUG-041 修复：v=0 编为 1-bit `00001 0`）
// ============================================================

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeckCard {
    pub xp: u32,
    pub uid: u32,
    pub tid: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedDeck {
    pub version: u32,
    pub modded: u32,
    pub division: u32,
    pub cards: Vec<DeckCard>,
    pub xp_w: u32,
    pub unit_w: u32,
    pub header_raw: String,
    pub tail: String,
}

struct BitReader<'a> {
    bits: &'a [u8],
    pos: usize,
}

impl<'a> BitReader<'a> {
    fn read(&mut self, n: usize) -> CoreResult<u32> {
        if self.pos + n > self.bits.len() {
            return Err(CoreError::Validation("卡组码数据不完整。".to_string()));
        }
        let mut val = 0u32;
        for &b in &self.bits[self.pos..self.pos + n] {
            val = (val << 1) | u32::from(b == b'1');
        }
        self.pos += n;
        Ok(val)
    }

    fn field(&mut self) -> CoreResult<u32> {
        let width = self.read(5)? as usize;
        self.read(width)
    }
}

fn bit_length(v: u32) -> usize {
    if v == 0 {
        0
    } else {
        (32 - v.leading_zeros()) as usize
    }
}

fn encode_field(v: u32, out: &mut String) {
    // BUG-041：v=0 必须编成 1-bit `00001 0`（保持游戏原生 Fh 头）
    let n = bit_length(v).max(1);
    out.push_str(&format!("{n:05b}"));
    out.push_str(&format!("{v:0width$b}", width = n));
}

pub fn parse_deck(code: &str) -> CoreResult<ParsedDeck> {
    let raw = B64
        .decode(code.trim())
        .map_err(|e| CoreError::Validation(format!("卡组码 Base64 无效: {e}")))?;
    let mut bits = String::with_capacity(raw.len() * 8);
    for b in raw {
        bits.push_str(&format!("{b:08b}"));
    }
    let mut reader = BitReader {
        bits: bits.as_bytes(),
        pos: 0,
    };

    let hstart = reader.pos;
    let version = reader.field()?;
    let modded = reader.field()?;
    let division = reader.field()?;
    let header_raw = bits[hstart..reader.pos].to_string();

    let ncards = reader.field()? as usize;
    let xp_w = reader.read(5)?;
    let unit_w = reader.read(5)?;
    if ncards > 0 && unit_w == 0 {
        return Err(CoreError::Validation(
            "卡组码的单位字段宽度无效。".to_string(),
        ));
    }

    let mut cards = Vec::with_capacity(ncards);
    for _ in 0..ncards {
        let xp = reader.read(xp_w as usize)?;
        let uid = reader.read(unit_w as usize)?;
        let tid = reader.read(unit_w as usize)?;
        cards.push(DeckCard { xp, uid, tid });
    }
    let tail = bits[reader.pos..].to_string();
    Ok(ParsedDeck {
        version,
        modded,
        division,
        cards,
        xp_w,
        unit_w,
        header_raw,
        tail,
    })
}

pub fn serialize_deck(deck: &ParsedDeck) -> String {
    let mut bits = String::new();
    if !deck.header_raw.is_empty() {
        bits.push_str(&deck.header_raw);
    } else {
        encode_field(deck.version, &mut bits);
        encode_field(deck.modded, &mut bits);
        encode_field(deck.division, &mut bits);
    }
    encode_field(deck.cards.len() as u32, &mut bits);
    bits.push_str(&format!("{:05b}{:05b}", deck.xp_w, deck.unit_w));
    for c in &deck.cards {
        if deck.xp_w > 0 {
            bits.push_str(&format!("{:0width$b}", c.xp, width = deck.xp_w as usize));
        }
        bits.push_str(&format!("{:0width$b}", c.uid, width = deck.unit_w as usize));
        bits.push_str(&format!("{:0width$b}", c.tid, width = deck.unit_w as usize));
    }
    if deck.tail.is_empty() {
        bits.push_str("000010");
    } else {
        bits.push_str(&deck.tail);
    }
    let rem = bits.len() % 8;
    if rem != 0 {
        for _ in 0..(8 - rem) {
            bits.push('0');
        }
    }
    let bytes: Vec<u8> = bits
        .as_bytes()
        .as_chunks::<8>()
        .0
        .iter()
        .map(|chunk| {
            chunk
                .iter()
                .fold(0u8, |acc, &b| (acc << 1) | u8::from(b == b'1'))
        })
        .collect();
    B64.encode(bytes)
}

// ============================================================
//  卡组保安过滤与判定
// ============================================================

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemovedCard {
    pub uid: u32,
    pub name: String,
    pub xp: u32,
    pub tid: u32,
    #[serde(rename = "transportName")]
    pub transport_name: Option<String>,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GuardFilterResult {
    pub ok: bool,
    pub error: Option<String>,
    pub original_code: String,
    pub version: u32,
    pub modded: u32,
    pub division: u32,
    pub original_count: usize,
    pub kept_count: usize,
    pub removed_count: usize,
    pub removed: Vec<RemovedCard>,
    pub unknown_units: Vec<u32>,
    pub emptied: bool,
    pub complex_tail: bool,
    pub new_code: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GuardDecision {
    SkipInvalid,
    Noop,
    SkipStrat,
    DegradeComplex,
    DegradeEmptied,
    Push,
}

impl GuardDecision {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::SkipInvalid => "skip_invalid",
            Self::Noop => "noop",
            Self::SkipStrat => "skip_strat",
            Self::DegradeComplex => "degrade_complex",
            Self::DegradeEmptied => "degrade_emptied",
            Self::Push => "push",
        }
    }
}

pub fn validate_banned(
    list: &[BannedUnit],
    unit_names: Option<&HashMap<u32, String>>,
) -> CoreResult<()> {
    if list.is_empty() {
        return Err(CoreError::Validation("黑名单为空".to_string()));
    }
    let mut ids = HashSet::new();
    for b in list {
        if !ids.insert(b.id) {
            return Err(CoreError::Validation(format!("黑名单重复 id: {}", b.id)));
        }
        if let Some(names) = unit_names {
            let uid = u32::try_from(b.id)
                .map_err(|_| CoreError::Validation(format!("黑名单 id 越界: {}", b.id)))?;
            match names.get(&uid) {
                None => {
                    return Err(CoreError::Validation(format!(
                        "黑名单 id 在 unit_names.json 中不存在: {}",
                        b.id
                    )));
                }
                Some(expected) if expected != &b.name => {
                    return Err(CoreError::Validation(format!(
                        "黑名单名字与 unit_names.json 不一致: id {}",
                        b.id
                    )));
                }
                Some(_) => {}
            }
        }
    }
    Ok(())
}

pub fn guard_filter(
    code: &str,
    banned_ids: &HashSet<u32>,
    unit_names: Option<&HashMap<u32, String>>,
) -> GuardFilterResult {
    let deck = match parse_deck(code) {
        Ok(d) => d,
        Err(e) => {
            return GuardFilterResult {
                ok: false,
                error: Some(e.to_string()),
                original_code: code.to_string(),
                version: 0,
                modded: 0,
                division: 0,
                original_count: 0,
                kept_count: 0,
                removed_count: 0,
                removed: Vec::new(),
                unknown_units: Vec::new(),
                emptied: false,
                complex_tail: false,
                new_code: None,
            };
        }
    };

    let name_of = |uid: u32| -> String {
        unit_names
            .and_then(|m| m.get(&uid))
            .cloned()
            .unwrap_or_else(|| format!("未知单位#{uid}"))
    };

    let mut removed = Vec::new();
    let mut kept = Vec::new();
    let mut unknown = HashSet::new();

    for c in &deck.cards {
        if let Some(names) = unit_names {
            if !names.contains_key(&c.uid) {
                unknown.insert(c.uid);
            }
            if c.tid != 0 && !names.contains_key(&c.tid) {
                unknown.insert(c.tid);
            }
        }
        let hit_main = banned_ids.contains(&c.uid);
        let hit_trans = banned_ids.contains(&c.tid);
        if hit_main || hit_trans {
            removed.push(RemovedCard {
                uid: c.uid,
                name: name_of(c.uid),
                xp: c.xp,
                tid: c.tid,
                transport_name: (c.tid != 0).then(|| name_of(c.tid)),
                reason: if hit_main {
                    "主单位被禁"
                } else {
                    "捆绑载具被禁"
                }
                .to_string(),
            });
        } else {
            kept.push(c.clone());
        }
    }

    let mut unknown_units: Vec<u32> = unknown.into_iter().collect();
    unknown_units.sort_unstable();
    let tail_data = deck.tail.trim_end_matches('0');
    let complex_tail = !matches!(tail_data, "" | "00001");
    let emptied = kept.is_empty();
    let new_code = if emptied {
        None
    } else {
        let mut nd = deck.clone();
        nd.cards = kept.clone();
        Some(serialize_deck(&nd))
    };

    GuardFilterResult {
        ok: true,
        error: None,
        original_code: code.to_string(),
        version: deck.version,
        modded: deck.modded,
        division: deck.division,
        original_count: deck.cards.len(),
        kept_count: kept.len(),
        removed_count: removed.len(),
        removed,
        unknown_units,
        emptied,
        complex_tail,
        new_code,
    }
}

pub fn guard_decision(
    result: &GuardFilterResult,
    div_meta: &HashMap<u32, DivisionMeta>,
) -> GuardDecision {
    if !result.ok {
        return GuardDecision::SkipInvalid;
    }
    if result.removed_count == 0 {
        return GuardDecision::Noop;
    }
    let playable = div_meta.get(&result.division).is_some_and(|m| m.playable);
    if !playable {
        return GuardDecision::SkipStrat;
    }
    if result.complex_tail {
        return GuardDecision::DegradeComplex;
    }
    if result.emptied {
        return GuardDecision::DegradeEmptied;
    }
    GuardDecision::Push
}

// ============================================================
//  DeckEngine（完整规则引擎，加载 meta/*.json）
// ============================================================

/// 按 WARNO 原生公式（对齐 Python 银行家舍入）计算某老练度单卡数量。
pub fn calc_vet_qty(base_n: Option<f64>, mult: &[f64], xp: usize) -> i64 {
    let Some(base) = base_n else { return 0 };
    let Some(&m) = mult.get(xp) else { return 0 };
    if m <= 0.0 {
        return 0;
    }
    (base * m).round_ties_even() as i64
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct DivisionMeta {
    pub coal: Option<i64>,
    #[serde(default)]
    pub playable: bool,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct UnitPrice {
    pub price: Option<i64>,
    #[serde(default)]
    pub cat: String,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct PackRule {
    pub n: Option<f64>,
    #[serde(default)]
    pub mult: Vec<f64>,
    pub max_cards: Option<i64>,
    pub transports: Option<Vec<u32>>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct DivisionPack {
    pub name: Option<String>,
    pub zh: Option<String>,
    pub country: Option<String>,
    pub max: Option<i64>,
    #[serde(default)]
    pub costs: IndexMap<String, Vec<i64>>,
    #[serde(default)]
    pub packs: IndexMap<String, PackRule>,
}

#[derive(Debug, Clone, Serialize)]
pub struct CategoryRule {
    pub key: String,
    pub label: &'static str,
    pub slot_costs: Vec<i64>,
    pub max_slots: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct DivisionUnit {
    pub uid: u32,
    pub descriptor: String,
    pub name: String,
    pub cat: String,
    pub cat_label: &'static str,
    pub price: Option<i64>,
    pub base_n: Option<f64>,
    pub mult: Vec<f64>,
    pub vet_counts: [i64; 4],
    pub max_cards: Option<i64>,
    pub transports: Option<Vec<u32>>,
}

#[derive(Debug, Clone, Serialize)]
pub struct DivisionCatalog {
    pub id: u32,
    pub name: String,
    pub zh: String,
    pub country: String,
    pub coal: Option<i64>,
    pub coal_label: &'static str,
    pub playable: bool,
    pub max_ap: i64,
    pub categories: Vec<CategoryRule>,
    pub units: Vec<DivisionUnit>,
}

#[derive(Debug, Clone, Serialize)]
pub struct DecodedCard {
    pub index: usize,
    pub uid: u32,
    pub descriptor: String,
    pub name: String,
    pub cat: String,
    pub cat_label: &'static str,
    pub price: Option<i64>,
    pub xp: u32,
    pub xp_label: &'static str,
    pub qty: Option<i64>,
    pub slot_cost: i64,
    pub tid: u32,
    pub tname: String,
    pub tprice: Option<i64>,
    pub hit: bool,
    pub hit_reason: &'static str,
}

#[derive(Debug, Clone, Serialize)]
pub struct DecodedDeck {
    pub ok: bool,
    pub code: String,
    pub version: u32,
    pub modded: u32,
    pub division: u32,
    pub div_name: String,
    pub div_zh: String,
    pub country: String,
    pub coal: Option<i64>,
    pub coal_label: &'static str,
    pub playable: bool,
    pub complex_tail: bool,
    pub ap_used: i64,
    pub ap_max: i64,
    pub cat_slots: IndexMap<String, usize>,
    pub cat_ap: IndexMap<String, i64>,
    pub hits: usize,
    pub cards: Vec<DecodedCard>,
}

#[derive(Debug, Clone, Serialize)]
pub struct EncodeResult {
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub deck_code: Option<String>,
    pub division: u32,
    pub ap_used: i64,
    pub ap_max: i64,
    pub cat_slots: IndexMap<String, usize>,
    pub cat_ap: IndexMap<String, i64>,
    pub card_count: usize,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub errors: Vec<String>,
}

fn load_json_or_default<T: for<'de> Deserialize<'de> + Default>(path: &Path) -> T {
    fs::read_to_string(path)
        .ok()
        .and_then(|s| serde_json::from_str::<T>(&s).ok())
        .unwrap_or_default()
}

fn parse_u32_map<T: for<'de> Deserialize<'de>>(path: &Path) -> HashMap<u32, T> {
    let raw: HashMap<String, T> = load_json_or_default(path);
    raw.into_iter()
        .filter_map(|(k, v)| k.parse::<u32>().ok().map(|id| (id, v)))
        .collect()
}

#[derive(Debug, Clone, Default)]
pub struct DeckEngine {
    pub div_packs: HashMap<u32, DivisionPack>,
    pub div_meta: HashMap<u32, DivisionMeta>,
    pub unit_names: HashMap<u32, String>,
    pub unit_prices: HashMap<u32, UnitPrice>,
    pub unit_desc: HashMap<u32, String>,
    pub desc_to_uids: HashMap<String, Vec<u32>>,
}

impl DeckEngine {
    pub fn load_from_dir(meta_dir: &Path) -> Self {
        let div_packs: HashMap<u32, DivisionPack> = parse_u32_map(&meta_dir.join("div_packs.json"));
        let div_meta: HashMap<u32, DivisionMeta> =
            parse_u32_map(&meta_dir.join("divisions_meta.json"));
        let unit_names: HashMap<u32, String> = parse_u32_map(&meta_dir.join("unit_names.json"));
        let unit_prices: HashMap<u32, UnitPrice> =
            parse_u32_map(&meta_dir.join("unit_prices.json"));
        let unit_desc: HashMap<u32, String> = parse_u32_map(&meta_dir.join("unit_desc.json"));

        let mut desc_to_uids: HashMap<String, Vec<u32>> = HashMap::new();
        for (&uid, desc) in &unit_desc {
            desc_to_uids.entry(desc.clone()).or_default().push(uid);
        }
        for list in desc_to_uids.values_mut() {
            list.sort_unstable();
        }
        Self {
            div_packs,
            div_meta,
            unit_names,
            unit_prices,
            unit_desc,
            desc_to_uids,
        }
    }

    /// 返回某个师的完整规则与全部可选单位（含 8 大类格子 AP 与 4 级老练数量，对齐 Python `get_division_catalog`）。
    pub fn division_catalog(&self, div_id: u32) -> Option<DivisionCatalog> {
        let dp = self.div_packs.get(&div_id)?;
        let dm = self.div_meta.get(&div_id);

        let categories: Vec<CategoryRule> = CATEGORY_ORDER
            .iter()
            .map(|&cat| {
                let arr = dp.costs.get(cat).cloned().unwrap_or_default();
                let max_slots = arr.len();
                CategoryRule {
                    key: cat.to_string(),
                    label: category_label(cat),
                    slot_costs: arr,
                    max_slots,
                }
            })
            .collect();

        let mut units: Vec<DivisionUnit> = Vec::new();
        for (desc, pk) in &dp.packs {
            let Some(uids) = self.desc_to_uids.get(desc) else {
                continue;
            };
            let mult = if pk.mult.is_empty() {
                vec![1.0, 1.0, 1.0, 1.0]
            } else {
                pk.mult.clone()
            };
            let vet_counts = [
                calc_vet_qty(pk.n, &mult, 0),
                calc_vet_qty(pk.n, &mult, 1),
                calc_vet_qty(pk.n, &mult, 2),
                calc_vet_qty(pk.n, &mult, 3),
            ];
            for &uid in uids {
                let up = self.unit_prices.get(&uid);
                let cat = up.map(|u| u.cat.clone()).unwrap_or_default();
                let name = self
                    .unit_names
                    .get(&uid)
                    .cloned()
                    .unwrap_or_else(|| desc.clone());
                units.push(DivisionUnit {
                    uid,
                    descriptor: desc.clone(),
                    name,
                    cat_label: category_label(&cat),
                    cat,
                    price: up.and_then(|u| u.price),
                    base_n: pk.n,
                    mult: mult.clone(),
                    vet_counts,
                    max_cards: pk.max_cards,
                    transports: pk.transports.clone(),
                });
            }
        }

        units.sort_by(|a, b| {
            let cat_idx = |c: &str| CATEGORY_ORDER.iter().position(|&x| x == c).unwrap_or(99);
            cat_idx(&a.cat)
                .cmp(&cat_idx(&b.cat))
                .then_with(|| a.price.unwrap_or(9999).cmp(&b.price.unwrap_or(9999)))
                .then_with(|| a.name.cmp(&b.name))
        });

        let coal = dm.and_then(|m| m.coal);
        let name = dp
            .name
            .clone()
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| format!("Division #{div_id}"));
        let zh = dp
            .zh
            .clone()
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| name.clone());

        Some(DivisionCatalog {
            id: div_id,
            name,
            zh,
            country: dp.country.clone().unwrap_or_default(),
            coal,
            coal_label: coalition_label(coal),
            playable: dm.is_some_and(|m| m.playable),
            max_ap: dp.max.unwrap_or(50),
            categories,
            units,
        })
    }

    pub fn decode_deck(&self, code: &str, banned_ids: &HashSet<u32>) -> CoreResult<DecodedDeck> {
        let parsed = parse_deck(code)?;
        let did = parsed.division;
        let dp = self.div_packs.get(&did);
        let dm = self.div_meta.get(&did);
        let max_ap = dp.and_then(|d| d.max).unwrap_or(50);

        let mut cat_slots: IndexMap<String, usize> =
            CATEGORY_ORDER.iter().map(|&c| (c.to_string(), 0)).collect();
        let mut cat_ap: IndexMap<String, i64> =
            CATEGORY_ORDER.iter().map(|&c| (c.to_string(), 0)).collect();
        let mut cards_out = Vec::with_capacity(parsed.cards.len());
        let mut hits = 0usize;

        for (idx, c) in parsed.cards.iter().enumerate() {
            let desc = self.unit_desc.get(&c.uid).map(String::as_str).unwrap_or("");
            let up = self.unit_prices.get(&c.uid);
            let cat = up.map(|u| u.cat.as_str()).unwrap_or("");
            let pk = dp.and_then(|d| d.packs.get(desc));
            let qty = pk.map(|p| calc_vet_qty(p.n, &p.mult, c.xp as usize));

            let mut slot_cost = 0i64;
            if let Some(slot_ref) = cat_slots.get_mut(cat) {
                let slot_idx = *slot_ref;
                *slot_ref += 1;
                if let Some(cost_arr) = dp.and_then(|d| d.costs.get(cat))
                    && let Some(&cost) = cost_arr.get(slot_idx)
                {
                    slot_cost = cost;
                    *cat_ap.entry(cat.to_string()).or_insert(0) += cost;
                }
            }

            let t_up = (c.tid != 0).then(|| self.unit_prices.get(&c.tid)).flatten();
            let hit_main = banned_ids.contains(&c.uid);
            let hit_trans = c.tid != 0 && banned_ids.contains(&c.tid);
            if hit_main || hit_trans {
                hits += 1;
            }
            cards_out.push(DecodedCard {
                index: idx,
                uid: c.uid,
                descriptor: desc.to_string(),
                name: self
                    .unit_names
                    .get(&c.uid)
                    .cloned()
                    .unwrap_or_else(|| format!("未知单位#{}", c.uid)),
                cat: cat.to_string(),
                cat_label: category_label(cat),
                price: up.and_then(|u| u.price),
                xp: c.xp,
                xp_label: vet_label(c.xp),
                qty,
                slot_cost,
                tid: c.tid,
                tname: if c.tid != 0 {
                    self.unit_names.get(&c.tid).cloned().unwrap_or_default()
                } else {
                    String::new()
                },
                tprice: t_up.and_then(|u| u.price),
                hit: hit_main || hit_trans,
                hit_reason: if hit_main {
                    "主单位被禁"
                } else if hit_trans {
                    "捆绑载具被禁"
                } else {
                    ""
                },
            });
        }

        let tail_data = parsed.tail.trim_end_matches('0');
        let coal = dm.and_then(|m| m.coal);
        let div_name = dp
            .and_then(|d| d.name.clone())
            .unwrap_or_else(|| format!("Division #{did}"));
        let div_zh = dp
            .and_then(|d| d.zh.clone())
            .unwrap_or_else(|| div_name.clone());

        Ok(DecodedDeck {
            ok: true,
            code: code.trim().to_string(),
            version: parsed.version,
            modded: parsed.modded,
            division: did,
            div_name,
            div_zh,
            country: dp.and_then(|d| d.country.clone()).unwrap_or_default(),
            coal,
            coal_label: coalition_label(coal),
            playable: dm.is_some_and(|m| m.playable) && parsed.modded == 0,
            complex_tail: !matches!(tail_data, "" | "00001"),
            ap_used: cat_ap.values().sum(),
            ap_max: max_ap,
            cat_slots,
            cat_ap,
            hits,
            cards: cards_out,
        })
    }

    pub fn validate_and_encode(
        &self,
        division: u32,
        cards: &[DeckCard],
        version: u32,
        modded: u32,
        tail: &str,
    ) -> EncodeResult {
        let mut errors = Vec::new();
        let mut cat_slots: IndexMap<String, usize> =
            CATEGORY_ORDER.iter().map(|&c| (c.to_string(), 0)).collect();
        let mut cat_ap: IndexMap<String, i64> =
            CATEGORY_ORDER.iter().map(|&c| (c.to_string(), 0)).collect();

        if modded != 0 {
            return EncodeResult {
                ok: false,
                deck_code: None,
                division,
                ap_used: 0,
                ap_max: 50,
                cat_slots,
                cat_ap,
                card_count: 0,
                errors: vec!["不支持编辑或推送 Mod 师卡组".to_string()],
            };
        }
        if cards.is_empty() {
            return EncodeResult {
                ok: false,
                deck_code: None,
                division,
                ap_used: 0,
                ap_max: 50,
                cat_slots,
                cat_ap,
                card_count: 0,
                errors: vec!["卡组不能为空，至少保留 1 张单位卡".to_string()],
            };
        }

        let (Some(dm), Some(dp)) = (self.div_meta.get(&division), self.div_packs.get(&division))
        else {
            return EncodeResult {
                ok: false,
                deck_code: None,
                division,
                ap_used: 0,
                ap_max: 50,
                cat_slots,
                cat_ap,
                card_count: 0,
                errors: vec![format!("该师不是官方可玩师或缺少规则数据: #{division}")],
            };
        };
        if !dm.playable {
            return EncodeResult {
                ok: false,
                deck_code: None,
                division,
                ap_used: 0,
                ap_max: dp.max.unwrap_or(50),
                cat_slots,
                cat_ap,
                card_count: 0,
                errors: vec![format!("该师不是官方可玩师或缺少规则数据: #{division}")],
            };
        }

        let max_ap = dp.max.unwrap_or(50);
        let mut per_desc_count: HashMap<&str, i64> = HashMap::new();
        let mut max_id = 0u32;

        for (i, c) in cards.iter().enumerate() {
            let Some(desc) = self.unit_desc.get(&c.uid) else {
                errors.push(format!("第 {} 张卡存在未知单位 ID: {}", i + 1, c.uid));
                continue;
            };
            if c.xp > 3 {
                errors.push(format!(
                    "第 {} 张卡老练度越界（仅支持 0-3）: {}",
                    i + 1,
                    c.xp
                ));
                continue;
            }
            if c.tid != 0 && !self.unit_names.contains_key(&c.tid) {
                errors.push(format!("第 {} 张卡载具 ID 无效: {}", i + 1, c.tid));
                continue;
            }
            let Some(pk) = dp.packs.get(desc) else {
                let uname = self.unit_names.get(&c.uid).unwrap_or(desc);
                errors.push(format!("单位「{uname}」(#{}) 不属于该师的可选卡池", c.uid));
                continue;
            };
            let qty = calc_vet_qty(pk.n, &pk.mult, c.xp as usize);
            if qty <= 0 {
                let uname = self.unit_names.get(&c.uid).unwrap_or(desc);
                errors.push(format!(
                    "单位「{uname}」不支持老练度「{}」",
                    vet_label(c.xp)
                ));
                continue;
            }
            let cnt = per_desc_count.entry(desc.as_str()).or_insert(0);
            *cnt += 1;
            if let Some(max_cards) = pk.max_cards
                && max_cards > 0
                && *cnt > max_cards
            {
                let uname = self.unit_names.get(&c.uid).unwrap_or(desc);
                errors.push(format!(
                    "单位「{uname}」超出该师最多可带卡数（{cnt}/{max_cards}）"
                ));
                continue;
            }
            if let Some(allowed) = &pk.transports
                && !allowed.contains(&c.tid)
            {
                let uname = self.unit_names.get(&c.uid).unwrap_or(desc);
                errors.push(format!("单位「{uname}」不能搭配载具 #{}", c.tid));
                continue;
            }
            let cat = self
                .unit_prices
                .get(&c.uid)
                .map(|u| u.cat.as_str())
                .unwrap_or("");
            if let Some(slot_ref) = cat_slots.get_mut(cat) {
                let arr = dp.costs.get(cat).map(Vec::as_slice).unwrap_or(&[]);
                let slot_idx = *slot_ref;
                if slot_idx >= arr.len() {
                    errors.push(format!(
                        "分类「{}」超出该师格子上限（最多 {} 格）",
                        category_label(cat),
                        arr.len()
                    ));
                    continue;
                }
                *slot_ref += 1;
                *cat_ap.entry(cat.to_string()).or_insert(0) += arr[slot_idx];
            }
            max_id = max_id.max(c.uid).max(c.tid);
        }

        let ap_used: i64 = cat_ap.values().sum();
        if ap_used > max_ap {
            errors.push(format!("激活点超限：{ap_used} / {max_ap} AP"));
        }
        if !errors.is_empty() {
            return EncodeResult {
                ok: false,
                deck_code: None,
                division,
                ap_used,
                ap_max: max_ap,
                cat_slots,
                cat_ap,
                card_count: 0,
                errors,
            };
        }

        let unit_w = bit_length(max_id).max(11) as u32;
        let deck_code = serialize_deck(&ParsedDeck {
            version,
            modded: 0,
            division,
            cards: cards.to_vec(),
            xp_w: 2,
            unit_w,
            header_raw: String::new(),
            tail: tail.to_string(),
        });
        EncodeResult {
            ok: true,
            deck_code: Some(deck_code),
            division,
            ap_used,
            ap_max: max_ap,
            cat_slots,
            cat_ap,
            card_count: cards.len(),
            errors: Vec::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    // BUG-041 + Python 黄金基准样本
    const REAL_FH_DECK: &str = "FhJ0xpRNYlwABiXAAB5yAAHnIABgNwKaAy9aoDL1pgSPRh5jApIDAAAgMAAKB4AAoHgABekgAF6oAAXqoACjVPWmA7AuHqAAAgVvRF6+AAYQgABkkAACB8AAIHwABgRwKWBE86YDz0sehPTWEUAAYDjzqedgAF22AAYRIABeigAGBE86I/L0QIA=";
    const EXPECTED_FILTERED: &str = "FhJ0xoxNHnIAAecgAGA3ApoDL1qgMvWmBI9GHmMCkgMAACAwAAoHgACgeAAF6SAAXqgABeqgAKNU9aYDsC4eoAACBW9EXr4ABhCAAGSQAAIHwAAgfAAGBHApYETzpgPPSx6E9NYRQABgOPOp52AAXbYABhEgAF6KAAYETzoj8vRAgA==";

    fn meta_dir() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../meta")
    }

    #[test]
    fn real_fh_deck_matches_python_golden_exactly() {
        let parsed = parse_deck(REAL_FH_DECK).unwrap();
        assert_eq!(parsed.division, 422);
        assert_eq!(parsed.cards.len(), 37);
        assert_eq!(parsed.xp_w, 2);
        assert_eq!(parsed.unit_w, 13);
        assert_eq!(
            parsed.cards[0],
            DeckCard {
                xp: 1,
                uid: 4398,
                tid: 0
            }
        );
        assert_eq!(parsed.tail, "000010000000");
        assert_eq!(serialize_deck(&parsed), REAL_FH_DECK);

        let eng = DeckEngine::load_from_dir(&meta_dir());
        let dec = eng.decode_deck(REAL_FH_DECK, &HashSet::new()).unwrap();
        assert_eq!(dec.ap_used, 50);
        assert_eq!(dec.ap_max, 50);
        assert_eq!(dec.div_name, "3ª DIVISÃO DE EXÉRCITO");
        assert!(dec.playable);

        let mut banned = HashSet::new();
        banned.insert(4398);
        let gf = guard_filter(REAL_FH_DECK, &banned, Some(&eng.unit_names));
        assert_eq!(gf.removed_count, 2);
        assert_eq!(gf.kept_count, 35);
        assert_eq!(guard_decision(&gf, &eng.div_meta), GuardDecision::Push);
        assert_eq!(gf.new_code.as_deref(), Some(EXPECTED_FILTERED));

        // 重编码后仍保留原生 Fh 头
        let re = eng.validate_and_encode(parsed.division, &parsed.cards, 3, 0, "000010");
        assert!(re.ok, "{:?}", re.errors);
        assert!(re.deck_code.unwrap().starts_with("Fh"));

        // 师团完整目录契约验证（含 8 大类格子与可选单位老练数量）
        let cat = eng.division_catalog(422).expect("div 422 catalog");
        assert_eq!(cat.id, 422);
        assert_eq!(cat.max_ap, 50);
        assert_eq!(cat.categories.len(), 8);
        assert!(!cat.units.is_empty());
        assert!(
            cat.units
                .iter()
                .any(|u| u.uid == 4398 && u.vet_counts.iter().any(|&v| v > 0))
        );
    }
}
