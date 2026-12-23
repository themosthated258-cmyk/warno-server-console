# -*- coding: utf-8 -*-
"""BUG-042：地图轮换池必须以服务器落盘的 maps.ini 为准，且写入前有覆盖保护。

这些用例全部用临时目录模拟 settings 挂载点，不依赖 docker / 真实服务器。
"""
import os
import sys
import tempfile
import unittest
from unittest import mock

sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
import warno_agent as A

ROOM = "warno-server1"


class MapsIniBase(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.settings = self.tmp.name
        self._patch = mock.patch.object(A, "settings_dir", return_value=self.settings)
        self._patch.start()
        self.addCleanup(self._patch.stop)
        self.ini = os.path.join(self.settings, "maps.ini")

    def tearDown(self):
        self.tmp.cleanup()

    def write_ini(self, text):
        with open(self.ini, "w", encoding="utf-8", newline="\n") as f:
            f.write(text)

    def read_ini(self):
        with open(self.ini, "r", encoding="utf-8") as f:
            return f.read()


class TestReadMapsIni(MapsIniBase):
    def test_parse_comments_bom_duplicates_and_order(self):
        self.write_ini(
            "\ufeff# 注释\n; 另一个注释\n\n"
            "map = _Hesse\n"
            "Map=_DarkStream\n"
            "map = _Hesse\n"
            "foo = _NotAMap\n"
            "garbage line\n"
            "map =   \n"
            "map = _Dessert\n"
        )
        codes, err = A.read_maps_ini(ROOM)
        self.assertEqual(err, "")
        self.assertEqual(codes, ["_Hesse", "_DarkStream", "_Dessert"])

    def test_missing_file_reports_error(self):
        codes, err = A.read_maps_ini(ROOM)
        self.assertEqual(codes, [])
        self.assertIn("maps.txt 不存在", err)

    def test_missing_settings_dir_reports_error(self):
        with mock.patch.object(A, "settings_dir", return_value=None):
            codes, err = A.read_maps_ini(ROOM)
        self.assertEqual(codes, [])
        self.assertIn("settings", err)


class TestLoadMapsIni(MapsIniBase):
    def test_load_sets_rotation_and_source(self):
        st = A.State(ROOM)
        self.write_ini("map = _Hesse\nmap = _DarkStream\n")
        self.assertTrue(A.load_maps_ini(st))
        self.assertEqual(st.server["rotation"], ["_Hesse", "_DarkStream"])
        self.assertEqual(st.server["rotation_source"], "maps.ini")
        self.assertTrue(st.server["maps_ini_ok"])
        self.assertEqual(st.server["maps_ini_error"], "")
        self.assertIsNotNone(st.server["rotation_at"])
        self.assertIsNotNone(st.server["maps_ini_at"])

    def test_failed_load_keeps_old_rotation_but_records_error(self):
        st = A.State(ROOM)
        st.server["rotation"] = ["_Hesse"]
        self.assertFalse(A.load_maps_ini(st))
        self.assertEqual(st.server["rotation"], ["_Hesse"])
        self.assertFalse(st.server["maps_ini_ok"])
        self.assertIn("maps.txt 不存在", st.server["maps_ini_error"])

    def test_only_missing_keeps_existing(self):
        st = A.State(ROOM)
        st.server["rotation"] = ["_Hesse"]
        self.write_ini("map = _DarkStream\n")
        self.assertTrue(A.load_maps_ini(st, only_missing=True))
        self.assertEqual(st.server["rotation"], ["_Hesse"])

    def test_rotation_at_only_moves_when_content_changes(self):
        st = A.State(ROOM)
        self.write_ini("map = _Hesse\n")
        A.load_maps_ini(st)
        first = st.server["rotation_at"]
        self.assertIsNotNone(first)
        A.load_maps_ini(st)
        self.assertEqual(st.server["rotation_at"], first)
        self.write_ini("map = _Hesse\nmap = _DarkStream\n")
        A.load_maps_ini(st)
        self.assertGreaterEqual(st.server["rotation_at"], first)


class TestMapReadingLog(MapsIniBase):
    def test_map_reading_populates_from_maps_ini_not_log(self):
        st = A.State(ROOM)
        self.write_ini("map = _Hesse\nmap = _DarkStream\n")
        # 采集器晚启动，日志里没有 "Adding map" 行 —— 也必须拿到真实池
        A.parse_line(st, "Reading Map list from /server/settings/maps.ini")
        self.assertEqual(st.server["rotation"], ["_Hesse", "_DarkStream"])
        self.assertEqual(st.server["rotation_source"], "maps.ini")

    def test_map_reading_falls_back_to_clearing_when_file_missing(self):
        st = A.State(ROOM)
        st.server["rotation"] = ["_Old"]
        A.parse_line(st, "Reading Map list from /server/settings/maps.ini")
        self.assertEqual(st.server["rotation"], [])

    def test_adding_map_lines_still_work(self):
        st = A.State(ROOM)
        A.parse_line(st, "Adding map : _Hesse")
        A.parse_line(st, "Adding map : _Hesse")
        A.parse_line(st, "Adding map : _DarkStream")
        self.assertEqual(st.server["rotation"], ["_Hesse", "_DarkStream"])


class TestOpMaps(MapsIniBase):
    def test_create_writes_file(self):
        res = A.op_maps(ROOM, ["_Hesse", "_DarkStream"], {})
        self.assertTrue(res["ok"], res)
        self.assertTrue(res["created"])
        self.assertEqual(res["backup"], "")
        self.assertEqual(res["maps_file"], "maps.txt")
        txt = os.path.join(self.settings, "maps.txt")
        with open(txt, "r", encoding="utf-8") as f:
            self.assertEqual(f.read(), "_Hesse\n_DarkStream\n")

    def test_replace_allowed_without_expect_for_old_clients(self):
        self.write_ini("map = _Aaaa\nmap = _Bbbb\n")
        # 桌面端旧调用不传 expect：保持原来的整份替换行为
        res = A.op_maps(ROOM, ["_Cccc"], {})
        self.assertTrue(res["ok"], res)
        self.assertEqual(res["previous"], ["_Aaaa", "_Bbbb"])
        self.assertEqual(res["dropped"], ["_Aaaa", "_Bbbb"])

    def test_conflict_when_expect_differs(self):
        self.write_ini("map = _Aaaa\nmap = _Bbbb\n")
        res = A.op_maps(ROOM, ["_Aaaa"], {}, expect=["_Aaaa"])
        self.assertFalse(res["ok"])
        self.assertEqual(res["code"], "conflict")
        self.assertEqual(res["current"], ["_Aaaa", "_Bbbb"])
        # 冲突时绝不动磁盘
        self.assertEqual(self.read_ini(), "map = _Aaaa\nmap = _Bbbb\n")

    def test_would_drop_requires_confirm(self):
        self.write_ini("map = _Aaaa\nmap = _Bbbb\n")
        res = A.op_maps(ROOM, ["_Aaaa"], {}, expect=["_Aaaa", "_Bbbb"])
        self.assertFalse(res["ok"])
        self.assertEqual(res["code"], "would_drop")
        self.assertEqual(res["dropped"], ["_Bbbb"])
        self.assertEqual(self.read_ini(), "map = _Aaaa\nmap = _Bbbb\n")

    def test_confirm_drop_writes(self):
        self.write_ini("map = _Aaaa\nmap = _Bbbb\n")
        res = A.op_maps(ROOM, ["_Aaaa"], {}, expect=["_Aaaa", "_Bbbb"],
                        confirm_drop=True)
        self.assertTrue(res["ok"], res)
        self.assertEqual(res["dropped"], ["_Bbbb"])
        self.assertEqual(self.read_ini(), "map = _Aaaa\n")
        self.assertTrue(os.path.exists(self.ini + ".bak"))
        with open(self.ini + ".bak", "r", encoding="utf-8") as f:
            self.assertEqual(f.read(), "map = _Aaaa\nmap = _Bbbb\n")

    def test_growing_pool_needs_no_confirm(self):
        self.write_ini("map = _Aaaa\n")
        res = A.op_maps(ROOM, ["_Aaaa", "_Bbbb"], {}, expect=["_Aaaa"])
        self.assertTrue(res["ok"], res)
        self.assertEqual(res["dropped"], [])

    def test_read_failure_refuses_to_overwrite(self):
        self.write_ini("map = _Aaaa\n")
        with mock.patch.object(A, "read_maps_ini", return_value=([], "权限不足")):
            res = A.op_maps(ROOM, ["_Bbbb"], {})
        self.assertFalse(res["ok"])
        self.assertEqual(res["code"], "read_failed")
        self.assertEqual(self.read_ini(), "map = _Aaaa\n")

    def test_invalid_codes_rejected(self):
        for bad in ([], ["not-a-map"], ["_ok", 5], "x"):
            res = A.op_maps(ROOM, bad, {})
            self.assertFalse(res["ok"], bad)
        self.assertFalse(os.path.exists(self.ini))

    def test_missing_settings_dir(self):
        with mock.patch.object(A, "settings_dir", return_value=None):
            res = A.op_maps(ROOM, ["_Hesse"], {})
        self.assertFalse(res["ok"])

    def test_updates_live_state_after_write(self):
        st = A.State(ROOM)
        res = A.op_maps(ROOM, ["_Hesse", "_DarkStream"], {ROOM: st})
        self.assertTrue(res["ok"], res)
        self.assertEqual(st.server["rotation"], ["_Hesse", "_DarkStream"])
        self.assertEqual(st.server["rotation_source"], "maps.txt")
        self.assertEqual(st.server["maps_file"], "maps.txt")


class TestMapsTxt(MapsIniBase):
    """任务 1：官方 eugensystems/warno:latest 正统 maps.txt 裸行读写。"""

    @property
    def txt(self):
        return os.path.join(self.settings, "maps.txt")

    def write_txt(self, text):
        with open(self.txt, "w", encoding="utf-8", newline="\n") as f:
            f.write(text)

    def test_only_maps_txt_bare_lines_read_fidelity(self):
        self.write_txt("\ufeff# 注释\n; 另一个注释\n\n_Hesse\n_DarkStream\n_Hesse\nbad line\n")
        codes, err = A.read_maps_ini(ROOM)
        self.assertEqual(err, "")
        self.assertEqual(codes, ["_Hesse", "_DarkStream"])
        self.assertEqual(A._resolve_maps_file(ROOM),
                         (self.txt, "maps.txt", "bare"))
        st = A.State(ROOM)
        self.assertTrue(A.load_maps_ini(st))
        self.assertEqual(st.server["rotation"], ["_Hesse", "_DarkStream"])
        self.assertEqual(st.server["rotation_source"], "maps.txt")
        self.assertEqual(st.server["maps_file"], "maps.txt")

    def test_both_files_prefers_maps_txt_read_and_write(self):
        self.write_ini("map = _OldIni\n")
        self.write_txt("_Hesse\n")
        codes, err = A.read_maps_ini(ROOM)
        self.assertEqual(err, "")
        self.assertEqual(codes, ["_Hesse"])
        res = A.op_maps(ROOM, ["_Hesse", "_DarkStream"], {})
        self.assertTrue(res["ok"], res)
        self.assertEqual(res["maps_file"], "maps.txt")
        self.assertEqual(res["previous"], ["_Hesse"])
        with open(self.txt, "r", encoding="utf-8") as f:
            self.assertEqual(f.read(), "_Hesse\n_DarkStream\n")
        # 旧 maps.ini 不被改动
        self.assertEqual(self.read_ini(), "map = _OldIni\n")

    def test_only_maps_ini_backward_compatible_kv_write(self):
        self.write_ini("map = _Hesse\n")
        self.assertEqual(A._resolve_maps_file(ROOM),
                         (self.ini, "maps.ini", "kv"))
        res = A.op_maps(ROOM, ["_Hesse", "_DarkStream"], {})
        self.assertTrue(res["ok"], res)
        self.assertEqual(res["maps_file"], "maps.ini")
        self.assertEqual(self.read_ini(), "map = _Hesse\nmap = _DarkStream\n")
        self.assertFalse(os.path.exists(self.txt))

    def test_maps_txt_pure_kv_is_written_back_as_kv(self):
        self.write_txt("map = _Hesse\n")
        res = A.op_maps(ROOM, ["_Hesse", "_DarkStream"], {})
        self.assertTrue(res["ok"], res)
        self.assertEqual(res["maps_file"], "maps.txt")
        with open(self.txt, "r", encoding="utf-8") as f:
            self.assertEqual(f.read(), "map = _Hesse\nmap = _DarkStream\n")

    def test_new_file_defaults_to_maps_txt_bare(self):
        self.assertFalse(os.path.exists(self.txt))
        self.assertFalse(os.path.exists(self.ini))
        self.assertEqual(A._resolve_maps_file(ROOM),
                         (self.txt, "maps.txt", "bare"))
        res = A.op_maps(ROOM, ["_Hesse", "_DarkStream"], {})
        self.assertTrue(res["ok"], res)
        self.assertTrue(res["created"])
        self.assertEqual(res["maps_file"], "maps.txt")
        with open(self.txt, "r", encoding="utf-8") as f:
            self.assertEqual(f.read(), "_Hesse\n_DarkStream\n")
        self.assertFalse(os.path.exists(self.ini))

    def test_parse_maps_text_detected_fmt(self):
        self.assertEqual(A._parse_maps_text("_Hesse\n_DarkStream\n"),
                         (["_Hesse", "_DarkStream"], "bare"))
        self.assertEqual(A._parse_maps_text("map = _Hesse\nmap = _DarkStream\n"),
                         (["_Hesse", "_DarkStream"], "kv"))
        codes, fmt = A._parse_maps_text("map = _Hesse\n_DarkStream\n")
        self.assertEqual(codes, ["_Hesse", "_DarkStream"])
        self.assertEqual(fmt, "bare")


if __name__ == "__main__":
    unittest.main()
