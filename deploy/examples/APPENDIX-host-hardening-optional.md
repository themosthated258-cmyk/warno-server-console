# 附录：宿主机安全加固（可选）— 纯 Rust 2.0 版

> **默认不执行！** 本附录中的所有改动（Fail2Ban、SSHD、sysctl/BBR、UFW/iptables）都属于
> 可选的宿主机级加固，涉及系统全局行为。**只有用户明确确认要做哪些项之后**才可按本附录
> 逐步实施；任何自动化脚本或 AI 助手都不得擅自修改这些配置。
>
> 本文档中的 `<YOUR_PUBLIC_IP>`、`<YOUR_DOMAIN>`、`203.0.113.10`、`warno.example.com`
> 均为占位符/文档示例，请勿写入真实服务器 IP、域名、邮箱、Token 或密码。
>
> 另请注意：本附录里的 **`python3-systemd` 是 Debian 12 官方 Fail2Ban 的系统依赖包**，
> 不是 WARNO 的运行时；WARNO 控制台本身已完全升级为纯 Rust 2.0 单二进制
> `/usr/local/bin/warno`，安装、升级、回滚与体检全部由 `install.sh` 与 `warno` 子命令完成。

---

## 0. 实施前只读检查与回滚准备

```bash
# 只读了解现状（不修改任何文件）
cat /etc/os-release
ss -lntp
systemctl status nginx --no-pager 2>/dev/null || true
systemctl status fail2ban --no-pager 2>/dev/null || true
ufw status verbose 2>/dev/null || true
sudo /usr/local/bin/warno probe --full 2>/dev/null || true
sudo /usr/local/bin/warno doctor 2>/dev/null || true
```

建议先备份将被修改的文件：

```bash
sudo mkdir -p /root/warno-hardening-backup
sudo cp -a /etc/ssh/sshd_config /root/warno-hardening-backup/ 2>/dev/null || true
sudo cp -a /etc/sysctl.conf /root/warno-hardening-backup/ 2>/dev/null || true
sudo cp -a /etc/fail2ban /root/warno-hardening-backup/ 2>/dev/null || true
sudo cp -a /etc/logrotate.d /root/warno-hardening-backup/ 2>/dev/null || true
sudo cp -a /etc/systemd/journald.conf /root/warno-hardening-backup/ 2>/dev/null || true
```

每一项改动后都应保留一条明确的恢复命令（见各节“回滚”），并先确认 SSH 新会话仍能登录，
再关闭旧会话，避免把自己锁在服务器外。

---

## 1. Fail2Ban：拦截 WARNO 控制台登录爆破（Debian 12）

先安装官方包（**保留 `python3-systemd`**，它是 Debian 12 Fail2Ban 的 journald 支持依赖）：

```bash
sudo apt-get update
sudo apt-get install -y fail2ban python3-systemd
```

创建过滤器 `/etc/fail2ban/filter.d/warno-web-login.conf`：

```ini
[Definition]
failregex = ^<HOST> - \S+ \[\] "POST /api/auth/(?:login|change-password)(?:\?[^"]*)? HTTP/[0-9.]+" (?:401|429)\b
ignoreregex =
```

创建 jail `/etc/fail2ban/jail.d/warno-web.local`：

```ini
[warno-web-login]
enabled  = true
backend  = systemd
# 根据你的 access_log 路径二选一：Nginx 反代方案使用下面的 nginx 日志；纯 SSE 方案可改用
# journal 或你实际的访问日志。
logpath  = /var/log/nginx/warno-access.log
# 示例恶意来源（文档占位，实际由 Fail2Ban 自动封禁）：
# 203.0.113.10 连续失败后会被加入封禁集合
maxretry = 8
findtime = 10m
bantime  = 1h
bantime.increment = true
```

> 若 `warno-web` 前方没有 Nginx（例如案例 D 纯 SSH 隧道），请把 `backend = systemd` 并去掉
> `logpath`，或根据 `warno-web` 实际日志位置调整；不要盲目照抄日志路径。
>
> 若 Nginx 模板已启用 `limit_req`（登录 5r/m），Fail2Ban 是第二层兜底，二者不冲突。

验证并重载：

```bash
sudo fail2ban-client -t
sudo systemctl enable --now fail2ban
sudo systemctl reload fail2ban
sudo fail2ban-client status warno-web-login
```

回滚：`sudo rm -f /etc/fail2ban/filter.d/warno-web-login.conf /etc/fail2ban/jail.d/warno-web.local && sudo systemctl reload fail2ban`（或还原备份目录）。

---

## 2. SSH 加固：限制尝试次数与密码登录

先确认已有可用密钥登录，否则不要关闭密码认证。

```bash
# /etc/ssh/sshd_config.d/99-warno-hardening.conf
sudo tee /etc/ssh/sshd_config.d/99-warno-hardening.conf >/dev/null <<'EOF'
MaxAuthTries 5
PermitRootLogin prohibit-password
PasswordAuthentication no
PubkeyAuthentication yes
EOF
sudo sshd -t
sudo systemctl reload ssh 2>/dev/null || sudo systemctl reload sshd
```

> 保持当前 SSH 会话不要断开，另开一个新终端确认密钥能登录，再继续其他操作。

回滚：删除 `/etc/ssh/sshd_config.d/99-warno-hardening.conf` 后执行 `sudo sshd -t && sudo systemctl reload ssh`。

---

## 3. 四源日志封顶（防止日志吃满磁盘）

WARNO 2.0 相关的日志来源通常有 4 处：Nginx、Docker（游戏房容器）、systemd journal、
Fail2Ban。建议全部加封顶。

### 3.1 Nginx 日志轮转

创建 `/etc/logrotate.d/warno-nginx`：

```
/var/log/nginx/warno-access.log /var/log/nginx/warno-error.log {
    daily
    rotate 3
    maxsize 5M
    missingok
    notifempty
    compress
    delaycompress
    sharedscripts
    postrotate
        [ -f /run/nginx.pid ] && kill -USR1 $(cat /run/nginx.pid) || true
    endscript
}
```

### 3.2 Docker 日志封顶

编辑 `/etc/docker/daemon.json`（如不存在则新建；已有内容请合并，不要覆盖其他配置）：

```json
{
  "log-driver": "json-file",
  "log-opts": {
    "max-size": "50m",
    "max-file": "3"
  }
}
```

```bash
sudo systemctl restart docker
# 注意：已有容器需要重建才会应用新的日志驱动参数；重启 Docker 会重启游戏容器，请先确认维护窗口！
```

> **红线提醒**：WARNO 安全升级（`install.sh upgrade` / `rollback`）绝不重启 Docker 游戏容器；
> 但这里修改 Docker daemon 日志配置需要重启 Docker，会中断对局，必须由用户选在无人对局时
> 手动确认执行。

### 3.3 journald 封顶

创建 `/etc/systemd/journald.conf.d/warno-limit.conf`：

```ini
[Journal]
SystemMaxUse=1G
SystemKeepFree=2G
MaxRetentionSec=30day
```

```bash
sudo systemctl restart systemd-journald
sudo journalctl --disk-usage
```

### 3.4 Fail2Ban 日志轮转

若 `/var/log/fail2ban.log` 持续增长，可同样加 logrotate（按需）：

```
/var/log/fail2ban.log {
    weekly
    rotate 4
    maxsize 10M
    missingok
    notifempty
    compress
    delaycompress
    postrotate
        fail2ban-client reload >/dev/null 2>&1 || true
    endscript
}
```

---

## 4. 内核网络参数与 BBR（可选）

仅当用户确认需要时才改：

```bash
sudo tee /etc/sysctl.d/99-warno-network.conf >/dev/null <<'EOF'
net.core.default_qdisc=fq
net.ipv4.tcp_congestion_control=bbr
net.ipv4.tcp_fastopen=3
net.core.somaxconn=4096
EOF
sudo sysctl --system
sysctl net.ipv4.tcp_congestion_control
```

> BBR 对游戏服吞吐与弱网有一定收益，但属于宿主机全局网络策略，不是 WARNO 运行必需。回滚：
> 删除 `/etc/sysctl.d/99-warno-network.conf` 后 `sudo sysctl --system`（必要时重启）。

---

## 5. 防火墙（UFW 与 Docker 端口注意）

- 若启用 UFW，务必先 `sudo ufw allow <SSH_PORT>/tcp` 再 `sudo ufw enable`，且确认 SSH 来源。
- Docker 发布端口会绕过 UFW 的 INPUT 规则（`DOCKER-USER` 链），只靠 `ufw deny` 不能可靠
  阻止已 `-p` 映射的容器端口暴露公网；请要么不发布 RCON 端口到 `0.0.0.0`，要么在
  `DOCKER-USER`/云安全组层面限制来源。
- **RCON 零暴露红线**：RCON 端口只允许本机/内网访问；Web 入口按案例 A/B/C/D 选择，不要把
  `warno-web`、`warno-agent`、RCON 或管理端口直接暴露公网。
- 加固后可用 `/usr/local/bin/warno probe --full` 与 `/usr/local/bin/warno doctor` 做只读复核，
  确认控制台与游戏服状态正常；**升级/回滚二进制**使用 `install.sh upgrade` / `rollback`，不会
  改动上述宿主机加固文件。

---

## 6. 一键恢复清单

如加固后出现异常，按顺序恢复：

```bash
sudo rm -f /etc/fail2ban/filter.d/warno-web-login.conf /etc/fail2ban/jail.d/warno-web.local
sudo rm -f /etc/ssh/sshd_config.d/99-warno-hardening.conf /etc/sysctl.d/99-warno-network.conf
sudo rm -f /etc/systemd/journald.conf.d/warno-limit.conf
sudo cp -a /root/warno-hardening-backup/. /etc/ 2>/dev/null || true
sudo systemctl reload fail2ban 2>/dev/null || true
sudo systemctl reload ssh 2>/dev/null || true
sudo systemctl restart systemd-journald
sudo sysctl --system
sudo /usr/local/bin/warno doctor
```
