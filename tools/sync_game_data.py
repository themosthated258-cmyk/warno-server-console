# -*- coding: utf-8 -*-
"""WARNO 客户端全量游戏数据一键重提与原子热更新工具。

特性：
  1. 每次运行均在全新临时目录从头 100% 重提（绝不复用任何旧缓存），
     一次性提取全量地图（EN+ZH）、全量师规则（50 AP / 8 类格子 / max_cards / transports /
     base n × 4 级老练乘数）、全量单位（ID/名/价格/分类）以及 WebP 单位卡与师徽图片。
  2. 生成带 SHA-256 的 data_manifest.json 与 data_version（如 r212400-abcd1234）。
  3. 自动对比现有本地数据并打印清晰中文差异摘要。
  4. 支持：
     - --local-only（默认）：备份本地旧数据（.bak-<ts>）并原子替换本地 meta/、data/maps_pool.json、web/images/
     - --push <URL>：登录网页版超管接口，按 SHA-256 增量（或 --full 全量）分批推送到服务器，
       服务器端校验 SHA-256 后备份旧数据、原子热重载引擎并广播 SSE 刷新浏览器图片缓存。
"""

import argparse
import base64
import getpass
import hashlib
import http.cookiejar
import json
import os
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


def _sha256_bytes(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def _write_json(path: Path, obj, pretty: bool = False):
    path.parent.mkdir(parents=True, exist_ok=True)
    if pretty:
        text = json.dumps(obj, ensure_ascii=False, indent=2) + "\n"
    else:
        text = json.dumps(obj, ensure_ascii=False, separators=(",", ":"))
    path.write_bytes(text.encode("utf-8"))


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


def _build_runtime_meta(extracted: dict, maps_list: list[dict], existing_div_packs: dict) -> dict:
    units = extracted["units"]
    divisions = extracted["divisions"]
    div_zh = extracted["div_zh"]

    unit_names = {}
    unit_desc = {}
    unit_prices = {}
    desc_to_uid = {}

    for u in units:
        uid = int(u["id"])
        uid_s = str(uid)
        desc = u["descriptorName"]
        cat = str(u["factoryDescriptor"]).removeprefix("EFactory/")
        unit_names[uid_s] = u["name"]
        unit_desc[uid_s] = desc
        unit_prices[uid_s] = {"price": int(u["commandPoints"]), "cat": cat}
        desc_to_uid[desc] = uid

    divisions_meta = {}
    div_packs = {}

    for dv in divisions:
        did = int(dv["id"])
        did_s = str(did)
        alliance = str(dv.get("alliance") or "")
        coal = 1 if "PACT" in alliance.upper() else 0
        tags = dv.get("tags") or []
        has_packs = bool(dv.get("packs"))
        playable = bool(has_packs and "HIDDEN" not in tags)
        divisions_meta[did_s] = {"coal": coal, "playable": playable}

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

        en_name = dv.get("name") or ("Division #%d" % did)
        zh_name = div_zh.get(did_s) or ""
        if not zh_name or zh_name == en_name:
            old_zh = existing_div_packs.get(did_s)
            if isinstance(old_zh, dict) and old_zh.get("zh"):
                zh_name = old_zh["zh"]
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
        "divisions_meta": divisions_meta,
        "div_packs": div_packs,
        "maps": maps_list,
        "maps_pool": maps_pool,
    }


def extract_full_to_staging(game_dir: Path, staging_dir: Path, skip_images: bool = False) -> dict:
    """在全新 staging_dir 中执行 100% 干净全量重提。"""
    print("[1/5] 扫描 WARNO 客户端目录: %s" % game_dir)
    info = scan_installation(game_dir)
    revision = info["revision"]
    print("      检测到游戏版本 revision = %d" % revision)

    packages = PackageSet(game_dir, revision)
    raw_src = staging_dir / "_raw_sources"
    raw_src.mkdir(parents=True, exist_ok=True)

    print("[2/5] 从 base.zip / Transactions.dat / ZZ_1.dat 提取原始 NDF 与词典...")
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

    print("[3/5] 严格解析并校验全量单位与师规则 (Unit.txn + Division.txn + DivisionRules.ndf)...")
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
    _write_json(data_out / "maps_pool.json", runtime["maps_pool"], pretty=True)

    img_stats = {"units_extracted": 0, "units_missing_count": 0, "units_missing": [], "emblems_extracted": 0}
    if not skip_images:
        print("[4/5] 从 ZZ_1/ZZ_2/ZZ_3 提取单位卡与师徽并转为 WebP...")
        img_stats = build_webp_images(raw_src, img_out, packages, extracted["units"], extracted["divisions"])
        print(
            "      已生成 WebP 单位卡：%d 张（缺图 %d 张已记入清单）| 师徽：%d 张"
            % (img_stats["units_extracted"], img_stats["units_missing_count"], img_stats["emblems_extracted"])
        )
    else:
        print("[4/5] 已跳过图片提取（--skip-images）")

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
    }


def print_diff_summary(new_payload: Path):
    """对比新提取的数据与本地当前 meta/maps/images，打印清晰摘要。"""
    def _load(p: Path, default):
        try:
            return json.loads(p.read_text(encoding="utf-8"))
        except Exception:
            return default

    old_units = _load(ROOT / "meta" / "unit_names.json", {})
    new_units = _load(new_payload / "meta" / "unit_names.json", {})
    added_u = set(new_units) - set(old_units)
    removed_u = set(old_units) - set(new_units)
    renamed_u = {k for k in set(new_units) & set(old_units) if new_units[k] != old_units[k]}

    old_divs = _load(ROOT / "meta" / "divisions_meta.json", {})
    new_divs = _load(new_payload / "meta" / "divisions_meta.json", {})
    added_d = set(new_divs) - set(old_divs)
    removed_d = set(old_divs) - set(new_divs)

    old_maps = {m["code"] for m in (_load(ROOT / "data" / "maps_pool.json", {}).get("maps") or []) if m.get("code")}
    new_maps = {m["code"] for m in (_load(new_payload / "data" / "maps_pool.json", {}).get("maps") or []) if m.get("code")}

    print("\n=== 本地数据变更对比 ===")
    print("  单位：总数 %d（新增 +%d，移除 -%d，改名 %d）" % (len(new_units), len(added_u), len(removed_u), len(renamed_u)))
    print("  师池：总数 %d（新增 +%d，移除 -%d）" % (len(new_divs), len(added_d), len(removed_d)))
    print("  地图：总数 %d（新增 +%d，移除 -%d）" % (len(new_maps), len(new_maps - old_maps), len(old_maps - new_maps)))


def apply_local(payload_dir: Path):
    """备份当前本地 meta/、data/maps_pool.json、web/images/ 后原子替换。"""
    ts = time.strftime("%Y%m%d-%H%M%S")
    bak_root = ROOT / "data" / ".sync_backups" / ("local-bak-" + ts)
    bak_root.mkdir(parents=True, exist_ok=True)
    if (ROOT / "meta").is_dir():
        shutil.copytree(ROOT / "meta", bak_root / "meta", dirs_exist_ok=True)
    if (ROOT / "data" / "maps_pool.json").is_file():
        (bak_root / "data").mkdir(parents=True, exist_ok=True)
        shutil.copy2(ROOT / "data" / "maps_pool.json", bak_root / "data" / "maps_pool.json")
    if (ROOT / "web" / "images").is_dir():
        shutil.copytree(ROOT / "web" / "images", bak_root / "images", dirs_exist_ok=True)

    for src in payload_dir.rglob("*"):
        if not src.is_file():
            continue
        rel = src.relative_to(payload_dir).as_posix()
        if rel.startswith("images/"):
            dst = ROOT / "web" / rel
        else:
            dst = ROOT / rel
        dst.parent.mkdir(parents=True, exist_ok=True)
        tmp = dst.with_name(dst.name + ".tmp")
        shutil.copy2(src, tmp)
        os.replace(tmp, dst)
    print("[5/5] 已完成本地全量替换（旧数据备份于：%s）" % bak_root)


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
    print("[5/5] 正在登录服务器 %s ..." % base_url)
    login = client.request("POST", "/api/auth/login", {"username": username, "password": password})
    if not login.get("ok"):
        raise RuntimeError("登录失败: %s" % login)

    remote = client.request("GET", "/api/admin/data-manifest")
    remote_files = (remote.get("manifest") or {}).get("files") or {}

    payload_dir: Path = bundle["payload_dir"]
    files_map: dict = bundle["files"]
    if full:
        to_upload = sorted(files_map.keys())
    else:
        to_upload = sorted(rel for rel, sha in files_map.items() if remote_files.get(rel) != sha)

    print("      服务端版本：%s -> 新版本：%s" % (remote.get("data_version"), bundle["data_version"]))
    print("      需上传文件：%d / %d 个（%s模式）" % (len(to_upload), len(files_map), "全量" if full else "增量哈希对比"))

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
    ap.add_argument("--user", default="2779304136", help="超级管理员登录账号")
    ap.add_argument("--password", default="", help="超级管理员密码（留空则交互提示输入）")
    ap.add_argument("--full", action="store_true", help="强制全量推送全部文件并清理旧图")
    ap.add_argument("--skip-images", action="store_true", help="跳过 WebP 图片提取（仅提 JSON 规则）")
    a = ap.parse_args(argv)

    game_dir = Path(a.game)
    with tempfile.TemporaryDirectory(prefix="warno-full-sync-") as td:
        bundle = extract_full_to_staging(game_dir, Path(td), skip_images=a.skip_images)
        print_diff_summary(bundle["payload_dir"])
        if a.push:
            pw = a.password or getpass.getpass("请输入超级管理员 %s 的密码: " % a.user)
            push_to_server(a.push, a.user, pw, bundle, full=a.full)
        else:
            apply_local(bundle["payload_dir"])


if __name__ == "__main__":
    main()
