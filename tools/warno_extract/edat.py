# -*- coding: utf-8 -*-
"""Eugen .dat (edat v2 / v3) 只读前缀树索引读取器。"""

import hashlib
import struct
from pathlib import Path


def sha256_bytes(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def pathstr(p: Path) -> str:
    return str(p.resolve()).replace("\\", "/")


class Edat(object):
    """Eugen edat v2/v3 前缀树索引，按需读取单个文件而不全量解包 30GB。"""

    def __init__(self, path):
        self.path = Path(path)
        self.files = {}
        with self.path.open("rb") as f:
            h = f.read(64)
            if h[:4] != b"edat":
                raise ValueError("不是有效的 edat 文件: %s" % self.path)
            self.version = struct.unpack_from("<I", h, 4)[0]
            if self.version == 3:
                start, size = struct.unpack_from("<II", h, 8)
                self.base = struct.unpack_from("<Q", h, 16)[0]
            elif self.version == 2:
                start, size, self.base = struct.unpack_from("<III", h, 25)
            else:
                raise ValueError("不支持的 edat 版本 %s: %s" % (self.version, self.path))
            f.seek(start)
            table = f.read(size)
        if len(table) != size:
            raise ValueError("edat 索引表截断: %s" % self.path)
        self.index_sha256 = sha256_bytes(table)
        self.file_size = self.path.stat().st_size

        def walk(pos, end, prefix):
            while pos < end:
                length, span = struct.unpack_from("<II", table, pos)
                stop = pos + span if span else end
                if length:
                    part = table[pos + 8:pos + length]
                    walk(pos + length, stop, prefix + part[:-1].decode("utf8"))
                else:
                    offset, count = struct.unpack_from("<QQ", table, pos + 8)
                    name = table[pos + 40:stop].split(b"\0", 1)[0].decode("utf8")
                    absolute = self.base + offset
                    if absolute + count > self.file_size:
                        raise ValueError("edat 条目越界: %s" % (prefix + name))
                    self.files[prefix + name] = (absolute, count)
                pos = stop

        walk(0, len(table), "")

    def read(self, name: str) -> bytes:
        offset, count = self.files[name]
        with self.path.open("rb") as f:
            f.seek(offset)
            b = f.read(count)
        if len(b) != count:
            raise IOError("读取 edat 条目失败: %s" % name)
        return b

    def evidence(self, name: str, data: bytes) -> dict:
        offset, count = self.files[name]
        return {
            "package": pathstr(self.path),
            "entry": name,
            "byte_offset": offset,
            "byte_length": count,
            "sha256": sha256_bytes(data),
            "index_sha256": self.index_sha256,
        }
