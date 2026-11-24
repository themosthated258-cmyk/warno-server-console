# -*- coding: utf-8 -*-
"""WARNO 控制器 2.0 后台。

PySide6 桌面壳（desktop/）通过本机 127.0.0.1 的 HTTP 调这里的 Api。

结构：
  Controller  —— 站点/房间/玩家缓存、后台轮询线程、RCON/采集器动作、本地审计、图片 LRU。
                 （空房自动重启已在 P1 移到采集器里做，这里不再计时。）
  Api         —— 桌面端可调用的公开方法，全部返回 JSON-serializable 的 dict/list。
  _Handler    —— 本机 HTTP 壳，只认 POST /api/<方法名>。

安全红线（与 brief 一致）：
  * STRAT/未知师绝不回推；complexTail/emptied 降级不推。
  * 半自动保安默认全关；空房重启默认关。
  * 生产站点（vps1）回推/重启由前端二次确认（写明房间与后果）。
  * RCON 密码不落审计/日志明文。
  * 审计写失败显式返回错误，不静默。
"""

import base64
import copy
import getpass
import json
import os
import re
import sys
import threading
import time
import uuid
from collections import OrderedDict
from concurrent.futures import ThreadPoolExecutor
from urllib.parse import urlparse

import guardcore
from rcon import RconClient, RconError, parse_client_list, is_ok
from agent_client import AgentClient, AgentError

# ---------------------------------------------------------------------------
#  路径：打包后资源在 _internal（sys._MEIPASS），可写数据放在 exe 旁边。
# ---------------------------------------------------------------------------
FROZEN = getattr(sys, "frozen", False)
if FROZEN:
    RES_DIR = sys._MEIPASS                       # web/ meta/ 只读资源
    BASE_DIR = os.path.dirname(sys.executable)   # config/审计/保安配置 可写
else:
    RES_DIR = os.path.dirname(os.path.abspath(__file__))
    BASE_DIR = RES_DIR

META_DIR = os.path.join(RES_DIR, "meta")

# 正式版自带数据：exe 旁 data/（units/divisions/nations），其他服主开箱即用；
# 开发态回落到本机解析器目录。
if FROZEN:
    DEFAULT_DATA_DIR = os.path.join(BASE_DIR, "data")
else:
    # 卡组解析器 2026-11-22 整理时搬进了「服务器」文件夹
    DEFAULT_DATA_DIR = os.path.join(os.path.dirname(os.path.dirname(RES_DIR)),
                                    "WARNO卡组解析器", "WARNO本地卡组解析器", "img")


def resolve_data_dir(configured):
    """卡图目录：配置的路径里没有 units 就依次试 exe 旁 data、源码默认目录。

    2026-11-24：config.json 写死的旧路径被搬走后，卡组窗口的单位图和师徽全空，且不报错。"""
    for cand in (configured, os.path.join(BASE_DIR, "data"), DEFAULT_DATA_DIR):
        if cand and os.path.isdir(os.path.join(cand, "units")):
            return cand
    return configured or DEFAULT_DATA_DIR

CAT = {"Logistic": "后勤", "Infantry": "步兵", "Art": "火炮", "Tanks": "坦克",
       "Recons": "侦察", "DCA": "防空", "Helis": "直升机", "Planes": "飞机"}
ORDER = ["Logistic", "Infantry", "Art", "Tanks", "Recons", "DCA", "Helis", "Planes"]

IMG_CACHE_MAX = 200       # 图片 LRU 容量（张）
LOG_LINES = 300           # 突发补拉行数（发现漏行时下一轮拉这么多）
LOG_LINES_FAST = 80       # 2026-11-24 止血：平时每轮只拉 80 行（原来每房每秒 300 行，10 房≈半兆/秒，跨洲链路被带宽拖慢）
POLL_PERIOD_S = 0.5       # 2026-11-24 止血：当前站点轮询周期 1.0 → 0.5 秒
SIDE_SITE_POLL_S = 1.0    # 非当前站点只给仪表盘看人数。2026-11-25：5 → 1 秒（一次摘要只有几 KB），
                         # 这样采集器的名单一旦改成日志驱动，另一台 VPS 的人数 1 秒多就能跟上
BAN_MAX_TS = 2147480000   # 封禁到期时间戳上限（int32，≈2038-01-19）；超过会溢出，"永久"封禁等于没封
BACKFILL_LINES = 4000     # 首轮每房回扫行数（≈2小时，覆盖进房时设的卡组；dis刷屏下300行只够10分钟）

# 版本握手（2026-11-25）：采集器在每份摘要里自报 agent_version，桌面端据此明说，不静默。
MIN_AGENT_VERSION = "0.1.7"   # 低于它：有功能用不了
REC_AGENT_VERSION = "0.1.8"   # 低于它：能用，但该升（0.1.7 及更早：拿不到名单时可能误重启空房）


def _ver_tuple(text):
    """'0.1.10' -> (0, 1, 10)。看不懂的一律当最新，不乱报警。"""
    parts = []
    for piece in re.split(r"[.\-+]", str(text or "")):
        if piece.isdigit():
            parts.append(int(piece))
        else:
            break
    while parts and parts[-1] == 0:      # '1.2' 与 '1.2.0' 是同一版（(1, 2) 在 Python 里小于 (1, 2, 0)）
        parts.pop()
    return tuple(parts) if parts else (1 << 30,)
RCON_POLL_S = 60          # 纯 RCON 站点轮询间隔
RUNLOG = os.environ.get("WARNO_RUNLOG") == "1"   # 启动新版.cmd 打开：告警与名单变化写进 data/运行日志.txt


def runlog(text):
    if RUNLOG:
        sys.stderr.write("[%s] %s\n" % (time.strftime("%H:%M:%S"), text))
        sys.stderr.flush()


def _now():
    return time.time()


def _safe_audit_text(text):
    text = re.sub(r'(?i)(\bsetsvar\s+Password\b\s+)[^\r\n]+',
                  r'\1<redacted>', text or '')
    return re.sub(r'(?i)(\bPassword\b\s*(?:=|:)\s*)[^\r\n]+',
                  r'\1<redacted>', text)


def _atomic_write(path, text):
    tmp = path + ".tmp"
    with open(tmp, "w", encoding="utf-8", newline="\n") as f:
        f.write(text)
    os.replace(tmp, path)


def _load_json(path, default=None):
    try:
        with open(path, encoding="utf-8") as f:
            return json.load(f)
    except (FileNotFoundError, ValueError):
        return default


# ---------------------------------------------------------------------------
#  站点/房间辅助（语义抄自稳定版 config.py）
# ---------------------------------------------------------------------------
def use_agent(site):
    return bool((site.get("agent_url") or "").strip())


def site_host(site):
    u = urlparse(site.get("agent_url") or "")
    return u.hostname or ""


def site_rcon_host(site):
    return ((site.get("rcon_host") or "").strip()
            or (site.get("host") or "").strip()
            or site_host(site))


def rcon_port_for(site, container):
    rooms = site.get("rooms") or {}
    if container in rooms:
        try:
            return int(rooms[container])
        except (TypeError, ValueError):
            pass
    if not use_agent(site):
        return int(site.get("port") or 20000)
    digits = ""
    for ch in reversed(container):
        if ch.isdigit():
            digits = ch + digits
        else:
            break
    n = int(digits) if digits else 1
    return int(site.get("port_base") or 19999) + n


def room_key_of(container):
    """warno-server3 -> '3'；纯 RCON 房间名原样。"""
    m = re.search(r"(\d+)$", container or "")
    return m.group(1) if m else (container or "")


def ban_scope_rooms(room_keys, current_room, scope):
    """封禁范围映射：'all' -> 该站点全部房间；'room' -> 当前房。"""
    if scope == "all":
        return list(room_keys)
    return [current_room] if current_room in room_keys else []


def clamp_ban_hours(hours, now=None):
    """封禁小时数钳到 int32 时间戳以内。

    2026-11-24 止血：界面「永久」= 999999 小时 ≈ 114 年，到期时间戳 ≈ 5.4e9，
    超过 int32 上限 2147483647。服务器和 banned_clients.ini 都按 32 位存，溢出后
    等于"已过期"——这就是"封了没用"。现网文件里最大的值是 1949237xxx（≈2031），
    说明服务器自己从不写超过 2038 的值。"""
    try:
        h = float(hours)
    except (TypeError, ValueError):
        return 0
    if h != h or h <= 0:
        return 0
    now = _now() if now is None else now
    max_h = int((BAN_MAX_TS - now) // 3600)
    return int(min(h, max_h)) if h >= 1 else h


def is_production(site):
    tag = ((site.get("name") or "") + " " + (site.get("id") or "")).lower()
    return "vps1" in tag


# ---------------------------------------------------------------------------
#  日志增量解析（纯函数，便于测试）
# ---------------------------------------------------------------------------
RX_JOIN = re.compile(r"Client added in session \(EugNetId : (?P<id>\d+),")
RX_PROP = re.compile(r"Setting initial player property (?P<key>\w+) "
                     r"with value (?P<val>.*?) \(mms id (?P<id>\d+)\)")
RX_CVAR = re.compile(r'Client (?P<id>\d+) variable (?P<key>\w+) set to "?(?P<val>.*?)"?$')
RX_LEAVE = re.compile(r"Disconnecting client (?P<id>\d+) with IP")


def parse_log_line(line):
    """把一行原始日志解析成事件 dict；无关行返回 None。"""
    line = (line or "").rstrip("\r\n")
    if not line.strip():
        return None
    m = RX_CVAR.search(line)
    if m:
        return {"kind": "cvar", "id": m.group("id"),
                "key": m.group("key"), "val": m.group("val")}
    m = RX_PROP.search(line)
    if m:
        return {"kind": "prop", "id": m.group("id"),
                "key": m.group("key"), "val": m.group("val")}
    m = RX_JOIN.search(line)
    if m:
        return {"kind": "join", "id": m.group("id")}
    m = RX_LEAVE.search(line)
    if m:
        return {"kind": "leave", "id": m.group("id")}
    return None


def roster_snapshot_at(state):
    """采集器名单是 RCON 快照时返回快照时刻；名单本身就是日志驱动（实时）时返回 0。"""
    if (state or {}).get("online_source") != "rcon":
        return 0.0
    try:
        return float(state.get("rcon_at") or 0)
    except (TypeError, ValueError):
        return 0.0


def joined_after(p, snap_at):
    """快照之后进来的、且之后没再走。"""
    j = p.get("join_at", 0)
    return bool(snap_at) and j > snap_at and j > p.get("leave_at", 0)


def left_after(p, snap_at):
    """快照之后走掉的、且之后没再进。"""
    lv = p.get("leave_at", 0)
    return bool(snap_at) and lv > snap_at and lv >= p.get("join_at", 0)


# ---- BUG-024：进/出时间按房间记 ----
# 玩家档案按站点存（一个玩家在 14 个房间里是同一条），但「在不在某个房间」
# 只跟那个房间的进/出事件有关。旧写法全站共用一组 join_at/leave_at，
# 换房后旧房间的快照会把他拉回去。

def _room_rec(p, rk):
    return p.setdefault("rooms_seen", {}).setdefault(rk, {"join": 0.0, "leave": 0.0})


def _latest_join(p):
    """所有房间里最新的那次进房：返回 (时间, 房间)；从没记录过进房返回 (0, None)。"""
    best_t, best_rk = 0.0, None
    for rk, rec in (p.get("rooms_seen") or {}).items():
        if rec.get("join", 0.0) > best_t:
            best_t, best_rk = rec["join"], rk
    return best_t, best_rk


def _recompute_presence(p):
    """人在哪、在不在线，只由各房间最新的进房事件决定 —— 与事件处理顺序无关。"""
    _, rk = _latest_join(p)
    if rk is None:
        return                      # 没有任何进房记录：维持事件本身写的结果
    rec = p["rooms_seen"][rk]
    p["room"] = rk
    p["online"] = rec.get("leave", 0.0) < rec.get("join", 0.0)


def _snapshot_sees_here(p, rk, snap_at):
    """房间 rk 在 snap_at 的快照里有这个人时，这条快照现在还算不算数。"""
    rec = (p.get("rooms_seen") or {}).get(rk) or {}
    if rec.get("join", 0.0) > snap_at and rec["join"] > rec.get("leave", 0.0):
        return True                 # 快照之后又进了本房，没走
    if rec.get("leave", 0.0) > snap_at and rec["leave"] >= rec.get("join", 0.0):
        return False                # 快照之后离开了本房
    best_t, best_rk = _latest_join(p)
    return not (best_rk not in (None, rk) and best_t > snap_at)    # 快照之后进了别的房


class LogCursor:
    """按 (at, line) 去重的增量游标。/log 每次回最近 N 行，靠它只吃新行。"""

    def __init__(self):
        self.at = 0.0
        self.seen = OrderedDict()

    def fresh(self, lines):
        out = []
        for item in lines or []:
            at = float(item.get("at") or 0)
            line = item.get("line") or ""
            if at < self.at:
                continue
            key = (at, line)
            if key in self.seen:
                continue
            self.seen[key] = True
            if len(self.seen) > 6000:
                self.seen.popitem(last=False)
            if at > self.at:
                self.at = at
            out.append(item)
        return out


# ---------------------------------------------------------------------------
#  本地审计（追加 jsonl；写失败显式返回错误）
# ---------------------------------------------------------------------------
class AuditLog:
    def __init__(self, path, user=None):
        self.path = path
        self.user = user or getpass.getuser()
        self._lock = threading.Lock()

    def append(self, site, room, action, target, params, result):
        rec = {"ts": round(_now(), 3), "user": self.user, "site": site,
               "room": room, "action": action, "target": target,
               "params": params, "result": result}
        try:
            with self._lock:
                with open(self.path, "a", encoding="utf-8", newline="\n") as f:
                    f.write(json.dumps(rec, ensure_ascii=False) + "\n")
            return True, ""
        except Exception as e:
            return False, "审计写入失败: %s" % e

    def writable(self):
        """探测审计文件能不能写（不真正落记录）。失败返回 (False, 原因)。"""
        try:
            with self._lock:
                with open(self.path, "a", encoding="utf-8"):
                    pass
            return True, ""
        except Exception as e:
            return False, "审计写入失败: %s" % e

    def list(self, filter=None, limit=500):
        filter = filter or {}
        out = []
        try:
            with open(self.path, encoding="utf-8") as f:
                for line in f:
                    line = line.strip()
                    if not line:
                        continue
                    try:
                        rec = json.loads(line)
                    except ValueError:
                        continue
                    if filter.get("site") and rec.get("site") != filter["site"]:
                        continue
                    if filter.get("room") and str(rec.get("room")) != str(filter["room"]):
                        continue
                    if filter.get("action") and rec.get("action") != filter["action"]:
                        continue
                    q = (filter.get("q") or "").lower()
                    if q and q not in json.dumps(rec, ensure_ascii=False).lower():
                        continue
                    out.append(rec)
        except FileNotFoundError:
            return []
        out.reverse()
        return out[:limit]

    def page(self, filter=None, offset=0, limit=100):
        items = self.list(filter, limit=100000)
        offset = max(0, int(offset))
        limit = max(1, min(200, int(limit)))
        return {"items": items[offset:offset + limit], "total": len(items),
                "offset": offset, "limit": limit}


# ---------------------------------------------------------------------------
#  回推门禁（guard_decision 之上再加 last_pushed 防循环）
# ---------------------------------------------------------------------------
def push_gate(result, meta, last_pushed_code=None):
    """返回 (decision, reason)。decision=='push' 才允许发 RCON。"""
    decision = guardcore.guard_decision(result, meta)
    if result.get("modded"):
        return "skip_strat", "Mod 卡组结构未知，绝不回推"
    reasons = {
        "skip_invalid": "卡组码无效，跳过",
        "noop": "没有禁卡，无需处理",
        "skip_strat": "STRAT/未知师，绝不回推",
        "degrade_complex": "尾部含未解码附加段，降级不推",
        "degrade_emptied": "删完就空了，降级不推",
        "push": "",
    }
    reason = reasons.get(decision, decision)
    if decision == "push" and last_pushed_code and result.get("newCode") == last_pushed_code:
        return "noop", "与上次回推相同，防循环跳过"
    return decision, reason


# ---------------------------------------------------------------------------
#  图片 LRU（data_dir 文件 -> dataURI）
# ---------------------------------------------------------------------------
class ImageCache:
    def __init__(self, data_dir, maxsize=IMG_CACHE_MAX):
        self.data_dir = data_dir
        self.maxsize = maxsize
        self._cache = OrderedDict()
        self._lock = threading.Lock()

    def _path(self, kind, key):
        sub = {"unit": "units", "div": "divisions", "nation": "nations"}.get(kind)
        if not sub:
            return None
        return os.path.join(self.data_dir, sub, "%s.jpg" % key)

    def get(self, kind, key):
        if key is None or key == "":
            return None
        ck = (kind, str(key))
        with self._lock:
            if ck in self._cache:
                self._cache.move_to_end(ck)
                return self._cache[ck]
        path = self._path(kind, key)
        uri = None
        try:
            if path and os.path.isfile(path):
                with open(path, "rb") as f:
                    uri = "data:image/jpeg;base64," + base64.b64encode(f.read()).decode()
        except OSError:
            uri = None
        with self._lock:
            self._cache[ck] = uri
            self._cache.move_to_end(ck)
            while len(self._cache) > self.maxsize:
                self._cache.popitem(last=False)
        return uri


# ---------------------------------------------------------------------------
#  控制器主体
# ---------------------------------------------------------------------------
class Controller:
    def __init__(self, base_dir=None, res_dir=None, start_threads=True):
        self.base_dir = base_dir or BASE_DIR
        self.res_dir = res_dir or RES_DIR
        self.meta_dir = os.path.join(self.res_dir, "meta")
        self.config_path = os.path.join(self.base_dir, "config.json")
        self.lock = threading.RLock()
        self._stop = threading.Event()

        self.config = self._load_config()
        self.site_list = self._flatten_sites(self.config)
        self.site_id = self.site_list[0]["id"] if self.site_list else None

        self.div_meta = guardcore.load_meta(os.path.join(self.meta_dir, "divisions_meta.json"))
        self.unit_names = guardcore.load_unit_names(os.path.join(self.meta_dir, "unit_names.json"))
        self.div_packs = _load_json(os.path.join(self.meta_dir, "div_packs.json"), {}) or {}
        self.unit_desc = _load_json(os.path.join(self.meta_dir, "unit_desc.json"), {}) or {}
        self.unit_prices = _load_json(os.path.join(self.meta_dir, "unit_prices.json"), {}) or {}
        self.map_names = {}
        for base in (resolve_data_dir(self.config.get("data_dir")), self.meta_dir):
            maps = _load_json(os.path.join(base, "maps.json"), []) or []
            if maps:
                self.map_names = {m.get("code"): m.get("zh") or m.get("name") or ""
                                  for m in maps}
                break
        # unit_names 是 id->str；guard_filter 的 units 参要 id->{name}，这里两份都备着
        self.units_obj = {int(k): {"name": v} for k, v in self.unit_names.items()}

        self.images = ImageCache(resolve_data_dir(self.config.get("data_dir")))
        self.data_dir = self.config.get("data_dir") or DEFAULT_DATA_DIR   # 地图库等非图片数据：不兜底
        self.audit = AuditLog(os.path.join(self.base_dir, "audit.jsonl"))

        self.guard_path = os.path.join(self.base_dir, "guard_config.json")
        self.guard_cfg = {}
        self.empty_path = os.path.join(self.base_dir, "empty_restart.json")
        self.empty_cfg = {"enabled": True}

        # 缓存与运行态
        self.cache = {}          # site_id -> {rooms:{}, players:{}, ts, alerts:[]}
        self.cursors = {}        # (site_id, room_key) -> LogCursor
        self.last_pushed = {}    # (site_id, pid) -> code
        self.guard_seq = {}      # (site_id, pid) -> 已处理的 deck_seq
        self._rcon = {}          # (site_id, room_key) -> RconClient
        self._agent = {}         # site_id -> AgentClient（摘要）
        self._room_agent = {}    # (site_id, room_key) -> AgentClient（房间日志）
        self._last_rcon_poll = {}
        self._executor = ThreadPoolExecutor(max_workers=24)   # 10 房 × (状态+日志) 一波发完；原 6 线程要排两波
        self._log_req = {}       # (site_id, room_key) -> 本轮请求的日志行数
        self._log_want = {}      # (site_id, room_key) -> 下一轮要拉的行数（自适应）
        self._side_poll_at = {}  # site_id -> 上次轮询非当前站点的时间

        for s in self.site_list:
            self.cache[s["id"]] = {"rooms": {}, "players": {}, "ts": 0, "alerts": []}

        if start_threads:
            self._threads = [
                threading.Thread(target=self._poll_loop, name="poll", daemon=True),
            ]
            for t in self._threads:
                t.start()

    # ---------- 配置 ----------
    def _load_config(self):
        path = self.config_path
        cfg = _load_json(path)
        if cfg is None:
            cfg = {"groups": []}
            cfg.setdefault("data_dir", DEFAULT_DATA_DIR)
            try:
                _atomic_write(path, json.dumps(cfg, ensure_ascii=False, indent=2))
            except OSError:
                pass
        if not cfg.get("data_dir"):
            cfg["data_dir"] = DEFAULT_DATA_DIR
        return cfg

    @staticmethod
    def _flatten_sites(cfg):
        out = []
        for g in cfg.get("groups", []):
            for s in g.get("servers", []):
                out.append(s)
        return out

    def _commit_config(self, cfg):
        _atomic_write(self.config_path,
                      json.dumps(cfg, ensure_ascii=False, indent=2) + "\n")
        self.config = cfg
        self.site_list = self._flatten_sites(cfg)
        for s in self.site_list:
            self.cache.setdefault(s["id"], {"rooms": {}, "players": {},
                                            "ts": 0, "alerts": []})

    @staticmethod
    def _validate_site(site):
        if not isinstance(site, dict):
            return "服务器配置必须是对象"
        if not re.fullmatch(r"[A-Za-z0-9_-]+", str(site.get("id") or "")):
            return "服务器 id 只能包含字母、数字、下划线和连字符"
        try:
            port = int(site.get("port") or 20000)
            if not 1 <= port <= 65535:
                return "RCON 端口必须在 1-65535 之间"
        except (TypeError, ValueError):
            return "RCON 端口必须是数字"
        agent_url = (site.get("agent_url") or "").strip()
        if agent_url:
            parsed = urlparse(agent_url)
            if parsed.scheme not in ("http", "https") or not parsed.hostname:
                return "采集器地址只允许有效的 http/https URL"
        elif not site_rcon_host(site):
            return "纯 RCON 服务器必须填写主机"
        return ""

    def save_group(self, group):
        if not isinstance(group, dict):
            return {"ok": False, "error": "分组配置必须是对象"}
        gid = str(group.get("id") or ("g" + uuid.uuid4().hex[:10]))
        name = (group.get("name") or "").strip()
        if not re.fullmatch(r"[A-Za-z0-9_-]+", gid) or not name:
            return {"ok": False, "error": "分组 id 或名称不合法"}
        cfg = copy.deepcopy(self.config)
        for existing in cfg.get("groups", []):
            if existing.get("id") == gid:
                existing["name"] = name
                break
        else:
            cfg.setdefault("groups", []).append({"id": gid, "name": name, "servers": []})
        try:
            self._commit_config(cfg)
        except Exception as e:
            return {"ok": False, "error": "配置保存失败: %s" % e}
        return {"ok": True, "id": gid}

    def delete_group(self, group_id):
        cfg = copy.deepcopy(self.config)
        removed = [g for g in cfg.get("groups", []) if g.get("id") == group_id]
        if not removed:
            return {"ok": False, "error": "未知分组"}
        removed_sites = [s["id"] for g in removed for s in g.get("servers", [])]
        cfg["groups"] = [g for g in cfg.get("groups", []) if g.get("id") != group_id]
        try:
            self._commit_config(cfg)
        except Exception as e:
            return {"ok": False, "error": "配置保存失败: %s" % e}
        for sid in removed_sites:
            self._close_site_connections(sid)
            self.cache.pop(sid, None)
        if self.site_id in removed_sites:
            self.site_id = self.site_list[0]["id"] if self.site_list else None
        return {"ok": True}

    def save_site(self, group_id, site):
        error = self._validate_site(site)
        if error:
            return {"ok": False, "error": error}
        cfg = copy.deepcopy(self.config)
        group = next((g for g in cfg.get("groups", [])
                      if g.get("id") == group_id), None)
        if group is None:
            return {"ok": False, "error": "目标分组不存在"}
        incoming = copy.deepcopy(site)
        incoming["port"] = int(incoming.get("port") or 20000)
        sid = incoming["id"]
        existing = self.site(sid)
        if existing:
            merged = copy.deepcopy(existing)
            merged.update(incoming)
            for key in ("rcon_password", "agent_token"):
                if not incoming.get(key):
                    merged[key] = existing.get(key, "")
            incoming = merged
        for g in cfg.get("groups", []):
            g["servers"] = [s for s in g.get("servers", []) if s.get("id") != sid]
        group.setdefault("servers", []).append(incoming)
        try:
            self._commit_config(cfg)
        except Exception as e:
            return {"ok": False, "error": "配置保存失败: %s" % e}
        return {"ok": True, "id": sid}

    def delete_site(self, site_id):
        if not self.site(site_id):
            return {"ok": False, "error": "未知站点"}
        cfg = copy.deepcopy(self.config)
        for g in cfg.get("groups", []):
            g["servers"] = [s for s in g.get("servers", []) if s.get("id") != site_id]
        try:
            self._commit_config(cfg)
        except Exception as e:
            return {"ok": False, "error": "配置保存失败: %s" % e}
        self._close_site_connections(site_id)
        self.cache.pop(site_id, None)
        if self.site_id == site_id:
            self.site_id = self.site_list[0]["id"] if self.site_list else None
        return {"ok": True, "current": self.site_id}

    def test_site(self, site):
        existing = self.site((site or {}).get("id")) if isinstance(site, dict) else None
        if existing:
            merged = copy.deepcopy(existing)
            merged.update(site)
            for key in ("rcon_password", "agent_token"):
                if not site.get(key):
                    merged[key] = existing.get(key, "")
            site = merged
        error = self._validate_site(site)
        if error:
            return {"ok": False, "error": error}
        client = None
        try:
            if use_agent(site):
                client = AgentClient(site.get("agent_url"), site.get("agent_token"),
                                     timeout=10,
                                     fingerprint=site.get("agent_fingerprint", ""))
                health = client.health()
                count = len(health.get("containers") or {})
                return {"ok": bool(health.get("ok")), "room_count": count,
                        "message": "采集器连接成功，发现 %d 个房间" % count}
            client = RconClient(site_rcon_host(site), int(site.get("port") or 20000),
                                site.get("rcon_password"), keepalive=False)
            client.ping()
            return {"ok": True, "message": "RCON 连接成功"}
        except Exception as e:
            return {"ok": False, "error": str(e)}
        finally:
            if client is not None:
                client.close()

    def _close_site_connections(self, site_id):
        for key in [k for k in self._rcon if k[0] == site_id]:
            client = self._rcon.pop(key)
            try:
                client.close()
            except Exception:
                pass
        for key in [k for k in self._room_agent if k[0] == site_id]:
            client = self._room_agent.pop(key)
            try:
                client.close()
            except Exception:
                pass
        client = self._agent.pop(site_id, None)
        if client is not None:
            try:
                client.close()
            except Exception:
                pass

    def reconnect_site(self, site_id):
        if not self.site(site_id):
            return {"ok": False, "error": "未知站点"}
        self._close_site_connections(site_id)
        self._last_rcon_poll.pop(site_id, None)
        return {"ok": True}

    def site(self, site_id=None):
        sid = site_id or self.site_id
        for s in self.site_list:
            if s["id"] == sid:
                return s
        return None

    def _alert(self, site_id, msg):
        with self.lock:
            alerts = self.cache.setdefault(site_id, {"rooms": {}, "players": {},
                                                    "ts": 0, "alerts": []})["alerts"]
            if alerts and alerts[-1]["msg"] == msg and _now() - alerts[-1]["ts"] < 30:
                return
            alerts.append({"ts": round(_now(), 3), "msg": msg})
            del alerts[:-20]
        runlog("[告警] %s %s" % (site_id, msg))

    def _check_agent_version(self, sid, containers):
        """版本握手：采集器自报的版本过低就在仪表盘上明说。每次运行、每个站点只提醒一次。"""
        try:
            info = next(iter((containers or {}).values())) or {}
            version = str(info.get("agent_version") or "")
        except (AttributeError, StopIteration, TypeError):
            return
        if sid in self.cache:
            with self.lock:
                self.cache[sid]["agent_version"] = version
        have = _ver_tuple(version)
        if not version or have >= _ver_tuple(REC_AGENT_VERSION):
            return
        if have < _ver_tuple(MIN_AGENT_VERSION):
            msg = "采集器版本过旧（%s，最低要 %s）：部分功能不可用，请升级服务器上的采集器" % (
                version, MIN_AGENT_VERSION)
        else:
            msg = "采集器是 %s，建议升级到 %s：旧版在拿不到人数名单时可能误重启空房" % (
                version, REC_AGENT_VERSION)
        seen = self.__dict__.setdefault("_agent_notice", {}).setdefault(sid, set())
        if version in seen:
            return
        seen.add(version)
        self._alert(sid, msg)

    # ---------- 客户端 ----------
    def _agent_for(self, site_id):
        s = self.site(site_id)
        if not s or not use_agent(s):
            return None
        with self.lock:
            c = self._agent.get(site_id)
            if c is None:
                c = AgentClient(s.get("agent_url"), s.get("agent_token"),
                                timeout=10, fingerprint=s.get("agent_fingerprint", ""))
                self._agent[site_id] = c
            return c

    def _room_agent_for(self, site_id, room_key, container):
        s = self.site(site_id)
        if not s or not use_agent(s):
            return None
        key = (site_id, room_key)
        with self.lock:
            c = self._room_agent.get(key)
            if c is None:
                c = AgentClient(s.get("agent_url"), s.get("agent_token"),
                                timeout=10, fingerprint=s.get("agent_fingerprint", ""))
                self._room_agent[key] = c
            return c

    RCON_FEED_MAX = 500

    def _feed_add(self, site_id, room_key, source, cmd, reply, error):
        lock = self.__dict__.setdefault("_feed_lock", threading.Lock())
        with lock:
            feed = self.__dict__.setdefault("_rcon_feed", [])
            seq = self.__dict__.get("_feed_seq", 0) + 1
            self._feed_seq = seq
            feed.append({"seq": seq, "ts": round(_now(), 3), "site": site_id,
                         "room": str(room_key), "source": source, "cmd": cmd,
                         "reply": None if reply is None else str(reply),
                         "error": error or "",
                         "ok": (reply is not None) and is_ok(reply)})
            del feed[:-self.RCON_FEED_MAX]

    def rcon_feed(self, since=0, limit=200):
        """当前站点、seq > since 的界面动作指令（新的在后）。"""
        try:
            since = int(since or 0)
        except (TypeError, ValueError):
            since = 0
        lock = self.__dict__.setdefault("_feed_lock", threading.Lock())
        with lock:
            feed = list(self.__dict__.get("_rcon_feed", []))
            last = self.__dict__.get("_feed_seq", 0)
        items = [e for e in feed if e["seq"] > since and e["site"] == self.site_id]
        return {"ok": True, "items": items[-max(1, int(limit)):], "last": last}

    def _traced(self, site_id, room_key, container, source):
        """界面动作专用：拿到的 RCON 客户端会把指令记进指令流。"""
        inner = self._rcon_for(site_id, room_key, container)
        return _TracedRcon(inner, lambda src, cmd, reply, err, _s=site_id, _r=room_key:
                           self._feed_add(_s, _r, src, cmd, reply, err), source)

    def _rcon_for(self, site_id, room_key, container):
        s = self.site(site_id)
        if not s:
            return None
        if container and use_agent(s):
            a = self._room_agent_for(site_id, room_key, container)
            if a is not None:
                return _AgentRcon(a, container)
        key = (site_id, room_key)
        with self.lock:
            c = self._rcon.get(key)
            if c is None:
                host = site_rcon_host(s)
                port = rcon_port_for(s, container) if container else int(s.get("port") or 20000)
                c = RconClient(host, port, s.get("rcon_password"), keepalive=True)
                self._rcon[key] = c
            return c

    # ---------- 轮询 ----------
    def _poll_loop(self):
        while not self._stop.is_set():
            t0 = _now()
            try:
                self.poll_once()
            except Exception as e:
                self._alert(self.site_id, "轮询异常: %s" % e)
            dt = _now() - t0
            self._stop.wait(max(0.05, POLL_PERIOD_S - dt))

    def poll_once(self):
        for s in list(self.site_list):
            sid = s["id"]
            try:
                if use_agent(s):
                    if sid == self.site_id:
                        self._poll_agent(sid, s)
                    elif _now() - self._side_poll_at.get(sid, 0) >= SIDE_SITE_POLL_S:
                        self._side_poll_at[sid] = _now()
                        self._poll_agent_summary(sid, s)
                else:
                    self._poll_rcon(sid, s)
            except Exception as e:
                self._alert(sid, "站点轮询失败: %s" % e)

    def _summary_rooms(self, containers):
        rooms = {}
        for name, c in (containers or {}).items():
            rk = room_key_of(name)
            running = bool(c.get("container_running", True))
            rooms[rk] = {
                "room": rk, "container": name,
                "name": c.get("server_name") or ("房间 %s" % rk),
                "online": c.get("online_count", 0),
                "max": 20,
                "phase": c.get("game_phase_label") or ("等待玩家" if running else "容器未运行"),
                "map": c.get("map") or "",
                "map_zh": self.map_names.get(c.get("map"), ""),
                "uptime": c.get("uptime_s"),
                "running": running,
                "present": bool(c.get("container_present", True)),
            }
        return rooms

    def _poll_agent_summary(self, sid, s):
        agent = self._agent_for(sid)
        containers = agent.summary()
        rooms_meta = self._summary_rooms(containers)
        self._check_agent_version(sid, containers)
        with self.lock:
            cache = self.cache[sid]
            cache["rooms"] = rooms_meta
            cache["ts"] = round(_now(), 3)
        try:
            result = agent.deckguard()
            self.guard_cfg[sid] = {
                room_key_of(container): entry
                for container, entry in (result.get("config") or {}).items()}
        except Exception as e:
            self._alert(sid, "保安配置读取失败: %s" % e)

    def _poll_agent(self, sid, s):
        agent = self._agent_for(sid)
        try:
            containers = agent.summary()
        except Exception as e:
            self._alert(sid, "采集器连接失败: %s" % e)
            return
        rooms_meta = self._summary_rooms(containers)
        self._check_agent_version(sid, containers)
        # 并行拉每个房间的在线名单 + 增量日志。
        # 2026-11-24 止血：状态与日志拆成两个独立请求同时发（日志走单独一条连接），
        # 原来同一条连接上串行两个来回，再加 6 线程排两波，一轮要 4~5 个 RTT。
        tasks = list(rooms_meta.items())

        def fetch_state(item):
            rk, meta = item
            ra = self._room_agent_for(sid, rk, meta["container"])
            try:
                return ra.room(meta["container"])
            except Exception as e:
                self._alert(sid, "%s 号房状态拉取失败: %s" % (rk, e))
                return None

        def fetch_log(item):
            rk, meta = item
            # 日志单独一条连接（键名加 #log），和状态请求互不排队
            ra = self._room_agent_for(sid, str(rk) + "#log", meta["container"])
            if (sid, rk) not in self.cursors:
                n = BACKFILL_LINES
            else:
                n = self._log_want.get((sid, rk), LOG_LINES_FAST)
            self._log_req[(sid, rk)] = n
            try:
                return ra.raw_log(meta["container"], lines=n).get("lines", [])
            except Exception as e:
                self._alert(sid, "%s 号房日志拉取失败: %s" % (rk, e))
                return []

        state_futs = [self._executor.submit(fetch_state, t) for t in tasks]
        log_futs = [self._executor.submit(fetch_log, t) for t in tasks]
        results = []
        for (rk, meta), sf, lf in zip(tasks, state_futs, log_futs):
            results.append((rk, meta, sf.result(), lf.result()))
        with self.lock:
            cache = self.cache[sid]
            cache["rooms"] = rooms_meta
            for rk, meta, state, lines in results:
                self._ingest_room(sid, rk, meta, state, lines)
            # 容器没在跑 / 状态拉不到的房间，里面的人一律置离线。
            # 不然崩溃的房间会一直挂着死亡前的在线名单（房间明明没了，界面显示 2 人在线）。
            down = {rk for rk, meta in rooms_meta.items() if not meta.get("running", True)}
            down |= {rk for rk, meta, state, lines in results if state is None}
            for p in cache["players"].values():
                if p.get("room") in down:
                    p["online"] = False
            # 仪表盘人数和玩家表用同一份名单（采集器摘要里的人数是 RCON 快照，最多晚 60 秒）
            counts = {}
            for p in cache["players"].values():
                if p.get("online"):
                    counts[p.get("room")] = counts.get(p.get("room"), 0) + 1
            for rk, meta in rooms_meta.items():
                meta["online"] = counts.get(rk, 0)
            cache["ts"] = round(_now(), 3)
            if RUNLOG:
                self._runlog_roster(sid, results, cache["players"])

    def _runlog_roster(self, sid, results, players):
        """名单有变化才写一行：采集器给了谁、程序算出了谁（BUG-020 排查用）。"""
        seen = self.__dict__.setdefault("_roster_sig", {})
        for rk, meta, state, lines in results:
            if state is None:
                agent_ids, src, age = None, "拉取失败", "-"
            else:
                agent_ids = sorted(str(p.get("id")) for p in state.get("online_players", []))
                src = state.get("online_source") or "?"
                at = roster_snapshot_at(state)
                age = "%ds前" % int(_now() - at) if at else "-"
            mine = sorted(pid for pid, p in players.items()
                          if p.get("online") and p.get("room") == rk)
            sig = (tuple(agent_ids) if agent_ids is not None else None, tuple(mine))
            if seen.get((sid, rk)) == sig:
                continue
            seen[(sid, rk)] = sig
            if not agent_ids and not mine and (sid, rk) not in self.__dict__.setdefault("_roster_seen_busy", set()):
                continue
            self._roster_seen_busy.add((sid, rk))
            names = {pid: (players.get(pid) or {}).get("name") or pid for pid in mine}
            runlog("[名单] %s %s号房 采集器=%s(%s, 点名%s) 程序算出=%d人 %s" % (
                sid, rk, "失败" if agent_ids is None else "%d人" % len(agent_ids), src, age,
                len(mine), "、".join("%s(%s)" % (names[pid], pid) for pid in mine)))

    def _poll_rcon(self, sid, s):
        last = self._last_rcon_poll.get(sid, 0)
        if _now() - last < RCON_POLL_S and self.cache[sid]["rooms"]:
            return
        self._last_rcon_poll[sid] = _now()
        name = (s.get("name") or "").strip() or site_rcon_host(s) or "服务器"
        rk = name
        rc = self._rcon_for(sid, rk, None)
        try:
            players = parse_client_list(rc.command("display_all_clients"))
        except Exception as e:
            self._alert(sid, "RCON 连接失败: %s" % e)
            return
        with self.lock:
            cache = self.cache[sid]
            cache["rooms"] = {rk: {"room": rk, "container": None, "name": name,
                                   "online": len(players), "max": 20,
                                   "phase": "纯 RCON", "map": None, "uptime": None}}
            plist = {}
            for pid, pname in players:
                plist[pid] = {"id": pid, "name": pname, "room": rk, "online": True,
                              "level": None, "elo": None, "ready": None,
                              "coal": None, "div": None, "divzh": None,
                              "n": None, "hits": None, "code": None}
            cache["players"] = plist
            cache["ts"] = round(_now(), 3)

    def _adapt_log_window(self, sid, rk, lines, fresh):
        """自适应日志行数：这一轮拉满且全是新行 = 中间可能漏了行（开局刷屏），下一轮多拉；否则回到少拉。"""
        want = getattr(self, "_log_want", None)
        if want is None:            # 测试用的裸控制器没有这两张表
            return
        req = getattr(self, "_log_req", {}).get((sid, rk), 0)
        full_and_new = bool(lines) and req and len(lines) >= req and len(fresh) == len(lines)
        want[(sid, rk)] = LOG_LINES if full_and_new else LOG_LINES_FAST

    def _ingest_room(self, sid, rk, meta, state, lines):
        """合并采集器在线名单 + 增量日志（调用方已持锁）。

        2026-11-24：采集器 0.1.7 的在线名单来自 RCON，而 RCON 为了不刷屏降成了
        60 秒问一次（P1 Task 6「dis 降频」），原计划影子期后切成日志驱动，一直没切。
        结果是：新进的人最多要等 60 秒才进名单，走掉的人最多挂 60 秒。
        这里用日志里的进/出事件补实时性：只要事件发生在采集器最后一次 RCON
        快照（rcon_at）之后，就以事件为准；下一次 RCON 快照到来时自然对齐。"""
        cache = self.cache[sid]
        players = cache["players"]
        # 1) 增量日志 -> 持久玩家档案（卡组码/准备/改名等）
        cursor = self.cursors.setdefault((sid, rk), LogCursor())
        fresh = cursor.fresh(lines)
        self._adapt_log_window(sid, rk, lines, fresh)
        for item in fresh:
            ev = parse_log_line(item.get("line"))
            if not ev:
                continue
            pid = ev["id"]
            p = players.get(pid)
            if p is None:
                p = {"id": pid, "name": None, "room": rk, "online": False,
                     "level": None, "elo": None, "ready": None, "side": None,
                     "code": None, "div": None, "deck_seq": 0}
                players[pid] = p
            p["room"] = rk
            kind = ev["kind"]
            at = float(item.get("at") or 0)
            rec = _room_rec(p, rk)
            if kind == "join":
                p["online"] = True
                p["join_at"] = max(at, p.get("join_at", 0))
                rec["join"] = max(at, rec["join"])
            elif kind == "leave":
                p["online"] = False
                p["leave_at"] = max(at, p.get("leave_at", 0))
                rec["leave"] = max(at, rec["leave"])
            elif kind == "prop":
                if ev["key"] == "PlayerName":
                    p["name"] = ev["val"]
                elif ev["key"] == "PlayerLevel":
                    p["level"] = _to_int(ev["val"])
                elif ev["key"] == "PlayerElo":
                    p["elo"] = _to_int(ev["val"])
            elif kind == "cvar":
                key = ev["key"]
                if key == "PlayerName":
                    p["name"] = ev["val"]
                elif key == "PlayerReady":
                    p["ready"] = (ev["val"] == "1")
                elif key == "PlayerAlliance":
                    if at >= p.get("side_at", 0):
                        p["side"] = ev["val"]
                        p["side_at"] = at
                elif key == "PlayerDeckContent":
                    # 单调锁：只允许时间戳更新的卡组码覆盖，防乱序/重复批次的旧码盖新码
                    if ev["val"] and at >= p.get("deck_at", 0) and ev["val"] != p.get("code"):
                        p["code"] = ev["val"]
                        p["deck_at"] = at
                        p["deck_seq"] = p.get("deck_seq", 0) + 1
                        self._apply_deck(p)
            # 任何事件处理完都按「最新那次进房」校正一次：迟到的旧房事件改不了他现在的房间
            _recompute_presence(p)
        # 2) 采集器名单覆盖 online/name/level/elo/ready；比名单更新的进/出事件优先
        if state:
            snap_at = roster_snapshot_at(state)
            online_ids = set()
            for op in state.get("online_players", []):
                pid = str(op.get("id"))
                online_ids.add(pid)
                p = players.get(pid)
                if p is None:
                    p = {"id": pid, "name": None, "room": rk, "online": True,
                         "level": None, "elo": None, "ready": None, "side": None,
                         "code": None, "div": None, "deck_seq": 0}
                    players[pid] = p
                if not snap_at:
                    # 名单本身就是日志驱动（实时）：名单说了算
                    p["room"] = rk
                    p["online"] = not left_after(p, snap_at)
                elif _snapshot_sees_here(p, rk, snap_at):
                    # RCON 快照只能证明「snap_at 那一刻他在本房」，不能改写之后的事件
                    rec = _room_rec(p, rk)
                    rec["join"] = max(rec["join"], snap_at)
                if op.get("name"):
                    p["name"] = op["name"]
                if op.get("level") is not None:
                    p["level"] = op["level"]
                if op.get("elo") is not None:
                    p["elo"] = op["elo"]
                if op.get("ready") is not None:
                    p["ready"] = op["ready"]
                if op.get("steam64"):
                    p["steam_id"] = str(op["steam64"])
            # 名单里没有的：除非是在名单快照之后才进来的，否则标记离线
            for pid, p in players.items():
                if pid in online_ids:
                    continue
                if not snap_at:
                    if p.get("room") == rk:
                        p["online"] = joined_after(p, snap_at)
                    continue
                rec = (p.get("rooms_seen") or {}).get(rk)
                if not rec or not rec.get("join"):
                    continue                # 本房没有他的进房记录，这条名单管不着他
                best_t, best_rk = _latest_join(p)
                if best_rk != rk or best_t > snap_at:
                    continue                # 快照之后他进了别的房 / 才进本房
                rec["leave"] = max(rec.get("leave", 0.0), snap_at)   # 快照证明他已不在本房
            if snap_at:
                for p in players.values():
                    _recompute_presence(p)
        # 3) 重算阵营/禁卡命中（依赖当前保安名单）
        banned = self._banned_ids(sid, rk)
        for p in players.values():
            if p.get("room") == rk:
                self._apply_deck(p, banned)

    def _apply_deck(self, p, banned=None):
        code = p.get("code")
        if not code:
            p["div"] = None
            p["coal"] = None
            p["divzh"] = None
            p["n"] = None
            p["hits"] = None
            return
        try:
            d = guardcore.parse_deck(code)
        except Exception:
            p["div"] = None
            p["coal"] = None
            p["divzh"] = None
            p["n"] = None
            p["hits"] = None
            return
        div = d["division"]
        p["div"] = div
        m = self.div_meta.get(div) if not d.get("modded") else None
        coal = m.get("coal") if m else None
        p["coal"] = str(coal) if coal in (0, 1) else "?"
        dp = self.div_packs.get(str(div)) or {}
        p["divzh"] = dp.get("zh") or dp.get("name") or ("师%d" % div)
        p["n"] = len(d["cards"])
        if banned is None:
            banned = self._banned_ids(p.get("_site") or self.site_id, p.get("room"))
        p["hits"] = sum(1 for c in d["cards"]
                        if c["uid"] in banned or (c["tid"] and c["tid"] in banned))

    def _banned_ids(self, sid, rk):
        cfg = self.guard_cfg.get(sid, {}).get(str(rk), {})
        return {int(b["id"]) for b in cfg.get("banned", []) if isinstance(b.get("id"), int)}

    def _do_push(self, sid, rk, pid, name, old_code, result, action):
        """执行回推：先确保审计可写（失败则不推），再发 RCON，最后落审计。"""
        new_code = result.get("newCode")
        removed = result.get("removedCount", 0)
        kept = result.get("keptCount", 0)
        params = {"removed": removed, "kept": kept, "old_len": len(old_code or "")}
        # 审计写失败显式拒绝（fail-closed），不静默
        probe_ok, probe_err = self.audit.writable()
        if not probe_ok:
            return False, probe_err
        rc = self._traced(sid, rk, self.cache[sid]["rooms"].get(rk, {}).get("container"),
                          "推送合规卡组")
        try:
            reply = rc.set_player(pid, "PlayerDeckContent", new_code)
        except Exception as e:
            self.audit.append(sid, rk, action, str(pid), params, "error: %s" % e)
            return False, "RCON 失败: %s" % e
        ok = is_ok(reply)
        self.last_pushed[(sid, pid)] = new_code
        with self.lock:
            p = self.cache[sid]["players"].get(str(pid))
            if p is not None:
                p["code"] = new_code
                p["deck_seq"] = p.get("deck_seq", 0) + 1
                self._apply_deck(p)
        self.audit.append(sid, rk, action, str(pid), params,
                          "ok" if ok else "server_reply: %s" % (reply or "")[:80])
        if not ok:
            return False, "服务器未确认: %s" % (reply or "")[:80]
        return True, ""

    # ---------- 快照 ----------
    def snapshot(self):
        sid = self.site_id
        s = self.site(sid)
        with self.lock:
            cache = self.cache.get(sid, {"rooms": {}, "players": {}, "ts": 0, "alerts": []})
            rooms = []
            for rk in sorted(cache["rooms"], key=lambda x: int(x) if x.isdigit() else 999):
                meta = dict(cache["rooms"][rk])
                gcfg = self.guard_cfg.get(sid, {}).get(str(rk), {})
                meta["guard"] = bool(gcfg.get("enabled"))
                meta.pop("container", None)
                meta.pop("uptime", None)
                rooms.append(meta)
            players = []
            for pid, p in cache["players"].items():
                if not p.get("online"):
                    continue
                banned = self._banned_ids(sid, p.get("room"))
                self._apply_deck(p, banned)
                players.append({
                    "id": pid, "name": p.get("name") or pid, "room": p.get("room"),
                    "level": p.get("level"), "elo": p.get("elo"),
                    "steam_id": p.get("steam_id"),
                    "coal": p.get("coal"), "div": p.get("div"), "divzh": p.get("divzh"),
                    "n": p.get("n"), "hits": p.get("hits"), "ready": p.get("ready"),
                    "online": True, "code": p.get("code"),
                })
            alerts = list(cache["alerts"])
            ts = cache["ts"]
        return {
            "site": {"id": sid, "name": (s or {}).get("name", ""),
                     "host": site_rcon_host(s) if s else "",
                     "has_agent": use_agent(s) if s else False,
                     "production": is_production(s) if s else False},
            "rooms": rooms, "players": players, "ts": ts, "alerts": alerts,
            "empty_restart": bool(self.empty_cfg.get("enabled")),
        }

    # ---------- 卡组详情 ----------
    def _player(self, pid):
        sid = self.site_id
        with self.lock:
            return self.cache[sid]["players"].get(str(pid))

    def _deck_detail(self, code, room=None):
        """把卡组码展开成前端抽屉要的完整结构（get_deck / paste_check 共用）。"""
        try:
            d = guardcore.parse_deck(code)
        except Exception as e:
            return {"ok": False, "error": "卡组码无效: %s" % e}
        div = d["division"]
        dp = self.div_packs.get(str(div)) or {}
        packs = dp.get("packs", {})
        costs = dp.get("costs", {})
        banned = self._banned_ids(self.site_id, room) if room is not None else set()
        cards = []
        used = {c: 0 for c in ORDER}
        idx = {c: 0 for c in ORDER}
        for c in d["cards"]:
            uid, tid, xp = c["uid"], c["tid"], c["xp"]
            up = self.unit_prices.get(str(uid)) or {}
            desc = self.unit_desc.get(str(uid), "")
            pk = packs.get(desc)
            qty = None
            if pk and pk.get("n") is not None:
                mult = pk.get("mult") or [1, 1, 1, 1]
                if xp < len(mult):
                    qty = round(pk["n"] * mult[xp])
            hit = uid in banned or (tid and tid in banned)
            reason = "主单位被禁" if uid in banned else ("捆绑载具被禁" if tid and tid in banned else "")
            cat = up.get("cat") or ""
            info = {"uid": uid, "tid": tid, "xp": xp,
                    "name": self.unit_names.get(uid) or ("单位 #%d" % uid),
                    "price": up.get("price"), "cat": cat, "qty": qty,
                    "hit": bool(hit), "reason": reason,
                    "img": self.images.get("unit", uid), "timg": None,
                    "tname": None, "tprice": None}
            if tid:
                tp = self.unit_prices.get(str(tid)) or {}
                info["tname"] = self.unit_names.get(tid) or ("载具 #%d" % tid)
                info["tprice"] = tp.get("price")
                info["timg"] = self.images.get("unit", tid)
            if cat in used:
                seq = costs.get(cat, [])
                if idx[cat] < len(seq):
                    used[cat] += seq[idx[cat]]
                idx[cat] += 1
            cards.append(info)
        m = self.div_meta.get(div)
        coal = m.get("coal") if m else None
        return {
            "ok": True, "div": div,
            "divzh": dp.get("zh") or dp.get("name") or ("师%d" % div),
            "orig": dp.get("name", ""), "max": dp.get("max", 50),
            "ap": sum(used.values()), "used": used, "cards": cards,
            "emblem": self.images.get("div", div),
            "coal": str(coal) if coal in (0, 1) else "?",
            "playable": bool(m.get("playable")) if m else False,
            "code": code, "hits": sum(1 for c in cards if c["hit"]),
        }

    def get_deck(self, pid):
        p = self._player(pid)
        if not p or not p.get("code"):
            return {"ok": False, "error": "没有该玩家的卡组（纯 RCON 站点请用手动粘贴）"}
        detail = self._deck_detail(p["code"], p.get("room"))
        detail["pid"] = str(pid)
        detail["name"] = p.get("name")
        detail["room"] = p.get("room")
        return detail

    def paste_check(self, code):
        room = None
        with self.lock:
            rooms = self.cache[self.site_id]["rooms"]
            room = next(iter(rooms), None)
        detail = self._deck_detail((code or "").strip(), room)
        return detail

    # ---------- 动作 ----------
    def action(self, kind, params):
        params = params or {}
        sid = self.site_id
        s = self.site(sid)
        if not s:
            return {"ok": False, "error": "没有选中站点"}
        try:
            if kind == "kick":
                return self._act_kick(sid, params)
            if kind == "ban":
                return self._act_ban(sid, s, params, unban=False)
            if kind == "unban":
                return self._act_ban(sid, s, params, unban=True)
            if kind == "side":
                return self._act_side(sid, params)
            if kind == "rename":
                return self._act_rename(sid, params)
            if kind == "deck":
                return self._act_deck(sid, params)
            if kind == "push_clean":
                return self._act_push_clean(sid, params)
            if kind == "restart":
                return self._act_restart(sid, s, params)
            return {"ok": False, "error": "未知动作: %s" % kind}
        except Exception as e:
            self._alert(sid, "动作 %s 失败: %s" % (kind, e))
            return {"ok": False, "error": str(e)}

    def _room_container(self, sid, rk):
        return self.cache[sid]["rooms"].get(rk, {}).get("container")

    def _act_kick(self, sid, params):
        pid = str(params.get("pid") or "")
        rk = params.get("room") or self._player_room(pid)
        if not pid or not rk:
            return {"ok": False, "error": "缺少 pid/room"}
        rc = self._traced(sid, rk, self._room_container(sid, rk), "踢出")
        reply = rc.kick(pid)
        ok = is_ok(reply)
        aok, aerr = self.audit.append(sid, rk, "kick", pid, {}, "ok" if ok else reply[:80])
        if not aok:
            return {"ok": False, "error": aerr, "executed": ok}
        return {"ok": ok, "reply": reply, "error": "" if ok else "服务器未确认"}

    def _player_room(self, pid):
        p = self._player(pid)
        return p.get("room") if p else None

    def _act_rename(self, sid, params):
        pid = str(params.get("pid") or "")
        name = (params.get("name") or "").strip()
        rk = params.get("room") or self._player_room(pid)
        if not pid.isdigit() or not rk or not name or "\n" in name or "\r" in name:
            return {"ok": False, "error": "玩家ID/房间/新名字不合法"}
        reply = self._traced(sid, rk, self._room_container(sid, rk), "改名").set_player(
            pid, "PlayerName", name)
        ok = is_ok(reply)
        aok, aerr = self.audit.append(sid, rk, "rename", pid, {"name": name},
                                      "ok" if ok else reply[:80])
        if not aok:
            return {"ok": False, "error": aerr, "executed": ok}
        return {"ok": ok, "reply": reply, "error": "" if ok else "服务器未确认"}

    def _act_deck(self, sid, params):
        pid = str(params.get("pid") or "")
        code = (params.get("code") or "").strip()
        rk = params.get("room") or self._player_room(pid)
        if not pid.isdigit() or not rk or not code:
            return {"ok": False, "error": "玩家ID/房间/卡组码不合法"}
        try:
            parsed = guardcore.parse_deck(code)
        except Exception as e:
            return {"ok": False, "error": "卡组码无效: %s" % e}
        division = parsed.get("division")
        meta = self.div_meta.get(division) or {}
        if parsed.get("modded") or not meta.get("playable"):
            return {"ok": False, "error": "只允许官方可玩师、非 Mod 卡组"}
        reply = self._traced(sid, rk, self._room_container(sid, rk), "改卡组").set_player(
            pid, "PlayerDeckContent", code)
        ok = is_ok(reply)
        aok, aerr = self.audit.append(sid, rk, "deck", pid, {"division": division},
                                      "ok" if ok else reply[:80])
        if not aok:
            return {"ok": False, "error": aerr, "executed": ok}
        return {"ok": ok, "reply": reply, "error": "" if ok else "服务器未确认"}

    def _act_ban(self, sid, s, params, unban):
        ids = [str(i) for i in (params.get("ids") or [])]
        if not ids:
            return {"ok": False, "error": "缺少 ids"}
        rk = params.get("room") or self._player_room(ids[0])
        with self.lock:
            room_keys = list(self.cache[sid]["rooms"])
        scope = params.get("rooms_scope") or "room"
        targets = ban_scope_rooms(room_keys, rk, scope)
        if not targets:
            return {"ok": False, "error": "没有可操作的房间"}
        hours = clamp_ban_hours(params.get("hours", 24))
        if hours <= 0:
            return {"ok": False, "error": "封禁时长不合法"}
        results = []
        # RCON 逐房立即生效
        label = "解封" if unban else ("全站封禁" if scope == "all" else "封禁")
        for t in targets:
            rc = self._traced(sid, t, self._room_container(sid, t), label)
            for pid in ids:
                try:
                    reply = rc.unban(pid) if unban else rc.ban(pid, hours)
                    results.append({"room": t, "pid": pid, "ok": is_ok(reply),
                                    "reply": (reply or "")[:60]})
                except Exception as e:
                    results.append({"room": t, "pid": pid, "ok": False, "reply": str(e)})
        # 采集器写封禁文件（重启后仍生效）
        agent_err = ""
        if use_agent(s):
            containers = [self._room_container(sid, t) for t in targets]
            containers = [c for c in containers if c]
            agent = self._agent_for(sid)
            try:
                if unban:
                    agent.unban(containers, ids)
                else:
                    agent.ban(containers, ids, hours)
            except Exception as e:
                agent_err = "采集器写文件失败: %s" % e
                self._alert(sid, agent_err)
        action = "unban" if unban else "ban"
        aok, aerr = self.audit.append(sid, ",".join(targets), action, ",".join(ids),
                                      {"scope": scope, "hours": hours,
                                       "agent_error": agent_err},
                                      {"rcon": results})
        if not aok:
            return {"ok": False, "error": aerr, "executed": True, "results": results}
        ok = all(r["ok"] for r in results) and not agent_err
        return {"ok": ok, "results": results, "scope": scope, "rooms": targets,
                "agent_error": agent_err,
                "error": "" if ok else (agent_err or "部分房间 RCON 未确认")}

    def _act_side(self, sid, params):
        pid = str(params.get("pid") or "")
        coal = str(params.get("coal"))
        if coal not in ("0", "1"):
            return {"ok": False, "error": "coal 必须是 0(北约)/1(华约)"}
        rk = params.get("room") or self._player_room(pid)
        if not pid or not rk:
            return {"ok": False, "error": "缺少 pid/room"}
        rc = self._traced(sid, rk, self._room_container(sid, rk), "跳边")
        reply = rc.set_player(pid, "PlayerAlliance", coal)
        ok = is_ok(reply)
        aok, aerr = self.audit.append(sid, rk, "side", pid, {"coal": coal},
                                      "ok" if ok else reply[:80])
        if not aok:
            return {"ok": False, "error": aerr, "executed": ok}
        return {"ok": ok, "reply": reply, "error": "" if ok else "服务器未确认"}

    def _act_push_clean(self, sid, params):
        pid = str(params.get("pid") or "")
        p = self._player(pid)
        if not p or not p.get("code"):
            return {"ok": False, "error": "没有该玩家的卡组码"}
        code = p["code"]
        rk = p.get("room")
        if not pid or not rk or not code:
            return {"ok": False, "error": "缺少 pid/room/code"}
        banned = self._banned_ids(sid, rk)
        banned_names = {int(b["id"]): b["name"]
                        for b in self.guard_cfg.get(sid, {}).get(str(rk), {}).get("banned", [])
                        if isinstance(b.get("id"), int)}
        result = guardcore.guard_filter(code, banned, None, banned_names)
        decision, reason = push_gate(result, self.div_meta, self.last_pushed.get((sid, pid)))
        if decision != "push":
            self.audit.append(sid, rk, "push_clean", pid,
                              {"decision": decision}, "rejected: %s" % reason)
            return {"ok": False, "removed": result.get("removedCount", 0),
                    "kept": result.get("keptCount", 0), "reason": reason,
                    "decision": decision}
        name = (self._player(pid) or {}).get("name")
        ok, err = self._do_push(sid, rk, pid, name, code, result, "push_clean")
        return {"ok": ok, "removed": result.get("removedCount", 0),
                "kept": result.get("keptCount", 0),
                "reason": err, "decision": decision,
                "newCode": result.get("newCode") if ok else None}

    def _act_restart(self, sid, s, params):
        rk = params.get("room")
        if not rk:
            return {"ok": False, "error": "缺少 room"}
        if not use_agent(s):
            return {"ok": False, "error": "纯 RCON 站点无法远程重启（需采集器）"}
        container = self._room_container(sid, rk)
        agent = self._agent_for(sid)
        try:
            agent.restart([container])
        except Exception as e:
            self.audit.append(sid, rk, "restart", container, {}, "error: %s" % e)
            return {"ok": False, "error": "重启失败: %s" % e}
        aok, aerr = self.audit.append(sid, rk, "restart", container, {}, "ok")
        if not aok:
            return {"ok": False, "error": aerr, "executed": True}
        return {"ok": True}

    def ban_list(self, room):
        sid = self.site_id
        if not use_agent(self.site(sid)):
            return {"ok": False, "error": "纯 RCON 站点没有采集器封禁名单"}
        container = self._room_container(sid, str(room))
        if not container:
            return {"ok": False, "error": "未知房间"}
        try:
            return self._agent_for(sid).bans(container)
        except Exception as e:
            return {"ok": False, "error": str(e)}

    def debug(self, room):
        sid = self.site_id
        if not use_agent(self.site(sid)):
            return {"ok": False, "error": "纯 RCON 站点没有采集器诊断日志"}
        container = self._room_container(sid, str(room))
        if not container:
            return {"ok": False, "error": "未知房间"}
        try:
            return self._agent_for(sid).debug(container)
        except Exception as e:
            return {"ok": False, "error": str(e)}

    # ---------- P1 保安与空房配置 ----------
    def guard_cfg_get(self):
        sid = self.site_id
        if not use_agent(self.site(sid)):
            return {"ok": False, "site": sid, "rooms": {},
                    "error": "纯 RCON 站点没有 P1 保安配置"}
        try:
            result = self._agent_for(sid).deckguard()
            config = result.get("config") or {}
            rooms = {room_key_of(container): entry
                     for container, entry in config.items()}
            self.guard_cfg[sid] = rooms
            return {"ok": True, "site": sid, "rooms": rooms}
        except Exception as e:
            return {"ok": False, "site": sid,
                    "rooms": self.guard_cfg.get(sid, {}), "error": str(e)}

    def set_guard_cfg(self, room, enabled, banned):
        sid = self.site_id
        if not isinstance(enabled, bool):
            return {"ok": False, "error": "enabled 必须是布尔"}
        if not isinstance(banned, list):
            return {"ok": False, "error": "banned 必须是数组"}
        seen = set()
        for b in banned:
            if not isinstance(b, dict) or not isinstance(b.get("id"), int) \
                    or not isinstance(b.get("name"), str):
                return {"ok": False, "error": "条目格式错误（需 {id:int, name:str}）"}
            if b["id"] in seen:
                return {"ok": False, "error": "重复 id: %s" % b["id"]}
            seen.add(b["id"])
            if self.unit_names.get(b["id"]) != b["name"]:
                return {"ok": False, "error": "id 与 name 不匹配或不存在: %s" % b["id"]}
        if not use_agent(self.site(sid)):
            return {"ok": False, "error": "纯 RCON 站点没有 P1 保安配置"}
        container = self._room_container(sid, str(room))
        if not container:
            return {"ok": False, "error": "未知房间"}
        try:
            result = self._agent_for(sid).set_deckguard(container, enabled, banned)
            if not result.get("ok"):
                return {"ok": False, "error": result.get("error") or "P1 未确认保存"}
        except Exception as e:
            return {"ok": False, "error": "P1 保安配置保存失败: %s" % e}
        self.guard_cfg.setdefault(sid, {})[str(room)] = {
            "enabled": enabled, "banned": banned}
        with self.lock:
            banned_ids = self._banned_ids(sid, room)
            for p in self.cache[sid]["players"].values():
                if p.get("room") == str(room):
                    self._apply_deck(p, banned_ids)
        self.audit.append(sid, room, "set_guard_cfg", str(room),
                          {"enabled": enabled, "banned_count": len(banned)}, "ok")
        return {"ok": True}

    def empty_restart_cfg(self):
        sid = self.site_id
        if not use_agent(self.site(sid)):
            return {"ok": False, "enabled": None,
                    "error": "纯 RCON 站点没有 P1 空房重启开关"}
        try:
            result = self._agent_for(sid).empty_restart()
            if result.get("ok"):
                self.empty_cfg["enabled"] = bool(result.get("enabled"))
            return result
        except Exception as e:
            return {"ok": False, "enabled": None, "error": str(e)}

    def set_empty_restart_cfg(self, enabled):
        sid = self.site_id
        if not isinstance(enabled, bool):
            return {"ok": False, "error": "enabled 必须是布尔"}
        if not use_agent(self.site(sid)):
            return {"ok": False, "error": "纯 RCON 站点没有 P1 空房重启开关"}
        try:
            result = self._agent_for(sid).set_empty_restart(enabled)
            if not result.get("ok"):
                return {"ok": False, "error": result.get("error") or "P1 未确认保存"}
        except Exception as e:
            return {"ok": False, "error": "P1 空房配置保存失败: %s" % e}
        self.empty_cfg["enabled"] = enabled
        self.audit.append(sid, "", "set_empty_restart", "", {"enabled": enabled}, "ok")
        return {"ok": True, "enabled": enabled}

    # ---------- 名单编辑器 / 审计 ----------
    def units_query(self, q):
        q = (q or "").strip().lower()
        qn = "".join(ch for ch in q if ch.isalnum())
        out = []
        for uid, name in self.unit_names.items():
            if q and q not in name.lower() and q not in str(uid) \
                    and (not qn or qn not in "".join(ch for ch in name.lower() if ch.isalnum())):
                continue
            up = self.unit_prices.get(str(uid)) or {}
            out.append({"id": uid, "name": name, "price": up.get("price"),
                        "cat": up.get("cat")})
            if len(out) >= 200:
                break
        return out

    def audit_list(self, filter=None, offset=0, limit=100):
        result = self.audit.page(filter, offset=offset, limit=limit)
        result["ok"] = True
        return result

    def audit_export(self, filter=None):
        items = self.audit.list(filter, limit=100000)
        path = os.path.join(self.base_dir, "audit_export_%s.json" % time.strftime("%Y%m%d_%H%M%S"))
        try:
            _atomic_write(path, json.dumps(items, ensure_ascii=False, indent=1))
        except Exception as e:
            return {"ok": False, "error": "导出失败: %s" % e}
        return {"ok": True, "path": path, "count": len(items)}

    # ---------- 前端元数据 / 图片 / 站点 ----------
    def dashboard(self):
        sites = []
        with self.lock:
            for s in self.site_list:
                sid = s["id"]
                cache = self.cache.get(sid, {})
                rooms = [dict(meta) for meta in cache.get("rooms", {}).values()]
                rooms.sort(key=lambda r: int(r["room"])
                           if str(r.get("room", "")).isdigit() else 999)
                sites.append({"id": sid, "name": s.get("name") or sid,
                              "has_agent": use_agent(s),
                              "production": is_production(s),
                              "rooms": rooms, "alerts": list(cache.get("alerts", [])),
                              "ts": cache.get("ts", 0)})
        return {"ok": True, "sites": sites}

    def sites(self):
        out = []
        groups = []
        for group in self.config.get("groups", []):
            groups.append({"id": group.get("id"), "name": group.get("name")})
            for s in group.get("servers", []):
                out.append({"id": s["id"], "name": s.get("name") or s["id"],
                            "host": site_rcon_host(s), "port": int(s.get("port") or 20000),
                            "agent_url": s.get("agent_url") or "",
                            "agent_fingerprint": s.get("agent_fingerprint") or "",
                            "group_id": group.get("id"), "group_name": group.get("name"),
                            "has_agent": use_agent(s), "production": is_production(s)})
        return {"ok": True, "sites": out, "groups": groups, "current": self.site_id}

    # ---------- 一键自检（简版；2.0 M3 做完整版） ----------
    def selfcheck(self):
        import socket as _sk
        import ssl as _ssl
        from urllib.parse import urlsplit
        items = []
        sid = self.site_id
        s = self.site(sid)
        if s and use_agent(s):
            u = urlsplit(s.get("agent_url") or "")
            host, port = u.hostname, u.port or 27960
            t0 = _now()
            try:
                ctx = _ssl.create_default_context()
                ctx.check_hostname = False
                ctx.verify_mode = _ssl.CERT_NONE
                with _sk.create_connection((host, port), timeout=6) as raw:
                    raw.settimeout(6)
                    with ctx.wrap_socket(raw, server_hostname=host) as tls:
                        tls.sendall(b"GET /health HTTP/1.0\r\nHost: warno\r\n\r\n")
                        data = tls.recv(400)
                ms = round((_now() - t0) * 1000)
                ok = b"200" in data
                items.append({"key": "accept", "name": "采集器新建连接(抓accept卡死)",
                              "status": "ok" if (ok and ms < 3000) else ("warn" if ok else "fail"),
                              "detail": "%d ms" % ms, "fix": "" if ok else "重启采集器"})
            except Exception as e:
                items.append({"key": "accept", "name": "采集器新建连接(抓accept卡死)",
                              "status": "fail", "detail": str(e)[:60], "fix": "重启采集器"})
            try:
                h = self._agent_for(sid).health()
                items.append({"key": "agent", "name": "采集器接口/指纹", "status": "ok" if h.get("ok") else "fail",
                              "detail": "build %s" % h.get("build", "?"), "fix": "" if h.get("ok") else "检查token/指纹"})
            except Exception as e:
                items.append({"key": "agent", "name": "采集器接口/指纹", "status": "fail",
                              "detail": str(e)[:60], "fix": "检查token/指纹"})
        else:
            items.append({"key": "accept", "name": "采集器", "status": "warn",
                          "detail": "纯 RCON 站点，无采集器", "fix": ""})
        cache = self.cache.get(sid, {})
        age = _now() - (cache.get("ts") or 0)
        items.append({"key": "fresh", "name": "数据新鲜度", "status": "ok" if age < 5 else "warn",
                      "detail": "%.1f 秒前更新" % age, "fix": "" if age < 5 else "等待轮询或检查连接"})
        rooms = cache.get("rooms", {})
        bad = []
        for rk, meta in rooms.items():
            try:
                self._rcon_for(sid, rk, meta.get("container")).ping()
            except Exception:
                bad.append(rk)
        items.append({"key": "rcon", "name": "RCON 每房连通", "status": "ok" if not bad else "fail",
                      "detail": "%d/%d 房通" % (len(rooms) - len(bad), len(rooms))
                                + ("" if not bad else "；不通: %s 号房" % "、".join(bad[:6])),
                      "fix": "" if not bad else "检查端口/密码: %s" % "、".join(bad[:4])})
        down = sorted((rk for rk, meta in rooms.items() if not meta.get("running", True)),
                      key=lambda x: (len(x), x))
        items.append({"key": "containers", "name": "房间容器运行状态",
                      "status": "ok" if (rooms and not down) else ("warn" if not rooms else "fail"),
                      "detail": ("全部 %d 个容器在跑" % len(rooms)) if rooms and not down
                                else ("%s 号房的容器没在运行（重启中或已崩溃）" % "、".join(down)
                                      if down else "还没有任何房间数据"),
                      "fix": "" if (rooms and not down) else
                             "docker ps 看状态；一直重启就看 docker logs <容器> 的最后几行"})
        try:
            with open(os.path.join(self.base_dir, "audit.jsonl"), "a", encoding="utf-8"):
                pass
            items.append({"key": "audit", "name": "本地审计可写", "status": "ok", "detail": "audit.jsonl", "fix": ""})
        except Exception as e:
            items.append({"key": "audit", "name": "本地审计可写", "status": "fail", "detail": str(e)[:60], "fix": "检查目录权限"})
        rss = _self_rss_mb()
        items.append({"key": "mem", "name": "控制器内存", "status": "ok" if 0 <= rss < 250 else "warn",
                      "detail": "%.0f MB" % rss if rss >= 0 else "未知", "fix": "" if rss < 250 else "关闭多余页签"})
        badids = []
        for site_cfg in (self.guard_cfg or {}).values():
            for cfg in site_cfg.values():
                for b in (cfg or {}).get("banned", []):
                    if b.get("id") not in self.unit_names:
                        badids.append(str(b.get("id")))
        items.append({"key": "guard", "name": "保安名单有效性", "status": "ok" if not badids else "fail",
                      "detail": "未知id: %s" % ",".join(badids[:4]) if badids else "全部id存在", "fix": "" if not badids else "重新勾选名单"})
        if s and use_agent(s):
            empty = self.empty_restart_cfg()
            items.append({"key": "empty", "name": "P1 空房重启真实开关",
                          "status": "ok" if empty.get("ok") else "fail",
                          "detail": ("已开启" if empty.get("enabled") else "已关闭")
                          if empty.get("ok") else empty.get("error"),
                          "fix": "" if empty.get("ok") else "检查采集器版本与接口"})
        else:
            items.append({"key": "empty", "name": "P1 空房重启真实开关", "status": "warn",
                          "detail": "纯 RCON 站点无 P1 开关", "fix": ""})
        okdata = os.path.isdir(os.path.join(self.images.data_dir, "units"))
        items.append({"key": "data", "name": "本地单位数据", "status": "ok" if okdata else "fail",
                      "detail": self.images.data_dir, "fix": "" if okdata else "运行数据更新器"})
        items.append({"key": "maps", "name": "官方地图数据", "status": "ok" if self.map_names else "fail",
                      "detail": "%d 张地图" % len(self.map_names),
                      "fix": "" if self.map_names else "运行数据更新器"})
        return {"ts": round(_now(), 3), "items": items}

    # ---------- M3：设置 / 地图 / 控制台 ----------
    def _room_agent_conn(self, room):
        sid = self.site_id
        s = self.site(sid)
        meta = self.cache.get(sid, {}).get("rooms", {}).get(room) or {}
        cont = meta.get("container")
        if not s or not use_agent(s) or not cont:
            return None, None, "该房间需采集器站点（纯 RCON 站点不支持此页）"
        return self._room_agent_for(sid, room, cont), cont, None

    def room_detail(self, room):
        sid = self.site_id
        if not use_agent(self.site(sid)):
            if room not in self.cache.get(sid, {}).get("rooms", {}):
                return {"ok": False, "error": "未知房间"}
            return {"ok": True, "settings": {}, "rotation": [], "map": None,
                    "phase": "纯 RCON", "current_values": False}
        a, cont, err = self._room_agent_conn(room)
        if err:
            return {"ok": False, "error": err}
        d = a.room(cont, full=True)
        sv = d.get("server", {})
        return {"ok": True, "settings": sv.get("settings", {}),
                "rotation": sv.get("rotation", []), "map": sv.get("map"),
                "phase": d.get("game_phase_label"), "current_values": True}

    def apply_var(self, room, key, value):
        sid = self.site_id
        meta = self.cache.get(sid, {}).get("rooms", {}).get(str(room)) or {}
        value = str(value)
        if key == "Password" and meta:
            return self._set_password(sid, str(room), meta, value.strip())
        if not meta or not re.fullmatch(r"[A-Za-z][A-Za-z0-9_]{0,63}", key or "") \
                or "\n" in value or "\r" in value:
            return {"ok": False, "runtime_ok": False, "persist_ok": False,
                    "executed": False, "error": "房间、变量名或值不合法"}
        # BUG-022（用户拍板）：只发 RCON，不经采集器写 variables.ini。
        # ini 是房间默认值，只由主人 SSH 改；这里改的值在房间重启后回到默认。
        try:
            reply = self._traced(sid, room, meta.get("container"), "游戏设置").command(
                "setsvar %s %s" % (key, value)) or ""
        except Exception as e:
            return {"ok": False, "runtime_ok": False, "persist_ok": None,
                    "executed": False, "error": "下发失败: %s" % e}
        ok = is_ok(reply)
        shown = reply.strip()[:80] or "无回复"
        aok, aerr = self.audit.append(sid, room, "vars_set", "", {key: value},
                                      {"runtime_ok": ok, "reply": shown})
        if ok and not aok:
            return {"ok": False, "runtime_ok": True, "persist_ok": None,
                    "executed": True, "error": aerr}
        if ok:
            msg = "已立即生效（重启该房后恢复默认）· 服务器回复：%s" % shown
        else:
            msg = "服务器没认这条指令，回复：%s" % shown
        return {"ok": ok, "runtime_ok": ok, "persist_ok": None, "executed": ok,
                "message": msg, "error": "" if ok else msg}

    # 2026-11-24（按用户纠正）：服务器密码只走 RCON，不写 variables.ini。
    #   设置：setsvar Password <新密码>
    #   清除：setsvar Password            （后面为空）
    # 不落盘 = 房间重启后回到 variables.ini 里的值。服务器的原始回复原样给界面看。
    def _set_password(self, sid, room, meta, value):
        cmd = ("setsvar Password %s" % value) if value else "setsvar Password"
        try:
            reply = self._traced(sid, room, meta.get("container"), "密码").command(cmd) or ""
            ok = is_ok(reply)
        except Exception as e:
            reply, ok = str(e), False
        shown = _safe_audit_text(reply).strip()
        self.audit.append(sid, room, "vars_set", "",
                          {"Password": "<redacted>" if value else "<cleared>"},
                          {"runtime_ok": ok, "reply": shown[:80]})
        action = "设置" if value else "清除"
        if ok:
            msg = "密码已%s（服务器回复：%s）" % (action, shown[:40] or "Ok.")
        else:
            msg = "%s失败，服务器回复：%s" % (action, shown[:80] or "无回复")
        return {"ok": ok, "runtime_ok": ok, "persist_ok": None, "executed": ok,
                "password_op": True, "password_set": bool(value),
                "message": msg, "error": "" if ok else msg}

    def change_map(self, room, code):
        sid = self.site_id
        meta = self.cache.get(sid, {}).get("rooms", {}).get(str(room)) or {}
        if not meta or not re.fullmatch(r"[A-Za-z0-9_]+", code or ""):
            return {"ok": False, "error": "房间或地图代号不合法"}
        try:
            reply = self._traced(sid, room, meta.get("container"), "换图").set_server("Map", code)
        except Exception as e:
            self.audit.append(sid, room, "change_map", "", {"code": code}, "error: %s" % e)
            return {"ok": False, "error": str(e)}
        ok = is_ok(reply)
        aok, aerr = self.audit.append(sid, room, "change_map", "", {"code": code},
                                      "ok" if ok else (reply or "")[:100])
        if not aok:
            return {"ok": False, "error": aerr, "executed": ok}
        return {"ok": ok, "reply": reply, "error": "" if ok else "服务器未确认"}

    def maps_set(self, room, codes):
        a, cont, err = self._room_agent_conn(room)
        if err:
            return {"ok": False, "error": err}
        r = a.set_maps(cont, codes)
        self.audit.append(self.site_id, room, "maps_set", "", {"count": len(codes)}, "ok" if r.get("ok") else str(r))
        out = dict(r)
        out["note"] = "地图轮换表只在房间启动时读：重启该房后生效"
        return out

    def maps_pool(self):
        for base in (self.data_dir, self.images.data_dir, self.meta_dir):
            p = os.path.join(base, "maps.json")
            if os.path.isfile(p):
                return {"ok": True, "maps": _load_json(p) or []}
        return {"ok": True, "maps": []}

    def rcon_exec(self, room, cmd):
        sid = self.site_id
        meta = self.cache.get(sid, {}).get("rooms", {}).get(room) or {}
        rc = self._rcon_for(sid, room, meta.get("container"))
        safe_cmd = _safe_audit_text(cmd)
        try:
            reply = rc.command(cmd)
        except Exception as e:
            self.audit.append(sid, room, "console", "", {"cmd": safe_cmd},
                              _safe_audit_text("error: %s" % e))
            return {"ok": False, "error": str(e)}
        self.audit.append(sid, room, "console", "", {"cmd": safe_cmd},
                          _safe_audit_text((reply or "")[:200]))
        return {"ok": True, "reply": reply or "(无响应体)"}

    def set_site(self, site_id):
        if not self.site(site_id):
            return {"ok": False, "error": "未知站点 %s" % site_id}
        self.site_id = site_id
        return {"ok": True, "current": site_id}

    def stop(self):
        self._stop.set()
        for c in list(self._rcon.values()):
            try:
                c.close()
            except Exception:
                pass
        for c in list(self._agent.values()) + list(self._room_agent.values()):
            try:
                c.close()
            except Exception:
                pass
        self._executor.shutdown(wait=False)


class _TracedRcon(object):
    """BUG-021：界面动作发出的每条 RCON 指令，原样记进控制器的「指令流」，控制台面板显示。

    只包界面动作（踢/封/解封/跳边/改名/改卡组/推合规卡组/游戏设置/密码/换图）；
    后台轮询、自检、测试连接不经过这里，所以不会刷屏。密码按用户要求明文记录（只在内存里，
    不落盘；本地审计 audit.jsonl 仍然脱敏）。"""

    def __init__(self, inner, record, source):
        self._inner = inner
        self._record = record
        self._source = source

    def _run(self, cmd, fn):
        try:
            reply = fn()
        except Exception as e:
            self._record(self._source, cmd, None, str(e))
            raise
        self._record(self._source, cmd, reply, "")
        return reply

    def command(self, cmd, timeout=None):
        return self._run(cmd, lambda: self._inner.command(cmd))

    def kick(self, pid):
        return self._run("kick %s" % pid, lambda: self._inner.kick(pid))

    def ban(self, pid, hours):
        return self._run("ban %s %s" % (pid, hours), lambda: self._inner.ban(pid, hours))

    def unban(self, pid):
        return self._run("unban %s" % pid, lambda: self._inner.unban(pid))

    def set_player(self, pid, key, value):
        return self._run("setpvar %s %s %s" % (pid, key, value),
                         lambda: self._inner.set_player(pid, key, value))

    def set_server(self, key, value):
        return self._run("setsvar %s %s" % (key, value),
                         lambda: self._inner.set_server(key, value))

    def close(self):
        self._inner.close()


class _AgentRcon(object):
    """与 RconClient 同接口，但经采集器 /rcon 转发，RCON 明文不出服务器。"""

    def __init__(self, agent, container):
        self._a = agent
        self._c = container

    def command(self, cmd, timeout=None):
        r = self._a.rcon(self._c, cmd)
        if not r.get("ok"):
            raise RuntimeError(r.get("error") or "采集器拒绝命令")
        return r.get("reply") or ""

    def ping(self):
        return self.command("display_all_clients")

    def kick(self, pid):
        return self.command("kick %s" % pid)

    def ban(self, pid, hours):
        return self.command("ban %s %s" % (pid, hours))

    def unban(self, pid):
        return self.command("unban %s" % pid)

    def set_player(self, pid, key, value):
        return self.command("setpvar %s %s %s" % (pid, key, value))

    def set_server(self, key, value):
        return self.command("setsvar %s %s" % (key, value))

    def close(self):
        pass


def _to_int(v):
    try:
        return int(v)
    except (TypeError, ValueError):
        return None


# ---------------------------------------------------------------------------
#  pywebview js_api
# ---------------------------------------------------------------------------
def _self_rss_mb():
    try:
        import ctypes
        from ctypes import wintypes

        class PMC(ctypes.Structure):
            _fields_ = [("cb", wintypes.DWORD), ("PageFaultCount", wintypes.DWORD),
                        ("PeakWorkingSetSize", ctypes.c_size_t), ("WorkingSetSize", ctypes.c_size_t),
                        ("QuotaPeakPagedPoolUsage", ctypes.c_size_t), ("QuotaPagedPoolUsage", ctypes.c_size_t),
                        ("QuotaPeakNonPagedPoolUsage", ctypes.c_size_t), ("QuotaNonPagedPoolUsage", ctypes.c_size_t),
                        ("PagefileUsage", ctypes.c_size_t), ("PeakPagefileUsage", ctypes.c_size_t)]
        pmc = PMC()
        pmc.cb = ctypes.sizeof(PMC)
        k32 = ctypes.windll.kernel32
        k32.GetCurrentProcess.restype = wintypes.HANDLE
        try:
            gpmi = ctypes.windll.psapi.GetProcessMemoryInfo
        except AttributeError:
            gpmi = k32.K32GetProcessMemoryInfo
        gpmi.argtypes = [wintypes.HANDLE, ctypes.POINTER(PMC), wintypes.DWORD]
        gpmi.restype = wintypes.BOOL
        h = k32.GetCurrentProcess()
        if gpmi(h, ctypes.byref(pmc), pmc.cb):
            return pmc.WorkingSetSize / 1048576.0
    except Exception:
        pass
    return -1.0


class Api:
    def __init__(self, controller=None):
        self.ctl = controller or Controller()

    def snapshot(self):
        return self.ctl.snapshot()

    def get_deck(self, pid):
        return self.ctl.get_deck(pid)

    def action(self, kind, params):
        return self.ctl.action(kind, params)

    def ban_list(self, room):
        return self.ctl.ban_list(room)

    def debug(self, room):
        return self.ctl.debug(room)

    def guard_cfg(self):
        return self.ctl.guard_cfg_get()

    def set_guard_cfg(self, room, enabled, banned):
        return self.ctl.set_guard_cfg(room, enabled, banned)

    def empty_restart_cfg(self):
        return self.ctl.empty_restart_cfg()

    def set_empty_restart_cfg(self, enabled):
        return self.ctl.set_empty_restart_cfg(enabled)

    def paste_check(self, code):
        return self.ctl.paste_check(code)

    def audit_list(self, filter=None, offset=0, limit=100):
        return self.ctl.audit_list(filter, offset, limit)

    def audit_export(self, filter=None):
        return self.ctl.audit_export(filter)

    def units_query(self, q):
        return self.ctl.units_query(q)

    def sites(self):
        return self.ctl.sites()

    def set_site(self, site_id):
        return self.ctl.set_site(site_id)

    def save_group(self, group):
        return self.ctl.save_group(group)

    def delete_group(self, group_id):
        return self.ctl.delete_group(group_id)

    def save_site(self, group_id, site):
        return self.ctl.save_site(group_id, site)

    def delete_site(self, site_id):
        return self.ctl.delete_site(site_id)

    def test_site(self, site):
        return self.ctl.test_site(site)

    def reconnect_site(self, site_id):
        return self.ctl.reconnect_site(site_id)

    def selfcheck(self):
        return self.ctl.selfcheck()

    def room_detail(self, room):
        return self.ctl.room_detail(room)

    def apply_var(self, room, key, value):
        return self.ctl.apply_var(room, key, value)

    def change_map(self, room, code):
        return self.ctl.change_map(room, code)

    def dashboard(self):
        return self.ctl.dashboard()

    def maps_set(self, room, codes):
        return self.ctl.maps_set(room, codes)

    def maps_pool(self):
        return self.ctl.maps_pool()

    def rcon_exec(self, room, cmd):
        return self.ctl.rcon_exec(room, cmd)

    def rcon_feed(self, since=0):
        return self.ctl.rcon_feed(since)


# ---------------------------------------------------------------- HTTP 壳
# 桌面端（desktop/api.py 的 ApiClient）通过 127.0.0.1 上的这个小服务调 Api。
# 只绑 127.0.0.1；只认 POST /api/<方法名>；只暴露 Api 的公开方法。
# 2026-11-24 清理：旧的「默认浏览器 + 网页前端」入口（main / 心跳 / 静态文件 / web 目录）已删除。

from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer


class _Handler(BaseHTTPRequestHandler):
    api = None

    def log_message(self, *a):
        pass

    def _send(self, code, body, ctype="application/json; charset=utf-8"):
        data = body if isinstance(body, bytes) else json.dumps(body, ensure_ascii=False).encode("utf-8")
        self.send_response(code)
        self.send_header("Content-Type", ctype)
        self.send_header("Content-Length", str(len(data)))
        self.send_header("Cache-Control", "no-store")
        self.end_headers()
        self.wfile.write(data)

    def do_GET(self):
        return self._send(404, {"error": "not found"})

    def do_POST(self):
        # 先把请求体读完再回复。没读完就回 404 并关连接，Windows 会对客户端发 RST，
        # 客户端偶发 WinError 10053（测试 test_private_method_404 抓到过）。
        try:
            n = int(self.headers.get("Content-Length") or 0)
        except ValueError:
            n = 0
        body = self.rfile.read(n) if n > 0 else b""
        path = self.path.split("?")[0]
        if not path.startswith("/api/"):
            return self._send(404, {"error": "not found"})
        name = path[len("/api/"):]
        fn = getattr(self.api, name, None)
        if fn is None or name.startswith("_") or not callable(fn):
            return self._send(404, {"error": "unknown method"})
        try:
            args = json.loads(body or b"[]")
            if not isinstance(args, list):
                args = [args]
            res = fn(*args)
            return self._send(200, res if res is not None else {"ok": True})
        except Exception as e:
            return self._send(500, {"error": str(e)})


def create_server(controller=None):
    ctl = controller or Controller()
    _Handler.api = Api(ctl)
    srv = ThreadingHTTPServer(("127.0.0.1", 0), _Handler)
    thread = threading.Thread(target=srv.serve_forever, name="local-api", daemon=True)
    thread.start()
    return srv, ctl, srv.server_address[1]
