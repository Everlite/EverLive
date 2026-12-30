# EverLive Rust Port Status (`exp/rust`)

**Baseline:** `exp/native-framegen` (`cf0c27d`) — includes the shared `everlive_framegen` core, Native Vulkan + RIFE v4.6 pipeline, and multi-card FrameGen support.  
**Version:** `2.2.1` (synced with repo-root `VERSION` via `tools/check_version_sync.py`).

---

## 1. Completed & Verified Crates

### Core, CLI & Native Service (`everlive-core`, `everlive-ctl`, `everlive-service`)
- `everlive-core`: `card` (`data/cards/*.json`), `json`, `ctl_proto`, `ipc`, `ipc_server`, `framestore`, `vfio`, `doctor` (checks Rust binaries + system paths), `handoff` (`SO_PEERGROUPS` + `/dev/vfio/<group>` GID/group parity), `nosignal`, `compat`, `framegen`, `audio_tap`, `osd`, `v4l2out`.
- `everlive-ctl` (`detect`, `doctor`, `status`, `init`, `service`, `list-models`, `runtime`) and **`everlive-service`** (pure-Rust replacement for `everlive-service.sh`).

### V4L2 Preload Shims & Webcam Bridge (`everlive-v4l2-*`, `everlive-cam`)
- Production `cdylib`s (`everlive-v4l2-gc573`, `everlive-v4l2-gc570d`, `everlive-v4l2-hwsuhd`, `everlive-v4l2-cam`) exporting the exact 48-symbol ABI matching `tools/libeverlive-core/abi/v4l2_shim.syms` (verified by `tools/check_abi.py`).
- `everlive_camd` binary (`YUYV`, `NV12`, and pure-Rust `MJPEG` via `zune-jpeg` -> `YUYV` frame store).

### Shared OSD Renderer (`everlive-osd`)
- Dedicated crate isolating `SDL2`, `SDL2_ttf`, and `libX11` linkage so `everlive-ctl` stays GUI-free.

### Capture Engines
- **GC573 (`everlive-gc573`):** `gc573_user_streamer`, `everlive_userd`, `gc573_user_probe`, `gc573_user_diag` — hardware-verified on GC573 (`2560x1440p60` / `120 Hz`, 8-ch audio, Native FrameGen `2x`/`4x`, OSD + QuickNav `Alt+Z`, live volume/mute). Uses `libeverlive-fg-native.so` & `libeverlive-vk-pacer.so` (`make fg-native`) for the Vulkan RIFE layer.
- **GC570D (`everlive-gc570d`):** `opengc570d-userd` complete (`video0`, `video`, `audio`, `everlive`, `jsonrpc`, `led`, `userspace`, self-contained `data/gc570d_hdr_lut_3000.inc`); ready for physical GC570D hardware testing.
- **HWS UHD (`everlive-hws`):** `hws_user_probe`, `hws_user_streamer` (headless + SDL2/X11 presenter) complete; needs physical HWS hardware testing.
- **USB / UVC & GC553G2 (`everlive-uvc`):** `everlive-display` (V4L2 MMAP `YUYV`/`NV12`/`MJPEG`/`BGR24`/`RGB32`, SDL2, FrameStore SHM, JSON-RPC IPC) + `gc553g2` AT/libusb control; needs physical GC553G2 hardware testing.

### Rust Hub GUI (`everlive-hub`)
- **CLI & System Integration:** `--card`, `--pci`, `--headless`, `--tray`/`--minimized`, `-f`/`--fullscreen`, `--popout`, `--all`/`--multi`, `-h`/`--help`, `-V`/`--version`; Linux StatusNotifierItem tray (`ksni`) with `minimize_to_tray`.
- **Single-Card & Multiview:** X11 child embedding (`--parent-winid`, 60 ms resize throttle), Cinema Fullscreen (`F`/`F11`), Telemetry Deck (`DMA`/`GPU`/`CPU` orbs, FPS sparkline, latency), FrameGen (`2x`/`3x`/`4x`), OSD/QuickNav, Clean Feed, Remote Engine Dock/Release/Takeover, `everlive.service` manager, Multi-Card / Multiview tile grid (`--all`) with audio focus & synchronized recording.
- **Integrations & PiP:** App Shortcut Manager modal (`integrations.rs`, XDG/Flatpak/Snap per-app `LD_PRELOAD` wrappers), PiP Webcam Overlay UI (`cam.rs` + `everlive_camd` + V4L2 camera controls), `pw-link` helper, `everlive-ctl doctor --json` permission classifier, lossless `settings.json` merge, and GC553G2 USB/HDMI 2.1 controls.

### Build, Packaging & CI
- `Makefile`: `make` (`all: rust`) builds `fg-native` + release Rust workspace + hyphenated `lib*-v4l2.so` symlinks (`make legacy` retained for rollback); `make install-rust` installs binaries, shims, font licenses, and `setcap cap_ipc_lock=+ep`.
- `play.sh`: prefers `everlive-hub` (incl. `--all`), with Python fallback.
- `packaging/arch/everlive/PKGBUILD`, `tools/check_version_sync.py`, `tools/check_abi.py`, and `.github/workflows/ci.yml` (`rust` job) updated.

---

## 2. What Still Needs Hardware Testing
- **GC573:** `gc573_user_diag [BDF]`, ≥340 MHz HDMI 2.0 scrambling (`rx_eq` / `setup_tx_scdc`), multi-buffer DMA with raised `RLIMIT_MEMLOCK`, AC-3/DTS bitstream audio.
- **GC570D:** physical dual-channel capture, splitter EDID, audio, `everlive.sock`, Native FrameGen.
- **HWS UHD:** physical `hws_user_probe` / `hws_user_streamer` (standalone + `--parent-winid`).
- **GC553G2 / UVC:** physical `everlive-display` + GC553G2 AT/descriptor switching.

---

## 3. Build & Verification Commands

```bash
make rust-check
python3 tools/check_version_sync.py
python3 tools/check_abi.py
DESTDIR=/tmp/everlive-stage make install-rust
```
