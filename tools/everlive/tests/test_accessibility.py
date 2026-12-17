#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-2.0-only
"""Accessibility regression tests: WCAG contrast, focus rings, names, reduced motion (#131)."""

from __future__ import annotations

import os
import sys
import unittest
from pathlib import Path

os.environ.setdefault("QT_QPA_PLATFORM", "offscreen")

REPO_ROOT = Path(__file__).resolve().parents[3]
sys.path.insert(0, str(REPO_ROOT / "tools" / "everlive"))

import everlive_viewer as ev  # noqa: E402
import ui_theme  # noqa: E402
import ui_widgets  # noqa: E402


def _rel_luminance(hex_color: str) -> float:
    h = hex_color.lstrip("#")
    cs = [int(h[i : i + 2], 16) / 255.0 for i in (0, 2, 4)]
    lin = [c / 12.92 if c <= 0.03928 else ((c + 0.055) / 1.055) ** 2.4 for c in cs]
    return 0.2126 * lin[0] + 0.7152 * lin[1] + 0.0722 * lin[2]


def _contrast_ratio(fg: str, bg: str) -> float:
    l1, l2 = _rel_luminance(fg), _rel_luminance(bg)
    return (max(l1, l2) + 0.05) / (min(l1, l2) + 0.05)


class AccessibilityThemeAndDocsTests(unittest.TestCase):
    def test_text_tokens_meet_wcag_aa_contrast(self) -> None:
        for fg_name in ("TEXT", "LABEL", "TEXT_MUTED", "TEXT_DIM"):
            fg = getattr(ui_theme, fg_name)
            for bg_name in ("BG", "SURFACE", "SURFACE_RAISED", "SURFACE_HOVER", "INPUT_BG"):
                bg = getattr(ui_theme, bg_name)
                ratio = _contrast_ratio(fg, bg)
                self.assertGreaterEqual(
                    ratio,
                    4.5,
                    f"{fg_name} ({fg}) on {bg_name} ({bg}) has contrast {ratio:.2f}:1 < 4.5:1",
                )

    def test_stylesheet_includes_visible_focus_rules(self) -> None:
        qss = ui_theme.build_stylesheet()
        for selector in (
            "QPushButton:focus",
            "QPushButton#iconButton:focus",
            "QPushButton#segmentButton:focus",
            "QLineEdit:focus",
            "QDoubleSpinBox:focus",
            "QSlider::handle:horizontal:focus",
        ):
            self.assertIn(selector, qss)

    def test_qa_matrix_has_accessibility_checklist(self) -> None:
        qa_md = (REPO_ROOT / "docs" / "QA-MATRIX.md").read_text(encoding="utf-8")
        self.assertIn("Accessibility Checklist (P6-2)", qa_md)
        self.assertIn("Reduced Motion", qa_md)


@unittest.skipUnless(ev.HAS_QT and ui_widgets.HAS_QT, "PySide6 is not installed")
class AccessibilityWidgetTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls) -> None:
        from PySide6.QtWidgets import QApplication

        cls.app = QApplication.instance() or QApplication([])

    def test_icon_button_syncs_accessible_name_and_description(self) -> None:
        btn = ui_widgets.IconButton("fa-solid:play", "Start Gaming (F5)")
        self.assertEqual(btn.accessibleDescription(), "Start Gaming (F5)")
        self.assertEqual(btn.accessibleName(), "Start Gaming")

        btn.setToolTip("Stop Recording (Ctrl+R)")
        self.assertEqual(btn.accessibleDescription(), "Stop Recording (Ctrl+R)")
        self.assertEqual(btn.accessibleName(), "Stop Recording")

    def test_toggle_row_and_segmented_control_accessibility_and_reduced_motion(self) -> None:
        from PySide6.QtCore import Qt

        row = ui_widgets.ToggleRow("HDR Tonemapping", "Tone-map HDR10 to SDR")
        self.assertEqual(row.switch.accessibleName(), "HDR Tonemapping")
        self.assertEqual(row.switch.accessibleDescription(), "Tone-map HDR10 to SDR")
        self.assertEqual(row.switch.focusPolicy(), Qt.StrongFocus)

        ui_widgets.ToggleSwitch.set_global_reduced_motion(True)
        try:
            row.switch.show()
            self.app.processEvents()
            row.switch.setChecked(True)
            self.assertEqual(row.switch.get_knob_position(), 1.0)
        finally:
            ui_widgets.ToggleSwitch.set_global_reduced_motion(False)
            row.close()

        seg = ui_widgets.SegmentedControl([("Simple", "simple"), ("Advanced", "advanced")])
        self.assertEqual(seg.accessibleName(), "segmentedControl")
        self.assertEqual(seg._buttons[0].accessibleName(), "Simple")
        self.assertEqual(seg._buttons[1].accessibleName(), "Advanced")

    def test_custom_perf_orb_has_accessible_name(self) -> None:
        orb = ev.VeyraPerfOrb("FPS")
        self.assertEqual(orb.accessibleName(), "FPS Telemetry Gauge")


if __name__ == "__main__":
    unittest.main()
