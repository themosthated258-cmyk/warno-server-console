# -*- coding: utf-8 -*-
"""网页版只读看板的服务端（只用 Python 标准库）。

做四件事：
  1. 把采集器给的房间数据整理成可以发给浏览器的格式（去掉 IP、卡组代码、密码）；
  2. 比较前后两次数据，把「进房、出房、换图、阶段变化」记成带全局序号的事件；
  3. 对浏览器提供：全量快照 /api/hello、推送 /api/events、轮询 /api/poll；
  4. 提供网页文件。

现在只是第一步（只读）：没有登录，没有任何操作功能，**只监听本机**，
所以只能在这台电脑上打开，外面访问不到。登录和操作功能是后面的步骤。

数据来源是过渡做法：网页服务在自己这边定时向两台采集器取数（读接口）。
采集器 v2 做好以后，这段逻辑搬到服务器里，这边就不用再取数了。

运行：python web/warno_web.py            （读 config.json，连真实服务器）
      python web/warno_web.py --demo     （不用服务器，用假数据看界面）
"""

import argparse
import json
import os
import sys
import threading
import time
from collections import deque
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from urllib.parse import parse_qs, unquote, urlsplit

VERSION = "0.1.0"
PROTOCOL = 1          # 浏览器和这个服务约定好的协议版本；对不上时网页会提示刷新
HEARTBEAT_S = 15      # 推送连接多久发一次心跳（防运营商把空闲连接掐掉）
SEND_TIMEOUT_S = 30   # 往浏览器写数据最多等多久
IDLE_TIMEOUT_S = 60   # 普通连接多久没请求就断开（BUG-029 的教训）
RING_SIZE = 5000      # 最多保留多少条事件

_ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
if _ROOT not in sys.path:
    # 按「python web/warno_web.py」启动时，要能找到项目根目录下的 agent_client
    sys.path.insert(0, _ROOT)


# ---------------------------------------------------------------- 数据整理
def _int(value, default=0):
    try:
        return int(value)
    except (TypeError, ValueError):
        return default


def public_room(raw, site, site_name=None):
    """把采集器的房间详情整理成给浏览器看的那一份。

    只留界面要用的字段。玩家的 IP、卡组代码、房间密码都不带。
    """
    raw = raw or {}
    server = raw.get("server") or {}
    settings = server.get("settings") or {}
    container = str(raw.get("container") or "")
    players = []
    # 在线名单优先用 online_players（采集器按名单来源算好的那份）；
    # 没有这个字段的旧数据退回到 players 里标了在线的
    source = raw.get("online_players")
    if not isinstance(source, list):
        source = raw.get("players") or []
    for p in source:
        if not isinstance(p, dict) or not p.get("online", True):
            continue
        players.append({
            "id": str(p.get("id") or ""),
            "name": str(p.get("name") or ""),
            "level": p.get("level"),
            "elo": p.get("elo"),
            "division": p.get("division"),
            "coalition": p.get("coalition"),
            "ready": bool(p.get("ready")),
        })
    return {
        "id": "%s/%s" % (site, container),
        "site": site_name or site,
        "container": container,
        "name": str(settings.get("ServerName") or ""),
        "map": str(server.get("map") or ""),
        "phase": str(server.get("game_phase_label") or ""),
        "phase_key": server.get("game_phase"),
        "running": bool(raw.get("container_running")),
        "log_ok": bool(raw.get("log_ok")),
        "players_max": _int(settings.get("NbMaxPlayer"), 0),
        "players_online": len(players),
        "source": raw.get("online_source") or "",
        "checked_at": raw.get("rcon_at"),
        "updated_at": time.time(),
        "players": players,
    }


def public_player(p):
    return {k: p.get(k) for k in ("id", "name", "level", "elo", "division", "coalition", "ready")}


# ---------------------------------------------------------------- 事件记录
class Store(object):
    """保存最新一份房间数据，以及带序号的变更记录。线程安全。"""

    def __init__(self, ring_size=RING_SIZE):
        self.ring_size = ring_size
        self.events = deque(maxlen=ring_size)
        self.seq = 0
        self.sites = {}        # 服务器名 -> {容器名: 房间}
        self.status = {}       # 服务器名 -> 取数情况
        self.updated_at = None
        self.cond = threading.Condition()

    def apply(self, sites, status=None):
        """用新取到的数据更新，返回这次产生的新事件。

        第一次见到某个房间时不记进出事件（免得一打开就刷一屏）。
        """
        with self.cond:
            new = {}
            for site, rooms in (sites or {}).items():
                bucket = new.setdefault(site, {})
                for room in rooms:
                    bucket[room["container"]] = room
            if status is not None:
                self.status = dict(status)
            out = []

            def emit(kind, **fields):
                self.seq += 1
                event = {"seq": self.seq, "kind": kind, "at": round(time.time(), 3)}
                event.update(fields)
                self.events.append(event)
                out.append(event)

            for site in sorted(set(self.sites) | set(new)):
                old_rooms = self.sites.get(site, {})
                new_rooms = new.get(site, {})
                for container in sorted(old_rooms):
                    old = old_rooms[container]
                    cur = new_rooms.get(container)
                    if cur is None:
                        # 房间不在了：里面的人都算离开
                        for p in old["players"]:
                            emit("leave", site=site, room=container, player=public_player(p),
                                 reason="房间消失")
                        continue
                    if old["map"] != cur["map"]:
                        emit("map", site=site, room=container, frm=old["map"], to=cur["map"])
                    if old["phase"] != cur["phase"]:
                        emit("phase", site=site, room=container, frm=old["phase"], to=cur["phase"])
                    before = {p["id"] or p["name"]: p for p in old["players"]}
                    after = {p["id"] or p["name"]: p for p in cur["players"]}
                    for key in before:
                        if key not in after:
                            emit("leave", site=site, room=container, player=public_player(before[key]))
                    for key in after:
                        if key not in before:
                            emit("join", site=site, room=container, player=public_player(after[key]))
            self.sites = new
            self.updated_at = time.time()
            self.cond.notify_all()
            return out

    def snapshot(self):
        with self.cond:
            return {
                "seq": self.seq,
                "sites": {name: [rooms[c] for c in sorted(rooms)]
                          for name, rooms in self.sites.items()},
                "status": {name: dict(s) for name, s in self.status.items()},
                "updated_at": self.updated_at,
            }

    def events_after(self, since):
        """返回序号大于 since 的事件，以及「这些事件是否还完整保留着」。"""
        with self.cond:
            if self.seq and len(self.events) >= self.ring_size > 0 and self.events:
                oldest = self.events[0]["seq"]
                complete = since >= oldest - 1
            else:
                complete = True
            return [e for e in self.events if e["seq"] > since], complete

    def wait_for(self, since, timeout):
        """等到有比 since 更新的事件为止；超时返回 None。"""
        with self.cond:
            if self.seq <= since:
                self.cond.wait(timeout)
            return self.seq if self.seq > since else None


# ---------------------------------------------------------------- 网页服务
_MIME = {
    ".html": "text/html; charset=utf-8",
    ".js": "application/javascript; charset=utf-8",
    ".css": "text/css; charset=utf-8",
    ".json": "application/json; charset=utf-8",
    ".svg": "image/svg+xml",
    ".png": "image/png",
    ".ico": "image/x-icon",
}


class Handler(BaseHTTPRequestHandler):
    server_version = "WarnoWeb/" + VERSION
    timeout = IDLE_TIMEOUT_S
    store = None
    static_dir = None
    maps = {}

    def log_message(self, fmt, *args):
        pass  # 访问日志不打印，免得刷屏

    def _send(self, status, body, content_type, extra=None):
        self.send_response(status)
        self.send_header("Content-Type", content_type)
        self.send_header("Content-Length", str(len(body)))
        self.send_header("Cache-Control", "no-store")
        for k, v in (extra or {}).items():
            self.send_header(k, v)
        self.end_headers()
        self.wfile.write(body)

    def _json(self, obj, status=200):
        self._send(status, json.dumps(obj, ensure_ascii=False, separators=(",", ":")).encode("utf-8"),
                   "application/json; charset=utf-8")

    def do_GET(self):
        try:
            self._route()
        except (BrokenPipeError, ConnectionResetError, ConnectionAbortedError, OSError):
            self.close_connection = True

    def _route(self):
        parts = urlsplit(self.path)
        path = parts.path
        query = parse_qs(parts.query)
        if path == "/api/hello":
            snap = self.store.snapshot()
            self._json({"ok": True, "protocol": PROTOCOL, "version": VERSION,
                        "seq": snap["seq"], "snapshot": snap, "maps": self.maps})
        elif path == "/api/poll":
            since = _int((query.get("since") or ["0"])[0])
            events, complete = self.store.events_after(since)
            if complete:
                self._json({"ok": True, "events": events, "last_seq": self.store.seq})
            else:
                snap = self.store.snapshot()
                self._json({"ok": True, "snapshot": snap, "last_seq": snap["seq"]})
        elif path == "/api/events":
            header = self.headers.get("Last-Event-ID")
            since = _int((query.get("since") or [header or "0"])[0])
            self._sse(since)
        elif path.startswith("/api/"):
            self._json({"ok": False, "error": "未知接口"}, 404)
        else:
            self._static(path)

    def _sse(self, since):
        """推送：先把断线期间漏掉的补上，然后有新事件就发，没事件就发心跳。"""
        self.close_connection = True
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream; charset=utf-8")
        self.send_header("Cache-Control", "no-store")
        self.send_header("Connection", "close")
        self.end_headers()
        self.connection.settimeout(SEND_TIMEOUT_S)
        self.wfile.write(b": connected\n\n")
        cur = since
        while True:
            events, complete = self.store.events_after(cur)
            if not complete:
                # 客户端落后的太多，缓存的已经不够补：直接给全量快照重新对齐
                snap = self.store.snapshot()
                self.wfile.write(("id: %d\nevent: snapshot\ndata: %s\n\n" % (
                    snap["seq"], json.dumps(snap, ensure_ascii=False, separators=(",", ":"))
                )).encode("utf-8"))
                cur = snap["seq"]
            for e in events:
                self.wfile.write(("id: %d\nevent: %s\ndata: %s\n\n" % (
                    e["seq"], e["kind"],
                    json.dumps(e, ensure_ascii=False, separators=(",", ":")))).encode("utf-8"))
                cur = e["seq"]
            self.wfile.flush()
            if self.store.wait_for(cur, HEARTBEAT_S) is None:
                # 心跳：几十个字节。用事件而不是注释行，因为浏览器不会把注释行告诉网页
                self.wfile.write(('event: ping\ndata: {"t":%d}\n\n' % int(time.time())).encode("utf-8"))
                self.wfile.flush()

    def _static(self, path):
        root = os.path.realpath(self.static_dir)
        rel = unquote(path)
        if rel in ("/", ""):
            rel = "/index.html"
        full = os.path.realpath(os.path.join(root, rel.lstrip("/")))
        if not full.startswith(root + os.sep) or not os.path.isfile(full):
            return self._send(404, b"not found", "text/plain; charset=utf-8")
        ext = os.path.splitext(full)[1].lower()
        ctype = _MIME.get(ext, "application/octet-stream")
        with open(full, "rb") as f:
            body = f.read()
        self._send(200, body, ctype)


class Server(ThreadingHTTPServer):
    daemon_threads = True
    allow_reuse_address = True


def serve(store, port, static_dir, maps=None, host="127.0.0.1"):
    """在本机启动网页服务，返回 (服务对象, 后台线程)。"""
    handler = type("BoundHandler", (Handler,), {
        "store": store, "static_dir": static_dir, "maps": maps or {}})
    httpd = Server((host, port), handler)
    thread = threading.Thread(target=httpd.serve_forever, kwargs={"poll_interval": 0.2}, daemon=True)
    thread.start()
    return httpd, thread


def load_maps(path=None):
    """地图代码 -> 中文名（网页上显示用）。没有这个文件就返回空。"""
    path = path or os.path.join(_ROOT, "data", "maps_pool.json")
    try:
        with open(path, "r", encoding="utf-8") as f:
            data = json.load(f)
        return {m["code"]: m.get("zh") or m.get("name") or m["code"]
                for m in data.get("maps", []) if m.get("code")}
    except (OSError, ValueError, KeyError, TypeError):
        return {}


# ---------------------------------------------------------------- 取数（过渡做法）
class ConfigSource(object):
    """按 config.json 里的服务器配置，向每台采集器的读接口取房间数据。"""

    def __init__(self, config_path):
        from agent_client import AgentClient
        with open(config_path, "r", encoding="utf-8") as f:
            cfg = json.load(f)
        self.clients = []
        for group in cfg.get("groups", []):
            name = group.get("name") or group.get("id") or "服务器"
            for srv in group.get("servers", []):
                self.clients.append((name, AgentClient(
                    srv.get("agent_url") or "", srv.get("agent_token") or "",
                    timeout=6.0, fingerprint=srv.get("agent_fingerprint") or "")))

    def fetch(self):
        """返回 ({服务器名: [房间]}, {服务器名: 取数情况})。

        各台服务器同时取数（不然一台慢会拖住全部）。
        某台服务器取不到时，这台的房间保持上一次的数据，并在取数情况里标明。
        """
        sites, status = {}, {}

        def work(name, client):
            try:
                rooms, status[name] = self.fetch_site(name, client)
                if rooms is not None:
                    sites[name] = rooms
            except Exception:
                sites.pop(name, None)
                status[name] = {"ok": False, "error": "连不上这台服务器的采集器",
                                "latency_ms": None, "at": time.time()}

        threads = [threading.Thread(target=work, args=(name, client), daemon=True)
                   for name, client in self.clients]
        for t in threads:
            t.start()
        for t in threads:
            t.join()
        return sites, status

    @staticmethod
    def fetch_site(name, client):
        t0 = time.monotonic()
        try:
            # 只取房间列表和「在线玩家」版详情（每个房间几 KB）。
            # 带 ?full=1 的版本会连历史玩家一起回传（单个房间几十 KB），这里用不上。
            containers = client._get("/servers").get("containers") or []
            rooms = []
            for container in sorted(containers):
                detail = client.room(container)
                if detail.get("ok") is False:
                    continue
                rooms.append(public_room(detail, name, name))
            return rooms, {"ok": True, "error": "", "rooms": len(rooms),
                           "latency_ms": int((time.monotonic() - t0) * 1000),
                           "at": time.time()}
        except Exception:
            return None, {"ok": False, "error": "连不上这台服务器的采集器",
                          "latency_ms": None, "at": time.time()}


class DemoSource(object):
    """假数据：不连服务器也能看界面和推送效果。"""

    def __init__(self):
        self.n = 0

    def fetch(self):
        self.n += 1
        names = ["alice", "bob", "carol", "dave", "erin"]
        count = 1 + (self.n // 3) % 6
        players = [{"id": str(i), "name": names[i % 5], "level": 10 + i, "elo": 1400 + 37 * i,
                    "division": 408, "coalition": 1 + i % 2, "ready": i % 2 == 0}
                   for i in range(count)]
        maps = ["_4x2_DarkStream_10vs10_CONQ", "_2x2_Hesse_1vs1_CONQ_DUEL"]
        rooms = []
        for c in range(1, 4):
            rooms.append({
                "id": "demo/warno-server%d" % c, "site": "演示", "container": "warno-server%d" % c,
                "name": "演示房间 %d" % c, "map": maps[(self.n // 8 + c) % 2], "phase": "等待玩家",
                "phase_key": "lobby", "running": True, "log_ok": True, "players_max": 20,
                "players_online": len(players) if c == 1 else 0, "source": "rcon",
                "checked_at": time.time(), "updated_at": time.time(),
                "players": players if c == 1 else [],
            })
        return {"演示": rooms}, {"演示": {"ok": True, "error": "", "rooms": 3,
                                        "latency_ms": 12, "at": time.time()}}


def run_poller(store, source, interval):
    """后台循环：定时取数并更新。取数失败不影响已经显示的内容。"""
    while True:
        try:
            sites, status = source.fetch()
            with store.cond:
                for name, s in status.items():
                    if not s.get("ok"):
                        # 这台取不到：沿用上一次的房间，只更新取数情况
                        sites.pop(name, None)
                        old = store.sites.get(name, {})
                        if old:
                            sites[name] = [old[c] for c in sorted(old)]
            store.apply(sites, status)
        except Exception as e:  # 取数出错不能让整个服务停掉
            sys.stderr.write("[取数] 出错：%s\n" % e)
        time.sleep(interval)


def main(argv=None):
    ap = argparse.ArgumentParser(description="WARNO 控制器网页版（只读看板）")
    ap.add_argument("--config", default=os.path.join(_ROOT, "config.json"))
    ap.add_argument("--port", type=int, default=8765)
    ap.add_argument("--interval", type=float, default=2.0, help="隔几秒取一次数")
    ap.add_argument("--demo", action="store_true", help="用假数据，不连服务器")
    ap.add_argument("--open", action="store_true", help="启动后自动打开浏览器")
    a = ap.parse_args(argv)

    store = Store()
    static_dir = os.path.join(os.path.dirname(os.path.abspath(__file__)), "static")
    httpd, _ = serve(store, a.port, static_dir, maps=load_maps())
    source = DemoSource() if a.demo else ConfigSource(a.config)
    threading.Thread(target=run_poller, args=(store, source, a.interval), daemon=True).start()
    url = "http://127.0.0.1:%d/" % httpd.server_address[1]
    print("网页版（只读）已启动：%s   按 Ctrl+C 停止" % url)
    if a.open:
        import webbrowser
        webbrowser.open(url)
    try:
        while True:
            time.sleep(3600)
    except KeyboardInterrupt:
        pass
    finally:
        httpd.shutdown()
        httpd.server_close()


if __name__ == "__main__":
    main()
