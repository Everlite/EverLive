#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-2.0-only
"""Generate C, Python, shell, and Markdown card registry artifacts from data/cards/*.json."""

from __future__ import annotations

import argparse
import json
import sys
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parents[2]
CARDS_DIR = REPO_ROOT / "data" / "cards"

CAP_TO_C_FLAG = {
    "video": "EVERLIVE_CAP_VIDEO_CAPTURE",
    "audio": "EVERLIVE_CAP_AUDIO_CAPTURE",
    "passthrough": "EVERLIVE_CAP_PASSTHROUGH",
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
    "edid": "EVERLIVE_CAP_EDID_PASSTHROUGH",
    "4k120": "EVERLIVE_CAP_4K120",
}

CARD_ORDER = ("gc570d", "gc573", "hwsuhd", "gc553g2")


def load_manifests(cards_dir: Path = CARDS_DIR) -> list[dict]:
    raw_paths = sorted(cards_dir.glob("*.json"))
    by_slug: dict[str, dict] = {}
    seen_sockets: set[str] = set()
    for path in raw_paths:
        data = json.loads(path.read_text(encoding="utf-8"))
        slug = str(data["slug"])
        if slug in by_slug:
            raise ValueError(f"Duplicate card slug: {slug}")
        sock = str(data["socket"])
        if sock in seen_sockets:
            raise ValueError(f"Duplicate card socket: {sock}")
        seen_sockets.add(sock)
        for cap in data["capabilities"]:
            if cap not in CAP_TO_C_FLAG:
                raise ValueError(f"Unknown capability '{cap}' in {path}")
        by_slug[slug] = data

    ordered: list[dict] = []
    for slug in CARD_ORDER:
        if slug in by_slug:
            ordered.append(by_slug.pop(slug))
    for slug in sorted(by_slug):
        ordered.append(by_slug[slug])
    return ordered


def render_c_header(manifests: list[dict]) -> str:
    lines = [
        "/* SPDX-License-Identifier: GPL-2.0-only */",
        "/*",
        " * Generated from data/cards/ manifests by tools/cards/gen.py — do not edit.",
        " */",
        "",
        "#ifndef EVERLIVE_CARD_REGISTRY_H",
        "#define EVERLIVE_CARD_REGISTRY_H",
        "",
        "#define EVERLIVE_CARD_REGISTRY_ENTRIES \\",
    ]
    entries: list[str] = []
    for card in manifests:
        cap_expr = " | ".join(CAP_TO_C_FLAG[c] for c in card["capabilities"])
        for m in card.get("pci_matches", []):
            fb = "true" if m.get("fallback_match") else "false"
            name = m.get("name", card["name"]).replace('"', '\\"')
            entries.append(
                "\t{\n"
                f"\t\t.vendor_id = {m['vendor']},\n"
                f"\t\t.device_id = {m['device']},\n"
                f"\t\t.subsystem_id = {m['subsystem']},\n"
                f'\t\t.model_slug = "{card["slug"]}",\n'
                f'\t\t.name = "{name}",\n'
                f"\t\t.capabilities = {cap_expr},\n"
                f"\t\t.num_input_ports = {card['input_count']},\n"
                "\t\t.ops = &kEverliveDefaultOps,\n"
                f"\t\t.fallback_match = {fb},\n"
                "\t},"
            )
        for u in card.get("usb_matches", []):
            name = u.get("name", card["name"]).replace('"', '\\"')
            entries.append(
                "\t{\n"
                f"\t\t.vendor_id = {u['vendor']},\n"
                f"\t\t.device_id = {u['product']},\n"
                "\t\t.subsystem_id = 0,\n"
                f'\t\t.model_slug = "{card["slug"]}",\n'
                f'\t\t.name = "{name}",\n'
                f"\t\t.capabilities = {cap_expr},\n"
                f"\t\t.num_input_ports = {card['input_count']},\n"
                "\t\t.ops = &kEverliveDefaultOps,\n"
                "\t\t.fallback_match = false,\n"
                "\t},"
            )

    body = "\n".join(entries).replace("\n", " \\\n")
    lines.append(body)
    lines.extend(["", "#endif /* EVERLIVE_CARD_REGISTRY_H */", ""])
    return "\n".join(lines)


def _py_scalar(val: object) -> str:
    if val is True:
        return "True"
    if val is False:
        return "False"
    if val is None:
        return "None"
    if isinstance(val, str):
        return json.dumps(val, ensure_ascii=False)
    return repr(val)


def _format_py_value(val: object, indent: int = 0) -> str:
    pad = " " * indent
    inner = " " * (indent + 4)
    if isinstance(val, dict):
        if not val:
            return "{}"
        items = [
            f"{inner}{json.dumps(k)}: {_format_py_value(v, indent + 4)}," for k, v in val.items()
        ]
        return "{\n" + "\n".join(items) + f"\n{pad}}}"
    if isinstance(val, list):
        if not val:
            return "[]"
        if all(isinstance(x, (str, int, float, bool, type(None))) for x in val):
            inline = "[" + ", ".join(_py_scalar(x) for x in val) + "]"
            if len(val) <= 3 and len(inline) <= 72:
                return inline
        if len(val) == 1 and isinstance(val[0], dict):
            return "[\n" + inner + _format_py_value(val[0], indent + 4) + f"\n{pad}]"
        items = [f"{inner}{_format_py_value(x, indent + 4)}," for x in val]
        return "[\n" + "\n".join(items) + f"\n{pad}]"
    return _py_scalar(val)


def render_python_data(manifests: list[dict]) -> str:
    specs_repr = _format_py_value(manifests, 0)
    return (
        "#!/usr/bin/env python3\n"
        "# SPDX-License-Identifier: GPL-2.0-only\n"
        '"""Generated from data/cards/*.json by tools/cards/gen.py — do not edit."""\n\n'
        "from __future__ import annotations\n\n"
        f"CARD_MANIFESTS = {specs_repr}\n"
    )


def render_shell_helper(manifests: list[dict]) -> str:
    pci_cases: list[str] = []
    usb_cases: list[str] = []
    for card in manifests:
        slug = card["slug"]
        for m in card.get("pci_matches", []):
            v = m["vendor"].lower()
            d = m["device"].lower()
            s = m["subsystem"].lower()
            if m.get("fallback_match") or s == "0x0000":
                pci_cases.append(f'        "{v} {d} "*) echo "{slug}"; return 0 ;;')
            else:
                pci_cases.append(f'        "{v} {d} {s} ") echo "{slug}"; return 0 ;;')
        for u in card.get("usb_matches", []):
            v = u["vendor"].lower().removeprefix("0x")
            p = u["product"].lower().removeprefix("0x")
            usb_cases.append(f'        "{v}:{p}") echo "{slug}"; return 0 ;;')

    # Put exact subsystem matches before fallback wildcard matches.
    exact = [c for c in pci_cases if not c.endswith("return 0 ;;") or "*)" not in c]
    wildcard = [c for c in pci_cases if "*)" in c]
    all_pci = "\n".join(exact + wildcard)
    all_usb = "\n".join(usb_cases)

    return f"""#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-2.0-only
# Generated from data/cards/*.json by tools/cards/gen.py — do not edit.
# shellcheck disable=SC2034

everlive_card_model_for_bdf() {{
    local bdf="${{1:-}}"
    local dev="/sys/bus/pci/devices/${{bdf}}"
    local vendor device subsystem

    [ -n "${{bdf}}" ] && [ -r "${{dev}}/vendor" ] && [ -r "${{dev}}/device" ] || return 1
    [ -r "${{dev}}/subsystem_device" ] || return 1
    vendor="$(tr '[:upper:]' '[:lower:]' < "${{dev}}/vendor" 2>/dev/null || true)"
    device="$(tr '[:upper:]' '[:lower:]' < "${{dev}}/device" 2>/dev/null || true)"
    subsystem="$(tr '[:upper:]' '[:lower:]' < "${{dev}}/subsystem_device" 2>/dev/null || true)"
    case "${{vendor}} ${{device}} ${{subsystem}} " in
{all_pci}
        *) return 1 ;;
    esac
}}

everlive_card_model_for_usb() {{
    local dev="${{1:-}}"
    local vendor product

    [ -r "${{dev}}/idVendor" ] && [ -r "${{dev}}/idProduct" ] || return 1
    vendor="$(tr '[:upper:]' '[:lower:]' < "${{dev}}/idVendor" 2>/dev/null || true)"
    product="$(tr '[:upper:]' '[:lower:]' < "${{dev}}/idProduct" 2>/dev/null || true)"
    case "${{vendor}}:${{product}}" in
{all_usb}
        *) return 1 ;;
    esac
}}

everlive_find_card_of_model() {{
    local wanted="${{1:-}}"
    local dev bdf

    for dev in /sys/bus/pci/devices/*; do
        [ -e "${{dev}}" ] || continue
        bdf="$(basename "${{dev}}")"
        if [ "$(everlive_card_model_for_bdf "${{bdf}}" || true)" = "${{wanted}}" ]; then
            echo "${{bdf}}"
            return 0
        fi
    done
    return 1
}}

everlive_detect_primary_card() {{
    local ctl_bin="${{1:-}}"
    local json_out=""
    local dev bdf model

    CARD_MODEL=""
    CARD_PCI=""

    if [ -n "${{ctl_bin}}" ] && [ -x "${{ctl_bin}}" ]; then
        json_out="$("${{ctl_bin}}" detect --json 2>/dev/null || true)"
        if [ -n "${{json_out}}" ]; then
            local parsed
            parsed="$(python3 -c '
import json, sys
try:
    cards = json.loads(sys.argv[1]).get("cards", [])
except Exception:
    sys.exit(0)
pci = [c for c in cards if c.get("bus") == "pci"]
pick = pci[0] if pci else (cards[0] if cards else None)
if pick:
    print(pick.get("model", ""))
    print(pick.get("pci", "") or "")
' "${{json_out}}" 2>/dev/null || true)"
            CARD_MODEL="$(printf '%s\n' "${{parsed}}" | sed -n '1p')"
            CARD_PCI="$(printf '%s\n' "${{parsed}}" | sed -n '2p')"
            if [ -n "${{CARD_MODEL}}" ]; then
                return 0
            fi
        fi
    fi

    for dev in /sys/bus/pci/devices/*; do
        [ -e "${{dev}}" ] || continue
        bdf="$(basename "${{dev}}")"
        model="$(everlive_card_model_for_bdf "${{bdf}}" || true)"
        if [ "${{model}}" = "gc570d" ] || [ "${{model}}" = "gc573" ]; then
            CARD_MODEL="${{model}}"
            CARD_PCI="${{bdf}}"
            return 0
        fi
    done

    for dev in /sys/bus/pci/devices/*; do
        [ -e "${{dev}}" ] || continue
        bdf="$(basename "${{dev}}")"
        model="$(everlive_card_model_for_bdf "${{bdf}}" || true)"
        if [ "${{model}}" = "hwsuhd" ]; then
            CARD_MODEL="${{model}}"
            CARD_PCI="${{bdf}}"
            return 0
        fi
    done

    for dev in /sys/bus/usb/devices/*; do
        [ -e "${{dev}}" ] || continue
        model="$(everlive_card_model_for_usb "${{dev}}" || true)"
        if [ -n "${{model}}" ]; then
            CARD_MODEL="${{model}}"
            CARD_PCI=""
            return 0
        fi
    done

    return 1
}}
"""


def render_docs_md(manifests: list[dict]) -> str:
    lines = [
        "# Supported Capture Cards",
        "",
        "<!-- Generated from data/cards/*.json by tools/cards/gen.py — do not edit. -->",
        "",
        "| Slug | Name | Bus | Hardware IDs | Inputs | V4L2 Nodes | Preload Nodes | Socket | Capabilities |",
        "|---|---|---|---|---:|---|---|---|---|",
    ]
    for card in manifests:
        ids: list[str] = []
        for m in card.get("pci_matches", []):
            sub = m["subsystem"]
            if sub == "0x0000":
                ids.append(f"`{m['vendor']}:{m['device']}`")
            else:
                ids.append(f"`{m['vendor']}:{m['device']}` (sub `{sub}`)")
        for u in card.get("usb_matches", []):
            ids.append(f"`{u['vendor']}:{u['product']}` (USB)")
        v4l2 = ", ".join(f"`{n}`" for n in card["v4l2_nodes"]) or "—"
        preload = ", ".join(f"`{n}`" for n in card["preload_nodes"]) or "—"
        caps = ", ".join(f"`{c}`" for c in card["capabilities"])
        lines.append(
            f"| `{card['slug']}` | {card['name']} | `{card['bus']}` | "
            f"{'<br>'.join(ids)} | {card['input_count']} | {v4l2} | {preload} | "
            f"`{card['socket']}` | {caps} |"
        )
    lines.append("")
    return "\n".join(lines)


def targets(root: Path) -> list[tuple[Path, str]]:
    manifests = load_manifests(root / "data" / "cards")
    return [
        (
            root / "tools" / "libeverlive-core" / "everlive_card_registry.h",
            render_c_header(manifests),
        ),
        (root / "tools" / "everlive" / "card_profile_data.py", render_python_data(manifests)),
        (root / "packaging" / "libexec" / "everlive-card-env", render_shell_helper(manifests)),
        (root / "docs" / "CARDS.md", render_docs_md(manifests)),
    ]


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description="Generate EverLive card registry artifacts.")
    parser.add_argument(
        "--check", action="store_true", help="Verify generated files are up to date"
    )
    args = parser.parse_args(argv)

    stale: list[Path] = []
    for path, content in targets(REPO_ROOT):
        if args.check:
            current = path.read_text(encoding="utf-8") if path.is_file() else None
            if current != content:
                stale.append(path)
        else:
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(content, encoding="utf-8")
            if path.name == "everlive-card-env":
                path.chmod(0o755)
            print(f"Generated {path.relative_to(REPO_ROOT)}")

    if stale:
        for p in stale:
            print(
                f"STALE: {p.relative_to(REPO_ROOT)} (run python3 tools/cards/gen.py)",
                file=sys.stderr,
            )
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
