# Troubleshooting & Known Limitations

Start every diagnosis with `everlive-ctl doctor` (or **Run Diagnostics** in the Console Hub, which copies a full diagnostics bundle including `doctor` output, paths, and the last 20 lines of `~/.config/everlive/streamer.log`):

```bash
everlive-ctl doctor --verbose
everlive-ctl doctor --json
```

---

## Diagnostics by `everlive-ctl doctor` Check

### `kernel.iommu` — IOMMU Disabled or No Groups

**Doctor error:** `IOMMU disabled or no groups in /sys/kernel/iommu_groups`

#### IOMMU & VFIO Error `-22`

**Symptom:** The capture card blinks red and `dmesg | grep -i -E 'vfio|iommu'` shows:
`vfio-pci ...: probe with driver vfio-pci failed with error -22`

1. Verify IOMMU is enabled in UEFI/BIOS (`Intel VT-d` or `AMD-Vi / IOMMU = Enabled`, not just `Auto`) **and** on the kernel command line (`intel_iommu=on iommu=pt` or `amd_iommu=on iommu=pt`).
2. Check `/sys/kernel/iommu_groups/` (see [`docs/INSTALL.md`](INSTALL.md#3-verify-iommu-grouping)).

**AMD AM5 Motherboards (B650 / X670 / B850 / X870):**
- **Shared chipset IOMMU groups:** Lower PCIe slots routed through the AM5 chipset often share an IOMMU group with onboard USB, SATA, NVMe, or Ethernet controllers. If `vfio-pci` cannot isolate the card, move the capture card to a **CPU-wired PCIe slot** (check your motherboard manual's PCIe lane diagram) or check BIOS AGESA/ACS options.
- **`IOMMU = Auto`:** Explicitly change `IOMMU` from `Auto` to `Enabled` in AMD CBS / NBIO Common Options and ensure `amd_iommu=on iommu=pt` is in your bootloader config.

---

### `kernel.vfio_pci` — `vfio-pci` Driver Not Loaded

**Doctor error:** `vfio-pci driver is not loaded`

- Load the in-tree module: `sudo modprobe vfio-pci`.
- Verify `/usr/lib/modules-load.d/everlive-vfio.conf` is installed so `vfio`, `vfio_pci`, and `vfio_iommu_type1` load automatically on boot.

---

### `hardware.cards` — Capture Card Not Found

**Doctor error:** `No supported EverLive capture card found in /sys/bus/pci/devices` (or `Cannot scan PCI bus`)

- Check physical PCIe slot seating and run `lspci -nn | grep -iE '1461|8888|1f33'`.
- For USB cards (`gc553g2`), run `lsusb | grep -i 07ca:2553` and verify `uvcvideo` created `/dev/video*` (`everlive-ctl detect --json` lists both PCI and USB cards).
- If `play.sh` reports `EVERLIVE_CARD_PCI=... is not a supported card` or `no matching card was found`, verify the BDF/USB port or unset `EVERLIVE_CARD` / `EVERLIVE_CARD_PCI`.

---

### `hardware.binding` — Card Not Bound to `vfio-pci`

**Doctor error:** `<slug> (<bdf>) is bound to '<driver>' instead of vfio-pci` / Hub notice: `Card detected, not bound → Bind`

- Click **Bind** in the Console Hub, or run:
  ```bash
  sudo /usr/local/libexec/everlive-vfio-bind --card <slug> --bdf <bdf> --bind
  ```
- If `everlive-vfio-bind` exits non-zero: `1` = invalid args/BDF, `2` = card not found in sysfs, `3` = missing IOMMU group/node, `4` = `vfio-pci` bind failed (check `kernel.iommu`), `5` = root privileges required.

---

### `vfio.group_node` — VFIO Group Node Missing or Restrictive Mode

**Doctor error:** `Missing VFIO group node /dev/vfio/<group>` or `/dev/vfio/<group> has restrictive mode` / `IOMMU group <N> is not viable`

- Reload udev rules and re-trigger the device:
  ```bash
  sudo udevadm control --reload-rules && sudo udevadm trigger /sys/bus/pci/devices/<bdf>
  ```
- If `VFIO_GROUP_FLAGS_VIABLE` fails, another non-bridge device in the same IOMMU group is still bound to a host driver. Move the card to an isolated CPU-wired slot or bind all sibling non-bridge devices in that group to `vfio-pci`.

---

### `user.video_group` — Permission Denied (`EACCES`)

**Doctor error:** `User (uid=...) is not in the 'video' group` / `Permission denied` on `/dev/vfio/*` or `/dev/video*`

```bash
sudo usermod -aG video "$USER"
```
Log out and log back in (or reboot) for the group membership to take effect.

---

### `user.memlock` — `RLIMIT_MEMLOCK` / `cap_ipc_lock` Failure (`ENOMEM`)

**Doctor error:** `RLIMIT_MEMLOCK is ... MB and ... lacks cap_ipc_lock` / `VFIO_IOMMU_MAP_DMA failed: Cannot allocate memory`

- Rebuilding binaries locally with `make` strips file capabilities. Re-apply `cap_ipc_lock=+ep`:
  ```bash
  sudo /usr/local/libexec/everlive-setcap /usr/local/bin/gc573_user_streamer
  ```
  (Or run `./play.sh` / `sudo make install`, which applies `everlive-setcap` automatically.)

---

### `install.engines` — Userspace Engine Missing

**Doctor error:** `No EverLive engine binary found in ... or PATH` / Hub notice: `Userspace Engine Missing`

- Install the default engines (`gc573`, `gc570d`, `cam`): `sudo ./install.sh` (or `make && sudo make install`).
- For opt-in **HWS UHD** (`ACASIS VS2583` / `AVMatrix VC12-4K`): `make hwsuhd && sudo make install-hws` (or `sudo ./install.sh --with-hws`).

---

### `deps.ffmpeg` — Missing `ffmpeg` or Recording Write Error

**Doctor error:** `ffmpeg not found in PATH` / `Recording directory '...' is not writable`

- Install `ffmpeg` from your distribution package manager (required for **Record** and the Hub's synthetic encode check).
- If recording fails to write, select a writable directory in **Capture → Recording**.

---

### `deps.pipewire` — Missing `wpctl` or Audio Tap Errors

**Doctor warning:** `wpctl not found in PATH` / `[AUDIO-TAP][WARN] stream error` or `connect failed`

- Install `wireplumber` and `pipewire` and verify your user PipeWire session is running (`wpctl status`).
- Ensure `/usr/share/pipewire/pipewire.conf.d/50-everlive-capture.conf` is installed and restart PipeWire (`systemctl --user restart pipewire wireplumber`) if `EverLive Capture Audio` (`everlive-capture-audio`) is missing.

---

### `video.v4l2loopback` — Optional Loopback Node Absent or Conflicting

**Doctor warning:** `v4l2loopback module / /dev/video10 not present (optional for Hub-only use)`

- Only needed if you use system-wide `/dev/video10` or `/dev/video11` instead of `LD_PRELOAD` or PipeWire Window Capture:
  ```bash
  sudo modprobe v4l2loopback video_nr=10 card_label="EverLive Capture" exclusive_caps=1
  ```
- Under **UEFI Secure Boot**, `v4l2loopback` (DKMS) requires MOK signing. Pass `--no-loopback` to `install.sh` and use `LD_PRELOAD` or PipeWire Window Capture if you want zero DKMS/MOK requirements.

---

### `ipc.runtime_dir` — Private Runtime Directory Error

**Doctor error:** `Runtime dir ... missing or insecure permissions` / `No private 0700 runtime directory available` / `IPC server ... failed`

- EverLive requires `$XDG_RUNTIME_DIR` (or `/run/user/<uid>` / `/tmp/everlive-<uid>`) to be a real, non-symlink directory owned by your UID with mode `0700`. Foreign or permissive (`>0700`) directories abort startup by design.
- Ensure `XDG_RUNTIME_DIR` is set to your user's `0700` runtime directory (e.g. `chmod 700 "$XDG_RUNTIME_DIR"`).
- `everlive-ctl` errors such as `Unknown runtime topic`, `Request too long`, or `Response too large` indicate an invalid `everlive-ctl runtime` argument or oversized JSON-RPC payload; run `everlive-ctl --help` for valid topics.

---

### `ipc.framestore_shm` — Stale or Foreign `/dev/shm/*_v4l2_shm`

**Doctor error:** `SHM /dev/shm/..._v4l2_shm has uid=... mode=...` / `[everlive-framestore] stale shared memory; restart the engine`

- Shared-memory frame stores are created `0600` owned by your UID and reject mismatched ABI versions (`EVERLIVE_FRAMESTORE_VERSION`) or foreign/permissive segments.
- If a capture engine or `everlive_camd` was killed ungracefully (`kill -9`) or upgraded while a segment remained in `/dev/shm`, remove stale segments (as the owning user or root if owned by another user) and restart the engine:
  ```bash
  rm -f /dev/shm/gc573_v4l2_shm /dev/shm/gc570d_v4l2_shm \
        /dev/shm/hwsuhd_v4l2_shm /dev/shm/everlive_cam_v4l2_shm
  ```

---

## Runtime & Application Errors

### Capture Device Busy (`EBUSY` / `.sock.lock`)

**Symptom:** `Device or resource busy`, `already open`, or `already owns` in `streamer.log`.

- Another capture engine or the background systemd service (`everlive.service` / `opengc570d-userd.service`) already holds the card. Stop the background service (`everlive-ctl service stop`) or close the competing instance before retrying.

---

### OBS Shows Black Screen on Startup

- **OBS launch order:** If OBS was opened before EverLive, toggle the V4L2 source visibility (eye icon) or open its **Properties** once EverLive starts so OBS negotiates the stream.
- **HDCP enabled:** If capture stays on the standby card even though the console is on, disable **HDCP** on the console (e.g. PS5: *Settings → System → HDMI → Enable HDCP = Off*).
- **Flatpak / Snap OBS with `LD_PRELOAD`:** Sandboxed Flatpak/Snap builds cannot load host `LD_PRELOAD` libraries. Use native OBS with the Hub **Integrations** launcher, or use `v4l2loopback` (`/dev/video10`) / PipeWire Window Capture instead (see [`docs/OBS.md`](OBS.md)).
- **Cross-user handoff:** When a card is handed off to another user and later resumed, a new frame store instance is created; refresh the OBS video source or restart OBS if it was already open under `LD_PRELOAD`.

---

### V4L2 Applications Hang or Freeze on Startup

**Symptom:** `v4l2-ctl -d /dev/video60 --all` (or OBS, Discord, or a browser camera preview) hangs while `LD_PRELOAD=.../libgc570d-v4l2.so` is active, blocked in `fstat()` → `pthread_mutex_lock`.

**Cause & Fix:** Older builds called interposed libc `fstat`/`mmap`/`close` inside `everlive_framestore` while holding `g_v4l2_lock`. Current builds use raw metadata syscalls, release the lock around blocking `poll()` in `VIDIOC_DQBUF`, and honor `O_NONBLOCK`. Upgrade to the current build and remove any stale `/dev/shm/*_v4l2_shm` segment. Regression test: `make -C tests v4l2-preload`.

---

### HDMI 2.0 Pixel Speckles / Audio Crackle (`>340 MHz` TMDS)

GC573 runs automatic per-lane DFE/RS equalization on the IT6664/IT6805 receivers (`[HDMI] TMDS errors B/G/R` in logs) and caches clean settings in `~/.local/state/everlive/link-eq`. If you are debugging a marginal cable or splitter, override auto-EQ with `EVERLIVE_NO_AUTO_EQ=1` or `EVERLIVE_EQ_INPUT_DFE=0`.

---

### Frame Generation (`LSFG-VK`) Layer or Shader DLL Missing

- **Symptom:** Frame generation stays `off` or `everlive_viewer.py` reports `LSFG-VK layer or Steam DLL missing`.
- **Fix:** Ensure `lsfg-vk` is installed (`sudo ./install.sh --with-framegen`) and Steam's **Lossless Scaling** is switched to the `lsfg-vk` beta branch so `lsfg-vk.dll` exists (bare `Lossless.dll` is rejected). See [`docs/FRAMEGEN.md`](FRAMEGEN.md).

---

## Known Architecture Limitations

1. **Stale `/dev/shm/*_v4l2_shm` after `kill -9` across users:**
   Because `/dev/shm` has the sticky bit set and stores are `0600`, another local user cannot unlink a leftover segment from a `kill -9`'d process. Remove it as the owning user or `sudo rm -f /dev/shm/*_v4l2_shm`.
2. **`LD_PRELOAD` client re-attachment after cross-user handoff:**
   After a cross-user handoff and resume, already-open `LD_PRELOAD` consumers (OBS/Discord) must refresh their video source or restart to attach to the recreated frame store.
3. **Multi-card (`play.sh --all`) isolation:**
   Running multiple cards simultaneously (including identical models) requires per-BDF isolation (`play.sh --all` or `EVERLIVE_CARD_ISOLATE=1`), which assigns per-BDF sockets, `/dev/shm` stores, and PipeWire audio sinks from the card manifests.
