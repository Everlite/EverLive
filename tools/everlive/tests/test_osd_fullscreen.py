#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-2.0-only
"""Tests for fullscreen Quick Nav multi-card switching and OSD IPC wiring."""

from __future__ import annotations

import json
import os
import sys
import unittest
from unittest import mock

os.environ.setdefault("QT_QPA_PLATFORM", "offscreen")
sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))

import everlive_client  # noqa: E402
import everlive_viewer as ev  # noqa: E402
import viewer_engine  # noqa: E402


class OsdFullscreenIpcTests(unittest.TestCase):
    def test_encode_osd_cards_spec_sanitizes_delimiters(self) -> None:
        spec = everlive_client.encode_osd_cards_spec(
            [
                {
                    "id": "0000:03:00.0",
                    "short_label": "GC570D",
                    "display_name": "GC570D · 03:00.0|test;x",
                    "bus": "0000:03:00.0",
                },
                {"id": "", "short_label": "SKIP"},
                {
                    "id": "0000:85:00.0",
                    "short_label": "GC573",
                    "display_name": "GC573 · 85:00.0",
                    "bus": "0000:85:00.0",
                },
            ]
        )
        parts = spec.split(";")
        self.assertEqual(len(parts), 2)
        self.assertEqual(parts[0], "0000:03:00.0|GC570D|GC570D · 03:00.0 test x|0000:03:00.0")
        self.assertEqual(parts[1], "0000:85:00.0|GC573|GC573 · 85:00.0|0000:85:00.0")

    @unittest.skipUnless(ev.HAS_QT, "PySide6 is not installed")
    def test_set_osd_cards_preserves_utf8_without_ascii_escaping(self) -> None:
        client = everlive_client.EverLiveIpcClient()
        sent: list[bytes] = []
        client._sock = mock.Mock()
        client._sock.send.side_effect = lambda data: (sent.append(data), len(data))[1]
        client._want_write = lambda _en: None

        ok = client.set_osd_cards(
            [
                {
                    "id": "0000:03:00.0",
                    "short_label": "GC570D",
                    "display_name": "GC570D · 03:00.0",
                    "bus": "0000:03:00.0",
                }
            ],
            active_index=0,
        )
        self.assertTrue(ok)
        raw = sent[0].decode("utf-8")
        self.assertIn("GC570D · 03:00.0", raw)
        self.assertNotIn("\\u00b7", raw)
        msg = json.loads(raw)
        self.assertEqual(msg["method"], "osd.cards.set")
        self.assertEqual(msg["params"]["active"], 0)

    def test_parse_streamer_line_switch_card(self) -> None:
        streamer = viewer_engine.GameStreamer.__new__(viewer_engine.GameStreamer)
        streamer._vfio_saw_output = False
        streamer._pending_hub_actions = []
        streamer._parse_streamer_line("[HUB] SWITCH_CARD 0000:85:00.0")
        self.assertEqual(streamer._pending_hub_actions, [("switch_card", "0000:85:00.0")])

    def test_card_picker_label_and_slot_tag_formats(self) -> None:
        usb_card = {
            "pci": None,
            "usb_port": "1-2",
            "model": "gc553g2",
            "driver": "uvcvideo",
            "mode": "uvc",
            "bus": "usb",
        }
        self.assertEqual(ev.card_picker_label(usb_card), "GC553G2 · Live Gamer ULTRA 2.1")
        self.assertEqual(ev.card_slot_tag(usb_card), "USB")

        c1 = {"pci": "0000:06:00.0", "model": "gc570d", "mode": "vfio"}
        c2 = {"pci": "0001:85:00.0", "model": "gc573", "mode": "vfio"}
        self.assertEqual(ev.card_slot_tag(c1, [c1]), "06:00.0")
        self.assertEqual(ev.card_slot_tag(c1, [c1, c2]), "0000:06:00.0")


@unittest.skipUnless(ev.HAS_QT, "PySide6 is not installed")
class FullscreenCardSwitchPreservationTests(unittest.TestCase):
    def test_switch_card_from_osd_preserves_cinema_fullscreen(self) -> None:
        class DummyHost(ev.MainWindow):
            def __init__(self):
                # Bypass QMainWindow.__init__
                self.vfio_mode = True
                self.uvc_mode = False
                self._remote = False
                self._card_switching = False
                self._cinema_fullscreen = True
                self._launch_mode = "gaming"
                self._switch_resume_gaming = False
                self._switch_preserve_fullscreen = False
                self._capture_cards = [
                    {
                        "pci": "0000:03:00.0",
                        "model": "gc570d",
                        "mode": "vfio",
                        "driver": "vfio-pci",
                    },
                    {"pci": "0000:85:00.0", "model": "gc573", "mode": "vfio", "driver": "vfio-pci"},
                ]
                self.streamer = mock.Mock(
                    hw_info=self._capture_cards[0],
                    is_running=True,
                )
                self._ipc = mock.Mock(connected=True)
                self._card_errors = {}
                self.card_profile = mock.Mock(preload_library="libgc570d-v4l2.so")
                self._handoff_paused = None
                self._remote_docked = False
                self._last_launch_mode = "gaming"
                self._service_was_active = False
                self._background_service_was_active = False
                self.btn_launch = mock.Mock()
                self.btn_studio = mock.Mock()
                self.btn_resync = mock.Mock()
                self.calls: list[str] = []

            def _card_clean_label(self, pci):
                return f"Card {pci}"

            def _is_any_recording(self):
                return False

            def _multiview_stop(self):
                pass

            def _restore_led_after_stream(self):
                pass

            def _restore_headless_service(self):
                pass

            def _webcam_stop(self):
                pass

            def _update_action_group_positions(self):
                pass

            def _clear_error_panel(self):
                pass

            def _apply_card_profile(self):
                pass

            def _refresh_primary_tile_bar(self):
                pass

            def _refresh_card_switcher(self, rescan_bindings=False):
                pass

            def _refresh_onboarding_banner(self):
                pass

            def _set_vfio_notice(self, *args, **kwargs):
                pass

            def update_status(self):
                pass

            def start_gaming_screen(self, **_kwargs):
                self.calls.append("start_gaming_screen")
                self._launch_mode = "gaming"
                self.streamer.is_running = True

            def _set_cinema_fullscreen(self, enabled):
                self.calls.append(f"fullscreen:{enabled}")
                self._cinema_fullscreen = bool(enabled)

        host = DummyHost()
        with (
            mock.patch.object(ev, "detect_capture_cards", return_value=host._capture_cards),
            mock.patch("viewer_card_ui.detect_capture_cards", return_value=host._capture_cards),
            mock.patch("viewer_card_ui.GameStreamer") as mock_gs,
            mock.patch("viewer_card_ui.save_settings"),
            mock.patch.object(ev, "save_settings"),
        ):
            new_streamer = mock.Mock(
                hw_info=host._capture_cards[1],
                vfio_mode=True,
                duo_mode=False,
                model="gc573",
                model_label="GC573",
                is_running=False,
            )
            mock_gs.return_value = new_streamer
            host._handle_osd_switch_card("0000:85:00.0")

        self.assertTrue(host._cinema_fullscreen)
        self.assertIn("start_gaming_screen", host.calls)
        self.assertNotIn("fullscreen:False", host.calls)
        self.assertFalse(host._switch_preserve_fullscreen)
        self.assertFalse(host._switch_resume_gaming)

    def test_sync_osd_cards_sends_payload_and_respects_osd_position(self) -> None:
        class DummySync(ev.MainWindow):
            def __init__(self):
                self._capture_cards = [
                    {
                        "pci": "0000:03:00.0",
                        "model": "gc570d",
                        "mode": "vfio",
                        "driver": "vfio-pci",
                    },
                    {"pci": "0000:85:00.0", "model": "gc573", "mode": "vfio", "driver": "vfio-pci"},
                ]
                self.streamer = mock.Mock(hw_info=self._capture_cards[1])
                self._ipc = mock.Mock(connected=True)
                self._ipc.set_osd_cards.return_value = True
                self._last_osd_cards_payload = None

        host = DummySync()
        host._sync_osd_cards()
        host._ipc.set_osd_cards.assert_called_once()
        entries, active_idx = host._ipc.set_osd_cards.call_args[0]
        self.assertEqual(len(entries), 2)
        self.assertEqual(active_idx, 1)
        self.assertEqual(entries[1]["short_label"], "GC573")

        # Calling again with unchanged payload is a no-op
        host._sync_osd_cards()
        self.assertEqual(host._ipc.set_osd_cards.call_count, 1)

    def test_sync_osd_cards_pushes_single_card_on_attach(self) -> None:
        class DummySingle(ev.MainWindow):
            def __init__(self):
                self._capture_cards = [
                    {
                        "pci": "0000:03:00.0",
                        "model": "gc570d",
                        "mode": "vfio",
                        "driver": "vfio-pci",
                    },
                ]
                self.streamer = mock.Mock(hw_info=self._capture_cards[0])
                self._ipc = mock.Mock(connected=True)
                self._ipc.set_osd_cards.return_value = True
                self._last_osd_cards_payload = None

        host = DummySingle()
        host._sync_osd_cards()
        host._ipc.set_osd_cards.assert_called_once()
        entries, active_idx = host._ipc.set_osd_cards.call_args[0]
        self.assertEqual(len(entries), 1)
        self.assertEqual(active_idx, 0)
        self.assertEqual(entries[0]["id"], "0000:03:00.0")
        self.assertEqual(entries[0]["bus"], "03:00.0")
        self.assertEqual(entries[0]["display_name"], "GC570D · Live Gamer DUO")

    def test_osd_position_change_propagates_top_and_bottom_over_ipc(self) -> None:
        class DummyPos(ev.MainWindow):
            def __init__(self):
                self.saved_cfg = {"osd_position": "top"}
                self._ipc = mock.Mock(connected=True)
                self.streamer = mock.Mock(is_running=True)
                self._pos_idx = 0
                self._pos_values = ("top", "bottom")

            def _current_pos(self):
                return self._pos_values[self._pos_idx]

        host = DummyPos()
        host.combo_osd_pos = mock.Mock()
        host.combo_osd_pos.count.return_value = 2
        host.combo_osd_pos.currentIndex.side_effect = lambda: host._pos_idx
        host.combo_osd_pos.currentData.side_effect = lambda: host._current_pos()

        def _set_idx(idx: int):
            host._pos_idx = idx
            host.on_osd_pos_changed()

        host.combo_osd_pos.setCurrentIndex.side_effect = _set_idx

        with mock.patch("viewer_card_ui.save_settings"), mock.patch.object(ev, "save_settings"):
            host._cycle_osd_position()
            host._ipc.set_osd_position.assert_called_with("bottom")
            self.assertEqual(host.saved_cfg["osd_position"], "bottom")

            host._cycle_osd_position()
            host._ipc.set_osd_position.assert_called_with("top")
            self.assertEqual(host.saved_cfg["osd_position"], "top")

    def test_switch_to_usb_card_from_fullscreen_sets_transient_resume_flag(self) -> None:
        usb_card = {
            "pci": None,
            "usb_port": "1-2",
            "model": "gc553g2",
            "driver": "uvcvideo",
            "mode": "uvc",
            "bus": "usb",
        }

        class DummyUsbSwitch(ev.MainWindow):
            def __init__(self):
                self.vfio_mode = True
                self._remote = False
                self._card_switching = False
                self._cinema_fullscreen = True
                self._launch_mode = "gaming"
                self._capture_cards = [
                    {
                        "pci": "0000:03:00.0",
                        "model": "gc570d",
                        "mode": "vfio",
                        "driver": "vfio-pci",
                    },
                    usb_card,
                ]
                self.streamer = mock.Mock(hw_info=self._capture_cards[0], is_running=True)
                self.closed = False

            def close(self):
                self.closed = True
                return True

        host = DummyUsbSwitch()
        saved_dicts: list[dict] = []
        with (
            mock.patch("viewer_card_ui.save_settings", side_effect=saved_dicts.append),
            mock.patch.object(ev, "save_settings", side_effect=saved_dicts.append),
        ):
            host._handle_osd_switch_card("usb:1-2")

        self.assertTrue(host.closed)
        self.assertEqual(host._card_restart, "usb:1-2")
        self.assertTrue(host._card_restart_fullscreen)
        self.assertTrue(host._card_restart_gaming)
        self.assertEqual(saved_dicts, [{"card_pci": "usb:1-2"}])

    def test_restart_on_card_passes_transient_fullscreen_env_without_mutating_pref(self) -> None:
        with mock.patch("everlive_viewer.os.execve") as mock_exec:
            ev._restart_on_card("usb:1-2", resume_fullscreen=True, resume_gaming=True)
        mock_exec.assert_called_once()
        _exe, argv, env = mock_exec.call_args[0]
        self.assertIn("--resume-fullscreen", argv)
        self.assertEqual(env.get("EVERLIVE_CARD_PCI"), "usb:1-2")
        self.assertEqual(env.get("EVERLIVE_RESUME_FULLSCREEN"), "1")
        self.assertEqual(env.get("EVERLIVE_RESUME_GAMING"), "1")

        # Consume _resume_fullscreen_once in UVC start_gaming_screen without saving fullscreen=True
        class DummyRestartedUvc(ev.MainWindow):
            def __init__(self):
                self.vfio_mode = False
                self.uvc_mode = True
                self._remote = False
                self._ipc_shutdown = False
                self._takeover_pending = False
                self._background_service_active = False
                self._capture_cards = []
                self._resume_fullscreen_once = True
                self.chk_fullscreen = mock.Mock()
                self.chk_fullscreen.isChecked.return_value = False
                self.chk_vsync = mock.Mock()
                self.chk_vsync.isChecked.return_value = True
                self.chk_streamer = mock.Mock()
                self.chk_streamer.isChecked.return_value = False
                self.chk_uvc_framegen = mock.Mock()
                self.chk_uvc_framegen.isChecked.return_value = False
                self.combo_presets = mock.Mock()
                self.combo_presets.currentText.return_value = "Auto"
                self.slider_vol = mock.Mock()
                self.slider_vol.value.return_value = 100
                self.lbl_uvc_framegen = mock.Mock()
                self.streamer = mock.Mock(
                    is_running=False, force_mpv=False, uvc_framegen=False, uvc_framegen_notice=""
                )
                self.streamer.start.return_value = True
                self.fs_calls: list[bool] = []

            def _target_parent_winid(self):
                return 12345

            def _set_launch_running(self, *_args):
                pass

            def _set_cinema_fullscreen(self, enabled):
                self.fs_calls.append(bool(enabled))

        host = DummyRestartedUvc()
        saved_dicts: list[dict] = []
        with (
            mock.patch("viewer_ipc.save_settings", side_effect=saved_dicts.append),
            mock.patch.object(ev, "save_settings", side_effect=saved_dicts.append),
            mock.patch("viewer_ipc.set_audio_volume"),
            mock.patch("viewer_ipc.QTimer.singleShot"),
            mock.patch("viewer_ipc.QGuiApplication") as mock_qgui,
        ):
            mock_qgui.platformName.return_value = "xcb"
            host.start_gaming_screen()

        self.assertFalse(host._resume_fullscreen_once)
        self.assertTrue(host.streamer.start.call_args.kwargs["fullscreen"])
        self.assertEqual(host.fs_calls, [True])
        self.assertFalse(saved_dicts[0]["fullscreen"])


if __name__ == "__main__":
    unittest.main()
