#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-2.0-only
"""Process launch mixin for GameStreamer (VFIO, DUO, HWS, and UVC)."""

import os
import shutil
import subprocess  # nosec B404
import tempfile
import threading
import time
from collections import deque
from typing import Optional

from viewer_settings import (
    EDID_PROFILE_KEYS,
    AUDIO_CHANNEL_KEYS,
    ASPECT_KEYS,
    CONFIG_DIR,
    FRAMEGEN_ALIASES,
    FRAMEGEN_KEYS,
    MODEL_HWSUHD,
    SCALE_MODES,
    V4L2_DUO_SECOND_DEVICE,
    _ev,
    _proc_running,
    _raise_memlock_limit,
    _read_uvc_frame_differences,
    _stop_duo_service,
    _stop_vfio_daemon,
    _vfio_streamer_running,
    card_profile,
    load_settings,
    normalize_osd_position,
    prepare_native_fg_env,
    probe_lsfg_vk,
    probe_native_fg,
    userd_dir,
)
from viewer_audio import PRESETS, led_hex_for_mode


class _GameStreamerLaunchMixin:
    """Engine launch methods mixed into GameStreamer."""

    def _start_vfio_duo(
        self,
        fullscreen: bool,
        vsync: bool,
        streamer_mode: bool,
        v4l2_device: Optional[str],
        headless: bool,
        aspect: Optional[str],
        osd: bool,
        osd_pos: str,
        scale: str,
        volume: float,
        framegen: str = "off",
        fg_multiplier: int = 2,
        fg_backend: str = "lsfg",
        fg_dedup: bool = False,
        fg_flow_scale: float = 1.0,
        fg_perf_mode: bool = False,
        fg_low_latency: bool = True,
        parent_winid: Optional[int] = None,
    ) -> bool:
        """Launch the GC570D (Live Gamer DUO) userspace engine."""
        # The installed headless unit can outlive a previous session; stop it
        # before the ownership guard so the Hub can claim the card.
        if _stop_duo_service():
            self._stopped_duo_service = True
            print("[*] Stopped opengc570d-userd.service to start the Hub session.")

        if _vfio_streamer_running():
            print(
                "[!] A userspace streamer is already running; refusing to start a second instance."
            )
            return False

        if not (os.path.isfile(self.streamer_bin) and os.access(self.streamer_bin, os.X_OK)):
            print(f"[!] Userspace streamer not found: {self.streamer_bin}")
            print("    Build it with: make -C tools/opengc570d-userd")
            return False

        _stop_vfio_daemon()
        _raise_memlock_limit()

        cmd = [self.streamer_bin]
        if self.hw_info.get("pci"):
            cmd.append(self.hw_info["pci"])

        embed_wid = int(parent_winid) if (parent_winid and not headless) else 0

        if headless:
            cmd.append("--headless")
            # Studio/streamer mode publishes a clean OBS feed without OSD.
            cmd.append("--no-osd" if streamer_mode or not osd else "--osd")
        else:
            cmd.append("--sdl")
            if fullscreen and not embed_wid:
                cmd.append("--fullscreen")
            cmd.append("--vsync" if vsync else "--no-vsync")
            if streamer_mode:
                cmd.append("--streamer-mode")
            else:
                cmd.append("--osd" if osd else "--no-osd")
        osd_pos = normalize_osd_position(osd_pos)
        cmd.extend(["--osd-pos", osd_pos])

        if aspect is None:
            aspect = getattr(self, "aspect", "auto")
        if aspect not in ASPECT_KEYS:
            aspect = "auto"
        self.aspect = aspect
        if aspect != "auto":
            cmd.extend(["--aspect", aspect])

        if scale not in SCALE_MODES:
            scale = "fit"
        cmd.extend(["--scale", scale])
        cmd.extend(["--volume", f"{volume:.2f}"])

        duo_input = load_settings().get("duo_input", 0)
        self.duo_input = 1 if duo_input == 1 else 0
        cmd.extend(["--port", str(self.duo_input + 1)])

        if not load_settings().get("duo_edid_bridge", True):
            cmd.append("--copy-edid")

        if framegen not in FRAMEGEN_KEYS:
            framegen = FRAMEGEN_ALIASES.get(str(framegen).lower(), "off")
        if framegen in FRAMEGEN_KEYS and framegen != "off":
            mult = (
                max(2, min(4, int(framegen[0])))
                if framegen[0].isdigit()
                else max(2, min(4, int(fg_multiplier)))
            )
            cli_fg = "30to60" if fg_dedup else "60to120"
            cmd.extend(["--framegen", cli_fg, "--fg-mult", str(mult)])
            if fg_dedup:
                cmd.append("--fg-dedup")
        cmd.extend(["--fg-backend", "native" if str(fg_backend).lower() == "native" else "lsfg"])
        cmd.extend(["--fg-flow-scale", f"{max(0.5, min(1.0, float(fg_flow_scale))):.2f}"])
        cmd.append("--fg-perf" if fg_perf_mode else "--no-fg-perf")
        cmd.append("--fg-low-latency" if fg_low_latency else "--no-fg-low-latency")

        self.v4l2_device = v4l2_device
        self.v4l2_device_2 = None
        if v4l2_device:
            cmd.extend(["--v4l2", v4l2_device])
            if os.path.exists(V4L2_DUO_SECOND_DEVICE):
                self.v4l2_device_2 = V4L2_DUO_SECOND_DEVICE
                cmd.extend(["--v4l2-2", V4L2_DUO_SECOND_DEVICE])

        self.headless = bool(headless)  # nosec B603
        try:
            os.makedirs(CONFIG_DIR, exist_ok=True)
            log = open(self._vfio_log_path, "wb")
        except OSError:
            log = subprocess.DEVNULL

        stdbuf = shutil.which("stdbuf")
        if stdbuf:
            cmd = [stdbuf, "-oL", "-eL"] + cmd

        env = os.environ.copy()
        if str(fg_backend).lower() == "native":
            saved = load_settings()
            hud_map = {"auto": "0", "crosshair": "1", "subtitles": "2", "corners": "3", "all": "4"}
            env["EVERLIVE_FG_HUD_PRESET"] = hud_map.get(
                str(saved.get("fg_hud_preset", "auto")), "0"
            )
        if embed_wid > 0:
            env["EVERLIVE_PARENT_WINID"] = str(embed_wid)
            env["SDL_VIDEODRIVER"] = "x11"
        else:
            env.pop("EVERLIVE_PARENT_WINID", None)
            env.pop("SDL_VIDEODRIVER", None)
            env.pop("SDL_VIDEODRIVER", None)  # nosec B607 B603

        try:
            self.mpv_proc = subprocess.Popen(
                cmd, stdout=log, stderr=subprocess.STDOUT, env=env, start_new_session=True
            )
        except Exception as e:
            print(f"[!] Failed to launch userspace streamer: {e}")
            self.headless = False
            self.v4l2_device = None
            self.v4l2_device_2 = None
            if log is not subprocess.DEVNULL:
                log.close()
            return False
        finally:
            if log is not subprocess.DEVNULL and not log.closed:
                log.close()

        self._vfio_log_pos = 0
        self._vfio_live = False
        self._vfio_saw_output = False
        self._duo_no_signal = False
        self._pending_hub_actions = []
        self._vfio_audio = {"state": "unknown", "detail": "", "kind": ""}
        self._vfio_metrics = {
            "fps": 0.0,
            "frames": 0,
            "drops": 0,
            "latency_ms": 0.0,
            "out_w": 0,
            "out_h": 0,
            "pclk_khz": 0,
            "audio_underruns": 0,
            "audio_sdl_bytes": 0,
        }  # nosec B603
        self.is_running = True
        print(f"[*] Starting Userspace VFIO engine (DUO): {' '.join(cmd)}")

        time.sleep(0.25)
        if self.mpv_proc.poll() is not None:
            self._read_vfio_log()
            self.is_running = False
            self.mpv_proc = None  # nosec B603
            self.headless = False
            self.v4l2_device = None
            self.v4l2_device_2 = None
            print(f"[!] Userspace streamer exited at startup; see {self._vfio_log_path}")
            return False
        # nosec B607 B603
        # Apply the saved LED effect once the daemon owns BAR0.
        mode = load_settings().get("led_mode", 4)
        if isinstance(mode, int):
            self.apply_duo_led(mode)
        return True

    def _start_vfio(
        self,
        fullscreen: bool = False,
        vsync: bool = False,
        streamer_mode: bool = False,
        v4l2_device: Optional[str] = None,
        headless: bool = False,
        aspect: Optional[str] = None,
        osd: bool = True,
        osd_pos: str = "top",
        audio_tap: Optional[str] = None,
        hdr: bool = True,
        hdr_exposure: float = 0.0,
        scale: str = "fit",
        volume: float = 1.0,
        framegen: str = "off",
        fg_multiplier: int = 2,
        fg_backend: str = "lsfg",
        fg_dedup: bool = False,
        fg_flow_scale: float = 1.0,
        fg_perf_mode: bool = False,
        fg_low_latency: bool = True,
        parent_winid: Optional[int] = None,
    ) -> bool:
        """Launch the blob-free userspace VFIO streamer directly."""
        if self.duo_mode:  # nosec B110
            return self._start_vfio_duo(
                fullscreen=fullscreen,
                vsync=vsync,
                streamer_mode=streamer_mode,
                v4l2_device=v4l2_device,
                headless=headless,
                aspect=aspect,
                osd=osd,
                osd_pos=osd_pos,
                scale=scale,
                volume=volume,
                framegen=framegen,
                fg_multiplier=fg_multiplier,
                fg_backend=fg_backend,
                fg_dedup=fg_dedup,
                fg_flow_scale=fg_flow_scale,
                fg_perf_mode=fg_perf_mode,
                fg_low_latency=fg_low_latency,
                parent_winid=parent_winid,
            )  # nosec B110

        if _vfio_streamer_running() or (
            self.model == MODEL_HWSUHD and _proc_running("hws_user_stream")
        ):
            print(
                "[!] A userspace streamer is already running; refusing to start a second instance."
            )
            return False

        if not (os.path.isfile(self.streamer_bin) and os.access(self.streamer_bin, os.X_OK)):
            print(f"[!] Userspace streamer not found: {self.streamer_bin}")  # nosec B110
            print("    Build it with: make -C tools/" + os.path.basename(userd_dir(self.model)))
            return False

        # everlive_userd holds the GC573's BAR0/VFIO in standby; release it
        # first.  The HWS UHD card has no standby daemon, and another card's
        # daemon is left alone.
        if self.model != MODEL_HWSUHD:
            _stop_vfio_daemon()
        _raise_memlock_limit()

        cmd = [self.streamer_bin]  # nosec B110
        if self.hw_info.get("pci"):
            cmd.append(self.hw_info["pci"])

        # Keep the colour selected in the GUI while gaming instead of the
        # streamer's built-in cyan default.
        led_mode = load_settings().get("led_mode", 4)
        if led_mode == 8:
            cmd.extend(["--led", "wave"])
        elif led_mode == 9:
            cmd.extend(["--led", "rainbow"])
        elif isinstance(led_mode, int) and 0 <= led_mode <= 7:  # nosec B110
            cmd.extend(["--led", led_hex_for_mode(led_mode)])
        else:
            cmd.extend(["--led", "#00ccff"])

        # Hardware EDID profile advertised to the console.
        edid_profile = load_settings().get("edid_profile", "default")
        edid_custom = load_settings().get("edid_custom_path", "")
        if edid_profile == "custom":
            if edid_custom and os.path.isfile(edid_custom):
                cmd.extend(["--edid", edid_custom])
            else:  # nosec B110
                print("[!] Custom EDID file is missing; using the default profile.")
                cmd.extend(["--edid", "default"])
        elif edid_profile in EDID_PROFILE_KEYS:
            cmd.extend(["--edid", edid_profile])
        else:
            cmd.extend(["--edid", "default"])

        embed_wid = int(parent_winid) if (parent_winid and not headless) else 0

        # Presentation options only matter for the interactive SDL2 window.
        if not headless:
            if embed_wid > 0:
                cmd.extend(["--parent-winid", str(embed_wid)])
            elif fullscreen:
                cmd.append("--fullscreen")
            cmd.append("--vsync" if vsync else "--no-vsync")
            if streamer_mode:
                cmd.append("--streamer-mode")
            else:
                cmd.append("--osd" if osd else "--no-osd")
        osd_pos = normalize_osd_position(osd_pos)
        cmd.extend(["--osd-pos", osd_pos])

        if aspect is None:
            aspect = getattr(self, "aspect", "auto")
        if aspect not in ASPECT_KEYS:
            aspect = "auto"
        self.aspect = aspect
        if aspect != "auto":
            cmd.extend(["--aspect", aspect])

        if scale not in SCALE_MODES:
            scale = "fit"
        cmd.extend(["--scale", scale])
        cmd.extend(["--volume", f"{volume:.2f}"])

        # Playback channel layout.  "auto" follows the HDMI source; the other
        # modes force a layout and fall back to the BS.775 stereo downmix when
        # the sink refuses it.  Live changes go through audio.channels.set.
        audio_channels = load_settings().get("audio_channels", "auto")
        if audio_channels not in AUDIO_CHANNEL_KEYS:
            audio_channels = "auto"
        cmd.extend(["--audio-channels", audio_channels])

        # lsfg-vk frame generation.  Passed in headless mode too: the engine
        # keeps LSFG idle while the window is closed and activates Vulkan +
        # LSFG as soon as mode.set("gaming") opens it, so a Studio -> Gaming
        # switch needs no restart.  The V4L2 loopback keeps receiving the
        # raw capture path independently.  The GC570D engine has no
        # LSFG path; those flags stay on this GC573 command line only.
        if framegen not in FRAMEGEN_KEYS:
            framegen = FRAMEGEN_ALIASES.get(str(framegen).lower(), "off")
        if framegen in FRAMEGEN_KEYS and framegen != "off":
            mult = (
                max(2, min(4, int(framegen[0])))
                if framegen[0].isdigit()
                else max(2, min(4, int(fg_multiplier)))
            )
            cli_fg = "30to60" if fg_dedup else "60to120"
            cmd.extend(["--framegen", cli_fg, "--fg-mult", str(mult)])
            if fg_dedup:
                cmd.append("--fg-dedup")
        # Flow/perf/latency/backend are passed even in mode OFF so a later live toggle
        # (hotkey or IPC) starts from the Hub's saved values, not defaults.
        cmd.extend(["--fg-backend", "native" if str(fg_backend).lower() == "native" else "lsfg"])
        cmd.extend(["--fg-flow-scale", f"{max(0.5, min(1.0, float(fg_flow_scale))):.2f}"])
        cmd.append("--fg-perf" if fg_perf_mode else "--no-fg-perf")
        cmd.append("--fg-low-latency" if fg_low_latency else "--no-fg-low-latency")

        if v4l2_device:
            cmd.extend(["--v4l2", v4l2_device])
        if audio_tap:
            cmd.extend(["--audio-tap", audio_tap])
        if not hdr:
            cmd.append("--no-hdr")
        elif abs(hdr_exposure) >= 0.05:
            cmd.extend(["--hdr-exposure", f"{hdr_exposure:.1f}"])
        if headless:
            cmd.append("--headless")

        self.headless = bool(headless)
        self.v4l2_device = v4l2_device
        self.v4l2_device_2 = None

        try:
            os.makedirs(CONFIG_DIR, exist_ok=True)
            log = open(self._vfio_log_path, "wb")
        except OSError:
            log = subprocess.DEVNULL

        # The streamer's stdout carries the current signal; keep it line
        # buffered so standby/live status can be parsed without V4L2.
        stdbuf = shutil.which("stdbuf")
        if stdbuf:
            cmd = [stdbuf, "-oL", "-eL"] + cmd

        env = os.environ.copy()
        if str(fg_backend).lower() == "native":
            saved = load_settings()
            hud_map = {"auto": "0", "crosshair": "1", "subtitles": "2", "corners": "3", "all": "4"}
            env["EVERLIVE_FG_HUD_PRESET"] = hud_map.get(
                str(saved.get("fg_hud_preset", "auto")), "0"
            )
        if embed_wid > 0:
            env["EVERLIVE_PARENT_WINID"] = str(embed_wid)
            env["SDL_VIDEODRIVER"] = "x11"
        else:
            env.pop("EVERLIVE_PARENT_WINID", None)
            env.pop("SDL_VIDEODRIVER", None)
            env.pop("SDL_VIDEODRIVER", None)

        try:
            self.mpv_proc = subprocess.Popen(
                cmd, stdout=log, stderr=subprocess.STDOUT, env=env, start_new_session=True
            )
        except Exception as e:
            print(f"[!] Failed to launch userspace streamer: {e}")
            self.headless = False
            self.v4l2_device = None
            if log is not subprocess.DEVNULL:
                log.close()
            return False
        finally:
            if log is not subprocess.DEVNULL and not log.closed:
                log.close()

        self._vfio_log_pos = 0
        self._vfio_live = False
        self._vfio_saw_output = False
        self._duo_no_signal = False
        self._pending_hub_actions = []
        self._vfio_audio = {"state": "unknown", "detail": "", "kind": ""}
        self._vfio_metrics = {
            "fps": 0.0,
            "frames": 0,
            "drops": 0,
            "latency_ms": 0.0,
            "out_w": 0,
            "out_h": 0,
            "pclk_khz": 0,
            "audio_underruns": 0,
            "audio_sdl_bytes": 0,
        }
        self.is_running = True
        print(f"[*] Starting Userspace VFIO engine: {' '.join(cmd)}")

        # Catch immediate failures (missing VFIO permission, unbound card).
        time.sleep(0.25)
        if self.mpv_proc.poll() is not None:
            self._read_vfio_log()
            self.is_running = False
            self.mpv_proc = None
            self.headless = False
            self.v4l2_device = None
            print(f"[!] Userspace streamer exited at startup; see {self._vfio_log_path}")
            return False
        return True

    def start(
        self,
        preset_name: str = "Auto (HDMI Signal)",
        fullscreen: bool = False,
        volume: float = 1.0,
        vsync: bool = False,
        streamer_mode: bool = False,
        v4l2_device: Optional[str] = None,
        headless: bool = False,
        aspect: Optional[str] = None,
        osd: bool = True,
        osd_pos: str = "top",
        audio_tap: Optional[str] = None,
        hdr: bool = True,
        hdr_exposure: float = 0.0,
        scale: str = "fit",
        framegen: str = "off",
        fg_multiplier: int = 2,
        fg_backend: str = "lsfg",
        fg_dedup: bool = False,
        fg_flow_scale: float = 1.0,
        fg_perf_mode: bool = False,
        fg_low_latency: bool = True,
        parent_winid: Optional[int] = None,
        uvc_framegen: bool = False,
        uvc_fg_backend: str = "lsfg",
        uvc_fg_multiplier: int = 2,
        uvc_fg_dedup: bool = True,
        uvc_fg_hud_preset: str = "auto",
    ) -> bool:
        if self.is_running:
            return True

        if self.vfio_mode:
            if v4l2_device:
                conflict = card_profile.check_node_conflict(
                    v4l2_device,
                    self.model,
                    card_profile.probe_active_engine_nodes(),
                )
                if conflict:
                    self.error_occurred.emit(conflict)
                    return False
            if preset_name != "Auto (HDMI Signal)":
                print(
                    "[*] VFIO mode: the input mode comes from the HDMI "
                    "source and the selected EDID profile."
                )
            return self._start_vfio(
                fullscreen=fullscreen,
                vsync=vsync,
                streamer_mode=streamer_mode,
                v4l2_device=v4l2_device,
                headless=headless,
                aspect=aspect,
                osd=osd,
                osd_pos=osd_pos,
                audio_tap=audio_tap,
                hdr=hdr,
                hdr_exposure=hdr_exposure,
                scale=scale,
                volume=volume,
                framegen=framegen,
                fg_multiplier=fg_multiplier,
                fg_backend=fg_backend,
                fg_dedup=fg_dedup,
                fg_flow_scale=fg_flow_scale,
                fg_perf_mode=fg_perf_mode,
                fg_low_latency=fg_low_latency,
                parent_winid=parent_winid,
            )

        if headless:
            print("[!] Headless/Studio mode requires the userspace VFIO engine.")
            return False
        if v4l2_device:
            print("[*] Note: --v4l2 is only used by the userspace VFIO engine.")

        self.last_error = ""
        self.vsync = vsync
        if self.uvc_mode:
            self._refresh_uvc_devices()
        if not self.vdev or not os.path.exists(self.vdev):
            self.last_error = f"Video device {self.vdev or '(none)'} not found"
            print(f"[!] Error: Video device {self.vdev} does not exist.")
            return False

        preset = self.uvc_presets.get(preset_name) if self.uvc_mode else None
        preset = preset or PRESETS.get(preset_name)
        uvc_fg = None
        self.uvc_framegen_notice = ""
        if self.uvc_mode and uvc_framegen:
            uvc_backend = "native" if str(uvc_fg_backend).lower() == "native" else "lsfg"
            uvc_mult = max(2, min(4, int(uvc_fg_multiplier)))
            dedup_ok = True
            if uvc_fg_dedup:
                if preset is None:
                    preset = self.uvc_presets.get("1920x1080 @ 60 FPS") or self.uvc_presets.get(
                        "1920x1080 @ 59.94 FPS"
                    )
                if not preset or not 59.9 <= preset["fps"] <= 60:
                    self.uvc_framegen_notice = "Select a 60 FPS capture preset for 30 → 60."
                    dedup_ok = False
            if dedup_ok:
                if uvc_backend == "native":
                    probe = _ev("probe_native_fg", probe_native_fg)()
                    if probe.get("ready") and probe.get("lib_path"):
                        uvc_fg = {
                            "backend": "native",
                            "lib_path": str(probe["lib_path"]),
                            "mult": uvc_mult,
                            "hud_preset": uvc_fg_hud_preset,
                            "dedup": bool(uvc_fg_dedup),
                        }
                    else:
                        self.uvc_framegen_notice = (
                            "Native FG library missing (build libeverlive-fg-native.so). "
                            "Using standard playback."
                        )
                else:
                    probe = _ev("probe_lsfg_vk", probe_lsfg_vk)()
                    if probe["layer_found"] and probe["dll_found"]:
                        uvc_fg = {
                            "backend": "lsfg",
                            "dll_path": probe["dll_path"],
                            "mult": uvc_mult,
                            "dedup": bool(uvc_fg_dedup),
                        }
                    else:
                        self.uvc_framegen_notice = (
                            "LSFG-VK layer or Steam DLL missing. Using standard playback."
                        )
            if uvc_fg is None and preset_name == "Auto (HDMI Signal)":
                preset = None
        width, height, fps = None, None, None

        if preset:
            width = preset["width"]
            height = preset["height"]
            fps = preset["fps"]
            fmt = preset["fmt"]
            if self.uvc_mode and preset_name not in self.uvc_presets and fps >= 100:
                fmt = "MJPG"
            # Apply fixed preset to V4L2 device
            v4l2_args = [
                "v4l2-ctl",
                "-d",
                self.vdev,
                f"--set-fmt-video=width={width},height={height},pixelformat={fmt}",
            ]
            if self.uvc_mode and fps:
                v4l2_args.append(f"--set-parm={fps}")
            try:
                subprocess.run(
                    v4l2_args, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, timeout=1.0
                )
            except Exception as e:
                print(f"[*] Note while setting format: {e}")
        else:
            # Auto (HDMI Signal): Synchronous v4l2 query only needed for mpv fallback
            # on legacy kernel/PCIe devices (UVC devices have no DV timings).
            if not self.uvc_mode:
                script_dir = os.path.dirname(os.path.abspath(__file__))
                native_bin = os.path.join(script_dir, "everlive_display")
                if not os.path.isfile(native_bin):
                    native_bin = os.path.join(script_dir, "gc573_display")
                if self.force_mpv or not (
                    os.path.isfile(native_bin) and os.access(native_bin, os.X_OK)
                ):
                    try:
                        subprocess.run(
                            ["v4l2-ctl", "-d", self.vdev, "--set-dv-bt-timings", "query"],
                            stdout=subprocess.DEVNULL,
                            stderr=subprocess.DEVNULL,
                            timeout=1.0,
                        )
                    except Exception:
                        pass

        # Prefer native high-performance everlive_display binary (< 2 ms display latency)
        # on PCIe devices; UVC/GC553G2 always uses mpv so MJPEG 120/144 FPS decodes.
        script_dir = os.path.dirname(os.path.abspath(__file__))
        native_bin = os.path.join(script_dir, "everlive_display")
        if not os.path.isfile(native_bin):
            native_bin = os.path.join(script_dir, "gc573_display")

        if (
            not self.uvc_mode
            and not self.force_mpv
            and os.path.isfile(native_bin)
            and os.access(native_bin, os.X_OK)
        ):
            cmd = [native_bin, "-d", self.vdev, "-a", self.adev]
            if self.pw_node:
                cmd.extend(["--pw-node", self.pw_node])
            if fullscreen:
                cmd.append("-f")
            if vsync:
                cmd.append("--vsync")
            if streamer_mode:
                cmd.append("--streamer-mode")
            cmd.extend(["-v", f"{volume:.2f}"])
            print(
                f"[*] Starting native EverLive Direct-Renderer (Pure Native Wayland): {' '.join(cmd)}"
            )
            try:
                self.mpv_proc = subprocess.Popen(cmd, start_new_session=True)
                self.is_running = True
                return True
            except Exception as e:
                print(f"[!] Error launching everlive_display ({e}), falling back to mpv...")

        # Fallback: optimized mpv command with zero-delay low-latency profile
        mpv_title = (
            "EverLive - Live Gamer ULTRA 2.1" if self.uvc_mode else "EverLive - Live Gamer 4K"
        )
        mpv_cmd = [
            "mpv",
            f"av://v4l2:{self.vdev}",
            f"--title={mpv_title}",
            "--profile=low-latency",
            "--untimed",
            "--no-cache",
            "--no-correct-pts",
            "--demuxer-lavf-probe-info=no",
            "--demuxer-lavf-analyzeduration=0",
            "--demuxer-readahead-secs=0",
            "--demuxer-lavf-o=fflags=nobuffer+fastseek",
            "--demuxer-lavf-o-add=flags=low_delay",
            "--demuxer-lavf-o-add=probesize=32",
            "--video-latency-hacks=yes",
            "--interpolation=no",
            "--framedrop=vo",
            "--video-sync=display-resync" if vsync else "--video-sync=display-desync",
            "--opengl-glfinish=no",
            "--vd-lavc-threads=1",
            "--vd-lavc-fast=yes",
            "--vo=gpu",
            "--cursor-autohide=1000",
            "--no-terminal",
            "--input-default-bindings=yes",
        ]
        if self.uvc_mode:
            mpv_cmd.insert(1, "--no-config")
            if not uvc_fg:
                # Bound queued GPU work and honor the Hub's VSync choice in
                # the embedded OpenGL surface as well as player timing.
                mpv_cmd.extend(
                    [
                        "--swapchain-depth=1",
                        f"--opengl-swapinterval={1 if vsync else 0}",
                        "--opengl-glfinish=yes",
                    ]
                )
        if self.uvc_mode and preset:
            uvc_fmt = "mjpeg" if fmt == "MJPG" else "yuyv422"
            mpv_cmd.append(f"--demuxer-lavf-o-add=input_format={uvc_fmt}")
            mpv_cmd.append(f"--demuxer-lavf-o-add=video_size={width}x{height}")
            mpv_cmd.append(f"--demuxer-lavf-o-add=framerate={fps}")

        if self.uvc_mode and parent_winid:
            mpv_cmd.extend(
                [
                    f"--wid={parent_winid}",
                    "--gpu-context=x11vk" if uvc_fg else "--gpu-context=x11egl",
                ]
            )
        elif fullscreen:
            mpv_cmd.append("--fullscreen")
        if streamer_mode:
            mpv_cmd.extend(["--no-osc", "--osd-level=0", "--cursor-autohide=always"])

        # Automatic HDR10 / HLG metadata bridging for mpv:
        # Since FFmpeg's libavdevice/v4l2 demuxer does not propagate V4L2 colorimetry,
        # detect HDR directly from V4L2 metadata and inject the exact tone-mapping pipeline.
        hdr_type = self.hdr_label()
        if hdr_type == "HDR10":
            mpv_cmd.append(
                "--vf=setparams=range=limited:color_primaries=bt2020:color_trc=smpte2084:colorspace=bt2020nc"
            )
            print(
                "[*] HDR10 (PQ BT.2020) signal detected: Auto-configured mpv GPU tone-mapping (zero CPU delay)"
            )
        elif hdr_type == "HLG":
            mpv_cmd.append(
                "--vf=setparams=range=limited:color_primaries=bt2020:color_trc=arib-std-b67:colorspace=bt2020nc"
            )
            print(
                "[*] HLG (BT.2020) signal detected: Auto-configured mpv HLG GPU tone-mapping (zero CPU delay)"
            )

        if uvc_fg:
            # Present each timed input frame once so the Vulkan layer can
            # interpolate and pace the intermediate frames.
            overridden = {"--untimed", "--no-correct-pts", "--video-latency-hacks=yes", "--vo=gpu"}
            mpv_cmd = [
                arg
                for arg in mpv_cmd
                if arg not in overridden and not arg.startswith(("--video-sync=", "--framedrop="))
            ]
            mpv_cmd.extend(
                [
                    "--vo=gpu-next",
                    "--gpu-api=vulkan",
                    "--vulkan-swap-mode=fifo",
                    "--scale=ewa_lanczos",
                    "--video-sync=audio",
                    "--framedrop=no",
                    "--video-latency-hacks=no",
                ]
            )
            if uvc_fg["dedup"]:
                rate = "30000/1001" if (fps and fps < 60) else "30"
                mpv_cmd.append(f"--vf-add=lavfi=[mpdecimate=max=1,fps={rate}]")

        # Anamorphic 3840x1080 scaling:
        # 3840x1080 is an anamorphic half-vertical 4K120 signal (e.g. RetroTINK 4K Pro)
        # that requires 2x vertical stretching to restore the intended 16:9 aspect ratio (3840x2160).
        if self.uvc_mode:
            active_fmt = f"{width}x{height}" if preset else None
        else:
            active_fmt, _ = self.get_active_format()
        if active_fmt and "3840x1080" in active_fmt:
            mpv_cmd.append("--video-aspect-override=16:9")
            print(
                "[*] Anamorphic 3840x1080 signal detected: Auto-configured 16:9 aspect ratio (2x vertical stretch) in mpv"
            )

        if self.uvc_mode and not shutil.which("mpv"):
            self.last_error = (
                "mpv is required for GC553G2 USB/UVC playback — "
                "install mpv via your package manager."
            )
            print(f"[!] {self.last_error}")
            return False

        try:
            mpv_env = os.environ.copy()
            if self.uvc_mode:
                self._mpv_runtime = tempfile.TemporaryDirectory(prefix="everlive-mpv-")
                mpv_cmd.append(f"--input-ipc-server={self._mpv_runtime.name}/mpv.sock")
            if uvc_fg:
                if uvc_fg["backend"] == "native":
                    _ev("prepare_native_fg_env", prepare_native_fg_env)(
                        mpv_env,
                        lib_path=uvc_fg["lib_path"],
                        multiplier=uvc_fg["mult"],
                        hud_preset=uvc_fg["hud_preset"],
                    )
                else:
                    mpv_env.pop("DISABLE_LSFGVK", None)
                    mpv_env.pop("LSFGVK_PRESERVE_SWAPCHAIN_IMAGE_COUNT", None)
                    mpv_env["DISABLE_EVERLIVE_FG_NATIVE"] = "1"
                    mpv_env.update(
                        LSFGVK_ENV="1",
                        LSFGVK_MULTIPLIER=str(uvc_fg["mult"]),
                        LSFGVK_DLL_PATH=uvc_fg["dll_path"],
                        LSFGVK_OVERRIDE_PRESENT_MODE="1",
                        LSFGVK_PACING_MODE="vsync",
                    )
            elif self.uvc_mode:
                mpv_env["DISABLE_LSFGVK"] = "1"
                mpv_env["DISABLE_EVERLIVE_FG_NATIVE"] = "1"
            if self.uvc_mode and uvc_fg and uvc_fg["dedup"]:
                read_fd, write_fd = os.pipe()
                try:
                    graph = (
                        "[in]split[video][probe];[probe]"
                        "scale=64:36:flags=area,format=yuv420p,signalstats,"
                        "metadata=mode=print:key=lavfi.signalstats.YDIF:"
                        f"file=/proc/self/fd/{write_fd}:direct=1,nullsink;[video]null[out]"
                    )
                    mpv_cmd.append(f"--vf-pre=lavfi=[{graph}]")
                    self.mpv_proc = subprocess.Popen(
                        mpv_cmd, env=mpv_env, start_new_session=True, pass_fds=(write_fd,)
                    )
                    self._uvc_frame_differences = deque(maxlen=120)
                    threading.Thread(
                        target=_read_uvc_frame_differences,
                        args=(read_fd, self._uvc_frame_differences),
                        daemon=True,
                    ).start()
                    read_fd = None
                finally:
                    os.close(write_fd)
                    if read_fd is not None:
                        os.close(read_fd)
            else:
                self.mpv_proc = subprocess.Popen(mpv_cmd, env=mpv_env, start_new_session=True)
            self.embedded = self.uvc_mode and bool(parent_winid)
            self.uvc_framegen = uvc_fg is not None
            self.uvc_framegen_deadline = time.monotonic() + 10 if self.uvc_framegen else 0.0
            self.is_running = True
            if self.adev and self.adev != "none":
                try:
                    mpv_pid = self.mpv_proc.pid if self.mpv_proc else os.getpid()
                    props = (
                        '{ application.name = "EverLive" application.icon-name = "everlive" '
                        'application.id = "everlive" application.process.binary = "everlive" '
                        f"application.process.id = {mpv_pid} "
                        'node.name = "everlive-audio" node.description = "EverLive Game Audio" '
                        'media.name = "HDMI Game Audio" media.role = "Game" }'
                    )
                    audio_env = dict(os.environ)
                    audio_env["PIPEWIRE_PROPS"] = (
                        'application.name="EverLive" application.icon-name="everlive" application.id="everlive"'
                    )
                    if self.pw_node:
                        # Native PipeWire loopback with 60ms safe buffer matching everlive_display
                        self.pwplay_proc = subprocess.Popen(
                            [
                                "pw-loopback",
                                "-i",
                                f'{{ target.object = "{self.pw_node}" resample.disable = false }}',
                                "-l",
                                "60",
                                "-o",
                                f"{{ node.virtual = false resample.disable = false resample.quality = 4 {props[1:-1]} }}",
                            ],
                            env=audio_env,
                            stderr=subprocess.DEVNULL,
                            start_new_session=True,
                        )
                    else:
                        plug_adev = (
                            f"plughw:{self.adev[3:]}" if self.adev.startswith("hw:") else self.adev
                        )
                        arecord_cmd = [
                            "arecord",
                            "-D",
                            self.adev,
                            "-t",
                            "wav",
                            "-f",
                            "S16_LE",
                            "-c",
                            "2",
                            "-r",
                            "48000",
                            "--period-time=20000",
                            "--buffer-time=80000",
                            "-q",
                        ]
                        self.arecord_proc = subprocess.Popen(
                            arecord_cmd,
                            stdout=subprocess.PIPE,
                            stderr=subprocess.DEVNULL,
                            start_new_session=True,
                        )
                        if self.arecord_proc.poll() is not None:
                            self.arecord_proc.wait()
                            arecord_cmd[2] = plug_adev
                            self.arecord_proc = subprocess.Popen(
                                arecord_cmd,
                                stdout=subprocess.PIPE,
                                stderr=subprocess.DEVNULL,
                                start_new_session=True,
                            )
                        with self.arecord_proc.stdout as audio_pipe:
                            self.pwplay_proc = subprocess.Popen(
                                ["pw-play", "--latency=40ms", "-P", props, "-"],
                                stdin=audio_pipe,
                                env=audio_env,
                                stderr=subprocess.DEVNULL,
                                start_new_session=True,
                            )
                except Exception as ae:
                    print(f"[*] Note while starting audio stream: {ae}")
            return True
        except Exception as e:
            self.last_error = f"Failed to launch mpv: {e}"
            print(f"[!] {self.last_error}")
            self.stop()
            return False
