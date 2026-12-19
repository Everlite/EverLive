#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-2.0-only
"""Verify card manifests, generated outputs, C-Python parity, and discovery."""

from __future__ import annotations

import json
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
        socket_templates = set()
        shms = set()
        shm_templates = set()
        audio_nodes = set()
        for path in files:
            data = json.loads(path.read_text(encoding="utf-8"))
            self.assertNotIn(data["slug"], slugs)
            self.assertNotIn(data["socket"], sockets)
            self.assertIn("{bdf}", data["socket_template"])
            self.assertNotIn(data["socket_template"], socket_templates)
            slugs.add(data["slug"])
            sockets.add(data["socket"])
            socket_templates.add(data["socket_template"])
            if data["shm_name"]:
                self.assertNotIn(data["shm_name"], shms)
                self.assertNotIn(data["shm_template"], shm_templates)
                self.assertIn("{bdf}", data["shm_template"])
                shms.add(data["shm_name"])
                shm_templates.add(data["shm_template"])
            for node in data.get("audio_nodes", ()):
                self.assertNotIn(node, audio_nodes)
                audio_nodes.add(node)

    def test_c_header_and_python_data_agree(self):
        header = (REPO_ROOT / "tools" / "libeverlive-core" / "everlive_card_registry.h").read_text(
            encoding="utf-8"
        )
        c_slugs = set(re.findall(r'\.model_slug\s*=\s*"([^"]+)"', header))
        py_slugs = {m["slug"] for m in card_profile_data.CARD_MANIFESTS}
        self.assertEqual(c_slugs, py_slugs)
        self.assertEqual(set(card_profile._STATIC_PROFILES.keys()), py_slugs)

        for m in card_profile_data.CARD_MANIFESTS:
            self.assertIn(f'.socket_template = "{m["socket_template"]}"', header)
            self.assertIn(f'.shm_template = "{m["shm_template"]}"', header)
            self.assertIn(f'.audio_tap_template = "{m["audio_tap_template"]}"', header)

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

    def test_shell_helper_and_python_naming_agree(self):
        card_env = REPO_ROOT / "packaging" / "libexec" / "everlive-card-env"
        script = (
            f'. "{card_env}"\n'
            'everlive_pci_slug "0000:85:00.0"\n'
            'everlive_card_socket_name gc573 "0000:85:00.0"\n'
            'everlive_card_shm_name gc573 "0000:85:00.0"\n'
            'everlive_card_audio_tap_name hwsuhd "0000:84:00.0"\n'
            'everlive_card_audio_node_name gc570d 0 "0000:03:00.0"\n'
            'everlive_card_audio_node_name gc570d 1 "0000:03:00.0"\n'
        )
        res = subprocess.run(  # nosec B603
            ["bash", "-c", script],
            capture_output=True,
            text=True,
            check=True,
        )
        lines = res.stdout.strip().splitlines()
        self.assertEqual(
            lines,
            [
                card_profile.pci_slug("0000:85:00.0"),
                card_profile.card_socket_name("gc573", "0000:85:00.0"),
                card_profile.card_shm_name("gc573", "0000:85:00.0"),
                card_profile.card_audio_tap_name("hwsuhd", "0000:84:00.0"),
                *card_profile.card_audio_nodes("gc570d", "0000:03:00.0"),
            ],
        )

    def test_load_manifests_rejects_invalid_or_duplicate_templates(self):
        sys.path.insert(0, str(REPO_ROOT / "tools" / "cards"))
        import gen as cards_gen  # noqa: E402

        base = json.loads((REPO_ROOT / "data" / "cards" / "gc573.json").read_text(encoding="utf-8"))
        with tempfile.TemporaryDirectory() as tmp:
            bad = dict(base)
            bad["shm_template"] = "/gc573_missing_bdf_v4l2_shm"
            (Path(tmp) / "gc573.json").write_text(json.dumps(bad), encoding="utf-8")
            with self.assertRaises(ValueError):
                cards_gen.load_manifests(Path(tmp))

        with tempfile.TemporaryDirectory() as tmp:
            a = dict(base)
            b = dict(base)
            b["slug"] = "gc573b"
            b["socket"] = "everlive-b.sock"
            b["shm_name"] = "/gc573b_v4l2_shm"
            b["shm_template"] = "/gc573b-{bdf}_v4l2_shm"
            b["preload_nodes"] = ["/dev/video62"]
            # Duplicate socket_template across two cards must fail.
            (Path(tmp) / "a.json").write_text(json.dumps(a), encoding="utf-8")
            (Path(tmp) / "b.json").write_text(json.dumps(b), encoding="utf-8")
            with self.assertRaises(ValueError):
                cards_gen.load_manifests(Path(tmp))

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
            mock.patch.object(card_profile.shutil, "which", return_value="/usr/bin/everlive-ctl"),
            mock.patch.object(card_profile.subprocess, "run", return_value=fake_proc) as run_mock,
        ):
            first = card_profile.detect_capture_cards()
            second = card_profile.detect_capture_cards()
            self.assertEqual(len(first), 1)
            self.assertEqual(first[0]["model"], "gc573")
            self.assertEqual(second, first)
            self.assertEqual(run_mock.call_count, 1)


if __name__ == "__main__":
    unittest.main()
