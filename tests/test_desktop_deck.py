import os
import unittest

os.environ.setdefault('QT_QPA_PLATFORM', 'offscreen')

from desktop.deck import DeckWindow, ManualDeckPanel, PixmapCache, card_text
from PySide6.QtWidgets import QApplication
from tests.qt_fakes import FakeApi, InlineRunner, card, deck_detail


class TestDesktopDeck(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.app = QApplication.instance() or QApplication([])

    def test_deck_window_renders_transport_and_ban_reason(self):
        win = DeckWindow()
        win.show_detail(deck_detail(cards=[
            card(uid=88, tid=99, tname='运输车', hit=True, reason='捆绑载具被禁')]))
        self.assertIn('捆绑载具被禁', win.cards_text())
        self.assertIn('运输车', win.cards_text())
        self.assertEqual(win.transport_count(), 1)
        self.assertIn('测试师', win.header.text())
        self.assertIn('30 / 50', win.header.text())

    def test_deck_window_renders_all_categories(self):
        win = DeckWindow()
        win.show_detail(deck_detail(cards=[card(uid=1, cat='Logistic'),
                                           card(uid=2, cat='Planes')]))
        self.assertEqual(set(win.category_pages), {'Logistic', 'Infantry', 'Art', 'Tanks',
                                                   'Recons', 'DCA', 'Helis', 'Planes'})
        self.assertIn('单位2', win.cards_text())

    def test_card_text_includes_quantity_xp_price(self):
        text = card_text(card(qty=4, xp=2, price=80))
        self.assertIn('×4', text)
        self.assertIn('★★', text)
        self.assertIn('80点', text)

    def test_invalid_manual_code_does_not_enable_push(self):
        panel = ManualDeckPanel(api=FakeApi(paste_check={'ok': False, 'error': '坏码'}),
                                runner=InlineRunner(), room='1')
        panel.code.setPlainText('bad')
        panel.check()
        self.assertFalse(panel.push_button.isEnabled())
        self.assertIn('坏码', panel.status.text())

    def test_unplayable_manual_code_does_not_enable_push(self):
        panel = ManualDeckPanel(api=FakeApi(paste_check=deck_detail(playable=False)),
                                runner=InlineRunner(), room='1')
        panel.check()
        self.assertFalse(panel.push_button.isEnabled())

    def test_valid_manual_code_pushes_raw_deck_not_clean_action(self):
        api = FakeApi(paste_check=deck_detail(), action={'ok': True})
        panel = ManualDeckPanel(api=api, runner=InlineRunner(), room='1')
        panel.code.setPlainText('deck-code')
        panel.player_ids.setText('7, 8')
        panel.check()
        self.assertTrue(panel.push_button.isEnabled())
        panel.push(confirmed=True)
        actions = [call for call in api.calls if call[0] == 'action']
        self.assertEqual(len(actions), 2)
        self.assertEqual(actions[0][1], 'deck')
        self.assertEqual(actions[0][2], {'pid': '7', 'room': '1', 'code': 'deck-code'})
        self.assertTrue(panel.push_button.isEnabled())

    def test_push_failure_is_visible(self):
        api = FakeApi(paste_check=deck_detail(),
                      action={'ok': False, 'error': 'complexTail 降级不推'})
        panel = ManualDeckPanel(api=api, runner=InlineRunner(), room='1')
        panel.player_ids.setText('7')
        panel.check()
        panel.push(confirmed=True)
        self.assertIn('complexTail 降级不推', panel.status.text())

    def test_pixmap_cache_is_bounded(self):
        cache = PixmapCache(maxsize=2)
        for key in ('a', 'b', 'c'):
            cache.get(key, None)
        self.assertEqual(len(cache), 2)


if __name__ == '__main__':
    unittest.main()
