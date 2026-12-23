#!/usr/bin/env bash
# ============================================================
# WARNO 网页控制台独立安装脚本 install_web.sh
#
# 职责边界：
#   - 只安装 / 更新网页控制台代码、系统用户 warno-web、数据库与 systemd 服务；
#   - 不修改宿主机 SSH / Fail2Ban / sysctl / BBR / UFW；
#   - 不自动覆盖 /opt/warno-web/config.json 与 data/；
#   - 不打印明文 Token / 密码（随机初始密码仅在结束时单次提示）。
#
# 支持：
#   --dry-run   只打印计划，不做任何写操作
#   --yes, -y   非交互；管理员缺失时自动生成 12 位随机密码
#   --help, -h  显示帮助
#
# 常用环境变量：
#   INSTALL_DIR=/opt/warno-web
#   SITE_NAME=主服
#   AGENT_URL=https://127.0.0.1:27960
#   TRUST_PROXY=nginx            # cloudflare | nginx | none
#   SECURE_COOKIE=1              # 1 开启 Secure Cookie，0 关闭
#   WEB_PORT=8765
#   ADMIN_USER=                  # 缺省 admin
#   ADMIN_PASS=                  # 交互模式可留空，--yes 且留空则自动生成
#   AGENT_TOKEN=                 # 可选兜底；优先读取本机采集器 Token 文件
#   AGENT_FINGERPRINT=           # 可选兜底；优先读取本机采集器证书指纹
# ============================================================
set -Eeuo pipefail

VERSION="0.4.1"
SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ROOT_DIR="$(cd "${SCRIPT_DIR}/.." && pwd)"

INSTALL_DIR="${INSTALL_DIR:-/opt/warno-web}"
SITE_NAME="${SITE_NAME:-主服}"
AGENT_URL="${AGENT_URL:-https://127.0.0.1:27960}"
TRUST_PROXY="${TRUST_PROXY:-nginx}"
SECURE_COOKIE="${SECURE_COOKIE:-1}"
WEB_PORT="${WEB_PORT:-8765}"
ADMIN_USER="${ADMIN_USER:-}"
ADMIN_PASS="${ADMIN_PASS:-}"
AGENT_TOKEN="${AGENT_TOKEN:-}"
AGENT_FINGERPRINT="${AGENT_FINGERPRINT:-}"

WEB_USER="warno-web"
SERVICE_NAME="warno-web"
SERVICE_FILE="/etc/systemd/system/warno-web.service"
CONFIG_FILE="${INSTALL_DIR}/config.json"
DATA_DIR="${INSTALL_DIR}/data"
DB_PATH="${DATA_DIR}/warno_web.db"
PYTHON_BIN=""

DRY_RUN=0
ASSUME_YES=0
GENERATED_PASSWORD=""
GENERATED_ADMIN_USER=""

if [ -t 1 ] && [ -z "${NO_COLOR:-}" ]; then
  C_RESET=$'\033[0m'
  C_GREEN=$'\033[32m'
  C_YELLOW=$'\033[33m'
  C_RED=$'\033[31m'
  C_CYAN=$'\033[36m'
else
  C_RESET=""
  C_GREEN=""
  C_YELLOW=""
  C_RED=""
  C_CYAN=""
fi

say()  { printf '%s%s%s\n' "$C_CYAN" "$*" "$C_RESET"; }
info() { printf '%s[INFO]%s %s\n' "$C_CYAN" "$C_RESET" "$*"; }
ok()   { printf '%s[OK]%s %s\n' "$C_GREEN" "$C_RESET" "$*"; }
warn() { printf '%s[WARN]%s %s\n' "$C_YELLOW" "$C_RESET" "$*" >&2; }
err()  { printf '%s[FAIL]%s %s\n' "$C_RED" "$C_RESET" "$*" >&2; }
die()  { err "$*"; exit 1; }

have() { command -v "$1" >/dev/null 2>&1; }

print_generated_password_once() {
  if [ -n "${GENERATED_PASSWORD:-}" ]; then
    printf '\n'
    say "================ 管理员初始密码（仅显示这一次）================"
    printf '管理员账号：%s\n' "$GENERATED_ADMIN_USER"
    printf '初始随机密码：%s\n' "$GENERATED_PASSWORD"
    printf '请登录后台后立刻修改密码；此密码不会写入任何日志或文件。\n'
    GENERATED_PASSWORD=""
  fi
}
trap print_generated_password_once EXIT

usage() {
  cat <<'EOF'
WARNO 网页控制台独立安装脚本 install_web.sh v0.4.1

用法：
  sudo bash web/install_web.sh [--dry-run] [--yes]
  bash web/install_web.sh --help

选项：
  --dry-run   只打印将执行的操作与计划，不修改系统
  --yes, -y   非交互模式；管理员缺失且未提供 ADMIN_PASS 时生成 12 位随机密码
  --help, -h  显示本帮助

环境变量：
  INSTALL_DIR=/opt/warno-web
  SITE_NAME=主服
  AGENT_URL=https://127.0.0.1:27960
  TRUST_PROXY=nginx            # cloudflare | nginx | none
  SECURE_COOKIE=1              # 1 开启 Secure Cookie，0 关闭
  WEB_PORT=8765
  ADMIN_USER=                  # 缺省 admin
  ADMIN_PASS=                  # 交互模式留空则交互输入
  AGENT_TOKEN=                 # 可选，本机未找到采集器 Token 时兜底
  AGENT_FINGERPRINT=           # 可选，本机未找到采集器证书时兜底

说明：
  1. 首次安装会创建系统用户 warno-web，复制 web/（含 static/ 与 images/）、meta/、
     agent_client.py 到 INSTALL_DIR，并生成 /etc/systemd/system/warno-web.service；
  2. 已有 config.json 与 data/ 绝不覆盖，已有代码会先备份为 .bak-<时间戳>；
  3. 权限边界：INSTALL_DIR、web、web/static、web/images 为 755（供 Nginx 磁盘直出），
     data/ 为 700（warno-web:warno-web），config.json 为 600（warno-web:warno-web）；
  4. 本脚本不修改 SSH / Fail2Ban / sysctl / UFW，也不自动安装 Nginx。
EOF
}

run() {
  if [ "$DRY_RUN" -eq 1 ]; then
    printf '[dry-run] %s\n' "$*"
    return 0
  fi
  "$@"
}

fail_usage() {
  usage
  exit 2
}

parse_args() {
  while [ "$#" -gt 0 ]; do
    case "$1" in
      --dry-run)
        DRY_RUN=1
        shift
        ;;
      --yes|-y)
        ASSUME_YES=1
        shift
        ;;
      --help|-h)
        usage
        exit 0
        ;;
      *)
        die "未知参数：$1（使用 --help 查看用法）"
        ;;
    esac
  done
}

validate_env() {
  case "$INSTALL_DIR" in
    /*) ;;
    *) die "INSTALL_DIR 必须是绝对路径：${INSTALL_DIR}" ;;
  esac
  case "$INSTALL_DIR" in
    *$'\n'*|*$'\r'*|*" "*|*$'\t'*) die "INSTALL_DIR 不能包含空白字符：${INSTALL_DIR}" ;;
  esac
  [ -n "$SITE_NAME" ] || die "SITE_NAME 不能为空"
  case "$SITE_NAME" in
    *$'\n'*|*$'\r'*) die "SITE_NAME 不能包含换行" ;;
  esac
  [ -n "$AGENT_URL" ] || die "AGENT_URL 不能为空"
  case "$AGENT_URL" in
    *$'\n'*|*$'\r'*|*" "*) die "AGENT_URL 不能包含空格或换行：${AGENT_URL}" ;;
    http://*|https://*) ;;
    *) die "AGENT_URL 必须以 http:// 或 https:// 开头：${AGENT_URL}" ;;
  esac
  case "$TRUST_PROXY" in
    cloudflare|nginx|none) ;;
    *) die "TRUST_PROXY 只能是 cloudflare / nginx / none，当前：${TRUST_PROXY}" ;;
  esac
  case "$SECURE_COOKIE" in
    0|1) ;;
    *) die "SECURE_COOKIE 只能是 0 或 1，当前：${SECURE_COOKIE}" ;;
  esac
  case "$WEB_PORT" in
    ''|*[!0-9]*) die "WEB_PORT 必须是 1-65535 的整数：${WEB_PORT}" ;;
  esac
  if [ "$WEB_PORT" -lt 1 ] || [ "$WEB_PORT" -gt 65535 ]; then
    die "WEB_PORT 超出范围（1-65535）：${WEB_PORT}"
  fi
}

preflight() {
  say "================ WARNO 网页控制台安装 v${VERSION} ================"
  info "安装目录：${INSTALL_DIR}；站点名：${SITE_NAME}；监听：127.0.0.1:${WEB_PORT}"
  info "采集器：${AGENT_URL}；TRUST_PROXY=${TRUST_PROXY}；SECURE_COOKIE=${SECURE_COOKIE}；数据库：${DB_PATH}"
  if [ "$DRY_RUN" -eq 1 ]; then
    say "[DRY-RUN] 仅预览，不会修改任何文件、用户或服务"
  else
    if [ "$(id -u)" -ne 0 ]; then
      die "该脚本需要 root 权限，请使用 sudo bash web/install_web.sh（或加 --dry-run 预览）"
    fi
  fi

  # 1) 源码完整性
  local missing=0 f
  for f in "${ROOT_DIR}/web/warno_web.py" "${ROOT_DIR}/web/static/index.html" "${ROOT_DIR}/agent_client.py"; do
    if [ ! -f "$f" ]; then
      err "缺少源码文件：${f}"
      missing=1
    fi
  done
  if [ ! -d "${ROOT_DIR}/meta" ]; then
    err "缺少源码目录：${ROOT_DIR}/meta"
    missing=1
  fi
  if [ "$missing" -ne 0 ]; then
    die "源码不完整，请从完整仓库目录运行本脚本"
  fi
  for f in "${ROOT_DIR}/web/auth_db.py" "${ROOT_DIR}/web/ops_bridge.py" "${ROOT_DIR}/web/deck_engine.py" \
           "${ROOT_DIR}/web/rcon_policy.py" "${ROOT_DIR}/web/traffic.py" "${ROOT_DIR}/web/__init__.py"; do
    if [ ! -f "$f" ]; then
      warn "源码缺少辅助模块（运行时可能失败）：${f}"
    fi
  done
  ok "源码完整性检查通过：web/warno_web.py、web/static/index.html、meta/、agent_client.py"

  # 2) Python >= 3.9
  PYTHON_BIN="$(command -v python3 || true)"
  if [ -z "$PYTHON_BIN" ]; then
    die "未找到 python3，请先安装 Python 3.9 或更高版本"
  fi
  if ! "$PYTHON_BIN" -c 'import sys; sys.exit(0 if sys.version_info >= (3, 9) else 1)'; then
    die "需要 Python >= 3.9，当前版本：$("$PYTHON_BIN" --version 2>&1)"
  fi
  ok "Python 版本满足要求：$("$PYTHON_BIN" --version 2>&1)"

  if [ "$DRY_RUN" -eq 0 ]; then
    have systemctl || die "未找到 systemctl（本脚本面向 Debian / Ubuntu systemd 主机）"
    have curl || die "未找到 curl，无法执行 /api/health 自检，请先安装 curl"
    have useradd || die "未找到 useradd，无法创建系统用户 ${WEB_USER}"
    if ! have nginx; then
      warn "未检测到 nginx；网页端将仅监听 127.0.0.1:${WEB_PORT}，请按 deploy/examples/ 配置反向代理（或用 SSH 隧道）"
    fi
    if ! have openssl; then
      warn "未检测到 openssl，将无法自动读取采集器证书 SHA-256 指纹"
    fi
  fi
}

read_agent_token() {
  local p line=""
  for p in /etc/warno-agent/token /opt/warno_agent/token; do
    if [ -r "$p" ] && [ -s "$p" ]; then
      line="$(head -n 1 "$p" 2>/dev/null | tr -d '\r\n')"
      if [ -n "$line" ]; then
        printf '%s' "$line"
        return 0
      fi
    fi
  done
  # 兼容本仓库 agent/install_agent.sh 的真实落盘位置
  for p in /etc/warno_agent.env /opt/warno_agent/agent.env; do
    if [ -r "$p" ]; then
      line="$(sed -nE 's/^[[:space:]]*(export[[:space:]]+)?WARNO_AGENT_TOKEN[[:space:]]*=[[:space:]]*(.*)$/\2/p' "$p" 2>/dev/null | head -n 1 | tr -d '\r')"
      line="${line#\"}"
      line="${line%\"}"
      line="${line#\'}"
      line="${line%\'}"
      if [ -n "$line" ]; then
        printf '%s' "$line"
        return 0
      fi
    fi
  done
  if [ -n "${AGENT_TOKEN:-}" ]; then
    printf '%s' "$AGENT_TOKEN"
    return 0
  fi
  return 1
}

read_agent_fingerprint() {
  local p fp=""
  for p in /etc/warno-agent/agent.crt /opt/warno_agent/agent.crt \
           /etc/warno_agent/cert.pem /opt/warno_agent/cert.pem; do
    if [ -r "$p" ] && have openssl; then
      fp="$(openssl x509 -in "$p" -noout -fingerprint -sha256 2>/dev/null | sed -n 's/^.*=//p' | tr -d '\r' | head -n 1)"
      if [ -n "$fp" ]; then
        printf '%s' "$fp"
        return 0
      fi
    fi
  done
  if [ -n "${AGENT_FINGERPRINT:-}" ]; then
    printf '%s' "$AGENT_FINGERPRINT"
    return 0
  fi
  return 1
}

ensure_user_and_dirs() {
  say "== 1/5 系统用户与代码目录 =="
  if id "$WEB_USER" >/dev/null 2>&1; then
    ok "系统用户已存在：${WEB_USER}"
  else
    info "创建系统用户：${WEB_USER}（--system --no-create-home --shell /usr/sbin/nologin）"
    run useradd --system --no-create-home --shell /usr/sbin/nologin "$WEB_USER"
  fi

  run install -d -m 755 "$INSTALL_DIR"

  if [ -d "${INSTALL_DIR}/web" ] || [ -d "${INSTALL_DIR}/meta" ] || [ -f "${INSTALL_DIR}/agent_client.py" ]; then
    local ts backup_dir
    ts="$(date +%Y%m%d-%H%M%S)"
    backup_dir="${INSTALL_DIR}/.bak-${ts}"
    info "检测到已有代码，先备份到 ${backup_dir}（不触碰 config.json 与 data/）"
    run mkdir -p "$backup_dir"
    local item
    for item in web meta agent_client.py; do
      if [ -e "${INSTALL_DIR}/${item}" ]; then
        run cp -a "${INSTALL_DIR}/${item}" "${backup_dir}/"
      fi
    done
  fi

  if [ "$DRY_RUN" -eq 1 ]; then
    info "[dry-run] 将复制 web/（排除 frontend、__pycache__、data）、meta/、agent_client.py 到 ${INSTALL_DIR}"
  else
    rm -rf "${INSTALL_DIR}/web" "${INSTALL_DIR}/meta"
    "$PYTHON_BIN" - "$ROOT_DIR" "$INSTALL_DIR" <<'PY'
import os
import shutil
import sys

src_root, dst_root = sys.argv[1], sys.argv[2]
src_web = os.path.join(src_root, "web")
dst_web = os.path.join(dst_root, "web")
shutil.copytree(
    src_web,
    dst_web,
    dirs_exist_ok=True,
    ignore=shutil.ignore_patterns(
        "frontend", "__pycache__", "*.pyc", "*.pyo", "data", ".git"
    ),
)
shutil.copytree(
    os.path.join(src_root, "meta"),
    os.path.join(dst_root, "meta"),
    dirs_exist_ok=True,
    ignore=shutil.ignore_patterns("__pycache__", "*.pyc", "*.pyo"),
)
shutil.copy2(
    os.path.join(src_root, "agent_client.py"),
    os.path.join(dst_root, "agent_client.py"),
)
PY
  fi

  run install -d -m 755 "${INSTALL_DIR}/web" "${INSTALL_DIR}/web/static" \
    "${INSTALL_DIR}/web/images" "${INSTALL_DIR}/meta"
  run install -d -m 700 -o "$WEB_USER" -g "$WEB_USER" "$DATA_DIR"

  # 3) 严格权限边界：代码只读 root:root 755/644；Nginx 可读静态目录；data/config 仅 warno-web
  run chown -R root:root "${INSTALL_DIR}/web" "${INSTALL_DIR}/meta"
  run chown root:root "${INSTALL_DIR}/agent_client.py"
  run find "${INSTALL_DIR}/web" "${INSTALL_DIR}/meta" -type d -exec chmod 755 {} +
  run find "${INSTALL_DIR}/web" "${INSTALL_DIR}/meta" -type f -exec chmod 644 {} +
  run chmod 755 "$INSTALL_DIR" "${INSTALL_DIR}/web" "${INSTALL_DIR}/web/static" \
    "${INSTALL_DIR}/web/images" "${INSTALL_DIR}/meta"
  ok "代码已复制并设置为只读（755/644）"
}

ensure_config() {
  say "== 2/5 配置文件 config.json =="
  if [ -f "$CONFIG_FILE" ]; then
    info "保留已有 config.json（绝不覆盖，不打印内容）"
    run chown "${WEB_USER}:${WEB_USER}" "$CONFIG_FILE"
    run chmod 600 "$CONFIG_FILE"
    return 0
  fi

  local token fp
  token="$(read_agent_token || true)"
  fp="$(read_agent_fingerprint || true)"
  if [ -n "$token" ]; then
    info "已读取本机采集器 Token（不打印明文）"
  else
    if [ "$DRY_RUN" -eq 1 ]; then
      warn "未找到本机采集器 Token（正式运行将失败；请先安装采集器或设置 AGENT_TOKEN）"
    else
      die "未找到采集器 Token：请先运行 agent/install_agent.sh，或通过 AGENT_TOKEN 环境变量提供"
    fi
  fi
  if [ -n "$fp" ]; then
    info "已读取本机采集器证书 SHA-256 指纹（不打印完整值）"
  else
    if [ "$DRY_RUN" -eq 1 ]; then
      warn "未找到采集器证书指纹（正式运行时若 AGENT_URL 为 https 将失败）"
    elif [ "${AGENT_URL#https://}" != "$AGENT_URL" ]; then
      die "未找到采集器证书指纹：请确认采集器已启用 HTTPS（/etc/warno_agent/cert.pem）或设置 AGENT_FINGERPRINT"
    else
      warn "未找到采集器证书指纹（AGENT_URL 为 http，指纹留空）"
    fi
  fi

  if [ "$DRY_RUN" -eq 1 ]; then
    info "[dry-run] 将生成 ${CONFIG_FILE}（600，属主 ${WEB_USER}:${WEB_USER}）"
    return 0
  fi

  info "生成新的 config.json（600，属主 ${WEB_USER}:${WEB_USER}）"
  WARNO_INSTALL_TOKEN="$token" \
  WARNO_INSTALL_FINGERPRINT="$fp" \
  WARNO_INSTALL_SITE="$SITE_NAME" \
  WARNO_INSTALL_AGENT_URL="$AGENT_URL" \
  "$PYTHON_BIN" - "$CONFIG_FILE" <<'PY'
import json
import os
import sys

path = sys.argv[1]
site = os.environ.get("WARNO_INSTALL_SITE", "主服")
agent_url = os.environ.get("WARNO_INSTALL_AGENT_URL", "https://127.0.0.1:27960")
token = os.environ.get("WARNO_INSTALL_TOKEN", "")
fingerprint = os.environ.get("WARNO_INSTALL_FINGERPRINT", "")

cfg = {
    "ui": {
        "theme": "dark",
        "poll_summary_ms": 2000,
        "poll_room_ms": 1000,
    },
    "groups": [
        {
            "id": "site-main",
            "name": site,
            "collapsed": False,
            "servers": [
                {
                    "id": "srv-main",
                    "name": site,
                    "agent_url": agent_url,
                    "agent_token": token,
                    "rcon_password": "",
                    "port_base": 20000,
                    "rooms": {},
                    "host": "",
                    "port": 0,
                    "agent_fingerprint": fingerprint,
                    "rcon_host": "",
                    "_group": "site-main",
                    "_group_name": site,
                    "_group_collapsed": False,
                }
            ],
        }
    ],
    "data_dir": "data",
}

tmp = path + ".tmp"
old_umask = os.umask(0o077)
try:
    with open(tmp, "w", encoding="utf-8", newline="\n") as f:
        json.dump(cfg, f, ensure_ascii=False, indent=2)
        f.write("\n")
    os.chmod(tmp, 0o600)
    os.replace(tmp, path)
finally:
    os.umask(old_umask)
PY
  run chown "${WEB_USER}:${WEB_USER}" "$CONFIG_FILE"
  run chmod 600 "$CONFIG_FILE"
  ok "config.json 已生成（权限 600）"
}

generate_password() {
  "$PYTHON_BIN" - <<'PY'
import secrets
import string

upper = "".join(c for c in string.ascii_uppercase if c not in "IO")
lower = "".join(c for c in string.ascii_lowercase if c not in "l")
digits = "23456789"
alphabet = upper + lower + digits
chars = [secrets.choice(upper), secrets.choice(lower), secrets.choice(digits)]
chars += [secrets.choice(alphabet) for _ in range(9)]
rng = secrets.SystemRandom()
rng.shuffle(chars)
print("".join(chars))
PY
}

db_has_admin() {
  local out=""
  if ! out="$("$PYTHON_BIN" - "$INSTALL_DIR" "$DB_PATH" <<'PY'
import sys

sys.path.insert(0, sys.argv[1])
try:
    from web.auth_db import AuthDB
    db = AuthDB(sys.argv[2])
    try:
        users = db.list_users() or []
        has = any(
            (u.get("role") == "superadmin") and u.get("enabled", True)
            for u in users
        )
        print("YES" if has else "NO")
    finally:
        try:
            db.close()
        except Exception:
            pass
except Exception as e:
    print("ERROR:%s" % type(e).__name__)
PY
)"; then
    printf 'ERROR:python'
    return 0
  fi
  printf '%s' "$out"
}

create_admin_user() {
  local username="$1" password="$2"
  WARNO_INSTALL_ADMIN_USER="$username" \
  WARNO_INSTALL_ADMIN_PASS="$password" \
  "$PYTHON_BIN" - "$INSTALL_DIR" "$DB_PATH" <<'PY'
import os
import sys

sys.path.insert(0, sys.argv[1])
from web.auth_db import AuthDB

user = os.environ.get("WARNO_INSTALL_ADMIN_USER", "")
pw = os.environ.get("WARNO_INSTALL_ADMIN_PASS", "")
db = AuthDB(sys.argv[2])
try:
    db.create_user(
        user,
        pw,
        role="superadmin",
        display_name=user,
        created_by="install_web",
    )
    print("OK")
finally:
    try:
        db.close()
    except Exception:
        pass
PY
  return $?
}

ensure_admin() {
  say "== 3/5 数据库与管理员账号 =="
  if [ "$DRY_RUN" -eq 1 ]; then
    info "[dry-run] 统一数据库路径：${DB_PATH}"
    info "[dry-run] 若库中尚无管理员：交互询问用户名/密码；--yes 且未传 ADMIN_PASS 时生成 12 位随机密码"
    return 0
  fi

  local has_admin
  has_admin="$(db_has_admin)"
  case "$has_admin" in
    YES)
      ok "数据库已有管理员账号，跳过初始化"
      ;;
    NO)
      local admin_user="${ADMIN_USER:-}" admin_pass="${ADMIN_PASS:-}"
      if [ -z "$admin_user" ]; then
        if [ "$ASSUME_YES" -eq 1 ]; then
          admin_user="admin"
        elif [ -t 0 ]; then
          while true; do
            read -r -p "请输入超级管理员用户名 [admin]: " admin_user || true
            admin_user="${admin_user:-admin}"
            if [[ "$admin_user" =~ ^[A-Za-z0-9_.-]{2,32}$ ]]; then
              break
            fi
            warn "用户名格式非法（仅支持 2-32 位字母/数字/._-），请重新输入"
          done
        else
          die "非交互环境且未提供 ADMIN_USER，请设置 ADMIN_USER 与 ADMIN_PASS 或使用 --yes"
        fi
      fi
      [[ "$admin_user" =~ ^[A-Za-z0-9_.-]{2,32}$ ]] || die "ADMIN_USER 格式非法（仅支持 2-32 位字母/数字/._-）"

      if [ -z "$admin_pass" ]; then
        if [ "$ASSUME_YES" -eq 1 ]; then
          admin_pass="$(generate_password)"
          GENERATED_PASSWORD="$admin_pass"
          GENERATED_ADMIN_USER="$admin_user"
        elif [ -t 0 ]; then
          local pass1="" pass2="" attempts=0
          while [ "$attempts" -lt 3 ]; do
            attempts=$((attempts + 1))
            read -r -s -p "请输入超级管理员密码（至少 6 位，输入不回显）: " pass1 || true
            printf '\n'
            if [ "${#pass1}" -lt 6 ] || [ "${#pass1}" -gt 128 ]; then
              warn "密码长度需为 6-128 位，请重新输入"
              continue
            fi
            read -r -s -p "请再次输入密码确认: " pass2 || true
            printf '\n'
            if [ "$pass1" != "$pass2" ]; then
              warn "两次输入的密码不一致，请重新输入"
              continue
            fi
            admin_pass="$pass1"
            break
          done
          if [ -z "$admin_pass" ]; then
            die "管理员密码设置失败（3 次输入无效）"
          fi
        else
          die "非交互环境且未提供 ADMIN_PASS，请设置 ADMIN_USER 与 ADMIN_PASS 或使用 --yes"
        fi
      fi
      if [ "${#admin_pass}" -lt 6 ] || [ "${#admin_pass}" -gt 128 ]; then
        die "ADMIN_PASS 长度需为 6-128 位"
      fi

      if ! create_admin_user "$admin_user" "$admin_pass" >/dev/null; then
        die "初始化管理员账号失败（请检查数据库权限或用户名是否已存在）"
      fi
      ok "已初始化超级管理员账号：${admin_user}（role=superadmin）"
      # 避免明文密码长时间留在环境/变量中
      admin_pass=""
      if [ -n "$GENERATED_PASSWORD" ]; then
        : # 随机密码由 EXIT trap 在结束时单次提示
      fi
      ;;
    *)
      die "检查数据库管理员失败：${has_admin}"
      ;;
  esac

  run chown -R "${WEB_USER}:${WEB_USER}" "$DATA_DIR"
  run chmod 700 "$DATA_DIR"
  ok "数据库权限已收紧：${DATA_DIR}（700，属主 ${WEB_USER}:${WEB_USER}）"
}

install_service() {
  say "== 4/5 systemd 服务 =="
  local trust_args="" cookie_args="" exec_start="" unit_content=""
  if [ "$TRUST_PROXY" = "none" ]; then
    trust_args=" --trust-proxy none"
  else
    trust_args=" --trust-proxy ${TRUST_PROXY}"
  fi
  if [ "$SECURE_COOKIE" = "1" ]; then
    cookie_args=" --secure-cookie"
  fi
  exec_start="${PYTHON_BIN} -m web.warno_web --config ${CONFIG_FILE} --db ${DB_PATH} --bind 127.0.0.1 --port ${WEB_PORT}${trust_args}${cookie_args}"

  unit_content="[Unit]
Description=WARNO Web Console v2 (loopback 127.0.0.1:${WEB_PORT})
After=network.target warno-agent.service

[Service]
Type=simple
User=${WEB_USER}
Group=${WEB_USER}
NoNewPrivileges=true
WorkingDirectory=${INSTALL_DIR}
ExecStart=${exec_start}
Restart=always
RestartSec=3
Environment=PYTHONUNBUFFERED=1

[Install]
WantedBy=multi-user.target"

  if [ "$DRY_RUN" -eq 1 ]; then
    info "[dry-run] 将写入 ${SERVICE_FILE}："
    printf '%s\n' "$unit_content"
    info "[dry-run] 将执行：systemctl daemon-reload && systemctl enable --now ${SERVICE_NAME}"
    return 0
  fi

  local tmp="${SERVICE_FILE}.tmp.$$"
  printf '%s\n' "$unit_content" > "$tmp"
  chmod 644 "$tmp"
  mv "$tmp" "$SERVICE_FILE"
  ok "已写入 ${SERVICE_FILE}"

  run systemctl daemon-reload
  run systemctl enable --now "$SERVICE_NAME"
  # enable --now 对已运行服务不会重启，这里确保新代码/新参数生效
  run systemctl restart "$SERVICE_NAME"
  ok "服务已启用并启动：${SERVICE_NAME}"
}

health_check() {
  say "== 5/5 健康自检 =="
  if [ "$DRY_RUN" -eq 1 ]; then
    info "[dry-run] 将执行：curl -fsS http://127.0.0.1:${WEB_PORT}/api/health"
    return 0
  fi
  local i body="" health_ok=0
  for i in 1 2 3 4 5 6 7 8 9 10; do
    if body="$(curl -fsS "http://127.0.0.1:${WEB_PORT}/api/health" 2>/dev/null)"; then
      health_ok=1
      break
    fi
    sleep 1
  done
  if [ "$health_ok" -ne 1 ]; then
    err "健康自检失败：curl -fsS http://127.0.0.1:${WEB_PORT}/api/health 无有效响应"
    systemctl --no-pager -l status "$SERVICE_NAME" 2>&1 | tail -n 30 || true
    journalctl -u "$SERVICE_NAME" -n 30 --no-pager 2>/dev/null || true
    exit 1
  fi
  ok "健康自检通过：${body}"
  say "================ 安装完成 ================"
  printf '  网页端仅监听：http://127.0.0.1:%s\n' "$WEB_PORT"
  printf '  配置文件：%s（600）\n' "$CONFIG_FILE"
  printf '  数据库：%s（700）\n' "$DATA_DIR"
  printf '  下一步：按 deploy/examples/ 选择并配置 Nginx / Cloudflare Tunnel / SSH 隧道入口\n'
  if [ "$SECURE_COOKIE" = "1" ]; then
    printf '  已启用 --secure-cookie：请务必通过 HTTPS 访问；若暂用纯 HTTP，请将 SECURE_COOKIE=0 重装\n'
  fi
}

main() {
  parse_args "$@"
  validate_env
  preflight
  ensure_user_and_dirs
  ensure_config
  ensure_admin
  install_service
  health_check
}

main "$@"
