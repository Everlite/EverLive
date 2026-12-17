#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-2.0-only
"""Regression tests for P6-7 performance budgets and P2-7 watchdog integration."""

from __future__ import annotations

import os
import sys
import tempfile
import time
import unittest
from pathlib import Path
from types import SimpleNamespace
from unittest import mock

os.environ.setdefault("QT_QPA_PLATFORM", "offscreen")

REPO_ROOT = Path(__file__).resolve().parents[3]
sys.path.insert(0, str(REPO_ROOT / "tools" / "everlive"))
sys.path.insert(0, str(REPO_ROOT / "tools" / "qa"))

import everlive_recorder as rec  # noqa: E402
import everlive_viewer as ev  # noqa: E402
import perf_bench  # noqa: E402
import service_manager as sm  # noqa: E402


class WatchdogAndBudgetTests(unittest.TestCase):
    def test_watchdog_tracks_stats_and_env_threshold(self) -> None:
        wd = ev.MainThreadWatchdog(
            threshold_ms=25.0,
            poll_interval_s=0.005,
            on_stall=lambda _ms, _site: None,
        )
        t0 = wd._last_beat
        self.assertTrue(wd.check_once(now=t0 + 0.045))
        self.assertEqual(wd.stall_count, 1)
        self.assertGreaterEqual(wd.max_stall_ms, 40.0)
        summary = wd.summary()
        self.assertEqual(summary["stall_count"], 1)
        self.assertEqual(summary["threshold_ms"], 25.0)
        self.assertEqual(len(summary["stalls"]), 1)

        wd.reset_stats()
        self.assertEqual(wd.stall_count, 0)
        self.assertEqual(wd.max_stall_ms, 0.0)
        self.assertEqual(wd.stalls, [])

        with mock.patch.dict(os.environ, {"EVERLIVE_WATCHDOG_MS": "18"}):
            self.assertEqual(ev._watchdog_threshold_ms(), 18.0)
        with mock.patch.dict(os.environ, {"EVERLIVE_WATCHDOG_MS": "not-a-number"}):
            self.assertEqual(ev._watchdog_threshold_ms(50.0), 50.0)

    def test_budget_evaluator_catches_regressions(self) -> None:
        passing = {
            "app_start_warm": {"median_ms": 280.0, "max_ms": 310.0, "watchdog_stalls": 0},
            "status_poll": {"median_ms": 0.4, "max_ms": 1.2, "watchdog_stalls": 0},
            "recording_start_cached": {"median_ms": 28.0, "max_ms": 35.0, "watchdog_stalls": 0},
            "slider_drag": {"dropped_frames": 0, "max_ms": 1.5, "watchdog_stalls": 0},
        }
        self.assertTrue(perf_bench.evaluate_budgets(passing)["overall_pass"])

        regressed_poll = dict(passing)
        regressed_poll["status_poll"] = {"median_ms": 5.0, "max_ms": 25.0, "watchdog_stalls": 0}
        res_poll = perf_bench.evaluate_budgets(regressed_poll)
        self.assertFalse(res_poll["overall_pass"])
        self.assertFalse(res_poll["checks"]["status_poll"]["pass"])

        regressed_slider = dict(passing)
        regressed_slider["slider_drag"] = {
            "dropped_frames": 1,
            "max_ms": 19.2,
            "watchdog_stalls": 1,
        }
        res_slider = perf_bench.evaluate_budgets(regressed_slider)
        self.assertFalse(res_slider["overall_pass"])
        self.assertFalse(res_slider["checks"]["slider_drag"]["pass"])

        regressed_rec = dict(passing)
        regressed_rec["recording_start_cached"] = {
            "median_ms": 310.0,
            "max_ms": 320.0,
            "watchdog_stalls": 1,
        }
        res_rec = perf_bench.evaluate_budgets(regressed_rec)
        self.assertFalse(res_rec["overall_pass"])
        self.assertFalse(res_rec["checks"]["recording_start_cached"]["pass"])

    def test_markdown_table_formatter(self) -> None:
        report = {
            "results": {
                "app_start_warm": {"median_ms": 290.0, "max_ms": 305.0, "watchdog_stalls": 0},
                "status_poll": {
                    "median_ms": 0.3,
                    "max_ms": 0.8,
                    "service_refresh_max_ms": 0.5,
                    "watchdog_stalls": 0,
                },
                "recording_start_cached": {
                    "median_ms": 25.0,
                    "max_ms": 30.0,
                    "watchdog_stalls": 0,
                },
                "slider_drag": {"dropped_frames": 0, "max_ms": 0.9, "watchdog_stalls": 0},
            },
            "evaluation": {
                "checks": {
                    "app_start_warm": {"pass": True},
                    "status_poll": {"pass": True},
                    "recording_start_cached": {"pass": True},
                    "slider_drag": {"pass": True},
                }
            },
        }
        baseline = {
            "results": {
                "app_start_warm": {"median_ms": 310.0, "max_ms": 330.0, "watchdog_stalls": 0},
                "status_poll": {
                    "median_ms": 0.5,
                    "max_ms": 13.1,
                    "service_refresh_max_ms": 13.1,
                    "watchdog_stalls": 0,
                },
                "recording_start_cached": {
                    "median_ms": 251.0,
                    "max_ms": 252.0,
                    "watchdog_stalls": 6,
                },
                "slider_drag": {"dropped_frames": 0, "max_ms": 12.5, "watchdog_stalls": 0},
            }
        }
        md = perf_bench.format_markdown_table(report, baseline=baseline)
        self.assertIn("App start (warm)", md)
        self.assertIn("Status poll (main thread)", md)
        self.assertIn("Recording start (cached probe)", md)
        self.assertIn("Slider drag (60 Hz frame budget)", md)
        self.assertIn("Delta", md)


class ServiceAndRecorderPerfTests(unittest.TestCase):
    def test_service_manager_single_systemctl_show_call(self) -> None:
        calls = []

        def fake_run(cmd, timeout=4.0):
            calls.append(list(cmd))
            if "show" in cmd and "FragmentPath" in cmd:
                return SimpleNamespace(
                    returncode=0,
                    stdout=(
                        "FragmentPath=/usr/lib/systemd/user/everlive.service\n"
                        "UnitFileState=enabled\n"
                        "ActiveState=active\n"
                    ),
                    stderr="",
                )
            return SimpleNamespace(returncode=1, stdout="", stderr="")

        with (
            mock.patch.object(sm, "_run", side_effect=fake_run),
            mock.patch.object(sm, "find_service_script", return_value="/usr/bin/everlive-service"),
        ):
            st = sm.status()

        self.assertEqual(len(calls), 1)
        self.assertTrue(st.installed)
        self.assertTrue(st.enabled)
        self.assertTrue(st.active)
        self.assertTrue(st.systemd_available)

    def test_recorder_warm_probe_cache_and_fast_start(self) -> None:
        with (
            mock.patch.object(rec, "find_vaapi_device", return_value=""),
            mock.patch.object(rec, "probe_encoder_available", return_value=True),
            mock.patch.object(rec, "_supports_input_thread_queue", return_value=False),
        ):
            warmed = rec.warm_probe_cache("libx264", ffmpeg_bin="ffmpeg")
        self.assertEqual(warmed["encoder"], "libx264")
        self.assertFalse(warmed["input_thread_queue"])

        with tempfile.TemporaryDirectory() as tmp:
            recorder = rec.EverLiveRecorder(log_path=str(Path(tmp) / "rec.log"))
            plan = rec.RecordingPlan(
                cmd=[sys.executable, "-c", "import time; time.sleep(2)"],
                env={},
                output_path=str(Path(tmp) / "out.mkv"),
                fps=60,
                source="shm",
                encoder="libx264",
                width=1280,
                height=720,
                audio_source=None,
            )
            wd = ev.MainThreadWatchdog(
                threshold_ms=50.0,
                poll_interval_s=0.005,
                on_stall=lambda _ms, _site: None,
            )
            wd.start()
            try:
                wd.beat()
                t0 = time.perf_counter()
                ok, msg = recorder.start(plan, startup_check_s=0.02)
                elapsed_ms = (time.perf_counter() - t0) * 1000.0
                wd.beat()
            finally:
                wd.stop()
                recorder.stop()

            self.assertTrue(ok, msg)
            self.assertLess(elapsed_ms, 300.0)
            self.assertEqual(wd.stall_count, 0)


@unittest.skipUnless(ev.HAS_QT, "PySide6 not available")
class HubQtPerfBudgetTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls) -> None:
        cls._app = ev.QApplication.instance() or ev.QApplication(["everlive-test"])

    def _make_window(self, tmp_dir: str):
        self._orig_cfg_dir = ev.CONFIG_DIR
        self._orig_cfg_file = ev.CONFIG_FILE
        ev.CONFIG_DIR = tmp_dir
        ev.CONFIG_FILE = os.path.join(tmp_dir, "settings.json")
        streamer = ev.GameStreamer(
            card={
                "model": "gc573",
                "mode": "vfio",
                "pci": "0000:01:00.0",
                "driver": "vfio-pci",
            }
        )
        win = ev.MainWindow(streamer)
        win.recorder = rec.EverLiveRecorder(log_path=os.path.join(tmp_dir, "recorder.log"))
        win.show()
        self._app.processEvents()
        return win

    def _close_window(self, win) -> None:
        win.timer.stop()
        win._service_timer.stop()
        win._hub_action_timer.stop()
        win._ipc_timer.stop()
        win.close()
        self._app.processEvents()
        ev.CONFIG_DIR = self._orig_cfg_dir
        ev.CONFIG_FILE = self._orig_cfg_file

    def test_slider_drag_defers_disk_writes_and_avoids_frame_drops(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            win = self._make_window(tmp)
            try:
                wd = ev.MainThreadWatchdog(
                    threshold_ms=16.67,
                    poll_interval_s=0.004,
                    on_stall=lambda _ms, _site: None,
                )
                save_calls_during_drag = []
                orig_save = ev.save_settings

                def spy_save(data):
                    save_calls_during_drag.append(dict(data))
                    return orig_save(data)

                wd.start()
                try:
                    with mock.patch.object(ev, "save_settings", side_effect=spy_save):
                        for slider in (
                            win.slider_vol,
                            win.slider_hdr_exposure,
                            win.slider_flow,
                        ):
                            slider.setEnabled(True)
                            slider.setSliderDown(True)
                            lo, hi = slider.minimum(), slider.maximum()
                            step = max(1, (hi - lo) // 15)
                            for val in range(lo, hi + 1, step):
                                wd.beat()
                                t0 = time.perf_counter()
                                slider.setValue(val)
                                self._app.processEvents()
                                dt_ms = (time.perf_counter() - t0) * 1000.0
                                wd.beat()
                                self.assertLess(dt_ms, 16.67)
                        self.assertEqual(save_calls_during_drag, [])
                        for slider in (
                            win.slider_vol,
                            win.slider_hdr_exposure,
                            win.slider_flow,
                        ):
                            slider.setSliderDown(False)
                            slider.sliderReleased.emit()
                            self._app.processEvents()
                        self.assertGreaterEqual(len(save_calls_during_drag), 3)
                finally:
                    wd.stop()
                self.assertEqual(wd.stall_count, 0)
            finally:
                self._close_window(win)

    def test_status_poll_and_service_refresh_meet_20ms_budget(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            win = self._make_window(tmp)
            try:
                wd = ev.MainThreadWatchdog(
                    threshold_ms=20.0,
                    poll_interval_s=0.004,
                    on_stall=lambda _ms, _site: None,
                )
                wd.start()
                try:
                    for _ in range(10):
                        wd.beat()
                        t0 = time.perf_counter()
                        win.update_status()
                        win._on_remote_status(perf_bench.SAMPLE_STATUS)
                        win._refresh_service_status()
                        dt_ms = (time.perf_counter() - t0) * 1000.0
                        wd.beat()
                        self.assertLess(dt_ms, 20.0)
                finally:
                    wd.stop()
                self.assertEqual(wd.stall_count, 0)
            finally:
                self._close_window(win)

    def test_recording_start_after_probe_cache_meets_300ms_budget(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            win = self._make_window(tmp)
            try:
                win.streamer.is_running = True
                win.streamer._vfio_live = True
                win.streamer._vfio_signal = {
                    "resolution": "1920x1080p",
                    "framerate": "60.00 FPS",
                    "chroma": "RGB 4:4:4",
                    "hdr": "SDR",
                }
                win.saved_cfg["rec_dir"] = tmp

                def fake_plan(**_kwargs):
                    return rec.RecordingPlan(
                        cmd=[sys.executable, "-c", "import time; time.sleep(2)"],
                        env={},
                        output_path=os.path.join(tmp, "hub_rec.mkv"),
                        fps=60,
                        source="shm",
                        encoder="libx264",
                        width=1920,
                        height=1080,
                        audio_source=None,
                    )

                wd = ev.MainThreadWatchdog(
                    threshold_ms=50.0,
                    poll_interval_s=0.005,
                    on_stall=lambda _ms, _site: None,
                )
                wd.start()
                try:
                    with (
                        mock.patch.object(rec, "build_recording_plan", side_effect=fake_plan),
                        mock.patch.object(rec, "is_encoder_probe_cached", return_value=True),
                    ):
                        wd.beat()
                        t0 = time.perf_counter()
                        ok = win.start_recording()
                        dt_ms = (time.perf_counter() - t0) * 1000.0
                        wd.beat()
                finally:
                    wd.stop()
                    win.stop_recording()

                self.assertTrue(ok)
                self.assertLess(dt_ms, 300.0)
                self.assertEqual(wd.stall_count, 0)
            finally:
                self._close_window(win)


if __name__ == "__main__":
    unittest.main()
