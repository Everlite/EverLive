#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-2.0-only
"""Verify card manifests, generated outputs, C-Python parity, and discovery."""

from __future__ import annotations

import json
import os
import re
import subprocess  # nosec B404
import sys
import tempfile
import unittest
import warnings
from pathlib import Path
from unittest import mock

EVERLIVE_DIR = Path(__file__).resolve().parent.parent
REPO_ROOT = EVERLIVE_DIR.parent.parent
sys.path.insert(0, str(EVERLIVE_DIR))

import card_profile  # noqa: E402
import card_profile_data  # noqa: E402


class CardManifestTests(unittest.TestCase):
    def tearDown(self):
        card_profile.clear_detect_cache()

    def test_generated_files_are_fresh(self):
        res = subprocess.run(  # nosec B603
            [sys.executable, str(REPO_ROOT / "tools" / "cards" / "gen.py"), "--check"],
            capture_output=True,
            text=True,
            check=False,
        )
        self.assertEqual(
            res.returncode,
            0,
            f"tools/cards/gen.py --check failed:\n{res.stdout}\n{res.stderr}",
        )

    def test_manifests_have_unique_slugs_and_sockets(self):
        files = sorted((REPO_ROOT / "data" / "cards").glob("*.json"))
        self.assertGreaterEqual(len(files), 4)
        slugs = set()
        sockets = set()
        for path in files:
            data = json.loads(path.read_text(encoding="utf-8"))
            self.assertNotIn(data["slug"], slugs)
            self.assertNotIn(data["socket"], sockets)
            slugs.add(data["slug"])
            sockets.add(data["socket"])

    def test_c_header_and_python_data_agree(self):
        header = (
            REPO_ROOT / "tools" / "libeverlive-core" / "everlive_card_registry.h"
        ).read_text(encoding="utf-8")
        c_slugs = set(re.findall(r'\.model_slug\s*=\s*"([^"]+)"', header))
        py_slugs = {m["slug"] for m in card_profile_data.CARD_MANIFESTS}
        self.assertEqual(c_slugs, py_slugs)
        self.assertEqual(set(card_profile._STATIC_PROFILES.keys()), py_slugs)

        c_entries = re.findall(
            r"\.vendor_id\s*=\s*(0x[0-9a-fA-F]+),\s*\\\s*"
            r"\.device_id\s*=\s*(0x[0-9a-fA-F]+),\s*\\\s*"
            r"\.subsystem_id\s*=\s*(0x[0-9a-fA-F]+|0),\s*\\\s*"
            r'\.model_slug\s*=\s*"([^"]+)"',
            header,
        )
        py_entries = set()
        for m in card_profile_data.CARD_MANIFESTS:
            for pm in m.get("pci_matches", ()):
                py_entries.add(
                    (
                        pm["vendor"].lower(),
                        pm["device"].lower(),
                        pm["subsystem"].lower(),
                        m["slug"],
                    )
                )
            for um in m.get("usb_matches", ()):
                py_entries.add(
                    (
                        um["vendor"].lower(),
                        um["product"].lower(),
                        "0x0000",
                        m["slug"],
                    )
                )
        normalized_c = {
            (
                v.lower(),
                d.lower(),
                "0x0000" if s == "0" else s.lower(),
                slug,
            )
            for v, d, s, slug in c_entries
        }
        self.assertEqual(normalized_c, py_entries)

    def test_unknown_subsystem_never_maps_to_specific_model(self):
        with tempfile.TemporaryDirectory() as tmp:
            hws_bad = Path(tmp) / "hws_bad"
            hws_bad.mkdir()
            (hws_bad / "vendor").write_text("0x8888\n")
            (hws_bad / "device").write_text("0x8581\n")
            (hws_bad / "subsystem_device").write_text("0x9999\n")
            self.assertIsNone(card_profile.identify_pci_card(str(hws_bad)))

            hws_missing = Path(tmp) / "hws_missing"
            hws_missing.mkdir()
            (hws_missing / "vendor").write_text("0x8888\n")
            (hws_missing / "device").write_text("0x8581\n")
            self.assertIsNone(card_profile.identify_pci_card(str(hws_missing)))

            avm_missing = Path(tmp) / "avm_missing"
            avm_missing.mkdir()
            (avm_missing / "vendor").write_text("0x1461\n")
            (avm_missing / "device").write_text("0x0054\n")
            self.assertIsNone(card_profile.identify_pci_card(str(avm_missing)))

    def test_detect_capture_cards_caches_and_warns_when_cli_missing(self):
        card_profile.clear_detect_cache()
        with mock.patch.object(card_profile.shutil, "which", return_value=None):
            with warnings.catch_warnings(record=True) as caught:
                warnings.simplefilter("always")
                cards = card_profile.detect_capture_cards()
            self.assertEqual(cards, [])
            self.assertTrue(
                any("everlive-ctl" in str(w.message) for w in caught),
                "Expected loud warning when everlive-ctl is missing",
            )

        fake_stdout = json.dumps(
            {
                "cards": [
                    {
                        "bus": "pci",
                        "model": "gc573",
                        "pci": "0000:08:00.0",
                        "capabilities": ["video", "audio", "4k60"],
                    }
                ]
            }
        )
        fake_proc = mock.Mock(returncode=0, stdout=fake_stdout)
        with (
            mock.patch.object(
                card_profile.shutil, "which", return_value="/usr/bin/everlive-ctl"
            ),
            mock.patch.object(
                card_profile.subprocess, "run", return_value=fake_proc
            ) as run_mock,
        ):
            first = card_profile.detect_capture_cards()
            second = card_profile.detect_capture_cards()
            self.assertEqual(len(first), 1)
            self.assertEqual(first[0]["model"], "gc573")
            self.assertEqual(second, first)
            self.assertEqual(run_mock.call_count, 1)


if __name__ == "__main__":
    unittest.main()
