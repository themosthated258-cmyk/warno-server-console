# -*- coding: utf-8 -*-
"""生成临时版控制器需要的三张精简元表（只读解析器源数据，绝不改原件）。

产出（写到本脚本旁边的 meta/）：
  div_packs.json   {师id: {packs:{descriptor:{n,mult}}, costs:{类别:[激活费...]},
                           max, name, zh, country}}
                   —— packs/costs/max 来自 divisions.json；name/country 同源；
                      zh 来自同目录 div_zh_final.json（没有中文名就回落英文原名）。
  unit_desc.json   {单位id: descriptorName}  —— 用来把卡组里的 uid 对上师卡包。
  unit_prices.json {单位id: {price, cat}}    —— 动员点单价 + 工厂类别。

用法：
  py -3 gen_meta2.py [VER目录]
  不传参数就用 brief 里指定的默认 VER。
"""

import json
import os
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
DEFAULT_VER = (r"C:\Users\huwei\Desktop\WARNO卡组解析器\WARNO本地卡组解析器"
               r"\_更新\versions\212400_20261119_042024_743038_79fee2e2")


def _load(path):
    with open(path, encoding="utf-8") as f:
        return json.load(f)


def generate(ver):
    src = os.path.join(ver, "_源数据")
    divs = _load(os.path.join(src, "divisions.json"))
    units = _load(os.path.join(src, "units.json"))
    zh_path = os.path.join(src, "div_zh_final.json")
    zh = _load(zh_path) if os.path.isfile(zh_path) else {}

    div_packs = {}
    for d in divs:
        did = str(d["id"])
        packs = {}
        for pk in d.get("packs", []):
            desc = pk.get("unitDescriptor")
            if not desc:
                continue
            packs[desc] = {
                "n": pk.get("numberOfUnitsInPack"),
                "mult": pk.get("numberOfUnitInPackXPMultiplier") or [1, 1, 1, 1],
            }
        costs = {}
        for row in (d.get("costMatrix") or {}).get("matrix", []):
            cat = (row.get("name") or "").replace("EFactory/", "")
            if cat:
                costs[cat] = row.get("activationCosts", [])
        div_packs[did] = {
            "packs": packs,
            "costs": costs,
            "max": d.get("maxActivationPoints", 50),
            "name": d.get("name", ""),
            "zh": zh.get(did) or d.get("name", ""),
            "country": d.get("country", ""),
        }

    unit_desc = {}
    unit_prices = {}
    for u in units:
        uid = str(u["id"])
        unit_desc[uid] = u.get("descriptorName", "")
        unit_prices[uid] = {
            "price": u.get("commandPoints"),
            "cat": (u.get("factoryDescriptor") or "").replace("EFactory/", ""),
        }

    out = os.path.join(HERE, "meta")
    os.makedirs(out, exist_ok=True)
    for name, obj in (("div_packs.json", div_packs),
                      ("unit_desc.json", unit_desc),
                      ("unit_prices.json", unit_prices)):
        with open(os.path.join(out, name), "w", encoding="utf-8", newline="\n") as f:
            json.dump(obj, f, ensure_ascii=False, separators=(",", ":"))
    return len(div_packs), len(unit_desc), len(unit_prices)


if __name__ == "__main__":
    ver = sys.argv[1] if len(sys.argv) > 1 else DEFAULT_VER
    nd, nu, np = generate(ver)
    print("gen_meta2: %d 师卡包表, %d 单位descriptor, %d 单位价格 -> %s"
          % (nd, nu, np, os.path.join(HERE, "meta")))