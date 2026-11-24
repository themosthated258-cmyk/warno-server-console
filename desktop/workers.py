import threading
import time

from PySide6.QtCore import QObject, QRunnable, QThreadPool, Signal, Slot

from backend import runlog

# 例行刷新（每 0.5~1 秒一次）偶尔撞车是正常的，不记；只记「点了没反应」要查的那些
_PERIODIC_KEYS = ('snapshot:', 'console:feed:', 'dashboard')
SLOW_CALL_S = 3.0     # 一个请求等超过这么久就往运行日志记一笔
_last_slow = {}


class CallSignals(QObject):
    done = Signal(object)
    error = Signal(str)
    finished = Signal(str)


class Call(QRunnable):
    def __init__(self, key, fn):
        super().__init__()
        self.key = key
        self.fn = fn
        self.signals = CallSignals()

    @Slot()
    def run(self):
        t0 = time.monotonic()
        try:
            self.signals.done.emit(self.fn())
        except Exception as exc:
            self.signals.error.emit(str(exc))
        finally:
            elapsed = time.monotonic() - t0
            if elapsed > SLOW_CALL_S and elapsed - _last_slow.get(self.key, -999.0) >= 10.0:
                # 同一个请求 10 秒内只记一次，免得刷屏
                _last_slow[self.key] = elapsed
                if len(_last_slow) > 500:
                    _last_slow.clear()
                runlog('[请求] %s 等了 %.1f 秒才返回' % (self.key, elapsed))
            self.signals.finished.emit(self.key)


class Runner(QObject):
    def __init__(self, max_workers=8):
        super().__init__()
        self.pool = QThreadPool(self)
        self.pool.setMaxThreadCount(max_workers)
        self.active = set()
        self._calls = {}
        self.lock = threading.Lock()

    def submit(self, key, fn, on_done, on_error):
        with self.lock:
            if key in self.active:
                if not key.startswith(_PERIODIC_KEYS):
                    runlog("[界面] 请求被忽略（同一个请求上一次还没返回）：%s" % key)
                return False
            self.active.add(key)
        call = Call(key, fn)
        # QThreadPool 默认跑完即删 Call；lambda 连接没有接收者寿命跟踪，
        # 排队中的回调会与发送者销毁竞争 → native 堆损坏。
        # 改为 Runner 持有引用，finished（GUI 线程、排在回调之后）里释放。
        call.setAutoDelete(False)
        call.signals.done.connect(on_done)
        call.signals.error.connect(on_error)
        call.signals.finished.connect(self._finished)
        with self.lock:
            self._calls[key] = call
        self.pool.start(call)
        return True

    def _finished(self, key):
        with self.lock:
            self.active.discard(key)
            self._calls.pop(key, None)

    def shutdown(self):
        self.pool.clear()
        finished = self.pool.waitForDone(10000)
        with self.lock:
            self.active.clear()
            self._calls.clear()
        return finished
