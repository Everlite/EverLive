# ADR-0004: DMA Memory Locking (`cap_ipc_lock` & Bounded Fallback)

- **Status:** Accepted
- **Date:** 2026-11-27

## Context

Userspace VFIO capture engines map scatter-gather DMA ring buffers via `VFIO_IOMMU_MAP_DMA`, which pins host pages in RAM. The default Linux `RLIMIT_MEMLOCK` (often 64 KiB) is too small for 1080p/1440p/4K multi-slot DMA rings, causing DMA mapping to fail with `ENOMEM`.

Historically, some setups used `LimitMEMLOCK=infinity` or `memlock unlimited` in `/etc/security/limits.d/`, which allows any process in the user session or `@video` group to pin all physical RAM and DoS the host.

## Decision

Forbid unlimited `memlock` and use capability-scoped DMA pinning with a bounded fallback:

- **Primary Mechanism (`cap_ipc_lock=+ep`):** `packaging/libexec/everlive-setcap` (invoked by `make install` and `install.sh`) grants `cap_ipc_lock=+ep` directly to the installed capture engine binaries (`gc573_user_streamer`, `gc573_user_probe`, `gc573_user_diag`, `opengc570d-userd`, `hws_user_streamer`, `hws_user_probe`).
- **Bounded Fallback:** Only when `setcap` is unavailable (e.g., filesystems or environments without extended capability support) does installation deploy `/etc/security/limits.d/99-everlive-memlock.conf` (`packaging/99-everlive-memlock-fallback.conf`, capping `@video` at `1048576` KiB / 1 GiB) and user-unit drop-ins (`packaging/10-memlock-fallback.conf`, `LimitMEMLOCK=1G`).
- **No Unlimited Memlock:** `LimitMEMLOCK=infinity` and `memlock unlimited` are prohibited across all packaging, units, and scripts (enforced by CI in `.github/workflows/ci.yml` and `tools/everlive/tests/test_systemd_units.py`).
- **Systemd User-Unit Tradeoff:** `everlive.service` and `opengc570d-userd.service` intentionally leave `NoNewPrivileges=`, seccomp directives (`RestrictAddressFamilies=`, `SystemCallArchitectures=`, `SystemCallFilter=`, `LockPersonality=`), `RestrictSUIDSGID=`, and user/filesystem namespaces (`ProtectSystem=`, `ProtectHome=`, `PrivateTmp=`) off because the kernel requires `PR_SET_NO_NEW_PRIVS=1` for unprivileged seccomp/SUID restrictions, which suppresses `cap_ipc_lock=+ep` on `execve()`, and a user manager cannot raise hard `RLIMIT_MEMLOCK`.

## Consequences

- Unprivileged desktop apps in the user session do not inherit elevated memlock limits on capability-enabled systems.
- Revisiting `NoNewPrivileges=yes` or `PrivateTmp=yes` on the background service requires moving from a user unit with file capabilities to a different memlock architecture (for example, a system service with `AmbientCapabilities=CAP_IPC_LOCK`).
