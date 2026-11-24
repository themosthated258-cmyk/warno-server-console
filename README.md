# WARNO 控制器 2.0（临时版 · 2026-11-22）

纯本地的 WARNO 私服管理工具：不联网、不上传、不需要注册。配置、缓存、审计日志全部在你自己这台机器和你自己的服务器上。

## 三步跑起来

1. 把**整个文件夹**解压到任意位置（`WARNO控制器2.0.exe` 与 `_internal\` 必须待在一起，单独把 exe 拖走打不开）。
2. 双击 `WARNO控制器2.0.exe`。Win10/11 x64 直接跑，不需要装 Python，不需要联网。
3. 「服务器管理」→「添加服务器」→ 填**主机**和 **RCON 密码** → 先点「测试连接」→ 保存 → 回仪表盘双击房间。

> 第一次启动看到「0 个站点」不是报错，是等你添加。RCON 密码就是开服时传给容器的 `-rcon_password`（服务器上 `docker inspect 房间名 --format '{{json .Config.Cmd}}'` 能看到）。

## 两种模式的能力差别

| 能做什么 | 纯 RCON（不装采集器） | 装了采集器 |
|---|---|---|
| 看玩家 / 踢人 / 改名 / 改卡组 / 立刻换图 / 改游戏设置 | ✅ | ✅ |
| 封禁 | 只对本次运行有效，重启房间就没了 | 落盘，重启仍然生效 |
| 读 / 保存服务器轮换表 | ❌ | ✅ |
| 单位封禁名单（P1 自动保安） | ❌ | ✅ |
| 容器状态 / 服务器日志 / 重启房间 | ❌ | ✅ |

纯 RCON 模式下**一个站点 = 一个房间**（RCON 一个端口对一个房间）；要一次管十个房间就装采集器。

## 采集器（可选，装在 Linux 服务器上）

本包 `agent\` 目录里带了 0.1.8 版采集器和安装脚本（0.1.7 及更早的版本在拿不到人数名单时可能误重启空房，建议升级）：

```bash
scp agent/warno_agent.py agent/install_agent.sh agent/divisions_meta.json agent/unit_names.json root@你的服务器:/root/
ssh root@你的服务器 'sudo bash /root/install_agent.sh 27960 --https --write'
curl -k https://127.0.0.1:27960/health     # 看到 "agent": "0.1.8" 就是成功
```

- `--write` 才有写权限（封禁落盘、改地图轮换、重启房间）。只读模式先看看也安全。
- 令牌在 `/etc/warno_agent.env` 的 `WARNO_AGENT_TOKEN`，填到桌面端「采集器 token」。
- **升级采集器不要用旧的 install_agent.sh 重装**，那会把程序覆盖回旧版：只替换 `/opt/warno_agent/warno_agent.py` 再 `systemctl restart warno-agent`。
- 两个 json 不能少：缺了「单位封禁」会被采集器自动关掉。

## 文档

| 文件 | 内容 |
|---|---|
| `docs/00-先读我.md` | 最短上手路径 |
| `docs/01-说明书.md` | 每个页面能干什么、常见故障 |
| `docs/02-原理.md` | RCON、卡组码、AP 与 ×N、保安在哪层拦 |
| `docs/03-安装.md` | 第一次装 / 换机器 / 卸载 / 采集器 |
| `docs/04-环境与体积.md` | 能不能跑、占多大、启动多快 |

## 两条硬约束

- **服务器名不能带 `[` 或 `]`**（RCON 用方括号引用带空格的值），长度 ≤ 40 字符。
- **`config.json` 里是明文密码**，别把它发给别人；要分享就发 `config.example.json`。

## 校验与版本

- `校验.txt`：包内每个文件的 SHA-256。
- exe 右键 → 属性 → 详细信息，能看到 2.0.0.0 版本信息。
