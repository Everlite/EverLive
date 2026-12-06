#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-2.0-only
"""Generate C, Python, shell, and Markdown artifacts from data/cards/*.json."""

from __future__ import annotations

import argparse
import json
import os
import sys
from pathlib import Path
from typing import Any, Dict, List

REPO_ROOT = Path(__file__).resolve().parents[2]
CARDS_DIR = REPO_ROOT / "data" / "cards"

CAP_TO_C_FLAG = {
    "video": "EVERLIVE_CAP_VIDEO_CAPTURE",
    "audio": "EVERLIVE_CAP_AUDIO_CAPTURE",
    "passthrough": "EVERLIVE_CAP_PASSTHROUGH",
    "edid": "EVERLIVE_CAP_EDID_PASSTHROUGH",
    "1080p60": "EVERLIVE_CAP_1080P60",
    "4k60": "EVERLIVE_CAP_4K60",
    "1440p120": "EVERLIVE_CAP_1440P120",
    "1080p240": "EVERLIVE_CAP_1080P240",
    "hdr": "EVERLIVE_CAP_HDR10",
    "dual_input": "EVERLIVE_CAP_DUAL_INPUT",
    "rgb_led": "EVERLIVE_CAP_RGB_LED",
    "bitstream_audio": "EVERLIVE_CAP_BITSTREAM_AUDIO",
    "framegen": "EVERLIVE_CAP_FRAMEGEN",
    "hardware_splitter": "EVERLIVE_CAP_HARDWARE_SPLITTER",
    "4k120": "EVERLIVE_CAP_4K120",
}

CAP_DISPLAY_NAMES = {
    "video": "Video-Capture",
    "audio": "Audio-Capture",
    "passthrough": "Passthrough",
    "edid": "EDID-Passthrough",
    "4k60": "4K60",
    "4k120": "4K120",
    "1440p120": "1440p120",
    "1080p240": "1080p240",
    "1080p60": "1080p60",
    "hdr": "HDR10",
    "dual_input": "Dual-Input",
    "rgb_led": "RGB-LED",
    "bitstream_audio": "Bitstream-Audio (AC3/DTS)",
    "framegen": "Lossless Scaling (lsfg-vk)",
    "hardware_splitter": "Hardware-Splitter",
}

CARD_ORDER = ("gc570d", "gc573", "hwsuhd", "gc553g2")


def load_manifests(cards_dir: Path = CARDS_DIR) -> List[Dict[str, Any]]:
    manifests: Dict[str, Dict[str, Any]] = {}
    seen_sockets: Dict[str, str] = {}
    for path in sorted(cards_dir.glob("*.json")):
        data = json.loads(path.read_text(encoding="utf-8"))
        slug = data["slug"]
        if slug in manifests:
            raise ValueError(f"Duplicate card slug: {slug}")
        socket_name = data["socket"]
        if not socket_name or socket_name in seen_sockets:
            raise ValueError(f"Invalid or duplicate socket {socket_name!r} for {slug}")
        seen_sockets[socket_name] = slug
        for cap in data["capabilities"]:
            if cap not in CAP_TO_C_FLAG:
                raise ValueError(f"Unknown capability {cap!r} in {path.name}")
        manifests[slug] = data
    ordered = [manifests[s] for s in CARD_ORDER if s in manifests]
    for slug in sorted(manifests):
        if slug not in CARD_ORDER:
            ordered.append(manifests[slug])
    return ordered


def render_c_header(manifests: List[Dict[str, Any]]) -> str:
    lines = [
        "/* SPDX-License-Identifier: GPL-2.0-only */",
        "/*",
        " * everlive_card_registry.h — GENERATED FILE, DO NOT EDIT BY HAND.",
        " * Regenerate with: python3 tools/cards/gen.py",
        " */",
        "",
        "#ifndef EVERLIVE_CARD_REGISTRY_H",
        "#define EVERLIVE_CARD_REGISTRY_H",
        "",
        "struct everlive_usb_desc {",
        "\tuint16_t vendor_id;",
        "\tuint16_t product_id;",
        "\tconst char *model_slug;",
        "\tconst char *name;",
        "\tuint32_t capabilities;",
        "\tint num_input_ports;",
        "};",
        "",
        "#define EVERLIVE_GENERATED_PCI_REGISTRY_ENTRIES(DEFAULT_OPS_PTR) \\",
    ]

    pci_blocks: List[str] = []
    usb_blocks: List[str] = []
    for card in manifests:
        caps_expr = " | ".join(CAP_TO_C_FLAG[c] for c in card["capabilities"])
        if card["bus"] == "pci":
            for entry in card.get("pci_ids", []):
                fb = "true" if entry.get("fallback_match") else "false"
                pci_blocks.append(
                    "\t{\n"
                    f"\t\t.vendor_id = {entry['vendor']},\n"
                    f"\t\t.device_id = {entry['device']},\n"
                    f"\t\t.subsystem_id = {entry['subsystem']},\n"
                    f'\t\t.model_slug = "{card["slug"]}",\n'
                    f'\t\t.name = "{entry["name"]}",\n'
                    f"\t\t.capabilities = {caps_expr},\n"
                    f"\t\t.num_input_ports = {card['input_count']},\n"
                    "\t\t.ops = (DEFAULT_OPS_PTR),\n"
                    f"\t\t.fallback_match = {fb},\n"
                    "\t},"
                )
        elif card["bus"] == "usb":
            for entry in card.get("usb_ids", []):
                usb_blocks.append(
                    "\t{\n"
                    f"\t\t.vendor_id = {entry['vendor']},\n"
                    f"\t\t.product_id = {entry['product']},\n"
                    f'\t\t.model_slug = "{card["slug"]}",\n'
                    f'\t\t.name = "{entry["name"]}",\n'
                    f"\t\t.capabilities = {caps_expr},\n"
                    f"\t\t.num_input_ports = {card['input_count']},\n"
                    "\t},"
                )

    for block in pci_blocks:
        for b_line in block.splitlines():
            lines.append(f"{b_line} \\")
    lines.append("\t/* end generated PCI entries */")
    lines.append("")
    lines.append("#define EVERLIVE_GENERATED_USB_REGISTRY_ENTRIES \\")
    for block in usb_blocks:
        for b_line in block.splitlines():
            lines.append(f"{b_line} \\")
    lines.append("\t/* end generated USB entries */")
    lines.extend(["", "#endif /* EVERLIVE_CARD_REGISTRY_H */", ""])
    return "\n".join(lines)


def _py_str(val: str) -> str:
    return json.dumps(val, ensure_ascii=False)


def _py_tuple_items(items: List[str]) -> str:
    if not items:
        return ""
    joined = ", ".join(_py_str(x) for x in items)
    if len(items) == 1:
        return f"{joined},"
    return joined


def render_python_data(manifests: List[Dict[str, Any]]) -> str:
    lines = [
        "#!/usr/bin/env python3",
        "# SPDX-License-Identifier: GPL-2.0-only",
        '"""Generated card registry data from data/cards/*.json. Do not edit by hand."""',
        "",
        "from __future__ import annotations",
        "",
        "from typing import Any, Dict, Tuple",
        "",
        "CARD_MANIFESTS: Dict[str, Dict[str, Any]] = {",
    ]
    for card in manifests:
        v4l2 = _py_tuple_items(card["v4l2_nodes"])
        preload = _py_tuple_items(card["preload_nodes"])
        kdrv = _py_tuple_items(card["kernel_drivers"])
        caps_inline = _py_tuple_items(card["capabilities"])
        lines.extend(
            [
                f"    {_py_str(card['slug'])}: {{",
                f'        "slug": {_py_str(card["slug"])},',
                f'        "name": {_py_str(card["name"])},',
                f'        "display_name": {_py_str(card["display_name"])},',
                f'        "bus": {_py_str(card["bus"])},',
                f'        "socket": {_py_str(card["socket"])},',
                f'        "input_count": {card["input_count"]!r},',
                f'        "v4l2_nodes": ({v4l2}),',
                f'        "preload_nodes": ({preload}),',
                f'        "preload_library": {_py_str(card["preload_library"])},',
                f'        "kernel_drivers": ({kdrv}),',
            ]
        )
        if len(f'        "capabilities": ({caps_inline}),') > 88:
            lines.append('        "capabilities": (')
            for c in card["capabilities"]:
                lines.append(f"            {_py_str(c)},")
            lines.append("        ),")
        else:
            lines.append(f'        "capabilities": ({caps_inline}),')
        lines.append("    },")
    lines.append("}")
    lines.append("")
    lines.append("PCI_EXACT_MATCHES: Dict[Tuple[str, str, str], str] = {")
    for card in manifests:
        for entry in card.get("pci_ids", []):
            if entry["subsystem"] != "0x0000":
                lines.append(
                    f"    ({_py_str(entry['vendor'].lower())}, {_py_str(entry['device'].lower())}, {_py_str(entry['subsystem'].lower())}): {_py_str(card['slug'])},"
                )
    lines.append("}")
    lines.append("")
    lines.append("PCI_WILDCARD_MATCHES: Dict[Tuple[str, str], str] = {")
    for card in manifests:
        for entry in card.get("pci_ids", []):
            if entry["subsystem"] == "0x0000" or entry.get("fallback_match"):
                lines.append(
                    f"    ({_py_str(entry['vendor'].lower())}, {_py_str(entry['device'].lower())}): {_py_str(card['slug'])},"
                )
    lines.append("}")
    lines.append("")
    lines.append("USB_MATCHES: Dict[Tuple[str, str], str] = {")
    for card in manifests:
        for entry in card.get("usb_ids", []):
            v = entry["vendor"].lower().removeprefix("0x")
            p = entry["product"].lower().removeprefix("0x")
            lines.append(f"    ({_py_str(v)}, {_py_str(p)}): {_py_str(card['slug'])},")
    lines.append("}")
    lines.append("")
    return "\n".join(lines)


def render_shell_env(manifests: List[Dict[str, Any]]) -> str:
    lines = [
        "#!/bin/sh",
        "# SPDX-License-Identifier: GPL-2.0-only",
        "# GENERATED FILE — DO NOT EDIT BY HAND.",
        "# Regenerate with: python3 tools/cards/gen.py",
        "#",
        "# Maps a card slug (or detected card from everlive-ctl detect --json) to",
        "# shell metadata variables for play.sh, everlive-service.sh, and installers.",
        "# shellcheck disable=SC2034",
        "",
        "everlive_card_env() {",
        '\tcase "${1:-}" in',
    ]
    for card in manifests:
        v4l2_primary = card["v4l2_nodes"][0] if card["v4l2_nodes"] else ""
        v4l2_secondary = card["v4l2_nodes"][1] if len(card["v4l2_nodes"]) > 1 else ""
        lines.extend(
            [
                f"\t\t{card['slug']})",
                f'\t\t\tCARD_NAME="{card["name"]}"',
                f'\t\t\tCARD_BUS="{card["bus"]}"',
                f'\t\t\tCARD_SOCKET="{card["socket"]}"',
                f'\t\t\tCARD_ENGINE_BIN="{card["engine_bin"]}"',
                f'\t\t\tCARD_ENGINE_DIR="{card["engine_dir"]}"',
                f'\t\t\tCARD_BIND_SLUG="{card["bind_card"]}"',
                f'\t\t\tCARD_V4L2_PRIMARY="{v4l2_primary}"',
                f'\t\t\tCARD_V4L2_SECONDARY="{v4l2_secondary}"',
                "\t\t\treturn 0",
                "\t\t\t;;",
            ]
        )
    lines.extend(
        [
            "\t\t*)",
            "\t\t\treturn 1",
            "\t\t\t;;",
            "\tesac",
            "}",
            "",
        ]
    )
    return "\n".join(lines)


def render_docs_md(manifests: List[Dict[str, Any]]) -> str:
    lines = [
        "# Supported Capture Cards",
        "",
        "<!-- GENERATED FILE — DO NOT EDIT BY HAND. Run: python3 tools/cards/gen.py -->",
        "",
        "| Slug | Name | Bus | Hardware IDs | V4L2 Nodes | Socket | Capabilities |",
        "| --- | --- | --- | --- | --- | --- | --- |",
    ]
    for card in manifests:
        if card["bus"] == "pci":
            ids = ", ".join(
                f"`{e['vendor']}:{e['device']}` (subsys `{e['subsystem']}`)"
                for e in card.get("pci_ids", [])
            )
        else:
            ids = ", ".join(f"`{e['vendor']}:{e['product']}`" for e in card.get("usb_ids", []))
        nodes = (
            ", ".join(f"`{n}`" for n in card["v4l2_nodes"]) if card["v4l2_nodes"] else "UVC (`mpv`)"
        )
        caps = ", ".join(CAP_DISPLAY_NAMES.get(c, c) for c in card["capabilities"])
        lines.append(
            f"| `{card['slug']}` | {card['name']} | {card['bus'].upper()} | "
            f"{ids} | {nodes} | `{card['socket']}` | {caps} |"
        )
    lines.append("")
    return "\n".join(lines)


def generate_outputs(repo_root: Path = REPO_ROOT) -> Dict[Path, str]:
    manifests = load_manifests(repo_root / "data" / "cards")
    return {
        repo_root / "tools" / "libeverlive-core" / "everlive_card_registry.h": render_c_header(
            manifests
        ),
        repo_root / "tools" / "everlive" / "card_profile_data.py": render_python_data(manifests),
        repo_root / "packaging" / "libexec" / "everlive-card-env": render_shell_env(manifests),
        repo_root / "docs" / "CARDS.md": render_docs_md(manifests),
    }


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--check",
        action="store_true",
        help="Verify generated files are up to date without writing",
    )
    args = parser.parse_args()

    outputs = generate_outputs()
    stale: List[Path] = []
    for path, content in outputs.items():
        if args.check:
            current = path.read_text(encoding="utf-8") if path.exists() else None
            if current != content:
                stale.append(path)
        else:
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(content, encoding="utf-8")
            if path.name == "everlive-card-env":
                os.chmod(path, 0o755)
    if args.check and stale:
        for p in stale:
            print(f"STALE: {p.relative_to(REPO_ROOT)}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
