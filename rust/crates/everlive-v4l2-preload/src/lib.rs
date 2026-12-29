// SPDX-License-Identifier: GPL-2.0-only
//! LD_PRELOAD interposer for the shared V4L2 virtual-camera engine — port of
//! `tools/libeverlive-core/v4l2/everlive_v4l2_preload.c`.
//!
//! This crate is an rlib that is linked into per-card cdylib crates. It owns
//! the interposition logic (path/sysfs injection, real-symbol resolution via
//! `dlsym(RTLD_NEXT, ...)`, the global lock around the state machine); all
//! V4L2 semantics live in `everlive_core::v4l2::state`.
//!
//! Each per-card cdylib invokes [`export_shims!`] with its card descriptor,
//! which generates the `#[no_mangle] extern "C"` wrappers. The wrappers use
//! **fixed-signature definitions** for the variadic libc entry points
//! (`open`, `openat`, `ioctl`, `v4l2_open`, `v4l2_ioctl`): stable Rust cannot
//! read C varargs (`VaList::arg` is unstable), so the trailing argument is
//! declared explicitly. This is ABI-compatible on x86_64/aarch64 SysV because
//! named arguments arrive in the same registers for variadic and
//! non-variadic calls, and the trailing value is only *used* when the caller
//! actually passed it (POSIX guarantees `mode` is passed iff `O_CREAT`;
//! ioctl arg pointers are always passed for the requests we handle, and for
//! argument-less ioctls the garbage register value is forwarded to the real
//! ioctl exactly as it would be without this shim). The invoking crate must
//! allow the `invalid_runtime_symbol_definitions` lint for this reason.
//!
//! Recursion safety: while the global lock is held, this crate only uses raw
//! syscalls (SYS_mmap/SYS_munmap/SYS_close/SYS_read/SYS_write/SYS_lseek) and
//! the frame store's raw-syscall helpers, so no path can re-enter an
//! interposed symbol that takes the same lock. Real libc symbols are resolved
//! lazily via `dlsym(RTLD_NEXT, ...)` behind `OnceLock`s.
//!
//! Panic safety: every `*_impl` function is reachable from an `extern "C"`
//! wrapper, where a panic would abort the host process. The impl functions
//! therefore avoid panicking operations on user-controlled data.

use std::cell::UnsafeCell;
use std::ffi::{c_char, c_int, c_ulong, c_void, CStr, CString};
use std::ptr::null_mut;
use std::sync::atomic::{AtomicI32, Ordering};
use std::sync::{Mutex, OnceLock};

pub use libc;

use everlive_core::v4l2::card::V4l2Card;
use everlive_core::v4l2::set_errno;
use everlive_core::v4l2::state::V4l2State;

mod interpose;
mod shim_macro;
#[cfg(test)]
mod tests;
pub use interpose::*;

const EVERLIVE_V4L2_MAX_DIRS: usize = 16;

// ---------------------------------------------------------------------------
// Real libc / libv4l2 function pointers (dlsym RTLD_NEXT)
// ---------------------------------------------------------------------------

pub type OpenFn = unsafe extern "C" fn(*const c_char, c_int, ...) -> c_int;
pub type OpenatFn = unsafe extern "C" fn(c_int, *const c_char, c_int, ...) -> c_int;
pub type CloseFn = unsafe extern "C" fn(c_int) -> c_int;
pub type DupFn = unsafe extern "C" fn(c_int) -> c_int;
pub type IoctlFn = unsafe extern "C" fn(c_int, c_ulong, ...) -> c_int;
pub type MmapFn = unsafe extern "C" fn(*mut c_void, usize, c_int, c_int, c_int, i64) -> *mut c_void;
pub type MunmapFn = unsafe extern "C" fn(*mut c_void, usize) -> c_int;
pub type StatFn = unsafe extern "C" fn(*const c_char, *mut libc::stat) -> c_int;
pub type FstatFn = unsafe extern "C" fn(c_int, *mut libc::stat) -> c_int;
pub type FstatatFn = unsafe extern "C" fn(c_int, *const c_char, *mut libc::stat, c_int) -> c_int;
pub type AccessFn = unsafe extern "C" fn(*const c_char, c_int) -> c_int;
pub type OpendirFn = unsafe extern "C" fn(*const c_char) -> *mut libc::DIR;
pub type ReaddirFn = unsafe extern "C" fn(*mut libc::DIR) -> *mut libc::dirent;
pub type ClosedirFn = unsafe extern "C" fn(*mut libc::DIR) -> c_int;
pub type FopenFn = unsafe extern "C" fn(*const c_char, *const c_char) -> *mut libc::FILE;
pub type ReadFn = unsafe extern "C" fn(c_int, *mut c_void, usize) -> isize;
pub type PreadFn = unsafe extern "C" fn(c_int, *mut c_void, usize, i64) -> isize;
pub type ReadChkFn = unsafe extern "C" fn(c_int, *mut c_void, usize, usize) -> isize;
pub type PreadChkFn = unsafe extern "C" fn(c_int, *mut c_void, usize, i64, usize) -> isize;

pub type V4l2OpenFn = unsafe extern "C" fn(*const c_char, c_int, ...) -> c_int;
pub type V4l2FdOpenFn = unsafe extern "C" fn(c_int, c_int) -> c_int;
pub type V4l2CloseFn = unsafe extern "C" fn(c_int) -> c_int;
pub type V4l2DupFn = unsafe extern "C" fn(c_int) -> c_int;
pub type V4l2IoctlFn = unsafe extern "C" fn(c_int, c_ulong, ...) -> c_int;
pub type V4l2ReadFn = unsafe extern "C" fn(c_int, *mut c_void, usize) -> isize;
pub type V4l2MmapFn =
    unsafe extern "C" fn(*mut c_void, usize, c_int, c_int, c_int, i64) -> *mut c_void;
pub type V4l2MunmapFn = unsafe extern "C" fn(*mut c_void, usize) -> c_int;

#[derive(Default)]
pub(crate) struct RealLibc {
    pub open: Option<OpenFn>,
    pub open64: Option<OpenFn>,
    pub openat: Option<OpenatFn>,
    pub openat64: Option<OpenatFn>,
    pub close: Option<CloseFn>,
    pub dup: Option<DupFn>,
    pub ioctl: Option<IoctlFn>,
    pub mmap: Option<MmapFn>,
    pub munmap: Option<MunmapFn>,
    pub stat: Option<StatFn>,
    pub lstat: Option<StatFn>,
    pub fstat: Option<FstatFn>,
    pub fstatat: Option<FstatatFn>,
    pub access: Option<AccessFn>,
    pub opendir: Option<OpendirFn>,
    pub readdir: Option<ReaddirFn>,
    pub closedir: Option<ClosedirFn>,
    pub fopen: Option<FopenFn>,
    pub fopen64: Option<FopenFn>,
    pub read: Option<ReadFn>,
    pub pread: Option<PreadFn>,
    pub read_chk: Option<ReadChkFn>,
    pub pread_chk: Option<PreadChkFn>,
    pub pread64_chk: Option<PreadChkFn>,
}

#[derive(Default)]
pub(crate) struct RealV4l2 {
    pub open: Option<V4l2OpenFn>,
    pub fd_open: Option<V4l2FdOpenFn>,
    pub close: Option<V4l2CloseFn>,
    pub dup: Option<V4l2DupFn>,
    pub ioctl: Option<V4l2IoctlFn>,
    pub read: Option<V4l2ReadFn>,
    pub mmap: Option<V4l2MmapFn>,
    pub munmap: Option<V4l2MunmapFn>,
}

static REAL_LIBC: OnceLock<RealLibc> = OnceLock::new();
static REAL_V4L2: OnceLock<RealV4l2> = OnceLock::new();

/// Resolve one symbol from the next object in the global search order.
///
/// # SAFETY
/// The returned function pointer is only called with arguments matching the
/// real libc prototype; `T` must be the correct fn-pointer type for `name`.
unsafe fn dlsym_next<T>(name: &str) -> Option<T> {
    let c_name = CString::new(name).ok()?;
    // SAFETY: c_name is a valid NUL-terminated string; RTLD_NEXT is valid.
    let p = unsafe { libc::dlsym(libc::RTLD_NEXT, c_name.as_ptr()) };
    if p.is_null() {
        return None;
    }
    debug_assert_eq!(std::mem::size_of::<T>(), std::mem::size_of::<*mut c_void>());
    // SAFETY: dlsym returns a function pointer for `name`; the caller picks
    // the matching fn-pointer type (same size as a data pointer on ELF).
    Some(unsafe { std::mem::transmute_copy(&p) })
}

pub(crate) fn real_libc() -> &'static RealLibc {
    REAL_LIBC.get_or_init(|| {
        // SAFETY: each field type matches the libc prototype of its symbol.
        unsafe {
            RealLibc {
                open: dlsym_next("open"),
                open64: dlsym_next("open64"),
                openat: dlsym_next("openat"),
                openat64: dlsym_next("openat64"),
                close: dlsym_next("close"),
                dup: dlsym_next("dup"),
                ioctl: dlsym_next("ioctl"),
                mmap: dlsym_next("mmap"),
                munmap: dlsym_next("munmap"),
                stat: dlsym_next("stat"),
                lstat: dlsym_next("lstat"),
                fstat: dlsym_next("fstat"),
                fstatat: dlsym_next("fstatat"),
                access: dlsym_next("access"),
                opendir: dlsym_next("opendir"),
                readdir: dlsym_next("readdir"),
                closedir: dlsym_next("closedir"),
                fopen: dlsym_next("fopen"),
                fopen64: dlsym_next("fopen64"),
                read: dlsym_next("read"),
                pread: dlsym_next("pread"),
                read_chk: dlsym_next("__read_chk"),
                pread_chk: dlsym_next("__pread_chk"),
                pread64_chk: dlsym_next("__pread64_chk"),
            }
        }
    })
}

pub(crate) fn real_v4l2() -> &'static RealV4l2 {
    REAL_V4L2.get_or_init(|| {
        real_libc();
        // SAFETY: each field type matches the libv4l2 prototype of its symbol.
        unsafe {
            RealV4l2 {
                open: dlsym_next("v4l2_open"),
                fd_open: dlsym_next("v4l2_fd_open"),
                close: dlsym_next("v4l2_close"),
                dup: dlsym_next("v4l2_dup"),
                ioctl: dlsym_next("v4l2_ioctl"),
                read: dlsym_next("v4l2_read"),
                mmap: dlsym_next("v4l2_mmap"),
                munmap: dlsym_next("v4l2_munmap"),
            }
        }
    })
}

// ---------------------------------------------------------------------------
// Raw syscall helpers (never interposed)
// ---------------------------------------------------------------------------

/// Raw mmap via syscall, bypassing any LD_PRELOAD interposer.
///
/// # SAFETY
/// Arguments follow the mmap(2) contract.
pub(crate) unsafe fn direct_mmap(
    addr: *mut c_void,
    length: usize,
    prot: c_int,
    flags: c_int,
    fd: c_int,
    offset: i64,
) -> *mut c_void {
    // SAFETY: Direct syscall; arguments passed through to the kernel.
    unsafe { libc::syscall(libc::SYS_mmap, addr, length, prot, flags, fd, offset) as *mut c_void }
}

/// Raw close via syscall.
///
/// # SAFETY
/// `fd` must be a valid open file descriptor owned by this process.
pub(crate) unsafe fn raw_close(fd: c_int) -> c_int {
    // SAFETY: Direct syscall; caller guarantees fd ownership.
    unsafe { libc::syscall(libc::SYS_close, fd) as c_int }
}

/// Raw write via syscall.
///
/// # SAFETY
/// `buf` must be readable for `n` bytes; `fd` must be writable.
pub(crate) unsafe fn raw_write(fd: c_int, buf: *const c_void, n: usize) -> isize {
    // SAFETY: Direct syscall; caller guarantees buffer and fd validity.
    unsafe { libc::syscall(libc::SYS_write, fd, buf, n) as isize }
}

/// Raw lseek via syscall.
///
/// # SAFETY
/// `fd` must be a valid open file descriptor.
pub(crate) unsafe fn raw_lseek(fd: c_int, offset: i64, whence: c_int) -> i64 {
    // SAFETY: Direct syscall; caller guarantees fd validity.
    unsafe { libc::syscall(libc::SYS_lseek, fd, offset, whence) as i64 }
}

/// Raw read via syscall.
///
/// # SAFETY
/// `buf` must be writable for `n` bytes; `fd` must be readable.
pub(crate) unsafe fn raw_read(fd: c_int, buf: *mut c_void, n: usize) -> isize {
    // SAFETY: Direct syscall; caller guarantees buffer and fd validity.
    unsafe { libc::syscall(libc::SYS_read, fd, buf, n) as isize }
}

/// Raw pread64 via syscall.
///
/// # SAFETY
/// `buf` must be writable for `n` bytes; `fd` must be readable.
pub(crate) unsafe fn raw_pread64(fd: c_int, buf: *mut c_void, n: usize, offset: i64) -> isize {
    // SAFETY: Direct syscall; caller guarantees buffer and fd validity.
    unsafe { libc::syscall(libc::SYS_pread64, fd, buf, n, offset) as isize }
}

/// Raw munmap via syscall.
///
/// # SAFETY
/// `addr`/`length` must describe a currently mapped region.
pub(crate) unsafe fn raw_munmap(addr: *mut c_void, length: usize) -> c_int {
    // SAFETY: Direct syscall; caller guarantees the region is mapped.
    unsafe { libc::syscall(libc::SYS_munmap, addr, length) as c_int }
}

// ---------------------------------------------------------------------------
// Environment / target filtering
// ---------------------------------------------------------------------------

pub(crate) fn getenv_bytes(key: &str) -> Option<Vec<u8>> {
    let c_key = CString::new(key).ok()?;
    // SAFETY: c_key is a valid NUL-terminated string.
    let p = unsafe { libc::getenv(c_key.as_ptr()) };
    if p.is_null() {
        return None;
    }
    // SAFETY: p is a valid NUL-terminated string returned by getenv.
    Some(unsafe { CStr::from_ptr(p) }.to_bytes().to_vec())
}

/// glibc's `program_invocation_short_name` (the executable basename).
fn program_invocation_short_name() -> Vec<u8> {
    extern "C" {
        static program_invocation_short_name: *const c_char;
    }
    // SAFETY: glibc always defines this symbol; it points to a NUL-terminated
    // string that lives as long as the process.
    unsafe {
        let p = program_invocation_short_name;
        if p.is_null() {
            Vec::new()
        } else {
            CStr::from_ptr(p).to_bytes().to_vec()
        }
    }
}

static TARGET_ALLOWED: AtomicI32 = AtomicI32::new(-1);

/// Port of `shim_target_allowed`: optional per-process opt-in via
/// EVERLIVE_V4L2_TARGET (comma/space/tab separated executable basenames or
/// "*"). Unset = active everywhere (legacy behaviour).
pub(crate) fn shim_target_allowed() -> bool {
    let cached = TARGET_ALLOWED.load(Ordering::Relaxed);
    if cached >= 0 {
        return cached != 0;
    }

    let allowed = match getenv_bytes("EVERLIVE_V4L2_TARGET") {
        None => true,
        Some(list) if list.is_empty() => true,
        Some(list) => {
            let prog = program_invocation_short_name();
            let mut matched = false;
            let mut i = 0;
            while i < list.len() {
                while i < list.len() && (list[i] == b',' || list[i] == b' ' || list[i] == b'\t') {
                    i += 1;
                }
                if i >= list.len() {
                    break;
                }
                let start = i;
                while i < list.len() && list[i] != b',' && list[i] != b' ' && list[i] != b'\t' {
                    i += 1;
                }
                let token = &list[start..i];
                if token == b"*" || token == prog.as_slice() {
                    matched = true;
                    break;
                }
            }
            matched
        }
    };

    TARGET_ALLOWED.store(if allowed { 1 } else { 0 }, Ordering::Relaxed);
    allowed
}

#[cfg(test)]
pub(crate) fn reset_target_allowed() {
    TARGET_ALLOWED.store(-1, Ordering::Relaxed);
}

// ---------------------------------------------------------------------------
// Path matching (pure helpers)
// ---------------------------------------------------------------------------

fn virtual_node_path(card: &V4l2Card, port: u32) -> Option<String> {
    if port >= card.port_count {
        return None;
    }
    Some(format!("/dev/video{}", card.node_base + port))
}

fn virtual_node_name(card: &V4l2Card, port: u32) -> Option<String> {
    if port >= card.port_count {
        return None;
    }
    Some(format!("video{}", card.node_base + port))
}

fn is_virtual_node_name(card: &V4l2Card, name: &[u8]) -> bool {
    for p in 0..card.port_count {
        if let Some(node) = virtual_node_name(card, p) {
            if name == node.as_bytes() {
                return true;
            }
        }
    }
    false
}

/// Port of `match_virtual_video_path`: returns the port or -1.
///
/// # SAFETY
/// `path` must be null or a valid NUL-terminated string.
pub(crate) unsafe fn match_virtual_video_path(card: &V4l2Card, path: *const c_char) -> i32 {
    if path.is_null() || !shim_target_allowed() {
        return -1;
    }
    // SAFETY: path is a valid NUL-terminated string (caller contract).
    let bytes = unsafe { CStr::from_ptr(path) }.to_bytes();
    for p in 0..card.port_count {
        if let (Some(dev), Some(node)) = (virtual_node_path(card, p), virtual_node_name(card, p)) {
            if bytes == dev.as_bytes() || bytes == node.as_bytes() {
                return p as i32;
            }
        }
    }
    -1
}

pub(crate) fn is_sysfs_video_dir(path: &[u8]) -> bool {
    path == b"/sys/class/video4linux"
        || path == b"/sys/class/video4linux/"
        || path == b"/sys/subsystem/video4linux/devices"
        || path == b"/sys/subsystem/video4linux/devices/"
}

// ---------------------------------------------------------------------------
// Fake stat filling
// ---------------------------------------------------------------------------

/// # SAFETY
/// `st` must be null or a valid `*mut libc::stat`.
pub(crate) unsafe fn fill_dir_stat(st: *mut libc::stat, nlink: u64) {
    if st.is_null() {
        return;
    }
    // SAFETY: st is a valid out-pointer (caller contract).
    unsafe {
        std::ptr::write_bytes(st, 0, 1);
        (*st).st_mode = libc::S_IFDIR | 0o755;
        (*st).st_nlink = nlink;
    }
}

/// # SAFETY
/// `st` must be null or a valid `*mut libc::stat`.
pub(crate) unsafe fn fill_file_stat(st: *mut libc::stat) {
    if st.is_null() {
        return;
    }
    // SAFETY: st is a valid out-pointer (caller contract).
    unsafe {
        std::ptr::write_bytes(st, 0, 1);
        (*st).st_mode = libc::S_IFREG | 0o444;
        (*st).st_nlink = 1;
        (*st).st_size = 64;
    }
}

/// Port of `fill_fake_video_stat`.
///
/// # SAFETY
/// `st` must be null or a valid `*mut libc::stat`.
pub(crate) unsafe fn fill_fake_video_stat(
    card: &V4l2Card,
    port: u32,
    st: *mut libc::stat,
) -> c_int {
    if st.is_null() {
        set_errno(libc::EFAULT);
        return -1;
    }
    if port >= card.port_count {
        set_errno(libc::ENOENT);
        return -1;
    }
    // SAFETY: st is a valid out-pointer (checked non-null).
    unsafe {
        std::ptr::write_bytes(st, 0, 1);
        (*st).st_mode = libc::S_IFCHR | 0o666;
        (*st).st_rdev = libc::makedev(81, card.node_base + port);
        (*st).st_nlink = 1;
    }
    0
}

/// Port of `match_virtual_sysfs_stat`: 0 when the path is a virtual sysfs
/// entry (stat filled when `st` is non-null), -1 otherwise.
///
/// # SAFETY
/// `path` must be null or a valid NUL-terminated string; `st` must be null or
/// a valid `*mut libc::stat`.
pub(crate) unsafe fn match_virtual_sysfs_stat(
    card: &V4l2Card,
    path: *const c_char,
    st: *mut libc::stat,
) -> c_int {
    if path.is_null() || !shim_target_allowed() {
        return -1;
    }
    // SAFETY: path is a valid NUL-terminated string (caller contract).
    let mut bytes = unsafe { CStr::from_ptr(path) }.to_bytes();
    // Strip leading "./" components like the C original.
    while bytes.len() >= 2 && bytes[0] == b'.' && bytes[1] == b'/' {
        bytes = &bytes[2..];
    }

    if is_sysfs_video_dir(bytes) {
        // SAFETY: st valid per caller contract.
        unsafe { fill_dir_stat(st, 4) };
        return 0;
    }

    for p in 0..card.port_count {
        let n = card.node_base + p;
        let node = format!("/sys/class/video4linux/video{}", n);
        let prefix = format!("{}/", node);
        if bytes == node.as_bytes() || bytes == prefix.as_bytes() {
            // SAFETY: st valid per caller contract.
            unsafe { fill_dir_stat(st, 2) };
            return 0;
        }
        if bytes.starts_with(prefix.as_bytes()) {
            // SAFETY: st valid per caller contract.
            unsafe { fill_file_stat(st) };
            return 0;
        }

        // libv4l2's media-info helper detects the device type through
        // /sys/dev/char/<major>:<minor>/uevent; expose that alias as well.
        let node = format!("/sys/dev/char/81:{}", n);
        let prefix = format!("{}/", node);
        if bytes == node.as_bytes() || bytes == prefix.as_bytes() {
            // SAFETY: st valid per caller contract.
            unsafe { fill_dir_stat(st, 2) };
            return 0;
        }
        if bytes.starts_with(prefix.as_bytes()) {
            // SAFETY: st valid per caller contract.
            unsafe { fill_file_stat(st) };
            return 0;
        }
    }
    -1
}

/// Port of `open_virtual_sysfs`: synthesize a sysfs attribute file as a
/// memfd. Returns the fd or -1.
///
/// # SAFETY
/// `path` must be null or a valid NUL-terminated string.
pub(crate) unsafe fn open_virtual_sysfs(card: &V4l2Card, path: *const c_char) -> c_int {
    if path.is_null() || !shim_target_allowed() {
        return -1;
    }
    // SAFETY: path is a valid NUL-terminated string (caller contract).
    let bytes = unsafe { CStr::from_ptr(path) }.to_bytes();

    let mut port: i32 = -1;
    let mut attr: &[u8] = b"";
    for p in 0..card.port_count {
        let prefix = format!("/sys/class/video4linux/video{}/", card.node_base + p);
        if bytes.starts_with(prefix.as_bytes()) {
            port = p as i32;
            attr = &bytes[prefix.len()..];
            break;
        }
    }
    if port < 0 {
        for p in 0..card.port_count {
            let prefix = format!("/sys/dev/char/81:{}/", card.node_base + p);
            if bytes.starts_with(prefix.as_bytes()) {
                port = p as i32;
                attr = &bytes[prefix.len()..];
                break;
            }
        }
    }
    if port < 0 {
        return -1;
    }
    let port = port as u32;
    let n = card.node_base + port;

    let content: Vec<u8> = match attr {
        b"uevent" => format!(
            "MAJOR=81\nMINOR={}\nDEVNAME=video{}\nSUBSYSTEM=video4linux\n",
            n, n
        )
        .into_bytes(),
        b"name" => {
            let name = if (port as usize) < card.port_names.len()
                && !card.port_names[port as usize].is_empty()
            {
                card.port_names[port as usize]
            } else {
                card.card_name
            };
            format!("{}\n", name).into_bytes()
        }
        b"dev" => format!("81:{}\n", n).into_bytes(),
        b"index" => format!("{}\n", port).into_bytes(),
        _ => return -1,
    };

    let c_name = b"everlive_v4l2_sysfs\0";
    // SAFETY: c_name is a valid NUL-terminated string.
    let fd = unsafe { libc::memfd_create(c_name.as_ptr() as *const c_char, libc::MFD_CLOEXEC) };
    if fd < 0 {
        return -1;
    }
    // SAFETY: content is readable for content.len() bytes; fd is a fresh
    // memfd owned by us. Raw syscalls avoid interposition recursion.
    let written = unsafe { raw_write(fd, content.as_ptr() as *const c_void, content.len()) };
    if written != content.len() as isize {
        // SAFETY: fd is ours.
        unsafe { raw_close(fd) };
        return -1;
    }
    // SAFETY: fd is ours; SEEK_SET with offset 0.
    unsafe { raw_lseek(fd, 0, libc::SEEK_SET) };
    fd
}

// ---------------------------------------------------------------------------
// Global state (per-DSO; each cdylib links its own copy of this rlib)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Default)]
pub(crate) struct DirTrack {
    pub dirp: *mut libc::DIR,
    pub step: usize,
    pub is_sysfs: bool,
}

pub struct PreloadGlobal {
    card: &'static V4l2Card,
    pub(crate) state: V4l2State,
    pub(crate) dev_dirs: [DirTrack; EVERLIVE_V4L2_MAX_DIRS],
}

// SAFETY: every field is only accessed while the GLOBAL mutex is held (the
// raw DIR* values are used purely as identifiers for tracking, never
// dereferenced by this crate; the buffer pointers inside V4l2State are owned
// by the state machine and only touched under the same lock).
unsafe impl Send for PreloadGlobal {}

impl PreloadGlobal {
    fn new(card: &'static V4l2Card) -> Self {
        PreloadGlobal {
            card,
            state: V4l2State::new(card),
            dev_dirs: [DirTrack::default(); EVERLIVE_V4L2_MAX_DIRS],
        }
    }

    pub(crate) fn find_dir_track(&mut self, dirp: *mut libc::DIR) -> Option<usize> {
        if dirp.is_null() {
            return None;
        }
        self.dev_dirs.iter().position(|t| t.dirp == dirp)
    }
}

static GLOBAL: Mutex<Option<PreloadGlobal>> = Mutex::new(None);

/// Lock-free hint mirroring the open-handle count, so the read()/munmap()
/// fast paths can skip taking the lock when no virtual camera is open (the C
/// original reads its atomic counter the same way). The locked re-check
/// remains authoritative; this is only a pre-filter.
static OPEN_HINT: AtomicI32 = AtomicI32::new(0);

/// Run `f` with the per-DSO global state while holding the global lock,
/// then mirror the open-handle count into the lock-free hint.
pub(crate) fn with_global<R>(
    card: &'static V4l2Card,
    f: impl FnOnce(&mut PreloadGlobal) -> R,
) -> R {
    let mut guard = GLOBAL.lock().unwrap_or_else(|e| e.into_inner());
    let g = guard.get_or_insert_with(|| PreloadGlobal::new(card));
    debug_assert!(std::ptr::eq(g.card, card));
    let r = f(g);
    OPEN_HINT.store(g.state.open_count(), Ordering::Release);
    r
}

pub(crate) fn open_hint() -> i32 {
    OPEN_HINT.load(Ordering::Acquire)
}

// ---------------------------------------------------------------------------
// Directory interposition (opendir / readdir / closedir)
// ---------------------------------------------------------------------------

thread_local! {
    // Mirrors the C `static _Thread_local struct dirent tls_fake_dirent`.
    static TLS_DIRENT: UnsafeCell<libc::dirent> =
        const { UnsafeCell::new(unsafe { std::mem::zeroed() }) };
}

/// Port of `opendir`.
///
/// # SAFETY
/// `name` must be null or a valid NUL-terminated string.
pub unsafe fn opendir_impl(card: &'static V4l2Card, name: *const c_char) -> *mut libc::DIR {
    let real = real_libc();
    let opendir_fn = match real.opendir {
        Some(f) => f,
        None => return null_mut(),
    };

    let (is_sysfs, is_dev) = if name.is_null() {
        (false, false)
    } else {
        // SAFETY: name is a valid NUL-terminated string (caller contract).
        let bytes = unsafe { CStr::from_ptr(name) }.to_bytes();
        (
            is_sysfs_video_dir(bytes),
            bytes == b"/dev" || bytes == b"/dev/",
        )
    };

    // SAFETY: name valid per caller contract; opendir_fn is the real opendir.
    let mut d = unsafe { opendir_fn(name) };
    if d.is_null() && is_sysfs {
        let tmp = b"/tmp\0";
        // SAFETY: tmp is a valid NUL-terminated string.
        d = unsafe { opendir_fn(tmp.as_ptr() as *const c_char) };
    }
    if !d.is_null() && (is_dev || is_sysfs) {
        with_global(card, |g| {
            for t in g.dev_dirs.iter_mut() {
                if t.dirp.is_null() {
                    t.dirp = d;
                    t.step = 0;
                    t.is_sysfs = is_sysfs;
                    break;
                }
            }
        });
    }
    d
}

/// Port of `readdir`.
///
/// # SAFETY
/// `dirp` must be a valid `DIR *` from a real (or interposed) opendir.
pub unsafe fn readdir_impl(card: &'static V4l2Card, dirp: *mut libc::DIR) -> *mut libc::dirent {
    let real = real_libc();
    let readdir_fn = match real.readdir {
        Some(f) => f,
        None => return null_mut(),
    };

    let tracked = with_global(card, |g| g.find_dir_track(dirp).is_some());
    if !tracked {
        // SAFETY: dirp valid per caller contract; readdir_fn is the real one.
        return unsafe { readdir_fn(dirp) };
    }

    // Real readdir runs WITHOUT the lock, like the C original.
    // SAFETY: dirp valid per caller contract.
    let ent = unsafe { readdir_fn(dirp) };

    enum Next {
        Return(*mut libc::dirent),
        Recurse,
        Fake { idx: usize, is_sysfs: bool },
        End,
    }

    let next = with_global(card, |g| {
        let idx = match g.find_dir_track(dirp) {
            Some(i) => i,
            None => return Next::Return(ent),
        };
        if !ent.is_null() {
            // SAFETY: ent is a valid dirent returned by the real readdir.
            let name = unsafe { CStr::from_ptr((*ent).d_name.as_ptr()) }.to_bytes();
            if is_virtual_node_name(card, name) {
                return Next::Recurse;
            }
            return Next::Return(ent);
        }
        let tr = &mut g.dev_dirs[idx];
        if tr.step < card.port_count as usize {
            let fake_idx = tr.step;
            tr.step += 1;
            return Next::Fake {
                idx: fake_idx,
                is_sysfs: tr.is_sysfs,
            };
        }
        Next::End
    });

    match next {
        Next::Return(p) => p,
        // Skip real entries that collide with a virtual node name (the C
        // original recurses into the interposed readdir here).
        Next::Recurse => unsafe { readdir_impl(card, dirp) },
        Next::Fake { idx, is_sysfs } => {
            let dtype: u8 = if is_sysfs { libc::DT_LNK } else { libc::DT_CHR };
            let ino: u64 = (if is_sysfs { 7000 } else { 6000 }) + idx as u64;
            let name = format!("video{}", card.node_base + idx as u32);
            TLS_DIRENT.with(|cell| {
                // SAFETY: the thread-local dirent is exclusively owned by
                // this thread; no other access is live concurrently.
                unsafe {
                    let d = cell.get();
                    std::ptr::write_bytes(d, 0, 1);
                    (*d).d_ino = ino as _;
                    (*d).d_type = dtype;
                    let name_bytes = name.as_bytes();
                    let n = name_bytes.len().min(255);
                    std::ptr::copy_nonoverlapping(
                        name_bytes.as_ptr(),
                        (*d).d_name.as_mut_ptr() as *mut u8,
                        n,
                    );
                    *(*d).d_name.as_mut_ptr().add(n) = 0;
                    d
                }
            })
        }
        Next::End => null_mut(),
    }
}

/// Port of `readdir64` (glibc's `struct dirent64` has the same layout as
/// `struct dirent` on x86_64 Linux, exactly like the C cast).
///
/// # SAFETY
/// `dirp` must be a valid `DIR *`.
pub unsafe fn readdir64_impl(card: &'static V4l2Card, dirp: *mut libc::DIR) -> *mut libc::dirent64 {
    // SAFETY: dirp valid per caller contract.
    unsafe { readdir_impl(card, dirp) as *mut libc::dirent64 }
}

/// Port of `closedir`.
///
/// # SAFETY
/// `dirp` must be a valid `DIR *`.
pub unsafe fn closedir_impl(card: &'static V4l2Card, dirp: *mut libc::DIR) -> c_int {
    let real = real_libc();
    with_global(card, |g| {
        if let Some(i) = g.find_dir_track(dirp) {
            g.dev_dirs[i] = DirTrack::default();
        }
    });
    match real.closedir {
        // SAFETY: dirp valid per caller contract.
        Some(f) => unsafe { f(dirp) },
        None => {
            set_errno(libc::ENOSYS);
            -1
        }
    }
}

// ---------------------------------------------------------------------------
// stat family
// ---------------------------------------------------------------------------

/// Shared stat/lstat path matching.
///
/// # SAFETY
/// `path` must be null or a valid NUL-terminated string; `buf` must be null
/// or a valid `*mut libc::stat`.
pub(crate) unsafe fn stat_path_impl(
    card: &'static V4l2Card,
    path: *const c_char,
    buf: *mut libc::stat,
    real_fn: Option<StatFn>,
) -> c_int {
    // SAFETY: path/buf valid per caller contract.
    let port = unsafe { match_virtual_video_path(card, path) };
    if port >= 0 {
        // SAFETY: buf valid per caller contract.
        return unsafe { fill_fake_video_stat(card, port as u32, buf) };
    }
    // SAFETY: path/buf valid per caller contract.
    if unsafe { match_virtual_sysfs_stat(card, path, buf) } == 0 {
        return 0;
    }
    match real_fn {
        // SAFETY: path/buf valid per caller contract.
        Some(f) => unsafe { f(path, buf) },
        None => {
            set_errno(libc::ENOSYS);
            -1
        }
    }
}

/// # SAFETY
/// `path` must be null or a valid NUL-terminated string; `buf` must be null
/// or a valid `*mut libc::stat`.
pub unsafe fn stat_impl(
    card: &'static V4l2Card,
    path: *const c_char,
    buf: *mut libc::stat,
) -> c_int {
    let real = real_libc();
    // SAFETY: forwarded contract.
    unsafe { stat_path_impl(card, path, buf, real.stat) }
}

/// # SAFETY
/// `path` must be null or a valid NUL-terminated string; `buf` must be null
/// or a valid `*mut libc::stat`.
pub unsafe fn lstat_impl(
    card: &'static V4l2Card,
    path: *const c_char,
    buf: *mut libc::stat,
) -> c_int {
    let real = real_libc();
    // SAFETY: forwarded contract.
    unsafe { stat_path_impl(card, path, buf, real.lstat) }
}

/// # SAFETY
/// `pathname` must be null or a valid NUL-terminated string; `buf` must be
/// null or a valid `*mut libc::stat`.
pub unsafe fn fstatat_impl(
    card: &'static V4l2Card,
    dirfd: c_int,
    pathname: *const c_char,
    buf: *mut libc::stat,
    flags: c_int,
) -> c_int {
    let real = real_libc();
    // SAFETY: pathname/buf valid per caller contract.
    let port = unsafe { match_virtual_video_path(card, pathname) };
    if port >= 0 {
        // SAFETY: buf valid per caller contract.
        return unsafe { fill_fake_video_stat(card, port as u32, buf) };
    }
    // SAFETY: pathname/buf valid per caller contract.
    if unsafe { match_virtual_sysfs_stat(card, pathname, buf) } == 0 {
        return 0;
    }
    match real.fstatat {
        // SAFETY: forwarded contract.
        Some(f) => unsafe { f(dirfd, pathname, buf, flags) },
        None => {
            set_errno(libc::ENOSYS);
            -1
        }
    }
}

/// Port of `fstat`.
///
/// # SAFETY
/// `buf` must be null or a valid `*mut libc::stat`.
pub unsafe fn fstat_impl(card: &'static V4l2Card, fd: c_int, buf: *mut libc::stat) -> c_int {
    let real = real_libc();
    enum Act {
        Fake(u32),
        Real,
    }
    let act = with_global(card, |g| match g.state.find_handle(fd) {
        Some(h) => Act::Fake(h.port),
        None => Act::Real,
    });
    match act {
        // SAFETY: buf valid per caller contract.
        Act::Fake(port) => unsafe { fill_fake_video_stat(card, port, buf) },
        Act::Real => match real.fstat {
            // SAFETY: forwarded contract.
            Some(f) => unsafe { f(fd, buf) },
            None => {
                set_errno(libc::ENOSYS);
                -1
            }
        },
    }
}

/// Port of `access`.
///
/// # SAFETY
/// `pathname` must be null or a valid NUL-terminated string.
pub unsafe fn access_impl(card: &'static V4l2Card, pathname: *const c_char, mode: c_int) -> c_int {
    let real = real_libc();
    // SAFETY: pathname valid per caller contract.
    if unsafe { match_virtual_video_path(card, pathname) } >= 0 {
        return 0;
    }
    // SAFETY: pathname valid per caller contract; null stat pointer is
    // accepted by match_virtual_sysfs_stat.
    if unsafe { match_virtual_sysfs_stat(card, pathname, null_mut()) } == 0 {
        return 0;
    }
    match real.access {
        // SAFETY: forwarded contract.
        Some(f) => unsafe { f(pathname, mode) },
        None => {
            set_errno(libc::ENOSYS);
            -1
        }
    }
}

// ---------------------------------------------------------------------------
// open family
// ---------------------------------------------------------------------------

pub(crate) fn open_virtual_video(card: &'static V4l2Card, port: u32, flags: c_int) -> c_int {
    with_global(card, |g| g.state.open_virtual(port, flags))
}

/// Shared open() logic (port of the C `open`/`open64`/`openat`/`openat64`).
///
/// # SAFETY
/// `pathname` must be null or a valid NUL-terminated string.
pub(crate) unsafe fn open_common(
    card: &'static V4l2Card,
    pathname: *const c_char,
    flags: c_int,
    mode: u32,
    real_fn: Option<OpenFn>,
    real_at_fn: Option<OpenatFn>,
    dirfd: c_int,
) -> c_int {
    // SAFETY: pathname valid per caller contract.
    let port = unsafe { match_virtual_video_path(card, pathname) };
    if port >= 0 {
        return open_virtual_video(card, port as u32, flags);
    }
    // SAFETY: pathname valid per caller contract.
    let sfd = unsafe { open_virtual_sysfs(card, pathname) };
    if sfd >= 0 {
        return sfd;
    }
    // POSIX: mode is only meaningful (and only passed by callers) with
    // O_CREAT; the C original reads it via va_arg only in that case.
    let mode = if flags & libc::O_CREAT != 0 { mode } else { 0 };
    if dirfd >= 0 {
        if let Some(f) = real_at_fn {
            // SAFETY: forwarded contract.
            return unsafe { f(dirfd, pathname, flags, mode) };
        }
    } else if let Some(f) = real_fn {
        // SAFETY: forwarded contract.
        return unsafe { f(pathname, flags, mode) };
    }
    set_errno(libc::ENOSYS);
    -1
}

/// # SAFETY
/// `pathname` must be null or a valid NUL-terminated string.
pub unsafe fn open_impl(
    card: &'static V4l2Card,
    pathname: *const c_char,
    flags: c_int,
    mode: u32,
) -> c_int {
    let real = real_libc();
    // SAFETY: forwarded contract.
    unsafe { open_common(card, pathname, flags, mode, real.open, None, -1) }
}

/// # SAFETY
/// `pathname` must be null or a valid NUL-terminated string.
pub unsafe fn open64_impl(
    card: &'static V4l2Card,
    pathname: *const c_char,
    flags: c_int,
    mode: u32,
) -> c_int {
    let real = real_libc();
    // SAFETY: forwarded contract.
    unsafe { open_common(card, pathname, flags, mode, real.open64, None, -1) }
}

/// # SAFETY
/// `pathname` must be null or a valid NUL-terminated string.
pub unsafe fn openat_impl(
    card: &'static V4l2Card,
    dirfd: c_int,
    pathname: *const c_char,
    flags: c_int,
    mode: u32,
) -> c_int {
    let real = real_libc();
    // SAFETY: forwarded contract.
    unsafe { open_common(card, pathname, flags, mode, None, real.openat, dirfd) }
}

/// # SAFETY
/// `pathname` must be null or a valid NUL-terminated string.
pub unsafe fn openat64_impl(
    card: &'static V4l2Card,
    dirfd: c_int,
    pathname: *const c_char,
    flags: c_int,
    mode: u32,
) -> c_int {
    let real = real_libc();
    // SAFETY: forwarded contract.
    unsafe { open_common(card, pathname, flags, mode, None, real.openat64, dirfd) }
}

/// Port of `fopen` / `fopen64`.
///
/// # SAFETY
/// `pathname` and `mode` must be null or valid NUL-terminated strings.
pub(crate) unsafe fn fopen_common(
    card: &'static V4l2Card,
    pathname: *const c_char,
    mode: *const c_char,
    real_fn: Option<FopenFn>,
    fallback_fn: Option<FopenFn>,
) -> *mut libc::FILE {
    // SAFETY: pathname valid per caller contract.
    let port = unsafe { match_virtual_video_path(card, pathname) };
    if port >= 0 {
        let fd = open_virtual_video(card, port as u32, 0);
        if fd < 0 {
            return null_mut();
        }
        // SAFETY: fd is a fresh virtual fd; mode valid per caller contract.
        let file = unsafe { libc::fdopen(fd, mode) };
        if file.is_null() {
            // SAFETY: fd is ours.
            unsafe { raw_close(fd) };
        }
        return file;
    }
    // SAFETY: pathname valid per caller contract.
    let fd = unsafe { open_virtual_sysfs(card, pathname) };
    if fd >= 0 {
        // SAFETY: fd is a fresh memfd; mode valid per caller contract.
        let file = unsafe { libc::fdopen(fd, mode) };
        if file.is_null() {
            // SAFETY: fd is ours.
            unsafe { raw_close(fd) };
        }
        return file;
    }
    if let Some(f) = real_fn.or(fallback_fn) {
        // SAFETY: forwarded contract.
        return unsafe { f(pathname, mode) };
    }
    null_mut()
}

/// # SAFETY
/// `pathname` and `mode` must be null or valid NUL-terminated strings.
pub unsafe fn fopen_impl(
    card: &'static V4l2Card,
    pathname: *const c_char,
    mode: *const c_char,
) -> *mut libc::FILE {
    let real = real_libc();
    // SAFETY: forwarded contract.
    unsafe { fopen_common(card, pathname, mode, real.fopen, None) }
}

/// # SAFETY
/// `pathname` and `mode` must be null or valid NUL-terminated strings.
pub unsafe fn fopen64_impl(
    card: &'static V4l2Card,
    pathname: *const c_char,
    mode: *const c_char,
) -> *mut libc::FILE {
    let real = real_libc();
    // SAFETY: forwarded contract.
    unsafe { fopen_common(card, pathname, mode, real.fopen64, real.fopen) }
}
