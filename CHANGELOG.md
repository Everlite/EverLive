# Changelog

All notable changes to the **EverLive** project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

---

## [Unreleased]

---

## [2.2.1] - 2026-12-24

### Changed
- **Modular architecture split (`P3b`, `#205`):** split the monolithic `everlive_viewer.py`, `gc573_user_streamer.c`, and `everlive_display.c` into focused subsystem modules (`viewer_*.py`, `gc573_streamer_*.c`, `everlive_display_*.c`) with headless Qt stubs and updated `docs/ARCHITECTURE.md` module map.
- **Multi-card UX & onboarding polish (`P4c`, `#206`):** added `card_doctor_hint` diagnostics in the Console Hub card switcher, manifest-driven multiview tile labels/tooltips, and `GC570D` co-load T2/T3 tests.
- **Legacy kernel module archived (`P7-6`, `#142`):** archived `legacy/open_gc573-kernel/` at Git tag `legacy-open-gc573-kernel`, removed `legacy/` from active branches, and added Userspace VFIO migration instructions to `docs/INSTALL.md`.

### Documentation
- **Post-refactor documentation sync (`P7-2`, `#204`):** updated `SECURITY.md`, `README.md`, and `docs/*` to match the post-P1/P3/P4/P6/P7 codebase (`#82`, `#142` closed).

### Hardware Verification
Contributors who submit verified Tier T2 hardware reports (`qa-report.json` + logs) recorded in [`docs/QA-MATRIX.md`](docs/QA-MATRIX.md) are recognized here in each release:
- **`@haxman`** — AVerMedia Live Gamer 4K (`GC573`): `1440p60`, `1440p120`, and `4K60` SDR/HDR10/HLG capture and HDMI audio verification (PlayStation 5 & RetroTINK 4K Pro modelines).
- **`@PolygonPrincess`** — AVerMedia Live Gamer DUO (`GC570D`): dual-input HDMI 1 + HDMI 2 capture, HDMI 1 3000-nit BT.2020 HDR-to-SDR LUT, and dual stereo LPCM audio verification.
- **`@Scyllinice`** — HWS UHD (`ACASIS VS2583 / AVMatrix VC12-4K`): `4096×2160 @ 60` capture, VFIO bind with bus reset disabled, and `v4l2loopback` / `LD_PRELOAD` `/dev/video64` verification.
- **`@accola88`** — AVerMedia Live Gamer ULTRA 2.1 (`GC553G2`): USB/UVC 60 Hz capture, AT protocol, and descriptor switching verification (FW `1.0.10.2`).

---

## [2.2.0] - 2026-12-19

### Added
- **Multi-card identity, per-card/BDF routing & onboarding (`#123`, `#133`, `#135`, `#194`, `#195`, `#201`, `#203`):**
  - Manifest-driven per-card and BDF-scoped IPC sockets, SHM segments, and PipeWire audio tap/node names (`tools/cards/gen.py`, `packaging/libexec/everlive-card-env`, `libeverlive-core`).
  - First-run onboarding banner, 6-step setup checklist, single-card bind UX, inline error recovery, and multi-card switcher/multiview tile telemetry (`everlive_onboarding.py`, `everlive_viewer.py`).
- **Consolidated Integrations tab (`#134`, `#192`):** unified OBS, virtual camera (`/dev/video10`), `LD_PRELOAD` shim, and PipeWire audio routing setup into the Hub Integrations tab.
- **Accessibility, shortcuts & non-blocking Hub (`#130`, `#131`, `#132`):** improved contrast/focus rings/reduced-motion support, scoped single-key shortcuts (`WindowShortcut`), and moved blocking subprocess/service calls off the GUI thread.

### Packaging & CI
- **Single-source Makefile installer & hardened UX (`#124`, `#126`, `#190`, `#191`):** manifest-driven install/uninstall parity, `install.sh` preflight checks, and `--dry-run`.
- **Automated documentation & governance gates (`#137`, `#139`, `#140`, `#141`, `#143`, `#197`–`#200`, `#202`):** added `make docs-check` (`tools/check_docs.py`), `docs/HARDWARE_IMPLEMENTATION_GUIDE.md`, `docs/RELEASE.md`, `docs/SECURITY_CHECKLIST.md`, `docs/DEPRECATION.md`, `docs/T2-VERIFICATION.md`, `docs/audit/2026-11.md`, ADRs `0001–0005`, `.github/CODEOWNERS`, and `tools/release.sh`.

### Documentation & Governance
- **2026-11 Audit Register & Public Response (`P7-1`, `#137`):**
  - Published [`docs/audit/2026-11.md`](docs/audit/2026-11.md) using the Step 0 schema (67 rows covering all 61 tracked `plan/hardening` issues `#83`–`#143` plus stale, framing-corrected, and unitemised claims, with 0 confirmed Critical/High items lacking an owner and release) and linked it from [`SECURITY.md`](SECURITY.md), [`docs/THREAT_MODEL.md`](docs/THREAT_MODEL.md), [`README.md`](README.md), [`docs/RELEASE.md`](docs/RELEASE.md), and `tools/release.sh`.
  - **Public response summary:** Confirmed security, reliability, CI, architecture, packaging, UX, and docs findings were triaged and tracked; all `P0` security and `P1` critical/high reliability fixes shipped in **`v2.0.2`** (2026-11-27), `doctor`/suspend-resume/lint/fuzzing/QA harness shipped in **`v2.0.3`** (2026-12-01), core consolidation/unified bind/card manifests shipped in **`v2.1.0`** (2026-12-09), and packaging/capability UI/UX/performance items are merged on **`dev`** (targeting `2.2.0`/`2.3.0`). Stale (`iommu_group=0`, bundled guide claim) and framing-corrected items (user-level display audio injection, IOMMU-bounded VFIO `0666`, overstated ref count) are documented in the register. Report new vulnerabilities privately via [`SECURITY.md`](SECURITY.md) and bugs via GitHub Issues with `everlive-ctl doctor`.

### Documentation & Community QA
- **Community hardware verification loop (`P7-7`, `#143`):**
  - Published [`docs/T2-VERIFICATION.md`](docs/T2-VERIFICATION.md) and [`.github/ISSUE_TEMPLATE/t2-verification.yml`](.github/ISSUE_TEMPLATE/t2-verification.yml) with exact per-card `tools/qa/run.py` commands, expected terminal/JSON/`doctor.json`/`ffprobe` output, log-bundling commands, and `qa-output/qa-report.json` + `qa-output/logs/` attachment instructions.
  - Updated [`docs/QA-MATRIX.md`](docs/QA-MATRIX.md), [`CONTRIBUTING.md`](CONTRIBUTING.md), [`.github/PULL_REQUEST_TEMPLATE.md`](.github/PULL_REQUEST_TEMPLATE.md), [`docs/RELEASE.md`](docs/RELEASE.md), and [`README.md`](README.md) to link the QA matrix, T2 template, and hardening/audit register.

### Hardware Verification
Contributors who submit verified Tier T2 hardware reports (`qa-report.json` + logs) recorded in [`docs/QA-MATRIX.md`](docs/QA-MATRIX.md) are recognized here in each release:
- **`@haxman`** — AVerMedia Live Gamer 4K (`GC573`): `1440p60`, `1440p120`, and `4K60` SDR/HDR10/HLG capture and HDMI audio verification (PlayStation 5 & RetroTINK 4K Pro modelines).
- **`@PolygonPrincess`** — AVerMedia Live Gamer DUO (`GC570D`): dual-input HDMI 1 + HDMI 2 capture, HDMI 1 3000-nit BT.2020 HDR-to-SDR LUT, and dual stereo LPCM audio verification.
- **`@Scyllinice`** — HWS UHD (`ACASIS VS2583 / AVMatrix VC12-4K`): `4096×2160 @ 60` capture, VFIO bind with bus reset disabled, and `v4l2loopback` / `LD_PRELOAD` `/dev/video64` verification.
- **`@accola88`** — AVerMedia Live Gamer ULTRA 2.1 (`GC553G2`): USB/UVC 60 Hz capture, AT protocol, and descriptor switching verification (FW `1.0.10.2`).

### Performance
- **Console Hub performance budgets & watchdog benchmark (`P6-7`, `#136`):**
  - Defined explicit T1 budgets in `everlive_viewer.py` (`PERF_BUDGETS`): warm app start `< 2000 ms`, main-thread status poll `< 20 ms`, recording start after probe cache `< 300 ms`, and `0` dropped frames (`< 16.67 ms` per step at 60 Hz) during slider drags.
  - Added `tools/qa/perf_bench.py` (`make bench`) wired to the P2-7 `MainThreadWatchdog` (`stall_count`, `max_stall_ms`, `summary()`, `EVERLIVE_WATCHDOG_MS`) to catch main-thread stalls and budget regressions.
  - Eliminated main-thread stalls: coalesced PipeWire/PulseAudio subprocess calls off the GUI thread via `_AudioControlWorker`, deferred settings disk writes and frame-generation IPC until slider release, moved `_refresh_service_status()` to a background thread with single-call `systemctl --user show` (`service_manager.py`), cached unchanged QSS in `_set_stylesheet_cached()`, removed duplicate `_update_telemetry_cards()` work in `_on_remote_status()`, added `everlive_recorder.warm_probe_cache()`, and reduced `EverLiveRecorder.start()`'s blocking startup check from `250 ms` to `40 ms` (`20 ms` in Hub + async 250 ms poll).
  - **Measured on `x86_64` (`QT_QPA_PLATFORM=offscreen`, Python 3.14.10, PySide6 6.12.1, FFmpeg 9.1):**

    | Metric | Budget | Before | After | Status |
    |---|---|---|---|---|
    | App start (warm) | < 2000 ms | 296.5 ms (max 314.4 ms) | 164.8 ms (max 171.1 ms) | PASS |
    | Status poll (main thread) | < 20 ms | 0.33 ms (svc refresh 13.14 ms) | 0.36 ms (max 0.87 ms, svc 0.01 ms) | PASS |
    | Recording start (cached probe) | < 300 ms | 251.0 ms (6 watchdog stalls) | 22.3 ms (max 22.6 ms, 0 stalls) | PASS |
    | Slider drag (60 Hz frame budget) | 0 drops (< 16.67 ms) | 0 drops (vol max 12.49 ms) | 0 drops (max step 0.33 ms) | PASS |

---

## [2.1.0] - 2026-12-09

### Added
- **Declarative card manifests & codegen (`#121`, `#177`):** added single-source manifests under `data/cards/{gc573,gc570d,hwsuhd,gc553g2}.json` and `tools/cards/gen.py` generating `everlive_card_registry.h`, `card_profile_data.py`, `everlive-card-env`, and `docs/CARDS.md`, plus `everlive-ctl detect --json` reporting all four cards.
- **Shared core modules in `libeverlive-core` (`0.3.0`):** extracted `everlive_log` (`#171`), `everlive_nosignal` (`#174`), `everlive_audio_tap` (`#172`), `everlive_v4l2out` (`#175`), `everlive_vfio` (`#176`), `everlive_ipc_server` (`#112`, `#182`), per-card `struct everlive_handoff` (`#179`), and unified `font8x8`/compat headers (`#178`).
- **Build hardening & ABI verification (`#118`, `#181`):** enforced `-fvisibility=hidden`, `RELRO+BIND_NOW`, `-D_FORTIFY_SOURCE=3`, and `make abi-check` (`tools/check_abi.py`).
- **Single-source release tooling (`#127`, `#170`):** added `VERSION`, `make release-check` (`tools/check_version_sync.py`), and `tools/release.sh`.
- **GC553G2 Console Hub improvements (`#160`):** improved GC553G2 USB/UVC support and controls in the Console Hub and `play.sh`.

### Changed
- **Backend CLI & behavior parity (`#180`):** aligned `--version`, logging, CLI flags, and recovery behavior across GC573, GC570D, and HWS UHD.
- **Unified VFIO bind helper (`#116`, `#183`):** consolidated binding through `packaging/libexec/everlive-vfio-bind` with `--json`, `--dry-run`, `flock` locking, documented exit codes, and deprecation warnings on legacy per-card shims.

### Fixed
- **GC573 audio crackling (`#173`):** fixed repeated audio DMA buffer processing and added gentle audio clock drift compensation.
- **`everlive-setcap` & `everlive-ctl doctor` (`576a7e0`):** `everlive-setcap` now auto-scans standard install paths when called without arguments, `everlive-ctl doctor` includes the target binary path in its `user.memlock` fix hint, and `make install` applies `cap_ipc_lock` directly.
- **Fuzzing & CI maintenance (`8ef10c4`, `#185`):** suppressed target stdout/stderr spam during libFuzzer runs (`-close_fd_mask=3`) and updated `actions/upload-artifact` to `7.0.2`.

---

## [2.0.3] - 2026-12-01

### Added
- **Host diagnostics (`everlive-ctl doctor`):** new `doctor` subcommand and Console Hub diagnostics button to check permissions, VFIO binding, services, and runtime state (`#99`, `#165`).
- **Suspend/resume recovery & service limits:** added the `everlive-sleep` sleep/resume hook and bounded systemd restart limits for `everlive.service` (`#98`).
- **Hub main-thread stall watchdog:** added `EVERLIVE_DEBUG` main-thread stall detection in `everlive_viewer.py` (`#107`).
- **Hardware-in-the-loop QA harness & release docs:** added `tools/qa/run.py`, `docs/QA-MATRIX.md`, `docs/RELEASE.md`, and `.github/PULL_REQUEST_TEMPLATE.md` (`#106`, `#108`, `#169`).
- **CI, fuzzing, static analysis & risk-area tests:**
  - Added `make lint` (`gcc`/`clang` strict `-Werror`, `cppcheck`, `clang-tidy`, `shellcheck`, `ruff`, `bandit`) and CI enforcement (`#103`, `#166`).
  - Added libFuzzer harnesses and regression corpus replay (`make -C tests fuzz-regressions`) (`#104`, `#167`).
  - Added `everlive-sleep` staging and shell-syntax CI checks (`#102`).
  - Expanded tests covering IPC, handoff, EDID, and Python risk areas (`#105`, `#168`).

### Fixed
- **Embedded X11 pointer handling:** ignore X11 pointer events when the embedded Hub window is hidden or occluded, preventing unintended OSD clicks while another tab or window is active (`371e492`).
- **Compiler & static-analysis hardening:** resolved `warn_unused_result`, `_FORTIFY_SOURCE` return checks, older FFmpeg `swr_convert` compatibility, and `cppcheck` findings across engines and tests (`#166`).

---

## [2.0.2] - 2026-11-27

### Security
- **Private runtime directories, sockets and shared memory:** control-socket resolution now centralises the `$XDG_RUNTIME_DIR` → `/run/user/<euid>` → `/tmp` fallback, validates every existing directory as a real `0700` directory owned by `geteuid()`, rejects symlinks, and creates missing fallback directories under `umask(077)`. Foreign or permissive paths abort startup with an actionable error instead of being silently reused. Lock files are opened `O_NOFOLLOW` and ownership-checked; the GC570D legacy socket now verifies `SO_PEERCRED`; `reinit` and raw `action` debug commands require `EVERLIVE_DEBUG_CONTROL=1` in the daemon environment; and frame-store shm is accepted only when it is a `0600` object owned by the engine UID. Added runtime-dir, lock, peer-credential and shm ownership/mode tests.
- **Display audio no longer executes a shell:** `everlive_display` spawns `pw-loopback`, `arecord`, `pw-play` and `wpctl` through `posix_spawnp` with argv arrays instead of `popen`, `system` or `execl("/bin/sh", "-c", …)`. PipeWire node IDs are validated as decimal `uint32` values and node names against a conservative `[A-Za-z0-9._:+-]` allowlist before any exec, so a hostile `node.name` (for example `1; touch /tmp/pwned`) cannot execute anything. Audio routing failures are logged and never stall the video path.
- **VFIO permissions are now scoped per card:** binding uses subsystem-qualified udev rules and a shared `everlive-vfio-bind` helper. Only the matched card's `/dev/vfio/<iommu_group>` is set to `root:video 0660`; `/dev/vfio/vfio` is handled by one generic container rule, and unrelated VFIO group nodes are no longer touched. The broad `SUBSYSTEM=="vfio"` rule and `TAG+="uaccess"` were removed. GC573 and GC570D cannot claim each other, and `vfio-pci/new_id` plus the global `options vfio-pci ids=` binding were replaced by `driver_override` and per-BDF bind.
- **Bounded memlock instead of unlimited:** `LimitMEMLOCK=infinity` and the unlimited `limits.d` files were removed. `cap_ipc_lock=+ep` is applied to every installed engine, including HWS, and a bounded 1 GiB fallback with `LimitMEMLOCK=1G` drop-ins is installed only when `setcap` is unavailable.
- **User-unit hardening (safe subset):** `everlive.service`, `opengc570d-userd.service`, and the Hub-generated fallback unit now restrict address families to `AF_UNIX`, `AF_INET`, and `AF_INET6`, run with `SystemCallArchitectures=native` and `SystemCallFilter=@system-service`, and enable `LockPersonality=yes` plus `RestrictSUIDSGID=yes`. `systemd-analyze security --offline=yes` on systemd 262.2 improves both units from **9.4** to **7.2**. `NoNewPrivileges=` and filesystem namespacing remain off because they would disable the `cap_ipc_lock=+ep` VFIO pinning path; a per-user `LimitMEMLOCK=` cannot raise the user manager's hard limit either.
- **Trusted helpers, installer supply chain & CI hardening:** validated `pkexec` helpers, PCI BDFs and V4L2 arguments (`#147`); pinned `lsfg-vk` and release `PKGBUILD` checksums (`#146`); pinned GitHub Actions to commit SHAs with least-privilege permissions, `actionlint`, and Dependabot (`#148`); added `docs/THREAT_MODEL.md` and updated `SECURITY.md` / `CONTRIBUTING.md` (`#149`).

### Fixed
- **V4L2 preload deadlock with a live frame store:** the shared frame store called the interposed `fstat()` (and could recurse through `mmap()`/`close()`) while the preload shim held its global mutex, so `VIDIOC_QUERYCAP` — and therefore `v4l2-ctl`, OBS and Discord — could hang forever as soon as `/dev/shm/*_v4l2_shm` existed. Frame-store metadata now uses raw `fstat`/`mmap`/`munmap`/`close` syscalls, `VIDIOC_DQBUF` drops the shim lock around a blocking `poll()`, `O_NONBLOCK` is honoured with an immediate `EAGAIN`, and `read()`/`pread()` are interposed for virtual fds. Added timeout-guarded regression tests for live-store QUERYCAP, non-blocking DQBUF and full-frame reads (`#163`), alongside preload threading and buffer lifecycle hardening (`#155`).
- **Frame store v2, VFIO & engine concurrency hardening:** corrected odd/even seqlock critical sections and ABI ownership in the frame store (`#156`); bounded VFIO DMA teardown, preserved `errno`, and validated BAR0 (`#157`); hardened `everlive_display` V4L2 capture lifecycle and device discovery (`#158`); hardened signal handling, I2C, audio, EDID and OSD parsing (`#161`); and added full-core sanitizer instrumentation with expanded TSan coverage (`#159`).
- **Console Hub & recorder:** fixed PiP `QImage` lifetime and Qt-safe signal shutdown (`#150`); added optional `gpu-screen-recorder` viewport capture, VAAPI PiP overlay, and monitor-Hz FPS options (`#151`).

### Removed
- Removed the unused binary-patching helpers from `tools/`. EverLive ships only
  source-built components; no released library is modified after build. CI now
  rejects patch tooling, backup files and compiled binaries in the tree.
- **Display audio probing no longer needs Python or shell text parsing:**
  `pw-dump Node` is parsed natively (jsmn) in `tools/everlive/everlive_audio_probe.c`
  instead of `python3 -c`, `wpctl status | awk` and `pactl list sink-inputs`.
  The `pactl` fallback was dropped because the pipeline already requires
  PipeWire (`pw-loopback`/`pw-play`); CI now rejects shell execution in the
  display audio path. The ALSA fallback uses `plughw:` for `hw:` devices
  instead of retrying two `arecord` invocations through the shell.

---

## [2.0.1] - 2026-11-22

### Fixed
- **Installer left an old Console Hub behind:** `install.sh` now installs the current Hub, Python modules, fonts, icons, webcam bridge and `everlive` launcher through a new `make install-app` target. Previously it only built the engines and wrote a desktop entry into the checkout, so a system copy from an earlier `make install` (or a stale `/usr/local/bin/everlive`) kept launching the old UI. `uninstall.sh` now removes the system-wide app tree, launcher, desktop entry and icons as well, with package-ownership guards for `/usr` files.
- **Root-owned build artifacts:** `install.sh` now builds as the checkout owner (falling back to a root build when needed) and hands any remaining root-owned files back to the invoking user, so later `make` runs no longer fail with permission errors.
- **“Userspace Engine Missing” on installed Hub:** the Hub now resolves engine binaries from the application tree first and falls back to `PATH` (`/usr/local/bin` or `/usr/bin`), and card binding checks the system locations too. A packaged/`install.sh` layout no longer reports the engine as missing when `gc573_user_streamer` or `opengc570d-userd` lives outside the app tree.
- **Desktop entry target user:** `install.sh` forwards the invoking user and home explicitly when it self-elevates, and falls back to the checkout owner when started from a plain root shell, so the menu entry lands in the right `~/.local/share/applications` instead of a root-owned home.
- **KDE menu category:** install/uninstall now rebuild KDE's `ksycoca` cache (`kbuildsycoca6`/`kbuildsycoca5`) after changing the desktop entry, so EverLive appears under its categories immediately instead of only in search.

---

## [2.0.0] - 2026-11-21

### Fixed
- **Embedded Hub hotkeys & mute sync:** Wired `P`, `Alt+Z`, `A`, `L`/`1`, `I`, `+`/`=`, `-`, and `F1` in `everlive_viewer.py`, added `osd.quicknav.toggle` IPC across GC573/GC570D/HWS UHD, forwarded `F1`/`R`/`T` from `embed_forward_key()`, and added `_mute_pending_until` to prevent 1 Hz status polls from reverting a fresh mute toggle.
- **HWS UHD embedded double-click fullscreen:** `hws_poll_pointer()` now emits `[HUB] TOGGLE_FULLSCREEN` on double-clicks inside the video area.
- **Independent Stats HUD & Quick Navigation overlap:** Fixed simultaneous rendering of the compact stats line behind the active Quick Navigation bar in GC573 and GC570D.
- **OSD volume popup:** the engines compared a popup-relative click position against the absolute popup rectangle, so every click looked like it landed outside, closed the popup and fell through to the card. GC573, GC570D and HWS UHD now hit-test the absolute pointer position. The volume slider also accepts pressed drag events again.
- **Recording with FFmpeg 9:** the recorder only passes `-thread_queue_size` before an input when the installed FFmpeg still accepts it as an input option. FFmpeg 9 moved it to the muxer and otherwise rejected every v4l2/pulse recording at startup.
- **Qt stylesheet warning:** removed unsupported `font-variant-numeric: tabular-nums;` in `ui_theme.py` to eliminate Qt warnings on the terminal.
- **HWS UHD in the Console Hub:** the engine accepts (and ignores) the Hub's `--fg-backend` option; since the dev merge of the card selector it exited at startup with "unrecognized option".
- **Recording with the HWS UHD card:** the Hub's "Capture Inactive" check now also recognizes the HWS frame store.

### Added
- **One-bar OSD (engine):**
  - The GC573, GC570D and HWS UHD engines now draw the mockup's single horizontal bar in the embedded Hub feed, pop-out window and fullscreen: live status dot, card name, a grouped HDMI 1/2 selector, Aspect and Scale buttons, a divider and the Record, PiP, volume, mute, fullscreen and Hide controls. The old route line is gone, so the bar takes one row instead of three.
  - HDMI 1 and HDMI 2 share one button group split by a hairline divider; only the active segment shows the Font Awesome right-to-bracket icon, while both segments select their input directly. Aspect is an expand icon with a chevron opening a four-option dropdown (Auto/16:9/4:3/Stretch) and shows the active mode in the button text. Scale is a table-cells icon button that shows Bilinear/Integer and toggles on click. Only the HDMI, Aspect and Scale tooltips include the active mode. Fullscreen uses Font Awesome's maximize icon when off and minimize when on.
  - The bar is content-sized and centred at the top or bottom of the video. `osd.position.set`, `--osd-pos` and the Hub's OSD Position control now use `top`/`bottom`; saved `tr`/`tl` values migrate to top and `br`/`bl` to bottom, and the position hotkey toggles the two edges.
  - Hovering the live dot or card name shows the mockup's signal pill, e.g. `1080p60 • YUYV • 2 ch 48000 Hz`. It is built as a separate 4× supersampled capsule, sits beneath the identity cluster, and flips above the bar when the bar is at the bottom.
  - The engine OSD uses SDL2_ttf with bundled Noto Sans and real Font Awesome glyphs instead of the 8×8 bitmap font. The bar palette, radii and chip styling follow the Console Hub tokens.
  - The bar is interactive in embedded Hub, pop-out and fullscreen sessions: side-by-side HDMI selection, Aspect dropdown, Scale toggle, PiP, Record, mute, fullscreen and a volume slider. The Record button mirrors the Hub recorder state (`record.state`) and starts/stops the current take through `[HUB] TOGGLE_RECORD`. Fullscreen requests from the embedded bar are forwarded to the Console Hub. Aspect and Scale show their active values in the button text; their tooltips repeat the active mode. Actions raise OSD toasts.
  - Hub Cinema fullscreen keeps OSD clicks working by polling the X11 pointer while embedded and translating root coordinates into the SDL child, including the logical/physical scaling used by HiDPI displays. SDL mouse events are ignored for the embedded child so a click cannot fire twice. Bar hitboxes are reset and rebuilt atomically with each texture, so they cannot accumulate or point at a previous layout; Aspect/Scale reserve the width of their longest label, keeping controls under the pointer when values change.
  - Bar controls highlight on hover and show a tooltip beneath the control with its keyboard shortcut (`Aspect · A`, `Volume · Up / Down`, `Record · Ctrl+R`). The identity hover opens the signal pill instead. Hover works in embedded Hub, pop-out and fullscreen sessions, and does not change the bar size or button positions.
  - The bar ends with an eye-slash **Hide overlay** button whose tooltip shows the Tab/O shortcut. Notification toasts now sit directly below a top bar and directly above a bottom bar instead of at the far bottom edge.
  - The Aspect dropdown highlights the row under the pointer with the Console Hub's blue item-hover treatment. The live status dot is drawn from the bundled Font Awesome circle glyph instead of a hand-rasterised circle, and popup surfaces are rendered at 4× resolution before linear downscaling, so the volume track, thumb and rounded corners stay smooth at 720p and 1080p.
  - The engine bar now follows the Hub's exact control rhythm: a `SURFACE_RAISED` card, 12/8/6 px radius hierarchy, 36 px controls, 600-weight labels, muted borderless icon buttons with hover fills, blue checked PiP, danger recording/mute, and a flat mint/dim live dot. Aspect is a combo-style field with an attached dropdown that matches the chip width and flips above a bottom bar; volumes use the Hub's speaker + 4 px track + white knob + mono percentage cluster. Signal text and keycaps use bundled Noto Sans Mono, notifications are Hub status pills with neutral/mint/warn/danger tones, and the HWS legacy cyan bitmap toast is gone.
  - `tools/everlive/gen_osd_theme.py` generates `tools/libeverlive-core/osd/everlive_osd_theme.h` from `ui_theme.py`; `test_osd_theme.py` fails when the checked-in header is stale. The bundled fonts now include Noto Sans ExtraBold and Noto Sans Mono SemiBold.
  - Set `EVERLIVE_OSD_DEBUG=1` to trace bar builds, hover changes, details pills and click hits (`[OSD] bar ...`, `[OSD] hover=...`, `[OSD] details ...`, `[OSD] click ...`).
  - Multiview tile engines start with the OSD disabled so the tile header remains the status surface. The bar is the default OSD. `osd.mode.set` also accepts `compact` for the old stats line and `auto` for fullscreen-only behaviour, exposed through `everlive-ctl runtime osd-mode <auto|compact|card>`.
  - The bar works as a **Quick Navigation** overlay: it wakes on mouse movement and returns to the compact performance-stats line after three seconds. The Hide button hides the bar until the pointer moves again or <kbd>O</kbd> is pressed; the compact stats line remains visible unless the performance HUD is turned off. The new chart button toggles the performance HUD, and <kbd>Tab</kbd>/<kbd>I</kbd> toggles the same readout. The Hub's OSD card exposes **Quick Navigation Bar (Auto-Hide)** and **Quick Navigation: Fullscreen Only** toggles.
- **Webcam picture-in-picture (`make cam`, `tools/everlive-cam`):** a camera button in the Hub header and a **Webcam** settings card (camera, mode, corner, size; saved as `pip_*`) show the webcam in a corner of the main card's picture while capture runs, and **Record** overlays it onto the main recording (`-filter_complex overlay`; for Gaming Viewport capture exactly over the preview). The new bridge `everlive_camd` opens the webcam once (YUYV, NV12, or MJPEG via libavcodec) and publishes it into the EverLive frame store `/dev/shm/everlive_cam_v4l2_shm`; `libeverlive-cam-v4l2.so` presents it as `/dev/video65`, so the Hub preview, the recorder and OBS can use the camera at the same time. The preview is an `ffmpeg` reader piping 640×360 RGB frames that the Hub paints itself. All preload libraries are now linked with `-Bsymbolic`, so a card's library and the camera library can be loaded into one process. `everlive_cam.py` holds the Qt-free bridge control and settings helpers.
- **Console Hub multiview:** a **Multiview** toggle in the header (shown with more than one card, saved as `multiview`) starts every other card in an embedded tile beside the main video, using the multi-card runner. The extra engines play locally muted (only their own SDL playback stream, with WirePlumber restore disabled so the mute never carries over); each tile has a listen toggle, a listening volume slider (0–150 %, saved per card as `multiview_volumes`; recordings keep the card's own level), signal readout and recording timer. The Hub's own stream volume/mute helpers skip multiview streams, so the main card's controls no longer touch a tile's playback. **Record** records every card under one take timestamp. Stop, card switch, quit and SIGINT/SIGTERM shut the extra engines down, and the Hub's single-engine checks ignore them.
- **Run and record all cards at once (`play.sh --all`, `tools/everlive/everlive_multi.py`):** prepares every supported PCIe card and starts one engine per card. Each engine binds its own control socket (`everlive-<model>-<pci>.sock` via `EVERLIVE_SOCKET`) and the GC573 / HWS UHD engines mirror audio into their own PipeWire sink (`everlive-<model>-<pci>-audio`), so the default `everlive.sock` and the cards' audio no longer collide. `--record` (or `r` / `SIGUSR1` at runtime) starts one `ffmpeg` per input from its frame store, at the resolution and rate each engine reports, into separate files that share a take timestamp; `--headless`, `--duration`, `--cards`, `--encoder`, `--quality` and `--format` are available. A GC570D contributes both HDMI inputs. `play.sh --prepare-only` prepares one card without launching anything. PCI card detection moved to the Qt-free `card_profile.detect_pci_cards()`, and `everlive_client.call()` runs a JSON-RPC method on any socket.
- **Capture card selector:** when more than one supported card is installed (GC573, GC570D, HWS UHD), the Console Hub header shows a card dropdown next to the card name. Choosing a card switches in place: the running capture and any recording stop, the card is bound to vfio-pci through its bind script (pkexec) if needed, and the card-specific controls (DUO input, EDID & handshake, HDR, frame generation, audio layout, RGB LED, service audio tap) are shown, hidden or rewired for the new card. The choice is saved as `card_pci` in `settings.json`. `play.sh`, `everlive-service.sh` and the Hub share one selection order: `EVERLIVE_CARD_PCI`, then `EVERLIVE_CARD=gc573|gc570d|hwsuhd`, then the saved choice, then the previous auto-detection (first AVerMedia card in PCI order). With a single card nothing changes, and the GC573 and GC570D show exactly the controls they had before.
- **HWS UHD card in the Hub:** controls the card does not have (RGB LED, EDID, HDR tonemapping, frame generation, surround layouts) are hidden, the LED paths no longer start the GC573 standby daemon when the HWS card is selected, and recordings read its own `/dev/video64` frame store.
- **HWS UHD capture card engine (`hwsuhd`, ACASIS VS2583 / AVMatrix VC12-4K, PCI `8888:8581` subsystem `0007`):** a separate userspace VFIO engine in `tools/openhws-userd` with zero-copy 4K60 capture, HDMI audio (SDL + PipeWire tap), SDL window with Hub embedding, v4l2loopback output, an `LD_PRELOAD` camera on `/dev/video64`, and the JSON-RPC control socket. `hws-vfio-bind.sh` binds only this card and keeps it powered with bus reset disabled, so opening it no longer drops HDMI for ~3 s. `play.sh`, `everlive-service.sh` and the Console Hub use it only with `EVERLIVE_CARD=hwsuhd` or when no AVerMedia card is installed; `make hwsuhd` and the optional udev rule are opt-in, so GC573/GC570D builds, installs and defaults are unchanged.
- **Optional LD_PRELOAD app launchers in the installer:** `install.sh --with-preload` (or the interactive prompt) creates reversible `<App> (EverLive Camera)` menu entries for native Discord, OBS, Chrome, Chromium, Brave, Firefox and Zoom installs. Each entry launches that process with the card-specific `LD_PRELOAD` library and the shared `X-EverLive-Preload` marker, so the Console Hub recognizes the shortcut and `uninstall.sh` removes it. Existing launchers, user overrides and Flatpak/Snap sandboxes are left untouched.
- **Console Hub shell refresh (Simple / Advanced):**
  - Fresh installs open in **Simple** mode: a full-width video stage with no inspector or telemetry deck, a `Local Capture Active` status chip in the bottom bar while running, and a full-width bottom audio/status bar. The choice persists as `ui_mode`.
  - **Advanced** restores the inspector and telemetry deck. The header carries a compound hardware pill with the DUO HDMI dropdown, a fused icon-only `Start | Studio | Restart` group, the Simple/Advanced dropdown, and Font Awesome Discord, GitHub and Help links.
  - The header is 64 px and the transport 56 px, both full-bleed, with 36 px controls, 14 px / 10 px vertical padding, 8 px button radii and 36 px combo fields. Every header action stays visible at 1180 px and wider, and runtime state is conveyed by icons and tooltips rather than changing labels.
  - Added `ui_theme.py` (palette, spacing and application QSS), `ui_widgets.py` (`ToggleSwitch`, `ToggleRow`, `SegmentedControl`, `StatusChip`, `IconButton`) and bundled Font Awesome Free 6 solid/brand fonts. The modules and fonts install with the viewer and are covered by the Python tests and CI asset checks.
  - The DUO HDMI selector is a slate-tinted segment flush to the hardware pill's inner edges. Combo popups connect to the closed field with blue hover/focus borders, aligned 32 px items and flat selection; the LED picker keeps its colour dots in both the closed field and popup.
  - The transport shows a compact signal chip beside the audio pill with matching height, 8 px radius, typography and padding, plus icon-only mute, pop-out and fullscreen controls.
  - Remote sessions show a centred `REMOTE SESSION ATTACHED` card with **Take Back Capture**. Docked/headless transitions keep the header actions icon-only, `T` docks the feed and `Ctrl+Shift+A` toggles Simple/Advanced.
  - The no-signal canvas gained headline/subtitle breathing room and a balanced footer margin.
- **Inspector reorganisation (Advanced mode):**
  - The **Video**, **Audio & Stream** and **System** tabs use the same segmented control as Simple/Advanced and drive a stacked page view.
  - Checkbox rows became toggle switches; panel labels sit above their controls; exposure bias has a live `EV` readout and Reset button.
  - **App Camera Shortcuts** and **Background Service** live in the System tab below Window & Startup. **Diagnostics & Help** hosts the Keyboard Shortcuts dialog and **Copy Diagnostic Report**.
  - **EDID & Handshake** stays pinned below the tabs; Legacy V4L2 is marked **Obsolete**; keyboard shortcuts use action-first rows with right-aligned keycap badges.
- **Telemetry Deck:**
  - The deck sits below the video stage in the centre column (not under the inspector) and follows the mockup layout: status and lock state, frame-rate sparkline, PCIe DMA/latency bars and DMA/GPU/CPU orbs.
  - A centred `Telemetry Deck` title sits above the metrics; the deck is always expanded and has no collapse control.
  - The pinned EDID card is compact, with Bridge/Copy on one row and Pulse HPD beneath, freeing vertical space in the System tab.
  - Simple mode hides the deck entirely.
- **Live GC570D presentation switching (`mode.set`):**
  - The Live Gamer DUO engine now implements the unified `mode.set` JSON-RPC method. The Console Hub can dock a headless capture session into its viewport, or return it to headless, without releasing VFIO or interrupting the DMA rings, the V4L2/SHM outputs or HDMI audio.
  - `everlive-ctl runtime mode <gaming|headless> [winid]` exposes the same switch from the CLI.
- **Console Hub remote-session docking:**
  - A remote session now surfaces a **Dock Video Here** action (display icon) instead of a disabled Start button, with an automatic fallback that stops the headless user unit and restarts capture locally when the running engine predates `mode.set`. A stopped unit is restarted when the Hub exits.
  - `everlive-ctl runtime status` reports the real splitter pixel clock instead of a placeholder value.
- **Console Hub background service & app camera integration:**
  - The **System** tab can install, enable, start, stop, disable and uninstall the per-user EverLive capture service, with service logs and optional `--v4l2`/`--audio-tap` engine arguments.
  - **App Camera Shortcuts** creates or removes reversible OBS/Discord/Chrome/Chromium/Brave/Firefox/Zoom launchers that set `LD_PRELOAD` for one process, including **Create All Shortcuts**. The same launcher path is shared with `install.sh --with-preload`; Flatpak/Snap sandboxes are skipped and Chromium-family renderer sandboxes are flagged.
  - The service keeps the shared frame store and optional virtual camera alive for OBS while the Hub is closed.

### Fixed
- Icon-only header actions no longer replace their glyph with text when taking back a background capture (or while docking, undocking and switching modes). Transient states now update the icon and tooltip only, and `IconButton` rejects visible text so the fixed square geometry cannot regress.

  - **Quick Navigation & Stats HUD (`Alt+Z`, `Tab`/`I`):** Redesigned Quick Navigation bar and independent 2-row corner Performance Stats HUD across GC573, GC570D, and HWS UHD, plus Console Hub visual polish, consolidated inspector tabs, and removal of unsupported `font-variant-numeric` QSS.
- **Documentation Restructuring:** Streamlined `README.md` with hardware support/feature matrices and organized detailed guides into `docs/` (`INSTALL.md`, `CARDS.md`, `CONTROLS.md`, `OBS.md`, `FRAMEGEN.md`, `ARCHITECTURE.md`, `TROUBLESHOOTING.md`).

### Removed
- **Legacy EverLive Native frame generation:** Removed the experimental CPU/GL native frame-gen prototype from `dev`, keeping LSFG-VK as the supported frame-generation backend.

### Included from 2.0.0-rc (2026-11-19)
- **Embedded Gaming Viewport & Cinema Fullscreen:**
  - `gc573_user_streamer` and `gc570d_everlive` now support embedding the SDL2/Vulkan video viewport directly inside the Console Hub (`-wid`), with an optional **Pop-out Window** toggle.
  - Cinema Fullscreen (`F`, `F11`, double-click, or `Esc` to exit) works seamlessly even while the embedded SDL2 viewport holds X11 input focus via `[HUB]` hotkey forwarding.
- **2× / 3× / 4× LSFG-VK Frame Generation with decoupled 30 FPS Dedup:**
  - Replaced the fixed `60→120` / `30→60` presets with a general **`Off` / `2×` / `3×` / `4×`** multiplier (`--fg-mult`) plus a separate **`30 FPS Dedup (PS5 / PS4)`** toggle, live over IPC and via hotkey `G`.
  - Automatically relaxes `LSFGVK_PRESERVE_SWAPCHAIN_IMAGE_COUNT` at `3×` / `4×` for smooth multi-frame pacing (verified up to 240 FPS on 240 Hz displays).

### Changed
- **Console Hub UI Overhaul (`everlive_viewer.py`):**
  - Reorganized the right inspector into three focused tabs: **`Video & FG`**, **`Audio & Stream`** (with grouped On-Screen Overlay + OSD Position controls), and **`Hardware & App`** (Card RGB LED, window/startup options, and keyboard shortcuts).
  - Unified the bottom telemetry strip into a single compact row with `STATUS`, prominent FPS readout, non-duplicated GPU/CPU/Budget rings, and a centered capture-card header title with hover status (or `NO CAPTURE CARD` when absent).
  - Replaced the standby play card with a full-stage `NoSignalCanvas` matching the procedural `NO HDMI SIGNAL` screen.
- **Compact 1–2 line Studio OSD:**
  - Trimmed the in-stream OSD to 1 line (or 2 lines with LSFG active), matched its palette to the Hub UI, and stabilized its width with fixed numeric field formatting so it never twitches.

---

## [1.6.0] - 2026-11-15

### Added
- **Lock-free shared frame store and reusable V4L2 preload engine:**
  - `libeverlive-core` now provides a triple-buffered POSIX shared-memory frame store (`everlive_framestore`) and a card-descriptor-driven V4L2 virtual-camera engine (`libeverlive-core/v4l2`).
  - GC570D keeps `/dev/video60` and `/dev/video61` through `libgc570d-v4l2.so`, now built from the shared engine.
  - GC573 gains `libgc573-v4l2.so`, exposing the live post-tonemap capture feed as `/dev/video63` with 4K60, 1440p120 and 1080p240 modes, without `v4l2loopback` or any additional kernel modules.
  - The GC573 streamer publishes tonemapped frames (and the no-signal standby card) to `/dev/shm/gc573_v4l2_shm` from the preview thread; the SDL window, loopback sink and preload feed see the same picture.
- **Shared `libeverlive-core`:** card registry and subsystem-aware autodiscovery, YUY2 frame conversion, jsmn-backed JSON-RPC helpers, control-socket path resolution, and the `everlive-ctl` CLI.
- **Unified control plane for the GC570D:** the DUO daemon now serves the same newline-delimited JSON-RPC 2.0 protocol on `everlive.sock` (status, LED, audio, OSD, aspect/scale, input switching, HPD, EDID policy) alongside the legacy `gc570d-ctl` socket.
- **System-wide install and Arch Linux packaging:**
  - Top-level `Makefile` supports `make install DESTDIR=... PREFIX=/usr`. It installs the app to `$(PREFIX)/lib/everlive` with an `everlive` launcher, plus udev, `vfio-pci`, memlock, PipeWire, desktop, and systemd files in their standard locations.
  - `everlive` and `everlive-git` PKGBUILDs in `packaging/arch/`.
- **Cross-user card handoff (GC573):** two users on one machine can share the capture card without shutting anything down by hand. Starting capture asks the other user's engine (or idle LED daemon) to release the card; that engine pauses, the Control Hub shows "Capture Paused" with a **Take Back Capture** button, and it resumes by itself when the other session ends. Only users with group access to the card's VFIO node may ask. The protocol lives in `libeverlive-core` (`everlive_handoff.h`); the GC570D engine does not use it yet.
- **System suspend/resume recovery (GC573):** the capture engine recovers cleanly when the host suspends (S3) and resumes. Hardware registers and DMA rings are quiesced during sleep and re-armed on wake, tolerating temporary device detachment without crashing or requiring a manual restart.

### Changed
- **Documentation:** expanded `docs/ADDING_A_NEW_CARD.md` with the shared frame-store and optional module-free V4L2 preload integration contract, and cross-linked it from the root/engine documentation.
- **GC573 layout:** sources moved to `tools/opengc573-userd/src/`; the build links `libeverlive_core.a` and only applies SDL/FFmpeg/PipeWire flags to the translation units that need them.
- **Build and install:** a top-level `Makefile` orchestrates the core and both engines; `build.sh`, `install.sh`, and `uninstall.sh` now install and remove `everlive-ctl`, the core library and headers, and the universal `everlive.service` unit.
- **Launchers:** `play.sh` and `everlive-service.sh` share `everlive-ctl detect` instead of duplicating PCI ID logic.

### Fixed
- The GC573 and GC570D engines build with distribution `CFLAGS`/`LDFLAGS` (such as makepkg's); required compiler flags (`-pthread`, `-D_GNU_SOURCE`, etc.) are preserved.
- `play.sh` skips source rebuilding when run from a system install without Makefiles, and recognises the packaged v4l2loopback configuration in `/usr/lib/modprobe.d`.
- The GC573 engine no longer claims a GC570D that shares PCI ID `1461:0054`; discovery is subsystem-aware and fails safe when the subsystem ID is unreadable.
- `everlive-ctl` connects to the live `everlive.sock` instead of the stale `everlive-experimental.sock` path.

### Tests
- Unified `tests/` suite linking the core archive, `test_json_rpc` (renamed from `test_ipc_json`), the framegen cadence test, `make -C tests asan`, and `run_tests.sh --asan`.

## [1.5.0] - 2026-11-10

### Added
- **Dynamic HDMI 2.0 Receiver Equalisation & Character Error Monitoring (GC573):**
  - New `gc573_user_rx_eq.[ch]` subsystem driving both IT6664 input and IT6805 capture receivers with active per-lane TMDS Character Error Detection (CED), Decision Feedback Equalization (DFE), and Receiver Sensitivity (RS) sweeps.
  - Completely eliminates green/white pixel speckles and audio crackle on HDMI 2.0 sources exceeding 340 MHz TMDS (e.g. 4K60 RGB at ~593 MHz and 1440p120).
  - Diagnostic `[HDMI] TMDS errors B/G/R` logging with per-lane error telemetry.
  - Tunable environment overrides: `EVERLIVE_NO_AUTO_EQ=1` and `EVERLIVE_EQ_INPUT_DFE=0`.
- **Sub-6s Fast Start-up & Link-EQ Hardware State Caching (GC573):**
  - Launch-to-capture startup time reduced from ~9.5 s to ~5.2 s.
  - Active lock polling on the Artix-7 FPGA DDR sampler rather than static delays (~1.6 s lock).
  - Error-free equalization parameters are cached in `$XDG_STATE_HOME/everlive/link-eq` (`~/.local/state/everlive/link-eq`), skipping full auto-EQ sweeps whenever the incoming signal remains pristine.
  - Line-buffered, timestamped synchronous logging (`[   x.xxx] ...`) via `gc573_user_log.[ch]` with `EVERLIVE_LOG_TIMESTAMPS=0` override.
- **Hardened JSON-RPC IPC Engine (jsmn):**
  - Replaced manual scanner with an RFC-compliant `jsmn` parser featuring strict object key-vs-value validation to prevent token collision bugs.
  - New IPC commands wired and verified: `toast.show` (on-screen OSD toasts), `edid.set` (live runtime EDID DDC reprogramming without restarts), `hotplug` (150 ms hardware HPD reset pulses), `hdr.exposure` (live tonemapping EV exposure adjustment), and `audio.channels.set` (dynamic layout switching).
  - Comprehensive unit test suite in `tests/test_ipc_json.c` covering positive, negative, and edge-case tokenization.

### Fixed
- **Console Hub Exit Stability:** Window and system tray icon are explicitly destroyed before Python shutdown, eliminating core dumps and segmentation faults (`corrupted double-linked list` / `PySide::destroyQCoreApplication`).
- **GC570D Driver Hardening:** Modularized IT68051 EDID programmer, hardened userspace VFIO receiver, and resolved MSI interrupt allocation order.

## [1.4.0] - 2026-11-06

### Added
- **2x Motion-Interpolation Frame Generation (Beta · GC573):**
  - Integrated 2x motion-interpolation frame generation powered by the Vulkan `lsfg-vk` layer (Lossless Scaling Frame Generation 2x on Linux).
  - Dedicated modes: `30 → 60 FPS` for 30 FPS console titles with real-time phase-locked cadence deduplication, and `60 → 120 FPS` for 60 FPS feeds on high-refresh displays.
  - Custom low-latency Vulkan swapchain presentation pipeline with optional `Low-Latency Swapchain` mode (`LSFGVK_PRESERVE_SWAPCHAIN_IMAGE_COUNT=1`).
  - Automatic Steam library discovery across all multi-disk Steam library paths (`libraryfolders.vdf`).
  - Graceful fallback: 100% standalone and optional; falls back to native ultra-low-latency presentation if components are absent.
- **AVerMedia Live Gamer DUO (`GC570D`) Userspace VFIO Engine (`tools/opengc570d-userd`):**
  - Added full blob-free userspace `vfio-pci` capture support for the **AVerMedia Live Gamer DUO (`GC570D`, PCI `1461:0054`, subsystem `1461:5700`)**, ported from [`neoyagami/OpenGC570D`](https://github.com/neoyagami/OpenGC570D) (commit `4673bb9`, GPL-2.0-only).
  - Automatic PCI subsystem disambiguation (`0x5730` Live Gamer 4K `GC573` vs. `0x5700` Live Gamer DUO `GC570D`) in `play.sh` and `tools/everlive/everlive_viewer.py`.
  - Simultaneous dual-HDMI capture pipeline:
    - **HDMI IN 1 (Passthrough + Capture):** ITE IT68051 receiver + `VideoSplitter` microcontroller + Xilinx 3000-nit BT.2020 HDR-to-SDR 3D LUT preprocessor + VIP0 hardware scaler (`4K60 HDR -> 1080p60 YUYV`, plus native `1080p`, `720p`, `1024x768`, `576p`, `480p`, and `640x480`).
    - **HDMI IN 2 (Secondary Capture):** ITE IT6802 receiver + VIP1 hardware scaler (`1080p60 YUYV`) for facecam or secondary console capture.
  - Hardware-validated `HDMI IN 1` 2.0 Stereo and 5.1/7.1 Multichannel L-PCM passthrough (`PR #6` / `484aa8d`) and active non-blocking audio recovery (`4673bb9`) across live `2.0 <-> 5.1` format switches without disturbing HDMI OUT video passthrough.
- **EverLive SDL2 Gaming Preview, Picture-in-Picture & Dual Virtual Cameras for DUO:**
  - Integrated `gc570d_everlive.[ch]` frontend directly into `opengc570d-userd` reading lock-free seqlock frames from `/dev/shm/gc570d_v4l2_shm`.
  - Interactive SDL2 gaming window (`--sdl`) with live `1`/`2` input switching, Picture-in-Picture (`--pip` / `P`), aspect ratio overrides (`--aspect` / `A`), integer scaling (`--scale` / `L`), live stats OSD (`Tab`/`O`, corner cycle `C`), and low-latency SDL2 desktop audio monitoring (`M` mute, `↑`/`↓` volume).
  - Dual `v4l2loopback` virtual camera outputs: `/dev/video10` (`"EverLive Capture"`, following the selected DUO input) and `/dev/video11` (`"EverLive Capture HDMI 2"`, dedicated to HDMI IN 2), plus module-free PipeWire camera/audio source nodes and `libgc570d-v4l2.so` (`LD_PRELOAD`) virtual V4L2 fallback (`/dev/video60` and `/dev/video61`).
- **Console Hub DUO Controls & Runtime CLI (`gc570d-ctl`):**
  - Added Live Gamer DUO controls to `everlive_viewer.py`: **DUO Input** selector (`HDMI 1` / `HDMI 2`), **EDID: Internal Bridge** vs. **EDID: Downstream Copy** policy buttons, **Pulse HPD** hot-plug button, and DUO RGB LED effect mapping (`colorful`, `breathing`, `static`, `off`) over `$XDG_RUNTIME_DIR/gc570d/control.sock`.
  - Updated `build.sh`, `install.sh`, `uninstall.sh`, and `.github/workflows/ci.yml` to build, configure, and verify both `opengc573-userd` and `opengc570d-userd`.

### Fixed
- **Instant 4K Capture via CAP_IPC_LOCK (PR #53 by Lou Perret):**
  - Implemented raw `capget` syscall query in `gc573_user_streamer.c` to detect active `CAP_IPC_LOCK`. When present, EverLive bypasses `RLIMIT_MEMLOCK` accounting immediately after installation without requiring a session logout/relogin.
- **Direct Headless / Studio Mode Launch:**
  - Resolved unassigned volume variable in Console Hub GUI (`start_studio()`) that prevented launching directly into Headless/OBS mode.
- **PipeWire Virtual Audio Tap Isolation:**
  - Added `PW_STREAM_FLAG_DONT_RECONNECT` and `"node.dont-reconnect" = "true"` to prevent tap fallback to default playback devices.
  - Added persistent null sink provisioning via `pactl load-module module-null-sink` fallback.
- **GC570D VFIO interrupt allocation:** Restored MSI-first ordering in `pci_alloc_irq_vectors()`. The INTx-first sequence introduced during the 1.4.0 hardening work could stall the bridge I2C engine, causing the HDMI IN 2 receiver probe to time out at register `0x0f` (`-110`) and aborting probe on real GC570D hardware. INTx remains the fallback, and the 2 ms MMIO status poll covers INTx and eventfd-less setups.
- **GC570D hardware validation:** VFIO probe, MSI interrupt delivery, IT68051/IT6802 initialization and IRQ handling verified on a physical Live Gamer DUO.

---

## [1.3.2] - 2026-11-03

### Fixed
- **Direct Headless / Studio Mode Launch:**
  - Resolved an unassigned volume variable in Console Hub GUI (`start_studio()`) that prevented launching directly into Headless/OBS mode without starting the Gaming Screen first.
- **PipeWire Virtual Audio Tap Isolation:**
  - Added `PW_STREAM_FLAG_DONT_RECONNECT` and `"node.dont-reconnect" = "true"` to the in-process audio tap stream, preventing WirePlumber from falling back to default playback devices (speakers/headphones).
  - Hardened runtime sink provisioning via `pactl load-module module-null-sink` fallback so the virtual capture sink remains persistent across client lifecycles, eliminating duplicate audio playback when Virtual Audio Track is enabled.

---

## [1.3.1] - 2026-11-01

### Added
- **Pixel-Perfect Integer Scaling Mode:**
  - Added zero-blur integer scaling mode (`SCALE_INTEGER`) for retro and fixed-resolution console sources (e.g., 720p PS3/Xbox 360/Switch or 1080p sources on 1440p/4K panels). Preserves square Pixel Aspect Ratio (PAR) with nearest-neighbor texture sampling, 4:2:2 chroma alignment (`dst.x &= ~1`), and automatic fallback to bilinear aspect-correct fit when `factor < 1` or aspect ratio is anamorphic.
  - Switchable via `1` or `l` keyboard hotkeys in the SDL2 gaming window, CLI argument `--scale integer|fit`, and dynamic dropdown in the Console Hub GUI.
  - Controllable dynamically over JSON-RPC IPC (`scale.set` and `status.get`).
- **In-Game Audio Controls & 2-Way GUI Synchronization:**
  - Added keyboard hotkeys `↑` / `↓` (+5% / -5%) and `+` / `-` (including Numpad) for live volume adjustment, and `m` for instant audio mute in the gaming window.
  - Automatic unmute when raising volume from a muted state.
  - Real-time 2-way IPC sync: Console Hub GUI continuously polls and reflects keyboard hotkey volume and mute changes on its sliders and buttons.
  - Added `--volume <0-100>` / `-v` CLI flag to configure startup audio level.
- **Jitter-Free Stats OSD with Live DMA Latency:**
  - Added live DMA capture latency measurement (`DMA: %4.1fms`) sourced from DMA ring buffer completion to frame display.
  - Added active integer scaling factor indicator (e.g., `2x Integer`).
  - Stabilized OSD layout width to a padded 4-character grid with generous minimum width (`max_len = ((max_len + 3) / 4) * 4 + 2`) to eliminate box twitching/wobbling on fractional latency changes.
- **F1 / ? Hotkey Help Card Overlay:**
  - Added on-screen keyboard shortcut reference card centered in the viewport, toggled via `F1` or `?`.
  - `Esc` cleanly dismisses the help card first before quitting the streamer.

---

## [1.3.0] - 2026-10-31

### Added
- **HDR10 & HLG Detection + Real-Time Filmic SDR Tonemapper:**
  - Added IT6805 DRM InfoFrame decoding (`0x87`, Bank 2) in `gc573_user_it6805.[ch]` with 1 Hz live polling to detect SMPTE ST 2084 (PQ / HDR10) and HLG signals, `MaxCLL`, and `MaxFALL`.
  - Added in-place YUYV tonemapper (`gc573_user_hdr.[ch]`) using a John Hable filmic curve calibrated to ITU-R BT.2408 reference diffuse white (`203 cd/m²`), BT.709 OETF, limited-range scaling (`16..235`), and a 2x2 BT.2020-to-BT.709 chroma matrix. Both the SDL2 gaming window and OBS (`/dev/video10`) receive accurate SDR colors, while native SDR signals stay on the zero-copy fast path.
  - Added runtime toggle (`h` hotkey in game window, `--no-hdr`, IPC `hdr.set`) and linear exposure bias (`--hdr-exposure -2.0..+2.0`, live EV steppers in Console Hub).
- **Native PlayStation 5 1440p60 & 1440p120 SDR/HDR EDID Support:**
  - Added VESA CVT-RB `2560x1440 @ 59.95 Hz` (`241.50 MHz`) Detailed Timing Descriptors alongside `1440p120` in both `Default (4K60 / 1440p120 HDR)` and `Force 1440p @ 120 Hz` hardware EDID profiles (`gc573_user_edid.c`).
  - Hardware-verified on PlayStation 5 via *Test 1440p Output*: unlocks both `60 Hz SDR/HDR` and `120 Hz SDR/HDR`.
- **Dedicated PipeWire Virtual Audio Track for OBS / Broadcasting:**
  - Added in-process PipeWire audio tap (`gc573_user_audio_tap.[ch]`) publishing mixed, decoded HDMI audio directly to a dedicated virtual audio sink named `"EverLive Capture Audio"`.
  - Enables clean, isolated game audio recording in OBS (`Monitor of EverLive Capture Audio`), Discord, or FFmpeg without capturing desktop noise, system sounds, Discord chat, or background music.
  - Configured seamlessly in `install.sh` via `/etc/pipewire/pipewire.conf.d/50-everlive-capture.conf` (zero kernel modules, zero DKMS dependencies). Cleanly removed by `uninstall.sh`.
  - Supports both interactive Gaming Screen and Headless Studio modes.
- **Control-IPC Engine (Zero-Interrupt Runtime Mutations):**
  - High-performance, lock-free JSON-RPC 2.0 control socket (`$XDG_RUNTIME_DIR/everlive.sock`) powered by `gc573_user_ipc.[ch]` with `epoll` and `SO_PEERCRED` security.
  - Control commands communicate via a lock-free Single-Producer Single-Consumer (SPSC) command ring directly to the streamer thread without tearing down DMA buffers, dropping frames, or stalling hardware pipelines.
  - Python GUI automatically docks to the control socket (`everlive_client.py`) using non-blocking `QSocketNotifier`.
- **Zero-Interruption Live Mode Switch & Dynamic Virtual Camera:**
  - **Live Gaming <-> Studio Switch (`mode.set`):** Swaps between the interactive SDL2 gaming window and Headless Studio mode in place without closing the VFIO container, DMA ring, audio stream, or active OBS recording.
  - **Live Virtual Camera Toggle (`v4l2.set`):** Dynamically attaches or detaches `/dev/video10` (`v4l2loopback`) on a running engine with immediate format negotiation when a signal is already locked.
  - **Volume, Mute, RGB, Aspect & OSD:** Live gain adjustments (20 ms linear fade), instant mute, on-the-fly RGB lighting modes (wave, rainbow, static, off), aspect ratio switching, and OSD overlay controls without stream restarts.
- **Redesigned Console Hub GUI:**
  - Clean dark hardware-utility interface (`everlive_viewer.py`) with a single horizontal runtime action bar (`Start Gaming Screen`, `Start Studio / Headless (OBS)`, `Restart Engine`), live signal/audio telemetry badges, and structured `VIDEO & COLOR`, `AUDIO & HARDWARE`, and `OBS OUTPUTS, OVERLAY & APP` sections.

### Fixed
- **V4L2 Virtual Camera Self-Lock & Studio Thread Offload:** Added a 600 ms startup grace window before publishing standby frames to `/dev/video10` so cold-starting into an active HDMI source never pre-locks `v4l2loopback` at `1080p`. Added sysfs `consumers` detection (`v4l2_reader_active`) to reopen self-locked writer buffers cleanly on native geometry changes without churning active OBS captures, and offloaded Headless Studio V4L2 writes onto a dedicated worker thread.
- **PS5 Cold-Start HDMI Handshake:** Unconditionally power and unblank the internal IT6664 TX1 capture port upon RX lock and track 5V transitions cleanly across `gc573_user_it6664.c` and `gc573_user_it6805.c`, fixing "No HDMI Signal" when a console boots after EverLive is already running.
- **Local IPC Docking:** Resolved an issue where local sessions started from the GUI did not attach to the engine's IPC socket, allowing live adjustments to take effect immediately without needing a mode switch or stream restart.
- **24-bit Audio Gain Normalization:** Fixed sample alignment in the audio worker gain pass to support both S16 and 4-byte widened S32 formats correctly.
- **Dependencies:** Added `libpipewire-0.3-dev` (Ubuntu/Debian), `pipewire-devel` (Fedora), and `pipewire` (Arch) to `install.sh` automated package verification and CI workflow.

---

## [1.2.3] - 2026-10-28

### Added
- **Zero-Sudo Boot Auto-Binding:** `install.sh` now configures `/etc/modules-load.d/everlive-vfio.conf` (`vfio`, `vfio_pci`, `vfio_iommu_type1`) and `/etc/modprobe.d/everlive-vfio.conf` (`options vfio-pci ids=1461:0054,1461:0055`). The Linux kernel automatically binds the AVerMedia GC573 and GC555 to `vfio-pci` right during early boot, completely eliminating password prompts when launching EverLive or running it via desktop autostart (`~/.config/autostart/everlive.desktop`).
- **Live RGB Worker Thread:** `gc573_user_streamer` now runs a dedicated 20 Hz pthread worker to continuously animate the 5-zone traveling rainbow wave (`--wave`) and whole-card breathing spectrum cycle (`--rainbow`) while active capturing is running.
- **Combined CLI & Tray Execution:** `--tray` (`--minimized`) can now be combined seamlessly with `--headless`, `--loopback`, and `--wave`/`--rainbow` in a single command, docking EverLive directly into the system tray while capturing to `/dev/video10` without launching conflicting daemon instances.

### Fixed
- **Startup LED Red Blinking Gap:** moved streamer LED preset application to millisecond 10 (immediately after FPGA bridge initialization) and prevented redundant standby daemon launches when starting directly into stream mode, eliminating the ~3s unprogrammed red-flashing gap during HDMI receiver init and EDID handshakes.
- **Console Power-On After EverLive (5V Rise Detection):** added 5V power-rise detection in `gc573_user_it6664.c`. When a console (PS5, Xbox, Switch) is powered on after EverLive is already active, EverLive detects the 5V HDMI line and automatically triggers an RX HPD pulse so the console immediately locks onto video without needing a cable replug or app restart.
- **GUI Headless Autostart Initialization:** fixed an `AttributeError` on `_headless_start` in `MainWindow` during UI initialization.

---

## [1.2.2] - 2026-10-28

### Added
- **Procedural "NO HDMI SIGNAL" standby screen:** with no HDMI signal (console off, cable pulled, signal lost mid-session) the engine now renders a generated dark-gaming card — gradient background with a subtle grid and vignette, a crossed-out monitor icon, the `EVERLIVE` wordmark, `NO HDMI SIGNAL` and `Waiting for console / input...` in the built-in 8x8 bitmap font — and pushes it at ~30 fps to both the SDL window and the `v4l2loopback` node, so OBS never shows a frozen or black feed. The YUYV frame is generated once per geometry (`gc573_user_nosignal.[ch]`, pure C, no image libraries) and cached, so an idle session costs no CPU for rendering; the live DMA feed takes over again as soon as the signal locks.
- **Multi-Zone RGB Rainbow Wave & Smooth Spectrum Cycle:** `everlive_userd` gained `--wave` (5-zone traveling rainbow wave with 72° phase shift across the physical LED blocks) and `--rainbow` (whole-card spectrum cycle with gentle breathing), configurable via `--cycle [SECONDS]` (1-120 s, default 3.0 s for wave, 8.0 s for breathing). The Console Hub GUI includes presets for both effects.
- **CLI flag `--tray` (`--minimized`):** launches EverLive directly docked into the system tray without popping up the main window, ideal for desktop autostart scripts.

### Fixed
- **OBS black screen when the virtual camera is opened first:** `v4l2loopback` lets a reader hold the format, so the writer's `VIDIOC_S_FMT` was either refused with `-EBUSY` or silently answered with OBS's geometry — while the streamer kept writing native-size frames, which the sink dropped (`bytes != frame_bytes`). The writer now probes with `VIDIOC_TRY_FMT`, verifies what `VIDIOC_S_FMT` actually granted, and falls back to `VIDIOC_G_FMT` plus the loopback's `/sys/class/video4linux/<node>/format` attribute. If the reader's mode differs, frames are rescaled into it with `libswscale` (`SWS_BILINEAR`), so the picture appears immediately without toggling the OBS source. The native mode is retried every 2 s and restored automatically once the reader releases it. Non-YUYV reader formats are detected and reported instead of feeding corrupt frames.

---

## [1.2.1] - 2026-10-27

### Added
- **Custom EDID audio unification (#47):** Custom 256-byte `.bin` EDIDs now receive the unified L-PCM + Dolby Digital (AC-3 5.1) + DTS 5.1 Audio Data Block automatically, so consoles no longer grey out bitstream audio. Files without an audio block get one appended; when the CTA-861 extension has no spare bytes, EverLive keeps the file unmodified and reports the bypass in the log.
- **HDMI passthrough via IT6664 TX2 (#48):** the physical HDMI OUT connector is now powered, routed to the RX stream (switch register `0x0d`, port 2 = direct) and enabled. TX2 reuses TX1's measured pixel clock (its own counter only sees noise before the port is routed) and applies the port-2 AFE clamp, so the TX2 video PLL locks. Capture on TX1 is unaffected when no passthrough sink is connected or the passthrough path fails.
  - **TX2 transmits continuously, independent of the downstream HPD:** several monitors only assert HPD after they see a TMDS clock, so gating the unblank on HPD deadlocked the link (monitor showed "no signal" and fell back to DisplayPort while TX2 stayed muted at `path=0x00`). The output stage (`0x18`, `0x85`, `0x1a`, SCDC, `0xc1`/`0x19`/`0x88`) is now applied as soon as the RX locks and stays live across monitor input switches; a sink HPD edge only re-applies it. The port is never power-cycled while live, so the video PLL/AFE is not reset.
  - **TX2 is always driven in HDMI mode:** the passthrough port no longer inherits the RX DVI/HDMI flag (a port stuck at `0xc0` bit 0 = 0 withholds AVI InfoFrames and audio, so HDMI monitors report "no signal"). Both TX HPD gates (GPIO7/GPIO6) are released together with a settling delay before the splitter status is sampled, and TX2 state transitions are logged with status/`0xc0`/`0x85`. Splitter service interval tightened to 250 ms.
- **`--raw-edid` (`--no-unify-edid`)** CLI opt-out for bit-exact custom EDID passthrough.
- **System Tray integration (Close to Tray):** Clicking `[X]` docks the Console Hub into the system tray and removes it completely from Alt-Tab while streaming continues in the background. Left-clicking the tray icon restores the window; right-clicking opens quick controls and exit.

### Changed
- `edid_build_unified_profile()` appends a CTA-861 Audio Data Block instead of rejecting custom EDIDs that carry none, and falls back cleanly when the extension block is completely full.

---

## [1.2.0] - 2026-10-25

### Added
- **Native Virtual Camera (V4L2 Loopback Sink):**
  - Direct raw YUYV frame output to `/dev/video10` (`"EverLive Capture"`) via `v4l2loopback` (`--v4l2 <dev>` / `--loopback [dev]`).
  - Native unscaled feed for OBS Studio, Discord, or FFmpeg simultaneously with the interactive gaming window or completely headless.
  - Automatic module loading in `play.sh` with `exclusive_caps=0` so `/dev/video10` permanently remains visible in OBS.
  - `install.sh` now installs `v4l2loopback` where the distribution packages it and preconfigures the node via `/etc/modprobe.d/everlive-v4l2loopback.conf` (`video_nr=10 card_label="EverLive Capture" exclusive_caps=0`) and `/etc/modules-load.d/`; `uninstall.sh` removes both again.
  - New `install.sh --no-loopback` (`--skip-loopback`) opt-out for strictly module-free systems: skips the `v4l2loopback` package, removes any leftover EverLive loopback configuration, and leaves no DKMS module or kernel headers behind.
  - Robust auto-retry for `VIDIOC_S_FMT` (throttled to one attempt per 250 ms) when the input resolution changes while an active reader (OBS) still holds buffers. The writer fd is reopened on `-EBUSY` and frame delivery resumes automatically once OBS renegotiates.
- **Headless Studio Mode:**
  - Added `--headless` CLI flag and dedicated Control Hub action ("Start Studio / Headless (OBS)").
  - Captures video over VFIO, pumps frames to the V4L2 loopback sink, and plays HDMI audio without opening an SDL2 window.
  - Ideal for TV / monitor hardware passthrough gaming and dedicated Linux streaming rigs.
- **Seamless Mode Handover in Console Hub:**
  - Added on-the-fly switching between Gaming Mode and Headless Studio Mode without manual stops (`Switch to Gaming Screen` $\leftrightarrow$ `Switch to Studio (Headless)`).
  - Protected with clean DMA and VFIO device handover, retry loops, and double-click prevention.
- **Universal Bitstream Audio (Dolby Digital & DTS 5.1 across all profiles):**
  - All standard EDID profiles (`Default`, `1440p120`, and `1080p240`) now advertise both Linear PCM (up to 8 channels) and compressed Dolby Digital (AC-3 5.1) and DTS 5.1.
  - Continuous content-driven IEC 61937 preamble scanner active by default; zero manual profile switching required when toggling audio formats on PlayStation 5 or Xbox.
  - Consolidated Control Hub EDID dropdown and seamless migration for legacy `settings.json` profiles.
- **Console Hub Modernization:**
  - Added dedicated **Aspect Ratio Override** dropdown (`Auto`, `16:9 Anamorphic`, `4:3 Retro`, `Stretch to Fill`).
  - Added real-time **Audio Format** status indicator (`L-PCM`, `Dolby Digital 5.1 -> Stereo`, `DTS 5.1 -> Stereo`, `(Muted)`).
  - Removed obsolete "Render Engine" dropdown and cleaned up redundant status badges.

### Verified on Hardware
- PlayStation 5 at 1440p120, both in the interactive Gaming Screen and in Headless Studio mode.
- OBS Studio capturing `/dev/video10` (`"EverLive Capture"`) as a regular Video Capture Device.
- On-the-fly Gaming $\leftrightarrow$ Studio handover without restarting the streamer.
- Dolby Digital (AC-3) and DTS 5.1 decoding to stereo, including the mute guard across console format switches.

---

## [1.1.0] - 2026-10-25

### Added
- **Compressed Surround Bitstream Decoding (AC-3 5.1 & DTS 5.1):**
  - Live, real-time IEC 61937 bitstream parser and unpacker for compressed surround audio across 16-bit and 24-bit HDMI audio carriers.
  - Automatic alignment detection (`MSB` vs `LSB`) for 24-bit PCM carriers.
  - Hardware-accelerated decoding via `libavcodec` (`AV_CODEC_ID_AC3` and `AV_CODEC_ID_DTS`).
  - Studio-grade stereo downmixing via `libswresample` (FFmpeg's default downmix matrix).
  - High-durability error concealment and sync recovery for continuous play across mode transitions.
- **Dynamic Bitstream EDID Profile:**
  - Added new `--edid bitstream` profile to `gc573_user_streamer` advertising AC-3 and DTS 5.1 Short Audio Descriptors (SADs) in CTA-861 Extension blocks.
  - Added "Bitstream (Dolby Digital / DTS 5.1)" directly to the Console Hub GUI dropdown.
  - *(Superseded in v1.2.0: every built-in EDID profile now advertises these SADs and `bitstream` remains as a legacy alias.)*
- **Dynamic DMA Ring Depth & Frame Pacing:**
  - Resolution-dependent ring depth (6 buffers at 720p, 5 at 1080p, 4 at 1440p, 3 at 4K, capped by `RLIMIT_MEMLOCK`) keeps at least two FPGA DMA channels armed while a frame is copied in software.
  - Removed the artificial single-buffer fallback for large (1440p/4K) frames and decoupled the audio DMA drain into its own worker thread with a 60 ms cushion, so `SDL_RenderPresent()` can no longer starve audio.
- **Legacy Kernel Module Blacklisting:**
  - Added `/etc/modprobe.d/blacklist-everlive-legacy.conf` to `install.sh` to prevent old out-of-tree `open_gc573.ko` modules from racing with `vfio-pci` at early boot.
  - Automatic removal during `uninstall.sh`.
- **IOMMU Documentation in README:**
  - Added detailed kernel boot parameter documentation (`intel_iommu=on iommu=pt` / `amd_iommu=on iommu=pt`) and diagnosis for VFIO Error -22.
- **Audio Transition Silence:**
  - Purged transitional samples via `SDL_ClearQueuedAudio()` on HDMI format changes to ensure silent mode transitions between PCM and Bitstream.
  - Extended LPCM confirmation window to 800 ms (40 blocks) to prevent false unmuting during console audio renegotiations.
  - Relaxed SDL audio queue cushion to 200 ms to absorb display compositor fluctuations.

### Fixed
- **Phantom DMA channel retirements** that inflated the FPS counter (e.g. ~61 FPS on a 59.94 Hz signal) and occasionally presented half-finished frames. Channels are now retired only on `GC573_DMA_IRQ_COMPLETE`, and the shared interrupt-status register is protected by a lock between the video and audio threads.
- **10-second frame hitch** caused by a blocking frame-rate probe inside the render loop; the probe now runs only on signal re-lock.
- **Unstable frame-rate detection at startup** (59.72 / 59.94 Hz scalers snapping to 60.00 Hz), now measured with a multi-sample pixel-clock median before the FPGA VIP period is programmed.
- **Aspect auto-detection** for 3840×1080 (RetroTINK half-vertical 4K120) as 16:9, plus `--aspect` pass-through in `play.sh` and the Console Hub.
- **App identity in PipeWire and the window manager**: the streamer now reports `EverLive` / `EverLive Audio` and sets its window icon (`SDL_HINT_APP_NAME`, `PULSE_PROP_*`, `SDL_VIDEO_*_WMCLASS`) (fixes #46).

---

## [1.0.1] - 2026-10-25

### Added
- **Live Stats OSD Overlay:**
  - Real-time in-game on-screen display (OSD) showing input resolution, refresh rate, delivered FPS, aspect ratio, and audio stream state.
  - Toggled via `Tab` or `'o'`, cycle position via `'p'`.
- **Aspect Ratio Control:**
  - Keyboard toggle `'a'` and CLI flag `--aspect auto|16:9|4:3|stretch`.
  - Native 2x vertical stretch for RetroTINK 4K anamorphic 3840x1080 half-vertical 4K120 signals.
- **Console Hub GUI Controls:**
  - Checkboxes for Fullscreen, VSync, and Streamer Mode.
  - Direct preset selection and persistent settings.
- **Audio Handshake Recovery:**
  - Non-blocking asynchronous audio status probing to survive game-to-dashboard mode transitions.

---

## [1.0.0] - 2026-10-25

### Initial Release - "The Userspace Era"
- **100% Blob-Free Userspace VFIO Engine:**
  - Zero out-of-tree kernel modules, zero DKMS rebuilds.
  - Direct Ring-3 MMIO and DMA control of AVerMedia Live Gamer 4K (GC573) via standard Linux `vfio-pci`.
  - 100% Secure Boot and Anti-Cheat (EAC v2) compatible.
- **Hardware-Verified Video & Audio:**
  - 1440p @ 120 FPS native zero-latency capture.
  - 4K @ 60 FPS HDR10 passthrough and capture.
  - Synchronous 48 kHz L-PCM audio DMA direct to SDL2 / PipeWire.
- **Hardware Control:**
  - Complete userspace initialization and calibration for ITE IT6805 (HDMI 2.0 receiver) and IT6664 (HDMI 2.0 splitter).
  - Programmable on-board RGB LED controller.
  - 1-Click GUI launcher and seamless driver binding.
