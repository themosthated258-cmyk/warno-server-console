# -*- coding: utf-8 -*-
"""从 WARNO 数据包选择性解码精灵图并直接压缩为 WebP（省流模式）。"""

import hashlib
import io
import os
import re
import tempfile
from collections import defaultdict
from pathlib import Path, PurePosixPath

from PIL import Image

from .atlas_parse import _objects, _read_atlas, _strings, _tables, parse_atlas
from .tgv import load_tgv


def _sha(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def _read_ndf(source: Path, name: str) -> str:
    return (Path(source) / "游戏NDF" / name).read_bytes().decode("utf-8-sig")


def _button_mapping(source: Path):
    mapping = {}
    for name in ("TacticalUnits.ndf", "BuildingDescriptors.ndf"):
        text = _read_ndf(source, name)
        exports = list(re.finditer(r"^export (Descriptor_Unit_\w+) is ", text, re.M))
        for i, match in enumerate(exports):
            end = exports[i + 1].start() if i + 1 < len(exports) else len(text)
            buttons = re.findall(r"ButtonTexture\s*=\s*'(\w+)'", text[match.end():end])
            if len(buttons) == 1:
                mapping[match[1]] = buttons[0]
    text = _read_ndf(source, "ButtonTexturesUnites.ndf")
    files = {}
    for button, filename in re.findall(r'\("(Texture_Button_Unit_\w+)".*?FileName\s*=\s*"([^"]+)"', text):
        files[button] = filename
    return mapping, files


def _division_emblems(source: Path):
    tex_text = _read_ndf(source, "DivisionTextures.ndf")
    emblems = dict(
        re.findall(
            r'(Texture_Division_Emblem_\w+)\s+is\s+TUIResourceTexture\s*\(\s*FileName\s*=\s*"([^"]+)"',
            tex_text,
        )
    )
    div_text = _read_ndf(source, "Divisions.ndf")
    exports = list(re.finditer(r"^(?:export )?(Descriptor_Deck_Division_\w+) is ", div_text, re.M))
    div_to_tok = {}
    for i, match in enumerate(exports):
        end = exports[i + 1].start() if i + 1 < len(exports) else len(div_text)
        tokens = re.findall(r'EmblemTexture\s*=\s*"([^"]+)"', div_text[match.end():end])
        if len(tokens) == 1:
            div_to_tok[match[1]] = tokens[0]
    return emblems, div_to_tok


def _tgv_name(resource: str, prefix: str, directory: str = "") -> str:
    if not resource.startswith(prefix) or not resource.endswith(".png"):
        raise ValueError("不支持的纹理路径: %s" % resource)
    return directory + resource.removeprefix(prefix)[:-4] + ".tgv"


def _atlas_index(packages, entries, tmp_dir: Path):
    candidates = defaultdict(list)
    for entry in sorted(entries):
        data, evidence = packages.read("ZZ_1", entry)
        apath = tmp_dir / (evidence["sha256"] + ".atlas")
        apath.write_bytes(data)
        sprites = parse_atlas(apath)
        raw, toc = _read_atlas(apath)
        tables = _tables(raw, toc)
        classes = _strings(tables["CLAS"], "CLAS")
        props = _strings(tables["PROP"], "PROP", True)
        strings = _strings(tables["STRG"], "STRG")
        objects = _objects(tables, classes, props, strings)
        normalized = ("AbsPos", classes.index("TTextureSmall")) not in props
        sizes = {
            v["TextureFileName"]: list(v["Size"])
            for cls, v in objects.values()
            if classes[cls] == "TTextureSmallContainer"
        }
        for sp in sprites:
            candidates[sp["name"]].append(
                dict(sp, normalized=normalized, container_size=sizes[sp["tex"]], atlas=entry, atlasSource=evidence)
            )
    index = {}
    for name, records in candidates.items():
        rev = max(r["atlasSource"]["revision"] for r in records)
        newest = [r for r in records if r["atlasSource"]["revision"] == rev]
        index[name] = newest[-1]
    return index


def _crop_sprite(sheet: Image.Image, sprite: dict) -> Image.Image:
    x, y = sprite["x"], sprite["y"]
    if sprite["normalized"]:
        x, y = x * sheet.width, y * sheet.height
    x, y, w, h = round(x), round(y), round(sprite["w"]), round(sprite["h"])
    return sheet.crop((x, y, x + w, y + h))


def _to_webp(img: Image.Image, size: tuple[int, int] | None = None, quality: int = 82) -> bytes:
    im = img.convert("RGBA")
    if size is not None:
        im = im.resize(size, Image.Resampling.LANCZOS)
    buf = io.BytesIO()
    im.save(buf, format="WEBP", quality=quality, method=4)
    return buf.getvalue()


def build_webp_images(source: Path, images_dir: Path, packages, units: list, divisions: list) -> dict:
    """将全部单位卡（220x112 WebP）与可玩师徽（128x128 WebP）提取到 images_dir。"""
    source, images_dir = Path(source), Path(images_dir)
    units_dir = images_dir / "units"
    divs_dir = images_dir / "divisions"
    units_dir.mkdir(parents=True, exist_ok=True)
    divs_dir.mkdir(parents=True, exist_ok=True)

    mapping, buttons = _button_mapping(source)
    emblems, div_to_tok = _division_emblems(source)
    atlas_entries = {
        name for name in packages.names("ZZ_1")
        if re.fullmatch(r"PC/Atlas/UnitIcons-[^/]+/TextureSmall\.atlas", name)
    }

    missing_units = []
    missing_emblems = []
    extracted_units = 0
    extracted_emblems = 0

    with tempfile.TemporaryDirectory(prefix="warno-img-") as td:
        tmp = Path(td)
        unit_index = _atlas_index(packages, atlas_entries, tmp)

        jobs = defaultdict(list)
        for u in units:
            uid = str(u["id"])
            desc = u["descriptorName"]
            btn = mapping.get(desc)
            res = buttons.get(btn) if btn else None
            sp = unit_index.get(res) if res else None
            if not sp:
                missing_units.append({"id": u["id"], "descriptor": desc, "name": u.get("name", "")})
                continue
            sheet = _tgv_name(sp["tex"], "ZZ:/")
            jobs[sheet].append((uid, sp))

        for sheet_entry, items in sorted(jobs.items()):
            data, _ = packages.read("ZZ_2", sheet_entry)
            tpath = tmp / "sheet.tgv"
            tpath.write_bytes(data)
            sheet, _ = load_tgv(tpath)
            try:
                for uid, sp in items:
                    crop = _crop_sprite(sheet, sp)
                    try:
                        webp = _to_webp(crop, size=(220, 112), quality=82)
                        (units_dir / ("%s.webp" % uid)).write_bytes(webp)
                        extracted_units += 1
                    finally:
                        crop.close()
            finally:
                sheet.close()

        emblem_jobs = defaultdict(list)
        for dv in divisions:
            if not dv.get("packs"):
                continue
            did = str(dv["id"])
            desc = dv["descriptor"]
            tok = div_to_tok.get(desc) or dv.get("emblemTexture")
            res = emblems.get(tok) if tok else None
            if not res:
                missing_emblems.append({"id": dv["id"], "descriptor": desc})
                continue
            entry = _tgv_name(res, "GameData:/", "PC/Texture/")
            emblem_jobs[entry].append(did)

        for entry, dids in sorted(emblem_jobs.items()):
            data, _ = packages.read("ZZ_3", entry)
            tpath = tmp / "emblem.tgv"
            tpath.write_bytes(data)
            img, _ = load_tgv(tpath)
            try:
                webp = _to_webp(img, size=(128, 128), quality=85)
                for did in dids:
                    (divs_dir / ("%s.webp" % did)).write_bytes(webp)
                    extracted_emblems += 1
            finally:
                img.close()

    return {
        "units_extracted": extracted_units,
        "units_missing_count": len(missing_units),
        "units_missing": missing_units[:50],
        "emblems_extracted": extracted_emblems,
        "emblems_missing": missing_emblems,
    }
