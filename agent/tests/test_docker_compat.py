# -*- coding: utf-8 -*-
"""跨环境 Docker 兼容回归测试（rcon_port/password 写法、bridge 网络、settings 挂载、容器发现）。"""

import json
import os
import sys
import tempfile
import unittest
from unittest import mock

_AGENT_DIR = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
if _AGENT_DIR not in sys.path:
    sys.path.insert(0, _AGENT_DIR)

import warno_agent as A


def _mk_inspect(cmd=None, entrypoint=None, args=None, env=None,
                net_mode="host", ports=None, ip="", networks=None):
    return {
        "Args": args or [],
        "Config": {
            "Cmd": cmd,
            "Entrypoint": entrypoint,
            "Env": env or [],
        },
        "HostConfig": {"NetworkMode": net_mode},
        "NetworkSettings": {
            "Ports": ports or {},
            "IPAddress": ip,
            "Networks": networks or {},
        },
    }


class TestRconConfigVariants(unittest.TestCase):
    def test_single_dash_space_classic(self):
        info = _mk_inspect(cmd=["-rcon_port", "27015", "-rcon_password", "pass123"])
        self.assertEqual(A._parse_rcon_from_inspect(info), ("27015", "pass123", "127.0.0.1"))

    def test_double_dash_equals_bug_repro(self):
        """复现第三方服务器真实写法：--rcon_port=27015 / --rcon_password=xxx。"""
        info = _mk_inspect(cmd=["--rcon_port=27015", "--rcon_password=mysecret"])
        self.assertEqual(A._parse_rcon_from_inspect(info), ("27015", "mysecret", "127.0.0.1"))

    def test_single_dash_equals_and_equals_inside_password(self):
        info = _mk_inspect(cmd=["-rcon_port=27016", "-rcon_password=a=b==c"])
        self.assertEqual(A._parse_rcon_from_inspect(info), ("27016", "a=b==c", "127.0.0.1"))

    def test_double_dash_space_and_hyphen_variant(self):
        info = _mk_inspect(cmd=["--rcon-port", "27017", "--rcon-password", "pw_99"])
        self.assertEqual(A._parse_rcon_from_inspect(info), ("27017", "pw_99", "127.0.0.1"))

    def test_entrypoint_shell_string_with_quoted_password(self):
        info = _mk_inspect(
            entrypoint=["/bin/sh", "-c"],
            cmd=["/server/warno --rcon_port=27018 --rcon_password='p@ss word' -port 13128"],
        )
        self.assertEqual(A._parse_rcon_from_inspect(info), ("27018", "p@ss word", "127.0.0.1"))

    def test_env_direct_and_game_params_and_cmd_override(self):
        info1 = _mk_inspect(env=["RCON_PORT=27019", "RCON_PASSWORD=envpw"])
        self.assertEqual(A._parse_rcon_from_inspect(info1), ("27019", "envpw", "127.0.0.1"))

        info2 = _mk_inspect(env=["GAME_PARAMS=-port 13128 --rcon_port=27020 --rcon_password=gp_pw"])
        self.assertEqual(A._parse_rcon_from_inspect(info2), ("27020", "gp_pw", "127.0.0.1"))

        # Cmd 优先级高于 Env
        info3 = _mk_inspect(
            env=["RCON_PORT=27019", "RCON_PASSWORD=oldpw"],
            cmd=["--rcon_port=27021", "--rcon_password=newpw"],
        )
        self.assertEqual(A._parse_rcon_from_inspect(info3), ("27021", "newpw", "127.0.0.1"))

    def test_bridge_remapped_host_port(self):
        info = _mk_inspect(
            cmd=["--rcon_port=27015", "--rcon_password=pw"],
            net_mode="bridge",
            ports={"27015/tcp": [{"HostIp": "0.0.0.0", "HostPort": "37015"}]},
        )
        self.assertEqual(A._parse_rcon_from_inspect(info), ("37015", "pw", "127.0.0.1"))

    def test_bridge_specific_host_ip(self):
        info = _mk_inspect(
            cmd=["--rcon_port=27015", "--rcon_password=pw"],
            net_mode="bridge",
            ports={"27015/tcp": [{"HostIp": "127.0.0.2", "HostPort": "27015"}]},
        )
        self.assertEqual(A._parse_rcon_from_inspect(info), ("27015", "pw", "127.0.0.2"))

    def test_bridge_unmapped_uses_container_ip(self):
        info = _mk_inspect(
            cmd=["--rcon_port=27015", "--rcon_password=pw"],
            net_mode="warno_net",
            networks={"warno_net": {"IPAddress": "172.18.0.5"}},
        )
        self.assertEqual(A._parse_rcon_from_inspect(info), ("27015", "pw", "172.18.0.5"))

    def test_missing_port_or_password_returns_none(self):
        self.assertIsNone(A._parse_rcon_from_inspect(_mk_inspect(cmd=["--rcon_port=27015"])))
        self.assertIsNone(A._parse_rcon_from_inspect(_mk_inspect(cmd=["--rcon_password=pw"])))

    def test_rcon_config_reads_docker_inspect_json_array(self):
        fake = mock.Mock(stdout=json.dumps([_mk_inspect(cmd=["--rcon_port=27016", "--rcon_password=ok"])]))
        with mock.patch.object(A, "_run", return_value=fake):
            self.assertEqual(A.rcon_config("room2"), ("27016", "ok", "127.0.0.1"))


class TestRconHostPropagation(unittest.TestCase):
    def test_rcon_command_passes_custom_host(self):
        with mock.patch.object(A.socket, "create_connection", side_effect=OSError("refused")) as m:
            res = A.rcon_command("27015", "pw", "display_all_clients", host="172.18.0.5")
            self.assertIsNone(res)
            m.assert_called_once_with(("172.18.0.5", 27015), timeout=3.0)

    def test_rcon_link_passes_custom_host(self):
        link = A.RconLink("27015", "pw", host="172.18.0.5")
        with mock.patch.object(A.socket, "create_connection", side_effect=OSError("refused")) as m:
            with self.assertRaises(OSError):
                link._connect()
            m.assert_called_once_with(("172.18.0.5", 27015), timeout=3.0)


class TestSettingsDirMounts(unittest.TestCase):
    def test_exact_server_settings_preferred(self):
        mounts = [
            {"Destination": "/app/settings", "Source": "/other"},
            {"Destination": "/server/settings", "Source": "/host/s1"},
        ]
        self.assertEqual(A._select_settings_dir_from_mounts(mounts), "/host/s1")

    def test_custom_settings_suffix(self):
        mounts = [{"Destination": "/warno/settings/", "Source": "/srv/warno/settings"}]
        self.assertEqual(A._select_settings_dir_from_mounts(mounts), "/srv/warno/settings")

    def test_content_probe_direct_and_nested(self):
        with tempfile.TemporaryDirectory() as td:
            # 场景 A：直接挂 /config，里面放 variables.ini
            cfg_dir = os.path.join(td, "cfg")
            os.makedirs(cfg_dir)
            with open(os.path.join(cfg_dir, "variables.ini"), "w", encoding="utf-8") as f:
                f.write("ServerName = Test\n")
            self.assertEqual(
                A._select_settings_dir_from_mounts([{"Destination": "/config", "Source": cfg_dir}]),
                cfg_dir,
            )

            # 场景 B：把父目录 /server 整目录挂出来，里面有 settings/maps.ini
            srv_dir = os.path.join(td, "srv")
            sub = os.path.join(srv_dir, "settings")
            os.makedirs(sub)
            with open(os.path.join(sub, "maps.ini"), "w", encoding="utf-8") as f:
                f.write("_2x2_map\n")
            self.assertEqual(
                A._select_settings_dir_from_mounts([{"Destination": "/server", "Source": srv_dir}]),
                sub,
            )


class TestDiscoverContainers(unittest.TestCase):
    def test_matches_image_or_container_name_and_excludes_control_plane(self):
        sample = "\n".join([
            "warno-server1\teugensystems/warno:latest",
            "warno-custom2\tmyregistry/eugen-dedi:v1",
            "warno-web\tpython:3.12-slim",
            "warno-agent\tpython:3.12-slim",
            "warno-watchdog\tubuntu:24.04",
            "cloudflared-warno\tcloudflare/cloudflared:latest",
            "nginx-proxy\tnginx:1.26",
        ])
        fake = mock.Mock(stdout=sample)
        with mock.patch.object(A.subprocess, "run", return_value=fake):
            found = A.discover_containers("warno")
        self.assertEqual(found, ["warno-server1", "warno-custom2"])


if __name__ == "__main__":
    unittest.main()
