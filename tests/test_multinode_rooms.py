# -*- coding: utf-8 -*-
"""BUG-039 多节点重名容器防串房 + BUG-035 地图池兜底 + BUG-038 提速回归单测。

重点覆盖 VPS1（warno-server1~10）与 VPS3（warno-server1~4）容器名重合时，
全链路必须按 site/container 精确命中，绝不能张冠李戴。
"""

import json
import os
import sys
import tempfile
import unittest

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
if ROOT not in sys.path:
    sys.path.insert(0, ROOT)

from web import warno_web as W


class _FakeClient(object):
    """假采集器：记录收到的容器名，证明发给采集器的永远是裸名。"""

    def __init__(self, name, containers):
        self.name = name
        self.containers = list(containers)
        self.rcon_calls = []
        self.bans_calls = []
        self.restart_calls = []

    def states(self, full=False):
        return {
            "ok": True,
            "agent_version": "0.2.2",
            "containers": {
                c: {"agent_version": "0.2.2", "container": c,
                    "server": {"settings": {"ServerName": "%s-%s" % (self.name, c)},
                               "map": "_4x2_DarkStream_10vs10_CONQ", "boot_count": 1},
                    "online_players": [], "container_running": True, "log_ok": True}
                for c in self.containers
            },
            "deckguard": {"ok": True, "config": {}},
        }

    def _get(self, path):
        if path == "/servers":
            return {"ok": True, "containers": list(self.containers)}
        raise AssertionError("不应回退到逐房接口: %s" % path)

    def room(self, container, full=False):
        raise AssertionError("批量 /states 可用时不应逐房拉取: %s" % container)

    def deckguard(self):
        return {"ok": True, "config": {}}

    def rcon(self, room, cmd):
        self.rcon_calls.append((room, cmd))
        return {"ok": True, "reply": "Ok."}

    def bans(self, room):
        self.bans_calls.append(room)
        return {"ok": True, "room": room, "bans": {}}

    def restart(self, rooms):
        self.restart_calls.append(list(rooms))
        return {"ok": True, "results": {r: "ok" for r in rooms}}

    def ban_sync(self, rooms, add_ids=None, hours=24, remove_ids=None, merge_all=True, add_map=None):
        self.bans_calls.append(("sync", list(rooms)))
        return {"ok": True, "results": {}, "total_bans": 0}


def _make_source(monkey_rooms=True):
    src = W.ConfigSource.__new__(W.ConfigSource)
    src.deck_engine = None
    src._room_lock = __import__("threading").Lock()
    src._room_clients = {}
    src._bare_clients = {}
    src._bare_conflict = set()
    src._last_rooms = {}
    src._poke_events = {}
    c1 = _FakeClient("VPS1", ["warno-server1", "warno-server2", "warno-server5"])
    c3 = _FakeClient("VPS3", ["warno-server1", "warno-server2"])
    src.clients = [("VPS1", c1), ("VPS3", c3)]
    for n, _ in src.clients:
        src._poke_events[n] = __import__("threading").Event()
    return src, c1, c3


class TestMultiNodeRoomIdentity(unittest.TestCase):
    def setUp(self):
        self.src, self.c1, self.c3 = _make_source()
        self.src.fetch()

    def test_room_id_routes_to_correct_node(self):
        """VPS1/warno-server1 与 VPS3/warno-server1 必须落到各自节点。"""
        self.assertIs(self.src.client_for_room("VPS1/warno-server1"), self.c1)
        self.assertIs(self.src.client_for_room("VPS3/warno-server1"), self.c3)
        self.assertIs(self.src.client_for_room("VPS1/warno-server5"), self.c1)

    def test_bare_name_ambiguous_is_rejected(self):
        """重名裸容器名一律不给路由，逼迫前端用 room_id。"""
        self.assertIsNone(self.src.client_for_room("warno-server1"))
        self.assertIsNone(self.src.client_for_room("warno-server2"))
        self.assertIn("warno-server1", self.src._bare_conflict)

    def test_unique_bare_name_still_works(self):
        """全局唯一的裸名继续兼容（旧数据/旧链接）。"""
        self.assertIs(self.src.client_for_room("warno-server5"), self.c1)

    def test_ops_backend_sends_bare_container_to_agent(self):
        """路由按 room_id 精确命中，但发给采集器的永远是裸容器名。"""
        from web.ops_bridge import AgentClientOpsBackend
        ops = AgentClientOpsBackend(self.src.client_for_room)
        ops.send_rcon("VPS3/warno-server1", "display_all_clients")
        ops.send_rcon("VPS1/warno-server1", "display_all_clients")
        self.assertEqual(self.c3.rcon_calls, [("warno-server1", "display_all_clients")])
        self.assertEqual(self.c1.rcon_calls, [("warno-server1", "display_all_clients")])

    def test_cross_node_ban_sync_splits_by_node(self):
        """跨节点封禁同步必须按节点分桶，两台的同名房间互不串。"""
        from web.ops_bridge import AgentClientOpsBackend
        ops = AgentClientOpsBackend(self.src.client_for_room)
        ops.ban_sync_persist(
            ["VPS1/warno-server1", "VPS3/warno-server1"],
            add_ids=["1001"], hours=24, merge_all=True,
        )
        self.assertIn(("sync", ["warno-server1"]), self.c1.bans_calls)
        self.assertIn(("sync", ["warno-server1"]), self.c3.bans_calls)

    def test_guard_config_uses_bare_name_key(self):
        """保安配置在采集器侧以裸名为键，查询时必须剥离 site 前缀。"""
        from web.ops_bridge import AgentClientOpsBackend
        self.c3.deckguard = lambda: {
            "ok": True,
            "config": {"warno-server1": {"enabled": True, "banned": [{"id": 93, "name": "BMP-2"}]}},
        }
        ops = AgentClientOpsBackend(self.src.client_for_room)
        res = ops.get_guard("VPS3/warno-server1")
        self.assertTrue(res["enabled"])
        self.assertEqual(len(res["banned"]), 1)
        self.assertEqual(res["room"], "VPS3/warno-server1")


class TestRoomPermissionCompat(unittest.TestCase):
    def test_allow_room_accepts_both_forms(self):
        self.assertTrue(W._allow_room("VPS1/warno-server1", ["VPS1/warno-server1"]))
        self.assertTrue(W._allow_room("VPS1/warno-server1", ["warno-server1"]))  # 旧裸名授权
        self.assertFalse(W._allow_room("VPS1/warno-server1", ["warno-server2"]))
        self.assertTrue(W._allow_room("anything", ["*"]))
        self.assertTrue(W._allow_room("anything", None))

    def test_auth_db_can_accepts_both_forms(self):
        from web import auth_db as A
        u = {"enabled": True, "role": "moderator",
             "permissions": ["view", "ban"], "allowed_rooms": ["VPS3/warno-server1"]}
        self.assertTrue(A.AuthDB.can(u, "ban", room="VPS3/warno-server1"))
        self.assertFalse(A.AuthDB.can(u, "ban", room="VPS1/warno-server1"))
        u2 = dict(u, allowed_rooms=["warno-server1"])
        self.assertTrue(A.AuthDB.can(u2, "ban", room="VPS1/warno-server1"))
        self.assertTrue(A.AuthDB.can(u2, "ban", room="VPS3/warno-server1"))


class TestBatchStatesAndPoke(unittest.TestCase):
    def test_fetch_uses_single_batch_request(self):
        """BUG-038：批量接口可用时绝不逐房拉取。"""
        src, c1, c3 = _make_source()
        sites, status = src.fetch()
        self.assertTrue(status["VPS1"]["ok"])
        self.assertEqual(status["VPS1"]["agent_version"], "0.2.2")
        ids = {r["id"] for r in sites["VPS1"]}
        self.assertIn("VPS1/warno-server1", ids)
        self.assertIn("VPS3/warno-server1", {r["id"] for r in sites["VPS3"]})

    def test_falls_back_when_agent_has_no_states_endpoint(self):
        """旧采集器没有 /states（404）时自动退回逐房拉取。"""
        src, c1, c3 = _make_source()

        def boom(full=False):
            raise RuntimeError("404")

        c1.states = boom
        c1.room = lambda container, full=False: {
            "agent_version": "0.2.1", "container": container,
            "server": {"settings": {}, "map": "", "boot_count": 1},
            "online_players": [], "container_running": True, "log_ok": True,
        }
        rooms, st = src.fetch_one("VPS1")
        self.assertTrue(st["ok"])
        self.assertEqual(len(rooms), 3)

    def test_poke_room_wakes_the_right_site(self):
        src, c1, c3 = _make_source()
        src.fetch()
        src.poke_room("VPS3/warno-server1")
        self.assertTrue(src.poke_event("VPS3").is_set())
        self.assertFalse(src.poke_event("VPS1").is_set())

    def test_poke_room_by_unique_bare_name(self):
        src, c1, c3 = _make_source()
        src.fetch()
        src.poke_room("warno-server5")
        self.assertTrue(src.poke_event("VPS1").is_set())


class TestMapsListFallback(unittest.TestCase):
    def test_falls_back_to_meta_when_data_missing(self):
        """BUG-035：data/ 不入库不随包分发，缺失时必须回退到 meta/。"""
        missing = os.path.join(tempfile.gettempdir(), "no_such_dir_xyz", "maps_pool.json")
        out = W.load_maps_list(missing)
        self.assertGreater(len(out), 100)
        self.assertTrue(all(m.get("code") and m.get("zh") for m in out))

    def test_falls_back_to_meta_maps_json(self):
        """meta/maps_pool.json 也不在时，最后回退 meta/maps.json。"""
        import unittest.mock as m
        with m.patch.object(W, "_parse_maps_pool", lambda p: None):
            out = W.load_maps_list()
        self.assertGreater(len(out), 100)
        self.assertIn("mode", out[0])

    def test_all_official_sizes_and_modes_present(self):
        out = W.load_maps_list()
        modes = {x["mode"] for x in out}
        self.assertTrue(modes <= {"CONQ", "DEST"})
        self.assertGreater(len(out), 100)


class TestBootCountClearsPassword(unittest.TestCase):
    def test_boot_count_growth_clears_room_password(self):
        """BUG-037：外部/看门狗重启后房密缓存必须自动清掉并广播。"""
        store = W.Store(rich_events=True)
        rid = "VPS1/warno-server1"

        def room(boot):
            return {
                "id": rid, "site": "VPS1", "container": "warno-server1",
                "name": "Hanover 1", "map": "_4x2_DarkStream_10vs10_CONQ",
                "phase": "等待玩家", "phase_key": "lobby", "running": True, "log_ok": True,
                "players_max": 20, "players_online": 0, "source": "log",
                "checked_at": 1.0, "updated_at": 1.0, "players": [],
                "settings": {"NbMaxPlayer": 20}, "password_set": True, "boot_count": boot,
            }

        store.apply({"VPS1": [room(1)]})
        store.set_room_password(rid, "222")
        self.assertEqual(store.get_room_passwords().get(rid), "222")
        store.apply({"VPS1": [room(2)]})   # 重启了
        self.assertIsNone(store.get_room_passwords().get(rid))
        evs, _ = store.events_after(0)
        self.assertTrue(any(e["kind"] == "room_password" and e.get("password") == "" for e in evs))

    def test_apply_site_keeps_other_sites(self):
        """独立轮询线程只刷新一个站点时，其他站点原样保留。"""
        store = W.Store(rich_events=True)

        def room(site, c):
            return {
                "id": "%s/%s" % (site, c), "site": site, "container": c,
                "name": "%s %s" % (site, c), "map": "", "phase": "", "phase_key": None,
                "running": True, "log_ok": True, "players_max": 20, "players_online": 0,
                "source": "log", "checked_at": 1.0, "updated_at": 1.0, "players": [],
            }

        store.apply({"VPS1": [room("VPS1", "warno-server1")],
                     "VPS3": [room("VPS3", "warno-server1")]})
        store.apply_site("VPS3", [room("VPS3", "warno-server1")], {"ok": True})
        snap = store.snapshot()
        self.assertEqual(len(snap["sites"]["VPS1"]), 1)
        self.assertEqual(len(snap["sites"]["VPS3"]), 1)


if __name__ == "__main__":
    unittest.main()
