#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-2.0-only
"""Settings, card discovery, engine paths, and shared constants for EverLive."""

import json
import os
import re
import shutil
import signal
import stat
import subprocess  # nosec B404
import sys
import time
from statistics import median
from typing import Dict, List, Optional, Sequence, Tuple

_HERE = os.path.dirname(os.path.abspath(__file__))
if _HERE not in sys.path:
    sys.path.insert(0, _HERE)

import app_integrations  # noqa: F401
import card_profile
import everlive_cam  # noqa: F401
import everlive_multi  # noqa: F401
import everlive_onboarding
import everlive_recorder
import service_manager  # noqa: F401
import ui_theme  # noqa: F401
from card_profile import CAP_EDID, detect_card_profile, identify_pci_card  # noqa: F401
from everlive_client import (  # noqa: F401
    EverLiveIpcClient,
    paused_state as handoff_paused_state,
    probe as ipc_probe,
)
from ui_widgets import (  # noqa: F401
    ElidingLabel,
    IconButton,
    SegmentedControl,
    StatusChip,
    StatusDot,
    ToggleRow,
    ToggleSwitch,
)


def _ev(name: str, default):
    """Resolve ``name`` through ``everlive_viewer`` when loaded so test patches apply."""
    mod = sys.modules.get("everlive_viewer")
    if mod is not None and hasattr(mod, name):
        return getattr(mod, name)
    return default


def _set_stylesheet_cached(widget, css: str) -> None:
    """Apply QSS only when it changed to avoid redundant style reparses."""
    if widget.styleSheet() != css:
        widget.setStyleSheet(css)


_VALID_BDF_RE = re.compile(r"^[0-9a-f]{4}:[0-9a-f]{2}:[0-9a-f]{2}\.[0-7]$")


def _trusted_helper(path: str) -> bool:
    """Return True only when ``path`` is a root-owned non-writable /usr binary."""
    if not path or os.path.islink(path):
        return False
    try:
        real = os.path.realpath(path)
        st = os.lstat(path)
    except OSError:
        return False
    if not (real == "/usr" or real.startswith("/usr/")):
        return False
    if not stat.S_ISREG(st.st_mode):
        return False
    if st.st_uid != 0 or (st.st_mode & 0o022) != 0:
        return False
    return os.access(path, os.X_OK)


def _read_repo_version() -> str:
    version_file = os.path.join(
        os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__)))),
        "VERSION",
    )
    try:
        with open(version_file, encoding="utf-8") as fh:
            ver = fh.read().strip()
            if ver:
                return ver
    except OSError:
        pass
    return "2.2.0"


__version__ = _read_repo_version()

CONFIG_DIR = os.path.expanduser("~/.config/everlive")
CONFIG_FILE = os.path.join(CONFIG_DIR, "settings.json")

GC573_VENDOR_ID = "0x1461"
GC573_DEVICE_IDS = {"0x0054", "0x0055"}
GC570D_SUBSYSTEM_ID = "0x5700"
GC573_SUBSYSTEM_ID = "0x5730"
MODEL_GC573 = "gc573"
MODEL_GC570D = "gc570d"
MODEL_HWSUHD = "hwsuhd"
MODEL_GC553G2 = "gc553g2"
MODEL_NAMES = {
    MODEL_GC573: "GC573 • LIVE GAMER 4K",
    MODEL_GC570D: "GC570D • LIVE GAMER DUO",
    MODEL_HWSUHD: "HWS UHD • 4K60 CAPTURE",
    MODEL_GC553G2: "GC553G2 • LIVE GAMER ULTRA 2.1",
}
# HWS UHD family (ACASIS VS2583): its own engine in tools/openhws-userd.
HWSUHD_PCI_IDS = {
    ("0x8888", "0x8581"),
    ("0x8888", "0x85a1"),
    ("0x8888", "0x8591"),
    ("0x1f33", "0x8581"),
}
HWSUHD_SUBSYSTEM_ID = "0x0007"

try:
    from . import gc553g2_control as _gc553g2_control
except Exception:
    try:
        import gc553g2_control as _gc553g2_control
    except Exception:
        _gc553g2_control = None
try:
    from card_profile_data import (
        DEFAULT_LOOPBACK_NODES,
        ENGINE_SHORTCUTS,  # noqa: F401
        HUB_SHORTCUTS,  # noqa: F401
    )
except ImportError:
    from .card_profile_data import (
        DEFAULT_LOOPBACK_NODES,
        ENGINE_SHORTCUTS,  # noqa: F401
        HUB_SHORTCUTS,  # noqa: F401
    )

ENGINE_VFIO_TEXT = "● Userspace VFIO"
V4L2_DEFAULT_DEVICE = DEFAULT_LOOPBACK_NODES[0]
# One breakpoint for the compact header label and compact chrome.
HEADER_COMPACT_WIDTH = 1340
# The EDID readout is the first telemetry detail to run out of room.
DECK_EDID_WIDTH = 1440
V4L2_DUO_SECOND_DEVICE = DEFAULT_LOOPBACK_NODES[1]
AUDIO_TAP_NODE = "everlive-capture-audio"

ASPECT_OPTIONS = [
    ("Auto (Native HDMI)", "auto"),
    ("16:9 Anamorphic (RetroTINK / OSSC)", "16:9"),
    ("4:3 Retro", "4:3"),
    ("Stretch to Fill", "stretch"),
]
ASPECT_KEYS = {key for _, key in ASPECT_OPTIONS}

OSD_POSITIONS = ("top", "bottom")
OSD_POSITION_OPTIONS = [
    ("Top", "top"),
    ("Bottom", "bottom"),
]
OSD_POSITION_ALIASES = {
    "tr": "top",
    "tl": "top",
    "top-right": "top",
    "top-left": "top",
    "br": "bottom",
    "bl": "bottom",
    "bottom-right": "bottom",
    "bottom-left": "bottom",
}


def normalize_osd_position(pos: str) -> str:
    pos = OSD_POSITION_ALIASES.get(pos, pos)
    return pos if pos in OSD_POSITIONS else "top"


SCALE_OPTIONS = [
    ("Aspect Fit (Bilinear)", "fit"),
    ("Integer Scale (Nearest)", "integer"),
]
SCALE_MODES = {key for _, key in SCALE_OPTIONS}

# lsfg-vk frame generation (gc573_user_streamer --framegen).
FRAMEGEN_OPTIONS = [
    ("Off — Native Ultra-Low Latency", "off"),
    ("2× Frame Gen", "2x"),
    ("3× Frame Gen", "3x"),
    ("4× Frame Gen", "4x"),
]
FRAMEGEN_KEYS = {key for _, key in FRAMEGEN_OPTIONS}

FRAMEGEN_BACKEND_OPTIONS = [
    ("LSFG-VK (External, Beta)", "lsfg"),
    ("EverLive Native (Vulkan Compute, Experimental)", "native"),
]

HUD_PROTECT_OPTIONS = [
    ("Auto Heuristic", "auto"),
    ("Crosshair Guard", "crosshair"),
    ("Bottom Subtitles", "subtitles"),
    ("4 Corner Zones", "corners"),
    ("Crosshair + Corners", "all"),
]

# Older settings files / scripts used 60to120/30to60 or shader-pipeline names.
# Map them onto the 2x/3x/4x multiplier + dedup flag.
FRAMEGEN_ALIASES = {
    "60to120": "2x",
    "30to60": "2x",
    "30to90": "3x",
    "30to120": "4x",
    "interp": "2x",
    "interpolation": "2x",
    "60": "2x",
    "120": "2x",
    "adaptive": "2x",
    "max": "2x",  # nosec B110
    "maxhz": "2x",
    "30": "2x",
    "ps5": "2x",
    "none": "off",
    "native": "off",
}

# Hardware EDID profiles understood by gc573_user_streamer --edid.
EDID_PROFILES = [
    ("Default (4K60 / 1440p120 HDR)", "default"),
    ("Force 1440p @ 120 Hz", "1440p120"),
    ("Force 1080p @ 240 Hz", "1080p240"),
    ("Load Custom EDID (.bin)...", "custom"),
]
EDID_PROFILE_KEYS = {key for _, key in EDID_PROFILES if key != "custom"}

# Playback layouts understood by gc573_user_streamer --audio-channels.
AUDIO_CHANNEL_MODES = [
    ("Auto (HDMI Source)", "auto"),
    ("Stereo (BS.775 Downmix)", "stereo"),
    ("5.1 Surround", "5.1"),
    ("7.1 Surround", "7.1"),
]
AUDIO_CHANNEL_KEYS = {key for _, key in AUDIO_CHANNEL_MODES}

DEFAULT_SETTINGS = {
    "v4l2_loopback": False,
    "aspect_ratio": "auto",
    "osd_enabled": True,
    "osd_position": "top",
    "quicknav_enabled": True,
    "quicknav_fs_only": False,
    "audio_tap": False,
    "hdr_tonemap": True,
    "hdr_exposure": 0.0,
    "scale_mode": "fit",
    "audio_channels": "auto",
    "fg_hud_preset": "auto",
    "framegen_mode": "off",
    "fg_multiplier": 2,
    "fg_backend": "lsfg",
    "fg_dedup": False,
    "fg_flow_scale": 1.0,
    "fg_perf_mode": False,
    "fg_low_latency": True,
    "uvc_framegen": False,
    "uvc_fg_backend": "native",
    "uvc_fg_multiplier": 2,
    "uvc_fg_dedup": True,
    "uvc_fullscreen_stats": True,
    "minimize_to_tray": True,
    "duo_input": 0,
    "duo_edid_bridge": True,
    "popout_window": False,
    "ui_mode": "simple",
    "rec_fps": "auto",
    "rec_source": "auto",
    "rec_encoder": "auto",
    "rec_quality": "high",
    "rec_format": "mkv",
    "rec_audio": "everlive",
    "rec_dir": "",
}


def load_settings() -> dict:
    data = {}
    if os.path.isfile(CONFIG_FILE):
        try:
            with open(CONFIG_FILE, "r") as f:
                loaded = json.load(f)
            if isinstance(loaded, dict):
                data = loaded
        except Exception:
            pass

    settings = dict(DEFAULT_SETTINGS)
    settings.update(data)
    if not isinstance(settings.get("v4l2_loopback"), bool):
        settings["v4l2_loopback"] = False
    if not isinstance(settings.get("minimize_to_tray"), bool):
        settings["minimize_to_tray"] = True
    if settings.get("aspect_ratio") not in ASPECT_KEYS:
        settings["aspect_ratio"] = "auto"
    if not isinstance(settings.get("osd_enabled"), bool):
        settings["osd_enabled"] = True
    settings["osd_position"] = normalize_osd_position(settings.get("osd_position"))
    if not isinstance(settings.get("audio_tap"), bool):
        settings["audio_tap"] = False
    if not isinstance(settings.get("hdr_tonemap"), bool):
        settings["hdr_tonemap"] = True
    if not isinstance(settings.get("hdr_exposure"), (int, float)):
        settings["hdr_exposure"] = 0.0
    settings["hdr_exposure"] = max(-2.0, min(2.0, float(settings["hdr_exposure"])))
    if settings.get("scale_mode") not in SCALE_MODES:
        settings["scale_mode"] = "fit"
    if settings.get("audio_channels") not in AUDIO_CHANNEL_KEYS:
        settings["audio_channels"] = "auto"
    # lsfg-vk frame generation.  Migrate legacy 60to120/30to60 & shader-era keys.
    raw_fg = str(settings.get("framegen_mode", "off")).lower()
    if "fg_dedup" not in data and raw_fg in (
        "30to60",
        "30to90",
        "30to120",
        "30",
        "ps5",
        "adaptive",
        "max",
        "maxhz",
    ):
        settings["fg_dedup"] = True
    fg_mode = FRAMEGEN_ALIASES.get(raw_fg, raw_fg)
    if fg_mode not in FRAMEGEN_KEYS:
        fg_mode = "off"
    settings["framegen_mode"] = fg_mode
    if fg_mode in ("2x", "3x", "4x"):
        settings["fg_multiplier"] = int(fg_mode[0])
    else:
        try:
            mult_val = int(settings.get("fg_multiplier", 2))
            settings["fg_multiplier"] = max(2, min(4, mult_val))  # nosec B110
        except (TypeError, ValueError):
            settings["fg_multiplier"] = 2
    if not isinstance(settings.get("fg_dedup"), bool):
        settings["fg_dedup"] = False
    try:
        settings["fg_flow_scale"] = max(0.5, min(1.0, float(settings.get("fg_flow_scale", 1.0))))
    except (TypeError, ValueError):
        settings["fg_flow_scale"] = 1.0
    if not isinstance(settings.get("fg_perf_mode"), bool):
        settings["fg_perf_mode"] = False
    if not isinstance(settings.get("fg_low_latency"), bool):
        settings["fg_low_latency"] = True
    if str(settings.get("uvc_fg_backend", "native")).lower() not in ("native", "lsfg"):
        settings["uvc_fg_backend"] = "native"
    else:
        settings["uvc_fg_backend"] = str(settings.get("uvc_fg_backend", "native")).lower()
    try:
        settings["uvc_fg_multiplier"] = max(2, min(4, int(settings.get("uvc_fg_multiplier", 2))))
    except (TypeError, ValueError):
        settings["uvc_fg_multiplier"] = 2
    if not isinstance(settings.get("uvc_fg_dedup"), bool):
        settings["uvc_fg_dedup"] = True
    # The OpenGL shader pipeline (HUD protection, CAS) no longer exists.
    for stale in ("framegen_hud_protect", "cas_enabled", "cas_strength"):
        settings.pop(stale, None)
    if settings.get("duo_input") not in (0, 1):
        settings["duo_input"] = 0
    if not isinstance(settings.get("duo_edid_bridge"), bool):
        settings["duo_edid_bridge"] = True
    if not isinstance(settings.get("popout_window"), bool):
        settings["popout_window"] = False
    if settings.get("ui_mode") not in ("simple", "advanced"):
        settings["ui_mode"] = "simple"
    if settings.get("rec_fps") not in everlive_recorder.REC_FPS_KEYS:
        settings["rec_fps"] = "auto"
    if settings.get("rec_source") not in everlive_recorder.REC_SOURCE_KEYS:
        settings["rec_source"] = "auto"
    if settings.get("rec_encoder") not in everlive_recorder.REC_ENCODER_KEYS:
        settings["rec_encoder"] = "auto"
    if settings.get("rec_quality") not in everlive_recorder.REC_QUALITY_KEYS:
        settings["rec_quality"] = "high"
    if settings.get("rec_format") not in everlive_recorder.REC_FORMAT_KEYS:
        settings["rec_format"] = "mkv"
    if settings.get("rec_audio") not in everlive_recorder.REC_AUDIO_KEYS:
        settings["rec_audio"] = "everlive"
    if not isinstance(settings.get("rec_dir"), str):
        settings["rec_dir"] = ""
    # "bitstream" used to be a separate EDID profile.  Every built-in profile
    # now advertises AC-3/DTS, so old settings migrate to the unified default.
    if settings.get("edid_profile") == "bitstream":
        settings["edid_profile"] = "default"
    return settings


def save_settings(data: dict):
    try:
        os.makedirs(CONFIG_DIR, exist_ok=True)
        cur = load_settings()
        cur.update(data)
        with open(CONFIG_FILE, "w") as f:
            json.dump(cur, f, indent=2)
    except Exception:
        pass


def _resolve_lsfg_dll(candidate: str) -> str:
    """Resolve a candidate shader DLL path for lsfg-vk 2.x.

    If a stale config or env var points at Windows ``Lossless.dll``, prefer a
    sibling ``lsfg-vk.dll`` (from Steam's ``lsfg-vk`` beta branch) and reject
    bare ``Lossless.dll`` which lacks the precompiled Vulkan SPIR-V shaders.
    """
    if not candidate:
        return ""
    if os.path.basename(candidate).lower() == "lossless.dll":
        sibling = os.path.join(os.path.dirname(candidate), "lsfg-vk.dll")
        if os.path.isfile(sibling) and os.access(sibling, os.R_OK):
            return sibling
        return ""
    if os.path.isfile(candidate) and os.access(candidate, os.R_OK):
        return candidate
    return ""


def _lsfg_dll_from_conf(path: str) -> str:
    """Return the ``dll = "..."`` value from lsfg-vk's conf.toml, if usable."""
    try:
        with open(path, "r", errors="ignore") as f:
            for raw in f:
                line = raw.lstrip()
                if not line.lower().startswith("dll"):
                    continue
                first = line.find('"')
                if first < 0:
                    continue
                last = line.find('"', first + 1)
                if last < 0:
                    continue
                resolved = _resolve_lsfg_dll(line[first + 1 : last])
                if resolved:
                    return resolved
    except OSError:
        pass
    return ""


def _lsfg_dll_from_libraryfolders(path: str) -> Tuple[str, bool]:
    """Scan a Steam libraryfolders.vdf for a Lossless Scaling install across all library paths.

    Returns ``(lsfg_vk_dll_path, legacy_lossless_dll_found)``.
    """
    try:
        with open(path, "r", errors="ignore") as f:
            body = f.read()
    except OSError:
        return "", False

    legacy_found = False
    lowered = body.lower()
    pos = 0
    found_candidate = ""
    while True:
        pos = lowered.find('"path"', pos)
        if pos < 0:
            break
        pos += len('"path"')
        first = body.find('"', pos)
        if first < 0:
            break
        last = body.find('"', first + 1)
        if last < 0:
            break
        library = body[first + 1 : last].replace("\\", "/")
        game_dir = os.path.join(library, "steamapps", "common", "Lossless Scaling")
        candidate = os.path.join(game_dir, "lsfg-vk.dll")
        if os.path.isfile(candidate) and os.access(candidate, os.R_OK):
            return candidate, True
        legacy = os.path.join(game_dir, "Lossless.dll")
        if os.path.isfile(legacy) and os.access(legacy, os.R_OK):
            legacy_found = True
        pos = last + 1

    return found_candidate, legacy_found


def probe_lsfg_vk() -> Dict[str, object]:
    """Locate the lsfg-vk Vulkan layer and lsfg-vk.dll without running tools.

    Mirrors ``everlive_fg_probe_system()`` in ``everlive_framegen.c`` so the Hub
    can show readiness before a stream is even started, and after the user
    installs the layer or enables the Steam beta while the Hub stays open.
    """
    layer_dir = ""
    home = os.path.expanduser("~")
    xdg_data = os.environ.get("XDG_DATA_HOME") or os.path.join(home, ".local", "share")
    search = [
        "/usr/share/vulkan/implicit_layer.d",
        "/etc/vulkan/implicit_layer.d",
        os.path.join(xdg_data, "vulkan", "implicit_layer.d"),
    ]
    for directory in search:
        try:
            for name in os.listdir(directory):
                lower = name.lower()
                if not lower.endswith(".json"):
                    continue
                hit = "lsfg" in lower
                if not hit:
                    try:
                        with open(os.path.join(directory, name), "r", errors="ignore") as f:
                            body = f.read().lower()
                        hit = "lsfg" in body or "lossless" in body
                    except OSError:
                        pass
                if hit:
                    layer_dir = directory
                    break
        except OSError:
            continue
        if layer_dir:
            break

    dll_path = _resolve_lsfg_dll(os.environ.get("LSFGVK_DLL_PATH") or "")
    legacy_dll_found = False
    if not dll_path:
        xdg_cfg = os.environ.get("XDG_CONFIG_HOME") or os.path.join(home, ".config")
        dll_path = _lsfg_dll_from_conf(os.path.join(xdg_cfg, "lsfg-vk", "conf.toml"))
    if not dll_path:
        for root in ("~/.local/share/Steam", "~/.steam/steam"):
            base = os.path.expanduser(root)
            game_dir = os.path.join(base, "steamapps", "common", "Lossless Scaling")
            candidate = os.path.join(game_dir, "lsfg-vk.dll")
            if os.path.isfile(candidate) and os.access(candidate, os.R_OK):
                dll_path = candidate
                break
            legacy = os.path.join(game_dir, "Lossless.dll")
            if os.path.isfile(legacy) and os.access(legacy, os.R_OK):
                legacy_dll_found = True
            dll_path, vdf_legacy = _lsfg_dll_from_libraryfolders(
                os.path.join(base, "steamapps", "libraryfolders.vdf")
            )
            if vdf_legacy:
                legacy_dll_found = True
            if dll_path:
                break

    return {
        "layer_found": bool(layer_dir),
        "dll_found": bool(dll_path),
        "legacy_dll_found": legacy_dll_found,
        "layer_dir": layer_dir,
        "dll_path": dll_path,
    }


def probe_native_fg() -> Dict[str, object]:
    """Locate EverLive's built-in Vulkan compute framegen layer library."""
    tools_dir = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
    candidates = (
        os.path.join(tools_dir, "opengc573-userd", "libeverlive-fg-native.so"),
        os.path.join(tools_dir, "libeverlive-core", "libeverlive-fg-native.so"),
        "/usr/local/lib/libeverlive-fg-native.so",
        "/usr/lib/libeverlive-fg-native.so",
    )
    for cand in candidates:
        if os.path.isfile(cand) and os.access(cand, os.R_OK):
            return {"ready": True, "lib_path": os.path.realpath(cand)}
    return {"ready": False, "lib_path": ""}


def _env_append_token(env: Dict[str, str], name: str, token: str) -> None:
    if not token:
        return
    cur = env.get(name, "")
    parts = [p for p in cur.split(":") if p]
    if token not in parts:
        parts.append(token)
    env[name] = ":".join(parts)


def prepare_native_fg_env(
    env: Dict[str, str],
    *,
    lib_path: str,
    multiplier: int = 2,
    flow_scale: float = 1.0,
    perf_mode: bool = False,
    hud_preset: str = "auto",
) -> str:
    """Write the native FG Vulkan layer manifest and populate ``env``."""
    home = os.path.expanduser("~")
    xdg_cfg = env.get("XDG_CONFIG_HOME") or os.path.join(home, ".config")
    layer_dir = os.path.join(xdg_cfg, "everlive", "vk_layers")
    os.makedirs(layer_dir, exist_ok=True)
    json_path = os.path.join(layer_dir, "VkLayer_EVERLIVE_fg_native.json")
    manifest = {
        "file_format_version": "1.1.0",
        "layer": {
            "name": "VK_LAYER_EVERLIVE_fg_native",
            "description": "EverLive Native Vulkan Compute Frame Generation",
            "implementation_version": "1",
            "library_path": lib_path,
            "type": "GLOBAL",
            "api_version": "1.1.0",
        },
    }
    with open(json_path, "w", encoding="utf-8") as fh:
        json.dump(manifest, fh, indent=2)
        fh.write("\n")

    mult = max(2, min(4, int(multiplier)))
    scale = max(0.5, min(1.0, float(flow_scale)))
    hud_map = {"auto": "0", "crosshair": "1", "subtitles": "2", "corners": "3", "all": "4"}

    env.pop("DISABLE_EVERLIVE_FG_NATIVE", None)
    env["DISABLE_LSFGVK"] = "1"
    env["EVERLIVE_FG_NATIVE"] = "1"
    env["EVERLIVE_FG_NATIVE_MULT"] = str(mult)
    env["EVERLIVE_FG_NATIVE_FLOW_SCALE"] = f"{scale:.2f}"
    env["EVERLIVE_FG_NATIVE_PERF"] = "1" if perf_mode else "0"
    env["EVERLIVE_FG_HUD_PRESET"] = hud_map.get(str(hud_preset).lower(), "0")
    _env_append_token(env, "VK_ADD_LAYER_PATH", layer_dir)
    _env_append_token(env, "VK_INSTANCE_LAYERS", "VK_LAYER_EVERLIVE_fg_native")
    return layer_dir


def _read_uvc_frame_differences(fd, differences):
    with os.fdopen(fd, "rb") as stream:
        for line in stream:
            if line.startswith(b"lavfi.signalstats.YDIF="):
                try:
                    differences.append((time.monotonic(), float(line.split(b"=", 1)[1])))
                except ValueError:
                    continue


def _estimate_uvc_game_fps(differences, capture_fps):
    """Return an estimate only for a sustained alternating repeat at 60 Hz."""
    if not capture_fps or not 59 <= capture_fps <= 61 or len(differences) < 60:
        return None
    if time.monotonic() - differences[-1][0] > 2:
        return None
    samples = [diff for _, diff in differences[-120:]]
    even, odd = samples[::2], samples[1::2]
    low, high = (even, odd) if median(even) < median(odd) else (odd, even)
    if median(high) < 0.5 or median(low) > median(high) * 0.35:
        return None
    pairs = list(zip(low, high, strict=False))
    repeated = sum(change >= 0.35 and repeat <= change * 0.40 for repeat, change in pairs)
    return capture_fps / 2 if repeated >= len(pairs) * 0.75 else None


def _read_nvidia_metrics():
    try:
        data = subprocess.check_output(
            [
                "nvidia-smi",
                "--query-gpu=utilization.gpu,memory.used,memory.total",
                "--format=csv,noheader,nounits",
            ],
            text=True,
            stderr=subprocess.DEVNULL,
            timeout=1.5,
        )
        rows = data.strip().splitlines()
        if len(rows) == 1:
            gpu, used, total = (int(field.strip()) for field in rows[0].split(","))
            return {"gpu_pct": gpu, "vram_used_gb": used / 1024, "vram_total_gb": total / 1024}
    except (OSError, ValueError, subprocess.SubprocessError):
        pass
    return {}


def _read_sysfs(path: str) -> str:
    try:
        with open(path, "r") as f:
            return f.read().strip()
    except OSError:
        return ""


def _identify_card(dev: str) -> Optional[str]:
    """Model slug for a supported capture card at sysfs path ``dev``."""
    return identify_pci_card(dev)


def detect_capture_cards(include_usb: bool = False) -> List[Dict[str, Optional[str]]]:
    """Return PCIe cards in address order, optionally followed by USB cards.

    GC573 (Live Gamer 4K) and GC570D (Live Gamer DUO) both use PCI device
    1461:0054.  Only ``subsystem_device`` separates them: 0x5730 is the GC573
    and 0x5700 is the GC570D.  The BOLT (1461:0055) is always a GC573-class
    device.  HWS UHD cards have no kernel-mode path in EverLive: they are
    either on vfio-pci ("vfio") or still need binding ("unknown").
    In VFIO mode there is intentionally no /dev/video* node and no ALSA card;
    the userspace engine owns the device instead.
    """
    import glob

    cards: List[Dict[str, Optional[str]]] = []
    for dev in sorted(glob.glob("/sys/bus/pci/devices/*")):
        model = _identify_card(dev)
        if model is None:
            continue
        driver = None
        mode = "unknown"
        driver_link = os.path.join(dev, "driver")
        try:
            if os.path.islink(driver_link):
                driver = os.path.basename(os.path.realpath(driver_link))
                if driver == "vfio-pci":
                    mode = "vfio"
                elif model != MODEL_HWSUHD and driver in ("open_gc573", "gc570d"):
                    mode = "kernel"
        except OSError:
            pass
        subsystem = _read_sysfs(os.path.join(dev, "subsystem_device")).lower()
        cards.append(
            {
                "mode": mode,
                "driver": driver,
                "pci": os.path.basename(dev),
                "subsystem": subsystem or None,
                "model": model,
            }
        )
    if include_usb and _gc553g2_control is not None:
        for device in _gc553g2_control.find_gc553g2_devices():
            cards.append(
                {
                    "mode": "uvc",
                    "driver": "uvcvideo",
                    "pci": None,
                    "subsystem": None,
                    "model": MODEL_GC553G2,
                    "usb_port": device.name,
                }
            )
    return cards


def card_selection_id(card: Dict[str, Optional[str]]) -> Optional[str]:
    port = card.get("usb_port")
    return f"usb:{port}" if port else card.get("pci")


def card_display_name(card: Dict[str, Optional[str]]) -> str:
    """Short selector label, e.g. "GC573 · 85:00.0"."""
    short = card_profile.card_short_name(card.get("model"))
    if card.get("usb_port"):
        return f"{short} · USB {card['usb_port']}"
    pci = card.get("pci") or ""
    if pci.startswith("0000:"):
        pci = pci[5:]
    return f"{short} · {pci}"


def card_picker_label(card: Dict[str, Optional[str]]) -> str:
    """Clean dropdown label: ``"<short_name> · <friendly_name>"``."""
    model = str(card.get("model") or "").strip()
    if model:
        prof = card_profile.static_profile(model)
        if prof.model == model.lower() and prof.display_name:
            return prof.display_name
    short = card_profile.card_short_name(model or None)
    if short:
        return short
    return str(card.get("pci") or "Capture Card")


def card_slot_tag(
    card: Dict[str, Optional[str]],
    cards: Optional[Sequence[Dict[str, Optional[str]]]] = None,
) -> str:
    """Short slot/bus tag: ``"06:00.0"`` (or ``"USB"`` for USB cards)."""
    if (
        card.get("usb_port")
        or str(card.get("bus") or "").lower() == "usb"
        or str(card.get("mode") or "").lower() == "uvc"
    ):
        return "USB"
    pci = str(card.get("pci") or "").strip()
    if not pci:
        return ""
    domains = set()
    for entry in cards or ():
        epci = str(entry.get("pci") or "").strip()
        if ":" in epci:
            domains.add(epci.split(":", 1)[0].lower())
    if len(domains) <= 1 and pci.startswith("0000:"):
        return pci[5:]
    return pci


def card_bound_state_label(card: Dict[str, Optional[str]]) -> Tuple[str, str]:  # nosec B603
    """Return ``(bound_state, driver_name)`` for a detected card dict."""  # nosec B110
    mode = str(card.get("mode") or "unknown").lower()
    driver = str(card.get("driver") or "").strip()
    if mode == "vfio":
        return "VFIO", driver or "vfio-pci"
    if mode == "kernel":
        return "Kernel", driver or "kernel"
    if mode == "uvc":
        return "USB UVC", driver or "uvcvideo"
    if driver:
        return "Not VFIO", driver
    return "Unbound", "no driver"


def card_doctor_hint(
    card: Dict[str, Optional[str]],
    *,
    error: str = "",
    doctor_checks: Optional[Sequence[Dict[str, str]]] = None,
) -> str:
    """Return an actionable ``everlive-ctl doctor`` hint for a card, or ``""``."""
    pci = str(card.get("pci") or "").strip().lower()
    short_pci = pci[5:] if pci.startswith("0000:") else pci
    mode = str(card.get("mode") or "unknown").lower()
    is_pci = bool(pci) and mode != "uvc"

    if doctor_checks:
        host_ids = {
            "kernel.iommu",
            "kernel.vfio_pci",
            "user.video_group",
            "user.memlock",
            "ipc.runtime_dir",
            "ipc.framestore_shm",
        }
        failing = [chk for chk in doctor_checks if str(chk.get("status") or "").lower() == "fail"]
        for chk in failing:
            hay = " ".join(str(chk.get(k) or "") for k in ("detail", "summary", "fix")).lower()
            if (pci and pci in hay) or (short_pci and short_pci in hay):
                return str(chk.get("fix") or chk.get("detail") or chk.get("summary") or "").strip()
        if is_pci:
            for chk in failing:
                if str(chk.get("id") or "") in host_ids:
                    return str(
                        chk.get("fix") or chk.get("detail") or chk.get("summary") or ""
                    ).strip()

    err_clean = str(error or "").strip()
    if err_clean:
        perm = everlive_onboarding.classify_permission_failure(err_clean)
        if perm is not None and perm.fix_command:
            return f"Run 'everlive-ctl doctor' ({perm.fix_command})"
        return "Run 'everlive-ctl doctor' for diagnostics"

    if is_pci and mode != "vfio":
        cmd = everlive_onboarding.bind_command_for_card(card)
        if cmd:
            return f"Run 'everlive-ctl doctor' or: sudo {' '.join(cmd)}"
        return "Run 'everlive-ctl doctor' to check VFIO binding"

    return ""


def format_card_switcher_item(
    card: Dict[str, Optional[str]],
    *,
    is_active: bool = False,
    recording_text: str = "",
    error: str = "",
    doctor_hint: Optional[str] = None,
    doctor_checks: Optional[Sequence[Dict[str, str]]] = None,
    cards: Optional[Sequence[Dict[str, Optional[str]]]] = None,
) -> Tuple[str, str]:
    """Return ``(item_text, tooltip_text)`` for a card-switcher entry."""
    base = card_display_name(card)
    bound, driver = card_bound_state_label(card)
    primary = card_picker_label(card)
    slot = card_slot_tag(card, cards=cards)
    parts = [primary]
    if slot:
        parts.append(slot)
    rec_clean = str(recording_text or "").strip()
    err_clean = str(error or "").strip()
    hint_clean = (
        card_doctor_hint(card, error=err_clean, doctor_checks=doctor_checks)
        if doctor_hint is None
        else str(doctor_hint or "").strip()
    )
    if rec_clean:
        parts.append(f"● {rec_clean}")
    if err_clean:  # nosec B607 B603
        short_err = err_clean if len(err_clean) <= 36 else f"{err_clean[:35]}…"
        parts.append(f"⚠ {short_err}")

    model_slug = str(card.get("model") or "")
    full_name = card_profile.static_profile(model_slug).display_name if model_slug else base
    ident = f"USB {card['usb_port']}" if card.get("usb_port") else (card.get("pci") or "")
    tip_lines = [f"{full_name} ({ident})" + (" · Active Hub card" if is_active else "")]
    tip_lines.append(f"Bound: {bound} · Driver: {driver}")
    if rec_clean:
        tip_lines.append(f"Recording: {rec_clean}")
    if err_clean:
        tip_lines.append(f"Error: {err_clean}")
    if hint_clean:
        tip_lines.append(f"Doctor hint: {hint_clean}")
    elif doctor_checks is not None:
        tip_lines.append("Doctor hint: OK (everlive-ctl doctor)")
    else:
        tip_lines.append("Doctor hint: Run 'everlive-ctl doctor' for diagnostics")
    return " · ".join(parts), "\n".join(tip_lines)


def format_tile_audio_state(  # nosec B607 B603
    *,
    audio_label: str = "",
    audio_present: bool = False,
    listening: bool = False,
    volume: int = 100,
    is_primary: bool = False,
    muted: bool = False,
) -> Tuple[str, str]:
    """Return ``(display_text, semantic_tone)`` for a multiview tile's audio."""
    lbl = str(audio_label or "").strip()
    vol = max(0, min(150, int(volume)))
    if is_primary:
        if muted or vol <= 0:  # nosec B607 B603
            if audio_present and lbl:
                return f"Muted · {lbl}", "warn"
            return "Muted", "idle"
        if audio_present:
            return f"{lbl or 'Audio'} · {vol}%", "active"
        return "No Audio", "idle"  # nosec B110
    if listening and vol > 0:
        if audio_present and lbl:
            return f"Listening {vol}% · {lbl}", "active"
        return f"Listening {vol}%", "active"
    if audio_present and lbl:
        return f"Muted · Rec: {lbl}", "idle"
    return "Muted · No Audio", "idle"


def format_tile_recording_badge(sources_progress: Sequence[Dict[str, object]]) -> Tuple[str, str]:
    """Aggregate per-source recording progress for one card tile."""
    active_items = [item for item in sources_progress if item.get("active")]
    errors: List[str] = []
    multi_src = len(sources_progress) > 1
    for item in sources_progress:
        err = str(item.get("error") or "").strip()
        if err:
            if multi_src and item.get("label"):
                errors.append(f"{item['label']}: {err}")
            else:  # nosec B110
                errors.append(err)
    rec_error = " | ".join(errors)

    if not active_items:
        return "", rec_error

    first = active_items[0]
    elapsed = str(first.get("elapsed") or "00:00")
    size = str(first.get("size") or "").strip()
    if len(active_items) == 1:
        badge = f"● REC {elapsed} · {size}" if size else f"● REC {elapsed}"
    else:
        badge = f"● REC {len(active_items)} inputs · {elapsed}"
        if size:
            badge += f" · {size}"
    return badge, rec_error


def summarize_take_results(
    take_stamp: str,
    entries: Sequence[Dict[str, object]],
    *,
    action: str = "start",
) -> Tuple[str, str, str]:
    """Summarize multi-card start or stop results as ``(title, detail, tone)``."""
    ok_items = [e for e in entries if e.get("ok")]
    fail_items = [e for e in entries if not e.get("ok")]
    stamp_part = f"Take {take_stamp} · " if take_stamp else ""

    def _fail_summary() -> str:
        parts = []
        for item in fail_items:
            lbl = str(item.get("label") or "Card")
            msg = str(item.get("message") or "failed")
            parts.append(f"{lbl}: {msg}")
        return "; ".join(parts)

    if action == "stop":
        if not entries:
            return "Recording Stopped", "Capture writer exited cleanly.", "idle"
        if not fail_items:
            saved = ", ".join(str(e.get("label") or "Card") for e in ok_items)
            return (
                "Recording Saved",
                f"{stamp_part}Stopped cleanly ({len(ok_items)}/{len(entries)}: {saved}).",
                "active",
            )
        if ok_items:
            return (
                "Recording Partially Saved",
                f"{stamp_part}{len(ok_items)}/{len(entries)} saved · Failed: {_fail_summary()}",
                "warn",
            )
        return (
            "Recording Stop Failed",
            f"{stamp_part}{_fail_summary()}",
            "danger",
        )

    if not entries:
        return "Recording Failed", "No recording sources available.", "danger"
    if not fail_items:
        started = ", ".join(str(e.get("label") or "Card") for e in ok_items)
        return (
            "Recording Started",
            f"{stamp_part}{len(ok_items)}/{len(entries)} active ({started}).",
            "active",
        )
    if ok_items:
        return (
            "Recording Partially Active",
            f"{stamp_part}{len(ok_items)}/{len(entries)} active · Failed: {_fail_summary()}",
            "warn",
        )
    return "Recording Failed", f"{stamp_part}{_fail_summary()}", "danger"


def format_card_switch_prompt(
    target_label: str,
    *,
    active_recordings: Sequence[str] = (),
    capture_running: bool = False,
    multiview_running: bool = False,
    take_stamp: str = "",
) -> Tuple[str, str]:
    """Return ``(dialog_title, dialog_body)`` for confirming a card switch."""
    if active_recordings:
        rec_lines = "\n".join(f"• {name}" for name in active_recordings)  # nosec B110
        take_line = f"Take: {take_stamp}\n\n" if take_stamp else ""
        body = (
            f"Recording is active on:\n{rec_lines}\n\n"
            f"{take_line}"
            f"Switching to {target_label} will stop and finalize all active recordings cleanly "
            "before changing cards."
        )
        return "Active Recording — Switch Capture Card?", body

    reasons: List[str] = []
    if capture_running:
        reasons.append("the current capture")  # nosec B110
    if multiview_running:
        reasons.append("Multiview")
    what = " and ".join(reasons) if reasons else "the current session"
    return (
        "Switch Capture Card",
        f"Switch to {target_label}?\n\nThis will stop {what}.",
    )


def select_capture_card(
    cards: List[Dict[str, Optional[str]]],
) -> Optional[Dict[str, Optional[str]]]:
    """Pick the card this session uses.

    1. ``EVERLIVE_CARD_PCI`` (play.sh exports the card it prepared),
    2. ``EVERLIVE_CARD`` model slug (gc573, gc570d, hwsuhd),
    3. the card chosen in the Hub's card selector (``card_pci`` setting),
    4. otherwise the first AVerMedia card, then an HWS UHD card.
    A choice that names a card which is not installed is ignored.
    """
    if not cards:
        return None
    by_pci = {card_selection_id(c): c for c in cards}
    pci = os.environ.get("EVERLIVE_CARD_PCI", "").strip()
    if pci in by_pci:
        return by_pci[pci]
    want = os.environ.get("EVERLIVE_CARD", "").strip().lower()
    for card in cards:
        if want and card["model"] == want:  # nosec B110
            return card
    saved = _ev("load_settings", load_settings)().get("card_pci")
    if isinstance(saved, str) and saved in by_pci:
        return by_pci[saved]
    for card in cards:
        if card["model"] != MODEL_HWSUHD:
            return card
    return cards[0]  # nosec B607 B603


def detect_gc573_driver() -> Dict[str, Optional[str]]:
    """Return the selected card's binding and model: vfio, kernel, or unknown."""
    result: Dict[str, Optional[str]] = {
        "mode": "unknown",
        "driver": None,
        "pci": None,
        "subsystem": None,
        "model": MODEL_GC573,
    }
    card = select_capture_card(detect_capture_cards(include_usb=True))
    if card is not None:
        result.update(card)
    return result


# Engines the Hub started for its multiview tiles.  They own other cards,
# so the single-engine checks below ("a streamer is already running",
# stopping a stale DUO daemon) must not see them.
_MULTIVIEW_PIDS: set = set()


def _proc_running(name_prefix: str, any_user: bool = False) -> bool:
    """Match /proc/<pid>/comm (15-char safe) without relying on pgrep.

    Only this user's processes count by default: an engine that belongs to
    another user is not ours to stop or wait for.  It releases the capture
    card on request instead (see everlive_handoff.h), so it must not block a
    launch from here.  Multiview engines (``_MULTIVIEW_PIDS``) are ignored.
    """
    try:
        pids = os.listdir("/proc")
    except OSError:  # nosec B110
        return False

    uid = os.getuid()
    for pid in pids:
        if not pid.isdigit() or int(pid) in _MULTIVIEW_PIDS:
            continue
        try:  # nosec B607 B603
            if not any_user and os.stat(f"/proc/{pid}").st_uid != uid:
                continue
            with open(f"/proc/{pid}/comm", "r") as f:
                if f.read().strip().startswith(name_prefix):
                    return True
        except OSError:
            pass
    return False


def userd_dir(model: str = MODEL_GC573) -> str:
    folder = card_profile.static_profile(model).engine_dir or "opengc573-userd"
    return os.path.normpath(os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", folder))


def userd_bin(name: str, model: str = MODEL_GC573) -> str:
    """Resolve an engine helper from the app tree or the system PATH.

    A source checkout keeps the binaries in ``tools/<engine>/``; a packaged or
    ``install.sh`` layout installs them into ``/usr/local/bin`` (or ``/usr/bin``)
    while the Hub itself lives under ``.../lib/everlive``.
    """
    local = os.path.join(_ev("userd_dir", userd_dir)(model), name)
    os_mod = _ev("os", os)
    if os_mod.path.isfile(local) and os_mod.access(local, os.X_OK):
        return local
    return _ev("shutil", shutil).which(name) or local


def engine_search_paths(name: str, model: str = MODEL_GC573) -> List[str]:
    """Return every path searched for ``name`` when launching the engine."""
    return everlive_onboarding.engine_search_paths(name, _ev("userd_dir", userd_dir)(model))


def _stop_vfio_daemon(wait_s: float = 0.8):
    """Release BAR0/VFIO before the userspace streamer starts."""
    for cmd in (
        ["systemctl", "--user", "stop", "everlive-userd"],
        ["pkill", "-x", "everlive_userd"],
        ["pkill", "-x", "opengc570d-userd"],
    ):
        try:
            subprocess.run(cmd, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)  # nosec B603 B607
        except Exception:  # nosec B110
            pass
    deadline = time.time() + wait_s
    while time.time() < deadline:
        if not (_proc_running("everlive_userd") or _proc_running("opengc570d-user")):
            return
        time.sleep(0.05)


def _format_rec_dir_display(path: str) -> str:
    """Shorten a recording directory path for display using '~' for $HOME."""
    raw = os.path.normpath(str(path or ""))
    home = os.path.normpath(os.path.expanduser("~"))
    if raw == home:
        return "~"
    if raw.startswith(home + os.sep):
        return "~" + raw[len(home) :]
    return raw


def _vfio_streamer_running(any_user: bool = False) -> bool:
    # The binaries are longer than 15 chars, so /proc/<pid>/comm is
    # truncated to "gc573_user_stre", "opengc570d-user", or "hws_user_stream".
    return (
        _proc_running("gc573_user_stre", any_user)
        or _proc_running("opengc570d-user", any_user)
        or _proc_running("hws_user_stream", any_user)
    )


def _terminate_vfio_streamers(remote_pid: Optional[int] = None) -> bool:
    """Send SIGTERM to this user's running VFIO streamer(s), skipping multiview."""
    prefixes = ("gc573_user_stre", "opengc570d-user", "hws_user_stream")
    uid = os.getuid()

    def _signal_if_matching(pid_int: int) -> bool:
        if pid_int <= 1 or pid_int in _MULTIVIEW_PIDS:
            return False
        try:
            if os.stat(f"/proc/{pid_int}").st_uid != uid:
                return False
            with open(f"/proc/{pid_int}/comm", "r") as f:
                comm = f.read().strip()
            if not comm.startswith(prefixes):
                return False
            os.kill(pid_int, signal.SIGTERM)
            return True
        except OSError:
            return False

    if isinstance(remote_pid, int) and remote_pid > 1:
        if _signal_if_matching(remote_pid):
            return True

    try:
        pids = os.listdir("/proc")
    except OSError:
        return False

    signaled = False
    for pid in pids:
        if not pid.isdigit():
            continue
        if _signal_if_matching(int(pid)):
            signaled = True
    return signaled


def _duo_service_active() -> bool:
    """True when the installed GC570D headless user unit is running."""
    try:
        out = subprocess.check_output(
            ["systemctl", "--user", "is-active", "opengc570d-userd"],
            text=True,
            stderr=subprocess.DEVNULL,
            timeout=2.0,
        )
    except Exception:
        return False
    return out.strip() == "active"


def _stop_duo_service() -> bool:
    """Stop the headless GC570D unit; True when it had been active."""
    if not _duo_service_active():
        return False
    try:
        subprocess.run(
            ["systemctl", "--user", "stop", "opengc570d-userd"],
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
            timeout=10.0,
        )
    except Exception:
        return False
    return True


def _start_duo_service():
    try:
        subprocess.run(
            ["systemctl", "--user", "start", "opengc570d-userd"],
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
            timeout=10.0,
        )
    except Exception:
        pass


def _raise_memlock_limit():
    """Raise the soft memlock limit to the existing hard limit.

    Native 4K frames need pinned VFIO memory.  The installed engine binaries
    carry cap_ipc_lock=+ep, so this is only a bounded fallback for systems
    where setcap is unavailable.  Never request an unlimited limit here.
    """
    try:
        import resource

        soft, hard = resource.getrlimit(resource.RLIMIT_MEMLOCK)
        if soft != hard:
            try:
                resource.setrlimit(resource.RLIMIT_MEMLOCK, (hard, hard))
            except (ValueError, OSError):
                pass
    except Exception:
        pass


try:
    from PySide6.QtWidgets import (
        QApplication,
        QMainWindow,
        QWidget,
        QVBoxLayout,
        QHBoxLayout,
        QGridLayout,
        QLabel,
        QPushButton,
        QComboBox,
        QCheckBox,
        QSlider,
        QFrame,
        QGroupBox,
        QMessageBox,
        QSizePolicy,
        QFileDialog,
        QSystemTrayIcon,
        QMenu,
        QDoubleSpinBox,
        QAbstractSpinBox,
        QStackedWidget,
        QScrollArea,
        QDialog,
        QLineEdit,
        QPlainTextEdit,
        QTextEdit,
        QGraphicsOpacityEffect,
        QListView,
        QStyle,
        QStyledItemDelegate,
    )
    from PySide6.QtCore import (
        Qt,
        QObject,
        QRunnable,
        QThreadPool,
        QTimer,
        Signal,
        QEvent,
        QUrl,
        QSize,
        QPoint,
        QRect,
        QRectF,
        QPointF,
        QProcess,
        QSocketNotifier,
    )
    from PySide6.QtGui import (
        QGuiApplication,
        QFont,
        QFontMetrics,
        QIcon,
        QColor,
        QKeySequence,
        QShortcut,
        QDesktopServices,
        QPixmap,
        QPainter,
        QAction,
        QPen,
        QBrush,
        QLinearGradient,
        QPainterPath,
        QImage,
        QRegion,
        QTextOption,
    )

    HAS_QT = True
except ImportError:
    HAS_QT = False
    QAbstractSpinBox = None
    QAction = None
    QApplication = None
    QBrush = None
    QCheckBox = None
    QColor = None
    QComboBox = None
    QDesktopServices = None
    QDialog = None
    QDoubleSpinBox = None
    QEvent = None
    QFileDialog = None
    QFont = None
    QFontMetrics = None
    QFrame = None
    QGraphicsOpacityEffect = None
    QGridLayout = None
    QGroupBox = None
    QGuiApplication = None
    QHBoxLayout = None
    QIcon = None
    QImage = None
    QKeySequence = None
    QLabel = None
    QLineEdit = None
    QLinearGradient = None
    QListView = None
    QMainWindow = None
    QMenu = None
    QMessageBox = None
    QObject = None
    QPainter = None
    QPainterPath = None
    QPen = None
    QPixmap = None
    QPlainTextEdit = None
    QPoint = None
    QPointF = None
    QProcess = None
    QPushButton = None
    QRect = None
    QRectF = None
    QRegion = None
    QRunnable = None
    QScrollArea = None
    QShortcut = None
    QSize = None
    QSizePolicy = None
    QSlider = None
    QSocketNotifier = None
    QStackedWidget = None
    QStyle = None
    QStyledItemDelegate = None
    QSystemTrayIcon = None
    QTextEdit = None
    QTextOption = None
    QThreadPool = None
    QTimer = None
    QUrl = None
    QVBoxLayout = None
    QWidget = None
    Qt = None
    Signal = None
