<!-- SPDX-License-Identifier: GPL-2.0-only -->
# Adding a New Capture Card to EverLive

> **Authoritative Reference:** For the complete manifest schema, `libeverlive-core` C/Python APIs, security trust boundaries, and HIL QA acceptance gates, see [`docs/HARDWARE_IMPLEMENTATION_GUIDE.md`](HARDWARE_IMPLEMENTATION_GUIDE.md). This guide is the streamlined contributor walkthrough after the P4 manifest & registry consolidation.

Adding a new capture card to EverLive requires **two primary artifacts**—one declarative JSON manifest (`data/cards/<slug>.json`) and one userspace engine directory (`tools/<engine_dir>/`)—plus wiring into the top-level `Makefile` and `packaging/install.mk`. Shared discovery, VFIO lifecycle, IPC, frame store, audio tap, and UI capability gating all come from `libeverlive-core` and `tools/cards/gen.py`.

---

## 1. Transport Branching & Hardware Discovery

Before writing code, classify the hardware:

- **Branch A — Native PCIe MMIO + DMA (`vfio-pci`):** Cards exposing PCIe BARs directly to an FPGA/ASIC DMA controller (e.g., GC573, GC570D, HWS UHD). Bound per-BDF to `vfio-pci` via `packaging/libexec/everlive-vfio-bind`.
- **Branch B — USB / UVC Host Bridge (`uvcvideo` + USB/HID):** USB 3.x capture devices (e.g., GC553G2) or PCIe bridges exposing a standard UVC controller. Video streams through kernel `uvcvideo` (`/dev/video*`); vendor controls use UVC Extension Units or HID/AT commands. **Never** bind Branch B devices to `vfio-pci`.

### Quick Hardware Inspection

```bash
# PCIe IDs, subsystem IDs, BARs, and MSI/MSI-X capabilities (Branch A)
lspci -nn -vvv -xxxx -d 1461:

# IOMMU group topology (Branch A)
for d in /sys/kernel/iommu_groups/*/devices/*; do
    echo -n "Group $(basename $(dirname $(dirname "$d"))): "
    lspci -nns "$(basename "$d")"
done | grep -i -E '1461:|8888:85|1f33:8581'
```

- **PCIe MMIO tracing:** In a QEMU/VFIO passthrough VM, pass `-device vfio-pci,host=...,x-no-mmap=on` and `-trace vfio_region_read* -trace vfio_region_write*` (or `trace-cmd record -e vfio:vfio_pci_read -e vfio:vfio_pci_write`).
- **USB / UVC tracing:** Capture vendor control transfers with Wireshark + USBPcap and inspect Extension Unit descriptors.

---

## 2. Step 1 — Add One Manifest (`data/cards/<slug>.json`)

All card metadata lives in `data/cards/<slug>.json`. Do **not** manually edit `kEverliveCardRegistry[]`, `play.sh` sysfs scanners, or Python device-ID tables.

Required fields (see [`docs/adr/0002-card-manifest-schema.md`](adr/0002-card-manifest-schema.md) and [`docs/HARDWARE_IMPLEMENTATION_GUIDE.md`](HARDWARE_IMPLEMENTATION_GUIDE.md)):

- Identity: `slug`, `name`, `display_name`, `short_label`, `bus` (`"pci"` or `"usb"`), `input_count`.
- Multi-card isolation templates (`{bdf}` expanded per PCI/USB instance): `socket`, `socket_template`, `shm_name`, `shm_template`, `audio_tap`, `audio_tap_template`, `audio_nodes`, `audio_node_templates`.
- Engine & nodes: `engine_dir`, `engine_bin`, `v4l2_nodes`, `preload_nodes`, `preload_library`.
- Capabilities & UI: `capabilities` (`CAP_TO_C_FLAG` in `tools/cards/gen.py`), `ui.controls`, and `pci_matches` or `usb_matches`.

After creating `data/cards/<slug>.json` (and updating `CARD_ORDER` or `CAP_TO_C_FLAG` in `tools/cards/gen.py` if needed), regenerate all five derived artifacts:

```bash
python3 tools/cards/gen.py
python3 tools/cards/gen.py --check
```

This updates:
1. `tools/libeverlive-core/everlive_card_registry.h` (C registry & resource templates)
2. `tools/everlive/card_profile_data.py` (Python Console Hub manifest data & `NODE_ALLOCATIONS`)
3. `packaging/libexec/everlive-card-env` (shell detection & per-BDF naming helper)
4. `docs/CARDS.md` (supported hardware & node allocation tables)
5. `docs/CONTROLS.md` (generated keyboard shortcut table)

`everlive-ctl detect --json` reads the generated C registry; `play.sh`, `everlive-service.sh`, and `card_profile.py` consume it automatically.

---

## 3. Step 2 — Implement One Engine Directory (`tools/<engine_dir>/`)

Place hardware-specific code in `tools/<engine_dir>/` and reuse `libeverlive-core` instead of duplicating infrastructure:

| Need | `libeverlive-core` API |
|---|---|
| Card ops dispatch | `everlive_register_card_ops("<slug>", &ops)` in `everlive_card.h` (no `NULL` callbacks; use `-ENOTSUP` stubs) |
| VFIO container / BAR0 / DMA / MSI | `everlive_vfio_ctx_init()`, `everlive_vfio_init()`, `everlive_vfio_map_dma()`, `everlive_vfio_setup_msi()`, `everlive_vfio_prepare_inherit()`, `everlive_vfio_cleanup()` in `everlive_vfio.h` |
| Shared-memory frame store | `everlive_framestore_resolve_name()`, `everlive_framestore_create()`, `everlive_framestore_publish()`, `everlive_framestore_mark_no_signal()`, `everlive_framestore_reset()`, `everlive_framestore_destroy()` in `everlive_framestore.h` |
| Standby frame | `everlive_no_signal_ensure()` in `everlive_nosignal.h` |
| JSON-RPC 2.0 IPC | `everlive_ipc_server_init()`, `everlive_ipc_server_start_thread()`, `everlive_ipc_server_stop()` in `everlive_ipc_server.h`, plus stack-only `everlive_json_*` in `everlive_json.h` |
| PipeWire audio tap | `everlive_audio_tap_start()`, `everlive_audio_tap_set_format()`, `everlive_audio_tap_write()`, `everlive_audio_tap_stop()` in `everlive_audio_tap.h` |
| Optional `v4l2loopback` output | `everlive_v4l2out_open()`, `everlive_v4l2out_write()`, `everlive_v4l2out_close()` in `everlive_v4l2out.h` |
| Logging & version | `everlive_log_init()` (`everlive_log.h`), `everlive_print_version()` (`everlive_version.h`) |

### Key Engine Contracts

- **Do not duplicate VFIO boilerplate:** `everlive_vfio_init()` validates BAR0 against sysfs, enforces `RLIMIT_MEMLOCK` / `cap_ipc_lock=+ep`, and cleans up deterministically. Halt hardware DMA registers **before** calling `everlive_vfio_cleanup()`.
- **Preserve PCIe state on standby:** Never trigger `VFIO_DEVICE_RESET` during normal teardown or standby daemon handoff (`everlive_vfio_prepare_inherit()` keeps FDs open across `exec` to avoid 4–5 s HDMI PHY retraining).
- **Publish post-processing YUY2 frames:** Publish after HDR tonemapping/scaling; publish standby no-signal frames (`no_signal = true`) at ~30 FPS when idle; keep the store mapped across S3 suspend/resume; never add a background heartbeat thread.
- **Accept common CLI flags:** `--headless`, `--sdl`, `--ipc-socket`, `--no-ipc`, `--shm-name`, `--v4l2`, `--audio-tap`, `--osd-pos`, `--fg-backend`, `-h`/`--help`, `-V`/`--version` (enforced by `tools/everlive/tests/test_backend_parity.py`).
- **Build hardening:** Compile cleanly with `STRICT=1` (`-Wall -Wextra -Werror`) on GCC and Clang, with `-U_FORTIFY_SOURCE -D_FORTIFY_SOURCE=3` and `-Wl,-z,relro,-z,now`.

---

## 4. Step 3 — Node Allocation From the Registry (No Hardcoded `/dev/videoNN`)

All virtual camera and loopback nodes are allocated centrally in `data/cards/*.json` and `tools/cards/gen.py`:

- **Loopback (`v4l2loopback`):** `DEFAULT_LOOPBACK_NODES` (`/dev/video10`, `/dev/video11`)
- **Preload range (`/dev/video60`–`69`):** Allocated per manifest (`preload_nodes` in `data/cards/*.json`) plus `CAM_NODE` (`/dev/video65`). Check [`docs/CARDS.md`](CARDS.md#v4l2--preload-node-allocations) for currently assigned slots before picking a new `node_base`.
- **Collision enforcement:** `tools/cards/gen.py` fails if a manifest's `preload_nodes` overlaps any reserved node or another card's allocation.
- **No hardcoded `/dev/videoNN` in Python clients:** `tools/everlive/tests/test_ui_matrix.py` fails on any `/dev/videoNN` string literal outside docstrings in Python client modules. Always resolve nodes via `card_profile.default_v4l2_node()`, `card_profile.default_preload_node()`, `card_profile_data.NODE_ALLOCATIONS`, and `card_profile.check_node_conflict()`.

---

## 5. Step 4 — Optional V4L2 Preload DSO (`-Wl,-Bsymbolic`)

If the engine publishes to `everlive_framestore` and exposes a module-free `LD_PRELOAD` virtual camera, add **only** the card descriptor file:

```text
tools/<engine_dir>/src/<slug>-v4l2.c
```

Implement `everlive_v4l2_card_descriptor()` (`tools/libeverlive-core/v4l2/everlive_v4l2_card.h`) and link it with `everlive_v4l2_state.c`, `everlive_v4l2_preload.c`, and `libeverlive_core.a`—never copy the shared interposer or state machine:

```makefile
lib<slug>-v4l2.so: src/<slug>-v4l2.c \
		$(CORE_V4L2_DIR)/everlive_v4l2_state.c \
		$(CORE_V4L2_DIR)/everlive_v4l2_preload.c \
		$(CORE_LIB)
	$(CC) $(BASE_CFLAGS) -fvisibility=hidden -shared -fPIC \
		-Wl,-Bsymbolic -Wl,--exclude-libs,ALL -Wl,-z,relro,-z,now \
		-Isrc -I$(CORE_DIR) -I$(CORE_V4L2_DIR) \
		-o $@ src/<slug>-v4l2.c \
		$(CORE_V4L2_DIR)/everlive_v4l2_state.c \
		$(CORE_V4L2_DIR)/everlive_v4l2_preload.c \
		$(CORE_LIB) -ldl -lrt -pthread
	@chmod 0644 $@
```

### Why `-Wl,-Bsymbolic` Is Required

Every preload DSO exports the same libc/V4L2 interposer symbols (`open`, `ioctl`, `mmap`, etc.) and calls `everlive_v4l2_card_descriptor()` + shared state helpers. Linking with **`-Wl,-Bsymbolic`** binds each DSO's internal references to **its own** descriptor and state table rather than resolving them globally across the process.

Because of `-Wl,-Bsymbolic`, **multiple preload DSOs can be stacked in a single `LD_PRELOAD`**:

```bash
LD_PRELOAD=/usr/local/lib/libgc573-v4l2.so:/usr/local/lib/libeverlive-cam-v4l2.so obs
```

Each DSO handles only its own virtual `/dev/videoN` path and active file descriptors, forwarding everything else to the next DSO or libc via `dlsym(RTLD_NEXT, ...)`.

- **Store & stride sizing:** Use 3 slots per port, `frame_stride >= 3840 * 2160 * 2` for 4K YUY2, and `mmap_stride >= 0x02000000` (32 MiB) so 4K RGB32 output buffers (`33,177,600` bytes) never overlap.
- **Install target:** Install `lib<slug>-v4l2.so` into `$(LIBDIR)` (e.g. `/usr/local/lib` or `/usr/lib`) via `install-bin` / `uninstall-bin` / `print-install-files`. Never link `everlive_v4l2_preload.c` into `libeverlive_core.so`.

---

## 6. Step 5 — Unified JSON-RPC 2.0 Control Plane

Use `everlive_ipc_server` (`tools/libeverlive-core/everlive_ipc_server.h`), which enforces `0700` euid-owned runtime directories, `O_NOFOLLOW` lock files, `SO_PEERCRED` same-UID verification, and 64 KiB frame limits.

- **Mandatory methods:** `hello` (returns `proto`, `app`, `version`, `pid`, `socket`, `methods[]`), `ping` (provided by core), and `status.get`.
- **Feature methods:** Return JSON-RPC `-32601` ("Method not found") for unsupported hardware features. The Console Hub gates UI controls by intersecting `ui.controls`, `capabilities`, and `hello.methods[]`.
- **Debug commands:** Raw diagnostic commands (`reinit`, `action`) must be gated on `everlive_ipc_debug_control_enabled()` (`EVERLIVE_DEBUG_CONTROL=1`).

Canonical `status.get` response example:

```json
{
  "jsonrpc": "2.0",
  "id": 1,
  "result": {
    "proto": 1,
    "version": "2.2.1",
    "pid": 21080,
    "headless": false,
    "streaming": true,
    "signal": {
      "locked": true,
      "width": 3840,
      "height": 2160,
      "interlaced": false,
      "rate_hz": 59.94,
      "pixel_clock_khz": 594000
    },
    "video": {
      "fps": 59.94,
      "frames": 1200,
      "ring_buffers": 4,
      "ring_channels": 3,
      "output_width": 3840,
      "output_height": 2160
    },
    "audio": {
      "state": "lpcm",
      "label": "L-PCM 48kHz 7.1",
      "rate_hz": 48000,
      "channels": 8,
      "out_channels": 8,
      "layout": "auto",
      "bits": 16,
      "gain": 1.000,
      "muted": false
    },
    "v4l2": {
      "path": "/dev/video10",
      "configured": true,
      "width": 3840,
      "height": 2160,
      "frames": 1200,
      "dropped": 0
    },
    "osd": {
      "enabled": true,
      "position": "top"
    },
    "aspect": "auto",
    "scale": "fit",
    "vsync": false,
    "fullscreen": false,
    "framegen": {
      "mode": "off",
      "present_fps": 0.0,
      "output_fps": 0.0,
      "unique_fps": 0.0,
      "raw_fps": 0.0,
      "flow_scale": 1.0,
      "perf_mode": false,
      "low_latency": true,
      "layer_found": true,
      "dll_found": true,
      "dll_path": "",
      "vulkan_active": false,
      "deduplicator_active": false
    },
    "led": {
      "r": 168,
      "g": 85,
      "b": 247
    },
    "clients": 1,
    "age_ms": 12
  }
}
```

---

## 7. Step 6 — Udev, Packaging & Build Integration

- **Branch A udev rules:** Match `vendor`, `device`, and `subsystem_device` (never global `SUBSYSTEM=="vfio"` or `vfio-pci ids=`/`new_id`) and invoke the central bind helper:
  ```udev
  ACTION=="add", SUBSYSTEM=="pci", ATTR{vendor}=="0x1461", ATTR{device}=="0x0054", ATTR{subsystem_vendor}=="0x1461", ATTR{subsystem_device}=="0x5730", ATTR{driver_override}="vfio-pci", RUN+="/usr/local/libexec/everlive-vfio-bind --card gc573 --udev %k"
  ```
- **Branch B udev rules:** Grant `MODE="0660", GROUP="video", TAG+="uaccess"` on USB/V4L2 nodes; never set `driver_override="vfio-pci"`.
- **Root `Makefile` & `packaging/install.mk`:** Add the engine build target, `install-bin` / `uninstall-bin` / `print-install-files`, and register the engine binary in `everlive-setcap` (`cap_ipc_lock=+ep`). All system assets are tracked in `packaging/install.mk`.

---

## 8. Step 7 — Testing, HIL Verification & Checklist

Run the full automated suite and HIL QA harness before opening a PR:

```bash
python3 tools/cards/gen.py --check
make test
make asan && make tsan
make abi-check
make lint
make docs-check
python3 tools/qa/run.py --card <slug> --record --audio --json qa-report.json
```

### Contributor Checklist

- [ ] `data/cards/<slug>.json` added and `python3 tools/cards/gen.py --check` passes.
- [ ] Engine lives in `tools/<engine_dir>/` and uses `libeverlive-core` (`everlive_vfio`, `everlive_framestore`, `everlive_ipc_server`, `everlive_audio_tap`, `everlive_card`).
- [ ] Node allocations come from the manifest registry (`docs/CARDS.md`); zero hardcoded `/dev/videoNN` literals in Python clients.
- [ ] Optional preload DSO implements only `everlive_v4l2_card_descriptor()`, links with `-Wl,-Bsymbolic -Wl,--exclude-libs,ALL -Wl,-z,relro,-z,now`, and stacks cleanly with `libeverlive-cam-v4l2.so`.
- [ ] Common CLI flags, `hello` / `status.get` / `-32601` parity, and `everlive-vfio-bind` udev rules verified.
- [ ] `make test`, `make asan`, `make tsan`, `make abi-check`, `make lint`, `make docs-check`, and `tools/qa/run.py` pass; [`docs/QA-MATRIX.md`](QA-MATRIX.md) updated.
