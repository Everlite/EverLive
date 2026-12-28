#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-2.0-only
"""Card switcher, VFIO binding, display/HDR/FrameGen/EDID/LED/volume controls."""

import os
import shutil
import time
from typing import Dict, List, Optional, Tuple

from viewer_settings import (
    AUDIO_CHANNEL_KEYS,
    ASPECT_KEYS,
    CAP_EDID,
    FRAMEGEN_KEYS,
    MODEL_GC570D,
    MODEL_GC573,
    MODEL_HWSUHD,
    MODEL_NAMES,
    QColor,
    QFileDialog,
    QGuiApplication,
    QMessageBox,
    QProcess,
    QTimer,
    Qt,
    SCALE_MODES,
    V4L2_DEFAULT_DEVICE,
    V4L2_DUO_SECOND_DEVICE,
    _VALID_BDF_RE,
    _ev,
    _trusted_helper,
    card_display_name,
    card_doctor_hint,
    card_picker_label,
    card_profile,
    card_selection_id,
    card_slot_tag,
    detect_capture_cards,
    detect_card_profile,
    everlive_onboarding,
    format_card_switch_prompt,
    format_card_switcher_item,
    normalize_osd_position,
    probe_lsfg_vk,
    probe_native_fg,
    save_settings,
    ui_theme,
)
from viewer_audio import set_audio_mute
from viewer_engine import GameStreamer


class CardControlsMixin:
    """Card selection, binding, and hardware control handlers for MainWindow."""

    def on_uvc_framegen_toggled(self, checked):
        _ev("save_settings", save_settings)({"uvc_framegen": checked})
        self.lbl_uvc_framegen.clear()
        if self.streamer.is_running:
            self.streamer.stop()
            self.start_gaming_screen()

    def _refresh_uvc_fg_controls(self):
        backend = (
            self.combo_uvc_fg_backend.currentData()
            if hasattr(self, "combo_uvc_fg_backend")
            else self.saved_cfg.get("uvc_fg_backend", "native")
        )
        is_native = str(backend or "native").lower() == "native"
        if hasattr(self, "uvc_fg_hud_wrap"):
            self.uvc_fg_hud_wrap.setVisible(is_native)
        lbl = getattr(self, "lbl_uvc_fg_ready", None)
        if lbl is None:
            return
        if is_native:
            probe = _ev("probe_native_fg", probe_native_fg)()
            if probe.get("ready"):
                lbl.setText("✓ Native Ready")
                lbl.setStyleSheet("color: #5ED4B2; font-size: 11px; font-weight: 700;")
                lbl.setToolTip(f"Native Vulkan Compute FG ready\n{probe.get('lib_path', '')}")
            else:
                lbl.setText("⚠ Build Native Lib")
                lbl.setStyleSheet("color: #F5C84B; font-size: 11px; font-weight: 700;")
                lbl.setToolTip("Build libeverlive-fg-native.so in tools/opengc573-userd")
        else:
            try:
                probe = _ev("probe_lsfg_vk", probe_lsfg_vk)()
            except Exception:
                probe = {"layer_found": False, "dll_found": False}
            if probe.get("layer_found") and probe.get("dll_found"):
                lbl.setText("✓ Ready")
                lbl.setStyleSheet("color: #5ED4B2; font-size: 11px; font-weight: 700;")
                lbl.setToolTip(f"LSFG-VK Ready\n{probe.get('dll_path', '')}")
            else:
                lbl.setText("⚠ LSFG Missing")
                lbl.setStyleSheet("color: #F5C84B; font-size: 11px; font-weight: 700;")
                lbl.setToolTip("Install lsfg-vk layer and Lossless Scaling lsfg-vk Beta")

    def on_uvc_fg_backend_changed(self, *_):
        backend = self.combo_uvc_fg_backend.currentData() or "native"
        self.saved_cfg["uvc_fg_backend"] = backend
        _ev("save_settings", save_settings)({"uvc_fg_backend": backend})
        self._refresh_uvc_fg_controls()
        if self.streamer.is_running and self.chk_uvc_framegen.isChecked():
            self.streamer.stop()
            self.start_gaming_screen()

    def on_uvc_fg_mult_changed(self, *_):
        mult = int(self.combo_uvc_fg_mult.currentData() or 2)
        self.saved_cfg["uvc_fg_multiplier"] = mult
        _ev("save_settings", save_settings)({"uvc_fg_multiplier": mult})
        if self.streamer.is_running and self.chk_uvc_framegen.isChecked():
            self.streamer.stop()
            self.start_gaming_screen()

    def on_uvc_fg_dedup_toggled(self, checked: bool):
        self.saved_cfg["uvc_fg_dedup"] = bool(checked)
        _ev("save_settings", save_settings)({"uvc_fg_dedup": bool(checked)})
        if self.streamer.is_running and self.chk_uvc_framegen.isChecked():
            self.streamer.stop()
            self.start_gaming_screen()

    def on_uvc_fg_hud_changed(self, *_):
        hud = self.combo_uvc_fg_hud.currentData() or "auto"
        self.saved_cfg["fg_hud_preset"] = hud
        _ev("save_settings", save_settings)({"fg_hud_preset": hud})
        if self.streamer.is_running and self.chk_uvc_framegen.isChecked():
            self.streamer.stop()
            self.start_gaming_screen()

    def _set_edid_mode_text(self, mode_value: str):
        if not hasattr(self, "lbl_edid_mode"):
            return
        self.lbl_edid_mode.setText(
            '<span style="color:#94A3B8;">Mode:</span> '
            f'<span style="color:#CBD5E1;">{mode_value}</span>'
        )

    def _sync_edid_telemetry_label(self):
        if not hasattr(self, "lbl_kv_pclk"):
            return
        locked = bool(getattr(self, "_live", None) and self._live.get("locked"))
        if locked and self.vfio_mode:
            pclk_khz = int((getattr(self.streamer, "_vfio_metrics", {}) or {}).get("pclk_khz") or 0)
            pclk_kv = f"{pclk_khz / 1000.0:.1f} MHz" if pclk_khz > 0 else "Locked"
            self.lbl_kv_pclk.setText(self._kv_link_text(pclk_kv))
        elif not locked:
            self.lbl_kv_pclk.setText(self._kv_link_text(""))

    def _duo_edid_action(self, bridge: bool):
        if not self.duo_mode:
            return
        self.saved_cfg["duo_edid_bridge"] = bool(bridge)
        _ev("save_settings", save_settings)({"duo_edid_bridge": bool(bridge)})
        if hasattr(self, "seg_edid_mode"):
            self.seg_edid_mode.blockSignals(True)
            self.seg_edid_mode.setCurrentIndex(0 if bridge else 1)
            self.seg_edid_mode.blockSignals(False)
        self._set_edid_mode_text("Bridge EDID" if bridge else "Downstream Copy")
        self._sync_edid_telemetry_label()
        self._update_vdev_label()
        active = self.streamer.is_running or (self._ipc is not None and self._ipc.connected)
        if not active:
            self._set_vfio_notice("EDID Policy Saved", "Start the engine to apply it", seconds=4.0)
            return
        ok = self.streamer.duo_edid_policy(bridge)
        self._set_vfio_notice(
            "EDID Policy Applied" if ok else "EDID Policy Failed",
            "Internal bridge" if bridge else "Downstream copy",
            seconds=5.0,
        )

    def _duo_hpd_action(self):
        active = self.streamer.is_running or (self._ipc is not None and self._ipc.connected)
        if not self.duo_mode or not active:
            self._set_vfio_notice(
                "HPD Unavailable", "Start the engine before pulsing hot-plug", seconds=4.0
            )
            return
        port = 0
        if hasattr(self, "combo_duo_input"):
            port = 1 if self.combo_duo_input.currentData() == 1 else 0
        ok = self.streamer.duo_hotplug(port)
        self._set_vfio_notice(
            "HPD Pulse Sent" if ok else "HPD Pulse Failed",
            "HDMI 1" if port == 0 else "HDMI 2",
            seconds=4.0,
        )

    def _update_edid_port_label(self):
        """Reflect the active DUO input in the EDID profile label."""
        if not hasattr(self, "combo_presets"):
            return
        index = self.combo_presets.findData("default")
        if index < 0:
            return
        port = 0
        if self.duo_mode and hasattr(self, "combo_duo_input"):
            port = 1 if self.combo_duo_input.currentData() == 1 else 0
        label = "Default (1080p60)" if port == 1 else "Default (4K60 / 1440p120)"
        self.combo_presets.setItemText(index, label)

    def _apply_card_profile(self):
        """Show, hide and rewire the card-specific controls.

        Runs once after init_ui() and again whenever the card selector
        switches cards in place.  Every card-specific widget is built
        for all cards; this decides what the current card shows.  The
        GC573 and GC570D keep exactly the controls they always had.
        """
        profile = self.card_profile
        hello_methods = (
            getattr(self._ipc, "hello_methods", None)
            if getattr(self, "_ipc", None) is not None and getattr(self._ipc, "connected", False)
            else None
        )

        # Header: card name and the DUO input selector.
        hw = getattr(self.streamer, "hw_info", {}) or {}
        card_detected = (
            getattr(self.streamer, "mode", "unknown") != "unknown"
            or bool(hw.get("pci"))
            or bool(hw.get("usb_port"))
        )
        if card_detected:
            self._card_full_label = MODEL_NAMES.get(self.model, profile.display_name)
            self._card_short_label = profile.short_label or self._card_full_label
            self.lbl_card_title.setStyleSheet("")
        self.lbl_card_title.setVisible(not hasattr(self, "combo_card"))
        dual_ok, _ = card_profile.ui_control_state(profile, "dual_input", hello_methods)
        if hasattr(self, "lbl_bus_badge"):
            self.lbl_bus_badge.setVisible(card_detected and getattr(profile, "bus", "pci") == "usb")
        if hasattr(self, "lbl_source_slash"):
            self.lbl_source_slash.setVisible(dual_ok)
        self.combo_duo_input.setVisible(dual_ok)
        if hasattr(self, "combo_card"):
            target_id = card_selection_id(hw)
            self.combo_card.blockSignals(True)
            for i in range(self.combo_card.count()):
                if self.combo_card.itemData(i) == target_id:
                    self.combo_card.setCurrentIndex(i)
            self.combo_card.blockSignals(False)
            self._refresh_card_switcher()

        # EDID & handshake (driven by manifest ui.controls + capabilities + hello.methods).
        edid_ok, edid_tip = card_profile.ui_control_state(profile, "edid", hello_methods)
        edid_policy_ok, _ = card_profile.ui_control_state(profile, "edid_policy", hello_methods)
        edid_presets_ok, _ = card_profile.ui_control_state(profile, "edid_presets", hello_methods)
        self._card_edid.setVisible(edid_ok)
        if not edid_ok:
            self._card_edid.setToolTip(edid_tip)
        if hasattr(self, "seg_edid_mode"):
            self.seg_edid_mode.setVisible(edid_policy_ok)
            saved_bridge = bool(self.saved_cfg.get("duo_edid_bridge", True))
            self.seg_edid_mode.blockSignals(True)
            self.seg_edid_mode.setCurrentIndex(0 if saved_bridge else 1)
            self.seg_edid_mode.blockSignals(False)
        self.lbl_edid_mode.setVisible(not edid_policy_ok)
        if not edid_policy_ok:
            self._set_edid_mode_text(self._edid_profile_label())
        self.btn_edid_hpd.setToolTip(
            "Re-trigger the HDMI hot-plug handshake on the selected input."
            if edid_policy_ok
            else "Trigger a hardware HDMI handshake (HPD pulse)."
        )

        # EDID profile / preset (hidden on DUO where EDID & HANDSHAKE owns the mode).
        show_presets = (not self.vfio_mode) or (edid_ok and not edid_policy_ok)
        show_duo_note = bool(self.vfio_mode and edid_policy_ok)
        self._presets_field.setVisible(show_presets)
        if hasattr(self, "lbl_duo_edid_note"):
            self.lbl_duo_edid_note.setVisible(show_duo_note)
        if hasattr(self, "_edid_slot"):
            self._edid_slot.setVisible(show_presets or show_duo_note)
        self.combo_presets.setEnabled(edid_presets_ok or not self.vfio_mode)
        if edid_policy_ok:
            self.combo_presets.setToolTip(
                "This card selects the EDID policy in EDID & HANDSHAKE below."
            )
        elif not edid_presets_ok and self.vfio_mode:
            self.combo_presets.setToolTip(card_profile.NOT_SUPPORTED_TOOLTIP)
        elif self.vfio_mode:
            self.combo_presets.setToolTip(getattr(self, "_presets_tooltip", ""))
        self._update_edid_port_label()
        self._sync_edid_telemetry_label()

        # HDR tonemapping.
        show_hdr, hdr_tip = card_profile.ui_control_state(profile, "hdr", hello_methods)
        self._toggle_rows[self.chk_hdr].setVisible(show_hdr)
        self._hdr_exposure_box.setVisible(show_hdr)
        if not show_hdr:
            self.chk_hdr.setToolTip(hdr_tip)

        # Frame generation.
        show_fg, fg_tip = card_profile.ui_control_state(profile, "framegen", hello_methods)
        self._card_fg.setVisible(show_fg)
        if not show_fg:
            self._card_fg.setToolTip(fg_tip)

        # Audio layout.
        audio_ok, audio_tip = card_profile.ui_control_state(
            profile, "bitstream_audio", hello_methods
        )
        self.combo_audio_channels.setEnabled(audio_ok)
        if audio_ok:
            self.combo_audio_channels.setToolTip("")
        else:
            note = str(profile.ui_meta.get("audio_channels_note") or "").strip()
            self.combo_audio_channels.setToolTip(note or audio_tip)

        # RGB LED and service audio tap.
        show_led, led_tip = card_profile.ui_control_state(profile, "rgb_led", hello_methods)
        self._card_led.setVisible(show_led)
        if not show_led:
            self._card_led.setToolTip(led_tip)
        tap_ok, tap_tip = card_profile.ui_control_state(profile, "service_audio_tap", hello_methods)
        self._toggle_rows[self.chk_service_audio_tap].setVisible(tap_ok)
        if not tap_ok:
            self.chk_service_audio_tap.setToolTip(tap_tip)

        self._update_vdev_label()
        if hasattr(self, "_card_cam_ctrl"):
            if not getattr(self, "uvc_mode", False):
                self._card_cam_ctrl.setVisible(False)
            elif hasattr(self, "_refresh_camera_controls"):
                self._refresh_camera_controls()
        self._refresh_integrations_view(probe_audio=False)
        self._apply_responsive_chrome()

    def _card_has_hdr(self) -> bool:
        return self.card_profile.supports_hdr

    def _card_has_edid(self) -> bool:
        return self.card_profile.supports(CAP_EDID)

    def _kv_hdr_text(self, tonemap_on: str, tonemap_off: str) -> str:
        if not self._card_has_hdr():
            return "SDR"
        return tonemap_on if self.chk_hdr.isChecked() else tonemap_off

    def _kv_link_text(self, first: str) -> str:
        if not self._card_has_edid():
            return first
        edid_part = f"EDID: {self._edid_profile_label()}"
        return f"{first} · {edid_part}" if first else edid_part

    def _v4l2_nodes(self) -> Tuple[str, ...]:
        nodes = getattr(self.card_profile, "v4l2_nodes", ()) or ()
        return tuple(nodes) if nodes else (V4L2_DEFAULT_DEVICE,)

    def _preload_node(self) -> str:
        nodes = getattr(self.card_profile, "preload_nodes", ()) or ()
        return nodes[0] if nodes else card_profile.default_preload_node(self.model)

    def _on_hpd_clicked(self, *_):
        if self.duo_mode:
            self._duo_hpd_action()
        else:
            self.force_resync()

    def _refresh_pci_bindings(self):
        """Refresh PCIe driver/bound state for ``self._capture_cards``."""
        cards = getattr(self, "_capture_cards", None)
        if not cards:
            return
        for card in cards:
            pci = card.get("pci")
            if not pci:
                continue
            driver_link = os.path.join("/sys/bus/pci/devices", pci, "driver")
            driver = None
            mode = "unknown"
            try:
                if os.path.islink(driver_link):
                    driver = os.path.basename(os.path.realpath(driver_link))
                    if driver == "vfio-pci":
                        mode = "vfio"
                    elif card.get("model") != MODEL_HWSUHD and driver in (
                        "open_gc573",
                        "gc570d",
                    ):
                        mode = "kernel"
            except OSError:
                pass
            card["driver"] = driver
            card["mode"] = mode

    def _card_clean_label(self, sel_id: Optional[str]) -> str:
        if sel_id:
            for card in getattr(self, "_capture_cards", ()):
                if card_selection_id(card) == sel_id:
                    return card_display_name(card)
        hw = getattr(self.streamer, "hw_info", None) or {}
        if card_selection_id(hw) == sel_id:
            return card_display_name(hw)
        return str(sel_id or "Capture Card")

    def _refresh_card_switcher(self, *, rescan_bindings: bool = False):
        """Update each card-switcher entry with bound state, driver, recording and error."""
        combo = getattr(self, "combo_card", None)
        if combo is None:
            return
        if rescan_bindings:
            self._refresh_pci_bindings()
        hw = getattr(self.streamer, "hw_info", {}) or {}
        current_id = card_selection_id(hw)
        cards_by_id = {card_selection_id(c): c for c in getattr(self, "_capture_cards", ())}
        mv = getattr(self, "_mv_runner", None)
        mv_progress: Dict[str, List[Dict[str, object]]] = {}
        if mv is not None:
            for item in mv.recording_progress():
                mv_progress.setdefault(str(item.get("pci") or ""), []).append(item)

        doctor_checks = getattr(self, "_onboarding_doctor_checks", None)
        active_tip = ""
        combo.blockSignals(True)
        for idx in range(combo.count()):
            sel_id = combo.itemData(idx)
            card = cards_by_id.get(sel_id)
            if card is None:
                continue
            is_active = sel_id == current_id
            rec_text = ""
            err_text = str(getattr(self, "_card_errors", {}).get(sel_id or "", "")).strip()
            if is_active:
                if getattr(self, "recorder", None) and self.recorder.is_recording:
                    rec_text = f"REC {self.recorder.format_elapsed()}"
                if getattr(self, "_primary_rec_error", ""):
                    err_text = self._primary_rec_error
            elif mv is not None:
                pci = str(card.get("pci") or "")
                sess = mv.session_for(pci)
                items = mv_progress.get(pci, [])
                active_srcs = [it for it in items if it.get("active")]
                if active_srcs:
                    rec_text = f"REC {active_srcs[0].get('elapsed') or '00:00'}"
                if not err_text and sess is not None and sess.last_error:
                    err_text = sess.last_error

            hint_text = card_doctor_hint(
                card,
                error=err_text,
                doctor_checks=doctor_checks,
            )
            text, tip = format_card_switcher_item(
                card,
                is_active=is_active,
                recording_text=rec_text,
                error=err_text,
                doctor_hint=hint_text,
                doctor_checks=doctor_checks,
                cards=self._capture_cards,
            )
            combo.setItemText(idx, text)
            combo.setItemData(idx, tip, Qt.ToolTipRole)
            if err_text or rec_text:
                combo.setItemData(idx, QColor(ui_theme.DANGER), Qt.ForegroundRole)
            elif card.get("mode") == "unknown" or bool(hint_text):
                combo.setItemData(idx, QColor(ui_theme.WARN), Qt.ForegroundRole)
            else:
                combo.setItemData(idx, QColor(ui_theme.TEXT), Qt.ForegroundRole)
            if hasattr(combo, "set_item_meta"):
                is_unbound = bool(
                    card.get("pci")
                    and str(card.get("driver") or "") != "vfio-pci"
                    and card.get("mode") != "uvc"
                )
                is_warn = bool(
                    err_text or is_unbound or card.get("mode") == "unknown" or bool(hint_text)
                )
                primary = card_picker_label(card)
                if rec_text:
                    primary = f"{primary} · ● {rec_text}"
                if err_text:
                    short_err = err_text if len(err_text) <= 36 else f"{err_text[:35]}…"
                    primary = f"{primary} · ⚠ {short_err}"
                slot_tag = card_slot_tag(card, cards=self._capture_cards)
                combo.set_item_meta(
                    idx,
                    card_profile.card_short_name(card.get("model")),
                    warn=is_warn,
                    primary_label=primary,
                    slot_tag=slot_tag,
                    is_active=is_active,
                )
            if is_active:
                active_tip = tip
        combo.blockSignals(False)
        combo.updateGeometry()
        combo.update()

        base_tip = (
            "Capture card used by the Console Hub. Inspector and bottom-bar "
            "controls affect the selected card."
        )
        combo.setToolTip(f"{active_tip}\n\n{base_tip}" if active_tip else base_tip)
        active_name = self._card_clean_label(current_id)
        if hasattr(self, "btn_mute") and combo.count() > 1:
            self.btn_mute.setToolTip(f"Mute HDMI audio for {active_name} (active Hub card).")
        if hasattr(self, "slider_vol") and combo.count() > 1:
            self.slider_vol.setToolTip(f"Volume 0-150% for {active_name} (active Hub card).")
        btn_bind = getattr(self, "btn_bind_card", None)
        if btn_bind is not None:
            active_card = cards_by_id.get(current_id) or (
                next(iter(cards_by_id.values()), None) if len(cards_by_id) == 1 else None
            )
            needs_bind = bool(
                active_card
                and active_card.get("pci")
                and str(active_card.get("driver") or "") != "vfio-pci"
                and active_card.get("mode") != "uvc"
            )
            btn_bind.setVisible(needs_bind)
            if needs_bind and active_card is not None:
                btn_bind.setToolTip(f"Bind {card_display_name(active_card)} to vfio-pci.")
        self._sync_osd_cards()

    def _osd_cards_payload(self):
        cards = list(getattr(self, "_capture_cards", ()) or ())
        hw = getattr(getattr(self, "streamer", None), "hw_info", None) or {}
        current_id = card_selection_id(hw)
        if not cards and hw:
            cards = [hw]
        entries = []
        active_index = 0
        for card in cards:
            cid = card_selection_id(card)
            if not cid:
                continue
            model = str(card.get("model") or "")
            short_label = card_profile.card_short_name(model) or model.upper() or cid
            bus = card_slot_tag(card, cards=cards)
            if cid == current_id:
                active_index = len(entries)
            entries.append(
                {
                    "id": cid,
                    "short_label": short_label,
                    "display_name": card_picker_label(card),
                    "bus": bus,
                }
            )
        return entries, active_index

    def _sync_osd_cards(self, *, force: bool = False):
        ipc = getattr(self, "_ipc", None)
        if ipc is None or not ipc.connected or not hasattr(ipc, "set_osd_cards"):
            return
        entries, active_index = self._osd_cards_payload()
        key = (
            tuple((e["id"], e["short_label"], e["display_name"], e["bus"]) for e in entries),
            active_index,
        )
        if not force and getattr(self, "_last_osd_cards_payload", None) == key:
            return
        if ipc.set_osd_cards(entries, active_index):
            self._last_osd_cards_payload = key

    def _handle_osd_switch_card(self, target_id: str):
        target_id = str(target_id or "").strip()
        if not target_id or getattr(self, "_card_switching", False):
            return
        current = card_selection_id(getattr(self.streamer, "hw_info", {}) or {})
        if target_id == current:
            return
        if getattr(self, "_remote", False):
            self._set_vfio_notice(
                "Remote Session", "Take back capture before switching cards.", seconds=6.0
            )
            return
        cards = list(getattr(self, "_capture_cards", ()) or ())
        card = next((c for c in cards if card_selection_id(c) == target_id), None)
        if card is None:
            detect_fn = _ev("detect_capture_cards", detect_capture_cards)
            cards = list(detect_fn() or ())
            self._capture_cards = cards
            card = next((c for c in cards if card_selection_id(c) == target_id), None)
        if card is None:
            return
        was_fullscreen = bool(getattr(self, "_cinema_fullscreen", False))
        was_gaming = (getattr(self, "_launch_mode", None) == "gaming") or bool(
            self.streamer.is_running
        )
        if not self.vfio_mode or target_id.startswith("usb:"):
            _ev("save_settings", save_settings)({"card_pci": target_id})
            self._card_restart = target_id
            self._card_restart_fullscreen = was_fullscreen
            self._card_restart_gaming = was_gaming
            self.close()
            return
        self._switch_resume_gaming = was_gaming
        self._switch_preserve_fullscreen = was_fullscreen
        self._switch_card(target_id, self._card_clean_label(target_id))

    def _select_card_combo(self, pci: Optional[str]):
        if not hasattr(self, "combo_card"):
            return
        self.combo_card.blockSignals(True)
        for i in range(self.combo_card.count()):
            if self.combo_card.itemData(i) == pci:
                self.combo_card.setCurrentIndex(i)
        self.combo_card.blockSignals(False)

    def _confirm_card_switch(self, title: str, body: str, *, recording: bool) -> bool:
        """Confirm stopping capture/recording before switching; defaults to Cancel."""
        box = QMessageBox(self)
        box.setIcon(QMessageBox.Warning if recording else QMessageBox.Question)
        box.setWindowTitle(title)
        box.setText(body)
        confirm_label = "Stop Recording && Switch" if recording else "Switch"
        confirm_btn = box.addButton(confirm_label, QMessageBox.AcceptRole)
        cancel_btn = box.addButton("Cancel", QMessageBox.RejectRole)
        box.setDefaultButton(cancel_btn)
        box.setEscapeButton(cancel_btn)
        box.exec()
        return box.clickedButton() == confirm_btn

    def on_card_changed(self, index: int):
        pci = self.combo_card.itemData(index)
        label = self._card_clean_label(pci)
        current = card_selection_id(self.streamer.hw_info)
        if not pci or pci == current or getattr(self, "_card_switching", False):
            return
        if self._remote:
            self._select_card_combo(current)
            self._set_vfio_notice(
                "Remote Session", "Take back capture before switching cards.", seconds=6.0
            )
            return
        active_recs = self._active_recording_labels()
        is_recording = bool(active_recs)
        mv_running = getattr(self, "_mv_runner", None) is not None
        busy = self.streamer.is_running or is_recording or mv_running
        if busy:
            title, body = format_card_switch_prompt(
                label,
                active_recordings=active_recs,
                capture_running=self.streamer.is_running,
                multiview_running=mv_running,
                take_stamp=self._active_take_stamp,
            )
            if not self._confirm_card_switch(title, body, recording=is_recording):
                self._select_card_combo(current)
                return
        if self._is_any_recording() or getattr(self, "_rec_was_active", False):
            self.stop_recording()
        if not self.vfio_mode or pci.startswith("usb:"):
            # Kernel and USB sessions build a different UI from VFIO.
            _ev("save_settings", save_settings)({"card_pci": pci})
            self._card_restart = pci
            self.close()
            return
        self._switch_card(pci, label)

    def _switch_card(self, pci: str, label: str):
        """Move the Hub to another capture card without restarting."""
        self._card_switching = True
        self._switch_pending = None
        if self._is_any_recording() or getattr(self, "_rec_was_active", False):
            self.stop_recording()
        # The new card may be one of the multiview tiles.
        self._multiview_stop()
        was_running = self.streamer.is_running
        if was_running:
            self.streamer.stop()
            self._set_launch_running(False)
            self._restore_led_after_stream()
        self._restore_headless_service()

        detect_fn = _ev("detect_capture_cards", detect_capture_cards)
        card = next((c for c in detect_fn() if c["pci"] == pci), None)
        if card is None:
            self._card_switch_failed(f"{label} is no longer present.", pci=pci)
            return
        if card["mode"] == "vfio":
            self._finish_card_switch(card, label)
            return
        self._bind_card(card, label)

    def _bind_card(self, card: Dict[str, Optional[str]], label: str):
        """Hand ``card`` to vfio-pci with the unified bind helper (pkexec)."""
        unified_candidates = [
            "/usr/local/libexec/everlive-vfio-bind",
            "/usr/libexec/everlive-vfio-bind",
        ]
        script = next(
            (os.path.normpath(c) for c in unified_candidates if _trusted_helper(c)),
            None,
        )
        if script is not None:
            args = [script, "--card", card["model"], "--bind"]
        else:
            scripts = {
                MODEL_GC573: "vfio_pci_bind.sh",
                MODEL_GC570D: "gc570d-vfio-bind.sh",
                MODEL_HWSUHD: "hws-vfio-bind.sh",
            }
            name = scripts.get(card["model"], "")
            candidates = (
                [
                    f"/usr/local/libexec/{name}",
                    f"/usr/libexec/{name}",
                    f"/usr/local/bin/{name}",
                    f"/usr/bin/{name}",
                ]
                if name
                else []
            )
            script = next(
                (os.path.normpath(c) for c in candidates if _trusted_helper(c)),
                None,
            )
            args = [script, "--bind"] if script is not None else []
        if script is None or not shutil.which("pkexec"):
            cmd = everlive_onboarding.bind_command_for_card(card)
            cmd_str = f"sudo {' '.join(cmd)}" if cmd else "sudo ./install.sh"
            msg = f"{label} is not bound to vfio-pci; run {cmd_str} or ./play.sh once."
            self._show_error_recovery(
                everlive_onboarding.RecoveryInfo(
                    kind="unbound",
                    title="Card detected, not bound → Bind",
                    summary=msg,
                    fix_command=cmd_str,
                    fix_note="pkexec or everlive-vfio-bind was not available for GUI binding.",
                    action_label="Run Diagnostics",
                    action_key="doctor",
                )
            )
            self._card_switch_failed(msg, pci=card_selection_id(card))
            return
        pci = card.get("pci")
        if pci:
            if not _VALID_BDF_RE.match(pci):
                self._card_switch_failed(
                    f"Refusing to bind {label}: invalid PCI address {pci!r}.",
                    pci=pci,
                )
                return
            args.extend(["--bdf", pci])
        self._set_vfio_notice(
            "Preparing Capture Card", f"Binding {label} to vfio-pci…", seconds=30.0
        )
        proc = QProcess(self)
        proc.setProcessChannelMode(QProcess.MergedChannels)

        def _done(*_):
            out = bytes(proc.readAll()).decode(errors="replace").strip()
            if out:
                print(out)
            detect_fn = _ev("detect_capture_cards", detect_capture_cards)
            fresh = next((c for c in detect_fn() if c["pci"] == card["pci"]), None)
            if fresh is not None and fresh["mode"] == "vfio":
                self._finish_card_switch(fresh, label)
            else:
                cmd = everlive_onboarding.bind_command_for_card(card)
                cmd_str = f"sudo {' '.join(cmd)}" if cmd else ""
                self._show_error_recovery(
                    everlive_onboarding.RecoveryInfo(
                        kind="unbound",
                        title="Card Bind Failed",
                        summary=f"Could not bind {label} to vfio-pci.",
                        fix_command=cmd_str,
                        fix_note="Run the command above or check IOMMU/VFIO via Run Diagnostics.",
                        action_label="Bind",
                        action_key="bind",
                        log_lines=out.splitlines()[-20:] if out else [],
                    )
                )
                self._card_switch_failed(
                    f"Could not bind {label} to vfio-pci.", pci=card_selection_id(card)
                )
            proc.deleteLater()

        proc.finished.connect(_done)
        proc.start("pkexec", args)

    def _finish_card_switch(self, card: Dict[str, Optional[str]], label: str):
        old = self.streamer
        new = GameStreamer(card=card)
        new.aspect = getattr(old, "aspect", "auto")
        new.ipc = self._ipc
        self.streamer = new
        self.vfio_mode = new.vfio_mode
        self.duo_mode = new.duo_mode
        self.model = new.model
        self.card_profile = detect_card_profile(self.model)
        sel_id = card_selection_id(card)
        if sel_id:
            self._card_errors.pop(sel_id, None)
            for entry in getattr(self, "_capture_cards", ()):
                if card_selection_id(entry) == sel_id:
                    entry.update(card)
                    break
        self._primary_rec_error = ""
        _ev("save_settings", save_settings)({"card_pci": card["pci"]})
        if hasattr(self, "btn_studio"):
            self.btn_studio.setEnabled(self.vfio_mode)
            preload_lib = self.card_profile.preload_library or "userspace SHM"
            self.btn_studio.setToolTip(
                (
                    "Runs the userspace engine headless and publishes native video & audio "
                    f"to PipeWire, Userspace SHM ({preload_lib}), and optional V4L2 for "
                    "OBS/Discord."
                )
                if self.vfio_mode
                else "Studio / headless mode requires the userspace VFIO engine."
            )
        if hasattr(self, "btn_resync"):
            self.btn_resync.setToolTip(
                "Restart the userspace VFIO engine. HDMI hot-switching is automatic."
                if self.vfio_mode
                else "Trigger hardware HDMI handshake (HPD pulse) - also key 'H' in window"
            )
        self._clear_error_panel()
        self._apply_card_profile()
        self._refresh_primary_tile_bar()
        self._refresh_card_switcher(rescan_bindings=True)
        self._refresh_onboarding_banner()
        self._card_switching = False
        print(f"[*] Console Hub switched to {label} ({new.model_label}).")
        self._set_vfio_notice("Capture Card", f"Switched to {label}", seconds=5.0)
        resume_gaming = bool(getattr(self, "_switch_resume_gaming", False))
        preserve_fs = bool(getattr(self, "_switch_preserve_fullscreen", False))
        self._switch_resume_gaming = False
        self._switch_preserve_fullscreen = False
        if resume_gaming:
            self.start_gaming_screen()
        if preserve_fs and not getattr(self, "_cinema_fullscreen", False):
            self._set_cinema_fullscreen(True)
        self.update_status()

    def _card_switch_failed(self, detail: str, pci: Optional[str] = None):
        self._card_switching = False
        self._switch_resume_gaming = False
        preserve_fs = bool(getattr(self, "_switch_preserve_fullscreen", False))
        self._switch_preserve_fullscreen = False
        if (
            preserve_fs
            and getattr(self, "_cinema_fullscreen", False)
            and not self.streamer.is_running
        ):
            self._set_cinema_fullscreen(False)
        if pci:
            self._card_errors[pci] = detail
        self._select_card_combo(card_selection_id(getattr(self.streamer, "hw_info", {})))
        self._refresh_card_switcher(rescan_bindings=True)
        self._set_vfio_notice("Card Switch Failed", detail, seconds=8.0)

    def on_duo_input_changed(self, index: int):
        if not self.duo_mode:
            return
        port = 1 if self.combo_duo_input.itemData(index) == 1 else 0
        self.streamer.set_duo_input(port)
        self._update_edid_port_label()
        label = "HDMI 1" if port == 0 else "HDMI 2"
        active = self.streamer.is_running or (self._ipc is not None and self._ipc.connected)
        if active:
            self._set_vfio_notice(
                f"DUO Input: {label}", "Switch applied to the running engine", seconds=4.0
            )
        else:
            self._set_vfio_notice(
                f"DUO Input: {label}", "The next launch will use this input", seconds=4.0
            )

    def on_aspect_changed(self, *_):
        aspect = self.combo_aspect.currentData() or "auto"
        if aspect not in ASPECT_KEYS:
            aspect = "auto"
        self.saved_cfg["aspect_ratio"] = aspect
        self.streamer.aspect = aspect
        _ev("save_settings", save_settings)({"aspect_ratio": aspect})
        if self._ipc is not None and self._ipc.connected:
            self._ipc.set_aspect(aspect)
        elif self.duo_mode and self.streamer.is_running:
            self.streamer.ctl("aspect", aspect)
        elif self.streamer.is_running:
            print("[*] Aspect ratio saved; restart the stream to apply it.")

    def on_scale_changed(self, *_):
        mode = self.combo_scale.currentData() or "fit"
        if mode not in SCALE_MODES:
            mode = "fit"
        self.saved_cfg["scale_mode"] = mode
        self.streamer.scale_mode = mode
        _ev("save_settings", save_settings)({"scale_mode": mode})
        if self._ipc is not None and self._ipc.connected:
            self._ipc.set_scale(mode)
        elif self.duo_mode and self.streamer.is_running:
            self.streamer.ctl("scale", mode)
        elif self.streamer.is_running:
            print("[*] Scaling mode saved; restart the stream to apply it.")

    def on_audio_channels_changed(self, *_):
        mode = self.combo_audio_channels.currentData() or "auto"
        if mode not in AUDIO_CHANNEL_KEYS:
            mode = "auto"
        self.saved_cfg["audio_channels"] = mode
        _ev("save_settings", save_settings)({"audio_channels": mode})
        if self._ipc is not None and self._ipc.connected:
            if self._ipc.set_audio_channels(mode):
                print(f"[*] Audio layout -> {mode}")
        elif self.streamer.is_running:
            print("[*] Audio layout saved; restart the stream to apply it.")

    def _update_osd_controls(self):
        if not hasattr(self, "combo_osd_pos"):
            return
        clean_feed = self.chk_streamer.isChecked()
        quicknav_on = bool(getattr(self, "chk_quicknav", None) and self.chk_quicknav.isChecked())
        allowed = (
            (self.chk_osd.isChecked() or quicknav_on)
            and not clean_feed
            and not bool(getattr(self, "uvc_mode", False))
        )
        self.combo_osd_pos.setEnabled(allowed)
        if hasattr(self, "osd_pos_effect"):
            self.osd_pos_effect.setOpacity(1.0 if allowed else 0.45)
        if hasattr(self, "chk_quicknav"):
            self.chk_quicknav.setEnabled(not clean_feed)
        if hasattr(self, "chk_quicknav_fs"):
            qn_active = bool(getattr(self, "chk_quicknav", None) and self.chk_quicknav.isChecked())
            self.chk_quicknav_fs.setEnabled(qn_active and not clean_feed)

    def on_quicknav_changed(self, enabled: bool):
        self.saved_cfg["quicknav_enabled"] = bool(enabled)
        _ev("save_settings", save_settings)({"quicknav_enabled": bool(enabled)})
        self._update_osd_controls()
        self._sync_osd_mode()

    def on_quicknav_fs_changed(self, enabled: bool):
        self.saved_cfg["quicknav_fs_only"] = bool(enabled)
        _ev("save_settings", save_settings)({"quicknav_fs_only": bool(enabled)})
        self._sync_osd_mode()

    def on_osd_changed(self, enabled: bool):
        if self.uvc_mode:
            self.saved_cfg["uvc_fullscreen_stats"] = bool(enabled)
            _ev("save_settings", save_settings)({"uvc_fullscreen_stats": bool(enabled)})
            return
        self.saved_cfg["osd_enabled"] = bool(enabled)
        _ev("save_settings", save_settings)({"osd_enabled": bool(enabled)})
        self._update_osd_controls()
        if self._ipc is not None and self._ipc.connected:
            self._ipc.set_osd(bool(enabled))
        elif self.duo_mode and self.streamer.is_running:
            self.streamer.ctl("osd", "1" if enabled else "0")
        elif self.streamer.is_running:
            print(
                "[*] OSD setting saved; use Tab/I for stats and O for "
                "Quick Navigation in the gaming window."
            )

    def on_osd_pos_changed(self, *_):
        pos = normalize_osd_position(self.combo_osd_pos.currentData() or "top")
        self.saved_cfg["osd_position"] = pos
        _ev("save_settings", save_settings)({"osd_position": pos})
        if self._ipc is not None and self._ipc.connected:
            self._ipc.set_osd_position(pos)
        elif self.duo_mode and self.streamer.is_running:
            self.streamer.ctl("osd_pos", pos)

    def on_v4l2_toggled(self, enabled: bool):
        """Persist the preference and apply it live when an engine runs."""
        _ev("save_settings", save_settings)({"v4l2_loopback": bool(enabled)})
        self.saved_cfg["v4l2_loopback"] = bool(enabled)

        if self._ipc is None or not self._ipc.connected:
            self._refresh_integrations_view(probe_audio=False)
            return  # applied by the next start

        v4l2_dev = self._v4l2_nodes()[0]
        if enabled and not os.path.exists(v4l2_dev):
            preload_lib = self.card_profile.preload_library or "userspace SHM"
            self._set_vfio_notice(
                "Loopback Node Absent",
                f"{v4l2_dev} not found. PipeWire and Userspace SHM ({preload_lib}) are already active module-free.",
                seconds=6.0,
            )
            self.chk_v4l2.blockSignals(True)
            self.chk_v4l2.setChecked(False)
            self.chk_v4l2.blockSignals(False)
            _ev("save_settings", save_settings)({"v4l2_loopback": False})
            self.saved_cfg["v4l2_loopback"] = False
            self._refresh_integrations_view(probe_audio=False)
            return

        if self._ipc.set_v4l2(bool(enabled), v4l2_dev):
            self._set_vfio_notice(
                "Virtual Camera",
                (f"Dynamically attached to {v4l2_dev}" if enabled else "Dynamically detached"),
                seconds=5.0,
            )
            print(f"[*] Virtual Camera {'attached' if enabled else 'detached'} live")
        else:
            self._set_vfio_notice(
                "Virtual Camera",
                "Live switch refused; it applies on the next start",
                seconds=8.0,
            )
        self._refresh_integrations_view(probe_audio=False)

    def on_hdr_toggled(self, enabled: bool):
        _ev("save_settings", save_settings)({"hdr_tonemap": bool(enabled)})
        self.saved_cfg["hdr_tonemap"] = bool(enabled)
        if hasattr(self, "spin_hdr_exposure"):
            self.spin_hdr_exposure.setEnabled(bool(enabled))
        if hasattr(self, "slider_hdr_exposure"):
            self.slider_hdr_exposure.setEnabled(bool(enabled))
        if hasattr(self, "btn_hdr_exp_reset"):
            self.btn_hdr_exp_reset.setEnabled(bool(enabled))
        if self._ipc is not None and self._ipc.connected:
            self._ipc.set_hdr(bool(enabled), float(self.spin_hdr_exposure.value()))
        elif self.streamer.is_running:
            print("[*] HDR setting saved; applies on the next start.")

    def on_hdr_exposure_changed(self, value: float):
        val = float(value)
        self.saved_cfg["hdr_exposure"] = val
        if hasattr(self, "slider_hdr_exposure") and self.slider_hdr_exposure.isSliderDown():
            self._pending_settings_save["hdr_exposure"] = val
        else:
            self._schedule_settings_save({"hdr_exposure": val})
        if self._ipc is not None and self._ipc.connected:
            self._pending_ipc_hdr = (self.chk_hdr.isChecked(), val)
            if not self._ipc_hdr_timer.isActive():
                self._ipc_hdr_timer.start()

    def _flush_ipc_hdr(self):
        pending = getattr(self, "_pending_ipc_hdr", None)
        if pending is not None:
            self._pending_ipc_hdr = None
            if self._ipc is not None and self._ipc.connected:
                self._ipc.set_hdr(pending[0], pending[1])

    def _on_hdr_slider_released(self):
        if hasattr(self, "_ipc_hdr_timer"):
            self._ipc_hdr_timer.stop()
        self._flush_ipc_hdr()
        self._pending_settings_save["hdr_exposure"] = float(self.spin_hdr_exposure.value())
        self._flush_pending_settings()

    # -----------------------------------------------------------------
    # Frame generation & CAS
    # -----------------------------------------------------------------
    def _framegen_config(self) -> Dict:
        mode = self.combo_framegen.currentData() or "off"
        if mode not in FRAMEGEN_KEYS:
            mode = "off"
        mult = (
            int(mode[0])
            if mode in ("2x", "3x", "4x")
            else int(self.saved_cfg.get("fg_multiplier", 2))
        )
        backend = (
            self.combo_fg_backend.currentData()
            if hasattr(self, "combo_fg_backend")
            else self.saved_cfg.get("fg_backend", "lsfg")
        )
        if backend not in ("lsfg", "native"):
            backend = "lsfg"
        dedup = self.chk_fg_dedup.isChecked() if hasattr(self, "chk_fg_dedup") else False
        hud_preset = (
            self.combo_fg_hud.currentData()
            if hasattr(self, "combo_fg_hud")
            else self.saved_cfg.get("fg_hud_preset", "auto")
        )
        if hud_preset not in ("auto", "crosshair", "subtitles", "corners", "all"):
            hud_preset = "auto"
        return {
            "framegen_mode": mode,
            "fg_multiplier": max(2, min(4, mult)),
            "fg_backend": backend,
            "fg_dedup": dedup,
            "fg_flow_scale": max(0.5, min(1.0, self.slider_flow.value() / 100.0)),
            "fg_perf_mode": self.chk_fg_perf.isChecked(),
            "fg_low_latency": self.chk_fg_ll.isChecked(),
            "fg_hud_preset": hud_preset,
        }

    def _apply_framegen(self, persist: bool = True):
        if not hasattr(self, "combo_framegen"):
            return
        cfg = self._framegen_config()
        self.saved_cfg.update(cfg)
        if persist:
            _ev("save_settings", save_settings)(cfg)
        self._write_native_fg_live_cfg(cfg)
        if self._ipc is not None and self._ipc.connected:
            wire_mode = (
                "off"
                if cfg["framegen_mode"] == "off"
                else ("30to60" if cfg["fg_dedup"] else "60to120")
            )
            self._ipc.set_framegen(
                wire_mode,
                cfg["fg_flow_scale"],
                cfg["fg_perf_mode"],
                cfg["fg_low_latency"],
                multiplier=cfg["fg_multiplier"],
                dedup=cfg["fg_dedup"],
                backend=cfg["fg_backend"],
            )
        else:
            self._refresh_idle_fg_status()
            if self.streamer.is_running:
                print("[*] Frame generation saved; applies on the next start.")
        self._refresh_fg_hz_warning(cfg)

    def _write_native_fg_live_cfg(self, cfg: Dict):
        try:
            hud_map = {"auto": 0, "crosshair": 1, "subtitles": 2, "corners": 3, "all": 4}
            hud_val = hud_map.get(str(cfg.get("fg_hud_preset", "auto")), 0)
            cfg_dir = os.path.expanduser("~/.config/everlive")
            os.makedirs(cfg_dir, exist_ok=True)
            tmp_path = os.path.join(cfg_dir, ".native_fg_live.cfg.tmp")
            dst_path = os.path.join(cfg_dir, "native_fg_live.cfg")
            with open(tmp_path, "w", encoding="utf-8") as fh:
                fh.write(f"hud={hud_val}\n")
            os.replace(tmp_path, dst_path)
        except OSError:
            pass

    def _refresh_fg_hz_warning(self, cfg: Optional[Dict] = None):
        lbl = getattr(self, "lbl_fg_hz_warn", None)
        if lbl is None:
            return
        cfg = cfg or self._framegen_config()
        mode = cfg.get("framegen_mode", "off")
        mult = int(cfg.get("fg_multiplier") or 2)
        if mode == "off" or mult != 3:
            lbl.setVisible(False)
            return
        hz = 0.0
        try:
            scr = QGuiApplication.primaryScreen()
            if scr is not None:
                hz = float(scr.refreshRate() or 0.0)
        except Exception:
            hz = 0.0
        if hz > 0.0 and abs(round(hz / 90.0) * 90.0 - hz) > 2.0:
            lbl.setText(
                f"⚠ 3× (~90/180 FPS) does not pace evenly into your {int(round(hz))} Hz display; "
                "use 2× or 4× for tear-free pacing."
            )
            lbl.setVisible(True)
        else:
            lbl.setVisible(False)

    def on_framegen_changed(self, *_):
        self._apply_framegen()

    def _sync_fg_backend_controls(self):
        for w_attr in ("slider_flow", "lbl_flow", "chk_fg_perf", "chk_fg_ll"):
            w = getattr(self, w_attr, None)
            if w is not None:
                w.setEnabled(True)
        backend = (
            self.combo_fg_backend.currentData()
            if hasattr(self, "combo_fg_backend")
            else self.saved_cfg.get("fg_backend", "lsfg")
        )
        is_native = str(backend or "").lower() == "native"
        w = getattr(self, "combo_fg_hud", None)
        if w is not None:
            w.setEnabled(is_native)

    def on_fg_hud_preset_changed(self, *_):
        self._apply_framegen()

    def on_fg_backend_changed(self, *_):
        self._sync_fg_backend_controls()
        self._refresh_fg_readiness()
        self._apply_framegen()

    def on_fg_dedup_toggled(self, _enabled: bool):
        self._apply_framegen()

    def on_fg_perf_toggled(self, _enabled: bool):
        self._apply_framegen()

    def on_fg_low_latency_toggled(self, _enabled: bool):
        self._apply_framegen()

    def on_flow_scale_changed(self, value: int):
        self.lbl_flow.setText(f"{value}%")
        self.saved_cfg["fg_flow_scale"] = max(0.5, min(1.0, value / 100.0))
        if self.slider_flow.isSliderDown():
            return
        self._apply_framegen(persist=True)

    def _on_flow_slider_released(self):
        self._apply_framegen(persist=True)

    def _set_fg_readiness(
        self,
        layer_found: bool,
        dll_found: bool,
        dll_path: str = "",
        legacy_dll_found: Optional[bool] = None,
    ):
        """Colour the readiness badge green/amber with the exact fix."""
        self._fg_ready_ok = bool(layer_found and dll_found)
        if not hasattr(self, "lbl_fg_ready"):
            return
        if layer_found and dll_found:
            name = os.path.basename(dll_path) if dll_path else "lsfg-vk.dll"
            self.lbl_fg_ready.setText("✓ Ready")
            self.lbl_fg_ready.setStyleSheet("color: #5ED4B2; font-size: 11px; font-weight: 700;")
            self.lbl_fg_ready.setToolTip(f"LSFG-VK Ready · {name} found\n{dll_path}")
            return

        if not layer_found:
            message = "Missing lsfg-vk package (sudo pacman -S lsfg-vk)"
            short_msg = "⚠ No Layer"
        else:
            if legacy_dll_found is None:
                try:
                    legacy_dll_found = bool(probe_lsfg_vk().get("legacy_dll_found"))
                except Exception:
                    legacy_dll_found = False
            if legacy_dll_found:
                message = "Select 'lsfg-vk' Beta in Steam (Lossless Scaling -> Properties -> Betas)"
                short_msg = "⚠ Beta Req."
            else:
                message = "Missing Lossless Scaling in Steam (enable 'lsfg-vk' Beta)"
                short_msg = "⚠ No DLL"
        self.lbl_fg_ready.setText(short_msg)
        self.lbl_fg_ready.setStyleSheet("color: #F5C84B; font-size: 11px; font-weight: 700;")
        self.lbl_fg_ready.setToolTip(
            f"{message}\n"
            "Install the lsfg-vk Vulkan layer and opt Lossless Scaling "
            "into the 'lsfg-vk' Beta in Steam, then press Re-check."
        )

    def _refresh_fg_readiness(self):
        """Offline probe so readiness is visible before any stream starts."""
        backend = (
            self.combo_fg_backend.currentData()
            if hasattr(self, "combo_fg_backend")
            else self.saved_cfg.get("fg_backend", "lsfg")
        )
        if str(backend or "").lower() == "native":
            probe = _ev("probe_native_fg", probe_native_fg)()
            lib = str(probe.get("lib_path") or "") if probe.get("ready") else ""
            self._fg_ready_ok = bool(lib)
            if hasattr(self, "lbl_fg_ready"):
                if lib:
                    self.lbl_fg_ready.setText("✓ Native Ready")
                    self.lbl_fg_ready.setStyleSheet(
                        "color: #5ED4B2; font-size: 11px; font-weight: 700;"
                    )
                    self.lbl_fg_ready.setToolTip(f"Native Vulkan Compute FG ready\n{lib}")
                else:
                    self.lbl_fg_ready.setText("⚠ Build Native Lib")
                    self.lbl_fg_ready.setStyleSheet(
                        "color: #F5C84B; font-size: 11px; font-weight: 700;"
                    )
                    self.lbl_fg_ready.setToolTip(
                        "Build libeverlive-fg-native.so in tools/opengc573-userd"
                    )
            return
        try:
            probe = probe_lsfg_vk()
        except Exception:
            probe = {
                "layer_found": False,
                "dll_found": False,
                "legacy_dll_found": False,
                "dll_path": "",
            }
        self._set_fg_readiness(
            bool(probe.get("layer_found")),
            bool(probe.get("dll_found")),
            str(probe.get("dll_path") or ""),
            bool(probe.get("legacy_dll_found")),
        )

    def on_fg_recheck(self):
        self._refresh_fg_readiness()
        if not (self._ipc is not None and self._ipc.connected):
            self._refresh_idle_fg_status()

    def _refresh_idle_fg_status(self):
        """Reflect the selected Frame Generation preset while idle."""
        cfg = self._framegen_config()
        mode = cfg["framegen_mode"]
        mult = int(cfg.get("fg_multiplier") or 2)
        dedup = bool(cfg.get("fg_dedup"))
        if mode == "off":
            self._fg_summary = ""
            self._fg_fps_badge = ""
        elif not getattr(self, "_fg_ready_ok", False):
            self._fg_summary = "LSFG-VK Missing"
            self._fg_fps_badge = ""
        else:
            dedup_tag = " (Dedup)" if dedup else ""
            self._fg_summary = f"LSFG {mult}x{dedup_tag}: Standby"
            self._fg_fps_badge = ""
        self._fg_mult = mult
        self._fg_present_fps = 0.0
        self._update_telemetry_cards(getattr(self, "_remote_status", None))

    def _update_framegen_status(self, fg: Dict, headless: bool = False):
        """Render the engine's live cadence into telemetry summaries."""
        if not isinstance(fg, dict):
            return
        raw_mode = str(fg.get("mode", "off")).lower()
        mult = max(2, min(4, int(fg.get("multiplier") or 2)))
        present = float(fg.get("present_fps") or 0.0)
        output = float(fg.get("output_fps") or 0.0)
        dedup_live = bool(fg.get("deduplicator_active")) or raw_mode == "30to60"
        self._fg_mult = mult

        if raw_mode == "off":
            self._fg_summary = ""
            self._fg_fps_badge = ""
            self._fg_present_fps = 0.0
            self._fg_output_fps = 0.0
            return

        is_native = fg.get("backend") == "native"
        if not is_native and not (fg.get("layer_found") and fg.get("dll_found")):
            self._fg_summary = "LSFG-VK Missing"
            self._fg_fps_badge = ""
            self._fg_present_fps = 0.0
            self._fg_output_fps = 0.0
            return

        dedup_tag = " (Dedup)" if dedup_live else ""
        if headless:
            tag = "Native" if is_native else "LSFG"
            self._fg_summary = f"{tag} {mult}x{dedup_tag}: Armed"
            self._fg_fps_badge = ""
            self._fg_present_fps = 0.0
            self._fg_output_fps = 0.0
            return

        if not is_native and fg.get("vulkan_active") is False:
            self._fg_summary = "OpenGL Fallback (No FG)"
            self._fg_fps_badge = ""
            self._fg_present_fps = 0.0
            self._fg_output_fps = 0.0
            return

        tag = "Native" if is_native else "LSFG"
        self._fg_summary = f"{tag} {mult}x{dedup_tag}: {present:.0f}→{output:.0f} FPS"
        self._fg_fps_badge = f"{present:.0f}→{output:.0f} FPS ({mult}x)"
        self._fg_present_fps = present
        self._fg_output_fps = output

    def on_preset_changed(self, *_):
        if self.vfio_mode:
            self._on_edid_profile_changed()
            return
        preset = self.combo_presets.currentText()
        _ev("save_settings", save_settings)({"preset": preset})
        if self.streamer.is_running:
            self.streamer.stop()
            QTimer.singleShot(150, self._restart_gaming_after_preset_change)

    def _restart_gaming_after_preset_change(self):
        if self._launch_mode == "gaming" and not self._ipc_shutdown:
            self.start_gaming_screen()

    def _edid_profile_label(self) -> str:
        if getattr(self, "duo_mode", False):
            return (
                "Bridge EDID"
                if bool(self.saved_cfg.get("duo_edid_bridge", True))
                else "Downstream Copy"
            )
        profile = self.saved_cfg.get("edid_profile", "default")
        if profile == "custom":
            path = self.saved_cfg.get("edid_custom_path", "")
            return os.path.basename(path) if path else "default"
        return profile

    def _update_vdev_label(self):
        if not self.vfio_mode or not hasattr(self, "lbl_vdev"):
            return
        pci = self.streamer.hw_info.get("pci") or "auto"
        if self.duo_mode:
            if self.streamer.v4l2_device:
                out = (
                    f"{self.streamer.v4l2_device}"
                    f" + {self.streamer.v4l2_device_2 or V4L2_DUO_SECOND_DEVICE}"
                )
            else:
                shm_nodes = " + ".join(self.card_profile.preload_nodes) or self._preload_node()
                out = f"PipeWire & SHM ({shm_nodes})"
            edid = (
                "internal bridge"
                if self.saved_cfg.get("duo_edid_bridge", True)
                else "downstream copy"
            )
            self.lbl_vdev.setText(f"PCI: {pci} • EDID: {edid} • Out: {out}")
            return
        loop = (
            f" • Out: {self.streamer.v4l2_device}"
            if getattr(self.streamer, "v4l2_device", None)
            else f" • Out: SHM ({self._preload_node()}) & PipeWire"
        )
        self.lbl_vdev.setText(self._kv_link_text(f"PCI: {pci}").replace(" · ", " • ") + loop)
        if hasattr(self, "bottom_box"):
            self.bottom_box.setToolTip(self.lbl_vdev.text())

    def _restore_edid_selection(self):
        idx = self.combo_presets.findData(self.saved_cfg.get("edid_profile", "default"))
        if idx < 0:
            idx = self.combo_presets.findData("default")
        if idx >= 0:
            self.combo_presets.blockSignals(True)
            self.combo_presets.setCurrentIndex(idx)
            self.combo_presets.blockSignals(False)

    def _commit_edid_selection(self, profile: str, custom_path: str = ""):
        self.saved_cfg["edid_profile"] = profile
        settings = {"edid_profile": profile}
        if custom_path:
            self.saved_cfg["edid_custom_path"] = custom_path
            settings["edid_custom_path"] = custom_path
        _ev("save_settings", save_settings)(settings)

        if profile == "custom":
            idx = self.combo_presets.findData("custom")
            if idx >= 0 and custom_path:
                self.combo_presets.blockSignals(True)
                self.combo_presets.setItemText(idx, f"Custom: {os.path.basename(custom_path)}")
                self.combo_presets.setCurrentIndex(idx)
                self.combo_presets.blockSignals(False)

        self._sync_edid_telemetry_label()
        self._update_vdev_label()
        if self.streamer.is_running:
            target_edid = custom_path if profile == "custom" else profile
            if (
                self._ipc is not None
                and self._ipc.connected
                and target_edid
                and self._ipc.request("edid.set", {"profile": target_edid})
            ):
                self._set_vfio_notice(
                    "EDID Applied Live",
                    f"Reprogrammed IT6805/IT6664 DDC RAM to '{self._edid_profile_label()}'",
                    seconds=4.0,
                )
            else:
                print("[*] EDID profile saved; restart the Gaming Screen to apply it.")

    def _on_edid_profile_changed(self):
        key = self.combo_presets.currentData()
        if key != "custom":
            self._commit_edid_selection(key or "default")
            return

        path, _ = QFileDialog.getOpenFileName(
            self,
            "Load custom EDID",
            self.saved_cfg.get("edid_custom_path", ""),
            "EDID files (*.bin *.edid);;All files (*)",
        )
        if not path:
            self._restore_edid_selection()
            return
        try:
            size = os.path.getsize(path)
        except OSError:
            size = 0
        if size < 256:
            QMessageBox.warning(
                self,
                "Invalid EDID",
                "The selected file must contain at least 256 bytes "
                "(one base block plus one CEA-861 extension block).",
            )
            self._restore_edid_selection()
            return
        self._commit_edid_selection("custom", path)

    def on_led_changed(self, index: int):
        mode = self.combo_led.currentData()
        if mode is not None:
            self.apply_led(mode)

    def toggle_mute(self):
        self._set_mute_visual(not self.muted)
        self._mute_pending_until = time.monotonic() + 0.6
        if self._ipc is not None and self._ipc.connected:
            self._ipc.set_mute(self.muted)
            return
        if self.duo_mode and self.streamer.is_running:
            self.streamer.ctl("mute", "1" if self.muted else "0")
        set_audio_mute(self.muted)
        if self.vfio_mode:
            # Re-arm the retry window if the sink-input is not there yet.
            self._vfio_volume_applies = 0

    def _set_mute_visual(self, muted: bool):
        self.muted = bool(muted)
        if not hasattr(self, "btn_mute"):
            return
        icon_name = "mute" if self.muted else "volume"
        self.btn_mute.set_icon(
            icon_name, color=ui_theme.ON_ACCENT if self.muted else ui_theme.TEXT_MUTED
        )
        self.btn_mute.setToolTip("Unmute HDMI audio" if self.muted else "Mute HDMI audio")
        self.btn_mute.setStyleSheet(
            "QPushButton#iconButton {"
            f" background-color: {ui_theme.DANGER_BG};"
            f" border: 1px solid {ui_theme.DANGER_BORDER}; }}"
            if self.muted
            else ""
        )

    def on_volume_changed(self, val: int):
        self.lbl_vol.setText(f"{val}%")
        vol_norm = val / 100.0
        self.saved_cfg["volume"] = vol_norm
        if hasattr(self, "slider_vol") and self.slider_vol.isSliderDown():
            self._pending_settings_save["volume"] = vol_norm
        else:
            self._schedule_settings_save({"volume": vol_norm})
        if self.muted:
            return
        if self._ipc is not None and self._ipc.connected:
            self._pending_ipc_vol = vol_norm
            if not self._ipc_vol_timer.isActive():
                self._ipc_vol_timer.start()
            return
        if self.duo_mode and self.streamer.is_running:
            self._audio_worker.set_duo_volume(self.streamer, val)
        self._audio_worker.set_volume(val)
        if self.vfio_mode:
            self._vfio_volume_applies = 0

    def _flush_ipc_volume(self):
        pending = getattr(self, "_pending_ipc_vol", None)
        if pending is not None:
            self._pending_ipc_vol = None
            if self._ipc is not None and self._ipc.connected:
                self._ipc.set_volume(pending)

    def _on_volume_slider_released(self):
        if hasattr(self, "_ipc_vol_timer"):
            self._ipc_vol_timer.stop()
        self._flush_ipc_volume()
        self._pending_settings_save["volume"] = self.slider_vol.value() / 100.0
        self._flush_pending_settings()
