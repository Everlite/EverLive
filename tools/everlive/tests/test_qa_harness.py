#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-2.0-only
"""Unit tests for the hardware-in-the-loop QA harness."""

from __future__ import annotations

import json
import os
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

HERE = Path(__file__).resolve()
QA_DIR = HERE.parents[2] / "qa"
sys.path.insert(0, str(QA_DIR))

import run as qa  # noqa: E402


def _completed(cmd, returncode=0, stdout="", stderr=""):
    return qa.subprocess.CompletedProcess(list(cmd), returncode, stdout, stderr)


def _status(frames: int) -> dict:
    return {
        "pid": 1234,
        "streaming": True,
        "signal": {
            "locked": True,
            "width": 1920,
            "height": 1080,
            "rate_hz": 60.0,
            "interlaced": False,
        },
        "video": {"fps": 60.0, "frames": frames},
        "v4l2": {"path": "/dev/video10", "configured": True, "frames": frames, "dropped": 0},
        "audio": {"state": "lpcm", "label": "L-PCM 48kHz 2.0"},
    }


class FakeRunner:
    """Stand-in for subprocess.run with deterministic output."""

    def __init__(self, ffprobe_payload=None):
        self.calls = []
        self.ffprobe_payload = ffprobe_payload or {
            "format": {"duration": "3.000000"},
            "streams": [
                {
                    "codec_type": "video",
                    "codec_name": "h264",
                    "width": 1920,
                    "height": 1080,
                    "r_frame_rate": "60/1",
                }
            ],
        }

    def __call__(self, cmd, timeout, env):
        argv = [str(item) for item in cmd]
        self.calls.append(argv)
        binary = os.path.basename(argv[0]) if argv else ""
        joined = " ".join(argv)

        if binary.endswith("everlive-ctl") or "doctor" in joined:
            if "doctor" in argv:
                payload = {
                    "ok": True,
                    "errors": 0,
                    "warnings": 0,
                    "checks": [{"id": "iommu", "status": "pass", "detail": "ok", "fix": ""}],
                }
                return _completed(argv, 0, json.dumps(payload))
            return _completed(argv, 0, "Model Slug:   gc573\nPCI BDF:      0000:84:00.0\n")
        if "vfio-bind" in binary:
            return _completed(
                argv,
                0,
                "GC573 0000:84:00.0 (0x1461:0x0054, subsystem 0x1461:0x5730)\n"
                "  IOMMU group : 12\n  Driver      : vfio-pci\n",
            )
        if binary in ("ffmpeg", "ffmpeg.exe"):
            output = argv[-1]
            if output.lower().endswith((".mkv", ".mp4")):
                Path(output).write_bytes(b"fake media")
            return _completed(argv, 0)
        if binary == "ffprobe":
            return _completed(argv, 0, json.dumps(self.ffprobe_payload))
        if binary == "v4l2-ctl":
            return _completed(argv, 0, "Driver Info:\n\tCard type: v4l2 loopback\n")
        if binary == "journalctl":
            return _completed(argv, 0, "everlive.service: active\n")
        if binary == "pactl":
            return _completed(argv, 0, "1\teverlive-capture-audio.monitor\tPipeWire\n")
        if binary == "git":
            return _completed(argv, 0, "abc1234\n")
        return _completed(argv, 0)


def _config(tmp: str, **overrides) -> qa.QAConfig:
    values = {
        "card": "gc573",
        "bdf": "0000:84:00.0",
        "inputs": (1,),
        "duration": 0.05,
        "record": True,
        "audio": False,
        "suspend": False,
        "unplug": False,
        "json_path": "qa-report.json",
        "output_dir": tmp,
        "dry_run": False,
    }
    values.update(overrides)
    return qa.QAConfig(**values)


def _running_statuses():
    counter = {"frames": 0}

    def call(method, timeout=0.5):
        counter["frames"] += 5
        return _status(counter["frames"])

    return call


GC573_CARD = {
    "pci": "0000:84:00.0",
    "model": "gc573",
    "driver": "vfio-pci",
    "mode": "vfio",
    "subsystem": "0x5730",
}


class ArgumentTests(unittest.TestCase):
    def test_defaults(self) -> None:
        args = qa.build_parser().parse_args([])
        config = qa.config_from_args(args)
        self.assertEqual(config.card, "auto")
        self.assertEqual(tuple(config.inputs), (1,))
        self.assertEqual(config.duration, 5.0)
        self.assertTrue(config.record)
        self.assertFalse(config.audio)
        self.assertFalse(config.suspend)
        self.assertFalse(config.unplug)
        self.assertEqual(config.json_path, "qa-report.json")
        self.assertFalse(config.dry_run)

    def test_all_flags_and_input_list(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            args = qa.build_parser().parse_args(
                [
                    "--card",
                    "gc570d",
                    "--bdf",
                    "0000:03:00.0",
                    "--inputs",
                    "1,2",
                    "--duration",
                    "2.5",
                    "--no-record",
                    "--audio",
                    "--suspend",
                    "--unplug",
                    "--json",
                    "report.json",
                    "--output-dir",
                    tmp,
                    "--dry-run",
                ]
            )
            config = qa.config_from_args(args)
        self.assertEqual(config.card, "gc570d")
        self.assertEqual(config.bdf, "0000:03:00.0")
        self.assertEqual(tuple(config.inputs), (1, 2))
        self.assertEqual(config.duration, 2.5)
        self.assertFalse(config.record)
        self.assertTrue(config.audio)
        self.assertTrue(config.suspend)
        self.assertTrue(config.unplug)
        self.assertEqual(config.json_path, "report.json")
        self.assertTrue(config.dry_run)

    def test_inputs_accept_separate_values_and_reject_unknown(self) -> None:
        self.assertEqual(qa.parse_inputs(["2", "1,2"]), [1, 2])
        with self.assertRaises(qa.argparse.ArgumentTypeError):
            qa.parse_inputs(["3"])
        with self.assertRaises(qa.argparse.ArgumentTypeError):
            qa.parse_inputs(["hdmi1"])


class PipelineTests(unittest.TestCase):
    def _patched(self, cases):
        return (
            mock.patch.object(qa.card_profile, "detect_pci_cards", return_value=cases),
            mock.patch.object(
                qa.everlive_client, "probe", return_value={"card": "gc573", "pid": 1}
            ),
            mock.patch.object(qa.everlive_client, "call", side_effect=_running_statuses()),
            mock.patch.object(qa.Harness, "_node_available", return_value=True),
            mock.patch.object(qa.Harness, "_ctl_binary", return_value="/fake/everlive-ctl"),
            mock.patch.object(qa.Harness, "_vfio_binary", return_value="/fake/everlive-vfio-bind"),
            mock.patch.object(qa.everlive_recorder, "resolve_encoder", return_value="libx264"),
            mock.patch.object(
                qa.everlive_recorder, "_supports_input_thread_queue", return_value=False
            ),
            mock.patch.object(qa.shutil, "which", side_effect=lambda name: f"/fake/bin/{name}"),
        )

    def test_gc573_happy_path_writes_pass_report(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            runner = FakeRunner()
            harness = qa.Harness(_config(tmp), runner=runner)
            patches = self._patched([GC573_CARD])
            for patcher in patches:
                patcher.start()
            try:
                report = harness.run()
            finally:
                for patcher in patches:
                    patcher.stop()

            path = harness.write_report(report)
            self.assertEqual(report["summary"]["overall_status"], "pass")
            self.assertEqual(report["schema_version"], qa.SCHEMA_VERSION)
            self.assertEqual(report["card"]["model"], "gc573")
            self.assertEqual(report["card"]["tier"], "Stable")
            self.assertTrue(path and os.path.isfile(path))
            with open(path, "r", encoding="utf-8") as handle:
                on_disk = json.load(handle)
            self.assertEqual(on_disk["summary"]["overall_status"], "pass")

            steps = {step["name"]: step for step in report["steps"]}
            self.assertEqual(steps["detect"]["status"], "pass")
            self.assertEqual(steps["bind"]["status"], "pass")
            self.assertEqual(steps["verify_file"]["status"], "pass")
            self.assertEqual(steps["suspend"]["status"], "skip")
            self.assertEqual(steps["unplug"]["status"], "skip")
            self.assertEqual(steps["audio_route"]["status"], "skip")
            self.assertEqual(steps["shutdown"]["status"], "skip")
            self.assertEqual(steps["collect_logs"]["status"], "pass")
            self.assertEqual(len(harness.recorded_files), 1)
            self.assertTrue(any("ffprobe" in os.path.basename(call[0]) for call in runner.calls))

    def test_gc553g2_skips_vfio_and_shm(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            harness = qa.Harness(
                _config(tmp, card="gc553g2", bdf="", record=False), runner=FakeRunner()
            )
            with (
                mock.patch.object(qa.card_profile, "detect_pci_cards", return_value=[]),
                mock.patch.object(
                    qa,
                    "detect_gc553g2_usb",
                    return_value={"port": "1-1", "video_node": "/dev/video99"},
                ),
                mock.patch.object(qa.Harness, "_node_available", return_value=True),
                mock.patch.object(qa.Harness, "_ctl_binary", return_value="/fake/everlive-ctl"),
                mock.patch.object(
                    qa.Harness, "_vfio_binary", return_value="/fake/everlive-vfio-bind"
                ),
                mock.patch.object(qa.shutil, "which", side_effect=lambda name: f"/fake/bin/{name}"),
            ):
                report = harness.run()

            steps = {step["name"]: step for step in report["steps"]}
            self.assertEqual(report["card"]["model"], "gc553g2")
            self.assertEqual(steps["bind"]["status"], "skip")
            self.assertEqual(steps["start_engine"]["status"], "skip")
            self.assertEqual(steps["shm_heartbeat"]["status"], "skip")
            self.assertEqual(steps["record"]["status"], "skip")
            self.assertEqual(steps["verify_file"]["status"], "skip")
            self.assertEqual(report["summary"]["overall_status"], "pass")

    def test_ffprobe_failure_still_collects_logs_and_fails(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            runner = FakeRunner(
                ffprobe_payload={
                    "format": {"duration": "0.000000"},
                    "streams": [{"codec_type": "audio", "codec_name": "aac"}],
                }
            )
            harness = qa.Harness(_config(tmp), runner=runner)
            patches = self._patched([GC573_CARD])
            for patcher in patches:
                patcher.start()
            try:
                report = harness.run()
            finally:
                for patcher in patches:
                    patcher.stop()

            steps = {step["name"]: step for step in report["steps"]}
            self.assertEqual(steps["verify_file"]["status"], "fail")
            self.assertIn("zero duration", steps["verify_file"]["error"])
            self.assertIn("no video stream", steps["verify_file"]["error"])
            self.assertEqual(steps["shutdown"]["status"], "skip")
            self.assertEqual(steps["collect_logs"]["status"], "pass")
            self.assertEqual(report["summary"]["overall_status"], "fail")

    def test_no_detected_card_fails_detect(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            harness = qa.Harness(_config(tmp, card="auto", bdf=""), runner=FakeRunner())
            with (
                mock.patch.object(qa.card_profile, "detect_pci_cards", return_value=[]),
                mock.patch.object(qa, "detect_gc553g2_usb", return_value=None),
                mock.patch.object(qa.Harness, "_ctl_binary", return_value="/fake/everlive-ctl"),
                mock.patch.object(
                    qa.Harness, "_vfio_binary", return_value="/fake/everlive-vfio-bind"
                ),
                mock.patch.object(qa.shutil, "which", side_effect=lambda name: f"/fake/bin/{name}"),
            ):
                report = harness.run()

            steps = {step["name"]: step for step in report["steps"]}
            self.assertEqual(steps["detect"]["status"], "fail")
            self.assertEqual(report["summary"]["overall_status"], "fail")


class DryRunTests(unittest.TestCase):
    def test_dry_run_plans_without_hardware(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            harness = qa.Harness(
                _config(tmp, card="hwsuhd", bdf="", dry_run=True), runner=FakeRunner()
            )
            with (
                mock.patch.object(qa.card_profile, "detect_pci_cards", return_value=[]),
                mock.patch.object(qa, "detect_gc553g2_usb", return_value=None),
            ):
                report = harness.run()
            self.assertEqual(report["summary"]["overall_status"], "pass")
            steps = {step["name"]: step for step in report["steps"]}
            self.assertEqual(steps["bind"]["status"], "pass")
            self.assertIn("planned_status", steps["bind"]["details"])

    def test_gc570d_dry_run_plans_both_v4l2_nodes(self) -> None:
        card = {
            "pci": "0000:03:00.0",
            "model": "gc570d",
            "driver": "vfio-pci",
            "mode": "vfio",
            "subsystem": "0x5700",
        }
        with tempfile.TemporaryDirectory() as tmp:
            harness = qa.Harness(
                _config(tmp, card="gc570d", bdf="0000:03:00.0", inputs=(1, 2), dry_run=True),
                runner=FakeRunner(),
            )
            with (
                mock.patch.object(qa.card_profile, "detect_pci_cards", return_value=[card]),
                mock.patch.object(qa, "detect_gc553g2_usb", return_value=None),
            ):
                report = harness.run()
            steps = {step["name"]: step for step in report["steps"]}
            planned = steps["start_engine"]["details"]["planned"]
            self.assertIn("--v4l2", planned)
            self.assertIn("--v4l2-2", planned)
            self.assertEqual(planned[planned.index("--v4l2-2") + 1], "/dev/video11")
            self.assertEqual(report["summary"]["overall_status"], "pass")


class CoLoadPipelineTests(unittest.TestCase):
    GC570D_CARD = {
        "pci": "0000:03:00.0",
        "model": "gc570d",
        "driver": "vfio-pci",
        "mode": "vfio",
        "subsystem": "0x5700",
    }
    HWS_CARD = {
        "pci": "0000:84:00.0",
        "model": "hwsuhd",
        "driver": "vfio-pci",
        "mode": "vfio",
        "subsystem": "0x0007",
    }

    def test_coload_flags_parsed(self) -> None:
        args = qa.build_parser().parse_args(["--coload", "--peer-card", "hwsuhd"])
        cfg = qa.config_from_args(args)
        self.assertTrue(cfg.coload)
        self.assertEqual(cfg.peer_card, "hwsuhd")

    def _run_coload_happy(self, cards, peer_card="auto"):
        with tempfile.TemporaryDirectory() as tmp:
            runner = FakeRunner(
                ffprobe_payload={
                    "format": {"duration": "3.000000"},
                    "streams": [
                        {
                            "codec_type": "video",
                            "codec_name": "h264",
                            "width": 1920,
                            "height": 1080,
                            "r_frame_rate": "60/1",
                        },
                        {
                            "codec_type": "audio",
                            "codec_name": "pcm_s16le",
                            "channels": 2,
                            "sample_rate": "48000",
                        },
                    ],
                }
            )
            cfg = _config(
                tmp,
                card="auto",
                bdf="",
                inputs=(1, 2),
                audio=True,
                coload=True,
                peer_card=peer_card,
            )
            harness = qa.Harness(cfg, runner=runner)
            counter = {"frames": 0}

            def fake_probe(path=None, timeout=0.5):
                return {"card": "coload", "pid": 100, "socket": path}

            def fake_call(method, path=None, timeout=0.5):
                counter["frames"] += 5
                return _status(counter["frames"])

            with (
                mock.patch.object(qa.card_profile, "detect_pci_cards", return_value=cards),
                mock.patch.object(qa, "detect_gc553g2_usb", return_value=None),
                mock.patch.object(qa.everlive_client, "probe", side_effect=fake_probe),
                mock.patch.object(qa.everlive_client, "call", side_effect=fake_call),
                mock.patch.object(qa.Harness, "_node_available", return_value=True),
                mock.patch.object(qa.Harness, "_ctl_binary", return_value="/fake/everlive-ctl"),
                mock.patch.object(
                    qa.Harness, "_vfio_binary", return_value="/fake/everlive-vfio-bind"
                ),
                mock.patch.object(qa.everlive_recorder, "resolve_encoder", return_value="libx264"),
                mock.patch.object(
                    qa.everlive_recorder, "_supports_input_thread_queue", return_value=False
                ),
                mock.patch.object(qa.shutil, "which", side_effect=lambda name: f"/fake/bin/{name}"),
            ):
                report = harness.run()
            return harness, runner, report

    def test_coload_gc570d_and_gc573_happy_path(self) -> None:
        harness, runner, report = self._run_coload_happy([self.GC570D_CARD, GC573_CARD])
        self.assertEqual(report["summary"]["overall_status"], "pass")
        self.assertTrue(report["card"]["coload"])
        self.assertEqual(report["card"]["model"], "gc570d+gc573")
        self.assertEqual(len(report["cards"]), 2)
        self.assertNotEqual(report["cards"][0]["socket"], report["cards"][1]["socket"])
        self.assertNotEqual(report["cards"][0]["shm_name"], report["cards"][1]["shm_name"])
        steps = {step["name"]: step for step in report["steps"]}
        self.assertEqual(steps["detect"]["status"], "pass")
        self.assertEqual(steps["bind"]["status"], "pass")
        self.assertEqual(steps["shm_heartbeat"]["status"], "pass")
        self.assertEqual(steps["verify_node"]["status"], "pass")
        self.assertIn("gc570d:input1", steps["verify_node"]["details"]["inputs"])
        self.assertIn("gc570d:input2", steps["verify_node"]["details"]["inputs"])
        self.assertIn("gc573:input1", steps["verify_node"]["details"]["inputs"])
        self.assertEqual(steps["capture"]["status"], "pass")
        self.assertEqual(steps["record"]["status"], "pass")
        self.assertEqual(len(harness.recorded_files), 3)
        self.assertEqual(steps["verify_file"]["status"], "pass")
        self.assertEqual(steps["audio_route"]["status"], "pass")
        self.assertTrue(any("--bdf" in c and "0000:03:00.0" in c for c in runner.calls))
        self.assertTrue(any("--bdf" in c and "0000:84:00.0" in c for c in runner.calls))

    def test_coload_gc570d_and_hwsuhd_happy_path(self) -> None:
        harness, _runner, report = self._run_coload_happy(
            [self.GC570D_CARD, self.HWS_CARD], peer_card="hwsuhd"
        )
        self.assertEqual(report["summary"]["overall_status"], "pass")
        self.assertEqual(report["card"]["model"], "gc570d+hwsuhd")
        steps = {step["name"]: step for step in report["steps"]}
        self.assertEqual(
            steps["verify_node"]["details"]["inputs"]["gc570d:input1"]["node"], "/dev/video60"
        )
        self.assertEqual(
            steps["verify_node"]["details"]["inputs"]["hwsuhd:input1"]["node"], "/dev/video64"
        )
        self.assertEqual(len(harness.recorded_files), 3)

    def test_coload_dry_run_without_hardware(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            harness = qa.Harness(
                _config(tmp, card="auto", bdf="", coload=True, dry_run=True),
                runner=FakeRunner(),
            )
            with (
                mock.patch.object(qa.card_profile, "detect_pci_cards", return_value=[]),
                mock.patch.object(qa, "detect_gc553g2_usb", return_value=None),
            ):
                report = harness.run()
        self.assertEqual(report["summary"]["overall_status"], "pass")
        self.assertTrue(report["card"]["coload"])
        self.assertEqual(len(report["cards"]), 2)

    def test_coload_missing_peer_fails_detect(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            harness = qa.Harness(
                _config(tmp, card="auto", bdf="", coload=True),
                runner=FakeRunner(),
            )
            with (
                mock.patch.object(
                    qa.card_profile, "detect_pci_cards", return_value=[self.GC570D_CARD]
                ),
                mock.patch.object(qa, "detect_gc553g2_usb", return_value=None),
                mock.patch.object(qa.Harness, "_ctl_binary", return_value="/fake/everlive-ctl"),
                mock.patch.object(
                    qa.Harness, "_vfio_binary", return_value="/fake/everlive-vfio-bind"
                ),
                mock.patch.object(qa.shutil, "which", side_effect=lambda name: f"/fake/bin/{name}"),
            ):
                report = harness.run()
        steps = {step["name"]: step for step in report["steps"]}
        self.assertEqual(steps["detect"]["status"], "fail")
        self.assertIn("second PCIe card", steps["detect"]["error"])
        self.assertEqual(report["summary"]["overall_status"], "fail")


if __name__ == "__main__":
    unittest.main()
