# 附录：主机加固参考（可选，非三件套安装器职责）

> **重要声明：本附录是可选参考，不属于 `install.sh` / `web/install_web.sh` / `deploy/warno-deploy.sh` 等安装器职责，由机主按需自行决定是否实施。**  
> 三件套安装器**不会**强制安装或修改宿主机的 Fail2Ban、SSHD、sysctl/BBR 等配置。以下所有命令都需要你自己评估风险、自行备份并自行执行；操作前请保留一个已登录的 SSH 会话和云厂商控制台 VNC/救援通道，避免把自己锁在外面。

适用环境：Debian 12（Bookworm）为主。所有示例均需按你的实际网卡、SSH 端口、日志格式调整。

---

## 1. Debian 12 Fail2Ban（可选）

### 1.1 安装

```bash
sudo apt-get update
sudo apt-get install -y fail2ban python3-systemd
```

`python3-systemd` 用于 `backend = systemd` 读取 journald 日志；缺少它时 `[sshd]` 可能报后端初始化失败。

### 1.2 配置 jail：`/etc/fail2ban/jail.local`

先备份原配置到 `/root/backup/`（**不要**把备份放进 `/etc/logrotate.d/`，见第 2 节）：

```bash
sudo install -d -m 700 /root/backup
sudo cp -a /etc/fail2ban/jail.conf /root/backup/jail.conf.$(date +%Y%m%d%H%M%S) 2>/dev/null || true
```

写入 `/etc/fail2ban/jail.local`（如已有内容请合并，不要盲目覆盖）：

```ini
[DEFAULT]
backend = systemd
bantime = 1h
findtime = 10m
maxretry = 5
# Debian 12 默认使用 nftables；如你的防火墙是 UFW/iptables，请先确认 banaction 实际生效
# banaction = nftables-multiport
# 若服务器只通过 IPv4 管理，可按需设置 ignoreip 白名单（示例为文档保留地址）
# ignoreip = 127.0.0.1/8 ::1

[sshd]
enabled = true
port = ssh
backend = systemd
maxretry = 5
findtime = 10m
bantime = 1h

[warno-web-login]
enabled = true
port = http,https
filter = warno-web-login
logpath = /var/log/nginx/warno-access.log
backend = auto
maxretry = 5
findtime = 10m
bantime = 1h
```

说明：

- `[sshd]` 使用 systemd 后端读取 journald；若你的系统 SSH 服务名/日志匹配不同，先执行 `sudo fail2ban-client status sshd` 验证。
- `[warno-web-login]` 读取案例 A/B/C Nginx 模板中配置的 `/var/log/nginx/warno-access.log`（请确保你的 Nginx access_log 确实写这个文件；使用默认 `/var/log/nginx/access.log` 时同步改 `logpath`）。
- Nginx 模板对登录/改密已经做了 `5r/m` 限流；Fail2Ban 是在多次失败后进一步临时封禁来源 IP，二者不冲突。
- 不要把本文件里的 `ignoreip` 示例直接照抄上线，按自己的运维出口 IP 配置。

### 1.3 自定义过滤器：`/etc/fail2ban/filter.d/warno-web-login.conf`

```ini
[Definition]
# WARNO Web 登录/改密失败过滤（Nginx combined 风格）
# Fail2Ban 默认日期解析器会自动从 [dd/Mon/yyyy:HH:MM:SS +0800] 中剥离时间戳文本，留下空方括号 []
failregex = ^<HOST> - \S+ \[\] "POST /api/auth/(?:login|change-password)(?:\?[^"]*)? HTTP/[0-9.]+" (?:401|429)\b
ignoreregex =
```

注意：

- **Fail2Ban 默认日期解析器会先把方括号里的日期剥离成空括号 `[]`，因此 `failregex` 必须匹配 `\[\]` 而不能写 `\[[^\]]+\]`**。旧写法 `^<ADDR> - - \[[^\]]+\] ...` 以及覆写单行 `datepattern`（未保留 `{DEFAULT}`）在 Debian 12 `fail2ban-regex` 实测均为 `0 matched`，拦截完全失效。
- Nginx 默认的 `$time_local`（`24/Dec/2026:03:15:22 +0800`）已由 Fail2Ban 内置默认日期规则原生支持，**无需额外覆写 `datepattern`**；若你的 Nginx 自定义了非常规时间格式，才需要显式配置 `datepattern` 并用 `fail2ban-regex` 实测验证。
- 如果你的 Nginx 自定义了 `log_format`，请相应调整 `failregex` 与 `datepattern`，否则 Fail2Ban 会解析不到时间或匹配不到 IP。
- 只匹配 `POST /api/auth/login` 与 `POST /api/auth/change-password` 的失败响应（401/429），不要把普通 API 的 401（例如登录过期）计入，避免误封正常用户。

### 1.4 验收与启动

```bash
# 1) 先做静态/日志回放验收（日志不存在时用文档示例行测试）
sudo fail2ban-regex /var/log/nginx/warno-access.log /etc/fail2ban/filter.d/warno-web-login.conf

# 2) 没有真实日志时，用三组正反样本直接验证过滤器（401/429 应各命中 1 条，200 应命中 0 条）
#    401 认证失败样本：Failregex 必须匹配到 1 行
sudo fail2ban-regex \
  '203.0.113.10 - - [24/Dec/2026:03:15:22 +0800] "POST /api/auth/login HTTP/1.1" 401 123 "-" "curl/8.0"' \
  /etc/fail2ban/filter.d/warno-web-login.conf

#    429 触发限流样本：Failregex 必须匹配到 1 行
sudo fail2ban-regex \
  '203.0.113.10 - - [24/Dec/2026:03:15:22 +0800] "POST /api/auth/login HTTP/1.1" 429 123 "-" "curl/8.0"' \
  /etc/fail2ban/filter.d/warno-web-login.conf

#    200 登录成功样本：Failregex 必须为 0 条（防误杀）
sudo fail2ban-regex \
  '203.0.113.10 - - [24/Dec/2026:03:15:22 +0800] "POST /api/auth/login HTTP/1.1" 200 123 "-" "curl/8.0"' \
  /etc/fail2ban/filter.d/warno-web-login.conf

# 3) 配置语法检查与启动（fail2ban 重启会重新加载 jail.local）
sudo fail2ban-client -t
sudo systemctl enable --now fail2ban
sudo systemctl restart fail2ban
sleep 2

# 4) 查看 jail 状态
sudo fail2ban-client status sshd
sudo fail2ban-client status warno-web-login
sudo journalctl -u fail2ban -n 60 --no-pager
```

`fail2ban-regex` 验收应看到：401 样本 `Failregex` 匹配 1 条、429 样本匹配 1 条、200 样本匹配 0 条（防误杀），并且 `fail2ban-client status` 中 jail 处于 active 且 `Currently banned`/`Total banned` 字段存在。若 `[warno-web-login]` 报 `Unable to read log`，先确认 Nginx 已经按案例模板写 `/var/log/nginx/warno-access.log` 并有读取权限（`ls -l /var/log/nginx/warno-access.log`）。

### 1.5 常见坑

- UFW 与 Fail2Ban 的 `banaction` 必须匹配你的防火墙后端，否则会出现“fail2ban 显示已封禁但端口仍可访问”；先在测试 IP 上验证封禁规则真的生效（`sudo nft list ruleset` 或 `sudo iptables -S`）。
- 云安全组/厂商防火墙优先于主机防火墙；主机封禁只对该主机生效。
- 不要为了让 Fail2Ban 能读日志而把 `/var/log/nginx` 全设为 `777`；保持默认属主/权限，必要时仅给 `fail2ban` 读取权限。

---

## 2. 四源日志防爆盘闭环（可选）：Nginx / Docker / journald / Fail2Ban

### 2.1 Nginx 日志限额 5M × 3

Nginx 模板把访问/错误日志写在 `/var/log/nginx/warno-access.log`、`/var/log/nginx/warno-error.log`。可新增独立 logrotate 配置（仅作用于 `warno-*.log`，避免与系统自带配置重复匹配）：

`/etc/logrotate.d/warno-nginx`：

```conf
/var/log/nginx/warno-*.log {
    size 5M
    rotate 3
    compress
    delaycompress
    missingok
    notifempty
    sharedscripts
    create 0640 www-data adm
    postrotate
        [ -f /run/nginx.pid ] && kill -USR1 "$(cat /run/nginx.pid)"
    endscript
}
```

说明：

- `size 5M` + `rotate 3`：单文件超过 5M 时轮转，最多保留 3 个归档（加上当前日志）；归档会压缩（`delaycompress` 保留最近一个未压缩，便于排障）；
- `postrotate` 给 Nginx master 发 `USR1` 重新打开日志文件（也可用 `nginx -s reopen`）；
- 验收（先用调试模式，不实际切割）：

  ```bash
  sudo logrotate -d /etc/logrotate.d/warno-nginx
  ls -lh /var/log/nginx/
  ```

- 不要直接删掉系统 `/etc/logrotate.d/nginx`，也不要让两个配置同时匹配同一日志文件，否则会报 `duplicate log entry` 或重复切割；系统配置已覆盖 `/var/log/nginx/*.log` 时，合并调整原配置或把自定义配置只用于 `warno-*.log` 并确认无重叠。

### 2.2 Docker 容器日志限额（`json-file`）

编辑 `/etc/docker/daemon.json`（如已有其他字段请合并，不要盲目覆盖），限制所有容器日志总量：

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
sudo systemctl daemon-reload
sudo systemctl restart docker
sudo docker info --format '{{.LoggingDriver}}'
```

注意：`daemon.json` 只对**新建**容器生效；已有 WARNO 容器需重建后才会应用新的日志限额。

### 2.3 journald 日志限额

新增 `/etc/systemd/journald.conf.d/99-warno-limit.conf`（目录不存在先 `sudo install -d /etc/systemd/journald.conf.d`）：

```ini
[Journal]
SystemMaxUse=1G
MaxRetentionSec=30day
```

```bash
sudo systemctl restart systemd-journald
journalctl --disk-usage
```

### 2.4 Fail2Ban 日志限额（logrotate）

检查系统是否已有 `/etc/logrotate.d/fail2ban`；若已有，确认其中包含 `maxsize 5M`、`rotate 3`、`compress`（可按需合并调整）；若没有，则新增独立配置：

```conf
/var/log/fail2ban.log {
    maxsize 5M
    rotate 3
    compress
    missingok
    notifempty
    create 0640 root adm
}
```

验收（调试模式，不实际切割）：

```bash
sudo logrotate -d /etc/logrotate.d/fail2ban 2>&1 | head -40
```

### 2.5 备份禁止放 `/etc/logrotate.d/`

- logrotate 会读取 `/etc/logrotate.d/` 目录下的配置；把备份文件（如 `nginx.bak`、`warno.conf.old`、`jail.local~`）放在该目录里，容易被当作有效配置加载，导致重复切割、语法报错或意外轮转。
- **所有备份统一放到 `/root/backup/`（或 `/etc/logrotate.d-backup/` 等目录外位置）**：

  ```bash
  sudo install -d -m 700 /root/backup
  sudo cp -a /etc/logrotate.d/nginx /root/backup/nginx.logrotate.bak
  ```

- 上述四源（Nginx / Docker / journald / Fail2Ban）日志限额均为可选主机加固，三件套安装器不会自动修改；logrotate 切割与限额配置均需自行验证。

---

## 3. 保留密码登录时的 `MaxAuthTries 5` 避坑（可选）

适用：暂时仍需 SSH 密码登录（尚未完全切换为密钥登录）。

```bash
# Debian 12 的 /etc/ssh/sshd_config 通常包含 Include /etc/ssh/sshd_config.d/*.conf
grep -nE '^\s*Include\s+/etc/ssh/sshd_config\.d/\*\.conf' /etc/ssh/sshd_config
sudo install -d -m 755 /etc/ssh/sshd_config.d
sudo tee /etc/ssh/sshd_config.d/99-warno-optional.conf >/dev/null <<'EOF'
# 保留密码登录时，将每次连接的认证尝试限制为 5 次（避免暴力尝试）
MaxAuthTries 5
# 关闭 X11 转发，缩短登录宽限时间，减少攻击面
X11Forwarding no
LoginGraceTime 30
EOF
sudo sshd -t
sudo systemctl reload ssh
sudo sshd -T | grep -iE '^(maxauthtries|x11forwarding|logingracetime)'
```

避坑要点：

1. **先保留一个已登录的 SSH 会话不要退出**，再用新窗口测试登录；确认正常后再关闭旧会话。
2. `MaxAuthTries` 不是越小越好：如果设置成 2/3，而客户端 SSH Agent 带多个密钥，可能还没轮到密码认证就被断开；`5` 是比较稳妥的值。与 Fail2Ban 的 `maxretry=5` 配合时注意两者计数维度不同（前者是单连接认证尝试，后者是失败日志条数）。
3. 如果 `sshd_config` 没有 `Include` 行，不要只写 drop-in 文件就以为生效；先把 `Include /etc/ssh/sshd_config.d/*.conf` 加到主配置顶部（并备份到 `/root/backup/`），再 `sshd -t`。
4. 在完全确认密钥登录可用前，不要关闭 `PasswordAuthentication`；切换密钥后可再考虑关闭密码登录，但不在本附录强制步骤内。
5. Debian 12 的 SSH 服务名通常是 `ssh.service`（不是 `sshd.service`）；用 `systemctl status ssh` 确认。

---

## 4. TCP BBR + sysctl 防泛洪（保留 ICMP Ping，可选）

适用：Debian 12 内核（6.x，支持 BBR）。先确认当前拥塞控制与内核：

```bash
uname -r
sysctl net.ipv4.tcp_congestion_control net.core.default_qdisc
```

写入 `/etc/sysctl.d/99-warno-net.conf`：

```conf
# TCP BBR + fq 队列（改善跨境/晚高峰丢包场景的吞吐与延迟）
net.core.default_qdisc = fq
net.ipv4.tcp_congestion_control = bbr

# 基础 SYN/连接状态防泛洪（温和参数，不替代云 WAF/清洗）
net.ipv4.tcp_syncookies = 1
net.ipv4.tcp_max_syn_backlog = 4096
net.ipv4.tcp_synack_retries = 2
net.ipv4.tcp_fin_timeout = 30
net.ipv4.tcp_keepalive_time = 600
net.ipv4.tcp_keepalive_intvl = 30
net.ipv4.tcp_keepalive_probes = 3
net.ipv4.ip_local_port_range = 1024 65000

# 保留 ICMP Ping（0 表示响应 ping；不要设为 1，否则无法用 ping 做基础连通性排查）
net.ipv4.icmp_echo_ignore_all = 0
net.ipv6.icmp_echo_ignore_all = 0
```

应用并验证：

```bash
sudo sysctl --system
sysctl net.ipv4.tcp_congestion_control net.core.default_qdisc net.ipv4.icmp_echo_ignore_all
# 期望：bbr / fq / 0
ping -c 2 127.0.0.1
```

注意：

- 如果 `sysctl --system` 提示 `tcp_congestion_control` 无法设置，确认内核支持 BBR（`modprobe tcp_bbr` 或 `grep bbr /proc/sys/net/ipv4/tcp_available_congestion_control`）。
- 部分云厂商 NAT VPC（如阿里云轻量/ECS）默认 `net.ipv4.conf.*.rp_filter=0`，不要盲目强行改为 `1`，以免影响多路径路由或 Docker 网桥通信。
- 不要照搬网上“关闭 ping、降低 backlog、修改大量 `tcp_*` 魔数”的脚本；部分参数会明显影响 NAT/高延迟链路下的连接稳定性。
- 这些修改只影响主机网络栈，**不在三件套安装器职责内**；改坏了可能导致网络异常，务必保留控制台救援并记录原始值（`sysctl -a > /root/backup/sysctl.before.txt`）。

---

## 5. UFW 与 Docker iptables 避坑（可选）

Docker 发布端口（`docker run -p ...` / compose `ports:`）时，会直接写入 `DOCKER` 链规则，**绕过 UFW 的入站过滤**。也就是说：

- `sudo ufw status` 显示 `deny incoming` 并不代表 Docker 发布的端口关闭；
- 即使你 `ufw deny 27725/tcp`，只要容器用 `-p 27725:27725` 发布，公网仍可能直连 RCON；
- 反之，`warno-web` 监听 `127.0.0.1:8765` 不经过 Docker 发布，UFW 与回环绑定共同保证它不暴露（案例 D 尤其不要开 8765）。

正确做法：

1. **新服使用 `bridge` 网络模式，且不要 `-p` 发布 RCON 端口**；`deploy/warno-deploy.sh` 新建容器默认只发布游戏端口，采集器 `probe_docker.py` 会检查 RCON 暴露面。
2. 检查已发布端口：

   ```bash
   docker ps --format 'table {{.Names}}\t{{.Ports}}'
   docker port <容器名>
   ss -lntup | grep -E '27725|8765|8766|27960'
   ```

3. 如果确实需要宿主机防火墙限制 Docker 端口，需要理解网络链路后再改 `DOCKER-USER` 链（高级操作），或使用云安全组在实例外层做入站限制；不要只依赖 `ufw status`。
4. 不要把 `8765/tcp`、`8766/tcp`、`27725/tcp`、`27960/tcp` 随意 `ufw allow` 到公网；Web 案例 A/B 只放行 80/443，案例 C/D 不需要开放 Web 端口。
5. 修改任何 UFW/iptables 规则前，先保留当前规则备份并确保还有云控制台/本地控制台访问：

   ```bash
   sudo install -d -m 700 /root/backup
   sudo ufw status verbose | sudo tee /root/backup/ufw.before.txt
   sudo iptables-save | sudo tee /root/backup/iptables.before.rules >/dev/null
   ```

---

## 6. 回滚提示

本附录所有改动均为可选，建议逐项实施、逐项验证；如需回滚：

- 删除对应 drop-in / sysctl 文件后重启对应服务或 `sysctl --system`；
- 从 `/root/backup/` 恢复原始配置；
- 不要在没有控制台救援通道的情况下同时改 SSH + 防火墙 + Fail2Ban；一次只改一项并保持已有会话不断开。
