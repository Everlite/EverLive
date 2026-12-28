#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-2.0-only
"""Capture engine process controller and signal/IPC wrapper."""

import json
import os
import re
import signal
import socket
import subprocess  # nosec B404
import time
from collections import deque
from pathlib import Path
from typing import Dict, Optional, Tuple

from viewer_settings import (
    _ev,
    ASPECT_KEYS,
    CONFIG_DIR,
    MODEL_GC570D,
    MODEL_GC573,
    MODEL_HWSUHD,
    MODEL_NAMES,
    _estimate_uvc_game_fps,
    _gc553g2_control,
    detect_gc573_driver,
    load_settings,
    save_settings,
    userd_bin,
)
from viewer_audio import (
    find_gc573_adev,
    find_gc573_vdev,
    find_pipewire_source_node,
    trigger_hpd_pulse,
)
from viewer_engine_launch import _GameStreamerLaunchMixin


class GameStreamer(_GameStreamerLaunchMixin):
    """Manages low-latency video and audio child processes."""

    def __init__(
        self,
        vdev: Optional[str] = None,
        adev: Optional[str] = None,
        force_mpv: bool = False,
        card: Optional[Dict[str, Optional[str]]] = None,
    ):  # nosec B110
        # ``card`` comes from detect_capture_cards() when the Hub's card
        # selector switches cards; otherwise the usual selection applies.
        self.hw_info = dict(card) if card else _ev("detect_gc573_driver", detect_gc573_driver)()
        self.mode = self.hw_info.get("mode", "unknown")
        self.model = self.hw_info.get("model", MODEL_GC573)
        self.duo_mode = self.model == MODEL_GC570D
        self.model_label = MODEL_NAMES.get(self.model, MODEL_NAMES[MODEL_GC573])
        self.vfio_mode = self.mode == "vfio"
        self.kernel_mode = self.mode == "kernel"
        self.uvc_mode = self.mode == "uvc"
        # nosec B607 B603
        if self.vfio_mode:
            # VFIO intentionally has no V4L2 node and no ALSA card.  Never
            # probe them, or the GUI would report misleading warnings.
            self.vdev = vdev or ""
            self.adev = adev or ""
            self.pw_node = None
        elif self.uvc_mode:
            self._uvc_video_override = vdev
            self._uvc_audio_override = adev  # nosec B110
            self.uvc_presets = {}
            self._refresh_uvc_devices()
        else:
            self.vdev = vdev if vdev is not None else find_gc573_vdev()
            self.adev = adev if adev is not None else find_gc573_adev()  # nosec B607 B603
            self.pw_node = _ev("find_pipewire_source_node", find_pipewire_source_node)()

        self.force_mpv = bool(force_mpv) and not self.vfio_mode
        self.mpv_proc: Optional[subprocess.Popen] = None
        self._mpv_runtime = None
        self.embedded = False
        self.uvc_framegen = False  # nosec B110
        self.uvc_framegen_notice = ""
        self.uvc_framegen_deadline = 0.0
        self._uvc_frame_differences = deque(maxlen=120)
        self.arecord_proc: Optional[subprocess.Popen] = None
        self.pwplay_proc: Optional[subprocess.Popen] = None
        self.is_running = False
        self.last_error: str = ""

        # Userspace VFIO engine status cache.  The streamer writes a
        # line-buffered log which is parsed below; the last signal is also
        # persisted so standby can show it without touching the hardware.
        if self.duo_mode:
            self.streamer_bin = userd_bin("opengc570d-userd", self.model)
            self.userd_bin = self.streamer_bin  # nosec B607 B603
            self.probe_bin = ""
            self.ctl_bin = userd_bin("gc570d-ctl", self.model)
        elif self.model == MODEL_HWSUHD:
            self.streamer_bin = userd_bin("hws_user_streamer", self.model)
            self.userd_bin = self.streamer_bin
            self.probe_bin = ""
            self.ctl_bin = ""
        else:
            self.streamer_bin = userd_bin("gc573_user_streamer", self.model)
            self.userd_bin = userd_bin("everlive_userd", self.model)
            self.probe_bin = userd_bin("gc573_user_probe", self.model)
            self.ctl_bin = ""
        self._vfio_log_path = os.path.join(CONFIG_DIR, "streamer.log")
        self._vfio_log_pos = 0
        self._vfio_live = False
        self._vfio_saw_output = False
        self._duo_no_signal = False
        self._stopped_duo_service = False
        self._pending_hub_actions = []
        # Last audio state parsed from the streamer log; shown in the capsule.
        self._vfio_audio = {"state": "unknown", "detail": "", "kind": ""}
        self._vfio_metrics = {
            "fps": 0.0,
            "frames": 0,
            "drops": 0,
            "latency_ms": 0.0,
            "out_w": 0,
            "out_h": 0,
            "pclk_khz": 0,  # nosec B110
            "audio_underruns": 0,
            "audio_sdl_bytes": 0,
        }
        saved_cfg = load_settings()  # nosec B607 B603
        saved_aspect = saved_cfg.get("aspect_ratio", "auto")
        self.aspect = saved_aspect if saved_aspect in ASPECT_KEYS else "auto"
        self.headless = False
        self.v4l2_device: Optional[str] = None
        self.v4l2_device_2: Optional[str] = None
        self.duo_input = 0
        saved_signal = saved_cfg.get("last_signal")
        self._vfio_signal = saved_signal if isinstance(saved_signal, dict) else None

    def _update_vfio_signal(
        self,
        width: int,
        height: int,  # nosec B110
        scan: str,
        rate_hz: int,
        rate_frac: int,
        chroma: Optional[str] = None,
    ):
        resolution = f"{width}x{height}{scan}"
        framerate = f"{rate_hz}.{rate_frac:02d} FPS"
        previous = self._vfio_signal or {}
        if chroma is None:
            chroma = previous.get("chroma", "")

        info = {
            "locked": True,
            "resolution": resolution,
            "framerate": framerate,
            "chroma": chroma,
            "hdr": previous.get("hdr", ""),
        }  # nosec B607 B603
        self._vfio_signal = info
        self._vfio_live = not getattr(self, "_duo_no_signal", False)

        if (
            previous.get("resolution") != resolution
            or previous.get("framerate") != framerate
            or previous.get("chroma") != chroma
        ):
            save_settings(
                {
                    "last_signal": {
                        "resolution": resolution,
                        "framerate": framerate,
                        "chroma": chroma,
                        "hdr": info["hdr"],  # nosec B603
                    }
                }
            )

    @staticmethod
    def _friendly_chroma(raw: str) -> str:
        raw = (raw or "").strip()
        return {
            "RGB": "RGB 4:4:4",
            "YCbCr 4:2:2": "YUV 4:2:2",
            "YCbCr 4:4:4": "YUV 4:4:4",
            "YCbCr 4:2:0": "YUV 4:2:0",
        }.get(raw, raw)

    def _parse_streamer_line(self, line: str):
        if not line:
            return
        self._vfio_saw_output = True

        if "[HUB] TOGGLE_FULLSCREEN" in line:
            self._pending_hub_actions.append("toggle_fullscreen")
            return
        if "[HUB] TOGGLE_RECORD" in line:
            self._pending_hub_actions.append("toggle_record")
            return
        if "[HUB] EXIT_FULLSCREEN" in line:
            self._pending_hub_actions.append("exit_fullscreen")
            return
        m_hub_card = re.search(r"\[HUB\] SWITCH_CARD (\S+)", line)
        if m_hub_card:
            self._pending_hub_actions.append(("switch_card", m_hub_card.group(1)))
            return
        m_hub_fg = re.search(r"\[HUB\] FG_MULT (\d+)", line)
        if m_hub_fg:
            self._pending_hub_actions.append(("fg_mult", m_hub_fg.group(1)))
            return

        # [VIDEO] Capturing 2560x1440p @ 120.00 Hz (VIP 120 Hz, RGB, pclk 483000 kHz) -> ...
        m = re.search(
            r"\[VIDEO\] Capturing (\d+)x(\d+)([ip]) @ (\d+)\.(\d+) Hz "
            r"\([^,]+, ([^,]+), pclk\s*(\d+)?",
            line,
        )
        if m:
            if m.group(7):
                self._vfio_metrics["pclk_khz"] = int(m.group(7))
            self._update_vfio_signal(
                int(m.group(1)),
                int(m.group(2)),
                m.group(3),
                int(m.group(4)),
                int(m.group(5)),
                self._friendly_chroma(m.group(6)),
            )
            return

        # [STREAM] 2560x1440p @ 120.00 Hz -> 2560x1440 | FPS: 120.0 | Frames: ...
        m = re.search(
            r"\[STREAM\] (\d+)x(\d+)([ip]) @ (\d+)\.(\d+) Hz -> "
            r"(\d+)x(\d+) \| FPS: ([0-9.]+)",
            line,
        )
        if m:
            fps = float(m.group(8))
            if fps > 0.5:
                self._duo_no_signal = False
            self._vfio_metrics["out_w"] = int(m.group(6))
            self._vfio_metrics["out_h"] = int(m.group(7))
            self._vfio_metrics["fps"] = fps
            m_fr = re.search(r"Frames:\s*(\d+)", line)
            if m_fr:
                self._vfio_metrics["frames"] = int(m_fr.group(1))
            m_dr = re.search(r"preview drops:\s*(\d+)", line)
            if m_dr:
                self._vfio_metrics["drops"] = int(m_dr.group(1))
            m_age = re.search(r"age\s*([0-9.]+)\s*ms", line)
            if m_age:
                self._vfio_metrics["latency_ms"] = float(m_age.group(1))
            self._update_vfio_signal(
                int(m.group(1)), int(m.group(2)), m.group(3), int(m.group(4)), int(m.group(5))
            )
            return

        # Audio diagnostics; keep the last state for the status capsule and
        # the Audio Format label.
        m = re.search(r"\[AUDIO\] Decoding (.+?) -> Stereo", line)
        if m:
            self._vfio_audio = {
                "state": "on",
                "detail": f"{m.group(1).strip()} -> Stereo",
                "kind": "bitstream",
            }
            return
        m = re.search(r"\[AUDIO\] Bitstream detected: (.+)", line)
        if m:
            # Streamer appends ", muted)" while it cannot decode the burst
            # (Phase 1 guard) and omits it once decoding is active.
            detail = m.group(1).strip()
            state = "detecting"
            if detail.endswith(", muted)"):
                detail = detail[: -len(", muted)")] + ") (Muted)"
                state = "muted"
            self._vfio_audio = {"state": state, "detail": detail, "kind": "bitstream"}
            return
        m = re.search(r"\[AUDIO\] (.+?) \(muted\)", line)
        if m:
            self._vfio_audio = {
                "state": "muted",
                "detail": f"{m.group(1).strip()} (Muted)",
                "kind": "bitstream",
            }
            return
        m = re.search(r"SDL audio: opened (\d+) Hz, (\d+) ch.*?, (\d+)-bit", line)
        if m:
            self._vfio_audio = {
                "state": "on",
                "detail": f"{m.group(1)} Hz {m.group(2)} ch",
                "kind": "lpcm",
            }
            return
        m = re.search(r"SDL audio: playing (\d+) Hz, 2 ch, (\d+)-bit via (\S+)", line)
        if m:
            self._vfio_audio = {"state": "on", "detail": f"{m.group(1)} Hz 2 ch", "kind": "lpcm"}
            return
        m = re.search(r"\[AUDIO\] (\d+) Hz (\d+) ch (\d+)-bit", line)
        if m:
            self._vfio_audio = {
                "state": "on",
                "detail": f"{m.group(1)} Hz {m.group(2)} ch",
                "kind": "lpcm",
            }
            self._vfio_metrics["audio_rate"] = int(m.group(1))
            self._vfio_metrics["audio_ch"] = int(m.group(2))
            self._vfio_metrics["audio_bits"] = int(m.group(3))
            m_ur = re.search(r"underruns\s*(\d+)", line)
            if m_ur:
                self._vfio_metrics["audio_underruns"] = int(m_ur.group(1))
            m_sdl = re.search(r"SDL\s*(\d+)\s*B", line)
            if m_sdl:
                self._vfio_metrics["audio_sdl_bytes"] = int(m_sdl.group(1))
            return
        if "SDL audio unavailable" in line or "dummy driver" in line:
            self._vfio_audio = {"state": "unavailable", "detail": "", "kind": ""}
            return
        if "receiver reports no playable stream" in line:
            self._vfio_audio = {"state": "absent", "detail": "", "kind": ""}
            return
        if "format not playable" in line:
            self._vfio_audio = {"state": "unsupported", "detail": "", "kind": ""}
            return
        if "HDMI audio DMA start failed" in line:
            self._vfio_audio = {"state": "error", "detail": "", "kind": ""}
            return

        if (
            "HDMI signal lost" in line
            or "Signal vanished" in line
            or "Waiting for HDMI signal" in line
        ):
            self._vfio_live = False
            return
        if "EVERLIVE DUO" in line and "no signal" in line.lower():
            self._duo_no_signal = True
            self._vfio_live = False

    def _read_vfio_log(self):
        if not self._vfio_log_path:
            return
        try:  # nosec B603
            with open(self._vfio_log_path, "r", errors="ignore") as f:
                f.seek(0, os.SEEK_END)
                size = f.tell()
                if self._vfio_log_pos > size:
                    self._vfio_log_pos = 0
                f.seek(self._vfio_log_pos)
                for line in f:
                    self._parse_streamer_line(line.strip())
                self._vfio_log_pos = f.tell()
        except OSError:
            pass

    def get_vfio_signal_info(self) -> Dict[str, object]:
        """Signal snapshot for the userspace engine, without V4L2/ALSA."""
        self._read_vfio_log()
        sig = self._vfio_signal or {}
        live = bool(self.is_running and self._vfio_live and sig.get("resolution"))
        has_cache = bool(sig.get("resolution") and sig.get("resolution") != "No Signal")

        return {
            "locked": live,
            "resolution": sig.get("resolution", "No Signal"),
            "framerate": sig.get("framerate", ""),
            "chroma": sig.get("chroma", ""),
            "hdr": sig.get("hdr", ""),
            "cached": (not live) and has_cache,
            "starting": bool(self.is_running and not live and not self._vfio_saw_output),
            "engine": "vfio",
        }

    def audio_state(self) -> Dict[str, str]:
        """Audio state parsed from the userspace streamer log."""
        return dict(self._vfio_audio)

    def audio_format_label(self) -> str:
        """Human-readable HDMI audio format for the hub status row."""
        state = self._vfio_audio.get("state", "unknown")
        detail = (self._vfio_audio.get("detail") or "").strip()
        kind = self._vfio_audio.get("kind", "")

        if state == "detecting" and detail:
            return f"{detail} (detecting)"
        if state in ("unknown", "absent", "unavailable", "unsupported", "error"):
            return "No Audio"
        if kind == "bitstream" or "-> Stereo" in detail or "Muted" in detail:
            return detail or "Bitstream"

        m = re.search(r"(\d+) Hz (\d+) ch", detail)
        if m:
            khz = int(m.group(1)) / 1000.0
            channels = int(m.group(2))
            channel_label = {
                1: "Mono",
                2: "Stereo",
                6: "5.1",
                8: "7.1",
            }.get(channels, f"{channels} ch")
            return f"L-PCM {khz:g}kHz ({channel_label})"
        return "No Audio"

    def _refresh_uvc_devices(self):
        port = self.hw_info.get("usb_port")
        device = Path("/sys/bus/usb/devices") / port if port else None
        self.vdev = self._uvc_video_override or ""
        self.adev = self._uvc_audio_override or "none"
        self.pw_node = None
        if device is None or not device.exists():
            return
        if not self._uvc_video_override:
            self.vdev = _gc553g2_control.find_gc553g2_video_node(device) or ""
        if self._uvc_audio_override is None:
            usb_path = device.resolve()
            for card in Path("/sys/class/sound").glob("card[0-9]*"):
                if usb_path in card.resolve().parents:
                    card_number = int(card.name[4:])
                    self.adev = f"hw:{card_number},0"
                    self.pw_node = _ev("find_pipewire_source_node", find_pipewire_source_node)(
                        card_number
                    )
                    break

    def _uvc_playback_info(self) -> Dict[str, object]:
        audio_live = self.pwplay_proc is not None and self.pwplay_proc.poll() is None
        info = {
            "locked": False,
            "resolution": "",
            "framerate": "",
            "audio": "Stereo LPCM" if audio_live else "No Audio",
        }
        runtime = self._mpv_runtime
        if runtime is None:
            return info

        # Read the player state without reopening the card or interrupting UVC.
        commands = (
            {"command": ["get_property", "video-out-params"], "request_id": 1},
            {"command": ["get_property", "container-fps"], "request_id": 2},
            {"command": ["get_property", "estimated-vf-fps"], "request_id": 3},
            {"command": ["get_property", "frame-drop-count"], "request_id": 4},
            {"command": ["get_property", "vo-passes"], "request_id": 5},
            {"command": ["get_property", "fullscreen"], "request_id": 6},
        )
        replies = {}
        try:
            with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as client:
                client.settimeout(0.025)
                client.connect(os.path.join(runtime.name, "mpv.sock"))
                client.sendall("".join(json.dumps(cmd) + "\n" for cmd in commands).encode())
                with client.makefile("rb") as stream:
                    while len(replies) < len(commands):
                        line = stream.readline(65536)
                        if not line:
                            break
                        reply = json.loads(line)
                        if reply.get("request_id") in range(1, len(commands) + 1):
                            replies[reply["request_id"]] = reply.get("data")
        except (OSError, ValueError):
            pass
        video = replies.get(1)
        if isinstance(video, dict) and video.get("w") and video.get("h"):
            fps = replies.get(2)
            capture_fps = fps if isinstance(fps, (int, float)) and fps > 0 else None
            info.update(
                locked=True,
                resolution=f"{video['w']}x{video['h']}",
                framerate=(
                    f"{capture_fps:.2f}".rstrip("0").rstrip(".") + " FPS" if capture_fps else ""
                ),
                capture_fps=capture_fps,
                fullscreen=replies.get(6) is True,
                pixel_format=video.get("pixelformat"),
                color_matrix=video.get("colormatrix"),
            )
            filter_fps = replies.get(3)
            if isinstance(filter_fps, (float, int)) and filter_fps > 0:
                info["filter_fps"] = filter_fps
            if isinstance(replies.get(4), int):
                info["vo_drops"] = replies[4]
            passes = replies.get(5)
            if isinstance(passes, dict):
                render_ns = [
                    p["last"]
                    for p in passes.get("fresh", [])
                    if isinstance(p.get("last"), int) and p["last"] > 0
                ]
                if render_ns:
                    info["render_ms"] = sum(render_ns) / 1_000_000
            info["game_fps_estimate"] = _estimate_uvc_game_fps(
                tuple(self._uvc_frame_differences.copy()), capture_fps
            )
        return info

    def show_uvc_fullscreen_stats(self, text: str):
        if not self.uvc_mode or self._mpv_runtime is None:
            return
        command = {"command": ["show-text", text, 1200, 1]}
        try:
            with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as client:
                client.settimeout(0.025)
                client.connect(os.path.join(self._mpv_runtime.name, "mpv.sock"))
                client.sendall((json.dumps(command) + "\n").encode())
        except OSError:
            pass

    def get_signal_info(self) -> Dict[str, object]:
        """Queries current signal status via v4l2-ctl (kernel mode) or cache."""
        if self.vfio_mode:
            return self.get_vfio_signal_info()
        if self.uvc_mode:
            return self._uvc_playback_info()

        info = {
            "locked": False,
            "resolution": "No Signal",
            "framerate": "",
            "pixelformat": "",
            "audio": "8 Channels @ 48 kHz",
        }
        if not os.path.exists(self.vdev):
            info["resolution"] = f"{self.vdev} not found"
            return info

        try:
            out = subprocess.check_output(
                ["v4l2-ctl", "-d", self.vdev, "--query-dv-timings"],
                stderr=subprocess.DEVNULL,
                timeout=1.0,
            ).decode()

            w_m = re.search(r"Active width:\s*(\d+)", out)
            h_m = re.search(r"Active height:\s*(\d+)", out)
            clk_m = re.search(r"Pixelclock:\s*(\d+)", out)
            tot_w = re.search(r"Total width:\s*(\d+)", out)
            tot_h = re.search(r"Total height:\s*(\d+)", out)
            il_m = re.search(r"interlaced", out, re.IGNORECASE)
            scan = "i" if il_m else "p"

            if w_m and h_m:
                w, h = int(w_m.group(1)), int(h_m.group(1))
                fps_str = "60 FPS"
                if clk_m and tot_w and tot_h:
                    clk = int(clk_m.group(1))
                    tw = int(tot_w.group(1))
                    th = int(tot_h.group(1))
                    if tw > 0 and th > 0:
                        fps_calc = clk / (tw * th)
                        if scan == "i":
                            fps_calc *= 2.0
                        if abs(fps_calc - round(fps_calc)) < 0.01:
                            fps_str = f"{int(round(fps_calc))} FPS"
                        else:
                            fps_str = f"{fps_calc:.2f} FPS"
                disp_w = 720 if (w == 1440 and (h == 480 or h == 576)) else w
                info["locked"] = True
                info["resolution"] = f"{disp_w}x{h}{scan}"
                info["framerate"] = fps_str
                info["chroma"] = self.chroma_label()
                info["hdr"] = self.hdr_label() or "SDR"
        except Exception:
            info["locked"] = False
            info["resolution"] = "No Signal"
            info["framerate"] = ""
            info["chroma"] = ""
            info["hdr"] = ""

        return info

    def chroma_label(self) -> str:
        """Reads active driver pixel format and returns friendly chroma description."""
        if self.vfio_mode:
            return (self._vfio_signal or {}).get("chroma", "")
        if not self.vdev or not os.path.exists(self.vdev):
            return ""
        try:
            out = subprocess.check_output(
                ["v4l2-ctl", "-d", self.vdev, "--get-fmt-video"],
                stderr=subprocess.DEVNULL,
                timeout=0.8,
            ).decode()
            if "BGR3" in out or "RGB4" in out:
                return "RGB 4:4:4"
            if "NV12" in out:
                return "YUV 4:2:0"  # nosec B603
            if "P010" in out:
                return "P010 4:2:0"
            if "YUYV" in out:
                return "YUV 4:2:2"
        except Exception:
            pass
        return "YUV 4:2:2"

    def hdr_label(self, fallback: bool = True) -> str:
        """SDR, HDR10 or HLG from the driver's cached metadata. No HDMI I2C."""
        if self.vfio_mode:
            return (self._vfio_signal or {}).get("hdr", "")
        if not self.vdev or not os.path.exists(self.vdev):
            return ""
        try:
            out = subprocess.check_output(
                ["v4l2-ctl", "-d", self.vdev, "-C", "hdr_mode"],
                stderr=subprocess.DEVNULL,
                timeout=0.8,
            ).decode()
            for line in out.splitlines():
                if "hdr_mode" in line and ":" in line:
                    val = int(line.split(":")[-1].strip())
                    return {0: "SDR", 1: "HDR10", 2: "HDR10", 3: "HLG"}.get(val, "SDR")
        except Exception:
            pass
        if not fallback:
            return ""
        try:
            fmt_out = subprocess.check_output(
                ["v4l2-ctl", "-d", self.vdev, "--get-fmt-video"],
                stderr=subprocess.DEVNULL,
                timeout=0.8,
            ).decode()
            if "SMPTE 2084" in fmt_out or "P010" in fmt_out:
                return "HDR10"
        except Exception:
            pass
        return ""

    def get_active_format(self) -> Tuple[Optional[str], Optional[str]]:
        """Reads active driver streaming resolution and framerate without touching HDMI I2C."""
        if self.vfio_mode:
            info = self.get_vfio_signal_info()
            if not info.get("locked"):
                return None, None
            return info.get("resolution"), info.get("framerate")
        if not self.vdev or not os.path.exists(self.vdev):
            return None, None
        try:
            out = subprocess.check_output(
                ["v4l2-ctl", "-d", self.vdev, "--get-dv-timings"],
                stderr=subprocess.DEVNULL,
                timeout=0.5,
            ).decode()
            w_m = re.search(r"Active width:\s*(\d+)", out)
            h_m = re.search(r"Active height:\s*(\d+)", out)
            clk_m = re.search(r"Pixelclock:\s*(\d+)", out)
            tot_w = re.search(r"Total width:\s*(\d+)", out)
            tot_h = re.search(r"Total height:\s*(\d+)", out)
            il_m = re.search(r"interlaced", out, re.IGNORECASE)
            scan = "i" if il_m else "p"
            if w_m and h_m:
                w, h = int(w_m.group(1)), int(h_m.group(1))
                fps_str = None
                if clk_m and tot_w and tot_h:
                    clk = int(clk_m.group(1))
                    tw = int(tot_w.group(1))
                    th = int(tot_h.group(1))
                    if tw > 0 and th > 0:
                        fps_calc = clk / (tw * th)
                        if scan == "i":
                            fps_calc *= 2.0
                        if abs(fps_calc - round(fps_calc)) < 0.01:
                            fps_str = f"{int(round(fps_calc))} FPS"
                        else:
                            fps_str = f"{fps_calc:.2f} FPS"
                disp_w = 720 if (w == 1440 and (h == 480 or h == 576)) else w
                return f"{disp_w}x{h}{scan}", fps_str
        except Exception:
            pass

        try:
            out = subprocess.check_output(
                ["v4l2-ctl", "-d", self.vdev, "--get-fmt-video"],
                stderr=subprocess.DEVNULL,
                timeout=0.5,
            ).decode()
            m = re.search(r"Width/Height\s*:\s*(\d+)/(\d+)", out)
            il_m = re.search(r"Field\s*:\s*(Interlaced|Alternate|Top|Bottom)", out, re.IGNORECASE)
            scan = "i" if il_m else "p"
            if m:
                w, h = int(m.group(1)), int(m.group(2))
                disp_w = 720 if (w == 1440 and (h == 480 or h == 576)) else w
                if w > 0 and h > 0:
                    return f"{disp_w}x{h}{scan}", None
        except Exception:
            pass
        return None, None

    def get_active_resolution(self) -> Optional[str]:
        res, _ = self.get_active_format()
        return res

    def resync(self) -> bool:
        """Forces hardware HDMI HPD re-sync (kernel mode only)."""
        if self.vfio_mode:
            # The userspace engine handles hot-switching automatically.
            return False
        trigger_hpd_pulse()
        time.sleep(0.35)
        if not os.path.exists(self.vdev):
            return False
        try:
            subprocess.run(
                ["v4l2-ctl", "-d", self.vdev, "--set-dv-bt-timings", "query"],
                stdout=subprocess.DEVNULL,
                stderr=subprocess.DEVNULL,
                timeout=2.0,
            )
            return True
        except Exception:
            return False

    def ctl(self, *args: str) -> Optional[str]:
        """Run gc570d-ctl and return its output (None when unavailable)."""
        if not self.ctl_bin or not os.access(self.ctl_bin, os.X_OK):
            return None
        try:
            return subprocess.check_output(
                [self.ctl_bin, *args], text=True, stderr=subprocess.DEVNULL, timeout=2.0
            )
        except Exception:
            return None

    # nosec B603
    def _duo_ipc(self):
        """Return the attached control client, or None when unavailable."""
        ipc = getattr(self, "ipc", None)
        if ipc is not None and getattr(ipc, "connected", False):
            return ipc
        return None

    def set_duo_input(self, port: int) -> bool:
        """Select HDMI 1 (0) or HDMI 2 (1) on the Live Gamer DUO."""
        port = 1 if int(port) else 0
        self.duo_input = port
        save_settings({"duo_input": port})
        if not self.duo_mode:
            return False
        ipc = self._duo_ipc()  # nosec B607 B603
        if ipc is not None:
            return ipc.request("input.set", {"port": port + 1})
        if not self.is_running:
            return True
        return self.ctl("input", str(port + 1)) is not None

    def apply_duo_led(self, mode: int) -> bool:
        """Map an EverLive LED mode to the GC570D effect interface."""  # nosec B110
        mode = int(mode)
        if mode == 0:
            effect = "off"
        elif mode == 8:
            effect = "colorful"
        elif mode == 9:
            effect = "breathing"
        else:
            effect = "static"
        ipc = self._duo_ipc()
        if ipc is not None:
            return ipc.request("led.mode.set", {"mode": effect})
        return self.ctl("led", effect) is not None

    def duo_hotplug(self, port: int = 0) -> bool:
        """Pulse HPD on IT68051 (HDMI 1) or IT6802 (HDMI 2)."""
        node = "it68051_hpd" if int(port) == 0 else "it6802_hpd"
        ipc = self._duo_ipc()
        if ipc is not None:
            return ipc.request("hotplug", {"port": 1 if int(port) == 0 else 2})
        return self.ctl("action", node, "1") is not None

    def duo_edid_policy(self, bridge: bool) -> bool:
        """Select internal bridge EDID (True) or downstream copy (False)."""
        node = "splitter_windows_bridge_edid" if bridge else "splitter_windows_edid_copy"
        ipc = self._duo_ipc()
        if ipc is not None:
            return ipc.request("edid.set", {"profile": "default" if bridge else "copy"})
        return self.ctl("action", node, "1") is not None

    # nosec B603

    def stop(self):
        self.is_running = False
        if self.vfio_mode:
            self._read_vfio_log()
            self._vfio_live = False
            self._duo_no_signal = False
        if self.mpv_proc:
            try:
                pgid = os.getpgid(self.mpv_proc.pid)
                os.killpg(pgid, signal.SIGTERM)
            except Exception:
                try:
                    self.mpv_proc.terminate()
                except Exception:
                    pass
            try:
                # The userspace streamer performs the LED handoff and DMA
                # teardown on SIGTERM; give it a little more time.
                self.mpv_proc.wait(timeout=5.0 if self.vfio_mode else 1.0)
            except Exception:
                try:
                    pgid = os.getpgid(self.mpv_proc.pid)
                    os.killpg(pgid, signal.SIGKILL)
                except Exception:
                    try:
                        self.mpv_proc.kill()
                    except Exception:
                        pass
            self.mpv_proc = None

        if self.pwplay_proc:
            try:
                pgid = os.getpgid(self.pwplay_proc.pid)
                os.killpg(pgid, signal.SIGTERM)
            except Exception:
                try:
                    self.pwplay_proc.terminate()
                except Exception:
                    pass
            try:
                self.pwplay_proc.wait(timeout=0.5)
            except Exception:
                try:
                    pgid = os.getpgid(self.pwplay_proc.pid)
                    os.killpg(pgid, signal.SIGKILL)
                except Exception:
                    try:
                        self.pwplay_proc.kill()
                    except Exception:
                        pass
            self.pwplay_proc = None

        if self.arecord_proc:
            try:
                pgid = os.getpgid(self.arecord_proc.pid)
                os.killpg(pgid, signal.SIGTERM)
            except Exception:
                try:
                    self.arecord_proc.terminate()
                except Exception:
                    pass
            try:
                self.arecord_proc.wait(timeout=0.5)
            except Exception:
                try:
                    pgid = os.getpgid(self.arecord_proc.pid)
                    os.killpg(pgid, signal.SIGKILL)
                except Exception:
                    try:
                        self.arecord_proc.kill()
                    except Exception:
                        pass
            self.arecord_proc = None

        if self._mpv_runtime is not None:
            self._mpv_runtime.cleanup()
            self._mpv_runtime = None
        self.embedded = False
        self.uvc_framegen = False
        self.uvc_framegen_deadline = 0.0
        self.headless = False
        self.v4l2_device = None
        self.v4l2_device_2 = None

    def poll(self) -> bool:
        """Returns True while the stream process is still alive."""  # nosec B110
        if self.mpv_proc:
            if self.vfio_mode:
                self._read_vfio_log()
            if self.mpv_proc.poll() is not None:
                if self.vfio_mode:
                    self._read_vfio_log()
                self.stop()
                return False
            return True
        return False
