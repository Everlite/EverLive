#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-2.0-only
"""Recording and webcam PiP control mixin for MainWindow."""

import dataclasses
import os
import re
import threading
from typing import Dict, List, Optional, Tuple

from viewer_settings import (
    AUDIO_TAP_NODE,
    CONFIG_DIR,
    HAS_QT,
    MODEL_GC570D,
    QApplication,
    QCheckBox,
    QComboBox,
    QDesktopServices,
    QDialog,
    QFileDialog,
    QFrame,
    QGridLayout,
    QGroupBox,
    QHBoxLayout,
    QLabel,
    QMessageBox,
    QPointF,
    QPushButton,
    QScrollArea,
    QSizePolicy,
    QSlider,
    QTimer,
    QUrl,
    QVBoxLayout,
    QWidget,
    Qt,
    ToggleRow,
    _ev,
    _format_rec_dir_display,
    app_integrations,
    card_display_name,
    card_profile,
    card_selection_id,
    everlive_cam,
    everlive_multi,
    everlive_recorder,
    format_tile_recording_badge,
    load_settings,
    save_settings,
    summarize_take_results,
    ui_theme,
)
from viewer_preview import TaskRunner


if HAS_QT:
    class CameraLauncherDialog(QDialog):
        """Create reversible per-app desktop shortcuts with LD_PRELOAD."""

        DIALOG_QSS = ui_theme.build_stylesheet()

        def __init__(self, profile, parent=None):
            super().__init__(parent)
            self.profile = profile
            self.library = app_integrations.find_preload_library(profile)
            self.setWindowTitle("EverLive App Camera Shortcuts")
            self.setMinimumSize(680, 460)
            self.setStyleSheet(self.DIALOG_QSS)

            root = QVBoxLayout(self)
            root.setContentsMargins(18, 16, 18, 16)
            root.setSpacing(10)

            title = QLabel("Launch apps with the EverLive camera")
            title.setStyleSheet(f"color: {ui_theme.TEXT}; font-size: 16px; font-weight: 700;")
            root.addWidget(title)

            nodes = ", ".join(profile.preload_nodes) or "no nodes"
            desc = QLabel(
                "Creates separate application-menu shortcuts that set "
                f"LD_PRELOAD for one app. Exposed nodes: {nodes}. "
                "Session-wide LD_PRELOAD is never set."
            )
            desc.setWordWrap(True)
            desc.setObjectName("fieldLabel")
            root.addWidget(desc)

            lib_label = QLabel(
                f"Library: {self.library}"
                if self.library
                else "Preload library not found. Install EverLive first."
            )
            lib_label.setObjectName("fieldLabel")
            lib_label.setWordWrap(True)
            root.addWidget(lib_label)

            self.scroll = QScrollArea()
            self.scroll.setWidgetResizable(True)
            self.scroll.setFrameShape(QFrame.NoFrame)
            self.scroll.viewport().setStyleSheet("background: transparent;")
            self.body = QWidget()
            self.body.setStyleSheet("background: transparent;")
            self.body_layout = QVBoxLayout(self.body)
            self.body_layout.setContentsMargins(0, 0, 0, 0)
            self.body_layout.setSpacing(8)
            self.scroll.setWidget(self.body)
            root.addWidget(self.scroll, 1)

            self.lbl_status = QLabel("")
            self.lbl_status.setObjectName("hintText")
            self.lbl_status.setWordWrap(True)
            root.addWidget(self.lbl_status)

            footer = QHBoxLayout()
            btn_refresh = QPushButton("Refresh")
            btn_refresh.clicked.connect(self._populate)
            footer.addWidget(btn_refresh)

            self.btn_create_all = QPushButton("Create All Shortcuts")
            self.btn_create_all.setToolTip(
                "Create an EverLive camera launcher for every supported "
                "native app. Existing shortcuts are left untouched."
            )
            self.btn_create_all.clicked.connect(self._create_all)
            self.btn_create_all.setEnabled(bool(self.library))
            footer.addWidget(self.btn_create_all)
            footer.addStretch(1)
            btn_close = QPushButton("Close")
            btn_close.clicked.connect(self.accept)
            footer.addWidget(btn_close)
            root.addLayout(footer)

            self._populate()

        def _clear(self):
            while self.body_layout.count():
                item = self.body_layout.takeAt(0)
                widget = item.widget()
                if widget is not None:
                    widget.deleteLater()

        def _populate(self):
            self._clear()
            apps = app_integrations.find_camera_apps()
            if not apps:
                empty = QLabel(
                    "No supported apps detected. Install OBS Studio, Discord, "
                    "Chrome/Chromium/Brave, Firefox or Zoom, then refresh."
                )
                empty.setWordWrap(True)
                empty.setObjectName("fieldLabel")
                self.body_layout.addWidget(empty)
                self.body_layout.addStretch(1)
                return

            for app in apps:
                row = QFrame()
                row.setObjectName("cardFrame")
                lay = QHBoxLayout(row)
                lay.setContentsMargins(10, 8, 10, 8)
                lay.setSpacing(8)

                text = QVBoxLayout()
                name = QLabel(f"{app.name}  ·  {app.badge}")
                name.setStyleSheet(f"color: {ui_theme.TEXT}; font-weight: 600;")
                text.addWidget(name)
                state = QLabel(
                    "Shortcut installed"
                    if app_integrations.launcher_exists(app)
                    else (
                        "Sandboxed — use v4l2loopback" if app.sandboxed else "No EverLive shortcut"
                    )
                )
                state.setObjectName("fieldLabel")
                text.addWidget(state)
                if (
                    "chrome" in app.desktop_id.lower()
                    or "chromium" in app.desktop_id.lower()
                    or "brave" in app.desktop_id.lower()
                ):
                    warn = QLabel(
                        "Experimental: Chromium's renderer sandbox may block the virtual camera."
                    )
                    warn.setObjectName("fieldLabel")
                    warn.setStyleSheet(f"color: {ui_theme.WARN};")
                    warn.setWordWrap(True)
                    text.addWidget(warn)
                lay.addLayout(text, 1)

                if not app.sandboxed:
                    btn_create = QPushButton(
                        "Create" if not app_integrations.launcher_exists(app) else "Recreate"
                    )
                    btn_create.clicked.connect(lambda _=False, a=app: self._create(a))
                    lay.addWidget(btn_create)

                    btn_remove = QPushButton("Remove")
                    btn_remove.setEnabled(app_integrations.launcher_exists(app))
                    btn_remove.clicked.connect(lambda _=False, a=app: self._remove(a))
                    lay.addWidget(btn_remove)

                    btn_copy = QPushButton("Copy Command")
                    btn_copy.clicked.connect(lambda _=False, a=app: self._copy(a))
                    lay.addWidget(btn_copy)
                else:
                    warn = QLabel("LD_PRELOAD cannot cross this sandbox.")
                    warn.setObjectName("fieldLabel")
                    warn.setStyleSheet(f"color: {ui_theme.WARN};")
                    lay.addWidget(warn)

                self.body_layout.addWidget(row)

            test_row = QHBoxLayout()
            test_row.addStretch(1)
            btn_test = QPushButton("Test Camera")
            btn_test.setEnabled(bool(self.library and self.profile.preload_nodes))
            btn_test.clicked.connect(self._test_camera)
            test_row.addWidget(btn_test)
            self.body_layout.addLayout(test_row)
            self.body_layout.addStretch(1)

        def _create(self, app):
            if not self.library:
                self._notify("Preload library not found.")
                return
            _ok, message = app_integrations.create_launcher(app, self.library)
            self._notify(message)
            self._populate()

        def _create_all(self):
            if not self.library:
                self._notify("Preload library not found.")
                return
            results = app_integrations.install_launchers(self.library)
            created = sum(
                1 for _app, ok, message in results if ok and message.startswith("Created")
            )
            failed = sum(1 for _app, ok, _message in results if not ok)
            if created:
                message = f"Created {created} camera shortcut(s)."
                if failed:
                    message += f" {failed} app(s) could not be configured."
                self._notify(message)
            elif failed:
                self._notify(f"No shortcuts created; {failed} app(s) could not be configured.")
            else:
                self._notify("All supported apps already have shortcuts.")
            self._populate()

        def _remove(self, app):
            _ok, message = app_integrations.remove_launcher(app)
            self._notify(message)
            self._populate()

        def _copy(self, app):
            if not self.library:
                self._notify("Preload library not found.")
                return
            QApplication.clipboard().setText(app_integrations.launch_command(app, self.library))
            self._notify("Launch command copied to the clipboard.")

        def _test_camera(self):
            if not self.library or not self.profile.preload_nodes:
                return
            node = self.profile.preload_nodes[0]
            ok, output = app_integrations.test_camera(self.library, node)
            box = QMessageBox(self)
            box.setWindowTitle("EverLive Camera Test")
            box.setIcon(QMessageBox.Information if ok else QMessageBox.Warning)
            box.setText(f"{node}: {'opened successfully' if ok else 'could not be opened'}")
            box.setDetailedText(output[:4000])
            box.exec()

        def _notify(self, message: str):
            self.lbl_status.setText(message)
            parent = self.parent()
            if parent is not None and hasattr(parent, "_set_vfio_notice"):
                try:
                    parent._set_vfio_notice("App Camera", message, seconds=5.0)
                except Exception:
                    pass



class RecorderMixin:
    """Recording and webcam PiP methods for MainWindow."""

    def _browse_recording_dir(self):
        current = (
            self.saved_cfg.get("rec_dir", "").strip()
            or everlive_recorder.default_recording_dir()
        )
        os.makedirs(current, exist_ok=True)
        chosen = QFileDialog.getExistingDirectory(
            self, "Select Recording Output Folder", current
        )
        if not chosen:
            return
        _ev("save_settings", save_settings)({"rec_dir": chosen})
        self.saved_cfg["rec_dir"] = chosen
        if hasattr(self, "edit_rec_dir"):
            self.edit_rec_dir.setText(_format_rec_dir_display(chosen))
            self.edit_rec_dir.setToolTip(chosen)

    def _open_recording_dir(self):
        folder = (
            self.saved_cfg.get("rec_dir", "").strip()
            or everlive_recorder.default_recording_dir()
        )
        os.makedirs(folder, exist_ok=True)
        QDesktopServices.openUrl(QUrl.fromLocalFile(folder))

    def _recording_geometry_and_fps(self) -> Tuple[int, int, float]:
        w, h, src_fps = 1920, 1080, 60.0
        status = (
            self._remote_status
            if isinstance(getattr(self, "_remote_status", None), dict)
            else {}
        )
        signal_d = status.get("signal") if isinstance(status.get("signal"), dict) else {}
        video_d = status.get("video") if isinstance(status.get("video"), dict) else {}
        m = getattr(self.streamer, "_vfio_metrics", {}) or {}
        live = getattr(self, "_live", None)
        if not isinstance(live, dict):
            live = {}

        if (
            int(video_d.get("output_width") or 0) >= 320
            and int(video_d.get("output_height") or 0) >= 240
        ):
            w = int(video_d["output_width"])
            h = int(video_d["output_height"])
        elif int(m.get("out_w") or 0) >= 320 and int(m.get("out_h") or 0) >= 240:
            w = int(m["out_w"])
            h = int(m["out_h"])
        elif int(signal_d.get("width") or 0) >= 320 and int(signal_d.get("height") or 0) >= 240:
            w = int(signal_d["width"])
            h = int(signal_d["height"])
        else:
            res_m = re.match(r"(\d+)x(\d+)", str(live.get("resolution") or ""))
            if res_m:
                w, h = int(res_m.group(1)), int(res_m.group(2))

        for cand in (signal_d.get("rate_hz"), video_d.get("fps"), m.get("fps")):
            try:
                val = float(cand or 0.0)
                if val >= 20.0:
                    src_fps = val
                    break
            except (TypeError, ValueError):
                pass
        else:
            fps_m = re.search(r"([0-9]+(?:\.[0-9]+)?)", str(live.get("framerate") or ""))
            if fps_m:
                val = float(fps_m.group(1))
                if val >= 20.0:
                    src_fps = val

        return w, h, src_fps

    def _ensure_cam(self):
        if getattr(self, "_cam", None) is None:
            self._cam = everlive_cam.CameraBridge(
                log_path=os.path.join(CONFIG_DIR, "webcam.log")
            )

    def _pip_settings(self) -> dict:
        """PiP settings as the Hub shows them.

        The controls are the source of truth while the Hub runs;
        settings.json only fills in values before the UI exists (it can
        be replaced behind the Hub's back, and Record must still match
        what the camera button shows).
        """
        cfg = dict(load_settings())
        btn = getattr(self, "btn_pip", None)
        if btn is not None:
            cfg["pip_enabled"] = btn.isChecked()
        for key, name in (
            ("pip_device", "combo_pip_device"),
            ("pip_mode", "combo_pip_mode"),
            ("pip_corner", "combo_pip_corner"),
            ("pip_size", "combo_pip_size"),
        ):
            combo = getattr(self, name, None)
            if combo is not None and combo.currentIndex() >= 0:
                cfg[key] = combo.currentData()
        return everlive_cam.normalize_settings(cfg)

    def on_pip_toggled(self, enabled: bool):
        enabled = bool(enabled)
        _ev("save_settings", save_settings)({"pip_enabled": enabled})
        for control in (getattr(self, "btn_pip", None), getattr(self, "chk_pip", None)):
            if control is not None and control.isChecked() != enabled:
                control.blockSignals(True)
                control.setChecked(enabled)
                control.blockSignals(False)
        if enabled:
            if self._launch_mode is not None:
                self._webcam_start()
        else:
            self._webcam_stop()

    def _pip_setting_changed(self, values: dict, restart: bool = False):
        _ev("save_settings", save_settings)(values)
        if "pip_device" in values:
            self._refresh_camera_controls()
        if restart and self._cam.running:
            self._cam.stop()
            self._webcam_start()
        else:
            self._position_pip()

    def _webcam_start(self):
        cfg = self._pip_settings()
        if not cfg["pip_enabled"] or self._launch_mode is None:
            return
        if not self._cam.start(str(cfg["pip_device"]), str(cfg["pip_mode"])):
            self._set_vfio_notice("Webcam Unavailable", self._cam.last_error, seconds=6.0)
            return
        self._cam_timer.start()
        self._webcam_update_preview()

    def _webcam_stop(self):
        cam = getattr(self, "_cam", None)
        if cam is None:
            return
        self._cam_timer.stop()
        if getattr(self, "pip_host", None) is not None:
            self.pip_host.detach()
            self.pip_host.hide()
        cam.stop()

    def _webcam_tick(self):
        if not self._cam.running:
            # The camera was unplugged or the bridge failed.
            self._webcam_stop()
            self._set_vfio_notice(
                "Webcam Stopped",
                f"The webcam bridge exited; see {self._cam.log_path}.",
                seconds=6.0,
            )
            return
        self._webcam_update_preview()

    def _webcam_update_preview(self):
        host = getattr(self, "pip_host", None)
        if host is None:
            return
        if not (self._cam.running and self._is_embedded_gaming_active()):
            host.detach()
            self._cam.stop_preview()
            host.hide()
            return
        self._position_pip()
        host.show()
        host.raise_()
        if not self._cam.preview_running:
            pw, ph = everlive_cam.PREVIEW_SIZE
            cfg = self._pip_settings()
            _mw, _mh, mfps = everlive_cam.parse_mode(str(cfg.get("pip_mode", "")))
            if self._cam.start_preview(pw, ph, fps=mfps):
                host.attach(self._cam.preview.stdout, pw, ph)
            else:
                host.hide()
                if self._cam.last_error:
                    self._set_vfio_notice("Webcam Preview", self._cam.last_error, seconds=6.0)

    def _position_pip(self):
        host = getattr(self, "pip_host", None)
        if host is None or not hasattr(self, "video_host"):
            return
        area = self.video_host.geometry()
        if area.width() < 32 or area.height() < 32:
            return
        # The engine letterboxes the picture to 16:9 inside video_host.
        pic_w = min(area.width(), int(area.height() * 16 / 9))
        pic_h = min(area.height(), int(pic_w * 9 / 16))
        pic_x = area.x() + (area.width() - pic_w) // 2
        pic_y = area.y() + (area.height() - pic_h) // 2
        cfg = self._pip_settings()
        x, y, w, h = everlive_recorder.pip_geometry(
            everlive_recorder.PipOverlay(
                corner=str(cfg["pip_corner"]), size_pct=int(cfg["pip_size"])
            ),
            pic_w,
            pic_h,
        )
        host.setGeometry(pic_x + x, pic_y + y, w, h)
        if host.isVisible():
            host.raise_()

    def _webcam_recording_overlay(self, plan):
        """The PiP for the main recording, or None when it is off."""
        if not (self._cam.running and self._pip_settings()["pip_enabled"]):
            return None
        pip = everlive_cam.pip_overlay(self._pip_settings(), self._cam.preload_library)
        if plan.source == "window" and self.pip_host.isVisible():
            # The window grab already holds the (smaller, scaled)
            # preview; draw the full-quality camera exactly over it.
            ratio = self.video_host.devicePixelRatioF() or 1.0
            local = self.pip_host.geometry().translated(
                -self.video_host.x(), -self.video_host.y()
            )
            pip = dataclasses.replace(
                pip,
                rect=(
                    int(local.x() * ratio),
                    int(local.y() * ratio),
                    int(local.width() * ratio) & ~1,
                    int(local.height() * ratio) & ~1,
                ),
            )
        return pip

    def _on_camera_control_changed(self, ctrl_name: str, value: int):
        dev = self.combo_pip_device.currentData() or ""
        everlive_cam.set_camera_control(dev, ctrl_name, value)
        widgets = getattr(self, "_cam_ctrl_widgets", {})
        if ctrl_name == "auto_exposure" and "exposure_time_absolute" in widgets:
            widgets["exposure_time_absolute"].setEnabled(value == 1)
        elif ctrl_name == "white_balance_automatic" and "white_balance_temperature" in widgets:
            widgets["white_balance_temperature"].setEnabled(not bool(value))
        elif (
            ctrl_name in ("focus_automatic_continuous", "focus_auto")
            and "focus_absolute" in widgets
        ):
            widgets["focus_absolute"].setEnabled(not bool(value))

    def _reset_camera_controls(self):
        dev = self.combo_pip_device.currentData() or ""
        if everlive_cam.reset_camera_controls(dev):
            self._set_vfio_notice(
                "Camera Controls", "Reset camera hardware controls to defaults.", seconds=4.0
            )
        self._refresh_camera_controls()

    def _refresh_camera_controls(self):
        if not hasattr(self, "_cam_ctrl_layout"):
            return
        while self._cam_ctrl_layout.count():
            item = self._cam_ctrl_layout.takeAt(0)
            w = item.widget()
            if w:
                w.deleteLater()
        self._cam_ctrl_widgets.clear()

        dev = self.combo_pip_device.currentData() or ""
        ctrls = everlive_cam.query_camera_controls(dev)
        if not ctrls:
            lbl = QLabel(
                "No hardware V4L2 controls available for this camera (or camera disconnected)."
            )
            lbl.setObjectName("hintText")
            lbl.setWordWrap(True)
            self._cam_ctrl_layout.addWidget(lbl, 0, 0, 1, 2)
            self.btn_cam_reset.setEnabled(False)
            return

        self.btn_cam_reset.setEnabled(True)

        def _shrink(cb):
            cb.setSizeAdjustPolicy(QComboBox.AdjustToMinimumContentsLengthWithIcon)
            cb.setMinimumContentsLength(8)
            cb.setSizePolicy(QSizePolicy.Ignored, QSizePolicy.Fixed)
            cb.setMinimumWidth(0)
            return cb

        def _slider_row(name: str, title: str, info: dict):
            w = QWidget()
            lay = QVBoxLayout(w)
            lay.setContentsMargins(0, 0, 0, 0)
            lay.setSpacing(2)
            h = QHBoxLayout()
            h.setContentsMargins(0, 0, 0, 0)
            lbl_title = QLabel(title)
            lbl_title.setObjectName("fieldLabel")
            lbl_val = QLabel(str(info.get("value", 0)))
            lbl_val.setObjectName("numericValue")
            h.addWidget(lbl_title, 1)
            h.addWidget(lbl_val, 0)
            lay.addLayout(h)

            slider = QSlider(Qt.Horizontal)
            slider.setRange(int(info.get("min", 0)), int(info.get("max", 100)))
            slider.setSingleStep(max(1, int(info.get("step", 1))))
            slider.setValue(int(info.get("value", 0)))
            slider.valueChanged.connect(lambda v, lv=lbl_val: lv.setText(str(v)))
            slider.sliderReleased.connect(
                lambda n=name, s=slider: self._on_camera_control_changed(n, s.value())
            )
            lay.addWidget(slider)
            self._cam_ctrl_widgets[name] = slider
            return w

        def _field_box(text: str, control: QWidget):
            box = QWidget()
            lay = QVBoxLayout(box)
            lay.setContentsMargins(0, 0, 0, 0)
            lay.setSpacing(4)
            lbl = QLabel(text)
            lbl.setObjectName("fieldLabel")
            lay.addWidget(lbl)
            lay.addWidget(control)
            return box

        def _camera_toggle(text: str, checked: bool, on_toggle, tooltip: str = ""):
            """Wrap a dynamic camera checkbox in a Hub ToggleRow."""
            row = ToggleRow(text, "", self._cam_ctrl_container)
            chk = QCheckBox(row)
            chk.setChecked(bool(checked))
            if tooltip:
                chk.setToolTip(tooltip)
            chk.toggled.connect(on_toggle)
            chk.hide()
            row.bind(chk)
            return row

        row = 0

        # 1. Exposure & Lighting
        exp_group = QGroupBox("EXPOSURE && LIGHTING")
        exp_group.setObjectName("cameraGroup")
        exp_lay = QGridLayout(exp_group)
        exp_lay.setContentsMargins(8, 10, 8, 8)
        exp_lay.setSpacing(8)
        exp_row = 0

        if "auto_exposure" in ctrls:
            info = ctrls["auto_exposure"]
            cb = _shrink(QComboBox())
            menu = info.get("menu", {})
            for k, v in menu.items():
                cb.addItem(v, k)
            if not menu:
                cb.addItem("Manual", 1)
                cb.addItem("Auto", 3)
            idx = cb.findData(info.get("value", 3))
            if idx >= 0:
                cb.setCurrentIndex(idx)
            cb.currentIndexChanged.connect(
                lambda *_, c=cb: self._on_camera_control_changed(
                    "auto_exposure", c.currentData()
                )
            )
            exp_lay.addWidget(_field_box("Exposure Mode", cb), exp_row, 0, 1, 2)
            exp_row += 1

        if "exposure_time_absolute" in ctrls:
            exp_lay.addWidget(
                _slider_row(
                    "exposure_time_absolute",
                    "Shutter Speed / Exposure",
                    ctrls["exposure_time_absolute"],
                ),
                exp_row,
                0,
                1,
                2,
            )
            auto_val = ctrls.get("auto_exposure", {}).get("value", 3)
            if "exposure_time_absolute" in self._cam_ctrl_widgets:
                self._cam_ctrl_widgets["exposure_time_absolute"].setEnabled(auto_val == 1)
            exp_row += 1

        if "exposure_dynamic_framerate" in ctrls:
            info = ctrls["exposure_dynamic_framerate"]
            chk_dyn = _camera_toggle(
                "Dynamic Framerate in Low Light",
                bool(info.get("value", 1)),
                lambda checked: self._on_camera_control_changed(
                    "exposure_dynamic_framerate", int(checked)
                ),
                "When disabled, camera maintains full target FPS even in "
                "dimmer light (lower latency)",
            )
            exp_lay.addWidget(chk_dyn, exp_row, 0, 1, 2)
            exp_row += 1

        if "gain" in ctrls:
            exp_lay.addWidget(_slider_row("gain", "Sensor Gain", ctrls["gain"]), exp_row, 0)
        if "power_line_frequency" in ctrls:
            info = ctrls["power_line_frequency"]
            cb_flk = _shrink(QComboBox())
            menu = info.get("menu", {})
            for k, v in menu.items():
                cb_flk.addItem(v, k)
            if not menu:
                cb_flk.addItem("Disabled", 0)
                cb_flk.addItem("50 Hz", 1)
                cb_flk.addItem("60 Hz", 2)
            idx = cb_flk.findData(info.get("value", 2))
            if idx >= 0:
                cb_flk.setCurrentIndex(idx)
            cb_flk.currentIndexChanged.connect(
                lambda *_, c=cb_flk: self._on_camera_control_changed(
                    "power_line_frequency", c.currentData()
                )
            )
            exp_lay.addWidget(_field_box("Anti-Flicker", cb_flk), exp_row, 1)
        exp_row += 1

        self._cam_ctrl_layout.addWidget(exp_group, row, 0, 1, 2)
        row += 1

        # 2. Focus & Framing Group
        if any(
            k in ctrls
            for k in (
                "focus_automatic_continuous",
                "focus_auto",
                "focus_absolute",
                "zoom_absolute",
                "pan_absolute",
                "tilt_absolute",
            )
        ):
            foc_group = QGroupBox("FOCUS && FRAMING")
            foc_group.setObjectName("cameraGroup")
            foc_lay = QGridLayout(foc_group)
            foc_lay.setContentsMargins(8, 10, 8, 8)
            foc_lay.setSpacing(8)
            foc_row = 0

            af_key = (
                "focus_automatic_continuous"
                if "focus_automatic_continuous" in ctrls
                else "focus_auto"
                if "focus_auto" in ctrls
                else None
            )
            if af_key:
                chk_af = _camera_toggle(
                    "Continuous Auto Focus",
                    bool(ctrls[af_key].get("value", 1)),
                    lambda checked, k=af_key: self._on_camera_control_changed(k, int(checked)),
                )
                foc_lay.addWidget(chk_af, foc_row, 0, 1, 2)
                foc_row += 1

            if "focus_absolute" in ctrls:
                foc_lay.addWidget(
                    _slider_row("focus_absolute", "Manual Focus", ctrls["focus_absolute"]),
                    foc_row,
                    0,
                    1,
                    2,
                )
                if af_key and "focus_absolute" in self._cam_ctrl_widgets:
                    self._cam_ctrl_widgets["focus_absolute"].setEnabled(
                        not bool(ctrls[af_key].get("value", 1))
                    )
                foc_row += 1

            if "zoom_absolute" in ctrls:
                foc_lay.addWidget(
                    _slider_row("zoom_absolute", "Digital Zoom", ctrls["zoom_absolute"]),
                    foc_row,
                    0,
                    1,
                    2,
                )
                foc_row += 1

            if "pan_absolute" in ctrls and "tilt_absolute" in ctrls:
                foc_lay.addWidget(
                    _slider_row("pan_absolute", "Pan", ctrls["pan_absolute"]), foc_row, 0
                )
                foc_lay.addWidget(
                    _slider_row("tilt_absolute", "Tilt", ctrls["tilt_absolute"]), foc_row, 1
                )
                foc_row += 1

            self._cam_ctrl_layout.addWidget(foc_group, row, 0, 1, 2)
            row += 1

        # 3. Image & Color Quality
        col_group = QGroupBox("COLOR && IMAGE QUALITY")
        col_group.setObjectName("cameraGroup")
        col_lay = QGridLayout(col_group)
        col_lay.setContentsMargins(8, 10, 8, 8)
        col_lay.setSpacing(8)
        col_row = 0

        if "white_balance_automatic" in ctrls:
            chk_wb = _camera_toggle(
                "Auto White Balance",
                bool(ctrls["white_balance_automatic"].get("value", 1)),
                lambda checked: self._on_camera_control_changed(
                    "white_balance_automatic", int(checked)
                ),
            )
            col_lay.addWidget(chk_wb, col_row, 0, 1, 2)
            col_row += 1

        if "white_balance_temperature" in ctrls:
            col_lay.addWidget(
                _slider_row(
                    "white_balance_temperature",
                    "Color Temperature (Kelvin)",
                    ctrls["white_balance_temperature"],
                ),
                col_row,
                0,
                1,
                2,
            )
            if (
                "white_balance_automatic" in ctrls
                and "white_balance_temperature" in self._cam_ctrl_widgets
            ):
                self._cam_ctrl_widgets["white_balance_temperature"].setEnabled(
                    not bool(ctrls["white_balance_automatic"].get("value", 1))
                )
            col_row += 1

        if "brightness" in ctrls:
            col_lay.addWidget(
                _slider_row("brightness", "Brightness", ctrls["brightness"]), col_row, 0
            )
        if "contrast" in ctrls:
            col_lay.addWidget(
                _slider_row("contrast", "Contrast", ctrls["contrast"]), col_row, 1
            )
        col_row += 1

        if "saturation" in ctrls:
            col_lay.addWidget(
                _slider_row("saturation", "Saturation", ctrls["saturation"]), col_row, 0
            )
        if "sharpness" in ctrls:
            col_lay.addWidget(
                _slider_row("sharpness", "Sharpness", ctrls["sharpness"]), col_row, 1
            )
        col_row += 1

        if "backlight_compensation" in ctrls:
            col_lay.addWidget(
                _slider_row(
                    "backlight_compensation",
                    "Backlight Compensation",
                    ctrls["backlight_compensation"],
                ),
                col_row,
                0,
                1,
                2,
            )
            col_row += 1

        self._cam_ctrl_layout.addWidget(col_group, row, 0, 1, 2)
        row += 1

    def _multiview_recording_settings(self):
        def _combo(name, default):
            combo = getattr(self, name, None)
            return (combo.currentData() if combo is not None else None) or default

        self._mv_runner.configure_recording(
            rec_dir=(
                self.saved_cfg.get("rec_dir", "").strip()
                or everlive_recorder.default_recording_dir()
            ),
            encoder=_combo("combo_rec_encoder", "auto"),
            quality=_combo("combo_rec_quality", "high"),
            container=_combo("combo_rec_format", "mkv"),
        )

    def _is_any_recording(self) -> bool:
        primary = bool(getattr(self, "recorder", None) and self.recorder.is_recording)
        mv = getattr(self, "_mv_runner", None)
        secondary = bool(mv is not None and mv.is_recording)
        return primary or secondary

    def _collect_recording_entries(self) -> List[Dict[str, object]]:
        """Unified per-card recording progress & error entries."""
        entries: List[Dict[str, object]] = []
        hw = getattr(self.streamer, "hw_info", {}) or {}
        primary_label = card_display_name(hw)
        primary_rec = getattr(self, "recorder", None)
        primary_active = bool(primary_rec and primary_rec.is_recording)
        primary_err = str(getattr(self, "_primary_rec_error", "") or "").strip()
        if primary_active or primary_err or getattr(self, "_mv_runner", None) is not None:
            plan = primary_rec.current_plan if primary_rec else None
            entries.append(
                {
                    "label": primary_label,
                    "pci": str(hw.get("pci") or ""),
                    "active": primary_active,
                    "elapsed": primary_rec.format_elapsed() if primary_active else "",
                    "size": primary_rec.format_size() if primary_active else "",
                    "error": primary_err,
                    "output_path": plan.output_path if plan is not None else "",
                }
            )
        mv = getattr(self, "_mv_runner", None)
        if mv is not None:
            entries.extend(mv.recording_progress())
        return entries

    def _active_recording_labels(self) -> List[str]:
        labels: List[str] = []
        for entry in self._collect_recording_entries():
            if entry.get("active"):
                lbl = str(entry.get("label") or "Card")
                elapsed = str(entry.get("elapsed") or "00:00")
                labels.append(f"{lbl} ({elapsed})")
        return labels

    def _sync_mv_tiles_recording(self):
        mv = getattr(self, "_mv_runner", None)
        tiles = getattr(self, "_mv_tiles", None)
        if mv is None or not tiles:
            return
        by_pci: Dict[str, List[Dict[str, object]]] = {}
        for item in mv.recording_progress():
            by_pci.setdefault(str(item.get("pci") or ""), []).append(item)
        for sess in mv.sessions:
            pci = str(sess.card.get("pci") or "")
            tile = tiles.get(pci)
            if tile is None:
                continue
            rec_badge, rec_err = format_tile_recording_badge(by_pci.get(pci, ()))
            tile.set_tile_state(
                input_text=tile.lbl_input.text(),
                rec_text=rec_badge,
                error_text=rec_err or sess.last_error,
            )

    def _sync_recording_ui(self):
        primary_active = bool(getattr(self, "recorder", None) and self.recorder.is_recording)
        active = self._is_any_recording()
        plan = self.recorder.current_plan if primary_active else None
        mv = getattr(self, "_mv_runner", None)
        entries = self._collect_recording_entries()
        active_entries = [e for e in entries if e.get("active")]
        failed_entries = [e for e in entries if e.get("error")]
        active_count = len(active_entries)
        total_count = len(entries)
        is_multi = mv is not None or total_count > 1

        if getattr(self, "_osd_recording_state", None) != primary_active:
            self._osd_recording_state = primary_active
            ipc = getattr(self, "_ipc", None)
            if ipc is not None and ipc.connected:
                ipc.set_recording(primary_active)

        if hasattr(self, "btn_record"):
            self.btn_record.set_icon(
                "stop" if active else "record",
                color=ui_theme.ON_ACCENT if active else ui_theme.DANGER,
            )
            if active and is_multi:
                take_txt = (
                    f" · Take {self._active_take_stamp}"
                    if getattr(self, "_active_take_stamp", "")
                    else ""
                )
                self.btn_record.setToolTip(
                    f"Stop All Recordings ({active_count}/{total_count} active{take_txt})"
                )
            elif active:
                self.btn_record.setToolTip("Stop Video Recording (Ctrl+R)")
            elif is_multi:
                self.btn_record.setToolTip("Start Recording All Cards (Ctrl+R)")
            else:
                self.btn_record.setToolTip("Start Video Recording (Ctrl+R)")
            if bool(self.btn_record.property("recording")) != active:
                self.btn_record.setProperty("recording", active)
                self.btn_record.style().unpolish(self.btn_record)
                self.btn_record.style().polish(self.btn_record)

        if hasattr(self, "chip_bar_record"):
            self.chip_bar_record.setVisible(active)
            if active:
                elapsed = str(
                    (active_entries[0].get("elapsed") if active_entries else "") or "00:00"
                )
                if is_multi:
                    if failed_entries:
                        chip_txt = (
                            f"REC {active_count}/{total_count}"
                            f" ({len(failed_entries)} failed) · {elapsed}"
                        )
                        chip_tone = "warn"
                    else:
                        chip_txt = f"REC {active_count}/{total_count} · {elapsed}"
                        chip_tone = "danger"
                else:
                    chip_txt = f"REC {elapsed}"
                    chip_tone = "danger"
                if (
                    self.chip_bar_record.state_text() != chip_txt
                    or self.chip_bar_record.tone() != chip_tone
                ):
                    self.chip_bar_record.set_state(chip_txt, chip_tone)
                tip_lines = []
                if getattr(self, "_active_take_stamp", ""):
                    tip_lines.append(f"Take: {self._active_take_stamp}")
                for ent in entries:
                    if ent.get("active"):
                        sz = f" · {ent['size']}" if ent.get("size") else ""
                        tip_lines.append(f"● {ent['label']}: {ent.get('elapsed', '00:00')}{sz}")
                    elif ent.get("error"):
                        tip_lines.append(f"⚠ {ent['label']}: {ent['error']}")
                if tip_lines:
                    self.chip_bar_record.setToolTip("\n".join(tip_lines))

        if hasattr(self, "btn_stop_all_rec"):
            self.btn_stop_all_rec.setVisible(active and is_multi)
            if active and is_multi:
                self.btn_stop_all_rec.setText(f"Stop All ({active_count})")

        if hasattr(self, "lbl_rec_status"):
            if active and is_multi:
                if failed_entries:
                    self.lbl_rec_status.setText(
                        f"● {active_count}/{total_count} active · {len(failed_entries)} failed"
                    )
                    self.lbl_rec_status.setStyleSheet(
                        f"color: {ui_theme.WARN}; font-weight: 700;"
                    )
                else:
                    elapsed = str(
                        (active_entries[0].get("elapsed") if active_entries else "") or "00:00"
                    )
                    self.lbl_rec_status.setText(
                        f"● {active_count}/{total_count} cards · {elapsed}"
                    )
                    self.lbl_rec_status.setStyleSheet("color: #FF6B7A; font-weight: 700;")
            elif primary_active and plan is not None:
                self.lbl_rec_status.setText(
                    f"● {self.recorder.format_elapsed()} · {plan.fps} fps"
                )
                self.lbl_rec_status.setStyleSheet("color: #FF6B7A; font-weight: 700;")
            elif failed_entries:
                self.lbl_rec_status.setText(f"⚠ {len(failed_entries)} failed")
                self.lbl_rec_status.setStyleSheet(
                    f"color: {ui_theme.DANGER}; font-weight: 700;"
                )
            else:
                self.lbl_rec_status.setText("Standby")
                self.lbl_rec_status.setStyleSheet("")

        if hasattr(self, "rec_progress_frame"):
            show_prog = is_multi and (active or bool(failed_entries))
            self.rec_progress_frame.setVisible(show_prog)
            if show_prog:
                stamp = getattr(self, "_active_take_stamp", "")
                self.lbl_rec_take.setText(f"Take {stamp}" if stamp else "Multi-card take")
                lines = []
                for ent in entries:
                    lbl = str(ent.get("label") or "Card")
                    if ent.get("active"):
                        sz = f" · {ent['size']}" if ent.get("size") else ""
                        lines.append(f"● {lbl}: {ent.get('elapsed', '00:00')}{sz}")
                    elif ent.get("error"):
                        lines.append(f"⚠ {lbl}: {ent['error']}")
                    else:
                        lines.append(f"○ {lbl}: Idle")
                self.lbl_rec_cards.setText("\n".join(lines))
                self.btn_rec_stop_all.setVisible(active)

        for attr in (
            "combo_rec_fps",
            "combo_rec_source",
            "combo_rec_encoder",
            "combo_rec_audio",
            "combo_rec_format",
            "combo_rec_quality",
        ):
            w = getattr(self, attr, None)
            if w is not None:
                w.setEnabled(not active)

    def _poll_recording_state(self):
        if not hasattr(self, "recorder"):
            return
        changed = False
        if self.recorder.is_recording or self._rec_was_active:
            alive = self.recorder.poll()
            if not alive and self._rec_was_active:
                self._rec_was_active = False
                changed = True
                hw = getattr(self.streamer, "hw_info", {}) or {}
                sel_id = card_selection_id(hw)
                if self.recorder.last_error:
                    self._primary_rec_error = self.recorder.last_error
                    if sel_id:
                        self._card_errors[sel_id] = self.recorder.last_error
                    if self._is_any_recording():
                        self._set_vfio_notice(
                            "Partial Recording Failure",
                            f"{card_display_name(hw)}: {self.recorder.last_error} · "
                            "other card(s) still recording.",
                            seconds=8.0,
                        )
                    else:
                        self._set_vfio_notice(
                            "Recording Error", self.recorder.last_error, seconds=8.0
                        )
                elif not self._is_any_recording():
                    self._set_vfio_notice(
                        "Recording Stopped", "Capture writer exited cleanly.", seconds=5.0
                    )
            else:
                changed = True

        mv = getattr(self, "_mv_runner", None)
        if mv is not None:
            for item in mv.recording_progress():
                key = f"{item.get('pci')}:{item.get('input_index')}"
                err = str(item.get("error") or "").strip()
                if err and self._mv_seen_rec_errors.get(key) != err:
                    self._mv_seen_rec_errors[key] = err
                    changed = True
                    still = self._active_recording_labels()
                    suffix = (
                        f" · {len(still)} still recording."
                        if still
                        else " · all recordings stopped."
                    )
                    self._set_vfio_notice(
                        "Partial Recording Failure" if still else "Recording Error",
                        f"{item.get('label')}: {err}{suffix}",
                        seconds=8.0,
                    )

        if changed or self._is_any_recording():
            self._sync_recording_ui()
            if getattr(self, "_mv_tiles", None):
                self._refresh_primary_tile_bar()
                self._sync_mv_tiles_recording()
            self._refresh_card_switcher()

    def toggle_recording(self):
        if self._is_any_recording():
            self.stop_recording()
        else:
            self.start_recording()

    def _set_record_checking_ui(self, checking: bool) -> None:
        btn = getattr(self, "btn_record", None)
        if btn is not None:
            btn.setEnabled(not checking)
            if checking:
                btn.setToolTip("Checking available video encoder…")
            else:
                self._sync_recording_ui()

    def start_recording(self, _resolved_encoder: Optional[str] = None) -> bool:
        if self._is_any_recording():
            return True
        mv = getattr(self, "_mv_runner", None)
        mv_has_alive = bool(mv is not None and any(s.alive for s in mv.sessions))
        shm_alive = card_profile.any_framestore_shm_exists()
        primary_ready = (not self.vfio_mode) or bool(
            self.streamer.is_running
            or self._remote
            or self._background_service_active
            or shm_alive
        )
        if not primary_ready and not mv_has_alive:
            self._set_vfio_notice(
                "Capture Inactive",
                "Start Gaming or Studio first before recording.",
                seconds=5.0,
            )
            return False

        enc_setting = (
            self.combo_rec_encoder.currentData()
            if hasattr(self, "combo_rec_encoder")
            else "auto"
        )
        runner = getattr(self, "_task_runner", None)
        probe_may_block = getattr(
            everlive_recorder.resolve_encoder, "__module__", ""
        ) == "everlive_recorder" and not everlive_recorder.is_encoder_probe_cached(enc_setting)
        if (
            primary_ready
            and _resolved_encoder is None
            and isinstance(runner, TaskRunner)
            and probe_may_block
        ):
            if runner.is_running("encoder_probe"):
                return False
            self._set_record_checking_ui(True)
            self._set_vfio_notice(
                "Checking Encoder",
                "Checking available video encoder…",
                seconds=4.0,
            )
            runner.submit(
                "encoder_probe",
                lambda: everlive_recorder.warm_probe_cache(enc_setting),
                on_success=lambda info: (
                    self._set_record_checking_ui(False),
                    self.start_recording(
                        _resolved_encoder=str((info or {}).get("encoder") or "libx264")
                    ),
                ),
                on_error=lambda exc: (
                    self._set_record_checking_ui(False),
                    self._set_vfio_notice(
                        "Recording Failed", f"Encoder probe failed: {exc}", seconds=6.0
                    ),
                ),
                on_cancel=lambda: self._set_record_checking_ui(False),
            )
            return False

        stamp = everlive_multi.take_stamp()
        self._active_take_stamp = stamp
        self._primary_rec_error = ""
        self._mv_seen_rec_errors.clear()

        hw = getattr(self.streamer, "hw_info", {}) or {}
        primary_id = card_selection_id(hw)
        primary_label = card_display_name(hw)
        if primary_id:
            self._card_errors.pop(primary_id, None)

        entries: List[Dict[str, object]] = []
        plan = None
        ok_primary = False
        msg_primary = ""

        if primary_ready:
            w, h, src_fps = self._recording_geometry_and_fps()
            fg_cfg = self._framegen_config()
            win_id = self._get_video_host_winid() if self._is_embedded_gaming_active() else None
            win_rect = None
            if win_id is not None and hasattr(self, "video_host"):
                try:
                    tl = self.video_host.mapToGlobal(QPointF(0, 0).toPoint())
                    sz = self.video_host.size()
                    dpr = float(self.video_host.devicePixelRatioF() or 1.0)
                    win_rect = (
                        int(round(tl.x() * dpr)),
                        int(round(tl.y() * dpr)),
                        max(2, int(round(sz.width() * dpr)) & ~1),
                        max(2, int(round(sz.height() * dpr)) & ~1),
                    )
                except Exception:
                    win_rect = None
            preload_lib = (
                app_integrations.find_preload_library(self.card_profile)
                if self.vfio_mode
                else None
            )
            duo_inp = (
                self.combo_duo_input.currentData()
                if hasattr(self, "combo_duo_input")
                else self.saved_cfg.get("duo_input", 0)
            )
            rec_audio = (
                self.combo_rec_audio.currentData()
                if hasattr(self, "combo_rec_audio")
                else self.saved_cfg.get("rec_audio", "everlive")
            )
            audio_tap_active = bool(
                self.vfio_mode
                and hasattr(self, "chk_audio_tap")
                and self.chk_audio_tap.isChecked()
            )
            audio_mode = rec_audio or "everlive"
            audio_source = everlive_recorder.resolve_pulse_monitor(
                audio_tap_active=audio_tap_active,
                audio_tap_node=AUDIO_TAP_NODE,
                audio_mode=audio_mode,
                model=self.model,
                duo_input=int(duo_inp or 0),
                ensure_links=False,
            )
            if audio_mode == "everlive" and not audio_tap_active and self.model != MODEL_GC570D:
                threading.Thread(
                    target=everlive_recorder.ensure_isolated_audio_links,
                    args=(AUDIO_TAP_NODE,),
                    name="hub-rec-audio-links",
                    daemon=True,
                ).start()
            out_dir = (
                self.saved_cfg.get("rec_dir", "").strip()
                or everlive_recorder.default_recording_dir()
            )
            v4l2_dev = None if self.vfio_mode else getattr(self.streamer, "vdev", None)

            plan_args = dict(
                output_dir=out_dir,
                model=self.model,
                duo_input=int(duo_inp or 0),
                vfio_mode=self.vfio_mode,
                v4l2_device=v4l2_dev,
                preload_library=preload_lib,
                width=w,
                height=h,
                source_fps=src_fps,
                fps_setting=(
                    self.combo_rec_fps.currentData()
                    if hasattr(self, "combo_rec_fps")
                    else "auto"
                ),
                source_setting=(
                    self.combo_rec_source.currentData()
                    if hasattr(self, "combo_rec_source")
                    else "auto"
                ),
                framegen_mode=fg_cfg.get("framegen_mode", "off"),
                fg_multiplier=int(fg_cfg.get("fg_multiplier", 2)),
                encoder_setting=(
                    self.combo_rec_encoder.currentData()
                    if hasattr(self, "combo_rec_encoder")
                    else "auto"
                ),
                quality_setting=(
                    self.combo_rec_quality.currentData()
                    if hasattr(self, "combo_rec_quality")
                    else "high"
                ),
                container_format=(
                    self.combo_rec_format.currentData()
                    if hasattr(self, "combo_rec_format")
                    else "mkv"
                ),
                window_id=win_id,
                window_rect=win_rect,
                audio_source=audio_source,
            )
            if _resolved_encoder is not None:
                plan_args["resolved_encoder"] = _resolved_encoder
            plan = everlive_recorder.build_recording_plan(**plan_args)
            if plan.stop_signal is None:
                pip = self._webcam_recording_overlay(plan)
                if pip is not None:
                    plan_args["pip"] = pip
                    plan = everlive_recorder.build_recording_plan(**plan_args)
            if mv is not None:
                # One take: every card's file carries the same timestamp.
                plan = everlive_recorder.build_recording_plan(
                    **plan_args,
                    filename=everlive_multi.take_filename_for(
                        self.model,
                        hw.get("pci") or "card",
                        int(duo_inp or 0) if self.duo_mode else 0,
                        stamp,
                        plan.fps,
                        plan_args["container_format"],
                    ),
                )
            ok_primary, msg_primary = self.recorder.start(plan, startup_check_s=0.02)
            self._rec_was_active = ok_primary
            if ok_primary:
                QTimer.singleShot(250, self._poll_recording_state)
            if not ok_primary:
                self._primary_rec_error = msg_primary
                if primary_id:
                    self._card_errors[primary_id] = msg_primary
            entries.append({"label": primary_label, "ok": ok_primary, "message": msg_primary})
        elif mv is not None:
            self._primary_rec_error = "Primary capture inactive"
            if primary_id:
                self._card_errors[primary_id] = self._primary_rec_error
            entries.append(
                {
                    "label": primary_label,
                    "ok": False,
                    "message": self._primary_rec_error,
                }
            )

        if mv is not None:
            self._multiview_recording_settings()
            _mv_stamp, mv_results = mv.start_recording_detailed(stamp)
            for res in mv_results:
                entries.append({"label": res.label, "ok": res.ok, "message": res.message})
                if not res.ok:
                    key = f"{res.pci}:{res.input_index}"
                    self._mv_seen_rec_errors[key] = res.message
                    if res.pci:
                        self._card_errors[res.pci] = res.message

        self._last_take_entries = entries
        self._sync_recording_ui()
        self._refresh_primary_tile_bar()
        self._sync_mv_tiles_recording()
        self._refresh_card_switcher()

        any_ok = any(e["ok"] for e in entries)
        all_ok = bool(entries) and all(e["ok"] for e in entries)
        if mv is None:
            if ok_primary and plan is not None:
                more = " · webcam overlay" if plan.pip is not None else ""
                self._set_vfio_notice(
                    "Recording Started",
                    f"{plan.width}×{plan.height} @ {plan.fps} FPS ({plan.encoder}) → "
                    f"{os.path.basename(plan.output_path)}{more}",
                    seconds=6.0,
                )
            else:
                self._set_vfio_notice("Recording Failed", msg_primary, seconds=8.0)
        else:
            title, detail, _tone = summarize_take_results(stamp, entries, action="start")
            if all_ok and plan is not None:
                detail = f"{detail} · {os.path.basename(plan.output_path)}"
            self._set_vfio_notice(title, detail, seconds=8.0)
        return any_ok

    def stop_recording(self):
        mv = getattr(self, "_mv_runner", None)
        primary_was = bool(
            getattr(self, "recorder", None)
            and (self.recorder.is_recording or self._rec_was_active)
        )
        mv_was = bool(mv is not None and mv.is_recording)
        if not primary_was and not mv_was:
            return

        stop_entries: List[Dict[str, object]] = []
        hw = getattr(self.streamer, "hw_info", {}) or {}
        if primary_was:
            try:
                ok_p, msg_p = self.recorder.stop()
            except Exception as exc:
                ok_p, msg_p = False, str(exc) or "Stop failed"
            self._rec_was_active = False
            stop_entries.append({"label": card_display_name(hw), "ok": ok_p, "message": msg_p})

        if mv is not None:
            for res in mv.stop_recording():
                stop_entries.append({"label": res.label, "ok": res.ok, "message": res.message})

        self._sync_recording_ui()
        self._refresh_primary_tile_bar()
        self._sync_mv_tiles_recording()
        self._refresh_card_switcher()

        if mv is None and len(stop_entries) == 1:
            ok_single = bool(stop_entries[0]["ok"])
            msg_single = str(stop_entries[0]["message"])
            self._set_vfio_notice(
                "Recording Saved" if ok_single else "Recording Stopped",
                msg_single,
                seconds=6.0,
            )
        else:
            title, detail, _tone = summarize_take_results(
                self._active_take_stamp, stop_entries, action="stop"
            )
            self._set_vfio_notice(title, detail, seconds=8.0)
