import re
import sys
import time
import traceback
from pathlib import Path


_SECRET = re.compile(
    r'(?i)([\"\']?(?:agent_token|token|rcon_password|password)[\"\']?'
    r'\s*[:=]\s*)([\"\'][^\"\']*[\"\']|[^\s,;}&]+)')


def redact(text):
    safe = _SECRET.sub(lambda match: match.group(1) + '<redacted>', str(text))
    return re.sub(r'(?i)(\bsetsvar\s+Password\b\s+)[^\r\n]+',
                  r'\1<redacted>', safe)


def _append(path, text):
    path = Path(path)
    path.parent.mkdir(parents=True, exist_ok=True)
    with path.open('a', encoding='utf-8', newline='\n') as f:
        f.write(text)


def install_excepthook(path):
    def hook(exc_type, exc, tb):
        detail = ''.join(traceback.format_exception(exc_type, exc, tb))
        stamp = time.strftime('%Y-%m-%d %H:%M:%S')
        try:
            _append(path, '[%s]\n%s\n' % (stamp, redact(detail)))
        except OSError:
            pass
    sys.excepthook = hook
    return hook


class SlowLog:
    def __init__(self, path):
        self.path = Path(path)

    def record(self, name, elapsed_ms):
        if elapsed_ms <= 500:
            return
        stamp = time.strftime('%Y-%m-%d %H:%M:%S')
        try:
            _append(self.path, '[%s] %.0f ms %s\n'
                    % (stamp, elapsed_ms, redact(name)))
        except OSError:
            pass
