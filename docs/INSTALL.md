# Installation, Build & IOMMU Setup

## Quick Install

```bash
git clone https://github.com/Everlite/EverLive.git
cd EverLive
sudo ./install.sh
```

### What `install.sh` Configures
- **Dependencies:** SDL2, SDL2_ttf, FFmpeg dev libs, `libcap`, PipeWire/WirePlumber, `xcb-util-cursor`, PySide6, and build tools.
- **Permissions & VFIO:** subsystem-qualified udev rules (`/usr/lib/udev/rules.d/70-everlive.rules`, `70-everlive-gc553.rules`, `99-gc570d-vfio.rules`), per-BDF `vfio-pci` binding through `everlive-vfio-bind` (`driver_override`, no global `ids=`/`new_id`), a single `/dev/vfio/vfio` container rule (`70-everlive-vfio.rules`), per-card `/dev/vfio/<group>` ownership (`root:video 0660`), `cap_ipc_lock=+ep` on every installed engine, and blacklisting of the legacy `open_gc573` module. (HWS UHD cards are opt-in via `--with-hws` / `make install-hws`.) A bounded 1 GiB `memlock` fallback is installed only when `setcap` is unavailable.
- **Binaries & Service:** Builds `libeverlive-core`, `opengc573-userd`, `opengc570d-userd`, and `everlive-cam`, and installs all binaries, units, udev rules, PipeWire sink, and `install-manifest.txt` through `packaging/install.mk` (`make install`). (`tools/openhws-userd` is opt-in via `sudo ./install.sh --with-hws` or `sudo make install-hws`.)
- **Console Hub & Launcher:** installs the current Hub, fonts, icons, and webcam bridge into `/usr/local/lib/everlive`, creates `/usr/local/bin/everlive`, and refreshes the desktop entry. Re-running the installer replaces a copy left behind by an older `make install`, so the menu and terminal always start the current UI.
- **Audio & Video Sinks:** Isolated PipeWire audio sink (`EverLive Capture Audio`), optional `v4l2loopback` nodes (`/dev/video10`, `/dev/video11`), and desktop launcher.

### Installer Options (`sudo ./install.sh --help`)

| Flag | Behavior |
|:---|:---|
| `--dry-run`, `-n` | Run preflight checks and list every path and action that would be touched without modifying the system or building binaries |
| `--non-interactive` | Never prompt; use non-interactive defaults (skip optional `lsfg-vk` and `LD_PRELOAD` launchers unless explicitly requested) |
| `--quiet`, `-q` | Suppress informational output (warnings and errors are still shown) |
| `--verbose`, `-v` | Print detailed diagnostic output during preflight and installation |
| `--no-deps` | Skip distribution package installation and Python venv setup (assumes build/runtime dependencies are already installed) |
| `--prefix=<dir>`, `--prefix <dir>` | Install prefix (default: `/usr/local`; e.g. `--prefix=/usr`). Respects `DESTDIR` for staged installs |
| `--with-hws` | Also build and install the opt-in HWS UHD (`ACASIS VS2583` / `AVMatrix VC12-4K`) engine and udev rules |
| `--with-preload`, `--preload-apps` | Create reversible `<App> (EverLive Camera)` launchers for native Discord, OBS, Chrome, Chromium, Brave, Firefox, and Zoom (interactive runs prompt `[y/N]`) |
| `--no-preload`, `--skip-preload` | Skip `<App> (EverLive Camera)` launchers without prompting |
| `--no-lsfg`, `--no-framegen`, `--skip-framegen` | Skip `lsfg-vk` without prompting |
| `--with-lsfg`, `--with-framegen` | Install optional `lsfg-vk` Vulkan layer without prompting (interactive runs prompt `[y/N]`; non-interactive runs skip unless requested) |
| `--no-loopback`, `--skip-loopback` | Skip `v4l2loopback` (keeps the system free of DKMS/out-of-tree modules; use `LD_PRELOAD` or PipeWire window capture for OBS) |
| `--with-loopback` | Install and configure the optional `v4l2loopback` virtual camera (`/dev/video10`, `/dev/video11`; default) |
| `-h`, `--help` | Show installer usage, flags, and exit codes, then exit |

Exit codes: `0` ok, `1` failed, `2` invalid CLI usage, `3` installation succeeded but a reboot or logout/login is required (only emitted when triggered by user groups, kernel module state, or udev reload).

### Uninstall & Purge (`uninstall.sh`)

To remove EverLive and revert its system configuration (preserving `~/.config/everlive/` and logs unless `--purge` is passed, and preserving any file owned by `pacman`, `dpkg`, or `rpm`):

```bash
sudo ./uninstall.sh            # remove installed system files via install-manifest.txt
sudo ./uninstall.sh --purge    # also remove user config, logs, state, and cache
```

| Flag | Behavior |
|:---|:---|
| `--prefix=<dir>`, `--prefix <dir>` | Uninstall from the given prefix (default: `/usr/local`; respects `DESTDIR`) |
| `--purge` | Also remove `~/.config/everlive`, `~/.config/everlive-experimental`, `~/.local/state/everlive`, `~/.cache/everlive`, and `~/.local/share/everlive` (plus matching `$XDG_*` dirs) |
| `--non-interactive` | Run without interactive prompts |
| `-h`, `--help` | Show uninstaller help and exit |

### Service Hardening

The installed user units (`everlive.service` and `opengc570d-userd.service`)
intentionally leave `NoNewPrivileges=`, seccomp filters
(`RestrictAddressFamilies=`, `SystemCallArchitectures=`, `SystemCallFilter=`,
`LockPersonality=`), `RestrictSUIDSGID=`, and filesystem namespace options
(`ProtectSystem=`, `ProtectHome=`, `PrivateTmp=`) **off**.

In an unprivileged `systemd --user` manager, the kernel requires
`PR_SET_NO_NEW_PRIVS=1` to install seccomp or SUID restrictions, which strips
file capabilities (`cap_ipc_lock=+ep`) on `execve()`, and user namespaces drop
host `CAP_IPC_LOCK`. Because the VFIO engines rely on `cap_ipc_lock=+ep` for
DMA page pinning and a per-user `LimitMEMLOCK=` drop-in cannot raise the user
manager's hard limit, enabling those options causes `VFIO_IOMMU_MAP_DMA` to
fail with `ENOMEM`. Revisit this only together with a different memlock strategy
(for example a system service with `AmbientCapabilities=`).

---

## Building, Testing & Packaging

```bash
make -j"$(nproc)"                                       # core + GC573 + GC570D + VK pacer + cam
make hwsuhd                                             # optional: HWS UHD (ACASIS VS2583 / VC12-4K) engine
make test                                               # build all + run C unit-test suites (tests/Makefile) & Python Hub tests
python3 -m unittest discover -s tools/everlive/tests -v # Python Console Hub & GC553G2 unit tests
make asan                                               # AddressSanitizer + UBSan build & test
sudo make install                                       # optional system-wide install (PREFIX=/usr/local)
sudo make install-hws                                   # optional: install opt-in HWS UHD engine & udev rules
sudo make install-gc553                                 # optional: install GC553G2 USB/HID udev rules only
make test-install                                       # staged install/uninstall parity & manifest tests
```

`./build.sh` wraps the top-level `make`. Arch Linux `PKGBUILD` files (`everlive` and `everlive-git`) live in [`packaging/arch/`](../packaging/arch/).

### Updating Pinned Release Checksums

Whenever bumping a pinned version, always update the version and its SHA-256 checksum together:

- **Optional `lsfg-vk` fallback in `install.sh`:** update `LSFG_VK_VERSION` and `LSFG_VK_SHA256` together after verifying the archive checksum:
  ```bash
  curl --proto '=https' --tlsv1.2 --fail --location -fsSL "https://builds.lsfg-vk.dev/lsfg-vk-<VERSION>.tar.xz" | sha256sum
  ```
- **Arch release package (`packaging/arch/everlive/PKGBUILD`):** bump `pkgver`, push/tag `v<pkgver>`, and regenerate `packaging/arch/everlive/SHA256SUMS` + `sha256sums` together:
  ```bash
  ./packaging/arch/everlive/update-checksums.sh
  ```

---

## IOMMU & PCIe Group Setup

PCIe VFIO engines require hardware IOMMU enabled in both UEFI/BIOS and the Linux kernel.

### UEFI Secure Boot Compatibility

EverLive's core PCIe VFIO engines and USB UVC support run entirely in userspace using the kernel's in-tree `vfio-pci` and `uvcvideo` drivers—**zero** out-of-tree kernel modules are built or loaded (`sys_init_module` is never required), so EverLive works with **UEFI Secure Boot enabled** without MOK enrollment.

Only the optional `v4l2loopback` virtual camera uses a DKMS kernel module, which requires MOK signing when Secure Boot is enabled. To stay 100% DKMS/MOK-free, install with `sudo ./install.sh --no-loopback` and use `LD_PRELOAD` virtual cameras or PipeWire Window Capture for OBS (see [`docs/OBS.md`](OBS.md)).

### 1. Enable IOMMU in UEFI/BIOS
- **Intel:** Enable **VT-d**.
- **AMD:** Enable **AMD-Vi** / **IOMMU** (and **SVM** if needed on your board).

### 2. Enable IOMMU on the Kernel Command Line
Add to `GRUB_CMDLINE_LINUX_DEFAULT` in `/etc/default/grub` (or your bootloader's kernel parameters):
- **Intel:** `intel_iommu=on iommu=pt`
- **AMD:** `amd_iommu=on iommu=pt`

Update GRUB and reboot:

```bash
# Ubuntu / Debian / Mint
sudo update-grub && sudo reboot

# Arch / Fedora / CachyOS
sudo grub-mkconfig -o /boot/grub/grub.cfg && sudo reboot
```

### 3. Verify IOMMU Grouping

```bash
for d in /sys/kernel/iommu_groups/*/devices/*; do
    echo -n "Group $(basename $(dirname $(dirname "$d"))): "
    lspci -nns "$(basename "$d")"
done | grep -i -E '1461:|8888:85|1f33:8581'
```

- **Clean isolation:** The capture card is alone in its IOMMU group (aside from its PCIe root port/bridge).
- **Shared group:** All non-bridge devices in the same IOMMU group must be bound to `vfio-pci` (or not held by incompatible host drivers).

### AMD AM5 Motherboard Notes (B650 / X670 / B850 / X870)

AM5 boards have a few common PCIe/IOMMU pitfalls:
1. **Chipset slots vs. CPU-wired slots:** Secondary PCIe x4/x1 slots routed through the AM5 Promontory21 chipset often share a single IOMMU group with onboard USB/SATA/NVMe/Ethernet controllers. If `vfio-pci` fails or refuses to bind because other chipset devices are in the same group, **move the capture card to a CPU-wired PCIe slot** (check your motherboard manual's block diagram) or verify your BIOS **AGESA / ACS** settings.
2. **IOMMU set to `Auto` in BIOS:** Some AM5 BIOSes expose `IOMMU` as `Auto` (leaving it partially disabled or without full PCIe passthrough). Explicitly set `IOMMU = Enabled` in AMD CBS / NBIO Common Options, and pass `amd_iommu=on iommu=pt` on the kernel command line.
3. **Resets & probe error `-22`:** If the card blinks red and `dmesg | grep -i -E 'vfio|iommu'` shows `probe with driver vfio-pci failed with error -22`, check whether the card actually has an IOMMU group (`/sys/kernel/iommu_groups/`) and whether it is sharing a group with active host devices. See [`docs/TROUBLESHOOTING.md`](TROUBLESHOOTING.md#iommu--vfio-error--22).

---

## Supported Distributions, Prerequisites & Installer vs. Package

### Per-Distro Prerequisites

`sudo ./install.sh` installs missing dependencies automatically (unless `--no-deps` is passed). For manual builds (`make`) or `--no-deps` installs:

- **Arch Linux / CachyOS / Manjaro (`pacman`):**
  ```bash
  sudo pacman -S --needed base-devel sdl2 sdl2_ttf ffmpeg pipewire wireplumber libcap xcb-util-cursor pyside6
  ```
  *(Optional: `v4l2loopback-dkms` for system-wide virtual camera, `lsfg-vk` for frame generation.)*
- **Ubuntu 24.04 LTS / Debian 13 (`apt`):**
  ```bash
  sudo apt-get update && sudo apt-get install -y build-essential pkg-config libsdl2-dev libsdl2-ttf-dev libavcodec-dev libswresample-dev libswscale-dev libavutil-dev libpipewire-0.3-dev libcap2-bin wireplumber libxcb-cursor0 python3-pip python3-venv
  ```
  *(Optional: `v4l2loopback-dkms`; `install.sh` sets up a Python venv for `PySide6` when system `PySide6` is absent.)*
- **Fedora (`dnf`):**
  ```bash
  sudo dnf install -y gcc make pkgconf-pkg-config SDL2-devel SDL2_ttf-devel ffmpeg-devel pipewire-devel libcap wireplumber xcb-util-cursor python3-pyside6
  ```
  *(Optional: `v4l2loopback` from RPM Fusion.)*

### Tested Distributions (CI Container Matrix)
- **Arch Linux / CachyOS / Manjaro** (`base-devel`)
- **Ubuntu 24.04 LTS / Debian 13** (`apt`)
- **Fedora (latest)** (`dnf`)

### Installer (`install.sh`) vs. Distribution Package (`make install` / AUR)
- **Use a distro package** (e.g. AUR `everlive` / `everlive-git`, or `make install DESTDIR="$pkgdir" PREFIX=/usr`) when your distro manages upgrades, file ownership, and `/usr/lib/` udev/modprobe/systemd assets.
- **Use `sudo ./install.sh`** when installing directly from a git checkout: it installs into `/usr/local`, handles host dependency checks, configures optional `v4l2loopback` / `lsfg-vk` / `LD_PRELOAD` launchers, applies `cap_ipc_lock=+ep`, and triggers `udevadm` + `usermod -aG video,audio`. For staged or CI container builds, pass `--non-interactive --no-deps --prefix=/usr` with `DESTDIR=...`.

### Migrating from the Legacy `open_gc573` Kernel Module
The out-of-tree `open_gc573.ko` kernel module is **unsupported** (no kernel 6.x compatibility or security support) and has been archived at the `legacy-open-gc573-kernel` Git tag. To migrate an existing host to Userspace VFIO:

```bash
sudo modprobe -r open_gc573 || true
sudo ./install.sh
```

`install.sh` blacklists `open_gc573`, sets up scoped `vfio-pci` binding via `everlive-vfio-bind`, and configures the Ring-3 capture engine.
