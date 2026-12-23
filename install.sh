#!/usr/bin/env bash
# ============================================================
# WARNO 控制器 2.0 统一安装入口 install.sh v0.4.1
#
# 子命令：
#   fresh   全新空机一条龙（开服 + 采集器 + 看门狗 + 网页端 + 终检）
#   attach  已有老服无缝接入三件套（先只读体检并强制人工确认，绝不覆盖房间配置）
#   node    远程从节点（仅采集器 + 看门狗，并打印主控机 config.json 对接片段）
#   doctor  一键只读体检（零副作用，红绿灯汇总报告）
#
# 铁律：
#   1. 任何写操作前，必须先向执行人展示体检/计划并强制等待明确确认；
#   2. 安装器绝不修改宿主机的 Fail2Ban、SSHD 配置、sysctl/BBR；
#      主机加固仅作为可选参考见 deploy/examples/APPENDIX-host-hardening-optional.md；
#   3. attach / node 绝不覆盖任何房间配置文件（variables.ini / maps.txt 等）。
#
# 选项：
#   --dry-run   只打印将执行的操作，不做任何修改，也不需要确认
#   --help, -h  显示帮助
# ============================================================
set -Eeuo pipefail

VERSION="0.4.1"
ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ACTION=""
DRY_RUN=0
DOC_FAILS=0
DOC_WARNS=0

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
ok()   { printf '%s[绿/OK]%s %s\n' "$C_GREEN" "$C_RESET" "$*"; }
warn() { printf '%s[黄/WARN]%s %s\n' "$C_YELLOW" "$C_RESET" "$*" >&2; }
err()  { printf '%s[红/FAIL]%s %s\n' "$C_RED" "$C_RESET" "$*" >&2; }
die()  { err "$*"; exit 1; }

have() { command -v "$1" >/dev/null 2>&1; }

usage() {
  cat <<'EOF'
WARNO 控制器 2.0 统一安装入口 install.sh v0.4.1

用法：
  sudo bash install.sh [fresh|attach|node|doctor] [--dry-run]
  bash install.sh --help

子命令：
  fresh   全新空机一条龙：展示步骤清单并强制确认 → 开服 → 采集器 → 看门狗 →
          网页端 → 列出 deploy/examples/ 4 套入口案例 → doctor 终检
  attach  已有老服无缝接入三件套：先强制运行只读 probe_docker.py --full，
          核对现有房间配置并强制确认后，再安装采集器 → 看门狗 → 网页端 → 终检
  node    远程从节点：先只读体检并确认 → 仅安装采集器 → 看门狗 →
          打印主控机 config.json 对接片段模板与查看敏感值的命令
  doctor  一键只读体检（零副作用）：容器/RCON 暴露面、variables.ini 解析风险、
          systemd 服务、/opt/warno-web 权限边界、/api/health、HTTPS 证书与
          续期定时器、内存/Swap/磁盘余量、journald 与 Docker 日志轮转

选项：
  --dry-run   仅预览计划，不做任何修改，也不需要确认
  --help, -h  显示本帮助

无参数运行时会展示交互菜单。

重要边界：
  - 本安装器绝不修改宿主机的 Fail2Ban、SSHD 配置、sysctl/BBR；
    主机加固请由机主按需参考 deploy/examples/APPENDIX-host-hardening-optional.md；
  - attach / node 绝不覆盖任何房间配置文件；
  - 所有写操作前都会强制等待执行人明确输入「确认」。
EOF
}

require_root() {
  if [ "$DRY_RUN" -eq 1 ]; then
    return 0
  fi
  if [ "$(id -u)" -ne 0 ]; then
    die "该模式需要 root 权限，请使用 sudo bash install.sh ${ACTION}（或加 --dry-run 预览）"
  fi
}

require_files() {
  local f missing=0
  for f in "$@"; do
    if [ ! -f "${ROOT_DIR}/${f}" ]; then
      err "缺少必要文件：${ROOT_DIR}/${f}"
      missing=1
    fi
  done
  if [ "$missing" -ne 0 ]; then
    die "仓库文件不完整，请在完整仓库根目录运行 install.sh"
  fi
}

show_menu() {
  say "================ WARNO 控制器 2.0 统一安装入口 v${VERSION} ================"
  cat <<'EOF'
请选择要执行的操作：

  1) fresh   全新空机一条龙（开服 → 采集器 → 看门狗 → 网页端 → 入口案例 → 终检）
               先展示完整步骤清单，必须由执行人输入「确认」后才开始写操作。

  2) attach  已有老服无缝接入三件套（采集器 → 看门狗 → 网页端 → 终检）
               第一步强制运行只读体检 probe_docker.py --full，展示全部房间配置与
               RCON 暴露面；必须核对并输入「确认」后才继续，绝不覆盖房间配置。

  3) node    远程从节点（仅采集器 + 看门狗）
               先只读体检并强制确认；完成后打印主控机 config.json 对接片段模板。

  4) doctor  一键只读体检（零副作用，红绿灯汇总报告）

  5) 退出
EOF
  if [ ! -t 0 ]; then
    info "当前不是交互式终端；请直接指定子命令：bash install.sh <fresh|attach|node|doctor>"
    exit 2
  fi
  local choice=""
  while true; do
    read -r -p "请输入序号或子命令 [1-5]: " choice || true
    case "$choice" in
      1|fresh) ACTION="fresh"; break ;;
      2|attach) ACTION="attach"; break ;;
      3|node) ACTION="node"; break ;;
      4|doctor) ACTION="doctor"; break ;;
      5|exit|quit|q) say "已退出，未做任何修改。"; exit 0 ;;
      *) warn "无效选择：${choice:-<空>}，请输入 1-5" ;;
    esac
  done
}

confirm_or_abort() {
  local prompt="$1" phrase="${2:-}" answer=""
  if [ ! -t 0 ]; then
    die "必须由执行人在交互式终端明确确认后才能继续；已中止，未做任何修改"
  fi
  printf '\n'
  say "================ 强制确认（执行人最终意见）================"
  printf '%s\n' "$prompt"
  if [ -n "$phrase" ]; then
    printf '待确认结论：%s\n' "$phrase"
  fi
  printf '确认继续请输入「确认」；输入其他任何内容都会中止且不做任何修改。\n'
  read -r -p "> " answer || true
  if [ "$answer" != "确认" ] && { [ -z "$phrase" ] || [ "$answer" != "$phrase" ]; }; then
    say "执行人未确认，已中止，未做任何修改。"
    exit 1
  fi
}

run_critical() {
  info "执行：$*"
  if ! "$@"; then
    die "步骤失败：$*"
  fi
}

print_examples() {
  say "== 4 套 Web 入口实战案例（详见 deploy/examples/README.md）=="
  printf '  1) deploy/examples/01-no-domain-ip-https/\n'
  printf '     无域名：公网 IP + Let\x27s Encrypt shortlived EC-384 证书 + Nginx HTTPS/HTTP2 + 12h 续期定时器\n'
  printf '  2) deploy/examples/02-domain-certbot-https/\n'
  printf '     有域名：Certbot 90 天证书 + Nginx HTTPS/HTTP2 + 磁盘零拷贝\n'
  printf '  3) deploy/examples/03-cloudflare-tunnel-cdn/\n'
  printf '     Cloudflare Tunnel 零开端口 / 晚高峰备用入口 + 独立卡图 CDN 架构\n'
  printf '  4) deploy/examples/04-lan-ssh-tunnel/\n'
  printf '     不装 Nginx、不暴露公网：仅 127.0.0.1:8765 + ssh -L 隧道直连\n'
  printf '  请按上方目录内 README 完整步骤定制；主机加固仅可选参考 APPENDIX-host-hardening-optional.md。\n'
}

print_node_config_snippet() {
  cat <<'EOF'

================ 主控机 config.json 对接片段模板（占位符需自行替换） ================
在【主控机】的 /opt/warno-web/config.json 的 groups[].servers[] 数组中增加一个对象：

    {
      "id": "srv-node-1",
      "name": "<从节点显示名>",
      "agent_url": "https://<从节点公网IP或域名>:27960",
      "agent_token": "<从节点采集器 Token>",
      "agent_fingerprint": "<从节点采集器证书 SHA-256 指纹>",
      "host": "<从节点公网IP或域名>",
      "port": 13128,
      "rcon_password": "<从节点房间 RCON 密码>",
      "port_base": 20000,
      "rooms": {},
      "rcon_host": "",
      "_group": "<分组ID>",
      "_group_name": "<分组名称>",
      "_group_collapsed": false
    }

查看 Token 与证书指纹的命令（请在【从节点】执行；输出含敏感信息，请勿公开粘贴）：
  Token：
    sudo grep '^WARNO_AGENT_TOKEN=' /etc/warno_agent.env
    # 兼容旧版/自定义安装：sudo cat /etc/warno-agent/token 或 sudo cat /opt/warno_agent/token
  证书 SHA-256 指纹：
    sudo openssl x509 -in /etc/warno_agent/cert.pem -noout -fingerprint -sha256
    # 兼容旧路径：/etc/warno-agent/agent.crt 或 /opt/warno_agent/agent.crt
说明：本脚本不会打印任何明文 Token / 密码 / 指纹；修改主控机 config.json 前请先备份。
EOF
}

run_fresh_preview() {
  say "================ fresh 全新空机一条龙（--dry-run 预览）================"
  printf '本模式正式执行前会展示以下步骤清单并强制等待执行人输入「确认」。\n'
  printf '\n将依次执行：\n'
  printf '  1) bash deploy/warno-deploy.sh deploy\n'
  printf '     （创建/重建房间；已有 variables.ini / maps.txt 等绝不覆盖）\n'
  printf '  2) bash agent/install_agent.sh 27960 --https --write\n'
  printf '     （采集器启用 HTTPS 与写操作；HTTP 会让默认 https 网页端无法连接）\n'
  printf '  3) bash watchdog/install_watchdog.sh\n'
  printf '     （看门狗默认仅告警 ALERT_ONLY=1，不自动重启房间）\n'
  printf '  4) bash web/install_web.sh\n'
  printf '     （安装网页端、生成 config.json、初始化管理员、启动 warno-web 服务）\n'
  printf '  5) 列出 deploy/examples/ 4 套 Web 入口案例供选择参考\n'
  printf '  6) bash install.sh doctor（只读终检）\n'
  printf '\n不会修改宿主机 Fail2Ban、SSHD 配置、sysctl/BBR。\n'
  printf '[dry-run] 未执行任何命令，未修改任何文件。\n'
}

run_fresh() {
  if [ "$DRY_RUN" -eq 1 ]; then
    run_fresh_preview
    return 0
  fi
  require_root
  require_files "deploy/warno-deploy.sh" "agent/install_agent.sh" "watchdog/install_watchdog.sh" "web/install_web.sh"
  say "================ fresh 全新空机一条龙 ================"
  printf '即将按顺序执行以下步骤：\n'
  printf '  1) deploy/warno-deploy.sh deploy（开服，绝不覆盖已有房间配置）\n'
  printf '  2) agent/install_agent.sh 27960 --https --write（采集器 HTTPS + 写操作）\n'
  printf '  3) watchdog/install_watchdog.sh（看门狗，默认仅告警）\n'
  printf '  4) web/install_web.sh（网页端、数据库、systemd 服务与健康自检）\n'
  printf '  5) 列出 deploy/examples/ 4 套 Web 入口案例供选择参考\n'
  printf '  6) install.sh doctor（只读终检）\n'
  printf '注意：不会修改宿主机 Fail2Ban、SSHD 配置、sysctl/BBR。\n'
  confirm_or_abort "请确认是否开始执行上述全新部署步骤。"

  run_critical bash "${ROOT_DIR}/deploy/warno-deploy.sh" deploy
  run_critical bash "${ROOT_DIR}/agent/install_agent.sh" 27960 --https --write
  run_critical bash "${ROOT_DIR}/watchdog/install_watchdog.sh"
  run_critical bash "${ROOT_DIR}/web/install_web.sh"
  print_examples

  say "== 最终只读体检（install.sh doctor）=="
  local rc=0
  bash "${ROOT_DIR}/install.sh" doctor || rc=$?
  if [ "$rc" -eq 0 ]; then
    ok "doctor 终检完成：未发现红色失败项"
  else
    warn "doctor 终检发现红色失败项（退出码 ${rc}），请查看上方报告并修复后重新运行：bash install.sh doctor"
  fi
  printf '\n'
  ok "fresh 部署流程完成。首次登录网页端后请立刻修改管理员密码（如为随机生成）。"
}

show_probe_and_confirm() {
  local prompt="$1" phrase="$2"
  say "== 第一步：只读体检（零副作用）python3 agent/probe_docker.py --full =="
  info "以下命令仅读取 Docker / 房间配置 / RCON 连通性，不会修改任何文件或容器。"
  if ! (cd "$ROOT_DIR" && python3 agent/probe_docker.py --full); then
    die "只读体检失败，无法继续；请先确认 docker 与 python3 可用后重试"
  fi
  confirm_or_abort "$prompt" "$phrase"
}

run_attach_preview() {
  say "================ attach 已有老服无缝接入三件套（--dry-run 预览）================"
  printf '本模式正式执行时第一步强制运行只读体检：\n'
  printf '  0) cd <仓库根目录> && python3 agent/probe_docker.py --full\n'
  printf '     完整展示所有 WARNO 容器的 variables.ini、maps.txt/maps.ini、\n'
  printf '     banned_clients.ini、RCON 连通性与公网暴露面。\n'
  printf '     随后强制等待执行人核对并输入「确认」，确认结论为：\n'
  printf '     「已核对现有房间配置，确认接入三件套（绝不覆盖任何房间配置文件）」\n'
  printf '\n确认后才依次执行：\n'
  printf '  1) bash agent/install_agent.sh 27960 --https --write\n'
  printf '  2) bash watchdog/install_watchdog.sh\n'
  printf '  3) bash web/install_web.sh\n'
  printf '  4) bash install.sh doctor\n'
  printf '\n说明：不触碰任何房间配置文件，不修改 Fail2Ban、SSHD 配置、sysctl/BBR。\n'
  printf '[dry-run] 未执行任何命令，未修改任何文件。\n'
}

run_attach() {
  if [ "$DRY_RUN" -eq 1 ]; then
    run_attach_preview
    return 0
  fi
  require_root
  require_files "agent/probe_docker.py" "agent/install_agent.sh" "watchdog/install_watchdog.sh" "web/install_web.sh"
  say "================ attach 已有老服无缝接入三件套 ================"
  show_probe_and_confirm \
    "请逐项核对上方体检输出中的现有房间配置与 RCON 暴露面；确认后将接入采集器、看门狗、网页端三件套，绝不覆盖任何房间配置文件。" \
    "已核对现有房间配置，确认接入三件套（绝不覆盖任何房间配置文件）"

  run_critical bash "${ROOT_DIR}/agent/install_agent.sh" 27960 --https --write
  run_critical bash "${ROOT_DIR}/watchdog/install_watchdog.sh"
  run_critical bash "${ROOT_DIR}/web/install_web.sh"

  say "== 最终只读体检（install.sh doctor）=="
  local rc=0
  bash "${ROOT_DIR}/install.sh" doctor || rc=$?
  if [ "$rc" -eq 0 ]; then
    ok "doctor 终检完成：未发现红色失败项"
  else
    warn "doctor 终检发现红色失败项（退出码 ${rc}），请查看上方报告并修复后重新运行：bash install.sh doctor"
  fi
}

run_node_preview() {
  say "================ node 远程从节点（--dry-run 预览）================"
  printf '本模式正式执行时第一步强制运行只读体检并强制确认：\n'
  printf '  0) cd <仓库根目录> && python3 agent/probe_docker.py --full\n'
  printf '     确认结论：「已核对现有房间配置，确认接入采集器 + 看门狗（绝不覆盖任何房间配置文件）」\n'
  printf '\n确认后才依次执行：\n'
  printf '  1) bash agent/install_agent.sh 27960 --https --write\n'
  printf '  2) bash watchdog/install_watchdog.sh\n'
  printf '  3) 打印主控机 config.json 对接片段模板与查看 Token/证书指纹命令（不打印明文敏感值）\n'
  printf '\n说明：不安装网页端，不触碰任何房间配置文件，不修改 Fail2Ban、SSHD 配置、sysctl/BBR。\n'
  print_node_config_snippet
  printf '\n[dry-run] 未执行任何命令，未修改任何文件。\n'
}

run_node() {
  if [ "$DRY_RUN" -eq 1 ]; then
    run_node_preview
    return 0
  fi
  require_root
  require_files "agent/probe_docker.py" "agent/install_agent.sh" "watchdog/install_watchdog.sh"
  say "================ node 远程从节点（仅采集器 + 看门狗）================"
  show_probe_and_confirm \
    "请先核对上方体检输出中的现有房间配置；确认后仅在本机安装采集器与看门狗，绝不覆盖任何房间配置文件。" \
    "已核对现有房间配置，确认接入采集器 + 看门狗（绝不覆盖任何房间配置文件）"

  run_critical bash "${ROOT_DIR}/agent/install_agent.sh" 27960 --https --write
  run_critical bash "${ROOT_DIR}/watchdog/install_watchdog.sh"
  print_node_config_snippet
  ok "node 从节点安装完成；请按上方模板在主控机 config.json 中添加此节点。"
}

# -------------------- doctor 只读体检 --------------------

d_ok()   { ok "$*"; DOC_OK=$((DOC_OK + 1)); }
d_warn() { warn "$*"; DOC_WARNS=$((DOC_WARNS + 1)); }
d_fail() { err "$*"; DOC_FAILS=$((DOC_FAILS + 1)); }

doctor_check_probe() {
  say "---- 1/6 容器、RCON 暴露面与 variables.ini 解析风险 ----"
  if [ ! -f "${ROOT_DIR}/agent/probe_docker.py" ]; then
    d_fail "缺少 agent/probe_docker.py，无法执行只读探针"
  elif ! have python3; then
    d_fail "缺少 python3，无法执行只读探针"
  else
    local probe_out="" probe_rc=0 crit=""
    probe_out="$(cd "$ROOT_DIR" && python3 agent/probe_docker.py --full 2>&1)" || probe_rc=$?
    printf '%s\n' "$probe_out"
    if [ "$probe_rc" -ne 0 ]; then
      d_fail "probe_docker.py --full 执行失败（退出码 ${probe_rc}；可能需要 root 或 Docker 未运行）"
    else
      crit="$(printf '%s\n' "$probe_out" | sed -n 's/.*CRITICAL[[:space:]]*\([0-9][0-9]*\)[[:space:]]*\/.*/\1/p' | head -n 1)"
      if [ -n "$crit" ] && [ "$crit" -gt 0 ]; then
        d_fail "probe_docker.py 发现 ${crit} 项 CRITICAL（例如 RCON 公网暴露面），请立即按上方明细处理"
      else
        d_ok "probe_docker.py 未发现 CRITICAL 暴露面"
      fi
      if printf '%s\n' "$probe_out" | grep -q '^\[WARN\]'; then
        d_warn "probe_docker.py 存在 WARN 项，请查看上方明细"
      else
        d_ok "probe_docker.py 无 WARN 项"
      fi
    fi
  fi

  if ! have python3; then
    return 0
  fi
  local line tag path msg found_any=0 ok_any=0
  while IFS=$'\t' read -r tag path msg; do
    case "$tag" in
      NONE)
        found_any=1
        d_warn "未发现 variables.ini（未安装 WARNO 容器或自定义了 BASE_DIR）"
        ;;
      ISSUE)
        found_any=1
        d_fail "variables.ini 存在 INI 解析风险：${path} —— ${msg}"
        ;;
      OK)
        found_any=1
        ok_any=$((ok_any + 1))
        d_ok "variables.ini 解析检查通过：${path}"
        ;;
    esac
  done < <("$PYTHON_BIN_FOR_DOCTOR" - <<'PY' 2>/dev/null || true
import glob
import json
import os
import shutil
import subprocess
import sys

candidates = {}

def add_path(p):
    if not p:
        return
    try:
        if os.path.isfile(p):
            candidates.setdefault(os.path.realpath(p), p)
    except OSError:
        pass

base = os.environ.get("BASE_DIR") or "/root/warno-server"
if os.path.isdir(base):
    for root, dirs, files in os.walk(base, followlinks=False):
        rel = os.path.relpath(root, base)
        depth = 0 if rel == "." else rel.count(os.sep) + 1
        if depth > 6:
            dirs[:] = []
            continue
        if "variables.ini" in files:
            add_path(os.path.join(root, "variables.ini"))

docker = shutil.which("docker")
if docker:
    try:
        ids = subprocess.run(
            [docker, "ps", "-q"], capture_output=True, text=True, timeout=8
        ).stdout.split()
        if ids:
            out = subprocess.run(
                [docker, "inspect"] + ids,
                capture_output=True, text=True, timeout=10,
            ).stdout
            data = json.loads(out) if out.strip() else []
            for c in data or []:
                for m in c.get("Mounts") or []:
                    src = m.get("Source") or ""
                    dst = m.get("Destination") or ""
                    if not src:
                        continue
                    if os.path.isdir(src):
                        add_path(os.path.join(src, "variables.ini"))
                    elif os.path.isfile(src) and (
                        os.path.basename(src) == "variables.ini"
                        or dst.endswith("variables.ini")
                    ):
                        add_path(src)
    except Exception:
        pass

if not candidates:
    print("NONE\t\t")
    sys.exit(0)

def closing_quote_unescaped(val):
    bs = 0
    i = len(val) - 2
    while i >= 1 and val[i] == "\\":
        bs += 1
        i -= 1
    return bs % 2 == 0

for path in sorted(candidates.values()):
    issues = []
    kv = {}
    try:
        with open(path, "r", encoding="utf-8", errors="replace") as f:
            lines = f.readlines()
    except OSError as e:
        print("ISSUE\t%s\t无法读取：%s" % (path, e))
        continue
    for idx, raw in enumerate(lines, 1):
        s = raw.strip()
        if not s or s[0] in "#;":
            continue
        if "=" not in s:
            continue
        key, val = s.split("=", 1)
        key = key.strip()
        val = val.strip()
        lk = key.lower()
        kv[lk] = val
        if lk == "servername":
            quoted = (
                len(val) >= 2
                and val.startswith('"')
                and val.endswith('"')
                and closing_quote_unescaped(val)
            )
            if "=" in val and not quoted:
                issues.append("第 %d 行 ServerName 含未加外层引号的 =" % idx)
            elif '"' in val and not quoted:
                issues.append("第 %d 行 ServerName 含未正确加外层引号/转义的双引号" % idx)
    if kv.get("maprotationtype", "").strip() == "0" and not kv.get("map", "").strip():
        issues.append("MapRotationType=0 但缺少 Map=")
    if issues:
        for msg in issues:
            print("ISSUE\t%s\t%s" % (path, msg))
    else:
        print("OK\t%s\t" % path)
PY
)
  if [ "$found_any" -eq 0 ]; then
    d_warn "未发现可检查的 variables.ini"
  fi
}

doctor_check_services() {
  say "---- 2/6 systemd 服务状态（warno-agent / warno-watchdog / warno-web / nginx）----"
  if ! have systemctl; then
    d_warn "未找到 systemctl（非 systemd 主机），跳过服务状态检查"
    return 0
  fi
  local svc active enabled
  for svc in warno-agent warno-watchdog warno-web; do
    active="$(systemctl is-active "$svc" 2>/dev/null || true)"
    enabled="$(systemctl is-enabled "$svc" 2>/dev/null || true)"
    if [ "$active" = "active" ]; then
      d_ok "服务 ${svc}：运行中（enabled=${enabled:-unknown}）"
    else
      d_fail "服务 ${svc}：未运行（active=${active:-unknown}, enabled=${enabled:-unknown}）"
    fi
  done
  active="$(systemctl is-active nginx 2>/dev/null || true)"
  enabled="$(systemctl is-enabled nginx 2>/dev/null || true)"
  if [ "$active" = "active" ]; then
    d_ok "服务 nginx：运行中（enabled=${enabled:-unknown}）"
  elif [ "$enabled" = "not-found" ] || [ -z "$active" ] || [ "$active" = "unknown" ]; then
    d_warn "服务 nginx：未安装或未运行（若采用案例 04 SSH 隧道入口可忽略；其余案例需配置 Nginx）"
  else
    d_warn "服务 nginx：未运行（active=${active:-unknown}, enabled=${enabled:-unknown}）"
  fi
}

doctor_check_permissions() {
  say "---- 3/6 /opt/warno-web 权限边界 ----"
  local web_dir="${INSTALL_DIR:-/opt/warno-web}"
  if [ ! -d "$web_dir" ]; then
    d_warn "未安装网页控制台：${web_dir} 不存在"
    return 0
  fi
  local path mode owner
  for path in "$web_dir" "$web_dir/web" "$web_dir/web/static" "$web_dir/web/images"; do
    if [ ! -e "$path" ]; then
      if [ "$path" = "$web_dir/web/images" ]; then
        d_warn "静态卡图目录不存在：${path}（Nginx 磁盘直出前请确认）"
      else
        d_fail "目录缺失：${path}"
      fi
      continue
    fi
    mode="$(stat -c '%a' "$path" 2>/dev/null || true)"
    if [ "$mode" = "755" ]; then
      d_ok "目录权限 755：${path}"
    else
      d_fail "目录权限应为 755：${path}（当前 ${mode:-未知}）"
    fi
  done

  local cfg="${web_dir}/config.json"
  if [ ! -f "$cfg" ]; then
    d_fail "缺少配置文件：${cfg}"
  else
    mode="$(stat -c '%a' "$cfg" 2>/dev/null || true)"
    owner="$(stat -c '%U:%G' "$cfg" 2>/dev/null || true)"
    if [ "$mode" = "600" ]; then
      d_ok "config.json 权限 600（属主 ${owner:-未知}）"
    else
      d_fail "config.json 权限应为 600：${cfg}（当前 ${mode:-未知}，属主 ${owner:-未知}）"
    fi
    if [ "$owner" != "warno-web:warno-web" ]; then
      d_warn "config.json 属主应为 warno-web:warno-web（当前 ${owner:-未知}）"
    fi
  fi

  local data_dir="${web_dir}/data"
  if [ ! -d "$data_dir" ]; then
    d_fail "缺少数据目录：${data_dir}"
  else
    mode="$(stat -c '%a' "$data_dir" 2>/dev/null || true)"
    owner="$(stat -c '%U:%G' "$data_dir" 2>/dev/null || true)"
    if [ "$mode" = "700" ]; then
      d_ok "data/ 权限 700（属主 ${owner:-未知}）"
    else
      d_fail "data/ 权限应为 700：${data_dir}（当前 ${mode:-未知}，属主 ${owner:-未知}）"
    fi
    if [ "$owner" != "warno-web:warno-web" ]; then
      d_warn "data/ 属主应为 warno-web:warno-web（当前 ${owner:-未知}）"
    fi
  fi

  local orphan="${data_dir}/auth.db"
  if [ -e "$orphan" ]; then
    d_fail "发现误建的孤儿数据库：${orphan}（应统一使用 ${data_dir}/warno_web.db；请备份确认后手动清理）"
  else
    d_ok "未发现孤儿 data/auth.db"
  fi
}

doctor_check_health() {
  say "---- 4/6 /api/health 回环响应 ----"
  local port="${WEB_PORT:-8765}" body=""
  if ! have curl; then
    d_fail "缺少 curl，无法检查 http://127.0.0.1:${port}/api/health"
    return 0
  fi
  if body="$(curl -fsS --max-time 5 "http://127.0.0.1:${port}/api/health" 2>/dev/null)"; then
    if printf '%s' "$body" | grep -q '"ok"[[:space:]]*:[[:space:]]*true'; then
      d_ok "/api/health 回环响应正常：${body}"
    else
      d_fail "/api/health 返回异常内容：${body}"
    fi
  else
    d_fail "/api/health 回环无响应：http://127.0.0.1:${port}/api/health"
  fi
}

doctor_check_certs() {
  say "---- 5/6 HTTPS 证书与续期定时器 ----"
  local certs=() cert enddate end_ts now_ts hours
  if [ -f /etc/nginx/ssl/warno-ip.fullchain.pem ]; then
    certs+=(/etc/nginx/ssl/warno-ip.fullchain.pem)
  fi
  for cert in /etc/letsencrypt/live/*/fullchain.pem; do
    if [ -f "$cert" ]; then
      certs+=("$cert")
    fi
  done
  if [ "${#certs[@]}" -eq 0 ]; then
    d_warn "未发现常见 HTTPS 证书路径（/etc/nginx/ssl/warno-ip.fullchain.pem 或 /etc/letsencrypt/live/*/fullchain.pem）"
  elif ! have openssl; then
    d_warn "未找到 openssl，无法检查证书剩余有效期"
  else
    for cert in "${certs[@]}"; do
      enddate="$(openssl x509 -in "$cert" -noout -enddate 2>/dev/null | sed -n 's/^notAfter=//p' || true)"
      end_ts=""
      if [ -n "$enddate" ]; then
        end_ts="$(date -d "$enddate" +%s 2>/dev/null || true)"
      fi
      if [ -z "$end_ts" ]; then
        d_warn "无法解析证书有效期：${cert}"
        continue
      fi
      now_ts="$(date +%s)"
      hours=$(( (end_ts - now_ts) / 3600 ))
      if [ "$hours" -le 0 ]; then
        d_fail "证书已过期 ${cert}（剩余约 ${hours} 小时）"
      elif [ "$hours" -lt 72 ]; then
        d_warn "证书即将到期 ${cert}（剩余约 ${hours} 小时，<72h 请立即续期）"
      else
        d_ok "证书有效 ${cert}（剩余约 ${hours} 小时）"
      fi
    done
  fi

  if have systemctl && systemctl list-unit-files warno-cert-check.timer 2>/dev/null | grep -q '^warno-cert-check\.timer'; then
    local timer_active timer_enabled
    timer_active="$(systemctl is-active warno-cert-check.timer 2>/dev/null || true)"
    timer_enabled="$(systemctl is-enabled warno-cert-check.timer 2>/dev/null || true)"
    if [ "$timer_active" = "active" ]; then
      d_ok "warno-cert-check.timer：运行中（enabled=${timer_enabled:-unknown}）"
    else
      d_warn "warno-cert-check.timer：存在但未运行（active=${timer_active:-unknown}, enabled=${timer_enabled:-unknown}）；可执行 systemctl enable --now warno-cert-check.timer"
    fi
  else
    info "warno-cert-check.timer 不存在（采用案例 01 无域名 IP HTTPS 时建议安装）"
  fi
}

doctor_check_resources() {
  say "---- 6/6 内存、Swap、根分区磁盘与日志轮转 ----"
  if [ -r /proc/meminfo ]; then
    local mem_line
    mem_line="$(awk '
      /^MemTotal:/ {t=$2}
      /^MemAvailable:/ {a=$2}
      /^SwapTotal:/ {st=$2}
      /^SwapFree:/ {sf=$2}
      END {
        if (a == "") a = 0
        if (st == "") st = 0
        if (sf == "") sf = 0
        printf "%.0f %.0f %.0f %.0f", t/1024, a/1024, st/1024, sf/1024
      }' /proc/meminfo)"
    local mem_total mem_avail swap_total swap_free
    read -r mem_total mem_avail swap_total swap_free <<< "$mem_line"
    d_ok "内存：总计 ${mem_total} MB，可用 ${mem_avail} MB；Swap：总计 ${swap_total} MB，空闲 ${swap_free} MB"
  else
    d_warn "无法读取 /proc/meminfo"
  fi

  local df_line total used avail pct avail_mb
  if df_line="$(df -Pk / 2>/dev/null | awk 'NR==2 {print $2" "$3" "$4" "$5}')"; then
    read -r total used avail pct <<< "$df_line"
    if [ -n "${avail:-}" ] && [ "$avail" -eq "$avail" ] 2>/dev/null; then
      avail_mb=$((avail / 1024))
      total=$((total / 1024))
      used=$((used / 1024))
      if [ "$avail_mb" -lt 2048 ] || [ "${pct%\%}" -ge 90 ]; then
        d_warn "根分区磁盘余量偏低：总计 ${total} MB / 已用 ${used} MB / 可用 ${avail_mb} MB（使用率 ${pct}）"
      else
        d_ok "根分区磁盘：总计 ${total} MB / 已用 ${used} MB / 可用 ${avail_mb} MB（使用率 ${pct}）"
      fi
    else
      d_warn "无法解析根分区磁盘信息"
    fi
  else
    d_warn "无法执行 df 检查根分区磁盘"
  fi

  if grep -rqE '^[[:space:]]*SystemMaxUse=' /etc/systemd/journald.conf /etc/systemd/journald.conf.d 2>/dev/null; then
    local j_limit
    j_limit="$(grep -rhE '^[[:space:]]*SystemMaxUse=' /etc/systemd/journald.conf /etc/systemd/journald.conf.d 2>/dev/null | tail -n 1 | tr -d '\r')"
    local j_usage=""
    if have journalctl; then
      j_usage="$(journalctl --disk-usage 2>/dev/null | tail -n 1 || true)"
    fi
    d_ok "journald 日志限额存在：${j_limit}${j_usage:+（当前 ${j_usage}）}"
  else
    d_warn "journald 未发现 SystemMaxUse 限额配置（deploy 会写入 /etc/systemd/journald.conf.d/warno-limit.conf）"
  fi

  local docker_json="/etc/docker/daemon.json"
  if [ ! -f "$docker_json" ]; then
    d_warn "Docker 日志轮转未配置：缺少 ${docker_json}"
  elif have python3; then
    local dlog=""
    dlog="$(python3 - "$docker_json" <<'PY' 2>/dev/null || true
import json
import sys

path = sys.argv[1]
try:
    with open(path, "r", encoding="utf-8") as f:
        data = json.load(f)
except Exception as e:
    print("INVALID:%s" % type(e).__name__)
    sys.exit(0)
if not isinstance(data, dict):
    print("INVALID:not-object")
    sys.exit(0)
driver = data.get("log-driver", "")
opts = data.get("log-opts") or {}
if driver == "json-file" and opts.get("max-size") and opts.get("max-file"):
    print("OK:%s max-size=%s max-file=%s" % (driver, opts.get("max-size"), opts.get("max-file")))
else:
    print("MISSING:log-driver=%s max-size=%s max-file=%s" % (driver, opts.get("max-size"), opts.get("max-file")))
PY
)"
    case "$dlog" in
      OK:*) d_ok "Docker 日志轮转已配置：${dlog#OK:}" ;;
      MISSING:*) d_warn "Docker 日志轮转不完整：${dlog#MISSING:}" ;;
      INVALID:*) d_warn "无法解析 ${docker_json}：${dlog#INVALID:}" ;;
      *) d_warn "无法读取 ${docker_json}" ;;
    esac
  else
    if grep -q '"log-driver"[[:space:]]*:[[:space:]]*"json-file"' "$docker_json"; then
      d_ok "Docker 日志轮转配置存在（json-file）"
    else
      d_warn "Docker 日志轮转未配置为 json-file"
    fi
  fi
}

run_doctor() {
  DOC_FAILS=0
  DOC_WARNS=0
  DOC_OK=0
  PYTHON_BIN_FOR_DOCTOR="$(command -v python3 || true)"
  say "================ WARNO 控制器 2.0 只读体检 v${VERSION} ================"
  info "零副作用体检：不修改任何文件、服务、防火墙或容器。若需完整检查 Docker 信息，建议使用 sudo 运行。"
  doctor_check_probe
  doctor_check_services
  doctor_check_permissions
  doctor_check_health
  doctor_check_certs
  doctor_check_resources
  say "================ 红绿灯体检汇总 ================"
  printf '  %s绿(OK)：%d%s    %s黄(WARN)：%d%s    %s红(FAIL)：%d%s\n' \
    "$C_GREEN" "${DOC_OK:-0}" "$C_RESET" \
    "$C_YELLOW" "${DOC_WARNS:-0}" "$C_RESET" \
    "$C_RED" "${DOC_FAILS:-0}" "$C_RESET"
  if [ "${DOC_FAILS:-0}" -gt 0 ]; then
    err "存在 ${DOC_FAILS} 项红色失败项，请按上方提示逐项修复后重新运行：sudo bash install.sh doctor"
    return 1
  fi
  ok "未发现红色失败项。"
  return 0
}

parse_args() {
  while [ "$#" -gt 0 ]; do
    case "$1" in
      fresh|attach|node|doctor)
        if [ -n "$ACTION" ] && [ "$ACTION" != "$1" ]; then
          die "只能指定一个子命令（已有 ${ACTION}，又收到 ${1}）"
        fi
        ACTION="$1"
        shift
        ;;
      --dry-run)
        DRY_RUN=1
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

main() {
  parse_args "$@"
  if [ -z "$ACTION" ]; then
    show_menu
  fi
  case "$ACTION" in
    fresh) run_fresh ;;
    attach) run_attach ;;
    node) run_node ;;
    doctor)
      if [ "$DRY_RUN" -eq 1 ]; then
        info "doctor 本身就是零副作用只读体检，直接执行。"
      fi
      run_doctor
      ;;
    *) usage; exit 2 ;;
  esac
}

main "$@"
