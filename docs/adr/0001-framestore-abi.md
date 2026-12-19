# ADR-0001: Shared-Memory Frame Store ABI

- **Status:** Accepted
- **Date:** 2026-11-27

## Context

Capture engines (`gc573_user_streamer`, `opengc570d-userd`, `hws_user_streamer`, and `everlive_camd`) publish live video frames to multiple independent consumers: `LD_PRELOAD` V4L2 camera shims (`libgc573-v4l2.so`, `libgc570d-v4l2.so`, `libhwsuhd-v4l2.so`, `libeverlive-cam-v4l2.so`), presentation frontends, and diagnostic tools. Consumers may attach or detach at any time, run in arbitrary third-party processes (OBS, Discord, browsers), and be updated independently of a running engine.

A naive shared-memory buffer risks three failure modes:
1. Torn reads or capture-thread stalls if a slow consumer blocks the producer.
2. Silent memory corruption if an older or newer binary attaches to a `/dev/shm/*_v4l2_shm` segment with an incompatible layout.
3. Deadlocks when `everlive_framestore` is linked into an `LD_PRELOAD` shim that interposes `fstat()`, `mmap()`, `munmap()`, and `close()` under a global shim mutex.

## Decision

Standardize on a lock-free, triple-buffered POSIX shared-memory frame store in `tools/libeverlive-core/everlive_framestore.h` and `everlive_framestore.c`:

- **Opaque ABI:** The SHM header layout is private to `everlive_framestore.c`; callers interact only through `struct everlive_framestore *` and `struct everlive_framestore_frame` (`EVERLIVE_API` symbols in `libeverlive-core`).
- **Explicit Magic & Versioning:** Segments are tagged with `EVERLIVE_FRAMESTORE_MAGIC` (`0x45564c53`, `"EVLS"`) and `EVERLIVE_FRAMESTORE_VERSION` (`4U`). Slot payloads are 64-byte aligned (`FRAMESTORE_ALIGN`).
- **Lock-Free Seqlock:** Producers write to an unpublished back slot and publish with release semantics; readers copy/convert and validate the sequence number (`everlive_framestore_read_begin` / `everlive_framestore_read_validate` / `everlive_framestore_read_snapshot`) without blocking the producer.
- **Ownership & Mode:** Segments are created `0600` owned by `geteuid()`, with the creator UID recorded in the header. `everlive_framestore_attach()` rejects non-regular files, symlinks, foreign UIDs, permissive modes, or mismatched ABI versions (failing closed with a `"stale shared memory"` diagnostic). `everlive_framestore_destroy()` unlinks only if the inode matches what the handle created.
- **Raw Metadata Syscalls:** `everlive_framestore.c` uses `syscall(SYS_fstat|SYS_newfstatat)`, `SYS_mmap`/`SYS_mmap2`, `SYS_munmap`, and `SYS_close` so `LD_PRELOAD` interposers can call framestore helpers while holding their own mutex without recursive lock deadlocks.

## Consequences

- Any incompatible change to the private SHM header or slot layout **must** increment `EVERLIVE_FRAMESTORE_VERSION` in `everlive_framestore.h`.
- Mismatched engine/shim pairs fail closed cleanly instead of reading corrupt pixel data.
- 32-bit Linux ports would need `fstat64`/`fstatat64` handling if ever supported (documented in `everlive_framestore.c`).
