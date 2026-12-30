//! 游戏数据原子同步（`begin`/`upload`/`commit` + 滚动备份 3 份 + 同步后自动热推 `POST /meta`）与云端 `manifest.json` 拉取。

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as B64;
use futures_util::stream::{self, StreamExt};
use serde::Serialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex as StdMutex, RwLock};
use std::time::{Duration, SystemTime};
use tokio::sync::Mutex as TokioMutex;
use warno_core::deck::DeckEngine;
use warno_core::sync_util::{
    DEFAULT_BLOCKING_EXEC_TIMEOUT, HEAVY_BLOCKING_EXEC_TIMEOUT, StaticRegex, lock_unpoisoned,
    run_blocking_bounded, write_unpoisoned,
};

use crate::agent_client::{MAX_FEED_DOWNLOAD_BYTES, fetch_url_bytes};
use crate::ops::OpsBridge;
use crate::store::Store;

static TX_ID_RE: LazyLock<StaticRegex> =
    LazyLock::new(|| StaticRegex::new(r"^[A-Za-z0-9_-]{8,64}$"));
static SYNC_PATH_RE: LazyLock<StaticRegex> = LazyLock::new(|| {
    StaticRegex::new(
        r"^(?:meta/[A-Za-z0-9_.-]+\.json|data/maps_pool\.json|images/(?:units|divisions)/[A-Za-z0-9_.-]+\.webp)$",
    )
});

pub const BACKUP_MAX_AGE_SECS: u64 = 7 * 86_400;
pub const MAX_BACKUPS: usize = 5;
pub const STAGING_MAX_AGE_SECS: u64 = 24 * 3600;
const PULL_CONCURRENCY: usize = 16;
const PULL_FILE_RETRIES: usize = 2;
pub const UPDATE_POLL_INTERVAL_SECS: u64 = 24 * 60 * 60;
const UPDATE_POLL_STARTUP_DELAY_SECS: u64 = 30;
const MAX_CHANGELOG_FETCH_BYTES: usize = 512 * 1024;
const MAX_CHANGELOG_MD_BYTES: usize = 4096;

#[derive(Debug, Clone, Serialize)]
pub struct PullJobStatus {
    pub state: String, // "idle" | "running" | "done" | "error"
    pub job_id: String,
    pub feed_url: String,
    pub stage: String, // "idle" | "checking" | "downloading" | "committing" | "done" | "error"
    pub started_at: Option<String>,
    pub finished_at: Option<String>,
    pub remote_version: String,
    pub total_files: usize,
    pub to_download: usize,
    pub downloaded: usize,
    pub skipped_unchanged: usize,
    pub bytes_downloaded: u64,
    pub message: String,
    pub error: Option<String>,
    pub result: Option<Value>,
}

impl Default for PullJobStatus {
    fn default() -> Self {
        Self {
            state: "idle".to_string(),
            job_id: String::new(),
            feed_url: String::new(),
            stage: "idle".to_string(),
            started_at: None,
            finished_at: None,
            remote_version: String::new(),
            total_files: 0,
            to_download: 0,
            downloaded: 0,
            skipped_unchanged: 0,
            bytes_downloaded: 0,
            message: String::new(),
            error: None,
            result: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Default)]
pub struct DataUpdateNotice {
    pub checked_at: Option<String>,
    pub has_update: bool,
    pub current_version: String,
    pub remote_version: String,
    pub remote_revision: u64,
    pub total_files: usize,
    pub changed_files: usize,
    pub unchanged_files: usize,
    pub changed_meta: Vec<String>,
    pub changed_images_count: usize,
    pub estimated_download_bytes: u64,
    pub headline: String,
    pub changelog_generated_at: Option<String>,
    pub changelog_summary: Option<Value>,
    pub changelog_markdown: String,
    pub error: Option<String>,
}

#[derive(Clone)]
pub struct DataSyncManager {
    pub data_root: PathBuf,
    pub images_dir: PathBuf,
    pub default_feed_url: String,
    pub store: Arc<Store>,
    pub deck_engine: Arc<RwLock<DeckEngine>>,
    pub ops: OpsBridge,
    pub pull_job: Arc<StdMutex<PullJobStatus>>,
    pub update_notice: Arc<StdMutex<DataUpdateNotice>>,
    pub commit_lock: Arc<TokioMutex<()>>,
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
            pull_job: Arc::new(StdMutex::new(PullJobStatus::default())),
            update_notice: Arc::new(StdMutex::new(DataUpdateNotice::default())),
            commit_lock: Arc::new(TokioMutex::new(())),
        }
    }

    pub fn is_pull_running(&self) -> bool {
        self.pull_job
            .lock()
            .map(|g| g.state == "running")
            .unwrap_or(false)
    }

    fn staging_root(&self) -> PathBuf {
        self.data_root.join("data").join(".sync_staging")
    }

    fn backups_root(&self) -> PathBuf {
        self.data_root.join("data").join(".sync_backups")
    }

    fn latest_changelog_path(&self) -> PathBuf {
        self.data_root.join("meta").join("latest_changelog.json")
    }

    fn cache_latest_changelog_bytes(&self, bytes: &[u8]) {
        use rand::RngCore;
        let path = self.latest_changelog_path();
        if let Some(parent) = path.parent()
            && fs::create_dir_all(parent).is_err()
        {
            return;
        }
        let mut rnd = [0u8; 6];
        rand::rngs::OsRng.fill_bytes(&mut rnd);
        let tmp = path.with_file_name(format!("latest_changelog.json.tmp.{}", hex::encode(rnd)));
        if fs::write(&tmp, bytes).is_err() {
            let _ = fs::remove_file(&tmp);
            return;
        }
        if fs::rename(&tmp, &path).is_err() {
            let _ = fs::remove_file(&tmp);
        }
    }

    fn load_latest_changelog_from_disk(&self) -> Option<Value> {
        fs::read_to_string(self.latest_changelog_path())
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
    }

    pub fn prune_expired_backups_and_staging(&self) {
        prune_backups_and_staging_in(
            &self.backups_root(),
            &self.staging_root(),
            SystemTime::now(),
        );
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
                .ok_or_else(|| format!("路径无效: {rel}"))?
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
        let _commit_guard = self.commit_lock.lock().await;
        Self::validate_tx_id(tx_id)?;
        let mgr = self.clone();
        let tx_id_owned = tx_id.to_string();
        let data_version_owned = data_version.map(String::from);
        let manifest_owned = manifest.cloned();

        let (new_ver, applied, bak_name, div_meta, unit_names) = run_blocking_bounded(
            "提交游戏数据更新",
            HEAVY_BLOCKING_EXEC_TIMEOUT,
            move || -> Result<_, String> {
                let tx_dir = mgr.staging_root().join(&tx_id_owned);
                if !tx_dir.is_dir() {
                    return Err("同步事务不存在或已过期".to_string());
                }

                // 1) 备份旧文件
                let ts = warno_core::time_util::utc_now_compact();
                let tx_prefix = &tx_id_owned[..8];
                let bak_name = format!("bak-{ts}-{tx_prefix}");
                let bak_dir = mgr.backups_root().join(&bak_name);
                let _ = fs::create_dir_all(&bak_dir);
                let mut staged_files = Vec::new();
                collect_rel_files(&tx_dir, &tx_dir, &mut staged_files);

                for rel in &staged_files {
                    let live = mgr.target_path_for_rel(rel);
                    if live.is_file() {
                        let bak_dest = bak_dir.join(rel);
                        if let Some(p) = bak_dest.parent() {
                            let _ = fs::create_dir_all(p);
                        }
                        let _ = fs::copy(&live, &bak_dest);
                    }
                }
                // 2) 原子替换落盘
                let mut applied = 0usize;
                for rel in &staged_files {
                    let src = tx_dir.join(rel);
                    let dst = mgr.target_path_for_rel(rel);
                    if let Some(p) = dst.parent() {
                        fs::create_dir_all(p).map_err(|e| e.to_string())?;
                    }
                    let file_name = dst
                        .file_name()
                        .and_then(|s| s.to_str())
                        .ok_or_else(|| format!("非法目标路径 ({rel})"))?;
                    let tmp = dst.with_file_name(format!("{file_name}.tmp_sync.{tx_id_owned}"));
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
                    && let Some(mfiles) = manifest_owned
                        .as_ref()
                        .and_then(|m| m.get("files"))
                        .and_then(Value::as_array)
                {
                    let keep: std::collections::HashSet<String> = mfiles
                        .iter()
                        .filter_map(|x| x.get("path").and_then(Value::as_str).map(String::from))
                        .collect();
                    for sub in ["units", "divisions"] {
                        let dir = mgr.images_dir.join(sub);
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
                if let Some(m) = manifest_owned.as_ref() {
                    let mp = mgr.data_root.join("meta").join("data_manifest.json");
                    if let Some(p) = mp.parent() {
                        let _ = fs::create_dir_all(p);
                    }
                    let _ = fs::write(&mp, serde_json::to_string_pretty(m).unwrap_or_default());
                }
                {
                    let new_eng = DeckEngine::load_from_dir(&mgr.data_root.join("meta"));
                    *write_unpoisoned(&mgr.deck_engine) = new_eng;
                }

                let new_ver = data_version_owned
                    .or_else(|| {
                        manifest_owned
                            .as_ref()
                            .and_then(|m| m.get("data_version"))
                            .and_then(Value::as_str)
                            .map(String::from)
                    })
                    .unwrap_or_else(|| ts.clone());
                mgr.store.set_data_version(new_ver.clone());
                if let Ok(mut g) = mgr.update_notice.lock() {
                    g.current_version = new_ver.clone();
                    if g.remote_version.is_empty() || g.remote_version == new_ver {
                        g.has_update = false;
                        g.changed_files = 0;
                        g.changed_meta.clear();
                        g.changed_images_count = 0;
                        g.estimated_download_bytes = 0;
                    }
                    g.checked_at = Some(warno_core::time_util::utc_now_rfc3339());
                    g.error = None;
                }

                let div_meta: Option<Value> =
                    fs::read_to_string(mgr.data_root.join("meta").join("divisions_meta.json"))
                        .ok()
                        .and_then(|s| serde_json::from_str(&s).ok());
                let unit_names: Option<Value> =
                    fs::read_to_string(mgr.data_root.join("meta").join("unit_names.json"))
                        .ok()
                        .and_then(|s| serde_json::from_str(&s).ok());

                mgr.prune_expired_backups_and_staging();
                Ok((new_ver, applied, bak_name, div_meta, unit_names))
            },
        )
        .await??;

        // 6) 自动把最新 divisions_meta.json 与 unit_names.json 热推给所有在线节点（POST /meta）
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
            "backup": bak_name,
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
            "remote_revision": manifest.get("revision").and_then(Value::as_u64).unwrap_or(0),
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
        let trimmed_override = feed_url_override.map(str::trim).filter(|s| !s.is_empty());
        let feed_url = trimmed_override.unwrap_or(self.default_feed_url.trim());
        if feed_url.is_empty() {
            return Err(
                "未配置 DATA_FEED_URL（请传 feed_url 或启动参数 --data-feed-url）".to_string(),
            );
        }
        let is_default = match trimmed_override {
            None => true,
            Some(url) => url == self.default_feed_url.trim(),
        };
        self.check_feed_inner(Some(feed_url), is_default).await
    }

    async fn check_feed_inner(
        &self,
        feed_url_override: Option<&str>,
        sync_notice: bool,
    ) -> Result<Value, String> {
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
        let mgr = self.clone();
        let diff = run_blocking_bounded(
            "比对本地数据清单",
            HEAVY_BLOCKING_EXEC_TIMEOUT,
            move || mgr.diff_manifest_against_local(&manifest),
        )
        .await??;
        if sync_notice {
            let _ = self.sync_notice_with_diff(feed_url, &diff, false).await;
        }
        Ok(diff)
    }

    async fn sync_notice_with_diff(
        &self,
        feed_url: &str,
        diff: &Value,
        force_changelog_fetch: bool,
    ) -> DataUpdateNotice {
        let prev = self
            .update_notice
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default();
        let has_update = !diff
            .get("up_to_date")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        let remote_version = diff
            .get("remote_version")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let should_fetch_changelog = force_changelog_fetch
            || (has_update
                && (prev.changelog_markdown.is_empty() || prev.remote_version != remote_version));
        let fetched_changelog = if should_fetch_changelog {
            if let Some(cl_url) = changelog_url_for_feed(feed_url) {
                match fetch_url_bytes(&cl_url, 10, MAX_CHANGELOG_FETCH_BYTES).await {
                    Ok(bytes) => match serde_json::from_slice::<Value>(&bytes) {
                        Ok(v) => {
                            let mgr = self.clone();
                            let bytes_c = bytes;
                            let _ = run_blocking_bounded(
                                "缓存数据变更日志",
                                DEFAULT_BLOCKING_EXEC_TIMEOUT,
                                move || {
                                    mgr.cache_latest_changelog_bytes(&bytes_c);
                                },
                            )
                            .await;
                            Some(parse_changelog_value(&v))
                        }
                        Err(_) => None,
                    },
                    Err(_) => None,
                }
            } else {
                None
            }
        } else {
            None
        };
        let prev_changelog = if !prev.changelog_markdown.is_empty() || !prev.headline.is_empty() {
            Some((
                prev.headline.clone(),
                prev.changelog_generated_at.clone(),
                prev.changelog_summary.clone(),
                prev.changelog_markdown.clone(),
            ))
        } else {
            None
        };
        let disk_changelog = if fetched_changelog.is_none() && prev_changelog.is_none() {
            self.load_latest_changelog_from_disk()
                .map(|v| parse_changelog_value(&v))
        } else {
            None
        };
        let (headline, changelog_generated_at, changelog_summary, changelog_markdown) =
            fetched_changelog
                .or(prev_changelog)
                .or(disk_changelog)
                .unwrap_or_else(|| (String::new(), None, None, String::new()));
        let changed_meta = diff
            .get("changed_meta")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(|x| x.as_str().map(String::from))
                    .collect()
            })
            .unwrap_or_default();
        let notice = DataUpdateNotice {
            checked_at: Some(warno_core::time_util::utc_now_rfc3339()),
            has_update,
            current_version: self.store.data_version(),
            remote_version,
            remote_revision: diff
                .get("remote_revision")
                .and_then(Value::as_u64)
                .unwrap_or(0),
            total_files: diff.get("total_files").and_then(Value::as_u64).unwrap_or(0) as usize,
            changed_files: diff
                .get("changed_files")
                .and_then(Value::as_u64)
                .unwrap_or(0) as usize,
            unchanged_files: diff
                .get("unchanged_files")
                .and_then(Value::as_u64)
                .unwrap_or(0) as usize,
            changed_meta,
            changed_images_count: diff
                .get("changed_images_count")
                .and_then(Value::as_u64)
                .unwrap_or(0) as usize,
            estimated_download_bytes: diff
                .get("estimated_download_bytes")
                .and_then(Value::as_u64)
                .unwrap_or(0),
            headline,
            changelog_generated_at,
            changelog_summary,
            changelog_markdown,
            error: None,
        };
        if let Ok(mut g) = self.update_notice.lock() {
            *g = notice.clone();
        }
        notice
    }

    pub async fn refresh_update_notice(&self, feed_url_override: Option<&str>) -> DataUpdateNotice {
        let feed_url = feed_url_override
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(self.default_feed_url.trim())
            .to_string();
        if feed_url.is_empty() {
            let cur = self.store.data_version();
            let mut g = self.update_notice.lock().unwrap_or_else(|e| e.into_inner());
            g.checked_at = Some(warno_core::time_util::utc_now_rfc3339());
            g.has_update = false;
            g.current_version = cur;
            g.error = None;
            return g.clone();
        }
        match self.check_feed_inner(Some(&feed_url), false).await {
            Ok(diff) => self.sync_notice_with_diff(&feed_url, &diff, true).await,
            Err(e) => {
                let cur = self.store.data_version();
                let mut g = self
                    .update_notice
                    .lock()
                    .unwrap_or_else(|err| err.into_inner());
                g.checked_at = Some(warno_core::time_util::utc_now_rfc3339());
                g.current_version = cur;
                g.error = Some(e);
                g.clone()
            }
        }
    }

    pub fn update_notice_snapshot(&self) -> Value {
        let cur_ver = self.store.data_version();
        let mut notice = self
            .update_notice
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default();
        if notice.current_version.is_empty() {
            notice.current_version = cur_ver.clone();
        }
        if notice.changelog_markdown.is_empty()
            && notice.headline.is_empty()
            && let Some(v) = self.load_latest_changelog_from_disk()
        {
            let (headline, generated_at, summary, markdown) = parse_changelog_value(&v);
            notice.headline = headline;
            notice.changelog_generated_at = generated_at;
            notice.changelog_summary = summary;
            notice.changelog_markdown = markdown;
        }
        if !notice.remote_version.is_empty()
            && notice.remote_version == cur_ver
            && notice.changed_files == 0
        {
            notice.has_update = false;
        }
        let job = self.pull_job.lock().map(|g| g.clone()).unwrap_or_default();
        json!({
            "ok": true,
            "poll_interval_secs": UPDATE_POLL_INTERVAL_SECS,
            "feed_configured": !self.default_feed_url.trim().is_empty(),
            "notice": notice,
            "job": job,
        })
    }

    pub fn latest_changelog_snapshot(&self) -> Value {
        let cur_ver = self.store.data_version();
        let notice = self
            .update_notice
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default();
        let disk = self.load_latest_changelog_from_disk();
        let has_mem = !notice.changelog_markdown.is_empty() || !notice.headline.is_empty();
        if has_mem {
            let data_version = if !notice.remote_version.is_empty() {
                notice.remote_version.clone()
            } else {
                disk.as_ref()
                    .and_then(|v| v.get("data_version").and_then(Value::as_str))
                    .filter(|s| !s.is_empty())
                    .map(String::from)
                    .unwrap_or(cur_ver)
            };
            return json!({
                "data_version": data_version,
                "headline": notice.headline,
                "generated_at": notice.changelog_generated_at,
                "summary": notice.changelog_summary,
                "markdown": notice.changelog_markdown,
            });
        }
        if let Some(v) = disk {
            let (headline, generated_at, summary, markdown) = parse_changelog_value(&v);
            let data_version = v
                .get("data_version")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(String::from)
                .unwrap_or(cur_ver);
            return json!({
                "data_version": data_version,
                "headline": headline,
                "generated_at": generated_at,
                "summary": summary,
                "markdown": markdown,
            });
        }
        json!({
            "data_version": cur_ver,
            "headline": "",
            "generated_at": Value::Null,
            "summary": Value::Null,
            "markdown": "",
        })
    }

    pub fn spawn_update_poller(&self) {
        let mgr = self.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(UPDATE_POLL_STARTUP_DELAY_SECS)).await;
            loop {
                mgr.prune_expired_backups_and_staging();
                if !mgr.default_feed_url.trim().is_empty() {
                    let _ = mgr.refresh_update_notice(None).await;
                }
                tokio::time::sleep(Duration::from_secs(UPDATE_POLL_INTERVAL_SECS)).await;
            }
        });
    }

    fn stage_file_bytes(
        &self,
        tx_id: &str,
        rel: &str,
        expected_sha: &str,
        data: &[u8],
    ) -> Result<(), String> {
        Self::validate_tx_id(tx_id)?;
        Self::validate_rel_path(rel)?;
        let tx_dir = self.staging_root().join(tx_id);
        if !tx_dir.is_dir() {
            return Err("同步事务不存在或已过期".to_string());
        }
        let canon_tx = tx_dir
            .canonicalize()
            .map_err(|e| format!("解析暂存目录失败: {e}"))?;
        let actual_sha = Self::sha256_hex(data);
        let expected = expected_sha.trim().to_ascii_lowercase();
        if actual_sha != expected {
            return Err(format!(
                "文件 {rel} SHA-256 校验失败（期望 {expected}，实际 {actual_sha}）"
            ));
        }
        let dest = tx_dir.join(rel);
        if let Some(parent) = dest.parent() {
            fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let canon_parent = dest
            .parent()
            .ok_or_else(|| format!("路径无效: {rel}"))?
            .canonicalize()
            .map_err(|e| e.to_string())?;
        if !canon_parent.starts_with(&canon_tx) {
            return Err(format!("路径越界: {rel}"));
        }
        fs::write(&dest, data).map_err(|e| format!("写入暂存文件失败 ({rel}): {e}"))?;
        Ok(())
    }

    pub fn pull_status(&self) -> Value {
        let st = self.pull_job.lock().map(|g| g.clone()).unwrap_or_default();
        json!({
            "ok": true,
            "job": st,
        })
    }

    fn update_job(&self, f: impl FnOnce(&mut PullJobStatus)) {
        if let Ok(mut g) = self.pull_job.lock() {
            f(&mut g);
        }
    }

    /// 异步启动后台并发增量拉取（幂等防重入，立即返回任务状态；前端轮询 `/api/admin/data-sync/status` 即可看到实时进度）。
    pub fn start_pull_async(&self, feed_url_override: Option<&str>) -> Value {
        let feed_url = feed_url_override
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(self.default_feed_url.trim())
            .to_string();

        let job_snapshot = {
            let mut g = lock_unpoisoned(&self.pull_job);
            if g.state == "running" {
                return json!({
                    "ok": true,
                    "started": false,
                    "already_running": true,
                    "job": g.clone(),
                });
            }
            use rand::RngCore;
            let mut buf = [0u8; 8];
            rand::rngs::OsRng.fill_bytes(&mut buf);
            *g = PullJobStatus {
                state: "running".to_string(),
                job_id: hex::encode(buf),
                feed_url: feed_url.clone(),
                stage: "checking".to_string(),
                started_at: Some(warno_core::time_util::utc_now_rfc3339()),
                finished_at: None,
                remote_version: String::new(),
                total_files: 0,
                to_download: 0,
                downloaded: 0,
                skipped_unchanged: 0,
                bytes_downloaded: 0,
                message: "正在拉取远端 manifest.json 并比对本地 SHA-256...".to_string(),
                error: None,
                result: None,
            };
            g.clone()
        };

        let mgr = self.clone();
        let url_opt = if feed_url.is_empty() {
            None
        } else {
            Some(feed_url)
        };
        tokio::spawn(async move {
            let res = mgr.pull_from_feed_inner(url_opt.as_deref(), true).await;
            match res {
                Ok(v) => {
                    let ver = v
                        .get("data_version")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();
                    let dl = v.get("downloaded").and_then(Value::as_u64).unwrap_or(0);
                    let skip = v
                        .get("skipped_unchanged")
                        .and_then(Value::as_u64)
                        .unwrap_or(0);
                    mgr.update_job(|g| {
                        g.state = "done".to_string();
                        g.stage = "done".to_string();
                        g.finished_at = Some(warno_core::time_util::utc_now_rfc3339());
                        if !ver.is_empty() {
                            g.remote_version = ver.clone();
                        }
                        g.message = format!(
                            "热更完成：已切换至 {}（增量下载 {} 项，跳过未变 {} 项）",
                            if ver.is_empty() { "最新版" } else { &ver },
                            dl,
                            skip
                        );
                        g.error = None;
                        g.result = Some(v);
                    });
                }
                Err(e) => {
                    mgr.update_job(|g| {
                        g.state = "error".to_string();
                        g.stage = "error".to_string();
                        g.finished_at = Some(warno_core::time_util::utc_now_rfc3339());
                        g.message = format!("热更失败：{e}");
                        g.error = Some(e);
                    });
                }
            }
        });

        json!({
            "ok": true,
            "started": true,
            "already_running": false,
            "job": job_snapshot,
        })
    }

    /// 从云端 `manifest.json`（GitHub Releases / R2 / CF Pages）按 SHA-256 并发增量拉取、流式直写盘并热切换。
    pub async fn pull_from_feed(&self, feed_url_override: Option<&str>) -> Result<Value, String> {
        self.pull_from_feed_inner(feed_url_override, false).await
    }

    async fn pull_from_feed_inner(
        &self,
        feed_url_override: Option<&str>,
        track_job: bool,
    ) -> Result<Value, String> {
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
        let mgr_scan = self.clone();
        let manifest_scan = manifest.clone();
        let feed_url_owned = feed_url.to_string();
        let (remote_ver, total_files, skipped_unchanged, to_download, tx_id, tx_dir) =
            run_blocking_bounded(
                "扫描本地数据差异",
                HEAVY_BLOCKING_EXEC_TIMEOUT,
                move || -> Result<_, String> {
                    let files = manifest_scan
                        .get("files")
                        .and_then(Value::as_array)
                        .ok_or_else(|| "manifest.json 缺少 files 数组".to_string())?;
                    let base_url = manifest_scan
                        .get("base_url")
                        .and_then(Value::as_str)
                        .map(String::from)
                        .unwrap_or_else(|| {
                            feed_url_owned
                                .rsplit_once('/')
                                .map(|(dir, _)| dir.to_string())
                                .unwrap_or_else(|| feed_url_owned.clone())
                        });
                    let remote_ver = manifest_scan
                        .get("data_version")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();

                    let mut to_download: Vec<(String, String, String)> = Vec::new();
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
                        if mgr_scan.file_matches_local_sha256(rel, sha) {
                            skipped_unchanged += 1;
                            continue;
                        }
                        let dl_url = f
                            .get("url")
                            .and_then(Value::as_str)
                            .map(String::from)
                            .unwrap_or_else(|| {
                                format!("{}/{}", base_url.trim_end_matches('/'), rel)
                            });
                        to_download.push((rel.to_string(), sha.to_string(), dl_url));
                    }
                    let total_files = files.len();
                    let beg = mgr_scan.begin()?;
                    let tx_id = beg["tx_id"]
                        .as_str()
                        .ok_or_else(|| "数据更新事务缺少 tx_id".to_string())?
                        .to_string();
                    let tx_dir = mgr_scan.staging_root().join(&tx_id);
                    Ok((
                        remote_ver,
                        total_files,
                        skipped_unchanged,
                        to_download,
                        tx_id,
                        tx_dir,
                    ))
                },
            )
            .await??;

        let total_dl = to_download.len();
        if track_job {
            self.update_job(|g| {
                g.stage = if total_dl > 0 {
                    "downloading".to_string()
                } else {
                    "committing".to_string()
                };
                g.remote_version = remote_ver.clone();
                g.total_files = total_files;
                g.to_download = total_dl;
                g.skipped_unchanged = skipped_unchanged;
                g.message = if total_dl > 0 {
                    format!(
                        "正在并发下载 {total_dl} 个变动文件（跳过未变 {skipped_unchanged} 项）..."
                    )
                } else {
                    "全部文件哈希一致，正在校验提交清单...".to_string()
                };
            });
        }

        // 16 并发 Keep-Alive 流式下载 + SHA-256 校验直写暂存盘（零全量内存囤积）
        let mut dl_stream = stream::iter(to_download.into_iter().map(|(rel, sha, dl_url)| {
            let mgr = self.clone();
            let tx = tx_id.clone();
            async move {
                let mut last_err = String::new();
                for attempt in 0..=PULL_FILE_RETRIES {
                    match fetch_url_bytes(&dl_url, 30, MAX_FEED_DOWNLOAD_BYTES).await {
                        Ok(bytes) => {
                            let sz = bytes.len() as u64;
                            let mgr_w = mgr.clone();
                            let tx_w = tx.clone();
                            let rel_w = rel.clone();
                            let sha_w = sha.clone();
                            let stage_res = run_blocking_bounded(
                                "暂存补丁文件落盘",
                                DEFAULT_BLOCKING_EXEC_TIMEOUT,
                                move || mgr_w.stage_file_bytes(&tx_w, &rel_w, &sha_w, &bytes),
                            )
                            .await
                            .and_then(|r| r);
                            match stage_res {
                                Ok(()) => return Ok((rel, sz)),
                                Err(e) => last_err = e,
                            }
                        }
                        Err(e) => last_err = format!("{rel}: {e}"),
                    }
                    if attempt < PULL_FILE_RETRIES {
                        let backoff_ms = if attempt == 0 { 300 } else { 800 };
                        tokio::time::sleep(Duration::from_millis(backoff_ms)).await;
                    }
                }
                Err(last_err)
            }
        }))
        .buffer_unordered(PULL_CONCURRENCY);

        let mut downloaded = 0usize;
        let mut bytes_downloaded = 0u64;
        while let Some(item) = dl_stream.next().await {
            match item {
                Ok((_rel, sz)) => {
                    downloaded += 1;
                    bytes_downloaded += sz;
                    if track_job && (downloaded == total_dl || downloaded.is_multiple_of(8)) {
                        self.update_job(|g| {
                            g.downloaded = downloaded;
                            g.bytes_downloaded = bytes_downloaded;
                            g.message = format!(
                                "正在下载增量补丁：{downloaded} / {total_dl}（跳过未变 {skipped_unchanged} 项）"
                            );
                        });
                    }
                }
                Err(e) => {
                    let _ = tokio::fs::remove_dir_all(&tx_dir).await;
                    return Err(format!(
                        "增量拉取中断（已完成 {downloaded}/{total_dl}）：{e}"
                    ));
                }
            }
        }

        if track_job {
            self.update_job(|g| {
                g.downloaded = downloaded;
                g.bytes_downloaded = bytes_downloaded;
                g.stage = "committing".to_string();
                g.message = "下载校验完成，正在原子替换落盘并热推至所有在线节点...".to_string();
            });
        }

        let ver = manifest.get("data_version").and_then(Value::as_str);
        let res_commit = self.commit(&tx_id, ver, true, Some(&manifest)).await;
        let mut res = match res_commit {
            Ok(v) => v,
            Err(e) => {
                let _ = fs::remove_dir_all(&tx_dir);
                return Err(e);
            }
        };
        if let Some(m) = res.as_object_mut() {
            m.insert("downloaded".to_string(), json!(downloaded));
            m.insert("skipped_unchanged".to_string(), json!(skipped_unchanged));
            m.insert("bytes_downloaded".to_string(), json!(bytes_downloaded));
        }
        Ok(res)
    }
}

pub fn changelog_url_for_feed(feed_url: &str) -> Option<String> {
    let base = feed_url.split('?').next().unwrap_or("").trim();
    if base.is_empty() {
        return None;
    }
    let (dir, _) = base.rsplit_once('/')?;
    Some(format!("{dir}/latest_changelog.json"))
}

fn truncate_utf8_bytes(s: &str, max_bytes: usize) -> String {
    if s.len() <= max_bytes {
        return s.to_string();
    }
    let mut end = max_bytes.min(s.len());
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}\n...", &s[..end])
}

fn parse_changelog_value(v: &Value) -> (String, Option<String>, Option<Value>, String) {
    let headline = v
        .get("headline")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let generated_at = v
        .get("generated_at")
        .and_then(Value::as_str)
        .map(String::from);
    let console = v.get("console").cloned();
    let markdown_raw = v.get("markdown").and_then(Value::as_str).unwrap_or("");
    let markdown = truncate_utf8_bytes(markdown_raw, MAX_CHANGELOG_MD_BYTES);
    (headline, generated_at, console, markdown)
}

pub fn parse_changelog_fields(raw: &[u8]) -> (String, Option<String>, Option<Value>, String) {
    let Ok(v) = serde_json::from_slice::<Value>(raw) else {
        return (String::new(), None, None, String::new());
    };
    parse_changelog_value(&v)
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

pub fn prune_backups_and_staging_in(backups_root: &Path, staging_root: &Path, now: SystemTime) {
    let age_secs =
        |mtime: SystemTime| -> u64 { now.duration_since(mtime).map(|d| d.as_secs()).unwrap_or(0) };
    if let Ok(rd) = fs::read_dir(backups_root) {
        let mut recent: Vec<(SystemTime, PathBuf)> = Vec::new();
        for ent in rd.flatten() {
            let p = ent.path();
            let name = ent.file_name();
            let Some(name_str) = name.to_str() else {
                continue;
            };
            if !name_str.starts_with("bak-") || !p.is_dir() {
                continue;
            }
            let Ok(meta) = fs::metadata(&p) else {
                continue;
            };
            let Ok(mtime) = meta.modified() else {
                continue;
            };
            if age_secs(mtime) > BACKUP_MAX_AGE_SECS {
                let _ = fs::remove_dir_all(&p);
            } else {
                recent.push((mtime, p));
            }
        }
        recent.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.cmp(&a.1)));
        for (_, p) in recent.into_iter().skip(MAX_BACKUPS) {
            let _ = fs::remove_dir_all(&p);
        }
    }
    if let Ok(rd) = fs::read_dir(staging_root) {
        for ent in rd.flatten() {
            let p = ent.path();
            let Ok(meta) = fs::symlink_metadata(&p) else {
                continue;
            };
            let Ok(mtime) = meta.modified() else {
                continue;
            };
            if age_secs(mtime) > STAGING_MAX_AGE_SECS {
                if meta.file_type().is_dir() {
                    let _ = fs::remove_dir_all(&p);
                } else {
                    let _ = fs::remove_file(&p);
                }
            }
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

    #[test]
    fn stage_file_bytes_verifies_sha256_and_writes_directly() {
        let dir = tempfile::tempdir().unwrap();
        let data_root = dir.path().to_path_buf();
        let images_dir = data_root.join("web/images");
        let store = Arc::new(Store::new(Vec::new(), "r217300".to_string()));
        let eng = Arc::new(RwLock::new(DeckEngine::load_from_dir(
            &data_root.join("meta"),
        )));
        let ops = OpsBridge::new(store.clone(), None, None, eng.clone());
        let mgr = DataSyncManager::new(
            data_root.clone(),
            images_dir,
            String::new(),
            store,
            eng,
            ops,
        );

        let tx_id = mgr.begin().unwrap()["tx_id"].as_str().unwrap().to_string();
        let payload = b"hello-webp";
        let good_sha = DataSyncManager::sha256_hex(payload);

        // 错误哈希必须拒写
        assert!(
            mgr.stage_file_bytes(&tx_id, "images/units/99.webp", "deadbeef", payload)
                .is_err()
        );
        // 正确哈希直写暂存盘
        mgr.stage_file_bytes(&tx_id, "images/units/99.webp", &good_sha, payload)
            .unwrap();
        let staged = data_root
            .join("data/.sync_staging")
            .join(&tx_id)
            .join("images/units/99.webp");
        assert_eq!(fs::read(staged).unwrap(), payload);

        // 初始任务状态应为 idle
        let st = mgr.pull_status();
        assert_eq!(st["ok"], true);
        assert_eq!(st["job"]["state"], "idle");
    }

    #[test]
    fn changelog_url_for_feed_derives_sibling_json() {
        assert_eq!(
            changelog_url_for_feed("https://a.com/warno-data/manifest.json"),
            Some("https://a.com/warno-data/latest_changelog.json".to_string())
        );
        assert_eq!(
            changelog_url_for_feed("https://a.com/warno-data/manifest.json?t=123&v=2"),
            Some("https://a.com/warno-data/latest_changelog.json".to_string())
        );
        assert_eq!(changelog_url_for_feed(""), None);
        assert_eq!(changelog_url_for_feed("manifest.json"), None);
    }

    #[test]
    fn parse_changelog_fields_extracts_summary_and_truncates_utf8() {
        let long_md = "更新说明🎮".repeat(1000);
        let raw = json!({
            "headline": "新赛季平衡性调整",
            "generated_at": "2026-12-27T00:00:00Z",
            "console": { "added": 3, "removed": 1 },
            "markdown": long_md
        });
        let (headline, generated_at, console, markdown) =
            parse_changelog_fields(raw.to_string().as_bytes());
        assert_eq!(headline, "新赛季平衡性调整");
        assert_eq!(generated_at.as_deref(), Some("2026-12-27T00:00:00Z"));
        assert_eq!(console, Some(json!({ "added": 3, "removed": 1 })));
        assert!(markdown.ends_with("\n..."));
        assert!(markdown.len() <= MAX_CHANGELOG_MD_BYTES + 4);
        let body = markdown.strip_suffix("\n...").unwrap_or(&markdown);
        assert!(body.len() <= MAX_CHANGELOG_MD_BYTES);
        assert!(std::str::from_utf8(body.as_bytes()).is_ok());

        let (h, g, c, m) = parse_changelog_fields(b"not-json");
        assert!(h.is_empty());
        assert!(g.is_none());
        assert!(c.is_none());
        assert!(m.is_empty());

        assert_eq!(truncate_utf8_bytes("短文本", 100), "短文本");
        let cut = truncate_utf8_bytes("中文字符", 4);
        assert_eq!(cut, "中\n...");
    }

    #[tokio::test]
    async fn commit_clears_update_notice_banner_immediately() {
        let dir = tempfile::tempdir().unwrap();
        let data_root = dir.path().to_path_buf();
        let images_dir = data_root.join("web/images");
        fs::create_dir_all(data_root.join("meta")).unwrap();
        let store = Arc::new(Store::new(Vec::new(), "r217301".to_string()));
        let eng = Arc::new(RwLock::new(DeckEngine::load_from_dir(
            &data_root.join("meta"),
        )));
        let ops = OpsBridge::new(store.clone(), None, None, eng.clone());
        let mgr = DataSyncManager::new(
            data_root.clone(),
            images_dir,
            String::new(),
            store.clone(),
            eng,
            ops,
        );
        {
            let mut n = mgr.update_notice.lock().unwrap();
            n.has_update = true;
            n.current_version = "r217301".to_string();
            n.remote_version = "r217302".to_string();
            n.changed_files = 2;
            n.changed_meta = vec!["meta/unit_names.json".to_string()];
            n.changed_images_count = 1;
            n.estimated_download_bytes = 4096;
            n.error = Some("old error".to_string());
            n.headline = "测试更新标题".to_string();
            n.changelog_markdown = "## 测试更新\n- 改动".to_string();
            n.changelog_generated_at = Some("2026-12-27T00:00:00Z".to_string());
        }
        let tx_id = mgr.begin().unwrap()["tx_id"].as_str().unwrap().to_string();
        let payload = b"{\"ok\":true}";
        let sha = DataSyncManager::sha256_hex(payload);
        mgr.stage_file_bytes(&tx_id, "data/maps_pool.json", &sha, payload)
            .unwrap();
        mgr.commit(&tx_id, Some("r217302"), false, None)
            .await
            .unwrap();

        let notice = mgr.update_notice.lock().unwrap().clone();
        assert_eq!(store.data_version(), "r217302");
        assert_eq!(notice.current_version, "r217302");
        assert!(!notice.has_update);
        assert_eq!(notice.changed_files, 0);
        assert!(notice.changed_meta.is_empty());
        assert_eq!(notice.changed_images_count, 0);
        assert_eq!(notice.estimated_download_bytes, 0);
        assert!(notice.checked_at.is_some());
        assert!(notice.error.is_none());
        assert_eq!(notice.headline, "测试更新标题");
        assert_eq!(notice.changelog_markdown, "## 测试更新\n- 改动");
        assert_eq!(
            notice.changelog_generated_at.as_deref(),
            Some("2026-12-27T00:00:00Z")
        );
    }

    fn set_mtime(path: &Path, t: SystemTime) {
        let file = {
            #[cfg(windows)]
            {
                use std::os::windows::fs::OpenOptionsExt;
                fs::OpenOptions::new()
                    .access_mode(0x0000_0100) // FILE_WRITE_ATTRIBUTES
                    .custom_flags(0x0200_0000) // FILE_FLAG_BACKUP_SEMANTICS
                    .open(path)
                    .unwrap()
            }
            #[cfg(not(windows))]
            {
                fs::File::open(path).unwrap()
            }
        };
        file.set_times(fs::FileTimes::new().set_modified(t))
            .unwrap();
    }

    #[test]
    fn prune_backups_and_staging_enforces_age_limits() {
        let dir = tempfile::tempdir().unwrap();
        let backups = dir.path().join("data/.sync_backups");
        let staging = dir.path().join("data/.sync_staging");
        fs::create_dir_all(&backups).unwrap();
        fs::create_dir_all(&staging).unwrap();
        let now = SystemTime::now();

        let old_bak = backups.join("bak-very-old");
        let recent_bak = backups.join("bak-recent");
        fs::create_dir_all(&old_bak).unwrap();
        fs::create_dir_all(&recent_bak).unwrap();
        set_mtime(&old_bak, now - Duration::from_secs(8 * 86_400));
        set_mtime(&recent_bak, now - Duration::from_secs(86_400));

        let old_stage_dir = staging.join("tx-old-dir");
        let old_stage_file = staging.join("tx-old-file");
        let new_stage_dir = staging.join("tx-new-dir");
        let new_stage_file = staging.join("tx-new-file");
        fs::create_dir_all(&old_stage_dir).unwrap();
        fs::write(old_stage_dir.join("a.json"), b"old").unwrap();
        fs::write(&old_stage_file, b"old").unwrap();
        fs::create_dir_all(&new_stage_dir).unwrap();
        fs::write(new_stage_dir.join("b.json"), b"new").unwrap();
        fs::write(&new_stage_file, b"new").unwrap();
        set_mtime(&old_stage_dir, now - Duration::from_secs(25 * 3600));
        set_mtime(&old_stage_file, now - Duration::from_secs(25 * 3600));
        set_mtime(&new_stage_dir, now - Duration::from_secs(3600));
        set_mtime(&new_stage_file, now - Duration::from_secs(3600));

        prune_backups_and_staging_in(&backups, &staging, now);

        assert!(!old_bak.exists());
        assert!(recent_bak.exists());
        assert!(!old_stage_dir.exists());
        assert!(!old_stage_file.exists());
        assert!(new_stage_dir.exists());
        assert!(new_stage_file.exists());
    }

    #[test]
    fn latest_changelog_snapshot_falls_back_to_disk_cache() {
        let dir = tempfile::tempdir().unwrap();
        let data_root = dir.path().to_path_buf();
        let images_dir = data_root.join("web/images");
        fs::create_dir_all(data_root.join("meta")).unwrap();
        fs::write(
            data_root.join("meta/latest_changelog.json"),
            json!({
                "data_version": "r217302",
                "headline": "新赛季更新",
                "generated_at": "2026-12-27T00:00:00Z",
                "console": { "units_added": 2 },
                "markdown": "## 更新\n- 单位调整"
            })
            .to_string(),
        )
        .unwrap();
        let store = Arc::new(Store::new(Vec::new(), "r217301".to_string()));
        let eng = Arc::new(RwLock::new(DeckEngine::load_from_dir(
            &data_root.join("meta"),
        )));
        let ops = OpsBridge::new(store.clone(), None, None, eng.clone());
        let mgr = DataSyncManager::new(data_root, images_dir, String::new(), store, eng, ops);
        let snap = mgr.latest_changelog_snapshot();
        assert_eq!(snap["data_version"], "r217302");
        assert_eq!(snap["headline"], "新赛季更新");
        assert_eq!(snap["generated_at"], "2026-12-27T00:00:00Z");
        assert_eq!(snap["summary"], json!({ "units_added": 2 }));
        assert_eq!(snap["markdown"], "## 更新\n- 单位调整");
    }
}
