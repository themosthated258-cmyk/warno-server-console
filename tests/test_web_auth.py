# -*- coding: utf-8 -*-
"""阶段一认证/RBAC/审计、RCON 安全策略与流量计量单元测试。"""

import os
import sys
import tempfile
import unittest

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
if ROOT not in sys.path:
    sys.path.insert(0, ROOT)

import guardcore
from web import auth_db as A
from web import rcon_policy as R
from web import traffic as T


def _sample_deck(div=408, cards=None):
    if cards is None:
        cards = [{"xp": 1, "uid": 93, "tid": 0}, {"xp": 2, "uid": 100, "tid": 0}]
    return guardcore.serialize_deck({
        "version": 3, "modded": 0, "division": div,
        "cards": cards, "xpW": 2, "unitW": 11, "tail": "000010",
    })


class TestAuthDB(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.db_path = os.path.join(self.tmp.name, "warno_web.db")
        self.db = A.AuthDB(self.db_path, session_ttl_s=3600)
        self.db.ensure_user("2779304136", "OwnerPass#1", role="superadmin", display_name="主管理员")
        self.db.ensure_user("273200529", "PartnerPass#1", role="superadmin", display_name="合伙人")

    def tearDown(self):
        self.db.close()
        self.tmp.cleanup()

    def test_superadmins_bootstrap_idempotent(self):
        u1, created1 = self.db.ensure_user("2779304136", "OtherPass#9", role="superadmin")
        self.assertFalse(created1)
        self.assertEqual(u1["role"], "superadmin")
        self.assertEqual(u1["role_label"], "超级管理员")
        # 原密码保持不变（幂等不覆盖）
        res_ok = self.db.authenticate("2779304136", "OwnerPass#1", ip="127.0.0.1")
        self.assertTrue(res_ok["ok"])
        res_bad = self.db.authenticate("2779304136", "OtherPass#9", ip="127.0.0.1")
        self.assertFalse(res_bad["ok"])

    def test_cannot_disable_or_delete_last_superadmin(self):
        self.db.delete_user("273200529")
        with self.assertRaises(ValueError):
            self.db.update_user("2779304136", enabled=False)
        with self.assertRaises(ValueError):
            self.db.update_user("2779304136", role="admin")
        with self.assertRaises(ValueError):
            self.db.delete_user("2779304136")

    def test_granular_rbac_and_room_scoping(self):
        guest = self.db.create_user(
            username="helper1",
            password="HelperPass#1",
            role="moderator",
            display_name="协管小张",
            permissions=["moderate", "guard"],
            allowed_rooms=["warno-server1", "warno-server2"],
            created_by="2779304136",
        )
        self.assertEqual(guest["role_label"], "协管员")
        # 有操作权限时自动带 view
        self.assertIn("view", guest["permissions"])
        self.assertTrue(self.db.can(guest, "moderate", room="warno-server1"))
        self.assertTrue(self.db.can(guest, "guard", room="warno-server2"))
        # 未授权房间与未授权权限一律拒绝
        self.assertFalse(self.db.can(guest, "moderate", room="warno-server3"))
        self.assertFalse(self.db.can(guest, "ban", room="warno-server1"))
        self.assertFalse(self.db.can(guest, "rcon", room="warno-server1"))
        self.assertFalse(self.db.can(guest, "superadmin"))

        # 超级管理员无视房间限制，拥有全部权限
        sa = self.db.get_user("2779304136")
        self.assertTrue(self.db.can(sa, "rcon", room="warno-server10"))
        self.assertTrue(self.db.can(sa, "superadmin"))

    def test_login_rate_limit_and_session_revocation(self):
        t0 = 10000.0
        for i in range(5):
            r = self.db.authenticate("2779304136", "wrongpw", ip="1.2.3.4", now=t0 + i)
            self.assertEqual(r["status"], 401)
        locked = self.db.authenticate("2779304136", "OwnerPass#1", ip="1.2.3.4", now=t0 + 10)
        self.assertFalse(locked["ok"])
        self.assertEqual(locked["status"], 429)

        # 冷却结束后恢复
        ok = self.db.authenticate("2779304136", "OwnerPass#1", ip="1.2.3.4", now=t0 + 400)
        self.assertTrue(ok["ok"])
        tok = ok["token"]
        self.assertIsNotNone(self.db.verify_session(tok, now=t0 + 401))

        # 改密码立刻吊销旧会话
        self.db.update_user("2779304136", password="NewOwnerPass#2")
        self.assertIsNone(self.db.verify_session(tok, now=t0 + 402))

    def test_audit_and_rcon_history_password_redaction(self):
        self.db.log_rcon("2779304136", "superadmin", "127.0.0.1", "warno-server1",
                         "setsvar Password mySecret123", reply="Ok.", source="console", ok=True)
        self.db.log_rcon("273200529", "superadmin", "127.0.0.1", "warno-server2",
                         "setsvar Password", reply="Ok.", source="action", ok=True)
        self.db.log_audit("2779304136", "superadmin", "127.0.0.1", "room_setting",
                          room="warno-server1",
                          detail={"key": "Password", "password": "topsecret", "command": "setsvar Password abc"})

        rcon_rows = self.db.query_rcon_history()
        self.assertEqual(len(rcon_rows), 2)
        self.assertEqual(rcon_rows[1]["command"], "setsvar Password mySecret123")
        self.assertEqual(rcon_rows[0]["command"], "setsvar Password")

        # 按操作账号过滤 RCON 历史
        partner_rows = self.db.query_rcon_history(username="273200529")
        self.assertEqual(len(partner_rows), 1)
        self.assertEqual(partner_rows[0]["room"], "warno-server2")

        audit_rows = self.db.query_audit(action="room_setting")
        self.assertEqual(len(audit_rows), 1)
        self.assertEqual(audit_rows[0]["detail"]["password"], "<redacted>")
        self.assertEqual(audit_rows[0]["detail"]["command"], "setsvar Password abc")


class TestRconPolicyAndGuardRescan(unittest.TestCase):
    def test_whitelist_and_injection_block(self):
        ok, cmd = R.validate_rcon_command("  kick 2249723  ")
        self.assertTrue(ok)
        self.assertEqual(cmd, "kick 2249723")

        for bad in ("", "shutdown", "bash -c id", "kick 1\nban 2 99", "kick 1\r\nban 2 1"):
            ok, _ = R.validate_rcon_command(bad)
            self.assertFalse(ok, "应拒绝非法命令: %r" % (bad,))

    def test_builders(self):
        self.assertEqual(R.build_kick_cmd("12345"), "kick 12345")
        self.assertEqual(R.build_ban_cmd("12345", 24), "ban 12345 24")
        self.assertEqual(R.build_switch_side_cmd("12345", 1), "setpvar 12345 PlayerAlliance 1")
        self.assertEqual(R.build_setsvar_cmd("ServerName", "Hanover 1"), "setsvar ServerName [Hanover 1]")
        self.assertEqual(R.build_setsvar_cmd("Password", ""), "setsvar Password")
        self.assertEqual(R.build_change_map_cmd("_4x2_DarkStream_10vs10_CONQ"),
                         "setsvar Map _4x2_DarkStream_10vs10_CONQ")

    def test_auto_rescan_room_decks(self):
        bad_deck = _sample_deck(div=408, cards=[
            {"xp": 1, "uid": 93, "tid": 0},   # 被禁单位 BMP-2
            {"xp": 2, "uid": 100, "tid": 0},  # 保留单位
        ])
        clean_deck = _sample_deck(div=408, cards=[{"xp": 2, "uid": 100, "tid": 0}])
        strat_deck = _sample_deck(div=999, cards=[{"xp": 1, "uid": 93, "tid": 0}])

        div_meta = {408: {"playable": True, "coal": 1}, 999: {"playable": False, "coal": 1}}
        unit_names = {93: "BMP-2", 100: "T-80BV"}
        sent = []

        def fake_rcon(room, cmd):
            sent.append((room, cmd))
            return True, "Ok."

        res = R.rescan_room_decks(
            "warno-server1",
            players=[
                {"id": "1001", "name": "alice", "deck": bad_deck},
                {"id": "1002", "name": "bob", "deck": clean_deck},
                {"id": "1003", "name": "strat_user", "deck": strat_deck},
            ],
            guard_entry={"enabled": True, "banned": [{"id": 93, "name": "BMP-2"}]},
            div_meta=div_meta,
            unit_names=unit_names,
            send_rcon=fake_rcon,
        )
        self.assertEqual(res["scanned"], 3)
        self.assertEqual(len(res["pushed"]), 1)
        self.assertEqual(res["pushed"][0]["player_id"], "1001")
        self.assertEqual(len(sent), 1)
        self.assertIn("setpvar 1001 PlayerDeckContent ", sent[0][1])
        # 推送的新卡组中绝不含 93，仍含 100
        pushed_parsed = guardcore.parse_deck(res["pushed"][0]["new_code"])
        self.assertEqual([c["uid"] for c in pushed_parsed["cards"]], [100])
        # 不可玩师必须被跳过
        self.assertEqual(len(res["skipped"]), 1)
        self.assertEqual(res["skipped"][0]["reason"], "skip_strat")


class TestTrafficMeter(unittest.TestCase):
    def test_records_and_aggregates(self):
        m = T.TrafficMeter(monthly_budget_gb=1024.0)
        m.record(1024, category="api", username="2779304136", now=1765584000.0)
        m.record(2048, category="sse", username="273200529", now=1765584010.0)
        snap = m.snapshot(now=1765584020.0)
        self.assertEqual(snap["total_bytes"], 3072)
        self.assertEqual(snap["total_requests"], 2)
        self.assertEqual(snap["by_category"]["api"], 1024)
        self.assertEqual(snap["by_category"]["sse"], 2048)
        self.assertEqual(snap["by_user"]["2779304136"]["bytes"], 1024)
        self.assertEqual(snap["by_user"]["273200529"]["bytes"], 2048)


class TestAuthDbProfilesAndBanRecords(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.db_path = os.path.join(self.tmp.name, "profiles.db")
        self.db = A.AuthDB(self.db_path)

    def tearDown(self):
        self.db.close()
        self.tmp.cleanup()

    def test_profiles_ban_records_and_room_kv_persist_across_reopen(self):
        self.db.observe_players([
            {"id": "1001", "name": "OriginalNick", "steam_id": "76561198000010001"},
        ])
        # 改名后 original_name 绝不能被覆盖
        self.db.observe_players([
            {"id": "1001", "name": "RenamedNick", "steam_id": ""},
        ])
        self.db.record_ban(
            ["1001"], reason="恶意挂机", banned_by="2779304136",
            expires_at=1900000000, rooms=["warno-server1", "warno-server2"], scope="global",
        )
        self.db.set_room_kv("warno-server1", "Password", "KeepAlive123")
        self.db.close()

        reopened = A.AuthDB(self.db_path)
        try:
            profs = reopened.get_player_profiles(["1001"])
            self.assertEqual(profs["1001"]["original_name"], "OriginalNick")
            self.assertEqual(profs["1001"]["last_name"], "RenamedNick")
            self.assertEqual(profs["1001"]["steam_id"], "76561198000010001")

            bans = reopened.get_ban_records(["1001"])
            self.assertEqual(bans["1001"]["reason"], "恶意挂机")
            self.assertEqual(bans["1001"]["banned_by"], "2779304136")
            self.assertEqual(bans["1001"]["original_name"], "OriginalNick")

            reopened.remove_ban_records(["1001"], rooms=["warno-server1"])
            self.assertIn("1001", reopened.get_ban_records(["1001"]))
            reopened.remove_ban_records(["1001"], rooms=["warno-server2"])
            self.assertEqual(reopened.get_ban_records(["1001"]), {})

            pws = reopened.get_all_room_kv("Password")
            self.assertEqual(pws.get("warno-server1"), "KeepAlive123")
        finally:
            reopened.close()

    def test_build_ban_cmd_clamps_int32(self):
        cmd = R.build_ban_cmd("1001", 999999)
        parts = cmd.split()
        self.assertEqual(parts[0], "ban")
        self.assertEqual(parts[1], "1001")
        import time
        self.assertLessEqual(int(time.time()) + int(parts[2]) * 3600, R.MAX_BAN_TS + 3600)

    def test_change_own_password_keeps_current_and_revokes_other_sessions(self):
        self.db.create_user("mod1", "OldPass#123", role="moderator")
        s1 = self.db.authenticate("mod1", "OldPass#123", ip="1.1.1.1")
        s2 = self.db.authenticate("mod1", "OldPass#123", ip="2.2.2.2")
        self.assertTrue(s1["ok"] and s2["ok"])

        with self.assertRaises(PermissionError):
            self.db.change_own_password("mod1", "WrongPass", "NewPass#456", keep_token=s1["token"])
        with self.assertRaises(ValueError):
            self.db.change_own_password("mod1", "OldPass#123", "OldPass#123", keep_token=s1["token"])
        with self.assertRaises(ValueError):
            self.db.change_own_password("mod1", "OldPass#123", "short", keep_token=s1["token"])

        revoked = self.db.change_own_password("mod1", "OldPass#123", "NewPass#456", keep_token=s1["token"])
        self.assertEqual(revoked, 1)
        # 当前会话保留，其他设备会话已吊销
        self.assertIsNotNone(self.db.verify_session(s1["token"]))
        self.assertIsNone(self.db.verify_session(s2["token"]))
        # 旧密码失效，新密码生效
        self.assertFalse(self.db.authenticate("mod1", "OldPass#123", ip="3.3.3.3")["ok"])
        self.assertTrue(self.db.authenticate("mod1", "NewPass#456", ip="3.3.3.3")["ok"])

    def test_rcon_brackets_and_session_cleanup(self):
        with self.assertRaises(ValueError):
            R.build_rename_cmd("1001", "[Clan] Bad")
        with self.assertRaises(ValueError):
            R.build_setsvar_cmd("ServerName", "A]B")
        self.assertEqual(R.build_rename_cmd("1001", "Clean Name"), "setpvar 1001 PlayerName [Clean Name]")
        self.assertEqual(R.build_setsvar_cmd("ServerName", "Room 1"), "setsvar ServerName [Room 1]")

        self.db.create_user("u_clean", "Pass#1234", role="viewer")
        s_active = self.db.authenticate("u_clean", "Pass#1234", ip="1.1.1.1", now=100000.0)
        s_old = self.db.authenticate("u_clean", "Pass#1234", ip="1.1.1.2", now=1000.0)
        self.db.revoke_session(s_old["token"])
        # 清理 200000 时刻的过期与陈旧吊销会话，保留有效会话
        deleted = self.db.cleanup_expired_sessions(now=200000.0)
        self.assertGreaterEqual(deleted, 1)
        self.assertIsNotNone(self.db.verify_session(s_active["token"], now=200000.0))


if __name__ == "__main__":
    unittest.main()
