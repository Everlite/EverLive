#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-2.0-only
"""Tests for P6-6 multi-card clarity (switcher, multiview tiles, recording, switch guard)."""

from __future__ import annotations

import os
import sys
import tempfile
import unittest
from unittest import mock

os.environ.setdefault("QT_QPA_PLATFORM", "offscreen")
sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))

import everlive_multi as em  # noqa: E402
import everlive_recorder  # noqa: E402
import everlive_viewer as ev  # noqa: E402


def _card(pci: str, model: str, mode: str = "vfio", driver: str | None = None) -> dict:
    if driver is None and mode == "vfio":
        driver = "vfio-pci"
    elif driver is None and mode == "kernel":
        driver = "open_gc573"
    return {
        "pci": pci,
        "model": model,
        "mode": mode,
        "driver": driver,
        "subsystem": None,
    }


GC573 = _card("0000:85:00.0", "gc573", "vfio", "vfio-pci")
HWS = _card("0000:84:00.0", "hwsuhd", "vfio", "vfio-pci")
HWS_UNBOUND = _card("0000:84:00.0", "hwsuhd", "unknown", None)
GC570D = _card("0000:03:00.0", "gc570d", "kernel", "gc570d")
USB_CARD = {
    "pci": None,
    "model": "gc553g2",
    "mode": "uvc",
    "driver": "uvcvideo",
    "subsystem": None,
    "usb_port": "1-2",
}


class PureMultiCardHelperTests(unittest.TestCase):
    def test_card_bound_state_label(self) -> None:
        self.assertEqual(ev.card_bound_state_label(GC573), ("VFIO", "vfio-pci"))
        self.assertEqual(ev.card_bound_state_label(GC570D), ("Kernel", "gc570d"))
        self.assertEqual(ev.card_bound_state_label(USB_CARD), ("USB UVC", "uvcvideo"))
        self.assertEqual(ev.card_bound_state_label(HWS_UNBOUND), ("Unbound", "no driver"))
        self.assertEqual(
            ev.card_bound_state_label(_card("0000:84:00.0", "hwsuhd", "unknown", "snd_hda_intel")),
            ("Not VFIO", "snd_hda_intel"),
        )

    def test_format_card_switcher_item_includes_bound_driver_rec_and_error(self) -> None:
        text, tip = ev.format_card_switcher_item(
            GC573,
            is_active=True,
            recording_text="REC 00:12",
            error="encoder stalled on frame 100",
        )
        self.assertIn("GC573 · 85:00.0", text)
        self.assertIn("VFIO (vfio-pci)", text)
        self.assertIn("● REC 00:12", text)
        self.assertIn("⚠ encoder stalled on frame 100", text)
        self.assertIn("Active Hub card", tip)
        self.assertIn("Bound: VFIO · Driver: vfio-pci", tip)
        self.assertIn("Recording: REC 00:12", tip)
        self.assertIn("Error: encoder stalled on frame 100", tip)

    def test_audio_state_from_status(self) -> None:
        self.assertEqual(em.audio_state_from_status(None), ("No Audio", False))
        self.assertEqual(
            em.audio_state_from_status({"audio": {"state": "none", "label": "No Audio"}}),
            ("No Audio", False),
        )
        self.assertEqual(
            em.audio_state_from_status({"audio": {"state": "lpcm", "label": "L-PCM 48kHz"}}),
            ("L-PCM 48kHz", True),
        )
        self.assertEqual(
            em.audio_state_from_status({"audio": {"state": "ac3", "rate_hz": 48000}}),
            ("AC3 48kHz", True),
        )

    def test_input_label_for(self) -> None:
        self.assertEqual(em.input_label_for(GC573), "HDMI")
        self.assertEqual(em.input_label_for(GC570D, duo_input=0), "HDMI 1")
        self.assertEqual(em.input_label_for(GC570D, duo_input=1), "HDMI 2")
        self.assertEqual(em.input_label_for(GC570D, status={"input": 1}), "HDMI 2")
        self.assertEqual(em.input_label_for(GC570D), "HDMI 1 & 2")
        self.assertEqual(em.input_label_for(USB_CARD), "USB · HDMI")

    def test_format_tile_audio_state(self) -> None:
        self.assertEqual(
            ev.format_tile_audio_state(
                audio_label="L-PCM 48kHz", audio_present=True, volume=85, is_primary=True
            ),
            ("L-PCM 48kHz · 85%", "active"),
        )
        self.assertEqual(
            ev.format_tile_audio_state(
                audio_label="L-PCM 48kHz",
                audio_present=True,
                volume=85,
                is_primary=True,
                muted=True,
            ),
            ("Muted · L-PCM 48kHz", "warn"),
        )
        self.assertEqual(
            ev.format_tile_audio_state(
                audio_label="L-PCM 48kHz",
                audio_present=True,
                listening=False,
                volume=100,
                is_primary=False,
            ),
            ("Muted · Rec: L-PCM 48kHz", "idle"),
        )
        self.assertEqual(
            ev.format_tile_audio_state(
                audio_label="L-PCM 48kHz",
                audio_present=True,
                listening=True,
                volume=70,
                is_primary=False,
            ),
            ("Listening 70% · L-PCM 48kHz", "active"),
        )

    def test_format_tile_recording_badge_handles_dual_inputs_and_errors(self) -> None:
        badge, err = ev.format_tile_recording_badge(
            [
                {
                    "label": "GC570D · 03:00.0 HDMI 1",
                    "active": True,
                    "elapsed": "00:15",
                    "size": "12 MB",
                    "error": "",
                },
                {
                    "label": "GC570D · 03:00.0 HDMI 2",
                    "active": True,
                    "elapsed": "00:15",
                    "size": "10 MB",
                    "error": "",
                },
            ]
        )
        self.assertEqual(badge, "● REC 2 inputs · 00:15 · 12 MB")
        self.assertEqual(err, "")

        badge2, err2 = ev.format_tile_recording_badge(
            [
                {
                    "label": "GC570D · 03:00.0 HDMI 1",
                    "active": True,
                    "elapsed": "00:20",
                    "size": "14 MB",
                    "error": "",
                },
                {
                    "label": "GC570D · 03:00.0 HDMI 2",
                    "active": False,
                    "elapsed": "",
                    "size": "",
                    "error": "pipe closed",
                },
            ]
        )
        self.assertEqual(badge2, "● REC 00:20 · 14 MB")
        self.assertEqual(err2, "GC570D · 03:00.0 HDMI 2: pipe closed")

    def test_summarize_take_results_and_switch_prompt(self) -> None:
        title, detail, tone = ev.summarize_take_results(
            "20261217_071500",
            [
                {"label": "GC573 · 85:00.0", "ok": True, "message": "started"},
                {"label": "HWS UHD · 84:00.0", "ok": False, "message": "ffmpeg failed"},
            ],
            action="start",
        )
        self.assertEqual(title, "Recording Partially Active")
        self.assertEqual(tone, "warn")
        self.assertIn("20261217_071500", detail)
        self.assertIn("1/2 active", detail)
        self.assertIn("HWS UHD · 84:00.0: ffmpeg failed", detail)

        ptitle, pbody = ev.format_card_switch_prompt(
            "HWS UHD · 84:00.0",
            active_recordings=["GC573 · 85:00.0 (00:31)"],
            take_stamp="20261217_071500",
        )
        self.assertIn("Active Recording", ptitle)
        self.assertIn("GC573 · 85:00.0 (00:31)", pbody)
        self.assertIn("20261217_071500", pbody)
        self.assertIn("HWS UHD · 84:00.0", pbody)


class MultiCardRunnerErrorAndPartialFailureTests(unittest.TestCase):
    def test_start_engines_records_per_session_errors(self) -> None:
        runner = em.MultiCardRunner([HWS_UNBOUND, GC573], log_dir=tempfile.mkdtemp())
        with (
            mock.patch.object(em, "find_engine_binary", side_effect=["/bin/hws", None]),
            mock.patch.object(em.everlive_client, "probe", return_value=None),
        ):
            started = runner.start_engines()
        self.assertEqual(started, 0)
        self.assertIn("Not bound to vfio-pci", runner.sessions[0].last_error)
        self.assertEqual(runner.sessions[1].last_error, "Engine binary not found")

    def test_start_recording_detailed_partial_failure_and_stop_all(self) -> None:
        tmp = tempfile.mkdtemp()
        runner = em.MultiCardRunner([GC573, HWS], rec_dir=tmp, encoder="libx264", log_dir=tmp)
        for sess in runner.sessions:
            sess.sources = em.recording_sources(sess.card, "/lib/x.so")
            sess.proc = mock.Mock(pid=1000, poll=mock.Mock(return_value=None))

        rec_ok = mock.Mock()
        rec_ok.start.return_value = (True, "started")
        rec_ok.poll.return_value = True
        rec_ok.stop.return_value = (True, "Saved GC573.mkv (10 MB)")
        rec_ok.format_elapsed.return_value = "00:05"
        rec_ok.format_size.return_value = "10 MB"
        rec_ok.last_error = ""

        rec_fail = mock.Mock()
        rec_fail.start.return_value = (False, "no space left")
        rec_fail.last_error = "no space left"

        runner.sessions[0].sources[0].recorder = rec_ok
        runner.sessions[1].sources[0].recorder = rec_fail

        with (
            mock.patch.object(
                em.everlive_client,
                "call",
                return_value={
                    "signal": {"locked": True, "width": 1920, "height": 1080, "rate_hz": 60}
                },
            ),
            mock.patch.object(em.everlive_recorder, "resolve_encoder", return_value="libx264"),
        ):
            stamp, results = runner.start_recording_detailed("20261217_071500")

        self.assertEqual(stamp, "20261217_071500")
        self.assertEqual(len(results), 2)
        self.assertTrue(results[0].ok)
        self.assertFalse(results[1].ok)
        self.assertEqual(results[1].message, "no space left")
        self.assertTrue(runner.is_recording)
        self.assertEqual(runner.sessions[1].sources[0].last_error, "no space left")

        # Stop all stops the surviving card cleanly.
        stop_results = runner.stop_recording()
        self.assertEqual(len(stop_results), 1)
        self.assertTrue(stop_results[0].ok)
        rec_ok.stop.assert_called_once()
        self.assertFalse(runner.is_recording)

    def test_poll_mid_take_recorder_failure_preserves_other_card(self) -> None:
        runner = em.MultiCardRunner([GC573, HWS], log_dir=tempfile.mkdtemp())
        for idx, sess in enumerate(runner.sessions):
            sess.sources = em.recording_sources(sess.card, "/lib/x.so")
            sess.proc = mock.Mock(pid=2000 + idx, poll=mock.Mock(return_value=None))
            sess.sources[0].active = True

        rec_alive = mock.Mock()
        rec_alive.poll.return_value = True
        rec_alive.format_elapsed.return_value = "00:10"
        rec_alive.format_size.return_value = "20 MB"

        rec_dead = mock.Mock()
        rec_dead.poll.return_value = False
        rec_dead.last_error = "ffmpeg crashed (code 1)"

        runner.sessions[0].sources[0].recorder = rec_alive
        runner.sessions[1].sources[0].recorder = rec_dead

        self.assertTrue(runner.poll())
        self.assertTrue(runner.sessions[0].sources[0].active)
        self.assertFalse(runner.sessions[1].sources[0].active)
        self.assertEqual(runner.sessions[1].sources[0].last_error, "ffmpeg crashed (code 1)")


@unittest.skipUnless(ev.HAS_QT, "PySide6 is not installed")
class QtMultiCardSessionTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls) -> None:
        from PySide6.QtWidgets import QApplication

        cls.app = QApplication.instance() or QApplication([])

    def _make_window(self, cards=None):
        cards = list(cards or [GC573, HWS])
        streamer = mock.MagicMock()
        streamer.hw_info = dict(cards[0])
        streamer.vfio_mode = True
        streamer.uvc_mode = False
        streamer.duo_mode = False
        streamer.model = cards[0]["model"]
        streamer.model_label = "GC573"
        streamer.is_running = False
        streamer.mode = "vfio"
        streamer.aspect = "auto"

        with (
            mock.patch.object(ev, "detect_capture_cards", return_value=cards),
            mock.patch.object(
                ev, "load_settings", return_value={"ui_mode": "advanced", "multiview": False}
            ),
            mock.patch.object(ev, "save_settings"),
            mock.patch.object(ev.MainWindow, "_refresh_service_config"),
            mock.patch.object(ev.MainWindow, "_refresh_service_status"),
            mock.patch.object(ev.MainWindow, "_ipc_try_attach"),
            mock.patch.object(ev.MainWindow, "update_status"),
        ):
            win = ev.MainWindow(streamer)
        win._capture_cards = [dict(c) for c in cards]
        win._refresh_card_switcher()
        return win

    def test_multiview_tile_shows_name_input_audio_rec_and_error(self) -> None:
        tile = ev.MultiviewTile(HWS)
        self.assertEqual(tile.lbl_name.text(), "HWS UHD · 84:00.0")
        self.assertIn("HDMI", tile.lbl_input.text())
        self.assertEqual(tile.lbl_audio.text(), "Muted")
        self.assertTrue(tile.lbl_error.isHidden())

        tile.set_tile_state(
            input_text="HDMI · 1920×1080 @ 60",
            audio_text="Listening 80% · L-PCM 48kHz",
            audio_tone="active",
            rec_text="● REC 00:12 · 15 MB",
            error_text="Audio tap dropped",
        )
        self.assertEqual(tile.lbl_input.text(), "HDMI · 1920×1080 @ 60")
        self.assertEqual(tile.lbl_audio.text(), "Listening 80% · L-PCM 48kHz")
        self.assertEqual(tile.lbl_rec.text(), "● REC 00:12 · 15 MB")
        self.assertFalse(tile.lbl_error.isHidden())
        self.assertIn("Audio tap dropped", tile.lbl_error.text())

        tile.set_tile_state(
            input_text="HDMI · 1920×1080 @ 60",
            audio_text="Muted · Rec: L-PCM 48kHz",
            audio_tone="idle",
            rec_text="",
            error_text="",
        )
        self.assertTrue(tile.lbl_error.isHidden())
        tile.deleteLater()

    def test_two_card_switcher_shows_bound_driver_and_error(self) -> None:
        win = self._make_window([GC573, HWS_UNBOUND])
        self.addCleanup(win.deleteLater)
        self.assertEqual(win.combo_card.count(), 2)
        self.assertIn("VFIO (vfio-pci)", win.combo_card.itemText(0))
        self.assertIn("Unbound (no driver)", win.combo_card.itemText(1))

        win._card_switch_failed("Could not bind HWS UHD", pci=HWS_UNBOUND["pci"])
        self.assertIn("⚠ Could not bind HWS UHD", win.combo_card.itemText(1))

    def test_two_card_recording_shared_stamp_partial_failure_and_stop_all(self) -> None:
        win = self._make_window([GC573, HWS])
        self.addCleanup(win.deleteLater)
        win.streamer.is_running = True

        tile = ev.MultiviewTile(HWS, win.stage_grid_host)
        win._mv_tiles = {HWS["pci"]: tile}
        mv_runner = em.MultiCardRunner(
            [HWS], rec_dir=tempfile.mkdtemp(), log_dir=tempfile.mkdtemp()
        )
        sess = mv_runner.sessions[0]
        sess.proc = mock.Mock(pid=3333, poll=mock.Mock(return_value=None))
        sess.sources = em.recording_sources(HWS, "/lib/x.so")
        mv_rec = mock.Mock()
        mv_rec.start.return_value = (False, "secondary disk full")
        mv_rec.last_error = "secondary disk full"
        sess.sources[0].recorder = mv_rec
        win._mv_runner = mv_runner

        win.recorder = mock.Mock()
        win.recorder.is_recording = False
        win.recorder.start.return_value = (True, "Recording started")
        win.recorder.format_elapsed.return_value = "00:01"
        win.recorder.format_size.return_value = "1 MB"
        win.recorder.stop.return_value = (True, "Saved GC573.mkv")
        win.recorder.current_plan = everlive_recorder.RecordingPlan(
            cmd=["ffmpeg"],
            env={},
            output_path="/tmp/EverLive_20261217_071500_GC573_85-00-0_60fps.mkv",
            fps=60,
            source="shm",
            encoder="libx264",
            width=1920,
            height=1080,
            audio_source="everlive.monitor",
        )

        def _on_primary_start(plan, **_kwargs):
            win.recorder.is_recording = True
            return (True, "started")

        win.recorder.start.side_effect = _on_primary_start

        with (
            mock.patch.object(em, "take_stamp", return_value="20261217_071500"),
            mock.patch.object(
                em.everlive_client,
                "call",
                return_value={
                    "signal": {"locked": True, "width": 1920, "height": 1080, "rate_hz": 60}
                },
            ),
            mock.patch.object(em.everlive_recorder, "resolve_encoder", return_value="libx264"),
            mock.patch.object(win, "_recording_geometry_and_fps", return_value=(1920, 1080, 60.0)),
        ):
            ok = win.start_recording()

        self.assertTrue(ok)
        self.assertEqual(win._active_take_stamp, "20261217_071500")
        self.assertIn("20261217_071500", win.recorder.start.call_args[0][0].output_path)
        self.assertIn("Partially Active", win.lbl_hero_signal.text())
        self.assertIn("secondary disk full", tile.error_text)
        self.assertFalse(win.btn_stop_all_rec.isHidden())
        self.assertEqual(win.btn_stop_all_rec.text(), "Stop All (1)")
        self.assertIn("1/2", win.chip_bar_record.state_text())

        win.recorder.is_recording = False
        win.stop_recording()
        win.recorder.stop.assert_called_once()
        self.assertTrue(win.btn_stop_all_rec.isHidden())

    def test_card_switch_prompts_and_protects_active_recording(self) -> None:
        win = self._make_window([GC573, HWS])
        self.addCleanup(win.deleteLater)
        win.recorder = mock.Mock()
        win.recorder.is_recording = True
        win.recorder.format_elapsed.return_value = "00:25"
        win.recorder.format_size.return_value = "40 MB"
        win.recorder.current_plan = mock.Mock(output_path="/tmp/take.mkv")
        win.recorder.stop.return_value = (True, "Saved")
        win._rec_was_active = True

        # Declining the prompt keeps recording running and restores combo selection.
        with (
            mock.patch.object(win, "_confirm_card_switch", return_value=False) as confirm_mock,
            mock.patch.object(win, "_switch_card") as switch_mock,
        ):
            win.on_card_changed(1)

        confirm_mock.assert_called_once()
        self.assertTrue(confirm_mock.call_args.kwargs["recording"])
        self.assertIn("Active Recording", confirm_mock.call_args[0][0])
        win.recorder.stop.assert_not_called()
        switch_mock.assert_not_called()
        self.assertEqual(win.combo_card.currentIndex(), 0)

        # Confirming stops recording cleanly BEFORE switching.
        with (
            mock.patch.object(win, "_confirm_card_switch", return_value=True),
            mock.patch.object(win, "_switch_card") as switch_mock,
        ):
            win.on_card_changed(1)

        win.recorder.stop.assert_called_once()
        switch_mock.assert_called_once_with(HWS["pci"], "HWS UHD · 84:00.0")


if __name__ == "__main__":
    unittest.main()
