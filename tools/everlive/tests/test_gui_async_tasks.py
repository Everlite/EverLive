#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-2.0-only
"""Regression tests for off-thread GUI tasks (#132)."""

from __future__ import annotations

import os
import sys
import threading
import time
import unittest
from pathlib import Path
from types import SimpleNamespace
from unittest import mock

os.environ.setdefault("QT_QPA_PLATFORM", "offscreen")

REPO_ROOT = Path(__file__).resolve().parents[3]
sys.path.insert(0, str(REPO_ROOT / "tools" / "everlive"))

import everlive_recorder  # noqa: E402
import everlive_viewer as ev  # noqa: E402


def _pump_until(app, predicate, timeout_s: float = 2.0) -> bool:
    deadline = time.monotonic() + timeout_s
    while time.monotonic() < deadline:
        app.processEvents()
        if predicate():
            return True
        time.sleep(0.01)
    app.processEvents()
    return predicate()


@unittest.skipUnless(ev.HAS_QT, "PySide6 is not installed")
class GuiAsyncTasksTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls) -> None:
        from PySide6.QtWidgets import QApplication

        cls.app = QApplication.instance() or QApplication([])

    def test_task_runner_off_thread_single_flight_and_cancel(self) -> None:
        runner = ev.TaskRunner()
        try:
            seen_threads = []
            results = []
            gate = threading.Event()

            def _work():
                seen_threads.append(threading.current_thread())
                gate.wait(1.0)
                return "ok"

            t1 = runner.submit("probe", _work, on_success=results.append)
            t2 = runner.submit("probe", _work, on_success=results.append)
            self.assertIsNotNone(t1)
            self.assertIsNone(t2)  # single-flight rejects duplicate key
            self.assertTrue(runner.is_running("probe"))

            gate.set()
            self.assertTrue(_pump_until(self.app, lambda: results == ["ok"]))
            self.assertEqual(len(seen_threads), 1)
            self.assertIsNot(seen_threads[0], threading.main_thread())
            self.assertFalse(runner.is_running("probe"))

            cancelled = []
            late_ok = []
            gate2 = threading.Event()
            runner.submit(
                "slow",
                lambda: (gate2.wait(1.0), "late")[1],
                on_success=late_ok.append,
                on_cancel=lambda: cancelled.append(True),
            )
            self.assertTrue(runner.cancel("slow"))
            self.assertEqual(cancelled, [True])
            gate2.set()
            runner.wait_for_done(1000)
            self.app.processEvents()
            self.assertEqual(late_ok, [])
        finally:
            runner.wait_for_done(1000)

    def test_task_runner_error_callback(self) -> None:
        runner = ev.TaskRunner()
        try:
            errors = []
            runner.submit(
                "err",
                lambda: (_ for _ in ()).throw(RuntimeError("boom")),
                on_error=errors.append,
            )
            self.assertTrue(_pump_until(self.app, lambda: len(errors) == 1))
            self.assertIsInstance(errors[0], RuntimeError)
            self.assertIn("boom", str(errors[0]))
        finally:
            runner.wait_for_done(1000)

    def test_doctor_diagnostics_runs_off_thread(self) -> None:
        from PySide6.QtWidgets import QPushButton, QTextEdit, QWidget

        runner = ev.TaskRunner()

        class _Host(QWidget):
            _task_runner = runner
            _set_vfio_notice = mock.Mock()
            _doctor_dlg = None

        host = _Host()
        gate = threading.Event()
        worker_threads = []

        def _fake_run(*_a, **_kw):
            worker_threads.append(threading.current_thread())
            gate.wait(1.0)
            return SimpleNamespace(returncode=0, stdout="[PASS] doctor ok", stderr="")

        try:
            with mock.patch.object(ev.subprocess, "run", side_effect=_fake_run):
                t0 = time.monotonic()
                ev.MainWindow._run_doctor_diagnostics(host)
                elapsed = time.monotonic() - t0
                self.assertLess(elapsed, 0.2)
                dlg = host._doctor_dlg
                self.assertIsNotNone(dlg)
                view = dlg.findChild(QTextEdit)
                buttons = dlg.findChildren(QPushButton)
                copy_btn = [b for b in buttons if b.text() == "Copy Report"][0]
                self.assertIn("Running", view.toPlainText())
                self.assertFalse(copy_btn.isEnabled())

                gate.set()
                self.assertTrue(
                    _pump_until(self.app, lambda: "[PASS] doctor ok" in view.toPlainText())
                )
                self.assertTrue(copy_btn.isEnabled())
                self.assertIsNot(worker_threads[0], threading.main_thread())
                dlg.close()
        finally:
            gate.set()
            runner.wait_for_done(1000)
            host.deleteLater()
            self.app.processEvents()

    def test_gc553_refresh_and_op_off_thread_and_streaming_guard(self) -> None:
        from PySide6.QtWidgets import QLabel, QPushButton

        runner = ev.TaskRunner()
        lbl = QLabel("idle")
        btn_refresh = QPushButton("Refresh")
        btn_144 = QPushButton("144")
        btn_60 = QPushButton("60")
        btn_cancel = QPushButton("Cancel")
        btn_cancel.setVisible(False)

        class _Host:
            uvc_mode = True
            _task_runner = runner
            _gc553_settings = {}
            saved_cfg = {}
            streamer = SimpleNamespace(is_running=False, uvc_presets=[], vdev="/dev/video0")
            combo_presets = mock.Mock()
            lbl_gc553_status = lbl
            btn_gc553_refresh = btn_refresh
            btn_gc553_144 = btn_144
            btn_gc553_60 = btn_60
            btn_gc553_cancel = btn_cancel

            def _gc553_usb_port(self):
                return "1-2"

            _set_uvc_presets = mock.Mock()
            _show_gc553_hdmi_status = mock.Mock()
            _apply_gc553_settings = mock.Mock()
            _set_gc553_busy = ev.MainWindow._set_gc553_busy
            _apply_gc553_status_result = ev.MainWindow._apply_gc553_status_result
            _format_gc553_op_error = ev.MainWindow._format_gc553_op_error
            _refresh_gc553_status = ev.MainWindow._refresh_gc553_status
            _apply_gc553_descriptor_result = ev.MainWindow._apply_gc553_descriptor_result

        host = _Host()
        host.combo_presets.currentText.return_value = ""

        try:
            # Streaming uvcvideo detach guard
            host.streamer.is_running = True
            ev.MainWindow._run_gc553_op(host, ev._gc553g2_control.set_descriptor_index, 1)
            self.assertIn("uvcvideo", lbl.text())
            self.assertFalse(runner.is_running("gc553"))

            # Off-thread refresh
            host.streamer.is_running = False
            gate = threading.Event()
            seen_threads = []

            def _fake_query(**_kw):
                seen_threads.append(threading.current_thread())
                gate.wait(1.0)
                return {
                    "video_node": "/dev/video0",
                    "speed_mbps": 10000,
                    "superspeed_10g": True,
                    "mjpeg_4k_rates": [120],
                    "modes": [],
                }

            with mock.patch.object(
                ev._gc553g2_control, "query_device_status", side_effect=_fake_query
            ):
                host._refresh_gc553_status(include_at=True)
                self.assertIn("Refreshing", lbl.text())
                self.assertFalse(btn_refresh.isEnabled())
                self.assertTrue(btn_cancel.isEnabled())
                gate.set()
                self.assertTrue(_pump_until(self.app, lambda: "10000 Mbps" in lbl.text()))
                self.assertTrue(btn_refresh.isEnabled())
                self.assertFalse(btn_cancel.isEnabled())
                self.assertIsNot(seen_threads[0], threading.main_thread())
        finally:
            runner.wait_for_done(1000)

    def test_cold_record_clicks_run_probe_off_thread(self) -> None:
        from PySide6.QtWidgets import QPushButton

        runner = ev.TaskRunner()
        btn_rec = QPushButton("Rec")
        notices = []
        started_plans = []

        class _Host:
            _task_runner = runner
            vfio_mode = False
            duo_mode = False
            model = "gc573"
            saved_cfg = {"rec_dir": "/tmp"}
            streamer = SimpleNamespace(
                is_running=True, hw_info={"pci": "0000:0a:00.0"}, vdev="/dev/video0"
            )
            card_profile = None
            _remote = False
            _background_service_active = False
            _mv_runner = None
            _mv_seen_rec_errors = {}
            _card_errors = {}
            _rec_was_active = False
            btn_record = btn_rec

            def _is_any_recording(self):
                return False

            def _recording_geometry_and_fps(self):
                return (1920, 1080, 60.0)

            def _framegen_config(self):
                return {"framegen_mode": "off", "fg_multiplier": 2}

            def _is_embedded_gaming_active(self):
                return False

            def _webcam_recording_overlay(self, _plan):
                return None

            _sync_recording_ui = mock.Mock()
            _refresh_primary_tile_bar = mock.Mock()
            _sync_mv_tiles_recording = mock.Mock()
            _refresh_card_switcher = mock.Mock()
            _poll_recording_state = mock.Mock()

            def _set_vfio_notice(self, title, msg, seconds=4.0):
                notices.append((title, msg))

            _set_record_checking_ui = ev.MainWindow._set_record_checking_ui
            start_recording = ev.MainWindow.start_recording

        host = _Host()
        host.recorder = SimpleNamespace(
            start=lambda plan, startup_check_s=0.02: (started_plans.append(plan), (True, "ok"))[1]
        )

        gate = threading.Event()
        probe_threads = []

        def _fake_warm(enc):
            probe_threads.append(threading.current_thread())
            gate.wait(1.0)
            return {"encoder": "libx264", "vaapi_device": None, "input_thread_queue": True}

        try:
            with (
                mock.patch.object(everlive_recorder, "is_encoder_probe_cached", return_value=False),
                mock.patch.object(everlive_recorder, "warm_probe_cache", side_effect=_fake_warm),
                mock.patch.object(
                    everlive_recorder,
                    "build_recording_plan",
                    return_value=SimpleNamespace(
                        stop_signal=None,
                        pip=None,
                        fps=60,
                        width=1920,
                        height=1080,
                        encoder="libx264",
                        output_path="/tmp/test.mkv",
                    ),
                ),
            ):
                ret = host.start_recording()
                self.assertFalse(ret)
                self.assertFalse(btn_rec.isEnabled())
                self.assertIn("Checking", btn_rec.toolTip())
                self.assertTrue(any(t == "Checking Encoder" for t, _ in notices))

                gate.set()
                self.assertTrue(_pump_until(self.app, lambda: len(started_plans) == 1))
                self.assertTrue(btn_rec.isEnabled())
                self.assertIsNot(probe_threads[0], threading.main_thread())
        finally:
            gate.set()
            runner.wait_for_done(1000)


if __name__ == "__main__":
    unittest.main()
