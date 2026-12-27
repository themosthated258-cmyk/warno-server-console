#!/usr/bin/env python3
"""对比旧版 warno-data 仓库与新发布包，生成零隐私泄露的 GitHub 更新日志（Markdown + JSON + CHANGELOG.md）。"""

from __future__ import annotations

import argparse
import hashlib
import json
import sys
from datetime import datetime, timezone
from pathlib import Path
from typing import Any


def load_json(path: Path) -> Any:
    if not path.is_file():
        return None
    try:
        return json.loads(path.read_text(encoding="utf-8"))
    except Exception:
        return None


def sha256_file(path: Path) -> str:
    h = hashlib.sha256()
    with path.open("rb") as f:
        for chunk in iter(lambda: f.read(65536), b""):
            h.update(chunk)
    return h.hexdigest()


def collect_tracked_hashes(root: Path) -> dict[str, str]:
    """收集业务数据文件哈希（排除 .git、文档元数据与只增不删的 tactical/history/ 归档）。"""
    out: dict[str, str] = {}
    if not root.is_dir():
        return out
    for sub in ("meta", "data", "images", "tactical", "shared_export"):
        base = root / sub
        if not base.is_dir():
            continue
        for p in sorted(base.rglob("*")):
            if p.is_file():
                rel = p.relative_to(root).as_posix()
                if rel.startswith("tactical/history/"):
                    continue
                out[rel] = sha256_file(p)
    return out


def strip_cost_deep(obj: Any) -> Any:
    """递归剔除所有大小写变体的 cost 键，确保历史与差异档案绝对零 cost 字段。"""
    if isinstance(obj, list):
        return [strip_cost_deep(item) for item in obj]
    if isinstance(obj, dict):
        return {
            k: strip_cost_deep(v)
            for k, v in obj.items()
            if not (isinstance(k, str) and k.lower() == "cost")
        }
    return obj


def _values_equal(a: Any, b: Any) -> bool:
    if type(a) is bool or type(b) is bool:
        return a is b
    if isinstance(a, (int, float)) and isinstance(b, (int, float)):
        return abs(float(a) - float(b)) <= 1e-9
    return a == b


def _diff_keyed_rows(
    old_map: dict[str, dict[str, Any]],
    new_map: dict[str, dict[str, Any]],
    *,
    ignore_fields: set[str],
    max_items: int = 300,
) -> dict[str, Any]:
    old_keys = set(old_map.keys())
    new_keys = set(new_map.keys())
    added_all: list[dict[str, Any]] = []
    removed_all: list[dict[str, Any]] = []
    changed_all: list[dict[str, Any]] = []
    per_field: dict[str, int] = {}

    for k in sorted(new_keys - old_keys):
        row = new_map[k]
        item: dict[str, Any] = {"name": str(row.get("name") or row.get("unit") or k)}
        for meta_k in ("unit", "ammo", "country"):
            if row.get(meta_k) not in (None, ""):
                item[meta_k] = row[meta_k]
        added_all.append(item)

    for k in sorted(old_keys - new_keys):
        row = old_map[k]
        item = {"name": str(row.get("name") or row.get("unit") or k)}
        for meta_k in ("unit", "ammo", "country"):
            if row.get(meta_k) not in (None, ""):
                item[meta_k] = row[meta_k]
        removed_all.append(item)

    for k in sorted(old_keys & new_keys):
        o = old_map[k]
        n = new_map[k]
        fields: list[dict[str, Any]] = []
        all_f = sorted(set(o.keys()) | set(n.keys()))
        for f in all_f:
            if f.lower() == "cost" or f in ignore_fields:
                continue
            ov = o.get(f)
            nv = n.get(f)
            if not _values_equal(ov, nv):
                fields.append({"field": f, "old": ov, "new": nv})
                per_field[f] = per_field.get(f, 0) + 1
        if fields:
            entry: dict[str, Any] = {
                "name": str(n.get("name") or o.get("name") or n.get("unit") or k),
                "fields": fields,
            }
            for meta_k in ("unit", "ammo", "country"):
                val = n.get(meta_k) if n.get(meta_k) not in (None, "") else o.get(meta_k)
                if val not in (None, ""):
                    entry[meta_k] = val
            changed_all.append(entry)

    truncated = (
        len(added_all) > max_items
        or len(removed_all) > max_items
        or len(changed_all) > max_items
    )
    return {
        "added_count": len(added_all),
        "removed_count": len(removed_all),
        "changed_count": len(changed_all),
        "added": added_all[:max_items],
        "removed": removed_all[:max_items],
        "changed": changed_all[:max_items],
        "per_field": per_field,
        "truncated": truncated,
    }


def _index_weapon_rows(raw: Any, list_key: str) -> dict[str, dict[str, Any]]:
    rows = raw.get(list_key) if isinstance(raw, dict) else None
    if not isinstance(rows, list):
        return {}
    out: dict[str, dict[str, Any]] = {}
    for row in rows:
        if not isinstance(row, dict):
            continue
        unit = str(row.get("unit") or "")
        ammo = str(row.get("ammo") or "")
        if not unit and not ammo:
            continue
        key = f"{unit}||{ammo}"
        flat: dict[str, Any] = {}
        for k, v in row.items():
            if isinstance(k, str) and k.lower() == "cost":
                continue
            if k == "burn" and isinstance(v, dict):
                for bk, bv in v.items():
                    if isinstance(bk, str) and bk.lower() != "cost":
                        flat[f"burn_{bk}"] = bv
            else:
                flat[k] = v
        out[key] = flat
    return out


def _index_targets(raw: Any) -> dict[str, dict[str, Any]]:
    """把 targets.json 的 14 元组展开为具名字段（严格无 cost，字段名对齐工具箱中文表）。"""
    if not isinstance(raw, list):
        return {}
    out: dict[str, dict[str, Any]] = {}
    for row in raw:
        if not isinstance(row, list) or len(row) < 6:
            continue
        unit = str(row[0] or "")
        if not unit:
            continue
        name = str(row[4] or unit)
        rec: dict[str, Any] = {
            "unit": unit,
            "name": name,
            "hp": row[1],
            "arm_top": row[2],
            "factory": row[3],
            "country": row[5],
        }
        if len(row) > 7:
            rec["arm_front"] = row[7]
        if len(row) > 8:
            rec["arm_side"] = row[8]
        if len(row) > 9:
            rec["arm_rear"] = row[9]
        if len(row) > 10:
            rec["base_vet"] = row[10]
        if len(row) > 11:
            rec["xp_pack"] = row[11]
        if len(row) > 12:
            rec["stun_thr"] = row[12]
        if len(row) > 13:
            rec["traits"] = row[13]
        out[unit] = rec
    return out


def _index_mobility(raw: Any, name_lookup: dict[str, str]) -> dict[str, dict[str, Any]]:
    if not isinstance(raw, dict):
        return {}
    out: dict[str, dict[str, Any]] = {}
    for unit, rec in raw.items():
        if not isinstance(rec, dict):
            continue
        item = {k: v for k, v in rec.items() if not (isinstance(k, str) and k.lower() == "cost")}
        item["unit"] = str(unit)
        item["name"] = name_lookup.get(str(unit), str(unit))
        out[str(unit)] = item
    return out


def _index_fires(raw: Any) -> dict[str, dict[str, Any]]:
    descs = raw.get("descriptors") if isinstance(raw, dict) else None
    if not isinstance(descs, dict):
        return {}
    out: dict[str, dict[str, Any]] = {}
    for k, rec in descs.items():
        if not isinstance(rec, dict):
            continue
        item = {
            fk: fv
            for fk, fv in rec.items()
            if fk != "ammo_users" and not (isinstance(fk, str) and fk.lower() == "cost")
        }
        item["name"] = str(rec.get("short") or rec.get("name") or k)
        item["unit"] = str(k)
        out[str(k)] = item
    return out


def _diff_damage_matrix(old_raw: Any, new_raw: Any, max_items: int = 300) -> dict[str, Any]:
    old_m = old_raw.get("matrix") if isinstance(old_raw, dict) else None
    new_m = new_raw.get("matrix") if isinstance(new_raw, dict) else None
    if not isinstance(old_m, dict):
        old_m = {}
    if not isinstance(new_m, dict):
        new_m = {}

    old_rows = set(old_m.keys())
    new_rows = set(new_m.keys())
    rows_added = sorted(new_rows - old_rows)
    rows_removed = sorted(old_rows - new_rows)
    changed_entries: list[dict[str, Any]] = []
    changed_cells = 0

    for r in sorted(old_rows & new_rows):
        orow = old_m.get(r) if isinstance(old_m.get(r), dict) else {}
        nrow = new_m.get(r) if isinstance(new_m.get(r), dict) else {}
        fields: list[dict[str, Any]] = []
        for col in sorted(set(orow.keys()) | set(nrow.keys())):
            ov = orow.get(col)
            nv = nrow.get(col)
            if not _values_equal(ov, nv):
                fields.append({"field": col, "old": ov, "new": nv})
                changed_cells += 1
        if fields:
            changed_entries.append({"name": r, "fields": fields[:40]})

    truncated = (
        len(rows_added) > max_items
        or len(rows_removed) > max_items
        or len(changed_entries) > max_items
    )
    return {
        "added_count": len(rows_added),
        "removed_count": len(rows_removed),
        "changed_count": len(changed_entries),
        "changed_cells": changed_cells,
        "added": rows_added[:max_items],
        "removed": rows_removed[:max_items],
        "changed": changed_entries[:max_items],
        "truncated": truncated,
    }


def _empty_tactical_section() -> dict[str, Any]:
    return {
        "added_count": 0,
        "removed_count": 0,
        "changed_count": 0,
        "added": [],
        "removed": [],
        "changed": [],
        "per_field": {},
        "truncated": False,
    }


def compute_tactical_diff(
    old_dir: Path,
    new_dir: Path,
    *,
    now_iso: str,
    old_rev: int | None,
    new_rev: int,
) -> tuple[dict[str, Any], dict[str, int]]:
    """计算 7 大战术板块跨版本结构化差异（严格递归剔除全部 cost 字段）。"""
    new_tac = new_dir / "tactical"
    old_tac = old_dir / "tactical"

    new_arty_raw = load_json(new_tac / "artillery.json")
    new_air_raw = load_json(new_tac / "aircraft_bombs.json")
    new_mob_raw = load_json(new_tac / "arty_mobility.json")
    new_tgt_raw = load_json(new_tac / "targets.json")
    new_dmg_raw = load_json(new_tac / "damage_resistance.json")
    new_fire_raw = load_json(new_tac / "fire_specs.json")
    new_burn_raw = load_json(new_tac / "napalm_weapons.json")

    new_arty = _index_weapon_rows(new_arty_raw, "rows")
    new_air = _index_weapon_rows(new_air_raw, "rows")
    new_tgt = _index_targets(new_tgt_raw)

    name_lookup: dict[str, str] = {}
    for k, rec in new_tgt.items():
        if rec.get("name"):
            name_lookup[k] = str(rec["name"])
    for rec in new_arty.values():
        u = str(rec.get("unit") or "")
        if u and rec.get("name"):
            name_lookup[u] = str(rec["name"])

    new_mob = _index_mobility(new_mob_raw, name_lookup)
    new_fires = _index_fires(new_fire_raw)
    new_burn = _index_weapon_rows(new_burn_raw, "entries")

    counts = {
        "artillery": len(new_arty_raw.get("rows", [])) if isinstance(new_arty_raw, dict) else 0,
        "aircraft": len(new_air_raw.get("rows", [])) if isinstance(new_air_raw, dict) else 0,
        "arty_mobility": len(new_mob_raw) if isinstance(new_mob_raw, dict) else 0,
        "targets": len(new_tgt_raw) if isinstance(new_tgt_raw, list) else 0,
    }

    has_old_tactical = (old_tac / "manifest.json").is_file()
    prev_revision = old_rev if (has_old_tactical and old_rev and old_rev != new_rev) else None

    if has_old_tactical:
        old_arty = _index_weapon_rows(load_json(old_tac / "artillery.json"), "rows")
        old_air = _index_weapon_rows(load_json(old_tac / "aircraft_bombs.json"), "rows")
        old_tgt = _index_targets(load_json(old_tac / "targets.json"))
        old_lookup = dict(name_lookup)
        for k, rec in old_tgt.items():
            old_lookup.setdefault(k, str(rec.get("name") or k))
        for rec in old_arty.values():
            u = str(rec.get("unit") or "")
            if u and rec.get("name"):
                old_lookup.setdefault(u, str(rec["name"]))
        old_mob = _index_mobility(load_json(old_tac / "arty_mobility.json"), old_lookup)
        old_dmg = load_json(old_tac / "damage_resistance.json")
        old_fires = _index_fires(load_json(old_tac / "fire_specs.json"))
        old_burn = _index_weapon_rows(load_json(old_tac / "napalm_weapons.json"), "entries")

        sec_arty = _diff_keyed_rows(old_arty, new_arty, ignore_fields={"unit", "ammo", "weapon", "cost"})
        sec_air = _diff_keyed_rows(old_air, new_air, ignore_fields={"unit", "ammo", "cost"})
        sec_mob = _diff_keyed_rows(old_mob, new_mob, ignore_fields={"unit", "name", "cost"})
        sec_tgt = _diff_keyed_rows(old_tgt, new_tgt, ignore_fields={"unit", "cost"})
        sec_dmg = _diff_damage_matrix(old_dmg, new_dmg_raw)
        sec_fires = _diff_keyed_rows(old_fires, new_fires, ignore_fields={"unit", "name", "cost"})
        sec_burn = _diff_keyed_rows(old_burn, new_burn, ignore_fields={"unit", "ammo", "cost"})
    else:
        sec_arty = _empty_tactical_section()
        sec_air = _empty_tactical_section()
        sec_mob = _empty_tactical_section()
        sec_tgt = _empty_tactical_section()
        sec_dmg = {
            "added_count": 0,
            "removed_count": 0,
            "changed_count": 0,
            "changed_cells": 0,
            "added": [],
            "removed": [],
            "changed": [],
            "truncated": False,
        }
        sec_fires = _empty_tactical_section()
        sec_burn = _empty_tactical_section()

    sections = {
        "artillery": sec_arty,
        "aircraft": sec_air,
        "arty_mobility": sec_mob,
        "targets": sec_tgt,
        "damage": sec_dmg,
        "fires": sec_fires,
        "burn_weapons": sec_burn,
    }
    has_changes = any(
        (s.get("added_count", 0) or s.get("removed_count", 0) or s.get("changed_count", 0))
        for s in sections.values()
    )

    summary_parts: list[str] = []
    for key, label in [
        ("artillery", "火炮"),
        ("aircraft", "空军"),
        ("arty_mobility", "机动"),
        ("targets", "目标"),
        ("damage", "抗性"),
        ("fires", "火焰"),
        ("burn_weapons", "燃烧"),
    ]:
        s = sections[key]
        a, r, c = s.get("added_count", 0), s.get("removed_count", 0), s.get("changed_count", 0)
        if a or r or c:
            toks = []
            if a:
                toks.append(f"+{a}")
            if r:
                toks.append(f"-{r}")
            if c:
                toks.append(f"改{c}")
            summary_parts.append(f"{label}{' '.join(toks)}")

    if summary_parts:
        summary_text = " · ".join(summary_parts)
    elif prev_revision:
        summary_text = f"r{prev_revision} → r{new_rev} 战术数值无实质变动"
    else:
        summary_text = "初始全量基线（8/8 战术数据全量覆盖）"

    diff_obj = strip_cost_deep(
        {
            "revision": new_rev,
            "prev_revision": prev_revision,
            "generated_at": now_iso,
            "has_changes": has_changes,
            "summary": summary_text,
            "counts": counts,
            **sections,
        }
    )
    return diff_obj, counts


def write_tactical_history(
    *,
    old_dir: Path,
    out_history_dir: Path,
    diff_obj: dict[str, Any],
    counts: dict[str, int],
    now_iso: str,
) -> tuple[bool, dict[str, Any]]:
    """保留旧 tactical/history/，写入 r<rev>.json 并更新倒序 index.json（严格零 cost）。返回 (是否变动, 最终差异对象)。"""
    out_history_dir.mkdir(parents=True, exist_ok=True)
    old_history_dir = old_dir / "tactical" / "history"
    old_index_path = old_history_dir / "index.json"
    history_missing_in_old = not old_index_path.is_file()

    # 1. 完整保留旧仓库已有历史归档文件
    if old_history_dir.is_dir():
        for p in sorted(old_history_dir.glob("*.json")):
            if p.is_file():
                dst = out_history_dir / p.name
                if p.name != "index.json":
                    existing_data = load_json(p)
                    if existing_data is not None:
                        cleaned = strip_cost_deep(existing_data)
                        dst.write_text(
                            json.dumps(cleaned, ensure_ascii=False, indent=2) + "\n",
                            encoding="utf-8",
                            newline="\n",
                        )

    rev = int(diff_obj.get("revision") or 0)
    if rev <= 0:
        return False, diff_obj

    rev_filename = f"r{rev}.json"
    rev_path = out_history_dir / rev_filename

    # 2. 若同 revision 已有历史档案，且本次为同版重跑无新增实质差异，原样保留（含原时间戳与跨版明细，保持幂等）
    existing_rev_data = load_json(rev_path) if rev_path.is_file() else None
    preserve_existing_rev = (
        isinstance(existing_rev_data, dict)
        and diff_obj.get("prev_revision") is None
        and not diff_obj.get("has_changes")
    )

    if preserve_existing_rev:
        final_rev_obj = strip_cost_deep(existing_rev_data)
    else:
        final_rev_obj = strip_cost_deep(diff_obj)
        rev_path.write_text(
            json.dumps(final_rev_obj, ensure_ascii=False, indent=2) + "\n",
            encoding="utf-8",
            newline="\n",
        )

    # 3. 合并并按 revision 从新到旧更新 index.json
    old_idx = load_json(old_index_path) if old_index_path.is_file() else None
    revs_by_num: dict[int, dict[str, Any]] = {}
    if isinstance(old_idx, dict) and isinstance(old_idx.get("revisions"), list):
        for entry in old_idx["revisions"]:
            if isinstance(entry, dict) and entry.get("revision"):
                r_int = int(entry["revision"])
                revs_by_num[r_int] = strip_cost_deep(entry)

    prev_entry = revs_by_num.get(rev)
    if preserve_existing_rev and isinstance(prev_entry, dict):
        new_entry = dict(prev_entry)
        new_entry["counts"] = counts
        new_entry["file"] = rev_filename
    else:
        new_entry = {
            "revision": rev,
            "prev_revision": final_rev_obj.get("prev_revision"),
            "generated_at": str(final_rev_obj.get("generated_at") or now_iso),
            "summary": str(final_rev_obj.get("summary") or f"r{rev} 战术数据快照"),
            "counts": counts,
            "file": rev_filename,
        }

    revs_by_num[rev] = strip_cost_deep(new_entry)
    sorted_revs = [revs_by_num[r] for r in sorted(revs_by_num.keys(), reverse=True)]
    latest_rev = sorted_revs[0]["revision"] if sorted_revs else rev
    index_obj = strip_cost_deep(
        {
            "latest": latest_rev,
            "revisions": sorted_revs,
        }
    )
    (out_history_dir / "index.json").write_text(
        json.dumps(index_obj, ensure_ascii=False, indent=2) + "\n",
        encoding="utf-8",
        newline="\n",
    )
    return (
        history_missing_in_old or (not preserve_existing_rev and bool(diff_obj.get("has_changes"))),
        final_rev_obj,
    )


def diff_divisions(old_dir: Path, new_dir: Path) -> dict[str, Any]:
    old_meta = load_json(old_dir / "meta" / "divisions_meta.json") or {}
    new_meta = load_json(new_dir / "meta" / "divisions_meta.json") or {}
    old_packs = load_json(old_dir / "meta" / "div_packs.json") or {}
    new_packs = load_json(new_dir / "meta" / "div_packs.json") or {}

    def label(did: str, meta_map: dict, pack_map: dict) -> str:
        p = pack_map.get(did) if isinstance(pack_map, dict) else None
        m = meta_map.get(did) if isinstance(meta_map, dict) else None
        zh = (p or {}).get("zh") or (m or {}).get("zh") or ""
        en = (p or {}).get("name") or (m or {}).get("name") or ""
        if zh and en and zh != en:
            return f"{zh} / {en} (#{did})"
        return f"{zh or en or did} (#{did})"

    old_ids = set(old_meta.keys()) if isinstance(old_meta, dict) else set()
    new_ids = set(new_meta.keys()) if isinstance(new_meta, dict) else set()
    added = [label(d, new_meta, new_packs) for d in sorted(new_ids - old_ids, key=lambda x: (len(x), x))]
    removed = [label(d, old_meta, old_packs) for d in sorted(old_ids - new_ids, key=lambda x: (len(x), x))]
    renamed = []
    for d in sorted(old_ids & new_ids, key=lambda x: (len(x), x)):
        o = label(d, old_meta, old_packs)
        n = label(d, new_meta, new_packs)
        if o != n:
            renamed.append(f"{o} → {n}")

    return {
        "old_total": len(old_ids),
        "new_total": len(new_ids),
        "playable_new": len(new_packs) if isinstance(new_packs, dict) else 0,
        "added": added,
        "removed": removed,
        "renamed": renamed,
    }


def diff_units(old_dir: Path, new_dir: Path) -> dict[str, Any]:
    old_names = load_json(old_dir / "meta" / "unit_names.json") or {}
    new_names = load_json(new_dir / "meta" / "unit_names.json") or {}
    old_prices = load_json(old_dir / "meta" / "unit_prices.json") or {}
    new_prices = load_json(new_dir / "meta" / "unit_prices.json") or {}

    def uname(uid: str, nmap: dict) -> str:
        v = nmap.get(uid)
        if isinstance(v, dict):
            zh = v.get("zh") or ""
            en = v.get("en") or v.get("name") or ""
            return f"{zh} ({en})" if zh and en and zh != en else (zh or en or f"#{uid}")
        return str(v or f"#{uid}")

    old_ids = set(old_names.keys()) if isinstance(old_names, dict) else set()
    new_ids = set(new_names.keys()) if isinstance(new_names, dict) else set()
    added = [f"{uname(u, new_names)} (#{u})" for u in sorted(new_ids - old_ids, key=lambda x: (len(x), x))]
    removed = [f"{uname(u, old_names)} (#{u})" for u in sorted(old_ids - new_ids, key=lambda x: (len(x), x))]
    renamed = []
    price_changes = []
    for u in sorted(old_ids & new_ids, key=lambda x: (len(x), x)):
        on, nn = uname(u, old_names), uname(u, new_names)
        if on != nn:
            renamed.append(f"{on} → {nn} (#{u})")
        op = old_prices.get(u) if isinstance(old_prices, dict) else None
        np_ = new_prices.get(u) if isinstance(new_prices, dict) else None
        if isinstance(op, (int, float)) and isinstance(np_, (int, float)) and op != np_:
            delta = int(np_ - op)
            sign = "+" if delta > 0 else ""
            price_changes.append(f"{nn} (#{u}): {int(op)} → {int(np_)} ({sign}{delta})")

    return {
        "old_total": len(old_ids),
        "new_total": len(new_ids),
        "added": added,
        "removed": removed,
        "renamed": renamed,
        "price_changes": price_changes,
    }


def diff_maps(old_dir: Path, new_dir: Path) -> dict[str, Any]:
    def load_map_dict(d: Path) -> dict[str, str]:
        raw = load_json(d / "meta" / "maps.json")
        res: dict[str, str] = {}
        if isinstance(raw, list):
            for item in raw:
                if isinstance(item, dict) and item.get("code"):
                    code = str(item["code"])
                    zh = str(item.get("zh") or "").strip()
                    en = str(item.get("name") or "").strip()
                    res[code] = f"{zh} / {en}" if zh and en and zh != en else (zh or en or code)
        elif isinstance(raw, dict):
            for k, v in raw.items():
                if isinstance(v, dict):
                    res[str(k)] = str(v.get("zh") or v.get("name") or k)
                else:
                    res[str(k)] = str(v)
        return res

    om = load_map_dict(old_dir)
    nm = load_map_dict(new_dir)
    added = [f"{nm[k]} (`{k}`)" for k in sorted(set(nm) - set(om))]
    removed = [f"{om[k]} (`{k}`)" for k in sorted(set(om) - set(nm))]
    renamed = [f"`{k}`: {om[k]} → {nm[k]}" for k in sorted(set(om) & set(nm)) if om[k] != nm[k]]
    return {
        "old_total": len(om),
        "new_total": len(nm),
        "added": added,
        "removed": removed,
        "renamed": renamed,
    }


def summarize_tactical(old_dir: Path, new_dir: Path, computed_diff: dict[str, Any] | None = None) -> dict[str, Any]:
    old_tm = load_json(old_dir / "tactical" / "manifest.json")
    new_tm = load_json(new_dir / "tactical" / "manifest.json")
    diff_sum = computed_diff if isinstance(computed_diff, dict) else (load_json(new_dir / "tactical" / "diff_summary.json") or {})
    return {
        "present": new_tm is not None,
        "first_publish": old_tm is None and new_tm is not None,
        "old_revision": (old_tm or {}).get("revision"),
        "new_revision": (new_tm or {}).get("revision"),
        "counts": (new_tm or {}).get("counts") or {},
        "has_tactical_changes": bool(diff_sum.get("has_changes", False)),
        "diff_summary": diff_sum,
    }


def format_list_preview(items: list[str], limit: int = 20) -> list[str]:
    lines = [f"  - {item}" for item in items[:limit]]
    if len(items) > limit:
        lines.append(f"  - ... 等共 {len(items)} 项")
    return lines


def build_release_markdown(
    *,
    now_iso: str,
    old_ver: str,
    new_ver: str,
    old_rev: int,
    new_rev: int,
    file_diff: dict[str, list[str]],
    img_diff: dict[str, int],
    divs: dict[str, Any],
    units: dict[str, Any],
    maps: dict[str, Any],
    tactical: dict[str, Any],
) -> tuple[str, str]:
    added_n = len(file_diff["added"])
    mod_n = len(file_diff["modified"])
    rem_n = len(file_diff["removed"])

    highlights: list[str] = []
    if old_rev and new_rev and old_rev != new_rev:
        highlights.append(f"游戏版本 r{old_rev} → r{new_rev}")
    if units["added"] or units["removed"] or units["price_changes"]:
        highlights.append(
            f"单位 +{len(units['added'])}/-{len(units['removed'])}/调价 {len(units['price_changes'])}"
        )
    if divs["added"] or divs["removed"]:
        highlights.append(f"师团 +{len(divs['added'])}/-{len(divs['removed'])}")
    if maps["added"] or maps["removed"]:
        highlights.append(f"地图 +{len(maps['added'])}/-{len(maps['removed'])}")
    if img_diff["added"] or img_diff["modified"] or img_diff["removed"]:
        highlights.append(
            f"图库 +{img_diff['added']}/改{img_diff['modified']}/删{img_diff['removed']}"
        )
    if tactical["first_publish"]:
        highlights.append("首次上线战术工具箱全套数值（tactical/ + shared_export/）")
    elif tactical["has_tactical_changes"]:
        highlights.append("战术工具箱数值已更新")
    elif any(
        p.startswith("tactical/")
        for p in (file_diff["added"] + file_diff["modified"])
    ):
        highlights.append("战术工具箱数值已更新")
    if not highlights:
        highlights.append(f"数据文件同步（+{added_n} / 改 {mod_n} / 删 {rem_n}）")

    headline = " · ".join(highlights)

    md: list[str] = [
        f"## `r{new_rev}` (`{new_ver}`) — {now_iso[:10]}",
        "",
        f"- **发布时间 (UTC)**：`{now_iso}`",
        f"- **数据版本**：`{old_ver or '初始'}` → `{new_ver}`（Revision `r{old_rev or new_rev}` → `r{new_rev}`）",
        f"- **本次摘要**：{headline}",
        f"- **文件变动**：新增 `{added_n}` / 修改 `{mod_n}` / 移除 `{rem_n}`",
        "",
        "### 1. WARNO 控制台数据变动",
        f"- **总量**：单位 `{units['new_total']}` · 师团 `{divs['new_total']}`（可玩 `{divs['playable_new']}`）· 地图 `{maps['new_total']}`",
        f"- **师团**：新增 `{len(divs['added'])}` / 移除 `{len(divs['removed'])}` / 改名 `{len(divs['renamed'])}`",
        f"- **单位**：新增 `{len(units['added'])}` / 移除 `{len(units['removed'])}` / 改名 `{len(units['renamed'])}` / 价格变动 `{len(units['price_changes'])}`",
        f"- **地图**：新增 `{len(maps['added'])}` / 移除 `{len(maps['removed'])}` / 改名 `{len(maps['renamed'])}`",
        f"- **WebP 图库**：新增 `{img_diff['added']}` / 修改 `{img_diff['modified']}` / 移除 `{img_diff['removed']}`",
    ]

    for title, lst in [
        ("新增师团", divs["added"]),
        ("移除师团", divs["removed"]),
        ("改名师团", divs["renamed"]),
        ("新增单位", units["added"]),
        ("移除单位", units["removed"]),
        ("单位调价", units["price_changes"]),
        ("新增地图", maps["added"]),
        ("移除地图", maps["removed"]),
    ]:
        if lst:
            md.append(f"- **{title}**：")
            md.extend(format_list_preview(lst, 20))

    md.append("")
    md.append("### 2. WARNO 战术工具箱数据变动")
    if tactical["present"]:
        cnts = tactical["counts"]
        cnt_parts = [
            f"火炮 `{cnts.get('artillery_rows', '-')}`",
            f"航弹 `{cnts.get('aircraft_rows', '-')}`",
            f"燃烧/温压 `{cnts.get('burn_rows', '-')}`",
            f"火焰 `{cnts.get('fire_descriptors', '-')}`",
            f"地形 `{cnts.get('terrain', '-')}`",
        ]
        if "divisions" in cnts:
            cnt_parts.append(f"师团 `{cnts['divisions']}`")
        if "arty_mobility_units" in cnts:
            cnt_parts.append(f"火炮机动 `{cnts['arty_mobility_units']}`")
        if "targets_count" in cnts:
            cnt_parts.append(f"地面目标 `{cnts['targets_count']}`")
        cnt_text = " · ".join(cnt_parts)
        if tactical["first_publish"]:
            md.append("- **状态**：首次同步至 `warno-data` 仓库（`tactical/` 与 `shared_export/` 目录）")
        else:
            md.append(
                f"- **状态**：Revision `r{tactical['new_revision']}`（数值实质变动：`{'是' if tactical['has_tactical_changes'] else '否'}`）"
            )
        md.append(f"- **覆盖规模**：{cnt_text}")
        ds = tactical["diff_summary"]
        for key, label in [
            ("artillery", "火炮"),
            ("aircraft", "航弹/空军"),
            ("arty_mobility", "火炮机动"),
            ("targets", "地面目标"),
            ("damage", "伤害抗性矩阵"),
            ("fires", "火焰描述符"),
            ("burn_weapons", "燃烧/温压"),
        ]:
            sec = ds.get(key)
            if isinstance(sec, dict):
                a = sec.get("added_count", len(sec.get("added", [])))
                r = sec.get("removed_count", len(sec.get("removed", [])))
                c = sec.get("changed_count", len(sec.get("changed", [])))
                if a or r or c:
                    md.append(f"- **{label}变动**：新增 `{a}` / 移除 `{r}` / 数值变动 `{c}`")
    else:
        md.append("- 本次未包含战术工具箱数据。")

    md.append("")
    return "\n".join(md), headline


def prepend_changelog(changelog_path: Path, version_marker: str, section_md: str) -> None:
    header = "# WARNO Data 更新日志\n\n> 本文件由 `warno-tools` 一键更新流水线自动生成，记录每次推送至 `warno-data` 的游戏数据与战术数值变更。\n\n"
    existing = changelog_path.read_text(encoding="utf-8") if changelog_path.is_file() else ""
    body = ""
    if existing.startswith("# "):
        parts = existing.split("\n## ", 1)
        if len(parts) == 2:
            body = "## " + parts[1].lstrip("\n")
    elif existing.strip():
        body = existing.strip() + "\n"

    # 若首条已是同一版本标记，则原地刷新该条，避免重复堆积
    if body.startswith(f"## {version_marker}"):
        rest = body.split("\n## ", 1)
        body = ("## " + rest[1]) if len(rest) == 2 else ""

    new_content = header + section_md.rstrip() + "\n\n" + body.lstrip("\n")
    changelog_path.write_text(new_content.rstrip() + "\n", encoding="utf-8", newline="\n")


def main() -> int:
    ap = argparse.ArgumentParser(description="生成 warno-data GitHub 更新日志与结构化摘要")
    ap.add_argument("--old-dir", type=Path, required=True)
    ap.add_argument("--new-dir", type=Path, required=True)
    ap.add_argument("--out-md", type=Path, required=True)
    ap.add_argument("--out-json", type=Path, required=True)
    ap.add_argument("--update-changelog", type=Path, default=None)
    ap.add_argument("--out-tactical-history-dir", type=Path, default=None)
    ap.add_argument("--out-tactical-diff", type=Path, default=None)
    args = ap.parse_args()

    old_manifest = load_json(args.old_dir / "manifest.json") or {}
    new_manifest = load_json(args.new_dir / "manifest.json") or {}
    old_ver = str(old_manifest.get("data_version") or "")
    new_ver = str(new_manifest.get("data_version") or "local")
    old_rev = int(old_manifest.get("revision") or 0)
    new_rev = int(new_manifest.get("revision") or 0)

    now_iso = datetime.now(timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ")

    # 战术 7 大板块跨版本差异 + 历史时间轴留存（严格零 cost）
    new_tac_manifest = load_json(args.new_dir / "tactical" / "manifest.json")
    old_tac_manifest = load_json(args.old_dir / "tactical" / "manifest.json")
    computed_tac_diff: dict[str, Any] | None = None
    history_updated = False
    if isinstance(new_tac_manifest, dict):
        tac_new_rev = int(new_tac_manifest.get("revision") or new_rev or 0)
        tac_old_rev = int((old_tac_manifest or {}).get("revision") or old_rev or 0) or None
        computed_tac_diff, tac_counts = compute_tactical_diff(
            args.old_dir,
            args.new_dir,
            now_iso=now_iso,
            old_rev=tac_old_rev,
            new_rev=tac_new_rev,
        )
        if args.out_tactical_history_dir is not None and tac_new_rev > 0:
            history_updated, final_tac_diff = write_tactical_history(
                old_dir=args.old_dir,
                out_history_dir=args.out_tactical_history_dir,
                diff_obj=computed_tac_diff,
                counts=tac_counts,
                now_iso=now_iso,
            )
            computed_tac_diff = final_tac_diff
        if args.out_tactical_diff is not None:
            args.out_tactical_diff.parent.mkdir(parents=True, exist_ok=True)
            args.out_tactical_diff.write_text(
                json.dumps(computed_tac_diff, ensure_ascii=False, indent=2) + "\n",
                encoding="utf-8",
                newline="\n",
            )

    old_hashes = collect_tracked_hashes(args.old_dir)
    new_hashes = collect_tracked_hashes(args.new_dir)
    added = sorted(set(new_hashes) - set(old_hashes))
    removed = sorted(set(old_hashes) - set(new_hashes))
    modified = sorted(k for k in (set(old_hashes) & set(new_hashes)) if old_hashes[k] != new_hashes[k])

    img_diff = {
        "added": sum(1 for k in added if k.startswith("images/")),
        "modified": sum(1 for k in modified if k.startswith("images/")),
        "removed": sum(1 for k in removed if k.startswith("images/")),
    }
    file_diff = {"added": added, "modified": modified, "removed": removed}
    has_changes = bool(added or modified or removed) or (old_ver != new_ver) or history_updated

    divs = diff_divisions(args.old_dir, args.new_dir)
    units = diff_units(args.old_dir, args.new_dir)
    maps = diff_maps(args.old_dir, args.new_dir)
    tactical = summarize_tactical(args.old_dir, args.new_dir, computed_diff=computed_tac_diff)
    section_md, headline = build_release_markdown(
        now_iso=now_iso,
        old_ver=old_ver,
        new_ver=new_ver,
        old_rev=old_rev,
        new_rev=new_rev,
        file_diff=file_diff,
        img_diff=img_diff,
        divs=divs,
        units=units,
        maps=maps,
        tactical=tactical,
    )

    args.out_md.parent.mkdir(parents=True, exist_ok=True)
    args.out_md.write_text(section_md, encoding="utf-8", newline="\n")

    release_tag = f"data-r{new_rev}" if new_rev else f"data-{new_ver}"
    summary_obj = {
        "schema": 1,
        "generated_at": now_iso,
        "has_changes": has_changes,
        "old_revision": old_rev,
        "revision": new_rev,
        "old_data_version": old_ver,
        "data_version": new_ver,
        "release_tag": release_tag,
        "headline": headline,
        "files_added": len(added),
        "files_modified": len(modified),
        "files_removed": len(removed),
        "console": {
            "units_total": units["new_total"],
            "divisions_total": divs["new_total"],
            "playable_divisions": divs["playable_new"],
            "maps_total": maps["new_total"],
            "units_added": len(units["added"]),
            "units_removed": len(units["removed"]),
            "units_price_changes": len(units["price_changes"]),
            "divisions_added": len(divs["added"]),
            "divisions_removed": len(divs["removed"]),
            "maps_added": len(maps["added"]),
            "maps_removed": len(maps["removed"]),
            "images": img_diff,
        },
        "tactical": {
            "present": tactical["present"],
            "first_publish": tactical["first_publish"],
            "revision": tactical["new_revision"],
            "counts": tactical["counts"],
            "has_changes": tactical["has_tactical_changes"],
        },
        "markdown": section_md,
    }
    args.out_json.parent.mkdir(parents=True, exist_ok=True)
    args.out_json.write_text(
        json.dumps(summary_obj, ensure_ascii=False, indent=2) + "\n",
        encoding="utf-8",
        newline="\n",
    )

    if args.update_changelog is not None and has_changes:
        prepend_changelog(args.update_changelog, f"`r{new_rev}` (`{new_ver}`)", section_md)

    print(
        json.dumps(
            {
                "has_changes": has_changes,
                "old_version": old_ver,
                "new_version": new_ver,
                "revision": new_rev,
                "release_tag": release_tag,
                "headline": headline,
                "files_added": len(added),
                "files_modified": len(modified),
                "files_removed": len(removed),
            },
            ensure_ascii=False,
        )
    )
    return 0


if __name__ == "__main__":
    sys.exit(main())
