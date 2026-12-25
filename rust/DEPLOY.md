# WARNO 控制器 2.0（纯静态 Rust 版）平滑上线与一键回滚指南

> 适用范围：从 Python 基线标签 `v0.3.5-python-final` 平滑切换到纯静态 Rust 单文件版。
> 所有命令均遵循 **先备份、后只读预览、零重启游戏容器** 的安全原则。

---

## 1. 发行产物一览（零运行库依赖）

| 文件名 | 运行环境 | 作用 |
| :--- | :--- | :--- |
| `warno-linux-x86_64` | Linux x86_64（VPS1 / VPS3） | 服务端**唯一纯静态单文件**（分发合一、运行多进程隔离）：支持 `web`、`agent`（别名 `serve`）、`watchdog`、`probe`、`init-admin`、`doctor`、`install-service`、`run`；也支持 BusyBox 式 `argv[0]` 软链自动识别（如软链成 `warno-agent` 或 `warno-web`）。 |
| `warno-windows-x86_64.exe` | Windows x64 | 与 Linux 版同源的 Windows 服务端测试/本地控制台单文件（零 VC++/UCRT DLL）。 |
| `warno-tools-windows-x86_64.exe` | Windows x64（本机） | 本机 12 核并发解包（`sync`）、全套战术数值导出（`export`）、云端发布包生成（`publish`）。 |
| `SHA256SUMS.txt` | 通用 | 上述 3 个产物的 SHA-256 校验值。 |

---

## 2. 上线前安全红线与必做备份

1. **严禁**在有玩家在线时重启 WARNO 游戏容器。
2. **严禁**对外开放任何 RCON 端口（无论 Docker `-p` 还是 UFW）。
3. 切勿修改线上 `variables.ini` 和 `banned_clients.ini` 的现有配置。
4. 先打时间戳备份旧配置、数据库和 systemd 服务文件：

```bash
TS=$(date +%Y%m%d-%H%M%S)
sudo cp -a /etc/warno/config.json "/etc/warno/config.json.bak-${TS}" 2>/dev/null || true
sudo cp -a /var/lib/warno/warno_web.db "/var/lib/warno/warno_web.db.bak-${TS}" 2>/dev/null || true
for s in warno-web.service warno-agent.service warno-watchdog.service; do
  [ -f "/etc/systemd/system/${s}" ] && sudo cp -a "/etc/systemd/system/${s}" "/etc/systemd/system/${s}.bak-${TS}"
done
```

---

## 3. 下载与校验二进制

```bash
sha256sum -c SHA256SUMS.txt --ignore-missing
sudo install -m 0755 warno-linux-x86_64 /usr/local/bin/warno
/usr/local/bin/warno --version
```

---

## 4. VPS3（纯节点机：`agent` + `watchdog`）平滑切换

1. **只读体检与服务文件预览**（不会改动任何运行中进程）：
   ```bash
   sudo /usr/local/bin/warno probe --full
   /usr/local/bin/warno install-service --roles agent,watchdog --dry-run
   ```
2. **生成独立 systemd 单元并核对参数**：
   - 确认 `AGENT_TOKEN`、证书路径与原 Python 版保持一致。
   - `warno watchdog` 默认 `ALERT_ONLY=1`（只告警、不误杀）。
   ```bash
   sudo /usr/local/bin/warno install-service --roles agent,watchdog
   ```
3. **平滑切换（不影响游戏容器）**：
   ```bash
   sudo systemctl daemon-reload
   sudo systemctl restart warno-agent warno-watchdog
   ```
4. **验收**：
   ```bash
   /usr/local/bin/warno doctor --cert /etc/warno/agent.crt
   sudo systemctl status warno-agent warno-watchdog --no-pager
   ```

---

## 5. VPS1（总控机：`web` + `agent` + `watchdog`）平滑切换

> Rust 版 `warno web` 已内置 Vue 3 前端，直接兼容老 Python 的 `config.json` 与 `data/warno_web.db`（原 `scrypt` 账号密码**零重置直接登录**）。

1. **确认配置与图片目录**：
   - `--config` 指向原 `config.json`。
   - `--db` 指向原 `warno_web.db`。
   - `--images-dir` 继续指向服务器原有 `web/images/` 目录（不用重传图片）。
2. **预览独立 systemd 单元**（web、agent、watchdog 各跑独立进程，任一崩溃不影响另外两个）：
   ```bash
   /usr/local/bin/warno install-service --roles web,agent,watchdog --dry-run
   ```
3. **切换并启动**：
   ```bash
   sudo /usr/local/bin/warno install-service --roles web,agent,watchdog
   sudo systemctl daemon-reload
   sudo systemctl restart warno-agent warno-watchdog warno-web
   ```
4. **一站式验收**：
   ```bash
   /usr/local/bin/warno doctor --db /var/lib/warno/warno_web.db --cert /etc/warno/agent.crt
   sudo systemctl status warno-web warno-agent warno-watchdog --no-pager
   ```
   打开浏览器验证：老账号直接登录成功、房间实时 SSE 正常、单位卡/师徽图片正常加载。

---

## 6. 游戏版本更新流程（本机解包 + 云端拉取）

在安装了 WARNO 的 Windows 本机执行：

```powershell
# 1) 12 核并发解包（保留原有中文译名兜底）
.\warno-tools.exe sync --game "E:\SteamLibrary\steamapps\common\WARNO" --out-root ".\out" --existing-meta ".\meta"

# 2) 导出全套战术数值
.\warno-tools.exe export --zip ".\out\data\game_archives\r<REV>\base.zip" --game-dir "E:\SteamLibrary\steamapps\common\WARNO" --out ".\out\data\shared_export\tactical" --shared-dir ".\out\data\shared_export" --revision <REV>

# 3) 生成带 SHA-256 的云端发布包（上传至 GitHub Releases 或 R2）
.\warno-tools.exe publish --source-root ".\out" --out ".\dist_data" --base-url "https://<你的发布地址>/r<REV>"
```

上传 `.\dist_data` 后，在网页控制台点击一键同步，控制台会自动校验 SHA-256 并通过 `POST /meta` 热推到在线节点（**无需重启任何容器**）。

---

## 7. 1 分钟无痛回滚到 Python 基线（`v0.3.5-python-final`）

Rust 版不破坏原 `config.json` 与 `warno_web.db` 结构，随时可一步退回老 Python 版：

```bash
# 把 <TS> 替换成第 2 步备份时的时间戳
for s in warno-web.service warno-agent.service warno-watchdog.service; do
  [ -f "/etc/systemd/system/${s}.bak-${TS}" ] && sudo cp -a "/etc/systemd/system/${s}.bak-${TS}" "/etc/systemd/system/${s}"
done
sudo systemctl daemon-reload
sudo systemctl restart warno-agent warno-watchdog warno-web
```

如需恢复数据库快照，停 `warno-web` 后还原 `/var/lib/warno/warno_web.db.bak-${TS}` 再启动即可。
