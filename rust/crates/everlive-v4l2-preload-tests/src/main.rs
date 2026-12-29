// SPDX-License-Identifier: GPL-2.0-only
//! everlive-v4l2-preload-helper — Rust port of `tests/test_v4l2_preload.c`.
//!
//! This executable deliberately does not link the interposer
//! (`everlive-v4l2-preload`). The integration test in `tests/preload.rs`
//! executes it with the real cdylibs in `LD_PRELOAD`, once per mode,
//! replicating `tests/run_v4l2_preload.sh`.
//!
//! Like the C original it resolves the libv4l2 entry points
//! (`v4l2_open`/`v4l2_close`/`v4l2_dup`/`v4l2_ioctl`/`v4l2_mmap`/
//! `v4l2_munmap`) via `dlsym(RTLD_DEFAULT, ...)` and calls plain libc
//! `open`/`close`/`read`/`opendir`/`readdir`/`closedir` directly, so both
//! the interposed libc symbols and the chained per-card DSOs are exercised.
//!
//! Frame stores are created through `everlive-core`'s `FrameStore`, which —
//! like the C `everlive_framestore.c` the original links — uses raw
//! `SYS_*` syscalls internally and therefore never recurses into the
//! preloaded shim.

use std::ffi::{CStr, CString};
use std::ptr;
use std::sync::atomic::{AtomicBool, AtomicPtr, Ordering};
use std::sync::{Barrier, OnceLock};

use everlive_core::framestore::{FrameStore, FrameStoreConfig};
use everlive_core::v4l2::abi::*;
use everlive_core::v4l2::{errno, monotonic_now_ns, set_errno};

const TEST_GC573_NODE: &str = "/dev/video63";
const TEST_GC570D_NODE: &str = "/dev/video60";
const TEST_GC570D_NODE2: &str = "/dev/video61";
const TEST_HWSUHD_NODE: &str = "/dev/video64";
const TEST_GC573_BASE: u32 = 0x5000_0000;
const TEST_GC570D_BASE: u32 = 0x4000_0000;
const TEST_HWSUHD_BASE: u32 = 0x6000_0000;

const TEST_GC573_SHM: &str = "/gc573_v4l2_shm";
const TEST_GC570D_SHM: &str = "/gc570d_v4l2_shm";
const TEST_HWSUHD_SHM: &str = "/hwsuhd_v4l2_shm";
const TEST_GC573_BDF: &str = "0000:0a:00.0";
const TEST_GC570D_BDF: &str = "0000:0b:00.0";
const TEST_HWSUHD_BDF: &str = "0000:0c:00.0";
const TEST_FRAME_W: u32 = 640;
const TEST_FRAME_H: u32 = 360;
const TEST_FRAME_BYTES: usize = (TEST_FRAME_W * TEST_FRAME_H * 2) as usize;

// ---------------------------------------------------------------------------
// libv4l2 symbol resolution (dlsym(RTLD_DEFAULT))
// ---------------------------------------------------------------------------

type V4l2OpenFn = unsafe extern "C" fn(*const libc::c_char, libc::c_int, ...) -> libc::c_int;
type V4l2CloseFn = unsafe extern "C" fn(libc::c_int) -> libc::c_int;
type V4l2DupFn = unsafe extern "C" fn(libc::c_int) -> libc::c_int;
type V4l2IoctlFn = unsafe extern "C" fn(libc::c_int, libc::c_ulong, ...) -> libc::c_int;
type V4l2MmapFn = unsafe extern "C" fn(
    *mut libc::c_void,
    usize,
    libc::c_int,
    libc::c_int,
    libc::c_int,
    i64,
) -> *mut libc::c_void;
type V4l2MunmapFn = unsafe extern "C" fn(*mut libc::c_void, usize) -> libc::c_int;

struct V4l2Syms {
    open: V4l2OpenFn,
    close: V4l2CloseFn,
    dup: V4l2DupFn,
    ioctl: V4l2IoctlFn,
    mmap: V4l2MmapFn,
    munmap: V4l2MunmapFn,
}

static SYMS: OnceLock<V4l2Syms> = OnceLock::new();

fn syms() -> &'static V4l2Syms {
    SYMS.get().expect("resolve_v4l2 ran before any mode")
}

impl V4l2Syms {
    /// # SAFETY: forwards the libv4l2 v4l2_open contract.
    unsafe fn open(&self, path: *const libc::c_char, flags: libc::c_int) -> libc::c_int {
        // SAFETY: forwarded contract.
        unsafe { (self.open)(path, flags) }
    }

    /// # SAFETY: forwards the libv4l2 v4l2_close contract.
    unsafe fn close(&self, fd: libc::c_int) -> libc::c_int {
        // SAFETY: forwarded contract.
        unsafe { (self.close)(fd) }
    }

    /// # SAFETY: forwards the libv4l2 v4l2_dup contract.
    unsafe fn dup(&self, fd: libc::c_int) -> libc::c_int {
        // SAFETY: forwarded contract.
        unsafe { (self.dup)(fd) }
    }

    /// # SAFETY: `arg` must be valid for `req` (ioctl contract).
    unsafe fn ioctl<T>(&self, fd: libc::c_int, req: libc::c_ulong, arg: &mut T) -> libc::c_int {
        // SAFETY: forwarded contract; `arg` is a valid pointer for `req`.
        unsafe { (self.ioctl)(fd, req, arg as *mut T as *mut libc::c_void) }
    }

    /// # SAFETY: forwards the mmap(2) contract.
    unsafe fn mmap(
        &self,
        addr: *mut libc::c_void,
        length: usize,
        prot: libc::c_int,
        flags: libc::c_int,
        fd: libc::c_int,
        offset: i64,
    ) -> *mut libc::c_void {
        // SAFETY: forwarded contract.
        unsafe { (self.mmap)(addr, length, prot, flags, fd, offset) }
    }

    /// # SAFETY: forwards the munmap(2) contract.
    unsafe fn munmap(&self, addr: *mut libc::c_void, length: usize) -> libc::c_int {
        // SAFETY: forwarded contract.
        unsafe { (self.munmap)(addr, length) }
    }
}

fn resolve_v4l2() -> bool {
    macro_rules! sym {
        ($name:literal, $t:ty) => {{
            // SAFETY: dlsym(RTLD_DEFAULT) with a valid NUL-terminated name.
            let p = unsafe {
                libc::dlsym(
                    libc::RTLD_DEFAULT,
                    concat!($name, "\0").as_ptr() as *const libc::c_char,
                )
            };
            if p.is_null() {
                return false;
            }
            // SAFETY: POSIX specifies dlsym returns the function's address
            // for function symbols; `$t` is that function's pointer type.
            unsafe { std::mem::transmute::<*mut libc::c_void, $t>(p) }
        }};
    }
    let s = V4l2Syms {
        open: sym!("v4l2_open", V4l2OpenFn),
        close: sym!("v4l2_close", V4l2CloseFn),
        dup: sym!("v4l2_dup", V4l2DupFn),
        ioctl: sym!("v4l2_ioctl", V4l2IoctlFn),
        mmap: sym!("v4l2_mmap", V4l2MmapFn),
        munmap: sym!("v4l2_munmap", V4l2MunmapFn),
    };
    // All six resolved (the macro returns false on any null).
    let _ = SYMS.set(s);
    true
}

// ---------------------------------------------------------------------------
// CHECK macros (port of the C CHECK / THREAD_CHECK)
// ---------------------------------------------------------------------------

macro_rules! check {
    ($cond:expr) => {
        if !($cond) {
            eprintln!("FAIL {}:{}: {}", file!(), line!(), stringify!($cond));
            return 1;
        }
    };
}

fn thread_fail(failed: &AtomicBool, cond: &str, file: &str, line: u32) {
    eprintln!("FAIL {}:{}: {}", file, line, cond);
    failed.store(true, Ordering::SeqCst);
}

macro_rules! thread_check {
    ($cond:expr, $failed:expr) => {
        if !($cond) {
            thread_fail($failed, stringify!($cond), file!(), line!());
            return;
        }
    };
}

// ---------------------------------------------------------------------------
// Shared helpers
// ---------------------------------------------------------------------------

/// Count entries in /proc/self/fd (opendir/readdir are interposed and pass
/// through for non-card paths). Returns 1 on failure, like the C original.
fn count_open_fds() -> i32 {
    // SAFETY: valid NUL-terminated path.
    let dir = unsafe { libc::opendir(b"/proc/self/fd\0".as_ptr() as *const libc::c_char) };
    check!(!dir.is_null());
    let mut count = 0;
    loop {
        // SAFETY: dir is a valid DIR*.
        let ent = unsafe { libc::readdir(dir) };
        if ent.is_null() {
            break;
        }
        // SAFETY: ent is a valid dirent returned by readdir.
        let name = unsafe { CStr::from_ptr((*ent).d_name.as_ptr()) };
        if name.to_bytes() != b"." && name.to_bytes() != b".." {
            count += 1;
        }
    }
    // SAFETY: dir is a valid DIR*.
    check!(unsafe { libc::closedir(dir) } == 0);
    count
}

fn c_path(s: &str) -> CString {
    CString::new(s).expect("test paths contain no NUL")
}

fn set_format(fd: i32, width: u32, height: u32) -> i32 {
    let pix = v4l2_pix_format {
        width,
        height,
        pixelformat: V4L2_PIX_FMT_YUYV,
        ..Default::default()
    };
    let mut fmt = v4l2_format {
        type_: V4L2_BUF_TYPE_VIDEO_CAPTURE,
        fmt: v4l2_format_union { pix },
    };
    // SAFETY: fmt is a valid v4l2_format for VIDIOC_S_FMT.
    check!(unsafe { syms().ioctl(fd, VIDIOC_S_FMT as libc::c_ulong, &mut fmt) } == 0);
    0
}

fn request_buffers(fd: i32, count: u32) -> i32 {
    let mut rb = v4l2_requestbuffers {
        count,
        type_: V4L2_BUF_TYPE_VIDEO_CAPTURE,
        memory: V4L2_MEMORY_MMAP,
        ..Default::default()
    };
    // SAFETY: rb is a valid v4l2_requestbuffers for VIDIOC_REQBUFS.
    check!(unsafe { syms().ioctl(fd, VIDIOC_REQBUFS as libc::c_ulong, &mut rb) } == 0);
    check!(rb.count == count);
    0
}

fn query_cookie(fd: i32, index: u32, cookie: &mut u32, length: &mut u32) -> i32 {
    let mut buf = v4l2_buffer {
        index,
        type_: V4L2_BUF_TYPE_VIDEO_CAPTURE,
        memory: V4L2_MEMORY_MMAP,
        ..Default::default()
    };
    // SAFETY: buf is a valid v4l2_buffer for VIDIOC_QUERYBUF.
    check!(unsafe { syms().ioctl(fd, VIDIOC_QUERYBUF as libc::c_ulong, &mut buf) } == 0);
    // SAFETY: the offset union member is valid for V4L2_MEMORY_MMAP.
    *cookie = unsafe { buf.m.offset };
    *length = buf.length;
    0
}

fn check_driver(fd: i32, driver: &str) -> i32 {
    // SAFETY: v4l2_capability is POD; all-zero is valid.
    let mut cap: v4l2_capability = unsafe { std::mem::zeroed() };
    // SAFETY: cap is a valid out-pointer for VIDIOC_QUERYCAP.
    check!(unsafe { syms().ioctl(fd, VIDIOC_QUERYCAP as libc::c_ulong, &mut cap) } == 0);
    check!(c_str_field(&cap.driver) == driver);
    0
}

fn check_querycap_bdf(fd: i32, expected: &str) -> i32 {
    // SAFETY: v4l2_capability is POD; all-zero is valid.
    let mut cap: v4l2_capability = unsafe { std::mem::zeroed() };
    // SAFETY: cap is a valid out-pointer for VIDIOC_QUERYCAP.
    check!(unsafe { syms().ioctl(fd, VIDIOC_QUERYCAP as libc::c_ulong, &mut cap) } == 0);
    check!(c_str_field(&cap.bus_info) == expected);
    0
}

fn c_str_field(bytes: &[u8]) -> &str {
    let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    std::str::from_utf8(&bytes[..end]).unwrap_or("")
}

fn set_pacing(fd: i32) -> i32 {
    let capture = v4l2_captureparm {
        timeperframe: v4l2_fract {
            numerator: 1,
            denominator: 1,
        },
        ..Default::default()
    };
    let mut parm = v4l2_streamparm {
        type_: V4L2_BUF_TYPE_VIDEO_CAPTURE,
        parm: v4l2_streamparm_union { capture },
    };
    // SAFETY: parm is a valid v4l2_streamparm for VIDIOC_S_PARM.
    check!(unsafe { syms().ioctl(fd, VIDIOC_S_PARM as libc::c_ulong, &mut parm) } == 0);
    0
}

fn queue_buffer(fd: i32, index: u32) -> i32 {
    let mut buf = v4l2_buffer {
        index,
        type_: V4L2_BUF_TYPE_VIDEO_CAPTURE,
        memory: V4L2_MEMORY_MMAP,
        ..Default::default()
    };
    // SAFETY: buf is a valid v4l2_buffer for VIDIOC_QBUF.
    check!(unsafe { syms().ioctl(fd, VIDIOC_QBUF as libc::c_ulong, &mut buf) } == 0);
    0
}

fn stream_on(fd: i32) -> i32 {
    let mut type_ = V4L2_BUF_TYPE_VIDEO_CAPTURE;
    // SAFETY: type_ is a valid enum v4l2_buf_type pointer for STREAMON.
    check!(unsafe { syms().ioctl(fd, VIDIOC_STREAMON as libc::c_ulong, &mut type_) } == 0);
    0
}

fn stream_off(fd: i32) -> i32 {
    let mut type_ = V4L2_BUF_TYPE_VIDEO_CAPTURE;
    // SAFETY: type_ is a valid enum v4l2_buf_type pointer for STREAMOFF.
    check!(unsafe { syms().ioctl(fd, VIDIOC_STREAMOFF as libc::c_ulong, &mut type_) } == 0);
    0
}

// ---------------------------------------------------------------------------
// Concurrent lazy initialization
// ---------------------------------------------------------------------------

fn run_init() -> i32 {
    const THREADS: usize = 8;
    let failed = AtomicBool::new(false);
    let barrier = Barrier::new(THREADS);
    let null = b"/dev/null\0";

    std::thread::scope(|s| {
        for _ in 0..THREADS {
            let failed = &failed;
            let barrier = &barrier;
            s.spawn(move || {
                barrier.wait();
                for _ in 0..16 {
                    // Plain libc open/close: interposed by the preloaded DSO.
                    // SAFETY: valid path and flags.
                    let fd =
                        unsafe { libc::open(null.as_ptr() as *const libc::c_char, libc::O_RDONLY) };
                    thread_check!(fd >= 0, failed);
                    // SAFETY: fd is a valid open descriptor.
                    thread_check!(unsafe { libc::close(fd) } == 0, failed);

                    // SAFETY: valid path; v4l2_open forwards to the real open
                    // for non-card paths.
                    let fd = unsafe {
                        syms().open(null.as_ptr() as *const libc::c_char, libc::O_RDONLY)
                    };
                    thread_check!(fd >= 0, failed);
                    // SAFETY: fd is a valid open descriptor.
                    thread_check!(unsafe { syms().close(fd) } == 0, failed);
                }
            });
        }
    });
    check!(!failed.load(Ordering::SeqCst));
    0
}

// ---------------------------------------------------------------------------
// Thread-local synthetic dirent storage (GC570D has video60 and video61)
// ---------------------------------------------------------------------------

fn find_name(dir: *mut libc::DIR, name: &str) -> *mut libc::dirent {
    for _ in 0..100000 {
        // SAFETY: dir is a valid DIR*.
        let ent = unsafe { libc::readdir(dir) };
        if ent.is_null() {
            return ptr::null_mut();
        }
        // SAFETY: ent is a valid dirent returned by readdir.
        let d_name = unsafe { CStr::from_ptr((*ent).d_name.as_ptr()) };
        if d_name.to_bytes() == name.as_bytes() {
            return ent;
        }
    }
    ptr::null_mut()
}

fn dirent_thread(
    after_open: &Barrier,
    after_first: &Barrier,
    after_second: &Barrier,
    second_port: bool,
    failed: &AtomicBool,
) -> usize {
    // SAFETY: valid NUL-terminated path.
    let dir = unsafe { libc::opendir(b"/dev\0".as_ptr() as *const libc::c_char) };
    if dir.is_null() {
        thread_fail(failed, "opendir(/dev) != NULL", file!(), line!());
        return 0;
    }
    after_open.wait();
    let ent = find_name(dir, "video60");
    if ent.is_null() {
        thread_fail(failed, "find_name(video60) != NULL", file!(), line!());
        return 0;
    }
    let mut saved = 0usize;
    if !second_port {
        saved = ent as usize;
    }
    after_first.wait();
    if second_port {
        let ent = find_name(dir, "video61");
        if ent.is_null() {
            thread_fail(failed, "find_name(video61) != NULL", file!(), line!());
            return 0;
        }
        saved = ent as usize;
    }
    after_second.wait();
    // SAFETY: dir is a valid DIR*.
    if unsafe { libc::closedir(dir) } != 0 {
        thread_fail(failed, "closedir(dir) == 0", file!(), line!());
        return 0;
    }
    saved
}

fn run_dirent() -> i32 {
    let failed = AtomicBool::new(false);
    let after_open = Barrier::new(2);
    let after_first = Barrier::new(2);
    let after_second = Barrier::new(2);

    let (saved0, saved1) = std::thread::scope(|s| {
        let f = &failed;
        let h0 = s.spawn(|| dirent_thread(&after_open, &after_first, &after_second, false, f));
        let h1 = s.spawn(|| dirent_thread(&after_open, &after_first, &after_second, true, f));
        (h0.join().unwrap_or(0), h1.join().unwrap_or(0))
    });

    check!(!failed.load(Ordering::SeqCst));
    check!(saved0 != 0);
    check!(saved1 != 0);
    check!(saved0 != saved1);
    // SAFETY: both pointers are TLS dirent buffers of their (joined)
    // threads, still readable here; each thread performed no readdir after
    // saving, so the contents are unchanged.
    let name0 = unsafe { CStr::from_ptr((*(saved0 as *const libc::dirent)).d_name.as_ptr()) };
    let name1 = unsafe { CStr::from_ptr((*(saved1 as *const libc::dirent)).d_name.as_ptr()) };
    check!(name0.to_bytes() == b"video60");
    check!(name1.to_bytes() == b"video61");
    0
}

// ---------------------------------------------------------------------------
// GC573 + GC570D / HWSUHD + GC570D co-load with isolated mmap_base ranges
// ---------------------------------------------------------------------------

fn run_coload(peer: &str) -> i32 {
    let use_hwsuhd = peer == "hwsuhd";
    let peer_node = if use_hwsuhd {
        TEST_HWSUHD_NODE
    } else {
        TEST_GC573_NODE
    };
    let peer_driver = if use_hwsuhd {
        "hwsuhd-user"
    } else {
        "gc573-user"
    };
    let peer_base = if use_hwsuhd {
        TEST_HWSUHD_BASE
    } else {
        TEST_GC573_BASE
    };
    const PATTERN_A: u8 = 0xa5;
    const PATTERN_B: u8 = 0x5a;

    let node_a = c_path(peer_node);
    let node_b = c_path(TEST_GC570D_NODE);
    let node_b2 = c_path(TEST_GC570D_NODE2);
    // SAFETY: valid paths; v4l2_open chains to the owning DSO.
    let fd_a = unsafe { syms().open(node_a.as_ptr(), libc::O_RDWR) };
    let fd_b = unsafe { syms().open(node_b.as_ptr(), libc::O_RDWR) };
    let fd_b2 = unsafe { syms().open(node_b2.as_ptr(), libc::O_RDWR) };
    check!(fd_a >= 0 && fd_b >= 0 && fd_b2 >= 0);
    check!(fd_a != fd_b && fd_a != fd_b2 && fd_b != fd_b2);
    check!(check_driver(fd_a, peer_driver) == 0);
    check!(check_driver(fd_b, "gc570d-user") == 0);
    check!(check_driver(fd_b2, "gc570d-user") == 0);
    check!(set_format(fd_a, 640, 360) == 0);
    check!(set_format(fd_b, 640, 360) == 0);
    check!(set_format(fd_b2, 640, 360) == 0);
    check!(request_buffers(fd_a, 3) == 0);
    check!(request_buffers(fd_b, 3) == 0);
    check!(request_buffers(fd_b2, 2) == 0);

    let mut cookie_a = 0u32;
    let mut cookie_b = 0u32;
    let mut len_a = 0u32;
    let mut len_b = 0u32;
    check!(query_cookie(fd_a, 0, &mut cookie_a, &mut len_a) == 0);
    check!(cookie_a == peer_base);
    check!(query_cookie(fd_b, 0, &mut cookie_b, &mut len_b) == 0);
    check!(cookie_b == TEST_GC570D_BASE);

    if !use_hwsuhd {
        // GC573 and GC570D use disjoint mmap_base ranges even across buffers.
        check!(query_cookie(fd_a, 1, &mut cookie_a, &mut len_a) == 0);
        check!(query_cookie(fd_b, 2, &mut cookie_b, &mut len_b) == 0);
        check!(cookie_a == peer_base + 0x0200_0000);
        check!(cookie_b == TEST_GC570D_BASE + 2 * 0x0080_0000);
        check!(cookie_a != cookie_b);
    } else {
        check!(query_cookie(fd_a, 1, &mut cookie_a, &mut len_a) == 0);
        check!(query_cookie(fd_b, 1, &mut cookie_b, &mut len_b) == 0);
        check!(cookie_a == peer_base + 0x0200_0000);
        check!(cookie_b == TEST_GC570D_BASE + 0x0080_0000);
        check!(cookie_a != cookie_b);
    }

    // Unaligned offset must be rejected with EINVAL.
    set_errno(0);
    // SAFETY: mmap contract; fd_a is a virtual fd of the peer card.
    let bad = unsafe {
        syms().mmap(
            ptr::null_mut(),
            len_a as usize,
            libc::PROT_READ | libc::PROT_WRITE,
            libc::MAP_SHARED,
            fd_a,
            peer_base as i64 + 1,
        )
    };
    check!(bad == libc::MAP_FAILED);
    check!(errno() == libc::EINVAL);

    // SAFETY: mmap contract; cookies came from QUERYBUF.
    let map_a = unsafe {
        syms().mmap(
            ptr::null_mut(),
            len_a as usize,
            libc::PROT_READ | libc::PROT_WRITE,
            libc::MAP_SHARED,
            fd_a,
            cookie_a as i64,
        )
    };
    check!(map_a != libc::MAP_FAILED);
    // SAFETY: mmap contract; cookies came from QUERYBUF.
    let map_b = unsafe {
        syms().mmap(
            ptr::null_mut(),
            len_b as usize,
            libc::PROT_READ | libc::PROT_WRITE,
            libc::MAP_SHARED,
            fd_b,
            cookie_b as i64,
        )
    };
    check!(map_b != libc::MAP_FAILED);
    check!(map_a != map_b);

    // SAFETY: both mappings are valid for at least len_* bytes (>= 4096).
    unsafe {
        ptr::write_bytes(map_a as *mut u8, PATTERN_A, 4096);
        ptr::write_bytes(map_b as *mut u8, PATTERN_B, 4096);
    }
    for i in 0..4096usize {
        // SAFETY: within both mappings.
        check!(unsafe { *(map_a as *const u8).add(i) } == PATTERN_A);
        // SAFETY: within both mappings.
        check!(unsafe { *(map_b as *const u8).add(i) } == PATTERN_B);
    }

    // SAFETY: fd_a is a valid virtual fd.
    check!(unsafe { syms().close(fd_a) } == 0);
    for i in 0..4096usize {
        // SAFETY: map_b stays valid after the peer fd closed.
        check!(unsafe { *(map_b as *const u8).add(i) } == PATTERN_B);
    }
    check!(query_cookie(fd_b, 0, &mut cookie_b, &mut len_b) == 0);
    check!(cookie_b == TEST_GC570D_BASE);
    // SAFETY: map_b/len_b came from a successful mmap.
    check!(unsafe { syms().munmap(map_b, len_b as usize) } == 0);
    // SAFETY: valid virtual fds.
    check!(unsafe { syms().close(fd_b2) } == 0);
    check!(unsafe { syms().close(fd_b) } == 0);
    0
}

// ---------------------------------------------------------------------------
// v4l2_dup table exhaustion must not leak the pre-created descriptor
// ---------------------------------------------------------------------------

fn run_dup() -> i32 {
    const HANDLE_LIMIT: usize = 64;
    let node = c_path(TEST_GC573_NODE);

    let baseline = count_open_fds();
    // SAFETY: valid path.
    let fd = unsafe { syms().open(node.as_ptr(), libc::O_RDWR) };
    check!(fd >= 0);
    // SAFETY: fd is a valid virtual fd.
    let dupfd = unsafe { syms().dup(fd) };
    check!(dupfd >= 0);
    // SAFETY: valid virtual fds.
    check!(unsafe { syms().close(dupfd) } == 0);
    check!(unsafe { syms().close(fd) } == 0);
    check!(count_open_fds() == baseline);

    let mut fds = [0; HANDLE_LIMIT];
    for slot in fds.iter_mut() {
        // SAFETY: valid path.
        *slot = unsafe { syms().open(node.as_ptr(), libc::O_RDWR) };
        check!(*slot >= 0);
    }
    check!(count_open_fds() == baseline + HANDLE_LIMIT as i32);

    set_errno(0);
    // SAFETY: fds[0] is a valid virtual fd; the handle table is full.
    check!(unsafe { syms().dup(fds[0]) } == -1);
    check!(errno() == libc::EMFILE);
    check!(count_open_fds() == baseline + HANDLE_LIMIT as i32);

    for slot in fds.iter() {
        // SAFETY: valid virtual fds.
        check!(unsafe { syms().close(*slot) } == 0);
    }
    check!(count_open_fds() == baseline);
    0
}

// ---------------------------------------------------------------------------
// Live frame-store + QUERYCAP regression (deadlock on interposed fstat)
// ---------------------------------------------------------------------------

/// SHM names published for the SIGALRM cleanup handler (leaked CStrings,
/// written before the alarm is armed, read-only afterwards).
static ALARM_NAMES: [AtomicPtr<libc::c_char>; 3] = [
    AtomicPtr::new(ptr::null_mut()),
    AtomicPtr::new(ptr::null_mut()),
    AtomicPtr::new(ptr::null_mut()),
];
static ALARM_CREATED: [AtomicBool; 3] = [
    AtomicBool::new(false),
    AtomicBool::new(false),
    AtomicBool::new(false),
];

/// Clean /dev/shm even when the regression deadlocks: shm_unlink(2) is
/// async-signal-safe and does not take the shim mutex.
extern "C" fn framestore_alarm(_sig: libc::c_int) {
    for i in 0..3 {
        if ALARM_CREATED[i].load(Ordering::Relaxed) {
            let p = ALARM_NAMES[i].load(Ordering::Relaxed);
            if !p.is_null() {
                // SAFETY: p is a leaked NUL-terminated shm name.
                unsafe { libc::shm_unlink(p) };
            }
        }
    }
    let msg = b"FAIL: v4l2 framestore test timed out (possible deadlock)\n";
    // SAFETY: static buffer, stderr fd; best-effort diagnostic.
    unsafe {
        libc::write(
            libc::STDERR_FILENO,
            msg.as_ptr() as *const libc::c_void,
            msg.len(),
        )
    };
    // SAFETY: _exit is async-signal-safe.
    unsafe { libc::_exit(124) }
}

/// Cleanup guard mirroring the C `atexit(framestore_cleanup)`: destroys the
/// stores (FrameStore's Drop mirrors everlive_framestore_destroy) and
/// unlinks every store this process created.
struct StoreGuard {
    names: [String; 3],
    created: [bool; 3],
    stores: [Option<Box<FrameStore>>; 3],
}

impl Drop for StoreGuard {
    fn drop(&mut self) {
        for i in 0..3 {
            // Destroy first (Drop runs the destroy semantics), then unlink.
            self.stores[i].take();
            if self.created[i] {
                if let Ok(c) = CString::new(self.names[i].as_str()) {
                    // SAFETY: c is a valid NUL-terminated shm name.
                    unsafe { libc::shm_unlink(c.as_ptr()) };
                }
            }
        }
    }
}

fn resolve_test_shm(env_key: &str, fallback: &str) -> String {
    if let Ok(val) = std::env::var(env_key) {
        let b = val.as_bytes();
        if b.len() >= 2 && b[0] == b'/' && !val[1..].contains('/') {
            return val;
        }
    }
    fallback.to_string()
}

fn create_test_store(name: &str, bdf: &str) -> Option<Box<FrameStore>> {
    let cfg = FrameStoreConfig {
        name,
        pci_bdf: Some(bdf),
        port_count: 2,
        slot_count: 3,
        frame_stride: 1920 * 1080 * 2,
    };
    FrameStore::create(&cfg)
}

fn run_live_node(node: &str, expected_bdf: &str) -> i32 {
    let c_node = c_path(node);
    // O_NONBLOCK must reach the virtual open for DQBUF.
    // SAFETY: valid path.
    let fd = unsafe { syms().open(c_node.as_ptr(), libc::O_RDWR | libc::O_NONBLOCK) };
    check!(fd >= 0);

    // The old shim deadlocked here while the frame store was attached.
    check!(check_querycap_bdf(fd, expected_bdf) == 0);
    check!(set_format(fd, TEST_FRAME_W, TEST_FRAME_H) == 0);
    // 1 s interval keeps the second non-blocking DQBUF deterministic.
    check!(set_pacing(fd) == 0);
    check!(request_buffers(fd, 2) == 0);
    check!(queue_buffer(fd, 0) == 0);
    check!(stream_on(fd) == 0);

    // Let the timerfd arm so the first dequeue observes a ready frame.
    // SAFETY: usleep with a valid duration.
    unsafe { libc::usleep(30000) };

    let mut buf = v4l2_buffer {
        type_: V4L2_BUF_TYPE_VIDEO_CAPTURE,
        memory: V4L2_MEMORY_MMAP,
        ..Default::default()
    };
    // SAFETY: buf is a valid v4l2_buffer for VIDIOC_DQBUF.
    check!(unsafe { syms().ioctl(fd, VIDIOC_DQBUF as libc::c_ulong, &mut buf) } == 0);
    check!(buf.index == 0);

    check!(queue_buffer(fd, 0) == 0);

    // No frame tick is pending; a non-blocking DQBUF must not sleep.
    // (The C original reuses the dirty `buf` here; so do we.)
    set_errno(0);
    let started = monotonic_now_ns() as i64;
    // SAFETY: buf is a valid v4l2_buffer for VIDIOC_DQBUF.
    check!(unsafe { syms().ioctl(fd, VIDIOC_DQBUF as libc::c_ulong, &mut buf) } == -1);
    let elapsed = monotonic_now_ns() as i64 - started;
    check!(errno() == libc::EAGAIN);
    check!(elapsed < 100_000_000);

    // Plain read() is interposed and must return one complete frame.
    let mut frame = vec![0xaau8; TEST_FRAME_BYTES];
    // SAFETY: frame is writable for TEST_FRAME_BYTES; fd is a virtual fd.
    let nread = unsafe {
        libc::read(
            fd,
            frame.as_mut_ptr() as *mut libc::c_void,
            TEST_FRAME_BYTES,
        )
    };
    check!(nread == TEST_FRAME_BYTES as isize);

    check!(stream_off(fd) == 0);
    // SAFETY: fd is a valid virtual fd.
    check!(unsafe { syms().close(fd) } == 0);
    0
}

fn run_concurrent_live_pair(node_a: &str, bdf_a: &str, node_b: &str, bdf_b: &str) -> i32 {
    let c_a = c_path(node_a);
    let c_b = c_path(node_b);
    // SAFETY: valid paths.
    let fd_a = unsafe { syms().open(c_a.as_ptr(), libc::O_RDWR | libc::O_NONBLOCK) };
    let fd_b = unsafe { syms().open(c_b.as_ptr(), libc::O_RDWR | libc::O_NONBLOCK) };
    check!(fd_a >= 0 && fd_b >= 0 && fd_a != fd_b);

    check!(check_querycap_bdf(fd_a, bdf_a) == 0);
    check!(check_querycap_bdf(fd_b, bdf_b) == 0);
    check!(set_format(fd_a, TEST_FRAME_W, TEST_FRAME_H) == 0);
    check!(set_format(fd_b, TEST_FRAME_W, TEST_FRAME_H) == 0);
    check!(set_pacing(fd_a) == 0);
    check!(set_pacing(fd_b) == 0);
    check!(request_buffers(fd_a, 2) == 0);
    check!(request_buffers(fd_b, 2) == 0);
    check!(queue_buffer(fd_a, 0) == 0);
    check!(queue_buffer(fd_b, 0) == 0);
    check!(stream_on(fd_a) == 0);
    check!(stream_on(fd_b) == 0);

    // SAFETY: usleep with a valid duration.
    unsafe { libc::usleep(30000) };

    let mut buf = v4l2_buffer {
        type_: V4L2_BUF_TYPE_VIDEO_CAPTURE,
        memory: V4L2_MEMORY_MMAP,
        ..Default::default()
    };
    // SAFETY: buf is a valid v4l2_buffer for VIDIOC_DQBUF.
    check!(unsafe { syms().ioctl(fd_a, VIDIOC_DQBUF as libc::c_ulong, &mut buf) } == 0);

    let mut buf = v4l2_buffer {
        type_: V4L2_BUF_TYPE_VIDEO_CAPTURE,
        memory: V4L2_MEMORY_MMAP,
        ..Default::default()
    };
    // SAFETY: buf is a valid v4l2_buffer for VIDIOC_DQBUF.
    check!(unsafe { syms().ioctl(fd_b, VIDIOC_DQBUF as libc::c_ulong, &mut buf) } == 0);

    check!(stream_off(fd_a) == 0);
    check!(stream_off(fd_b) == 0);
    // SAFETY: valid virtual fds.
    check!(unsafe { syms().close(fd_a) } == 0);
    check!(unsafe { syms().close(fd_b) } == 0);
    0
}

fn run_framestore(target: &str) -> i32 {
    let want_gc573 = target.contains("gc573");
    let want_gc570d = target.contains("gc570d");
    let want_hwsuhd = target.contains("hwsuhd");
    check!(want_gc573 || want_gc570d || want_hwsuhd);

    let names = [
        resolve_test_shm("EVERLIVE_SHM_GC573", TEST_GC573_SHM),
        resolve_test_shm("EVERLIVE_SHM_GC570D", TEST_GC570D_SHM),
        resolve_test_shm("EVERLIVE_SHM_HWSUHD", TEST_HWSUHD_SHM),
    ];

    // Publish the names to the signal handler before arming the alarm.
    for (i, name) in names.iter().enumerate() {
        let leaked: &'static CStr =
            Box::leak(CString::new(name.as_str()).unwrap().into_boxed_c_str());
        ALARM_NAMES[i].store(leaked.as_ptr() as *mut libc::c_char, Ordering::Relaxed);
    }

    // Register the timeout cleanup before anything can fail so /dev/shm
    // stays clean even on a deadlock.
    // SAFETY: framestore_alarm has the C signal-handler signature.
    let prev = unsafe { libc::signal(libc::SIGALRM, framestore_alarm as *const () as usize) };
    check!(prev != usize::MAX);
    // SAFETY: alarm with a valid duration.
    unsafe { libc::alarm(5) };

    let mut guard = StoreGuard {
        names,
        created: [false; 3],
        stores: [None, None, None],
    };

    if want_gc573 {
        guard.created[0] = true;
        ALARM_CREATED[0].store(true, Ordering::Relaxed);
        guard.stores[0] = create_test_store(&guard.names[0], TEST_GC573_BDF);
        check!(guard.stores[0].is_some());
    }
    if want_gc570d {
        guard.created[1] = true;
        ALARM_CREATED[1].store(true, Ordering::Relaxed);
        guard.stores[1] = create_test_store(&guard.names[1], TEST_GC570D_BDF);
        check!(guard.stores[1].is_some());
    }
    if want_hwsuhd {
        guard.created[2] = true;
        ALARM_CREATED[2].store(true, Ordering::Relaxed);
        guard.stores[2] = create_test_store(&guard.names[2], TEST_HWSUHD_BDF);
        check!(guard.stores[2].is_some());
    }

    if want_gc573 {
        check!(run_live_node(TEST_GC573_NODE, "PCI:0000:0a:00.0") == 0);
    }
    if want_gc570d {
        check!(run_live_node(TEST_GC570D_NODE, "PCI:0000:0b:00.0-hdmi1") == 0);
        check!(run_live_node(TEST_GC570D_NODE2, "PCI:0000:0b:00.0-hdmi2") == 0);
    }
    if want_hwsuhd {
        check!(run_live_node(TEST_HWSUHD_NODE, "PCI:0000:0c:00.0") == 0);
    }
    if want_gc570d && want_gc573 {
        check!(
            run_concurrent_live_pair(
                TEST_GC570D_NODE,
                "PCI:0000:0b:00.0-hdmi1",
                TEST_GC573_NODE,
                "PCI:0000:0a:00.0",
            ) == 0
        );
    }
    if want_gc570d && want_hwsuhd {
        check!(
            run_concurrent_live_pair(
                TEST_GC570D_NODE,
                "PCI:0000:0b:00.0-hdmi1",
                TEST_HWSUHD_NODE,
                "PCI:0000:0c:00.0",
            ) == 0
        );
    }

    // SAFETY: alarm(0) disarms the timer.
    unsafe { libc::alarm(0) };
    0
    // guard drops here: stores destroyed, created shm names unlinked.
}

// ---------------------------------------------------------------------------
// main
// ---------------------------------------------------------------------------

fn main() {
    std::process::exit(run());
}

fn run() -> i32 {
    let args: Vec<String> = std::env::args().collect();
    let mode = args.get(1).map(String::as_str).unwrap_or("");

    if !resolve_v4l2() {
        return 1;
    }
    match mode {
        "init" => {
            if run_init() == 0 {
                0
            } else {
                1
            }
        }
        "dirent" => {
            if run_dirent() == 0 {
                0
            } else {
                1
            }
        }
        "coload" => {
            let peer = args.get(2).map(String::as_str).unwrap_or("gc573");
            if run_coload(peer) == 0 {
                0
            } else {
                1
            }
        }
        "dup" => {
            if run_dup() == 0 {
                0
            } else {
                1
            }
        }
        "framestore" => {
            let target = args.get(2).map(String::as_str).unwrap_or("gc573");
            if run_framestore(target) == 0 {
                0
            } else {
                1
            }
        }
        _ => {
            eprintln!(
                "usage: {} init|dirent|coload|dup|framestore [gc573|gc570d|hwsuhd|gc573:gc570d|gc570d:hwsuhd]",
                args.first().map(String::as_str).unwrap_or("everlive-v4l2-preload-helper")
            );
            1
        }
    }
}
