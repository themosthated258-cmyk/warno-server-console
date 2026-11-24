from string import Template

from PySide6.QtCore import Qt


THEMES = {
    'graphite': dict(
        BG='#101012', PANEL='#161618', CARD='#1a1a1d', LINE='#27272b',
        FG='#ececf0', DIM='#8e8e96', ACCENT='#9aa4c0', GREEN='#7fb894',
        RED='#d4847f', AMBER='#c9a86a', PRIMARY='#ececf0', PRIMARY_FG='#161618',
        NAV_ON='#222227', HOVER='#202024', INPUT='#131315', HEADER='#141416',
        SELECT='#2e2e38'),
    'brass': dict(
        BG='#131211', PANEL='#191816', CARD='#1e1c19', LINE='#2c2925',
        FG='#ede9e2', DIM='#989083', ACCENT='#c9a86a', GREEN='#8fae8b',
        RED='#cf8078', AMBER='#c9a86a', PRIMARY='#c9a86a', PRIMARY_FG='#211a10',
        NAV_ON='#26231e', HOVER='#242119', INPUT='#161412', HEADER='#171512',
        SELECT='#33302a'),
}


_QSS = Template("""
* { font-family: 'Microsoft YaHei UI'; font-size: 13px; color: $FG; }
QMainWindow, QWidget#root { background: $BG; }
QDialog { background: $BG; }
QFrame#titlebar { background: $BG; border-bottom: 1px solid $LINE; }
QFrame#sidebar { background: $PANEL; border-right: 1px solid $LINE; }
QLabel.dim { color: $DIM; }
QLabel.h1 { font-size: 24px; font-weight: 800; }
QLabel.brand { font-size: 15px; font-weight: 800; }
QLabel.section { color: $DIM; font-size: 11px; font-weight: 700; }
QPushButton { background: transparent; border: 1px solid $LINE; border-radius: 7px; padding: 7px 14px; }
QPushButton:hover { background: $HOVER; border-color: #3a3a40; }
QPushButton:disabled { color: $DIM; background: $INPUT; }
QPushButton.primary { background: $PRIMARY; border: none; color: $PRIMARY_FG; font-weight: 700; }
QPushButton.primary:hover { background: $PRIMARY; }
QPushButton.danger { color: $RED; }
QPushButton.ghost { background: transparent; border: none; color: $DIM; }
QPushButton.ghost:hover { color: $FG; background: $HOVER; }
QPushButton.nav { text-align: left; border: none; background: transparent; padding: 10px 16px; border-radius: 7px; color: $DIM; font-weight: 600; }
QPushButton.nav:hover { background: $HOVER; color: $FG; }
QPushButton.nav:on { background: $NAV_ON; color: $FG; border-left: 2px solid $ACCENT; }
QLineEdit, QComboBox, QPlainTextEdit, QTextEdit, QSpinBox { background: $INPUT; border: 1px solid $LINE; border-radius: 7px; padding: 8px 12px; selection-background-color: $SELECT; }
QLineEdit:focus, QSpinBox:focus { border-color: $ACCENT; }
QComboBox::drop-down { border: none; width: 26px; }
QComboBox QAbstractItemView { background: $PANEL; border: 1px solid $LINE; selection-background-color: $SELECT; }
QFrame.card, QFrame#Card { background: $CARD; border: 1px solid $LINE; border-radius: 10px; }
QFrame.card:hover { border: 1px solid #3a3a40; }
QListWidget { background: $PANEL; border: 1px solid $LINE; border-radius: 10px; }
QListWidget::item { padding: 8px; border-bottom: 1px solid $LINE; }
QListWidget::item:selected { background: $SELECT; }
QTableWidget, QTableView { background: $PANEL; border: 1px solid $LINE; border-radius: 10px; gridline-color: transparent; }
QHeaderView { background: $PANEL; }
QHeaderView::section { background: $HEADER; border: none; border-bottom: 1px solid $LINE; padding: 10px 8px; color: $DIM; font-size: 11px; font-weight: 700; }
QHeaderView::section:vertical { background: $HEADER; border: none; border-right: 1px solid $LINE; border-bottom: 1px solid $LINE; padding: 6px; }
QTableCornerButton::section { background: $HEADER; border: none; border-right: 1px solid $LINE; border-bottom: 1px solid $LINE; }
QTableWidget::item, QTableView::item { padding: 8px; border-bottom: 1px solid $LINE; }
QTableWidget::item:selected, QTableView::item:selected { background: $SELECT; }
QTabWidget::pane { border: none; }
QTabBar::tab { color: $DIM; padding: 12px 20px; font-weight: 600; background: transparent; border: none; }
QTabBar::tab:selected { color: $FG; border-bottom: 2px solid $ACCENT; }
QTabBar::tab:hover { color: $FG; }
QScrollBar:vertical { background: transparent; width: 10px; }
QScrollBar::handle:vertical { background: $LINE; border-radius: 5px; min-height: 30px; }
QScrollBar:horizontal { background: transparent; height: 10px; }
QScrollBar::handle:horizontal { background: $LINE; border-radius: 5px; min-width: 30px; }
QScrollBar::add-line, QScrollBar::sub-line { height: 0; width: 0; }
QScrollBar::add-page, QScrollBar::sub-page { background: transparent; }
QMenu { background: $PANEL; border: 1px solid $LINE; padding: 6px; border-radius: 8px; }
QMenu::item { padding: 8px 30px; border-radius: 5px; }
QMenu::item:selected { background: $SELECT; }
QCheckBox { spacing: 6px; }
QCheckBox::indicator { width: 15px; height: 15px; border: 1px solid $LINE; border-radius: 4px; background: $INPUT; }
QCheckBox::indicator:checked { background: $ACCENT; border-color: $ACCENT; }
QProgressBar { background: $INPUT; border: none; border-radius: 3px; height: 5px; text-align: center; color: transparent; }
QProgressBar::chunk { background: $GREEN; border-radius: 3px; }
QScrollArea { background: transparent; border: none; }
QScrollArea > QWidget > QWidget { background: transparent; }
QLabel#Caption, QLabel#Hint { color: $DIM; }
QLabel#RowTitle { font-size: 14px; font-weight: 700; }
QLabel#PageTitle { font-size: 24px; font-weight: 800; }
QLabel#RoomSummary { font-size: 16px; font-weight: 700; }
QLabel#PhaseBadge { background: $INPUT; border: 1px solid $LINE; border-radius: 6px; padding: 6px 12px; font-size: 14px; font-weight: 700; color: $DIM; }
QLabel#PhaseBadge[phase="playing"] { color: $GREEN; border-color: $GREEN; }
QLabel#PhaseBadge[phase="busy"] { color: $AMBER; border-color: $AMBER; }
QLabel#PhaseBadge[phase="done"] { color: $ACCENT; border-color: $ACCENT; }
QLabel#PhaseBadge[phase="down"] { color: $RED; border-color: $RED; }
QLabel#Mono { font-family: Consolas; color: $DIM; }
QLabel#WarnText { color: $AMBER; }
""")


def qss(name='graphite'):
    return _QSS.substitute(THEMES.get(name, THEMES['graphite']))


def apply_theme(app, name):
    if name not in THEMES:
        name = 'graphite'
    app.setStyleSheet(qss(name))
    return THEMES[name]


def tone(widget, kind):
    widget.setProperty('class', kind)
    widget.setCursor(Qt.PointingHandCursor)
    widget.style().unpolish(widget)
    widget.style().polish(widget)
