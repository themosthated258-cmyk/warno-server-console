# -*- coding: utf-8 -*-
import os
import sys
import unittest

sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
from test_backend import fresh_ctl


class TestMapsPool(unittest.TestCase):
    def test_pool_from_meta(self):
        ctl, tmp = fresh_ctl()
        r = ctl.maps_pool()
        self.assertTrue(r['ok'])
        self.assertGreater(len(r['maps']), 100)
        self.assertIn('code', r['maps'][0])
        self.assertIn('name', r['maps'][0])
        self.assertIn('zh', r['maps'][0])
        self.assertTrue(any(m.get('zh') for m in r['maps']))

    def test_pool_data_dir_override(self):
        import json
        ctl, tmp = fresh_ctl()
        with open(os.path.join(tmp, 'maps.json'), 'w', encoding='utf-8') as f:
            json.dump([{'name': 'X', 'code': '_x', 'mode': 'CONQ'}], f)
        r = ctl.maps_pool()
        self.assertEqual(len(r['maps']), 1)   # data_dir 优先于 meta


if __name__ == '__main__':
    unittest.main()