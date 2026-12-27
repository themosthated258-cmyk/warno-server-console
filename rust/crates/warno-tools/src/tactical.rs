//! 战术数值导出器（对齐 `tools/export_tactical_data.py` 全部 6 份数据集 + `diff_summary.json` + `manifest.json`）。

use chrono::Utc;
use indexmap::IndexMap;
use regex::Regex;
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::f64::consts::PI;
use std::fs;
use std::path::{Path, PathBuf};

use crate::ndf::balanced;
use crate::sources::{read_ndfs_from_zip, sha256_file_hex};
use crate::tgv::write_bytes_atomic;

pub const GRU_PER_M: f64 = 1.0;

const TACTICAL_NDF_FILES: &[&str] = &[
    "TacticalUnits.ndf",
    "WeaponDescriptor.ndf",
    "Ammunition.ndf",
    "FireDescriptor.ndf",
    "DamageResistance.ndf",
    "Terrains.ndf",
    "TerrainSpeedFactors.ndf",
    "GDConstants.ndf",
    "DamageModules.ndf",
    "DamageLevels.ndf",
    "Deroute.ndf",
    "ExperienceLevels.ndf",
    "EffetsSurUnite.ndf",
    "CapaciteList.ndf",
    "DivisionRules.ndf",
];

#[derive(Debug, Clone)]
pub struct ExportArgs {
    pub zip_path: PathBuf,
    pub game_dir: PathBuf,
    pub out_dir: PathBuf,
    pub shared_dir: PathBuf,
    pub revision: Option<u32>,
}

fn round_n(v: f64, digits: u32) -> f64 {
    let f = 10f64.powi(digits as i32);
    (v * f).round_ties_even() / f
}

fn arme_cn(fam: &str) -> &str {
    match fam {
        "flamme" => "燃烧",
        "thermobarique" => "温压",
        "howz" => "高爆榴弹",
        "howz_bombe" => "航弹高爆",
        "he" => "高爆",
        "he_autocanon" => "机炮高爆",
        "he_cluster" => "集束高爆",
        "superhe" => "超压高爆",
        "clu_sol_ap" => "子母穿甲",
        "roquette_ap" => "火箭穿甲",
        "fmballe" => "子弹药",
        "balle" => "枪弹",
        "balledca" => "防空枪弹",
        "he_dca" => "防空高爆",
        "cac" => "近战",
        "mine" => "地雷",
        "" => "-",
        other => other,
    }
}

fn num_re(block: &str, key: &str) -> Option<f64> {
    let pat = format!(r"\b{key}\s*=\s*([-+]?[0-9]*\.?[0-9]+)");
    let re = Regex::new(&pat).ok()?;
    re.captures(block)?.get(1)?.as_str().parse::<f64>().ok()
}

fn num_default(block: &str, key: &str, d: f64) -> f64 {
    num_re(block, key).unwrap_or(d)
}

fn text_val(block: &str, key: &str) -> Option<String> {
    let pat = format!(r"\b{key}\s*=\s*'([^']*)'");
    let re = Regex::new(&pat).ok()?;
    Some(re.captures(block)?.get(1)?.as_str().to_string())
}

fn res_code(family: &str, index: u32) -> Option<String> {
    match (family, index) {
        ("ResistanceFamily_vehicule", 1) => Some("v1".to_string()),
        ("ResistanceFamily_vehicule", 2) => Some("v2".to_string()),
        ("ResistanceFamily_infanterie", 1) => Some("i1".to_string()),
        ("ResistanceFamily_helico", 1..=3) => Some(format!("h{index}")),
        ("ResistanceFamily_blindage", 1..=21) => Some(format!("b{index}")),
        _ => None,
    }
}

fn parse_res_re(blk: &str, re: &Regex) -> Option<String> {
    let caps = re.captures(blk)?;
    let index = caps[2].parse::<u32>().ok()?;
    res_code(&caps[1], index)
}

#[allow(dead_code)]
fn parse_res_opt(blk: &str, field: &str) -> Option<String> {
    let pat =
        format!(r"{field}\s*=\s*TResistanceTypeRTTI\s*\(\s*Family\s*=\s*(\w+)\s+Index\s*=\s*(\d+)");
    let re = Regex::new(&pat).ok()?;
    parse_res_re(blk, &re)
}

fn line_num_with(re: &Regex, blk: &str) -> Option<f64> {
    re.captures(blk)?.get(1)?.as_str().parse::<f64>().ok()
}

#[allow(dead_code)]
fn line_num_re(blk: &str, field: &str) -> Option<f64> {
    let pat = format!(r"(?m)^\s*{field}\s*=\s*([-\d.]+)");
    let re = Regex::new(&pat).ok()?;
    line_num_with(&re, blk)
}

fn parse_max_stun_map(dm_txt: &str) -> HashMap<String, i64> {
    let re = Regex::new(r"(?m)^(\w+_MaxStunDamages)\s+is\s+(\d+)").expect("max stun re");
    let mut out = HashMap::new();
    for caps in re.captures_iter(dm_txt) {
        if let Ok(v) = caps[2].parse::<i64>() {
            out.insert(caps[1].to_string(), v);
        }
    }
    out
}

fn parse_stun_pack_val(dl_txt: &str) -> HashMap<String, f64> {
    let exp_re = Regex::new(
        r"(?m)^(?:export\s+)?(DamageLevelsPackDescriptor_\w+)\s+is\s+TDamageLevelsPackDescriptor\s*\(",
    )
    .expect("stun pack re");
    let val_re = Regex::new(r"Value\s*=\s*([\d.]+)").expect("stun val re");
    let mut out = HashMap::new();
    for caps in exp_re.captures_iter(dl_txt) {
        let open_pos = caps.get(0).expect("0").end() - 1;
        let Ok((body, _)) = balanced(dl_txt, open_pos) else {
            continue;
        };
        for vc in val_re.captures_iter(body) {
            if let Ok(v) = vc[1].parse::<f64>()
                && v > 0.0
            {
                out.insert(caps[1].to_string(), v);
                break;
            }
        }
    }
    out
}

fn compute_stun_thr(
    max_stun_ref: Option<&str>,
    stun_pack_ref: Option<&str>,
    max_stun_map: &HashMap<String, i64>,
    stun_pack_val: &HashMap<String, f64>,
) -> i64 {
    let max_stun = max_stun_ref
        .and_then(|k| max_stun_map.get(k).copied())
        .unwrap_or(300);
    let stun_val = stun_pack_ref
        .and_then(|k| stun_pack_val.get(k).copied())
        .unwrap_or(0.99);
    if stun_val >= 0.99 {
        max_stun
    } else {
        (max_stun as f64 * stun_val + 0.5).floor() as i64
    }
}

fn is_bomb_ammo(ammo_name: &str, dmg_type: &str) -> bool {
    if dmg_type == "MinMax_Bombe" {
        return true;
    }
    let low = ammo_name.to_ascii_lowercase();
    ["bomb", "kmgu", "mw1", "gbu", "kab", "bgl", "walleye"]
        .iter()
        .any(|k| low.contains(k))
}

fn parse_ammo_blocks(text: &str) -> HashMap<String, AmmoInfo> {
    let exp_re = Regex::new(r"(?m)^(?:export\s+)?(Ammo_\w+)\s+is\s+").expect("ammo exp");
    let dmg_fam_re = Regex::new(r"Family\s*=\s*DamageFamily_(\w+)").expect("dmg fam");
    let dmg_idx_re = Regex::new(r"Index\s*=\s*(\d+)").expect("dmg idx");
    let fire_re =
        Regex::new(r"FireDescriptor\s*=\s*\$/GFX/Weapon/(Descriptor_Fire_\w+)").expect("fire re");
    let dmg_type_re = Regex::new(r"MinMaxCategory\s*=\s*(MinMax_\w+)").expect("minmax cat re");
    let minmax_re = Regex::new(r"MinMax_(\w+)").expect("minmax re");
    let hit_re = Regex::new(r"EBaseHitValueModifier/Idling,\s*([-\d.]+)").expect("hit re");
    let indirect_re = Regex::new(r"TirIndirect\s*=\s*True").expect("indirect re");
    let no_deploy_re = Regex::new(r"HasDeploymentTime\s*=\s*False").expect("nodeploy re");
    let force_top_re = Regex::new(r"ForceHitTopArmor\s*=\s*True").expect("ftop re");

    let mut out = HashMap::new();
    for caps in exp_re.captures_iter(text) {
        let name = caps[1].to_string();
        let after = caps.get(0).expect("0").end();
        let Some(open_off) = text[after..].find('(') else {
            continue;
        };
        let open_pos = after + open_off;
        if open_pos - after > 80 {
            continue;
        }
        let Ok((body, _)) = balanced(text, open_pos) else {
            continue;
        };
        let family = dmg_fam_re
            .captures(body)
            .map(|c| c[1].to_string())
            .unwrap_or_default();
        let index = dmg_idx_re
            .captures(body)
            .and_then(|c| c[1].parse::<i64>().ok())
            .unwrap_or(1);
        let arme = if family.is_empty() {
            None
        } else {
            Some(format!("DamageFamily_{family}#{index}"))
        };
        let dmg_type = dmg_type_re
            .captures(body)
            .map(|c| c[1].to_string())
            .or_else(|| {
                minmax_re
                    .captures(body)
                    .map(|c| format!("MinMax_{}", &c[1]))
            })
            .unwrap_or_default();
        let fire = fire_re.captures(body).map(|c| c[1].to_string());
        let hit_mod = hit_re
            .captures(body)
            .and_then(|c| c[1].parse::<f64>().ok())
            .map(|v| v / 100.0)
            .unwrap_or(0.0);

        out.insert(
            name,
            AmmoInfo {
                family,
                arme,
                dmg_type,
                indirect: indirect_re.is_match(body),
                has_deploy: !no_deploy_re.is_match(body),
                force_top: force_top_re.is_match(body),
                aim_s: num_re(body, "AimingTime"),
                corr_mult: num_re(body, "ShotWithoutCorrectionDispersionMultiplier")
                    .or_else(|| num_re(body, "CorrectedShotDispersionMultiplier")),
                shots: num_default(body, "ShotsCountPerSalvo", 1.0).round_ties_even() as i64,
                dt: num_default(body, "TimeBetweenTwoShots", 0.0),
                salvo_gap_s: num_re(body, "TimeBetweenTwoSalvos"),
                proj_speed: num_re(body, "ProjectileSpeedGRU"),
                rng_m: num_re(body, "MaximumRangeGRU").or_else(|| num_re(body, "MaximumRange")),
                rng_min_m: num_re(body, "MinimumRangeGRU").or_else(|| num_re(body, "MinimumRange")),
                r_phys_m: num_re(body, "RadiusSplashPhysicalDamagesGRU")
                    .or_else(|| num_re(body, "RadiusSplashPhysicalDamages")),
                dmg: num_re(body, "PhysicalDamages"),
                r_supp_m: num_re(body, "RadiusSplashSuppressDamagesGRU")
                    .or_else(|| num_re(body, "RadiusSplashSuppressDamages")),
                supp: num_re(body, "SuppressDamages"),
                disp_min_m: num_re(body, "DispersionAtMinRangeGRU")
                    .or_else(|| num_re(body, "DispersionAtMinRange")),
                disp_max_m: num_re(body, "DispersionAtMaxRangeGRU")
                    .or_else(|| num_re(body, "DispersionAtMaxRange")),
                fire,
                fire_prob: num_re(body, "FireTriggeringProbability"),
                hit_mod,
            },
        );
    }
    out
}

#[derive(Debug, Clone)]
struct AmmoInfo {
    family: String,
    arme: Option<String>,
    dmg_type: String,
    indirect: bool,
    has_deploy: bool,
    force_top: bool,
    aim_s: Option<f64>,
    corr_mult: Option<f64>,
    shots: i64,
    dt: f64,
    salvo_gap_s: Option<f64>,
    proj_speed: Option<f64>,
    rng_m: Option<f64>,
    rng_min_m: Option<f64>,
    r_phys_m: Option<f64>,
    dmg: Option<f64>,
    r_supp_m: Option<f64>,
    supp: Option<f64>,
    disp_min_m: Option<f64>,
    disp_max_m: Option<f64>,
    fire: Option<String>,
    fire_prob: Option<f64>,
    hit_mod: f64,
}

#[derive(Debug, Clone)]
struct MountedEntry {
    ammo: String,
    count: i64,
    box_idx: usize,
}

#[derive(Debug, Clone)]
struct WeaponInfo {
    salves: Vec<i64>,
    mounted: Vec<MountedEntry>,
}

fn parse_weapons(text: &str) -> HashMap<String, WeaponInfo> {
    let exp_re = Regex::new(r"(?m)^(?:export\s+)?(WeaponDescriptor_\w+)\s+is\s+").expect("wep re");
    let salves_re = Regex::new(r"Salves\s*=\s*\[([^\]]*)\]").expect("salves re");
    let mounted_re = Regex::new(r"TMountedWeaponDescriptor\s*\(").expect("mounted re");
    let ammo_re = Regex::new(r"Ammunition\s*=\s*\$/GFX/Weapon/(Ammo_\w+)").expect("ammo re");
    let cnt_re = Regex::new(r"NbWeapons\s*=\s*(\d+)").expect("cnt re");
    let box_re = Regex::new(r"AmmoBoxIndex\s*=\s*(\d+)").expect("box re");

    let mut out = HashMap::new();
    for caps in exp_re.captures_iter(text) {
        let name = caps[1].to_string();
        let after = caps.get(0).expect("0").end();
        let Some(open_off) = text[after..].find('(') else {
            continue;
        };
        if open_off > 80 {
            continue;
        }
        let Ok((body, _)) = balanced(text, after + open_off) else {
            continue;
        };
        let salves = salves_re
            .captures(body)
            .map(|c| {
                c[1].split(',')
                    .filter_map(|t| t.trim().parse::<i64>().ok())
                    .collect::<Vec<_>>()
            })
            .filter(|v| !v.is_empty())
            .unwrap_or_else(|| vec![1]);
        let mut mounted = Vec::new();
        for m in mounted_re.find_iter(body) {
            let Ok((mb, _)) = balanced(body, m.end() - 1) else {
                continue;
            };
            if let Some(ac) = ammo_re.captures(mb) {
                let count = cnt_re
                    .captures(mb)
                    .and_then(|c| c[1].parse::<i64>().ok())
                    .unwrap_or(1);
                let box_idx = box_re
                    .captures(mb)
                    .and_then(|c| c[1].parse::<usize>().ok())
                    .unwrap_or(0);
                mounted.push(MountedEntry {
                    ammo: ac[1].to_string(),
                    count,
                    box_idx,
                });
            }
        }
        out.insert(name, WeaponInfo { salves, mounted });
    }
    out
}

#[derive(Debug, Clone)]
struct UnitTacInfo {
    country: String,
    weapons: Vec<String>,
    strategies: Vec<String>,
    tags: HashSet<String>,
    xp_pack: Option<String>,
    speed_kmph: Option<f64>,
    altitude_gru: Option<f64>,
    deploy_s: Option<f64>,
    is_reservist: bool,
    travel_s: Option<f64>,
    agility_r_m: Option<f64>,
    is_plane: bool,
    factory_type: String,
    max_hp: Option<f64>,
    res_top: Option<String>,
    res_front: Option<String>,
    res_side: Option<String>,
    res_rear: Option<String>,
    move_type_raw: String,
    offroad_kmph: f64,
    road_factor: f64,
    display_road_kmph: Option<f64>,
    has_tow_field: bool,
    is_towable_true: bool,
    pack_s: f64,
    deploy_s_line: f64,
    accel_gru: f64,
    decel_gru: f64,
    max_stun_ref: Option<String>,
    stun_pack_ref: Option<String>,
    traits: u8,
}

#[derive(Debug, Clone)]
struct SharedUnitMeta {
    id: String,
    name: String,
    country: String,
    cost: i64,
}

fn parse_units(text: &str) -> IndexMap<String, UnitTacInfo> {
    let exp_re =
        Regex::new(r"(?m)^(?:export\s+)?Descriptor_Unit_([A-Za-z0-9_]+)\s+is\s+").expect("unit re");
    let wep_re = Regex::new(r"\$/GFX/Weapon/(WeaponDescriptor_\w+)").expect("wref re");
    let strat_re = Regex::new(r"(\w+AttackStrategyDescriptor)").expect("strat re");
    let xp_re =
        Regex::new(r"ExperienceLevelsPackDescriptor\s*=\s*[~/]*([A-Za-z0-9_]+)").expect("xp re");
    let tag_re = Regex::new(r#""([^"]+)""#).expect("tag re");
    let tags_block_re = Regex::new(r"TagSet\s*=\s*\[([^\]]*)\]").expect("tags blk re");
    let travel_re = Regex::new(r"TravelDuration\s*=\s*([0-9.]+)").expect("travel re");
    let agility_re = Regex::new(r"AgilityRadiusGRU\s*=\s*([0-9.]+)").expect("agility re");
    let factory_re = Regex::new(r"FactoryType\s*=\s*Factory/(\w+)").expect("factory re");
    let max_hp_re = Regex::new(r"MaxPhysicalDamages\s*=\s*([\d.]+)").expect("max hp re");
    let res_top_re = Regex::new(
        r"ResistanceTop\s*=\s*TResistanceTypeRTTI\s*\(\s*Family\s*=\s*(\w+)\s+Index\s*=\s*(\d+)",
    )
    .expect("res top re");
    let res_front_re = Regex::new(
        r"ResistanceFront\s*=\s*TResistanceTypeRTTI\s*\(\s*Family\s*=\s*(\w+)\s+Index\s*=\s*(\d+)",
    )
    .expect("res front re");
    let res_side_re = Regex::new(
        r"ResistanceSides\s*=\s*TResistanceTypeRTTI\s*\(\s*Family\s*=\s*(\w+)\s+Index\s*=\s*(\d+)",
    )
    .expect("res side re");
    let res_rear_re = Regex::new(
        r"ResistanceRear\s*=\s*TResistanceTypeRTTI\s*\(\s*Family\s*=\s*(\w+)\s+Index\s*=\s*(\d+)",
    )
    .expect("res rear re");
    let move_type_re =
        Regex::new(r"UnitMovingType\s*=\s*EUnitMovingType/(\w+)").expect("move type re");
    let offroad_re = Regex::new(r"(?m)^\s*MaxSpeedInKmph\s*=\s*([-\d.]+)").expect("offroad re");
    let road_factor_re =
        Regex::new(r"(?m)^\s*SpeedBonusFactorOnRoad\s*=\s*([-\d.]+)").expect("road factor re");
    let display_road_re =
        Regex::new(r"(?m)^\s*DisplayRoadSpeedInKmph\s*=\s*([-\d.]+)").expect("display road re");
    let has_tow_re = Regex::new(r"(?m)^\s*IsTowable\s*=").expect("has tow re");
    let is_towable_true_re = Regex::new(r"IsTowable\s*=\s*True\b").expect("towable true re");
    let pack_re = Regex::new(r"(?m)^\s*TimeForWeaponPacking\s*=\s*([-\d.]+)").expect("pack re");
    let deploy_line_re =
        Regex::new(r"(?m)^\s*TimeForWeaponDeployment\s*=\s*([-\d.]+)").expect("deploy line re");
    let accel_re = Regex::new(r"(?m)^\s*MaxAccelerationGRU\s*=\s*([-\d.]+)").expect("accel re");
    let decel_re = Regex::new(r"(?m)^\s*MaxDecelerationGRU\s*=\s*([-\d.]+)").expect("decel re");
    let max_stun_ref_re = Regex::new(r"MaxStunDamages\s*=\s*~/(\w+)").expect("max stun ref re");
    let stun_pack_ref_re =
        Regex::new(r"StunDamageLevelsPack\s*=\s*~/(\w+)").expect("stun pack ref re");
    let resolute_re = Regex::new(r"\bCapacite_resolute\b").expect("resolute re");
    let reservist_re =
        Regex::new(r"\b(?:Capacite_reserviste|Capacite_poorly_trained)\b").expect("reservist re");
    let gunship_re = Regex::new(r"\bCapacite_gunship_plane\b").expect("gunship re");

    let mut out = IndexMap::new();
    for caps in exp_re.captures_iter(text) {
        let short = caps[1].to_string();
        let after = caps.get(0).expect("0").end();
        let Some(open_off) = text[after..].find('(') else {
            continue;
        };
        if open_off > 80 {
            continue;
        }
        let Ok((body, _)) = balanced(text, after + open_off) else {
            continue;
        };
        let country = text_val(body, "MotherCountry").unwrap_or_default();
        let weapons: Vec<String> = wep_re
            .captures_iter(body)
            .map(|c| c[1].to_string())
            .collect();
        let mut strategies = Vec::new();
        for c in strat_re.captures_iter(body) {
            let s = c[1].to_string();
            if !strategies.contains(&s) {
                strategies.push(s);
            }
        }
        let mut tags = HashSet::new();
        if let Some(tb) = tags_block_re.captures(body) {
            for t in tag_re.captures_iter(&tb[1]) {
                tags.insert(t[1].to_string());
            }
        }
        let xp_pack = xp_re.captures(body).map(|c| c[1].to_string());
        let speed_kmph = num_re(body, "MaxSpeedInKmph").or_else(|| num_re(body, "SpeedInKmph"));
        let altitude_gru = num_re(body, "AltitudeGRU").or_else(|| num_re(body, "Altitude"));
        let deploy_s = num_re(body, "TimeForWeaponDeployment");
        let is_reservist = body.to_ascii_lowercase().contains("reserviste");
        let travel_s = travel_re
            .captures(body)
            .and_then(|c| c[1].parse::<f64>().ok());
        let agility_r_m = agility_re
            .captures(body)
            .and_then(|c| c[1].parse::<f64>().ok());
        let is_plane = body.contains("Factory/Planes") || body.contains("ResistanceFamily_avion");
        let factory_type = factory_re
            .captures(body)
            .map(|c| c[1].to_string())
            .unwrap_or_else(|| "Other".to_string());
        let max_hp = max_hp_re
            .captures(body)
            .and_then(|c| c[1].parse::<f64>().ok());
        let res_top = parse_res_re(body, &res_top_re);
        let res_front = parse_res_re(body, &res_front_re);
        let res_side = parse_res_re(body, &res_side_re);
        let res_rear = parse_res_re(body, &res_rear_re);
        let move_type_raw = move_type_re
            .captures(body)
            .map(|c| c[1].to_string())
            .unwrap_or_else(|| "Other".to_string());
        let offroad_kmph = line_num_with(&offroad_re, body).unwrap_or(0.0);
        let road_factor = line_num_with(&road_factor_re, body).unwrap_or(1.0);
        let display_road_kmph = line_num_with(&display_road_re, body);
        let has_tow_field = has_tow_re.is_match(body);
        let is_towable_true = is_towable_true_re.is_match(body);
        let pack_s = line_num_with(&pack_re, body).unwrap_or(0.0);
        let deploy_s_line = line_num_with(&deploy_line_re, body).unwrap_or(0.0);
        let accel_gru = line_num_with(&accel_re, body).unwrap_or(8.0);
        let decel_gru = line_num_with(&decel_re, body).unwrap_or(12.0);
        let max_stun_ref = max_stun_ref_re.captures(body).map(|c| c[1].to_string());
        let stun_pack_ref = stun_pack_ref_re.captures(body).map(|c| c[1].to_string());
        let mut traits: u8 = 0;
        if resolute_re.is_match(body) {
            traits |= 1;
        }
        if reservist_re.is_match(body) {
            traits |= 2;
        }
        if gunship_re.is_match(body) {
            traits |= 4;
        }

        out.insert(
            short,
            UnitTacInfo {
                country,
                weapons,
                strategies,
                tags,
                xp_pack,
                speed_kmph,
                altitude_gru,
                deploy_s,
                is_reservist,
                travel_s,
                agility_r_m,
                is_plane,
                factory_type,
                max_hp,
                res_top,
                res_front,
                res_side,
                res_rear,
                move_type_raw,
                offroad_kmph,
                road_factor,
                display_road_kmph,
                has_tow_field,
                is_towable_true,
                pack_s,
                deploy_s_line,
                accel_gru,
                decel_gru,
                max_stun_ref,
                stun_pack_ref,
                traits,
            },
        );
    }
    out
}

fn parse_div_caps(dr_text: &str) -> HashMap<String, i64> {
    let rule_re = Regex::new(r"\bTDeckUniteRule\s*\(").expect("rule re");
    let u_re = Regex::new(r"UnitDescriptor\s*=\s*\$/GFX/Unit/Descriptor_Unit_(\w+)").expect("u re");
    let xp_re = Regex::new(r"NumberOfUnitInPackXPMultiplier\s*=\s*\[([^\]]*)\]").expect("xp re");
    let mut caps: HashMap<String, i64> = HashMap::new();
    for m in rule_re.find_iter(dr_text) {
        let Ok((blk, _)) = balanced(dr_text, m.end() - 1) else {
            continue;
        };
        let Some(uc) = u_re.captures(blk) else {
            continue;
        };
        let unit = uc[1].to_string();
        let max_cards = num_default(blk, "MaxPackNumber", 0.0).round_ties_even() as i64;
        let per_pack = num_default(blk, "NumberOfUnitInPack", 1.0).round_ties_even() as i64;
        let best_xp = xp_re
            .captures(blk)
            .and_then(|c| {
                c[1].split(',')
                    .filter_map(|t| t.trim().parse::<f64>().ok())
                    .fold(None, |acc: Option<f64>, v| {
                        Some(acc.map_or(v, |a| a.max(v)))
                    })
            })
            .unwrap_or(1.0);
        if best_xp <= 0.0 {
            continue;
        }
        let mult_n = ((per_pack as f64) * best_xp).round_ties_even().max(1.0) as i64;
        let cap = (max_cards * mult_n).max(1);
        let cur = caps.entry(unit).or_insert(cap);
        if cap > *cur {
            *cur = cap;
        }
    }
    caps
}

fn parse_fire_specs(fire_text: &str, ammo: &HashMap<String, AmmoInfo>, rev: u32) -> Value {
    let exp_re = Regex::new(r"(?m)^(?:export\s+)?(Descriptor_Fire_\w+)\s+is\s+").expect("fire exp");
    let burn_re = Regex::new(r"AmmunitionForBurn\s*=\s*\$/GFX/Weapon/(\w+)").expect("burn re");
    let ov_re = Regex::new(r"OverridenSpreadDescriptor\s*=\s*(\w+)").expect("ov re");

    let mut ammo_users: HashMap<String, Vec<String>> = HashMap::new();
    for (aname, info) in ammo {
        if let Some(ref f) = info.fire {
            ammo_users.entry(f.clone()).or_default().push(aname.clone());
        }
    }
    for list in ammo_users.values_mut() {
        list.sort();
    }

    let mut descriptors = Map::new();
    for caps in exp_re.captures_iter(fire_text) {
        let fname = caps[1].to_string();
        let after = caps.get(0).expect("0").end();
        let Some(open_off) = fire_text[after..].find('(') else {
            continue;
        };
        if open_off > 80 {
            continue;
        }
        let Ok((body, _)) = balanced(fire_text, after + open_off) else {
            continue;
        };
        let burn_ammo = burn_re.captures(body).map(|c| c[1].to_string());
        let bd = burn_ammo.as_deref().and_then(|n| ammo.get(n));
        let tick = num_re(body, "TimeBetweenBurns")
            .filter(|&v| v != 0.0)
            .unwrap_or(1.0);
        let rad = num_default(body, "RadiusGRU", 0.0);
        let ttl = num_default(body, "TimeToLive", 0.0);
        let dmg = bd.and_then(|b| b.dmg).unwrap_or(0.0);
        let supp = bd.and_then(|b| b.supp).unwrap_or(0.0);
        let short = fname
            .strip_prefix("Descriptor_Fire_")
            .unwrap_or(&fname)
            .to_string();
        let users = ammo_users.get(&fname).cloned().unwrap_or_default();
        descriptors.insert(
            fname.clone(),
            json!({
                "name": fname,
                "short": short,
                "radius_m": round_n(rad, 2),
                "ttl_s": round_n(ttl, 2),
                "tick_s": round_n(tick, 3),
                "time_before_spreading_s": num_re(body, "TimeBeforeSpreading"),
                "time_before_spread_attempt_s": num_re(body, "TimeBeforeSpreadAttempt"),
                "spread_probability": num_re(body, "SpreadProbability"),
                "is_new_fire_probability": num_re(body, "IsNewFireProbability"),
                // 对齐 Python 精确 16 空格检查
                "ignite_districts": body.contains("IgniteDistricts                = True"),
                "overriden_spread": ov_re.captures(body).map(|c| c[1].to_string()),
                "burn_ammo": burn_ammo,
                "burn_dmg_per_tick": bd.and_then(|b| b.dmg),
                "burn_supp_per_tick": bd.and_then(|b| b.supp),
                "burn_dps": round_n(dmg / tick, 4),
                "burn_supp_per_s": round_n(supp / tick, 4),
                "burn_total_damage": round_n(dmg / tick * ttl, 2),
                "burn_total_supp": round_n(supp / tick * ttl, 2),
                "arme": bd.and_then(|b| b.arme.clone()),
                "patch_area_m2": round_n(PI * rad * rad, 1),
                "ammo_user_count": users.len(),
                "ammo_users": users,
            }),
        );
    }
    json!({
        "revision": rev,
        "gru_per_meter": GRU_PER_M,
        "descriptors": descriptors,
    })
}

fn parse_damage_resistance(text: &str, rev: u32) -> Value {
    let pair_re =
        Regex::new(r"\(((?:ResistanceFamily|DamageFamily)_\w+),\s*(\d+)\)").expect("dr pair");
    let res_cnts: Vec<(String, usize)> = text
        .find("ResistanceFamilyCounts")
        .and_then(|i| text[i..].find('[').map(|o| &text[i + o..]))
        .and_then(|s| balanced(s, 0).ok())
        .map(|(b, _)| {
            pair_re
                .captures_iter(b)
                .map(|c| (c[1].to_string(), c[2].parse::<usize>().unwrap_or(0)))
                .collect()
        })
        .unwrap_or_default();
    let dmg_cnts: Vec<(String, usize)> = text
        .find("DamageFamilyCounts")
        .and_then(|i| text[i..].find('[').map(|o| &text[i + o..]))
        .and_then(|s| balanced(s, 0).ok())
        .map(|(b, _)| {
            pair_re
                .captures_iter(b)
                .map(|c| (c[1].to_string(), c[2].parse::<usize>().unwrap_or(0)))
                .collect()
        })
        .unwrap_or_default();

    let mut columns = Vec::new();
    let mut column_labels = Map::new();
    for (f, c) in &res_cnts {
        for i in 1..=*c {
            let ck = format!("{f}#{i}");
            // 对齐 Python 行为：column_labels[ck] = ck
            column_labels.insert(ck.clone(), json!(ck));
            columns.push(ck);
        }
    }
    let mut rows = Vec::new();
    for (f, c) in &dmg_cnts {
        for i in 1..=*c {
            rows.push(format!("{f}#{i}"));
        }
    }

    let mut matrix = Map::new();
    if let Some(vi) = text.find("Values =")
        && let Some(ob) = text[vi..].find('[')
        && let Ok((vbody, _)) = balanced(&text[vi..], ob)
    {
        let row_re = Regex::new(r"\[([^\]]+)\]").expect("row re");
        let mat: Vec<Vec<f64>> = row_re
            .captures_iter(vbody)
            .map(|c| {
                c[1].split(',')
                    .filter_map(|t| t.trim().parse::<f64>().ok())
                    .collect()
            })
            .filter(|r: &Vec<f64>| !r.is_empty())
            .collect();
        for (ri, rkey) in rows.iter().enumerate() {
            if let Some(rvals) = mat.get(ri) {
                let mut rmap = Map::new();
                for (ci, ck) in columns.iter().enumerate() {
                    if let Some(&val) = rvals.get(ci) {
                        rmap.insert(ck.clone(), json!(val));
                    }
                }
                matrix.insert(rkey.clone(), Value::Object(rmap));
            }
        }
    }

    json!({
        "revision": rev,
        "resistance_counts": res_cnts.iter().map(|(f, c)| json!({ "family": f, "count": c })).collect::<Vec<_>>(),
        "damage_counts": dmg_cnts.iter().map(|(f, c)| json!({ "family": f, "count": c })).collect::<Vec<_>>(),
        "columns": columns,
        "rows": rows,
        "column_labels": column_labels,
        "matrix": matrix,
    })
}

fn parse_terrains(text: &str) -> Map<String, Value> {
    let re = Regex::new(r"TGameplayTerrain\s*\(").expect("ter re");
    let outer_re = Regex::new(r"(?s)\((DamageFamily_\w+),\s*MAP\s*\[(.*?)\]\)").expect("ter outer");
    let inner_re = Regex::new(r"\((ResistanceFamily_\w+),\s*([\d.]+)\)").expect("ter inner");
    let mut out = Map::new();
    for m in re.find_iter(text) {
        let Ok((body, _)) = balanced(text, m.end() - 1) else {
            continue;
        };
        let Some(name) = text_val(body, "Name") else {
            continue;
        };
        let mut mods: Map<String, Value> = Map::new();
        for oc in outer_re.captures_iter(body) {
            let fam = oc[1].to_string();
            let entry = mods.entry(fam).or_insert_with(|| Value::Object(Map::new()));
            if let Some(sub) = entry.as_object_mut() {
                for ic in inner_re.captures_iter(&oc[2]) {
                    if let Ok(v) = ic[2].parse::<f64>() {
                        sub.insert(ic[1].to_string(), json!(v));
                    }
                }
            }
        }
        out.insert(
            name,
            json!({
                "inflammability_probability": num_re(body, "InflammabilityProbability"),
                "concealment_bonus": num_re(body, "ConcealmentBonus"),
                "dissimulation_air": num_re(body, "DissimulationModifierGroundAir").map(|v| v.round_ties_even() as i64),
                "dissimulation_ground": num_re(body, "DissimulationModifierGroundGround").map(|v| v.round_ties_even() as i64),
                "height_m": num_re(body, "HeightInMeters"),
                "damage_modifiers": mods,
            }),
        );
    }
    out
}

fn parse_terrain_speed(text: &str) -> Map<String, Value> {
    let exp_re = Regex::new(r"(?m)^(?:export\s+)?(\w+)\s+is\s+TRTTIGameplayTerrainSpeedFactors\b")
        .expect("ts exp");
    let pair_re = Regex::new(r"\(\s*~/ETerrainType/(\w+)\s*,\s*([\d.]+)\s*\)").expect("ts pair");
    let mut out = Map::new();
    for caps in exp_re.captures_iter(text) {
        let name = caps[1].to_string();
        let after = caps.get(0).expect("0").end();
        let Some(open_off) = text[after..].find('(') else {
            continue;
        };
        let Ok((body, _)) = balanced(text, after + open_off) else {
            continue;
        };
        let mut inner = Map::new();
        for pc in pair_re.captures_iter(body) {
            if let Ok(v) = pc[2].parse::<f64>() {
                inner.insert(pc[1].to_string(), json!(v));
            }
        }
        out.insert(name, Value::Object(inner));
    }
    out
}

fn parse_constants(text: &str) -> Map<String, Value> {
    let keys = [
        "AdditionalSuppressDamagePerLostPhysicalDamage",
        "RegenStressParSeconde",
        "StunEffectDuration",
        "PorteeRadioArtillerieGRU",
        "PorteeRadioGRU",
        "MaxSuppressionDamages",
        "SuppressionDamageThreshold",
        "DegatsMoralParSuppression",
        "TempsRegenerationStress",
        "HitRollMaximum",
        "CoverReductionFactor",
    ];
    let mut out = Map::new();
    for k in keys {
        let pat = format!(r"(?m)^\s*{k}\s*=\s*([-+\d.]+)");
        if let Ok(re) = Regex::new(&pat)
            && let Some(c) = re.captures(text)
            && let Ok(v) = c[1].parse::<f64>()
        {
            out.insert(k.to_string(), json!(v));
        }
    }
    let tag_re = Regex::new(r#"TagRadioArtillerie\s*=\s*["']([^"']*)["']"#).expect("tag radio re");
    let tag_val = tag_re
        .captures(text)
        .map(|c| json!(c[1].to_string()))
        .unwrap_or(Value::Null);
    out.insert("TagRadioArtillerie".to_string(), tag_val);
    out
}

fn gf(src: &str, pat: &str, dflt: f64) -> f64 {
    Regex::new(pat)
        .ok()
        .and_then(|re| re.captures(src))
        .and_then(|c| c.get(1))
        .and_then(|m| m.as_str().parse::<f64>().ok())
        .unwrap_or(dflt)
}

fn block_of<'a>(text: &'a str, name: &str) -> Option<&'a str> {
    let pat = format!(
        r"(?m)^(?:export\s+)?{}\s+(?:is\s+|=\s*)",
        regex::escape(name)
    );
    let re = Regex::new(&pat).ok()?;
    let m = re.find(text)?;
    let open_off = text[m.end()..].find('(')?;
    balanced(text, m.end() + open_off).ok().map(|(b, _)| b)
}

fn parse_xp_meta(ndfs: &HashMap<String, String>) -> Value {
    let gd_txt = ndfs
        .get("GDConstants.ndf")
        .map(String::as_str)
        .unwrap_or("");
    let dm_txt = ndfs
        .get("DamageModules.ndf")
        .map(String::as_str)
        .unwrap_or("");
    let der_txt = ndfs.get("Deroute.ndf").map(String::as_str).unwrap_or("");
    let xp_txt = ndfs
        .get("ExperienceLevels.ndf")
        .map(String::as_str)
        .unwrap_or("");
    let eff_txt = ndfs
        .get("EffetsSurUnite.ndf")
        .map(String::as_str)
        .unwrap_or("");
    let cap_txt = ndfs
        .get("CapaciteList.ndf")
        .map(String::as_str)
        .unwrap_or("");

    let max_supp = gf(
        dm_txt,
        r"GroundUnit_MaxSuppressionDamages\s+is\s+(\d+)",
        500.0,
    )
    .round_ties_even() as i64;
    let stun_dur = round_n(gf(gd_txt, r"StunEffectDuration\s*=\s*([\d.]+)", 4.0), 3);
    let stun_regen = round_n(
        gf(dm_txt, r"GroundUnit_StunDamagesRegen\s+is\s+([\d.]+)", 1.0),
        3,
    );
    let rout_thr_ratio = gf(
        der_txt,
        r"LanceTestMoralSeuilSuppression\s*=\s*\[([\d.]+)",
        0.8,
    );
    let rout_exit_ratio = gf(der_txt, r"SortieSeuilSuppression\s*=\s*([\d.]+)", 0.8);
    let supp_per_hp = gf(
        gd_txt,
        r"AdditionalSuppressDamagePerLostPhysicalDamage\s*=\s*([\d.]+)",
        25.0,
    )
    .round_ties_even() as i64;
    let base_regen = round_n(gf(gd_txt, r"RegenStressParSeconde\s*=\s*([\d.]+)", 0.5), 3);

    let const_obj = json!({
        "max_supp": max_supp,
        "stun_dur_s": stun_dur,
        "stun_regen_s": stun_regen,
        "rout_thr": (max_supp as f64 * rout_thr_ratio).round_ties_even() as i64,
        "rout_exit": (max_supp as f64 * rout_exit_ratio).round_ties_even() as i64,
        "supp_per_hp": supp_per_hp,
        "base_regen_s": base_regen,
    });

    let eff_re =
        Regex::new(r"(?m)^(?:export\s+)?(UnitEffect_\w+)\s+is\s+TEffectsPackDescriptor\s*\(")
            .expect("eff re");
    let mut eff_blocks: HashMap<String, &str> = HashMap::new();
    for caps in eff_re.captures_iter(eff_txt) {
        let open_pos = caps.get(0).expect("0").end() - 1;
        if let Ok((b, _)) = balanced(eff_txt, open_pos) {
            eff_blocks.insert(caps[1].to_string(), b);
        }
    }

    let pm_re =
        Regex::new(r"(?m)^(?:export\s+)?(ExperienceLevelsPackDescriptor_\w+)\s+is\s+").expect("pm");
    let lvl_re = Regex::new(r"TExperienceLevelDescriptor\s*\(").expect("lvl");
    let eff_ref_re = Regex::new(r"\$/GFX/EffectCapacity/(UnitEffect_\w+)").expect("eff ref");
    let dmg_taken_re = Regex::new(r"TUnitEffectIncreaseDamageTakenDescriptor\s*\(").expect("dt");
    let hot_re = Regex::new(r"TUnitEffectHealOverTimeDescriptor\s*\(").expect("hot");
    let aim_re = Regex::new(r"TBonusWeaponAimtimeEffectDescriptor\s*\(").expect("aim");
    let disp_re =
        Regex::new(r"TUnitEffectIncreaseWeaponDispersionMaxRangeDescriptor\s*\(").expect("disp");

    let mut xp_pack_names = Map::new();
    let mut packs = Map::new();
    for caps in pm_re.captures_iter(xp_txt) {
        let full_name = &caps[1];
        let short = match full_name {
            "ExperienceLevelsPackDescriptor_XP_pack_simple_v3" => "std",
            "ExperienceLevelsPackDescriptor_XP_pack_SF_v2" => "sf",
            "ExperienceLevelsPackDescriptor_XP_pack_helico" => "helo",
            "ExperienceLevelsPackDescriptor_XP_pack_artillery" => "arty",
            _ => continue,
        };
        let after = caps.get(0).expect("0").end();
        let Some(open_off) = xp_txt[after..].find('(') else {
            continue;
        };
        let Ok((body, _)) = balanced(xp_txt, after + open_off) else {
            continue;
        };
        xp_pack_names.insert(short.to_string(), json!(full_name));
        let mut levels = Vec::new();
        for lm in lvl_re.find_iter(body) {
            let Ok((lb, _)) = balanced(body, lm.end() - 1) else {
                continue;
            };
            let mut supp_mult = 1.0;
            let mut heal_bonus = 0.0;
            let mut aim_mult = 1.0;
            let mut disp_mult = 1.0;
            for ec in eff_ref_re.captures_iter(lb) {
                let Some(&eb) = eff_blocks.get(&ec[1]) else {
                    continue;
                };
                for sm in dmg_taken_re.find_iter(eb) {
                    if let Ok((sb, _)) = balanced(eb, sm.end() - 1)
                        && sb.contains("EDamageType/Suppress")
                    {
                        let bd = gf(sb, r"BonusDamage\s*=\s*([-+]?[\d.]+)", 0.0);
                        supp_mult *= if sb.contains("ModifierType_Multiplicatif") {
                            bd
                        } else {
                            1.0 + bd / 100.0
                        };
                    }
                }
                for hm in hot_re.find_iter(eb) {
                    if let Ok((hb, _)) = balanced(eb, hm.end() - 1)
                        && hb.contains("EDamageType/Suppress")
                    {
                        heal_bonus += gf(hb, r"HealUnitsPerSecond\s*=\s*([-+]?[\d.]+)", 0.0);
                    }
                }
                for am in aim_re.find_iter(eb) {
                    if let Ok((ab, _)) = balanced(eb, am.end() - 1) {
                        let mv = gf(ab, r"ModifierValue\s*=\s*([-+]?[\d.]+)", 1.0);
                        aim_mult *= if ab.contains("ModifierType_Pourcentage") {
                            1.0 + mv / 100.0
                        } else {
                            mv
                        };
                    }
                }
                for dm in disp_re.find_iter(eb) {
                    if let Ok((db, _)) = balanced(eb, dm.end() - 1) {
                        let mv = gf(db, r"ModifierValue\s*=\s*([-+]?[\d.]+)", 1.0);
                        disp_mult *= if db.contains("ModifierType_Pourcentage") {
                            1.0 + mv / 100.0
                        } else {
                            mv
                        };
                    }
                }
            }
            levels.push(json!({
                "supp_mult": round_n(supp_mult, 4),
                "regen_s": round_n(base_regen + heal_bonus, 4),
                "aim": round_n(aim_mult, 4),
                "disp": round_n(disp_mult, 4),
            }));
        }
        if !levels.is_empty() {
            packs.insert(short.to_string(), Value::Array(levels));
        }
    }

    let mp_cap = block_of(cap_txt, "Capacite_MilitaryPolice").unwrap_or("");
    let mp_eff_re = Regex::new(r"TargetEffect\s*=\s*~/(\w+)").expect("mp eff re");
    let mp_eff_name = mp_eff_re
        .captures(mp_cap)
        .map(|c| c[1].to_string())
        .unwrap_or_else(|| "UnitEffect_military_police".to_string());
    let mp_eff = eff_blocks.get(&mp_eff_name).copied().unwrap_or("");
    let resv_eff = eff_blocks
        .get("UnitEffect_reserviste")
        .copied()
        .unwrap_or("");
    let reso_eff = eff_blocks.get("UnitEffect_resolute").copied().unwrap_or("");
    let reso_bd = gf(reso_eff, r"BonusDamage\s*=\s*([-+]?[\d.]+)", -20.0);

    json!({
        "const": const_obj,
        "packs": packs,
        "xp_pack_descriptors": xp_pack_names,
        "mp": {
            "range_m": gf(mp_cap, r"RangeGRU\s*=\s*([\d.]+)", 500.0).round_ties_even() as i64,
            "heal_s": round_n(gf(mp_eff, r"HealUnitsPerSecond\s*=\s*([\d.]+)", 1.25), 4),
            "reservist_mult": round_n(gf(resv_eff, r"BonusDamage\s*=\s*([\d.]+)", 1.5), 4),
            "clears_reservist": mp_eff.contains("reserviste_immune"),
        },
        "resolute": {
            "supp_mult": if reso_eff.contains("ModifierType_Multiplicatif") {
                round_n(reso_bd, 4)
            } else {
                round_n(1.0 + reso_bd / 100.0, 4)
            },
            "heal_s": round_n(gf(reso_eff, r"HealUnitsPerSecond\s*=\s*([\d.]+)", 0.5), 4),
        },
    })
}

fn parse_divisions(dr_text: &str, shared_dir: &Path) -> Vec<Value> {
    let mut meta: HashMap<String, Value> = HashMap::new();
    if let Ok(raw) = fs::read_to_string(shared_dir.join("divisions.json"))
        && let Ok(Value::Array(arr)) = serde_json::from_str::<Value>(&raw)
    {
        for d in arr {
            if let Some(cfg) = d.get("cfg").and_then(Value::as_str) {
                meta.insert(cfg.to_string(), d);
            }
        }
    }

    let hdr_re = Regex::new(r"(?m)^\s*(?:export\s+)?Descriptor_Deck_Division_(\w+)_Rule\s+is\s+")
        .expect("div hdr");
    let rule_re = Regex::new(r"TDeckUniteRule\s*\(").expect("div rule");
    let ud_re = Regex::new(r"UnitDescriptor\s*=\s*\$/GFX/Unit/Descriptor_Unit_([A-Za-z0-9_]+)")
        .expect("ud");
    let xp_re = Regex::new(r"NumberOfUnitInPackXPMultiplier\s*=\s*\[([0-9.,\s]+)\]").expect("xp");

    let matches: Vec<_> = hdr_re.captures_iter(dr_text).collect();
    let mut out = Vec::new();
    for i in 0..matches.len() {
        let rkey = &matches[i][1];
        let body_start = matches[i].get(0).expect("0").end();
        let body_end = matches
            .get(i + 1)
            .map(|c| c.get(0).expect("0").start())
            .unwrap_or(dr_text.len());
        let body = &dr_text[body_start..body_end];
        let cfg = rkey.strip_suffix("_multi").unwrap_or(rkey);
        let dmeta = meta.get(cfg);

        let mut caps_map: BTreeMap<String, i64> = BTreeMap::new();
        for um in rule_re.find_iter(body) {
            let Ok((ub, _)) = balanced(body, um.end() - 1) else {
                continue;
            };
            let Some(ud) = ud_re.captures(ub) else {
                continue;
            };
            let short = ud[1].to_string();
            let max_pack = num_re(ub, "MaxPackNumber")
                .map(|v| v.round_ties_even() as i64)
                .filter(|&v| v != 0)
                .unwrap_or(1);
            let num_pack = num_re(ub, "NumberOfUnitInPack")
                .map(|v| v.round_ties_even() as i64)
                .filter(|&v| v != 0)
                .unwrap_or(1);
            let best_xp = xp_re
                .captures(ub)
                .map(|c| {
                    c[1].split(',')
                        .filter_map(|t| t.trim().parse::<f64>().ok())
                        .fold(f64::NEG_INFINITY, f64::max)
                })
                .filter(|v| v.is_finite())
                .unwrap_or(1.0);
            if best_xp <= 0.0 {
                continue;
            }
            let mult_n = ((num_pack as f64) * best_xp).round_ties_even().max(1.0) as i64;
            let cap = (max_pack * mult_n).max(1);
            let entry = caps_map.entry(short).or_insert(0);
            if cap > *entry {
                *entry = cap;
            }
        }

        let name = dmeta
            .and_then(|d| {
                d.get("zh")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .or_else(|| {
                        d.get("name")
                            .and_then(Value::as_str)
                            .filter(|s| !s.is_empty())
                    })
            })
            .unwrap_or(cfg);
        let en = dmeta
            .and_then(|d| {
                d.get("name")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
            })
            .unwrap_or(cfg);
        let coalition = dmeta
            .and_then(|d| {
                d.get("co")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
            })
            .or_else(|| {
                let alliance = dmeta
                    .and_then(|d| d.get("alliance").and_then(Value::as_str))
                    .unwrap_or("");
                if alliance.contains("NATO") {
                    Some("NATO")
                } else {
                    Some("")
                }
            })
            .unwrap_or("");
        let country = dmeta
            .and_then(|d| d.get("country").and_then(Value::as_str))
            .unwrap_or("");

        out.push(json!({
            "cfg": cfg,
            "id": dmeta.and_then(|d| d.get("id")).cloned().unwrap_or(Value::Null),
            "descriptor": dmeta.and_then(|d| d.get("descriptor")).cloned().unwrap_or(Value::Null),
            "name": name,
            "en": en,
            "coalition": coalition,
            "country": country,
            "caps": caps_map,
        }));
    }
    out
}

fn move_type_key(raw: &str) -> &'static str {
    match raw {
        "Track" | "TrackAmphibious" => "tracked",
        "Wheel" | "WheelAmphibious" => "wheeled",
        "Infantry" => "foot",
        _ => "other",
    }
}

fn build_arty_mobility(
    arty_rows: &[Value],
    units: &IndexMap<String, UnitTacInfo>,
    max_stun_map: &HashMap<String, i64>,
    stun_pack_val: &HashMap<String, f64>,
) -> BTreeMap<String, Value> {
    let mut names: BTreeSet<String> = BTreeSet::new();
    for row in arty_rows {
        let ammo = row.get("ammo").and_then(Value::as_str).unwrap_or("");
        let splash = row.get("splash_r_m").and_then(Value::as_f64).unwrap_or(0.0);
        if !ammo.to_ascii_uppercase().contains("SMOKE")
            && splash >= 20.0
            && let Some(unit) = row.get("unit").and_then(Value::as_str)
        {
            names.insert(unit.to_string());
        }
    }
    let mut out = BTreeMap::new();
    for unit_name in names {
        let Some(u) = units.get(&unit_name) else {
            continue;
        };
        let move_type = move_type_key(&u.move_type_raw);
        let offroad = round_n(u.offroad_kmph, 2);
        let road_factor = round_n(u.road_factor, 4);
        let road_kmph = if let Some(dr) = u.display_road_kmph {
            round_n(dr, 2)
        } else if road_factor > 0.0 {
            round_n(offroad * road_factor / 1.25, 1)
        } else {
            offroad
        };
        let is_towable = if !u.has_tow_field && move_type == "foot" && offroad <= 15.0 {
            true
        } else {
            u.is_towable_true
        };
        let true_road_kmph = if u.display_road_kmph.is_some() && move_type != "foot" && !is_towable
        {
            round_n(offroad * road_factor, 2)
        } else {
            0.0
        };
        let hp = round_n(u.max_hp.unwrap_or(0.0), 1);
        let arm_top = u.res_top.clone().unwrap_or_else(|| "v1".to_string());
        let arm_front = u.res_front.clone().unwrap_or_else(|| arm_top.clone());
        let arm_side = u.res_side.clone().unwrap_or_else(|| arm_top.clone());
        let arm_rear = u.res_rear.clone().unwrap_or_else(|| arm_top.clone());
        let stun_thr = compute_stun_thr(
            u.max_stun_ref.as_deref(),
            u.stun_pack_ref.as_deref(),
            max_stun_map,
            stun_pack_val,
        );
        out.insert(
            unit_name,
            json!({
                "pack_s": round_n(u.pack_s, 2),
                "deploy_s": round_n(u.deploy_s_line, 2),
                "offroad_kmph": offroad,
                "road_kmph": road_kmph,
                "road_factor": road_factor,
                "true_road_kmph": true_road_kmph,
                "accel_gru": round_n(u.accel_gru, 2),
                "decel_gru": round_n(u.decel_gru, 2),
                "move_type": move_type,
                "is_towable": is_towable,
                "hp": hp,
                "arm_top": arm_top,
                "arm_front": arm_front,
                "arm_side": arm_side,
                "arm_rear": arm_rear,
                "stun_thr": stun_thr,
            }),
        );
    }
    out
}

fn parse_base_vet_map(dr_text: &str, shared_dir: &Path) -> HashMap<String, i64> {
    let mut playable_cfgs: HashSet<String> = HashSet::new();
    if let Ok(raw) = fs::read_to_string(shared_dir.join("divisions.json"))
        && let Ok(Value::Array(arr)) = serde_json::from_str::<Value>(&raw)
    {
        for d in arr {
            if d.get("playable").and_then(Value::as_bool) == Some(true)
                && let Some(cfg) = d.get("cfg").and_then(Value::as_str)
            {
                playable_cfgs.insert(cfg.to_string());
            }
        }
    }

    let hdr_re = Regex::new(
        r"(?m)^\s*(?:export\s+)?Descriptor_Deck_Division_(\w+)_Rule\s+is\s+TDeckDivisionRule\b",
    )
    .expect("base vet hdr");
    let rule_re = Regex::new(r"TDeckUniteRule\s*\(").expect("base vet rule");
    let u_re =
        Regex::new(r"UnitDescriptor\s*=\s*\$/GFX/Unit/Descriptor_Unit_(\w+)").expect("base vet u");
    let xp_re =
        Regex::new(r"NumberOfUnitInPackXPMultiplier\s*=\s*\[([0-9.,\s]+)\]").expect("base vet xp");
    let tr_list_re =
        Regex::new(r"(?s)AvailableTransportList\s*=\s*\[(.*?)\]").expect("base vet tr list");
    let tr_re = Regex::new(r"\$/GFX/Unit/Descriptor_Unit_(\w+)").expect("base vet tr");

    let matches: Vec<_> = hdr_re.captures_iter(dr_text).collect();
    let mut direct_votes: HashMap<String, Vec<i64>> = HashMap::new();
    let mut trans_votes: HashMap<String, Vec<i64>> = HashMap::new();
    for i in 0..matches.len() {
        let rkey = &matches[i][1];
        let cfg = rkey.strip_suffix("_multi").unwrap_or(rkey);
        if !playable_cfgs.is_empty() && !playable_cfgs.contains(cfg) {
            continue;
        }
        let body_start = matches[i].get(0).expect("0").end();
        let body_end = matches
            .get(i + 1)
            .map(|c| c.get(0).expect("0").start())
            .unwrap_or(dr_text.len());
        let body = &dr_text[body_start..body_end];
        for um in rule_re.find_iter(body) {
            let Ok((ub, _)) = balanced(body, um.end() - 1) else {
                continue;
            };
            let Some(uc) = u_re.captures(ub) else {
                continue;
            };
            let unit_short = uc[1].to_string();
            let mult_list: Vec<f64> = xp_re
                .captures(ub)
                .map(|c| {
                    c[1].split(',')
                        .filter_map(|t| t.trim().parse::<f64>().ok())
                        .collect()
                })
                .unwrap_or_else(|| vec![1.0]);
            let bv = mult_list.iter().position(|&v| v > 0.0).unwrap_or(0) as i64;
            direct_votes.entry(unit_short).or_default().push(bv);
            if let Some(tc) = tr_list_re.captures(ub) {
                for trm in tr_re.captures_iter(&tc[1]) {
                    trans_votes.entry(trm[1].to_string()).or_default().push(bv);
                }
            }
        }
    }

    let mut all_units: HashSet<&String> = HashSet::new();
    all_units.extend(direct_votes.keys());
    all_units.extend(trans_votes.keys());
    let mut out = HashMap::new();
    for unit_short in all_units {
        let votes = direct_votes
            .get(unit_short)
            .filter(|v| !v.is_empty())
            .or_else(|| trans_votes.get(unit_short));
        let Some(votes) = votes else {
            continue;
        };
        let mut counts: HashMap<i64, usize> = HashMap::new();
        for &bv in votes {
            *counts.entry(bv).or_insert(0) += 1;
        }
        let best = counts
            .iter()
            .max_by_key(|&(&bv, &count)| (count, bv))
            .map(|(&bv, _)| bv);
        if let Some(bv) = best {
            out.insert(unit_short.clone(), bv);
        }
    }
    out
}

fn build_targets(
    units: &IndexMap<String, UnitTacInfo>,
    unit_meta: &HashMap<String, SharedUnitMeta>,
    base_vet_map: &HashMap<String, i64>,
    max_stun_map: &HashMap<String, i64>,
    stun_pack_val: &HashMap<String, f64>,
) -> Vec<Value> {
    let mut rows: Vec<(String, Value)> = Vec::new();
    for (nm, u) in units {
        if u.is_plane {
            continue;
        }
        let (Some(max_hp), Some(tk)) = (u.max_hp, u.res_top.clone()) else {
            continue;
        };
        let hp = round_n(max_hp, 1);
        let fk = u.res_front.clone().unwrap_or_else(|| tk.clone());
        let sk = u.res_side.clone().unwrap_or_else(|| tk.clone());
        let rk = u.res_rear.clone().unwrap_or_else(|| tk.clone());
        let fac = u.factory_type.as_str();
        let xp_pack = match u.xp_pack.as_deref() {
            Some("ExperienceLevelsPackDescriptor_XP_pack_SF_v2") => "sf",
            Some("ExperienceLevelsPackDescriptor_XP_pack_helico") => "helo",
            Some("ExperienceLevelsPackDescriptor_XP_pack_artillery") => "arty",
            _ => "std",
        };
        let stun_thr = compute_stun_thr(
            u.max_stun_ref.as_deref(),
            u.stun_pack_ref.as_deref(),
            max_stun_map,
            stun_pack_val,
        );
        let base_vet = base_vet_map.get(nm).copied().unwrap_or(0);
        let (uid, dn_raw, nat) = unit_meta
            .get(nm)
            .map(|m| (m.id.clone(), m.name.clone(), m.country.clone()))
            .unwrap_or_else(|| (String::new(), nm.clone(), String::new()));
        let dn = if dn_raw.trim().is_empty() {
            nm.clone()
        } else {
            dn_raw.trim().to_string()
        };
        let sort_key = dn.to_lowercase();
        let row = json!([
            nm, hp, tk, fac, dn, nat, uid, fk, sk, rk, base_vet, xp_pack, stun_thr, u.traits
        ]);
        rows.push((sort_key, row));
    }
    rows.sort_by(|a, b| a.0.cmp(&b.0));
    rows.into_iter().map(|(_, v)| v).collect()
}

pub fn run_export(args: ExportArgs) -> Result<(), String> {
    let t0 = std::time::Instant::now();
    let rev = if let Some(r) = args.revision {
        r
    } else if let Some(parent) = args
        .zip_path
        .parent()
        .and_then(|p| p.file_name())
        .and_then(|s| s.to_str())
        && let Some(num_s) = parent.strip_prefix('r')
        && let Ok(r) = num_s.parse::<u32>()
    {
        r
    } else {
        crate::sources::detect_revision_from_exe(&args.game_dir)?
    };

    let wanted = TACTICAL_NDF_FILES.to_vec();
    let ndfs = read_ndfs_from_zip(&args.zip_path, &wanted)?;
    // 可选 AmmunitionMissiles.ndf
    let mut ammo_text = ndfs.get("Ammunition.ndf").cloned().unwrap_or_default();
    if let Ok(extra) = read_ndfs_from_zip(&args.zip_path, &["AmmunitionMissiles.ndf"])
        && let Some(m) = extra.get("AmmunitionMissiles.ndf")
    {
        ammo_text.push('\n');
        ammo_text.push_str(m);
    }
    // 共享 units.json / divisions.json 名称索引
    let mut unit_meta: HashMap<String, SharedUnitMeta> = HashMap::new();
    if let Ok(raw) = fs::read_to_string(args.shared_dir.join("units.json"))
        && let Ok(Value::Array(arr)) = serde_json::from_str::<Value>(&raw)
    {
        for item in arr {
            if let Some(desc) = item.get("descriptorName").and_then(Value::as_str) {
                let short = desc.strip_prefix("Descriptor_Unit_").unwrap_or(desc);
                let id = item
                    .get("id")
                    .map(|v| match v {
                        Value::String(s) => s.clone(),
                        Value::Number(n) => n.to_string(),
                        _ => String::new(),
                    })
                    .unwrap_or_default();
                let name = item
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                let country = item
                    .get("country")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                let cost = item
                    .get("commandPoints")
                    .and_then(Value::as_i64)
                    .unwrap_or(0);
                unit_meta
                    .entry(short.to_string())
                    .or_insert(SharedUnitMeta {
                        id,
                        name,
                        country,
                        cost,
                    });
            }
        }
    }

    let ammo = parse_ammo_blocks(&ammo_text);
    let weapons = parse_weapons(
        ndfs.get("WeaponDescriptor.ndf")
            .map(String::as_str)
            .unwrap_or(""),
    );
    let units = parse_units(
        ndfs.get("TacticalUnits.ndf")
            .map(String::as_str)
            .unwrap_or(""),
    );
    let div_caps = parse_div_caps(
        ndfs.get("DivisionRules.ndf")
            .map(String::as_str)
            .unwrap_or(""),
    );
    let fire_specs = parse_fire_specs(
        ndfs.get("FireDescriptor.ndf")
            .map(String::as_str)
            .unwrap_or(""),
        &ammo,
        rev,
    );
    let fire_descs = fire_specs["descriptors"].as_object();

    // 1) aircraft_bombs.json
    let mut air_rows = Vec::new();
    let mut air_units = HashSet::new();
    for (unit, u) in &units {
        let Some(speed_kmph) = u.speed_kmph.filter(|&s| s > 0.0) else {
            continue;
        };
        let mut bays: BTreeMap<String, i64> = BTreeMap::new();
        for wref in &u.weapons {
            if let Some(w) = weapons.get(wref) {
                for m in &w.mounted {
                    if let Some(a) = ammo.get(&m.ammo)
                        && is_bomb_ammo(&m.ammo, &a.dmg_type)
                    {
                        *bays.entry(m.ammo.clone()).or_insert(0) += m.count;
                    }
                }
            }
        }
        if bays.is_empty() {
            continue;
        }
        let v_mps = speed_kmph / 3.6;
        let meta = unit_meta
            .get(unit)
            .cloned()
            .unwrap_or_else(|| SharedUnitMeta {
                id: String::new(),
                name: unit.clone(),
                country: u.country.clone(),
                cost: 0,
            });
        let uname = meta.name;
        let ucountry = meta.country;
        let ucost = meta.cost;
        for (aname, bay_n) in bays {
            let Some(a) = ammo.get(&aname) else { continue };
            if a.shots <= 0 {
                continue;
            }
            let n = a.shots;
            let dt = if a.dt == 0.0 { 0.1 } else { a.dt };
            let r_phys = a.r_phys_m.unwrap_or(0.0) / GRU_PER_M;
            let r_supp = a.r_supp_m.unwrap_or(0.0) / GRU_PER_M;
            let disp_raw = a.disp_max_m.unwrap_or(0.0) / GRU_PER_M;
            let stick = ((n - 1) as f64) * dt * v_mps;
            let low = aname.to_ascii_lowercase();
            let mut method = if u
                .strategies
                .iter()
                .any(|s| s == "DiveBombAttackStrategyDescriptor")
            {
                "dive"
            } else {
                "level"
            };
            if low.contains("kmgu") || low.contains("mw1") {
                method = "dispenser";
            } else if ["gbu", "kab", "bgl", "cpu", "guided", "walleye"]
                .iter()
                .any(|k| low.contains(k))
            {
                method = "lgb";
            }
            air_units.insert(unit.clone());
            air_rows.push(json!({
                "unit": unit,
                "name": uname,
                "country": ucountry,
                "ammo": aname,
                "arme": a.arme,
                "arme_cn": arme_cn(&a.family),
                "n": n,
                "bays": bay_n,
                "total_n": n * bay_n,
                "v": speed_kmph.round_ties_even(),
                "dt": dt,
                "alt": u.altitude_gru.map(|x| x.round_ties_even()),
                "spacing_m": round_n(dt * v_mps, 1),
                "stick_m": round_n(stick, 1),
                "r": round_n(r_phys, 1),
                "dmg": a.dmg,
                "rs": round_n(r_supp, 1),
                "supp": a.supp,
                "cover": round_n(stick + 2.0 * r_phys, 1),
                "disp": round_n(disp_raw, 1),
                "width": round_n(2.0 * (disp_raw + r_phys), 1),
                "min_range_m": a.rng_min_m.unwrap_or(0.0),
                "max_range_m": a.rng_m,
                "method": method,
                "strategies": u.strategies.join("|"),
                "travel_s": u.travel_s.unwrap_or(11.0),
                "agility_r_m": u.agility_r_m.unwrap_or(1100.0),
                "ignore_cover": matches!(
                    a.family.as_str(),
                    "thermobarique" | "bombe" | "he_cluster" | "clu_sol_ap" | "cluster"
                ),
                "fire": a.fire,
                "fire_prob": a.fire_prob,
                "hit_prob": if method == "lgb" { round_n(a.hit_mod, 2) } else { 0.0 },
                "force_top": a.force_top,
                "div_cap": div_caps.get(unit).copied(),
                "cost": ucost,
                "max_guns": div_caps.get(unit).copied(),
            }));
        }
    }
    air_rows.sort_by(|a, b| {
        let ord = |v: &Value| match v["method"].as_str().unwrap_or("") {
            "level" => 0,
            "dive" => 1,
            "dispenser" => 2,
            _ => 3,
        };
        ord(a)
            .cmp(&ord(b))
            .then_with(|| {
                b["n"]
                    .as_i64()
                    .unwrap_or(0)
                    .cmp(&a["n"].as_i64().unwrap_or(0))
            })
            .then_with(|| {
                a["name"]
                    .as_str()
                    .unwrap_or("")
                    .cmp(b["name"].as_str().unwrap_or(""))
            })
    });

    // 2) artillery.json
    let mut arty_rows = Vec::new();
    let mut arty_groups = HashSet::new();
    for (unit, u) in &units {
        if u.weapons.is_empty() || air_units.contains(unit) || u.altitude_gru.unwrap_or(0.0) > 10.0
        {
            continue;
        }
        let mut seen_ammo = HashSet::new();
        let meta = unit_meta
            .get(unit)
            .cloned()
            .unwrap_or_else(|| SharedUnitMeta {
                id: String::new(),
                name: unit.clone(),
                country: u.country.clone(),
                cost: 0,
            });
        let uname = meta.name;
        let ucountry = meta.country;
        let ucost = meta.cost;
        for wref in &u.weapons {
            let Some(w) = weapons.get(wref) else { continue };
            for m in &w.mounted {
                if !seen_ammo.insert(m.ammo.clone()) {
                    continue;
                }
                let Some(a) = ammo.get(&m.ammo) else { continue };
                if is_bomb_ammo(&m.ammo, &a.dmg_type) {
                    continue;
                }
                let low = m.ammo.to_ascii_lowercase();
                if [
                    "ammo_autocanon",
                    "ammo_canon",
                    "ammo_mg",
                    "ammo_rocketinf",
                    "ammo_grenade",
                    "ammo_smoke",
                ]
                .iter()
                .any(|p| low.starts_with(p))
                    || low.ends_with("_smoke")
                    || low.ends_with("_fumigene")
                {
                    continue;
                }
                if !a.indirect && a.r_phys_m.unwrap_or(0.0) < 50.0 {
                    continue;
                }
                let (Some(rng_m), Some(r_phys_m)) = (a.rng_m, a.r_phys_m) else {
                    continue;
                };
                if rng_m < 800.0 {
                    continue;
                }
                let salves_n = w.salves.get(m.box_idx).copied().unwrap_or(1);
                let has_radio = u.tags.contains("Radio");
                arty_groups.insert(unit.clone());
                arty_rows.push(json!({
                    "unit": unit,
                    "name": uname,
                    "country": ucountry,
                    "ammo": m.ammo,
                    "weapon": wref,
                    "arme": a.arme,
                    "arme_cn": arme_cn(&a.family),
                    "force_top": a.force_top,
                    "is_guided": low.contains("guided"),
                    "aim_s": a.aim_s,
                    "deploy_s": if a.has_deploy { u.deploy_s.unwrap_or(0.0) } else { 0.0 },
                    "has_radio": has_radio,
                    "corr_mult": if has_radio { a.corr_mult.unwrap_or(1.0) } else { 1.0 },
                    "is_reservist": u.is_reservist,
                    "shots": a.shots,
                    "salves": salves_n,
                    "total_ammo": a.shots.max(1) * salves_n,
                    "shot_gap_s": a.dt,
                    "salvo_cycle_s": a.salvo_gap_s,
                    "speed": a.proj_speed,
                    "range_m": rng_m,
                    "min_range_m": a.rng_min_m.unwrap_or(0.0),
                    "splash_r_m": r_phys_m,
                    "dmg": a.dmg,
                    "supp_r_m": a.r_supp_m,
                    "supp": a.supp,
                    "disp_min_m": a.disp_min_m.unwrap_or(0.0),
                    "disp_max_m": a.disp_max_m.unwrap_or(0.0),
                    "fire": a.fire,
                    "fire_prob": a.fire_prob,
                    "xp_pack": u.xp_pack,
                    "legacy_scope": u.xp_pack.as_deref().is_some_and(|x| x.ends_with("XP_pack_artillery")),
                    "div_cap": div_caps.get(unit).copied(),
                    "cost": ucost,
                    "max_guns": div_caps.get(unit).copied(),
                    "flight_s_at_max": a.proj_speed.filter(|&s| s > 0.0).map(|s| round_n(rng_m / s, 2)),
                }));
            }
        }
    }
    arty_rows.sort_by(|a, b| {
        a["unit"]
            .as_str()
            .unwrap_or("")
            .cmp(b["unit"].as_str().unwrap_or(""))
            .then_with(|| {
                let ra = a["range_m"].as_f64().unwrap_or(0.0);
                let rb = b["range_m"].as_f64().unwrap_or(0.0);
                rb.partial_cmp(&ra).unwrap_or(std::cmp::Ordering::Equal)
            })
    });

    // 3) napalm_weapons.json
    let mut burn_entries = Vec::new();
    for (unit, u) in &units {
        let mut seen = HashSet::new();
        let meta = unit_meta
            .get(unit)
            .cloned()
            .unwrap_or_else(|| SharedUnitMeta {
                id: String::new(),
                name: unit.clone(),
                country: u.country.clone(),
                cost: 0,
            });
        let uname = meta.name;
        let ucountry = meta.country;
        let ucost = meta.cost;
        for wref in &u.weapons {
            let Some(w) = weapons.get(wref) else { continue };
            for m in &w.mounted {
                if !seen.insert(m.ammo.clone()) {
                    continue;
                }
                let Some(a) = ammo.get(&m.ammo) else { continue };
                let low = m.ammo.to_ascii_lowercase();
                let fire_tok = a.fire.as_deref().unwrap_or("");
                let hit = matches!(a.family.as_str(), "flamme" | "thermobarique")
                    || [
                        "napalm",
                        "nplm",
                        "fzab",
                        "incendiaire",
                        "thermobaric",
                        "rpo",
                        "molotov",
                    ]
                    .iter()
                    .any(|k| low.contains(k))
                    || fire_tok.starts_with("Descriptor_Fire_Napalm");
                if !hit {
                    continue;
                }
                let fire_short = fire_tok
                    .strip_prefix("Descriptor_Fire_")
                    .unwrap_or(fire_tok);
                let kind = if a.family == "thermobarique" {
                    "thermobaric"
                } else if matches!(fire_short, "NapalmLourd" | "NapalmSpecial" | "NapalmMoyen") {
                    "napalm"
                } else if fire_short == "NapalmLeger" {
                    "flamethrower"
                } else {
                    "burn"
                };
                let burn_obj = fire_descs.and_then(|m| m.get(fire_tok)).map(|fd| {
                    json!({
                        "dps": fd["burn_dps"],
                        "supp_per_s": fd["burn_supp_per_s"],
                        "ttl_s": fd["ttl_s"],
                        "radius_m": fd["radius_m"],
                        "total_damage_per_patch": fd["burn_total_damage"],
                        "total_supp_per_patch": fd["burn_total_supp"],
                    })
                });
                burn_entries.push(json!({
                    "unit": unit,
                    "name": uname,
                    "country": ucountry,
                    "ammo": m.ammo,
                    "family": a.family,
                    "kind": kind,
                    "arme": a.arme,
                    "indirect": a.indirect,
                    "dmg": a.dmg,
                    "supp": a.supp,
                    "r_m": a.r_phys_m,
                    "rs_m": a.r_supp_m,
                    "shots": a.shots,
                    "dt": a.dt,
                    "salvo_gap_s": a.salvo_gap_s,
                    "range_m": a.rng_m,
                    "aim_s": a.aim_s,
                    "proj_speed": a.proj_speed,
                    "fire": a.fire,
                    "fire_short": if fire_short.is_empty() { Value::Null } else { json!(fire_short) },
                    "fire_prob": a.fire_prob,
                    "burn": burn_obj,
                    "xp_pack": u.xp_pack,
                    "div_cap": div_caps.get(unit).copied(),
                    "cost": ucost,
                    "max_guns": div_caps.get(unit).copied(),
                }));
            }
        }
    }
    burn_entries.sort_by(|a, b| {
        let ia = if a["indirect"].as_bool() == Some(true) {
            0
        } else {
            1
        };
        let ib = if b["indirect"].as_bool() == Some(true) {
            0
        } else {
            1
        };
        ia.cmp(&ib).then_with(|| {
            let ra = a["r_m"].as_f64().unwrap_or(0.0);
            let rb = b["r_m"].as_f64().unwrap_or(0.0);
            rb.partial_cmp(&ra).unwrap_or(std::cmp::Ordering::Equal)
        })
    });

    // 4) damage_resistance.json
    let damage_res = parse_damage_resistance(
        ndfs.get("DamageResistance.ndf")
            .map(String::as_str)
            .unwrap_or(""),
        rev,
    );

    // 5) terrains_and_constants.json
    let terrains = parse_terrains(ndfs.get("Terrains.ndf").map(String::as_str).unwrap_or(""));
    let terrain_speed_factors = parse_terrain_speed(
        ndfs.get("TerrainSpeedFactors.ndf")
            .map(String::as_str)
            .unwrap_or(""),
    );
    let constants = parse_constants(
        ndfs.get("GDConstants.ndf")
            .map(String::as_str)
            .unwrap_or(""),
    );
    let xp_meta = parse_xp_meta(&ndfs);
    let divisions = parse_divisions(
        ndfs.get("DivisionRules.ndf")
            .map(String::as_str)
            .unwrap_or(""),
        &args.shared_dir,
    );
    let max_stun_map = parse_max_stun_map(
        ndfs.get("DamageModules.ndf")
            .map(String::as_str)
            .unwrap_or(""),
    );
    let stun_pack_val = parse_stun_pack_val(
        ndfs.get("DamageLevels.ndf")
            .map(String::as_str)
            .unwrap_or(""),
    );
    let base_vet_map = parse_base_vet_map(
        ndfs.get("DivisionRules.ndf")
            .map(String::as_str)
            .unwrap_or(""),
        &args.shared_dir,
    );
    let arty_mobility_map = build_arty_mobility(&arty_rows, &units, &max_stun_map, &stun_pack_val);
    let arty_mobility_len = arty_mobility_map.len();
    let mut arty_mobility_obj = Map::new();
    for (k, v) in arty_mobility_map {
        arty_mobility_obj.insert(k, v);
    }
    let targets_rows = build_targets(
        &units,
        &unit_meta,
        &base_vet_map,
        &max_stun_map,
        &stun_pack_val,
    );
    let targets_len = targets_rows.len();
    let xp_meta_standalone = json!({
        "const": xp_meta["const"].clone(),
        "packs": xp_meta["packs"].clone(),
        "mp": xp_meta["mp"].clone(),
        "resolute": xp_meta["resolute"].clone(),
    });
    let mut unit_index = Map::new();
    for (k, v) in &units {
        let meta = unit_meta.get(k);
        unit_index.insert(
            k.clone(),
            json!({
                "name": meta.map(|m| m.name.as_str()),
                "country": meta.map(|m| m.country.as_str()),
                "xp_pack": v.xp_pack,
                "div_cap": div_caps.get(k).copied(),
            }),
        );
    }
    let tc_val = json!({
        "revision": rev,
        "terrains": terrains,
        "terrain_speed_factors": terrain_speed_factors,
        "constants": constants,
        "xp_meta": xp_meta.clone(),
        "divisions": divisions,
        "unit_index": unit_index,
    });

    let arty_val = json!({
        "revision": rev,
        "groups": arty_groups.len(),
        "rows": arty_rows,
    });
    let air_val = json!({
        "revision": rev,
        "groups": air_units.len(),
        "rows": air_rows,
    });
    let burn_val = json!({
        "revision": rev,
        "entries": burn_entries,
    });

    fs::create_dir_all(&args.out_dir).map_err(|e| e.to_string())?;
    let outputs: Vec<(&str, Value)> = vec![
        ("artillery.json", arty_val.clone()),
        ("aircraft_bombs.json", air_val.clone()),
        ("fire_specs.json", fire_specs.clone()),
        ("napalm_weapons.json", burn_val.clone()),
        ("damage_resistance.json", damage_res),
        ("terrains_and_constants.json", tc_val),
        ("arty_mobility.json", Value::Object(arty_mobility_obj)),
        ("targets.json", Value::Array(targets_rows)),
        ("xp_meta.json", xp_meta_standalone),
    ];
    let mut files_meta = Map::new();
    for (name, val) in &outputs {
        let p = args.out_dir.join(name);
        let bytes = serde_json::to_vec_pretty(val).map_err(|e| e.to_string())?;
        write_bytes_atomic(&p, &bytes)?;
        files_meta.insert(
            (*name).to_string(),
            json!({
                "sha256": sha256_file_hex(&p)?,
                "size_bytes": bytes.len(),
            }),
        );
    }

    let manifest = json!({
        "revision": rev,
        "generated_at": Utc::now().to_rfc3339(),
        "source_zip": args.zip_path.to_string_lossy(),
        "gru_per_meter": GRU_PER_M,
        "counts": {
            "artillery_rows": arty_val["rows"].as_array().map_or(0, Vec::len),
            "aircraft_rows": air_val["rows"].as_array().map_or(0, Vec::len),
            "burn_rows": burn_val["entries"].as_array().map_or(0, Vec::len),
            "fire_descriptors": fire_specs["descriptors"].as_object().map_or(0, Map::len),
            "terrain": terrains.len(),
            "arty_mobility_units": arty_mobility_len,
            "targets_count": targets_len,
            "xp_packs": xp_meta["packs"].as_object().map_or(0, Map::len),
        },
        "files": files_meta,
    });
    write_bytes_atomic(
        &args.out_dir.join("manifest.json"),
        &serde_json::to_vec_pretty(&manifest).map_err(|e| e.to_string())?,
    )?;

    println!(
        "[export] 战术数值导出完成 (r{rev}, 耗时 {:.2}s)：火炮 {} 行，航弹 {} 行，火焰 {} 种，燃烧武器 {} 行，地形 {} 个，火炮机动 {} 个，地面目标 {} 个",
        t0.elapsed().as_secs_f64(),
        manifest["counts"]["artillery_rows"],
        manifest["counts"]["aircraft_rows"],
        manifest["counts"]["fire_descriptors"],
        manifest["counts"]["burn_rows"],
        manifest["counts"]["terrain"],
        arty_mobility_len,
        targets_len,
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arty_mobility_extracts_tracked_and_towable_without_cost() {
        let ndf = r#"
Descriptor_Unit_TRACK_UNIT is TDescriptor_Unit(
    MotherCountry = 'USSR'
    UnitMovingType = EUnitMovingType/Track
    MaxSpeedInKmph = 60
    SpeedBonusFactorOnRoad = 1.5
    DisplayRoadSpeedInKmph = 72
    TimeForWeaponPacking = 2.5
    TimeForWeaponDeployment = 3.0
    MaxAccelerationGRU = 6
    MaxDecelerationGRU = 10
    MaxPhysicalDamages = 100
    ResistanceTop = TResistanceTypeRTTI(Family = ResistanceFamily_vehicule Index = 1)
    MaxStunDamages = ~/GroundUnit_MaxStunDamages
    StunDamageLevelsPack = ~/DamageLevelsPackDescriptor_stun
    IsTowable = False
)
Descriptor_Unit_FOOT_TOW is TDescriptor_Unit(
    UnitMovingType = EUnitMovingType/Infantry
    MaxSpeedInKmph = 10
    SpeedBonusFactorOnRoad = 1.0
)
Descriptor_Unit_SMOKE_ONLY is TDescriptor_Unit(
    UnitMovingType = EUnitMovingType/Track
    MaxSpeedInKmph = 55
)
"#;
        let units = parse_units(ndf);
        let max_stun_map = parse_max_stun_map("GroundUnit_MaxStunDamages is 400\n");
        let stun_pack_val = parse_stun_pack_val(
            "export DamageLevelsPackDescriptor_stun is TDamageLevelsPackDescriptor(\n    Value = 0.0\n    Value = 0.6\n)\n",
        );
        let arty_rows = vec![
            json!({"unit": "TRACK_UNIT", "ammo": "Ammo_Howz", "splash_r_m": 25.0}),
            json!({"unit": "FOOT_TOW", "ammo": "Ammo_Mortar", "splash_r_m": 20.0}),
            json!({"unit": "SMOKE_ONLY", "ammo": "Ammo_Smoke_Shell", "splash_r_m": 30.0}),
            json!({"unit": "TRACK_UNIT", "ammo": "Ammo_Low", "splash_r_m": 19.9}),
        ];
        let mob = build_arty_mobility(&arty_rows, &units, &max_stun_map, &stun_pack_val);
        let keys: Vec<&str> = mob.keys().map(String::as_str).collect();
        assert_eq!(keys, vec!["FOOT_TOW", "TRACK_UNIT"]);

        let track = &mob["TRACK_UNIT"];
        assert_eq!(track.as_object().unwrap().len(), 16);
        assert_eq!(track["move_type"].as_str(), Some("tracked"));
        assert_eq!(track["offroad_kmph"].as_f64(), Some(60.0));
        assert_eq!(track["road_factor"].as_f64(), Some(1.5));
        assert_eq!(track["road_kmph"].as_f64(), Some(72.0));
        assert_eq!(track["true_road_kmph"].as_f64(), Some(90.0));
        assert_eq!(track["pack_s"].as_f64(), Some(2.5));
        assert_eq!(track["deploy_s"].as_f64(), Some(3.0));
        assert_eq!(track["accel_gru"].as_f64(), Some(6.0));
        assert_eq!(track["decel_gru"].as_f64(), Some(10.0));
        assert_eq!(track["hp"].as_f64(), Some(100.0));
        assert_eq!(track["arm_top"].as_str(), Some("v1"));
        assert_eq!(track["arm_front"].as_str(), Some("v1"));
        assert_eq!(track["is_towable"].as_bool(), Some(false));
        assert_eq!(track["stun_thr"].as_i64(), Some(240));
        assert!(!track.to_string().contains("\"cost\""));

        let foot = &mob["FOOT_TOW"];
        assert_eq!(foot.as_object().unwrap().len(), 16);
        assert_eq!(foot["move_type"].as_str(), Some("foot"));
        assert_eq!(foot["is_towable"].as_bool(), Some(true));
        assert_eq!(foot["offroad_kmph"].as_f64(), Some(10.0));
        assert_eq!(foot["road_kmph"].as_f64(), Some(8.0));
        assert_eq!(foot["true_road_kmph"].as_f64(), Some(0.0));
        assert_eq!(foot["stun_thr"].as_i64(), Some(300));
        assert!(!foot.to_string().contains("\"cost\""));
    }

    #[test]
    fn targets_builds_14_tuple_and_excludes_planes_without_cost() {
        let ndf = r#"
Descriptor_Unit_GROUND_TARGET is TDescriptor_Unit(
    MotherCountry = 'USA'
    FactoryType = Factory/Tank
    MaxPhysicalDamages = 120
    ResistanceTop = TResistanceTypeRTTI(Family = ResistanceFamily_vehicule Index = 1)
    ResistanceFront = TResistanceTypeRTTI(Family = ResistanceFamily_blindage Index = 5)
    ResistanceSides = TResistanceTypeRTTI(Family = ResistanceFamily_blindage Index = 3)
    ResistanceRear = TResistanceTypeRTTI(Family = ResistanceFamily_vehicule Index = 2)
    ExperienceLevelsPackDescriptor = ~/ExperienceLevelsPackDescriptor_XP_pack_artillery
    Capacite_resolute = True
)
Descriptor_Unit_PLANE_TARGET is TDescriptor_Unit(
    FactoryType = Factory/Planes
    ResistanceFamily_avion = True
    MaxPhysicalDamages = 80
    ResistanceTop = TResistanceTypeRTTI(Family = ResistanceFamily_helico Index = 1)
    Capacite_gunship_plane = True
)
Descriptor_Unit_NO_HP is TDescriptor_Unit(
    ResistanceTop = TResistanceTypeRTTI(Family = ResistanceFamily_vehicule Index = 1)
)
"#;
        let units = parse_units(ndf);
        let mut unit_meta = HashMap::new();
        unit_meta.insert(
            "GROUND_TARGET".to_string(),
            SharedUnitMeta {
                id: "777".to_string(),
                name: "Ground Display".to_string(),
                country: "USA".to_string(),
                cost: 0,
            },
        );
        let mut base_vet_map = HashMap::new();
        base_vet_map.insert("GROUND_TARGET".to_string(), 2);
        let max_stun_map = HashMap::new();
        let stun_pack_val = HashMap::new();
        let targets = build_targets(
            &units,
            &unit_meta,
            &base_vet_map,
            &max_stun_map,
            &stun_pack_val,
        );
        assert_eq!(targets.len(), 1);
        let arr = targets[0].as_array().unwrap();
        assert_eq!(arr.len(), 14);
        assert_eq!(arr[0].as_str(), Some("GROUND_TARGET"));
        assert_eq!(arr[1].as_f64(), Some(120.0));
        assert_eq!(arr[2].as_str(), Some("v1"));
        assert_eq!(arr[3].as_str(), Some("Tank"));
        assert_eq!(arr[4].as_str(), Some("Ground Display"));
        assert_eq!(arr[5].as_str(), Some("USA"));
        assert_eq!(arr[6].as_str(), Some("777"));
        assert_eq!(arr[7].as_str(), Some("b5"));
        assert_eq!(arr[8].as_str(), Some("b3"));
        assert_eq!(arr[9].as_str(), Some("v2"));
        assert_eq!(arr[10].as_i64(), Some(2));
        assert_eq!(arr[11].as_str(), Some("arty"));
        assert_eq!(arr[12].as_i64(), Some(300));
        assert_eq!(arr[13].as_i64(), Some(1));
        let serialized = serde_json::to_string(&targets).unwrap();
        assert!(!serialized.contains("\"cost\""));
        assert!(!serialized.contains("PLANE_TARGET"));
    }

    #[test]
    fn base_vet_prefers_direct_over_transport_and_tiebreaks_higher() {
        let base = std::env::temp_dir().join(format!(
            "warno_base_vet_test_{}_{}",
            std::process::id(),
            line!()
        ));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&base).unwrap();
        fs::write(
            base.join("divisions.json"),
            r#"[{"cfg":"DIV1","playable":true},{"cfg":"DIV2","playable":false}]"#,
        )
        .unwrap();
        let dr = r#"
Descriptor_Deck_Division_DIV1_Rule is TDeckDivisionRule(
    TDeckUniteRule(
        UnitDescriptor = $/GFX/Unit/Descriptor_Unit_A
        NumberOfUnitInPackXPMultiplier = [0.0, 2.0, 1.0]
        AvailableTransportList = [$/GFX/Unit/Descriptor_Unit_T1, $/GFX/Unit/Descriptor_Unit_T2]
    )
    TDeckUniteRule(
        UnitDescriptor = $/GFX/Unit/Descriptor_Unit_B
        NumberOfUnitInPackXPMultiplier = [1.0, 1.0, 1.0]
        AvailableTransportList = [$/GFX/Unit/Descriptor_Unit_T1, $/GFX/Unit/Descriptor_Unit_A]
    )
    TDeckUniteRule(
        UnitDescriptor = $/GFX/Unit/Descriptor_Unit_C
        NumberOfUnitInPackXPMultiplier = [1.0, 0.0, 0.0]
    )
    TDeckUniteRule(
        UnitDescriptor = $/GFX/Unit/Descriptor_Unit_C
        NumberOfUnitInPackXPMultiplier = [0.0, 0.0, 1.0]
    )
)
Descriptor_Deck_Division_DIV2_Rule is TDeckDivisionRule(
    TDeckUniteRule(
        UnitDescriptor = $/GFX/Unit/Descriptor_Unit_SKIPPED
        NumberOfUnitInPackXPMultiplier = [1.0]
    )
)
"#;
        let map = parse_base_vet_map(dr, &base);
        assert_eq!(map.get("A"), Some(&1));
        assert_eq!(map.get("B"), Some(&0));
        assert_eq!(map.get("C"), Some(&2));
        assert_eq!(map.get("T1"), Some(&1));
        assert_eq!(map.get("T2"), Some(&1));
        assert!(!map.contains_key("SKIPPED"));
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn xp_meta_standalone_and_aircraft_new_fields() {
        let xp_meta = parse_xp_meta(&HashMap::new());
        let standalone = json!({
            "const": xp_meta["const"].clone(),
            "packs": xp_meta["packs"].clone(),
            "mp": xp_meta["mp"].clone(),
            "resolute": xp_meta["resolute"].clone(),
        });
        let obj = standalone.as_object().unwrap();
        assert_eq!(obj.len(), 4);
        for key in ["const", "packs", "mp", "resolute"] {
            assert!(obj.contains_key(key));
        }
        assert!(!standalone.to_string().contains("\"cost\""));

        let ndf = r#"
Descriptor_Unit_JET is TDescriptor_Unit(
    MotherCountry = 'USA'
    FactoryType = Factory/Planes
    ResistanceFamily_avion = True
    MaxSpeedInKmph = 900
    AltitudeGRU = 500
    TravelDuration = 12.5
    AgilityRadiusGRU = 1500
)
"#;
        let units = parse_units(ndf);
        let jet = &units["JET"];
        assert_eq!(jet.travel_s, Some(12.5));
        assert_eq!(jet.agility_r_m, Some(1500.0));
        assert!(jet.is_plane);
        assert_eq!(
            res_code("ResistanceFamily_helico", 2).as_deref(),
            Some("h2")
        );
        assert_eq!(
            parse_res_opt(
                "ResistanceTop = TResistanceTypeRTTI(Family = ResistanceFamily_blindage Index = 7)",
                "ResistanceTop"
            )
            .as_deref(),
            Some("b7")
        );
        assert_eq!(
            line_num_re("\n    MaxSpeedInKmph = 900\n", "MaxSpeedInKmph"),
            Some(900.0)
        );
    }
}
