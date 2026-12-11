# 采集器 0.1.9（可选组件）

只有让桌面端解锁「封禁落盘 / 轮换表 / 单位封禁 / 容器状态 / 重启房间」才需要它。

0.1.9 起每条连接空闲 90 秒没请求就会自动断开。之前电脑端断线后，服务器上对应的连接和处理线程会一直留着，越积越多。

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

## 升级已有的采集器

只换程序文件，不要重跑安装脚本：

```bash
# 1) 备份，记下原来的指纹
cd /opt/warno_agent && cp -p warno_agent.py warno_agent.py.bak-$(date +%Y%m%d-%H%M%S) && md5sum warno_agent.py
# 2) 换上新文件（先把它传到服务器的 /tmp）
sudo install -o root -g root -m 755 /tmp/warno_agent.py /opt/warno_agent/warno_agent.py
# 3) 重启并确认版本号
sudo systemctl restart warno-agent && sleep 5 && curl -sk https://127.0.0.1:27960/health
# 回退：把 .bak 那份 install 回去，再 restart
```

## 名单来源（实时人数）

默认 `rcon`：人数来自每 60 秒一次的点名，所以仪表盘上另一台服务器的房间人数最多晚 1 分钟。

确认这台服务器上日志名单和点名长期一致以后（`/health` 的 `roster_mismatches` 不再增长，审计里没有 `roster_mismatch`），可以切成 `log`，人数 1 秒左右跟上：

```bash
sudo mkdir -p /etc/systemd/system/warno-agent.service.d
printf '[Service]\nEnvironment=WARNO_ROSTER_SOURCE=log\n' | sudo tee /etc/systemd/system/warno-agent.service.d/roster.conf
sudo systemctl daemon-reload && sudo systemctl restart warno-agent
```

- 切了以后点名照旧每 60 秒做一次并对账，差异仍写审计；「空房自动重启」仍然只信点名结果，名单未知时不重启。
- 不用改程序文件，程序和仓库保持一致。环境变量写了别的值一律按 `rcon` 处理。
- 日志名单还会漏人的服务器不要切（人数会少显示）。
