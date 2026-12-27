# WARNO Server Console 2.0（WARNO 服务器控制台）

[![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg)](LICENSE)

面向多节点 / 多容器 **WARNO 专用服务器**的纯 Rust 单文件控制台、实时卡组保安与游戏数据一键解包套件。

- **极致轻量（原生适配 1C1G）**：服务端编译为单个纯静态 Linux 二进制 `warno`（`x86_64-unknown-linux-musl` + `mimalloc` + 进程级禁用 2MB 透明大页 + 角色线程上限 + 心跳去噪增量推送），无 Python/Node 运行时依赖；托管 10 个真实游戏房间长稳运行时，`warno-agent` + `warno-web` + `warno-watchdog` 三件套真实物理内存（PSS）仅约 **50–65 MB**。
- **现代前端内嵌与图床自动兜底**：Vue 3 + TypeScript + Tailwind CSS（Apple HIG 风格）直接编译并内嵌进 `warno` 单文件，零额外前端部署步骤；支持独立图床 CDN 与同源 Nginx 磁盘零拷贝直出，外链异常时前端自动无缝回退同源图床。
- **数据解包与热更新流水线**：Windows 工具 `warno-tools.exe` 支持多核并发解包 Steam WARNO 游戏数据（地图、师团、单位属性、WebP 卡图与 9 大战术数值数据集），支持直推自建服务器或发布到公开静态数据仓库免重启热更。

---

## 组件一览

| 产物 / 目录 | 平台 | 用途 |
|---|---|---|
| `warno`（`rust/crates/warno-cli`） | Linux (`x86_64-musl`) | 纯静态单文件，支持 `agent` / `web` / `watchdog` / `probe` / `doctor` / `setup` 子命令 |
| `warno-tools.exe`（`rust/crates/warno-tools`） | Windows (`x86_64`) | 本地 WARNO 游戏数据解包、WebP 转码、战术数值导出、清单打包与热更推送工具 |
| `web/frontend/` | Web SPA | Vue 3 + TypeScript 前端源码（构建至 `web/static/` 并内嵌于 `warno`） |
| `tools/` | Windows / Python | 游戏大版本更新一键同步脚本与自动更新日志生成器 |
| `deploy/` | Linux | systemd 单元模板、Nginx / Cloudflare Tunnel 实战部署示例与教程 |

---

## 核心功能

- **实时看板与名单自愈**：`warno-agent` 结合容器日志流与周期性 RCON 校验，实时同步在线玩家、阵营与房间状态，防止人数与阵营错乱。
- **全功能房控与可视化卡组保安**：跨房搜索玩家、一键换图/轮换池、实时 RCON 参数与 `variables.ini` 永久配置双轨隔离、全自动黑名单卡组检测拦截、网页端可视化改卡。
- **跨节点封禁协同与配置备份管理**：支持单房独立封禁、多节点跨服真并集同步（带 `dry_run` 预演对比、防单房解封“复活”排除项、无变更房间自动跳过与并发多房 RCON 实时踢封）；所有配置文件（`banned_clients.ini` / `variables.ini` / `maps.txt` / `admins.ini`）写入前自动归档至 `settings/backup/`（带时间、操作人、操作说明元数据索引），支持网页端可视化增删对比、一键回滚与清理。
- **安全与权限体系**：SQLite WAL 持久化 + `scrypt` 密码哈希 + 细粒度 RBAC 权限与操作审计；`warno-web` 默认仅监听 `127.0.0.1:8765`，支持反向代理与 Cloudflare Tunnel 零端口暴露部署。
- **云端数据热更新与自动巡检**：支持从静态数据 Feed 后台 16 并发 SHA-256 增量校验并流式直写盘热重载地图/单位/师团数据（实时进度条，无需重启游戏容器或 Web 服务）；后端每 24 小时自动巡检云端新版本并读取更新日志，发现更新时仅向超级管理员弹出顶部提醒横幅（支持一键热更、查看摘要或忽略本版本）。

---

## 从源码构建与测试

### 1. 前端构建与单测
```bash
cd web/frontend
npm install
npm run typecheck
npm run test
npm run build
```

### 2. Rust 全量检查与单测
```bash
cd rust
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace -- --test-threads=1
```

### 3. 编译发布产物
```bash
# Linux 纯静态服务端二进制
cd rust
cargo build --release --target x86_64-unknown-linux-musl -p warno-cli

# Windows 游戏数据解包工具
cd rust
cargo build --release -p warno-tools
```

---

## 部署文档

- 完整部署教程与排障指南：[`deploy/部署教程.md`](deploy/部署教程.md)
- 4 套实战 Web 入口案例（无域名 IP HTTPS / 域名 Certbot / Cloudflare Tunnel / SSH 隧道）：[`deploy/examples/README.md`](deploy/examples/README.md)

---

## 构建溯源与安全校验

- GitHub Release 产物均由 GitHub Actions 公开流水线从本仓库源码直接编译，并附带 `SHA256SUMS.txt` 与 **SLSA Build Provenance** 溯源证明（可用 `gh attestation verify` 验真）。
- `warno-tools-windows-x86_64.exe` 目前为未签名的独立开源构建，若遇杀毒软件启发式拦截，可按上方说明自行从源码 `cargo build --release -p warno-tools` 编译使用。

---

## License

本项目采用 [MIT License](LICENSE) 开源。
