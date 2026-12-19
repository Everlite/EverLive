#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-2.0-only
"""Unit tests for P7-4 documentation & drift checks (tools/check_docs.py)."""

from __future__ import annotations

import io
import shutil
import sys
import tempfile
import unittest
import urllib.error
from email.message import Message
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parents[3]
sys.path.insert(0, str(REPO_ROOT / "tools"))

import check_docs  # noqa: E402


class _FakeResponse:
    def __init__(self, status: int = 200) -> None:
        self.status = status

    def __enter__(self) -> _FakeResponse:
        return self

    def __exit__(self, *_args: object) -> None:
        return None


class TestDocsCheck(unittest.TestCase):
    def test_repo_passes_all_docs_checks(self) -> None:
        failures, groups = check_docs.run_all_checks(REPO_ROOT)
        self.assertEqual(groups, 7)
        self.assertEqual(failures, [], f"Repo docs-check failures: {failures}")
        self.assertEqual(check_docs.main(["--root", str(REPO_ROOT)]), 0)

    def test_makefile_and_ci_wire_docs_check(self) -> None:
        makefile = (REPO_ROOT / "Makefile").read_text(encoding="utf-8")
        self.assertIn("docs-check:", makefile)
        self.assertIn("tools/check_docs.py", makefile)
        ci_yml = (REPO_ROOT / ".github" / "workflows" / "ci.yml").read_text(encoding="utf-8")
        self.assertIn("make docs-check", ci_yml)
        pr_tmpl = (REPO_ROOT / ".github" / "PULL_REQUEST_TEMPLATE.md").read_text(encoding="utf-8")
        self.assertIn("make docs-check", pr_tmpl)

    def test_markdown_internal_links_and_anchors(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            (root / "docs").mkdir()
            (root / "docs" / "TARGET.md").write_text("# Target\n\n## Core Section\n", "utf-8")
            (root / "README.md").write_text(
                "# Home\n\n"
                "[ok](docs/TARGET.md#core-section)\n"
                "[missing](docs/MISSING.md)\n"
                "[bad-anchor](docs/TARGET.md#missing-anchor)\n",
                encoding="utf-8",
            )
            errs = check_docs.check_markdown_links(root)
            self.assertEqual(len(errs), 2)
            self.assertTrue(any("docs/MISSING.md" in e for e in errs))
            self.assertTrue(any("#missing-anchor" in e for e in errs))

    def test_external_links_timeout_allowlist_and_fallback(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            (root / "README.md").write_text(
                "# Links\n\n"
                "- [ok](https://example.org/ok)\n"
                "- [get](https://example.org/head-405)\n"
                "- [broken](https://example.org/not-found)\n"
                "- [timeout](https://example.org/slow)\n"
                "- [skip-host](https://discord.com/invite/abc)\n"
                "- [skip-prefix](https://builds.lsfg-vk.dev/test.tar.zst)\n",
                encoding="utf-8",
            )
            seen: list[tuple[str, str, float]] = []

            def fake_open(req, timeout=5.0):
                url = req.full_url
                method = req.get_method()
                seen.append((url, method, timeout))
                if url.endswith("/ok"):
                    return _FakeResponse(200)
                if url.endswith("/head-405"):
                    if method == "HEAD":
                        raise urllib.error.HTTPError(
                            url, 405, "Method Not Allowed", Message(), io.BytesIO(b"")
                        )
                    return _FakeResponse(200)
                if url.endswith("/not-found"):
                    raise urllib.error.HTTPError(url, 404, "Not Found", Message(), io.BytesIO(b""))
                if url.endswith("/slow"):
                    raise TimeoutError("timed out")
                raise AssertionError(f"Unexpected URL probed: {url}")

            errs = check_docs.check_markdown_links(
                root,
                check_external=True,
                external_timeout=2.5,
                url_opener=fake_open,
            )
            self.assertEqual(len(errs), 2, errs)
            self.assertTrue(any("HTTP 404" in e and "/not-found" in e for e in errs))
            self.assertTrue(any("timed out" in e and "/slow" in e for e in errs))
            self.assertFalse(any("discord.com" in u for u, _, _ in seen))
            self.assertFalse(any("builds.lsfg-vk.dev" in u for u, _, _ in seen))
            self.assertIn(("https://example.org/head-405", "GET", 2.5), seen)

    def test_code_fences_require_language_and_closing(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            (root / "GOOD.md").write_text(
                "````markdown\n```text\nhello\n```\n````\n",
                encoding="utf-8",
            )
            (root / "BAD_EMPTY.md").write_text("```\nplain\n```\n", encoding="utf-8")
            (root / "BAD_LANG.md").write_text("```boguslang\nx\n```\n", encoding="utf-8")
            (root / "UNCLOSED.md").write_text("```bash\necho hi\n", encoding="utf-8")

            errs = check_docs.check_code_fences(root)
            self.assertEqual(len(errs), 3, errs)
            self.assertTrue(any("BAD_EMPTY.md:1" in e for e in errs))
            self.assertTrue(any("BAD_LANG.md:1" in e for e in errs))
            self.assertTrue(any("UNCLOSED.md:1" in e for e in errs))

    def test_version_and_env_constant_drift_fail(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            (root / "VERSION").write_text("9.9.9\n", encoding="utf-8")
            (root / "README.md").write_text("version-v1.0.0-blue.svg\n", encoding="utf-8")
            (root / "docs").mkdir()
            (root / "docs" / "FRAMEGEN.md").write_text(
                "Use `PRESERVE_SWAPCHAIN_IMAGE_COUNT=1`.\n",
                encoding="utf-8",
            )
            (root / "tools").mkdir()
            (root / "tools" / "check_version_sync.py").write_text(
                (REPO_ROOT / "tools" / "check_version_sync.py").read_text(encoding="utf-8"),
                encoding="utf-8",
            )

            ver_errs = check_docs.check_versions(root)
            self.assertTrue(any("README.md" in e for e in ver_errs))
            self.assertTrue(any("PKGBUILD" in e for e in ver_errs))

            env_errs = check_docs.check_env_and_constants(root)
            self.assertEqual(len(env_errs), 1)
            self.assertIn("PRESERVE_SWAPCHAIN_IMAGE_COUNT", env_errs[0])

    def test_stale_generated_files_and_hotkeys_fail(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            for rel in (
                "data/cards",
                "tools/cards",
                "tools/libeverlive-core/osd",
                "tools/everlive",
                "tools/opengc573-userd/src",
                "tools/opengc570d-userd/src",
                "packaging/libexec",
                "docs",
            ):
                (root / rel).mkdir(parents=True, exist_ok=True)
            for card in (REPO_ROOT / "data" / "cards").glob("*.json"):
                shutil.copy2(card, root / "data" / "cards" / card.name)
            shutil.copy2(
                REPO_ROOT / "tools" / "cards" / "gen.py", root / "tools" / "cards" / "gen.py"
            )
            for f in (
                "tools/libeverlive-core/everlive_card_registry.h",
                "tools/everlive/card_profile_data.py",
                "packaging/libexec/everlive-card-env",
                "docs/CARDS.md",
                "docs/CONTROLS.md",
                "tools/everlive/gen_osd_theme.py",
                "tools/everlive/ui_theme.py",
                "tools/libeverlive-core/osd/everlive_osd_theme.h",
                "tools/everlive/everlive_viewer.py",
                "tools/everlive/everlive_display.c",
                "tools/opengc573-userd/src/gc573_user_streamer.c",
                "tools/opengc570d-userd/src/gc570d_everlive.c",
            ):
                shutil.copy2(REPO_ROOT / f, root / f)

            (root / "tools" / "everlive" / "card_profile_data.py").write_text("# stale\n", "utf-8")
            (root / "tools" / "libeverlive-core" / "osd" / "everlive_osd_theme.h").write_text(
                "/* stale */\n", "utf-8"
            )
            controls = root / "docs" / "CONTROLS.md"
            controls.write_text(
                controls.read_text(encoding="utf-8").replace(
                    "<kbd>Ctrl</kbd> + <kbd>R</kbd>",
                    "<kbd>Ctrl</kbd> + <kbd>Alt</kbd> + <kbd>F24</kbd>",
                ),
                encoding="utf-8",
            )

            errs = check_docs.check_generated_files(root)
            self.assertTrue(any("card_profile_data.py" in e for e in errs), errs)
            self.assertTrue(any("everlive_osd_theme.h" in e for e in errs), errs)
            self.assertTrue(any("docs/CONTROLS.md" in e for e in errs), errs)
            self.assertTrue(any("F24" in e for e in errs), errs)

    def test_german_strings_and_removed_paths_fail_with_historical_allowlist(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            (root / "tools" / "everlive").mkdir(parents=True)
            (root / "docs" / "audit").mkdir(parents=True)

            (root / "play.sh").write_text(
                '#!/usr/bin/env bash\necho "Treiber nicht gefunden"\n',
                encoding="utf-8",
            )
            (root / "tools" / "everlive" / "helper.c").write_text(
                'void f(void) { printf("Fenstererstellung fehlgeschlagen"); }\n',
                encoding="utf-8",
            )
            (root / "tools" / "everlive" / "helper.py").write_text(
                'MSG = "Verbindung fehlgeschlagen"\n',
                encoding="utf-8",
            )
            (root / "docs" / "GUIDE.md").write_text(
                "Run `vfio_bind.sh` with `/dev/video62`.\n",
                encoding="utf-8",
            )
            # Historical docs must be allowlisted
            (root / "CHANGELOG.md").write_text("Removed `vfio_bind.sh`.\n", encoding="utf-8")
            (root / "docs" / "audit" / "2026-11.md").write_text(
                "Old `vfio_bind.sh` and `/dev/video62` and Prüfung.\n",
                encoding="utf-8",
            )

            de_errs = check_docs.check_no_german_strings(root)
            self.assertEqual(len(de_errs), 3, de_errs)
            self.assertTrue(any("play.sh:2" in e for e in de_errs))
            self.assertTrue(any("helper.c:1" in e for e in de_errs))
            self.assertTrue(any("helper.py:1" in e for e in de_errs))

            rm_errs = check_docs.check_removed_references(root)
            self.assertEqual(len(rm_errs), 2, rm_errs)
            self.assertTrue(any("vfio_bind.sh" in e for e in rm_errs))
            self.assertTrue(any("/dev/video62" in e for e in rm_errs))


if __name__ == "__main__":
    unittest.main()
