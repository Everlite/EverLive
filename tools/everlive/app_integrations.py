#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-2.0-only
"""Per-application virtual-camera launchers for the module-free path.

The engine publishes frames into the shared frame store.  A preload library
exposes those frames as a V4L2 node inside one process, so OBS, Discord or a
browser can use the camera without v4l2loopback.  This module creates separate
desktop shortcuts instead of setting a session-wide ``LD_PRELOAD``.
"""

from __future__ import annotations

import os
import shlex
import shutil
import subprocess
from dataclasses import dataclass
from pathlib import Path
from typing import List, Optional, Sequence, Tuple


DOCS_BASE_URL = "https://github.com/Everlite/EverLive/blob/main"
DOCS_OBS_RELPATH = "docs/OBS.md"
DOCS_TROUBLESHOOTING_RELPATH = "docs/TROUBLESHOOTING.md"
OBS_TROUBLESHOOTING_ANCHOR = "obs-shows-black-screen-on-startup"
OBS_GUIDE_URL = f"{DOCS_BASE_URL}/{DOCS_OBS_RELPATH}"
TROUBLESHOOTING_URL = f"{DOCS_BASE_URL}/{DOCS_TROUBLESHOOTING_RELPATH}"
OBS_TROUBLESHOOTING_URL = f"{TROUBLESHOOTING_URL}#{OBS_TROUBLESHOOTING_ANCHOR}"
DEFAULT_AUDIO_TAP_NODE = "everlive-capture-audio"


def application_dirs() -> Tuple[Path, ...]:
    return (
        Path.home() / ".local/share/applications",
        Path("/usr/local/share/applications"),
        Path("/usr/share/applications"),
        Path("/var/lib/flatpak/exports/share/applications"),
        Path.home() / ".local/share/flatpak/exports/share/applications",
        Path("/var/lib/snapd/desktop/applications"),
    )


# Exact desktop IDs and display names, plus a few stable prefixes.  Matching
# on arbitrary substrings catches Discord game activity entries and launchers
# such as "OBS Now Playing", which are not camera apps.
KNOWN_APPS = {
    "obs": (
        {"obs", "com.obsproject.studio"},
        (),
        {"obs studio"},
    ),
    "discord": (
        {"discord", "com.discordapp.discord"},
        (),
        {"discord"},
    ),
    "chrome": (
        {"google-chrome", "google-chrome-stable", "chrome"},
        ("google-chrome-",),
        {"google chrome"},
    ),
    "chromium": (
        {"chromium", "chromium-browser"},
        ("chromium-",),
        {"chromium"},
    ),
    "brave": (
        {"brave", "brave-browser", "com.brave.browser"},
        ("brave-browser-",),
        {"brave", "brave browser"},
    ),
    "zoom": (
        {"zoom", "us.zoom.zoom"},
        (),
        {"zoom"},
    ),
    "firefox": (
        {"firefox", "org.mozilla.firefox"},
        (),
        {"firefox"},
    ),
}


@dataclass(frozen=True)
class AppEntry:
    desktop_id: str
    name: str
    exec_line: str
    icon: str
    desktop_path: str
    flatpak: bool
    snap: bool

    @property
    def sandboxed(self) -> bool:
        return self.flatpak or self.snap

    @property
    def badge(self) -> str:
        if self.flatpak:
            return "Flatpak"
        if self.snap:
            return "Snap"
        return "Native"


def _parse_desktop(path: Path) -> Optional[AppEntry]:
    try:
        text = path.read_text(encoding="utf-8", errors="replace")
    except OSError:
        return None
    section = ""
    values = {}
    for raw in text.splitlines():
        line = raw.strip()
        if line.startswith("[") and line.endswith("]"):
            section = line[1:-1]
            continue
        if section != "Desktop Entry" or "=" not in line:
            continue
        key, value = line.split("=", 1)
        values.setdefault(key.strip(), value.strip())
    if values.get("Type", "Application") != "Application":
        return None
    if values.get("Hidden", "").lower() == "true":
        return None
    exec_line = values.get("Exec", "")
    if not exec_line:
        return None
    name = values.get("Name", path.stem)
    desktop_id = path.name
    flatpak = bool(values.get("X-Flatpak")) or "flatpak run" in exec_line
    snap = exec_line.startswith("snap run ") or "/snap/" in exec_line
    try_exec = values.get("TryExec", "")
    if try_exec and not shutil.which(try_exec) and not Path(try_exec).exists():
        return None
    return AppEntry(
        desktop_id=desktop_id,
        name=name,
        exec_line=exec_line,
        icon=values.get("Icon", ""),
        desktop_path=str(path),
        flatpak=flatpak,
        snap=snap,
    )


def _matches_known_app(entry: AppEntry) -> bool:
    stem = entry.desktop_id.lower()
    if stem.endswith(".desktop"):
        stem = stem[:-8]
    name = entry.name.lower()
    for ids, prefixes, names in KNOWN_APPS.values():
        if stem in ids or name in names:
            return True
        if any(stem.startswith(prefix) for prefix in prefixes):
            return True
    return False


def find_camera_apps() -> List[AppEntry]:
    """Return installed apps that commonly use a camera, best match first."""
    seen = set()
    apps: List[AppEntry] = []
    for directory in application_dirs():
        if not directory.is_dir():
            continue
        for path in sorted(directory.glob("*.desktop")):
            entry = _parse_desktop(path)
            if entry is None or not _matches_known_app(entry):
                continue
            key = entry.desktop_id.lower()
            if key in seen:
                continue
            seen.add(key)
            apps.append(entry)
    apps.sort(key=lambda app: (app.sandboxed, app.name.lower()))
    return apps


def find_preload_library(profile, extra_dirs: Sequence[str] = ()) -> Optional[str]:
    """Locate the card-specific LD_PRELOAD virtual-camera library."""
    library = getattr(profile, "preload_library", "")
    if not library:
        return None
    here = Path(__file__).resolve().parent
    # Prefer a build-tree library when running from source; installed trees
    # only have the library in the system library directory.
    candidates = [
        here.parent / "opengc573-userd" / library,
        here.parent / "opengc570d-userd" / library,
        here.parent / "openhws-userd" / library,
        Path("/usr/local/lib") / library,
        Path("/usr/lib") / library,
        Path("/usr/lib64") / library,
        Path.home() / ".local/lib" / library,
    ]
    candidates.extend(Path(directory) / library for directory in extra_dirs)
    for path in candidates:
        if path.is_file():
            return str(path)
    return None


def launcher_path(app: AppEntry) -> Path:
    return Path.home() / ".local/share/applications" / (f"{app.desktop_id}-everlive.desktop")


def launcher_exists(app: AppEntry) -> bool:
    return launcher_path(app).is_file()


def _desktop_escape(value: str) -> str:
    return value.replace("\\", "\\\\").replace("\n", "\\n")


def create_launcher(app: AppEntry, library: str) -> Tuple[bool, str]:
    if app.sandboxed:
        return False, (
            f"{app.name} is a {app.badge} app. LD_PRELOAD cannot cross its "
            "sandbox; install EverLive inside the sandbox or use the "
            "v4l2loopback node instead."
        )
    if not Path(library).is_file():
        return False, f"Preload library not found: {library}"
    path = launcher_path(app)
    path.parent.mkdir(parents=True, exist_ok=True)
    exec_line = f"env LD_PRELOAD={shlex.quote(library)} {app.exec_line}"
    content = (
        "[Desktop Entry]\n"
        "Type=Application\n"
        f"Name={_desktop_escape(app.name)} (EverLive Camera)\n"
        f"Comment=Launch {_desktop_escape(app.name)} with the EverLive "
        "virtual camera\n"
        f"Exec={_desktop_escape(exec_line)}\n"
        f"Icon={_desktop_escape(app.icon)}\n"
        "Terminal=false\n"
        "Categories=AudioVideo;Video;\n"
        "X-EverLive-Preload=true\n"
        f"X-EverLive-Base={_desktop_escape(app.desktop_path)}\n"
    )
    try:
        path.write_text(content, encoding="utf-8")
    except OSError as exc:
        return False, f"Could not write {path}: {exc}"
    _refresh_desktop_database()
    return True, f"Created {path.name} in the application menu."


def install_launchers(
    library: str,
    apps: Optional[Sequence[AppEntry]] = None,
) -> List[Tuple[AppEntry, bool, str]]:
    """Create camera shortcuts for every supported native app.

    Sandboxed (Flatpak/Snap) apps are reported as skipped because LD_PRELOAD
    cannot cross their runtime.  Existing shortcuts are left untouched so the
    installer and the Console Hub can be run in either order.
    """
    results: List[Tuple[AppEntry, bool, str]] = []
    for app in find_camera_apps() if apps is None else apps:
        if launcher_exists(app):
            results.append((app, True, "EverLive camera launcher already exists."))
            continue
        ok, message = create_launcher(app, library)
        results.append((app, ok, message))
    return results


def remove_launcher(app: AppEntry) -> Tuple[bool, str]:
    path = launcher_path(app)
    if not path.is_file():
        return False, "No EverLive shortcut exists for this app."
    try:
        if "X-EverLive-Preload=true" not in path.read_text(encoding="utf-8", errors="replace"):
            return False, "That shortcut was not created by EverLive."
    except OSError:
        return False, "Could not read the existing shortcut."
    try:
        path.unlink()
    except OSError as exc:
        return False, f"Could not remove {path}: {exc}"
    _refresh_desktop_database()
    return True, f"Removed {path.name}."


def _refresh_desktop_database() -> None:
    updater = shutil.which("update-desktop-database")
    if not updater:
        return
    try:
        subprocess.run(
            [updater, str(Path.home() / ".local/share/applications")],
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
            timeout=3.0,
        )
    except (OSError, subprocess.SubprocessError):
        pass


def launch_command(app: AppEntry, library: str, shm_name: Optional[str] = None) -> str:
    env_parts = []
    if shm_name:
        env_parts.append(f"EVERLIVE_SHM={shlex.quote(shm_name)}")
    env_parts.append(f"LD_PRELOAD={shlex.quote(library)}")
    return f"env {' '.join(env_parts)} {app.exec_line}"


def test_camera(
    library: str,
    node: str,
    timeout: float = 5.0,
    shm_name: Optional[str] = None,
) -> Tuple[bool, str]:
    """Open @node through the preload shim and return diagnostic output."""
    env = dict(os.environ)
    env["LD_PRELOAD"] = library
    if shm_name:
        env["EVERLIVE_SHM"] = shm_name
    if shutil.which("v4l2-ctl"):
        cmd = ["v4l2-ctl", "-d", node, "--all"]
    elif shutil.which("ffmpeg"):
        cmd = [
            "ffmpeg",
            "-hide_banner",
            "-f",
            "v4l2",
            "-i",
            node,
            "-frames:v",
            "1",
            "-f",
            "null",
            "-",
        ]
    else:
        return False, "Install v4l2-ctl or ffmpeg to test the camera."
    try:
        out = subprocess.run(cmd, capture_output=True, text=True, timeout=timeout, env=env)
    except (OSError, subprocess.SubprocessError) as exc:
        return False, str(exc)
    text = ((out.stdout or "") + (out.stderr or "")).strip()
    return out.returncode == 0, text or "Camera opened successfully."


_DESKTOP_FIELD_CODES = frozenset(
    {"%f", "%F", "%u", "%U", "%d", "%D", "%n", "%N", "%i", "%c", "%k", "%v", "%m"}
)


def _is_obs_entry(entry: AppEntry) -> bool:
    stem = entry.desktop_id.lower()
    if stem.endswith(".desktop"):
        stem = stem[:-8]
    name = entry.name.lower()
    ids, prefixes, names = KNOWN_APPS["obs"]
    return stem in ids or name in names or any(stem.startswith(prefix) for prefix in prefixes)


@dataclass(frozen=True)
class ObsInfo:
    installed: bool
    packaging: str
    entry: Optional[AppEntry]
    launcher_installed: bool
    binary: str = ""

    @property
    def sandboxed(self) -> bool:
        return self.packaging in ("flatpak", "snap")

    @property
    def badge(self) -> str:
        if self.packaging == "native":
            return "Native"
        if self.packaging == "flatpak":
            return "Flatpak"
        if self.packaging == "snap":
            return "Snap"
        return "Not detected"

    @property
    def status_label(self) -> str:
        if self.packaging == "native":
            return "Native · Shortcut" if self.launcher_installed else "Native"
        if self.packaging == "flatpak":
            return "Flatpak (sandbox)"
        if self.packaging == "snap":
            return "Snap (sandbox)"
        return "Not detected"


def detect_obs(apps: Optional[Sequence[AppEntry]] = None, which=None) -> ObsInfo:
    """Detect OBS Studio installation and packaging (native, Flatpak, or Snap)."""
    candidates = find_camera_apps() if apps is None else list(apps)
    obs_entries = [app for app in candidates if _is_obs_entry(app)]
    if obs_entries:
        obs_entries.sort(key=lambda app: (app.sandboxed, app.name.lower()))
        entry = obs_entries[0]
        if entry.flatpak:
            packaging = "flatpak"
        elif entry.snap:
            packaging = "snap"
        else:
            packaging = "native"
        launcher_ok = (not entry.sandboxed) and launcher_exists(entry)
        return ObsInfo(
            installed=True,
            packaging=packaging,
            entry=entry,
            launcher_installed=launcher_ok,
        )

    which_fn = shutil.which if which is None else which
    binary = which_fn("obs")
    if binary:
        return ObsInfo(
            installed=True,
            packaging="native",
            entry=None,
            launcher_installed=False,
            binary=str(binary),
        )
    return ObsInfo(
        installed=False,
        packaging="missing",
        entry=None,
        launcher_installed=False,
    )


def _clean_exec_command(exec_line: str) -> str:
    """Strip freedesktop Exec field codes from a desktop entry command."""
    try:
        tokens = shlex.split(exec_line)
    except ValueError:
        tokens = exec_line.split()
    cleaned = [tok for tok in tokens if tok not in _DESKTOP_FIELD_CODES]
    return shlex.join(cleaned) if cleaned else "obs"


def probe_audio_tap_sink(node_name: str = DEFAULT_AUDIO_TAP_NODE) -> Optional[bool]:
    """Return True if @node_name is present in PipeWire/PulseAudio, False if absent, None unknown."""
    pactl = shutil.which("pactl")
    if pactl:
        try:
            out = subprocess.run(  # nosec B603
                [pactl, "list", "short", "sinks"],
                capture_output=True,
                text=True,
                timeout=0.5,
            )
            if out.returncode == 0:
                return node_name in (out.stdout or "")
        except (OSError, subprocess.SubprocessError):
            return None

    pw_link = shutil.which("pw-link")
    if pw_link:
        try:
            out = subprocess.run(  # nosec B603
                [pw_link, "-i"],
                capture_output=True,
                text=True,
                timeout=0.5,
            )
            if out.returncode == 0:
                return node_name in (out.stdout or "")
        except (OSError, subprocess.SubprocessError):
            return None
    return None


@dataclass(frozen=True)
class IntegrationStatus:
    key: str
    title: str
    state: str
    tone: str
    detail: str


@dataclass(frozen=True)
class ObsSetupPlan:
    card_model: str
    card_name: str
    obs: ObsInfo
    recommended_path: str
    preload_title: str
    preload_summary: str
    preload_supported: bool
    preload_library_found: bool
    preload_library_path: str
    preload_nodes: Tuple[str, ...]
    loopback_title: str
    loopback_summary: str
    loopback_supported: bool
    loopback_available: bool
    loopback_nodes: Tuple[str, ...]
    audio_tap_node: str
    audio_summary: str
    snippet: str
    statuses: Tuple[IntegrationStatus, ...]
    launcher_summary: str


def _format_nodes(nodes: Sequence[str]) -> str:
    return ", ".join(nodes) if nodes else "none"


def build_obs_setup_plan(
    profile,
    *,
    obs: Optional[ObsInfo] = None,
    apps: Optional[Sequence[AppEntry]] = None,
    preload_library_path: Optional[str] = None,
    v4l2_enabled: bool = False,
    audio_tap_enabled: bool = False,
    audio_tap_node: str = DEFAULT_AUDIO_TAP_NODE,
    audio_tap_sink_present: Optional[bool] = None,
    vfio_mode: bool = True,
    path_exists=os.path.exists,
) -> ObsSetupPlan:
    """Build card-specific OBS setup guidance, status rows, and copyable snippet."""
    card_model = str(getattr(profile, "model", "") or "")
    card_name = str(getattr(profile, "display_name", "") or card_model)
    is_uvc = bool(getattr(profile, "is_uvc", False))
    preload_lib_name = str(getattr(profile, "preload_library", "") or "")
    preload_nodes = tuple(getattr(profile, "preload_nodes", ()) or ())
    loopback_nodes = tuple(getattr(profile, "v4l2_nodes", ()) or ())

    app_list = find_camera_apps() if apps is None else list(apps)
    obs_info = detect_obs(apps=app_list) if obs is None else obs

    if is_uvc or not preload_lib_name:
        resolved_lib = ""
        preload_library_found = False
    elif preload_library_path is not None:
        resolved_lib = preload_library_path
        preload_library_found = bool(preload_library_path)
    else:
        resolved_lib = find_preload_library(profile) or ""
        preload_library_found = bool(resolved_lib)

    display_lib = resolved_lib or (f"/usr/local/lib/{preload_lib_name}" if preload_lib_name else "")
    preload_supported = (not is_uvc) and bool(preload_lib_name and preload_nodes)

    loopback_supported = (not is_uvc) and bool(loopback_nodes)
    loopback_available = loopback_supported and any(path_exists(n) for n in loopback_nodes)

    if is_uvc:
        recommended_path = "uvc"
    elif obs_info.sandboxed or (
        v4l2_enabled and loopback_available and not obs_info.launcher_installed
    ):
        recommended_path = "loopback"
    else:
        recommended_path = "preload"

    if is_uvc:
        preload_title = "1. Direct USB UVC Camera (Native)"
        preload_summary = (
            f"{card_name} exposes a native USB UVC video device. Add Video Capture "
            "Device (V4L2) directly in OBS — no LD_PRELOAD or v4l2loopback needed."
        )
        loopback_title = "2. Loopback / Preload (Not Needed)"
        loopback_summary = (
            "USB UVC cards do not use v4l2loopback or preload shims; PipeWire/ALSA "
            "exposes the card's audio device directly."
        )
        audio_summary = "Select the card's USB Audio device in OBS Audio Input Capture."
        snippet = "\n".join(
            [
                f"# {card_name} — Native USB UVC",
                "# 1. In OBS: Add -> Video Capture Device (V4L2) -> select your USB capture device",
                "# 2. Audio: Add -> Audio Input Capture (PipeWire) -> select the card's USB audio",
            ]
        )
    else:
        preload_node_str = _format_nodes(preload_nodes)
        loopback_node_str = _format_nodes(loopback_nodes)
        preload_title = "1. Preload Virtual Camera (Module-Free · Recommended)"
        if obs_info.sandboxed:
            preload_title = "1. Preload Virtual Camera (Module-Free)"
        preload_summary = (
            f"Exposes {preload_node_str} inside OBS via {preload_lib_name} with zero "
            "kernel modules. Not available to Flatpak/Snap sandboxes."
        )
        loopback_title = (
            "2. V4L2 Loopback (Recommended for Sandboxed OBS)"
            if obs_info.sandboxed
            else "2. V4L2 Loopback (System-Wide / Sandboxed Apps)"
        )
        loopback_summary = (
            f"Publishes {loopback_node_str} via v4l2loopback so any app (including "
            "Flatpak/Snap OBS) sees a standard V4L2 camera."
        )
        audio_summary = (
            f"Enable Virtual Audio Track to publish '{audio_tap_node}', then add "
            "'Monitor of EverLive Capture Audio' in OBS."
        )

        obs_cmd = (
            _clean_exec_command(obs_info.entry.exec_line)
            if (obs_info.entry is not None and not obs_info.sandboxed)
            else "obs"
        )
        if len(preload_nodes) > 1:
            preload_obs_hint = (
                f"# OBS Video Capture Device (V4L2): {preload_nodes[0]} (HDMI 1) "
                f"or {preload_nodes[1]} (HDMI 2)"
            )
        else:
            preload_obs_hint = f"# OBS Video Capture Device (V4L2): {preload_node_str}"

        if recommended_path == "loopback":
            if len(loopback_nodes) > 1:
                lb_hint = (
                    f"# OBS Video Capture Device (V4L2): {loopback_nodes[0]} "
                    f"(or {loopback_nodes[1]} for HDMI 2)"
                )
            else:
                lb_hint = f"# OBS Video Capture Device (V4L2): {loopback_node_str}"
            snippet = "\n".join(
                [
                    f"# {card_name} — Loopback Path (for Flatpak/Snap or system-wide V4L2)",
                    "# 1. Enable 'Legacy V4L2 Loopback' + 'Virtual Audio Track' below",
                    "#    (or run: ./play.sh --loopback --audio-tap)",
                    lb_hint,
                    f"# OBS Audio Input Capture (PipeWire): Monitor of {audio_tap_node}",
                ]
            )
        else:
            snippet = "\n".join(
                [
                    f"LD_PRELOAD={shlex.quote(display_lib)} {obs_cmd}",
                    preload_obs_hint,
                    f"# OBS Audio Input Capture (PipeWire): Monitor of {audio_tap_node}",
                ]
            )

    # Integration status rows
    if obs_info.installed:
        obs_tone = "warn" if obs_info.sandboxed else "active"
        if obs_info.sandboxed:
            obs_detail = f"{obs_info.badge} OBS detected — use Loopback or Window Capture."
        elif obs_info.launcher_installed:
            obs_detail = "Native OBS detected with EverLive Camera shortcut."
        else:
            obs_detail = "Native OBS detected — ready for preload shortcut or snippet."
    else:
        obs_tone = "idle"
        obs_detail = "Install OBS Studio to use virtual camera and audio routing."

    if is_uvc:
        preload_state = "Native UVC"
        preload_tone = "active"
        preload_detail = "Direct USB UVC camera; preload shim not required."
    elif not preload_supported:
        preload_state = "Unavailable"
        preload_tone = "idle"
        preload_detail = "This card profile does not define a preload library."
    elif preload_library_found:
        preload_state = "Ready"
        preload_tone = "active"
        preload_detail = f"{preload_lib_name} → {_format_nodes(preload_nodes)}"
    else:
        preload_state = "Missing DSO"
        preload_tone = "warn"
        preload_detail = f"{preload_lib_name} not found; build or install EverLive."

    if is_uvc:
        lb_state = "Not Needed"
        lb_tone = "idle"
        lb_detail = "USB UVC exposes a native /dev/video node."
    elif not vfio_mode:
        lb_state = "VFIO Only"
        lb_tone = "idle"
        lb_detail = "Virtual camera output requires the userspace VFIO engine."
    elif not loopback_available:
        lb_state = "No Node"
        lb_tone = "idle"
        lb_detail = f"{_format_nodes(loopback_nodes)} not loaded (module-free mode)."
    elif v4l2_enabled:
        lb_state = "Enabled"
        lb_tone = "active"
        lb_detail = f"Publishing to {_format_nodes(loopback_nodes)}."
    else:
        lb_state = "Available"
        lb_tone = "accent"
        lb_detail = f"{_format_nodes(loopback_nodes)} present; toggle below to enable."

    if is_uvc:
        audio_state = "USB Audio"
        audio_tone = "active"
        audio_detail = "Follows system PipeWire/ALSA USB audio device."
    elif not vfio_mode:
        audio_state = "VFIO Only"
        audio_tone = "idle"
        audio_detail = "Isolated PipeWire audio tap requires the VFIO engine."
    elif audio_tap_sink_present and audio_tap_enabled:
        audio_state = "Active"
        audio_tone = "active"
        audio_detail = f"PipeWire sink '{audio_tap_node}' ready for OBS."
    elif audio_tap_enabled:
        audio_state = "Enabled"
        audio_tone = "active"
        audio_detail = f"Will publish '{audio_tap_node}' when capture starts."
    elif audio_tap_sink_present:
        audio_state = "Sink Ready"
        audio_tone = "accent"
        audio_detail = f"'{audio_tap_node}' exists; enable Virtual Audio Track to feed it."
    else:
        audio_state = "Off"
        audio_tone = "idle"
        audio_detail = f"Enable Virtual Audio Track to isolate game audio ({audio_tap_node})."

    statuses = (
        IntegrationStatus("obs", "OBS Studio", obs_info.status_label, obs_tone, obs_detail),
        IntegrationStatus("preload", "Preload Camera", preload_state, preload_tone, preload_detail),
        IntegrationStatus("loopback", "V4L2 Loopback", lb_state, lb_tone, lb_detail),
        IntegrationStatus("audio_tap", "Audio Routing", audio_state, audio_tone, audio_detail),
    )

    native_apps = [app for app in app_list if not app.sandboxed]
    sandboxed_apps = [app for app in app_list if app.sandboxed]
    installed_shortcuts = sum(1 for app in native_apps if launcher_exists(app))
    if not app_list:
        launcher_summary = "No supported camera apps detected (OBS, Discord, browsers, Zoom)."
    else:
        parts = [f"{installed_shortcuts} of {len(native_apps)} native app shortcut(s) active"]
        if sandboxed_apps:
            parts.append(f"{len(sandboxed_apps)} sandboxed (use loopback)")
        launcher_summary = " · ".join(parts)

    return ObsSetupPlan(
        card_model=card_model,
        card_name=card_name,
        obs=obs_info,
        recommended_path=recommended_path,
        preload_title=preload_title,
        preload_summary=preload_summary,
        preload_supported=preload_supported,
        preload_library_found=preload_library_found,
        preload_library_path=resolved_lib,
        preload_nodes=preload_nodes,
        loopback_title=loopback_title,
        loopback_summary=loopback_summary,
        loopback_supported=loopback_supported,
        loopback_available=loopback_available,
        loopback_nodes=loopback_nodes,
        audio_tap_node=audio_tap_node,
        audio_summary=audio_summary,
        snippet=snippet,
        statuses=statuses,
        launcher_summary=launcher_summary,
    )
