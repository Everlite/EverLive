#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-2.0-only
"""Tests for the reusable Console Hub widgets.

These skip cleanly when PySide6 is not installed (CI compiles the Python
modules without a Qt runtime).
"""

import os
import sys
import unittest

os.environ.setdefault("QT_QPA_PLATFORM", "offscreen")
sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))

import ui_theme  # noqa: E402
import ui_widgets  # noqa: E402


@unittest.skipUnless(ui_widgets.HAS_QT, "PySide6 is not installed")
class WidgetTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        from PySide6.QtWidgets import QApplication

        cls.app = QApplication.instance() or QApplication([])

    def test_toggle_switch_round_trip(self):
        switch = ui_widgets.ToggleSwitch()
        seen = []
        switch.toggled.connect(seen.append)

        self.assertFalse(switch.isChecked())
        switch.setChecked(True)
        self.assertTrue(switch.isChecked())
        switch.click()
        self.assertFalse(switch.isChecked())
        self.assertEqual(seen, [True, False])

    def test_toggle_switch_uses_slate_blue(self):
        switch = ui_widgets.ToggleSwitch()
        self.assertEqual(switch.TRACK_ON.name(), "#3b5b8c")
        self.assertEqual(switch.KNOB.name(), "#f8fafc")

    def test_toggle_switch_snaps_when_hidden(self):
        switch = ui_widgets.ToggleSwitch()
        switch.setChecked(True)
        self.assertAlmostEqual(switch.get_knob_position(), 1.0)
        switch.setChecked(False)
        self.assertAlmostEqual(switch.get_knob_position(), 0.0)

    def test_toggle_row_switch_is_first(self):
        from PySide6.QtWidgets import QCheckBox

        checkbox = QCheckBox("HDR")
        row = ui_widgets.ToggleRow("HDR", checkbox=checkbox)
        first = row.layout().itemAt(0).widget()
        self.assertIs(first, row.switch)
        self.assertIsNot(first, row.label)

    def test_toggle_row_mirrors_checkbox(self):
        from PySide6.QtWidgets import QCheckBox

        checkbox = QCheckBox("HDR")
        row = ui_widgets.ToggleRow("HDR", "Tonemap", checkbox=checkbox)

        self.assertFalse(row.isChecked())
        checkbox.setChecked(True)
        self.assertTrue(row.isChecked())

        row.setChecked(False)
        self.assertFalse(checkbox.isChecked())

        checkbox.setEnabled(False)
        self.assertFalse(row.isEnabled())
        checkbox.setEnabled(True)
        self.assertTrue(row.isEnabled())

    def test_toggle_row_hides_with_checkbox(self):
        from PySide6.QtWidgets import QCheckBox

        checkbox = QCheckBox("Legacy")
        row = ui_widgets.ToggleRow("Legacy", checkbox=checkbox)
        checkbox.show()
        row.show()
        checkbox.setVisible(False)
        self.assertTrue(row.isHidden())

    def test_segmented_control_data_round_trip(self):
        control = ui_widgets.SegmentedControl([("HDMI 1", 0), ("HDMI 2", 1)])
        seen = []
        control.currentDataChanged.connect(seen.append)

        self.assertEqual(control.currentIndex(), 0)
        self.assertEqual(control.currentData(), 0)
        self.assertEqual(control.itemData(0), 0)
        self.assertEqual(control.itemData(1), 1)
        self.assertIsNone(control.itemData(-1))
        self.assertIsNone(control.itemData(2))

        control.setCurrentData(1)
        self.assertEqual(control.currentIndex(), 1)
        self.assertEqual(control.currentData(), 1)
        self.assertEqual(seen, [1])

    def test_segmented_control_click_is_exclusive(self):
        control = ui_widgets.SegmentedControl([("Simple", "simple"), ("Advanced", "advanced")])
        control._buttons[1].click()
        self.assertEqual(control.currentData(), "advanced")
        self.assertTrue(control._buttons[1].isChecked())
        self.assertFalse(control._buttons[0].isChecked())

        control._buttons[0].click()
        self.assertEqual(control.currentData(), "simple")
        self.assertFalse(control._buttons[1].isChecked())

    def test_segmented_control_set_same_index_does_not_reemit(self):
        control = ui_widgets.SegmentedControl([("A", 1), ("B", 2)])
        seen = []
        control.currentIndexChanged.connect(seen.append)
        control.setCurrentIndex(0)
        self.assertEqual(seen, [])
        control.setCurrentIndex(1)
        control.setCurrentIndex(1)
        self.assertEqual(seen, [1])

    def test_segmented_control_click_emits(self):
        # Regression: QButtonGroup checks the clicked button before the
        # clicked signal reaches us, so the change must be tracked.
        control = ui_widgets.SegmentedControl([("Simple", "simple"), ("Advanced", "advanced")])
        seen = []
        control.currentDataChanged.connect(seen.append)

        control._buttons[1].click()
        self.assertEqual(seen, ["advanced"])
        control._buttons[1].click()
        self.assertEqual(seen, ["advanced"])
        control._buttons[0].click()
        self.assertEqual(seen, ["advanced", "simple"])

    def test_set_enabled_propagates_to_segments(self):
        control = ui_widgets.SegmentedControl([("A", 1), ("B", 2)])
        control.setEnabled(False)
        self.assertFalse(control._buttons[0].isEnabled())
        self.assertFalse(control._buttons[1].isEnabled())

    def test_segment_corner_positions(self):
        control = ui_widgets.SegmentedControl([("A", 1), ("B", 2), ("C", 3)])
        self.assertEqual(control._buttons[0].property("segmentPos"), "first")
        self.assertEqual(control._buttons[1].property("segmentPos"), "middle")
        self.assertEqual(control._buttons[2].property("segmentPos"), "last")

    def test_segmented_control_paints_group_background(self):
        from PySide6.QtCore import Qt

        control = ui_widgets.SegmentedControl([("A", 1), ("B", 2)])
        self.assertTrue(control.testAttribute(Qt.WA_StyledBackground))

    def test_segmented_control_default_height(self):
        control = ui_widgets.SegmentedControl([("A", 1), ("B", 2)])
        self.assertEqual(control.height(), 32)
        self.assertEqual(control._buttons[0].height(), 32)
        self.assertEqual(control._buttons[1].height(), 32)

    def test_segment_button_height(self):
        control = ui_widgets.SegmentedControl([("A", 1), ("B", 2)], button_height=32)
        self.assertEqual(control._buttons[0].height(), 32)
        self.assertEqual(control._buttons[1].height(), 32)

    def test_status_chip_tones(self):
        chip = ui_widgets.StatusChip("Standby", "idle")
        self.assertEqual(chip.state_text(), "Standby")
        self.assertEqual(chip.tone(), "idle")
        chip.set_state("Local Capture Active", "active")
        self.assertEqual(chip.tone(), "active")
        self.assertEqual(chip.text(), "Local Capture Active")
        self.assertIn("#23423B", chip.styleSheet())

    def test_status_chip_optional_dot(self):
        chip = ui_widgets.StatusChip("Live", "live", dot=True)
        self.assertTrue(chip.text().startswith("●"))

    def test_status_chip_matches_audio_pill(self):
        chip = ui_widgets.StatusChip("Standby • No Signal", "idle")
        self.assertEqual(chip.height(), ui_theme.BUTTON_H)
        style = chip.styleSheet()
        self.assertIn("border-radius: 8px", style)
        self.assertIn("font-size: 12.5px", style)
        self.assertIn("font-weight: 600", style)
        self.assertIn("padding: 0px 12px", style)

    def test_icon_button_geometry(self):
        button = ui_widgets.IconButton("help", "Help", size=30)
        self.assertEqual(button.width(), 30)
        self.assertEqual(button.height(), 30)
        self.assertEqual(button.toolTip(), "Help")
        self.assertEqual(button.objectName(), "iconButton")

    def test_icon_button_renders_font_awesome(self):
        button = ui_widgets.IconButton("github", "GitHub")
        self.assertFalse(button.icon().isNull())
        self.assertEqual(button.icon_name(), "github")
        self.assertEqual(button.text(), "")

    def test_icon_button_can_swap_icon(self):
        button = ui_widgets.IconButton("volume", "Mute")
        button.set_icon("mute")
        self.assertEqual(button.icon_name(), "mute")
        button.set_icon_name("volume")
        self.assertEqual(button.icon_name(), "volume")

    def test_icon_button_ignores_visible_text(self):
        button = ui_widgets.IconButton("play", "Start Gaming")
        button.setText("Close Preview")
        self.assertEqual(button.text(), "")

    def test_icon_button_checkable(self):
        button = ui_widgets.IconButton("⧉", "Pop-out", checkable=True)
        self.assertTrue(button.isCheckable())
        button.setChecked(True)
        self.assertTrue(button.isChecked())

    def test_icon_button_can_recolour_glyph(self):
        from PySide6.QtGui import QIcon

        button = ui_widgets.IconButton("mute", "Mute")
        before = button.icon().pixmap(16, 16, QIcon.Normal, QIcon.Off).toImage()
        button.set_icon("mute", color=ui_theme.ON_ACCENT)
        after = button.icon().pixmap(16, 16, QIcon.Normal, QIcon.Off).toImage()
        self.assertNotEqual(before, after)

    def test_eliding_label_shortens_painting_but_keeps_text(self):
        text = "3840 × 2160 @ 59.94 FPS"
        label = ui_widgets.ElidingLabel(text)
        label.resize(400, 24)
        self.assertEqual(label.displayed_text(), text)
        label.resize(60, 24)
        self.assertTrue(label.displayed_text().endswith("…"))
        self.assertEqual(label.text(), text)
        self.assertFalse(label.grab().isNull())  # paints the shortened text

    def test_toggle_row_propagates_tooltip_changes(self):
        from PySide6.QtWidgets import QCheckBox

        checkbox = QCheckBox("Loopback")
        checkbox.setToolTip("Initial tip")
        row = ui_widgets.ToggleRow("Loopback", checkbox=checkbox)
        self.assertEqual(row.toolTip(), "Initial tip")
        checkbox.setToolTip("Updated manifest tip")
        self.assertEqual(row.toolTip(), "Updated manifest tip")

    def test_compact_status_chip_height(self):
        chip = ui_widgets.StatusChip("Ready", "active", height=24)
        self.assertEqual(chip.height(), 24)
        self.assertIn("font-size: 11px", chip.styleSheet())

    def test_inspector_four_tabs_fit_inspector_width(self):
        control = ui_widgets.SegmentedControl(
            [("Video", 0), ("Capture", 1), ("Integrations", 2), ("System", 3)],
            button_height=36,
            object_name="inspectorTabbar",
            equal_widths=False,
        )
        control.resize(ui_theme.INSPECTOR_WIDTH, 36)
        control.show()
        self.app.processEvents()
        for btn in control._buttons:
            text_w = btn.fontMetrics().horizontalAdvance(btn.text())
            self.assertGreaterEqual(btn.width() - text_w, 20, btn.text())


if __name__ == "__main__":
    unittest.main()
