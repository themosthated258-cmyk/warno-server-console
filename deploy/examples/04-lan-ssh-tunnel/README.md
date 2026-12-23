# 案例 D：局域网 / 纯 SSH 隧道直连（不装 Nginx、不暴露公网）

适用：

- 机器在内网/共享 NAT 后，不想或不能开放任何 Web 公网端口；
- 只给自己或少数可信运维人员使用，希望用 SSH 加密通道访问 Web 控制台；
- 不想引入 Nginx、证书与续期组件。

架构：

```
本机浏览器 http://127.0.0.1:8765
        |
        | SSH 本地端口转发（加密）
        v
远端服务器 127.0.0.1:8765（warno-web 仅监听回环）
```

本案例**不需要**安装 Nginx、不签发 Web 证书、不开放 80/443/8765 公网入站。`warno-web` 只监听 `127.0.0.1:8765`；因为浏览器访问的是本机 `http://127.0.0.1:8765`，需要关闭 Secure Cookie（`SECURE_COOKIE=0`），且不使用代理头信任（`TRUST_PROXY=none`）。

## 1. 服务器端：安装 Web（不装 Nginx）

前提：已部署 `agent` 与 `watchdog`；若还没有，先在仓库根目录执行 `sudo bash install.sh fresh`（或在已有房间的机器上执行 `sudo bash install.sh attach`，按提示确认）。然后：

```bash
sudo TRUST_PROXY=none SECURE_COOKIE=0 bash web/install_web.sh --yes
```

说明：

- `--bind 127.0.0.1` 由 `install_web.sh` 固定写入服务单元；
- `TRUST_PROXY=none` 不信任 `X-Forwarded-For`/`CF-Connecting-IP` 等代理头；
- `SECURE_COOKIE=0` 使浏览器通过 `http://127.0.0.1:8765` 访问时能正常携带登录 Cookie；
- 已有的 `/opt/warno-web/config.json` 与 `data/` 不会被覆盖；如首次安装未指定管理员且用了 `--yes`，请使用安装结束时提示的随机密码，并登录后立刻修改。

确认只监听回环且服务正常：

```bash
ss -lntp | grep ':8765\b'
# 期望：127.0.0.1:8765（不是 0.0.0.0:8765）
systemctl status warno-web --no-pager
curl -fsS http://127.0.0.1:8765/api/health
```

确认防火墙**没有**放行 `8765/tcp` 到公网：

```bash
sudo ufw status
```

> 三件套安装器不会修改宿主机的 SSH/Fail2Ban/sysctl 加固配置；SSH 的端口、密钥登录、来源 IP 白名单由你按需自行管理。

## 2. 本机（客户端）：建立 SSH 隧道

在**你自己的电脑**上执行（把 `<SSH_USER>@<SERVER_IP>` 换成你的运维账号与服务器地址；如 SSH 端口不是 22，加 `-p <SSH_PORT>`）：

```bash
ssh -N -L 8765:127.0.0.1:8765 \
  -o ExitOnForwardFailure=yes \
  -o ServerAliveInterval=30 \
  -o ServerAliveCountMax=3 \
  -i ~/.ssh/id_ed25519 \
  <SSH_USER>@<SERVER_IP>
```

然后在本机浏览器打开：

```
http://127.0.0.1:8765/
```

如果本机 `8765` 已被占用，可以换一个本地端口，例如 `18765`：

```bash
ssh -N -L 18765:127.0.0.1:8765 -o ExitOnForwardFailure=yes -o ServerAliveInterval=30 <SSH_USER>@<SERVER_IP>
# 浏览器打开 http://127.0.0.1:18765/
```

说明：

- `-N`：不执行远程命令，仅做端口转发；
- `-L 8765:127.0.0.1:8765`：本机 8765 → 远端服务器回环 8765；
- 保持终端窗口打开即保持隧道；断开后浏览器无法访问，属正常现象；
- 推荐使用 SSH 密钥登录并设置口令保护；如需经跳板机，可使用 `ssh -J <JUMP_USER>@<JUMP_IP> -L ... <SSH_USER>@<SERVER_IP>`。

## 3. 验收

在本机另开一个终端（保持 SSH 隧道运行）：

```bash
curl -fsS http://127.0.0.1:8765/api/health
curl -sS -o /dev/null -w 'http_code=%{http_code}\n' http://127.0.0.1:8765/api/health
```

预期返回 `{"ok": true, ...}` 与 `http_code=200`。在浏览器中打开 `http://127.0.0.1:8765/`，应能看到登录页并使用管理员账号登录。

公网侧验收（可选，确认未暴露）：

```bash
# 从另一台公网机器执行，期望连接超时/被拒绝
curl -m 5 -sS -o /dev/null -w '%{http_code}\n' http://<SERVER_PUBLIC_IP>:8765/api/health || true
```

## 4. 安全注意事项

- 不要把 `warno-web` 改为监听 `0.0.0.0`；SSH 隧道只转发到服务器回环地址，无需暴露 8765；
- SSH 隧道已提供传输加密，因此本案例关闭 Secure Cookie 仅用于本机 `http://127.0.0.1` 场景；如果你改成通过 HTTPS 反向代理访问，请重新用 `TRUST_PROXY=nginx SECURE_COOKIE=1` 运行 `web/install_web.sh`；
- 不要将 SSH 私钥、服务器密码或 `config.json` 提交到任何仓库；
- 多人使用时建议为每人分配独立 SSH 账号/密钥，并限制可登录来源 IP；需要更细的 Web 账号权限，可在 Web 管理页为不同账号分配只读/操作/`config_edit` 权限。

## 5. 故障排查

- 浏览器打不开 `http://127.0.0.1:8765`：确认本地 SSH 隧道窗口仍在运行、没有报 `bind: Address already in use`（换 `18765`）；确认服务器上 `ss -lntp | grep 8765` 显示 `127.0.0.1:8765`。
- 能打开页面但登录后跳回登录页：确认是用本案例的 `SECURE_COOKIE=0` 安装；若之前装过 `SECURE_COOKIE=1`，重新执行 `sudo TRUST_PROXY=none SECURE_COOKIE=0 bash web/install_web.sh --yes`（不会覆盖配置与数据）。
- SSH 连接被重置：检查服务器安全组/防火墙是否允许你的来源 IP 访问 SSH 端口，以及 SSH 服务是否正常运行；本案例不需要放行 8765。
