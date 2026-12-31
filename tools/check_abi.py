#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-2.0-only
"""Verify shared-library symbol visibility, ABI stability, and ELF hardening."""

from __future__ import annotations

import argparse
import shutil
import subprocess  # nosec B404
import sys
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parent.parent
ABI_DIR = REPO_ROOT / "tools" / "libeverlive-core" / "abi"
NM_BIN = shutil.which("nm") or "nm"
READELF_BIN = shutil.which("readelf") or "readelf"

VK_PACER_SYMS = {
    "everlive_vk_pacer_get_period_ns",
    "everlive_vk_pacer_present_count",
    "everlive_vk_pacer_set_hz",
    "vkGetDeviceProcAddr",
    "vkGetInstanceProcAddr",
    "vkNegotiateLoaderLayerInterfaceVersion",
}


def _exported_symbols(path: Path) -> list[str]:
    res = subprocess.run(  # nosec B603
        [NM_BIN, "-D", "--defined-only", str(path)],
        capture_output=True,
        text=True,
        check=True,
    )
    syms: set[str] = set()
    for line in res.stdout.splitlines():
        parts = line.split()
        if parts:
            syms.add(parts[-1])
    return sorted(syms)


def _check_elf_hardening(path: Path) -> list[str]:
    errors: list[str] = []
    ph = subprocess.run(  # nosec B603
        [READELF_BIN, "-lW", str(path)],
        capture_output=True,
        text=True,
        check=True,
    )
    if "GNU_RELRO" not in ph.stdout:
        errors.append(f"{path}: missing GNU_RELRO segment")

    dyn = subprocess.run(  # nosec B603
        [READELF_BIN, "-d", str(path)],
        capture_output=True,
        text=True,
        check=True,
    )
    if "BIND_NOW" not in dyn.stdout and "NOW" not in dyn.stdout:
        errors.append(f"{path}: missing BIND_NOW (-Wl,-z,now)")
    return errors


def _load_syms(path: Path) -> set[str]:
    return {
        line.strip()
        for line in path.read_text(encoding="utf-8").splitlines()
        if line.strip() and not line.strip().startswith("#")
    }


def _diff_syms(label: str, path: Path, expected: set[str]) -> list[str]:
    actual = set(_exported_symbols(path))
    missing = sorted(expected - actual)
    extra = sorted(actual - expected)
    errors: list[str] = []
    if missing:
        errors.append(f"{label} ({path}): missing ABI symbols: {', '.join(missing)}")
    if extra:
        errors.append(f"{label} ({path}): unexpected exported symbols: {', '.join(extra)}")
    return errors


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--update",
        action="store_true",
        help="Regenerate abi/*.syms from the current build",
    )
    parser.add_argument(
        "--legacy",
        action="store_true",
        help="Validate legacy C build artifacts in tools/ instead of Rust release artifacts",
    )
    args = parser.parse_args()

    if args.legacy:
        core_so = REPO_ROOT / "tools" / "libeverlive-core" / "libeverlive_core.so"
        shims = [
            REPO_ROOT / "tools" / "opengc573-userd" / "libgc573-v4l2.so",
            REPO_ROOT / "tools" / "opengc570d-userd" / "libgc570d-v4l2.so",
            REPO_ROOT / "tools" / "openhws-userd" / "libhwsuhd-v4l2.so",
            REPO_ROOT / "tools" / "everlive-cam" / "libeverlive-cam-v4l2.so",
        ]
        vk_pacer = REPO_ROOT / "tools" / "opengc573-userd" / "libeverlive-vk-pacer.so"
        bins = [
            REPO_ROOT / "tools" / "libeverlive-core" / "everlive-ctl",
            REPO_ROOT / "tools" / "opengc573-userd" / "gc573_user_streamer",
            REPO_ROOT / "tools" / "opengc570d-userd" / "opengc570d-userd",
            REPO_ROOT / "tools" / "openhws-userd" / "hws_user_streamer",
            REPO_ROOT / "tools" / "everlive-cam" / "everlive_camd",
        ]
        if args.update:
            ABI_DIR.mkdir(parents=True, exist_ok=True)
            (ABI_DIR / "libeverlive_core.syms").write_text(
                "\n".join(_exported_symbols(core_so)) + "\n", encoding="utf-8"
            )
            (ABI_DIR / "v4l2_shim.syms").write_text(
                "\n".join(_exported_symbols(shims[0])) + "\n", encoding="utf-8"
            )
            print("Updated ABI symbol lists.")
            return 0

        errors: list[str] = []
        for p in [core_so, *shims, vk_pacer, *bins]:
            if not p.exists():
                errors.append(f"Missing build artifact: {p}")

        if not errors:
            core_expected = _load_syms(ABI_DIR / "libeverlive_core.syms")
            shim_expected = _load_syms(ABI_DIR / "v4l2_shim.syms")
            errors.extend(_diff_syms("libeverlive_core", core_so, core_expected))
            for shim in shims:
                errors.extend(_diff_syms(shim.name, shim, shim_expected))
            errors.extend(_diff_syms("libeverlive-vk-pacer", vk_pacer, VK_PACER_SYMS))
            for elf in [core_so, *shims, vk_pacer, *bins]:
                errors.extend(_check_elf_hardening(elf))

        if errors:
            for err in errors:
                print(f"ABI/Hardening FAIL: {err}", file=sys.stderr)
            return 1

        print(
            f"ABI & hardening OK (legacy): {len(_load_syms(ABI_DIR / 'libeverlive_core.syms'))} core symbols, "
            f"{len(_load_syms(ABI_DIR / 'v4l2_shim.syms'))} shim symbols, RELRO+BIND_NOW verified."
        )
        return 0

    release_dir = REPO_ROOT / "rust" / "target" / "release"
    shims = [
        release_dir / "libgc573_v4l2.so",
        release_dir / "libgc570d_v4l2.so",
        release_dir / "libhwsuhd_v4l2.so",
        release_dir / "libeverlive_cam_v4l2.so",
    ]
    vk_pacer = REPO_ROOT / "native" / "framegen" / "libeverlive-vk-pacer.so"
    fg_native = REPO_ROOT / "native" / "framegen" / "libeverlive-fg-native.so"
    bins = [
        release_dir / "everlive-hub",
        release_dir / "everlive-ctl",
        release_dir / "everlive-service",
        release_dir / "gc573_user_streamer",
        release_dir / "opengc570d-userd",
        release_dir / "hws_user_streamer",
        release_dir / "everlive-display",
        release_dir / "everlive_camd",
    ]

    if args.update:
        ABI_DIR.mkdir(parents=True, exist_ok=True)
        (ABI_DIR / "v4l2_shim.syms").write_text(
            "\n".join(_exported_symbols(shims[0])) + "\n", encoding="utf-8"
        )
        print("Updated Rust V4L2 shim ABI symbol list.")
        return 0

    errors = []
    for p in [*shims, vk_pacer, fg_native, *bins]:
        if not p.exists():
            errors.append(f"Missing build artifact: {p}")

    if not errors:
        shim_expected = _load_syms(ABI_DIR / "v4l2_shim.syms")
        for shim in shims:
            # Rust V4L2 shims wrap libc with dlsym and don't export glibc *_chk/__xstat aliases;
            # verify every required V4L2/POSIX hook is present and no unexpected symbols leak.
            actual = set(_exported_symbols(shim))
            required = {s for s in shim_expected if not s.startswith("__")}
            missing = sorted(required - actual)
            extra = sorted(actual - shim_expected)
            if missing:
                errors.append(f"{shim.name} ({shim}): missing ABI symbols: {', '.join(missing)}")
            if extra:
                errors.append(
                    f"{shim.name} ({shim}): unexpected exported symbols: {', '.join(extra)}"
                )
        errors.extend(_diff_syms("libeverlive-vk-pacer", vk_pacer, VK_PACER_SYMS))
        for elf in [*shims, vk_pacer, fg_native, *bins]:
            errors.extend(_check_elf_hardening(elf))

    if errors:
        for err in errors:
            print(f"ABI/Hardening FAIL: {err}", file=sys.stderr)
        return 1

    print(
        f"ABI & hardening OK: {len(shims)} Rust V4L2 shims, "
        f"{len(bins)} Rust binaries, RELRO+BIND_NOW verified."
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
