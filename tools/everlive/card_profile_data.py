#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-2.0-only
"""Generated card registry data from data/cards/*.json. Do not edit by hand."""

from __future__ import annotations

from typing import Any, Dict, Tuple

CARD_MANIFESTS: Dict[str, Dict[str, Any]] = {
    "gc570d": {
        "slug": "gc570d",
        "name": "AVerMedia Live Gamer DUO (GC570D)",
        "display_name": "GC570D · Live Gamer DUO",
        "bus": "pci",
        "socket": "gc570d.sock",
        "input_count": 2,
        "v4l2_nodes": ("/dev/video10", "/dev/video11"),
        "preload_nodes": ("/dev/video60", "/dev/video61"),
        "preload_library": "libgc570d-v4l2.so",
        "kernel_drivers": ("gc570d",),
        "capabilities": (
            "video",
            "audio",
            "passthrough",
            "edid",
            "1080p60",
            "dual_input",
            "rgb_led",
            "hardware_splitter",
        ),
    },
    "gc573": {
        "slug": "gc573",
        "name": "AVerMedia Live Gamer 4K (GC573)",
        "display_name": "GC573 · Live Gamer 4K",
        "bus": "pci",
        "socket": "everlive.sock",
        "input_count": 1,
        "v4l2_nodes": ("/dev/video10",),
        "preload_nodes": ("/dev/video63",),
        "preload_library": "libgc573-v4l2.so",
        "kernel_drivers": ("open_gc573",),
        "capabilities": (
            "video",
            "audio",
            "passthrough",
            "edid",
            "4k60",
            "1440p120",
            "1080p240",
            "1080p60",
            "hdr",
            "rgb_led",
            "bitstream_audio",
            "framegen",
        ),
    },
    "hwsuhd": {
        "slug": "hwsuhd",
        "name": "HWS UHD 4K60 Capture (VS2583)",
        "display_name": "HWS UHD · 4K60 Capture",
        "bus": "pci",
        "socket": "hwsuhd.sock",
        "input_count": 1,
        "v4l2_nodes": ("/dev/video10",),
        "preload_nodes": ("/dev/video64",),
        "preload_library": "libhwsuhd-v4l2.so",
        "kernel_drivers": (),
        "capabilities": ("video", "audio", "passthrough", "4k60", "1080p60"),
    },
    "gc553g2": {
        "slug": "gc553g2",
        "name": "AVerMedia Live Gamer ULTRA 2.1 (GC553G2)",
        "display_name": "GC553G2 · Live Gamer ULTRA 2.1",
        "bus": "usb",
        "socket": "gc553g2.sock",
        "input_count": 1,
        "v4l2_nodes": (),
        "preload_nodes": (),
        "preload_library": "",
        "kernel_drivers": ("uvcvideo",),
        "capabilities": (
            "video",
            "audio",
            "passthrough",
            "edid",
            "4k60",
            "4k120",
            "1440p120",
            "1080p240",
            "1080p60",
            "hdr",
            "rgb_led",
        ),
    },
}

PCI_EXACT_MATCHES: Dict[Tuple[str, str, str], str] = {
    ("0x1461", "0x0054", "0x5700"): "gc570d",
    ("0x1461", "0x0054", "0x5730"): "gc573",
    ("0x8888", "0x8581", "0x0007"): "hwsuhd",
    ("0x8888", "0x85a1", "0x0007"): "hwsuhd",
    ("0x8888", "0x8591", "0x0007"): "hwsuhd",
    ("0x1f33", "0x8581", "0x0007"): "hwsuhd",
}

PCI_WILDCARD_MATCHES: Dict[Tuple[str, str], str] = {
    ("0x1461", "0x0054"): "gc573",
    ("0x1461", "0x0055"): "gc573",
}

USB_MATCHES: Dict[Tuple[str, str], str] = {
    ("07ca", "2553"): "gc553g2",
}
