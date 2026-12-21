# -*- coding: utf-8 -*-
"""tools/sync_game_data.py 的新导出/差异/本地同步逻辑单测（不访问游戏安装目录）。"""

import json
import hashlib
import shutil
import tempfile
import unittest
from pathlib import Path
from unittest import mock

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


def _write_json(path, obj):
    path = Path(path)
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(json.dumps(obj, ensure_ascii=False, indent=1), encoding="utf-8")


def _write_snapshot_tree(root, runtime, *, revision=217301, data_version="r217301-test",
                         generated_at=1700000000, images=None, with_agent=False):
    """在 root 下写出与 sync.snapshot_from_dirs 兼容的 meta/data/images 布局。"""
    root = Path(root)
    meta = root / "meta"
    meta.mkdir(parents=True, exist_ok=True)
    for name in ("unit_names", "unit_desc", "unit_prices", "divisions_meta", "div_packs"):
        _write_json(meta / (name + ".json"), runtime[name])
    images = images or {}
    unit_imgs = images.get("units") or {}
    div_imgs = images.get("divisions") or {}
    manifest = {
        "revision": revision,
        "data_version": data_version,
        "generated_at": generated_at,
        "counts": {
            "unit_images": len(unit_imgs),
            "division_images": len(div_imgs),
            "unit_images_missing": 0,
        },
    }
    _write_json(meta / "data_manifest.json", manifest)
    maps_payload = {"version": 1, "maps": runtime["maps"]}
    _write_json(root / "data" / "maps_pool.json", maps_payload)
    _write_json(meta / "maps_pool.json", maps_payload)
    for sub, files in (("units", unit_imgs), ("divisions", div_imgs)):
        for name, content in files.items():
            p = root / "images" / sub / name
            p.parent.mkdir(parents=True, exist_ok=True)
            p.write_bytes(content)
    if with_agent:
        agent = root / "agent"
        agent.mkdir(parents=True, exist_ok=True)
        shutil.copy2(meta / "divisions_meta.json", agent / "divisions_meta.json")
        shutil.copy2(meta / "unit_names.json", agent / "unit_names.json")
    return manifest


def _bundle_for(payload_dir, runtime, revision=217301, data_version="r217301-test",
                generated_at=1700000000, skip_images=False):
    return {
        "payload_dir": Path(payload_dir),
        "runtime": runtime,
        "manifest": {"revision": revision, "generated_at": generated_at},
        "data_version": data_version,
        "source_dir": None,
        "skip_images": skip_images,
    }


class TestArchiveGameSources(unittest.TestCase):
    def _make_game_dir(self, root, *, with_maps=True, base=b"zip-bytes", maps=b"maps-bytes"):
        game_dir = Path(root) / "game"
        zip_path = game_dir / "Mods" / "ModData" / "base.zip"
        zip_path.parent.mkdir(parents=True, exist_ok=True)
        zip_path.write_bytes(base)
        if with_maps:
            (game_dir / "MAPS.txt").write_bytes(maps)
        return game_dir

    def test_archive_copies_sources_writes_sums_and_is_idempotent(self):
        with tempfile.TemporaryDirectory() as td:
            td = Path(td)
            game_dir = self._make_game_dir(td)
            archives = td / "archives"
            info = sync.archive_game_sources(game_dir, 217301, archives)
            self.assertEqual(info["status"], "archived")
            self.assertEqual(info["revision"], 217301)
            target = archives / "r217301"
            self.assertEqual(Path(info["dir"]), target)
            self.assertEqual(sorted(info["files"]), ["MAPS.txt", "base.zip"])
            self.assertEqual((target / "base.zip").read_bytes(), b"zip-bytes")
            self.assertEqual((target / "MAPS.txt").read_bytes(), b"maps-bytes")
            lines = (target / "SHA256SUMS.txt").read_text(encoding="utf-8").splitlines()
            self.assertEqual(len(lines), 2)
            by_name = {}
            for line in lines:
                self.assertRegex(line, r"^[0-9A-F]{64}  (?:base\.zip|MAPS\.txt)$")
                digest, name = line.split("  ", 1)
                by_name[name] = digest
            self.assertEqual(by_name["base.zip"], hashlib.sha256(b"zip-bytes").hexdigest().upper())
            self.assertEqual(by_name["MAPS.txt"], hashlib.sha256(b"maps-bytes").hexdigest().upper())
            self.assertTrue((target / "SHA256SUMS.txt").read_text(encoding="utf-8").endswith("\n"))

            # 源文件变化后仍应命中幂等跳过，不覆盖旧档。
            (game_dir / "Mods" / "ModData" / "base.zip").write_bytes(b"changed-new-source")
            (game_dir / "MAPS.txt").write_bytes(b"changed-maps")
            marker = target / "base.zip"
            before_mtime = marker.stat().st_mtime_ns
            info2 = sync.archive_game_sources(game_dir, 217301, archives)
            self.assertEqual(info2["status"], "skipped_existing")
            self.assertEqual(info2["files"], ["MAPS.txt", "base.zip"])
            self.assertEqual(marker.read_bytes(), b"zip-bytes")
            self.assertEqual(marker.stat().st_mtime_ns, before_mtime)

    def test_archive_idempotency_is_hash_case_insensitive_and_rearchives_when_corrupt(self):
        with tempfile.TemporaryDirectory() as td:
            td = Path(td)
            game_dir = self._make_game_dir(td, with_maps=False)
            archives = td / "archives"
            sync.archive_game_sources(game_dir, 7, archives)
            target = archives / "r7"
            sums_path = target / "SHA256SUMS.txt"
            # 小写 hash 也应视为校验通过。
            sums_path.write_text(sums_path.read_text(encoding="utf-8").lower(), encoding="utf-8")
            info = sync.archive_game_sources(game_dir, 7, archives)
            self.assertEqual(info["status"], "skipped_existing")
            self.assertEqual(info["files"], ["base.zip"])

            # 归档文件损坏时必须重新归档，并写入当前源。
            (target / "base.zip").write_bytes(b"corrupt")
            (game_dir / "Mods" / "ModData" / "base.zip").write_bytes(b"fresh")
            info2 = sync.archive_game_sources(game_dir, 7, archives)
            self.assertEqual(info2["status"], "archived")
            self.assertEqual((target / "base.zip").read_bytes(), b"fresh")
            self.assertEqual((target / "SHA256SUMS.txt").read_text(encoding="utf-8").count("\n"), 1)

    def test_archive_requires_base_zip(self):
        with tempfile.TemporaryDirectory() as td:
            with self.assertRaises(FileNotFoundError):
                sync.archive_game_sources(Path(td) / "empty-game", 1, Path(td) / "archives")


class TestDeployPlan(unittest.TestCase):
    def test_balance_patch_ignores_data_manifest_timestamp_and_skips_agent(self):
        with tempfile.TemporaryDirectory() as td:
            td = Path(td)
            runtime = _runtime()
            old_root = td / "old"
            payload = td / "payload"
            _write_snapshot_tree(old_root, runtime, revision=217301, data_version="r217301-a",
                                 generated_at=1000, images={"units": {"1.webp": b"one"}},
                                 with_agent=True)
            shutil.copytree(old_root / "images", old_root / "web" / "images")
            _write_snapshot_tree(payload, runtime, revision=217301, data_version="r217301-b",
                                 generated_at=999999, images={"units": {"1.webp": b"one"}},
                                 with_agent=True)
            plan = sync.compute_deploy_plan(old_root, payload)
            self.assertFalse(plan["web_sync_needed"])
            self.assertEqual(plan["web_changed_json"], [])
            self.assertEqual((plan["web_images_added"], plan["web_images_modified"],
                              plan["web_images_removed"]), (0, 0, 0))
            self.assertFalse(plan["agent_sync_needed"])
            self.assertEqual(plan["agent_changed_files"], [])
            self.assertFalse(plan["skip_images"])
            text = "\n".join(plan["summary_lines"])
            self.assertIn("divisions_meta.json / unit_names.json 零变动", text)
            self.assertIn("无需同步 VPS1/VPS3 warno-agent", text)
            self.assertIn("无需同步", text)
            self.assertNotIn("data_manifest.json", text)

    def test_new_unit_and_balance_change_report_web_and_agent(self):
        with tempfile.TemporaryDirectory() as td:
            td = Path(td)
            old_rt = _runtime()
            new_rt = json.loads(json.dumps(old_rt))
            new_rt["unit_names"]["3001"] = "Charlie"
            new_rt["unit_desc"]["3001"] = "Descriptor_Unit_Charlie"
            new_rt["unit_prices"]["3001"] = {"price": 3, "cat": "Infantry"}
            old_root = td / "old"
            payload = td / "payload"
            _write_snapshot_tree(old_root, old_rt, images={"units": {"same.webp": b"same"}},
                                 with_agent=True)
            shutil.copytree(old_root / "images", old_root / "web" / "images")
            _write_snapshot_tree(payload, new_rt,
                                 images={"units": {"same.webp": b"same-v2",
                                                   "new.webp": b"new"}})
            # 旧有 removed.webp 在新 payload 中不存在。
            (old_root / "web" / "images" / "units" / "removed.webp").write_bytes(b"old")
            plan = sync.compute_deploy_plan(old_root, payload)
            self.assertTrue(plan["web_sync_needed"])
            self.assertIn("meta/unit_names.json", plan["web_changed_json"])
            self.assertIn("meta/unit_desc.json", plan["web_changed_json"])
            self.assertNotIn("meta/data_manifest.json", plan["web_changed_json"])
            self.assertNotIn("meta/maps_pool.json", plan["web_changed_json"])
            self.assertEqual(plan["web_images_added"], 1)
            self.assertEqual(plan["web_images_modified"], 1)
            self.assertEqual(plan["web_images_removed"], 1)
            self.assertTrue(plan["agent_sync_needed"])
            self.assertEqual(plan["agent_changed_files"], ["unit_names.json"])
            self.assertIn("阶段 3", "\n".join(plan["summary_lines"]))
            self.assertIn("需要同步", "\n".join(plan["summary_lines"]))

    def test_images_skipped_and_agent_falls_back_to_old_meta(self):
        with tempfile.TemporaryDirectory() as td:
            td = Path(td)
            runtime = _runtime()
            old_root = td / "old"
            payload = td / "payload"
            _write_snapshot_tree(old_root, runtime, images={"units": {"1.webp": b"old"}})
            shutil.copytree(old_root / "images", old_root / "web" / "images")
            changed = json.loads(json.dumps(runtime))
            changed["div_packs"]["5"]["max"] = 60
            _write_snapshot_tree(payload, changed, images={"units": {"1.webp": b"new"}})
            # 无 agent/ 目录时回退比对 old_root/meta/<name>
            plan = sync.compute_deploy_plan(old_root, payload, skip_images=True)
            self.assertTrue(plan["skip_images"])
            self.assertTrue(plan["web_sync_needed"])
            self.assertEqual((plan["web_images_added"], plan["web_images_modified"],
                              plan["web_images_removed"]), (0, 0, 0))
            self.assertIn("meta/div_packs.json", plan["web_changed_json"])
            # div_packs 不是 agent 同步文件 -> 阶段 4 仍零变动（agent/ 不存在时回退 meta 相同）
            self.assertFalse(plan["agent_sync_needed"])
            self.assertEqual(plan["agent_changed_files"], [])


class TestControllerDiffAndPublish(unittest.TestCase):
    def _old_runtime(self):
        old = json.loads(json.dumps(_runtime()))
        old["unit_names"].pop("3000")
        old["unit_desc"].pop("3000")
        old["unit_prices"].pop("3000")
        old["unit_prices"]["10"]["price"] = 3
        old["units_detail"] = [u for u in old["units_detail"] if int(u["id"]) != 3000]
        old["div_packs"]["5"]["max"] = 40
        old["div_packs"]["5"]["packs"]["Descriptor_Unit_Alpha"]["max_cards"] = 3
        return old

    def test_publish_writes_controller_diff_deploy_plan_and_report_section(self):
        with tempfile.TemporaryDirectory() as td:
            td = Path(td)
            runtime = _runtime()
            old_root = td / "old"
            payload = td / "payload"
            _write_snapshot_tree(old_root, self._old_runtime(), revision=217300,
                                 data_version="r217300-old", generated_at=111, with_agent=True)
            _write_snapshot_tree(payload, runtime, revision=217301,
                                 data_version="r217301-new", generated_at=222, with_agent=True)
            bundle = _bundle_for(payload, runtime, revision=217301,
                                 data_version="r217301-new", generated_at=222)
            archive = {"status": "archived", "revision": 217301, "dir": "X", "files": ["base.zip"]}
            checks = [{"key": "k", "ok": True, "text": "全部通过"}]
            with mock.patch.object(sync, "compatibility_checks", return_value=checks):
                res = sync.publish_shared_export(bundle, old_root=old_root, archive=archive)
            export_dir = old_root / "data" / "shared_export"
            self.assertEqual(Path(res["export_dir"]), export_dir)
            for name in sync.SHARED_EXPORT_FILES:
                self.assertTrue((export_dir / name).is_file(), name)
            self.assertIn("controller_diff.json", sync.SHARED_EXPORT_FILES)
            report = (export_dir / "diff_report.md").read_text(encoding="utf-8")
            self.assertLess(report.index("## 上线判定（阶段 3 / 阶段 4）"), report.index("## 总数变化"))
            self.assertIn("## 上线判定（阶段 3 / 阶段 4）", report)

            deploy = json.loads((export_dir / "deploy_plan.json").read_text(encoding="utf-8"))
            self.assertIn("web_sync_needed", deploy)
            self.assertIn("summary_lines", deploy)

            diff = json.loads((export_dir / "controller_diff.json").read_text(encoding="utf-8"))
            for key in ("old_revision", "new_revision", "old_version", "new_version",
                        "generated_at", "counts", "divisions", "units", "div_packs",
                        "maps", "deploy_plan", "archive", "checks_ok", "checks"):
                self.assertIn(key, diff)
            self.assertEqual(diff["old_revision"], 217300)
            self.assertEqual(diff["new_revision"], 217301)
            self.assertEqual(diff["old_version"], "r217300-old")
            self.assertEqual(diff["new_version"], "r217301-new")
            self.assertEqual(diff["units"]["added"], [3000])
            self.assertEqual(len(diff["units"]["price_changes"]), 1)
            self.assertEqual(diff["units"]["price_changes"][0]["id"], 10)
            self.assertEqual(diff["units"]["price_changes"][0]["old"], 3)
            self.assertEqual(diff["units"]["price_changes"][0]["new"], 2)
            self.assertEqual(diff["div_packs"]["changed_divs"], 1)
            self.assertEqual(diff["archive"]["status"], "archived")
            self.assertTrue(diff["checks_ok"])
            self.assertEqual(diff["deploy_plan"]["web_sync_needed"],
                             deploy["web_sync_needed"])
            for key in ("added", "removed", "renamed", "price_changes"):
                self.assertIn(key, diff["units"])
            for key in ("changed_divs", "entries_added", "entries_removed", "fields",
                        "cost_rows", "max_changed", "top"):
                self.assertIn(key, diff["div_packs"])

    def test_publish_write_false_creates_nothing(self):
        with tempfile.TemporaryDirectory() as td:
            td = Path(td)
            old_root = td / "old"
            payload = td / "payload"
            _write_snapshot_tree(old_root, self._old_runtime())
            _write_snapshot_tree(payload, _runtime())
            bundle = _bundle_for(payload, _runtime())
            with mock.patch.object(sync, "compatibility_checks",
                                   return_value=[{"key": "k", "ok": True, "text": "ok"}]):
                res = sync.publish_shared_export(bundle, old_root=old_root, write=False)
            self.assertFalse((old_root / "data" / "shared_export").exists())
            self.assertIn("deploy_plan", res)
            self.assertIn("controller_diff", res)


class TestCheckOnlyAndPush(unittest.TestCase):
    def _fixture(self, td):
        old_root = Path(td) / "root"
        payload = Path(td) / "payload"
        runtime = _runtime()
        _write_snapshot_tree(old_root, self._old_runtime(), revision=217300,
                             data_version="r217300-old")
        _write_snapshot_tree(payload, runtime, revision=217301,
                             data_version="r217301-new")
        return old_root, payload, runtime

    def _old_runtime(self):
        old = json.loads(json.dumps(_runtime()))
        old["unit_names"].pop("3000")
        old["unit_desc"].pop("3000")
        old["unit_prices"].pop("3000")
        old["units_detail"] = [u for u in old["units_detail"] if int(u["id"]) != 3000]
        return old

    def test_check_only_does_not_write_any_file_and_prints_plan(self):
        with tempfile.TemporaryDirectory() as td:
            root, payload, runtime = self._fixture(td)
            bundle = _bundle_for(payload, runtime, data_version="r217301-new")
            before = {p.relative_to(root).as_posix(): p.read_bytes()
                      for p in root.rglob("*") if p.is_file()}
            checks = [{"key": "k", "ok": True, "text": "全部通过"}]
            out = []
            with mock.patch.object(sync, "ROOT", root), \
                    mock.patch.object(sync, "extract_full_to_staging", return_value=bundle), \
                    mock.patch.object(sync, "print_diff_summary"), \
                    mock.patch.object(sync, "compatibility_checks", return_value=checks), \
                    mock.patch("sys.stdout") as fake_stdout:
                fake_stdout.write = lambda s: out.append(s)
                rc = sync.main(["--game", str(Path(td) / "game"), "--check-only"])
            self.assertEqual(rc, 0)
            after = {p.relative_to(root).as_posix(): p.read_bytes()
                     for p in root.rglob("*") if p.is_file()}
            self.assertEqual(before, after)
            self.assertFalse((root / "data" / "game_archives").exists())
            self.assertFalse((root / "data" / "shared_export").exists())
            self.assertFalse((root / "data" / ".sync_backups").exists())
            text = "".join(out)
            self.assertIn("阶段 3", text)
            self.assertIn("阶段 4", text)
            self.assertIn("--check-only", text)

    def test_check_only_and_push_are_mutually_exclusive(self):
        with mock.patch.object(sync, "extract_full_to_staging",
                               side_effect=AssertionError("should not extract")):
            rc = sync.main(["--check-only", "--push", "https://example.invalid",
                            "--password", "p"])
        self.assertNotEqual(rc, 0)
        rc2 = sync.main(["--push-only", "--password", "p"])
        self.assertNotEqual(rc2, 0)

    def test_push_pushes_before_local_apply_and_failure_keeps_local_unchanged(self):
        with tempfile.TemporaryDirectory() as td:
            root, payload, runtime = self._fixture(td)
            bundle = _bundle_for(payload, runtime, data_version="r217301-new")
            calls = []
            publish_result = {
                "export_dir": root / "data" / "shared_export",
                "diff_report": root / "data" / "shared_export" / "diff_report.md",
                "deploy_plan": {"summary_lines": ["阶段 3 判定", "阶段 4 判定"]},
                "controller_diff": {},
            }

            def fake_publish(*args, **kwargs):
                calls.append("publish")
                return publish_result

            def fake_push(*args, **kwargs):
                calls.append("push")

            def fake_apply(directory):
                calls.append(("apply", Path(directory)))

            with mock.patch.object(sync, "ROOT", root), \
                    mock.patch.object(sync, "extract_full_to_staging", return_value=bundle), \
                    mock.patch.object(sync, "print_diff_summary"), \
                    mock.patch.object(sync, "publish_shared_export", side_effect=fake_publish), \
                    mock.patch.object(sync, "push_to_server", side_effect=fake_push), \
                    mock.patch.object(sync, "apply_local", side_effect=fake_apply):
                rc = sync.main(["--game", "g", "--push", "https://x.invalid",
                                "--user", "u", "--password", "p", "--no-archive"])
                self.assertEqual(rc, 0)
                self.assertEqual(calls, ["publish", "push", ("apply", payload)])
                calls.clear()
                rc = sync.main(["--game", "g", "--push", "https://x.invalid",
                                "--user", "u", "--password", "p", "--no-archive",
                                "--push-only"])
                self.assertEqual(rc, 0)
                self.assertEqual(calls, ["publish", "push"])
                self.assertFalse((root / "data" / "shared_export").exists())
                self.assertFalse((root / "data" / "game_archives").exists())
                calls.clear()
                with mock.patch.object(sync, "push_to_server",
                                       side_effect=RuntimeError("login failed")):
                    with self.assertRaises(RuntimeError):
                        sync.main(["--game", "g", "--push", "https://x.invalid",
                                   "--user", "u", "--password", "p", "--no-archive"])
                self.assertEqual(calls, ["publish"])

    def test_push_to_server_skips_transaction_when_same_version_and_no_diff(self):
        with tempfile.TemporaryDirectory() as td:
            payload = Path(td) / "payload"
            data_file = payload / "meta" / "unit_names.json"
            data_file.parent.mkdir(parents=True)
            data_file.write_text('{"1":"A"}', encoding="utf-8")
            digest = sync._sha256_file(data_file)
            requests = []

            class FakeClient:
                def __init__(self, base_url):
                    self.base_url = base_url

                def request(self, method, path, body=None):
                    requests.append((method, path, body))
                    if path == "/api/auth/login":
                        return {"ok": True}
                    if method == "GET" and path == "/api/admin/data-manifest":
                        return {
                            "data_version": "r217301-same",
                            "manifest": {"files": {"meta/unit_names.json": digest}},
                        }
                    raise AssertionError("unexpected request: %s %s" % (method, path))

            bundle = {
                "payload_dir": payload,
                "files": {"meta/unit_names.json": digest},
                "data_version": "r217301-same",
                "manifest": {"revision": 217301},
            }
            with mock.patch.object(sync, "_SyncClient", FakeClient):
                sync.push_to_server("https://x.invalid", "u", "p", bundle, full=False)
            self.assertEqual([(m, p) for m, p, _ in requests], [
                ("POST", "/api/auth/login"),
                ("GET", "/api/admin/data-manifest"),
            ])
            self.assertFalse(any(b and b.get("action") in ("begin", "commit")
                                 for _, _, b in requests))


if __name__ == "__main__":
    unittest.main()
