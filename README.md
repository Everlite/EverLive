# EverLive — Linux Console Gaming Suite & Userspace Driver

[![Version](https://img.shields.io/badge/version-v2.2.1-blue.svg)](https://github.com/Everlite/EverLive/releases)
[![Status](https://img.shields.io/badge/GC573-verified%20(1440p120%20%2B%204K60)-brightgreen.svg)](docs/CARDS.md)
[![Driver](https://img.shields.io/badge/driver-Userspace%20VFIO%20(Blob--Free)-2e7d32.svg)](docs/ARCHITECTURE.md)
[![Kernel Modules](https://img.shields.io/badge/DKMS-None%20Required-success.svg)](docs/INSTALL.md)
[![Hardware Fund](https://img.shields.io/badge/Hardware%20Fund-GitHub%20Sponsors-ea4aaa.svg?logo=github)](https://github.com/sponsors/Everlite)
[![Discord](https://img.shields.io/badge/Discord-Join%20Community-5865F2?logo=discord&logoColor=white)](https://discord.com/invite/D2XFhkPMmc)
[![License](https://img.shields.io/badge/license-GPL--2.0--only-blue.svg)](#legal-and-licensing)
[![AI Assisted](https://img.shields.io/badge/transparency-heavily%20AI%20assisted-ff69b4.svg)](#transparency--ai-assistance)

**EverLive** is an open-source Linux console gaming suite and userspace capture driver (Wayland & X11). PCIe capture cards run in Ring 3 via the in-tree Linux `vfio-pci` subsystem (no out-of-tree kernel modules or DKMS required), while supported USB cards use standard `uvcvideo` plus USB/HID controls.

> **Experimental Branch (`exp/rust`):** This branch hosts the incremental **Rust single-language workspace** in [`rust/`](rust/) (on top of the `exp/native-framegen` baseline). See [`rust/STATUS.md`](rust/STATUS.md) for what is complete, live-verified (`727/727` Cargo tests, GC573 + `everlive-hub` + Native FrameGen + OSD/QuickNav), and still in progress (`GC570D` engine slices and `HWS UHD` hardware tests).
>
> Quick Cargo build & run:
> ```bash
> cd rust && cargo test --workspace && cargo build --release
> ./target/release/everlive-hub                 # Rust Hub GUI (XWayland/X11 embedding)
> ./target/release/gc573_user_streamer          # Standalone GC573 Rust streamer
> ```

> **Quick Navigation:** [Quickstart](#quickstart) · [Supported Hardware](#supported-hardware) · [QA Matrix](docs/QA-MATRIX.md) · [Install & IOMMU](docs/INSTALL.md) · [Controls & Hotkeys](docs/CONTROLS.md) · [OBS & Webcam](docs/OBS.md) · [Frame Gen (LSFG-VK)](docs/FRAMEGEN.md) · [Architecture](docs/ARCHITECTURE.md) · [Troubleshooting](docs/TROUBLESHOOTING.md)

![EverLive v2 Console Hub — GC573 1440p with LSFG-VK 4x Frame Generation, Telemetry Deck, and Performance OSD](docs/everlive_v2_hub_preview.png)
*EverLive v2 Console Hub running GC573 (`2560×1440p` with HDR→SDR tonemapping, `LSFG-VK 4×` 30p dedup → `120 FPS`, live Telemetry Deck, and on-screen OSD).*

---

## Quickstart

VFIO capture requires IOMMU (`Intel VT-d` or `AMD-Vi / IOMMU`) enabled in UEFI/BIOS and on the kernel command line. See [`docs/INSTALL.md`](docs/INSTALL.md#iommu--pcie-group-setup) if the card is not detected.

```bash
git clone https://github.com/Everlite/EverLive.git
cd EverLive
sudo ./install.sh
```

Launch the Console Hub (or start **EverLive** from your desktop application menu):

```bash
everlive           # installed Console Hub
./play.sh          # run directly from this checkout
./play.sh --tray   # start minimized in system tray
./play.sh --all    # run all installed PCIe cards simultaneously
```

Update the installed Hub (`install.sh` replaces the system-wide copy) or install strictly module-free without `v4l2loopback`:

```bash
git pull && sudo ./install.sh   # refresh the system-wide Hub and engines
./play.sh                       # or run directly from this checkout
sudo ./install.sh --no-loopback --with-preload
```

---

## Supported Hardware

| Card | Interface / ID | Engine | Status | Verified By |
|:---|:---|:---|:---|:---|
| **AVerMedia Live Gamer 4K (GC573)** | PCIe `1461:0054` (`1461:5730`) | VFIO (`opengc573-userd`) | **Stable** | Maintainer (PS5, 1440p120 & 4K60 SDR/HDR) |
| **AVerMedia Live Gamer DUO (GC570D)** | PCIe `1461:0054` (`1461:5700`) | VFIO (`opengc570d-userd`) | **Stable** | Contributor (`@PolygonPrincess`, PR #52) |
| **HWS UHD (ACASIS VS2583 / AVMatrix VC12-4K)** | PCIe `8888:8581` / `1f33:8581` (`0007`) | VFIO (`openhws-userd`) | **Beta** | Contributor (`@Scyllinice`, PR #70) |
| **AVerMedia Live Gamer ULTRA 2.1 (GC553G2)** | USB `07ca:2553` | USB/UVC (`gc553g2_control.py`) | **Experimental** | Protocol tested (`@accola88`); Hub UI pending |

### Features per Card

| Feature | GC573 | GC570D (DUO) | HWS UHD | GC553G2 |
|:---|:---:|:---:|:---:|:---:|
| **Max Capture** | 4K60 / 1440p120 *(pass-through)* | Dual 1080p60 | 4K60 verified *(up to 1080p240 in code)* | 4K144 / 1440p120 / 1080p240 *(protocol tested)* |
| **HDR → SDR Tonemapping** | Yes (Hable) | Yes (HDMI 1 LUT) | No | Hardware AT toggle *(protocol tested)* |
| **Audio** | LPCM 2.0/5.1/7.1, AC-3/DTS | Stereo LPCM (dual) | Stereo LPCM | USB Audio / PipeWire |
| **Virtual Camera (`v4l2loopback` / `LD_PRELOAD`)** | Yes (`/dev/video10`, `/dev/video63`) | Yes (`/dev/video10-11`, `/dev/video60-61` *(in validation)*) | Yes (`/dev/video10`, `/dev/video64`) | Native `/dev/videoX` (`uvcvideo`) |
| **Custom EDID** | Yes (with SAD unification) | Internal / Downstream policy | No | Yes (`merge` / `copy` / `internal`) |
| **RGB LED Control** | Yes | Yes | No | Yes (HID LampArray) |
| **Frame Generation (LSFG-VK)** | Yes (2×/3×/4×) | No | No | No |
| **Multiview & Multi-Card (`--all`)** | Yes | Yes | Yes | No |

Details and per-card notes: [`docs/CARDS.md`](docs/CARDS.md). Hardware verification results and T2 report template: [`docs/QA-MATRIX.md`](docs/QA-MATRIX.md) · [`docs/T2-VERIFICATION.md`](docs/T2-VERIFICATION.md).

---

## Documentation

| Guide | Contents |
|:---|:---|
| [`docs/INSTALL.md`](docs/INSTALL.md) | Installer options, module-free setup, build/test commands, Arch packaging, IOMMU & AM5 setup, uninstall |
| [`docs/CARDS.md`](docs/CARDS.md) | Per-card capabilities, verification status, custom EDID rules, multi-card & `play.sh --all` |
| [`docs/QA-MATRIX.md`](docs/QA-MATRIX.md) | Hardware-in-the-loop QA harness, community verification matrix, report & log bundle |
| [`docs/T2-VERIFICATION.md`](docs/T2-VERIFICATION.md) | T2 community hardware verification template: exact commands, expected output, and report/log submission |
| [`docs/CONTROLS.md`](docs/CONTROLS.md) | Hub & engine hotkeys, Quick Navigation bar, Performance Stats HUD |
| [`docs/OBS.md`](docs/OBS.md) | 4 OBS capture workflows, `LD_PRELOAD` shims, PipeWire audio tap, Webcam Picture-in-Picture |
| [`docs/FRAMEGEN.md`](docs/FRAMEGEN.md) | Optional LSFG-VK frame generation (2×/3×/4×), 30 FPS dedup, known throughput limits |
| [`docs/ARCHITECTURE.md`](docs/ARCHITECTURE.md) | Userspace VFIO design, architecture diagram, `libeverlive-core`, handoff, S3 suspend/resume |
| [`docs/adr/`](docs/adr/README.md) | Architecture Decision Records (frame-store ABI, card manifests, IPC auth, memlock, loopback) |
| [`docs/TROUBLESHOOTING.md`](docs/TROUBLESHOOTING.md) | Known limitations, AM5/IOMMU error `-22`, stale `/dev/shm` cleanup, HDMI 2.0 auto-EQ |
| [`docs/HARDWARE_IMPLEMENTATION_GUIDE.md`](docs/HARDWARE_IMPLEMENTATION_GUIDE.md) | Authoritative contributor guide for adding capture cards (manifests, `libeverlive-core`, VFIO, IPC, HIL QA, security) |
| [`docs/ADDING_A_NEW_CARD.md`](docs/ADDING_A_NEW_CARD.md) | Supplemental reverse-engineering notes for new capture card engines |
| [`docs/RELEASE.md`](docs/RELEASE.md) | Release checklist, T1/T2 QA gates, signed tags, and post-release updates |
| [`docs/SECURITY_CHECKLIST.md`](docs/SECURITY_CHECKLIST.md) | PR security review checklist for privileged scripts, IPC, SHM, preload shims, and parsers |
| [`docs/DEPRECATION.md`](docs/DEPRECATION.md) | Deprecation policy (one minor release with warnings) and active deprecations |
| [`CHANGELOG.md`](CHANGELOG.md) | Release history and recent changes |
| [`SECURITY.md`](SECURITY.md) · [`docs/THREAT_MODEL.md`](docs/THREAT_MODEL.md) · [`docs/audit/2026-11.md`](docs/audit/2026-11.md) | Security policy, threat model, and 2026-11 audit register |

---

## Security & 2026-11 Audit Response

In November 2026, EverLive underwent a security and reliability review. Every itemised finding is tracked publicly in [`docs/audit/2026-11.md`](docs/audit/2026-11.md):

- **Confirmed:** Critical and high-severity VFIO permission/memlock gaps, unpinned installer/`PKGBUILD` supply-chain downloads, display-audio shell execution, tracked binary-patching scripts, framestore seqlock and VFIO teardown bugs, Hub `QImage`/signal lifetime issues, and display-engine `poll`/V4L2 bugs—plus two maintainer-identified trust boundaries (checkout-relative `pkexec` helpers and over-broad VFIO `uaccess` udev rules) and CI/architecture/packaging/UX/docs debt.
- **Fixed and when:** All `P0` security and `P1` critical/high reliability fixes plus core sanitizer instrumentation shipped in **`v2.0.2`** (2026-11-27); `everlive-ctl doctor`, suspend/resume parity, static analysis (`make lint`), fuzzing, and the QA HIL harness shipped in **`v2.0.3`** (2026-12-01); shared `libeverlive-core` extraction, unified `everlive-vfio-bind`, per-card handoff, ELF/ABI hardening, and card manifests shipped in **`v2.1.0`** (2026-12-09); packaging, capability UI, accessibility, shortcuts, async Hub, OBS Integrations, and performance budgets are merged on **`dev`** (targeting `2.2.0`/`2.3.0`).
- **Stale or corrected:** The `iommu_group=0` VFIO claim was stale (`Closed`); the report's claim of bundled `CONTRIBUTING.md`/`HARDWARE_IMPLEMENTATION_GUIDE.md` was inaccurate (tracked under `#139`); display-audio shell injection ran as the invoking user (not root) and VFIO `0666` remained IOMMU-bounded (both still fixed as `Critical` in `v2.0.2`); and the "183 refs / 9 files" count was overstated. Unitemised counts from the headline "111 findings" are superseded by the register.
- **Reporting new issues:** Report security vulnerabilities privately via [`SECURITY.md`](SECURITY.md) / [GitHub Private Vulnerability Reporting](https://github.com/Everlite/EverLive/security/advisories/new). Report bugs via [GitHub Issues](https://github.com/Everlite/EverLive/issues) with `everlive-ctl doctor` output.

---

## Video Demonstration (PS5 1440p @ 120 FPS)

Launching from the desktop menu into the PS5 dashboard and *The Finals* at **1440p @ 120 FPS** *(compressed for GitHub's 10 MB embed limit; full-bitrate clip in [Releases](https://github.com/Everlite/EverLive/releases))*:

https://github.com/user-attachments/assets/19932c79-5364-4f16-81cf-0187f741129c

---

## Contributing & Hardware Fund

Contributions, register dumps, and new card ports are welcome — see [`CONTRIBUTING.md`](CONTRIBUTING.md), [`docs/HARDWARE_IMPLEMENTATION_GUIDE.md`](docs/HARDWARE_IMPLEMENTATION_GUIDE.md), [`docs/ADDING_A_NEW_CARD.md`](docs/ADDING_A_NEW_CARD.md), and the [Discord community](https://discord.com/invite/D2XFhkPMmc).

To verify a capture card on your hardware, follow the [T2 Hardware Verification template](docs/T2-VERIFICATION.md) or submit a [T2 Verification issue](.github/ISSUE_TEMPLATE/t2-verification.yml) with `qa-output/qa-report.json` and `qa-output/logs/`. Accepted reports are recorded in [`docs/QA-MATRIX.md`](docs/QA-MATRIX.md) and credited in [`CHANGELOG.md`](CHANGELOG.md); tracked security and reliability items live in the [Hardening & Audit Register (`plan/hardening`)](https://github.com/Everlite/EverLive/issues?q=label%3Aplan%2Fhardening).

**EverLive** is an independent, non-commercial open-source project. All [GitHub Sponsors](https://github.com/sponsors/Everlite) funds are used exclusively to acquire second-hand capture cards for clean-room Linux driver development (current targets: **AVerMedia GC575** and **Elgato 4K60 Pro / Cam Link Pro**).

---

## Legal and Licensing

| Component | Path | License | Notes |
|:---|:---|:---:|:---|
| **GC573 Engine & VK Pacer** | `tools/opengc573-userd/` | **GPL-2.0-only** | Userspace VFIO driver & `VK_LAYER_EVERLIVE_pacer` |
| **Shared Core Library** | `tools/libeverlive-core/` | **GPL-2.0-only** | Card registry, `everlive_framestore`, preload engine, handoff, `everlive-ctl` |
| **GC570D (DUO) Engine** | `tools/opengc570d-userd/` | **GPL-2.0-only** | Derived from [`neoyagami/OpenGC570D`](https://github.com/neoyagami/OpenGC570D) |
| **HWS UHD Engine** | `tools/openhws-userd/` | **GPL-2.0-only** | Userspace VFIO engine for ACASIS VS2583 / AVMatrix VC12-4K |
| **GC553G2 USB/UVC Control** | `tools/everlive/gc553g2_control.py` | **GPL-2.0-only** | Adapted from [`accola88/GC553G2-Linux-Utility`](https://github.com/accola88/GC553G2-Linux-Utility) (MIT) |
| **Console Hub & Scripts** | `tools/everlive/`, `play.sh`, `install.sh` | **GPL-2.0-only** | Python/Qt Hub and launcher scripts |
| **Bundled Fonts** | `tools/everlive/fonts/` | **CC BY 4.0 / SIL OFL 1.1 / Apache 2.0** | Font Awesome Free 6 & Noto Sans |
| **Legacy Kernel Module** | Git tag `legacy-open-gc573-kernel` | **GPL-2.0-only** | **Archived & unsupported** historical reference (removed from `dev`/`main`, superseded by Userspace VFIO; kernel 6.x may break, no security support) |

*All product names and trademarks belong to their respective owners and are used strictly for compatibility identification. This project is not affiliated with or endorsed by AVerMedia Technologies, Inc., Sony, ACASIS, or AVMatrix. Register configuration and EDID operations are performed at your own risk.*

---

## Acknowledgements

- **[@PolygonPrincess](https://github.com/PolygonPrincess)**: Live Gamer DUO (`GC570D`) userspace VFIO port (PR #52), `libeverlive-core` & unified control plane (PR #61, PR #63), reusable V4L2 preload engine, S3 suspend/resume, background service & app shortcuts (PR #64, PR #67), Quick Navigation / Hub OSD polish (PR #72, PR #73).
- **[@Scyllinice](https://github.com/Scyllinice)**: HWS UHD (`ACASIS VS2583 / AVMatrix VC12-4K`) userspace VFIO engine & multi-card Hub selector (PR #70), HDMI 2.0 dynamic auto-EQ (PR #57), cross-user handoff (PR #65), Arch Linux packaging (PR #58), fast DDR startup & logging (PR #60), viewer lifecycle fix (PR #59).
- **[@accola88](https://github.com/accola88)**: GC553G2 USB/UVC AT protocol, high-FPS descriptors, and HID LampArray RGB ([Discussion #68](https://github.com/Everlite/EverLive/discussions/68)).
- **[@neoyagami](https://github.com/neoyagami)**: [OpenGC570D](https://github.com/neoyagami/OpenGC570D) dual-input audio and splitter reverse-engineering.
- **[@haxman](https://github.com/haxman)**: RetroTINK 4K Pro modelines, 240p/480i/576i, and high-refresh verification.
- **[@ostrich](https://github.com/ostrich)**, **[@lou-perret](https://github.com/lou-perret)**, **[@derrod](https://github.com/derrod)**: Foundational Artix-7 register reverse-engineering, early capture/DMA breakthroughs (PR #7, PR #8), and `CAP_IPC_LOCK` instant 4K capture (PR #53).

### Transparency & AI Assistance

This project is heavily AI-assisted: the maintainer (Everlite) directs architecture, tests on physical hardware, analyzes hardware behavior, and validates performance, while implementation, refactoring, and debugging are iterated with AI coding agents.
