#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-2.0-only
"""Verify V4L2 preload shims have pairwise-disjoint mmap offset windows."""

from __future__ import annotations

import re
import unittest
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parents[3]
STATE_HEADER = REPO_ROOT / "tools" / "libeverlive-core" / "v4l2" / "everlive_v4l2_state.h"

MAX_BUFS_RE = re.compile(r"^\s*#define\s+EVERLIVE_V4L2_MAX_BUFS\s+(\d+)U?\b", re.MULTILINE)
MMAP_BASE_RE = re.compile(r"\.mmap_base\s*=\s*(0x[0-9A-Fa-f]+|\d+)U?\b")
MMAP_STRIDE_RE = re.compile(r"\.mmap_stride\s*=\s*(0x[0-9A-Fa-f]+|\d+)U?\b")


def _discover_v4l2_shims() -> list[Path]:
    core_v4l2 = REPO_ROOT / "tools" / "libeverlive-core"
    shims = [
        path
        for path in sorted((REPO_ROOT / "tools").glob("**/*v4l2.c"))
        if not path.is_relative_to(core_v4l2)
    ]
    return shims


def _parse_max_buffers() -> int:
    text = STATE_HEADER.read_text(encoding="utf-8")
    match = MAX_BUFS_RE.search(text)
    if not match:
        raise AssertionError(f"Could not find EVERLIVE_V4L2_MAX_BUFS in {STATE_HEADER}")
    return int(match.group(1), 0)


class V4L2MmapRangeTests(unittest.TestCase):
    def test_shim_mmap_ranges_are_pairwise_disjoint(self) -> None:
        shims = _discover_v4l2_shims()
        shim_names = {p.name for p in shims}
        for expected in ("gc573-v4l2.c", "gc570d-v4l2.c", "hwsuhd-v4l2.c", "everlive-cam-v4l2.c"):
            self.assertIn(expected, shim_names, f"Missing expected V4L2 shim {expected}")

        max_bufs = _parse_max_buffers()
        self.assertGreater(max_bufs, 0)

        windows: list[tuple[str, int, int, int]] = []
        for path in shims:
            text = path.read_text(encoding="utf-8")
            base_m = MMAP_BASE_RE.search(text)
            stride_m = MMAP_STRIDE_RE.search(text)
            self.assertIsNotNone(base_m, f"{path} missing .mmap_base")
            self.assertIsNotNone(stride_m, f"{path} missing .mmap_stride")
            base = int(base_m.group(1), 0)
            stride = int(stride_m.group(1), 0)
            self.assertGreater(base, 0, f"{path} .mmap_base must be > 0")
            self.assertGreater(stride, 0, f"{path} .mmap_stride must be > 0")
            end = base + max_bufs * stride
            self.assertLessEqual(
                end,
                0x80000000,
                f"{path} mmap window [0x{base:08x}, 0x{end:08x}) exceeds 31-bit off_t range",
            )
            windows.append((path.relative_to(REPO_ROOT).as_posix(), base, stride, end))

        for i, (name_a, start_a, _stride_a, end_a) in enumerate(windows):
            for name_b, start_b, _stride_b, end_b in windows[i + 1 :]:
                disjoint = end_a <= start_b or end_b <= start_a
                self.assertTrue(
                    disjoint,
                    f"Overlapping mmap windows: {name_a} [0x{start_a:08x}, 0x{end_a:08x}) "
                    f"vs {name_b} [0x{start_b:08x}, 0x{end_b:08x})",
                )


if __name__ == "__main__":
    unittest.main()
