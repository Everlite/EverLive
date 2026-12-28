#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-2.0-only
"""IPC attachment, handoff, stream lifecycle, and status polling mixin."""

import os
import re
import signal
import time
from typing import Dict

from viewer_settings import (
    _set_stylesheet_cached,
    AUDIO_CHANNEL_KEYS,
    ASPECT_KEYS,
    AUDIO_TAP_NODE,
    FRAMEGEN_KEYS,
    MODEL_GC573,
    OSD_POSITIONS,
    OSD_POSITION_ALIASES,
    QApplication,
    QGuiApplication,
    QTimer,
    SCALE_MODES,
    V4L2_DEFAULT_DEVICE,
    _duo_service_active,
    _ev,
    _proc_running,
    _start_duo_service,
    _stop_duo_service,
    _stop_vfio_daemon,
    _terminate_vfio_streamers,
    _vfio_streamer_running,
    card_display_name,
    everlive_onboarding,
    handoff_paused_state,
    ipc_probe,
    load_settings,
    normalize_osd_position,
    save_settings,
    service_manager,
)
from viewer_audio import (
    LED_COLORS,
    default_sink_issue,
    set_audio_mute,
    set_audio_volume,
    set_vfio_led,
    write_led_mode,
)


class IpcLifecycleMixin:
    """IPC, handoff, and stream start/stop methods for MainWindow."""

    def _handoff_apply_buttons(self):
        self.btn_launch.set_icon("play")
        self.btn_launch.setEnabled(True)
        self.btn_launch.setToolTip("Take Back Capture — ask the other session to release the card")
        self.btn_studio.set_icon("stop")
        self.btn_studio.setEnabled(True)
        self.btn_studio.setToolTip(
            "Quit the paused engine instead of resuming it when the other user finishes."
        )
        self._refresh_header_labels()
        if hasattr(self, "lbl_pill"):
            self.lbl_pill.setText("○ Paused")
            self.lbl_pill.setStyleSheet(
                "background-color: #2B2212; color: #F5C84B; border: 1px solid #58431C;"
            )

    def _handoff_update(self) -> bool:
        """Track the paused marker; True while the paused view is shown."""
        state = handoff_paused_state()
        if state is None:
            if self._handoff_paused is not None:
                self._handoff_resumed()
            return False

        if self._handoff_paused is None:
            print(f"[*] Capture paused: card in use by {state['holder']}")
            # Forget the pre-pause signal so it is not shown as live.
            self.streamer._vfio_live = False
            self._handoff_paused = state
            self._handoff_apply_buttons()
        else:
            self._handoff_paused = state

        if time.time() >= self._vfio_notice_until:
            self.lbl_hero_signal.setText("Capture Paused")
            self.lbl_hero_meta.setText(
                f"Capture card is in use by {state['holder']} • "
                "resumes automatically when they finish"
            )
        if hasattr(self, "lbl_audio_fmt"):
            self._set_audio_status("No Audio")
        return True

    def _handoff_resumed(self):
        self._handoff_paused = None
        if self.streamer.is_running:
            # Our own engine restarted in place; its control socket is new.
            self._set_launch_running(True, self._launch_mode or self._last_launch_mode)
            QTimer.singleShot(400, self._ipc_try_attach)
            self._set_vfio_notice(
                "Capture Resumed", "The capture card is back with this session", seconds=5.0
            )
        else:
            self._set_launch_running(False)

    def _handoff_take_back(self):
        state = handoff_paused_state()
        if state is None:
            return
        try:
            os.kill(state["pid"], signal.SIGUSR1)
        except OSError:
            return
        self.btn_launch.setEnabled(False)
        self._set_vfio_notice(
            "Taking Back Capture",
            f"Asking {state['holder']} to release the capture card",
            seconds=8.0,
        )

    def _handoff_stop_paused(self):
        state = self._handoff_paused
        self._handoff_paused = None
        if self.streamer.is_running:
            self._stop_stream()
            return
        if state:
            try:
                os.kill(state["pid"], signal.SIGTERM)
            except OSError:
                pass
        self._set_launch_running(False)

    def _retry_audio_props(self):
        # SDL creates its sink-input only once the first HDMI audio
        # format arrives, so apply volume/mute twice.
        for delay in (1200, 3000):
            QTimer.singleShot(delay, lambda: set_audio_volume(self.slider_vol.value()))
            QTimer.singleShot(delay, lambda: set_audio_mute(self.muted))

    def _check_audio_sink(self):
        hint = default_sink_issue()
        if hint:
            print(f"[!] Audio: {hint}; the SDL2 stream will be silent.")
            self._set_vfio_notice(
                "Audio Muted", hint.capitalize() + " — unmute the system output", seconds=4.0
            )

    def _ipc_try_attach(self):
        """Attach to a running streamer (local or external)."""
        if self._ipc is None or self._ipc_shutdown:
            return
        if self._ipc.connected:
            return
        if self._ipc.try_connect():
            return
        # If a local streamer is running, or if idle watching for external streamers, retry
        if self.streamer.is_running or getattr(self, "_launch_mode", None):
            QTimer.singleShot(400, self._ipc_try_attach)
        else:
            QTimer.singleShot(2500, self, self._ipc_try_attach)

    def _on_remote_connection(self, connected: bool):
        was_remote = self._remote
        is_local = self.streamer.is_running or bool(getattr(self, "_launch_mode", None))
        self._remote = bool(connected and not is_local)
        if connected:
            self._ipc_timer.start()
            print(f"[IPC] Attached to running streamer v{self._ipc.version or '?'}")
            if self._remote:
                self._set_remote_ui(True)
            self._last_osd_cards_payload = None
            self._sync_osd_mode()
            self._poll_remote_status()
        else:
            self._ipc_timer.stop()
            self._remote_status = {}
            self._dock_pending_until = 0.0
            self._reset_remote_takeback_button()
            if was_remote:
                self._set_remote_ui(False)
            self._remote = False
            # The streamer may come back; keep watching quietly.
            if not self._ipc_shutdown and not self.streamer.is_running:
                QTimer.singleShot(2500, self, self._ipc_try_attach)

    def _reset_remote_takeback_button(self):
        if hasattr(self, "btn_remote_takeback"):
            self.btn_remote_takeback.setText("Take Back Capture")
            self.btn_remote_takeback.setEnabled(True)

    def _set_remote_ui(self, remote: bool):
        """Mirror the hub between local control and remote observation."""
        self._reset_remote_takeback_button()
        if remote:
            if hasattr(self, "lbl_pill"):
                self.lbl_pill.setText("● Remote Session")
                self.lbl_pill.setStyleSheet(
                    "background-color: #122B26; color: #5ED4B2; border: 1px solid #24584B;"
                )
            self.btn_launch.set_icon("tower-broadcast")
            self.btn_launch.setEnabled(True)
            self.btn_launch.setToolTip(
                "Remote Session Active — use Take Back Capture in the viewport to dock it here."
            )
            self.btn_studio.set_icon("tower-broadcast")
            self.btn_studio.setEnabled(False)
            self.btn_studio.setToolTip("The external engine already owns the capture card.")
            self._update_action_group_positions()
            # The LED, volume and aspect controls stay live: they now talk
            # to the running engine over the control socket.
            if hasattr(self, "combo_led"):
                self.combo_led.setEnabled(True)
            self._set_vfio_notice(
                "Remote Session",
                "Attached to the userspace streamer that owns the card — "
                "click 'Dock Video Here' for the preview",
                seconds=6.0,
            )
            self._apply_capture_controls()
            self._refresh_stage_overlay()
        else:
            self._remote_docked = False
            self._dock_pending_until = 0.0
            self._set_launch_running(False)

    def _remote_dock(self):
        """Attach the external engine's SDL window to the Hub viewport."""
        if not self._remote or self._remote_docked or self._ipc is None or not self._ipc.connected:
            return
        if self._dock_pending_until > time.time():
            return
        parent_wid = self._target_parent_winid()
        if parent_wid < 0:
            parent_wid = 0
        self._dock_pending_until = time.time() + 3.0
        if hasattr(self, "btn_remote_takeback"):
            self.btn_remote_takeback.setText("Docking…")
            self.btn_remote_takeback.setEnabled(False)
        if not self._ipc.set_mode_async("gaming", parent_wid, self._on_dock_reply):
            self._dock_pending_until = 0.0
            self._reset_remote_takeback_button()
            self._remote_takeover("Control socket closed while docking")
            return
        self._set_vfio_notice(
            "Docking Video",
            "Attaching the running capture engine to the Hub viewport…",
            seconds=3.0,
        )

    def _confirm_remote_docked(self):
        """Finalize UI state once the remote engine confirms it left headless mode."""
        self._dock_pending_until = 0.0
        self._remote_docked = True
        self._launch_mode = "gaming"
        self._last_launch_mode = "gaming"
        self._reset_remote_takeback_button()
        if hasattr(self, "video_standby_overlay"):
            self.video_standby_overlay.setVisible(False)
        if hasattr(self, "btn_launch"):
            self.btn_launch.set_icon("compress")
            self.btn_launch.setToolTip(
                "Close Preview — detach the video and keep the engine capturing headless."
            )
        self._refresh_stage_overlay()
        self._set_vfio_notice(
            "Video Docked",
            "Capture kept running — DMA, OBS and audio are uninterrupted",
            seconds=5.0,
        )
        print("[*] Remote engine docked into the Hub viewport")

    def _on_dock_reply(self, message: Dict):
        if not isinstance(message, dict):
            return
        error = message.get("error")
        result = message.get("result") or {}
        ok = isinstance(result, dict) and bool(result.get("ok"))
        if isinstance(error, dict) or not ok:
            reason = (
                error.get("message")
                if isinstance(error, dict)
                else "engine rejected the docking request"
            )
            print(f"[!] mode.set failed: {reason}")
            self._dock_pending_until = 0.0
            self._reset_remote_takeback_button()
            self._remote_takeover(reason)
            return
        # The engine queues mode.set for its render thread and replies early;
        # wait for status.get to report headless=False before confirming.
        QTimer.singleShot(250, self._poll_remote_status)

    def _remote_undock(self):
        """Return a docked external engine to headless capture."""
        if self._ipc is not None and self._ipc.connected:
            self._ipc.set_mode("headless")
        self._remote_docked = False
        self._launch_mode = "studio"
        self._last_launch_mode = "studio"
        if hasattr(self, "btn_launch"):  # nosec B110
            self.btn_launch.set_icon("display")
            self.btn_launch.setToolTip(
                "Dock Video Here — attach the running capture engine to "
                "the Hub viewport without interrupting DMA, OBS or audio."
            )
        self._refresh_stage_overlay()
        self._set_vfio_notice(
            "Preview Closed",
            "The external engine keeps capturing headless for OBS",
            seconds=5.0,
        )

    def _remote_takeover(self, reason: str = ""):
        """Stop the external engine and restart capture inside the Hub."""
        if self._takeover_pending:
            return
        self._reset_remote_takeback_button()
        self._takeover_remote_pid = (
            self._remote_status.get("pid") if isinstance(self._remote_status, dict) else None
        )
        self._takeover_pending = True
        self._takeover_tries = 0
        self._dock_pending_until = 0.0
        self._set_vfio_notice(
            "Taking Over Capture",
            ((reason + ". ") if reason else "") + "Restarting the engine in the Hub…",
            seconds=6.0,
        )
        print(f"[*] Taking over capture: {reason or 'dock unavailable'}")
        QTimer.singleShot(50, self._stop_remote_engine)

    def _stop_remote_engine(self):
        svc_active = bool(getattr(self, "_background_service_active", False))
        if not svc_active:
            try:
                svc_active = bool(service_manager.status().active)
            except Exception:
                svc_active = False
        if svc_active:
            self._background_service_was_active = True
            self._background_service_active = False
            service_manager.stop()
            print("[*] Stopped everlive.service to take over capture in the Hub.")
        if self.duo_mode and _duo_service_active():  # nosec B110
            self._service_was_active = True
            _stop_duo_service()
        if self._ipc is not None and self._ipc.connected:
            self._ipc.close()
        self._takeover_tries = 0
        QTimer.singleShot(200, self._finish_takeover)

    def _finish_takeover(self):
        # Wait for systemd/VFIO teardown without blocking the GUI thread.
        if _vfio_streamer_running() and self._takeover_tries < 40:
            self._takeover_tries += 1
            if self._takeover_tries == 8:
                # A manually-started engine: ask it to release the card.
                _terminate_vfio_streamers(getattr(self, "_takeover_remote_pid", None))
                _stop_vfio_daemon(wait_s=0.0)
            QTimer.singleShot(125, self._finish_takeover)
            return

        self._takeover_tries = 0
        self._takeover_pending = False
        self._takeover_remote_pid = None
        self._remote_docked = False
        self._launch_mode = None
        self._remote = False
        if self._ipc is not None:
            self._ipc.close()
        if _vfio_streamer_running():
            self._set_vfio_notice(
                "Handover Failed", "The external engine still owns the VFIO device", seconds=8.0
            )
            self._restore_service_after_failed_start()
            return
        self._background_service_active = False
        self.start_gaming_screen()
        if hasattr(self, "_refresh_service_status"):
            self._refresh_service_status()

    def _poll_remote_status(self):
        if self._ipc is not None and self._ipc.connected:
            self._ipc.request_status()

    def _on_remote_status(self, status: Dict):
        """Render a snapshot published by the remote streamer."""
        self._remote_status = status
        remote_headless = bool(status.get("headless"))
        if self._remote and not self.streamer.is_running:
            if self._dock_pending_until:
                if not remote_headless:
                    self._confirm_remote_docked()
                elif time.time() > self._dock_pending_until:
                    self._dock_pending_until = 0.0
                    self._reset_remote_takeback_button()
                    self._remote_takeover("Engine could not open a preview window")
                    return
                else:
                    QTimer.singleShot(250, self._poll_remote_status)
            elif self._remote_docked and remote_headless:
                self._remote_docked = False
                self._launch_mode = "studio"
                if hasattr(self, "btn_launch"):
                    self.btn_launch.set_icon("display")
                    self.btn_launch.setToolTip(
                        "Dock Video Here — attach the running capture "
                        "engine to the Hub viewport without interrupting "
                        "DMA, OBS or audio."
                    )
                self._refresh_stage_overlay()
        self._update_framegen_status(status.get("framegen") or {}, remote_headless)
        signal_info = status.get("signal") or {}
        video = status.get("video") or {}
        audio = status.get("audio") or {}
        v4l2 = status.get("v4l2") or {}

        # Always sync engine controls (volume, mute, aspect, scale) into the GUI
        self._sync_remote_controls(status, audio)  # nosec B110

        if not self._remote or self.streamer.is_running:
            self._update_telemetry_cards(status)
            return

        if hasattr(self, "lbl_audio_fmt"):
            self._set_audio_status(audio.get("label") or "No Audio")

        if signal_info.get("locked"):
            interlace = "i" if signal_info.get("interlaced") else "p"
            self.lbl_hero_signal.setText(
                f"{signal_info.get('width', 0)} × "
                f"{signal_info.get('height', 0)}{interlace} @ "
                f"{signal_info.get('rate_hz', 0.0):.2f} Hz"
            )
            parts = [
                f"{video.get('fps', 0.0):.1f} FPS",
                f"ring {video.get('ring_buffers', 0)}/{video.get('ring_channels', 0)}ch",
            ]
            if audio.get("label"):
                parts.append(audio["label"])
            if v4l2.get("configured"):
                parts.append(f"V4L2 {v4l2.get('width', 0)}×{v4l2.get('height', 0)}")
            self.lbl_hero_meta.setText(" • ".join(parts))
            if hasattr(self, "lbl_kv_color"):
                hdr_state = self._kv_hdr_text("HDR Tonemap", "SDR / Bypass")
                self.lbl_kv_color.setText(f"YUV 4:2:2 · {hdr_state}")
            if hasattr(self, "lbl_kv_pclk"):
                self.lbl_kv_pclk.setText(
                    self._kv_link_text(
                        f"Ring {video.get('ring_buffers', 0)}/{video.get('ring_channels', 0)}ch"
                    )
                )
            if hasattr(self, "lbl_kv_audio"):
                self.lbl_kv_audio.setText(audio.get("label") or "HDMI LPCM")
        else:
            self.lbl_hero_signal.setText("· No HDMI Signal")
            self.lbl_hero_meta.setText("Remote streamer running • waiting for input")
            if hasattr(self, "lbl_kv_pclk"):
                self.lbl_kv_pclk.setText(self._kv_link_text(""))
        self._update_telemetry_cards(status)
        self._refresh_stage_overlay()

    def _sync_remote_controls(self, status: Dict, audio: Dict):
        """Mirror the engine's settings into the local controls.

        Signals are blocked so the 1 Hz refresh cannot bounce the value
        straight back to the streamer.
        """
        gain = audio.get("gain")
        if (
            isinstance(gain, (int, float))
            and not self.slider_vol.isSliderDown()
            and getattr(self, "_pending_ipc_vol", None) is None
        ):
            pct = max(0, min(150, int(round(float(gain) * 100))))
            if pct != self.slider_vol.value():
                self.slider_vol.blockSignals(True)
                self.slider_vol.setValue(pct)
                self.slider_vol.blockSignals(False)
                vol_norm = pct / 100.0
                self.saved_cfg["volume"] = vol_norm
                self._schedule_settings_save({"volume": vol_norm})
            self.lbl_vol.setText(f"{pct}%")

        muted = bool(audio.get("muted"))
        if muted != self.muted and time.monotonic() >= getattr(self, "_mute_pending_until", 0.0):
            self._set_mute_visual(muted)

        aspect = status.get("aspect")
        if aspect in ASPECT_KEYS:
            idx = self.combo_aspect.findData(aspect)
            if idx >= 0 and idx != self.combo_aspect.currentIndex():
                self.combo_aspect.blockSignals(True)
                self.combo_aspect.setCurrentIndex(idx)
                self.combo_aspect.blockSignals(False)

        scale = status.get("scale")
        if scale in SCALE_MODES:
            idx = self.combo_scale.findData(scale)
            if idx >= 0 and idx != self.combo_scale.currentIndex():
                self.combo_scale.blockSignals(True)
                self.combo_scale.setCurrentIndex(idx)
                self.combo_scale.blockSignals(False)

        layout = (audio or {}).get("layout")
        if hasattr(self, "combo_audio_channels") and layout in AUDIO_CHANNEL_KEYS:
            idx = self.combo_audio_channels.findData(layout)
            if idx >= 0 and idx != self.combo_audio_channels.currentIndex():
                self.combo_audio_channels.blockSignals(True)
                self.combo_audio_channels.setCurrentIndex(idx)
                self.combo_audio_channels.blockSignals(False)

        osd = status.get("osd") or {}
        if isinstance(osd.get("enabled"), bool) and osd["enabled"] != self.chk_osd.isChecked():
            self.chk_osd.blockSignals(True)
            self.chk_osd.setChecked(osd["enabled"])
            self.chk_osd.blockSignals(False)

        pos = osd.get("position")
        pos = OSD_POSITION_ALIASES.get(pos, pos)
        if pos in OSD_POSITIONS:
            idx = self.combo_osd_pos.findData(pos)
            if idx >= 0 and idx != self.combo_osd_pos.currentIndex():
                self.combo_osd_pos.blockSignals(True)
                self.combo_osd_pos.setCurrentIndex(idx)
                self.combo_osd_pos.blockSignals(False)

        # lsfg-vk: mirror the engine's live state.
        fg = status.get("framegen") or {}
        headless = bool(status.get("headless"))
        if hasattr(self, "combo_framegen"):
            raw_mode = str(fg.get("mode", "")).lower()
            mult = int(fg.get("multiplier") or 2)
            mult = max(2, min(4, mult))
            ui_mode = "off" if raw_mode == "off" else f"{mult}x"
            # A headless engine can legitimately report "off" (old build or
            # started without --framegen).  Never let that silently
            # downgrade the user's saved selection in the Hub.
            if raw_mode and ui_mode in FRAMEGEN_KEYS and not (headless and ui_mode == "off"):
                idx = self.combo_framegen.findData(ui_mode)
                if idx >= 0 and idx != self.combo_framegen.currentIndex():
                    self.combo_framegen.blockSignals(True)
                    self.combo_framegen.setCurrentIndex(idx)
                    self.combo_framegen.blockSignals(False)

            if hasattr(self, "chk_fg_dedup") and raw_mode in ("30to60", "60to120"):
                dedup_val = raw_mode == "30to60"
                if dedup_val != self.chk_fg_dedup.isChecked():
                    self.chk_fg_dedup.blockSignals(True)
                    self.chk_fg_dedup.setChecked(dedup_val)
                    self.chk_fg_dedup.blockSignals(False)

            if hasattr(self, "chk_fg_perf"):
                value = fg.get("perf_mode")
                if isinstance(value, bool) and value != self.chk_fg_perf.isChecked():
                    self.chk_fg_perf.blockSignals(True)
                    self.chk_fg_perf.setChecked(value)
                    self.chk_fg_perf.blockSignals(False)

            if hasattr(self, "chk_fg_ll"):
                value = fg.get("low_latency")
                if isinstance(value, bool) and value != self.chk_fg_ll.isChecked():
                    self.chk_fg_ll.blockSignals(True)
                    self.chk_fg_ll.setChecked(value)
                    self.chk_fg_ll.blockSignals(False)

            if hasattr(self, "slider_flow") and not self.slider_flow.isSliderDown():
                flow = fg.get("flow_scale")
                if isinstance(flow, (int, float)):
                    flow_pct = max(50, min(100, int(round(float(flow) * 100))))
                    if flow_pct != self.slider_flow.value():
                        self.slider_flow.blockSignals(True)
                        self.slider_flow.setValue(flow_pct)
                        self.slider_flow.blockSignals(False)
                        self.lbl_flow.setText(f"{flow_pct}%")

    def _restore_led_after_stream(self):
        """The streamer hands off; restore the hub's saved colour."""
        if not self.vfio_mode:
            return
        if self.duo_mode or self.model != MODEL_GC573:
            # The DUO engine keeps the last LED effect in hardware; there
            # is no separate standby daemon to hand the colour back to.
            # Cards without LEDs have nothing to restore.
            return
        mode = load_settings().get("led_mode", self.saved_cfg.get("led_mode"))
        if not isinstance(mode, int) or not 0 <= mode <= 9:
            mode = 4
        # If the streamer failed before its handoff there may be no
        # standby daemon at all; start one even for the cyan default.
        if _proc_running("everlive_userd") and mode == 4:
            return
        set_vfio_led(mode)

    def apply_led(self, mode):
        if mode is None:
            return False
        mode = int(mode)
        self.saved_cfg["led_mode"] = mode
        _ev("save_settings", save_settings)({"led_mode": mode})
        if not self.card_profile.supports_rgb_led:
            return True
        if self._ipc is not None and self._ipc.connected:
            return self._send_ipc_led(mode)
        if self.vfio_mode:
            if self.duo_mode:
                if self.streamer.is_running:
                    return self.streamer.apply_duo_led(mode)
                print("[*] LED mode saved; it is applied when the DUO engine starts.")
                return True
            ok = set_vfio_led(mode)
            if self.streamer.is_running:
                print(
                    "[*] LED colour saved; the active userspace stream keeps cyan until it exits."
                )
            return ok
        return write_led_mode(mode)

    def _send_ipc_led(self, mode: int) -> bool:
        """Forward a LED mode to the running streamer via IPC.

        Modes 8/9 are animations the engine renders itself; 0 turns the
        LEDs off; 1-7 are static colours sent as an explicit RGB triple.
        """
        if self._ipc is None or not self._ipc.connected:
            return False
        if self.duo_mode:
            # The DUO's animations are named differently from the GC573
            # renderer's: mode 8 is its colorful cycle, mode 9 breathing.
            if mode == 8:
                return self._ipc.set_led_mode("colorful")
            if mode == 9:
                return self._ipc.set_led_mode("breathing")
        if mode == 8:
            return self._ipc.set_led_mode("wave")
        if mode == 9:
            return self._ipc.set_led_mode("rainbow")
        if mode == 0:
            return self._ipc.set_led_mode("off")

        color = LED_COLORS.get(mode)
        if not color or len(color) != 7:
            return False
        return self._ipc.set_led(int(color[1:3], 16), int(color[3:5], 16), int(color[5:7], 16))

    def toggle_stream(self):
        if self._switch_pending:
            return
        if self._handoff_paused:
            self._handoff_take_back()
            return
        if self._remote and self._ipc is not None and self._ipc.connected:
            if self._remote_docked or self._launch_mode == "gaming":
                self._remote_undock()
            else:
                self._remote_dock()
            return
        if self._launch_mode == "studio":
            # Studio is capturing: hand the card over to the SDL window.
            self._switch_mode("gaming")
        elif self._launch_mode == "gaming" or self.streamer.is_running:
            self._stop_stream()
        else:
            self.start_gaming_screen()

    def toggle_studio(self):
        if self._switch_pending:
            return
        if self._handoff_paused:
            self._handoff_stop_paused()
            return
        if self._launch_mode == "gaming":
            # Gaming window is open: keep capturing without it.
            self._switch_mode("studio")
        elif self._launch_mode == "studio" or self.streamer.is_running:
            self._stop_stream()
        else:
            self.start_studio()

    def _switch_mode(self, target: str):
        """Restart the streamer in the other mode without a manual stop.

        ``GameStreamer.stop()`` blocks until the child has exited (SIGTERM,
        LED handoff and DMA teardown), so the VFIO group is free again
        before the next instance claims it.  The restart is deferred so Qt
        can repaint the button row in between.
        """
        if self._launch_mode == target or self._switch_pending:
            return
        if target == "studio" and not self.vfio_mode:
            return

        # A remote engine owns the card: swap only its presentation layer.
        if self._remote and self._ipc is not None and self._ipc.connected:
            if target == "gaming":
                self._remote_dock()
            else:
                self._remote_undock()
            return

        # Fast path: the engine swaps its presentation layer in place, so
        # VFIO stays bound and the DMA ring / OBS feed never stop.
        if self._ipc is not None and self._ipc.connected and self.streamer.is_running:
            mode = "gaming" if target == "gaming" else "headless"
            parent_wid = self._target_parent_winid() if target == "gaming" else None
            if self._ipc.set_mode(mode, parent_winid=parent_wid):
                self.streamer.headless = target == "studio"
                self._set_launch_running(True, target)
                self._vfio_notice_until = 0.0
                if target == "studio":
                    self._vfio_volume_applies = 0
                    self._set_vfio_notice(
                        "Studio Mode Active",
                        "Output switched live - DMA ring and OBS feed uninterrupted",
                        seconds=6.0,
                    )
                else:
                    self._set_vfio_notice(
                        "Gaming Screen Opened",
                        "Output switched live - capture kept running",
                        seconds=6.0,
                    )
                print(f"[*] Live mode switch to {target} (no restart)")
                return

        self._switch_pending = target
        self._handoff_tries = 0
        if self._ipc is not None:
            self._ipc.close()
        self.streamer.stop()
        self._set_launch_running(False)

        # Freeze the row during the handover so the transient idle labels
        # cannot be clicked twice.
        self.btn_launch.setEnabled(False)
        self.btn_studio.setEnabled(False)
        if target == "studio":
            self.btn_studio.set_icon("rotate")
            self.btn_studio.setToolTip("Switching to Studio…")
            self._set_vfio_notice(
                "Switching to Studio",
                "Closing the gaming window; the OBS feed keeps running",
                seconds=5.0,
            )
        else:
            self.btn_launch.set_icon("rotate")
            self.btn_launch.setToolTip("Switching to Gaming…")
            self._set_vfio_notice(
                "Switching to Gaming Screen", "Opening the interactive SDL2 window", seconds=5.0
            )
        QTimer.singleShot(250, lambda: self._handoff_launch(target))

    def _handoff_launch(self, target: str):
        """Start the target mode once the old streamer released the card."""
        if self._switch_pending != target:
            return  # superseded by an explicit stop/start

        if _vfio_streamer_running() and self._handoff_tries < 8:
            # The previous instance is still tearing down; retry shortly.
            self._handoff_tries += 1
            QTimer.singleShot(150, lambda: self._handoff_launch(target))
            return

        timed_out = _vfio_streamer_running()
        self._switch_pending = None
        self._handoff_tries = 0

        # Restore an enabled, idle button row: start_* re-labels it on
        # success and leaves it usable if its preflight refuses.
        self._set_launch_running(False)

        if timed_out:
            print("[!] Mode switch timed out; the previous streamer still owns the card.")
            self._set_vfio_notice(
                "Handover Failed", "Previous streamer still owns the VFIO device", seconds=8.0
            )
            return

        if target == "studio":
            self.start_studio()
        else:
            self.start_gaming_screen()

    def _stop_stream(self):
        self._multiview_stop()
        if getattr(self, "recorder", None) and self.recorder.is_recording:
            plan = self.recorder.current_plan
            if not (self._background_service_active and plan and plan.source == "shm"):
                self.stop_recording()
        # Cancel any in-flight mode handover so its timer cannot relaunch.
        self._switch_pending = None
        self._handoff_tries = 0
        if self._ipc is not None:
            self._ipc.close()
        self.streamer.stop()
        self._set_launch_running(False)
        if self.vfio_mode:
            QTimer.singleShot(900, self._restore_led_after_stream)

    def _set_vfio_notice(self, title: str, detail: str, seconds: float = 8.0):
        self.lbl_hero_signal.setText(title)
        self.lbl_hero_meta.setText(detail)
        self._vfio_notice_until = time.time() + seconds

    def start_gaming_screen(self, *, allow_uvc_framegen=True):
        if self._ipc_shutdown or self.streamer.is_running:
            return
        if not self._takeover_pending:
            if self._remote:
                self._remote_dock()
                return
            if self.vfio_mode and (self._background_service_active or ipc_probe() is not None):
                self._ipc_try_attach()
                if self._remote and self._ipc is not None and self._ipc.connected:
                    self._remote_dock()
                    return
                if self._background_service_active:
                    self._remote_takeover("Background capture service is active")
                    return
        if self._background_service_blocks_local_start():
            return

        if self.vfio_mode:
            if not self._vfio_preflight():
                return

            resume_fs_once = bool(getattr(self, "_resume_fullscreen_once", False))
            self._resume_fullscreen_once = False
            want_fullscreen = self.chk_fullscreen.isChecked() or resume_fs_once
            want_vsync = self.chk_vsync.isChecked()
            want_streamer = self.chk_streamer.isChecked()
            want_v4l2 = self.chk_v4l2.isChecked()
            v4l2_device = V4L2_DEFAULT_DEVICE if want_v4l2 else None
            aspect = self.combo_aspect.currentData() or "auto"
            if aspect not in ASPECT_KEYS:
                aspect = "auto"
            want_osd = self.chk_osd.isChecked()
            osd_pos = normalize_osd_position(self.combo_osd_pos.currentData() or "top")
            want_isolated_rec_tap = (
                not self.duo_mode
                and hasattr(self, "combo_rec_audio")
                and self.combo_rec_audio.currentData() == "everlive"
            )
            audio_tap = (
                AUDIO_TAP_NODE
                if (self.chk_audio_tap.isChecked() or want_isolated_rec_tap)
                else None
            )
            want_hdr = self.chk_hdr.isChecked()
            hdr_exposure = float(self.spin_hdr_exposure.value())
            scale_mode = self.combo_scale.currentData() or "fit"
            if scale_mode not in SCALE_MODES:
                scale_mode = "fit"
            vol = self.slider_vol.value() / 100.0
            fg_cfg = self._framegen_config()

            if v4l2_device and not os.path.exists(v4l2_device):
                v4l2_device = None
                self._set_vfio_notice(
                    "Module-Free Mode",
                    f"{V4L2_DEFAULT_DEVICE} absent — running pure userspace "
                    "(SDL2 + PipeWire / Userspace SHM)",
                    seconds=4.0,
                )

            _ev("save_settings", save_settings)(
                {
                    "fullscreen": want_fullscreen,
                    "vsync": want_vsync,
                    "streamer_mode": want_streamer,
                    "v4l2_loopback": want_v4l2,
                    "aspect_ratio": aspect,
                    "osd_enabled": want_osd,
                    "osd_position": osd_pos,
                    "audio_tap": self.chk_audio_tap.isChecked(),
                    "hdr_tonemap": want_hdr,
                    "hdr_exposure": hdr_exposure,
                    "scale_mode": scale_mode,
                    **fg_cfg,
                }
            )
            self.streamer.aspect = aspect
            parent_wid = self._target_parent_winid()
            if parent_wid > 0 and hasattr(self, "video_standby_overlay"):
                self.video_standby_overlay.setVisible(False)
                QApplication.processEvents()
            success = self.streamer.start(
                fullscreen=want_fullscreen,
                vsync=want_vsync,
                streamer_mode=want_streamer,
                v4l2_device=v4l2_device,
                headless=False,
                aspect=aspect,
                osd=want_osd,
                osd_pos=osd_pos,
                audio_tap=audio_tap,
                hdr=want_hdr,
                hdr_exposure=hdr_exposure,
                scale=scale_mode,
                volume=vol,
                framegen=fg_cfg["framegen_mode"],
                fg_multiplier=fg_cfg["fg_multiplier"],
                fg_backend=fg_cfg["fg_backend"],
                fg_dedup=fg_cfg["fg_dedup"],
                fg_flow_scale=fg_cfg["fg_flow_scale"],
                fg_perf_mode=fg_cfg["fg_perf_mode"],
                fg_low_latency=fg_cfg["fg_low_latency"],
                parent_winid=parent_wid,
            )
            if success:
                self._clear_error_panel()
                self._set_launch_running(True, "gaming")
                if getattr(self.streamer, "_stopped_duo_service", False):
                    self._service_was_active = True
                    self.streamer._stopped_duo_service = False
                if want_fullscreen and parent_wid > 0:
                    self._set_cinema_fullscreen(True)
                self._vfio_notice_until = 0.0
                self._vfio_volume_applies = 0
                self._retry_audio_props()
                self._check_audio_sink()
                QTimer.singleShot(350, self._ipc_try_attach)
            else:
                self._refresh_stage_overlay()
                info = self._show_engine_failure_panel("Userspace Engine Failed")
                self._set_vfio_notice(info.title, info.summary)
                self._restore_service_after_failed_start()
                QTimer.singleShot(300, self._restore_led_after_stream)
            return

        if not self.uvc_mode and not getattr(self.streamer, "kernel_mode", False):
            cards = getattr(self, "_capture_cards", None) or []
            unbound = [
                c for c in cards if c.get("pci") and str(c.get("driver") or "") != "vfio-pci"
            ]
            if unbound:
                card = unbound[0]
                cmd = everlive_onboarding.bind_command_for_card(card)
                info = everlive_onboarding.RecoveryInfo(
                    kind="unbound",
                    title="Card detected, not bound → Bind",
                    summary=(
                        f"{card_display_name(card)} is not bound to vfio-pci yet. "
                        "Click Bind to attach the VFIO driver."
                    ),
                    fix_command=f"sudo {' '.join(cmd)}" if cmd else "",
                    fix_note="Click Bind to attach vfio-pci without opening a terminal.",
                    action_label="Bind",
                    action_key="bind",
                )
                self._show_error_recovery(info)
                self._set_vfio_notice(info.title, info.summary)
                return

        preset = self.combo_presets.currentText()
        vol = self.slider_vol.value() / 100.0
        resume_fs_once = bool(getattr(self, "_resume_fullscreen_once", False))
        self._resume_fullscreen_once = False
        pref_fs = self.chk_fullscreen.isChecked()
        is_fs = pref_fs or resume_fs_once
        is_vsync = self.chk_vsync.isChecked()
        is_streamer = self.chk_streamer.isChecked()
        engine = "mpv" if self.streamer.force_mpv else "native"
        _ev("save_settings", save_settings)(
            {
                "preset": preset,
                "volume": vol,
                "fullscreen": pref_fs,
                "vsync": is_vsync,
                "streamer_mode": is_streamer,
                "engine": engine,
            }
        )
        parent_wid = (
            self._target_parent_winid()
            if self.uvc_mode and QGuiApplication.platformName() == "xcb"
            else 0
        )
        uvc_fg_backend = (
            self.combo_uvc_fg_backend.currentData()
            if hasattr(self, "combo_uvc_fg_backend")
            else self.saved_cfg.get("uvc_fg_backend", "native")
        )
        uvc_fg_mult = (
            int(self.combo_uvc_fg_mult.currentData() or 2)
            if hasattr(self, "combo_uvc_fg_mult")
            else int(self.saved_cfg.get("uvc_fg_multiplier", 2))
        )
        uvc_fg_dedup = (
            self.chk_uvc_fg_dedup.isChecked()
            if hasattr(self, "chk_uvc_fg_dedup")
            else bool(self.saved_cfg.get("uvc_fg_dedup", True))
        )
        uvc_fg_hud = (
            self.combo_uvc_fg_hud.currentData()
            if hasattr(self, "combo_uvc_fg_hud")
            else str(self.saved_cfg.get("fg_hud_preset", "auto"))
        )
        success = self.streamer.start(
            preset_name=preset,
            fullscreen=is_fs,
            volume=vol,
            vsync=is_vsync,
            streamer_mode=is_streamer,
            parent_winid=parent_wid,
            uvc_framegen=(
                self.uvc_mode and allow_uvc_framegen and self.chk_uvc_framegen.isChecked()
            ),
            uvc_fg_backend=uvc_fg_backend,
            uvc_fg_multiplier=uvc_fg_mult,
            uvc_fg_dedup=uvc_fg_dedup,
            uvc_fg_hud_preset=uvc_fg_hud,
        )
        if self.uvc_mode:
            self.lbl_uvc_framegen.setText(
                "Starting Vulkan playback…"
                if self.streamer.uvc_framegen
                else self.streamer.uvc_framegen_notice
            )
        if success:
            self._set_launch_running(True, "gaming")
            if is_fs and parent_wid:
                self._set_cinema_fullscreen(True)
            set_audio_volume(self.slider_vol.value())
            QTimer.singleShot(600, lambda: set_audio_volume(self.slider_vol.value()))
        elif getattr(self.streamer, "last_error", ""):
            err = self.streamer.last_error
            self._set_vfio_notice("Playback Error", err, seconds=6.0)
            if self.uvc_mode and hasattr(self, "lbl_gc553_status"):
                self.lbl_gc553_status.setText(err)

    def start_studio(self):
        if self.streamer.is_running:
            return
        if self._background_service_blocks_local_start():
            return
        if not self._vfio_preflight():
            return

        want_v4l2 = self.chk_v4l2.isChecked()
        v4l2_device = (
            V4L2_DEFAULT_DEVICE if (want_v4l2 and os.path.exists(V4L2_DEFAULT_DEVICE)) else None
        )
        if want_v4l2 and not v4l2_device:
            self._set_vfio_notice(
                "Module-Free Studio",
                f"{V4L2_DEFAULT_DEVICE} absent — publishing to PipeWire & Userspace SHM",
                seconds=4.0,
            )

        aspect = self.combo_aspect.currentData() or "auto"
        if aspect not in ASPECT_KEYS:
            aspect = "auto"
        want_isolated_rec_tap = (
            not self.duo_mode
            and hasattr(self, "combo_rec_audio")
            and self.combo_rec_audio.currentData() == "everlive"
        )
        audio_tap = (
            AUDIO_TAP_NODE if (self.chk_audio_tap.isChecked() or want_isolated_rec_tap) else None
        )
        want_hdr = self.chk_hdr.isChecked()
        hdr_exposure = float(self.spin_hdr_exposure.value())
        scale_mode = self.combo_scale.currentData() or "fit"
        if scale_mode not in SCALE_MODES:
            scale_mode = "fit"
        vol = self.slider_vol.value() / 100.0
        fg_cfg = self._framegen_config()
        self.streamer.aspect = aspect
        _ev("save_settings", save_settings)(
            {
                "v4l2_loopback": want_v4l2,
                "aspect_ratio": aspect,
                "audio_tap": self.chk_audio_tap.isChecked(),
                "hdr_tonemap": want_hdr,
                "hdr_exposure": hdr_exposure,
                "scale_mode": scale_mode,
                **fg_cfg,
            }
        )
        success = self.streamer.start(
            fullscreen=False,
            vsync=False,
            streamer_mode=True,
            v4l2_device=v4l2_device,
            headless=True,
            aspect=aspect,
            audio_tap=audio_tap,
            hdr=want_hdr,
            hdr_exposure=hdr_exposure,
            scale=scale_mode,
            volume=vol,
            framegen=fg_cfg["framegen_mode"],
            fg_multiplier=fg_cfg["fg_multiplier"],
            fg_dedup=fg_cfg["fg_dedup"],
            fg_flow_scale=fg_cfg["fg_flow_scale"],
            fg_perf_mode=fg_cfg["fg_perf_mode"],
            fg_low_latency=fg_cfg["fg_low_latency"],
        )
        if success:
            self._clear_error_panel()
            self._set_launch_running(True, "studio")
            if getattr(self.streamer, "_stopped_duo_service", False):
                self._service_was_active = True
                self.streamer._stopped_duo_service = False
            self._vfio_notice_until = 0.0
            self._vfio_volume_applies = 0
            self._retry_audio_props()
            QTimer.singleShot(350, self._ipc_try_attach)
            if v4l2_device:
                self._set_vfio_notice(
                    "Studio Mode Active",
                    f"Headless capture → {V4L2_DEFAULT_DEVICE} ('EverLive Capture')",
                    seconds=6.0,
                )
            else:
                self._set_vfio_notice(
                    "Headless Active",
                    "Pure Userspace: PipeWire & SHM active in background",
                    seconds=6.0,
                )
            self._check_audio_sink()
        else:
            info = self._show_engine_failure_panel("Studio Engine Failed")
            self._set_vfio_notice(info.title, info.summary)
            self._restore_service_after_failed_start()
            QTimer.singleShot(300, self._restore_led_after_stream)

    def force_resync(self, *args):
        """Kernel: HPD re-sync. VFIO: restart the userspace engine."""
        if self.vfio_mode:
            was_running = self.streamer.is_running
            if was_running:
                self.streamer.stop()
                self._set_launch_running(False)
            restart = (
                self.start_studio
                if self._last_launch_mode == "studio"
                else self.start_gaming_screen
            )
            QTimer.singleShot(500 if was_running else 0, restart)
            QTimer.singleShot(3000, self._restore_led_after_stream)
            return

        if hasattr(self, "_resyncing") and self._resyncing:
            return
        self._resyncing = True
        if hasattr(self, "btn_resync"):
            self.btn_resync.setEnabled(False)
            self.btn_resync.set_icon("rotate")
            self.btn_resync.setToolTip("Synchronizing HDMI handshake…")
        try:
            was_running = self.streamer.is_running
            if was_running:
                self.streamer.stop()
                self._set_launch_running(False)
            self.streamer.resync()
            self.update_status()
            if was_running:
                QTimer.singleShot(600, lambda: self._wait_and_restart_after_resync(12))
        except Exception as e:
            print(f"[!] Error during HDMI re-sync: {e}")
        finally:
            QTimer.singleShot(
                2500,
                lambda: (
                    setattr(self, "_resyncing", False),
                    hasattr(self, "btn_resync") and self.btn_resync.setEnabled(True),
                    hasattr(self, "btn_resync") and self.btn_resync.set_icon("rotate"),
                    hasattr(self, "btn_resync")
                    and self.btn_resync.setToolTip(
                        "Trigger hardware HDMI handshake (HPD pulse) - also key 'H' in window"
                    ),
                ),
            )

    def _wait_and_restart_after_resync(self, attempts=12):
        if self.streamer.is_running:
            return
        sig = self.streamer.get_signal_info()
        if sig.get("locked") or sig.get("cached") or attempts <= 1:
            self.start_gaming_screen()
        else:
            QTimer.singleShot(250, lambda: self._wait_and_restart_after_resync(attempts - 1))

    def _show_live(self, info):
        res = info.get("resolution", "No Signal")
        fps = info.get("framerate", "")
        res_clean = re.sub(r"(\d+)x(\d+)([pi]?)", r"\1 × \2\3", res)

        if self.vfio_mode:
            pill_text = "● Live · Studio" if self._launch_mode == "studio" else "● Live · Gaming"
            self.lbl_pill.setText(pill_text)
            self.lbl_pill.setStyleSheet(
                "background-color: #122B26; color: #5ED4B2; border: 1px solid #24584B;"
            )
            self.lbl_hero_signal.setText(f"{res_clean} @ {fps}".strip())
            chroma_val = info.get("chroma") or "YUV 4:2:2"
            audio = self.streamer.audio_state()
            if audio.get("state") == "on":
                audio_str = f"Audio: {audio.get('detail')}"
                audio_kv = str(audio.get("detail") or "HDMI LPCM")
            elif audio.get("state") in ("absent", "unavailable", "unsupported", "error"):
                audio_str = "No HDMI audio"
                audio_kv = "No HDMI Audio"
            else:
                audio_str = "HDMI LPCM"
                audio_kv = "48 kHz LPCM"
            pclk_khz = int((getattr(self.streamer, "_vfio_metrics", {}) or {}).get("pclk_khz") or 0)
            pclk_str = f" • {pclk_khz / 1000.0:.1f} MHz PCLK" if pclk_khz > 0 else ""
            hdr_state = self._kv_hdr_text("HDR Tonemap", "HDR Bypass")
            self.lbl_hero_meta.setText(f"{chroma_val}{pclk_str} • {hdr_state} • {audio_str}")
            if hasattr(self, "lbl_kv_color"):
                self.lbl_kv_color.setText(f"{chroma_val} · {hdr_state}")
            if hasattr(self, "lbl_kv_pclk"):
                pclk_kv = f"{pclk_khz / 1000.0:.1f} MHz" if pclk_khz > 0 else "Locked"
                self.lbl_kv_pclk.setText(self._kv_link_text(pclk_kv))
            if hasattr(self, "lbl_kv_audio"):
                self.lbl_kv_audio.setText(audio_kv)
            if hasattr(self, "lbl_audio_fmt"):
                self._set_audio_status(self.streamer.audio_format_label())
            self._update_telemetry_cards()
            self._refresh_stage_overlay()
            return

        hdr_str = f" • {info['hdr']}" if info.get("hdr") else ""
        chroma_str = f" • {info['chroma']}" if info.get("chroma") else ""
        self.lbl_pill.setText(f"● {res} @ {fps}{chroma_str}{hdr_str}")
        self.lbl_pill.setStyleSheet(
            "background-color: #122B26; color: #5ED4B2; border: 1px solid #24584B;"
        )
        self.lbl_hero_signal.setText(" @ ".join(filter(None, (res_clean, fps))))
        if self.uvc_mode:
            signal = self._gc553_hdmi_label(self._gc553_settings, last_check=True)
            self.lbl_hero_meta.setText(f"{signal} · USB video · {info['audio']}")
            if self.streamer.uvc_framegen:
                fps_before_fg = info.get("filter_fps")
                fps_text = f"{fps_before_fg:.1f} FPS before LSFG · " if fps_before_fg else ""
                self.lbl_uvc_framegen.setText(
                    f"{fps_text}Output target 60 FPS (2×). Display FPS not measured."
                )
            color = " · ".join(filter(None, (info.get("pixel_format"), info.get("color_matrix"))))
            self.lbl_kv_color.setText(color or "—")
            self.lbl_kv_pclk.setText("USB capture")
            self.lbl_kv_audio.setText(info["audio"])
            self._update_telemetry_cards()
            self._refresh_stage_overlay()
            return
        hdr_val = info.get("hdr", "SDR")
        chroma_val = info.get("chroma", "YUV 4:2:2")
        self.lbl_hero_meta.setText(
            f"Chroma: {chroma_val} • Color: {hdr_val} • Stereo LPCM (PipeWire)"
        )
        if hasattr(self, "lbl_kv_color"):
            self.lbl_kv_color.setText(f"{chroma_val} · {hdr_val}")
        if hasattr(self, "lbl_kv_pclk"):
            self.lbl_kv_pclk.setText("V4L2 Kernel Timing")
        if hasattr(self, "lbl_kv_audio"):
            self.lbl_kv_audio.setText("Stereo LPCM (PipeWire)")
        self._update_telemetry_cards()
        self._refresh_stage_overlay()

    def _set_vfio_standby(self, info):
        self.lbl_pill.setText("○ Standby")
        self.lbl_pill.setStyleSheet(
            "background-color: #1C192C; color: #ACA5C0; border: 1px solid #2A2540;"
        )
        self.lbl_hero_signal.setText("· No HDMI Signal")
        self.lbl_hero_meta.setText(
            self._kv_link_text("Standby").replace(" · ", " • ") + " • Waiting for HDMI input"
        )
        if hasattr(self, "lbl_kv_color"):
            hdr_state = self._kv_hdr_text("HDR Tonemap", "SDR / Bypass")
            self.lbl_kv_color.setText(f"YUV 4:2:2 · {hdr_state}")
        if hasattr(self, "lbl_kv_pclk"):
            self.lbl_kv_pclk.setText(self._kv_link_text(""))
        if hasattr(self, "lbl_kv_audio"):
            self.lbl_kv_audio.setText("Standby")
        if hasattr(self, "lbl_audio_fmt"):
            self._set_audio_status("No Audio")
        self._update_telemetry_cards()
        self._refresh_stage_overlay()

    def _update_status_vfio(self):
        if self._handoff_update():
            return
        if self._remote and not self.streamer.is_running:
            # The remote streamer owns these values; its 1 Hz snapshot
            # already drives the hero labels through _on_remote_status.
            return
        if hasattr(self, "lbl_audio_fmt"):
            self._set_audio_status(
                self.streamer.audio_format_label() if self.streamer.is_running else "No Audio"
            )
        if self.streamer.is_running:
            if not self.streamer.poll():
                self._set_launch_running(False)
                QTimer.singleShot(900, self._restore_led_after_stream)
                if not self.streamer._vfio_saw_output:
                    info = self._show_engine_failure_panel("Userspace Engine Stopped")
                    self._set_vfio_notice(info.title, info.summary)
                else:
                    self._set_vfio_standby(self.streamer.get_signal_info())
                return

            info = self.streamer.get_signal_info()
            self._live = info
            if info.get("locked"):
                # Re-apply a few times: the SDL sink-input appears only after
                # the first audio period, and the status poll is cheap.
                if self._vfio_volume_applies < 4:
                    if self.vfio_mode:
                        self._audio_worker.set_unity()
                    else:
                        self._audio_worker.set_volume(self.slider_vol.value())
                    self._audio_worker.set_mute(self.muted)
                    self._vfio_volume_applies += 1
                self._show_live(info)
            elif info.get("starting"):
                self.lbl_hero_signal.setText("Starting Userspace Engine…")
                self.lbl_hero_meta.setText("DMA ring initialising • SDL2 video/audio")
                if hasattr(self, "lbl_kv_pclk"):
                    self.lbl_kv_pclk.setText(self._kv_link_text(""))
                self._update_telemetry_cards()
            else:
                self.lbl_hero_signal.setText("· No HDMI Signal")
                self.lbl_hero_meta.setText("Engine running • waiting for stable HDMI input")
                if hasattr(self, "lbl_kv_pclk"):
                    self.lbl_kv_pclk.setText(self._kv_link_text(""))
                self._update_telemetry_cards()
            return

        info = self.streamer.get_signal_info()
        self._live = info
        if time.time() < self._vfio_notice_until:
            self._update_telemetry_cards()
            return
        self._set_vfio_standby(info)

    def _update_uvc_status(self):
        streamer = self.streamer
        fg_failure = None
        if streamer.is_running:
            player = streamer.mpv_proc
            had_framegen = streamer.uvc_framegen
            if not streamer.poll():
                if had_framegen and player is not None and player.returncode not in (None, 0):
                    fg_failure = "Vulkan playback exited with an error."
                self._set_launch_running(False)
                self.lbl_uvc_framegen.setText(streamer.uvc_framegen_notice)
                self.lbl_hero_signal.setText("USB playback stopped")
        info = streamer.get_signal_info()
        if streamer.uvc_framegen and streamer.uvc_framegen_deadline:
            if info["locked"]:
                streamer.uvc_framegen_deadline = 0.0
            elif time.monotonic() >= streamer.uvc_framegen_deadline:
                fg_failure = "Vulkan playback produced no video within 10 seconds."
                self._stop_stream()
        if fg_failure:
            self.start_gaming_screen(allow_uvc_framegen=False)
            message = (
                "Using standard playback."
                if streamer.is_running
                else "Standard playback could not start."
            )
            self.lbl_uvc_framegen.setText(f"{fg_failure} {message}")
            info = streamer.get_signal_info()

        self._show_gc553_hdmi_status()
        self._live = info
        self._set_audio_status(info["audio"])
        if info["locked"]:
            self._show_live(info)
            return
        if streamer.is_running:
            self.lbl_hero_signal.setText("Waiting for video")
        elif self.lbl_hero_signal.text() != "USB playback stopped":
            self.lbl_hero_signal.setText("· No HDMI Signal")
        self.lbl_hero_meta.setText(
            self._gc553_hdmi_label(self._gc553_settings, last_check=streamer.is_running)
        )
        self._update_telemetry_cards()
        self._refresh_stage_overlay()

    def update_status(self):
        self._poll_recording_state()
        self._card_refresh_tick = (getattr(self, "_card_refresh_tick", 0) + 1) % 5
        if self._card_refresh_tick == 0 or self._is_any_recording():
            self._refresh_card_switcher(rescan_bindings=(self._card_refresh_tick == 0))
        if getattr(self, "_mv_tiles", None):
            self._refresh_primary_tile_bar()
        if self.vfio_mode:
            self._update_status_vfio()
            return
        if self.uvc_mode:
            self._update_uvc_status()
            return

        # While the gaming screen is open, only read the cached driver format and HDR control.
        # query-dv-timings hits the HDMI receiver and stalls the stream.
        if self.streamer.is_running:
            if not self.streamer.poll():
                # Window was closed by user
                self._set_launch_running(False)
                return
            live = getattr(self, "_live", None)
            active_res, active_fps = self.streamer.get_active_format()
            hdr = self.streamer.hdr_label(fallback=False)
            chroma = self.streamer.chroma_label()
            if live and live.get("locked"):
                updated = False
                live = dict(live)
                if active_res and active_res != live.get("resolution"):
                    live["resolution"] = active_res
                    updated = True
                if active_fps and active_fps != live.get("framerate"):
                    live["framerate"] = active_fps
                    updated = True
                if hdr and hdr != live.get("hdr"):
                    live["hdr"] = hdr
                    updated = True
                if chroma and chroma != live.get("chroma"):
                    live["chroma"] = chroma
                    updated = True
                if updated:
                    self._live = live
                    self._show_live(live)
            self._update_telemetry_cards()
            return

        info = self.streamer.get_signal_info()
        self._live = info
        if hasattr(self, "lbl_audio_fmt"):
            self._set_audio_status(
                info.get("audio", "No Audio") if info.get("locked") else "No Audio"
            )
        if info["locked"]:
            self._show_live(info)
        else:
            self.lbl_pill.setText("○ Standby")
            _set_stylesheet_cached(
                self.lbl_pill,
                "background-color: #1C192C; color: #ACA5C0; border: 1px solid #2A2540;",
            )
            self.lbl_hero_signal.setText("No HDMI Signal")
            self.lbl_hero_meta.setText("Waiting for input signal (e.g. power on console or PC)...")
            self._update_telemetry_cards()

    def _release_remote_preview(self):
        """Return a docked external engine to headless before teardown."""
        if not (self._remote and self._remote_docked):
            return
        if self._ipc is None or not self._ipc.connected:
            return
        done = {"ok": False}
        self._ipc.set_mode_async("headless", None, lambda _msg: done.update(ok=True))
        # Let the socket notifier deliver the reply while the Qt parent
        # still exists.  The engine also returns to headless by itself if
        # the embedding window disappears.
        deadline = time.time() + 1.0
        while time.time() < deadline and not done["ok"]:
            QApplication.processEvents()
            if self._ipc is None or not self._ipc.connected:
                break
            time.sleep(0.02)
        self._remote_docked = False

    def _restore_headless_service(self):
        """Restart the background unit if this Hub session stopped it."""
        if getattr(self, "_background_service_was_active", False):
            self._background_service_was_active = False
            print("[*] Restarting everlive.service for background capture.")
            service_manager.start()
        if not self._service_was_active:
            return
        self._service_was_active = False
        print("[*] Restarting opengc570d-userd.service for headless capture.")
        _start_duo_service()

    def _restore_service_after_failed_start(self):
        """Undo a service stop when the local engine could not start."""
        stopped_duo = bool(getattr(self.streamer, "_stopped_duo_service", False))
        stopped_bg = bool(getattr(self, "_background_service_was_active", False))
        if not stopped_duo and not stopped_bg:
            return
        if stopped_duo:
            self.streamer._stopped_duo_service = False
            self._service_was_active = True

        def _try():
            if _vfio_streamer_running():
                QTimer.singleShot(500, _try)
                return
            if getattr(self, "_background_service_was_active", False):
                self._background_service_was_active = False
                service_manager.start()
            if self._service_was_active:
                self._service_was_active = False
                _start_duo_service()

        QTimer.singleShot(500, _try)
