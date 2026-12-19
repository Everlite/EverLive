#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-2.0-only
"""Validate documentation links, fences, versions, env vars, generated files, and drift."""

from __future__ import annotations

import argparse
import concurrent.futures
import importlib.util
import io
import os
import re
import sys
import tokenize
import urllib.error
import urllib.parse
import urllib.request
from collections.abc import Callable
from pathlib import Path

SKIP_DIRS = {
    ".git",
    ".cache",
    ".lint",
    ".ruff_cache",
    "qa-output",
    "__pycache__",
    ".venv",
    "dist",
    "build",
    "legacy",
}

ALLOWED_FENCE_LANGUAGES = {
    "asm",
    "bash",
    "c",
    "cmake",
    "conf",
    "console",
    "cpp",
    "css",
    "csv",
    "diff",
    "dockerfile",
    "go",
    "h",
    "html",
    "ini",
    "js",
    "json",
    "log",
    "make",
    "makefile",
    "markdown",
    "md",
    "mermaid",
    "meson",
    "output",
    "patch",
    "pkgbuild",
    "plain",
    "py",
    "python",
    "rust",
    "service",
    "sh",
    "shell",
    "sql",
    "systemd",
    "text",
    "toml",
    "ts",
    "txt",
    "udev",
    "xml",
    "yaml",
    "yml",
    "zsh",
}

DEFAULT_EXTERNAL_ALLOWLIST_HOSTS = {
    "discord.com",
    "uscode.house.gov",
    "www.bcn.cl",
    "www.google.com",
}

DEFAULT_EXTERNAL_ALLOWLIST_PREFIXES = (
    "https://github.com/Everlite/EverLive/security/advisories/new",
    "https://github.com/sponsors/",
    "https://github.com/user-attachments/",
    "https://builds.lsfg-vk.dev/",
)

STANDARD_ENV_ALLOWLIST = {
    "GRUB_CMDLINE_LINUX_DEFAULT",
    "LD_PRELOAD",
    "XDG_RUNTIME_DIR",
    "XDG_CONFIG_HOME",
    "NO_COLOR",
    "DEBIAN_FRONTEND",
    "QT_QPA_PLATFORM",
    "SDL_VIDEODRIVER",
    "WAYLAND_DISPLAY",
    "PIPEWIRE_NODE",
    "VK_INSTANCE_LAYERS",
    "ENABLE_LSFG",
}

HISTORICAL_DOC_ALLOWLIST = (
    "CHANGELOG.md",
    "docs/audit/",
    "tools/opengc570d-userd/NOTICE.upstream.md",
    "tools/opengc570d-userd/docs/",
)

REMOVED_PATH_SKIP_FILES = {
    "tools/check_docs.py",
    "tools/everlive/tests/test_ui_matrix.py",
    "tools/everlive/tests/test_docs_check.py",
    "tools/everlive/tests/test_installer_ux.py",
}

PYTHON_GERMAN_ALIAS_ALLOWLIST = {
    "tools/everlive/everlive_viewer.py": {"grün", "türkis", "weiß"},
}

FENCE_OPEN_RE = re.compile(r"^\s*(`{3,}|~{3,})(.*)$")
HEADING_RE = re.compile(r"^(#{1,6})\s+(.+?)\s*#*\s*$")
HTML_ANCHOR_RE = re.compile(
    r"""<(?:a|div|span|h[1-6])\b[^>]*\b(?:id|name)=["']([^"']+)["']""",
    re.IGNORECASE,
)
INLINE_CODE_RE = re.compile(r"`[^`\n]+`")
MD_LINK_RE = re.compile(r'!?\[[^\]]*\]\(([^)\s]+)(?:\s+"[^"]*")?\)')

ENV_PREFIXED_RE = re.compile(
    r"(?<![A-Za-z0-9_])"
    r"((?:EVERLIVE|LSFG|LSFGVK|VK_LAYER_EVERLIVE|PRESERVE_SWAPCHAIN|GC573|GC570D|HWS|OPENHWS)"
    r"_[A-Z0-9_]+)"
    r"(?![A-Za-z0-9_*])"
)
ENV_ASSIGN_RE = re.compile(r"(?<![A-Za-z0-9_])([A-Z][A-Z0-9]*_[A-Z0-9_]+)=")
CODE_IDENT_RE = re.compile(r"\b[A-Z][A-Z0-9_]{2,}\b")

GERMAN_RE = re.compile(
    r"[äöüÄÖÜß]"
    r"|\b(?:fehlgeschlagen|nicht\s+gefunden|konnte\s+nicht|wurde\s+abnormal"
    r"|ist\s+keine|ist\s+noch\s+nicht|automatische\s+Erkennung|keine\s+solche"
    r"|Bereite|Aktualisiere|Kompiliere|Userspace-Treiber|Knoten|existiert"
    r"|meldet\s+sich|Neu\s+laden|Starte\s+|Hinweis:|Quelle:|Abfrage"
    r"|gestartet\s+werden|beendet|Fenstererstellung|Unbekannte|Deinstalliere"
    r"|Behalte|Ziel-Benutzer|erfolgreich|AKTIVIERT|DEAKTIVIERT|gesperrt"
    r"|Mauszeiger|Aussetzer|Knacken|Formatwechsel|synchronisiere|ignoriert"
    r"|erlaubt:)\b",
    re.IGNORECASE,
)

C_STRING_RE = re.compile(r'"(?:\\.|[^"\\])*"')

REMOVED_PATH_PATTERNS: tuple[tuple[str, re.Pattern[str]], ...] = (
    ("removed script vfio_bind.sh (use everlive-vfio-bind)", re.compile(r"\bvfio_bind\.sh\b")),
    (
        "removed binary-patching script",
        re.compile(r"\b(?:patch_library|scan_epilogues|check_patterns)\.py\b"),
    ),
    ("invalid device path /dev/video4linux", re.compile(r"/dev/video4linux\b")),
    ("old/unassigned preload node /dev/video62", re.compile(r"/dev/video62\b")),
    (
        "stale preload node recommendation (/dev/video64 is allocated to hwsuhd)",
        re.compile(r"next recommended allocation is 64", re.IGNORECASE),
    ),
)

KBD_RE = re.compile(r"<kbd>(.*?)</kbd>", re.IGNORECASE)
QKEY_RE = re.compile(r'(?:QKeySequence|_connect_(?:app|window)_shortcut)\(\s*"([^"]+)"')
QKEY_LOOP_RE = re.compile(
    r"for\s+seq\s+in\s+\(([^)]+)\):\s*\n\s*self\._connect_(?:app|window)_shortcut"
)
SDLK_RE = re.compile(r"\bSDLK_([A-Za-z0-9_]+)")
SCANCODE_RE = re.compile(r"\bSDL_SCANCODE_([A-Za-z0-9_]+)")

KEY_ALIASES = {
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


def _iter_repo_files(root: Path) -> list[Path]:
    """Return sorted relative file paths under *root*, skipping build/VCS/legacy dirs."""
    files: list[Path] = []
    for dirpath, dirnames, filenames in os.walk(root):
        dirnames[:] = sorted(d for d in dirnames if d not in SKIP_DIRS)
        for name in sorted(filenames):
            full = Path(dirpath) / name
            files.append(full.relative_to(root))
    return files


def _is_historical_doc(rel_posix: str) -> bool:
    return any(
        rel_posix == item or (item.endswith("/") and rel_posix.startswith(item))
        for item in HISTORICAL_DOC_ALLOWLIST
    )


def _iter_non_fenced_lines(text: str) -> list[tuple[int, str]]:
    """Return (1-based line_no, line) pairs outside CommonMark fenced code blocks."""
    out: list[tuple[int, str]] = []
    in_fence = False
    fence_char = ""
    fence_len = 0
    for idx, line in enumerate(text.splitlines(), 1):
        m = FENCE_OPEN_RE.match(line)
        if m:
            tok, info = m.group(1), m.group(2).strip()
            if not in_fence:
                in_fence = True
                fence_char = tok[0]
                fence_len = len(tok)
                continue
            if tok[0] == fence_char and len(tok) >= fence_len and not info:
                in_fence = False
                fence_char = ""
                fence_len = 0
                continue
        if not in_fence:
            out.append((idx, line))
    return out


def _github_slug(heading: str) -> str:
    s = re.sub(r"\[([^\]]+)\]\([^)]+\)", r"\1", heading)
    s = re.sub(r"<[^>]+>", "", s)
    s = s.replace("`", "").strip().lower()
    chars = [ch for ch in s if ch.isalnum() or ch in (" ", "-", "_")]
    return "".join(chars).replace(" ", "-")


def _collect_anchors(path: Path) -> set[str]:
    anchors: set[str] = set()
    counts: dict[str, int] = {}
    text = path.read_text(encoding="utf-8", errors="replace")
    for _, line in _iter_non_fenced_lines(text):
        hm = HEADING_RE.match(line)
        if hm:
            base = _github_slug(hm.group(2))
            if base in counts:
                counts[base] += 1
                anchors.add(f"{base}-{counts[base]}")
            else:
                counts[base] = 0
                anchors.add(base)
        for am in HTML_ANCHOR_RE.finditer(line):
            anchors.add(am.group(1).lower())
    return anchors


def _load_external_allowlist(
    allowlist_file: Path | None,
) -> tuple[set[str], tuple[str, ...]]:
    hosts = set(DEFAULT_EXTERNAL_ALLOWLIST_HOSTS)
    prefixes = list(DEFAULT_EXTERNAL_ALLOWLIST_PREFIXES)
    if allowlist_file is not None and allowlist_file.is_file():
        for raw in allowlist_file.read_text(encoding="utf-8").splitlines():
            entry = raw.strip()
            if not entry or entry.startswith("#"):
                continue
            if entry.startswith(("http://", "https://")):
                prefixes.append(entry)
            else:
                hosts.add(entry.lower())
    return hosts, tuple(prefixes)


def _probe_external_url(
    url: str,
    timeout: float,
    url_opener: Callable[..., object],
) -> str | None:
    parsed = urllib.parse.urlparse(url)
    if parsed.scheme not in ("http", "https") or not parsed.netloc:
        return f"invalid external URL '{url}'"
    headers = {"User-Agent": "EverLive-docs-check/1.0"}
    for method in ("HEAD", "GET"):
        req = urllib.request.Request(url, headers=headers, method=method)
        try:
            with url_opener(req, timeout=timeout) as resp:  # nosec B310 -- P7-4 / #140: scheme restricted to http/https above
                status = getattr(resp, "status", None)
                if status is None and hasattr(resp, "getcode"):
                    status = resp.getcode()
                if status is None or (200 <= int(status) < 400) or int(status) == 429:
                    return None
                return f"HTTP {status} for {url}"
        except urllib.error.HTTPError as exc:
            if exc.code == 429:
                return None
            if method == "HEAD" and exc.code in (403, 405, 501):
                continue
            return f"HTTP {exc.code} for {url}"
        except (urllib.error.URLError, TimeoutError, OSError, ValueError) as exc:
            return f"{exc} for {url}"
    return f"failed to probe {url}"


def check_markdown_links(
    root: Path,
    *,
    check_external: bool = False,
    external_timeout: float = 5.0,
    allowlist_hosts: set[str] | None = None,
    allowlist_prefixes: tuple[str, ...] | None = None,
    url_opener: Callable[..., object] | None = None,
) -> list[str]:
    """Validate internal markdown links/anchors and optional external URLs."""
    errors: list[str] = []
    anchor_cache: dict[Path, set[str]] = {}
    external_refs: dict[str, list[str]] = {}
    hosts = DEFAULT_EXTERNAL_ALLOWLIST_HOSTS if allowlist_hosts is None else allowlist_hosts
    prefixes = (
        DEFAULT_EXTERNAL_ALLOWLIST_PREFIXES if allowlist_prefixes is None else allowlist_prefixes
    )

    for rel in _iter_repo_files(root):
        if rel.suffix.lower() != ".md":
            continue
        md_path = root / rel
        rel_posix = rel.as_posix()
        text = md_path.read_text(encoding="utf-8", errors="replace")
        for line_no, line in _iter_non_fenced_lines(text):
            cleaned = INLINE_CODE_RE.sub("", line)
            for match in MD_LINK_RE.finditer(cleaned):
                target = match.group(1).strip()
                if not target or target.startswith(("mailto:", "data:")):
                    continue
                if target.startswith(("http://", "https://")):
                    if "<" in target or ">" in target:
                        continue
                    parsed = urllib.parse.urlparse(target)
                    if not parsed.netloc:
                        errors.append(f"{rel_posix}:{line_no}: malformed URL '{target}'")
                        continue
                    external_refs.setdefault(target, []).append(f"{rel_posix}:{line_no}")
                    continue

                rel_target, _, fragment = target.partition("#")
                if not rel_target:
                    dest = md_path
                elif rel_target.startswith("/"):
                    dest = (root / rel_target.lstrip("/")).resolve()
                else:
                    dest = (md_path.parent / rel_target).resolve()

                if not dest.exists():
                    errors.append(f"{rel_posix}:{line_no}: broken link '{target}'")
                    continue
                if fragment and dest.is_file() and dest.suffix.lower() == ".md":
                    if dest not in anchor_cache:
                        anchor_cache[dest] = _collect_anchors(dest)
                    if fragment.lower() not in anchor_cache[dest]:
                        errors.append(
                            f"{rel_posix}:{line_no}: broken anchor '#{fragment}' in '{target}'"
                        )

    if check_external and external_refs:
        to_probe: list[str] = []
        for url in sorted(external_refs):
            parsed = urllib.parse.urlparse(url)
            host = (parsed.hostname or "").lower()
            if host in hosts or any(url.startswith(prefix) for prefix in prefixes):
                continue
            to_probe.append(url)

        opener = urllib.request.urlopen if url_opener is None else url_opener
        if to_probe:
            with concurrent.futures.ThreadPoolExecutor(max_workers=8) as pool:
                future_map = {
                    pool.submit(_probe_external_url, url, external_timeout, opener): url
                    for url in to_probe
                }
                for future in concurrent.futures.as_completed(future_map):
                    url = future_map[future]
                    err = future.result()
                    if err is not None:
                        locs = ", ".join(external_refs[url][:3])
                        errors.append(f"{locs}: {err}")

    return errors


def check_code_fences(root: Path) -> list[str]:
    """Ensure every markdown code fence has an allowed language tag and is closed."""
    errors: list[str] = []
    for rel in _iter_repo_files(root):
        if rel.suffix.lower() != ".md":
            continue
        rel_posix = rel.as_posix()
        text = (root / rel).read_text(encoding="utf-8", errors="replace")
        in_fence = False
        fence_char = ""
        fence_len = 0
        open_line = 0
        for line_no, line in enumerate(text.splitlines(), 1):
            m = FENCE_OPEN_RE.match(line)
            if not m:
                continue
            tok, info = m.group(1), m.group(2).strip()
            if not in_fence:
                in_fence = True
                fence_char = tok[0]
                fence_len = len(tok)
                open_line = line_no
                if not info:
                    errors.append(f"{rel_posix}:{line_no}: code fence missing language tag")
                else:
                    lang = info.split()[0].lower()
                    if lang not in ALLOWED_FENCE_LANGUAGES:
                        errors.append(
                            f"{rel_posix}:{line_no}: unsupported code fence language '{lang}'"
                        )
            elif tok[0] == fence_char and len(tok) >= fence_len and not info:
                in_fence = False
                fence_char = ""
                fence_len = 0
        if in_fence:
            errors.append(f"{rel_posix}:{open_line}: unclosed code fence")
    return errors


def _load_module(name: str, path: Path):
    spec = importlib.util.spec_from_file_location(name, path)
    if spec is None or spec.loader is None:
        raise RuntimeError(f"cannot load module {name} from {path}")
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)
    return mod


def check_versions(root: Path) -> list[str]:
    """Verify single-source VERSION consistency across packaging and docs."""
    sync_path = root / "tools" / "check_version_sync.py"
    if not sync_path.is_file():
        return [f"missing {sync_path}"]
    mod = _load_module("everlive_check_version_sync", sync_path)
    return list(mod.check_repo_versions(root))


def check_env_and_constants(root: Path) -> list[str]:
    """Verify documented env vars and project constants exist in production code."""
    code_exts = {
        ".c",
        ".h",
        ".py",
        ".sh",
        ".mk",
        ".json",
        ".rules",
        ".service",
        ".conf",
        ".desktop",
        ".yml",
        ".yaml",
    }
    code_idents: set[str] = set()
    for rel in _iter_repo_files(root):
        rel_posix = rel.as_posix()
        if rel_posix.startswith(("tests/", "tools/everlive/tests/")):
            continue
        if rel_posix == "tools/check_docs.py":
            continue
        is_code = (
            rel.suffix in code_exts
            or rel.name in ("Makefile", "PKGBUILD")
            or rel.parent.as_posix() == "packaging/libexec"
        )
        if not is_code:
            continue
        text = (root / rel).read_text(encoding="utf-8", errors="replace")
        code_idents.update(CODE_IDENT_RE.findall(text))

    doc_tokens: dict[str, list[str]] = {}
    for rel in _iter_repo_files(root):
        if rel.suffix.lower() != ".md":
            continue
        rel_posix = rel.as_posix()
        text = (root / rel).read_text(encoding="utf-8", errors="replace")
        for line_no, line in enumerate(text.splitlines(), 1):
            for pat in (ENV_PREFIXED_RE, ENV_ASSIGN_RE):
                for match in pat.finditer(line):
                    name = match.group(1)
                    if name in STANDARD_ENV_ALLOWLIST:
                        continue
                    doc_tokens.setdefault(name, []).append(f"{rel_posix}:{line_no}")

    errors: list[str] = []
    for name in sorted(doc_tokens):
        if name not in code_idents:
            locs = ", ".join(doc_tokens[name][:3])
            errors.append(f"{locs}: documented symbol/env '{name}' not found in production code")
    return errors


def _canonical_hotkey(name: str) -> str:
    name = re.sub(r"\s*\+\s*", "+", name.strip())
    key = name.lower()
    if key in KEY_ALIASES:
        return KEY_ALIASES[key]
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
    return token.upper() if len(token) == 1 else token.title()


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
    return token.upper() if len(token) == 1 else token.title()


def _check_hotkey_table_sync(root: Path) -> list[str]:
    controls_md = root / "docs" / "CONTROLS.md"
    viewer = root / "tools" / "everlive" / "everlive_viewer.py"
    display = root / "tools" / "everlive" / "everlive_display.c"
    streamer = root / "tools" / "opengc573-userd" / "src" / "gc573_user_streamer.c"
    gc570d = root / "tools" / "opengc570d-userd" / "src" / "gc570d_everlive.c"
    required = (controls_md, viewer, display, streamer, gc570d)
    for req in required:
        if not req.is_file():
            return [f"missing {req.relative_to(root)} for hotkey sync check"]

    universe: set[str] = set()
    viewer_text = viewer.read_text(encoding="utf-8")
    for raw in QKEY_RE.findall(viewer_text):
        universe.add(_canonical_hotkey(raw))
    for tuple_body in QKEY_LOOP_RE.findall(viewer_text):
        for raw in re.findall(r'"([^"]+)"', tuple_body):
            universe.add(_canonical_hotkey(raw))
    for src in (display, streamer):
        for token in SDLK_RE.findall(src.read_text(encoding="utf-8")):
            universe.add(_sdlk_name(token))
    for token in SCANCODE_RE.findall(gc570d.read_text(encoding="utf-8")):
        universe.add(_scancode_name(token))

    errors: list[str] = []
    in_table = False
    parsed_rows = 0
    for line in controls_md.read_text(encoding="utf-8").splitlines():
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
        keys = [_canonical_hotkey(k) for k in KBD_RE.findall(keys_cell)]
        if not keys:
            continue
        parsed_rows += 1
        if not any(key in universe for key in keys):
            errors.append(f"docs/CONTROLS.md: documented hotkey '{' / '.join(keys)}' unbound")
    if parsed_rows < 15:
        errors.append(f"docs/CONTROLS.md: expected >= 15 hotkey rows, found {parsed_rows}")
    return errors


def check_generated_files(root: Path) -> list[str]:
    """Verify card manifests, OSD theme header, and hotkey table are fresh."""
    errors: list[str] = []

    gen_py = root / "tools" / "cards" / "gen.py"
    if not gen_py.is_file():
        errors.append("missing tools/cards/gen.py")
    else:
        gen_mod = _load_module("everlive_cards_gen", gen_py)
        for path, expected in gen_mod.targets(root):
            current = path.read_text(encoding="utf-8") if path.is_file() else None
            if current != expected:
                errors.append(
                    f"stale generated file {path.relative_to(root).as_posix()} "
                    "(run python3 tools/cards/gen.py)"
                )

    osd_gen_py = root / "tools" / "everlive" / "gen_osd_theme.py"
    if not osd_gen_py.is_file():
        errors.append("missing tools/everlive/gen_osd_theme.py")
    else:
        everlive_dir = str(root / "tools" / "everlive")
        added_sys_path = everlive_dir not in sys.path
        if added_sys_path:
            sys.path.insert(0, everlive_dir)
        try:
            osd_mod = _load_module("everlive_gen_osd_theme", osd_gen_py)
            expected_osd = osd_mod.build_header()
        finally:
            if added_sys_path and everlive_dir in sys.path:
                sys.path.remove(everlive_dir)
        osd_target = root / "tools" / "libeverlive-core" / "osd" / "everlive_osd_theme.h"
        current_osd = osd_target.read_text(encoding="utf-8") if osd_target.is_file() else ""
        if current_osd != expected_osd:
            errors.append(
                "stale generated file tools/libeverlive-core/osd/everlive_osd_theme.h "
                "(run python3 tools/everlive/gen_osd_theme.py)"
            )

    errors.extend(_check_hotkey_table_sync(root))
    return errors


def _scan_python_german(path: Path, rel_posix: str) -> list[str]:
    errors: list[str] = []
    allowed = PYTHON_GERMAN_ALIAS_ALLOWLIST.get(rel_posix, set())
    text = path.read_text(encoding="utf-8", errors="replace")
    try:
        tokens = tokenize.generate_tokens(io.StringIO(text).readline)
        for tok_type, tok_str, (row, _), _, _ in tokens:
            if tok_type != tokenize.STRING:
                continue
            if any(alias in tok_str for alias in allowed):
                continue
            if GERMAN_RE.search(tok_str):
                errors.append(f"{rel_posix}:{row}: German string literal {tok_str[:80]}")
    except tokenize.TokenError:
        pass
    return errors


def check_no_german_strings(root: Path) -> list[str]:
    """Fail on German user-facing strings in scripts, logs, code, and active docs."""
    errors: list[str] = []
    for rel in _iter_repo_files(root):
        rel_posix = rel.as_posix()
        full = root / rel

        if rel.suffix == ".sh" or rel.parent.as_posix() == "packaging/libexec":
            text = full.read_text(encoding="utf-8", errors="replace")
            for line_no, line in enumerate(text.splitlines(), 1):
                stripped = line.strip()
                if not stripped or stripped.startswith("#"):
                    continue
                if GERMAN_RE.search(line):
                    errors.append(f"{rel_posix}:{line_no}: German text in shell script")
            continue

        if rel_posix.startswith("tools/") and "third_party" not in rel.parts:
            if rel.suffix in (".c", ".h"):
                text = full.read_text(encoding="utf-8", errors="replace")
                for line_no, line in enumerate(text.splitlines(), 1):
                    stripped = line.strip()
                    if stripped.startswith(("//", "/*", "*")):
                        continue
                    for lit in C_STRING_RE.findall(line):
                        if GERMAN_RE.search(lit):
                            errors.append(f"{rel_posix}:{line_no}: German C string {lit[:80]}")
                continue

            if rel.suffix == ".py":
                if rel_posix.startswith("tools/everlive/tests/") or rel_posix == (
                    "tools/check_docs.py"
                ):
                    continue
                errors.extend(_scan_python_german(full, rel_posix))
                continue

        if rel.suffix.lower() == ".md":
            if _is_historical_doc(rel_posix):
                continue
            text = full.read_text(encoding="utf-8", errors="replace")
            for line_no, line in enumerate(text.splitlines(), 1):
                if GERMAN_RE.search(line):
                    errors.append(f"{rel_posix}:{line_no}: German text in active doc")

    return errors


def check_removed_references(root: Path) -> list[str]:
    """Fail on references to removed scripts or stale device/node paths."""
    errors: list[str] = []
    scan_exts = {".md", ".sh", ".py", ".c", ".h", ".mk", ".rules", ".service", ".conf", ".yml"}
    for rel in _iter_repo_files(root):
        rel_posix = rel.as_posix()
        if rel_posix in REMOVED_PATH_SKIP_FILES or _is_historical_doc(rel_posix):
            continue
        is_target = (
            rel.suffix in scan_exts
            or rel.name in ("Makefile", "PKGBUILD")
            or rel.parent.as_posix() == "packaging/libexec"
        )
        if not is_target:
            continue

        text = (root / rel).read_text(encoding="utf-8", errors="replace")
        for line_no, line in enumerate(text.splitlines(), 1):
            for desc, pat in REMOVED_PATH_PATTERNS:
                if not pat.search(line):
                    continue
                if (
                    rel_posix == "docs/HARDWARE_IMPLEMENTATION_GUIDE.md"
                    and "/dev/video62" in line
                    and "*Unassigned*" in line
                ):
                    continue
                errors.append(f"{rel_posix}:{line_no}: {desc}")
    return errors


def run_all_checks(
    root: Path,
    *,
    check_external: bool = False,
    external_timeout: float = 5.0,
    allowlist_file: Path | None = None,
    only: str | None = None,
) -> tuple[list[tuple[str, str]], int]:
    """Execute all documentation checks and return (failures, groups_run)."""
    hosts, prefixes = _load_external_allowlist(allowlist_file)
    groups: list[tuple[str, Callable[[], list[str]]]] = [
        (
            "markdown-links",
            lambda: check_markdown_links(
                root,
                check_external=check_external,
                external_timeout=external_timeout,
                allowlist_hosts=hosts,
                allowlist_prefixes=prefixes,
            ),
        ),
        ("code-fences", lambda: check_code_fences(root)),
        ("version-sync", lambda: check_versions(root)),
        ("env-constants", lambda: check_env_and_constants(root)),
        ("generated-files", lambda: check_generated_files(root)),
        ("english-only", lambda: check_no_german_strings(root)),
        ("removed-paths", lambda: check_removed_references(root)),
    ]
    if only:
        groups = [(name, fn) for name, fn in groups if name == only]
        if not groups:
            return [("cli", f"unknown check group '{only}'")], 0

    failures: list[tuple[str, str]] = []
    for name, fn in groups:
        for err in fn():
            failures.append((name, err))
    return failures, len(groups)


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--root",
        type=Path,
        default=Path(__file__).resolve().parents[1],
        help="Repository root directory",
    )
    parser.add_argument(
        "--check-external",
        action="store_true",
        help="Also probe external HTTP/HTTPS links with a timeout",
    )
    parser.add_argument(
        "--external-timeout",
        type=float,
        default=5.0,
        help="Timeout in seconds for each external HTTP request (default: 5.0)",
    )
    parser.add_argument(
        "--external-allowlist",
        type=Path,
        default=None,
        help="Optional newline-delimited allowlist file of external hosts or URL prefixes",
    )
    parser.add_argument(
        "--only",
        default=None,
        help="Run a single check group (markdown-links, code-fences, version-sync, "
        "env-constants, generated-files, english-only, removed-paths)",
    )
    args = parser.parse_args(argv)
    root = args.root.resolve()

    failures, count = run_all_checks(
        root,
        check_external=args.check_external,
        external_timeout=args.external_timeout,
        allowlist_file=args.external_allowlist,
        only=args.only,
    )
    if failures:
        for group, detail in failures:
            print(f"[FAIL] {group}: {detail}", file=sys.stderr)
        print(f"Docs check failed with {len(failures)} error(s).", file=sys.stderr)
        return 1

    print(f"Docs check OK ({count} check groups passed).")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
