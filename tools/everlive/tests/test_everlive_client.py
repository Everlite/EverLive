#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-2.0-only
"""Tests for the EverLive control-socket client command surface."""

from __future__ import annotations

import os
import shutil
import socket
import sys
import tempfile
import threading
import unittest
from contextlib import contextmanager
from unittest import mock

os.environ.setdefault("QT_QPA_PLATFORM", "offscreen")
sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))

import everlive_client  # noqa: E402


@unittest.skipUnless(everlive_client.QSocketNotifier is not None, "PySide6 is not installed")
class ClientCommandTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        from PySide6.QtWidgets import QApplication

        cls.app = QApplication.instance() or QApplication([])

    def test_set_osd_mode_sends_normalized_mode(self):
        client = everlive_client.EverLiveIpcClient()
        with mock.patch.object(client, "request", return_value=True) as request:
            self.assertTrue(client.set_osd_mode("CARD"))
            request.assert_called_once_with("osd.mode.set", {"mode": "card"})

    def test_set_recording_mirrors_engine_state(self):
        client = everlive_client.EverLiveIpcClient()
        with mock.patch.object(client, "request", return_value=True) as request:
            self.assertTrue(client.set_recording(True))
            client.set_recording(False)
            self.assertEqual(
                request.call_args_list,
                [
                    mock.call("record.state", {"active": True}),
                    mock.call("record.state", {"active": False}),
                ],
            )

    def test_set_osd_mode_preserves_auto_and_compact(self):
        client = everlive_client.EverLiveIpcClient()
        with mock.patch.object(client, "request", return_value=True) as request:
            client.set_osd_mode("auto")
            client.set_osd_mode("compact")
            self.assertEqual(
                request.call_args_list,
                [
                    mock.call("osd.mode.set", {"mode": "auto"}),
                    mock.call("osd.mode.set", {"mode": "compact"}),
                ],
            )


class RuntimeDirectoryTests(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.mkdtemp(prefix="everlive-client-")
        os.chmod(self.tmp, 0o700)

    def tearDown(self):
        shutil.rmtree(self.tmp, ignore_errors=True)

    def test_private_xdg_runtime_dir(self):
        with mock.patch.dict(os.environ, {"XDG_RUNTIME_DIR": self.tmp}, clear=False):
            self.assertEqual(everlive_client.runtime_dir(), self.tmp)
            self.assertEqual(
                everlive_client.socket_path(), os.path.join(self.tmp, everlive_client.SOCKET_NAME)
            )

    def test_permissive_xdg_runtime_dir_rejected(self):
        os.chmod(self.tmp, 0o755)
        with mock.patch.dict(os.environ, {"XDG_RUNTIME_DIR": self.tmp}, clear=False):
            with self.assertRaises(PermissionError):
                everlive_client.runtime_dir()
            with self.assertRaises(PermissionError):
                everlive_client.socket_path()

    def test_symlinked_xdg_runtime_dir_rejected(self):
        link = os.path.join(tempfile.mkdtemp(prefix="everlive-link-"), "runtime")
        try:
            os.symlink(self.tmp, link)
            with mock.patch.dict(os.environ, {"XDG_RUNTIME_DIR": link}, clear=False):
                with self.assertRaises(PermissionError):
                    everlive_client.runtime_dir()
        finally:
            os.unlink(link)
            os.rmdir(os.path.dirname(link))

    def test_paused_state_default_and_per_card(self):
        default_path = os.path.join(self.tmp, "everlive.paused")
        card_a_path = os.path.join(self.tmp, "everlive.paused.0000:01:00.0")
        card_b_path = os.path.join(self.tmp, "everlive.paused.0000:02:00.0")

        with open(default_path, "w", encoding="utf-8") as handle:
            handle.write(f"pid={os.getpid()}\nholder=alice\ncard=default\n")
        with open(card_a_path, "w", encoding="utf-8") as handle:
            handle.write(f"pid={os.getpid()}\nholder=bob\ncard=0000:01:00.0\n")
        with open(card_b_path, "w", encoding="utf-8") as handle:
            handle.write(f"pid={os.getpid()}\nholder=carol\ncard=0000:02:00.0\n")

        import builtins
        import io

        real_open = builtins.open

        def fake_open(path, *args, **kwargs):
            if path == f"/proc/{os.getpid()}/comm":
                return io.StringIO("gc573_user_stre\n")
            return real_open(path, *args, **kwargs)

        with (
            mock.patch.dict(os.environ, {"XDG_RUNTIME_DIR": self.tmp}, clear=False),
            mock.patch("builtins.open", side_effect=fake_open),
        ):
            self.assertEqual(
                everlive_client.paused_state(),
                {"pid": os.getpid(), "holder": "alice"},
            )
            self.assertEqual(
                everlive_client.paused_state("0000:01:00.0"),
                {"pid": os.getpid(), "holder": "bob"},
            )
            self.assertEqual(
                everlive_client.paused_state("0000:02:00.0"),
                {"pid": os.getpid(), "holder": "carol"},
            )
            self.assertIsNone(everlive_client.paused_state("../etc/passwd"))
            self.assertIsNone(everlive_client.paused_state("a/b"))
            self.assertIsNone(everlive_client.paused_state(".."))


@contextmanager
def _unix_server(path: str, handler):
    """Run a one-shot AF_UNIX server in a background thread."""
    server = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
    server.bind(path)
    server.listen(1)
    errors = []

    def run():
        conn = None
        try:
            conn, _ = server.accept()
            handler(conn)
        except BaseException as exc:  # surfaced by the test below
            errors.append(exc)
        finally:
            if conn is not None:
                conn.close()

    thread = threading.Thread(target=run, daemon=True)
    thread.start()
    try:
        yield
    finally:
        server.close()
        thread.join(timeout=2.0)
        assert not thread.is_alive()
        assert not errors, errors


class ClientTransportTests(unittest.TestCase):
    def setUp(self) -> None:
        self.tmp = tempfile.mkdtemp(prefix="everlive-client-sock-")
        self.sock = os.path.join(self.tmp, "everlive.sock")

    def tearDown(self) -> None:
        shutil.rmtree(self.tmp, ignore_errors=True)

    def test_missing_and_stale_sockets_return_none(self) -> None:
        self.assertIsNone(everlive_client.call("hello", path=self.sock))

        # A stale socket path left behind by a crashed engine is a plain
        # file: connecting must fail without raising.
        with open(self.sock, "w", encoding="utf-8") as handle:
            handle.write("stale")
        self.assertIsNone(everlive_client.call("hello", path=self.sock))
        self.assertIsNone(everlive_client.probe(path=self.sock))

    def test_valid_reply_returns_result_dict(self) -> None:
        def handler(conn):
            request = conn.recv(4096)
            self.assertIn(b'"method": "hello"', request)
            conn.sendall(b'{"jsonrpc":"2.0","id":1,"result":{"proto":1}}\n')

        with _unix_server(self.sock, handler):
            self.assertEqual(
                everlive_client.call("hello", path=self.sock, timeout=1.0),
                {"proto": 1},
            )

    def test_malformed_or_non_dict_reply_returns_none(self) -> None:
        def malformed(conn):
            conn.recv(4096)
            conn.sendall(b"not json at all\n")

        with _unix_server(self.sock, malformed):
            self.assertIsNone(everlive_client.call("hello", path=self.sock, timeout=1.0))

    def test_reply_without_result_returns_none(self) -> None:
        def no_result(conn):
            conn.recv(4096)
            conn.sendall(b'{"jsonrpc":"2.0","id":1,"error":{"code":-32601}}\n')

        with _unix_server(self.sock, no_result):
            self.assertIsNone(everlive_client.call("hello", path=self.sock, timeout=1.0))

    def test_timeout_waiting_for_newline_returns_none(self) -> None:
        release = threading.Event()

        def slow(conn):
            conn.recv(4096)
            release.wait(2.0)

        with _unix_server(self.sock, slow):
            self.assertIsNone(everlive_client.call("hello", path=self.sock, timeout=0.15))
            release.set()

    def test_oversized_frame_returns_none(self) -> None:
        def flood(conn):
            conn.recv(4096)
            try:
                conn.sendall(b"x" * (everlive_client.MAX_FRAME + 4096))
            except OSError:
                # The client may close as soon as it sees the oversized
                # buffer; a reset here is expected.
                pass

        with _unix_server(self.sock, flood):
            self.assertIsNone(everlive_client.call("hello", path=self.sock, timeout=1.0))


@unittest.skipUnless(everlive_client.QSocketNotifier is not None, "PySide6 is not installed")
class ReconnectTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        from PySide6.QtWidgets import QApplication

        cls.app = QApplication.instance() or QApplication([])

    def setUp(self) -> None:
        self.tmp = tempfile.mkdtemp(prefix="everlive-client-reconnect-")
        self.sock = os.path.join(self.tmp, "everlive.sock")

    def tearDown(self) -> None:
        shutil.rmtree(self.tmp, ignore_errors=True)

    def test_try_connect_retries_after_close(self) -> None:
        client = everlive_client.EverLiveIpcClient()
        with mock.patch.object(everlive_client, "socket_path", return_value=self.sock):
            self.assertFalse(client.try_connect())

            server = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
            server.bind(self.sock)
            server.listen(1)
            try:
                self.assertTrue(client.try_connect())
                self.assertTrue(client.try_connect())  # already connected
                self.assertTrue(client.connected)
                client.close()
                self.assertFalse(client.connected)

                # A fresh engine socket can be attached again.
                self.assertTrue(client.try_connect())
                self.assertTrue(client.connected)
            finally:
                client.close()
                server.close()

    def test_request_and_notify_fail_when_disconnected(self) -> None:
        client = everlive_client.EverLiveIpcClient()
        self.assertFalse(client.request("hello"))
        self.assertFalse(client.notify("event"))


if __name__ == "__main__":
    unittest.main()
