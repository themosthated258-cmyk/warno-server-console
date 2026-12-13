import os
import shutil
import socket
import ssl
import subprocess
import sys
import tempfile
import threading
import unittest
import urllib.request

sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
import warno_agent as A


def _make_cert(dirpath):
    if not shutil.which('openssl'):
        raise unittest.SkipTest('openssl CLI not available')
    cert = os.path.join(dirpath, 'cert.pem')
    key = os.path.join(dirpath, 'key.pem')
    subprocess.run(['openssl', 'req', '-x509', '-newkey', 'rsa:2048', '-nodes',
                    '-keyout', key, '-out', cert, '-days', '2', '-subj', '/CN=localhost'],
                   check=True, capture_output=True)
    return cert, key


class TestTlsAcceptNonBlocking(unittest.TestCase):
    """回归：TLS 握手不得发生在 accept 主循环（vps1 2026-11-19 卡死事故）。"""

    @classmethod
    def setUpClass(cls):
        cls.tmp = tempfile.TemporaryDirectory()
        cert, key = _make_cert(cls.tmp.name)
        ctx = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        ctx.load_cert_chain(cert, key)
        A.Handler.states = {}
        A.Handler.token = None
        cls.srv = A.TLSThreadingHTTPServer(('127.0.0.1', 0), A.Handler)
        cls.srv.ctx = ctx
        cls.port = cls.srv.server_address[1]
        cls.thread = threading.Thread(target=cls.srv.serve_forever, daemon=True)
        cls.thread.start()

    @classmethod
    def tearDownClass(cls):
        cls.srv.shutdown()
        cls.srv.server_close()
        cls.tmp.cleanup()

    def test_listening_socket_not_ssl_wrapped(self):
        self.assertNotIsInstance(self.srv.socket, ssl.SSLSocket)

    def test_half_open_connection_does_not_block_accept(self):
        silent = socket.create_connection(('127.0.0.1', self.port), timeout=5)
        try:
            # 只 TCP 连接、不发任何 TLS hello —— 旧写法会把 accept 卡死在这里
            cli = ssl.create_default_context()
            cli.check_hostname = False
            cli.verify_mode = ssl.CERT_NONE
            req = urllib.request.Request('https://127.0.0.1:%d/health' % self.port)
            with urllib.request.urlopen(req, timeout=5, context=cli) as r:
                self.assertEqual(r.status, 200)
        finally:
            silent.close()

    def test_second_half_open_still_serves(self):
        s1 = socket.create_connection(('127.0.0.1', self.port), timeout=5)
        s2 = socket.create_connection(('127.0.0.1', self.port), timeout=5)
        try:
            cli = ssl.create_default_context()
            cli.check_hostname = False
            cli.verify_mode = ssl.CERT_NONE
            with urllib.request.urlopen('https://127.0.0.1:%d/health' % self.port,
                                        timeout=5, context=cli) as r:
                self.assertEqual(r.status, 200)
        finally:
            s1.close()
            s2.close()


if __name__ == '__main__':
    unittest.main()