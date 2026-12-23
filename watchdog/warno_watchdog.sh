#!/usr/bin/env bash
# ============================================================
# WARNO 看门狗 v2.2（纯采集器架构，零 RCON 密码依赖）
#
# 设计原则：
#   1. 采集器（warno-agent）是唯一的房间健康与在线人数权威来源，不直连 RCON。
#   2. 读不到采集器时只记降级告警，绝不盲目重启容器。
#   3. 多重防误杀保护：
#        - 容器日志停滞 > STALE_MIN 分钟
#        - 采集器回报 rcon_at 超过 RCON_STALE_SEC 秒无应答
#        - 等待 SECOND_WAIT 秒后二次确认 RCON 与日志仍未恢复
#        - 采集器确认在线人数为 0，且 ss 检测无外部 TCP 连接
#        - 单房冷却期 COOLDOWN 秒 + 单日上限 DAILY_MAX 次
#   4. 默认 ALERT_ONLY=1（只告警不重启），确认运行稳定后再改为 0 启用自动重启。
# ============================================================
set -uo pipefail
trap '' PIPE

STALE_MIN="${STALE_MIN:-10}"
RCON_STALE_SEC="${RCON_STALE_SEC:-120}"
SECOND_WAIT="${SECOND_WAIT:-60}"
CHECK_INTERVAL="${CHECK_INTERVAL:-60}"
COOLDOWN="${COOLDOWN:-1800}"
DAILY_MAX="${DAILY_MAX:-5}"
ALERT_ONLY="${ALERT_ONLY:-1}"
NAME_PREFIX="${NAME_PREFIX:-warno-server}"
DISCOVER_FROM_AGENT="${DISCOVER_FROM_AGENT:-1}"
GAME_PORT_START="${GAME_PORT_START:-13128}"
AGENT_ENV_FILE="${AGENT_ENV_FILE:-/etc/warno_agent.env}"
AGENT_CERT_FILE="${AGENT_CERT_FILE:-/etc/warno_agent/cert.pem}"
STATE_DIR="${STATE_DIR:-/var/lib/warno-watchdog}"

mkdir -p "$STATE_DIR"

log() {
  printf '%s [warno-watchdog] %s\n' "$(date '+%F %T')" "$*"
}

# 读取采集器地址（自动适配 https/http）与令牌
load_agent_conn() {
  AGENT_TOKEN=""
  AGENT_PORT="27960"
  AGENT_SCHEME="http"
  if [ ! -f "$AGENT_ENV_FILE" ]; then
    return 1
  fi
  AGENT_TOKEN="$(grep -E '^WARNO_AGENT_TOKEN=' "$AGENT_ENV_FILE" 2>/dev/null | head -1 | cut -d= -f2- | tr -d '\r\n')"
  local p
  p="$(grep -E '^WARNO_AGENT_PORT=' "$AGENT_ENV_FILE" 2>/dev/null | head -1 | cut -d= -f2- | tr -d '\r\n')"
  [ -n "$p" ] && AGENT_PORT="$p"
  [ -n "$AGENT_TOKEN" ] || return 1
  if [ -n "${AGENT_URL_OVERRIDE:-}" ]; then
    AGENT_BASE="$AGENT_URL_OVERRIDE"
  else
    if [ -f "$AGENT_CERT_FILE" ]; then
      AGENT_SCHEME="https"
    fi
    AGENT_BASE="${AGENT_SCHEME}://127.0.0.1:${AGENT_PORT}"
  fi
  return 0
}

agent_get() {
  local path="$1" out=""
  load_agent_conn || return 1
  out="$(curl -sk --max-time 4 -H "X-Agent-Token: $AGENT_TOKEN" "${AGENT_BASE}${path}" 2>/dev/null || true)"
  if [ -z "$out" ] && [ -z "${AGENT_URL_OVERRIDE:-}" ]; then
    local alt="http"
    [ "$AGENT_SCHEME" = "http" ] && alt="https"
    out="$(curl -sk --max-time 4 -H "X-Agent-Token: $AGENT_TOKEN" "${alt}://127.0.0.1:${AGENT_PORT}${path}" 2>/dev/null || true)"
  fi
  [ -n "$out" ] || return 1
  printf '%s' "$out"
}

# 发现本机需要监控的 WARNO 容器（优先向采集器 /servers 查询，失败回退 docker ps 前缀匹配）
discover_containers() {
  local body names=""
  if [ "$DISCOVER_FROM_AGENT" = "1" ]; then
    body="$(agent_get '/servers' 2>/dev/null || true)"
    if [ -n "$body" ]; then
      names="$(printf '%s' "$body" | python3 -c '
import json, sys
try:
    d = json.load(sys.stdin)
except Exception:
    sys.exit(0)
out = []
if isinstance(d, dict):
    cs = d.get("containers")
    if isinstance(cs, list):
        out.extend(str(x) for x in cs if x)
    elif isinstance(cs, dict):
        out.extend(str(k) for k in cs.keys() if k)
for n in sorted(set(out)):
    print(n)
' 2>/dev/null || true)"
    fi
  fi
  if [ -n "$names" ]; then
    printf '%s\n' "$names"
    return 0
  fi
  docker ps --filter "name=$NAME_PREFIX" --format '{{.Names}}' 2>/dev/null | sort
}

# 从采集器单房 snapshot 中提取 rcon_at 和在线人数（取 server.players_count 与 online_count 较大值防误杀）
agent_room_metrics() {
  local name="$1" body
  body="$(agent_get "/state?container=${name}" 2>/dev/null || true)"
  [ -n "$body" ] || return 1
  printf '%s' "$body" | python3 -c '
import json, sys
try:
    d = json.load(sys.stdin)
except Exception:
    sys.exit(1)
if not isinstance(d, dict):
    sys.exit(1)
ra = d.get("rcon_at")
srv = d.get("server") if isinstance(d.get("server"), dict) else {}
cands = []
for v in (srv.get("players_count"), d.get("online_count")):
    if v is not None:
        try:
            cands.append(int(v))
        except Exception:
            pass
if not cands and isinstance(d.get("online_players"), list):
    cands.append(len(d["online_players"]))
pc = max(cands) if cands else None
print("" if ra is None else int(float(ra)), "" if pc is None else pc)
' 2>/dev/null
}

# 获取容器最近一条日志距今多少秒
log_age() {
  local ts ep now
  ts="$(docker logs --tail 1 --timestamps "$1" 2>/dev/null | head -1 | awk '{print $1}')"
  [ -n "$ts" ] || return 1
  ep="$(date -u -d "$(printf '%s' "$ts" | cut -c1-19)" +%s 2>/dev/null)" || return 1
  now="$(date -u +%s)"
  printf '%s' $(( now - ep ))
}

# 检查该容器游戏端口是否存在外部已建立 TCP 连接（有外部连接绝不重启）
container_ext_conns() {
  local name="$1" ports total=0 p n
  ports="$(docker port "$name" 2>/dev/null | awk -F: '{print $NF}' | grep -E '^[0-9]+$' | sort -u || true)"
  if [ -z "$ports" ]; then
    local suffix="${name#$NAME_PREFIX}"
    case "$suffix" in
      ''|*[!0-9]*) ;;
      *) ports="$(( GAME_PORT_START + suffix - 1 ))" ;;
    esac
  fi
  for p in $ports; do
    n="$(ss -tn state established "( sport = :$p )" 2>/dev/null | tail -n +2 | awk '{print $5}' | grep -vc '^127[.]0[.]0[.]1' || true)"
    [ -n "$n" ] || n=0
    total=$(( total + n ))
  done
  printf '%s' "$total"
}

do_restart() {
  local name="$1" why="$2"
  local f="$STATE_DIR/${name}.last"
  local dfl="$STATE_DIR/${name}.day"
  local today n=0 d=""
  today="$(date +%F)"

  if [ -f "$f" ] && [ $(( $(date +%s) - $(cat "$f" 2>/dev/null || echo 0) )) -lt "$COOLDOWN" ]; then
    log "SKIP $name 冷却中（${COOLDOWN}s 内已重启过）"
    return 0
  fi
  if [ -f "$dfl" ]; then
    read -r d n < "$dfl" 2>/dev/null || true
    [ "$d" = "$today" ] || n=0
  fi
  if [ "${n:-0}" -ge "$DAILY_MAX" ]; then
    log "SKIP $name 今日已达重启上限（$DAILY_MAX 次）"
    return 0
  fi
  if [ "$ALERT_ONLY" = "1" ]; then
    log "ALERT(只告警，不重启) $name 原因：$why"
    return 0
  fi

  log "RESTART $name 原因：$why"
  if docker restart "$name" >/dev/null 2>&1; then
    date +%s > "$f"
    printf '%s %s\n' "$today" $(( n + 1 )) > "$dfl"
  else
    log "ERROR $name 执行 docker restart 失败"
  fi
}

log "===== 启动 v2.2 ALERT_ONLY=$ALERT_ONLY STALE_MIN=$STALE_MIN RCON_STALE_SEC=$RCON_STALE_SEC SECOND_WAIT=$SECOND_WAIT ====="

agent_fail_streak=0

while true; do
  if ! agent_get '/health' >/dev/null 2>&1; then
    agent_fail_streak=$(( agent_fail_streak + 1 ))
    if [ "$agent_fail_streak" -eq 1 ] || [ $(( agent_fail_streak % 5 )) -eq 0 ]; then
      log "WARN 采集器不可达（连续 ${agent_fail_streak} 轮），看门狗降级为只告警、不执行任何重启"
    fi
    sleep "$CHECK_INTERVAL"
    continue
  fi
  if [ "$agent_fail_streak" -gt 0 ]; then
    log "INFO 采集器连接已恢复（此前连续不可达 ${agent_fail_streak} 轮）"
    agent_fail_streak=0
  fi

  while IFS= read -r name; do
    [ -n "$name" ] || continue
    age="$(log_age "$name" 2>/dev/null || printf '')"
    if [ -z "$age" ]; then
      log "ALERT $name 读不到日志时间（不动作）"
      continue
    fi
    if [ "$age" -le $(( STALE_MIN * 60 )) ]; then
      continue
    fi

    metrics="$(agent_room_metrics "$name" 2>/dev/null || printf '')"
    ra="$(printf '%s' "$metrics" | awk '{print $1}')"
    pc="$(printf '%s' "$metrics" | awk '{print $2}')"
    if [ -z "$ra" ]; then
      log "ALERT $name 日志停滞 ${age}s，但读不到采集器 rcon_at（不动作）"
      continue
    fi
    rnow=$(( $(date +%s) - ra ))
    if [ "$rnow" -le "$RCON_STALE_SEC" ]; then
      continue
    fi
    if [ -n "$pc" ] && [ "$pc" -gt 0 ]; then
      log "ALERT $name 日志停滞 ${age}s 且 RCON ${rnow}s 无应答，但采集器显示在线 ${pc} 人，绝不重启"
      continue
    fi

    log "INFO $name 日志停滞 ${age}s 且 RCON 已 ${rnow}s 无应答（在线 ${pc:-未知} 人），${SECOND_WAIT}s 后二次确认"
    sleep "$SECOND_WAIT"

    metrics2="$(agent_room_metrics "$name" 2>/dev/null || printf '')"
    ra2="$(printf '%s' "$metrics2" | awk '{print $1}')"
    pc2="$(printf '%s' "$metrics2" | awk '{print $2}')"
    if [ -n "$ra2" ]; then
      rnow2=$(( $(date +%s) - ra2 ))
      if [ "$rnow2" -le "$RCON_STALE_SEC" ]; then
        log "INFO $name RCON 已恢复（${rnow2}s），跳过"
        continue
      fi
    else
      rnow2="$rnow"
    fi

    age2="$(log_age "$name" 2>/dev/null || printf '')"
    if [ -n "$age2" ] && [ "$age2" -le $(( STALE_MIN * 60 )) ]; then
      log "INFO $name 日志已恢复（${age2}s），跳过"
      continue
    fi

    if [ -n "$pc2" ] && [ "$pc2" -gt 0 ]; then
      log "ALERT $name 二次确认显示在线 ${pc2} 人，取消重启"
      continue
    fi

    conns="$(container_ext_conns "$name")"
    if [ "${conns:-0}" -gt 0 ]; then
      log "ALERT $name 检测到 ${conns} 条外部连接，取消重启"
      continue
    fi

    do_restart "$name" "RCON ${rnow2}s 无应答 + 日志停滞 ${age2:-$age}s + 0 在线 + 无外部连接"
  done < <(discover_containers)

  sleep "$CHECK_INTERVAL"
done
