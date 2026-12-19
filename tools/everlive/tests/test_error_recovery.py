#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-2.0-only
"""Tests for P6-4 first-run single-card UX, inline error recovery, and diagnostics."""

from __future__ import annotations

import json
import os
import sys
import tempfile
import unittest
from pathlib import Path
from types import SimpleNamespace
from unittest import mock

os.environ.setdefault("QT_QPA_PLATFORM", "offscreen")

REPO_ROOT = Path(__file__).resolve().parents[3]
sys.path.insert(0, str(REPO_ROOT / "tools" / "everlive"))

import everlive_onboarding as ob  # noqa: E402
import everlive_viewer as ev  # noqa: E402


def _card(
    pci: str = "0000:0a:00.0",
    model: str = "gc573",
    mode: str = "vfio",
    driver: str | None = "vfio-pci",
) -> dict:
    return {
        "pci": pci,
        "model": model,
        "mode": mode,
        "driver": driver,
        "subsystem": None,
    }


class ErrorRecoveryCoreTests(unittest.TestCase):
    def test_run_doctor_json_reads_detail_field(self) -> None:
        payload = json.dumps(
            {
                "ok": False,
                "errors": 1,
                "warnings": 0,
                "checks": [
                    {
                        "id": "user.video_group",
                        "status": "fail",
                        "detail": "User (uid=1000) is not in the 'video' group",
                        "fix": 'sudo usermod -aG video "$USER" && log out/in',
                    }
                ],
            }
        )
        with mock.patch.object(
            ob.subprocess,
            "run",
            return_value=SimpleNamespace(returncode=1, stdout=payload, stderr=""),
        ):
            ok, checks, err = ob.run_doctor_json(ctl_bin="/usr/local/bin/everlive-ctl")
        self.assertFalse(ok)
        self.assertEqual(err, "")
        self.assertEqual(checks[0]["detail"], "User (uid=1000) is not in the 'video' group")
        self.assertEqual(checks[0]["summary"], checks[0]["detail"])

    def test_describe_missing_engine_lists_searched_paths_and_install_cmd(self) -> None:
        info = ob.describe_missing_engine(
            "gc573_user_streamer",
            "/app/tools/opengc573-userd",
            model="gc573",
            path_env="/custom/bin:/usr/local/bin",
        )
        self.assertEqual(info.kind, "engine_missing")
        self.assertEqual(info.fix_command, "sudo ./install.sh")
        self.assertIn("/app/tools/opengc573-userd/gc573_user_streamer", info.searched_paths)
        self.assertIn("/custom/bin/gc573_user_streamer", info.searched_paths)
        self.assertIn("/usr/local/bin/gc573_user_streamer", info.searched_paths)
        self.assertIn("/usr/bin/gc573_user_streamer", info.searched_paths)

        hws_info = ob.describe_missing_engine(
            "hws_user_streamer",
            "/app/tools/openhws-userd",
            model="hwsuhd",
        )
        self.assertEqual(hws_info.fix_command, "make hwsuhd && sudo make install-hws")

    def test_classify_permission_failures_from_log_and_doctor(self) -> None:
        perm_video = ob.classify_permission_failure(
            "open(/dev/vfio/25) failed: Permission denied"
        )
        self.assertIsNotNone(perm_video)
        self.assertIn("sudo usermod -aG video $USER", perm_video.fix_command)
        self.assertIn("Logout required", perm_video.fix_note)

        perm_mem = ob.classify_permission_failure(
            "VFIO_IOMMU_MAP_DMA failed: Cannot allocate memory (RLIMIT_MEMLOCK)"
        )
        self.assertIsNotNone(perm_mem)
        self.assertIn("everlive-setcap", perm_mem.fix_command)

        perm_doc = ob.classify_permission_failure(
            doctor_checks=[
                {
                    "id": "user.video_group",
                    "status": "fail",
                    "detail": "User not in video group",
                    "fix": "sudo usermod -aG video $USER",
                }
            ]
        )
        self.assertIsNotNone(perm_doc)
        self.assertIn("sudo usermod -aG video $USER", perm_doc.fix_command)
        self.assertIn("Logout required", perm_doc.fix_note)

    def test_read_log_tail_limits_to_20_lines_and_handles_missing(self) -> None:
        self.assertEqual(ob.read_log_tail("/nonexistent/streamer.log"), [])
        with tempfile.NamedTemporaryFile("w", delete=False) as fh:
            for idx in range(1, 36):
                fh.write(f"line-{idx}\n")
            path = fh.name
        try:
            tail = ob.read_log_tail(path, max_lines=20)
            self.assertEqual(len(tail), 20)
            self.assertEqual(tail[0], "line-16")
            self.assertEqual(tail[-1], "line-35")
        finally:
            os.unlink(path)

    def test_build_diagnostics_bundle_includes_doctor_versions_paths_and_log(self) -> None:
        with tempfile.NamedTemporaryFile("w", delete=False) as fh:
            fh.write("init ok\nopen /dev/vfio/10: Permission denied\n")
            log_path = fh.name
        try:
            with mock.patch.object(
                ob.subprocess,
                "run",
                return_value=SimpleNamespace(
                    returncode=0, stdout="everlive-ctl 2.3.0\n", stderr=""
                ),
            ):
                bundle = ob.build_diagnostics_bundle(
                    hub_version="2.3.0",
                    hub_report="EverLive Diagnostic Report\nCard: GC573",
                    ctl_bin="/usr/local/bin/everlive-ctl",
                    doctor_output="[PASS] kernel.iommu ok",
                    streamer_bin="/usr/local/bin/gc573_user_streamer",
                    searched_paths=["/usr/local/bin/gc573_user_streamer"],
                    log_path=log_path,
                )
            self.assertIn("EverLive Hub: 2.3.0", bundle)
            self.assertIn("everlive-ctl: everlive-ctl 2.3.0", bundle)
            self.assertIn("engine_binary: /usr/local/bin/gc573_user_streamer", bundle)
            self.assertIn("[PASS] kernel.iommu ok", bundle)
            self.assertIn("open /dev/vfio/10: Permission denied", bundle)
        finally:
            os.unlink(log_path)

    def test_probe_capture_node_and_record_test(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            shm_file = Path(tmp) / "gc573_v4l2_shm"
            shm_file.write_bytes(b"shm")
            ok, msg, fix = ob.probe_capture_node("gc573", vfio_mode=True, shm_dir=tmp)
            self.assertTrue(ok)
            self.assertIn("SHM", msg)
            self.assertEqual(fix, "")

        with mock.patch.object(ob.shutil, "which", return_value=None):
            ok, msg, fix = ob.run_record_test("/tmp")
        self.assertFalse(ok)
        self.assertIn("ffmpeg", msg)
        self.assertIn("Install ffmpeg", fix)

        with tempfile.TemporaryDirectory() as tmp:
            def _fake_run(cmd, **_kw):
                Path(cmd[-1]).write_bytes(b"mkv-data")
                return SimpleNamespace(returncode=0, stdout="", stderr="")

            with (
                mock.patch.object(ob.shutil, "which", return_value="/usr/bin/ffmpeg"),
                mock.patch.object(ob.everlive_recorder, "resolve_encoder", return_value="libx264"),
                mock.patch.object(ob.subprocess, "run", side_effect=_fake_run),
            ):
                ok, msg, fix = ob.run_record_test(tmp)
            self.assertTrue(ok)
            self.assertIn("Record test passed", msg)
            self.assertEqual(fix, "")

    def test_six_step_checklist_all_steps_and_fixes(self) -> None:
        card = _card(driver="vfio-pci")
        state = ob.evaluate_onboarding_state(
            [card],
            engine_binary_found=False,
            engine_searched_paths=["/a/gc573_user_streamer", "/b/gc573_user_streamer"],
            engine_install_cmd="sudo ./install.sh",
            capture_node_ready=False,
            audio_present=False,
            record_test_ok=False,
            record_test_detail="ffmpeg missing",
            record_test_fix="Install ffmpeg",
        )
        self.assertEqual(
            [s.key for s in state.steps],
            ["detect", "bind", "engine", "capture_node", "audio", "record_test"],
        )
        self.assertEqual(state.steps[0].status, "done")
        self.assertEqual(state.steps[1].status, "done")
        self.assertEqual(state.steps[2].status, "action")
        self.assertIn("/a/gc573_user_streamer", state.steps[2].detail)
        self.assertEqual(state.steps[2].command, "sudo ./install.sh")
        self.assertEqual(state.steps[3].status, "action")
        self.assertTrue(state.steps[3].fix)
        self.assertEqual(state.steps[4].status, "action")
        self.assertTrue(state.steps[4].fix)
        self.assertEqual(state.steps[5].status, "action")
        self.assertEqual(state.steps[5].fix, "Install ffmpeg")

    def test_viewer_has_no_see_streamer_log_text(self) -> None:
        src = (REPO_ROOT / "tools" / "everlive" / "everlive_viewer.py").read_text(encoding="utf-8")
        self.assertNotIn("See ~/.config/everlive/streamer.log", src)


@unittest.skipUnless(ev.HAS_QT, "PySide6 is not installed")
class QtErrorRecoveryAndSingleCardTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls) -> None:
        from PySide6.QtWidgets import QApplication

        cls.app = QApplication.instance() or QApplication([])

    def _make_window(self, cards):
        streamer = mock.MagicMock()
        streamer.hw_info = dict(cards[0])
        streamer.vfio_mode = cards[0].get("mode") == "vfio"
        streamer.kernel_mode = cards[0].get("mode") == "kernel"
        streamer.uvc_mode = cards[0].get("mode") == "uvc"
        streamer.duo_mode = False
        streamer.model = cards[0]["model"]
        streamer.model_label = "GC573"
        streamer.is_running = False
        streamer.mode = cards[0].get("mode", "unknown")
        streamer.aspect = "auto"
        streamer.streamer_bin = "/tmp/nonexistent_gc573_user_streamer"
        streamer._vfio_log_path = "/tmp/nonexistent_streamer.log"

        with (
            mock.patch.object(ev, "detect_capture_cards", return_value=cards),
            mock.patch.object(
                ev, "load_settings", return_value={"ui_mode": "simple", "multiview": False}
            ),
            mock.patch.object(ev, "save_settings"),
            mock.patch.object(ev.MainWindow, "_refresh_service_config"),
            mock.patch.object(ev.MainWindow, "_refresh_service_status"),
            mock.patch.object(ev.MainWindow, "_ipc_try_attach"),
            mock.patch.object(ev.MainWindow, "update_status"),
        ):
            win = ev.MainWindow(streamer)
        win._capture_cards = [dict(c) for c in cards]
        win._refresh_card_switcher()
        win._refresh_onboarding_banner()
        return win

    def test_single_unbound_card_shows_selector_bind_button_and_banner(self) -> None:
        unbound = _card(mode="unknown", driver=None)
        win = self._make_window([unbound])
        self.addCleanup(win.deleteLater)

        self.assertTrue(hasattr(win, "combo_card"))
        self.assertEqual(win.combo_card.count(), 1)
        self.assertFalse(hasattr(win, "btn_multiview"))
        self.assertFalse(win.btn_bind_card.isHidden())
        self.assertFalse(win.onboarding_banner.isHidden())
        self.assertEqual(win.lbl_onboarding_title.text(), "Card detected, not bound → Bind")
        self.assertEqual(win.btn_onboarding_action.text(), "Bind")
        self.assertFalse(win.btn_onboarding_doctor.isHidden())

        # Transitioning to bound updates studio button, hides bind button, and clears error panel.
        bound = _card(mode="vfio", driver="vfio-pci")
        win._show_error_recovery(
            ob.RecoveryInfo(kind="unbound", title="Unbound", summary="Needs bind")
        )
        self.assertFalse(win.error_panel.isHidden())
        with (
            mock.patch.object(ev, "save_settings"),
            mock.patch.object(win, "update_status"),
            mock.patch.object(win, "_refresh_pci_bindings"),
        ):
            win._finish_card_switch(bound, "GC573 · 0a:00.0")

        self.assertTrue(win.vfio_mode)
        self.assertTrue(win.btn_studio.isEnabled())
        self.assertTrue(win.btn_bind_card.isHidden())
        self.assertTrue(win.error_panel.isHidden())

    def test_inline_log_panel_permission_fix_and_copy_diagnostics(self) -> None:
        from PySide6.QtWidgets import QApplication

        win = self._make_window([_card()])
        self.addCleanup(win.deleteLater)

        with tempfile.NamedTemporaryFile("w", delete=False) as fh:
            for i in range(1, 26):
                fh.write(f"log line {i}\n")
            fh.write("open(/dev/vfio/25) failed: Permission denied\n")
            log_path = fh.name
        try:
            win.streamer._vfio_log_path = log_path
            info = win._show_engine_failure_panel("Userspace Engine Failed", log_path=log_path)
            self.assertEqual(info.kind, "permission")
            self.assertFalse(win.error_panel.isHidden())
            self.assertIn("sudo usermod -aG video $USER", win.lbl_error_fix_cmd.text())
            self.assertIn("Logout required", win.lbl_error_fix_note.text())
            self.assertFalse(win.error_log_view.isHidden())
            self.assertIn("log line 25", win.error_log_view.toPlainText())
            self.assertNotIn("log line 5\n", win.error_log_view.toPlainText())

            win.btn_error_toggle_log.click()
            self.assertTrue(win.error_log_view.isHidden())
            win.btn_error_toggle_log.click()
            self.assertFalse(win.error_log_view.isHidden())

            with mock.patch.object(
                ob,
                "build_diagnostics_bundle",
                return_value="=== EverLive Bundle ===\ndoctor ok",
            ):
                win._task_runner = None
                win._copy_full_diagnostics()
            self.assertIn("=== EverLive Bundle ===", QApplication.clipboard().text())
        finally:
            os.unlink(log_path)

    def test_missing_engine_preflight_lists_searched_paths_and_install_cmd(self) -> None:
        win = self._make_window([_card()])
        self.addCleanup(win.deleteLater)

        ok = win._vfio_preflight()
        self.assertFalse(ok)
        self.assertFalse(win.error_panel.isHidden())
        self.assertEqual(win.lbl_error_title.text(), "Userspace Engine Missing")
        self.assertEqual(win.lbl_error_fix_cmd.text(), "sudo ./install.sh")
        self.assertFalse(win.error_log_view.isHidden())
        self.assertIn("Searched engine paths:", win.error_log_view.toPlainText())
        self.assertIn("gc573_user_streamer", win.error_log_view.toPlainText())


if __name__ == "__main__":
    unittest.main()
