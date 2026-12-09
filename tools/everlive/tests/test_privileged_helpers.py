#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-2.0-only
"""Unit tests for P0-5 trusted helper checks and input validation."""

from __future__ import annotations

import json
import os
import shutil
import stat
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from types import SimpleNamespace
from unittest import mock

REPO_ROOT = Path(__file__).resolve().parents[3]
sys.path.insert(0, str(REPO_ROOT / "tools" / "everlive"))

import everlive_viewer as ev  # noqa: E402
import service_manager as sm  # noqa: E402

VFIO_BIND = REPO_ROOT / "packaging" / "libexec" / "everlive-vfio-bind"


class TrustedHelperTests(unittest.TestCase):
    def test_accepts_root_owned_0755_usr_binary(self) -> None:
        st = SimpleNamespace(st_mode=stat.S_IFREG | 0o755, st_uid=0)
        with (
            mock.patch("os.path.islink", return_value=False),
            mock.patch("os.path.realpath", return_value="/usr/local/libexec/vfio_pci_bind.sh"),
            mock.patch("os.lstat", return_value=st),
            mock.patch("os.access", return_value=True),
        ):
            self.assertTrue(ev._trusted_helper("/usr/local/libexec/vfio_pci_bind.sh"))

    def test_rejects_symlinks_writable_nonroot_and_checkout_paths(self) -> None:
        good_st = SimpleNamespace(st_mode=stat.S_IFREG | 0o755, st_uid=0)

        with mock.patch("os.path.islink", return_value=True):
            self.assertFalse(ev._trusted_helper("/usr/local/libexec/vfio_pci_bind.sh"))

        with (
            mock.patch("os.path.islink", return_value=False),
            mock.patch("os.path.realpath", return_value="/home/user/checkout/bind.sh"),
            mock.patch("os.lstat", return_value=good_st),
            mock.patch("os.access", return_value=True),
        ):
            self.assertFalse(ev._trusted_helper("/home/user/checkout/bind.sh"))

        nonroot_st = SimpleNamespace(st_mode=stat.S_IFREG | 0o755, st_uid=1000)
        with (
            mock.patch("os.path.islink", return_value=False),
            mock.patch("os.path.realpath", return_value="/usr/local/libexec/vfio_pci_bind.sh"),
            mock.patch("os.lstat", return_value=nonroot_st),
            mock.patch("os.access", return_value=True),
        ):
            self.assertFalse(ev._trusted_helper("/usr/local/libexec/vfio_pci_bind.sh"))

        writable_st = SimpleNamespace(st_mode=stat.S_IFREG | 0o775, st_uid=0)
        with (
            mock.patch("os.path.islink", return_value=False),
            mock.patch("os.path.realpath", return_value="/usr/local/libexec/vfio_pci_bind.sh"),
            mock.patch("os.lstat", return_value=writable_st),
            mock.patch("os.access", return_value=True),
        ):
            self.assertFalse(ev._trusted_helper("/usr/local/libexec/vfio_pci_bind.sh"))


class BdfValidationTests(unittest.TestCase):
    def test_rejects_hostile_bdfs_before_sysfs(self) -> None:
        hostile = [
            "../../etc",
            "0000:0a:00.0;id",
            "0000:0a:00.8",
            "0000:0A:00.0",
            "0000:0a:00.0\n0000:0b:00.0",
            "0000:0a:00.0 --force",
        ]
        for bdf in hostile:
            with self.subTest(bdf=bdf):
                self.assertIsNone(ev._VALID_BDF_RE.match(bdf))
                res = subprocess.run(
                    ["sh", str(VFIO_BIND), "--card", "gc573", "--status", "--bdf", bdf],
                    capture_output=True,
                    text=True,
                    check=False,
                )
                self.assertNotEqual(res.returncode, 0)
                self.assertIn("invalid PCI BDF", res.stderr)


class V4l2ValidationTests(unittest.TestCase):
    def test_rejects_hostile_v4l2_strings(self) -> None:
        hostile = [
            "/dev/video10;id",
            "/dev/video10 --extra",
            "/dev/null",
            "/tmp/video10",
            "/dev/video1000",
            "../dev/video10",
            "/dev/video10\nFOO=bar",
        ]
        for dev in hostile:
            with self.subTest(dev=dev):
                with self.assertRaises(ValueError):
                    sm.write_service_args(dev)

    def test_rejects_non_char_device_and_symlink_escape(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            reg = Path(td) / "regular"
            reg.write_text("not a char dev", encoding="utf-8")
            with (
                mock.patch("os.path.lexists", return_value=True),
                mock.patch("os.path.realpath", return_value=str(reg)),
            ):
                with self.assertRaises(ValueError):
                    sm.validate_v4l2_device("/dev/video10")


class UnifiedBindHelperTests(unittest.TestCase):
    def _make_fake_sysfs(
        self,
        root: Path,
        bdf: str,
        vendor: str,
        device: str,
        sub_v: str,
        sub_d: str,
        group: str = "25",
        driver: str = "open_gc573",
    ) -> dict:
        sysfs_pci = root / "sys_pci"
        pci_drivers = root / "pci_drivers"
        iommu_groups = root / "iommu_groups"
        dev_vfio = root / "dev_vfio"
        state_dir = root / "state"
        for d in (
            sysfs_pci,
            pci_drivers / driver,
            pci_drivers / "vfio-pci",
            iommu_groups / group / "devices",
            dev_vfio,
            state_dir,
        ):
            d.mkdir(parents=True, exist_ok=True)
        dev = sysfs_pci / bdf
        dev.mkdir()
        (dev / "vendor").write_text(vendor + "\n", encoding="utf-8")
        (dev / "device").write_text(device + "\n", encoding="utf-8")
        (dev / "subsystem_vendor").write_text(sub_v + "\n", encoding="utf-8")
        (dev / "subsystem_device").write_text(sub_d + "\n", encoding="utf-8")
        (dev / "driver_override").write_text("\n", encoding="utf-8")
        (dev / "driver").symlink_to(pci_drivers / driver)
        (dev / "iommu_group").symlink_to(iommu_groups / group)
        (iommu_groups / group / "devices" / bdf).write_text("", encoding="utf-8")
        (dev_vfio / group).write_text("", encoding="utf-8")
        env = os.environ.copy()
        env.update(
            {
                "EVERLIVE_VFIO_SYSFS_PCI": str(sysfs_pci),
                "EVERLIVE_VFIO_PCI_DRIVERS": str(pci_drivers),
                "EVERLIVE_VFIO_IOMMU_GROUPS": str(iommu_groups),
                "EVERLIVE_VFIO_DEV_VFIO": str(dev_vfio),
                "EVERLIVE_VFIO_STATE_DIR": str(state_dir),
            }
        )
        return env

    def test_status_json_identical_schema_across_all_cards(self) -> None:
        cards = [
            ("gc573", "0000:0a:00.0", "0x1461", "0x0054", "0x1461", "0x5730"),
            ("gc570d", "0000:0b:00.0", "0x1461", "0x0054", "0x1461", "0x5700"),
            ("hwsuhd", "0000:0c:00.0", "0x8888", "0x8581", "0x1234", "0x0007"),
        ]
        key_sets = []
        for card, bdf, v, d, sv, sd in cards:
            with self.subTest(card=card), tempfile.TemporaryDirectory() as td:
                env = self._make_fake_sysfs(Path(td), bdf, v, d, sv, sd)
                res = subprocess.run(
                    ["sh", str(VFIO_BIND), "--card", card, "--status", "--json"],
                    env=env,
                    capture_output=True,
                    text=True,
                    check=False,
                )
                self.assertEqual(res.returncode, 0, msg=res.stderr)
                payload = json.loads(res.stdout)
                self.assertTrue(payload["ok"])
                self.assertEqual(payload["card"], card)
                self.assertEqual(payload["bdf"], bdf)
                self.assertEqual(payload["iommu_group"], "25")
                self.assertEqual(payload["expected_driver"], "vfio-pci")
                key_sets.append(set(payload.keys()))
        self.assertEqual(key_sets[0], key_sets[1])
        self.assertEqual(key_sets[1], key_sets[2])

    def test_dry_run_bind_and_unbind_do_not_modify_sysfs(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            env = self._make_fake_sysfs(
                root, "0000:0a:00.0", "0x1461", "0x0054", "0x1461", "0x5730"
            )
            for action in ("--bind", "--unbind"):
                res = subprocess.run(
                    ["sh", str(VFIO_BIND), "--card", "gc573", action, "--dry-run", "--json"],
                    env=env,
                    capture_output=True,
                    text=True,
                    check=False,
                )
                self.assertEqual(res.returncode, 0, msg=res.stderr)
                payload = json.loads(res.stdout)
                self.assertTrue(payload["ok"])
                self.assertTrue(payload["dry_run"])
                self.assertEqual(
                    (root / "sys_pci" / "0000:0a:00.0" / "driver_override").read_text(
                        encoding="utf-8"
                    ),
                    "\n",
                )

    def test_missing_device_and_non_root_exit_codes(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            env = self._make_fake_sysfs(
                root, "0000:0a:00.0", "0x1461", "0x0054", "0x1461", "0x5730"
            )
            missing = subprocess.run(
                ["sh", str(VFIO_BIND), "--card", "gc570d", "--status", "--json"],
                env=env,
                capture_output=True,
                text=True,
                check=False,
            )
            self.assertEqual(missing.returncode, 2)
            self.assertFalse(json.loads(missing.stdout)["ok"])
            if os.geteuid() != 0:
                nonroot = subprocess.run(
                    ["sh", str(VFIO_BIND), "--card", "gc573", "--bind", "--json"],
                    env=env,
                    capture_output=True,
                    text=True,
                    check=False,
                )
                self.assertEqual(nonroot.returncode, 5)
                self.assertFalse(json.loads(nonroot.stdout)["ok"])

    def test_legacy_shims_print_deprecation_warning(self) -> None:
        shims = [
            (
                REPO_ROOT / "tools" / "opengc573-userd" / "vfio_pci_bind.sh",
                "gc573",
                "0x1461",
                "0x0054",
                "0x1461",
                "0x5730",
            ),
            (
                REPO_ROOT / "tools" / "opengc570d-userd" / "gc570d-vfio-bind.sh",
                "gc570d",
                "0x1461",
                "0x0054",
                "0x1461",
                "0x5700",
            ),
            (
                REPO_ROOT / "tools" / "openhws-userd" / "hws-vfio-bind.sh",
                "hwsuhd",
                "0x8888",
                "0x8581",
                "0x1234",
                "0x0007",
            ),
        ]
        for shim, card, v, d, sv, sd in shims:
            with self.subTest(shim=shim.name), tempfile.TemporaryDirectory() as td:
                env = self._make_fake_sysfs(Path(td), "0000:0a:00.0", v, d, sv, sd)
                res = subprocess.run(
                    ["sh", str(shim), "--status", "--json"],
                    env=env,
                    capture_output=True,
                    text=True,
                    check=False,
                )
                self.assertEqual(res.returncode, 0, msg=res.stderr)
                self.assertIn("deprecated", res.stderr)
                self.assertEqual(json.loads(res.stdout)["card"], card)


class SetcapHelperTests(unittest.TestCase):
    def test_help_and_no_args_missing_binaries(self) -> None:
        setcap = REPO_ROOT / "packaging" / "libexec" / "everlive-setcap"
        help_res = subprocess.run(
            ["sh", str(setcap), "--help"],
            capture_output=True,
            text=True,
            check=False,
        )
        self.assertEqual(help_res.returncode, 0)
        self.assertIn("Usage:", help_res.stdout)

        with tempfile.TemporaryDirectory() as td:
            env = os.environ.copy()
            env["EVERLIVE_SETCAP_PATHS"] = str(Path(td) / "nonexistent_streamer")
            if shutil.which("setcap"):
                res = subprocess.run(
                    ["sh", str(setcap)],
                    env=env,
                    capture_output=True,
                    text=True,
                    check=False,
                )
                self.assertNotEqual(res.returncode, 0)
                self.assertIn("no installed EverLive binaries found", res.stderr)


if __name__ == "__main__":
    unittest.main()
