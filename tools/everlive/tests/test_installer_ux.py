#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-2.0-only
"""Tests for P5-3 installer UX, safety, preflight detection, dry-run, and exit codes."""

from __future__ import annotations

import os
import re
import signal
import subprocess
import tempfile
import unittest
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parents[3]
INSTALL_SH = REPO_ROOT / "install.sh"
UNINSTALL_SH = REPO_ROOT / "uninstall.sh"
MANIFEST_SH = REPO_ROOT / "packaging" / "install-manifest.sh"


def _run_install(
    args: list[str],
    *,
    env: dict[str, str] | None = None,
) -> subprocess.CompletedProcess[str]:
    merged = os.environ.copy()
    merged.setdefault("NO_COLOR", "1")
    if env:
        merged.update(env)
    return subprocess.run(
        ["bash", str(INSTALL_SH), *args],
        cwd=REPO_ROOT,
        env=merged,
        capture_output=True,
        text=True,
        check=False,
    )


def _extract_func(script_path: Path, name: str) -> str:
    text = script_path.read_text(encoding="utf-8")
    m = re.search(rf"(^{re.escape(name)}\(\)\s*\{{.*?^\}})", text, re.MULTILINE | re.DOTALL)
    if not m:
        raise AssertionError(f"Could not locate {name}() in {script_path.name}")
    return m.group(1)


class TestInstallerUX(unittest.TestCase):
    def test_shell_syntax_valid(self) -> None:
        for script in (INSTALL_SH, UNINSTALL_SH, MANIFEST_SH):
            proc = subprocess.run(
                ["bash", "-n", str(script)],
                capture_output=True,
                text=True,
                check=False,
            )
            self.assertEqual(proc.returncode, 0, proc.stderr)

    def test_strict_mode_trap_and_english_only(self) -> None:
        install_text = INSTALL_SH.read_text(encoding="utf-8")
        uninstall_text = UNINSTALL_SH.read_text(encoding="utf-8")
        self.assertIn("set -euo pipefail", install_text)
        self.assertIn("trap cleanup EXIT", install_text)
        self.assertIn("set -euo pipefail", uninstall_text)

        german_markers = (
            "Unbekannte Option",
            "Prüfe ",
            "Deinstalliere",
            "Behalte paketverwaltete",
            "Bitte mit sudo",
            "Ziel-Benutzer",
            "erfolgreich installiert",
        )
        for marker in german_markers:
            self.assertNotIn(marker, install_text)
            self.assertNotIn(marker, uninstall_text)

    def test_help_and_usage_exit_codes(self) -> None:
        help_proc = _run_install(["--help"])
        self.assertEqual(help_proc.returncode, 0)
        for flag in (
            "--dry-run",
            "--non-interactive",
            "--quiet",
            "--verbose",
            "--no-deps",
            "--prefix",
            "--with-hws",
            "--with-preload",
            "--no-lsfg",
        ):
            self.assertIn(flag, help_proc.stdout)
        self.assertIn("3  Installation succeeded", help_proc.stdout)

        bad_opt = _run_install(["--definitely-not-a-flag"])
        self.assertEqual(bad_opt.returncode, 2)
        self.assertIn("[everlive] ERROR: Unknown option:", bad_opt.stderr)

        bad_prefix = _run_install(["--prefix", "relative/path"])
        self.assertEqual(bad_prefix.returncode, 2)
        self.assertIn("[everlive] ERROR: --prefix must be an absolute path", bad_prefix.stderr)

        missing_prefix = _run_install(["--prefix"])
        self.assertEqual(missing_prefix.returncode, 2)
        self.assertIn(
            "[everlive] ERROR: --prefix requires a directory argument", missing_prefix.stderr
        )

    def test_flag_order_independence(self) -> None:
        base_env = {"EVERLIVE_TARGET_USER": "root", "EVERLIVE_TARGET_HOME": "/root"}
        p1 = _run_install(
            ["--dry-run", "--non-interactive", "--with-preload", "--no-deps", "--no-loopback"],
            env=base_env,
        )
        p2 = _run_install(
            ["--with-preload", "--non-interactive", "--dry-run", "--no-deps", "--no-loopback"],
            env=base_env,
        )
        self.assertEqual(p1.returncode, 0, p1.stderr)
        self.assertEqual(p2.returncode, 0, p2.stderr)
        self.assertNotIn("LD_PRELOAD app launchers skipped.", p1.stdout)
        self.assertNotIn("LD_PRELOAD app launchers skipped.", p2.stdout)

    def test_dry_run_lists_every_install_path_without_touching_disk(self) -> None:
        expected = subprocess.run(
            [
                "make",
                "--no-print-directory",
                "-s",
                "-C",
                str(REPO_ROOT),
                "print-install-files",
                "PREFIX=/usr",
            ],
            capture_output=True,
            text=True,
            check=True,
        ).stdout.splitlines()
        expected_hws = subprocess.run(
            [
                "make",
                "--no-print-directory",
                "-s",
                "-C",
                str(REPO_ROOT),
                "print-install-hws-files",
                "PREFIX=/usr",
            ],
            capture_output=True,
            text=True,
            check=True,
        ).stdout.splitlines()

        with tempfile.TemporaryDirectory() as td:
            td_path = Path(td)
            stage = td_path / "stage"
            stage.mkdir()
            fake_home = td_path / "home"
            shadow = (
                fake_home / ".local" / "share" / "applications" / "everlive-experimental.desktop"
            )
            shadow.parent.mkdir(parents=True)
            shadow.write_text("[Desktop Entry]\n", encoding="utf-8")

            proc = _run_install(
                [
                    "--dry-run",
                    "--non-interactive",
                    "--no-deps",
                    "--no-loopback",
                    "--no-lsfg",
                    "--with-hws",
                    "--prefix=/usr",
                ],
                env={
                    "DESTDIR": str(stage),
                    "EVERLIVE_TARGET_USER": "root",
                    "EVERLIVE_TARGET_HOME": str(fake_home),
                },
            )
            self.assertEqual(proc.returncode, 0, proc.stderr)
            self.assertEqual(list(stage.iterdir()), [])
            for path in set(expected) | set(expected_hws):
                self.assertIn(f"[everlive] DRY-RUN: [install] {stage}{path}", proc.stdout)

            # Live dry-run (empty DESTDIR) also reports stale shadow removal and preload paths.
            apps_dir = fake_home / ".local" / "share" / "applications"
            (apps_dir / "obs.desktop").write_text(
                "[Desktop Entry]\nType=Application\nName=OBS Studio\nExec=obs\n",
                encoding="utf-8",
            )
            live_dry = _run_install(
                [
                    "--dry-run",
                    "--non-interactive",
                    "--no-deps",
                    "--no-loopback",
                    "--no-lsfg",
                    "--with-preload",
                    "--prefix=/usr",
                ],
                env={
                    "HOME": str(fake_home),
                    "EVERLIVE_TARGET_USER": os.environ.get("USER", "root"),
                    "EVERLIVE_TARGET_HOME": str(fake_home),
                    "XDG_DATA_HOME": str(fake_home / ".local" / "share"),
                },
            )
            self.assertEqual(live_dry.returncode, 0, live_dry.stderr)
            self.assertIn(f"[everlive] DRY-RUN: [remove] {shadow}", live_dry.stdout)
            self.assertTrue(shadow.is_file())

    def test_quiet_and_verbose_output(self) -> None:
        quiet = _run_install(
            [
                "--dry-run",
                "--quiet",
                "--non-interactive",
                "--no-deps",
                "--no-loopback",
                "--no-lsfg",
            ],
            env={"EVERLIVE_TARGET_USER": "root", "EVERLIVE_TARGET_HOME": "/root"},
        )
        self.assertEqual(quiet.returncode, 0, quiet.stderr)
        self.assertNotIn("Preflight host checks:", quiet.stdout)
        self.assertIn("[everlive] DRY-RUN:", quiet.stdout)

        verbose = _run_install(
            [
                "--dry-run",
                "--verbose",
                "--non-interactive",
                "--no-deps",
                "--no-loopback",
                "--no-lsfg",
            ],
            env={"EVERLIVE_TARGET_USER": "root", "EVERLIVE_TARGET_HOME": "/root"},
        )
        self.assertEqual(verbose.returncode, 0, verbose.stderr)
        self.assertIn("[everlive] DEBUG:", verbose.stdout)
        for line in verbose.stdout.splitlines():
            if line.strip():
                self.assertTrue(
                    line.startswith("[everlive]"),
                    f"Missing [everlive] prefix: {line!r}",
                )

    def test_preflight_detection_mocked_host(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            td_path = Path(td)
            pwned_marker = td_path / "pwned"
            os_rel = td_path / "os-release"
            os_rel.write_text(
                f'PRETTY_NAME="TestOS $(touch {pwned_marker})"\nID=testos\n',
                encoding="utf-8",
            )

            sys_root = td_path / "sys"
            (sys_root / "firmware" / "efi" / "efivars").mkdir(parents=True)
            (
                sys_root
                / "firmware"
                / "efi"
                / "efivars"
                / "SecureBoot-8be4df61-93ca-11d2-aa0d-00e098032b8c"
            ).write_bytes(b"\x06\x00\x00\x00\x01")
            (sys_root / "kernel" / "iommu_groups" / "1").mkdir(parents=True)
            (sys_root / "kernel" / "iommu_groups" / "2").mkdir(parents=True)
            (sys_root / "class" / "video4linux" / "video10").mkdir(parents=True)
            (sys_root / "class" / "video4linux" / "video10" / "name").write_text(
                "Integrated Webcam\n", encoding="utf-8"
            )

            dev_root = td_path / "dev"
            dev_root.mkdir()
            (dev_root / "video10").write_text("", encoding="utf-8")

            etc_root = td_path / "etc"
            (etc_root / "udev" / "rules.d").mkdir(parents=True)
            (etc_root / "udev" / "rules.d" / "70-everlive.rules").write_text(
                "# stale\n", encoding="utf-8"
            )

            mock_bin = td_path / "bin"
            mock_bin.mkdir()
            fake_dnf = mock_bin / "dnf"
            fake_dnf.write_text("#!/bin/sh\nexit 0\n", encoding="utf-8")
            fake_dnf.chmod(0o755)

            # Restrict PATH to exclude host pacman/apt-get/dnf so mock dnf wins.
            env = {
                "PATH": f"{mock_bin}:/usr/bin:/bin",
                "EVERLIVE_OS_RELEASE": str(os_rel),
                "EVERLIVE_SYS_ROOT": str(sys_root),
                "EVERLIVE_DEV_ROOT": str(dev_root),
                "EVERLIVE_ETC_ROOT": str(etc_root),
                "EVERLIVE_TARGET_USER": "root",
                "EVERLIVE_TARGET_HOME": str(td_path / "home"),
            }
            proc = _run_install(
                ["--dry-run", "--non-interactive", "--no-deps", "--no-lsfg"],
                env=env,
            )
            self.assertEqual(proc.returncode, 0, proc.stderr)
            self.assertFalse(pwned_marker.exists(), "os-release must not be evaluated as shell")
            self.assertIn("Distro          : TestOS", proc.stdout)
            self.assertIn("Secure Boot     : enabled", proc.stdout)
            self.assertIn("IOMMU           : enabled (2 groups)", proc.stdout)
            self.assertIn("User groups     : root (privileged)", proc.stdout)
            self.assertIn("Stale install   : 1 item(s) detected", proc.stdout)
            self.assertIn("Conflicting /dev/videoNN detected: /dev/video10", proc.stderr)
            self.assertIn("Secure Boot is enabled: v4l2loopback DKMS", proc.stderr)

            # Now simulate EverLive's own /dev/video10 node -> no conflict.
            (sys_root / "class" / "video4linux" / "video10" / "name").write_text(
                "EverLive Capture\n", encoding="utf-8"
            )
            proc_ok = _run_install(
                ["--dry-run", "--non-interactive", "--no-deps", "--no-lsfg"],
                env=env,
            )
            self.assertEqual(proc_ok.returncode, 0, proc_ok.stderr)
            self.assertNotIn("Conflicting /dev/videoNN", proc_ok.stderr)
            self.assertIn("Video nodes     : /dev/video10 (EverLive Capture)", proc_ok.stdout)

    def test_finalize_reboot_status_conditions(self) -> None:
        finalize_src = _extract_func(INSTALL_SH, "finalize_reboot_status")

        def run_case(
            reasons: list[str], need_reboot: int, need_logout: int
        ) -> subprocess.CompletedProcess[str]:
            reasons_lit = " ".join(f'"{r}"' for r in reasons)
            script = (
                "#!/usr/bin/env bash\n"
                "set -euo pipefail\n"
                "EXIT_OK=0\nEXIT_REBOOT_REQUIRED=3\nLOG_LEVEL=1\n"
                "GREEN='' BLUE='' YELLOW='' RED='' NC=''\n"
                "log_info() { printf '[everlive] %s\\n' \"$*\"; }\n"
                "log_warn() { printf '[everlive] WARN: %s\\n' \"$*\" >&2; }\n"
                f"REBOOT_REASONS=({reasons_lit})\n"
                f"NEED_REBOOT={need_reboot}\n"
                f"NEED_LOGOUT={need_logout}\n"
                f"{finalize_src}\n"
                "finalize_reboot_status\n"
            )
            return subprocess.run(
                ["bash", "-c", script], capture_output=True, text=True, check=False
            )

        ok_res = run_case([], 0, 0)
        self.assertEqual(ok_res.returncode, 0)
        self.assertEqual(ok_res.stderr, "")

        grp_res = run_case(["groups: added alice to video,audio"], 0, 1)
        self.assertEqual(grp_res.returncode, 3)
        self.assertIn("Log out and back in", grp_res.stderr)
        self.assertNotIn("Reboot required", grp_res.stderr)

        mod_res = run_case(["module: legacy open_gc573 kernel module is still loaded"], 1, 0)
        self.assertEqual(mod_res.returncode, 3)
        self.assertIn("Reboot required", mod_res.stderr)
        self.assertIn("module:", mod_res.stderr)

        udev_res = run_case(["udev: udev rules updated but live reload failed"], 1, 0)
        self.assertEqual(udev_res.returncode, 3)
        self.assertIn("Reboot required", udev_res.stderr)
        self.assertIn("udev:", udev_res.stderr)

    def test_cleanup_trap_removes_registered_paths_on_exit_and_term(self) -> None:
        reg_src = _extract_func(INSTALL_SH, "register_cleanup")
        cln_src = _extract_func(INSTALL_SH, "cleanup")

        with tempfile.TemporaryDirectory() as td:
            victim = Path(td) / "victim_dir"
            victim.mkdir()
            (victim / "file").write_text("x", encoding="utf-8")

            script = (
                "#!/usr/bin/env bash\n"
                "set -euo pipefail\n"
                "declare -a CLEANUP_PATHS=()\n"
                f"{reg_src}\n"
                f"{cln_src}\n"
                "trap cleanup EXIT\n"
                "trap 'exit 143' TERM\n"
                f"register_cleanup '{victim}'\n"
                "exit 0\n"
            )
            res = subprocess.run(
                ["bash", "-c", script], capture_output=True, text=True, check=False
            )
            self.assertEqual(res.returncode, 0)
            self.assertFalse(victim.exists())

            victim2 = Path(td) / "victim_term"
            victim2.mkdir()
            ready = Path(td) / "ready"
            script_term = (
                "#!/usr/bin/env bash\n"
                "set -euo pipefail\n"
                "declare -a CLEANUP_PATHS=()\n"
                f"{reg_src}\n"
                f"{cln_src}\n"
                "trap cleanup EXIT\n"
                "trap 'exit 143' TERM\n"
                f"register_cleanup '{victim2}'\n"
                f"touch '{ready}'\n"
                "while true; do sleep 0.05; done\n"
            )
            proc = subprocess.Popen(["bash", "-c", script_term])
            try:
                while not ready.exists():
                    pass
                proc.send_signal(signal.SIGTERM)
                rc = proc.wait(timeout=5)
                self.assertEqual(rc, 143)
                self.assertFalse(victim2.exists())
            finally:
                if proc.poll() is None:
                    proc.kill()
                    proc.wait(timeout=2)

    def test_uninstall_stops_user_services_and_removes_unit_files(self) -> None:
        run_sys_src = _extract_func(UNINSTALL_SH, "run_systemctl_user")
        stop_svc_src = _extract_func(UNINSTALL_SH, "stop_and_remove_user_services")

        with tempfile.TemporaryDirectory() as td:
            td_path = Path(td)
            fake_home = td_path / "home"
            user_systemd = fake_home / ".config" / "systemd" / "user"
            wants = user_systemd / "default.target.wants"
            dropin = user_systemd / "everlive.service.d"
            wants.mkdir(parents=True)
            dropin.mkdir(parents=True)
            for unit in ("everlive.service", "opengc570d-userd.service", "everlive-userd.service"):
                (user_systemd / unit).write_text("[Unit]\n", encoding="utf-8")
                (wants / unit).symlink_to(user_systemd / unit)
            (dropin / "10-memlock.conf").write_text("[Service]\n", encoding="utf-8")

            mock_bin = td_path / "bin"
            mock_bin.mkdir()
            calls_log = td_path / "systemctl.log"
            mock_systemctl = mock_bin / "systemctl"
            mock_systemctl.write_text(
                f"#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{calls_log}'\nexit 0\n",
                encoding="utf-8",
            )
            mock_systemctl.chmod(0o755)

            script = (
                "#!/usr/bin/env bash\n"
                "set -euo pipefail\n"
                f"PATH='{mock_bin}:/usr/bin:/bin'\n"
                "TARGET_USER=root\n"
                "TARGET_UID=0\n"
                f"TARGET_HOME='{fake_home}'\n"
                f"EVERLIVE_RUNTIME='{td_path}/run'\n"
                f"{run_sys_src}\n"
                f"{stop_svc_src}\n"
                "stop_and_remove_user_services\n"
            )
            res = subprocess.run(
                ["bash", "-c", script], capture_output=True, text=True, check=False
            )
            self.assertEqual(res.returncode, 0, res.stderr)
            logged = calls_log.read_text(encoding="utf-8").splitlines()
            for unit in ("everlive.service", "opengc570d-userd.service", "everlive-userd.service"):
                self.assertIn(f"--user stop {unit}", logged)
                self.assertIn(f"--user disable {unit}", logged)
                self.assertFalse((user_systemd / unit).exists())
                self.assertFalse((wants / unit).exists())
            self.assertFalse((dropin / "10-memlock.conf").exists())

    def test_uninstall_unbinds_only_everlive_vfio_cards(self) -> None:
        unbind_src = _extract_func(UNINSTALL_SH, "unbind_vfio_cards")

        with tempfile.TemporaryDirectory() as td:
            td_path = Path(td)
            sys_root = td_path / "sys"
            pci_dir = sys_root / "bus" / "pci" / "devices"
            vfio_drv = sys_root / "bus" / "pci" / "drivers" / "vfio-pci"
            vfio_drv.mkdir(parents=True)
            state_dir = td_path / "state"
            state_dir.mkdir()
            (state_dir / "marker").write_text("1\n", encoding="utf-8")

            def _add_pci(bdf: str, v: str, d: str, sv: str, sd: str):
                dev = pci_dir / bdf
                dev.mkdir(parents=True)
                (dev / "vendor").write_text(v + "\n", encoding="utf-8")
                (dev / "device").write_text(d + "\n", encoding="utf-8")
                (dev / "subsystem_vendor").write_text(sv + "\n", encoding="utf-8")
                (dev / "subsystem_device").write_text(sd + "\n", encoding="utf-8")
                (dev / "driver_override").write_text("vfio-pci\n", encoding="utf-8")
                (dev / "driver").symlink_to(vfio_drv)

            _add_pci("0000:0a:00.0", "0x1461", "0x0054", "0x1461", "0x5730")
            _add_pci("0000:0b:00.0", "0x1461", "0x0054", "0x1461", "0x5700")
            _add_pci("0000:0c:00.0", "0x8888", "0x8581", "0x1234", "0x0007")
            _add_pci("0000:0d:00.0", "0x10de", "0x2684", "0x10de", "0x0000")  # Unrelated GPU

            calls_log = td_path / "unbind.log"
            mock_helper = td_path / "mock-vfio-bind"
            mock_helper.write_text(
                f"#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{calls_log}'\nexit 0\n",
                encoding="utf-8",
            )
            mock_helper.chmod(0o755)

            script = (
                "#!/usr/bin/env bash\n"
                "set -euo pipefail\n"
                f"export EVERLIVE_SYS_ROOT='{sys_root}'\n"
                f"export EVERLIVE_VFIO_STATE_DIR='{state_dir}'\n"
                f"{unbind_src}\n"
                f"unbind_vfio_cards '{mock_helper}'\n"
            )
            res = subprocess.run(
                ["bash", "-c", script], capture_output=True, text=True, check=False
            )
            self.assertEqual(res.returncode, 0, res.stderr)
            calls = calls_log.read_text(encoding="utf-8").splitlines()
            self.assertEqual(
                calls,
                [
                    "--card gc573 --bdf 0000:0a:00.0 --unbind",
                    "--card gc570d --bdf 0000:0b:00.0 --unbind",
                    "--card hwsuhd --bdf 0000:0c:00.0 --unbind",
                ],
            )
            self.assertFalse(state_dir.exists())

    def test_uninstall_script_and_arch_hooks_cover_usr_lib_and_vfio(self) -> None:
        uninstall_text = UNINSTALL_SH.read_text(encoding="utf-8")
        for expected in (
            "/usr/lib/systemd/user/everlive.service",
            "/usr/lib/udev/rules.d/70-everlive.rules",
            "/usr/share/pipewire/pipewire.conf.d/50-everlive-capture.conf",
            "stop_and_remove_user_services",
            "unbind_vfio_cards",
            "vendor=0x8888",
            "vendor=0x1f33",
        ):
            self.assertIn(expected, uninstall_text)

        for hook in (
            REPO_ROOT / "packaging" / "arch" / "everlive" / "everlive.install",
            REPO_ROOT / "packaging" / "arch" / "everlive-git" / "everlive.install",
        ):
            proc = subprocess.run(
                ["bash", "-n", str(hook)],
                capture_output=True,
                text=True,
                check=False,
            )
            self.assertEqual(proc.returncode, 0, proc.stderr)
            hook_text = hook.read_text(encoding="utf-8")
            self.assertIn("pre_remove()", hook_text)
            self.assertIn("post_remove()", hook_text)
            self.assertIn("everlive-vfio-bind", hook_text)
            self.assertIn("vendor=0x8888", hook_text)
            self.assertIn("vendor=0x1f33", hook_text)

    def test_uninstall_validates_saved_driver_name_before_modprobe(self) -> None:
        unbind_src = _extract_func(UNINSTALL_SH, "unbind_vfio_cards")

        with tempfile.TemporaryDirectory() as td:
            td_path = Path(td)
            sys_root = td_path / "sys"
            pci_dir = sys_root / "bus" / "pci" / "devices"
            vfio_drv = sys_root / "bus" / "pci" / "drivers" / "vfio-pci"
            vfio_drv.mkdir(parents=True)
            state_dir = td_path / "state"
            state_dir.mkdir()

            def _add_pci(bdf: str, saved_driver: str) -> None:
                dev = pci_dir / bdf
                dev.mkdir(parents=True)
                (dev / "vendor").write_text("0x1461\n", encoding="utf-8")
                (dev / "device").write_text("0x0054\n", encoding="utf-8")
                (dev / "subsystem_vendor").write_text("0x1461\n", encoding="utf-8")
                (dev / "subsystem_device").write_text("0x5730\n", encoding="utf-8")
                (dev / "driver_override").write_text("vfio-pci\n", encoding="utf-8")
                (dev / "driver").symlink_to(vfio_drv)
                (state_dir / bdf).write_text(saved_driver + "\n", encoding="utf-8")

            _add_pci("0000:0a:00.0", "good_drv-1")
            _add_pci("0000:0b:00.0", "--remove")
            _add_pci("0000:0c:00.0", "bad;id")

            mock_bin = td_path / "bin"
            mock_bin.mkdir()
            modprobe_log = td_path / "modprobe.log"
            mock_modprobe = mock_bin / "modprobe"
            mock_modprobe.write_text(
                f"#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{modprobe_log}'\nexit 0\n",
                encoding="utf-8",
            )
            mock_modprobe.chmod(0o755)

            script = (
                "#!/usr/bin/env bash\n"
                "set -euo pipefail\n"
                f"PATH='{mock_bin}:/usr/bin:/bin'\n"
                f"export EVERLIVE_SYS_ROOT='{sys_root}'\n"
                f"export EVERLIVE_VFIO_STATE_DIR='{state_dir}'\n"
                f"{unbind_src}\n"
                "unbind_vfio_cards ''\n"
            )
            res = subprocess.run(
                ["bash", "-c", script], capture_output=True, text=True, check=False
            )
            self.assertEqual(res.returncode, 0, res.stderr)
            self.assertEqual(modprobe_log.read_text(encoding="utf-8").splitlines(), ["good_drv-1"])

    def test_everlive_service_duo_input_parses_pretty_and_minified_json(self) -> None:
        service_sh = REPO_ROOT / "tools" / "libeverlive-core" / "everlive-service.sh"
        text = service_sh.read_text(encoding="utf-8")
        match = re.search(r'saved_duo_input="\$\((.+)\)"\s*$', text, re.MULTILINE)
        self.assertIsNotNone(match, "Could not locate saved_duo_input extraction line")
        expr = match.group(1)

        with tempfile.TemporaryDirectory() as td:
            settings = Path(td) / "settings.json"
            cases = [
                ('{\n  "card_pci": "0000:03:00.0",\n  "duo_input": 1\n}\n', "1"),
                ('{"card_pci":"0000:03:00.0","duo_input":1,"volume":100}\n', "1"),
                ('{"duo_input":1}\n', "1"),
                ('{"other_duo_input":1,"duo_input":0}\n', "0"),
                ('{"other_duo_input":1}\n', ""),
            ]
            for payload, expected in cases:
                settings.write_text(payload, encoding="utf-8")
                res = subprocess.run(
                    ["bash", "-c", f'settings_file="{settings}"; printf "%s" "$({expr})"'],
                    capture_output=True,
                    text=True,
                    check=True,
                )
                self.assertEqual(res.stdout, expected, f"Failed for payload: {payload!r}")


if __name__ == "__main__":
    unittest.main()
