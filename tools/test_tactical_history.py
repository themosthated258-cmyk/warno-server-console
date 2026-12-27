#!/usr/bin/env python3
"""针对 generate_data_changelog.py 战术历史时间轴与零 cost 剔除的离线单元测试。"""

from __future__ import annotations

import json
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

SCRIPT_PATH = Path(__file__).resolve().parent / "generate_data_changelog.py"


def _write_json(path: Path, data: object) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(json.dumps(data, ensure_ascii=False, indent=2) + "\n", encoding="utf-8", newline="\n")


def _assert_no_cost(tc: unittest.TestCase, obj: object, trail: str = "$") -> None:
    if isinstance(obj, list):
        for i, item in enumerate(obj):
            _assert_no_cost(tc, item, f"{trail}[{i}]")
    elif isinstance(obj, dict):
        for k, v in obj.items():
            tc.assertNotEqual(str(k).lower(), "cost", f"检测到违规 cost 字段: {trail}.{k}")
            _assert_no_cost(tc, v, f"{trail}.{k}")


def _seed_release(root: Path, rev: int, *, bumped: bool = False) -> None:
    _write_json(
        root / "manifest.json",
        {"schema": 1, "revision": rev, "data_version": f"r{rev}-test"},
    )
    _write_json(
        root / "tactical" / "manifest.json",
        {
            "revision": rev,
            "counts": {
                "artillery_rows": 2 if bumped else 1,
                "aircraft_rows": 2 if bumped else 1,
                "arty_mobility_units": 1,
                "targets_count": 1,
                "burn_rows": 1,
                "fire_descriptors": 1,
                "terrain": 12,
            },
        },
    )
    arty_rows = [
        {
            "unit": "BM21_SOV",
            "ammo": "rocket_9m22",
            "name": "BM-21 GRAD",
            "country": "SOV",
            "aim_s": 22.0 if bumped else 25.0,
            "dmg": 2.5,
            "cost": 260 if bumped else 240,
        }
    ]
    if bumped:
        arty_rows.append(
            {
                "unit": "2S19_MstaS_SOV",
                "ammo": "howz_152",
                "name": "2S19 MSTA-S",
                "country": "SOV",
                "aim_s": 21.0,
                "dmg": 3.04,
                "Cost": 230,
            }
        )
    _write_json(root / "tactical" / "artillery.json", {"revision": rev, "rows": arty_rows})

    air_rows = [
        {
            "unit": "F111E_US",
            "ammo": "mk82",
            "name": "F-111E [HE]",
            "country": "US",
            "travel_s": 10.0 if bumped else 11.0,
            "cost": 175,
        }
    ]
    if bumped:
        air_rows.append(
            {
                "unit": "SU25_SOV",
                "ammo": "fab500",
                "name": "SU-25",
                "country": "SOV",
                "travel_s": 9.5,
                "cost": 190,
            }
        )
    _write_json(root / "tactical" / "aircraft_bombs.json", {"revision": rev, "rows": air_rows})

    _write_json(
        root / "tactical" / "arty_mobility.json",
        {
            "BM21_SOV": {
                "road_kmph": 85.0 if bumped else 75.0,
                "pack_s": 15.0,
                "cost": 99,
            }
        },
    )
    _write_json(
        root / "tactical" / "targets.json",
        [
            [
                "BM21_SOV",
                9.0 if bumped else 8.0,
                "b1",
                "Art",
                "BM-21 GRAD",
                "SOV",
                "101",
                "b2",
                "b1",
                "b1",
                0,
                "arty",
                99,
                0,
            ]
        ],
    )
    _write_json(
        root / "tactical" / "damage_resistance.json",
        {
            "revision": rev,
            "matrix": {
                "DamageFamily_howz#1": {
                    "ResistanceFamily_infanterie#1": 1.25 if bumped else 1.0
                }
            },
        },
    )
    _write_json(
        root / "tactical" / "fire_specs.json",
        {
            "revision": rev,
            "descriptors": {
                "Descriptor_Fire_Incendie": {
                    "short": "Incendie",
                    "burn_dps": 0.08 if bumped else 0.04,
                    "radius_m": 27.0,
                    "ammo_users": ["Ammo_A"],
                    "cost": 12,
                }
            },
        },
    )
    _write_json(
        root / "tactical" / "napalm_weapons.json",
        {
            "revision": rev,
            "entries": [
                {
                    "unit": "TOS1_SOV",
                    "ammo": "thermo_220",
                    "name": "TOS-1",
                    "country": "SOV",
                    "dmg": 3.5 if bumped else 3.0,
                    "cost": 260,
                    "burn": {"dps": 0.05 if bumped else 0.04, "cost": 7},
                }
            ],
        },
    )


class TacticalHistoryTests(unittest.TestCase):
    def _run(self, old_dir: Path, new_dir: Path, tmp: Path) -> tuple[dict, Path, Path]:
        out_md = tmp / "notes.md"
        out_json = tmp / "latest.json"
        out_hist = tmp / "history_out"
        out_diff = new_dir / "tactical" / "diff_summary.json"
        proc = subprocess.run(
            [
                sys.executable,
                "-B",
                str(SCRIPT_PATH),
                "--old-dir",
                str(old_dir),
                "--new-dir",
                str(new_dir),
                "--out-md",
                str(out_md),
                "--out-json",
                str(out_json),
                "--out-tactical-history-dir",
                str(out_hist),
                "--out-tactical-diff",
                str(out_diff),
            ],
            check=True,
            capture_output=True,
            text=True,
            encoding="utf-8",
        )
        return json.loads(proc.stdout.strip()), out_hist, out_diff

    def test_init_patch_and_idempotent_rerun(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            base = Path(td)
            old_dir = base / "old_repo"
            new_dir = base / "new_stage"

            # 1) 首次为 r217301 初始化历史时间轴（old_dir 尚无 tactical/history/）
            _seed_release(old_dir, 217301, bumped=False)
            _seed_release(new_dir, 217301, bumped=False)
            res1, hist1, diff1 = self._run(old_dir, new_dir, base / "run1")
            self.assertTrue(res1["has_changes"], "首次缺失 history/index.json 应标记 has_changes=True")
            idx1 = json.loads((hist1 / "index.json").read_text(encoding="utf-8"))
            rev1 = json.loads((hist1 / "r217301.json").read_text(encoding="utf-8"))
            self.assertEqual(idx1["latest"], 217301)
            self.assertEqual(len(idx1["revisions"]), 1)
            self.assertEqual(idx1["revisions"][0]["file"], "r217301.json")
            self.assertIsNone(idx1["revisions"][0]["prev_revision"])
            self.assertEqual(idx1["revisions"][0]["counts"], {"artillery": 1, "aircraft": 1, "arty_mobility": 1, "targets": 1})
            _assert_no_cost(self, idx1)
            _assert_no_cost(self, rev1)
            _assert_no_cost(self, json.loads(diff1.read_text(encoding="utf-8")))

            # 模拟推送到 old_repo
            shutil.copytree(hist1, old_dir / "tactical" / "history", dirs_exist_ok=True)
            shutil.copy2(diff1, old_dir / "tactical" / "diff_summary.json")

            # 1B) 初始基线同版重跑必须幂等（不因 generated_at 刷时间戳造成伪变更）
            res1b, _, _ = self._run(old_dir, new_dir, base / "run1b")
            self.assertFalse(res1b["has_changes"], "初始基线同版重跑应幂等 has_changes=False")

            # 2) 跨版本补丁 r217301 -> r217400（7 大板块均有变化 + 注入 cost/Cost）
            new_dir2 = base / "new_stage2"
            _seed_release(new_dir2, 217400, bumped=True)
            res2, hist2, _ = self._run(old_dir, new_dir2, base / "run2")
            self.assertTrue(res2["has_changes"])
            self.assertTrue((hist2 / "r217301.json").is_file(), "旧版历史档案必须完整保留")
            self.assertTrue((hist2 / "r217400.json").is_file())

            idx2 = json.loads((hist2 / "index.json").read_text(encoding="utf-8"))
            self.assertEqual(idx2["latest"], 217400)
            self.assertEqual([r["revision"] for r in idx2["revisions"]], [217400, 217301])
            self.assertEqual(idx2["revisions"][0]["prev_revision"], 217301)
            self.assertEqual(idx2["revisions"][0]["counts"], {"artillery": 2, "aircraft": 2, "arty_mobility": 1, "targets": 1})

            rev2 = json.loads((hist2 / "r217400.json").read_text(encoding="utf-8"))
            self.assertEqual(rev2["prev_revision"], 217301)
            self.assertTrue(rev2["has_changes"])
            self.assertEqual(rev2["artillery"]["added_count"], 1)
            self.assertEqual(rev2["artillery"]["changed_count"], 1)
            self.assertEqual(rev2["artillery"]["changed"][0]["fields"], [{"field": "aim_s", "old": 25.0, "new": 22.0}])
            self.assertEqual(rev2["aircraft"]["added_count"], 1)
            self.assertEqual(rev2["aircraft"]["changed_count"], 1)
            self.assertEqual(rev2["arty_mobility"]["changed"][0]["fields"], [{"field": "road_kmph", "old": 75.0, "new": 85.0}])
            self.assertEqual(rev2["targets"]["changed"][0]["fields"], [{"field": "hp", "old": 8.0, "new": 9.0}])
            self.assertEqual(rev2["damage"]["changed_cells"], 1)
            self.assertEqual(rev2["fires"]["changed_count"], 1)
            self.assertEqual(rev2["burn_weapons"]["changed_count"], 1)
            _assert_no_cost(self, idx2)
            _assert_no_cost(self, rev2)

            # 3) 模拟 r217400 推送后同版重复执行（无数据变动）：必须 has_changes=False 且保留 r217400 原有跨版明细
            old_dir3 = base / "old_repo3"
            shutil.copytree(new_dir2, old_dir3)
            shutil.copytree(hist2, old_dir3 / "tactical" / "history", dirs_exist_ok=True)
            new_dir3 = base / "new_stage3"
            _seed_release(new_dir3, 217400, bumped=True)
            res3, hist3, _ = self._run(old_dir3, new_dir3, base / "run3")
            self.assertFalse(res3["has_changes"], "同版无变动重跑必须保持幂等 has_changes=False")
            rev3 = json.loads((hist3 / "r217400.json").read_text(encoding="utf-8"))
            self.assertEqual(rev3["prev_revision"], 217301)
            self.assertEqual(rev3["artillery"]["changed_count"], 1)
            _assert_no_cost(self, rev3)


if __name__ == "__main__":
    unittest.main()
