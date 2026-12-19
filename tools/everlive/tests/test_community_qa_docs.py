#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-2.0-only
"""Verify P7-7 community hardware verification docs, issue form, matrix, and credits."""

from __future__ import annotations

import re
import unittest
from pathlib import Path

try:
    import yaml  # type: ignore[import-untyped]
except ImportError:  # pragma: no cover - optional in minimal CI containers
    yaml = None

REPO_ROOT = Path(__file__).resolve().parents[3]
LINK_RE = re.compile(r"\[[^\]]+\]\(([^)]+)\)")
FENCE_RE = re.compile(r"```.*?```", re.DOTALL)

MATRIX_COLUMNS = [
    "Card",
    "Feature",
    "Tier",
    "Latest Result",
    "Date",
    "Contributor",
    "Notes / Command",
]


def _parse_matrix_rows(text: str) -> list[dict[str, str]]:
    rows: list[dict[str, str]] = []
    headers: list[str] | None = None
    for raw_line in text.splitlines():
        line = raw_line.strip()
        if not line.startswith("|"):
            headers = None
            continue
        cells = [cell.strip() for cell in line.strip("|").split("|")]
        if cells == MATRIX_COLUMNS:
            headers = cells
            continue
        if headers is None:
            continue
        if all(set(cell) <= {"-", ":"} for cell in cells):
            continue
        if len(cells) != len(headers):
            raise AssertionError(f"Malformed QA-MATRIX row ({len(cells)} cols): {line}")
        rows.append(dict(zip(headers, cells, strict=True)))
    return rows


class CommunityQADocsTests(unittest.TestCase):
    def test_t2_verification_template_has_commands_expected_output_and_attachments(self) -> None:
        t2_path = REPO_ROOT / "docs" / "T2-VERIFICATION.md"
        self.assertTrue(t2_path.is_file(), "missing docs/T2-VERIFICATION.md")
        text = t2_path.read_text(encoding="utf-8")

        for command in (
            "--card auto --dry-run",
            "--card auto --record --audio --json qa-report.json",
            "--card gc573 --record --audio --json qa-report.json",
            "--card gc570d --inputs 1,2 --record --audio --json qa-report.json",
            "--card hwsuhd --record --audio --json qa-report.json",
            "--card gc553g2 --record --audio --json qa-report.json",
            "--suspend",
            "--unplug",
        ):
            self.assertIn(command, text, f"T2-VERIFICATION.md missing command: {command}")

        for expected in (
            "qa-output/qa-report.json",
            "qa-output/logs/",
            "doctor.json",
            "overall_status: pass",
            '"errors": 0',
            "ffprobe",
        ):
            self.assertIn(expected, text, f"T2-VERIFICATION.md missing expected detail: {expected}")

        for target in (
            "t2-verification.yml",
            "PULL_REQUEST_TEMPLATE.md",
            "RELEASE.md",
            "QA-MATRIX.md",
        ):
            self.assertIn(target, text, f"T2-VERIFICATION.md missing reference: {target}")

    def test_t2_issue_template_structure_and_yaml(self) -> None:
        form_path = REPO_ROOT / ".github" / "ISSUE_TEMPLATE" / "t2-verification.yml"
        self.assertTrue(form_path.is_file(), "missing .github/ISSUE_TEMPLATE/t2-verification.yml")
        text = form_path.read_text(encoding="utf-8")

        for needle in (
            "qa-report.json",
            "qa-output/logs/",
            "docs/QA-MATRIX.md",
            "docs/T2-VERIFICATION.md",
        ):
            self.assertIn(needle, text)

        required_ids = ("card", "features", "result", "date", "command", "summary", "attachments")
        for field_id in required_ids:
            self.assertIn(f"id: {field_id}", text)

        if yaml is not None:
            data = yaml.safe_load(text)
            self.assertIsInstance(data, dict)
            self.assertTrue(data.get("name"))
            self.assertTrue(data.get("description"))
            self.assertIsInstance(data.get("labels"), list)
            body = data.get("body")
            self.assertIsInstance(body, list)
            ids = {item.get("id") for item in body if isinstance(item, dict) and "id" in item}
            for field_id in required_ids:
                self.assertIn(field_id, ids)

    def test_qa_matrix_schema_cards_and_workflow(self) -> None:
        matrix_path = REPO_ROOT / "docs" / "QA-MATRIX.md"
        text = matrix_path.read_text(encoding="utf-8")
        rows = _parse_matrix_rows(text)
        self.assertGreater(len(rows), 0, "No rows parsed from docs/QA-MATRIX.md")

        cards = {row["Card"] for row in rows}
        for card in ("GC573", "GC570D", "HWS UHD", "GC553G2"):
            self.assertIn(card, cards, f"QA-MATRIX.md missing card: {card}")

        for row in rows:
            self.assertIn(row["Latest Result"], {"Pass", "Fail", "Untested"})
            self.assertIn(row["Tier"], {"Stable", "Beta", "Experimental"})
            self.assertTrue(row["Date"])
            self.assertTrue(row["Contributor"])

        self.assertIn("T2-VERIFICATION.md", text)
        self.assertIn("t2-verification.yml", text)
        self.assertIn("Accessibility Checklist (P6-2)", text)

    def test_changelog_recognizes_hardware_report_contributors(self) -> None:
        changelog = (REPO_ROOT / "CHANGELOG.md").read_text(encoding="utf-8")
        self.assertIn("## [Unreleased]", changelog)
        after_unreleased = changelog.split("## [Unreleased]", 1)[1]
        parts = after_unreleased.split("\n## [", 2)
        section = (
            parts[0]
            if "### Hardware Verification" in parts[0]
            else (parts[1] if len(parts) > 1 else "")
        )
        self.assertIn("### Hardware Verification", section)
        self.assertIn("docs/QA-MATRIX.md", section)
        for handle in ("@haxman", "@PolygonPrincess", "@Scyllinice", "@accola88"):
            self.assertIn(handle, section, f"CHANGELOG.md missing credit for {handle}")

    def test_readme_links_register_matrix_and_t2_template(self) -> None:
        readme = (REPO_ROOT / "README.md").read_text(encoding="utf-8")
        for needle in (
            "docs/QA-MATRIX.md",
            "docs/T2-VERIFICATION.md",
            "docs/CARDS.md",
            "SECURITY.md",
            "docs/THREAT_MODEL.md",
            "label%3Aplan%2Fhardening",
        ):
            self.assertIn(needle, readme, f"README.md missing reference: {needle}")

    def test_relative_markdown_links_resolve(self) -> None:
        doc_paths = (
            REPO_ROOT / "docs" / "T2-VERIFICATION.md",
            REPO_ROOT / "docs" / "QA-MATRIX.md",
            REPO_ROOT / "README.md",
            REPO_ROOT / "CONTRIBUTING.md",
        )
        for doc_path in doc_paths:
            stripped = FENCE_RE.sub("", doc_path.read_text(encoding="utf-8"))
            for match in LINK_RE.finditer(stripped):
                target = match.group(1).strip()
                if target.startswith(("http://", "https://", "mailto:", "#")):
                    continue
                rel = target.split("#", 1)[0]
                resolved = (doc_path.parent / rel).resolve()
                self.assertTrue(
                    resolved.exists(),
                    f"Broken relative link in {doc_path.name}: {target} -> {resolved}",
                )


if __name__ == "__main__":
    unittest.main()
