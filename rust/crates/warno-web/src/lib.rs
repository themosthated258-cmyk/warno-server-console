//! `warno-web` 库入口：供统一单文件 `warno`（`warno-cli`）复用。

pub mod agent_client;
pub mod app_update;
pub mod avatars;
pub mod data_sync;
pub mod db;
pub mod ops;
pub mod server;
pub mod stats_db;
pub mod store;
pub mod traffic;

pub use db::run_init_admin;
pub use server::{DEFAULT_DATA_FEED_URL, WEB_VERSION, WebConfig, run_web};
