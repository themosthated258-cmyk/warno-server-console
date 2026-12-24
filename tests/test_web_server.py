# -*- coding: utf-8 -*-
"""网页版只读看板的服务端（web/warno_web.py）。

范围：数据整理、带序号的事件记录、快照 / 推送 / 轮询接口、静态文件。
不含登录和任何操作功能（那是后面的步骤）。
"""

import http.client
import json
import os
import socket
import sys
import tempfile
import threading
import time
import unittest

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
sys.path.insert(0, ROOT)
from web import warno_web as W


def _room(container="warno-server1", players=(), **extra):
    """采集器 /state?container=X&full=1 的精简版，字段名和真的一样。"""
    server = {"map": "_4x2_DarkStream_10vs10_CONQ", "game_state": 0,
              "game_phase": "lobby", "game_phase_label": "等待玩家",
              "players_count": len(players),
              "settings": {"ServerName": "Hanover 1-1th Arm Cav",
                           "NbMaxPlayer": "20", "Password": "secret-pw"}}
    server.update(extra.get("server", {}))
    full = {"container": container, "server": server, "players": list(players),
            "online_count": len(players), "online_source": "rcon",
            "container_running": True, "log_ok": True, "rcon_at": 1000.5,
            "online_players": [p for p in players if p["online"]]}
    full.update(extra.get("full", {}))
    return full


def _player(pid, name, online=True, **extra):
    p = {"id": pid, "name": name, "level": 29, "elo": 1500, "rank": None,
         "steam64": "7656", "deck_len": 180, "ready": False, "online": online,
         "ip": "47.54.41.213", "deck": "FhJzBpBNFEBnNURgAEvq", "division": 408,
         "coalition": 1}
    p.update(extra)
    return p


class TestConfigSource(unittest.TestCase):
    """两台服务器同时取数；一台连不上不影响另一台。"""

    class _Client(object):
        def __init__(self, rooms=None, fail=False):
            self.rooms, self.fail = rooms or {}, fail

        def _get(self, path):
            if self.fail:
                raise RuntimeError("boom")
            return {"containers": list(self.rooms)}

        def room(self, container, full=False):
            return self.rooms[container]

    def test_one_site_down_keeps_other(self):
        src = W.ConfigSource.__new__(W.ConfigSource)
        src.clients = [("A", self._Client({"warno-server1": _room(players=[_player("1", "a")])})),
                       ("B", self._Client(fail=True))]
        sites, status = src.fetch()
        self.assertEqual([r["container"] for r in sites["A"]], ["warno-server1"])
        self.assertNotIn("B", sites)
        self.assertTrue(status["A"]["ok"])
        self.assertFalse(status["B"]["ok"])

    def test_site_down_keeps_previous_rooms(self):
        st = W.Store()
        st.apply({"A": [W.public_room(_room(players=[_player("1", "a")]), "A", "A")]})

        class Once(object):
            def __init__(self):
                self.n = 0

            def fetch(self):
                self.n += 1
                if self.n == 1:
                    return {}, {"A": {"ok": False, "error": "连不上", "latency_ms": None, "at": 0}}
                raise SystemExit  # 第二次直接结束循环（SystemExit 不会被「出错继续」接住）

        loop = threading.Thread(target=W.run_poller, args=(st, Once(), 0.01), daemon=True)
        loop.start()
        loop.join(timeout=3)
        snap = st.snapshot()
        self.assertEqual([r["container"] for r in snap["sites"]["A"]], ["warno-server1"],
                         "连不上时房间里的人不能被当成出房")
        self.assertEqual(snap["seq"], 0)
        self.assertFalse(snap["status"]["A"]["ok"])


class TestPublicRoom(unittest.TestCase):
    def test_strips_ip_deck_and_passwords(self):
        """玩家的 IP、卡组代码、房间密码不能发给浏览器。"""
        raw = _room(players=[_player("1", "alice")])
        text = json.dumps(W.public_room(raw, "site1", "VPS1"), ensure_ascii=False)
        for secret in ("47.54.41.213", "FhJzBpBNFEBnNURgAEvq", "secret-pw", '"ip"', '"deck"', "steam64"):
            self.assertNotIn(secret, text)

    def test_password_plain_is_projected_to_mask_only(self):
        """password_plain 绝不出现在公开输出中，只保留 password_set 与「已设置」占位。"""
        raw = _room(players=[_player("1", "alice")])
        raw["server"]["password_set"] = True
        raw["server"]["password_plain"] = "PlainSecret#1"
        room = W.public_room(raw, "site1", "VPS1")
        text = json.dumps(room, ensure_ascii=False)
        self.assertNotIn("PlainSecret#1", text)
        self.assertNotIn("password_plain", text)
        self.assertTrue(room["password_set"])
        self.assertEqual(room["settings"]["Password"], "已设置")

        raw2 = _room(players=[])
        raw2["server"]["password_set"] = False
        raw2["server"]["password_plain"] = ""
        raw2["server"]["settings"]["Password"] = ""
        room2 = W.public_room(raw2, "site1", "VPS1")
        self.assertFalse(room2["password_set"])
        self.assertEqual(room2["settings"]["Password"], "")

    def test_project_room_strips_nested_password_plain(self):
        room = W._project_room({
            "container": "warno-server1",
            "password_plain": "DeepSecret#1",
            "password_set": True,
            "settings": {"ServerName": "R", "Password": "DeepSecret#1", "password_plain": "DeepSecret#1"},
            "server": {"password_plain": "DeepSecret#1"},
        })
        text = json.dumps(room, ensure_ascii=False)
        self.assertNotIn("DeepSecret#1", text)
        self.assertNotIn("password_plain", text)
        self.assertEqual(room["settings"]["Password"], "已设置")
        self.assertEqual(room["settings"]["ServerName"], "R")

    def test_keeps_what_the_page_needs(self):
        raw = _room(players=[_player("1", "alice")])
        room = W.public_room(raw, "site1", "VPS1")
        self.assertEqual(room["id"], "site1/warno-server1")
        self.assertEqual(room["name"], "Hanover 1-1th Arm Cav")
        self.assertEqual(room["players_max"], 20)
        self.assertEqual(room["phase"], "等待玩家")
        self.assertTrue(room["running"])
        p = room["players"][0]
        self.assertEqual((p["id"], p["name"]), ("1", "alice"))
        self.assertIn("elo", p)

    def test_survives_missing_fields(self):
        room = W.public_room({"container": "warno-server2"}, "s", "V")
        self.assertEqual(room["players"], [])
        self.assertEqual(room["map"], "")
        self.assertFalse(room["running"])

    def test_only_online_players_are_listed(self):
        raw = _room(players=[_player("1", "alice", True), _player("2", "bob", False)])
        room = W.public_room(raw, "s", "V")
        self.assertEqual([p["name"] for p in room["players"]], ["alice"])

    def test_online_players_from_rcon_not_dropped_when_log_flag_false(self):
        """RCON 返回的 online_players 即使日志侧 online=False，也绝不能被 public_room 错杀。"""
        raw = _room(
            players=[_player("1", "alice", True), _player("2", "bob", False)],
            full={"online_players": [_player("1", "alice", True), _player("2", "bob", False)]},
        )
        room = W.public_room(raw, "s", "V")
        self.assertEqual([p["id"] for p in room["players"]], ["1", "2"])
        self.assertEqual(room["players_online"], 2)

        # 回退到全量 players（无 online_players 字段）时仍正确过滤离线玩家
        raw_fallback = _room(players=[_player("1", "alice", True), _player("2", "bob", False)])
        raw_fallback.pop("online_players", None)
        room_fb = W.public_room(raw_fallback, "s", "V")
        self.assertEqual([p["id"] for p in room_fb["players"]], ["1"])

    def test_fetch_site_backfills_division_coalition_and_retains_transient_room(self):
        """采集器不认新师时由 Web deck_engine 兜底补全；单房瞬断时保留上次缓存。"""
        class _FakeDeckEngine(object):
            def decode_deck(self, code, banned_ids=None):
                if code == "DECK_NATO":
                    return {"ok": True, "division": 10, "coal": 0, "modded": 0, "hits": 0}
                if code == "DECK_MOD":
                    return {"ok": True, "division": 10, "coal": 0, "modded": 1, "hits": 0}
                return {"ok": False}

        class _Client(object):
            def __init__(self, rooms):
                self.rooms = rooms

            def _get(self, path):
                return {"containers": list(self.rooms.keys())}

            def deckguard(self):
                return {"config": {}}

            def room(self, container):
                return self.rooms[container]

        r1 = _room("warno-server1", players=[
            _player("1", "nato_new", True, deck="DECK_NATO", division=None, coalition=None),
            _player("2", "mod_guy", True, deck="DECK_MOD", division=None, coalition=None),
        ])
        r2_ok = _room("warno-server2", players=[_player("9", "stay", True)])
        prev_r2 = W.public_room(r2_ok, "VPS1", "VPS1")

        rooms, st = W.ConfigSource.fetch_site(
            "VPS1",
            _Client({"warno-server1": r1, "warno-server2": {"ok": False}}),
            deck_engine=_FakeDeckEngine(),
            prev_rooms={"warno-server2": prev_r2},
        )
        self.assertTrue(st["ok"])
        by_c = {r["container"]: r for r in rooms}
        self.assertEqual(set(by_c.keys()), {"warno-server1", "warno-server2"})
        # 新师被 deck_engine 补全了师 ID 与阵营；Mod 师只补 division 不瞎猜阵营
        p_map = {p["id"]: p for p in by_c["warno-server1"]["players"]}
        self.assertEqual((p_map["1"]["division"], p_map["1"]["coalition"]), (10, 0))
        self.assertEqual((p_map["2"]["division"], p_map["2"]["coalition"]), (10, None))
        # 单房瞬断时保留上次缓存的人数
        self.assertEqual(by_c["warno-server2"]["players_online"], 1)


class TestStore(unittest.TestCase):
    @staticmethod
    def _pub(raw, site="VPS1"):
        return W.public_room(raw, site, site)

    def _two_rooms(self, a_players, b_players=()):
        return {"VPS1": [self._pub(_room("warno-server1", a_players)),
                         self._pub(_room("warno-server2", b_players))]}

    def test_first_snapshot_is_quiet(self):
        """第一次拿到数据时不产生进出事件，免得一打开就刷一屏。"""
        st = W.Store()
        self.assertEqual(st.apply(self._two_rooms([_player("1", "a")])), [])
        self.assertEqual(st.seq, 0)

    def test_join_and_leave_get_increasing_seq(self):
        st = W.Store()
        st.apply(self._two_rooms([_player("1", "a")]))
        join = st.apply(self._two_rooms([_player("1", "a"), _player("2", "b")]))
        leave = st.apply(self._two_rooms([_player("1", "a")]))
        self.assertEqual([(e["seq"], e["kind"], e["player"]["name"]) for e in join],
                         [(1, "join", "b")])
        self.assertEqual([(e["seq"], e["kind"], e["player"]["name"]) for e in leave],
                         [(2, "leave", "b")])
        self.assertEqual(join[0]["room"], "warno-server1")
        self.assertEqual(join[0]["site"], "VPS1")

    def test_unchanged_data_makes_no_events(self):
        st = W.Store()
        st.apply(self._two_rooms([_player("1", "a")]))
        st.apply(self._two_rooms([_player("1", "a")]))
        self.assertEqual(st.seq, 0)

    def test_map_and_phase_changes(self):
        st = W.Store()
        st.apply(self._two_rooms([]))
        ev = st.apply({"VPS1": [self._pub(_room(server={"map": "_2x2_Hesse_1vs1_CONQ_DUEL",
                                                      "game_phase_label": "部署中"}))]})
        self.assertEqual([(e["seq"], e["kind"]) for e in ev], [(1, "map"), (2, "phase")])
        self.assertEqual(ev[0]["to"], "_2x2_Hesse_1vs1_CONQ_DUEL")
        self.assertEqual(ev[1]["to"], "部署中")

    def test_room_and_site_disappear(self):
        st = W.Store()
        st.apply(self._two_rooms([_player("1", "a")]))
        ev = st.apply({})
        self.assertEqual([(e["kind"], e["player"]["name"]) for e in ev], [("leave", "a")])

    def test_snapshot_has_seq_and_rooms(self):
        st = W.Store()
        st.apply(self._two_rooms([_player("1", "a")]))
        snap = st.snapshot()
        self.assertEqual(snap["seq"], 0)
        self.assertEqual([r["container"] for r in snap["sites"]["VPS1"]],
                         ["warno-server1", "warno-server2"])
        self.assertNotIn("47.54.41.213", json.dumps(snap))

    def test_events_after_and_too_old(self):
        st = W.Store(ring_size=3)
        for i in range(5):
            st.apply(self._two_rooms([_player(str(j), "p%d" % j) for j in range(i + 1)]))
        # 第一次取数不记事件，所以一共 4 条（序号 1~4）；环形缓存只留最后 3 条（序号 2、3、4）
        events, ok = st.events_after(0)
        self.assertFalse(ok)   # 0 号之后的那条（序号 1）已经被挤掉了
        self.assertEqual([e["seq"] for e in events], [2, 3, 4])
        events, ok = st.events_after(1)
        self.assertTrue(ok)
        self.assertEqual([e["seq"] for e in events], [2, 3, 4])
        events, ok = st.events_after(3)
        self.assertTrue(ok)
        self.assertEqual([e["seq"] for e in events], [4])
        events, ok = st.events_after(4)
        self.assertTrue(ok)
        self.assertEqual(events, [])

    def test_wait_returns_when_seq_moves(self):
        st = W.Store()

        def later():
            time.sleep(0.15)
            st.apply(self._two_rooms([_player("1", "a")]))

        st.apply(self._two_rooms([]))
        t = threading.Thread(target=later)
        t.start()
        t0 = time.monotonic()
        self.assertEqual(st.wait_for(0, 2.0), 1)
        self.assertLess(time.monotonic() - t0, 1.5)
        t.join()
        self.assertEqual(st.wait_for(1, 0.1), None)


def _free_port():
    s = socket.socket()
    s.bind(("127.0.0.1", 0))
    port = s.getsockname()[1]
    s.close()
    return port


class TestHttp(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.static = tempfile.mkdtemp()
        with open(os.path.join(cls.static, "index.html"), "w", encoding="utf-8") as f:
            f.write("<html>看板</html>")
        cls.store = W.Store()
        cls.port = _free_port()
        cls.httpd, cls.thread = W.serve(cls.store, cls.port, static_dir=cls.static)
        cls.store.apply({"VPS1": [W.public_room(_room(players=[_player("1", "alice")]), "VPS1", "VPS1")]})

    @classmethod
    def tearDownClass(cls):
        cls.httpd.shutdown()
        cls.httpd.server_close()

    def _get(self, path):
        c = http.client.HTTPConnection("127.0.0.1", self.port, timeout=5)
        c.request("GET", path)
        r = c.getresponse()
        body = r.read()
        headers = dict(r.getheaders())
        c.close()
        return r.status, headers, body

    def test_hello(self):
        status, _, body = self._get("/api/hello")
        d = json.loads(body)
        self.assertEqual(status, 200)
        self.assertEqual(d["protocol"], W.PROTOCOL)
        self.assertEqual(d["seq"], self.store.seq)
        self.assertIn("VPS1", d["snapshot"]["sites"])

    def test_poll(self):
        status, _, body = self._get("/api/poll?since=%d" % self.store.seq)
        d = json.loads(body)
        self.assertEqual(status, 200)
        self.assertEqual(d, {"ok": True, "events": [], "last_seq": self.store.seq})

    def test_poll_too_old_gets_snapshot(self):
        """缓存里已经没有客户端要的那段了：直接给全量快照。"""
        st = W.Store(ring_size=2)
        for i in range(4):   # 第一次不记事件，所以是 3 条事件（序号 1~3），缓存只留得下 2、3
            st.apply({"V": [W.public_room(_room(players=[_player(str(j), "p%d" % j) for j in range(i + 1)]), "V", "V")]})
        httpd, _ = W.serve(st, _free_port(), static_dir=self.static)
        try:
            c = http.client.HTTPConnection("127.0.0.1", httpd.server_port, timeout=5)
            c.request("GET", "/api/poll?since=0")
            d = json.loads(c.getresponse().read())
            c.close()
        finally:
            httpd.shutdown()
            httpd.server_close()
        self.assertEqual(d["snapshot"]["seq"], 3)
        self.assertNotIn("events", d)

    def _read_sse(self, port, path, seconds=3.0):
        s = socket.create_connection(("127.0.0.1", port), timeout=seconds)
        s.sendall(("GET %s HTTP/1.1\r\nHost: t\r\n\r\n" % path).encode())
        buf = b""
        end = time.monotonic() + seconds
        while time.monotonic() < end and b"data:" not in buf:
            try:
                chunk = s.recv(4096)
            except socket.timeout:
                break
            if not chunk:
                break
            buf += chunk
        s.close()
        return buf.decode("utf-8", "replace")

    def test_sse_replays_then_waits(self):
        st = W.Store()
        httpd, _ = W.serve(st, _free_port(), static_dir=self.static)
        try:
            st.apply({"V": [W.public_room(_room(players=[_player("1", "a")]), "V", "V")]})
            st.apply({"V": [W.public_room(_room(players=[_player("1", "a"), _player("2", "b")]), "V", "V")]})
            st.apply({"V": [W.public_room(_room(players=[_player("1", "a"), _player("2", "b"), _player("3", "c")]), "V", "V")]})
            text = self._read_sse(httpd.server_port, "/api/events?since=0")
        finally:
            httpd.shutdown()
            httpd.server_close()
        self.assertIn("content-type: text/event-stream", text.lower())
        self.assertIn("id: 1", text)
        self.assertIn("event: join", text)
        self.assertNotIn("event: snapshot", text)

    def test_sse_too_old_sends_snapshot(self):
        st = W.Store(ring_size=1)
        httpd, _ = W.serve(st, _free_port(), static_dir=self.static)
        try:
            st.apply({"V": [W.public_room(_room(players=[_player("1", "a")]), "V", "V")]})
            st.apply({"V": [W.public_room(_room(players=[_player("1", "a"), _player("2", "b")]), "V", "V")]})
            st.apply({"V": [W.public_room(_room(players=[_player("1", "a"), _player("2", "b"), _player("3", "c")]), "V", "V")]})
            text = self._read_sse(httpd.server_port, "/api/events?since=0")
        finally:
            httpd.shutdown()
            httpd.server_close()
        self.assertIn("event: snapshot", text)
        self.assertIn('"seq":2', text)

    def test_sse_honours_last_event_id_header(self):
        """浏览器断线重连时带的是请求头 Last-Event-ID，不是问号参数。"""
        st = W.Store()
        httpd, _ = W.serve(st, _free_port(), static_dir=self.static)
        try:
            st.apply({"V": [W.public_room(_room(players=[_player("1", "a")]), "V", "V")]})
            st.apply({"V": [W.public_room(_room(players=[_player("1", "a"), _player("2", "b")]), "V", "V")]})
            st.apply({"V": [W.public_room(_room(players=[_player("1", "a"), _player("2", "b"), _player("3", "c")]), "V", "V")]})
            s = socket.create_connection(("127.0.0.1", httpd.server_port), timeout=3)
            s.sendall(b"GET /api/events HTTP/1.1\r\nHost: t\r\nLast-Event-ID: 1\r\n\r\n")
            buf = b""
            while b"data:" not in buf:
                chunk = s.recv(4096)
                if not chunk:
                    break
                buf += chunk
            s.close()
            text = buf.decode("utf-8", "replace")
        finally:
            httpd.shutdown()
            httpd.server_close()
        self.assertIn('"seq":2', text)
        self.assertNotIn('"seq":1', text.split("data:")[-1])

    def test_sse_sends_ping_as_a_event(self):
        """心跳要能让浏览器收到（纯注释行浏览器不会告诉网页），网页靠它显示「数据 N 秒前」。"""
        old = W.HEARTBEAT_S
        W.HEARTBEAT_S = 1
        try:
            httpd, _ = W.serve(W.Store(), _free_port(), static_dir=self.static)
            try:
                s = socket.create_connection(("127.0.0.1", httpd.server_port), timeout=5)
                s.sendall(b"GET /api/events?since=0 HTTP/1.1\r\nHost: t\r\n\r\n")
                buf = b""
                end = time.monotonic() + 4
                while time.monotonic() < end and b"event: ping" not in buf:
                    try:
                        chunk = s.recv(4096)
                    except socket.timeout:
                        break
                    if not chunk:
                        break
                    buf += chunk
                s.close()
                text = buf.decode("utf-8", "replace")
            finally:
                httpd.shutdown()
                httpd.server_close()
        finally:
            W.HEARTBEAT_S = old
        self.assertIn("event: ping", text)
        self.assertNotIn("id:", text.split("event: ping")[0].split(": connected")[-1])

    def test_command_line_start_with_demo_data(self):
        """按说明书上的命令行方式启动（不经过测试环境），要能起来并给出假数据。"""
        import subprocess
        port = _free_port()
        p = subprocess.Popen(
            [sys.executable, os.path.join(ROOT, "web", "warno_web.py"), "--demo", "--port", str(port)],
            stdout=subprocess.PIPE, stderr=subprocess.PIPE)
        try:
            deadline = time.monotonic() + 10
            data = None
            while time.monotonic() < deadline:
                try:
                    c = http.client.HTTPConnection("127.0.0.1", port, timeout=2)
                    c.request("GET", "/api/hello")
                    data = json.loads(c.getresponse().read())
                    c.close()
                    break
                except OSError:
                    time.sleep(0.1)
            self.assertIsNotNone(data, "服务没有在 10 秒内启动")
            self.assertEqual(data["protocol"], W.PROTOCOL)
            self.assertIn("演示", data["snapshot"]["sites"])
            self.assertEqual(data["snapshot"]["sites"]["演示"][0]["players_max"], 20)
        finally:
            p.terminate()
            p.wait(timeout=5)

    def test_static_and_no_escape(self):
        status, headers, body = self._get("/")
        self.assertEqual(status, 200)
        self.assertIn("看板", body.decode("utf-8"))
        self.assertIn("text/html", headers["Content-Type"])
        status, _, _ = self._get("/../config.json")
        self.assertIn(status, (400, 404))
        status, _, _ = self._get("/api/nope")
        self.assertEqual(status, 404)


if __name__ == "__main__":
    unittest.main()
