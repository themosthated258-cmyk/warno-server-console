# 采集器 0.1.8（可选组件）

只有让桌面端解锁「封禁落盘 / 轮换表 / 单位封禁 / 容器状态 / 重启房间」才需要它。

`divisions_meta.json` 和 `unit_names.json` 必须和程序一起装，否则「单位封禁」会被采集器自动关掉。

```bash
scp warno_agent.py install_agent.sh divisions_meta.json unit_names.json root@服务器:/root/
ssh root@服务器 'sudo bash /root/install_agent.sh 27960 --https --write'
curl -k https://127.0.0.1:27960/health
```

- 端口默认 27960；`--https` 生成自签证书；`--write` 打开写权限。
- 令牌在 `/etc/warno_agent.env` 的 `WARNO_AGENT_TOKEN`。
- 需要服务器上有 docker，且采集器以 root 跑（读容器日志）。
- 卸载：`sudo systemctl disable --now warno-agent` 后删 `/opt/warno_agent` 与 `/etc/systemd/system/warno-agent.service`。
