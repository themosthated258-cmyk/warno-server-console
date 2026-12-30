//! 云端数据包发布（生成标准 `manifest.json` + SHA-256 清单 + 发布文件，对接 GitHub Releases / R2 / `warno web` 一键拉取）。

use rayon::prelude::*;
use serde_json::{Value, json};
use std::fs;
use std::path::{Path, PathBuf};

use crate::sources::sha256_file_hex;
use crate::tgv::write_bytes_atomic;

#[derive(Debug, Clone)]
pub struct PublishArgs {
    pub source_root: PathBuf,
    pub out_dir: PathBuf,
    pub base_url: String,
    pub include_images: bool,
    pub include_tactical: bool,
    pub dry_run: bool,
}

const TACTICAL_EXPORT_FILES: &[&str] = &[
    "artillery.json",
    "aircraft_bombs.json",
    "fire_specs.json",
    "napalm_weapons.json",
    "damage_resistance.json",
    "terrains_and_constants.json",
    "arty_mobility.json",
    "targets.json",
    "xp_meta.json",
    "diff_summary.json",
    "manifest.json",
];

const SHARED_EXPORT_FILES: &[&str] = &["units.json", "divisions.json", "manifest.json"];

fn collect_files(root: &Path, sub: &Path, prefix: &str, out: &mut Vec<(String, PathBuf)>) {
    let Ok(rd) = fs::read_dir(sub) else { return };
    for ent in rd.flatten() {
        let p = ent.path();
        if p.is_file()
            && let Ok(rel) = p.strip_prefix(sub)
        {
            let name = rel.to_string_lossy().replace('\\', "/");
            out.push((format!("{prefix}/{name}"), p));
        }
    }
    let _ = root;
}

pub fn run_publish(args: PublishArgs) -> Result<(), String> {
    let mut items: Vec<(String, PathBuf)> = Vec::new();
    let meta_dir = args.source_root.join("meta");
    if meta_dir.is_dir() {
        collect_files(&args.source_root, &meta_dir, "meta", &mut items);
        // 排除 meta/data_manifest.json，避免 warno-web 热更 commit 覆写该文件后次次自检产生 1 个伪变更
        items.retain(|(rel, _)| rel != "meta/data_manifest.json");
    }
    let maps_pool = args.source_root.join("data").join("maps_pool.json");
    if maps_pool.is_file() {
        items.push(("data/maps_pool.json".to_string(), maps_pool));
    }
    if args.include_images {
        for sub in ["units", "divisions"] {
            let d = args.source_root.join("web").join("images").join(sub);
            if d.is_dir() {
                collect_files(&args.source_root, &d, &format!("images/{sub}"), &mut items);
            }
        }
    }
    items.sort_by(|a, b| a.0.cmp(&b.0));

    // 读取 data_version / revision（若存在 meta/data_manifest.json）
    let local_manifest: Value = fs::read_to_string(meta_dir.join("data_manifest.json"))
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_else(|| json!({}));
    let data_version = local_manifest
        .get("data_version")
        .and_then(Value::as_str)
        .unwrap_or("local")
        .to_string();
    let revision = local_manifest
        .get("revision")
        .and_then(Value::as_u64)
        .unwrap_or(0);

    // 12 核并发计算 SHA-256
    let file_entries: Result<Vec<(String, PathBuf, String, u64)>, String> = items
        .par_iter()
        .map(|(rel, p)| {
            let sha = sha256_file_hex(p)?;
            let sz = fs::metadata(p).map_err(|e| e.to_string())?.len();
            Ok((rel.clone(), p.clone(), sha, sz))
        })
        .collect();
    let file_entries = file_entries?;

    let manifest_files: Vec<Value> = file_entries
        .iter()
        .map(|(rel, _, sha, sz)| {
            let mut obj = json!({
                "path": rel,
                "sha256": sha,
                "size_bytes": sz,
            });
            if !args.base_url.trim().is_empty() {
                obj["url"] = json!(format!(
                    "{}/{}",
                    args.base_url.trim().trim_end_matches('/'),
                    rel
                ));
            }
            obj
        })
        .collect();

    let manifest = json!({
        "schema": 1,
        "revision": revision,
        "data_version": data_version,
        "generated_at": warno_core::time_util::utc_now_rfc3339(),
        "base_url": args.base_url.trim(),
        "file_count": manifest_files.len(),
        "files": manifest_files,
    });

    if args.dry_run {
        println!(
            "[publish] --dry-run：共 {} 个文件，data_version={data_version}",
            file_entries.len()
        );
        return Ok(());
    }

    fs::create_dir_all(&args.out_dir).map_err(|e| e.to_string())?;
    let mut sums = String::new();
    for (rel, src, sha, _) in &file_entries {
        let dst = args.out_dir.join(rel);
        if let Some(p) = dst.parent() {
            fs::create_dir_all(p).map_err(|e| e.to_string())?;
        }
        fs::copy(src, &dst).map_err(|e| e.to_string())?;
        sums.push_str(&format!("{}  {rel}\n", sha.to_ascii_uppercase()));
    }
    write_bytes_atomic(
        &args.out_dir.join("manifest.json"),
        &serde_json::to_vec_pretty(&manifest).map_err(|e| e.to_string())?,
    )?;
    write_bytes_atomic(&args.out_dir.join("SHA256SUMS.txt"), sums.as_bytes())?;
    write_bytes_atomic(&args.out_dir.join(".nojekyll"), b"")?;

    let mut tactical_copied = 0usize;
    if args.include_tactical {
        let shared_src = args.source_root.join("data").join("shared_export");
        let tac_src = shared_src.join("tactical");
        if tac_src.is_dir() {
            let tac_dst = args.out_dir.join("tactical");
            fs::create_dir_all(&tac_dst).map_err(|e| e.to_string())?;
            for fname in TACTICAL_EXPORT_FILES {
                let s = tac_src.join(fname);
                if s.is_file() {
                    if *fname == "manifest.json"
                        && let Ok(raw) = fs::read_to_string(&s)
                        && let Ok(mut v) = serde_json::from_str::<Value>(&raw)
                    {
                        if let Some(obj) = v.as_object_mut()
                            && let Some(sz) = obj.get("source_zip").and_then(Value::as_str)
                        {
                            let clean = sz
                                .rsplit(['/', '\\'])
                                .find(|part| !part.is_empty())
                                .unwrap_or("base.zip")
                                .to_string();
                            obj.insert("source_zip".to_string(), json!(clean));
                        }
                        write_bytes_atomic(
                            &tac_dst.join(fname),
                            &serde_json::to_vec_pretty(&v).map_err(|e| e.to_string())?,
                        )?;
                    } else {
                        fs::copy(&s, tac_dst.join(fname)).map_err(|e| e.to_string())?;
                    }
                    tactical_copied += 1;
                }
            }
        }
        if shared_src.is_dir() {
            let se_dst = args.out_dir.join("shared_export");
            fs::create_dir_all(&se_dst).map_err(|e| e.to_string())?;
            for fname in SHARED_EXPORT_FILES {
                let s = shared_src.join(fname);
                if s.is_file() {
                    fs::copy(&s, se_dst.join(fname)).map_err(|e| e.to_string())?;
                    tactical_copied += 1;
                }
            }
        }
    }

    println!(
        "[publish] 发布包已生成：{}（控制台 {} 个文件，战术/共享 {} 个文件，data_version={data_version}）",
        args.out_dir.display(),
        file_entries.len(),
        tactical_copied
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn publish_excludes_meta_data_manifest_from_files() {
        let base = std::env::temp_dir().join(format!("warno_pub_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let src = base.join("src");
        let out = base.join("out");
        fs::create_dir_all(src.join("meta")).unwrap();
        fs::write(
            src.join("meta/data_manifest.json"),
            r#"{"revision":217301,"data_version":"r217301-test"}"#,
        )
        .unwrap();
        fs::write(src.join("meta/unit_names.json"), r#"{"1":"T-80BV"}"#).unwrap();

        run_publish(PublishArgs {
            source_root: src.clone(),
            out_dir: out.clone(),
            base_url: "https://example.com/warno-data".to_string(),
            include_images: false,
            include_tactical: false,
            dry_run: false,
        })
        .unwrap();

        let manifest: Value =
            serde_json::from_str(&fs::read_to_string(out.join("manifest.json")).unwrap()).unwrap();
        assert_eq!(manifest["data_version"], "r217301-test");
        assert_eq!(manifest["revision"], 217301);
        let paths: Vec<&str> = manifest["files"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|f| f["path"].as_str())
            .collect();
        assert_eq!(paths, vec!["meta/unit_names.json"]);
        assert!(!out.join("meta/data_manifest.json").exists());

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn publish_include_tactical_keeps_root_manifest_clean() {
        let base = std::env::temp_dir().join(format!("warno_pub_tac_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let src = base.join("src");
        let out = base.join("out");
        fs::create_dir_all(src.join("meta")).unwrap();
        fs::create_dir_all(src.join("data/shared_export/tactical")).unwrap();
        fs::write(
            src.join("meta/data_manifest.json"),
            r#"{"revision":217301,"data_version":"r217301-tac"}"#,
        )
        .unwrap();
        fs::write(src.join("meta/unit_names.json"), r#"{"1":"T-80BV"}"#).unwrap();
        fs::write(src.join("data/shared_export/units.json"), r#"[]"#).unwrap();
        fs::write(
            src.join("data/shared_export/tactical/artillery.json"),
            r#"[]"#,
        )
        .unwrap();
        fs::write(
            src.join("data/shared_export/tactical/artillery_r217301.json"),
            r#"[]"#,
        )
        .unwrap();
        fs::write(
            src.join("data/shared_export/tactical/arty_mobility.json"),
            r#"{}"#,
        )
        .unwrap();
        fs::write(
            src.join("data/shared_export/tactical/targets.json"),
            r#"[]"#,
        )
        .unwrap();
        fs::write(
            src.join("data/shared_export/tactical/xp_meta.json"),
            r#"{}"#,
        )
        .unwrap();
        fs::write(
            src.join("data/shared_export/tactical/manifest.json"),
            r#"{"revision":217301,"source_zip":"C:\\Users\\alice\\secret\\base.zip"}"#,
        )
        .unwrap();

        run_publish(PublishArgs {
            source_root: src.clone(),
            out_dir: out.clone(),
            base_url: "https://example.com/warno-data".to_string(),
            include_images: false,
            include_tactical: true,
            dry_run: false,
        })
        .unwrap();

        assert!(out.join(".nojekyll").is_file());
        assert!(out.join("tactical/artillery.json").is_file());
        assert!(out.join("tactical/arty_mobility.json").is_file());
        assert!(out.join("tactical/targets.json").is_file());
        assert!(out.join("tactical/xp_meta.json").is_file());
        assert!(out.join("tactical/manifest.json").is_file());
        let tac_man: Value =
            serde_json::from_str(&fs::read_to_string(out.join("tactical/manifest.json")).unwrap())
                .unwrap();
        assert_eq!(tac_man["source_zip"], "base.zip");
        assert!(!out.join("tactical/artillery_r217301.json").exists());
        assert!(out.join("shared_export/units.json").is_file());

        // 根目录 manifest.json 必须只含控制台白名单路径，绝不能混入 tactical/
        let manifest: Value =
            serde_json::from_str(&fs::read_to_string(out.join("manifest.json")).unwrap()).unwrap();
        let paths: Vec<&str> = manifest["files"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|f| f["path"].as_str())
            .collect();
        assert_eq!(paths, vec!["meta/unit_names.json"]);

        let _ = fs::remove_dir_all(&base);
    }
}
