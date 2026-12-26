//! 云端数据包发布（生成标准 `manifest.json` + SHA-256 清单 + 发布文件，对接 GitHub Releases / R2 / `warno web` 一键拉取）。

use chrono::Utc;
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
    pub dry_run: bool,
}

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
        "generated_at": Utc::now().to_rfc3339(),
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
    println!(
        "[publish] 发布包已生成：{}（{} 个文件，data_version={data_version}）",
        args.out_dir.display(),
        file_entries.len()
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
}
