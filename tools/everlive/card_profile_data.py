#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-2.0-only
"""Generated from data/cards/*.json by tools/cards/gen.py — do not edit."""

from __future__ import annotations

CAM_NODE = "/dev/video65"
DEFAULT_LOOPBACK_NODES = ("/dev/video10", "/dev/video11")
NODE_ALLOCATIONS = {
    "loopback": ["/dev/video10", "/dev/video11"],
    "cam": ["/dev/video65"],
    "gc570d": ["/dev/video60", "/dev/video61"],
    "gc573": ["/dev/video63"],
    "hwsuhd": ["/dev/video64"],
}

HUB_SHORTCUTS = (
    ("F / F11 / Double-click", "Toggle Cinema Fullscreen"),
    ("Esc", "Exit Fullscreen"),
    ("G", "Cycle Frame Generation"),
    ("I", "Toggle On-Screen Stats"),
    ("H", "Toggle HDR Tonemapping"),
    ("M", "Mute Or Unmute Audio"),
    ("A", "Cycle Aspect Ratio"),
    ("+ / -", "Volume Up / Down (5%)"),
    ("Ctrl+Shift+A", "Toggle Simple / Advanced View"),
    ("Ctrl+R", "Start / Stop Video Recording"),
    ("T", "Dock Remote Video"),
    ("F1 / ?", "Open Keyboard Shortcuts"),
)
ENGINE_SHORTCUTS = (
    ("I", "Toggle Performance HUD"),
    ("L", "Cycle Scaling Mode"),
    ("Alt + Z", "Toggle Quick Navigation Bar"),
    ("P", "Toggle OSD Position (Top / Bottom)"),
)

CARD_MANIFESTS = [
    {
        "slug": "gc570d",
        "name": "AVerMedia Live Gamer DUO (GC570D)",
        "display_name": "GC570D · Live Gamer DUO",
        "short_label": "GC570D • DUO",
        "bus": "pci",
        "socket": "everlive-gc570d.sock",
        "engine_dir": "opengc570d-userd",
        "engine_bin": "opengc570d-userd",
        "input_count": 2,
        "v4l2_nodes": ["/dev/video10", "/dev/video11"],
        "preload_nodes": ["/dev/video60", "/dev/video61"],
        "preload_library": "libgc570d-v4l2.so",
        "ui": {
            "controls": [
                "edid",
                "edid_policy",
                "dual_input",
                "rgb_led",
                "v4l2_loopback",
            ],
            "edid_policy": "bridge_copy",
            "audio_channels_note": "The Live Gamer DUO engine publishes stereo only.",
        },
        "capabilities": [
            "video",
            "audio",
            "passthrough",
            "edid",
            "1080p60",
            "dual_input",
            "rgb_led",
            "hardware_splitter",
        ],
        "pci_matches": [
            {
                "vendor": "0x1461",
                "device": "0x0054",
                "subsystem": "0x5700",
                "fallback_match": False,
                "name": "AVerMedia Live Gamer DUO (GC570D)",
            }
        ],
    },
    {
        "slug": "gc573",
        "name": "AVerMedia Live Gamer 4K (GC573)",
        "display_name": "GC573 · Live Gamer 4K",
        "short_label": "GC573 • 4K",
        "bus": "pci",
        "socket": "everlive.sock",
        "engine_dir": "opengc573-userd",
        "engine_bin": "gc573_user_streamer",
        "input_count": 1,
        "v4l2_nodes": ["/dev/video10"],
        "preload_nodes": ["/dev/video63"],
        "preload_library": "libgc573-v4l2.so",
        "ui": {
            "controls": [
                "edid",
                "edid_presets",
                "hdr",
                "framegen",
                "rgb_led",
                "bitstream_audio",
                "service_audio_tap",
                "v4l2_loopback",
            ],
        },
        "capabilities": [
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
        ],
        "pci_matches": [
            {
                "vendor": "0x1461",
                "device": "0x0054",
                "subsystem": "0x5730",
                "fallback_match": True,
                "name": "AVerMedia Live Gamer 4K (GC573)",
            },
            {
                "vendor": "0x1461",
                "device": "0x0055",
                "subsystem": "0x0000",
                "fallback_match": False,
                "name": "AVerMedia Live Gamer 4K / BOLT (GC573)",
            },
        ],
    },
    {
        "slug": "hwsuhd",
        "name": "HWS UHD 4K60 Capture",
        "display_name": "HWS UHD · 4K60 Capture",
        "short_label": "HWS • 4K",
        "bus": "pci",
        "socket": "everlive-hwsuhd.sock",
        "engine_dir": "openhws-userd",
        "engine_bin": "hws_user_streamer",
        "input_count": 1,
        "v4l2_nodes": ["/dev/video10"],
        "preload_nodes": ["/dev/video64"],
        "preload_library": "libhwsuhd-v4l2.so",
        "ui": {
            "controls": ["v4l2_loopback"],
            "audio_channels_note": "This card delivers 48 kHz stereo only.",
        },
        "capabilities": [
            "video",
            "audio",
            "passthrough",
            "4k60",
            "1080p60",
        ],
        "pci_matches": [
            {
                "vendor": "0x8888",
                "device": "0x8581",
                "subsystem": "0x0007",
                "fallback_match": False,
                "name": "HWS UHD 4K60 Capture",
            },
            {
                "vendor": "0x8888",
                "device": "0x85a1",
                "subsystem": "0x0007",
                "fallback_match": False,
                "name": "HWS UHD 4K60 Capture",
            },
            {
                "vendor": "0x8888",
                "device": "0x8591",
                "subsystem": "0x0007",
                "fallback_match": False,
                "name": "HWS UHD 4K60 Capture",
            },
            {
                "vendor": "0x1f33",
                "device": "0x8581",
                "subsystem": "0x0007",
                "fallback_match": False,
                "name": "HWS UHD 4K60 Capture",
            },
        ],
    },
    {
        "slug": "gc553g2",
        "name": "AVerMedia Live Gamer ULTRA 2.1 (GC553G2)",
        "display_name": "GC553G2 · Live Gamer ULTRA 2.1",
        "short_label": "GC553G2 • 4K",
        "bus": "usb",
        "socket": "everlive-gc553g2.sock",
        "engine_dir": "",
        "engine_bin": "",
        "input_count": 1,
        "v4l2_nodes": [],
        "preload_nodes": [],
        "preload_library": "",
        "ui": {
            "controls": [
                "edid",
                "edid_presets",
                "hdr",
                "rgb_led",
            ],
        },
        "capabilities": [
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
        ],
        "usb_matches": [
            {
                "vendor": "0x07ca",
                "product": "0x2553",
                "name": "AVerMedia Live Gamer ULTRA 2.1 (GC553G2)",
            }
        ],
    },
]
