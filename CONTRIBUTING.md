<!-- SPDX-License-Identifier: GPL-2.0-only -->
# Contributing to EverLive

Contributions, bug reports, and hardware testing feedback are warmly welcomed! Whether you want to fix a UI bug, improve frame pacing, or add support for a new capture card, this guide covers the repository standards, shared architecture rules, and verification gates.

---

## Bug Reports, Hardware Reports & Feature Requests

- **Bugs:** Open an issue using the [Bug Report Template](.github/ISSUE_TEMPLATE/bug_report.yml) and include `everlive-ctl doctor --verbose` output, PCI/USB IDs, and streamer/service logs.
- **Hardware Verification & New Card Dumps:** Use the [Hardware Report Template](.github/ISSUE_TEMPLATE/hardware_report.yml) to submit `tools/qa/run.py` results or clean-room hardware dumps (`lspci -nn -vvv`, IOMMU groups, `lsusb`).
- **Feature Requests:** Use the [Feature Request Template](.github/ISSUE_TEMPLATE/feature_request.yml) or open a thread in [GitHub Discussions](https://github.com/Everlite/EverLive/discussions) for open-ended proposals and setup Q&A.
- **Security Vulnerabilities:** **Never** open a public issue. Report privately via [GitHub Private Vulnerability Reporting](https://github.com/Everlite/EverLive/security/advisories/new) as described in [`SECURITY.md`](SECURITY.md).
- **Adding a New Capture Card:** Follow [`docs/HARDWARE_IMPLEMENTATION_GUIDE.md`](docs/HARDWARE_IMPLEMENTATION_GUIDE.md) (with [`docs/ADDING_A_NEW_CARD.md`](docs/ADDING_A_NEW_CARD.md) as supplemental reverse-engineering context).

---

## "No Duplicated Infrastructure" Rule & Shared Code Map

Every capture engine and client **must** reuse the shared core rather than copying VFIO setup, IPC transport, JSON parsing, frame-store SHM, V4L2 shims, audio taps, logging, or bind scripts. If a shared module lacks a feature a new card needs, extend the shared module cleanly instead of forking it inside an engine directory.

| Path | Ownership & Shared Infrastructure |
|---|---|
| `data/cards/*.json` + `tools/cards/gen.py` | **Single source of truth** for card metadata, hardware IDs, capabilities, UI controls, sockets, and V4L2/preload nodes. Generates `everlive_card_registry.h`, `card_profile_data.py`, `everlive-card-env`, `docs/CARDS.md`, and `docs/CONTROLS.md`. Never hand-edit generated files. |
| `tools/libeverlive-core/` | Shared C HAL (`libeverlive_core.so` / `.a`): card registry (`everlive_card`), VFIO lifecycle (`everlive_vfio`), lock-free SHM frame store (`everlive_framestore`), JSON-RPC server & runtime-dir resolver (`everlive_ipc`, `everlive_ipc_server`, `everlive_json`), PipeWire tap (`everlive_audio_tap`), `v4l2loopback` writer (`everlive_v4l2out`), shared V4L2 preload engine (`v4l2/`), cross-user handoff (`everlive_handoff`), procedural standby frame (`everlive_nosignal`), timestamped logging (`everlive_log`), version formatting (`everlive_version`), OSD (`osd/`), host diagnostics (`everlive_doctor`), and `everlive-ctl`. |
| `packaging/` & `packaging/libexec/` | **Single source of truth** for install/uninstall rules (`install.mk`), udev rules, systemd units, PipeWire drop-ins, Arch `PKGBUILD`s, and root-owned helpers (`everlive-vfio-bind`, `everlive-setcap`, `everlive-sleep`, `everlive-card-env`). |
| `tools/everlive/` | Shared Python/Qt Console Hub (`everlive_viewer.py`) and reusable modules (`card_profile.py`, `everlive_client.py`, `service_manager.py`, `everlive_recorder.py`, `everlive_multi.py`, `app_integrations.py`, `ui_theme.py`, `ui_widgets.py`). |
| `tools/qa/` | Hardware-in-the-loop QA harness (`run.py`) and Hub performance budget benchmark (`perf_bench.py`). |
| `tools/opengc*-userd/`, `tools/openhws-userd/` | Hardware-specific MMIO/DMA/HDMI/audio/EDID/LED code **only**. |

---

## Clean-Room, Licensing & Language Policy

1. **Clean-Room & Blob-Free Policy:**
   - Never commit proprietary binaries, firmware dumps, decompiler outputs, or proprietary SDK headers.
   - All contributions must be original source code under **GPL-2.0-only** ([`LICENSE.md`](LICENSE.md)).
   - PCIe drivers run 100% in Ring 3 via `vfio-pci`; USB devices use in-tree `uvcvideo` + userspace controls.
2. **English User-Facing Text:**
   - All user-facing strings (Console Hub UI labels, tooltips, dialogs, accessibility descriptions, CLI `--help` and error messages, `everlive-ctl doctor` hints, logs, documentation, comments, commit messages, and PR/issue text) must be written in clear, idiomatic English.
3. **AI-Assisted Contributions:**
   - Per our [transparency policy](README.md#transparency--ai-assistance), AI-assisted code is welcome provided you understand the logic and have personally verified it via tests or hardware.

---

## Required Tests, Sanitizers & Lint for a PR

All code must compile with **0 warnings** on both GCC and Clang (`-Wall -Wextra -Werror` in `STRICT=1`), and Python code (`tools/everlive/`) must remain compatible with **Python 3.10+**. Run the relevant gates before opening a PR:

| Gate | Command | When Required |
|---|---|---|
| **Full build (GCC)** | `make -j"$(nproc)" && make hwsuhd` | Every PR |
| **Unit tests (C + Python)** | `make test` | Every PR |
| **Sanitizers (ASan/UBSan & TSan)** | `make asan && make tsan` | Any C / engine / core change |
| **Static analysis & linters** | `make lint` | Every PR (runs `STRICT=1` GCC+Clang, `scan-build`, `cppcheck`, `clang-tidy`, `shellcheck`, `ruff check`, `ruff format --check`, `bandit`) |
| **Fuzz corpus & regressions** | `make -C tests fuzz-regressions` | Any parser, JSON-RPC, CTL proto, EDID, V4L2 ioctl, or UTF-8 change (add minimized reproducers to `tests/fuzz/regressions/<target>/`) |
| **Coverage floor** | `make coverage` | Core/engine C changes (`libeverlive-core` must stay `>= 70%`) |
| **ABI & ELF hardening** | `make abi-check` | Any C / DSO / Makefile change |
| **Manifest & tree hygiene** | `python3 tools/cards/gen.py --check && python3 tools/check_tree_hygiene.py` | Every PR |
| **Documentation & drift check** | `make docs-check` | Every PR |
| **Version sync** | `make release-check` | Version/packaging/doc changes |
| **Hub performance budgets** | `make bench` | Hub UI or recording path changes |
| **Staged install/uninstall** | `make distcheck` | `Makefile`, `packaging/`, or `install.sh` changes |

- **Suppression policy:** Every linter/analyzer suppression (`NOLINT`, `# nosec`, `cppcheck-suppress`, `shellcheck disable`) must include a justification and task/issue ID (e.g., `// NOLINT(check) -- P2-3 / #103: reason`).

---

## Security-Sensitive Review Requirements

Changes touching any security boundary require explicit review against [`docs/THREAT_MODEL.md`](docs/THREAT_MODEL.md), [`docs/SECURITY_CHECKLIST.md`](docs/SECURITY_CHECKLIST.md), and [`docs/adr/`](docs/adr/README.md) (and breaking interface changes must follow [`docs/DEPRECATION.md`](docs/DEPRECATION.md)), with completion of the Security Review checklist in [`.github/PULL_REQUEST_TEMPLATE.md`](.github/PULL_REQUEST_TEMPLATE.md). Security-sensitive paths include:
- `packaging/libexec/*`, `packaging/*.rules`, `packaging/*.conf`, `packaging/install.mk`, `packaging/arch/*`, `install.sh`, `uninstall.sh`
- `tools/libeverlive-core/everlive_vfio*`, `everlive_ipc*`, `everlive_framestore*`, `everlive_handoff*`, `everlive_json*`, `v4l2/*`, `osd/everlive_utf8.h`
- `tools/everlive/service_manager.py`, `_trusted_helper` and `pkexec`/subprocess paths in `everlive_viewer.py`
- EDID, AC-3/DTS bitstream, and DMA ring parsers in any engine
- `.github/workflows/*` and `.github/dependabot.yml`

### Core Security Invariants

- **No `sh -c` with user data:** Always pass argument arrays to subprocesses (`execve` / `subprocess.run(..., shell=False)`); never interpolate device names, PipeWire nodes, file paths, or BDFs into shell strings.
- **No privileged user-writable paths:** `pkexec` and `sudo` helpers must only execute root-owned, non-writable binaries under `/usr/` (never relative checkout paths) and must validate BDF/device arguments before touching sysfs or `/dev`.
- **No unverified downloads:** Every downloaded archive or release tarball must be pinned and verified against a SHA-256 checksum (fail-closed) before inspection or extraction.
- **No world-writable device nodes:** Never use `0666` permissions, `TAG+="uaccess"` on `/dev/vfio/*`, global `vfio-pci ids=`/`new_id`, or `LimitMEMLOCK=infinity`.

---

## Commit & PR Conventions and Task IDs

- **Commit format (Conventional Commits):**
  `<type>(<scope>): <imperative summary>` (e.g., `feat(hub): add onboarding wizard (#123)`, `fix(vfio): validate BAR0 size against sysfs (P1-2)`).
  Common types: `feat`, `fix`, `perf`, `refactor`, `docs`, `test`, `style`, `chore`, `ci`, `security`.
- **Task IDs & issue references:** Include the plan task ID (e.g., `P7-3`, `P0-5`, `P6-7`) and issue number (`(#139)` in commit subject or `Closes #139` / `Refs #139` in the PR description) when working on tracked plan items.
- **Branch naming:** Cut short-lived branches from `dev` using `<issue>-<task-id>-<short-slug>`, `feat/<issue>-<slug>`, `fix/<issue>-<slug>`, or `docs/<slug>`.
- **PR checklist:** Complete every applicable gate in [`.github/PULL_REQUEST_TEMPLATE.md`](.github/PULL_REQUEST_TEMPLATE.md) and ensure `python3 tools/check_tree_hygiene.py` passes with no stray build artifacts.

---

## Branch Model & Deprecation Policy

### Branch Model

| Branch | Purpose |
|---|---|
| `main` | Stable, tagged releases (`vX.Y.Z`) only. Updated by merging `dev` during a release. |
| `dev` | Default integration branch. **All contributor PRs target `dev`.** |
| `exp/*` | Opt-in experimental work (e.g., `exp/afmf`, `exp/native-framegen`) not yet promoted to `dev`. |

### Deprecation Policy

- **`libeverlive_core.so` ABI:** Removing, renaming, or changing an `EVERLIVE_API` signature or struct layout requires bumping `SOVERSION` in `tools/libeverlive-core/Makefile` and updating `tools/libeverlive-core/abi/libeverlive_core.syms` (`python3 tools/check_abi.py --update`). Backwards-compatible additions bump minor `VERSION`.
- **Shared-memory frame store:** Any incompatible header or slot layout change must increment `EVERLIVE_FRAMESTORE_VERSION` in `tools/libeverlive-core/everlive_framestore.h` so mismatched engine/shim pairs fail closed.
- **CLI flags, JSON-RPC methods, config keys & packaging paths:** Announce deprecations in `CHANGELOG.md` and emit a deprecation notice in docs/logs for at least one minor release (`X.Y.0` → `X.(Y+1).0`) before removal, unless an urgent security fix requires immediate removal.
- **Frozen legacy code:** `legacy/open_gc573-kernel/` is frozen and unsupported (excluded from builds).

---

## Release Checklist

For the full, authoritative release runbook, follow [`docs/RELEASE.md`](docs/RELEASE.md). At a high level:

1. Bump `VERSION` and sync `README.md`, `packaging/arch/everlive/PKGBUILD`, `CHANGELOG.md`, and versioned doc examples; verify with `make release-check` and `./tools/release.sh --dry-run`.
2. Confirm all CI/local gates pass: `make test`, `make lint`, `make asan`, `make tsan`, `make -C tests fuzz-regressions`, `make abi-check`, `make bench`, `make distcheck`, and `everlive-ctl doctor`.
3. Run the HIL QA harness (`python3 tools/qa/run.py --card auto --record --audio --json qa-report.json`) on available hardware and update [`docs/QA-MATRIX.md`](docs/QA-MATRIX.md).
4. Merge `dev` → `main` and push the annotated/signed tag `vX.Y.Z` on `main`.
5. Run `./packaging/arch/everlive/update-checksums.sh` post-tag so `PKGBUILD` and `SHA256SUMS` match GitHub's generated tarball, merge back, and publish the GitHub Release.

---

## Hardware Testing

We especially welcome [`tools/qa/run.py`](tools/qa/run.py) reports for:
- **Scalers & Retro Line-Doublers:** RetroTINK-4K, OSSC Pro, Framemeister, GBS-Control (240p, 480p, 1080p, custom 120 Hz BFI modelines).
- **Consoles:** PlayStation 5 (1440p120, HDR, Bitstream audio), Nintendo Switch, Xbox Series X/S, Steam Deck dock.
- **Hardware variants:** GC573, GC570D, HWS UHD, GC553G2, and AVerMedia Live Gamer BOLT (GC555) over Thunderbolt.
- **Compositors & Environments:** KDE Plasma 6 (Wayland), GNOME 47/48 (Wayland), Hyprland, Sway, X11.

### Submit a T2 Hardware Verification Report

You can verify any supported card on your machine without opening a code PR:
follow [`docs/T2-VERIFICATION.md`](docs/T2-VERIFICATION.md) to run
`tools/qa/run.py` and submit the resulting `qa-output/qa-report.json` and
`qa-output/logs/` bundle via the
[T2 Hardware Verification issue template](.github/ISSUE_TEMPLATE/t2-verification.yml).
Verified results are recorded in [`docs/QA-MATRIX.md`](docs/QA-MATRIX.md) and
credited under `### Hardware Verification` in [`CHANGELOG.md`](CHANGELOG.md).
