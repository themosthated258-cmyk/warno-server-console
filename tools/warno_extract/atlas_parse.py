import json
import math
import struct
import sys
from pathlib import Path

import zstandard as zstd


class _Reader:
    def __init__(self, data, section):
        self.data = data
        self.section = section
        self.pos = 0

    def take(self, size):
        if size < 0 or self.pos + size > len(self.data):
            raise ValueError(f'Truncated atlas {self.section} at {self.pos}')
        value = self.data[self.pos:self.pos + size]
        self.pos += size
        return value

    def unpack(self, fmt):
        return struct.unpack(fmt, self.take(struct.calcsize(fmt)))

    def u32(self):
        return self.unpack('<I')[0]


_SCHEMA = {
    'TTextureSmallContainer': {'TextureFileName': (0x1c, '<I'), 'Size': (0x1f, '<ii')},
    'TTextureSmall': {'TexturePartFileName': (0x1c, '<I'), 'MaxUV': (0x21, '<ff'),
                      'SizeInPixels': (0x21, '<ff'), 'Container': (0x09, '<III'),
                      'MinUV': (0x21, '<ff'), 'AbsPos': (0x21, '<ff')},
}


def _read_atlas(path):
    data = Path(path).read_bytes()
    if len(data) < 48:
        raise ValueError('Truncated atlas header')
    magic, version, kind, flags, toc, header_size, total = struct.unpack_from('<4sI4sIQQQ', data)
    if (magic, version, kind, flags, header_size) != (b'EUG0', 1, b'CNDF', 2, 40):
        raise ValueError('Unsupported atlas NDF header')
    raw_size = struct.unpack_from('<I', data, 40)[0]
    if not 0 < raw_size <= 50_000_000 or total != raw_size + 40:
        raise ValueError('Invalid atlas decompressed length')
    frame = data[44:]
    if frame[:4] != bytes.fromhex('28b52ffd'):
        raise ValueError('Missing atlas ZSTD frame at declared payload')
    try:
        content_size = zstd.frame_content_size(frame)
        if content_size not in (raw_size, zstd.CONTENTSIZE_UNKNOWN):
            raise ValueError('Atlas ZSTD content length differs from header')
        raw = zstd.ZstdDecompressor().decompress(frame, max_output_size=raw_size, allow_extra_data=False)
    except zstd.ZstdError as exc:
        raise ValueError('Invalid atlas ZSTD payload') from exc
    if len(raw) != raw_size:
        raise ValueError('Atlas decompressed length differs from header')
    return raw, toc


def decompress_atlas(path):
    return _read_atlas(path)[0]


def _tables(raw, toc):
    # NDF offsets include the 40-byte header, absent from the decompressed body.
    pos = toc - 40
    if pos < 0 or pos + 8 > len(raw) or raw[pos:pos + 4] != b'TOC0':
        raise ValueError('Invalid atlas TOC offset')
    reader = _Reader(raw[pos + 4:], 'TOC0')
    count = reader.u32()
    if count == 0 or pos + 8 + count * 24 != len(raw):
        raise ValueError('Invalid atlas TOC length')
    tables, spans = {}, []
    for _ in range(count):
        encoded, offset, size = reader.unpack('<8sQQ')
        try:
            name = encoded.rstrip(b'\0').decode('ascii')
        except UnicodeDecodeError as exc:
            raise ValueError('Invalid atlas section name') from exc
        if not name or '\0' in name or name in tables:
            raise ValueError(f'Duplicate/invalid atlas section: {name!r}')
        start = offset - 40
        if start < 0 or start + size > pos:
            raise ValueError(f'Atlas section outside body: {name}')
        tables[name] = raw[start:start + size]
        if size:
            spans.append((start, start + size))
    spans.sort()
    if any(a[1] > b[0] for a, b in zip(spans, spans[1:])):
        raise ValueError('Overlapping atlas sections')
    if not {'CLAS', 'PROP', 'STRG', 'TOPO', 'OBJE'} <= tables.keys():
        raise ValueError('Missing required atlas sections')
    return tables


def _strings(data, section, with_class=False):
    reader, values = _Reader(data, section), []
    while reader.pos < len(data):
        encoded = reader.take(reader.u32())
        try:
            value = encoded.decode('utf8')
        except UnicodeDecodeError as exc:
            raise ValueError(f'Invalid atlas {section} string') from exc
        values.append((value, reader.u32()) if with_class else value)
    return values


def _objects(tables, classes, properties, strings):
    topo = tables['TOPO']
    if not topo or len(topo) % 4:
        raise ValueError('Invalid atlas TOPO length')
    ids = [item[0] for item in struct.iter_unpack('<I', topo)]
    if len(set(ids)) != len(ids):
        raise ValueError('Duplicate atlas object ID')
    reader, objects = _Reader(tables['OBJE'], 'OBJE'), {}
    for oid in ids:
        cls = reader.u32()
        if cls >= len(classes):
            raise ValueError(f'Invalid atlas class: {cls}')
        values = {}
        while True:
            idx = reader.u32()
            if idx == 0xabababab:
                break
            typ = reader.u32()
            if idx >= len(properties):
                raise ValueError(f'Invalid atlas property index: {idx}')
            key, owner = properties[idx]
            if owner != cls or key in values:
                raise ValueError(f'Wrong owner/duplicate atlas property: {key}')
            expected_type, fmt = _SCHEMA[classes[cls]][key]
            if typ != expected_type:
                raise ValueError(f'Unexpected atlas field type: {key} {typ:#x}')
            value = reader.unpack(fmt)
            if typ == 0x1c:
                sid = value[0]
                if sid >= len(strings) or not strings[sid] or '\0' in strings[sid]:
                    raise ValueError(f'Invalid atlas string reference: {key} {sid}')
                value = strings[sid]
            elif typ == 0x09:
                marker, target, tail = value
                if marker != 0xbbbbbbbb:
                    raise ValueError(f'Invalid atlas reference marker: {marker:#x}')
                value = (target, tail)
            values[key] = value
        objects[oid] = (cls, values)
    if reader.pos != len(reader.data):
        raise ValueError('Unconsumed atlas OBJE data')
    for _, values in objects.values():
        if 'Container' in values:
            target, tail = values['Container']
            if target not in objects or objects[target][0] != tail:
                raise ValueError(f'Missing atlas reference target/wrong class tail: {target} {tail}')
            if classes[tail] != 'TTextureSmallContainer':
                raise ValueError('Sprite reference is not a texture container')
    return objects


def _required(values, names):
    missing = set(names) - values.keys()
    if missing:
        raise ValueError(f'Missing required atlas properties: {sorted(missing)}')


def _pixel_pair(value, label):
    if any(not math.isfinite(v) or abs(v - round(v)) >= .01 for v in value):
        raise ValueError(f'Invalid atlas pixel coordinates/size: {label}')
    return value


def parse_atlas(path):
    raw, toc = _read_atlas(path)
    tables = _tables(raw, toc)
    classes = _strings(tables['CLAS'], 'CLAS')
    properties = _strings(tables['PROP'], 'PROP', True)
    strings = _strings(tables['STRG'], 'STRG')
    if len(classes) != len(set(classes)) or set(classes) != set(_SCHEMA):
        raise ValueError('Unsupported/duplicate atlas classes')
    declarations = set()
    for key, owner in properties:
        if owner >= len(classes) or key not in _SCHEMA[classes[owner]] or (owner, key) in declarations:
            raise ValueError(f'Invalid/duplicate atlas property declaration: {key} {owner}')
        declarations.add((owner, key))
    sprite_class = classes.index('TTextureSmall')
    has_abspos = (sprite_class, 'AbsPos') in declarations
    objects = _objects(tables, classes, properties, strings)
    containers, texture_names = {}, set()
    for oid, (cls, values) in objects.items():
        if classes[cls] != 'TTextureSmallContainer':
            continue
        _required(values, ('TextureFileName', 'Size'))
        texture, size = values['TextureFileName'], values['Size']
        if texture in texture_names or any(v <= 0 for v in size):
            raise ValueError('Duplicate texture container name/invalid container size')
        texture_names.add(texture)
        containers[oid] = (texture, size)
    sprites, sprite_names = [], set()
    for cls, values in objects.values():
        if classes[cls] != 'TTextureSmall':
            continue
        _required(values, ('TexturePartFileName', 'MaxUV', 'SizeInPixels', 'Container'))
        name = values['TexturePartFileName']
        if name in sprite_names:
            raise ValueError(f'Duplicate atlas sprite name: {name}')
        sprite_names.add(name)
        target, _ = values['Container']
        if target not in containers:
            raise ValueError(f'Missing atlas container: {target}')
        texture, (cw, ch) = containers[target]
        minuv, maxuv = values.get('MinUV', (0., 0.)), values['MaxUV']
        w, h = _pixel_pair(values['SizeInPixels'], name)
        if w <= 0 or h <= 0 or any(not math.isfinite(v) for v in (*minuv, *maxuv)):
            raise ValueError(f'Invalid atlas size/UV: {name}')
        if not all(0 <= lo < hi <= 1 for lo, hi in zip(minuv, maxuv)):
            raise ValueError(f'Out-of-bounds atlas UV: {name}')
        uvpos = _pixel_pair((minuv[0] * cw, minuv[1] * ch), name)
        if abs((maxuv[0] - minuv[0]) * cw - w) >= .01 or abs((maxuv[1] - minuv[1]) * ch - h) >= .01:
            raise ValueError(f'Atlas UV/SizeInPixels mismatch: {name}')
        pixelpos = _pixel_pair(values.get('AbsPos', (0., 0.)), name) if has_abspos else uvpos
        if has_abspos and any(abs(a - b) >= .01 for a, b in zip(pixelpos, uvpos)):
            raise ValueError(f'Atlas AbsPos/MinUV mismatch: {name}')
        x, y = pixelpos
        if not (0 <= x <= cw - w and 0 <= y <= ch - h):
            raise ValueError(f'Out-of-bounds atlas rectangle: {name}')
        # Preserve callers' coordinate contract: base pixels, patch normalized UV.
        x, y = pixelpos if has_abspos else minuv
        sprites.append({'name': name, 'tex': texture, 'x': x, 'y': y, 'w': w, 'h': h})
    if not sprites:
        raise ValueError('Atlas has no sprites')
    return sprites


if __name__ == '__main__':
    sp = parse_atlas(sys.argv[1])
    print('sprites:', len(sp))
    for sprite in sp[:8]:
        print(sprite)
    with open(sys.argv[2], 'w', encoding='utf8') as output:
        json.dump(sp, output, indent=1)
