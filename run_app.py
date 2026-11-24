# -*- coding: utf-8 -*-
"""「启动新版.cmd」调用这里：运行源码版，同时把输出写进 data 目录下的 运行日志.txt。

日志里有：后台告警（采集器连不上、拉取失败……）、每个房间名单的变化、Qt 警告、未捕获异常。
不含密码和 token。超过 5 MB 自动换新文件（旧的改名 .old）。"""
import os
import sys
import time

ROOT = os.path.dirname(os.path.abspath(__file__))
os.chdir(ROOT)
sys.path.insert(0, ROOT)
os.environ["WARNO_RUNLOG"] = "1"

data = os.path.join(ROOT, "data")
os.makedirs(data, exist_ok=True)
log_path = os.path.join(data, "运行日志.txt")
if os.path.exists(log_path) and os.path.getsize(log_path) > 5 * 1024 * 1024:
    os.replace(log_path, log_path + ".old")
log_file = open(log_path, "a", encoding="utf-8", buffering=1)


class Tee:
    def __init__(self, stream):
        self.stream = stream

    def write(self, text):
        try:
            if self.stream:
                self.stream.write(text)
        except Exception:
            pass
        try:
            log_file.write(text)
        except Exception:
            pass
        return len(text)

    def flush(self):
        for s in (self.stream, log_file):
            try:
                if s:
                    s.flush()
            except Exception:
                pass


sys.stdout = Tee(sys.stdout)
sys.stderr = Tee(sys.stderr)
print("\n======== 启动源码版 %s ========" % time.strftime("%Y-%m-%d %H:%M:%S"), flush=True)

try:
    from PySide6.QtCore import qInstallMessageHandler

    def _qt_message(mode, context, message):
        if "propagateSizeHints" in message:
            return
        sys.stderr.write("[%s] [Qt] %s\n" % (time.strftime("%H:%M:%S"), message))

    qInstallMessageHandler(_qt_message)
except Exception as exc:
    print("Qt 日志接管失败：%s" % exc)

from desktop.app import main

code = main()
print("======== 程序退出（%s）========" % code, flush=True)
sys.exit(code)
