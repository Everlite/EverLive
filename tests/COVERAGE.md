# C coverage baseline

`make coverage` builds the unit tests with GCC `--coverage`, runs the whole
host suite, and summarises line coverage with `tests/coverage_report.py`.
The tree is cleaned before and after, so `.gcno`/`.gcda` files never leak into
a normal build. The target fails if `libeverlive-core` drops below **70%**.

Baseline (GCC 16.2.1, 2026-11-29):

| Scope | Lines | Covered | Line coverage |
|:--|--:|--:|--:|
| `libeverlive-core` (the archive sources) | 1808 | 1385 | **76.6%** |
| Host-testable engine modules | 9159 | 1488 | 16.2% |

Per-file core baseline:

| Source | Lines | Covered | % |
|:--|--:|--:|--:|
| `everlive_card.c` | 166 | 146 | 88.0 |
| `everlive_ctl_proto.c` | 47 | 45 | 95.7 |
| `everlive_doctor.c` | 372 | 260 | 69.9 |
| `everlive_frame.c` | 62 | 58 | 93.5 |
| `everlive_framestore.c` | 388 | 330 | 85.1 |
| `everlive_handoff.c` | 308 | 204 | 66.2 |
| `everlive_ipc.c` | 228 | 139 | 61.0 |
| `everlive_json.c` | 237 | 203 | 85.7 |

The engine modules are measured for regression tracking, not for a floor:
most of `gc570d-splitter.c`/`gc570d-receiver.c` is hardware/M0 transaction
code that cannot run on the host. The host-testable parts
(`gc570d-config.c` 80.5%, `gc573_user_framegen.c` 65.8%,
`everlive_audio_probe.c` 79.1%) are exercised by their dedicated tests.

Notes:

* Fork-based handoff tests run the holder in the test process so gcov can
  flush holder-side counters; children that only request a lease still use
  `_exit()` and are not counted.
* `v4l2/` and `third_party/` are separate artifacts and are excluded from the
  `libeverlive-core` scope.
