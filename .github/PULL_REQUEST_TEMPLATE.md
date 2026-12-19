## Summary

-

Closes #

## Verification

- [ ] `make test` (C + Python unit tests)
- [ ] `make lint` (or CI `lint` + `actionlint` green)
- [ ] `make -C tests fuzz-regressions` (if parsers / ioctl / UTF-8 / EDID changed)
- [ ] Hardware / Hub check on capture card (if capture, audio, OSD, UI, or service changed)

## Security Review Checklist

If this PR touches any of the areas below, verify the corresponding invariants in [`docs/SECURITY_CHECKLIST.md`](../docs/SECURITY_CHECKLIST.md) and [`docs/THREAT_MODEL.md`](../docs/THREAT_MODEL.md):

- [ ] N/A — No security-sensitive surfaces modified
- [ ] **Privileged scripts** (`packaging/libexec/*`, `install*.sh`, `uninstall.sh`, udev/systemd/limits, `pkexec`)
- [ ] **Installer downloads / supply chain** (`install.sh`, `PKGBUILD`, `SHA256SUMS`, `.github/workflows/*`)
- [ ] **IPC** (`everlive_ipc*.c`, `everlive_handoff.c`, JSON-RPC handlers, `everlive_client.py`)
- [ ] **SHM / frame store** (`everlive_framestore.{c,h}`, `/dev/shm/*_v4l2_shm`, `everlive_camd.c`)
- [ ] **Preload shim** (`tools/libeverlive-core/v4l2/*`, `lib*-v4l2.so`, `libeverlive-vk-pacer.so`)
- [ ] **BDF / node / input parsing** (PCI BDFs, `/dev/video*`, PipeWire nodes, EDID, OSD UTF-8, bitstream/JSON)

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
