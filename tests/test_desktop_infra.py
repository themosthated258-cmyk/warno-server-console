import json
import os
import tempfile
import threading
import unittest
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

os.environ.setdefault('QT_QPA_PLATFORM', 'offscreen')

from desktop.api import ApiClient, ApiError
from desktop.diagnostics import SlowLog, install_excepthook, redact
from desktop.state import History, UiState
from desktop.theme import THEMES, apply_theme
from desktop.workers import Runner
from PySide6.QtWidgets import QApplication


class ApiHandler(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def do_POST(self):
        length = int(self.headers.get('Content-Length') or 0)
        args = json.loads(self.rfile.read(length) or b'[]')
        if self.path == '/api/echo':
            body = {'ok': True, 'args': args}
            code = 200
        elif self.path == '/api/failure':
            body = {'error': '明确的失败'}
            code = 200
        else:
            body = {'error': 'secret-body-must-not-leak'}
            code = 404
        raw = json.dumps(body, ensure_ascii=False).encode('utf-8')
        self.send_response(code)
        self.send_header('Content-Type', 'application/json; charset=utf-8')
        self.send_header('Content-Length', str(len(raw)))
        self.end_headers()
        self.wfile.write(raw)


class TestDesktopInfra(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.app = QApplication.instance() or QApplication([])
        cls.server = ThreadingHTTPServer(('127.0.0.1', 0), ApiHandler)
        cls.server_port = cls.server.server_address[1]
        cls.thread = threading.Thread(target=cls.server.serve_forever, daemon=True)
        cls.thread.start()

    @classmethod
    def tearDownClass(cls):
        cls.server.shutdown()
        cls.server.server_close()
        cls.thread.join(timeout=5)

    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        self.state_path = Path(self.tmp.name) / 'ui_state.json'

    def test_api_roundtrip(self):
        client = ApiClient('127.0.0.1', self.server_port, timeout=1)
        result = client.call('echo', '1', {'x': 2})
        self.assertEqual(result['args'], ['1', {'x': 2}])

    def test_api_error_raises_without_leaking_body(self):
        client = ApiClient('127.0.0.1', self.server_port, timeout=1)
        with self.assertRaises(ApiError) as caught:
            client.call('missing')
        self.assertNotIn('secret-body-must-not-leak', str(caught.exception))

    def test_api_error_object_raises(self):
        client = ApiClient('127.0.0.1', self.server_port, timeout=1)
        with self.assertRaisesRegex(ApiError, '明确的失败'):
            client.call('failure')

    def test_same_key_is_not_submitted_twice(self):
        runner = Runner(max_workers=1)
        gate = threading.Event()
        self.assertTrue(runner.submit('kick', lambda: gate.wait(1),
                                      lambda _: None, lambda _: None))
        self.assertFalse(runner.submit('kick', lambda: None,
                                       lambda _: None, lambda _: None))
        self.assertTrue(runner.submit('other', lambda: None,
                                      lambda _: None, lambda _: None))
        gate.set()
        runner.shutdown()

    def test_broken_ui_state_returns_defaults(self):
        self.state_path.write_text('{broken', encoding='utf-8')
        state = UiState(self.state_path).load()
        self.assertEqual(state['theme'], 'graphite')
        self.assertEqual(state['view'], 'table')
        self.assertIsNone(state['geometry'])

    def test_ui_state_atomic_roundtrip(self):
        store = UiState(self.state_path)
        expected = store.load()
        expected.update({'theme': 'brass', 'room': '2', 'maximized': True})
        store.save(expected)
        self.assertEqual(store.load(), expected)
        self.assertFalse(Path(str(self.state_path) + '.tmp').exists())

    def test_theme_has_only_approved_tokens(self):
        self.assertEqual(set(THEMES), {'graphite', 'brass'})
        apply_theme(self.app, 'brass')
        self.assertIn('#c9a86a', self.app.styleSheet())
        self.assertIn('QDialog { background:', self.app.styleSheet())
        apply_theme(self.app, 'not-a-theme')
        self.assertIn('#9aa4c0', self.app.styleSheet())

    def test_history_limit_and_navigation(self):
        path = Path(self.tmp.name) / 'history.txt'
        history = History(path, enabled=True, max_items=2)
        history.remember('one')
        history.remember('two')
        history.remember('three')
        self.assertEqual(history.items, ['two', 'three'])
        self.assertEqual(history.previous(), 'three')
        self.assertEqual(history.previous(), 'two')
        self.assertIsNone(history.previous())
        reloaded = History(path, enabled=True, max_items=2)
        self.assertEqual(reloaded.items, ['two', 'three'])

    def test_history_does_not_persist_password_command(self):
        path = Path(self.tmp.name) / 'history.txt'
        history = History(path, enabled=True, max_items=2)
        history.remember('setsvar Password secret value')
        self.assertEqual(history.items, [])
        self.assertFalse(path.exists())

    def test_diagnostics_writes_redacted_crash_and_slow_log(self):
        crash = Path(self.tmp.name) / '崩溃日志.txt'
        slow = Path(self.tmp.name) / '慢操作.log'
        hook = install_excepthook(crash)
        try:
            raise RuntimeError('token=abc123 Password="secret value"')
        except RuntimeError as exc:
            hook(type(exc), exc, exc.__traceback__)
        text = crash.read_text(encoding='utf-8')
        self.assertNotIn('abc123', text)
        self.assertNotIn('secret value', text)
        self.assertIn('<redacted>', text)
        log = SlowLog(slow)
        log.record('refresh', 499)
        self.assertFalse(slow.exists())
        log.record('rcon_password=abcdef', 501)
        slow_text = slow.read_text(encoding='utf-8')
        self.assertNotIn('abcdef', slow_text)
        self.assertIn('<redacted>', slow_text)
        self.assertEqual(redact('Password=secret'), 'Password=<redacted>')
        self.assertEqual(redact('setsvar Password secret value'),
                         'setsvar Password <redacted>')


if __name__ == '__main__':
    unittest.main()
