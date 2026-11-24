# -*- coding: utf-8 -*-
import json
import os
import unittest
from pathlib import Path

from desktop.app import app_paths


ROOT = Path(__file__).resolve().parents[1]


class TestReleaseContents(unittest.TestCase):
    def test_writable_data_is_next_to_exe_not_internal(self):
        paths = app_paths(frozen=True, executable=Path('D:/App/WARNO控制器2.0.exe'))
        self.assertEqual(paths.data_dir, Path('D:/App/data'))
        self.assertEqual(paths.config_file, Path('D:/App/config.json'))

    def test_build_files_define_onedir_without_clean(self):
        spec = (ROOT / 'WARNO控制器2.0桌面.spec').read_text(encoding='utf-8')
        build = (ROOT / 'build_desktop.bat').read_text(encoding='utf-8')
        self.assertIn('COLLECT(', spec)
        self.assertIn("console=False", spec)
        self.assertIn("('meta', 'meta')", spec)
        self.assertIn("CONF['distpath'] =", spec)
        self.assertIn('data_source', spec)
        self.assertNotIn('--clean', build)
        self.assertNotIn('*WARNO*', build)
        self.assertIn('WARNO控制器2.0.exe', build)

    @unittest.skipUnless(os.environ.get('WARNO_RELEASE_DIR'), '尚未指定分发目录')
    def test_release_has_no_real_config_or_tokens(self):
        release = Path(os.environ['WARNO_RELEASE_DIR'])
        forbidden = ['config.json', 'audit.jsonl', 'guard_config.json',
                     'empty_restart.json', 'history.txt']
        for name in forbidden:
            self.assertFalse((release / name).exists(), name)
        for path in release.rglob('*.json'):
            text = path.read_text(encoding='utf-8', errors='ignore')
            self.assertNotIn('agent_token', text, str(path))
            self.assertNotIn('rcon_password', text, str(path))

    @unittest.skipUnless(os.environ.get('WARNO_RELEASE_DIR') and
                         (ROOT / 'config.json').is_file(), '没有本机秘密可供比对')
    def test_release_does_not_contain_source_secret_values(self):
        config = json.loads((ROOT / 'config.json').read_text(encoding='utf-8'))
        secrets = []

        def collect(value, key=''):
            if isinstance(value, dict):
                for child_key, child in value.items():
                    collect(child, child_key)
            elif isinstance(value, list):
                for child in value:
                    collect(child, key)
            elif key.lower() in ('agent_token', 'rcon_password', 'password') and value:
                encoded = str(value).encode('utf-8')
                if len(encoded) >= 4:
                    secrets.append(encoded)

        collect(config)
        self.assertTrue(secrets)
        release = Path(os.environ['WARNO_RELEASE_DIR'])
        leaks = []
        for path in release.rglob('*'):
            if not path.is_file():
                continue
            data = path.read_bytes()
            if any(secret in data for secret in secrets):
                leaks.append(str(path))
        self.assertEqual(leaks, [])

    @unittest.skipUnless(os.environ.get('WARNO_RELEASE_DIR'), '尚未指定分发目录')
    def test_release_contains_program_and_self_contained_data(self):
        release = Path(os.environ['WARNO_RELEASE_DIR'])
        self.assertTrue((release / 'WARNO控制器2.0.exe').is_file())
        self.assertTrue((release / '_internal' / 'meta' / 'maps.json').is_file())
        for name in ('units', 'divisions', 'nations'):
            self.assertTrue(any((release / 'data' / name).glob('*.jpg')), name)


if __name__ == '__main__':
    unittest.main()
