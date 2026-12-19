#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-2.0-only
"""Tests for Hub shortcuts context, text-input guard, and Tab focus traversal (#130)."""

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


@unittest.skipUnless(ev.HAS_QT, "PySide6 is not installed")
class ShortcutsAndFocusTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls) -> None:
        from PySide6.QtWidgets import QApplication

        cls.app = QApplication.instance() or QApplication([])

    def _make_shortcut_host(self):
        from PySide6.QtWidgets import QCheckBox, QMainWindow

        class _Host(QMainWindow):
            toggle_cinema_fullscreen = mock.Mock()
            _exit_cinema_fullscreen = mock.Mock()
            toggle_mute = mock.Mock()
            _cycle_framegen = mock.Mock()
            _toggle_ui_mode = mock.Mock()
            _remote_dock = mock.Mock()
            toggle_recording = mock.Mock()
            _cycle_osd_position = mock.Mock()
            _toggle_quicknav = mock.Mock()
            _cycle_aspect = mock.Mock()
            _cycle_scale = mock.Mock()
            _step_volume = mock.Mock()
            on_help_clicked = mock.Mock()
            _shortcut_text_input_focused = ev.MainWindow._shortcut_text_input_focused
            _connect_window_shortcut = ev.MainWindow._connect_window_shortcut
            _connect_app_shortcut = ev.MainWindow._connect_app_shortcut
            _init_shortcuts = ev.MainWindow._init_shortcuts

        host = _Host()
        host.chk_hdr = QCheckBox(host)
        host.chk_osd = QCheckBox(host)
        host._init_shortcuts()
        return host

    def test_tab_not_bound_and_contexts_split_correctly(self) -> None:
        from PySide6.QtCore import Qt

        host = self._make_shortcut_host()
        try:
            all_seqs = {sc.key().toString() for sc in host._window_shortcuts + host._app_shortcuts}
            self.assertNotIn("Tab", all_seqs)
            self.assertIn("?", all_seqs)
            self.assertIn("F1", all_seqs)

            app_seqs = {sc.key().toString() for sc in host._app_shortcuts}
            self.assertEqual(app_seqs, {"F11", "Ctrl+Shift+A", "Ctrl+R", "Alt+Z"})
            for sc in host._app_shortcuts:
                self.assertEqual(sc.context(), Qt.ShortcutContext.ApplicationShortcut)

            win_seqs = {sc.key().toString() for sc in host._window_shortcuts}
            for expected in ("F", "H", "G", "A", "M", "T", "P", "I", "L", "1", "+", "-", "?"):
                self.assertIn(expected, win_seqs)
            for sc in host._window_shortcuts:
                self.assertEqual(sc.context(), Qt.ShortcutContext.WindowShortcut)
        finally:
            host.close()
            host.deleteLater()
            self.app.processEvents()

    def test_single_letter_shortcuts_ignore_text_input_and_modal_focus(self) -> None:
        from PySide6.QtWidgets import QDialog, QDoubleSpinBox, QLineEdit, QVBoxLayout

        host = self._make_shortcut_host()
        try:
            edit = QLineEdit(host)
            spin = QDoubleSpinBox(host)
            host.show()
            edit.setFocus()
            self.app.processEvents()
            self.assertTrue(host._shortcut_text_input_focused())

            # Simulate activating the H shortcut while QLineEdit has focus
            h_sc = [sc for sc in host._window_shortcuts if sc.key().toString() == "H"][0]
            h_sc.activated.emit()
            self.assertFalse(host.chk_hdr.isChecked())

            spin.setFocus()
            self.app.processEvents()
            self.assertTrue(host._shortcut_text_input_focused())
            m_sc = [sc for sc in host._window_shortcuts if sc.key().toString() == "M"][0]
            m_sc.activated.emit()
            host.toggle_mute.assert_not_called()

            # Modal dialog open also blocks WindowShortcut handlers
            dlg = QDialog(host)
            dlg.setModal(True)
            QVBoxLayout(dlg).addWidget(QLineEdit(dlg))
            dlg.show()
            self.app.processEvents()
            self.assertTrue(host._shortcut_text_input_focused())
            dlg.close()
            self.app.processEvents()

            # Unfocused text input allows single-letter & ? / F1 shortcuts
            host.setFocus()
            self.app.processEvents()
            self.assertFalse(host._shortcut_text_input_focused())
            h_sc.activated.emit()
            self.assertTrue(host.chk_hdr.isChecked())
            q_sc = [sc for sc in host._window_shortcuts if sc.key().toString() == "?"][0]
            q_sc.activated.emit()
            host.on_help_clicked.assert_called_once()
        finally:
            host.close()
            host.deleteLater()
            self.app.processEvents()

    def test_tab_focus_traversal_in_dialog(self) -> None:
        from PySide6.QtWidgets import QDialog, QLineEdit, QPushButton, QVBoxLayout

        dlg = QDialog()
        lay = QVBoxLayout(dlg)
        edit = QLineEdit(dlg)
        btn = QPushButton("OK", dlg)
        lay.addWidget(edit)
        lay.addWidget(btn)
        dlg.show()
        edit.setFocus()
        self.app.processEvents()
        self.assertIs(self.app.focusWidget(), edit)

        self.assertTrue(dlg.focusNextChild())
        self.app.processEvents()
        self.assertIs(self.app.focusWidget(), btn)
        dlg.close()
        dlg.deleteLater()
        self.app.processEvents()


if __name__ == "__main__":
    unittest.main()
