# SPDX-License-Identifier: GPL-2.0-only
"""Validate the 2026-11 audit register, cross-links, and Done criteria."""

from __future__ import annotations

import re
import unittest
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parents[3]
AUDIT_PATH = REPO_ROOT / "docs" / "audit" / "2026-11.md"

REQUIRED_COLUMNS = (
    "ID",
    "Finding",
    "Severity",
    "Verification",
    "Disposition",
    "Plan Task",
    "Issue",
    "Owner",
    "Release",
    "Status",
)

LINK_RE = re.compile(r"\[[^\]]+\]\(([^)]+)\)")
ISSUE_REF_RE = re.compile(r"#(\d+)")


def _parse_finding_rows(text: str) -> list[dict[str, str]]:
    """Extract rows from all Step-0 finding tables in *text*."""
    rows: list[dict[str, str]] = []
    headers: list[str] | None = None
    for raw_line in text.splitlines():
        line = raw_line.strip()
        if not line.startswith("|"):
            headers = None
            continue
        cells = [c.strip() for c in line.strip("|").split("|")]
        if cells == list(REQUIRED_COLUMNS):
            headers = cells
            continue
        if headers is None:
            continue
        if all(set(c) <= {"-", ":"} for c in cells):
            continue
        if len(cells) != len(headers):
            raise AssertionError(f"Malformed table row ({len(cells)} cols): {line}")
        rows.append(dict(zip(headers, cells, strict=True)))
    return rows


class AuditRegisterTests(unittest.TestCase):
    def setUp(self) -> None:
        self.assertTrue(AUDIT_PATH.is_file(), f"Missing {AUDIT_PATH}")
        self.text = AUDIT_PATH.read_text(encoding="utf-8")
        self.rows = _parse_finding_rows(self.text)

    def test_required_columns_and_unique_ids(self) -> None:
        self.assertGreaterEqual(len(self.rows), 61)
        seen_ids: set[str] = set()
        for row in self.rows:
            finding_id = row["ID"].strip("`")
            self.assertTrue(finding_id.startswith("AUD-"), f"Unexpected ID: {finding_id}")
            self.assertNotIn(finding_id, seen_ids, f"Duplicate ID: {finding_id}")
            seen_ids.add(finding_id)
            for col in REQUIRED_COLUMNS:
                self.assertTrue(row[col], f"{finding_id} has empty {col}")

    def test_confirmed_critical_high_have_owner_and_release(self) -> None:
        invalid_releases = {"", "-", "—", "TBD", "N/A"}
        for row in self.rows:
            finding_id = row["ID"].strip("`")
            severity = row["Severity"].lower()
            verification = row["Verification"].lower()
            if "stale" in verification:
                continue
            if severity.startswith("critical") or severity.startswith("high"):
                self.assertIn("@", row["Owner"], f"{finding_id} missing @owner: {row['Owner']}")
                release = row["Release"].strip("`")
                self.assertNotIn(
                    release,
                    invalid_releases,
                    f"{finding_id} missing release: {row['Release']}",
                )

    def test_all_hardening_issues_referenced(self) -> None:
        referenced = {int(m.group(1)) for m in ISSUE_REF_RE.finditer(self.text)}
        missing = [num for num in range(83, 144) if num not in referenced]
        self.assertEqual(missing, [], f"Missing hardening issue references: {missing}")

    def test_cross_links_in_docs_and_release_tooling(self) -> None:
        expected = [
            (REPO_ROOT / "SECURITY.md", "docs/audit/2026-11.md"),
            (REPO_ROOT / "docs" / "THREAT_MODEL.md", "audit/2026-11.md"),
            (REPO_ROOT / "README.md", "docs/audit/2026-11.md"),
            (REPO_ROOT / "CHANGELOG.md", "docs/audit/2026-11.md"),
            (REPO_ROOT / "docs" / "RELEASE.md", "docs/audit/2026-11.md"),
            (REPO_ROOT / "tools" / "release.sh", "docs/audit/2026-11.md"),
        ]
        for path, needle in expected:
            content = path.read_text(encoding="utf-8")
            self.assertIn(needle, content, f"{path.name} does not reference {needle}")

    def test_relative_markdown_links_resolve(self) -> None:
        base_dir = AUDIT_PATH.parent
        for match in LINK_RE.finditer(self.text):
            target = match.group(1).strip()
            if target.startswith(("http://", "https://", "mailto:", "#")):
                continue
            rel = target.split("#", 1)[0]
            resolved = (base_dir / rel).resolve()
            self.assertTrue(
                resolved.exists(),
                f"Broken relative link in {AUDIT_PATH.name}: {target} -> {resolved}",
            )


if __name__ == "__main__":
    unittest.main()
