# ADR-0003: Local IPC & Cross-User Handoff Authentication

- **Status:** Accepted
- **Date:** 2026-11-27

## Context

EverLive exposes two local Unix-domain IPC surfaces:
1. **Control JSON-RPC sockets** (`everlive.sock`, multi-card `everlive-<model>-<pci>.sock`, and legacy GC570D `control.sock`) used by `everlive-ctl`, the Console Hub, and `everlive-service.sh`.
2. **Cross-user card handoff sockets** (`\0everlive-handoff-<card_id>`) used by `everlive_userd` / `gc573_user_streamer` to transfer open VFIO device ownership between user sessions without triggering a PCIe Function-Level Reset (FLR).

Without strict directory, file, and peer checks, another local user on a multi-user host could pre-create `/tmp` sockets or symlinks, hijack control commands, or request a card handoff they are not authorized to open.

## Decision

Enforce fail-closed local IPC authentication in `tools/libeverlive-core/everlive_ipc.c`, `everlive_ipc_server.c`, and `everlive_handoff.c`:

- **Private Runtime Directories:** Socket directory resolution follows `$XDG_RUNTIME_DIR` -> `/run/user/<euid>` -> `/tmp/everlive-<euid>`. Every existing directory is verified via `lstat()` + `open(O_RDONLY | O_DIRECTORY | O_NOFOLLOW | O_CLOEXEC)` + `fstat()` device/inode match to be a real non-symlink directory with mode `0700` owned by `geteuid()`. Foreign or permissive directories abort startup. Missing fallback directories are created under `umask(077)`. Lock files are opened with `O_NOFOLLOW`.
- **Control Socket Peer Auth:** `everlive_ipc_server` checks `SO_PEERCRED` (`everlive_ipc_peer_identity()`) on every accepted connection and rejects any peer where `peer_uid != geteuid()`.
- **Debug Command Gate:** Raw diagnostic IPC commands (`reinit`, `action`) are disabled by default and require `EVERLIVE_DEBUG_CONTROL=1` in the daemon environment (`everlive_ipc_debug_control_enabled()`).
- **Cross-User Handoff Auth:** `everlive_handoff` authenticates peers using `SO_PEERCRED` and `SO_PEERGROUPS`, permitting handoff only when the requester is the same UID, `root`, or a member of the VFIO device node's owning group (`video`, matching who could open `/dev/vfio/<iommu_group>` directly).

## Consequences

- Control sockets cannot be accessed across UID boundaries, even on shared hosts.
- Multi-user handoff works only for users explicitly authorized on the VFIO group node (e.g., members of `video`), preserving VFIO access control boundaries.
- Changing socket path resolution or peer-credential rules requires updating `test_ipc`, `test_ipc_server`, and `test_handoff`.
