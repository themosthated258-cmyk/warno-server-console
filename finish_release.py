# -*- coding: utf-8 -*-
"""打包收尾（build_desktop.bat 的最后一步会调用）。

PyInstaller 只负责生成 exe 和 _internal。一个能发给别人的完整包还差：
README、说明书、采集器、不含任何密码的示例配置；然后要在**这个包**上跑一遍
发布检查（不带真实配置、不含本机秘密值、数据齐全）；最后生成 校验.txt。

校验.txt 必须最后生成，否则它会把自己也算进去、自我矛盾。

用法：python finish_release.py <发布目录>

放在项目根目录而不是 packaging\ 下：packaging 是 Python 里一个常用库的名字，放那儿会撞车。
"""
import hashlib
import json
import os
import shutil
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent
EXE_NAME = 'WARNO控制器2.0.exe'
CHECK_NAME = '校验.txt'
AGENT_FILES = ('warno_agent.py', 'install_agent.sh', 'divisions_meta.json',
              'unit_names.json', 'README.md')


def _sha256(path):
    h = hashlib.sha256()
    with open(path, 'rb') as f:
        for chunk in iter(lambda: f.read(1 << 20), b''):
            h.update(chunk)
    return h.hexdigest()


def write_checksums(release):
    """逐文件 SHA-256，路径用 /，按路径排序。校验.txt 自身不计入。"""
    release = Path(release)
    files = sorted((p for p in release.rglob('*')
                    if p.is_file() and p.name != CHECK_NAME),
                   key=lambda p: p.relative_to(release).as_posix())   # 按路径字符串排，Windows / Linux 一致
    lines = ['%s *%s' % (_sha256(p), p.relative_to(release).as_posix()) for p in files]
    (release / CHECK_NAME).write_text('\n'.join(lines) + '\n', encoding='utf-8')
    return len(lines)


def main(release):
    release = Path(release).resolve()
    if not (release / EXE_NAME).is_file():
        print('FAIL: %s not found in %s' % (EXE_NAME, release))
        return 1
    shutil.copy2(ROOT / 'README.md', release / 'README.md')
    shutil.copytree(ROOT / 'docs', release / 'docs', dirs_exist_ok=True)
    (release / 'agent').mkdir(exist_ok=True)
    for name in AGENT_FILES:
        shutil.copy2(ROOT / 'agent' / name, release / 'agent' / name)
    (release / 'config.example.json').write_text(
        json.dumps({'groups': []}, ensure_ascii=False, indent=2) + '\n', encoding='utf-8')

    # 发布检查：只在这个包上跑，不碰源码目录里的真实配置
    env = dict(os.environ, WARNO_RELEASE_DIR=str(release), QT_QPA_PLATFORM='offscreen')
    print('running release checks on', release, flush=True)
    check = subprocess.run([sys.executable, '-m', 'unittest', 'tests.test_release_contents'],
                           cwd=str(ROOT), env=env)
    if check.returncode:
        print('FAIL: release checks failed - package must NOT be distributed')
        return 1

    count = write_checksums(release)
    size = sum(p.stat().st_size for p in release.rglob('*') if p.is_file())
    print('OK: %d files, %.1f MB -> %s' % (count + 1, size / 1048576.0, release / CHECK_NAME))
    return 0


if __name__ == '__main__':
    if len(sys.argv) != 2:
        print(__doc__)
        sys.exit(2)
    sys.exit(main(sys.argv[1]))
