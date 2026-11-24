import os
import unittest

os.environ.setdefault('QT_QPA_PLATFORM', 'offscreen')

from PySide6.QtCore import QPoint, QPointF, Qt
from PySide6.QtGui import QWheelEvent
from PySide6.QtWidgets import (
    QApplication, QLabel, QScrollArea, QVBoxLayout, QWidget)

from desktop.widgets import WheelSafeComboBox, WheelSafeSpinBox


def wheel_down():
    return QWheelEvent(QPointF(5, 5), QPointF(5, 5), QPoint(0, -120), QPoint(0, -120),
                       Qt.NoButton, Qt.NoModifier, Qt.NoScrollPhase, False)


class TestWheelSafe(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.app = QApplication.instance() or QApplication([])

    def _scroll_page(self, widget):
        scroll = QScrollArea()
        inner = QWidget()
        layout = QVBoxLayout(inner)
        layout.addWidget(widget)
        for index in range(40):
            layout.addWidget(QLabel('行 %d' % index))
        inner.setMinimumHeight(1600)
        scroll.setWidget(inner)
        scroll.setWidgetResizable(True)
        scroll.resize(320, 240)
        scroll.show()
        self.app.processEvents()
        self.addCleanup(scroll.close)
        return scroll

    def test_unfocused_spinbox_scrolls_page_not_value(self):
        spin = WheelSafeSpinBox()
        spin.setRange(0, 100)
        spin.setValue(50)
        scroll = self._scroll_page(spin)
        bar = scroll.verticalScrollBar()
        bar.setValue(0)
        spin.clearFocus()
        self.app.processEvents()
        self.assertFalse(spin.hasFocus())
        self.app.sendEvent(spin, wheel_down())
        self.assertEqual(spin.value(), 50)
        self.assertGreater(bar.value(), 0)

    def test_focused_spinbox_wheel_still_scrolls_not_value(self):
        spin = WheelSafeSpinBox()
        spin.setRange(0, 100)
        spin.setValue(50)
        scroll = self._scroll_page(spin)
        bar = scroll.verticalScrollBar()
        bar.setValue(0)
        spin.setFocus()
        self.app.processEvents()
        self.app.sendEvent(spin, wheel_down())
        self.assertEqual(spin.value(), 50)
        self.assertGreater(bar.value(), 0)

    def test_unfocused_combobox_scrolls_page_not_index(self):
        combo = WheelSafeComboBox()
        combo.addItems(['甲', '乙', '丙'])
        combo.setCurrentIndex(1)
        scroll = self._scroll_page(combo)
        bar = scroll.verticalScrollBar()
        bar.setValue(0)
        combo.clearFocus()
        self.app.processEvents()
        self.app.sendEvent(combo, wheel_down())
        self.assertEqual(combo.currentIndex(), 1)
        self.assertGreater(bar.value(), 0)

    def test_focused_combobox_wheel_still_scrolls_not_index(self):
        combo = WheelSafeComboBox()
        combo.addItems(['甲', '乙', '丙'])
        combo.setCurrentIndex(1)
        scroll = self._scroll_page(combo)
        bar = scroll.verticalScrollBar()
        bar.setValue(0)
        combo.setFocus()
        self.app.processEvents()
        self.app.sendEvent(combo, wheel_down())
        self.assertEqual(combo.currentIndex(), 1)
        self.assertGreater(bar.value(), 0)

    def test_settings_page_uses_wheel_safe_widgets(self):
        from tests.qt_fakes import make_settings_page
        page = make_settings_page()
        self.addCleanup(page.close)
        self.assertIsInstance(page.cards['InitMoney'].widget, WheelSafeSpinBox)
        self.assertIsInstance(page.cards['GameType'].widget, WheelSafeComboBox)

    def test_no_application_level_event_filter(self):
        # 应用级 Python 事件过滤器在 PySide6 6.11.1 + Py3.14 下
        # 会导致原生右键菜单概率性 native 崩溃，禁止复活。
        from desktop.main_window import MainWindow
        from tests.qt_fakes import FakeApi, InlineRunner, memory_state
        api = FakeApi(sites={'ok': True, 'sites': [{'id': 's1', 'name': '测试站', 'rooms': []}],
                             'groups': []},
                      dashboard={'ok': True, 'sites': []},
                      empty_restart_cfg={'ok': True, 'enabled': True})
        window = MainWindow(api=api, runner=InlineRunner(), state=memory_state())
        self.addCleanup(window.close)
        self.assertIsNone(getattr(self.app, '_wheel_guard', None))


if __name__ == '__main__':
    unittest.main()