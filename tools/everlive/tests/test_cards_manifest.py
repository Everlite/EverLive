#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-2.0-only
"""Freshness and parity tests for data/cards/*.json, tools/cards/gen.py, and C/Python registries."""

from __future__ import annotations

import io
import json
import os
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

REPO_ROOT = Path(__file__).resolve().parents[3]
sys.path.insert(0, str(REPO_ROOT / "tools" / "everlive"))
sys.path.insert(0, str(REPO_ROOT / "tools" / "cards"))

import card_profile  # noqa: E402
import gen as cards_gen  # noqa: E402


class CardManifestTests(unittest.TestCase):
    def test_generated_artifacts_are_up_to_date(self) -> None:
        outputs = cards_gen.generate_outputs(REPO_ROOT)
        for path, expected in outputs.items():
            with self.subTest(path=str(path.relative_to(REPO_ROOT))):
                self.assertTrue(path.exists(), f"Missing generated file: {path}")
                self.assertEqual(
                    path.read_text(encoding="utf-8"),
                    expected,
                    f"{path.relative_to(REPO_ROOT)} is stale; run python3 tools/cards/gen.py",
                )

    def test_manifests_have_unique_slugs_and_sockets(self) -> None:
        manifests = cards_gen.load_manifests(REPO_ROOT / "data" / "cards")
        slugs = [m["slug"] for m in manifests]
        sockets = [m["socket"] for m in manifests]
        self.assertEqual(len(slugs), len(set(slugs)))
        self.assertEqual(len(sockets), len(set(sockets)))
        self.assertEqual(set(slugs), {"gc573", "gc570d", "hwsuhd", "gc553g2"})

    def test_unknown_subsystem_never_maps_to_specific_model(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            for name, vendor, device in (
                ("0000:0a:00.0", "0x1461", "0x0054"),
                ("0000:0b:00.0", "0x8888", "0x8581"),
            ):
                dev = root / name
                dev.mkdir()
                (dev / "vendor").write_text(vendor + "\n", encoding="utf-8")
                (dev / "device").write_text(device + "\n", encoding="utf-8")
                self.assertIsNone(card_profile.identify_pci_card(str(dev)))

    def test_everlive_ctl_detect_json_reports_all_four_models(self) -> None:
        ctl = REPO_ROOT / "tools" / "libeverlive-core" / "everlive-ctl"
        if not ctl.exists():
            subprocess.run(
                ["make", "-C", str(REPO_ROOT / "tools" / "libeverlive-core"), "everlive-ctl"],
                check=True,
                capture_output=True,
            )
        self.assertTrue(ctl.exists(), "everlive-ctl build failed")
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            pci = root / "pci"
            usb = root / "usb"
            pci.mkdir()
            usb.mkdir()

            for bdf, v, d, s in (
                ("0000:01:00.0", "0x1461", "0x0054", "0x5730"),
                ("0000:02:00.0", "0x1461", "0x0054", "0x5700"),
                ("0000:03:00.0", "0x8888", "0x8581", "0x0007"),
            ):
                dev = pci / bdf
                dev.mkdir()
                (dev / "vendor").write_text(v + "\n", encoding="utf-8")
                (dev / "device").write_text(d + "\n", encoding="utf-8")
                (dev / "subsystem_device").write_text(s + "\n", encoding="utf-8")

            usb_dev = usb / "1-1"
            usb_dev.mkdir()
            (usb_dev / "idVendor").write_text("07ca\n", encoding="utf-8")
            (usb_dev / "idProduct").write_text("2553\n", encoding="utf-8")

            env = os.environ.copy()
            env["EVERLIVE_SYSFS_PCI"] = str(pci)
            env["EVERLIVE_SYSFS_USB"] = str(usb)
            res = subprocess.run(
                [str(ctl), "detect", "--json"],
                env=env,
                capture_output=True,
                text=True,
                check=False,
            )
            self.assertEqual(res.returncode, 0, msg=res.stderr)
            payload = json.loads(res.stdout)
            models = {c["model"]: c for c in payload["cards"]}
            self.assertEqual(set(models.keys()), {"gc573", "gc570d", "hwsuhd", "gc553g2"})
            for slug, entry in models.items():
                py_prof = card_profile._STATIC_PROFILES[slug]
                self.assertEqual(set(entry["capabilities"]), set(py_prof.capabilities))
                self.assertEqual(entry["input_ports"], py_prof.input_count)

    def test_detect_capture_cards_warns_loudly_when_cli_missing(self) -> None:
        card_profile._DETECT_CACHE = None
        card_profile._CLI_WARNED = False
        stderr = io.StringIO()
        with (
            mock.patch("shutil.which", return_value=None),
            mock.patch("sys.stderr", stderr),
        ):
            cards = card_profile.detect_capture_cards(use_cache=False)
        self.assertEqual(cards, [])
        self.assertIn("WARNING: everlive-ctl detect --json unavailable", stderr.getvalue())


if __name__ == "__main__":
    unittest.main()
