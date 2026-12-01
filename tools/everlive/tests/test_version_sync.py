import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parents[3]
sys.path.insert(0, str(REPO_ROOT / "tools"))

import check_version_sync  # noqa: E402


def _make_minimal_tree(dst: Path, version: str = "2.0.3") -> None:
    (dst / "VERSION").write_text(f"{version}\n", encoding="utf-8")
    (dst / "README.md").write_text(
        f"[![Version](https://img.shields.io/badge/version-v{version}-blue.svg)]()\n",
        encoding="utf-8",
    )
    (dst / "CHANGELOG.md").write_text(
        f"## [Unreleased]\n\n## [{version}] - 2026-12-01\n",
        encoding="utf-8",
    )
    (dst / "packaging" / "arch" / "everlive").mkdir(parents=True)
    (dst / "packaging" / "arch" / "everlive" / "PKGBUILD").write_text(
        f"pkgver={version}\n", encoding="utf-8"
    )
    (dst / "packaging" / "everlive.desktop").write_text(
        "[Desktop Entry]\nName=EverLive\nExec=everlive\nType=Application\n",
        encoding="utf-8",
    )
    (dst / "tools" / "opengc573-userd").mkdir(parents=True)
    (dst / "tools" / "opengc573-userd" / "README.md").write_text(
        f'{{"version":"{version}"}}\n', encoding="utf-8"
    )
    (dst / "docs").mkdir(parents=True)
    (dst / "docs" / "ADDING_A_NEW_CARD.md").write_text(
        f'    "version": "{version}",\n', encoding="utf-8"
    )
    (dst / "docs" / "RELEASE.md").write_text("# Release\n", encoding="utf-8")


class TestVersionSync(unittest.TestCase):
    def test_repo_versions_match_single_source(self):
        self.assertEqual(check_version_sync.check_repo_versions(REPO_ROOT), [])

    def test_mismatch_pkgbuild_is_reported(self):
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            _make_minimal_tree(root, "2.0.3")
            pkg = root / "packaging" / "arch" / "everlive" / "PKGBUILD"
            pkg.write_text("pkgver=2.0.2\n", encoding="utf-8")
            errors = check_version_sync.check_repo_versions(root)
            self.assertTrue(any("PKGBUILD" in e for e in errors))

    def test_mismatch_changelog_is_reported(self):
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            _make_minimal_tree(root, "2.0.3")
            (root / "CHANGELOG.md").write_text("## [2.0.2] - 2026-11-27\n", encoding="utf-8")
            errors = check_version_sync.check_repo_versions(root)
            self.assertTrue(any("CHANGELOG.md" in e for e in errors))

    def test_play_sh_and_viewer_version_flags(self):
        expected = check_version_sync.read_version(REPO_ROOT)
        play = subprocess.run(
            ["bash", str(REPO_ROOT / "play.sh"), "--version"],
            capture_output=True,
            text=True,
            check=True,
        )
        self.assertIn(expected, play.stdout)

        viewer = subprocess.run(
            [
                sys.executable,
                str(REPO_ROOT / "tools" / "everlive" / "everlive_viewer.py"),
                "--version",
            ],
            capture_output=True,
            text=True,
            check=True,
        )
        self.assertIn(expected, viewer.stdout)

    def test_release_script_help_succeeds(self):
        if shutil.which("bash") is None:
            self.skipTest("bash not found")
        proc = subprocess.run(
            ["bash", str(REPO_ROOT / "tools" / "release.sh"), "--help"],
            capture_output=True,
            text=True,
            check=True,
        )
        self.assertIn("Usage: tools/release.sh", proc.stdout)
