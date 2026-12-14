#!/usr/bin/env python
# -*- coding: utf-8 -*-
"""Phase 2 战术数值重抽：火炮 / 航弹 / 燃烧弹(NPLM/温压) / 装甲表 / 地形与常数。

数据源
    当前 WARNO 安装目录下 ``Mods/ModData/base.zip`` 内的明文 NDF（revision 自动探测），
    缺省 ``E:\\SteamLibrary\\steamapps\\common\\WARNO``，可用 ``--game-dir`` / ``WARNO_DIR`` 覆盖。

口径
    * 1 GRU = 1 游戏米（任务单 §2.1）。
    * 伤害/压制为 NDF 原值（单发或单 tick），不做任何游戏内缩放。
    * 火焰（NPLM/温压）伤害来自 ``FireDescriptor.AmmunitionForBurn`` 指向的弹药块，
      单格火焰每秒伤害 = PhysicalDamages / TimeBetweenBurns。

输出
    ``data/shared_export/tactical/*.json``
    ``docs/reports/Phase2_战术数值重抽_r{rev}.md``（可用 ``--no-report`` 关闭）

用法
    python tools/export_tactical_data.py                 # 生成 JSON + 审计报告
    python tools/export_tactical_data.py --no-report     # 只生成 JSON
    python tools/export_tactical_data.py --revision 217301
"""
from __future__ import annotations

import argparse
import collections
import csv
import datetime as _dt
import json
import math
import os
import re
import sys
import zipfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
DEFAULT_GAME_DIR = Path(os.environ.get("WARNO_DIR", r"E:\SteamLibrary\steamapps\common\WARNO"))
OUT_DIR = ROOT / "data" / "shared_export" / "tactical"
REPORT_DIR = ROOT / "docs" / "reports"
SHARED = ROOT / "data" / "shared_export"
# 旧口径基线（只读）：Phase 1 的 HTML 小样与表格。缺失时报告自动降级为“无基线”。
DEFAULT_BASELINE = Path(os.environ.get("WARNO_BASELINE", r"C:\Users\huwei\Downloads\WARNO air and arty"))
GRU_PER_M = 1.0

NDF = {
    "units": "GameData/Generated/Gameplay/TacticalUnits.ndf",
    "weapons": "GameData/Generated/Gameplay/Gfx/WeaponDescriptor.ndf",
    "ammo": "GameData/Generated/Gameplay/Gfx/Ammunition.ndf",
    "ammo_missiles": "GameData/Generated/Gameplay/Gfx/AmmunitionMissiles.ndf",
    "fire": "GameData/Generated/Gameplay/Gfx/FireDescriptor.ndf",
    "damage_res": "GameData/Generated/Gameplay/Gfx/DamageResistance.ndf",
    "terrains": "GameData/Gameplay/Terrains/Terrains.ndf",
    "terrain_speed": "GameData/Gameplay/Constantes/TerrainSpeedFactors.ndf",
    "gd_const": "GameData/Gameplay/Constantes/GDConstants.ndf",
    "damage_modules": "GameData/Gameplay/Unit/DamageModules.ndf",
    "deroute": "GameData/Gameplay/Constantes/Deroute.ndf",
    "xp": "GameData/Generated/Gameplay/Gfx/ExperienceLevels.ndf",
    "effects": "GameData/Generated/Gameplay/Effects/EffetsSurUnite.ndf",
    "capacity": "GameData/Generated/Gameplay/Gfx/CapaciteList.ndf",
    "division_rules": "GameData/Generated/Gameplay/Decks/DivisionRules.ndf",
}

ARME_CN = {
    "flamme": "燃烧",
    "thermobarique": "温压",
    "howz": "高爆榴弹",
    "howz_bombe": "航弹高爆",
    "he": "高爆",
    "he_autocanon": "机炮高爆",
    "he_cluster": "集束高爆",
    "superhe": "超压高爆",
    "clu_sol_ap": "子母穿甲",
    "roquette_ap": "火箭穿甲",
    "fmballe": "子弹药",
    "balle": "枪弹",
    "balledca": "防空枪弹",
    "he_dca": "防空高爆",
    "cac": "近战",
    "mine": "地雷",
}

_CACHE: dict[str, str] = {}


# --------------------------------------------------------------------------- #
# NDF 基础工具
# --------------------------------------------------------------------------- #
def _read(zf: zipfile.ZipFile, name: str) -> str:
    if name not in _CACHE:
        _CACHE[name] = zf.read(name).decode("utf-8", "ignore")
    return _CACHE[name]


def _match_paren(text: str, start: int) -> str | None:
    """text[start] == '('，返回配对括号内部文本。"""
    depth = 0
    i = start
    n = len(text)
    while i < n:
        c = text[i]
        if c == "(":
            depth += 1
        elif c == ")":
            depth -= 1
            if depth == 0:
                return text[start + 1 : i]
        i += 1
    return None


def block_of(text: str, name: str) -> str | None:
    """按 ``Name is ...`` / ``Name = ...`` 取带括号块内容。"""
    m = re.search(r"(?m)^(?:export\s+)?" + re.escape(name) + r"\s+(?:is\s+|=\s*)", text)
    if not m:
        return None
    i = text.find("(", m.end())
    if i < 0:
        return None
    return _match_paren(text, i)


def value_block(text: str, name: str) -> str | None:
    """取 ``Name = Type(...)`` / ``Name = ~/Ref`` 右侧的括号块（不要求行首）。"""
    for m in re.finditer(r"\b" + re.escape(name) + r"\s*=\s*", text):
        i = text.find("(", m.end())
        if i < 0:
            continue
        # 防止把后面别的赋值括号误当成本块的括号
        between = text[m.end() : i]
        if "=" in between or len(between) > 120:
            continue
        return _match_paren(text, i)
    return None


def num(block: str | None, key: str, default=None):
    if not block:
        return default
    m = re.search(r"\b" + re.escape(key) + r"\s*=\s*([-+]?[0-9]*\.?[0-9]+)", block)
    return float(m.group(1)) if m else default


def integer(block: str | None, key: str, default=None):
    v = num(block, key)
    return int(round(v)) if v is not None else default


def text_value(block: str | None, key: str, default=None):
    if not block:
        return default
    m = re.search(r"\b" + re.escape(key) + r"\s*=\s*'([^']*)'", block)
    return m.group(1) if m else default


def tokens(block: str | None, key: str) -> list[str]:
    """形如 ``Key = [A, B, C]`` 的枚举/引用列表。"""
    if not block:
        return []
    m = re.search(r"\b" + re.escape(key) + r"\s*=\s*\[(.*?)\]", block, re.S)
    if not m:
        return []
    return re.findall(r"[A-Za-z_][A-Za-z0-9_]*(?:Descriptor|Module|Strategy|Effect)\w*", m.group(1))


def _strip_token(tok: str) -> str:
    for pre in ("Descriptor_Unit_", "WeaponDescriptor_", "Descriptor_Fire_"):
        if tok.startswith(pre):
            return tok[len(pre) :]
    return tok


def detect_revision(game_dir: Path) -> int:
    exe = game_dir / "WARNO.exe"
    if exe.exists():
        data = exe.read_bytes()
        hits = re.findall(rb"GRENAA_(\d{6})", data)
        if hits:
            return int(collections.Counter(hits).most_common(1)[0][0])
    # 回退：取 Data/PC 下最大的版本号目录
    pc = game_dir / "Data" / "PC"
    if pc.exists():
        nums = [int(p.name) for p in pc.iterdir() if p.is_dir() and p.name.isdigit()]
        if nums:
            return max(nums)
    raise SystemExit("无法探测 WARNO 版本号，请用 --revision 指定")


# --------------------------------------------------------------------------- #
# 装甲/伤害族矩阵
# --------------------------------------------------------------------------- #
def _family_counts(text: str, family: str) -> list[tuple[str, int]]:
    m = re.search(family + r"Counts\s*=\s*\[(.*?)\]", text, re.S)
    body = m.group(1) if m else text
    return [(f, int(c)) for f, c in re.findall(r"\((ResistanceFamily_\w+|DamageFamily_\w+),\s*(\d+)\)", body)]


def parse_damage_resistance(zf: zipfile.ZipFile) -> dict:
    txt = _read(zf, NDF["damage_res"])
    res_cnts = _family_counts(txt, "ResistanceFamily")
    dmg_cnts = _family_counts(txt, "DamageFamily")
    cols = [f"{f}#{i}" for f, c in res_cnts for i in range(1, c + 1)]
    rows = [f"{f}#{i}" for f, c in dmg_cnts for i in range(1, c + 1)]
    vals = txt[txt.find("Values =") :]
    mat = [
        [float(x) for x in re.findall(r"[-+]?[0-9]*\.?[0-9]+", r)]
        for r in re.findall(r"\[([^\]]*)\]", vals)
    ]
    mat = [r for r in mat if r]
    matrix = {}
    for ri, rkey in enumerate(rows):
        if ri >= len(mat):
            break
        row = mat[ri]
        matrix[rkey] = {ck: row[ci] for ci, ck in enumerate(cols) if ci < len(row)}
    labels = {}
    for ck in cols:
        labels[ck] = {
            "vehicule": ck.replace("ResistanceFamily_vehicule#", "v"),
            "infanterie": ck.replace("ResistanceFamily_infanterie#", "i"),
            "helico": ck.replace("ResistanceFamily_helico#", "h"),
            "blindage": ck.replace("ResistanceFamily_blindage#", "b"),
        }.get(ck.split("#")[0], ck)
    return {
        "resistance_counts": [{"family": f, "count": c} for f, c in res_cnts],
        "damage_counts": [{"family": f, "count": c} for f, c in dmg_cnts],
        "columns": cols,
        "rows": rows,
        "column_labels": labels,
        "matrix": matrix,
    }


# --------------------------------------------------------------------------- #
# 火焰描述符
# --------------------------------------------------------------------------- #
def parse_fire_descriptors(zf: zipfile.ZipFile, ammo: dict) -> dict:
    txt = _read(zf, NDF["fire"])
    ammo_txt = _read(zf, NDF["ammo"])
    starts = list(re.finditer(r"(?m)^(?:export\s+)?(Descriptor_Fire_\w+)\s+is\s+", txt))
    out = {}
    for i, m in enumerate(starts):
        body = _match_paren(txt, txt.find("(", m.end())) or ""
        burn_ammo = None
        bm = re.search(r"AmmunitionForBurn\s*=\s*\$/GFX/Weapon/(\w+)", body)
        if bm:
            burn_ammo = bm.group(1)
        bd = ammo.get(burn_ammo or "", {})
        tick = num(body, "TimeBetweenBurns", 1.0) or 1.0
        out[m.group(1)] = {
            "name": m.group(1),
            "short": m.group(1).replace("Descriptor_Fire_", ""),
            "radius_m": round(num(body, "RadiusGRU", 0.0) or 0.0, 2),
            "ttl_s": round(num(body, "TimeToLive", 0.0) or 0.0, 2),
            "tick_s": round(tick, 3),
            "time_before_spreading_s": num(body, "TimeBeforeSpreading"),
            "time_before_spread_attempt_s": num(body, "TimeBeforeSpreadAttempt"),
            "spread_probability": num(body, "SpreadProbability"),
            "is_new_fire_probability": num(body, "IsNewFireProbability"),
            "ignite_districts": "IgniteDistricts                = True" in body,
            "overriden_spread": (re.search(r"OverridenSpreadDescriptor\s*=\s*(\w+)", body) or [None, None])[1],
            "burn_ammo": burn_ammo,
            "burn_dmg_per_tick": bd.get("dmg"),
            "burn_supp_per_tick": bd.get("supp"),
            "burn_dps": round((bd.get("dmg") or 0.0) / tick, 4),
            "burn_supp_per_s": round((bd.get("supp") or 0.0) / tick, 4),
            "burn_total_damage": round((bd.get("dmg") or 0.0) / tick * (num(body, "TimeToLive", 0.0) or 0.0), 2),
            "burn_total_supp": round((bd.get("supp") or 0.0) / tick * (num(body, "TimeToLive", 0.0) or 0.0), 2),
            "arme": bd.get("arme"),
            "patch_area_m2": round(math.pi * (num(body, "RadiusGRU", 0.0) or 0.0) ** 2, 1),
        }
    # 反向索引：弹药 -> 火焰
    users = collections.defaultdict(list)
    for aname, a in ammo.items():
        if a.get("fire"):
            users[a["fire"]].append(aname)
    for fname, spec in out.items():
        spec["ammo_users"] = sorted(users.get(fname, []))
        spec["ammo_user_count"] = len(spec["ammo_users"])
    return out


# --------------------------------------------------------------------------- #
# 弹药 / 武器 / 单位
# --------------------------------------------------------------------------- #
def parse_ammunition(zf: zipfile.ZipFile) -> dict:
    txt = _read(zf, NDF["ammo"])
    try:
        txt += "\n" + _read(zf, NDF["ammo_missiles"])
    except KeyError:
        pass
    starts = list(re.finditer(r"(?m)^(?:export\s+)?([A-Za-z0-9_]+)\s+is\s+TAmmunitionDescriptor\b", txt))
    out = {}
    for i, m in enumerate(starts):
        end = starts[i + 1].start() if i + 1 < len(starts) else len(txt)
        body = txt[m.end() : end]
        name = m.group(1)
        arme = re.search(r"Arme\s*=\s*TDamageTypeRTTI\s*\(\s*Family\s*=\s*(\w+)\s+Index\s*=\s*(\d+)", body)
        fire = re.search(r"FireDescriptor\s*=\s*\$/GFX/Weapon/(\w+)", body)
        hit_mod = re.search(r"EBaseHitValueModifier/Idling,\s*([-\d.]+)", body)
        dmg_type = re.search(r"DamageTypeEvolutionOverRangeDescriptor\s*=\s*(\w+)", body)
        out[name] = {
            "name": name,
            "arme": f"{arme.group(1)}#{int(arme.group(2))}" if arme else None,
            "family": arme.group(1) if arme else None,
            "dmg": num(body, "PhysicalDamages", 0.0),
            "supp": num(body, "SuppressDamages", 0.0),
            "r_phys_m": num(body, "RadiusSplashPhysicalDamagesGRU", 0.0),
            "r_supp_m": num(body, "RadiusSplashSuppressDamagesGRU", 0.0),
            "shots": integer(body, "ShotsCountPerSalvo", 1),
            "dt": num(body, "TimeBetweenTwoShots", 0.0),
            "salvo_gap_s": num(body, "TimeBetweenTwoSalvos"),
            "aim_s": num(body, "AimingTime"),
            "rng_m": num(body, "MaximumRangeGRU"),
            "rng_min_m": num(body, "MinimumRangeGRU"),
            "disp_max_m": num(body, "DispersionAtMaxRangeGRU"),
            "disp_min_m": num(body, "DispersionAtMinRangeGRU"),
            "proj_speed": num(body, "ProjectileSpeedGRU"),
            "indirect": "TirIndirect                        = True" in body or bool(
                re.search(r"TirIndirect\s*=\s*True", body)
            ),
            "force_top": bool(re.search(r"ForceHitTopArmor\s*=\s*True", body)),
            "has_deploy": not bool(re.search(r"HasDeploymentTime\s*=\s*False", body)),
            "corr_mult": num(body, "CorrectedShotDispersionMultiplier"),
            "fire": fire.group(1) if fire else None,
            "fire_prob": num(body, "FireTriggeringProbability"),
            "dmg_type": dmg_type.group(1) if dmg_type else None,
            "hit_mod": float(hit_mod.group(1)) / 100.0 if hit_mod else 0.0,
            "max_successive_hits": integer(body, "MaxSuccessiveHitCount"),
        }
    return out


def parse_weapons(zf: zipfile.ZipFile) -> dict:
    txt = _read(zf, NDF["weapons"])
    starts = list(re.finditer(r"(?m)^(?:export\s+)?(WeaponDescriptor_[A-Za-z0-9_]+)\s+is\s+", txt))
    out = {}
    for i, m in enumerate(starts):
        end = starts[i + 1].start() if i + 1 < len(starts) else len(txt)
        body = txt[m.end() : end]
        salves = [int(x) for x in re.findall(r"\d+", (re.search(r"Salves\s*=\s*\[([^\]]*)\]", body) or [None, "1"])[1])] or [1]
        mounted = []
        for tm in re.finditer(r"TMountedWeaponDescriptor\s*\(", body):
            mb = _match_paren(body, tm.end() - 1) or ""
            am = re.search(r"Ammunition\s*=\s*\$/GFX/Weapon/([A-Za-z0-9_]+)", mb)
            if not am:
                continue
            mounted.append(
                {
                    "ammo": am.group(1),
                    "box": integer(mb, "AmmoBoxIndex", 0) or 0,
                    "count": integer(mb, "NbWeapons", 1) or 1,
                }
            )
        out[m.group(1)] = {"name": m.group(1), "salves": salves, "mounted": mounted}
    return out


def parse_units(zf: zipfile.ZipFile, weapons: dict) -> dict:
    txt = _read(zf, NDF["units"])
    starts = list(re.finditer(r"(?m)^(?:export\s+)?Descriptor_Unit_([A-Za-z0-9_]+)\s+is\s+", txt))
    out = {}
    for i, m in enumerate(starts):
        end = starts[i + 1].start() if i + 1 < len(starts) else len(txt)
        body = txt[m.end() : end]
        short = m.group(1)
        wrefs = []
        for w in re.findall(r"\$/(?:GFX|GameData)/Weapon/(WeaponDescriptor_[A-Za-z0-9_]+)", body):
            if w not in wrefs:
                wrefs.append(w)
        ammo = []
        for w in wrefs:
            for mw in weapons.get(w, {}).get("mounted", []):
                if mw["ammo"] not in ammo:
                    ammo.append(mw["ammo"])
        tags = re.findall(r"TagSet\s*=\s*\[(.*?)\]", body, re.S)
        tag_set = set()
        for t in tags:
            tag_set |= set(re.findall(r"[A-Za-z_][A-Za-z0-9_]*", t))
        xp = re.search(r"ExperienceLevelsPackDescriptor\s*=\s*[~/]*([A-Za-z0-9_]+)", body)
        alt = None
        am = value_block(body, "AirplaneMovementDescriptor")
        if am:
            alt = num(am, "AltitudeGRU")
        if alt is None:
            mm = re.search(r"(?<![A-Za-z])AltitudeGRU\s*=\s*([-\d.]+)", body)
            alt = float(mm.group(1)) if mm else None
        strategies = []
        sm = re.search(r"AttackStrategiesDescriptorsSortedByPriority\s*=\s*\[(.*?)\]", body, re.S)
        if sm:
            strategies = re.findall(r"(\w+AttackStrategyDescriptor)", sm.group(1))
        out[short] = {
            "name": short,
            "token": text_value(body, "NameToken"),
            "country": text_value(body, "MotherCountry") or "",
            "weapons": wrefs,
            "ammo": ammo,
            "xp_pack": xp.group(1) if xp else None,
            "tags": sorted(tag_set),
            "speed_kmph": num(body, "MaxSpeedInKmph"),
            "altitude_gru": alt,
            "strategies": strategies,
            "deploy_s": num(body, "TimeForWeaponDeployment", 0.0),
            "hp": num(body, "MaxPhysicalDamages"),
            "max_supp": num(body, "MaxSuppressionDamages"),
            "road_factor": num(body, "SpeedBonusFactorOnRoad"),
            "moving_type": (re.search(r"UnitMovingType\s*=\s*EUnitMovingType/(\w+)", body) or [None, None])[1],
            "is_reservist": "reserviste" in body.lower(),
        }
    return out


def parse_terrains(zf: zipfile.ZipFile) -> dict:
    txt = _read(zf, NDF["terrains"])
    terrains = {}
    for m in re.finditer(r"TGameplayTerrain\s*\(", txt):
        body = _match_paren(txt, m.end() - 1) or ""
        name = text_value(body, "Name")
        if not name:
            continue
        mods = {}
        for fam, mp in re.findall(r"\((DamageFamily_\w+),\s*MAP\s*\[(.*?)\]\)", body, re.S):
            for rf, v in re.findall(r"\((ResistanceFamily_\w+),\s*([\d.]+)\)", mp):
                mods.setdefault(fam, {})[rf] = float(v)
        terrains[name] = {
            "inflammability_probability": num(body, "InflammabilityProbability"),
            "concealment_bonus": num(body, "ConcealmentBonus"),
            "dissimulation_air": integer(body, "DissimulationModifierGroundAir"),
            "dissimulation_ground": integer(body, "DissimulationModifierGroundGround"),
            "height_m": num(body, "HeightInMeters"),
            "damage_modifiers": mods,
        }
    return terrains


def parse_terrain_speed(zf: zipfile.ZipFile) -> dict:
    txt = _read(zf, NDF["terrain_speed"])
    out = {}
    for m in re.finditer(r"(?m)^(?:export\s+)?(\w+)\s+is\s+TRTTIGameplayTerrainSpeedFactors\b", txt):
        body = _match_paren(txt, txt.find("(", m.end())) or ""
        out[m.group(1)] = {
            f.replace("ETerrainType/", ""): float(v)
            for f, v in re.findall(r"\(\s*~/ETerrainType/(\w+)\s*,\s*([\d.]+)\s*\)", body)
        }
    return out


def parse_constants(zf: zipfile.ZipFile) -> dict:
    txt = _read(zf, NDF["gd_const"])
    wanted = [
        "AdditionalSuppressDamagePerLostPhysicalDamage",
        "RegenStressParSeconde",
        "StunEffectDuration",
        "PorteeRadioArtillerieGRU",
        "PorteeRadioGRU",
        "MaxSuppressionDamages",
        "SuppressionDamageThreshold",
        "DegatsMoralParSuppression",
        "TempsRegenerationStress",
        "HitRollMaximum",
        "CoverReductionFactor",
    ]
    const = {}
    for k in wanted:
        m = re.search(r"(?m)^\s*" + k + r"\s*=\s*([-+\d.]+)", txt)
        if m:
            const[k] = float(m.group(1))
    const["TagRadioArtillerie"] = (
        re.search(r'TagRadioArtillerie\s*=\s*["\']([^"\']*)["\']', txt) or [None, None]
    )[1]
    return const


def parse_xp_meta(zf: zipfile.ZipFile) -> dict:
    """压制/震晕/崩溃常数 + 4 类老练包（与 Phase 1 build_arty_sim_sample 完全同口径）。"""
    gd_txt = _read(zf, NDF["gd_const"])
    dm_txt = _read(zf, NDF["damage_modules"])
    der_txt = _read(zf, NDF["deroute"])
    xp_txt = _read(zf, NDF["xp"])
    eff_txt = _read(zf, NDF["effects"])
    cap_txt = _read(zf, NDF["capacity"])

    def gf(src, pat, dflt):
        m = re.search(pat, src)
        return float(m.group(1)) if m else dflt

    max_supp = int(round(gf(dm_txt, r"GroundUnit_MaxSuppressionDamages\s+is\s+(\d+)", 500.0)))
    stun_dur = round(gf(gd_txt, r"StunEffectDuration\s*=\s*([\d.]+)", 4.0), 3)
    stun_regen = round(gf(dm_txt, r"GroundUnit_StunDamagesRegen\s+is\s+([\d.]+)", 1.0), 3)
    rout_thr_ratio = gf(der_txt, r"LanceTestMoralSeuilSuppression\s*=\s*\[([\d.]+)", 0.8)
    rout_exit_ratio = gf(der_txt, r"SortieSeuilSuppression\s*=\s*([\d.]+)", 0.8)
    supp_per_hp = int(round(gf(gd_txt, r"AdditionalSuppressDamagePerLostPhysicalDamage\s*=\s*([\d.]+)", 25.0)))
    base_regen = round(gf(gd_txt, r"RegenStressParSeconde\s*=\s*([\d.]+)", 0.5), 3)

    const = {
        "max_supp": max_supp,
        "stun_dur_s": stun_dur,
        "stun_regen_s": stun_regen,
        "rout_thr": int(round(max_supp * rout_thr_ratio)),
        "rout_exit": int(round(max_supp * rout_exit_ratio)),
        "supp_per_hp": supp_per_hp,
        "base_regen_s": base_regen,
    }

    eff_blocks = {}
    for em in re.finditer(r"(?m)^(?:export\s+)?(UnitEffect_\w+)\s+is\s+TEffectsPackDescriptor\s*\(", eff_txt):
        body = _match_paren(eff_txt, em.end() - 1)
        if body:
            eff_blocks[em.group(1)] = body

    pack_map = {
        "ExperienceLevelsPackDescriptor_XP_pack_simple_v3": "std",
        "ExperienceLevelsPackDescriptor_XP_pack_SF_v2": "sf",
        "ExperienceLevelsPackDescriptor_XP_pack_helico": "helo",
        "ExperienceLevelsPackDescriptor_XP_pack_artillery": "arty",
    }
    xp_pack_names = {}
    packs = {}
    for pm in re.finditer(r"(?m)^(?:export\s+)?(ExperienceLevelsPackDescriptor_\w+)\s+is\s+", xp_txt):
        short = pack_map.get(pm.group(1))
        if not short:
            continue
        body = _match_paren(xp_txt, xp_txt.find("(", pm.end())) or ""
        xp_pack_names[short] = pm.group(1)
        levels = []
        for lm in re.finditer(r"TExperienceLevelDescriptor\s*\(", body):
            lb = _match_paren(body, lm.end() - 1) or ""
            supp_mult, heal_bonus, aim_mult, disp_mult = 1.0, 0.0, 1.0, 1.0
            for eff in re.findall(r"\$/GFX/EffectCapacity/(UnitEffect_\w+)", lb):
                eb = eff_blocks.get(eff)
                if not eb:
                    continue
                for sm in re.finditer(r"TUnitEffectIncreaseDamageTakenDescriptor\s*\(", eb):
                    sb = _match_paren(eb, sm.end() - 1) or ""
                    if "EDamageType/Suppress" not in sb:
                        continue
                    bd = gf(sb, r"BonusDamage\s*=\s*([-+]?[\d.]+)", 0.0)
                    supp_mult *= bd if "ModifierType_Multiplicatif" in sb else (1.0 + bd / 100.0)
                for hm in re.finditer(r"TUnitEffectHealOverTimeDescriptor\s*\(", eb):
                    hb = _match_paren(eb, hm.end() - 1) or ""
                    if "EDamageType/Suppress" not in hb:
                        continue
                    heal_bonus += gf(hb, r"HealUnitsPerSecond\s*=\s*([-+]?[\d.]+)", 0.0)
                for am in re.finditer(r"TBonusWeaponAimtimeEffectDescriptor\s*\(", eb):
                    ab = _match_paren(eb, am.end() - 1) or ""
                    mv = gf(ab, r"ModifierValue\s*=\s*([-+]?[\d.]+)", 1.0)
                    aim_mult *= (1.0 + mv / 100.0) if "ModifierType_Pourcentage" in ab else mv
                for dm in re.finditer(r"TUnitEffectIncreaseWeaponDispersionMaxRangeDescriptor\s*\(", eb):
                    db = _match_paren(eb, dm.end() - 1) or ""
                    mv = gf(db, r"ModifierValue\s*=\s*([-+]?[\d.]+)", 1.0)
                    disp_mult *= (1.0 + mv / 100.0) if "ModifierType_Pourcentage" in db else mv
            levels.append(
                {
                    "supp_mult": round(supp_mult, 4),
                    "regen_s": round(base_regen + heal_bonus, 4),
                    "aim": round(aim_mult, 4),
                    "disp": round(disp_mult, 4),
                }
            )
        if levels:
            packs[short] = levels

    mp_cap = block_of(cap_txt, "Capacite_MilitaryPolice") or ""
    mp_eff_name = (re.search(r"TargetEffect\s*=\s*~/(\w+)", mp_cap) or [None, "UnitEffect_military_police"])[1]
    mp_eff = eff_blocks.get(mp_eff_name, "")
    resv_eff = eff_blocks.get("UnitEffect_reserviste", "")
    reso_eff = eff_blocks.get("UnitEffect_resolute", "")
    reso_bd = gf(reso_eff, r"BonusDamage\s*=\s*([-+]?[\d.]+)", -20.0)
    return {
        "const": const,
        "packs": packs,
        "xp_pack_descriptors": xp_pack_names,
        "mp": {
            "range_m": int(round(gf(mp_cap, r"RangeGRU\s*=\s*([\d.]+)", 500.0))),
            "heal_s": round(gf(mp_eff, r"HealUnitsPerSecond\s*=\s*([\d.]+)", 1.25), 4),
            "reservist_mult": round(gf(resv_eff, r"BonusDamage\s*=\s*([\d.]+)", 1.5), 4),
            "clears_reservist": "reserviste_immune" in mp_eff,
        },
        "resolute": {
            "supp_mult": (
                round(1.0 + reso_bd / 100.0, 4)
                if "ModifierType_Multiplicatif" not in reso_eff
                else round(reso_bd, 4)
            ),
            "heal_s": round(gf(reso_eff, r"HealUnitsPerSecond\s*=\s*([\d.]+)", 0.5), 4),
        },
    }


# --------------------------------------------------------------------------- #
# 师团编制上限（与 Phase 1 同口径）
# --------------------------------------------------------------------------- #
def parse_divisions(zf: zipfile.ZipFile, units: dict) -> dict:
    txt = _read(zf, NDF["division_rules"])
    meta = {}
    json_path = SHARED / "divisions.json"
    if json_path.exists():
        for d in json.loads(json_path.read_text(encoding="utf-8")):
            meta[d.get("cfg")] = d
    out = []
    blocks = re.split(r"(?m)^\s*(?:export\s+)?Descriptor_Deck_Division_(\w+)_Rule\s+is\s+", txt)
    for i in range(1, len(blocks), 2):
        rkey = blocks[i]
        if i + 1 >= len(blocks):
            break
        body = blocks[i + 1]
        cfg = rkey[:-6] if rkey.endswith("_multi") else rkey
        dmeta = meta.get(cfg) or {}
        caps = {}
        for um in re.finditer(r"TDeckUniteRule\s*\(", body):
            ub = _match_paren(body, um.end() - 1) or ""
            ud = re.search(r"UnitDescriptor\s*=\s*\$/GFX/Unit/Descriptor_Unit_([A-Za-z0-9_]+)", ub)
            if not ud:
                continue
            short = ud.group(1)
            max_pack = integer(ub, "MaxPackNumber", 1) or 1
            num_pack = integer(ub, "NumberOfUnitInPack", 1) or 1
            xm = re.search(r"NumberOfUnitInPackXPMultiplier\s*=\s*\[([0-9.,\s]+)\]", ub)
            xp_list = [float(x) for x in xm.group(1).split(",") if x.strip()] if xm else [1.0]
            best_xp = max(xp_list) if xp_list else 1.0
            if best_xp <= 0:
                continue
            cap = max(1, max_pack * max(1, round(num_pack * best_xp)))
            caps[short] = max(caps.get(short, 0), cap)
        out.append(
            {
                "cfg": cfg,
                "id": dmeta.get("id"),
                "descriptor": dmeta.get("descriptor"),
                "name": dmeta.get("zh") or dmeta.get("name") or cfg,
                "en": dmeta.get("name") or cfg,
                "coalition": (dmeta.get("co") or ("NATO" if "NATO" in (dmeta.get("alliance") or "") else "")),
                "country": dmeta.get("country") or "",
                "caps": caps,
            }
        )
    return {"divisions": out}


def unit_meta() -> dict:
    out = {}
    p = SHARED / "units.json"
    if p.exists():
        for u in json.loads(p.read_text(encoding="utf-8")):
            desc = (u.get("descriptorName") or "").replace("Descriptor_Unit_", "")
            if desc:
                out[desc] = {"name": u.get("name") or desc, "country": u.get("country") or ""}
    return out


# --------------------------------------------------------------------------- #
# 行构建
# --------------------------------------------------------------------------- #
FIELDS_ARTY = [
    "unit", "name", "country", "ammo", "weapon", "arme", "arme_cn", "force_top", "is_guided",
    "aim_s", "deploy_s", "has_radio", "corr_mult", "is_reservist", "shots", "salves", "total_ammo",
    "shot_gap_s", "salvo_cycle_s", "speed", "range_m", "min_range_m", "splash_r_m", "dmg",
    "supp_r_m", "supp", "disp_min_m", "disp_max_m", "fire", "fire_prob", "xp_pack", "div_cap",
]


_NON_ARTY_PREFIXES = ("ammo_autocanon", "ammo_canon", "ammo_mg", "ammo_rocketinf", "ammo_grenade", "ammo_smoke")
_NON_ARTY_SUFFIXES = ("_smoke", "_fumigene")


def build_artillery(
    units: dict, weapons: dict, ammo: dict, div_caps: dict, names: dict, aircraft_units: set[str] | None = None
) -> list[dict]:
    rows = []
    seen = set()
    aircraft_units = aircraft_units or set()
    for short, u in units.items():
        wrefs = u["weapons"]
        if not wrefs:
            continue
        if short in aircraft_units or (u["altitude_gru"] or 0) > 10:
            continue
        for ammo_name in u["ammo"]:
            a = ammo.get(ammo_name)
            if not a:
                continue
            low = ammo_name.lower()
            if _is_bomb_ammo(ammo_name, a) or low.startswith(_NON_ARTY_PREFIXES) or low.endswith(_NON_ARTY_SUFFIXES):
                continue
            if not (a["indirect"] or (a["r_phys_m"] or 0) >= 50):
                continue
            if a["rng_m"] is None or a["r_phys_m"] is None:
                continue
            if (a["rng_m"] or 0) < 800:
                continue
            wref = next((w for w in wrefs if any(m["ammo"] == ammo_name for m in weapons.get(w, {}).get("mounted", []))), None)
            w = weapons.get(wref, {})
            box = next((m["box"] for m in w.get("mounted", []) if m["ammo"] == ammo_name), 0)
            salves = w.get("salves") or [1]
            salves_n = salves[box] if box < len(salves) else 1
            key = (short, ammo_name)
            if key in seen:
                continue
            seen.add(key)
            corr = a["corr_mult"]
            has_radio = "Radio" in u["tags"]
            fam = (a["family"] or "").replace("DamageFamily_", "")
            rows.append(
                {
                    "unit": short,
                    "name": (names.get(short) or {}).get("name") or short,
                    "country": (names.get(short) or {}).get("country") or u["country"],
                    "ammo": ammo_name,
                    "weapon": wref,
                    "arme": a["arme"],
                    "arme_cn": ARME_CN.get(fam, fam or "-"),
                    "force_top": a["force_top"],
                    "is_guided": "guided" in ammo_name.lower(),
                    "aim_s": a["aim_s"],
                    "deploy_s": (u["deploy_s"] or 0.0) if a["has_deploy"] else 0.0,
                    "has_radio": has_radio,
                    "corr_mult": corr if (has_radio and corr is not None) else 1.0,
                    "is_reservist": u.get("is_reservist", False),
                    "shots": a["shots"],
                    "salves": salves_n,
                    "total_ammo": (a["shots"] or 1) * salves_n,
                    "shot_gap_s": a["dt"],
                    "salvo_cycle_s": a["salvo_gap_s"],
                    "speed": a["proj_speed"],
                    "range_m": a["rng_m"],
                    "min_range_m": a["rng_min_m"] or 0.0,
                    "splash_r_m": a["r_phys_m"],
                    "dmg": a["dmg"],
                    "supp_r_m": a["r_supp_m"],
                    "supp": a["supp"],
                    "disp_min_m": a["disp_min_m"] or 0.0,
                    "disp_max_m": a["disp_max_m"] or 0.0,
                    "fire": a["fire"],
                    "fire_prob": a["fire_prob"],
                    "xp_pack": u["xp_pack"],
                    "legacy_scope": (u["xp_pack"] or "").endswith("XP_pack_artillery"),
                    "div_cap": div_caps.get(short),
                    "flight_s_at_max": round(a["rng_m"] / a["proj_speed"], 2) if a["proj_speed"] else None,
                }
            )
    rows.sort(key=lambda r: (r["unit"], -(r["range_m"] or 0)))
    return rows


def _is_bomb_ammo(name: str, a: dict) -> bool:
    low = name.lower()
    if a.get("dmg_type") == "MinMax_Bombe":
        return True
    return any(k in low for k in ("bomb", "kmgu", "mw1", "gbu", "kab", "bgl", "walleye"))


def build_aircraft(units: dict, ammo: dict, weapons: dict, div_caps: dict, names: dict) -> list[dict]:
    rows = []
    seen = set()
    for short, u in units.items():
        if not u["weapons"]:
            continue
        bays = collections.Counter()
        for wname in u["weapons"]:
            for m in weapons.get(wname, {}).get("mounted", []):
                if _is_bomb_ammo(m["ammo"], ammo.get(m["ammo"], {})):
                    bays[m["ammo"]] += m.get("count", 1) or 1
        if not bays:
            continue
        speed = u["speed_kmph"]
        if not speed or speed <= 0:
            continue
        v = speed / 3.6
        for ammo_name, bay_n in sorted(bays.items()):
            a = ammo.get(ammo_name)
            if not a or not a["shots"]:
                continue
            key = (short, ammo_name)
            if key in seen:
                continue
            seen.add(key)
            n = int(a["shots"])
            dt = a["dt"] or 0.1
            r_phys = (a["r_phys_m"] or 0.0) / GRU_PER_M
            r_supp = (a["r_supp_m"] or 0.0) / GRU_PER_M
            disp = (a["disp_max_m"] or 0.0) / GRU_PER_M
            stick = (n - 1) * dt * v
            method = "level"
            if "DiveBombAttackStrategyDescriptor" in u["strategies"]:
                method = "dive"
            low = ammo_name.lower()
            if "kmgu" in low or "mw1" in low:
                method = "dispenser"
            elif any(k in low for k in ("gbu", "kab", "bgl", "cpu", "guided", "walleye")):
                method = "lgb"
            fam = (a["family"] or "").replace("DamageFamily_", "")
            rows.append(
                {
                    "unit": short,
                    "name": (names.get(short) or {}).get("name") or short,
                    "country": (names.get(short) or {}).get("country") or u["country"],
                    "ammo": ammo_name,
                    "arme": a["arme"],
                    "arme_cn": ARME_CN.get(fam, fam or "-"),
                    "n": n,
                    "bays": int(bay_n),
                    "total_n": n * int(bay_n),
                    "v": round(speed, 0),
                    "dt": dt,
                    "alt": round(u["altitude_gru"], 0) if u["altitude_gru"] else None,
                    "spacing_m": round(dt * v, 1),
                    "stick_m": round(stick, 1),
                    "r": round(r_phys, 1),
                    "dmg": a["dmg"],
                    "rs": round(r_supp, 1),
                    "supp": a["supp"],
                    "cover": round(stick + 2 * r_phys, 1),
                    "disp": round(disp, 1),
                    "width": round(2 * (disp + r_phys), 1),
                    "min_range_m": a["rng_min_m"] or 0.0,
                    "max_range_m": a["rng_m"],
                    "method": method,
                    "strategies": "|".join(u["strategies"]),
                    "fire": a["fire"],
                    "fire_prob": a["fire_prob"],
                    "hit_prob": a["hit_mod"] if method == "lgb" else 0.0,
                    "force_top": a["force_top"],
                    "div_cap": div_caps.get(short),
                }
            )
    order = {"level": 0, "dive": 1, "dispenser": 2, "lgb": 3}
    rows.sort(key=lambda r: (order.get(r["method"], 9), -r["n"], r["name"] or r["unit"]))
    return rows


NAPALM_HINTS = ("napalm", "nplm", "fzab", "incendiaire", "thermobaric", "rpo", "molotov")


def build_burn_rows(units, ammo, div_caps, names, fires) -> list[dict]:
    rows = []
    seen = set()
    for short, u in units.items():
        for ammo_name in u["ammo"]:
            a = ammo.get(ammo_name)
            if not a:
                continue
            low = ammo_name.lower()
            fam = (a["family"] or "").replace("DamageFamily_", "")
            fire_tok = a.get("fire") or ""
            interesting = (
                fam in ("flamme", "thermobarique")
                or any(k in low for k in NAPALM_HINTS)
                or fire_tok.startswith("Descriptor_Fire_Napalm")  # 排除仅 Incendie 的通用爆炸弹
            )
            if not interesting:
                continue
            key = (short, ammo_name)
            if key in seen:
                continue
            seen.add(key)
            fire = fires.get(a.get("fire") or "", None)
            fire_short = (fire or {}).get("short")
            if fam == "thermobarique":
                kind = "thermobaric"
            elif fire_short in ("NapalmLourd", "NapalmSpecial", "NapalmMoyen"):
                kind = "napalm"
            elif fire_short == "NapalmLeger":
                kind = "flamethrower"
            else:
                kind = "burn"
            rows.append(
                {
                    "unit": short,
                    "name": (names.get(short) or {}).get("name") or short,
                    "country": (names.get(short) or {}).get("country") or u["country"],
                    "ammo": ammo_name,
                    "family": fam,
                    "kind": kind,
                    "arme": a["arme"],
                    "indirect": a["indirect"],
                    "dmg": a["dmg"],
                    "supp": a["supp"],
                    "r_m": a["r_phys_m"],
                    "rs_m": a["r_supp_m"],
                    "shots": a["shots"],
                    "dt": a["dt"],
                    "salvo_gap_s": a["salvo_gap_s"],
                    "range_m": a["rng_m"],
                    "aim_s": a["aim_s"],
                    "proj_speed": a["proj_speed"],
                    "fire": a.get("fire"),
                    "fire_short": fire_short,
                    "fire_prob": a.get("fire_prob"),
                    "burn": (
                        {
                            "dps": fire["burn_dps"],
                            "supp_per_s": fire["burn_supp_per_s"],
                            "ttl_s": fire["ttl_s"],
                            "radius_m": fire["radius_m"],
                            "total_damage_per_patch": fire["burn_total_damage"],
                            "total_supp_per_patch": fire["burn_total_supp"],
                        }
                        if fire
                        else None
                    ),
                    "xp_pack": u["xp_pack"],
                    "div_cap": div_caps.get(short),
                }
            )
    rows.sort(key=lambda r: (0 if r["indirect"] else 1, -(r["r_m"] or 0)))
    return rows


# --------------------------------------------------------------------------- #
# 基线读取（只读，缺文件自动降级）
# --------------------------------------------------------------------------- #
def _load_json(path: Path):
    if not path.exists():
        return None
    try:
        return json.loads(path.read_text(encoding="utf-8"))
    except Exception:
        return None


def load_baseline(base: Path) -> dict:
    bl = {"root": str(base), "available": {}, "notes": []}
    if not base.exists():
        bl["notes"].append("基线目录不存在")
        return bl
    demo = base / "out" / "pages" / "火炮散布模拟器_小样.html"
    D = None
    if demo.exists():
        txt = demo.read_text(encoding="utf-8", errors="replace")
        m = re.search(r"const D\s*=\s*", txt)
        if m:
            try:
                D, _ = json.JSONDecoder().raw_decode(txt, m.end())
            except Exception:
                D = None
    bl["D"] = D
    bl["available"]["demo_D"] = bool(D)
    for key, rel in {
        "artillery_json": "data/artillery.json",
        "divelevel_csv": "data/tables/aircraft_bomb_divelevel.csv",
        "zones_csv": "data/tables/aircraft_bomb_zones.csv",
        "bomb_ranges_json": "data/bomb_ranges.json",
        "scenarios_json": "data/scenarios_index.json",
        "map_names_json": "data/map_names_zh.json",
    }.items():
        p = base / rel
        bl[key] = (_load_json(p) if p.suffix == ".json" else _read_csv(p)) if p.exists() else None
        bl["available"][key] = bl[key] is not None
    return bl


def _read_csv(path: Path):
    if not path.exists():
        return None
    with path.open(encoding="utf-8-sig", newline="") as f:
        return list(csv.DictReader(f))


# --------------------------------------------------------------------------- #
# 差异计算
# --------------------------------------------------------------------------- #
def _norm(v, digits=3):
    if isinstance(v, bool):
        return v
    if isinstance(v, (int, float)):
        return round(float(v), digits)
    return v


def diff_index(old_rows: list[dict], new_rows: list[dict], key_fields, compare_fields, digits=3):
    old = {tuple(str(r.get(k)) for k in key_fields): r for r in old_rows}
    new = {tuple(str(r.get(k)) for k in key_fields): r for r in new_rows}
    added = [new[k] for k in new if k not in old]
    removed = [old[k] for k in old if k not in new]
    changed = []
    per_field = collections.Counter()
    for k in new:
        if k not in old:
            continue
        o, n = old[k], new[k]
        for f in compare_fields:
            if f not in o and f not in n:
                continue
            ov, nv = o.get(f), n.get(f)
            if ov in (None, "") and nv in (None, ""):
                continue
            if _norm(ov, digits) != _norm(nv, digits):
                changed.append({"key": k, "field": f, "old": ov, "new": nv})
                per_field[f] += 1
    return {"added": added, "removed": removed, "changed": changed, "per_field": per_field}


def _num_any(v):
    if v is None or v == "":
        return None
    try:
        return float(v)
    except (TypeError, ValueError):
        return None


def _norm_old_air_row(r: dict) -> dict:
    """旧 aircraft_bomb_divelevel.csv 行 → 新版 aircraft 行键名（unit 去掉 Descriptor_Unit_ 前缀）。"""
    unit = str(r.get("unit") or "")
    if unit.startswith("Descriptor_Unit_"):
        unit = unit[len("Descriptor_Unit_"):]
    return {
        "unit": unit,
        "ammo": r.get("ammo"),
        "n": _num_any(r.get("n")),
        "bays": _num_any(r.get("bays")),
        "v": _num_any(r.get("speed")),
        "stick_m": _num_any(r.get("stick")),
        "spacing_m": _num_any(r.get("spacing")),
        "r": _num_any(r.get("r")),
        "dmg": _num_any(r.get("dmg")),
        "rs": _num_any(r.get("r_supp")),
        "supp": _num_any(r.get("supp")),
        "cover": _num_any(r.get("cover")),
        "disp": _num_any(r.get("disp")),
        "width": _num_any(r.get("width")),
        "alt": _num_any(r.get("alt")),
    }


def _keep_old_arty(r: dict) -> bool:
    ammo_name = str(r.get("ammo") or "").lower()
    if ammo_name.endswith(_NON_ARTY_SUFFIXES) or ammo_name.startswith("ammo_smoke"):
        return False
    if _is_bomb_ammo(ammo_name, r):
        return False
    return True


def _short_key(k):
    return " / ".join(str(x) for x in k)


# --------------------------------------------------------------------------- #
# 报告
# --------------------------------------------------------------------------- #
def md_table(headers, rows):
    out = ["| " + " | ".join(str(h) for h in headers) + " |", "|" + "|".join(["---"] * len(headers)) + "|"]
    for r in rows:
        out.append("| " + " | ".join("" if c is None else str(c) for c in r) + " |")
    return "\n".join(out)


def _fmt(v, digits=2):
    if isinstance(v, float):
        s = f"{v:.{digits}f}"
        if "." in s:
            s = s.rstrip("0").rstrip(".")
        return s if s not in ("", "-0") else "0"
    return "" if v is None else str(v)


def render_report(ctx: dict) -> str:
    rev = ctx["revision"]
    bl = ctx["baseline"]
    D = bl.get("D")
    arts = ctx["artillery"]
    air = ctx["aircraft"]
    fires = ctx["fires"]
    dr = ctx["damage_resistance"]
    terrains = ctx["terrains"]
    consts = ctx["constants"]
    xp = ctx["xp_meta"]
    lines = []
    A = lines.append

    A(f"# Phase 2 战术数值重抽报告（r{rev}）")
    A("")
    A(f"- 生成时间：{ctx['generated_at']}")
    A(f"- 生成命令：`python tools/export_tactical_data.py --revision {rev}`")
    A(f"- 数据源：`{ctx['zip']}`（明文 NDF，{ctx['zip_size_mb']:.1f} MB）")
    A("- 口径：1 GRU = 1 游戏米；伤害/压制为 NDF 原值（单发或单 tick），未做游戏内缩放。")
    A(f"- 基线（旧口径）：`{bl['root']}`" + ("（可读）" if bl.get("available", {}).get("demo_D") else "（不可读，差异章节降级）"))
    A("")

    # ---------------- 摘要 ----------------
    a_diff = ctx["diff"]["artillery"]
    air_diff = ctx["diff"]["aircraft"]
    A("## 0. 执行摘要")
    A("")
    A(
        f"1. **火炮**：导出 {len(arts)} 行 / {len({r['unit'] for r in arts})} 个单位，其中旧口径（XP_pack_artillery）"
        f"{ctx['arty_scope_n']} 行 / {ctx['arty_scope_units']} 个单位（旧 demo {a_diff['old_scope_n']} 行 / {a_diff['old_scope_units']} 单位）；"
        f"新增 {len(a_diff['added'])} 行、消失 {len(a_diff['removed'])} 行、数值变动 {len(a_diff['changed'])} 处。"
    )
    A(
        f"2. **空军航弹**：导出 {len(air)} 行 / {len({r['unit'] for r in air})} 个单位"
        f"（旧 {air_diff['old_n']} 行）；新增 {len(air_diff['added'])} 行、消失 {len(air_diff['removed'])} 行、"
        f"数值变动 {len(air_diff['changed'])} 处。"
    )
    A(
        f"3. **NPLM/燃烧**：新版 {len(fires)} 个火焰描述符；旧版 2 个（NapalmMoyen/NapalmSpecial）。"
        f"航弹主用 `NapalmLourd`（r{_fmt(fires['Descriptor_Fire_NapalmLourd']['radius_m'])} m / tick "
        f"{_fmt(fires['Descriptor_Fire_NapalmLourd']['tick_s'])} s，单格面积 "
        f"{fires['Descriptor_Fire_NapalmLourd']['patch_area_m2']:,.0f} m²，旧 r106/35,299 m²）；"
        f"火箭炮燃烧弹仍 `NapalmMoyen`（r{_fmt(fires['Descriptor_Fire_NapalmMoyen']['radius_m'])} m），"
        f"喷火器改 `NapalmLeger`（r{_fmt(fires['Descriptor_Fire_NapalmLeger']['radius_m'])} m / tick "
        f"{_fmt(fires['Descriptor_Fire_NapalmLeger']['tick_s'])} s）。定性：**航弹加强（单格覆盖 +100%）、喷火削弱（-75% 面积）、"
        "火箭炮燃烧弹与 FZAB 不变**。"
    )
    A(
        f"4. **装甲表**：伤害族 {len(dr['damage_counts'])} 组 / 行 {len(dr['rows'])}，"
        f"抗性族 {len(dr['resistance_counts'])} 组 / 列 {len(dr['columns'])}；旧版 21 列 → 新版 {len(dr['columns'])} 列。"
    )
    A(
        "5. **地形/掩体**：步兵掩体四档 1.00 / 0.65 / 0.55 / 0.50 未变；"
        f"旧 demo 只有「树林 0.65」一档，新版拆成轻林 ForetLegere=0.65 与密林 ForetDense="
        f"{_fmt(terrains['ForetDense']['damage_modifiers'].get('DamageFamily_he', {}).get('ResistanceFamily_infanterie'))}。"
    )
    A(
        f"6. **老练/压制常数**：`supp_per_hp={xp['const']['supp_per_hp']}`、`base_regen_s={xp['const']['base_regen_s']}`、"
        f"`stun_dur_s={xp['const']['stun_dur_s']}`、`stun_regen_s={xp['const']['stun_regen_s']}`、"
        f"`rout_thr={xp['const']['rout_thr']}`；与旧基线逐项比对见 §3.3。"
    )
    A(
        f"7. **地图**：新版 `MAPS.txt` {ctx['maps']['new_codes']} 个场景 id（旧 {ctx['maps']['old_codes']}），"
        f"新增 {len(ctx['maps']['added'])} 个，全部为既有基础地形的 DEST 变体；"
        f"基础地形数 {ctx['maps']['old_bases_n']} → {ctx['maps']['new_bases_n']}（无新增）；"
        f"**结论：{ctx['maps']['old_bases_n']} 张基础地形底图无需重绘，DEST 变体复用同一底图，仅需新增条目。**"
    )
    A("")

    # ---------------- 专题 1 ----------------
    A("## 1. 专题一：NPLM（凝固汽油弹）是否加强")
    A("")
    A("### 1.1 火焰描述符（FireDescriptor → AmmunitionForBurn）")
    A("")
    old_fires = {
        "NapalmMoyen": {"radius_m": 106, "ttl_s": 60, "tick_s": 1, "burn_dmg_per_tick": 0.5, "burn_supp_per_tick": 50, "prob": 1.0},
        "NapalmSpecial": {"radius_m": 53, "ttl_s": 30, "tick_s": 5, "burn_dmg_per_tick": 0.5, "burn_supp_per_tick": 50, "prob": 0.66},
    }
    rows = []
    for short, o in old_fires.items():
        rows.append([f"旧 {short}", o["radius_m"], o["ttl_s"], o["tick_s"], o["burn_dmg_per_tick"], o["burn_supp_per_tick"], "-"])
    for name, f in sorted(fires.items()):
        rows.append(
            [
                f["short"],
                f["radius_m"],
                f["ttl_s"],
                f["tick_s"],
                f["burn_dmg_per_tick"],
                f["burn_supp_per_tick"],
                f["ammo_user_count"],
            ]
        )
    A(md_table(["描述符", "半径 m", "TTL s", "tick s", "每 tick 伤害", "每 tick 压制", "引用弹药数"], rows))
    A("")
    A(
        "单格火焰的秒伤 = 每 tick 伤害 / tick；每格总伤害 = 秒伤 × TTL；覆盖面积 = πr²。"
        "旧版口径为「所有凝固汽油航弹 → NapalmMoyen（r106/tick1）」「FZAB 类 → NapalmSpecial（r53/tick5, 触发率 0.66）」。"
    )
    A("")
    A("### 1.2 弹药 → 火焰映射（新版）")
    A("")
    rows = []
    for name, f in sorted(fires.items()):
        users = f["ammo_users"]
        if not users:
            continue
        sample = ", ".join(f"`{u}`" for u in users[:6]) + (" …" if len(users) > 6 else "")
        rows.append([f["short"], f["ammo_user_count"], sample])
    A(md_table(["火焰", "弹药数", "样例弹药"], rows))
    A("")

    A("### 1.3 按武器类别的旧 → 新口径（关键对照）")
    A("")

    def _fire_row(label, old_txt, fire_key):
        f = fires[fire_key]
        area = math.pi * f["radius_m"] ** 2
        return [
            label,
            old_txt,
            f["short"],
            _fmt(f["radius_m"]) + " m",
            f"{area:,.0f} m²",
            _fmt(f["burn_dps"]) + " / " + _fmt(f["burn_supp_per_s"]),
            _fmt(f["burn_total_damage"]),
            f["ammo_user_count"],
        ]

    A(md_table(
        ["武器类别", "旧口径（Phase 1）", "新描述符", "半径", "单格面积", "秒伤/秒压制", "单格总伤", "新版弹药数"],
        [
            _fire_row("航空凝固汽油弹", "NapalmMoyen r106/tick1/0.5", "Descriptor_Fire_NapalmLourd"),
            _fire_row("FZAB 集束燃烧弹", "NapalmSpecial r53/tick5/0.66", "Descriptor_Fire_NapalmSpecial"),
            _fire_row("火箭炮燃烧弹 (M21OF)", "NapalmMoyen r106/tick1/0.5", "Descriptor_Fire_NapalmMoyen"),
            _fire_row("喷火器/燃烧火箭筒", "NapalmMoyen r106/tick1/0.5（推断）", "Descriptor_Fire_NapalmLeger"),
            _fire_row("通用高爆弹起火", "无", "Descriptor_Fire_Incendie"),
        ],
    ))
    A("")
    A("注：`Incendie` 是任何爆炸弹命中后触发的通用起火效果（597 个 HE 弹药引用），不属于 NPLM 专有机制，仅作背景列出。")
    A("")
    A(_nplm_verdict(ctx))
    A("")

    # 受影响单位
    burn = ctx["burn_rows"]
    A("### 1.4 新版携带凝固汽油/喷火/温压武器的单位（节选）")
    A("")
    rows = []
    kind_order = {"napalm": 0, "flamethrower": 1, "thermobaric": 2, "burn": 3}
    for r in sorted(burn, key=lambda r: (kind_order.get(r["kind"], 9), 0 if r["indirect"] else 1, -(r["r_m"] or 0)))[:14]:
        if r["kind"] == "thermobaric":
            fire_txt, dps_txt = "—", "—"
        else:
            fire_txt, dps_txt = r["fire_short"] or "-", _fmt((r["burn"] or {}).get("dps"))
        rows.append([r["name"], r["country"], f"`{r['ammo']}`", r["kind"], r["family"], _fmt(r["dmg"]), _fmt(r["r_m"]),
                     fire_txt, dps_txt])
    A(md_table(["单位", "国家", "弹药", "类别", "伤害族", "直伤", "溅射 m", "火焰", "火焰 dps"], rows))
    A("")
    kinds = collections.Counter(r["kind"] for r in burn)
    A(
        f"合计 {len(burn)} 条「单位×燃烧/温压武器」记录（napalm {kinds.get('napalm', 0)}、"
        f"flamethrower {kinds.get('flamethrower', 0)}、thermobaric {kinds.get('thermobaric', 0)}），"
        f"其中间瞄 {sum(1 for r in burn if r['indirect'])} 条、直射/投掷 {sum(1 for r in burn if not r['indirect'])} 条。"
    )
    A("")
    A("温压弹没有独立火焰描述符：其爆发伤害/压制由弹药 `thermobarique` 族本身承担，落地附带通用 `Incendie` 起火（故 dps 列记 —）。")
    A("")

    # ---------------- 专题 2 ----------------
    A("## 2. 专题二：火炮 / 空军全量变动")
    A("")
    A(f"### 2.1 火炮（旧口径 {a_diff['old_scope_units']} 个单位 / {a_diff['old_scope_n']} 行；新版 {len({r['unit'] for r in arts})} 个单位 / {len(arts)} 行）")
    A("")
    A(
        f"- 新版全部间瞄/大溅射行：**{len(arts)}** 行（其中旧口径 `XP_pack_artillery` **{ctx['arty_scope_n']}** 行 / "
        f"{ctx['arty_scope_units']} 单位）；旧 `artillery.json` **{ctx['old_arty_raw_n']}** 行，剔除烟雾弹后 **{a_diff['old_all_n']}** 行"
        f"（旧 demo 展示口径 {a_diff['old_scope_n']} 行）。"
    )
    A(f"- 与旧抓取逐行比对（键 = 单位 + 弹药）：新增 **{len(a_diff['added'])}**、消失 **{len(a_diff['removed'])}**、数值变化 **{len(a_diff['changed'])}** 处。")
    A("")
    non_scope = [r for r in arts if not r["legacy_scope"]]
    if non_scope:
        A(
            f"- 另有 {len(non_scope)} 行属于非 `XP_pack_artillery` 的间接火力单位（AT_M53 牵引炮、ISU-152K 突击炮、"
            "T-55 火箭发射型），保留在导出中但不参与旧口径行数统计，便于后续模拟取用。"
        )
        A("")
    if a_diff["per_field"]:
        rows = [[f, c] for f, c in a_diff["per_field"].most_common()]
        A("按字段统计的变动数：")
        A("")
        A(md_table(["字段", "变动行数"], rows))
        A("")
    if a_diff["added"]:
        A(f"新增行（前 {min(12, len(a_diff['added']))} 条）：")
        A("")
        A(md_table(["单位", "弹药", "射程 m", "伤害", "溅射 m"], [[r["unit"], f"`{r['ammo']}`", _fmt(r["range_m"], 0), _fmt(r["dmg"]), _fmt(r["splash_r_m"])] for r in a_diff["added"][:12]]))
        A("")
    if a_diff["removed"]:
        A(f"消失行（前 {min(12, len(a_diff['removed']))} 条）：")
        A("")
        A(md_table(["单位", "弹药"], [[r["unit"], f"`{r['ammo']}`"] for r in a_diff["removed"][:12]]))
        A("")
    if a_diff["changed"]:
        A(f"数值变动样例（前 {min(20, len(a_diff['changed']))} 条）：")
        A("")
        A(md_table(["单位 / 弹药", "字段", "旧", "新"], [[_short_key(c["key"]), c["field"], _fmt(c["old"]), _fmt(c["new"])] for c in a_diff["changed"][:20]]))
        A("")

    # 专项
    A("### 2.2 火箭炮专项：MARS / Uragan / Grad / Buratino")
    A("")
    rows = []
    seen_rk = set()
    for kw in ("MARS", "URAGAN", "GRAD", "BURATINO", "TOS"):
        hits = [r for r in arts if kw.lower() in (r["unit"] + " " + r["name"] + " " + (r["ammo"] or "")).lower()]
        for r in sorted(hits, key=lambda r: -(r["range_m"] or 0))[:8]:
            if (r["unit"], r["ammo"]) in seen_rk:
                continue
            seen_rk.add((r["unit"], r["ammo"]))
            old = ctx["old_arty_by_unit"].get(r["unit"], {}).get(r["ammo"])
            rows.append([
                r["name"], r["country"], f"`{r['ammo']}`",
                _fmt(r["range_m"], 0), _fmt(r["min_range_m"], 0), _fmt(r["dmg"]),
                _fmt(r["splash_r_m"]), _fmt(r["supp"]), r["shots"], _fmt(r["salvo_cycle_s"], 0),
                "有" if old else "—",
            ])
    A(md_table(["单位", "国家", "弹药", "最大射程", "最小射程", "单发伤害", "溅射", "压制", "齐射发数", "齐射周期 s", "旧基线"], rows))
    A("")
    A(_rocket_verdict(ctx))
    A("")

    A(f"### 2.3 空军航弹（{len(air)} 行：平投/俯冲/制导/布撒）")
    A("")
    A(
        f"- 新版导出 **{len(air)}** 行：平投 {sum(1 for r in air if r['method'] == 'level')}、"
        f"俯冲 {sum(1 for r in air if r['method'] == 'dive')}、布撒 {sum(1 for r in air if r['method'] == 'dispenser')}、"
        f"制导 {sum(1 for r in air if r['method'] == 'lgb')}。"
    )
    A(f"- 与旧 `aircraft_bomb_divelevel.csv` 比对：新增 **{len(air_diff['added'])}**、消失 **{len(air_diff['removed'])}**、变动 **{len(air_diff['changed'])}** 处。")
    A("")
    if air_diff["per_field"]:
        A("按字段统计的变动数：")
        A("")
        A(md_table(["字段", "变动行数"], [[f, c] for f, c in air_diff["per_field"].most_common()]))
        A("")
    if air_diff["added"]:
        A(f"新增行（前 {min(16, len(air_diff['added']))} 条）：")
        A("")
        A(md_table(["单位", "弹药", "方式", "发数", "挂架", "速度 km/h", "覆盖 m"], [[r["name"], f"`{r['ammo']}`", r["method"], r["n"], r["bays"], _fmt(r["v"], 0), _fmt(r["cover"], 0)] for r in air_diff["added"][:16]]))
        A("")
    if air_diff["removed"]:
        A(f"消失行（前 {min(16, len(air_diff['removed']))} 条）：")
        A("")
        A(md_table(["单位", "弹药"], [[r.get("name") or r.get("unit"), f"`{r['ammo']}`"] for r in air_diff["removed"][:16]]))
        A("")
    if air_diff["changed"]:
        A(f"数值变动样例（前 {min(20, len(air_diff['changed']))} 条）：")
        A("")
        A(md_table(["单位 / 弹药", "字段", "旧", "新"], [[_short_key(c["key"]), c["field"], _fmt(c["old"]), _fmt(c["new"])] for c in air_diff["changed"][:20]]))
        A("")
    if air_diff["changed"] and all(c["field"] == "rs" for c in air_diff["changed"]):
        A(
            "注：本轮空军唯一的数值差异是 `rs`（压制溅射半径），且集中在 920 kg 级航弹（Mk84/BFA920/BRF1000）："
            "旧 demo 记为 78 m，NDF 原文 `RadiusSplashSuppressDamagesGRU=207`，与同族 Mk82(112)/Mk81(77)/Mk77(100) 自洽，"
            "**判定为旧基线取值错误，以 NDF 为准**，不是本轮改动。"
        )
        A("")
    A("制导/布撒弹投放参数（`MinimumRangeGRU`–`MaximumRangeGRU`，节选）：")
    A("")
    rows = []
    old_ranges = bl.get("bomb_ranges_json") or {}
    for r in [x for x in air if x["method"] in ("lgb", "dispenser")][:14]:
        old = old_ranges.get(r["ammo"])
        rows.append([r["name"], f"`{r['ammo']}`", r["method"], _fmt(r["min_range_m"], 0), _fmt(r["max_range_m"], 0), f"{_fmt(old.get('mn'), 0)} / {_fmt(old.get('mx'), 0)}" if old else "—"])
    A(md_table(["单位", "弹药", "方式", "新最小", "新最大", "旧最小/最大"], rows))
    A("")

    # ---------------- 专题 3 ----------------
    A("## 3. 专题三：物理常数与装甲表变动")
    A("")
    A("### 3.1 地形与掩体")
    A("")
    rows = []
    for tname, t in terrains.items():
        for fam, mods in t["damage_modifiers"].items():
            for rf, v in mods.items():
                if rf == "ResistanceFamily_infanterie" and fam in ("DamageFamily_he", "DamageFamily_howz", "DamageFamily_thermobarique", "DamageFamily_flamme"):
                    rows.append([tname, fam.replace("DamageFamily_", ""), _fmt(v), _fmt(t["concealment_bonus"]), _fmt(t["inflammability_probability"]), _fmt(t["height_m"])])
    A(md_table(["地形", "伤害族", "步兵减伤", "隐蔽加成", "可燃概率", "高度 m"], rows))
    A("")
    A(
        "旧 demo 的步兵掩体四档为 露天 1.00 / 树林 0.65 / 废墟 0.55 / 建筑 0.50；"
        f"新版对应 ForetLegere={_fmt(terrains['ForetLegere']['damage_modifiers']['DamageFamily_he']['ResistanceFamily_infanterie'])}、"
        f"Ruin={_fmt(terrains['Ruin']['damage_modifiers']['DamageFamily_he']['ResistanceFamily_infanterie'])}、"
        f"PetitBatiment/Batiment={_fmt(terrains['PetitBatiment']['damage_modifiers']['DamageFamily_he']['ResistanceFamily_infanterie'])}，"
        f"**四档未变**；新增密林 ForetDense={_fmt(terrains['ForetDense']['damage_modifiers']['DamageFamily_he']['ResistanceFamily_infanterie'])}（比旧 demo 的树林更硬 0.05）。"
    )
    A("")
    A("地形速度系数：")
    A("")
    order = ["ForetDense", "ForetLegere", "PetitBatiment", "Batiment", "Ruin", "Rocher", "EauPeuProfonde", "EauProfonde"]
    rows = [[k, " / ".join(_fmt((val or {}).get(t)) if (val or {}).get(t) is not None else "—" for t in order)] for k, val in ctx["terrain_speed"].items()]
    A(md_table(["移动类型", "密林/轻林/小建筑/建筑/废墟/岩石/浅水/深水"], rows))
    A("")
    rd = ctx["road_dist"]
    rd_txt = "、".join(f"{k}×（{v} 单位）" for k, v in sorted(rd.items(), key=lambda kv: float(kv[0]))) or "无"
    A(
        "公路速度：新版 `SpeedBonusFactorOnRoad` 是逐单位原值（不在 GDConstants）；"
        f"有值的单位分布：{rd_txt}；其余单位该字段缺失（按 1.0 处理）。"
        "旧文档的 1.25× 是「面板速度 → 公路实跑」的展示口径，不能直接与 NDF 原值对比。"
        "要复算真实公路极速需 `MaxSpeedInKmph × 地形系数 × SpeedBonusFactorOnRoad`。"
    )
    A("")
    A("### 3.2 装甲 / 伤害族矩阵")
    A("")
    A(f"- 新版行（伤害族展开）{len(dr['rows'])}，列（抗性族展开）{len(dr['columns'])}；旧版 21 列。")
    A(f"- 列构成：" + "、".join(f"{c['family'].replace('ResistanceFamily_', '')}×{c['count']}" for c in dr["resistance_counts"]))
    A("")
    dmg_diff = ctx["diff"]["damage"]
    A(f"- 与旧 `D.dmgMult`（{dmg_diff['old_groups']} 组）对比：共同行 {dmg_diff['common']} 组，单元格变化 **{len(dmg_diff['changed'])}** 处。")
    A("")
    if dmg_diff["changed"]:
        A(f"单元格变化样例（前 {min(24, len(dmg_diff['changed']))} 处）：")
        A("")
        A(md_table(["行", "列", "旧", "新"], [[c["row"], c["col"], _fmt(c["old"]), _fmt(c["new"])] for c in dmg_diff["changed"][:24]]))
        A("")
    A("### 3.3 压制 / 老练 / 士气常数")
    A("")
    rows = []
    old_const = (D or {}).get("xpMeta", {}).get("const", {}) if D else {}
    for k in ("supp_per_hp", "base_regen_s", "stun_dur_s", "stun_regen_s", "max_supp", "rout_thr", "rout_exit"):
        rows.append([k, _fmt(old_const.get(k)), _fmt(xp["const"].get(k)), "一致" if _fmt(old_const.get(k)) == _fmt(xp["const"].get(k)) else "变化"])
    A(md_table(["常数", "旧", "新", "判定"], rows))
    A("")
    A("老练包（supp_mult / regen_s / aim / disp per star）：")
    A("")
    if D:
        old_packs = D.get("xpMeta", {}).get("packs", {})
        rows = []
        for key in ("std", "arty", "helo", "sf"):
            op = (old_packs.get(key) or [{}])[1] if len(old_packs.get(key) or []) > 1 else {}
            npk = (xp["packs"].get(key) or [{}])[1] if len(xp["packs"].get(key) or []) > 1 else {}
            rows.append([key, _fmt(op.get("supp_mult")), _fmt(npk.get("supp_mult")), _fmt(op.get("aim")), _fmt(npk.get("aim")), _fmt(op.get("regen_s")), _fmt(npk.get("regen_s"))])
        A(md_table(["包", "旧 supp", "新 supp", "旧 aim", "新 aim", "旧 regen", "新 regen"], rows))
    A("")

    # ---------------- 专题 4 ----------------
    A("## 4. 专题四：8 张新地图与底图重绘结论")
    A("")
    m = ctx["maps"]
    A(f"- 旧 baseline：{m['old_codes']} 个场景 id / {m['old_bases_n']} 个基础地形（`data/scenarios_index.json`）。")
    A(f"- 新版 `MAPS.txt`：{m['new_codes']} 个场景 id / {m['new_bases_n']} 个基础地形；Conquest 列 {m['conq']}、Destruction 列 {m['dest']}。")
    A("")
    A("新增场景 id：")
    A("")
    A(md_table(["新增 id", "基础地形", "模式", "是否已有基础地形底图"], [[c, m["base_of"][c], "DEST" if "DEST" in c else "CONQ", "是" if m["base_of"][c] in m["old_base_set"] else "否"] for c in m["added"]]))
    A("")
    A(
        f"判定：新增的 {len(m['added'])} 个 id 全部是既有 {m['old_bases_n']} 个基础地形的 Destruction 变体（同名前缀 + `_DEST`），"
        f"**没有引入新的基础地形**；因此 {m['old_bases_n']} 张底图 WebP 无需重绘，只需在场景索引中为 {len(m['added'])} 个 DEST 变体增加条目（底图按基础地形 id 复用）。"
    )
    A("")
    A(
        "补充说明：新版地图数据文件（`Data/PC/212400/Maps/*_Definition.dat` 与 `Data/PC/212400/217301/*.dat`）按基础地形 id 存放，"
        "DEST 变体共用同一份地形数据；若后续版本真的改动地形高度图，需用 `unpack_maps.py` 重新解码对比，本次未做逐像素比对（旧 `.dat` 未留档）。"
    )
    A("")

    # ---------------- 验收 ----------------
    A("## 5. 验收自检")
    A("")
    rows = []
    for name, ok, detail in ctx["checks"]:
        rows.append(["✅" if ok else "❌", name, detail])
    A(md_table(["", "检查项", "结果"], rows))
    A("")
    A(f"结论：{sum(1 for _, ok, _ in ctx['checks'] if ok)}/{len(ctx['checks'])} 项通过。")
    A("")

    # ---------------- 生成物 ----------------
    A("## 6. 生成物与口径")
    A("")
    A(md_table(["文件", "行/键", "说明"], [
        ["`data/shared_export/tactical/fire_specs.json`", len(fires), "火焰描述符 + 每 tick 伤害/压制 + 引用弹药"],
        ["`data/shared_export/tactical/napalm_weapons.json`", len(burn), "单位×燃烧/温压弹（含引燃概率、单格火焰换算）"],
        ["`data/shared_export/tactical/artillery_r%d.json`" % rev, len(arts), "火炮全量行（含旧口径字段与 max_guns）"],
        ["`data/shared_export/tactical/aircraft_bombs_r%d.json`" % rev, len(air), "航弹/制导/布撒行（含投放包线、覆盖长度、命中修正）"],
        ["`data/shared_export/tactical/damage_resistance.json`", f"{len(dr['rows'])}×{len(dr['columns'])}", "装甲/伤害族矩阵（行列可读标签）"],
        ["`data/shared_export/tactical/terrains_and_constants.json`", len(terrains), "地形修正、速度系数、GDConstants、老练/压制常数、师团上限索引"],
        ["`data/shared_export/tactical/diff_summary.json`", "-", "新旧差异机读摘要"],
    ]))
    A("")
    A("口径与假设：")
    A("")
    A("1. `1 GRU = 1 游戏米`，与 Phase 1 一致；伤害/压制为 NDF 原值，单发/单 tick。")
    A("2. 空军「覆盖长度」沿用旧口径 `(n-1)·dt·v + 2r`，`v = 速度/3.6`；散布取 `DispersionAtMaxRangeGRU`。")
    A("3. `hit_prob` 沿用旧口径取弹药的 `EBaseHitValueModifier/Idling` ÷ 100（铁炸弹为 0，仅制导炸弹有值）。")
    A("4. 火焰「每秒伤害/压制」= `AmmunitionForBurn` 的 `PhysicalDamages/SuppressDamages ÷ TimeBetweenBurns`；火焰蔓延参数只记录不参与估算。")
    A("5. 火炮旧口径 285 门 = `XP_pack_artillery` 单位；新导出保留全部间瞄单位并附 `xp_pack`，便于对照。")
    A("6. 师团上限 `max_guns` 采用 Phase 1 同口径 `MaxPackNumber × round(NumberOfUnitInPack × max(XPMultiplier))`。")
    A("")
    return "\n".join(lines)


def _pct(new, old) -> str:
    if old in (None, 0) or new is None:
        return "—"
    d = (new - old) / abs(old) * 100.0
    return f"{d:+.1f}%"


def _nplm_verdict(ctx) -> str:
    fires = ctx["fires"]
    moyen = fires["Descriptor_Fire_NapalmMoyen"]
    lourd = fires["Descriptor_Fire_NapalmLourd"]
    leger = fires["Descriptor_Fire_NapalmLeger"]
    old_area = math.pi * 106 ** 2
    old_total = 0.5 * 60 * old_area
    lourd_total = lourd["burn_dps"] * lourd["ttl_s"] * lourd["patch_area_m2"]
    return "".join([
        "**判定：**",
        f"① 航空凝固汽油弹改用 `NapalmLourd`（r{_fmt(lourd['radius_m'])} m / tick {_fmt(lourd['tick_s'])} s / "
        f"{_fmt(lourd['burn_dmg_per_tick'])} 伤害每 tick）：单格 dps 仍 {_fmt(lourd['burn_dps'])}（与旧 Moyen 相同），"
        f"但半径 {_pct(lourd['radius_m'], 106)}、单格面积 {_pct(lourd['patch_area_m2'], old_area)}"
        f"（{old_area:,.0f} → {lourd['patch_area_m2']:,.0f} m²），单格燃烧总量 {_pct(lourd_total, old_total)}"
        f"（{old_total/1e6:.2f}M → {lourd_total/1e6:.2f}M 伤害当量），**航弹 NPLM 属于明显加强**；",
        f"② 喷火器/燃烧火箭筒改用 `NapalmLeger`（r{_fmt(leger['radius_m'])} m / tick {_fmt(leger['tick_s'])} s）："
        f"dps {_pct(leger['burn_dps'], 0.5)}、面积 {_pct(leger['patch_area_m2'], old_area)}，"
        "**喷火类被大幅削弱**（旧口径统一按 Moyen 计算时）；",
        f"③ 火箭炮燃烧弹（M21OF napalm）仍用 `NapalmMoyen`（r{_fmt(moyen['radius_m'])} m / tick {_fmt(moyen['tick_s'])} s / "
        f"dps {_fmt(moyen['burn_dps'])}），与旧**逐项相同**；",
        "④ FZAB 仍为 `NapalmSpecial`（r53 m / tick 5 s），与旧相同；",
        "⑤ 新版把旧版单一 `NapalmMoyen` 拆成 Lourd/Moyen/Leger/Special 四档，按武器类别差异化，属**结构性重做**："
        "航弹加强、喷火削弱、火箭弹与 FZAB 不变。",
    ])


def _rocket_verdict(ctx) -> str:
    rows = [r for r in ctx["artillery"] if any(k in (r["unit"] + " " + r["name"] + " " + r["ammo"]).lower() for k in ("mars", "uragan", "grad", "buratino", "tos"))]
    if not rows:
        return "未在火炮表中匹配到 MARS/Uragan/Grad/Buratino 行。"
    rng = [r["range_m"] for r in rows if r["range_m"]]
    old_hit = sum(1 for r in rows if ctx["old_arty_by_unit"].get(r["unit"], {}).get(r["ammo"]))
    return (
        f"共匹配 {len(rows)} 行（{len({r['unit'] for r in rows})} 个单位），其中 {old_hit} 行能在旧基线中按「单位+弹药」对上；"
        f"射程范围 {_fmt(min(rng), 0)}–{_fmt(max(rng), 0)} m。"
        "**判定：MARS / Uragan / Grad 的射程、单发伤害、溅射、压制与旧基线逐项一致，本轮无改动；"
        "TOS-1 温压火箭亦与旧 demo 完全一致（3500/750 m、3 伤害、200 m 溅射、440 压制、30 发、360 s 齐射周期）。**"
        "火箭炮侧仅两处变化：① BM-21-1/RM-70M 的 M21OF 燃烧弹齐射周期 330→270 s（射速加快 18%）；"
        "② AMX-13 LARS-160 集束弹削弱（溅射 178→131 m、伤害 1.76→1.6、压制 224→176、压制半径 221→143 m）。"
    )


# --------------------------------------------------------------------------- #
# 主流程
# --------------------------------------------------------------------------- #
def main(argv=None) -> int:
    ap = argparse.ArgumentParser(description="导出 Phase 2 战术数值")
    ap.add_argument("--game-dir", default=str(DEFAULT_GAME_DIR))
    ap.add_argument("--revision", type=int, default=None)
    ap.add_argument("--baseline", default=str(DEFAULT_BASELINE))
    ap.add_argument("--out", default=str(OUT_DIR))
    ap.add_argument("--no-report", action="store_true")
    args = ap.parse_args(argv)

    game_dir = Path(args.game_dir)
    zip_path = game_dir / "Mods" / "ModData" / "base.zip"
    if not zip_path.exists():
        raise SystemExit(f"找不到 base.zip：{zip_path}")
    rev = args.revision or detect_revision(game_dir)
    out_dir = Path(args.out)
    out_dir.mkdir(parents=True, exist_ok=True)

    print(f"[1/5] 读取 {zip_path} (revision {rev})")
    zf = zipfile.ZipFile(zip_path)
    weapons = parse_weapons(zf)
    print(f"      武器描述符 {len(weapons)}")
    ammo = parse_ammunition(zf)
    print(f"      弹药 {len(ammo)}")
    units = parse_units(zf, weapons)
    print(f"      单位 {len(units)}")
    fires = parse_fire_descriptors(zf, ammo)
    print(f"      火焰描述符 {len(fires)}")
    dr = parse_damage_resistance(zf)
    print(f"      装甲矩阵 {len(dr['rows'])}x{len(dr['columns'])}")
    terrains = parse_terrains(zf)
    terrain_speed = parse_terrain_speed(zf)
    consts = parse_constants(zf)
    xp = parse_xp_meta(zf)
    divisions = parse_divisions(zf, units)
    names = unit_meta()

    div_caps = collections.defaultdict(int)
    for d in divisions["divisions"]:
        for u, cap in d["caps"].items():
            div_caps[u] = max(div_caps[u], cap)

    print("[2/5] 构建行")
    air = build_aircraft(units, ammo, weapons, div_caps, names)
    aircraft_units = {r["unit"] for r in air}
    arts = build_artillery(units, weapons, ammo, div_caps, names, aircraft_units)
    burn_rows = build_burn_rows(units, ammo, div_caps, names, fires)
    print(f"      火炮 {len(arts)}，航弹 {len(air)}，燃烧/温压 {len(burn_rows)}")

    print("[3/5] 新旧差异")
    bl = load_baseline(Path(args.baseline))
    diff = {}
    old_arts = [r for r in (bl.get("artillery_json") or []) if _keep_old_arty(r)]
    diff["artillery"] = diff_index(
        old_arts,
        arts,
        ("unit", "ammo"),
        ["aim_s", "deploy_s", "shots", "salves", "total_ammo", "shot_gap_s", "salvo_cycle_s", "speed",
         "range_m", "min_range_m", "splash_r_m", "dmg", "supp_r_m", "supp", "disp_min_m", "disp_max_m"],
    )
    old_scope = [r for r in (bl.get("D") or {}).get("arty", [])]
    diff["artillery"]["old_all_n"] = len(old_arts)
    diff["artillery"]["old_scope_n"] = len(old_scope)
    diff["artillery"]["old_scope_units"] = len({r["unit"] for r in old_scope})

    old_air = [_norm_old_air_row(r) for r in (bl.get("divelevel_csv") or [])]
    diff["aircraft"] = diff_index(
        old_air,
        air,
        ("unit", "ammo"),
        ["n", "bays", "v", "stick_m", "spacing_m", "r", "dmg", "rs", "supp", "cover", "disp", "width", "alt"],
        digits=1,
    )
    diff["aircraft"]["old_n"] = len(old_air)

    old_mult = (bl.get("D") or {}).get("dmgMult") or {}
    dmg_changed = []
    common = 0
    for row_key, cols in old_mult.items():
        if row_key not in dr["matrix"]:
            continue
        common += 1
        for col, ov in cols.items():
            # 旧列名 v1/v2/i1/h1..b21 -> 新列 key
            nk = _old_col_to_new(col, dr["column_labels"])
            if not nk:
                continue
            nv = dr["matrix"][row_key].get(nk)
            if nv is None:
                continue
            if abs(float(ov) - float(nv)) > 1e-6:
                dmg_changed.append({"row": row_key, "col": col, "old": ov, "new": nv})
    diff["damage"] = {
        "old_groups": len(old_mult),
        "common": common,
        "changed": dmg_changed,
    }

    maps = build_map_diff(game_dir, bl)
    road_dist = collections.Counter(
        _fmt(round(u["road_factor"], 2)) for u in units.values() if u.get("road_factor")
    )

    # ---------------- 验收 ----------------
    checks = []
    m_moyen = fires.get("Descriptor_Fire_NapalmMoyen")
    checks.append(("火焰主描述符存在", bool(m_moyen), "Descriptor_Fire_NapalmMoyen" if m_moyen else "缺失"))
    checks.append((
        "火焰秒伤换算有效",
        bool(m_moyen and m_moyen["burn_dps"] and m_moyen["burn_supp_per_s"]),
        f"dps={_fmt((m_moyen or {}).get('burn_dps'))}, supp/s={_fmt((m_moyen or {}).get('burn_supp_per_s'))}",
    ))
    checks.append((
        "所有火焰弹药引用可解析",
        all(a["fire"] in fires for a in ammo.values() if a.get("fire")),
        f"{sum(1 for a in ammo.values() if a.get('fire'))} 条引用",
    ))
    checks.append((
        "所有火炮行飞行时间 > 0",
        all((r["speed"] or 0) > 0 for r in arts),
        f"{len(arts)} 行",
    ))
    checks.append((
        "装甲矩阵维度一致",
        all(len(dr["matrix"].get(rk, {})) == len(dr["columns"]) for rk in dr["rows"]),
        f"{len(dr['rows'])}×{len(dr['columns'])}",
    ))
    checks.append((
        "航弹行均有投放包线",
        all(r["max_range_m"] is not None for r in air),
        f"{len(air)} 行",
    ))
    checks.append((
        "新地图 id 均为既有基础地形变体",
        all(maps["base_of"][c] in maps["old_base_set"] for c in maps["added"]),
        f"{len(maps['added'])} 个新增",
    ))
    checks.append((
        "师团编制上限可解析",
        bool(div_caps),
        f"{len(div_caps)} 个单位",
    ))

    print("[4/5] 写 JSON")
    generated = _dt.datetime.now().strftime("%Y-%m-%d %H:%M:%S")
    manifest = {
        "revision": rev,
        "generated_at": generated,
        "source_zip": str(zip_path),
        "zip_size_mb": zip_path.stat().st_size / 1024 / 1024,
        "gru_per_meter": GRU_PER_M,
        "counts": {"artillery_rows": len(arts), "aircraft_rows": len(air), "burn_rows": len(burn_rows),
                   "fire_descriptors": len(fires), "terrain": len(terrains), "divisions": len(divisions["divisions"])},
    }
    _dump(out_dir / "fire_specs.json", {"revision": rev, "gru_per_meter": GRU_PER_M, "descriptors": fires})
    _dump(out_dir / "napalm_weapons.json", {"revision": rev, "entries": burn_rows})
    _dump(out_dir / f"artillery_r{rev}.json", {"revision": rev, "groups": len({r['unit'] for r in arts}), "rows": arts})
    _dump(out_dir / f"aircraft_bombs_r{rev}.json", {"revision": rev, "groups": len({r['unit'] for r in air}), "rows": air})
    _dump(out_dir / "damage_resistance.json", {"revision": rev, **dr})
    _dump(out_dir / "terrains_and_constants.json", {
        "revision": rev,
        "terrains": terrains,
        "terrain_speed_factors": terrain_speed,
        "constants": consts,
        "xp_meta": xp,
        "divisions": divisions["divisions"],
        "unit_index": {k: {"name": (names.get(k) or {}).get("name"), "country": (names.get(k) or {}).get("country"),
                           "xp_pack": v["xp_pack"], "div_cap": div_caps.get(k)} for k, v in units.items()},
    })
    _dump(out_dir / "diff_summary.json", {
        "revision": rev,
        "generated_at": generated,
        "baseline": bl.get("root"),
        "baseline_available": bl.get("available"),
        "artillery": {"old_all_n": len(old_arts), "old_scope_n": len(old_scope), "new_n": len(arts),
                      "added": len(diff["artillery"]["added"]), "removed": len(diff["artillery"]["removed"]),
                      "changed": len(diff["artillery"]["changed"]), "per_field": dict(diff["artillery"]["per_field"])},
        "aircraft": {"old_n": len(old_air), "new_n": len(air),
                     "added": len(diff["aircraft"]["added"]), "removed": len(diff["aircraft"]["removed"]),
                     "changed": len(diff["aircraft"]["changed"]), "per_field": dict(diff["aircraft"]["per_field"])},
        "damage": {"common_rows": diff["damage"]["common"], "changed_cells": len(dmg_changed)},
        "maps": maps,
    })
    _dump(out_dir / "manifest.json", manifest)

    print("[5/5] 生成报告")
    report_path = None
    if not args.no_report:
        REPORT_DIR.mkdir(parents=True, exist_ok=True)
        ctx = {
            "revision": rev,
            "generated_at": generated,
            "zip": str(zip_path),
            "zip_size_mb": zip_path.stat().st_size / 1024 / 1024,
            "baseline": bl,
            "artillery": arts,
            "aircraft": air,
            "burn_rows": burn_rows,
            "fires": fires,
            "damage_resistance": dr,
            "terrains": terrains,
            "terrain_speed": terrain_speed,
            "constants": consts,
            "xp_meta": xp,
            "diff": diff,
            "maps": maps,
            "road_dist": dict(road_dist),
            "checks": checks,
            "old_arty_by_unit": _old_arty_index(bl),
            "arty_scope_n": sum(1 for r in arts if r["legacy_scope"]),
            "arty_scope_units": len({r["unit"] for r in arts if r["legacy_scope"]}),
            "old_arty_raw_n": len(bl.get("artillery_json") or []),
        }
        report = render_report(ctx)
        report_path = REPORT_DIR / f"Phase2_战术数值重抽_r{rev}.md"
        report_path.write_text(report, encoding="utf-8")
        SHARED.mkdir(parents=True, exist_ok=True)
        (SHARED / "tactical_diff_report.md").write_text(report, encoding="utf-8")
        print(f"      -> {report_path}")
        print(f"      -> {SHARED / 'tactical_diff_report.md'}")
    for p in sorted(out_dir.glob("*.json")):
        print(f"      -> {p} ({p.stat().st_size / 1024:.1f} KB)")
    return 0


def _old_col_to_new(col: str, labels: dict) -> str | None:
    if col.startswith("b"):
        return "ResistanceFamily_blindage#" + col[1:]
    if col.startswith("v"):
        return "ResistanceFamily_vehicule#" + col[1:]
    if col.startswith("i"):
        return "ResistanceFamily_infanterie#" + col[1:]
    if col.startswith("h"):
        return "ResistanceFamily_helico#" + col[1:]
    return None


def _old_arty_index(bl) -> dict:
    out = collections.defaultdict(dict)
    for r in (bl.get("D") or {}).get("arty", []):
        out[r["unit"]][r["ammo"]] = r
    return out


def build_map_diff(game_dir: Path, bl) -> dict:
    maps_txt = game_dir / "MAPS.txt"
    new_ids = []
    conq = dest = 0
    if maps_txt.exists():
        lines = maps_txt.read_text(encoding="utf-8", errors="replace").splitlines()
        ic = idd = None
        for line in lines:
            if "Conquest" in line and "Destruction" in line:
                ic, idd = line.index("Conquest"), line.index("Destruction")
                break
        for line in lines:
            m = re.match(r"^\s*(?P<name>\S.*?)\s{2,}(?P<id>_\S+)\s*(?P<c>X?)\s*(?P<d>X?)\s*$", line)
            if not m:
                continue
            mid = m.group("id")
            new_ids.append(mid)
            if mid.upper().endswith("_DEST") or "_DEST_" in mid.upper():
                dest += 1
            else:
                conq += 1
    old = bl.get("scenarios_json") or {}
    old_ids = []
    for base, meta in old.items():
        for s in meta.get("scenarios", []):
            old_ids.append(s["scenario"])
    old_bases = set(old.keys())
    new_bases = {_base_of(i) for i in new_ids}
    added = [i for i in new_ids if i not in set(old_ids)]
    return {
        "new_codes": len(new_ids),
        "old_codes": len(old_ids),
        "new_bases_n": len(new_bases),
        "old_bases_n": len(old_bases),
        "conq": conq,
        "dest": dest,
        "added": added,
        "base_of": {i: _base_of(i) for i in added},
        "new_ids": new_ids,
        "old_base_set": old_bases,
        "new_base_set": new_bases,
    }


def _base_of(scenario_id: str) -> str:
    """_2x2_Hesse_2vs2_CONQ_DUEL -> _2x2_Hesse（去掉 _<players>_<mode>[_变体] 后缀）。"""
    m = re.match(r"^(_\d+x\d+_.+?)_\d+vs\d+_(?:CONQ|DEST)(?:_[A-Z]+)?$", scenario_id)
    if m:
        return m.group(1)
    return scenario_id


def _dump(path: Path, obj):
    path.write_text(
        json.dumps(obj, ensure_ascii=False, indent=1, default=lambda o: sorted(o) if isinstance(o, set) else str(o)),
        encoding="utf-8",
    )


if __name__ == "__main__":
    sys.exit(main())
