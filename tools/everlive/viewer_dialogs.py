#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-2.0-only
"""Service, integrations, shortcuts, onboarding, and error-recovery dialogs."""

import os
import shutil
import subprocess  # nosec B404
import threading
from pathlib import Path
from typing import Dict, List, Optional, Tuple

from card_profile_data import ENGINE_SHORTCUTS, HUB_SHORTCUTS
from viewer_settings import (
    _set_stylesheet_cached,
    AUDIO_TAP_NODE,
    CONFIG_DIR,
    MODEL_GC573,
    QApplication,
    QDialog,
    QFrame,
    QGridLayout,
    QHBoxLayout,
    QLabel,
    QMessageBox,
    QPushButton,
    QTextEdit,
    QTimer,
    QVBoxLayout,
    Qt,
    StatusChip,
    V4L2_DEFAULT_DEVICE,
    __version__,
    _ev,
    _vfio_streamer_running,
    app_integrations,
    card_display_name,
    card_selection_id,
    detect_capture_cards,
    engine_search_paths,
    everlive_onboarding,
    ipc_probe,
    save_settings,
    service_manager,
    ui_theme,
    userd_dir,
)
from viewer_preview import TaskRunner
from viewer_recorder import CameraLauncherDialog


class DialogsMixin:
    """Service, integrations, onboarding, and diagnostics methods for MainWindow."""

    def _refresh_service_config(self):
        if self.uvc_mode:
            return
        args = service_manager.read_service_args()
        has_node = os.path.exists(V4L2_DEFAULT_DEVICE)
        env_exists = os.path.exists(service_manager.service_env_path())
        v4l2 = ("--v4l2" in args) if env_exists else has_node
        tap = "--audio-tap" in args
        self.chk_service_v4l2.blockSignals(True)
        self.chk_service_audio_tap.blockSignals(True)
        self.chk_service_v4l2.setChecked(v4l2 and has_node)
        self.chk_service_audio_tap.setChecked(tap)
        self.chk_service_v4l2.blockSignals(False)
        self.chk_service_audio_tap.blockSignals(False)
        self.chk_service_v4l2.setEnabled(has_node)
        if not has_node:
            self.chk_service_v4l2.setToolTip(
                f"{V4L2_DEFAULT_DEVICE} is not present. Use the "
                "module-free App Camera shortcuts instead."
            )

    def _service_config_changed(self):
        v4l2 = V4L2_DEFAULT_DEVICE if self.chk_service_v4l2.isChecked() else ""
        tap = bool(
            self.chk_service_audio_tap.isChecked() and self.card_profile.model == MODEL_GC573
        )
        args = service_manager.write_service_args(v4l2, tap)
        message = "Service engine arguments updated" + (f": {args}" if args else ": defaults")
        if self._background_service_active:
            message += " · restart the service to apply"
        self._set_vfio_notice("Background Service", message, seconds=6.0)

    def _schedule_settings_save(self, data: Dict[str, object]):
        self._pending_settings_save.update(data)
        if hasattr(self, "_settings_save_timer"):
            self._settings_save_timer.start()

    def _flush_pending_settings(self):
        if hasattr(self, "_settings_save_timer"):
            self._settings_save_timer.stop()
        pending = getattr(self, "_pending_settings_save", None)
        if pending:
            payload = dict(pending)
            pending.clear()
            _ev("save_settings", save_settings)(payload)

    def _refresh_service_status(self, sync: bool = False):
        if self.uvc_mode:
            return
        if sync:
            self._apply_service_status(service_manager.status())
            return
        if getattr(self, "_service_refresh_inflight", False):
            return
        self._service_refresh_inflight = True

        def _worker():
            try:
                st = service_manager.status()
            except Exception:
                return
            try:
                self._serviceStatusReady.emit(st)
            except RuntimeError:
                pass

        threading.Thread(target=_worker, name="hub-service-status", daemon=True).start()

    def _apply_service_status(self, status):
        self._service_refresh_inflight = False
        if self.uvc_mode or status is None:
            return
        if getattr(self, "_takeover_pending", False):
            return
        self._background_service_status = status
        self._background_service_active = status.active
        systemd_ok = getattr(status, "systemd_available", True)

        if status.active:
            dot_color = ui_theme.MINT
            head_text = "Active"
            head_css = "color: #7FD8C0; font-size: 13.5px; font-weight: 700;"
            self.lbl_card_title.setToolTip(f"Status: {status.label}")
        elif status.installed:
            dot_color = ui_theme.WARN
            head_text = "Stopped"
            head_css = "color: #E8B36B; font-size: 13.5px; font-weight: 700;"
            if self.lbl_card_title.toolTip().startswith("Status: Background service"):
                self.lbl_card_title.setToolTip("Status: Standby")
        else:
            dot_color = ui_theme.TEXT_DIM
            head_text = "Uninstalled"
            head_css = f"color: {ui_theme.TEXT_DIM}; font-size: 13.5px; font-weight: 700;"
            if self.lbl_card_title.toolTip().startswith("Status: Background service"):
                self.lbl_card_title.setToolTip("Status: Standby")

        if hasattr(self, "service_status_dot"):
            self.service_status_dot.set_color(dot_color)
        if self.lbl_background_service.text() != head_text:
            self.lbl_background_service.setText(head_text)
        if hasattr(self.lbl_background_service, "setToolTip"):
            self.lbl_background_service.setToolTip(status.label)
        _set_stylesheet_cached(self.lbl_background_service, head_css)

        if hasattr(self, "lbl_background_service_detail"):
            detail_text = str(status.detail or "").strip()
            self.lbl_background_service_detail.setText(detail_text)
            self.lbl_background_service_detail.setVisible(bool(detail_text))

        if hasattr(self, "btn_service_install"):
            self.btn_service_install.setVisible(not status.installed)
            self.btn_service_install.setEnabled(bool(not status.installed and systemd_ok))

        if hasattr(self, "_service_installed_box"):
            self._service_installed_box.setVisible(bool(status.installed))

        if hasattr(self, "btn_service_toggle"):
            toggle_text = "Stop Service" if status.active else "Start Service"
            toggle_obj = "btnLaunchStop" if status.active else "btnPrimary"
            self.btn_service_toggle.setText(toggle_text)
            if self.btn_service_toggle.objectName() != toggle_obj:
                self.btn_service_toggle.setObjectName(toggle_obj)
                self.btn_service_toggle.style().unpolish(self.btn_service_toggle)
                self.btn_service_toggle.style().polish(self.btn_service_toggle)
            self.btn_service_toggle.setEnabled(bool(status.installed and systemd_ok))

        if hasattr(self, "chk_service_autostart"):
            self.chk_service_autostart.blockSignals(True)
            self.chk_service_autostart.setChecked(bool(status.enabled))
            self.chk_service_autostart.blockSignals(False)
            self.chk_service_autostart.setEnabled(bool(status.installed and systemd_ok))

        # Keep compatibility for headless tests that stub legacy buttons.
        if hasattr(self, "btn_service_enable"):
            self.btn_service_enable.setEnabled(bool(status.installed and not status.enabled))
        if hasattr(self, "btn_service_disable"):
            self.btn_service_disable.setEnabled(bool(status.installed and status.enabled))
        if hasattr(self, "btn_service_start"):
            self.btn_service_start.setEnabled(bool(status.installed and not status.active))
        if hasattr(self, "btn_service_stop"):
            self.btn_service_stop.setEnabled(bool(status.active))

        user_unit = bool(
            status.unit_path
            and Path(status.unit_path).parent == Path(os.path.expanduser("~/.config/systemd/user"))
        )
        self.btn_service_uninstall.setEnabled(user_unit)
        self.btn_service_uninstall.setToolTip(
            "Remove the user-installed unit."
            if user_unit
            else "This unit is owned by the package; use Start at Login or your package manager."
        )

    def _on_service_start_stop_clicked(self):
        if self._background_service_active:
            self._service_stop()
        else:
            self._service_start()

    def _on_service_autostart_toggled(self, checked: bool):
        if checked:
            self._service_enable()
        else:
            self._service_disable()

    def _apply_service_action(self, title: str, action):
        ok, message = action()
        self._set_vfio_notice(title, message, seconds=6.0)
        self._refresh_service_status()
        return ok

    def _service_install(self):
        self._apply_service_action("Background Service", service_manager.install_unit)

    def _service_enable(self):
        if self.streamer.is_running and not self._background_service_active:
            self._set_vfio_notice(
                "Stop the Local Engine First",
                "The background service needs exclusive access to the card.",
            )
            if hasattr(self, "chk_service_autostart"):
                self.chk_service_autostart.blockSignals(True)
                self.chk_service_autostart.setChecked(False)
                self.chk_service_autostart.blockSignals(False)
            return
        if self._apply_service_action("Background Service", service_manager.enable):
            QTimer.singleShot(1200, self._ipc_try_attach)
        elif hasattr(self, "chk_service_autostart"):
            self.chk_service_autostart.blockSignals(True)
            self.chk_service_autostart.setChecked(False)
            self.chk_service_autostart.blockSignals(False)

    def _service_start(self):
        if self.streamer.is_running and not self._background_service_active:
            self._set_vfio_notice(
                "Stop the Local Engine First",
                "The background service needs exclusive access to the card.",
            )
            return
        if self._apply_service_action("Background Service", service_manager.start):
            QTimer.singleShot(1200, self._ipc_try_attach)

    def _service_stop(self):
        if self._apply_service_action("Background Service", service_manager.stop):
            self._background_service_active = False
            self._refresh_service_status()

    def _service_disable(self):
        if self._apply_service_action("Background Service", service_manager.disable):
            self._background_service_active = False
            self._refresh_service_status()
        elif hasattr(self, "chk_service_autostart"):
            self.chk_service_autostart.blockSignals(True)
            self.chk_service_autostart.setChecked(True)
            self.chk_service_autostart.blockSignals(False)

    def _service_uninstall(self):
        answer = QMessageBox.question(
            self,
            "Remove Background Service",
            "Remove the user-installed EverLive service unit?\n"
            "The capture engine will no longer start at login.",
            QMessageBox.Yes | QMessageBox.No,
            QMessageBox.No,
        )
        if answer != QMessageBox.Yes:
            return
        self._background_service_active = False
        self._apply_service_action("Background Service", service_manager.uninstall_unit)

    def _service_logs(self):
        dialog = QDialog(self)
        dialog.setWindowTitle("EverLive Background Service Logs")
        dialog.resize(760, 520)
        dialog.setStyleSheet(CameraLauncherDialog.DIALOG_QSS)
        lay = QVBoxLayout(dialog)
        text = QTextEdit()
        text.setReadOnly(True)
        text.setPlainText(service_manager.logs())
        lay.addWidget(text)
        help_footer = QHBoxLayout()
        help_footer.setContentsMargins(0, 4, 0, 0)
        help_footer.setSpacing(8)
        btn_help_doctor = QPushButton("Run Diagnostics")
        btn_help_doctor.setObjectName("btnGhost")
        btn_help_doctor.setFixedHeight(ui_theme.BUTTON_H)
        btn_help_doctor.clicked.connect(lambda: (dialog.accept(), self._run_doctor_diagnostics()))
        btn_help_wizard = QPushButton("Setup Wizard")
        btn_help_wizard.setObjectName("btnGhost")
        btn_help_wizard.setFixedHeight(ui_theme.BUTTON_H)
        btn_help_wizard.clicked.connect(lambda: (dialog.accept(), self._open_onboarding_dialog()))
        help_footer.addWidget(btn_help_doctor)
        help_footer.addWidget(btn_help_wizard)
        help_footer.addStretch(1)
        close = QPushButton("Close")
        close.setFixedHeight(ui_theme.BUTTON_H)
        close.clicked.connect(dialog.accept)
        help_footer.addWidget(close)
        lay.addLayout(help_footer)
        dialog.exec()

    def _on_inspector_tab_changed(self, index: int):
        self.inspector_tabs.setCurrentIndex(index)
        if index == 2:
            self._refresh_integrations_view(probe_audio=True)

    def _on_audio_tap_toggled(self, val: bool):
        _ev("save_settings", save_settings)({"audio_tap": bool(val)})
        self._refresh_integrations_view(probe_audio=False)

    def _copy_obs_snippet(self):
        plan = getattr(self, "_obs_setup_plan", None)
        text = plan.snippet if plan is not None else self.txt_obs_snippet.toPlainText()
        if not text:
            return
        QApplication.clipboard().setText(text)
        self._set_vfio_notice(
            "OBS Setup", "Copied OBS setup snippet to the clipboard.", seconds=4.0
        )

    def _create_obs_shortcut(self):
        plan = getattr(self, "_obs_setup_plan", None)
        if plan is None:
            self._refresh_integrations_view(probe_audio=False)
            plan = getattr(self, "_obs_setup_plan", None)
        if plan is None or not plan.obs.entry or not plan.preload_library_path:
            self._set_vfio_notice(
                "OBS Shortcut",
                "Native OBS desktop entry or preload library not found.",
                seconds=5.0,
            )
            return
        _ok, message = app_integrations.create_launcher(plan.obs.entry, plan.preload_library_path)
        self._set_vfio_notice("OBS Shortcut", message, seconds=5.0)
        self._refresh_integrations_view(probe_audio=False)

    def _refresh_integrations_view(self, probe_audio: bool = True):
        if not hasattr(self, "_integration_rows"):
            return
        if probe_audio and self.vfio_mode:
            sink_present = app_integrations.probe_audio_tap_sink(AUDIO_TAP_NODE)
            self._cached_audio_tap_sink = sink_present
        else:
            sink_present = getattr(self, "_cached_audio_tap_sink", None)

        plan = app_integrations.build_obs_setup_plan(
            self.card_profile,
            v4l2_enabled=hasattr(self, "chk_v4l2") and self.chk_v4l2.isChecked(),
            audio_tap_enabled=(hasattr(self, "chk_audio_tap") and self.chk_audio_tap.isChecked()),
            audio_tap_node=AUDIO_TAP_NODE,
            audio_tap_sink_present=sink_present,
            vfio_mode=self.vfio_mode,
        )
        self._obs_setup_plan = plan

        for st in plan.statuses:
            pair = self._integration_rows.get(st.key)
            if pair is None:
                continue
            lbl_detail, chip = pair
            lbl_detail.setText(st.detail)
            chip.set_state(st.state, st.tone)

        obs_status = plan.obs.status_label
        if plan.recommended_path == "uvc":
            obs_summary = (
                "Native USB UVC camera — add Video Capture Device (V4L2) directly in OBS "
                "(no preload or loopback needed)."
            )
        elif plan.recommended_path == "loopback":
            lb_nodes = ", ".join(plan.loopback_nodes) or V4L2_DEFAULT_DEVICE
            obs_summary = (
                f"OBS ({obs_status}): use V4L2 Loopback ({lb_nodes}) below for "
                "sandboxed or system-wide capture."
            )
        else:
            pl_nodes = ", ".join(plan.preload_nodes) or "userspace SHM"
            obs_summary = (
                f"OBS ({obs_status}): launch with LD_PRELOAD for module-free capture "
                f"({pl_nodes}), or use V4L2 Loopback below for Flatpak/Snap."
            )
        self.lbl_obs_detected.setText(obs_summary)
        self.txt_obs_snippet.setPlainText(plan.snippet)

        preload_lib = self.card_profile.preload_library or "userspace SHM"
        v4l2_nodes = self._v4l2_nodes()
        v4l2_nodes_str = ", ".join(v4l2_nodes) or V4L2_DEFAULT_DEVICE
        has_loopback = bool(v4l2_nodes) and any(os.path.exists(n) for n in v4l2_nodes)

        if hasattr(self, "btn_studio"):
            if self.vfio_mode:
                self.btn_studio.setToolTip(
                    "Runs the userspace engine headless and publishes native video & audio "
                    f"to PipeWire, Userspace SHM ({preload_lib}), and optional V4L2 "
                    f"({v4l2_nodes_str}) for OBS/Discord."
                )
            else:
                self.btn_studio.setToolTip(
                    "Studio / headless mode requires the userspace VFIO engine."
                )

        if hasattr(self, "chk_v4l2"):
            if self.vfio_mode:
                if has_loopback:
                    self.chk_v4l2.setEnabled(True)
                    self.chk_v4l2.setToolTip(
                        f"Optional system-wide v4l2loopback ({v4l2_nodes_str}) for "
                        f"OBS/Discord/browsers. Module-free PipeWire & SHM "
                        f"({preload_lib}) are always active."
                    )
                else:
                    self.chk_v4l2.setEnabled(False)
                    self.chk_v4l2.setToolTip(
                        f"{v4l2_nodes_str} is not loaded (module-free mode). "
                        f"Use PipeWire capture or LD_PRELOAD={preload_lib} for OBS/Discord."
                    )
            else:
                self.chk_v4l2.setEnabled(False)
                self.chk_v4l2.setToolTip(
                    "Virtual camera output requires the userspace VFIO engine."
                )

        if hasattr(self, "chk_audio_tap"):
            self.chk_audio_tap.setEnabled(self.vfio_mode)
            self.chk_audio_tap.setToolTip(
                "Publishes the mixed HDMI audio (L-PCM and decoded AC-3/DTS) "
                f"to the PipeWire sink '{AUDIO_TAP_NODE}'. In OBS add "
                "'Monitor of EverLive Capture Audio' as its own audio source."
                if self.vfio_mode
                else "Isolated PipeWire audio routing requires the userspace VFIO engine."
            )

        if hasattr(self, "lbl_routing_note"):
            if self.card_profile.is_uvc:
                self.lbl_routing_note.setText(  # nosec B108
                    f"{self.card_profile.display_name} exposes a native USB UVC camera — "
                    "add its /dev/videoX device directly in OBS / Discord (no "
                    "v4l2loopback or LD_PRELOAD needed)."
                )
            else:
                preload_nodes = ", ".join(self.card_profile.preload_nodes) or "none"
                self.lbl_routing_note.setText(
                    f"PipeWire video & DMA-BUF Zero-Copy are always active. "
                    f"Preload ({preload_lib}): {preload_nodes} · "
                    f"Loopback: {v4l2_nodes_str}."
                )

        if hasattr(self, "_card_preload_launchers"):
            self._card_preload_launchers.setVisible(not self.card_profile.is_uvc)
        if hasattr(self, "lbl_preload_launcher_summary"):
            nodes = ", ".join(self.card_profile.preload_nodes) or "none"
            self.lbl_preload_launcher_summary.setText(
                f"{plan.launcher_summary}. Preload node(s): {nodes}."
            )
        if hasattr(self, "btn_obs_quick_shortcut"):
            can_quick_obs = (
                not self.card_profile.is_uvc
                and plan.obs.installed
                and not plan.obs.sandboxed
                and plan.obs.entry is not None
                and bool(plan.preload_library_path)
            )
            self.btn_obs_quick_shortcut.setVisible(can_quick_obs)
            self.btn_obs_quick_shortcut.setText(
                "Recreate Shortcut" if plan.obs.launcher_installed else "Create Shortcut"
            )

    def _open_app_shortcuts(self):
        dialog = CameraLauncherDialog(self.card_profile, self)
        dialog.exec()
        self._refresh_integrations_view(probe_audio=False)

    def _open_shortcuts_dialog(self):
        dialog = QDialog(self)
        dialog.setWindowTitle("EverLive Keyboard Shortcuts")
        dialog.resize(560, 610)
        dialog.setStyleSheet(CameraLauncherDialog.DIALOG_QSS)

        lay = QVBoxLayout(dialog)
        lay.setContentsMargins(18, 16, 18, 16)
        lay.setSpacing(10)

        title = QLabel("Keyboard Shortcuts")
        title.setStyleSheet(f"color: {ui_theme.TEXT}; font-size: 15px; font-weight: 700;")
        lay.addWidget(title)

        subtitle = QLabel(
            "Hub shortcuts work while EverLive has focus. Engine-window "
            "keys work when the video window has focus."
        )
        subtitle.setObjectName("hintText")
        subtitle.setWordWrap(True)
        lay.addWidget(subtitle)

        def _shortcut_grid(rows):
            grid = QGridLayout()
            grid.setColumnStretch(0, 1)
            grid.setColumnStretch(1, 0)
            grid.setHorizontalSpacing(16)
            grid.setVerticalSpacing(9)
            for row, (keys, description) in enumerate(rows):
                desc_label = QLabel(description)
                desc_label.setObjectName("fieldLabel")
                desc_label.setAlignment(Qt.AlignLeft | Qt.AlignVCenter)
                grid.addWidget(desc_label, row, 0)

                key_box = QHBoxLayout()
                key_box.setContentsMargins(0, 0, 0, 0)
                key_box.setSpacing(4)
                for part in keys.split(" / "):
                    key_label = QLabel(part)
                    key_label.setObjectName("kbd")
                    key_label.setAlignment(Qt.AlignCenter)
                    key_box.addWidget(key_label)
                grid.addLayout(key_box, row, 1, Qt.AlignRight)
            return grid

        hub_heading = QLabel("HUB")
        hub_heading.setObjectName("sectionTitle")
        lay.addWidget(hub_heading)
        lay.addLayout(_shortcut_grid(HUB_SHORTCUTS))

        engine_heading = QLabel("ENGINE WINDOW")
        engine_heading.setObjectName("sectionTitle")
        lay.addWidget(engine_heading)
        lay.addLayout(_shortcut_grid(ENGINE_SHORTCUTS))
        lay.addStretch(1)

        help_footer = QHBoxLayout()
        help_footer.setContentsMargins(0, 4, 0, 0)
        help_footer.setSpacing(8)
        btn_help_doctor = QPushButton("Run Diagnostics")
        btn_help_doctor.setObjectName("btnGhost")
        btn_help_doctor.setFixedHeight(ui_theme.BUTTON_H)
        btn_help_doctor.clicked.connect(lambda: (dialog.accept(), self._run_doctor_diagnostics()))
        btn_help_wizard = QPushButton("Setup Wizard")
        btn_help_wizard.setObjectName("btnGhost")
        btn_help_wizard.setFixedHeight(ui_theme.BUTTON_H)
        btn_help_wizard.clicked.connect(lambda: (dialog.accept(), self._open_onboarding_dialog()))
        help_footer.addWidget(btn_help_doctor)
        help_footer.addWidget(btn_help_wizard)
        help_footer.addStretch(1)
        close = QPushButton("Close")
        close.setFixedHeight(ui_theme.BUTTON_H)
        close.clicked.connect(dialog.accept)
        help_footer.addWidget(close)
        lay.addLayout(help_footer)
        dialog.exec()

    def _build_diagnostic_report(self) -> str:
        """Plain-text snapshot for bug reports; safe with partial state."""

        def _value(value, default="—"):
            if value in (None, "", {}):
                return default
            return str(value)

        live = getattr(self, "_live", None) or {}
        service = getattr(self, "_background_service_status", None)
        signal = "locked" if live.get("locked") else "no signal"
        resolution = live.get("resolution") or "—"
        framerate = live.get("framerate") or "—"
        hdr = live.get("hdr") or "SDR"
        chroma = live.get("chroma") or "—"
        audio = live.get("audio") or "No Audio"
        ipc_state = "connected" if self._ipc is not None and self._ipc.connected else "disconnected"
        service_state = getattr(service, "label", "unknown")
        unit_path = getattr(service, "unit_path", "") or "—"

        lines = [
            "EverLive Diagnostic Report",
            f"Version: {__version__}",
            f"Card: {getattr(self.streamer, 'model_label', self.model)}",
            f"Engine: {'userspace VFIO' if self.vfio_mode else 'kernel driver'}",
            f"Launch mode: {self._launch_mode or 'idle'}",
            f"Attachment: {'remote session' if self._remote else 'local'}",
            f"IPC: {ipc_state}",
            f"Signal: {signal}",
            f"Format: {resolution} @ {framerate}",
            f"Color: {chroma} · HDR: {hdr}",
            f"Audio: {audio}",
            f"Frame generation: {_value(self.saved_cfg.get('framegen_mode'), 'off')}",
            f"Scaling: {_value(self.saved_cfg.get('scale_mode'), 'fit')}",
            f"HDR tonemap: {'on' if self.chk_hdr.isChecked() else 'off'}",
            f"Exposure: {self.spin_hdr_exposure.value():+.1f} EV",
            f"OSD: {'on' if self.chk_osd.isChecked() else 'off'}"
            f" ({_value(self.saved_cfg.get('osd_position'), 'top')})",
            f"Background service: {service_state}",
            f"Service unit: {unit_path}",
            f"Video node: {_value(getattr(self.streamer, 'vdev', None))}",
            f"PipeWire node: {_value(getattr(self.streamer, 'pw_node', None))}",
            f"V4L2 loopback: {V4L2_DEFAULT_DEVICE}",
            f"Virtual audio: {AUDIO_TAP_NODE}",
        ]
        return "\n".join(lines)

    def _copy_diagnostic_report(self):
        report = self._build_diagnostic_report()
        QApplication.clipboard().setText(report)
        self._set_vfio_notice(
            "Diagnostic Report",
            "Copied to the clipboard. Paste it into your bug report.",
            seconds=4.0,
        )
        return report

    def _current_onboarding_state(self):
        cards = getattr(self, "_capture_cards", None) or []
        if self._onboarding_obs_detected is None:
            try:
                self._onboarding_obs_detected = bool(app_integrations.detect_obs().found)
            except Exception:
                self._onboarding_obs_detected = False
        if self._onboarding_audio_ok is None:
            try:
                tap = app_integrations.probe_audio_tap_sink()
                if tap is not None:
                    self._onboarding_audio_ok = bool(tap)
            except Exception:
                pass

        streamer = getattr(self, "streamer", None)
        engine_binary_found = None
        engine_running = None
        engine_searched = None
        engine_install_cmd = ""
        node_ok = getattr(self, "_onboarding_node_ok", None)
        node_detail = getattr(self, "_onboarding_node_detail", "")

        if streamer is not None:
            model = getattr(streamer, "model", self.model)
            s_bin = getattr(streamer, "streamer_bin", "") or ""
            if getattr(streamer, "vfio_mode", False) and s_bin:
                engine_binary_found = os.path.isfile(s_bin) and os.access(s_bin, os.X_OK)
                engine_searched = engine_search_paths(os.path.basename(s_bin), model)
                engine_install_cmd = everlive_onboarding.install_command_for_model(model)
            engine_running = bool(
                getattr(streamer, "is_running", False)
                or getattr(self, "_remote", False)
                or getattr(self, "_background_service_active", False)
            )
            if node_ok is None and engine_running:
                n_ok, n_detail, _n_fix = everlive_onboarding.probe_capture_node(
                    model,
                    vfio_mode=bool(getattr(streamer, "vfio_mode", True)),
                    vdev=getattr(streamer, "vdev", "") or "",
                )
                if n_ok:
                    node_ok = True
                    node_detail = n_detail

        return everlive_onboarding.evaluate_onboarding_state(
            cards,
            doctor_checks=self._onboarding_doctor_checks,
            engine_binary_found=engine_binary_found,
            engine_running=engine_running,
            engine_searched_paths=engine_searched,
            engine_install_cmd=engine_install_cmd,
            capture_node_ready=node_ok,
            capture_node_detail=node_detail,
            audio_tap_ready=self._onboarding_audio_ok,
            audio_present=self._onboarding_audio_ok,
            record_test_ok=getattr(self, "_onboarding_record_ok", None),
            record_test_detail=getattr(self, "_onboarding_record_detail", ""),
            record_test_fix=getattr(self, "_onboarding_record_fix", ""),
            obs_detected=self._onboarding_obs_detected,
            dismissed=bool(self.saved_cfg.get("onboarding_dismissed", False)),
            completed=bool(self.saved_cfg.get("onboarding_completed", False)),
        )

    def _sync_onboarding_banner_buttons(self) -> None:
        btn_action = getattr(self, "btn_onboarding_action", None)
        btn_dismiss = getattr(self, "btn_onboarding_dismiss", None)
        if btn_action is None or btn_dismiss is None:
            return
        for btn in (btn_action, btn_dismiss):
            btn.style().unpolish(btn)
            btn.style().polish(btn)
            btn.setFixedHeight(ui_theme.BUTTON_H)
        width = max(
            btn_action.sizeHint().width(),
            btn_dismiss.sizeHint().width(),
            124,
        )
        btn_action.setFixedWidth(width)
        btn_dismiss.setFixedWidth(width)

    def _refresh_onboarding_banner(self) -> None:
        banner = getattr(self, "onboarding_banner", None)
        if banner is None:
            return
        state = self._current_onboarding_state()
        banner.setVisible(state.needs_banner)
        if not state.needs_banner:
            return
        has_action = any(st.status == "action" for st in state.steps)
        tone = "warn" if has_action else "info"
        if banner.property("tone") != tone:
            banner.setProperty("tone", tone)
            banner.style().unpolish(banner)
            banner.style().polish(banner)
        badge = getattr(self, "lbl_onboarding_badge", None)
        if badge is not None:
            if has_action:
                badge.set_state("Action Needed", "warn")
            else:
                badge.set_state("First-Run", "accent")
        self.lbl_onboarding_title.setText(state.headline)
        self.lbl_onboarding_summary.setText(state.summary)
        pills = []
        for idx, st in enumerate(state.steps, 1):
            mark = "✓" if st.status == "done" else ("!" if st.status == "action" else "○")
            short = st.title.split(". ", 1)[-1]
            pills.append(f"{idx}. {short} {mark}")
        self.lbl_onboarding_steps.setText("  ·  ".join(pills))
        btn_checklist = getattr(self, "btn_onboarding_checklist", None)
        if state.primary_step == "bind" and state.unbound_cards:
            self.btn_onboarding_action.setText("Bind")
            if btn_checklist is not None:
                btn_checklist.setVisible(True)
        else:
            self.btn_onboarding_action.setText("Setup Wizard")
            if btn_checklist is not None:
                btn_checklist.setVisible(False)
        sync_fn = getattr(self, "_sync_onboarding_banner_buttons", None)
        if callable(sync_fn):
            sync_fn()

    def _dismiss_onboarding_banner(self) -> None:
        self.saved_cfg["onboarding_dismissed"] = True
        _ev("save_settings", save_settings)(self.saved_cfg)
        self._refresh_onboarding_banner()

    def _bind_unbound_card(self, card: Dict[str, Optional[str]]) -> None:
        label = card_display_name(card)
        if hasattr(self, "_bind_card"):
            self._bind_card(card, label)
            return
        self._open_onboarding_dialog()

    def _bind_selected_card(self) -> None:
        cards = getattr(self, "_capture_cards", None) or []
        if not cards:
            return
        target = None
        combo = getattr(self, "combo_card", None)
        if combo is not None:
            sel_id = combo.currentData()
            target = next((c for c in cards if card_selection_id(c) == sel_id), None)
        if target is None:
            target = cards[0]
        self._bind_unbound_card(target)

    def _on_onboarding_banner_action(self) -> None:
        state = self._current_onboarding_state()
        if state.primary_step == "bind" and state.unbound_cards:
            self._bind_unbound_card(state.unbound_cards[0])
            return
        self._open_onboarding_dialog()

    def _jump_to_obs_setup(self) -> None:
        tabbar = getattr(self, "inspector_tabbar", None)
        if tabbar is not None:
            tabbar.setCurrentIndex(2)
        self._on_inspector_tab_changed(2)

    def _open_onboarding_dialog(self) -> None:
        dlg = QDialog(self)
        dlg.setWindowTitle("EverLive First-Run Setup Wizard — Checklist")
        dlg.setStyleSheet(ui_theme.build_stylesheet())
        dlg.setMinimumSize(680, 580)
        dlg.resize(700, 620)
        dlg.setAttribute(Qt.WidgetAttribute.WA_DeleteOnClose, True)
        lay = QVBoxLayout(dlg)
        lay.setContentsMargins(18, 16, 18, 16)
        lay.setSpacing(10)

        head_row = QHBoxLayout()
        head_row.setContentsMargins(0, 0, 0, 0)
        head_row.setSpacing(10)
        title_lbl = QLabel("First-Run Checklist", dlg)
        title_lbl.setObjectName("dialogTitle")
        head_row.addWidget(title_lbl, 0, Qt.AlignVCenter)
        head_row.addStretch(1)
        progress_chip = StatusChip("0 / 6 Ready", "idle", dlg, height=24)
        head_row.addWidget(progress_chip, 0, Qt.AlignVCenter)
        lay.addLayout(head_row)

        intro = QLabel(
            "Complete these 6 checks to go from fresh hardware to live capture and recording."
        )
        intro.setObjectName("hintText")
        intro.setWordWrap(True)
        lay.addWidget(intro)

        step_rows: Dict[str, Tuple[QFrame, StatusChip, QLabel, QLabel, QLabel, QPushButton]] = {}
        step_buttons: Dict[str, QPushButton] = {}

        def _render_wizard() -> None:
            state = self._current_onboarding_state()
            self._refresh_onboarding_banner()
            done_count = sum(1 for st in state.steps if st.status == "done")
            has_action = any(st.status == "action" for st in state.steps)
            progress_tone = (
                "active" if done_count == len(state.steps) else ("warn" if has_action else "idle")
            )
            progress_chip.set_state(f"{done_count} / {len(state.steps)} Ready", progress_tone)
            for st in state.steps:
                box, badge, detail_lbl, fix_lbl, cmd_lbl, btn = step_rows[st.key]
                if box.property("stepState") != st.status:
                    box.setProperty("stepState", st.status)
                    box.style().unpolish(box)
                    box.style().polish(box)
                if st.status == "done":
                    badge.set_state("Pass", "active")
                elif st.status == "action":
                    badge.set_state("Fail", "warn")
                else:
                    badge.set_state("Todo", "idle")
                detail_lbl.setText(st.detail)
                if st.fix and st.status != "done":
                    fix_lbl.setText(f"Fix: {st.fix}")
                    fix_lbl.setVisible(True)
                else:
                    fix_lbl.setText("")
                    fix_lbl.setVisible(False)
                if st.command:
                    cmd_lbl.setText(st.command)
                    cmd_lbl.setVisible(True)
                else:
                    cmd_lbl.setText("")
                    cmd_lbl.setVisible(False)
                if st.key == "bind":
                    btn.setEnabled(bool(state.unbound_cards))
                target_name = (
                    "btnPrimary" if st.key == state.primary_step and btn.isEnabled() else "btnGhost"
                )
                if btn.objectName() != target_name:
                    btn.setObjectName(target_name)
                    btn.style().unpolish(btn)
                    btn.style().polish(btn)

        def _run_detect() -> None:
            runner = getattr(self, "_task_runner", None)
            if not isinstance(runner, TaskRunner):
                detect_fn = _ev("detect_capture_cards", detect_capture_cards)
                self._capture_cards = detect_fn(include_usb=True)
                _render_wizard()
                return
            step_buttons["detect"].setEnabled(False)
            runner.submit(
                "onboarding_detect",
                lambda: _ev("detect_capture_cards", detect_capture_cards)(include_usb=True),
                on_success=lambda cards: (
                    setattr(self, "_capture_cards", cards),
                    step_buttons["detect"].setEnabled(True),
                    _render_wizard(),
                ),
                on_error=lambda _exc: step_buttons["detect"].setEnabled(True),
            )

        def _run_bind() -> None:
            state = self._current_onboarding_state()
            if not state.unbound_cards:
                return
            target_card = state.unbound_cards[0]
            cmd = everlive_onboarding.bind_command_for_card(target_card)
            if not cmd:
                return
            pkexec = shutil.which("pkexec")
            runner = getattr(self, "_task_runner", None)
            if not pkexec or not isinstance(runner, TaskRunner):
                QApplication.clipboard().setText(f"sudo {' '.join(cmd)}")
                self._set_vfio_notice(
                    "Bind Command Copied",
                    "Run the copied sudo command in a terminal, then click Re-Detect.",
                    seconds=6.0,
                )
                return
            step_buttons["bind"].setEnabled(False)

            def _do_bind():
                res = subprocess.run([pkexec, *cmd], capture_output=True, text=True, timeout=20.0)
                cards = _ev("detect_capture_cards", detect_capture_cards)(include_usb=True)
                return res.returncode, (res.stderr or res.stdout or "").strip(), cards

            def _done_bind(out):
                rc, msg, cards = out
                self._capture_cards = cards
                step_buttons["bind"].setEnabled(True)
                fresh = next((c for c in cards if c.get("pci") == target_card.get("pci")), None)
                if fresh is not None and fresh.get("mode") == "vfio":
                    if hasattr(self, "_finish_card_switch"):
                        self._finish_card_switch(fresh, card_display_name(fresh))
                elif rc != 0 and msg:
                    self._set_vfio_notice("VFIO Bind", msg, seconds=6.0)
                _render_wizard()

            runner.submit(
                "onboarding_bind",
                _do_bind,
                on_success=_done_bind,
                on_error=lambda exc: (
                    step_buttons["bind"].setEnabled(True),
                    self._set_vfio_notice("VFIO Bind Failed", str(exc), seconds=6.0),
                ),
            )

        def _run_engine() -> None:
            streamer = getattr(self, "streamer", None)
            if streamer is not None and hasattr(self, "_vfio_preflight"):
                if getattr(streamer, "vfio_mode", False):
                    if not getattr(streamer, "is_running", False):
                        self.start_gaming_screen()
                elif hasattr(self, "start_gaming_screen"):
                    self.start_gaming_screen()
            _render_wizard()

        def _run_capture_node() -> None:
            streamer = getattr(self, "streamer", None)
            model = getattr(streamer, "model", getattr(self, "model", "gc573"))
            vfio_mode = bool(getattr(streamer, "vfio_mode", True))
            vdev = getattr(streamer, "vdev", "") or ""
            runner = getattr(self, "_task_runner", None)
            if not isinstance(runner, TaskRunner):
                ok, detail, _fix = everlive_onboarding.probe_capture_node(
                    model, vfio_mode=vfio_mode, vdev=vdev
                )
                self._onboarding_node_ok = ok
                self._onboarding_node_detail = detail
                _render_wizard()
                return
            step_buttons["capture_node"].setEnabled(False)
            runner.submit(
                "onboarding_node",
                lambda: everlive_onboarding.probe_capture_node(
                    model, vfio_mode=vfio_mode, vdev=vdev
                ),
                on_success=lambda res: (
                    setattr(self, "_onboarding_node_ok", bool(res[0])),
                    setattr(self, "_onboarding_node_detail", str(res[1])),
                    step_buttons["capture_node"].setEnabled(True),
                    _render_wizard(),
                ),
                on_error=lambda _exc: step_buttons["capture_node"].setEnabled(True),
            )

        def _run_audio() -> None:
            runner = getattr(self, "_task_runner", None)
            if not isinstance(runner, TaskRunner):
                ok, _msg = everlive_onboarding.run_audio_test()
                self._onboarding_audio_ok = ok
                _render_wizard()
                return
            step_buttons["audio"].setEnabled(False)
            runner.submit(
                "onboarding_audio",
                everlive_onboarding.run_audio_test,
                on_success=lambda res: (
                    setattr(self, "_onboarding_audio_ok", bool(res[0])),
                    step_buttons["audio"].setEnabled(True),
                    _render_wizard(),
                ),
                on_error=lambda _exc: step_buttons["audio"].setEnabled(True),
            )

        def _run_record() -> None:
            rec_dir = str(self.saved_cfg.get("rec_dir") or "")
            enc_pref = str(self.saved_cfg.get("rec_encoder") or "auto")
            runner = getattr(self, "_task_runner", None)
            if not isinstance(runner, TaskRunner):
                ok, detail, fix = everlive_onboarding.run_record_test(
                    rec_dir, encoder_pref=enc_pref
                )
                self._onboarding_record_ok = ok
                self._onboarding_record_detail = detail
                self._onboarding_record_fix = fix
                _render_wizard()
                return
            step_buttons["record_test"].setEnabled(False)
            runner.submit(
                "onboarding_record_test",
                lambda: everlive_onboarding.run_record_test(rec_dir, encoder_pref=enc_pref),
                on_success=lambda res: (
                    setattr(self, "_onboarding_record_ok", bool(res[0])),
                    setattr(self, "_onboarding_record_detail", str(res[1])),
                    setattr(self, "_onboarding_record_fix", str(res[2])),
                    step_buttons["record_test"].setEnabled(True),
                    _render_wizard(),
                ),
                on_error=lambda exc: (
                    setattr(self, "_onboarding_record_ok", False),
                    setattr(self, "_onboarding_record_detail", str(exc)),
                    step_buttons["record_test"].setEnabled(True),
                    _render_wizard(),
                ),
            )

        actions = {
            "detect": ("Re-Detect", _run_detect),
            "bind": ("Bind", _run_bind),
            "engine": ("Start Engine", _run_engine),
            "capture_node": ("Check Node", _run_capture_node),
            "audio": ("Test Audio", _run_audio),
            "record_test": ("Record Test", _run_record),
        }

        initial_state = self._current_onboarding_state()
        for st in initial_state.steps:
            box = QFrame(dlg)
            box.setObjectName("onboardingStepCard")
            row = QHBoxLayout(box)
            row.setContentsMargins(12, 9, 12, 9)
            row.setSpacing(12)

            badge = StatusChip("Todo", "idle", box, height=24)
            badge.setFixedWidth(72)
            row.addWidget(badge, 0, Qt.AlignVCenter)

            col = QVBoxLayout()
            col.setContentsMargins(0, 0, 0, 0)
            col.setSpacing(2)
            title = QLabel(st.title, box)
            title.setObjectName("onboardingStepTitle")
            detail_lbl = QLabel(st.detail, box)
            detail_lbl.setWordWrap(True)
            detail_lbl.setObjectName("hintText")
            fix_lbl = QLabel("", box)
            fix_lbl.setWordWrap(True)
            fix_lbl.setObjectName("hintText")
            fix_lbl.setVisible(False)
            cmd_lbl = QLabel("", box)
            cmd_lbl.setObjectName("onboardingCommand")
            cmd_lbl.setWordWrap(True)
            cmd_lbl.setTextInteractionFlags(Qt.TextSelectableByMouse)
            cmd_lbl.setVisible(False)
            col.addWidget(title)
            col.addWidget(detail_lbl)
            col.addWidget(fix_lbl)
            col.addWidget(cmd_lbl)
            row.addLayout(col, 1)

            btn_label, handler = actions[st.key]
            btn = QPushButton(btn_label, box)
            btn.setObjectName("btnGhost")
            btn.setFixedHeight(ui_theme.BUTTON_H)
            btn.setCursor(Qt.PointingHandCursor)
            btn.clicked.connect(handler)
            row.addWidget(btn, 0, Qt.AlignVCenter)
            lay.addWidget(box)
            step_rows[st.key] = (box, badge, detail_lbl, fix_lbl, cmd_lbl, btn)
            step_buttons[st.key] = btn

        row_btn_w = max(max(b.sizeHint().width() for b in step_buttons.values()), 144)
        for b in step_buttons.values():
            b.setFixedWidth(row_btn_w)

        lay.addStretch(1)

        footer = QHBoxLayout()
        footer.setContentsMargins(0, 4, 0, 0)
        footer.setSpacing(8)
        if hasattr(self, "_run_doctor_diagnostics"):
            btn_doc = QPushButton("Run Diagnostics", dlg)
            btn_doc.setObjectName("btnGhost")
            btn_doc.setFixedHeight(ui_theme.BUTTON_H)
            btn_doc.setCursor(Qt.PointingHandCursor)
            btn_doc.clicked.connect(self._run_doctor_diagnostics)
            footer.addWidget(btn_doc)
        if hasattr(self, "_copy_full_diagnostics"):
            btn_copy_diag = QPushButton("Copy Diagnostics", dlg)
            btn_copy_diag.setObjectName("btnGhost")
            btn_copy_diag.setFixedHeight(ui_theme.BUTTON_H)
            btn_copy_diag.setCursor(Qt.PointingHandCursor)
            btn_copy_diag.clicked.connect(self._copy_full_diagnostics)
            footer.addWidget(btn_copy_diag)
        footer.addStretch(1)
        btn_done = QPushButton("Mark Setup Complete", dlg)
        btn_done.setObjectName("btnPrimary")
        btn_done.setFixedHeight(ui_theme.BUTTON_H)
        btn_done.setCursor(Qt.PointingHandCursor)
        btn_done.setToolTip("Dismiss the first-run banner and mark setup complete.")

        def _complete_onboarding() -> None:
            self.saved_cfg["onboarding_completed"] = True
            self.saved_cfg["onboarding_dismissed"] = True
            _ev("save_settings", save_settings)(self.saved_cfg)
            self._refresh_onboarding_banner()
            dlg.accept()

        btn_done.clicked.connect(_complete_onboarding)
        btn_close = QPushButton("Close", dlg)
        btn_close.setObjectName("btnGhost")
        btn_close.setFixedHeight(ui_theme.BUTTON_H)
        btn_close.setMinimumWidth(104)
        btn_close.setCursor(Qt.PointingHandCursor)
        btn_close.clicked.connect(dlg.accept)
        footer.addWidget(btn_done)
        footer.addWidget(btn_close)
        lay.addLayout(footer)

        self._onboarding_dlg = dlg
        _render_wizard()
        dlg.open()

    def _run_doctor_diagnostics(self):
        tools_dir = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
        ctl_bin = os.path.join(tools_dir, "libeverlive-core", "everlive-ctl")
        if not (os.path.isfile(ctl_bin) and os.access(ctl_bin, os.X_OK)):
            ctl_bin = shutil.which("everlive-ctl") or "everlive-ctl"

        def _exec_doctor() -> str:
            try:
                res = subprocess.run(
                    [ctl_bin, "doctor", "--verbose"],
                    capture_output=True,
                    text=True,
                    timeout=6.0,
                )
                output = (res.stdout or "") + (("\n" + res.stderr) if res.stderr else "")
                return output.strip() or f"everlive-ctl exited with {res.returncode}"
            except (OSError, subprocess.SubprocessError) as exc:
                return f"Failed to run {ctl_bin} doctor: {exc}"

        dlg = QDialog(self)
        dlg.setWindowTitle("EverLive Diagnostics (everlive-ctl doctor)")
        dlg.resize(680, 440)
        dlg.setAttribute(Qt.WidgetAttribute.WA_DeleteOnClose, True)
        lay = QVBoxLayout(dlg)
        view = QTextEdit(dlg)
        view.setReadOnly(True)
        view.setFontFamily("monospace")
        view.setPlainText("Running everlive-ctl doctor --verbose…")
        lay.addWidget(view, 1)

        def _copy_report() -> None:
            doc_text = view.toPlainText()
            streamer = getattr(self, "streamer", None)
            if streamer is not None and hasattr(self, "_build_diagnostic_report"):
                s_bin = getattr(streamer, "streamer_bin", "") or ""
                searched = (
                    engine_search_paths(os.path.basename(s_bin), getattr(self, "model", "gc573"))
                    if s_bin
                    else None
                )
                bundle = everlive_onboarding.build_diagnostics_bundle(
                    hub_version=__version__,
                    hub_report=self._build_diagnostic_report(),
                    ctl_bin=ctl_bin,
                    doctor_output=doc_text,
                    streamer_bin=s_bin,
                    searched_paths=searched,
                    log_path=getattr(streamer, "_vfio_log_path", "") or "",
                )
            else:
                bundle = doc_text
            QApplication.clipboard().setText(bundle)
            self._set_vfio_notice(
                "Diagnostics Copied",
                "Doctor output, versions, and paths copied to clipboard.",
                seconds=3.5,
            )

        row = QHBoxLayout()
        row.addStretch(1)
        btn_copy = QPushButton("Copy Report", dlg)
        btn_copy.setEnabled(False)
        btn_copy.clicked.connect(_copy_report)
        btn_close = QPushButton("Close", dlg)
        btn_close.clicked.connect(dlg.accept)
        row.addWidget(btn_copy)
        row.addWidget(btn_close)
        lay.addLayout(row)
        self._doctor_dlg = dlg

        def _apply_output(text: str) -> None:
            try:
                view.setPlainText(text)
                btn_copy.setEnabled(True)
            except RuntimeError:
                pass

        runner = getattr(self, "_task_runner", None)
        if isinstance(runner, TaskRunner):
            dlg.finished.connect(lambda _code: runner.cancel("doctor_diagnostics"))
            runner.submit(
                "doctor_diagnostics",
                _exec_doctor,
                on_success=_apply_output,
                on_error=lambda exc: _apply_output(f"Failed to run {ctl_bin} doctor: {exc}"),
                single_flight=False,
            )
            dlg.open()
        else:
            _apply_output(_exec_doctor())
            dlg.exec()

    def _show_error_recovery(
        self,
        info: everlive_onboarding.RecoveryInfo,
        *,
        expand_details: bool = False,
    ) -> None:
        self._active_error_recovery = info
        panel = getattr(self, "error_panel", None)
        if panel is None:
            return
        tone = "warn" if info.kind in ("unbound", "device_busy") else "danger"
        if panel.property("tone") != tone:
            panel.setProperty("tone", tone)
            panel.style().unpolish(panel)
            panel.style().polish(panel)
        badge = getattr(self, "lbl_error_badge", None)
        if badge is not None:
            badge.set_state(
                "Action Needed" if tone == "warn" else "Error",
                "warn" if tone == "warn" else "danger",
            )
        self.lbl_error_title.setText(info.title)
        self.lbl_error_summary.setText(info.summary)
        if info.fix_note:
            self.lbl_error_fix_note.setText(info.fix_note)
            self.lbl_error_fix_note.setVisible(True)
        else:
            self.lbl_error_fix_note.setText("")
            self.lbl_error_fix_note.setVisible(False)
        if info.fix_command:
            self.lbl_error_fix_cmd.setText(info.fix_command)
            self.error_cmd_row.setVisible(True)
        else:
            self.lbl_error_fix_cmd.setText("")
            self.error_cmd_row.setVisible(False)

        if info.action_label:
            self.btn_error_primary.setText(info.action_label)
            self.btn_error_primary.setVisible(True)
        else:
            self.btn_error_primary.setVisible(False)

        detail_sections: List[str] = []
        if info.searched_paths:
            detail_sections.append(
                "Searched engine paths:\n" + "\n".join(f"  - {p}" for p in info.searched_paths)
            )
        if info.log_lines:
            header = f"Log: {info.log_path}" if info.log_path else "Engine log"
            detail_sections.append(
                f"{header} (last {len(info.log_lines)} lines):\n" + "\n".join(info.log_lines)
            )
        elif info.log_path:
            detail_sections.append(f"No log lines written yet at {info.log_path}")

        detail_text = "\n\n".join(detail_sections)
        self.error_log_view.setPlainText(detail_text)
        has_details = bool(detail_text.strip())
        self.btn_error_toggle_log.setVisible(has_details)
        if info.searched_paths and not info.log_lines:
            self._error_toggle_show_label = "Show Searched Paths"
            self._error_toggle_hide_label = "Hide Searched Paths"
        else:
            n_lines = len(info.log_lines) if info.log_lines else 20
            self._error_toggle_show_label = f"Show Log ({n_lines} lines)"
            self._error_toggle_hide_label = "Hide Log"
        show_now = bool(expand_details and has_details)
        self.btn_error_toggle_log.blockSignals(True)
        self.btn_error_toggle_log.setChecked(show_now)
        self.btn_error_toggle_log.setText(
            self._error_toggle_hide_label if show_now else self._error_toggle_show_label
        )
        self.btn_error_toggle_log.blockSignals(False)
        self.error_log_view.setVisible(show_now)
        panel.setVisible(True)

    def _clear_error_panel(self) -> None:
        self._active_error_recovery = None
        panel = getattr(self, "error_panel", None)
        if panel is not None:
            panel.setVisible(False)
        log_view = getattr(self, "error_log_view", None)
        if log_view is not None:
            log_view.setVisible(False)

    def _on_error_log_toggled(self, checked: bool) -> None:
        log_view = getattr(self, "error_log_view", None)
        if log_view is not None:
            log_view.setVisible(bool(checked))
        show_lbl = getattr(self, "_error_toggle_show_label", "Show Log (20 lines)")
        hide_lbl = getattr(self, "_error_toggle_hide_label", "Hide Log")
        self.btn_error_toggle_log.setText(hide_lbl if checked else show_lbl)

    def _copy_error_fix_command(self) -> None:
        cmd = self.lbl_error_fix_cmd.text().strip()
        if cmd:
            QApplication.clipboard().setText(cmd)
            self._set_vfio_notice(
                "Command Copied",
                "Fix command copied to clipboard.",
                seconds=3.5,
            )

    def _on_error_panel_primary_action(self) -> None:
        info = getattr(self, "_active_error_recovery", None)
        if info is None:
            return
        if info.action_key == "bind":
            self._bind_selected_card()
        elif info.action_key == "doctor":
            self._run_doctor_diagnostics()
        elif info.action_key == "retry":
            self._clear_error_panel()
            self.start_gaming_screen()

    def _show_engine_failure_panel(
        self,
        title: str,
        log_path: Optional[str] = None,
    ) -> everlive_onboarding.RecoveryInfo:
        streamer = getattr(self, "streamer", None)
        eff_log = (
            log_path
            or getattr(streamer, "_vfio_log_path", "")
            or os.path.join(CONFIG_DIR, "streamer.log")
        )
        s_bin = getattr(streamer, "streamer_bin", "") or ""
        hw_info = getattr(streamer, "hw_info", None)
        info = everlive_onboarding.classify_engine_failure(
            title,
            eff_log,
            max_lines=20,
            model=getattr(self, "model", MODEL_GC573),
            streamer_bin=s_bin,
            card=hw_info,
            doctor_checks=getattr(self, "_onboarding_doctor_checks", None),
        )
        self._show_error_recovery(info, expand_details=(info.kind == "permission"))
        return info

    def _copy_full_diagnostics(self) -> None:
        streamer = getattr(self, "streamer", None)
        s_bin = getattr(streamer, "streamer_bin", "") or ""
        model = getattr(self, "model", MODEL_GC573)
        searched = engine_search_paths(os.path.basename(s_bin), model) if s_bin else None
        log_path = getattr(streamer, "_vfio_log_path", "") or os.path.join(
            CONFIG_DIR, "streamer.log"
        )
        hub_report = (
            self._build_diagnostic_report()
            if hasattr(self, "_build_diagnostic_report") and streamer is not None
            else ""
        )

        def _build() -> str:
            return everlive_onboarding.build_diagnostics_bundle(
                hub_version=__version__,
                hub_report=hub_report,
                streamer_bin=s_bin,
                searched_paths=searched,
                log_path=log_path,
                max_log_lines=20,
            )

        def _done(text: str) -> None:
            QApplication.clipboard().setText(text)
            self._set_vfio_notice(
                "Diagnostics Copied",
                "Doctor output, versions, paths, and log tail copied to clipboard.",
                seconds=4.0,
            )

        runner = getattr(self, "_task_runner", None)
        if isinstance(runner, TaskRunner):
            runner.submit(
                "copy_full_diagnostics",
                _build,
                on_success=_done,
                on_error=lambda exc: self._set_vfio_notice(
                    "Diagnostics Error", str(exc), seconds=4.0
                ),
                single_flight=False,
            )
        else:
            _done(_build())

    def _background_service_blocks_local_start(self) -> bool:
        if getattr(self, "_takeover_pending", False):
            return False
        if not self._background_service_active:
            return False
        if self._remote or (self._ipc is not None and self._ipc.connected):
            return False
        if ipc_probe() is not None:
            return False
        self._set_vfio_notice(
            "Background Service Active",
            "Stop or disable the service in the System tab before starting a local engine.",
            seconds=8.0,
        )
        return True

    def _vfio_preflight(self) -> bool:
        if not self.vfio_mode:
            self._set_vfio_notice(
                "Userspace Engine Required",
                "Studio / virtual camera output needs the VFIO userspace engine",
            )
            return False
        if not (
            os.path.isfile(self.streamer.streamer_bin)
            and os.access(self.streamer.streamer_bin, os.X_OK)
        ):
            info = everlive_onboarding.describe_missing_engine(
                os.path.basename(self.streamer.streamer_bin),
                userd_dir(self.streamer.model),
                model=self.streamer.model,
            )
            self._show_error_recovery(info, expand_details=True)
            self._set_vfio_notice(info.title, f"Install with: {info.fix_command}")
            return False
        if self._takeover_pending:
            return True
        if self._remote or ipc_probe() is not None:
            self._set_vfio_notice(
                "Remote Session",
                "Another streamer owns the capture card. Use 'Dock Video "
                "Here' to attach its preview, or take over capture.",
                seconds=8.0,
            )
            return False
        if _vfio_streamer_running():
            engine = os.path.basename(self.streamer.streamer_bin)
            self._set_vfio_notice(
                "Userspace Engine Active",
                f"An external {engine} instance already owns the device",
            )
            return False
        return True
