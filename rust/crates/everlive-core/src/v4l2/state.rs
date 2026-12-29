// SPDX-License-Identifier: GPL-2.0-only
//! Virtual-camera state machine — port of `everlive_v4l2_state.c`.
//!
//! Owns the virtual file descriptors, V4L2 ioctl semantics, buffer
//! allocation, mmap offset resolution and frame conversion. It does not
//! define or call any interposed libc/libv4l2 symbol; the per-card preload
//! DSO supplies the libc wrappers and serialises calls with its own lock.
//!
//! All functions assume the caller serialises access (the preload DSO holds
//! its global mutex). While that mutex is held, internal helpers may only use
//! raw syscalls (mmap, munmap, close, read) because the preload DSO interposes
//! the libc wrappers and those wrappers take the same mutex.
//!
//! VIDIOC_DQBUF is split into [`V4l2State::dqbuf_prepare`] /
//! [`V4l2State::dqbuf_complete`] so the preload DSO can drop its lock around
//! the blocking poll() without holding a Rust borrow across the unlock (the C
//! original drops its mutex around poll() and revalidates the handle
//! generation afterwards; the two-phase API preserves that protocol exactly).
//! [`V4l2State::ioctl`] runs both phases inline for single-threaded users
//! (unit tests), matching the C behaviour when no lock hooks are registered.

use std::ffi::c_void;
use std::ptr::{null, null_mut};

use crate::framestore::{FrameStore, FrameView};

use super::abi::*;
use super::card::V4l2Card;
use super::convert::{calc_bytesperline, calc_sizeimage, convert_yuy2_frame};
use super::{fail, monotonic_now_ns, set_errno, sleep_us, write_c_str};

pub const V4L2_MAX_FDS: usize = 64;
pub const V4L2_MAX_BUFS: usize = 8;

const MAP_FAILED: *mut u8 = -1isize as *mut u8;

// ---------------------------------------------------------------------------
// Handle / buffer slot types (mirror struct everlive_v4l2_handle)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Default)]
pub struct V4l2BufferSlot {
    pub addr: *mut u8,
    pub size: usize,
    pub queued: bool,
    pub done: bool,
}

#[derive(Clone, Copy, Default)]
pub struct V4l2Handle {
    pub in_use: bool,
    pub streaming: bool,
    /// From open(2) flags; fcntl(F_SETFL) toggling is not interposed.
    pub nonblock: bool,
    pub fd: i32,
    pub port: u32,
    pub width: u32,
    pub height: u32,
    pub pixfmt: u32,
    pub fps_num: u32,
    pub fps_den: u32,
    pub req_count: u32,
    pub sequence: u32,
    /// Bumped whenever the slot is closed or reused. VIDIOC_DQBUF drops the
    /// caller's lock around poll() and uses this to detect that the handle
    /// was closed and recycled while it slept.
    pub generation: u64,
    pub bufs: [V4l2BufferSlot; V4L2_MAX_BUFS],
}

/// Wait token returned by [`V4l2State::dqbuf_prepare`].
#[derive(Debug, Clone, Copy)]
pub struct DqbufWait {
    slot: usize,
    fd: i32,
    generation: u64,
    found: usize,
    timeout_ms: i32,
}

impl DqbufWait {
    /// The timerfd to poll on.
    pub fn fd(&self) -> i32 {
        self.fd
    }

    /// Poll timeout in milliseconds (0 for O_NONBLOCK handles).
    pub fn timeout_ms(&self) -> i32 {
        self.timeout_ms
    }
}

// ---------------------------------------------------------------------------
// Raw syscall wrappers (avoid LD_PRELOAD interposition recursion)
// ---------------------------------------------------------------------------

/// Raw anonymous mmap via syscall, bypassing any LD_PRELOAD interposer.
fn raw_mmap_anon(length: usize) -> *mut u8 {
    // SAFETY: Direct syscall; anonymous private mapping, no fd involved.
    unsafe {
        libc::syscall(
            libc::SYS_mmap,
            null_mut::<c_void>(),
            length,
            libc::PROT_READ | libc::PROT_WRITE,
            libc::MAP_PRIVATE | libc::MAP_ANONYMOUS,
            -1,
            0,
        ) as *mut u8
    }
}

/// Raw munmap via syscall.
///
/// # SAFETY
/// `addr`/`length` must describe a currently mapped region.
unsafe fn raw_munmap(addr: *mut u8, length: usize) -> i32 {
    // SAFETY: Direct syscall; caller guarantees the region is mapped.
    unsafe { libc::syscall(libc::SYS_munmap, addr, length) as i32 }
}

/// Raw close via syscall.
///
/// # SAFETY
/// `fd` must be a valid open file descriptor owned by this process.
unsafe fn raw_close(fd: i32) -> i32 {
    // SAFETY: Direct syscall; caller guarantees fd ownership.
    unsafe { libc::syscall(libc::SYS_close, fd) as i32 }
}

/// Raw read via syscall (used to drain the timerfd inside the shim lock).
///
/// # SAFETY
/// `buf` must be writable for `n` bytes; `fd` must be readable.
unsafe fn raw_read(fd: i32, buf: *mut c_void, n: usize) -> isize {
    // SAFETY: Direct syscall; caller guarantees buffer and fd validity.
    unsafe { libc::syscall(libc::SYS_read, fd, buf, n) as isize }
}

// ---------------------------------------------------------------------------
// State
// ---------------------------------------------------------------------------

pub struct V4l2State {
    card: &'static V4l2Card,
    pub handles: [V4l2Handle; V4L2_MAX_FDS],
    open_count: i32,
    framestore: Option<Box<FrameStore>>,
    yuyv_scratch: Vec<u8>,
    // Test instrumentation, mirroring the C EVERLIVE_V4L2_TESTING hooks.
    pub test_mmap_calls: u64,
    pub test_munmap_calls: u64,
    pub test_close_calls: u64,
    pub test_live_maps: i64,
    test_fail_mmap_after: i64,
}

impl V4l2State {
    /// Bind the card descriptor and reset all state (port of
    /// `everlive_v4l2_state_init`).
    pub fn new(card: &'static V4l2Card) -> Self {
        V4l2State {
            card,
            handles: [V4l2Handle::default(); V4L2_MAX_FDS],
            open_count: 0,
            framestore: None,
            yuyv_scratch: Vec::new(),
            test_mmap_calls: 0,
            test_munmap_calls: 0,
            test_close_calls: 0,
            test_live_maps: 0,
            test_fail_mmap_after: -1,
        }
    }

    pub fn card(&self) -> &'static V4l2Card {
        self.card
    }

    /// Number of open virtual handles (port of `everlive_v4l2_open_count`).
    pub fn open_count(&self) -> i32 {
        self.open_count
    }

    // -- test hooks (EVERLIVE_V4L2_TESTING equivalents) --------------------

    pub fn test_reset_hooks(&mut self) {
        self.test_mmap_calls = 0;
        self.test_munmap_calls = 0;
        self.test_close_calls = 0;
        self.test_fail_mmap_after = -1;
    }

    pub fn test_fail_mmap_after(&mut self, successful_mmaps: i64) {
        self.test_fail_mmap_after = successful_mmaps;
    }

    /// Close all virtual handles and release the cached frame-store mapping
    /// (port of `everlive_v4l2_state_shutdown`).
    pub fn shutdown(&mut self) {
        for i in 0..V4L2_MAX_FDS {
            if self.handles[i].in_use {
                let fd = self.handles[i].fd;
                self.close_virtual(fd);
            }
        }
        self.open_count = 0;
        self.framestore = None;
        self.yuyv_scratch = Vec::new();
    }

    // -- internal helpers ---------------------------------------------------

    fn state_mmap(&mut self, length: usize) -> *mut u8 {
        self.test_mmap_calls += 1;
        if self.test_fail_mmap_after == 0 {
            set_errno(libc::ENOMEM);
            return MAP_FAILED;
        }
        if self.test_fail_mmap_after > 0 {
            self.test_fail_mmap_after -= 1;
        }
        let p = raw_mmap_anon(length);
        if p != MAP_FAILED {
            self.test_live_maps += 1;
        }
        p
    }

    fn state_munmap(&mut self, addr: *mut u8, length: usize) -> i32 {
        self.test_munmap_calls += 1;
        // SAFETY: addr/length describe a region returned by state_mmap.
        let ret = unsafe { raw_munmap(addr, length) };
        if ret == 0 && self.test_live_maps > 0 {
            self.test_live_maps -= 1;
        }
        ret
    }

    fn state_close(&mut self, fd: i32) -> i32 {
        self.test_close_calls += 1;
        // SAFETY: fd is a timerfd owned by this handle.
        unsafe { raw_close(fd) }
    }

    /// Find the handle slot for `fd` (port of the static `find_handle`).
    pub fn find_slot(&self, fd: i32) -> Option<usize> {
        if fd < 0 || self.open_count <= 0 {
            return None;
        }
        self.handles.iter().position(|h| h.in_use && h.fd == fd)
    }

    pub fn find_handle(&self, fd: i32) -> Option<&V4l2Handle> {
        self.find_slot(fd).map(|s| &self.handles[s])
    }

    pub fn is_virtual_fd(&self, fd: i32) -> bool {
        self.find_slot(fd).is_some()
    }

    fn release_buffers(&mut self, slot: usize) {
        for i in 0..V4L2_MAX_BUFS {
            let b = &mut self.handles[slot].bufs[i];
            if !b.addr.is_null() && b.size > 0 {
                let (addr, size) = (b.addr, b.size);
                self.state_munmap(addr, size);
            }
            self.handles[slot].bufs[i] = V4l2BufferSlot::default();
        }
        self.handles[slot].req_count = 0;
    }

    // -- frame-store attachment ---------------------------------------------

    /// Resolve the SHM override environment variables (port of
    /// `resolve_shm_override`). Returns None when no valid override is set.
    fn resolve_shm_override(card: &V4l2Card) -> Option<String> {
        let mut val: Option<String> = None;

        if !card.slug.is_empty() && card.slug.len() + 14 < 64 {
            let key = format!(
                "EVERLIVE_SHM_{}",
                card.slug.replace('-', "_").to_ascii_uppercase()
            );
            val = getenv_opt(&key);
        }

        let unset_or_empty = val.as_deref().map_or(true, |v| v.is_empty());
        if unset_or_empty && card.slug != "everlive-cam" {
            val = getenv_opt("EVERLIVE_SHM");
        }

        let v = val?;
        if v.is_empty() {
            return None;
        }
        let b = v.as_bytes();
        if b[0] != b'/' || b.len() < 2 || v[1..].contains('/') {
            return None;
        }
        Some(v)
    }

    /// Lazily attach the frame store (port of `get_framestore`). A failed
    /// attach is not cached; the next call retries, like the C original.
    fn ensure_framestore(&mut self) {
        if self.framestore.is_some() {
            return;
        }
        let name = match Self::resolve_shm_override(self.card) {
            Some(n) => n,
            None => self.card.shm_name.to_string(),
        };
        if name.is_empty() {
            return;
        }
        self.framestore = FrameStore::attach(&name);
    }

    // -- frame conversion ----------------------------------------------------

    /// Snapshot and convert one frame-store port (port of `shm_convert_port`).
    ///
    /// read_begin()/read_validate() accept a frame only when the producer has
    /// not replaced it during the conversion, so a slow or lapping writer
    /// produces a black frame rather than a torn one.
    ///
    /// # SAFETY
    /// `dst` must be writable for `dst_max` bytes.
    unsafe fn shm_convert_port(
        &mut self,
        port: u32,
        dst: *mut u8,
        dst_max: usize,
        dst_w: u32,
        dst_h: u32,
        pixfmt: u32,
    ) {
        self.ensure_framestore();

        let card = self.card;
        let fs = self.framestore.as_deref();
        let scratch: &mut Vec<u8> = &mut self.yuyv_scratch;

        let alive = fs.is_some_and(|f| f.alive(1_000_000_000));
        if !alive {
            // SAFETY: dst writable for dst_max bytes (caller contract).
            unsafe {
                convert_yuy2_frame(card, null(), 0, 0, 0, dst, dst_max, dst_w, dst_h, pixfmt)
            };
            return;
        }
        let fs = match fs {
            Some(f) => f,
            None => return,
        };

        for _ in 0..8 {
            let mut frame = FrameView::default();
            if !fs.read_begin(port, &mut frame) {
                sleep_us(100);
                continue;
            }

            // Fast path: YUYV same-size can copy directly inside the seqlock.
            if pixfmt == V4L2_PIX_FMT_YUYV && frame.width == dst_w && frame.height == dst_h {
                // SAFETY: frame.data/bytes validated by read_begin; dst
                // writable for dst_max bytes (caller contract).
                unsafe {
                    convert_yuy2_frame(
                        card,
                        frame.data,
                        frame.bytes,
                        frame.width,
                        frame.height,
                        dst,
                        dst_max,
                        dst_w,
                        dst_h,
                        pixfmt,
                    )
                };
                if fs.read_validate(port, &frame) {
                    return;
                }
                sleep_us(100);
                continue;
            }

            // For BGR3/NV12/scaled formats, snapshot raw YUYV inside the
            // seqlock and convert outside so a slow CPU conversion never gets
            // lapped by the producer and causes black-frame flicker.
            let raw_bytes = (frame.width as usize)
                .saturating_mul(frame.height as usize)
                .saturating_mul(2);
            if raw_bytes > scratch.len() {
                // Mirror C's realloc: on allocation failure keep the old
                // (smaller) scratch and fall through to the direct path.
                if scratch.try_reserve(raw_bytes - scratch.len()).is_ok() {
                    scratch.resize(raw_bytes, 0);
                }
            }
            if raw_bytes > 0 && raw_bytes <= scratch.len() {
                // SAFETY: frame.data readable for frame.bytes == raw_bytes
                // (read_begin validated width*height*2 == frame_bytes);
                // scratch has raw_bytes capacity.
                unsafe {
                    std::ptr::copy_nonoverlapping(frame.data, scratch.as_mut_ptr(), raw_bytes)
                };
                if fs.read_validate(port, &frame) {
                    // SAFETY: scratch readable for raw_bytes; dst writable
                    // for dst_max bytes.
                    unsafe {
                        convert_yuy2_frame(
                            card,
                            scratch.as_ptr(),
                            raw_bytes,
                            frame.width,
                            frame.height,
                            dst,
                            dst_max,
                            dst_w,
                            dst_h,
                            pixfmt,
                        )
                    };
                    return;
                }
            } else {
                // SAFETY: frame.data readable for frame.bytes; dst writable
                // for dst_max bytes.
                unsafe {
                    convert_yuy2_frame(
                        card,
                        frame.data,
                        frame.bytes,
                        frame.width,
                        frame.height,
                        dst,
                        dst_max,
                        dst_w,
                        dst_h,
                        pixfmt,
                    )
                };
                if fs.read_validate(port, &frame) {
                    return;
                }
            }
            sleep_us(100);
        }

        // SAFETY: dst writable for dst_max bytes (caller contract).
        unsafe { convert_yuy2_frame(card, null(), 0, 0, 0, dst, dst_max, dst_w, dst_h, pixfmt) };
    }

    // -- open / close / dup ---------------------------------------------------

    /// Open a virtual handle (port of `everlive_v4l2_open_virtual`).
    /// Returns the new fd or -1 with errno set.
    pub fn open_virtual(&mut self, port: u32, flags: i32) -> i32 {
        let card = self.card;
        if port >= card.port_count {
            return fail(libc::EINVAL);
        }

        let slot = match self.handles.iter().position(|h| !h.in_use) {
            Some(s) => s,
            None => return fail(libc::EMFILE),
        };

        // SAFETY: timerfd_create has no pointer arguments.
        let tfd = unsafe {
            libc::timerfd_create(
                libc::CLOCK_MONOTONIC,
                libc::TFD_CLOEXEC | libc::TFD_NONBLOCK,
            )
        };
        if tfd < 0 {
            return -1;
        }

        let h = &mut self.handles[slot];
        // Preserve identity across the reset so stale DQBUF waiters see a bump.
        let generation = h.generation;
        *h = V4l2Handle::default();
        h.generation = generation + 1;
        h.in_use = true;
        h.fd = tfd;
        h.port = port;
        h.nonblock = (flags & libc::O_NONBLOCK) != 0;
        h.width = card.default_width;
        h.height = card.default_height;
        h.pixfmt = V4L2_PIX_FMT_YUYV;
        h.fps_num = 1;
        h.fps_den = 60;
        self.open_count += 1;
        tfd
    }

    /// Close a virtual handle (port of `everlive_v4l2_close_virtual`).
    pub fn close_virtual(&mut self, fd: i32) -> i32 {
        let slot = match self.find_slot(fd) {
            Some(s) => s,
            None => return fail(libc::EBADF),
        };

        let generation = self.handles[slot].generation;
        self.release_buffers(slot);
        let ret = self.state_close(fd);
        let h = &mut self.handles[slot];
        *h = V4l2Handle::default();
        // Bump after clearing so a DQBUF waiter that slept fails revalidation.
        h.generation = generation + 1;
        self.open_count -= 1;
        ret
    }

    /// Duplicate a virtual handle into `newfd` (port of
    /// `everlive_v4l2_dup_virtual`). The new handle starts with no buffers.
    pub fn dup_virtual(&mut self, oldfd: i32, newfd: i32) -> i32 {
        let old_slot = match self.find_slot(oldfd) {
            Some(s) => s,
            None => return fail(libc::EBADF),
        };
        let slot = match self.handles.iter().position(|h| !h.in_use) {
            Some(s) => s,
            None => return fail(libc::EMFILE),
        };

        let generation = self.handles[slot].generation;
        self.handles[slot] = self.handles[old_slot];
        let h = &mut self.handles[slot];
        h.fd = newfd;
        h.generation = generation + 1;
        h.bufs = [V4l2BufferSlot::default(); V4L2_MAX_BUFS];
        h.req_count = 0;
        self.open_count += 1;
        0
    }

    // -- mmap offset resolution ------------------------------------------------

    /// Resolve an mmap offset to a virtual buffer address (port of
    /// `everlive_v4l2_mmap_buffer`). Null means "not a virtual buffer".
    pub fn mmap_buffer(&self, fd: i32, offset: u64) -> *mut u8 {
        let card = self.card;
        let h = match self.find_handle(fd) {
            Some(h) => h,
            None => return null_mut(),
        };
        if offset < card.mmap_base as u64 || card.mmap_stride == 0 {
            return null_mut();
        }
        let delta = offset - card.mmap_base as u64;
        if delta % card.mmap_stride as u64 != 0 {
            return null_mut();
        }
        let idx = delta / card.mmap_stride as u64;
        if idx >= V4L2_MAX_BUFS as u64 || idx >= h.req_count as u64 {
            return null_mut();
        }
        let b = &h.bufs[idx as usize];
        if b.addr.is_null() || b.size == 0 {
            return null_mut();
        }
        b.addr
    }

    /// True when `addr` belongs to a virtual buffer (port of
    /// `everlive_v4l2_munmap_buffer`).
    pub fn munmap_buffer(&self, addr: *mut u8) -> bool {
        if addr.is_null() {
            return false;
        }
        for h in self.handles.iter() {
            if !h.in_use {
                continue;
            }
            for b in h.bufs.iter() {
                if b.addr == addr {
                    return true;
                }
            }
        }
        false
    }

    // -- read path ---------------------------------------------------------------

    /// Read one converted frame (port of `everlive_v4l2_read_frame`).
    ///
    /// # SAFETY
    /// `buffer` must be writable for `n` bytes.
    pub unsafe fn read_frame(&mut self, fd: i32, buffer: *mut u8, n: usize) -> isize {
        let (port, w, h, pf) = match self.find_handle(fd) {
            Some(handle) => (handle.port, handle.width, handle.height, handle.pixfmt),
            None => return fail(libc::EBADF) as isize,
        };

        let sz = calc_sizeimage(w, h, pf) as usize;
        if n < sz {
            return fail(libc::EINVAL) as isize;
        }

        // SAFETY: buffer writable for n bytes (caller contract); n >= sz.
        unsafe { self.shm_convert_port(port, buffer, n, w, h, pf) };
        sz as isize
    }

    // -- DQBUF two-phase (lock dropped around poll by the preload DSO) ----------

    /// Phase 1 of VIDIOC_DQBUF: validate and record the wait token.
    /// Returns Err(errno) on failure.
    ///
    /// # SAFETY
    /// `b` must be null or a valid `*mut v4l2_buffer`.
    pub unsafe fn dqbuf_prepare(&mut self, fd: i32, b: *mut v4l2_buffer) -> Result<DqbufWait, i32> {
        let slot = match self.find_slot(fd) {
            Some(s) => s,
            None => return Err(libc::EBADF),
        };
        let h = &self.handles[slot];

        if b.is_null() || h.req_count as usize > V4L2_MAX_BUFS {
            return Err(libc::EINVAL);
        }

        let limit = (h.req_count as usize).min(V4L2_MAX_BUFS);
        let found = h.bufs[..limit].iter().position(|b| b.queued);
        let found = match found {
            Some(f) => f,
            None => return Err(libc::EAGAIN),
        };
        if !h.streaming {
            return Err(libc::EAGAIN);
        }
        if h.bufs[found].addr.is_null() || h.bufs[found].size == 0 {
            return Err(libc::EINVAL);
        }

        Ok(DqbufWait {
            slot,
            fd: h.fd,
            generation: h.generation,
            found,
            timeout_ms: if h.nonblock { 0 } else { 1000 },
        })
    }

    /// Phase 2 of VIDIOC_DQBUF: revalidate after the poll and dequeue.
    ///
    /// # SAFETY
    /// `b` must be null or a valid `*mut v4l2_buffer` (same pointer as in
    /// the prepare phase).
    pub unsafe fn dqbuf_complete(
        &mut self,
        wait: &DqbufWait,
        poll_ret: i32,
        b: *mut v4l2_buffer,
    ) -> i32 {
        let card = self.card;
        let h = &mut self.handles[wait.slot];

        if !h.in_use || h.generation != wait.generation {
            return fail(libc::EBADF);
        }
        if h.fd != wait.fd || !h.streaming || !h.bufs[wait.found].queued {
            return fail(libc::EAGAIN);
        }
        if h.bufs[wait.found].addr.is_null() || h.bufs[wait.found].size == 0 {
            return fail(libc::EINVAL);
        }
        if poll_ret <= 0 {
            if poll_ret == 0 {
                set_errno(libc::EAGAIN);
            }
            return -1;
        }

        let (port, w, ht, pf, addr, size) = (
            h.port,
            h.width,
            h.height,
            h.pixfmt,
            h.bufs[wait.found].addr,
            h.bufs[wait.found].size,
        );
        let fd = h.fd;

        // Raw read: the preload DSO interposes read(). Drain the timerfd.
        let mut expirations: u64 = 0;
        // SAFETY: expirations is a valid 8-byte out buffer; fd is the
        // handle's timerfd.
        unsafe { while raw_read(fd, &mut expirations as *mut u64 as *mut c_void, 8) == 8 {} }

        // SAFETY: addr/size describe the allocated virtual buffer.
        unsafe { self.shm_convert_port(port, addr, size, w, ht, pf) };

        let h = &mut self.handles[wait.slot];
        h.bufs[wait.found].queued = false;
        h.bufs[wait.found].done = true;

        if !b.is_null() {
            let sequence = h.sequence;
            h.sequence = h.sequence.wrapping_add(1);
            // SAFETY: b is a valid v4l2_buffer out-pointer (caller contract).
            unsafe {
                (*b).index = wait.found as u32;
                (*b).bytesused = size as u32;
                (*b).length = size as u32;
                (*b).field = V4L2_FIELD_NONE;
                (*b).sequence = sequence;
                (*b).memory = V4L2_MEMORY_MMAP;
                (*b).m.offset = card.mmap_base + wait.found as u32 * card.mmap_stride;
                (*b).flags = V4L2_BUF_FLAG_MAPPED | V4L2_BUF_FLAG_TIMESTAMP_MONOTONIC;
                let now = monotonic_now_ns();
                (*b).timestamp.tv_sec = (now / 1_000_000_000) as libc::time_t;
                (*b).timestamp.tv_usec = ((now % 1_000_000_000) / 1000) as libc::suseconds_t;
            }
        }
        0
    }

    // -- ioctl dispatch ----------------------------------------------------------

    /// Dispatch a V4L2 ioctl on a virtual handle (port of
    /// `everlive_v4l2_ioctl` + `handle_virtual_ioctl`). VIDIOC_DQBUF runs
    /// both phases inline (single-threaded use); the preload DSO uses
    /// [`V4l2State::dqbuf_prepare`]/[`V4l2State::dqbuf_complete`] directly so
    /// it can drop its lock around the poll.
    ///
    /// # SAFETY
    /// `arg` must be a valid pointer for the given request, mirroring the C
    /// ioctl contract.
    pub unsafe fn ioctl(&mut self, fd: i32, request: u64, arg: *mut c_void) -> i32 {
        if self.find_slot(fd).is_none() {
            return fail(libc::EBADF);
        }
        let card = self.card;

        match request {
            VIDIOC_QUERYCAP => {
                let cap = arg as *mut v4l2_capability;
                if cap.is_null() {
                    return fail(libc::EINVAL);
                }
                self.ensure_framestore();
                let bdf = self
                    .framestore
                    .as_deref()
                    .map(|f| f.bdf().to_string())
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| card.fallback_bdf.to_string());
                let slot = self.find_slot(fd).unwrap();
                let port = self.handles[slot].port as usize;
                let suffix = if port < card.bus_suffixes.len() {
                    card.bus_suffixes[port]
                } else {
                    ""
                };
                let name = if port < card.port_names.len() && !card.port_names[port].is_empty() {
                    card.port_names[port]
                } else {
                    card.card_name
                };
                let bus_info = format!("PCI:{}{}", bdf, suffix);
                // SAFETY: cap is a valid out-pointer (checked non-null).
                unsafe {
                    std::ptr::write_bytes(cap, 0, 1);
                    write_c_str((*cap).driver.as_mut_ptr(), 16, card.driver);
                    write_c_str((*cap).card.as_mut_ptr(), 32, name);
                    write_c_str((*cap).bus_info.as_mut_ptr(), 32, &bus_info);
                    (*cap).version = (6 << 16) | (12 << 8);
                    (*cap).device_caps =
                        V4L2_CAP_VIDEO_CAPTURE | V4L2_CAP_STREAMING | V4L2_CAP_READWRITE;
                    (*cap).capabilities = (*cap).device_caps | V4L2_CAP_DEVICE_CAPS;
                }
                0
            }

            VIDIOC_ENUM_FMT => {
                const FMTS: [u32; 7] = [
                    V4L2_PIX_FMT_YUYV,
                    V4L2_PIX_FMT_UYVY,
                    V4L2_PIX_FMT_BGR24,
                    V4L2_PIX_FMT_XBGR32,
                    V4L2_PIX_FMT_NV12,
                    V4L2_PIX_FMT_YUV420,
                    V4L2_PIX_FMT_RGB24,
                ];
                const NAMES: [&str; 7] = [
                    "YUYV 4:2:2",
                    "UYVY 4:2:2",
                    "24-bit BGR",
                    "32-bit BGRx",
                    "Y/UV 4:2:0 (NV12)",
                    "Planar YUV 4:2:0 (I420)",
                    "24-bit RGB",
                ];
                let f = arg as *mut v4l2_fmtdesc;
                // SAFETY: f is a valid out-pointer per the ioctl contract.
                let (index, type_) = unsafe {
                    if f.is_null() {
                        return fail(libc::EINVAL);
                    }
                    ((*f).index, (*f).type_)
                };
                if type_ != V4L2_BUF_TYPE_VIDEO_CAPTURE || index as usize >= FMTS.len() {
                    return fail(libc::EINVAL);
                }
                // SAFETY: f valid; index bounded above.
                unsafe {
                    (*f).flags = 0;
                    (*f).pixelformat = FMTS[index as usize];
                    write_c_str((*f).description.as_mut_ptr(), 32, NAMES[index as usize]);
                }
                0
            }

            VIDIOC_G_FMT => {
                let f = arg as *mut v4l2_format;
                // SAFETY: f is a valid out-pointer per the ioctl contract.
                let type_ = unsafe {
                    if f.is_null() {
                        return fail(libc::EINVAL);
                    }
                    (*f).type_
                };
                if type_ != V4L2_BUF_TYPE_VIDEO_CAPTURE {
                    return fail(libc::EINVAL);
                }
                let h = &self.handles[self.find_slot(fd).unwrap()];
                let pix = v4l2_pix_format {
                    width: h.width,
                    height: h.height,
                    pixelformat: h.pixfmt,
                    field: V4L2_FIELD_NONE,
                    bytesperline: calc_bytesperline(h.width, h.pixfmt),
                    sizeimage: calc_sizeimage(h.width, h.height, h.pixfmt),
                    colorspace: V4L2_COLORSPACE_REC709,
                    priv_: 0,
                    flags: 0,
                    ycbcr_enc: V4L2_YCBCR_ENC_709,
                    quantization: V4L2_QUANTIZATION_LIM_RANGE,
                    xfer_func: V4L2_XFER_FUNC_709,
                };
                // SAFETY: f valid; writing the pix union member.
                unsafe {
                    std::ptr::write(std::ptr::addr_of_mut!((*f).fmt.pix), pix);
                }
                0
            }

            VIDIOC_TRY_FMT | VIDIOC_S_FMT => {
                let f = arg as *mut v4l2_format;
                // SAFETY: f is a valid in/out-pointer per the ioctl contract.
                let (type_, req_w, req_h, req_pf) = unsafe {
                    if f.is_null() {
                        return fail(libc::EINVAL);
                    }
                    let pix = &(*f).fmt.pix;
                    ((*f).type_, pix.width, pix.height, pix.pixelformat)
                };
                if type_ != V4L2_BUF_TYPE_VIDEO_CAPTURE {
                    return fail(libc::EINVAL);
                }
                let (w, ht) = clamp_format(card, req_w, req_h);
                let pf = match req_pf {
                    V4L2_PIX_FMT_YUYV | V4L2_PIX_FMT_UYVY | V4L2_PIX_FMT_NV12
                    | V4L2_PIX_FMT_YUV420 | V4L2_PIX_FMT_RGB24 | V4L2_PIX_FMT_BGR24
                    | V4L2_PIX_FMT_XBGR32 | V4L2_PIX_FMT_BGR32 => req_pf,
                    _ => V4L2_PIX_FMT_YUYV,
                };
                let pix = v4l2_pix_format {
                    width: w,
                    height: ht,
                    pixelformat: pf,
                    field: V4L2_FIELD_NONE,
                    bytesperline: calc_bytesperline(w, pf),
                    sizeimage: calc_sizeimage(w, ht, pf),
                    colorspace: V4L2_COLORSPACE_REC709,
                    priv_: 0,
                    flags: 0,
                    ycbcr_enc: V4L2_YCBCR_ENC_709,
                    quantization: V4L2_QUANTIZATION_LIM_RANGE,
                    xfer_func: V4L2_XFER_FUNC_709,
                };
                // SAFETY: f valid; writing the pix union member.
                unsafe {
                    std::ptr::write(std::ptr::addr_of_mut!((*f).fmt.pix), pix);
                }
                if request == VIDIOC_S_FMT {
                    let slot = self.find_slot(fd).unwrap();
                    let h = &mut self.handles[slot];
                    if h.req_count > 0 && (w != h.width || ht != h.height || pf != h.pixfmt) {
                        return fail(libc::EBUSY);
                    }
                    h.width = w;
                    h.height = ht;
                    h.pixfmt = pf;
                }
                0
            }

            VIDIOC_ENUM_FRAMESIZES => {
                let fs = arg as *mut v4l2_frmsizeenum;
                // SAFETY: fs is a valid out-pointer per the ioctl contract.
                let index = unsafe {
                    if fs.is_null() {
                        return fail(libc::EINVAL);
                    }
                    (*fs).index
                };
                if index as usize >= card.sizes.len() {
                    return fail(libc::EINVAL);
                }
                let size = card.sizes[index as usize];
                // SAFETY: fs valid; index bounded above.
                unsafe {
                    (*fs).type_ = V4L2_FRMSIZE_TYPE_DISCRETE;
                    (*fs).u.discrete = v4l2_discrete_probe {
                        width: size.width,
                        height: size.height,
                    };
                }
                0
            }

            VIDIOC_ENUM_FRAMEINTERVALS => {
                let fi = arg as *mut v4l2_frmivalenum;
                // SAFETY: fi is a valid out-pointer per the ioctl contract.
                let index = unsafe {
                    if fi.is_null() {
                        return fail(libc::EINVAL);
                    }
                    (*fi).index
                };
                if index as usize >= card.fps_denominators.len() {
                    return fail(libc::EINVAL);
                }
                // SAFETY: fi valid; index bounded above.
                unsafe {
                    (*fi).type_ = V4L2_FRMIVAL_TYPE_DISCRETE;
                    (*fi).u.discrete = v4l2_fract {
                        numerator: 1,
                        denominator: card.fps_denominators[index as usize],
                    };
                }
                0
            }

            VIDIOC_ENUMINPUT => {
                let inp = arg as *mut v4l2_input;
                // SAFETY: inp is a valid out-pointer per the ioctl contract.
                let index = unsafe {
                    if inp.is_null() {
                        return fail(libc::EINVAL);
                    }
                    (*inp).index
                };
                if index > 0 {
                    return fail(libc::EINVAL);
                }
                let port = self.handles[self.find_slot(fd).unwrap()].port;
                let name = format!("HDMI IN {}", port + 1);
                // SAFETY: inp valid.
                unsafe {
                    std::ptr::write_bytes(inp, 0, 1);
                    (*inp).index = index;
                    write_c_str((*inp).name.as_mut_ptr(), 32, &name);
                    (*inp).type_ = V4L2_INPUT_TYPE_CAMERA;
                }
                0
            }

            VIDIOC_G_INPUT => {
                let i = arg as *mut i32;
                if i.is_null() {
                    return fail(libc::EINVAL);
                }
                // SAFETY: i valid (checked non-null).
                unsafe { *i = 0 };
                0
            }

            VIDIOC_S_INPUT => {
                let i = arg as *mut i32;
                if i.is_null() {
                    return fail(libc::EINVAL);
                }
                // SAFETY: i valid (checked non-null).
                if unsafe { *i } != 0 {
                    return fail(libc::EINVAL);
                }
                0
            }

            VIDIOC_G_PARM | VIDIOC_S_PARM => {
                let sp = arg as *mut v4l2_streamparm;
                // SAFETY: sp is a valid in/out-pointer per the ioctl contract.
                let type_ = unsafe {
                    if sp.is_null() {
                        return fail(libc::EINVAL);
                    }
                    (*sp).type_
                };
                if type_ != V4L2_BUF_TYPE_VIDEO_CAPTURE {
                    return fail(libc::EINVAL);
                }
                let slot = self.find_slot(fd).unwrap();
                if request == VIDIOC_S_PARM {
                    // SAFETY: sp valid; reading the capture union member.
                    let (num, den) = unsafe {
                        let c = &(*sp).parm.capture;
                        (c.timeperframe.numerator, c.timeperframe.denominator)
                    };
                    if num > 0 && den > 0 {
                        let h = &mut self.handles[slot];
                        h.fps_num = num;
                        h.fps_den = den;
                    }
                }
                let h = &self.handles[slot];
                let cap = v4l2_captureparm {
                    capability: V4L2_CAP_TIMEPERFRAME,
                    capturemode: 0,
                    timeperframe: v4l2_fract {
                        numerator: h.fps_num,
                        denominator: h.fps_den,
                    },
                    extendedmode: 0,
                    readbuffers: 4,
                    reserved: [0; 4],
                };
                // SAFETY: sp valid; writing the capture union member.
                unsafe {
                    std::ptr::write(std::ptr::addr_of_mut!((*sp).parm.capture), cap);
                }
                0
            }

            VIDIOC_REQBUFS => {
                let rb = arg as *mut v4l2_requestbuffers;
                // SAFETY: rb is a valid in/out-pointer per the ioctl contract.
                let (count, type_, memory) = unsafe {
                    if rb.is_null() {
                        return fail(libc::EINVAL);
                    }
                    ((*rb).count, (*rb).type_, (*rb).memory)
                };
                if type_ != V4L2_BUF_TYPE_VIDEO_CAPTURE || memory != V4L2_MEMORY_MMAP {
                    return fail(libc::EINVAL);
                }
                let slot = self.find_slot(fd).unwrap();
                self.release_buffers(slot);
                if count == 0 {
                    return 0;
                }
                let mut count = count;
                if count < 2 {
                    count = 2;
                }
                if count as usize > V4L2_MAX_BUFS {
                    count = V4L2_MAX_BUFS as u32;
                }
                // SAFETY: rb valid; write back the clamped count (C does this
                // before allocating, so it stays visible on failure).
                unsafe { (*rb).count = count };

                let (w, h, pf) = {
                    let handle = &self.handles[slot];
                    (handle.width, handle.height, handle.pixfmt)
                };
                let sz = calc_sizeimage(w, h, pf) as usize;
                for i in 0..count as usize {
                    let p = self.state_mmap(sz);
                    if p == MAP_FAILED {
                        self.release_buffers(slot);
                        return fail(libc::ENOMEM);
                    }
                    self.handles[slot].bufs[i] = V4l2BufferSlot {
                        addr: p,
                        size: sz,
                        queued: false,
                        done: false,
                    };
                }
                self.handles[slot].req_count = count;
                0
            }

            VIDIOC_QUERYBUF | VIDIOC_QBUF => {
                let b = arg as *mut v4l2_buffer;
                // SAFETY: b is a valid in/out-pointer per the ioctl contract.
                let index = unsafe {
                    if b.is_null() {
                        return fail(libc::EINVAL);
                    }
                    (*b).index
                };
                let slot = self.find_slot(fd).unwrap();
                let (req_count, size, addr_null, queued, done) = {
                    let h = &self.handles[slot];
                    let buf = &h.bufs[(index as usize).min(V4L2_MAX_BUFS - 1)];
                    (
                        h.req_count,
                        buf.size,
                        buf.addr.is_null(),
                        buf.queued,
                        buf.done,
                    )
                };
                if req_count as usize > V4L2_MAX_BUFS
                    || index >= req_count
                    || index as usize >= V4L2_MAX_BUFS
                    || addr_null
                    || size == 0
                {
                    return fail(libc::EINVAL);
                }
                if request == VIDIOC_QBUF {
                    let h = &mut self.handles[slot];
                    h.bufs[index as usize].queued = true;
                    h.bufs[index as usize].done = false;
                    // SAFETY: b valid.
                    unsafe {
                        (*b).flags = V4L2_BUF_FLAG_MAPPED
                            | V4L2_BUF_FLAG_TIMESTAMP_MONOTONIC
                            | V4L2_BUF_FLAG_QUEUED;
                    }
                    return 0;
                }
                // SAFETY: b valid.
                unsafe {
                    (*b).bytesused = size as u32;
                    (*b).length = size as u32;
                    (*b).field = V4L2_FIELD_NONE;
                    (*b).memory = V4L2_MEMORY_MMAP;
                    (*b).m.offset = card.mmap_base + index * card.mmap_stride;
                    (*b).flags = V4L2_BUF_FLAG_MAPPED
                        | V4L2_BUF_FLAG_TIMESTAMP_MONOTONIC
                        | if queued { V4L2_BUF_FLAG_QUEUED } else { 0 }
                        | if done { V4L2_BUF_FLAG_DONE } else { 0 };
                }
                0
            }

            VIDIOC_DQBUF => {
                let b = arg as *mut v4l2_buffer;
                // SAFETY: b valid per the ioctl contract.
                let wait = match unsafe { self.dqbuf_prepare(fd, b) } {
                    Ok(w) => w,
                    Err(e) => return fail(e),
                };
                let mut pfd = libc::pollfd {
                    fd: wait.fd,
                    events: libc::POLLIN,
                    revents: 0,
                };
                // SAFETY: pfd is a valid pollfd array of 1 element.
                let pr = unsafe { libc::poll(&mut pfd, 1, wait.timeout_ms) };
                // SAFETY: b valid per the ioctl contract.
                unsafe { self.dqbuf_complete(&wait, pr, b) }
            }

            VIDIOC_STREAMON => {
                let slot = self.find_slot(fd).unwrap();
                let h = &mut self.handles[slot];
                h.streaming = true;
                let fps_den = if h.fps_den != 0 { h.fps_den } else { 60 };
                let mut interval_ns = (1_000_000_000u64 * h.fps_num as u64) / fps_den as u64;
                if interval_ns < 4_000_000 {
                    interval_ns = 16_666_667;
                }
                let its = libc::itimerspec {
                    it_interval: libc::timespec {
                        tv_sec: (interval_ns / 1_000_000_000) as libc::time_t,
                        tv_nsec: (interval_ns % 1_000_000_000) as libc::c_long,
                    },
                    it_value: libc::timespec {
                        tv_sec: 0,
                        tv_nsec: 1_000_000,
                    },
                };
                // SAFETY: its is a valid itimerspec; fd is the handle timerfd.
                unsafe {
                    libc::timerfd_settime(h.fd, 0, &its, std::ptr::null_mut());
                }
                0
            }

            VIDIOC_STREAMOFF => {
                let slot = self.find_slot(fd).unwrap();
                let h = &mut self.handles[slot];
                h.streaming = false;
                for b in h.bufs.iter_mut() {
                    b.queued = false;
                    b.done = false;
                }
                let its: libc::itimerspec = unsafe { std::mem::zeroed() };
                // SAFETY: its is a valid (zeroed) itimerspec; disarms the timer.
                unsafe {
                    libc::timerfd_settime(h.fd, 0, &its, std::ptr::null_mut());
                }
                0
            }

            VIDIOC_QUERYCTRL
            | VIDIOC_QUERY_EXT_CTRL
            | VIDIOC_QUERYMENU
            | VIDIOC_G_CTRL
            | VIDIOC_S_CTRL
            | VIDIOC_G_EXT_CTRLS
            | VIDIOC_S_EXT_CTRLS
            | VIDIOC_TRY_EXT_CTRLS => fail(libc::EINVAL),

            _ => fail(libc::ENOTTY),
        }
    }
}

impl Drop for V4l2State {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// S_FMT/TRY_FMT clamp bucket selection (port of `clamp_format`).
pub fn clamp_format(card: &V4l2Card, w: u32, h: u32) -> (u32, u32) {
    let mut out_w = 1920u32;
    let mut out_h = 1080u32;
    if card.default_width != 0 && card.default_height != 0 {
        out_w = card.default_width;
        out_h = card.default_height;
    }
    for c in card.clamps {
        out_w = c.width;
        out_h = c.height;
        if w <= c.request_width && h <= c.request_height {
            break;
        }
    }
    (out_w & !1, out_h & !1)
}

/// getenv(3) without allocation failure modes; returns None when unset.
fn getenv_opt(key: &str) -> Option<String> {
    let c_key = std::ffi::CString::new(key).ok()?;
    // SAFETY: c_key is a valid NUL-terminated string.
    let p = unsafe { libc::getenv(c_key.as_ptr()) };
    if p.is_null() {
        return None;
    }
    // SAFETY: p is a valid NUL-terminated string returned by getenv.
    Some(
        unsafe { std::ffi::CStr::from_ptr(p) }
            .to_string_lossy()
            .into_owned(),
    )
}
