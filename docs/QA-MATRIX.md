# EverLive QA Matrix

This matrix records hardware verification results for every supported capture
card and its key features. It is the community-facing companion to
`tools/qa/run.py`: a row may only claim **Pass** when a recent harness report
(`qa-report.json`) or an equally explicit manual test result backs it.

## How to add a result

Follow the full Tier T2 guide in [`docs/T2-VERIFICATION.md`](T2-VERIFICATION.md)
for per-card commands, expected terminal/JSON output, and bundling steps:

1. Run the harness on the machine with the card connected:

   ```bash
   python3 tools/qa/run.py --card auto --record --audio --json qa-report.json
   ```

   Add `--suspend`, `--unplug`, `--bdf 0000:xx:yy.z`, or `--inputs 1,2`
   (GC570D) when those paths were exercised. Use `--card gc553g2` for the USB
   card. With the default `--output-dir qa-output`, outputs are written to
   `qa-output/qa-report.json` and `qa-output/logs/` (`doctor.json`,
   `detect.txt`, `engine-<card>.log`, `journalctl-everlive.log`).

2. Confirm the terminal summary ends with `overall_status: pass`,
   `qa-output/logs/doctor.json` reports `"errors": 0`, and `ffprobe` verified
   non-zero duration video (and audio when `--audio` was passed). Bundle the
   evidence with:

   ```bash
   tar -czf qa-bundle-<card>-YYYY-MM-DD.tar.gz -C qa-output qa-report.json logs
   ```

3. Submit and record the result:
   - **No PR required:** open a
     [T2 Hardware Verification issue](../.github/ISSUE_TEMPLATE/t2-verification.yml)
     and attach `qa-output/qa-report.json` + the `qa-output/logs/` bundle. A
     maintainer will record the row(s) below and credit your `@handle` in
     [`CHANGELOG.md`](../CHANGELOG.md).
   - **Pull Request / Release:** attach `qa-output/qa-report.json` and the
     `qa-output/logs/` bundle to the PR or GitHub Release as described in
     [`.github/PULL_REQUEST_TEMPLATE.md`](../.github/PULL_REQUEST_TEMPLATE.md)
     and [`docs/RELEASE.md`](RELEASE.md), then update the matching row(s) below
     with the result, date (`YYYY-MM-DD`), and your handle, and add your credit
     under `### Hardware Verification` in [`CHANGELOG.md`](../CHANGELOG.md).
   - Keep features that were not exercised as `Untested`; do not copy a
     `Pass` from another machine or another feature.

## Legend

| Result | Meaning |
|---|---|
| `Pass` | The feature was exercised on physical hardware and the harness (or an explicit manual check) passed. |
| `Fail` | A reproducible failure was observed; link the report and an issue. |
| `Untested` | No recent hardware evidence exists. This is the default. |

The tier column mirrors [`docs/CARDS.md`](CARDS.md): **Stable**, **Beta**, or
**Experimental**. `—` in the Date column means the original verification did
not record a date; it is not a claim of recency.

## Matrix

| Card | Feature | Tier | Latest Result | Date | Contributor | Notes / Command |
|---|---|---|---|---|---|---|
| GC573 | Video capture (`1440p60`, `1440p120`, `4K60`) | Stable | Pass | — | @haxman | PlayStation 5 verified at `1440p60`, `1440p120`, and `4K60` (SDR). `python3 tools/qa/run.py --card gc573 --record` |
| GC573 | HDR10 / HLG tonemapping (Hable) | Stable | Pass | — | @haxman | PS5 HDR10/HLG verified; SDR bypass is covered by the same capture run. |
| GC573 | HDMI audio (LPCM 2.0/5.1/7.1, AC-3, DTS) | Stable | Pass | — | @haxman | LPCM passthrough and AC-3/DTS decode documented on the verified setup. Add `--audio` to require an audio stream in the clip. |
| GC573 | EDID profiles (`Default`, `Force 1440p120`, `Force 1080p240`, custom `.bin`) | Stable | Untested | — | — | Needs a per-profile harness/manual run; custom EDIDs must be 256 bytes. |
| GC573 | LSFG-VK Frame Generation | Stable | Untested | — | — | Optional post-FrameGen path; not part of the default harness clip. |
| GC573 | S3 suspend/resume recovery | Stable | Untested | — | — | Opt in with `python3 tools/qa/run.py --card gc573 --suspend`. |
| GC573 | Standby daemon / cross-user handoff (`everlive_userd`) | Stable | Untested | — | — | Requires a second session/user; verify both handoff directions manually. |
| GC570D | Dual-input capture (HDMI 1 + HDMI 2) | Stable | Pass | — | @PolygonPrincess | Verified on physical hardware. `python3 tools/qa/run.py --card gc570d --inputs 1,2 --record` |
| GC570D | HDMI 1 3000-nit BT.2020 HDR-to-SDR LUT | Stable | Pass | — | @PolygonPrincess | Verified on physical hardware. |
| GC570D | Native downscaler (`640×480` … `1920×1080`) | Stable | Untested | — | — | Needs an explicit source-resolution sweep. |
| GC570D | Stereo LPCM capture (both inputs) | Stable | Pass | — | @PolygonPrincess | Verified on physical hardware; add `--audio` to the dual-input run. |
| GC570D | EDID policy / HPD pulses / PiP / RGB effects | Stable | Untested | — | — | Exercise from the Hub or engine CLI; not covered by the default harness. |
| HWS UHD | 4K60 capture (`4096×2160 @ 60`) | Beta | Pass | — | @Scyllinice | Verified per [`tools/openhws-userd/README.md`](../tools/openhws-userd/README.md). `python3 tools/qa/run.py --card hwsuhd --record` |
| HWS UHD | 1080p240 / 1440p | Beta | Untested | — | — | Not yet measured on hardware per `docs/CARDS.md`. |
| HWS UHD | 48 kHz stereo L-PCM audio tap (`EverLive Capture Audio`) | Beta | Untested | — | — | Run with `--audio`; confirm the PipeWire node in `pactl list short sources`. |
| HWS UHD | VFIO bind with bus reset disabled (`hws-vfio-bind.sh`) | Beta | Pass | — | @Scyllinice | Required for the verified 4K60 run. |
| HWS UHD | `v4l2loopback` / `LD_PRELOAD` virtual camera (`/dev/video64`) | Beta | Pass | — | @Scyllinice | Headless + v4l2loopback documented at `3840×2160 @ 60.00 fps`, 0 dropped. |
| GC553G2 | UVC 60 Hz capture | Experimental | Pass | — | @accola88 | USB/UVC AT protocol and descriptor switching tested on hardware (FW `1.0.10.2`). `python3 tools/qa/run.py --card gc553g2 --record` |
| GC553G2 | High-FPS MJPEG (`4K120/144`, `1440p120`, `1080p240`) | Experimental | Untested | — | — | Requires USB 3.2 Gen 2; run `python3 tools/everlive/gc553g2_control.py high-fps` then the harness. |
| GC553G2 | EDID modes / HDMI presets / HDR toggle | Experimental | Untested | — | — | AT commands are implemented; record an end-to-end run per mode. |
| GC553G2 | HID LampArray RGB | Experimental | Untested | — | — | `python3 tools/everlive/gc553g2_control.py rgb '#38BDF8'` plus a visual check. |
| GC553G2 | Hub UI end-to-end | Experimental | Untested | — | — | Explicitly pending in `docs/CARDS.md`. |
| Multi-card | Isolated sockets and per-card audio sinks (`play.sh --all`) | Stable | Untested | — | — | `./play.sh --all --record --headless --duration 60`; attach the report bundle. |
| Multi-card | Two-card co-load (`GC570D` + `GC573` / `HWS UHD`) | Stable | Untested | — | — | `python3 tools/qa/run.py --coload --record --audio --json qa-report-coload.json` |
| Multi-card | Synchronized multi-file recording | Stable | Untested | — | — | Verify one take per card/input with matching timestamps. |

## Accessibility Checklist (P6-2)

- [x] `IconButton`, `ToggleSwitch`, `SegmentedControl`, sliders, custom gauges (`VeyraPerfOrb`), and the video surface (`Capture Video Stage`) expose `accessibleName` / `accessibleDescription`.
- [x] Icon-only buttons sync `Qt.AccessibleDescription` from their tooltip text.
- [x] Palette tokens (`TEXT`, `LABEL`, `TEXT_MUTED`, `TEXT_DIM`) meet ≥ 4.5:1 WCAG AA contrast on Hub surfaces (`BG`, `SURFACE`, `SURFACE_RAISED`, `SURFACE_HOVER`, `INPUT_BG`).
- [x] Visible `:focus` / focus-ring styling on buttons, inputs, switches, sliders, and segmented controls.
- [x] `Reduced Motion` option in System → App Behavior disables switch/overlay animations and persists in `settings.json`.
- [ ] Manual Orca screen-reader pass and 200 % HiDPI (`1280×720`) visual sign-off on T1.
