## Summary

-

**Task / Plan ID:** <!-- e.g. P7-3 -->
**Closes #**

## PR Gates

- [ ] `make test` (C + Python unit tests)
- [ ] `make lint` (`-Werror` GCC/Clang, `scan-build`, `cppcheck`, `clang-tidy`, `shellcheck`, `ruff`, `bandit`) and `actionlint` (if workflows changed)
- [ ] `make asan` and `make tsan` (if C / engine / core code changed)
- [ ] `make -C tests fuzz-regressions` (if parsers / JSON-RPC / CTL / EDID / V4L2 / UTF-8 changed)
- [ ] `make abi-check`, `make release-check`, and `make docs-check`
- [ ] `python3 tools/check_tree_hygiene.py` and `python3 tools/cards/gen.py --check` (if manifests / controls changed)
- [ ] `make bench` (if Console Hub UI or recording paths changed)
- [ ] No duplicated infrastructure (reuses `libeverlive-core`, `data/cards/`, `packaging/`) and all user-facing text is in English
- [ ] Hardware / Hub check on capture card (if capture, audio, OSD, UI, or service changed)

## Security Review Checklist

If this PR touches any of the areas below, verify the corresponding invariants in [`docs/SECURITY_CHECKLIST.md`](../docs/SECURITY_CHECKLIST.md), [`docs/THREAT_MODEL.md`](../docs/THREAT_MODEL.md), and [`CONTRIBUTING.md`](../CONTRIBUTING.md#core-security-invariants):

- [ ] N/A — No security-sensitive surfaces modified
- [ ] **Privileged scripts** (`packaging/libexec/*`, `install*.sh`, `uninstall.sh`, udev/systemd/limits, `pkexec` — preserve root-owned `/usr/` trust boundaries, strict BDF validation, `0660 root:video` per-group VFIO nodes)
- [ ] **Installer downloads / supply chain** (`install.sh`, `PKGBUILD`, `SHA256SUMS`, `.github/workflows/*` — version/SHA-pinned with fail-closed SHA-256 verification)
- [ ] **IPC** (`everlive_ipc*.c`, `everlive_handoff.c`, JSON-RPC handlers, `everlive_client.py` — no `sh -c`, `popen()`, or `system()` with user/device/node data)
- [ ] **SHM / frame store** (`everlive_framestore.{c,h}`, `/dev/shm/*_v4l2_shm`, `everlive_camd.c`)
- [ ] **Preload shim** (`tools/libeverlive-core/v4l2/*`, `lib*-v4l2.so`, `libeverlive-vk-pacer.so`)
- [ ] **BDF / node / input parsing** (PCI BDFs, `/dev/video*`, PipeWire nodes, EDID, OSD UTF-8, bitstream/JSON — bounds-checked with unit/fuzz regression tests)

## Community Hardware Verification

Optional, but encouraged for hardware-facing changes. Follow
[`docs/T2-VERIFICATION.md`](../docs/T2-VERIFICATION.md) to run the harness on
the affected card and paste the summary (or attach the report bundle):

```bash
python3 tools/qa/run.py --card auto --record --audio --json qa-report.json
```

Expected:

- Terminal summary ends with `overall_status: pass`.
- `qa-output/logs/doctor.json` reports `"errors": 0`.
- `ffprobe` sees a video stream (and audio when `--audio` was used) with a
  non-zero duration.

Attach `qa-output/qa-report.json` and the `qa-output/logs/` bundle to this PR,
then update the matching row in [`docs/QA-MATRIX.md`](../docs/QA-MATRIX.md) with
the card, date, result, and your handle, and add your credit under
`### Hardware Verification` in [`CHANGELOG.md`](../CHANGELOG.md). Use
`--card gc553g2` for the USB card, `--inputs 1,2` for GC570D dual-input, and
add `--suspend` / `--unplug` only when those paths were explicitly exercised.
