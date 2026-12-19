# EverLive Deprecation Policy

EverLive follows [Semantic Versioning](https://semver.org/spec/v2.0.0.html) (`MAJOR.MINOR.PATCH`). This policy governs how user-facing interfaces and public library surfaces are retired without breaking downstream scripts, services, or contributors mid-release.

---

## Policy

1. **One Full Minor Release with Warnings:**
   Any deprecated CLI flag, helper script, IPC method or legacy socket, configuration key, environment variable, or public `EVERLIVE_API` symbol must remain functional and emit an explicit deprecation warning for **at least one full minor release** (`X.Y.0` → `X.(Y+1).0`) before removal.
2. **No Removals in Patch Releases:**
   Deprecated interfaces are never removed in a patch release (`X.Y.Z`). Removals happen only in the following minor (`X.(Y+1).0`) or major (`(X+1).0.0`) release after the warning window has shipped.
3. **ABI & SHM Coordination:**
   - Removing an `EVERLIVE_API` symbol after its deprecation window also requires bumping `SOVERSION` in `tools/libeverlive-core/Makefile` and updating `tools/libeverlive-core/abi/libeverlive_core.syms` (`make abi-check`).
   - Breaking changes to the shared-memory frame store layout require incrementing `EVERLIVE_FRAMESTORE_VERSION` per [`ADR-0001`](adr/0001-framestore-abi.md).
4. **Exceptions:**
   - **Active security vulnerabilities:** Interfaces that cannot be made safe without removal or fail-closed gating may be removed immediately and documented under `### Security` in [`CHANGELOG.md`](../CHANGELOG.md).
   - **Experimental hardware/features:** Items explicitly marked **Experimental** in [`docs/CARDS.md`](CARDS.md) (e.g., pre-Hub-UI USB/AT controls) may change between minor releases with changelog notes.

---

## Deprecation & Removal Checklist

When deprecating an interface:

- [ ] **Emit a runtime or compile-time warning** naming the replacement and earliest removal release:
  - Shell scripts / CLIs: print to `stderr` (e.g. `<tool>: deprecated; use <replacement> instead`).
  - C public APIs: annotate declarations with `__attribute__((deprecated("use <replacement>")))` where supported.
  - Python modules: emit `warnings.warn(..., DeprecationWarning, stacklevel=2)`.
- [ ] **Update `CHANGELOG.md`** under `## [Unreleased]` → `### Deprecated`.
- [ ] **Record the item** in the [Active Deprecations](#active-deprecations) table below.
- [ ] **Remove only after the next minor release ships**, moving the entry to `### Removed` in `CHANGELOG.md` and removing it from the active table during the release review in [`docs/RELEASE.md`](RELEASE.md).

---

## Active Deprecations

| Interface | Replacement | Deprecated In | Earliest Removal | Tracking |
|---|---|---|---|---|
| `tools/opengc573-userd/vfio_pci_bind.sh` | `everlive-vfio-bind --card gc573` | `2.1.0` | `2.2.0` | `#116`, `#183` |
| `tools/opengc570d-userd/gc570d-vfio-bind.sh` | `everlive-vfio-bind --card gc570d` | `2.1.0` | `2.2.0` | `#116`, `#183` |
| `tools/openhws-userd/hws-vfio-bind.sh` | `everlive-vfio-bind --card hwsuhd` | `2.1.0` | `2.2.0` | `#116`, `#183` |
