#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-2.0-only
"""Telemetry widgets, PiP/Multiview tiles, and stage preview mixin."""

import os
import threading
from typing import Dict, List, Optional, Tuple

from viewer_settings import (
    _MULTIVIEW_PIDS,
    _ev,
    HAS_QT,
    IconButton,
    QApplication,
    QColor,
    QFont,
    QFrame,
    QHBoxLayout,
    QImage,
    QLabel,
    QObject,
    QPainter,
    QPainterPath,
    QPen,
    QPointF,
    QRectF,
    QRegion,
    QRunnable,
    QSizePolicy,
    QSlider,
    QThreadPool,
    QTimer,
    QVBoxLayout,
    QWidget,
    Qt,
    Signal,
    card_bound_state_label,
    card_display_name,
    card_selection_id,
    detect_capture_cards,
    everlive_multi,
    format_card_switch_prompt,
    format_tile_audio_state,
    format_tile_recording_badge,
    load_settings,
    save_settings,
    summarize_take_results,
    ui_theme,
)


if HAS_QT:

    class _TaskSignals(QObject):
        finished = Signal(str, int, object)
        error = Signal(str, int, object)
        cancelled = Signal(str, int)

    class _FunctionRunnable(QRunnable):
        def __init__(
            self,
            key: str,
            token: int,
            fn,
            cancel_event: threading.Event,
            signals: _TaskSignals,
            cancel_aware: bool = False,
        ) -> None:
            super().__init__()
            self.setAutoDelete(True)
            self._key = key
            self._token = token
            self._fn = fn
            self._cancel_event = cancel_event
            self._signals = signals
            self._cancel_aware = cancel_aware

        def run(self) -> None:
            if self._cancel_event.is_set():
                try:
                    self._signals.cancelled.emit(self._key, self._token)
                except RuntimeError:
                    pass
                return
            try:
                res = self._fn(self._cancel_event) if self._cancel_aware else self._fn()
            except Exception as exc:
                try:
                    if self._cancel_event.is_set():
                        self._signals.cancelled.emit(self._key, self._token)
                    else:
                        self._signals.error.emit(self._key, self._token, exc)
                except RuntimeError:
                    pass
                return
            try:
                if self._cancel_event.is_set():
                    self._signals.cancelled.emit(self._key, self._token)
                else:
                    self._signals.finished.emit(self._key, self._token, res)
            except RuntimeError:
                pass

    class TaskRunner(QObject):
        """Lightweight QThreadPool task runner with single-flight keys and cancellation."""

        def __init__(self, parent: Optional[QObject] = None, max_threads: int = 4) -> None:
            super().__init__(parent)
            self._pool = QThreadPool(self)
            self._pool.setMaxThreadCount(max(1, int(max_threads)))
            self._signals = _TaskSignals(self)
            self._signals.finished.connect(self._on_finished)
            self._signals.error.connect(self._on_error)
            self._signals.cancelled.connect(self._on_cancelled)
            self._next_token = 0
            self._active: Dict[str, Tuple[int, threading.Event, object, object, object]] = {}

        def is_running(self, key: str) -> bool:
            return key in self._active

        def cancel(self, key: str) -> bool:
            entry = self._active.pop(key, None)
            if entry is None:
                return False
            _token, cancel_ev, _on_ok, _on_err, on_cancel = entry
            cancel_ev.set()
            if on_cancel is not None:
                try:
                    on_cancel()
                except Exception:
                    pass
            return True

        def submit(
            self,
            key: str,
            fn,
            *,
            on_success=None,
            on_error=None,
            on_cancel=None,
            single_flight: bool = True,
            cancel_aware: bool = False,
        ) -> Optional[int]:
            if key in self._active:
                if single_flight:
                    return None
                self.cancel(key)

            self._next_token += 1
            token = self._next_token
            cancel_ev = threading.Event()
            self._active[key] = (token, cancel_ev, on_success, on_error, on_cancel)
            runnable = _FunctionRunnable(
                key,
                token,
                fn,
                cancel_ev,
                self._signals,
                cancel_aware=cancel_aware,
            )
            self._pool.start(runnable)
            return token

        def _pop_matching(self, key: str, token: int):
            entry = self._active.get(key)
            if entry is None or entry[0] != token:
                return None
            return self._active.pop(key)

        def _on_finished(self, key: str, token: int, result: object) -> None:
            entry = self._pop_matching(key, token)
            if entry is None:
                return
            _tok, cancel_ev, on_ok, _on_err, _on_cancel = entry
            if cancel_ev.is_set():
                return
            if on_ok is not None:
                on_ok(result)

        def _on_error(self, key: str, token: int, exc: object) -> None:
            entry = self._pop_matching(key, token)
            if entry is None:
                return
            _tok, cancel_ev, _on_ok, on_err, _on_cancel = entry
            if cancel_ev.is_set():
                return
            if on_err is not None:
                on_err(exc)

        def _on_cancelled(self, key: str, token: int) -> None:
            entry = self._pop_matching(key, token)
            if entry is None:
                return
            _tok, _cancel_ev, _on_ok, _on_err, on_cancel = entry
            if on_cancel is not None:
                on_cancel()

        def wait_for_done(self, timeout_ms: int = 5000) -> bool:
            return self._pool.waitForDone(timeout_ms)

    class NoSignalCanvas(QWidget):
        """Full-stage replica of EverLive's everlive_nosignal.c standby screen."""

        def __init__(self, parent=None):
            super().__init__(parent)
            self._title = "NO HDMI SIGNAL"
            self._subtitle = "Waiting for console / input..."
            self._footer = "EVERLIVE  |  USERSPACE VFIO ENGINE"
            self.setSizePolicy(QSizePolicy.Expanding, QSizePolicy.Expanding)

        def set_messages(
            self, title: str, subtitle: str, footer: str = "EVERLIVE  |  USERSPACE VFIO ENGINE"
        ):
            if (self._title, self._subtitle, self._footer) != (title, subtitle, footer):
                self._title = title
                self._subtitle = subtitle
                self._footer = footer
                self.update()

        def paintEvent(self, event):
            p = QPainter(self)
            p.setRenderHint(QPainter.Antialiasing)
            w, h = float(self.width()), float(self.height())
            if w <= 2 or h <= 2:
                return
            s = min(w / 1280.0, h / 720.0)
            if s < 0.35:
                s = 0.35
            cx = w * 0.5

            # Background + subtle radial steel-blue glow + vignette
            p.fillRect(self.rect(), QColor(8, 11, 18))
            from PySide6.QtGui import QRadialGradient

            steel = QColor(ui_theme.BLUE_HOVER)
            grad = QRadialGradient(cx, h * 0.48, max(w, h) * 0.52)
            grad.setColorAt(0.0, QColor(steel.red(), steel.green(), steel.blue(), 26))
            grad.setColorAt(0.55, QColor(14, 24, 38, 12))
            grad.setColorAt(1.0, QColor(4, 6, 10, 140))
            p.fillRect(self.rect(), grad)

            # Subtle grid
            step = max(24, int(round(80.0 * (h / 1080.0))))
            row = 0
            y = 0
            while y < int(h):
                a = 19 if (row % 3 == 0) else 9
                p.setPen(QPen(QColor(148, 163, 184, a), 1.0))
                p.drawLine(0, y, int(w), y)
                y += step
                row += 1
            col = 0
            x = 0
            while x < int(w):
                a = 19 if (col % 3 == 0) else 9
                p.setPen(QPen(QColor(148, 163, 184, a), 1.0))
                p.drawLine(x, 0, x, int(h))
                x += step
                col += 1

            # Top wordmark: EVERLIVE + muted steel-blue bar
            mark_y = 0.16 * h
            mark_font = QFont(ui_theme.MONO_FAMILY, max(9, int(round(16 * s))))
            mark_font.setBold(True)
            mark_font.setLetterSpacing(QFont.AbsoluteSpacing, max(2.0, 4.0 * s))
            p.setFont(mark_font)
            p.setPen(QColor(steel.red(), steel.green(), steel.blue(), 235))
            mark_rect = QRectF(0, mark_y, w, 28 * s)
            p.drawText(mark_rect, Qt.AlignHCenter | Qt.AlignTop, "EVERLIVE")

            bar_w = 56.0 * s
            bar_h = max(2.0, 2.5 * s)
            bar_y = mark_y + 26.0 * s
            p.fillRect(
                QRectF(cx - bar_w * 0.5, bar_y, bar_w, bar_h),
                QColor(steel.red(), steel.green(), steel.blue(), 165),
            )

            # Center monitor icon with stand + red diagonal slash
            icon_w = min(0.42 * w, 340.0 * s)
            icon_h = icon_w * 0.58
            icon_cy = bar_y + bar_h + 26.0 * s + icon_h * 0.5
            radius = max(6.0, 14.0 * s)
            stroke = max(2.2, 3.8 * s)
            mon_rect = QRectF(cx - icon_w * 0.5, icon_cy - icon_h * 0.5, icon_w, icon_h)

            p.setBrush(QColor(10, 17, 28, 155))
            p.setPen(QPen(QColor(steel.red(), steel.green(), steel.blue(), 225), stroke))
            p.drawRoundedRect(mon_rect, radius, radius)

            stand_top = icon_cy + icon_h * 0.5
            stand_h = 18.0 * s
            p.setPen(
                QPen(
                    QColor(steel.red(), steel.green(), steel.blue(), 196),
                    stroke * 0.9,
                    Qt.SolidLine,
                    Qt.RoundCap,
                )
            )
            p.drawLine(QPointF(cx, stand_top), QPointF(cx, stand_top + stand_h))
            p.drawLine(
                QPointF(cx - icon_w * 0.16, stand_top + stand_h),
                QPointF(cx + icon_w * 0.16, stand_top + stand_h),
            )

            p1 = QPointF(cx - icon_w * 0.36, icon_cy - icon_h * 0.32)
            p2 = QPointF(cx + icon_w * 0.36, icon_cy + icon_h * 0.32)
            p.setPen(QPen(QColor(8, 11, 18, 185), stroke * 2.2, Qt.SolidLine, Qt.RoundCap))
            p.drawLine(p1, p2)
            p.setPen(QPen(QColor(248, 113, 113, 242), stroke * 1.25, Qt.SolidLine, Qt.RoundCap))
            p.drawLine(p1, p2)

            # Headline: NO HDMI SIGNAL
            title_y = stand_top + stand_h + 40.0 * s
            title_font = QFont(ui_theme.MONO_FAMILY, max(14, int(round(34 * s))))
            title_font.setBold(True)
            title_font.setLetterSpacing(QFont.AbsoluteSpacing, max(2.0, 4.0 * s))
            p.setFont(title_font)
            p.setPen(QColor(226, 232, 240, 255))
            p.drawText(QRectF(0, title_y, w, 52 * s), Qt.AlignHCenter | Qt.AlignTop, self._title)

            # Subtitle: Waiting for console / input...
            sub_y = title_y + 60.0 * s
            sub_font = QFont(ui_theme.MONO_FAMILY, max(9, int(round(13 * s))))
            p.setFont(sub_font)
            p.setPen(QColor(100, 116, 139, 255))
            p.drawText(QRectF(0, sub_y, w, 26 * s), Qt.AlignHCenter | Qt.AlignTop, self._subtitle)

            # Footer: EVERLIVE  |  USERSPACE VFIO ENGINE
            foot_font = QFont(ui_theme.MONO_FAMILY, max(8, int(round(10 * s))))
            foot_font.setLetterSpacing(QFont.AbsoluteSpacing, max(1.0, 2.0 * s))
            p.setFont(foot_font)
            p.setPen(QColor(51, 65, 85, 230))
            p.drawText(
                QRectF(0, h - 38.0 * s, w, 22 * s), Qt.AlignHCenter | Qt.AlignTop, self._footer
            )

    class PipPreview(QWidget):
        """Webcam picture-in-picture preview painted by the Hub.

        A native child (so it can sit above the engine's embedded window)
        that paints RGB24 frames read from the bridge's preview pipe on a
        background thread.  Only the newest frame is kept to ensure zero latency.
        """

        frameReady = Signal()

        def __init__(self, parent=None):
            super().__init__(parent)
            self.setAttribute(Qt.WA_NativeWindow, True)
            self.setAttribute(Qt.WA_DontCreateNativeAncestors, True)
            self.setAttribute(Qt.WA_TransparentForMouseEvents, True)
            self.setAttribute(Qt.WA_OpaquePaintEvent, True)
            self._image: Optional[QImage] = None
            self._image_buf: Optional[bytes] = None
            self._thread: Optional[threading.Thread] = None
            self._stream = None
            self._lock = threading.Lock()
            self._pending_frame = None
            self.frames = 0
            self.frameReady.connect(self._on_frame)

        def attach(self, stream, width: int, height: int):
            """Read ``width`` x ``height`` RGB24 frames from ``stream``."""
            self.detach()
            self._stream = stream
            self._thread = threading.Thread(
                target=self._reader, args=(stream, width, height), name="pip-preview", daemon=True
            )
            self._thread.start()

        def detach(self):
            # The reader ends at EOF, when the preview process is stopped.
            self._stream = None
            self._thread = None
            with self._lock:
                self._pending_frame = None
            self._image = None
            self._image_buf = None

        def _reader(self, stream, width: int, height: int):
            size = width * height * 3
            while self._stream is stream:
                buf = bytearray(size)
                view = memoryview(buf)
                got = 0
                try:
                    while got < size:
                        n = stream.readinto(view[got:])
                        if not n:
                            return
                        got += n
                except (OSError, ValueError):
                    return
                if self._stream is stream:
                    with self._lock:
                        self._pending_frame = (bytes(buf), width, height)
                    self.frameReady.emit()

        def _on_frame(self):
            with self._lock:
                payload = self._pending_frame
                self._pending_frame = None
            if payload is None:
                return
            data, width, height = payload
            self._image_buf = data
            self._image = QImage(data, width, height, width * 3, QImage.Format_RGB888).copy()
            self.frames += 1
            self.update()

        def paintEvent(self, event):  # noqa: N802 (Qt casing)
            painter = QPainter(self)
            if self._image is None:
                painter.fillRect(self.rect(), QColor("#000000"))
            else:
                painter.setRenderHint(QPainter.SmoothPixmapTransform, True)
                painter.drawImage(self.rect(), self._image)
            painter.end()

    class MultiviewTile(QFrame):
        """One extra card in the multiview stage.

        The card's engine embeds its SDL window into ``host`` (a native
        child window); the bar on top names the card and carries its
        input, audio state, listen toggle, recording progress, and any
        per-tile error banner.
        """

        listenToggled = Signal(str, bool)
        volumeChanged = Signal(str, int)
        volumeCommitted = Signal(str, int)

        def __init__(self, card: Dict[str, Optional[str]], parent=None, volume: int = 100):
            super().__init__(parent)
            self.card = dict(card)
            self.pci = str(card.get("pci") or "")
            self.tile_spec = everlive_multi.tile_manifest_info(card)
            self._display_name = self.tile_spec.short_name
            self.manifest_display_name = self.tile_spec.display_name
            self.inputs = self.tile_spec.inputs
            self.input_count = self.tile_spec.input_count
            self.recording_nodes = self.tile_spec.recording_nodes
            self.recording_node = self.tile_spec.recording_node
            self._error_text = ""
            self.setObjectName("multiviewTile")
            self.setAccessibleName(self._display_name)
            nodes_str = ", ".join(self.recording_nodes) or "none"
            inputs_str = ", ".join(self.inputs)
            self.setAccessibleDescription(
                f"{self.manifest_display_name} · Inputs: {inputs_str} · Recording node: {nodes_str}"
            )
            self._apply_border_style(has_error=False)
            lay = QVBoxLayout(self)
            lay.setContentsMargins(1, 1, 1, 1)
            lay.setSpacing(0)

            bar = QWidget(self)
            bar.setFixedHeight(32)
            bar.setStyleSheet(
                f"background-color: {ui_theme.SURFACE}; border-bottom: 1px solid {ui_theme.BORDER};"
            )
            bar_lay = QHBoxLayout(bar)
            bar_lay.setContentsMargins(10, 0, 6, 0)
            bar_lay.setSpacing(8)

            self.lbl_name = QLabel(self._display_name, bar)
            self.lbl_name.setStyleSheet(
                f"color: {ui_theme.TEXT}; font-size: 11.5px; font-weight: 700;"
                " letter-spacing: 0.4px; border: none;"
            )
            bound, driver = card_bound_state_label(card)
            self.lbl_name.setToolTip(
                f"{self.manifest_display_name} ({self.pci or card.get('usb_port') or ''})\n"
                f"Bound: {bound} · Driver: {driver}\n"
                f"Inputs: {inputs_str} · Recording node: {nodes_str}"
            )
            bar_lay.addWidget(self.lbl_name)

            init_input = f"{everlive_multi.input_label_for(card)} · Starting…"
            self.lbl_input = QLabel(init_input, bar)
            self.lbl_input.setStyleSheet(
                f"color: {ui_theme.TEXT_MUTED}; font-size: 11px; border: none;"
            )
            self.lbl_input.setToolTip(f"Inputs: {inputs_str} · Recording node: {nodes_str}")
            self.lbl_state = self.lbl_input
            bar_lay.addWidget(self.lbl_input, 1)

            self.lbl_audio = QLabel("Muted", bar)
            self.lbl_audio.setStyleSheet(
                f"color: {ui_theme.TEXT_MUTED}; font-size: 11px; font-weight: 600; border: none;"
            )
            self.lbl_audio.setToolTip("Local listening muted (recording still captures card audio)")
            bar_lay.addWidget(self.lbl_audio)

            self.lbl_rec = QLabel("", bar)
            self.lbl_rec.setStyleSheet(
                f"color: {ui_theme.DANGER}; font-size: 11px; font-weight: 700; border: none;"
            )
            self.lbl_rec.setToolTip(f"Recording node: {nodes_str}")
            self.lbl_rec.setVisible(False)
            bar_lay.addWidget(self.lbl_rec)

            self.btn_listen = IconButton(
                "mute",
                f"Listen to {self._display_name} (its recording always has sound)",
                bar,
                checkable=True,
                size=26,
                icon_size=13,
            )
            self.btn_listen.toggled.connect(self._on_listen)
            bar_lay.addWidget(self.btn_listen)

            # Local listening level only; the recording keeps the card's
            # own level (it reads the audio tap).
            self.slider_vol = QSlider(Qt.Horizontal, bar)
            self.slider_vol.setRange(0, 150)
            self.slider_vol.setFixedWidth(88)
            self.slider_vol.setValue(max(0, min(150, int(volume))))
            self.slider_vol.setToolTip(
                f"Listening volume for {self._display_name} (recordings are not affected)"
            )
            self.slider_vol.valueChanged.connect(self._on_volume)
            self.slider_vol.sliderReleased.connect(self._on_volume_released)
            bar_lay.addWidget(self.slider_vol)

            self.lbl_vol = QLabel(f"{self.slider_vol.value()}%", bar)
            self.lbl_vol.setFixedWidth(36)
            self.lbl_vol.setStyleSheet(
                f"color: {ui_theme.TEXT_MUTED}; font-size: 11px; border: none;"
            )
            bar_lay.addWidget(self.lbl_vol)
            lay.addWidget(bar)

            self.lbl_error = QLabel("", self)
            self.lbl_error.setWordWrap(True)
            self.lbl_error.setStyleSheet(
                f"background-color: {ui_theme.DANGER_BG};"
                f" color: {ui_theme.DANGER};"
                f" border-bottom: 1px solid {ui_theme.DANGER_BORDER};"
                " padding: 4px 10px; font-size: 11px; font-weight: 600;"
            )
            self.lbl_error.setVisible(False)
            lay.addWidget(self.lbl_error)

            self.host = QWidget(self)
            self.host.setAttribute(Qt.WA_NativeWindow, True)
            self.host.setAttribute(Qt.WA_DontCreateNativeAncestors, True)
            self.host.setSizePolicy(QSizePolicy.Expanding, QSizePolicy.Expanding)
            self.host.setStyleSheet(f"background-color: {ui_theme.VIDEO_BG};")
            lay.addWidget(self.host, 1)
            _ = self.host.winId()

        def _apply_border_style(self, has_error: bool):
            border_color = ui_theme.DANGER_BORDER if has_error else ui_theme.BORDER
            self.setStyleSheet(
                "QFrame#multiviewTile {"
                f" background-color: {ui_theme.VIDEO_BG};"
                f" border: 1px solid {border_color};"
                f" border-radius: {ui_theme.SEGMENT_RADIUS_CSS}; }}"
            )

        @property
        def error_text(self) -> str:
            return self._error_text

        def host_winid(self) -> int:
            try:
                return int(self.host.winId())
            except Exception:
                return 0

        def _on_listen(self, checked: bool):
            self.btn_listen.set_icon("volume" if checked else "mute")
            self.listenToggled.emit(self.pci, bool(checked))

        def _on_volume(self, value: int):
            self.lbl_vol.setText(f"{value}%")
            self.volumeChanged.emit(self.pci, int(value))
            # Turning a muted card up means "let me hear it".
            if value > 0 and not self.btn_listen.isChecked():
                self.btn_listen.setChecked(True)

        def set_tile_state(
            self,
            *,
            input_text: str,
            audio_text: str = "",
            audio_tone: str = "idle",
            rec_text: str = "",
            error_text: str = "",
        ):
            if self.lbl_input.text() != input_text:
                self.lbl_input.setText(input_text)
            if audio_text:
                tone_color = {
                    "active": ui_theme.MINT,
                    "warn": ui_theme.WARN,
                }.get(audio_tone, ui_theme.TEXT_MUTED)
                if self.lbl_audio.text() != audio_text:
                    self.lbl_audio.setText(audio_text)
                self.lbl_audio.setStyleSheet(
                    f"color: {tone_color}; font-size: 11px; font-weight: 600; border: none;"
                )
                self.lbl_audio.setToolTip(audio_text)
            if self.lbl_rec.text() != rec_text:
                self.lbl_rec.setText(rec_text)
            self.lbl_rec.setVisible(bool(rec_text))

            err = str(error_text or "").strip()
            if err != self._error_text:
                self._error_text = err
                self.lbl_error.setText(f"⚠ {err}" if err else "")
                self.lbl_error.setVisible(bool(err))
                self._apply_border_style(has_error=bool(err))

        def _on_volume_released(self):
            self.volumeCommitted.emit(self.pci, int(self.slider_vol.value()))

        def set_state(self, text: str, rec: str = ""):
            self.set_tile_state(input_text=text, rec_text=rec)
else:

    class TaskRunner:  # type: ignore[no-redef]
        """Headless stub when Qt is unavailable."""

    class NoSignalCanvas:  # type: ignore[no-redef]
        """Headless stub when Qt is unavailable."""

    class PipPreview:  # type: ignore[no-redef]
        """Headless stub when Qt is unavailable."""

    class MultiviewTile:  # type: ignore[no-redef]
        """Headless stub when Qt is unavailable."""


class PreviewMixin:
    """Cinema fullscreen, stage overlay, and Multiview methods for MainWindow."""

    def toggle_cinema_fullscreen(self):
        self._set_cinema_fullscreen(not getattr(self, "_cinema_fullscreen", False))

    def _exit_cinema_fullscreen(self):
        if getattr(self, "_cinema_fullscreen", False):
            self._set_cinema_fullscreen(False)

    def _sync_osd_mode(self):
        """Sync OSD mode (card, compact, or auto) and recording state."""
        if self._ipc is None or not self._ipc.connected:
            return
        mode = "card"
        if hasattr(self, "chk_quicknav") and not self.chk_quicknav.isChecked():
            mode = "compact"
        elif hasattr(self, "chk_quicknav_fs") and self.chk_quicknav_fs.isChecked():
            mode = "card" if getattr(self, "_cinema_fullscreen", False) else "compact"
        self._ipc.set_osd_mode(mode)
        active = bool(getattr(self, "recorder", None) and self.recorder.is_recording)
        self._ipc.set_recording(active)
        self._osd_recording_state = active
        if hasattr(self, "_sync_osd_cards"):
            self._sync_osd_cards()

    def _set_cinema_fullscreen(self, enabled: bool):
        self._cinema_fullscreen = bool(enabled)
        self._sync_osd_mode()
        if hasattr(self, "btn_cinema_fs"):
            self.btn_cinema_fs.set_icon("minimize" if self._cinema_fullscreen else "maximize")
            self.btn_cinema_fs.setToolTip(
                "Exit Cinema Fullscreen"
                if self._cinema_fullscreen
                else "Cinema Fullscreen (F / F11)"
            )
        if self._cinema_fullscreen:
            self.header_widget.setVisible(False)
            self.telemetry_strip.setVisible(False)
            self.right_dock.setVisible(False)
            self.bottom_box.setVisible(False)
            self.content_layout.setContentsMargins(0, 0, 0, 0)
            self.content_layout.setSpacing(0)
            self.video_stage_frame.setStyleSheet(
                "QFrame#videoStageFrame { background-color: #000000; border: none; border-radius: 0px; }"
            )
            self.video_stage_frame.layout().setContentsMargins(0, 0, 0, 0)
            if hasattr(self, "video_corner_overlay"):
                self.video_corner_overlay.hide()
            self.showFullScreen()
            self.activateWindow()
            self.video_host.setFocus()
        else:
            self.showNormal()
            self.content_layout.setContentsMargins(14, 10, 14, 10)
            self.content_layout.setSpacing(10)
            self.video_stage_frame.setStyleSheet("")
            self.video_stage_frame.layout().setContentsMargins(1, 1, 1, 1)
            self.header_widget.setVisible(True)
            self.bottom_box.setVisible(True)
            self._apply_ui_mode(getattr(self, "ui_mode", "simple"), persist=False)
            self._update_video_corner_overlay()
            self.video_host.setFocus()

    def _get_video_host_winid(self) -> int:
        if not hasattr(self, "video_host") or self.video_host is None:
            return 0
        try:
            return int(self.video_host.winId())
        except Exception:
            return 0

    def _target_parent_winid(self) -> int:
        if hasattr(self, "chk_popout") and self.chk_popout.isChecked():
            return 0
        return self._get_video_host_winid()

    def _is_embedded_gaming_active(self) -> bool:
        return (
            self._launch_mode == "gaming"
            and (self.streamer.is_running or self._remote_docked)
            and (not self.uvc_mode or self.streamer.embedded)
            and not (hasattr(self, "chk_popout") and self.chk_popout.isChecked())
            and self._get_video_host_winid() > 0
        )

    def _update_video_corner_overlay(self):
        """Mask the native video surface to the stage frame's radius."""
        overlay = getattr(self, "video_corner_overlay", None)
        host = getattr(self, "video_host", None)
        if overlay is None or host is None:
            return
        if getattr(self, "_cinema_fullscreen", False) or getattr(self, "_mv_tiles", None):
            overlay.hide()
            return
        width = host.width()
        height = host.height()
        if width <= 0 or height <= 0:
            overlay.hide()
            return

        radius = max(0, int(ui_theme.RADIUS) - 1)
        overlay.setGeometry(host.geometry())
        outer = QRegion(0, 0, width, height)
        if radius:
            path = QPainterPath()
            path.addRoundedRect(QRectF(0, 0, width, height), radius, radius)
            inner = QRegion(path.toFillPolygon().toPolygon())
            overlay.setMask(outer.subtracted(inner))
        else:
            overlay.setMask(outer)
        overlay.show()
        overlay.raise_()
        if getattr(self, "pip_host", None) is not None and self.pip_host.isVisible():
            self.pip_host.raise_()

    def _position_remote_card(self):
        if not hasattr(self, "remote_card"):
            return
        host = self.video_host.size()
        self.remote_card.move(
            max(0, (host.width() - self.remote_card.width()) // 2),
            max(0, (host.height() - self.remote_card.height()) // 2),
        )

    def _refresh_stage_overlay(self):
        if not hasattr(self, "video_standby_overlay"):
            return
        remote_detached = bool(getattr(self, "_remote", False)) and not bool(
            getattr(self, "_remote_docked", False)
        )
        if hasattr(self, "remote_card"):
            self.remote_card.setVisible(remote_detached and not self._is_embedded_gaming_active())
            if self.remote_card.isVisible():
                self._position_remote_card()
                self.remote_card.raise_()

        if self._is_embedded_gaming_active():
            self.video_standby_overlay.setVisible(False)
            return
        if remote_detached:
            self.video_standby_overlay.setVisible(False)
            return

        self.video_standby_overlay.setVisible(True)
        if self._launch_mode == "studio":
            self.video_standby_overlay.set_messages(
                "STUDIO HEADLESS ACTIVE", "Publishing zero-copy video & audio to OBS / PipeWire"
            )
        elif self._launch_mode == "gaming" and (
            self.uvc_mode or (hasattr(self, "chk_popout") and self.chk_popout.isChecked())
        ):
            self.video_standby_overlay.set_messages(
                "EXTERNAL POP-OUT ACTIVE",
                "Video is playing in a separate window"
                if self.uvc_mode
                else "Uncheck 'Pop-out Window' below to dock the stream back here",
            )
        elif self.uvc_mode:
            self.video_standby_overlay.set_messages(
                "GC553G2 READY", "Start Gaming to open the USB video stream"
            )
        else:
            self.video_standby_overlay.set_messages(
                "NO HDMI SIGNAL", "Waiting for console / input..."
            )

    def on_popout_toggled(self, checked: bool):
        _ev("save_settings", save_settings)({"popout_window": bool(checked)})
        self.saved_cfg["popout_window"] = bool(checked)
        if checked and getattr(self, "_cinema_fullscreen", False):
            self._set_cinema_fullscreen(False)
        if self.uvc_mode and self.streamer.is_running:
            self.streamer.stop()
            self.start_gaming_screen()
        elif self._launch_mode == "gaming" and self._ipc is not None and self._ipc.connected:
            target_wid = 0 if checked else self._get_video_host_winid()
            if self._ipc.set_mode("gaming", parent_winid=target_wid):
                print(
                    f"[*] Live window dock switch -> {'pop-out' if checked else f'embedded (0x{target_wid:x})'}"
                )
        self._refresh_stage_overlay()

    def _set_launch_running(self, running: bool, mode: Optional[str] = None):
        if self.uvc_mode:
            for control in (
                self.btn_gc553_144,
                self.btn_gc553_60,
                self.combo_gc553_preset,
                self.combo_gc553_edid,
                self.chk_gc553_hdcp,
                self.chk_gc553_hdr_sdr,
            ):
                control.setEnabled(not running)
        if running:
            self._launch_mode = mode or "gaming"
            self._last_launch_mode = self._launch_mode
            if (
                getattr(self, "btn_multiview", None) is not None
                and self.btn_multiview.isChecked()
                and self._mv_runner is None
            ):
                QTimer.singleShot(400, self._multiview_start)
            QTimer.singleShot(600, self._webcam_start)
        else:
            self._launch_mode = None
            self._webcam_stop()
            if getattr(self, "_cinema_fullscreen", False) and not getattr(
                self, "_switch_preserve_fullscreen", False
            ):
                self._set_cinema_fullscreen(False)

        if self._launch_mode == "studio" and getattr(self, "_cinema_fullscreen", False):
            self._set_cinema_fullscreen(False)

        preload_lib = self.card_profile.preload_library or "userspace SHM"
        studio_idle_tip = (
            "Runs the userspace engine headless and publishes native video & audio "
            f"to PipeWire, Userspace SHM ({preload_lib}), and optional V4L2 for OBS/Discord."
            if self.vfio_mode
            else "Studio / headless mode requires the userspace VFIO engine."
        )

        if self._launch_mode == "studio":
            self.btn_launch.set_icon("tower-broadcast")
            self.btn_launch.setEnabled(True)
            self.btn_launch.setToolTip(
                "Studio Capture Active — click to open the gaming window without interrupting OBS"
            )
            self.btn_studio.set_icon("stop")
            self.btn_studio.setEnabled(True)
            self.btn_studio.setToolTip("Stop the headless streamer and release the capture card.")
        elif self._launch_mode == "gaming":
            self.btn_launch.set_icon("stop")
            self.btn_launch.setEnabled(True)
            self.btn_launch.setToolTip("Local Capture Active — click to stop the gaming session")
            self.btn_studio.set_icon("tower-broadcast")
            self.btn_studio.setEnabled(self.vfio_mode)
            self.btn_studio.setToolTip(
                "Switch to Studio (Headless)" if self.vfio_mode else studio_idle_tip
            )
        else:
            self.btn_launch.set_icon("play")
            self.btn_launch.setEnabled(True)
            self.btn_launch.setToolTip("Start Gaming")
            self.btn_studio.set_icon("tower-broadcast")
            self.btn_studio.setEnabled(self.vfio_mode)
            self.btn_studio.setToolTip(studio_idle_tip)

        self._update_action_group_positions()

        if hasattr(self, "lbl_pill"):
            if self._launch_mode == "studio":
                self.lbl_pill.setText("● Live · Studio")
                self.lbl_pill.setStyleSheet(
                    "background-color: #122B26; color: #5ED4B2; border: 1px solid #24584B;"
                )
            elif self._launch_mode == "gaming":
                self.lbl_pill.setText("● Live · Gaming")
                self.lbl_pill.setStyleSheet(
                    "background-color: #122B26; color: #5ED4B2; border: 1px solid #24584B;"
                )
            elif not self._remote:
                self.lbl_pill.setText("○ Standby")
                self.lbl_pill.setStyleSheet(
                    "background-color: #1C192C; color: #ACA5C0; border: 1px solid #2A2540;"
                )
        self._update_vdev_label()
        self._apply_capture_controls()
        self._update_tray_menu()
        self._update_telemetry_cards(getattr(self, "_remote_status", None))
        self._refresh_stage_overlay()
        if self._handoff_paused:
            self._handoff_apply_buttons()

    def _multiview_cards(self) -> List[Dict[str, Optional[str]]]:
        """Supported cards other than the Hub's own, in PCI order."""
        own = getattr(self.streamer, "hw_info", {}).get("pci")
        return [c for c in _ev("detect_capture_cards", detect_capture_cards)() if c["pci"] != own]

    def on_multiview_toggled(self, checked: bool):
        if not checked and self._mv_runner is not None and self._mv_runner.is_recording:
            mv_active = [
                f"{it['label']} ({it.get('elapsed') or '00:00'})"
                for it in self._mv_runner.recording_progress()
                if it.get("active")
            ]
            title, body = format_card_switch_prompt(
                "Single-card view",
                active_recordings=mv_active,
                take_stamp=self._active_take_stamp,
            )
            if not self._confirm_card_switch(title, body, recording=True):
                if getattr(self, "btn_multiview", None) is not None:
                    self.btn_multiview.blockSignals(True)
                    self.btn_multiview.setChecked(True)
                    self.btn_multiview.blockSignals(False)
                return
            results = self._mv_runner.stop_recording()
            stop_entries = [{"label": r.label, "ok": r.ok, "message": r.message} for r in results]
            if stop_entries:
                ntitle, ndetail, _tone = summarize_take_results(
                    self._active_take_stamp, stop_entries, action="stop"
                )
                self._set_vfio_notice(ntitle, ndetail, seconds=8.0)
        _ev("save_settings", save_settings)({"multiview": bool(checked)})
        if checked:
            self._multiview_start()
        else:
            self._multiview_stop()

    def _multiview_layout(self):
        """Main video at (0, 0); tiles fill a 1×2 or 2×2 grid."""
        tiles = list(self._mv_tiles.values())
        cols = 2 if tiles else 1
        for idx, tile in enumerate(tiles, start=1):
            self.stage_grid.addWidget(tile, idx // cols, idx % cols)
        rows = (len(tiles) + 1 + cols - 1) // cols
        for r in range(max(rows, 2)):
            self.stage_grid.setRowStretch(r, 1 if r < rows else 0)
        for c in range(2):
            self.stage_grid.setColumnStretch(c, 1 if c < cols else 0)
        self.stage_grid.setSpacing(6 if tiles else 0)

    def _multiview_start(self):
        if self._mv_runner is not None:
            return
        cards = self._multiview_cards()[:3]
        if not cards:
            self._set_vfio_notice("Multiview", "No other capture card is installed.", seconds=8.0)
            if getattr(self, "btn_multiview", None) is not None:
                self.btn_multiview.blockSignals(True)
                self.btn_multiview.setChecked(False)
                self.btn_multiview.blockSignals(False)
            return
        if not os.environ.get("DISPLAY"):
            self._set_vfio_notice("Multiview", "Embedding needs X11 or XWayland.", seconds=8.0)
            return

        volumes = load_settings().get("multiview_volumes", {})
        if not isinstance(volumes, dict):
            volumes = {}
        for card in cards:
            try:
                vol = int(volumes.get(card["pci"], 100))
            except (TypeError, ValueError):
                vol = 100
            tile = MultiviewTile(card, self.stage_grid_host, volume=vol)
            tile.listenToggled.connect(self._multiview_listen)
            tile.volumeChanged.connect(self._multiview_volume)
            tile.volumeCommitted.connect(self._multiview_volume_committed)
            self._mv_tiles[card["pci"]] = tile
        self._multiview_layout()
        for tile in self._mv_tiles.values():
            tile.show()
        QApplication.processEvents()

        runner = everlive_multi.MultiCardRunner(
            cards,
            parent_winids={pci: t.host_winid() for pci, t in self._mv_tiles.items()},
            silent_playback=True,
        )
        for pci, tile in self._mv_tiles.items():
            runner.set_volume(pci, tile.slider_vol.value())
        started = runner.start_engines()
        _MULTIVIEW_PIDS.update(runner.engine_pids())
        self._mv_runner = runner

        failed_cards: List[str] = []
        for sess in runner.sessions:
            pci = sess.card.get("pci")
            sel_id = card_selection_id(sess.card)
            tile = self._mv_tiles.get(pci)
            inp = everlive_multi.input_label_for(sess.card)
            if sess.alive:
                if sel_id:
                    self._card_errors.pop(sel_id, None)
                if tile is not None:
                    audio_text, audio_tone = format_tile_audio_state(
                        listening=sess.listening,
                        volume=sess.volume,
                        is_primary=False,
                    )
                    tile.set_tile_state(
                        input_text=f"{inp} · Starting…",
                        audio_text=audio_text,
                        audio_tone=audio_tone,
                        error_text="",
                    )
            else:
                err = sess.last_error or "Engine failed to start"
                failed_cards.append(f"{card_display_name(sess.card)}: {err}")
                if sel_id:
                    self._card_errors[sel_id] = err
                if tile is not None:
                    tile.set_tile_state(
                        input_text=f"{inp} · Unavailable",
                        audio_text="Unavailable",
                        audio_tone="idle",
                        error_text=err,
                    )

        if started > 0:
            self._mv_timer.start()
            # The streams appear within the first second; mute them early.
            for delay in (300, 700):
                QTimer.singleShot(delay, self._multiview_mute_now)
            note = f"{started} more card{'s' if started != 1 else ''} running"
            if failed_cards:
                note += f"; {len(failed_cards)} unavailable (see tile error)"
            self._set_vfio_notice("Multiview", note, seconds=6.0)
        else:
            self._set_vfio_notice(
                "Multiview Failed",
                "; ".join(failed_cards) or "No engine started; see tile errors.",
                seconds=8.0,
            )
        self._refresh_primary_tile_bar()
        self._update_video_corner_overlay()
        self._refresh_card_switcher(rescan_bindings=True)

    def _multiview_clear_tiles(self):
        for tile in self._mv_tiles.values():
            self.stage_grid.removeWidget(tile)
            tile.hide()
            tile.deleteLater()
        self._mv_tiles.clear()
        self._multiview_layout()

    def _refresh_primary_tile_bar(self):
        """Sync the primary card's tile header and error banner."""
        if not hasattr(self, "primary_tile_bar"):
            return
        multiview_on = bool(getattr(self, "_mv_tiles", None))
        self.primary_tile_bar.setVisible(multiview_on)
        hw = getattr(self.streamer, "hw_info", {}) or {}
        sel_id = card_selection_id(hw)
        primary_err = str(
            getattr(self, "_primary_rec_error", "")
            or getattr(self, "_card_errors", {}).get(sel_id or "", "")
        ).strip()

        if multiview_on:
            border = ui_theme.DANGER_BORDER if primary_err else "#4A6FA5"
            self.primary_tile_frame.setStyleSheet(
                "QFrame#primaryTileFrame {"
                f" background-color: {ui_theme.VIDEO_BG};"
                f" border: 1px solid {border};"
                f" border-radius: {ui_theme.SEGMENT_RADIUS_CSS}; }}"
            )
        else:  # nosec B110
            self.primary_tile_frame.setStyleSheet(
                "QFrame#primaryTileFrame { background: transparent; border: none; }"
            )

        spec = everlive_multi.tile_manifest_info(hw)
        nodes_str = ", ".join(spec.recording_nodes) or "none"
        inputs_str = ", ".join(spec.inputs)
        bound, driver = card_bound_state_label(hw)
        self.lbl_primary_tile_name.setText(spec.short_name)
        self.lbl_primary_tile_name.setToolTip(
            f"{spec.display_name} ({hw.get('pci') or hw.get('usb_port') or ''})\n"
            f"Bound: {bound} · Driver: {driver}\n"
            f"Inputs: {inputs_str} · Recording node: {nodes_str}"
        )

        duo_inp = None
        if getattr(self, "duo_mode", False) and hasattr(self, "combo_duo_input"):
            duo_inp = self.combo_duo_input.currentData()
        inp = everlive_multi.input_label_for(hw, duo_input=duo_inp)
        live = getattr(self, "_live", None) or {}
        if live.get("locked"):
            res = str(live.get("resolution") or "—")
            fps = str(live.get("framerate") or "")
            sig_txt = f"{res} @ {fps}" if fps else res
        elif getattr(self, "_remote", False):
            sig_txt = "Remote"
        elif getattr(self, "_launch_mode", None) or self.streamer.is_running:
            sig_txt = "No signal"
        else:
            sig_txt = "Standby"  # nosec B606
        self.lbl_primary_tile_input.setText(f"{inp} · {sig_txt}")
        # nosec B606
        audio_lbl = (
            self.lbl_audio_fmt.state_text() if hasattr(self, "lbl_audio_fmt") else "No Audio"
        )
        audio_present = audio_lbl.strip().lower() not in ("", "no audio", "no hdmi audio")
        vol = self.slider_vol.value() if hasattr(self, "slider_vol") else 100
        audio_text, audio_tone = format_tile_audio_state(
            audio_label=audio_lbl,
            audio_present=audio_present,
            volume=vol,
            is_primary=True,
            muted=bool(getattr(self, "muted", False)),
        )
        tone_color = {
            "active": ui_theme.MINT,
            "warn": ui_theme.WARN,
        }.get(audio_tone, ui_theme.TEXT_MUTED)
        self.lbl_primary_tile_audio.setText(audio_text)
        self.lbl_primary_tile_audio.setStyleSheet(
            f"color: {tone_color}; font-size: 11px; font-weight: 600; border: none;"
        )

        rec_active = bool(getattr(self, "recorder", None) and self.recorder.is_recording)
        self.lbl_primary_tile_rec.setToolTip(f"Recording node: {nodes_str}")
        if rec_active:
            rec_txt = f"● REC {self.recorder.format_elapsed()} · {self.recorder.format_size()}"
            self.lbl_primary_tile_rec.setText(rec_txt)
            self.lbl_primary_tile_rec.setVisible(True)
        else:
            self.lbl_primary_tile_rec.setText("")
            self.lbl_primary_tile_rec.setVisible(False)

        show_err = multiview_on and bool(primary_err)
        self.lbl_primary_tile_error.setText(f"⚠ {primary_err}" if show_err else "")
        self.lbl_primary_tile_error.setVisible(show_err)

    def _multiview_stop(self):
        runner = getattr(self, "_mv_runner", None)
        if runner is None:
            self._refresh_primary_tile_bar()
            self._update_video_corner_overlay()
            return
        self._mv_runner = None
        self._mv_timer.stop()
        for sess in runner.sessions:
            sel_id = card_selection_id(sess.card)
            if sel_id:
                self._card_errors.pop(sel_id, None)
        runner.stop_recording()
        # Engines first: their windows live inside the tiles.
        runner.stop_engines()
        _MULTIVIEW_PIDS.clear()
        self._multiview_clear_tiles()
        self._refresh_primary_tile_bar()
        self._update_video_corner_overlay()
        self._sync_recording_ui()
        self._refresh_card_switcher(rescan_bindings=True)

    def _sync_mv_tile_audio(self, pci: str):
        runner = getattr(self, "_mv_runner", None)
        tile = self._mv_tiles.get(pci) if hasattr(self, "_mv_tiles") else None
        if runner is None or tile is None:
            return
        sess = runner.session_for(pci)
        if sess is None:
            return
        audio_lbl, audio_ok = everlive_multi.audio_state_from_status(sess.last_status)
        audio_text, audio_tone = format_tile_audio_state(
            audio_label=audio_lbl,
            audio_present=audio_ok,
            listening=sess.listening,
            volume=sess.volume,
            is_primary=False,
        )
        tile.set_tile_state(
            input_text=tile.lbl_input.text(),
            audio_text=audio_text,
            audio_tone=audio_tone,
            rec_text=tile.lbl_rec.text(),
            error_text=tile.error_text,
        )

    def _multiview_listen(self, pci: str, enabled: bool):
        if self._mv_runner is not None:
            self._mv_runner.set_listen(pci, enabled)
            self._sync_mv_tile_audio(pci)

    def _multiview_mute_now(self):
        if self._mv_runner is not None:
            self._mv_runner.apply_playback_mute()

    def _multiview_volume(self, pci: str, percent: int):
        if self._mv_runner is not None:
            self._audio_worker.set_multiview_volume(self._mv_runner, pci, percent)
            self._sync_mv_tile_audio(pci)
        volumes = dict(self.saved_cfg.get("multiview_volumes") or {})
        volumes[pci] = int(percent)
        self.saved_cfg["multiview_volumes"] = volumes
        tile = self._mv_tiles.get(pci)
        if tile is not None and tile.slider_vol.isSliderDown():
            self._pending_settings_save["multiview_volumes"] = volumes
        else:
            self._schedule_settings_save({"multiview_volumes": volumes})

    def _multiview_volume_committed(self, pci: str, percent: int):
        volumes = dict(self.saved_cfg.get("multiview_volumes") or {})
        volumes[pci] = int(percent)
        self.saved_cfg["multiview_volumes"] = volumes
        self._pending_settings_save["multiview_volumes"] = volumes
        self._flush_pending_settings()

    def _multiview_poll(self):
        runner = self._mv_runner
        if runner is None:
            return
        alive = runner.poll()
        progress_by_pci: Dict[str, List[Dict[str, object]]] = {}
        for item in runner.recording_progress():
            progress_by_pci.setdefault(str(item.get("pci") or ""), []).append(item)

        for sess in runner.sessions:
            pci = str(sess.card.get("pci") or "")
            sel_id = card_selection_id(sess.card)
            tile = self._mv_tiles.get(pci)
            if tile is None:
                continue
            rec_badge, rec_err = format_tile_recording_badge(progress_by_pci.get(pci, ()))
            if not sess.alive:
                err = sess.last_error or "Engine stopped — inspect inline log"
                inp = everlive_multi.input_label_for(sess.card, sess.last_status)
                tile.set_tile_state(
                    input_text=f"{inp} · Stopped",
                    audio_text="No Audio",
                    audio_tone="idle",
                    rec_text="",
                    error_text=err,
                )
                if sel_id:
                    if self._card_errors.get(sel_id) != err:
                        self._show_engine_failure_panel(
                            f"{card_display_name(sess.card)} Engine Stopped",
                            log_path=sess.log_path,
                        )
                    self._card_errors[sel_id] = err
                continue

            st = sess.status(timeout=0.2)
            sess.last_status = st
            inp = everlive_multi.input_label_for(sess.card, st)
            w, h, fps, locked = everlive_multi.signal_geometry(st)
            if locked:
                sig_text = f"{w}×{h} @ {fps:.0f}"
            elif st is None:
                sig_text = "Connecting…"
            else:
                sig_text = "No signal"
            audio_lbl, audio_ok = everlive_multi.audio_state_from_status(st)
            audio_text, audio_tone = format_tile_audio_state(
                audio_label=audio_lbl,
                audio_present=audio_ok,
                listening=sess.listening,
                volume=sess.volume,
                is_primary=False,
            )
            tile_err = rec_err or sess.last_error
            tile.set_tile_state(
                input_text=f"{inp} · {sig_text}",
                audio_text=audio_text,
                audio_tone=audio_tone,
                rec_text=rec_badge,
                error_text=tile_err,
            )
            if sel_id:
                if tile_err:
                    self._card_errors[sel_id] = tile_err
                else:
                    self._card_errors.pop(sel_id, None)

        if not alive:
            self._mv_timer.stop()
            self._set_vfio_notice(
                "Multiview",
                "Secondary engine(s) stopped — see tile errors.",
                seconds=8.0,
            )
        self._refresh_primary_tile_bar()
        self._sync_recording_ui()
        self._refresh_card_switcher()
