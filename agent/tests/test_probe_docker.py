# -*- coding: utf-8 -*-
"""probe_docker.py 纯离线 mock 单元测试（不依赖 docker / ufw / 真实网络）。"""
import io
import json
import os
import sys
import unittest
from contextlib import redirect_stdout
from unittest import mock

AGENT_DIR = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
sys.path.insert(0, AGENT_DIR)
import probe_docker as P


def make_inspect(network_mode="bridge", bindings=None, image="eugensystems/warno:latest"):
    ports = {}
    if bindings is not None:
        ports["27725/tcp"] = bindings
    return {
        "Config": {"Image": image},
        "State": {"Running": True},
        "HostConfig": {
            "NetworkMode": network_mode,
            "LogConfig": {"Type": "json-file"},
        },
        "NetworkSettings": {"Ports": ports},
    }


BIND_PUBLIC = [{"HostIp": "0.0.0.0", "HostPort": "27725"}]
BIND_LOOPBACK = [{"HostIp": "127.0.0.1", "HostPort": "27725"}]


class TestExposureBridge(unittest.TestCase):
    def test_bridge_public_bind_is_critical(self):
        info = make_inspect("bridge", BIND_PUBLIC)
        res = P.assess_rcon_exposure(info, 27725)
        self.assertEqual(res["level"], "CRITICAL")
        self.assertIn("UFW", res["reason"])
        self.assertIn("127.0.0.1:27725:27725", res["fix_hint"])

    def test_bridge_ipv6_any_bind_is_critical(self):
        info = make_inspect("bridge", [{"HostIp": "::", "HostPort": "27725"}])
        self.assertEqual(P.assess_rcon_exposure(info, 27725)["level"], "CRITICAL")

    def test_bridge_empty_hostip_is_critical(self):
        info = make_inspect("bridge", [{"HostIp": "", "HostPort": "27725"}])
        self.assertEqual(P.assess_rcon_exposure(info, 27725)["level"], "CRITICAL")

    def test_bridge_loopback_is_ok(self):
        info = make_inspect("bridge", BIND_LOOPBACK)
        res = P.assess_rcon_exposure(info, 27725)
        self.assertEqual(res["level"], "OK")
        self.assertIn("127.0.0.1", res["reason"])

    def test_bridge_unmapped_container_ip_is_ok(self):
        info = make_inspect("bridge", None)
        res = P.assess_rcon_exposure(info, 27725)
        self.assertEqual(res["level"], "OK")
        self.assertIn("未发布", res["reason"])

    def test_unconfigured_rcon_is_ok(self):
        info = make_inspect("bridge", BIND_PUBLIC)
        res = P.assess_rcon_exposure(info, None)
        self.assertEqual(res["level"], "OK")


class TestExposureHost(unittest.TestCase):
    UFW_OFF = "Status: inactive\n"
    UFW_BLOCK = (
        "Status: active\n"
        "Default: deny (incoming), allow (outgoing), disabled (routed)\n"
        "To                         Action      From\n"
        "--                         ------      ----\n"
        "22/tcp                     ALLOW IN    Anywhere\n"
    )
    UFW_ALLOW_RCON = (
        "Status: active\n"
        "Default: deny (incoming), allow (outgoing), disabled (routed)\n"
        "To                         Action      From\n"
        "--                         ------      ----\n"
        "27725/tcp                  ALLOW IN    Anywhere\n"
    )

    def test_host_ufw_inactive_is_critical(self):
        info = make_inspect("host", None)
        res = P.assess_rcon_exposure(info, 27725, ufw_text=self.UFW_OFF)
        self.assertEqual(res["level"], "CRITICAL")
        self.assertIn("ufw deny 27725/tcp", res["fix_hint"])
        self.assertIn("安全组", res["fix_hint"])

    def test_host_ufw_blocking_is_ok(self):
        info = make_inspect("host", None)
        res = P.assess_rcon_exposure(info, 27725, ufw_text=self.UFW_BLOCK)
        self.assertEqual(res["level"], "OK")
        self.assertIn("默认拒绝", res["reason"])

    def test_host_ufw_explicit_allow_is_warn(self):
        info = make_inspect("host", None)
        res = P.assess_rcon_exposure(info, 27725, ufw_text=self.UFW_ALLOW_RCON)
        self.assertEqual(res["level"], "WARN")
        self.assertIn("ALLOW", res["reason"])

    def test_parse_ufw_status_variants(self):
        active, deny, allowed = P.parse_ufw_status(
            "Status: active\nDefault: deny (incoming)\n"
            "27725/tcp (v6) ALLOW Anywhere (v6)\n"
            "27700:27735/tcp ALLOW IN Anywhere\n"
            "80/tcp REJECT IN Anywhere\n")
        self.assertTrue(active)
        self.assertTrue(deny)
        self.assertTrue(P._port_allowed(allowed, 27725))
        self.assertTrue(P._port_allowed(allowed, 27710))
        self.assertFalse(P._port_allowed(allowed, 80))


class TestProbeContainer(unittest.TestCase):
    def _patch_all(self, inspect_info, ufw_text=""):
        patches = [
            mock.patch.object(P, "docker_inspect", return_value=inspect_info),
            mock.patch.object(P, "docker_log_readable", return_value=True),
            mock.patch.object(P, "ufw_status", return_value=ufw_text),
            mock.patch.object(P.ag, "rcon_config",
                              return_value=(27725, "s3cret-pw", "172.18.0.3")),
            mock.patch.object(P.ag, "rcon_command",
                              return_value="Client list:\n0 Alice\n"),
            mock.patch.object(P.ag, "settings_dir", return_value="/tmp/settings"),
            mock.patch.object(P.ag, "_resolve_maps_file",
                              return_value=("/tmp/settings/maps.txt", "maps.txt", "bare")),
            mock.patch.object(P.ag, "read_maps_ini",
                              return_value=(["_Hesse", "_DarkStream"], "")),
            mock.patch.object(P.ag, "op_bans",
                              return_value={"ok": True, "bans": {"1": "x", "2": "y"}}),
            mock.patch.object(P.ag, "read_variables_ini",
                              return_value={"ServerName": "WARNO Room 1 - 10vs10"}),
        ]
        started = []
        for p in patches:
            started.append(p.start())
            self.addCleanup(p.stop)
        return started

    def test_probe_container_fields_and_single_rcon_call(self):
        self._patch_all(make_inspect("bridge", BIND_PUBLIC))
        with mock.patch("os.path.isdir", return_value=True), \
                mock.patch("os.access", return_value=True):
            rep = P.probe_container("warno-1")
        for key in ("container", "image", "running", "network_mode",
                    "log_driver", "log_readable", "rcon",
                    "rcon_public_exposure", "settings_dir",
                    "settings_writable", "maps_file", "maps_count",
                    "bans_count", "server_name"):
            self.assertIn(key, rep)
        self.assertEqual(rep["container"], "warno-1")
        self.assertTrue(rep["running"])
        self.assertTrue(rep["log_readable"])
        self.assertEqual(rep["rcon"],
                         {"configured": True, "host": "172.18.0.3",
                          "port": 27725, "reachable": True, "error": ""})
        self.assertEqual(rep["rcon_public_exposure"]["level"], "CRITICAL")
        self.assertEqual(rep["maps_file"], "maps.txt")
        self.assertEqual(rep["maps_count"], 2)
        self.assertEqual(rep["bans_count"], 2)
        self.assertEqual(rep["server_name"], "WARNO Room 1 - 10vs10")
        # 只读探测命令恰好一次，且绝不含/泄露密码
        args = P.ag.rcon_command.call_args
        self.assertEqual(args[0][2], "display_all_clients")
        self.assertNotIn("s3cret-pw", json.dumps(rep, ensure_ascii=False))

    def test_probe_disabled_rcon(self):
        self._patch_all(make_inspect("bridge", None))
        with mock.patch.object(P.ag, "rcon_config", return_value=None):
            rep = P.probe_container("warno-2")
        self.assertFalse(rep["rcon"]["configured"])
        self.assertEqual(rep["rcon_public_exposure"]["level"], "OK")


class TestJsonOutput(unittest.TestCase):
    def test_main_json_format_via_stdout(self):
        fake = {
            "container": "warno-1",
            "image": "eugensystems/warno:latest",
            "running": True,
            "network_mode": "bridge",
            "log_driver": "json-file",
            "log_readable": True,
            "rcon": {"configured": True, "host": "172.18.0.3",
                     "port": 27725, "reachable": True, "error": ""},
            "rcon_public_exposure": {"level": "OK", "reason": "ok", "fix_hint": ""},
            "settings_dir": "/tmp/settings",
            "settings_writable": True,
            "maps_file": "maps.txt",
            "maps_count": 1,
            "bans_count": 0,
            "server_name": "WARNO Room 1 - 10vs10",
        }
        buf = io.StringIO()
        with mock.patch.object(P, "find_containers", return_value=["warno-1"]), \
                mock.patch.object(P, "probe_container", return_value=fake), \
                redirect_stdout(buf):
            rc = P.main(["--json", "--image", "eugensystems/warno"])
        self.assertEqual(rc, 0)
        data = json.loads(buf.getvalue())
        self.assertTrue(data["ok"])
        self.assertEqual(data["summary"], {"containers": 1, "critical": 0,
                                           "warn": 0, "ok": 1})
        self.assertEqual(len(data["containers"]), 1)
        self.assertEqual(data["containers"][0]["container"], "warno-1")
        self.assertEqual(data["containers"][0]["maps_file"], "maps.txt")

    def test_main_text_report_and_container_override(self):
        fake = {
            "container": "custom-room",
            "image": "eugensystems/warno:latest",
            "running": True,
            "network_mode": "bridge",
            "log_driver": "json-file",
            "log_readable": True,
            "rcon": {"configured": False, "host": "", "port": None,
                     "reachable": False, "error": "未配置 RCON（端口/密码）"},
            "rcon_public_exposure": {"level": "CRITICAL", "reason": "公网裸奔",
                                     "fix_hint": "-p 127.0.0.1:27725:27725"},
            "settings_dir": "/tmp/settings",
            "settings_writable": True,
            "maps_file": "maps.txt",
            "maps_count": 3,
            "bans_count": 1,
            "server_name": "Room",
        }
        buf = io.StringIO()
        with mock.patch.object(P, "find_containers",
                               return_value=["custom-room"]) as fc, \
                mock.patch.object(P, "probe_container", return_value=fake), \
                redirect_stdout(buf):
            rc = P.main(["--container", "custom-room"])
        self.assertEqual(rc, 0)
        fc.assert_called_once_with(P.DEFAULT_IMAGE_FILTER, ["custom-room"])
        out = buf.getvalue()
        self.assertIn("[CRITICAL] custom-room", out)
        self.assertIn("maps.txt", out)
        self.assertIn("-p 127.0.0.1:27725:27725", out)

    def test_find_containers_comma_and_repeat(self):
        names = P.find_containers("x", ["a,b", "b", "c"])
        self.assertEqual(names, ["a", "b", "c"])


if __name__ == "__main__":
    unittest.main()
