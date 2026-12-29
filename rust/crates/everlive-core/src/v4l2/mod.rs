// SPDX-License-Identifier: GPL-2.0-only
//! V4L2 virtual-camera engine — Rust port of `tools/libeverlive-core/v4l2/`
//! and `everlive_v4l2out.c`.
//!
//! * [`abi`] — `<linux/videodev2.h>` struct layouts and ioctl numbers.
//! * [`card`] — per-card descriptors (`struct everlive_v4l2_card`).
//! * [`state`] — the virtual-FD state machine (`everlive_v4l2_state.c`).
//! * [`convert`] — YUY2 frame conversion.
//! * [`v4l2out`] — v4l2loopback output sink (`everlive_v4l2out.c`).
//!
//! Locking contract (mirrors the C original): all `V4l2State` methods except
//! `open_count` assume the caller serialises access (the preload DSO holds its
//! global mutex). While that mutex is held, internal helpers may only use raw
//! syscalls (mmap, munmap, close, read) because the preload DSO interposes the
//! libc wrappers and those wrappers take the same mutex.

pub mod abi;
pub mod card;
pub mod convert;
pub mod state;
pub mod v4l2out;

/// Set the calling thread's errno (glibc `__errno_location`).
pub fn set_errno(e: i32) {
    // SAFETY: `__errno_location` returns a valid thread-local errno pointer.
    unsafe { *libc::__errno_location() = e }
}

/// Read the calling thread's errno.
pub fn errno() -> i32 {
    // SAFETY: `__errno_location` returns a valid thread-local errno pointer.
    unsafe { *libc::__errno_location() }
}

/// Return -1 with errno set, mirroring the C error-return idiom.
pub fn fail(e: i32) -> i32 {
    set_errno(e);
    -1
}

/// Sleep for `usec` microseconds (nanosleep; not interposed by the shim).
pub fn sleep_us(usec: u32) {
    let ts = libc::timespec {
        tv_sec: (usec / 1_000_000) as libc::time_t,
        tv_nsec: ((usec % 1_000_000) * 1000) as libc::c_long,
    };
    // SAFETY: `ts` is a valid timespec; null rem is acceptable.
    unsafe {
        libc::nanosleep(&ts, std::ptr::null_mut());
    }
}

/// Monotonic clock in nanoseconds.
pub fn monotonic_now_ns() -> u64 {
    let mut ts: libc::timespec = unsafe { std::mem::zeroed() };
    // SAFETY: `ts` is a valid out-pointer; CLOCK_MONOTONIC is always valid.
    if unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut ts) } != 0 {
        return 0;
    }
    ts.tv_sec as u64 * 1_000_000_000 + ts.tv_nsec as u64
}

/// Copy `s` into a fixed-size C char array with snprintf(""%s"") semantics:
/// at most `cap - 1` bytes plus a terminating NUL.
///
/// # SAFETY
/// `dst` must be writable for `cap` bytes.
pub unsafe fn write_c_str(dst: *mut u8, cap: usize, s: &str) {
    if cap == 0 {
        return;
    }
    let bytes = s.as_bytes();
    let n = bytes.len().min(cap - 1);
    // SAFETY: caller guarantees `dst` is writable for `cap` bytes; `n < cap`.
    unsafe {
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), dst, n);
        *dst.add(n) = 0;
    }
}
