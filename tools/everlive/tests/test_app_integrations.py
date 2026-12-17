#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-2.0-only
"""Unit tests for per-application virtual-camera launchers."""

from __future__ import annotations

import os
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))

import app_integrations as ai  # noqa: E402


def _write_desktop(directory: Path, name: str, text: str) -> Path:
    path = directory / name
    path.write_text(text, encoding="utf-8")
    return path


class ParsingTests(unittest.TestCase):
    def test_parse_native_app(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            path = _write_desktop(
                Path(tmp),
                "com.obsproject.Studio.desktop",
                """
[Desktop Entry]
Type=Application
Name=OBS Studio
Exec=obs %F
Icon=obs
TryExec=/bin/sh
""",
            )
            entry = ai._parse_desktop(path)
            self.assertIsNotNone(entry)
            assert entry is not None
            self.assertEqual(entry.name, "OBS Studio")
            self.assertFalse(entry.sandboxed)
            self.assertTrue(ai._matches_known_app(entry))

    def test_parse_flatpak_app(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            path = _write_desktop(
                Path(tmp),
                "com.discordapp.Discord.desktop",
                """
[Desktop Entry]
Type=Application
Name=Discord
Exec=/usr/bin/flatpak run --branch=stable com.discordapp.Discord %U
Icon=com.discordapp.Discord
X-Flatpak=com.discordapp.Discord
""",
            )
            entry = ai._parse_desktop(path)
            self.assertIsNotNone(entry)
            assert entry is not None
            self.assertTrue(entry.flatpak)
            self.assertTrue(entry.sandboxed)

    def test_parse_brave_app(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            path = _write_desktop(
                Path(tmp),
                "brave-browser.desktop",
                """
[Desktop Entry]
Type=Application
Name=Brave Web Browser
Exec=/usr/bin/brave-browser-stable %U
Icon=brave-browser
""",
            )
            entry = ai._parse_desktop(path)
            self.assertIsNotNone(entry)
            assert entry is not None
            self.assertTrue(ai._matches_known_app(entry))

    def test_ignores_discord_game_entries(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            path = _write_desktop(
                Path(tmp),
                "discord-123.desktop",
                """
[Desktop Entry]
Type=Application
Name=Game 123
Exec=/usr/bin/game %u
""",
            )
            entry = ai._parse_desktop(path)
            self.assertIsNotNone(entry)
            assert entry is not None
            self.assertFalse(ai._matches_known_app(entry))


class LauncherTests(unittest.TestCase):
    def test_create_and_remove(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            home = Path(tmp)
            apps_dir = home / ".local/share/applications"
            apps_dir.mkdir(parents=True)
            library = home / "libgc570d-v4l2.so"
            library.write_bytes(b"\x7fELF")
            with mock.patch.object(Path, "home", return_value=home):
                app = ai.AppEntry(
                    desktop_id="discord.desktop",
                    name="Discord",
                    exec_line="/usr/bin/discord %U",
                    icon="discord",
                    desktop_path=str(apps_dir / "discord.desktop"),
                    flatpak=False,
                    snap=False,
                )
                ok, message = ai.create_launcher(app, str(library))
                self.assertTrue(ok, message)
                path = ai.launcher_path(app)
                self.assertTrue(path.is_file())
                text = path.read_text(encoding="utf-8")
                self.assertIn("X-EverLive-Preload=true", text)
                self.assertIn(f"LD_PRELOAD={library}", text)
                ok, message = ai.remove_launcher(app)
                self.assertTrue(ok, message)
                self.assertFalse(path.exists())

    def test_flatpak_is_rejected(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            home = Path(tmp)
            library = home / "libgc570d-v4l2.so"
            library.write_bytes(b"\x7fELF")
            app = ai.AppEntry(
                desktop_id="com.discordapp.Discord.desktop",
                name="Discord",
                exec_line="/usr/bin/flatpak run com.discordapp.Discord",
                icon="discord",
                desktop_path="",
                flatpak=True,
                snap=False,
            )
            with mock.patch.object(Path, "home", return_value=home):
                ok, message = ai.create_launcher(app, str(library))
            self.assertFalse(ok)
            self.assertIn("sandbox", message.lower())

    def test_install_launchers_creates_native_and_skips_sandboxed(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            home = Path(tmp)
            apps_dir = home / ".local/share/applications"
            apps_dir.mkdir(parents=True)
            library = home / "libgc573-v4l2.so"
            library.write_bytes(b"\x7fELF")
            native = ai.AppEntry(
                desktop_id="com.obsproject.Studio.desktop",
                name="OBS Studio",
                exec_line="obs %F",
                icon="obs",
                desktop_path="/usr/share/applications/com.obsproject.Studio.desktop",
                flatpak=False,
                snap=False,
            )
            sandboxed = ai.AppEntry(
                desktop_id="com.discordapp.Discord.desktop",
                name="Discord",
                exec_line="/usr/bin/flatpak run com.discordapp.Discord",
                icon="discord",
                desktop_path="/var/lib/flatpak/exports/share/applications/com.discordapp.Discord.desktop",
                flatpak=True,
                snap=False,
            )
            with mock.patch.object(Path, "home", return_value=home):
                results = ai.install_launchers(str(library), apps=[native, sandboxed])
                self.assertTrue(results[0][1], results[0][2])
                self.assertFalse(results[1][1])
                self.assertIn("sandbox", results[1][2].lower())
                self.assertTrue(ai.launcher_path(native).is_file())
                self.assertFalse(ai.launcher_path(sandboxed).exists())

                again = ai.install_launchers(str(library), apps=[native])
                self.assertTrue(again[0][1])
                self.assertIn("already", again[0][2].lower())

    def test_preload_library_lookup(self) -> None:
        from types import SimpleNamespace

        with tempfile.TemporaryDirectory() as tmp:
            profile = SimpleNamespace(preload_library="libeverlive-test-camera.so")
            library = Path(tmp) / profile.preload_library
            library.write_bytes(b"\x7fELF")
            found = ai.find_preload_library(profile, [tmp])
            self.assertEqual(found, str(library))


class ObsDetectionTests(unittest.TestCase):
    def _entry(
        self,
        *,
        desktop_id: str = "com.obsproject.Studio.desktop",
        name: str = "OBS Studio",
        exec_line: str = "obs %F",
        flatpak: bool = False,
        snap: bool = False,
    ) -> ai.AppEntry:
        return ai.AppEntry(
            desktop_id=desktop_id,
            name=name,
            exec_line=exec_line,
            icon="obs",
            desktop_path=f"/usr/share/applications/{desktop_id}",
            flatpak=flatpak,
            snap=snap,
        )

    def test_detect_native_obs_with_and_without_shortcut(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            home = Path(tmp)
            obs_entry = self._entry()
            with mock.patch.object(Path, "home", return_value=home):
                info = ai.detect_obs(apps=[obs_entry])
                self.assertTrue(info.installed)
                self.assertEqual(info.packaging, "native")
                self.assertFalse(info.sandboxed)
                self.assertFalse(info.launcher_installed)
                self.assertEqual(info.status_label, "Native")

                library = home / "libgc573-v4l2.so"
                library.write_bytes(b"\x7fELF")
                ok, msg = ai.create_launcher(obs_entry, str(library))
                self.assertTrue(ok, msg)

                info_after = ai.detect_obs(apps=[obs_entry])
                self.assertTrue(info_after.launcher_installed)
                self.assertEqual(info_after.status_label, "Native · Shortcut")

    def test_detect_flatpak_and_snap_obs(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            home = Path(tmp)
            flatpak_obs = self._entry(
                exec_line="/usr/bin/flatpak run com.obsproject.Studio",
                flatpak=True,
            )
            snap_obs = self._entry(
                desktop_id="obs-studio.desktop",
                exec_line="snap run obs-studio",
                snap=True,
            )
            with mock.patch.object(Path, "home", return_value=home):
                fp = ai.detect_obs(apps=[flatpak_obs])
                self.assertTrue(fp.installed)
                self.assertEqual(fp.packaging, "flatpak")
                self.assertTrue(fp.sandboxed)
                self.assertEqual(fp.status_label, "Flatpak (sandbox)")

                sn = ai.detect_obs(apps=[snap_obs])
                self.assertTrue(sn.installed)
                self.assertEqual(sn.packaging, "snap")
                self.assertTrue(sn.sandboxed)

    def test_prefers_native_over_flatpak(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            home = Path(tmp)
            flatpak_obs = self._entry(
                exec_line="/usr/bin/flatpak run com.obsproject.Studio",
                flatpak=True,
            )
            native_obs = self._entry(desktop_id="obs.desktop", exec_line="obs")
            with mock.patch.object(Path, "home", return_value=home):
                info = ai.detect_obs(apps=[flatpak_obs, native_obs])
                self.assertEqual(info.packaging, "native")
                self.assertFalse(info.sandboxed)

    def test_falls_back_to_path_binary_or_missing(self) -> None:
        info = ai.detect_obs(apps=[], which=lambda name: "/usr/bin/obs" if name == "obs" else None)
        self.assertTrue(info.installed)
        self.assertEqual(info.packaging, "native")
        self.assertEqual(info.binary, "/usr/bin/obs")

        missing = ai.detect_obs(apps=[], which=lambda _name: None)
        self.assertFalse(missing.installed)
        self.assertEqual(missing.packaging, "missing")
        self.assertEqual(missing.status_label, "Not detected")


class ObsSetupPlanTests(unittest.TestCase):
    def test_clean_exec_command_strips_desktop_field_codes(self) -> None:
        self.assertEqual(ai._clean_exec_command("obs %F"), "obs")
        self.assertEqual(
            ai._clean_exec_command("/usr/bin/obs --startstreaming %U"),
            "/usr/bin/obs --startstreaming",
        )

    def test_plan_for_all_four_manifest_profiles(self) -> None:
        import card_profile

        native_obs = ai.ObsInfo(
            installed=True,
            packaging="native",
            entry=ai.AppEntry(
                desktop_id="com.obsproject.Studio.desktop",
                name="OBS Studio",
                exec_line="obs %F",
                icon="obs",
                desktop_path="/usr/share/applications/com.obsproject.Studio.desktop",
                flatpak=False,
                snap=False,
            ),
            launcher_installed=False,
        )

        for slug in ("gc573", "gc570d", "hwsuhd", "gc553g2"):
            prof = card_profile.static_profile(slug)
            lib_path = f"/usr/local/lib/{prof.preload_library}" if prof.preload_library else ""
            plan = ai.build_obs_setup_plan(
                prof,
                obs=native_obs,
                apps=[native_obs.entry],
                preload_library_path=lib_path,
                path_exists=lambda _p: False,
            )
            self.assertEqual(
                [s.key for s in plan.statuses],
                ["obs", "preload", "loopback", "audio_tap"],
            )
            if prof.is_uvc:
                self.assertEqual(plan.recommended_path, "uvc")
                self.assertIn("USB UVC", plan.snippet)
            else:
                self.assertEqual(plan.recommended_path, "preload")
                self.assertIn(prof.preload_library, plan.snippet)
                for node in prof.preload_nodes:
                    self.assertIn(node, plan.snippet)
                self.assertIn(ai.DEFAULT_AUDIO_TAP_NODE, plan.snippet)

    def test_sandboxed_obs_recommends_loopback(self) -> None:
        import card_profile

        prof = card_profile.static_profile("gc573")
        flatpak_obs = ai.ObsInfo(
            installed=True,
            packaging="flatpak",
            entry=ai.AppEntry(
                desktop_id="com.obsproject.Studio.desktop",
                name="OBS Studio",
                exec_line="/usr/bin/flatpak run com.obsproject.Studio",
                icon="obs",
                desktop_path=(
                    "/var/lib/flatpak/exports/share/applications/"
                    "com.obsproject.Studio.desktop"
                ),
                flatpak=True,
                snap=False,
            ),
            launcher_installed=False,
        )
        plan = ai.build_obs_setup_plan(
            prof,
            obs=flatpak_obs,
            apps=[flatpak_obs.entry],
            preload_library_path="/usr/local/lib/libgc573-v4l2.so",
            v4l2_enabled=True,
            audio_tap_enabled=True,
            audio_tap_sink_present=True,
            path_exists=lambda p: p in prof.v4l2_nodes,
        )
        self.assertEqual(plan.recommended_path, "loopback")
        for node in prof.v4l2_nodes:
            self.assertIn(node, plan.snippet)
        statuses = {s.key: s for s in plan.statuses}
        self.assertEqual(statuses["obs"].tone, "warn")
        self.assertEqual(statuses["loopback"].state, "Enabled")
        self.assertEqual(statuses["audio_tap"].state, "Active")

    def test_doc_links_point_to_existing_repo_docs(self) -> None:
        repo_root = Path(__file__).resolve().parents[3]
        obs_md = repo_root / ai.DOCS_OBS_RELPATH
        ts_md = repo_root / ai.DOCS_TROUBLESHOOTING_RELPATH
        self.assertTrue(obs_md.is_file())
        self.assertTrue(ts_md.is_file())
        self.assertIn("OBS Shows Black Screen on Startup", ts_md.read_text(encoding="utf-8"))


if __name__ == "__main__":
    unittest.main()
