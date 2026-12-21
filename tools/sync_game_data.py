# -*- coding: utf-8 -*-
"""WARNO 客户端全量游戏数据一键重提与原子热更新工具。

特性：
  1. 每次运行均在全新临时目录从头 100% 重提（绝不复用任何旧缓存），
     一次性提取全量地图（EN+ZH）、全量师规则（50 AP / 8 类格子 / max_cards / transports /
     base n × 4 级老练乘数）、全量单位（ID/名/价格/分类）以及 WebP 单位卡与师徽图片。
  2. 生成带 SHA-256 的 data_manifest.json 与 data_version（如 r212400-abcd1234）。
  3. 生成 data/shared_export/{units,divisions,manifest}.json 跨项目标准数据。
  4. 覆盖本地旧数据之前生成 data/shared_export/diff_report.md（版本、单位、师团、卡池、
     地图、图片与编解码兼容性自检）。
  5. 支持：
     - --local-only（默认）：备份本地旧数据（.sync_backups/local-bak-<ts>）并原子替换
       本地 meta/、meta+data 两份 maps_pool.json、agent/ 采集器元数据、web/images/
     - --push <URL>：登录网页版超管接口，按 SHA-256 增量（或 --full 全量）分批推送到服务器，
       服务器端校验 SHA-256 后备份旧数据、原子热重载引擎并广播 SSE 刷新浏览器图片缓存。
"""

import argparse
import base64
import getpass
import hashlib
import http.cookiejar
import importlib.util
import json
import os
import re
import shutil
import sys
import tempfile
import time
import urllib.error
import urllib.request
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
if str(ROOT) not in sys.path:
    sys.path.insert(0, str(ROOT))

from tools.warno_extract.assets_webp import build_webp_images
from tools.warno_extract.ndf_data import import_data
from tools.warno_extract.sources import PackageSet, extract_maps, extract_sources, scan_installation

DEFAULT_GAME_DIR = r"E:\SteamLibrary\steamapps\common\WARNO"
CATEGORY_ORDER = ("Logistic", "Infantry", "Art", "Tanks", "Recons", "DCA", "Helis", "Planes")

AGENT_SYNC_FILES = ("divisions_meta.json", "unit_names.json")
SHARED_EXPORT_FILES = (
    "units.json",
    "divisions.json",
    "manifest.json",
    "diff_report.md",
    "deploy_plan.json",
    "controller_diff.json",
)
DIVISION_DESCRIPTOR_PREFIX = "Descriptor_Deck_Division_"
DIVISION_DESCRIPTOR_SUFFIX = "_multi"

# 与网页端 /api/admin/data-sync 的允许路径保持一致（agent/ 与 shared_export/ 不推送）
PUSH_PATH_RE = re.compile(
    r"^(?:meta/[A-Za-z0-9_.-]+\.json|data/maps_pool\.json|images/(?:units|divisions)/[A-Za-z0-9_.-]+\.webp)$"
)


def _sha256_bytes(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def _sha256_file(path: Path) -> str:
    h = hashlib.sha256()
    with open(path, "rb") as fh:
        for chunk in iter(lambda: fh.read(1024 * 1024), b""):
            h.update(chunk)
    return h.hexdigest().upper()


def _write_json(path: Path, obj, pretty: bool = False):
    path.parent.mkdir(parents=True, exist_ok=True)
    if pretty:
        text = json.dumps(obj, ensure_ascii=False, indent=2) + "\n"
    else:
        text = json.dumps(obj, ensure_ascii=False, separators=(",", ":"))
    path.write_bytes(text.encode("utf-8"))


def _read_json(path, default):
    try:
        return json.loads(Path(path).read_text(encoding="utf-8"))
    except Exception:
        return default


def _atomic_copy(src: Path, dst: Path):
    dst.parent.mkdir(parents=True, exist_ok=True)
    tmp = dst.with_name(dst.name + ".tmp")
    shutil.copy2(src, tmp)
    os.replace(tmp, dst)


def _parse_sha256sums(text: str) -> dict | None:
    """解析 `<64位十六进制>  <文件名>` 格式；格式异常返回 None。"""
    out = {}
    for line in str(text).splitlines():
        line = line.strip()
        if not line:
            continue
        m = re.match(r"^([0-9A-Fa-f]{64})\s+\*?(.+?)$", line)
        if not m:
            return None
        name = m.group(2).strip()
        if not name or Path(name).name != name:
            return None
        out[name] = m.group(1).upper()
    return out


def archive_game_sources(game_dir: Path, revision: int, archives_root: Path | None = None) -> dict:
    """把源包（base.zip / 可选 MAPS.txt）归档到 data/game_archives/r<revision>/。

    幂等：若目标目录已有合法 SHA256SUMS.txt 且其中列出的文件全部存在并校验通过，
    直接跳过，不覆盖旧档。
    """
    game_dir = Path(game_dir)
    revision = int(revision)
    if archives_root is None:
        archives_root = ROOT / "data" / "game_archives"
    archives_root = Path(archives_root)
    target_dir = archives_root / ("r%d" % revision)
    base_zip = game_dir / "Mods" / "ModData" / "base.zip"
    if not base_zip.is_file():
        raise FileNotFoundError("找不到源包 base.zip：%s" % base_zip)

    sums_path = target_dir / "SHA256SUMS.txt"
    if sums_path.is_file():
        try:
            parsed = _parse_sha256sums(sums_path.read_text(encoding="utf-8"))
        except Exception:
            parsed = None
        if parsed:
            valid = True
            for name, digest in parsed.items():
                p = target_dir / name
                if not p.is_file() or _sha256_file(p).upper() != digest.upper():
                    valid = False
                    break
            if valid:
                return {
                    "status": "skipped_existing",
                    "revision": revision,
                    "dir": str(target_dir),
                    "files": sorted(parsed.keys()),
                }

    target_dir.mkdir(parents=True, exist_ok=True)
    sources = [("base.zip", base_zip)]
    maps_txt = game_dir / "MAPS.txt"
    if maps_txt.is_file():
        sources.append(("MAPS.txt", maps_txt))
    else:
        stale_maps = target_dir / "MAPS.txt"
        if stale_maps.is_file():
            stale_maps.unlink()

    files = []
    lines = []
    for name, src in sources:
        dst = target_dir / name
        _atomic_copy(src, dst)
        digest = _sha256_file(dst).upper()
        files.append(name)
        lines.append("%s  %s" % (digest, name))
    tmp = sums_path.with_name(sums_path.name + ".tmp")
    tmp.write_text("\n".join(lines) + "\n", encoding="utf-8")
    os.replace(tmp, sums_path)
    return {
        "status": "archived",
        "revision": revision,
        "dir": str(target_dir),
        "files": files,
    }


def _load_existing_div_zh(meta_dir: Path) -> dict:
    """若官方语言包里某师没有中文名，保留已有人工/历史中文译名作兜底（含 originalName 绑定）。"""
    path = meta_dir / "div_packs.json"
    if not path.is_file():
        return {}
    try:
        raw = json.loads(path.read_text(encoding="utf-8"))
        out = {}
        for did, info in raw.items():
            if isinstance(info, dict) and info.get("name") and info.get("zh"):
                out[str(did)] = {
                    "originalName": info["name"],
                    "name": info["zh"],
                }
        return out
    except Exception:
        return {}


def _cfg_from_descriptor(descriptor: str) -> str:
    """Descriptor_Deck_Division_<CFG>[_multi] -> <CFG>。

    实机 r217301 中大部分师团带 `_multi` 后缀，但也有少量战役师团
    （如 Descriptor_Deck_Division_RDA_Rugen_Gruppierung）不带；只剥离
    真实存在的后缀，绝不猜测。
    """
    text = str(descriptor)
    if not text.startswith(DIVISION_DESCRIPTOR_PREFIX):
        raise ValueError("Unexpected division descriptor: %r" % descriptor)
    cfg = text[len(DIVISION_DESCRIPTOR_PREFIX):]
    if cfg.endswith(DIVISION_DESCRIPTOR_SUFFIX):
        cfg = cfg[:-len(DIVISION_DESCRIPTOR_SUFFIX)]
    if not cfg:
        raise ValueError("Empty division cfg in descriptor: %r" % descriptor)
    return cfg


def _coalition(alliance: str) -> str:
    return "PACT" if "PACT" in str(alliance or "").upper() else "NATO"


def _build_runtime_meta(extracted: dict, maps_list: list[dict], existing_div_packs: dict) -> dict:
    units = extracted["units"]
    divisions = extracted["divisions"]
    div_zh = extracted["div_zh"]

    unit_names = {}
    unit_desc = {}
    unit_prices = {}
    units_detail = []
    desc_to_uid = {}

    for u in units:
        uid = int(u["id"])
        uid_s = str(uid)
        desc = u["descriptorName"]
        cat = str(u["factoryDescriptor"]).removeprefix("EFactory/")
        country = str((u.get("unitType") or {}).get("country") or "")
        unit_names[uid_s] = u["name"]
        unit_desc[uid_s] = desc
        unit_prices[uid_s] = {"price": int(u["commandPoints"]), "cat": cat}
        desc_to_uid[desc] = uid
        units_detail.append({
            "id": uid,
            "name": u["name"],
            "descriptorName": desc,
            "commandPoints": int(u["commandPoints"]),
            "factoryDescriptor": str(u["factoryDescriptor"]),
            "country": country,
        })

    divisions_meta = {}
    divisions_detail = []
    div_packs = {}

    for dv in divisions:
        did = int(dv["id"])
        did_s = str(did)
        descriptor = str(dv["descriptor"])
        alliance = str(dv.get("alliance") or "")
        coal = 1 if "PACT" in alliance.upper() else 0
        tags = dv.get("tags") or []
        has_packs = bool(dv.get("packs"))
        playable = bool(has_packs and "HIDDEN" not in tags)
        max_ap = int(dv.get("maxActivationPoints") or 0)
        divisions_meta[did_s] = {"coal": coal, "playable": playable}

        en_name = dv.get("name") or ("Division #%d" % did)
        zh_name = div_zh.get(did_s) or ""
        if playable and (not zh_name or zh_name == en_name):
            old_zh = existing_div_packs.get(did_s)
            if isinstance(old_zh, dict) and old_zh.get("zh"):
                zh_name = old_zh["zh"]

        divisions_detail.append({
            "id": did,
            "descriptor": descriptor,
            "cfg": _cfg_from_descriptor(descriptor),
            "name": en_name,
            "zh": zh_name,
            "alliance": alliance,
            "co": _coalition(alliance),
            "country": str(dv.get("country") or ""),
            "playable": playable,
            "maxActivationPoints": max_ap,
        })

        if not has_packs:
            continue

        costs_out = {cat: [] for cat in CATEGORY_ORDER}
        costs_out["Defense"] = []
        cm = dv.get("costMatrix") or {}
        for row in cm.get("matrix") or []:
            cat = str(row.get("name") or "").removeprefix("EFactory/")
            costs_out[cat] = list(row.get("activationCosts") or [])

        packs_out = {}
        for pk in dv["packs"]:
            desc = pk["unitDescriptor"]
            trans_uids = []
            if pk.get("availableWithoutTransport"):
                trans_uids.append(0)
            for tdesc in pk.get("availableTransportList") or []:
                tuid = desc_to_uid.get(tdesc)
                if tuid is not None:
                    trans_uids.append(tuid)
            packs_out[desc] = {
                "n": int(pk["numberOfUnitsInPack"]),
                "mult": [float(x) for x in pk["numberOfUnitInPackXPMultiplier"]],
                "max_cards": int(pk["numberOfCards"]),
                "transports": trans_uids,
            }

        if not zh_name:
            zh_name = en_name

        div_packs[did_s] = {
            "packs": packs_out,
            "costs": costs_out,
            "max": int(dv.get("maxActivationPoints") or 50),
            "name": en_name,
            "zh": zh_name,
            "country": dv.get("country") or "",
        }

    maps_pool = {"version": 1, "maps": maps_list}

    return {
        "unit_names": unit_names,
        "unit_desc": unit_desc,
        "unit_prices": unit_prices,
        "units_detail": units_detail,
        "divisions_meta": divisions_meta,
        "divisions_detail": divisions_detail,
        "div_packs": div_packs,
        "maps": maps_list,
        "maps_pool": maps_pool,
    }


def extract_full_to_staging(game_dir: Path, staging_dir: Path, skip_images: bool = False) -> dict:
    """在全新 staging_dir 中执行 100% 干净全量重提。"""
    print("[1/6] 扫描 WARNO 客户端目录: %s" % game_dir)
    info = scan_installation(game_dir)
    revision = info["revision"]
    print("      检测到游戏版本 revision = %d" % revision)

    packages = PackageSet(game_dir, revision)
    raw_src = staging_dir / "_raw_sources"
    raw_src.mkdir(parents=True, exist_ok=True)

    print("[2/6] 从 base.zip / Transactions.dat / ZZ_1.dat 提取原始 NDF 与词典...")
    extract_sources(game_dir, raw_src, packages, revision)
    maps_list = extract_maps(game_dir, packages)
    print("      已提取官方地图：%d 张（含官方中文名）" % len(maps_list))

    # 传给 import_data 的本地翻译映射：使用当前 meta/div_packs.json 里已有中文作仅在官方缺字时的兜底
    trans_file = staging_dir / "_local_translations.json"
    existing_div_packs = {}
    cur_dp = ROOT / "meta" / "div_packs.json"
    if cur_dp.is_file():
        try:
            existing_div_packs = json.loads(cur_dp.read_text(encoding="utf-8"))
        except Exception:
            existing_div_packs = {}
    _write_json(trans_file, _load_existing_div_zh(ROOT / "meta"))

    print("[3/6] 严格解析并校验全量单位与师规则 (Unit.txn + Division.txn + DivisionRules.ndf)...")
    extracted = import_data(raw_src, trans_file)
    runtime = _build_runtime_meta(extracted, maps_list, existing_div_packs)
    print(
        "      已解析单位：%d 个 | 全量师：%d 个 | 可配置师卡池：%d 个"
        % (len(runtime["unit_names"]), len(runtime["divisions_meta"]), len(runtime["div_packs"]))
    )

    out_root = staging_dir / "payload"
    meta_out = out_root / "meta"
    data_out = out_root / "data"
    img_out = out_root / "images"

    _write_json(meta_out / "unit_names.json", runtime["unit_names"])
    _write_json(meta_out / "unit_desc.json", runtime["unit_desc"])
    _write_json(meta_out / "unit_prices.json", runtime["unit_prices"])
    _write_json(meta_out / "divisions_meta.json", runtime["divisions_meta"])
    _write_json(meta_out / "div_packs.json", runtime["div_packs"])
    _write_json(meta_out / "maps.json", runtime["maps"], pretty=True)
    # BUG-035：meta/maps_pool.json 受 Git 跟踪，且是网页端读取地图的回退路径；必须与 data/ 完全同步。
    # 两份分别序列化，保证字节一致（json.dumps 对同一对象是确定性的）。
    _write_json(meta_out / "maps_pool.json", runtime["maps_pool"], pretty=True)
    _write_json(data_out / "maps_pool.json", runtime["maps_pool"], pretty=True)

    img_stats = {"units_extracted": 0, "units_missing_count": 0, "units_missing": [], "emblems_extracted": 0}
    if not skip_images:
        print("[4/6] 从 ZZ_1/ZZ_2/ZZ_3 提取单位卡与师徽并转为 WebP...")
        img_stats = build_webp_images(raw_src, img_out, packages, extracted["units"], extracted["divisions"])
        print(
            "      已生成 WebP 单位卡：%d 张（缺图 %d 张已记入清单）| 师徽：%d 张"
            % (img_stats["units_extracted"], img_stats["units_missing_count"], img_stats["emblems_extracted"])
        )
    else:
        print("[4/6] 已跳过图片提取（--skip-images）")

    # 构建清单与哈希
    files_manifest = {}
    for p in sorted(out_root.rglob("*")):
        if not p.is_file():
            continue
        rel = p.relative_to(out_root).as_posix()
        files_manifest[rel] = _sha256_bytes(p.read_bytes())

    digest_src = json.dumps(files_manifest, sort_keys=True, separators=(",", ":")).encode("utf-8")
    ver_hash = _sha256_bytes(digest_src)[:8]
    data_version = "r%d-%s" % (revision, ver_hash)

    manifest_obj = {
        "revision": revision,
        "data_version": data_version,
        "generated_at": int(time.time()),
        "counts": {
            "units": len(runtime["unit_names"]),
            "divisions": len(runtime["divisions_meta"]),
            "playable_divisions": sum(1 for v in runtime["divisions_meta"].values() if v.get("playable")),
            "maps": len(maps_list),
            "unit_images": img_stats["units_extracted"],
            "unit_images_missing": img_stats["units_missing_count"],
            "division_images": img_stats["emblems_extracted"],
        },
        "missing_unit_images": img_stats["units_missing"],
        "files": files_manifest,
    }
    _write_json(meta_out / "data_manifest.json", manifest_obj, pretty=True)
    # 把 data_manifest.json 也纳入文件列表（不计入 ver_hash 自循环）
    files_manifest["meta/data_manifest.json"] = _sha256_bytes((meta_out / "data_manifest.json").read_bytes())

    return {
        "payload_dir": out_root,
        "data_version": data_version,
        "manifest": manifest_obj,
        "files": files_manifest,
        "runtime": runtime,
        "source_dir": raw_src,
        "skip_images": bool(skip_images),
    }


# ---------------------------------------------------------------------------
# data/shared_export：跨项目标准数据
# ---------------------------------------------------------------------------

def assemble_shared_export(runtime: dict, revision: int, data_version: str, generated_at: int,
                           unit_images_dir: str = "web/images/units",
                           division_images_dir: str = "web/images/divisions") -> dict:
    """把运行时数据整理成 units.json / divisions.json / manifest.json 三个对象。"""
    units = sorted(
        (
            {
                "id": int(u["id"]),
                "name": u["name"],
                "descriptorName": u["descriptorName"],
                "commandPoints": int(u["commandPoints"]),
                "factoryDescriptor": u["factoryDescriptor"],
                "country": u.get("country") or "",
            }
            for u in runtime["units_detail"]
        ),
        key=lambda x: x["id"],
    )
    divisions = sorted(
        (
            {
                "id": int(d["id"]),
                "descriptor": d["descriptor"],
                "cfg": d["cfg"],
                "name": d["name"],
                "zh": d.get("zh") or "",
                "alliance": d.get("alliance") or "",
                "co": d.get("co") or _coalition(d.get("alliance") or ""),
                "country": d.get("country") or "",
                "playable": bool(d.get("playable")),
                "maxActivationPoints": int(d.get("maxActivationPoints") or 0),
            }
            for d in runtime["divisions_detail"]
        ),
        key=lambda x: x["id"],
    )
    playable = sum(1 for d in divisions if d["playable"])
    manifest = {
        "revision": int(revision),
        "data_version": str(data_version),
        "generated_at": int(generated_at),
        "units_count": len(units),
        "divisions_count": len(divisions),
        "playable_divisions_count": playable,
        "maps_count": len(runtime.get("maps") or []),
        "unit_images_dir": str(unit_images_dir),
        "division_images_dir": str(division_images_dir),
    }
    return {"units": units, "divisions": divisions, "manifest": manifest}


# ---------------------------------------------------------------------------
# 快照与差异报告
# ---------------------------------------------------------------------------

def _count_webp(folder: Path) -> int:
    if not folder.is_dir():
        return 0
    return sum(1 for p in folder.iterdir() if p.is_file() and p.suffix.lower() == ".webp")


def snapshot_from_dirs(meta_dir: Path, maps_pool_path: Path | None = None,
                       images_dir: Path | None = None) -> dict:
    """读取一份本地数据快照（旧 meta/ 或新 payload/），供差异报告使用。"""
    meta_dir = Path(meta_dir)
    manifest = _read_json(meta_dir / "data_manifest.json", {}) or {}
    maps = []
    if maps_pool_path is not None:
        raw = _read_json(maps_pool_path, {}) or {}
        if isinstance(raw, dict):
            maps = raw.get("maps") or []
        elif isinstance(raw, list):
            maps = raw
    if not maps:
        raw = _read_json(meta_dir / "maps.json", []) or []
        maps = raw if isinstance(raw, list) else []

    counts = manifest.get("counts") or {}
    images = {"units": int(counts.get("unit_images") or 0),
              "divisions": int(counts.get("division_images") or 0),
              "missing": int(counts.get("unit_images_missing") or 0)}
    if images_dir is not None:
        folder = Path(images_dir)
        if not images["units"]:
            images["units"] = _count_webp(folder / "units")
        if not images["divisions"]:
            images["divisions"] = _count_webp(folder / "divisions")

    return {
        "manifest": manifest,
        "unit_names": _read_json(meta_dir / "unit_names.json", {}) or {},
        "unit_desc": _read_json(meta_dir / "unit_desc.json", {}) or {},
        "unit_prices": _read_json(meta_dir / "unit_prices.json", {}) or {},
        "divisions_meta": _read_json(meta_dir / "divisions_meta.json", {}) or {},
        "div_packs": _read_json(meta_dir / "div_packs.json", {}) or {},
        "maps": [m for m in maps if isinstance(m, dict) and m.get("code")],
        "images": images,
    }


def _file_digest(path: Path) -> str | None:
    path = Path(path)
    if not path.is_file():
        return None
    return _sha256_file(path).upper()


def _diff_digest_maps(old_files: dict, new_files: dict) -> list[str]:
    changed = []
    for rel in sorted(set(old_files) | set(new_files)):
        if old_files.get(rel) != new_files.get(rel):
            changed.append(rel)
    return changed


def _web_image_digests(folder: Path) -> dict:
    folder = Path(folder)
    if not folder.is_dir():
        return {}
    out = {}
    for p in sorted(folder.iterdir()):
        if p.is_file() and p.suffix.lower() == ".webp":
            out[p.name] = _sha256_file(p).upper()
    return out


def compute_deploy_plan(old_root: Path, payload_dir: Path, skip_images: bool = False) -> dict:
    """在覆盖本地旧数据前，按 SHA-256 计算阶段 3（网页端）与阶段 4（采集器/保安）上线判定。"""
    old_root = Path(old_root)
    payload_dir = Path(payload_dir)

    # ---- 阶段 3：Web 控制台 JSON（排除含时间戳的 data_manifest.json）----
    old_meta = old_root / "meta"
    new_meta = payload_dir / "meta"
    old_meta_names = {
        p.name for p in old_meta.glob("*.json")
        if p.is_file() and p.name != "data_manifest.json"
    } if old_meta.is_dir() else set()
    new_meta_names = {
        p.name for p in new_meta.glob("*.json")
        if p.is_file() and p.name != "data_manifest.json"
    } if new_meta.is_dir() else set()
    web_old = {"meta/" + name: _file_digest(old_meta / name) for name in old_meta_names}
    web_new = {"meta/" + name: _file_digest(new_meta / name) for name in new_meta_names}
    for rel, oldp, newp in (
        ("data/maps_pool.json", old_root / "data" / "maps_pool.json",
         payload_dir / "data" / "maps_pool.json"),
    ):
        od, nd = _file_digest(oldp), _file_digest(newp)
        if od is not None or nd is not None:
            web_old[rel] = od
            web_new[rel] = nd
    web_changed_json = _diff_digest_maps(web_old, web_new)

    # ---- 阶段 3：图片 ----
    web_images_added = web_images_modified = web_images_removed = 0
    if not skip_images:
        for sub in ("units", "divisions"):
            old_imgs = _web_image_digests(old_root / "web" / "images" / sub)
            new_imgs = _web_image_digests(payload_dir / "images" / sub)
            web_images_added += len(set(new_imgs) - set(old_imgs))
            web_images_removed += len(set(old_imgs) - set(new_imgs))
            web_images_modified += sum(
                1 for name in set(old_imgs) & set(new_imgs) if old_imgs[name] != new_imgs[name]
            )
    web_sync_needed = bool(
        web_changed_json or web_images_added or web_images_modified or web_images_removed
    )

    # ---- 阶段 4：agent 同步文件 ----
    agent_changed_files = []
    for name in AGENT_SYNC_FILES:
        new_path = payload_dir / "meta" / name
        old_path = old_root / "agent" / name
        if not old_path.is_file():
            old_path = old_root / "meta" / name
        if _file_digest(old_path) != _file_digest(new_path):
            agent_changed_files.append(name)
    agent_sync_needed = bool(agent_changed_files)

    summary_lines = []
    if web_sync_needed:
        parts = []
        if web_changed_json:
            shown = "、".join(web_changed_json[:8])
            if len(web_changed_json) > 8:
                shown += " 等 %d 个" % len(web_changed_json)
            parts.append("JSON 变动：%s" % shown)
        if skip_images:
            parts.append("图片比对已跳过（--skip-images）")
        else:
            parts.append(
                "图片 新增 %d / 修改 %d / 移除 %d"
                % (web_images_added, web_images_modified, web_images_removed)
            )
        summary_lines.append(
            "阶段 3（VPS1 warno-web + CDN）：需要同步 —— %s。" % "；".join(parts)
        )
    else:
        suffix = "图片比对已跳过（--skip-images）" if skip_images else "JSON 与图片均零变动"
        summary_lines.append(
            "阶段 3（VPS1 warno-web + CDN）：无需同步 —— %s。" % suffix
        )

    if agent_sync_needed:
        summary_lines.append(
            "阶段 4（VPS1/VPS3 warno-agent）：需要同步 —— 变动文件：%s。"
            % "、".join(agent_changed_files)
        )
    else:
        summary_lines.append(
            "阶段 4（VPS1/VPS3 warno-agent）：无需同步 —— "
            "divisions_meta.json / unit_names.json 零变动，无需同步 VPS1/VPS3 warno-agent。"
        )

    return {
        "web_sync_needed": web_sync_needed,
        "web_changed_json": web_changed_json,
        "web_images_added": web_images_added,
        "web_images_modified": web_images_modified,
        "web_images_removed": web_images_removed,
        "skip_images": bool(skip_images),
        "agent_sync_needed": agent_sync_needed,
        "agent_changed_files": agent_changed_files,
        "summary_lines": summary_lines,
    }


def _md(value) -> str:
    return str("" if value is None else value).replace("|", "\\|").replace("\n", " ")


def _delta(old, new) -> str:
    diff = int(new) - int(old)
    return "%+d" % diff if diff else "0"


def _diff_units(old: dict, new: dict) -> dict:
    old_names, new_names = old["unit_names"], new["unit_names"]
    old_ids, new_ids = set(old_names), set(new_names)
    added = sorted(new_ids - old_ids, key=lambda k: int(k))
    removed = sorted(old_ids - new_ids, key=lambda k: int(k))
    renamed = sorted((k for k in old_ids & new_ids if old_names[k] != new_names[k]), key=lambda k: int(k))

    old_prices, new_prices = old["unit_prices"], new["unit_prices"]
    price_rows = []
    up = down = 0
    for k in old_ids & new_ids:
        try:
            a = int((old_prices.get(k) or {}).get("price"))
            b = int((new_prices.get(k) or {}).get("price"))
        except (TypeError, ValueError):
            continue
        if a == b:
            continue
        price_rows.append((k, a, b))
        if b > a:
            up += 1
        else:
            down += 1
    price_rows.sort(key=lambda row: (-abs(row[2] - row[1]), int(row[0])))
    return {"added": added, "removed": removed, "renamed": renamed,
            "price_up": up, "price_down": down, "price_rows": price_rows}


def _diff_divisions(old: dict, new: dict, runtime: dict) -> dict:
    old_ids, new_ids = set(old["divisions_meta"]), set(new["divisions_meta"])
    added = sorted(new_ids - old_ids, key=lambda k: int(k))
    removed = sorted(old_ids - new_ids, key=lambda k: int(k))
    old_packs, new_packs = old["div_packs"], new["div_packs"]
    renamed = []
    for k in set(old_packs) & set(new_packs):
        a, b = old_packs[k], new_packs[k]
        if (a.get("name"), a.get("zh")) != (b.get("name"), b.get("zh")):
            renamed.append((k, a.get("name"), a.get("zh"), b.get("name"), b.get("zh")))
    renamed.sort(key=lambda row: int(row[0]))
    return {"added": added, "removed": removed, "renamed": renamed,
            "details": {int(d["id"]): d for d in runtime.get("divisions_detail") or []}}


def _diff_pool(old_packs: dict, new_packs: dict) -> dict:
    old_ids, new_ids = set(old_packs), set(new_packs)
    added_div = sorted(new_ids - old_ids, key=lambda k: int(k))
    removed_div = sorted(old_ids - new_ids, key=lambda k: int(k))

    fields = {"max_cards": 0, "n": 0, "mult": 0, "transports": 0}
    entries_added = entries_removed = 0
    changed_pool_divs = set()
    cost_rows = 0
    cost_divs = set()
    max_changed = set()
    weights = {}

    for did in old_ids & new_ids:
        a = old_packs[did]
        b = new_packs[did]
        pa, pb = a.get("packs") or {}, b.get("packs") or {}
        w = 0
        for desc in set(pa) | set(pb):
            if desc not in pb:
                entries_removed += 1
                w += 1
                changed_pool_divs.add(did)
                continue
            if desc not in pa:
                entries_added += 1
                w += 1
                changed_pool_divs.add(did)
                continue
            x, y = pa[desc], pb[desc]
            for field in fields:
                if x.get(field) != y.get(field):
                    fields[field] += 1
                    w += 1
                    changed_pool_divs.add(did)

        ca, cb = a.get("costs") or {}, b.get("costs") or {}
        for cat in set(ca) | set(cb):
            if ca.get(cat) != cb.get(cat):
                cost_rows += 1
                cost_divs.add(did)
                w += 1

        if a.get("max") != b.get("max"):
            max_changed.add(did)
            w += 1

        if w:
            weights[did] = w

    top = sorted(weights.items(), key=lambda kv: (-kv[1], int(kv[0])))[:15]
    return {
        "added_div": added_div,
        "removed_div": removed_div,
        "changed_divs": len(changed_pool_divs),
        "common_divs": len(old_ids & new_ids),
        "entries_added": entries_added,
        "entries_removed": entries_removed,
        "fields": fields,
        "cost_rows": cost_rows,
        "cost_divs": len(cost_divs),
        "max_changed": len(max_changed),
        "top": top,
        "new_packs": new_packs,
        "old_packs": old_packs,
    }


def _diff_maps(old: dict, new: dict) -> dict:
    def keyed(maps):
        return {str(m.get("code")): m for m in maps if m.get("code")}

    a, b = keyed(old["maps"]), keyed(new["maps"])
    added = sorted(set(b) - set(a))
    removed = sorted(set(a) - set(b))
    renamed = []
    for code in sorted(set(a) & set(b)):
        x, y = a[code], b[code]
        if (x.get("name"), x.get("zh"), x.get("mode")) != (y.get("name"), y.get("zh"), y.get("mode")):
            renamed.append((code, x, y))
    return {"added": added, "removed": removed, "renamed": renamed,
            "old_map": a, "new_map": b}


def build_controller_diff(old: dict, new: dict, runtime: dict, checks: list[dict],
                          deploy_plan: dict | None = None,
                          archive: dict | None = None) -> dict:
    """生成紧凑、机器可读的控制器数据差异 JSON。"""
    old_manifest = old.get("manifest") or {}
    new_manifest = new.get("manifest") or {}
    old_names = old.get("unit_names") or {}
    new_names = new.get("unit_names") or {}
    units = _diff_units(old, new)
    divisions = _diff_divisions(old, new, runtime)
    pool = _diff_pool(old.get("div_packs") or {}, new.get("div_packs") or {})
    maps = _diff_maps(old, new)

    price_changes = []
    for uid, a, b in units["price_rows"]:
        price_changes.append({
            "id": int(uid),
            "name": new_names.get(uid) or old_names.get(uid) or "",
            "old": int(a),
            "new": int(b),
            "delta": int(b) - int(a),
        })

    return {
        "old_revision": old_manifest.get("revision"),
        "new_revision": new_manifest.get("revision"),
        "old_version": old_manifest.get("data_version"),
        "new_version": new_manifest.get("data_version"),
        "generated_at": int(new_manifest.get("generated_at") or time.time()),
        "counts": {
            "units": len(new_names),
            "divisions": len(new.get("divisions_meta") or {}),
            "playable_divisions": len(new.get("div_packs") or {}),
            "maps": len(new.get("maps") or []),
            "old_units": len(old_names),
            "old_divisions": len(old.get("divisions_meta") or {}),
            "old_playable_divisions": len(old.get("div_packs") or {}),
            "old_maps": len(old.get("maps") or []),
        },
        "divisions": {
            "added": [int(x) for x in divisions["added"]],
            "removed": [int(x) for x in divisions["removed"]],
            "renamed": [
                {"id": int(did), "old_name": on, "new_name": nn,
                 "old_zh": oz, "new_zh": nz}
                for did, on, oz, nn, nz in divisions["renamed"]
            ],
        },
        "units": {
            "added": [int(x) for x in units["added"]],
            "removed": [int(x) for x in units["removed"]],
            "renamed": [
                {"id": int(uid), "old": old_names.get(uid), "new": new_names.get(uid)}
                for uid in units["renamed"]
            ],
            "price_changes": price_changes,
        },
        "div_packs": {
            "changed_divs": int(pool["changed_divs"]),
            "entries_added": int(pool["entries_added"]),
            "entries_removed": int(pool["entries_removed"]),
            "fields": dict(pool["fields"]),
            "cost_rows": int(pool["cost_rows"]),
            "max_changed": int(pool["max_changed"]),
            "top": [
                {
                    "id": int(did),
                    "name": (
                        ((pool["new_packs"].get(did) or {}).get("zh")
                         or (pool["new_packs"].get(did) or {}).get("name")
                         or "")
                    ),
                    "weight": int(weight),
                }
                for did, weight in pool["top"]
            ],
        },
        "maps": {
            "added": list(maps["added"]),
            "removed": list(maps["removed"]),
            "renamed": [
                {"code": code, "old": a, "new": b}
                for code, a, b in maps["renamed"]
            ],
        },
        "deploy_plan": deploy_plan or {},
        "archive": archive or {},
        "checks_ok": all(bool(c.get("ok")) for c in checks) if checks else True,
        "checks": [
            {"key": c.get("key"), "ok": bool(c.get("ok")), "text": c.get("text")}
            for c in (checks or [])
        ],
    }


def _parse_serializer(path: Path) -> dict:
    text = Path(path).read_text(encoding="utf-8-sig")

    def section(name, offset=0):
        m = re.search(r"\b%s\s*=\s*MAP\s*\[(.*?)\]" % re.escape(name), text, re.S)
        if not m:
            raise ValueError("DeckSerializer.ndf 缺少 %s" % name)
        pairs = re.findall(r"\(\s*([^,()]+?)\s*,\s*(\d+)\s*\)", m.group(1))
        out = {}
        for key, value in pairs:
            key = key.strip()
            # 实机 UnitIds 的键带资源路径前缀：$/GFX/Unit/Descriptor_Unit_xxx；
            # 提取侧只有 Descriptor_Unit_xxx，比较前统一去掉前缀。
            if key.startswith("$/GFX/Unit/"):
                key = key[len("$/GFX/Unit/"):]
            out[key] = int(value) + offset
        return out

    return {"divisions": section("DivisionIds"), "units": section("UnitIds", 1)}


def compatibility_checks(new: dict, runtime: dict, source_dir: Path | None,
                         div_packs: dict | None = None) -> list[dict]:
    """编解码/保安兼容性自检，返回 [{key, ok, text}]；单项失败不抛出，如实记入报告。"""
    checks = []
    divs = runtime.get("divisions_detail") or []
    units = runtime.get("units_detail") or []
    max_div = max((int(d["id"]) for d in divs), default=0)
    max_unit = max((int(u["id"]) for u in units), default=0)
    div_bits, unit_bits = max_div.bit_length(), max_unit.bit_length()
    checks.append({
        "key": "bit_widths",
        "ok": div_bits <= 31 and unit_bits <= 31,
        "text": "最大 division_id = %d（%d bit）；最大 unit_id = %d（%d bit）。"
                "卡组码字段为 5-bit 长度前缀（上限 31 bit），%s。"
                % (max_div, div_bits, max_unit, unit_bits, "均兼容" if div_bits <= 31 and unit_bits <= 31 else "存在越界"),
    })

    bad_mult = []
    total_packs = 0
    for did, info in (div_packs if div_packs is not None else new["div_packs"]).items():
        for desc, pk in (info.get("packs") or {}).items():
            total_packs += 1
            mult = pk.get("mult")
            if not isinstance(mult, list) or len(mult) != 4:
                bad_mult.append("%s/%s" % (did, desc))
    checks.append({
        "key": "mult",
        "ok": not bad_mult,
        "text": "所有卡池 mult 长度 = 4：%s（检查 %d 个师 / %d 条卡池）%s"
                % ("通过" if not bad_mult else "失败", len(div_packs or new["div_packs"]), total_packs,
                   "" if not bad_mult else "，异常示例：" + "、".join(bad_mult[:5])),
    })

    serializer_ok = False
    if source_dir is None:
        checks.append({"key": "serializer", "ok": True,
                       "text": "DeckSerializer.ndf 核对：未提供源目录，跳过（仅测试环境）。"})
    else:
        path = Path(source_dir) / "游戏NDF" / "DeckSerializer.ndf"
        if not path.is_file():
            checks.append({"key": "serializer", "ok": False,
                           "text": "DeckSerializer.ndf 核对：未找到 %s。" % path})
        else:
            try:
                parsed = _parse_serializer(path)
                expect_div = {str(d["descriptor"]): int(d["id"]) for d in divs}
                expect_unit = {str(u["descriptorName"]): int(u["id"]) for u in units}
                div_ok = parsed["divisions"] == expect_div
                unit_ok = parsed["units"] == expect_unit
                serializer_ok = div_ok and unit_ok
                detail = "DivisionIds %d 项、UnitIds %d 项；提取结果 %d/%d 项" % (
                    len(parsed["divisions"]), len(parsed["units"]), len(expect_div), len(expect_unit))
                if not div_ok:
                    detail += "；DivisionIds 不一致"
                if not unit_ok:
                    detail += "；UnitIds 不一致"
                checks.append({"key": "serializer", "ok": serializer_ok,
                               "text": "DeckSerializer.ndf 与提取结果双向一致：%s。" % detail})
            except Exception as exc:
                checks.append({"key": "serializer", "ok": False,
                               "text": "DeckSerializer.ndf 解析失败：%s" % exc})

    # 用真实新数据构造卡组，跑 guardcore / agent.warno_agent / web.deck_engine 冒烟
    try:
        import guardcore
        old_ids = {int(x) for x in (new.get("_old_division_ids") or [])}
        candidates = [int(d["id"]) for d in divs if d.get("playable") and str(d["id"]) in new["div_packs"]]
        # 优先用本次新增的师团（多个时取最大 ID），没有新增时才退回任意可玩师。
        new_only = [did for did in candidates if did not in old_ids]
        div_id = max(new_only) if new_only else (max(candidates) if candidates else None)
        desc_to_uid = {str(u["descriptorName"]): int(u["id"]) for u in units}
        old_uids = {int(x) for x in (new.get("_old_unit_ids") or [])}
        sample = []
        if div_id is not None:
            pack_rows = []
            for desc, pk in (new["div_packs"][str(div_id)].get("packs") or {}).items():
                uid = desc_to_uid.get(desc)
                if uid:
                    pack_rows.append((uid, pk))
            # 优先用本次新增的单位，确保冒烟覆盖新卡池条目。
            pack_rows.sort(key=lambda row: (row[0] in old_uids, row[0]))
            for uid, pk in pack_rows:
                if len(sample) >= 2:
                    break
                if not pk.get("n"):
                    continue
                mult = pk.get("mult") or []
                if not mult or float(mult[0]) <= 0:
                    continue
                transports = pk.get("transports") or []
                if 0 in transports:
                    tid = 0
                elif transports:
                    tid = int(transports[0])
                else:
                    continue
                sample.append({"xp": 0, "uid": uid, "tid": tid})
        if not sample:
            raise RuntimeError("找不到可用的新师/新卡池用于冒烟")
        unit_w = max(11, max(max(c["uid"], c["tid"]) for c in sample).bit_length())
        deck = {"version": 3, "modded": 0, "division": div_id, "cards": sample,
                "xpW": 2, "unitW": unit_w, "tail": "000010"}
        code = guardcore.serialize_deck(deck)
        parsed = guardcore.parse_deck(code)
        roundtrip_ok = (parsed["division"] == div_id and
                        [{"xp": c["xp"], "uid": c["uid"], "tid": c["tid"]} for c in parsed["cards"]] == sample)
        checks.append({"key": "guardcore", "ok": roundtrip_ok,
                       "text": "guardcore.py 编解码往返：%s（师 #%s，%d 张卡，卡组码 %s）"
                               % ("通过" if roundtrip_ok else "失败", div_id, len(sample), code)})

        agent_codec_ok = False
        agent_note = ""
        try:
            spec = importlib.util.spec_from_file_location("_warno_agent_codec", ROOT / "agent" / "warno_agent.py")
            mod = importlib.util.module_from_spec(spec)
            spec.loader.exec_module(mod)
            agent_parsed = mod.parse_deck(code)
            agent_ok = (agent_parsed["division"] == div_id and
                        [{"xp": c["xp"], "uid": c["uid"], "tid": c["tid"]} for c in agent_parsed["cards"]] == sample)
            agent_reencoded = mod.serialize_deck(parsed)
            agent_codec_ok = agent_ok and agent_reencoded == code
            agent_note = "编解码一致" if agent_codec_ok else "解析或重编码不一致"
        except Exception as exc:
            agent_note = "导入/执行失败：%s" % exc
        checks.append({"key": "agent", "ok": agent_codec_ok,
                       "text": "agent/warno_agent.py 与 guardcore.py 编解码：%s（%s）"
                               % ("完全一致" if agent_codec_ok else "不一致", agent_note)})

        guard_ok = False
        guard_note = ""
        try:
            banned = sample[0]["uid"]
            res = guardcore.guard_filter(code, {banned})
            decision = guardcore.guard_decision(res, {div_id: {"playable": True}})
            guard_ok = (res.get("ok") and res.get("removedCount") == 1 and
                        not res.get("emptied") and decision == "push")
            guard_note = "禁 #%d 移除 %s 张，决策 %s" % (banned, res.get("removedCount"), decision)
        except Exception as exc:
            guard_note = "执行失败：%s" % exc
        checks.append({"key": "deck_guard", "ok": guard_ok,
                       "text": "DeckGuard 冒烟：%s（%s）" % ("通过" if guard_ok else "失败", guard_note)})

        engine_ok = False
        engine_note = ""
        try:
            payload_dir = new.get("_payload_dir")
            if not payload_dir:
                raise RuntimeError("缺少新 payload 目录")
            if str(ROOT / "web") not in sys.path:
                sys.path.insert(0, str(ROOT / "web"))
            import deck_engine
            engine = deck_engine.DeckEngine(meta_dir=str(Path(payload_dir) / "meta"))
            enc = {}
            for cards in (sample, sample[:1]):
                enc = engine.validate_and_encode(div_id, cards)
                if enc.get("ok"):
                    break
            if enc.get("ok"):
                dec = engine.decode_deck(enc["deck_code"])
                engine_ok = bool(dec.get("ok")) and int(dec.get("division") or 0) == int(div_id)
                engine_note = "编码 %s，解码师 #%s" % (enc["deck_code"], dec.get("division"))
            else:
                engine_note = "编码失败：" + "；".join(enc.get("errors") or [])
        except Exception as exc:
            engine_note = "执行失败：%s" % exc
        checks.append({"key": "deck_engine", "ok": engine_ok,
                       "text": "web/deck_engine.py 用新数据编码/解码：%s（%s）"
                               % ("通过" if engine_ok else "失败", engine_note)})
    except Exception as exc:
        checks.append({"key": "codec", "ok": False, "text": "编解码冒烟失败：%s" % exc})
    return checks


def render_deploy_plan_lines(deploy_plan: dict) -> list[str]:
    """把上线判定整理成 Markdown 表格 + 摘要行。"""
    if not deploy_plan:
        return []
    web_need = bool(deploy_plan.get("web_sync_needed"))
    agent_need = bool(deploy_plan.get("agent_sync_needed"))
    changed_json = deploy_plan.get("web_changed_json") or []
    agent_files = deploy_plan.get("agent_changed_files") or []
    if deploy_plan.get("skip_images"):
        image_note = "图片比对已跳过"
    else:
        image_note = "图片 新增 %d / 修改 %d / 移除 %d" % (
            int(deploy_plan.get("web_images_added") or 0),
            int(deploy_plan.get("web_images_modified") or 0),
            int(deploy_plan.get("web_images_removed") or 0),
        )
    web_reason = "JSON 变动 %d 个：%s；%s" % (
        len(changed_json),
        "、".join(str(x) for x in changed_json[:8]) + (" 等" if len(changed_json) > 8 else "")
        if changed_json else "无",
        image_note,
    )
    agent_reason = (
        "变动文件：%s" % "、".join(str(x) for x in agent_files)
        if agent_files else "divisions_meta.json / unit_names.json 零变动"
    )
    lines = [
        "## 上线判定（阶段 3 / 阶段 4）",
        "",
        "| 阶段 | 目标 | 判定 | 依据 |",
        "| --- | --- | --- | --- |",
        "| 阶段 3 | VPS1 `warno-web` + CDN | %s | %s |"
        % ("**需要同步**" if web_need else "**无需同步**", _md(web_reason)),
        "| 阶段 4 | VPS1/VPS3 `warno-agent` | %s | %s |"
        % ("**需要同步**" if agent_need else "**无需同步**", _md(agent_reason)),
        "",
    ]
    for line in deploy_plan.get("summary_lines") or []:
        lines.append("- %s" % line)
    lines.append("")
    return lines


def render_diff_report(old: dict, new: dict, runtime: dict, checks: list[dict],
                       skip_images: bool = False, deploy_plan: dict | None = None) -> str:
    """生成 data/shared_export/diff_report.md 的 Markdown 文本。"""
    old_manifest, new_manifest = old["manifest"], new["manifest"]
    old_rev = old_manifest.get("revision")
    new_rev = new_manifest.get("revision")
    old_ver = old_manifest.get("data_version") or "（无）"
    new_ver = new_manifest.get("data_version") or "（无）"
    generated_at = int(new_manifest.get("generated_at") or time.time())

    units = _diff_units(old, new)
    divisions = _diff_divisions(old, new, runtime)
    pool = _diff_pool(old["div_packs"], new["div_packs"])
    maps = _diff_maps(old, new)
    old_counts = old_manifest.get("counts") or {}
    new_counts = new_manifest.get("counts") or {}
    old_images, new_images = old["images"], new["images"]
    if skip_images:
        new_images = dict(old_images)

    def total_row(label, a, b):
        return "| %s | %d | %d | %s |" % (label, a, b, _delta(a, b))

    lines = [
        "# WARNO 游戏数据差异报告",
        "",
        "- 生成时间：%s" % time.strftime("%Y-%m-%d %H:%M:%S", time.localtime(generated_at)),
        "- 游戏 revision：%s → %s" % (old_rev, new_rev),
        "- 数据版本：%s → %s" % (old_ver, new_ver),
    ]
    if skip_images:
        lines.append("- 注意：本次使用 `--skip-images`，图片数量沿用本地现有数据。")
    lines.append("")
    if deploy_plan:
        lines += render_deploy_plan_lines(deploy_plan)
    else:
        lines.append("")
    lines += [
        "## 总数变化",
        "",
        "| 项目 | 旧 | 新 | 增减 |",
        "| --- | ---: | ---: | ---: |",
        total_row("单位", len(old["unit_names"]), len(new["unit_names"])),
        total_row("全量师团", len(old["divisions_meta"]), len(new["divisions_meta"])),
        total_row("可玩师团（卡池）", len(old["div_packs"]), len(new["div_packs"])),
        total_row("地图", len(old["maps"]), len(new["maps"])),
        total_row("单位卡图", old_images["units"], new_images["units"]),
        total_row("师徽", old_images["divisions"], new_images["divisions"]),
        total_row("缺图", old_images["missing"], new_images["missing"]),
        "",
        "## 师团变化",
        "",
        "- 新增 %d 个、移除 %d 个、改名 %d 个。"
        % (len(divisions["added"]), len(divisions["removed"]), len(divisions["renamed"])),
        "",
        "### 新增师团（全量）",
        "",
    ]
    if divisions["added"]:
        lines += ["| ID | CFG | 英文名 | 中文名 | 阵营 | 国家 | 可玩 | 最大 AP |",
                  "| ---: | --- | --- | --- | --- | --- | --- | ---: |"]
        for did in divisions["added"]:
            d = divisions["details"].get(int(did), {})
            lines.append("| %s | %s | %s | %s | %s | %s | %s | %s |" % (
                did, _md(d.get("cfg")), _md(d.get("name")), _md(d.get("zh")),
                _md(d.get("co")), _md(d.get("country")),
                "是" if d.get("playable") else "否", _md(d.get("maxActivationPoints"))))
    else:
        lines.append("无。")
    lines += ["", "### 移除师团（全量）", ""]
    if divisions["removed"]:
        lines += ["| ID | 英文名 | 中文名 |", "| ---: | --- | --- |"]
        for did in divisions["removed"]:
            info = old["div_packs"].get(did) or {}
            lines.append("| %s | %s | %s |" % (did, _md(info.get("name")), _md(info.get("zh"))))
    else:
        lines.append("无。")
    lines += ["", "### 改名师团", ""]
    if divisions["renamed"]:
        lines += ["| ID | 旧英文名 | 新英文名 | 旧中文名 | 新中文名 |", "| ---: | --- | --- | --- | --- |"]
        for did, on, oz, nn, nz in divisions["renamed"]:
            lines.append("| %s | %s | %s | %s | %s |" % (did, _md(on), _md(nn), _md(oz), _md(nz)))
    else:
        lines.append("无。")

    lines += [
        "",
        "## 单位变化",
        "",
        "- 新增 %d 个、移除 %d 个、改名 %d 个；价格变动：上涨 %d、下降 %d。"
        % (len(units["added"]), len(units["removed"]), len(units["renamed"]),
           units["price_up"], units["price_down"]),
        "",
        "### 新增单位",
        "",
    ]
    if units["added"]:
        shown = units["added"][:50]
        lines.append("共 %d 个，列出前 %d 个（其余可在 units.json 中查）。" % (len(units["added"]), len(shown)))
        lines += ["", "| ID | 英文名 | 描述符 | 价格 | 分类 | 国家 |",
                  "| ---: | --- | --- | ---: | --- | --- |"]
        for uid in shown:
            price = (new["unit_prices"].get(uid) or {})
            desc = new["unit_desc"].get(uid) or ""
            country = ""
            for u in runtime.get("units_detail") or []:
                if int(u["id"]) == int(uid):
                    country = u.get("country") or ""
                    break
            lines.append("| %s | %s | %s | %s | %s | %s |" % (
                uid, _md(new["unit_names"].get(uid)), _md(desc), _md(price.get("price")),
                _md(price.get("cat")), _md(country)))
        if len(units["added"]) > len(shown):
            lines.append("")
            lines.append("> 其余 %d 个新增单位请直接查询 `data/shared_export/units.json`。"
                         % (len(units["added"]) - len(shown)))
    else:
        lines.append("无。")
    lines += ["", "### 移除单位", ""]
    if units["removed"]:
        lines += ["| ID | 英文名 | 描述符 |", "| ---: | --- | --- |"]
        for uid in units["removed"]:
            lines.append("| %s | %s | %s |" % (
                uid, _md(old["unit_names"].get(uid)), _md(old["unit_desc"].get(uid))))
    else:
        lines.append("无。")
    lines += ["", "### 改名单位", ""]
    if units["renamed"]:
        lines += ["| ID | 旧名 | 新名 |", "| ---: | --- | --- |"]
        for uid in units["renamed"]:
            lines.append("| %s | %s | %s |" % (
                uid, _md(old["unit_names"].get(uid)), _md(new["unit_names"].get(uid))))
    else:
        lines.append("无。")
    lines += ["", "### 价格变动（代表例子）", ""]
    lines.append("共 %d 个单位价格变化。" % len(units["price_rows"]))
    if units["price_rows"]:
        lines += ["", "| ID | 单位 | 旧价 | 新价 | 变化 |", "| ---: | --- | ---: | ---: | ---: |"]
        for uid, a, b in units["price_rows"][:10]:
            lines.append("| %s | %s | %d | %d | %+d |" % (
                uid, _md(new["unit_names"].get(uid)), a, b, b - a))

    lines += [
        "",
        "## 卡池与平衡（div_packs.json 对比）",
        "",
        "- 卡池变动师团：%d / %d；新增卡池师团 %d、移除卡池师团 %d。"
        % (pool["changed_divs"], pool["common_divs"], len(pool["added_div"]), len(pool["removed_div"])),
        "- (师, 单位) 卡池条目：新增 %d 条、移除 %d 条。"
        % (pool["entries_added"], pool["entries_removed"]),
        "- max_cards 变动 %d 条、n 变动 %d 条、mult 变动 %d 条、transports 变动 %d 条。"
        % (pool["fields"]["max_cards"], pool["fields"]["n"],
           pool["fields"]["mult"], pool["fields"]["transports"]),
        "- 激活点矩阵（costs）变动 %d 条（师, 类别），涉及 %d 个师团；max AP 变动 %d 个师团。"
        % (pool["cost_rows"], pool["cost_divs"], pool["max_changed"]),
        "",
        "### 变化最明显 Top 15 师团",
        "",
    ]
    if pool["top"]:
        lines += ["| # | 师团 | ID | max_cards | n | mult | transports | costs | 卡池条目 | max AP | 合计 |",
                  "| ---: | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |"]
        for rank, (did, weight) in enumerate(pool["top"], 1):
            info = pool["new_packs"].get(did) or {}
            pa = (pool["old_packs"].get(did) or {}).get("packs") or {}
            pb = info.get("packs") or {}
            counts = {"max_cards": 0, "n": 0, "mult": 0, "transports": 0}
            for desc in set(pa) & set(pb):
                for field in counts:
                    if pa[desc].get(field) != pb[desc].get(field):
                        counts[field] += 1
            ca = (pool["old_packs"].get(did) or {}).get("costs") or {}
            cb = info.get("costs") or {}
            cost_rows = sum(1 for cat in set(ca) | set(cb) if ca.get(cat) != cb.get(cat))
            entry_changes = len(set(pa) - set(pb)) + len(set(pb) - set(pa))
            max_changed = 1 if (pool["old_packs"].get(did) or {}).get("max") != info.get("max") else 0
            lines.append("| %d | %s | %s | %d | %d | %d | %d | %d | %d | %d | %d |" % (
                rank, _md(info.get("zh") or info.get("name")), did,
                counts["max_cards"], counts["n"], counts["mult"], counts["transports"],
                cost_rows, entry_changes, max_changed, weight))
    else:
        lines.append("无。")

    lines += [
        "",
        "## 地图变化",
        "",
        "- 新增 %d 张、移除 %d 张、改名 %d 张。"
        % (len(maps["added"]), len(maps["removed"]), len(maps["renamed"])),
        "",
        "### 新增地图（全量）",
        "",
    ]
    if maps["added"]:
        lines += ["| 代码 | 英文名 | 中文名 | 模式 |", "| --- | --- | --- | --- |"]
        for code in maps["added"]:
            m = maps["new_map"][code]
            lines.append("| %s | %s | %s | %s |" % (
                _md(code), _md(m.get("name")), _md(m.get("zh")), _md(m.get("mode"))))
    else:
        lines.append("无。")
    lines += ["", "### 移除地图（全量）", ""]
    if maps["removed"]:
        lines += ["| 代码 | 英文名 | 中文名 | 模式 |", "| --- | --- | --- | --- |"]
        for code in maps["removed"]:
            m = maps["old_map"][code]
            lines.append("| %s | %s | %s | %s |" % (
                _md(code), _md(m.get("name")), _md(m.get("zh")), _md(m.get("mode"))))
    else:
        lines.append("无。")
    lines += ["", "### 改名的地图", ""]
    if maps["renamed"]:
        lines += ["| 代码 | 旧英文名 | 新英文名 | 旧中文名 | 新中文名 |",
                  "| --- | --- | --- | --- | --- |"]
        for code, a, b in maps["renamed"]:
            lines.append("| %s | %s | %s | %s | %s |" % (
                _md(code), _md(a.get("name")), _md(b.get("name")), _md(a.get("zh")), _md(b.get("zh"))))
    else:
        lines.append("无。")

    lines += ["", "## 编解码与保安自检", ""]
    for chk in checks:
        lines.append("- [%s] %s" % ("通过" if chk.get("ok") else "失败", chk.get("text") or chk.get("key")))
    lines.append("")
    return "\n".join(lines)


def publish_shared_export(bundle: dict, old_root: Path | None = None,
                          export_dir: Path | None = None,
                          archive: dict | None = None,
                          deploy_plan: dict | None = None,
                          write: bool = True) -> dict:
    """在覆盖本地旧数据前生成 shared_export 与 diff_report（临时目录写入后原子替换）。"""
    old_root = Path(old_root) if old_root is not None else ROOT
    payload_dir = Path(bundle["payload_dir"])
    runtime = bundle["runtime"]
    manifest = bundle["manifest"]
    export_dir = Path(export_dir) if export_dir is not None else old_root / "data" / "shared_export"

    export = assemble_shared_export(
        runtime,
        revision=int(manifest["revision"]),
        data_version=str(bundle["data_version"]),
        generated_at=int(manifest["generated_at"]),
    )

    old_snap = snapshot_from_dirs(old_root / "meta", old_root / "data" / "maps_pool.json",
                                  old_root / "web" / "images")
    new_snap = snapshot_from_dirs(payload_dir / "meta", payload_dir / "data" / "maps_pool.json",
                                  payload_dir / "images")
    # 兼容性冒烟需要知道哪些师团是本次新增的，仅用于挑选样例
    new_snap["_old_division_ids"] = sorted(old_snap["divisions_meta"], key=lambda k: int(k))
    new_snap["_old_unit_ids"] = sorted(old_snap["unit_names"], key=lambda k: int(k))
    new_snap["_payload_dir"] = str(payload_dir)
    source_dir = Path(bundle["source_dir"]) if bundle.get("source_dir") else None
    checks = compatibility_checks(new_snap, runtime, source_dir,
                                  new_snap["div_packs"])
    if deploy_plan is None:
        deploy_plan = compute_deploy_plan(
            old_root, payload_dir, skip_images=bool(bundle.get("skip_images"))
        )
    archive_info = archive if archive is not None else (bundle.get("archive") or {})
    report = render_diff_report(
        old_snap, new_snap, runtime, checks,
        skip_images=bool(bundle.get("skip_images")),
        deploy_plan=deploy_plan,
    )
    controller_diff = build_controller_diff(
        old_snap, new_snap, runtime, checks,
        deploy_plan=deploy_plan, archive=archive_info,
    )

    if write:
        export_dir.parent.mkdir(parents=True, exist_ok=True)
        tmp = Path(tempfile.mkdtemp(prefix=".shared-export-", dir=str(export_dir.parent)))
        try:
            _write_json(tmp / "units.json", export["units"], pretty=True)
            _write_json(tmp / "divisions.json", export["divisions"], pretty=True)
            _write_json(tmp / "manifest.json", export["manifest"], pretty=True)
            (tmp / "diff_report.md").write_text(report, encoding="utf-8")
            _write_json(tmp / "deploy_plan.json", deploy_plan, pretty=True)
            _write_json(tmp / "controller_diff.json", controller_diff, pretty=False)
            export_dir.mkdir(parents=True, exist_ok=True)
            for name in SHARED_EXPORT_FILES:
                os.replace(tmp / name, export_dir / name)
        finally:
            shutil.rmtree(tmp, ignore_errors=True)

    return {"export_dir": export_dir, "diff_report": export_dir / "diff_report.md",
            "checks": checks, "export": export, "deploy_plan": deploy_plan,
            "controller_diff": controller_diff, "archive": archive_info,
            "report_text": report}


def print_diff_summary(new_payload: Path):
    """对比新提取的数据与本地当前 meta/maps/images，打印清晰摘要。"""
    old = snapshot_from_dirs(ROOT / "meta", ROOT / "data" / "maps_pool.json", ROOT / "web" / "images")
    new = snapshot_from_dirs(Path(new_payload) / "meta", Path(new_payload) / "data" / "maps_pool.json",
                             Path(new_payload) / "images")
    units = _diff_units(old, new)
    divs = _diff_divisions(old, new, {"divisions_detail": []})
    maps = _diff_maps(old, new)
    print("\n=== 本地数据变更对比 ===")
    print("  单位：总数 %d（新增 +%d，移除 -%d，改名 %d，价格变动 %d）" % (
        len(new["unit_names"]), len(units["added"]), len(units["removed"]),
        len(units["renamed"]), len(units["price_rows"])))
    print("  师团：全量 %d（新增 +%d，移除 -%d）；可玩卡池 %d" % (
        len(new["divisions_meta"]), len(divs["added"]), len(divs["removed"]), len(new["div_packs"])))
    print("  地图：总数 %d（新增 +%d，移除 -%d，改名 %d）" % (
        len(new["maps"]), len(maps["added"]), len(maps["removed"]), len(maps["renamed"])))


# ---------------------------------------------------------------------------
# 本地落盘
# ---------------------------------------------------------------------------

def apply_local(payload_dir: Path, root: Path | None = None):
    """备份后原子替换本地 meta/、maps_pool.json（两份）、agent/ 元数据与 web/images/。"""
    root = Path(root) if root is not None else ROOT
    payload_dir = Path(payload_dir)
    ts = time.strftime("%Y%m%d-%H%M%S")
    bak_root = root / "data" / ".sync_backups" / ("local-bak-" + ts)
    bak_root.mkdir(parents=True, exist_ok=True)
    if (root / "meta").is_dir():
        shutil.copytree(root / "meta", bak_root / "meta", dirs_exist_ok=True)
    if (root / "data" / "maps_pool.json").is_file():
        (bak_root / "data").mkdir(parents=True, exist_ok=True)
        shutil.copy2(root / "data" / "maps_pool.json", bak_root / "data" / "maps_pool.json")
    if (root / "agent").is_dir():
        (bak_root / "agent").mkdir(parents=True, exist_ok=True)
        for name in AGENT_SYNC_FILES:
            if (root / "agent" / name).is_file():
                shutil.copy2(root / "agent" / name, bak_root / "agent" / name)
    if (root / "web" / "images").is_dir():
        shutil.copytree(root / "web" / "images", bak_root / "images", dirs_exist_ok=True)

    for src in payload_dir.rglob("*"):
        if not src.is_file():
            continue
        rel = src.relative_to(payload_dir).as_posix()
        if rel.startswith("images/"):
            dst = root / "web" / rel
        else:
            dst = root / rel
        _atomic_copy(src, dst)

    # agent/ 采集器元数据必须与 meta/ 完全一致（VPS1/VPS3 上保安/阵营判定依赖它）
    for name in AGENT_SYNC_FILES:
        src = root / "meta" / name
        if not src.is_file():
            continue
        dst = root / "agent" / name
        _atomic_copy(src, dst)
        if src.read_bytes() != dst.read_bytes():
            raise RuntimeError("agent/%s 与 meta/%s 同步后不一致" % (name, name))

    print("[6/6] 已完成本地全量替换（旧数据备份于：%s）" % bak_root)
    print("      已同步 meta/maps_pool.json 与 data/maps_pool.json，并更新 agent/%s"
          % "、agent/".join(AGENT_SYNC_FILES))


class _SyncClient(object):
    def __init__(self, base_url: str):
        self.base_url = base_url.rstrip("/")
        self.cj = http.cookiejar.CookieJar()
        self.opener = urllib.request.build_opener(urllib.request.HTTPCookieProcessor(self.cj))

    def request(self, method: str, path: str, body: dict | None = None) -> dict:
        data = json.dumps(body, ensure_ascii=False, separators=(",", ":")).encode("utf-8") if body is not None else None
        headers = {"Content-Type": "application/json"} if data is not None else {}
        req = urllib.request.Request(self.base_url + path, data=data, method=method, headers=headers)
        try:
            with self.opener.open(req, timeout=60) as resp:
                return json.loads(resp.read().decode("utf-8"))
        except urllib.error.HTTPError as exc:
            raw = exc.read().decode("utf-8", "replace")
            raise RuntimeError("HTTP %d %s: %s" % (exc.code, path, raw))


def push_to_server(base_url: str, username: str, password: str, bundle: dict, full: bool):
    client = _SyncClient(base_url)
    print("[6/6] 正在登录服务器 %s ..." % base_url)
    login = client.request("POST", "/api/auth/login", {"username": username, "password": password})
    if not login.get("ok"):
        raise RuntimeError("登录失败: %s" % login)

    remote = client.request("GET", "/api/admin/data-manifest")
    remote_files = (remote.get("manifest") or {}).get("files") or {}

    payload_dir: Path = bundle["payload_dir"]
    files_map = {rel: sha for rel, sha in bundle["files"].items() if PUSH_PATH_RE.match(rel)}
    if full:
        to_upload = sorted(files_map.keys())
    else:
        to_upload = sorted(rel for rel, sha in files_map.items() if remote_files.get(rel) != sha)

    print("      服务端版本：%s -> 新版本：%s" % (remote.get("data_version"), bundle["data_version"]))
    print("      需上传文件：%d / %d 个（%s模式）" % (len(to_upload), len(files_map), "全量" if full else "增量哈希对比"))
    if (not full and len(to_upload) == 0
            and remote.get("data_version") == bundle["data_version"]):
        print("      服务端已是同一 data_version 且无文件差异，跳过 begin/commit 事务。")
        return

    begin = client.request("POST", "/api/admin/data-sync", {
        "action": "begin",
        "data_version": bundle["data_version"],
        "full": full,
    })
    tx_id = begin["tx_id"]

    # 分批上传（每批最多 40 个文件或 3 MB 原始字节）
    batch = []
    batch_bytes = 0
    uploaded = 0

    def _flush():
        nonlocal batch, batch_bytes, uploaded
        if not batch:
            return
        client.request("POST", "/api/admin/data-sync", {
            "action": "upload",
            "tx_id": tx_id,
            "files": batch,
        })
        uploaded += len(batch)
        print("      已上传 %d / %d ..." % (uploaded, len(to_upload)))
        batch = []
        batch_bytes = 0

    for rel in to_upload:
        raw = (payload_dir / rel).read_bytes()
        if batch and (len(batch) >= 40 or batch_bytes + len(raw) > 3 * 1024 * 1024):
            _flush()
        batch.append({
            "path": rel,
            "sha256": files_map[rel],
            "content_b64": base64.b64encode(raw).decode("ascii"),
        })
        batch_bytes += len(raw)
    _flush()

    commit = client.request("POST", "/api/admin/data-sync", {
        "action": "commit",
        "tx_id": tx_id,
        "data_version": bundle["data_version"],
        "full": full,
        "manifest": bundle["manifest"],
    })
    print(
        "      推送成功！服务端已热重载至 %s（应用 %d 个文件，旧版备份：%s）"
        % (commit["data_version"], commit["applied"], commit["backup"])
    )


def main(argv=None):
    ap = argparse.ArgumentParser(description="WARNO 一键全量重提游戏数据并同步至本地/VPS1")
    ap.add_argument("--game", default=DEFAULT_GAME_DIR, help="WARNO 游戏安装目录（默认 %s）" % DEFAULT_GAME_DIR)
    ap.add_argument("--local-only", action="store_true", help="仅更新本地项目 meta/、data/maps_pool.json 与 web/images/")
    ap.add_argument("--push", default="", help="推送目标网页端根地址（如 https://example.xyz）")
    ap.add_argument("--push-only", action="store_true", help="仅推送线上，不落盘更新本地数据")
    ap.add_argument("--user", default="2779304136", help="超级管理员登录账号")
    ap.add_argument("--password", default="", help="超级管理员密码（留空则交互提示输入）")
    ap.add_argument("--full", action="store_true", help="强制全量推送全部文件并清理旧图")
    ap.add_argument("--skip-images", action="store_true", help="跳过 WebP 图片提取（仅提 JSON 规则）")
    ap.add_argument("--no-archive", action="store_true", help="不归档源包（默认归档到 data/game_archives/r<rev>）")
    ap.add_argument("--check-only", action="store_true", help="只看不改：全量临时解包、自检、差异与上线判定，不写任何本地文件")
    ap.add_argument("--no-pause", action="store_true", help="命令行批处理用：结束后不 pause（由 .cmd 处理）")
    a = ap.parse_args(argv)

    if a.check_only and a.push:
        print("[ERROR] --check-only 与 --push 互斥：--check-only 模式下不允许推送线上。")
        return 2
    if a.push_only and not a.push:
        print("[ERROR] --push-only 需要同时指定 --push <URL>。")
        return 2

    game_dir = Path(a.game)
    with tempfile.TemporaryDirectory(prefix="warno-full-sync-") as td:
        bundle = extract_full_to_staging(game_dir, Path(td), skip_images=a.skip_images)
        print_diff_summary(bundle["payload_dir"])
        revision = int(bundle["manifest"]["revision"])
        if a.check_only:
            archive_info = {
                "status": "skipped_check_only",
                "revision": revision,
                "dir": str(ROOT / "data" / "game_archives" / ("r%d" % revision)),
                "files": [],
            }
        elif a.push_only:
            archive_info = {
                "status": "skipped_push_only",
                "revision": revision,
                "dir": str(ROOT / "data" / "game_archives" / ("r%d" % revision)),
                "files": [],
            }
        elif a.no_archive:
            archive_info = {
                "status": "disabled",
                "revision": revision,
                "dir": "",
                "files": [],
            }
        else:
            archive_info = archive_game_sources(game_dir, revision)
        bundle["archive"] = archive_info
        print("[5/6] %s data/shared_export 与差异报告..." % (
            "计算（--check-only 不写入）" if a.check_only
            else ("计算（--push-only 不落盘本地）" if a.push_only else "生成")
        ))
        published = publish_shared_export(
            bundle, old_root=ROOT, archive=archive_info,
            write=not (a.check_only or a.push_only),
        )
        deploy_plan = published.get("deploy_plan") or {}
        if not a.check_only and not a.push_only:
            print("      源包归档：%s" % archive_info.get("status"))
            print("      已写入：%s" % published["export_dir"])
            print("      差异报告：%s" % published["diff_report"])
        print("      阶段 3 / 阶段 4 上线判定：")
        for line in deploy_plan.get("summary_lines") or []:
            print("        - %s" % line)
        if a.check_only:
            print("      （--check-only：未写入 meta/、maps_pool、agent/、web/images、备份、归档或 shared_export）")
            return 0
        if a.push:
            pw = a.password or getpass.getpass("请输入超级管理员 %s 的密码: " % a.user)
            push_to_server(a.push, a.user, pw, bundle, full=a.full)
            if not a.push_only:
                apply_local(bundle["payload_dir"])
        else:
            apply_local(bundle["payload_dir"])
    return 0


if __name__ == "__main__":
    sys.exit(main())
