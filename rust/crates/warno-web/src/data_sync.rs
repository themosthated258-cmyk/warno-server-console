//! 游戏数据原子同步（`begin`/`upload`/`commit` + 滚动备份 3 份 + 同步后自动热推 `POST /meta`）与云端 `manifest.json` 拉取。

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as B64;
use chrono::Utc;
use regex::Regex;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, RwLock};
use warno_core::deck::DeckEngine;

use crate::agent_client::{MAX_FEED_DOWNLOAD_BYTES, fetch_url_bytes};
use crate::ops::OpsBridge;
use crate::store::Store;

static TX_ID_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[A-Za-z0-9_-]{8,64}$").expect("tx id regex"));
static SYNC_PATH_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(?:meta/[A-Za-z0-9_.-]+\.json|data/maps_pool\.json|images/(?:units|divisions)/[A-Za-z0-9_.-]+\.webp)$")
        .expect("sync path regex")
});

const MAX_BACKUPS: usize = 3;

#[derive(Clone)]
pub struct DataSyncManager {
    pub data_root: PathBuf,
    pub images_dir: PathBuf,
    pub default_feed_url: String,
    pub store: Arc<Store>,
    pub deck_engine: Arc<RwLock<DeckEngine>>,
    pub ops: OpsBridge,
}

impl DataSyncManager {
    pub fn new(
        data_root: PathBuf,
        images_dir: PathBuf,
        default_feed_url: String,
        store: Arc<Store>,
        deck_engine: Arc<RwLock<DeckEngine>>,
        ops: OpsBridge,
    ) -> Self {
        Self {
            data_root,
            images_dir,
            default_feed_url,
            store,
            deck_engine,
            ops,
        }
    }

    fn staging_root(&self) -> PathBuf {
        self.data_root.join("data").join(".sync_staging")
    }

    fn backups_root(&self) -> PathBuf {
        self.data_root.join("data").join(".sync_backups")
    }

    fn target_path_for_rel(&self, rel: &str) -> PathBuf {
        if let Some(sub) = rel.strip_prefix("images/") {
            self.images_dir.join(sub)
        } else {
            self.data_root.join(rel)
        }
    }

    fn validate_tx_id(tx_id: &str) -> Result<(), String> {
        if !TX_ID_RE.is_match(tx_id) {
            return Err("非法 tx_id".to_string());
        }
        Ok(())
    }

    fn validate_rel_path(rel: &str) -> Result<(), String> {
        if rel.contains("..") || rel.contains('\\') || !SYNC_PATH_RE.is_match(rel) {
            return Err(format!("非法同步路径: {rel}"));
        }
        Ok(())
    }

    pub fn sha256_hex(bytes: &[u8]) -> String {
        let mut h = Sha256::new();
        h.update(bytes);
        hex::encode(h.finalize())
    }

    pub fn begin(&self) -> Result<Value, String> {
        use rand::RngCore;
        let mut buf = [0u8; 12];
        rand::rngs::OsRng.fill_bytes(&mut buf);
        let tx_id = hex::encode(buf);
        let dir = self.staging_root().join(&tx_id);
        fs::create_dir_all(&dir).map_err(|e| format!("创建暂存目录失败: {e}"))?;
        Ok(json!({ "ok": true, "tx_id": tx_id }))
    }

    pub fn upload(&self, tx_id: &str, files: &[Value]) -> Result<Value, String> {
        Self::validate_tx_id(tx_id)?;
        let tx_dir = self.staging_root().join(tx_id);
        if !tx_dir.is_dir() {
            return Err("同步事务不存在或已过期".to_string());
        }
        let canon_tx = tx_dir
            .canonicalize()
            .map_err(|e| format!("解析暂存目录失败: {e}"))?;

        let mut written = 0usize;
        for f in files {
            let rel = f
                .get("path")
                .and_then(Value::as_str)
                .ok_or_else(|| "文件项缺少 path".to_string())?;
            Self::validate_rel_path(rel)?;
            let expected_sha = f
                .get("sha256")
                .and_then(Value::as_str)
                .ok_or_else(|| format!("文件 {rel} 缺少 sha256"))?
                .trim()
                .to_ascii_lowercase();
            let b64 = f
                .get("content_b64")
                .and_then(Value::as_str)
                .ok_or_else(|| format!("文件 {rel} 缺少 content_b64"))?;
            let data = B64
                .decode(b64.trim())
                .map_err(|e| format!("文件 {rel} Base64 解码失败: {e}"))?;
            let actual_sha = Self::sha256_hex(&data);
            if actual_sha != expected_sha {
                return Err(format!(
                    "文件 {rel} SHA-256 校验失败（期望 {expected_sha}，实际 {actual_sha}）"
                ));
            }
            let dest = tx_dir.join(rel);
            if let Some(parent) = dest.parent() {
                fs::create_dir_all(parent).map_err(|e| e.to_string())?;
            }
            let canon_parent = dest
                .parent()
                .expect("parent")
                .canonicalize()
                .map_err(|e| e.to_string())?;
            if !canon_parent.starts_with(&canon_tx) {
                return Err(format!("路径越界: {rel}"));
            }
            fs::write(&dest, &data).map_err(|e| format!("写入暂存文件失败 ({rel}): {e}"))?;
            written += 1;
        }
        Ok(json!({ "ok": true, "written": written }))
    }

    pub async fn commit(
        &self,
        tx_id: &str,
        data_version: Option<&str>,
        full: bool,
        manifest: Option<&Value>,
    ) -> Result<Value, String> {
        Self::validate_tx_id(tx_id)?;
        let tx_dir = self.staging_root().join(tx_id);
        if !tx_dir.is_dir() {
            return Err("同步事务不存在或已过期".to_string());
        }

        // 1) 备份旧文件（保留最近 3 份）
        let ts = Utc::now().format("%Y%m%d-%H%M%S").to_string();
        let bak_dir = self.backups_root().join(format!("bak-{ts}"));
        let _ = fs::create_dir_all(&bak_dir);
        let mut staged_files = Vec::new();
        collect_rel_files(&tx_dir, &tx_dir, &mut staged_files);

        for rel in &staged_files {
            let live = self.target_path_for_rel(rel);
            if live.is_file() {
                let bak_dest = bak_dir.join(rel);
                if let Some(p) = bak_dest.parent() {
                    let _ = fs::create_dir_all(p);
                }
                let _ = fs::copy(&live, &bak_dest);
            }
        }
        prune_old_backups(&self.backups_root(), MAX_BACKUPS);

        // 2) 原子替换落盘
        let mut applied = 0usize;
        for rel in &staged_files {
            let src = tx_dir.join(rel);
            let dst = self.target_path_for_rel(rel);
            if let Some(p) = dst.parent() {
                fs::create_dir_all(p).map_err(|e| e.to_string())?;
            }
            let tmp = dst.with_extension("tmp_sync");
            let bytes = fs::read(&src).map_err(|e| e.to_string())?;
            fs::write(&tmp, &bytes).map_err(|e| e.to_string())?;
            fs::rename(&tmp, &dst).map_err(|e| {
                let _ = fs::remove_file(&tmp);
                format!("原子替换失败 ({rel}): {e}")
            })?;
            applied += 1;
        }

        // 3) 若 full && manifest.files 存在，清理 images/{units,divisions}/ 下过期图片
        if full
            && let Some(mfiles) = manifest
                .and_then(|m| m.get("files"))
                .and_then(Value::as_array)
        {
            let keep: std::collections::HashSet<String> = mfiles
                .iter()
                .filter_map(|x| x.get("path").and_then(Value::as_str).map(String::from))
                .collect();
            for sub in ["units", "divisions"] {
                let dir = self.images_dir.join(sub);
                if let Ok(rd) = fs::read_dir(&dir) {
                    for ent in rd.flatten() {
                        let p = ent.path();
                        if p.is_file()
                            && let Some(name) = p.file_name().and_then(|s| s.to_str())
                        {
                            let rel = format!("images/{sub}/{name}");
                            if !keep.contains(&rel) {
                                let _ = fs::remove_file(&p);
                            }
                        }
                    }
                }
            }
        }

        // 4) 清理暂存目录
        let _ = fs::remove_dir_all(&tx_dir);

        // 5) 写入 manifest 并热重载 DeckEngine
        if let Some(m) = manifest {
            let mp = self.data_root.join("meta").join("data_manifest.json");
            if let Some(p) = mp.parent() {
                let _ = fs::create_dir_all(p);
            }
            let _ = fs::write(&mp, serde_json::to_string_pretty(m).unwrap_or_default());
        }
        {
            let new_eng = DeckEngine::load_from_dir(&self.data_root.join("meta"));
            *self.deck_engine.write().expect("eng write") = new_eng;
        }

        let new_ver = data_version
            .map(String::from)
            .or_else(|| {
                manifest
                    .and_then(|m| m.get("data_version"))
                    .and_then(Value::as_str)
                    .map(String::from)
            })
            .unwrap_or_else(|| ts.clone());
        self.store.set_data_version(new_ver.clone());

        // 6) 自动把最新 divisions_meta.json 与 unit_names.json 热推给所有在线节点（POST /meta）
        let div_meta: Option<Value> =
            fs::read_to_string(self.data_root.join("meta").join("divisions_meta.json"))
                .ok()
                .and_then(|s| serde_json::from_str(&s).ok());
        let unit_names: Option<Value> =
            fs::read_to_string(self.data_root.join("meta").join("unit_names.json"))
                .ok()
                .and_then(|s| serde_json::from_str(&s).ok());
        let meta_push = if div_meta.is_some() || unit_names.is_some() {
            self.ops
                .broadcast_meta_to_all_nodes(div_meta.as_ref(), unit_names.as_ref())
                .await
        } else {
            json!({ "ok_count": 0, "fail_count": 0, "sites": {} })
        };

        Ok(json!({
            "ok": true,
            "data_version": new_ver,
            "applied": applied,
            "backup": format!("bak-{ts}"),
            "meta_push": meta_push,
        }))
    }

    pub fn file_matches_local_sha256(&self, rel: &str, expected_sha: &str) -> bool {
        let target = self.target_path_for_rel(rel);
        let Ok(bytes) = fs::read(&target) else {
            return false;
        };
        Self::sha256_hex(&bytes).eq_ignore_ascii_case(expected_sha.trim())
    }

    /// 离线比对一份 manifest 与本地文件：仅筛出新增或 SHA-256 发生变化的增量文件。
    pub fn diff_manifest_against_local(&self, manifest: &Value) -> Result<Value, String> {
        let files = manifest
            .get("files")
            .and_then(Value::as_array)
            .ok_or_else(|| "manifest.json 缺少 files 数组".to_string())?;
        let remote_ver = manifest
            .get("data_version")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let local_ver = self.store.data_version();

        let mut changed_meta = Vec::new();
        let mut changed_images_count = 0usize;
        let mut changed_count = 0usize;
        let mut unchanged_count = 0usize;
        let mut changed_bytes = 0u64;

        for f in files {
            let rel = f
                .get("path")
                .and_then(Value::as_str)
                .ok_or_else(|| "manifest 文件项缺少 path".to_string())?;
            Self::validate_rel_path(rel)?;
            let sha = f
                .get("sha256")
                .and_then(Value::as_str)
                .ok_or_else(|| format!("manifest 文件项 {rel} 缺少 sha256"))?;
            if self.file_matches_local_sha256(rel, sha) {
                unchanged_count += 1;
            } else {
                changed_count += 1;
                changed_bytes += f
                    .get("size")
                    .or_else(|| f.get("size_bytes"))
                    .and_then(Value::as_u64)
                    .unwrap_or(0);
                if rel.starts_with("images/") {
                    changed_images_count += 1;
                } else {
                    changed_meta.push(rel.to_string());
                }
            }
        }

        Ok(json!({
            "ok": true,
            "current_version": local_ver,
            "remote_version": remote_ver,
            "up_to_date": changed_count == 0 && (remote_ver.is_empty() || remote_ver == local_ver),
            "total_files": files.len(),
            "changed_files": changed_count,
            "unchanged_files": unchanged_count,
            "changed_meta": changed_meta,
            "changed_images_count": changed_images_count,
            "estimated_download_bytes": changed_bytes,
        }))
    }

    /// 纯只读检查云端 `manifest.json`（GitHub / R2 / CF Pages），返回新增/变动补丁预览。
    pub async fn check_feed(&self, feed_url_override: Option<&str>) -> Result<Value, String> {
        let feed_url = feed_url_override
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(self.default_feed_url.trim());
        if feed_url.is_empty() {
            return Err(
                "未配置 DATA_FEED_URL（请传 feed_url 或启动参数 --data-feed-url）".to_string(),
            );
        }
        let manifest_bytes = fetch_url_bytes(feed_url, 20, 4 * 1024 * 1024).await?;
        let manifest: Value = serde_json::from_slice(&manifest_bytes)
            .map_err(|e| format!("解析 manifest.json 失败: {e}"))?;
        self.diff_manifest_against_local(&manifest)
    }

    /// 从云端 `manifest.json`（GitHub Releases / R2 / CF Pages）按 SHA-256 增量拉取并校验落盘。
    pub async fn pull_from_feed(&self, feed_url_override: Option<&str>) -> Result<Value, String> {
        let feed_url = feed_url_override
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(self.default_feed_url.trim());
        if feed_url.is_empty() {
            return Err(
                "未配置 DATA_FEED_URL（请传 feed_url 或启动参数 --data-feed-url）".to_string(),
            );
        }
        let manifest_bytes = fetch_url_bytes(feed_url, 20, 4 * 1024 * 1024).await?;
        let manifest: Value = serde_json::from_slice(&manifest_bytes)
            .map_err(|e| format!("解析 manifest.json 失败: {e}"))?;
        let files = manifest
            .get("files")
            .and_then(Value::as_array)
            .ok_or_else(|| "manifest.json 缺少 files 数组".to_string())?;
        let base_url = manifest
            .get("base_url")
            .and_then(Value::as_str)
            .map(String::from)
            .unwrap_or_else(|| {
                feed_url
                    .rsplit_once('/')
                    .map(|(dir, _)| dir.to_string())
                    .unwrap_or_else(|| feed_url.to_string())
            });

        let beg = self.begin()?;
        let tx_id = beg["tx_id"].as_str().expect("tx_id").to_string();
        let mut batch = Vec::new();
        let mut skipped_unchanged = 0usize;
        for f in files {
            let rel = f
                .get("path")
                .and_then(Value::as_str)
                .ok_or_else(|| "manifest 文件项缺少 path".to_string())?;
            Self::validate_rel_path(rel)?;
            let sha = f
                .get("sha256")
                .and_then(Value::as_str)
                .ok_or_else(|| format!("manifest 文件项 {rel} 缺少 sha256"))?;
            // 本地文件哈希已一致则直接跳过，实现真正增量补丁热更
            if self.file_matches_local_sha256(rel, sha) {
                skipped_unchanged += 1;
                continue;
            }
            let dl_url = f
                .get("url")
                .and_then(Value::as_str)
                .map(String::from)
                .unwrap_or_else(|| format!("{}/{}", base_url.trim_end_matches('/'), rel));
            let bytes = fetch_url_bytes(&dl_url, 30, MAX_FEED_DOWNLOAD_BYTES).await?;
            batch.push(json!({
                "path": rel,
                "sha256": sha,
                "content_b64": B64.encode(&bytes),
            }));
        }
        let downloaded = batch.len();
        if !batch.is_empty() {
            self.upload(&tx_id, &batch)?;
        }
        let ver = manifest.get("data_version").and_then(Value::as_str);
        let mut res = self.commit(&tx_id, ver, true, Some(&manifest)).await?;
        if let Some(m) = res.as_object_mut() {
            m.insert("downloaded".to_string(), json!(downloaded));
            m.insert("skipped_unchanged".to_string(), json!(skipped_unchanged));
        }
        Ok(res)
    }
}

fn collect_rel_files(root: &Path, cur: &Path, out: &mut Vec<String>) {
    let Ok(rd) = fs::read_dir(cur) else { return };
    for ent in rd.flatten() {
        let p = ent.path();
        if p.is_dir() {
            collect_rel_files(root, &p, out);
        } else if p.is_file()
            && let Ok(rel) = p.strip_prefix(root)
        {
            out.push(rel.to_string_lossy().replace('\\', "/"));
        }
    }
}

fn prune_old_backups(root: &Path, keep: usize) {
    let Ok(rd) = fs::read_dir(root) else { return };
    let mut dirs: Vec<PathBuf> = rd
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_dir())
        .collect();
    dirs.sort();
    if dirs.len() > keep {
        let rm_n = dirs.len() - keep;
        for d in dirs.into_iter().take(rm_n) {
            let _ = fs::remove_dir_all(&d);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn incremental_diff_skips_unchanged_local_files() {
        let dir = tempfile::tempdir().unwrap();
        let data_root = dir.path().to_path_buf();
        let images_dir = data_root.join("web/images");
        fs::create_dir_all(data_root.join("meta")).unwrap();
        fs::create_dir_all(images_dir.join("units")).unwrap();

        let existing_meta = b"{\"422\":{\"playable\":true}}";
        let existing_img = b"fake-webp-bytes";
        fs::write(data_root.join("meta/divisions_meta.json"), existing_meta).unwrap();
        fs::write(images_dir.join("units/u1.webp"), existing_img).unwrap();

        let store = Arc::new(Store::new(Vec::new(), "r217300".to_string()));
        let eng = Arc::new(RwLock::new(DeckEngine::load_from_dir(
            &data_root.join("meta"),
        )));
        let ops = OpsBridge::new(store.clone(), None, None, eng.clone());
        let mgr = DataSyncManager::new(data_root, images_dir, String::new(), store, eng, ops);

        let manifest = json!({
            "data_version": "r217301",
            "files": [
                { "path": "meta/divisions_meta.json", "sha256": DataSyncManager::sha256_hex(existing_meta), "size": existing_meta.len() },
                { "path": "images/units/u1.webp", "sha256": DataSyncManager::sha256_hex(existing_img), "size": existing_img.len() },
                { "path": "meta/unit_names.json", "sha256": "deadbeef", "size": 1024 },
                { "path": "images/units/u_new.webp", "sha256": "cafebabe", "size_bytes": 2048 }
            ]
        });

        let diff = mgr.diff_manifest_against_local(&manifest).unwrap();
        assert_eq!(diff["up_to_date"], false);
        assert_eq!(diff["unchanged_files"], 2);
        assert_eq!(diff["changed_files"], 2);
        assert_eq!(diff["changed_images_count"], 1);
        assert_eq!(diff["changed_meta"], json!(["meta/unit_names.json"]));
        assert_eq!(diff["estimated_download_bytes"], 3072);
    }
}
