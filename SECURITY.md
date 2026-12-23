# Security Policy

## Supported Versions

| Version / Branch | Supported |
|:---|:---|
| `2.0.x` – `2.2.x` | :white_check_mark: |
| `main` | :white_check_mark: |
| `1.4.x` and older | :x: |
| Legacy (`open_gc573.ko`, archived at tag `legacy-open-gc573-kernel`) | :x: *(Archived & unsupported — removed from active branches, superseded by Userspace VFIO)* |

---

## Security Model & Hardening Scope

EverLive operates **100% in unprivileged userspace (Ring 3)** via the upstream Linux Virtual Function I/O framework (`vfio-pci`):

* **IOMMU Memory Safety:** DMA transfers are strictly governed and bounded by the system's hardware IOMMU (Intel VT-d / AMD-Vi). The hardware capture card cannot access or corrupt arbitrary kernel memory or other processes' memory spaces.
* **Non-Root Execution & Scoped VFIO:** EverLive does not require root privileges or setuid binaries to run. Access is granted per card: only the matched card's `/dev/vfio/<iommu_group>` node is set to `root:video 0660`, and `/dev/vfio/vfio` is restricted by a single container-node udev rule. `cap_ipc_lock=+ep` on the engine binaries provides DMA page pinning; a bounded 1 GiB `memlock` fallback is installed only when `setcap` is unavailable. No global `vfio-pci ids=` or `new_id` binding is used.
* **Privileged Helper & Supply-Chain Hardening:** `pkexec` only invokes root-owned binaries under `/usr/` after strict BDF validation (`everlive-vfio-bind`). Installer fallback downloads and release `PKGBUILD` sources are pinned to exact versions and verified against SHA-256 checksums (fail-closed).
* **Kernel Integrity:** EverLive does not load out-of-tree kernel modules, does not taint the kernel (`sys_init_module`), and is fully compatible with strict UEFI Secure Boot policies.
* **Local IPC Isolation:** Control sockets and the shared-memory frame store live in private `0700` runtime directories owned by the engine UID. Foreign or permissive fallback directories abort startup; lock files are opened `O_NOFOLLOW`; Unix-socket peers are checked with `SO_PEERCRED`; and frame-store objects must be `0600` and owned by the engine UID. Raw diagnostic commands (`reinit`, `action`) require `EVERLIVE_DEBUG_CONTROL=1` in the daemon environment.
* **Scope:** In-scope surfaces include the Ring-3 VFIO capture engines (`tools/opengc573-userd/`, `tools/opengc570d-userd/`, `tools/openhws-userd/`), `libeverlive-core`, privileged helpers (`everlive-vfio-bind`, `everlive-setcap`, `everlive-sleep`), local IPC/SHM, the Console Hub (`tools/everlive/`), and installer/packaging (`install.sh`, `packaging/`). The archived `open_gc573.ko` kernel driver (tag `legacy-open-gc573-kernel`) is out of scope and unsupported.
* **Threat Model & Audit Register:** See [`docs/THREAT_MODEL.md`](docs/THREAT_MODEL.md), the [`2026-11 Audit Register`](docs/audit/2026-11.md), and the [hardening issue register](https://github.com/Everlite/EverLive/issues?q=label%3Aplan%2Fhardening) for trust boundaries, scope, and tracked hardening items.

---

## Reporting a Vulnerability

If you discover a security vulnerability (such as an IOMMU mapping boundary flaw, buffer overflow in the bitstream audio unpacker, or privilege escalation vector), please do not disclose it publicly in an open issue.

Instead, please report it via:
* **GitHub Private Vulnerability Reporting:** [Open a private security advisory](https://github.com/Everlite/EverLive/security/advisories/new) (or navigate to the **Security** tab of the [EverLive repository](https://github.com/Everlite/EverLive/security) and click **Report a vulnerability**).
* Or contact the project maintainer directly through GitHub.

We will review security reports promptly and coordinate a patch and advisory as quickly as possible.
