# -*- coding: utf-8 -*-
"""Eugen .tgv (ZSTD A8B8G8R8_LIN) 纹理读取器。"""

import hashlib
import struct
from pathlib import Path

from PIL import Image
import zstandard


def load_tgv(path) -> tuple[Image.Image, str]:
    data = Path(path).read_bytes()
    if len(data) < 28:
        raise ValueError("TGV 头部截断: %s" % path)
    version, typ, width, height = struct.unpack_from("<IIII", data)
    mip_count, fmt_len = struct.unpack_from("<HH", data, 24)
    if version != 3 or typ != 2 or width == 0 or height == 0 or mip_count == 0:
        raise ValueError("不支持的 TGV 格式/尺寸: %s" % path)
    fmt_end = 28 + fmt_len
    table_start = fmt_end + 16
    table_end = table_start + 8 * mip_count
    if table_end > len(data) or data[28:fmt_end] not in (b"A8B8G8R8_LIN", b"A8B8G8R8_LIN\0"):
        raise ValueError("不支持的 TGV 像素格式: %s" % path)
    offsets = struct.unpack_from("<" + "I" * mip_count, data, table_start)
    sizes = struct.unpack_from("<" + "I" * mip_count, data, table_start + 4 * mip_count)
    spans = []
    for offset, size in zip(offsets, sizes):
        if offset < table_end or size < 12 or offset + size > len(data):
            raise ValueError("非法 TGV mip 块目录: %s" % path)
        spans.append((offset, offset + size))
    ordered = sorted(spans)
    if any(a[1] > b[0] for a, b in zip(ordered, ordered[1:])):
        raise ValueError("TGV mip 块重叠: %s" % path)
    full_size = width * height * 4
    mip_sizes = {
        max(1, width >> i) * max(1, height >> i) * 4
        for i in range(max(width, height).bit_length())
    }
    full = None
    decoder = zstandard.ZstdDecompressor()
    for offset, end in spans:
        block = data[offset:end]
        if block[:4] != b"ZSTD" or block[8:12] != bytes.fromhex("28b52ffd"):
            raise ValueError("非法 TGV ZSTD 包装头: %s" % path)
        expected = struct.unpack_from("<I", block, 4)[0]
        if expected not in mip_sizes:
            raise ValueError("非法 TGV mip 解压长度: %s" % path)
        content_size = zstandard.frame_content_size(block[8:])
        if content_size not in (expected, zstandard.CONTENTSIZE_UNKNOWN):
            raise ValueError("TGV 帧长度不匹配: %s" % path)
        raw = decoder.decompress(block[8:], max_output_size=expected, allow_extra_data=False)
        if len(raw) != expected:
            raise ValueError("TGV 解压长度不一致: %s" % path)
        if expected == full_size:
            full = raw
    if full is None:
        raise ValueError("缺少最高分辨率 TGV mip: %s" % path)
    return Image.frombytes("RGBA", (width, height), full), hashlib.sha256(data).hexdigest()
