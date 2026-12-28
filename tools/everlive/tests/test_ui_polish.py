#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-2.0-only
"""Regression tests for the Console Hub UI polish pass and narrow telemetry layout."""

from __future__ import annotations

import os
import sys
import unittest
from pathlib import Path
from unittest import mock

os.environ.setdefault("QT_QPA_PLATFORM", "offscreen")

REPO_ROOT = Path(__file__).resolve().parents[3]
sys.path.insert(0, str(REPO_ROOT / "tools" / "everlive"))

import app_integrations  # noqa: E402
import everlive_cam  # noqa: E402
import everlive_viewer as ev  # noqa: E402
import service_manager  # noqa: E402
import ui_theme  # noqa: E402
import ui_widgets  # noqa: E402

GC570D = {
    "pci": "0000:03:00.0",
    "model": "gc570d",
    "driver": "vfio-pci",
    "mode": "vfio",
    "bus": "pci",
}
GC573 = {
    "pci": "0000:0a:00.0",
    "model": "gc573",
    "driver": "vfio-pci",
    "mode": "vfio",
    "bus": "pci",
}
GC553G2 = {
    "pci": None,
    "usb_port": "1-2",
    "model": "gc553g2",
    "driver": "uvcvideo",
    "mode": "uvc",
    "bus": "usb",
}


@unittest.skipUnless(ev.HAS_QT and ui_widgets.HAS_QT, "PySide6 is not installed")
class UiPolishTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls) -> None:
        from PySide6.QtWidgets import QApplication

        cls.app = QApplication.instance() or QApplication([])

    def _make_window(
        self, cards: list[dict], *, ui_mode: str = "advanced", duo_edid_bridge: bool = True
    ):
        streamer = mock.MagicMock()
        streamer.get_stats.return_value = {}
        streamer.get_signal_info.return_value = {
            "locked": False,
            "cached": True,
            "resolution": "1920x1080p",
            "framerate": "60.00 FPS",
            "audio": "No Audio",
        }
        streamer.audio_format_label.return_value = "No Audio"
        if cards:
            primary = cards[0]
            streamer.hw_info = dict(primary)
            streamer.vfio_mode = primary.get("mode") == "vfio"
            streamer.kernel_mode = primary.get("mode") == "kernel"
            streamer.uvc_mode = primary.get("mode") == "uvc"
            streamer.duo_mode = primary.get("model") == "gc570d"
            streamer.model = primary["model"]
            streamer.model_label = primary["model"].upper()
            streamer.mode = primary.get("mode", "unknown")
        else:
            streamer.hw_info = {"pci": None, "usb_port": None, "model": None}
            streamer.vfio_mode = False
            streamer.kernel_mode = False
            streamer.uvc_mode = False
            streamer.duo_mode = False
            streamer.model = "gc573"
            streamer.model_label = "No Card"
            streamer.mode = "unknown"
        streamer.is_running = False
        streamer.aspect = "auto"
        streamer.streamer_bin = "/tmp/nonexistent_engine"
        streamer._vfio_log_path = "/tmp/nonexistent_streamer.log"
        streamer.vdev = "/dev/video0"
        streamer.adev = "hw:0,0"
        streamer.pw_node = None
        streamer._vfio_metrics = {}

        with (
            mock.patch.object(ev, "detect_capture_cards", return_value=cards),
            mock.patch.object(
                ev,
                "load_settings",
                return_value={
                    "ui_mode": ui_mode,
                    "multiview": False,
                    "duo_input": 0,
                    "duo_edid_bridge": duo_edid_bridge,
                },
            ),
            mock.patch.object(ev, "save_settings"),
            mock.patch.object(ev.MainWindow, "_refresh_service_config"),
            mock.patch.object(ev.MainWindow, "_refresh_service_status"),
            mock.patch.object(ev.MainWindow, "_ipc_try_attach"),
            mock.patch.object(ev.MainWindow, "_refresh_idle_fg_status"),
            mock.patch.object(ev.MainWindow, "update_status"),
        ):
            win = ev.MainWindow(streamer)
        win._capture_cards = [dict(c) for c in cards]
        if hasattr(win, "combo_card"):
            win._refresh_card_switcher()
        return win

    def test_metric_bar_paints_cleanly_at_narrow_and_wide_widths(self) -> None:
        bar = ev.VeyraMetricBar("PCIe DMA", "#38BDF8", "#BB96F3")
        bar.set_metric(
            0.23,
            "229 MB/s (1.84G)",
            known=True,
            tip="PCIe Gen2 x4 Ring-3 DMA throughput: 229.0 MB/s (1.84 Gbps)",
            compact_text="229 MB/s",
        )
        self.assertEqual(bar._display_value_text(160.0), "229 MB/s")
        self.assertEqual(bar._display_value_text(185.0), "229 MB/s")
        self.assertEqual(bar._display_value_text(229.0), "229 MB/s")
        self.assertEqual(bar._display_value_text(230.0), "229 MB/s (1.84G)")
        self.assertEqual(bar._display_value_text(260.0), "229 MB/s (1.84G)")

        for width in (160, 185, 260):
            bar.resize(width, 24)
            bar.show()
            self.app.processEvents()
            pix = bar.grab()
            self.assertFalse(pix.isNull(), f"grab failed at width={width}")

    def test_device_controls_hidden_in_vfio_and_conditional_in_uvc(self) -> None:
        for card in (GC570D, GC573):
            win = self._make_window([card])
            self.addCleanup(win.deleteLater)
            self.assertTrue(win._card_cam_ctrl.isHidden())

        with mock.patch.object(everlive_cam, "query_camera_controls", return_value={}):
            win_empty = self._make_window([GC553G2])
            self.addCleanup(win_empty.deleteLater)
            self.assertTrue(win_empty._card_cam_ctrl.isHidden())

        fake_ctrls = {"brightness": {"type": "int", "min": 0, "max": 255, "step": 1, "value": 128}}
        with mock.patch.object(everlive_cam, "query_camera_controls", return_value=fake_ctrls):
            win_uvc = self._make_window([GC553G2])
            self.addCleanup(win_uvc.deleteLater)
            self.assertFalse(win_uvc._card_cam_ctrl.isHidden())

    def test_edid_profile_deduplicated_on_gc570d_and_visible_on_gc573(self) -> None:
        win_duo = self._make_window([GC570D], duo_edid_bridge=True)
        self.addCleanup(win_duo.deleteLater)

        self.assertTrue(win_duo._presets_field.isHidden())
        self.assertFalse(win_duo.lbl_duo_edid_note.isHidden())
        self.assertIsInstance(win_duo.seg_edid_mode, ui_widgets.SegmentedControl)
        self.assertFalse(win_duo.seg_edid_mode.isHidden())
        self.assertTrue(win_duo.lbl_edid_mode.isHidden())
        self.assertEqual(win_duo.seg_edid_mode.itemData(0), True)
        self.assertEqual(win_duo.seg_edid_mode.itemData(1), False)
        self.assertEqual(win_duo.seg_edid_mode.currentData(), True)
        self.assertEqual(win_duo.lbl_kv_pclk.text(), "EDID: Bridge EDID")

        with mock.patch.object(ev, "save_settings"):
            win_duo.seg_edid_mode._buttons[1].click()
        self.assertEqual(win_duo.seg_edid_mode.currentData(), False)
        self.assertEqual(win_duo.lbl_kv_pclk.text(), "EDID: Downstream Copy")
        self.assertNotIn("— MHz", win_duo.lbl_kv_pclk.text())

        win_573 = self._make_window([GC573])
        self.addCleanup(win_573.deleteLater)
        self.assertFalse(win_573._presets_field.isHidden())
        self.assertTrue(win_573.lbl_duo_edid_note.isHidden())
        self.assertTrue(win_573.seg_edid_mode.isHidden())
        self.assertFalse(win_573.lbl_edid_mode.isHidden())

    def test_standby_telemetry_clears_stale_resolution(self) -> None:
        win = self._make_window([GC570D])
        self.addCleanup(win.deleteLater)

        win._set_vfio_standby(win.streamer.get_signal_info())
        self.assertEqual(win.lbl_sig_tag.text(), "● STANDBY")
        self.assertEqual(win.lbl_hero_signal.text(), "· No HDMI Signal")
        self.assertNotIn("1920", win.lbl_hero_signal.text())
        self.assertEqual(win.lbl_kv_pclk.text(), "EDID: Bridge EDID")
        self.assertNotIn("— MHz", win.lbl_kv_pclk.text())

    def test_background_service_streamlined_states(self) -> None:
        win = self._make_window([GC570D])
        self.addCleanup(win.deleteLater)

        # Uninstalled state: single primary Install button
        win._apply_service_status(
            service_manager.ServiceStatus(installed=False, enabled=False, active=False)
        )
        self.assertEqual(win.lbl_background_service.text(), "Uninstalled")
        self.assertEqual(win.service_status_dot.color(), ui_theme.TEXT_DIM)
        self.assertFalse(win.btn_service_install.isHidden())
        self.assertTrue(win._service_installed_box.isHidden())

        # Installed + stopped state
        win._apply_service_status(
            service_manager.ServiceStatus(
                installed=True,
                enabled=False,
                active=False,
                unit_path=os.path.expanduser("~/.config/systemd/user/everlive.service"),
            )
        )
        self.assertEqual(win.lbl_background_service.text(), "Stopped")
        self.assertEqual(win.service_status_dot.color(), ui_theme.WARN)
        self.assertTrue(win.btn_service_install.isHidden())
        self.assertFalse(win._service_installed_box.isHidden())
        self.assertEqual(win.btn_service_toggle.text(), "Start Service")
        self.assertFalse(win.chk_service_autostart.isChecked())
        self.assertTrue(win.btn_service_uninstall.isEnabled())

        # Active + enabled state
        win._apply_service_status(
            service_manager.ServiceStatus(
                installed=True,
                enabled=True,
                active=True,
                unit_path=os.path.expanduser("~/.config/systemd/user/everlive.service"),
            )
        )
        self.assertEqual(win.lbl_background_service.text(), "Active")
        self.assertEqual(win.service_status_dot.color(), ui_theme.MINT)
        self.assertEqual(win.btn_service_toggle.text(), "Stop Service")
        self.assertTrue(win.chk_service_autostart.isChecked())

    def test_integrations_obs_setup_wraps_and_pairs_buttons(self) -> None:
        from PySide6.QtCore import Qt
        from PySide6.QtWidgets import QTextEdit

        win = self._make_window([GC570D])
        self.addCleanup(win.deleteLater)

        self.assertEqual(win.txt_obs_snippet.lineWrapMode(), QTextEdit.WidgetWidth)
        self.assertEqual(win.txt_obs_snippet.horizontalScrollBarPolicy(), Qt.ScrollBarAlwaysOff)
        self.assertLessEqual(win.txt_obs_snippet.height(), 50)
        self.assertEqual(win.btn_copy_obs_snippet.text(), "Copy Snippet")
        self.assertIn("Shortcut", win.btn_obs_quick_shortcut.text())
        self.assertFalse(hasattr(win, "lbl_obs_path_preload_title"))

        fake_obs = app_integrations.ObsInfo(
            installed=True,
            packaging="native",
            entry=app_integrations.AppEntry(
                desktop_id="com.obsproject.Studio.desktop",
                name="OBS Studio",
                exec_line="obs %F",
                icon="obs",
                desktop_path="/usr/share/applications/com.obsproject.Studio.desktop",
                flatpak=False,
                snap=False,
            ),
            launcher_installed=False,
        )
        with mock.patch.object(app_integrations, "detect_obs", return_value=fake_obs):
            win._refresh_integrations_view(probe_audio=False)
        self.assertIn("OBS", win.lbl_obs_detected.text())

    def test_bottom_status_chip_utility_icons_and_splash_canvas(self) -> None:
        win = self._make_window([GC570D])
        self.addCleanup(win.deleteLater)

        self.assertTrue(win.chip_bar_capture._status_dot)
        self.assertEqual(win.chip_bar_capture.tone(), "idle")
        self.assertEqual(win.chip_bar_capture.status_dot_color(), "#7C8294")
        win.chip_bar_capture.set_state("CAPTURE ACTIVE · 1920 × 1080p", "active")
        self.assertEqual(win.chip_bar_capture.status_dot_color(), ui_theme.MINT)

        # Hidden in Advanced mode (even after signal badge refresh), visible in Simple mode.
        self.assertTrue(win.chip_bar_capture.isHidden())
        win._refresh_signal_badge()
        self.assertTrue(win.chip_bar_capture.isHidden())
        win._apply_ui_mode("simple", persist=False)
        self.assertFalse(win.chip_bar_capture.isHidden())
        win._refresh_signal_badge()
        self.assertFalse(win.chip_bar_capture.isHidden())
        win._apply_ui_mode("advanced", persist=False)
        self.assertTrue(win.chip_bar_capture.isHidden())

        for btn in (win.btn_discord, win.btn_github, win.btn_help):
            self.assertAlmostEqual(btn.resting_opacity(), 0.55, places=2)

        win.video_standby_overlay.resize(640, 360)
        self.assertFalse(win.video_standby_overlay.grab().isNull())


if __name__ == "__main__":
    unittest.main()
