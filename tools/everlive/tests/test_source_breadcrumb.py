#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-2.0-only
"""Tests for the compact header capture-source breadcrumb bar."""

from __future__ import annotations

import os
import sys
import unittest
from pathlib import Path
from unittest import mock

os.environ.setdefault("QT_QPA_PLATFORM", "offscreen")

REPO_ROOT = Path(__file__).resolve().parents[3]
sys.path.insert(0, str(REPO_ROOT / "tools" / "everlive"))

import everlive_viewer as ev  # noqa: E402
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
HWS_UNBOUND = {
    "pci": "0000:84:00.0",
    "model": "hwsuhd",
    "driver": None,
    "mode": "unknown",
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
class SourceBreadcrumbTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls) -> None:
        from PySide6.QtWidgets import QApplication

        cls.app = QApplication.instance() or QApplication([])

    def _make_window(self, cards: list[dict], *, duo_input: int = 0):
        streamer = mock.MagicMock()
        streamer.get_stats.return_value = {}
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

        with (
            mock.patch.object(ev, "detect_capture_cards", return_value=cards),
            mock.patch.object(
                ev,
                "load_settings",
                return_value={"ui_mode": "simple", "multiview": False, "duo_input": duo_input},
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

    def test_duo_shows_breadcrumb_slash_and_segmented_hdmi_toggle(self) -> None:
        win = self._make_window([GC570D])
        self.addCleanup(win.deleteLater)

        self.assertTrue(win.lbl_card_title.isHidden())
        self.assertTrue(hasattr(win, "combo_card"))
        self.assertEqual(win.combo_card.objectName(), "sourceBreadcrumbCard")
        self.assertEqual(win.combo_card.compact_label(), "GC570D")
        self.assertEqual(win.combo_card.status_dot_color(), ui_theme.MINT)
        self.assertFalse(win.combo_card.grab().isNull())

        self.assertTrue(win.lbl_bus_badge.isHidden())
        self.assertFalse(win.lbl_source_slash.isHidden())
        self.assertIsInstance(win.combo_duo_input, ui_widgets.SegmentedControl)
        self.assertEqual(win.combo_duo_input.objectName(), "sourceBreadcrumbSegment")
        self.assertFalse(win.combo_duo_input.isHidden())
        self.assertEqual(win.combo_duo_input.itemData(0), 0)
        self.assertEqual(win.combo_duo_input.itemData(1), 1)
        self.assertEqual(win.combo_duo_input.currentData(), 0)

        with mock.patch.object(win, "on_duo_input_changed", wraps=win.on_duo_input_changed) as cb:
            win.combo_duo_input.currentIndexChanged.connect(cb)
            win.combo_duo_input._buttons[1].click()
            self.assertEqual(win.combo_duo_input.currentData(), 1)
            win.streamer.set_duo_input.assert_called_with(1)
            cb.assert_called_with(1)

            win.combo_duo_input._buttons[0].click()
            self.assertEqual(win.combo_duo_input.currentData(), 0)
            win.streamer.set_duo_input.assert_called_with(0)
            cb.assert_called_with(0)

    def test_single_input_pcie_cards_hide_slash_hdmi_and_usb_badge(self) -> None:
        win = self._make_window([GC573])
        self.addCleanup(win.deleteLater)
        self.assertTrue(win.lbl_card_title.isHidden())
        self.assertEqual(win.combo_card.compact_label(), "GC573")
        self.assertEqual(win.combo_card.status_dot_color(), ui_theme.MINT)
        self.assertTrue(win.lbl_source_slash.isHidden())
        self.assertTrue(win.combo_duo_input.isHidden())
        self.assertTrue(win.lbl_bus_badge.isHidden())

        # Doctor warning flips the status dot to amber without changing the label.
        win._onboarding_doctor_checks = [
            {
                "id": "user.memlock",
                "status": "fail",
                "detail": "RLIMIT_MEMLOCK too low",
                "fix": "sudo /usr/local/libexec/everlive-setcap /usr/local/bin/gc573_user_streamer",
            }
        ]
        win._refresh_card_switcher()
        self.assertEqual(win.combo_card.status_dot_color(), ui_theme.WARN)

    def test_unbound_pcie_card_shows_amber_dot_and_compact_bind_button(self) -> None:
        win = self._make_window([HWS_UNBOUND])
        self.addCleanup(win.deleteLater)
        self.assertTrue(win.lbl_card_title.isHidden())
        self.assertEqual(win.combo_card.compact_label(), "HWS UHD")
        self.assertEqual(win.combo_card.status_dot_color(), ui_theme.WARN)
        self.assertFalse(win.btn_bind_card.isHidden())
        self.assertEqual(win.btn_bind_card.height(), 24)
        self.assertTrue(win.lbl_source_slash.isHidden())
        self.assertTrue(win.combo_duo_input.isHidden())
        self.assertTrue(win.lbl_bus_badge.isHidden())

    def test_usb_card_shows_bus_badge_and_hides_duo_controls(self) -> None:
        win = self._make_window([GC553G2])
        self.addCleanup(win.deleteLater)
        self.assertTrue(win.lbl_card_title.isHidden())
        self.assertEqual(win.combo_card.compact_label(), "GC553G2")
        self.assertEqual(win.combo_card.status_dot_color(), ui_theme.MINT)
        self.assertFalse(win.lbl_bus_badge.isHidden())
        self.assertEqual(win.lbl_bus_badge.text(), "USB")
        self.assertTrue(win.lbl_source_slash.isHidden())
        self.assertTrue(win.combo_duo_input.isHidden())

    def test_multi_card_keeps_compact_multiview_button_before_slash(self) -> None:
        win = self._make_window([GC570D, GC573])
        self.addCleanup(win.deleteLater)
        self.assertTrue(hasattr(win, "btn_multiview"))
        self.assertFalse(win.btn_multiview.isHidden())
        self.assertEqual(win.btn_multiview.height(), 24)
        layout = win.source_group.layout()
        self.assertLess(
            layout.indexOf(win.combo_card),
            layout.indexOf(win.btn_multiview),
        )
        self.assertLess(
            layout.indexOf(win.btn_multiview),
            layout.indexOf(win.lbl_source_slash),
        )

    def test_no_card_fallback_shows_lbl_card_title(self) -> None:
        win = self._make_window([])
        self.addCleanup(win.deleteLater)
        self.assertFalse(hasattr(win, "combo_card"))
        self.assertFalse(win.lbl_card_title.isHidden())
        self.assertEqual(win.lbl_card_title.text(), "NO CAPTURE CARD")
        self.assertTrue(win.lbl_bus_badge.isHidden())
        self.assertTrue(win.lbl_source_slash.isHidden())
        self.assertTrue(win.combo_duo_input.isHidden())

    def test_breadcrumb_popup_sizing_and_delegate(self) -> None:
        win = self._make_window([GC570D])
        self.addCleanup(win.deleteLater)
        view = win.combo_card.view()
        self.assertIsNotNone(view)
        self.assertEqual(view.objectName(), "sourceBreadcrumbPopup")
        sz = win.combo_card.popup_content_size()
        self.assertEqual(sz.height(), 32 + 12)
        self.assertLess(sz.width(), 440)
        win.combo_card.showPopup()
        self.assertTrue(view.isVisible())
        win.combo_card.hidePopup()

    def test_header_controls_share_equal_height_and_vertical_alignment(self) -> None:
        win = self._make_window([GC570D])
        self.addCleanup(win.deleteLater)
        win.show()
        self.app.processEvents()

        self.assertEqual(win.source_group.height(), ui_theme.CONTROL_H)
        self.assertEqual(win.action_group.height(), ui_theme.CONTROL_H)
        self.assertEqual(win.combo_ui_mode.height(), ui_theme.CONTROL_H)
        self.assertEqual(win.source_group.y(), win.action_group.y())
        self.assertEqual(win.action_group.y(), win.combo_ui_mode.y())
        self.assertEqual(win.combo_duo_input.height(), 28)
        self.assertEqual(win.combo_duo_input._buttons[0].height(), 24)
        self.assertEqual(win.btn_launch.height(), ui_theme.CONTROL_H - 2)
        self.assertEqual(win.btn_launch.y(), 1)


if __name__ == "__main__":
    unittest.main()
