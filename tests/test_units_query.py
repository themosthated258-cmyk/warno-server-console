# -*- coding: utf-8 -*-
import os
import sys
import unittest

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, os.path.dirname(HERE))

from tests.fakes_v2 import make_controller


class TestUnitsQuery(unittest.TestCase):
    def setUp(self):
        self.c = make_controller()
        self.addCleanup(self.c._test_tmp.cleanup)

    def test_bmp2_finds_hyphenated_names(self):
        rows = self.c.units_query('bmp2')
        self.assertTrue(rows)
        self.assertTrue(any('BMP-2' in r['name'] for r in rows))

    def test_exact_and_spaced_variants_match(self):
        self.assertTrue(any(r['name'] == 'BMP-2' for r in self.c.units_query('BMP-2')))
        self.assertTrue(any('BMP-2' in r['name'] for r in self.c.units_query('bmp 2')))

    def test_id_search_still_works(self):
        uid = next(iter(self.c.unit_names))
        rows = self.c.units_query(str(uid))
        self.assertTrue(any(str(r['id']) == str(uid) for r in rows))

    def test_empty_query_lists_units(self):
        self.assertTrue(self.c.units_query(''))


if __name__ == '__main__':
    unittest.main()