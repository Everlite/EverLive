# ADR-0005: Optional `v4l2loopback` & Module-Free Virtual Camera Policy

- **Status:** Accepted
- **Date:** 2026-11-27

## Context

EverLive's core value proposition is running PCIe capture cards in Ring 3 via the in-tree `vfio-pci` driver—requiring no out-of-tree kernel modules, no DKMS rebuilds across kernel updates, and no UEFI Secure Boot MOK enrollment.

However, some users want system-wide `/dev/video10` and `/dev/video11` V4L2 nodes for apps that cannot use `LD_PRELOAD` (such as Flatpak/Snap sandboxes), which traditionally relied on the out-of-tree `v4l2loopback` kernel module.

## Decision

Keep the capture core 100% module-free and treat `v4l2loopback` strictly as an opt-in virtual-camera convenience:

- **No Boot-Time Autoload:** EverLive does not install `/etc/modules-load.d/everlive-v4l2loopback.conf` (legacy copies are removed by `install.sh`). `packaging/everlive-v4l2loopback.modprobe.conf` configures `video_nr=10,11 card_label="EverLive Capture,EverLive Capture HDMI 2" exclusive_caps=0` only when `v4l2loopback` is loaded on demand.
- **Opt-Out Installer Flag:** `install.sh` supports `--no-loopback` / `--skip-loopback` to skip `v4l2loopback` package installation and configuration completely, checks for `video_nr=10,11` modprobe conflicts, and warns under Secure Boot that DKMS modules require MOK signing.
- **Module-Free Alternatives:**
  1. `LD_PRELOAD` virtual camera shims (`/dev/video60..65` via `libgc573-v4l2.so`, `libgc570d-v4l2.so`, `libhwsuhd-v4l2.so`, `libeverlive-cam-v4l2.so`) reading directly from the POSIX SHM frame store (`ADR-0001`), with reversible desktop launchers managed by `app_integrations.py` / `install.sh --with-preload`.
  2. Direct Wayland/PipeWire window capture for OBS Studio and sandboxed applications.

## Consequences

- Secure Boot systems and immutable/DKMS-free distributions remain fully supported without kernel modules.
- Any feature that exposes virtual camera output must work with the `LD_PRELOAD` / SHM path and never assume `/dev/video10` or `/dev/video11` exists.
