import json
import os
import tempfile
import unittest
from pathlib import Path

os.environ.setdefault('QT_QPA_PLATFORM', 'offscreen')

from desktop.map_pool import MapPool, filter_maps, map_size
from desktop.maps import MapsPage
from PySide6.QtWidgets import QApplication
from tests.qt_fakes import FakeApi, InlineRunner, map_record, map_row


class TestDesktopMaps(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.app = QApplication.instance() or QApplication([])

    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)

    def test_merge_only_adds_new_code(self):
        pool = MapPool(path=Path(self.tmp.name) / 'pool.json',
                       official=[map_row('A'), map_row('B')])
        pool.maps = [dict(map_row('A'), zh='用户修改')]
        added = pool.merge_official()
        self.assertEqual(added, 1)
        self.assertEqual(pool.maps[0]['zh'], '用户修改')

    def test_map_filter_by_code_mode_and_size(self):
        rows = [map_record()]
        self.assertEqual(len(filter_maps(rows, q='hesse', mode='CONQ', size='2人')), 1)
        self.assertEqual(len(filter_maps(rows, q='黑森州', mode='全部', size='全部')), 1)
        self.assertEqual(len(filter_maps(rows, q='', mode='DEST', size='全部')), 0)

    def test_size_derivation_and_custom_fallback(self):
        self.assertEqual(map_size(map_record('_2x2_Hesse_1vs1_CONQ_DUEL')), '2人')
        self.assertEqual(map_size(map_record('_10x10_Foo_10vs10_CONQ')), '20人')
        self.assertEqual(map_size(map_record('_Custom')), '自定义')

    def test_pool_add_edit_delete_and_persistence(self):
        path = Path(self.tmp.name) / 'pool.json'
        pool = MapPool(path=path, official=[])
        item = map_record()
        pool.add(item)
        with self.assertRaises(ValueError):
            pool.add(item)
        pool.edit(item['code'], dict(item, zh='自定义名', custom=True))
        pool.save()
        self.assertEqual(MapPool(path=path, official=[]).load().maps[0]['zh'], '自定义名')
        pool.delete(item['code'])
        self.assertEqual(pool.maps, [])

    def test_import_export_roundtrip(self):
        pool = MapPool(path=Path(self.tmp.name) / 'pool.json', official=[])
        pool.maps = [map_record()]
        target = Path(self.tmp.name) / 'export.json'
        pool.export_json(target)
        other = MapPool(path=Path(self.tmp.name) / 'other.json', official=[])
        other.import_json(target)
        self.assertEqual(other.maps[0]['code'], map_record()['code'])

    def make_page(self):
        pool = MapPool(path=Path(self.tmp.name) / 'pool.json',
                       official=[map_record()])
        api = FakeApi(change_map={'ok': True}, maps_set={'ok': True},
                      room_detail={'ok': True, 'map': map_record()['code'],
                                   'rotation': [map_record()['code']],
                                   'current_values': True})
        page = MapsPage(api, InlineRunner(), '1', pool=pool)
        self.addCleanup(page.runner.shutdown)
        return page

    def test_switch_now_only_calls_change_map(self):
        page = self.make_page()
        page.switch_now(map_record()['code'])
        self.assertIn(('change_map', '1', map_record()['code']), page.api.calls)
        self.assertFalse(any(call[0] in ('maps_set', 'action') for call in page.api.calls))
        self.assertIn('已切换到', page.status.text())

    def test_switch_refreshes_current_map_after_success(self):
        page = self.make_page()
        page.switch_now(map_record()['code'])
        self.assertEqual([call[0] for call in page.api.calls], ['change_map', 'room_detail'])

    def test_switch_selected_row_uses_table_selection(self):
        page = self.make_page()
        page.table.setCurrentCell(0, 0)
        page.switch_selected()
        self.assertIn(('change_map', '1', map_record()['code']), page.api.calls)

    def test_double_click_switches_instead_of_adding_rotation(self):
        page = self.make_page()
        page.table.setCurrentCell(0, 0)
        page.table.doubleClicked.emit(page.table.model().index(0, 0))
        self.assertIn(('change_map', '1', map_record()['code']), page.api.calls)
        self.assertFalse(any(call[0] == 'maps_set' for call in page.api.calls))

    def test_switch_without_selection_asks_for_a_map(self):
        page = self.make_page()
        page.switch_selected()
        self.assertEqual(page.api.calls, [])
        self.assertIn('先点一行地图', page.status.text())

    def test_switch_failure_reports_server_error_and_keeps_button(self):
        page = self.make_page()
        page.api.results['change_map'] = {'ok': False, 'error': '服务器未确认'}
        page.switch_now(map_record()['code'])
        self.assertEqual([call[0] for call in page.api.calls], ['change_map'])
        self.assertEqual(page.status.text(), '服务器未确认')

    def make_picker(self, **kwargs):
        from desktop.maps import MapPickerDialog
        pool = MapPool(path=Path(self.tmp.name) / 'pool.json',
                       official=[map_record(), map_row('B')])
        pool.load()
        dialog = MapPickerDialog(pool, **kwargs)
        self.addCleanup(dialog.close)
        return dialog

    def test_picker_selected_row_is_switched_by_the_button(self):
        dialog = self.make_picker(current=map_record()['code'])
        dialog.table.setCurrentCell(0, 0)
        dialog.switch_button.click()
        self.assertEqual(dialog.picked, map_record()['code'])
        self.assertEqual(dialog.result(), 1)

    def test_picker_custom_code_is_switched_by_the_same_button(self):
        dialog = self.make_picker()
        dialog.custom.setText('_9x9_Custom_MAP')
        dialog.switch_button.click()
        self.assertEqual(dialog.picked, '_9x9_Custom_MAP')

    def test_picker_double_click_switches(self):
        dialog = self.make_picker()
        dialog.table.setCurrentCell(0, 0)
        dialog.table.doubleClicked.emit(dialog.table.model().index(0, 0))
        self.assertEqual(dialog.picked, map_record()['code'])

    def test_picker_without_selection_or_code_keeps_open(self):
        dialog = self.make_picker()
        dialog.switch_button.click()
        self.assertIsNone(dialog.picked)
        self.assertIn('先点一行地图', dialog.status.text())

    def test_picker_hosts_pool_management_and_page_no_longer_does(self):
        from PySide6.QtWidgets import QPushButton
        dialog = self.make_picker()
        labels = {button.text() for button in dialog.findChildren(QPushButton)}
        page = self.make_page()
        page_labels = {button.text() for button in page.findChildren(QPushButton)}
        for text in ('添加', '编辑', '删除', '合并官方更新', '恢复默认', '导入', '导出'):
            self.assertIn(text, labels)
        for text in ('合并官方更新', '恢复默认', '导入', '导出', '添加', '编辑'):
            self.assertNotIn(text, page_labels)
        self.assertNotIn('立即换图', page_labels)
        self.assertFalse(hasattr(page, 'custom_code'))
        self.assertIn('选择地图（立刻切换）', page_labels)

    def test_picker_pool_edit_is_persisted_and_reported(self):
        dialog = self.make_picker()
        changed = []
        dialog.on_pool_changed = lambda: changed.append(True)
        dialog.pool.add({'code': '_9x9_New_MAP', 'name': 'NEW', 'mode': 'CONQ'})
        dialog._save_pool()
        self.assertEqual(len(dialog.rows), len(dialog.pool.maps))
        self.assertTrue(changed)
        self.assertTrue(Path(self.tmp.name, 'pool.json').exists())

    def test_save_rotation_only_calls_maps_set_and_mentions_restart(self):
        page = self.make_page()
        page.load_room()
        page.save_rotation()
        self.assertIn(('maps_set', '1', [map_record()['code']]), page.api.calls)
        self.assertIn('重启', page.status.text())
        self.assertFalse(any(call[0] == 'action' for call in page.api.calls))

    def test_save_rotation_reports_progress_and_refreshes_quietly(self):
        page = self.make_page()
        page.load_room()
        page.api.calls.clear()
        page.save_rotation()
        self.assertEqual([call[0] for call in page.api.calls], ['maps_set', 'room_detail'])
        self.assertIn('已保存', page.status.text())
        self.assertEqual(page.save_button.text(), '保存轮换表')
        self.assertTrue(page.save_button.isEnabled())

    def test_load_room_names_the_button_and_reports_what_it_read(self):
        page = self.make_page()
        self.assertEqual(page.refresh.text(), '读取服务器地图池')
        page.load_room()
        self.assertTrue(page.refresh.isEnabled())
        self.assertEqual(page.refresh.text(), '读取服务器地图池')
        self.assertIn('轮换表 1 条', page.status.text())

    def test_load_room_failure_restores_button_and_says_why(self):
        page = self.make_page()
        page._detail_failed('采集器没响应')
        self.assertTrue(page.refresh.isEnabled())
        self.assertEqual(page.refresh.text(), '读取服务器地图池')
        self.assertIn('采集器没响应', page.status.text())


if __name__ == '__main__':
    unittest.main()