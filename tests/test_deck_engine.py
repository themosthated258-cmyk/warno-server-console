# -*- coding: utf-8 -*-
"""WARNO 卡组规则引擎单元测试（基于项目真实 meta/ 元数据）。"""

import os
import sys
import unittest

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
if ROOT not in sys.path:
    sys.path.insert(0, ROOT)

import guardcore
from web.deck_engine import DeckEngine


# BUG-041 回归样本：游戏原生 Fh 头真实卡组码（version=3, modded=0）
REAL_FH_DECK = (
    "FhJ0xpRNYlwABiXAAB5yAAHnIABgNwKaAy9aoDL1pgSPRh5jApIDAAAgMAAKB4AAoHgABekgAF6oAAXqoACjVPWmA7AuHqAAAgVvRF6+AAYQgABkkAACB8AAIHwABgRwKWBE86YDz0sehPTWEUAAYDjzqedgAF22AAYRIABeigAGBE86I/L0QIA="
)


class TestDeckEngine(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.engine = DeckEngine()

    def test_lists_playable_divisions_and_catalog(self):
        divs = self.engine.list_playable_divisions()
        self.assertGreater(len(divs), 20)
        cat408 = self.engine.get_division_catalog(408)
        self.assertIsNotNone(cat408)
        self.assertTrue(cat408["playable"])
        self.assertEqual(cat408["max_ap"], 50)
        self.assertEqual(len(cat408["categories"]), 8)
        self.assertGreater(len(cat408["units"]), 30)

    def test_validate_encode_and_decode_roundtrip(self):
        cat = self.engine.get_division_catalog(408)
        # 挑 3 个不同单位，各自选一个合法老练度（vet_counts[xp] > 0）
        chosen = []
        for u in cat["units"]:
            for xp, q in enumerate(u["vet_counts"]):
                if q > 0:
                    chosen.append({"uid": u["uid"], "tid": 0, "xp": xp})
                    break
            if len(chosen) >= 3:
                break
        res = self.engine.validate_and_encode(408, chosen)
        self.assertTrue(res["ok"], res.get("errors"))
        self.assertGreater(res["ap_used"], 0)
        self.assertLessEqual(res["ap_used"], 50)

        decoded = self.engine.decode_deck(res["deck_code"])
        self.assertTrue(decoded["ok"])
        self.assertEqual(decoded["division"], 408)
        self.assertEqual(len(decoded["cards"]), 3)
        self.assertEqual(decoded["ap_used"], res["ap_used"])
        for c in decoded["cards"]:
            self.assertGreater(c["qty"], 0)

    def test_real_deck_reencode_keeps_native_fh_header(self):
        """BUG-041：重新编码真实卡组后仍必须保留原生 Fh 头，且内容可无损解析。"""
        original = guardcore.parse_deck(REAL_FH_DECK)
        res = self.engine.validate_and_encode(original["division"], original["cards"])
        self.assertTrue(res["ok"], res.get("errors"))

        recoded = res["deck_code"]
        self.assertTrue(recoded.startswith("Fh"), recoded[:16])

        parsed = guardcore.parse_deck(recoded)
        self.assertEqual(parsed["headerRaw"], original["headerRaw"])
        self.assertEqual(parsed["division"], original["division"])
        self.assertEqual(parsed["cards"], original["cards"])

    def test_rejects_invalid_vet_and_foreign_unit_and_slot_overflow(self):
        cat = self.engine.get_division_catalog(408)
        # 找一个不支持 3 级精英（vet_counts[3] == 0）的单位
        no_elite = next((u for u in cat["units"] if u["vet_counts"][3] == 0), None)
        self.assertIsNotNone(no_elite)
        r1 = self.engine.validate_and_encode(408, [{"uid": no_elite["uid"], "tid": 0, "xp": 3}])
        self.assertFalse(r1["ok"])
        self.assertTrue(any("老练度" in e for e in r1["errors"]))

        # 找一个不属于 408 师的单位
        div408_uids = {u["uid"] for u in cat["units"]}
        foreign_uid = next(uid for uid in self.engine.unit_desc if uid not in div408_uids)
        r2 = self.engine.validate_and_encode(408, [{"uid": foreign_uid, "tid": 0, "xp": 0}])
        self.assertFalse(r2["ok"])
        self.assertTrue(any("不属于该师" in e for e in r2["errors"]))

        # 格子溢出：Helis 类别在 408 师只有 2 格，塞 3 张必须报错
        heli = next((u for u in cat["units"] if u["cat"] == "Helis" and u["vet_counts"][0] > 0), None)
        if heli:
            r3 = self.engine.validate_and_encode(408, [
                {"uid": heli["uid"], "tid": 0, "xp": 0},
                {"uid": heli["uid"], "tid": 0, "xp": 0},
                {"uid": heli["uid"], "tid": 0, "xp": 0},
            ])
            self.assertFalse(r3["ok"])
            self.assertTrue(any("格子上限" in e for e in r3["errors"]))


if __name__ == "__main__":
    unittest.main()
