import sys
from pathlib import Path

from PySide6.QtWidgets import QApplication

from PySide6.QtGui import QIcon

import backend
from .api import ApiClient
from .diagnostics import SlowLog, install_excepthook
from .main_window import MainWindow
from .state import History, UiState
from .workers import Runner


def app_paths(frozen=False, executable=None):
    if frozen:
        root = Path(executable).resolve().parent
        data_dir = root / 'data'
        return type('AppPaths', (), {'root': root, 'data_dir': data_dir,
                                    'config_file': root / 'config.json'})()
    root = Path(backend.BASE_DIR)
    return type('AppPaths', (), {'root': root, 'data_dir': root / 'data',
                                'config_file': root / 'config.json'})()


def main():
    paths = app_paths(frozen=bool(getattr(sys, 'frozen', False)),
                      executable=Path(sys.executable) if getattr(sys, 'frozen', False) else None)
    paths.data_dir.mkdir(parents=True, exist_ok=True)
    install_excepthook(paths.data_dir / '崩溃日志.txt')
    slow_log = SlowLog(paths.data_dir / '慢操作.log')
    app = QApplication(sys.argv)
    app.setApplicationName('WARNO 控制器 2.0')
    icon = Path(backend.RES_DIR) / 'assets' / 'icon.png'
    if icon.exists():
        app.setWindowIcon(QIcon(str(icon)))
    srv, ctl, port = backend.create_server()
    runner = Runner(max_workers=8)
    window = MainWindow(api=ApiClient('127.0.0.1', port, timeout=12),
                        runner=runner, state=UiState(paths.data_dir / 'ui_state.json'),
                        history=History(paths.data_dir / 'history.txt'))

    def cleanup():
        runner.shutdown()
        srv.shutdown()
        srv.server_close()
        ctl.stop()

    app.aboutToQuit.connect(cleanup)
    window.show()
    return app.exec()


if __name__ == '__main__':
    sys.exit(main())
