//! `warno-web` 库入口：供统一单文件 `warno`（`warno-cli`）复用。

#![forbid(unsafe_code)]

pub mod agent_client;
pub mod app_update;
pub mod avatars;
pub mod data_sync;
pub mod db;
pub mod observability;
pub mod ops;
pub mod registry_sync;
pub mod server;
pub mod stats_db;
pub mod store;
pub mod traffic;

pub use db::run_init_admin;
pub use server::{
    BODY_READ_TIMEOUT_S, DEFAULT_DATA_FEED_URL, GRACEFUL_SHUTDOWN_TIMEOUT_S, MAX_BODY_BYTES,
    MAX_SYNC_BODY_BYTES, UPLOAD_BODY_READ_TIMEOUT_S, WEB_VERSION, WebConfig, run_web,
    run_web_with_shutdown, run_web_with_shutdown_and_body_timeouts,
};
