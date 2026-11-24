import os
import unittest

os.environ.setdefault('QT_QPA_PLATFORM', 'offscreen')

from desktop.system_pages import AuditPage, GlobalSettingsPage, SelfcheckPage
from PySide6.QtWidgets import QApplication
from tests.qt_fakes import FakeApi, InlineRunner


class TestDesktopSystem(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.app = QApplication.instance() or QApplication([])

    def make_audit(self, result):
        page = AuditPage(FakeApi(audit_list=result,
                                 audit_export={'ok': True, 'path': '/tmp/a.json', 'count': 101}),
                         InlineRunner())
        self.addCleanup(page.runner.shutdown)
        return page

    def test_audit_page_uses_total_not_current_page_count(self):
        page = self.make_audit({'ok': True, 'items': [], 'total': 101,
                                'offset': 100, 'limit': 100})
        page.refresh()
        self.assertEqual(page.page_label.text(), '第 2 / 2 页 · 共 101 条')
        self.assertFalse(page.next_button.isEnabled())
        self.assertTrue(page.prev_button.isEnabled())

    def test_audit_next_prev_and_export_keep_filter(self):
        page = self.make_audit({'ok': True, 'items': [], 'total': 250,
                                'offset': 0, 'limit': 100})
        page.search.setText('kick')
        page.refresh()
        page.next_page()
        self.assertEqual(page.offset, 100)
        page.prev_page()
        self.assertEqual(page.offset, 0)
        page.export()
        call = page.api.last_call
        self.assertEqual(call[0], 'audit_export')
        self.assertEqual(call[1]['q'], 'kick')

    def make_selfcheck(self, items):
        page = SelfcheckPage(FakeApi(selfcheck={'ok': True, 'items': items},
                                     debug={'ok': True, 'tail': [
                                         'token=secret', 'Password=hidden', '正常日志']}),
                             InlineRunner())
        self.addCleanup(page.runner.shutdown)
        return page

    def test_failed_selfcheck_item_is_red_and_has_fix(self):
        page = self.make_selfcheck([{'key': 'rcon', 'name': 'RCON 每房连通',
                                     'status': 'fail', 'detail': '8/10 房通',
                                     'fix': '检查端口'}])
        page.run()
        self.assertIn('检查端口', page.details_text())
        self.assertEqual(page.row_status(0), 'fail')
        self.assertTrue(page.run_button.isEnabled())

    def test_debug_log_is_redacted(self):
        page = self.make_selfcheck([])
        page.room.setCurrentText('1')
        page.show_debug()
        text = page.details_text()
        self.assertNotIn('secret', text)
        self.assertNotIn('hidden', text)
        self.assertIn('正常日志', text)

    def test_debug_log_accepts_record_tail(self):
        page = SelfcheckPage(FakeApi(selfcheck={'ok': True, 'items': []},
                                    debug={'ok': True, 'tail': [
                                        {'at': 1000.0, 'line': 'token=secret', 'backfill': False},
                                        {'at': 1001.0, 'line': '正常日志', 'backfill': False}]}),
                            InlineRunner())
        self.addCleanup(page.runner.shutdown)
        page.room.setCurrentText('1')
        page.show_debug()
        text = page.details_text()
        self.assertNotIn('secret', text)
        self.assertIn('正常日志', text)

    def test_room_picker_lists_rooms_instead_of_asking_for_a_number(self):
        page = SelfcheckPage(FakeApi(
            dashboard={'ok': True, 'sites': [
                {'id': 'vps1', 'name': 'VPS1', 'rooms': [
                    {'room': '3', 'name': 'Hanover 3-1th Arm Cav'},
                    {'room': '1', 'name': 'Hanover 1-1th Arm Cav'}]}]},
            selfcheck={'ok': True, 'items': []}), InlineRunner())
        self.addCleanup(page.runner.shutdown)
        page.load_rooms()
        self.assertTrue(page.room.isEditable())
        self.assertEqual([page.room.itemData(i) for i in range(page.room.count())],
                         ['1', '3'])
        self.assertIn('1 号房', page.room.itemText(0))
        self.assertIn('Hanover 3-1th Arm Cav', page.room.itemText(1))
        page.room.setCurrentIndex(1)
        self.assertEqual(page.room_value(), '3')

    def test_room_picker_falls_back_to_typing_when_no_rooms_come_back(self):
        page = SelfcheckPage(FakeApi(dashboard={'ok': True, 'sites': []},
                                     selfcheck={'ok': True, 'items': []}), InlineRunner())
        self.addCleanup(page.runner.shutdown)
        page.load_rooms()
        self.assertEqual(page.room.count(), 1)
        self.assertEqual(page.room_value(), '')
        page.room.setCurrentText('7')
        self.assertEqual(page.room_value(), '7')

    def test_empty_toggle_calls_real_p1_proxy(self):
        page = GlobalSettingsPage(FakeApi(
            empty_restart_cfg={'ok': True, 'enabled': True},
            set_empty_restart_cfg={'ok': True, 'enabled': False}), InlineRunner())
        page.empty_toggle.setChecked(False)
        self.assertEqual(page.api.last_call, ('set_empty_restart_cfg', False))

    def test_empty_toggle_failure_restores_real_state(self):
        page = GlobalSettingsPage(FakeApi(
            empty_restart_cfg={'ok': True, 'enabled': True},
            set_empty_restart_cfg={'ok': False, 'error': '保存失败'}), InlineRunner())
        page.empty_toggle.setChecked(False)
        self.assertTrue(page.empty_toggle.isChecked())
        self.assertIn('保存失败', page.status.text())

    def test_pure_rcon_empty_toggle_is_disabled(self):
        page = GlobalSettingsPage(FakeApi(
            empty_restart_cfg={'ok': False, 'enabled': None,
                               'error': '纯 RCON 无 P1'}), InlineRunner())
        self.assertFalse(page.empty_toggle.isEnabled())
        self.assertIn('纯 RCON', page.status.text())


if __name__ == '__main__':
    unittest.main()
