# Architecture & Design

EverLive runs its PCIe capture drivers in **Ring 3 (userspace)** via Linux's in-tree `vfio-pci` subsystem, avoiding out-of-tree kernel modules, DKMS rebuilds, and UEFI Secure Boot MOK enrollment.

## Key Components

- **`vfio-pci` (Kernel, Ring 0):** Isolates the capture card inside an IOMMU container and maps BAR0 MMIO + scatter-gather DMA buffers directly into userspace.
- **`libeverlive-core` (`tools/libeverlive-core/`):** Shared C hardware abstraction layer providing card registry & vtable dispatch, VFIO lifecycle, lock-free triple-buffered POSIX shared memory (`everlive_framestore`), reusable `LD_PRELOAD` V4L2 camera shims (`v4l2/`), cross-user handoff (`\0everlive-handoff-<bdf>` via `SO_PEERCRED`), `everlive_osd`, PipeWire audio tap, `everlive_doctor`, `everlive-ctl`, and `everlive.service`.
- **Per-Card Userspace Engines (Ring 3):**
  - `tools/opengc573-userd/`: `gc573_user_streamer` (video/audio DMA, Hable HDR→SDR, AC-3/DTS decode, S3 suspend/resume, LSFG-VK path) + `everlive_userd` (FD-preserving standby daemon to avoid PCIe FLR).
  - `tools/opengc570d-userd/`: `opengc570d-userd` (dual HDMI DMA rings, BT.2020 LUT, stereo LPCM).
  - `tools/openhws-userd/`: `hws_user_streamer` (quarter-DMA 4K60, stereo LPCM).
- **Webcam Bridge (`tools/everlive-cam/`):** `everlive_camd` opens the physical webcam once and publishes frames to `/dev/shm/everlive_cam_v4l2_shm` for Console Hub PiP, `ffmpeg` recordings, and `/dev/video65` (`libeverlive-cam-v4l2.so`).
- **Console Hub (`tools/everlive/`):** Python/Qt frontend managing card selection, Multiview, recordings, background service, onboarding/recovery, and JSON-RPC IPC (`everlive.sock`).

## Architecture Diagram

```mermaid
flowchart TD
  subgraph Hardware["HDMI Sources & Capture Hardware"]
    source["Consoles / PCs / Retro Scalers"]
    gc573_hw["AVerMedia GC573 (1461:0054, subsys 5730)"]
    gc570d_hw["AVerMedia GC570D (1461:0054, subsys 5700)"]
    hwsuhd_hw["HWS UHD (8888:8581, subsys 0007)"]
    gc553_hw["AVerMedia GC553G2 (USB 07ca:2553)"]
    webcam_hw["USB Webcam"]
    source --> gc573_hw & gc570d_hw & hwsuhd_hw & gc553_hw
  end

  subgraph Kernel["Linux Kernel (Ring 0)"]
    vfio["vfio-pci (In-Tree IOMMU + DMA)"]
    uvc["uvcvideo + snd-usb-audio"]
    v4l2loop["v4l2loopback (Optional /dev/video10,11)"]
    gc573_hw & gc570d_hw & hwsuhd_hw --> vfio
    gc553_hw --> uvc
  end

  subgraph Core["libeverlive-core & Declarative Registry"]
    manifests["data/cards/*.json + gen.py"]
    registry["Card Registry & Autodiscovery (everlive-ctl detect)"]
    ctl["everlive-ctl / everlive.service"]
    handoff["Cross-User Handoff Socket"]
    shm["POSIX Frame Stores (/dev/shm/*_v4l2_shm)"]
    cam_shm["Webcam Frame Store (/dev/shm/everlive_cam_v4l2_shm)"]
    manifests --> registry
  end

  subgraph Engines["Userspace Engines (Ring 3)"]
    s573["gc573_user_streamer + everlive_userd"]
    s570["opengc570d-userd"]
    shws["hws_user_streamer"]
    camd["everlive_camd"]
  end

  subgraph UI["Desktop, Audio & Recording"]
    hub["EverLive Console Hub (Qt / Multiview / Recorder)"]
    win["SDL2 OpenGL / Vulkan (LSFG-VK) Viewport"]
    pw["PipeWire Audio (EverLive Capture Audio)"]
    obs["OBS / Discord / Browsers (Loopback, LD_PRELOAD /dev/video60,61,63,64,65, PipeWire)"]
  end

  vfio --> registry --> s573 & s570 & shws
  s573 <--> handoff
  webcam_hw --> camd --> cam_shm
  s573 & s570 & shws --> shm --> obs
  s573 & s570 & shws -.-> v4l2loop --> obs
  s573 & s570 & shws --> win & pw
  pw --> obs
  cam_shm --> hub & obs
  uvc --> hub
  hub & ctl -.->|"JSON-RPC"| s573 & s570 & shws
```

---

## Module Map (Post-P3)

### Core HAL (`tools/libeverlive-core/`)

| Module | Purpose |
|---|---|
| `everlive_card.{c,h}` + `everlive_card_registry.h` | Generated PCI/USB card registry, `everlive_match_card_ex()`, and `everlive_card_ops` vtable dispatch |
| `everlive_vfio.{c,h}` | Shared VFIO container/group/device lifecycle, sysfs BAR0 validation, DMA mapping, MSI/INTx setup, FD inheritance |
| `everlive_framestore.{c,h}` | Lock-free triple-buffered POSIX SHM frame store (`EVLS` v4) and name template resolver |
| `everlive_frame.{c,h}` | YUY2/UYVY/NV12/YUV420/RGB24/BGR24/BGR32 frame conversion helpers |
| `everlive_ipc.{c,h}`, `everlive_ipc_server.{c,h}`, `everlive_json.{c,h}` | Private `0700` runtime dir validation, `SO_PEERCRED` auth, epoll JSON-RPC 2.0 server, stack-only `jsmn` helpers |
| `everlive_audio_tap.{c,h}` | PipeWire virtual audio sink publisher (`everlive-capture-audio`, per-BDF/per-input sinks) |
| `everlive_v4l2out.{c,h}` | Optional `v4l2loopback` device writer (`/dev/video10`, `/dev/video11`) |
| `everlive_handoff.{c,h}` | Cross-user FD handoff over abstract Unix socket `\0everlive-handoff-<bdf>` |
| `everlive_nosignal.{c,h}` | Procedural 30 FPS standby card generator |
| `everlive_log.{c,h}`, `everlive_version.{c,h}` | Line-buffered timestamped logging and `--version` formatting |
| `everlive_doctor.{c,h}`, `everlive_ctl.{c,h}`, `everlive_ctl_proto.c` | `everlive-ctl` CLI (`detect`, `doctor`, `status`, `service`, `runtime`) |
| `osd/everlive_osd.{c,h}`, `osd/everlive_osd_theme.h` | Shared Quick Navigation Bar & Performance Stats HUD renderer |
| `v4l2/everlive_v4l2_{state,preload}.c`, `everlive_v4l2_card.h` | Shared `LD_PRELOAD` V4L2 state machine and libc/sysfs interposer |

### Console Hub & Clients (`tools/everlive/`)

| Module | Purpose |
|---|---|
| `everlive_viewer.py` | PySide6 Console Hub UI, settings persistence, embedded/pop-out viewport, shortcuts |
| `card_profile.py` + `card_profile_data.py` | Generated manifest data, `detect_capture_cards()`, node allocation/conflict checks, `ui_control_state()` |
| `everlive_client.py` | JSON-RPC 2.0 client over `everlive.sock` / per-BDF sockets |
| `everlive_onboarding.py` | First-run 6-step checklist, `everlive-ctl doctor` integration, inline error recovery, diagnostics bundle |
| `service_manager.py` | Systemd background service (`everlive.service` / `opengc570d-userd.service`) lifecycle & `service.env` validation |
| `app_integrations.py` | Reversible `<App> (EverLive Camera)` `LD_PRELOAD` desktop launchers |
| `everlive_recorder.py` | Hardware/software `ffmpeg` recording with optional `everlive_camd` PiP overlay |
| `everlive_multi.py` | Multi-card session orchestrator (`play.sh --all`) using per-BDF sockets, SHM, and audio taps |
| `everlive_cam.py`, `gc553g2_control.py` | Webcam bridge (`everlive_camd`) controller and GC553G2 USB/HID/AT control |
| `ui_theme.py`, `ui_widgets.py`, `fa_icons.py` | Shared theme tokens (synced with `everlive_osd_theme.h`), custom widgets, icons |

### Privileged Helpers & Packaging (`packaging/libexec/`)

- `everlive-vfio-bind`: Central BDF-validated `vfio-pci` binder (`--card`, `--bdf`, `--bind`/`--unbind`/`--status`/`--udev`).
- `everlive-setcap`: Grants `cap_ipc_lock=+ep` to installed engine binaries.
- `everlive-sleep`: S3 suspend/resume hook (`systemd/system-sleep/`).
- `everlive-card-env`: Generated shell helper used by `play.sh` and `everlive-service.sh`.

---

## Card Discovery & Manifest Registry Flow (Post-P4)

See [`docs/adr/0002-card-manifest-schema.md`](adr/0002-card-manifest-schema.md) for the schema contract.

1. **Single-Source Manifests (`data/cards/*.json`):** Each supported card (`gc570d`, `gc573`, `hwsuhd`, `gc553g2`) declares its hardware IDs, capabilities, UI controls, preload/loopback nodes, and per-BDF resource templates in one JSON file.
2. **Codegen (`tools/cards/gen.py`):** Generates `everlive_card_registry.h` (C), `card_profile_data.py` (Python), `everlive-card-env` (shell), `docs/CARDS.md`, and `docs/CONTROLS.md`. `python3 tools/cards/gen.py --check` enforces freshness in CI.
3. **PCI Match Precedence:** `everlive_match_card_ex()` resolves cards in strict order: exact `(vendor, device, subsystem)` → wildcard `(vendor, device, 0x0000)` → `fallback_match` (suppressed when sysfs `subsystem_device` is unreadable).
4. **Runtime Discovery:** `everlive-ctl detect --json` is the canonical discovery source consumed by `card_profile.detect_capture_cards()` (cached) and `everlive-card-env`.
5. **UI Capability Gating:** `card_profile.ui_control_state(profile, control, hello_methods)` enables each Hub control only when supported by the manifest's `ui.controls`, `capabilities`, and the live engine's `hello.methods[]`.
6. **Multi-Card Isolation:** `everlive_multi.py` and `EVERLIVE_CARD_ISOLATE=1` expand `socket_template`, `shm_template`, `audio_tap_template`, and `audio_node_templates` with the card's PCI/USB slug so multiple cards (including identical models) run concurrently without collisions.

---

## Backend Defaults & Parity

All PCIe userspace engines (`gc573_user_streamer`, `opengc570d-userd`, `hws_user_streamer`) share the same invocation, logging, IPC, and recovery contract so switching capture cards does not change how callers launch or control the engine:

- **Default UI:** **SDL2 window** when built with SDL2 (`HAVE_SDL2`), falling back to headless if built without SDL2 or if SDL video initialization fails. All engines accept both `--headless` and `--sdl` (last flag wins). Systemd background services (`everlive.service` via `everlive-service`, and `opengc570d-userd.service`) pass `--headless` explicitly.
- **Canonical Control Socket:** Single-card default is `<runtime_dir>/everlive.sock` (`$XDG_RUNTIME_DIR/everlive.sock` → `/run/user/<euid>/everlive.sock` → `/tmp/everlive-<euid>/everlive.sock`). Multi-card sessions (`everlive_multi.py` or `EVERLIVE_CARD_ISOLATE=1`) bind manifest-driven per-card+BDF sockets (`socket_template`, e.g. `<runtime_dir>/everlive-gc573-85-00-0.sock`). Resolution precedence in all engines: `--ipc-socket PATH` → `$EVERLIVE_SOCKET` → `$EVERLIVE_CONTROL_SOCKET` → (`EVERLIVE_CARD_ISOLATE=1` ? `<runtime_dir>/<socket_template>` : `<runtime_dir>/everlive.sock`). All engines also accept `--no-ipc`.
- **Log Format:** `everlive_log_init()` from `libeverlive-core` — line-buffered (`_IOLBF`), synchronous `writev()` to stdout/stderr with monotonic elapsed-time prefix `[%4lld.%03lld] ` (disabled via `EVERLIVE_LOG_TIMESTAMPS=0`), initialized after CLI parsing so `--help` and `--version` stay plain.
- **Common CLI Flags:** Every engine accepts `--headless`, `--sdl`, `--ipc-socket`, `--shm-name`, `--v4l2`, `--audio-tap`, `--osd-pos`, `--fg-backend`, `--no-ipc`, `-h`/`--help`, and `-V`/`--version` (card-specific options that do not apply to a given card are accepted and ignored cleanly).
- **`--version` Output:** Formatted by `everlive_print_version()` in `libeverlive-core` as `<prog> <everlive_version> (card=<slug>, core=<core_version>, build=<build_id>)`.

| Dimension | GC573 | GC570D | HWS |
|---|---|---|---|
| Default UI | SDL2 window (`--sdl` / `--headless`) | SDL2 window (`--sdl` / `--headless`) | SDL2 window (`--sdl` / `--headless`) |
| Sockets | 1 JSON-RPC (`everlive.sock`) | JSON-RPC (`everlive.sock`) + legacy `gc570d/control.sock` | 1 JSON-RPC (`everlive.sock`) |
| Multi-card socket | `everlive-gc573-<pci>.sock` | `everlive-gc570d-<pci>.sock` | `everlive-hwsuhd-<pci>.sock` |
| `--ipc-socket` | yes (plus `--no-ipc`) | yes (plus `--no-ipc`) | yes (plus `--no-ipc`) |
| Common CLI flags | `--headless`, `--sdl`, `--ipc-socket`, `--shm-name`, `--v4l2`, `--audio-tap`, `--osd-pos`, `--fg-backend` | `--headless`, `--sdl`, `--ipc-socket`, `--shm-name`, `--v4l2`, `--audio-tap`, `--osd-pos`, `--fg-backend` | `--headless`, `--sdl`, `--ipc-socket`, `--shm-name`, `--v4l2`, `--audio-tap`, `--osd-pos`, `--fg-backend` |
| SHM store | `/gc573_v4l2_shm` (multi: `/gc573-<bdf>_v4l2_shm`) | `/gc570d_v4l2_shm` (multi: `/gc570d-<bdf>_v4l2_shm`) | `/hwsuhd_v4l2_shm` (multi: `/hwsuhd-<bdf>_v4l2_shm`) |
| `--version` fields | `card=gc573`, `core`, `build` | `card=gc570d`, `core`, `build` | `card=hwsuhd`, `core`, `build` |
| Log format | `everlive_log_init()` (`[%4lld.%03lld] `) | `everlive_log_init()` (`[%4lld.%03lld] `) | `everlive_log_init()` (`[%4lld.%03lld] `) |
| S3 sleep hook | `everlive-sleep` + `everlive.service` | `everlive-sleep` / `gc570d-sleep.sh` + `opengc570d-userd.service` | `everlive-sleep` + `everlive.service` |
| Discovery | `everlive_vfio` + core registry | `everlive_vfio` + core registry | `everlive_vfio` + private sysfs scan |
| Bind script | `everlive-vfio-bind` (`vfio_pci_bind.sh` shim) | `everlive-vfio-bind` (`gc570d-vfio-bind.sh` shim) | `everlive-vfio-bind` (`hws-vfio-bind.sh` shim) |
| v4l2 mmap base | `0x50000000` | `0x51000000` | `0x58000000` |
| Audio tap | `everlive_audio_tap` (`--audio-tap`, multi: `everlive-gc573-<bdf>-audio`) | `everlive_audio_tap` (`--audio-tap`) + per-input sinks (`gc570d_hdmi{1,2}_audio`, multi: `gc570d-<bdf>-hdmi{1,2}-audio`) | `everlive_audio_tap` (`--audio-tap`, multi: `everlive-hwsuhd-<bdf>-audio`) |

---

## Frame-Store ABI, Symbol Visibility & Build Hardening (Post-P1)

- **Shared-Memory Frame Store ABI (`tools/libeverlive-core/everlive_framestore.h`, [`ADR-0001`](adr/0001-framestore-abi.md)):**
  - **Opaque Handle & Versioning:** The SHM header layout is private to `everlive_framestore.c`; callers use `struct everlive_framestore *` and `struct everlive_framestore_frame`. Segments are tagged with `EVERLIVE_FRAMESTORE_MAGIC` (`0x45564c53U`, `"EVLS"`), `EVERLIVE_FRAMESTORE_VERSION` (`4U`), `EVERLIVE_FRAMESTORE_MAX_PORTS` (`2U`), and `EVERLIVE_FRAMESTORE_MAX_SLOTS` (`8U`), with 64-byte slot alignment.
  - **Lock-Free Triple-Buffered Seqlock:** Producers write to an unpublished back slot and publish with release semantics (`everlive_framestore_publish()`); readers copy/convert and validate the sequence (`everlive_framestore_read_begin()` + `everlive_framestore_read_validate()`, or `everlive_framestore_read_snapshot()`) and check publisher liveness via `everlive_framestore_alive()`.
  - **Security & Fail-Closed Attach:** Segments are created `0600` owned by `geteuid()` with creator UID stored in the header. `everlive_framestore_attach()` rejects non-regular files, symlinks, foreign UIDs, permissive modes, and mismatched ABI versions (`[everlive-framestore] stale shared memory; restart the engine`). `everlive_framestore_destroy()` unlinks only if the inode matches.
  - **Raw Metadata Syscalls:** `everlive_framestore.c` uses `syscall(SYS_fstat|SYS_newfstatat)`, `SYS_mmap`, `SYS_munmap`, and `SYS_close` so `LD_PRELOAD` shims can attach while holding their own mutex without recursive lock deadlocks.
  - **Name Resolution (`everlive_framestore_resolve_name()`):** `--shm-name` → `$EVERLIVE_SHM_<SLUG>` → `$EVERLIVE_SHM` (registered cards only) → per-BDF `shm_template` when `EVERLIVE_CARD_ISOLATE=1` → manifest default `shm_name`.
  - Any incompatible change to the private SHM header or slot layout must increment `EVERLIVE_FRAMESTORE_VERSION`.
- **Core Shared Library (`libeverlive_core.so.<SOVERSION>.<VERSION>`):**
  - Compiled with `-fvisibility=hidden`; only declarations marked `EVERLIVE_API` (via `everlive_export.h`) are exported. Vendored internals such as `jsmn_*` remain hidden.
  - Removing, renaming, or changing the signature/struct layout of an `EVERLIVE_API` symbol requires bumping `SOVERSION` in `tools/libeverlive-core/Makefile` and updating `tools/libeverlive-core/abi/libeverlive_core.syms` (`python3 tools/check_abi.py --update`). Adding backwards-compatible `EVERLIVE_API` symbols bumps minor `VERSION` and updates `abi/libeverlive_core.syms`.
- **Preload Shims (`lib*-v4l2.so`) & Vulkan Pacer (`libeverlive-vk-pacer.so`):**
  - V4L2 preload DSOs are built with `-fvisibility=hidden -Wl,-Bsymbolic -Wl,--exclude-libs,ALL` so `libeverlive_core.a` symbols are never re-exported and each DSO binds its own descriptor/state locally (allowing multiple preload DSOs such as card + webcam bridge to be stacked in one `LD_PRELOAD`). Only the `LD_PRELOAD` interposers in `everlive_v4l2_preload.c` (`tools/libeverlive-core/abi/v4l2_shim.syms`) are public.
  - `libeverlive-vk-pacer.so` exports only the Vulkan loader entrypoints and `everlive_vk_pacer_*` control symbols.
- **Build Hardening & CI Gate:**
  - Optimized builds enable `-U_FORTIFY_SOURCE -D_FORTIFY_SOURCE=3` (automatically omitted for `-O0` and sanitizer builds) and link with `-Wl,-z,relro,-z,now` (full RELRO + `BIND_NOW`).
  - `make abi-check` (`tools/check_abi.py`) verifies exact symbol parity against `abi/*.syms` and `GNU_RELRO` + `BIND_NOW` across all DSOs and binaries in CI.

## Module Map

### `gc573_user_streamer` (`tools/opengc573-userd/src/`)

| Module | Responsibility |
|---|---|
| `gc573_user_streamer.c` | CLI parsing, signal setup, subsystem startup/teardown wiring, and main event loop |
| `gc573_streamer_internal.h` | Shared types, atomic/timing helpers, and inter-module declarations |
| `gc573_streamer_capture.c` | Memlock budget, RX EQ tuning, signal watch, DMA preview ring, teardown trace, and S3 resume recovery |
| `gc573_streamer_output.c` | V4L2 loopback sink configuration, async pump thread, and idle-reader throttling |
| `gc573_streamer_audio.c` | HDMI LPCM / IEC-61937 bitstream capture, decode, drift compensation, and SDL audio playback |
| `gc573_streamer_osd.c` | QuickNav bar, OSD card/stats/popup overlays, help card, and toasts |
| `gc573_streamer_sdl.c` | SDL2 presentation window, integer/aspect scaling, active frame present, and X11 embedding |
| `gc573_streamer_ipc.c` | JSON-RPC stats publishing, HDR tone-map updates, and remote command dispatch |
| `gc573_streamer_framegen.c` | Frame generation (`lsfg-vk`) mode cycling, Vulkan presentation rebuild, and pacer sync |
| `gc573_streamer_led.c` | RGB LED worker/daemon handoff, cross-user card handoff pause/claim, and standby card |

### Console Hub (`tools/everlive/`)

| Module | Responsibility |
|---|---|
| `everlive_viewer.py` | App shell, `MainWindow` composition, window/app shortcuts, system tray, signal handling, and `main()` |
| `viewer_settings.py` | Persistent settings, card discovery/selection, engine paths, and Qt import shims |
| `viewer_audio.py` | V4L2/PipeWire node discovery, LED hardware helpers, and audio volume/mute workers |
| `viewer_engine.py` | `GameStreamer` process controller, signal/format state, and IPC/DUO commands |
| `viewer_engine_launch.py` | `_GameStreamerLaunchMixin` (`_start_vfio`, `_start_vfio_duo`, `start`) |
| `viewer_ipc.py` | `IpcLifecycleMixin` (remote attach, handoff, dock/undock/takeover, status polling) |
| `viewer_preview.py` | `PreviewMixin`, `PipPreview`, `MultiviewTile`, `NoSignalCanvas`, and `TaskRunner` |
| `viewer_recorder.py` | `RecorderMixin` (recording & webcam PiP controls) and `CameraLauncherDialog` |
| `viewer_card_ui.py` | `CardControlsMixin` (card switcher, VFIO bind, display/HDR/FrameGen/EDID/LED/volume) |
| `viewer_telemetry.py` | `TelemetryMixin`, `Veyra*` gauges, `MainThreadWatchdog`, and GC553G2 USB controls |
| `viewer_ui_stage.py` | `UiStageMixin` (header bar, video stage, telemetry deck, and Video & Audio tab) |
| `viewer_ui_panels.py` | `UiPanelsMixin` (Capture/Recording, OBS/Apps, Advanced/Service tabs, and bottom bar) |
| `viewer_dialogs.py` | `DialogsMixin` (service controls, integrations, shortcuts, onboarding, doctor, error recovery) |

### Direct Display (`tools/everlive/`)

| Module | Responsibility |
|---|---|
| `everlive_display.c` | CLI parsing, signal handlers, SDL event loop, and `main()` wiring |
| `everlive_display_internal.h` | Shared `stream_ctx`, atomics, and inter-module declarations |
| `everlive_display_capture.c` | V4L2 device discovery, stream start/stop/reset, source-change handling, and frame dequeue |
| `everlive_display_audio.c` | PipeWire / ALSA audio supervisor thread and `posix_spawnp` pipeline management |
| `everlive_display_gl.c` | SDL2/OpenGL window setup, HDR shader pipeline, frame upload/render, and HUD/OSD |

## Code Placement Policy (No New Logic in `main`)

- **Size budgets:** Every C translation unit and header must stay strictly `< 2,000` lines; every Python viewer module must stay strictly `< 1,500` lines.
- **Keep `main` as wiring only:** Adding new feature logic, hardware/protocol handling, or UI/business logic to `main()` or the top-level entrypoints (`gc573_user_streamer.c`, `everlive_viewer.py`, `everlive_display.c`) is forbidden. Entrypoints are strictly for CLI parsing, lifecycle wiring, and top-level event dispatch; new code must be placed in its owning subsystem module (or a new module if a file approaches its line budget).
