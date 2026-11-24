# -*- coding: utf-8 -*-
import argparse
import ctypes
import json
import shutil
import subprocess
import tempfile
import time
from ctypes import wintypes
from pathlib import Path

from PIL import Image


class BITMAPINFOHEADER(ctypes.Structure):
    _fields_ = [('biSize', wintypes.DWORD), ('biWidth', wintypes.LONG),
                ('biHeight', wintypes.LONG), ('biPlanes', wintypes.WORD),
                ('biBitCount', wintypes.WORD), ('biCompression', wintypes.DWORD),
                ('biSizeImage', wintypes.DWORD), ('biXPelsPerMeter', wintypes.LONG),
                ('biYPelsPerMeter', wintypes.LONG), ('biClrUsed', wintypes.DWORD),
                ('biClrImportant', wintypes.DWORD)]


class BITMAPINFO(ctypes.Structure):
    _fields_ = [('bmiHeader', BITMAPINFOHEADER), ('bmiColors', wintypes.DWORD * 3)]


def capture_window(hwnd):
    user32 = ctypes.windll.user32
    gdi32 = ctypes.windll.gdi32
    user32.GetWindowDC.restype = wintypes.HDC
    user32.GetWindowDC.argtypes = [wintypes.HWND]
    user32.PrintWindow.argtypes = [wintypes.HWND, wintypes.HDC, wintypes.UINT]
    user32.ReleaseDC.argtypes = [wintypes.HWND, wintypes.HDC]
    user32.SetThreadDpiAwarenessContext.restype = wintypes.HANDLE
    user32.SetThreadDpiAwarenessContext.argtypes = [wintypes.HANDLE]
    previous_context = user32.SetThreadDpiAwarenessContext(wintypes.HANDLE(-4))
    gdi32.CreateCompatibleDC.restype = wintypes.HDC
    gdi32.CreateCompatibleDC.argtypes = [wintypes.HDC]
    gdi32.CreateCompatibleBitmap.restype = wintypes.HBITMAP
    gdi32.CreateCompatibleBitmap.argtypes = [wintypes.HDC, ctypes.c_int, ctypes.c_int]
    gdi32.SelectObject.restype = wintypes.HGDIOBJ
    gdi32.SelectObject.argtypes = [wintypes.HDC, wintypes.HGDIOBJ]
    gdi32.DeleteObject.argtypes = [wintypes.HGDIOBJ]
    gdi32.DeleteDC.argtypes = [wintypes.HDC]
    gdi32.GetDIBits.argtypes = [wintypes.HDC, wintypes.HBITMAP, wintypes.UINT,
                                wintypes.UINT, ctypes.c_void_p, ctypes.c_void_p,
                                wintypes.UINT]
    rect = wintypes.RECT()
    user32.GetWindowRect(hwnd, ctypes.byref(rect))
    width, height = rect.right - rect.left, rect.bottom - rect.top
    window_dc = user32.GetWindowDC(hwnd)
    memory_dc = gdi32.CreateCompatibleDC(window_dc)
    bitmap = gdi32.CreateCompatibleBitmap(window_dc, width, height)
    previous = gdi32.SelectObject(memory_dc, bitmap)
    try:
        if not user32.PrintWindow(hwnd, memory_dc, 2):
            raise RuntimeError('PrintWindow 无法读取窗口')
        info = BITMAPINFO()
        info.bmiHeader.biSize = ctypes.sizeof(BITMAPINFOHEADER)
        info.bmiHeader.biWidth = width
        info.bmiHeader.biHeight = -height
        info.bmiHeader.biPlanes = 1
        info.bmiHeader.biBitCount = 32
        buffer = ctypes.create_string_buffer(width * height * 4)
        rows = gdi32.GetDIBits(memory_dc, bitmap, 0, height, buffer,
                               ctypes.byref(info), 0)
        if rows != height:
            raise RuntimeError('GetDIBits 未读取完整窗口')
        image = Image.frombuffer('RGB', (width, height), buffer, 'raw', 'BGRX', 0, 1)
        return image.copy(), rect
    finally:
        gdi32.SelectObject(memory_dc, previous)
        gdi32.DeleteObject(bitmap)
        gdi32.DeleteDC(memory_dc)
        user32.ReleaseDC(hwnd, window_dc)
        user32.SetThreadDpiAwarenessContext(previous_context)


def process_windows(pid):
    user32 = ctypes.windll.user32
    titles = []
    callback_type = ctypes.WINFUNCTYPE(wintypes.BOOL, wintypes.HWND, wintypes.LPARAM)

    def visit(hwnd, _lparam):
        owner = wintypes.DWORD()
        user32.GetWindowThreadProcessId(hwnd, ctypes.byref(owner))
        if owner.value != pid or not user32.IsWindowVisible(hwnd):
            return True
        size = user32.GetWindowTextLengthW(hwnd)
        buffer = ctypes.create_unicode_buffer(size + 1)
        user32.GetWindowTextW(hwnd, buffer, size + 1)
        if buffer.value:
            titles.append((hwnd, buffer.value))
        return True

    user32.EnumWindows(callback_type(visit), 0)
    return titles


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument('--release', required=True)
    parser.add_argument('--report', required=True)
    parser.add_argument('--screenshot', required=True)
    parser.add_argument('--seconds', type=int, default=30)
    args = parser.parse_args()
    release = Path(args.release).resolve()
    report_path = Path(args.report)
    screenshot_path = Path(args.screenshot)
    report_path.parent.mkdir(parents=True, exist_ok=True)
    screenshot_path.parent.mkdir(parents=True, exist_ok=True)
    failures = []
    result = {'duration_s': args.seconds, 'auto_add_server': False,
              'clean_config': False, 'process_closed': False,
              'screenshot_captured': False,
              'screenshots': [str(screenshot_path)], 'failures': failures}
    started = time.monotonic()
    with tempfile.TemporaryDirectory(prefix='warno-clean-release-') as tmp:
        clean = Path(tmp) / release.name
        shutil.copytree(release, clean)
        exe = clean / 'WARNO控制器2.0.exe'
        proc = subprocess.Popen([str(exe)], cwd=str(clean))
        try:
            deadline = time.monotonic() + 20
            windows = []
            while time.monotonic() < deadline:
                if proc.poll() is not None:
                    failures.append('程序在启动阶段退出，代码 %s' % proc.returncode)
                    break
                windows = process_windows(proc.pid)
                titles = [title for _hwnd, title in windows]
                if 'WARNO 控制器 2.0' in titles and '添加服务器' in titles:
                    result['auto_add_server'] = True
                    break
                time.sleep(0.2)
            if not result['auto_add_server'] and proc.poll() is None:
                failures.append('未同时发现主窗口和添加服务器窗口：%r' % windows)
            if result['auto_add_server']:
                time.sleep(2)
                main_hwnd = next(hwnd for hwnd, title in windows
                                 if title == 'WARNO 控制器 2.0')
                dialog_hwnd = next(hwnd for hwnd, title in windows
                                   if title == '添加服务器')
                try:
                    main_image, main_rect = capture_window(main_hwnd)
                    dialog_image, dialog_rect = capture_window(dialog_hwnd)
                    result['dialog_rect'] = [dialog_rect.left, dialog_rect.top,
                                             dialog_rect.right, dialog_rect.bottom]
                    left = min(main_rect.left, dialog_rect.left)
                    top = min(main_rect.top, dialog_rect.top)
                    right = max(main_rect.right, dialog_rect.right)
                    bottom = max(main_rect.bottom, dialog_rect.bottom)
                    combined = Image.new('RGB', (right - left, bottom - top), '#101012')
                    combined.paste(main_image, (main_rect.left - left, main_rect.top - top))
                    combined.paste(dialog_image, (dialog_rect.left - left,
                                                  dialog_rect.top - top))
                    combined.save(screenshot_path)
                    result['screenshot_captured'] = True
                except (OSError, RuntimeError) as exc:
                    failures.append('原生窗口截图失败：%s' % exc)
            remaining = args.seconds - (time.monotonic() - started)
            if remaining > 0:
                time.sleep(remaining)
            if proc.poll() is not None and not failures:
                failures.append('程序未持续运行 %d 秒' % args.seconds)
            config_path = clean / 'config.json'
            try:
                config = json.loads(config_path.read_text(encoding='utf-8'))
                result['groups_empty'] = config.get('groups') == []
                result['config_data_dir'] = config.get('data_dir')
                result['expected_data_dir'] = str(clean / 'data')
                result['data_dir_matches'] = (Path(config['data_dir']).resolve() ==
                                               (clean / 'data').resolve())
                result['clean_config'] = result['groups_empty'] and result['data_dir_matches']
            except (OSError, ValueError, KeyError) as exc:
                failures.append('干净配置检查失败：%s' % exc)
            if not result['clean_config'] and not any('干净配置' in f for f in failures):
                failures.append('生成的配置不是空 groups 或数据目录不在 exe 旁')
        finally:
            if proc.poll() is None:
                proc.terminate()
                try:
                    proc.wait(timeout=10)
                except subprocess.TimeoutExpired:
                    proc.kill()
                    proc.wait(timeout=10)
            result['process_closed'] = proc.poll() is not None
    result['elapsed_s'] = round(time.monotonic() - started, 1)
    if not result['process_closed']:
        failures.append('测试进程未关闭')
    report_path.write_text(json.dumps(result, ensure_ascii=False, indent=2),
                           encoding='utf-8')
    print(json.dumps(result, ensure_ascii=False, indent=2))
    return 1 if failures else 0


if __name__ == '__main__':
    raise SystemExit(main())
