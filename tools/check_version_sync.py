#!/usr/bin/env python3
"""Validate single-source release version consistency across the EverLive tree."""

from __future__ import annotations

import argparse
import re
import subprocess  # nosec B404
import sys
from pathlib import Path

SEMVER_RE = re.compile(r"^[0-9]+\.[0-9]+\.[0-9]+(?:-[0-9A-Za-z.-]+)?$")


def read_version(root: Path) -> str:
    version_file = root / "VERSION"
    if not version_file.is_file():
        raise ValueError(f"missing {version_file}")
    raw = version_file.read_text(encoding="utf-8")
    lines = [line.strip() for line in raw.splitlines() if line.strip()]
    if len(lines) != 1:
        raise ValueError(f"VERSION must contain a single version line, found {len(lines)}")
    ver = lines[0]
    if not SEMVER_RE.match(ver):
        raise ValueError(f"VERSION '{ver}' is not valid semver (X.Y.Z)")
    return ver


def check_repo_versions(root: Path) -> list[str]:
    """Return a list of version mismatch errors for *root*."""
    errors: list[str] = []
    try:
        version = read_version(root)
    except ValueError as exc:
        return [str(exc)]

    pkgbuild = root / "packaging" / "arch" / "everlive" / "PKGBUILD"
    if not pkgbuild.is_file():
        errors.append(f"missing {pkgbuild}")
    else:
        m = re.search(r"^pkgver=([^\s]+)", pkgbuild.read_text(encoding="utf-8"), re.MULTILINE)
        if not m or m.group(1) != version:
            found = m.group(1) if m else "<missing>"
            errors.append(f"PKGBUILD pkgver='{found}' != VERSION '{version}'")

    cargo_toml = root / "rust" / "Cargo.toml"
    if not cargo_toml.is_file():
        errors.append(f"missing {cargo_toml}")
    else:
        m = re.search(
            r'^version\s*=\s*"([^"]+)"', cargo_toml.read_text(encoding="utf-8"), re.MULTILINE
        )
        if not m or m.group(1) != version:
            found = m.group(1) if m else "<missing>"
            errors.append(f"rust/Cargo.toml version='{found}' != VERSION '{version}'")

    desktop = root / "packaging" / "everlive.desktop"
    if not desktop.is_file():
        errors.append(f"missing {desktop}")
    else:
        desktop_text = desktop.read_text(encoding="utf-8")
        for required in ("Name=EverLive", "Exec=everlive", "Type=Application"):
            if required not in desktop_text:
                errors.append(f"packaging/everlive.desktop missing '{required}'")

    changelog = root / "CHANGELOG.md"
    if not changelog.is_file():
        errors.append(f"missing {changelog}")
    else:
        changelog_text = changelog.read_text(encoding="utf-8")
        heading_re = re.compile(
            rf"^## \[{re.escape(version)}\](?: - [0-9]{{4}}-[0-9]{{2}}-[0-9]{{2}})?\s*$",
            re.MULTILINE,
        )
        if not heading_re.search(changelog_text):
            errors.append(f"CHANGELOG.md missing heading '## [{version}] - YYYY-MM-DD'")

    readme = root / "README.md"
    if not readme.is_file():
        errors.append(f"missing {readme}")
    else:
        badge = f"version-v{version}-blue.svg"
        if badge not in readme.read_text(encoding="utf-8"):
            errors.append(f"README.md missing version badge '{badge}'")

    for doc_rel, pattern in (
        ("tools/opengc573-userd/README.md", rf'"version":"{re.escape(version)}"'),
        ("docs/ADDING_A_NEW_CARD.md", rf'"version": "{re.escape(version)}"'),
    ):
        doc_path = root / doc_rel
        if not doc_path.is_file():
            errors.append(f"missing {doc_path}")
        elif not re.search(pattern, doc_path.read_text(encoding="utf-8")):
            errors.append(f"{doc_rel} missing release version reference '{version}'")

    release_doc = root / "docs" / "RELEASE.md"
    if not release_doc.is_file():
        errors.append(f"missing {release_doc}")

    return errors


def _run_version_cmd(cmd: list[str], cwd: Path) -> str:
    proc = subprocess.run(  # nosec B603
        cmd,
        cwd=cwd,
        capture_output=True,
        text=True,
        timeout=10,
        check=False,
    )
    if proc.returncode != 0:
        raise RuntimeError(f"{' '.join(cmd)} exited with {proc.returncode}: {proc.stderr.strip()}")
    return (proc.stdout or proc.stderr).strip()


def check_binary_versions(root: Path, version: str) -> list[str]:
    """Check --version output of launcher, viewer, and built engines."""
    errors: list[str] = []
    targets: list[tuple[list[str], bool]] = [
        (["./play.sh", "--version"], True),
        ([sys.executable, "tools/everlive/everlive_viewer.py", "--version"], True),
        (["./tools/opengc573-userd/gc573_user_streamer", "--version"], False),
        (["./tools/opengc570d-userd/opengc570d-userd", "--version"], False),
        (["./tools/openhws-userd/hws_user_streamer", "--version"], False),
    ]
    for cmd, required in targets:
        exe = root / cmd[0] if cmd[0].startswith("./") else root / cmd[1]
        if not exe.is_file():
            if required:
                errors.append(f"missing {exe}")
            continue
        try:
            out = _run_version_cmd(cmd, root)
        except (OSError, RuntimeError, subprocess.SubprocessError) as exc:
            errors.append(str(exc))
            continue
        if version not in out:
            errors.append(f"{' '.join(cmd)} reported '{out}', expected '{version}'")
    return errors


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description="Check EverLive single-source version sync.")
    parser.add_argument(
        "--root",
        type=Path,
        default=Path(__file__).resolve().parents[1],
        help="Repository root directory",
    )
    parser.add_argument(
        "--check-binaries",
        action="store_true",
        help="Also execute --version on launcher, viewer, and built engines",
    )
    args = parser.parse_args(argv)
    root = args.root.resolve()

    errors = check_repo_versions(root)
    if args.check_binaries and not errors:
        errors.extend(check_binary_versions(root, read_version(root)))

    if errors:
        for err in errors:
            print(f"ERROR: {err}", file=sys.stderr)
        return 1

    print(f"Version sync OK: {read_version(root)}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
