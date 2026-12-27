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
    """收集业务数据文件哈希（排除 .git 与文档/元数据自检文件）。"""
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
                out[rel] = sha256_file(p)
    return out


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


def summarize_tactical(old_dir: Path, new_dir: Path) -> dict[str, Any]:
    old_tm = load_json(old_dir / "tactical" / "manifest.json")
    new_tm = load_json(new_dir / "tactical" / "manifest.json")
    diff_sum = load_json(new_dir / "tactical" / "diff_summary.json") or {}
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
            ("aircraft_bombs", "航弹"),
            ("napalm_weapons", "燃烧/温压"),
            ("fire_specs", "火焰描述符"),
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
    args = ap.parse_args()

    old_manifest = load_json(args.old_dir / "manifest.json") or {}
    new_manifest = load_json(args.new_dir / "manifest.json") or {}
    old_ver = str(old_manifest.get("data_version") or "")
    new_ver = str(new_manifest.get("data_version") or "local")
    old_rev = int(old_manifest.get("revision") or 0)
    new_rev = int(new_manifest.get("revision") or 0)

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
    has_changes = bool(added or modified or removed) or (old_ver != new_ver)

    divs = diff_divisions(args.old_dir, args.new_dir)
    units = diff_units(args.old_dir, args.new_dir)
    maps = diff_maps(args.old_dir, args.new_dir)
    tactical = summarize_tactical(args.old_dir, args.new_dir)

    now_iso = datetime.now(timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ")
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
