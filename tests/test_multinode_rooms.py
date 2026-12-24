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
        self.assertIsNone(store.get_room_passwords().get("warno-server1"))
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


def _plain_state_room(site, container, password_plain=None, boot=1, include_plain=True):
    rid = "%s/%s" % (site, container)
    room = {
        "id": rid, "site": site, "container": container,
        "name": "%s %s" % (site, container), "map": "_3x3_Airport_10vs10_CONQ",
        "phase": "等待玩家", "phase_key": "lobby", "running": True, "log_ok": True,
        "players_max": 20, "players_online": 0, "source": "log",
        "checked_at": 1.0, "updated_at": 1.0, "players": [],
        "settings": {"ServerName": "Room", "Password": "已设置" if include_plain and password_plain else ""},
        "password_set": bool(include_plain and password_plain),
        "boot_count": boot,
    }
    if include_plain:
        room["password_plain"] = "" if password_plain is None else password_plain
    return room


class TestPasswordPlainSyncAndCanonicalKeys(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        from web import auth_db as A
        self.db = A.AuthDB(os.path.join(self.tmp.name, "web.db"))

    def tearDown(self):
        self.db.close()
        self.tmp.cleanup()

    def test_legacy_bare_key_migrates_to_canonical_site_container(self):
        """多节点历史裸容器名可唯一映射时迁移到 site/container 并清理旧 key。"""
        self.db.set_room_kv("warno-server5", "Password", "LegacyPw")
        self.db.set_room_kv("warno-server1", "Password", "AmbigPw")
        store = W.Store(rich_events=True, auth_db=self.db)
        store.apply({
            "VPS1": [
                _plain_state_room("VPS1", "warno-server1", None, include_plain=False),
                _plain_state_room("VPS1", "warno-server5", None, include_plain=False),
            ],
            "VPS3": [
                _plain_state_room("VPS3", "warno-server1", None, include_plain=False),
            ],
        })
        pws = store.get_room_passwords()
        self.assertEqual(pws.get("VPS1/warno-server5"), "LegacyPw")
        self.assertNotIn("warno-server5", pws)
        # 同名容器在两个节点都存在：无法唯一映射，保持原样不误迁移
        self.assertEqual(pws.get("warno-server1"), "AmbigPw")
        db_map = self.db.get_all_room_kv("Password")
        self.assertEqual(db_map.get("VPS1/warno-server5"), "LegacyPw")
        self.assertNotIn("warno-server5", db_map)
        self.assertEqual(db_map.get("warno-server1"), "AmbigPw")

    def test_canonical_key_not_overwritten_by_legacy_bare_key(self):
        self.db.set_room_kv("VPS1/warno-server5", "Password", "CanonPw")
        self.db.set_room_kv("warno-server5", "Password", "StaleBare")
        store = W.Store(rich_events=True, auth_db=self.db)
        store.apply({
            "VPS1": [_plain_state_room("VPS1", "warno-server5", None, include_plain=False)],
            "VPS3": [_plain_state_room("VPS3", "warno-server1", None, include_plain=False)],
        })
        pws = store.get_room_passwords()
        self.assertEqual(pws.get("VPS1/warno-server5"), "CanonPw")
        self.assertNotIn("warno-server5", pws)
        db_map = self.db.get_all_room_kv("Password")
        self.assertEqual(db_map.get("VPS1/warno-server5"), "CanonPw")
        self.assertNotIn("warno-server5", db_map)

    def test_single_node_canonical_key_preserves_site_container(self):
        store = W.Store(rich_events=True, auth_db=self.db)
        store.apply({"VPS1": [_plain_state_room("VPS1", "warno-server1", None, include_plain=False)]})
        self.assertEqual(store.canonical_room_key("VPS1/warno-server1"), "VPS1/warno-server1")
        self.assertEqual(store.canonical_room_key("warno-server1"), "warno-server1")
        store.set_room_password("VPS1/warno-server1", "SinglePw")
        pws = store.get_room_passwords()
        self.assertEqual(pws.get("VPS1/warno-server1"), "SinglePw")
        self.assertNotIn("warno-server1", pws)

    def test_multinode_startup_race_preserves_canonical_and_defers_ambiguous_bare(self):
        """多节点启动时 VPS1 先于 VPS3 上报：绝不剥离 VPS1/xxx，也不误迁移重名裸键。"""
        self.db.set_room_kv("VPS1/warno-server1", "Password", "Vps1Pw")
        self.db.set_room_kv("warno-server5", "Password", "Bare5Pw")
        self.db.set_room_kv("warno-server2", "Password", "Ambig2Pw")
        store = W.Store(rich_events=True, auth_db=self.db, expected_sites=["VPS1", "VPS3"])
        for rm, pw in self.db.get_all_room_kv("Password").items():
            store.set_room_password(rm, pw)
        # 仅 VPS1 先回报：VPS1/warno-server1 绝不降级，裸键暂不迁移
        store.apply_site("VPS1", [
            _plain_state_room("VPS1", "warno-server1", None, include_plain=False),
            _plain_state_room("VPS1", "warno-server2", None, include_plain=False),
            _plain_state_room("VPS1", "warno-server5", None, include_plain=False),
        ])
        pws_mid = store.get_room_passwords()
        self.assertEqual(pws_mid.get("VPS1/warno-server1"), "Vps1Pw")
        self.assertEqual(pws_mid.get("warno-server2"), "Ambig2Pw")
        self.assertEqual(pws_mid.get("warno-server5"), "Bare5Pw")
        # VPS3 回报后全站点就位：唯一的 warno-server5 迁到 VPS1/warno-server5，重名的 warno-server2 保持不动
        store.apply_site("VPS3", [
            _plain_state_room("VPS3", "warno-server1", None, include_plain=False),
            _plain_state_room("VPS3", "warno-server2", None, include_plain=False),
        ])
        pws = store.get_room_passwords()
        self.assertEqual(pws.get("VPS1/warno-server1"), "Vps1Pw")
        self.assertEqual(pws.get("VPS1/warno-server5"), "Bare5Pw")
        self.assertNotIn("warno-server5", pws)
        self.assertEqual(pws.get("warno-server2"), "Ambig2Pw")

    def test_apply_syncs_password_plain_to_store_db_and_sse(self):
        store = W.Store(rich_events=True, auth_db=self.db)
        store.apply({"VPS1": [_plain_state_room("VPS1", "warno-server1", "Plain#1")]})
        self.assertEqual(store.get_room_passwords().get("VPS1/warno-server1"), "Plain#1")
        self.assertEqual(self.db.get_all_room_kv("Password").get("VPS1/warno-server1"), "Plain#1")
        evs, _ = store.events_after(0)
        self.assertTrue(any(
            e["kind"] == "room_password" and e.get("password") == "Plain#1" for e in evs
        ))
        # 公开快照绝不带 password_plain 明文，仅给 password_set 与占位
        snap_text = json.dumps(store.snapshot(), ensure_ascii=False)
        self.assertNotIn("Plain#1", snap_text)
        self.assertNotIn("password_plain", snap_text)
        snap_room = store.snapshot()["sites"]["VPS1"][0]
        self.assertTrue(snap_room["password_set"])
        self.assertEqual(snap_room["settings"]["Password"], "已设置")

        # 相同值重复上报不重复广播
        seq_before = store.seq
        store.apply({"VPS1": [_plain_state_room("VPS1", "warno-server1", "Plain#1")]})
        self.assertEqual(store.seq, seq_before)

        # 采集器上报新密码：三通道同步并推送新事件
        self.db.set_room_kv("VPS1/warno-server1", "Password", "OldBroken")
        store.apply({"VPS1": [_plain_state_room("VPS1", "warno-server1", "Plain#2")]})
        self.assertEqual(store.get_room_passwords().get("VPS1/warno-server1"), "Plain#2")
        self.assertEqual(self.db.get_all_room_kv("Password").get("VPS1/warno-server1"), "Plain#2")
        evs, _ = store.events_after(seq_before)
        self.assertTrue(any(
            e["kind"] == "room_password" and e.get("password") == "Plain#2" for e in evs
        ))

        # 上报空密码：清空内存、SQLite 并广播清空事件
        store.apply({"VPS1": [_plain_state_room("VPS1", "warno-server1", "")]})
        self.assertIsNone(store.get_room_passwords().get("VPS1/warno-server1"))
        self.assertNotIn("VPS1/warno-server1", self.db.get_all_room_kv("Password"))
        evs, _ = store.events_after(seq_before)
        self.assertTrue(any(
            e["kind"] == "room_password" and e.get("password") == "" for e in evs
        ))

    def test_boot_restart_syncs_with_latest_password_plain(self):
        store = W.Store(rich_events=True, auth_db=self.db)
        store.apply({"VPS1": [_plain_state_room("VPS1", "warno-server1", "RuntimePw", boot=1)]})
        self.assertEqual(store.get_room_passwords().get("VPS1/warno-server1"), "RuntimePw")
        # 重启后变量文件带默认密码：保留并同步默认密码，而不是无脑清空
        store.apply({"VPS1": [_plain_state_room("VPS1", "warno-server1", "IniDefaultPw", boot=2)]})
        self.assertEqual(store.get_room_passwords().get("VPS1/warno-server1"), "IniDefaultPw")
        self.assertEqual(self.db.get_all_room_kv("Password").get("VPS1/warno-server1"), "IniDefaultPw")
        # 重启后无默认密码：清空
        store.apply({"VPS1": [_plain_state_room("VPS1", "warno-server1", "", boot=3)]})
        self.assertIsNone(store.get_room_passwords().get("VPS1/warno-server1"))
        self.assertNotIn("VPS1/warno-server1", self.db.get_all_room_kv("Password"))

    def test_clear_password_after_boot_accepts_password_plain(self):
        store = W.Store(rich_events=True, auth_db=self.db)
        store.apply({"VPS1": [_plain_state_room("VPS1", "warno-server1", "OldPw", boot=1)]})
        store.clear_password_after_boot("VPS1", "warno-server1", "DefaultPw")
        self.assertEqual(store.get_room_passwords().get("VPS1/warno-server1"), "DefaultPw")
        store.clear_password_after_boot("VPS1", "warno-server1", "")
        self.assertIsNone(store.get_room_passwords().get("VPS1/warno-server1"))

    def test_events_filtered_by_allowed_rooms_for_all_roles(self):
        store = W.Store(rich_events=True, auth_db=self.db)
        store.apply({
            "VPS1": [
                _plain_state_room("VPS1", "warno-server1", "P1"),
                _plain_state_room("VPS1", "warno-server2", "P2"),
            ],
            "VPS3": [_plain_state_room("VPS3", "warno-server1", "P3")],
        })
        evs, complete, _seq = store.events_after_with_seq(
            0, allowed_rooms=["VPS1/warno-server1"]
        )
        self.assertTrue(complete)
        pw_evs = [e for e in evs if e["kind"] == "room_password"]
        self.assertTrue(pw_evs)
        self.assertTrue(all(e.get("room_id") == "VPS1/warno-server1" for e in pw_evs))
        pws = store.get_room_passwords(allowed_rooms=["VPS1/warno-server1"])
        self.assertEqual(pws, {"VPS1/warno-server1": "P1"})


if __name__ == "__main__":
    unittest.main()
