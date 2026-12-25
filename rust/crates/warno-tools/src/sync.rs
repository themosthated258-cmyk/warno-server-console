//! 12 核并发游戏数据提取、归档、`meta/` 与 `shared_export/` 生成及 `--push` 推送（对齐 `tools/sync_game_data.py`）。

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as B64;
use chrono::Utc;
use http_body_util::{BodyExt, Full};
use hyper::body::Bytes;
use hyper::{Method, Request};
use hyper_util::rt::TokioIo;
use indexmap::IndexMap;
use rayon::prelude::*;
use regex::Regex;
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock};
use std::time::Duration;
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;
use url::Url;

use crate::cndf::{AtlasSprite, parse_atlas_bytes};
use crate::edat::Edat;
use crate::ndf::{
    ExtractedDivision, ExtractedGameData, ExtractedUnit, assignment, extract_core_game_data,
    parse_blocks, strip_comments, unquote,
};
use crate::sources::{
    BASE_NDF_FILES, MapEntry, PackageSet, detect_revision_from_exe, extract_maps,
    read_dic_from_packages, read_ndfs_from_zip, sha256_file_hex, sha256_hex,
};
use crate::tgv::{decode_tgv, encode_webp, write_bytes_atomic};

static PUSH_PATH_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(?:meta/[A-Za-z0-9_.-]+\.json|data/maps_pool\.json|images/(?:units|divisions)/[A-Za-z0-9_.-]+\.webp)$")
        .expect("push path re")
});

#[allow(dead_code)]
#[derive(Debug, Clone)]
pub struct SyncArgs {
    pub game_dir: PathBuf,
    pub out_root: PathBuf,
    pub local_only: bool,
    pub push_url: String,
    pub push_only: bool,
    pub user: String,
    pub password: String,
    pub full: bool,
    pub skip_images: bool,
    pub no_archive: bool,
    pub check_only: bool,
    pub existing_meta: Option<PathBuf>,
}

fn load_existing_div_zh(meta_dir: &Path) -> HashMap<String, (String, String)> {
    let mut out = HashMap::new();
    let path = meta_dir.join("div_packs.json");
    let Ok(raw) = fs::read_to_string(path) else {
        return out;
    };
    let Ok(Value::Object(map)) = serde_json::from_str::<Value>(&raw) else {
        return out;
    };
    for (did, info) in map {
        let Some(obj) = info.as_object() else {
            continue;
        };
        let zh = obj
            .get("zh")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string();
        if zh.is_empty() {
            continue;
        }
        let name = obj
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        out.insert(did, (name, zh));
    }
    out
}

fn button_mapping(
    ndf_texts: &HashMap<String, String>,
) -> (HashMap<String, String>, HashMap<String, String>) {
    let mut unit_to_btn = HashMap::new();
    let exp_re = Regex::new(r"(?m)^export (Descriptor_Unit_\w+) is ").expect("exp re");
    let btn_re = Regex::new(r"ButtonTexture\s*=\s*'(\w+)'").expect("btn re");
    for fname in ["TacticalUnits.ndf", "BuildingDescriptors.ndf"] {
        let Some(text) = ndf_texts.get(fname) else {
            continue;
        };
        let matches: Vec<_> = exp_re.captures_iter(text).collect();
        for i in 0..matches.len() {
            let desc = matches[i][1].to_string();
            let start = matches[i].get(0).expect("0").end();
            let end = matches
                .get(i + 1)
                .map(|m| m.get(0).expect("0").start())
                .unwrap_or(text.len());
            let btns: Vec<_> = btn_re.captures_iter(&text[start..end]).collect();
            if btns.len() == 1 {
                unit_to_btn.insert(desc, btns[0][1].to_string());
            }
        }
    }

    let mut btn_to_file = HashMap::new();
    if let Some(bt_text) = ndf_texts.get("ButtonTexturesUnites.ndf") {
        let re = Regex::new(r#"\("(Texture_Button_Unit_\w+)"[\s\S]*?FileName\s*=\s*"([^"]+)""#)
            .expect("bt re");
        for caps in re.captures_iter(bt_text) {
            btn_to_file.insert(caps[1].to_string(), caps[2].to_string());
        }
    }
    (unit_to_btn, btn_to_file)
}

fn division_emblems(
    ndf_texts: &HashMap<String, String>,
) -> (HashMap<String, String>, HashMap<String, String>) {
    let mut emblems = HashMap::new();
    if let Some(tex_text) = ndf_texts.get("DivisionTextures.ndf") {
        let re = Regex::new(
            r#"(Texture_Division_Emblem_\w+)\s+is\s+TUIResourceTexture\s*\(\s*FileName\s*=\s*"([^"]+)""#,
        )
        .expect("emblem re");
        for caps in re.captures_iter(tex_text) {
            emblems.insert(caps[1].to_string(), caps[2].to_string());
        }
    }
    let mut div_to_tok = HashMap::new();
    if let Some(div_text) = ndf_texts.get("Divisions.ndf") {
        let clean = strip_comments(div_text);
        if let Ok(blocks) = parse_blocks(&clean, "TDeckDivisionDescriptor", true) {
            for (desc, body) in blocks {
                if let Some(tok) = assignment(&body, "EmblemTexture") {
                    div_to_tok.insert(desc, unquote(&tok));
                }
            }
        }
    }
    (emblems, div_to_tok)
}

fn tgv_name(res: &str, prefix: &str, dir_prefix: &str) -> Result<String, String> {
    let stripped = res
        .strip_prefix(prefix)
        .and_then(|s| s.strip_suffix(".png"))
        .ok_or_else(|| format!("不支持的纹理路径: {res}"))?;
    Ok(format!("{dir_prefix}{stripped}.tgv"))
}

fn build_atlas_index(packages: &PackageSet) -> Result<HashMap<String, AtlasSprite>, String> {
    let re = Regex::new(r"^PC/Atlas/UnitIcons-[^/]+/TextureSmall\.atlas$").expect("atlas re");
    let entries: Vec<String> = packages
        .names("ZZ_1")
        .into_iter()
        .filter(|n| re.is_match(n))
        .collect();
    let mut index: HashMap<String, AtlasSprite> = HashMap::new();
    for entry in entries {
        let (rev, bytes) = packages.read("ZZ_1", &entry)?;
        let sprites = parse_atlas_bytes(&bytes, rev)?;
        for sp in sprites {
            match index.get(&sp.name) {
                Some(prev) if prev.revision > sp.revision => {}
                _ => {
                    index.insert(sp.name.clone(), sp);
                }
            }
        }
    }
    Ok(index)
}

fn extract_webp_parallel(
    packages: &PackageSet,
    ndf_texts: &HashMap<String, String>,
    data: &ExtractedGameData,
    images_dir: &Path,
) -> Result<(usize, usize, Vec<Value>), String> {
    let units_dir = images_dir.join("units");
    let divs_dir = images_dir.join("divisions");
    fs::create_dir_all(&units_dir).map_err(|e| e.to_string())?;
    fs::create_dir_all(&divs_dir).map_err(|e| e.to_string())?;

    let (unit_to_btn, btn_to_file) = button_mapping(ndf_texts);
    let (emblems, div_to_tok) = division_emblems(ndf_texts);
    let atlas_idx = build_atlas_index(packages)?;

    let mut sheet_jobs: HashMap<String, Vec<(u32, AtlasSprite)>> = HashMap::new();
    let mut missing_units = Vec::new();
    for u in &data.units {
        let btn = unit_to_btn.get(&u.descriptor_name);
        let res = btn.and_then(|b| btn_to_file.get(b));
        let sp = res.and_then(|r| atlas_idx.get(r));
        if let Some(s) = sp {
            let sheet = tgv_name(&s.tex, "ZZ:/", "")?;
            sheet_jobs.entry(sheet).or_default().push((u.id, s.clone()));
        } else {
            missing_units.push(json!({
                "id": u.id,
                "descriptor": u.descriptor_name,
                "name": u.name,
            }));
        }
    }

    // 读取所有 sheet.tgv（主线程顺序读取 EDAT），然后 12 核 rayon 并发裁剪 + 缩放 + WebP 编码
    type SheetJob = (Vec<u8>, Vec<(u32, AtlasSprite)>);
    let mut loaded_sheets: Vec<SheetJob> = Vec::with_capacity(sheet_jobs.len());
    let mut sheet_keys: Vec<String> = sheet_jobs.keys().cloned().collect();
    sheet_keys.sort();
    for k in sheet_keys {
        let (_, bytes) = packages.read("ZZ_2", &k)?;
        let items = sheet_jobs.remove(&k).expect("items");
        loaded_sheets.push((bytes, items));
    }

    let unit_results: Result<Vec<usize>, String> = loaded_sheets
        .par_iter()
        .map(|(tgv_bytes, items)| {
            let sheet_img = decode_tgv(tgv_bytes)?;
            let sw = sheet_img.width() as f32;
            let sh = sheet_img.height() as f32;
            let mut count = 0usize;
            for (uid, sp) in items {
                let (mut x, mut y) = (sp.x, sp.y);
                if sp.normalized {
                    x *= sw;
                    y *= sh;
                }
                let cx = x.round().max(0.0) as u32;
                let cy = y.round().max(0.0) as u32;
                let cw = sp.w.round().max(1.0) as u32;
                let ch = sp.h.round().max(1.0) as u32;
                let crop = image::imageops::crop_imm(&sheet_img, cx, cy, cw, ch).to_image();
                let webp = encode_webp(&crop, 220, 112, 82.0)?;
                write_bytes_atomic(&units_dir.join(format!("{uid}.webp")), &webp)?;
                count += 1;
            }
            Ok(count)
        })
        .collect();
    let units_ok: usize = unit_results?.into_iter().sum();

    // 师徽 12 核并发 WebP 编码
    let mut emblem_jobs: HashMap<String, Vec<u32>> = HashMap::new();
    for dv in &data.divisions {
        if !dv.playable {
            continue;
        }
        let tok = div_to_tok
            .get(&dv.descriptor)
            .map(String::as_str)
            .unwrap_or(dv.emblem_texture.as_str());
        let Some(res) = emblems.get(tok) else {
            continue;
        };
        let entry = tgv_name(res, "GameData:/", "PC/Texture/")?;
        emblem_jobs.entry(entry).or_default().push(dv.id);
    }
    let mut loaded_emblems = Vec::with_capacity(emblem_jobs.len());
    for (entry, dids) in emblem_jobs {
        let (_, bytes) = packages.read("ZZ_3", &entry)?;
        loaded_emblems.push((bytes, dids));
    }
    let emblem_results: Result<Vec<usize>, String> = loaded_emblems
        .par_iter()
        .map(|(tgv_bytes, dids)| {
            let img = decode_tgv(tgv_bytes)?;
            let webp = encode_webp(&img, 128, 128, 85.0)?;
            for did in dids {
                write_bytes_atomic(&divs_dir.join(format!("{did}.webp")), &webp)?;
            }
            Ok(dids.len())
        })
        .collect();
    let emblems_ok: usize = emblem_results?.into_iter().sum();

    Ok((units_ok, emblems_ok, missing_units))
}

fn build_meta_jsons(data: &ExtractedGameData, maps: &[MapEntry]) -> BTreeMap<String, Value> {
    let mut unit_names = Map::new();
    let mut unit_desc = Map::new();
    let mut unit_prices = Map::new();
    for u in &data.units {
        let id = u.id.to_string();
        unit_names.insert(id.clone(), json!(u.name));
        unit_desc.insert(id.clone(), json!(u.descriptor_name));
        let cat = u
            .factory_descriptor
            .strip_prefix("EFactory/")
            .unwrap_or(&u.factory_descriptor);
        unit_prices.insert(
            id,
            json!({
                "price": u.command_points,
                "cat": cat,
            }),
        );
    }

    let mut div_meta = Map::new();
    let mut div_packs = Map::new();
    for dv in &data.divisions {
        let id = dv.id.to_string();
        div_meta.insert(
            id.clone(),
            json!({
                "coal": dv.co,
                "playable": dv.playable,
            }),
        );
        if dv.playable {
            let mut packs_map = Map::new();
            for p in &dv.packs {
                let mut trans_ids: Vec<u32> = Vec::new();
                if p.available_without_transport {
                    trans_ids.push(0);
                }
                for t in &p.transports {
                    if let Some(&tid) = data.unit_ids_by_desc.get(t) {
                        trans_ids.push(tid);
                    }
                }
                let mut obj = Map::new();
                obj.insert("n".to_string(), json!(p.number_of_units_in_pack));
                obj.insert("mult".to_string(), json!(p.xp_mult));
                obj.insert("max_cards".to_string(), json!(p.number_of_cards));
                obj.insert("transports".to_string(), json!(trans_ids));
                packs_map.insert(p.unit_descriptor.clone(), Value::Object(obj));
            }
            let costs_map: IndexMap<String, Vec<i64>> = dv.costs.clone();
            div_packs.insert(
                id,
                json!({
                    "packs": packs_map,
                    "costs": costs_map,
                    "max": dv.max_ap.unwrap_or(50),
                    "name": dv.name,
                    "zh": dv.zh,
                    "country": dv.country,
                }),
            );
        }
    }

    let maps_json = serde_json::to_value(maps).unwrap_or_else(|_| json!([]));
    let maps_pool = json!({
        "version": 1,
        "maps": maps_json,
    });

    let mut out = BTreeMap::new();
    out.insert(
        "meta/unit_names.json".to_string(),
        Value::Object(unit_names),
    );
    out.insert("meta/unit_desc.json".to_string(), Value::Object(unit_desc));
    out.insert(
        "meta/unit_prices.json".to_string(),
        Value::Object(unit_prices),
    );
    out.insert(
        "meta/divisions_meta.json".to_string(),
        Value::Object(div_meta),
    );
    out.insert("meta/div_packs.json".to_string(), Value::Object(div_packs));
    out.insert("meta/maps.json".to_string(), maps_json);
    out.insert("meta/maps_pool.json".to_string(), maps_pool.clone());
    out.insert("data/maps_pool.json".to_string(), maps_pool);
    out
}

fn build_shared_exports(
    data: &ExtractedGameData,
    maps: &[MapEntry],
    rev: u32,
    data_version: &str,
) -> (Value, Value, Value) {
    let units_arr: Vec<Value> = data
        .units
        .iter()
        .map(|u: &ExtractedUnit| {
            json!({
                "id": u.id,
                "name": u.name,
                "descriptorName": u.descriptor_name,
                "commandPoints": u.command_points,
                "factoryDescriptor": u.factory_descriptor,
                "country": u.country,
            })
        })
        .collect();
    let divs_arr: Vec<Value> = data
        .divisions
        .iter()
        .map(|d: &ExtractedDivision| {
            json!({
                "id": d.id,
                "descriptor": d.descriptor,
                "cfg": d.cfg,
                "name": d.name,
                "zh": d.zh,
                "alliance": d.alliance,
                "co": if d.co == 1 { "PACT" } else { "NATO" },
                "country": d.country,
                "playable": d.playable,
                "maxActivationPoints": d.max_ap.unwrap_or(0),
            })
        })
        .collect();
    let playable_cnt = data.divisions.iter().filter(|d| d.playable).count();
    let manifest = json!({
        "revision": rev,
        "data_version": data_version,
        "generated_at": Utc::now().to_rfc3339(),
        "units_count": data.units.len(),
        "divisions_count": data.divisions.len(),
        "playable_divisions_count": playable_cnt,
        "maps_count": maps.len(),
        "unit_images_dir": "web/images/units",
        "division_images_dir": "web/images/divisions",
    });
    (Value::Array(units_arr), Value::Array(divs_arr), manifest)
}

fn archive_game_sources(game_dir: &Path, out_root: &Path, rev: u32) -> Result<Value, String> {
    let arch_dir = out_root
        .join("data")
        .join("game_archives")
        .join(format!("r{rev}"));
    fs::create_dir_all(&arch_dir).map_err(|e| e.to_string())?;
    let base_src = game_dir.join("Mods").join("ModData").join("base.zip");
    if !base_src.is_file() {
        return Err(format!("缺少 base.zip: {}", base_src.display()));
    }
    let mut entries = Vec::new();
    for (src, fname) in [
        (base_src, "base.zip"),
        (game_dir.join("MAPS.txt"), "MAPS.txt"),
    ] {
        if !src.is_file() {
            continue;
        }
        let dst = arch_dir.join(fname);
        let src_sha = sha256_file_hex(&src)?.to_ascii_uppercase();
        let need_copy = if dst.is_file() {
            sha256_file_hex(&dst)
                .map(|s| s.to_ascii_uppercase() != src_sha)
                .unwrap_or(true)
        } else {
            true
        };
        if need_copy {
            fs::copy(&src, &dst).map_err(|e| e.to_string())?;
        }
        entries.push(format!("{src_sha}  {fname}"));
    }
    let sums_path = arch_dir.join("SHA256SUMS.txt");
    fs::write(&sums_path, format!("{}\n", entries.join("\n"))).map_err(|e| e.to_string())?;
    Ok(json!({ "ok": true, "dir": arch_dir.to_string_lossy(), "files": entries.len() }))
}

pub fn run_sync(args: SyncArgs) -> Result<(), String> {
    if args.check_only && !args.push_url.is_empty() {
        return Err("--check-only 与 --push 不能同时使用".to_string());
    }
    if args.push_only && args.push_url.is_empty() {
        return Err("--push-only 需要配合 --push <URL> 使用".to_string());
    }

    let t0 = std::time::Instant::now();
    let rev = detect_revision_from_exe(&args.game_dir)?;
    println!("[sync] 检测到 WARNO 版本：r{rev}");

    let packages = PackageSet::open(&args.game_dir, rev)?;
    let base_zip = args.game_dir.join("Mods").join("ModData").join("base.zip");
    let ndf_texts = read_ndfs_from_zip(&base_zip, BASE_NDF_FILES)?;
    let tx_path = args
        .game_dir
        .join("Data")
        .join("PC")
        .join(rev.to_string())
        .join("Transactions.dat");
    let tx = Edat::open(&tx_path)?;
    let unit_txn = tx.read_slice("NDF/GFX/Unit.txn")?;
    let div_txn = tx.read_slice("NDF/GFX/Division.txn")?;
    let us_dic = read_dic_from_packages(&packages, "UNITS-US.dic")?;
    let sc_dic = read_dic_from_packages(&packages, "UNITS-SC.dic")?;

    let mut game_data = extract_core_game_data(&ndf_texts, unit_txn, div_txn, &us_dic, &sc_dic)?;
    let existing_meta_dir = args
        .existing_meta
        .clone()
        .unwrap_or_else(|| args.out_root.join("meta"));
    let existing_div_zh = load_existing_div_zh(&existing_meta_dir);
    for dv in &mut game_data.divisions {
        if dv.playable
            && (dv.zh.is_empty() || dv.zh == dv.name)
            && let Some((old_name, old_zh)) = existing_div_zh.get(&dv.id.to_string())
            && !old_zh.is_empty()
            && (old_name.is_empty() || *old_name == dv.name)
        {
            dv.zh = old_zh.clone();
        }
        if dv.playable && dv.zh.is_empty() {
            dv.zh = dv.name.clone();
        }
    }
    let maps = extract_maps(&args.game_dir, &packages)?;
    let playable_cnt = game_data.divisions.iter().filter(|d| d.playable).count();
    println!(
        "[sync] 解析完成：{} 个单位，{} 个师（{} 个可玩师），{} 张地图（耗时 {:.2}s）",
        game_data.units.len(),
        game_data.divisions.len(),
        playable_cnt,
        maps.len(),
        t0.elapsed().as_secs_f64()
    );

    if args.check_only {
        println!("[sync] --check-only 模式，未写入任何文件。");
        return Ok(());
    }

    // 先生成临时 staging 文件并计算 data_version
    let meta_jsons = build_meta_jsons(&game_data, &maps);
    let mut files_sha: BTreeMap<String, String> = BTreeMap::new();
    let mut file_bytes_map: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    for (rel, val) in &meta_jsons {
        let b = serde_json::to_vec_pretty(val).map_err(|e| e.to_string())?;
        files_sha.insert(rel.clone(), sha256_hex(&b));
        file_bytes_map.insert(rel.clone(), b);
    }

    let mut missing_units = Vec::new();
    let mut unit_img_count = 0usize;
    let mut div_img_count = 0usize;
    if !args.skip_images {
        let img_t0 = std::time::Instant::now();
        let images_dir = args.out_root.join("web").join("images");
        let (u_ok, d_ok, miss) =
            extract_webp_parallel(&packages, &ndf_texts, &game_data, &images_dir)?;
        unit_img_count = u_ok;
        div_img_count = d_ok;
        missing_units = miss;
        println!(
            "[sync] 12 核并发生成 WebP 完成：单位卡 {u_ok} 张，师徽 {d_ok} 张，缺失 {} 张（耗时 {:.2}s）",
            missing_units.len(),
            img_t0.elapsed().as_secs_f64()
        );
    }

    // 计算确定性 data_version
    let mut ver_basis = String::new();
    for (k, h) in &files_sha {
        ver_basis.push_str(k);
        ver_basis.push(':');
        ver_basis.push_str(h);
        ver_basis.push('\n');
    }
    let ver_short = &sha256_hex(ver_basis.as_bytes())[..8];
    let data_version = format!("r{rev}-{ver_short}");

    let data_manifest = json!({
        "revision": rev,
        "data_version": data_version,
        "generated_at": Utc::now().to_rfc3339(),
        "counts": {
            "units": game_data.units.len(),
            "divisions": game_data.divisions.len(),
            "playable_divisions": playable_cnt,
            "maps": maps.len(),
            "unit_images": unit_img_count,
            "division_images": div_img_count,
        },
        "missing_unit_images": missing_units,
        "files": files_sha,
    });

    if !args.push_url.is_empty() {
        let rt = tokio::runtime::Runtime::new().map_err(|e| e.to_string())?;
        rt.block_on(push_to_server(
            &args.push_url,
            &args.user,
            &args.password,
            &data_version,
            args.full,
            &data_manifest,
            &file_bytes_map,
        ))?;
        if args.push_only {
            return Ok(());
        }
    }

    // 落盘 meta/*.json + data/maps_pool.json + meta/data_manifest.json
    for (rel, bytes) in &file_bytes_map {
        write_bytes_atomic(&args.out_root.join(rel), bytes)?;
    }
    write_bytes_atomic(
        &args.out_root.join("meta").join("data_manifest.json"),
        &serde_json::to_vec_pretty(&data_manifest).map_err(|e| e.to_string())?,
    )?;

    // 同步拷贝 agent/{divisions_meta.json, unit_names.json}
    for fn_name in ["divisions_meta.json", "unit_names.json"] {
        let rel = format!("meta/{fn_name}");
        if let Some(bytes) = file_bytes_map.get(&rel) {
            write_bytes_atomic(&args.out_root.join("agent").join(fn_name), bytes)?;
        }
    }

    // 导出 shared_export/
    let (units_val, divs_val, shared_manifest) =
        build_shared_exports(&game_data, &maps, rev, &data_version);
    let se_dir = args.out_root.join("data").join("shared_export");
    write_bytes_atomic(
        &se_dir.join("units.json"),
        &serde_json::to_vec_pretty(&units_val).map_err(|e| e.to_string())?,
    )?;
    write_bytes_atomic(
        &se_dir.join("divisions.json"),
        &serde_json::to_vec_pretty(&divs_val).map_err(|e| e.to_string())?,
    )?;
    write_bytes_atomic(
        &se_dir.join("manifest.json"),
        &serde_json::to_vec_pretty(&shared_manifest).map_err(|e| e.to_string())?,
    )?;

    if !args.no_archive {
        let arch = archive_game_sources(&args.game_dir, &args.out_root, rev)?;
        println!("[sync] 已归档源码：{arch}");
    }

    println!(
        "[sync] 全部完成！data_version={data_version}，总耗时 {:.2}s",
        t0.elapsed().as_secs_f64()
    );
    Ok(())
}

async fn http_json_call(
    base_url: &str,
    method: Method,
    path: &str,
    cookie: Option<&str>,
    body: Option<&Value>,
) -> Result<(u16, Option<String>, Value), String> {
    let parsed = Url::parse(base_url.trim()).map_err(|e| format!("非法 URL: {e}"))?;
    let is_https = parsed.scheme() == "https";
    let host = parsed.host_str().ok_or("URL 缺主机名")?.to_string();
    let port = parsed.port_or_known_default().ok_or("URL 缺端口")?;
    let addr = format!("{host}:{port}");
    let tcp = tokio::time::timeout(Duration::from_secs(30), TcpStream::connect(&addr))
        .await
        .map_err(|_| format!("连接超时: {addr}"))?
        .map_err(|e| e.to_string())?;
    let payload = body
        .map(|b| serde_json::to_vec(b).unwrap_or_default())
        .unwrap_or_default();
    let mut rb = Request::builder()
        .method(method)
        .uri(path)
        .header(
            "Host",
            if port == 80 || port == 443 {
                host.clone()
            } else {
                format!("{host}:{port}")
            },
        )
        .header("Connection", "close");
    if let Some(c) = cookie {
        rb = rb.header("Cookie", c);
    }
    if body.is_some() {
        rb = rb
            .header("Content-Type", "application/json")
            .header("Content-Length", payload.len().to_string());
    }
    let req = rb
        .body(Full::new(Bytes::from(payload)))
        .map_err(|e| e.to_string())?;

    let (status, set_cookie, raw_bytes) = if is_https {
        let root_store =
            rustls::RootCertStore::from_iter(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
        #[allow(deprecated)]
        let cfg = rustls::ClientConfig::builder()
            .with_root_certificates(root_store)
            .with_no_client_auth();
        let connector = TlsConnector::from(Arc::new(cfg));
        let sname = rustls::pki_types::ServerName::try_from(host)
            .map_err(|_| "非法 TLS 主机名".to_string())?;
        let stream = connector
            .connect(sname, tcp)
            .await
            .map_err(|e| e.to_string())?;
        let (mut sender, conn) = hyper::client::conn::http1::handshake(TokioIo::new(stream))
            .await
            .map_err(|e| e.to_string())?;
        tokio::spawn(async move {
            let _ = conn.await;
        });
        let resp = sender.send_request(req).await.map_err(|e| e.to_string())?;
        let st = resp.status().as_u16();
        let ck = resp
            .headers()
            .get("set-cookie")
            .and_then(|v| v.to_str().ok())
            .map(|s| s.split(';').next().unwrap_or(s).to_string());
        let b = resp
            .into_body()
            .collect()
            .await
            .map_err(|e| e.to_string())?
            .to_bytes();
        (st, ck, b)
    } else {
        let (mut sender, conn) = hyper::client::conn::http1::handshake(TokioIo::new(tcp))
            .await
            .map_err(|e| e.to_string())?;
        tokio::spawn(async move {
            let _ = conn.await;
        });
        let resp = sender.send_request(req).await.map_err(|e| e.to_string())?;
        let st = resp.status().as_u16();
        let ck = resp
            .headers()
            .get("set-cookie")
            .and_then(|v| v.to_str().ok())
            .map(|s| s.split(';').next().unwrap_or(s).to_string());
        let b = resp
            .into_body()
            .collect()
            .await
            .map_err(|e| e.to_string())?
            .to_bytes();
        (st, ck, b)
    };
    let val: Value = serde_json::from_slice(&raw_bytes).unwrap_or_else(|_| json!({}));
    Ok((status, set_cookie, val))
}

async fn push_to_server(
    url: &str,
    user: &str,
    password: &str,
    data_version: &str,
    full: bool,
    manifest: &Value,
    files: &BTreeMap<String, Vec<u8>>,
) -> Result<(), String> {
    let base = url.trim_end_matches('/');
    let (st, ck, val) = http_json_call(
        base,
        Method::POST,
        "/api/auth/login",
        None,
        Some(&json!({ "username": user, "password": password })),
    )
    .await?;
    if st != 200 {
        return Err(format!("登录远端控制台失败 HTTP {st}: {val}"));
    }
    let cookie = ck.ok_or("登录成功但未返回 Cookie")?;

    let (_, _, beg) = http_json_call(
        base,
        Method::POST,
        "/api/admin/data-sync",
        Some(&cookie),
        Some(&json!({ "action": "begin", "data_version": data_version, "full": full })),
    )
    .await?;
    let tx_id = beg
        .get("tx_id")
        .and_then(Value::as_str)
        .ok_or_else(|| format!("data-sync begin 失败: {beg}"))?
        .to_string();

    let mut batch = Vec::new();
    let mut batch_bytes = 0usize;
    for (rel, data) in files {
        if !PUSH_PATH_RE.is_match(rel) {
            continue;
        }
        batch.push(json!({
            "path": rel,
            "sha256": sha256_hex(data),
            "content_b64": B64.encode(data),
        }));
        batch_bytes += data.len();
        if batch.len() >= 40 || batch_bytes >= 3 * 1024 * 1024 {
            let (ust, _, uval) = http_json_call(
                base,
                Method::POST,
                "/api/admin/data-sync",
                Some(&cookie),
                Some(&json!({ "action": "upload", "tx_id": tx_id, "files": batch })),
            )
            .await?;
            if ust != 200 {
                return Err(format!("data-sync upload 失败 HTTP {ust}: {uval}"));
            }
            batch.clear();
            batch_bytes = 0;
        }
    }
    if !batch.is_empty() {
        let (ust, _, uval) = http_json_call(
            base,
            Method::POST,
            "/api/admin/data-sync",
            Some(&cookie),
            Some(&json!({ "action": "upload", "tx_id": tx_id, "files": batch })),
        )
        .await?;
        if ust != 200 {
            return Err(format!("data-sync upload 失败 HTTP {ust}: {uval}"));
        }
    }

    let (cst, _, cval) = http_json_call(
        base,
        Method::POST,
        "/api/admin/data-sync",
        Some(&cookie),
        Some(&json!({
            "action": "commit",
            "tx_id": tx_id,
            "data_version": data_version,
            "full": full,
            "manifest": manifest,
        })),
    )
    .await?;
    if cst != 200 {
        return Err(format!("data-sync commit 失败 HTTP {cst}: {cval}"));
    }
    println!("[sync] 远端推送成功：{cval}");
    Ok(())
}
