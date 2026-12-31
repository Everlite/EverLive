#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-2.0-only
"""Staged install/uninstall parity, manifest, package-skip, and purge tests."""

from __future__ import annotations

import os
import re
import subprocess
import tempfile
import unittest
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parents[3]
INSTALL_SH = REPO_ROOT / "install.sh"
UNINSTALL_SH = REPO_ROOT / "uninstall.sh"
MANIFEST_REL = "usr/lib/everlive/install-manifest.txt"
ENGINE_MAKEFILES = [
    REPO_ROOT / "tools" / "libeverlive-core" / "Makefile",
    REPO_ROOT / "tools" / "opengc573-userd" / "Makefile",
    REPO_ROOT / "tools" / "opengc570d-userd" / "Makefile",
    REPO_ROOT / "tools" / "openhws-userd" / "Makefile",
    REPO_ROOT / "tools" / "everlive-cam" / "Makefile",
]
PKGBUILDS = [
    REPO_ROOT / "packaging" / "arch" / "everlive" / "PKGBUILD",
    REPO_ROOT / "packaging" / "arch" / "everlive-git" / "PKGBUILD",
]


def _run(
    cmd: list[str],
    *,
    env: dict[str, str] | None = None,
    cwd: Path = REPO_ROOT,
) -> subprocess.CompletedProcess[str]:
    merged = os.environ.copy()
    if env:
        merged.update(env)
    proc = subprocess.run(
        cmd,
        cwd=cwd,
        env=merged,
        capture_output=True,
        text=True,
        check=False,
    )
    if proc.returncode != 0:
        raise AssertionError(
            f"Command {cmd!r} failed (rc={proc.returncode}):\n"
            f"STDOUT:\n{proc.stdout}\nSTDERR:\n{proc.stderr}"
        )
    return proc


def _snapshot_tree(root: Path) -> tuple[set[str], set[str], set[str]]:
    files: set[str] = set()
    symlinks: set[str] = set()
    dirs: set[str] = set()
    for dirpath, dirnames, filenames in os.walk(root, followlinks=False):
        dp = Path(dirpath)
        for d in dirnames:
            full = dp / d
            rel = full.relative_to(root).as_posix()
            if full.is_symlink():
                symlinks.add(rel)
            else:
                dirs.add(rel)
        for f in filenames:
            full = dp / f
            rel = full.relative_to(root).as_posix()
            if full.is_symlink():
                symlinks.add(rel)
            else:
                files.add(rel)
    return files, symlinks, dirs


def _parse_manifest(manifest_path: Path) -> list[tuple[str, str, str, str]]:
    text = manifest_path.read_text(encoding="utf-8")
    lines = text.splitlines()
    if not lines or not lines[0].startswith("# EverLive install manifest"):
        raise AssertionError(f"Missing manifest header in {manifest_path}")
    entries: list[tuple[str, str, str, str]] = []
    for line in lines:
        if not line or line.startswith("#"):
            continue
        parts = line.split("\t")
        if len(parts) != 4:
            raise AssertionError(f"Malformed manifest line: {line!r}")
        path, mode, owner, pkg = parts
        if not path.startswith("/"):
            raise AssertionError(f"Manifest path must be absolute: {path!r}")
        if not re.fullmatch(r"[0-7]{4}", mode):
            raise AssertionError(f"Invalid manifest mode: {mode!r}")
        if not owner:
            raise AssertionError(f"Empty owner in manifest line: {line!r}")
        if not pkg:
            raise AssertionError(f"Empty package marker in manifest line: {line!r}")
        entries.append((path, mode, owner, pkg))
    return entries


class InstallStagingTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls) -> None:
        # Ensure base binaries and opt-in HWS binaries are built once.
        _run(["make", "-C", str(REPO_ROOT), "-j", str(os.cpu_count() or 2), "all", "hwsuhd"])

    def test_make_install_uninstall_exact_inverse_with_seeded_files(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            stage = Path(td) / "stage"
            (stage / "etc").mkdir(parents=True)
            (stage / "etc" / "keep.conf").write_text("keep=1\n", encoding="utf-8")
            (stage / "usr" / "bin").mkdir(parents=True)
            (stage / "usr" / "bin" / "other-tool").write_text("#!/bin/sh\n", encoding="utf-8")
            (stage / "usr" / "lib" / "everlive").mkdir(parents=True)
            (stage / "usr" / "lib" / "everlive" / "user-custom.txt").write_text(
                "custom\n", encoding="utf-8"
            )

            before = _snapshot_tree(stage)
            _run(["make", "-C", str(REPO_ROOT), "install", f"DESTDIR={stage}", "PREFIX=/usr"])

            manifest_file = stage / MANIFEST_REL
            self.assertTrue(manifest_file.is_file())
            entries = _parse_manifest(manifest_file)
            manifest_paths = {e[0].lstrip("/") for e in entries}
            self.assertTrue(all(e[3] == "none" for e in entries))

            after_install = _snapshot_tree(stage)
            installed_nodes = (after_install[0] | after_install[1]) - (before[0] | before[1])
            self.assertEqual(manifest_paths, installed_nodes)

            # Verify Rust-native suite (including HWS, GC553, and everlive.service,
            # with zero Python runtime files).
            self.assertTrue((stage / "usr" / "bin" / "everlive-hub").is_file())
            self.assertTrue((stage / "usr" / "bin" / "hws_user_streamer").is_file())
            self.assertTrue((stage / "usr" / "lib" / "everlive" / "libhwsuhd-v4l2.so").is_file())
            self.assertTrue(
                (stage / "usr" / "lib" / "udev" / "rules.d" / "99-hwsuhd-vfio.rules").is_file()
            )
            self.assertTrue(
                (stage / "usr" / "lib" / "udev" / "rules.d" / "70-everlive-gc553.rules").is_file()
            )
            self.assertTrue(
                (stage / "usr" / "lib" / "systemd" / "user" / "everlive.service").is_file()
            )
            self.assertEqual(list(stage.rglob("*.py")), [])

            _run(["make", "-C", str(REPO_ROOT), "uninstall", f"DESTDIR={stage}", "PREFIX=/usr"])
            after_uninstall = _snapshot_tree(stage)
            self.assertEqual(before, after_uninstall)

    def test_install_sh_make_install_and_pkgbuild_produce_same_file_set(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            td_path = Path(td)
            s_make = td_path / "stage_make"
            s_sh = td_path / "stage_sh"
            s_pkg = td_path / "stage_pkg"

            _run(["make", "-C", str(REPO_ROOT), "install", f"DESTDIR={s_make}", "PREFIX=/usr"])
            _run(
                [
                    "bash",
                    str(INSTALL_SH),
                    "--non-interactive",
                    "--no-deps",
                    "--no-loopback",
                    "--prefix=/usr",
                ],
                env={"DESTDIR": str(s_sh)},
            )
            for pkgbuild in PKGBUILDS:
                text = pkgbuild.read_text(encoding="utf-8")
                self.assertIn(
                    'make DESTDIR="$pkgdir" PREFIX=/usr PACKAGE_MARKER=pacman install',
                    text,
                )

            _run(
                [
                    "make",
                    "-C",
                    str(REPO_ROOT),
                    "install",
                    f"DESTDIR={s_pkg}",
                    "PREFIX=/usr",
                    "PACKAGE_MARKER=pacman",
                ]
            )

            snap_make = _snapshot_tree(s_make)
            snap_sh = _snapshot_tree(s_sh)
            snap_pkg = _snapshot_tree(s_pkg)
            self.assertEqual(snap_make[0] | snap_make[1], snap_sh[0] | snap_sh[1])
            self.assertEqual(snap_make[0] | snap_make[1], snap_pkg[0] | snap_pkg[1])

            pkg_entries = _parse_manifest(s_pkg / MANIFEST_REL)
            self.assertTrue(all(e[3] == "pacman" for e in pkg_entries))

    def test_hws_opt_in_install_and_uninstall_parity(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            td_path = Path(td)
            s_hws = td_path / "stage_hws_only"
            _run(["make", "-C", str(REPO_ROOT), "install-hws", f"DESTDIR={s_hws}", "PREFIX=/usr"])
            self.assertTrue((s_hws / "usr" / "bin" / "hws_user_streamer").is_file())
            self.assertTrue((s_hws / "usr" / "lib" / "libhwsuhd-v4l2.so").is_file())
            self.assertTrue(
                (s_hws / "usr" / "lib" / "udev" / "rules.d" / "99-hwsuhd-vfio.rules").is_file()
            )
            _run(["make", "-C", str(REPO_ROOT), "uninstall-hws", f"DESTDIR={s_hws}", "PREFIX=/usr"])
            expected_dirs = {"usr"} if (s_hws / "usr").exists() else set()
            self.assertEqual(_snapshot_tree(s_hws), (set(), set(), expected_dirs))

            s_make = td_path / "stage_make_both"
            s_sh = td_path / "stage_sh_both"
            _run(
                [
                    "make",
                    "-C",
                    str(REPO_ROOT),
                    "install",
                    f"DESTDIR={s_make}",
                    "PREFIX=/usr",
                ]
            )
            _run(
                [
                    "bash",
                    str(INSTALL_SH),
                    "--non-interactive",
                    "--no-deps",
                    "--no-loopback",
                    "--with-hws",
                    "--prefix=/usr",
                ],
                env={"DESTDIR": str(s_sh)},
            )
            snap_make = _snapshot_tree(s_make)
            snap_sh = _snapshot_tree(s_sh)
            self.assertEqual(snap_make[0] | snap_make[1], snap_sh[0] | snap_sh[1])

            # Removing legacy opt-in HWS leaves base rules and shared helpers intact.
            s_legacy = td_path / "stage_legacy_both"
            _run(
                [
                    "make",
                    "-C",
                    str(REPO_ROOT),
                    "install-legacy",
                    "install-hws",
                    f"DESTDIR={s_legacy}",
                    "PREFIX=/usr",
                ]
            )
            _run(
                [
                    "make",
                    "-C",
                    str(REPO_ROOT),
                    "uninstall-hws",
                    f"DESTDIR={s_legacy}",
                    "PREFIX=/usr",
                ]
            )
            self.assertFalse((s_legacy / "usr" / "bin" / "hws_user_streamer").exists())
            self.assertTrue(
                (s_legacy / "usr" / "lib" / "udev" / "rules.d" / "70-everlive-vfio.rules").is_file()
            )
            self.assertTrue((s_legacy / "usr" / "libexec" / "everlive-vfio-bind").is_file())
            self.assertTrue((s_legacy / "usr" / "bin" / "everlive").is_file())

            _run(["make", "-C", str(REPO_ROOT), "uninstall", f"DESTDIR={s_legacy}", "PREFIX=/usr"])
            after_full = _snapshot_tree(s_legacy)
            self.assertEqual(after_full[0] | after_full[1], set())

    def test_gc553_standalone_install_and_uninstall(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            stage = Path(td) / "stage_gc553"
            _run(["make", "-C", str(REPO_ROOT), "install-gc553", f"DESTDIR={stage}", "PREFIX=/usr"])
            self.assertTrue(
                (stage / "usr" / "lib" / "udev" / "rules.d" / "70-everlive-gc553.rules").is_file()
            )
            gc553_py = (
                stage / "usr" / "lib" / "everlive" / "tools" / "everlive" / "gc553g2_control.py"
            )
            self.assertTrue(gc553_py.is_file())
            self.assertTrue((stage / MANIFEST_REL).is_file())
            _run(
                ["make", "-C", str(REPO_ROOT), "uninstall-gc553", f"DESTDIR={stage}", "PREFIX=/usr"]
            )
            snap = _snapshot_tree(stage)
            self.assertEqual(snap[0] | snap[1], set())

    def test_uninstall_skips_package_owned_paths(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            td_path = Path(td)

            # A: Package marker in manifest prevents removal.
            s_pkg = td_path / "stage_pkg"
            _run(
                [
                    "make",
                    "-C",
                    str(REPO_ROOT),
                    "install",
                    f"DESTDIR={s_pkg}",
                    "PREFIX=/usr",
                    "PACKAGE_MARKER=pacman",
                ]
            )
            _run(
                ["bash", str(UNINSTALL_SH), "--non-interactive", "--prefix=/usr"],
                env={"DESTDIR": str(s_pkg)},
            )
            self.assertTrue((s_pkg / "usr" / "bin" / "everlive").is_file())
            self.assertTrue((s_pkg / MANIFEST_REL).is_file())

            # B: Mixed manifest removes EverLive-owned ("none") and preserves "dpkg".
            s_mix = td_path / "stage_mix"
            _run(["make", "-C", str(REPO_ROOT), "install", f"DESTDIR={s_mix}", "PREFIX=/usr"])
            manifest_path = s_mix / MANIFEST_REL
            protected = {"/usr/bin/everlive-ctl", "/usr/lib/udev/rules.d/70-everlive.rules"}
            new_lines = []
            for line in manifest_path.read_text(encoding="utf-8").splitlines():
                if not line or line.startswith("#"):
                    new_lines.append(line)
                    continue
                parts = line.split("\t")
                if parts[0] in protected:
                    parts[3] = "dpkg"
                new_lines.append("\t".join(parts))
            manifest_path.write_text("\n".join(new_lines) + "\n", encoding="utf-8")

            _run(
                ["bash", str(UNINSTALL_SH), "--non-interactive", "--prefix=/usr"],
                env={"DESTDIR": str(s_mix)},
            )
            self.assertFalse((s_mix / "usr" / "bin" / "everlive").exists())
            for p in protected:
                self.assertTrue((s_mix / p.lstrip("/")).is_file())

            # C: Package-manager query skips matching path even when marker is "none".
            s_mock = td_path / "stage_mock"
            mock_bin = td_path / "mock_bin"
            mock_bin.mkdir()
            mock_pacman = mock_bin / "pacman"
            mock_pacman.write_text(
                "#!/bin/sh\n"
                'if [ "$1" = "-Qqo" ] && [ "$2" = "/usr/bin/everlive" ]; then exit 0; fi\n'
                "exit 1\n",
                encoding="utf-8",
            )
            mock_pacman.chmod(0o755)
            _run(["make", "-C", str(REPO_ROOT), "install", f"DESTDIR={s_mock}", "PREFIX=/usr"])
            _run(
                ["make", "-C", str(REPO_ROOT), "uninstall", f"DESTDIR={s_mock}", "PREFIX=/usr"],
                env={
                    "EVERLIVE_CHECK_PKG_OWNER": "1",
                    "PATH": f"{mock_bin}:{os.environ.get('PATH', '')}",
                },
            )
            everlive_bin = s_mock / "usr" / "bin" / "everlive"
            self.assertTrue(everlive_bin.is_file() or everlive_bin.is_symlink())
            self.assertFalse((s_mock / "usr" / "bin" / "everlive-ctl").exists())

    def test_uninstall_preserves_user_data_and_purge_removes_config_logs(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            td_path = Path(td)
            stage = td_path / "stage"
            fake_home = td_path / "home"
            user_files = [
                fake_home / ".config" / "everlive" / "settings.json",
                fake_home / ".config" / "everlive" / "streamer.log",
                fake_home / ".local" / "state" / "everlive" / "link-eq",
                fake_home / ".cache" / "everlive" / "tmp.dat",
                fake_home / ".local" / "share" / "everlive" / "data",
            ]
            unrelated = fake_home / ".config" / "unrelated" / "keep.conf"
            for f in [*user_files, unrelated]:
                f.parent.mkdir(parents=True, exist_ok=True)
                f.write_text("data\n", encoding="utf-8")

            _run(["make", "-C", str(REPO_ROOT), "install", f"DESTDIR={stage}", "PREFIX=/usr"])
            _run(
                ["bash", str(UNINSTALL_SH), "--non-interactive", "--prefix=/usr"],
                env={"DESTDIR": str(stage), "EVERLIVE_TARGET_HOME": str(fake_home)},
            )
            snap = _snapshot_tree(stage)
            self.assertEqual(snap[0] | snap[1], set())
            for f in [*user_files, unrelated]:
                self.assertTrue(f.is_file(), f"User file should be preserved: {f}")

            _run(["make", "-C", str(REPO_ROOT), "install", f"DESTDIR={stage}", "PREFIX=/usr"])
            _run(
                ["bash", str(UNINSTALL_SH), "--non-interactive", "--purge", "--prefix=/usr"],
                env={"DESTDIR": str(stage), "EVERLIVE_TARGET_HOME": str(fake_home)},
            )
            snap = _snapshot_tree(stage)
            self.assertEqual(snap[0] | snap[1], set())
            for f in user_files:
                self.assertFalse(f.exists(), f"Purge should remove {f}")
            self.assertTrue(unrelated.is_file())

    def test_engine_makefiles_have_no_system_file_installs(self) -> None:
        forbidden_tokens = (
            "install-system",
            "uninstall-system",
            "udev/rules.d",
            "systemd/user",
            "system-sleep",
            "modprobe.d",
            "modules-load.d",
            "pipewire.conf.d",
            "/etc/",
            "setcap",
        )
        for mk in ENGINE_MAKEFILES:
            text = mk.read_text(encoding="utf-8")
            with self.subTest(makefile=str(mk.relative_to(REPO_ROOT))):
                self.assertIn("install-bin:", text)
                self.assertIn("uninstall-bin:", text)
                self.assertIn("print-install-files:", text)
                for token in forbidden_tokens:
                    self.assertNotIn(token, text)

    def test_print_install_files_matches_manifest_paths(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            td_path = Path(td)
            stage_base = td_path / "base"
            _run(["make", "-C", str(REPO_ROOT), "install", f"DESTDIR={stage_base}", "PREFIX=/usr"])
            base_manifest_paths = {e[0] for e in _parse_manifest(stage_base / MANIFEST_REL)}
            printed_base = set(
                _run(
                    [
                        "make",
                        "--no-print-directory",
                        "-s",
                        "-C",
                        str(REPO_ROOT),
                        "print-install-files",
                        "PREFIX=/usr",
                    ]
                ).stdout.splitlines()
            )
            self.assertEqual(printed_base, base_manifest_paths)

            stage_hws = td_path / "hws"
            _run(
                [
                    "make",
                    "-C",
                    str(REPO_ROOT),
                    "install-hws",
                    f"DESTDIR={stage_hws}",
                    "PREFIX=/usr",
                ]
            )
            hws_manifest_paths = {e[0] for e in _parse_manifest(stage_hws / MANIFEST_REL)}
            printed_hws = set(
                _run(
                    [
                        "make",
                        "--no-print-directory",
                        "-s",
                        "-C",
                        str(REPO_ROOT),
                        "print-install-hws-files",
                        "PREFIX=/usr",
                    ]
                ).stdout.splitlines()
            )
            self.assertEqual(printed_hws, hws_manifest_paths)


if __name__ == "__main__":
    unittest.main()
