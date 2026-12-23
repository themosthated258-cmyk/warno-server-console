# WARNO 看门狗（`warno_watchdog.sh` v2.2）

纯采集器驱动的轻量级 Linux 守护脚本，专门解决 WARNO Docker 私服长时间运行后**进程假死 / RCON 卡死**但容器仍显示 `Up` 的问题。

## 防误杀设计（绝不杀正在打的房）

1. **只信采集器，不直连 RCON**：直接读取本机 `/etc/warno_agent.env` 访问 `warno-agent`，无需单独配置 RCON 密码；如果采集器本身不可达，看门狗自动降级为只告警，绝不误判重启。
2. **四重条件同时满足才重启**：
   - 容器日志停滞超过 `STALE_MIN`（默认 10 分钟）；
   - 采集器回报 `rcon_at` 超过 `RCON_STALE_SEC`（默认 120 秒）无应答；
   - 等待 `SECOND_WAIT`（默认 60 秒）后二次复核仍未恢复；
   - 采集器确认在线人数为 0，且 `ss` 检查对应游戏端口外部 TCP 连接数为 0。
3. **冷却与上限兜底**：单房冷却 `1800` 秒、单日最多重启 `5` 次，杜绝重启死循环。

## 安装用法（需先装好 `warno-agent`）

```bash
cd watchdog
# 推荐首日先装仅告警模式，确认日志正常后再开启自动重启
sudo bash install_watchdog.sh

# 确认无误后直接启用自动重启（或手动改 /etc/warno_watchdog.env 中 ALERT_ONLY=0 并重启服务）
sudo bash install_watchdog.sh --enable-restart
```

## 常用维护命令

```bash
journalctl -u warno-watchdog -f          # 实时查看看门狗日志
systemctl status warno-watchdog          # 查看运行状态
systemctl restart warno-watchdog         # 改完 /etc/warno_watchdog.env 后重启生效
```
