#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-2.0-only
"""MainWindow UI construction: Capture/OBS/Advanced tabs and bottom bar."""

import os

from viewer_settings import (
    AUDIO_CHANNEL_MODES,
    AUDIO_TAP_NODE,
    IconButton,
    MODEL_GC573,
    OSD_POSITION_OPTIONS,
    QApplication,
    QCheckBox,
    QComboBox,
    QDesktopServices,
    QFrame,
    QGraphicsOpacityEffect,
    QGridLayout,
    QHBoxLayout,
    QLabel,
    QPushButton,
    QSize,
    QSizePolicy,
    QSlider,
    QTextEdit,
    QTextOption,
    QTimer,
    QUrl,
    QVBoxLayout,
    QWidget,
    Qt,
    StatusChip,
    StatusDot,
    ToggleSwitch,
    V4L2_DEFAULT_DEVICE,
    _format_rec_dir_display,
    _gc553g2_control,
    _vfio_streamer_running,
    app_integrations,
    everlive_cam,
    everlive_recorder,
    save_settings,
    ui_theme,
)
from viewer_audio import (
    LED_MODES,
    create_led_icon,
    read_led_mode,
    set_gc570d_led,
    set_vfio_led,
    write_led_mode,
)


class UiPanelsMixin:
    """Capture, OBS/Apps, Advanced/Service tabs, and bottom bar builder."""

    def _build_ui_capture_obs_advanced(self, ui_ctx: dict) -> None:
        workspace_layout = ui_ctx["workspace_layout"]
        lay_video = ui_ctx["lay_video"]
        lay_rec = ui_ctx["lay_rec"]
        lay_integrations = ui_ctx["lay_integrations"]
        lay_app = ui_ctx["lay_app"]
        _section, _toggle, _shrinkable, _stacked_field, _hint = ui_ctx["helpers"]
        # =============================================================
        # VIDEO & AUDIO TAB: SOUND ROUTING
        # =============================================================
        card_audio, grid_audio = _section("AUDIO", "#38BDF8")
        grid_audio.setColumnStretch(0, 1)

        self.combo_audio_channels = _shrinkable(QComboBox())
        for label, key in AUDIO_CHANNEL_MODES:
            self.combo_audio_channels.addItem(label, key)
        saved_layout = str(self.saved_cfg.get("audio_channels", "auto"))
        idx = self.combo_audio_channels.findData(saved_layout)
        self.combo_audio_channels.setCurrentIndex(idx if idx >= 0 else 0)
        self.combo_audio_channels.currentIndexChanged.connect(self.on_audio_channels_changed)
        if self.duo_mode:
            self.combo_audio_channels.setEnabled(False)
            self.combo_audio_channels.setToolTip("The Live Gamer DUO engine publishes stereo only.")
        elif self.uvc_mode:
            self.combo_audio_channels.setEnabled(False)
            self.combo_audio_channels.setToolTip(
                "USB/UVC audio routing follows the system PipeWire/ALSA device."
            )
        grid_audio.addWidget(
            _stacked_field(
                "Audio Layout",
                self.combo_audio_channels,
                "Playback channel layout. Auto follows the HDMI source; "
                "5.1/7.1 fall back to an ITU-R BS.775 stereo downmix when "
                "the audio sink cannot open them.",
            ),
            0,
            0,
            1,
            2,
        )
        lay_video.addWidget(card_audio)

        # --- On-Screen Overlay Card (grouped cleanly!) ---
        card_osd, grid_osd = _section("ON-SCREEN OVERLAY", "#F287A7")
        grid_osd.setColumnStretch(0, 1)

        self.chk_osd = QCheckBox("Show On-Screen Stats")
        self.chk_osd.setToolTip(
            "Live resolution, FPS and audio format drawn by the engine "
            "itself (Hotkeys: Tab / O toggle, P cycles corner)."
        )
        self.chk_osd.setChecked(bool(self.saved_cfg.get("osd_enabled", True)))
        self.chk_osd.toggled.connect(self.on_osd_changed)
        grid_osd.addWidget(_toggle(self.chk_osd), 0, 0, 1, 2)

        self.combo_osd_pos = _shrinkable(QComboBox())
        for text, key in OSD_POSITION_OPTIONS:
            self.combo_osd_pos.addItem(text, key)
        saved_pos = self.saved_cfg.get("osd_position", "top")
        pos_idx = self.combo_osd_pos.findData(saved_pos)
        if pos_idx >= 0:
            self.combo_osd_pos.setCurrentIndex(pos_idx)
        self.combo_osd_pos.setToolTip(
            "Top or bottom edge for the stats HUD and Quick Navigation bar. Forwarded as --osd-pos."
        )
        self.combo_osd_pos.setEnabled(self.chk_osd.isChecked())
        self.combo_osd_pos.currentIndexChanged.connect(self.on_osd_pos_changed)
        self.osd_pos_field = _stacked_field(
            "OSD Position",
            self.combo_osd_pos,
            "Top or bottom screen edge for the OSD bar (Hotkey: P).",
        )
        self.osd_pos_effect = QGraphicsOpacityEffect(self.osd_pos_field)
        self.osd_pos_effect.setOpacity(1.0)
        self.osd_pos_field.setGraphicsEffect(self.osd_pos_effect)
        grid_osd.addWidget(self.osd_pos_field, 1, 0, 1, 2)

        if self.uvc_mode:
            self.chk_osd.blockSignals(True)
            self.chk_osd.setChecked(self.saved_cfg.get("uvc_fullscreen_stats", True) is True)
            self.chk_osd.blockSignals(False)
            self.chk_osd.setText("Show FPS in Fullscreen")
            self.chk_osd.setToolTip(
                "Shows USB playback FPS and available render timing in fullscreen."
            )
            self.combo_osd_pos.setEnabled(False)
            self.combo_osd_pos.setToolTip(
                "Built-in engine stats OSD is available on VFIO PCIe cards."
            )

        self.chk_quicknav = QCheckBox("Quick Navigation Bar (Auto-Hide)")
        self.chk_quicknav.setToolTip(
            "Auto-wakes the interactive control bar (HDMI, aspect, "
            "scaling, volume, mute) on mouse movement; it auto-hides "
            "after 3s. Alt+Z toggles it, and a hidden bar stays hidden "
            "until Alt+Z."
        )
        self.chk_quicknav.setChecked(bool(self.saved_cfg.get("quicknav_enabled", True)))
        self.chk_quicknav.toggled.connect(self.on_quicknav_changed)
        grid_osd.addWidget(_toggle(self.chk_quicknav), 2, 0, 1, 2)

        self.chk_quicknav_fs = QCheckBox("Quick Navigation: Fullscreen Only")
        self.chk_quicknav_fs.setToolTip(
            "Only auto-wake the Quick Navigation bar in fullscreen mode. "
            "Alt+Z still forces it in windowed mode."
        )
        self.chk_quicknav_fs.setChecked(bool(self.saved_cfg.get("quicknav_fs_only", False)))
        self.chk_quicknav_fs.setEnabled(self.chk_quicknav.isChecked())
        self.chk_quicknav_fs.toggled.connect(self.on_quicknav_fs_changed)
        grid_osd.addWidget(_toggle(self.chk_quicknav_fs), 3, 0, 1, 2)

        self.chk_streamer = QCheckBox("Clean Feed (Hide All Overlays)")
        self.chk_streamer.setToolTip("Hides mouse cursor, HUD and overlays for clean recordings.")
        self.chk_streamer.setChecked(self.saved_cfg.get("streamer_mode", False))
        self.chk_streamer.toggled.connect(lambda val: save_settings({"streamer_mode": val}))
        self.chk_streamer.toggled.connect(lambda _val: self._update_osd_controls())
        grid_osd.addWidget(_toggle(self.chk_streamer), 4, 0, 1, 2)
        lay_video.addWidget(card_osd)
        lay_video.addStretch(1)
        self._update_osd_controls()

        # --- Video Recording Card ---
        self.lbl_rec_status = QLabel("Standby")
        self.lbl_rec_status.setObjectName("fieldLabel")
        card_rec, grid_rec = _section("VIDEO RECORDING", "#FF6B7A", self.lbl_rec_status)
        grid_rec.setColumnStretch(0, 2)
        grid_rec.setColumnStretch(1, 1)

        self.combo_rec_fps = _shrinkable(QComboBox())
        screen_hz = 0.0
        try:
            cur_scr = self.screen()
            if cur_scr is not None:
                screen_hz = float(cur_scr.refreshRate() or 0.0)
            if screen_hz <= 0.0:
                app_inst = QApplication.instance()
                if app_inst is not None:
                    screen_hz = max(
                        (float(s.refreshRate() or 0.0) for s in app_inst.screens()),
                        default=0.0,
                    )
        except Exception:
            screen_hz = 0.0
        for text, key in everlive_recorder.fps_options_for_refresh(screen_hz):
            self.combo_rec_fps.addItem(text, key)
        rfps_idx = self.combo_rec_fps.findData(self.saved_cfg.get("rec_fps", "auto"))
        if rfps_idx >= 0:
            self.combo_rec_fps.setCurrentIndex(rfps_idx)
        self.combo_rec_fps.setToolTip(
            "Target output frame rate (filtered to your display's refresh rate)."
        )
        self.combo_rec_fps.currentIndexChanged.connect(
            lambda *_: save_settings({"rec_fps": self.combo_rec_fps.currentData() or "auto"})
        )
        grid_rec.addWidget(_stacked_field("Frame Rate", self.combo_rec_fps), 0, 0)

        self.combo_rec_format = _shrinkable(QComboBox())
        for text, key in everlive_recorder.REC_FORMAT_OPTIONS:
            self.combo_rec_format.addItem(text, key)
        rfmt_idx = self.combo_rec_format.findData(self.saved_cfg.get("rec_format", "mkv"))
        if rfmt_idx >= 0:
            self.combo_rec_format.setCurrentIndex(rfmt_idx)
        self.combo_rec_format.setToolTip(
            "MKV survives unexpected power loss; MP4 enables faststart."
        )
        self.combo_rec_format.currentIndexChanged.connect(
            lambda *_: save_settings({"rec_format": self.combo_rec_format.currentData() or "mkv"})
        )
        grid_rec.addWidget(_stacked_field("Format", self.combo_rec_format), 0, 1)

        self.combo_rec_source = _shrinkable(QComboBox())
        for text, key in everlive_recorder.REC_SOURCE_OPTIONS:
            self.combo_rec_source.addItem(text, key)
        rsrc_idx = self.combo_rec_source.findData(self.saved_cfg.get("rec_source", "auto"))
        if rsrc_idx >= 0:
            self.combo_rec_source.setCurrentIndex(rsrc_idx)
        self.combo_rec_source.setToolTip(
            "Direct Hardware (SHM) records clean HDMI without OSD; "
            "Gaming Viewport records rendered post-FrameGen output (120-240 FPS)."
        )
        self.combo_rec_source.currentIndexChanged.connect(
            lambda *_: save_settings({"rec_source": self.combo_rec_source.currentData() or "auto"})
        )
        grid_rec.addWidget(_stacked_field("Capture Source", self.combo_rec_source), 1, 0, 1, 2)

        self.combo_rec_encoder = _shrinkable(QComboBox())
        for text, key in everlive_recorder.REC_ENCODER_OPTIONS:
            self.combo_rec_encoder.addItem(text, key)
        renc_idx = self.combo_rec_encoder.findData(self.saved_cfg.get("rec_encoder", "auto"))
        if renc_idx >= 0:
            self.combo_rec_encoder.setCurrentIndex(renc_idx)
        self.combo_rec_encoder.setToolTip(
            "Video encoder backend. Auto prefers GPU hardware (NVENC / VAAPI) with CPU fallback."
        )
        self.combo_rec_encoder.currentIndexChanged.connect(
            lambda *_: save_settings(
                {"rec_encoder": self.combo_rec_encoder.currentData() or "auto"}
            )
        )
        grid_rec.addWidget(_stacked_field("Encoder", self.combo_rec_encoder), 2, 0, 1, 2)

        self.combo_rec_audio = _shrinkable(QComboBox())
        for text, key in everlive_recorder.REC_AUDIO_OPTIONS:
            self.combo_rec_audio.addItem(text, key)
        raud_idx = self.combo_rec_audio.findData(self.saved_cfg.get("rec_audio", "everlive"))
        if raud_idx >= 0:
            self.combo_rec_audio.setCurrentIndex(raud_idx)
        self.combo_rec_audio.setToolTip(
            "Choose whether recordings capture only isolated EverLive HDMI "
            "audio (no Discord/desktop sounds), full desktop audio, or mute audio."
        )
        self.combo_rec_audio.currentIndexChanged.connect(
            lambda *_: save_settings(
                {"rec_audio": self.combo_rec_audio.currentData() or "everlive"}
            )
        )
        grid_rec.addWidget(_stacked_field("Audio Track", self.combo_rec_audio), 3, 0, 1, 2)

        self.combo_rec_quality = _shrinkable(QComboBox())
        for text, key in everlive_recorder.REC_QUALITY_OPTIONS:
            self.combo_rec_quality.addItem(text, key)
        rqual_idx = self.combo_rec_quality.findData(self.saved_cfg.get("rec_quality", "high"))
        if rqual_idx >= 0:
            self.combo_rec_quality.setCurrentIndex(rqual_idx)
        self.combo_rec_quality.setToolTip("Constant quantizer / CRF quality target.")
        self.combo_rec_quality.currentIndexChanged.connect(
            lambda *_: save_settings(
                {"rec_quality": self.combo_rec_quality.currentData() or "high"}
            )
        )
        grid_rec.addWidget(_stacked_field("Quality", self.combo_rec_quality), 4, 0, 1, 2)

        rec_dir_box = QWidget()
        rec_dir_lay = QHBoxLayout(rec_dir_box)
        rec_dir_lay.setContentsMargins(0, 0, 0, 0)
        rec_dir_lay.setSpacing(6)
        rec_dir_frame = QFrame()
        rec_dir_frame.setObjectName("sourceGroup")
        rec_dir_frame.setFixedHeight(ui_theme.INPUT_H)
        rec_dir_frame_lay = QHBoxLayout(rec_dir_frame)
        rec_dir_frame_lay.setContentsMargins(10, 0, 10, 0)
        rec_dir_val = (
            self.saved_cfg.get("rec_dir", "").strip() or everlive_recorder.default_recording_dir()
        )
        self.edit_rec_dir = QLabel(_format_rec_dir_display(rec_dir_val))
        self.edit_rec_dir.setObjectName("fieldLabel")
        self.edit_rec_dir.setToolTip(rec_dir_val)
        self.edit_rec_dir.setSizePolicy(QSizePolicy.Ignored, QSizePolicy.Preferred)
        rec_dir_frame_lay.addWidget(self.edit_rec_dir, 1)
        rec_dir_lay.addWidget(rec_dir_frame, 1)

        btn_rec_browse = QPushButton("Browse…")
        btn_rec_browse.setObjectName("btnGhost")
        btn_rec_browse.setFixedHeight(ui_theme.BUTTON_H)
        btn_rec_browse.setCursor(Qt.PointingHandCursor)
        btn_rec_browse.setToolTip("Choose recording output folder")
        btn_rec_browse.clicked.connect(self._browse_recording_dir)
        rec_dir_lay.addWidget(btn_rec_browse, 0)

        btn_rec_open = IconButton(
            "folder", "Open recordings folder", size=ui_theme.BUTTON_H, icon_size=15
        )
        btn_rec_open.clicked.connect(self._open_recording_dir)
        rec_dir_lay.addWidget(btn_rec_open, 0)

        grid_rec.addWidget(_stacked_field("Output Folder", rec_dir_box), 5, 0, 1, 2)

        self.rec_progress_frame = QFrame()
        self.rec_progress_frame.setStyleSheet(
            f"QFrame {{ background-color: {ui_theme.SURFACE_SUNKEN};"
            f" border: 1px solid {ui_theme.BORDER}; border-radius: 8px; }}"
        )
        rec_prog_lay = QVBoxLayout(self.rec_progress_frame)
        rec_prog_lay.setContentsMargins(10, 8, 10, 8)
        rec_prog_lay.setSpacing(6)
        self.lbl_rec_take = QLabel("")
        self.lbl_rec_take.setStyleSheet(
            f"color: {ui_theme.TEXT_MUTED}; font-family: {ui_theme.MONO_STACK};"
            " font-size: 11px; font-weight: 600; border: none;"
        )
        rec_prog_lay.addWidget(self.lbl_rec_take)
        self.lbl_rec_cards = QLabel("")
        self.lbl_rec_cards.setWordWrap(True)
        self.lbl_rec_cards.setStyleSheet(
            f"color: {ui_theme.TEXT}; font-family: {ui_theme.MONO_STACK};"
            " font-size: 11.5px; border: none;"
        )
        rec_prog_lay.addWidget(self.lbl_rec_cards)
        self.btn_rec_stop_all = QPushButton("Stop All Recordings")
        self.btn_rec_stop_all.setObjectName("btnLaunchStop")
        self.btn_rec_stop_all.setFixedHeight(ui_theme.BUTTON_H)
        self.btn_rec_stop_all.setCursor(Qt.PointingHandCursor)
        self.btn_rec_stop_all.clicked.connect(self.stop_recording)
        self.btn_rec_stop_all.setVisible(False)
        rec_prog_lay.addWidget(self.btn_rec_stop_all)
        self.rec_progress_frame.setVisible(False)
        grid_rec.addWidget(self.rec_progress_frame, 6, 0, 1, 2)

        lay_rec.addWidget(card_rec)

        # --- Picture-in-Picture (PiP) Overlay Card ---
        pip_cfg = everlive_cam.normalize_settings(self.saved_cfg)
        self._ensure_cam()
        card_pip, grid_pip = _section("PICTURE-IN-PICTURE (PiP)", "#7AB8FF")
        grid_pip.setColumnStretch(0, 1)
        grid_pip.setColumnStretch(1, 1)

        self.chk_pip = QCheckBox("Enable Overlay (PiP)")
        self.chk_pip.setToolTip(
            "Shows a webcam or 2nd capture source in a corner of the main card's picture "
            "and adds it to recordings. OBS can use it too: "
            f"LD_PRELOAD={everlive_cam.CAM_PRELOAD}, {everlive_cam.CAM_NODE}."
        )
        self.chk_pip.setChecked(bool(pip_cfg["pip_enabled"]))
        self.chk_pip.toggled.connect(self.on_pip_toggled)
        grid_pip.addWidget(_toggle(self.chk_pip), 0, 0, 1, 2)

        self.combo_pip_device = _shrinkable(QComboBox())
        self.combo_pip_device.addItem("First available capture device", "")
        for path, name in everlive_cam.list_webcams(self._cam.camd):
            self.combo_pip_device.addItem(f"{name} ({path})", path)
        dev_idx = self.combo_pip_device.findData(pip_cfg["pip_device"])
        if dev_idx < 0 and pip_cfg["pip_device"]:
            self.combo_pip_device.addItem(pip_cfg["pip_device"], pip_cfg["pip_device"])
            dev_idx = self.combo_pip_device.count() - 1
        self.combo_pip_device.setCurrentIndex(max(0, dev_idx))
        self.combo_pip_device.currentIndexChanged.connect(
            lambda *_: self._pip_setting_changed(
                {"pip_device": self.combo_pip_device.currentData() or ""}, restart=True
            )
        )
        grid_pip.addWidget(_stacked_field("Overlay Source", self.combo_pip_device), 1, 0, 1, 2)

        self.combo_pip_mode = _shrinkable(QComboBox())
        for text, key in everlive_cam.PIP_MODE_OPTIONS:
            self.combo_pip_mode.addItem(text, key)
        mode_idx = self.combo_pip_mode.findData(pip_cfg["pip_mode"])
        self.combo_pip_mode.setCurrentIndex(max(0, mode_idx))
        self.combo_pip_mode.setToolTip(
            "Overlay capture mode. 720p is plenty for a corner overlay; "
            "60 FPS halves the capture frame delay."
        )
        self.combo_pip_mode.currentIndexChanged.connect(
            lambda *_: self._pip_setting_changed(
                {"pip_mode": self.combo_pip_mode.currentData()}, restart=True
            )
        )
        grid_pip.addWidget(_stacked_field("Mode", self.combo_pip_mode), 2, 0, 1, 2)

        self.combo_pip_corner = _shrinkable(QComboBox())
        for text, key in everlive_cam.PIP_CORNER_OPTIONS:
            self.combo_pip_corner.addItem(text, key)
        self.combo_pip_corner.setCurrentIndex(
            max(0, self.combo_pip_corner.findData(pip_cfg["pip_corner"]))
        )
        self.combo_pip_corner.currentIndexChanged.connect(
            lambda *_: self._pip_setting_changed(
                {"pip_corner": self.combo_pip_corner.currentData()}
            )
        )
        grid_pip.addWidget(_stacked_field("Corner", self.combo_pip_corner), 3, 0)

        self.combo_pip_size = _shrinkable(QComboBox())
        for text, key in everlive_cam.PIP_SIZE_OPTIONS:
            self.combo_pip_size.addItem(text, key)
        size_idx = self.combo_pip_size.findData(pip_cfg["pip_size"])
        self.combo_pip_size.setCurrentIndex(size_idx if size_idx >= 0 else 1)
        self.combo_pip_size.currentIndexChanged.connect(
            lambda *_: self._pip_setting_changed({"pip_size": self.combo_pip_size.currentData()})
        )
        grid_pip.addWidget(_stacked_field("Size", self.combo_pip_size), 3, 1)

        if not self._cam.available:
            for w in (self.chk_pip, self.combo_pip_device, self.combo_pip_mode, self.btn_pip):
                w.setEnabled(False)
            self.chk_pip.setToolTip("PiP overlay bridge not built: run 'make cam'.")
            self.btn_pip.setToolTip("PiP overlay bridge not built: run 'make cam'.")

        lay_rec.addWidget(card_pip)

        # --- Device Hardware Controls Card ---
        self.lbl_cam_ctrl_status = QLabel("")
        self.lbl_cam_ctrl_status.setObjectName("fieldLabel")
        card_cam_ctrl, grid_cam_ctrl = _section(
            "DEVICE CONTROLS", "#F472B6", self.lbl_cam_ctrl_status
        )
        grid_cam_ctrl.setColumnStretch(0, 1)
        grid_cam_ctrl.setColumnStretch(1, 1)
        self._card_cam_ctrl = card_cam_ctrl
        self._grid_cam_ctrl = grid_cam_ctrl

        cam_ctrl_bar = QHBoxLayout()
        cam_ctrl_bar.setContentsMargins(0, 0, 0, 4)
        self.btn_cam_reset = QPushButton("Reset Defaults")
        self.btn_cam_reset.setObjectName("btnGhost")
        self.btn_cam_reset.setFixedHeight(ui_theme.BUTTON_H)
        self.btn_cam_reset.setCursor(Qt.PointingHandCursor)
        self.btn_cam_reset.setToolTip("Reset all hardware settings to factory defaults")
        self.btn_cam_reset.clicked.connect(self._reset_camera_controls)
        cam_ctrl_bar.addWidget(self.btn_cam_reset, 1)

        self.btn_cam_refresh = IconButton(
            "rotate",
            "Reload hardware controls from device",
            size=ui_theme.BUTTON_H,
            icon_size=15,
        )
        self.btn_cam_refresh.clicked.connect(self._refresh_camera_controls)
        cam_ctrl_bar.addWidget(self.btn_cam_refresh, 0)
        grid_cam_ctrl.addLayout(cam_ctrl_bar, 0, 0, 1, 2)

        self._cam_ctrl_widgets = {}
        self._cam_ctrl_container = QWidget()
        self._cam_ctrl_layout = QGridLayout(self._cam_ctrl_container)
        self._cam_ctrl_layout.setContentsMargins(0, 0, 0, 0)
        self._cam_ctrl_layout.setSpacing(6)
        self._cam_ctrl_layout.setColumnStretch(0, 1)
        self._cam_ctrl_layout.setColumnStretch(1, 1)
        grid_cam_ctrl.addWidget(self._cam_ctrl_container, 1, 0, 1, 2)

        lay_rec.addWidget(card_cam_ctrl)
        self._refresh_camera_controls()
        lay_rec.addStretch(1)

        # =============================================================
        # INTEGRATIONS TAB: OBS, VIRTUAL CAMERA, PRELOAD & AUDIO ROUTING
        # =============================================================
        self.btn_int_refresh = IconButton(
            "rotate",
            "Re-check OBS, virtual camera, preload and audio routing status",
            size=24,
            icon_size=12,
        )
        self.btn_int_refresh.clicked.connect(
            lambda: self._refresh_integrations_view(probe_audio=True)
        )
        card_int_status, grid_int_status = _section(
            "INTEGRATIONS STATUS", "#5ED4B2", self.btn_int_refresh
        )
        grid_int_status.setColumnStretch(0, 1)
        self._integration_rows = {}
        for row_idx, (key, title) in enumerate(
            (
                ("obs", "OBS Studio"),
                ("preload", "Preload Camera"),
                ("loopback", "V4L2 Loopback"),
                ("audio_tap", "Audio Routing"),
            )
        ):
            int_row = QFrame()
            int_row.setObjectName("integrationRow")
            int_lay = QHBoxLayout(int_row)
            int_lay.setContentsMargins(10, 8, 10, 8)
            int_lay.setSpacing(8)

            text_col = QVBoxLayout()
            text_col.setContentsMargins(0, 0, 0, 0)
            text_col.setSpacing(2)
            lbl_name = QLabel(title)
            lbl_name.setObjectName("integrationName")
            lbl_detail = QLabel("Checking…")
            lbl_detail.setObjectName("hintText")
            lbl_detail.setWordWrap(True)
            text_col.addWidget(lbl_name)
            text_col.addWidget(lbl_detail)
            int_lay.addLayout(text_col, 1)

            chip = StatusChip("Checking", "idle", height=24)
            int_lay.addWidget(chip, 0, Qt.AlignVCenter)
            grid_int_status.addWidget(int_row, row_idx, 0)
            self._integration_rows[key] = (lbl_detail, chip)
        lay_integrations.addWidget(card_int_status)

        # --- OBS Studio Setup Card ---
        card_obs_setup, grid_obs_setup = _section("OBS STUDIO SETUP", "#38BDF8")
        grid_obs_setup.setColumnStretch(0, 1)

        self.lbl_obs_detected = _hint("Checking OBS installation…")
        grid_obs_setup.addWidget(self.lbl_obs_detected, 0, 0)

        self.txt_obs_snippet = QTextEdit()
        self.txt_obs_snippet.setObjectName("setupSnippet")
        self.txt_obs_snippet.setReadOnly(True)
        self.txt_obs_snippet.setLineWrapMode(QTextEdit.WidgetWidth)
        self.txt_obs_snippet.setWordWrapMode(QTextOption.WrapAtWordBoundaryOrAnywhere)
        self.txt_obs_snippet.setHorizontalScrollBarPolicy(Qt.ScrollBarAlwaysOff)
        self.txt_obs_snippet.setFixedHeight(88)
        grid_obs_setup.addWidget(self.txt_obs_snippet, 1, 0)

        obs_action_row = QHBoxLayout()
        obs_action_row.setContentsMargins(0, 0, 0, 0)
        obs_action_row.setSpacing(6)
        self.btn_copy_obs_snippet = QPushButton("Copy Snippet")
        self.btn_copy_obs_snippet.setObjectName("btnGhost")
        self.btn_copy_obs_snippet.setCursor(Qt.PointingHandCursor)
        self.btn_copy_obs_snippet.setFixedHeight(ui_theme.BUTTON_H)
        self.btn_copy_obs_snippet.clicked.connect(self._copy_obs_snippet)
        obs_action_row.addWidget(self.btn_copy_obs_snippet, 1)

        self.btn_obs_quick_shortcut = QPushButton("Create Shortcut")
        self.btn_obs_quick_shortcut.setObjectName("btnPrimary")
        self.btn_obs_quick_shortcut.setCursor(Qt.PointingHandCursor)
        self.btn_obs_quick_shortcut.setFixedHeight(ui_theme.BUTTON_H)
        self.btn_obs_quick_shortcut.clicked.connect(self._create_obs_shortcut)
        obs_action_row.addWidget(self.btn_obs_quick_shortcut, 1)
        grid_obs_setup.addLayout(obs_action_row, 2, 0)

        obs_links_row = QHBoxLayout()
        obs_links_row.setContentsMargins(0, 0, 0, 0)
        obs_links_row.setSpacing(6)
        self.btn_obs_guide = QPushButton("docs/OBS.md")
        self.btn_obs_guide.setObjectName("btnGhost")
        self.btn_obs_guide.setCursor(Qt.PointingHandCursor)
        self.btn_obs_guide.setFixedHeight(ui_theme.BUTTON_H)
        self.btn_obs_guide.setToolTip("Open docs/OBS.md for full OBS and PiP workflows.")
        self.btn_obs_guide.clicked.connect(
            lambda: QDesktopServices.openUrl(QUrl(app_integrations.OBS_GUIDE_URL))
        )
        obs_links_row.addWidget(self.btn_obs_guide, 1)

        self.btn_obs_troubleshooting = QPushButton("Troubleshooting")
        self.btn_obs_troubleshooting.setObjectName("btnGhost")
        self.btn_obs_troubleshooting.setCursor(Qt.PointingHandCursor)
        self.btn_obs_troubleshooting.setFixedHeight(ui_theme.BUTTON_H)
        self.btn_obs_troubleshooting.setToolTip(
            "Open docs/TROUBLESHOOTING.md (OBS black screen & preload troubleshooting)."
        )
        self.btn_obs_troubleshooting.clicked.connect(
            lambda: QDesktopServices.openUrl(QUrl(app_integrations.OBS_TROUBLESHOOTING_URL))
        )
        obs_links_row.addWidget(self.btn_obs_troubleshooting, 1)
        grid_obs_setup.addLayout(obs_links_row, 3, 0)
        lay_integrations.addWidget(card_obs_setup)

        # --- Virtual Camera & Audio Routing Card ---
        card_obs, grid_obs = _section("VIRTUAL CAMERA & AUDIO ROUTING", "#5ED4B2")
        grid_obs.setColumnStretch(0, 1)

        self.chk_audio_tap = QCheckBox("Virtual Audio Track (PipeWire)")
        self.chk_audio_tap.setToolTip(
            "Publishes the mixed HDMI audio (L-PCM and decoded AC-3/DTS) "
            f"to the PipeWire sink '{AUDIO_TAP_NODE}'. In OBS add "
            "'Monitor of EverLive Capture Audio' as its own audio source."
        )
        self.chk_audio_tap.setChecked(bool(self.saved_cfg.get("audio_tap", False)))
        self.chk_audio_tap.toggled.connect(self._on_audio_tap_toggled)
        if not self.vfio_mode:
            self.chk_audio_tap.setChecked(False)
            self.chk_audio_tap.setEnabled(False)
        grid_obs.addWidget(_toggle(self.chk_audio_tap), 0, 0)

        v4l2_nodes = tuple(getattr(self.card_profile, "v4l2_nodes", ()) or ())
        has_loopback_node = bool(v4l2_nodes) and any(os.path.exists(n) for n in v4l2_nodes)
        self.chk_v4l2 = QCheckBox("Legacy V4L2 Loopback")
        self.chk_v4l2.setChecked(
            bool(self.saved_cfg.get("v4l2_loopback", False) and has_loopback_node)
        )
        self.chk_v4l2.toggled.connect(self.on_v4l2_toggled)
        row_v4l2 = _toggle(self.chk_v4l2)
        v4l2_row = QHBoxLayout()
        v4l2_row.setContentsMargins(0, 0, 0, 0)
        v4l2_row.setSpacing(6)
        v4l2_row.addWidget(row_v4l2, 1)
        lbl_v4l2_obsolete = QLabel("Legacy")
        lbl_v4l2_obsolete.setObjectName("legacyBadge")
        lbl_v4l2_obsolete.setFixedHeight(18)
        lbl_v4l2_obsolete.setToolTip(
            "PipeWire and the LD_PRELOAD shim cover OBS, Discord and "
            "browsers without a kernel module."
        )
        v4l2_row.addWidget(lbl_v4l2_obsolete, 0, Qt.AlignVCenter)
        grid_obs.addLayout(v4l2_row, 1, 0)

        self.lbl_routing_note = _hint("")
        grid_obs.addWidget(self.lbl_routing_note, 2, 0)
        lay_integrations.addWidget(card_obs)

        # --- Preload App Launchers Card ---
        card_camera, grid_camera = _section("PRELOAD APP LAUNCHERS", "#5ED4B2")
        grid_camera.setColumnStretch(0, 1)
        self._card_preload_launchers = card_camera

        self.lbl_preload_launcher_summary = _hint(
            "Create separate per-app launchers for OBS, Discord and "
            "browsers, or run the installer with --with-preload. Each "
            "shortcut sets LD_PRELOAD for one process; session-wide "
            "LD_PRELOAD is never used."
        )
        grid_camera.addWidget(self.lbl_preload_launcher_summary, 0, 0)

        self.btn_app_shortcuts = QPushButton("Manage App Shortcuts…")
        self.btn_app_shortcuts.setObjectName("btnGhost")
        self.btn_app_shortcuts.setCursor(Qt.PointingHandCursor)
        self.btn_app_shortcuts.setFixedHeight(ui_theme.BUTTON_H)
        self.btn_app_shortcuts.setSizePolicy(QSizePolicy.Expanding, QSizePolicy.Fixed)
        self.btn_app_shortcuts.setToolTip(
            "Create reversible OBS/Discord/browser launchers that use the "
            "module-free virtual camera."
        )
        self.btn_app_shortcuts.clicked.connect(self._open_app_shortcuts)
        grid_camera.addWidget(self.btn_app_shortcuts, 1, 0)
        lay_integrations.addWidget(card_camera)
        lay_integrations.addStretch(1)

        # =============================================================
        # SYSTEM TAB: HARDWARE, APP BEHAVIOR & KEYBOARD SHORTCUTS
        # =============================================================
        card_hw, grid_hw = _section("HARDWARE RGB LED", "#F287A7")
        grid_hw.setColumnStretch(0, 1)
        self._card_led = card_hw

        self.combo_led = _shrinkable(QComboBox())
        self.combo_led.setIconSize(QSize(14, 14))
        for name, val in LED_MODES.items():
            icon = create_led_icon(val)
            if icon:
                self.combo_led.addItem(icon, name, val)
            else:
                self.combo_led.addItem(name, val)

        saved_led = self.saved_cfg.get("led_mode", None)
        if self.vfio_mode:
            led_mode = saved_led if isinstance(saved_led, int) and 0 <= saved_led <= 9 else 4
            idx = self.combo_led.findData(led_mode)
            if idx >= 0:
                self.combo_led.setCurrentIndex(idx)
            will_autostart = (
                self._headless_start
                or self.saved_cfg.get("autostart", False)
                or getattr(self.streamer, "_cli_autostart", False)
            )
            if isinstance(saved_led, int) and 0 <= saved_led <= 9 and not will_autostart:
                if self.duo_mode:
                    if _vfio_streamer_running():
                        set_gc570d_led(saved_led)
                elif self.model == MODEL_GC573:
                    # everlive_userd is the GC573's standby daemon; other
                    # cards must not start it.
                    set_vfio_led(saved_led)
        else:
            if saved_led is not None and isinstance(saved_led, int) and 0 <= saved_led <= 7:
                write_led_mode(saved_led)
                idx = self.combo_led.findData(saved_led)
                if idx >= 0:
                    self.combo_led.setCurrentIndex(idx)
            else:
                curr_led = read_led_mode()
                if curr_led >= 0:
                    idx = self.combo_led.findData(curr_led)
                    if idx >= 0:
                        self.combo_led.setCurrentIndex(idx)
                else:
                    self.combo_led.setEnabled(False)
        self.combo_led.currentIndexChanged.connect(self.on_led_changed)
        grid_hw.addWidget(_stacked_field("Card RGB LED", self.combo_led), 0, 0, 1, 2)
        if self.uvc_mode:
            card_hw.setVisible(False)
        lay_app.addWidget(card_hw)
        # nosec B603
        if self.uvc_mode and _gc553g2_control is not None:
            card_uvc, grid_uvc = _section("GC553G2 · USB / HDMI 2.1", "#38BDF8")
            grid_uvc.setColumnStretch(0, 1)

            self.lbl_gc553_status = QLabel("USB UVC (07ca:2553) · Click Refresh for AT/HDMI status")
            self.lbl_gc553_status.setObjectName("hintText")
            self.lbl_gc553_status.setWordWrap(True)
            self.lbl_gc553_input = QLabel("HDMI input status unknown")
            self.lbl_gc553_input.setObjectName("hintText")
            self.lbl_gc553_input.setWordWrap(True)
            usb_status = QVBoxLayout()
            usb_status.addWidget(self.lbl_gc553_status)
            usb_status.addWidget(self.lbl_gc553_input)
            grid_uvc.addLayout(usb_status, 0, 0, 1, 2)

            btn_uvc_row = QHBoxLayout()
            btn_uvc_row.setContentsMargins(0, 0, 0, 0)
            btn_uvc_row.setSpacing(6)
            self.btn_gc553_refresh = QPushButton("Refresh Status")
            self.btn_gc553_refresh.setObjectName("btnGhost")
            self.btn_gc553_refresh.setFixedHeight(ui_theme.BUTTON_H)
            self.btn_gc553_refresh.clicked.connect(lambda: self._refresh_gc553_status())
            btn_uvc_row.addWidget(self.btn_gc553_refresh)

            self.btn_gc553_144 = QPushButton("Enable 120/144 Hz MJPEG")
            self.btn_gc553_144.setObjectName("btnGhost")
            self.btn_gc553_144.setFixedHeight(ui_theme.BUTTON_H)
            self.btn_gc553_144.setToolTip(
                "Switches GC553G2 USB descriptor index to expose 4K120/144 MJPEG modes."
            )
            self.btn_gc553_144.clicked.connect(self._on_gc553_enable_high_fps)
            btn_uvc_row.addWidget(self.btn_gc553_144)

            self.btn_gc553_60 = QPushButton("Restore 60 Hz")
            self.btn_gc553_60.setObjectName("btnGhost")
            self.btn_gc553_60.setFixedHeight(ui_theme.BUTTON_H)
            self.btn_gc553_60.setToolTip("Restores GC553G2 default USB descriptor index 0 (60 Hz).")
            self.btn_gc553_60.clicked.connect(self._on_gc553_restore_60hz)
            btn_uvc_row.addWidget(self.btn_gc553_60)

            self.btn_gc553_cancel = QPushButton("Cancel")
            self.btn_gc553_cancel.setObjectName("btnGhost")
            self.btn_gc553_cancel.setFixedHeight(ui_theme.BUTTON_H)
            self.btn_gc553_cancel.setVisible(False)
            self.btn_gc553_cancel.setToolTip("Cancel pending GC553G2 USB/AT operation.")
            self.btn_gc553_cancel.clicked.connect(self._cancel_gc553_task)
            btn_uvc_row.addWidget(self.btn_gc553_cancel)
            grid_uvc.addLayout(btn_uvc_row, 1, 0, 1, 2)

            self.combo_gc553_preset = _shrinkable(QComboBox())
            for label, key in [
                ("HDMI 2.1 (4K144)", "2.1-144"),
                ("HDMI 2.1 (4K120)", "2.1-120"),
                ("HDMI 2.0", "2.0"),
            ]:
                self.combo_gc553_preset.addItem(label, key)
            self.combo_gc553_preset.setPlaceholderText("HDMI preset unknown")
            self.combo_gc553_preset.setCurrentIndex(-1)
            self.combo_gc553_preset.activated.connect(self._on_gc553_hdmi_preset)
            grid_uvc.addWidget(_stacked_field("HDMI Preset", self.combo_gc553_preset), 2, 0, 1, 2)

            self.combo_gc553_edid = _shrinkable(QComboBox())
            for label, key in [("Merge", "merge"), ("Copy", "copy"), ("Internal", "internal")]:
                self.combo_gc553_edid.addItem(label, key)
            self.combo_gc553_edid.setPlaceholderText("EDID mode unknown")
            self.combo_gc553_edid.setCurrentIndex(-1)
            self.combo_gc553_edid.activated.connect(self._on_gc553_edid_mode)
            grid_uvc.addWidget(_stacked_field("EDID Mode", self.combo_gc553_edid), 3, 0, 1, 2)

            self.chk_gc553_hdcp = QCheckBox("HDCP Detection")
            self.chk_gc553_hdcp.toggled.connect(self._on_gc553_hdcp)
            grid_uvc.addWidget(_toggle(self.chk_gc553_hdcp), 4, 0, 1, 2)

            self.chk_gc553_hdr_sdr = QCheckBox("HW HDR-to-SDR")
            self.chk_gc553_hdr_sdr.toggled.connect(self._on_gc553_hdr_to_sdr)
            grid_uvc.addWidget(_toggle(self.chk_gc553_hdr_sdr), 5, 0, 1, 2)

            self.combo_gc553_rgb = _shrinkable(QComboBox())
            for label, key in [
                ("Autonomous", "autonomous"),
                ("EverLive Pink", "#F287A7"),
                ("Cyber Cyan", "#38BDF8"),
                ("Neon Violet", "#BB96F3"),
                ("Off", "#000000"),
            ]:
                self.combo_gc553_rgb.addItem(label, key)
            self.combo_gc553_rgb.activated.connect(self._on_gc553_rgb)
            grid_uvc.addWidget(_stacked_field("LampArray RGB", self.combo_gc553_rgb), 6, 0, 1, 2)

            lay_app.addWidget(card_uvc)
            QTimer.singleShot(250, lambda: self._refresh_gc553_status(include_at=False))

        card_app, grid_app = _section("WINDOW & STARTUP", "#38BDF8")
        grid_app.setColumnStretch(0, 1)

        self.chk_vsync = QCheckBox("VSync (Display Pacing)")
        self.chk_vsync.setChecked(self.saved_cfg.get("vsync", self.enable_vsync))
        self.chk_vsync.toggled.connect(lambda val: save_settings({"vsync": val}))
        grid_app.addWidget(_toggle(self.chk_vsync), 0, 0)

        self.chk_fullscreen = QCheckBox("Fullscreen on Launch")
        self.chk_fullscreen.setChecked(self.saved_cfg.get("fullscreen", False))
        self.chk_fullscreen.toggled.connect(lambda val: save_settings({"fullscreen": val}))
        grid_app.addWidget(_toggle(self.chk_fullscreen), 1, 0)

        self.chk_autostart = QCheckBox("Auto-start Stream on Launch")
        self.chk_autostart.setChecked(self.saved_cfg.get("autostart", False))
        self.chk_autostart.toggled.connect(lambda val: save_settings({"autostart": val}))
        grid_app.addWidget(_toggle(self.chk_autostart), 2, 0)

        self.chk_tray = QCheckBox("Close to System Tray")
        self.chk_tray.setToolTip(
            "Closing with [X] hides the Console Hub window into the system "
            "tray so it does not clutter Alt-Tab."
        )
        self.chk_tray.setChecked(bool(self.saved_cfg.get("minimize_to_tray", True)))
        self.chk_tray.toggled.connect(lambda val: save_settings({"minimize_to_tray": val}))
        grid_app.addWidget(_toggle(self.chk_tray), 3, 0)

        self.chk_reduced_motion = QCheckBox("Reduced Motion")
        self.chk_reduced_motion.setToolTip("Disable animated transitions on switches and overlays.")
        rm_enabled = bool(self.saved_cfg.get("reduced_motion", False))
        self.chk_reduced_motion.setChecked(rm_enabled)
        ToggleSwitch.set_global_reduced_motion(rm_enabled)
        self.chk_reduced_motion.toggled.connect(self._on_reduced_motion_toggled)
        grid_app.addWidget(_toggle(self.chk_reduced_motion), 4, 0)

        if self.vfio_mode:
            self.chk_fullscreen.setToolTip(
                "Starts in Cinema Fullscreen (embedded) or SDL Fullscreen (pop-out). "
                "Press F / F11 or double-click the video stage to toggle at runtime."
            )
            self.chk_vsync.setToolTip("Paces SDL2 presentation to the display refresh rate.")
            self.chk_streamer.setToolTip(
                "Clean feed: hides the on-screen stats overlay and the "
                "mouse cursor in the game window (Tab/'o' toggles at runtime)."
            )
        lay_app.addWidget(card_app)

        # --- Background capture service ---------------------------------
        card_integrations, grid_int = _section("BACKGROUND SERVICE", "#5ED4B2")
        grid_int.setColumnStretch(0, 1)

        service_status_box = QVBoxLayout()
        service_status_box.setContentsMargins(0, 0, 0, 0)
        service_status_box.setSpacing(3)
        service_status_head = QHBoxLayout()
        service_status_head.setContentsMargins(0, 0, 0, 0)
        service_status_head.setSpacing(8)
        self.service_status_dot = StatusDot(ui_theme.TEXT_DIM, size=7)
        service_status_head.addWidget(self.service_status_dot, 0, Qt.AlignVCenter)
        self.lbl_background_service = QLabel("Checking…")
        self.lbl_background_service.setStyleSheet(
            f"color: {ui_theme.TEXT_DIM}; font-size: 13.5px; font-weight: 700;"
        )
        service_status_head.addWidget(self.lbl_background_service, 0, Qt.AlignVCenter)
        service_status_head.addStretch(1)
        service_status_box.addLayout(service_status_head)

        self.lbl_background_service_detail = _hint("")
        self.lbl_background_service_detail.setVisible(False)
        service_status_box.addWidget(self.lbl_background_service_detail)
        grid_int.addLayout(service_status_box, 0, 0, 1, 2)

        self.btn_service_install = QPushButton("Install Background Service")
        self.btn_service_install.setObjectName("btnPrimary")
        self.btn_service_install.setCursor(Qt.PointingHandCursor)
        self.btn_service_install.setFixedHeight(ui_theme.BUTTON_H)
        self.btn_service_install.setSizePolicy(QSizePolicy.Expanding, QSizePolicy.Fixed)
        self.btn_service_install.setToolTip(
            "Install a per-user systemd unit when the package did not provide one."
        )
        self.btn_service_install.clicked.connect(self._service_install)
        grid_int.addWidget(self.btn_service_install, 1, 0, 1, 2)

        self._service_installed_box = QWidget()
        installed_lay = QVBoxLayout(self._service_installed_box)
        installed_lay.setContentsMargins(0, 0, 0, 0)
        installed_lay.setSpacing(10)

        self.btn_service_toggle = QPushButton("Start Service")
        self.btn_service_toggle.setObjectName("btnPrimary")
        self.btn_service_toggle.setCursor(Qt.PointingHandCursor)
        self.btn_service_toggle.setFixedHeight(ui_theme.BUTTON_H)
        self.btn_service_toggle.setSizePolicy(QSizePolicy.Expanding, QSizePolicy.Fixed)
        self.btn_service_toggle.clicked.connect(self._on_service_start_stop_clicked)
        installed_lay.addWidget(self.btn_service_toggle)

        self.chk_service_autostart = QCheckBox("Start at Login")
        self.chk_service_autostart.setToolTip(
            "Enable or disable the background capture service at user login."
        )
        self.chk_service_autostart.toggled.connect(self._on_service_autostart_toggled)
        self._service_autostart_row = _toggle(self.chk_service_autostart)
        installed_lay.addWidget(self._service_autostart_row)

        self.chk_service_v4l2 = QCheckBox(f"Publish to {V4L2_DEFAULT_DEVICE}")
        self.chk_service_v4l2.setToolTip(
            "Pass --v4l2 to the background engine when the v4l2loopback node is available."
        )
        self._service_v4l2_row = _toggle(self.chk_service_v4l2)
        installed_lay.addWidget(self._service_v4l2_row)

        self.chk_service_audio_tap = QCheckBox("Virtual Audio Track")
        self.chk_service_audio_tap.setToolTip(
            f"Publish clean HDMI audio to the '{AUDIO_TAP_NODE}' PipeWire source for OBS."
        )
        installed_lay.addWidget(_toggle(self.chk_service_audio_tap))
        # Shown for the GC573 only (_apply_card_profile).

        secondary_row = QHBoxLayout()
        secondary_row.setContentsMargins(0, 0, 0, 0)
        secondary_row.setSpacing(6)
        self.btn_service_logs = QPushButton("View Logs")
        self.btn_service_logs.setObjectName("btnGhost")
        self.btn_service_logs.setCursor(Qt.PointingHandCursor)
        self.btn_service_logs.setFixedHeight(ui_theme.BUTTON_H)
        self.btn_service_logs.clicked.connect(self._service_logs)
        secondary_row.addWidget(self.btn_service_logs, 1)

        self.btn_service_uninstall = QPushButton("Uninstall")
        self.btn_service_uninstall.setObjectName("btnDangerGhost")
        self.btn_service_uninstall.setCursor(Qt.PointingHandCursor)
        self.btn_service_uninstall.setFixedHeight(ui_theme.BUTTON_H)
        self.btn_service_uninstall.setToolTip(
            "Remove a user-installed unit. Package-owned units are left to the package manager."
        )
        self.btn_service_uninstall.clicked.connect(self._service_uninstall)
        secondary_row.addWidget(self.btn_service_uninstall, 1)
        installed_lay.addLayout(secondary_row)

        self._service_installed_box.setVisible(False)
        grid_int.addWidget(self._service_installed_box, 2, 0, 1, 2)

        self.chk_service_v4l2.toggled.connect(lambda _checked: self._service_config_changed())
        self.chk_service_audio_tap.toggled.connect(lambda _checked: self._service_config_changed())

        if self.uvc_mode:
            card_integrations.setVisible(False)
        lay_app.addWidget(card_integrations)

        card_diag, grid_diag = _section("DIAGNOSTICS & HELP", "#BB96F3")
        grid_diag.setColumnStretch(0, 1)

        self.btn_shortcuts = QPushButton("Keyboard Shortcuts")
        self.btn_shortcuts.setObjectName("btnGhost")
        self.btn_shortcuts.setFixedHeight(ui_theme.BUTTON_H)
        self.btn_shortcuts.setCursor(Qt.PointingHandCursor)
        self.btn_shortcuts.clicked.connect(self._open_shortcuts_dialog)
        grid_diag.addWidget(self.btn_shortcuts, 0, 0)

        self.btn_diag_report = QPushButton("Copy Diagnostic Report")
        self.btn_diag_report.setObjectName("btnGhost")
        self.btn_diag_report.setFixedHeight(ui_theme.BUTTON_H)
        self.btn_diag_report.setCursor(Qt.PointingHandCursor)
        self.btn_diag_report.setToolTip(
            "Copy engine, signal, routing and service details to the clipboard for a bug report."
        )
        self.btn_diag_report.clicked.connect(self._copy_diagnostic_report)
        grid_diag.addWidget(self.btn_diag_report, 1, 0)

        self.btn_run_doctor = QPushButton("Run Diagnostics")
        self.btn_run_doctor.setObjectName("btnGhost")
        self.btn_run_doctor.setFixedHeight(ui_theme.BUTTON_H)
        self.btn_run_doctor.setCursor(Qt.PointingHandCursor)
        self.btn_run_doctor.setToolTip(
            "Run everlive-ctl doctor to check IOMMU, VFIO, permissions, "
            "PipeWire, ffmpeg and binaries."
        )
        self.btn_run_doctor.clicked.connect(self._run_doctor_diagnostics)
        grid_diag.addWidget(self.btn_run_doctor, 2, 0)

        self.btn_setup_wizard = QPushButton("Setup Wizard")
        self.btn_setup_wizard.setObjectName("btnGhost")
        self.btn_setup_wizard.setFixedHeight(ui_theme.BUTTON_H)
        self.btn_setup_wizard.setCursor(Qt.PointingHandCursor)
        self.btn_setup_wizard.setToolTip(
            "Run guided first-run onboarding: detect, bind VFIO, permissions, audio, and OBS."
        )
        self.btn_setup_wizard.clicked.connect(self._open_onboarding_dialog)
        grid_diag.addWidget(self.btn_setup_wizard, 3, 0)
        lay_app.addWidget(card_diag)
        lay_app.addStretch(1)

        workspace_layout.addWidget(self.right_dock, 0)
        self.content_layout.addWidget(self.workspace_widget, 1)

        # =============================================================
        # 3. Bottom Audio & Capture Bar
        # =============================================================
        self.bottom_box = QFrame()
        self.bottom_box.setObjectName("bottomBar")
        self.bottom_box.setFixedHeight(ui_theme.BOTTOM_BAR_HEIGHT)
        b_layout = QHBoxLayout(self.bottom_box)
        b_layout.setContentsMargins(16, 10, 16, 10)
        b_layout.setSpacing(10)

        initial_vol = int(self.saved_cfg.get("volume", 1.0) * 100)

        self.btn_mute = IconButton(
            "volume", "Mute HDMI audio", size=ui_theme.BUTTON_H, icon_size=16
        )
        self.btn_mute.clicked.connect(self.toggle_mute)
        b_layout.addWidget(self.btn_mute, 0, Qt.AlignVCenter)

        self.slider_vol = QSlider(Qt.Horizontal)
        self.slider_vol.setAccessibleName("Playback Volume")
        self.slider_vol.setAccessibleDescription("Adjust capture audio playback volume")
        self.slider_vol.setRange(0, 150)
        self.slider_vol.setFixedWidth(140)
        self.slider_vol.setToolTip(
            "Volume 0-150%. Note: Set console audio to 2-channel Linear "
            "PCM (Stereo) to avoid buffer underruns."
        )
        self.slider_vol.setValue(initial_vol)
        self.slider_vol.valueChanged.connect(self.on_volume_changed)
        self.slider_vol.sliderReleased.connect(self._on_volume_slider_released)
        b_layout.addWidget(self.slider_vol, 0, Qt.AlignVCenter)

        self.lbl_vol = QLabel(f"{initial_vol}%")
        self.lbl_vol.setFixedWidth(42)
        self.lbl_vol.setAlignment(Qt.AlignCenter)
        self.lbl_vol.setObjectName("numericValue")
        b_layout.addWidget(self.lbl_vol, 0, Qt.AlignVCenter)

        if self.vfio_mode:
            self.btn_mute.setToolTip("Mutes the SDL2 HDMI audio stream via PipeWire/PulseAudio.")
            self.slider_vol.setToolTip(
                "Sets the PipeWire volume of the userspace SDL2 HDMI audio stream."
            )

        self.lbl_audio_fmt = StatusChip("No Audio", "idle")
        self.lbl_audio_fmt.setMinimumWidth(124)
        self.lbl_audio_fmt.setToolTip(
            "Audio format detected by the userspace engine from the IT6805 / SDL2 stream log."
        )
        b_layout.addWidget(self.lbl_audio_fmt, 0, Qt.AlignVCenter)

        self.chip_bar_capture = StatusChip("Standby · No Signal", "idle", status_dot=True)
        self.chip_bar_capture.setVisible(True)
        b_layout.addWidget(self.chip_bar_capture, 0, Qt.AlignVCenter)

        self.chip_bar_record = StatusChip("Recording", "danger")
        self.chip_bar_record.setVisible(False)
        b_layout.addWidget(self.chip_bar_record, 0, Qt.AlignVCenter)

        self.btn_stop_all_rec = QPushButton("Stop All")
        self.btn_stop_all_rec.setObjectName("btnLaunchStop")
        self.btn_stop_all_rec.setFixedHeight(ui_theme.BUTTON_H)
        self.btn_stop_all_rec.setCursor(Qt.PointingHandCursor)
        self.btn_stop_all_rec.setToolTip("Stop all active recordings across every card")
        self.btn_stop_all_rec.clicked.connect(self.stop_recording)
        self.btn_stop_all_rec.setVisible(False)
        b_layout.addWidget(self.btn_stop_all_rec, 0, Qt.AlignVCenter)
        self._sync_recording_ui()

        # Device route stays available through the bar tooltip; the mockup
        # keeps the bar free of long diagnostic strings.
        if self.vfio_mode:
            self.lbl_vdev = QLabel("", self.bottom_box)
            self._update_vdev_label()
            hints_text = "F / F11 Fullscreen · Tab OSD · H HDR · P Corner · M Mute"
        else:
            if self.streamer.pw_node:
                audio_str = f"PipeWire ({self.streamer.pw_node})"
            else:
                audio_str = f"ALSA ({self.streamer.adev})"
            self.lbl_vdev = QLabel(
                f"V4L2 {self.streamer.vdev} · Audio {audio_str}", self.bottom_box
            )
            hints_text = "F / F11 Fullscreen · Tab OSD · M Mute · H Re-sync"
        self.lbl_vdev.setObjectName("footerText")
        self.lbl_vdev.setVisible(False)

        self.lbl_hints = QLabel(hints_text, self.bottom_box)
        self.lbl_hints.setObjectName("footerText")
        self.lbl_hints.setVisible(False)

        b_layout.addStretch(1)

        self.chk_popout = IconButton(
            "external",
            "Pop-out video window",
            checkable=True,
            size=ui_theme.BUTTON_H,
            icon_size=15,
        )
        self.chk_popout.setToolTip(
            "Pop the video out into a standalone SDL window. "
            "Unchecked keeps the zero-latency embedded surface."
        )
        self.chk_popout.setChecked(bool(self.saved_cfg.get("popout_window", False)))
        self.chk_popout.toggled.connect(self.on_popout_toggled)
        b_layout.addWidget(self.chk_popout, 0, Qt.AlignVCenter)

        self.btn_cinema_fs = IconButton(
            "maximize", "Cinema Fullscreen (F / F11)", size=ui_theme.BUTTON_H, icon_size=15
        )
        self.btn_cinema_fs.setToolTip(
            "Expand the embedded video stage to fullscreen (F / F11 / double-click · Esc exits)"
        )
        self.btn_cinema_fs.clicked.connect(self.toggle_cinema_fullscreen)
        b_layout.addWidget(self.btn_cinema_fs, 0, Qt.AlignVCenter)
