# -*- coding: utf-8 -*-
"""tools/export_tactical_data.py 的离线重抽、上一版对比、归档与总览单测。"""

import contextlib
import hashlib
import io
import json
import shutil
import tempfile
import unittest
from pathlib import Path
from unittest import mock

from tools import export_tactical_data as tac


REPO = Path(__file__).resolve().parents[1]
ARCHIVE_DIR = REPO / "data" / "game_archives" / "r217301"
ZIP_PATH = ARCHIVE_DIR / "base.zip"

STABLE_FILES = (
    "artillery.json",
    "aircraft_bombs.json",
    "fire_specs.json",
    "napalm_weapons.json",
    "damage_resistance.json",
    "terrains_and_constants.json",
    "diff_summary.json",
)


def _read_json(path):
    return json.loads(Path(path).read_text(encoding="utf-8"))


def _write_json(path, obj):
    path = Path(path)
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(json.dumps(obj, ensure_ascii=False, indent=1), encoding="utf-8")


@unittest.skipUnless(ZIP_PATH.is_file(), "需要仓库内归档 data/game_archives/r217301/base.zip")
class TacticalTestBase(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls._fixture_tmp = tempfile.TemporaryDirectory(prefix="tac-fixture-")
        base = Path(cls._fixture_tmp.name)
        out = base / "tactical"
        shared = base / "shared"
        reports = base / "reports"
        with mock.patch.object(tac, "OUT_DIR", out), \
                mock.patch.object(tac, "SHARED", shared), \
                mock.patch.object(tac, "REPORT_DIR", reports):
            rc = tac.main(["--zip", str(ZIP_PATH), "--out", str(out),
                           "--revision", "217301", "--no-report"])
        if rc != 0:
            raise RuntimeError("fixture export failed with %s" % rc)
        cls.fixture_dir = out

    @classmethod
    def tearDownClass(cls):
        cls._fixture_tmp.cleanup()

    def setUp(self):
        self._tmp = tempfile.TemporaryDirectory(prefix="tac-test-")
        self.td = Path(self._tmp.name)

    def tearDown(self):
        self._tmp.cleanup()

    def copy_fixture(self, dest):
        shutil.copytree(self.fixture_dir, dest)
        return Path(dest)

    def run_export(self, out_dir, args, *, shared=None, reports=None,
                   default_out=None, capture=False):
        out_dir = Path(out_dir)
        shared = Path(shared) if shared is not None else self.td / "shared"
        reports = Path(reports) if reports is not None else self.td / "reports"
        default_out = Path(default_out) if default_out is not None else out_dir
        with mock.patch.object(tac, "OUT_DIR", default_out), \
                mock.patch.object(tac, "SHARED", shared), \
                mock.patch.object(tac, "REPORT_DIR", reports):
            if capture:
                buf = io.StringIO()
                with contextlib.redirect_stdout(buf):
                    rc = tac.main(args)
                return rc, buf.getvalue()
            return tac.main(args)


class TestTacticalExportStableOutput(TacticalTestBase):
    def test_stable_files_manifest_hashes_and_legacy_first_run(self):
        out = self.td / "tactical"
        rc, stdout = self.run_export(
            out, ["--zip", str(ZIP_PATH), "--out", str(out),
                  "--revision", "217301", "--no-report"], capture=True)
        self.assertEqual(rc, 0)
        for name in STABLE_FILES + ("manifest.json",):
            self.assertTrue((out / name).is_file(), name)
        self.assertTrue((out / "artillery_r217301.json").is_file())
        self.assertTrue((out / "aircraft_bombs_r217301.json").is_file())
        manifest = _read_json(out / "manifest.json")
        self.assertEqual(manifest["revision"], 217301)
        self.assertIsNone(manifest["prev_revision"])
        self.assertEqual(manifest["baseline_mode"], "legacy")
        self.assertEqual(set(manifest["files"]), set(STABLE_FILES))
        for name in STABLE_FILES:
            raw = (out / name).read_bytes()
            info = manifest["files"][name]
            self.assertEqual(info["sha256"], hashlib.sha256(raw).hexdigest())
            self.assertEqual(info["size_bytes"], len(raw))
        summary = _read_json(out / "diff_summary.json")
        self.assertEqual(summary["revision"], 217301)
        self.assertIsNone(summary["prev_revision"])
        self.assertEqual(summary["baseline_mode"], "legacy")
        for key in ("prev_revision", "revision", "baseline_mode", "generated_at",
                    "has_changes", "artillery", "aircraft", "fires", "burn_weapons",
                    "damage", "terrains_constants", "maps"):
            self.assertIn(key, summary)
        # out_dir == OUT_DIR 时自动生成总览
        total = out.parent / "UPDATE_SUMMARY.md"
        self.assertTrue(total.is_file())
        self.assertIn("WARNO 数据更新总览", total.read_text(encoding="utf-8"))
        self.assertIn("[总览]", stdout)

    def test_summarize_and_cleanup_helpers(self):
        big = {
            "added": [{"unit": "U%d" % i, "ammo": "A"} for i in range(205)],
            "removed": [],
            "changed": [],
            "per_field": {},
        }
        summary = tac.summarize_diff_index(big)
        self.assertEqual(summary["added_count"], 205)
        self.assertEqual(len(summary["added"]), 200)
        self.assertTrue(summary["truncated"])

        out = self.td / "out"
        out.mkdir()
        for name in ("artillery_r1.json", "aircraft_bombs_r1.json",
                     "artillery_r2.json", "aircraft_bombs_r2.json",
                     "artillery_other.json", "keep.txt"):
            (out / name).write_text("{}", encoding="utf-8")
        removed = tac.cleanup_old_versioned(out, 2)
        self.assertEqual(sorted(removed), ["aircraft_bombs_r1.json", "artillery_r1.json"])
        self.assertTrue((out / "artillery_r2.json").is_file())
        self.assertTrue((out / "artillery_other.json").is_file())
        self.assertTrue((out / "keep.txt").is_file())

    def test_load_previous_snapshot_prefers_fixed_files_and_archives_idempotently(self):
        out = self.td / "out"
        out.mkdir()
        _write_json(out / "manifest.json", {"revision": 217300})
        _write_json(out / "artillery_r217300.json",
                    {"rows": [{"unit": "Versioned", "ammo": "A", "aim_s": 1}]})
        _write_json(out / "aircraft_bombs_r217300.json",
                    {"rows": [{"unit": "VersionedAir", "ammo": "B", "dmg": 1}]})
        snap = tac.load_previous_snapshot(out)
        self.assertEqual(snap["revision"], 217300)
        self.assertEqual(snap["artillery"][0]["unit"], "Versioned")
        self.assertEqual(snap["aircraft"][0]["unit"], "VersionedAir")
        # 固定文件名优先于 _r<prev>.json
        _write_json(out / "artillery.json",
                    {"rows": [{"unit": "Fixed", "ammo": "A", "aim_s": 1}]})
        _write_json(out / "aircraft_bombs.json",
                    {"rows": [{"unit": "FixedAir", "ammo": "B", "dmg": 1}]})
        snap2 = tac.load_previous_snapshot(out)
        self.assertEqual(snap2["artillery"][0]["unit"], "Fixed")
        self.assertEqual(snap2["aircraft"][0]["unit"], "FixedAir")
        self.assertIsNone(tac.load_previous_snapshot(self.td / "already-exists"))

        # 已有 history/r<prev>/manifest.json 时跳过，不覆盖
        hist = out / "history" / "r217300"
        hist.mkdir(parents=True)
        _write_json(hist / "manifest.json", {"sentinel": True})
        (hist / "sentinel.txt").write_text("keep", encoding="utf-8")
        info = tac.archive_previous_snapshot(out, 217300)
        self.assertEqual(info["status"], "skipped_existing")
        self.assertEqual(_read_json(hist / "manifest.json"), {"sentinel": True})
        self.assertEqual((hist / "sentinel.txt").read_text(encoding="utf-8"), "keep")
        self.assertFalse((hist / "artillery.json").exists())

    def test_check_only_writes_nothing_and_prints_summary(self):
        out = self.td / "fresh-tactical"
        shared = self.td / "shared"
        reports = self.td / "reports"
        rc, stdout = self.run_export(
            out, ["--zip", str(ZIP_PATH), "--out", str(out),
                  "--revision", "217301", "--check-only"],
            shared=shared, reports=reports, capture=True)
        self.assertEqual(rc, 0)
        self.assertFalse(out.exists())
        self.assertFalse(shared.exists())
        self.assertFalse(reports.exists())
        self.assertFalse((self.td / "UPDATE_SUMMARY.md").exists())
        self.assertIn("check-only", stdout)
        self.assertIn("是否有变动", stdout)

    def test_check_only_with_existing_snapshot_does_not_mutate_or_archive(self):
        out = self.copy_fixture(self.td / "tactical")
        manifest = _read_json(out / "manifest.json")
        manifest["revision"] = 217300
        _write_json(out / "manifest.json", manifest)
        art = _read_json(out / "artillery.json")
        art["rows"][0]["aim_s"] = float(art["rows"][0]["aim_s"]) + 99.0
        _write_json(out / "artillery.json", art)
        before = {p.relative_to(out).as_posix(): p.read_bytes()
                  for p in out.rglob("*") if p.is_file()}
        shared = self.td / "shared"
        reports = self.td / "reports"
        rc, stdout = self.run_export(
            out, ["--zip", str(ZIP_PATH), "--out", str(out),
                  "--revision", "217301", "--check-only"],
            shared=shared, reports=reports, capture=True)
        self.assertEqual(rc, 0)
        after = {p.relative_to(out).as_posix(): p.read_bytes()
                 for p in out.rglob("*") if p.is_file()}
        self.assertEqual(before, after)
        self.assertFalse((out / "history").exists())
        self.assertFalse(shared.exists())
        self.assertFalse(reports.exists())
        self.assertFalse((self.td / "UPDATE_SUMMARY.md").exists())
        self.assertIn("基线：r217300", stdout)
        self.assertIn("字段变动 1", stdout)


class TestPreviousModeAndHistory(TacticalTestBase):
    def _mutate_as_previous(self, out):
        """把 fixture r217301 伪装成 r217300 上一版，并制造全部类别的已知差异。"""
        manifest = _read_json(out / "manifest.json")
        manifest["revision"] = 217300
        _write_json(out / "manifest.json", manifest)

        art = _read_json(out / "artillery.json")
        art_row = art["rows"][0]
        art_row["aim_s"] = float(art_row["aim_s"]) + 123.0
        fake = dict(art_row)
        fake["unit"] = "FAKE_UNIT_OLD"
        fake["ammo"] = "FAKE_AMMO_OLD"
        removed_key = [fake["unit"], fake["ammo"]]
        art["rows"].append(fake)  # 新版本移除
        art["rows"].pop(1)        # 新版本新增（保留第一条修改行）
        _write_json(out / "artillery.json", art)
        (out / "artillery_r217301.json").rename(out / "artillery_r217300.json")

        air = _read_json(out / "aircraft_bombs.json")
        air_row = air["rows"][0]
        air_row["dmg"] = float(air_row["dmg"]) + 0.5
        _write_json(out / "aircraft_bombs.json", air)
        (out / "aircraft_bombs_r217301.json").rename(out / "aircraft_bombs_r217300.json")

        fires = _read_json(out / "fire_specs.json")
        fire_name = next(iter(fires["descriptors"]))
        fires["descriptors"][fire_name]["radius_m"] = 999.0
        _write_json(out / "fire_specs.json", fires)

        nap = _read_json(out / "napalm_weapons.json")
        nap_row = nap["entries"][0]
        nap_row["dmg"] = 99.0
        _write_json(out / "napalm_weapons.json", nap)

        damage = _read_json(out / "damage_resistance.json")
        drow = damage["rows"][0]
        dcol = damage["columns"][0]
        damage["matrix"][drow][dcol] = 7.0
        _write_json(out / "damage_resistance.json", damage)

        tc = _read_json(out / "terrains_and_constants.json")
        terrain_name = next(iter(tc["terrains"]))
        tc["terrains"][terrain_name]["concealment_bonus"] = 42.0
        const_name = next(iter(tc["constants"]))
        tc["constants"][const_name] = 123456
        _write_json(out / "terrains_and_constants.json", tc)
        return {
            "artillery": (art_row["unit"], art_row["ammo"], "aim_s"),
            "removed_key": removed_key,
            "aircraft": (air_row["unit"], air_row["ammo"], "dmg"),
            "fire": fire_name,
            "burn": (nap_row["unit"], nap_row["ammo"]),
            "damage": (drow, dcol),
            "terrain": terrain_name,
            "constant": const_name,
        }

    def test_previous_mode_cross_version_diff_archive_reports_and_cleanup(self):
        out = self.copy_fixture(self.td / "tactical")
        marks = self._mutate_as_previous(out)
        # 额外旧版本文件应被清理；无关文件不动
        (out / "artillery_r217299.json").write_text("{}", encoding="utf-8")
        (out / "aircraft_bombs_r217299.json").write_text("{}", encoding="utf-8")
        shared = out.parent / "shared"
        reports = self.td / "reports"
        rc, stdout = self.run_export(
            out, ["--zip", str(ZIP_PATH), "--out", str(out), "--revision", "217301"],
            shared=shared, reports=reports, capture=True)
        self.assertEqual(rc, 0)

        manifest = _read_json(out / "manifest.json")
        self.assertEqual(manifest["revision"], 217301)
        self.assertEqual(manifest["prev_revision"], 217300)
        self.assertEqual(manifest["baseline_mode"], "previous")
        self.assertIn("history_archive", manifest)
        self.assertEqual(set(manifest["files"]), set(STABLE_FILES))
        self.assertEqual(manifest["history_archive"]["status"], "archived")

        hist = out / "history" / "r217300"
        self.assertTrue((hist / "manifest.json").is_file())
        self.assertEqual(_read_json(hist / "manifest.json")["revision"], 217300)
        self.assertTrue((hist / "artillery_r217300.json").is_file())
        self.assertTrue((hist / "artillery_r217299.json").is_file())
        self.assertTrue((hist / "aircraft_bombs_r217300.json").is_file())
        # 顶层仅保留当前版本 _r<rev>.json，旧版本被清理
        self.assertTrue((out / "artillery_r217301.json").is_file())
        self.assertTrue((out / "aircraft_bombs_r217301.json").is_file())
        for old_name in ("artillery_r217300.json", "artillery_r217299.json",
                         "aircraft_bombs_r217300.json", "aircraft_bombs_r217299.json"):
            self.assertFalse((out / old_name).exists(), old_name)

        summary = _read_json(out / "diff_summary.json")
        self.assertEqual(summary["baseline_mode"], "previous")
        self.assertEqual(summary["prev_revision"], 217300)
        self.assertEqual(summary["revision"], 217301)
        self.assertTrue(summary["has_changes"])
        art = summary["artillery"]
        self.assertEqual(art["added_count"], 1)
        self.assertEqual(art["removed_count"], 1)
        self.assertGreaterEqual(art["changed_count"], 1)
        self.assertFalse(art["truncated"])
        changed = art["changed"]
        unit_name, ammo, field_name = marks["artillery"]
        self.assertTrue(any(c["key"] == [unit_name, ammo] and c["field"] == field_name
                            for c in changed))
        self.assertTrue(any(x.get("unit") == marks["removed_key"][0]
                            and x.get("ammo") == marks["removed_key"][1]
                            for x in art["removed"]))
        self.assertTrue(any(c["field"] == "dmg" and c["old"] != c["new"]
                            for c in summary["aircraft"]["changed"]))
        self.assertTrue(any(c["key"] == [marks["fire"]] and c["field"] == "radius_m"
                            and c["old"] == 999.0
                            for c in summary["fires"]["changed"]))
        self.assertTrue(any(c["key"] == list(marks["burn"]) and c["field"] == "dmg"
                            for c in summary["burn_weapons"]["changed"]))
        self.assertEqual(summary["damage"]["changed_cells"], 1)
        self.assertEqual(summary["damage"]["changed"][0]["row"], marks["damage"][0])
        self.assertEqual(summary["damage"]["changed"][0]["col"], marks["damage"][1])
        self.assertEqual(summary["terrains_constants"]["changed_count"], 2)

        report_file = reports / "Phase2_战术数值重抽_r217301.md"
        report = report_file.read_text(encoding="utf-8")
        self.assertIn("基线：上一版导出 r217300", report)
        self.assertIn(field_name, report)
        self.assertIn("aim_s", report)
        self.assertIn("dmg", report)
        self.assertIn("radius_m", report)
        self.assertEqual((shared / "tactical_diff_report.md").read_text(encoding="utf-8"), report)
        self.assertIn("基线：r217300 → r217301", stdout)

        # 同版本重跑：直接与当前版本对比得到 0 变动，不覆盖 history/r217300，也不新建 history/r217301
        hist_snapshot = {p.name: p.read_bytes() for p in hist.iterdir() if p.is_file()}
        rc2, stdout2 = self.run_export(
            out, ["--zip", str(ZIP_PATH), "--out", str(out), "--revision", "217301"],
            shared=shared, reports=reports, capture=True)
        self.assertEqual(rc2, 0)
        manifest2 = _read_json(out / "manifest.json")
        self.assertEqual(manifest2["prev_revision"], 217301)
        self.assertEqual(manifest2["baseline_mode"], "previous")
        summary2 = _read_json(out / "diff_summary.json")
        self.assertFalse(summary2["has_changes"])
        self.assertEqual(summary2["artillery"]["changed_count"], 0)
        self.assertEqual(summary2["aircraft"]["changed_count"], 0)
        self.assertEqual(summary2["fires"]["changed_count"], 0)
        self.assertEqual(summary2["burn_weapons"]["changed_count"], 0)
        self.assertEqual(summary2["damage"]["changed_cells"], 0)
        self.assertEqual(summary2["terrains_constants"]["changed_count"], 0)
        self.assertFalse((out / "history" / "r217301").exists())
        self.assertEqual(hist_snapshot, {p.name: p.read_bytes()
                                         for p in hist.iterdir() if p.is_file()})
        report2 = (reports / "Phase2_战术数值重抽_r217301.md").read_text(encoding="utf-8")
        self.assertIn("0 变动", report2)
        self.assertIn("0 变动", stdout2)

    def test_legacy_mode_forced_from_configured_baseline(self):
        out = self.copy_fixture(self.td / "tactical")
        shared = self.td / "shared"
        reports = self.td / "reports"
        rc = self.run_export(
            out, ["--zip", str(ZIP_PATH), "--out", str(out), "--revision", "217301",
                  "--baseline-mode", "legacy"], shared=shared, reports=reports)
        self.assertEqual(rc, 0)
        manifest = _read_json(out / "manifest.json")
        self.assertEqual(manifest["baseline_mode"], "legacy")
        report = (reports / "Phase2_战术数值重抽_r217301.md").read_text(encoding="utf-8")
        self.assertIn("# Phase 2 战术数值重抽报告", report)
        self.assertIn("## 0. 执行摘要", report)
        self.assertNotIn("基线：上一版导出", report)


class TestZipOptionAndUpdateSummary(TacticalTestBase):
    def test_zip_auto_revision_and_local_maps_priority_and_fallback(self):
        def _maps(*rows):
            lines = [
                "Name                       Map identifier                            Conquest  Destruction",
                "-------------------------  ----------------------------------------  --------  -----------",
            ]
            for name, mid in rows:
                lines.append("%s  %s  X" % (name, mid))
            return "\n".join(lines) + "\n"

        # 1) --revision 自动取 --zip 父目录 r(\d+)；MAPS.txt 优先取 --zip 同目录
        archive_dir = self.td / "带空格 目录" / "r999001"
        archive_dir.mkdir(parents=True)
        zip_copy = archive_dir / "base.zip"
        shutil.copy2(ZIP_PATH, zip_copy)
        (archive_dir / "MAPS.txt").write_text(
            _maps(("CUSTOM ONE", "_9x9_Custom_1vs1_CONQ")), encoding="utf-8")
        game_dir = self.td / "game dir"
        game_dir.mkdir()
        (game_dir / "MAPS.txt").write_text(
            _maps(("GAME MAP", "_8x8_FromGame_1vs1_CONQ")), encoding="utf-8")
        out = self.td / "out1"
        rc = self.run_export(
            out, ["--zip", str(zip_copy), "--game-dir", str(game_dir),
                  "--out", str(out), "--no-report"],
            shared=self.td / "shared1", reports=self.td / "reports1")
        self.assertEqual(rc, 0)
        manifest = _read_json(out / "manifest.json")
        self.assertEqual(manifest["revision"], 999001)
        maps = _read_json(out / "diff_summary.json")["maps"]
        self.assertEqual(maps["new_codes"], 1)
        self.assertIn("_9x9_Custom_1vs1_CONQ", maps["added"])
        self.assertNotIn("_8x8_FromGame_1vs1_CONQ", maps["added"])

        # 2) --zip 同目录无 MAPS.txt 时回退 game_dir / MAPS.txt；目录名非 rN 时用 --revision
        fallback_dir = self.td / "offline"
        fallback_dir.mkdir()
        fallback_zip = fallback_dir / "base.zip"
        shutil.copy2(ZIP_PATH, fallback_zip)
        (fallback_dir / "MAPS.txt").unlink(missing_ok=True)
        out2 = self.td / "out2"
        rc2 = self.run_export(
            out2, ["--zip", str(fallback_zip), "--game-dir", str(game_dir),
                   "--revision", "999002", "--out", str(out2), "--no-report",
                   "--baseline-mode", "legacy"],
            shared=self.td / "shared2", reports=self.td / "reports2")
        self.assertEqual(rc2, 0)
        manifest2 = _read_json(out2 / "manifest.json")
        self.assertEqual(manifest2["revision"], 999002)
        maps2 = _read_json(out2 / "diff_summary.json")["maps"]
        self.assertEqual(maps2["new_codes"], 1)
        self.assertIn("_8x8_FromGame_1vs1_CONQ", maps2["added"])

    def test_write_update_summary_complete_and_degraded(self):
        shared = self.td / "shared"
        tactical = self.td / "tactical"
        shared.mkdir()
        tactical.mkdir()
        _write_json(shared / "controller_diff.json", {
            "old_revision": 217300,
            "new_revision": 217301,
            "old_version": "r217300-old",
            "new_version": "r217301-new",
            "archive": {"status": "archived", "dir": "data/game_archives/r217301",
                        "files": ["base.zip", "MAPS.txt"]},
            "counts": {"units": 3381, "divisions": 120, "playable_divisions": 20, "maps": 80},
            "divisions": {"added": [1], "removed": [], "renamed": []},
            "units": {"added": [], "removed": [], "renamed": [],
                      "price_changes": [{"id": 1}]},
            "div_packs": {"changed_divs": 1, "entries_added": 1, "entries_removed": 0,
                          "fields": {"max_cards": 1}, "cost_rows": 2, "max_changed": 1},
            "maps": {"added": [], "removed": [], "renamed": []},
            "checks_ok": True,
            "checks": [{"key": "k", "ok": True, "text": "ok"}],
        })
        _write_json(shared / "deploy_plan.json", {
            "web_sync_needed": False,
            "web_changed_json": [],
            "skip_images": False,
            "web_images_added": 0,
            "web_images_modified": 0,
            "web_images_removed": 0,
            "agent_sync_needed": False,
            "agent_changed_files": [],
            "summary_lines": [
                "阶段 3（VPS1 warno-web + CDN）：无需同步 —— JSON 与图片均零变动。",
                "阶段 4（VPS1/VPS3 warno-agent）：无需同步 —— "
                "divisions_meta.json / unit_names.json 零变动，无需同步 VPS1/VPS3 warno-agent。",
            ],
        })
        _write_json(tactical / "diff_summary.json", {
            "prev_revision": 217300,
            "revision": 217301,
            "baseline_mode": "previous",
            "has_changes": True,
            "artillery": {"added_count": 1, "removed_count": 2, "changed_count": 3},
            "aircraft": {"added_count": 0, "removed_count": 0, "changed_count": 1},
            "fires": {"added_count": 0, "removed_count": 0, "changed_count": 1},
            "burn_weapons": {"added_count": 0, "removed_count": 0, "changed_count": 1},
            "damage": {"changed_cells": 1},
            "terrains_constants": {"changed_count": 2},
        })
        files = {}
        for name in STABLE_FILES:
            files[name] = {"sha256": ("a" * 64), "size_bytes": 10}
        _write_json(tactical / "manifest.json", {
            "revision": 217301,
            "prev_revision": 217300,
            "baseline_mode": "previous",
            "counts": {"artillery_rows": 321},
            "files": files,
        })
        path = tac.write_update_summary(shared, tactical)
        self.assertEqual(path, shared / "UPDATE_SUMMARY.md")
        text = path.read_text(encoding="utf-8")
        for needle in ("r217300", "r217301", "已归档", "阶段 3", "阶段 4",
                       "无需同步", "3381", "火炮", "航弹", "火焰", "装甲矩阵",
                       "地形与常数"):
            self.assertIn(needle, text)
        for name in STABLE_FILES:
            self.assertIn(name, text)
        self.assertFalse((shared / "UPDATE_SUMMARY.md.tmp").exists())

        # 任意输入缺失时优雅降级
        empty_shared = self.td / "empty_shared"
        empty_tactical = self.td / "empty_tactical"
        path2 = tac.write_update_summary(empty_shared, empty_tactical)
        text2 = path2.read_text(encoding="utf-8")
        self.assertIn("WARNO 数据更新总览", text2)
        self.assertIn("降级跳过", text2)
        self.assertIn("稳定 JSON 文件清单", text2)

    def test_export_auto_writes_update_summary_when_parent_has_controller_diff(self):
        shared = self.td / "shared"
        out = shared / "tactical"
        shared.mkdir()
        _write_json(shared / "controller_diff.json", {
            "old_revision": 217300,
            "new_revision": 217301,
            "old_version": "r217300-old",
            "new_version": "r217301-new",
            "archive": {"status": "skipped_existing", "dir": "X", "files": []},
        })
        _write_json(shared / "deploy_plan.json", {
            "web_sync_needed": True,
            "web_changed_json": ["meta/div_packs.json"],
            "skip_images": True,
            "agent_sync_needed": False,
            "agent_changed_files": [],
            "summary_lines": ["阶段 3 需要同步", "阶段 4 无需同步"],
        })
        reports = self.td / "reports"
        # out != OUT_DIR，仅靠 out_dir.parent/controller_diff.json 触发
        rc, stdout = self.run_export(
            out, ["--zip", str(ZIP_PATH), "--out", str(out),
                  "--revision", "217301", "--no-report"],
            shared=shared, reports=reports,
            default_out=self.td / "somewhere-else", capture=True)
        self.assertEqual(rc, 0)
        summary = shared / "UPDATE_SUMMARY.md"
        self.assertTrue(summary.is_file())
        text = summary.read_text(encoding="utf-8")
        self.assertIn("r217300", text)
        self.assertIn("r217301", text)
        self.assertIn("阶段 3", text)
        self.assertIn("阶段 4", text)
        self.assertIn("WARNO 战术工具箱数据变动摘要", text)
        self.assertIn("[总览]", stdout)


if __name__ == "__main__":
    unittest.main()
