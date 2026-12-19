#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-2.0-only
"""First-run onboarding state evaluation and host check helpers (#123)."""

from __future__ import annotations

import dataclasses
import json
import os
import re
import shutil
import subprocess  # nosec B404
from typing import Dict, List, Optional, Sequence, Tuple

import app_integrations

_VALID_BDF_RE = re.compile(r"^[0-9a-f]{4}:[0-9a-f]{2}:[0-9a-f]{2}\.[0-7]$")
_VALID_MODEL_RE = re.compile(r"^[a-z0-9_-]{1,32}$")

_PERMISSION_CHECK_IDS = (
    "kernel.iommu",
    "kernel.vfio_pci",
    "vfio.group_node",
    "user.video_group",
    "user.memlock",
)


@dataclasses.dataclass
class OnboardingStep:
    key: str
    title: str
    status: str  # "done" | "action" | "pending"
    detail: str
    command: str = ""


@dataclasses.dataclass
class OnboardingState:
    needs_banner: bool
    headline: str
    summary: str
    primary_step: str
    steps: List[OnboardingStep]
    unbound_cards: List[Dict[str, Optional[str]]]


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
            norm.append(
                {
                    "id": str(item.get("id") or ""),
                    "status": str(item.get("status") or "").lower(),
                    "summary": str(item.get("summary") or ""),
                    "fix": str(item.get("fix") or ""),
                }
            )
    has_fail = any(c["status"] == "fail" for c in norm)
    return not has_fail, norm, ""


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
    audio_tap_ready: Optional[bool] = None,
    obs_detected: Optional[bool] = None,
    dismissed: bool = False,
    completed: bool = False,
) -> OnboardingState:
    """Compute the 5-step onboarding state (detect -> bind -> permissions -> audio -> OBS)."""
    card_list = [dict(c) for c in cards]
    pci_cards = [c for c in card_list if _is_pci_card(c)]
    unbound_cards = [c for c in pci_cards if str(c.get("driver") or "") != "vfio-pci"]

    # 1. Detect
    if card_list:
        names = ", ".join(str(c.get("name") or c.get("model") or "Card") for c in card_list)
        step_detect = OnboardingStep(
            key="detect",
            title="1. Detect Capture Card",
            status="done",
            detail=f"Detected {len(card_list)} card(s): {names}",
        )
    else:
        step_detect = OnboardingStep(
            key="detect",
            title="1. Detect Capture Card",
            status="action",
            detail="No supported PCIe/USB capture card detected.",
        )

    # 2. Bind (PCIe cards need vfio-pci; USB/UVC cards need no VFIO bind)
    if not card_list:
        step_bind = OnboardingStep(
            key="bind",
            title="2. Bind VFIO Driver",
            status="pending",
            detail="Detect a PCIe capture card first.",
        )
    elif not pci_cards:
        step_bind = OnboardingStep(
            key="bind",
            title="2. Bind VFIO Driver",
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
            title="2. Bind VFIO Driver",
            status="action",
            detail=f"{len(unbound_cards)} card(s) not bound to vfio-pci ({label}).",
            command=cmd_str,
        )
    else:
        step_bind = OnboardingStep(
            key="bind",
            title="2. Bind VFIO Driver",
            status="done",
            detail=f"All {len(pci_cards)} PCIe card(s) bound to vfio-pci.",
        )

    # 3. Verify permissions (via doctor checks)
    perm_fails: List[Dict[str, str]] = []
    if doctor_checks is None:
        step_perms = OnboardingStep(
            key="permissions",
            title="3. Verify Permissions",
            status="pending",
            detail="Run diagnostics to verify IOMMU, VFIO node, video group, and memlock.",
        )
    else:
        relevant = [c for c in doctor_checks if c.get("id") in _PERMISSION_CHECK_IDS]
        if not relevant:
            relevant = list(doctor_checks)
        perm_fails = [c for c in relevant if c.get("status") == "fail"]
        if perm_fails:
            first_fail = perm_fails[0]
            fix = first_fail.get("fix") or ""
            step_perms = OnboardingStep(
                key="permissions",
                title="3. Verify Permissions",
                status="action",
                detail=first_fail.get("summary") or f"{len(perm_fails)} check(s) failed.",
                command=fix,
            )
        else:
            step_perms = OnboardingStep(
                key="permissions",
                title="3. Verify Permissions",
                status="done",
                detail="IOMMU, VFIO, video group, and memlock checks passed.",
            )

    # 4. Test audio
    if audio_tap_ready is True:
        step_audio = OnboardingStep(
            key="audio",
            title="4. Test Audio",
            status="done",
            detail="PipeWire capture sink 'everlive-capture-audio' is ready.",
        )
    elif audio_tap_ready is False:
        step_audio = OnboardingStep(
            key="audio",
            title="4. Test Audio",
            status="action",
            detail="PipeWire sink 'everlive-capture-audio' not detected.",
        )
    else:
        step_audio = OnboardingStep(
            key="audio",
            title="4. Test Audio",
            status="pending",
            detail="Test PipeWire audio routing and capture sink.",
        )

    # 5. Offer OBS setup
    if obs_detected is True:
        step_obs = OnboardingStep(
            key="obs",
            title="5. OBS Studio Setup",
            status="done" if completed else "pending",
            detail="OBS Studio detected — open OBS Setup for preload / loopback snippet.",
        )
    elif obs_detected is False:
        step_obs = OnboardingStep(
            key="obs",
            title="5. OBS Studio Setup",
            status="done" if completed else "pending",
            detail="OBS Studio optional — open OBS Setup anytime from the Apps tab.",
        )
    else:
        step_obs = OnboardingStep(
            key="obs",
            title="5. OBS Studio Setup",
            status="pending",
            detail="Check OBS Studio integration and capture snippet.",
        )

    steps = [step_detect, step_bind, step_perms, step_audio, step_obs]

    primary_step = "done"
    for st in steps:
        if st.status in ("action", "pending"):
            primary_step = st.key
            break

    has_critical_issue = bool(unbound_cards or perm_fails or not card_list)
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
        headline = "Bind Capture Card for VFIO" if n == 1 else f"Bind {n} Capture Cards for VFIO"
        summary = step_bind.detail
    elif perm_fails:
        headline = "Host Permissions Need Attention"
        summary = step_perms.detail
    elif not completed:
        headline = "Finish First-Run Setup"
        summary = "Verify permissions, test audio, and optionally configure OBS Studio."
    else:
        headline = "Setup Complete"
        summary = "Capture card, permissions, and audio routing are ready."

    return OnboardingState(
        needs_banner=needs_banner,
        headline=headline,
        summary=summary,
        primary_step=primary_step,
        steps=steps,
        unbound_cards=unbound_cards,
    )
