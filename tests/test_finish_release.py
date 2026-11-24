# -*- coding: utf-8 -*-
"""打包收尾（2026-11-25）：一个能发给别人的包必须自己证明自己是干净的。

之前的打包脚本只跑 PyInstaller，说明书 / 采集器 / 示例配置靠人手拷，
所以出现过「README 说包里有 0.1.7 采集器，包里其实没有」「分发目录里躺着真实密码」。
"""
import os
import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
# 放在根目录而不是 packaging\：packaging 是 Python 里一个常用库的名字，放那儿导入会撞车
import finish_release as F

ROOT = Path(__file__).resolve().parents[1]


def fake_release(root):
    root.mkdir(parents=True)
    (root / F.EXE_NAME).write_bytes(b'MZ fake')
    (root / '_internal' / 'meta').mkdir(parents=True)
    (root / '_internal' / 'meta' / 'maps.json').write_text('{}', encoding='utf-8')
    for name in ('units', 'divisions', 'nations'):
        (root / 'data' / name).mkdir(parents=True)
        (root / 'data' / name / 'x.jpg').write_bytes(b'\xff\xd8\xff')
    return root


class TestFinishRelease(unittest.TestCase):
    def test_assembles_complete_package_and_writes_checksums_last(self):
        with tempfile.TemporaryDirectory() as td:
            rel = fake_release(Path(td) / 'release')
            self.assertEqual(F.main(rel), 0)
            self.assertTrue((rel / 'README.md').is_file())
            self.assertTrue((rel / 'docs' / '00-先读我.md').is_file())
            for name in F.AGENT_FILES:
                self.assertTrue((rel / 'agent' / name).is_file(), name)
            self.assertEqual((rel / 'config.example.json').read_text(encoding='utf-8'),
                             '{\n  "groups": []\n}\n')
            files = [p for p in rel.rglob('*') if p.is_file()]
            lines = (rel / F.CHECK_NAME).read_text(encoding='utf-8').splitlines()
            self.assertEqual(len(lines), len(files) - 1)          # 只少校验.txt 自己
            self.assertFalse(any(l.endswith(F.CHECK_NAME) for l in lines))
            self.assertEqual([l.split(' *', 1)[1] for l in lines],
                             sorted(l.split(' *', 1)[1] for l in lines))   # 按路径排序
            self.assertIn(' *agent/install_agent.sh', '\n'.join(lines))
            self.assertIn('WARNO控制器2.0.exe', '\n'.join(lines))

    def test_agent_folder_has_no_leftover_files(self):
        # 包里的 agent 只放这五个文件：源码目录里的 __pycache__、备份不能带出去
        with tempfile.TemporaryDirectory() as td:
            rel = fake_release(Path(td) / 'release')
            F.main(rel)
            self.assertEqual(sorted(p.name for p in (rel / 'agent').iterdir()),
                             sorted(F.AGENT_FILES))

    def test_package_with_real_config_is_rejected_and_has_no_checksums(self):
        with tempfile.TemporaryDirectory() as td:
            rel = fake_release(Path(td) / 'release')
            (rel / 'config.json').write_text('{"agent_token": "x"}', encoding='utf-8')
            self.assertEqual(F.main(rel), 1)
            self.assertFalse((rel / F.CHECK_NAME).exists())       # 没过检查就不该有校验文件

    def test_build_script_runs_finish_step_last(self):
        build = (ROOT / 'build_desktop.bat').read_text(encoding='utf-8')
        self.assertIn('finish_release.py', build)
        self.assertLess(build.index('PyInstaller'), build.index('finish_release.py'))
        self.assertLess(build.index('config.template.json'), build.index('finish_release.py'))

    def test_file_version_matches_25(self):
        info = (ROOT / 'packaging' / 'version_info.txt').read_text(encoding='utf-8')
        self.assertIn('filevers=(2, 5, 0, 0)', info)
        self.assertIn("'ProductVersion', '2.5.0.0'", info)


if __name__ == '__main__':
    unittest.main()
