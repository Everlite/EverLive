# PR Security Review Checklist

Use this checklist whenever a pull request touches one of EverLive's six security-sensitive surfaces (see [`docs/THREAT_MODEL.md`](THREAT_MODEL.md) and [`CONTRIBUTING.md`](../CONTRIBUTING.md#core-security-invariants)). Reviewers from [`CODEOWNERS`](../.github/CODEOWNERS) verify these invariants before merge.

---

## 1. Privileged Scripts & System Rules

Applies to: `packaging/libexec/*`, `install.sh`, `install-experimental.sh`, `uninstall.sh`, `*-vfio-bind.sh`, `*-sleep.sh`, udev rules, systemd units, `limits.d`, and `pkexec` / `sudo` callers in `tools/everlive/`.

- [ ] **Trusted helper paths:** `pkexec` / `sudo` only invoke root-owned, non-symlink, non-group/world-writable binaries under `/usr/` (`_trusted_helper()` in `everlive_viewer.py`); relative checkout paths are never elevated.
- [ ] **Scoped VFIO binding:** Binding uses `driver_override` per validated BDF—never `vfio-pci/new_id` or global `options vfio-pci ids=`.
- [ ] **Least-privilege device nodes:** Only the matched card's `/dev/vfio/<iommu_group>` node is set to `root:video 0660` (with `setfacl -b`); no `0666` permissions and no `TAG+="uaccess"` on `/dev/vfio/*`.
- [ ] **Bounded memlock:** Uses `cap_ipc_lock=+ep` via `everlive-setcap`, or the bounded 1 GiB fallback (`ADR-0004`); never `LimitMEMLOCK=infinity` or `memlock unlimited`.
- [ ] **Shell safety:** Scripts use `set -eu` / `set -euo pipefail`, quote all expansions, and pass `make lint-shell` (`shellcheck -x -S warning`), `test_privileged_helpers.py`, and `test_systemd_units.py`.

---

## 2. Installer Downloads & Supply Chain

Applies to: `install.sh`, `packaging/arch/*/PKGBUILD`, `packaging/arch/*/SHA256SUMS`, `update-checksums.sh`, `.github/workflows/*`, and `.github/dependabot.yml`.

- [ ] **Pinned versions & SHA-256:** Every downloaded archive (`lsfg-vk` fallback, CI tools, release `PKGBUILD` sources) is pinned to an exact version and verified against a SHA-256 checksum (fail-closed; never `SKIP` on release `PKGBUILD`s).
- [ ] **Transport & staging:** Downloads use TLS 1.2+ (`curl --proto '=https' --tlsv1.2 --fail --location`) into a private `0700` temp directory; archive member paths are inspected (`tar -tJf` / `tar -tf`) before extraction.
- [ ] **CI workflow hardening:** GitHub Actions use full commit SHAs, `permissions: contents: read` (least privilege), `persist-credentials: false`, and pass `actionlint` + `check_tree_hygiene.py`.
- [ ] **Verification:** `python3 -m unittest tools/everlive/tests/test_installer_supply_chain.py` passes.

---

## 3. IPC (Control Sockets & Cross-User Handoff)

Applies to: `everlive_ipc.c`, `everlive_ipc_server.c`, `everlive_handoff.c`, `everlive_ctl*.c`, `everlive_client.py`, `service_manager.py`, and engine JSON-RPC handlers.

- [ ] **Private runtime directories:** Directory resolution (`$XDG_RUNTIME_DIR` → `/run/user/<euid>` → `/tmp/everlive-<euid>`) verifies `lstat` + `open(O_DIRECTORY | O_NOFOLLOW)` + `fstat` dev/ino match, `0700` mode, and `geteuid()` ownership; foreign or permissive directories abort startup (`ADR-0003`).
- [ ] **Symlink-safe lock files:** Socket lock files are opened with `O_NOFOLLOW` and ownership-checked.
- [ ] **Peer authentication:** Control sockets check `SO_PEERCRED` (`peer_uid == geteuid()`); cross-user handoff checks `SO_PEERCRED` + `SO_PEERGROUPS` against the VFIO node's ownership/group.
- [ ] **Debug command gating:** Raw diagnostic commands (`reinit`, `action`) require `EVERLIVE_DEBUG_CONTROL=1`.
- [ ] **Framing & signal safety:** Line/reply buffers are bounded (`-EMSGSIZE` / `"frame too large"`), writes use `MSG_NOSIGNAL`, and `test_ipc`, `test_ipc_server`, `test_handoff`, `test_sigpipe`, and fuzz regressions pass.

---

## 4. SHM / Frame Store

Applies to: `everlive_framestore.{c,h}`, `/dev/shm/*_v4l2_shm`, and `everlive_camd.c`.

- [ ] **Permissions & ownership:** SHM segments are created `0600` owned by `geteuid()`, validated on attach for regular-file status, `0600` mode, and creator UID, and unlinked only after inode verification (`ADR-0001`).
- [ ] **ABI versioning:** Any incompatible change to the SHM header or slot layout bumps `EVERLIVE_FRAMESTORE_VERSION`; readers fail closed on version mismatch.
- [ ] **Lock-free ordering:** Odd/even seqlock counters use release/acquire ordering; frame sizes and slot indices are bounds-checked against `frame_stride` and `slot_count`.
- [ ] **Raw metadata syscalls:** Metadata operations inside `everlive_framestore.c` use raw syscalls (`SYS_fstat`/`SYS_newfstatat`, `SYS_mmap`, `SYS_munmap`, `SYS_close`) so `LD_PRELOAD` interposers cannot deadlock.
- [ ] **Verification:** `test_framestore`, `make asan`, and `make tsan` pass.

---

## 5. Preload Shim & Vulkan Layer

Applies to: `tools/libeverlive-core/v4l2/*`, `lib*-v4l2.so`, `libeverlive-vk-pacer.so`, and `tools/everlive/app_integrations.py`.

- [ ] **Symbol visibility & ELF hardening:** DSOs compile with `-fvisibility=hidden -Wl,--exclude-libs,ALL`, match `tools/libeverlive-core/abi/v4l2_shim.syms` (or `VK_PACER_SYMS`), and link with `GNU_RELRO` + `BIND_NOW` (`make abi-check`).
- [ ] **No lock-held blocking:** The global shim mutex is never held across blocking `poll()`, `read()`, or `VIDIOC_DQBUF`; `O_NONBLOCK` returns `EAGAIN` immediately.
- [ ] **No recursive interposition:** Interposed paths (`open`, `fstat`, `mmap`, `munmap`, `close`, `ioctl`, `read`, `pread`) forward non-virtual fds cleanly without re-entering the shim lock.
- [ ] **Verification:** `test_v4l2_shim`, `test_v4l2_preload`, `make abi-check`, and `fuzz_v4l2_ioctl` pass.

---

## 6. BDF, Device Node & Untrusted Input Parsing

Applies to: `everlive-vfio-bind`, `everlive_vfio.c`, `service_manager.py`, `everlive_display.c`, `everlive_audio_probe.c`, EDID/OSD/bitstream parsers, and `everlive_json.c`.

- [ ] **PCI BDF validation:** BDFs match `^[0-9a-f]{4}:[0-9a-f]{2}:[0-9a-f]{2}\.[0-7]$` and vendor/device/subsystem IDs are verified in sysfs before touching `driver_override` or `unbind`/`bind`.
- [ ] **V4L2 node validation:** `--v4l2` paths match `^/dev/video[0-9]{1,3}$`, resolve cleanly via `realpath`, and pass `S_ISCHR`.
- [ ] **No `sh -c` with external data:** PipeWire node IDs (decimal `uint32`), node names (`[A-Za-z0-9._:+-]` allowlist), device paths, and filenames are passed as `argv` arrays (`posix_spawnp` / `subprocess.run(..., shell=False)`), never interpolated into shell strings.
- [ ] **Bounded hardware/JSON parsers:** EDID (256-byte size + checksum), AC-3/DTS bitstreams, OSD UTF-8, and JSON-RPC inputs enforce strict bounds and pass `make -C tests fuzz-regressions`.
