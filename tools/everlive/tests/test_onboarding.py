#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-2.0-only
"""Tests for first-run onboarding state evaluation and Hub wizard (#123)."""

from __future__ import annotations

import json
import os
import sys
import unittest
from pathlib import Path
from types import SimpleNamespace
from unittest import mock

os.environ.setdefault("QT_QPA_PLATFORM", "offscreen")

REPO_ROOT = Path(__file__).resolve().parents[3]
sys.path.insert(0, str(REPO_ROOT / "tools" / "everlive"))

import everlive_onboarding as ob  # noqa: E402
import everlive_viewer as ev  # noqa: E402


class OnboardingLogicTests(unittest.TestCase):
    def test_single_unbound_card_shows_bind_banner_even_if_dismissed(self) -> None:
        state = ob.evaluate_onboarding_state(
            [
                {
                    "model": "gc573",
                    "name": "AVerMedia Live Gamer 4K (GC573)",
                    "bus": "pci",
                    "pci": "0000:0a:00.0",
                    "driver": "none",
                }
            ],
            dismissed=True,
        )
        self.assertTrue(state.needs_banner)
        self.assertEqual(state.headline, "Card detected, not bound → Bind")
        self.assertEqual(state.primary_step, "bind")
        self.assertEqual(len(state.steps), 6)
        self.assertEqual(
            [st.key for st in state.steps],
            ["detect", "bind", "engine", "capture_node", "audio", "record_test"],
        )
        self.assertEqual(state.steps[0].status, "done")
        self.assertEqual(state.steps[1].status, "action")
        self.assertIn("--card gc573 --bdf 0000:0a:00.0 --bind", state.steps[1].command)

    def test_no_cards_requests_detect(self) -> None:
        state = ob.evaluate_onboarding_state([])
        self.assertTrue(state.needs_banner)
        self.assertEqual(state.primary_step, "detect")
        self.assertEqual(state.steps[0].status, "action")

    def test_usb_card_skips_vfio_bind_and_checks_engine_next(self) -> None:
        state = ob.evaluate_onboarding_state(
            [{"model": "gc553g2", "name": "GC553G2", "bus": "usb", "pci": None}]
        )
        self.assertEqual(state.steps[1].status, "done")
        self.assertEqual(state.primary_step, "engine")

    def test_permission_failure_surfaces_fix_and_hides_after_all_green(self) -> None:
        card = {
            "model": "gc573",
            "name": "GC573",
            "bus": "pci",
            "pci": "0000:0a:00.0",
            "driver": "vfio-pci",
        }
        fail_state = ob.evaluate_onboarding_state(
            [card],
            doctor_checks=[
                {
                    "id": "user.memlock",
                    "status": "fail",
                    "detail": "RLIMIT_MEMLOCK is 8 MB",
                    "fix": (
                        "sudo /usr/local/libexec/everlive-setcap "
                        "/usr/local/bin/gc573_user_streamer"
                    ),
                }
            ],
            completed=True,
        )
        self.assertTrue(fail_state.needs_banner)
        self.assertEqual(fail_state.primary_step, "bind")
        self.assertIn("everlive-setcap", fail_state.steps[1].command)

        ok_state = ob.evaluate_onboarding_state(
            [card],
            doctor_checks=[{"id": "user.memlock", "status": "pass", "detail": "ok", "fix": ""}],
            engine_binary_found=True,
            engine_running=True,
            capture_node_ready=True,
            audio_present=True,
            record_test_ok=True,
            completed=True,
        )
        self.assertFalse(ok_state.needs_banner)
        self.assertEqual(ok_state.primary_step, "done")

    def test_bind_command_rejects_invalid_bdf(self) -> None:
        self.assertEqual(ob.bind_command_for_card({"model": "gc573", "pci": "bad;rm -rf"}), [])
        cmd = ob.bind_command_for_card({"model": "gc573", "pci": "0000:0a:00.0"})
        self.assertEqual(cmd[-3:], ["--bdf", "0000:0a:00.0", "--bind"])
        self.assertIn("--card", cmd)

    def test_run_doctor_json_and_audio_test(self) -> None:
        payload = json.dumps(
            {
                "checks": [
                    {"id": "kernel.iommu", "status": "pass", "summary": "ok", "fix": ""},
                    {"id": "user.memlock", "status": "fail", "summary": "low", "fix": "setcap"},
                ]
            }
        )
        with mock.patch.object(
            ob.subprocess,
            "run",
            return_value=SimpleNamespace(returncode=1, stdout=payload, stderr=""),
        ):
            ok, checks, err = ob.run_doctor_json(ctl_bin="/usr/local/bin/everlive-ctl")
        self.assertFalse(ok)
        self.assertEqual(err, "")
        self.assertEqual(len(checks), 2)

        with mock.patch.object(ob.app_integrations, "probe_audio_tap_sink", return_value=True):
            a_ok, msg = ob.run_audio_test()
        self.assertTrue(a_ok)
        self.assertIn("everlive-capture-audio", msg)


@unittest.skipUnless(ev.HAS_QT, "PySide6 is not installed")
class OnboardingUiTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls) -> None:
        from PySide6.QtWidgets import QApplication

        cls.app = QApplication.instance() or QApplication([])

    def test_onboarding_banner_and_wizard_open(self) -> None:
        from PySide6.QtWidgets import QFrame, QLabel, QPushButton, QWidget

        class _Host(QWidget):
            _capture_cards = [
                {
                    "model": "gc573",
                    "name": "GC573",
                    "bus": "pci",
                    "pci": "0000:0a:00.0",
                    "driver": "none",
                }
            ]
            _onboarding_doctor_checks = None
            _onboarding_audio_ok = True
            _onboarding_obs_detected = False
            _onboarding_dlg = None
            saved_cfg = {}
            _task_runner = None
            onboarding_banner = QFrame()
            lbl_onboarding_title = QLabel()
            lbl_onboarding_summary = QLabel()
            lbl_onboarding_steps = QLabel()
            btn_onboarding_action = QPushButton()

            _current_onboarding_state = ev.MainWindow._current_onboarding_state
            _refresh_onboarding_banner = ev.MainWindow._refresh_onboarding_banner
            _jump_to_obs_setup = mock.Mock()
            _set_vfio_notice = mock.Mock()

        host = _Host()
        host._refresh_onboarding_banner()
        self.assertFalse(host.onboarding_banner.isHidden())
        self.assertIn("Card detected, not bound → Bind", host.lbl_onboarding_title.text())
        self.assertIn("1. Card Detected ✓", host.lbl_onboarding_steps.text())

        ev.MainWindow._open_onboarding_dialog(host)
        self.assertIsNotNone(host._onboarding_dlg)
        self.assertIn("Setup Wizard", host._onboarding_dlg.windowTitle())
        host._onboarding_dlg.close()
        host.deleteLater()
        self.app.processEvents()

    def test_onboarding_banner_buttons_and_wizard_cohesion(self) -> None:
        from PySide6.QtWidgets import QFrame, QHBoxLayout, QLabel, QPushButton, QWidget
        import ui_theme
        import ui_widgets

        class _Host(QWidget):
            _capture_cards = [
                {
                    "model": "gc573",
                    "name": "GC573",
                    "bus": "pci",
                    "pci": "0000:0a:00.0",
                    "driver": "none",
                }
            ]
            _onboarding_doctor_checks = None
            _onboarding_audio_ok = None
            _onboarding_obs_detected = False
            _onboarding_dlg = None
            saved_cfg = {}
            _task_runner = None

            _current_onboarding_state = ev.MainWindow._current_onboarding_state
            _refresh_onboarding_banner = ev.MainWindow._refresh_onboarding_banner
            _sync_onboarding_banner_buttons = ev.MainWindow._sync_onboarding_banner_buttons
            _jump_to_obs_setup = mock.Mock()
            _set_vfio_notice = mock.Mock()

        host = _Host()
        host.setStyleSheet(ui_theme.build_stylesheet())
        host.onboarding_banner = QFrame(host)
        host.onboarding_banner.setObjectName("onboardingBanner")
        lay = QHBoxLayout(host.onboarding_banner)
        host.lbl_onboarding_badge = ui_widgets.StatusChip("First-Run", "accent", height=22)
        host.lbl_onboarding_title = QLabel()
        host.lbl_onboarding_summary = QLabel()
        host.lbl_onboarding_steps = QLabel()
        host.lbl_onboarding_steps.setWordWrap(True)
        host.btn_onboarding_action = QPushButton("Setup Wizard")
        host.btn_onboarding_action.setObjectName("btnPrimary")
        host.btn_onboarding_dismiss = QPushButton("Dismiss")
        host.btn_onboarding_dismiss.setObjectName("btnGhost")
        lay.addWidget(host.lbl_onboarding_badge)
        lay.addWidget(host.lbl_onboarding_title)
        lay.addWidget(host.lbl_onboarding_summary)
        lay.addWidget(host.lbl_onboarding_steps)
        lay.addWidget(host.btn_onboarding_action)
        lay.addWidget(host.btn_onboarding_dismiss)

        host._refresh_onboarding_banner()
        self.assertEqual(host.btn_onboarding_action.text(), "Bind")
        self.assertEqual(host.btn_onboarding_action.width(), host.btn_onboarding_dismiss.width())
        self.assertEqual(host.btn_onboarding_action.height(), ui_theme.BUTTON_H)
        self.assertEqual(host.btn_onboarding_dismiss.height(), ui_theme.BUTTON_H)
        self.assertTrue(host.lbl_onboarding_steps.wordWrap())
        self.assertNotIn("·  ·", host.lbl_onboarding_steps.text())

        host._capture_cards = [
            {
                "model": "gc573",
                "name": "GC573",
                "bus": "pci",
                "pci": "0000:0a:00.0",
                "driver": "vfio-pci",
            }
        ]
        host._refresh_onboarding_banner()
        self.assertEqual(host.btn_onboarding_action.text(), "Setup Wizard")
        self.assertEqual(host.btn_onboarding_action.width(), host.btn_onboarding_dismiss.width())
        self.assertEqual(host.btn_onboarding_action.height(), ui_theme.BUTTON_H)
        self.assertEqual(host.btn_onboarding_dismiss.height(), ui_theme.BUTTON_H)

        host._capture_cards = [
            {
                "model": "gc573",
                "name": "GC573",
                "bus": "pci",
                "pci": "0000:0a:00.0",
                "driver": "none",
            }
        ]
        ev.MainWindow._open_onboarding_dialog(host)
        dlg = host._onboarding_dlg
        self.assertIsNotNone(dlg)
        step_cards = dlg.findChildren(QFrame, "onboardingStepCard")
        self.assertEqual(len(step_cards), 6)
        step_badges = [c.findChild(ui_widgets.StatusChip) for c in step_cards]
        self.assertTrue(all(b is not None for b in step_badges))
        self.assertEqual(len({b.width() for b in step_badges}), 1)
        step_btns = [c.findChild(QPushButton) for c in step_cards]
        self.assertTrue(all(b is not None for b in step_btns))
        self.assertEqual(len({b.width() for b in step_btns}), 1)
        self.assertTrue(all(b.height() == ui_theme.BUTTON_H for b in step_btns))

        cmd_labels = [
            lbl for lbl in dlg.findChildren(QLabel, "onboardingCommand") if not lbl.isHidden()
        ]
        self.assertEqual(len(cmd_labels), 1)
        self.assertIn("--bind", cmd_labels[0].text())

        all_btns = dlg.findChildren(QPushButton)
        footer_btns = [b for b in all_btns if b.text() in ("Mark Setup Complete", "Close")]
        self.assertEqual(len(footer_btns), 2)
        self.assertTrue(all(b.height() == ui_theme.BUTTON_H for b in footer_btns))

        dlg.close()
        host.deleteLater()
        self.app.processEvents()


if __name__ == "__main__":
    unittest.main()
