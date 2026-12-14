# -*- coding: utf-8 -*-
"""tools/sync_game_data.py 的新导出/差异/本地同步逻辑单测（不访问游戏安装目录）。"""

import json
import tempfile
import unittest
from pathlib import Path

from tools import sync_game_data as sync


def _unit(uid, name, desc, price=2, cat="Infantry", country="US"):
    return {
        "id": uid,
        "name": name,
        "descriptorName": desc,
        "commandPoints": price,
        "factoryDescriptor": "EFactory/" + cat,
        "unitType": {"country": country},
    }


def _division(did, descriptor, name, zh, alliance="NATO", country="US", playable=True):
    packs = []
    if playable:
        packs = [{
            "unitDescriptor": "Descriptor_Unit_Alpha",
            "availableWithoutTransport": True,
            "numberOfCards": 2,
            "numberOfUnitsInPack": 4,
            "numberOfUnitInPackXPMultiplier": [1, 1, 0, 0],
            "availableTransportList": [],
        }]
    return {
        "id": did,
        "descriptor": descriptor,
        "name": name,
        "alliance": alliance,
        "country": country,
        "tags": [],
        "maxActivationPoints": 50,
        "costMatrix": {"matrix": [{"name": "EFactory/Infantry", "activationCosts": [1, 2]}]},
        "packs": packs,
    }


def _runtime():
    extracted = {
        "units": [
            _unit(3000, "Bravo", "Descriptor_Unit_Bravo", 4, "Tanks", "FR"),
            _unit(10, "Alpha", "Descriptor_Unit_Alpha", 2),
        ],
        "divisions": [
            _division(9, "Descriptor_Deck_Division_TestTwo_multi", "Test Two", "", "PACT", "POL", False),
            _division(5, "Descriptor_Deck_Division_Test_multi", "Test One", "测试一", "NATO", "US", True),
        ],
        "div_zh": {"5": "测试一"},
    }
    maps = [{"code": "_A", "name": "Alpha", "zh": "甲", "mode": "1v1"}]
    return sync._build_runtime_meta(extracted, maps, {})


def _snapshot(unit_names, div_packs, divisions_meta, maps, prices=None, images=None):
    return {
        "manifest": {},
        "unit_names": unit_names,
        "unit_desc": {k: "Descriptor_Unit_%s" % v for k, v in unit_names.items()},
        "unit_prices": prices or {},
        "divisions_meta": divisions_meta,
        "div_packs": div_packs,
        "maps": maps,
        "images": images or {"units": 0, "divisions": 0, "missing": 0},
    }


class TestSharedExport(unittest.TestCase):
    def test_units_and_divisions_are_sorted_and_complete(self):
        runtime = _runtime()
        out = sync.assemble_shared_export(runtime, 217301, "r217301-deadbeef", 123)
        self.assertEqual([u["id"] for u in out["units"]], [10, 3000])
        self.assertEqual(set(out["units"][0]), {
            "id", "name", "descriptorName", "commandPoints", "factoryDescriptor", "country"})
        self.assertEqual(out["units"][0]["country"], "US")
        self.assertEqual(out["units"][1]["factoryDescriptor"], "EFactory/Tanks")

        self.assertEqual([d["id"] for d in out["divisions"]], [5, 9])
        five = out["divisions"][0]
        self.assertEqual(five["cfg"], "Test")
        self.assertEqual((five["name"], five["zh"]), ("Test One", "测试一"))
        self.assertEqual((five["co"], five["country"], five["playable"]), ("NATO", "US", True))
        self.assertEqual(five["maxActivationPoints"], 50)
        nine = out["divisions"][1]
        self.assertEqual((nine["co"], nine["playable"]), ("PACT", False))

        m = out["manifest"]
        self.assertEqual(m["revision"], 217301)
        self.assertEqual(m["data_version"], "r217301-deadbeef")
        self.assertEqual((m["units_count"], m["divisions_count"], m["playable_divisions_count"]), (2, 2, 1))
        self.assertEqual(m["maps_count"], 1)
        self.assertEqual(m["unit_images_dir"], "web/images/units")
        self.assertEqual(m["division_images_dir"], "web/images/divisions")

    def test_cfg_strips_prefix_and_optional_suffix(self):
        self.assertEqual(sync._cfg_from_descriptor("Descriptor_Deck_Division_16e_Mecanisee_multi"),
                         "16e_Mecanisee")
        # r217301 实机存在不带 _multi 的战役师团描述符。
        self.assertEqual(sync._cfg_from_descriptor("Descriptor_Deck_Division_RDA_Rugen_Gruppierung"),
                         "RDA_Rugen_Gruppierung")
        with self.assertRaises(ValueError):
            sync._cfg_from_descriptor("Something_else_multi")
        with self.assertRaises(ValueError):
            sync._cfg_from_descriptor("Descriptor_Deck_Division_")


class TestDiffReport(unittest.TestCase):
    def _reports(self):
        old = _snapshot(
            {"1": "A", "2": "B"},
            {"5": {"packs": {"Descriptor_Unit_A": {"n": 4, "mult": [1, 1, 0, 0], "max_cards": 2, "transports": [0]}},
                   "costs": {"Infantry": [1]}, "max": 50, "name": "Old", "zh": "旧"}},
            {"5": {"coal": 0, "playable": True}, "7": {"coal": 1, "playable": False}},
            [{"code": "_A", "name": "Alpha", "zh": "甲", "mode": "1v1"},
             {"code": "_B", "name": "Bravo", "zh": "乙", "mode": "2v2"}],
            prices={"1": {"price": 2, "cat": "Infantry"}, "2": {"price": 5, "cat": "Tanks"}},
            images={"units": 10, "divisions": 2, "missing": 1},
        )
        new = _snapshot(
            {"1": "A", "2": "Bravo2", "3": "C"},
            {"5": {"packs": {"Descriptor_Unit_A": {"n": 4, "mult": [1, 1, 0, 0], "max_cards": 3, "transports": [0]}},
                   "costs": {"Infantry": [2]}, "max": 55, "name": "Old2", "zh": "旧二"},
             "9": {"packs": {}, "costs": {}, "max": 50, "name": "New", "zh": "新"}},
            {"5": {"coal": 0, "playable": True}, "9": {"coal": 1, "playable": True}},
            [{"code": "_A", "name": "Alpha", "zh": "甲", "mode": "1v1"},
             {"code": "_C", "name": "Charlie", "zh": "丙", "mode": "3v3"}],
            prices={"1": {"price": 3, "cat": "Infantry"}, "2": {"price": 5, "cat": "Tanks"},
                    "3": {"price": 7, "cat": "Art"}},
            images={"units": 12, "divisions": 3, "missing": 0},
        )
        runtime = {"divisions_detail": [
            {"id": 5, "descriptor": "Descriptor_Deck_Division_Old2_multi", "cfg": "Old2", "name": "Old2",
             "zh": "旧二", "alliance": "NATO", "co": "NATO", "country": "US", "playable": True,
             "maxActivationPoints": 55},
            {"id": 9, "descriptor": "Descriptor_Deck_Division_New_multi", "cfg": "New", "name": "New",
             "zh": "新", "alliance": "PACT", "co": "PACT", "country": "POL", "playable": True,
             "maxActivationPoints": 50},
        ], "units_detail": []}
        checks = [{"key": "x", "ok": True, "text": "全部通过"}]
        return sync.render_diff_report(old, new, runtime, checks)

    def test_report_contains_all_requested_sections(self):
        text = self._reports()
        for heading in ("## 总数变化", "## 师团变化", "## 单位变化", "## 卡池与平衡", "## 地图变化",
                        "## 编解码与保安自检"):
            self.assertIn(heading, text)
        self.assertIn("| 3 | C |", text)
        self.assertIn("Bravo2", text)
        self.assertIn("上涨 1", text)
        self.assertIn("卡池变动师团：1 / 1", text)
        self.assertIn("max_cards 变动 1 条", text)
        self.assertIn("激活点矩阵（costs）变动 1 条", text)
        self.assertIn("| _C | Charlie | 丙 | 3v3 |", text)
        self.assertIn("| 9 | New | New | 新 | PACT | POL | 是 | 50 |", text)
        self.assertIn("- [通过] 全部通过", text)


class TestSnapshotAndApply(unittest.TestCase):
    def test_parse_serializer_strips_unit_path_prefix_and_offsets_ids(self):
        text = """
        DivisionIds = MAP [
            (Descriptor_Deck_Division_Test_multi, 5),
        ]
        UnitIds = MAP [
            ($/GFX/Unit/Descriptor_Unit_Alpha, 9),
            ($/GFX/Unit/Descriptor_Unit_Bravo, 2999),
        ]
        """
        with tempfile.TemporaryDirectory() as td:
            path = Path(td) / "DeckSerializer.ndf"
            path.write_text(text, encoding="utf-8")
            parsed = sync._parse_serializer(path)
        self.assertEqual(parsed["divisions"], {"Descriptor_Deck_Division_Test_multi": 5})
        self.assertEqual(parsed["units"], {
            "Descriptor_Unit_Alpha": 10,
            "Descriptor_Unit_Bravo": 3000,
        })

    def test_snapshot_reads_manifest_and_maps_fallback(self):
        with tempfile.TemporaryDirectory() as td:
            meta = Path(td) / "meta"
            meta.mkdir()
            (meta / "unit_names.json").write_text(json.dumps({"1": "A"}), encoding="utf-8")
            (meta / "data_manifest.json").write_text(json.dumps({
                "counts": {"unit_images": 7, "division_images": 3, "unit_images_missing": 2}
            }), encoding="utf-8")
            images = Path(td) / "images"
            (images / "units").mkdir(parents=True)
            (images / "divisions").mkdir()
            snap = sync.snapshot_from_dirs(meta, Path(td) / "missing_pool.json", images)
            self.assertEqual(snap["unit_names"], {"1": "A"})
            self.assertEqual(snap["maps"], [])
            self.assertEqual(snap["images"], {"units": 7, "divisions": 3, "missing": 2})

    def test_apply_local_syncs_maps_pool_and_agent_and_backs_up(self):
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            (root / "meta").mkdir()
            (root / "meta" / "unit_names.json").write_text('{"1":"old"}', encoding="utf-8")
            (root / "data").mkdir()
            (root / "data" / "maps_pool.json").write_text('{"old":1}', encoding="utf-8")
            (root / "agent").mkdir()
            (root / "agent" / "unit_names.json").write_text('{"1":"old"}', encoding="utf-8")
            (root / "agent" / "divisions_meta.json").write_text('{"old":1}', encoding="utf-8")
            (root / "web" / "images" / "units").mkdir(parents=True)
            (root / "web" / "images" / "units" / "old.webp").write_bytes(b"old")

            payload = Path(td) / "_payload"
            (payload / "meta").mkdir(parents=True)
            (payload / "meta" / "unit_names.json").write_text('{"1":"new"}', encoding="utf-8")
            (payload / "meta" / "divisions_meta.json").write_text('{"5":{"playable":true}}', encoding="utf-8")
            pool = {"version": 1, "maps": [{"code": "_A"}]}
            (payload / "data").mkdir()
            (payload / "data" / "maps_pool.json").write_text(json.dumps(pool), encoding="utf-8")
            (payload / "meta" / "maps_pool.json").write_text(json.dumps(pool), encoding="utf-8")
            (payload / "images" / "units").mkdir(parents=True)
            (payload / "images" / "units" / "new.webp").write_bytes(b"new")

            sync.apply_local(payload, root=root)

            self.assertEqual((root / "meta" / "unit_names.json").read_text(encoding="utf-8"), '{"1":"new"}')
            self.assertEqual((root / "agent" / "unit_names.json").read_bytes(),
                             (root / "meta" / "unit_names.json").read_bytes())
            self.assertEqual((root / "agent" / "divisions_meta.json").read_bytes(),
                             (root / "meta" / "divisions_meta.json").read_bytes())
            self.assertEqual((root / "meta" / "maps_pool.json").read_bytes(),
                             (root / "data" / "maps_pool.json").read_bytes())
            self.assertTrue((root / "web" / "images" / "units" / "new.webp").is_file())

            backups = list((root / "data" / ".sync_backups").glob("local-bak-*"))
            self.assertEqual(len(backups), 1)
            self.assertEqual((backups[0] / "meta" / "unit_names.json").read_text(encoding="utf-8"), '{"1":"old"}')
            self.assertEqual((backups[0] / "agent" / "unit_names.json").read_text(encoding="utf-8"), '{"1":"old"}')
            self.assertEqual((backups[0] / "data" / "maps_pool.json").read_text(encoding="utf-8"), '{"old":1}')

    def test_push_allowlist_matches_server(self):
        self.assertTrue(sync.PUSH_PATH_RE.match("meta/div_packs.json"))
        self.assertTrue(sync.PUSH_PATH_RE.match("meta/maps_pool.json"))
        self.assertTrue(sync.PUSH_PATH_RE.match("data/maps_pool.json"))
        self.assertTrue(sync.PUSH_PATH_RE.match("images/units/1.webp"))
        self.assertFalse(sync.PUSH_PATH_RE.match("agent/unit_names.json"))
        self.assertFalse(sync.PUSH_PATH_RE.match("data/shared_export/units.json"))


if __name__ == "__main__":
    unittest.main()
