from PySide6.QtCore import Qt, QTimer
from PySide6.QtGui import QFontMetrics, QPainter, QWheelEvent
from PySide6.QtWidgets import (
    QAbstractScrollArea, QApplication, QComboBox, QLabel, QMessageBox,
    QSizePolicy, QSpinBox)


def later(parent, ms, fn):
    """ms 毫秒后在界面线程执行 fn。定时器挂在 parent 名下：parent 销毁时它一起销毁，
    绝不会在页面关掉以后回来碰已经销毁的控件。

    不要用 QTimer.singleShot(ms, lambda: self.xxx())：lambda 没有接收者，页面关了它照样触发
    （2026-11-25 04:17 崩溃日志就是这个）。"""
    timer = QTimer(parent)
    timer.setSingleShot(True)

    def _run():
        timer.deleteLater()
        fn()
    timer.timeout.connect(_run)
    timer.start(ms)
    return timer


# 注意：不要用应用级事件过滤器实现滚轮守卫。
# 实测 PySide6 6.11.1 + Python 3.14 下，任何应用级 Python 事件过滤器
# 都会在原生右键菜单事件循环里概率性 native 崩溃（空过滤器也崩）。
# 子类重写 wheelEvent 不走过滤器分发路径，安全。
class _WheelSafe:
    """滚轮永远只滚页面；调值用小箭头或键盘，杜绝悬停/焦点残留误改。"""

    def wheelEvent(self, event):
        area = self.parentWidget()
        while area is not None and not isinstance(area, QAbstractScrollArea):
            area = area.parentWidget()
        if area is not None:
            copy = QWheelEvent(event.position(), event.globalPosition(),
                               event.pixelDelta(), event.angleDelta(),
                               event.buttons(), event.modifiers(),
                               event.phase(), event.isInverted())
            QApplication.sendEvent(area.viewport(), copy)
        event.ignore()


class WheelSafeSpinBox(_WheelSafe, QSpinBox):
    pass


class WheelSafeComboBox(_WheelSafe, QComboBox):
    pass


class ElidedLabel(QLabel):
    """空间不够时自动省略号，绝不把旁边的内容挤出去。"""

    def __init__(self, text='', parent=None):
        super().__init__(text, parent)
        self.setSizePolicy(QSizePolicy.Ignored, QSizePolicy.Preferred)

    def paintEvent(self, event):
        painter = QPainter(self)
        metrics = QFontMetrics(self.font())
        text = metrics.elidedText(self.text(), Qt.ElideRight, self.width())
        painter.drawText(self.rect(), int(self.alignment()), text)


def confirm_box(parent, title, text):
    box = QMessageBox(parent)
    box.setWindowTitle(title)
    box.setText(text)
    box.setIcon(QMessageBox.Question)
    box.setStandardButtons(QMessageBox.Yes | QMessageBox.Cancel)
    box.button(QMessageBox.Yes).setText('确定')
    box.button(QMessageBox.Cancel).setText('取消')
    box.setDefaultButton(QMessageBox.Cancel)
    return box


def confirm(parent, title, text):
    return confirm_box(parent, title, text).exec() == QMessageBox.Yes