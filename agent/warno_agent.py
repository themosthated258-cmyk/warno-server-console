#!/usr/bin/env python3
# -*- coding: utf-8 -*-
"""
WARNO 日志代理（本地版）—— 单文件、零依赖

作用：读取 WARNO Docker 容器日志 → 解析成结构化数据 → 提供只读 HTTP 接口
      本地 App 主动拉取即可，穿透任何 NAT。

运行（推荐：自动发现所有房间）：
    sudo python3 warno_agent.py --auto --port 27960 --token 你的口令

运行（手动指定房间）：
    sudo python3 warno_agent.py --container warno-server1 warno-server2 --port 27960 --token 口令

自测（不需要服务器，直接喂日志文件）：
    python3 warno_agent.py --replay sample.log

只依赖 Python 标准库；日志读取用 docker 命令，不装任何 Python 包。
"""

import argparse
import base64
import hashlib
import hmac
import json
import os
import re
import select
import shlex
import shutil
import socket
import struct
import subprocess
import sys
import threading
import time
from collections import OrderedDict, deque
from datetime import datetime, timezone, timedelta
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

VERSION = "0.2.7"   # 2026-12-24：永久参数 variables.ini 受控读写 + 快照/防呆校验
# 打包时刻：用来确认服务器上跑的到底是不是最新这一份
BUILD = time.strftime("%Y-%m-%d %H:%M:%SZ", time.gmtime())

# 一条连接空闲多久没发请求就断开（秒）。
# BUG-029（2026-12-11）：以前握手之后把超时取消了，电脑端断网、程序被结束、
# 网络中途断开又没发出「关闭」信号时，服务器这边的线程会永远等下一个请求。
# VPS1 跑 16.7 天积了 96 个这样的线程、96 条死连接，约 70MB 内存，只增不减。
# 桌面端每 0.5 秒就发一次请求，正常使用碰不到 90 秒；碰到了也没关系——
# agent_client 出错会自动丢掉连接重来一次。
HTTP_IDLE_TIMEOUT = 90

# Windows 控制台默认 GBK，强制 UTF-8，避免中文乱码
try:
    sys.stdout.reconfigure(encoding="utf-8", errors="replace")
    sys.stderr.reconfigure(encoding="utf-8", errors="replace")
except Exception:
    pass

# ============================================================
#  日志解析规则
#  全部来自真实 WARNO 服务器日志，逐条验证过
# ============================================================

RULES = [
    # 玩家
    ("player_join", re.compile(r'Client added in session \(EugNetId : (?P<id>\d+),'
                               r'.*?IP : (?P<ip>[\d.]+):(?P<port>\d+)\)')),
    ("player_prop", re.compile(r'Setting initial player property (?P<key>\w+) '
                               r'with value (?P<val>.*?) \(mms id (?P<id>\d+)\)')),
    ("client_var", re.compile(r'Client (?P<id>\d+) variable (?P<key>\w+) set to "?(?P<val>.*?)"?$')),
    ("client_req", re.compile(r'Client (?P<id>\d+) request command : (?P<cmd>.+)$')),
    ("player_leave", re.compile(r'Disconnecting client (?P<id>\d+) with IP (?P<ip>[\d.]+):(?P<port>\d+) '
                                r'\(reason : (?P<reason>\d+)\)')),
    ("player_neterr", re.compile(r'Network error with player (?P<id>\d+) at IP')),
    ("pending_reject", re.compile(r'Rejecting pending client with IP (?P<ip>[\d.]+):(?P<port>\d+) '
                                  r'\(reason : (?P<reason>\d+)\)')),
    ("new_client", re.compile(r'New client trying to connect from IP (?P<ip>[\d.]+):(?P<port>\d+)')),
    # 封禁
    ("banned", re.compile(r'Client (?P<id>\d+) has been banned during (?P<hours>\d+) hours?')),
    ("unbanned", re.compile(r'Client (?P<id>\d+) has been unbanned')),
    # 服务器变量（一条覆盖：地图 / 人数 / 计时 / 阶段 / 所有设置项）
    ("server_var", re.compile(r'^Variable (?P<key>\w+) set to "?(?P<val>.*?)"?$')),
    ("server_var_rejected", re.compile(r'^Variable (?P<key>\w+) not set to "?(?P<val>.*?)"? '
                                       r'\(reason : (?P<reason>.+)\)$')),
    ("map_added", re.compile(r'^Adding map : (?P<code>.+)$')),
    ("map_reading", re.compile(r'^Reading Map list from (?P<file>.+)$')),
    ("server_boot", re.compile(r'^Initializing Server Properties')),
    ("server_matchmaking", re.compile(r'^Entering in matchmaking state')),
    ("phase_line", re.compile(r'^Entering in (?P<name>\w+) phase state')),
    # RCON 审计
    ("rcon_cmd", re.compile(r'^RCon request command : (?P<cmd>.+)$')),
    ("rcon_auth", re.compile(r'New rcon connection validated -> (?P<ip>\S+) : (?P<port>\d+)')),
    ("rcon_new", re.compile(r'^New Rcon connection in progress')),
    # 服务器公开地址
    ("public_addr", re.compile(r'dedicated server can be used by clients on IP '
                               r'(?P<ip>[\d.]+):(?P<port>\d+)')),
    # SteamID
    ("steam64", re.compile(r'VirtualData/SteamGamerPicture/(?P<steam64>\d{17})')),
]

# 这些变量属于"玩家资料"，不进服务器设置表
PLAYER_KEYS = {"PlayerUserId", "PlayerName", "PlayerLevel", "PlayerElo",
               "PlayerRank", "PlayerAvatar", "PlayerDeckContent", "PlayerReady",
               "PlayerAlliance", "PlayerIALevel"}

# 这些服务器变量进设置表（其余也会收，只是这几个重点展示）
SETTING_KEYS = {
    "ServerName", "Password", "NbMaxPlayer", "NbMinPlayer", "MaxTeamSize",
    "DeltaMaxTeamSize", "GameType", "CombatRule", "InitMoney", "IncomeRate",
    "Upkeep", "TimeLimit", "ScoreLimit", "WarmupCountdown", "LoadingTimeMax",
    "DeploiementTimeMax", "DebriefingTimeMax", "AllowObservers", "ObserverDelay",
    "MapRotationType", "InverseSpawnPoints", "MapSelection", "CoopVsAI",
    "MustRandomizeStartingPoints", "DivisionTagFilter", "AutoFillAI",
    "DeltaTimeCheckAutoFillAI", "PlayerMinLevel", "PlayerMaxLevel", "Private",
    "WithHost", "Seed", "TickRate", "NbIA", "IsNetworkMode", "EnvironmentSettings",
    "GameMode", "DeploymentMode",
}

# 注意：玩家阵营（北约/华约）以「卡组码解出的师属（DIV_META）」为基准，
# 并结合日志里明确出现的 `Client <ID> variable PlayerAlliance set to 0/1` 做时间戳融合：
# - 解决 WARNO 日志不记录初始北约分配的问题（标准房进房选师即 100% 准）；
# - 解决管理员点「跳边」或玩家换边后未立即换卡组前的阵营滞后（以及内战房换边）；
# - 两者都没抓到时如实返回 None（前端放「未分边」），绝不瞎猜。
# "跳边"动作：setpvar <ID> PlayerAlliance <0|1>

# --- 比赛阶段 ---------------------------------------------------------------
# 数字来自这个房间实跑日志，而且服务器自己会在下一行写出阶段名：
#     Variable GameState set to "51"  ->  Entering in loading phase state
#     Variable GameState set to "52"  ->  Entering in deploiement phase state
#     Variable GameState set to "53"  ->  Entering in command phase state
#     Variable GameState set to "101" ->  Entering in debriephing phase state
# 0 是大厅（等玩家进人），它没有对应的 Entering 行。
# 十个房间合计跑了几百场，只出现过这 5 个值。
# 时长也自洽：52 恒定 180 秒 = DeploiementTimeMax；101 最长 131 秒 = DebriefingTimeMax。
GAME_PHASE = {
    0:   ("lobby",      "等待玩家"),
    51:  ("loading",    "加载地图"),
    52:  ("deployment", "部署阶段"),
    53:  ("command",    "战斗中"),
    101: ("debriefing", "结算"),
}

# 引擎自己的拼法（deploiement / debriephing 是官方原文，不是错别字）
ENGINE_PHASE_ALIAS = {
    "loading": 51, "deploiement": 52, "deployment": 52,
    "command": 53, "debriephing": 101, "debriefing": 101,
}

# 断线原因码（从真实日志归纳，待后续验证补全）
REASON_TEXT = {
    "21": "对局结束，断开连接",   # 每场比赛结束时全体玩家都会收到这个
    "24": "被踢出 / 被封禁",
    "25": "连接被拒绝",
    "26": "连接被拒绝",
    "42": "网络掉线",
}

MAX_EVENTS = 800
MAX_RAW_LINES = 2000

# ============================================================
#  内置网页监控面板
#  纯内联 HTML/CSS/JS，不引用任何外部资源（服务器在境外，加载 CDN 很慢）。
#  用途：没装本地程序时也能用浏览器看；也方便远程排障。
# ============================================================
DASHBOARD_HTML = r"""<!doctype html>
<html lang="zh-CN"><head><meta charset="utf-8">
<meta name="viewport" content="width=device-width,initial-scale=1">
<title>WARNO 服务器监控</title>
<style>
*{box-sizing:border-box;margin:0;padding:0}
body{background:#0d1117;color:#e6edf3;font:14px/1.55 -apple-system,"Segoe UI","Microsoft YaHei",sans-serif;padding:22px}
header{display:flex;justify-content:space-between;align-items:flex-end;margin-bottom:16px;flex-wrap:wrap;gap:10px}
h1{font-size:17px;font-weight:600}
.sub{color:#7d8590;font-size:12px}
.dot{display:inline-block;width:7px;height:7px;border-radius:50%;background:#3fb950;margin-right:6px;vertical-align:middle}
.dot.bad{background:#f85149}
.grid{display:grid;grid-template-columns:repeat(auto-fill,minmax(290px,1fr));gap:12px}
.card{background:#161b22;border:1px solid #30363d;border-radius:10px;padding:14px;cursor:pointer;transition:border-color .15s,transform .15s}
.card:hover{border-color:#58a6ff;transform:translateY(-1px)}
.card.sel{border-color:#58a6ff;box-shadow:0 0 0 1px #58a6ff}
.card.dead{opacity:.45}
.r{display:flex;justify-content:space-between;align-items:center;gap:8px}
.nm{font-weight:600;font-size:13px}
.mp{color:#7d8590;font-size:12px;margin-top:7px;word-break:break-all;min-height:19px}
.ft{display:flex;justify-content:space-between;align-items:center;margin-top:10px}
.cnt{font-size:20px;font-weight:700}
.cnt small{font-size:11px;color:#7d8590;font-weight:400}
.b{font-size:11px;padding:2px 9px;border-radius:20px;font-weight:600;white-space:nowrap}
.p-lobby{background:#21262d;color:#8b949e}
.p-loading{background:#0d419d;color:#cae8ff}
.p-deployment{background:#9e6a03;color:#fff8c5}
.p-command{background:#1a7f37;color:#dafbe1}
.p-debriefing{background:#6639ba;color:#fbefff}
.p-other{background:#484f58;color:#e6edf3}
.panel{margin-top:18px;background:#161b22;border:1px solid #30363d;border-radius:10px;padding:14px}
table{width:100%;border-collapse:collapse;font-size:13px}
th{text-align:left;color:#7d8590;font-weight:500;font-size:12px;padding:4px 8px;border-bottom:1px solid #30363d}
td{padding:5px 8px;border-bottom:1px solid #21262d}
.nato{color:#58a6ff;font-weight:600}
.pact{color:#f85149;font-weight:600}
.dim{color:#7d8590}
</style></head><body>
<header>
  <div><h1>WARNO 服务器监控</h1>
  <div class="sub" id="meta">连接中…</div></div>
  <div class="sub" id="clock"></div>
</header>
<div class="grid" id="rooms"></div>
<div class="panel" id="panel"><div class="dim">点上面任意一个房间看在线玩家</div></div>
<script>
var TOKEN = new URLSearchParams(location.search).get('token') || '';
var sel = null, detail = null, lastOk = 0;
function esc(s){ return String(s==null?'':s).replace(/[&<>"]/g,function(c){
  return {'&':'&amp;','<':'&lt;','>':'&gt;','"':'&quot;'}[c]; }); }
function badge(k,label){
  var cls = 'p-' + (['lobby','loading','deployment','command','debriefing'].indexOf(k)>=0 ? k : 'other');
  return '<span class="b ' + cls + '">' + esc(label || '未知') + '</span>';
}
function num(n){ if(n==null) return '—'; var m=Math.floor(n/60), s=n%60; return m + ':' + (s<10?'0':'') + s; }
function render(d){
  lastOk = Date.now();
  var cs = d.containers || {};
  var names = Object.keys(cs).sort(function(a,b){
    return (parseInt(a.replace(/\D/g,''),10)||0) - (parseInt(b.replace(/\D/g,''),10)||0); });
  var html = '';
  names.forEach(function(n){
    var c = cs[n];
    var st = c.online_count > 0 ? '在玩' : '空闲';
    html += '<div class="card' + (n===sel?' sel':'') + (c.log_ok?'':' dead') + '" data-n="' + esc(n) + '">'
      + '<div class="r"><span class="nm">' + esc(n) + '</span>' + badge(c.game_phase, c.game_phase_label) + '</div>'
      + '<div class="mp">' + esc(c.map || '（还没读到地图）') + '</div>'
      + '<div class="ft"><span class="cnt">' + c.online_count + ' <small>人在线</small>'
      + (c.online_source === 'log' ? ' <span class="b p-deployment" style="font-size:10px">参考值</span>' : '')
      + '</span>'
      + '<span class="sub">' + esc(st) + (c.time_left!=null ? ' · ' + num(c.time_left) : '') + '</span></div>'
      + '</div>';
  });
  document.getElementById('rooms').innerHTML = html;
  var tot = 0; names.forEach(function(n){ tot += cs[n].online_count; });
  document.getElementById('meta').innerHTML = '<span class="dot"></span>' + names.length
    + ' 个房间 · 共 ' + tot + ' 人在线 · 采集器 ' + esc(d.agent_version || '') + ' · 每秒刷新';
  // 摘要里没有玩家名单，所以详情必须单独拉一次（见 loadDetail）
  if (sel && detail && detail.container === sel) showDetail(detail);
  var els = document.querySelectorAll('.card');
  for (var i=0;i<els.length;i++) els[i].onclick = function(){ selectRoom(this.getAttribute('data-n')); };
}

// 摘要只有人数，玩家名单要单独问一次这个房间的详情
function loadDetail(n){
  fetch('/state?container=' + encodeURIComponent(n), {headers:{'X-Agent-Token':TOKEN}})
    .then(function(r){ return r.json(); })
    .then(function(d){ detail = d; showDetail(d); })
    .catch(function(){});
}
function selectRoom(n){
  sel = n;
  detail = null;
  document.getElementById('panel').innerHTML = '<div class="dim">读取中…</div>';
  loadDetail(n);
}
function showDetail(c){
  var ps = c.online_players || [];
  var h = '<div class="r" style="margin-bottom:10px"><b>' + esc(c.container) + '</b>'
        + '<span class="sub">' + esc(c.public_addr || '') + '</span></div>';
  if (!ps.length) { h += '<div class="dim">这个房间现在没有玩家在线</div>'; }
  else {
    h += '<table><tr><th>玩家</th><th>等级</th><th>SteamID</th></tr>';
    ps.sort(function(a,b){ return (b.level||0)-(a.level||0); });
    ps.forEach(function(p){
      h += '<tr><td>' + esc(p.name || p.id) + '</td><td>' + (p.level==null?'—':p.level)
         + '</td><td class="dim" style="font-size:12px">' + esc(p.steam64 || '—') + '</td></tr>';
    });
    h += '</table>';
  }
  document.getElementById('panel').innerHTML = h;
}
function tick(){
  document.getElementById('clock').textContent = new Date().toLocaleTimeString('zh-CN');
  fetch('/state', {headers:{'X-Agent-Token':TOKEN}})
    .then(function(r){ return r.json(); })
    .then(render)
    .catch(function(){
      document.getElementById('meta').innerHTML = '<span class="dot bad"></span>连不上采集器（' + (TOKEN?'':'没带令牌') + '）';
    });
  if (sel) loadDetail(sel);   // 选中的房间，详情也每秒刷新
}
tick();
setInterval(tick, 1000);
</script></body></html>
"""

# 回扫历史会把当天所有来过的人都读进来（单房间上千条）。代理是要长期常驻的，
# 所以离线玩家必须有上限，否则跑几天后内存和回包体积都会失控。
# 直读日志文件只能轮询（普通文件没法 select 阻塞等待）。
# 轮询太快费 CPU，太慢又感知不到"有人进服"，所以做成自适应的：
# 刚读到过新行就快轮询，一直没动静就逐步放慢。
POLL_MIN = 0.20                # 有动静时
POLL_SLOW = 0.35               # 安静 5 秒后
POLL_MAX = 0.60                # 安静 30 秒后
CONTAINER_CHECK_INTERVAL = 120 # 多久检查一次容器还在不在
PLAYER_TTL = 3 * 3600          # 离线超过 3 小时就清掉
MAX_OFFLINE_PLAYERS = 200      # 每个房间最多保留这么多离线玩家
PRUNE_EVERY = 3000             # 每解析这么多行清理一次
# BUG-036：玩家进房会先发一行空 PlayerDeckContent，几百毫秒后才是真卡组码；
# 管理员 RCON 推送后游戏服也不一定回显。刚写入有效卡组后的这段窗口内，
# 收到空包一律不覆盖，避免网页端偶发读到「玩家没配置卡组」。
DECK_EMPTY_GRACE_S = 10.0
# setpvar <pid> PlayerDeckContent <code...>（client_req / rcon_cmd 共用）
DECK_SETPVAR_RE = re.compile(r'^setpvar\s+(\d+)\s+PlayerDeckContent\s+(\S.*)$', re.I)


def sync_deck_state(p, val, at):
    """把一份卡组码同步进玩家状态（deck / division / coalition / deck_at）。

    client_var（服务器权威回显）、client_req（玩家上报）与 rcon_cmd（管理员推送）共用，
    这样即使游戏服没有回显 `variable ... set to`，网页也能立刻读到最新卡组。
    只更新内存状态，不触发任何 RCON 下发；保安复扫由调用方在 client_var /
    client_req 分支各自触发（rcon_cmd 是回推本体，绝不能再次触发）。
    """
    p["deck_len"] = len(val or "")
    p["deck"] = val or ""
    p["deck_at"] = at
    try:
        d = parse_deck(val) if val else None
        p["division"] = d['division'] if d else None
        # Mod 师号即便与原版可玩师碰撞也不猜阵营；
        # 若有官方师归属且不早于显式 PlayerAlliance，则按师属对齐阵营。
        m = DIV_META.get(d['division']) if (d and not d['modded']) else None
        if m is not None:
            if at >= (p.get("alliance_at") or 0):
                p["coalition"] = m['coal']
        elif not (p.get("alliance_at") or 0):
            p["coalition"] = None
    except Exception:
        # 坏码不拖垮解析
        p["division"] = None
        if not (p.get("alliance_at") or 0):
            p["coalition"] = None


class State:
    """全部解析结果都在这里，线程安全。"""

    def __init__(self, container):
        self.lock = threading.RLock()
        self.container = container
        self.started_at = time.time()
        self.historical = False
        self.suppress_events = False   # 回扫历史时只重建状态，不产生事件
        self.last_line_at = None       # 断流重连时用 --since 续读，避免漏行
        self.line_count = 0
        self.event_seq = 0
        self.raw_lines = deque(maxlen=MAX_RAW_LINES)
        self.events = deque(maxlen=MAX_EVENTS)
        self.players = OrderedDict()
        self.server = {
            "map": None, "game_state": None,
            "game_phase": None, "game_phase_label": None, "game_phase_source": None,
            "time_left": None,
            "time_left_unlimited": None,
            "players_count": 0, "session_id": None, "public_addr": None,
            "version": None, "settings": {}, "rotation": [], "password_set": False,
            # 跨通道密码同步：房间当前明文密码（仅作状态字段上报，绝不进事件/审计日志）
            "password_plain": "",
            # BUG-042：rotation 以服务器落盘的 maps.ini 为准（日志只在开服回放，
            # 采集器晚启动时看不到那几行，之前就只能一直是 0）。
            "rotation_source": "log", "rotation_at": None,
            "maps_ini_ok": False, "maps_ini_error": "", "maps_ini_at": None,
            "maps_file": "",
            "container_present": True,
            "container_running": True,
            "boot_count": 0, "last_event_at": None,
        }
        self.bans = deque(maxlen=200)      # 封禁审计
        self.rcon_log = deque(maxlen=300)  # RCON 审计
        self.rejected = OrderedDict()      # key -> 最近一次被拒绝的设置（同 key 只留最新）
        self.log_ok = False                # 这个房间的日志到底读到没有
        self.backfill_info = {}            # /debug 用：回扫命令、返回码、行数
        self.rcon_online = None            # RCON 给的权威在线名单；None = 还没成功过
        self.ini_settings = {}             # variables.ini 里的落盘值（日志还没回放出来时的兜底）
        self.rcon_at = None                # 上次 RCON 成功的时刻
        self.guard = {"enabled": False, "banned": []}  # 每房卡组保安配置；启动时从 deck_guard.json 覆盖
        self.rcon_link = None              # 常驻 RCON 连接（rcon_poller 存入），保安回推复用
        self.last_pushed = {}              # pid -> 上次回推的卡组码；防"回推→服务器回声→再回推"死循环
        self.guard_stats = {"push": 0, "degrade": 0, "skip_strat": 0}  # 保安动作计数
        self.dirty = False               # T5：封禁文件被采集器写过=待重启落盘
        self.empty_since = None          # T5：空房计时起点
        self.roster_mismatches = 0       # T6：日志名单与 RCON 对账差异次数
        self.roster_seeded = False       # 首 poll 是否已用 RCON 快照播种日志名单

    # ---------- 事件 ----------
    def emit(self, kind, text, **extra):
        if self.suppress_events:
            return None
        with self.lock:
            self.event_seq += 1
            ev = {"seq": self.event_seq, "kind": kind, "text": text,
                  "container": self.container, "at": round(time.time(), 3),
                  "historical": self.historical}
            ev.update(extra)
            self.events.append(ev)
            self.server["last_event_at"] = ev["at"]
            return ev

    def player(self, pid):
        pid = str(pid)
        p = self.players.get(pid)
        if p is None:
            p = {"id": pid, "name": None, "original_name": None, "level": None, "elo": None, "rank": None,
                 "steam64": None, "deck_len": None,
                 "ready": False, "online": False, "ip": None,
                 "joined_at": None, "left_at": None, "last_seen": None,
                 "identified": False,
                 # T4：师属/阵营默认键。coalition 0=NATO 1=PACT None=未知（Mod/未知师不猜）；
                 # deck_at / alliance_at 记录最近一次卡组与显式换边时间戳，供融合比较。
                 "division": None, "coalition": None, "deck": "", "deck_at": 0, "alliance_at": 0}
            self.players[pid] = p
        return p

    # ---------- 比赛阶段 ----------
    def set_phase(self, code, engine_name=None, source="GameState"):
        """记录比赛阶段。数字来自 GameState，名字优先用引擎自己打的那行
        "Entering in xxx phase state"（那是权威来源），其次才用内置对照表。"""
        with self.lock:
            info = GAME_PHASE.get(code)
            s = self.server
            label = (info[1] if info else None) or engine_name or ("状态 %s" % code)
            changed = s["game_phase_label"] != label
            s["game_state"] = code
            s["game_phase"] = (info[0] if info else None) or                               ((engine_name or "").lower() or None)
            s["game_phase_label"] = label
            s["game_phase_source"] = source
            if changed:
                self.emit("phase", "比赛阶段 → %s" % label, game_state=code,
                          phase=s["game_phase"])

    # ---------- 被拒绝的设置 ----------
    def reject(self, key, value, reason):
        """服务器拒了某个设置。同一个 key 只保留最新一条，避免刷屏。"""
        with self.lock:
            self.rejected[key] = {"key": key, "value": value, "reason": reason,
                                  "at": round(time.time(), 3)}

    def accept(self, key, value):
        """同一个 key 后来又被服务器接受了（真实日志里 LoadingTimeMax 就会先拒后收），
        说明那条"拒绝"只是启动阶段的钳制，不是配置错误，撤销告警。"""
        with self.lock:
            rec = self.rejected.get(key)
            if rec is not None and str(rec.get("value")) == str(value):
                self.rejected.pop(key, None)

    def drop_online(self, reason=""):
        """清空日志跟踪的在线状态。**只在服务器真的重启时用**
        （Initializing Server Properties）—— 那一刻之前的连接确实全没了。

        不要用在 UniqueSessionId 变化上：实测它每开一局都会变，而玩家连着不动。
        在线名单现在以 RCON 为准，这个日志跟踪只是 RCON 不可用时的兜底。"""
        with self.lock:
            n = 0
            for p in self.players.values():
                if p["online"]:
                    p["online"] = False
                    if not self.suppress_events:
                        p["left_at"] = time.time()
                    n += 1
            return n

    # ---------- 清理 ----------
    def prune(self, now=None):
        """丢掉过期的离线玩家，保留在线的人和最近的离线记录。"""
        now = now or time.time()
        with self.lock:
            offline = [(pid, p) for pid, p in self.players.items() if not p["online"]]
            if not offline:
                return 0
            offline.sort(key=lambda kv: (kv[1].get("last_seen")
                                         or kv[1].get("left_at") or 0), reverse=True)
            drop = []
            for i, (pid, p) in enumerate(offline):
                seen = p.get("last_seen") or p.get("left_at") or 0
                if i >= MAX_OFFLINE_PLAYERS or (seen and now - seen > PLAYER_TTL):
                    drop.append(pid)
            for pid in drop:
                self.players.pop(pid, None)
            return len(drop)

    # ---------- 在线名单 ----------
    def online_view(self):
        """谁在线。
        - ROSTER_SOURCE=hybrid（默认）：0.2s 日志实时跟踪 + 启动首 poll 由 RCON 播种 + 每 60s RCON 对账自愈；
        - ROSTER_SOURCE=log：纯日志事件实时跟踪；
        - ROSTER_SOURCE=rcon：仅以 RCON 快照为准。
        返回浅拷贝列表且确保每条记录 online=True，不污染内部日志状态。
        """
        with self.lock:
            if ROSTER_SOURCE == "log":
                return [dict(p, online=True) for p in self.players.values() if p["online"]], "log"
            if ROSTER_SOURCE == "hybrid":
                src = "hybrid" if self.rcon_online is not None else "log"
                return [dict(p, online=True) for p in self.players.values() if p["online"]], src
            if self.rcon_online is not None:
                out = []
                for pid, nm in self.rcon_online:
                    p = self.player(pid)
                    if nm:
                        if not p["original_name"]:
                            p["original_name"] = nm
                        if not p["name"]:
                            p["name"] = nm          # 日志还没读到名字时先用 RCON 的
                    out.append(dict(p, online=True))
                return out, "rcon"
            return [dict(p, online=True) for p in self.players.values() if p["online"]], "log"

    # ---------- 快照 ----------
    def summary(self):
        """轻量摘要：标签页列表轮询用这一份，体积只有几 KB。"""
        with self.lock:
            s = self.server
            on, _src = self.online_view()
            return {
                "container": self.container,
                "agent_version": VERSION,
                "build": BUILD,
                "uptime_s": int(time.time() - self.started_at),
                "lines_parsed": self.line_count,
                "log_ok": self.log_ok,
                "map": s["map"],
                "game_state": s["game_state"],
                "game_phase": s["game_phase"],
                "game_phase_label": s["game_phase_label"],
                "time_left": s["time_left"],
                "time_left_unlimited": s["time_left_unlimited"],
                "players_count": s["players_count"],
                "online_count": len(on),
                "online_human_count": len([p for p in on if p["identified"]]),
                "online_source": _src,
                "container_running": s.get("container_running", True),
                "server_name": s["settings"].get("ServerName"),
                "settings_count": len(s["settings"]),
                "rotation_count": len(s["rotation"]),
                "public_addr": s["public_addr"],
                "session_id": s["session_id"],
                "password_set": s["password_set"],
                "password_plain": s.get("password_plain", ""),
                "container_present": s["container_present"],
                "last_event_at": s["last_event_at"],
                "warning_count": len(self.rejected),
            }

    def snapshot(self, full=False):
        """单房间详情。默认只带在线玩家：回扫出来的历史玩家可能有上千条，
        每次轮询都全量回传，本地 App 要白白解析好几 MB。要全量就加 ?full=1。"""
        with self.lock:
            on, src = self.online_view()
            humans = [p for p in on if p["identified"]]
            out = {
                "agent_version": VERSION,
                "build": BUILD,
                "container": self.container,
                "uptime_s": int(time.time() - self.started_at),
                "lines_parsed": self.line_count,
                "log_ok": self.log_ok,
                "server": dict(self.server),
                "online_players": on,
                "online_count": len(on),
                "online_source": src,          # rcon = 权威；log = 参考（会漂）
                "container_running": self.server.get("container_running", True),
                "roster_mismatches": self.roster_mismatches,   # T6
                "rcon_at": self.rcon_at,
                "online_human_count": len(humans),
                "players_known": len(self.players),
                "bans": list(self.bans),
                "warnings": list(self.rejected.values()),
            }
            if full:
                out["players"] = list(self.players.values())
            return out


def _normalize_password_plain(value, strip_brackets=False):
    """规整明文密码：去首尾空白，空值/空引号/RCON 外层 [] 都还原为空或纯文本。"""
    s = "" if value is None else str(value).strip()
    if s in ('""', "''"):
        return ""
    if strip_brackets and len(s) >= 2 and s.startswith("[") and s.endswith("]"):
        s = s[1:-1].strip()
        if s in ('""', "''"):
            return ""
    return s


def parse_line(st, line, ts=None):
    """解析一行日志，返回事件类型（或 None）。
    ts 是 docker 给的纳秒级时间戳（ISO 字符串）；直读日志文件时能拿到，
    回退到 docker logs 时拿不到，就只能用代理自己的墙钟时间。"""
    line = line.rstrip("\r\n")
    if not line.strip():
        return None
    at = iso_to_epoch(ts) or round(time.time(), 3)
    guard_push_job = None
    with st.lock:
        st.line_count += 1
        st.raw_lines.append({"at": at, "line": line,
                             "backfill": st.suppress_events})
        if st.line_count % PRUNE_EVERY == 0:
            st.prune()

        matched_kind = None
        for kind, rx in RULES:
            m = rx.search(line)
            if not m:
                continue
            g = m.groupdict()

            # ---- 玩家加入 ----
            if kind == "player_join":
                p = st.player(g["id"])
                if g.get("ip"):
                    p["ip"] = g["ip"]
                if not p["online"]:
                    p["online"] = True
                    if not st.suppress_events:      # 回扫时是历史重放，墙钟时间无意义
                        p["joined_at"] = time.time()
                    st.emit("join", "玩家 %s 加入" % (p["name"] or g["id"]), player_id=g["id"])
                matched_kind = kind
                break

            # ---- 玩家资料 ----
            if kind == "player_prop":
                pid, key, val = g["id"], g["key"], g["val"]
                p = st.player(pid)
                if key == "PlayerName":
                    if val and not p["original_name"]:
                        p["original_name"] = val
                    p["name"] = val
                elif key == "PlayerLevel":
                    p["level"] = _int(val)
                elif key == "PlayerElo":
                    p["elo"] = _int(val)
                elif key == "PlayerRank":
                    p["rank"] = _int(val)
                elif key == "PlayerAvatar":
                    m2 = re.search(r'SteamGamerPicture/(\d{17})', val or "")
                    if m2:
                        p["steam64"] = m2.group(1)
                p["identified"] = True
                p["last_seen"] = time.time()
                matched_kind = kind
                break

            # ---- 服务器确认的玩家变量（权威状态）----
            if kind == "client_var":
                pid, key, val = g["id"], g["key"], g["val"]
                p = st.player(pid)
                p["last_seen"] = time.time()
                if key == "PlayerName":
                    if val and not p["original_name"]:
                        p["original_name"] = val
                    if p["name"] and p["name"] != val:
                        st.emit("rename", "玩家 %s 改名为 %s" % (p["name"], val), player_id=pid)
                    p["name"] = val
                elif key == "PlayerReady":
                    p["ready"] = (val == "1")
                elif key == "PlayerAlliance":
                    if val in ("0", "1"):
                        coal_val = int(val)
                        if at >= (p.get("deck_at") or 0):
                            p["coalition"] = coal_val
                        p["alliance_at"] = max(at, p.get("alliance_at") or 0)
                elif key == "PlayerDeckContent":
                    # BUG-036：刚写入有效卡组后的短窗口内，空包一律不覆盖（进房初始化瞬态）
                    if not val and p.get("deck") and (at - (p.get("deck_at") or 0)) <= DECK_EMPTY_GRACE_S:
                        matched_kind = kind
                        break
                    sync_deck_state(p, val, at)
                    act, nc = maybe_guard(st, pid, val, DIV_META, UNIT_NAMES)
                    if act == 'push' and st.rcon_link is not None:
                        guard_push_job = (st.rcon_link, pid, val, nc, list(st.guard['banned']))
                    elif act in ('degrade_complex', 'degrade_emptied', 'skip_strat', 'skip_invalid'):
                        audit('guard_' + act, {'room': st.container, 'player': pid, 'division': p.get('division')})
                matched_kind = kind
                break

            # ---- 玩家/管理员主动上报或推送卡组（BUG-036：不依赖服务器回显） ----
            if kind in ("client_req", "rcon_cmd"):
                cmd = g.get("cmd") or ""
                m_deck = DECK_SETPVAR_RE.match(cmd.strip())
                if m_deck:
                    d_pid, d_code = m_deck.group(1), m_deck.group(2).strip()
                    if d_code:
                        p = st.player(d_pid)
                        p["last_seen"] = time.time()
                        sync_deck_state(p, d_code, at)
                        # BUG-041：实机游戏服有时只打 client_req、不回显 client_var，
                        # 保安必须在这里也判定一次，否则禁卡会漏拦。
                        # rcon_cmd 绝不能调用 maybe_guard：它本身就是回推产生的
                        # `RCon request command : setpvar ...`，再判定会形成回声循环。
                        if kind == "client_req":
                            act, nc = maybe_guard(st, d_pid, d_code, DIV_META, UNIT_NAMES)
                            if act == 'push' and st.rcon_link is not None:
                                guard_push_job = (st.rcon_link, d_pid, d_code, nc,
                                                  list(st.guard['banned']))
                            elif act in ('degrade_complex', 'degrade_emptied',
                                         'skip_strat', 'skip_invalid'):
                                audit('guard_' + act, {'room': st.container, 'player': d_pid,
                                                       'division': p.get('division')})
                if kind == "rcon_cmd":
                    st.rcon_log.append({"at": time.time(), "cmd": cmd})
                    st.emit("rcon", "RCON 指令：%s" % cmd, cmd=cmd)
                matched_kind = kind
                break

            # ---- 玩家离开 ----
            if kind == "player_leave":
                pid, reason = g["id"], g["reason"]
                p = st.player(pid)
                p["ip"] = g["ip"]
                if p["online"]:
                    p["online"] = False
                    if not st.suppress_events:
                        p["left_at"] = time.time()
                # 清空瞬态对局状态，防止重连携带旧阵营/旧卡组/旧就绪状态
                p["ready"] = False
                p["alliance_at"] = 0
                p["deck_at"] = 0
                p["coalition"] = None
                p["division"] = None
                p["deck"] = ""
                p["deck_len"] = None
                st.emit("leave", "玩家 %s 离开（%s）" % (p["name"] or pid,
                                                       REASON_TEXT.get(reason, "原因码 " + reason)),
                        player_id=pid, reason=reason)
                matched_kind = kind
                break

            # ---- 封禁 / 解封 ----
            if kind == "banned":
                pid, hours = g["id"], g["hours"]
                p = st.player(pid)
                rec = {"at": time.time(), "player_id": pid, "name": p["name"], "hours": hours,
                       "action": "ban"}
                st.bans.append(rec)
                st.emit("ban", "玩家 %s 被封禁 %s 小时" % (p["name"] or pid, hours),
                        player_id=pid, hours=hours)
                matched_kind = kind
                break
            if kind == "unbanned":
                pid = g["id"]
                p = st.player(pid)
                st.bans.append({"at": time.time(), "player_id": pid, "name": p["name"],
                                "hours": None, "action": "unban"})
                st.emit("unban", "玩家 %s 已被解封" % (p["name"] or pid), player_id=pid)
                matched_kind = kind
                break

            # ---- 服务器变量 ----
            if kind == "server_var":
                key, val = g["key"], g["val"]
                if key in PLAYER_KEYS:
                    matched_kind = None
                    break
                s = st.server
                if key == "Map" and val != s["map"]:
                    s["map"] = val
                    st.emit("map", "切换地图 → %s" % val, map=val)
                elif key == "GameState":
                    nv = _int(val)
                    if nv is not None:
                        st.set_phase(nv)
                elif key == "TimeLeft":
                    n = _int(val)
                    if n is None:
                        pass
                    elif n == 4294967295:
                        s["time_left"] = None
                        s["time_left_unlimited"] = True
                    else:
                        s["time_left"] = n
                        s["time_left_unlimited"] = False
                elif key == "NbPlayersAndIA":
                    s["players_count"] = _int(val)
                elif key == "UniqueSessionId":
                    s["session_id"] = val
                    st.emit("boot", "服务器会话开始 (%s)" % val)
                elif key == "Version":
                    if val and val.strip() not in ("0", ""):
                        s["version"] = val.strip()
                else:
                    ini_val = st.ini_settings.get(key)
                    if (isinstance(ini_val, str) and val and ("[" in val or "]" in val)
                            and ini_val != val
                            and val.replace("[", "").replace("]", "") == ini_val):
                        val = ini_val
                    if key == "Password":
                        plain = _normalize_password_plain(val, strip_brackets=True)
                        s["settings"]["Password"] = "已设置" if plain else ""
                        s["password_set"] = bool(plain)
                        s["password_plain"] = plain
                        matched_kind = kind
                        break
                    st.accept(key, val)
                    old = s["settings"].get(key)
                    s["settings"][key] = val
                    if old is not None and old != val:
                        st.emit("setting", "设置 %s: %s → %s" % (key, old, val), key=key, value=val)
                matched_kind = kind
                break

            # ---- 被服务器拒绝的设置 ----
            if kind == "server_var_rejected":
                key, val, reason = g["key"], g["val"], g["reason"]
                if key in PLAYER_KEYS:
                    matched_kind = None
                    break
                fresh = key not in st.rejected
                st.reject(key, val, reason)
                if fresh:
                    st.emit("warning", "设置 %s = %s 被拒绝（%s）" % (key, val, reason))
                matched_kind = kind
                break

            # ---- 地图轮换表 ----
            if kind == "map_added":
                if g["code"] not in st.server["rotation"]:
                    st.server["rotation"].append(g["code"])
                matched_kind = kind
                break

            if kind == "map_reading":
                # BUG-042：日志说"从某个文件读地图表"，那就直接读 maps.ini。
                # 文件读不到（刚启动还没落盘/路径不对）才退回清空，让后面的
                # Adding map 行重建，避免把已知轮换表误清空。
                if not load_maps_ini(st):
                    st.server["rotation"] = []
                st.emit("rotation", "读取服务器地图轮换表")
                matched_kind = kind
                break

            if kind == "server_boot":
                st.server["boot_count"] += 1
                st.drop_online()          # 重启 = 之前的连接全没了
                # BUG-037：重启后游戏服一律按 variables.ini 重新初始化，
                # 这里把重启前 RCON setsvar 改过的残留值彻底清掉并立刻重读 ini。
                st.server["settings"] = {}
                st.server["password_set"] = False
                st.server["password_plain"] = ""
                load_settings_ini(st, only_missing=False)
                load_maps_ini(st, only_missing=False)   # BUG-042：开服即对齐 maps.ini
                st.emit("boot", "服务器正在启动")
                matched_kind = kind
                break

            # ---- 引擎自己打的阶段名（比数字对照表更权威）----
            if kind == "phase_line":
                name = g["name"].lower()
                cur = st.server["game_state"]
                if cur is None or cur not in GAME_PHASE:
                    cur = ENGINE_PHASE_ALIAS.get(name, cur)
                if cur is not None:
                    st.set_phase(cur, engine_name=name, source="phase-line")
                matched_kind = kind
                break

            # ---- RCON 审计 ----
            if kind == "public_addr":
                st.server["public_addr"] = "%s:%s" % (g["ip"], g["port"])
                matched_kind = kind
                break

            if kind in ("rcon_auth", "rcon_new", "new_client", "player_neterr",
                        "pending_reject", "steam64", "server_matchmaking"):
                matched_kind = kind
                break

            matched_kind = kind
            break

    # RCON 写网络 I/O 放在 st.lock 之外，避免阻塞其他线程读快照或死锁
    if guard_push_job is not None:
        rlink, pid, orig_val, nc, banned_snap = guard_push_job
        resp = rlink.command('setpvar %s PlayerDeckContent %s' % (pid, nc))
        with st.lock:
            st.last_pushed[pid] = nc
        audit('guard_push', {'room': st.container, 'player': pid,
                             'removed': guard_filter(orig_val, {b['id'] for b in banned_snap},
                                                     banned_names=UNIT_NAMES)['removed'],
                             'resp': resp})
    return matched_kind


def _int(v):
    try:
        return int(v)
    except (TypeError, ValueError):
        return None


# ============================================================
#  日志来源
# ============================================================

def _shift_iso(iso, seconds):
    """把 ISO 时间戳平移若干秒（--since 前后留点余量，避免边界丢行）。"""
    try:
        s = iso.strip().replace("Z", "+00:00")
        if "." in s:
            head, rest = s.split(".", 1)
            tz = "+" + rest.split("+", 1)[1] if "+" in rest else ""
            s = head + tz
        dt = datetime.fromisoformat(s)
        dt = dt.replace(tzinfo=dt.tzinfo or timezone.utc)
        return (dt + timedelta(seconds=seconds)).isoformat()
    except Exception:
        return iso


def mark_container_down(st):
    """容器没在跑：清掉 RCON 缓存的在线名单，把所有人置离线、人数清零。

    不清的话房间崩了以后界面会一直显示"2 人在线"——那是死亡瞬间的残影，
    管理员看到的是一间根本不存在的房间还活着。
    """
    with st.lock:
        st.server["container_present"] = False
        st.server["container_running"] = False
        st.server["players_count"] = 0
        st.rcon_online = None
        for p in st.players.values():
            p["online"] = False


def refresh_container_state(container, st):
    """定期问 docker 一次容器还在不在跑（自节流，默认 120 秒一次）。

    以前只在"日志安静"时才检查，容器反复崩溃重启会不停产生日志，那条路
    永远走不到 —— 3 号房 crash 循环 8 小时，界面还显示在线。
    """
    now = time.time()
    if now - getattr(st, "last_container_check", 0) < CONTAINER_CHECK_INTERVAL:
        return
    st.last_container_check = now
    info = container_info(container)
    if not info:
        return
    running = bool(info.get("running", True))
    with st.lock:
        st.server["container_running"] = running
        if running:
            st.server["container_present"] = True
    if not running:
        mark_container_down(st)
    else:
        load_settings_ini(st)          # 别人手改了 variables.ini 也能跟上（日志值优先）
        load_maps_ini(st)              # BUG-042：maps.ini 被手改也能跟上



def container_info(container):
    """一次 docker inspect 拿齐：日志文件路径 / 启动时刻 / 是否在运行。
    StartedAt 用来定位"服务器启动块"（设置和地图轮换表只在这时写一次）。"""
    try:
        out = subprocess.run(
            ["docker", "inspect", "--format",
             "{{.LogPath}}|{{.State.StartedAt}}|{{.State.Running}}", container],
            capture_output=True, text=True, timeout=20)
        parts = (out.stdout or "").strip().split("|")
        if len(parts) >= 3:
            return {"log_path": parts[0], "started_at": parts[1],
                    "running": parts[2].strip().lower() == "true"}
    except Exception:
        pass
    return {}


# ============================================================
#  日志读取：直接读 docker 的 json 日志文件
#
#  为什么不直接跑 docker logs -f（实测数据，10 个房间）：
#    1. 每个房间要起一个 docker 子进程，10 个加起来吃掉 350 MB 内存；
#       直接读文件只要 12 MB。这是合租服务器上最要命的一条。
#    2. 有个房间的日志长到 3 GB，用 --since 得从头扫，直接超时读不到数据；
#       直接读文件可以二分定位，毫秒级。
#    3. 日志正文本身没有时间，而 json 文件里 docker 帮我们存了纳秒级时间戳。
#  读不到文件时（非 docker 部署、日志驱动不同）自动退回 docker logs。
# ============================================================

def decode_log_line(raw):
    """把 docker json 日志的一行拆成 (正文, 时间)。不是 json 就原样当正文。"""
    try:
        obj = json.loads(raw)
        if isinstance(obj, dict) and obj.get("log") is not None:
            return obj["log"].rstrip("\n"), obj.get("time")
    except Exception:
        pass
    return raw.decode("utf-8", "replace").rstrip("\n"), None


def iso_to_epoch(iso):
    if not iso:
        return None
    try:
        return datetime.fromisoformat(iso.replace("Z", "+00:00")).timestamp()
    except Exception:
        return None


def seek_to_time(f, size, iso):
    """二分查找第一条时间 >= iso 的记录。3 GB 的文件也不用从头读完。"""
    def probe(pos):
        f.seek(pos)
        f.readline()                    # 对齐到下一行开头
        raw = f.readline()
        if not raw:
            return None
        try:
            return json.loads(raw).get("time")
        except Exception:
            return None

    lo, hi = 0, size
    while hi - lo > 64 * 1024:
        mid = (lo + hi) // 2
        t = probe(mid)
        if not isinstance(t, str) or t < iso:
            lo = mid
        else:
            hi = mid
    f.seek(lo)
    f.readline()
    return lo


def read_log_file(path, since_iso=None, tail_lines=None):
    """从 json 日志文件读出 [(时间, 正文), ...]。"""
    out = []
    size = os.path.getsize(path)
    with open(path, "rb") as f:
        if since_iso:
            seek_to_time(f, size, since_iso)
            raws = f.read().split(b"\n")
        elif tail_lines:
            block, data, pos = 1 << 20, b"", size
            while pos > 0 and data.count(b"\n") <= tail_lines:
                step = min(block, pos)
                pos -= step
                f.seek(pos)
                data = f.read(step) + data
            raws = data.split(b"\n")[-(tail_lines + 1):]
        else:
            raws = f.read().split(b"\n")
    for raw in raws:
        if not raw.strip():
            continue
        txt, ts = decode_log_line(raw)
        if txt is None:
            continue
        if since_iso and ts and ts < since_iso:
            continue
        out.append((ts, txt))
    return out


class LogTail:
    """跟随一个 docker json 日志文件（不起任何子进程）。"""

    def __init__(self, path):
        self.path = path
        self.fh = None
        self.ino = None
        self.pos = -1
        self.buf = b""

    def open_at_end(self):
        self.close()
        self.fh = open(self.path, "rb")
        st = os.fstat(self.fh.fileno())
        self.ino = st.st_ino
        self.fh.seek(st.st_size)
        self.pos = st.st_size
        self.buf = b""

    def rotated(self):
        """文件被轮转 / 容器被重建了吗。"""
        try:
            return os.stat(self.path).st_ino != self.ino
        except OSError:
            return True

    def close(self):
        if self.fh:
            try:
                self.fh.close()
            except Exception:
                pass
            self.fh = None

    def read_available(self):
        """取走当前能读到的完整行，返回 [(时间, 正文), ...]。"""
        out = []
        if self.fh is None:
            return out
        try:
            size = os.fstat(self.fh.fileno()).st_size
        except OSError:
            return out
        # 文件没变长就一次 readline 都不用做
        if size == self.pos and not self.buf:
            return out
        self.pos = size
        while True:
            raw = self.fh.readline()
            if not raw:
                break
            if not raw.endswith(b"\n"):
                self.fh.seek(-len(raw), os.SEEK_CUR)   # 半行，等写完再读
                break
            txt, ts = decode_log_line(raw)
            if txt is not None:
                out.append((ts, txt))
        return out


def _run(cmd, timeout=300):
    """跑一条 docker 命令并把 stdout/stderr 一起收回来。"""
    return subprocess.run(cmd, capture_output=True, text=True, encoding="utf-8",
                          errors="replace", timeout=timeout)


BIG_LOG_BYTES = 200 * 1024 * 1024   # docker logs 回退路径下，超过这个大小就跳过 --since


def backfill(container, tail, st):
    """回扫历史重建状态：服务器启动块（设置 / 地图轮换表 / 玩家资料）只写一次，
    必须回扫才拿得到。默认直接读日志文件，读不到才退回 docker logs。"""
    info = container_info(container)
    path = info.get("log_path")
    started = info.get("started_at")
    since = _shift_iso(started, -5) if started else None
    rows, how, err, fallback = [], "", "", False
    parsed = 0

    if path and os.path.exists(path):
        try:
            rows = read_log_file(path, since_iso=since, tail_lines=None if since else tail)
            how = "自容器启动（直接读文件）" if since else "最近 %d 行（直接读文件）" % tail
        except Exception as e:
            err = str(e)
            print("[agent] 直读日志失败 %s: %s" % (container, e), flush=True)

    if not rows:
        cmd = ["docker", "logs"]
        size = os.path.getsize(path) if path and os.path.exists(path) else 0
        use_since = bool(started) and size < BIG_LOG_BYTES
        if use_since:
            cmd += ["--since", since]
            how = "自容器启动（docker logs 回退）"
        else:
            cmd += ["--tail", str(tail)]
            how = "最近 %d 行（docker logs 回退）" % tail
        cmd.append(container)
        try:
            out = _run(cmd)
            if not (out.stdout or "").strip() and use_since:
                cmd = ["docker", "logs", "--tail", str(tail), container]
                out = _run(cmd)
                how = "最近 %d 行（docker logs 回退）" % tail
            fallback = True
            rows = [(None, ln) for ln in (out.stdout or "").splitlines()]
            err = (out.stderr or "")[-400:]
        except Exception as e:
            err = str(e)
            print("[agent] 回扫 %s 失败: %s" % (container, e), flush=True)

    st.suppress_events = True
    try:
        for ts, txt in rows:
            if parse_line(st, txt, ts=ts):
                parsed += 1
    finally:
        st.suppress_events = False

    st.prune()
    st.log_ok = st.line_count > 0
    st.backfill_info = {
        "how": how, "from_file": not fallback, "fallback": fallback,
        "log_path": path, "started_at": started,
        "rows": len(rows), "parsed": parsed, "error": err,
        "at": round(time.time(), 3),
    }
    if not st.log_ok:
        print("[agent] ✗ %s 没读到任何日志：%s" % (container, err or "空"), flush=True)
    print("[agent] 回扫 %s（%s）：%d 行 → %d 名玩家 / %d 项设置 / %d 张轮换图"
          % (container, how, len(rows), len(st.players),
             len(st.server["settings"]), len(st.server["rotation"])), flush=True)


def docker_log_stream(container, tail=None, since=None):
    """用 docker 命令读日志流（不依赖 docker Python SDK）。"""
    cmd = ["docker", "logs", "-f"]
    if since:
        cmd += ["--since", since]
    else:
        cmd += ["--tail", str(tail if tail is not None else 0)]
    cmd.append(container)
    kwargs = dict(stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
                  text=True, encoding="utf-8", errors="replace", bufsize=1)
    if sys.platform != "win32":
        kwargs["start_new_session"] = True
    return subprocess.Popen(cmd, **kwargs)


# ============================================================
#  RCON 只读查询 —— 问服务器"现在到底谁在线"
#
#  为什么必须有它：光靠日志里的"加入/离开"事件数人数一定会漂。
#  实测 server4：日志自己报 20 人，RCON 报 20 人，按事件数出来只有 5 人。
#  原因是每次开新局 UniqueSessionId 都会变，而玩家其实连着不动、
#  不会再发一次"加入"，于是被误判成离线。
#
#  display_all_clients 是**只读**命令，不改变服务器任何状态。
#  采集器就跑在服务器上，问 127.0.0.1 是零延迟，不需要经过公网。
# ============================================================

RCON_AUTH, RCON_AUTH_RESP, RCON_EXEC, RCON_RESP = 3, 2, 2, 0
RCON_POLL_BUSY = 60.0           # T6：dis 降频——名单以日志为准，RCON 只做低频对账
RCON_POLL_IDLE = 60.0           # T6：空房 likewise 60s（原 0.5/2s 是 dis 刷屏元凶）


def roster_source_from_env(env):
    """名单来源：
    - "hybrid"（默认）：日志 0.2s 实时进出 + RCON 启动播种 + 每 60s 对账自愈纠偏；
    - "log"：纯日志事件实时跟踪；
    - "rcon"：仅以 60s 一次的 RCON 点名快照为准。

    由环境变量 WARNO_ROSTER_SOURCE 设定，不认识的值一律回到 hybrid。"""
    value = (env.get("WARNO_ROSTER_SOURCE") or "").strip().lower()
    return value if value in ("hybrid", "rcon", "log") else "hybrid"


ROSTER_SOURCE = roster_source_from_env(os.environ)


_RCON_PORT_KEYS = frozenset(("rcon_port", "rcon-port", "rconport"))
_RCON_PASS_KEYS = frozenset(("rcon_password", "rcon-password", "rconpassword", "rcon_pass", "rcon-pass"))
_RCON_ENV_PORT_KEYS = frozenset(("RCON_PORT", "WARNO_RCON_PORT"))
_RCON_ENV_PASS_KEYS = frozenset(("RCON_PASSWORD", "WARNO_RCON_PASSWORD", "RCON_PASS", "WARNO_RCON_PASS"))
_RCON_ENV_ARG_KEYS = frozenset(("GAME_PARAMS", "SERVER_ARGS", "EXTRA_ARGS", "WARNO_ARGS", "START_ARGS", "CMD_ARGS"))


def _split_shell_tokens(text):
    try:
        return shlex.split(text, posix=True)
    except Exception:
        return text.split()


def _extract_rcon_from_tokens(tokens):
    """从参数列表提取 (port, password)。

    兼容单/双横线、空格分隔与等号分隔、以及嵌套在 sh -c "..." 中的完整命令行：
      -rcon_port 27015 / --rcon_port=27015 / -rcon_port=27015 / --rcon-port 27015
      -rcon_password xxx / --rcon_password=xxx / -rcon_password=a=b
    """
    if not isinstance(tokens, (list, tuple)):
        return None, None
    flat = []
    for raw in tokens:
        if raw is None:
            continue
        s = str(raw)
        if not s:
            continue
        # 若整条命令以单字符串传入（如 sh -c "... --rcon_port=27015 ..."），展开解析
        if (" " in s or "\t" in s) and "rcon" in s.lower() and not s.startswith(("-rcon_password=", "--rcon_password=", "-rcon-password=", "--rcon-password=")):
            flat.extend(_split_shell_tokens(s))
        else:
            flat.append(s)

    port = pwd = None
    i = 0
    n = len(flat)
    while i < n:
        tok = flat[i]
        if tok.startswith("-"):
            stripped = tok.lstrip("-")
            if "=" in stripped:
                k, v = stripped.split("=", 1)
                kl = k.lower()
                if kl in _RCON_PORT_KEYS:
                    v = v.strip()
                    if v.isdigit():
                        port = v
                elif kl in _RCON_PASS_KEYS:
                    pwd = v
                i += 1
                continue
            kl = stripped.lower()
            if kl in _RCON_PORT_KEYS and i + 1 < n:
                v = flat[i + 1].strip()
                if v.isdigit():
                    port = v
                i += 2
                continue
            if kl in _RCON_PASS_KEYS and i + 1 < n:
                pwd = flat[i + 1]
                i += 2
                continue
        i += 1
    return port, pwd


def _extract_rcon_from_env(env_list):
    """从容器 .Config.Env 提取 RCON 端口与密码（支持独立环境变量及复合参数变量）。"""
    if not isinstance(env_list, list):
        return None, None
    port = pwd = None
    for item in env_list:
        if not isinstance(item, str) or "=" not in item:
            continue
        k, v = item.split("=", 1)
        ku = k.strip().upper()
        if ku in _RCON_ENV_PORT_KEYS:
            vs = v.strip()
            if vs.isdigit():
                port = vs
        elif ku in _RCON_ENV_PASS_KEYS:
            if v:
                pwd = v
        elif ku in _RCON_ENV_ARG_KEYS or ("rcon_port" in v.lower() or "rcon_password" in v.lower()):
            ep, ew = _extract_rcon_from_tokens(_split_shell_tokens(v))
            if ep:
                port = ep
            if ew is not None:
                pwd = ew
    return port, pwd


def _resolve_rcon_endpoint(info, container_port):
    """根据容器网络模式解析宿主机实际可连的 (host, port)。

    - host 网络：直连 127.0.0.1:<container_port>
    - bridge / 自定义网络：
        1. 优先读取 .NetworkSettings.Ports["<container_port>/tcp"] 宿主机映射端口；
        2. 未映射宿主机端口时，直连容器内网 IP（.NetworkSettings.IPAddress 或各 Networks IPAddress）；
        3. 兜底返回 127.0.0.1:<container_port>。
    """
    hc = info.get("HostConfig") if isinstance(info.get("HostConfig"), dict) else {}
    net_mode = str(hc.get("NetworkMode") or "").strip().lower()
    if net_mode == "host":
        return "127.0.0.1", str(container_port)

    ns = info.get("NetworkSettings") if isinstance(info.get("NetworkSettings"), dict) else {}
    ports = ns.get("Ports") if isinstance(ns.get("Ports"), dict) else {}
    bindings = ports.get("%s/tcp" % container_port)
    if isinstance(bindings, list):
        for b in bindings:
            if not isinstance(b, dict):
                continue
            hp = str(b.get("HostPort") or "").strip()
            if hp.isdigit():
                hi = str(b.get("HostIp") or "").strip()
                if hi in ("", "0.0.0.0", "::", "[::]"):
                    hi = "127.0.0.1"
                return hi, hp

    ip = str(ns.get("IPAddress") or "").strip()
    if not ip and isinstance(ns.get("Networks"), dict):
        for nd in ns["Networks"].values():
            if isinstance(nd, dict):
                cand = str(nd.get("IPAddress") or "").strip()
                if cand:
                    ip = cand
                    break
    if ip:
        return ip, str(container_port)
    return "127.0.0.1", str(container_port)


def _parse_rcon_from_inspect(info):
    """从单个 docker inspect 对象提取 (port, password, host)，未凑齐返回 None。"""
    if not isinstance(info, dict):
        return None
    cfg = info.get("Config") if isinstance(info.get("Config"), dict) else {}
    port = pwd = None

    # 优先级从低到高：Env -> Entrypoint -> Args -> Cmd（后者覆盖前者）
    p, w = _extract_rcon_from_env(cfg.get("Env"))
    if p:
        port = p
    if w is not None:
        pwd = w

    for seq in (cfg.get("Entrypoint"), info.get("Args"), cfg.get("Cmd")):
        if isinstance(seq, str):
            seq = [seq]
        p, w = _extract_rcon_from_tokens(seq)
        if p:
            port = p
        if w is not None:
            pwd = w

    if port and pwd:
        host, resolved_port = _resolve_rcon_endpoint(info, port)
        return resolved_port, pwd, host
    return None


def rcon_config(container):
    """从容器 inspect 信息里取 RCON 端口、密码与连接地址（只读 inspect，不改任何东西）。

    返回 (port, password, host) 或 None。
    """
    try:
        out = _run(["docker", "inspect", container], timeout=20).stdout.strip()
        parsed = json.loads(out)
    except Exception:
        return None
    if isinstance(parsed, list) and parsed:
        info = parsed[0]
    elif isinstance(parsed, dict):
        info = parsed
    else:
        return None
    return _parse_rcon_from_inspect(info)


def _rcon_pack(pid, ptype, payload):
    # 包尾只发 1 个 NUL：新镜像只认 1 个 NUL；老镜像也接受 1 个。
    # （2026-11-12 起线上镜像实测 2-NUL 直接被关连接 —— 控制器裁决 Ruling-NUL）
    data = payload.encode("utf-8") + b"\x00"
    return (struct.pack("<I", 8 + len(data)) + struct.pack("<I", pid)
            + struct.pack("<I", ptype) + data)


def _rcon_read(sock, n):
    buf = b""
    while len(buf) < n:
        try:
            chunk = sock.recv(n - len(buf))
        except Exception:
            return None
        if not chunk:
            return None
        buf += chunk
    return buf


def _rcon_recv(sock, timeout):
    if not select.select([sock], [], [], timeout)[0]:
        return None
    head = _rcon_read(sock, 4)
    if head is None:
        return None
    blen = struct.unpack("<I", head)[0]
    if blen < 8 or blen > (1 << 20):
        return None
    body = _rcon_read(sock, blen)
    if body is None:
        return None
    return (struct.unpack("<I", body[:4])[0], struct.unpack("<I", body[4:8])[0],
            body[8:].rstrip(b"\x00").decode("utf-8", "replace"))


def rcon_command(port, password, command, timeout=3.0, host="127.0.0.1"):
    """连一次、认证、发一条命令、把结果收全。失败返回 None。"""
    try:
        sock = socket.create_connection((host or "127.0.0.1", int(port)), timeout=timeout)
    except Exception:
        return None
    try:
        sock.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
        sock.sendall(_rcon_pack(1, RCON_AUTH, password))
        deadline = time.time() + timeout
        authed = False
        while time.time() < deadline:
            pkt = _rcon_recv(sock, 0.5)
            if pkt is None:
                continue
            if pkt[1] == RCON_AUTH_RESP:
                if pkt[0] == 0xFFFFFFFF:
                    return None                     # 密码不对
                authed = True
                break
        if not authed:
            return None
        sock.sendall(_rcon_pack(7, RCON_EXEC, command))
        # ⚠ 实测 WARNO **只回一个包，永远不发"结束空包"**。
        #   原来这里死等那个空包，结果每条命令都白等满超时 ——
        #   客户端那边我修过同一个毛病，采集器这边漏了（实测 3.25 秒）。
        #   正确做法：拿到第一个包就基本完事，只留一点点时间兜 TCP 分片。
        parts = []
        pkt = _rcon_recv(sock, timeout)
        if pkt is not None and pkt[0] == 7 and pkt[1] == RCON_RESP:
            parts.append(pkt[2])
        while True:
            nxt = _rcon_recv(sock, 0.05)
            if nxt is None:
                break
            if nxt[0] == 7 and nxt[1] == RCON_RESP and nxt[2]:
                parts.append(nxt[2])
        return "".join(parts)
    except Exception:
        return None
    finally:
        try:
            sock.close()
        except Exception:
            pass


def parse_client_list(text):
    """把 display_all_clients 的返回拆成 [(id, 名字), ...]。"""
    out = []
    for line in (text or "").splitlines():
        line = line.strip()
        if not line:
            continue
        low = line.lower()
        if low.startswith("client list"):
            continue
        if low.startswith("server is empty"):
            return []
        bits = line.split(" ", 1)
        if bits[0].isdigit():
            out.append((bits[0], bits[1].strip() if len(bits) > 1 else ""))
    return out


class RconLink:
    """一条常驻的 RCON 连接。

    每次都重连的话，光是 TCP 握手 + 认证就够呛：实测 10 个房间每秒各连一次，
    采集器空闲 CPU 从 0.67% 涨到 2.67%。连接保持住，每条命令只剩一次收发。
    """

    def __init__(self, port, password, host="127.0.0.1"):
        self.host = host or "127.0.0.1"
        self.port = port
        self.password = password
        self.sock = None
        self.rid = 1
        # 这条连接被 rcon_poller(T_poll) 与日志挂钩回推(T_follow) 两线程共享，
        # sock/rid 无锁会交错 recv 偷包/拆包，超时 close 还会毁掉对方的连接。
        # 整个 send+recv 事务用命令锁串行化（审查 Important-1 修复）。
        self._cmd_lock = threading.Lock()

    def close(self):
        if self.sock is not None:
            try:
                self.sock.close()
            except Exception:
                pass
            self.sock = None

    def _connect(self):
        self.close()
        s = socket.create_connection((self.host, int(self.port)), timeout=3.0)
        s.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
        s.sendall(_rcon_pack(1, RCON_AUTH, self.password))
        deadline = time.time() + 3.0
        while time.time() < deadline:
            pkt = _rcon_recv(s, 0.5)
            if pkt is None:
                continue
            if pkt[1] == RCON_AUTH_RESP:
                if pkt[0] == 0xFFFFFFFF:
                    s.close()
                    raise RuntimeError("RCON 密码不对")
                self.sock = s
                return
        s.close()
        raise RuntimeError("RCON 认证超时")

    def command(self, cmd, timeout=2.0):
        """发一条命令并取回结果。连接断了会自动重连一次。

        整个事务（rid 自增、send、recv、失败重连重试）都在 _cmd_lock 内串行，
        防止两线程交错收发偷包。锁内不取 st.lock（调用点也均在 st.lock 之外），
        无嵌套死锁。"""
        with self._cmd_lock:
            for attempt in (1, 2):
                try:
                    if self.sock is None:
                        self._connect()
                    self.rid += 1
                    rid = self.rid
                    self.sock.sendall(_rcon_pack(rid, RCON_EXEC, cmd))
                    # 实测 WARNO 的 RCON 只回一个包，而且**不发结束包**。
                    # 所以不能傻等整个 timeout 找结束包 —— 那样每条命令空转 2 秒，
                    # 10 个房间每秒一轮，空闲 CPU 直接烧到 2.4%。
                    # 拿到第一个包之后再飞快看一眼就够了。
                    pkt = _rcon_recv(self.sock, timeout)
                    if pkt is None:
                        raise RuntimeError("RCON 无响应")
                    parts = []
                    while pkt is not None:
                        if pkt[0] == rid and pkt[1] == RCON_RESP and pkt[2] != "":
                            parts.append(pkt[2])
                        pkt = _rcon_recv(self.sock, 0.05)
                    return "".join(parts)
                except Exception:
                    self.close()
                    if attempt == 2:
                        return None
            return None


def rcon_poller(container, st):
    """每秒问一次服务器在线名单。RCON 走本地环回，和公网延迟无关。"""
    cfg = rcon_config(container)
    if not cfg:
        print("[agent] %s 没读到 RCON 配置，只能退回按日志数人（会漂）" % container,
              flush=True)
        return
    host = cfg[2] if len(cfg) >= 3 else "127.0.0.1"
    link = RconLink(cfg[0], cfg[1], host=host)
    st.rcon_link = link    # 保安回推复用这条常驻连接（T3）
    fails = 0
    while True:
        try:
            txt = link.command("display_all_clients")
            if txt is None:
                fails += 1
                if fails == 3:
                    print("[agent] %s RCON 查询连续失败（端口 %s），继续重试" % (container, cfg[0]),
                          flush=True)
                time.sleep(1.0 if fails < 3 else 3.0)
                continue
            if fails >= 3:
                print("[agent] %s RCON 恢复正常" % container, flush=True)
            fails = 0
            # 服务器在打比赛时问勤一点，空闲时问慢一点，省 CPU
            with st.lock:
                st.rcon_online = parse_client_list(txt)
                st.rcon_at = round(time.time(), 3)
                busy = st.server["players_count"] > 0
            check_empty_restart(st, time.time(), container_uptime(container),
                                lambda r: op_restart([r], {}))   # T5：脏+空房5分钟→重启落盘
            seed_roster(st)   # 首 poll 播种：长局快照同步，之后漂移只反映事件跟踪
            reconcile(st)   # T6：日志名单 vs RCON 影子对账，差异入审计并自愈
            time.sleep(RCON_POLL_BUSY if busy else RCON_POLL_IDLE)
        except Exception as e:
            print("[agent] %s rcon_poller 异常已恢复: %s" % (container, e), flush=True)
            time.sleep(3.0)


_CONTROL_PLANE_PREFIXES = ("warno-web", "warno-agent", "warno-watchdog", "cloudflared")


def _is_control_plane_container(name):
    low = (name or "").strip().lower()
    return any(low == p or low.startswith(p + "-") or low.startswith(p + "_") for p in _CONTROL_PLANE_PREFIXES)


def discover_containers(image_filter):
    """列出宿主机上所有 WARNO 容器（房间）。

    同时匹配镜像名与容器名（自动排除控制面自身容器），兼容自建镜像名不含 warno 的情况。
    """
    try:
        out = subprocess.run(["docker", "ps", "--format", "{{.Names}}\t{{.Image}}"],
                             capture_output=True, text=True, timeout=20)
    except FileNotFoundError:
        print("[agent] 找不到 docker 命令", flush=True)
        return []
    except Exception as e:
        print("[agent] 查询容器失败: %s" % e, flush=True)
        return []
    flt = (image_filter or "").strip().lower()
    names = []
    for line in (out.stdout or "").splitlines():
        parts = line.split("\t")
        cname = parts[0].strip() if parts else ""
        if not cname or _is_control_plane_container(cname):
            continue
        image = parts[1].strip() if len(parts) >= 2 else ""
        if not flt or (flt in image.lower()) or (flt in cname.lower()):
            names.append(cname)
    return names


def supervise(states, image_filter, tail, interval=15):
    """每隔一会儿扫一次容器：新房间自动挂上，消失的标记离线。"""
    missing_reported = False
    while True:
        found = discover_containers(image_filter)
        if not found and not states and not missing_reported:
            print("[agent] 暂时没发现匹配的容器（镜像过滤: %s），继续等待…" % image_filter,
                  flush=True)
            missing_reported = True
        for name in found:
            if name not in states:
                st = State(name)
                states[name] = st
                # 新房也要吃磁盘上的卡组保安配置，否则 --auto 下静默丢配置
                # （磁盘明明开着保安，GET 却显示关闭）。与启动加载同一套
                # fail-closed 语义：校验通过才覆盖 + 元表缺失强制关闭。
                apply_guard_cfg({name: st})
                load_settings_ini(st)      # 日志还没回放时先用 variables.ini 兜底（房间名不再显示"房间 6"）
                load_maps_ini(st)          # BUG-042：日志没有开服轮换行时也能拿到真实地图池
                threading.Thread(target=follow, args=(name, tail, st), daemon=True).start()
                print("[agent] 发现房间并开始监听: %s" % name, flush=True)
                missing_reported = False
        for name, st in list(states.items()):
            st.server["container_present"] = name in found
        time.sleep(interval)


def follow(container, tail, st, on_line=None):
    """回扫历史重建状态，然后实时跟随。先完成历史回扫再起 RCON 轮询，防止历史回放冲掉首轮播种。"""
    backfill(container, tail, st)
    # BUG-042：历史回放可能没有开服那几行轮换日志，回扫完以 maps.ini 为准。
    load_maps_ini(st)
    threading.Thread(target=rcon_poller, args=(container, st), daemon=True).start()
    info = container_info(container)
    path = info.get("log_path")
    if path and os.path.exists(path):
        _follow_file(container, path, st, on_line)
    else:
        _follow_docker(container, st, on_line)


def _follow_file(container, path, st, on_line):
    """直读日志文件跟流：没有子进程，内存几乎为零，还自带 docker 的时间戳。"""
    print("[agent] 已连接容器日志（直读文件）: %s" % container, flush=True)
    tailer = LogTail(path)
    try:
        tailer.open_at_end()
    except Exception as e:
        print("[agent] 打开日志文件失败，改用 docker 子进程: %s" % e, flush=True)
        return _follow_docker(container, st, on_line)

    quiet_since = time.time()
    while True:
        try:
            if tailer.rotated():
                info = container_info(container)
                newpath = info.get("log_path")
                print("[agent] 日志文件已切换，重新挂载: %s" % container, flush=True)
                if newpath and os.path.exists(newpath):
                    if newpath != tailer.path:
                        tailer.close()
                        tailer = LogTail(newpath)
                    backfill(container, 20000, st)
                    tailer.open_at_end()
                else:
                    time.sleep(2)
                quiet_since = time.time()
                continue

            refresh_container_state(container, st)   # 每 120 秒问一次 docker，崩溃循环也拦得住
            rows = tailer.read_available()
            if not rows:
                idle = time.time() - quiet_since
                time.sleep(POLL_MIN if idle < 5 else
                           (POLL_SLOW if idle < 30 else POLL_MAX))
                continue

            quiet_since = time.time()
            for ts, txt in rows:
                st.last_line_at = ts or datetime.now(timezone.utc).isoformat()
                st.log_ok = True
                kind = parse_line(st, txt, ts=ts)
                if on_line:
                    on_line(kind, txt)
        except Exception as e:
            print("[agent] 读日志出错 %s: %s" % (container, e), flush=True)
            time.sleep(2)
            try:
                tailer.open_at_end()
            except Exception:
                pass


def _follow_docker(container, st, on_line):
    """回退方案：起 docker 子进程跟流（非 docker 部署 / 日志驱动不同时用）。"""
    since = None
    while True:
        try:
            proc = docker_log_stream(container, since=since)
        except FileNotFoundError:
            print("[agent] 找不到 docker 命令，请确认服务器已安装 Docker", flush=True)
            time.sleep(10)
            continue
        except Exception as e:
            print("[agent] 启动日志流失败: %s" % e, flush=True)
            time.sleep(5)
            continue

        print("[agent] 已连接容器日志（docker 子进程）: %s" % container, flush=True)
        try:
            for line in proc.stdout:
                refresh_container_state(container, st)   # 自节流 120 秒；容器死了要立刻清零
                st.last_line_at = datetime.now(timezone.utc).isoformat()
                st.log_ok = True
                kind = parse_line(st, line)
                if on_line:
                    on_line(kind, line.rstrip("\r\n"))
            since = st.last_line_at
            refresh_container_state(container, st)
        except Exception as e:
            print("[agent] 日志流中断: %s" % e, flush=True)
        finally:
            try:
                proc.terminate()
            except Exception:
                pass
        print("[agent] 5 秒后重连日志流…", flush=True)
        time.sleep(5)


# ============================================================
#  写操作（默认关闭，启动加 --allow-write 才开）
#
#  设计原则（这是安全底线，别改）：
#    1. 只做 5 个固定动作 —— 封禁 / 解封 / 改管理员 / 改地图轮换 / 重启房间。
#       不接受任意路径、不接受任意命令、不接受任意 shell。
#    2. 文件路径从 docker inspect 的挂载表推出来，不猜、也不接受外部传入。
#    3. 每个参数都严格校验（房间必须在已知列表里、ID 必须是数字、地图代号
#       必须符合格式）。宁可拒绝，也不写脏数据。
#    4. 写之前先备份成 .bak，再用"临时文件 + rename"原子替换，写坏概率压到最低。
#    5. 每一次操作都记审计日志（文件 + stdout）。
# ============================================================

WRITE_ENABLED = False          # 由 --allow-write 打开
AUDIT_PATH = os.environ.get("WARNO_AGENT_AUDIT", "/var/log/warno-agent-audit.log")
AUDIT_LOCK = threading.Lock()
VALID_ROOM = re.compile(r"^[A-Za-z0-9][A-Za-z0-9_.-]{0,63}$")
VALID_MAP = re.compile(r"^_[A-Za-z0-9_]{3,80}$")
VALID_ID = re.compile(r"^[0-9]{1,12}$")
VALID_RIGHTS = re.compile(r"^[spkbu]{1,5}$")


def audit(action, detail):
    """记一条审计。写不进文件也不影响主流程（只打印）。"""
    rec = {"at": datetime.now(timezone.utc).isoformat(), "action": action}
    rec.update(detail)
    line = json.dumps(rec, ensure_ascii=False, default=str)
    print("[audit] " + line, flush=True)
    with AUDIT_LOCK:
        try:
            with open(AUDIT_PATH, "a", encoding="utf-8") as f:
                f.write(line + chr(10))
        except Exception:
            pass


VALID_VARIABLE_KEY = re.compile(r"^[A-Za-z][A-Za-z0-9_]{0,63}$")

# 已知 WARNO 服务端变量集合：仅用于提示（未知键允许写入，只记入 unknown_keys）。
KNOWN_SERVER_VARS = (
    "ServerName", "Password", "NbMaxPlayer", "NbMinPlayer", "MaxTeamSize",
    "DeltaMaxTeamSize", "GameType", "CombatRule", "InitMoney", "IncomeRate",
    "Upkeep", "TimeLimit", "ScoreLimit", "WarmupCountdown", "LoadingTimeMax",
    "DeploiementTimeMax", "DebriefingTimeMax", "AllowObservers", "ObserverDelay",
    "MapRotationType", "InverseSpawnPoints", "Map", "AutoFillAI", "NbIA",
    "CoopVsAI", "DeltaTimeCheckAutoFillAI", "Private", "NeedPassword", "Seed",
    "WithHost", "TickRate", "ModList", "ModTagList", "ServerTag",
    "IsNetworkMode", "EnvironmentSettings", "GameMode", "DeploymentMode",
    "MapSelection", "MustRandomizeStartingPoints", "DivisionTagFilter",
    "PlayerMinLevel", "PlayerMaxLevel",
)

# Eugen 服务端 5 条硬下限：variables.ini 里出现这些键时，低于/高于范围会被
# 游戏服直接拒绝（invalid value），因此采集器写入前必须硬拦截。
EUGEN_HARD_LIMITS = {
    "LoadingTimeMax": (60, None),
    "WarmupCountdown": (10, None),
    "DeploiementTimeMax": (10, None),
    "IncomeRate": (0, 5),
    "DeltaTimeCheckAutoFillAI": (10, None),
}


def eugen_hard_limit_text(key):
    """返回某个硬下限键的中文允许范围描述；非受控键返回 ""。"""
    bounds = EUGEN_HARD_LIMITS.get(key)
    if not bounds:
        return ""
    lo, hi = bounds
    if hi is not None:
        return "在 %d..%d 之间（含 %d 和 %d）" % (lo, hi, lo, hi)
    return ">= %d" % lo


def check_eugen_hard_limit(key, raw):
    """校验 Eugen 硬下限：合法或非受控键返回 ""，否则返回明确中文报错。"""
    if key not in EUGEN_HARD_LIMITS:
        return ""
    s = "" if raw is None else str(raw).strip()
    allowed = eugen_hard_limit_text(key)
    if re.fullmatch(r"[+-]?\d+", s) is None:
        return "%s = %s 不合法：必须是整数且允许范围 %s" % (key, s, allowed)
    val = int(s)
    lo, hi = EUGEN_HARD_LIMITS[key]
    if val < lo or (hi is not None and val > hi):
        return "%s = %d 不合法：必须是整数且允许范围 %s" % (key, val, allowed)
    return ""


def unquote_variable_value(raw):
    """去掉 variables.ini 值外层的一对双引号，并把 \\" 还原为 \"。

    返回 (value, was_quoted)。
    """
    s = str(raw).strip()
    if len(s) >= 2 and s[0] == '"' and s[-1] == '"':
        return s[1:-1].replace('\\"', '"'), True
    return s, False


def _parse_variables_entries(text):
    """按文件原有顺序解析 variables.ini 文本，返回 (entries, warnings)。"""
    entries = []
    index = {}
    warnings = []
    for line in text.splitlines():
        s = line.strip()
        if not s or s[0] in "#;" or "=" not in s:
            continue
        k, raw_v = s.split("=", 1)
        k = k.strip()
        if not k:
            continue
        if not VALID_VARIABLE_KEY.match(k):
            warnings.append("忽略非法变量名行: %s" % k[:64])
            continue
        v, quoted = unquote_variable_value(raw_v)
        if k in index:
            entries[index[k]] = {"key": k, "value": v, "quoted": quoted}
            warnings.append("variables.ini 存在重复键 %s，已采用最后一条的值" % k)
        else:
            index[k] = len(entries)
            entries.append({"key": k, "value": v, "quoted": quoted})
    return entries, warnings


def read_variables_ini(container):
    """读 settings/variables.ini 成 dict（读不到就空 dict）。

    日志只在服务器启动时回放一遍 "Variable X set to ..."。采集器重启后如果
    还没等到那几行，ServerName 等字段就是空的 —— 界面于是显示"房间 6"。
    直接读落盘文件补上，顺带把 RCON 回显的方括号还原。
    若值首尾被一对双引号包裹，自动去掉外层引号并还原 \\"（用于含 = 的 ServerName）。
    """
    d = settings_dir(container)
    if not d:
        return {}
    out = {}
    try:
        with open(os.path.join(d, "variables.ini"), "r",
                  encoding="utf-8-sig", errors="replace") as f:
            entries, _warnings = _parse_variables_entries(f.read())
        for e in entries:
            out[e["key"]] = e["value"]
    except Exception:
        return {}
    return out
def load_settings_ini(st, only_missing=True):
    """把 variables.ini 的落盘值补进 st.server["settings"]（日志值优先）。"""
    ini = read_variables_ini(st.container)
    if not ini:
        return
    with st.lock:
        st.ini_settings = ini
        settings = st.server["settings"]
        for k, v in ini.items():
            if k == "Password":
                plain = _normalize_password_plain(v)
                # only_missing=False（容器启动/重启重载）始终以 ini 为准；
                # only_missing=True（运行中编辑 variables.ini 后补齐缺失项）绝不覆盖实时 RCON 房密。
                if not only_missing or (
                    "Password" not in settings and not st.server.get("password_plain")
                ):
                    settings["Password"] = "已设置" if plain else ""
                    st.server["password_set"] = bool(plain)
                    st.server["password_plain"] = plain
                continue
            cur = settings.get(k)
            # RCON 回显会给值包上方括号（"[示例房名] - 10vs10 All Maps"），
            # ini 里是去掉方括号的同一个值 → 以 ini 为准；只差方括号时才覆盖。
            if (isinstance(cur, str) and v and ("[" in cur or "]" in cur)
                    and cur != v and cur.replace("[", "").replace("]", "") == v):
                settings[k] = v
                continue
            if only_missing and k in settings:
                continue
            settings[k] = v


_SETTINGS_MARKER_FILES = ("variables.ini", "maps.txt", "maps.ini",
                          "banned_clients.ini", "admins.ini")


def _select_settings_dir_from_mounts(mounts):
    """从 docker inspect 的 Mounts 列表解析宿主机 settings 目录。

    匹配优先级：
      1. 容器内目标精确为 /server/settings；
      2. 容器内目标以 /settings 结尾（如 /warno/settings、/app/settings）；
      3. 挂载源目录本身或其 settings 子目录包含 variables.ini / maps.ini / banned_clients.ini。
    """
    if not isinstance(mounts, list):
        return None
    # 1) 精确命中默认路径
    for m in mounts:
        if not isinstance(m, dict):
            continue
        dest = str(m.get("Destination") or "").rstrip("/")
        src = m.get("Source")
        if dest == "/server/settings" and src:
            return src
    # 2) 任意以 /settings 结尾的挂载点
    for m in mounts:
        if not isinstance(m, dict):
            continue
        dest = str(m.get("Destination") or "").rstrip("/").lower()
        src = m.get("Source")
        if dest.endswith("/settings") and src:
            return src
    # 3) 按目录内容探测（适配挂整个 /server 或挂 /config 等自定义镜像）
    for m in mounts:
        if not isinstance(m, dict):
            continue
        src = m.get("Source")
        if not src or not os.path.isdir(src):
            continue
        if any(os.path.isfile(os.path.join(src, fn)) for fn in _SETTINGS_MARKER_FILES):
            return src
        sub = os.path.join(src, "settings")
        if os.path.isdir(sub) and any(os.path.isfile(os.path.join(sub, fn)) for fn in _SETTINGS_MARKER_FILES):
            return sub
    return None


def settings_dir(container):
    """这个容器的 settings 目录在宿主机上的真实路径。
    从挂载表里取，不猜路径 —— 别人把目录换到别处也能用。"""
    try:
        out = _run(["docker", "inspect", "--format", "{{json .Mounts}}", container],
                   timeout=20).stdout.strip()
        return _select_settings_dir_from_mounts(json.loads(out))
    except Exception:
        pass
    return None


def _cleanup_file_backups(path, keep_max=10):
    """滚动保留某个文件最近 keep_max 份 .bak-YYYYMMDD-HHMMSS 备份。"""
    d = os.path.dirname(path) or "."
    prefix = os.path.basename(path) + ".bak-"
    try:
        names = sorted(
            n for n in os.listdir(d)
            if n.startswith(prefix) and os.path.isfile(os.path.join(d, n))
        )
        for old in names[:-keep_max] if keep_max > 0 else names:
            try:
                os.remove(os.path.join(d, old))
            except OSError:
                pass
    except OSError:
        pass


def _cleanup_variable_backups(directory, keep_max=10):
    """滚动保留最近 keep_max 份 variables.ini.bak-* 备份（兼容旧调用）。"""
    _cleanup_file_backups(os.path.join(directory, "variables.ini"), keep_max)


def _backup_timestamp_rolling(path, keep_max=10):
    """覆写前创建 .bak-YYYYMMDD-HHMMSS 时间戳备份，并滚动保留最近 keep_max 份。

    文件不存在返回 ""；复制失败抛异常，由调用方决定是否拒绝写入。
    """
    if not os.path.exists(path):
        return ""
    d = os.path.dirname(path) or "."
    base = os.path.basename(path)
    ts = time.strftime("%Y%m%d-%H%M%S")
    bak_name = "%s.bak-%s" % (base, ts)
    bak_path = os.path.join(d, bak_name)
    n = 1
    while os.path.exists(bak_path):
        bak_name = "%s.bak-%s-%d" % (base, ts, n)
        bak_path = os.path.join(d, bak_name)
        n += 1
    shutil.copy2(path, bak_path)
    _cleanup_file_backups(path, keep_max)
    return bak_name


def _backup_before_write(path, keep_max=10):
    """写盘前备份包装：成功或文件不存在返回 ""，失败返回中文错误串。"""
    try:
        _backup_timestamp_rolling(path, keep_max=keep_max)
        return ""
    except Exception as e:
        return "备份 %s 失败: %s" % (os.path.basename(path), e)


def write_text_atomic(path, text):
    """先备份成 .bak，再原子替换。临时文件名按进程+线程隔离，异常时清理。"""
    tmp = "%s.tmp.%d.%d" % (path, os.getpid(), threading.get_ident())
    try:
        if os.path.exists(path):
            with open(path, "rb") as f:
                old = f.read()
            with open(path + ".bak", "wb") as f:
                f.write(old)
        with open(tmp, "w", encoding="utf-8", newline=chr(10)) as f:
            f.write(text)
        os.replace(tmp, path)
        return True, ""
    except Exception as e:
        try:
            if os.path.exists(tmp):
                os.remove(tmp)
        except OSError:
            pass
        return False, str(e)


def _resolve_maps_file(container):
    """定位地图池文件；返回 (path, filename, fmt) 或 (None, "", "")。

    官方 eugensystems/warno:latest 实际读 settings/maps.txt（每行裸地图代号），
    老环境/旧版可能仍是 maps.ini（map = CODE）。优先 maps.txt，其次兼容 maps.ini；
    两者都不存在时默认落到 maps.txt（新建也写 maps.txt）。
    """
    d = settings_dir(container)
    if not d:
        return None, "", ""
    txt = os.path.join(d, "maps.txt")
    if os.path.exists(txt):
        return txt, "maps.txt", "bare"
    ini = os.path.join(d, "maps.ini")
    if os.path.exists(ini):
        return ini, "maps.ini", "kv"
    return txt, "maps.txt", "bare"


def _parse_maps_text(text):
    """解析地图池文本；返回 (codes, detected_fmt)。

    兼容两种格式：
      * maps.txt：每行裸地图代号（如 _Hesse）；
      * maps.ini：每行 map = _Hesse。
    detected_fmt 为 "kv"（kv_cnt > 0 且 bare_cnt == 0）否则 "bare"。
    """
    codes = []
    kv_cnt = 0
    bare_cnt = 0
    for line in (text or "").splitlines():
        s = line.strip()
        if not s or s[0] in "#;":
            continue
        if "=" in s:
            k, v = s.split("=", 1)
            if k.strip().lower() == "map":
                code = v.strip()
                if code:
                    kv_cnt += 1
                    if code not in codes:
                        codes.append(code)
        else:
            if VALID_MAP.match(s):
                bare_cnt += 1
                if s not in codes:
                    codes.append(s)
    detected_fmt = "kv" if (kv_cnt > 0 and bare_cnt == 0) else "bare"
    return codes, detected_fmt


def read_maps_ini(container):
    """读 settings/maps.txt（或旧 maps.ini）成地图代号列表。

    BUG-042：地图轮换表以前只靠日志里的 "Reading Map list" / "Adding map"
    重建，而服务器只在开服时回放一次；采集器晚启动、日志被轮转或重启过，
    就会一直显示 0。落盘配置才是真实来源。

    返回 (codes, error)。文件不存在也算 error（error 里说明原因），
    调用方据此决定是否保留日志推导出来的旧值。
    """
    path, fname, _fmt = _resolve_maps_file(container)
    if not path:
        return [], "找不到 settings 目录"
    if not os.path.exists(path):
        return [], "%s 不存在" % fname
    try:
        with open(path, "r", encoding="utf-8-sig", errors="replace") as f:
            text = f.read()
    except Exception as e:
        return [], str(e)
    codes, _detected = _parse_maps_text(text)
    return codes, ""


def load_maps_ini(st, only_missing=False):
    """把 maps.txt / maps.ini 的真实轮换表读进 st.server["rotation"]（BUG-042）。

    读不到时不动内存里的旧值（日志回放出来的只是近期增量，丢了更糟），
    只记录 maps_ini_ok/error 供前端提示。返回是否读取成功。
    """
    codes, err = read_maps_ini(st.container)
    now = time.time()
    with st.lock:
        if err:
            st.server["maps_ini_ok"] = False
            st.server["maps_ini_error"] = err
            return False
        _path, fname, _fmt = _resolve_maps_file(st.container)
        fname = fname or ""
        if only_missing and st.server.get("rotation"):
            st.server["rotation_source"] = fname
            st.server["maps_file"] = fname
            return True
        old = list(st.server.get("rotation") or [])
        st.server["rotation"] = list(codes)
        st.server["rotation_source"] = fname
        st.server["maps_file"] = fname
        st.server["maps_ini_ok"] = True
        st.server["maps_ini_error"] = ""
        st.server["maps_ini_at"] = now
        if old != codes:
            st.server["rotation_at"] = now
    return True


# ============================================================
#  卡组保安核心（移植自 warno_deck_guard.py，编解码逐字节等价）
#  parse_deck / serialize_deck / validate_banned 原名移植；
#  filter_deck 改名 guard_filter，内部逻辑一字不改。
# ============================================================

def _bits(code):
    raw = base64.b64decode(code.strip())
    return ''.join(format(b, '08b') for b in raw)


def parse_deck(code):
    bits = _bits(code)
    p = 0

    def read(n):
        nonlocal p
        if p + n > len(bits):
            raise ValueError('卡组码数据不完整。')
        v = int(bits[p:p + n], 2) if n else 0
        p += n
        return v

    def field():
        return read(read(5))

    hstart = p
    version, modded, division = field(), field(), field()
    header_raw = bits[hstart:p]
    ncards = field()
    xpw, unitw = read(5), read(5)
    if ncards and not unitw:
        raise ValueError('卡组码的单位字段宽度无效。')
    cards = [{'xp': read(xpw), 'uid': read(unitw), 'tid': read(unitw)} for _ in range(ncards)]
    return {'version': version, 'modded': modded, 'division': division, 'cards': cards,
            'xpW': xpw, 'unitW': unitw, 'headerRaw': header_raw, 'tail': bits[p:]}


def serialize_deck(d):
    def field(v):
        # BUG-041：v=0 必须编成 1-bit 的 00001 0（与游戏原生 Fh 头一致）。
        # 旧实现把 0 编成 0-bit 的 00000，导致 version=3/modded=0 的卡组头变成 Fg…。
        n = max(1, v.bit_length())
        return format(n, '05b') + format(v, '0{}b'.format(n))

    if 'headerRaw' in d:
        bits = d['headerRaw']
    else:
        bits = field(d['version']) + field(d['modded']) + field(d['division'])
    bits += field(len(d['cards']))
    bits += format(d['xpW'], '05b') + format(d['unitW'], '05b')
    for c in d['cards']:
        if d['xpW']:
            bits += format(c['xp'], '0{}b'.format(d['xpW']))
        bits += format(c['uid'], '0{}b'.format(d['unitW']))
        bits += format(c['tid'], '0{}b'.format(d['unitW']))
    bits += d.get('tail', '000010')
    bits += '0' * ((8 - len(bits) % 8) % 8)
    raw = bytes(int(bits[i:i + 8], 2) for i in range(0, len(bits), 8))
    return base64.b64encode(raw).decode()


def validate_banned(lst, units):
    if not isinstance(lst, list) or not lst:
        raise ValueError('黑名单为空')
    ids = set()
    for b in lst:
        if not isinstance(b.get('id'), int) or not isinstance(b.get('name'), str):
            raise ValueError('黑名单条目格式错误: %r' % b)
        if b['id'] in ids:
            raise ValueError('黑名单重复 id: %s' % b['id'])
        ids.add(b['id'])
        if units is not None:
            u = units.get(b['id'])
            if u is None:
                raise ValueError('黑名单 id 在 units.json 中不存在: %s' % b['id'])
            if u['name'] != b['name']:
                raise ValueError('黑名单名字与 units.json 不一致: id %s' % b['id'])
    return lst


def guard_filter(code, banned_ids, units=None, banned_names=None):
    try:
        deck = parse_deck(code)
    except Exception as e:
        return {'ok': False, 'error': str(e), 'originalCode': code}

    def name_of(uid):
        if units and uid in units:
            return units[uid]['name']
        if banned_names and uid in banned_names:
            return banned_names[uid]
        return '未知单位#%d' % uid

    removed, kept, unknown = [], [], set()
    for c in deck['cards']:
        if units is not None:
            if c['uid'] not in units:
                unknown.add(c['uid'])
            if c['tid'] and c['tid'] not in units:
                unknown.add(c['tid'])
        hit_main = c['uid'] in banned_ids
        hit_trans = c['tid'] in banned_ids
        if hit_main or hit_trans:
            removed.append({'uid': c['uid'], 'name': name_of(c['uid']), 'xp': c['xp'],
                            'tid': c['tid'], 'transportName': name_of(c['tid']) if c['tid'] else None,
                            'reason': '主单位被禁' if hit_main else '捆绑载具被禁'})
        else:
            kept.append(c)
    tail_data = deck['tail'].rstrip('0')
    result = {'ok': True, 'originalCode': code, 'version': deck['version'], 'modded': deck['modded'],
              'division': deck['division'], 'originalCount': len(deck['cards']), 'keptCount': len(kept),
              'removedCount': len(removed), 'removed': removed, 'unknownUnits': sorted(unknown),
              'emptied': not kept, 'complexTail': tail_data not in ('', '00001'), 'newCode': None}
    if kept:
        nd = dict(deck)
        nd['cards'] = kept
        result['newCode'] = serialize_deck(nd)
    return result


def load_meta(path):
    with open(path, encoding='utf-8') as f:
        return {int(k): v for k, v in json.load(f).items()}

def load_unit_names(path):
    with open(path, encoding='utf-8') as f:
        return {int(k): v for k, v in json.load(f).items()}

def guard_decision(r, meta):
    if not r.get('ok'):
        return 'skip_invalid'
    if r['removedCount'] == 0:
        return 'noop'
    m = meta.get(r['division'])
    if not m or not m.get('playable'):
        return 'skip_strat'
    if r['complexTail']:
        return 'degrade_complex'
    if r['emptied']:
        return 'degrade_emptied'
    return 'push'


# 元表随本文件相邻分发；缺失/损坏时置空并告警，绝不让 import warno_agent 抛异常。
_META_DIR = os.path.dirname(os.path.abspath(__file__))
try:
    DIV_META = load_meta(os.path.join(_META_DIR, 'divisions_meta.json'))
except Exception as e:
    DIV_META = {}
    print('[agent] 警告: divisions_meta.json 加载失败(%s), DIV_META 置空' % e, flush=True)
try:
    UNIT_NAMES = load_unit_names(os.path.join(_META_DIR, 'unit_names.json'))
except Exception as e:
    UNIT_NAMES = {}
    print('[agent] 警告: unit_names.json 加载失败(%s), UNIT_NAMES 置空' % e, flush=True)


def maybe_guard(st, pid, code, meta, names):
    """日志流挂钩的纯逻辑：这张卡组码该不该回推。返回 (action, newCode)。
    回扫(suppress_events/historical)期间绝不回推；last_pushed 防回声死循环。
    names 是 id→str，只能走 guard_filter 第4参 banned_names（T1 裁决）。"""
    with st.lock:
        if st.suppress_events or st.historical:
            return 'backfill', None
        if not st.guard.get('enabled'):
            return 'off', None
        if st.last_pushed.get(pid) == code:
            return 'loop', None
        banned = {b['id'] for b in st.guard.get('banned', [])}
        r = guard_filter(code, banned, None, names)
        # STRAT 红线先于 noop 判定：guard_decision 的 noop 分支在 removedCount==0 时
        # 提前返回，但不可玩师（或元表缺失/加载失败置空）即使零删除也必须 skip_strat。
        # T4-fix1：modded=1 同样绝不回推（Mod 码回推有崩客户端风险），复用 skip_strat 路径。
        if r.get('ok'):
            m = meta.get(r['division'])
            if not m or not m.get('playable') or r.get('modded'):
                st.guard_stats['skip_strat'] += 1
                return 'skip_strat', None
        act = guard_decision(r, meta)
        if act == 'push':
            st.guard_stats['push'] += 1
            return 'push', r['newCode']
        if act in ('degrade_complex', 'degrade_emptied'):
            st.guard_stats['degrade'] += 1
        elif act == 'skip_strat':
            st.guard_stats['skip_strat'] += 1
        return act, None


# ============================================================
#  每房卡组保安配置（deck_guard.json，与本文件相邻）
#  load / validate / save 三件套；启动加载与 HTTP /deckguard 共用。
#  names 是 id→str（load_unit_names 的结果），校验 names.get(id)==name。
# ============================================================

GUARD_CFG_PATH = os.path.join(os.path.dirname(os.path.abspath(__file__)), 'deck_guard.json')


def load_guard_cfg():
    try:
        with open(GUARD_CFG_PATH, encoding='utf-8') as f:
            cfg = json.load(f)
    except (OSError, ValueError):
        # OSError 覆盖面比 FileNotFoundError 宽：权限不足、路径是目录、盘掉了
        # 都只该让保安回默认，不该把调用方（POST /deckguard）炸成断连。
        return {}
    # 顶层必须是对象。[] / null / "x" / 5 都是合法 JSON 但不是配置，
    # 一律当空配置 —— 否则 POST 合并时 cfg[room] = entry 抛 TypeError，
    # 客户端拿到的是被关掉的连接而不是 JSON 错误。
    if not isinstance(cfg, dict):
        cfg = {}
    return cfg


def validate_guard_entry(entry, names):
    if not isinstance(entry, dict) or not isinstance(entry.get('enabled'), bool):
        return False, 'enabled 必须是布尔'
    banned = entry.get('banned')
    if not isinstance(banned, list):
        return False, 'banned 必须是数组'
    seen = set()
    for b in banned:
        if not isinstance(b, dict) or not isinstance(b.get('id'), int) or isinstance(b.get('id'), bool) or not isinstance(b.get('name'), str):
            return False, '条目格式错误'
        if b['id'] in seen:
            return False, '重复 id'
        seen.add(b['id'])
        if names.get(b['id']) != b['name']:
            return False, 'id 与 name 不匹配或不存在: %s' % b['id']
    return True, ''


def save_guard_cfg(cfg):
    ok, err = write_text_atomic(GUARD_CFG_PATH, json.dumps(cfg, ensure_ascii=False, indent=1) + '\n')
    return ok, err


# ============================================================
#  空房自动重启总开关（empty_restart.json，与本文件相邻）
#  只管"封禁落盘后要不要自动重启"，与保安名单本身无关。
#  缺文件 / 文件损坏 = 开启 —— 升级不改运行语义。
# ============================================================

EMPTY_RESTART_PATH = os.path.join(os.path.dirname(os.path.abspath(__file__)), 'empty_restart.json')
EMPTY_RESTART_ENABLED = True


def load_empty_restart_cfg():
    """读开关；文件缺失或损坏一律回 True，绝不因读盘失败悄悄改行为。"""
    try:
        with open(EMPTY_RESTART_PATH, encoding='utf-8') as f:
            cfg = json.load(f)
    except (OSError, ValueError):
        return True
    if not isinstance(cfg, dict) or not isinstance(cfg.get('enabled'), bool):
        return True
    return cfg['enabled']


def save_empty_restart_cfg(enabled):
    return write_text_atomic(EMPTY_RESTART_PATH,
                             json.dumps({'enabled': bool(enabled)}, ensure_ascii=False) + '\n')


def apply_guard_cfg(states):
    """把 deck_guard.json 逐房套进 states。启动加载与 supervise 发现新房共用这一份语义。

    fail-closed 两道闸，缺一不可：
      1) 条目必须通过 validate_guard_entry（enabled 是 bool、banned 是 list、
         每个 id/name 与元表对得上）才覆盖默认值；畸形条目保持
         {"enabled": False, "banned": []}，绝不把破契约的 dict 塞给 T3。
      2) 元表/单位名缺失时无法校验黑名单，全部强制 enabled=False 并告警 ——
         宁可保安不生效，也不放未经校验的黑名单进来。
    """
    cfg = load_guard_cfg()
    meta_ok = bool(DIV_META) and bool(UNIT_NAMES)
    if not meta_ok:
        print("[agent] 警告: 元表或单位名缺失，卡组保安全部强制关闭(enabled=False)", flush=True)
    for name, st in list(states.items()):
        entry = cfg.get(name)
        ok, _err = validate_guard_entry(entry, UNIT_NAMES)
        if ok:
            st.guard = entry
        if not meta_ok:
            st.guard["enabled"] = False


def parse_ban_file(text):
    """banned_clients.ini 拆成 (字典, 注释行)。

    游戏自己的格式是 BOM + "[bans]" + 每行 "\tID = 到期时间戳"。
    **注释行在这里不再保留**：服务器解析时任何非 key=value 的行都会
    直接 Fatal error（"Invalid key name: '# ...'"）——2026-11-21 3 号房
    就这么 crash 了 43 次。所以注释一律丢掉，不写回文件。
    """
    bans = {}
    comments = []
    for line in (text or "").splitlines():
        s = line.strip()
        if not s:
            continue
        if s[0] in "#;":
            comments.append(line)      # 只用于读，不参与写回
            continue
        if s.startswith("[") and s.endswith("]"):
            continue                    # [bans] 段名，不是数据
        if "=" in s:
            k, v = s.split("=", 1)
            k, v = k.strip(), v.strip()
            if k:
                bans[k] = v
    return bans, comments


def render_ban_file(bans, comments=None):
    """按游戏能解析的格式重写：BOM + [bans] + 每行 "\tID = 时间戳"。

    顺序保持插入顺序（不排序）——功能等价，但出问题时能一眼看出改了哪行。
    comments 参数只为兼容旧调用保留，内容一律丢弃：注释会让服务器起不来。
    """
    out = ["[bans]"]
    for k, v in bans.items():
        out.append("\t%s = %s" % (k, v))
    return "\ufeff" + chr(10).join(out) + chr(10)   # 保留 BOM（游戏原文件带 BOM）


def check_rooms(rooms, states):
    if not isinstance(rooms, list) or not rooms:
        return None, "rooms 必须是非空数组"
    bad = [r for r in rooms if not isinstance(r, str) or not VALID_ROOM.match(r)]
    if bad:
        return None, "房间名不合法: %s" % bad[:3]
    unknown = [r for r in rooms if r not in states]
    if unknown:
        return None, "未知房间: %s" % unknown[:3]
    return rooms, ""


def check_ids(ids):
    if not isinstance(ids, list) or not ids:
        return None, "ids 必须是非空数组"
    out = [str(i).strip() for i in ids]
    bad = [i for i in out if not VALID_ID.match(i)]
    if bad:
        return None, "玩家 ID 不合法: %s" % bad[:3]
    return out, ""


MAX_BAN_TS = 2147483647  # BUG-015：WARNO 到期时间戳为有符号 int32，最大 2038-01-19


def clamp_ban_ts(ts):
    """将封禁到期时间戳钳制在 WARNO int32 上限内，防止溢出被当成已过期。"""
    val = int(ts)
    return MAX_BAN_TS if val > MAX_BAN_TS else val


def _clean_ban_entries(bans, now):
    """清洗单份封禁字典：剥离无效项/已过期项，并钳制 int32 溢出时间戳。"""
    cleaned = {}
    expired_pruned = 0
    clamped_overflow = 0
    for k, v in (bans or {}).items():
        pid = str(k).strip()
        if not pid or not VALID_ID.match(pid):
            continue
        try:
            ts = int(float(str(v).strip()))
        except Exception:
            continue
        if ts <= now:
            expired_pruned += 1
            continue
        if ts > MAX_BAN_TS:
            ts = MAX_BAN_TS
            clamped_overflow += 1
        cleaned[pid] = str(ts)
    return cleaned, expired_pruned, clamped_overflow


def op_ban(rooms, ids, hours, states):
    """把封禁写进每个房间的 banned_clients.ini。
    注意：这一步只负责"落盘"（重启后依然生效）。要"立刻生效"得另外发 RCON
    ban 命令 —— 客户端会两个一起做。"""
    now = int(time.time())
    end = clamp_ban_ts(now + int(round(float(hours) * 3600)))
    results = {}
    for room in rooms:
        d = settings_dir(room)
        if not d:
            results[room] = "找不到 settings 目录"
            continue
        path = os.path.join(d, "banned_clients.ini")
        try:
            with open(path, "r", encoding="utf-8-sig", errors="replace") as f:
                text = f.read()
        except FileNotFoundError:
            text = ""
        except Exception as e:
            results[room] = "读取失败: %s" % e
            continue
        bans, comments = parse_ban_file(text)
        bans, _exp, _clp = _clean_ban_entries(bans, now)
        for i in ids:
            bans[i] = str(end)
        bak_err = _backup_before_write(path)
        if bak_err:
            results[room] = bak_err
            continue
        ok, err = write_text_atomic(path, render_ban_file(bans, comments))
        results[room] = "ok" if ok else ("写入失败: " + err)
        if ok and room in states:
            states[room].dirty = True   # T5：写盘成功记脏，空房5分钟自动重启落盘
    return results, end


def op_ban_sync(rooms, add_ids=None, hours=24, remove_ids=None, states=None, merge_all=True, add_map=None):
    """多房封禁清洗与全量重写：
    - merge_all=True：读取所有目标房间的 banned_clients.ini，合法条目取最大到期时间合并，
      剥离注释/非法行/过期条目并钳制 int32 溢出，应用增删（含精确时间戳 add_map）后原子写回每个房间。
    - merge_all=False：每个房间各自独立读取清洗并应用增删，互不串房。
    """
    now = int(time.time())
    end = clamp_ban_ts(now + int(round(float(hours) * 3600))) if add_ids else 0
    add_list = [str(i) for i in (add_ids or [])]
    rem_set = {str(i) for i in (remove_ids or [])}
    extra_map = {}
    if isinstance(add_map, dict):
        for k, v in add_map.items():
            sk = str(k).strip()
            if not sk or not sk.isdigit() or sk in rem_set:
                continue
            try:
                ts = clamp_ban_ts(int(float(v)))
            except Exception:
                continue
            if ts > now:
                extra_map[sk] = ts
    states = states or {}

    expired_pruned = 0
    clamped_overflow = 0
    comments_stripped = 0
    per_room_bans = {}
    read_errors = {}

    for room in rooms:
        d = settings_dir(room)
        if not d:
            read_errors[room] = "找不到 settings 目录"
            continue
        path = os.path.join(d, "banned_clients.ini")
        try:
            with open(path, "r", encoding="utf-8-sig", errors="replace") as f:
                text = f.read()
        except FileNotFoundError:
            text = ""
        except Exception as e:
            read_errors[room] = "读取失败: %s" % e
            continue
        raw_bans, comments = parse_ban_file(text)
        comments_stripped += len(comments)
        cleaned, exp_n, clp_n = _clean_ban_entries(raw_bans, now)
        expired_pruned += exp_n
        clamped_overflow += clp_n
        per_room_bans[room] = cleaned

    results = dict(read_errors)
    total_bans = 0

    if merge_all:
        merged = {}
        for room in rooms:
            if room not in per_room_bans:
                continue
            for pid, ts_s in per_room_bans[room].items():
                ts = int(ts_s)
                if pid not in merged or ts > int(merged[pid]):
                    merged[pid] = str(ts)
        for pid in add_list:
            if pid not in merged or end > int(merged[pid]):
                merged[pid] = str(end)
        for pid, ts in extra_map.items():
            if pid not in merged or ts > int(merged[pid]):
                merged[pid] = str(ts)
        for pid in rem_set:
            merged.pop(pid, None)
        payload = render_ban_file(merged)
        total_bans = len(merged)
        for room in rooms:
            if room in read_errors:
                continue
            path = os.path.join(settings_dir(room), "banned_clients.ini")
            bak_err = _backup_before_write(path)
            if bak_err:
                results[room] = bak_err
                continue
            ok, err = write_text_atomic(path, payload)
            results[room] = "ok" if ok else ("写入失败: " + err)
            if ok and room in states:
                states[room].dirty = True
    else:
        seen_pids = set()
        for room in rooms:
            if room in read_errors:
                continue
            cur = dict(per_room_bans.get(room) or {})
            for pid in add_list:
                if pid not in cur or end > int(cur[pid]):
                    cur[pid] = str(end)
            for pid, ts in extra_map.items():
                if pid not in cur or ts > int(cur[pid]):
                    cur[pid] = str(ts)
            for pid in rem_set:
                cur.pop(pid, None)
            seen_pids.update(cur.keys())
            path = os.path.join(settings_dir(room), "banned_clients.ini")
            bak_err = _backup_before_write(path)
            if bak_err:
                results[room] = bak_err
                continue
            ok, err = write_text_atomic(path, render_ban_file(cur))
            results[room] = "ok" if ok else ("写入失败: " + err)
            if ok and room in states:
                states[room].dirty = True
        total_bans = len(seen_pids)

    return {
        "ok": all(v == "ok" for v in results.values()) if results else False,
        "total_bans": total_bans,
        "expired_pruned": expired_pruned,
        "clamped_overflow": clamped_overflow,
        "comments_stripped": comments_stripped,
        "end_timestamp": end,
        "merge_all": bool(merge_all),
        "add_map_applied": bool(extra_map),
        "results": results,
    }


def op_unban(rooms, ids, states):
    results = {}
    for room in rooms:
        d = settings_dir(room)
        if not d:
            results[room] = "找不到 settings 目录"
            continue
        path = os.path.join(d, "banned_clients.ini")
        try:
            with open(path, "r", encoding="utf-8-sig", errors="replace") as f:
                text = f.read()
        except FileNotFoundError:
            results[room] = "没有封禁文件"
            continue
        except Exception as e:
            results[room] = "读取失败: %s" % e
            continue
        bans, comments = parse_ban_file(text)
        hit = 0
        for i in ids:
            if i in bans:
                del bans[i]
                hit += 1
        if not hit:
            results[room] = "名单里没有这几个 ID"
            continue
        bak_err = _backup_before_write(path)
        if bak_err:
            results[room] = bak_err
            continue
        ok, err = write_text_atomic(path, render_ban_file(bans, comments))
        results[room] = "ok（删了 %d 条）" % hit if ok else ("写入失败: " + err)
        if ok and room in states:
            states[room].dirty = True   # T5：解封写盘同样记脏
    return results


def op_admins(room, entries, states):
    """整份替换 admins.ini。entries 形如 {"2249723": "spkbu"}。"""
    d = settings_dir(room)
    if not d:
        return {"ok": False, "error": "找不到 settings 目录"}
    lines = ["# WARNO 管理员权限说明",
             "# s = 更改服务器变量 | p = 更改玩家变量 | b = 封禁",
             "# k = 踢出 | u = 解封",
             "# 格式：玩家ID = 权限字母组合"]
    for pid in sorted(entries, key=lambda x: (len(str(x)), str(x))):
        rights = str(entries[pid]).strip()
        if not VALID_ID.match(str(pid)):
            return {"ok": False, "error": "玩家 ID 不合法: %s" % pid}
        if not VALID_RIGHTS.match(rights):
            return {"ok": False, "error": "权限字母不合法: %s（只能是 s p k b u 的组合）" % rights}
        lines.append("%s =%s" % (pid, rights))
    ok, err = write_text_atomic(os.path.join(d, "admins.ini"), chr(10).join(lines) + chr(10))
    return {"ok": ok, "error": err, "count": len(entries)}


def _clean_map_codes(codes):
    """校验并去重地图代号；返回 (codes, error)。"""
    if not isinstance(codes, list) or not codes:
        return None, "地图列表不能为空"
    out, bad = [], []
    for c in codes:
        if not isinstance(c, str):
            bad.append(repr(c))
            continue
        code = c.strip()
        if not VALID_MAP.match(code):
            bad.append(code or repr(c))
            continue
        if code not in out:
            out.append(code)
    if bad:
        return None, "地图代号不合法: %s" % bad[:3]
    if not out:
        return None, "地图列表不能为空"
    return out, ""


def op_maps(room, codes, states, expect=None, confirm_drop=False):
    """整份替换 maps.txt / maps.ini。改完必须重启房间才生效。

    BUG-042：写入前先读现有地图池文件，堵住"用界面里那份空/过期的池子
    覆盖服务器配置"的路：
      * 文件存在但读不出来 → 直接拒绝写（不能拿读不懂的配置去覆盖）；
      * expect 是前端打开页面时看到的列表，和文件不一致 → conflict；
      * 新列表会丢掉现有地图且没显式确认 → would_drop，让用户二次确认。
    """
    path, fname, _default_fmt = _resolve_maps_file(room)
    if not path:
        return {"ok": False, "error": "找不到 settings 目录"}
    new_codes, err = _clean_map_codes(codes)
    if err:
        return {"ok": False, "error": err}
    exists = os.path.exists(path)
    current = []
    write_fmt = "kv" if fname == "maps.ini" else "bare"
    if exists:
        current, read_err = read_maps_ini(room)
        if read_err:
            return {"ok": False, "code": "read_failed",
                    "maps_file": fname,
                    "error": "现有 %s 读取失败，为避免覆盖已拒绝写入：%s" % (fname, read_err)}
        try:
            with open(path, "r", encoding="utf-8-sig", errors="replace") as f:
                old_text = f.read()
            _old_codes, detected = _parse_maps_text(old_text)
            write_fmt = "kv" if (fname == "maps.ini" or detected == "kv") else "bare"
        except Exception:
            pass
    if expect is not None:
        if not isinstance(expect, list) or [str(x) for x in expect] != current:
            return {"ok": False, "code": "conflict",
                    "maps_file": fname,
                    "error": "服务器上的轮换池已经变了，请刷新后再保存",
                    "current": current}
    dropped = [c for c in current if c not in new_codes]
    # 只有带 expect 的调用方（网页端总会带）才启用丢图保护；桌面端等旧调用
    # 方不传 expect，保持原有的"整份替换"行为，免得升级采集器后旧客户端缩池失败。
    if dropped and not confirm_drop and expect is not None:
        return {"ok": False, "code": "would_drop",
                "maps_file": fname,
                "error": "新列表会移除现有 %d 张地图（%s），确认要覆盖请再次提交"
                         % (len(dropped), "、".join(dropped[:3])),
                "current": current, "dropped": dropped}
    if write_fmt == "kv":
        text = "".join("map = %s%s" % (c, chr(10)) for c in new_codes)
    else:
        text = "".join("%s%s" % (c, chr(10)) for c in new_codes)
    bak_err = _backup_before_write(path)
    if bak_err:
        return {"ok": False, "maps_file": fname, "error": bak_err}
    ok, err = write_text_atomic(path, text)
    if not ok:
        return {"ok": False, "maps_file": fname, "error": err}
    st = (states or {}).get(room)
    if st is not None:
        try:
            load_maps_ini(st, only_missing=False)
        except Exception:
            pass
    return {"ok": True, "error": "", "count": len(new_codes),
            "maps": new_codes, "previous": current, "dropped": dropped,
            "maps_file": fname,
            "created": not exists, "backup": (path + ".bak") if exists else ""}


VALID_VAR = re.compile(r"^[A-Za-z][A-Za-z0-9_]{1,40}$")

# 只读的 RCON 命令白名单 —— 这些不需要开 --allow-write 就能转发。
# 其它命令（kick / ban / setsvar ...）都必须显式开写模式，否则一律拒绝。
RCON_READONLY = ("display_all_clients",)


# 注：端口和口令用已有的 rcon_config(container) 取，不要另造一个。


def op_vars(room, entries, states):
    """把设置写回 variables.ini —— 让改动在服务器重启后依然有效。

    setsvar 只改运行时内存，重启就变回文件里的值。所以要让设置"永久生效"，
    必须把新值写进这个文件。

    ⚠ 值里绝对不能有换行 —— 否则就能往配置文件里注入任意行。这里直接拒绝。
    """
    d = settings_dir(room)
    if not d:
        return {"ok": False, "error": "找不到 settings 目录"}
    if not isinstance(entries, dict) or not entries:
        return {"ok": False, "error": "entries 不能为空"}
    clean = {}
    for k, v in entries.items():
        k = str(k).strip()
        v = str(v)
        if not VALID_VAR.match(k):
            return {"ok": False, "error": "变量名不合法: %s" % k}
        if ("\n" in v) or ("\r" in v):
            return {"ok": False, "error": "值里不能有换行: %s" % k}
        clean[k] = v.strip()
    for k, v in clean.items():
        limit_err = check_eugen_hard_limit(k, v)
        if limit_err:
            return {"ok": False, "error": limit_err}

    path = os.path.join(d, "variables.ini")
    try:
        with open(path, "r", encoding="utf-8", errors="replace") as f:
            lines = f.read().splitlines()
    except FileNotFoundError:
        lines = []
    except Exception as e:
        return {"ok": False, "error": "读取失败: %s" % e}

    done = set()
    out = []
    for line in lines:
        s = line.strip()
        if s and not s.startswith(("#", ";")) and "=" in s:
            key = s.split("=", 1)[0].strip()
            if key in clean:
                out.append("%s = %s" % (key, clean[key]))
                done.add(key)
                continue
        out.append(line)
    for k, v in clean.items():
        if k not in done:
            out.append("%s = %s" % (k, v))
    bak_err = _backup_before_write(path)
    if bak_err:
        return {"ok": False, "error": bak_err}
    ok, err = write_text_atomic(path, chr(10).join(out) + chr(10))
    return {"ok": ok, "error": err, "count": len(clean),
            "keys": sorted(clean.keys())}


def _serialize_variable_value(raw):
    """返回 (落盘文本, 是否自动加了外层双引号)。"""
    v = str(raw)
    if len(v) >= 2 and v[0] == '"' and v[-1] == '"':
        return v, False
    if "=" in v or v != v.strip() or '"' in v:
        return '"' + v.replace('"', '\\"') + '"', True
    return v, False


def render_variables_ini(entries):
    """把 [(key, value), ...] 渲染成 variables.ini 文本，返回 (text, auto_quoted_keys)。"""
    lines = []
    auto_quoted = []
    for k, v in entries:
        rendered, quoted = _serialize_variable_value(v)
        if quoted:
            auto_quoted.append(k)
        lines.append("%s = %s" % (k, rendered))
    return (chr(10).join(lines) + chr(10) if lines else ""), auto_quoted


def op_get_variables(room, states=None):
    """读取 variables.ini 原始条目（只读，不要求 --allow-write）。"""
    d = settings_dir(room)
    path = os.path.join(d, "variables.ini") if d else ""
    writable = bool(d) and os.access(d, os.W_OK)
    if not d:
        return {"ok": True, "exists": False, "entries": [], "sha256": "",
                "writable": False, "path": "", "mtime": None, "warnings": []}
    try:
        with open(path, "rb") as f:
            raw = f.read()
    except FileNotFoundError:
        return {"ok": True, "exists": False, "entries": [], "sha256": "",
                "writable": writable, "path": path, "mtime": None, "warnings": []}
    except Exception as e:
        return {"ok": False, "error": "读取 variables.ini 失败: %s" % e,
                "path": path, "exists": False, "entries": [], "sha256": "",
                "writable": writable, "mtime": None, "warnings": []}
    text = raw.decode("utf-8-sig", errors="replace")
    entries, warnings = _parse_variables_entries(text)
    try:
        mtime = os.path.getmtime(path)
    except OSError:
        mtime = None
    return {
        "ok": True,
        "exists": True,
        "entries": entries,
        "sha256": hashlib.sha256(raw).hexdigest(),
        "writable": writable,
        "path": path,
        "mtime": mtime,
        "warnings": warnings,
    }


def op_set_variables(room, entries, states, expected_sha256=None):
    """受控写入 variables.ini：严格防呆校验 + 乐观锁 + 自动备份 + 原子落盘。"""
    d = settings_dir(room)
    if not d:
        return {"ok": False, "error": "找不到 settings 目录"}
    if not isinstance(entries, list) or not entries:
        raise ValueError("entries 必须是非空数组")
    if len(entries) > 200:
        raise ValueError("entries 最多 200 项")

    clean_entries = []
    seen = set()
    known = set(KNOWN_SERVER_VARS)
    unknown_keys = []
    warnings = []

    for idx, item in enumerate(entries):
        if not isinstance(item, dict) or "key" not in item or "value" not in item:
            raise ValueError("entries[%d] 必须是含 key 和 value 的对象" % idx)
        k = item.get("key")
        if not isinstance(k, str) or not VALID_VARIABLE_KEY.match(k):
            raise ValueError("变量名不合法: %r" % (k,))
        if k in seen:
            raise ValueError("同一请求中出现重复变量名: %s" % k)
        seen.add(k)
        raw_v = item.get("value")
        v = "" if raw_v is None else str(raw_v)
        if ("\r" in v) or ("\n" in v) or ("\x00" in v):
            raise ValueError("变量值不能包含换行或空字符: %s" % k)
        if k == "ServerName" and ("[" in v or "]" in v):
            raise ValueError("ServerName 不能包含方括号 [ 或 ]")
        limit_err = check_eugen_hard_limit(k, v)
        if limit_err:
            raise ValueError(limit_err)
        clean_entries.append((k, v))
        if k not in known and k not in unknown_keys:
            unknown_keys.append(k)

    rendered, auto_quoted_keys = render_variables_ini(clean_entries)

    # 防呆提示：关闭轮换但本次没设置非空 Map
    val_map = dict(clean_entries)
    if str(val_map.get("MapRotationType", "")).strip() == "0":
        map_v = str(val_map.get("Map", "")).strip()
        if not map_v or map_v in ('""',):
            warnings.append("MapRotationType=0（关闭轮换）但未设置 Map，重启后房间初始地图可能为空")

    path = os.path.join(d, "variables.ini")
    try:
        with open(path, "rb") as f:
            old_raw = f.read()
        exists = True
        cur_sha = hashlib.sha256(old_raw).hexdigest()
    except FileNotFoundError:
        exists = False
        old_raw = b""
        cur_sha = ""
    except Exception as e:
        return {"ok": False, "error": "读取 variables.ini 失败: %s" % e}

    exp = "" if expected_sha256 is None else str(expected_sha256).strip()
    if exp and exp != cur_sha:
        return {
            "ok": False,
            "code": "conflict",
            "error": "variables.ini 已被其他操作修改，请刷新后重试",
            "current_sha256": cur_sha,
        }

    bak_name = ""
    if exists:
        try:
            bak_name = _backup_timestamp_rolling(path, keep_max=10)
        except Exception as e:
            return {"ok": False, "error": "备份 variables.ini 失败: %s" % e}

    ok, err = write_text_atomic(path, rendered)
    if not ok:
        return {"ok": False, "error": err or "写入 variables.ini 失败"}

    if exists:
        _cleanup_variable_backups(d, keep_max=10)

    new_sha = hashlib.sha256(rendered.encode("utf-8")).hexdigest()

    st = states.get(room) if isinstance(states, dict) else None
    if st is not None:
        try:
            # 仅更新 ini_settings 并补全缺失项，不覆盖当前运行中对局的 RCON 实时值
            load_settings_ini(st, only_missing=True)
        except Exception:
            pass

    audit_detail = {
        "from": "",
        "room": room,
        "count": len(clean_entries),
        "keys": [k for k, _v in clean_entries],
        "auto_quoted_keys": auto_quoted_keys,
        "unknown_keys": unknown_keys,
        "entries": {
            k: ("<redacted>" if k.lower() == "password" else v)
            for k, v in clean_entries
        },
    }
    try:
        audit("variables", audit_detail)
    except Exception:
        pass

    return {
        "ok": True,
        "action": "variables",
        "room": room,
        "path": path,
        "sha256": new_sha,
        "count": len(clean_entries),
        "auto_quoted_keys": auto_quoted_keys,
        "unknown_keys": unknown_keys,
        "warnings": warnings,
        "backup": bak_name,
        "note": "已写入 variables.ini，将在下次房间重启后持久生效",
    }


def op_bans(room):
    """读一个房间的封禁名单。"""
    d = settings_dir(room)
    if not d:
        return {"ok": False, "error": "找不到 settings 目录"}
    path = os.path.join(d, "banned_clients.ini")
    try:
        with open(path, "r", encoding="utf-8-sig", errors="replace") as f:
            text = f.read()
    except FileNotFoundError:
        return {"ok": True, "bans": {}, "path": path}
    except Exception as e:
        return {"ok": False, "error": "读取失败: %s" % e}
    bans, _comments = parse_ban_file(text)
    return {"ok": True, "bans": bans, "path": path}


_UPTIME_CACHE = {}


def read_rss_mb():
    """本进程 RSS（MB）；非 Linux 返回 -1.0。"""
    try:
        with open("/proc/self/status", encoding="utf-8") as f:
            for ln in f:
                if ln.startswith("VmRSS:"):
                    return int(ln.split()[1]) / 1024.0
    except Exception:
        pass
    return -1.0


def mem_selfcheck(states):
    """T7：RSS>120MB 主动 gc + 离线玩家裁剪到 100/房 + 记日志。"""
    rss = read_rss_mb()
    if rss < 0 or rss <= 120:
        return rss
    import gc
    gc.collect()
    for st in list(states.values()):
        with st.lock:
            off = [pid for pid, pp in st.players.items() if not pp.get("online")]
            for pid in off[:max(0, len(off) - 100)]:
                st.players.pop(pid, None)
    print("[agent] mem_selfcheck RSS=%.0fMB 超阈值，已 gc+裁剪离线玩家" % rss, flush=True)
    return read_rss_mb()


def start_mem_thread(states):
    def loop():
        while True:
            time.sleep(60)
            try:
                mem_selfcheck(states)
            except Exception as e:
                print("[agent] mem_selfcheck 异常: %r" % e, flush=True)
    threading.Thread(target=loop, daemon=True).start()


_RESTART_HISTORY = []
HEALTH = {"selfprobe_ok": True, "selfprobe_fails": 0}


def restart_allowed(now):
    """T7/自愈：每小时最多自愈重启 3 次，超了只告警不再重启。"""
    while _RESTART_HISTORY and now - _RESTART_HISTORY[0] > 3600:
        _RESTART_HISTORY.pop(0)
    if len(_RESTART_HISTORY) >= 3:
        return False
    _RESTART_HISTORY.append(now)
    return True


def start_health_thread(bind, port, states, use_tls=True):
    """T7/自愈：30s 自连自身端口做完整 TLS/HTTP 握手+GET /health（抓 accept 卡死）；
    连续 2 次失败→审计+自杀交 systemd 拉起；每小时≤3 次。"""
    import ssl as _ssl
    probe_host = "127.0.0.1" if bind in ("0.0.0.0", "", "::") else bind

    def loop():
        while True:
            time.sleep(30)
            ok = False
            try:
                req = ("GET /health HTTP/1.0" + chr(13) + chr(10) + "Host: warno" + chr(13) + chr(10) + chr(13) + chr(10)).encode()
                with socket.create_connection((probe_host, port), timeout=5) as raw:
                    raw.settimeout(5)
                    if use_tls:
                        ctx = _ssl.create_default_context()
                        ctx.check_hostname = False
                        ctx.verify_mode = _ssl.CERT_NONE
                        with ctx.wrap_socket(raw, server_hostname=probe_host) as tls:
                            tls.sendall(req)
                            ok = b"200" in tls.recv(400)
                    else:
                        raw.sendall(req)
                        ok = b"200" in raw.recv(400)
            except Exception:
                ok = False
            HEALTH["selfprobe_ok"] = ok
            if ok:
                HEALTH["selfprobe_fails"] = 0
                continue
            HEALTH["selfprobe_fails"] += 1
            if HEALTH["selfprobe_fails"] >= 2:
                audit("selfprobe_fail", {"fails": HEALTH["selfprobe_fails"], "port": port})
                if restart_allowed(time.time()):
                    print("[agent] 活体自检连续失败，自杀交 systemd 重启", flush=True)
                    os._exit(1)
                print("[agent] 活体自检失败但本小时自愈次数已达上限，仅告警", flush=True)
    threading.Thread(target=loop, daemon=True).start()


def log_online(st):
    """T6：日志事件驱动的在线集合（join/leave 配对，线程安全）。"""
    with st.lock:
        return {pid for pid, p in st.players.items() if p.get("online")}


def reconcile(st):
    """T6 + BUG-032：日志名单与 RCON 名单对账（连续两轮不一致才计数/记审计并自动纠偏）。

    2026-12-12 排查证实单轮差异均为 0.2s 级日志刷盘时间差，60s 内自愈；
    仅同一玩家连续两轮都在差异集合里，才视为真正漂移：记入 roster_mismatches，
    并把日志侧 online 状态自动对齐回 RCON 权威名单，彻底杜绝幽灵玩家或漏人长期残留。
    """
    with st.lock:
        if st.rcon_online is None:
            return []
        lo = {pid for pid, p in st.players.items() if p.get("online")}
        ro_map = {str(i): nm for i, nm in st.rcon_online}
        ro = set(ro_map.keys())
        diff = lo ^ ro
        prev = getattr(st, "_pending_mismatch", set())
        if not diff:
            st._pending_mismatch = set()
            return []
        confirmed = diff & prev
        st._pending_mismatch = set(diff)
        if not confirmed:
            return []
        log_only = sorted((lo - ro) & confirmed)
        rcon_only = sorted((ro - lo) & confirmed)
        now = time.time()
        for pid in log_only:
            p = st.players.get(pid)
            if p is not None:
                p["online"] = False
                p["ready"] = False
                p["left_at"] = now
        for pid in rcon_only:
            p = st.player(pid)
            p["online"] = True
            nm = ro_map.get(pid)
            if nm:
                if not p.get("original_name"):
                    p["original_name"] = nm
                if not p.get("name"):
                    p["name"] = nm
        # 已自动纠偏的 pid 移出待确认集合，避免下一轮重复计数
        st._pending_mismatch -= confirmed
        st.roster_mismatches += 1
    audit('roster_mismatch', {'room': st.container,
                              'log_only': log_only,
                              'rcon_only': rcon_only,
                              'healed': True})
    return sorted(confirmed)


def seed_roster(st):
    """首 poll 用 RCON 快照给日志名单播种，只跑一次。

    回扫窗口覆盖不到长局的 join/leave 事件，导致日志名单与 RCON 长期漂移。
    播种把日志名单同步到 RCON 快照；之后的漂移只反映事件跟踪本身。"""
    with st.lock:
        if st.roster_seeded or st.rcon_online is None:
            return False
        ro = {str(i): nm for i, nm in st.rcon_online}
        for pid, p in st.players.items():
            if pid in ro:
                p["online"] = True
                if ro[pid] and not p.get("name"):
                    p["name"] = ro[pid]
            elif p.get("online"):
                p["online"] = False
        for pid, nm in ro.items():
            if pid not in st.players:
                p = st.player(pid)
                p["online"] = True
                if nm:
                    p["name"] = nm
        st.roster_seeded = True
        return True


def container_uptime(container):
    """容器已运行秒数；docker inspect 结果缓存 30s，避免每秒 inspect。"""
    now = time.time()
    hit = _UPTIME_CACHE.get(container)
    if hit and now - hit[0] < 30:
        return hit[1]
    started = iso_to_epoch(container_info(container).get("started_at") or "")
    up = (now - started) if started else 0
    _UPTIME_CACHE[container] = (now, up)
    return up


def check_empty_restart(st, now, uptime_s, restart_fn):
    """T5：脏(封禁写盘待落盘)+空房满5分钟+容器启动>60s 才重启；有人绝不重启。

    总开关（POST /emptyrestart）关闭时只清计时，绝不重启。
    BUG-025（2026-11-25）：名单未知（rcon_online is None：还没点名成功过、
    或 RCON 失联）≠ 空房。此时不计时、不重启，计时清零，等拿到可靠名单
    后重新数满 5 分钟。宁可多等，不可误重启满员房间。
    """
    if not EMPTY_RESTART_ENABLED:
        with st.lock:
            st.empty_since = None
        return False
    with st.lock:
        if not st.dirty:
            st.empty_since = None
            return False
        if st.rcon_online is None:
            st.empty_since = None
            return False
        online = st.rcon_online
        if online:
            st.empty_since = None
            return False
        if st.empty_since is None:
            st.empty_since = now
            return False
        if now - st.empty_since < 300 or uptime_s < 60:
            return False
        st.dirty = False
        st.empty_since = None
    restart_fn(st.container)
    audit('empty_restart', {'room': st.container, 'empty_seconds': 300})
    return True


def op_restart(rooms, states):
    results = {}
    seen = set()
    for room in rooms:
        if room in seen:
            continue
        seen.add(room)
        try:
            out = _run(["docker", "restart", room], timeout=180)
            results[room] = "ok" if out.returncode == 0 else ("失败: " + (out.stderr or "")[-200:])
        except Exception as e:
            results[room] = "异常: %s" % e
        # BUG-037：重启成功后立刻把参数重置回 variables.ini，
        # 不用等日志里的 server_boot（万一日志没回放到就会一直残留旧值）。
        if results[room] == "ok":
            st = (states or {}).get(room)
            if st is not None:
                try:
                    with st.lock:
                        st.server["settings"] = {}
                        st.server["password_set"] = False
                        st.server["password_plain"] = ""
                    load_settings_ini(st, only_missing=False)
                    load_maps_ini(st, only_missing=False)   # BUG-042：重启后地图池同样对齐
                except Exception:
                    pass
    return results


# ============================================================
#  HTTP 接口
# ============================================================

class Handler(BaseHTTPRequestHandler):
    states = {}
    token = None
    server_version = "WarnoAgent/" + VERSION
    protocol_version = "HTTP/1.1"
    # BUG-029：每条连接的读写在空闲超过这个时限后报超时，标准库会记一行
    # 「Request timed out」并关掉连接、结束线程。不带 TLS 的连接同样生效。
    timeout = HTTP_IDLE_TIMEOUT
    # 关键：默认 wbufsize=0 时每个响应头发一次 TCP 包，会触发延迟确认，
    # 一次请求白白多花一个 RTT（实测从中国访问多 200ms）。缓冲起来一起发。
    wbufsize = 64 * 1024

    def log_message(self, fmt, *args):
        # 打印每条请求：如果从自己电脑访问时这里没动静，就是防火墙没放行
        try:
            print("[http] %s  %s" % (self.address_string(), fmt % args), flush=True)
        except Exception:
            pass

    _docker_cache = [0.0, None]

    @classmethod
    def _docker_ok(cls):
        """缓存 30 秒：健康检查要能一眼看出是不是 docker 本身不可用。"""
        now = time.time()
        if cls._docker_cache[1] is not None and now - cls._docker_cache[0] < 30:
            return cls._docker_cache[1]
        try:
            out = _run(["docker", "version", "--format", "{{.Server.Version}}"], timeout=10)
            val = (out.stdout or "").strip() or None
        except Exception:
            val = None
        cls._docker_cache = [now, val]
        return val

    def _auth(self):
        if not self.token:
            return True
        given = self.headers.get("X-Agent-Token")
        if not isinstance(given, str) or not given:
            return False
        # 安全加固：恒定时间比对，且不再接受 ?token= URL 参数避免令牌进日志
        return hmac.compare_digest(given, str(self.token))

    def _send(self, obj, code=200):
        body = json.dumps(obj, ensure_ascii=False, default=str).encode("utf-8")
        self.send_response(code)
        self.send_header("Content-Type", "application/json; charset=utf-8")
        self.send_header("Content-Length", str(len(body)))
        self.send_header("Cache-Control", "no-store")
        self.end_headers()
        self.wfile.write(body)

    def do_GET(self):
        from urllib.parse import urlparse, parse_qs
        u = urlparse(self.path)
        path = u.path.rstrip("/") or "/"
        q = parse_qs(u.query)

        if path == "/health":
            items = list(self.states.items())
            self._send({"ok": True, "agent": VERSION, "build": BUILD,
                        "docker": self._docker_ok(),
                        "rss_mb": round(read_rss_mb(), 1),
                        "selfprobe_ok": HEALTH["selfprobe_ok"],
                        "selfprobe_fails": HEALTH["selfprobe_fails"],
                        "roster_mismatches": sum(s.roster_mismatches for _n, s in items),
                        "containers": {n: {"lines": s.line_count,
                                           "log_ok": s.log_ok,
                                           "uptime_s": int(time.time() - s.started_at)}
                                       for n, s in items}})
            return
        if not self._auth():
            self._send({"ok": False, "error": "token 无效"}, 401)
            return

        want = q.get("container", [None])[0]

        if path == "/servers":
            self._send({"ok": True, "containers": list(self.states)})

        elif path == "/state":
            if want:
                st = self.states.get(want)
                if not st:
                    return self._send({"ok": False, "error": "未知容器 " + want}, 404)
                full = q.get("full", ["0"])[0].lower() not in ("0", "", "false", "no")
                return self._send(st.snapshot(full=full))
            # 不带 container 时只回轻量摘要：标签页列表每秒轮询用的就是这一份
            self._send({"ok": True, "agent_version": VERSION, "build": BUILD,
                        "containers": {n: s.summary()
                                       for n, s in list(self.states.items())}})

        elif path == "/events":
            since = int(q.get("since", ["0"])[0] or 0)
            merged, last = [], 0
            for n, st in list(self.states.items()):
                if want and n != want:
                    continue
                with st.lock:
                    merged.extend(e for e in st.events if e["seq"] > since)
                    last = max(last, st.event_seq)
            merged.sort(key=lambda e: e["at"])
            self._send({"ok": True, "events": merged, "last_seq": last})

        elif path == "/log":
            n_lines = int(q.get("lines", ["200"])[0] or 200)
            name = want or next(iter(list(self.states)), None)
            st = self.states.get(name)
            if not st:
                return self._send({"ok": False, "error": "未知容器"}, 404)
            with st.lock:
                lines = list(st.raw_lines)[-n_lines:]
            self._send({"ok": True, "container": name,
                        "count": len(lines), "lines": lines})

        elif path == "/debug":
            # 远程排障用：某个房间读不到日志时，把 docker 命令和返回内容放出来
            name = want or next(iter(list(self.states)), None)
            st = self.states.get(name)
            if not st:
                return self._send({"ok": False, "error": "未知容器"}, 404)
            with st.lock:
                tail_lines = list(st.raw_lines)[-25:]
            self._send({"ok": True, "container": name, "agent": VERSION, "build": BUILD,
                        "docker": self._docker_ok(),
                        "log_ok": st.log_ok, "lines_parsed": st.line_count,
                        "backfill": st.backfill_info, "tail": tail_lines})

        elif path == "/emptyrestart":
            # 空房自动重启总开关。内存即真相，落盘 empty_restart.json。
            self._send({"ok": True, "enabled": bool(EMPTY_RESTART_ENABLED),
                        "path": EMPTY_RESTART_PATH})

        elif path == "/maps":
            # BUG-042：直接读服务器落盘的 maps.txt / maps.ini，网页端打开页面时拿到的是
            # 真实轮换池（不再依赖"采集器有没有赶上开服日志"）。
            name = want or next(iter(list(self.states)), None)
            st = self.states.get(name)
            if not st:
                return self._send({"ok": False, "error": "未知容器"}, 404)
            _mpath, maps_fname, _mfmt = _resolve_maps_file(name)
            codes, err = read_maps_ini(name)
            if err:
                # 读不到文件时退回内存值（日志推导），并明确告知来源
                with st.lock:
                    codes = list(st.server.get("rotation") or [])
                    source = st.server.get("rotation_source") or "log"
                return self._send({"ok": True, "container": name, "agent": VERSION,
                                   "maps": codes, "source": source,
                                   "maps_file": maps_fname,
                                   "maps_ini_ok": False, "error": err})
            return self._send({"ok": True, "container": name, "agent": VERSION,
                               "maps": codes, "source": maps_fname,
                               "maps_file": maps_fname,
                               "maps_ini_ok": True, "error": ""})

        elif path == "/variables":
            # 只读：读取 variables.ini 原始条目（不要求 --allow-write）
            name = want or next(iter(list(self.states)), None)
            if not name or name not in self.states:
                return self._send({"ok": False, "error": "未知容器"}, 404)
            res = op_get_variables(name, self.states)
            res.setdefault("container", name)
            res.setdefault("agent", VERSION)
            return self._send(res, 200 if res.get("ok") else 500)

        elif path == "/deckguard":
            # 全房卡组保安配置。内存即真相：POST 改完会同步落盘 + 更新 states。
            cfg = {n: {"enabled": st.guard.get("enabled", False),
                       "banned": st.guard.get("banned", [])}
                   for n, st in list(self.states.items())}
            self._send({"ok": True, "config": cfg})

        elif path == "/states":
            # BUG-038 提速：一次请求返回本节点全部容器的详情 + 保安配置。
            # 网页服务端原先要 /servers + 每房 /state + /deckguard 串行十几次，
            # 这里压成 1 次（VPS1 的 10 房实测 < 5ms）。
            full = q.get("full", ["0"])[0].lower() not in ("0", "", "false", "no")
            items = list(self.states.items())
            cfg = {n: {"enabled": st.guard.get("enabled", False),
                       "banned": st.guard.get("banned", [])}
                   for n, st in items}
            self._send({
                "ok": True,
                "agent_version": VERSION,
                "build": BUILD,
                "containers": {n: st.snapshot(full=full) for n, st in items},
                "deckguard": {"ok": True, "config": cfg},
            })

        elif path in ("/", "/index.html"):
            # 浏览器面板已砍掉。这个服务只给客户端程序用 ——
            # 少一扇能被扫描器推开的门，也少一份要维护的 HTML。
            self._send({"ok": True, "agent": VERSION,
                        "note": "本接口仅供 WARNO 控制器客户端使用"})

        elif path == "/api":
            self._send({"ok": True, "agent": VERSION, "build": BUILD,
                        "endpoints": ["/  浏览器监控面板", "/health", "/servers",
                                      "/state[?container=名称][&full=1]",
                                      "/events?since=N", "/log?lines=N&container=名称",
                                      "/debug?container=名称", "/deckguard",
                                      "/emptyrestart"]})
        else:
            self._send({"ok": False, "error": "未知接口"}, 404)

    # ---------------- 写操作（默认关闭） ----------------
    def _drain_body(self):
        """丢弃请求体（有上限），让这次 HTTP 往善能干净收尾。"""
        try:
            n = int(self.headers.get("Content-Length") or 0)
        except ValueError:
            n = 0
        while n > 0:
            chunk = self.rfile.read(min(n, 65536))
            if not chunk:
                break
            n -= len(chunk)

    def do_POST(self):
        from urllib.parse import urlparse
        path = urlparse(self.path).path.rstrip("/") or "/"

        if not self._auth():
            return self._send({"ok": False, "error": "token 无效"}, 401)
        if not WRITE_ENABLED:
            # 先读完请求体再回绝：否则 Windows 客户端会收到连接被中止
            # （WinError 10053），而不是我们给的 403。
            self._drain_body()
            return self._send({"ok": False, "error":
                               "写操作没开。启动时加 --allow-write 才能用这些接口"}, 403)

        try:
            n = int(self.headers.get("Content-Length") or 0)
            if n < 0 or n > 2 * 1024 * 1024:
                return self._send({"ok": False, "error": "请求体过大（上限 2MB）"}, 413)
            body = json.loads(self.rfile.read(n).decode("utf-8")) if n else {}
            if not isinstance(body, dict):
                raise ValueError("请求体必须是 JSON 对象")
        except Exception as e:
            return self._send({"ok": False, "error": "请求体不是合法 JSON: %s" % e}, 400)

        who = self.address_string()
        states = self.states

        # ---- 封禁：写 10 个房间的 banned_clients.ini（重启后仍生效）----
        if path == "/ban":
            rooms, err = check_rooms(body.get("rooms"), states)
            if err:
                return self._send({"ok": False, "error": err}, 400)
            ids, err = check_ids(body.get("ids"))
            if err:
                return self._send({"ok": False, "error": err}, 400)
            try:
                hours = float(body.get("hours"))
            except Exception:
                return self._send({"ok": False, "error": "hours 必须是数字"}, 400)
            if not (0 < hours <= 1000000):
                return self._send({"ok": False, "error": "hours 超出范围(0, 1000000]"}, 400)
            results, end = op_ban(rooms, ids, hours, states)
            audit("ban", {"from": who, "rooms": rooms, "ids": ids,
                          "hours": hours, "end": end, "results": results})
            return self._send({"ok": True, "action": "ban", "end_timestamp": end,
                               "results": results})

        # ---- 解封 ----
        if path == "/unban":
            rooms, err = check_rooms(body.get("rooms"), states)
            if err:
                return self._send({"ok": False, "error": err}, 400)
            ids, err = check_ids(body.get("ids"))
            if err:
                return self._send({"ok": False, "error": err}, 400)
            results = op_unban(rooms, ids, states)
            audit("unban", {"from": who, "rooms": rooms, "ids": ids, "results": results})
            return self._send({"ok": True, "action": "unban", "results": results})

        # ---- 多房封禁清洗与全量合并重写 ----
        if path == "/ban-sync":
            rooms, err = check_rooms(body.get("rooms"), states)
            if err:
                return self._send({"ok": False, "error": err}, 400)
            raw_add = body.get("add_ids") or []
            raw_rem = body.get("remove_ids") or []
            add_ids = []
            if raw_add:
                add_ids, err = check_ids(raw_add)
                if err:
                    return self._send({"ok": False, "error": err}, 400)
            remove_ids = []
            if raw_rem:
                remove_ids, err = check_ids(raw_rem)
                if err:
                    return self._send({"ok": False, "error": err}, 400)
            try:
                hours = float(body.get("hours", 24))
            except Exception:
                return self._send({"ok": False, "error": "hours 必须是数字"}, 400)
            if not (0 < hours <= 1000000):
                return self._send({"ok": False, "error": "hours 超出范围(0, 1000000]"}, 400)
            merge_all = bool(body.get("merge_all", True))
            add_map = body.get("add_map") if isinstance(body.get("add_map"), dict) else None
            res = op_ban_sync(
                rooms, add_ids=add_ids, hours=hours,
                remove_ids=remove_ids, states=states, merge_all=merge_all, add_map=add_map,
            )
            audit("ban_sync", {"from": who, "rooms": rooms, "add_ids": add_ids,
                               "remove_ids": remove_ids, "hours": hours,
                               "merge_all": merge_all, "res": res})
            return self._send(dict(res, action="ban_sync"))

        # ---- 改管理员名单（整份替换）----
        if path == "/admins":
            room = body.get("room")
            if not isinstance(room, str) or room not in states:
                return self._send({"ok": False, "error": "room 未知"}, 400)
            entries = body.get("entries")
            if not isinstance(entries, dict):
                return self._send({"ok": False, "error": "entries 必须是对象"}, 400)
            res = op_admins(room, entries, states)
            audit("admins", {"from": who, "room": room, "entries": entries,
                             "result": res})
            return self._send({"ok": bool(res.get("ok")), "action": "admins",
                               "result": res, "note": "改完要重启房间才生效"},
                              200 if res.get("ok") else 400)

        # ---- 改地图轮换表（整份替换）----
        if path == "/maps":
            room = body.get("room")
            if not isinstance(room, str) or room not in states:
                return self._send({"ok": False, "error": "room 未知"}, 400)
            res = op_maps(room, body.get("maps"), states,
                          expect=body.get("expect"),
                          confirm_drop=bool(body.get("confirm_drop")))
            audit("maps", {"from": who, "room": room, "maps": body.get("maps"),
                           "expect": body.get("expect"),
                           "confirm_drop": bool(body.get("confirm_drop")),
                           "result": res})
            # 冲突/需要二次确认用 409，前端据此刷新并弹确认框
            code = 200 if res.get("ok") else (
                409 if res.get("code") in ("conflict", "would_drop") else 400)
            return self._send({"ok": bool(res.get("ok")), "action": "maps",
                               "result": res, "note": "改完要重启房间才生效"},
                              code)

        # ---- BUG-022 铁律：严禁通过采集器写 variables.ini，所有参数改走 RCON setsvar ----
        if path == "/vars":
            return self._send({"ok": False, "error": "安全红线(BUG-022)：已禁用写入 variables.ini，请改用 RCON setsvar"}, 410)

        # ---- 受控写入 variables.ini（需 --allow-write；独立权限 config_edit 在网页层控制） ----
        if path == "/variables":
            room = body.get("room")
            if room is None:
                room = body.get("container")
            if not isinstance(room, str) or room not in states:
                return self._send({"ok": False, "error": "room 未知"}, 400)
            try:
                res = op_set_variables(
                    room, body.get("entries"), states,
                    expected_sha256=body.get("expected_sha256"),
                )
            except (ValueError, TypeError) as e:
                return self._send({"ok": False, "error": str(e)}, 400)
            if res.get("ok"):
                res.setdefault("source", "agent")
            code = 200 if res.get("ok") else (
                409 if res.get("code") == "conflict" else 400)
            return self._send(res, code)

        # ---- 转发一条 RCON 命令 ----
        # 为什么要这个：程序本来是从客户端直连 RCON 的，一条命令要 3 个来回
        # （建连+认证+命令）。让采集器在服务器本地转发，只剩 1 个来回，
        # 而且 RCON 端口可以从公网关掉，扫描器就扫不到了。
        if path == "/rcon":
            room = body.get("container")
            cmd = body.get("command")
            if not isinstance(room, str) or room not in states:
                return self._send({"ok": False, "error": "container 未知"}, 400)
            if not isinstance(cmd, str) or not cmd.strip():
                return self._send({"ok": False, "error": "command 不能为空"}, 400)
            cmd = cmd.strip()
            if ("\n" in cmd) or ("\r" in cmd) or ("\x00" in cmd):
                return self._send({"ok": False, "error": "命令不能有换行或空字符"}, 400)
            head = cmd.split(" ", 1)[0].lower()
            max_len = 2048 if head == "setpvar" else 400
            if len(cmd) > max_len:
                return self._send({"ok": False, "error": "命令太长（上限 %d 字符）" % max_len}, 400)
            if head not in RCON_READONLY and not WRITE_ENABLED:
                return self._send({"ok": False, "error":
                                   "这条命令要改服务器状态，需要采集器以 --allow-write 启动。"
                                   "只读命令只有：%s" % ", ".join(RCON_READONLY)}, 403)
            cfg = rcon_config(room)
            if not cfg:
                return self._send({"ok": False, "error":
                                   "读不到这个容器的 RCON 端口或口令（已检查 Cmd/Entrypoint/Args/Env 中的 rcon_port 与 rcon_password）"}, 400)
            try:
                port, pw = cfg[0], cfg[1]
                host = cfg[2] if len(cfg) >= 3 else "127.0.0.1"
            except Exception:
                return self._send({"ok": False, "error": "RCON 配置格式不对"}, 500)
            reply = rcon_command(port, pw, cmd, host=host)
            if reply is None:
                return self._send({"ok": False, "error":
                                   "RCON 没响应（端口 %s 不通或口令不对）" % port}, 502)
            audit("rcon", {"from": who, "room": room, "command": cmd[:200]})
            return self._send({"ok": True, "action": "rcon", "container": room,
                               "command": cmd, "reply": reply})

        # ---- 读封禁名单 ----
        if path == "/bans":
            room = body.get("room")
            if not isinstance(room, str) or room not in states:
                return self._send({"ok": False, "error": "room 未知"}, 400)
            res = op_bans(room)
            return self._send(res, 200 if res.get("ok") else 400)

        # ---- 重启房间 ----
        if path == "/restart":
            rooms, err = check_rooms(body.get("rooms"), states)
            if err:
                return self._send({"ok": False, "error": err}, 400)
            results = op_restart(rooms, states)
            audit("restart", {"from": who, "rooms": rooms, "results": results})
            return self._send({"ok": True, "action": "restart", "results": results})

        # ---- 审计日志查询 ----
        if path == "/audit":
            n = int(body.get("lines") or 100)
            try:
                with open(AUDIT_PATH, "r", encoding="utf-8", errors="replace") as f:
                    rows = f.read().splitlines()[-max(1, min(n, 2000)):]
            except Exception:
                rows = []
            return self._send({"ok": True, "audit_path": AUDIT_PATH, "lines": rows})

        # ---- 每房卡组保安配置（整房替换 enabled+banned，落盘 deck_guard.json）----
        if path == "/deckguard":
            rooms, err = check_rooms([body.get("container")], states)
            if err:
                return self._send({"ok": False, "error": err}, 400)
            room = rooms[0]
            entry = {"enabled": body.get("enabled"), "banned": body.get("banned")}
            ok, verr = validate_guard_entry(entry, UNIT_NAMES)
            if not ok:
                return self._send({"ok": False, "error": verr}, 400)
            cfg = load_guard_cfg()          # 合并：只动这一房，其余房配置原样保留
            cfg[room] = entry
            saved, serr = save_guard_cfg(cfg)
            if not saved:
                return self._send({"ok": False, "error": "保存 deck_guard.json 失败: %s" % serr}, 500)
            states[room].guard = entry
            audit("deckguard", {"from": who, "room": room,
                                "enabled": entry["enabled"], "banned": entry["banned"]})
            return self._send({"ok": True, "action": "deckguard", "container": room})

        # ---- 空房自动重启总开关（落盘 empty_restart.json）----
        if path == "/emptyrestart":
            global EMPTY_RESTART_ENABLED
            if not isinstance(body.get("enabled"), bool):
                return self._send({"ok": False, "error": "enabled 必须是布尔"}, 400)
            ok, serr = save_empty_restart_cfg(body["enabled"])
            if not ok:
                return self._send({"ok": False,
                                   "error": "保存 empty_restart.json 失败: %s" % serr}, 500)
            EMPTY_RESTART_ENABLED = body["enabled"]
            audit("emptyrestart", {"from": who, "enabled": EMPTY_RESTART_ENABLED})
            return self._send({"ok": True, "action": "emptyrestart",
                               "enabled": EMPTY_RESTART_ENABLED})

        self._send({"ok": False, "error": "未知写接口。只有 /ban /unban /admins "
                                          "/maps /vars /restart /audit /deckguard /emptyrestart"}, 404)


class TLSThreadingHTTPServer(ThreadingHTTPServer):
    """TLS 握手放在每连接线程，绝不放在 accept 主循环。

    踩坑（2026-11-19 vps1 实测）：把监听 socket 直接 wrap_socket(server_side=True)
    会让 accept() 同步做 TLS 握手；任何一个 TCP 连上但不完成握手的连接（公网扫描器、
    半开连接）就把 accept 主循环永久卡死——旧长连接照常、新连接全部超时。
    这里监听 socket 保持明文，accept 只取裸 socket，握手在线程里做并带超时。
    """
    daemon_threads = True
    allow_reuse_address = True
    disable_nagle_algorithm = True
    ctx = None

    def handle_error(self, request, client_address):
        # BUG-033：对端直接断开/重置连接时不打印整段 Traceback，只记一行简短说明
        exc = sys.exc_info()[1]
        if isinstance(exc, (BrokenPipeError, ConnectionResetError, ConnectionAbortedError)):
            try:
                host = client_address[0] if client_address else "?"
                print("[http] %s  对端断开连接 (%s)" % (host, type(exc).__name__), flush=True)
            except Exception:
                pass
            return
        super().handle_error(request, client_address)

    def process_request_thread(self, request, client_address):
        if self.ctx is not None:
            try:
                request.settimeout(10)
                request = self.ctx.wrap_socket(request, server_side=True)
                # BUG-029：握手之后不能取消超时。握手时的 10 秒只管握手；
                # 之后换成「空闲时限」，不然断线的连接永远等不到结束。
                request.settimeout(Handler.timeout)
            except Exception:
                try:
                    request.close()
                except Exception:
                    pass
                return
        try:
            self.finish_request(request, client_address)
        except Exception:
            self.handle_error(request, client_address)
        finally:
            self.shutdown_request(request)


def serve(states, bind, port, token, cert="", key=""):
    Handler.states = states
    Handler.token = token
    try:
        srv = TLSThreadingHTTPServer((bind, port), Handler)
        if cert and key:
            # 自签证书 + 客户端指纹固定。不走 CA 体系，所以不用买域名、
            # 不用续期，客户端也不会弹任何警告。
            import ssl as _ssl
            ctx = _ssl.SSLContext(_ssl.PROTOCOL_TLS_SERVER)
            ctx.load_cert_chain(cert, key)
            ctx.minimum_version = _ssl.TLSVersion.TLSv1_2
            srv.ctx = ctx   # 握手在线程里做，见 TLSThreadingHTTPServer
            print("[agent] 已启用 HTTPS", flush=True)
    except OSError as e:
        print("", flush=True)
        print("  ✗ 端口 %d 起不来：%s" % (port, e), flush=True)
        print("    最常见原因：上一次的代理还在跑。处理方法：", flush=True)
        print("        pkill -f warno_agent.py      # 杀掉旧进程", flush=True)
        print("        ss -tlnp | grep %d           # 确认端口空了" % port, flush=True)
        print("    或者换个端口：--port %d" % (port + 1), flush=True)
        print("", flush=True)
        # 必须非 0 退出 —— 否则 systemd 会以为一切正常，然后无限重启
        sys.exit(2)
    print("[agent] HTTP 已启动: http://%s:%d/   (%d 个容器, token %s)"
          % (bind, port, len(states), "已启用" if token else "未启用"), flush=True)
    for n in list(states):
        print("        - %s" % n, flush=True)
    print("", flush=True)
    print("  【服务器本机测试】curl -s http://127.0.0.1:%d/health" % port, flush=True)
    print("  【从你自己电脑测试】把下面的 IP 换成服务器公网 IP：", flush=True)
    print("        curl.exe http://<服务器公网IP>:%d/health" % port, flush=True)
    print("  （从外网访问时，这条终端里会出现 [http] 开头的日志；没有就是防火墙没放行）",
          flush=True)
    print("", flush=True)
    start_mem_thread(states)
    start_health_thread(bind, port, states, use_tls=bool(cert and key))
    srv.serve_forever()


# ============================================================
#  本地自测：把日志文件喂给解析器
# ============================================================

def replay(path, quiet=False):
    st = State("(replay)")
    st.log_ok = True
    shown = 0
    with open(path, "r", encoding="utf-8", errors="replace") as f:
        for line in f:
            parse_line(st, line)
            if quiet:
                continue
            with st.lock:
                for ev in list(st.events):
                    if ev["seq"] > shown:
                        shown = ev["seq"]
                        print("  %-20s %s" % ("[" + ev["kind"] + "]", ev["text"]))

    print("\n================ 解析结果快照 ================")
    print(json.dumps(st.snapshot(full=True), ensure_ascii=False, indent=2, default=str))
    print("\n统计：读取 %d 行，产生 %d 个事件，识别到 %d 名玩家"
          % (st.line_count, st.event_seq, len(st.players)))
    return st


def main():
    ap = argparse.ArgumentParser(description="WARNO 日志代理（本地版）")
    ap.add_argument("--container", nargs="+",
                    help="要监听的 WARNO 容器名（房间）。不写则配合 --auto 自动发现")
    ap.add_argument("--auto", action="store_true",
                    help="自动发现所有 WARNO 容器并在新房间出现时自动挂上")
    ap.add_argument("--image", default="eugensystems/warno",
                    help="自动发现时的镜像过滤关键字，默认 eugensystems/warno")
    ap.add_argument("--port", type=int, default=int(os.environ.get("WARNO_AGENT_PORT", "27960")))
    ap.add_argument("--bind", default="0.0.0.0")
    ap.add_argument("--token", default=os.environ.get("WARNO_AGENT_TOKEN", ""),
                    help="访问口令；留空则不校验（仅建议内网测试用）")
    ap.add_argument("--cert", default=os.environ.get("WARNO_AGENT_CERT", ""),
                    help="TLS 证书路径。和 --key 一起给就启用 HTTPS")
    ap.add_argument("--key", default=os.environ.get("WARNO_AGENT_KEY", ""),
                    help="TLS 私钥路径")
    ap.add_argument("--allow-write", action="store_true",
                    help="打开写操作（封禁落盘/改管理员/改地图轮换/重启房间）。"
                         "不加这个参数时，所有写接口一律返回 403 —— 默认就是安全的")
    ap.add_argument("--tail", type=int, default=20000,
                    help="启动时回扫的历史行数，默认 20000（要覆盖到服务器启动块；"
                         "日志文件超过 200MB 时会强制走这个参数而不是 --since）")
    ap.add_argument("--replay", metavar="FILE", help="本地自测：直接解析日志文件，不连服务器")
    ap.add_argument("--quiet", action="store_true", help="自测时不打印每条事件")
    ap.add_argument("--serve", action="store_true", help="自测解析完后继续提供 HTTP 接口")
    args = ap.parse_args()

    global WRITE_ENABLED
    WRITE_ENABLED = bool(args.allow_write)
    if WRITE_ENABLED and not args.token:
        ap.error("打开写操作时 token 不能为空 —— 否则任何人都能改你的服务器")

    if args.replay:
        st = replay(args.replay, quiet=args.quiet)
        if args.serve:
            print("[agent] 自测模式：用解析好的数据提供 HTTP 接口")
            serve({st.container: st}, args.bind, args.port, args.token)
        return 0

    if not args.container and not args.auto:
        ap.error("必须指定 --container，或加 --auto 自动发现容器，或用 --replay 本地自测")

    states = {}
    for name in (args.container or []):
        st = State(name)
        states[name] = st
        threading.Thread(target=follow, args=(name, args.tail, st), daemon=True).start()

    # 逐房加载卡组保安配置（deck_guard.json）：条目校验通过才覆盖默认，
    # 元表/单位名缺失时强制全部 enabled=False 并告警。见 apply_guard_cfg。
    apply_guard_cfg(states)

    # 空房自动重启开关（empty_restart.json）：缺文件回 True，保持既有行为。
    global EMPTY_RESTART_ENABLED
    EMPTY_RESTART_ENABLED = load_empty_restart_cfg()

    if args.auto:
        threading.Thread(target=supervise,
                         args=(states, args.image, args.tail), daemon=True).start()

    if args.cert and args.key:
        # 把指纹打出来 —— 客户端第一次连接时要核对它
        try:
            import hashlib as _h
            with open(args.cert, "rb") as f:
                der = f.read()
            # .pem 是 base64 包着的 DER，这里直接算整个文件的指纹对不上，
            # 所以统一用"对端证书的 DER"来算 —— 和客户端 getpeercert(binary_form) 一致
            import ssl as _ssl
            pem = _ssl.PEM_cert_to_DER_cert(
                der.decode("utf-8", "replace"))
            fp = _h.sha256(pem).hexdigest().upper()
            print("", flush=True)
            print("  ┌─ 证书指纹（客户端要填这个）─────────────────", flush=True)
            print("  │ " + ":".join(fp[i:i + 2] for i in range(0, len(fp), 2)), flush=True)
            print("  └────────────────────────────────────────────", flush=True)
            print("", flush=True)
        except Exception as e:
            print("[agent] 算证书指纹失败：%s" % e, flush=True)
    try:
        serve(states, args.bind, args.port, args.token, args.cert, args.key)
    except KeyboardInterrupt:
        print("\n[agent] 已停止")
    return 0


if __name__ == "__main__":
    sys.exit(main())
