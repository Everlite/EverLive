## Summary

-

**Task / Plan ID:** <!-- e.g. P7-3 -->
**Closes #**

## PR Gates

- [ ] `make test` (C + Python unit tests)
- [ ] `make lint` (`-Werror` GCC/Clang, `scan-build`, `cppcheck`, `clang-tidy`, `shellcheck`, `ruff`, `bandit`) and `actionlint` (if workflows changed)
- [ ] `make asan` and `make tsan` (if C / engine / core code changed)
- [ ] `make -C tests fuzz-regressions` (if parsers / JSON-RPC / CTL / EDID / V4L2 / UTF-8 changed)
- [ ] `make abi-check` and `make release-check`
- [ ] `python3 tools/check_tree_hygiene.py` and `python3 tools/cards/gen.py --check` (if manifests / controls changed)
- [ ] `make bench` (if Console Hub UI or recording paths changed)
- [ ] No duplicated infrastructure (reuses `libeverlive-core`, `data/cards/`, `packaging/`) and all user-facing text is in English
- [ ] Hardware / Hub check on capture card (if capture, audio, OSD, UI, or service changed)

## Security Review

*(Check all applicable items against [`docs/THREAT_MODEL.md`](../docs/THREAT_MODEL.md) and [`CONTRIBUTING.md`](../CONTRIBUTING.md#security-invariants); mark `N/A` inline only if untouched.)*

- [ ] **Security review completed** (no new trust-boundary regressions)
- [ ] No `sh -c`, `popen()`, or `system()` with user, device, node, or path data
- [ ] Privileged helpers, udev rules, and install paths preserve root-owned `/usr/` trust boundaries, strict BDF validation, and `0660 root:video` per-group VFIO nodes (no `new_id`, `ids=`, `uaccess`, `0666`, or `LimitMEMLOCK=infinity`)
- [ ] Untrusted input parsers (EDID, audio bitstream, JSON-RPC, V4L2, UTF-8) are bounds-checked and covered by unit/fuzz regression tests
- [ ] External downloads and CI actions are version/SHA-pinned with fail-closed SHA-256 verification

## Community Hardware Verification

Optional, but encouraged for hardware-facing changes. Run the harness on the
affected card and paste the summary (or attach the report bundle):

```bash
python3 tools/qa/run.py --card auto --record --audio --json qa-report.json
```

Expected:

- Terminal summary ends with `overall_status: pass`.
- `qa-output/logs/doctor.json` reports `"errors": 0`.
- `ffprobe` sees a video stream (and audio when `--audio` was used) with a
  non-zero duration.

Attach `qa-report.json` and the `qa-output/logs/` bundle to this PR, then update
the matching row in [`docs/QA-MATRIX.md`](../docs/QA-MATRIX.md) with the card,
date, result, and your handle. Use `--card gc553g2` for the USB card,
`--inputs 1,2` for GC570D dual-input, and add `--suspend` / `--unplug` only
when those paths were explicitly exercised.
