# -*- coding: utf-8 -*-
"""Batch 1A：采集器跨通道密码同步 + 滚动备份 + 原子写盘加固单元测试。"""
import json
import os
import sys
import tempfile
import threading
import time
import unittest
from unittest import mock

sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
import warno_agent as A

ROOM = "warno-server1"


class PasswordSyncTests(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        self.sdir = self.tmp.name
        self._patch = mock.patch.object(A, "settings_dir", return_value=self.sdir)
        self._patch.start()
        self.addCleanup(self._patch.stop)

    def _write_ini(self, text):
        path = os.path.join(self.sdir, "variables.ini")
        with open(path, "w", encoding="utf-8", newline="") as f:
            f.write(text)

    def test_password_plain_default_and_ini_sync(self):
        st = A.State(ROOM)
        self.assertEqual(st.server["password_plain"], "")

        self._write_ini('Password = "  IniPass  "\nServerName = R\n')
        A.load_settings_ini(st, only_missing=False)
        self.assertEqual(st.server["password_plain"], "IniPass")
        self.assertTrue(st.server["password_set"])
        self.assertEqual(st.server["settings"]["Password"], "已设置")

        # 运行中 only_missing=True 不覆盖已存在的实时 RCON 房密
        A.parse_line(st, 'Variable Password set to "LiveRconPass"')
        self._write_ini("Password = ReloadedPass\n")
        A.load_settings_ini(st, only_missing=True)
        self.assertEqual(st.server["password_plain"], "LiveRconPass")
        self.assertTrue(st.server["password_set"])

        # 启动/重启重载（only_missing=False）必须以 ini 的 Password 为准同步
        A.load_settings_ini(st, only_missing=False)
        self.assertEqual(st.server["password_plain"], "ReloadedPass")
        self.assertTrue(st.server["password_set"])

        # 空引号 / 空值在重载时都还原为 ""
        for raw in ('Password = ""\n', "Password = \n"):
            with self.subTest(raw=raw):
                st.server["password_plain"] = "stale"
                st.server["password_set"] = True
                self._write_ini(raw)
                A.load_settings_ini(st, only_missing=False)
                self.assertEqual(st.server["password_plain"], "")
                self.assertFalse(st.server["password_set"])
                self.assertEqual(st.server["settings"]["Password"], "")

    def test_log_password_sync_brackets_empty_and_never_in_events(self):
        st = A.State(ROOM)
        A.parse_line(st, 'Variable Password set to "LogPass#123"')
        self.assertEqual(st.server["password_plain"], "LogPass#123")
        self.assertTrue(st.server["password_set"])
        self.assertEqual(st.server["settings"]["Password"], "已设置")
        self.assertNotIn("LogPass#123",
                         json.dumps(list(st.events), ensure_ascii=False))

        # 兼容去掉 RCON 写进去的外层方括号
        A.parse_line(st, 'Variable Password set to "[BracketPass]"')
        self.assertEqual(st.server["password_plain"], "BracketPass")
        self.assertTrue(st.server["password_set"])
        self.assertNotIn("BracketPass",
                         json.dumps(list(st.events), ensure_ascii=False))

        for line in ('Variable Password set to ""',
                     'Variable Password set to "[]"',
                     'Variable Password set to "   "'):
            with self.subTest(line=line):
                A.parse_line(st, 'Variable Password set to "TempPass"')
                A.parse_line(st, line)
                self.assertEqual(st.server["password_plain"], "")
                self.assertFalse(st.server["password_set"])
                self.assertEqual(st.server["settings"]["Password"], "")

    def test_server_boot_clears_then_restores_ini_default(self):
        st = A.State(ROOM)
        self._write_ini('Password = DefaultIniPass\nServerName = R\n')
        A.parse_line(st, 'Variable Password set to "RuntimePass"')
        self.assertEqual(st.server["password_plain"], "RuntimePass")

        A.parse_line(st, "Initializing Server Properties")
        self.assertEqual(st.server["password_plain"], "DefaultIniPass")
        self.assertTrue(st.server["password_set"])
        self.assertEqual(st.server["settings"]["Password"], "已设置")
        ev = json.dumps(list(st.events), ensure_ascii=False)
        self.assertNotIn("RuntimePass", ev)
        self.assertNotIn("DefaultIniPass", ev)

    def test_server_boot_without_ini_password_clears_old_plain(self):
        st = A.State(ROOM)
        self._write_ini("ServerName = R\n")
        A.parse_line(st, 'Variable Password set to "RuntimePass"')
        self.assertEqual(st.server["password_plain"], "RuntimePass")
        A.parse_line(st, "Initializing Server Properties")
        self.assertEqual(st.server["password_plain"], "")
        self.assertFalse(st.server["password_set"])
        self.assertFalse(st.server["settings"].get("Password"))

    def test_op_restart_clears_and_reloads_ini(self):
        st = A.State(ROOM)
        self._write_ini("Password = IniAfterRestart\n")
        st.server["settings"] = {"Password": "已设置"}
        st.server["password_set"] = True
        st.server["password_plain"] = "RuntimePass"

        class _Out(object):
            returncode = 0
            stdout = ""
            stderr = ""

        with mock.patch.object(A, "_run", return_value=_Out()):
            res = A.op_restart([ROOM], {ROOM: st})
        self.assertEqual(res[ROOM], "ok")
        self.assertEqual(st.server["password_plain"], "IniAfterRestart")
        self.assertTrue(st.server["password_set"])

        # ini 没有默认密码时重启后必须清空旧值
        self._write_ini("ServerName = R\n")
        with mock.patch.object(A, "_run", return_value=_Out()):
            res = A.op_restart([ROOM], {ROOM: st})
        self.assertEqual(res[ROOM], "ok")
        self.assertEqual(st.server["password_plain"], "")
        self.assertFalse(st.server["password_set"])

    def test_snapshot_exposes_password_plain_as_state_only(self):
        st = A.State(ROOM)
        A.parse_line(st, 'Variable Password set to "SnapPass"')
        snap = st.snapshot()
        self.assertEqual(snap["server"]["password_plain"], "SnapPass")
        self.assertEqual(st.summary()["password_plain"], "SnapPass")
        self.assertNotIn("SnapPass",
                         json.dumps(list(st.events), ensure_ascii=False))


class RollingBackupAtomicTests(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        self.sdir = self.tmp.name
        self._patch = mock.patch.object(A, "settings_dir", return_value=self.sdir)
        self._patch.start()
        self.addCleanup(self._patch.stop)

    def test_banned_rolling_backups_and_bug015(self):
        path = os.path.join(self.sdir, "banned_clients.ini")
        with open(path, "w", encoding="utf-8", newline="") as f:
            f.write("# legacy comment\n[bans]\n1 = 4070905200\n")
        for i in range(12):
            res, _end = A.op_ban([ROOM], [str(100 + i)], 24, {})
            self.assertEqual(res[ROOM], "ok", res)
        with open(path, encoding="utf-8-sig") as f:
            text = f.read()
        self.assertNotIn("#", text)
        bans, _comments = A.parse_ban_file(text)
        self.assertEqual(bans["1"], str(A.MAX_BAN_TS))
        for v in bans.values():
            self.assertLessEqual(int(v), A.MAX_BAN_TS)
        baks = [n for n in os.listdir(self.sdir)
                if n.startswith("banned_clients.ini.bak-")]
        self.assertEqual(len(baks), 10)
        self.assertTrue(os.path.isfile(path + ".bak"))

    def test_ban_sync_and_unban_create_timestamp_backups(self):
        path = os.path.join(self.sdir, "banned_clients.ini")
        with open(path, "w", encoding="utf-8", newline="") as f:
            f.write("[bans]\n1 = %d\n" % (int(time.time()) + 3600))
        res = A.op_ban_sync([ROOM], add_ids=["2"], hours=24, states={})
        self.assertTrue(res["ok"], res)
        self.assertTrue(any(n.startswith("banned_clients.ini.bak-")
                            for n in os.listdir(self.sdir)))
        baks_before = len([n for n in os.listdir(self.sdir)
                           if n.startswith("banned_clients.ini.bak-")])
        res2 = A.op_unban([ROOM], ["2"], {})
        self.assertIn("ok", res2[ROOM])
        baks_after = len([n for n in os.listdir(self.sdir)
                          if n.startswith("banned_clients.ini.bak-")])
        self.assertGreaterEqual(baks_after, baks_before)
        self.assertTrue(os.path.isfile(path + ".bak"))
        with open(path, encoding="utf-8-sig") as f:
            self.assertNotIn("#", f.read())

    def test_maps_txt_rolling_backups_and_bak(self):
        path = os.path.join(self.sdir, "maps.txt")
        with open(path, "w", encoding="utf-8", newline="\n") as f:
            f.write("_Hesse\n")
        for _i in range(12):
            res = A.op_maps(ROOM, ["_Hesse", "_DarkStream"], {})
            self.assertTrue(res["ok"], res)
        baks = [n for n in os.listdir(self.sdir)
                if n.startswith("maps.txt.bak-")]
        self.assertEqual(len(baks), 10)
        self.assertTrue(os.path.isfile(path + ".bak"))

    def test_maps_ini_rolling_backups_and_bak(self):
        path = os.path.join(self.sdir, "maps.ini")
        with open(path, "w", encoding="utf-8", newline="\n") as f:
            f.write("map = _Hesse\n")
        for _i in range(12):
            res = A.op_maps(ROOM, ["_Hesse", "_DarkStream"], {})
            self.assertTrue(res["ok"], res)
        baks = [n for n in os.listdir(self.sdir)
                if n.startswith("maps.ini.bak-")]
        self.assertEqual(len(baks), 10)
        self.assertTrue(os.path.isfile(path + ".bak"))

    def test_write_text_atomic_tmp_name_and_cleanup(self):
        path = os.path.join(self.sdir, "file.txt")
        with open(path, "w", encoding="utf-8") as f:
            f.write("old")
        seen = {}

        def boom(src, dst):
            seen["src"] = src
            raise OSError("boom")

        with mock.patch.object(A.os, "replace", side_effect=boom):
            ok, err = A.write_text_atomic(path, "new")
        self.assertFalse(ok)
        self.assertIn("boom", err)
        expected_tmp = "%s.tmp.%d.%d" % (path, os.getpid(), threading.get_ident())
        self.assertEqual(seen["src"], expected_tmp)
        self.assertFalse(os.path.exists(expected_tmp))
        with open(path, encoding="utf-8") as f:
            self.assertEqual(f.read(), "old")

        ok, err = A.write_text_atomic(path, "new")
        self.assertTrue(ok, err)
        with open(path, encoding="utf-8") as f:
            self.assertEqual(f.read(), "new")
        leftovers = [n for n in os.listdir(self.sdir) if ".tmp." in n]
        self.assertEqual(leftovers, [])


if __name__ == "__main__":
    unittest.main()
