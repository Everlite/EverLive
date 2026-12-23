#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-2.0-only
"""Capture-card capabilities for the Console Hub.

The engine's card registry is the source of truth.  ``everlive-ctl detect``
reports the installed model and its capability list; when the CLI is missing
or a synthetic UI profile is requested, a static descriptor is used instead.

This module is intentionally Qt-free so it can be unit-tested without a
display and reused by future CLI tools.
"""

from __future__ import annotations

import glob
import json
import os
import re
import shutil
import subprocess  # nosec B404
import warnings
from dataclasses import dataclass, field
from typing import Any, Dict, FrozenSet, Iterable, List, Optional, Tuple

try:
    from card_profile_data import (
        CAM_NODE,
        CARD_MANIFESTS,
        DEFAULT_LOOPBACK_NODES,
        NODE_ALLOCATIONS,
    )
except ImportError:
    from .card_profile_data import (
        CAM_NODE,
        CARD_MANIFESTS,
        DEFAULT_LOOPBACK_NODES,
        NODE_ALLOCATIONS,
    )


MODEL_GC573 = "gc573"
MODEL_GC570D = "gc570d"
MODEL_HWSUHD = "hwsuhd"
MODEL_GC553G2 = "gc553g2"

CAP_VIDEO = "video"
CAP_AUDIO = "audio"
CAP_PASSTHROUGH = "passthrough"
CAP_EDID = "edid"
CAP_4K60 = "4k60"
CAP_4K120 = "4k120"
CAP_1440P120 = "1440p120"
CAP_1080P240 = "1080p240"
CAP_1080P60 = "1080p60"
CAP_HDR = "hdr"
CAP_DUAL_INPUT = "dual_input"
CAP_RGB_LED = "rgb_led"
CAP_BITSTREAM_AUDIO = "bitstream_audio"
CAP_FRAMEGEN = "framegen"
CAP_HARDWARE_SPLITTER = "hardware_splitter"

_CAPABILITY_NAMES = {
    "video-capture": CAP_VIDEO,
    "audio-capture": CAP_AUDIO,
    "passthrough": CAP_PASSTHROUGH,
    "edid-passthrough": CAP_EDID,
    "4k60": CAP_4K60,
    "4k120": CAP_4K120,
    "1440p120": CAP_1440P120,
    "1080p240": CAP_1080P240,
    "1080p60": CAP_1080P60,
    "hdr10": CAP_HDR,
    "dual-input": CAP_DUAL_INPUT,
    "rgb-led": CAP_RGB_LED,
    "bitstream-audio (ac3/dts)": CAP_BITSTREAM_AUDIO,
    "lossless scaling (lsfg-vk)": CAP_FRAMEGEN,
    "hardware-splitter": CAP_HARDWARE_SPLITTER,
}


@dataclass(frozen=True)
class CardProfile:
    model: str
    display_name: str
    capabilities: FrozenSet[str]
    input_count: int
    v4l2_nodes: Tuple[str, ...]
    preload_nodes: Tuple[str, ...]
    preload_library: str
    bus: str = "pci"
    source: str = "static"
    short_label: str = ""
    engine_dir: str = ""
    engine_bin: str = ""
    socket: str = ""
    socket_template: str = ""
    shm_name: str = ""
    shm_template: str = ""
    audio_tap: str = ""
    audio_tap_template: str = ""
    audio_nodes: Tuple[str, ...] = ()
    audio_node_templates: Tuple[str, ...] = ()
    ui_controls: FrozenSet[str] = field(default_factory=frozenset)
    ui_meta: Dict[str, Any] = field(default_factory=dict)

    def supports(self, capability: str) -> bool:
        return capability in self.capabilities

    def supports_control(self, control: str) -> bool:
        return control in self.ui_controls if self.ui_controls else self.supports(control)

    @property
    def supports_framegen(self) -> bool:
        return self.supports(CAP_FRAMEGEN)

    @property
    def supports_hdr(self) -> bool:
        return self.supports(CAP_HDR)

    @property
    def supports_dual_input(self) -> bool:
        return self.supports(CAP_DUAL_INPUT)

    @property
    def supports_rgb_led(self) -> bool:
        return self.supports(CAP_RGB_LED)

    @property
    def is_duo(self) -> bool:
        return self.model == MODEL_GC570D

    @property
    def is_uvc(self) -> bool:
        return self.model == MODEL_GC553G2


def _profile(
    model: str,
    display_name: str,
    capabilities: Iterable[str],
    input_count: int,
    v4l2_nodes: Tuple[str, ...],
    preload_nodes: Tuple[str, ...],
    preload_library: str,
    bus: str = "pci",
    source: str = "static",
    short_label: str = "",
    engine_dir: str = "",
    engine_bin: str = "",
    socket: str = "",
    socket_template: str = "",
    shm_name: str = "",
    shm_template: str = "",
    audio_tap: str = "",
    audio_tap_template: str = "",
    audio_nodes: Iterable[str] = (),
    audio_node_templates: Iterable[str] = (),
    ui_controls: Iterable[str] = (),
    ui_meta: Optional[Dict[str, Any]] = None,
) -> CardProfile:
    return CardProfile(
        model=model,
        display_name=display_name,
        capabilities=frozenset(capabilities),
        input_count=input_count,
        v4l2_nodes=v4l2_nodes,
        preload_nodes=preload_nodes,
        preload_library=preload_library,
        bus=bus,
        source=source,
        short_label=short_label or display_name,
        engine_dir=engine_dir,
        engine_bin=engine_bin,
        socket=socket,
        socket_template=socket_template,
        shm_name=shm_name,
        shm_template=shm_template,
        audio_tap=audio_tap,
        audio_tap_template=audio_tap_template,
        audio_nodes=tuple(audio_nodes),
        audio_node_templates=tuple(audio_node_templates),
        ui_controls=frozenset(ui_controls),
        ui_meta=dict(ui_meta or {}),
    )


_STATIC_PROFILES: Dict[str, CardProfile] = {
    m["slug"]: _profile(
        m["slug"],
        m["display_name"],
        m["capabilities"],
        m["input_count"],
        tuple(m["v4l2_nodes"]),
        tuple(m["preload_nodes"]),
        m["preload_library"],
        bus=m.get("bus", "pci"),
        short_label=m.get("short_label", m["display_name"]),
        engine_dir=m.get("engine_dir", ""),
        engine_bin=m.get("engine_bin", ""),
        socket=m.get("socket", ""),
        socket_template=m.get("socket_template", ""),
        shm_name=m.get("shm_name", ""),
        shm_template=m.get("shm_template", ""),
        audio_tap=m.get("audio_tap", ""),
        audio_tap_template=m.get("audio_tap_template", ""),
        audio_nodes=tuple(m.get("audio_nodes", ())),
        audio_node_templates=tuple(m.get("audio_node_templates", ())),
        ui_controls=m.get("ui", {}).get("controls", ()),
        ui_meta=m.get("ui", {}),
    )
    for m in CARD_MANIFESTS
}

GC573_PROFILE = _STATIC_PROFILES[MODEL_GC573]
GC570D_PROFILE = _STATIC_PROFILES[MODEL_GC570D]
HWSUHD_PROFILE = _STATIC_PROFILES[MODEL_HWSUHD]
GC553G2_PROFILE = _STATIC_PROFILES[MODEL_GC553G2]

_PCI_EXACT_MATCHES: Dict[Tuple[str, str, str], str] = {}
_PCI_WILDCARD_MATCHES: Dict[Tuple[str, str], str] = {}
_PCI_FALLBACK_MATCHES: Dict[Tuple[str, str], str] = {}
_USB_MATCHES: Dict[Tuple[str, str], str] = {}

for _m in CARD_MANIFESTS:
    for _pm in _m.get("pci_matches", ()):
        _v = _pm["vendor"].lower()
        _d = _pm["device"].lower()
        _s = _pm["subsystem"].lower()
        if _s == "0x0000":
            _PCI_WILDCARD_MATCHES[(_v, _d)] = _m["slug"]
        else:
            _PCI_EXACT_MATCHES[(_v, _d, _s)] = _m["slug"]
        if _pm.get("fallback_match"):
            _PCI_FALLBACK_MATCHES[(_v, _d)] = _m["slug"]
    for _um in _m.get("usb_matches", ()):
        _uv = _um["vendor"].lower().removeprefix("0x")
        _up = _um["product"].lower().removeprefix("0x")
        _USB_MATCHES[(_uv, _up)] = _m["slug"]

AVERMEDIA_VENDOR_ID = "0x1461"
AVERMEDIA_DEVICE_IDS = frozenset(
    pm["device"].lower()
    for m in CARD_MANIFESTS
    if m["slug"] in (MODEL_GC573, MODEL_GC570D)
    for pm in m.get("pci_matches", ())
)
GC570D_SUBSYSTEM_ID = next(
    (
        pm["subsystem"].lower()
        for m in CARD_MANIFESTS
        if m["slug"] == MODEL_GC570D
        for pm in m.get("pci_matches", ())
    ),
    "0x5700",
)
HWSUHD_PCI_IDS = frozenset(
    (pm["vendor"].lower(), pm["device"].lower())
    for m in CARD_MANIFESTS
    if m["slug"] == MODEL_HWSUHD
    for pm in m.get("pci_matches", ())
)
HWSUHD_SUBSYSTEM_ID = next(
    (
        pm["subsystem"].lower()
        for m in CARD_MANIFESTS
        if m["slug"] == MODEL_HWSUHD
        for pm in m.get("pci_matches", ())
    ),
    "0x0007",
)

PCI_DEVICES_DIR = "/sys/bus/pci/devices"
SHM_ROOT = "/dev/shm"  # nosec B108
_DETECT_CACHE: Optional[List[dict]] = None


def clear_detect_cache() -> None:
    """Clear the cached ``everlive-ctl detect --json`` response."""
    global _DETECT_CACHE
    _DETECT_CACHE = None


def detect_capture_cards(use_cache: bool = True) -> List[dict]:
    """Return detected capture cards via ``everlive-ctl detect --json``.

    Caches the CLI response for the lifetime of the process unless
    ``use_cache=False`` or ``clear_detect_cache()`` is called.  Emits a loud
    warning if ``everlive-ctl`` is missing.
    """
    global _DETECT_CACHE
    if use_cache and _DETECT_CACHE is not None:
        return [dict(c) for c in _DETECT_CACHE]

    ctl = shutil.which("everlive-ctl")
    if not ctl:
        warnings.warn(
            "everlive-ctl not found on PATH; capture card discovery unavailable",
            RuntimeWarning,
            stacklevel=2,
        )
        return []

    try:
        out = subprocess.run(  # nosec B603
            [ctl, "detect", "--json"],
            capture_output=True,
            text=True,
            timeout=1.5,
        )
        if out.returncode == 0:
            payload = json.loads(out.stdout)
            cards = payload.get("cards", [])
            if isinstance(cards, list):
                _DETECT_CACHE = [dict(c) for c in cards if isinstance(c, dict)]
                return [dict(c) for c in _DETECT_CACHE]
    except (OSError, subprocess.SubprocessError, ValueError) as exc:
        warnings.warn(
            f"everlive-ctl detect --json failed: {exc}",
            RuntimeWarning,
            stacklevel=2,
        )
    return []


def _read_text(path: str) -> str:
    try:
        with open(path, "r") as f:
            return f.read().strip()
    except OSError:
        return ""


def identify_pci_card(dev: str) -> Optional[str]:
    """Model slug of a supported capture card at sysfs path ``dev``, or None."""
    vendor = _read_text(os.path.join(dev, "vendor")).lower()
    device = _read_text(os.path.join(dev, "device")).lower()
    subsystem = _read_text(os.path.join(dev, "subsystem_device")).lower()
    if not vendor or not device:
        return None
    if subsystem and (vendor, device, subsystem) in _PCI_EXACT_MATCHES:
        return _PCI_EXACT_MATCHES[(vendor, device, subsystem)]
    if (vendor, device) in _PCI_WILDCARD_MATCHES:
        return _PCI_WILDCARD_MATCHES[(vendor, device)]
    if subsystem and (vendor, device) in _PCI_FALLBACK_MATCHES:
        return _PCI_FALLBACK_MATCHES[(vendor, device)]
    return None


def detect_pci_cards(base: str = PCI_DEVICES_DIR) -> list:
    """Every supported PCIe capture card, in PCI address order.

    Each entry is ``{"pci", "model", "driver", "mode", "subsystem"}`` where
    ``mode`` is ``vfio`` (bound to vfio-pci), ``kernel`` (an EverLive kernel
    driver) or ``unknown`` (unbound or another driver).
    """
    try:
        entries = sorted(os.listdir(base))
    except OSError:
        return []
    cards = []
    for entry in entries:
        dev = os.path.join(base, entry)
        model = identify_pci_card(dev)
        if model is None:
            continue
        driver = None
        mode = "unknown"
        link = os.path.join(dev, "driver")
        if os.path.islink(link):
            driver = os.path.basename(os.path.realpath(link))
            if driver == "vfio-pci":
                mode = "vfio"
            elif model != MODEL_HWSUHD and driver in ("open_gc573", "gc570d"):
                mode = "kernel"
        subsystem = _read_text(os.path.join(dev, "subsystem_device")).lower()
        cards.append(
            {
                "pci": entry,
                "model": model,
                "driver": driver,
                "mode": mode,
                "subsystem": subsystem or None,
            }
        )
    return cards


def static_profile(model: str) -> CardProfile:
    """The static descriptor for ``model`` (GC573 when unknown)."""
    return _STATIC_PROFILES.get(str(model or "").lower(), GC573_PROFILE)


def card_manifest_profile(model: Optional[str]) -> Optional[CardProfile]:
    """Return the manifest-backed ``CardProfile`` for ``model``, or ``None``."""
    return _STATIC_PROFILES.get(str(model or "").strip().lower())


def card_short_name(model: Optional[str]) -> str:
    """Return the short display prefix from the card manifest (e.g. ``GC573``)."""
    prof = card_manifest_profile(model)
    if prof is None:
        return "Card"
    if "·" in prof.display_name:
        return prof.display_name.split("·", 1)[0].strip() or prof.short_label or prof.display_name
    return prof.short_label or prof.display_name


def card_input_labels(
    model: Optional[str],
    *,
    usb_port: Optional[str] = None,
) -> Tuple[str, ...]:
    """Return manifest-derived physical input labels for ``model``."""
    prof = card_manifest_profile(model)
    if prof is not None and prof.input_count > 1:
        return tuple(f"HDMI {i}" for i in range(1, prof.input_count + 1))
    if usb_port or (prof is not None and prof.bus == "usb"):
        return ("USB · HDMI",)
    return ("HDMI",)


def card_recording_nodes(model: Optional[str]) -> Tuple[str, ...]:
    """Return manifest-derived recording V4L2/preload nodes for ``model``."""
    prof = card_manifest_profile(model)
    if prof is None:
        return ()
    return prof.preload_nodes if prof.preload_nodes else prof.v4l2_nodes


def _detect_usb_from_sysfs(base: str = "/sys/bus/usb/devices") -> Optional[str]:
    try:
        entries = os.listdir(base)
    except OSError:
        return None
    for entry in sorted(entries):
        dev = os.path.join(base, entry)
        try:
            with open(os.path.join(dev, "idVendor")) as f:
                vendor = f.read().strip().lower()
            with open(os.path.join(dev, "idProduct")) as f:
                product = f.read().strip().lower()
        except OSError:
            continue
        if (vendor, product) in _USB_MATCHES:
            return _USB_MATCHES[(vendor, product)]
    return None


def _detect_from_sysfs() -> Optional[str]:
    cards = detect_pci_cards()
    for card in cards:
        if card["model"] in (MODEL_GC570D, MODEL_GC573):
            return card["model"]
    if cards:
        return cards[0]["model"]
    return _detect_usb_from_sysfs()


def _profile_from_json_card(card: dict) -> Optional[CardProfile]:
    model = str(card.get("model", "")).strip().lower()
    if model not in _STATIC_PROFILES:
        return None
    base = _STATIC_PROFILES[model]
    raw_caps = card.get("capabilities")
    caps = (
        frozenset(str(c).strip().lower() for c in raw_caps if c)
        if isinstance(raw_caps, list)
        else base.capabilities
    )
    return CardProfile(
        model=base.model,
        display_name=base.display_name,
        capabilities=caps if caps else base.capabilities,
        input_count=base.input_count,
        v4l2_nodes=base.v4l2_nodes,
        preload_nodes=base.preload_nodes,
        preload_library=base.preload_library,
        bus=base.bus,
        source="everlive-ctl",
        short_label=base.short_label,
        engine_dir=base.engine_dir,
        engine_bin=base.engine_bin,
        socket=base.socket,
        socket_template=base.socket_template,
        shm_name=base.shm_name,
        shm_template=base.shm_template,
        audio_tap=base.audio_tap,
        audio_tap_template=base.audio_tap_template,
        audio_nodes=base.audio_nodes,
        audio_node_templates=base.audio_node_templates,
        ui_controls=base.ui_controls,
        ui_meta=base.ui_meta,
    )


def detect_card_profile(force_model: Optional[str] = None) -> CardProfile:
    """Return the installed card profile or a static fallback.

    ``EVERLIVE_CARD_PROFILE=gc573|gc570d`` is a development-only override used
    to exercise GC573 UI states without hardware.  It does not affect engine
    detection or hardware access.
    """
    override = (force_model or os.environ.get("EVERLIVE_CARD_PROFILE", "")).strip().lower()
    if override in _STATIC_PROFILES:
        return _STATIC_PROFILES[override]

    cards = detect_capture_cards()
    if cards:
        pci_cards = [c for c in cards if c.get("bus") == "pci"]
        pick = pci_cards[0] if pci_cards else cards[0]
        profile = _profile_from_json_card(pick)
        if profile is not None:
            return profile

    model = _detect_from_sysfs()
    if model in _STATIC_PROFILES:
        return _STATIC_PROFILES[model]
    return GC573_PROFILE


NOT_SUPPORTED_TOOLTIP = "Not supported by this card."

_CONTROL_REQUIREMENTS: Dict[str, Tuple[Optional[str], Tuple[str, ...]]] = {
    "edid": (CAP_EDID, ("edid.set", "hdmi.hotplug")),
    "edid_presets": (CAP_EDID, ("edid.set",)),
    "edid_policy": (CAP_EDID, ()),
    "dual_input": (CAP_DUAL_INPUT, ()),
    "hdr": (CAP_HDR, ("hdr.set",)),
    "framegen": (CAP_FRAMEGEN, ("framegen.set",)),
    "rgb_led": (CAP_RGB_LED, ("led.set",)),
    "bitstream_audio": (CAP_BITSTREAM_AUDIO, ()),
    "service_audio_tap": (None, ()),
    "v4l2_loopback": (None, ()),
}


def default_v4l2_node(model: str = MODEL_GC573, index: int = 0) -> str:
    """Return the manifest's V4L2 loopback node or the central loopback default."""
    prof = static_profile(model)
    nodes = prof.v4l2_nodes or tuple(DEFAULT_LOOPBACK_NODES)
    idx = max(0, min(int(index), len(nodes) - 1))
    return nodes[idx]


def default_preload_node(model: str = MODEL_GC573, input_index: int = 0) -> str:
    """Return the manifest's preload SHM node for ``model`` (or CAM_NODE fallback)."""
    prof = _STATIC_PROFILES.get(str(model or "").lower())
    nodes = prof.preload_nodes if prof and prof.preload_nodes else ()
    if not nodes:
        return CAM_NODE
    idx = max(0, min(int(input_index), len(nodes) - 1))
    return nodes[idx]


def check_node_conflict(
    requested_node: str,
    owner_slug: str,
    active_allocations: Iterable[Tuple[str, str]],
) -> Optional[str]:
    """Return an error string if ``requested_node`` is held by another engine.

    ``active_allocations`` is an iterable of ``(engine_slug, node_path)``.
    Suggests the next free node from the central allocation table.
    """
    if not requested_node:
        return None
    used_by_others = {
        node: slug for slug, node in active_allocations if node and slug != owner_slug
    }
    holder = used_by_others.get(requested_node)
    if not holder:
        return None

    all_used = {node for _, node in active_allocations if node} | {requested_node}
    candidates = [n for n in NODE_ALLOCATIONS.get("loopback", []) if n not in all_used]
    if not candidates:
        # Suggest the next unused /dev/videoNN above the loopback range.
        for num in range(10, 60):
            cand = f"/dev/video{num}"
            if cand not in all_used:
                candidates.append(cand)
                break
    suggestion = (
        f" Try {candidates[0]} instead."
        if candidates
        else " Stop the other engine or choose a different /dev/video node."
    )
    return (
        f"Node {requested_node} is already in use by another EverLive engine "
        f"({holder}).{suggestion}"
    )


def _clean_bdf_slug(pci: Optional[str]) -> str:
    text = str(pci or "").lower()
    if text.startswith("0000:"):
        text = text[5:]
    return re.sub(r"[^0-9a-z]+", "-", text).strip("-")


def pci_slug(pci: Optional[str]) -> str:
    """``0000:84:00.0`` -> ``84-00-0``; a non-zero domain is kept."""
    return _clean_bdf_slug(pci) or "card"


def _expand_bdf_template(default: str, template: str, pci: Optional[str]) -> str:
    if pci:
        slug = _clean_bdf_slug(pci)
        if slug and template:
            return template.replace("{bdf}", slug)
    return default


def card_socket_name(model: str, pci: Optional[str] = None) -> str:
    """Return the manifest-driven control socket filename for ``model`` (+ ``pci``)."""
    prof = static_profile(model)
    return _expand_bdf_template(prof.socket, prof.socket_template, pci)


def card_socket_path(
    model: str,
    pci: Optional[str] = None,
    runtime_dir: Optional[str] = None,
) -> str:
    """Return the full control socket path for ``model`` (+ ``pci``)."""
    try:
        import everlive_client
    except ImportError:
        from . import everlive_client

    base = runtime_dir or everlive_client.runtime_dir()
    return os.path.join(base, card_socket_name(model, pci))


def card_shm_name(model: str, pci: Optional[str] = None) -> str:
    """Return the manifest-driven POSIX SHM name for ``model`` (+ ``pci``)."""
    prof = static_profile(model)
    return _expand_bdf_template(prof.shm_name, prof.shm_template, pci)


def card_shm_path(model: str, pci: Optional[str] = None) -> str:
    """Return the ``/dev/shm/...`` path for ``model`` (+ ``pci``), or ``""``."""
    name = card_shm_name(model, pci)
    return f"{SHM_ROOT}{name}" if name else ""


def card_audio_tap_name(model: str, pci: Optional[str] = None) -> str:
    """Return the manifest-driven PipeWire audio-tap sink name."""
    prof = static_profile(model)
    return _expand_bdf_template(prof.audio_tap, prof.audio_tap_template, pci)


def card_audio_nodes(model: str, pci: Optional[str] = None) -> Tuple[str, ...]:
    """Return manifest-driven native PipeWire audio node names (e.g. GC570D)."""
    prof = static_profile(model)
    if not prof.audio_nodes:
        return ()
    if (
        pci
        and prof.audio_node_templates
        and len(prof.audio_node_templates) == len(prof.audio_nodes)
    ):
        return tuple(
            _expand_bdf_template(d, t, pci)
            for d, t in zip(prof.audio_nodes, prof.audio_node_templates, strict=True)
        )
    return prof.audio_nodes


def card_audio_source(
    model: str,
    pci: Optional[str] = None,
    input_index: int = 0,
) -> Optional[str]:
    """Return the PulseAudio/PipeWire recording source for ``model`` (+ ``pci``)."""
    nodes = card_audio_nodes(model, pci)
    if nodes:
        idx = max(0, min(int(input_index), len(nodes) - 1))
        return nodes[idx]
    tap = card_audio_tap_name(model, pci)
    return f"{tap}.monitor" if tap else None


def card_shm_env(model: str, shm_name: Optional[str]) -> Dict[str, str]:
    """Return ``EVERLIVE_SHM`` + ``EVERLIVE_SHM_<SLUG>`` env vars for ``shm_name``."""
    if not shm_name:
        return {}
    slug_key = re.sub(r"[^0-9A-Za-z]+", "_", str(model or "").upper()).strip("_")
    env = {"EVERLIVE_SHM": shm_name}
    if slug_key:
        env[f"EVERLIVE_SHM_{slug_key}"] = shm_name
    return env


def any_framestore_shm_exists(shm_root: str = SHM_ROOT) -> bool:
    """Return True if any manifest-defined or per-BDF ``*_v4l2_shm`` exists."""
    for m in CARD_MANIFESTS:
        default_name = m.get("shm_name", "")
        if default_name and os.path.exists(f"{shm_root}{default_name}"):
            return True
        tmpl = m.get("shm_template", "")
        if tmpl and "{bdf}" in tmpl:
            pattern = f"{shm_root}{tmpl.replace('{bdf}', '*')}"
            if glob.glob(pattern):
                return True
    return False


def probe_active_engine_nodes(runtime_dir: Optional[str] = None) -> List[Tuple[str, str]]:
    """Query running EverLive engine sockets for their active V4L2 nodes."""
    try:
        import everlive_client
    except ImportError:
        from . import everlive_client

    base = runtime_dir or os.environ.get("XDG_RUNTIME_DIR") or f"/run/user/{os.getuid()}"
    active: List[Tuple[str, str]] = []
    seen_socks: set[str] = set()
    for m in CARD_MANIFESTS:
        candidates = [os.path.join(base, m["socket"])]
        tmpl = m.get("socket_template", "")
        if tmpl and "{bdf}" in tmpl:
            candidates.extend(sorted(glob.glob(os.path.join(base, tmpl.replace("{bdf}", "*")))))
        for sock in candidates:
            if sock in seen_socks or not os.path.exists(sock):
                continue
            seen_socks.add(sock)
            res = everlive_client.call("status.get", path=sock, timeout=0.15)
            if not isinstance(res, dict):
                continue
            v4l2 = res.get("v4l2")
            if isinstance(v4l2, dict):
                path = str(v4l2.get("path") or "").strip()
                if path:
                    active.append((m["slug"], path))
    return active


def ui_control_state(
    profile: CardProfile,
    control: str,
    hello_methods: Optional[Iterable[str]] = None,
) -> Tuple[bool, str]:
    """Return ``(enabled, tooltip)`` for ``control`` on ``profile``.

    Combines ``ui.controls``, ``capabilities``, and advertised ``hello.methods[]``.
    """
    if not profile.supports_control(control):
        return False, NOT_SUPPORTED_TOOLTIP

    cap, methods = _CONTROL_REQUIREMENTS.get(control, (None, ()))
    if cap and not profile.supports(cap):
        return False, NOT_SUPPORTED_TOOLTIP

    if hello_methods is not None and methods:
        method_set = {str(m) for m in hello_methods}
        if not any(m in method_set for m in methods):
            return False, NOT_SUPPORTED_TOOLTIP

    return True, ""
