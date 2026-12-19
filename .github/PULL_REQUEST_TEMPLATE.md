## Summary

-

Closes #

## Verification

- [ ] `make test` (C + Python unit tests)
- [ ] `make lint` (or CI `lint` + `actionlint` green)
- [ ] `make -C tests fuzz-regressions` (if parsers / ioctl / UTF-8 / EDID changed)
- [ ] Hardware / Hub check on capture card (if capture, audio, OSD, UI, or service changed)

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
