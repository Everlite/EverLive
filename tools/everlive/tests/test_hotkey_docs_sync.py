#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-2.0-only
"""Keep docs/CONTROLS.md keyboard table in sync with the bindings.

The documentation lists keys for three input paths:

* the Qt Hub (``QKeySequence`` shortcuts),
* the standalone SDL display loop (``SDLK_*``), and
* the GC570D presentation frontend (``SDL_SCANCODE_*``).

This test extracts the table rows and the key tokens from those sources and
fails when a documented key no longer exists anywhere in the implementation.
It deliberately checks the documented -> implemented direction: internal
engine keys that are not user-facing need not be documented.
"""

from __future__ import annotations

import re
import unittest
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parents[3]
DOCS = REPO_ROOT / "docs" / "CONTROLS.md"
VIEWER = REPO_ROOT / "tools" / "everlive" / "everlive_viewer.py"
DISPLAY = REPO_ROOT / "tools" / "everlive" / "everlive_display.c"
STREAMER = REPO_ROOT / "tools" / "opengc573-userd" / "src" / "gc573_user_streamer.c"
GC570D = REPO_ROOT / "tools" / "opengc570d-userd" / "src" / "gc570d_everlive.c"

KBD_RE = re.compile(r"<kbd>(.*?)</kbd>", re.IGNORECASE)
QKEY_RE = re.compile(r'(?:QKeySequence|_connect_(?:app|window)_shortcut)\(\s*"([^"]+)"')
QKEY_LOOP_RE = re.compile(
    r"for\s+seq\s+in\s+\(([^)]+)\):\s*\n\s*self\._connect_(?:app|window)_shortcut"
)
SDLK_RE = re.compile(r"\bSDLK_([A-Za-z0-9_]+)")
SCANCODE_RE = re.compile(r"\bSDL_SCANCODE_([A-Za-z0-9_]+)")

# Documentation spellings that differ from the source token spelling.
ALIASES = {
    "esc": "Escape",
    "escape": "Escape",
    "↑": "Up",
    "↓": "Down",
    "→": "Right",
    "←": "Left",
    "tab": "Tab",
    "space": "Space",
    "enter": "Return",
    "return": "Return",
    "delete": "Delete",
    "del": "Delete",
    "backspace": "Backspace",
    "pageup": "PageUp",
    "pagedown": "PageDown",
}


def _canonical(name: str) -> str:
    name = name.strip()
    name = re.sub(r"\s*\+\s*", "+", name)
    key = name.lower()
    if key in ALIASES:
        return ALIASES[key]
    # "Alt + Z" -> "Alt+Z"; keep single characters uppercase unless modified.
    if "+" in name:
        *mods, last = name.split("+")
        mods = [m.title() for m in mods]
        last = last.upper() if len(last) == 1 else last.title()
        return "+".join(mods + [last])
    if len(name) == 1:
        return name.upper()
    return name.title()


def _sdlk_name(token: str) -> str:
    mapping = {
        "ESCAPE": "Escape",
        "UP": "Up",
        "DOWN": "Down",
        "LEFT": "Left",
        "RIGHT": "Right",
        "TAB": "Tab",
        "PLUS": "+",
        "MINUS": "-",
        "LEFTBRACKET": "[",
        "RIGHTBRACKET": "]",
        "RETURN": "Return",
    }
    if token in mapping:
        return mapping[token]
    if len(token) == 1:
        return token.upper()
    return token.title()


def _scancode_name(token: str) -> str:
    mapping = {
        "ESCAPE": "Escape",
        "UP": "Up",
        "DOWN": "Down",
        "LEFT": "Left",
        "RIGHT": "Right",
        "TAB": "Tab",
        "RETURN": "Return",
        "MINUS": "-",
        "EQUALS": "=",
    }
    if token in mapping:
        return mapping[token]
    if len(token) == 1:
        return token.upper()
    return token.title()


def command_shortcut_name(name: str) -> str:
    """Canonical form for a Qt key sequence such as ``Ctrl+Shift+A``."""
    return _canonical(name)


def source_universe() -> set[str]:
    universe: set[str] = set()

    for path in (VIEWER,):
        text = path.read_text(encoding="utf-8")
        for raw in QKEY_RE.findall(text):
            universe.add(command_shortcut_name(raw))
        for tuple_body in QKEY_LOOP_RE.findall(text):
            for raw in re.findall(r'"([^"]+)"', tuple_body):
                universe.add(command_shortcut_name(raw))

    for path in (DISPLAY, STREAMER):
        text = path.read_text(encoding="utf-8")
        for token in SDLK_RE.findall(text):
            universe.add(_sdlk_name(token))

    text = GC570D.read_text(encoding="utf-8")
    for token in SCANCODE_RE.findall(text):
        universe.add(_scancode_name(token))

    return universe


def documented_rows() -> list[tuple[list[str], str]]:
    lines = DOCS.read_text(encoding="utf-8").splitlines()
    rows: list[tuple[list[str], str]] = []
    in_table = False
    for line in lines:
        if line.startswith("## Keyboard Shortcuts"):
            in_table = True
            continue
        if in_table and line.startswith("## "):
            break
        if not in_table or not line.startswith("|"):
            continue
        cells = [cell.strip() for cell in line.strip().strip("|").split("|")]
        if len(cells) < 3:
            continue
        keys_cell = cells[0]
        if keys_cell.lower().startswith("key / action") or set(keys_cell) <= set(":- "):
            continue
        keys = [command_shortcut_name(k) for k in KBD_RE.findall(keys_cell)]
        if not keys:
            continue
        rows.append((keys, cells[-1]))
    return rows


class HotkeyDocsSyncTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls) -> None:
        cls.universe = source_universe()
        cls.rows = documented_rows()

    def test_table_was_parsed(self) -> None:
        self.assertGreaterEqual(len(self.rows), 15)
        self.assertIn("F", self.universe)
        self.assertIn("F11", self.universe)

    def test_every_documented_key_exists_in_a_binding(self) -> None:
        missing: list[str] = []
        for keys, action in self.rows:
            # A row documents alternatives; at least one spelling must be
            # implemented.  Rows with only pointer actions are filtered out by
            # the <kbd> parser above.
            if not any(key in self.universe for key in keys):
                missing.append(f"{' / '.join(keys)} ({action})")
        self.assertEqual(missing, [], "Documented but unimplemented hotkeys: " + "; ".join(missing))

    def test_specific_scope_mappings(self) -> None:
        # Spot-check the keys that differ per engine so a docs edit cannot
        # silently pair the wrong binding with a scope.
        self.assertIn("1", self.universe)
        self.assertIn("2", self.universe)
        self.assertIn("C", self.universe)  # GC570D OSD position
        self.assertIn("P", self.universe)  # GC573/HWS OSD position + GC570D PiP
        self.assertIn("S", self.universe)
        self.assertIn("F10", self.universe)
        self.assertIn("Ctrl+R", self.universe)
        self.assertIn("Ctrl+Shift+A", self.universe)
        self.assertIn("Alt+Z", self.universe)


if __name__ == "__main__":
    unittest.main()
