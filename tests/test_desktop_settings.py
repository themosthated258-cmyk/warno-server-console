import os
import unittest
from unittest import mock

os.environ.setdefault('QT_QPA_PLATFORM', 'offscreen')

from desktop.gamefields import BY_VAR, FIELDS, INT, TEXT, coerce
from desktop.settings import SettingsPage
from PySide6.QtWidgets import QApplication, QComboBox, QLineEdit, QMessageBox, QSpinBox
from tests.qt_fakes import FakeApi, InlineRunner, make_settings_page


class TestDesktopSettings(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.app = QApplication.instance() or QApplication([])

    def test_exact_21_fields(self):
        self.assertEqual(len(FIELDS), 21)
        self.assertEqual([f['var'] for f in FIELDS], [
            'ServerName', 'Password', 'NbMaxPlayer', 'NbMinPlayer', 'MaxTeamSize',
            'DeltaMaxTeamSize', 'GameType', 'CombatRule', 'InitMoney', 'IncomeRate',
            'Upkeep', 'TimeLimit', 'ScoreLimit', 'WarmupCountdown', 'LoadingTimeMax',
            'DeploiementTimeMax', 'DebriefingTimeMax', 'AllowObservers',
            'ObserverDelay', 'MapRotationType', 'InverseSpawnPoints'])

    def test_widget_types_ranges_and_password(self):
        page = make_settings_page()
        self.addCleanup(page.runner.shutdown)
        self.assertIsInstance(page.cards['ServerName'].widget, QLineEdit)
        self.assertEqual(page.cards['Password'].widget.echoMode(), QLineEdit.Password)
        self.assertIsInstance(page.cards['InitMoney'].widget, QSpinBox)
        self.assertEqual(page.cards['InitMoney'].widget.maximum(), 100000)
        self.assertIsInstance(page.cards['GameType'].widget, QComboBox)
        self.assertEqual(len(page.apply_buttons), 21)

    def test_refresh_does_not_overwrite_focused_editor(self):
        page = make_settings_page()
        page.show()
        editor = page.cards['ServerName'].widget
        editor.setFocus()
        QApplication.processEvents()
        self.assertTrue(editor.hasFocus())
        editor.setText('正在输入')
        page.render_values({'ServerName': '服务器旧值'})
        self.assertEqual(editor.text(), '正在输入')
        page.cards['InitMoney'].widget.setValue(1500)
        page.render_values({'InitMoney': '750'})
        self.assertEqual(page.cards['InitMoney'].widget.value(), 750)

    def test_partial_success_is_visible(self):
        page = make_settings_page(apply_result={
            'ok': False, 'runtime_ok': True, 'persist_ok': False,
            'executed': True, 'error': '落盘失败'})
        page.apply_one('InitMoney')
        self.assertIn('已立即生效', page.cards['InitMoney'].status.text())
        self.assertIn('落盘失败', page.cards['InitMoney'].status.text())
        self.assertTrue(page.apply_buttons['InitMoney'].isEnabled())

    def test_apply_one_uses_backend_dual_channel(self):
        page = make_settings_page()
        page.cards['InitMoney'].widget.setValue(1500)
        page.apply_one('InitMoney')
        self.assertEqual(page.api.last_call, ('apply_var', '1', 'InitMoney', '1500'))

    def test_min_players_cannot_exceed_max_players(self):
        page = make_settings_page()
        page.cards['NbMaxPlayer'].widget.setValue(4)
        page.cards['NbMinPlayer'].widget.setValue(8)
        page.apply_one('NbMinPlayer')
        self.assertIn('不能高于', page.cards['NbMinPlayer'].status.text())
        self.assertIsNone(page.api.last_call)

    def test_risky_field_requires_confirmation(self):
        page = make_settings_page()
        with mock.patch.object(QMessageBox, 'question', return_value=QMessageBox.No):
            page.apply_one('MaxTeamSize')
        self.assertIsNone(page.api.last_call)

    def test_pure_rcon_values_unknown_but_editor_enabled(self):
        page = make_settings_page(detail={'ok': True, 'settings': {},
                                          'current_values': False})
        page.load_room('1')
        self.assertIn('无法读取', page.cards['ServerName'].current_label.text())
        self.assertTrue(page.cards['ServerName'].widget.isEnabled())
        self.assertFalse(hasattr(page, 'save_all_button'))

    def test_coerce_validation(self):
        self.assertEqual(coerce(BY_VAR['InitMoney'], '1500'), ('1500', ''))
        self.assertIn('之间', coerce(BY_VAR['InitMoney'], '100001')[1])
        self.assertIn('不能为空', coerce(BY_VAR['ServerName'], ' ')[1])


if __name__ == '__main__':
    unittest.main()
