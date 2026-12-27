# 案例 D：纯 SSH 隧道（不配 Nginx，最小攻击面）

适合**只给自己或少数管理员使用**、不需要公网域名的场景：服务器只让 `warno-web` 监听
`127.0.0.1:8765`，你在本地通过 SSH 端口转发访问；不安装 Nginx、不开放 Web 端口。

> 占位符 `<SERVER_PUBLIC_IP>`、`<SSH_USER>`、`<SSH_PORT>` 请替换成你的实际值；文档中的
> `203.0.113.10`、`warno.example.com` 仅作示例，不要写入真实凭据或私钥。

---

## 1. 服务端部署（纯 Rust 2.0）

已有老服/已安装三件套时，**不要覆盖现有配置**，用 `install.sh attach` 无损接入（会先执行只读
`warno probe --full` 并让你确认）：

```bash
sudo TRUST_PROXY=none SECURE_COOKIE=0 bash install.sh attach
```

全新机器也可以用 `fresh`，但仍会强制交互确认：

```bash
sudo TRUST_PROXY=none SECURE_COOKIE=0 bash install.sh fresh
```

> 说明：
> - 纯 SSH 隧道下浏览器访问的是 `http://127.0.0.1:8765`，因此 `SECURE_COOKIE=0`；
>   如你已在本机前置 HTTPS 反代，请改用 `TRUST_PROXY=nginx SECURE_COOKIE=1`。
> - `warno-web` 只监听 `127.0.0.1:8765`，不要通过 `--bind 0.0.0.0` 暴露到局域网/公网。
> - 若只需手工重建服务单元而不跑安装流程，可直接调用：

```bash
sudo /usr/local/bin/warno install-service --roles agent,watchdog,web \
  --bind 127.0.0.1 --port 8765 \
  --config /opt/warno-web/config.json \
  --db /opt/warno-web/data/warno_web.db \
  --images-dir /opt/warno-web/web/images \
  --data-root /opt/warno-web \
  --trust-proxy none
sudo systemctl daemon-reload
sudo systemctl restart warno-agent warno-watchdog warno-web
```

> 若你是重新生成 web 服务且确实需要关闭 Secure Cookie，可按 `warno web --help` 与
> `warno install-service --help` 的说明避免传 `--secure-cookie`（安装脚本用环境变量
> `SECURE_COOKIE=0` 控制）。升级/回滚请用 `sudo bash install.sh upgrade` 与
> `sudo bash install.sh rollback`。

## 2. 校验服务只监听回环

```bash
ss -lntp | grep -E ':8765|:27960'
sudo systemctl is-active warno-agent warno-watchdog warno-web
sudo /usr/local/bin/warno doctor
curl -fsS http://127.0.0.1:8765/api/health
sudo stat -c '%a %U:%G %n' /opt/warno-web /opt/warno-web/web/images /opt/warno-web/data /opt/warno-web/config.json
```

确认 `8765` 仅绑定 `127.0.0.1`。若 `warno-agent` 的 27960 也只在本机/内网，请用防火墙或
`--bind` 限制来源，**绝不暴露 RCON 端口**。

## 3. 本地建立 SSH 隧道

在**你自己的电脑**上执行（Windows PowerShell / macOS / Linux 均可）：

```bash
ssh -N -L 8765:127.0.0.1:8765 -p <SSH_PORT> <SSH_USER>@<SERVER_PUBLIC_IP>
```

- 保持该终端窗口运行，然后本地浏览器打开 `http://127.0.0.1:8765`。
- 若本地 8765 已被占用，可换本地端口：`-L 18765:127.0.0.1:8765`，浏览器访问
  `http://127.0.0.1:18765`。
- 推荐在 `~/.ssh/config` 中固化：

```sshconfig
Host warno-console
    HostName <SERVER_PUBLIC_IP>
    Port <SSH_PORT>
    User <SSH_USER>
    IdentityFile ~/.ssh/<YOUR_KEY_FILE>
    LocalForward 127.0.0.1:8765 127.0.0.1:8765
    ServerAliveInterval 30
    ServerAliveCountMax 3
```

之后只需 `ssh -N warno-console`。

## 4. 防火墙与最小暴露面

- 云安全组/本机防火墙只保留 SSH（建议限制来源 IP、禁用密码登录、仅密钥认证）。
- 不开放 80/443/8765/27960 给公网。
- 如需额外主机加固（Fail2Ban、SSHD 限制、sysctl/BBR、UFW），默认**不要擅自操作**；只有
  明确确认后按 [APPENDIX-host-hardening-optional.md](../APPENDIX-host-hardening-optional.md) 实施。
- 若通过 SSH 转发同时管理多个远程从节点，仅需保持主控机 Tunnel 即可；从节点不需要公网
  Web 端口。

## 5. 验收

```bash
# 服务端
curl -fsS http://127.0.0.1:8765/api/health
sudo /usr/local/bin/warno doctor

# 本地（隧道保持运行）
curl -fsS http://127.0.0.1:8765/api/health
curl -sSI http://127.0.0.1:8765/ | head -n 5
```

首次登录网页控制台后，进入 **【系统管理 → 数据与程序更新】** 点一次
**【一键 SHA-256 增量热更】**，即可免重启拉齐 3,484 项官方中文译名/师徽/兵牌图；并建议开启
每日凌晨 4 点自动安全升级：`sudo bash install.sh auto-upgrade enable`。

## 6. 常见问题

- **本地 8765 连不上**：确认 SSH 隧道进程仍在运行、服务端 `warno-web` 是 `active`、本地端口未被
  占用；`ssh -v` 看转发是否建立。
- **能打开页面但登录后掉线**：纯 SSH + HTTP 下用 `SECURE_COOKIE=0`；如果浏览器阻止
  `http://127.0.0.1` 的 Cookie，请检查是否误设了 Secure/站点策略。
- **看到旧缓存页面**：控制台采用入口禁缓存 + 切回强拉 + 新版界面自动刷新；如仍异常，强制刷新
  浏览器（Ctrl+F5）并确认没有旧的反向代理/Service Worker 残留。
- **需要给外部用户访问**：改用案例 B（域名 Certbot）或案例 C（Cloudflare Tunnel），不要直接
  把 8765 暴露公网。
