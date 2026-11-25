# -*- coding: utf-8 -*-
"""BUG-028 启动探针：以不同权限级别启动打包后的 EXE，逐个核对窗口属于哪个程序。

用法（在项目目录下，用项目的 Python）：
    python <本文件>            跑全部用例
结果只打印，不写别的文件；探针副本用完即删。
"""
import ctypes
import json
import os
import re
import shutil
import struct
import subprocess
import sys
import time
import pathlib
from ctypes import wintypes

u = ctypes.windll.user32
k = ctypes.windll.kernel32
CB = ctypes.WINFUNCTYPE(wintypes.BOOL, wintypes.HWND, wintypes.LPARAM)
k.OpenProcess.argtypes = [wintypes.DWORD, wintypes.BOOL, wintypes.DWORD]
k.OpenProcess.restype = wintypes.HANDLE
k.QueryFullProcessImageNameW.argtypes = [wintypes.HANDLE, wintypes.DWORD, wintypes.LPWSTR, ctypes.POINTER(wintypes.DWORD)]
k.TerminateProcess.argtypes = [wintypes.HANDLE, wintypes.UINT]
k.CloseHandle.argtypes = [wintypes.HANDLE]

BS = chr(92)
PROJECT = pathlib.Path(__file__).resolve().parent.parent
DIST = (PROJECT / '..' / '..' / '正式程序与分发').resolve()
SRC = DIST / 'WARNO控制器2.0'
# 11-22 的旧包 2026-11-26 已移进归档（整理「服务器」文件夹时）
OLD = (DIST.parent / '归档-2026-11-22' / '整理-2026-11-26' / '正式程序与分发'
       / 'WARNO控制器2.0-临时版-2026-11-22')
CONFIGURED = DIST / 'WARNO控制器2.5-测试版-已配置'
CFG = PROJECT / 'config.json'
EXE = 'WARNO控制器2.0.exe'
TITLE = 'WARNO 控制器 2.0'


def pid_of(h):
    p = wintypes.DWORD()
    u.GetWindowThreadProcessId(h, ctypes.byref(p))
    return p.value


def image(pid):
    h = k.OpenProcess(0x1000, False, pid)
    buf = ctypes.create_unicode_buffer(1024)
    n = wintypes.DWORD(1024)
    ok = k.QueryFullProcessImageNameW(h, 0, buf, ctypes.byref(n))
    k.CloseHandle(h)
    return buf.value if ok else ''


def child_texts(h):
    out = []

    def child(c, _l):
        t = ctypes.create_unicode_buffer(4096)
        u.GetWindowTextW(c, t, 4096)
        if t.value:
            out.append(t.value)
        return True
    u.EnumChildWindows(h, CB(child), 0)
    return out


def scan():
    hs = []

    def visit(h, _l):
        if u.IsWindowVisible(h):
            hs.append(h)
        return True
    u.EnumWindows(CB(visit), 0)
    mains, errs = [], []
    for h in hs:
        b = ctypes.create_unicode_buffer(512)
        u.GetWindowTextW(h, b, 512)
        if b.value == TITLE:
            p = pid_of(h)
            if p != os.getpid():
                mains.append((p, image(p)))
        if b.value == 'Error':
            txt = [x for x in child_texts(h) if x.strip()]
            if txt:
                p = pid_of(h)
                errs.append([p, image(p), txt[0].splitlines()[0][:70]])
                u.PostMessageW(h, 0x0010, 0, 0)
    return mains, errs


def kill(pid):
    h = k.OpenProcess(0x0001 | 0x1000, False, pid)
    if h:
        k.TerminateProcess(h, 0)
        k.CloseHandle(h)
        return True
    return False


def short(path):
    return path.replace(str(DIST) + BS, '')


def leftovers():
    return [(p, short(i)) for p, i in scan()[0]]


def clear_leftovers():
    for p, _i in scan()[0]:
        kill(p)


def my_integrity():
    """我自己的权限级别。"""
    out = subprocess.run(['whoami', '/groups'], capture_output=True).stdout
    try:
        text = out.decode('gbk', 'ignore')
    except Exception:
        text = out.decode('utf-8', 'ignore')
    for line in text.splitlines():
        if 'S-1-16-' in line:
            return line.strip()
    return 'unknown'


def launch_as_level(exe, cwd, level=8192):
    """用指定完整性级别的令牌启动（4096 Low = 从带低级别标记的 EXE 双击；8192 Medium = 普通用户）。

    runas /trustlevel 看着像降权，实际级别不变；这里把当前进程的令牌过滤成 LUA 令牌，
    再把完整性级别明确设成指定值，用它创建进程。返回 (是否创建成功, 说明)。"""
    adv = ctypes.windll.advapi32
    k.GetCurrentProcess.restype = wintypes.HANDLE
    adv.OpenProcessToken.argtypes = [wintypes.HANDLE, wintypes.DWORD, ctypes.POINTER(wintypes.HANDLE)]
    adv.CreateRestrictedToken.argtypes = [wintypes.HANDLE, wintypes.DWORD, wintypes.DWORD, ctypes.c_void_p,
                                          wintypes.DWORD, ctypes.c_void_p, wintypes.DWORD, ctypes.c_void_p,
                                          ctypes.POINTER(wintypes.HANDLE)]
    adv.DuplicateTokenEx.argtypes = [wintypes.HANDLE, wintypes.DWORD, ctypes.c_void_p, ctypes.c_int, wintypes.DWORD,
                                     ctypes.POINTER(wintypes.HANDLE)]
    k.CloseHandle.argtypes = [wintypes.HANDLE]

    class SID_AND_ATTRIBUTES(ctypes.Structure):
        _fields_ = [('Sid', ctypes.c_void_p), ('Attributes', wintypes.DWORD)]

    class TOKEN_MANDATORY_LABEL(ctypes.Structure):
        _fields_ = [('Label', SID_AND_ATTRIBUTES)]

    adv.AllocateAndInitializeSid.argtypes = [ctypes.POINTER(ctypes.c_ubyte), wintypes.BYTE] + [wintypes.DWORD] * 8 + [ctypes.POINTER(ctypes.c_void_p)]
    adv.SetTokenInformation.argtypes = [wintypes.HANDLE, ctypes.c_int, ctypes.c_void_p, wintypes.DWORD]
    cmd = ctypes.create_unicode_buffer('"%s"' % exe)
    k.CreateProcessAsUserW.argtypes = [wintypes.HANDLE, wintypes.LPCWSTR, wintypes.LPWSTR, ctypes.c_void_p,
                                       ctypes.c_void_p, wintypes.BOOL, wintypes.DWORD, ctypes.c_void_p,
                                       wintypes.LPCWSTR, ctypes.c_void_p, ctypes.c_void_p]

    tok = wintypes.HANDLE()
    if not adv.OpenProcessToken(k.GetCurrentProcess(), 0xF01FF, ctypes.byref(tok)):
        return False, 'OpenProcessToken failed %d' % k.GetLastError()
    prim = wintypes.HANDLE()
    adv.DuplicateTokenEx(tok, 0xF01FF, None, 1, 1, ctypes.byref(prim))
    new = wintypes.HANDLE()
    # LUA_TOKEN(0x4) | DISABLE_MAX_PRIVILEGE(0x1)
    if not adv.CreateRestrictedToken(prim, 0x5, 0, None, 0, None, 0, None, ctypes.byref(new)):
        return False, 'CreateRestrictedToken failed %d' % k.GetLastError()
    sid = ctypes.c_void_p()
    auth = (ctypes.c_ubyte * 6)(0, 0, 0, 0, 0, 16)
    adv.AllocateAndInitializeSid(auth, 1, level, 0, 0, 0, 0, 0, 0, 0, ctypes.byref(sid))
    label = TOKEN_MANDATORY_LABEL(SID_AND_ATTRIBUTES(sid, 0x20))   # SE_GROUP_INTEGRITY
    if not adv.SetTokenInformation(new, 25, ctypes.byref(label), ctypes.sizeof(label)):
        return False, 'SetTokenInformation failed %d' % k.GetLastError()

    class PROCESS_INFORMATION(ctypes.Structure):
        _fields_ = [('hProcess', wintypes.HANDLE), ('hThread', wintypes.HANDLE),
                    ('dwProcessId', wintypes.DWORD), ('dwThreadId', wintypes.DWORD)]

    class STARTUPINFO(ctypes.Structure):
        _fields_ = [('cb', wintypes.DWORD), ('lpReserved', wintypes.LPWSTR), ('lpDesktop', wintypes.LPWSTR),
                    ('lpTitle', wintypes.LPWSTR), ('dwX', wintypes.DWORD), ('dwY', wintypes.DWORD),
                    ('dwXSize', wintypes.DWORD), ('dwYSize', wintypes.DWORD), ('dwXCountChars', wintypes.DWORD),
                    ('dwYCountChars', wintypes.DWORD), ('dwFillAttribute', wintypes.DWORD),
                    ('dwFlags', wintypes.DWORD), ('wShowWindow', wintypes.WORD), ('cbReserved2', wintypes.WORD),
                    ('lpReserved2', ctypes.POINTER(ctypes.c_ubyte)), ('hStdInput', wintypes.HANDLE),
                    ('hStdOutput', wintypes.HANDLE), ('hStdError', wintypes.HANDLE)]
    si = STARTUPINFO(); si.cb = ctypes.sizeof(si)
    pi = PROCESS_INFORMATION()
    k.CreateProcessAsUserW.argtypes = [wintypes.HANDLE, wintypes.LPCWSTR, wintypes.LPWSTR, ctypes.c_void_p,
                                       ctypes.c_void_p, wintypes.BOOL, wintypes.DWORD, ctypes.c_void_p,
                                       wintypes.LPCWSTR, ctypes.c_void_p, ctypes.POINTER(PROCESS_INFORMATION)]
    ok = k.CreateProcessAsUserW(new, exe, cmd, None, None, False, 0x00000400, None, cwd, ctypes.byref(si), ctypes.byref(pi))
    if not ok:
        return False, 'CreateProcessAsUserW failed %d' % k.GetLastError()
    return True, 'pid %d' % pi.dwProcessId


def case(tag, folder, mode):
    clear_leftovers()
    time.sleep(1.5)
    before = leftovers()
    cwd = os.getcwd()
    os.chdir(str(folder))
    exe = folder / EXE
    launched = ''
    if mode == 'high':
        subprocess.Popen([str(exe)], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    else:
        launched_ok, launched = launch_as_level(str(exe), str(folder), 4096 if mode == 'low' else 8192)
        if not launched_ok:
            os.chdir(cwd)
            return {'case': tag, 'launch_failed': launched}
    os.chdir(cwd)
    time.sleep(10)
    m, e = scan()
    r = {'case': tag,
         'already_running_before': before,
         'launched': launched,
         'main_windows': [[short(i), integrity_of(p)] for p, i in m],
         'errors': [[short(i), integrity_of(p), t] for p, i, t in e]}
    for p, _i in m:
        kill(p)
    time.sleep(1.5)
    return r


def copy_release(target, source, with_config=True):
    if target.exists():
        shutil.rmtree(target)
    ignore = ('校验.txt', 'audit.jsonl', 'config.json', '运行日志.txt', 'history.txt', 'ui_state.json')
    shutil.copytree(source, target, ignore=shutil.ignore_patterns(*ignore))
    if with_config:
        shutil.copy2(CFG, target / 'config.json')
    return target


def integrity_of(pid):
    """这个进程实际的权限级别（Low 4096 / Medium 8192 / High 12288）。"""
    adv = ctypes.windll.advapi32
    adv.OpenProcessToken.argtypes = [wintypes.HANDLE, wintypes.DWORD, ctypes.POINTER(wintypes.HANDLE)]
    adv.GetTokenInformation.argtypes = [wintypes.HANDLE, ctypes.c_int, ctypes.c_void_p, wintypes.DWORD, ctypes.POINTER(wintypes.DWORD)]
    adv.GetSidSubAuthorityCount.argtypes = [ctypes.c_void_p]
    adv.GetSidSubAuthorityCount.restype = ctypes.POINTER(ctypes.c_ubyte)
    adv.GetSidSubAuthority.argtypes = [ctypes.c_void_p, wintypes.DWORD]
    adv.GetSidSubAuthority.restype = ctypes.POINTER(wintypes.DWORD)
    h = k.OpenProcess(0x1000, False, pid)
    if not h:
        return 'unknown (cannot open process)'
    tok = wintypes.HANDLE()
    if not adv.OpenProcessToken(h, 0x0008, ctypes.byref(tok)):
        k.CloseHandle(h)
        return 'unknown (cannot open token)'
    n = wintypes.DWORD()
    adv.GetTokenInformation(tok, 25, None, 0, ctypes.byref(n))
    buf = ctypes.create_string_buffer(n.value)
    if not adv.GetTokenInformation(tok, 25, buf, n, ctypes.byref(n)):
        k.CloseHandle(h)
        return 'unknown'
    k.CloseHandle(h)
    sid = ctypes.cast(buf, ctypes.POINTER(ctypes.c_void_p))[0]
    count = adv.GetSidSubAuthorityCount(sid)[0]
    rid = adv.GetSidSubAuthority(sid, count - 1)[0]
    return {4096: 'Low', 8192: 'Medium', 12288: 'High', 16384: 'System'}.get(rid, str(rid))


def observe():
    """只看不启动：报告现在有哪些主窗口 / Error 弹窗，各属于哪个程序、什么权限级别；然后关掉它们。"""
    m, e = scan()
    out = {'main_windows': [[short(i), integrity_of(p)] for p, i in m],
           'errors': [[short(i), integrity_of(p) if p else '?', t] for p, i, t in e]}
    for p, _i in m:
        kill(p)
    return out


class UNICODE_STRING(ctypes.Structure):
    _fields_ = [('Length', wintypes.USHORT), ('MaximumLength', wintypes.USHORT), ('Buffer', ctypes.c_void_p)]


def read_mem(h, addr, size):
    if not addr or addr < 0x10000:
        return None
    buf = ctypes.create_string_buffer(size); got = ctypes.c_size_t()
    k.ReadProcessMemory.argtypes = [wintypes.HANDLE, ctypes.c_void_p, ctypes.c_void_p, ctypes.c_size_t, ctypes.POINTER(ctypes.c_size_t)]
    if not k.ReadProcessMemory(h, addr, buf, size, ctypes.byref(got)) or not got.value:
        return None
    return buf.raw[:got.value]


def process_details(pid):
    """读一个进程的命令行、工作目录、环境变量、加载的模块（只读）。"""
    k.OpenProcess.restype = wintypes.HANDLE
    h = k.OpenProcess(0x0410, False, pid)          # QUERY_INFORMATION | VM_READ
    if not h:
        return {'error': 'cannot open process (%d)' % k.GetLastError()}
    try:
        ntdll = ctypes.windll.ntdll
        class PBI(ctypes.Structure):
            _fields_ = [('Reserved1', ctypes.c_void_p), ('PebBaseAddress', ctypes.c_void_p),
                        ('Reserved2', ctypes.c_void_p * 2), ('UniqueProcessId', ctypes.c_void_p), ('Reserved3', ctypes.c_void_p)]
        pbi = PBI()
        ntdll.NtQueryInformationProcess.argtypes = [wintypes.HANDLE, wintypes.ULONG, ctypes.c_void_p, wintypes.ULONG, ctypes.POINTER(wintypes.ULONG)]
        ntdll.NtQueryInformationProcess(h, 0, ctypes.byref(pbi), ctypes.sizeof(pbi), None)
        d = {'pid': pid, 'integrity': integrity_of(pid), 'image': image(pid)}
        try:
            peb = read_mem(h, pbi.PebBaseAddress + 0x20, 8) if pbi.PebBaseAddress else None
            params = int.from_bytes(peb, 'little') if peb else 0
            d['process_parameters_read'] = bool(params)
            if params:
                def us(off):
                    raw = read_mem(h, params + off, 16)
                    if not raw or len(raw) < 16:
                        return None
                    length, _mx, ptr = struct.unpack_from('<HHQ', raw, 0)
                    data = read_mem(h, ptr, length) if length else b''
                    return data.decode('utf-16-le', 'ignore') if data is not None else None
                d['command_line'] = us(0x68)
                d['cwd'] = us(0x38)
                envp_raw = read_mem(h, params + 0x80, 8)
                envp = int.from_bytes(envp_raw, 'little') if envp_raw else 0
                items = []
                if envp:
                    raw = b''
                    for off in range(0, 64 * 1024, 4096):
                        chunk = read_mem(h, envp + off, 4096)
                        if not chunk:
                            break
                        raw += chunk
                        if b'\x00\x00\x00\x00' in chunk:
                            break
                    items = [e for e in raw.decode('utf-16-le', 'ignore').split('\x00') if e]
                secret = re.compile(r'TOKEN|PASSW|SECRET|KEY', re.I)
                d['env_count'] = len(items)
                d['env_names'] = sorted(e.split('=', 1)[0] for e in items)
                d['env_interesting'] = [e if not secret.search(e) else e.split('=', 1)[0] + '=<redacted>'
                                        for e in items if re.match(r'(__COMPAT|_PYI|PYI|PYTHON|SANDBOX|CODEBUDDY|TEMP=|TMP=|USERPROFILE|LOCALAPPDATA|APPDATA|HOMEDRIVE|SystemRoot|PATH=)', e, re.I)][-40:]
        except Exception as exc:                      # 读不到就记下来，别中断
            d['peb_read_error'] = '%s: %s' % (type(exc).__name__, exc)
        psapi = ctypes.windll.psapi
        psapi.EnumProcessModulesEx.argtypes = [wintypes.HANDLE, ctypes.c_void_p, wintypes.DWORD, ctypes.POINTER(wintypes.DWORD), wintypes.DWORD]
        psapi.GetModuleFileNameExW.argtypes = [wintypes.HANDLE, wintypes.HANDLE, wintypes.LPWSTR, wintypes.DWORD]
        arr = (wintypes.HMODULE * 1024)(); needed = wintypes.DWORD()
        mods = []
        if psapi.EnumProcessModulesEx(h, arr, ctypes.sizeof(arr), ctypes.byref(needed), 0x03):
            buf = ctypes.create_unicode_buffer(1024)
            for i in range(needed.value // ctypes.sizeof(wintypes.HMODULE)):
                if psapi.GetModuleFileNameExW(h, arr[i], buf, 1024):
                    mods.append(buf.value)
        d['modules'] = [m for m in mods if not re.search(r'\\Windows\\(System32|SysWOW64)\\(ntdll|kernel32|kernelbase|user32|gdi32|win32u|advapi32|msvcrt|sechost|rpcrt4|shell32|combase|ucrtbase|bcrypt|bcryptprimitives|imm32|msvcp_win|ole32|shcore|msvcrt|kernel\.dll)', m, re.I)]
        return d
    finally:
        k.CloseHandle(h)


def inspect_error_process():
    """找出停在 Error 弹窗上的 WARNO 进程（主人双击出来的那个），读它的信息，不关它。"""
    hs = []
    def visit(h, _l):
        b = ctypes.create_unicode_buffer(512); u.GetWindowTextW(h, b, 512)
        if b.value == 'Error' and u.IsWindowVisible(h):
            hs.append(h)
        return True
    u.EnumWindows(CB(visit), 0)
    out = []
    for h in hs:
        txt = [x for x in child_texts(h) if x.strip()]
        if not any('PyInstaller' in x for x in txt):
            continue
        pid = pid_of(h)
        out.append({'dialog': [x.splitlines()[0][:80] for x in txt], **process_details(pid)})
    return out


def set_label(path, level_letter):
    """改一个文件的完整性标记：L / M / H。只对探针副本用。"""
    r = subprocess.run(['icacls.exe', str(path), '/setintegritylevel', level_letter], capture_output=True)
    return r.returncode == 0


def scenario_label(res):
    """BUG-028：验证「低完整性级别的进程 + EXE 文件带低级别标记」是不是原因。"""
    import tempfile
    tmp = pathlib.Path(tempfile.mkdtemp(prefix='warno-low-'))
    p_ws = DIST / '_probe_low_ws' / 'app'      # 工作区里的副本：文件继承低级别标记
    p_old = DIST / '_probe_low_old' / 'app'
    try:
        copy_release(p_ws, SRC)
        copy_release(p_old, OLD)
        p_tmp = tmp / 'app'
        copy_release(p_tmp, SRC)
        res.append(case('LOW 1) configured folder (reproduce the double-click)', CONFIGURED, 'low'))
        res.append(case('LOW 2) copy in %TEMP%, files carry no low label', p_tmp, 'low'))
        res.append({'set low label on the %TEMP% copy exe': set_label(p_tmp / EXE, 'L')})
        res.append(case('LOW 3) same %TEMP% copy after putting a LOW label on its exe', p_tmp, 'low'))
        res.append({'set medium label on the workspace copy exe': set_label(p_ws / EXE, 'M')})
        res.append(case('LOW 4) copy inside the workspace after changing its exe label to MEDIUM', p_ws, 'low'))
        res.append(case('LOW 5) copy of the OLD 11-22 package inside the workspace', p_old, 'low'))
    finally:
        for p in (p_ws.parent, p_old.parent, tmp):
            if p.exists():
                shutil.rmtree(p, ignore_errors=True)


def main():
    if len(sys.argv) > 1 and sys.argv[1] == '--observe':
        print(json.dumps(observe(), ensure_ascii=False))
        return 0
    if len(sys.argv) > 1 and sys.argv[1] == '--inspect':
        print(json.dumps(inspect_error_process(), ensure_ascii=False, indent=1))
        return 0
    if len(sys.argv) > 1 and sys.argv[1] == '--label':
        res = [{'my_integrity': my_integrity()}]
        clear_leftovers()
        scenario_label(res)
        for r in res:
            print(json.dumps(r, ensure_ascii=False))
        return 0
    res = [{'my_integrity': my_integrity()}]
    res.append({'leftover_main_window_processes_at_start': leftovers()})
    res.append(case('HIGH   current configured folder (what I ran before)', CONFIGURED, 'high'))
    res.append(case('MEDIUM current configured folder (what the user double-clicks)', CONFIGURED, 'medium'))
    p_new = DIST / '_probe_m_new' / 'app'
    p_old = DIST / '_probe_m_old' / 'app'
    copy_release(p_new, SRC)
    copy_release(p_old, OLD)
    res.append(case('MEDIUM fresh copy of the NEW 2.5 package + config', p_new, 'medium'))
    res.append(case('MEDIUM fresh copy of the OLD 11-22 package + config', p_old, 'medium'))
    for p in (p_new.parent, p_old.parent):
        if p.exists():
            shutil.rmtree(p)
    for r in res:
        print(json.dumps(r, ensure_ascii=False))
    print(json.dumps({'probes_left': [p.name for p in (p_new.parent, p_old.parent) if p.exists()],
                      'leftover_processes': leftovers()}, ensure_ascii=False))
    return 0


if __name__ == '__main__':
    sys.exit(main())
