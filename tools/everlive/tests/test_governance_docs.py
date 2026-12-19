# SPDX-License-Identifier: GPL-2.0-only
"""Verify governance, release, ADR, deprecation, and security checklist docs."""

from __future__ import annotations

import unittest
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parents[3]


class GovernanceDocsTests(unittest.TestCase):
    def test_codeowners_rules_and_paths_exist(self) -> None:
        codeowners = REPO_ROOT / ".github" / "CODEOWNERS"
        self.assertTrue(codeowners.is_file(), "missing .github/CODEOWNERS")

        patterns: list[str] = []
        for raw_line in codeowners.read_text(encoding="utf-8").splitlines():
            line = raw_line.strip()
            if not line or line.startswith("#"):
                continue
            parts = line.split()
            self.assertGreaterEqual(len(parts), 2, f"CODEOWNERS rule missing owner: {line}")
            pattern, owners = parts[0], parts[1:]
            self.assertTrue(
                all(owner.startswith("@") for owner in owners),
                f"CODEOWNERS owner must start with '@': {line}",
            )
            patterns.append(pattern)
            if "*" not in pattern and "?" not in pattern:
                rel = pattern.lstrip("/")
                target = REPO_ROOT / rel
                self.assertTrue(
                    target.exists(),
                    f"CODEOWNERS path does not exist in repo: {pattern}",
                )

        for required_path in (
            "/packaging/libexec/",
            "/packaging/",
            "/tools/libeverlive-core/",
            "/tools/libeverlive-core/abi/",
            "/docs/",
        ):
            self.assertIn(required_path, patterns)

    def test_adrs_exist_and_have_required_sections(self) -> None:
        adr_dir = REPO_ROOT / "docs" / "adr"
        readme = adr_dir / "README.md"
        self.assertTrue(readme.is_file(), "missing docs/adr/README.md")
        readme_text = readme.read_text(encoding="utf-8")

        expected_adrs = (
            "0001-framestore-abi.md",
            "0002-card-manifest-schema.md",
            "0003-ipc-auth.md",
            "0004-memlock-policy.md",
            "0005-loopback-policy.md",
        )
        for filename in expected_adrs:
            self.assertIn(filename, readme_text)
            adr_path = adr_dir / filename
            self.assertTrue(adr_path.is_file(), f"missing ADR: {adr_path}")
            text = adr_path.read_text(encoding="utf-8")
            for marker in (
                "**Status:**",
                "**Date:**",
                "## Context",
                "## Decision",
                "## Consequences",
            ):
                self.assertIn(marker, text, f"{filename} missing '{marker}'")

    def test_release_doc_covers_required_gates(self) -> None:
        release_doc = REPO_ROOT / "docs" / "RELEASE.md"
        text = release_doc.read_text(encoding="utf-8")
        for required in (
            "Pre-Release Register",
            "make check",
            "make asan",
            "make abi-check",
            "T1",
            "T2",
            "distro-matrix",
            "CHANGELOG.md",
            "SHA256SUMS",
            "git tag -s",
            "GitHub Release",
            "Post-Release Register",
        ):
            self.assertIn(required, text, f"docs/RELEASE.md missing '{required}'")

    def test_security_checklist_and_pr_template_cover_all_surfaces(self) -> None:
        checklist = (REPO_ROOT / "docs" / "SECURITY_CHECKLIST.md").read_text(encoding="utf-8")
        pr_template = (REPO_ROOT / ".github" / "PULL_REQUEST_TEMPLATE.md").read_text(
            encoding="utf-8"
        )
        for topic in (
            "Privileged scripts",
            "Installer downloads",
            "IPC",
            "SHM",
            "Preload shim",
            "BDF",
        ):
            self.assertIn(topic.lower(), checklist.lower(), f"SECURITY_CHECKLIST missing '{topic}'")
            self.assertIn(
                topic.lower(),
                pr_template.lower(),
                f"PULL_REQUEST_TEMPLATE missing '{topic}'",
            )
        self.assertIn("SECURITY_CHECKLIST.md", pr_template)

    def test_deprecation_policy_and_active_table(self) -> None:
        dep_doc = REPO_ROOT / "docs" / "DEPRECATION.md"
        self.assertTrue(dep_doc.is_file(), "missing docs/DEPRECATION.md")
        text = dep_doc.read_text(encoding="utf-8")
        self.assertIn("one full minor release", text.lower())
        for shim in (
            "vfio_pci_bind.sh",
            "gc570d-vfio-bind.sh",
            "hws-vfio-bind.sh",
        ):
            self.assertIn(shim, text, f"docs/DEPRECATION.md missing active shim '{shim}'")
