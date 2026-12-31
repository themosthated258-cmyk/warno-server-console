# WARNO Server Console 2.0（WARNO 服务器控制台 · 0.8.1 Beta）

[![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg)](LICENSE)
[![Release](https://img.shields.io/badge/release-v0.8.1--beta.1-blue.svg)](../../releases)

面向多节点 / 多容器 **WARNO 专用服务器**的纯 Rust 单文件控制台、实时卡组保安与游戏数据一键解包套件。

---

## 30 秒极速上手（公开分发版 3 种用法）

> 所有命令、教程与配置中的 IP、域名、邮箱、Token、密码均为占位符，请替换成你自己的值，
> 切勿把真实凭据提交到公开仓库或聊天记录。

### 方式 1：一行命令在线体检 / 无损接入 / 升级（Linux）

先对服务器做一次**纯只读全盘体检**（零写入，自动查房间、RCON 暴露、各房封禁人数与差异/坏行、配置隐患）：

```bash
curl -fsSL https://raw.githubusercontent.com/themosthated258-cmyk/warno-server-console/main/install.sh -o /tmp/warno-install.sh && sudo bash /tmp/warno-install.sh inspect
```

已有 WARNO 房间、想无损接入三件套（先只读体检 + 输入随机 4 位人工确认码 + 自动在各房 `settings/backup/` 留存接入前原始备份，绝不覆盖任何房间配置）：

```bash
sudo bash /tmp/warno-install.sh attach
```

老服多房间封禁不一致，或想导入外部旧黑名单并自动清洗 `#` 注释与溢出时间戳（`<= 2147483647`）：

```bash
sudo bash /tmp/warno-install.sh adopt-bans --dry-run
sudo bash /tmp/warno-install.sh adopt-bans --import-bans /path/to/old_bans.ini
```

远程从节点（仅装 `agent` + `watchdog`）或后续一键升级，直接把末尾换成 `node` / `upgrade` / `doctor`：

```bash
curl -fsSL https://raw.githubusercontent.com/themosthated258-cmyk/warno-server-console/main/install.sh -o /tmp/warno-install.sh && sudo bash /tmp/warno-install.sh upgrade
```

> 全新空机需要一并创建 WARNO 游戏房间容器（`fresh`）时，请直接用下方「方式 2」下载整合包解压后运行 `sudo bash install.sh fresh`（内含 `deploy/warno-deploy.sh` 与离线二进制）。

- 纯只读体检用 `inspect`：零写入全面盘点系统、端口、房间配置雷区与各房封禁差异。
- 全新空机用 `fresh`：一条龙完成开服、安装 `warno` 二进制、部署 `agent` / `watchdog` / `web`
  三件套、初始化超管、可选开启凌晨 4 点自动安全升级，并跑 `doctor` 终检。
- 已有老服用 `attach`：先只读体检，确认后自动在各房 `settings/backup/` 留存接入前原始配置备份，
  再补装三件套，并可按需把各房封禁名单无缝清洗对齐。
- 封禁无缝衔接用 `adopt-bans`：先备份原文件再清洗 `#` 注释与溢出时间戳，把多房与可选外部黑名单取真并集原子写入全部房间，且自动同步进网页封禁列表。
- 远程从节点用 `node`：只装 `agent` + `watchdog`，并打印主控机 `config.json` 占位对接模板。
- 所有写操作前均强制**非交互拦截 + 随机 4 位人工确认码**（防止 AI/脚本擅自偷跑）；预览可加 `--dry-run`。

### 方式 2：下载 Release 群发 / 离线整合包

到 [Releases](../../releases) 下载：

- **Linux 群发/网盘整合包**：`warno-server-console-<TAG>-linux-x86_64.tar.gz`
  内含 `warno` 二进制、`install.sh`、`README.md`、`LICENSE`、`deploy/` 全套脚本/教程/AI 提示词/
  4 套案例与 `快速开始.txt`。解压后一行离线安装（脚本会自动探测同目录的 `./warno`）：

  ```bash
  tar -xzf warno-server-console-<TAG>-linux-x86_64.tar.gz
  cd warno-server-console
  sudo bash install.sh fresh
  ```

- **Windows 工具整合包**：`warno-tools-<TAG>-windows-x86_64.zip`
  内含 `warno-tools.exe`、`tools/一键更新游戏数据.bat`、`tools/update_warno_data.ps1`、
  `tools/generate_data_changelog.py`、`README.md` 与 `LICENSE`，用于在 Windows 上多核解包
  Steam WARNO 游戏数据、转码 WebP 卡图并生成更新源。
- 也可只下载两个独立单文件：`warno-linux-x86_64-musl` 与 `warno-tools-windows-x86_64.exe`。
- 全部 4 个产物均附带 `SHA256SUMS.txt` 与 **SLSA Build Provenance** 溯源证明，可用
  `sha256sum -c SHA256SUMS.txt` 与 `gh attestation verify <文件> -R <OWNER>/<REPO>` 验真。

### 方式 3：交给 AI 助手两段式安全部署（防 DSH / Agent 偷跑）

直接打开 [`deploy/AI一键部署提示词.md`](deploy/AI一键部署提示词.md)，按内置的**物理断电两段式**操作：
1. **先只发「阶段 1：纯只读体检提示词」**（正文零安装命令，AI 只能运行只读 `inspect` 并输出体检表与 6 道选择题，想偷跑也没命令可跑）；
2. **你看完报告亲手填好《站长拍板决策单》后，再发「阶段 2：施工提示词」**——AI 只能按你的勾选结果分步执行，且遇到 `install.sh` 的随机 4 位人工确认码时必须由你本人确认。

---

## 零打扰满血自动更新

- **网页端「一键全量更新中心」**：`warno-web` 后台每 24 小时巡检新版并在超管顶部弹出横幅；进入更新中心即可完成**程序升级 + 脚本自更新 + 游戏数据热更 + 更新日志查看 + 升级日志只读查看**（`/var/log/warno-upgrade.log`），还可勾选主控机与全部在线远程从节点一键安全升级（通过独立 `warno-upgrade.service` / `warno-upgrade-force.service` + 零参数窄权限白名单触发，脱离 Web 进程树绝不中断、先升从节点再升主控、升级完自动重连刷新界面）。
- **命令行一键安全升级**：`sudo bash install.sh upgrade`（或 `curl ... | sudo bash -s -- upgrade`，已支持真实终端 `/dev/tty` 读随机 4 位确认码）自动比对 GitHub Release 最新版本；版本已一致时零写入零重启直接退出。有新版本则下载 `warno-linux-x86_64-musl` 与 `SHA256SUMS.txt` 强校验 SHA-256，验证新二进制 `--version` 可执行，备份旧二进制为 `/usr/local/bin/warno.bak-<时间戳>`，用同分区临时文件 + `mv -f` **原子替换**（绝不直接覆盖运行中的文件）。
- **只重启控制台，不碰游戏房**：仅检测并重启处于 `active` 的 `warno-agent` / `warno-watchdog` /
  `warno-web`，随后最多等 10 秒逐个验证恢复 `active`，若 `warno-web` 在跑还验证
  `/api/health` 返回 200。**绝不重启任何 Docker 游戏容器**。
- **失败自动回滚**：任一服务 10 秒内未恢复或健康检查失败，立即还原 `.bak-<时间戳>`、重新拉起
  原有服务、输出醒目红色告警并以退出码 1 结束；备份保底保留最新 1 份、最多保留 5 份，并每日自动清理超过 7 天的备份与 24 小时临时残留（`cleanup-backups`，可通过 `warno-cleanup.timer` 或手动执行）。
- **手动回滚**：`sudo bash install.sh rollback` 一键回滚至最近一次 `.bak-*` 并重启本机正在跑的
  控制台服务。
- **可选凌晨 4 点自动升级**：`sudo bash install.sh auto-upgrade enable` 开启
  `warno-auto-upgrade.timer`（每天 `04:00`，带 0~30 分钟随机抖动，错过会补跑），由
  `/usr/local/sbin/warno-install.sh upgrade --auto` 执行同样的强校验 + 原子替换 + 失败回滚流程；
  关闭用 `disable`，查看用 `status`。
- **超管新版提醒**：即使不开启自动升级，`warno-web` 也会每 24 小时巡检数据/程序更新并在发现
  新版本时仅向超级管理员显示顶部提醒横幅，可一键安全升级或查看更新摘要。

## 三重防旧缓存机制（管理员永不看旧界面/旧数据）

1. **入口页禁缓存**：`warno-web` 对 `/` 与 `/index.html` 统一下发
   `Cache-Control: no-store, no-cache, must-revalidate`；哈希资源使用 `immutable`。Nginx 示例
   模板对 `/` 与 `/index.html` 额外 `proxy_cache off`，并彻底移除旧的 `root .../web/static`。
2. **切回强拉**：页面切回/重新聚焦时主动强制校验并拉取最新入口与数据，避免标签页长期驻留旧版本。
3. **新版界面智能自动刷新**：检测到新版本前端资源后自动提示并刷新到新界面，无需管理员手动清缓存。

---

## 核心特性

- **毫秒级卡组禁限与强制锁卡组（0.8.1 Beta 新增）**：Linux 端采用内核 `inotify` 目录监听实现毫秒级日志唤醒与同批次合并去重，杜绝快切卡组绕过；支持「全锁定」与「按师锁定」双模式强制卡组锁及可选「同时锁阵营」，跨阵营默认暂停提示不硬推，开局后自动静默零 RCON 干扰，本局打完自动解锁。
- **90 天玩家历史卡组留档**：本地 `warno_stats.db` 自动按去重规则留存近 90 天玩家卡组，支持在卡组抽屉与玩家档案页随时查阅、复制或一键回推。
- **公益社区玩家速查库（默认开启，可随时一键关闭）**：面向分发版服主的跨服 EugNet ID ↔ Steam64 多服交叉印证工具（托管于免费 Cloudflare Workers + D1，零后门、零共享硬编码密钥、24 小时变更去重、3 秒超时静默降级）。
  - **严格仅共享 5 项公开字段**：`eugnet_id`、`steam64`、玩家昵称、公开站点代号（默认匿名 `服主#xxxx`，绝不上报私密房间名）、最后出现时间。
  - **绝对不上传**：玩家 IP、卡组代码、管理密码/Token、原始房间配置。
  - **随时可关**：在超管后台「系统管理 → 数据与程序更新」中一键关闭，或启动时设环境变量 `WARNO_REGISTRY_ENABLED=0`（关闭后 0 外网请求）。

- **极致轻量（原生适配 1C1G）**：服务端编译为单个纯静态 Linux 二进制 `warno`
  （`x86_64-unknown-linux-musl` + `mimalloc` + 进程级禁用 2MB 透明大页 + 角色线程上限 +
  心跳去噪增量推送），无 Python/Node 运行时依赖；托管 10 个真实游戏房间长稳运行时，
  `warno-agent` + `warno-web` + `warno-watchdog` 三件套真实物理内存（PSS）仅约 **50–65 MB**。
- **现代前端内嵌与图床自动兜底**：Vue 3 + TypeScript + Tailwind CSS（Apple HIG 风格）直接编译并
  内嵌进 `warno` 单文件，零额外前端部署步骤；支持独立图床 CDN 与同源 Nginx 磁盘零拷贝直出，
  外链异常时前端自动无缝回退同源图床。
- **数据解包与热更新流水线**：Windows 工具 `warno-tools.exe` 支持多核并发解包 Steam WARNO
  游戏数据（地图、师团、单位属性、WebP 卡图与 9 大战术数值数据集），支持直推自建服务器或发布到
  公开静态数据仓库免重启热更。
- **冷启动一键热更与 Steam 头像免配即用**：首次登录超管后台，在【系统管理 → 数据与程序更新】点一次
  **【一键 SHA-256 增量热更】**，即可免重启拉齐全部 3,484 项官方中文译名、师徽与兵牌图；玩家 Steam
  头像默认免 Key 自动通过海外服务端代理并本地 7 天磁盘缓存直出（多房服主也可按教程可选配置 `STEAM_API_KEY`
  开启 100 人批量极速模式）。

## 组件一览

| 产物 / 目录 | 平台 | 用途 |
|---|---|---|
| `warno`（`rust/crates/warno-cli`） | Linux (`x86_64-musl`) | 纯静态单文件，支持 `agent` / `web` / `watchdog` / `probe` / `doctor` / `install-service` / `init-admin` / `setup` / `run` 子命令（升级与回滚由 `install.sh` 完成） |
| `warno-tools.exe`（`rust/crates/warno-tools`） | Windows (`x86_64`) | 本地 WARNO 游戏数据解包、WebP 转码、战术数值导出、清单打包与热更推送工具 |
| `install.sh` | Linux | 纯 Rust 2.0 统一安装/体检/封禁衔接/升级/回滚/定时自动升级/过期清理入口（`inspect` / `fresh` / `attach` / `adopt-bans` / `node` / `upgrade` / `rollback` / `auto-upgrade` / `cleanup-backups` / `doctor`） |
| `web/frontend/` | Web SPA | Vue 3 + TypeScript 前端源码（构建后内嵌于 `warno` 二进制） |
| `tools/` | Windows | 游戏大版本更新一键同步脚本与自动更新日志生成器 |
| `deploy/` | Linux | 部署教程、AI 一键部署提示词、4 套 Web 入口实战案例与可选主机加固附录 |

## 部署文档与更新日志

- 版本演进与完整更新日志：[`CHANGELOG.md`](CHANGELOG.md)
- 完整部署教程、热更指南与处女机避坑大全：[`deploy/部署教程.md`](deploy/部署教程.md)
- 4 套实战 Web 入口案例（无域名 IP HTTPS / 域名 Certbot / Cloudflare Tunnel / SSH 隧道）：
  [`deploy/examples/README.md`](deploy/examples/README.md)
- 可直接复制给 AI 的分步征询部署提示词：[`deploy/AI一键部署提示词.md`](deploy/AI一键部署提示词.md)
- 可选主机加固（Fail2Ban / SSHD / 日志封顶 / BBR / UFW）：
  [`deploy/examples/APPENDIX-host-hardening-optional.md`](deploy/examples/APPENDIX-host-hardening-optional.md)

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

## 构建溯源与安全校验

- GitHub Release 产物均由 GitHub Actions 公开流水线从本仓库源码直接编译，并附带
  `SHA256SUMS.txt` 与 **SLSA Build Provenance** 溯源证明（可用 `gh attestation verify` 验真）。
- `warno-tools-windows-x86_64.exe` 目前为未签名的独立开源构建，若遇杀毒软件启发式拦截，
  可按上方说明自行从源码 `cargo build --release -p warno-tools` 编译使用。

---

## License

本项目采用 [MIT License](LICENSE) 开源。
