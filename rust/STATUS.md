# EverLive Rust Port Status (`exp/rust`)

**Baseline:** `exp/native-framegen` (`cf0c27d`) — includes the shared `everlive_framegen` core, Native Vulkan + RIFE v4.6 pipeline, and multi-card FrameGen support.  
**Last Verified:** `cargo fmt --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace` (**721/721 passing**), `cargo build --release`.

### Phase 4 — Rust Hub GUI (`everlive-hub`) — **Core GUI Complete, Ready for Live Testing**
- Ported to native Rust using `eframe`/`egui` (`rust/crates/everlive-hub/`):
  - `settings.rs` (compatible both ways with Python Hub's `~/.config/everlive/settings.json`, including `rec_*` enum keys)
  - `ipc.rs` (`everlive.sock` JSON-RPC client with `json_unescape()`), `telemetry.rs` (`status.get` parsing), `cards.rs` & `cardmedia.rs` (`data/cards/*.json`)
  - `engine.rs` (VFIO launcher matching Python flags/memlock/standby-daemon stop)
  - `x11_stage.rs` (`raw-window-handle` X11 child window synced to egui rect for `--parent-winid` embedding)
  - `app.rs` (controls panel: volume/mute/channels/LED/OSD/aspect/scale/HDR/FrameGen, Settings window, About dialog, shortcuts `F11`, `Ctrl+Q/R/D`)
  - `recorder.rs` (`ffmpeg`/`gpu-screen-recorder` VAAPI/NVENC/x264/V4L2-SHM, PiP geometry, `record.state` mirror), `onboarding.rs` (6-step Diagnostics/first-run checklist)
- Binary: `rust/target/release/everlive-hub` (`6.7 MiB`)
- **Live-tested on `DISPLAY=:0` (KDE Wayland via XWayland/X11):**
  - Forces X11 via `EventLoopBuilderExtX11::with_x11()` so `--parent-winid` child embedding works cleanly.
  - Embedded GC573 video stage renders cleanly inside the Hub.
- **Known Hub polish items remaining:**
  - Wire live `status.get` telemetry values (FPS, signal stats, FrameGen state) and interactive FrameGen mode switching cleanly across all UI widgets.
  - True Cinema Fullscreen (`F` / `F11`) hiding Hub chrome/panels so only the video stage fills the screen.
  - `doctor`-based permission classifier, `pw-link` helper, and multi-window mode.

---

## 1. Completed & Verified

### Phase 0 & Phase 1 — Core (`everlive-core`, `everlive-ctl`)
- `card` (`build.rs` reads `data/cards/*.json` as single source of truth), `json` (jsmn-compatible), `ctl_proto`
- `ipc`, `ipc_server` (single `epoll` thread, `SO_PEERCRED`, wire-compatible with C)
- `framestore` (lock-free SHM seqlock using raw `SYS_mmap`/`SYS_fstat`/`SYS_close` to avoid `LD_PRELOAD` recursion)
- `vfio` (`VfioDmaTracker`, ioctl numbers verified against `<linux/vfio.h>`, fault-injection tested)
- `doctor`, `handoff` (Linux abstract sockets), `nosignal`, `compat`, `framegen` (shared `exp/native-framegen` core), `audio_tap` (PipeWire), `osd` (pure layout/formatting), `v4l2out`
- Binary: `everlive-ctl` (`detect`, `doctor`, `status`, `init`, `service`, `list-models`, `runtime`)

### Phase 2 — V4L2 Preload Shims & Virtual Camera (`everlive-v4l2-*`, `everlive-cam`)
- Production `cdylib`s (`everlive-v4l2-gc573`, `everlive-v4l2-gc570d`, `everlive-v4l2-hwsuhd`, `everlive-v4l2-cam`) exporting the exact 48-symbol ABI matching `tools/libeverlive-core/abi/v4l2_shim.syms` (plus 50-symbol `*-test` DSOs)
- `everlive_camd` binary (`YUYV -> NV12`, bounds-checked frame copies; MJPEG via `libavcodec` intentionally omitted under the `libc`-only constraint)

### Shared OSD Renderer (`everlive-osd`)
- Dedicated crate isolating `#[link]` for `SDL2`, `SDL2_ttf`, and `libX11` so `everlive-ctl` stays SDL/X11-free
- Full OSD rendering stack (`sdl_ffi`, `ttf_ffi`, `x11_ffi`, `osd_render`) verified pixel-exact against C (`everlive_osd.c`)

### Phase 3A — GC573 Engine (`everlive-gc573`) — **100% Complete & Hardware-Verified**
- Modules: `vfio`, `i2c`, `hw`, `edid`, `it6805`, `it6664`, `rx_eq`, `fpga`, `video`, `audio`, `hdr`, `bitstream`, `camera`, `user_ipc`, `streamer/*` (`run`, `capture`, `output`, `preview`, `led`, `stream_audio`, `osd`, `sdl`, `framegen`, `ipc`)
- Binaries: `gc573_user_streamer`, `everlive_userd`, `gc573_user_probe`, `gc573_user_diag`
- **Hardware verified on real GC573 (`0000:0a:00.0`):** `2560x1440p @ ~60 FPS`, 8-ch 48 kHz audio (0 underruns), OSD, Native FrameGen 2x (`RIFE ncnn Vulkan`), clean handoff/teardown.
- *(Note: `gc573_user_streamer` still uses `libeverlive-fg-native.so` / `libeverlive-vk-pacer.so` for the Vulkan layer itself.)*

### Phase 3B (Part 1) — HWS UHD Engine (`everlive-hws`) — **Code Complete, Needs Physical Hardware Test**
- Modules: `regs`, `hw`, `capture`, `ipc`, `camera`, `getopt`, `streamer/*` (headless + SDL2/X11 presenter)
- Binaries: `hws_user_probe`, `hws_user_streamer`
- CLI differentials verified against C; **not yet tested on a physical HWS UHD card**.

### Phase 4 — Rust Hub GUI (`everlive-hub`) — **Core GUI Complete, Ready for Live Testing**
- Ported to native Rust using `eframe`/`egui` (`rust/crates/everlive-hub/`):
  - `settings.rs` (compatible both ways with Python Hub's `~/.config/everlive/settings.json`, including `rec_*` enum keys)
  - `ipc.rs` (`everlive.sock` JSON-RPC client with `json_unescape()`), `telemetry.rs` (`status.get` parsing), `cards.rs` & `cardmedia.rs` (`data/cards/*.json`)
  - `engine.rs` (VFIO launcher matching Python flags/memlock/standby-daemon stop)
  - `x11_stage.rs` (`raw-window-handle` X11 child window synced to egui rect for `--parent-winid` embedding)
  - `app.rs` (controls panel: volume/mute/channels/LED/OSD/aspect/scale/HDR/FrameGen, Settings window, About dialog, shortcuts `F11`, `Ctrl+Q/R/D`)
  - `recorder.rs` (`ffmpeg`/`gpu-screen-recorder` VAAPI/NVENC/x264/V4L2-SHM, PiP geometry, `record.state` mirror), `onboarding.rs` (6-step Diagnostics/first-run checklist)
- Binary: `rust/target/release/everlive-hub` (`6.7 MiB`)
- **Live-tested on `DISPLAY=:0` (KDE Wayland via XWayland/X11):**
  - Forces X11 via `EventLoopBuilderExtX11::with_x11()` so `--parent-winid` child embedding works cleanly.
  - Embedded GC573 video stage renders cleanly inside the Hub.
- **Known Hub polish items remaining:**
  - Wire live `status.get` telemetry values (FPS, signal stats, FrameGen state) and interactive FrameGen mode switching cleanly across all UI widgets.
  - True Cinema Fullscreen (`F` / `F11`) hiding Hub chrome/panels so only the video stage fills the screen.
  - `doctor`-based permission classifier, `pw-link` helper, and multi-window mode.

---

## 2. In Progress / Paused at Clean Checkpoint

### Phase 3B (Part 2) — GC570D Engine (`everlive-gc570d`) — **~70% Complete**
Ported and unit/mock-tested (`656/656` workspace tests passing):
- `build.rs` (512-word HDR LUT), `regs`, `runtime`, `mmio` (`Bar0Mmio` + `MockMmio`), `dev`, `irq`, `i2c`, `hw`, `receiver` + `receiver_tables`, `splitter` (incl. `test_edid`), `dmamap`, `dma`, `config`, `video` (channel 1 `video_thread`, recovery, streaming lifecycle).

**Remaining work for GC570D** *(ideal for contributors with GC570D hardware)*:
1. **`video0_*` path (`video.rs`):** Channel 0 / HDMI IN 1 (4-slot SG ring, event ring, format table).
2. **`audio.rs`:** Port of `gc570d-audio.c` (reusing `everlive_core::audio_tap` where applicable).
3. **`userspace.rs` + binary entrypoint:** Port of `gc570d-userspace.c` / `main.c` (probe, IRQ thread, PipeWire publication).
4. **`everlive.rs` + `jsonrpc.rs`:** Control socket server (`everlive.sock`), LED/ctl/config, and shared `everlive_core::framegen` integration (`exp/native-framegen`).
5. **Hardware testing on physical GC570D** (see Section 4).

### Phase 4 — Rust Hub GUI (`everlive-hub`) — **Core GUI Complete, Ready for Live Testing**
- Ported to native Rust using `eframe`/`egui` (`rust/crates/everlive-hub/`):
  - `settings.rs` (compatible both ways with Python Hub's `~/.config/everlive/settings.json`, including `rec_*` enum keys)
  - `ipc.rs` (`everlive.sock` JSON-RPC client with `json_unescape()`), `telemetry.rs` (`status.get` parsing), `cards.rs` & `cardmedia.rs` (`data/cards/*.json`)
  - `engine.rs` (VFIO launcher matching Python flags/memlock/standby-daemon stop)
  - `x11_stage.rs` (`raw-window-handle` X11 child window synced to egui rect for `--parent-winid` embedding)
  - `app.rs` (controls panel: volume/mute/channels/LED/OSD/aspect/scale/HDR/FrameGen, Settings window, About dialog, shortcuts `F11`, `Ctrl+Q/R/D`)
  - `recorder.rs` (`ffmpeg`/`gpu-screen-recorder` VAAPI/NVENC/x264/V4L2-SHM, PiP geometry, `record.state` mirror), `onboarding.rs` (6-step Diagnostics/first-run checklist)
- Binary: `rust/target/release/everlive-hub` (`6.7 MiB`)
- **Live-tested on `DISPLAY=:0` (KDE Wayland via XWayland/X11):**
  - Forces X11 via `EventLoopBuilderExtX11::with_x11()` so `--parent-winid` child embedding works cleanly.
  - Embedded GC573 video stage renders cleanly inside the Hub.
- **Known Hub polish items remaining:**
  - Wire live `status.get` telemetry values (FPS, signal stats, FrameGen state) and interactive FrameGen mode switching cleanly across all UI widgets.
  - True Cinema Fullscreen (`F` / `F11`) hiding Hub chrome/panels so only the video stage fills the screen.
  - `doctor`-based permission classifier, `pw-link` helper, and multi-window mode.

---

## 3. Next Up (Active Roadmap)

### Next Up (Remaining Polish & Packaging)
1. **`everlive-hub` UI Polish:** Wire live `status.get` telemetry / FrameGen switching across all UI controls, implement true Cinema Fullscreen (hide Hub chrome so only the video stage fills the screen), plus `doctor`-based permission classifier, `pw-link` helper, and multi-window mode.
2. **Finish GC570D Engine** (Section 2 above — ~4 slices left, ideal for contributors with GC570D hardware).
3. **Library / Packaging Mapping:** Cargo outputs `lib*_v4l2.so` (underscores) while existing scripts expect `lib*-v4l2.so` (hyphens); wire into `Makefile` / `packaging/install-manifest.sh` / Arch `PKGBUILD`.
4. **VFIO Handoff GID Parity:** Restore `/dev/vfio/<group>` group/gid permission check in `everlive_userd`'s `HandoffHolder` (currently same-UID auth only).
5. **Optional MJPEG Webcam Decode:** `everlive_camd` currently negotiates `YUYV -> NV12` only.
6. **C-ABI `libeverlive_core.so`:** Only needed if any C components stay linked against Rust core during transition.

### Phase 4 — Rust Hub GUI (`everlive-hub`) — **Core GUI Complete, Ready for Live Testing**
- Ported to native Rust using `eframe`/`egui` (`rust/crates/everlive-hub/`):
  - `settings.rs` (compatible both ways with Python Hub's `~/.config/everlive/settings.json`, including `rec_*` enum keys)
  - `ipc.rs` (`everlive.sock` JSON-RPC client with `json_unescape()`), `telemetry.rs` (`status.get` parsing), `cards.rs` & `cardmedia.rs` (`data/cards/*.json`)
  - `engine.rs` (VFIO launcher matching Python flags/memlock/standby-daemon stop)
  - `x11_stage.rs` (`raw-window-handle` X11 child window synced to egui rect for `--parent-winid` embedding)
  - `app.rs` (controls panel: volume/mute/channels/LED/OSD/aspect/scale/HDR/FrameGen, Settings window, About dialog, shortcuts `F11`, `Ctrl+Q/R/D`)
  - `recorder.rs` (`ffmpeg`/`gpu-screen-recorder` VAAPI/NVENC/x264/V4L2-SHM, PiP geometry, `record.state` mirror), `onboarding.rs` (6-step Diagnostics/first-run checklist)
- Binary: `rust/target/release/everlive-hub` (`6.7 MiB`)
- **Live-tested on `DISPLAY=:0` (KDE Wayland via XWayland/X11):**
  - Forces X11 via `EventLoopBuilderExtX11::with_x11()` so `--parent-winid` child embedding works cleanly.
  - Embedded GC573 video stage renders cleanly inside the Hub.
- **Known Hub polish items remaining:**
  - Wire live `status.get` telemetry values (FPS, signal stats, FrameGen state) and interactive FrameGen mode switching cleanly across all UI widgets.
  - True Cinema Fullscreen (`F` / `F11`) hiding Hub chrome/panels so only the video stage fills the screen.
  - `doctor`-based permission classifier, `pw-link` helper, and multi-window mode.

---

## 4. What Needs Hardware Testing

### GC573 (Available & Partially Verified)
- [x] `gc573_user_probe`, `everlive_userd`, `gc573_user_streamer` (60p + 8ch audio + Native FG 2x)
- [ ] `gc573_user_diag [BDF]` (pulses HPD; run when card is idle)
- [ ] 120 Hz / ≥340 MHz HDMI 2.0 scrambling source (`rx_eq` tuning + `setup_tx_scdc`)
- [ ] Multi-buffer DMA ring (with raised `RLIMIT_MEMLOCK` / `CAP_IPC_LOCK`)
- [ ] Real HDMI bitstream (AC-3/DTS) audio source

### HWS UHD (Needs Contributor with HWS Hardware)
- [ ] `rust/target/release/hws_user_probe [BDF] [--regs] [--seconds N]`
- [ ] `rust/target/release/hws_user_streamer --headless [BDF]`
- [ ] `rust/target/release/hws_user_streamer` (window + OSD card clicks + popups + hotkeys)
- [ ] `rust/target/release/hws_user_streamer --parent-winid <XID>` (Hub embedding)

### GC570D (Once Remaining 4 Slices Land — Needs Contributor with GC570D Hardware)
- [ ] Dual-channel capture (HDMI IN 1 + HDMI IN 2), splitter EDID, audio, `everlive.sock` IPC, Native FrameGen

### Phase 4 — Rust Hub GUI (`everlive-hub`) — **Core GUI Complete, Ready for Live Testing**
- Ported to native Rust using `eframe`/`egui` (`rust/crates/everlive-hub/`):
  - `settings.rs` (compatible both ways with Python Hub's `~/.config/everlive/settings.json`, including `rec_*` enum keys)
  - `ipc.rs` (`everlive.sock` JSON-RPC client with `json_unescape()`), `telemetry.rs` (`status.get` parsing), `cards.rs` & `cardmedia.rs` (`data/cards/*.json`)
  - `engine.rs` (VFIO launcher matching Python flags/memlock/standby-daemon stop)
  - `x11_stage.rs` (`raw-window-handle` X11 child window synced to egui rect for `--parent-winid` embedding)
  - `app.rs` (controls panel: volume/mute/channels/LED/OSD/aspect/scale/HDR/FrameGen, Settings window, About dialog, shortcuts `F11`, `Ctrl+Q/R/D`)
  - `recorder.rs` (`ffmpeg`/`gpu-screen-recorder` VAAPI/NVENC/x264/V4L2-SHM, PiP geometry, `record.state` mirror), `onboarding.rs` (6-step Diagnostics/first-run checklist)
- Binary: `rust/target/release/everlive-hub` (`6.7 MiB`)
- **Live-tested on `DISPLAY=:0` (KDE Wayland via XWayland/X11):**
  - Forces X11 via `EventLoopBuilderExtX11::with_x11()` so `--parent-winid` child embedding works cleanly.
  - Embedded GC573 video stage renders cleanly inside the Hub.
- **Known Hub polish items remaining:**
  - Wire live `status.get` telemetry values (FPS, signal stats, FrameGen state) and interactive FrameGen mode switching cleanly across all UI widgets.
  - True Cinema Fullscreen (`F` / `F11`) hiding Hub chrome/panels so only the video stage fills the screen.
  - `doctor`-based permission classifier, `pw-link` helper, and multi-window mode.

---

## 5. Build & Test Commands

```bash
cd rust
cargo fmt --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo build --release
```
