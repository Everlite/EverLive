#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-2.0-only
"""Reusable Console Hub controls for the mockup shell.

These are deliberately small and framework-native: they expose the same
``isChecked`` / ``setChecked`` / ``toggled`` surface as ``QCheckBox`` so the
viewer can adopt them incrementally without rewriting its signal wiring.
"""

from __future__ import annotations

try:
    import fa_icons
    import ui_theme
    from PySide6.QtCore import (
        Property,
        QEasingCurve,
        QEvent,
        QPropertyAnimation,
        QRectF,
        QSize,
        Qt,
        Signal,
    )
    from PySide6.QtGui import QColor, QIcon, QPainter, QPen
    from PySide6.QtWidgets import (
        QAbstractButton,
        QButtonGroup,
        QGraphicsOpacityEffect,
        QHBoxLayout,
        QLabel,
        QPushButton,
        QSizePolicy,
        QVBoxLayout,
        QWidget,
    )

    HAS_QT = True
except ImportError:  # allows --cli and CI runs without PySide6 installed
    HAS_QT = False


if HAS_QT:

    class ToggleSwitch(QAbstractButton):
        """Animated pill switch used in place of a checkbox indicator."""

        TRACK_OFF = QColor("#383B4F")
        TRACK_ON = QColor("#3B5B8C")
        TRACK_DISABLED = QColor("#2A2C38")
        KNOB = QColor("#F8FAFC")
        KNOB_DISABLED = QColor("#7A7E8C")
        _global_reduced_motion = False

        @classmethod
        def set_global_reduced_motion(cls, enabled: bool) -> None:
            cls._global_reduced_motion = bool(enabled)

        def __init__(self, parent=None, *, width: int = 40, height: int = 22):
            super().__init__(parent)
            self._w = int(width)
            self._h = int(height)
            self._position = 0.0
            self.setCheckable(True)
            self.setCursor(Qt.PointingHandCursor)
            self.setFocusPolicy(Qt.StrongFocus)
            self.setSizePolicy(QSizePolicy.Fixed, QSizePolicy.Fixed)
            self._anim = QPropertyAnimation(self, b"knobPosition", self)
            self._anim.setDuration(130)
            self._anim.setEasingCurve(QEasingCurve.OutCubic)
            self.toggled.connect(self._animate)

        # -- animation --------------------------------------------------
        def _animate(self, checked: bool):
            self._anim.stop()
            if self._global_reduced_motion or not self.isVisible():
                self.set_knob_position(1.0 if checked else 0.0)
                return
            self._anim.setStartValue(self._position)
            self._anim.setEndValue(1.0 if checked else 0.0)
            self._anim.start()

        def get_knob_position(self) -> float:
            return self._position

        def set_knob_position(self, value: float):
            self._position = max(0.0, min(1.0, float(value)))
            self.update()

        knobPosition = Property(float, get_knob_position, set_knob_position)

        # -- geometry / painting ---------------------------------------
        def sizeHint(self) -> QSize:
            return QSize(self._w, self._h)

        def minimumSizeHint(self) -> QSize:
            return QSize(self._w, self._h)

        def setChecked(self, checked: bool):  # noqa: N802 (Qt casing)
            super().setChecked(checked)
            # Snap when the caller sets state before the widget is shown.
            if not self.isVisible():
                self.set_knob_position(1.0 if checked else 0.0)

        def paintEvent(self, event):  # noqa: N802 (Qt casing)
            painter = QPainter(self)
            painter.setRenderHint(QPainter.Antialiasing)

            radius = self._h / 2.0
            if not self.isEnabled():
                track = self.TRACK_DISABLED
            else:
                off = self.TRACK_OFF
                on = self.TRACK_ON
                mix = self._position
                track = QColor(
                    int(off.red() + (on.red() - off.red()) * mix),
                    int(off.green() + (on.green() - off.green()) * mix),
                    int(off.blue() + (on.blue() - off.blue()) * mix),
                )

            painter.setPen(Qt.NoPen)
            painter.setBrush(track)
            painter.drawRoundedRect(0, 0, self._w, self._h, radius, radius)

            knob_d = self._h - 4
            travel = self._w - knob_d - 4
            knob_x = 2 + travel * self._position
            painter.setBrush(self.KNOB if self.isEnabled() else self.KNOB_DISABLED)
            painter.drawEllipse(int(knob_x), 2, knob_d, knob_d)

            if self.hasFocus():
                painter.setBrush(Qt.NoBrush)
                painter.setPen(QPen(QColor("#C689F0"), 2))
                painter.drawRoundedRect(1, 1, self._w - 2, self._h - 2, radius, radius)
            painter.end()

    class ToggleRow(QWidget):
        """Label + optional hint + switch, mirroring a bound QCheckBox."""

        toggled = Signal(bool)

        def __init__(self, text: str, hint: str = "", parent=None, *, checkbox=None):
            super().__init__(parent)
            self._bound = None
            layout = QHBoxLayout(self)
            layout.setContentsMargins(0, 2, 0, 2)
            layout.setSpacing(10)

            self.switch = ToggleSwitch(self)
            self.switch.setAccessibleName(text)
            if hint:
                self.switch.setAccessibleDescription(hint)
            self.switch.toggled.connect(self.toggled)
            layout.addWidget(self.switch, 0, Qt.AlignVCenter)

            text_col = QVBoxLayout()
            text_col.setContentsMargins(0, 0, 0, 0)
            text_col.setSpacing(1)
            self.label = QLabel(text)
            self.label.setObjectName("toggleLabel")
            self.label.setWordWrap(True)
            text_col.addWidget(self.label)
            self.hint = QLabel(hint)
            self.hint.setObjectName("toggleHint")
            self.hint.setWordWrap(True)
            self.hint.setVisible(bool(hint))
            text_col.addWidget(self.hint)
            layout.addLayout(text_col, 1)

            if checkbox is not None:
                self.bind(checkbox)

        # -- QCheckBox-compatible surface ------------------------------
        def isChecked(self) -> bool:  # noqa: N802 (Qt casing)
            return self.switch.isChecked()

        def setChecked(self, checked: bool):  # noqa: N802 (Qt casing)
            self.switch.setChecked(bool(checked))

        def setText(self, text: str):  # noqa: N802 (Qt casing)
            self.label.setText(text)

        def text(self) -> str:
            return self.label.text()

        # -- binding ---------------------------------------------------
        def bind(self, checkbox):
            """Mirror an existing QCheckBox in both directions."""
            self._bound = checkbox
            checkbox.installEventFilter(self)
            checkbox.toggled.connect(self.setChecked)
            self.toggled.connect(checkbox.setChecked)
            self.setChecked(checkbox.isChecked())
            self.setEnabled(checkbox.isEnabled())
            self.setToolTip(checkbox.toolTip())
            self.setVisible(True)
            return self

        def eventFilter(self, obj, event):  # noqa: N802 (Qt casing)
            if obj is self._bound:
                if event.type() == QEvent.EnabledChange:
                    self.setEnabled(obj.isEnabled())
                elif event.type() in (QEvent.Show, QEvent.Hide):
                    self.setVisible(not obj.isHidden())
                elif event.type() == QEvent.ToolTipChange:
                    self.setToolTip(obj.toolTip())
            return False

    class SegmentedControl(QWidget):
        """Exclusive pill selector (Simple/Advanced, HDMI 1/HDMI 2)."""

        currentIndexChanged = Signal(int)
        currentDataChanged = Signal(object)

        def __init__(
            self,
            segments=None,
            parent=None,
            *,
            button_height: int = 32,
            object_name: str = "segmentedControl",
            equal_widths: bool = True,
        ):
            super().__init__(parent)
            self.setObjectName(object_name)
            # A bare QWidget needs this before QSS paints its background
            # and group outline.
            self.setAttribute(Qt.WA_StyledBackground, True)
            self._button_height = int(button_height)
            self._equal_widths = bool(equal_widths)
            self.setFixedHeight(self._button_height)
            self.setAccessibleName(object_name)
            self._layout = QHBoxLayout(self)
            # No gutter between segments: adjacent edges stay square so the
            # selected slot fills its half of the control like the mockup.
            self._layout.setContentsMargins(0, 0, 0, 0)
            self._layout.setSpacing(0)
            self._group = QButtonGroup(self)
            self._group.setExclusive(True)
            self._buttons = []
            self._data = []
            self._last_index = -1
            if segments:
                for label, data in segments:
                    self.add_segment(label, data)

        def add_segment(self, label: str, data=None) -> int:
            index = len(self._buttons)
            button = QPushButton(str(label), self)
            button.setObjectName("segmentButton")
            button.setAccessibleName(str(label))
            button.setFocusPolicy(Qt.StrongFocus)
            button.setCheckable(True)
            button.setCursor(Qt.PointingHandCursor)
            button.setSizePolicy(QSizePolicy.Expanding, QSizePolicy.Fixed)
            button.setFixedHeight(self._button_height)
            button.clicked.connect(lambda _checked=False, i=index: self._select(i, emit=True))
            self._group.addButton(button, index)
            self._buttons.append(button)
            self._data.append(data)
            self._layout.addWidget(button, 1 if self._equal_widths else 0)
            self._update_segment_positions()
            if index == 0:
                button.setChecked(True)
                self._last_index = 0
            return index

        def _update_segment_positions(self):
            """Tag the first/last segment so only the outer corners round."""
            last = len(self._buttons) - 1
            for i, button in enumerate(self._buttons):
                if i == 0:
                    pos = "first"
                elif i == last:
                    pos = "last"
                else:
                    pos = "middle"
                if button.property("segmentPos") != pos:
                    button.setProperty("segmentPos", pos)
                    button.style().unpolish(button)
                    button.style().polish(button)

        # -- QComboBox-like surface used by the viewer ----------------
        def count(self) -> int:
            return len(self._buttons)

        def currentIndex(self) -> int:  # noqa: N802 (Qt casing)
            for index, button in enumerate(self._buttons):
                if button.isChecked():
                    return index
            return -1

        def currentData(self):  # noqa: N802 (Qt casing)
            index = self.currentIndex()
            return self._data[index] if 0 <= index < len(self._data) else None

        def itemData(self, index: int):  # noqa: N802 (Qt casing)
            return self._data[index] if 0 <= index < len(self._data) else None

        def setCurrentIndex(self, index: int):  # noqa: N802 (Qt casing)
            self._select(index, emit=True)

        def setCurrentData(self, data):
            for index, value in enumerate(self._data):
                if value == data:
                    self._select(index, emit=True)
                    return

        def setEnabled(self, enabled: bool):  # noqa: N802 (Qt casing)
            super().setEnabled(enabled)
            if hasattr(self, "_buttons"):
                for button in self._buttons:
                    button.setEnabled(enabled)

        def _select(self, index: int, *, emit: bool):
            if not 0 <= index < len(self._buttons):
                return
            # QButtonGroup checks the clicked button before ``clicked``
            # reaches us, so currentIndex() is already the new index here.
            # Compare against the last emitted index instead.
            changed = self._last_index != index
            self._buttons[index].setChecked(True)
            self._last_index = index
            if emit and changed:
                self.currentIndexChanged.emit(index)
                self.currentDataChanged.emit(self._data[index])

    class StatusDot(QWidget):
        """Crisp 7px semantic status dot."""

        def __init__(self, color: str = ui_theme.TEXT_DIM, size: int = 7, parent=None):
            super().__init__(parent)
            self._color = str(color)
            self._size = int(size)
            self.setFixedSize(self._size, self._size)

        def color(self) -> str:
            return self._color

        def set_color(self, color: str) -> None:
            color_str = str(color)
            if self._color != color_str:
                self._color = color_str
                self.update()

        def paintEvent(self, _event):  # noqa: N802
            painter = QPainter(self)
            painter.setRenderHint(QPainter.Antialiasing, True)
            painter.setPen(Qt.NoPen)
            painter.setBrush(QColor(self._color))
            painter.drawEllipse(QRectF(0.0, 0.0, float(self._size), float(self._size)))

    class StatusChip(QLabel):
        """Outlined status pill with a semantic tone."""

        TONES = {
            "idle": ("#211F2E", "#9AA0B0", "#3A3650"),
            "active": ("#23423B", "#7FD8C0", "#3C6B63"),
            "live": ("#23423B", "#7FD8C0", "#3C6B63"),
            "warn": ("#3A2E1C", "#E8B36B", "#6B5734"),
            "danger": ("#3B1D25", "#FF6B7A", "#7A2A38"),
            "accent": ("#2A2036", "#C689F0", "#4A3A63"),
        }
        STATUS_DOT_COLORS = {
            "idle": "#7C8294",
            "active": ui_theme.MINT,
            "live": ui_theme.MINT,
            "warn": ui_theme.WARN,
            "danger": ui_theme.DANGER,
            "accent": ui_theme.ACCENT_SOFT,
        }

        def __init__(
            self,
            text: str = "",
            tone: str = "idle",
            parent=None,
            *,
            dot: bool = False,
            status_dot: bool = False,
            height: int | None = None,
        ):
            super().__init__(parent)
            self.setObjectName("statusChip")
            self.setAlignment(Qt.AlignCenter)
            chip_h = ui_theme.BUTTON_H if height is None else int(height)
            self.setFixedHeight(chip_h)
            self._compact = chip_h < ui_theme.BUTTON_H
            self._dot = dot
            self._status_dot = bool(status_dot)
            self._tone = "idle"
            self.set_state(text, tone)

        def status_dot_color(self) -> str:
            return self.STATUS_DOT_COLORS.get(self._tone, "#7C8294")

        def set_state(self, text: str, tone: str = "idle"):  # noqa: N802
            background, foreground, border = self.TONES.get(tone, self.TONES["idle"])
            self._tone = tone
            self._text = str(text)
            self.setText(f"● {text}" if self._dot and text else str(text))
            radius = "6px" if self._compact else "8px"
            if self._status_dot:
                padding = "0px 8px 0px 20px" if self._compact else "0px 12px 0px 24px"
            else:
                padding = "0px 8px" if self._compact else "0px 12px"
            font_size = "11px" if self._compact else "12.5px"
            self.setStyleSheet(
                "QLabel#statusChip {"
                f"background-color: {background};"
                f"color: {foreground};"
                f"border: 1px solid {border};"
                f"border-radius: {radius};"
                f"padding: {padding};"
                f"font-size: {font_size};"
                "font-weight: 600;"
                "}"
            )
            self.setToolTip(self._text)
            if self._status_dot:
                self.update()

        def paintEvent(self, event):  # noqa: N802
            super().paintEvent(event)
            if not self._status_dot:
                return
            painter = QPainter(self)
            painter.setRenderHint(QPainter.Antialiasing, True)
            painter.setPen(Qt.NoPen)
            painter.setBrush(QColor(self.status_dot_color()))
            x = 8.0 if self._compact else 10.0
            y = (self.height() - 7.0) / 2.0
            painter.drawEllipse(QRectF(x, y, 7.0, 7.0))

        def tone(self) -> str:
            return self._tone

        def state_text(self) -> str:
            return self._text

    class ElidingLabel(QLabel):
        """Single-line label that ends text with "…" when it does not fit.

        Only the painting is shortened: ``text()`` keeps the full text, so
        callers can still compare it.
        """

        def displayed_text(self) -> str:
            return self.fontMetrics().elidedText(
                self.text(), Qt.ElideRight, self.contentsRect().width()
            )

        def paintEvent(self, event):  # noqa: N802
            shown = self.displayed_text()
            if shown == self.text():
                super().paintEvent(event)
                return
            painter = QPainter(self)
            self.style().drawItemText(
                painter,
                self.contentsRect(),
                int(self.alignment()),
                self.palette(),
                self.isEnabled(),
                shown,
                self.foregroundRole(),
            )

    class IconButton(QPushButton):
        """Square, borderless Font Awesome icon button."""

        def __init__(
            self,
            icon_name: str,
            tooltip: str = "",
            parent=None,
            *,
            checkable: bool = False,
            size: int = 34,
            icon_size: int = 18,
            color: str = ui_theme.TEXT_MUTED,
            active_color: str = ui_theme.TEXT,
            resting_opacity: float = 1.0,
        ):
            super().__init__(parent)
            self.setObjectName("iconButton")
            self.setFixedSize(int(size), int(size))
            self.setCursor(Qt.PointingHandCursor)
            self.setFocusPolicy(Qt.StrongFocus)
            self.setCheckable(bool(checkable))
            self._icon_size = int(icon_size)
            self._icon_color = color
            self._icon_active = active_color
            self._icon_name = ""
            self._resting_opacity = max(0.0, min(1.0, float(resting_opacity)))
            if self._resting_opacity < 1.0:
                self._opacity_effect = QGraphicsOpacityEffect(self)
                self._opacity_effect.setOpacity(self._resting_opacity)
                self.setGraphicsEffect(self._opacity_effect)
            else:
                self._opacity_effect = None
            self.set_icon(icon_name)
            if tooltip:
                self.setToolTip(tooltip)

        def resting_opacity(self) -> float:
            return self._resting_opacity

        def enterEvent(self, event):  # noqa: N802
            if self._opacity_effect is not None:
                self._opacity_effect.setOpacity(1.0)
            super().enterEvent(event)

        def leaveEvent(self, event):  # noqa: N802
            if self._opacity_effect is not None and not self.hasFocus():
                self._opacity_effect.setOpacity(self._resting_opacity)
            super().leaveEvent(event)

        def focusInEvent(self, event):  # noqa: N802
            if self._opacity_effect is not None:
                self._opacity_effect.setOpacity(1.0)
            super().focusInEvent(event)

        def focusOutEvent(self, event):  # noqa: N802
            if self._opacity_effect is not None and not self.underMouse():
                self._opacity_effect.setOpacity(self._resting_opacity)
            super().focusOutEvent(event)

        def setToolTip(self, text: str):  # noqa: N802
            super().setToolTip(text)
            desc = str(text or "").strip()
            self.setAccessibleDescription(desc)
            if desc:
                short = desc.split("(")[0].strip()
                self.setAccessibleName(short or desc)

        def set_icon(
            self, icon_name: str, *, color: str | None = None, active_color: str | None = None
        ):
            """Swap the glyph (normal/mute/fullscreen state changes)."""
            self._icon_name = str(icon_name)
            if color is not None:
                self._icon_color = color
            if active_color is not None:
                self._icon_active = active_color
            if fa_icons is not None and fa_icons.available():
                self.setIcon(
                    fa_icons.icon(
                        self._icon_name, self._icon_color, self._icon_size, self._icon_active
                    )
                )
                self.setIconSize(QSize(self._icon_size, self._icon_size))
                self.setText("")
            else:
                self.setIcon(QIcon())
                QPushButton.setText(
                    self, fa_icons.fallback_text(self._icon_name) if fa_icons is not None else "?"
                )

        def setText(self, text: str):  # noqa: N802
            """Keep icon-only controls icon-only.

            State code used to swap in labels such as ``Close Preview`` on the
            capture button.  Action/state information belongs in the tooltip;
            text here would render beside the glyph and break the 32/36 px
            square geometry.
            """
            super().setText("")

        # Compatibility with earlier call sites.
        def set_icon_name(self, icon_name: str):
            self.set_icon(icon_name)

        def icon_name(self) -> str:
            return self._icon_name

else:
    ToggleSwitch = None  # type: ignore[misc,assignment]
    ToggleRow = None  # type: ignore[misc,assignment]
    SegmentedControl = None  # type: ignore[misc,assignment]
    StatusDot = None  # type: ignore[misc,assignment]
    StatusChip = None  # type: ignore[misc,assignment]
    ElidingLabel = None  # type: ignore[misc,assignment]
    IconButton = None  # type: ignore[misc,assignment]
