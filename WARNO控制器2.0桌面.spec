# -*- mode: python ; coding: utf-8 -*-
import os
from PyInstaller.config import CONF


project_dir = os.path.abspath(os.getcwd())
data_source = os.environ.get(
    'WARNO_DESKTOP_DATA',
    os.path.join(project_dir, '..', '..', 'WARNO卡组解析器', 'WARNO本地卡组解析器', 'img'))
release_parent = os.environ.get(
    'WARNO_RELEASE_PARENT',
    os.path.join(project_dir, '..', '..', '正式程序与分发'))
CONF['distpath'] = os.path.abspath(release_parent)

a = Analysis(
    ['desktop_launcher.py'],
    pathex=[project_dir],
    binaries=[],
    datas=[('meta', 'meta'), ('assets', 'assets'), (data_source, 'data')],
    hiddenimports=[],
    hookspath=[],
    hooksconfig={},
    runtime_hooks=[],
    excludes=['PyQt5', 'PyQt6', 'qtpy', 'webview', 'pythonnet', 'clr_loader'],
    noarchive=False,
    optimize=0,
)
pyz = PYZ(a.pure)

exe = EXE(
    pyz,
    a.scripts,
    [],
    exclude_binaries=True,
    name='WARNO控制器2.0',
    icon=os.path.join(project_dir, 'assets', 'icon.ico'),
    version=os.path.join(project_dir, 'packaging', 'version_info.txt'),
    debug=False,
    bootloader_ignore_signals=False,
    strip=False,
    upx=False,
    console=False,
    disable_windowed_traceback=False,
    argv_emulation=False,
    target_arch=None,
    codesign_identity=None,
    entitlements_file=None,
)
coll = COLLECT(
    exe,
    a.binaries,
    a.datas,
    strip=False,
    upx=False,
    upx_exclude=[],
    name='WARNO控制器2.0',
)
