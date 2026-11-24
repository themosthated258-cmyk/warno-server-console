import json
import struct
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

OFFICIAL_MAPS = Path(__file__).resolve().parents[1] / 'meta' / 'maps.json'
CANDIDATES = [
    Path(r'C:\Users\huwei\Desktop\WARNO卡组解析器\WARNO本地卡组解析器\_源数据'),
    Path(__file__).resolve().parents[3] / 'WARNO卡组解析器' / 'WARNO本地卡组解析器' / '_源数据',
]
SOURCE = next((path for path in CANDIDATES if (path / 'update_game.py').exists()), None)
if SOURCE is None:
    raise unittest.SkipTest('没有找到解包脚本 update_game.py（解析器源数据已不在本机）')
sys.path.insert(0, str(SOURCE))
import update_game


def dic_bytes(entries):
    strings = bytearray()
    rows = []
    for key, value in entries.items():
        offset = 8 + 16 * len(entries) + len(strings)
        encoded = value.encode('utf-16-le')
        rows.append(struct.pack('<QII', key, offset, len(value)))
        strings.extend(encoded)
    return b'\0\0\0\0' + struct.pack('<I', len(entries)) + b''.join(rows) + bytes(strings)


class TestOfficialMaps(unittest.TestCase):
    def test_every_official_map_has_nonempty_code_and_name(self):
        maps = json.loads(OFFICIAL_MAPS.read_text(encoding='utf-8'))
        self.assertGreaterEqual(len(maps), 151)
        for row in maps:
            self.assertRegex(row['code'], r'^[A-Za-z0-9_]+$')
            self.assertTrue(row.get('zh') or row.get('name'))
            if row.get('zh'):
                self.assertFalse(any(0xD800 <= ord(ch) <= 0xDFFF for ch in row['zh']))

    def test_extract_maps_pairs_same_uint64_key_and_falls_back_english(self):
        with tempfile.TemporaryDirectory() as td:
            game = Path(td)
            (game / 'MAPS.txt').write_text(
                'HESSE _2x2_Hesse_1vs1_CONQ_DUEL\n'
                'MISSING _2x2_Missing_1vs1_CONQ\n', encoding='utf-8')
            packages = mock.Mock()
            packages.read.side_effect = lambda package, path: (
                dic_bytes({1: 'HESSE', 2: 'MISSING'}) if path.endswith('US.dic')
                else dic_bytes({1: '黑森州 - 训练图'}), b'')
            with mock.patch('update_sources.PackageSet', return_value=packages):
                maps = update_game.extract_maps(game, revision=1)
            self.assertEqual(maps[0]['zh'], '黑森州 - 训练图')
            self.assertEqual(maps[1]['zh'], '')
            self.assertEqual(maps[1]['name'], 'MISSING')


if __name__ == '__main__':
    unittest.main()
