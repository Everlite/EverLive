#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-2.0-only
"""First-run onboarding state evaluation, checklist, and error recovery (#123, P6-4)."""

from __future__ import annotations

import dataclasses
import glob
import json
import os
import platform
import re
import shutil
import subprocess  # nosec B404
import sys
import tempfile
from typing import Dict, List, Optional, Sequence, Tuple

import app_integrations
import card_profile_data
import everlive_recorder

_VALID_BDF_RE = re.compile(r"^[0-9a-f]{4}:[0-9a-f]{2}:[0-9a-f]{2}\.[0-7]$")
_VALID_MODEL_RE = re.compile(r"^[a-z0-9_-]{1,32}$")

_PERMISSION_CHECK_IDS = (
    "kernel.iommu",
    "kernel.vfio_pci",
    "vfio.group_node",
    "user.video_group",
    "user.memlock",
    "ipc.runtime_dir",
    "ipc.framestore_shm",
)


@dataclasses.dataclass
class OnboardingStep:
    key: str
    title: str
    status: str  # "done" | "action" | "pending"
    detail: str
    fix: str = ""
    command: str = ""


@dataclasses.dataclass
class OnboardingState:
    needs_banner: bool
    headline: str
    summary: str
    primary_step: str
    steps: List[OnboardingStep]
    unbound_cards: List[Dict[str, Optional[str]]]


@dataclasses.dataclass
class RecoveryInfo:
    kind: str  # "engine_missing" | "permission" | "unbound" | "device_busy" | "engine_failed"
    title: str
    summary: str
    fix_command: str = ""
    fix_note: str = ""
    action_label: str = ""
    action_key: str = ""  # "bind" | "retry" | "doctor" | ""
    searched_paths: List[str] = dataclasses.field(default_factory=list)
    log_path: str = ""
    log_lines: List[str] = dataclasses.field(default_factory=list)


def resolve_everlive_ctl() -> str:
    tools_dir = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
    ctl_bin = os.path.join(tools_dir, "libeverlive-core", "everlive-ctl")
    if os.path.isfile(ctl_bin) and os.access(ctl_bin, os.X_OK):
        return ctl_bin
    return shutil.which("everlive-ctl") or "everlive-ctl"


def resolve_vfio_bind_helper() -> str:
    for candidate in (
        "/usr/local/libexec/everlive-vfio-bind",
        "/usr/libexec/everlive-vfio-bind",
    ):
        if os.path.isfile(candidate) and os.access(candidate, os.X_OK):
            return candidate
    repo_root = os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
    local = os.path.join(repo_root, "packaging", "libexec", "everlive-vfio-bind")
    if os.path.isfile(local) and os.access(local, os.X_OK):
        return local
    return "/usr/local/libexec/everlive-vfio-bind"


def resolve_setcap_helper() -> str:
    for candidate in (
        "/usr/local/libexec/everlive-setcap",
        "/usr/libexec/everlive-setcap",
    ):
        if os.path.isfile(candidate) and os.access(candidate, os.X_OK):
            return candidate
    repo_root = os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
    local = os.path.join(repo_root, "packaging", "libexec", "everlive-setcap")
    if os.path.isfile(local) and os.access(local, os.X_OK):
        return local
    return "/usr/local/libexec/everlive-setcap"


def bind_command_for_card(card: Dict[str, Optional[str]]) -> List[str]:
    model = str(card.get("model") or "").strip().lower()
    pci = str(card.get("pci") or "").strip().lower()
    if not _VALID_MODEL_RE.match(model) or not _VALID_BDF_RE.match(pci):
        return []
    return [resolve_vfio_bind_helper(), "--card", model, "--bdf", pci, "--bind"]


def run_doctor_json(
    ctl_bin: Optional[str] = None, timeout: float = 6.0
) -> Tuple[bool, List[Dict[str, str]], str]:
    """Run ``everlive-ctl doctor --json`` and return ``(ok, checks, error)``."""
    exe = ctl_bin or resolve_everlive_ctl()
    try:
        res = subprocess.run(  # nosec B603
            [exe, "doctor", "--json"],
            capture_output=True,
            text=True,
            timeout=timeout,
        )
    except (OSError, subprocess.SubprocessError) as exc:
        return False, [], f"Failed to run {exe} doctor: {exc}"

    raw = (res.stdout or "").strip()
    if not raw:
        err = (res.stderr or "").strip() or f"{exe} doctor exited with {res.returncode}"
        return False, [], err
    try:
        data = json.loads(raw)
    except json.JSONDecodeError as exc:
        return False, [], f"Invalid doctor JSON: {exc}"

    checks = data.get("checks") if isinstance(data, dict) else None
    if not isinstance(checks, list):
        return False, [], "Doctor JSON missing 'checks' list"
    norm: List[Dict[str, str]] = []
    for item in checks:
        if isinstance(item, dict):
            detail = str(item.get("detail") or item.get("summary") or "")
            norm.append(
                {
                    "id": str(item.get("id") or ""),
                    "status": str(item.get("status") or "").lower(),
                    "detail": detail,
                    "summary": detail,
                    "fix": str(item.get("fix") or ""),
                }
            )
    has_fail = any(c["status"] == "fail" for c in norm)
    return not has_fail, norm, ""


def run_doctor_text(
    ctl_bin: Optional[str] = None, timeout: float = 6.0
) -> Tuple[bool, str]:
    """Run ``everlive-ctl doctor --verbose`` and return ``(ok, output)``."""
    exe = ctl_bin or resolve_everlive_ctl()
    try:
        res = subprocess.run(  # nosec B603
            [exe, "doctor", "--verbose"],
            capture_output=True,
            text=True,
            timeout=timeout,
        )
    except (OSError, subprocess.SubprocessError) as exc:
        return False, f"Failed to run {exe} doctor: {exc}"
    output = (res.stdout or "") + (("\n" + res.stderr) if res.stderr else "")
    text = output.strip() or f"{exe} doctor exited with {res.returncode}"
    return res.returncode == 0, text


def engine_search_paths(
    binary_name: str,
    engine_dir: str,
    path_env: Optional[str] = None,
) -> List[str]:
    """Return the ordered list of paths searched for an engine binary."""
    candidates: List[str] = []
    if engine_dir:
        candidates.append(os.path.join(engine_dir, binary_name))
    raw_path = os.environ.get("PATH", "") if path_env is None else path_env
    for entry in raw_path.split(os.pathsep):
        if entry:
            candidates.append(os.path.join(entry, binary_name))
    for sys_dir in ("/usr/local/bin", "/usr/bin"):
        candidates.append(os.path.join(sys_dir, binary_name))
    seen = set()
    unique: List[str] = []
    for cand in candidates:
        norm = os.path.normpath(cand)
        if norm not in seen:
            seen.add(norm)
            unique.append(norm)
    return unique


def install_command_for_model(model: str) -> str:
    """Return the install command for the given card model's userspace engine."""
    if str(model or "").strip().lower() == "hwsuhd":
        return "make hwsuhd && sudo make install-hws"
    return "sudo ./install.sh"


def describe_missing_engine(
    binary_name: str,
    engine_dir: str,
    model: str = "gc573",
    path_env: Optional[str] = None,
) -> RecoveryInfo:
    """Build a structured recovery notice when the userspace engine is missing."""
    searched = engine_search_paths(binary_name, engine_dir, path_env=path_env)
    install_cmd = install_command_for_model(model)
    if str(model or "").strip().lower() == "hwsuhd":
        note = "From the repo root, build and install the opt-in HWS UHD engine."
    else:
        note = "From the repo root, run sudo ./install.sh (or make && sudo make install)."
    return RecoveryInfo(
        kind="engine_missing",
        title="Userspace Engine Missing",
        summary=(
            f"Could not find executable '{binary_name}' in {len(searched)} searched location(s)."
        ),
        fix_command=install_cmd,
        fix_note=note,
        action_label="Run Diagnostics",
        action_key="doctor",
        searched_paths=searched,
    )


def read_log_tail(log_path: str, max_lines: int = 20) -> List[str]:
    """Return up to the last ``max_lines`` lines from ``log_path``."""
    if not log_path or max_lines <= 0:
        return []
    try:
        with open(log_path, "r", encoding="utf-8", errors="replace") as fh:
            lines = fh.read().splitlines()
    except OSError:
        return []
    return lines[-max_lines:]


def classify_permission_failure(
    text: str = "",
    *,
    doctor_checks: Optional[Sequence[Dict[str, str]]] = None,
    streamer_bin: str = "",
) -> Optional[RecoveryInfo]:
    """Identify permission/group/memlock failures and return exact remediation."""
    if doctor_checks:
        fails = {
            str(c.get("id") or ""): c
            for c in doctor_checks
            if str(c.get("status") or "").lower() == "fail"
        }
        if "user.video_group" in fails:
            chk = fails["user.video_group"]
            return RecoveryInfo(
                kind="permission",
                title="Permission Denied — 'video' Group Required",
                summary=chk.get("detail")
                or chk.get("summary")
                or "Current user is not in the 'video' group.",
                fix_command="sudo usermod -aG video $USER",
                fix_note=(
                    "Logout required: log out and log back in after running this command "
                    "so the 'video' group change takes effect."
                ),
                action_label="Run Diagnostics",
                action_key="doctor",
            )
        if "vfio.group_node" in fails:
            chk = fails["vfio.group_node"]
            return RecoveryInfo(
                kind="permission",
                title="VFIO Device Permissions Need Reload",
                summary=chk.get("detail")
                or chk.get("summary")
                or "VFIO group node permissions are too restrictive.",
                fix_command=chk.get("fix")
                or "sudo udevadm control --reload-rules && sudo udevadm trigger",
                fix_note=(
                    "Ensure your user is also in the 'video' group "
                    "(sudo usermod -aG video $USER; logout required)."
                ),
                action_label="Run Diagnostics",
                action_key="doctor",
            )
        if "user.memlock" in fails:
            chk = fails["user.memlock"]
            target_bin = streamer_bin or "/usr/local/bin/gc573_user_streamer"
            return RecoveryInfo(
                kind="permission",
                title="Insufficient Memlock Permission (cap_ipc_lock)",
                summary=chk.get("detail")
                or chk.get("summary")
                or "RLIMIT_MEMLOCK is too low and engine lacks cap_ipc_lock.",
                fix_command=chk.get("fix") or f"sudo {resolve_setcap_helper()} {target_bin}",
                fix_note=(
                    "Grants cap_ipc_lock=+ep to the engine binary "
                    "(or raise memlock limits and log out/in)."
                ),
                action_label="Run Diagnostics",
                action_key="doctor",
            )
        if "kernel.vfio_pci" in fails:
            chk = fails["kernel.vfio_pci"]
            return RecoveryInfo(
                kind="permission",
                title="VFIO Driver Not Loaded",
                summary=chk.get("detail") or chk.get("summary") or "vfio-pci driver is not loaded.",
                fix_command=chk.get("fix") or "sudo modprobe vfio-pci",
                fix_note="Load the vfio-pci kernel module, then retry starting capture.",
                action_label="Run Diagnostics",
                action_key="doctor",
            )
        if "kernel.iommu" in fails:
            chk = fails["kernel.iommu"]
            return RecoveryInfo(
                kind="permission",
                title="IOMMU Not Enabled",
                summary=chk.get("detail") or chk.get("summary") or "IOMMU is disabled.",
                fix_command="",
                fix_note=chk.get("fix")
                or (
                    "Enable VT-d (Intel) or AMD-Vi (AMD) in BIOS, add iommu=pt "
                    "(or intel_iommu=on) to kernel cmdline, and reboot."
                ),
                action_label="Run Diagnostics",
                action_key="doctor",
            )
        for ipc_id in ("ipc.framestore_shm", "ipc.runtime_dir"):
            if ipc_id in fails:
                chk = fails[ipc_id]
                return RecoveryInfo(
                    kind="permission",
                    title="IPC / Shared Memory Permission Error",
                    summary=chk.get("detail") or chk.get("summary") or "IPC permission error.",
                    fix_command=chk.get("fix") or "",
                    fix_note="Fix the permissions or remove stale SHM objects, then retry.",
                    action_label="Run Diagnostics",
                    action_key="doctor",
                )

    low = (text or "").lower()
    if not low:
        return None

    has_dev_access = (
        "/dev/vfio" in low
        or "/dev/video" in low
        or "vfio" in low
        or "video group" in low
    )
    has_perm_err = (
        "permission denied" in low
        or "eacces" in low
        or "not in the 'video' group" in low
        or "operation not permitted" in low
    )
    if (
        "not in the 'video' group" in low
        or ("video group" in low and has_perm_err)
        or (("/dev/vfio" in low or "/dev/video" in low) and has_perm_err)
    ):
        return RecoveryInfo(
            kind="permission",
            title="Permission Denied — 'video' Group Required",
            summary=(
                "Your user lacks permission to open the VFIO/video capture device "
                "(requires the 'video' group)."
            ),
            fix_command="sudo usermod -aG video $USER",
            fix_note=(
                "Logout required: log out and log back in after running this command "
                "so the 'video' group change takes effect."
            ),
            action_label="Run Diagnostics",
            action_key="doctor",
        )

    if (
        "rlimit_memlock" in low
        or "cap_ipc_lock" in low
        or (
            "vfio_iommu_map_dma" in low
            and ("cannot allocate memory" in low or "enomem" in low or "not permitted" in low)
        )
    ):
        target_bin = streamer_bin or "/usr/local/bin/gc573_user_streamer"
        return RecoveryInfo(
            kind="permission",
            title="Insufficient Memlock Permission (cap_ipc_lock)",
            summary=(
                "The userspace engine needs cap_ipc_lock (or >= 512 MB RLIMIT_MEMLOCK) "
                "to pin DMA buffers."
            ),
            fix_command=f"sudo {resolve_setcap_helper()} {target_bin}",
            fix_note=(
                "Grants cap_ipc_lock=+ep to the engine binary "
                "(or raise memlock limits and log out/in)."
            ),
            action_label="Run Diagnostics",
            action_key="doctor",
        )

    if has_dev_access and has_perm_err:
        return RecoveryInfo(
            kind="permission",
            title="Device Permission Error — 'video' Group Required",
            summary="Permission denied opening capture device.",
            fix_command="sudo usermod -aG video $USER",
            fix_note=(
                "Logout required: log out and log back in after running this command "
                "so the 'video' group change takes effect."
            ),
            action_label="Run Diagnostics",
            action_key="doctor",
        )
    return None


def classify_engine_failure(
    title: str,
    log_path: str,
    *,
    max_lines: int = 20,
    model: str = "gc573",
    streamer_bin: str = "",
    card: Optional[Dict[str, Optional[str]]] = None,
    doctor_checks: Optional[Sequence[Dict[str, str]]] = None,
) -> RecoveryInfo:
    """Inspect ``streamer.log`` tail and card state to produce actionable recovery."""
    lines = read_log_tail(log_path, max_lines=max_lines)
    joined = "\n".join(lines)

    perm = classify_permission_failure(
        joined,
        doctor_checks=doctor_checks,
        streamer_bin=streamer_bin,
    )
    if perm is not None:
        perm.log_path = log_path
        perm.log_lines = lines
        return perm

    low = joined.lower()
    is_unbound = (
        "not bound to vfio-pci" in low
        or "no iommu_group" in low
        or (card is not None and _is_pci_card(card) and str(card.get("driver") or "") != "vfio-pci")
    )
    if is_unbound:
        cmd = bind_command_for_card(card) if card else []
        cmd_str = f"sudo {' '.join(cmd)}" if cmd else ""
        return RecoveryInfo(
            kind="unbound",
            title="Card detected, not bound → Bind",
            summary="Capture card must be bound to vfio-pci before starting the userspace engine.",
            fix_command=cmd_str,
            fix_note="Click Bind to attach vfio-pci, or run the command above.",
            action_label="Bind",
            action_key="bind",
            log_path=log_path,
            log_lines=lines,
        )

    if (
        "device or resource busy" in low
        or "ebusy" in low
        or "already open" in low
        or "already owns" in low
    ):
        return RecoveryInfo(
            kind="device_busy",
            title="Capture Device Busy",
            summary=(
                "Another engine or background service currently owns the capture card. "
                "Stop the other instance or run diagnostics."
            ),
            action_label="Run Diagnostics",
            action_key="doctor",
            log_path=log_path,
            log_lines=lines,
        )

    last_non_empty = next((ln.strip() for ln in reversed(lines) if ln.strip()), "")
    if len(last_non_empty) > 160:
        last_non_empty = last_non_empty[:157] + "..."
    summary = (
        f"Last log line: {last_non_empty}"
        if last_non_empty
        else "Capture engine exited unexpectedly. Expand the log below or run diagnostics."
    )
    return RecoveryInfo(
        kind="engine_failed",
        title=title or "Userspace Engine Failed",
        summary=summary,
        action_label="Retry Start",
        action_key="retry",
        log_path=log_path,
        log_lines=lines,
    )


def build_diagnostics_bundle(
    *,
    hub_version: str = "",
    hub_report: str = "",
    ctl_bin: Optional[str] = None,
    doctor_output: Optional[str] = None,
    streamer_bin: str = "",
    searched_paths: Optional[Sequence[str]] = None,
    log_path: str = "",
    max_log_lines: int = 20,
    extra_paths: Optional[Dict[str, str]] = None,
) -> str:
    """Assemble doctor output, versions, paths, and recent streamer.log lines."""
    exe = ctl_bin or resolve_everlive_ctl()
    ctl_ver = "unknown"
    try:
        res = subprocess.run(  # nosec B603
            [exe, "--version"],
            capture_output=True,
            text=True,
            timeout=3.0,
        )
        if res.returncode == 0 and res.stdout.strip():
            ctl_ver = res.stdout.strip().splitlines()[0]
    except (OSError, subprocess.SubprocessError):
        pass

    sections: List[str] = []
    ver_lines = [
        "=== Versions ===",
        f"EverLive Hub: {hub_version or 'unknown'}",
        f"everlive-ctl: {ctl_ver}",
        f"Python: {sys.version.split()[0]}",
        f"Platform: {platform.platform()}",
    ]
    sections.append("\n".join(ver_lines))

    path_lines = [
        "=== Paths ===",
        f"everlive-ctl: {exe}",
        f"everlive-vfio-bind: {resolve_vfio_bind_helper()}",
        f"everlive-setcap: {resolve_setcap_helper()}",
        f"engine_binary: {streamer_bin or '—'}",
        f"streamer_log: {log_path or '—'}",
    ]
    if searched_paths:
        path_lines.append("searched_engine_paths:")
        for sp in searched_paths:
            path_lines.append(f"  - {sp}")
    if extra_paths:
        for k, v in extra_paths.items():
            path_lines.append(f"{k}: {v}")
    sections.append("\n".join(path_lines))

    if hub_report and hub_report.strip():
        sections.append("=== Hub State ===\n" + hub_report.strip())

    doc_text = doctor_output
    if doc_text is None:
        _ok, doc_text = run_doctor_text(exe)
    sections.append("=== everlive-ctl doctor ===\n" + (doc_text or "(no output)"))

    if log_path:
        tail = read_log_tail(log_path, max_lines=max_log_lines)
        if tail:
            sections.append(
                f"=== streamer.log (last {len(tail)} lines) ===\n" + "\n".join(tail)
            )
        else:
            sections.append(f"=== streamer.log ===\n(no log lines at {log_path})")

    return "\n\n".join(sections)


def probe_capture_node(
    model: str = "gc573",
    *,
    vfio_mode: bool = True,
    vdev: str = "",
    shm_dir: str = "/dev/shm",  # nosec B108
) -> Tuple[bool, str, str]:
    """Check whether a SHM framestore or V4L2 capture node is present."""
    if not vfio_mode and vdev and os.path.exists(vdev):
        return True, f"Capture device {vdev} is present.", ""

    slug = str(model or "gc573").strip().lower()
    shm_candidates = [os.path.join(shm_dir, f"{slug}_v4l2_shm")]
    for pattern_path in sorted(glob.glob(os.path.join(shm_dir, "*_v4l2_shm"))):
        if pattern_path not in shm_candidates:
            shm_candidates.append(pattern_path)
    uid = os.geteuid() if hasattr(os, "geteuid") else None
    for cand in shm_candidates:
        if os.path.exists(cand):
            try:
                st = os.stat(cand)
                if uid is None or st.st_uid == uid:
                    return True, f"Userspace SHM capture node active ({cand}).", ""
            except OSError:
                continue

    for loop_dev in card_profile_data.DEFAULT_LOOPBACK_NODES:
        if os.path.exists(loop_dev):
            return True, f"V4L2 loopback node {loop_dev} is present.", ""

    return (
        False,
        "No capture node found yet (SHM framestore and V4L2 loopback absent).",
        "Start the capture engine for SHM/PipeWire output, or load v4l2loopback: "
        'sudo modprobe v4l2loopback video_nr=10 card_label="EverLive Capture" exclusive_caps=1',
    )


def run_record_test(
    rec_dir: str = "",
    *,
    encoder_pref: str = "auto",
    timeout: float = 8.0,
) -> Tuple[bool, str, str]:
    """Verify ffmpeg and recording directory with a short synthetic encode test."""
    ffmpeg_bin = shutil.which("ffmpeg")
    if not ffmpeg_bin:
        return (
            False,
            "ffmpeg not found in PATH.",
            "Install ffmpeg via your distribution package manager.",
        )

    target_dir = (
        os.path.expanduser(rec_dir) if rec_dir else everlive_recorder.default_recording_dir()
    )
    try:
        os.makedirs(target_dir, exist_ok=True)
        probe_fd, probe_path = tempfile.mkstemp(prefix=".everlive_write_", dir=target_dir)
        os.close(probe_fd)
        os.unlink(probe_path)
    except OSError as exc:
        return (
            False,
            f"Recording directory '{target_dir}' is not writable: {exc}",
            "Choose a writable recording folder in Capture -> Recording.",
        )

    resolved = everlive_recorder.resolve_encoder(encoder_pref)
    tmp_out = ""
    try:
        fd, tmp_out = tempfile.mkstemp(prefix=".everlive_rec_test_", suffix=".mkv", dir=target_dir)
        os.close(fd)
        for codec in ("libx264", "mpeg4"):
            res = subprocess.run(  # nosec B603
                [
                    ffmpeg_bin,
                    "-y",
                    "-hide_banner",
                    "-loglevel",
                    "error",
                    "-f",
                    "lavfi",
                    "-i",
                    "testsrc=duration=0.2:size=320x180:rate=30",
                    "-c:v",
                    codec,
                    "-pix_fmt",
                    "yuv420p",
                    tmp_out,
                ],
                capture_output=True,
                text=True,
                timeout=timeout,
            )
            if res.returncode == 0 and os.path.isfile(tmp_out) and os.path.getsize(tmp_out) > 0:
                return (
                    True,
                    f"Record test passed (encoder={resolved}, folder={target_dir}).",
                    "",
                )
            err = (res.stderr or res.stdout or "").strip()
        return (
            False,
            f"ffmpeg test encode failed: {err or 'non-zero exit'}",
            "Check ffmpeg installation or switch encoder to Software (x264).",
        )
    except (OSError, subprocess.SubprocessError) as exc:
        return (
            False,
            f"Record test failed: {exc}",
            "Check ffmpeg installation and recording folder permissions.",
        )
    finally:
        if tmp_out and os.path.exists(tmp_out):
            try:
                os.unlink(tmp_out)
            except OSError:
                pass


def run_audio_test(node_name: str = app_integrations.DEFAULT_AUDIO_TAP_NODE) -> Tuple[bool, str]:
    """Verify PipeWire/PulseAudio and the dedicated EverLive audio tap sink."""
    tap_ready = app_integrations.probe_audio_tap_sink(node_name)
    if tap_ready is True:
        return True, f"PipeWire sink '{node_name}' is active and ready for capture/OBS."
    if tap_ready is False:
        return (
            False,
            f"PipeWire sink '{node_name}' was not found. "
            "Check 50-everlive-capture.conf or restart PipeWire.",
        )
    return False, "pactl not available — unable to verify PipeWire audio sinks."


def _is_pci_card(card: Dict[str, Optional[str]]) -> bool:
    bus = str(card.get("bus") or "").strip().lower()
    if bus == "usb":
        return False
    return bool(card.get("pci"))


def evaluate_onboarding_state(
    cards: Sequence[Dict[str, Optional[str]]],
    *,
    doctor_checks: Optional[Sequence[Dict[str, str]]] = None,
    engine_binary_found: Optional[bool] = None,
    engine_running: Optional[bool] = None,
    engine_searched_paths: Optional[Sequence[str]] = None,
    engine_install_cmd: str = "",
    capture_node_ready: Optional[bool] = None,
    capture_node_detail: str = "",
    audio_tap_ready: Optional[bool] = None,
    audio_present: Optional[bool] = None,
    record_test_ok: Optional[bool] = None,
    record_test_detail: str = "",
    record_test_fix: str = "",
    obs_detected: Optional[bool] = None,  # kept for backwards compatibility
    dismissed: bool = False,
    completed: bool = False,
) -> OnboardingState:
    """Compute the 6-step first-run checklist.

    card detected -> bound -> engine running -> capture node present -> audio -> record test.
    """
    _ = obs_detected
    card_list = [dict(c) for c in cards]
    pci_cards = [c for c in card_list if _is_pci_card(c)]
    unbound_cards = [c for c in pci_cards if str(c.get("driver") or "") != "vfio-pci"]

    perm_failure = (
        classify_permission_failure(doctor_checks=doctor_checks) if doctor_checks else None
    )

    # 1. Card Detected
    if card_list:
        names = ", ".join(str(c.get("name") or c.get("model") or "Card") for c in card_list)
        step_detect = OnboardingStep(
            key="detect",
            title="1. Card Detected",
            status="done",
            detail=f"Detected {len(card_list)} card(s): {names}",
        )
    else:
        step_detect = OnboardingStep(
            key="detect",
            title="1. Card Detected",
            status="action",
            detail="No supported PCIe/USB capture card detected.",
            fix=(
                "Check PCIe/USB connection, then click Re-Detect or run: "
                "lspci -nn | grep -iE '1461|8888|1f33'"
            ),
        )

    # 2. Bound (VFIO + host permissions)
    if not card_list:
        step_bind = OnboardingStep(
            key="bind",
            title="2. Card Bound",
            status="pending",
            detail="Detect a capture card first.",
            fix="Insert and detect a supported capture card.",
        )
    elif not pci_cards:
        if perm_failure is not None:
            step_bind = OnboardingStep(
                key="bind",
                title="2. Card Bound",
                status="action",
                detail=perm_failure.summary,
                fix=perm_failure.fix_note,
                command=perm_failure.fix_command,
            )
        else:
            step_bind = OnboardingStep(
                key="bind",
                title="2. Card Bound",
                status="done",
                detail="USB/UVC card detected — no VFIO binding needed.",
            )
    elif unbound_cards:
        first = unbound_cards[0]
        cmd = bind_command_for_card(first)
        cmd_str = f"sudo {' '.join(cmd)}" if cmd else ""
        label = str(first.get("name") or first.get("model") or first.get("pci") or "card")
        step_bind = OnboardingStep(
            key="bind",
            title="2. Card Bound",
            status="action",
            detail=f"Card detected, not bound to vfio-pci ({label}).",
            fix="Click Bind to attach vfio-pci, or run the command below.",
            command=cmd_str,
        )
    elif perm_failure is not None:
        step_bind = OnboardingStep(
            key="bind",
            title="2. Card Bound",
            status="action",
            detail=perm_failure.summary,
            fix=perm_failure.fix_note,
            command=perm_failure.fix_command,
        )
    else:
        step_bind = OnboardingStep(
            key="bind",
            title="2. Card Bound",
            status="done",
            detail=f"All {len(pci_cards)} PCIe card(s) bound to vfio-pci.",
        )

    # 3. Engine Running
    if engine_binary_found is False:
        paths_preview = ", ".join(engine_searched_paths[:3]) if engine_searched_paths else ""
        extra = f" Searched: {paths_preview}" if paths_preview else ""
        step_engine = OnboardingStep(
            key="engine",
            title="3. Engine Running",
            status="action",
            detail=f"Userspace capture engine binary not found.{extra}",
            fix="Build and install EverLive, then click Start Engine.",
            command=engine_install_cmd or "sudo ./install.sh",
        )
    elif engine_running is True:
        step_engine = OnboardingStep(
            key="engine",
            title="3. Engine Running",
            status="done",
            detail="Capture engine is running.",
        )
    elif not card_list or unbound_cards:
        step_engine = OnboardingStep(
            key="engine",
            title="3. Engine Running",
            status="pending",
            detail="Bind the capture card before starting the engine.",
            fix="Complete step 2, then click Start Engine.",
        )
    else:
        step_engine = OnboardingStep(
            key="engine",
            title="3. Engine Running",
            status="action" if engine_running is False else "pending",
            detail="Capture engine is stopped.",
            fix="Click Start Engine to launch capture.",
        )

    # 4. Capture Node Present
    if capture_node_ready is True:
        step_node = OnboardingStep(
            key="capture_node",
            title="4. Capture Node Present",
            status="done",
            detail=capture_node_detail or "Capture node (SHM / V4L2) is present.",
        )
    elif capture_node_ready is False:
        step_node = OnboardingStep(
            key="capture_node",
            title="4. Capture Node Present",
            status="action",
            detail=capture_node_detail or "No SHM or V4L2 capture node detected yet.",
            fix="Start the capture engine or load v4l2loopback, then click Check Node.",
        )
    else:
        step_node = OnboardingStep(
            key="capture_node",
            title="4. Capture Node Present",
            status="pending",
            detail="Check SHM framestore or V4L2 loopback node.",
            fix="Click Check Node after starting the engine.",
        )

    # 5. Audio Present
    eff_audio = audio_present if audio_present is not None else audio_tap_ready
    if eff_audio is True:
        step_audio = OnboardingStep(
            key="audio",
            title="5. Audio Present",
            status="done",
            detail="PipeWire capture sink 'everlive-capture-audio' is ready.",
        )
    elif eff_audio is False:
        step_audio = OnboardingStep(
            key="audio",
            title="5. Audio Present",
            status="action",
            detail="PipeWire sink 'everlive-capture-audio' not detected.",
            fix=(
                "Install 50-everlive-capture.conf and restart PipeWire: "
                "systemctl --user restart pipewire"
            ),
        )
    else:
        step_audio = OnboardingStep(
            key="audio",
            title="5. Audio Present",
            status="pending",
            detail="Verify PipeWire audio routing and capture sink.",
            fix="Click Test Audio to verify PipeWire sink.",
        )

    # 6. Record Test
    if record_test_ok is True:
        step_rec = OnboardingStep(
            key="record_test",
            title="6. Record Test",
            status="done",
            detail=record_test_detail or "Synthetic ffmpeg record test passed.",
        )
    elif record_test_ok is False:
        step_rec = OnboardingStep(
            key="record_test",
            title="6. Record Test",
            status="action",
            detail=record_test_detail or "Record test failed.",
            fix=record_test_fix or "Ensure ffmpeg is installed and recording folder is writable.",
        )
    else:
        step_rec = OnboardingStep(
            key="record_test",
            title="6. Record Test",
            status="pending",
            detail="Run a quick synthetic encode test to verify recording.",
            fix="Click Record Test to verify ffmpeg and recording folder.",
        )

    steps = [step_detect, step_bind, step_engine, step_node, step_audio, step_rec]

    primary_step = "done"
    for st in steps:
        if st.status in ("action", "pending"):
            primary_step = st.key
            break

    has_critical_issue = bool(
        unbound_cards or perm_failure is not None or not card_list or engine_binary_found is False
    )
    if completed and not has_critical_issue:
        needs_banner = False
    elif has_critical_issue:
        needs_banner = True
    else:
        needs_banner = not dismissed

    if not card_list:
        headline = "No Capture Card Detected"
        summary = "Connect a supported card or run the Setup Wizard to inspect PCI/USB devices."
    elif unbound_cards:
        n = len(unbound_cards)
        headline = (
            "Card detected, not bound → Bind"
            if n == 1
            else f"{n} cards detected, not bound → Bind"
        )
        summary = step_bind.detail
    elif perm_failure is not None:
        headline = perm_failure.title
        summary = perm_failure.summary
    elif engine_binary_found is False:
        headline = "Userspace Engine Missing"
        summary = step_engine.detail
    elif not completed:
        headline = "Finish First-Run Checklist"
        summary = "Verify engine, capture node, audio, and record test."
    else:
        headline = "Setup Complete"
        summary = "Capture card, engine, node, audio, and recording are ready."

    return OnboardingState(
        needs_banner=needs_banner,
        headline=headline,
        summary=summary,
        primary_step=primary_step,
        steps=steps,
        unbound_cards=unbound_cards,
    )
