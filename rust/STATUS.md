# EverLive Rust Port Status (`exp/rust`)

**Baseline:** `exp/native-framegen` (`cf0c27d`) — includes the shared `everlive_framegen` core, Native Vulkan + RIFE v4.6 pipeline, and multi-card FrameGen support.  
**Last Verified:** `cargo fmt --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace`, `cargo build --release`.

> **Honest Scope Note:** The Rust workspace is functional for **single-card VFIO capture** (`gc573_user_streamer` / `opengc570d-userd` + `everlive-hub`), but it is **not yet a full drop-in replacement** for the C + Python stack (`install.sh`, `play.sh`, `PKGBUILD`, CI, and several Python Hub features are still pending — see Sections 2 & 3).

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
- `make rust` creates hyphenated symlinks (`lib*-v4l2.so -> lib*_v4l2.so`) in `rust/target/release/`
- `everlive_camd` binary (`YUYV -> NV12`, bounds-checked frame copies; **MJPEG via `libavcodec` intentionally omitted** under the `libc`-only constraint)

### Shared OSD Renderer (`everlive-osd`)
- Dedicated crate isolating `#[link]` for `SDL2`, `SDL2_ttf`, and `libX11` so `everlive-ctl` stays SDL/X11-free
- Full OSD rendering stack (`sdl_ffi`, `ttf_ffi`, `x11_ffi`, `osd_render`) verified pixel-exact against C (`everlive_osd.c`), with stable Stats-OSD minimum panel width when live

### Phase 3A — GC573 Engine (`everlive-gc573`) — **Hardware-Verified (with C Vulkan FG libs)**
- Modules: `vfio`, `i2c`, `hw`, `edid`, `it6805`, `it6664`, `rx_eq`, `fpga`, `video`, `audio`, `hdr`, `bitstream`, `camera`, `user_ipc`, `streamer/*` (`run`, `capture`, `output`, `preview`, `led`, `stream_audio`, `osd`, `sdl`, `framegen`, `ipc`)
- Binaries: `gc573_user_streamer`, `everlive_userd`, `gc573_user_probe`, `gc573_user_diag`
- **Hardware verified on real GC573 (`0000:0a:00.0`):** `2560x1440p @ ~60 FPS` (and `120 Hz` pass-through), 8-ch 48 kHz audio (0 underruns), live volume/mute, OSD Stats pill + QuickNav (`Alt+Z`), Native FrameGen `2x`/`4x` (`RIFE ncnn Vulkan`), clean handoff/teardown.
- **External C/C++ runtime dependency:** `gc573_user_streamer` loads `libeverlive-fg-native.so` and `libeverlive-vk-pacer.so` (built from C/C++ via `make fg-native`) via `dlopen`/`dlsym`.

### Phase 3B (Part 1) — HWS UHD Engine (`everlive-hws`) — **Code Complete, Needs Physical Hardware Test**
- Modules: `regs`, `hw`, `capture`, `ipc`, `camera`, `getopt`, `streamer/*` (headless + SDL2/X11 presenter)
- Binaries: `hws_user_probe`, `hws_user_streamer`
- CLI differentials verified against C; **not yet tested on a physical HWS UHD card**.

### Phase 3B (Part 2) — GC570D Engine (`everlive-gc570d`) — **Code Complete, Hardware Testing In Progress**
- Modules: `regs`, `runtime`, `mmio` (`Bar0Mmio` + `MockMmio`), `dev`, `irq`, `i2c`, `hw`, `receiver` + `receiver_tables`, `splitter` (incl. `test_edid`), `dmamap`, `dma`, `config`, `video` (Channel 0 / HDMI IN 1 + Channel 1 / HDMI IN 2), `audio` (dual-channel 48 kHz stereo + `everlive_core::audio_tap`), `led`, `everlive` (SDL2/X11/Vulkan presentation, `everlive-osd`, `everlive_core::framegen`), `jsonrpc` (`IpcServer` control socket, default `everlive-gc570d.sock`), `userspace` (CLI, VFIO/handoff, SHM framestore, V4L2 loopback, watchdog)
- Binary: `opengc570d-userd`
- Unit/mock-tested across all modules; physical GC570D verification checklist in Section 4.

### Phase 4 — Rust Hub GUI (`everlive-hub`) — **Single-Card VFIO Core Live-Verified**
- Native Rust GUI using `eframe`/`egui` (`rust/crates/everlive-hub/`):
  - `settings.rs`: merges with existing `~/.config/everlive/settings.json` (`merge_json`) so unknown Python Hub keys round-trip without data loss; persists `volume` and `card_pci`.
  - `ipc.rs` & `telemetry.rs`: `everlive.sock` / per-card JSON-RPC client, `status.get` parsing + `/proc/stat` CPU% + sysfs GPU% + PCIe DMA MB/s + latency fallback.
  - `engine.rs`: VFIO launcher forwarding `audio_tap`, `v4l2_device`, `volume`, `--ipc-socket`, `[HUB]` log action parser, stops `everlive.service` / `everlive-userd` before launch.
  - `x11_stage.rs`: X11 child window (`EventLoopBuilderExtX11::with_x11()`) with `60 ms` throttled `move_resize` for `--parent-winid` embedding.
  - `app.rs`: `EVERLIVE_CARD_PCI` / `EVERLIVE_CARD` / `card_pci` card selection + clean stop/relaunch on card switch, Dual-HDMI (`HDMI 1 | HDMI 2`) header switcher (`input.set`), card capability gating (`PICTURE & HDR`, `EDID`, `FRAME GENERATION`, Telemetry Deck), Cinema Fullscreen (`F`/`F11`), clipped Telemetry Deck with pinned DMA/GPU/CPU orbs, live FrameGen (`2x`/`3x`/`4x`), LED static + `wave`/`rainbow` (`led.mode.set`), OSD/QuickNav (`Alt+Z`), Clean Feed, validated custom EDID, window-ID recording, `stop_engine` stops active recorder, `everlive.service` status check, async `pkexec` VFIO bind with auto-refresh.
  - `recorder.rs` (`ffmpeg`/`gpu-screen-recorder`, `record.state`), `onboarding.rs` (6-step checklist + installed/repo-local `everlive-vfio-bind` resolution).

---

## 2. In Progress / Deferred Feature Gaps

### Rust Hub (`everlive-hub`) — **Intentionally Deferred vs. Python Hub (P2)**
These Python Hub features are **not yet ported** to `everlive-hub`:
- **System Tray** (`--tray`, `--minimized`, close-to-tray; `minimize_to_tray` toggle is currently a no-op).
- **PiP / Webcam Overlay UI:** `recorder.rs` supports PiP plans, but the Hub has no `everlive_camd` device list, PiP controls, or V4L2 camera controls (`Capture` tab shows a placeholder).
- **USB / UVC Cards (e.g. GC553G2):** detected in card list, but no UVC playback, UVC FrameGen, or `gc553g2_control` panel.
- **Multi-Card / Multiview (`everlive_multi`):** Rust Hub is single-card only (`play.sh --all` remains Python).
- **Background Service Manager UI:** status display only (`everlive.service`); install/enable/start/stop/logs/env config not ported.
- **App Shortcut Manager UI:** basic OBS `.desktop` generator only; no auto-detection of Discord/Chrome/Brave/Zoom/Firefox/Flatpak/Snap.
- **Remote / Handoff Actions & Full Onboarding Wizard:** `paused_state` chip shown, but no takeover/dock/undock UI, no `doctor`-based permission classifier, no `pw-link` helper, no `Browse/Open` recording dir dialog.
- **Hub CLI Arguments:** `everlive-hub` takes no CLI flags (`--cli`, `--headless`, `-v`, `-f`, etc.).

---

## 3. Next Up (Active Roadmap)

1. **Hardware Testing on Physical GC570D & HWS UHD** (see Section 4).
2. **Build, Install & Packaging Integration:** `Makefile` now has `make rust`, `rust-test`, `rust-fmt`, `rust-clippy`, `rust-check`; still pending: `install.sh`, `packaging/install.mk`, `play.sh`, `PKGBUILD`, `.github/workflows/`, `check_abi.py` / `check_version_sync.py` (crate version `0.4.0` vs repo `VERSION` `2.2.1`), and bundling font `LICENSE.txt` / `NotoSans-LICENSE.txt` with Hub assets.
3. **VFIO Handoff GID Parity:** Restore `/dev/vfio/<group>` group/gid check in `everlive-core/src/handoff.rs` (currently same-UID/root).
4. **Optional:** `everlive-hub` P2 feature parity (Tray, PiP/Webcam UI, UVC/GC553G2, Multi-Card, Service/Shortcut managers, Hub CLI args, `doctor` permission classifier, `pw-link` helper) and `everlive-hub` integration tests; optional MJPEG decode in `everlive_camd`.

---

## 4. What Needs Hardware Testing

### GC573 (Available & Partially Verified)
- [x] `gc573_user_probe`, `everlive_userd`, `gc573_user_streamer` (60p + 120p + 8ch audio + Native FG 2x/4x + OSD + QuickNav + volume/mute)
- [ ] `gc573_user_diag [BDF]` (pulses HPD; run when card is idle)
- [ ] 120 Hz / ≥340 MHz HDMI 2.0 scrambling source (`rx_eq` tuning + `setup_tx_scdc`)
- [ ] Multi-buffer DMA ring (with raised `RLIMIT_MEMLOCK` / `CAP_IPC_LOCK`)
- [ ] Real HDMI bitstream (AC-3/DTS) audio source

### HWS UHD (Needs Contributor with HWS Hardware)
- [ ] `rust/target/release/hws_user_probe [BDF] [--regs] [--seconds N]`
- [ ] `rust/target/release/hws_user_streamer --headless [BDF]`
- [ ] `rust/target/release/hws_user_streamer` (window + OSD card clicks + popups + hotkeys)
- [ ] `rust/target/release/hws_user_streamer --parent-winid <XID>` (Hub embedding)

### GC570D (Code Complete — Needs Contributor with GC570D Hardware)
- [ ] `rust/target/release/opengc570d-userd` (dual-channel capture HDMI IN 1 + HDMI IN 2, splitter EDID, stereo audio + PipeWire tap, `everlive-gc570d.sock` IPC, SDL2/X11 embedding, Native/LSFG FrameGen)

---

## 5. Build & Test Commands

```bash
make rust-check   # cargo fmt --check + clippy -D warnings + workspace tests + release build + C FG lib
```
