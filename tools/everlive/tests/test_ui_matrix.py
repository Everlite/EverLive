# SPDX-License-Identifier: GPL-2.0-only
"""UI capability matrix, node allocation, and shortcut-table tests (#122)."""

from __future__ import annotations

import ast
import re
import sys
import unittest
from pathlib import Path

TOOLS_EVERLIVE = Path(__file__).resolve().parents[1]
REPO_ROOT = TOOLS_EVERLIVE.parents[1]
if str(TOOLS_EVERLIVE) not in sys.path:
    sys.path.insert(0, str(TOOLS_EVERLIVE))

import card_profile  # noqa: E402
import card_profile_data  # noqa: E402
import everlive_viewer  # noqa: E402


EXPECTED_CONTROLS = {
    "gc570d": {"edid", "edid_policy", "dual_input", "framegen", "rgb_led", "v4l2_loopback"},
    "gc573": {
        "edid",
        "edid_presets",
        "hdr",
        "framegen",
        "rgb_led",
        "bitstream_audio",
        "service_audio_tap",
        "v4l2_loopback",
    },
    "hwsuhd": {"v4l2_loopback"},
    "gc553g2": {"edid", "edid_presets", "hdr", "rgb_led"},
}

ALL_CONTROLS = {
    "edid",
    "edid_presets",
    "edid_policy",
    "dual_input",
    "hdr",
    "framegen",
    "rgb_led",
    "bitstream_audio",
    "service_audio_tap",
    "v4l2_loopback",
}


class TestNodeAllocation(unittest.TestCase):
    def test_central_allocation_table(self):
        allocs = card_profile_data.NODE_ALLOCATIONS
        self.assertEqual(allocs["loopback"], ["/dev/video10", "/dev/video11"])
        self.assertEqual(allocs["gc570d"], ["/dev/video60", "/dev/video61"])
        self.assertEqual(allocs["gc573"], ["/dev/video63"])
        self.assertEqual(allocs["hwsuhd"], ["/dev/video64"])
        self.assertEqual(allocs["cam"], ["/dev/video65"])
        self.assertEqual(card_profile_data.CAM_NODE, "/dev/video65")

    def test_conflict_detection_suggests_free_node(self):
        err = card_profile.check_node_conflict(
            "/dev/video10",
            "gc570d",
            [("gc573", "/dev/video10")],
        )
        self.assertIsNotNone(err)
        self.assertIn("/dev/video10", err)
        self.assertIn("gc573", err)
        self.assertIn("/dev/video11", err)

    def test_same_owner_is_not_a_conflict(self):
        self.assertIsNone(
            card_profile.check_node_conflict(
                "/dev/video10",
                "gc573",
                [("gc573", "/dev/video10")],
            )
        )

    def test_no_dev_video_literals_in_python_clients(self):
        for name in (
            "app_integrations.py",
            "everlive_recorder.py",
            "everlive_cam.py",
            "everlive_client.py",
            "everlive_viewer.py",
        ):
            src = (TOOLS_EVERLIVE / name).read_text(encoding="utf-8")
            tree = ast.parse(src, filename=name)
            docstring_ids = set()
            for parent in ast.walk(tree):
                if (
                    isinstance(
                        parent,
                        (ast.Module, ast.ClassDef, ast.FunctionDef, ast.AsyncFunctionDef),
                    )
                    and parent.body
                ):
                    first = parent.body[0]
                    if isinstance(first, ast.Expr) and isinstance(first.value, ast.Constant):
                        docstring_ids.add(id(first.value))
            for node in ast.walk(tree):
                if (
                    isinstance(node, ast.Constant)
                    and isinstance(node.value, str)
                    and id(node) not in docstring_ids
                ):
                    if re.search(r"/dev/video\d+", node.value):
                        self.fail(
                            f"Unexpected /dev/videoNN string literal in {name}: {node.value!r}"
                        )

    def test_no_stale_hardcoded_tooltips_in_viewer(self):
        viewer_src = (TOOLS_EVERLIVE / "everlive_viewer.py").read_text(encoding="utf-8")
        self.assertNotIn("libgc570d-v4l2.so", viewer_src)
        self.assertNotIn("/dev/video62", viewer_src)


class TestUiCapabilityMatrix(unittest.TestCase):
    def test_all_four_manifests_control_matrix(self):
        all_rpc = ["edid.set", "hdmi.hotplug", "hdr.set", "framegen.set", "led.set"]
        for slug, expected_on in EXPECTED_CONTROLS.items():
            prof = card_profile.static_profile(slug)
            self.assertEqual(prof.model, slug)
            for ctrl in ALL_CONTROLS:
                enabled, tip = card_profile.ui_control_state(prof, ctrl, all_rpc)
                if ctrl in expected_on:
                    self.assertTrue(enabled, f"{slug} should enable {ctrl}")
                    self.assertEqual(tip, "")
                else:
                    self.assertFalse(enabled, f"{slug} should disable {ctrl}")
                    self.assertEqual(tip, card_profile.NOT_SUPPORTED_TOOLTIP)

    def test_hello_methods_gates_rpc_controls(self):
        gc573 = card_profile.static_profile("gc573")
        # Engine without framegen.set advertised disables framegen control
        enabled, tip = card_profile.ui_control_state(gc573, "framegen", ["led.set", "hdr.set"])
        self.assertFalse(enabled)
        self.assertEqual(tip, card_profile.NOT_SUPPORTED_TOOLTIP)

    def test_userd_dir_uses_manifest_engine_dir(self):
        self.assertTrue(everlive_viewer.userd_dir("gc573").endswith("/opengc573-userd"))
        self.assertTrue(everlive_viewer.userd_dir("gc570d").endswith("/opengc570d-userd"))
        self.assertTrue(everlive_viewer.userd_dir("hwsuhd").endswith("/openhws-userd"))

    def test_shortcuts_doc_matches_generated_tables(self):
        controls_md = (REPO_ROOT / "docs" / "CONTROLS.md").read_text(encoding="utf-8")
        self.assertIn("generated by tools/cards/gen.py", controls_md)
        self.assertTrue(card_profile_data.HUB_SHORTCUTS)
        self.assertTrue(card_profile_data.ENGINE_SHORTCUTS)
        hub_keys = [k for k, _desc in card_profile_data.HUB_SHORTCUTS]
        self.assertNotIn("Tab", hub_keys)
        for key, _desc in card_profile_data.HUB_SHORTCUTS + card_profile_data.ENGINE_SHORTCUTS:
            for token in (part.strip() for part in key.replace("+", "/").split("/")):
                if token and token != "Double-click":
                    self.assertIn(token, controls_md)


if __name__ == "__main__":
    unittest.main()
