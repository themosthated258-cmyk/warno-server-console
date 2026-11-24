import os
import unittest

os.environ.setdefault('QT_QPA_PLATFORM', 'offscreen')

from desktop.main_window import (
    HTBOTTOM, HTBOTTOMLEFT, HTBOTTOMRIGHT, HTLEFT, HTRIGHT, HTTOP, HTTOPLEFT,
    HTTOPRIGHT, RESIZE_BORDER, resize_hit)

W, H, B = 800, 600, RESIZE_BORDER


def hit(x, y):
    return resize_hit(x, y, W, H, B)


class TestResizeHit(unittest.TestCase):
    def test_edges(self):
        self.assertEqual(hit(1, H // 2), HTLEFT)
        self.assertEqual(hit(W - 1, H // 2), HTRIGHT)
        self.assertEqual(hit(W // 2, 1), HTTOP)
        self.assertEqual(hit(W // 2, H - 1), HTBOTTOM)

    def test_corners_win_over_edges(self):
        self.assertEqual(hit(1, 1), HTTOPLEFT)
        self.assertEqual(hit(W - 1, 1), HTTOPRIGHT)
        self.assertEqual(hit(1, H - 1), HTBOTTOMLEFT)
        self.assertEqual(hit(W - 1, H - 1), HTBOTTOMRIGHT)

    def test_inside_border_returns_zero(self):
        self.assertEqual(hit(B, B), 0)
        self.assertEqual(hit(W - B - 1, H - B - 1), 0)
        self.assertEqual(hit(W // 2, H // 2), 0)

    def test_degenerate_input_returns_zero(self):
        self.assertEqual(resize_hit(0, 0, 0, 0, B), 0)
        self.assertEqual(resize_hit(0, 0, W, H, 0), 0)


if __name__ == '__main__':
    unittest.main()
