#!/usr/bin/env bash
# ============================================================
#  WARNO 日志代理 —— 一键装成 systemd 服务（Debian / Ubuntu）
#
#  用法：
#     sudo bash install_agent.sh                    # 默认，只读模式（推荐先这样）
#     sudo bash install_agent.sh 27960              # 指定端口
#     sudo bash install_agent.sh 27960 --write      # 额外打开写操作
#
#  只读模式能做的事：看日志、看玩家、看比赛阶段、看设置、看地图轮换
#  打开 --write 之后额外能做：封禁落盘、改管理员、改地图轮换、重启房间
#
#  卸载： sudo bash uninstall_agent.sh
# ============================================================
set -euo pipefail

if [ "$(id -u)" -ne 0 ]; then
  echo "需要 root，正在用 sudo 重新执行..."
  exec sudo bash "$0" "$@"
fi

PORT=""
WRITE=0
HTTPS=0
for a in "$@"; do
  case "$a" in
    --write|-w) WRITE=1 ;;
    --https|-s) HTTPS=1 ;;
    ''|*[!0-9]*) ;;
    *) PORT="$a" ;;
  esac
done
[ -z "$PORT" ] && PORT=27960

DIR="/opt/warno_agent"
ENV_FILE="/etc/warno_agent.env"
SERVICE="/etc/systemd/system/warno-agent.service"
SRC="$(cd "$(dirname "$0")" && pwd)/warno_agent.py"

echo "============================================"
echo "  WARNO 日志代理  安装"
echo "============================================"
echo

if ! command -v docker >/dev/null 2>&1; then
  echo "✗ 没找到 docker 命令，请先装好 Docker"
  exit 1
fi
if [ ! -f "$SRC" ]; then
  echo "✗ 找不到 warno_agent.py（应该和本脚本放在同一个目录）"
  exit 1
fi

# ---------- 检查是不是真的能读到日志 ----------
if ! docker ps --format '{{.Names}}' | grep -q .; then
  echo "! 现在没有任何容器在跑。装好之后代理会自动等容器出现，不用管。"
fi

mkdir -p "$DIR"
install -m 755 "$SRC" "$DIR/warno_agent.py"
# T7：元表/名单校验表随包安装；deck_guard.json 已有则不覆盖（保留运维配置）
for j in divisions_meta.json unit_names.json; do
  if [ -f "$(dirname "$SRC")/$j" ]; then install -m 644 "$(dirname "$SRC")/$j" "$DIR/$j"; fi
done
if [ -f "$(dirname "$SRC")/deck_guard.json" ] && [ ! -f "$DIR/deck_guard.json" ]; then
  install -m 644 "$(dirname "$SRC")/deck_guard.json" "$DIR/deck_guard.json"
fi
echo "✓ 程序已安装到 $DIR/warno_agent.py"

# ---------- 口令（已存在就沿用，免得客户端全部要改）----------
if [ -f "$ENV_FILE" ] && grep -q WARNO_AGENT_TOKEN "$ENV_FILE"; then
  TOKEN="$(grep WARNO_AGENT_TOKEN "$ENV_FILE" | cut -d= -f2-)"
  echo "✓ 沿用已有访问口令"
else
  TOKEN="$(head -c 48 /dev/urandom | base64 | tr -dc 'A-Za-z0-9' | head -c 32)"
  echo "✓ 已生成新的访问口令"
fi
umask 077
printf 'WARNO_AGENT_TOKEN=%s\nWARNO_AGENT_PORT=%s\n' "$TOKEN" "$PORT" > "$ENV_FILE"
chmod 600 "$ENV_FILE"
echo "✓ 口令与端口写在 $ENV_FILE（权限 600，只有 root 能看）"

# ---------- systemd 服务 ----------
# 口令放在 env 文件里、不写进命令行，这样 ps 里看不到
WRITE_FLAG=""
MODE_TEXT="只读模式"
if [ "$WRITE" = "1" ]; then
  WRITE_FLAG=" --allow-write"
  MODE_TEXT="可写模式"
fi

# ---------- HTTPS（自签证书 + 客户端指纹固定）----------
CERT_FLAG=""
FP=""
if [ "$HTTPS" = "1" ]; then
  CERT_DIR="/etc/warno_agent"
  mkdir -p "$CERT_DIR"
  if [ ! -f "$CERT_DIR/cert.pem" ]; then
    IP="$(hostname -I 2>/dev/null | awk '{print $1}' || true)"
    # NAT 云主机（阿里云/腾讯云等）网卡只有内网 IP，客户端可能走公网 IP 进来；
    # 证书 SAN 同时写入 127.0.0.1、内网 IP 与探测到的公网 IP（去重，探测失败不中断安装）。
    PUBLIC_IP="$(curl -4s --max-time 3 https://api.ipify.org 2>/dev/null | tr -d '\r\n ' || true)"
    SAN="IP:127.0.0.1"
    if [ -n "$IP" ] && [ "$IP" != "127.0.0.1" ]; then
      SAN="$SAN,IP:$IP"
    fi
    if [ -n "$PUBLIC_IP" ] && [ "$PUBLIC_IP" != "$IP" ] && [ "$PUBLIC_IP" != "127.0.0.1" ]; then
      SAN="$SAN,IP:$PUBLIC_IP"
    fi
    openssl req -x509 -newkey rsa:2048 -nodes -days 3650 \
      -keyout "$CERT_DIR/key.pem" -out "$CERT_DIR/cert.pem" \
      -subj "/CN=warno-agent" \
      -addext "subjectAltName=$SAN" 2>/dev/null
    chmod 600 "$CERT_DIR/key.pem"
  fi
  CERT_FLAG=" --cert $CERT_DIR/cert.pem --key $CERT_DIR/key.pem"
  MODE_TEXT="$MODE_TEXT + HTTPS"
  FP="$(openssl x509 -in "$CERT_DIR/cert.pem" -noout -fingerprint -sha256 2>/dev/null | cut -d= -f2)"
fi

cat > "$SERVICE" <<EOF
[Unit]
Description=WARNO Log Agent
After=docker.service network-online.target
Requires=docker.service

[Service]
Type=simple
WorkingDirectory=$DIR
EnvironmentFile=$ENV_FILE
Environment=MALLOC_ARENA_MAX=2
ExecStart=/usr/bin/python3 $DIR/warno_agent.py --auto$WRITE_FLAG$CERT_FLAG
Restart=always
RestartSec=5

[Install]
WantedBy=multi-user.target
EOF
echo "✓ 已写入 $SERVICE"

systemctl daemon-reload
systemctl enable warno-agent >/dev/null 2>&1
systemctl stop warno-agent 2>/dev/null || true
# 干掉所有手工跑着的旧代理，否则端口会冲突、服务起不来
pkill -f '[w]arno_agent' 2>/dev/null || true
sleep 2
if pgrep -f '[w]arno_agent' >/dev/null 2>&1; then
  echo "! 还有代理进程没退干净，强制结束"
  pkill -9 -f '[w]arno_agent' 2>/dev/null || true
  sleep 1
fi
systemctl restart warno-agent
sleep 5

echo
echo "============================================"
echo "  安装完成"
echo "============================================"
systemctl --no-pager --lines=0 status warno-agent 2>/dev/null | head -6 || true
echo
echo "  运行模式： $MODE_TEXT"
echo "  服务端口： $PORT"
echo "  访问口令： $TOKEN"
if [ -n "$FP" ]; then
  echo
  echo "  ⚠ 客户端要填的证书指纹（复制这一整行）："
  echo "     $FP"
fi
echo
echo "  验证一下（本机）："
if [ "$HTTPS" = "1" ]; then
  echo "     curl -sk https://127.0.0.1:$PORT/health"
else
  echo "     curl -s http://127.0.0.1:$PORT/health"
fi
echo
echo "  常用命令："
echo "     看日志   journalctl -u warno-agent -f"
echo "     重启     systemctl restart warno-agent"
echo "     停止     systemctl stop warno-agent"
echo "     卸载     sudo systemctl disable --now warno-agent && sudo rm -rf $DIR $SERVICE $ENV_FILE"
echo
echo "  ⚠ 单机部署（控制台与采集器同机）无需对外放行 TCP $PORT；多机部署仅对主节点 IP 放行"
echo
if [ "$WRITE" = "1" ]; then
  echo "  ⚠ 你现在开的是可写模式。不想用了就重新跑一遍不带 --write 的安装命令。"
  echo
fi
