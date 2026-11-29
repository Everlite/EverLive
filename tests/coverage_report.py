#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-2.0-only
"""Summarise gcov line coverage for the host-testable C sources.

``make coverage`` builds the unit tests with ``--coverage`` and then invokes
this script.  gcov writes one ``.gcda``/``.gcno`` pair per translation unit;
the pairs live next to the compiled object (libeverlive-core) or in
``tests/`` for the single-command engine test builds.  Running gcov in a
scratch directory keeps generated ``.gcov`` files out of the source tree.
"""

from __future__ import annotations

import argparse
import re
import subprocess
import sys
import tempfile
from dataclasses import dataclass
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parents[1]
CORE_REL = Path("tools/libeverlive-core")
ENGINE_SOURCES = (
    "tools/opengc570d-userd/src/gc570d-config.c",
    "tools/opengc570d-userd/src/gc570d-receiver.c",
    "tools/opengc570d-userd/src/gc570d-splitter.c",
    "tools/opengc573-userd/src/gc573_user_edid.c",
    "tools/opengc573-userd/src/gc573_user_framegen.c",
    "tools/opengc573-userd/src/gc573_user_ipc.c",
    "tools/opengc573-userd/src/gc573_vfio.c",
    "tools/openhws-userd/src/hws_vfio.c",
    "tools/everlive/everlive_audio_probe.c",
)

FILE_RE = re.compile(r"^File '(.+)'$")
LINES_RE = re.compile(r"^Lines executed:([0-9.]+)% of ([0-9]+)$")


@dataclass
class Coverage:
    executed: int = 0
    total: int = 0

    @property
    def percent(self) -> float:
        return 100.0 * self.executed / self.total if self.total else 0.0


def _resolve_source(raw: str, gcno: Path) -> Path | None:
    path = Path(raw)
    if not path.is_absolute():
        path = (gcno.parent / path).resolve()
    if not path.is_file():
        # gcov can emit the basename after stripping a build directory.
        candidate = (gcno.parent / Path(raw).name).resolve()
        if candidate.is_file():
            path = candidate
        else:
            return None
    return path


def _parse_gcov(stdout: str, gcno: Path, into: dict[Path, Coverage]) -> None:
    current: Path | None = None

    for line in stdout.splitlines():
        match = FILE_RE.match(line)
        if match:
            current = _resolve_source(match.group(1), gcno)
            continue
        match = LINES_RE.match(line)
        if not match or current is None:
            continue
        percent = float(match.group(1))
        total = int(match.group(2))
        executed = round(percent * total / 100.0)
        entry = into.setdefault(current, Coverage())
        # The same source can be linked into several test binaries; keep the
        # best observation instead of summing (which would exceed 100%).
        if (executed, total) > (entry.executed, entry.total):
            entry.executed = executed
            entry.total = total
        current = None


def collect(gcda_files: list[Path]) -> dict[Path, Coverage]:
    coverage: dict[Path, Coverage] = {}

    for gcda in gcda_files:
        gcno = gcda.with_suffix(".gcno")
        if not gcno.is_file():
            continue
        with tempfile.TemporaryDirectory(prefix="everlive-gcov-") as scratch:
            result = subprocess.run(
                ["gcov", "-o", str(gcno.parent), str(gcno)],
                cwd=scratch,
                capture_output=True,
                text=True,
                check=False,
            )
        _parse_gcov(result.stdout, gcno, coverage)

    return coverage


def _gcda_files(root: Path) -> list[Path]:
    if not root.is_dir():
        return []
    return sorted(path.resolve() for path in root.rglob("*.gcda"))


def _is_core(path: Path) -> bool:
    try:
        rel = path.relative_to(REPO_ROOT)
    except ValueError:
        return False
    # Only the files that make up libeverlive_core.a: the v4l2/ shim and
    # third_party/ are separate artifacts and are not part of the floor.
    return (
        len(rel.parts) == len(CORE_REL.parts) + 1
        and rel.parts[: len(CORE_REL.parts)] == CORE_REL.parts
        and path.suffix == ".c"
    )


def total(coverage: dict[Path, Coverage], paths: set[Path]) -> Coverage:
    out = Coverage()
    for path in paths:
        entry = coverage.get(path)
        if entry:
            out.executed += entry.executed
            out.total += entry.total
    return out


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--tests-dir", default=str(Path(__file__).parent))
    parser.add_argument("--core-dir", default=str(REPO_ROOT / CORE_REL))
    parser.add_argument("--min-core", type=float, default=70.0)
    args = parser.parse_args()

    gcda = _gcda_files(Path(args.tests_dir)) + _gcda_files(Path(args.core_dir))
    if not gcda:
        print("coverage: no .gcda files found; did the COVERAGE=1 build run?",
              file=sys.stderr)
        return 1

    coverage = collect(gcda)
    core_paths = {path for path in coverage if _is_core(path)}
    engine_paths = {
        (REPO_ROOT / rel).resolve()
        for rel in ENGINE_SOURCES
        if (REPO_ROOT / rel).is_file()
    }

    interesting = core_paths | engine_paths
    rows = sorted(
        ((path, entry) for path, entry in coverage.items() if path in interesting),
        key=lambda item: str(item[0]),
    )
    print("EverLive C line coverage (gcov)")
    print(f"{'Source':<70} {'Lines':>8} {'Covered':>8} {'%':>7}")
    for path, entry in rows:
        try:
            label = str(path.relative_to(REPO_ROOT))
        except ValueError:
            label = str(path)
        print(f"{label:<70} {entry.total:>8} {entry.executed:>8} {entry.percent:>6.1f}%")

    core = total(coverage, core_paths)
    engine = total(coverage, engine_paths)
    print()
    print(f"libeverlive-core: {core.executed}/{core.total} lines "
          f"({core.percent:.1f}%)")
    print(f"host-testable engines: {engine.executed}/{engine.total} lines "
          f"({engine.percent:.1f}%)")

    if core.total == 0:
        print("coverage: no libeverlive-core counters were recorded", file=sys.stderr)
        return 1
    if core.percent < args.min_core:
        print(f"coverage: libeverlive-core {core.percent:.1f}% is below the "
              f"{args.min_core:.0f}% floor", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
