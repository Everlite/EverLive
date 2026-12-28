#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-2.0-only
"""Tests for background-service capture takeover and remote docking."""

from __future__ import annotations

import builtins
import io
import os
import signal
import sys
import time
import unittest
from types import SimpleNamespace
from unittest import mock

os.environ.setdefault("QT_QPA_PLATFORM", "offscreen")

sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))

import service_manager  # noqa: E402
import viewer_dialogs  # noqa: E402
import viewer_engine  # noqa: E402
import viewer_ipc  # noqa: E402
import viewer_settings  # noqa: E402


class _FakeButton:
    def __init__(self, text: str = ""):
        self._text = text
        self._enabled = True
        self._icon = ""
        self._tooltip = ""

    def setText(self, text: str):
        self._text = text

    def text(self) -> str:
        return self._text

    def setEnabled(self, enabled: bool):
        self._enabled = enabled

    def isEnabled(self) -> bool:
        return self._enabled

    def set_icon(self, name: str):
        self._icon = name

    def setToolTip(self, tip: str):
        self._tooltip = tip


class _FakeHost:
    def __init__(self):
        self._remote = True
        self._remote_docked = False
        self._dock_pending_until = 0.0
        self._takeover_pending = False
        self._takeover_tries = 0
        self._takeover_remote_pid = None
        self._remote_status = {"pid": 4242, "headless": True}
        self._launch_mode = None
        self._last_launch_mode = "gaming"
        self._background_service_active = False
        self._background_service_was_active = False
        self._service_was_active = False
        self._background_service_status = None
        self._service_refresh_inflight = False
        self._ipc_shutdown = False
        self.vfio_mode = True
        self.uvc_mode = False
        self.duo_mode = False
        self.streamer = SimpleNamespace(is_running=False, _stopped_duo_service=False)
        self._ipc = SimpleNamespace(
            connected=True,
            set_mode_async=mock.Mock(return_value=True),
            request_status=mock.Mock(return_value=True),
            close=mock.Mock(),
        )
        self.btn_remote_takeback = _FakeButton("Take Back Capture")
        self.btn_launch = _FakeButton()
        self.video_standby_overlay = SimpleNamespace(setVisible=mock.Mock())
        self.lbl_background_service = SimpleNamespace(text=lambda: "", setText=mock.Mock())
        self.lbl_card_title = SimpleNamespace(toolTip=lambda: "", setToolTip=mock.Mock())
        self.lbl_hero_signal = SimpleNamespace(setText=mock.Mock())
        self.lbl_hero_meta = SimpleNamespace(setText=mock.Mock())
        self.btn_service_install = _FakeButton()
        self.btn_service_enable = _FakeButton()
        self.btn_service_disable = _FakeButton()
        self.btn_service_start = _FakeButton()
        self.btn_service_stop = _FakeButton()
        self.btn_service_uninstall = _FakeButton()

    def _target_parent_winid(self) -> int:
        return 0x12345

    _set_vfio_notice = mock.Mock()
    _refresh_stage_overlay = mock.Mock()
    _update_framegen_status = mock.Mock()
    _sync_remote_controls = mock.Mock()
    _update_telemetry_cards = mock.Mock()
    _refresh_service_status = mock.Mock()
    _ipc_try_attach = mock.Mock()
    _poll_remote_status = mock.Mock()
    start_gaming_screen = mock.Mock()

    _reset_remote_takeback_button = viewer_ipc.IpcLifecycleMixin._reset_remote_takeback_button
    _remote_dock = viewer_ipc.IpcLifecycleMixin._remote_dock
    _on_dock_reply = viewer_ipc.IpcLifecycleMixin._on_dock_reply
    _confirm_remote_docked = viewer_ipc.IpcLifecycleMixin._confirm_remote_docked
    _on_remote_status = viewer_ipc.IpcLifecycleMixin._on_remote_status
    _remote_takeover = viewer_ipc.IpcLifecycleMixin._remote_takeover
    _stop_remote_engine = viewer_ipc.IpcLifecycleMixin._stop_remote_engine
    _finish_takeover = viewer_ipc.IpcLifecycleMixin._finish_takeover
    _restore_headless_service = viewer_ipc.IpcLifecycleMixin._restore_headless_service
    _restore_service_after_failed_start = (
        viewer_ipc.IpcLifecycleMixin._restore_service_after_failed_start
    )


class RemoteTakeoverTests(unittest.TestCase):
    def test_dock_waits_for_status_confirmation_before_marking_docked(self) -> None:
        host = _FakeHost()
        single_shot = mock.Mock()
        with mock.patch.object(viewer_ipc, "QTimer", SimpleNamespace(singleShot=single_shot)):
            host._remote_dock()
            self.assertGreater(host._dock_pending_until, time.time())
            self.assertFalse(host._remote_docked)
            self.assertEqual(host.btn_remote_takeback.text(), "Docking…")
            self.assertFalse(host.btn_remote_takeback.isEnabled())
            host._ipc.set_mode_async.assert_called_once_with(
                "gaming", 0x12345, host._on_dock_reply
            )

            host._on_dock_reply({"result": {"ok": True}})
            self.assertGreater(host._dock_pending_until, 0.0)
            self.assertFalse(host._remote_docked)
            single_shot.assert_called_once_with(250, host._poll_remote_status)

            host._on_remote_status({"headless": False})
            self.assertEqual(host._dock_pending_until, 0.0)
            self.assertTrue(host._remote_docked)
            self.assertEqual(host._launch_mode, "gaming")
            self.assertEqual(host.btn_remote_takeback.text(), "Take Back Capture")
            self.assertTrue(host.btn_remote_takeback.isEnabled())

    def test_dock_falls_back_to_takeover_when_engine_stays_headless(self) -> None:
        host = _FakeHost()
        host._dock_pending_until = time.time() - 1.0
        with mock.patch.object(host, "_remote_takeover", mock.Mock()) as takeover:
            host._on_remote_status({"headless": True})
        self.assertEqual(host._dock_pending_until, 0.0)
        self.assertFalse(host._remote_docked)
        self.assertTrue(host.btn_remote_takeback.isEnabled())
        takeover.assert_called_once_with("Engine could not open a preview window")

    def test_stop_remote_engine_stops_everlive_service_and_finishes_takeover(self) -> None:
        host = _FakeHost()
        host._background_service_active = True
        host._takeover_pending = True

        with (
            mock.patch.object(service_manager, "stop", return_value=(True, "stopped")) as sm_stop,
            mock.patch.object(viewer_ipc, "QTimer", SimpleNamespace(singleShot=mock.Mock())),
        ):
            host._stop_remote_engine()

        sm_stop.assert_called_once_with()
        self.assertTrue(host._background_service_was_active)
        self.assertFalse(host._background_service_active)
        host._ipc.close.assert_called_once()

        with mock.patch.object(viewer_ipc, "_vfio_streamer_running", return_value=False):
            host._finish_takeover()

        self.assertFalse(host._takeover_pending)
        self.assertFalse(host._remote)
        self.assertFalse(host._remote_docked)
        host.start_gaming_screen.assert_called_once_with()
        host._refresh_service_status.assert_called_once_with()

    def test_finish_takeover_signals_external_streamer_at_retry_8(self) -> None:
        host = _FakeHost()
        host._takeover_pending = True
        host._takeover_tries = 7
        host._takeover_remote_pid = 9876

        with (
            mock.patch.object(viewer_ipc, "_vfio_streamer_running", return_value=True),
            mock.patch.object(viewer_ipc, "_terminate_vfio_streamers") as term_mock,
            mock.patch.object(viewer_ipc, "_stop_vfio_daemon") as stop_daemon,
            mock.patch.object(viewer_ipc, "QTimer", SimpleNamespace(singleShot=mock.Mock())),
        ):
            host._finish_takeover()

        self.assertEqual(host._takeover_tries, 8)
        term_mock.assert_called_once_with(9876)
        stop_daemon.assert_called_once_with(wait_s=0.0)

    def test_restore_headless_service_restarts_everlive_service(self) -> None:
        host = _FakeHost()
        host._background_service_was_active = True
        with mock.patch.object(service_manager, "start", return_value=(True, "started")) as sm_start:
            host._restore_headless_service()
        sm_start.assert_called_once_with()
        self.assertFalse(host._background_service_was_active)

    def test_start_gaming_screen_docks_or_takes_over_when_service_active(self) -> None:
        host = _FakeHost()
        host._remote = False
        host._background_service_active = True
        host._ipc.connected = False
        host.start_gaming_screen = lambda **kw: viewer_ipc.IpcLifecycleMixin.start_gaming_screen(
            host, **kw
        )

        # Case 1: IPC attaches -> dock instead of failing with "Background Service Active"
        def _attach():
            host._remote = True
            host._ipc.connected = True

        host._ipc_try_attach = mock.Mock(side_effect=_attach)
        with (
            mock.patch.object(host, "_remote_dock", mock.Mock()) as dock_mock,
            mock.patch.object(host, "_remote_takeover", mock.Mock()) as takeover_mock,
        ):
            host.start_gaming_screen()
        dock_mock.assert_called_once_with()
        takeover_mock.assert_not_called()

        # Case 2: IPC unavailable -> take over by stopping the background service
        host._remote = False
        host._ipc.connected = False
        host._ipc_try_attach = mock.Mock()
        with (
            mock.patch.object(host, "_remote_dock", mock.Mock()) as dock_mock,
            mock.patch.object(host, "_remote_takeover", mock.Mock()) as takeover_mock,
        ):
            host.start_gaming_screen()
        dock_mock.assert_not_called()
        takeover_mock.assert_called_once_with("Background capture service is active")

    def test_apply_service_status_ignores_stale_active_during_takeover(self) -> None:
        host = _FakeHost()
        host._takeover_pending = True
        host._background_service_active = False
        st = service_manager.ServiceStatus(installed=True, enabled=True, active=True)
        viewer_dialogs.DialogsMixin._apply_service_status(host, st)
        self.assertFalse(host._background_service_active)

    def test_vfio_streamer_running_includes_hws_and_terminate_skips_multiview(self) -> None:
        with mock.patch.object(viewer_settings, "_proc_running", side_effect=[False, False, True]):
            self.assertTrue(viewer_settings._vfio_streamer_running())

        real_open = builtins.open

        def _fake_open(path, *args, **kwargs):
            if path == "/proc/101/comm":
                return io.StringIO("gc573_user_stre\n")
            if path == "/proc/202/comm":
                return io.StringIO("hws_user_stream\n")
            return real_open(path, *args, **kwargs)

        uid = os.getuid()
        fake_stat = SimpleNamespace(st_uid=uid)
        with (
            mock.patch.object(viewer_settings, "_MULTIVIEW_PIDS", {101}),
            mock.patch("os.listdir", return_value=["101", "202"]),
            mock.patch("os.stat", return_value=fake_stat),
            mock.patch("builtins.open", side_effect=_fake_open),
            mock.patch("os.kill") as kill_mock,
        ):
            self.assertTrue(viewer_settings._terminate_vfio_streamers())
        kill_mock.assert_called_once_with(202, signal.SIGTERM)

    def test_set_duo_input_uses_ipc_when_attached_remotely(self) -> None:
        streamer = viewer_engine.GameStreamer.__new__(viewer_engine.GameStreamer)
        streamer.duo_mode = True
        streamer.is_running = False
        streamer.duo_input = 0
        streamer.ipc = SimpleNamespace(connected=True, request=mock.Mock(return_value=True))

        with mock.patch.object(viewer_engine, "save_settings") as save_mock:
            ok = streamer.set_duo_input(1)

        self.assertTrue(ok)
        save_mock.assert_called_once_with({"duo_input": 1})
        streamer.ipc.request.assert_called_once_with("input.set", {"port": 2})


if __name__ == "__main__":
    unittest.main()
