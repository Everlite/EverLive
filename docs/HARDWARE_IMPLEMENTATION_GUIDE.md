<!-- SPDX-License-Identifier: GPL-2.0-only -->
# EverLive Hardware Implementation Guide

This guide is the authoritative reference for adding a new capture card or implementing a hardware engine in EverLive. It reflects the single-source card manifest system (`data/cards/*.json`), the shared `libeverlive-core` hardware abstraction layer, the security trust boundaries, and the hardware-in-the-loop (HIL) QA harness.

> **Note:** [`docs/ADDING_A_NEW_CARD.md`](ADDING_A_NEW_CARD.md) contains historical background on reverse-engineering and low-level register exploration. Use **this** document for all current schemas, APIs, node allocations, and acceptance gates.

---

## 1. Architecture & Trust Boundaries

EverLive runs PCIe capture drivers in **unprivileged userspace (Ring 3)** via Linux `vfio-pci` (no out-of-tree kernel modules, no DKMS, Secure Boot compatible) and USB capture devices via in-tree `uvcvideo` + userspace USB/HID controls.

### 1.1 Layered Architecture

| Layer | Location | Responsibility |
|---|---|---|
| **Card Manifests** | `data/cards/*.json` + `tools/cards/gen.py` | Single source of truth for IDs, capabilities, UI controls, sockets, V4L2/preload nodes, and generated C/Python/shell/Markdown artifacts. |
| **Core HAL (`libeverlive-core`)** | `tools/libeverlive-core/` | Card registry & vtable dispatch (`everlive_card`), VFIO lifecycle (`everlive_vfio`), lock-free SHM frame store (`everlive_framestore`), JSON-RPC server & path resolver (`everlive_ipc`, `everlive_ipc_server`, `everlive_json`), PipeWire audio tap (`everlive_audio_tap`), `v4l2loopback` writer (`everlive_v4l2out`), shared V4L2 preload engine (`v4l2/`), cross-user handoff (`everlive_handoff`), procedural standby frame (`everlive_nosignal`), timestamped logging (`everlive_log`), version formatting (`everlive_version`), diagnostics (`everlive_doctor`), and `everlive-ctl`. |
| **Per-Card Engines (Ring 3)** | `tools/opengc573-userd/`, `tools/opengc570d-userd/`, `tools/openhws-userd/`, `tools/everlive-cam/` | Hardware-specific MMIO/DMA/HDMI/audio/EDID/LED logic only. Never duplicate shared infrastructure from `libeverlive-core`. |
| **Packaging & Root Helpers** | `packaging/`, `packaging/libexec/` | Install rules (`install.mk`), udev rules, systemd units, PipeWire drop-in, and root-owned helpers (`everlive-vfio-bind`, `everlive-setcap`, `everlive-sleep`, `everlive-card-env`). |
| **Clients & QA** | `tools/everlive/`, `tools/qa/`, `play.sh` | PySide6 Console Hub (`everlive_viewer.py`), `card_profile.py`, `service_manager.py`, `everlive_multi.py`, `everlive_recorder.py`, `gc553g2_control.py`, and HIL harness (`tools/qa/run.py`). |

### 1.2 Transport Branching

Before writing code, classify the hardware:

- **Branch A — Native PCIe MMIO + DMA (`vfio-pci`):** Cards exposing PCIe BARs directly to an FPGA/ASIC DMA controller (e.g., GC573, GC570D, HWS UHD). Bound per-BDF to `vfio-pci` via `everlive-vfio-bind`.
- **Branch B — USB / UVC Host Bridge (`uvcvideo` + USB/HID):** USB 3.x capture devices (e.g., GC553G2 via `gc553g2_control.py`) or PCIe bridges exposing a standard UVC controller. Video streams through `/dev/video*` (`uvcvideo`); vendor controls use UVC Extension Units or HID/AT commands. **Never** bind Branch B devices to `vfio-pci` — doing so detaches the host USB/UVC driver.

### 1.3 Trust Boundaries

All hardware implementations must preserve the four trust boundaries defined in [`docs/THREAT_MODEL.md`](THREAT_MODEL.md):

| Boundary | Flow | Required Mitigations |
|---|---|---|
| **B1** | Hardware / HDMI / EDID → Ring-3 Engine | Hardware IOMMU (`intel_iommu=on` / `amd_iommu=on`) confines DMA to explicitly mapped IOVA regions; no kernel module (`sys_init_module`); EDID blocks validated for 256-byte length and checksum; audio bitstream (AC-3/DTS) and DMA parsers run unprivileged and bounds-checked. |
| **B2** | Unprivileged Session → Root Helpers (`pkexec` / `sudo` / `udev`) | `everlive_viewer.py` `_trusted_helper()` only elevates root-owned, non-symlink, non-group/world-writable binaries under `/usr/` (never checkout-relative paths). `everlive-vfio-bind` validates BDFs against `^[0-9a-f]{4}:[0-9a-f]{2}:[0-9a-f]{2}\.[0-7]$` and verifies vendor/device/subsystem in sysfs before `driver_override` (never `vfio-pci/new_id` or `vfio-pci ids=`). Only `/dev/vfio/<iommu_group>` is set to `root:video 0660` (`setfacl -b`; never `0666` or `TAG+="uaccess"`). `cap_ipc_lock=+ep` is preferred; fallback `LimitMEMLOCK=1G` (never `infinity`). |
| **B3** | Console Hub / Config → Service & External Tools | `service_manager.py` validates `--v4l2` against `^/dev/video[0-9]{1,3}$`, checks `realpath` + `stat.S_ISCHR`, and quotes `EVERLIVE_SERVICE_ARGS`. Subprocesses always use `execve` argument arrays (`shell=False`, no `sh -c`, `popen()`, or `system()`). IPC sockets and SHM reside in private `0700` euid-owned directories. |
| **B4** | Upstream Mirrors / CI → Installer & Packages | TLS 1.2+ (`curl --proto '=https' --tlsv1.2 --fail --location`), exact version pins + fail-closed SHA-256 verification, `0700` temp dir + `tar` path inspection before extraction, and GitHub Actions pinned to full commit SHAs with `permissions: contents: read` and `persist-credentials: false`. |

---

## 2. The Card Manifest Schema (`data/cards/<slug>.json`)

`data/cards/*.json` is the **single source of truth** for card metadata. Never hand-edit generated files.

### 2.1 Manifest Fields

| Field | Type | Required | Description |
|---|---|---|---|
| `slug` | string | Yes | Unique lowercase identifier (`[a-z0-9]+`), e.g. `"gc573"`, `"hwsuhd"`. |
| `name` | string | Yes | Full hardware name, e.g. `"AVerMedia Live Gamer 4K (GC573)"`. |
| `display_name` | string | Yes | Console Hub display label, e.g. `"GC573 · Live Gamer 4K"`. |
| `short_label` | string | Yes | Compact switcher label, e.g. `"GC573 • 4K"`. |
| `bus` | string | Yes | `"pci"` or `"usb"`. |
| `socket` | string | Yes | Unique UNIX socket filename, e.g. `"everlive-<slug>.sock"` (`"everlive.sock"` for legacy GC573). |
| `engine_dir` | string | Yes | Directory under `tools/`, e.g. `"opengc573-userd"` (`""` if no daemon). |
| `engine_bin` | string | Yes | Engine executable name, e.g. `"gc573_user_streamer"` (`""` if no daemon). |
| `input_count` | integer | Yes | Number of HDMI inputs (`1` or `2`). |
| `v4l2_nodes` | array[string] | Yes | Default `v4l2loopback` nodes (e.g. `["/dev/video10"]` or `[]`). |
| `preload_nodes` | array[string] | Yes | `LD_PRELOAD` virtual camera nodes in `/dev/video60..69` (must not collide with loopback, `/dev/video65` cam, or other cards). |
| `preload_library` | string | Yes | Preload DSO filename, e.g. `"libgc573-v4l2.so"` (`""` if unused). |
| `ui` | object | Yes | `{"controls": [...]}` plus optional metadata (`"edid_policy"`, `"audio_channels_note"`). |
| `capabilities` | array[string] | Yes | Capability tokens mapped by `CAP_TO_C_FLAG` in `tools/cards/gen.py`. |
| `pci_matches` | array[object] | PCI | List of `{"vendor": "0x...", "device": "0x...", "subsystem": "0x...", "fallback_match": bool, "name": "..."}`. |
| `usb_matches` | array[object] | USB | List of `{"vendor": "0x...", "product": "0x...", "name": "..."}`. |

#### Valid `capabilities` Tokens (`tools/cards/gen.py`)

`video`, `audio`, `passthrough`, `edid`, `1080p60`, `4k60`, `4k120`, `1440p120`, `1080p240`, `hdr`, `dual_input`, `rgb_led`, `bitstream_audio`, `framegen`, `hardware_splitter`.

#### Valid `ui.controls` Tokens (`tools/everlive/card_profile.py`)

`edid`, `edid_presets`, `edid_policy`, `dual_input`, `hdr`, `framegen`, `rgb_led`, `bitstream_audio`, `service_audio_tap`, `v4l2_loopback`.

#### PCI Matching Precedence

`everlive_match_card()` in `tools/libeverlive-core/everlive_card.c` and `identify_pci_card()` in `card_profile.py` resolve in strict order:
1. **Exact match:** `vendor_id`, `device_id`, and non-zero `subsystem_id`.
2. **Wildcard match:** `vendor_id`, `device_id`, and `subsystem_id == 0x0000`.
3. **Fallback match:** `vendor_id`, `device_id`, and `fallback_match == true` (only when `subsystem_device` was readable from sysfs).

### 2.2 Example Manifest (`data/cards/gc573.json`)

```json
{
  "slug": "gc573",
  "name": "AVerMedia Live Gamer 4K (GC573)",
  "display_name": "GC573 · Live Gamer 4K",
  "short_label": "GC573 • 4K",
  "bus": "pci",
  "socket": "everlive.sock",
  "engine_dir": "opengc573-userd",
  "engine_bin": "gc573_user_streamer",
  "input_count": 1,
  "v4l2_nodes": ["/dev/video10"],
  "preload_nodes": ["/dev/video63"],
  "preload_library": "libgc573-v4l2.so",
  "ui": {
    "controls": ["edid", "edid_presets", "hdr", "framegen", "rgb_led", "bitstream_audio", "service_audio_tap", "v4l2_loopback"]
  },
  "capabilities": ["video", "audio", "passthrough", "edid", "4k60", "1440p120", "1080p240", "1080p60", "hdr", "rgb_led", "bitstream_audio", "framegen"],
  "pci_matches": [
    { "vendor": "0x1461", "device": "0x0054", "subsystem": "0x5730", "fallback_match": true, "name": "AVerMedia Live Gamer 4K (GC573)" }
  ]
}
```

### 2.3 Code Generation & Sync

After creating or editing `data/cards/<slug>.json`, regenerate all derived files:

```bash
python3 tools/cards/gen.py
python3 tools/cards/gen.py --check
```

`gen.py` updates these five files:
1. `tools/libeverlive-core/everlive_card_registry.h`
2. `tools/everlive/card_profile_data.py`
3. `packaging/libexec/everlive-card-env`
4. `docs/CARDS.md`
5. `docs/CONTROLS.md`

When adding a new card, also update `CARD_ORDER` in `tools/cards/gen.py`, `packaging/install.mk`, `tools/qa/run.py` (`CARD_CHOICES`, `PCIE_CARDS`, `_card_tier`), and the manifest/parity tests in `tools/everlive/tests/` (`test_ui_matrix.py`, `test_backend_parity.py`).

---

## 3. Engine Skeleton & Required Callbacks

### 3.1 `struct everlive_card_ops` (`tools/libeverlive-core/everlive_card.h`)

Every engine registers a polymorphic vtable during single-threaded startup via `everlive_register_card_ops("<slug>", &ops)`.

| Callback | Required Behavior |
|---|---|
| `probe(dev)` | Verify hardware identity and BDF. |
| `init_hardware(dev)` | Initialize MMIO, clocks, I2C, and DMA rings. |
| `standby(dev)` | Enter low-power standby or prepare handoff. |
| `release(dev)` | Release hardware handles and free `dev->priv`. |
| `set_input_port(dev, port)` | Select 0-indexed HDMI input (`-ENOTSUP` on single-input cards). |
| `start_capture(dev)` | Start video and audio DMA pipelines. |
| `stop_capture(dev)` | Stop DMA while keeping hardware state valid. |
| `set_edid_profile(dev, port, name, bin, len)` | Apply EDID profile/custom 256-byte binary (`-ENOTSUP` if unsupported). |
| `enable_passthrough(dev, enable)` | Toggle passthrough (`0` if hardwired and `enable == true`, `-ENOTSUP` otherwise). |
| `set_led(dev, mode, r, g, b)` | Update RGB LED (`-ENOTSUP` if unsupported). |
| `get_telemetry(dev, out)` | Fill `struct everlive_telemetry` (`signal_locked`, timings, bandwidth, counters). |

**Rules:**
- **No `NULL` function pointers.** Point unsupported operations to stubs returning `-ENOTSUP` (see `kEverliveDefaultOps` in `tools/libeverlive-core/everlive_card.c`).
- **Startup freeze:** Register before the first `everlive_card_ops_for()` call, which freezes the table (`-EBUSY` on later calls; max `EVERLIVE_MAX_OPS_BINDINGS = 8`).

### 3.2 Minimal Engine Skeleton

```c
/* SPDX-License-Identifier: GPL-2.0-only */
#include "everlive_audio_tap.h"
#include "everlive_card.h"
#include "everlive_framestore.h"
#include "everlive_ipc.h"
#include "everlive_ipc_server.h"
#include "everlive_log.h"
#include "everlive_nosignal.h"
#include "everlive_v4l2out.h"
#include "everlive_version.h"
#include "everlive_vfio.h"
#include <errno.h>
#include <signal.h>
#include <stdbool.h>
#include <stdio.h>
#include <string.h>

static volatile sig_atomic_t g_running = 1;
static void on_sig(int sig) { (void)sig; g_running = 0; }

static bool my_ipc_dispatch(int client_fd, const char *id, const char *method,
                            const char *raw_json, void *userdata)
{
    (void)raw_json; (void)userdata;
    if (strcmp(method, "hello") == 0) {
        everlive_ipc_server_send_result(client_fd, id,
            "{\"proto\":1,\"app\":\"everlive\",\"version\":\"" EVERLIVE_VERSION "\","
            "\"card\":\"mycard\",\"methods\":[\"hello\",\"ping\",\"status.get\"]}");
        return true;
    }
    if (strcmp(method, "status.get") == 0) {
        everlive_ipc_server_send_result(client_fd, id, "{\"streaming\":true}");
        return true;
    }
    return false; /* core handles "ping" and emits -32601 for unknown methods */
}

int main(int argc, char **argv)
{
    /* 1. Parse CLI flags first (--help/--version must stay plain without timestamps). */
    for (int i = 1; i < argc; i++) {
        if (strcmp(argv[i], "--version") == 0 || strcmp(argv[i], "-V") == 0) {
            everlive_print_version("mycard_user_streamer", "mycard", EVERLIVE_VERSION);
            return 0;
        }
    }

    /* 2. Initialize timestamped line-buffered logging and signal handlers. */
    everlive_log_init();
    signal(SIGINT, on_sig);
    signal(SIGTERM, on_sig);

    /* 3. Register card ops (single-threaded) and initialize VFIO. */
    /* everlive_register_card_ops("mycard", &kMyCardOps); */
    struct everlive_vfio_ctx vfio;
    struct everlive_vfio_ops vops = { .log_tag = "MYCARD-VFIO", .model_slug = "mycard" };
    everlive_vfio_ctx_init(&vfio, &vops);
    if (everlive_vfio_init(&vfio, NULL, &vops) < 0)
        return 1;

    /* 4. Create frame store, no-signal generator, audio tap, and IPC server. */
    struct everlive_framestore_config fcfg = {
        .name = "/mycard_v4l2_shm", .pci_bdf = vfio.pci_addr,
        .port_count = 1, .slot_count = 3, .frame_stride = 3840U * 2160U * 2U,
    };
    struct everlive_framestore *fs = everlive_framestore_create(&fcfg);
    struct everlive_no_signal ns = { 0 };
    everlive_no_signal_ensure(&ns, EVERLIVE_NO_SIGNAL_DEFAULT_WIDTH,
                              EVERLIVE_NO_SIGNAL_DEFAULT_HEIGHT);

    struct everlive_ipc_server ipc = { .listen_fd = -1, .epoll_fd = -1, .stop_fd = -1, .lock_fd = -1 };
    struct everlive_ipc_server_config icfg = {
        .version = EVERLIVE_VERSION, .log_prefix = "mycard", .dispatch = my_ipc_dispatch,
    };
    int rc = everlive_ipc_server_init(&ipc, &icfg);
    if (rc < 0 && everlive_ipc_is_security_error(rc))
        goto cleanup; /* Runtime dir security failures are fatal. */
    if (rc == 0)
        everlive_ipc_server_start_thread(&ipc);

    /* 5. Capture/present loop: poll SPSC IPC queue, publish seqlock stats & frames. */
    while (g_running) {
        /* Wait on DMA IRQ eventfd, publish YUY2 frame via everlive_framestore_publish() */
        break;
    }

cleanup:
    /* 6. Deterministic teardown: stop DMA before unmapping IOMMU/BAR0. */
    everlive_ipc_server_stop(&ipc);
    everlive_audio_tap_stop();
    everlive_no_signal_destroy(&ns);
    everlive_framestore_destroy(fs);
    everlive_vfio_cleanup(&vfio);
    return 0;
}
```

### 3.3 Required Common CLI Flags & Build Hardening

Every PCIe engine must accept all common flags tested by `tools/everlive/tests/test_backend_parity.py`:
- `--headless`, `--sdl` (SDL2 is default when built with `HAVE_SDL2`; last flag wins)
- `--ipc-socket PATH`, `--no-ipc`
- `--v4l2 PATH`
- `--audio-tap NODE`
- `--osd-pos top|bottom`
- `--fg-backend lsfg|native`
- `-h` / `--help`, `-V` / `--version` (formatted via `everlive_print_version()`)

All C code must compile cleanly with `STRICT=1` (`-Wall -Wextra -Werror`) on both GCC and Clang, link with `-Wl,-z,relro,-z,now` (full RELRO + `BIND_NOW`), and enable `-U_FORTIFY_SOURCE -D_FORTIFY_SOURCE=3` on optimized builds (verified by `make abi-check`).

---

## 4. VFIO Lifecycle & Error Handling

Engines **must** use `tools/libeverlive-core/everlive_vfio.h` rather than reimplementing VFIO container/group/device ioctls.

### 4.1 Lifecycle Sequence

1. **Context setup:** `everlive_vfio_ctx_init(&ctx, &ops)` initializes file descriptors to `-1` and `bar0 = MAP_FAILED`. Optional `ops.flags`: `EVERLIVE_VFIO_F_NO_BUS_MASTER`, `EVERLIVE_VFIO_F_PREFER_TYPE1V2`.
2. **Pre-open discovery (optional):** `everlive_vfio_resolve(pci_addr, &ops, bdf, sizeof(bdf), &group)` resolves the BDF and IOMMU group without opening `/dev/vfio/*`.
3. **Open & BAR0 validation:** `everlive_vfio_init(&ctx, pci_addr, &ops)`:
   - Opens `/dev/vfio/vfio` and `/dev/vfio/<iommu_group>`, sets `VFIO_TYPE1v2_IOMMU` / `VFIO_TYPE1_IOMMU`, opens the device fd.
   - Calls `everlive_vfio_validate_bar0_size()` against `/sys/bus/pci/devices/<bdf>/resource` (requires non-zero, page-aligned size `<= EVERLIVE_VFIO_BAR0_MAX_SIZE` 256 MiB, and VFIO region `<=` sysfs BAR0).
   - Maps BAR0 MMIO and enables PCI Bus Master unless `EVERLIVE_VFIO_F_NO_BUS_MASTER` is set.
4. **DMA mapping:** `everlive_vfio_map_dma(&ctx, vaddr, size, iova)` tracks up to `EVERLIVE_VFIO_MAX_DMA_REGIONS` (64) regions. `vaddr` and `size` must be `PAGE_SIZE`-aligned. Handle `-ENOMEM` (insufficient `RLIMIT_MEMLOCK` / missing `cap_ipc_lock=+ep`), `-EFAULT`, and `-EINVAL` cleanly.
5. **Interrupts:** `everlive_vfio_setup_msi(&ctx)` wires MSI (falling back to INTx + `everlive_vfio_unmask_intx()`). Wrap shared W1C interrupt status read/ack pairs with `everlive_vfio_irq_lock(&ctx)` / `everlive_vfio_irq_unlock(&ctx)` when video and audio threads share an IRQ register.
6. **Standby / FD inheritance (optional):** `everlive_vfio_prepare_inherit(&ctx)` drops DMA, IRQ, and BAR0 mappings while clearing `FD_CLOEXEC` on the VFIO descriptors so a standby daemon can hold the device open across `exec` without triggering a PCIe Function-Level Reset (FLR). `everlive_vfio_keep_fds(&ctx)` clears `FD_CLOEXEC` while keeping active mappings.
7. **Deterministic teardown:** Always halt hardware DMA registers **before** calling `everlive_vfio_cleanup(&ctx)`, which releases IRQ → unmaps DMA → unmaps BAR0 → closes device, group, and container fds.

### 4.2 Binding & Sleep Hooks

- Binding is handled centrally by `packaging/libexec/everlive-vfio-bind` (`--card <slug> --bind|--unbind|--status|--udev <bdf>`, `--json`, `--dry-run`). Exit codes: `0` success, `1` invalid args/BDF, `2` card not found, `3` missing IOMMU group/node, `4` `vfio-pci` bind failed, `5` root privileges required.
- S3 suspend/resume recovery is handled by `packaging/libexec/everlive-sleep` and `everlive.service`.

---

## 5. Frame-Store, IPC & Audio Contracts

### 5.1 Shared-Memory Frame Store (`everlive_framestore.h`)

- **ABI constants:** `EVERLIVE_FRAMESTORE_MAGIC` (`0x45564c53U`, `"EVLS"`), `EVERLIVE_FRAMESTORE_VERSION` (`4U`), `EVERLIVE_FRAMESTORE_MAX_PORTS` (`2U`), `EVERLIVE_FRAMESTORE_MAX_SLOTS` (`8U`).
- **Lock-free seqlock:** Triple-buffered (`slot_count = 3`). Producers call `everlive_framestore_publish(fs, port, yuy2_buf, bytes, w, h, no_signal, streaming)` without blocking on readers. Readers use `read_begin` + `read_validate` or `read_snapshot`, and monitor `everlive_framestore_alive(fs, max_age_ns)`.
- **Security:** `create()` enforces mode `0600` owned by `geteuid()` and records creator UID; `attach()` fails closed on foreign, permissive, or mismatched-ABI segments; `destroy()` unlinks only if the inode still matches.
- **V4L2 preload DSO (optional):** Implement **only** `everlive_v4l2_card_descriptor()` (`tools/libeverlive-core/v4l2/everlive_v4l2_card.h`) in `tools/<engine_dir>/src/<slug>-v4l2.c` and link against `everlive_v4l2_state.c` + `everlive_v4l2_preload.c` with `-fvisibility=hidden -Wl,--exclude-libs,ALL`.
- **`v4l2loopback` output (optional):** Use `everlive_v4l2out_open()` / `everlive_v4l2out_write()` / `everlive_v4l2out_close()` (`everlive_v4l2out.h`).

### 5.2 Control-Plane IPC (`everlive_ipc.h`, `everlive_ipc_server.h`, `everlive_json.h`)

- **Runtime directory:** `$XDG_RUNTIME_DIR` → `/run/user/<euid>` → `/tmp/everlive-<euid>`. Must be a real non-symlink directory owned by `geteuid()` with mode `0700`. Security errors (`everlive_ipc_is_security_error(rc)`) must abort startup.
- **Socket precedence:** `--ipc-socket PATH` → `$EVERLIVE_SOCKET` → `$EVERLIVE_CONTROL_SOCKET` → `<runtime_dir>/everlive.sock`. Multi-card sessions (`everlive_multi.py`) pass `--ipc-socket <runtime_dir>/everlive-<slug>-<pci-slug>.sock`.
- **Transport limits:** `.lock` opened `O_CREAT|O_RDWR|O_CLOEXEC|O_NOFOLLOW` (`0600`, `flock()`); peers verified with `SO_PEERCRED`; newline-delimited JSON-RPC 2.0 capped at `EVERLIVE_IPC_SERVER_MAX_FRAME` (64 KiB), `EVERLIVE_IPC_SERVER_MAX_CLIENTS` (8), and `EVERLIVE_IPC_SERVER_REPLY_MAX` (8192 B).
- **Parsing & thread safety:** Use stack-only `everlive_json_*` helpers (`everlive_json_get_string`, `everlive_json_get_long`, `everlive_json_get_double`, `everlive_json_get_bool`, `everlive_json_escape_into`, `everlive_json_format_id`). Keep the IPC thread decoupled from VFIO/DMA using a lock-free SPSC command ring and a seqlock telemetry snapshot.
- **Debug gating:** Any raw diagnostic/debug RPC (`reinit`, `action`) must require `everlive_ipc_debug_control_enabled()` (`EVERLIVE_DEBUG_CONTROL=1`).

### 5.3 Audio Tap (`everlive_audio_tap.h`)

- Default PipeWire sink: `EVERLIVE_AUDIO_TAP_DEFAULT` (`"everlive-capture-audio"`, configured via `packaging/50-everlive-capture.conf`).
- Lifecycle: `everlive_audio_tap_start(node_name)` → `everlive_audio_tap_set_format(rate_hz, channels)` once HDMI audio locks (32 / 44.1 / 48 kHz; 2, 6, or 8 channels) → `everlive_audio_tap_write(data, bytes, sample_bits)` (16-bit S16LE or 24-bit left-aligned S32LSB) → `everlive_audio_tap_stop()`.

---

## 6. Node Allocation & Naming

| Node(s) | Owner | SHM Name | `mmap_base` | `mmap_stride` | Notes |
|---|---|---|---|---|---|
| `/dev/video10`, `/dev/video11` | `v4l2loopback` | — | — | — | `DEFAULT_LOOPBACK_NODES` |
| `/dev/video60`, `/dev/video61` | `gc570d` (2 ports) | `/gc570d_v4l2_shm` | `0x51000000` | `0x00800000` | `libgc570d-v4l2.so` |
| `/dev/video62` | *Unassigned* | — | — | — | Reserved in preload range |
| `/dev/video63` | `gc573` (1 port) | `/gc573_v4l2_shm` | `0x50000000` | `0x02000000` | `libgc573-v4l2.so` |
| `/dev/video64` | `hwsuhd` (1 port) | `/hwsuhd_v4l2_shm` | `0x58000000` | `0x02000000` | `libhwsuhd-v4l2.so` |
| `/dev/video65` | `everlive_camd` | `/everlive_cam_v4l2_shm` | `0x59000000` | `0x00800000` | `CAM_NODE`, `libeverlive-cam-v4l2.so` |
| `/dev/video66`–`69` | *Available* | `/<slug>_v4l2_shm` | Non-overlapping | `>= max RGB32` | Next free preload slots |

- **Stride sizing:** `frame_stride` must fit the largest YUY2 source frame (`3840×2160×2 = 16,588,800` bytes for 4K). `mmap_stride` must exceed the largest converted output frame (4K RGB32 is `33,177,600` bytes, so `0x02000000` = 32 MiB is the minimum safe 4K stride).
- **Python client rule:** Never hardcode `/dev/videoNN` literals in Python code (`test_ui_matrix.py` fails on any literal outside docstrings). Use `card_profile.default_v4l2_node()`, `default_preload_node()`, `card_profile_data.NODE_ALLOCATIONS`, and `check_node_conflict()`.

---

## 7. Capability & RPC Requirements

### 7.1 Capability-to-UI Gating

The Console Hub enables controls via `card_profile.ui_control_state(profile, control, hello_methods)` by intersecting `ui.controls`, `capabilities`, and the engine's `hello.methods[]`:

| UI Control | Required Capability | Required `hello.methods[]` |
|---|---|---|
| `edid` | `edid` | `edid.set` or `hdmi.hotplug` |
| `edid_presets` | `edid` | `edid.set` |
| `edid_policy` | `edid` | — |
| `dual_input` | `dual_input` | — |
| `hdr` | `hdr` | `hdr.set` |
| `framegen` | `framegen` | `framegen.set` |
| `rgb_led` | `rgb_led` | `led.set` |
| `bitstream_audio` | `bitstream_audio` | — |
| `service_audio_tap` | — | — |
| `v4l2_loopback` | — | — |

### 7.2 Required JSON-RPC 2.0 Methods

- **Baseline (all engines):**
  - `hello`: returns `proto` (`1`), `app` (`"everlive"`), `version` (`EVERLIVE_VERSION`), `pid`, `socket`, `methods[]` (and optionally `card`).
  - `ping`: returns `{"pong":true}` (provided by `everlive_ipc_server`).
  - `status.get`: returns `pid`, `streaming`, `signal` (`locked`, `width`, `height`, `rate_hz`, `interlaced`), `video` (`fps`, `frames`, `dropped`), `v4l2` (`path`, `configured`, `frames`, `dropped`), and `audio` (`state`, `label`).
- **Standard runtime controls:** `audio.volume.set`, `audio.mute.set`, `audio.channels.set`, `osd.set`, `osd.position.set`, `osd.mode.set`, `aspect.set`, `scale.set`, `mode.set`, `record.state` (plus `v4l2.set`, `toast.show`, `osd.quicknav.toggle` and capability-gated methods such as `led.set`, `hdr.set`, `edid.set`, `hotplug`, `input.set`, `pip.set`, `framegen.set`).
- **Error codes:** `-32601` unknown method, `-32602` invalid params, `-32603` internal/hardware failure.

---

## 8. Test / HIL Checklist & Sample Report

### 8.1 Automated Host Gate Checklist

```bash
python3 tools/cards/gen.py --check
python3 tools/check_tree_hygiene.py
make test
make asan && make tsan
make coverage                       # libeverlive-core must stay >= 70%
make -C tests fuzz-regressions      # run `make fuzz` for new/updated parsers
make lint
make abi-check
make release-check
make distcheck
```

### 8.2 Hardware-in-the-Loop (HIL) Checklist

1. Verify host readiness: `everlive-ctl doctor --json` reports `"errors": 0`.
2. Run the QA harness (`tools/qa/run.py`):
   ```bash
   python3 tools/qa/run.py --card <slug> --record --audio --json qa-report.json
   ```
   Use `--inputs 1,2` for dual-input cards, `--bdf 0000:xx:yy.z` for multi-card hosts, and `--suspend` / `--unplug` when exercising sleep/hotplug recovery.
3. Confirm the terminal summary ends with `overall_status: pass`, `qa-output/logs/doctor.json` has `"errors": 0`, and `ffprobe` detects a non-zero duration video stream (plus audio when `--audio` is set).
4. Update the matching rows in [`docs/QA-MATRIX.md`](QA-MATRIX.md) (leave unexercised features as `Untested`).

### 8.3 Sample HIL Report (`qa-report.json`)

```json
{
  "schema_version": "1.0",
  "timestamp_utc": "2026-12-19T08:00:00Z",
  "git_rev": "c1cce62",
  "overall_status": "pass",
  "host": {
    "hostname": "everlive-hil",
    "kernel": "6.12.6-arch1-1",
    "os": "Linux-6.12.6-arch1-1-x86_64-with-glibc2.40",
    "python": "3.13.1"
  },
  "card": {
    "model": "gc573",
    "bdf": "0000:0a:00.0",
    "tier": "Stable",
    "inputs": [1],
    "duration_s": 5.0,
    "record": true,
    "audio": true,
    "suspend": false,
    "unplug": false,
    "dry_run": false
  },
  "steps": [
    { "name": "detect", "status": "pass", "duration_ms": 18, "details": { "model": "gc573", "bdf": "0000:0a:00.0" } },
    { "name": "doctor", "status": "pass", "duration_ms": 42, "details": { "errors": 0, "warnings": 0 } },
    { "name": "bind", "status": "pass", "duration_ms": 95, "details": { "driver": "vfio-pci", "iommu_group": 18 } },
    { "name": "start_engine", "status": "pass", "duration_ms": 410, "details": { "pid": 48210, "socket": "/run/user/1000/everlive.sock" } },
    { "name": "shm_heartbeat", "status": "pass", "duration_ms": 120, "details": { "shm": "/gc573_v4l2_shm", "alive": true } },
    { "name": "verify_node", "status": "pass", "duration_ms": 15, "details": { "node": "/dev/video10", "preload_node": "/dev/video63" } },
    { "name": "capture", "status": "pass", "duration_ms": 5020, "details": { "locked": true, "width": 2560, "height": 1440, "rate_hz": 120.0 } },
    { "name": "record", "status": "pass", "duration_ms": 5210, "details": { "file": "qa-output/capture.mkv" } },
    { "name": "verify_file", "status": "pass", "duration_ms": 84, "details": { "video_streams": 1, "audio_streams": 1, "duration_s": 5.02 } },
    { "name": "audio_route", "status": "pass", "duration_ms": 31, "details": { "sink": "everlive-capture-audio" } },
    { "name": "suspend", "status": "skip", "duration_ms": 0, "details": { "reason": "--suspend not requested" } },
    { "name": "unplug", "status": "skip", "duration_ms": 0, "details": { "reason": "--unplug not requested" } },
    { "name": "shutdown", "status": "pass", "duration_ms": 140, "details": { "exit_code": 0 } },
    { "name": "collect_logs", "status": "pass", "duration_ms": 22, "details": { "directory": "qa-output/logs", "files": ["doctor.json", "engine.log"] } }
  ],
  "artifacts": ["qa-output/capture.mkv", "qa-output/logs/doctor.json", "qa-output/logs/engine.log"],
  "summary": { "overall_status": "pass", "passed": 12, "failed": 0, "skipped": 2, "elapsed_s": 11.21 }
}
```

---

## 9. Security Review Checklist

Verify every item below before requesting review on a hardware or core PR:

- **Privileged paths & permissions**
  - [ ] No `pkexec`/`sudo` invocation of checkout-relative or user-writable paths (`_trusted_helper` root-owned `/usr/` only).
  - [ ] PCI BDFs validated with `^[0-9a-f]{4}:[0-9a-f]{2}:[0-9a-f]{2}\.[0-7]$` and vendor/device/subsystem checked in sysfs before `driver_override`.
  - [ ] No `vfio-pci/new_id`, no global `vfio-pci ids=`, no `TAG+="uaccess"` on VFIO nodes, no `0666` permissions, and no `LimitMEMLOCK=infinity` / `memlock unlimited`.
  - [ ] `udevadm verify` passes on all added/modified `.rules` files.
- **Untrusted input & parsing**
  - [ ] EDID blocks checked for 256-byte size and valid checksum; HDMI timing/audio bitstream/DMA ring descriptors strictly bounds-checked.
  - [ ] JSON-RPC requests use `everlive_json_*` (64 KiB cap) and UTF-8 OSD text uses `everlive_utf8_*`.
  - [ ] Any new or modified parser has a libFuzzer harness + regression seeds under `tests/fuzz/` and passes `make -C tests fuzz-regressions`.
- **IPC, SHM & subprocesses**
  - [ ] Runtime dir is `0700` euid-owned non-symlink; lockfile uses `O_NOFOLLOW` + `0600`; peers checked via `SO_PEERCRED`; SHM is `0600` euid-owned.
  - [ ] Raw diagnostic RPCs gated behind `everlive_ipc_debug_control_enabled()` (`EVERLIVE_DEBUG_CONTROL=1`).
  - [ ] Zero `sh -c`, `popen()`, or `system()` calls with user/device/node/path strings (use `execve` / `subprocess.run(..., shell=False)` argument arrays).
- **Downloads & supply chain**
  - [ ] External downloads use TLS 1.2+, exact version pins, fail-closed SHA-256 verification, and `0700` temp dirs with `tar` path inspection.
  - [ ] Zero proprietary blobs, firmware dumps, or decompiler outputs (`python3 tools/check_tree_hygiene.py` passes).

---

## 10. Definition of Done for a New Card

A new capture card contribution is complete when all of the following are true:

- [ ] **Clean-room & GPL-2.0-only:** Original source only; zero proprietary binaries, firmware blobs, or SDK headers (`tools/check_tree_hygiene.py` green).
- [ ] **Manifest & generated artifacts:** `data/cards/<slug>.json` added and `python3 tools/cards/gen.py --check` passes.
- [ ] **Zero duplicated infrastructure:** Uses `libeverlive-core` (`everlive_card`, `everlive_vfio`, `everlive_framestore`, `everlive_ipc_server`, `everlive_json`, `everlive_audio_tap`, `everlive_v4l2out`, `everlive_nosignal`, `everlive_log`, `everlive_version`, `everlive_handoff`, `v4l2/`), `packaging/libexec/everlive-vfio-bind`, and `card_profile.py`.
- [ ] **Callback, CLI & RPC parity:** All `struct everlive_card_ops` pointers populated (`-ENOTSUP` stubs where unsupported); common CLI flags and `--version` pass `test_backend_parity.py`; `hello`, `ping`, `status.get`, and supported runtime RPCs work and match `ui.controls`.
- [ ] **Packaging & install parity:** `packaging/install.mk` and udev/sleep rules updated (if applicable); staged `make install` / `make uninstall` and `make distcheck` leave zero leftover files.
- [ ] **Automated gates green:** `make test`, `make asan`, `make tsan`, `make coverage`, `make -C tests fuzz-regressions`, `make lint`, `make abi-check`, and `make release-check` all pass.
- [ ] **HIL QA & docs updated:** `tools/qa/run.py` report (`overall_status: pass`, `doctor.json` `"errors": 0`) attached, [`docs/QA-MATRIX.md`](QA-MATRIX.md) updated, [`docs/ARCHITECTURE.md`](ARCHITECTURE.md) parity table updated, and Security Review Checklist signed off.
