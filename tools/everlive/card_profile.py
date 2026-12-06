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
import subprocess
import sys
from dataclasses import dataclass
from typing import Dict, FrozenSet, Iterable, List, Optional, Tuple

from card_profile_data import (
    CARD_MANIFESTS,
    PCI_EXACT_MATCHES,
    PCI_WILDCARD_MATCHES,
    USB_MATCHES,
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


def _profile_from_manifest(slug: str, source: str = "static") -> CardProfile:
    m = CARD_MANIFESTS[slug]
    return _profile(
        m["slug"],
        m["display_name"],
        m["capabilities"],
        m["input_count"],
        m["v4l2_nodes"],
        m["preload_nodes"],
        m["preload_library"],
        source=source,
    )


GC573_PROFILE = _profile_from_manifest(MODEL_GC573)
GC570D_PROFILE = _profile_from_manifest(MODEL_GC570D)
HWSUHD_PROFILE = _profile_from_manifest(MODEL_HWSUHD)
GC553G2_PROFILE = _profile_from_manifest(MODEL_GC553G2)

_STATIC_PROFILES = {slug: _profile_from_manifest(slug) for slug in CARD_MANIFESTS}


PCI_DEVICES_DIR = "/sys/bus/pci/devices"
_DETECT_CACHE: Optional[List[Dict[str, object]]] = None
_CLI_WARNED = False


def _warn_cli_missing(reason: str) -> None:
    global _CLI_WARNED
    if not _CLI_WARNED:
        _CLI_WARNED = True
        print(
            f"[card_profile] WARNING: everlive-ctl detect --json unavailable ({reason}); using static/sysfs fallback",
            file=sys.stderr,
        )


def _read_text(path: str) -> str:
    try:
        with open(path, "r") as f:
            return f.read().strip()
    except OSError:
        return ""


def identify_pci_card(dev: str) -> Optional[str]:
    """Model slug of a supported capture card at sysfs path ``dev``, or None.

    An unreadable or missing ``subsystem_device`` never maps to a specific
    model for shared PCI IDs (e.g. 1461:0054) or subsystem-qualified cards.
    """
    vendor = _read_text(os.path.join(dev, "vendor")).lower()
    device = _read_text(os.path.join(dev, "device")).lower()
    subsystem = _read_text(os.path.join(dev, "subsystem_device")).lower()
    if not vendor or not device:
        return None
    if subsystem:
        exact = PCI_EXACT_MATCHES.get((vendor, device, subsystem))
        if exact is not None:
            return exact
        return PCI_WILDCARD_MATCHES.get((vendor, device))
    # Unknown subsystem: only match entries whose manifest explicitly uses 0x0000
    # without relying on fallback_match (e.g. 1461:0055).
    if (vendor, device) == ("0x1461", "0x0055"):
        return MODEL_GC573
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


def detect_capture_cards(use_cache: bool = True) -> List[Dict[str, object]]:
    """Return detected capture cards via ``everlive-ctl detect --json`` (cached)."""
    global _DETECT_CACHE
    if use_cache and _DETECT_CACHE is not None:
        return [dict(c) for c in _DETECT_CACHE]

    ctl = shutil.which("everlive-ctl")
    if not ctl:
        _warn_cli_missing("everlive-ctl not found on PATH")
        return []

    try:
        out = subprocess.run(
            [ctl, "detect", "--json"],
            capture_output=True,
            text=True,
            timeout=1.5,
        )
    except (OSError, subprocess.SubprocessError) as exc:
        _warn_cli_missing(str(exc))
        return []

    if out.returncode != 0:
        _warn_cli_missing(f"exit {out.returncode}")
        return []

    try:
        payload = json.loads(out.stdout)
        cards = payload.get("cards", [])
        if isinstance(cards, list):
            _DETECT_CACHE = [dict(c) for c in cards if isinstance(c, dict)]
            return [dict(c) for c in _DETECT_CACHE]
    except ValueError as exc:
        _warn_cli_missing(f"invalid JSON: {exc}")
    return []


def _detect_usb_from_sysfs(base: str = "/sys/bus/usb/devices") -> Optional[str]:
    try:
        entries = os.listdir(base)
    except OSError:
        return None
    for entry in sorted(entries):
        dev = os.path.join(base, entry)
        vendor = _read_text(os.path.join(dev, "idVendor")).lower()
        product = _read_text(os.path.join(dev, "idProduct")).lower()
        model = USB_MATCHES.get((vendor, product))
        if model is not None:
            return model
    return None


def _detect_from_sysfs() -> Optional[str]:
    cards = detect_pci_cards()
    if cards:
        return cards[0]["model"]
    return _detect_usb_from_sysfs()


def _profile_from_json_card(card: Dict[str, object]) -> Optional[CardProfile]:
    model = str(card.get("model", "")).lower()
    if model not in _STATIC_PROFILES:
        return None
    base = _STATIC_PROFILES[model]
    caps_raw = card.get("capabilities")
    caps = (
        frozenset(str(c) for c in caps_raw)
        if isinstance(caps_raw, list) and caps_raw
        else base.capabilities
    )
    return CardProfile(
        model=base.model,
        display_name=base.display_name,
        capabilities=caps,
        input_count=int(card.get("input_ports", base.input_count)),
        v4l2_nodes=base.v4l2_nodes,
        preload_nodes=base.preload_nodes,
        preload_library=base.preload_library,
        source="everlive-ctl",
    )


def _parse_ctl_detect(text: str) -> Optional[CardProfile]:
    model = None
    capabilities: set[str] = set()
    for line in text.splitlines():
        stripped = line.strip()
        if stripped.startswith("Model Slug:"):
            model = stripped.split(":", 1)[1].strip().lower()
        elif stripped.startswith("Capabilities:"):
            payload = stripped.split(":", 1)[1].strip()
            for raw in payload.split(","):
                name = raw.strip().lower()
                cap = _CAPABILITY_NAMES.get(name)
                if cap:
                    capabilities.add(cap)
    if model not in _STATIC_PROFILES:
        return None
    base = _STATIC_PROFILES[model]
    return CardProfile(
        model=base.model,
        display_name=base.display_name,
        capabilities=frozenset(capabilities) if capabilities else base.capabilities,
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

    cards = detect_capture_cards(use_cache=False)
    if cards:
        profile = _profile_from_json_card(cards[0])
        if profile is not None:
            return profile

    ctl = shutil.which("everlive-ctl")
    if ctl:
        try:
            out = subprocess.run([ctl, "detect"], capture_output=True, text=True, timeout=1.5)
            if out.returncode == 0:
                profile = _parse_ctl_detect(out.stdout)
                if profile is not None:
                    return profile
        except (OSError, subprocess.SubprocessError, ValueError):
            pass

    model = _detect_from_sysfs()
    if model in _STATIC_PROFILES:
        return _STATIC_PROFILES[model]
    return GC573_PROFILE
