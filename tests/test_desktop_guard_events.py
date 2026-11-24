import os
import unittest

os.environ.setdefault('QT_QPA_PLATFORM', 'offscreen')

from PySide6.QtWidgets import QApplication
from tests.qt_fakes import (
    FakeApi, InlineRunner, guard_off, guard_on,
    make_guard_page)


class TestDesktopGuardEvents(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.app = QApplication.instance() or QApplication([])

    def make_page(self, **kwargs):
        page = make_guard_page(**kwargs)
        self.addCleanup(self._drop_page, page)
        return page

    @staticmethod
    def _drop_page(page):
        page.close()
        page.deleteLater()
        QApplication.processEvents()

    def test_guard_save_changes_only_selected_room(self):
        page = self.make_page(existing={'1': guard_on(), '2': guard_off()})
        page.room.setCurrentText('1')
        page.enabled.setChecked(False)
        page.save_room()
        self.assertEqual(page.last_saved_room, '1')
        self.assertEqual(page.config['2'], guard_off())
        self.assertEqual(page.api.last_call[0], 'set_guard_cfg')
        self.assertEqual(page.api.last_call[1], '1')

    def test_guard_new_room_defaults_off_and_unit_search(self):
        page = self.make_page(existing={'1': guard_on(), '2': guard_off()})
        page.room.setCurrentText('2')
        self.assertFalse(page.enabled.isChecked())
        page.search.setText('BMP')
        page.search_units()
        self.assertEqual(page.units_table.rowCount(), 1)
        self.assertEqual(page.units_table.item(0, 1).text(), '93')
        self.assertEqual(page.units_table.item(0, 3).text(), '50')

    def test_guard_lists_units_as_soon_as_page_opens(self):
        page = self.make_page()
        self.assertEqual(page.units_table.rowCount(), 1)
        self.assertIn('已列出', page.status.text())

    def test_unit_marks_toggle_with_a_click_and_match_banned_list(self):
        page = self.make_page()
        self.assertEqual(page.units_table.item(0, 0).text(), '\u2610')
        page.units_table.cellClicked.emit(0, 0)
        self.assertEqual(page.config['1']['banned'], [{'id': 93, 'name': 'BMP-2'}])
        self.assertEqual(page.units_table.item(0, 0).text(), '\u2611')
        page.units_table.cellClicked.emit(0, 0)
        self.assertEqual(page.config['1']['banned'], [])
        self.assertEqual(page.units_table.item(0, 0).text(), '\u2610')

    def test_removing_a_banned_chip_repaints_the_mark(self):
        page = self.make_page(existing={'1': guard_on()})
        self.assertEqual(page.units_table.item(0, 0).text(), '\u2611')
        page.toggle_unit({'id': 93, 'name': 'BMP-2'}, False)
        self.assertEqual(page.units_table.item(0, 0).text(), '\u2610')

    def test_guard_save_failure_is_visible(self):
        page = self.make_page()
        page.api.results['set_guard_cfg'] = {'ok': False, 'error': 'id 与 name 不匹配'}
        page.save_room()
        self.assertIn('不匹配', page.status.text())
        self.assertTrue(page.save_button.isEnabled())



if __name__ == '__main__':
    unittest.main()
