# -*- coding: utf-8 -*-
"""variables.ini 永久参数读写单元测试（纯离线）。

覆盖：read_variables_ini 去外层双引号、GET /variables、POST /variables 防呆校验、
自动加引号、unknown_keys、MapRotationType=0 告警、sha256 409 冲突、滚动 10 份备份、
POST /vars 仍返回 410（BUG-022 回归）。
"""
import hashlib
import http.server
import json
import os
import sys
import tempfile
import threading
import unittest
import urllib.error
import urllib.request
from unittest import mock

sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
import warno_agent as A


class QuietHandler(A.Handler):
    def log_message(self, fmt, *args):
        pass


class TestVariablesIni(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        self.sdir = os.path.join(self.tmp.name, "settings")
        os.makedirs(self.sdir, exist_ok=True)
        self.ini_path = os.path.join(self.sdir, "variables.ini")
        self.saved = {k: getattr(A, k) for k in ("AUDIT_PATH", "WRITE_ENABLED")}
        self.addCleanup(self._restore)
        A.AUDIT_PATH = os.path.join(self.tmp.name, "audit.log")
        A.WRITE_ENABLED = True
        QuietHandler.states = {"warno-server1": A.State("warno-server1")}
        QuietHandler.token = "test-token"
        self.srv = http.server.ThreadingHTTPServer(("127.0.0.1", 0), QuietHandler)
        self.thread = threading.Thread(target=self.srv.serve_forever, daemon=True)
        self.thread.start()
        self.addCleanup(self._stop_server)
        self.pdir = mock.patch.object(A, "settings_dir", return_value=self.sdir)
        self.pdir.start()
        self.addCleanup(self.pdir.stop)

    def _restore(self):
        for k, v in self.saved.items():
            setattr(A, k, v)

    def _stop_server(self):
        self.srv.shutdown()
        self.srv.server_close()
        self.thread.join(timeout=5)

    def _req(self, method, path, body=None, token="test-token"):
        data = json.dumps(body, ensure_ascii=False).encode("utf-8") if body is not None else None
        headers = {"Content-Type": "application/json"}
        if token is not None:
            headers["X-Agent-Token"] = token
        req = urllib.request.Request(
            "http://127.0.0.1:%d%s" % (self.srv.server_address[1], path),
            data=data, headers=headers, method=method)
        try:
            with urllib.request.urlopen(req, timeout=5) as resp:
                return resp.status, json.loads(resp.read().decode("utf-8"))
        except urllib.error.HTTPError as exc:
            try:
                return exc.code, json.loads(exc.read().decode("utf-8"))
            finally:
                exc.close()

    def _write(self, text):
        with open(self.ini_path, "w", encoding="utf-8", newline="") as f:
            f.write(text)

    def test_read_variables_ini_strips_outer_quotes(self):
        self._write(
            '# comment\n'
            'ServerName = "Auto Balance/NPLM the Spain point=ban S1"\n'
            'Password = "p\\"w"\n'
            'AutoFillAI = 1\n'
        )
        out = A.read_variables_ini("warno-server1")
        self.assertEqual(out["ServerName"], "Auto Balance/NPLM the Spain point=ban S1")
        self.assertEqual(out["Password"], 'p"w')
        self.assertEqual(out["AutoFillAI"], "1")

    def test_get_variables_missing_file(self):
        code, obj = self._req("GET", "/variables?container=warno-server1")
        self.assertEqual(code, 200)
        self.assertTrue(obj["ok"])
        self.assertFalse(obj["exists"])
        self.assertEqual(obj["entries"], [])
        self.assertEqual(obj["sha256"], "")
        self.assertTrue(obj["writable"])
        self.assertEqual(obj["path"], self.ini_path)

    def test_get_variables_parses_and_masks_not_here(self):
        self._write(
            'ServerName = "My Room = test"\n'
            'AutoFillAI = 1\n'
            'AutoFillAI = 0\n'
        )
        code, obj = self._req("GET", "/variables?container=warno-server1")
        self.assertEqual(code, 200)
        self.assertTrue(obj["exists"])
        entries = {e["key"]: e for e in obj["entries"]}
        self.assertEqual(entries["ServerName"]["value"], "My Room = test")
        self.assertTrue(entries["ServerName"]["quoted"])
        self.assertEqual(entries["AutoFillAI"]["value"], "0")
        self.assertFalse(entries["AutoFillAI"]["quoted"])
        self.assertTrue(obj["warnings"])
        with open(self.ini_path, "rb") as f:
            self.assertEqual(obj["sha256"], hashlib.sha256(f.read()).hexdigest())

    def test_get_variables_works_when_write_disabled(self):
        self._write("ServerName = Room\n")
        A.WRITE_ENABLED = False
        code, obj = self._req("GET", "/variables?container=warno-server1")
        self.assertEqual(code, 200)
        self.assertTrue(obj["ok"])
        code, _ = self._req("POST", "/variables", {"room": "warno-server1",
                                                   "entries": [{"key": "ServerName", "value": "X"}]})
        self.assertEqual(code, 403)

    def test_post_variables_auto_quote_and_unknown_keys(self):
        self._write("ServerName = Old\n")
        code, obj = self._req("POST", "/variables", {
            "room": "warno-server1",
            "entries": [
                {"key": "ServerName", "value": "Auto Balance/NPLM point=ban S1"},
                {"key": "CustomKey", "value": "hello"},
                {"key": "MapRotationType", "value": "0"},
                {"key": "Map", "value": "_Hesse"},
            ],
        })
        self.assertEqual(code, 200, obj)
        self.assertTrue(obj["ok"])
        self.assertIn("ServerName", obj["auto_quoted_keys"])
        self.assertIn("CustomKey", obj["unknown_keys"])
        self.assertEqual(obj["warnings"], [])
        self.assertEqual(obj["count"], 4)
        self.assertTrue(obj["backup"].startswith("variables.ini.bak-"))
        with open(self.ini_path, encoding="utf-8") as f:
            raw = f.read()
        self.assertIn('ServerName = "Auto Balance/NPLM point=ban S1"', raw)
        self.assertIn("CustomKey = hello", raw)
        # 返回的 sha256 与落盘文件一致
        self.assertEqual(obj["sha256"], hashlib.sha256(raw.encode("utf-8")).hexdigest())
        # GET 解回不带引号的值
        code, got = self._req("GET", "/variables?container=warno-server1")
        emap = {e["key"]: e["value"] for e in got["entries"]}
        self.assertEqual(emap["ServerName"], "Auto Balance/NPLM point=ban S1")

    def test_post_variables_map_warning_and_container_alias(self):
        self._write("ServerName = Old\n")
        code, obj = self._req("POST", "/variables", {
            "container": "warno-server1",
            "entries": [{"key": "MapRotationType", "value": "0"}],
        })
        self.assertEqual(code, 200, obj)
        self.assertTrue(obj["warnings"])
        self.assertTrue(any("MapRotationType=0" in w for w in obj["warnings"]))

    def test_post_variables_validation_errors(self):
        self._write("ServerName = Old\n")
        bad_cases = [
            {"entries": []},
            {"entries": [{"key": "Bad-Key", "value": "x"}]},
            {"entries": [{"key": "ServerName", "value": "A"},
                         {"key": "ServerName", "value": "B"}]},
            {"entries": [{"key": "ServerName", "value": "A\nB"}]},
            {"entries": [{"key": "ServerName", "value": "A\rB"}]},
            {"entries": [{"key": "ServerName", "value": "A\x00B"}]},
            {"entries": [{"key": "ServerName", "value": "Room [1]"}]},
            {"entries": [{"key": "ServerName", "value": "x"} for _ in range(201)]},
        ]
        for body in bad_cases:
            body["room"] = "warno-server1"
            with self.subTest(body=str(body)[:60]):
                code, obj = self._req("POST", "/variables", body)
                self.assertEqual(code, 400, obj)
                self.assertFalse(obj["ok"])
        with open(self.ini_path, encoding="utf-8") as f:
            self.assertEqual(f.read(), "ServerName = Old\n")

    def test_post_variables_sha256_conflict_409(self):
        self._write("ServerName = Old\n")
        with open(self.ini_path, "rb") as f:
            cur_sha = hashlib.sha256(f.read()).hexdigest()
        code, obj = self._req("POST", "/variables", {
            "room": "warno-server1",
            "entries": [{"key": "ServerName", "value": "New"}],
            "expected_sha256": "0" * 64,
        })
        self.assertEqual(code, 409)
        self.assertFalse(obj["ok"])
        self.assertEqual(obj["code"], "conflict")
        self.assertEqual(obj["current_sha256"], cur_sha)
        self.assertIn("已被其他操作修改", obj["error"])
        # 正确 sha 可以写入
        code, obj = self._req("POST", "/variables", {
            "room": "warno-server1",
            "entries": [{"key": "ServerName", "value": "New"}],
            "expected_sha256": cur_sha,
        })
        self.assertEqual(code, 200, obj)
        self.assertTrue(obj["ok"])

    def test_backup_rolling_keeps_10(self):
        self._write("ServerName = V0\n")
        for i in range(12):
            res = A.op_set_variables(
                "warno-server1",
                [{"key": "ServerName", "value": "V%d" % (i + 1)}],
                QuietHandler.states,
            )
            self.assertTrue(res["ok"], res)
        baks = sorted(n for n in os.listdir(self.sdir)
                      if n.startswith("variables.ini.bak-"))
        self.assertEqual(len(baks), 10)

    def test_eugen_hard_limits_reject_non_int_and_out_of_range(self):
        self._write("ServerName = Old\n")
        bad_cases = [
            ("LoadingTimeMax", "59"),
            ("LoadingTimeMax", "abc"),
            ("WarmupCountdown", "9"),
            ("DeploiementTimeMax", "9"),
            ("IncomeRate", "-1"),
            ("IncomeRate", "6"),
            ("IncomeRate", "2.5"),
            ("DeltaTimeCheckAutoFillAI", "9"),
        ]
        for key, val in bad_cases:
            with self.subTest(key=key, val=val):
                code, obj = self._req("POST", "/variables", {
                    "room": "warno-server1",
                    "entries": [{"key": key, "value": val}],
                })
                self.assertEqual(code, 400, obj)
                self.assertFalse(obj["ok"])
                self.assertIn(key, obj["error"])
                self.assertIn("整数", obj["error"])
        with open(self.ini_path, encoding="utf-8") as f:
            self.assertEqual(f.read(), "ServerName = Old\n")

    def test_eugen_hard_limits_accept_boundaries(self):
        self._write("ServerName = Old\n")
        for income in ("0", "5"):
            with self.subTest(income=income):
                res = A.op_set_variables(
                    "warno-server1",
                    [
                        {"key": "LoadingTimeMax", "value": "60"},
                        {"key": "WarmupCountdown", "value": "10"},
                        {"key": "DeploiementTimeMax", "value": "10"},
                        {"key": "IncomeRate", "value": income},
                        {"key": "DeltaTimeCheckAutoFillAI", "value": "10"},
                    ],
                    QuietHandler.states,
                )
                self.assertTrue(res["ok"], res)

    def test_eugen_hard_limit_error_mentions_range(self):
        with self.assertRaises(ValueError) as ctx:
            A.op_set_variables(
                "warno-server1",
                [{"key": "LoadingTimeMax", "value": "30"}],
                QuietHandler.states,
            )
        self.assertIn("LoadingTimeMax", str(ctx.exception))
        self.assertIn("60", str(ctx.exception))
        with self.assertRaises(ValueError) as ctx2:
            A.op_set_variables(
                "warno-server1",
                [{"key": "IncomeRate", "value": "6"}],
                QuietHandler.states,
            )
        self.assertIn("IncomeRate", str(ctx2.exception))
        self.assertIn("0", str(ctx2.exception))
        self.assertIn("5", str(ctx2.exception))

    def test_post_vars_still_410_bug022(self):
        code, obj = self._req("POST", "/vars", {"room": "warno-server1", "entries": {"A": "b"}})
        self.assertEqual(code, 410)
        self.assertFalse(obj["ok"])

    def test_audit_redacts_password(self):
        self._write("ServerName = Old\n")
        res = A.op_set_variables(
            "warno-server1",
            [{"key": "ServerName", "value": "Room"}, {"key": "Password", "value": "TopSecret#1"}],
            QuietHandler.states,
        )
        self.assertTrue(res["ok"])
        with open(A.AUDIT_PATH, encoding="utf-8") as f:
            text = f.read()
        self.assertNotIn("TopSecret#1", text)
        self.assertIn("<redacted>", text)


if __name__ == "__main__":
    unittest.main()
