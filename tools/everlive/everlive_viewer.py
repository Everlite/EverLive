#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-2.0-only
"""
EverLive - Live Gamer 4K (GC573) Control Center & Video Viewer
Desktop Studio with low-latency direct-DMA preview for Linux gaming.
"""

import argparse
import os
import shutil  # noqa: F401
import signal
import socket  # noqa: F401
import subprocess  # noqa: F401 B404
import sys
import time  # noqa: F401
import traceback  # noqa: F401
from typing import Dict, List, Optional, Tuple

_HERE = os.path.dirname(os.path.abspath(__file__))
if _HERE not in sys.path:
    sys.path.insert(0, _HERE)

if os.environ.get("DISPLAY") and "--cli" not in sys.argv:
    os.environ.setdefault("QT_QPA_PLATFORM", "xcb")

from viewer_settings import (
    _MULTIVIEW_PIDS,
    _set_stylesheet_cached,
    EDID_PROFILE_KEYS,
    EDID_PROFILES,
    AUDIO_CHANNEL_MODES,
    AUDIO_CHANNEL_KEYS,
    ASPECT_KEYS,
    ASPECT_OPTIONS,
    AUDIO_TAP_NODE,
    CAP_EDID,
    CONFIG_DIR,
    CONFIG_FILE,
    DECK_EDID_WIDTH,
    DEFAULT_LOOPBACK_NODES,
    DEFAULT_SETTINGS,
    ENGINE_SHORTCUTS,
    ENGINE_VFIO_TEXT,
    ElidingLabel,
    EverLiveIpcClient,
    FRAMEGEN_ALIASES,
    FRAMEGEN_BACKEND_OPTIONS,
    FRAMEGEN_KEYS,
    FRAMEGEN_OPTIONS,
    GC570D_SUBSYSTEM_ID,
    GC573_DEVICE_IDS,
    GC573_SUBSYSTEM_ID,
    GC573_VENDOR_ID,
    HAS_QT,
    HEADER_COMPACT_WIDTH,
    HUB_SHORTCUTS,
    HUD_PROTECT_OPTIONS,
    HWSUHD_PCI_IDS,
    HWSUHD_SUBSYSTEM_ID,
    IconButton,
    MODEL_GC553G2,
    MODEL_GC570D,
    MODEL_GC573,
    MODEL_HWSUHD,
    MODEL_NAMES,
    OSD_POSITIONS,
    OSD_POSITION_ALIASES,
    OSD_POSITION_OPTIONS,
    QAbstractSpinBox,
    QAction,
    QApplication,
    QBrush,
    QCheckBox,
    QColor,
    QComboBox,
    QDesktopServices,
    QDialog,
    QDoubleSpinBox,
    QEvent,
    QFileDialog,
    QFont,
    QFrame,
    QGraphicsOpacityEffect,
    QGridLayout,
    QGroupBox,
    QGuiApplication,
    QHBoxLayout,
    QIcon,
    QImage,
    QKeySequence,
    QLabel,
    QLineEdit,
    QLinearGradient,
    QMainWindow,
    QMenu,
    QMessageBox,
    QObject,
    QPainter,
    QPainterPath,
    QPen,
    QPixmap,
    QPlainTextEdit,
    QPointF,
    QProcess,
    QPushButton,
    QRectF,
    QRegion,
    QRunnable,
    QScrollArea,
    QShortcut,
    QSize,
    QSizePolicy,
    QSlider,
    QSocketNotifier,
    QStackedWidget,
    QSystemTrayIcon,
    QTextEdit,
    QThreadPool,
    QTimer,
    QUrl,
    QVBoxLayout,
    QWidget,
    Qt,
    SCALE_MODES,
    SCALE_OPTIONS,
    SegmentedControl,
    Signal,
    StatusChip,
    ToggleRow,
    ToggleSwitch,
    V4L2_DEFAULT_DEVICE,
    V4L2_DUO_SECOND_DEVICE,
    _HERE,
    _VALID_BDF_RE,
    __version__,
    _duo_service_active,
    _estimate_uvc_game_fps,
    _format_rec_dir_display,
    _gc553g2_control,
    _identify_card,
    _lsfg_dll_from_conf,
    _lsfg_dll_from_libraryfolders,
    _proc_running,
    _raise_memlock_limit,
    _read_nvidia_metrics,
    _read_repo_version,
    _read_sysfs,
    _read_uvc_frame_differences,
    _resolve_lsfg_dll,
    _start_duo_service,
    _stop_duo_service,
    _stop_vfio_daemon,
    _terminate_vfio_streamers,
    _trusted_helper,
    _vfio_streamer_running,
    app_integrations,
    card_bound_state_label,
    card_display_name,
    card_doctor_hint,
    card_picker_label,
    card_profile,
    card_selection_id,
    card_slot_tag,
    detect_capture_cards,
    detect_card_profile,
    detect_gc573_driver,
    engine_search_paths,
    everlive_cam,
    everlive_multi,
    everlive_onboarding,
    everlive_recorder,
    format_card_switch_prompt,
    format_card_switcher_item,
    format_tile_audio_state,
    format_tile_recording_badge,
    handoff_paused_state,
    identify_pci_card,
    ipc_probe,
    load_settings,
    normalize_osd_position,
    prepare_native_fg_env,
    probe_lsfg_vk,
    probe_native_fg,
    save_settings,
    select_capture_card,
    service_manager,
    summarize_take_results,
    ui_theme,
    userd_bin,
    userd_dir,
)
from viewer_audio import (
    LED_COLORS,
    LED_MODES,
    LED_NAME_MAP,
    LED_RGB_VALUES,
    PRESETS,
    _AudioControlWorker,
    _is_everlive_audio_line,
    _multiview_stream_ids,
    _pactl_everlive_sink_ids,
    _wpctl_everlive_stream_ids,
    create_led_icon,
    default_sink_issue,
    find_gc573_adev,
    find_gc573_vdev,
    find_hpd_pulse_sysfs_path,
    find_led_sysfs_path,
    find_pipewire_source_node,
    led_hex_for_mode,
    read_led_mode,
    send_gc570d_ctl,
    set_audio_mute,
    set_audio_stream_unity,
    set_audio_volume,
    set_gc570d_led,
    set_vfio_led,
    trigger_hpd_pulse,
    write_led_mode,
)
from viewer_engine import GameStreamer
from viewer_preview import PreviewMixin
from viewer_recorder import RecorderMixin
from viewer_ipc import IpcLifecycleMixin
from viewer_card_ui import CardControlsMixin
from viewer_telemetry import (
    MainThreadWatchdog,
    TelemetryMixin,
    _hub_debug_enabled,  # noqa: F401
    _watchdog_threshold_ms,  # noqa: F401
    install_main_thread_watchdog,
)
from viewer_ui_stage import UiStageMixin
from viewer_ui_panels import UiPanelsMixin
from viewer_dialogs import DialogsMixin

if HAS_QT:
    from viewer_recorder import CameraLauncherDialog  # noqa: F401
    from viewer_preview import (
        MultiviewTile,  # noqa: F401
        NoSignalCanvas,  # noqa: F401
        PipPreview,  # noqa: F401
        TaskRunner,  # noqa: F401
    )
    from viewer_telemetry import (
        VeyraMetricBar,  # noqa: F401
        VeyraPerfOrb,  # noqa: F401
        VeyraSparkline,  # noqa: F401
        VeyraStatusLight,  # noqa: F401
    )


if HAS_QT:

    class MainWindow(
        UiStageMixin,
        UiPanelsMixin,
        PreviewMixin,
        RecorderMixin,
        IpcLifecycleMixin,
        CardControlsMixin,
        TelemetryMixin,
        DialogsMixin,
        QMainWindow,
    ):
        _serviceStatusReady = Signal(object)

        def __init__(
            self,
            streamer: GameStreamer,
            vsync: bool = True,
            streamer_mode: bool = False,
            headless_start: bool = False,
            v4l2_device: Optional[str] = None,
            resume_fullscreen: bool = False,
        ):
            super().__init__()
            self.setFocusPolicy(Qt.StrongFocus)
            self.streamer = streamer
            self.vfio_mode = streamer.vfio_mode
            self.uvc_mode = getattr(streamer, "uvc_mode", False)
            self._gc553_settings = {}
            self._uvc_nvidia_probe = None
            self._uvc_nvidia_metrics = {}
            self._uvc_nvidia_after = 0.0
            self.duo_mode = getattr(streamer, "duo_mode", False)
            self.model = getattr(streamer, "model", MODEL_GC573)
            self.card_profile = detect_card_profile(self.model)
            self.enable_vsync = vsync
            self.muted = False
            self.saved_cfg = load_settings()
            self._headless_start = headless_start
            self._v4l2_device = v4l2_device
            self._resume_fullscreen_once = bool(resume_fullscreen)
            # Remote control: set once we attach to a streamer we did not
            # start ourselves (it owns the card, we only observe it).
            self._remote = False
            self._remote_status: Dict = {}
            self._ipc = None
            self._ipc_timer = None
            self._ipc_shutdown = False
            # A remote engine docked into the Hub viewport over mode.set.
            self._remote_docked = False
            self._dock_pending_until = 0.0
            # The headless DUO unit was running and we stopped it; restart it
            # when the Hub exits.
            self._service_was_active = False
            # EverLive universal background service (separate from the legacy
            # DUO unit above).
            self._background_service_active = False
            self._background_service_was_active = False
            self._background_service_status = None
            self._takeover_pending = False
            self._takeover_tries = 0
            self._takeover_remote_pid: Optional[int] = None
            self._vfio_notice_until = 0.0
            self._vfio_volume_applies = 0
            self._launch_mode: Optional[str] = None
            self._last_launch_mode = "gaming"
            # Set while one of our engines has handed the card to another user.
            self._handoff_paused: Optional[Dict] = None
            # Target mode of an in-flight gaming <-> studio handover.
            self._switch_pending: Optional[str] = None
            self._handoff_tries = 0
            self.recorder = everlive_recorder.EverLiveRecorder()
            self._rec_was_active = False
            self._card_errors: Dict[str, str] = {}
            self._active_take_stamp: str = ""
            self._primary_rec_error: str = ""
            self._last_take_entries: List[Dict[str, object]] = []
            self._mv_seen_rec_errors: Dict[str, str] = {}
            self._card_refresh_tick: int = 0
            self._audio_worker = _AudioControlWorker()
            self._task_runner = TaskRunner(self)
            self._onboarding_doctor_checks = None
            self._onboarding_audio_ok = None
            self._onboarding_obs_detected = None
            self._onboarding_node_ok = None
            self._onboarding_node_detail = ""
            self._onboarding_record_ok = None
            self._onboarding_record_detail = ""
            self._onboarding_record_fix = ""
            self._onboarding_dlg = None
            self._active_error_recovery = None
            self._service_refresh_inflight = False
            self._serviceStatusReady.connect(self._apply_service_status)
            self._pending_settings_save: Dict[str, object] = {}
            self._settings_save_timer = QTimer(self)
            self._settings_save_timer.setSingleShot(True)
            self._settings_save_timer.setInterval(150)
            self._settings_save_timer.timeout.connect(self._flush_pending_settings)
            self._pending_ipc_vol: Optional[float] = None
            self._ipc_vol_timer = QTimer(self)
            self._ipc_vol_timer.setSingleShot(True)
            self._ipc_vol_timer.setInterval(16)
            self._ipc_vol_timer.timeout.connect(self._flush_ipc_volume)
            self._pending_ipc_hdr: Optional[Tuple[bool, float]] = None
            self._ipc_hdr_timer = QTimer(self)
            self._ipc_hdr_timer.setSingleShot(True)
            self._ipc_hdr_timer.setInterval(16)
            self._ipc_hdr_timer.timeout.connect(self._flush_ipc_hdr)
            if streamer_mode:
                self.saved_cfg["streamer_mode"] = True
            if not self.vfio_mode and self.saved_cfg.get("engine", "native") == "mpv":
                self.streamer.force_mpv = True

            self.init_ui()
            self._apply_card_profile()
            self._refresh_onboarding_banner()
            self._refresh_service_config()
            self._refresh_service_status()

            if v4l2_device:
                self.chk_v4l2.setChecked(True)
                if isinstance(v4l2_device, str) and v4l2_device != V4L2_DEFAULT_DEVICE:
                    # The compact layout has no path field; surface a custom
                    # node through the tooltip instead of a phantom widget.
                    self.chk_v4l2.setToolTip(
                        f"Virtual camera output to {v4l2_device} "
                        "(custom path from the command line)."
                    )

            # Multiview (extra cards in stage tiles).
            self._mv_runner = None
            self._mv_tiles: Dict[str, "MultiviewTile"] = {}
            self._mv_timer = QTimer(self)
            self._mv_timer.setInterval(1000)
            self._mv_timer.timeout.connect(self._multiview_poll)

            # Webcam bridge + picture-in-picture preview (the bridge object
            # is created by init_ui, which needs it for the settings card).
            self._ensure_cam()
            self._cam_timer = QTimer(self)
            self._cam_timer.setInterval(2000)
            self._cam_timer.timeout.connect(self._webcam_tick)

            # Signal monitor timer (1s polling)
            self.timer = QTimer(self)
            self.timer.timeout.connect(self.update_status)
            self.timer.start(1000)

            # Background capture service state (10s polling).
            self._service_timer = QTimer(self)
            self._service_timer.setInterval(10000)
            self._service_timer.timeout.connect(self._refresh_service_status)
            self._service_timer.start()

            # Fast 100 ms poll for embedded SDL2 hotkey forwarders ([HUB] ...)
            self._hub_action_timer = QTimer(self)
            self._hub_action_timer.setInterval(100)
            self._hub_action_timer.timeout.connect(self._poll_hub_actions)
            self._hub_action_timer.start()

            # Remote channel to a streamer that already owns the device.
            # QSocketNotifier keeps this on the GUI thread: no worker threads
            # and no cross-thread signals.
            self._ipc = EverLiveIpcClient(self)
            if self.streamer is not None:
                # Let the engine wrapper prefer IPC for DUO input/HPD/EDID
                # when the hub is attached; gc570d-ctl stays as the fallback.
                self.streamer.ipc = self._ipc
            self._ipc.connectedChanged.connect(self._on_remote_connection)
            self._ipc.statusReceived.connect(self._on_remote_status)
            self._ipc.errorRaised.connect(lambda msg: print(f"[IPC] {msg}"))
            self._ipc_timer = QTimer(self)
            self._ipc_timer.setInterval(1000)
            self._ipc_timer.timeout.connect(self._poll_remote_status)

            # Check if autostart or headless start is requested
            if headless_start:
                QTimer.singleShot(250, self.start_studio)
            elif self.saved_cfg.get("autostart", False) or getattr(
                streamer, "_cli_autostart", False
            ):
                QTimer.singleShot(250, self.start_gaming_screen)

            QTimer.singleShot(300, self, self._ipc_try_attach)

        def init_ui(self):
            ui_ctx: dict = {}
            self._build_ui_header_and_stage(ui_ctx)
            self._build_ui_telemetry_and_video(ui_ctx)
            self._build_ui_capture_obs_advanced(ui_ctx)
            for _cls in (QComboBox, QSlider):
                for _w in self.findChildren(_cls):
                    _w.setFocusPolicy(Qt.StrongFocus)
                    _w.installEventFilter(self)
            if hasattr(self, "lbl_vdev"):
                self.bottom_box.setToolTip(self.lbl_vdev.text())
            self.root_layout.addWidget(self.bottom_box, 0)

            # Hotkey shortcuts inside the Hub window
            self._init_shortcuts()

            # Apply the persisted shell mode (Simple by default).
            self._apply_ui_mode(self.ui_mode, persist=False)
            self._refresh_card_switcher()

            # Initial status poll
            self.update_status()

            # System Tray Integration
            self._init_tray()

        def _shortcut_text_input_focused(self) -> bool:
            app = QApplication.instance()
            if app is None:
                return False
            if app.activeModalWidget() is not None:
                return True
            fw = app.focusWidget()
            if fw is None:
                return False
            if isinstance(fw, (QLineEdit, QTextEdit, QPlainTextEdit, QAbstractSpinBox)):
                return True
            if isinstance(fw, QComboBox) and fw.isEditable():
                return True
            return False

        def _connect_window_shortcut(self, seq: str, slot) -> QShortcut:
            sc = QShortcut(QKeySequence(seq), self)
            sc.setContext(Qt.ShortcutContext.WindowShortcut)
            sc.activated.connect(lambda: (not self._shortcut_text_input_focused()) and slot())
            self._window_shortcuts.append(sc)
            return sc

        def _connect_app_shortcut(self, seq: str, slot) -> QShortcut:
            sc = QShortcut(QKeySequence(seq), self)
            sc.setContext(Qt.ShortcutContext.ApplicationShortcut)
            sc.activated.connect(slot)
            self._app_shortcuts.append(sc)
            return sc

        def _init_shortcuts(self):
            self._window_shortcuts: List[QShortcut] = []
            self._app_shortcuts: List[QShortcut] = []

            # Modified/global shortcuts stay ApplicationShortcut; Tab is never bound so
            # focus traversal works across every control and dialog.
            self._connect_app_shortcut("F11", self.toggle_cinema_fullscreen)
            self._connect_app_shortcut("Ctrl+Shift+A", self._toggle_ui_mode)
            self._connect_app_shortcut("Ctrl+R", self.toggle_recording)
            self._connect_app_shortcut("Alt+Z", self._toggle_quicknav)

            # Single-key shortcuts are WindowShortcut and ignore text-entry/modal focus.
            self._connect_window_shortcut("F", self.toggle_cinema_fullscreen)
            self._connect_window_shortcut("Escape", self._exit_cinema_fullscreen)
            self._connect_window_shortcut("M", self.toggle_mute)
            self._connect_window_shortcut(
                "H", lambda: self.chk_hdr.setChecked(not self.chk_hdr.isChecked())
            )
            self._connect_window_shortcut("G", self._cycle_framegen)
            self._connect_window_shortcut("T", self._remote_dock)
            self._connect_window_shortcut("P", self._cycle_osd_position)
            self._connect_window_shortcut("A", self._cycle_aspect)
            for seq in ("L", "1"):
                self._connect_window_shortcut(seq, self._cycle_scale)
            self._connect_window_shortcut(
                "I", lambda: self.chk_osd.setChecked(not self.chk_osd.isChecked())
            )
            for seq in ("+", "="):
                self._connect_window_shortcut(seq, lambda: self._step_volume(5))
            self._connect_window_shortcut("-", lambda: self._step_volume(-5))
            for seq in ("F1", "?"):
                self._connect_window_shortcut(seq, self.on_help_clicked)

        def _cycle_osd_position(self):
            if not hasattr(self, "combo_osd_pos"):
                return
            count = self.combo_osd_pos.count()
            if count <= 1:
                return
            self.combo_osd_pos.setCurrentIndex((self.combo_osd_pos.currentIndex() + 1) % count)

        def _toggle_quicknav(self):
            if self._ipc is not None and self._ipc.connected:
                self._ipc.request("osd.quicknav.toggle", {})

        def _cycle_aspect(self):
            if not hasattr(self, "combo_aspect"):
                return
            count = self.combo_aspect.count()
            if count <= 1:
                return
            self.combo_aspect.setCurrentIndex((self.combo_aspect.currentIndex() + 1) % count)

        def _cycle_scale(self):
            if not hasattr(self, "combo_scale"):
                return
            count = self.combo_scale.count()
            if count <= 1:
                return
            self.combo_scale.setCurrentIndex((self.combo_scale.currentIndex() + 1) % count)

        def _step_volume(self, delta: int):
            if not hasattr(self, "slider_vol"):
                return
            self.slider_vol.setValue(max(0, min(150, self.slider_vol.value() + int(delta))))

        def _cycle_framegen(self):
            if not hasattr(self, "combo_framegen"):
                return
            count = self.combo_framegen.count()
            if count <= 1:
                return
            nxt = (self.combo_framegen.currentIndex() + 1) % count
            self.combo_framegen.setCurrentIndex(nxt)

        def _poll_hub_actions(self):
            if not (self.vfio_mode and self.streamer is not None and self.streamer.is_running):
                return
            self.streamer._read_vfio_log()
            actions = getattr(self.streamer, "_pending_hub_actions", None)
            if not actions:
                return
            pending = list(actions)
            actions.clear()
            mult_to_key = {"0": "off", "2": "2x", "3": "3x", "4": "4x"}
            for act in pending:
                if act == "toggle_fullscreen":
                    if self.isVisible() and not self.isMinimized():
                        self.toggle_cinema_fullscreen()
                elif act == "toggle_record":
                    self.toggle_recording()
                elif act == "exit_fullscreen":
                    self._exit_cinema_fullscreen()
                elif isinstance(act, tuple) and act[0] == "switch_card":
                    self._handle_osd_switch_card(act[1])
                elif isinstance(act, tuple) and act[0] == "fg_mult":
                    ui_key = mult_to_key.get(act[1])
                    if ui_key and hasattr(self, "combo_framegen"):
                        idx = self.combo_framegen.findData(ui_key)
                        if idx >= 0 and idx != self.combo_framegen.currentIndex():
                            self.combo_framegen.blockSignals(True)
                            self.combo_framegen.setCurrentIndex(idx)
                            self.combo_framegen.blockSignals(False)
                            self.saved_cfg["framegen_mode"] = ui_key
                            save_settings({"framegen_mode": ui_key})

        def eventFilter(self, obj, event):
            if event.type() == QEvent.Type.Wheel and isinstance(obj, (QComboBox, QSlider)):
                event.ignore()
                return True
            if obj is getattr(self, "video_host", None):
                if event.type() in (QEvent.Type.Resize, QEvent.Type.Move):
                    self._position_pip()
                    self._update_video_corner_overlay()
                if event.type() == QEvent.Type.MouseButtonPress:
                    self.video_host.setFocus()
                elif event.type() == QEvent.Type.MouseButtonDblClick:
                    self.toggle_cinema_fullscreen()
                    return True
            return super().eventFilter(obj, event)

        def keyPressEvent(self, event):
            if not event.isAutoRepeat() and not isinstance(
                QApplication.focusWidget(), QAbstractSpinBox
            ):
                key = event.key()
                if key == Qt.Key_Escape:
                    if getattr(self, "_cinema_fullscreen", False):
                        self._exit_cinema_fullscreen()
                        event.accept()
                        return
                elif key in (Qt.Key_F, Qt.Key_F11):
                    self.toggle_cinema_fullscreen()
                    event.accept()
                    return
            super().keyPressEvent(event)

        # -----------------------------------------------------------------
        # Simple / Advanced shell modes
        # -----------------------------------------------------------------
        def on_ui_mode_changed(self, index_or_mode):
            mode = index_or_mode
            if hasattr(self, "combo_ui_mode") and isinstance(index_or_mode, int):
                mode = self.combo_ui_mode.itemData(index_or_mode) or "simple"
            self._apply_ui_mode(str(mode))

        def _on_reduced_motion_toggled(self, enabled: bool) -> None:
            ToggleSwitch.set_global_reduced_motion(bool(enabled))
            save_settings({"reduced_motion": bool(enabled)})

        def _toggle_ui_mode(self):
            mode = "advanced" if getattr(self, "ui_mode", "simple") == "simple" else "simple"
            if hasattr(self, "combo_ui_mode"):
                index = self.combo_ui_mode.findData(mode)
                if index >= 0:
                    self.combo_ui_mode.setCurrentIndex(index)
                    return
            self._apply_ui_mode(mode)

        def on_help_clicked(self):
            self._open_shortcuts_dialog()

        def _apply_ui_mode(self, mode: str, persist: bool = True):
            mode = "advanced" if str(mode).lower() == "advanced" else "simple"
            self.ui_mode = mode
            advanced = mode == "advanced"
            if hasattr(self, "combo_ui_mode"):
                index = self.combo_ui_mode.findData(mode)
                if index >= 0 and index != self.combo_ui_mode.currentIndex():
                    self.combo_ui_mode.blockSignals(True)
                    self.combo_ui_mode.setCurrentIndex(index)
                    self.combo_ui_mode.blockSignals(False)
            if hasattr(self, "right_dock"):
                self.right_dock.setVisible(advanced and not self._cinema_fullscreen)
            if hasattr(self, "telemetry_strip"):
                self.telemetry_strip.setVisible(advanced and not self._cinema_fullscreen)
            if hasattr(self, "chip_bar_capture"):
                self.chip_bar_capture.setVisible(not advanced)
            if hasattr(self, "btn_resync"):
                self.btn_resync.setVisible(advanced)
            self._apply_responsive_chrome()
            self._apply_capture_controls()
            if persist:
                save_settings({"ui_mode": mode})

        def _apply_responsive_chrome(self):
            """Swap in compact header content before it starts clipping."""
            narrow = self.width() < HEADER_COMPACT_WIDTH
            if hasattr(self, "lbl_card_title"):
                label = (
                    getattr(self, "_card_short_label", "")
                    if narrow
                    else getattr(self, "_card_full_label", "")
                )
                if label:
                    self.lbl_card_title.setText(label)
            if hasattr(self, "top_bar"):
                self.top_bar.setSpacing(6 if narrow else 8)
                self.top_bar.setContentsMargins(12 if narrow else 16, 0, 12 if narrow else 16, 0)
            if hasattr(self, "lbl_hints"):
                self.lbl_hints.setVisible(False)
            # The deck drops secondary readouts before they start clipping.
            for attr in ("lbl_hero_signal", "lbl_drops_counter", "lbl_fg_status"):
                widget = getattr(self, attr, None)
                if widget is not None:
                    widget.setVisible(not narrow)
            if hasattr(self, "lbl_kv_pclk"):
                self.lbl_kv_pclk.setVisible(self.width() >= DECK_EDID_WIDTH)
            self._refresh_header_labels()
            self._apply_capture_controls()

        def resizeEvent(self, event):  # noqa: N802 (Qt casing)
            super().resizeEvent(event)
            self._apply_responsive_chrome()
            self._position_remote_card()
            self._update_video_corner_overlay()

        def _update_action_group_positions(self):
            buttons = [
                button
                for button in (
                    getattr(self, "btn_launch", None),
                    getattr(self, "btn_studio", None),
                    getattr(self, "btn_pip", None),
                    getattr(self, "btn_record", None),
                    getattr(self, "btn_resync", None),
                )
                if button is not None and not button.isHidden()
            ]
            for index, button in enumerate(buttons):
                if len(buttons) == 1:
                    pos = "only"
                elif index == 0:
                    pos = "first"
                elif index == len(buttons) - 1:
                    pos = "last"
                else:
                    pos = "middle"
                if button.property("actionPos") != pos:
                    button.setProperty("actionPos", pos)
                    button.style().unpolish(button)
                    button.style().polish(button)

        def _refresh_header_labels(self):
            """Keep the fused action group positions and icons in sync."""
            self._update_action_group_positions()
            if hasattr(self, "btn_resync"):
                self.btn_resync.set_icon("rotate")
                self.btn_resync.setToolTip(
                    "Restart the userspace VFIO engine. HDMI hot-switching is automatic."
                    if self.vfio_mode
                    else "Trigger hardware HDMI handshake (HPD pulse) - also key 'H' in window"
                )

        def _compact_signal_text(self):
            """Compact bottom-bar badge: state or resolution + audio format."""
            live = getattr(self, "_live", None) or {}
            if not live.get("locked"):
                if getattr(self, "uvc_mode", False):
                    return (
                        ("Waiting for USB video", "warn")
                        if self.streamer.is_running
                        else ("USB capture in standby", "idle")
                    )
                if getattr(self, "_remote", False):
                    return "Remote · No Signal", "accent"
                if getattr(self, "_launch_mode", None):
                    return "CAPTURE ACTIVE · No Signal", "warn"
                return "Standby · No Signal", "idle"

            resolution = str(live.get("resolution") or "—")
            rate = str(live.get("framerate") or "")
            state = "USB VIDEO ACTIVE" if getattr(self, "uvc_mode", False) else "CAPTURE ACTIVE"
            text = f"{state} · {resolution}"
            if rate:
                text += f" @ {rate}"
            return text, "active"

        def _set_audio_status(self, text):
            """Update the bottom-bar audio pill with the right semantic tone."""
            if not hasattr(self, "lbl_audio_fmt"):
                return
            text = str(text or "No Audio")
            tone = "idle" if text.strip().lower() == "no audio" else "active"
            chip = self.lbl_audio_fmt
            if chip.state_text() != text or chip.tone() != tone:
                chip.set_state(text, tone)

        def _refresh_signal_badge(self):
            if not hasattr(self, "chip_bar_capture"):
                return
            text, tone = self._compact_signal_text()
            if self.chip_bar_capture.state_text() != text or self.chip_bar_capture.tone() != tone:
                self.chip_bar_capture.set_state(text, tone)
            width = self.chip_bar_capture.fontMetrics().horizontalAdvance(text) + 46
            self.chip_bar_capture.setMinimumWidth(width)
            self.chip_bar_capture.setSizePolicy(QSizePolicy.Minimum, QSizePolicy.Fixed)
            self.chip_bar_capture.setVisible(getattr(self, "ui_mode", "simple") != "advanced")

        def _apply_capture_controls(self):
            """Sync the passive capture chip and the idle Start button."""
            self._refresh_header_labels()
            mode = getattr(self, "_launch_mode", None)
            remote = bool(getattr(self, "_remote", False))
            active = bool(mode) or remote
            if mode == "studio":
                label = "Studio Capture Active"
            elif mode == "gaming":
                label = "Local Capture Active"
            elif remote:
                label = "Remote Session Active"
            else:
                label = "Standby"

            ui_mode = getattr(self, "ui_mode", "simple")
            # The primary button doubles as the capture state control, so it
            # stays visible in both Simple and Advanced.
            show_launch = True
            if hasattr(self, "lbl_card_title"):
                short = self.width() < HEADER_COMPACT_WIDTH
                card_label = (
                    getattr(self, "_card_short_label", "")
                    if short
                    else getattr(self, "_card_full_label", "")
                )
                if card_label:
                    self.lbl_card_title.setText(card_label)
            state = (label, active, show_launch, ui_mode, remote)
            if getattr(self, "_capture_ui_state", None) == state:
                return
            self._capture_ui_state = state

            self._refresh_signal_badge()
            if hasattr(self, "btn_launch"):
                self.btn_launch.setVisible(show_launch)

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
                save_settings(payload)

        def _init_tray(self):
            if not QSystemTrayIcon.isSystemTrayAvailable():
                self.tray_icon = None
                return

            icon_path = os.path.join(os.path.dirname(os.path.abspath(__file__)), "everlive.png")
            icon = QIcon(icon_path) if os.path.isfile(icon_path) else self.windowIcon()

            self.tray_icon = QSystemTrayIcon(icon, self)
            self.tray_icon.setToolTip("EverLive - Console Hub")

            self.tray_menu = QMenu()
            self.tray_menu.setStyleSheet("""
                QMenu {
                    background-color: #12151f;
                    color: #e2e8f0;
                    border: 1px solid #1f2537;
                    padding: 4px;
                    font-size: 13px;
                }
                QMenu::item {
                    padding: 6px 20px;
                    border-radius: 12px;
                }
                QMenu::item:selected {
                    background-color: #2563eb;
                    color: #ffffff;
                }
                QMenu::separator {
                    height: 1px;
                    background-color: #1f2537;
                    margin: 4px 8px;
                }
            """)

            action_show = QAction("Open Console Hub", self)
            action_show.triggered.connect(self._restore_from_tray)
            self.tray_menu.addAction(action_show)

            self.tray_menu.addSeparator()

            self.tray_act_stream = QAction("Start Gaming Screen", self)
            self.tray_act_stream.triggered.connect(self.toggle_stream)
            self.tray_menu.addAction(self.tray_act_stream)

            self.tray_act_studio = QAction("Start Studio / Headless (OBS)", self)
            self.tray_act_studio.triggered.connect(self.toggle_studio)
            self.tray_menu.addAction(self.tray_act_studio)

            self.tray_menu.addSeparator()

            action_quit = QAction("Quit EverLive", self)
            action_quit.triggered.connect(self._force_quit)
            self.tray_menu.addAction(action_quit)

            self.tray_icon.setContextMenu(self.tray_menu)
            self.tray_icon.activated.connect(self._on_tray_activated)
            self.tray_icon.show()

        def _update_tray_menu(self):
            if not getattr(self, "tray_act_stream", None) or not getattr(
                self, "tray_act_studio", None
            ):
                return
            if self._launch_mode == "studio":
                self.tray_act_stream.setText("Switch to Gaming Screen")
                self.tray_act_studio.setText("Stop Studio")
            elif self._launch_mode == "gaming":
                self.tray_act_stream.setText("Stop Gaming Screen")
                self.tray_act_studio.setText("Switch to Studio (Headless)")
            else:
                self.tray_act_stream.setText("Start Gaming Screen")
                self.tray_act_studio.setText("Start Studio / Headless (OBS)")

        def _restore_from_tray(self):
            self.showNormal()
            self.raise_()
            self.activateWindow()

        def _on_tray_activated(self, reason):
            if reason in (QSystemTrayIcon.Trigger, QSystemTrayIcon.DoubleClick):
                if self.isVisible() and not self.isMinimized():
                    self.hide()
                else:
                    self._restore_from_tray()

        def _force_quit(self):
            self._switch_pending = None
            self._flush_pending_settings()
            if hasattr(self, "_audio_worker"):
                self._audio_worker.stop()
            if getattr(self, "recorder", None) and self.recorder.is_recording:
                self.recorder.stop()
            self._release_remote_preview()
            self._multiview_stop()
            self._webcam_stop()
            self._ipc_shutdown = True
            if self._ipc is not None:
                self._ipc.close()
            was_running = self.streamer.is_running
            self.streamer.stop()
            self._restore_headless_service()
            if self.vfio_mode and was_running:
                self._restore_led_after_stream()
            if hasattr(self, "tray_icon") and self.tray_icon:
                self.tray_icon.hide()
            QApplication.quit()

        def closeEvent(self, event):
            # Do not let a pending handover timer relaunch the streamer.
            self._switch_pending = None
            was_running = self.streamer.is_running

            # Close to Tray: clicking [X] hides the window into the system tray
            # (not when closing to restart on another capture card or on signal).
            if (
                not getattr(self, "_force_close", False)
                and not getattr(self, "_card_restart", None)
                and getattr(self, "chk_tray", None)
                and self.chk_tray.isChecked()
                and getattr(self, "tray_icon", None)
            ):
                if self.uvc_mode:
                    self._stop_stream()
                event.ignore()
                self.hide()
                if not getattr(self, "_tray_notified", False):
                    self._tray_notified = True
                    self.tray_icon.showMessage(
                        "EverLive hidden to tray",
                        "The Console Hub is minimized to the system tray. Click the tray icon to reopen.",
                        QSystemTrayIcon.Information,
                        3000,
                    )
                return

            self._ipc_shutdown = True
            self._flush_pending_settings()
            if hasattr(self, "_audio_worker"):
                self._audio_worker.stop()
            if getattr(self, "recorder", None) and self.recorder.is_recording:
                self.recorder.stop()
            self._multiview_stop()
            self._webcam_stop()
            self._release_remote_preview()
            if self._ipc is not None:
                self._ipc.close()
            self.streamer.stop()
            self._restore_headless_service()
            if self.vfio_mode and was_running:
                self._restore_led_after_stream()
            if hasattr(self, "tray_icon") and self.tray_icon:
                self.tray_icon.hide()
            event.accept()


def _destroy_qt_objects(app, window):
    """Tear the Qt object tree down while Python still owns it.

    Leaving it to PySide's interpreter-exit cleanup destroys some QObjects
    twice (segfault or "corrupted double-linked list" abort in
    PySide::destroyQCoreApplication on every quit).
    """
    try:
        tray = getattr(window, "tray_icon", None)
        if tray is not None:
            tray.hide()
        window.hide()
        window.deleteLater()
        app.sendPostedEvents(None, QEvent.Type.DeferredDelete)
        app.processEvents()
    except Exception:
        pass


def _restart_on_card(pci: str, *, resume_fullscreen: bool = False, resume_gaming: bool = False):
    """Re-launch the Hub on another capture card (card selector).

    In a git checkout this goes through play.sh, which builds the card's
    engine and binds it to vfio-pci first; an installed Hub re-executes
    itself.
    """
    env = dict(os.environ)
    env["EVERLIVE_CARD_PCI"] = pci
    env.pop("EVERLIVE_CARD", None)
    if resume_fullscreen:
        env["EVERLIVE_RESUME_FULLSCREEN"] = "1"
    else:
        env.pop("EVERLIVE_RESUME_FULLSCREEN", None)
    if resume_gaming or resume_fullscreen:
        env["EVERLIVE_RESUME_GAMING"] = "1"
    else:
        env.pop("EVERLIVE_RESUME_GAMING", None)
    play = os.path.normpath(
        os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "..", "play.sh")
    )
    print(f"[*] Restarting the Console Hub on capture card {pci}...")
    sys.stdout.flush()
    try:
        if not pci.startswith("usb:") and os.access(play, os.X_OK):
            os.execve(play, [play], env)
        args = [
            a for a in sys.argv[1:] if a not in ("--tray", "--minimized", "--resume-fullscreen")
        ]
        if resume_fullscreen:
            args.append("--resume-fullscreen")
        os.execve(sys.executable, [sys.executable, os.path.abspath(__file__)] + args, env)
    except OSError as exc:
        print(f"[!] Restart failed ({exc}); start EverLive again to use {pci}.")


PERF_BUDGETS: Dict[str, float] = {
    "app_start_warm_ms": 2000.0,
    "status_poll_main_thread_ms": 20.0,
    "recording_start_cached_ms": 300.0,
    "slider_drag_frame_budget_ms": 16.67,
    "slider_drag_max_dropped_frames": 0.0,
}


def main():
    parser = argparse.ArgumentParser(description="EverLive - Live Gamer 4K Console Gaming Screen")
    parser.add_argument("-V", "--version", action="version", version=f"everlive {__version__}")
    parser.add_argument(
        "-f", "--fullscreen", action="store_true", help="Launch directly in fullscreen"
    )
    parser.add_argument(
        "-p",
        "--preset",
        default="Auto (HDMI Signal)",
        choices=list(PRESETS.keys()),
        help="Resolution preset",
    )
    parser.add_argument(
        "--vsync", action="store_true", help="Enable VSync for smooth tearing-free presentation"
    )
    parser.add_argument(
        "-s",
        "--streamer-mode",
        "--clean",
        action="store_true",
        help="Streamer Mode: Clean feed without HUD or controls",
    )
    parser.add_argument(
        "--cli", action="store_true", help="Launch directly in CLI mode without Qt GUI"
    )
    parser.add_argument(
        "--mpv", action="store_true", help="Force mpv backend instead of everlive_display"
    )
    parser.add_argument(
        "--led",
        type=str,
        default=None,
        help="Change GC573 LED lighting immediately (0-7 or off/blue/green/red/cyan/magenta/yellow/white)",
    )
    parser.add_argument("-v", "--volume", type=float, default=1.0, help="Audio volume (0.0 to 1.5)")
    parser.add_argument(
        "-d",
        "--device",
        default=None,
        help="V4L2 video device (default: auto-detect)",
    )
    parser.add_argument(
        "-a",
        "--audio",
        default=None,
        help="ALSA audio device (e.g. hw:CARD=A4K,DEV=0, default: auto-detect)",
    )
    parser.add_argument(
        "--aspect",
        choices=["auto", "16:9", "4:3", "stretch"],
        default="auto",
        help="Aspect ratio override",
    )
    parser.add_argument(
        "--v4l2",
        "--loopback",
        dest="v4l2",
        nargs="?",
        const=V4L2_DEFAULT_DEVICE,
        default=None,
        help="Publish native YUYV frames to a v4l2loopback device "
        f"(default: {V4L2_DEFAULT_DEVICE})",
    )
    parser.add_argument(
        "--headless",
        "--studio",
        dest="headless",
        action="store_true",
        help="Capture and publish/play without an SDL window",
    )
    parser.add_argument(
        "--sdl", action="store_true", help="Open the interactive SDL2 gaming window"
    )
    parser.add_argument(
        "--port",
        type=int,
        choices=[1, 2],
        default=None,
        help="Select initial HDMI input on Live Gamer DUO (1 or 2)",
    )
    parser.add_argument(
        "--pip", action="store_true", help="Enable picture-in-picture on Live Gamer DUO"
    )
    parser.add_argument(
        "--v4l2-2",
        "--loopback-2",
        dest="v4l2_2",
        default=None,
        help="Secondary v4l2loopback device for Live Gamer DUO HDMI 2",
    )
    parser.add_argument(
        "--copy-edid", action="store_true", help="Copy downstream EDID on Live Gamer DUO"
    )
    parser.add_argument(
        "--scale",
        choices=["fit", "integer"],
        default=None,
        help="Scaling mode override (fit or integer)",
    )
    parser.add_argument(
        "--tray",
        "--minimized",
        dest="tray",
        action="store_true",
        help="Launch Console Hub directly hidden into the system tray",
    )
    parser.add_argument(
        "--wave", action="store_true", help="Set GC573 LED to multi-zone rainbow wave"
    )
    parser.add_argument(
        "--rainbow", action="store_true", help="Set GC573 LED to whole-card spectrum cycle"
    )
    parser.add_argument(
        "--no-loopback",
        "--skip-loopback",
        dest="no_loopback",
        action="store_true",
        help="Run strictly module-free without v4l2loopback",
    )
    parser.add_argument(
        "--resume-fullscreen",
        action="store_true",
        help=argparse.SUPPRESS,
    )
    args = parser.parse_args()
    resume_fs_env = os.environ.pop("EVERLIVE_RESUME_FULLSCREEN", "") == "1"
    resume_gaming_env = os.environ.pop("EVERLIVE_RESUME_GAMING", "") == "1"
    resume_fullscreen = bool(args.resume_fullscreen or resume_fs_env)

    if args.no_loopback:
        save_settings({"v4l2_loopback": False})
    if args.port in (1, 2):
        save_settings({"duo_input": args.port - 1})
    if args.copy_edid:
        save_settings({"duo_edid_bridge": False})
    if args.scale in SCALE_MODES:
        save_settings({"scale_mode": args.scale})

    if args.wave:
        args.led = "wave"
    elif args.rainbow:
        args.led = "rainbow"

    # Headless and virtual-camera launches are streamer-only unless tray is requested.
    if (args.headless or args.v4l2) and not args.tray:
        args.cli = True

    if args.led is not None:
        key = args.led.lower().strip()
        val = LED_NAME_MAP.get(key)
        if val is None:
            try:
                val = int(key)
            except ValueError:
                pass
        if val is not None and 0 <= val <= 9:
            hw = detect_gc573_driver()
            model = hw.get("model", MODEL_GC573)
            model_name = "GC570D" if model == MODEL_GC570D else "GC573"
            if model == MODEL_HWSUHD:
                print("[*] The selected HWS UHD card has no LEDs; nothing to set.")
            elif hw.get("mode") == "vfio":
                save_settings({"led_mode": val})
                is_launching = (
                    args.cli
                    or args.tray
                    or any(
                        arg in sys.argv
                        for arg in [
                            "-f",
                            "--fullscreen",
                            "-p",
                            "--preset",
                            "--headless",
                            "--v4l2",
                            "--loopback",
                            "--streamer-mode",
                            "-s",
                        ]
                    )
                )
                if model == MODEL_GC570D:
                    if _vfio_streamer_running():
                        if set_gc570d_led(val):
                            print(f"[+] {model_name} LED effect set to mode {val}.")
                        else:
                            print(
                                f"[*] {model_name} streamer is running; LED mode {val} saved for the next session."
                            )
                    else:
                        print(
                            f"[*] {model_name} LED mode {val} saved; it is applied by the engine."
                        )
                elif _vfio_streamer_running():
                    print(
                        f"[*] Userspace streamer is running; LED mode {val} saved for the next session."
                    )
                elif not is_launching:
                    if set_vfio_led(val):
                        print(f"[+] GC573 LED lighting set to mode {val} via everlive_userd.")
                    else:
                        print(f"[!] Failed to set GC573 LED to mode {val} via everlive_userd.")
                else:
                    print(f"[+] GC573 LED lighting set to mode {val} for stream.")
            else:
                if write_led_mode(val):
                    print(f"[+] {model_name} LED lighting set to mode {val}.")
                else:
                    print(f"[!] Failed to set {model_name} LED to mode {val}.")
        else:
            print(f"[!] Invalid LED mode '{args.led}'. Valid: {list(LED_NAME_MAP.keys())}")
        if (
            not args.cli
            and not args.tray
            and not any(
                arg in sys.argv
                for arg in [
                    "-f",
                    "--fullscreen",
                    "-p",
                    "--preset",
                    "--headless",
                    "--v4l2",
                    "--loopback",
                ]
            )
        ):
            sys.exit(0)

    streamer = GameStreamer(vdev=args.device, adev=args.audio, force_mpv=args.mpv)
    streamer.aspect = args.aspect
    if args.fullscreen or args.streamer_mode or resume_fullscreen or resume_gaming_env:
        streamer._cli_autostart = True

    if streamer.vfio_mode:
        print(
            f"[*] {streamer.model_label}: Userspace VFIO engine "
            f"(PCI {streamer.hw_info.get('pci') or 'auto'}), "
            "no V4L2/ALSA device required."
        )
        if args.device or args.audio or args.mpv:
            print("[*] Note: --device/--audio/--mpv apply only to the kernel V4L2 path.")
    else:
        print(
            f"[*] {streamer.model_label} Hardware: Video={streamer.vdev}, "
            f"Audio={streamer.adev} "
            f"(driver={streamer.hw_info.get('driver') or 'unknown'})"
        )

    # Graceful shutdown on Ctrl+C / SIGTERM: never mutate Qt objects inside a
    # POSIX signal handler; set a flag and wake the main loop via socketpair.
    sig_r, sig_w = socket.socketpair()
    sig_r.setblocking(False)
    sig_w.setblocking(False)
    sig_state = {"signum": None}

    def sig_handler(sig, frame):
        sig_state["signum"] = sig
        try:
            sig_w.send(bytes([sig & 0xFF]))
        except OSError:
            pass

    signal.signal(signal.SIGINT, sig_handler)
    signal.signal(signal.SIGTERM, sig_handler)

    try:
        if args.cli or not HAS_QT:
            print("[*] Launching Gaming Screen in low-latency mode...")
            if streamer.vfio_mode:
                engine = os.path.basename(streamer.streamer_bin)
                print(f"[*] Userspace VFIO engine: video and HDMI audio run inside {engine}.")
            elif not streamer.uvc_mode:
                info = streamer.get_signal_info()
                chroma_disp = f" [{info['chroma']}]" if info.get("chroma") else ""
                print(f"[*] Signal: {info['resolution']} {info['framerate']}{chroma_disp}".strip())
                if not info["locked"]:
                    print(f"[!] Warning: No active HDMI signal detected on {streamer.model_label}.")
                    print("    Please check if the video source is powered on and sending video.")
            cli_settings = load_settings()
            if not streamer.start(
                preset_name=args.preset,
                fullscreen=args.fullscreen,
                volume=args.volume,
                vsync=args.vsync,
                streamer_mode=args.streamer_mode,
                v4l2_device=args.v4l2,
                headless=args.headless,
                aspect=args.aspect,
                framegen=cli_settings.get("framegen_mode", "off"),
                fg_multiplier=cli_settings.get("fg_multiplier", 2),
                fg_dedup=cli_settings.get("fg_dedup", False),
                fg_flow_scale=cli_settings.get("fg_flow_scale", 1.0),
                fg_perf_mode=cli_settings.get("fg_perf_mode", False),
                fg_low_latency=cli_settings.get("fg_low_latency", True),
            ):
                sys.exit(1)
            if streamer.vfio_mode:
                # The SDL2 sink-input only exists once audio starts flowing.
                # Ensure host PipeWire stream is at 100% unity gain so --volume
                # applies cleanly without double-scaling.
                time.sleep(1.5)
                set_audio_stream_unity()
            print("[+] Window opened. Press 'q' in window or Ctrl+C to exit.")
            while sig_state["signum"] is None and streamer.poll():
                time.sleep(0.5)
            if sig_state["signum"] is not None:
                print(f"\n[*] Received signal {sig_state['signum']}; stopping capture...")
            streamer.stop()
            if streamer.vfio_mode and streamer.model == MODEL_GC573:
                saved_led = load_settings().get("led_mode")
                mode = saved_led if isinstance(saved_led, int) and 0 <= saved_led <= 9 else 4
                if not (_proc_running("everlive_userd") and mode == 4):
                    set_vfio_led(mode)
        else:
            if os.environ.get("DISPLAY"):
                os.environ.setdefault("QT_QPA_PLATFORM", "xcb")
            QGuiApplication.setDesktopFileName("everlive")
            app = QApplication(sys.argv)
            app.setApplicationName("EverLive")
            watchdog = install_main_thread_watchdog(app)
            icon_path = os.path.join(os.path.dirname(os.path.abspath(__file__)), "everlive.png")
            if os.path.isfile(icon_path):
                app.setWindowIcon(QIcon(icon_path))
            window = MainWindow(
                streamer,
                vsync=args.vsync,
                streamer_mode=args.streamer_mode,
                headless_start=args.headless,
                v4l2_device=args.v4l2,
                resume_fullscreen=resume_fullscreen,
            )
            if not args.tray:
                window.show()

            notifier = QSocketNotifier(sig_r.fileno(), QSocketNotifier.Type.Read, app)

            def _on_signal_wakeup():
                notifier.setEnabled(False)
                try:
                    sig_r.recv(64)
                except OSError:
                    pass
                signum = sig_state["signum"]
                print(f"[*] Received signal {signum}; shutting down Hub cleanly...")
                window._force_close = True
                rec = getattr(window, "recorder", None)
                if rec is not None and rec.is_recording:
                    ok, msg = rec.stop()
                    print(f"[*] Recorder finalized ({ok}): {msg}")
                window.close()
                app.quit()

            notifier.activated.connect(_on_signal_wakeup)
            code = app.exec()
            if watchdog is not None:
                watchdog.stop()
            notifier.setEnabled(False)
            window._multiview_stop()
            window._webcam_stop()
            restart_pci = getattr(window, "_card_restart", None)
            restart_fs = bool(getattr(window, "_card_restart_fullscreen", False))
            restart_gaming = bool(getattr(window, "_card_restart_gaming", False))
            _destroy_qt_objects(app, window)
            del window
            if restart_pci:
                _restart_on_card(
                    restart_pci,
                    resume_fullscreen=restart_fs,
                    resume_gaming=restart_gaming,
                )
            sys.exit(code)
    finally:
        for sock in (sig_r, sig_w):
            try:
                sock.close()
            except OSError:
                pass


if __name__ == "__main__":
    main()
