# -*- coding: utf-8 -*-
"""WARNO 客户端目录发现、版本校验、NDF/CNDF/语言包/地图名提取模块。"""

import hashlib
import json
import mmap
import os
import re
import zipfile
from pathlib import Path

from .edat import Edat
from .ndf_data import read_dictionary

NDF_FILES = (
    "TacticalUnits.ndf",
    "BuildingDescriptors.ndf",
    "DeckSerializer.ndf",
    "DeckPacks.ndf",
    "Divisions.ndf",
    "DivisionRules.ndf",
    "DivisionCostMatrix.ndf",
    "ButtonTexturesUnites.ndf",
    "DivisionTextures.ndf",
    "UISpecificCountriesInfos.ndf",
    "CommonTextures.ndf",
    "Factories.ndf",
)


def sha256(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def file_hash(path: Path) -> str:
    with Path(path).open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def revision_of(path: Path, base: Path) -> int:
    numbers = [int(part) for part in path.relative_to(base).parts[:-1] if part.isdecimal()]
    if not numbers:
        raise ValueError("无法识别安装包版本号: %s" % path)
    return max(numbers)


class PackageSet(object):
    def __init__(self, game: Path, revision: int):
        self.game = Path(game)
        self.base = self.game / "Data/PC"
        self.packs = {}
        for kind in ("ZZ_1", "ZZ_2", "ZZ_3"):
            paths = sorted(self.base.rglob(kind + ".dat"), key=lambda p: revision_of(p, self.base))
            seen, packs = set(), []
            for path in paths:
                number = revision_of(path, self.base)
                if number > revision:
                    continue
                if number in seen:
                    raise ValueError("重复的 %s 版本层: %s" % (kind, number))
                seen.add(number)
                packs.append(Edat(path))
            if not packs:
                raise FileNotFoundError("缺少 %s 数据包" % kind)
            self.packs[kind] = packs

    def names(self, kind: str) -> set:
        return set().union(*(pack.files.keys() for pack in self.packs[kind]))

    def read(self, kind: str, name: str):
        for pack in reversed(self.packs[kind]):
            if name in pack.files:
                data = pack.read(name)
                evidence = pack.evidence(name, data)
                evidence["revision"] = revision_of(pack.path, self.base)
                return data, evidence
        raise FileNotFoundError("数据包缺少资源 %s: %s" % (kind, name))

    def read_suffix(self, kind: str, suffix: str):
        for pack in reversed(self.packs[kind]):
            for entry in pack.files:
                if entry == suffix or entry.endswith("/" + suffix) or entry.endswith(suffix):
                    data = pack.read(entry)
                    evidence = pack.evidence(entry, data)
                    evidence["revision"] = revision_of(pack.path, self.base)
                    return data, evidence
        raise FileNotFoundError("数据包缺少后缀资源 %s: %s" % (kind, suffix))


def scan_installation(game: Path) -> dict:
    game = Path(game).resolve()
    exe = game / "WARNO.exe"
    if not exe.is_file():
        raise FileNotFoundError("未找到 WARNO.exe: %s" % exe)
    with exe.open("rb") as stream, mmap.mmap(stream.fileno(), 0, access=mmap.ACCESS_READ) as data:
        revisions = {int(m[1]) for m in re.finditer(rb"####SVNREVISION####(\d+)####SVNREVISION####", data)}
    if len(revisions) != 1:
        raise ValueError("WARNO.exe 版本号异常或缺失")
    revision = revisions.pop()
    tx = game / ("Data/PC/%d/Transactions.dat" % revision)
    if not tx.is_file():
        raise ValueError("WARNO.exe 与 Transactions.dat 版本不一致: %s" % revision)
    archive = game / "Mods/ModData/base.zip"
    if not archive.is_file():
        raise FileNotFoundError("缺少 Mods/ModData/base.zip: %s" % archive)
    return {
        "revision": revision,
        "game": str(game),
        "baseZipSHA256": file_hash(archive),
    }


def extract_sources(game: Path, source_dir: Path, packages: PackageSet, revision: int) -> dict:
    game, source_dir = Path(game), Path(source_dir)
    selected = {}
    archive = game / "Mods/ModData/base.zip"
    with zipfile.ZipFile(archive) as z:
        for name in NDF_FILES:
            candidates = [n for n in z.namelist() if n.replace("\\", "/").rsplit("/", 1)[-1] == name]
            if len(candidates) != 1:
                raise ValueError("ModData 中缺少或存在重复 NDF: %s" % name)
            data = z.read(candidates[0])
            selected["游戏NDF/" + name] = (data, {"archive": str(archive), "entry": candidates[0], "sha256": sha256(data)})

    tx = Edat(game / ("Data/PC/%d/Transactions.dat" % revision))
    for name in ("Unit.txn", "Division.txn"):
        member = "NDF/GFX/" + name
        data = tx.read(member)
        selected["游戏NDF/" + name] = (data, tx.evidence(member, data))

    for language in ("US", "SC"):
        try:
            data, evidence = packages.read("ZZ_1", "Localisation/Localisation/Core/UNITS-%s.dic" % language)
        except FileNotFoundError:
            data, evidence = packages.read_suffix("ZZ_1", "Localisation/Core/UNITS-%s.dic" % language)
        selected["语言包_SC/补丁_UNITS-%s.dic" % language] = (data, evidence)

    report = {}
    for relative, (data, evidence) in selected.items():
        path = source_dir / relative
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(data)
        report[relative] = evidence
    return report


def extract_maps(game: Path, packages: PackageSet) -> list[dict]:
    """从游戏根目录 MAPS.txt + ZZ_1.dat MAPS-US/SC.dic 直接提取官方中英地图列表。"""
    maps_txt = Path(game) / "MAPS.txt"
    if not maps_txt.is_file():
        raise FileNotFoundError("缺少 MAPS.txt: %s" % maps_txt)

    def _read_map_dic(lang: str) -> dict:
        try:
            raw, _ = packages.read("ZZ_1", "Localisation/Localisation/Core/MAPS-%s.dic" % lang)
        except FileNotFoundError:
            raw, _ = packages.read_suffix("ZZ_1", "Localisation/Core/MAPS-%s.dic" % lang)
        import tempfile
        with tempfile.NamedTemporaryFile(suffix=".dic", delete=False) as tf:
            tf.write(raw)
            tpath = Path(tf.name)
        try:
            return read_dictionary(tpath)
        finally:
            tpath.unlink(missing_ok=True)

    us_dic = _read_map_dic("US")
    sc_dic = _read_map_dic("SC")
    en_to_zh = {}
    for key, en_val in us_dic.items():
        sc_val = sc_dic.get(key, "")
        if en_val and sc_val:
            en_to_zh.setdefault(en_val.strip().upper(), sc_val.strip())

    out = []
    seen_codes = set()
    for line in maps_txt.read_text(encoding="utf-8-sig", errors="replace").splitlines():
        parts = line.strip().split()
        if not parts:
            continue
        code_idx = next((i for i, tok in enumerate(parts) if tok.startswith("_")), None)
        if code_idx is None or code_idx == 0:
            continue
        code = parts[code_idx]
        if code in seen_codes:
            continue
        seen_codes.add(code)
        en_name = " ".join(parts[:code_idx]).strip()
        mode = "CONQ" if "_CONQ" in code else ("DEST" if "_DEST" in code else "OTHER")
        zh_name = en_to_zh.get(en_name.upper(), "")
        out.append({
            "name": en_name,
            "code": code,
            "mode": mode,
            "zh": zh_name or en_name,
        })
    return out
