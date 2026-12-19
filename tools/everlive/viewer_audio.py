#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-2.0-only
"""V4L2/PipeWire device discovery, LED control, and audio routing."""

import glob
import json
import os
import re
import subprocess  # nosec B404
import threading
import time
from typing import Dict, Optional, Tuple

from viewer_settings import (
    _MULTIVIEW_PIDS,
    HAS_QT,
    MODEL_GC553G2,
    MODEL_GC570D,
    QColor,
    QIcon,
    QPainter,
    QPixmap,
    Qt,
    _gc553g2_control,
    _proc_running,
    _stop_vfio_daemon,
    _vfio_streamer_running,
    card_profile,
    everlive_multi,
    save_settings,
    userd_bin,
)


def find_gc573_vdev() -> str:
    """Auto-detects the V4L2 device node for open_gc573."""
    import glob

    # 1. Check open_gc573 driver binding in sysfs
    for cand in sorted(glob.glob("/sys/bus/pci/drivers/open_gc573/*/video4linux/video*")):
        vdev_name = os.path.basename(cand)
        dev_path = f"/dev/{vdev_name}"
        if os.path.exists(dev_path):
            return dev_path

    # 2. Check /sys/class/video4linux/*/device/driver symlink
    for d in sorted(glob.glob("/sys/class/video4linux/video*")):
        try:
            driver_link = os.path.realpath(os.path.join(d, "device", "driver"))
            if os.path.basename(driver_link) == "open_gc573":
                dev_path = f"/dev/{os.path.basename(d)}"
                if os.path.exists(dev_path):
                    return dev_path
        except Exception:
            pass

    # 3. Check /sys/class/video4linux/*/name
    for name_file in sorted(glob.glob("/sys/class/video4linux/video*/name")):
        try:
            with open(name_file, "r") as f:
                name = f.read().lower()
                if "gc573" in name or "live gamer 4k" in name or "open_gc573" in name:
                    dev_path = f"/dev/{os.path.basename(os.path.dirname(name_file))}"
                    if os.path.exists(dev_path):
                        return dev_path
        except Exception:
            pass

    # 4. Check USB UVC GC553G2 (07ca:2553) if no PCIe V4L2 node was found
    if _gc553g2_control is not None:
        usb_devs = _gc553g2_control.find_gc553g2_devices()
        if usb_devs:
            uvc_node = _gc553g2_control.find_gc553g2_video_node(usb_devs[0])
            if uvc_node and os.path.exists(uvc_node):
                return uvc_node

    # Default fallback if card has not yet registered
    return card_profile.default_v4l2_node(MODEL_GC553G2)
  # nosec B603

def find_gc573_adev() -> str:
    """Auto-detects ALSA capture card for GC573 / GC553G2."""
    try:
        with open("/proc/asound/cards", "r") as f:
            for line in f:
                low = line.lower()
                if any(
                    tok in low
                    for tok in ("gc573", "live gamer 4k", "a4k", "gc553g2", "live gamer ultra")
                ):
                    m = re.search(r"^\s*(\d+)\s+\[([^\]]+)\]", line)
                    if m:
                        card_id = m.group(2).strip()
                        return f"hw:CARD={card_id},DEV=0"
    except Exception:
        pass
    return "hw:CARD=A4K,DEV=0"


def find_pipewire_source_node(alsa_card: Optional[int] = None) -> Optional[str]:
    """Finds the native PipeWire Audio/Source node.name for GC573 HDMI Capture."""
    try:
        out = subprocess.check_output(["pw-dump", "Node"], stderr=subprocess.DEVNULL)
        for n in json.loads(out):
            p = n.get("info", {}).get("props", {})
            if p.get("media.class") == "Audio/Source":
                driver = p.get("alsa.driver_name", "")
                card_id = p.get("alsa.id", "")
                card_name = p.get("alsa.card_name", "")
                node_name = p.get("node.name", "")
                node_desc = p.get("node.description", "")
                alsa_name = p.get("alsa.name", "")

                is_capture = (
                    str(p.get("api.alsa.pcm.card", p.get("alsa.card"))) == str(alsa_card)
                    if alsa_card is not None
                    else (
                        driver == "open_gc573"
                        or card_id in ("A4K", "GC573", "GC553G2")
                        or "live gamer 4k" in card_name.lower()
                        or "live gamer 4k" in node_desc.lower()
                        or "live gamer ultra" in card_name.lower()
                        or "live gamer ultra" in node_desc.lower()
                        or "gc573" in node_name.lower()
                        or "gc573" in node_desc.lower()
                        or "gc573" in alsa_name.lower()
                        or "gc553g2" in node_name.lower()
                        or "gc553g2" in node_desc.lower()
                        or "gc553g2" in alsa_name.lower()
                    )
                )
                is_line = (
                    "line" in node_desc.lower()
                    or "line" in alsa_name.lower()
                    or "input-1" in node_name
                    or "pro-input-1" in node_name
                    or p.get("alsa.device") == 1
                )
                if is_capture and not is_line:
                    return node_name
    except Exception:
        pass

    if alsa_card is not None:
        return None

    # Secondary check via wpctl status if pw-dump didn't match directly
    try:
        import re

        out = subprocess.check_output(["wpctl", "status"], stderr=subprocess.DEVNULL).decode(
            "utf-8", errors="ignore"
        )
        in_sources = False
        for line in out.splitlines():
            if "Sources:" in line:
                in_sources = True
                continue
            elif in_sources and ("Sinks:" in line or "Filters:" in line or "Streams:" in line):  # nosec B110
                break
            if (
                in_sources
                and (
                    "live gamer 4k" in line.lower()
                    or "gc573" in line.lower()
                    or "a4k" in line.lower()
                )
                and "line" not in line.lower()
            ):
                m = re.search(r"^\s*[│\s*]*(\d+)\.", line)
                if m:
                    wp_id = m.group(1)
                    # Resolve numeric wpctl ID to exact PipeWire node.name
                    try:
                        insp = subprocess.check_output(
                            ["wpctl", "inspect", wp_id], text=True, stderr=subprocess.DEVNULL
                        )
                        for insp_line in insp.splitlines():
                            if "node.name" in insp_line and "=" in insp_line:
                                actual_name = insp_line.split("=")[-1].strip().strip('"')
                                if actual_name:
                                    return actual_name
                    except Exception:
                        pass
                    return wp_id
    except Exception:
        pass

    return None


PRESETS = {
    "Auto (HDMI Signal)": None,
    "3840x2160 @ 144 FPS": {"width": 3840, "height": 2160, "fps": 144, "fmt": "MJPG"},
    "3840x2160 @ 120 FPS": {"width": 3840, "height": 2160, "fps": 120, "fmt": "MJPG"},
    "3840x2160 @ 60 FPS": {"width": 3840, "height": 2160, "fps": 60, "fmt": "YUYV"},
    "3840x2160 @ 30 FPS": {"width": 3840, "height": 2160, "fps": 30, "fmt": "YUYV"},
    "3840x2160 @ 24 FPS": {"width": 3840, "height": 2160, "fps": 24, "fmt": "YUYV"},
    "2880x2160 @ 60 FPS (4:3 4K)": {"width": 2880, "height": 2160, "fps": 60, "fmt": "YUYV"},
    "3840x1080 @ 120 FPS": {"width": 3840, "height": 1080, "fps": 120, "fmt": "YUYV"},
    "3840x1080 @ 60 FPS": {"width": 3840, "height": 1080, "fps": 60, "fmt": "YUYV"},
    "2560x1440 @ 144 FPS": {"width": 2560, "height": 1440, "fps": 144, "fmt": "YUYV"},
    "2560x1440 @ 120 FPS": {"width": 2560, "height": 1440, "fps": 120, "fmt": "YUYV"},
    "2560x1440 @ 100 FPS": {"width": 2560, "height": 1440, "fps": 100, "fmt": "YUYV"},
    "2560x1440 @ 60 FPS": {"width": 2560, "height": 1440, "fps": 60, "fmt": "YUYV"},
    "2560x1080 @ 144 FPS": {"width": 2560, "height": 1080, "fps": 144, "fmt": "YUYV"},
    "2560x1080 @ 60 FPS": {"width": 2560, "height": 1080, "fps": 60, "fmt": "YUYV"},
    "1920x1080 @ 240 FPS": {"width": 1920, "height": 1080, "fps": 240, "fmt": "YUYV"},
    "1920x1080 @ 180 FPS": {"width": 1920, "height": 1080, "fps": 180, "fmt": "YUYV"},
    "1920x1080 @ 144 FPS": {"width": 1920, "height": 1080, "fps": 144, "fmt": "YUYV"},
    "1920x1080 @ 120 FPS": {"width": 1920, "height": 1080, "fps": 120, "fmt": "YUYV"},
    "1920x1080 @ 100 FPS": {"width": 1920, "height": 1080, "fps": 100, "fmt": "YUYV"},
    "1920x1080 @ 60 FPS": {"width": 1920, "height": 1080, "fps": 60, "fmt": "YUYV"},
    "1920x1080 @ 50 FPS": {"width": 1920, "height": 1080, "fps": 50, "fmt": "YUYV"},
    "1280x720 @ 60 FPS": {"width": 1280, "height": 720, "fps": 60, "fmt": "YUYV"},
    "720x480 @ 60 FPS (480p)": {"width": 720, "height": 480, "fps": 60, "fmt": "YUYV"},
    "720x576 @ 50 FPS (576p)": {"width": 720, "height": 576, "fps": 50, "fmt": "YUYV"},
    "1920x240 @ 60 FPS (240p CRT)": {"width": 1920, "height": 240, "fps": 60, "fmt": "YUYV"},
    "1440x240 @ 60 FPS (240p)": {"width": 1440, "height": 240, "fps": 60, "fmt": "YUYV"},
    "2880x240 @ 60 FPS (240p RT4K)": {"width": 2880, "height": 240, "fps": 60, "fmt": "YUYV"},
}

LED_MODES = {
    "Off (Dark)": 0,
    "Blue": 1,
    "Green": 2,
    "Red": 3,
    "Cyan": 4,
    "Magenta": 5,
    "Yellow": 6,
    "White": 7,
    "Rainbow Wave (Multi-Zone)": 8,
    "Spectrum Cycle (Breathing)": 9,
}

LED_NAME_MAP = {
    "0": 0,
    "off": 0,
    "aus": 0,
    "dark": 0,
    "1": 1,
    "blue": 1,
    "blau": 1,
    "2": 2,
    "green": 2,
    "gruen": 2,
    "grün": 2,
    "3": 3,
    "red": 3,
    "rot": 3,
    "4": 4,
    "cyan": 4,
    "tuerkis": 4,
    "türkis": 4,
    "5": 5,
    "magenta": 5,
    "lila": 5,
    "purple": 5,
    "6": 6,
    "yellow": 6,
    "gelb": 6,
    "7": 7,
    "white": 7,  # nosec B607 B603
    "weiss": 7,
    "weiß": 7,
    "8": 8,
    "wave": 8,
    "welle": 8,
    "dream": 8,
    "softdream": 8,
    "9": 9,
    "rainbow": 9,
    "cycle": 9,
    "regenbogen": 9,
}

LED_COLORS = {
    0: "#334155",  # Off (Dark)
    1: "#3b82f6",  # Blue (Default)
    2: "#10b981",  # Green
    3: "#ef4444",  # Red
    4: "#06b6d4",  # Cyan
    5: "#d946ef",  # Magenta
    6: "#eab308",  # Yellow
    7: "#f8fafc",  # White
    8: "#a855f7",  # Rainbow Wave (Multi-Zone)
    9: "#06b6d4",  # Spectrum Cycle
}

# RGB values understood by everlive_userd --color.  Cyan matches the verified
# streamer/daemon colour (0, 204, 255) rather than the kernel classdev value.
LED_RGB_VALUES = {
    0: (0, 0, 0),
    1: (0, 0, 255),
    2: (0, 255, 0),
    3: (255, 0, 0),
    4: (0, 204, 255),
    5: (255, 0, 255),
    6: (255, 255, 0),
    7: (255, 255, 255),
    8: (168, 85, 247),  # nosec B607 B603
    9: (0, 204, 255),
}


def led_hex_for_mode(mode: int) -> str:  # nosec B110
    """LED mode index -> "#rrggbb" understood by gc573_user_streamer."""
    red, green, blue = LED_RGB_VALUES.get(int(mode), (0, 204, 255))
    return f"#{red:02x}{green:02x}{blue:02x}"

  # nosec B607 B603
def send_gc570d_ctl(*args: str) -> Optional[str]:
    """Send one command to a running GC570D daemon."""
    ctl = userd_bin("gc570d-ctl", MODEL_GC570D)
    if not os.access(ctl, os.X_OK):
        return None  # nosec B110
    try:
        return subprocess.check_output(
            [ctl, *args], text=True, stderr=subprocess.DEVNULL, timeout=2.0
        )
    except Exception:
        return None


def set_gc570d_led(mode: int) -> bool:
    """Apply a GC570D LED effect through gc570d-ctl."""
    mode = int(mode)
    if mode == 0:
        effect = "off"  # nosec B607 B603
    elif mode == 8:
        effect = "colorful"
    elif mode == 9:
        effect = "breathing"
    else:  # nosec B110
        effect = "static"
    if send_gc570d_ctl("led", effect) is None:
        return False
    save_settings({"led_mode": mode})
    return True  # nosec B607 B603


def set_vfio_led(mode: int) -> bool:
    """Apply an LED colour through everlive_userd (VFIO mode).
  # nosec B110
    everlive_userd owns BAR0 in standby.  A colour change therefore restarts
    the daemon with --color.  While the userspace streamer is running it owns
    BAR0 and drives the LED itself; in that case the choice is only persisted
    and restored after the streamer exits.
    """
    mode = int(mode)
    resolved = userd_bin("everlive_userd")
    if not (os.path.isfile(resolved) and os.access(resolved, os.X_OK)):
        return False  # nosec B607 B603

    # A streamer owns the card and drives the LED itself, whoever runs it.
    if _vfio_streamer_running(any_user=True):
        save_settings({"led_mode": mode})
        return True  # nosec B110

    _stop_vfio_daemon()
    args = [resolved, "--daemon"]
    if mode == 8:
        args.append("--wave")  # nosec B607 B603
    elif mode == 9:
        args.append("--rainbow")
    elif mode == 0:
        args.append("--off")
    else:  # nosec B110
        red, green, blue = LED_RGB_VALUES.get(mode, (0, 0, 0))
        args.extend(["--color", str(red), str(green), str(blue)])

    try:
        subprocess.Popen(
            args, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, start_new_session=True
        )  # nosec B607 B603
    except Exception:
        return False

    time.sleep(0.35)
    if _proc_running("everlive_userd"):
        save_settings({"led_mode": mode})
        return True
    return False

  # nosec B110
def create_led_icon(mode: int, size: int = 14):
    """Creates a smooth anti-aliased circular color swatch for the LED mode dropdown."""
    if not HAS_QT:
        return None  # nosec B607 B603
    pix = QPixmap(size, size)
    pix.fill(Qt.transparent)
    painter = QPainter(pix)
    painter.setRenderHint(QPainter.Antialiasing)
    color_hex = LED_COLORS.get(mode, "#94a3b8")  # nosec B607 B603
    painter.setBrush(QColor(color_hex))
    if mode == 0:
        painter.setPen(QColor("#64748b"))
    elif mode == 7:
        painter.setPen(QColor("#94a3b8"))
    else:  # nosec B110
        painter.setPen(Qt.NoPen)
    dot = 8
    offset = max(0, (size - dot) // 2)
    painter.drawEllipse(offset, offset, dot, dot)
    painter.end()
    return QIcon(pix)


def find_led_sysfs_path() -> Optional[str]:
    """Locates the open_gc573 standard multicolor LED class or legacy sysfs led_mode attribute."""
    import glob

    led_class = "/sys/class/leds/gc573:rgb:status"
    if os.path.exists(led_class):
        return led_class
    candidates = glob.glob("/sys/bus/pci/drivers/open_gc573/*/led_mode")
    if candidates and os.path.exists(candidates[0]):
        return candidates[0]
    return None


def read_led_mode() -> int:
    """Reads current LED mode from kernel driver."""
    path = find_led_sysfs_path()
    if not path:
        return -1
    try:
        if os.path.isdir(path):
            # Official Linux Multicolor LED classdev
            with open(os.path.join(path, "brightness"), "r") as f:
                brightness = int(f.read().strip())
            if brightness == 0:
                return 0
            with open(os.path.join(path, "multi_intensity"), "r") as f:
                vals = [int(x) > 0 for x in f.read().strip().split()]
            if len(vals) >= 3:
                r, g, b = vals[0], vals[1], vals[2]
                modes = {
                    (False, False, False): 0,
                    (False, False, True): 1,
                    (False, True, False): 2,
                    (True, False, False): 3,
                    (False, True, True): 4,
                    (True, False, True): 5,
                    (True, True, False): 6,
                    (True, True, True): 7,
                }
                return modes.get((r, g, b), 1)
            return 1
        else:
            with open(path, "r") as f:
                return int(f.read().strip())
    except Exception:
        pass
    return -1


def write_led_mode(mode: int) -> bool:
    """Applies new LED mode to hardware in real-time and persists it."""
    path = find_led_sysfs_path()
    if not path:
        return False
    success = False
    try:
        if os.path.isdir(path):
            # Official Linux Multicolor LED classdev
            colors = {
                0: ((0, 0, 0), 0),
                1: ((0, 0, 255), 255),
                2: ((0, 255, 0), 255),
                3: ((255, 0, 0), 255),
                4: ((0, 255, 255), 255),
                5: ((255, 0, 255), 255),
                6: ((255, 255, 0), 255),
                7: ((255, 255, 255), 255),
            }
            rgb, brightness = colors.get(mode, ((0, 0, 0), 0))
            with open(os.path.join(path, "multi_intensity"), "w") as f:
                f.write(f"{rgb[0]} {rgb[1]} {rgb[2]}\n")
            with open(os.path.join(path, "brightness"), "w") as f:
                f.write(f"{brightness}\n")
            success = True
        else:
            with open(path, "w") as f:
                f.write(f"{mode}\n")
            success = True
    except Exception:
        success = False

    if success:
        save_settings({"led_mode": mode})
    return success


def find_hpd_pulse_sysfs_path() -> Optional[str]:
    """Locates the open_gc573 sysfs hpd_pulse attribute."""
    import glob

    candidates = glob.glob("/sys/bus/pci/drivers/open_gc573/*/hpd_pulse")
    if candidates and os.path.exists(candidates[0]):
        return candidates[0]
    return None


def trigger_hpd_pulse() -> bool:
    """Pulses the hardware HDMI Hot-Plug Detect line to trigger a physical HDMI re-sync."""
    path = find_hpd_pulse_sysfs_path()
    if not path:
        return False
    try:
        with open(path, "w") as f:
            f.write("1\n")
        return True
    except Exception:
        return False


def _is_everlive_audio_line(line: str) -> bool:
    """Match EverLive audio streams in wpctl/pactl output.

    The kernel path names its nodes after the capture source; the userspace
    VFIO engine plays through SDL2, so its sink-input is identified by the
    process binary instead.
    """
    low = line.lower()
    if (
        "gc573_user_streamer" in low
        or "opengc570d-user" in low
        or "hws_user_streamer" in low
        or "sdl application" in low
    ):
        return True
    if "avermedia live gamer 4k pro" in low and "pro 1" not in low:
        return True
    return (
        any(s in low for s in ("everlive", "everlive-audio", "gc573-audio")) and "input." not in low
    )


def _multiview_stream_ids() -> set:
    """Sink-input ids owned by multiview engines.

    Their playback is muted / levelled per tile, so the Hub's own volume
    and mute helpers must leave them alone (a GC573 tile also calls its
    stream "EverLive").  pipewire-pulse uses the PipeWire object id as the
    sink-input index, so the ids also match wpctl's.
    """
    if not _MULTIVIEW_PIDS:
        return set()
    return {st["id"] for st in everlive_multi.list_sink_inputs() if st["pid"] in _MULTIVIEW_PIDS}


def _wpctl_everlive_stream_ids() -> list:
    """PipeWire stream ids for EverLive playback, via wpctl."""
    ids = []
    try:
        out = subprocess.check_output(["wpctl", "status"], text=True, stderr=subprocess.DEVNULL)
    except Exception:
        return ids

    in_audio = False
    for line in out.splitlines():
        line_s = line.strip()
        if line_s.startswith("Audio"):
            in_audio = True
        elif in_audio and (line_s.startswith("Video") or line_s.startswith("Settings")):
            in_audio = False
        if in_audio and _is_everlive_audio_line(line_s):
            for part in line_s.split():
                clean = part.strip(".│*")
                if clean.isdigit():
                    ids.append(clean)
                    break
    skip = _multiview_stream_ids()
    return [i for i in ids if i not in skip]


def _pactl_everlive_sink_ids() -> list:
    """PulseAudio/PipeWire-pulse sink-input ids for EverLive playback."""
    ids = []
    try:
        out = subprocess.check_output(
            ["pactl", "list", "sink-inputs"], text=True, stderr=subprocess.DEVNULL
        )
    except Exception:
        return ids

    current = None
    matches = False

    def flush():
        if current is not None and matches:
            ids.append(current)

    for line in out.splitlines():
        line_s = line.strip()
        if line_s.startswith("Sink-Eingabe #") or line_s.startswith("Sink Input #"):
            flush()
            current = line_s.split("#")[-1].strip()
            matches = False
        elif current is not None and _is_everlive_audio_line(line_s):
            matches = True
    flush()
    skip = _multiview_stream_ids()
    return [i for i in ids if i not in skip]


def set_audio_stream_unity():
    """Sets the userspace SDL2 sink-input in PipeWire to 100% (unity gain).

    Userspace VFIO engines (gc573_user_streamer and gc570d-user) perform
    software volume scaling internally with a clickless ramp and hotkey
    controls. The host PipeWire stream must remain at unity (100%) so that
    volume is not double-attenuated.
    """
    try:
        for target in _wpctl_everlive_stream_ids():
            subprocess.run(
                ["wpctl", "set-volume", target, "1.00"],
                stdout=subprocess.DEVNULL,
                stderr=subprocess.DEVNULL,
            )
    except Exception:
        pass

    try:
        for target in _pactl_everlive_sink_ids():
            subprocess.run(
                ["pactl", "set-sink-input-volume", target, "100%"],
                stdout=subprocess.DEVNULL,
                stderr=subprocess.DEVNULL,
            )
    except Exception:
        pass


def set_audio_volume(vol_pct: int):
    """Sets EverLive stream volume via wpctl / pactl (0-150%).

    Covers both the kernel PipeWire stream and the SDL2 sink-input created by
    gc573_user_streamer in VFIO mode.
    """
    vol_float = vol_pct / 100.0
    try:
        for target in _wpctl_everlive_stream_ids():
            subprocess.run(
                ["wpctl", "set-volume", target, f"{vol_float:.2f}"],
                stdout=subprocess.DEVNULL,
                stderr=subprocess.DEVNULL,
            )
    except Exception:
        pass

    try:
        for target in _pactl_everlive_sink_ids():
            subprocess.run(
                ["pactl", "set-sink-input-volume", target, f"{vol_pct}%"],
                stdout=subprocess.DEVNULL,
                stderr=subprocess.DEVNULL,
            )
    except Exception:
        pass


def set_audio_mute(mute: bool):
    """Mutes or unmutes EverLive playback via wpctl / pactl."""
    mute_arg = "1" if mute else "0"
    try:
        for target in _wpctl_everlive_stream_ids():
            subprocess.run(
                ["wpctl", "set-mute", target, mute_arg],
                stdout=subprocess.DEVNULL,
                stderr=subprocess.DEVNULL,
            )
    except Exception:
        pass

    try:
        for target in _pactl_everlive_sink_ids():
            subprocess.run(
                ["pactl", "set-sink-input-mute", target, mute_arg],
                stdout=subprocess.DEVNULL,
                stderr=subprocess.DEVNULL,
            )
    except Exception:
        pass


class _AudioControlWorker:
    """Coalesce PipeWire/PulseAudio subprocess updates off the Qt main thread."""

    def __init__(self) -> None:
        self._lock = threading.Lock()
        self._wakeup = threading.Event()
        self._stop = False
        self._thread: Optional[threading.Thread] = None
        self._pending_volume: Optional[int] = None
        self._pending_mute: Optional[bool] = None
        self._pending_unity: bool = False
        self._pending_duo: Optional[Tuple[object, int]] = None
        self._pending_mv: Dict[str, Tuple[object, int]] = {}

    def _ensure_started(self) -> None:
        if self._thread is not None or self._stop:
            return
        self._thread = threading.Thread(target=self._run, name="hub-audio-ctrl", daemon=True)
        self._thread.start()

    def set_volume(self, val: int) -> None:
        with self._lock:
            self._pending_volume = int(val)
            self._ensure_started()
        self._wakeup.set()

    def set_mute(self, mute: bool) -> None:
        with self._lock:
            self._pending_mute = bool(mute)
            self._ensure_started()
        self._wakeup.set()

    def set_unity(self) -> None:
        with self._lock:
            self._pending_unity = True
            self._ensure_started()
        self._wakeup.set()

    def set_duo_volume(self, streamer: object, val: int) -> None:
        with self._lock:
            self._pending_duo = (streamer, int(val))
            self._ensure_started()
        self._wakeup.set()

    def set_multiview_volume(self, runner: object, pci: str, percent: int) -> None:
        with self._lock:
            self._pending_mv[str(pci)] = (runner, int(percent))
            self._ensure_started()
        self._wakeup.set()

    def stop(self) -> None:
        self._stop = True
        self._wakeup.set()
        t = self._thread
        if t is not None and t is not threading.current_thread():
            t.join(timeout=0.3)
        self._thread = None

    def _run(self) -> None:
        while True:
            self._wakeup.wait(timeout=0.5)
            self._wakeup.clear()
            with self._lock:
                if self._stop:
                    return
                unity = self._pending_unity
                self._pending_unity = False
                vol = self._pending_volume
                self._pending_volume = None
                mute = self._pending_mute
                self._pending_mute = None
                duo = self._pending_duo
                self._pending_duo = None
                mv = dict(self._pending_mv)
                self._pending_mv.clear()

            if unity:
                try:
                    set_audio_stream_unity()
                except Exception:
                    pass
            if duo is not None:  # nosec B607 B603
                try:
                    duo[0].ctl("volume", str(duo[1]))
                except Exception:
                    pass
            if vol is not None:
                try:
                    set_audio_volume(vol)
                except Exception:
                    pass
            if mute is not None:
                try:
                    set_audio_mute(mute)
                except Exception:
                    pass
            for pci, (runner, pct) in mv.items():
                try:
                    runner.set_volume(pci, pct)
                except Exception:
                    pass


def default_sink_issue():
    """Return a hint when the default output is muted or at 0%, else None."""
    try:
        out = subprocess.check_output(
            ["wpctl", "get-volume", "@DEFAULT_AUDIO_SINK@"], text=True, stderr=subprocess.DEVNULL
        ).strip()
        vol_m = re.search(r"Volume:\s*([0-9.]+)", out)
        if vol_m:
            if "MUTED" in out.upper():
                return "default audio sink is muted"
            if float(vol_m.group(1)) <= 0.0:
                return "default audio sink is at 0%"
            return None
    except Exception:
        pass

    try:
        mute = subprocess.check_output(
            ["pactl", "get-sink-mute", "@DEFAULT_SINK@"], text=True, stderr=subprocess.DEVNULL
        )
        if "yes" in mute.lower():
            return "default audio sink is muted"
        vol = subprocess.check_output(
            ["pactl", "get-sink-volume", "@DEFAULT_SINK@"], text=True, stderr=subprocess.DEVNULL
        )
        vol_m = re.search(r"(\d+)%", vol)
        if vol_m and int(vol_m.group(1)) == 0:
            return "default audio sink is at 0%"
    except Exception:
        pass  # nosec B607 B603
    return None

