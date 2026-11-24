import copy
import json
import os
import re
from pathlib import Path


def map_size(row):
    match = re.search(r'(\d+)vs(\d+)', row.get('code') or '', re.I)
    return '%d人' % (int(match.group(1)) + int(match.group(2))) if match else '自定义'


def filter_maps(rows, q='', mode='全部', size='全部'):
    query = (q or '').strip().lower()
    result = []
    for row in rows:
        haystack = ' '.join(str(row.get(key) or '') for key in ('code', 'name', 'zh')).lower()
        if query and query not in haystack:
            continue
        if mode not in ('', '全部', '全部模式') and row.get('mode') != mode:
            continue
        if size not in ('', '全部', '全部人数') and map_size(row) != size:
            continue
        result.append(row)
    return result


def display_name(row):
    return row.get('zh') or row.get('name') or row.get('code') or '—'


class MapPool:
    def __init__(self, path, official):
        self.path = Path(path)
        self.official = copy.deepcopy(official)
        self.maps = []

    def load(self):
        try:
            with self.path.open(encoding='utf-8') as f:
                data = json.load(f)
            maps = data.get('maps') if isinstance(data, dict) else data
            if not isinstance(maps, list):
                raise ValueError('地图池不是数组')
            if not maps and self.official:
                self.maps = copy.deepcopy(self.official)
                self.save()
            else:
                self.maps = maps
        except (OSError, ValueError):
            self.maps = copy.deepcopy(self.official)
            self.save()
        return self

    def save(self):
        self.path.parent.mkdir(parents=True, exist_ok=True)
        tmp = Path(str(self.path) + '.tmp')
        with tmp.open('w', encoding='utf-8', newline='\n') as f:
            json.dump({'version': 1, 'maps': self.maps}, f, ensure_ascii=False, indent=2)
        os.replace(tmp, self.path)
        return True

    @staticmethod
    def _validate(item):
        if not isinstance(item, dict) or not re.fullmatch(r'_[A-Za-z0-9_]+', item.get('code') or ''):
            raise ValueError('地图代号必须是下划线开头的字母数字代号')
        if not (item.get('name') or item.get('zh')):
            raise ValueError('地图英文名或自定义中文名不能为空')

    def add(self, item):
        item = copy.deepcopy(item)
        self._validate(item)
        if any(row.get('code') == item['code'] for row in self.maps):
            raise ValueError('这个地图代号已经在池子里了')
        item.setdefault('custom', True)
        self.maps.append(item)

    def edit(self, code, item):
        item = copy.deepcopy(item)
        self._validate(item)
        index = next((i for i, row in enumerate(self.maps) if row.get('code') == code), None)
        if index is None:
            raise ValueError('地图条目不存在')
        if item['code'] != code and any(row.get('code') == item['code'] for row in self.maps):
            raise ValueError('新代号与现有条目重复')
        self.maps[index] = item

    def delete(self, code):
        before = len(self.maps)
        self.maps = [row for row in self.maps if row.get('code') != code]
        if len(self.maps) == before:
            raise ValueError('地图条目不存在')

    def merge_official(self):
        known = {row.get('code') for row in self.maps}
        additions = [copy.deepcopy(row) for row in self.official if row.get('code') not in known]
        self.maps.extend(additions)
        return len(additions)

    def reset(self):
        self.maps = copy.deepcopy(self.official)

    def import_json(self, path):
        with Path(path).open(encoding='utf-8') as f:
            data = json.load(f)
        maps = data.get('maps') if isinstance(data, dict) else data
        if not isinstance(maps, list):
            raise ValueError('文件里没有 maps 数组')
        for item in maps:
            self._validate(item)
        self.maps = copy.deepcopy(maps)

    def export_json(self, path):
        path = Path(path)
        with path.open('w', encoding='utf-8', newline='\n') as f:
            json.dump({'version': 1, 'maps': self.maps}, f, ensure_ascii=False, indent=2)
