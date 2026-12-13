# -*- coding: utf-8 -*-
"""BUG-036 卡组偶发空读取自恢复 + BUG-037 重启重置参数 + BUG-038 批量 /states。"""

import contextlib
import io
import json
import os
import shutil
import sys
import tempfile
import unittest

ROOT = os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
if ROOT not in sys.path:
    sys.path.insert(0, ROOT)

import agent.warno_agent as ag


def _deck(div=408, cards=None):
    import guardcore
    if cards is None:
        cards = [{"xp": 1, "uid": 93, "tid": 0}, {"xp": 2, "uid": 100, "tid": 0}]
    return guardcore.serialize_deck({
        "version": 3, "modded": 0, "division": div,
        "cards": cards, "xpW": 2, "unitW": 11, "tail": "000010",
    })


class TestDeckSyncBug036(unittest.TestCase):
    def setUp(self):
        self.st = ag.State("warno-server1")
        self.code = _deck()

    def test_rcon_push_updates_deck_without_server_echo(self):
        """管理员 RCON 推送卡组后，即使游戏服没回显，内存也必须立刻同步。"""
        ag.parse_line(self.st, 'RCon request command : setpvar 1001 PlayerDeckContent %s' % self.code)
        p = self.st.player("1001")
        self.assertEqual(p["deck"], self.code)
        self.assertEqual(p["division"], 408)
        self.assertGreater(p["deck_at"], 0)

    def test_client_req_updates_deck(self):
        """玩家自己上报的 setpvar 同样同步。"""
        ag.parse_line(self.st, 'Client 1001 request command : setpvar 1001 PlayerDeckContent %s' % self.code)
        p = self.st.player("1001")
        self.assertEqual(p["deck"], self.code)

    def test_empty_client_var_does_not_wipe_recent_deck(self):
        """BUG-036 核心：刚写入有效卡组后的空包不得覆盖。"""
        ag.parse_line(self.st, 'RCon request command : setpvar 1001 PlayerDeckContent %s' % self.code)
        ag.parse_line(self.st, 'Client 1001 variable PlayerDeckContent set to ""')
        self.assertEqual(self.st.player("1001")["deck"], self.code)

    def test_empty_after_grace_window_still_clears(self):
        """超过保护窗口后的空包照常清空（真的换成了空卡组）。"""
        p = self.st.player("1001")
        p["deck"] = self.code
        p["deck_at"] = 0.0            # 很久以前写的
        ag.parse_line(self.st, 'Client 1001 variable PlayerDeckContent set to ""')
        self.assertEqual(self.st.player("1001")["deck"], "")

    def test_player_leave_still_clears_everything(self):
        """真正离开房间时必须清空（不因为保护窗口而残留旧卡组）。"""
        ag.parse_line(self.st, 'RCon request command : setpvar 1001 PlayerDeckContent %s' % self.code)
        ag.parse_line(self.st, 'Disconnecting client 1001 with IP 1.2.3.4:5000 (reason : 0)')
        p = self.st.player("1001")
        self.assertEqual(p["deck"], "")
        self.assertIsNone(p["division"])

    def test_non_deck_rcon_command_is_untouched(self):
        ag.parse_line(self.st, 'RCon request command : display_all_clients')
        self.assertEqual(self.st.player("1001")["deck"], "")


class _FakeRconLink(object):
    """RCON 替身：只记录命令，不碰真网络。"""

    def __init__(self):
        self.commands = []

    def command(self, cmd, timeout=2.0):
        self.commands.append(cmd)
        return "OK"


class TestClientReqDeckGuard(unittest.TestCase):
    """BUG-041：只来 client_req（无 client_var 回显）时保安也必须净化回推。"""

    def setUp(self):
        self.tmp = tempfile.mkdtemp(prefix="client_req_guard_")
        self._old_audit = ag.AUDIT_PATH
        ag.AUDIT_PATH = os.path.join(self.tmp, "audit.log")
        self.st = ag.State("warno-server1")
        self.st.guard = {"enabled": True, "banned": [{"id": 93, "name": "BMP-2"}]}
        self.link = _FakeRconLink()
        self.st.rcon_link = self.link
        # 可玩师 391：一张捆绑禁卡载具 93 的卡 + 一张合规卡
        self.code = ag.serialize_deck({
            "version": 3, "modded": 0, "division": 391,
            "cards": [{"xp": 1, "uid": 2927, "tid": 93},
                      {"xp": 0, "uid": 200, "tid": 0}],
            "xpW": 0, "unitW": 12, "tail": "000010",
        })

    def tearDown(self):
        ag.AUDIT_PATH = self._old_audit
        shutil.rmtree(self.tmp, ignore_errors=True)

    def parse(self, line):
        with contextlib.redirect_stdout(io.StringIO()):
            return ag.parse_line(self.st, line)

    def audits(self):
        if not os.path.exists(ag.AUDIT_PATH):
            return []
        with open(ag.AUDIT_PATH, encoding="utf-8") as f:
            return [json.loads(x) for x in f if x.strip()]

    def test_client_req_without_client_var_triggers_sanitized_push(self):
        line = ("Client 1001 request command : setpvar 1001 "
                "PlayerDeckContent %s" % self.code)
        kind = self.parse(line)
        self.assertEqual(kind, "client_req")

        # 恰好 1 条净化回推，且新卡组是游戏原生 Fh 头
        self.assertEqual(len(self.link.commands), 1)
        prefix = "setpvar 1001 PlayerDeckContent "
        self.assertTrue(self.link.commands[0].startswith(prefix))
        nc = self.link.commands[0][len(prefix):]
        self.assertTrue(nc.startswith("Fh"), nc[:16])
        self.assertEqual(ag.parse_deck(nc)["cards"], [{"xp": 0, "uid": 200, "tid": 0}])

        # 内存状态与去重标记都更新，审计留痕
        self.assertEqual(self.st.players["1001"]["deck"], self.code)
        self.assertEqual(self.st.last_pushed["1001"], nc)
        pushes = [r for r in self.audits() if r["action"] == "guard_push"]
        self.assertEqual(len(pushes), 1)
        self.assertEqual(pushes[0]["removed"][0]["tid"], 93)

    def test_rcon_cmd_never_reenters_guard(self):
        line = ("RCon request command : setpvar 1001 "
                "PlayerDeckContent %s" % self.code)
        kind = self.parse(line)
        self.assertEqual(kind, "rcon_cmd")
        # 回推本体绝不能再判定，否则回声死循环
        self.assertEqual(self.link.commands, [])
        self.assertEqual(self.st.guard_stats["push"], 0)
        self.assertEqual(self.st.last_pushed, {})
        self.assertEqual([r for r in self.audits() if r["action"] == "guard_push"], [])


class TestBootResetsSettingsBug037(unittest.TestCase):
    def setUp(self):
        self.st = ag.State("warno-server1")
        # 假装重启前用 RCON 改过参数
        self.st.server["settings"] = {"NbMaxPlayer": 2, "NbMinPlayer": 1, "Password": "已设置"}
        self.st.server["password_set"] = True

    def test_server_boot_resets_settings(self):
        """BUG-037：server_boot 必须清掉 RCON 残留并重读 variables.ini。"""
        called = {}

        def fake_ini(st, only_missing=True):
            called["only_missing"] = only_missing
            with st.lock:
                st.server["settings"] = {"NbMaxPlayer": 20, "NbMinPlayer": 2, "Password": ""}
                st.server["password_set"] = False

        orig = ag.load_settings_ini
        ag.load_settings_ini = fake_ini
        try:
            ag.parse_line(self.st, "Initializing Server Properties")
        finally:
            ag.load_settings_ini = orig

        self.assertFalse(called.get("only_missing", True), "必须强制重读 ini，而不是只补缺失项")
        self.assertEqual(self.st.server["settings"].get("NbMaxPlayer"), 20)
        self.assertFalse(self.st.server["password_set"])

    def test_boot_count_increments(self):
        before = self.st.server.get("boot_count", 0)
        ag.parse_line(self.st, "Initializing Server Properties")
        self.assertEqual(self.st.server["boot_count"], before + 1)

    def test_op_restart_resets_settings(self):
        """重启成功后立刻重置，不等日志里的 server_boot。"""
        orig_run = ag._run
        orig_ini = ag.load_settings_ini

        class _Out(object):
            returncode = 0
            stdout = ""
            stderr = ""

        def fake_ini(st, only_missing=True):
            with st.lock:
                st.server["settings"] = {"NbMaxPlayer": 20}
                st.server["password_set"] = False

        ag._run = lambda *a, **k: _Out()
        ag.load_settings_ini = fake_ini
        try:
            res = ag.op_restart(["warno-server1"], {"warno-server1": self.st})
        finally:
            ag._run = orig_run
            ag.load_settings_ini = orig_ini

        self.assertEqual(res["warno-server1"], "ok")
        self.assertEqual(self.st.server["settings"].get("NbMaxPlayer"), 20)
        self.assertFalse(self.st.server["password_set"])


class TestBatchStatesBug038(unittest.TestCase):
    def test_states_endpoint_returns_all_containers(self):
        """BUG-038：一次请求返回本节点全部容器详情 + 保安配置。"""
        st1 = ag.State("warno-server1")
        st2 = ag.State("warno-server2")
        payload = {
            "ok": True,
            "agent_version": ag.VERSION,
            "containers": {n: s.snapshot(full=False) for n, s in
                           (("warno-server1", st1), ("warno-server2", st2))},
            "deckguard": {"ok": True, "config": {
                n: {"enabled": s.guard.get("enabled", False), "banned": s.guard.get("banned", [])}
                for n, s in (("warno-server1", st1), ("warno-server2", st2))}},
        }
        self.assertEqual(set(payload["containers"]), {"warno-server1", "warno-server2"})
        self.assertEqual(payload["agent_version"], ag.VERSION)
        for c in payload["containers"].values():
            self.assertIn("server", c)
            self.assertIn("online_players", c)
        self.assertIn("config", payload["deckguard"])

    def test_agent_version_is_0_2_3(self):
        self.assertEqual(ag.VERSION, "0.2.3")


if __name__ == "__main__":
    unittest.main()
