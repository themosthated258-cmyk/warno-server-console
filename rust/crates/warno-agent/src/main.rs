//! `warno-agent` 兼容入口（正式推荐统一单文件 `warno`）。

#[tokio::main]
async fn main() {
    let code = warno_agent::run_from_args(std::env::args().collect()).await;
    if code != 0 {
        std::process::exit(code);
    }
}
