//! WARNO 控制器 2.0 共享核心库（阶段 0 骨架）。

/// 返回当前工作区核心库版本号，用于阶段 0 链路冒烟验证。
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
