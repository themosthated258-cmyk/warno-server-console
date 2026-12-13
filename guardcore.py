# -*- coding: utf-8 -*-
"""卡组保安核心 —— 逐字节抄自 P1-采集器/warno_agent.py（已验证 9/9）。

包含六个函数：parse_deck / serialize_deck / guard_filter / guard_decision /
load_meta / load_unit_names，以及 parse_deck 依赖的 _bits 辅助函数。
逻辑一字不改；guard_filter 签名 (code, banned_ids, units=None, banned_names=None)，
id->str 名单（unit_names.json）走第 4 参 banned_names。
"""

import base64
import json
import os


def _bits(code):
    raw = base64.b64decode(code.strip())
    return ''.join(format(b, '08b') for b in raw)


def parse_deck(code):
    bits = _bits(code)
    p = 0

    def read(n):
        nonlocal p
        if p + n > len(bits):
            raise ValueError('卡组码数据不完整。')
        v = int(bits[p:p + n], 2) if n else 0
        p += n
        return v

    def field():
        return read(read(5))

    hstart = p
    version, modded, division = field(), field(), field()
    header_raw = bits[hstart:p]
    ncards = field()
    xpw, unitw = read(5), read(5)
    if ncards and not unitw:
        raise ValueError('卡组码的单位字段宽度无效。')
    cards = [{'xp': read(xpw), 'uid': read(unitw), 'tid': read(unitw)} for _ in range(ncards)]
    return {'version': version, 'modded': modded, 'division': division, 'cards': cards,
            'xpW': xpw, 'unitW': unitw, 'headerRaw': header_raw, 'tail': bits[p:]}


def serialize_deck(d):
    def field(v):
        # BUG-041：v=0 必须编成 1-bit 的 00001 0（与游戏原生 Fh 头一致）。
        # 旧实现把 0 编成 0-bit 的 00000，导致 version=3/modded=0 的卡组头变成 Fg…。
        n = max(1, v.bit_length())
        return format(n, '05b') + format(v, '0{}b'.format(n))

    if 'headerRaw' in d:
        bits = d['headerRaw']
    else:
        bits = field(d['version']) + field(d['modded']) + field(d['division'])
    bits += field(len(d['cards']))
    bits += format(d['xpW'], '05b') + format(d['unitW'], '05b')
    for c in d['cards']:
        if d['xpW']:
            bits += format(c['xp'], '0{}b'.format(d['xpW']))
        bits += format(c['uid'], '0{}b'.format(d['unitW']))
        bits += format(c['tid'], '0{}b'.format(d['unitW']))
    bits += d.get('tail', '000010')
    bits += '0' * ((8 - len(bits) % 8) % 8)
    raw = bytes(int(bits[i:i + 8], 2) for i in range(0, len(bits), 8))
    return base64.b64encode(raw).decode()


def validate_banned(lst, units):
    if not isinstance(lst, list) or not lst:
        raise ValueError('黑名单为空')
    ids = set()
    for b in lst:
        if not isinstance(b.get('id'), int) or not isinstance(b.get('name'), str):
            raise ValueError('黑名单条目格式错误: %r' % b)
        if b['id'] in ids:
            raise ValueError('黑名单重复 id: %s' % b['id'])
        ids.add(b['id'])
        if units is not None:
            u = units.get(b['id'])
            if u is None:
                raise ValueError('黑名单 id 在 units.json 中不存在: %s' % b['id'])
            if u['name'] != b['name']:
                raise ValueError('黑名单名字与 units.json 不一致: id %s' % b['id'])
    return lst


def guard_filter(code, banned_ids, units=None, banned_names=None):
    try:
        deck = parse_deck(code)
    except Exception as e:
        return {'ok': False, 'error': str(e), 'originalCode': code}

    def name_of(uid):
        if units and uid in units:
            return units[uid]['name']
        if banned_names and uid in banned_names:
            return banned_names[uid]
        return '未知单位#%d' % uid

    removed, kept, unknown = [], [], set()
    for c in deck['cards']:
        if units is not None:
            if c['uid'] not in units:
                unknown.add(c['uid'])
            if c['tid'] and c['tid'] not in units:
                unknown.add(c['tid'])
        hit_main = c['uid'] in banned_ids
        hit_trans = c['tid'] in banned_ids
        if hit_main or hit_trans:
            removed.append({'uid': c['uid'], 'name': name_of(c['uid']), 'xp': c['xp'],
                            'tid': c['tid'], 'transportName': name_of(c['tid']) if c['tid'] else None,
                            'reason': '主单位被禁' if hit_main else '捆绑载具被禁'})
        else:
            kept.append(c)
    tail_data = deck['tail'].rstrip('0')
    result = {'ok': True, 'originalCode': code, 'version': deck['version'], 'modded': deck['modded'],
              'division': deck['division'], 'originalCount': len(deck['cards']), 'keptCount': len(kept),
              'removedCount': len(removed), 'removed': removed, 'unknownUnits': sorted(unknown),
              'emptied': not kept, 'complexTail': tail_data not in ('', '00001'), 'newCode': None}
    if kept:
        nd = dict(deck)
        nd['cards'] = kept
        result['newCode'] = serialize_deck(nd)
    return result


def load_meta(path):
    with open(path, encoding='utf-8') as f:
        return {int(k): v for k, v in json.load(f).items()}

def load_unit_names(path):
    with open(path, encoding='utf-8') as f:
        return {int(k): v for k, v in json.load(f).items()}

def guard_decision(r, meta):
    if not r.get('ok'):
        return 'skip_invalid'
    if r['removedCount'] == 0:
        return 'noop'
    m = meta.get(r['division'])
    if not m or not m.get('playable'):
        return 'skip_strat'
    if r['complexTail']:
        return 'degrade_complex'
    if r['emptied']:
        return 'degrade_emptied'
    return 'push'
