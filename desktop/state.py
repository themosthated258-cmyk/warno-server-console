import json
import os
import re
from pathlib import Path


DEFAULTS = {'geometry': None, 'maximized': False, 'theme': 'graphite',
            'site': None, 'room': None, 'tab': 'players', 'view': 'table'}


class UiState:
    def __init__(self, path):
        self.path = Path(path)

    def load(self):
        try:
            with self.path.open(encoding='utf-8') as f:
                data = json.load(f)
            if not isinstance(data, dict):
                raise ValueError('state is not an object')
        except (OSError, ValueError):
            data = {}
        state = dict(DEFAULTS)
        state.update({key: value for key, value in data.items() if key in DEFAULTS})
        if state['theme'] not in ('graphite', 'brass'):
            state['theme'] = 'graphite'
        if state['view'] not in ('table', 'teams'):
            state['view'] = 'table'
        return state

    def save(self, state):
        self.path.parent.mkdir(parents=True, exist_ok=True)
        tmp = Path(str(self.path) + '.tmp')
        with tmp.open('w', encoding='utf-8', newline='\n') as f:
            json.dump(dict(state), f, ensure_ascii=False, indent=2)
        os.replace(tmp, self.path)


class History:
    def __init__(self, path, enabled=None, max_items=None):
        self.path = Path(path)
        self.settings_path = self.path.with_name('history_settings.json')
        stored = {}
        if enabled is None or max_items is None:
            try:
                with self.settings_path.open(encoding='utf-8') as f:
                    stored = json.load(f)
            except (OSError, ValueError):
                stored = {}
        self.enabled = bool(stored.get('enabled', True) if enabled is None else enabled)
        maximum = stored.get('max_items', 200) if max_items is None else max_items
        self.max_items = max(1, min(10000, int(maximum)))
        self.items = []
        self.index = None
        self.load()

    def load(self):
        self.items = []
        if not self.enabled:
            return
        try:
            with self.path.open(encoding='utf-8') as f:
                self.items = [line.rstrip('\r\n') for line in f if line.strip()]
        except OSError:
            pass
        self.items = self.items[-self.max_items:]
        self.index = None

    def _save(self):
        if not self.enabled:
            return
        self.path.parent.mkdir(parents=True, exist_ok=True)
        tmp = Path(str(self.path) + '.tmp')
        with tmp.open('w', encoding='utf-8', newline='\n') as f:
            f.write('\n'.join(self.items[-self.max_items:]))
            if self.items:
                f.write('\n')
        os.replace(tmp, self.path)

    def remember(self, command):
        command = (command or '').strip()
        if not self.enabled or not command or '\n' in command or '\r' in command:
            return
        if re.search(r'(?i)\bsetsvar\s+Password\b', command):
            return
        if command in self.items:
            self.items.remove(command)
        self.items.append(command)
        self.items = self.items[-self.max_items:]
        self.index = None
        self._save()

    def previous(self):
        if not self.items:
            return None
        if self.index is None:
            self.index = len(self.items) - 1
        elif self.index > 0:
            self.index -= 1
        else:
            return None
        return self.items[self.index]

    def next(self):
        if self.index is None:
            return None
        if self.index < len(self.items) - 1:
            self.index += 1
            return self.items[self.index]
        self.index = None
        return ''

    def settings(self, enabled, max_items):
        self.enabled = bool(enabled)
        self.max_items = max(10, min(10000, int(max_items)))
        self.items = self.items[-self.max_items:]
        self.index = None
        self.path.parent.mkdir(parents=True, exist_ok=True)
        tmp = Path(str(self.settings_path) + '.tmp')
        with tmp.open('w', encoding='utf-8', newline='\n') as f:
            json.dump({'enabled': self.enabled, 'max_items': self.max_items}, f)
        os.replace(tmp, self.settings_path)
        if self.enabled:
            self._save()

    def clear(self):
        self.items = []
        self.index = None
        try:
            self.path.unlink()
        except FileNotFoundError:
            pass
