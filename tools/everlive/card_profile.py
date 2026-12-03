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

import json
import os
import shutil
import subprocess  # nosec B404
import warnings
from dataclasses import dataclass
from typing import Dict, FrozenSet, Iterable, List, Optional, Tuple

try:
    from card_profile_data import CARD_MANIFESTS
except ImportError:
    from .card_profile_data import CARD_MANIFESTS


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
    source: str = "static"

    def supports(self, capability: str) -> bool:
        return capability in self.capabilities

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
    source: str = "static",
) -> CardProfile:
    return CardProfile(
        model=model,
        display_name=display_name,
        capabilities=frozenset(capabilities),
        input_count=input_count,
        v4l2_nodes=v4l2_nodes,
        preload_nodes=preload_nodes,
        preload_library=preload_library,
        source=source,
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
        source="everlive-ctl",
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
