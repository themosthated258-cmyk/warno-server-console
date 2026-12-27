//! `warno-tools.exe`：本机 12 核并发 WARNO 解包、战术数值导出与云端 `manifest.json` 发布工具。

mod cndf;
mod dic;
mod edat;
mod ndf;
mod publish;
mod sources;
mod sync;
mod tactical;
mod tgv;

use clap::{Parser, Subcommand};
use std::path::PathBuf;

const TOOLS_VERSION: &str = match option_env!("WARNO_RELEASE_VERSION") {
    Some(v) => v,
    None => "0.8.0-beta.1",
};

#[derive(Parser)]
#[command(
    name = "warno-tools",
    version = TOOLS_VERSION,
    about = "WARNO 本机解包、战术数值导出与云端发版工具"
)]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// 12 核并发扫描本机 WARNO 目录并生成 meta/、images/、shared_export/ 及可选推送
    Sync {
        #[arg(long, default_value = r"E:\SteamLibrary\steamapps\common\WARNO")]
        game: PathBuf,
        #[arg(long, default_value = ".")]
        out_root: PathBuf,
        #[arg(long)]
        local_only: bool,
        #[arg(long, default_value = "")]
        push: String,
        #[arg(long)]
        push_only: bool,
        #[arg(long, default_value = "admin")]
        user: String,
        #[arg(long, default_value = "")]
        password: String,
        #[arg(long)]
        full: bool,
        #[arg(long)]
        skip_images: bool,
        #[arg(long)]
        no_archive: bool,
        #[arg(long)]
        check_only: bool,
        #[arg(long)]
        existing_meta: Option<PathBuf>,
    },
    /// 导出全套战术数值（火炮、航弹、火焰、燃烧温压、抗性矩阵、地形与常量）
    Export {
        #[arg(long)]
        zip: PathBuf,
        #[arg(long, default_value = r"E:\SteamLibrary\steamapps\common\WARNO")]
        game_dir: PathBuf,
        #[arg(long, default_value = "data/shared_export/tactical")]
        out: PathBuf,
        #[arg(long, default_value = "data/shared_export")]
        shared_dir: PathBuf,
        #[arg(long)]
        revision: Option<u32>,
    },
    /// 生成标准 manifest.json 与 SHA256SUMS.txt（对接 GitHub Releases / R2 / warno web 一键拉取）
    Publish {
        #[arg(long, default_value = ".")]
        source_root: PathBuf,
        #[arg(long)]
        out: PathBuf,
        #[arg(long, default_value = "")]
        base_url: String,
        #[arg(long)]
        include_images: bool,
        #[arg(long)]
        include_tactical: bool,
        #[arg(long)]
        dry_run: bool,
    },
}

fn main() {
    let cli = Cli::parse();
    let res = match cli.command {
        Commands::Sync {
            game,
            out_root,
            local_only,
            push,
            push_only,
            user,
            password,
            full,
            skip_images,
            no_archive,
            check_only,
            existing_meta,
        } => sync::run_sync(sync::SyncArgs {
            game_dir: game,
            out_root,
            local_only,
            push_url: push,
            push_only,
            user,
            password,
            full,
            skip_images,
            no_archive,
            check_only,
            existing_meta,
        }),
        Commands::Export {
            zip,
            game_dir,
            out,
            shared_dir,
            revision,
        } => tactical::run_export(tactical::ExportArgs {
            zip_path: zip,
            game_dir,
            out_dir: out,
            shared_dir,
            revision,
        }),
        Commands::Publish {
            source_root,
            out,
            base_url,
            include_images,
            include_tactical,
            dry_run,
        } => publish::run_publish(publish::PublishArgs {
            source_root,
            out_dir: out,
            base_url,
            include_images,
            include_tactical,
            dry_run,
        }),
    };
    if let Err(e) = res {
        eprintln!("错误：{e}");
        std::process::exit(1);
    }
}
