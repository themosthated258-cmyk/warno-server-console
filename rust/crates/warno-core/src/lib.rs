//! WARNO 控制器 2.0 共享核心库。

#![forbid(unsafe_code)]

pub mod crypto;
pub mod deck;
pub mod eugen;
pub mod ini;
pub mod models;
pub mod rcon;
pub mod sync_util;
pub mod time_util;

/// 核心库统一错误类型。
#[derive(Debug, thiserror::Error)]
pub enum CoreError {
    #[error("{0}")]
    Validation(String),
    #[error("IO 错误: {0}")]
    Io(#[from] std::io::Error),
    #[error("JSON 错误: {0}")]
    Json(#[from] serde_json::Error),
    #[error("RCON 错误: {0}")]
    Rcon(String),
    #[error("TLS/加密错误: {0}")]
    Crypto(String),
}

pub type CoreResult<T> = Result<T, CoreError>;

/// 返回当前工作区核心库版本号。
pub const fn crate_version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_is_non_empty() {
        assert!(!crate_version().is_empty());
    }
}
