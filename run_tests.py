# -*- coding: utf-8 -*-
"""双击「跑测试.cmd」会调用这里：跑全部测试，结果写到 tests 目录下的 _最近一次测试结果.txt。"""
import io
import os
import sys
import time
import unittest

ROOT = os.path.dirname(os.path.abspath(__file__))
os.chdir(ROOT)
sys.path.insert(0, ROOT)
os.environ.setdefault("QT_QPA_PLATFORM", "offscreen")

print("正在跑全部测试，大约 30 秒，请不要关闭窗口……", flush=True)
buf = io.StringIO()
t0 = time.time()
suite = unittest.defaultTestLoader.discover(os.path.join(ROOT, "tests"), pattern="test_*.py")
result = unittest.TextTestRunner(stream=buf, verbosity=2).run(suite)
cost = time.time() - t0

summary = "共 %d 项，失败 %d，报错 %d，跳过 %d，用时 %.1f 秒" % (
    result.testsRun, len(result.failures), len(result.errors), len(result.skipped), cost)
verdict = "OK" if result.wasSuccessful() else "FAILED"
out = os.path.join(ROOT, "tests", "_最近一次测试结果.txt")
with open(out, "w", encoding="utf-8") as fh:
    fh.write(verdict + "\n" + summary + "\n\n" + buf.getvalue())

print()
print(verdict)
print(summary)
print("完整结果已保存到 tests\\_最近一次测试结果.txt")
