# Tier T2 Community Hardware Verification Template

Tier **T2** verification runs EverLive's hardware-in-the-loop QA harness
([`tools/qa/run.py`](../tools/qa/run.py)) on physical capture hardware with a
live HDMI or USB source. Accepted reports update
[`docs/QA-MATRIX.md`](QA-MATRIX.md) and credit contributors in
[`CHANGELOG.md`](../CHANGELOG.md) under `### Hardware Verification`.

---

## Prerequisites

1. **Built or installed EverLive:**
   - `./build.sh` (or `make` + `make hwsuhd` if testing an HWS UHD card) or
     a system install via `sudo ./install.sh`.
   - `everlive-ctl` available in `tools/libeverlive-core/` or `$PATH`.
2. **Connected hardware:**
   - Capture card installed/connected and an active HDMI/USB source (console,
     PC, or scaler) outputting video (and audio when testing `--audio`).
3. **Runtime tools:**
   - `ffmpeg` and `ffprobe` (for clip recording and stream verification)
   - `v4l2-ctl` (from `v4l-utils`, for V4L2 node verification)
   - `pactl` or `pw-dump` (PipeWire/PulseAudio check when `--audio` is enabled)

---

## Exact Commands

### 1. Dry-run preflight (no hardware changes)

Preview the planned commands and detected hardware before touching VFIO or
engines:

```bash
python3 tools/qa/run.py --card auto --dry-run
```

### 2. Standard T2 verification (auto-detected card)

Runs detection, `everlive-ctl doctor`, VFIO bind (PCIe), engine startup, SHM
heartbeat, V4L2 node check, live capture, 5-second recording + `ffprobe`,
PipeWire audio check, and log collection:

```bash
python3 tools/qa/run.py --card auto --record --audio --json qa-report.json
```

### 3. Per-card commands

| Card | Command |
|---|---|
| **GC573** (PCIe) | `python3 tools/qa/run.py --card gc573 --record --audio --json qa-report.json` |
| **GC570D** (PCIe, dual input) | `python3 tools/qa/run.py --card gc570d --inputs 1,2 --record --audio --json qa-report.json` |
| **HWS UHD** (PCIe) | `python3 tools/qa/run.py --card hwsuhd --record --audio --json qa-report.json` |
| **GC553G2** (USB/UVC) | `python3 tools/qa/run.py --card gc553g2 --record --audio --json qa-report.json` |
| **Two-card co-load** (GC570D + GC573 / HWS UHD) | `python3 tools/qa/run.py --coload --record --audio --json qa-report-coload.json` |

### 4. Optional & destructive flags

- `--bdf 0000:xx:yy.z` — target a specific PCI slot when multiple cards are installed.
- `--coload` — run two-card co-load verification pairing `gc570d` with one other PCIe card (`--peer-card auto|gc573|hwsuhd`, `--coload --dry-run` to preview).
- `--duration 30` — extend capture/recording duration in seconds (default: `5`).
- `--no-record` — run live capture checks without recording an `.mkv` clip.
- `--suspend` — opt in to an S3 suspend/resume cycle (`rtcwake` / `systemctl suspend`) and post-resume heartbeat check.
- `--unplug` — opt in to a PCIe VFIO unbind/rebind hot-replug check (requires a harness-owned engine; skipped on `gc553g2`).

---

## Output Files & Log Bundling

With the default `--output-dir qa-output`, passing a relative
`--json qa-report.json` writes all artifacts under `qa-output/`:

- `qa-output/qa-report.json` — structured JSON report (`schema_version: "1.0"`).
- `qa-output/logs/doctor.json` — `everlive-ctl doctor --json --verbose` output.
- `qa-output/logs/detect.txt` — `everlive-ctl detect` output (plus `gc553g2_control.py status --no-at` on GC553G2).
- `qa-output/logs/engine-<card>.log` — engine stdout/stderr when the harness launched the engine.
- `qa-output/logs/journalctl-everlive.log` — last 200 lines of `everlive.service` (when `journalctl` is available).
- `qa-output/qa-<card>-input<N>.mkv` — recorded verification clip checked by `ffprobe` (optional to attach; attach only if debugging video/audio).

Package `qa-report.json` and `logs/` into a single archive for upload:

```bash
tar -czf qa-bundle-<card>-YYYY-MM-DD.tar.gz -C qa-output qa-report.json logs
```

---

## Expected Output

A passing run exits with status `0` and prints a summary table ending with
`overall_status: pass`:

```text
EverLive QA — gc573 (Stable)
STEP             STATUS      MS  DETAIL
------------------------------------------------------------------------------
detect           pass        42  selected, bdf, pci_cards
doctor           pass        85  ok, errors, warnings
bind             pass        18  driver, status
start_engine     pass       612  state, pid, command
shm_heartbeat    pass       210  pid, streaming, signal
verify_node      pass        14  inputs
capture          pass      5012  pid, streaming, signal
record           pass      5340  encoder, audio_source, files
verify_file      pass        65  files
audio_route      pass        19  commands, matches
suspend          skip         0  not requested
unplug           skip         0  not requested
shutdown         pass       120  pid, returncode
collect_logs     pass        15  directory, files
------------------------------------------------------------------------------
overall_status: pass  (12 pass, 0 fail, 2 skip; 11.57 s)
report: /path/to/EverLive/qa-output/qa-report.json
artifacts:
  /path/to/EverLive/qa-output/qa-gc573-input1.mkv
  /path/to/EverLive/qa-output/logs/doctor.json
  /path/to/EverLive/qa-output/logs/detect.txt
  /path/to/EverLive/qa-output/logs/journalctl-everlive.log
  /path/to/EverLive/qa-output/logs/engine-gc573.log
```

### Pass Criteria

- **Exit code:** `0` (`overall_status: pass`).
- **`qa-output/qa-report.json`:** `"schema_version": "1.0"`, `"overall_status": "pass"`, and `"summary.failed": 0`.
- **`qa-output/logs/doctor.json`:** `"ok": true` and `"errors": 0`.
- **`verify_file` step:** `duration_s > 0`, a non-null `video` stream, and (when `--audio` is passed) a non-null `audio` stream.
- **Expected `skip` steps:**
  - `suspend` and `unplug` unless `--suspend` / `--unplug` were requested.
  - `bind`, `start_engine`, and `shm_heartbeat` on `gc553g2` (uses kernel `uvcvideo`).
  - `shutdown` when the harness attaches to an already-running engine.

> **Clean-room & privacy note:** Attach only clean-room QA reports and logs (no
> proprietary firmware dumps or vendor SDK files). You may redact local
> hostnames in `qa-output/qa-report.json` if preferred.

---

## Where to Attach `qa-report.json` + Logs

1. **T2 Hardware Verification Issue (recommended for hardware reports — no PR needed):**
   Open an issue using
   [`.github/ISSUE_TEMPLATE/t2-verification.yml`](../.github/ISSUE_TEMPLATE/t2-verification.yml),
   paste the terminal summary, and attach `qa-output/qa-report.json` plus the
   `qa-output/logs/` archive (`qa-bundle-<card>-YYYY-MM-DD.tar.gz`). A
   maintainer will record the verified row(s) in [`docs/QA-MATRIX.md`](QA-MATRIX.md)
   and credit your `@handle` in [`CHANGELOG.md`](../CHANGELOG.md).
2. **Pull Request (for code or matrix PRs):**
   Attach `qa-output/qa-report.json` and the `qa-output/logs/` bundle to the PR
   per [`.github/PULL_REQUEST_TEMPLATE.md`](../.github/PULL_REQUEST_TEMPLATE.md),
   update the matching row(s) in [`docs/QA-MATRIX.md`](QA-MATRIX.md), and add
   your credit under `### Hardware Verification` in [`CHANGELOG.md`](../CHANGELOG.md).
3. **GitHub Release / Release QA:**
   Attach the report and log bundle to the release assets or release QA issue
   per [`docs/RELEASE.md`](RELEASE.md).

---

## Copy-Paste Report Block

If posting a verification comment outside the issue form, use this block:

````markdown
### T2 Hardware Verification Report

- **Card:** `<gc573 | gc570d | hwsuhd | gc553g2>`
- **PCI BDF / USB Port:** `<0000:xx:yy.z or USB port>`
- **Source / Signal / Audio:** `<e.g. PS5 1440p120 HDR10 + LPCM 2.0>`
- **OS / Kernel / Desktop:** `<e.g. Arch Linux, 6.x, KDE Plasma 6 Wayland>`
- **Command:** `python3 tools/qa/run.py --card auto --record --audio --json qa-report.json`
- **Result:** `Pass` / `Fail`
- **Date:** `YYYY-MM-DD`

<details>
<summary>Terminal Summary</summary>

```text
<paste tools/qa/run.py summary output>
```

</details>

- **Attachments:**
  - [ ] `qa-output/qa-report.json`
  - [ ] `qa-output/logs/` bundle (`doctor.json`, `detect.txt`, `engine-<card>.log`, `journalctl-everlive.log`)
- **Matrix Rows Verified:** `<list matching Card × Feature rows from docs/QA-MATRIX.md>`
````
