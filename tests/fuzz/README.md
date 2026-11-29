# EverLive libFuzzer harnesses

These harnesses exercise the parsers and protocol helpers that consume
untrusted data from the control socket, EDID DDC reads and V4L2 clients.

| Harness | Production surface |
| --- | --- |
| `fuzz_everlive_json` | `everlive_json_*` getters, key scanner, escaping and id formatting |
| `fuzz_everlive_ctl_proto` | `everlive_ctl_*` request builders, validators and formatters |
| `fuzz_edid` | `gc573_user_edid_validate()` and `gc570d_splitter_merge_cta_data_blocks()` |
| `fuzz_v4l2_ioctl` | `everlive_v4l2_*` state machine and every handled `VIDIOC_*` request |
| `fuzz_osd_utf8` | `everlive_utf8_next()` / `everlive_utf8_prev()` and OSD elision |

## Build and run

```sh
# 15 seconds per target (default)
make -C tests fuzz

# 10 minutes per target
make -C tests fuzz FUZZ_TIME=600

# Replay the committed corpora and regressions once (no fuzzing)
make -C tests fuzz-regressions
```

`make fuzz` builds `libeverlive_core.a` with
`-fsanitize=fuzzer-no-link,address,undefined`, links the harnesses with
libFuzzer, and then cleans the instrumented archive so it cannot leak into a
normal build. The first corpus directory passed to libFuzzer is
`tests/fuzz/generated/<target>/` (ignored by git); the committed seeds live in
`tests/fuzz/corpus/<target>/`.

## Reproducing a finding

Crashes are written to `tests/fuzz/` as `crash-*`, `leak-*`, `timeout-*` or
`oom-*`. Re-run one directly:

```sh
tests/fuzz/fuzz_edid tests/fuzz/crash-deadbeef
```

Commit a minimised reproducer under
`tests/fuzz/regressions/<target>/` so `fuzz-regressions` replays it on every
CI run.
