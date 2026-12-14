"""Read saved game sources into runtime data. No game access, writes or old-data fallback.

Only the explicitly supported CNDF/TRAD and generated NDF text grammar is accepted.
CLAS/PROP/IMPR and sequential OBJE records are decoded anew on every import; TOPO
is a root-object index, not the total number of objects. Requires zstandard and
atlas_parse's strict header/table readers (not its atlas object decoder).
Names use compiled GUID -> module reference -> localization key -> TRAD, never
name guessing. Text token strings are retained as identity-linked provenance;
the game's text-token-to-key hashing algorithm is NOT reimplemented here.
"""
from dataclasses import dataclass
import ast
import json
import math
from pathlib import Path
import re
import struct
import uuid

from .atlas_parse import _Reader, _read_atlas, _strings, _tables


class ImportDataError(ValueError):
    """Invalid, inconsistent or unsupported saved source; abort the whole update."""


def require(condition, message):
    if not condition:
        raise ImportDataError(message)


def unique(pairs, label):
    result = {}
    for key, value in pairs:
        require(key not in result, f'Duplicate {label}: {key}')
        result[key] = value
    return result


def read_dictionary(path: Path) -> dict:
    data = Path(path).read_bytes()
    require(len(data) >= 8 and data[:4] == b'TRAD', f'Invalid TRAD header: {path}')
    count = struct.unpack_from('<I', data, 4)[0]
    end = 8 + count * 16
    require(end <= len(data), f'Truncated TRAD index: {path}')
    result, spans = {}, []
    for i in range(count):
        key, offset, length = struct.unpack_from('<QII', data, 8 + 16 * i)
        stop = offset + length * 2
        require(end <= offset <= stop <= len(data) and offset % 2 == 0, f'Invalid dictionary range: {path}, entry {i}')
        require(key not in result, f'Duplicate dictionary key: {key:#x}')
        try:
            value = data[offset:stop].decode('utf-16-le')
        except UnicodeDecodeError as exc:
            raise ImportDataError(f'Invalid dictionary UTF16: {path}, entry {i}') from exc
        require('\0' not in value, f'NUL in dictionary value: {key:#x}')
        result[key] = value
        if length:
            spans.append((offset, stop))
    spans.sort()
    require(all(a[1] <= b[0] for a, b in zip(spans, spans[1:])), 'Overlapping dictionary ranges')
    return result


@dataclass(frozen=True)
class Value:
    typ: int
    data: object


@dataclass(frozen=True)
class Reference:
    external: bool
    target: int
    cls: int | None = None


class Compiled:
    """Complete record framing, typed values, schema ownership and reference checks."""
    def __init__(self, path):
        self.path = Path(path)
        raw, toc = _read_atlas(self.path)
        tables = _tables(raw, toc)
        self.classes = _strings(tables['CLAS'], 'CLAS')
        self.properties = _strings(tables['PROP'], 'PROP', True)
        self.strings = _strings(tables['STRG'], 'STRG')
        require(len(set(self.classes)) == len(self.classes), 'Duplicate compiled class')
        require(len(set(self.properties)) == len(self.properties), 'Duplicate compiled property')
        require(all(owner < len(self.classes) for _, owner in self.properties), 'Invalid property owner')
        require({'TRAN', 'IMPR'} <= tables.keys(), 'Missing compiled import tables')
        self.imports = self._imports(tables['IMPR'], _strings(tables['TRAN'], 'TRAN'))
        self.references = []
        self.objects = []
        r = _Reader(tables['OBJE'], str(self.path) + ':OBJE')
        while r.pos < len(r.data):
            offset, cls = r.pos, r.u32()
            require(cls < len(self.classes), f'Invalid compiled class at {offset}')
            fields = {}
            while True:
                idx = r.u32()
                if idx == 0xabababab:
                    break
                require(idx < len(self.properties), f'Invalid property at {r.pos - 4}')
                name, owner = self.properties[idx]
                require(owner == cls and name not in fields, f'Wrong owner/duplicate property {self.classes[cls]}.{name} at {r.pos}')
                fields[name] = self._value(r)
            self.objects.append((cls, fields, offset))
        require(self.objects, 'Empty compiled object table')
        topo = tables['TOPO']
        require(len(topo) % 4 == 0, 'Invalid TOPO length')
        roots = [x[0] for x in struct.iter_unpack('<I', topo)]
        require(len(roots) == len(set(roots)) and all(x < len(self.objects) for x in roots), 'Invalid/duplicate TOPO root')
        for ref in self.references:
            if ref.external:
                require(ref.target in self.imports, f'Unresolved import {ref.target}')
            else:
                require(ref.target < len(self.objects) and self.objects[ref.target][0] == ref.cls,
                        f'Unresolved object/wrong reference class: {ref}')

    @staticmethod
    def _imports(data, strings):
        result, paths = {}, set()
        def node(pos, end, prefix, depth=0):
            require(depth < 64 and pos + 12 <= end, 'Invalid IMPR node')
            sid, index, count = struct.unpack_from('<III', data, pos)
            require(sid < len(strings) and pos + 12 + 4 * count <= end, 'Invalid IMPR string/children')
            part = strings[sid]
            require(part and '/' not in part and '\0' not in part, 'Invalid IMPR path component')
            path = prefix + '/' + part if prefix else part
            if index != 0xffffffff:
                require(index not in result and path not in paths, 'Duplicate IMPR index/path')
                result[index] = path
                paths.add(path)
            start = pos + 12
            children = [start + struct.unpack_from('<I', data, start + 4 * i)[0] for i in range(count)]
            require(not children or children[0] == start + 4 * count, 'Invalid IMPR first child offset')
            require(all(a < b for a, b in zip(children, children[1:])) and all(start + 4 * count <= p < end for p in children), 'Invalid IMPR child offsets')
            if children:
                for i, child in enumerate(children):
                    node(child, children[i + 1] if i + 1 < count else end, path, depth + 1)
            else:
                require(start == end, 'Unconsumed IMPR leaf')
        if data:
            node(0, len(data), '')
        return result

    def _value(self, r, depth=0):
        require(depth < 64, 'Compiled value nesting too deep')
        typ = r.u32()
        scalar = {0: '<?', 1: '<b', 2: '<i', 3: '<I', 4: '<q', 5: '<f', 6: '<d', 0x18: '<h', 0x19: '<H', 0x1d: '<Q'}
        if typ in scalar:
            if typ == 0:
                byte = r.take(1)
                require(byte in (b'\0', b'\1'), 'Invalid compiled boolean')
                value = byte == b'\1'
            else:
                value = r.unpack(scalar[typ])[0]
                require(not isinstance(value, float) or math.isfinite(value), 'Nonfinite compiled number')
        elif typ in (7, 0x1c):
            index = r.u32()
            require(index < len(self.strings), 'Invalid STRG index')
            value = self.strings[index]
        elif typ == 9:
            marker = r.u32()
            require(marker in (0xaaaaaaaa, 0xbbbbbbbb), f'Unknown reference marker: {marker:#x}')
            value = Reference(marker == 0xaaaaaaaa, r.u32(), None if marker == 0xaaaaaaaa else r.u32())
            self.references.append(value)
        elif typ in (0x11, 0x12):
            count = r.u32()
            require(count <= (len(r.data) - r.pos) // (8 if typ == 0x12 else 4), 'Invalid compiled collection length')
            value = []
            for _ in range(count):
                first = self._value(r, depth + 1)
                value.append((first, self._value(r, depth + 1)) if typ == 0x12 else first)
        elif typ == 0x22:
            value = (self._value(r, depth + 1), self._value(r, depth + 1))
        elif typ == 0x1a:
            value = r.take(16)
        elif typ in (0x0b, 0x0c, 0x0d, 0x0e, 0x1f, 0x21):
            fmt = {0x0b: '<fff', 0x0c: '<ffff', 0x0d: '<BBBB', 0x0e: '<iii', 0x1f: '<ii', 0x21: '<ff'}[typ]
            value = r.unpack(fmt)
            require(all(not isinstance(v, float) or math.isfinite(v) for v in value), 'Nonfinite compiled vector')
        else:
            raise ImportDataError(f'Unsupported compiled value type {typ:#x} in {self.path} at {r.pos - 4}')
        return Value(typ, value)

    def field(self, oid, name, typ):
        fields = self.objects[oid][1]
        require(name in fields and fields[name].typ == typ, f'Missing/wrong compiled field {name} on object {oid}')
        return fields[name].data

    def ids_of_class(self, cls):
        return [i for i, obj in enumerate(self.objects) if self.classes[obj[0]] == cls]

    def deref(self, ref, cls):
        require(isinstance(ref, Reference) and not ref.external, f'Expected local {cls} reference')
        require(self.classes[self.objects[ref.target][0]] == cls, f'Wrong target class, expected {cls}')
        return ref.target


def _clean(text):
    # Preserve quoted strings, remove line/block comments, reject unterminated comments.
    pattern = r"'(?:\\.|[^'\\])*'|\"(?:\\.|[^\"\\])*\"|//[^\r\n]*|/\*[\s\S]*?\*/"
    return re.sub(pattern, lambda m: re.sub(r'[^\r\n]', ' ', m[0]) if m[0].startswith(('/',)) else m[0], text)


def _balanced(text, start):
    pairs, stack, quote, escaped = {'(': ')', '[': ']', '{': '}'}, [], None, False
    require(start < len(text) and text[start] in pairs, 'Expected opening delimiter')
    for pos in range(start, len(text)):
        char = text[pos]
        if quote:
            if escaped:
                escaped = False
            elif char == '\\':
                escaped = True
            elif char == quote:
                quote = None
            continue
        if char in "'\"":
            quote = char
        elif char in pairs:
            stack.append(pairs[char])
        elif char in ')]}':
            require(stack and stack.pop() == char, 'Mismatched text delimiter')
            if not stack:
                return text[start + 1:pos], pos + 1
    raise ImportDataError('Unterminated text block/string')


def _blocks(text, cls, exported=False):
    pattern = rf'(?m)^\s*{"export " if exported else ""}(\w+)\s+is\s+{cls}\s*([\[(])'
    result, spans = [], []
    for m in re.finditer(pattern, text):
        body, end = _balanced(text, m.end() - 1)
        result.append((m[1], body))
        spans.append((m.start(), end))
    remainder, last = [], 0
    for start, end in spans:
        remainder.append(text[last:start])
        last = end
    remainder.append(text[last:])
    require(not ''.join(remainder).strip(), f'Unsupported/unparsed {cls} text')
    return unique(result, cls)


def _assignment(body, name, optional=False):
    # Only direct fields belong to this object; nested modules can repeat names.
    tokens = re.compile(r"'(?:\\.|[^'\\])*'|\"(?:\\.|[^\"\\])*\"|[\[({]|\b(\w+)\s*=\s*")
    matches, pos = [], 0
    while match := tokens.search(body, pos):
        if match[0] in '[({':
            _, pos = _balanced(body, match.start())
        else:
            if match[1] == name:
                matches.append(match)
            pos = match.end()
    require(len(matches) <= 1, f'Duplicate text field: {name}')
    if not matches:
        require(optional, f'Missing text field: {name}')
        return None
    start = matches[0].end()
    if body.startswith('MAP', start):
        start += 3
        while start < len(body) and body[start].isspace():
            start += 1
    require(start < len(body), f'Missing text value: {name}')
    if body[start] in '[(':
        value, end = _balanced(body, start)
        return body[start:end]
    if body[start] in "'\"":
        match = re.match(r"'(?:\\.|[^'\\])*'|\"(?:\\.|[^\"\\])*\"", body[start:])
        require(match is not None, f'Invalid quoted value: {name}')
        return match[0]
    if body.startswith('GUID:{', start):
        match = re.match(r'GUID:\{[0-9a-fA-F-]+\}', body[start:])
    else:
        match = re.match(r'[^\s,\])]+', body[start:])
    require(match is not None, f'Invalid text value: {name}')
    return match[0]


def _literal(body, name, optional=False, default=None):
    value = _assignment(body, name, optional)
    if value is None:
        return default
    try:
        return ast.literal_eval(value)
    except (ValueError, SyntaxError) as exc:
        raise ImportDataError(f'Invalid literal: {name} = {value}') from exc


def _guid(body):
    value = _assignment(body, 'DescriptorId')
    require(re.fullmatch(r'GUID:\{[0-9a-fA-F-]+\}', value), 'Invalid descriptor GUID')
    return uuid.UUID(value[6:-1]).bytes


def _module(body, cls):
    matches = list(re.finditer(rf'\b{cls}\s*\(', body))
    require(len(matches) == 1, f'Missing/ambiguous inline text module: {cls}')
    return _balanced(body, matches[0].end() - 1)[0]


def _pairs(body, pattern, label):
    regex = re.compile(pattern, re.S)
    values = regex.findall(body)
    require(not regex.sub('', body).strip(' \t\r\n,[]'), f'Unsupported {label} syntax')
    return unique(values, label)


def _ids(serializer, field, prefix, offset=0):
    body = _assignment(serializer, field)
    result = _pairs(body, rf'\({re.escape(prefix)}(\w+),\s*(\d+)\)', field)
    result = {k: int(v) + offset for k, v in result.items()}
    require(result and len(set(result.values())) == len(result), f'Duplicate/empty {field} IDs')
    return result


def _factories(text):
    blocks = _blocks(text, 'TBaseClass')
    require(set(blocks) == {'Factory'}, 'Expected Factory enum')
    body = blocks['Factory']
    pairs = re.findall(r'\b(\w+)\s+is\s+(\d+)\b', body)
    require(not re.sub(r'\b\w+\s+is\s+\d+\b', '', body).strip(), 'Unsupported Factory enum')
    values = unique(((k, int(v)) for k, v in pairs), 'Factory name')
    require(values and len(set(values.values())) == len(values), 'Duplicate/empty Factory values')
    return values


def _unit_data(texts, ids, factories, compiled, english):
    entities = unique((item for name in ('TacticalUnits.ndf', 'BuildingDescriptors.ndf')
                       for item in _blocks(texts[name], 'TEntityDescriptor', True).items()), 'unit descriptor')
    require(set(ids) <= entities.keys(), 'Serializer refers to missing unit text')
    guid_objects = unique(((compiled.field(oid, 'DescriptorId', 0x1a), oid)
                           for oid in compiled.ids_of_class('TEntityDescriptor')), 'entity GUID')
    guids = unique(((_guid(body), name) for name, body in entities.items()), 'text entity GUID')
    require(set(guids) <= guid_objects.keys(), 'Text unit GUID missing in compiled entities')
    result, evidence = [], {}
    for descriptor, body in entities.items():
        guid = _guid(body)
        oid = guid_objects[guid]
        debug = _literal(body, 'ClassNameForDebug')
        require(compiled.field(oid, 'ClassNameForDebug', 7) == debug, f'Compiled/text debug mismatch: {descriptor}')
        modules = compiled.field(oid, 'ModulesDescriptors', 0x11)
        by_class = {}
        for val in modules:
            require(val.typ == 9, f'Nonreference module: {descriptor}')
            ref = val.data
            if not ref.external:
                by_class.setdefault(compiled.classes[ref.cls], []).append(ref.target)
        wanted = ('TTypeUnitModuleDescriptor', 'TProductionModuleDescriptor', 'TUnitUIModuleDescriptor')
        selected = {}
        for cls in wanted:
            require(len(by_class.get(cls, [])) == 1, f'Missing/ambiguous compiled module {cls}: {descriptor}')
            selected[cls] = by_class[cls][0]
        type_body, production_body, ui_body = (_module(body, cls) for cls in wanted)
        country = _literal(type_body, 'MotherCountry')
        type_oid, production_oid, ui_oid = (selected[c] for c in wanted)
        require(compiled.field(type_oid, 'MotherCountry', 7) == country, f'Compiled/text country mismatch: {descriptor}')
        factory = _assignment(production_body, 'FactoryType')
        require(factory.startswith('Factory/') and factory[8:] in factories, f'Unknown factory: {factory}')
        factory = factory[8:]
        require(compiled.field(production_oid, 'FactoryType', 2) == factories[factory], f'Compiled/text factory mismatch: {descriptor}')
        resource_text = _pairs(_assignment(production_body, 'ProductionRessourcesNeeded'),
                               r'\(\s*(\$/[\w/]+),\s*(-?\d+)\s*\)', 'production resource')
        resource_values = {}
        for key, value in compiled.field(production_oid, 'ProductionRessourcesNeeded', 0x12):
            require(key.typ == 9 and key.data.external and value.typ == 3, 'Unsupported production resource entry')
            path = compiled.imports[key.data.target]
            require(path not in resource_values, 'Duplicate compiled production resource')
            resource_values[path] = value.data
        require(resource_values == {k: int(v) for k, v in resource_text.items()}, f'Compiled/text price/resource mismatch: {descriptor}')
        currency = '$/GFX/Resources/Resource_CommandPoints'
        require(currency in resource_values and resource_values[currency] >= 0, f'Missing/invalid command point price: {descriptor}')
        key = compiled.field(ui_oid, 'NameToken', 0x1d)
        token = _literal(ui_body, 'NameToken')
        require(isinstance(token, str) and token and key in english and english[key], f'Missing unit dictionary key: {descriptor}, {key:#x}')
        if descriptor not in ids:
            continue
        uid = ids[descriptor]
        result.append({'id': uid, 'name': english[key], 'descriptorName': descriptor,
                       'commandPoints': resource_values[currency], 'factoryDescriptor': 'EFactory/' + factory,
                       'unitType': {'country': country}})
        evidence[str(uid)] = {'descriptor': descriptor, 'guid': str(uuid.UUID(bytes=guid)),
            'entityObjectId': oid, 'entityOBJEOffset': compiled.objects[oid][2],
            'typeObjectId': type_oid, 'productionObjectId': production_oid, 'uiObjectId': ui_oid,
            'nameToken': token, 'hash': f'0x{key:016x}', 'compiledSource': str(compiled.path),
            'commandPointsResource': currency, 'nameSource': 'exact-ui-module-dictionary-key'}
    require(len(result) == len(ids), 'Incomplete imported units')
    return result, evidence


def _divisions(texts, ids, unit_ids, factories):
    matrices = {}
    for name, body in _blocks(texts['DivisionCostMatrix.ndf'], 'MAP').items():
        values = _pairs(body, r'\(Factory/(\w+),\s*(\[[^\]]*\])\)', 'matrix category')
        require(set(values) <= factories.keys(), 'Unknown matrix factory')
        matrix = []
        for cat, value in values.items():
            costs = ast.literal_eval(value)
            require(isinstance(costs, list) and all(type(v) is int and v >= 0 for v in costs), 'Invalid activation costs')
            matrix.append({'name': 'EFactory/' + cat, 'activationCosts': costs})
        matrices[name] = {'name': name, 'matrix': matrix}
    rules = {}
    for name, body in _blocks(texts['DivisionRules.ndf'], 'TDeckDivisionRule').items():
        blocks, spans = [], []
        for m in re.finditer(r'\bTDeckUniteRule\s*\(', body):
            block, end = _balanced(body, m.end() - 1)
            blocks.append(block)
            spans.append((m.start(), end))
        listing = _assignment(body, 'UnitRuleList')
        cleaned = re.sub(r'TDeckUniteRule\s*\([^()]*\)', '', listing)
        require(not cleaned.strip(' \t\n\r,[]'), 'Unsupported division pack syntax')
        packs, seen = [], set()
        for block in blocks:
            ref = _assignment(block, 'UnitDescriptor')
            require(ref.startswith('$/GFX/Unit/'), 'Invalid rule unit reference')
            descriptor = ref.removeprefix('$/GFX/Unit/')
            require(descriptor in unit_ids and descriptor not in seen, f'Duplicate/missing rule unit: {descriptor}')
            seen.add(descriptor)
            raw_transports = _assignment(block, 'AvailableTransportList', True) or '[]'
            transports = re.findall(r'\$/GFX/Unit/(\w+)', raw_transports)
            require(not re.sub(r'\$/GFX/Unit/\w+', '', raw_transports).strip(' \t\n\r,[]'), 'Unsupported transport list')
            require(len(transports) == len(set(transports)) and set(transports) <= unit_ids.keys(), 'Duplicate/missing transport reference')
            available = _literal(block, 'AvailableWithoutTransport')
            cards, count = _literal(block, 'MaxPackNumber'), _literal(block, 'NumberOfUnitInPack')
            xp = _literal(block, 'NumberOfUnitInPackXPMultiplier')
            require(type(available) is bool and type(cards) is int and cards >= 0 and type(count) is int and count > 0, 'Invalid division pack values')
            require(isinstance(xp, list) and len(xp) == 4 and all(type(v) in (int, float) and math.isfinite(v) and v >= 0 for v in xp), 'Invalid XP multipliers')
            packs.append({'unitDescriptor': descriptor, 'availableWithoutTransport': available,
                'numberOfCards': cards, 'numberOfUnitsInPack': count,
                'numberOfUnitInPackXPMultiplier': xp, 'availableTransportList': transports})
        rules[name] = packs
    blocks = _blocks(texts['Divisions.ndf'], 'TDeckDivisionDescriptor', True)
    require(set(blocks) == set(ids), 'Division serializer/text coverage mismatch')
    unique(((_guid(body), name) for name, body in blocks.items()), 'division GUID')
    divisions = []
    for descriptor, body in blocks.items():
        rule = _assignment(body, 'DivisionRule')
        matrix = _assignment(body, 'CostMatrix', True)
        require(rule == 'nil' or rule in rules, f'Missing division rule: {rule}')
        require(matrix is None or matrix in matrices, f'Missing cost matrix: {matrix}')
        divisions.append({'id': ids[descriptor], 'descriptor': descriptor, 'name': '',
            'alliance': _assignment(body, 'DivisionCoalition'),
            'country': _literal(body, 'CountryId', True, ''), 'tags': _literal(body, 'DivisionTags'),
            'divisionNameToken': _literal(body, 'DivisionName'),
            'emblemTexture': _literal(body, 'EmblemTexture'),
            'maxActivationPoints': _literal(body, 'MaxActivationPoints', True),
            'costMatrix': matrices[matrix] if matrix else None, 'packs': rules[rule] if rule != 'nil' else []})
    for pack, body in _blocks(texts['DeckPacks.ndf'], 'DeckPackDescriptor').items():
        ref = _assignment(body, 'Unit')
        require(ref.startswith('$/GFX/Unit/') and ref.removeprefix('$/GFX/Unit/') in unit_ids,
                f'Invalid deck pack unit: {pack}')
    for name in ('DeckPacks.ndf', 'Divisions.ndf'):
        refs = set(re.findall(r'\$/GFX/Unit/(\w+)', texts[name]))
        require(refs <= unit_ids.keys(), f'Unresolved unit references in {name}: {refs - unit_ids.keys()}')
    return divisions, blocks


def _validate_division(division, oid, compiled, factories):
    fields = compiled.objects[oid][1]
    for name, key, typ, default in [('CountryId', 'country', 7, ''), ('EmblemTexture', 'emblemTexture', 7, ''),
                                    ('MaxActivationPoints', 'maxActivationPoints', 3, None)]:
        actual = compiled.field(oid, name, typ) if name in fields else default
        require(actual == division[key], f'Compiled/text division {name} mismatch: {division["descriptor"]}')
    expected_costs = {factories[row['name'].removeprefix('EFactory/')]: row['activationCosts']
                      for row in (division['costMatrix'] or {}).get('matrix', [])}
    actual_costs = {}
    if 'CostMatrix' in fields:
        for key, value in compiled.field(oid, 'CostMatrix', 0x12):
            require(key.typ == 2 and value.typ == 0x11 and key.data not in actual_costs, 'Invalid compiled cost matrix')
            require(all(item.typ == 2 for item in value.data), 'Invalid compiled activation cost')
            actual_costs[key.data] = [item.data for item in value.data]
    require(actual_costs == expected_costs, f'Compiled/text cost matrix mismatch: {division["descriptor"]}')
    rule_ids = []
    if 'DivisionRule' in fields:
        rule_oid = compiled.deref(compiled.field(oid, 'DivisionRule', 9), 'TDeckDivisionRule')
        for value in compiled.field(rule_oid, 'UnitRuleList', 0x11):
            require(value.typ == 9, 'Invalid compiled unit rule reference')
            rule_ids.append(compiled.deref(value.data, 'TDeckUniteRule'))
    require(len(rule_ids) == len(division['packs']), 'Compiled/text pack count mismatch')
    for pack, rid in zip(division['packs'], rule_ids):
        ref = compiled.field(rid, 'UnitDescriptor', 9)
        require(ref.external and compiled.imports[ref.target] == '$/GFX/Unit/' + pack['unitDescriptor'],
                'Compiled/text pack unit mismatch')
        rule_fields = compiled.objects[rid][1]
        for name, key, typ, default in [('AvailableWithoutTransport', 'availableWithoutTransport', 0, False),
                                       ('MaxPackNumber', 'numberOfCards', 2, 0), ('NumberOfUnitInPack', 'numberOfUnitsInPack', 2, 0)]:
            actual = compiled.field(rid, name, typ) if name in rule_fields else default
            require(actual == pack[key], f'Compiled/text pack {name} mismatch')
        xp = compiled.field(rid, 'NumberOfUnitInPackXPMultiplier', 0x11)
        expected_xp = [struct.unpack('<f', struct.pack('<f', v))[0] for v in pack['numberOfUnitInPackXPMultiplier']]
        require(all(v.typ == 5 for v in xp) and [v.data for v in xp] == expected_xp, 'Compiled/text XP multiplier mismatch')
        transports = compiled.field(rid, 'AvailableTransportList', 0x11) if 'AvailableTransportList' in rule_fields else []
        require(all(v.typ == 9 and v.data.external for v in transports), 'Invalid compiled transport reference')
        require([compiled.imports[v.data.target] for v in transports] == ['$/GFX/Unit/' + t for t in pack['availableTransportList']],
                'Compiled/text transport list mismatch')


def _division_names(divisions, blocks, unit_ids, compiled, english, chinese, local, factories):
    roots = compiled.ids_of_class('TDeckSerializerEntries')
    require(len(roots) == 1, 'Missing/ambiguous compiled serializer')
    ids = {}
    for ref, value in compiled.field(roots[0], 'DivisionIds', 0x12):
        require(ref.typ == 9 and value.typ == 3, 'Unsupported compiled division IDs')
        oid = compiled.deref(ref.data, 'TDeckDivisionDescriptor')
        require(value.data not in ids and oid not in ids.values(), 'Duplicate compiled division ID/object')
        ids[value.data] = oid
    require(set(ids) == {d['id'] for d in divisions}, 'Compiled/text division IDs mismatch')
    compiled_unit_ids = {}
    for ref, value in compiled.field(roots[0], 'UnitIds', 0x12):
        require(ref.typ == 9 and ref.data.external and value.typ == 3, 'Unsupported compiled unit IDs')
        path = compiled.imports[ref.data.target]
        require(path.startswith('$/GFX/Unit/'), 'Unexpected unit import path')
        name = path.removeprefix('$/GFX/Unit/')
        require(name not in compiled_unit_ids, 'Duplicate compiled unit ID entry')
        compiled_unit_ids[name] = value.data + 1
    require(compiled_unit_ids == unit_ids, 'Compiled/text unit serializer mismatch')
    names, provenance = {}, {}
    for division in divisions:
        descriptor = division['descriptor']
        body, did = blocks[descriptor], str(division['id'])
        oid = ids[division['id']]
        _validate_division(division, oid, compiled, factories)
        require(compiled.field(oid, 'DescriptorId', 0x1a) == _guid(body), f'Compiled/text division GUID mismatch: {descriptor}')
        require(compiled.field(oid, 'CfgName', 7) == _literal(body, 'CfgName'), f'Compiled/text division CfgName mismatch: {descriptor}')
        token = division['divisionNameToken']
        if not token:
            require('DivisionName' not in compiled.objects[oid][1], 'Unexpected compiled division name')
            require(not division['packs'], 'Playable division has no name token')
            continue
        key = compiled.field(oid, 'DivisionName', 0x1d)
        require(key in english and english[key], f'Missing original division name: {descriptor}')
        original = english[key]
        division['name'] = original
        official = chinese.get(key, '')
        entry = local.get(did, {})
        translated = bool(re.search(r'[\u3400-\u9fff]', official))
        bound = isinstance(entry, dict) and entry.get('originalName') == original and entry.get('descriptor') == descriptor and isinstance(entry.get('name'), str) and bool(entry['name'].strip())
        display = official if translated else entry['name'] if bound else original
        method = 'compiled-hash' if translated else 'local-translation' if bound else 'original'
        # 官方中文名对战役（不可配置）师团同样适用；shared_export 需要全量 411 个师团的中文名。
        names[did] = display
        provenance[did] = {'displayName': display, 'originalName': original,
            'descriptor': descriptor, 'divisionNameToken': token, 'hash': f'0x{key:016x}',
            'rawHashBytes': struct.pack('<Q', key).hex(), 'objectId': oid,
            'compiledSource': str(compiled.path), 'officialChineseText': official,
            'method': method, 'needsTranslation': method == 'original',
            'translationNote': entry.get('note', '') if bound and not translated else ''}
        if not division['packs']:
            continue
    return names, provenance


def import_data(source: Path, translations: Path) -> dict:
    """Return units/divisions/div_zh/division_names/unit_evidence; never write files.

    source is the saved _源数据 directory. translations is a JSON ID -> object map;
    local translations require both name and an exact originalName identity binding.
    Raises ValueError (including ImportDataError) or OSError; callers must not publish
    partial results. Old units/API/audit/offset files are never consulted.
    """
    source, translations = Path(source), Path(translations)
    ndf = source / '游戏NDF'
    filenames = ('TacticalUnits.ndf', 'BuildingDescriptors.ndf', 'DeckSerializer.ndf', 'DeckPacks.ndf',
                 'Divisions.ndf', 'DivisionRules.ndf', 'DivisionCostMatrix.ndf', 'Factories.ndf')
    texts = {name: _clean((ndf / name).read_text(encoding='utf-8-sig')) for name in filenames}
    serializer = _module(texts['DeckSerializer.ndf'], 'TDeckSerializerEntries')
    ids = _ids(serializer, 'DivisionIds', '')
    unit_ids = _ids(serializer, 'UnitIds', '$/GFX/Unit/', 1)
    factories = _factories(texts['Factories.ndf'])
    english = read_dictionary(source / '语言包_SC/补丁_UNITS-US.dic')
    chinese = read_dictionary(source / '语言包_SC/补丁_UNITS-SC.dic')
    local = json.loads(translations.read_text(encoding='utf-8-sig'), object_pairs_hook=lambda pairs: unique(pairs, 'translation JSON key'))
    require(isinstance(local, dict), 'Local translations must be an ID mapping')
    units, evidence = _unit_data(texts, unit_ids, factories, Compiled(ndf / 'Unit.txn'), english)
    divisions, blocks = _divisions(texts, ids, unit_ids, factories)
    names, provenance = _division_names(divisions, blocks, unit_ids, Compiled(ndf / 'Division.txn'), english, chinese, local, factories)
    return {'units': units, 'divisions': divisions, 'div_zh': names,
            'division_names': provenance, 'unit_evidence': evidence}
