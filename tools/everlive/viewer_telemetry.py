#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-2.0-only
"""Host/UVC telemetry and GC553G2 USB control mixin for MainWindow."""

import os
import re
import shutil
import sys
import threading
import time
import traceback
from typing import Dict, List, Optional, Tuple

from viewer_settings import (
    _set_stylesheet_cached,
    QTimer,
    HAS_QT,
    QBrush,
    QColor,
    QFont,
    QFontMetrics,
    QLinearGradient,
    QPainter,
    QPainterPath,
    QPen,
    QPointF,
    QRectF,
    QWidget,
    Qt,
    V4L2_DEFAULT_DEVICE,
    _gc553g2_control,
    _read_nvidia_metrics,
    ui_theme,
)
from viewer_preview import TaskRunner


if HAS_QT:

    class VeyraPerfOrb(QWidget):
        """Veyra-style circular ring gauge (ProPerfOrb) with neon glow."""

        def __init__(
            self, label: str, size: int = 50, custom_color: Optional[str] = None, parent=None
        ):
            super().__init__(parent)
            self.orb_label = label
            self.orb_size = size
            self.custom_color = custom_color
            self.fraction = 0.0
            self.known = False
            self.value_text = "—"
            self.setFixedSize(max(size + 6, 56), size + 18)
            self.setAccessibleName(f"{label} Telemetry Gauge")

        def set_state(self, fraction: float, value_text: str, known: bool = True, tip: str = ""):
            self.fraction = max(0.0, min(1.0, float(fraction)))
            self.value_text = value_text
            self.known = bool(known)
            if tip:
                self.setToolTip(tip)
            self.update()

        def _tone_color(self) -> QColor:
            if not self.known:
                return QColor(255, 255, 255, 55)
            if self.custom_color and self.fraction < 0.72:
                return QColor(self.custom_color)
            if self.fraction < 0.70:
                return QColor("#5ED4B2")
            if self.fraction < 0.92:
                return QColor("#F5C84B")
            return QColor("#FF5D5D")

        def paintEvent(self, _event):
            p = QPainter(self)
            p.setRenderHint(QPainter.Antialiasing, True)
            s = float(self.orb_size)
            cx = self.width() / 2.0
            rx = cx - s / 2.0 + 4.0
            ry = 3.0
            rw = s - 8.0
            rect = QRectF(rx, ry, rw, rw)

            # Background track
            track_pen = QPen(QColor(255, 255, 255, 22), 4.2)
            track_pen.setCapStyle(Qt.RoundCap)
            p.setPen(track_pen)
            p.drawEllipse(rect)

            tone = self._tone_color()
            if self.known and self.fraction > 0.008:
                span_deg = -int(round(self.fraction * 360.0 * 16.0))
                # Soft neon glow halo
                glow_col = QColor(tone)
                glow_col.setAlpha(48)
                glow_pen = QPen(glow_col, 8.5)
                glow_pen.setCapStyle(Qt.RoundCap)
                p.setPen(glow_pen)
                p.drawArc(rect, 90 * 16, span_deg)

                # Crisp main arc
                arc_pen = QPen(tone, 4.2)
                arc_pen.setCapStyle(Qt.RoundCap)
                p.setPen(arc_pen)
                p.drawArc(rect, 90 * 16, span_deg)

            # Center value
            val_font = QFont(ui_theme.MONO_FAMILY, 8)
            val_font.setPixelSize(12 if len(self.value_text) > 4 else 13)
            val_font.setBold(True)
            p.setFont(val_font)
            p.setPen(QColor("#F7F4FC") if self.known else QColor("#6E6882"))
            p.drawText(rect, Qt.AlignCenter, self.value_text)

            # Label underneath
            lbl_font = QFont(self.font())
            lbl_font.setPixelSize(12)
            lbl_font.setWeight(QFont.Medium)
            p.setFont(lbl_font)
            p.setPen(QColor("#9E97B0"))
            lbl_rect = QRectF(0, s + 1.0, self.width(), 16.0)
            p.drawText(lbl_rect, Qt.AlignHCenter | Qt.AlignTop, self.orb_label)

    class VeyraMetricBar(QWidget):
        """Veyra-style stage/resource row with gradient pill bar and monospace value."""

        def __init__(self, label: str, c_start: str, c_end: str, parent=None):
            super().__init__(parent)
            self.label_text = label
            self.c_start = QColor(c_start)
            self.c_end = QColor(c_end)
            self.fraction = 0.0
            self.value_text = "—"
            self.compact_text = ""
            self.known = False
            self.setFixedHeight(24)

        def set_metric(
            self,
            fraction: float = 0.0,
            value_text: str = "—",
            known: bool = True,
            tip: str = "",
            compact_text: str = "",
        ):
            self.fraction = max(0.0, min(1.0, float(fraction)))
            self.value_text = value_text
            self.compact_text = str(compact_text or "")
            self.known = bool(known)
            if tip:
                self.setToolTip(tip)
            self.update()

        def _display_value_text(self, width: float) -> str:
            if width < 230.0:
                if self.compact_text:
                    return self.compact_text
                if " (" in self.value_text and self.value_text.endswith(")"):
                    return self.value_text.split(" (", 1)[0]
            return self.value_text

        def paintEvent(self, _event):
            p = QPainter(self)
            p.setRenderHint(QPainter.Antialiasing, True)
            w = float(self.width())
            h = float(self.height())
            if w <= 2.0 or h <= 2.0:
                return

            lbl_font = QFont(self.font())
            lbl_font.setPixelSize(13)
            lbl_fm = QFontMetrics(lbl_font)

            val_font = QFont(ui_theme.MONO_FAMILY, 8)
            val_font.setPixelSize(13)
            val_font.setBold(True)
            val_fm = QFontMetrics(val_font)

            display_val = self._display_value_text(w)
            lbl_w = float(lbl_fm.horizontalAdvance(self.label_text))
            val_w = float(val_fm.horizontalAdvance(display_val))
            avail_bar = w - lbl_w - val_w - 16.0

            val_color = QColor("#F7F4FC") if self.known else QColor("#6E6882")

            if avail_bar >= 28.0:
                p.setFont(lbl_font)
                p.setPen(QColor("#ACA5C0"))
                p.drawText(
                    QRectF(0.0, 0.0, lbl_w + 2.0, h),
                    Qt.AlignLeft | Qt.AlignVCenter,
                    self.label_text,
                )

                bar_x = lbl_w + 8.0
                bar_w = avail_bar
                bar_h = 6.0
                bar_y = (h - bar_h) / 2.0
                track_rect = QRectF(bar_x, bar_y, bar_w, bar_h)

                p.setPen(Qt.NoPen)
                p.setBrush(QColor(255, 255, 255, 20))
                p.drawRoundedRect(track_rect, 3.0, 3.0)

                if self.known and self.fraction > 0.005:
                    fill_w = min(bar_w, max(5.0, bar_w * self.fraction))
                    fill_rect = QRectF(bar_x, bar_y, fill_w, bar_h)
                    grad = QLinearGradient(bar_x, 0, bar_x + bar_w, 0)
                    if self.fraction >= 0.92:
                        grad.setColorAt(0.0, QColor("#F5C84B"))
                        grad.setColorAt(1.0, QColor("#FF5D5D"))
                    else:
                        grad.setColorAt(0.0, self.c_start)
                        grad.setColorAt(1.0, self.c_end)
                    p.setBrush(grad)
                    p.drawRoundedRect(fill_rect, 3.0, 3.0)

                val_rect = QRectF(max(0.0, w - val_w - 2.0), 0.0, min(w, val_w + 2.0), h)
                p.setFont(val_font)
                p.setPen(val_color)
                p.drawText(val_rect, Qt.AlignRight | Qt.AlignVCenter, display_val)
            else:
                val_box_w = min(w, val_w + 2.0)
                lbl_max_w = max(0.0, w - val_box_w - 8.0)
                if lbl_max_w > 0.0:
                    elided_lbl = lbl_fm.elidedText(self.label_text, Qt.ElideRight, int(lbl_max_w))
                    p.setFont(lbl_font)
                    p.setPen(QColor("#ACA5C0"))
                    p.drawText(
                        QRectF(0.0, 0.0, lbl_max_w, h),
                        Qt.AlignLeft | Qt.AlignVCenter,
                        elided_lbl,
                    )

                elided_val = val_fm.elidedText(display_val, Qt.ElideRight, int(val_box_w))
                p.setFont(val_font)
                p.setPen(val_color)
                p.drawText(
                    QRectF(max(0.0, w - val_box_w), 0.0, val_box_w, h),
                    Qt.AlignRight | Qt.AlignVCenter,
                    elided_val,
                )

    class VeyraSparkline(QWidget):
        """Veyra-style live FPS/cadence sparkline with gradient fill under curve."""

        def __init__(self, parent=None):
            super().__init__(parent)
            self.points = []
            self.target_fps = 60.0
            self.accent_hex = "#5ED4B2"
            self.setFixedHeight(28)

        def push_sample(self, val: float, target: float = 60.0, accent_hex: str = "#5ED4B2"):
            self.target_fps = max(1.0, float(target))
            self.accent_hex = accent_hex
            self.points.append(max(0.0, float(val)))
            if len(self.points) > 48:
                self.points = self.points[-48:]
            self.update()

        def clear_samples(self):
            if self.points:
                self.points.clear()
                self.update()

        def paintEvent(self, _event):
            p = QPainter(self)
            p.setRenderHint(QPainter.Antialiasing, True)
            w = float(self.width())
            h = float(self.height())
            if w < 10 or h < 6:
                return

            # Baseline dashed line
            dash_pen = QPen(QColor(255, 255, 255, 28), 1.0, Qt.DashLine)
            p.setPen(dash_pen)
            p.drawLine(QPointF(0, h * 0.35), QPointF(w, h * 0.35))

            pts = self.points
            if len(pts) < 2:
                return

            lo = min(min(pts), self.target_fps * 0.8)
            hi = max(max(pts), self.target_fps * 1.08)
            span = max(2.0, hi - lo)
            lo -= span * 0.12
            hi += span * 0.12

            def _xy(idx: int, val: float) -> QPointF:
                x = (idx / 47.0) * w + ((48 - len(pts)) / 47.0) * w
                y = h - 2.0 - ((val - lo) / (hi - lo)) * (h - 5.0)
                return QPointF(x, max(2.0, min(h - 2.0, y)))

            line_path = QPainterPath()
            first_pt = _xy(0, pts[0])
            line_path.moveTo(first_pt)
            for i in range(1, len(pts)):
                line_path.lineTo(_xy(i, pts[i]))

            fill_path = QPainterPath(line_path)
            last_pt = _xy(len(pts) - 1, pts[-1])
            fill_path.lineTo(QPointF(last_pt.x(), h))
            fill_path.lineTo(QPointF(first_pt.x(), h))
            fill_path.closeSubpath()

            col = QColor(self.accent_hex)
            grad = QLinearGradient(0, 0, 0, h)
            c_top = QColor(col)
            c_top.setAlpha(68)
            c_bot = QColor(col)
            c_bot.setAlpha(0)
            grad.setColorAt(0.0, c_top)
            grad.setColorAt(1.0, c_bot)
            p.fillPath(fill_path, QBrush(grad))

            curve_pen = QPen(col, 1.6)
            curve_pen.setCapStyle(Qt.RoundCap)
            p.setPen(curve_pen)
            p.drawPath(line_path)

    class VeyraStatusLight(QWidget):
        """Veyra ProStatusLight: glowing colored bar + right-aligned status summary."""

        def __init__(self, parent=None):
            super().__init__(parent)
            self.level = "idle"
            self.text = "Standby · Ready"
            self.setFixedHeight(22)

        def set_status(self, level: str, text: str):
            if self.level != level or self.text != text:
                self.level = level
                self.text = text
                self.setToolTip(text)
                self.update()

        def paintEvent(self, _event):
            p = QPainter(self)
            p.setRenderHint(QPainter.Antialiasing, True)
            w = float(self.width())
            h = float(self.height())
            if self.level == "ok":
                tone = QColor("#5ED4B2")
            elif self.level == "accent":
                tone = QColor("#F287A7")
            elif self.level == "warn":
                tone = QColor("#F5C84B")
            elif self.level == "err":
                tone = QColor("#FF5D5D")
            else:
                tone = QColor(255, 255, 255, 75)

            font = QFont(self.font())
            font.setPixelSize(13)
            font.setWeight(QFont.Medium)
            p.setFont(font)
            fm = p.fontMetrics()
            max_txt_w = int(w * 0.74)
            elided = fm.elidedText(self.text, Qt.ElideRight, max_txt_w)
            txt_w = fm.horizontalAdvance(elided)

            bar_w = max(24.0, w - txt_w - 12.0)
            bar_y = (h - 4.0) / 2.0
            bar_rect = QRectF(0, bar_y, bar_w, 4.0)

            p.setPen(Qt.NoPen)
            if self.level != "idle":
                glow = QColor(tone)
                glow.setAlpha(45)
                p.setBrush(glow)
                p.drawRoundedRect(QRectF(-1.5, bar_y - 2.0, bar_w + 3.0, 8.0), 4.0, 4.0)

            bar_col = QColor(tone)
            if self.level == "idle":
                bar_col.setAlpha(90)
            p.setBrush(bar_col)
            p.drawRoundedRect(bar_rect, 2.0, 2.0)

            p.setPen(tone if self.level != "idle" else QColor("#9E97B0"))
            p.drawText(
                QRectF(bar_w + 8.0, 0, w - bar_w - 8.0, h), Qt.AlignRight | Qt.AlignVCenter, elided
            )


else:

    class VeyraStatusLight:  # type: ignore[no-redef]
        """Headless stub when Qt is unavailable."""

    class VeyraPerfOrb:  # type: ignore[no-redef]
        """Headless stub when Qt is unavailable."""

    class VeyraSparkline:  # type: ignore[no-redef]
        """Headless stub when Qt is unavailable."""

    class VeyraMetricBar:  # type: ignore[no-redef]
        """Headless stub when Qt is unavailable."""


class TelemetryMixin:
    """Telemetry sampling and GC553G2 USB control methods for MainWindow."""

    def _find_drm_gpu_device(self) -> Optional[str]:
        cached = getattr(self, "_drm_device_dir", None)
        if cached is not None:
            return cached or None
        best_dir = ""
        best_vram = -1
        try:
            for entry in sorted(os.listdir("/sys/class/drm")):
                if not entry.startswith("card") or "-" in entry:
                    continue
                dev_dir = os.path.join("/sys/class/drm", entry, "device")
                busy_path = os.path.join(dev_dir, "gpu_busy_percent")
                if not os.path.isfile(busy_path):
                    continue
                vram_total = 0
                vram_path = os.path.join(dev_dir, "mem_info_vram_total")
                if os.path.isfile(vram_path):
                    try:
                        with open(vram_path, "r", encoding="utf-8") as vf:
                            vram_total = int(vf.read().strip())
                    except Exception:
                        vram_total = 0
                if vram_total > best_vram:
                    best_vram = vram_total
                    best_dir = dev_dir
        except Exception:
            pass
        self._drm_device_dir = best_dir
        return best_dir or None

    def _sample_host_metrics(self) -> Dict[str, object]:
        """Sample lightweight sysfs/procfs CPU, engine process, and GPU metrics."""
        now = time.monotonic()
        last_sample_ts = getattr(self, "_host_metrics_ts", 0.0)
        cached = getattr(self, "_host_metrics_cache", None)
        if cached is not None and (now - last_sample_ts) < 0.45:
            return cached

        cpu_pct = getattr(self, "_last_cpu_pct", 0.0)
        try:
            with open("/proc/stat", "r", encoding="utf-8") as f:
                first = f.readline()
            if first.startswith("cpu "):
                parts = [int(x) for x in first.split()[1:9]]
                total = sum(parts)
                idle = parts[3] + (parts[4] if len(parts) > 4 else 0)
                prev = getattr(self, "_prev_cpu_stat", None)
                self._prev_cpu_stat = (total, idle)
                if prev is not None:
                    dt = total - prev[0]
                    di = idle - prev[1]
                    if dt > 0:
                        cpu_pct = max(0.0, min(100.0, 100.0 * (dt - di) / dt))
                        self._last_cpu_pct = cpu_pct
        except Exception:
            pass

        eng_pid = 0
        if self.streamer.mpv_proc is not None and self.streamer.mpv_proc.poll() is None:
            eng_pid = int(self.streamer.mpv_proc.pid or 0)
        elif isinstance(getattr(self, "_remote_status", None), dict):
            eng_pid = int(self._remote_status.get("pid") or 0)

        eng_cpu_pct: Optional[float] = None
        if eng_pid > 0:
            try:
                with open(f"/proc/{eng_pid}/stat", "r", encoding="utf-8") as pf:
                    raw = pf.read()
                rpar = raw.rfind(")")
                if rpar > 0:
                    fields = raw[rpar + 2 :].split()
                    proc_ticks = int(fields[11]) + int(fields[12])
                    prev_proc = getattr(self, "_prev_proc_stat", None)
                    self._prev_proc_stat = (eng_pid, proc_ticks, now)
                    if prev_proc is not None and prev_proc[0] == eng_pid:
                        dt_s = now - prev_proc[2]
                        clk = float(os.sysconf("SC_CLK_TCK") or 100)
                        if dt_s > 0.05 and clk > 0:
                            eng_cpu_pct = max(
                                0.0, 100.0 * (proc_ticks - prev_proc[1]) / (clk * dt_s)
                            )
                            self._last_eng_cpu_pct = eng_cpu_pct
                        else:
                            eng_cpu_pct = getattr(self, "_last_eng_cpu_pct", 0.0)
            except Exception:
                self._prev_proc_stat = None
        else:
            self._prev_proc_stat = None

        gpu_pct: Optional[int] = None
        vram_used_gb: Optional[float] = None
        vram_total_gb: Optional[float] = None
        dev_dir = self._find_drm_gpu_device()
        if dev_dir:
            try:
                with open(os.path.join(dev_dir, "gpu_busy_percent"), "r", encoding="utf-8") as gf:
                    gpu_pct = int(gf.read().strip())
            except Exception:
                gpu_pct = None
            try:
                with (
                    open(os.path.join(dev_dir, "mem_info_vram_used"), "r", encoding="utf-8") as uf,
                    open(os.path.join(dev_dir, "mem_info_vram_total"), "r", encoding="utf-8") as tf,
                ):
                    u_bytes = int(uf.read().strip())
                    t_bytes = int(tf.read().strip())
                    if t_bytes > 0:
                        vram_used_gb = u_bytes / (1024.0**3)
                        vram_total_gb = t_bytes / (1024.0**3)
            except Exception:
                pass

        result = {
            "cpu_pct": cpu_pct,
            "eng_cpu_pct": eng_cpu_pct,
            "gpu_pct": gpu_pct,
            "vram_used_gb": vram_used_gb,
            "vram_total_gb": vram_total_gb,
        }
        if self.uvc_mode and gpu_pct is None and shutil.which("nvidia-smi"):
            if self._uvc_nvidia_probe is not None:
                worker, metrics = self._uvc_nvidia_probe
                if not worker.is_alive():
                    self._uvc_nvidia_probe = None
                    self._uvc_nvidia_metrics = metrics
            if self._uvc_nvidia_probe is None and now >= self._uvc_nvidia_after:
                metrics = {}
                worker = threading.Thread(
                    target=lambda result=metrics: result.update(_read_nvidia_metrics()),
                    daemon=True,
                )
                self._uvc_nvidia_probe = (worker, metrics)
                self._uvc_nvidia_after = now + 2
                worker.start()
            result.update(self._uvc_nvidia_metrics)
        self._host_metrics_ts = now
        self._host_metrics_cache = result
        return result

    def _update_uvc_telemetry(self, host):
        active = self.streamer.is_running
        live = (getattr(self, "_live", None) or {}) if active else {}
        capture_fps = live.get("capture_fps")
        filter_fps = live.get("filter_fps")
        game_fps = live.get("game_fps_estimate")
        framegen = self.streamer.uvc_framegen
        fps = filter_fps or (None if framegen else capture_fps)
        render_ms = live.get("render_ms")
        drops = live.get("vo_drops")
        device = self.streamer.vdev

        self.lbl_sig_tag.setText(
            "● LIVE" if live.get("locked") else "● WAITING" if active else "● STANDBY"
        )
        self.lbl_kv_route.setText(f"V4L2 ({device})" if device else "USB capture")
        if not live.get("locked"):
            self.lbl_kv_color.setText("—")
            self.lbl_kv_pclk.setText("USB capture")
            self.lbl_kv_audio.setText(live.get("audio", "No Audio"))

        self.lbl_fps_hero.setText(f"≈{game_fps:g}" if game_fps else f"{fps:.1f}" if fps else "—")
        self.lbl_fps_unit.setText(
            "game fps"
            if game_fps
            else "fps before LSFG"
            if framegen
            else "fps (mpv)"
            if filter_fps
            else "fps (capture)"
        )
        if fps:
            self.fps_sparkline.push_sample(
                game_fps or fps,
                target=30 if game_fps or framegen else capture_fps or 60,
                accent_hex="#7EE8C8",
            )
        else:
            self.fps_sparkline.clear_samples()
        self.lbl_drops_counter.setText(f"{drops} player drops" if drops is not None else "Drops: —")

        speed = self._gc553_settings.get("speed_mbps")
        self.bar_dma.set_metric(
            min(speed / 10000, 1.0) if speed else 0.0,
            f"{speed / 1000:g} Gbit/s" if speed else "—",
            known=bool(speed),
            tip="Negotiated USB link speed",
        )
        interval = 1000 / fps if fps else None
        self.bar_latency.set_metric()
        interval_label = f"Frame interval {interval:.1f} ms" if interval else "Frame interval —"
        self.lbl_budget_note.setText(f"{interval_label} · HDMI latency —")
        if (
            fps
            and (self._cinema_fullscreen or live.get("fullscreen"))
            and self.chk_osd.isChecked()
            and not self.chk_streamer.isChecked()
        ):
            fps_label = "before LSFG" if framegen else "playback" if filter_fps else "source"
            text = f"{fps:.1f} FPS ({fps_label})"
            if game_fps:
                text = f"Game ≈{game_fps:g} FPS"
                if capture_fps:
                    text += f"  ·  Capture {capture_fps:g} FPS"
            if render_ms:
                text += f"  ·  GPU render {render_ms:.2f} ms"
            self.streamer.show_uvc_fullscreen_stats(text)

        vram_used = host.get("vram_used_gb")
        vram_total = host.get("vram_total_gb")
        self.lbl_fg_status.setText(
            f"VRAM: {vram_used:.1f} / {vram_total:.1f} GiB"
            if vram_used is not None and vram_total
            else "VRAM: —"
        )
        self.orb_budget.set_state(
            min(capture_fps / 60, 1.0) if capture_fps else 0.0,
            f"{capture_fps:.0f}" if capture_fps else "—",
            known=bool(capture_fps),
            tip="USB source FPS reported by mpv",
        )
        gpu_pct = host.get("gpu_pct")
        self.orb_gpu.set_state(
            gpu_pct / 100 if gpu_pct is not None else 0.0,
            f"{gpu_pct}%" if gpu_pct is not None else "—",
            known=gpu_pct is not None,
        )
        cpu_pct = host.get("cpu_pct")
        self.orb_cpu.set_state(
            cpu_pct / 100 if cpu_pct is not None else 0.0,
            f"{cpu_pct:.0f}%" if cpu_pct is not None else "—",
            known=cpu_pct is not None,
        )
        if hasattr(self, "status_light"):
            self.status_light.set_status(
                "warn" if drops else "ok" if live.get("locked") else "idle",
                "USB video active"
                if live.get("locked")
                else "Waiting for USB video"
                if active
                else "USB capture in standby",
            )
        self._refresh_signal_badge()

    def _update_telemetry_cards(self, status: Optional[Dict] = None):
        """Keep the bottom visual telemetry cards and top badge updated with live metrics."""
        if not hasattr(self, "lbl_tele_pipeline") or not hasattr(self, "lbl_tele_routing"):
            return

        if status is None and isinstance(getattr(self, "_remote_status", None), dict):
            status = self._remote_status

        host = self._sample_host_metrics()
        if self.uvc_mode:
            self._update_uvc_telemetry(host)
            return
        cpu_pct = float(host.get("cpu_pct") or 0.0)
        eng_cpu_pct = host.get("eng_cpu_pct")
        gpu_pct = host.get("gpu_pct")
        vram_used = host.get("vram_used_gb")
        vram_total = host.get("vram_total_gb")

        gpu_str = f"{gpu_pct}%" if isinstance(gpu_pct, int) else "—"
        eng_str = f" (Engine {eng_cpu_pct:.1f}%)" if isinstance(eng_cpu_pct, (int, float)) else ""

        m = getattr(self.streamer, "_vfio_metrics", {}) or {}
        video = (status or {}).get("video") if isinstance(status, dict) else None
        signal_d = (status or {}).get("signal") if isinstance(status, dict) else None
        headless = (
            bool((status or {}).get("headless"))
            if isinstance(status, dict)
            else (self._launch_mode == "studio")
        )

        active_stream = bool(self.streamer.is_running or self._remote)
        fps = 0.0
        lat_ms = 0.0
        drops = 0
        out_w = 0
        out_h = 0
        underruns = int(m.get("audio_underruns") or 0)
        sdl_bytes = int(m.get("audio_sdl_bytes") or 0)

        if active_stream:
            if isinstance(video, dict):
                fps = float(video.get("fps") or 0.0)
                lat_ms = float(video.get("latency_ms") or 0.0)
                if "dropped" in video:
                    drops = int(video.get("dropped") or 0)
                else:
                    drops = int(m.get("drops") or 0)
                out_w = int(video.get("output_width") or 0)
                out_h = int(video.get("output_height") or 0)
            if fps <= 0.0:
                fps = float(m.get("fps") or 0.0)
            if lat_ms <= 0.0:
                lat_ms = float(m.get("latency_ms") or 0.0)
            if out_w <= 0 or out_h <= 0:
                out_w = int(m.get("out_w") or 0)
                out_h = int(m.get("out_h") or 0)
            if (out_w <= 0 or out_h <= 0) and isinstance(signal_d, dict):
                out_w = int(signal_d.get("width") or 0)
                out_h = int(signal_d.get("height") or 0)
            if (out_w <= 0 or out_h <= 0) and isinstance(getattr(self, "_live", None), dict):
                res_m = re.match(r"(\d+)x(\d+)", str(self._live.get("resolution") or ""))
                if res_m:
                    out_w = int(res_m.group(1))
                    out_h = int(res_m.group(2))

        dma_mb_s = (
            (out_w * out_h * 2.0 * fps) / (1024.0 * 1024.0)
            if (out_w > 0 and out_h > 0 and fps > 0.0)
            else 0.0
        )
        dma_gbps = (dma_mb_s * 8.0) / 1000.0
        fg_fps_badge = getattr(self, "_fg_fps_badge", "") or ""
        fg_output_fps = float(getattr(self, "_fg_output_fps", 0.0) or 0.0)
        fps_disp = fg_fps_badge if fg_fps_badge else f"{fps:.1f} FPS"

        target_fps = 60.0
        if fps > 80.0:
            target_fps = 120.0
        elif 20.0 <= fps <= 36.0:
            target_fps = 30.0
        budget_ms = 1000.0 / max(fps if fps > 10.0 else 60.0, 24.0)
        if hasattr(self, "lbl_budget_note"):
            self.lbl_budget_note.setText(f"Budget {budget_ms:.1f} ms / frame")

        # --- Meter 1: SIGNAL & HDMI LINK ---
        is_locked = bool(
            (isinstance(signal_d, dict) and signal_d.get("locked"))
            or (isinstance(getattr(self, "_live", None), dict) and self._live.get("locked"))
        )
        if hasattr(self, "lbl_sig_tag"):
            if active_stream and is_locked:
                self.lbl_sig_tag.setText("● LOCKED")
                _set_stylesheet_cached(
                    self.lbl_sig_tag,
                    "color: #7FD8C0; background: transparent; "
                    "border: none; padding: 0px; "
                    "font-size: 13px; font-weight: 800;",
                )
            elif active_stream:
                self.lbl_sig_tag.setText("● NO SIGNAL")
                _set_stylesheet_cached(
                    self.lbl_sig_tag,
                    "color: #E8B36B; background: transparent; "
                    "border: none; padding: 0px; "
                    "font-size: 13px; font-weight: 800;",
                )
            else:
                self.lbl_sig_tag.setText("● STANDBY")
                _set_stylesheet_cached(
                    self.lbl_sig_tag,
                    "color: #9AA0B0; background: transparent; "
                    "border: none; padding: 0px; "
                    "font-size: 13px; font-weight: 800;",
                )
        if hasattr(self, "lbl_kv_route"):
            want_v4l2 = hasattr(self, "chk_v4l2") and self.chk_v4l2.isChecked()
            want_tap = hasattr(self, "chk_audio_tap") and self.chk_audio_tap.isChecked()
            route_txt = (
                f"V4L2 ({V4L2_DEFAULT_DEVICE})" if want_v4l2 else f"SHM ({self._preload_node()})"
            )
            if want_tap:
                route_txt += " · Tap"
            self.lbl_kv_route.setText(route_txt)

        # --- Meter 2: PIPELINE & HARDWARE LOAD (VeyraMetricBars + compat labels) ---
        if active_stream and fps > 0.2:
            if headless:
                self.lbl_tele_pipeline.setText(f"Headless DMA · {fps:.1f} FPS")
            elif lat_ms > 0.0:
                self.lbl_tele_pipeline.setText(f"{lat_ms:.2f} ms Latency · {fps_disp}")
            else:
                frame_time_ms = 1000.0 / max(fps, 1.0)
                self.lbl_tele_pipeline.setText(f"~{frame_time_ms:.1f} ms Frame · {fps_disp}")
            self.lbl_tele_routing.setText(
                f"DMA: {dma_mb_s:.0f} MB/s ({dma_gbps:.2f} Gbps) · "
                f"Drops: {drops} · Underruns: {underruns}"
            )
            if hasattr(self, "bar_latency"):
                eff_lat = lat_ms if lat_ms > 0.0 else (1000.0 / max(fps, 1.0))
                lat_txt = (
                    f"{lat_ms:.2f} ms"
                    if lat_ms > 0.0
                    else ("Headless DMA" if headless else f"~{eff_lat:.1f} ms")
                )
                self.bar_latency.set_metric(
                    eff_lat / budget_ms,
                    lat_txt,
                    known=True,
                    tip=f"Capture-to-present latency vs {budget_ms:.1f} ms frame budget",
                )
            if hasattr(self, "bar_dma"):
                self.bar_dma.set_metric(
                    dma_mb_s / 1000.0,
                    f"{dma_mb_s:.0f} MB/s ({dma_gbps:.2f}G)",
                    known=True,
                    tip=f"PCIe Gen2 x4 Ring-3 DMA throughput: {dma_mb_s:.1f} MB/s ({dma_gbps:.2f} Gbps)",
                    compact_text=f"{dma_mb_s:.0f} MB/s",
                )
        else:
            self.lbl_tele_pipeline.setText("— ms Latency · 0.0 FPS")
            self.lbl_tele_routing.setText(
                f"DMA: 0 MB/s · Drops: {drops} · Audio Underruns: {underruns}"
            )
            if hasattr(self, "bar_latency"):
                self.bar_latency.set_metric(0.0, "Idle", known=False)
            if hasattr(self, "bar_dma"):
                self.bar_dma.set_metric(0.0, "0 MB/s", known=False)

        if hasattr(self, "bar_cpu"):
            cpu_bar_txt = (
                f"{cpu_pct:.1f}% (Eng {eng_cpu_pct:.1f}%)"
                if isinstance(eng_cpu_pct, (int, float))
                else f"{cpu_pct:.1f}%"
            )
            self.bar_cpu.set_metric(
                cpu_pct / 100.0,
                cpu_bar_txt,
                known=True,
                tip="Host CPU utilization (and EverLive capture engine process CPU %)",
            )

        if hasattr(self, "bar_vram"):
            if isinstance(vram_used, float) and isinstance(vram_total, float) and vram_total > 0:
                self.bar_vram.set_metric(
                    vram_used / vram_total,
                    f"{vram_used:.1f} / {vram_total:.1f} GB",
                    known=True,
                    tip=f"GPU VRAM usage: {vram_used:.2f} GiB of {vram_total:.2f} GiB",
                )
            else:
                self.bar_vram.set_metric(0.0, "N/A", known=False)

        # --- Meter 3: FRAME RATE & CADENCE (Hero FPS + Sparkline + 3 Orbs + StatusLight) ---
        if hasattr(self, "lbl_tele_cadence"):
            self.lbl_tele_cadence.setText(f"CPU: {cpu_pct:.1f}%{eng_str} · GPU: {gpu_str}")

        a_rate = int(m.get("audio_rate") or 48000)
        a_ch = int(m.get("audio_ch") or 2)
        bytes_per_ms = max(192.0, (a_rate * a_ch * 2.0) / 1000.0)

        if hasattr(self, "lbl_fg_status"):
            sub_parts = []
            if isinstance(vram_used, float) and isinstance(vram_total, float):
                sub_parts.append(f"VRAM: {vram_used:.1f} / {vram_total:.1f} GB")
            if active_stream and sdl_bytes > 0:
                audio_ms = sdl_bytes / bytes_per_ms
                sub_parts.append(f"Audio Buf: {audio_ms:.1f} ms")
            fg_summary = getattr(self, "_fg_summary", "") or ""
            if fg_summary:
                sub_parts.append(fg_summary)
            self.lbl_fg_status.setText(" · ".join(sub_parts) if sub_parts else "VRAM: —")

        if hasattr(self, "lbl_card_title") and hasattr(self, "lbl_pill"):
            pill_txt = (self.lbl_pill.text() or "Standby").lstrip("●○ ").strip()
            pci = getattr(self.streamer, "hw_info", {}).get("pci") or ""
            tip = f"Status: {pill_txt}"
            if pci:
                tip += f" · PCI {pci}"
            self.lbl_card_title.setToolTip(tip)

        if hasattr(self, "lbl_fps_hero") and hasattr(self, "fps_sparkline"):
            if active_stream and fps > 0.2:
                if fg_fps_badge and fg_output_fps > 0.0:
                    fg_mult = int(getattr(self, "_fg_mult", 2) or 2)
                    base_fps = float(getattr(self, "_fg_present_fps", 0.0) or 0.0) or fps
                    self.lbl_fps_hero.setText(f"{fg_output_fps:.0f}")
                    _set_stylesheet_cached(
                        self.lbl_fps_hero,
                        f"color: #FF9EBC; font-family: {ui_theme.MONO_STACK}; "
                        "font-size: 24px; font-weight: 800; background: transparent; border: none;",
                    )
                    if hasattr(self, "lbl_fps_unit"):
                        self.lbl_fps_unit.setText(f"fps ({fg_mult}x from {base_fps:.0f})")
                    self.fps_sparkline.push_sample(
                        fg_output_fps, target=base_fps * fg_mult, accent_hex="#FF9EBC"
                    )
                else:
                    self.lbl_fps_hero.setText(f"{fps:.1f}")
                    _set_stylesheet_cached(
                        self.lbl_fps_hero,
                        f"color: #7EE8C8; font-family: {ui_theme.MONO_STACK}; "
                        "font-size: 24px; font-weight: 800; background: transparent; border: none;",
                    )
                    if hasattr(self, "lbl_fps_unit"):
                        self.lbl_fps_unit.setText("fps")
                    self.fps_sparkline.push_sample(fps, target=target_fps, accent_hex="#7EE8C8")
            else:
                self.lbl_fps_hero.setText("0.0")
                _set_stylesheet_cached(
                    self.lbl_fps_hero,
                    f"color: #FFF6FB; font-family: {ui_theme.MONO_STACK}; "
                    "font-size: 24px; font-weight: 800; background: transparent; border: none;",
                )
                if hasattr(self, "lbl_fps_unit"):
                    self.lbl_fps_unit.setText("fps")
                self.fps_sparkline.clear_samples()

        if hasattr(self, "lbl_drops_counter"):
            self.lbl_drops_counter.setText(f"{drops} drops · {underruns} underrun")
            if drops > 0 or underruns > 0:
                _set_stylesheet_cached(
                    self.lbl_drops_counter,
                    f"color: #F5C84B; font-family: {ui_theme.MONO_STACK}; "
                    "font-size: 11px; font-weight: 700; background: transparent; border: none;",
                )
            else:
                _set_stylesheet_cached(
                    self.lbl_drops_counter,
                    f"color: #ACA5C0; font-family: {ui_theme.MONO_STACK}; "
                    "font-size: 11px; font-weight: 500; background: transparent; border: none;",
                )

        if hasattr(self, "orb_budget"):
            if active_stream and fps > 0.2 and lat_ms > 0.0:
                self.orb_budget.set_state(
                    lat_ms / budget_ms,
                    f"{lat_ms:.1f}ms",
                    known=True,
                    tip=f"Capture-to-present latency ({lat_ms:.2f} ms) vs {budget_ms:.1f} ms frame budget",
                )
            elif active_stream and fps > 0.2:
                self.orb_budget.set_state(
                    0.08, "DMA", known=True, tip="Zero-copy Ring-3 DMA active"
                )
            else:
                self.orb_budget.set_state(0.0, "—", known=False)

        if hasattr(self, "orb_gpu"):
            if isinstance(gpu_pct, int):
                self.orb_gpu.set_state(
                    gpu_pct / 100.0,
                    f"{gpu_pct}%",
                    known=True,
                    tip=f"GPU engine load: {gpu_pct}%",
                )
            else:
                self.orb_gpu.set_state(0.0, "—", known=False)

        if hasattr(self, "orb_cpu"):
            self.orb_cpu.set_state(
                cpu_pct / 100.0,
                f"{cpu_pct:.0f}%",
                known=True,
                tip=f"System CPU load: {cpu_pct:.1f}%{eng_str}",
            )

        if hasattr(self, "status_light"):
            fg_summary = getattr(self, "_fg_summary", "") or ""
            if active_stream and fps > 0.2:
                light_parts = []
                if sdl_bytes > 0:
                    audio_ms = sdl_bytes / bytes_per_ms
                    light_parts.append(f"Audio Buf {audio_ms:.1f} ms")
                else:
                    light_parts.append(f"DMA {dma_gbps:.2f} Gbps")
                if fg_summary:
                    light_parts.append(fg_summary)
                else:
                    light_parts.append("Zero-Copy Active")
                lvl = (
                    "warn" if (drops > 0 or underruns > 0) else ("accent" if fg_fps_badge else "ok")
                )
                self.status_light.set_status(lvl, " · ".join(light_parts))
            else:
                idle_txt = (
                    f"Standby · {fg_summary}" if fg_summary else "Standby · Waiting for HDMI input"
                )
                self.status_light.set_status("idle", idle_txt)

        self._refresh_signal_badge()

    def _gc553_usb_port(self) -> Optional[str]:
        return getattr(self.streamer, "hw_info", {}).get("usb_port")

    def _gc553_hdmi_label(self, status, *, last_check=False):
        timing = status.get("hdmi_timing")
        if timing:
            scan = "i" if timing["interlaced"] else "p"
            label = (
                f"HDMI input {timing['width']}×{timing['height']}{scan}"
                f" @ {timing['refresh_hz']:g} Hz"
            )
        elif status.get("hdmi_stable") is False:
            label = "No HDMI signal"
        elif status.get("at_error"):
            return "HDMI input status unavailable"
        else:
            return "HDMI input status unknown"
        return f"{label} (last check)" if last_check else label

    def _show_gc553_hdmi_status(self):
        # Reading the HDMI input detaches uvcvideo (see gc553g2_control), so
        # during playback show the last reading taken while stopped.
        label = getattr(self, "lbl_gc553_input", None)
        if label is None:
            return
        running = self.streamer.is_running
        label.setText(self._gc553_hdmi_label(self._gc553_settings, last_check=running))
        label.setToolTip(
            "The HDMI input is read only while playback is stopped (Refresh Status): "
            "the read takes the USB video away for a moment."
            if running
            else self._gc553_settings.get("at_error", "")
        )

    def _set_uvc_presets(self, modes, selected):
        presets = {}
        for mode in modes:
            if mode["format"] not in ("MJPG", "YUYV"):
                continue
            width, height = mode["width"], mode["height"]
            for fps in mode["fps"]:
                label = f"{width}x{height} @ {fps:g} FPS"
                if label not in presets or mode["format"] == ("MJPG" if fps > 60 else "YUYV"):
                    presets[label] = dict(width=width, height=height, fps=fps, fmt=mode["format"])
        self.streamer.uvc_presets = presets
        self.combo_presets.clear()
        self.combo_presets.addItem("Auto (HDMI Signal)")
        self.combo_presets.addItems(list(presets))
        if selected in presets:
            self.combo_presets.setCurrentText(selected)

    def _set_gc553_busy(self, busy: bool, status_text: Optional[str] = None) -> None:
        for attr in ("btn_gc553_refresh", "btn_gc553_144", "btn_gc553_60"):
            btn = getattr(self, attr, None)
            if btn is not None:
                btn.setEnabled(not busy)
        cancel_btn = getattr(self, "btn_gc553_cancel", None)
        if cancel_btn is not None:
            cancel_btn.setVisible(busy)
            cancel_btn.setEnabled(busy)
        if status_text and hasattr(self, "lbl_gc553_status"):
            self.lbl_gc553_status.setText(status_text)

    def _cancel_gc553_task(self) -> None:
        runner = getattr(self, "_task_runner", None)
        if isinstance(runner, TaskRunner):
            runner.cancel("gc553")

    def _apply_gc553_status_result(self, st: Dict, include_at: bool, at_skipped: bool) -> None:
        if include_at:
            self._gc553_settings = st
        else:
            st = {**self._gc553_settings, **st}
            self._gc553_settings = st

        if not self.streamer.is_running:
            selected = self.combo_presets.currentText()
            if not self.streamer.uvc_presets:
                selected = self.saved_cfg.get("preset", selected)
            self._set_uvc_presets(st.get("modes") or [], selected)

        speed = st.get("speed_mbps")
        speed_txt = f"{speed} Mbps" if speed else "USB ?"
        if not st.get("superspeed_10g"):
            speed_txt += " (10Gbps USB 3.2 Gen 2 recommended)"
        rates = st.get("mjpeg_4k_rates") or []
        rates_txt = f"4K MJPEG {rates}fps" if rates else "V4L2 ready"
        parts = [f"{st.get('video_node') or 'no video'}", speed_txt, rates_txt]

        if st.get("firmware"):
            parts.append(f"FW {st['firmware']}")
        if st.get("descriptor_index") is not None:
            usb_mode = {0: "60 Hz", 1: "120/144 Hz MJPEG"}.get(
                st["descriptor_index"], str(st["descriptor_index"])
            )
            parts.append(f"USB mode {usb_mode}")
        if at_skipped:
            parts.append("Stop playback to read HDMI/AT status")
        self._show_gc553_hdmi_status()
        if st.get("at_error"):
            at_err = str(st["at_error"])
            if "LIBUSB_ERROR_ACCESS" in at_err or "Permission" in at_err:
                parts.append(
                    "USB/HID permission denied — run 'sudo ./install.sh' to "
                    "install udev rules (07ca:2553 / 07ca:d553)"
                )
            else:
                parts.append(f"AT: {at_err}")
        self.lbl_gc553_status.setText(" · ".join(parts))
        self._apply_gc553_settings(st)

    def _refresh_gc553_status(self, include_at: bool = True):
        if not (
            self.uvc_mode and _gc553g2_control is not None and hasattr(self, "lbl_gc553_status")
        ):
            return
        # libusb AT reads temporarily detach uvcvideo: never during playback.
        at_skipped = include_at and self.streamer.is_running
        include_at = include_at and not at_skipped
        port = self._gc553_usb_port()
        runner = getattr(self, "_task_runner", None)
        if isinstance(runner, TaskRunner):
            self._set_gc553_busy(True, "Refreshing GC553G2 status…")
            runner.submit(
                "gc553",
                lambda: _gc553g2_control.query_device_status(port=port, include_at=include_at),
                on_success=lambda st: (
                    self._set_gc553_busy(False),
                    self._apply_gc553_status_result(st, include_at, at_skipped),
                ),
                on_error=lambda exc: (
                    self._set_gc553_busy(False),
                    self.lbl_gc553_status.setText(f"GC553G2 query error: {exc}"),
                ),
                on_cancel=lambda: self._set_gc553_busy(False, "GC553G2 status refresh cancelled."),
            )
            return

        try:
            st = _gc553g2_control.query_device_status(port=port, include_at=include_at)
        except Exception as exc:
            self.lbl_gc553_status.setText(f"GC553G2 query error: {exc}")
            return
        TelemetryMixin._apply_gc553_status_result(self, st, include_at, at_skipped)

    def _apply_gc553_settings(self, st):
        for combo, key in (
            (getattr(self, "combo_gc553_preset", None), st.get("hdmi_preset")),
            (getattr(self, "combo_gc553_edid", None), st.get("edid_mode")),
        ):
            if combo is not None and key:
                idx = combo.findData(key)
                if idx >= 0:
                    combo.blockSignals(True)
                    combo.setCurrentIndex(idx)
                    combo.blockSignals(False)

        for chk, key in (
            (getattr(self, "chk_gc553_hdcp", None), "hdcp_detection"),
            (getattr(self, "chk_gc553_hdr_sdr", None), "hdr_to_sdr"),
        ):
            if chk is not None and key in st:
                chk.blockSignals(True)
                chk.setChecked(bool(st[key]))
                chk.blockSignals(False)

    def _format_gc553_op_error(self, exc: Exception) -> str:
        if isinstance(exc, PermissionError):
            return "USB/HID permission denied. Run 'sudo ./install.sh' to install udev rules for 07ca:2553 / 07ca:d553."
        msg = str(exc)
        if "LIBUSB_ERROR_ACCESS" in msg:
            return "USB permission denied (LIBUSB_ERROR_ACCESS). Run 'sudo ./install.sh' for 07ca:2553 udev rules."
        return f"GC553G2 error: {msg}"

    def _run_gc553_op(self, fn, *args, on_complete=None):
        if not (self.uvc_mode and _gc553g2_control is not None):
            return None
        if self.streamer.is_running and fn is not _gc553g2_control.set_rgb_mode:
            self.lbl_gc553_status.setText(
                "Stop the stream before changing USB/AT settings (USB/AT commands temporarily detach uvcvideo)."
            )
            return None
        port = self._gc553_usb_port()
        runner = getattr(self, "_task_runner", None)
        if isinstance(runner, TaskRunner):
            self._set_gc553_busy(True, "Applying GC553G2 USB/AT setting…")

            def _on_ok(res):
                self._set_gc553_busy(False)
                self._gc553_settings.update(res)
                if on_complete is not None:
                    on_complete(res)
                self._refresh_gc553_status(include_at=False)

            def _on_err(exc):
                self._set_gc553_busy(False)
                self.lbl_gc553_status.setText(self._format_gc553_op_error(exc))
                self._apply_gc553_settings(self._gc553_settings)

            def _on_cancel():
                self._set_gc553_busy(False, "GC553G2 operation cancelled.")
                self._apply_gc553_settings(self._gc553_settings)

            runner.submit(
                "gc553",
                lambda: fn(*args, port=port),
                on_success=_on_ok,
                on_error=_on_err,
                on_cancel=_on_cancel,
            )
            return None

        try:
            res = fn(*args, port=port)
            self._gc553_settings.update(res)
            if on_complete is not None:
                on_complete(res)
            self._refresh_gc553_status(include_at=False)
            return res
        except Exception as exc:
            self.lbl_gc553_status.setText(self._format_gc553_op_error(exc))
        self._apply_gc553_settings(self._gc553_settings)
        return None

    def _apply_gc553_descriptor_result(self, index: int, res: Optional[Dict]):
        if not res:
            return
        if res.get("video_node"):
            self.streamer.vdev = res["video_node"]
        if res.get("reconnect_required"):
            label = "120/144 Hz" if index == 1 else "60 Hz default"
            self.lbl_gc553_status.setText(
                f"{label} descriptor applied — reconnect USB if formats did not refresh."
            )

    def _on_gc553_enable_high_fps(self):
        self._run_gc553_op(
            _gc553g2_control.set_descriptor_index,
            1,
            on_complete=lambda res: self._apply_gc553_descriptor_result(1, res),
        )

    def _on_gc553_restore_60hz(self):
        self._run_gc553_op(
            _gc553g2_control.set_descriptor_index,
            0,
            on_complete=lambda res: self._apply_gc553_descriptor_result(0, res),
        )

    def _on_gc553_hdmi_preset(self):
        preset = self.combo_gc553_preset.currentData()
        if preset:
            self._run_gc553_op(_gc553g2_control.set_hdmi_preset, preset)

    def _on_gc553_edid_mode(self):
        mode = self.combo_gc553_edid.currentData()
        if mode:
            self._run_gc553_op(_gc553g2_control.set_edid_mode, mode)

    def _on_gc553_hdcp(self, checked: bool):
        self._run_gc553_op(_gc553g2_control.set_hdcp_detection, bool(checked))

    def _on_gc553_hdr_to_sdr(self, checked: bool):
        self._run_gc553_op(_gc553g2_control.set_hdr_to_sdr, bool(checked))

    def _on_gc553_rgb(self):
        mode = self.combo_gc553_rgb.currentData()
        if mode:
            self._run_gc553_op(_gc553g2_control.set_rgb_mode, mode)


def _hub_debug_enabled() -> bool:
    """Return True when Hub debug diagnostics are enabled via EVERLIVE_DEBUG."""
    return os.environ.get("EVERLIVE_DEBUG", "").strip().lower() in ("1", "true", "yes")


def _watchdog_threshold_ms(default: float = 50.0) -> float:
    raw = os.environ.get("EVERLIVE_WATCHDOG_MS", "").strip()
    if not raw:
        return default
    try:
        return max(5.0, float(raw))
    except ValueError:
        return default


class MainThreadWatchdog:
    """Detect Qt main-thread stalls (>50 ms) in debug mode and report call site."""

    def __init__(self, threshold_ms: float = 50.0, poll_interval_s: float = 0.015, on_stall=None):
        self.threshold_s = max(0.005, float(threshold_ms) / 1000.0)
        self.poll_interval_s = max(0.002, float(poll_interval_s))
        self._main_tid = threading.get_ident()
        self._lock = threading.Lock()
        self._last_beat = time.monotonic()
        self._stalled = False
        self._stop_event = threading.Event()
        self._on_stall = on_stall
        self._thread: Optional[threading.Thread] = None
        self.stall_count: int = 0
        self.max_stall_ms: float = 0.0
        self.stalls: List[Tuple[float, str]] = []

    def reset_stats(self) -> None:
        with self._lock:
            self.stall_count = 0
            self.max_stall_ms = 0.0
            self.stalls.clear()
            self._last_beat = time.monotonic()
            self._stalled = False

    def summary(self) -> Dict[str, object]:
        with self._lock:
            return {
                "threshold_ms": round(self.threshold_s * 1000.0, 2),
                "stall_count": self.stall_count,
                "max_stall_ms": round(self.max_stall_ms, 2),
                "stalls": list(self.stalls),
            }

    def beat(self) -> None:
        with self._lock:
            self._last_beat = time.monotonic()
            self._stalled = False

    def _format_callsite(self) -> str:
        frame = sys._current_frames().get(self._main_tid)
        if frame is None:
            return "<unknown>"
        stack = traceback.extract_stack(frame)
        if not stack:
            return "<unknown>"
        top = stack[-1]
        return f"{os.path.basename(top.filename)}:{top.lineno} ({top.name})"

    def check_once(self, now: Optional[float] = None) -> bool:
        cur = time.monotonic() if now is None else now
        with self._lock:
            elapsed = cur - self._last_beat
            if elapsed <= self.threshold_s or self._stalled:
                return False
            self._stalled = True
            elapsed_ms = elapsed * 1000.0
            self.stall_count += 1
            if elapsed_ms > self.max_stall_ms:
                self.max_stall_ms = elapsed_ms
            callsite = self._format_callsite()
            if len(self.stalls) < 200:
                self.stalls.append((round(elapsed_ms, 2), callsite))
        if self._on_stall is not None:
            self._on_stall(elapsed_ms, callsite)
        else:
            print(
                f"[HUB-WATCHDOG] Main thread blocked for {elapsed_ms:.1f} ms at {callsite}",
                file=sys.stderr,
                flush=True,
            )
        return True

    def _run(self) -> None:
        while not self._stop_event.wait(self.poll_interval_s):
            self.check_once()

    def start(self) -> None:
        if self._thread is not None:
            return
        self._stop_event.clear()
        self.beat()
        self._thread = threading.Thread(target=self._run, name="hub-main-watchdog", daemon=True)
        self._thread.start()

    def stop(self) -> None:
        self._stop_event.set()
        t = self._thread
        if t is not None and t is not threading.current_thread():
            t.join(timeout=0.2)
        self._thread = None


def install_main_thread_watchdog(
    app, threshold_ms: Optional[float] = None
) -> Optional[MainThreadWatchdog]:
    """Attach the main-thread stall watchdog when EVERLIVE_DEBUG=1 is set."""
    if not _hub_debug_enabled() or not HAS_QT or app is None:
        return None
    eff_ms = _watchdog_threshold_ms() if threshold_ms is None else max(5.0, float(threshold_ms))
    poll_s = min(0.015, max(0.002, eff_ms / 3000.0))
    watchdog = MainThreadWatchdog(threshold_ms=eff_ms, poll_interval_s=poll_s)
    timer = QTimer(app)
    timer.setInterval(max(4, min(15, int(eff_ms // 3))))
    timer.timeout.connect(watchdog.beat)

    def _cleanup() -> None:
        timer.stop()
        watchdog.stop()

    app.aboutToQuit.connect(_cleanup)
    watchdog.start()
    timer.start()
    return watchdog
