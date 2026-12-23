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

CAM_NODE = "/dev/video65"
DEFAULT_LOOPBACK_NODES = ("/dev/video10", "/dev/video11")

# Single source of truth for Hub + Engine shortcuts and docs/CONTROLS.md.
# Fields: (hub_key, hub_desc, engine_key, engine_desc, doc_keys, doc_scope, doc_context, doc_func)
SHORTCUT_REGISTRY = (
    (
        "F / F11 / Double-click",
        "Toggle Cinema Fullscreen",
        None,
        None,
        "<kbd>F</kbd> / <kbd>F11</kbd> / Double-click",
        "All",
        "Global (`F11`) / Hub Window (non-input) + Video (`F`, Double-click)",
        "Toggle borderless / Cinema fullscreen",
    ),
    (
        "Esc",
        "Exit Fullscreen",
        None,
        None,
        "<kbd>Esc</kbd> / <kbd>Q</kbd> *(pop-out)*",
        "All / Engine",
        "Hub Window (non-input) (`Esc`) / Video-only (`Q`)",
        "Exit Cinema fullscreen (embedded: <kbd>Esc</kbd>) or close pop-out window (<kbd>Esc</kbd>/<kbd>Q</kbd>)",
    ),
    (
        "G",
        "Cycle Frame Generation",
        None,
        None,
        "<kbd>G</kbd>",
        "GC573 / Hub",
        "Hub Window (non-input) + Video",
        "Cycle Frame Generation (`Off` → `2×` → `3×` → `4×` → `Off`)",
    ),
    (
        "I",
        "Toggle On-Screen Stats",
        "I",
        "Toggle Performance HUD",
        "<kbd>I</kbd> *(Hub/All)* · <kbd>Tab</kbd> *(pop-out)*",
        "All",
        "Hub Window (non-input) (`I`) / Video-only (`I`, `Tab`)",
        "Toggle the Performance Stats HUD",
    ),
    (
        "H",
        "Toggle HDR Tonemapping",
        None,
        None,
        "<kbd>H</kbd>",
        "GC573 / Hub",
        "Hub Window (non-input) + Video",
        "Toggle HDR10 / HLG → SDR tonemapping",
    ),
    (
        "M",
        "Mute Or Unmute Audio",
        None,
        None,
        "<kbd>M</kbd>",
        "All",
        "Hub Window (non-input) + Video",
        "Mute / unmute audio",
    ),
    (
        "A",
        "Cycle Aspect Ratio",
        None,
        None,
        "<kbd>A</kbd>",
        "All",
        "Hub Window (non-input) + Video",
        "Cycle aspect ratio (`auto` → `16:9` → `4:3` → `stretch`)",
    ),
    (
        "+ / -",
        "Volume Up / Down (5%)",
        None,
        None,
        "<kbd>↑</kbd> / <kbd>↓</kbd> *(pop-out)* or <kbd>+</kbd> / <kbd>-</kbd>",
        "All",
        "Hub Window (non-input) (`+`/`=`, `-`) / Video-only (`↑`/`↓`)",
        "Volume up / down (5% steps)",
    ),
    (
        "Ctrl+Shift+A",
        "Toggle Simple / Advanced View",
        None,
        None,
        "<kbd>Ctrl</kbd> + <kbd>Shift</kbd> + <kbd>A</kbd>",
        "Hub",
        "Global (Hub)",
        "Toggle Simple / Advanced UI view",
    ),
    (
        "Ctrl+R",
        "Start / Stop Video Recording",
        None,
        None,
        "<kbd>Ctrl</kbd> + <kbd>R</kbd>",
        "Hub",
        "Global (Hub)",
        "Start / stop recording",
    ),
    (
        "T",
        "Dock Remote Video",
        None,
        None,
        "<kbd>T</kbd>",
        "Hub",
        "Hub Window (non-input)",
        "Dock remote video",
    ),
    (
        "F1 / ?",
        "Open Keyboard Shortcuts",
        None,
        None,
        "<kbd>F1</kbd> / <kbd>?</kbd> *(Hub/GC573)*",
        "Hub / GC573",
        "Hub Window (non-input) + Video",
        "Open keyboard shortcuts dialog (Hub) or on-screen help overlay (pop-out)",
    ),
    (
        None,
        None,
        "L",
        "Cycle Scaling Mode",
        "<kbd>L</kbd> / <kbd>1</kbd> *(GC573/HWS)* · <kbd>L</kbd> *(GC570D)*",
        "All",
        "Hub Window (non-input) (`L`, `1`) / Video-only",
        "Toggle scaling (`fit` bilinear ↔ `integer` nearest-neighbor)",
    ),
    (
        None,
        None,
        "Alt + Z",
        "Toggle Quick Navigation Bar",
        "<kbd>Alt</kbd> + <kbd>Z</kbd>",
        "All",
        "Global (Hub) + Video",
        "Toggle the Quick Navigation bar on/off (mouse wake is disabled while toggled off)",
    ),
    (
        None,
        None,
        "P",
        "Toggle OSD Position (Top / Bottom)",
        "<kbd>P</kbd> *(GC573/HWS)* · <kbd>C</kbd> *(GC570D)*",
        "All",
        "Hub Window (non-input) (`P`) / Video-only (`P`, `C`)",
        "Toggle OSD position (Top / Bottom)",
    ),
    (
        None,
        None,
        None,
        None,
        "<kbd>1</kbd> / <kbd>2</kbd>",
        "GC570D",
        "Video-only (Engine)",
        "Select HDMI IN 1 / HDMI IN 2",
    ),
    (
        None,
        None,
        None,
        None,
        "<kbd>P</kbd>",
        "GC570D",
        "Video-only (Engine)",
        "Toggle Picture-in-Picture of secondary HDMI input",
    ),
    (
        None,
        None,
        None,
        None,
        "<kbd>S</kbd> / <kbd>F10</kbd>",
        "GC573 / HWS (pop-out)",
        "Video-only (Engine)",
        "Streamer Mode (hide OSD + mouse cursor; `--streamer-mode` at launch)",
    ),
)

HUB_SHORTCUTS = tuple((row[0], row[1]) for row in SHORTCUT_REGISTRY if row[0] and row[1])
ENGINE_SHORTCUTS = tuple((row[2], row[3]) for row in SHORTCUT_REGISTRY if row[2] and row[3])
DOCS_SHORTCUTS = tuple((row[4], row[5], row[6], row[7]) for row in SHORTCUT_REGISTRY)


def load_manifests(cards_dir: Path = CARDS_DIR) -> list[dict]:
    raw_paths = sorted(cards_dir.glob("*.json"))
    by_slug: dict[str, dict] = {}
    seen_sockets: set[str] = set()
    seen_socket_templates: set[str] = set()
    seen_shms: set[str] = set()
    seen_shm_templates: set[str] = set()
    seen_audio_tap_templates: set[str] = set()
    seen_audio_nodes: set[str] = set()
    seen_audio_node_templates: set[str] = set()
    worst_bdf = "0001-ff-1f-7"
    worst_runtime_prefix = "/run/user/4294967295/"

    for path in raw_paths:
        data = json.loads(path.read_text(encoding="utf-8"))
        slug = str(data["slug"])
        if slug in by_slug:
            raise ValueError(f"Duplicate card slug: {slug}")
        sock = str(data["socket"])
        if sock in seen_sockets:
            raise ValueError(f"Duplicate card socket: {sock}")
        seen_sockets.add(sock)

        sock_tmpl = data.get("socket_template", "")
        if not isinstance(sock_tmpl, str) or not sock_tmpl or "{bdf}" not in sock_tmpl:
            raise ValueError(f"Invalid socket_template in {path}")
        if sock_tmpl in seen_socket_templates:
            raise ValueError(f"Duplicate socket_template: {sock_tmpl}")
        seen_socket_templates.add(sock_tmpl)
        expanded_sock = sock_tmpl.replace("{bdf}", worst_bdf)
        if len(worst_runtime_prefix) + len(expanded_sock) >= 108:
            raise ValueError(f"socket_template too long for sun_path in {path}: {expanded_sock}")

        shm_name = data.get("shm_name", "")
        shm_tmpl = data.get("shm_template", "")
        if not isinstance(shm_name, str) or not isinstance(shm_tmpl, str):
            raise ValueError(f"shm_name/shm_template must be strings in {path}")
        if bool(shm_name) != bool(shm_tmpl):
            raise ValueError(f"shm_name and shm_template must both be empty or non-empty in {path}")
        if shm_name:
            for field_name, val in (("shm_name", shm_name), ("shm_template", shm_tmpl)):
                if not val.startswith("/") or val.count("/") != 1 or not val.endswith("_v4l2_shm"):
                    raise ValueError(f"Invalid {field_name} in {path}: {val}")
            if "{bdf}" not in shm_tmpl:
                raise ValueError(f"shm_template must contain '{{bdf}}' in {path}")
            if shm_name in seen_shms:
                raise ValueError(f"Duplicate shm_name: {shm_name}")
            if shm_tmpl in seen_shm_templates:
                raise ValueError(f"Duplicate shm_template: {shm_tmpl}")
            if len(shm_tmpl.replace("{bdf}", worst_bdf)) >= 64:
                raise ValueError(f"shm_template too long in {path}")
            seen_shms.add(shm_name)
            seen_shm_templates.add(shm_tmpl)

        audio_tap = data.get("audio_tap", "")
        audio_tap_tmpl = data.get("audio_tap_template", "")
        if not isinstance(audio_tap, str) or not isinstance(audio_tap_tmpl, str):
            raise ValueError(f"audio_tap/audio_tap_template must be strings in {path}")
        if bool(audio_tap) != bool(audio_tap_tmpl):
            raise ValueError(
                f"audio_tap and audio_tap_template must both be empty or non-empty in {path}"
            )
        if audio_tap:
            if "{bdf}" not in audio_tap_tmpl:
                raise ValueError(f"audio_tap_template must contain '{{bdf}}' in {path}")
            if audio_tap_tmpl in seen_audio_tap_templates:
                raise ValueError(f"Duplicate audio_tap_template: {audio_tap_tmpl}")
            if len(audio_tap_tmpl.replace("{bdf}", worst_bdf)) >= 64:
                raise ValueError(f"audio_tap_template too long in {path}")
            seen_audio_tap_templates.add(audio_tap_tmpl)

        audio_nodes = data.get("audio_nodes", [])
        audio_node_tmpls = data.get("audio_node_templates", [])
        if not isinstance(audio_nodes, list) or not isinstance(audio_node_tmpls, list):
            raise ValueError(f"audio_nodes/audio_node_templates must be lists in {path}")
        if len(audio_nodes) != len(audio_node_tmpls):
            raise ValueError(f"audio_nodes and audio_node_templates length mismatch in {path}")
        if len(audio_nodes) not in (0, int(data["input_count"])) or len(audio_nodes) > 2:
            raise ValueError(f"Invalid audio_nodes length in {path}")
        for node, tmpl in zip(audio_nodes, audio_node_tmpls, strict=True):
            if not isinstance(node, str) or not node:
                raise ValueError(f"Empty audio_nodes entry in {path}")
            if not isinstance(tmpl, str) or "{bdf}" not in tmpl:
                raise ValueError(f"Invalid audio_node_templates entry in {path}")
            if node in seen_audio_nodes:
                raise ValueError(f"Duplicate audio_nodes entry: {node}")
            if tmpl in seen_audio_node_templates:
                raise ValueError(f"Duplicate audio_node_templates entry: {tmpl}")
            if len(tmpl.replace("{bdf}", worst_bdf)) >= 64:
                raise ValueError(f"audio_node_templates entry too long in {path}")
            seen_audio_nodes.add(node)
            seen_audio_node_templates.add(tmpl)

        for cap in data["capabilities"]:
            if cap not in CAP_TO_C_FLAG:
                raise ValueError(f"Unknown capability '{cap}' in {path}")
        by_slug[slug] = data

    seen_preload: dict[str, str] = {}
    reserved = set(DEFAULT_LOOPBACK_NODES) | {CAM_NODE}
    for slug, data in by_slug.items():
        for node in data.get("preload_nodes", []):
            if node in reserved:
                raise ValueError(f"Preload node {node} in {slug} collides with reserved node")
            if node in seen_preload:
                raise ValueError(f"Duplicate preload node {node}: {seen_preload[node]} and {slug}")
            seen_preload[node] = slug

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
    lines.extend(["", "#define EVERLIVE_CARD_RESOURCE_ENTRIES \\"])

    res_entries: list[str] = []
    for card in manifests:
        nodes = list(card.get("audio_nodes", []))
        node_tmpls = list(card.get("audio_node_templates", []))
        c_nodes = ", ".join(json.dumps(nodes[i]) if i < len(nodes) else "NULL" for i in range(2))
        c_node_tmpls = ", ".join(
            json.dumps(node_tmpls[i]) if i < len(node_tmpls) else "NULL" for i in range(2)
        )
        res_entries.append(
            "\t{\n"
            f"\t\t.model_slug = {json.dumps(card['slug'])},\n"
            f"\t\t.socket_name = {json.dumps(card['socket'])},\n"
            f"\t\t.socket_template = {json.dumps(card['socket_template'])},\n"
            f"\t\t.shm_name = {json.dumps(card['shm_name'])},\n"
            f"\t\t.shm_template = {json.dumps(card['shm_template'])},\n"
            f"\t\t.audio_tap = {json.dumps(card['audio_tap'])},\n"
            f"\t\t.audio_tap_template = {json.dumps(card['audio_tap_template'])},\n"
            f"\t\t.audio_node_count = {len(nodes)},\n"
            f"\t\t.audio_nodes = {{ {c_nodes} }},\n"
            f"\t\t.audio_node_templates = {{ {c_node_tmpls} }},\n"
            "\t},"
        )
    res_body = "\n".join(res_entries).replace("\n", " \\\n")
    lines.append(res_body)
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


def build_node_allocations(manifests: list[dict]) -> dict[str, list[str]]:
    allocs: dict[str, list[str]] = {
        "loopback": list(DEFAULT_LOOPBACK_NODES),
        "cam": [CAM_NODE],
    }
    for card in manifests:
        nodes = list(card.get("preload_nodes", []))
        if nodes:
            allocs[card["slug"]] = nodes
    return allocs


def render_python_data(manifests: list[dict]) -> str:
    specs_repr = _format_py_value(manifests, 0)
    allocs_repr = _format_py_value(build_node_allocations(manifests), 0)
    loop_repr = (
        _format_py_value(list(DEFAULT_LOOPBACK_NODES), 0).replace("[", "(").replace("]", ")")
    )

    def _format_tuple_rows(rows: tuple[tuple[str, str], ...]) -> str:
        inner = "\n".join(
            f"    ({json.dumps(k, ensure_ascii=False)}, {json.dumps(v, ensure_ascii=False)}),"
            for k, v in rows
        )
        return f"(\n{inner}\n)"

    hub_sc_repr = _format_tuple_rows(HUB_SHORTCUTS)
    eng_sc_repr = _format_tuple_rows(ENGINE_SHORTCUTS)
    return (
        "#!/usr/bin/env python3\n"
        "# SPDX-License-Identifier: GPL-2.0-only\n"
        '"""Generated from data/cards/*.json by tools/cards/gen.py — do not edit."""\n\n'
        "from __future__ import annotations\n\n"
        f"CAM_NODE = {json.dumps(CAM_NODE)}\n"
        f"DEFAULT_LOOPBACK_NODES = {loop_repr}\n"
        f"NODE_ALLOCATIONS = {allocs_repr}\n\n"
        f"HUB_SHORTCUTS = {hub_sc_repr}\n"
        f"ENGINE_SHORTCUTS = {eng_sc_repr}\n\n"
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

    sock_cases: list[str] = []
    shm_cases: list[str] = []
    tap_cases: list[str] = []
    node_cases: list[str] = []
    for card in manifests:
        slug = card["slug"]
        sock_d = card["socket"]
        sock_t = card["socket_template"].replace("{bdf}", "${slug}")
        sock_cases.append(
            f'        "{slug}") if [ -n "${{slug}}" ]; then echo "{sock_t}"; else echo "{sock_d}"; fi ;;'
        )
        if card["shm_name"]:
            shm_d = card["shm_name"]
            shm_t = card["shm_template"].replace("{bdf}", "${slug}")
            shm_cases.append(
                f'        "{slug}") if [ -n "${{slug}}" ]; then echo "{shm_t}"; else echo "{shm_d}"; fi ;;'
            )
        if card["audio_tap"]:
            tap_d = card["audio_tap"]
            tap_t = card["audio_tap_template"].replace("{bdf}", "${slug}")
            tap_cases.append(
                f'        "{slug}") if [ -n "${{slug}}" ]; then echo "{tap_t}"; else echo "{tap_d}"; fi ;;'
            )
        for idx, (n_d, n_t) in enumerate(
            zip(card.get("audio_nodes", []), card.get("audio_node_templates", []), strict=True)
        ):
            n_t_sub = n_t.replace("{bdf}", "${slug}")
            node_cases.append(
                f'        "{slug}:{idx}") if [ -n "${{slug}}" ]; then echo "{n_t_sub}"; else echo "{n_d}"; fi ;;'
            )

    all_sock_cases = "\n".join(sock_cases)
    all_shm_cases = "\n".join(shm_cases)
    all_tap_cases = "\n".join(tap_cases)
    all_node_cases = "\n".join(node_cases)

    return f"""#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-2.0-only
# Generated from data/cards/*.json by tools/cards/gen.py — do not edit.
# shellcheck disable=SC2034

everlive_pci_slug() {{
    local raw="${{1:-}}"
    local lowered slug

    lowered="$(printf '%s' "${{raw}}" | tr '[:upper:]' '[:lower:]')"
    lowered="${{lowered#0000:}}"
    slug="$(printf '%s' "${{lowered}}" | sed -E 's/[^0-9a-z]+/-/g; s/^-+//; s/-+$//')"
    [ -n "${{slug}}" ] || return 1
    echo "${{slug}}"
}}

everlive_card_socket_name() {{
    local model="${{1:-}}"
    local bdf="${{2:-}}"
    local slug=""

    if [ -n "${{bdf}}" ]; then
        slug="$(everlive_pci_slug "${{bdf}}")" || return 1
    fi
    case "${{model}}" in
{all_sock_cases}
        *) return 1 ;;
    esac
}}

everlive_card_shm_name() {{
    local model="${{1:-}}"
    local bdf="${{2:-}}"
    local slug=""

    if [ -n "${{bdf}}" ]; then
        slug="$(everlive_pci_slug "${{bdf}}")" || return 1
    fi
    case "${{model}}" in
{all_shm_cases}
        *) return 1 ;;
    esac
}}

everlive_card_audio_tap_name() {{
    local model="${{1:-}}"
    local bdf="${{2:-}}"
    local slug=""

    if [ -n "${{bdf}}" ]; then
        slug="$(everlive_pci_slug "${{bdf}}")" || return 1
    fi
    case "${{model}}" in
{all_tap_cases}
        *) return 1 ;;
    esac
}}

everlive_card_audio_node_name() {{
    local model="${{1:-}}"
    local idx="${{2:-0}}"
    local bdf="${{3:-}}"
    local slug=""

    if [ -n "${{bdf}}" ]; then
        slug="$(everlive_pci_slug "${{bdf}}")" || return 1
    fi
    case "${{model}}:${{idx}}" in
{all_node_cases}
        *) return 1 ;;
    esac
}}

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
        "## Hardware & IPC Matrix",
        "",
        "| Slug | Name | Bus | Hardware IDs | Inputs | V4L2 Nodes | Preload Nodes | Socket | SHM | Audio | Capabilities |",
        "|---|---|---|---|---:|---|---|---|---|---|---|",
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
        sock = f"`{card['socket']}`<br>`{card['socket_template']}`"
        shm = f"`{card['shm_name']}`<br>`{card['shm_template']}`" if card["shm_name"] else "—"
        if card.get("audio_nodes"):
            audio = "<br>".join(
                f"`{d}` / `{t}`"
                for d, t in zip(card["audio_nodes"], card["audio_node_templates"], strict=True)
            )
        elif card["audio_tap"]:
            audio = f"`{card['audio_tap']}`<br>`{card['audio_tap_template']}`"
        else:
            audio = "—"
        caps = ", ".join(f"`{c}`" for c in card["capabilities"])
        lines.append(
            f"| `{card['slug']}` | {card['name']} | `{card['bus']}` | "
            f"{'<br>'.join(ids)} | {card['input_count']} | {v4l2} | {preload} | "
            f"{sock} | {shm} | {audio} | {caps} |"
        )

    lines.extend(
        [
            "",
            "## Engine, Preload & UI Controls",
            "",
            "| Slug | Display Name | Engine Directory | Engine Binary | Preload Library | UI Controls | Notes |",
            "|---|---|---|---|---|---|---|",
        ]
    )
    for card in manifests:
        eng_dir = (
            f"`tools/{card['engine_dir']}/`" if card["engine_dir"] else "*(native `uvcvideo`)*"
        )
        eng_bin = f"`{card['engine_bin']}`" if card["engine_bin"] else "—"
        preload_lib = f"`{card['preload_library']}`" if card["preload_library"] else "—"
        ui = card.get("ui", {})
        controls = ", ".join(f"`{c}`" for c in ui.get("controls", [])) or "—"
        notes_parts: list[str] = []
        if ui.get("edid_policy"):
            notes_parts.append(f"EDID policy: `{ui['edid_policy']}`")
        if ui.get("audio_channels_note"):
            notes_parts.append(str(ui["audio_channels_note"]))
        notes = "; ".join(notes_parts) or "—"
        lines.append(
            f"| `{card['slug']}` | {card['display_name']} | {eng_dir} | {eng_bin} | "
            f"{preload_lib} | {controls} | {notes} |"
        )

    lines.extend(
        [
            "",
            "## V4L2 & Preload Node Allocations",
            "",
            "| Owner | Allocated Node(s) | Role |",
            "|---|---|---|",
        ]
    )
    role_map = {
        "loopback": "Optional `v4l2loopback` system-wide sink",
        "cam": "Webcam bridge (`everlive_camd` / `libeverlive-cam-v4l2.so`)",
    }
    for owner, nodes in build_node_allocations(manifests).items():
        node_str = ", ".join(f"`{n}`" for n in nodes)
        role = role_map.get(owner, f"`{owner}` module-free `LD_PRELOAD` virtual camera")
        lines.append(f"| `{owner}` | {node_str} | {role} |")

    lines.extend(
        [
            "",
            "For hardware verification status, see [`docs/QA-MATRIX.md`](QA-MATRIX.md). "
            "For OBS configuration per card, see [`docs/OBS.md`](OBS.md). "
            "For multi-card sessions (`play.sh --all`), per-BDF templates (`{bdf}`) isolate "
            "sockets, `/dev/shm` stores, and PipeWire audio sinks automatically.",
            "",
        ]
    )
    return "\n".join(lines)


def render_controls_md() -> str:
    lines = [
        "# Controls, Hotkeys & OSD",
        "",
        "<!-- Shortcut tables generated by tools/cards/gen.py — do not edit tables by hand. -->",
        "",
        "## Keyboard Shortcuts",
        "",
        "| Key / Action | Scope | Context | Function |",
        "|:---|:---|:---|:---|",
    ]
    for keys, scope, context, desc in DOCS_SHORTCUTS:
        lines.append(f"| {keys} | {scope} | {context} | {desc} |")
    lines.extend(
        [
            "",
            "### Shortcut Contexts",
            "",
            "- **Global (`ApplicationShortcut`):** Active anywhere inside the Console Hub window, regardless of which widget has focus (`F11`, `Ctrl+R`, `Ctrl+Shift+A`, `Alt+Z`).",
            "- **Hub Window (non-input) (`WindowShortcut`):** Active in the Console Hub when focus is not inside a text field, spinbox, editable combo box, or modal dialog (`F`, `Esc`, `M`, `+`/`=`/`-`, `A`, `L`/`1`, `I`, `P`, `F1`/`?`, `H`, `G`, `T`).",
            "- **Video-only (Engine):** Handled directly by the SDL2 capture engine window (`Q`, `↑`/`↓`, `Tab`, `1`/`2`, `C`, `P`, `S`/`F10`). `Tab` is intentionally unbound in the Console Hub so keyboard focus traversal works across all controls and dialogs.",
            "",
            "*VSync is a launch option (`--vsync` / `--no-vsync` / Hub checkbox) for OpenGL pass-through and cannot be toggled while streaming; the Vulkan / LSFG-VK frame-generation path always uses FIFO VSync presentation.*",
            "",
            "---",
            "",
            "## Quick Navigation Bar & Performance Stats HUD",
            "",
            "The engine OSD consists of two **independent** overlays:",
            "",
            "1. **Quick Navigation Bar:** A clickable strip (live dot + signal tooltip on hover, HDMI 1/2 switcher on DUO, Aspect dropdown, Scale toggle, Record, PiP, volume/mute, fullscreen, stats toggle, and hide button). When enabled in the Hub, it wakes on mouse movement and auto-hides after 3 seconds; toggling it off with <kbd>Alt</kbd> + <kbd>Z</kbd> or the Hide button keeps it hidden until <kbd>Alt</kbd> + <kbd>Z</kbd> is pressed again.",
            "2. **Performance Stats HUD:** A two-row corner readout showing live signal/audio status and engine diagnostics (with a `×` close button). Showing or hiding either overlay does not affect the other.",
            "",
            "Use `everlive-ctl runtime osd-mode <auto|compact|card>` to switch OSD policy (`compact` suppresses automatic Quick Navigation while keeping the stats HUD), or set `EVERLIVE_OSD_DEBUG=1` to trace bar geometry and pointer hitboxes.",
            "",
        ]
    )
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
        (root / "docs" / "CONTROLS.md", render_controls_md()),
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
