import json
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path


class GenerateDataChangelogTests(unittest.TestCase):
    def test_tracks_console_tactical_and_dedup(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            tmp_path = Path(td)
            old_dir = tmp_path / "old"
            new_dir = tmp_path / "new"
            (old_dir / "meta").mkdir(parents=True)
            (new_dir / "meta").mkdir(parents=True)
            (new_dir / "tactical").mkdir(parents=True)
            (new_dir / "images" / "units").mkdir(parents=True)

            (old_dir / "manifest.json").write_text(
                json.dumps({"revision": 217300, "data_version": "r217300-aaaa1111"}),
                encoding="utf-8",
            )
            (new_dir / "manifest.json").write_text(
                json.dumps({"revision": 217301, "data_version": "r217301-bbbb2222"}),
                encoding="utf-8",
            )

            (old_dir / "meta" / "unit_names.json").write_text(
                json.dumps({"1": "T-80BV", "2": "OldUnit"}), encoding="utf-8"
            )
            (new_dir / "meta" / "unit_names.json").write_text(
                json.dumps({"1": "T-80BV", "3": "NewTank"}), encoding="utf-8"
            )
            (old_dir / "meta" / "unit_prices.json").write_text(
                json.dumps({"1": 215, "2": 50}), encoding="utf-8"
            )
            (new_dir / "meta" / "unit_prices.json").write_text(
                json.dumps({"1": 225, "3": 180}), encoding="utf-8"
            )
            (old_dir / "meta" / "divisions_meta.json").write_text(
                json.dumps({"10": {"name": "3rd Armored"}}), encoding="utf-8"
            )
            (new_dir / "meta" / "divisions_meta.json").write_text(
                json.dumps({"10": {"name": "3rd Armored"}, "11": {"name": "New Div"}}),
                encoding="utf-8",
            )
            (new_dir / "images" / "units" / "3.webp").write_bytes(b"RIFFxxxxWEBPVP8 ")
            (new_dir / "tactical" / "manifest.json").write_text(
                json.dumps(
                    {"revision": 217301, "counts": {"artillery_rows": 321, "aircraft_rows": 228}}
                ),
                encoding="utf-8",
            )

            out_md = tmp_path / "notes.md"
            out_json = tmp_path / "latest.json"
            changelog = tmp_path / "CHANGELOG.md"
            script = Path(__file__).resolve().parents[1] / "tools" / "generate_data_changelog.py"

            for _ in range(2):
                res = subprocess.run(
                    [
                        sys.executable,
                        str(script),
                        "--old-dir",
                        str(old_dir),
                        "--new-dir",
                        str(new_dir),
                        "--out-md",
                        str(out_md),
                        "--out-json",
                        str(out_json),
                        "--update-changelog",
                        str(changelog),
                    ],
                    check=True,
                    capture_output=True,
                    text=True,
                    encoding="utf-8",
                )
                summary = json.loads(res.stdout.strip())
                self.assertTrue(summary["has_changes"])
                self.assertEqual(summary["release_tag"], "data-r217301")

            md_text = out_md.read_text(encoding="utf-8")
            self.assertIn("T-80BV (#1): 215 → 225 (+10)", md_text)
            self.assertIn("NewTank (#3)", md_text)
            self.assertIn("OldUnit (#2)", md_text)
            self.assertIn("首次同步至 `warno-data`", md_text)

            cl_text = changelog.read_text(encoding="utf-8")
            self.assertEqual(cl_text.count("## `r217301` (`r217301-bbbb2222`)"), 1)

            latest = json.loads(out_json.read_text(encoding="utf-8"))
            self.assertEqual(latest["console"]["units_price_changes"], 1)
            self.assertTrue(latest["tactical"]["first_publish"])


if __name__ == "__main__":
    unittest.main()
