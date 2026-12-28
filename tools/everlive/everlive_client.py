#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-2.0-only
"""
EverLive control-socket client.

The userspace streamer owns the VFIO container and the BAR0 mapping
exclusively, so the Control Hub can never open the card while a session is
running.  Instead of refusing to start, the hub attaches to the running engine
through its Unix socket and mirrors the engine's own view of the hardware.

Phase 1 is read-only (``hello`` / ``ping`` / ``status.get``); Phase 2 adds the
live mutations (LED, audio gain/mute, OSD, aspect), which the streamer applies
from the lock-free command ring on its render thread.  EverLive adds
``framegen.set`` for lsfg-vk frame generation (Lossless Scaling 2x).  Two entry
points are provided:

``probe()``
    A blocking, Qt-free liveness check.  Use it where no event loop is running
    yet, for example right before deciding whether to launch an engine.

``EverLiveIpcClient``
    A non-blocking Qt client driven by ``QSocketNotifier``.  It never spawns a
    thread, so GUI signals stay on the main thread.

Wire protocol: newline-delimited JSON-RPC 2.0 over ``AF_UNIX``/``SOCK_STREAM``.
"""

from __future__ import annotations

import json
import os
import socket
import stat
import time
from typing import Dict, Optional

try:
    from card_profile_data import DEFAULT_LOOPBACK_NODES
except ImportError:
    from .card_profile_data import DEFAULT_LOOPBACK_NODES

SOCKET_NAME = "everlive.sock"
PROTO_VERSION = 1
MAX_FRAME = 65536

FRAMEGEN_MODES = ("off", "2x", "3x", "4x", "60to120", "30to60", "30to90", "30to120")

# Legacy/alias spellings accepted from older settings files or scripts.
FRAMEGEN_ALIASES = {
    "2x": "60to120",
    "interp": "60to120",
    "interpolation": "60to120",
    "60": "60to120",
    "adaptive": "30to60",
    "max": "30to60",
    "maxhz": "30to60",
    "30": "30to60",
    "ps5": "30to60",
    "none": "off",
    "native": "off",
}

try:  # The hub always has Qt; keep probe() usable without it.
    from PySide6.QtCore import QObject, QSocketNotifier, Signal
except ImportError:  # pragma: no cover - only for Qt-less tooling
    QObject = None
    QSocketNotifier = None
    Signal = None


def _private_runtime_dir(path: str) -> bool:
    """True when *path* is a real 0700 directory owned by this user."""
    try:
        st = os.lstat(path)
    except OSError:
        return False
    return (
        stat.S_ISDIR(st.st_mode)
        and not stat.S_ISLNK(st.st_mode)
        and st.st_uid == os.geteuid()
        and stat.S_IMODE(st.st_mode) == 0o700
    )


def _require_private_runtime_dir(path: str) -> None:
    if not _private_runtime_dir(path):
        raise PermissionError(
            f"{path} is not a private runtime directory "
            f"(expected owner uid {os.geteuid()}, mode 0700); "
            "remove it or set XDG_RUNTIME_DIR to a safe directory"
        )


def runtime_dir() -> str:
    """Mirror ``everlive_ipc_runtime_dir()`` in libeverlive-core."""
    base = os.environ.get("XDG_RUNTIME_DIR")
    if base:
        _require_private_runtime_dir(base)
        return base

    fallback = f"/run/user/{os.geteuid()}"
    if os.path.lexists(fallback):
        _require_private_runtime_dir(fallback)
        return fallback

    tail = f"/tmp/everlive-{os.geteuid()}"
    if os.path.lexists(tail):
        _require_private_runtime_dir(tail)
    return tail


def socket_path() -> str:
    """Return the socket location the streamer binds.

    Mirrors ``resolve_socket_path()`` in libeverlive-core so both sides always
    agree, including when ``XDG_RUNTIME_DIR`` is unset (systemd-less sessions,
    SSH logins, containers).
    """
    override = os.environ.get("EVERLIVE_SOCKET")
    if override:
        return override
    if os.environ.get("EVERLIVE_CONTROL_SOCKET"):
        return os.environ["EVERLIVE_CONTROL_SOCKET"]

    return os.path.join(runtime_dir(), SOCKET_NAME)


def paused_state(card_id: Optional[str] = None):
    """Describe one of this user's engines that handed the card to another user.

    A paused engine publishes ``everlive.paused`` (or ``everlive.paused.<card_id>``
    when ``card_id`` is given) in the runtime directory (see ``everlive_handoff.h``).
    Returns ``{"pid": int, "holder": str}``, or ``None`` when no engine is paused.
    A marker left behind by a killed process is ignored.
    """
    if card_id:
        if "/" in card_id or card_id in (".", ".."):
            return None
        name = f"everlive.paused.{card_id}"
    else:
        name = "everlive.paused"
    path = os.path.join(runtime_dir(), name)
    fields = {}
    try:
        with open(path, "r", errors="ignore") as f:
            for line in f:
                key, sep, value = line.strip().partition("=")
                if sep:
                    fields[key] = value
        pid = int(fields.get("pid", "0"))
    except (OSError, ValueError):
        return None
    if pid <= 1:
        return None
    try:
        if os.stat(f"/proc/{pid}").st_uid != os.getuid():
            return None
        with open(f"/proc/{pid}/comm", "r") as f:
            comm = f.read().strip()
    except OSError:
        return None
    if not comm.startswith(("gc573_user_stre", "opengc570d-user")):
        return None
    return {"pid": pid, "holder": fields.get("holder") or "another user"}


def call(method: str, params=None, *, path=None, timeout: float = 0.5):
    """Synchronously run one JSON-RPC ``method`` on a streamer's socket.

    ``path`` defaults to :func:`socket_path`; multi-card sessions pass the
    per-card socket instead.  Returns the ``result`` dict, or ``None`` when
    nothing is listening or the reply is unusable.  Never raises.
    """
    path = path or socket_path()
    if not os.path.exists(path):
        return None

    request = {"jsonrpc": "2.0", "id": 1, "method": method}
    if params is not None:
        request["params"] = params

    sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
    sock.settimeout(timeout)
    try:
        sock.connect(path)
        sock.sendall(json.dumps(request, ensure_ascii=False).encode("utf-8") + b"\n")

        buf = b""
        deadline = time.monotonic() + timeout
        while b"\n" not in buf and time.monotonic() < deadline:
            if len(buf) > MAX_FRAME:
                return None
            chunk = sock.recv(4096)
            if not chunk:
                return None
            buf += chunk

        if b"\n" not in buf:
            return None

        message = json.loads(buf.split(b"\n", 1)[0])
        result = message.get("result")
        return result if isinstance(result, dict) else None
    except (OSError, ValueError):
        return None
    finally:
        sock.close()


def probe(timeout: float = 0.25, path=None):
    """Synchronously ask a running streamer who it is.

    Returns the ``hello`` result as a dict, or ``None`` when no streamer is
    listening.  Never raises: a stale socket, a permission error or a malformed
    reply all mean "no usable remote session".
    """
    return call("hello", path=path, timeout=timeout)


def encode_osd_cards_spec(cards) -> str:
    """Serialize detected capture cards into the wire spec string for C OSD."""

    def _clean(val) -> str:
        text = str(val or "").strip()
        for ch in ("|", ";", "\r", "\n", '"', "\\"):
            text = text.replace(ch, " ")
        return " ".join(text.split())

    entries = []
    for card in cards or ():
        if not isinstance(card, dict):
            continue
        cid = _clean(card.get("id"))
        if not cid:
            continue
        short_label = _clean(card.get("short_label")) or cid
        display_name = _clean(card.get("display_name")) or short_label
        bus = _clean(card.get("bus"))
        entries.append(f"{cid}|{short_label}|{display_name}|{bus}")
    return ";".join(entries)


if QSocketNotifier is not None:

    class EverLiveIpcClient(QObject):
        """Non-blocking remote-control client for a running streamer."""

        connectedChanged = Signal(bool)
        helloReceived = Signal(dict)
        statusReceived = Signal(dict)
        eventReceived = Signal(str, dict)
        errorRaised = Signal(str)

        def __init__(self, parent=None):
            super().__init__(parent)
            self._sock = None
            self._read_notifier = None
            self._write_notifier = None
            self._buffer = b""
            self._out = b""
            self._next_id = 1
            self._pending = {}
            self._methods = {}
            self._version = ""
            self._supported = set()

        # -- state -----------------------------------------------------

        @property
        def connected(self) -> bool:
            return self._sock is not None

        @property
        def version(self) -> str:
            return self._version

        def supports(self, method: str) -> bool:
            """True when the attached engine advertised ``method`` in hello."""
            return method in self._supported

        # -- lifecycle -------------------------------------------------

        def try_connect(self) -> bool:
            """Attach to the streamer if one is listening.

            Non-blocking and safe to call repeatedly: it returns ``True`` when
            already connected, ``False`` when no socket exists or the connect
            was refused.
            """
            if self._sock is not None:
                return True

            path = socket_path()
            if not os.path.exists(path):
                return False

            sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
            sock.setblocking(False)
            try:
                sock.connect(path)
            except BlockingIOError:
                pass  # in progress; the read notifier completes it
            except OSError:
                sock.close()
                return False

            self._sock = sock
            self._buffer = b""
            self._out = b""
            self._read_notifier = QSocketNotifier(sock.fileno(), QSocketNotifier.Type.Read, self)
            self._read_notifier.activated.connect(self._on_readable)

            self.connectedChanged.emit(True)
            self.request("hello", callback=self._on_hello)
            return True

        def close(self):
            """Detach and release every notifier.  Idempotent."""
            was_connected = self._sock is not None

            if self._read_notifier is not None:
                self._read_notifier.setEnabled(False)
                self._read_notifier.deleteLater()
                self._read_notifier = None
            if self._write_notifier is not None:
                self._write_notifier.setEnabled(False)
                self._write_notifier.deleteLater()
                self._write_notifier = None

            if self._sock is not None:
                try:
                    self._sock.close()
                except OSError:
                    pass
                self._sock = None

            self._buffer = b""
            self._out = b""
            self._pending.clear()
            self._methods.clear()

            if was_connected:
                self.connectedChanged.emit(False)

        # -- requests --------------------------------------------------

        def request(self, method: str, params=None, callback=None) -> bool:
            """Send a JSON-RPC request and optionally register a reply callback."""
            if self._sock is None:
                return False

            req_id = self._next_id
            self._next_id += 1

            message = {"jsonrpc": "2.0", "id": req_id, "method": method}
            if params is not None:
                message["params"] = params

            self._methods[req_id] = method
            if callback is not None:
                self._pending[req_id] = callback

            return self._send(message)

        def notify(self, method: str, params=None) -> bool:
            """Send a notification (no reply expected)."""
            if self._sock is None:
                return False

            message = {"jsonrpc": "2.0", "method": method}
            if params is not None:
                message["params"] = params
            return self._send(message)

        def request_status(self) -> bool:
            """Ask for a fresh snapshot; the reply arrives via statusReceived."""
            return self.request("status.get")

        def request_ping(self, callback=None) -> bool:
            return self.request("ping", callback=callback)

        # -- mutations (Phase 2) ---------------------------------------

        def set_led(self, r: int, g: int, b: int) -> bool:
            """Set a static RGB colour (0-255 per channel)."""
            return self.request(
                "led.set",
                {
                    "r": max(0, min(255, int(r))),
                    "g": max(0, min(255, int(g))),
                    "b": max(0, min(255, int(b))),
                },
            )

        def set_led_mode(self, mode: str) -> bool:
            """mode: ``static`` | ``wave`` | ``rainbow`` | ``off``."""
            return self.request("led.mode.set", {"mode": str(mode)})

        def set_volume(self, gain: float) -> bool:
            """Linear gain, 0.0 .. 1.5 (1.0 = unity). Applied with a ramp."""
            return self.request("audio.volume.set", {"gain": max(0.0, min(1.5, float(gain)))})

        def set_mute(self, muted: bool) -> bool:
            return self.request("audio.mute.set", {"muted": bool(muted)})

        def set_audio_channels(self, mode: str) -> bool:
            """Set the playback channel layout of a running engine.

            ``mode`` is ``auto`` (follow the HDMI source), ``stereo``,
            ``5.1`` or ``7.1``.  Only the SDL playback device is re-opened;
            the DMA ring, the V4L2 feed and the video pipeline keep running.
            """
            return self.request("audio.channels.set", {"mode": str(mode).strip().lower()})

        def set_osd(self, enabled: bool) -> bool:
            return self.request("osd.set", {"enabled": bool(enabled)})

        def set_osd_position(self, pos: str) -> bool:
            """pos: ``top`` | ``bottom`` (legacy corner names are mapped)."""
            return self.request("osd.position.set", {"pos": str(pos)})

        def set_osd_mode(self, mode: str) -> bool:
            """mode: ``auto`` | ``compact`` | ``card``.

            ``auto`` follows the SDL window's fullscreen state, ``compact``
            forces the stats readout, and ``card`` forces the fullscreen
            identity card even when the engine is embedded in the Hub.
            """
            return self.request("osd.mode.set", {"mode": str(mode).strip().lower()})

        def set_osd_cards(self, cards, active_index: int = 0) -> bool:
            """Push the detected capture card list to the engine Quick Nav OSD."""
            return self.request(
                "osd.cards.set",
                {
                    "cards": encode_osd_cards_spec(cards),
                    "active": int(active_index),
                },
            )

        def set_recording(self, active: bool) -> bool:
            """Mirror the Hub recorder state on the engine OSD."""
            return self.request("record.state", {"active": bool(active)})

        def set_aspect(self, mode: str) -> bool:
            """mode: ``auto`` | ``16:9`` | ``4:3`` | ``stretch``."""
            return self.request("aspect.set", {"mode": str(mode)})

        def set_mode(self, mode: str, parent_winid: Optional[int] = None) -> bool:
            """Switch the running engine between ``gaming`` and ``headless``.

            The engine swaps only its presentation layer: the DMA ring, the
            V4L2 loopback feed and the audio path keep running, so an OBS
            recording is never interrupted.  When ``parent_winid`` is given,
            the engine attaches to that native X11 container window (or pops
            out to a standalone window when ``parent_winid == 0``).
            """
            params = {"mode": str(mode)}
            if parent_winid is not None:
                params["parent_winid"] = int(parent_winid)
            return self.request("mode.set", params)

        def set_mode_async(
            self, mode: str, parent_winid: Optional[int] = None, callback=None
        ) -> bool:
            """Like :meth:`set_mode` but delivers the JSON-RPC reply.

            ``callback`` receives the raw reply dict, so the Hub can offer a
            takeover fallback when an older engine rejects ``mode.set``.
            """
            params = {"mode": str(mode)}
            if parent_winid is not None:
                params["parent_winid"] = int(parent_winid)
            return self.request("mode.set", params, callback)

        def set_v4l2(self, enabled: bool, device: str = DEFAULT_LOOPBACK_NODES[0]) -> bool:
            """Attach or detach the v4l2loopback sink on a running engine.

            The DMA ring, the gaming window and the audio path keep running;
            only the loopback writer is opened or closed.
            """
            params = {"enabled": bool(enabled)}
            if device:
                params["device"] = str(device)
            return self.request("v4l2.set", params)

        def set_hdr(self, enabled: bool, exposure_ev: float = 0.0) -> bool:
            """Enable/disable HDR10/HLG to SDR tonemapping on a running engine.

            ``exposure_ev`` biases the ACES curve, -2.0 .. +2.0 EV.
            """
            return self.request(
                "hdr.set",
                {
                    "mode": "auto" if enabled else "off",
                    "exposure": max(-2.0, min(2.0, float(exposure_ev))),
                },
            )

        def set_scale(self, mode: str) -> bool:
            """Scaling mode: ``fit`` (bilinear) or ``integer`` (nearest).

            Integer scaling picks the largest whole multiple of the source.
            """
            return self.request("scale.set", {"mode": str(mode)})

        def set_framegen(
            self,
            mode: str = "off",
            flow_scale: float = 1.0,
            perf_mode: bool = False,
            low_latency: bool = True,
            multiplier: Optional[int] = None,
            dedup: Optional[bool] = None,
            backend: Optional[str] = None,
        ) -> bool:
            """Toggle lsfg-vk frame generation on a running engine.

            ``mode`` is ``off`` | ``2x`` | ``3x`` | ``4x`` | ``60to120`` |
            ``30to60`` | ``30to90`` | ``30to120``.  ``multiplier`` (2..4) and
            ``dedup`` (bool) can also be supplied explicitly.  ``flow_scale`` is
            0.5 .. 1.0, ``perf_mode`` selects LSFG's performance profile, and
            ``low_latency`` keeps the minimal Vulkan swapchain image count
            (``LSFGVK_PRESERVE_SWAPCHAIN_IMAGE_COUNT=1``).  The change is
            queued lock-free to the render thread and applies mid-game without
            restarting the stream.
            """
            mode = FRAMEGEN_ALIASES.get(str(mode).lower(), str(mode).lower())
            if mode not in FRAMEGEN_MODES:
                mode = "off"
            params: Dict[str, object] = {
                "mode": mode,
                "flow_scale": max(0.5, min(1.0, float(flow_scale))),
                "perf_mode": bool(perf_mode),
                "low_latency": bool(low_latency),
            }
            if multiplier is not None:
                params["multiplier"] = max(2, min(4, int(multiplier)))
            if dedup is not None:
                params["dedup"] = bool(dedup)
            if backend is not None:
                params["backend"] = "native" if str(backend).lower() == "native" else "lsfg"
            return self.request("framegen.set", params)

        # -- wire ------------------------------------------------------

        def _send(self, message) -> bool:
            if self._sock is None:
                return False
            try:
                payload = json.dumps(message, ensure_ascii=False, separators=(",", ":")).encode(
                    "utf-8"
                )
            except (TypeError, ValueError):
                return False

            self._out += payload + b"\n"
            return self._flush()

        def _flush(self) -> bool:
            if self._sock is None:
                return False

            while self._out:
                try:
                    sent = self._sock.send(self._out)
                except BlockingIOError:
                    self._want_write(True)
                    return True
                except OSError:
                    self.close()
                    return False

                if sent <= 0:
                    self.close()
                    return False
                self._out = self._out[sent:]

            self._want_write(False)
            return True

        def _want_write(self, enable: bool):
            if self._sock is None:
                return
            if enable and self._write_notifier is None:
                self._write_notifier = QSocketNotifier(
                    self._sock.fileno(), QSocketNotifier.Type.Write, self
                )
                self._write_notifier.activated.connect(self._on_writable)
            elif not enable and self._write_notifier is not None:
                self._write_notifier.setEnabled(False)
                self._write_notifier.deleteLater()
                self._write_notifier = None

        def _on_writable(self):
            self._flush()

        def _on_readable(self):
            if self._sock is None:
                return

            while True:
                try:
                    chunk = self._sock.recv(65536)
                except BlockingIOError:
                    break
                except OSError:
                    self.close()
                    return

                if not chunk:
                    self.close()
                    return

                self._buffer += chunk
                if len(self._buffer) > MAX_FRAME * 4:
                    self.errorRaised.emit("Reply stream exceeded the frame limit")
                    self.close()
                    return

            while b"\n" in self._buffer:
                line, self._buffer = self._buffer.split(b"\n", 1)
                if not line:
                    continue
                self._dispatch(line)
                if self._sock is None:
                    return

        def _dispatch(self, raw: bytes):
            try:
                message = json.loads(raw)
            except ValueError:
                self.errorRaised.emit("Malformed reply from the streamer")
                return

            if not isinstance(message, dict):
                return

            if "method" in message:  # server-initiated event
                params = message.get("params")
                self.eventReceived.emit(
                    str(message["method"]), params if isinstance(params, dict) else {}
                )
                return

            req_id = message.get("id")
            method = self._methods.pop(req_id, None)

            error = message.get("error")
            if isinstance(error, dict):
                self.errorRaised.emit(
                    f"{error.get('message', 'request failed')} ({error.get('code', 0)})"
                )

            result = message.get("result")
            if method == "status.get" and isinstance(result, dict):
                self.statusReceived.emit(result)

            callback = self._pending.pop(req_id, None)
            if callback is not None:
                callback(message)

        def _on_hello(self, message):
            result = message.get("result")
            if isinstance(result, dict):
                self._version = str(result.get("version", ""))
                methods = result.get("methods")
                if isinstance(methods, list):
                    self._supported = {str(m) for m in methods}
                self.helloReceived.emit(result)

else:  # pragma: no cover - PySide6 is a hard dependency of the hub

    class EverLiveIpcClient:  # type: ignore[no-redef]
        """Placeholder that fails loudly when Qt is missing."""

        def __init__(self, *args, **kwargs):
            raise RuntimeError("EverLiveIpcClient requires PySide6 (install python3-pyside6)")
