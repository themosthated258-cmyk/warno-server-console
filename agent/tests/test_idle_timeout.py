import os
import shutil
import socket
import ssl
import subprocess
import sys
import tempfile
import threading
import time
import unittest

sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
import warno_agent as A

_CERT = [None]


def _make_cert(dirpath):
    """证书只生成一次，三个用例类共用（生成一次要一两秒）。"""
    if not shutil.which('openssl'):
        raise unittest.SkipTest('openssl CLI not available')
    if _CERT[0] is None:
        cert = os.path.join(dirpath, 'cert.pem')
        key = os.path.join(dirpath, 'key.pem')
        subprocess.run(['openssl', 'req', '-x509', '-newkey', 'rsa:2048', '-nodes',
                        '-keyout', key, '-out', cert, '-days', '2', '-subj', '/CN=localhost'],
                       check=True, capture_output=True)
        _CERT[0] = (cert, key)
    return _CERT[0]


def _wait_threads_back(baseline, seconds=5.0):
    """等处理线程退出：线程数回到 baseline 及以下返回 True，超时返回 False。"""
    deadline = time.monotonic() + seconds
    while time.monotonic() < deadline:
        if threading.active_count() <= baseline:
            return True
        time.sleep(0.05)
    return False


def _closed(conn):
    """等服务器断开。收到「对端已关闭」返回 True；等到自己超时返回 False。"""
    try:
        return conn.recv(4096) == b''
    except TimeoutError:
        return False
    except (ssl.SSLError, ConnectionError, OSError):
        # TLS 层或系统用「连接被重置 / 提前关闭」报出来，同样说明服务器已经断开
        return True


def _exchange(conn):
    """发一个请求，读完状态行、头和正文（按 Content-Length）。返回状态行。"""
    conn.sendall(b'GET /health HTTP/1.1\r\nHost: x\r\n\r\n')
    buf = b''
    while b'\r\n\r\n' not in buf:
        chunk = conn.recv(4096)
        if not chunk:
            raise AssertionError('服务器提前断开了连接')
        buf += chunk
    head, body = buf.split(b'\r\n\r\n', 1)
    status = head.split(b'\r\n')[0]
    length = 0
    for line in head.split(b'\r\n')[1:]:
        k, _, v = line.partition(b':')
        if k.strip().lower() == b'content-length':
            length = int(v.strip())
    while len(body) < length:
        chunk = conn.recv(4096)
        if not chunk:
            raise AssertionError('正文没读完服务器就断开了')
        body += chunk
    return status


class _IdleServerMixin(object):
    """公共部分：起一个采集器，把空闲时限调到 1 秒方便测试。

    注意：行为用例只证明「设了时限之后断开机制真的管用」；
    出厂默认值带不带时限，由 test_shipped_default_has_an_idle_timeout 单独把关——
    BUG-029 的毛病恰恰是出厂默认没有时限。
    """

    USE_TLS = True
    IDLE_TIMEOUT = 1.0

    @classmethod
    def setUpClass(cls):
        cls.tmp = tempfile.TemporaryDirectory()
        if cls.USE_TLS:
            cert, key = _make_cert(cls.tmp.name)
            ctx = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
            ctx.load_cert_chain(cert, key)
        else:
            ctx = None
        A.Handler.states = {}
        A.Handler.token = None
        cls._old_timeout = A.Handler.timeout
        A.Handler.timeout = cls.IDLE_TIMEOUT
        cls.srv = A.TLSThreadingHTTPServer(('127.0.0.1', 0), A.Handler)
        cls.srv.ctx = ctx
        cls.port = cls.srv.server_address[1]
        cls.thread = threading.Thread(target=cls.srv.serve_forever, daemon=True)
        cls.thread.start()

    @classmethod
    def tearDownClass(cls):
        cls.srv.shutdown()
        cls.srv.server_close()
        A.Handler.timeout = cls._old_timeout
        cls.tmp.cleanup()

    def _connect(self):
        raw = socket.create_connection(('127.0.0.1', self.port), timeout=5)
        if self.srv.ctx is None:
            return raw
        cli = ssl.SSLContext(ssl.PROTOCOL_TLS_CLIENT)
        cli.check_hostname = False
        cli.verify_mode = ssl.CERT_NONE
        return cli.wrap_socket(raw)

    def test_shipped_default_has_an_idle_timeout(self):
        """出厂默认必须带空闲时限（这里读的是修改前保存的原值）。"""
        original = type(self)._old_timeout
        self.assertIsNotNone(original, '采集器的连接出厂默认没有空闲时限：断线的连接永远不释放（BUG-029）')
        self.assertGreaterEqual(original, 60, '空闲时限太短，桌面端稍微一停就会被误断开')
        self.assertLessEqual(original, 600, '空闲时限太长，断线的连接要很久才释放')

    def test_silent_connection_is_closed_by_server(self):
        """BUG-029：发完一个请求后不再说话（像电脑端断网），服务器必须主动断开。"""
        baseline = threading.active_count()
        conn = self._connect()
        try:
            self.assertIn(b'200', _exchange(conn))
            conn.settimeout(5)
            self.assertTrue(_closed(conn), '发完请求后沉默 5 秒，服务器仍然没有断开这条连接')
            self.assertTrue(_wait_threads_back(baseline),
                            '服务器没有释放处理线程：threading.active_count()=%d，基线=%d'
                            % (threading.active_count(), baseline))
        finally:
            conn.close()

    def test_connection_that_never_speaks_is_closed(self):
        """只连上、一个字节都不发（公网扫描器、半开连接），也要在时限内断开。"""
        baseline = threading.active_count()
        conn = self._connect()
        try:
            conn.settimeout(6)
            self.assertTrue(_closed(conn), '连上后一言不发，服务器仍然没有断开这条连接')
            self.assertTrue(_wait_threads_back(baseline),
                            '服务器没有释放处理线程：threading.active_count()=%d，基线=%d'
                            % (threading.active_count(), baseline))
        finally:
            conn.close()

    def test_busy_connection_is_not_cut(self):
        """连续正常发请求的长连接不能被误伤（桌面端就是这种用法）。"""
        conn = self._connect()
        try:
            conn.settimeout(5)
            for _ in range(4):
                self.assertIn(b'200', _exchange(conn))
                time.sleep(self.IDLE_TIMEOUT * 0.5)
        finally:
            conn.close()


class TestIdleTimeoutTls(_IdleServerMixin, unittest.TestCase):
    USE_TLS = True


class TestIdleTimeoutPlain(_IdleServerMixin, unittest.TestCase):
    USE_TLS = False


if __name__ == '__main__':
    unittest.main()
