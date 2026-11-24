import os
import unittest
from pathlib import Path

os.environ.setdefault('QT_QPA_PLATFORM', 'offscreen')

from desktop.room import RoomPage
from desktop.state import History
from PySide6.QtWidgets import QApplication
from tests.qt_fakes import FakeApi, InlineRunner, player, room, snapshot


class TestDesktopRoomHeader(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.app = QApplication.instance() or QApplication([])

    def make_page(self, meta, site=None):
        extra = {'site': site} if site is not None else {}
        data = snapshot([player('1')], rooms=[meta], **extra)
        api = FakeApi(snapshot=data, set_site={'ok': True},
                      maps_pool={'ok': True, 'maps': []})
        page = RoomPage(api, InlineRunner(), 'site1', '1', on_back=lambda: None,
                        history=History(Path(os.devnull), enabled=False))
        self.addCleanup(page.close)
        page.players_page.apply_snapshot(data)
        return page

    def test_header_shows_server_name_phase_badge_and_big_summary(self):
        page = self.make_page(room('1', name='Hanover 1-1th Arm Cav', online=3, max=20,
                                   phase='战斗中', map_zh='黑森州'))
        self.assertEqual(page.title.text(), 'Hanover 1-1th Arm Cav')
        self.assertEqual(page.badge.text(), '战斗中')
        self.assertEqual(page.badge.property('phase'), 'playing')
        self.assertIn('3 / 20 人', page.summary.text())
        self.assertIn('黑森州', page.summary.text())
        self.assertEqual(page.summary.objectName(), 'RoomSummary')

    def test_waiting_phase_is_gray_badge(self):
        page = self.make_page(room('1', phase='等待玩家'))
        self.assertEqual(page.badge.property('phase'), 'waiting')

    def test_deployment_phase_is_amber_badge(self):
        page = self.make_page(room('1', phase='部署阶段'))
        self.assertEqual(page.badge.property('phase'), 'busy')

    def test_stopped_container_says_so_instead_of_fake_waiting_players(self):
        page = self.make_page(room('1', running=False, phase='等待玩家'))
        self.assertEqual(page.badge.text(), '容器未运行')
        self.assertEqual(page.badge.property('phase'), 'down')
        self.assertIn('容器没在运行', page.summary.text())

    def test_missing_meta_keeps_placeholder(self):
        page = self.make_page(room('2'))
        self.assertIn('等待刷新', page.summary.text())

    def test_pure_rcon_site_warns_and_disables_agent_only_actions(self):
        page = self.make_page(room('1'), site={'has_agent': False})
        self.assertFalse(page.capability_banner.isHidden())
        self.assertIn('纯 RCON', page.capability_banner.text())
        self.assertFalse(page.maps_page.refresh.isEnabled())
        self.assertFalse(page.maps_page.save_button.isEnabled())
        self.assertFalse(page.guard_page.enabled.isEnabled())
        self.assertFalse(page.guard_page.save_button.isEnabled())
        api_calls = len(page.maps_page.api.calls)
        page.maps_page.load_room()
        self.assertEqual(len(page.maps_page.api.calls), api_calls)
        self.assertIn('纯 RCON', page.maps_page.status.text())

    def test_agent_site_keeps_actions_enabled_and_banner_hidden(self):
        page = self.make_page(room('1'), site={'has_agent': True})
        self.assertTrue(page.capability_banner.isHidden())
        self.assertTrue(page.maps_page.refresh.isEnabled())
        self.assertTrue(page.guard_page.save_button.isEnabled())

    def test_capability_flip_reapplies_when_snapshot_changes(self):
        page = self.make_page(room('1'), site={'has_agent': True})
        self.assertTrue(page.guard_page.enabled.isEnabled())
        page.players_page.apply_snapshot(
            snapshot([player('1')], rooms=[room('1')], site={'has_agent': False}))
        self.assertFalse(page.capability_banner.isHidden())
        self.assertFalse(page.guard_page.enabled.isEnabled())
        page.players_page.apply_snapshot(
            snapshot([player('1')], rooms=[room('1')], site={'has_agent': True}))
        self.assertTrue(page.capability_banner.isHidden())
        self.assertTrue(page.guard_page.enabled.isEnabled())

    def test_long_server_name_elides_not_overflow(self):
        from desktop.widgets import ElidedLabel
        from PySide6.QtTest import QTest
        page = self.make_page(room('1', name='超长服务器名' * 30, phase='等待玩家',
                                   map_zh='黑森州'))
        self.assertIsInstance(page.title, ElidedLabel)
        page.resize(900, 600)
        page.show()
        QTest.qWait(30)
        self.assertLess(page.summary.x() + page.summary.width(), page.width())


if __name__ == '__main__':
    unittest.main()