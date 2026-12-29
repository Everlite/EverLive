// SPDX-License-Identifier: GPL-2.0-only
//! Interposed entry points part 2: close/read/ioctl/mmap, the libv4l2
//! wrappers, legacy symbol aliases, the `export_shims!` macro and unit tests.

use std::ffi::{c_char, c_int, c_ulong, c_void};

use everlive_core::v4l2::abi::{v4l2_buffer, VIDIOC_DQBUF};
use everlive_core::v4l2::card::V4l2Card;
use everlive_core::v4l2::{errno, fail, set_errno};

use crate::{
    direct_mmap, match_virtual_video_path, open_hint, open_virtual_video, raw_close, raw_munmap,
    raw_pread64, raw_read, real_libc, real_v4l2, with_global, IoctlFn, MmapFn, V4l2IoctlFn,
    V4l2MmapFn,
};

const MAP_FAILED: *mut c_void = -1isize as *mut c_void;

// ---------------------------------------------------------------------------
// close / read family
// ---------------------------------------------------------------------------

/// Port of `close`.
pub fn close_impl(card: &'static V4l2Card, fd: c_int) -> c_int {
    let real = real_libc();
    enum Act {
        Closed(c_int),
        PassThrough,
    }
    let act = with_global(card, |g| {
        if g.state.is_virtual_fd(fd) {
            Act::Closed(g.state.close_virtual(fd))
        } else {
            Act::PassThrough
        }
    });
    match act {
        Act::Closed(r) => r,
        Act::PassThrough => match real.close {
            // SAFETY: fd valid per caller contract.
            Some(f) => unsafe { f(fd) },
            None => {
                set_errno(libc::ENOSYS);
                -1
            }
        },
    }
}

/// Port of `try_read_virtual_fd`: Some(result) when the fd is virtual.
///
/// # SAFETY
/// `buffer` must be writable for `count` bytes.
unsafe fn try_read_virtual_fd(
    card: &'static V4l2Card,
    fd: c_int,
    buffer: *mut c_void,
    count: usize,
) -> Option<isize> {
    if open_hint() <= 0 {
        return None;
    }
    with_global(card, |g| {
        if g.state.is_virtual_fd(fd) {
            // SAFETY: buffer writable for count bytes (caller contract).
            Some(unsafe { g.state.read_frame(fd, buffer as *mut u8, count) })
        } else {
            None
        }
    })
}

/// # SAFETY
/// `buffer` must be writable for `count` bytes.
pub unsafe fn read_impl(
    card: &'static V4l2Card,
    fd: c_int,
    buffer: *mut c_void,
    count: usize,
) -> isize {
    let real = real_libc();
    // SAFETY: forwarded contract.
    if let Some(r) = unsafe { try_read_virtual_fd(card, fd, buffer, count) } {
        return r;
    }
    match real.read {
        // SAFETY: forwarded contract.
        Some(f) => unsafe { f(fd, buffer, count) },
        None => {
            // SAFETY: forwarded contract; raw syscall fallback.
            unsafe { raw_read(fd, buffer, count) }
        }
    }
}

/// # SAFETY
/// `buffer` must be writable for `count` bytes.
pub unsafe fn read_chk_impl(
    card: &'static V4l2Card,
    fd: c_int,
    buffer: *mut c_void,
    count: usize,
    buflen: usize,
) -> isize {
    let real = real_libc();
    if count <= buflen {
        // SAFETY: forwarded contract.
        if let Some(r) = unsafe { try_read_virtual_fd(card, fd, buffer, count) } {
            return r;
        }
    }
    if let Some(f) = real.read_chk {
        // SAFETY: forwarded contract.
        return unsafe { f(fd, buffer, count, buflen) };
    }
    match real.read {
        // SAFETY: forwarded contract.
        Some(f) => unsafe { f(fd, buffer, count) },
        None => {
            // SAFETY: forwarded contract; raw syscall fallback.
            unsafe { raw_read(fd, buffer, count) }
        }
    }
}

/// # SAFETY
/// `buffer` must be writable for `count` bytes.
pub unsafe fn pread_impl(
    card: &'static V4l2Card,
    fd: c_int,
    buffer: *mut c_void,
    count: usize,
    offset: i64,
) -> isize {
    let real = real_libc();
    // SAFETY: forwarded contract.
    if let Some(r) = unsafe { try_read_virtual_fd(card, fd, buffer, count) } {
        return r;
    }
    match real.pread {
        // SAFETY: forwarded contract.
        Some(f) => unsafe { f(fd, buffer, count, offset) },
        None => {
            // SAFETY: forwarded contract; raw syscall fallback.
            unsafe { raw_pread64(fd, buffer, count, offset) }
        }
    }
}

/// # SAFETY
/// `buffer` must be writable for `count` bytes.
pub unsafe fn pread_chk_impl(
    card: &'static V4l2Card,
    fd: c_int,
    buffer: *mut c_void,
    count: usize,
    offset: i64,
    buflen: usize,
) -> isize {
    let real = real_libc();
    if count <= buflen {
        // SAFETY: forwarded contract.
        if let Some(r) = unsafe { try_read_virtual_fd(card, fd, buffer, count) } {
            return r;
        }
    }
    if let Some(f) = real.pread_chk {
        // SAFETY: forwarded contract.
        return unsafe { f(fd, buffer, count, offset, buflen) };
    }
    match real.pread {
        // SAFETY: forwarded contract.
        Some(f) => unsafe { f(fd, buffer, count, offset) },
        None => {
            // SAFETY: forwarded contract; raw syscall fallback.
            unsafe { raw_pread64(fd, buffer, count, offset) }
        }
    }
}

/// # SAFETY
/// `buffer` must be writable for `count` bytes.
pub unsafe fn pread64_chk_impl(
    card: &'static V4l2Card,
    fd: c_int,
    buffer: *mut c_void,
    count: usize,
    offset: i64,
    buflen: usize,
) -> isize {
    let real = real_libc();
    if count <= buflen {
        // SAFETY: forwarded contract.
        if let Some(r) = unsafe { try_read_virtual_fd(card, fd, buffer, count) } {
            return r;
        }
    }
    if let Some(f) = real.pread64_chk {
        // SAFETY: forwarded contract.
        return unsafe { f(fd, buffer, count, offset, buflen) };
    }
    if let Some(f) = real.pread_chk {
        // SAFETY: forwarded contract.
        return unsafe { f(fd, buffer, count, offset, buflen) };
    }
    match real.pread {
        // SAFETY: forwarded contract.
        Some(f) => unsafe { f(fd, buffer, count, offset) },
        None => {
            // SAFETY: forwarded contract; raw syscall fallback.
            unsafe { raw_pread64(fd, buffer, count, offset) }
        }
    }
}

// ---------------------------------------------------------------------------
// ioctl
// ---------------------------------------------------------------------------

/// Shared ioctl dispatch with the DQBUF two-phase lock drop.
///
/// # SAFETY
/// `arg` must be a valid pointer for the given request (ioctl contract).
pub(crate) unsafe fn ioctl_common(
    card: &'static V4l2Card,
    fd: c_int,
    request: c_ulong,
    arg: *mut c_void,
    real_fn: Option<IoctlFn>,
    real_v4l2_fn: Option<V4l2IoctlFn>,
) -> c_int {
    if request == VIDIOC_DQBUF {
        let is_virtual = with_global(card, |g| g.state.is_virtual_fd(fd));
        if is_virtual {
            // Phase 1: validate under the lock.
            let prepared = with_global(card, |g| {
                // SAFETY: arg valid per the ioctl contract.
                unsafe { g.state.dqbuf_prepare(fd, arg as *mut v4l2_buffer) }
            });
            let wait = match prepared {
                Ok(w) => w,
                Err(e) => return fail(e),
            };
            // Drop the lock around the blocking poll, exactly like the C
            // original drops its mutex here.
            let mut pfd = libc::pollfd {
                fd: wait.fd(),
                events: libc::POLLIN,
                revents: 0,
            };
            // SAFETY: pfd is a valid pollfd array of one element.
            let pr = unsafe { libc::poll(&mut pfd, 1, wait.timeout_ms()) };
            // Phase 2: revalidate and dequeue under the lock.
            return with_global(card, |g| {
                // SAFETY: arg valid per the ioctl contract.
                unsafe { g.state.dqbuf_complete(&wait, pr, arg as *mut v4l2_buffer) }
            });
        }
    }

    enum Act {
        Virtual(c_int),
        PassThrough,
    }
    let act = with_global(card, |g| {
        if g.state.is_virtual_fd(fd) {
            // SAFETY: arg valid per the ioctl contract.
            Act::Virtual(unsafe { g.state.ioctl(fd, request, arg) })
        } else {
            Act::PassThrough
        }
    });
    match act {
        Act::Virtual(r) => r,
        Act::PassThrough => {
            if let Some(f) = real_v4l2_fn {
                // SAFETY: forwarded contract.
                return unsafe { f(fd, request, arg) };
            }
            match real_fn {
                // SAFETY: forwarded contract.
                Some(f) => unsafe { f(fd, request, arg) },
                None => {
                    set_errno(libc::ENOSYS);
                    -1
                }
            }
        }
    }
}

/// # SAFETY
/// `arg` must be a valid pointer for the given request (ioctl contract).
pub unsafe fn ioctl_impl(
    card: &'static V4l2Card,
    fd: c_int,
    request: c_ulong,
    arg: *mut c_void,
) -> c_int {
    let real = real_libc();
    // SAFETY: forwarded contract.
    unsafe { ioctl_common(card, fd, request, arg, real.ioctl, None) }
}

/// # SAFETY
/// `arg` must be a valid pointer for the given request (ioctl contract).
pub unsafe fn v4l2_ioctl_impl(
    card: &'static V4l2Card,
    fd: c_int,
    request: c_ulong,
    arg: *mut c_void,
) -> c_int {
    let real = real_libc();
    let v4l2 = real_v4l2();
    // SAFETY: forwarded contract.
    unsafe { ioctl_common(card, fd, request, arg, real.ioctl, v4l2.ioctl) }
}

// ---------------------------------------------------------------------------
// mmap / munmap
// ---------------------------------------------------------------------------

/// Shared mmap logic (port of the C `mmap`/`mmap64`/`v4l2_mmap`).
///
/// # SAFETY
/// Arguments follow the mmap(2) contract.
#[allow(clippy::too_many_arguments)] // mirrors the C mmap/v4l2_mmap signatures plus the card and the two real-fn slots
pub(crate) unsafe fn mmap_common(
    card: &'static V4l2Card,
    addr: *mut c_void,
    length: usize,
    prot: c_int,
    flags: c_int,
    fd: c_int,
    offset: i64,
    real_fn: Option<MmapFn>,
    real_v4l2_fn: Option<V4l2MmapFn>,
) -> *mut c_void {
    if fd >= 0 {
        let resolved = with_global(card, |g| {
            if g.state.is_virtual_fd(fd) {
                Some(g.state.mmap_buffer(fd, offset as u64))
            } else {
                None
            }
        });
        if let Some(p) = resolved {
            if !p.is_null() {
                return p as *mut c_void;
            }
            set_errno(libc::EINVAL);
            return MAP_FAILED;
        }
    }
    if let Some(f) = real_v4l2_fn {
        // SAFETY: forwarded contract.
        return unsafe { f(addr, length, prot, flags, fd, offset) };
    }
    match real_fn {
        // SAFETY: forwarded contract.
        Some(f) => unsafe { f(addr, length, prot, flags, fd, offset) },
        None => {
            // SAFETY: forwarded contract; raw syscall fallback.
            unsafe { direct_mmap(addr, length, prot, flags, fd, offset) }
        }
    }
}

/// # SAFETY
/// Arguments follow the mmap(2) contract.
pub unsafe fn mmap_impl(
    card: &'static V4l2Card,
    addr: *mut c_void,
    length: usize,
    prot: c_int,
    flags: c_int,
    fd: c_int,
    offset: i64,
) -> *mut c_void {
    let real = real_libc();
    // SAFETY: forwarded contract.
    unsafe { mmap_common(card, addr, length, prot, flags, fd, offset, real.mmap, None) }
}

/// # SAFETY
/// Arguments follow the mmap(2) contract.
pub unsafe fn v4l2_mmap_impl(
    card: &'static V4l2Card,
    addr: *mut c_void,
    length: usize,
    prot: c_int,
    flags: c_int,
    fd: c_int,
    offset: i64,
) -> *mut c_void {
    let real = real_libc();
    let v4l2 = real_v4l2();
    // SAFETY: forwarded contract.
    unsafe {
        mmap_common(
            card, addr, length, prot, flags, fd, offset, real.mmap, v4l2.mmap,
        )
    }
}

/// Port of `munmap`.
///
/// # SAFETY
/// `addr`/`length` follow the munmap(2) contract.
pub unsafe fn munmap_impl(card: &'static V4l2Card, addr: *mut c_void, length: usize) -> c_int {
    let real = real_libc();
    if open_hint() > 0 {
        let ours = with_global(card, |g| g.state.munmap_buffer(addr as *mut u8));
        if ours {
            return 0;
        }
    }
    match real.munmap {
        // SAFETY: forwarded contract.
        Some(f) => unsafe { f(addr, length) },
        None => {
            // SAFETY: forwarded contract; raw syscall fallback.
            unsafe { raw_munmap(addr, length) }
        }
    }
}

/// Port of `v4l2_munmap` (no open-count fast path, like the C original).
///
/// # SAFETY
/// `addr`/`length` follow the munmap(2) contract.
pub unsafe fn v4l2_munmap_impl(card: &'static V4l2Card, addr: *mut c_void, length: usize) -> c_int {
    let real = real_libc();
    let v4l2 = real_v4l2();
    let ours = with_global(card, |g| g.state.munmap_buffer(addr as *mut u8));
    if ours {
        return 0;
    }
    if let Some(f) = v4l2.munmap {
        // SAFETY: forwarded contract.
        return unsafe { f(addr, length) };
    }
    match real.munmap {
        // SAFETY: forwarded contract.
        Some(f) => unsafe { f(addr, length) },
        None => {
            // SAFETY: forwarded contract; raw syscall fallback.
            unsafe { raw_munmap(addr, length) }
        }
    }
}

// ---------------------------------------------------------------------------
// libv4l2 wrapper interposers
// ---------------------------------------------------------------------------

/// # SAFETY
/// `file` must be null or a valid NUL-terminated string.
pub unsafe fn v4l2_open_impl(
    card: &'static V4l2Card,
    file: *const c_char,
    oflag: c_int,
    mode: u32,
) -> c_int {
    let real = real_libc();
    let v4l2 = real_v4l2();
    // SAFETY: file valid per caller contract.
    let port = unsafe { match_virtual_video_path(card, file) };
    if port >= 0 {
        return open_virtual_video(card, port as u32, oflag);
    }
    let mode = if oflag & libc::O_CREAT != 0 { mode } else { 0 };
    if let Some(f) = v4l2.open {
        // SAFETY: forwarded contract.
        return unsafe { f(file, oflag, mode) };
    }
    match real.open {
        // SAFETY: forwarded contract.
        Some(f) => unsafe { f(file, oflag, mode) },
        None => {
            set_errno(libc::ENOSYS);
            -1
        }
    }
}

/// Port of `v4l2_fd_open`.
pub fn v4l2_fd_open_impl(card: &'static V4l2Card, fd: c_int, v4l2_flags: c_int) -> c_int {
    let v4l2 = real_v4l2();
    let is_virtual = with_global(card, |g| g.state.is_virtual_fd(fd));
    if is_virtual {
        return fd;
    }
    match v4l2.fd_open {
        // SAFETY: fd valid per caller contract.
        Some(f) => unsafe { f(fd, v4l2_flags) },
        None => fd,
    }
}

/// Port of `v4l2_close`.
pub fn v4l2_close_impl(card: &'static V4l2Card, fd: c_int) -> c_int {
    let real = real_libc();
    let v4l2 = real_v4l2();
    enum Act {
        Closed(c_int),
        PassThrough,
    }
    let act = with_global(card, |g| {
        if g.state.is_virtual_fd(fd) {
            Act::Closed(g.state.close_virtual(fd))
        } else {
            Act::PassThrough
        }
    });
    match act {
        Act::Closed(r) => r,
        Act::PassThrough => {
            if let Some(f) = v4l2.close {
                // SAFETY: fd valid per caller contract.
                return unsafe { f(fd) };
            }
            match real.close {
                // SAFETY: fd valid per caller contract.
                Some(f) => unsafe { f(fd) },
                None => {
                    set_errno(libc::ENOSYS);
                    -1
                }
            }
        }
    }
}

/// Port of `v4l2_dup` (including the EMFILE no-leak behaviour).
pub fn v4l2_dup_impl(card: &'static V4l2Card, fd: c_int) -> c_int {
    let real = real_libc();
    let v4l2 = real_v4l2();
    let dup_fn = match real.dup {
        Some(f) => f,
        None => {
            set_errno(libc::ENOSYS);
            return -1;
        }
    };
    enum Act {
        Done(c_int),
        PassThrough,
    }
    let act = with_global(card, |g| {
        if !g.state.is_virtual_fd(fd) {
            return Act::PassThrough;
        }
        // The real dup runs under the lock, like the C original.
        // SAFETY: fd valid per caller contract.
        let newfd = unsafe { dup_fn(fd) };
        if newfd < 0 {
            return Act::Done(-1);
        }
        if g.state.dup_virtual(fd, newfd) < 0 {
            let saved = errno();
            // SAFETY: newfd is a fresh descriptor owned by us.
            unsafe { raw_close(newfd) };
            set_errno(saved);
            return Act::Done(-1);
        }
        Act::Done(newfd)
    });
    match act {
        Act::Done(r) => r,
        Act::PassThrough => match v4l2.dup {
            // SAFETY: fd valid per caller contract.
            Some(f) => unsafe { f(fd) },
            // SAFETY: fd valid per caller contract.
            None => unsafe { dup_fn(fd) },
        },
    }
}

/// # SAFETY
/// `buffer` must be writable for `n` bytes.
pub unsafe fn v4l2_read_impl(
    card: &'static V4l2Card,
    fd: c_int,
    buffer: *mut c_void,
    n: usize,
) -> isize {
    let real = real_libc();
    let v4l2 = real_v4l2();
    enum Act {
        Virtual(isize),
        PassThrough,
    }
    let act = with_global(card, |g| {
        if g.state.is_virtual_fd(fd) {
            // SAFETY: buffer writable for n bytes (caller contract).
            Act::Virtual(unsafe { g.state.read_frame(fd, buffer as *mut u8, n) })
        } else {
            Act::PassThrough
        }
    });
    match act {
        Act::Virtual(r) => r,
        Act::PassThrough => {
            if let Some(f) = v4l2.read {
                // SAFETY: forwarded contract.
                return unsafe { f(fd, buffer, n) };
            }
            match real.read {
                // SAFETY: forwarded contract.
                Some(f) => unsafe { f(fd, buffer, n) },
                None => {
                    // SAFETY: forwarded contract; raw syscall fallback.
                    unsafe { raw_read(fd, buffer, n) }
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Legacy versioned symbol aliases (__xstat family, __open_2 family, *64)
// ---------------------------------------------------------------------------

/// # SAFETY
/// `path` must be null or a valid NUL-terminated string; `buf` must be null
/// or a valid `*mut libc::stat`.
pub unsafe fn xstat_impl(
    card: &'static V4l2Card,
    _ver: c_int,
    path: *const c_char,
    buf: *mut libc::stat,
) -> c_int {
    // SAFETY: forwarded contract.
    unsafe { crate::stat_impl(card, path, buf) }
}

/// # SAFETY
/// `path` must be null or a valid NUL-terminated string; `buf` must be null
/// or a valid `*mut libc::stat64` (same layout as `stat` on x86_64 glibc,
/// exactly like the C cast).
pub unsafe fn xstat64_impl(
    card: &'static V4l2Card,
    _ver: c_int,
    path: *const c_char,
    buf: *mut libc::stat64,
) -> c_int {
    // SAFETY: forwarded contract; stat64/stat layouts match on x86_64 glibc.
    unsafe { crate::stat_impl(card, path, buf as *mut libc::stat) }
}

/// # SAFETY
/// `path` must be null or a valid NUL-terminated string; `buf` must be null
/// or a valid `*mut libc::stat`.
pub unsafe fn lxstat_impl(
    card: &'static V4l2Card,
    _ver: c_int,
    path: *const c_char,
    buf: *mut libc::stat,
) -> c_int {
    // SAFETY: forwarded contract.
    unsafe { crate::lstat_impl(card, path, buf) }
}

/// # SAFETY
/// `path` must be null or a valid NUL-terminated string; `buf` must be null
/// or a valid `*mut libc::stat64`.
pub unsafe fn lxstat64_impl(
    card: &'static V4l2Card,
    _ver: c_int,
    path: *const c_char,
    buf: *mut libc::stat64,
) -> c_int {
    // SAFETY: forwarded contract; stat64/stat layouts match on x86_64 glibc.
    unsafe { crate::lstat_impl(card, path, buf as *mut libc::stat) }
}

/// # SAFETY
/// `buf` must be null or a valid `*mut libc::stat`.
pub unsafe fn fxstat_impl(
    card: &'static V4l2Card,
    _ver: c_int,
    fd: c_int,
    buf: *mut libc::stat,
) -> c_int {
    // SAFETY: forwarded contract.
    unsafe { crate::fstat_impl(card, fd, buf) }
}

/// # SAFETY
/// `buf` must be null or a valid `*mut libc::stat64`.
pub unsafe fn fxstat64_impl(
    card: &'static V4l2Card,
    _ver: c_int,
    fd: c_int,
    buf: *mut libc::stat64,
) -> c_int {
    // SAFETY: forwarded contract; stat64/stat layouts match on x86_64 glibc.
    unsafe { crate::fstat_impl(card, fd, buf as *mut libc::stat) }
}

/// # SAFETY
/// `pathname` must be null or a valid NUL-terminated string; `buf` must be
/// null or a valid `*mut libc::stat`.
pub unsafe fn fxstatat_impl(
    card: &'static V4l2Card,
    _ver: c_int,
    dirfd: c_int,
    pathname: *const c_char,
    buf: *mut libc::stat,
    flags: c_int,
) -> c_int {
    // SAFETY: forwarded contract.
    unsafe { crate::fstatat_impl(card, dirfd, pathname, buf, flags) }
}

/// # SAFETY
/// `pathname` must be null or a valid NUL-terminated string; `buf` must be
/// null or a valid `*mut libc::stat64`.
pub unsafe fn fxstatat64_impl(
    card: &'static V4l2Card,
    _ver: c_int,
    dirfd: c_int,
    pathname: *const c_char,
    buf: *mut libc::stat64,
    flags: c_int,
) -> c_int {
    // SAFETY: forwarded contract; stat64/stat layouts match on x86_64 glibc.
    unsafe { crate::fstatat_impl(card, dirfd, pathname, buf as *mut libc::stat, flags) }
}

/// # SAFETY
/// `pathname` must be null or a valid NUL-terminated string.
pub unsafe fn open_2_impl(card: &'static V4l2Card, pathname: *const c_char, flags: c_int) -> c_int {
    // SAFETY: forwarded contract; no O_CREAT mode argument exists here.
    unsafe { crate::open_impl(card, pathname, flags, 0) }
}

/// # SAFETY
/// `pathname` must be null or a valid NUL-terminated string.
pub unsafe fn open64_2_impl(
    card: &'static V4l2Card,
    pathname: *const c_char,
    flags: c_int,
) -> c_int {
    // SAFETY: forwarded contract.
    unsafe { crate::open64_impl(card, pathname, flags, 0) }
}

/// # SAFETY
/// `pathname` must be null or a valid NUL-terminated string.
pub unsafe fn openat_2_impl(
    card: &'static V4l2Card,
    dirfd: c_int,
    pathname: *const c_char,
    flags: c_int,
) -> c_int {
    // SAFETY: forwarded contract.
    unsafe { crate::openat_impl(card, dirfd, pathname, flags, 0) }
}

/// # SAFETY
/// `pathname` must be null or a valid NUL-terminated string.
pub unsafe fn openat64_2_impl(
    card: &'static V4l2Card,
    dirfd: c_int,
    pathname: *const c_char,
    flags: c_int,
) -> c_int {
    // SAFETY: forwarded contract.
    unsafe { crate::openat64_impl(card, dirfd, pathname, flags, 0) }
}

// ---------------------------------------------------------------------------
// stat64 / fstat64 / fstatat64 aliases
// ---------------------------------------------------------------------------

/// # SAFETY
/// `path` must be null or a valid NUL-terminated string; `buf` must be null
/// or a valid `*mut libc::stat64`.
pub unsafe fn stat64_impl(
    card: &'static V4l2Card,
    path: *const c_char,
    buf: *mut libc::stat64,
) -> c_int {
    // SAFETY: forwarded contract; stat64/stat layouts match on x86_64 glibc.
    unsafe { crate::stat_impl(card, path, buf as *mut libc::stat) }
}

/// # SAFETY
/// `path` must be null or a valid NUL-terminated string; `buf` must be null
/// or a valid `*mut libc::stat64`.
pub unsafe fn lstat64_impl(
    card: &'static V4l2Card,
    path: *const c_char,
    buf: *mut libc::stat64,
) -> c_int {
    // SAFETY: forwarded contract.
    unsafe { crate::lstat_impl(card, path, buf as *mut libc::stat) }
}

/// # SAFETY
/// `buf` must be null or a valid `*mut libc::stat64`.
pub unsafe fn fstat64_impl(card: &'static V4l2Card, fd: c_int, buf: *mut libc::stat64) -> c_int {
    // SAFETY: forwarded contract.
    unsafe { crate::fstat_impl(card, fd, buf as *mut libc::stat) }
}

/// # SAFETY
/// `pathname` must be null or a valid NUL-terminated string; `buf` must be
/// null or a valid `*mut libc::stat64`.
pub unsafe fn fstatat64_impl(
    card: &'static V4l2Card,
    dirfd: c_int,
    pathname: *const c_char,
    buf: *mut libc::stat64,
    flags: c_int,
) -> c_int {
    // SAFETY: forwarded contract.
    unsafe { crate::fstatat_impl(card, dirfd, pathname, buf as *mut libc::stat, flags) }
}
