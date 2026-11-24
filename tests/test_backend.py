# -*- coding: utf-8 -*-
"""临时版控制器后台测试。

覆盖 brief 要求：
  * guard decision 六态
  * ban scope 映射
  * （空房自动重启已移到采集器，桌面端不再计时）
  * 审计写失败显式（fail-closed）
  * paste_check 坏码拒绝
跑：py -3 -m unittest discover tests -v
"""

import os
import sys
import tempfile
import unittest
from unittest import mock

HERE = os.path.dirname(os.path.abspath(__file__))
DEV2 = os.path.dirname(HERE)
sys.path.insert(0, DEV2)

import backend            # noqa: E402
import guardcore          # noqa: E402
from tests.fakes_v2 import fake_agent, make_controller  # noqa: E402


def make_code(div, cards, tail="000010", xpW=2, unitW=12):
    d = {"version": 1, "modded": 0, "division": div, "cards": cards,
         "xpW": xpW, "unitW": unitW, "tail": tail}
    return guardcore.serialize_deck(d)


class FakeRcon:
    def __init__(self, reply="Ok."):
        self.reply = reply
        self.sent = []

    def set_player(self, pid, key, value):
        self.sent.append((pid, key, value))
        return self.reply

    def kick(self, pid):
        return self.reply

    def ban(self, pid, hours):
        return self.reply

    def unban(self, pid):
        return self.reply

    def close(self):
        pass


def fresh_ctl():
    import json
    import os
    tmp = tempfile.mkdtemp(prefix="warno_ctl_test_")
    cfg = {"groups": [{"id": "g1", "name": "T", "servers": [
        {"id": "site1", "name": "T1", "host": "127.0.0.1", "port": 20000,
         "rcon_password": "x", "rooms": {}}]}],
        "data_dir": tmp}
    with open(os.path.join(tmp, "config.json"), "w", encoding="utf-8") as f:
        json.dump(cfg, f)
    return backend.Controller(base_dir=tmp, start_threads=False), tmp


class TestGuardDecision(unittest.TestCase):
    def setUp(self):
        self.meta = {91: {"coal": 0, "playable": True}}

    def _filter(self, code, banned):
        return guardcore.guard_filter(code, banned, None, {})

    def test_noop(self):
        code = make_code(91, [{"xp": 0, "uid": 100, "tid": 0}])
        r = self._filter(code, set())
        self.assertEqual(guardcore.guard_decision(r, self.meta), "noop")

    def test_push(self):
        code = make_code(91, [{"xp": 0, "uid": 100, "tid": 0}, {"xp": 0, "uid": 200, "tid": 0}])
        r = self._filter(code, {100})
        self.assertEqual(guardcore.guard_decision(r, self.meta), "push")
        self.assertEqual(r["removedCount"], 1)
        self.assertEqual(r["keptCount"], 1)
        self.assertTrue(r["newCode"])

    def test_skip_invalid(self):
        r = guardcore.guard_filter("!!!bad!!!", {100}, None, {})
        self.assertFalse(r["ok"])
        self.assertEqual(guardcore.guard_decision(r, self.meta), "skip_invalid")

    def test_skip_strat(self):
        code = make_code(999999, [{"xp": 0, "uid": 100, "tid": 0}, {"xp": 0, "uid": 200, "tid": 0}])
        r = self._filter(code, {100})
        self.assertEqual(guardcore.guard_decision(r, self.meta), "skip_strat")

    def test_degrade_complex(self):
        code = make_code(91, [{"xp": 0, "uid": 100, "tid": 0}, {"xp": 0, "uid": 200, "tid": 0}],
                         tail="000010101")
        r = self._filter(code, {100})
        self.assertTrue(r["complexTail"])
        self.assertEqual(guardcore.guard_decision(r, self.meta), "degrade_complex")

    def test_degrade_emptied(self):
        code = make_code(91, [{"xp": 0, "uid": 100, "tid": 0}])
        r = self._filter(code, {100})
        self.assertTrue(r["emptied"])
        self.assertEqual(guardcore.guard_decision(r, self.meta), "degrade_emptied")

    def test_banned_names_fourth_param(self):
        code = make_code(91, [{"xp": 0, "uid": 100, "tid": 0}, {"xp": 0, "uid": 200, "tid": 0}])
        r = guardcore.guard_filter(code, {100}, None, {100: "BMP-2"})
        self.assertEqual(r["removed"][0]["name"], "BMP-2")

    def test_push_gate_anti_loop(self):
        code = make_code(91, [{"xp": 0, "uid": 100, "tid": 0}, {"xp": 0, "uid": 200, "tid": 0}])
        r = self._filter(code, {100})
        decision, reason = backend.push_gate(r, self.meta, r["newCode"])
        self.assertEqual(decision, "noop")
        self.assertIn("防循环", reason)
        decision, _ = backend.push_gate(r, self.meta, None)
        self.assertEqual(decision, "push")


class TestBanScope(unittest.TestCase):
    def test_room(self):
        self.assertEqual(backend.ban_scope_rooms(["1", "2", "3"], "2", "room"), ["2"])

    def test_all(self):
        self.assertEqual(backend.ban_scope_rooms(["1", "2", "3"], "2", "all"), ["1", "2", "3"])

    def test_room_missing(self):
        self.assertEqual(backend.ban_scope_rooms(["1", "2"], "9", "room"), [])


class TestAudit(unittest.TestCase):
    def test_append_and_list(self):
        tmp = tempfile.mkdtemp()
        a = backend.AuditLog(os.path.join(tmp, "audit.jsonl"), user="tester")
        ok, err = a.append("site1", "3", "kick", "123", {}, "ok")
        self.assertTrue(ok, err)
        items = a.list()
        self.assertEqual(len(items), 1)
        self.assertEqual(items[0]["action"], "kick")
        self.assertEqual(items[0]["user"], "tester")

    def test_write_failure_explicit(self):
        tmp = tempfile.mkdtemp()
        # 把"文件"路径占成一个目录 → 追加必然失败
        bad = os.path.join(tmp, "audit.jsonl")
        os.makedirs(bad)
        a = backend.AuditLog(bad)
        ok, err = a.append("s", "r", "kick", "1", {}, "ok")
        self.assertFalse(ok)
        self.assertIn("审计写入失败", err)
        wok, werr = a.writable()
        self.assertFalse(wok)
        self.assertIn("审计写入失败", werr)

    def test_filter(self):
        tmp = tempfile.mkdtemp()
        a = backend.AuditLog(os.path.join(tmp, "a.jsonl"))
        a.append("site1", "3", "kick", "1", {}, "ok")
        a.append("site1", "4", "ban", "2", {}, "ok")
        self.assertEqual(len(a.list({"room": "3"})), 1)
        self.assertEqual(len(a.list({"action": "ban"})), 1)


class TestPushFailClosed(unittest.TestCase):
    def _setup(self, ctl):
        sid = ctl.site_id
        code = make_code(91, [{"xp": 0, "uid": 100, "tid": 0}, {"xp": 0, "uid": 200, "tid": 0}])
        ctl.cache[sid]["rooms"] = {"1": {"room": "1", "container": "warno-server1",
                                         "online": 1, "max": 20, "phase": "战斗中",
                                         "map": "", "uptime": 999}}
        ctl.cache[sid]["players"] = {"123": {"id": "123", "name": "Tester", "room": "1",
                                             "online": True, "code": code, "div": 91,
                                             "deck_seq": 1}}
        ctl.guard_cfg.setdefault(sid, {})["1"] = {"enabled": True,
                                                  "banned": [{"id": 100, "name": "BMP-2"}]}
        return code

    def test_audit_failure_blocks_push(self):
        ctl, tmp = fresh_ctl()
        self._setup(ctl)
        # 审计路径占成目录 → 不可写
        os.remove(ctl.audit.path) if os.path.isfile(ctl.audit.path) else None
        os.makedirs(ctl.audit.path)
        fake = FakeRcon()
        ctl._rcon_for = lambda *a, **k: fake
        r = ctl.action("push_clean", {"pid": "123"})
        self.assertFalse(r["ok"])
        self.assertIn("审计", r["reason"])
        self.assertEqual(fake.sent, [])   # fail-closed：根本没发 RCON

    def test_push_success(self):
        ctl, tmp = fresh_ctl()
        self._setup(ctl)
        fake = FakeRcon("Ok.")
        ctl._rcon_for = lambda *a, **k: fake
        r = ctl.action("push_clean", {"pid": "123"})
        self.assertTrue(r["ok"], r)
        self.assertEqual(r["removed"], 1)
        self.assertEqual(r["kept"], 1)
        self.assertEqual(len(fake.sent), 1)
        self.assertEqual(fake.sent[0][1], "PlayerDeckContent")
        self.assertEqual(ctl.last_pushed[(ctl.site_id, "123")], fake.sent[0][2])
        self.assertTrue(ctl.audit.list())

    def test_strat_never_push(self):
        ctl, tmp = fresh_ctl()
        self._setup(ctl)
        code = make_code(999999, [{"xp": 0, "uid": 100, "tid": 0}, {"xp": 0, "uid": 200, "tid": 0}])
        ctl.cache[ctl.site_id]["players"]["123"]["code"] = code
        fake = FakeRcon()
        ctl._rcon_for = lambda *a, **k: fake
        r = ctl.action("push_clean", {"pid": "123"})
        self.assertFalse(r["ok"])
        self.assertEqual(r["decision"], "skip_strat")
        self.assertEqual(fake.sent, [])


class TestPasteCheck(unittest.TestCase):
    def test_bad_code_rejected(self):
        ctl, tmp = fresh_ctl()
        api = backend.Api(ctl)
        r = api.paste_check("!!!not-base64!!!")
        self.assertFalse(r["ok"])
        self.assertIn("无效", r["error"])

    def test_empty_code_rejected(self):
        ctl, tmp = fresh_ctl()
        r = backend.Api(ctl).paste_check("")
        self.assertFalse(r["ok"])

    def test_good_code(self):
        ctl, tmp = fresh_ctl()
        code = make_code(91, [{"xp": 1, "uid": 2167, "tid": 0}])
        r = backend.Api(ctl).paste_check(code)
        self.assertTrue(r["ok"])
        self.assertEqual(r["div"], 91)
        self.assertEqual(len(r["cards"]), 1)


class TestGuardCfgValidate(unittest.TestCase):
    def setUp(self):
        self.ctl = make_controller(start_threads=False, agent=True)
        self.addCleanup(self.ctl._test_tmp.cleanup)
        self.addCleanup(self.ctl.stop)
        self.agent = fake_agent()
        self.agent.deckguard.return_value = {'ok': True, 'config': {}}
        self.agent.empty_restart.return_value = {'ok': True, 'enabled': True}
        self.agent.set_deckguard.return_value = {'ok': True}
        self.ctl._agent_for = mock.Mock(return_value=self.agent)

    def test_id_name_mismatch_rejected(self):
        r = self.ctl.set_guard_cfg("1", True, [{"id": 2167, "name": "不存在的名字"}])
        self.assertFalse(r["ok"])
        self.assertIn("不匹配", r["error"])

    def test_valid_save(self):
        name = self.ctl.unit_names[2167]
        r = self.ctl.set_guard_cfg("1", True, [{"id": 2167, "name": name}])
        self.assertTrue(r["ok"], r)
        self.assertEqual(self.ctl.guard_cfg[self.ctl.site_id]["1"]["banned"][0]["id"], 2167)
        self.agent.set_deckguard.assert_called_once_with(
            'warno-server1', True, [{'id': 2167, 'name': name}])

    def test_defaults_guard_off_empty_on(self):
        self.assertEqual(self.ctl.guard_cfg_get()["rooms"], {})
        self.assertTrue(self.ctl.empty_restart_cfg()["enabled"])


class TestLogParse(unittest.TestCase):
    def test_deck_content(self):
        ev = backend.parse_log_line('Client 123 variable PlayerDeckContent set to "ABC"')
        self.assertEqual(ev["kind"], "cvar")
        self.assertEqual(ev["key"], "PlayerDeckContent")
        self.assertEqual(ev["val"], "ABC")

    def test_join_leave(self):
        self.assertEqual(backend.parse_log_line(
            "Client added in session (EugNetId : 123, foo IP : 1.2.3.4:5)")["kind"], "join")
        self.assertEqual(backend.parse_log_line(
            "Disconnecting client 123 with IP 1.2.3.4:5 (reason : 21)")["kind"], "leave")

    def test_cursor_dedup(self):
        c = backend.LogCursor()
        lines = [{"at": 1.0, "line": "a"}, {"at": 2.0, "line": "b"}]
        self.assertEqual(len(c.fresh(lines)), 2)
        self.assertEqual(len(c.fresh(lines)), 0)
        self.assertEqual(len(c.fresh(lines + [{"at": 3.0, "line": "c"}])), 1)


if __name__ == "__main__":
    unittest.main()

class TestDeckMonotonic(unittest.TestCase):
    def test_older_batch_cannot_overwrite_newer_deck(self):
        import guardcore as G
        ctl, tmp = fresh_ctl()
        sid = ctl.site_id
        c28 = G.serialize_deck({"version": 3, "modded": 0, "division": 28,
                                "cards": [{"xp": 0, "uid": 200, "tid": 0}], "xpW": 0, "unitW": 12, "tail": "000010"})
        c315 = G.serialize_deck({"version": 3, "modded": 0, "division": 315,
                                 "cards": [{"xp": 0, "uid": 200, "tid": 0}], "xpW": 0, "unitW": 12, "tail": "000010"})
        meta = {"container": "warno-server1"}
        ctl._ingest_room(sid, "1", meta, None,
                         [{"at": 2000.0, "line": 'Client 9 variable PlayerDeckContent set to "%s"' % c315}])
        self.assertEqual(ctl.cache[sid]["players"]["9"]["div"], 315)
        # 模拟重复批次/乱序：重置游标后送更旧时间戳的旧码
        ctl.cursors[(sid, "1")] = backend.LogCursor()
        ctl._ingest_room(sid, "1", meta, None,
                         [{"at": 1000.0, "line": 'Client 9 variable PlayerDeckContent set to "%s"' % c28}])
        self.assertEqual(ctl.cache[sid]["players"]["9"]["div"], 315)
        self.assertEqual(ctl.cache[sid]["players"]["9"]["code"], c315)


class TestModdedGate(unittest.TestCase):
    def test_modded_deck_never_push_and_coal_unknown(self):
        import guardcore as G
        code = G.serialize_deck({"version": 3, "modded": 1, "division": 391,
                                 "cards": [{"xp": 0, "uid": 537, "tid": 0}], "xpW": 0, "unitW": 12, "tail": "000010"})
        r = G.guard_filter(code, {537}, None, {537: "MFRW BM-21-1 [NPLM]"})
        dec, reason = backend.push_gate(r, G.load_meta(os.path.join(backend.RES_DIR, "meta", "divisions_meta.json")))
        self.assertEqual(dec, "skip_strat")
        ctl, tmp = fresh_ctl()
        p = {"id": "9", "code": code}
        ctl._apply_deck(p)
        self.assertEqual(p["coal"], "?")
        self.assertEqual(p["div"], 391)
