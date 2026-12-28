#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-2.0-only
"""Tests for the Console Hub design tokens."""

import os
import re
import sys
import unittest

os.environ.setdefault("QT_QPA_PLATFORM", "offscreen")
sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))

import ui_theme  # noqa: E402


class TokenTests(unittest.TestCase):
    def test_named_colors_are_hex(self):
        for name in (
            "BG",
            "SURFACE",
            "SURFACE_RAISED",
            "BORDER",
            "TEXT",
            "TEXT_MUTED",
            "ACCENT",
            "ACCENT_SOFT",
            "BLUE",
            "MINT",
            "WARN",
            "DANGER",
        ):
            value = getattr(ui_theme, name)
            self.assertRegex(value, r"^#[0-9A-Fa-f]{6}$", name)

    def test_stylesheet_substitutes_every_token(self):
        stylesheet = ui_theme.build_stylesheet()
        self.assertEqual(ui_theme.missing_tokens(stylesheet), [])
        self.assertNotIn("@", stylesheet)
        self.assertNotRegex(stylesheet, r"@[A-Z_]+@")

    def test_stylesheet_keeps_shell_selectors(self):
        stylesheet = ui_theme.build_stylesheet()
        for selector in (
            "QFrame#headerBar",
            "QFrame#videoStageFrame",
            "QFrame#cardFrame",
            "QFrame#bottomBar",
            "QWidget#inspectorTabbar",
            "QWidget#segmentedControl",
            "QPushButton#segmentButton",
            "QPushButton#iconButton",
            "QFrame#sourceGroup",
            "QLabel#statusChip",
            "QGroupBox#cameraGroup",
        ):
            self.assertIn(selector, stylesheet)

    def test_palette_matches_mockup_tokens(self):
        self.assertEqual(ui_theme.BG.lower(), "#12151f")
        self.assertEqual(ui_theme.ACCENT.lower(), "#d93b86")
        self.assertEqual(ui_theme.BLUE.lower(), "#3b5b8c")

    def test_primary_radius_is_uniform(self):
        stylesheet = ui_theme.build_stylesheet()
        for needle in (
            "QFrame#videoStageFrame",
            "QFrame#telemetryDeck",
            "QFrame#cardFrame",
            "QFrame#edidCard",
            "QFrame#onboardingBanner",
        ):
            start = stylesheet.index(needle)
            block = stylesheet[start : stylesheet.index("}", start)]
            self.assertIn("border-radius: 12px", block, needle)

    def test_onboarding_selectors_and_primary_button(self):
        stylesheet = ui_theme.build_stylesheet()
        for selector in (
            "QFrame#onboardingBanner",
            "QFrame#onboardingStepCard",
            "QPushButton#btnPrimary",
            "QLabel#onboardingCommand",
            "QLabel#dialogTitle",
        ):
            self.assertIn(selector, stylesheet, selector)

        start = stylesheet.index("QFrame#sourceGroup")
        block = stylesheet[start : stylesheet.index("}", start)]
        self.assertIn("border-radius: 8px", block)

        start = stylesheet.index("\nQPushButton {")
        block = stylesheet[start : stylesheet.index("}", start)]
        self.assertIn("border-radius: 8px", block)

    def test_no_stray_pixel_radii(self):
        import re

        stylesheet = ui_theme.build_stylesheet()
        values = set(re.findall(r"border-radius:\s*([^;]+);", stylesheet))
        self.assertLessEqual(values, {"0px", "2px", "4px", "6px", "7px", "8px", "12px"}, values)

    def test_segment_inner_edges_stay_square(self):
        stylesheet = ui_theme.build_stylesheet()
        base = stylesheet.index("QPushButton#segmentButton {")
        block = stylesheet[base : stylesheet.index("}", base)]
        self.assertIn("border-radius: 0px", block)
        first = stylesheet.index('QPushButton#segmentButton[segmentPos="first"]')
        block = stylesheet[first : stylesheet.index("}", first)]
        self.assertIn("border-top-left-radius: 6px", block)
        self.assertIn("border-bottom-left-radius: 6px", block)
        self.assertIn("border-right: 1px solid", block)

    def test_scrollbar_handle_is_rounded(self):
        stylesheet = ui_theme.build_stylesheet()
        start = stylesheet.index("QScrollBar::handle:vertical {")
        block = stylesheet[start : stylesheet.index("}", start)]
        self.assertIn("border-radius: 4px", block)
        self.assertIn("min-height: 26px", block)

    def test_slider_handle_is_circular(self):
        stylesheet = ui_theme.build_stylesheet()
        start = stylesheet.index("QSlider::handle:horizontal {")
        block = stylesheet[start : stylesheet.index("}", start)]
        self.assertIn("width: 14px", block)
        self.assertIn("height: 14px", block)
        self.assertIn("border-radius: 7px", block)
        self.assertIn("background: #F8FAFC", block)

    def test_section_headers_and_combo_geometry(self):
        stylesheet = ui_theme.build_stylesheet()
        start = stylesheet.index("QLabel#sectionTitle")
        block = stylesheet[start : stylesheet.index("}", start)]
        self.assertIn("font-size: 12px", block)
        self.assertIn("#CBD5E1", block)
        self.assertIn("letter-spacing: 0.7px", block)

        start = stylesheet.index("\nQComboBox {")
        block = stylesheet[start : stylesheet.index("}", start)]
        self.assertIn("border-bottom: 1px solid #334155", block)
        self.assertIn("border-radius: 6px", block)

        start = stylesheet.index("QComboBox::drop-down")
        block = stylesheet[start : stylesheet.index("}", start)]
        self.assertIn("border-left: 1px solid #334155", block)
        self.assertIn("width: 28px", block)

    def test_action_group_and_connected_combo_styles(self):
        stylesheet = ui_theme.build_stylesheet()
        self.assertIn("QWidget#actionGroup", stylesheet)
        self.assertIn("QPushButton#actionStart", stylesheet)
        self.assertIn("QPushButton#actionRecord", stylesheet)
        self.assertIn("QPushButton#actionButton:checked", stylesheet)
        self.assertIn('QPushButton#actionRecord[recording="true"]', stylesheet)

        start = stylesheet.index("QComboBox:on")
        block = stylesheet[start : stylesheet.index("}", start)]
        self.assertIn("border-bottom-left-radius: 0px", block)
        self.assertIn("border-bottom-right-radius: 0px", block)

        start = stylesheet.index("QComboBox QAbstractItemView::item {")
        block = stylesheet[start : stylesheet.index("}", start)]
        self.assertIn("min-height: 32px", block)
        self.assertIn("border-radius: 0px", block)

        start = stylesheet.index("QComboBox:hover")
        block = stylesheet[start : stylesheet.index("}", start)]
        self.assertIn("#4A6FA5", block)

    def test_compact_source_breadcrumb_styles(self):
        stylesheet = ui_theme.build_stylesheet()
        self.assertNotIn("QComboBox#sourceInputCombo", stylesheet)

        start = stylesheet.index("QComboBox#sourceBreadcrumbCard {")
        block = stylesheet[start : stylesheet.index("}", start)]
        self.assertIn("background: transparent", block)
        self.assertIn("border: none", block)
        self.assertIn("border-radius: 4px", block)

        start = stylesheet.index("QPushButton#sourceBindBtn {")
        block = stylesheet[start : stylesheet.index("}", start)]
        self.assertIn("border-radius: 4px", block)
        self.assertIn("min-height: 24px", block)

        start = stylesheet.index("QLabel#sourceBusBadge {")
        block = stylesheet[start : stylesheet.index("}", start)]
        self.assertIn("border-radius: 4px", block)
        self.assertIn("font-size: 10.5px", block)

        self.assertIn("QLabel#sourceSlash {", stylesheet)

        start = stylesheet.index("QWidget#sourceBreadcrumbSegment {")
        block = stylesheet[start : stylesheet.index("}", start)]
        self.assertIn("border-radius: 6px", block)
        self.assertIn("padding: 2px", block)

        start = stylesheet.index(
            "QWidget#sourceBreadcrumbSegment QPushButton#segmentButton:checked {"
        )
        block = stylesheet[start : stylesheet.index("}", start)]
        self.assertIn("color: #FFFFFF", block)

    def test_removed_dead_selectors(self):
        stylesheet = ui_theme.build_stylesheet()
        for selector in (
            "QTabWidget#inspectorTabs",
            "QLabel#audioFormat",
            "QWidget#sourceSegments",
            "QFrame#telemetryCard",
            "QFrame#handshakeCard",
            "QPushButton#btnBar",
            "QPushButton#btnStepper",
            "QPushButton#btnMute",
            "QLabel#helperNote",
        ):
            self.assertNotIn(selector, stylesheet, selector)

        start = stylesheet.index("\nQPushButton {")
        block = stylesheet[start : stylesheet.index("}", start)]
        self.assertIn("min-height: 34px", block)

    def test_shared_font_stacks_prefer_bundled_noto(self):
        self.assertTrue(ui_theme.FONT_STACK.startswith('"Noto Sans"'))
        self.assertTrue(ui_theme.MONO_STACK.startswith('"Noto Sans Mono"'))
        self.assertEqual(ui_theme.FONT_FAMILY, "Noto Sans")
        self.assertEqual(ui_theme.MONO_FAMILY, "Noto Sans Mono")

    def test_missing_tokens_reports_typos(self):
        found = ui_theme.missing_tokens("color: @NOT_A_TOKEN@;")
        self.assertEqual(found, ["@NOT_A_TOKEN@"])

    def test_radius_token_is_a_css_length(self):
        self.assertTrue(ui_theme.RADIUS_CSS.endswith("px"))
        self.assertEqual(re.sub(r"\d", "", ui_theme.RADIUS_CSS), "px")


try:
    from PySide6.QtWidgets import QApplication

    HAS_QT = True
except ImportError:
    QApplication = None
    HAS_QT = False


@unittest.skipUnless(HAS_QT, "PySide6 is not installed")
class FontRegistrationTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.app = QApplication.instance() or QApplication([])

    def test_bundled_text_fonts_register(self):
        self.assertTrue(ui_theme.ensure_fonts())


if __name__ == "__main__":
    unittest.main()
