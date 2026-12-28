#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-2.0-only
"""Hardware-in-the-loop QA harness for EverLive capture cards.

The harness walks the same path a user takes: detect the installed card, check
host prerequisites, bind the card to VFIO (PCIe only), start the matching
engine, confirm the shared-memory heartbeat and V4L2 nodes, capture frames,
optionally record and probe a clip, and collect diagnostics.  Every step is
recorded in a versioned ``qa-report.json`` so a result can be attached to a PR,
a GitHub Release, or an issue.

Typical use::

    python3 tools/qa/run.py --card auto --record --audio --json qa-report.json

The optional ``--suspend`` and ``--unplug`` checks are destructive and remain
off unless explicitly requested.
"""

from __future__ import annotations

import argparse
import json
import os
import platform
import shutil
import signal as signal_module
import socket
import subprocess  # nosec B404
import sys
import time
from dataclasses import dataclass, field
from datetime import datetime, timezone
from typing import Any, Callable, Dict, List, Optional, Sequence

HERE = os.path.dirname(os.path.abspath(__file__))
TOOLS_DIR = os.path.dirname(HERE)
EVERLIVE_DIR = os.path.join(TOOLS_DIR, "everlive")
if EVERLIVE_DIR not in sys.path:
    sys.path.insert(0, EVERLIVE_DIR)

import card_profile  # noqa: E402
import everlive_client  # noqa: E402
import everlive_multi  # noqa: E402
import everlive_recorder  # noqa: E402
from app_integrations import find_preload_library  # noqa: E402

SCHEMA_VERSION = "1.0"
CARD_CHOICES = ("auto", "gc573", "gc570d", "hwsuhd", "gc553g2")
PCIE_CARDS = ("gc573", "gc570d", "hwsuhd")
STATUS_PASS = "pass"  # nosec B105
STATUS_FAIL = "fail"
STATUS_SKIP = "skip"

# v4l2loopback nodes published by the engines (manifest-driven).  The LD_PRELOAD
# virtual camera nodes are discovered from the card profile and used as fallbacks.
LOOPBACK_NODES = {
    m["slug"]: tuple(m["v4l2_nodes"]) for m in card_profile.CARD_MANIFESTS if m.get("v4l2_nodes")
}

DEFAULT_JSON = "qa-report.json"
DEFAULT_OUTPUT_DIR = "qa-output"
DEFAULT_VFIO = os.path.join(TOOLS_DIR, "..", "packaging", "libexec", "everlive-vfio-bind")


@dataclass
class QAConfig:
    """Everything the harness needs for one run."""

    card: str = "auto"
    bdf: str = ""
    inputs: Sequence[int] = (1,)
    duration: float = 5.0
    record: bool = True
    audio: bool = False
    suspend: bool = False
    unplug: bool = False
    json_path: str = DEFAULT_JSON
    output_dir: str = DEFAULT_OUTPUT_DIR
    dry_run: bool = False
    coload: bool = False
    peer_card: str = "auto"
    startup_timeout: float = 15.0
    heartbeat_timeout: float = 10.0


@dataclass
class StepResult:
    """One pipeline step and its structured outcome."""

    name: str
    status: str = STATUS_PASS
    duration_ms: int = 0
    details: Dict[str, Any] = field(default_factory=dict)
    error: str = ""

    def to_dict(self) -> Dict[str, Any]:
        out: Dict[str, Any] = {
            "name": self.name,
            "status": self.status,
            "duration_ms": self.duration_ms,
            "details": self.details,
        }
        if self.error:
            out["error"] = self.error
        return out


def _read_text(path: str) -> str:
    try:
        with open(path, "r", encoding="utf-8", errors="ignore") as handle:
            return handle.read().strip()
    except OSError:
        return ""


def _tail(text: str, limit: int = 1200) -> str:
    text = (text or "").strip()
    return text[-limit:] if len(text) > limit else text


def _json_slice(text: str) -> Optional[dict]:
    """Parse a JSON object from command output, ignoring any banner lines."""
    text = (text or "").strip()
    if not text:
        return None
    try:
        value = json.loads(text)
        return value if isinstance(value, dict) else None
    except ValueError:
        pass
    start = text.find("{")
    end = text.rfind("}")
    if start < 0 or end <= start:
        return None
    try:
        value = json.loads(text[start : end + 1])
        return value if isinstance(value, dict) else None
    except ValueError:
        return None


def detect_gc553g2_usb(
    sys_usb: str = "/sys/bus/usb/devices",
    sys_video: str = "/sys/class/video4linux",
) -> Optional[Dict[str, Optional[str]]]:
    """Return ``{"port", "video_node"}`` for a connected GC553G2, else ``None``."""
    try:
        ports = sorted(os.listdir(sys_usb))
    except OSError:
        return None
    for port in ports:
        dev = os.path.join(sys_usb, port)
        vendor = _read_text(os.path.join(dev, "idVendor")).lower()
        product = _read_text(os.path.join(dev, "idProduct")).lower()
        if (vendor, product) != ("07ca", "2553"):
            continue
        node = None
        try:
            video_entries = sorted(os.listdir(sys_video))
        except OSError:
            video_entries = []
        for entry in video_entries:
            if not entry.startswith("video"):
                continue
            link = os.path.join(sys_video, entry, "device")
            if _read_text(os.path.join(sys_video, entry, "index")) not in ("0", ""):
                continue
            try:
                target = os.path.realpath(link)
                root = os.path.realpath(dev)
            except OSError:
                continue
            if target == root or target.startswith(root + os.sep):
                node = f"/dev/{entry}"
                break
        return {"port": port, "video_node": node}
    return None


def parse_inputs(raw: Sequence[str]) -> List[int]:
    """Flatten ``--inputs 1 2`` / ``--inputs 1,2`` into sorted input indexes."""
    values: List[int] = []
    for item in raw or ():
        for part in str(item).split(","):
            part = part.strip()
            if not part:
                continue
            try:
                index = int(part)
            except ValueError as exc:
                raise argparse.ArgumentTypeError(f"invalid input index: {part!r}") from exc
            if not 1 <= index <= 2:
                raise argparse.ArgumentTypeError("input indexes are 1 or 2")
            if index not in values:
                values.append(index)
    return sorted(values or [1])


def build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(
        prog="tools/qa/run.py",
        description="Run the EverLive hardware-in-the-loop QA pipeline.",
    )
    parser.add_argument(
        "--card",
        choices=CARD_CHOICES,
        default="auto",
        help="card to test (default: auto-detect PCIe first, then USB)",
    )
    parser.add_argument("--bdf", default="", help="PCI address, e.g. 0000:84:00.0")
    parser.add_argument(
        "--inputs",
        nargs="+",
        default=["1"],
        metavar="N",
        help="input index(es), e.g. 1 or 1,2 (GC570D dual-input)",
    )
    parser.add_argument(
        "--duration",
        type=float,
        default=5.0,
        help="capture/record duration in seconds (default: 5)",
    )
    parser.add_argument(
        "--record",
        action=argparse.BooleanOptionalAction,
        default=True,
        help="record a short clip and verify it with ffprobe (default: on)",
    )
    parser.add_argument(
        "--audio",
        action="store_true",
        help="require the PipeWire/PulseAudio EverLive route and audio in the clip",
    )
    parser.add_argument(
        "--suspend",
        action="store_true",
        help="opt in to a suspend/resume cycle and post-resume heartbeat check",
    )
    parser.add_argument(
        "--unplug",
        action="store_true",
        help="opt in to a driver unbind/rebind (hot re-plug) check",
    )
    parser.add_argument(
        "--json",
        dest="json_path",
        default=DEFAULT_JSON,
        help=f"report path, or - for stdout (default: {DEFAULT_JSON})",
    )
    parser.add_argument(
        "--output-dir",
        default=DEFAULT_OUTPUT_DIR,
        help=f"directory for the report, clip and logs (default: {DEFAULT_OUTPUT_DIR})",
    )
    parser.add_argument(
        "--dry-run",
        action="store_true",
        help="print the planned commands without touching hardware",
    )
    parser.add_argument(
        "--coload",
        action="store_true",
        help="run two-card co-load verification (GC570D + one other PCIe card)",
    )
    parser.add_argument(
        "--peer-card",
        choices=("auto", "gc573", "hwsuhd"),
        default="auto",
        help="second PCIe card to co-load with GC570D when --coload is set (default: auto)",
    )
    return parser


def config_from_args(args: argparse.Namespace) -> QAConfig:
    if args.duration <= 0:
        raise SystemExit("error: --duration must be greater than zero")
    return QAConfig(
        card=args.card,
        bdf=args.bdf.strip(),
        inputs=tuple(parse_inputs(args.inputs)),
        duration=float(args.duration),
        record=bool(args.record),
        audio=bool(args.audio),
        suspend=bool(args.suspend),
        unplug=bool(args.unplug),
        json_path=args.json_path,
        output_dir=os.path.abspath(os.path.expanduser(args.output_dir)),
        dry_run=bool(args.dry_run),
        coload=bool(getattr(args, "coload", False)),
        peer_card=str(getattr(args, "peer_card", "auto") or "auto"),
    )


class Harness:
    """Ordered QA pipeline with injectable command runner.

    ``runner`` receives ``(cmd, timeout, env)`` and returns a
    ``subprocess.CompletedProcess``-like object.  Tests use it to stand in for
    hardware commands; production runs use :meth:`_default_runner`.
    """

    def __init__(
        self,
        config: QAConfig,
        runner: Optional[Callable[[Sequence[str], float, Optional[dict]], Any]] = None,
    ) -> None:
        self.config = config
        self._runner = runner
        self.results: List[StepResult] = []
        self.card = ""
        self.bdf = ""
        self.status: Optional[dict] = None
        self.detect_output = ""
        self.doctor_raw = ""
        self.doctor: Optional[dict] = None
        self.video_node: Optional[str] = None
        self.input_nodes: Dict[int, str] = {}
        self.recorded_files: List[str] = []
        self.artifacts: List[str] = []
        self.engine_log: Optional[str] = None
        self._engine_proc: Optional[subprocess.Popen] = None
        self._engine_command: List[str] = []
        self.coload_cards: List[Dict[str, Any]] = []
        self._started_at = time.monotonic()

        os.makedirs(config.output_dir, exist_ok=True)
        self.logs_dir = os.path.join(config.output_dir, "logs")
        os.makedirs(self.logs_dir, exist_ok=True)
        if config.json_path != "-" and not os.path.isabs(config.json_path):
            self.report_path = os.path.join(config.output_dir, config.json_path)
        else:
            self.report_path = config.json_path

    # -- process helpers ---------------------------------------------------

    @staticmethod
    def _default_runner(
        cmd: Sequence[str], timeout: float, env: Optional[dict]
    ) -> subprocess.CompletedProcess:
        argv = [str(item) for item in cmd]
        try:
            return subprocess.run(
                argv,
                capture_output=True,
                text=True,
                timeout=timeout,
                env=env,
                check=False,
            )  # nosec B603
        except FileNotFoundError:
            return subprocess.CompletedProcess(argv, 127, "", f"command not found: {argv[0]}")
        except subprocess.TimeoutExpired as exc:
            stdout = exc.stdout if isinstance(exc.stdout, str) else ""
            stderr = exc.stderr if isinstance(exc.stderr, str) else ""
            return subprocess.CompletedProcess(
                argv, 124, stdout, stderr or f"timed out after {timeout}s"
            )
        except OSError as exc:
            return subprocess.CompletedProcess(argv, 126, "", str(exc))

    def _run(
        self, cmd: Sequence[str], timeout: float, env: Optional[dict] = None
    ) -> subprocess.CompletedProcess:
        if self._runner is not None:
            return self._runner(cmd, timeout, env)
        return self._default_runner(cmd, timeout, env)

    def _ctl_binary(self) -> Optional[str]:
        local = os.path.join(TOOLS_DIR, "libeverlive-core", "everlive-ctl")
        if os.path.isfile(local) and os.access(local, os.X_OK):
            return local
        return shutil.which("everlive-ctl")

    def _vfio_binary(self) -> Optional[str]:
        local = os.path.abspath(DEFAULT_VFIO)
        if os.path.isfile(local) and os.access(local, os.X_OK):
            return local
        found = shutil.which("everlive-vfio-bind")
        return found

    @staticmethod
    def _privileged(cmd: Sequence[str]) -> List[str]:
        argv = [str(item) for item in cmd]
        if os.geteuid() == 0:
            return argv
        sudo = shutil.which("sudo")
        if sudo:
            return [sudo, "-n", "--", *argv]
        return argv

    def _status(self, timeout: float = 0.5, socket_path: Optional[str] = None) -> Optional[dict]:
        try:
            if socket_path:
                return everlive_client.call("status.get", path=socket_path, timeout=timeout)
            return everlive_client.call("status.get", timeout=timeout)
        except Exception:  # pragma: no cover - client never raises by contract
            return None

    def _wait_for_status(self, timeout: float, socket_path: Optional[str] = None) -> Optional[dict]:
        deadline = time.monotonic() + max(0.0, timeout)
        latest: Optional[dict] = None
        while True:
            latest = self._status(socket_path=socket_path)
            if self._status_is_live(latest):
                return latest
            if time.monotonic() >= deadline:
                return latest
            time.sleep(0.2)

    @staticmethod
    def _status_is_live(status: Optional[dict]) -> bool:
        if not isinstance(status, dict):
            return False
        signal = status.get("signal") if isinstance(status.get("signal"), dict) else {}
        video = status.get("video") if isinstance(status.get("video"), dict) else {}
        v4l2 = status.get("v4l2") if isinstance(status.get("v4l2"), dict) else {}
        if signal.get("locked") or status.get("streaming"):
            return True
        return any((_as_int(source.get("frames")) or 0) > 0 for source in (video, v4l2))

    @staticmethod
    def _frame_count(status: Optional[dict]) -> Optional[int]:
        if not isinstance(status, dict):
            return None
        for key in ("video", "v4l2"):
            source = status.get(key)
            if isinstance(source, dict):
                frames = _as_int(source.get("frames"))
                if frames is not None:
                    return frames
        return None

    def _coload_peer_want(self) -> str:
        if self.config.peer_card != "auto":
            return self.config.peer_card
        if self.config.card in ("gc573", "hwsuhd"):
            return self.config.card
        return "auto"

    def _select_coload_cards(
        self, pci: Sequence[dict], *, allow_missing: bool = False
    ) -> Optional[str]:
        """Select GC570D + one other PCIe card for two-card co-load verification."""
        gc570d = next((c for c in pci if c.get("model") == "gc570d"), None)
        peer_want = self._coload_peer_want()
        if peer_want != "auto":
            peer = next(
                (
                    c
                    for c in pci
                    if c.get("model") == peer_want
                    and (gc570d is None or c.get("pci") != gc570d.get("pci"))
                ),
                None,
            )
        else:
            peer = next(
                (
                    c
                    for c in pci
                    if c.get("model") == "gc573"
                    and (gc570d is None or c.get("pci") != gc570d.get("pci"))
                ),
                None,
            )
            if peer is None:
                peer = next(
                    (
                        c
                        for c in pci
                        if c.get("model") == "hwsuhd"
                        and (gc570d is None or c.get("pci") != gc570d.get("pci"))
                    ),
                    None,
                )

        if allow_missing:
            if gc570d is None:
                gc570d = {
                    "pci": "0000:03:00.0",
                    "model": "gc570d",
                    "driver": "vfio-pci",
                    "mode": "vfio",
                }
            if peer is None:
                fallback_model = peer_want if peer_want != "auto" else "gc573"
                peer = {
                    "pci": "0000:85:00.0",
                    "model": fallback_model,
                    "driver": "vfio-pci",
                    "mode": "vfio",
                }

        if gc570d is None:
            return "co-load requires a GC570D PCIe card alongside one other PCIe card"
        if peer is None:
            need = peer_want if peer_want != "auto" else "gc573 or hwsuhd"
            return f"co-load requires a second PCIe card ({need}) alongside GC570D"

        entries: List[Dict[str, Any]] = []
        for card in (gc570d, peer):
            model = str(card.get("model") or "")
            bdf = str(card.get("pci") or "")
            inputs = list(self.config.inputs) if model == "gc570d" else [1]
            entries.append(
                {
                    "model": model,
                    "bdf": bdf,
                    "tier": _card_tier(model),
                    "socket": everlive_multi.session_socket_path(model, bdf),
                    "shm_name": everlive_multi.session_shm_name(model, bdf),
                    "audio_tap": everlive_multi.audio_tap_name(model, bdf),
                    "audio_nodes": list(everlive_multi.audio_node_names(model, bdf)),
                    "preload_nodes": list(card_profile.card_recording_nodes(model)),
                    "inputs": inputs,
                    "nodes": {},
                    "log_path": os.path.join(
                        self.logs_dir,
                        f"engine-{model}-{everlive_multi.pci_slug(bdf)}.log",
                    ),
                    "proc": None,
                    "status": None,
                    "command": [],
                }
            )

        if len({e["socket"] for e in entries}) != 2:
            return "co-load cards failed socket isolation check"
        if len({e["shm_name"] for e in entries}) != 2:
            return "co-load cards failed SHM isolation check"
        if set(entries[0]["preload_nodes"]) & set(entries[1]["preload_nodes"]):
            return "co-load cards have colliding preload V4L2 nodes"

        self.coload_cards = entries
        self.card = "+".join(e["model"] for e in entries)
        self.bdf = ",".join(e["bdf"] for e in entries)
        return None

    # -- pipeline steps ----------------------------------------------------

    def step_detect(self) -> StepResult:
        planned = []
        ctl = self._ctl_binary()
        if ctl:
            planned.append([ctl, "detect"])
        gc553_ctl = os.path.join(EVERLIVE_DIR, "gc553g2_control.py")
        if self.config.card == "gc553g2":
            planned.append([sys.executable, gc553_ctl, "status", "--no-at"])
        if self.config.dry_run:
            pci = card_profile.detect_pci_cards()
            usb = detect_gc553g2_usb()
            if self.config.coload:
                self._select_coload_cards(pci, allow_missing=True)
                return StepResult(
                    "detect",
                    details={
                        "planned": planned,
                        "coload": True,
                        "pci_cards": pci,
                        "cards": [
                            {
                                "model": e["model"],
                                "bdf": e["bdf"],
                                "socket": e["socket"],
                                "shm_name": e["shm_name"],
                            }
                            for e in self.coload_cards
                        ],
                        "selected": self.card,
                    },
                )
            self._select_card(pci, usb, allow_missing=True)
            return StepResult(
                "detect",
                details={"planned": planned, "pci_cards": pci, "usb": usb, "selected": self.card},
            )

        if ctl:
            res = self._run([ctl, "detect"], timeout=15)
            self.detect_output = (res.stdout or "") + (res.stderr or "")
        else:
            self.detect_output = "everlive-ctl not found; using sysfs discovery\n"

        pci = card_profile.detect_pci_cards()
        usb = detect_gc553g2_usb()
        if self.config.coload:
            err = self._select_coload_cards(pci, allow_missing=False)
            if err:
                return StepResult(
                    "detect",
                    status=STATUS_FAIL,
                    details={"coload": True, "pci_cards": pci},
                    error=err,
                )
            return StepResult(
                "detect",
                details={
                    "coload": True,
                    "selected": self.card,
                    "bdf": self.bdf,
                    "cards": [
                        {
                            "model": e["model"],
                            "bdf": e["bdf"],
                            "socket": e["socket"],
                            "shm_name": e["shm_name"],
                            "audio_tap": e["audio_tap"],
                            "audio_nodes": e["audio_nodes"],
                            "preload_nodes": e["preload_nodes"],
                        }
                        for e in self.coload_cards
                    ],
                    "detect_output": _tail(self.detect_output, 4000),
                },
            )
        if self.config.bdf:
            pci = [card for card in pci if card.get("pci") == self.config.bdf]
        if not self._select_card(pci, usb):
            return StepResult(
                "detect",
                status=STATUS_FAIL,
                details={"pci_cards": pci, "usb": usb},
                error="no matching capture card detected (check HDMI/USB connection and --card/--bdf)",
            )
        if self.card != "gc570d" and 2 in self.config.inputs:
            return StepResult(
                "detect",
                status=STATUS_FAIL,
                details={"selected": self.card, "inputs": list(self.config.inputs)},
                error="input 2 is only available on the GC570D dual-input card",
            )
        gc553_status: Any = None
        if self.card == "gc553g2" and os.path.isfile(gc553_ctl):
            res = self._run([sys.executable, gc553_ctl, "status", "--no-at"], timeout=20)
            gc553_status = _json_slice(res.stdout or "")
            self.detect_output += "\n--- gc553g2_control.py status ---\n"
            self.detect_output += (res.stdout or "") + (res.stderr or "")
        details: Dict[str, Any] = {
            "selected": self.card,
            "bdf": self.bdf,
            "pci_cards": pci,
            "usb": usb,
            "gc553g2_status": gc553_status,
            "detect_output": _tail(self.detect_output, 4000),
        }
        return StepResult("detect", details=details)

    def _select_card(
        self, pci: Sequence[dict], usb: Optional[dict], *, allow_missing: bool = False
    ) -> bool:
        chosen: Optional[dict] = None
        wanted = self.config.card
        if wanted in PCIE_CARDS:
            chosen = next((card for card in pci if card.get("model") == wanted), None)
        elif wanted == "gc553g2":
            chosen = None
        elif pci:
            chosen = pci[0]

        if wanted == "gc553g2":
            if usb:
                self.card = "gc553g2"
                self.bdf = str(usb.get("port") or "")
                self.video_node = usb.get("video_node")
                return True
        elif chosen is not None:
            self.card = str(chosen.get("model") or "")
            self.bdf = str(chosen.get("pci") or "")
            return True
        elif wanted == "auto" and usb:
            self.card = "gc553g2"
            self.bdf = str(usb.get("port") or "")
            self.video_node = usb.get("video_node")
            return True

        if allow_missing:
            self.card = wanted if wanted != "auto" else "auto"
            self.bdf = self.config.bdf
            return True
        return False

    def step_doctor(self) -> StepResult:
        ctl = self._ctl_binary()
        cmd = [ctl, "doctor", "--json", "--verbose"] if ctl else []
        if self.config.dry_run:
            return StepResult("doctor", details={"planned": cmd})
        if not ctl:
            return StepResult(
                "doctor",
                status=STATUS_FAIL,
                error="everlive-ctl not found; run 'make' or install EverLive first",
            )
        res = self._run(cmd, timeout=25)
        self.doctor_raw = res.stdout or ""
        data = _json_slice(res.stdout or "")
        if data is None:
            return StepResult(
                "doctor",
                status=STATUS_FAIL,
                details={"returncode": res.returncode, "stderr": _tail(res.stderr)},
                error="everlive-ctl doctor did not return valid JSON",
            )
        self.doctor = data
        errors = _as_int(data.get("errors")) or 0
        warnings = _as_int(data.get("warnings")) or 0
        failing = [
            check
            for check in data.get("checks") or []
            if isinstance(check, dict) and check.get("status") == "fail"
        ]
        details = {
            "ok": bool(data.get("ok")),
            "errors": errors,
            "warnings": warnings,
            "failing_checks": failing,
        }
        if errors or not data.get("ok", False):
            return StepResult(
                "doctor", status=STATUS_FAIL, details=details, error=f"{errors} doctor error(s)"
            )
        return StepResult("doctor", details=details)

    def step_bind(self) -> StepResult:
        if self.config.coload:
            binary = self._vfio_binary()
            if self.config.dry_run:
                planned = [
                    [binary, "--card", e["model"], "--status", "--bdf", e["bdf"]]
                    for e in self.coload_cards
                ]
                return StepResult("bind", details={"coload": True, "planned_status": planned})
            if not binary:
                return StepResult("bind", status=STATUS_FAIL, error="everlive-vfio-bind not found")
            cards_details: List[Dict[str, Any]] = []
            for entry in self.coload_cards:
                status_cmd = [binary, "--card", entry["model"], "--status", "--bdf", entry["bdf"]]
                res = self._run(status_cmd, timeout=10)
                driver = _field_value(res.stdout, "Driver")
                if res.returncode == 0 and driver == "vfio-pci":
                    cards_details.append(
                        {"model": entry["model"], "bdf": entry["bdf"], "driver": driver}
                    )
                    continue
                bind_cmd = self._privileged(
                    [binary, "--card", entry["model"], "--bind", "--bdf", entry["bdf"]]
                )
                bind = self._run(bind_cmd, timeout=30)
                check = self._run(status_cmd, timeout=10)
                driver = _field_value(check.stdout, "Driver")
                cards_details.append(
                    {
                        "model": entry["model"],
                        "bdf": entry["bdf"],
                        "driver_after": driver,
                        "bind_output": _tail((bind.stdout or "") + (bind.stderr or "")),
                    }
                )
                if check.returncode != 0 or driver != "vfio-pci":
                    return StepResult(
                        "bind",
                        status=STATUS_FAIL,
                        details={"coload": True, "cards": cards_details},
                        error=(
                            f"{entry['model']} ({entry['bdf']}) is not bound to vfio-pci "
                            f"(driver: {driver or 'unknown'})"
                        ),
                    )
            return StepResult("bind", details={"coload": True, "cards": cards_details})

        if self.card == "gc553g2":
            return StepResult(
                "bind", status=STATUS_SKIP, details={"reason": "USB/UVC needs no VFIO"}
            )
        binary = self._vfio_binary()
        status_cmd = [binary, "--card", self.card, "--status"] if binary else []
        if self.bdf:
            status_cmd.extend(["--bdf", self.bdf])
        if self.config.dry_run:
            return StepResult("bind", details={"planned_status": status_cmd})
        if not binary:
            return StepResult(
                "bind",
                status=STATUS_FAIL,
                error="everlive-vfio-bind not found",
            )
        res = self._run(status_cmd, timeout=10)
        driver = _field_value(res.stdout, "Driver")
        if res.returncode == 0 and driver == "vfio-pci":
            return StepResult("bind", details={"driver": driver, "status": _tail(res.stdout)})

        bind_cmd = self._privileged(
            [binary, "--card", self.card, "--bind"] + (["--bdf", self.bdf] if self.bdf else [])
        )
        bind = self._run(bind_cmd, timeout=30)
        check = self._run(status_cmd, timeout=10)
        driver = _field_value(check.stdout, "Driver")
        details = {
            "status_before": _tail(res.stdout),
            "bind_output": _tail((bind.stdout or "") + (bind.stderr or "")),
            "driver_after": driver,
        }
        if check.returncode == 0 and driver == "vfio-pci":
            return StepResult("bind", details=details)
        return StepResult(
            "bind",
            status=STATUS_FAIL,
            details=details,
            error=f"card is not bound to vfio-pci (driver: {driver or 'unknown'})",
        )

    def step_start_engine(self) -> StepResult:
        if self.config.coload:
            planned_cmds: List[Dict[str, Any]] = []
            for entry in self.coload_cards:
                binary = everlive_multi.find_engine_binary(entry["model"])
                planned_binary = binary
                if not planned_binary and self.config.dry_run:
                    bin_entry = everlive_multi.ENGINE_BINARIES.get(entry["model"])
                    planned_binary = bin_entry[1] if bin_entry else entry["model"]
                if planned_binary:
                    cmd, env = everlive_multi.build_engine_command(
                        {"model": entry["model"], "pci": entry["bdf"]},
                        planned_binary,
                        socket=entry["socket"],
                        shm_name=entry["shm_name"],
                        headless=True,
                    )
                else:
                    cmd, env = [], {}
                planned_cmds.append(
                    {
                        "model": entry["model"],
                        "bdf": entry["bdf"],
                        "planned": cmd,
                        "env": env,
                    }
                )
            if self.config.dry_run:
                return StepResult("start_engine", details={"coload": True, "cards": planned_cmds})

            started_details: List[Dict[str, Any]] = []
            for entry, plan_info in zip(self.coload_cards, planned_cmds, strict=True):
                try:
                    hello = everlive_client.probe(path=entry["socket"])
                except Exception:
                    hello = None
                if hello:
                    started_details.append(
                        {
                            "model": entry["model"],
                            "bdf": entry["bdf"],
                            "state": "already-running",
                            "pid": hello.get("pid"),
                            "socket": entry["socket"],
                        }
                    )
                    continue
                cmd = plan_info["planned"]
                env = plan_info["env"]
                if not cmd:
                    return StepResult(
                        "start_engine",
                        status=STATUS_FAIL,
                        details={"coload": True, "cards": started_details},
                        error=f"no {entry['model']} engine binary found (run make / make hwsuhd)",
                    )
                full_env = os.environ.copy()
                full_env.update(env)
                try:
                    log_file = open(entry["log_path"], "w", encoding="utf-8")
                except OSError:
                    log_file = None
                try:
                    proc = subprocess.Popen(
                        cmd,
                        env=full_env,
                        stdin=subprocess.DEVNULL,
                        stdout=log_file if log_file is not None else subprocess.DEVNULL,
                        stderr=subprocess.STDOUT,
                        start_new_session=True,
                    )  # nosec B603
                except OSError as exc:
                    return StepResult(
                        "start_engine",
                        status=STATUS_FAIL,
                        details={"coload": True, "cards": started_details},
                        error=f"failed to launch {entry['model']} engine: {exc}",
                    )
                finally:
                    if log_file is not None:
                        log_file.close()
                entry["proc"] = proc
                entry["command"] = cmd
                deadline = time.monotonic() + self.config.startup_timeout
                ready = False
                while time.monotonic() < deadline:
                    if proc.poll() is not None:
                        return StepResult(
                            "start_engine",
                            status=STATUS_FAIL,
                            details={
                                "coload": True,
                                "model": entry["model"],
                                "pid": proc.pid,
                                "log": entry["log_path"],
                            },
                            error=(
                                f"{entry['model']} engine exited during startup "
                                f"(code {proc.returncode})"
                            ),
                        )
                    if everlive_client.probe(path=entry["socket"]) is not None:
                        ready = True
                        break
                    time.sleep(0.2)
                if not ready:
                    return StepResult(
                        "start_engine",
                        status=STATUS_FAIL,
                        details={
                            "coload": True,
                            "model": entry["model"],
                            "pid": proc.pid,
                            "log": entry["log_path"],
                        },
                        error=(
                            f"{entry['model']} control socket {entry['socket']} "
                            f"did not appear within {self.config.startup_timeout:.0f}s"
                        ),
                    )
                started_details.append(
                    {
                        "model": entry["model"],
                        "bdf": entry["bdf"],
                        "state": "started",
                        "pid": proc.pid,
                        "socket": entry["socket"],
                        "command": cmd,
                    }
                )
            return StepResult("start_engine", details={"coload": True, "cards": started_details})

        if self.card == "gc553g2":
            return StepResult(
                "start_engine", status=STATUS_SKIP, details={"reason": "kernel uvcvideo driver"}
            )
        binary = everlive_multi.find_engine_binary(self.card)
        node = self._primary_loopback_node()
        extra_args = ["--v4l2", node]
        if self.card == "gc570d" and 2 in self.config.inputs:
            second = LOOPBACK_NODES["gc570d"][1]
            extra_args.extend(["--v4l2-2", second])
        cmd: List[str] = []
        env: Dict[str, str] = {}
        planned_binary = binary
        if not planned_binary and self.config.dry_run:
            bin_entry = everlive_multi.ENGINE_BINARIES.get(self.card)
            planned_binary = bin_entry[1] if bin_entry else self.card
        if planned_binary:
            cmd, env = everlive_multi.build_engine_command(
                {"model": self.card, "pci": self.bdf},
                planned_binary,
                socket=everlive_client.socket_path(),
                headless=True,
                extra_args=extra_args,
            )
        if self.config.dry_run:
            return StepResult("start_engine", details={"planned": cmd, "env": env})

        try:
            hello = everlive_client.probe()
        except Exception:  # pragma: no cover - client never raises by contract
            hello = None
        if hello:
            return StepResult(
                "start_engine",
                details={
                    "state": "already-running",
                    "card": hello.get("card"),
                    "pid": hello.get("pid"),
                },
            )

        if not binary:
            return StepResult(
                "start_engine",
                status=STATUS_FAIL,
                error=f"no {self.card} engine binary found (run make / make hwsuhd)",
            )

        self.engine_log = os.path.join(self.logs_dir, f"engine-{self.card}.log")
        full_env = os.environ.copy()
        full_env.update(env)
        try:
            log_file = open(self.engine_log, "w", encoding="utf-8")
        except OSError:
            log_file = None
        try:
            proc = subprocess.Popen(
                cmd,
                env=full_env,
                stdin=subprocess.DEVNULL,
                stdout=log_file if log_file is not None else subprocess.DEVNULL,
                stderr=subprocess.STDOUT,
                start_new_session=True,
            )  # nosec B603
        except OSError as exc:
            return StepResult(
                "start_engine", status=STATUS_FAIL, error=f"failed to launch engine: {exc}"
            )
        finally:
            if log_file is not None:
                log_file.close()
        self._engine_proc = proc
        self._engine_command = cmd

        deadline = time.monotonic() + self.config.startup_timeout
        while time.monotonic() < deadline:
            if proc.poll() is not None:
                return StepResult(
                    "start_engine",
                    status=STATUS_FAIL,
                    details={"pid": proc.pid, "log": self.engine_log},
                    error=f"engine exited during startup (code {proc.returncode}): {self._log_tail()}",
                )
            if everlive_client.probe() is not None:
                return StepResult(
                    "start_engine", details={"state": "started", "pid": proc.pid, "command": cmd}
                )
            time.sleep(0.2)
        return StepResult(
            "start_engine",
            status=STATUS_FAIL,
            details={"pid": proc.pid, "log": self.engine_log},
            error=f"control socket did not appear within {self.config.startup_timeout:.0f}s",
        )

    def step_shm_heartbeat(self) -> StepResult:
        if self.config.coload:
            if self.config.dry_run:
                return StepResult(
                    "shm_heartbeat",
                    details={
                        "coload": True,
                        "planned": [e["socket"] for e in self.coload_cards],
                    },
                )
            cards_hb: List[Dict[str, Any]] = []
            for entry in self.coload_cards:
                st = self._wait_for_status(
                    self.config.heartbeat_timeout, socket_path=entry["socket"]
                )
                if not self._status_is_live(st):
                    return StepResult(
                        "shm_heartbeat",
                        status=STATUS_FAIL,
                        details={"coload": True, "model": entry["model"], "status": st},
                        error=f"{entry['model']} engine did not report a live signal/frame heartbeat",
                    )
                entry["status"] = st
                cards_hb.append(
                    {"model": entry["model"], "bdf": entry["bdf"], **_status_summary(st)}
                )
            return StepResult("shm_heartbeat", details={"coload": True, "cards": cards_hb})

        if self.card == "gc553g2":
            return StepResult(
                "shm_heartbeat", status=STATUS_SKIP, details={"reason": "UVC has no SHM heartbeat"}
            )
        if self.config.dry_run:
            return StepResult("shm_heartbeat", details={"planned": "status.get polling"})
        status = self._wait_for_status(self.config.heartbeat_timeout)
        if not self._status_is_live(status):
            return StepResult(
                "shm_heartbeat",
                status=STATUS_FAIL,
                details={"status": status},
                error="engine did not report a live signal/frame heartbeat",
            )
        self.status = status
        return StepResult("shm_heartbeat", details=_status_summary(status))

    def _primary_loopback_node(self) -> str:
        nodes = LOOPBACK_NODES.get(self.card, ("/dev/video10",))
        return nodes[0]

    def _node_candidates(self, input_index: int) -> List[str]:
        if self.card == "gc553g2":
            return [self.video_node] if self.video_node else []
        loopback = list(LOOPBACK_NODES.get(self.card, ()))
        if self.card == "gc570d":
            if 1 <= input_index <= len(loopback):
                primary = [loopback[input_index - 1]]
            else:
                primary = loopback
        else:
            primary = loopback[:1]
        profile = card_profile.static_profile(self.card)
        preload_nodes = list(profile.preload_nodes)
        if self.card == "gc570d" and 1 <= input_index <= len(preload_nodes):
            preload_nodes = [preload_nodes[input_index - 1]]
        return primary + [node for node in preload_nodes if node not in primary]

    @staticmethod
    def _node_available(path: str) -> bool:
        return os.path.exists(path)

    def step_verify_node(self) -> StepResult:
        if self.config.coload:
            if self.config.dry_run:
                planned = {
                    f"{e['model']}:{e['bdf']}": {
                        str(idx): [e["preload_nodes"][idx - 1]]
                        for idx in e["inputs"]
                        if 1 <= idx <= len(e["preload_nodes"])
                    }
                    for e in self.coload_cards
                }
                return StepResult("verify_node", details={"coload": True, "planned": planned})
            v4l2_ctl = shutil.which("v4l2-ctl")
            checks: Dict[str, Any] = {}
            missing: List[str] = []
            for entry in self.coload_cards:
                preload_nodes = entry["preload_nodes"]
                entry_nodes: Dict[int, str] = {}
                for idx in entry["inputs"]:
                    if 1 <= idx <= len(preload_nodes):
                        node = preload_nodes[idx - 1]
                        if self._node_available(node):
                            entry_nodes[idx] = node
                        else:
                            missing.append(node)
                    else:
                        missing.append(f"{entry['model']} input {idx}")
                entry["nodes"] = entry_nodes
                for idx, node in entry_nodes.items():
                    key = f"{entry['model']}:input{idx}"
                    if not v4l2_ctl:
                        checks[key] = {"node": node, "v4l2_ctl": "not installed"}
                        continue
                    res = self._run([v4l2_ctl, "-d", node, "--info"], timeout=10)
                    checks[key] = {
                        "node": node,
                        "returncode": res.returncode,
                        "output": _tail(res.stdout or res.stderr, 600),
                    }
                    if res.returncode != 0:
                        return StepResult(
                            "verify_node",
                            status=STATUS_FAIL,
                            details={"coload": True, "inputs": checks},
                            error=f"v4l2-ctl rejected {node}",
                        )
            if missing:
                return StepResult(
                    "verify_node",
                    status=STATUS_FAIL,
                    details={"coload": True, "missing": missing, "inputs": checks},
                    error="no V4L2 preload node for one or more co-load inputs",
                )
            return StepResult("verify_node", details={"coload": True, "inputs": checks})

        if self.config.dry_run:
            planned = {str(index): self._node_candidates(index) for index in self.config.inputs}
            return StepResult("verify_node", details={"planned": planned})
        if not self.card or self.card == "auto":
            return StepResult("verify_node", status=STATUS_FAIL, error="no capture card selected")
        nodes: Dict[int, str] = {}
        missing: List[str] = []
        for index in self.config.inputs:
            candidates = self._node_candidates(index)
            chosen = next((node for node in candidates if self._node_available(node)), None)
            if chosen is None:
                missing.extend(candidates or [f"input {index}"])
            else:
                nodes[index] = chosen
        if missing:
            return StepResult(
                "verify_node",
                status=STATUS_FAIL,
                details={"missing": missing, "inputs": nodes},
                error="no V4L2 loopback/LD_PRELOAD node for the requested input(s)",
            )
        self.input_nodes = nodes
        self.video_node = nodes.get(min(nodes))
        v4l2_ctl = shutil.which("v4l2-ctl")
        checks: Dict[str, Any] = {}
        for index, node in nodes.items():
            if not v4l2_ctl:
                checks[str(index)] = {"node": node, "v4l2_ctl": "not installed"}
                continue
            res = self._run([v4l2_ctl, "-d", node, "--info"], timeout=10)
            checks[str(index)] = {
                "node": node,
                "returncode": res.returncode,
                "output": _tail(res.stdout or res.stderr, 600),
            }
            if res.returncode != 0:
                return StepResult(
                    "verify_node",
                    status=STATUS_FAIL,
                    details=checks,
                    error=f"v4l2-ctl rejected {node}",
                )
        return StepResult("verify_node", details={"inputs": checks})

    def step_capture(self) -> StepResult:
        if self.config.coload:
            if self.config.dry_run:
                return StepResult(
                    "capture",
                    details={"coload": True, "planned": "concurrent multi-card status polling"},
                )
            first_map: Dict[str, Optional[dict]] = {}
            latest_map: Dict[str, Optional[dict]] = {}
            for entry in self.coload_cards:
                st = self._status(socket_path=entry["socket"]) or entry.get("status")
                if st is None:
                    return StepResult(
                        "capture",
                        status=STATUS_FAIL,
                        error=f"no status.get response while capturing on {entry['model']}",
                    )
                first_map[entry["socket"]] = st
                latest_map[entry["socket"]] = st

            deadline = time.monotonic() + max(0.0, self.config.duration)
            while time.monotonic() < deadline:
                time.sleep(min(0.5, max(0.0, deadline - time.monotonic())))
                for entry in self.coload_cards:
                    st = self._status(socket_path=entry["socket"])
                    if st is not None:
                        latest_map[entry["socket"]] = st

            cards_cap: List[Dict[str, Any]] = []
            for entry in self.coload_cards:
                sock = entry["socket"]
                first = first_map[sock]
                latest = latest_map[sock]
                entry["status"] = latest
                start_frames = self._frame_count(first)
                end_frames = self._frame_count(latest)
                signal = latest.get("signal") if isinstance(latest.get("signal"), dict) else {}
                streaming = bool(latest.get("streaming"))
                det = {
                    "model": entry["model"],
                    "bdf": entry["bdf"],
                    **_status_summary(latest),
                    "frames_start": start_frames,
                    "frames_end": end_frames,
                }
                cards_cap.append(det)
                if not signal.get("locked") and not streaming:
                    return StepResult(
                        "capture",
                        status=STATUS_FAIL,
                        details={"coload": True, "cards": cards_cap},
                        error=f"no locked HDMI signal and {entry['model']} is not streaming",
                    )
                if (
                    start_frames is not None
                    and end_frames is not None
                    and end_frames <= start_frames
                ):
                    return StepResult(
                        "capture",
                        status=STATUS_FAIL,
                        details={"coload": True, "cards": cards_cap},
                        error=f"frame counter did not advance during capture on {entry['model']}",
                    )
            return StepResult("capture", details={"coload": True, "cards": cards_cap})

        if self.config.dry_run:
            return StepResult("capture", details={"planned": "v4l2/status frame progression"})
        if self.card == "gc553g2":
            return self._capture_uvc()
        first = self._status() or self.status
        if first is None:
            return StepResult(
                "capture", status=STATUS_FAIL, error="no status.get response while capturing"
            )
        start_frames = self._frame_count(first)
        latest = first
        deadline = time.monotonic() + max(0.0, self.config.duration)
        while time.monotonic() < deadline:
            time.sleep(min(0.5, max(0.0, deadline - time.monotonic())))
            status = self._status()
            if status is not None:
                latest = status
        if latest is first and self.config.duration > 0:
            status = self._status()
            if status is not None:
                latest = status
        self.status = latest
        end_frames = self._frame_count(latest)
        signal = latest.get("signal") if isinstance(latest.get("signal"), dict) else {}
        streaming = bool(latest.get("streaming"))
        details = _status_summary(latest)
        details.update({"frames_start": start_frames, "frames_end": end_frames})
        if not signal.get("locked") and not streaming:
            return StepResult(
                "capture",
                status=STATUS_FAIL,
                details=details,
                error="no locked HDMI signal and engine is not streaming",
            )
        if start_frames is not None and end_frames is not None and end_frames <= start_frames:
            return StepResult(
                "capture",
                status=STATUS_FAIL,
                details=details,
                error="frame counter did not advance during capture",
            )
        return StepResult("capture", details=details)

    def _capture_uvc(self) -> StepResult:
        node = self.video_node or next(iter(self.input_nodes.values()), "")
        ffmpeg = shutil.which("ffmpeg")
        if not node:
            return StepResult("capture", status=STATUS_FAIL, error="GC553G2 video node not found")
        cmd = [
            ffmpeg or "ffmpeg",
            "-hide_banner",
            "-loglevel",
            "error",
            "-f",
            "v4l2",
            "-i",
            node,
            "-frames:v",
            "1",
            "-f",
            "null",
            "-",
        ]
        if not ffmpeg:
            return StepResult("capture", status=STATUS_FAIL, error="ffmpeg not found")
        res = self._run(cmd, timeout=max(10.0, self.config.duration + 10.0))
        details = {"node": node, "command": cmd, "returncode": res.returncode}
        if res.returncode != 0:
            details["stderr"] = _tail(res.stderr)
            return StepResult(
                "capture",
                status=STATUS_FAIL,
                details=details,
                error="ffmpeg could not read a UVC frame",
            )
        return StepResult("capture", details=details)

    def _find_audio_source(self) -> Optional[str]:
        pactl = shutil.which("pactl")
        if pactl:
            res = self._run([pactl, "list", "short", "sources"], timeout=5)
            if res.returncode == 0:
                candidates = []
                for line in (res.stdout or "").splitlines():
                    parts = line.split("\t")
                    name = parts[1] if len(parts) > 1 else ""
                    if "everlive" in name.lower():
                        candidates.append(name)
                monitors = [name for name in candidates if name.endswith(".monitor")]
                if monitors:
                    return monitors[0]
                if candidates:
                    return candidates[0]
        return None

    def step_record(self) -> StepResult:
        if not self.config.record:
            return StepResult("record", status=STATUS_SKIP, details={"reason": "--no-record"})
        if self.config.dry_run:
            return StepResult("record", details={"planned": "ffmpeg capture"})
        ffmpeg = shutil.which("ffmpeg")
        if not ffmpeg:
            return StepResult("record", status=STATUS_FAIL, error="ffmpeg not found")
        if self.config.coload:
            encoder = everlive_recorder.resolve_encoder("auto")
            stamp = everlive_multi.take_stamp()
            files: List[str] = []
            details: Dict[str, Any] = {
                "coload": True,
                "take_stamp": stamp,
                "encoder": encoder,
                "files": files,
            }
            for entry in self.coload_cards:
                model = entry["model"]
                bdf = entry["bdf"]
                profile = card_profile.static_profile(model)
                preload = find_preload_library(profile)
                st = entry.get("status") or self._status(socket_path=entry["socket"])
                width, height, source_fps, _locked = everlive_multi.signal_geometry(st)
                if profile.input_count > 1:
                    width, height, source_fps = everlive_multi.FALLBACK_GEOMETRY
                nodes_map = entry.get("nodes") or {}
                if not nodes_map:
                    return StepResult(
                        "record",
                        status=STATUS_FAIL,
                        details=details,
                        error=f"no verified V4L2 node to record for {model}",
                    )
                for index, node in sorted(nodes_map.items()):
                    rec_fps = everlive_recorder.resolve_recording_fps("auto", source_fps=source_fps)
                    filename = everlive_multi.take_filename_for(
                        model, bdf, index - 1, stamp, rec_fps, "mkv"
                    )
                    audio_source = (
                        card_profile.card_audio_source(model, bdf, input_index=index - 1)
                        if self.config.audio
                        else None
                    )
                    plan = everlive_recorder.build_recording_plan(
                        output_dir=self.config.output_dir,
                        model=model,
                        duo_input=index - 1,
                        vfio_mode=True,
                        v4l2_device=node,
                        preload_library=preload,
                        shm_name=entry["shm_name"],
                        width=width,
                        height=height,
                        source_fps=source_fps,
                        fps_setting="60",
                        source_setting="shm",
                        encoder_setting="auto",
                        quality_setting="high",
                        container_format="mkv",
                        audio_source=audio_source,
                        resolved_encoder=encoder,
                        filename=filename,
                        ffmpeg_bin=ffmpeg,
                    )
                    plan.cmd[-1:-1] = ["-t", f"{self.config.duration:.3f}"]
                    res = self._run(
                        plan.cmd,
                        timeout=max(30.0, self.config.duration + 60.0),
                        env={**os.environ, **plan.env},
                    )
                    if res.returncode != 0:
                        details["stderr"] = _tail(res.stderr)
                        details["command"] = plan.cmd
                        return StepResult(
                            "record",
                            status=STATUS_FAIL,
                            details=details,
                            error=f"ffmpeg failed for {model} input {index} with code {res.returncode}",
                        )
                    files.append(plan.output_path)
            self.recorded_files = files
            self.artifacts.extend(files)
            details["files"] = files
            return StepResult("record", details=details)

        if not self.input_nodes:
            return StepResult("record", status=STATUS_FAIL, error="no verified V4L2 node to record")
        if self.status is None:
            self.status = self._status()
        width, height, source_fps, _locked = everlive_multi.signal_geometry(self.status)
        encoder = everlive_recorder.resolve_encoder("auto")
        audio_source = self._find_audio_source() if self.config.audio else None
        profile = card_profile.static_profile(self.card)
        files: List[str] = []
        details: Dict[str, Any] = {"encoder": encoder, "audio_source": audio_source, "files": files}
        for index, node in sorted(self.input_nodes.items()):
            filename = f"qa-{self.card}-input{index}.mkv"
            preload = find_preload_library(profile) if node in profile.preload_nodes else None
            plan = everlive_recorder.build_recording_plan(
                output_dir=self.config.output_dir,
                model=self.card,
                duo_input=index - 1,
                vfio_mode=self.card != "gc553g2",
                v4l2_device=node,
                preload_library=preload,
                width=width,
                height=height,
                source_fps=source_fps,
                fps_setting="60",
                source_setting="shm",
                encoder_setting="auto",
                quality_setting="high",
                container_format="mkv",
                audio_source=audio_source,
                resolved_encoder=encoder,
                filename=filename,
                ffmpeg_bin=ffmpeg,
            )
            plan.cmd[-1:-1] = ["-t", f"{self.config.duration:.3f}"]
            res = self._run(
                plan.cmd,
                timeout=max(30.0, self.config.duration + 60.0),
                env={**os.environ, **plan.env},
            )
            if res.returncode != 0:
                details["stderr"] = _tail(res.stderr)
                details["command"] = plan.cmd
                return StepResult(
                    "record",
                    status=STATUS_FAIL,
                    details=details,
                    error=f"ffmpeg failed with code {res.returncode}",
                )
            files.append(plan.output_path)
        self.recorded_files = files
        self.artifacts.extend(files)
        details["files"] = files
        return StepResult("record", details=details)

    def step_verify_file(self) -> StepResult:
        if not self.config.record:
            return StepResult("verify_file", status=STATUS_SKIP, details={"reason": "--no-record"})
        if self.config.dry_run:
            return StepResult("verify_file", details={"planned": "ffprobe"})
        if not self.recorded_files:
            return StepResult("verify_file", status=STATUS_FAIL, error="no recorded file to verify")
        ffprobe = shutil.which("ffprobe")
        if not ffprobe:
            return StepResult("verify_file", status=STATUS_FAIL, error="ffprobe not found")
        files: List[Dict[str, Any]] = []
        errors: List[str] = []
        for path in self.recorded_files:
            if not os.path.isfile(path) or os.path.getsize(path) == 0:
                errors.append(f"{path}: missing or empty")
                files.append({"path": path, "error": "missing or empty"})
                continue
            cmd = [
                ffprobe,
                "-v",
                "error",
                "-show_entries",
                "format=duration:"
                "stream=codec_type,codec_name,width,height,r_frame_rate,channels,sample_rate",
                "-of",
                "json",
                path,
            ]
            res = self._run(cmd, timeout=20)
            data = _json_slice(res.stdout or "")
            if res.returncode != 0 or data is None:
                errors.append(f"{path}: ffprobe failed")
                files.append({"path": path, "error": _tail(res.stderr or res.stdout, 400)})
                continue
            try:
                duration = float((data.get("format") or {}).get("duration") or 0.0)
            except (TypeError, ValueError):
                duration = 0.0
            streams = [item for item in data.get("streams") or [] if isinstance(item, dict)]
            video = next((item for item in streams if item.get("codec_type") == "video"), None)
            audio = next((item for item in streams if item.get("codec_type") == "audio"), None)
            entry = {
                "path": path,
                "duration_s": duration,
                "video": video,
                "audio": audio,
            }
            files.append(entry)
            if duration <= 0:
                errors.append(f"{path}: zero duration")
            if video is None:
                errors.append(f"{path}: no video stream")
            if self.config.audio and audio is None:
                errors.append(f"{path}: no audio stream")
        details = {"files": files}
        if errors:
            return StepResult(
                "verify_file",
                status=STATUS_FAIL,
                details=details,
                error="; ".join(errors),
            )
        return StepResult("verify_file", details=details)

    def step_audio_route(self) -> StepResult:
        if not self.config.audio:
            return StepResult("audio_route", status=STATUS_SKIP, details={"reason": "--audio"})
        if self.config.dry_run:
            return StepResult("audio_route", details={"planned": "pactl/pw-dump"})
        matches: List[str] = []
        commands: List[List[str]] = []
        pactl = shutil.which("pactl")
        if pactl:
            for topic in ("sources", "sinks"):
                cmd = [pactl, "list", "short", topic]
                commands.append(cmd)
                res = self._run(cmd, timeout=5)
                for line in (res.stdout or "").splitlines():
                    low = line.lower()
                    if "everlive" in low or "gc570d" in low:
                        matches.append(line.strip())
        if not matches:
            pw_dump = shutil.which("pw-dump")
            if pw_dump:
                cmd = [pw_dump]
                commands.append(cmd)
                res = self._run(cmd, timeout=10)
                if "everlive" in (res.stdout or "").lower():
                    matches.append("pw-dump reported an EverLive audio node")
        details = {"commands": commands, "matches": matches}
        if not matches:
            return StepResult(
                "audio_route",
                status=STATUS_FAIL,
                details=details,
                error="no EverLive PipeWire/PulseAudio node found",
            )
        return StepResult("audio_route", details=details)

    def step_suspend(self) -> StepResult:
        if not self.config.suspend:
            return StepResult("suspend", status=STATUS_SKIP, details={"reason": "not requested"})
        rtcwake = shutil.which("rtcwake")
        systemctl = shutil.which("systemctl")
        if rtcwake:
            cmd = [rtcwake, "-m", "mem", "-s", "5"]
            method = "rtcwake"
        elif systemctl:
            cmd = [systemctl, "suspend"]
            method = "systemctl"
        else:
            cmd = []
            method = ""
        if self.config.dry_run:
            return StepResult("suspend", details={"planned": cmd, "method": method})
        if not cmd:
            return StepResult(
                "suspend",
                status=STATUS_FAIL,
                error="neither rtcwake nor systemctl is available for the suspend check",
            )
        res = self._run(self._privileged(cmd), timeout=60)
        if res.returncode != 0:
            return StepResult(
                "suspend",
                status=STATUS_FAIL,
                details={"returncode": res.returncode, "stderr": _tail(res.stderr)},
                error="suspend/resume command failed",
            )
        status = self._wait_for_status(self.config.heartbeat_timeout)
        if not self._status_is_live(status):
            return StepResult(
                "suspend",
                status=STATUS_FAIL,
                details={"status": status},
                error="engine heartbeat did not recover after resume",
            )
        return StepResult("suspend", details={"resumed": True, **_status_summary(status)})

    def step_unplug(self) -> StepResult:
        if not self.config.unplug:
            return StepResult("unplug", status=STATUS_SKIP, details={"reason": "not requested"})
        if self.card == "gc553g2":
            return StepResult(
                "unplug",
                status=STATUS_SKIP,
                details={"reason": "USB hot-unplug requires a physical re-plug"},
            )
        binary = self._vfio_binary()
        restore = (
            self._privileged(
                [binary, "--card", self.card, "--restore"]
                + (["--bdf", self.bdf] if self.bdf else [])
            )
            if binary
            else []
        )
        rebind = (
            self._privileged(
                [binary, "--card", self.card, "--bind"] + (["--bdf", self.bdf] if self.bdf else [])
            )
            if binary
            else []
        )
        if self.config.dry_run:
            return StepResult("unplug", details={"planned": [restore, rebind]})
        if not binary:
            return StepResult("unplug", status=STATUS_FAIL, error="everlive-vfio-bind not found")
        if self._engine_proc is None or self._engine_proc.poll() is not None:
            return StepResult(
                "unplug",
                status=STATUS_SKIP,
                details={
                    "reason": (
                        "no harness-owned engine; refusing to unbind the card under an "
                        "external EverLive session"
                    )
                },
            )

        stopped = self._stop_owned_engine()
        self._engine_proc = None
        first = self._run(restore, timeout=30)
        time.sleep(1.0)
        second = self._run(rebind, timeout=30)
        time.sleep(1.0)
        details: Dict[str, Any] = {
            "stopped_returncode": stopped,
            "restore": _tail((first.stdout or "") + (first.stderr or "")),
            "rebind": _tail((second.stdout or "") + (second.stderr or "")),
        }
        if first.returncode != 0 or second.returncode != 0:
            return StepResult(
                "unplug",
                status=STATUS_FAIL,
                details=details,
                error="driver unbind/rebind failed",
            )

        ctl = self._ctl_binary()
        if ctl:
            detect = self._run([ctl, "detect"], timeout=15)
            details["detect_returncode"] = detect.returncode
            details["detect_output"] = _tail(detect.stdout or detect.stderr, 1200)
            if detect.returncode != 0:
                return StepResult(
                    "unplug",
                    status=STATUS_FAIL,
                    details=details,
                    error="card was not re-detected after driver re-plug",
                )

        restart = self.step_start_engine()
        details["restart"] = restart.to_dict()
        if restart.status != STATUS_PASS:
            return StepResult(
                "unplug",
                status=STATUS_FAIL,
                details=details,
                error=restart.error or "engine did not restart after driver re-plug",
            )
        status = self._wait_for_status(self.config.heartbeat_timeout)
        if not self._status_is_live(status):
            return StepResult(
                "unplug",
                status=STATUS_FAIL,
                details={"status": status, **details},
                error="engine heartbeat did not recover after driver re-plug",
            )
        capture = self.step_capture()
        details["capture"] = capture.to_dict()
        if capture.status != STATUS_PASS:
            return StepResult(
                "unplug",
                status=STATUS_FAIL,
                details=details,
                error=capture.error or "capture did not recover after driver re-plug",
            )
        return StepResult("unplug", details=details)

    def _stop_proc(self, proc: Optional[subprocess.Popen]) -> Optional[int]:
        if proc is None:
            return None
        if proc.poll() is not None:
            return proc.returncode
        try:
            os.killpg(os.getpgid(proc.pid), signal_module.SIGINT)
        except OSError:
            try:
                proc.terminate()
            except OSError:
                pass
        try:
            proc.wait(timeout=5)
        except subprocess.TimeoutExpired:
            try:
                os.killpg(os.getpgid(proc.pid), signal_module.SIGTERM)
            except OSError:
                pass
            try:
                proc.wait(timeout=3)
            except subprocess.TimeoutExpired:
                try:
                    os.killpg(os.getpgid(proc.pid), signal_module.SIGKILL)
                except OSError:
                    pass
                try:
                    proc.wait(timeout=2)
                except subprocess.TimeoutExpired:
                    pass
        return proc.returncode

    def _stop_owned_engine(self) -> Optional[int]:
        return self._stop_proc(self._engine_proc)

    def step_shutdown(self) -> StepResult:
        if self.config.coload:
            stopped: List[Dict[str, Any]] = []
            for entry in self.coload_cards:
                proc = entry.get("proc")
                if proc is None:
                    continue
                if proc.poll() is not None:
                    stopped.append(
                        {"model": entry["model"], "pid": proc.pid, "already_exited": True}
                    )
                else:
                    rc = self._stop_proc(proc)
                    stopped.append({"model": entry["model"], "pid": proc.pid, "returncode": rc})
                entry["proc"] = None
            if not stopped:
                return StepResult(
                    "shutdown", status=STATUS_SKIP, details={"reason": "no harness-owned engine"}
                )
            return StepResult("shutdown", details={"coload": True, "engines": stopped})

        proc = self._engine_proc
        if proc is None:
            return StepResult(
                "shutdown", status=STATUS_SKIP, details={"reason": "no harness-owned engine"}
            )
        if proc.poll() is not None:
            return StepResult("shutdown", details={"pid": proc.pid, "already_exited": True})
        returncode = self._stop_owned_engine()
        return StepResult("shutdown", details={"pid": proc.pid, "returncode": returncode})

    def step_collect_logs(self) -> StepResult:
        collected: List[str] = []
        try:
            if self.doctor_raw:
                path = os.path.join(self.logs_dir, "doctor.json")
                with open(path, "w", encoding="utf-8") as handle:
                    handle.write(self.doctor_raw.rstrip() + "\n")
                collected.append(path)
            if self.detect_output:
                path = os.path.join(self.logs_dir, "detect.txt")
                with open(path, "w", encoding="utf-8") as handle:
                    handle.write(self.detect_output.rstrip() + "\n")
                collected.append(path)
        except OSError as exc:
            return StepResult("collect_logs", status=STATUS_FAIL, error=str(exc))

        journalctl = shutil.which("journalctl")
        if journalctl:
            res = self._run(
                [journalctl, "--user", "-u", "everlive.service", "-n", "200", "--no-pager"],
                timeout=15,
            )
            if res.returncode == 0 and res.stdout:
                path = os.path.join(self.logs_dir, "journalctl-everlive.log")
                try:
                    with open(path, "w", encoding="utf-8") as handle:
                        handle.write(res.stdout)
                    collected.append(path)
                except OSError:
                    pass
        if self.engine_log and os.path.isfile(self.engine_log):
            collected.append(self.engine_log)
        for entry in self.coload_cards:
            lp = entry.get("log_path")
            if lp and os.path.isfile(lp) and lp not in collected:
                collected.append(lp)
        self.artifacts.extend(collected)
        return StepResult(
            "collect_logs",
            details={"directory": self.logs_dir, "files": collected},
        )

    # -- orchestration -----------------------------------------------------

    def _pipeline(self) -> List[tuple]:
        return [
            ("detect", self.step_detect),
            ("doctor", self.step_doctor),
            ("bind", self.step_bind),
            ("start_engine", self.step_start_engine),
            ("shm_heartbeat", self.step_shm_heartbeat),
            ("verify_node", self.step_verify_node),
            ("capture", self.step_capture),
            ("record", self.step_record),
            ("verify_file", self.step_verify_file),
            ("audio_route", self.step_audio_route),
            ("suspend", self.step_suspend),
            ("unplug", self.step_unplug),
            ("shutdown", self.step_shutdown),
            ("collect_logs", self.step_collect_logs),
        ]

    def _execute(self, name: str, func: Callable[[], StepResult]) -> None:
        started = time.monotonic()
        try:
            result = func()
        except Exception as exc:  # keep the remaining cleanup steps running
            result = StepResult(name, status=STATUS_FAIL, error=f"{type(exc).__name__}: {exc}")
        result.name = name
        if result.status not in (STATUS_PASS, STATUS_FAIL, STATUS_SKIP):
            result.status = STATUS_FAIL
            result.error = result.error or f"invalid step status: {result.status}"
        result.duration_ms = int((time.monotonic() - started) * 1000)
        self.results.append(result)

    def run(self) -> Dict[str, Any]:
        executed = set()
        try:
            for name, func in self._pipeline():
                executed.add(name)
                self._execute(name, func)
        finally:
            for name, func in (
                ("shutdown", self.step_shutdown),
                ("collect_logs", self.step_collect_logs),
            ):
                if name not in executed:
                    self._execute(name, func)
        return self.build_report()

    @property
    def overall_status(self) -> str:
        if any(result.status == STATUS_FAIL for result in self.results):
            return STATUS_FAIL
        return STATUS_PASS

    def build_report(self) -> Dict[str, Any]:
        counts = {STATUS_PASS: 0, STATUS_FAIL: 0, STATUS_SKIP: 0}
        for result in self.results:
            counts[result.status] = counts.get(result.status, 0) + 1
        report = {
            "schema_version": SCHEMA_VERSION,
            "timestamp_utc": datetime.now(timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ"),
            "git_rev": _git_rev(),
            "overall_status": self.overall_status,
            "host": {
                "hostname": socket.gethostname(),
                "kernel": platform.release(),
                "os": platform.platform(),
                "python": platform.python_version(),
            },
            "card": {
                "model": self.card or self.config.card,
                "bdf": self.bdf or self.config.bdf,
                "tier": _card_tier(self.card),
                "coload": self.config.coload,
                "inputs": list(self.config.inputs),
                "duration_s": self.config.duration,
                "record": self.config.record,
                "audio": self.config.audio,
                "suspend": self.config.suspend,
                "unplug": self.config.unplug,
                "dry_run": self.config.dry_run,
            },
            "steps": [result.to_dict() for result in self.results],
            "artifacts": self.artifacts,
            "summary": {
                "overall_status": self.overall_status,
                "passed": counts.get(STATUS_PASS, 0),
                "failed": counts.get(STATUS_FAIL, 0),
                "skipped": counts.get(STATUS_SKIP, 0),
                "elapsed_s": round(time.monotonic() - self._started_at, 2),
            },
        }
        if self.config.coload:
            report["cards"] = [
                {
                    "model": e["model"],
                    "bdf": e["bdf"],
                    "tier": e["tier"],
                    "socket": e["socket"],
                    "shm_name": e["shm_name"],
                    "audio_tap": e["audio_tap"],
                    "audio_nodes": e["audio_nodes"],
                }
                for e in self.coload_cards
            ]
        return report

    def write_report(self, report: Dict[str, Any]) -> Optional[str]:
        text = json.dumps(report, indent=2, sort_keys=False) + "\n"
        if self.report_path == "-":
            print(text, end="")
            return None
        try:
            os.makedirs(os.path.dirname(self.report_path) or ".", exist_ok=True)
            with open(self.report_path, "w", encoding="utf-8") as handle:
                handle.write(text)
        except OSError as exc:
            print(f"error: could not write {self.report_path}: {exc}", file=sys.stderr)
            return None
        return self.report_path

    def _log_tail(self, lines: int = 8) -> str:
        if not self.engine_log:
            return ""
        try:
            with open(self.engine_log, "r", encoding="utf-8", errors="ignore") as handle:
                tail = [line.strip() for line in handle.read().splitlines() if line.strip()]
            return " | ".join(tail[-lines:])
        except OSError:
            return ""


def _as_int(value: Any) -> Optional[int]:
    try:
        return int(value)
    except (TypeError, ValueError):
        return None


def _field_value(text: str, field: str) -> str:
    for line in (text or "").splitlines():
        key, sep, value = line.partition(":")
        if sep and key.strip().lower() == field.lower():
            return value.strip()
    return ""


def _status_summary(status: Optional[dict]) -> Dict[str, Any]:
    if not isinstance(status, dict):
        return {}
    signal = status.get("signal") if isinstance(status.get("signal"), dict) else {}
    video = status.get("video") if isinstance(status.get("video"), dict) else {}
    v4l2 = status.get("v4l2") if isinstance(status.get("v4l2"), dict) else {}
    audio = status.get("audio") if isinstance(status.get("audio"), dict) else {}
    return {
        "pid": status.get("pid"),
        "streaming": status.get("streaming"),
        "signal": {
            "locked": signal.get("locked"),
            "width": signal.get("width"),
            "height": signal.get("height"),
            "rate_hz": signal.get("rate_hz"),
            "interlaced": signal.get("interlaced"),
        },
        "video": {"fps": video.get("fps"), "frames": video.get("frames")},
        "v4l2": {
            "path": v4l2.get("path"),
            "configured": v4l2.get("configured"),
            "frames": v4l2.get("frames"),
            "dropped": v4l2.get("dropped"),
        },
        "audio": {"state": audio.get("state"), "label": audio.get("label")},
    }


def _card_tier(model: str) -> str:
    return {
        "gc573": "Stable",
        "gc570d": "Stable",
        "hwsuhd": "Beta",
        "gc553g2": "Experimental",
    }.get(model, "Unknown")


def _git_rev() -> str:
    try:
        res = subprocess.run(
            ["git", "rev-parse", "--short", "HEAD"],
            capture_output=True,
            text=True,
            timeout=3,
            check=False,
        )  # nosec B603 B607
        return (res.stdout or "").strip()
    except (OSError, subprocess.SubprocessError):
        return ""


def _print_summary(
    report: Dict[str, Any], report_path: Optional[str], stream: Any = sys.stdout
) -> None:
    summary = report.get("summary") or {}
    card = report.get("card") or {}
    print(file=stream)
    print(
        f"EverLive QA — {card.get('model') or '?'} ({card.get('tier') or 'Unknown'})",
        file=stream,
    )
    print(f"{'STEP':<16} {'STATUS':<6} {'MS':>7}  DETAIL", file=stream)
    print("-" * 78, file=stream)
    for step in report.get("steps") or []:
        status = str(step.get("status") or "")
        detail = step.get("error") or ""
        if not detail:
            details = step.get("details") or {}
            if "reason" in details:
                detail = str(details["reason"])
            elif details:
                detail = ", ".join(str(key) for key in list(details)[:3])
        print(
            f"{step.get('name', ''):<16} {status:<6} {step.get('duration_ms', 0):>7}  {detail}",
            file=stream,
        )
    print("-" * 78, file=stream)
    print(
        f"overall_status: {summary.get('overall_status')}  "
        f"({summary.get('passed', 0)} pass, {summary.get('failed', 0)} fail, "
        f"{summary.get('skipped', 0)} skip; {summary.get('elapsed_s', 0)} s)",
        file=stream,
    )
    if report_path:
        print(f"report: {report_path}", file=stream)
    if report.get("artifacts"):
        print("artifacts:", file=stream)
        for artifact in report["artifacts"]:
            print(f"  {artifact}", file=stream)


def main(argv: Optional[Sequence[str]] = None) -> int:
    parser = build_parser()
    args = parser.parse_args(argv)
    config = config_from_args(args)
    harness = Harness(config)
    report = harness.run()
    report_path = harness.write_report(report)
    if config.json_path == "-":
        _print_summary(report, None, stream=sys.stderr)
    else:
        _print_summary(report, report_path)
    return 0 if harness.overall_status == STATUS_PASS else 1


if __name__ == "__main__":
    sys.exit(main())
