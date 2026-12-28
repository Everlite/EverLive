#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-2.0-only
"""Backend CLI, --version, and documentation parity tests (P3-11)."""

from __future__ import annotations

import os
import re
import subprocess  # nosec B404
import unittest
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parents[3]
ARCHITECTURE_MD = REPO_ROOT / "docs" / "ARCHITECTURE.md"
VERSION_FILE = REPO_ROOT / "VERSION"

ENGINES = {
    "gc573": REPO_ROOT / "tools" / "opengc573-userd" / "gc573_user_streamer",
    "gc570d": REPO_ROOT / "tools" / "opengc570d-userd" / "opengc570d-userd",
    "hwsuhd": REPO_ROOT / "tools" / "openhws-userd" / "hws_user_streamer",
}

REQUIRED_COMMON_OPTIONS = {
    "--headless",
    "--sdl",
    "--ipc-socket",
    "--shm-name",
    "--v4l2",
    "--audio-tap",
    "--osd-pos",
    "--fg-backend",
    "--no-ipc",
    "--help",
    "--version",
}

OPTION_RE = re.compile(r"(?<![A-Za-z0-9-])--[a-z0-9]+(?:-[a-z0-9]+)*")
TIMESTAMP_PREFIX_RE = re.compile(r"^\[\s*\d+\.\d{3}\]\s")
VERSION_RE = re.compile(
    r"^(?P<prog>\S+) (?P<version>\S+) "
    r"\(card=(?P<card>[a-z0-9_-]+), "
    r"core=(?P<core>[0-9]+\.[0-9]+\.[0-9]+), "
    r"build=(?P<build>[0-9A-Za-z._-]+)\)$"
)


class BackendParityTests(unittest.TestCase):
    def _require_engine_binary(self, path: Path) -> Path:
        if path.is_file() and os.access(path, os.X_OK):
            return path
        if os.environ.get("CI"):
            self.fail(f"Engine binary missing or not executable in CI: {path}")
        self.skipTest(f"Engine binary not built: {path}")
        return path

    def _run_engine(self, binary: Path, args: list[str]) -> subprocess.CompletedProcess[str]:
        return subprocess.run(  # nosec B603
            [str(binary), *args],
            cwd=REPO_ROOT,
            capture_output=True,
            text=True,
            timeout=10,
            check=False,
        )

    def test_help_exposes_required_options(self) -> None:
        for card, binary in ENGINES.items():
            with self.subTest(card=card):
                exe = self._require_engine_binary(binary)
                res = self._run_engine(exe, ["--help"])
                self.assertEqual(res.returncode, 0, res.stderr)
                self.assertTrue(res.stdout.strip(), f"{card} --help produced empty stdout")
                for line in res.stdout.splitlines():
                    self.assertIsNone(
                        TIMESTAMP_PREFIX_RE.match(line),
                        f"{card} --help line has log timestamp prefix: {line!r}",
                    )
                found = set(OPTION_RE.findall(res.stdout))
                missing = sorted(REQUIRED_COMMON_OPTIONS - found)
                self.assertEqual(
                    missing,
                    [],
                    f"{card} --help missing common options: {missing}",
                )

    def test_version_fields_match_across_engines(self) -> None:
        expected_version = VERSION_FILE.read_text(encoding="utf-8").strip()
        observed_cores: dict[str, str] = {}
        observed_builds: dict[str, str] = {}

        for card, binary in ENGINES.items():
            for flag in ("--version", "-V"):
                with self.subTest(card=card, flag=flag):
                    exe = self._require_engine_binary(binary)
                    res = self._run_engine(exe, [flag])
                    self.assertEqual(res.returncode, 0, res.stderr)
                    lines = res.stdout.strip().splitlines()
                    self.assertEqual(len(lines), 1, f"{card} {flag} output: {res.stdout!r}")
                    line = lines[0]
                    self.assertIsNone(
                        TIMESTAMP_PREFIX_RE.match(line),
                        f"{card} {flag} has log timestamp prefix: {line!r}",
                    )
                    m = VERSION_RE.match(line)
                    self.assertIsNotNone(
                        m,
                        f"{card} {flag} did not match expected format: {line!r}",
                    )
                    assert m is not None
                    self.assertEqual(m.group("prog"), exe.name)
                    self.assertEqual(m.group("card"), card)
                    self.assertEqual(m.group("version"), expected_version)
                    observed_cores[card] = m.group("core")
                    observed_builds[card] = m.group("build")

        if len(observed_cores) > 1:
            self.assertEqual(len(set(observed_cores.values())), 1, observed_cores)
            self.assertEqual(len(set(observed_builds.values())), 1, observed_builds)

    def test_common_flags_accepted_without_warnings(self) -> None:
        arg_sets = [
            [
                "--headless",
                "--sdl",
                "--ipc-socket",
                "/tmp/everlive-parity-test.sock",
                "--shm-name",
                "/everlive_parity_test_shm",
                "--v4l2",
                "/dev/video10",
                "--audio-tap",
                "everlive-capture-audio",
                "--osd-pos",
                "bottom",
                "--fg-backend",
                "lsfg",
                "--no-ipc",
                "--version",
            ],
            [
                "--sdl",
                "--headless",
                "--ipc-socket=/tmp/everlive-parity-test.sock",
                "--shm-name=/everlive_parity_test_shm",
                "--v4l2=/dev/video10",
                "--audio-tap=everlive-capture-audio",
                "--osd-pos=top",
                "--fg-backend=native",
                "--version",
            ],
        ]
        for card, binary in ENGINES.items():
            exe = self._require_engine_binary(binary)
            for idx, args in enumerate(arg_sets):
                with self.subTest(card=card, form=idx):
                    res = self._run_engine(exe, args)
                    self.assertEqual(res.returncode, 0, res.stderr)
                    self.assertEqual(
                        res.stderr.strip(),
                        "",
                        f"{card} emitted stderr for common flags: {res.stderr!r}",
                    )
                    self.assertIsNotNone(VERSION_RE.match(res.stdout.strip()))

    def test_gc570d_accepts_framegen_cli_flags(self) -> None:
        exe = self._require_engine_binary(ENGINES["gc570d"])
        res = self._run_engine(
            exe,
            [
                "--framegen",
                "2x",
                "--fg-mult=3",
                "--fg-backend=native",
                "--fg-dedup",
                "--fg-flow-scale=0.75",
                "--fg-perf",
                "--fg-low-latency",
                "--version",
            ],
        )
        self.assertEqual(res.returncode, 0, res.stderr)
        self.assertEqual(res.stderr.strip(), "")
        self.assertIsNotNone(VERSION_RE.match(res.stdout.strip()))

    def test_architecture_parity_table_documents_defaults(self) -> None:
        text = ARCHITECTURE_MD.read_text(encoding="utf-8")
        section_marker = "## Backend Defaults & Parity"
        self.assertIn(section_marker, text)
        section = text.split(section_marker, 1)[1]

        table_lines = [line for line in section.splitlines() if line.startswith("|")]
        self.assertGreaterEqual(len(table_lines), 10)
        header_cells = [c.strip() for c in table_lines[0].strip("|").split("|")]
        self.assertEqual(header_cells, ["Dimension", "GC573", "GC570D", "HWS"])

        dimensions = {
            line.strip("|").split("|", 1)[0].strip().lower()
            for line in table_lines[2:]
            if line.strip("|").strip()
        }
        required_dimensions = {
            "default ui",
            "sockets",
            "`--ipc-socket`",
            "common cli flags",
            "`--version` fields",
            "log format",
            "s3 sleep hook",
            "discovery",
            "bind script",
            "v4l2 mmap base",
        }
        missing = sorted(required_dimensions - dimensions)
        self.assertEqual(missing, [], f"ARCHITECTURE.md parity table missing: {missing}")


if __name__ == "__main__":
    unittest.main()
