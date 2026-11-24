# 采集器 0.1.7（可选组件）

只有让桌面端解锁「封禁落盘 / 轮换表 / 单位封禁 / 容器状态 / 重启房间」才需要它。

```bash
scp warno_agent.py install_agent.sh root@服务器:/root/
ssh root@服务器 'sudo bash /root/install_agent.sh 27960 --https --write'
curl -k https://127.0.0.1:27960/health
```

- 端口默认 27960；`--https` 生成自签证书；`--write` 打开写权限。
- 令牌在 `/etc/warno_agent.env` 的 `WARNO_AGENT_TOKEN`。
- 需要服务器上有 docker，且采集器以 root 跑（读容器日志）。
- 卸载：`sudo systemctl disable --now warno-agent` 后删 `/opt/warno_agent` 与 `/etc/systemd/system/warno-agent.service`。
