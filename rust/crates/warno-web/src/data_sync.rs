//! 游戏数据原子同步（`begin`/`upload`/`commit` + 滚动备份 3 份 + 同步后自动热推 `POST /meta`）与云端 `manifest.json` 拉取。

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as B64;
use chrono::Utc;
use futures_util::stream::{self, StreamExt};
use regex::Regex;
use serde::Serialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex as StdMutex, RwLock};
use std::time::Duration;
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
const PULL_CONCURRENCY: usize = 16;
const PULL_FILE_RETRIES: usize = 2;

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

#[derive(Clone)]
pub struct DataSyncManager {
    pub data_root: PathBuf,
    pub images_dir: PathBuf,
    pub default_feed_url: String,
    pub store: Arc<Store>,
    pub deck_engine: Arc<RwLock<DeckEngine>>,
    pub ops: OpsBridge,
    pub pull_job: Arc<StdMutex<PullJobStatus>>,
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
            .expect("parent")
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
            let mut g = self.pull_job.lock().expect("pull_job lock");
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
                started_at: Some(Utc::now().to_rfc3339()),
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
                        g.finished_at = Some(Utc::now().to_rfc3339());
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
                        g.finished_at = Some(Utc::now().to_rfc3339());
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
        let remote_ver = manifest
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
            if self.file_matches_local_sha256(rel, sha) {
                skipped_unchanged += 1;
                continue;
            }
            let dl_url = f
                .get("url")
                .and_then(Value::as_str)
                .map(String::from)
                .unwrap_or_else(|| format!("{}/{}", base_url.trim_end_matches('/'), rel));
            to_download.push((rel.to_string(), sha.to_string(), dl_url));
        }

        let total_files = files.len();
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

        let beg = self.begin()?;
        let tx_id = beg["tx_id"].as_str().expect("tx_id").to_string();
        let tx_dir = self.staging_root().join(&tx_id);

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
                            match mgr.stage_file_bytes(&tx, &rel, &sha, &bytes) {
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
                    let _ = fs::remove_dir_all(&tx_dir);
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
}
