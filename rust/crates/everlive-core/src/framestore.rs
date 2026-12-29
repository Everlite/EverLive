// SPDX-License-Identifier: GPL-2.0-only
//! Lock-free shared-memory frame store for EverLive.
//!
//! Port of `everlive_framestore.c`. Publishers write complete YUY2 frames
//! into a POSIX shared-memory object; consumers read a stable snapshot
//! without taking a lock via a seqlock protocol.
//!
//! SHM ABI (version 4) — must match the C layout exactly:
//!
//! ```text
//! Offset  Size  Field
//! 0       4     magic = 0x45564c53 ("EVLS")
//! 4       4     version = 4
//! 8       4     port_count
//! 12      4     slot_count
//! 16      4     frame_stride (64-byte aligned)
//! 20      4     creator_uid
//! 24      32    pci_bdf[32]
//! 56      4     publisher_pid
//! 60      4     reserved1
//! 64      8     heartbeat_ns
//! 72      56    port[0] (struct everlive_framestore_port)
//! 128     56    port[1]
//! 184     8     padding -> payload_offset = 192 (64-byte aligned)
//! 192     ...   payload: port_count * slot_count * frame_stride bytes
//! ```
//!
//! Port struct (56 bytes, 8-byte aligned):
//! ```text
//! 0   8   seq
//! 8   8   timestamp_ns
//! 16  4   width
//! 20  4   height
//! 24  4   no_signal
//! 28  4   streaming
//! 32  4   frame_bytes
//! 36  4   write_idx
//! 40  4   ready_idx
//! 44  4   read_idx
//! 48  4   reserved
//! 52  4   (padding for 8-byte struct alignment)
//! ```
//!
//! Seqlock protocol:
//!   Producer: store seq=odd (Release) -> copy payload -> store metadata
//!   (Relaxed) -> fence (Release) -> store ready_idx (Release) ->
//!   store seq=odd+1 (Release) -> store write_idx (Relaxed).
//!   Reader: load seq (Acquire); retry if odd; load metadata (Acquire);
//!   fence (Acquire); re-load seq (Acquire); retry if changed.
//!
//! Like the C original, this module uses raw syscalls (SYS_mmap, SYS_munmap,
//! SYS_close, SYS_fstat) for the store's private metadata operations so that
//! creating/attaching/destroying a store from inside an LD_PRELOAD ioctl
//! handler can never recurse into the shim's own lock.

use std::sync::atomic::{fence, Ordering};

pub const FRAMESTORE_MAGIC: u32 = 0x4556_4c53; // "EVLS"
pub const FRAMESTORE_VERSION: u32 = 4;
pub const FRAMESTORE_MAX_PORTS: u32 = 2;
pub const FRAMESTORE_MAX_SLOTS: u32 = 8;
pub const FRAMESTORE_NAME_MAX: usize = 64;
pub const FRAMESTORE_ALIGN: usize = 64;
const FRAMESTORE_READ_RETRIES: u32 = 16;

// Header field offsets (must match C struct everlive_framestore_header).
pub const HDR_MAGIC_OFFSET: usize = 0;
pub const HDR_VERSION_OFFSET: usize = 4;
pub const HDR_PORT_COUNT_OFFSET: usize = 8;
pub const HDR_SLOT_COUNT_OFFSET: usize = 12;
pub const HDR_FRAME_STRIDE_OFFSET: usize = 16;
pub const HDR_CREATOR_UID_OFFSET: usize = 20;
pub const HDR_PCI_BDF_OFFSET: usize = 24;
pub const HDR_PCI_BDF_SIZE: usize = 32;
pub const HDR_PUBLISHER_PID_OFFSET: usize = 56;
pub const HDR_RESERVED1_OFFSET: usize = 60;
pub const HDR_HEARTBEAT_OFFSET: usize = 64;
pub const HDR_PORTS_OFFSET: usize = 72;

// Port struct field offsets (relative to port base).
pub const PORT_SEQ_OFFSET: usize = 0;
pub const PORT_TIMESTAMP_OFFSET: usize = 8;
pub const PORT_WIDTH_OFFSET: usize = 16;
pub const PORT_HEIGHT_OFFSET: usize = 20;
pub const PORT_NO_SIGNAL_OFFSET: usize = 24;
pub const PORT_STREAMING_OFFSET: usize = 28;
pub const PORT_FRAME_BYTES_OFFSET: usize = 32;
pub const PORT_WRITE_IDX_OFFSET: usize = 36;
pub const PORT_READY_IDX_OFFSET: usize = 40;
pub const PORT_READ_IDX_OFFSET: usize = 44;
pub const PORT_RESERVED_OFFSET: usize = 48;
pub const PORT_STRUCT_SIZE: usize = 56;

pub const HEADER_SIZE: usize = 184; // 72 + 2 * 56

// ---------------------------------------------------------------------------
// Raw syscall wrappers (avoid LD_PRELOAD interposition recursion)
// ---------------------------------------------------------------------------

/// Raw mmap via syscall, bypassing any LD_PRELOAD interposer.
///
/// # SAFETY
/// Same contract as libc::mmap. `fd` must be a valid open file descriptor
/// (or -1 with MAP_ANONYMOUS). The returned pointer must be checked for
/// MAP_FAILED by the caller.
unsafe fn fs_mmap(
    addr: *mut libc::c_void,
    length: usize,
    prot: i32,
    flags: i32,
    fd: i32,
    offset: i64,
) -> *mut libc::c_void {
    // SAFETY: Direct syscall invocation; arguments are passed through to the
    // kernel unchanged. The caller upholds the mmap contract.
    unsafe {
        libc::syscall(libc::SYS_mmap, addr, length, prot, flags, fd, offset) as *mut libc::c_void
    }
}

/// Raw munmap via syscall.
///
/// # SAFETY
/// `addr`/`length` must describe a currently-mapped region returned by
/// `fs_mmap`.
unsafe fn fs_munmap(addr: *mut libc::c_void, length: usize) -> i32 {
    // SAFETY: Direct syscall; caller guarantees the region is mapped.
    unsafe { libc::syscall(libc::SYS_munmap, addr, length) as i32 }
}

/// Raw close via syscall.
///
/// # SAFETY
/// `fd` must be a valid open file descriptor owned by this process.
unsafe fn fs_close(fd: i32) -> i32 {
    // SAFETY: Direct syscall; caller guarantees fd ownership.
    unsafe { libc::syscall(libc::SYS_close, fd) as i32 }
}

/// Raw fstat via syscall.
///
/// # SAFETY
/// `fd` must be valid; `st` must be a valid, aligned `*mut libc::stat`.
unsafe fn fs_fstat(fd: i32, st: *mut libc::stat) -> i32 {
    // SAFETY: Direct syscall; caller guarantees fd validity and st alignment.
    unsafe { libc::syscall(libc::SYS_fstat, fd, st) as i32 }
}

fn monotonic_now_ns() -> u64 {
    let mut ts: libc::timespec = unsafe { std::mem::zeroed() };
    // SAFETY: ts is a valid out-pointer; CLOCK_MONOTONIC is always valid.
    if unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut ts) } != 0 {
        return 0;
    }
    ts.tv_sec as u64 * 1_000_000_000 + ts.tv_nsec as u64
}

fn sleep_us(usec: u32) {
    let ts = libc::timespec {
        tv_sec: (usec / 1_000_000) as libc::time_t,
        tv_nsec: ((usec % 1_000_000) * 1000) as libc::c_long,
    };
    // SAFETY: ts is a valid timespec; NULL rem is acceptable.
    unsafe {
        libc::nanosleep(&ts, std::ptr::null_mut());
    }
}

fn geteuid() -> u32 {
    // SAFETY: geteuid() is always safe.
    unsafe { libc::geteuid() }
}

fn getpid() -> u32 {
    // SAFETY: getpid() is always safe.
    unsafe { libc::getpid() as u32 }
}

// ---------------------------------------------------------------------------
// Layout computation
// ---------------------------------------------------------------------------

fn align_up(value: usize, alignment: usize) -> usize {
    (value + alignment - 1) & !(alignment - 1)
}

fn calc_layout(port_count: u32, slot_count: u32, frame_stride: u32) -> Option<(usize, usize)> {
    if port_count == 0
        || port_count > FRAMESTORE_MAX_PORTS
        || !(2..=FRAMESTORE_MAX_SLOTS).contains(&slot_count)
        || frame_stride == 0
    {
        return None;
    }
    let frames = (port_count as usize).checked_mul(slot_count as usize)?;
    let payload = frames.checked_mul(frame_stride as usize)?;
    let offset = align_up(HEADER_SIZE, FRAMESTORE_ALIGN);
    let region_size = offset.checked_add(payload)?;
    Some((offset, region_size))
}

// ---------------------------------------------------------------------------
// Frame store handle
// ---------------------------------------------------------------------------

pub struct FrameStore {
    map: *mut u8,
    map_size: usize,
    payload_offset: usize,
    fd: i32,
    owner: bool,
    name: [u8; FRAMESTORE_NAME_MAX],
}

// The frame store is shared across threads; the seqlock protocol handles
// synchronization. The raw pointer is only dereferenced through atomic
// operations or within the seqlock critical sections.
unsafe impl Send for FrameStore {}
unsafe impl Sync for FrameStore {}

#[derive(Debug, Clone, Copy)]
pub struct FrameStoreConfig<'a> {
    pub name: &'a str,
    pub pci_bdf: Option<&'a str>,
    pub port_count: u32,
    pub slot_count: u32,
    pub frame_stride: u32,
}

/// A read view returned by `read_begin`.
#[derive(Debug, Clone, Copy)]
pub struct FrameView {
    pub data: *const u8,
    pub bytes: usize,
    pub width: u32,
    pub height: u32,
    pub no_signal: u32,
    pub streaming: u32,
    pub seq: u64,
    pub timestamp_ns: u64,
    pub slot: u32,
}

impl Default for FrameView {
    fn default() -> Self {
        FrameView {
            data: std::ptr::null(),
            bytes: 0,
            width: 0,
            height: 0,
            no_signal: 0,
            streaming: 0,
            seq: 0,
            timestamp_ns: 0,
            slot: 0,
        }
    }
}

// ---------------------------------------------------------------------------
// Header field accessors (atomic, on raw shared memory)
// ---------------------------------------------------------------------------

/// Read a u32 from shared memory at the given offset.
///
/// # SAFETY
/// `map` must be a valid mapping of at least `offset + 4` bytes.
unsafe fn read_u32(map: *const u8, offset: usize) -> u32 {
    // SAFETY: Caller guarantees the mapping is large enough. The pointer is
    // properly aligned because all header fields are 4-byte aligned within
    // the mapping (which is page-aligned).
    unsafe { std::ptr::read_volatile(map.add(offset) as *const u32) }
}

/// Write a u32 to shared memory at the given offset.
///
/// # SAFETY
/// `map` must be a valid writable mapping of at least `offset + 4` bytes.
unsafe fn write_u32(map: *mut u8, offset: usize, value: u32) {
    // SAFETY: Caller guarantees the mapping is large enough and writable.
    unsafe { std::ptr::write_volatile(map.add(offset) as *mut u32, value) }
}

/// Atomic load of a u64 from shared memory.
///
/// # SAFETY
/// `map` must be a valid mapping; `offset` must be 8-byte aligned within it.
unsafe fn atomic_load_u64(map: *const u8, offset: usize, order: Ordering) -> u64 {
    // SAFETY: Caller guarantees alignment and mapping validity. We use
    // AtomicU64 via pointer cast; the underlying memory is 8-byte aligned
    // because the mapping is page-aligned and all u64 fields are at
    // 8-byte-aligned offsets.
    let ptr = unsafe { map.add(offset) as *const std::sync::atomic::AtomicU64 };
    unsafe { &*ptr }.load(order)
}

/// Atomic store of a u64 to shared memory.
///
/// # SAFETY
/// `map` must be a valid writable mapping; `offset` must be 8-byte aligned.
unsafe fn atomic_store_u64(map: *mut u8, offset: usize, value: u64, order: Ordering) {
    let ptr = unsafe { map.add(offset) as *mut std::sync::atomic::AtomicU64 };
    unsafe { &*ptr }.store(value, order)
}

/// Atomic load of a u32 from shared memory.
///
/// # SAFETY
/// `map` must be a valid mapping; `offset` must be 4-byte aligned within it.
unsafe fn atomic_load_u32(map: *const u8, offset: usize, order: Ordering) -> u32 {
    let ptr = unsafe { map.add(offset) as *const std::sync::atomic::AtomicU32 };
    unsafe { &*ptr }.load(order)
}

/// Atomic store of a u32 to shared memory.
///
/// # SAFETY
/// `map` must be a valid writable mapping; `offset` must be 4-byte aligned.
unsafe fn atomic_store_u32(map: *mut u8, offset: usize, value: u32, order: Ordering) {
    let ptr = unsafe { map.add(offset) as *mut std::sync::atomic::AtomicU32 };
    unsafe { &*ptr }.store(value, order)
}

// ---------------------------------------------------------------------------
// Port base computation
// ---------------------------------------------------------------------------

fn port_base(fs: &FrameStore, port: u32, slot: u32, slot_count: u32, frame_stride: u32) -> *mut u8 {
    // SAFETY: The caller has validated port < port_count and slot < slot_count.
    // The offset arithmetic cannot overflow because calc_layout checked it.
    unsafe {
        fs.map.add(
            fs.payload_offset
                + ((port as usize) * (slot_count as usize) + slot as usize)
                    * (frame_stride as usize),
        )
    }
}

fn port_header_offset(port: u32) -> usize {
    HDR_PORTS_OFFSET + (port as usize) * PORT_STRUCT_SIZE
}

// ---------------------------------------------------------------------------
// Frame consistency check
// ---------------------------------------------------------------------------

fn frame_is_consistent(width: u32, height: u32, frame_bytes: u32, frame_stride: u32) -> bool {
    if width == 0 || height == 0 || frame_bytes == 0 {
        return false;
    }
    if frame_bytes > frame_stride {
        return false;
    }
    // YUY2 has two bytes per pixel; reject geometry that cannot fit.
    let pixels = (width as u64) * (height as u64);
    if pixels > (u32::MAX as u64) / 2 {
        return false;
    }
    let expected = pixels * 2;
    expected == frame_bytes as u64
}

// ---------------------------------------------------------------------------
// Header validation
// ---------------------------------------------------------------------------

fn validate_header(map: *const u8, object_size: usize) -> Result<(usize, usize), i32> {
    // SAFETY: map points to at least HEADER_SIZE bytes (caller maps the
    // header first before calling this).
    let magic = unsafe { read_u32(map, HDR_MAGIC_OFFSET) };
    if magic != FRAMESTORE_MAGIC {
        return Err(-libc::EPROTO);
    }
    let version = unsafe { read_u32(map, HDR_VERSION_OFFSET) };
    if version != FRAMESTORE_VERSION {
        eprintln!("[everlive-framestore] stale shared memory; restart the engine");
        return Err(-libc::EPROTO);
    }
    let creator_uid = unsafe { read_u32(map, HDR_CREATOR_UID_OFFSET) };
    if creator_uid != geteuid() {
        return Err(-libc::EPERM);
    }
    let port_count = unsafe { read_u32(map, HDR_PORT_COUNT_OFFSET) };
    let slot_count = unsafe { read_u32(map, HDR_SLOT_COUNT_OFFSET) };
    let frame_stride = unsafe { read_u32(map, HDR_FRAME_STRIDE_OFFSET) };
    if port_count == 0
        || port_count > FRAMESTORE_MAX_PORTS
        || !(2..=FRAMESTORE_MAX_SLOTS).contains(&slot_count)
    {
        return Err(-libc::EPROTO);
    }
    if frame_stride == 0 || (frame_stride as usize) % FRAMESTORE_ALIGN != 0 {
        return Err(-libc::EPROTO);
    }
    let (offset, region) =
        calc_layout(port_count, slot_count, frame_stride).ok_or(-libc::EPROTO)?;
    if object_size < region {
        return Err(-libc::EPROTO);
    }
    Ok((offset, region))
}

// ---------------------------------------------------------------------------
// Public API
// ---------------------------------------------------------------------------

impl FrameStore {
    /// Create (or truncate and reinitialise) a store.
    pub fn create(cfg: &FrameStoreConfig) -> Option<Box<FrameStore>> {
        let name_bytes = cfg.name.as_bytes();
        if name_bytes.is_empty() || name_bytes[0] != b'/' || name_bytes.len() >= FRAMESTORE_NAME_MAX
        {
            return None;
        }
        if cfg.frame_stride == 0 || cfg.frame_stride > u32::MAX - (FRAMESTORE_ALIGN as u32 - 1) {
            return None;
        }
        let frame_stride = align_up(cfg.frame_stride as usize, FRAMESTORE_ALIGN) as u32;
        let (payload_offset, region_size) =
            calc_layout(cfg.port_count, cfg.slot_count, frame_stride)?;

        let c_name = std::ffi::CString::new(cfg.name).ok()?;
        // SAFETY: c_name is a valid NUL-terminated string.
        let fd = unsafe { libc::shm_open(c_name.as_ptr(), libc::O_CREAT | libc::O_RDWR, 0o600) };
        if fd < 0 {
            return None;
        }

        // Verify regular file owned by us.
        let mut st: libc::stat = unsafe { std::mem::zeroed() };
        // SAFETY: fd is valid; st is a valid out-pointer.
        if unsafe { fs_fstat(fd, &mut st) } != 0
            || st.st_mode & libc::S_IFMT != libc::S_IFREG
            || st.st_uid != geteuid()
        {
            // SAFETY: fd is valid.
            unsafe { fs_close(fd) };
            return None;
        }

        // SAFETY: fd is valid.
        if unsafe { libc::fchmod(fd, 0o600) } != 0 {
            unsafe { fs_close(fd) };
            return None;
        }

        // SAFETY: fd is valid; st is valid.
        if unsafe { fs_fstat(fd, &mut st) } != 0 || st.st_mode & 0o7777 != 0o600 {
            unsafe { fs_close(fd) };
            return None;
        }

        // SAFETY: fd is valid; region_size was checked for overflow.
        if unsafe { libc::ftruncate(fd, region_size as i64) } != 0 {
            unsafe { fs_close(fd) };
            return None;
        }

        // SAFETY: fd is valid; region_size > 0.
        let map = unsafe {
            fs_mmap(
                std::ptr::null_mut(),
                region_size,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_SHARED,
                fd,
                0,
            )
        };
        if map as isize == -1 {
            unsafe { fs_close(fd) };
            return None;
        }

        // SAFETY: fd and st are valid.
        if unsafe { fs_fstat(fd, &mut st) } != 0 || (st.st_size as usize) < region_size {
            unsafe {
                fs_munmap(map, region_size);
                fs_close(fd);
            }
            return None;
        }

        let map_ptr = map as *mut u8;

        // Zero the segment, then write the header.
        // SAFETY: map_ptr is a valid writable mapping of region_size bytes.
        unsafe {
            std::ptr::write_bytes(map_ptr, 0, region_size);

            write_u32(map_ptr, HDR_MAGIC_OFFSET, FRAMESTORE_MAGIC);
            write_u32(map_ptr, HDR_VERSION_OFFSET, FRAMESTORE_VERSION);
            write_u32(map_ptr, HDR_PORT_COUNT_OFFSET, cfg.port_count);
            write_u32(map_ptr, HDR_SLOT_COUNT_OFFSET, cfg.slot_count);
            write_u32(map_ptr, HDR_FRAME_STRIDE_OFFSET, frame_stride);
            write_u32(map_ptr, HDR_CREATOR_UID_OFFSET, geteuid());
            write_u32(map_ptr, HDR_PUBLISHER_PID_OFFSET, getpid());

            if let Some(bdf) = cfg.pci_bdf {
                let bdf_bytes = bdf.as_bytes();
                let n = bdf_bytes.len().min(HDR_PCI_BDF_SIZE - 1);
                std::ptr::copy_nonoverlapping(
                    bdf_bytes.as_ptr(),
                    map_ptr.add(HDR_PCI_BDF_OFFSET),
                    n,
                );
                *map_ptr.add(HDR_PCI_BDF_OFFSET + n) = 0;
            }

            // heartbeat_ns is already zero from write_bytes.

            for p in 0..cfg.port_count {
                let port_off = port_header_offset(p);
                write_u32(map_ptr, port_off + PORT_NO_SIGNAL_OFFSET, 1);
                write_u32(map_ptr, port_off + PORT_WRITE_IDX_OFFSET, 0);
                write_u32(map_ptr, port_off + PORT_READY_IDX_OFFSET, 0);
                write_u32(map_ptr, port_off + PORT_READ_IDX_OFFSET, 0);
            }
        }

        let mut name_arr = [0u8; FRAMESTORE_NAME_MAX];
        name_arr[..name_bytes.len()].copy_from_slice(name_bytes);

        Some(Box::new(FrameStore {
            map: map_ptr,
            map_size: region_size,
            payload_offset,
            fd,
            owner: true,
            name: name_arr,
        }))
    }

    /// Attach to an existing store read-only.
    pub fn attach(name: &str) -> Option<Box<FrameStore>> {
        let name_bytes = name.as_bytes();
        if name_bytes.is_empty() || name_bytes[0] != b'/' || name_bytes.len() >= FRAMESTORE_NAME_MAX
        {
            return None;
        }
        let c_name = std::ffi::CString::new(name).ok()?;
        // SAFETY: c_name is valid.
        let fd = unsafe { libc::shm_open(c_name.as_ptr(), libc::O_RDONLY, 0) };
        if fd < 0 {
            return None;
        }

        let mut st: libc::stat = unsafe { std::mem::zeroed() };
        // SAFETY: fd and st are valid.
        if unsafe { fs_fstat(fd, &mut st) } != 0
            || st.st_mode & libc::S_IFMT != libc::S_IFREG
            || st.st_uid != geteuid()
            || st.st_mode & 0o7777 != 0o600
            || (st.st_size as usize) < HEADER_SIZE
        {
            unsafe { fs_close(fd) };
            return None;
        }

        // Map just the header first to validate.
        // SAFETY: fd is valid; HEADER_SIZE > 0.
        let header_map = unsafe {
            fs_mmap(
                std::ptr::null_mut(),
                HEADER_SIZE,
                libc::PROT_READ,
                libc::MAP_SHARED,
                fd,
                0,
            )
        };
        if header_map as isize == -1 {
            unsafe { fs_close(fd) };
            return None;
        }

        let (payload_offset, region_size) =
            match validate_header(header_map as *const u8, st.st_size as usize) {
                Ok(v) => v,
                Err(_) => {
                    unsafe {
                        fs_munmap(header_map, HEADER_SIZE);
                        fs_close(fd);
                    }
                    return None;
                }
            };

        // SAFETY: header_map is a valid mapping of HEADER_SIZE bytes.
        unsafe { fs_munmap(header_map, HEADER_SIZE) };

        // Map the full region read-only.
        // SAFETY: fd is valid; region_size was validated.
        let map = unsafe {
            fs_mmap(
                std::ptr::null_mut(),
                region_size,
                libc::PROT_READ,
                libc::MAP_SHARED,
                fd,
                0,
            )
        };
        if map as isize == -1 {
            unsafe { fs_close(fd) };
            return None;
        }

        let mut name_arr = [0u8; FRAMESTORE_NAME_MAX];
        name_arr[..name_bytes.len()].copy_from_slice(name_bytes);

        // SAFETY: fd is valid; we are done with it (read-only attach keeps
        // only the mapping).
        unsafe { fs_close(fd) };

        Some(Box::new(FrameStore {
            map: map as *mut u8,
            map_size: region_size,
            payload_offset,
            fd: -1,
            owner: false,
            name: name_arr,
        }))
    }

    /// Resolve the POSIX shared-memory name for a card engine.
    pub fn resolve_name(
        model_slug: &str,
        pci_bdf: Option<&str>,
        override_name: Option<&str>,
        buf: &mut [u8],
    ) -> i32 {
        if model_slug.is_empty() || buf.is_empty() {
            return -libc::EINVAL;
        }

        // 1. override_name
        if let Some(ov) = override_name {
            if !ov.is_empty() {
                return validate_shm_candidate(ov, buf);
            }
        }

        // 2. $EVERLIVE_SHM_<UPPER_SLUG>
        let env_key = format!(
            "EVERLIVE_SHM_{}",
            model_slug.replace('-', "_").to_ascii_uppercase()
        );
        if let Ok(env_val) = std::env::var(&env_key) {
            if !env_val.is_empty() {
                return validate_shm_candidate(&env_val, buf);
            }
        }

        // 3. $EVERLIVE_SHM (only for registered capture card models)
        if crate::card::card_resources_for(model_slug).is_some() {
            if let Ok(env_val) = std::env::var("EVERLIVE_SHM") {
                if !env_val.is_empty() {
                    return validate_shm_candidate(&env_val, buf);
                }
            }
        }

        // 4. Manifest per-BDF template when EVERLIVE_CARD_ISOLATE=1
        let isolate = std::env::var("EVERLIVE_CARD_ISOLATE")
            .map(|v| v == "1")
            .unwrap_or(false);
        if isolate {
            if let Some(bdf) = pci_bdf {
                if !bdf.is_empty() {
                    return match crate::card::card_shm_name(model_slug, Some(bdf), buf) {
                        Ok(_) => 0,
                        Err(e) => e,
                    };
                }
            }
        }

        // 5. Manifest default shm_name
        match crate::card::card_shm_name(model_slug, None, buf) {
            Ok(_) => 0,
            Err(e) => e,
        }
    }

    pub fn bdf(&self) -> &str {
        // SAFETY: self.map is a valid mapping; the BDF field is NUL-terminated
        // within its 32-byte field.
        unsafe {
            let ptr = self.map.add(HDR_PCI_BDF_OFFSET);
            let mut len = 0;
            while len < HDR_PCI_BDF_SIZE && *ptr.add(len) != 0 {
                len += 1;
            }
            std::str::from_utf8_unchecked(std::slice::from_raw_parts(ptr, len))
        }
    }

    pub fn port_count(&self) -> u32 {
        // SAFETY: self.map is valid; offset is within the header.
        unsafe { read_u32(self.map, HDR_PORT_COUNT_OFFSET) }
    }

    pub fn slot_count(&self) -> u32 {
        unsafe { read_u32(self.map, HDR_SLOT_COUNT_OFFSET) }
    }

    pub fn frame_stride(&self) -> u32 {
        unsafe { read_u32(self.map, HDR_FRAME_STRIDE_OFFSET) }
    }

    /// Publish one complete frame to `port`.
    pub fn publish(
        &self,
        port: u32,
        frame: &[u8],
        width: u32,
        height: u32,
        no_signal: bool,
        streaming: bool,
    ) -> bool {
        if frame.is_empty() || !self.owner {
            return false;
        }
        let port_count = self.port_count();
        let slot_count = self.slot_count();
        let frame_stride = self.frame_stride();

        // SAFETY: self.map is valid; reading header fields.
        let creator_uid = unsafe { read_u32(self.map, HDR_CREATOR_UID_OFFSET) };
        if creator_uid != geteuid() {
            return false;
        }
        if port >= port_count || frame.len() > frame_stride as usize {
            return false;
        }
        if !frame_is_consistent(width, height, frame.len() as u32, frame_stride) {
            return false;
        }

        let port_off = port_header_offset(port);

        // Seqlock publish protocol (matches C __atomic builtins exactly).
        // SAFETY: All offsets are within the validated mapping and properly
        // aligned for their types.
        unsafe {
            let mut slot = atomic_load_u32(
                self.map,
                port_off + PORT_WRITE_IDX_OFFSET,
                Ordering::Relaxed,
            );
            if slot >= slot_count {
                slot = 0;
            }
            let seq = atomic_load_u64(self.map, port_off + PORT_SEQ_OFFSET, Ordering::Relaxed);

            // Publish an odd sequence before touching the payload.
            let odd_seq = if seq & 1 == 1 { seq } else { seq + 1 };
            atomic_store_u64(
                self.map,
                port_off + PORT_SEQ_OFFSET,
                odd_seq,
                Ordering::Release,
            );

            // Copy the payload (benign race with readers; they re-check seq).
            let dst = port_base(self, port, slot, slot_count, frame_stride);
            std::ptr::copy_nonoverlapping(frame.as_ptr(), dst, frame.len());

            let now = monotonic_now_ns();
            atomic_store_u32(
                self.map,
                port_off + PORT_WIDTH_OFFSET,
                width,
                Ordering::Relaxed,
            );
            atomic_store_u32(
                self.map,
                port_off + PORT_HEIGHT_OFFSET,
                height,
                Ordering::Relaxed,
            );
            atomic_store_u32(
                self.map,
                port_off + PORT_FRAME_BYTES_OFFSET,
                frame.len() as u32,
                Ordering::Relaxed,
            );
            atomic_store_u32(
                self.map,
                port_off + PORT_NO_SIGNAL_OFFSET,
                if no_signal { 1 } else { 0 },
                Ordering::Relaxed,
            );
            atomic_store_u32(
                self.map,
                port_off + PORT_STREAMING_OFFSET,
                if streaming { 1 } else { 0 },
                Ordering::Relaxed,
            );
            atomic_store_u64(
                self.map,
                port_off + PORT_TIMESTAMP_OFFSET,
                now,
                Ordering::Relaxed,
            );
            atomic_store_u64(self.map, HDR_HEARTBEAT_OFFSET, now, Ordering::Release);

            fence(Ordering::Release);
            atomic_store_u32(
                self.map,
                port_off + PORT_READY_IDX_OFFSET,
                slot,
                Ordering::Release,
            );
            atomic_store_u64(
                self.map,
                port_off + PORT_SEQ_OFFSET,
                odd_seq + 1,
                Ordering::Release,
            );
            atomic_store_u32(
                self.map,
                port_off + PORT_WRITE_IDX_OFFSET,
                (slot + 1) % slot_count,
                Ordering::Relaxed,
            );
        }
        true
    }

    /// Begin a zero-copy read of the newest published frame.
    pub fn read_begin(&self, port: u32, out: &mut FrameView) -> bool {
        *out = FrameView::default();
        let port_count = self.port_count();
        if port >= port_count {
            return false;
        }
        let slot_count = self.slot_count();
        let frame_stride = self.frame_stride();
        let port_off = port_header_offset(port);

        for _ in 0..FRAMESTORE_READ_RETRIES {
            // SAFETY: All offsets are within the validated mapping.
            unsafe {
                let seq1 = atomic_load_u64(self.map, port_off + PORT_SEQ_OFFSET, Ordering::Acquire);
                if seq1 == 0 {
                    return false;
                }
                if seq1 & 1 == 1 {
                    sleep_us(50);
                    continue;
                }

                let slot = atomic_load_u32(
                    self.map,
                    port_off + PORT_READY_IDX_OFFSET,
                    Ordering::Acquire,
                );
                let width =
                    atomic_load_u32(self.map, port_off + PORT_WIDTH_OFFSET, Ordering::Acquire);
                let height =
                    atomic_load_u32(self.map, port_off + PORT_HEIGHT_OFFSET, Ordering::Acquire);
                let frame_bytes = atomic_load_u32(
                    self.map,
                    port_off + PORT_FRAME_BYTES_OFFSET,
                    Ordering::Acquire,
                );
                let no_signal = atomic_load_u32(
                    self.map,
                    port_off + PORT_NO_SIGNAL_OFFSET,
                    Ordering::Acquire,
                );
                let streaming = atomic_load_u32(
                    self.map,
                    port_off + PORT_STREAMING_OFFSET,
                    Ordering::Acquire,
                );
                let timestamp_ns = atomic_load_u64(
                    self.map,
                    port_off + PORT_TIMESTAMP_OFFSET,
                    Ordering::Acquire,
                );

                fence(Ordering::Acquire);
                let seq2 = atomic_load_u64(self.map, port_off + PORT_SEQ_OFFSET, Ordering::Acquire);

                if seq2 != seq1 {
                    sleep_us(50);
                    continue;
                }
                if slot >= slot_count
                    || !frame_is_consistent(width, height, frame_bytes, frame_stride)
                {
                    sleep_us(50);
                    continue;
                }

                out.data = port_base(self, port, slot, slot_count, frame_stride) as *const u8;
                out.bytes = frame_bytes as usize;
                out.width = width;
                out.height = height;
                out.no_signal = no_signal;
                out.streaming = streaming;
                out.seq = seq1;
                out.timestamp_ns = timestamp_ns;
                out.slot = slot;
                return true;
            }
        }
        false
    }

    /// Validate that the frame view is still the one the producer published.
    pub fn read_validate(&self, port: u32, frame: &FrameView) -> bool {
        if port >= FRAMESTORE_MAX_PORTS || frame.seq == 0 || frame.seq & 1 == 1 {
            return false;
        }
        if port >= self.port_count() {
            return false;
        }
        let port_off = port_header_offset(port);
        fence(Ordering::Acquire);
        // SAFETY: offset is within the validated mapping.
        unsafe {
            atomic_load_u64(self.map, port_off + PORT_SEQ_OFFSET, Ordering::Acquire) == frame.seq
        }
    }

    /// Copy the newest stable frame into `dst`.
    pub fn read_snapshot(&self, port: u32, dst: &mut [u8], out: &mut FrameView) -> bool {
        *out = FrameView::default();
        if dst.is_empty() {
            return false;
        }
        let port_count = self.port_count();

        for _ in 0..8 {
            let mut frame = FrameView::default();
            if !self.read_begin(port, &mut frame) {
                // read_begin already retries odd-sequence contention.
                // A zero sequence means no frame has ever been published.
                if port >= port_count {
                    break;
                }
                let port_off = port_header_offset(port);
                // SAFETY: offset is within the mapping.
                let seq = unsafe {
                    atomic_load_u64(self.map, port_off + PORT_SEQ_OFFSET, Ordering::Acquire)
                };
                if seq == 0 {
                    break;
                }
                sleep_us(100);
                continue;
            }

            if frame.bytes > dst.len() {
                dst.fill(0);
                return false;
            }

            // SAFETY: frame.data points into the shared mapping at a validated
            // slot; frame.bytes was validated against frame_stride.
            unsafe {
                std::ptr::copy_nonoverlapping(frame.data, dst.as_mut_ptr(), frame.bytes);
            }
            if self.read_validate(port, &frame) {
                *out = frame;
                out.data = dst.as_ptr();
                return true;
            }
            sleep_us(100);
        }

        dst.fill(0);
        *out = FrameView::default();
        false
    }

    /// True when the publisher heartbeat is recent enough.
    pub fn alive(&self, max_age_ns: u64) -> bool {
        // SAFETY: self.map is valid; heartbeat offset is within the header.
        let heartbeat =
            unsafe { atomic_load_u64(self.map, HDR_HEARTBEAT_OFFSET, Ordering::Acquire) };
        if heartbeat == 0 {
            return false;
        }
        let now = monotonic_now_ns();
        if now == 0 {
            return false;
        }
        let age = now.saturating_sub(heartbeat);
        age <= max_age_ns
    }

    /// Reset a port to its initial state.
    pub fn reset(&self, port: u32) {
        if !self.owner {
            return;
        }
        // SAFETY: reading header field from valid mapping.
        let creator_uid = unsafe { read_u32(self.map, HDR_CREATOR_UID_OFFSET) };
        if creator_uid != geteuid() || port >= self.port_count() {
            return;
        }
        let port_off = port_header_offset(port);
        // SAFETY: all offsets are within the validated mapping.
        unsafe {
            atomic_store_u64(self.map, port_off + PORT_SEQ_OFFSET, 0, Ordering::Release);
            atomic_store_u64(
                self.map,
                port_off + PORT_TIMESTAMP_OFFSET,
                0,
                Ordering::Relaxed,
            );
            atomic_store_u32(self.map, port_off + PORT_WIDTH_OFFSET, 0, Ordering::Relaxed);
            atomic_store_u32(
                self.map,
                port_off + PORT_HEIGHT_OFFSET,
                0,
                Ordering::Relaxed,
            );
            atomic_store_u32(
                self.map,
                port_off + PORT_FRAME_BYTES_OFFSET,
                0,
                Ordering::Relaxed,
            );
            atomic_store_u32(
                self.map,
                port_off + PORT_NO_SIGNAL_OFFSET,
                1,
                Ordering::Release,
            );
            atomic_store_u32(
                self.map,
                port_off + PORT_STREAMING_OFFSET,
                0,
                Ordering::Release,
            );
            atomic_store_u32(
                self.map,
                port_off + PORT_WRITE_IDX_OFFSET,
                0,
                Ordering::Relaxed,
            );
            atomic_store_u32(
                self.map,
                port_off + PORT_READY_IDX_OFFSET,
                0,
                Ordering::Relaxed,
            );
            atomic_store_u32(
                self.map,
                port_off + PORT_READ_IDX_OFFSET,
                0,
                Ordering::Relaxed,
            );
        }
    }

    /// Set the advertised geometry for a port before the first frame.
    pub fn set_geometry(&self, port: u32, width: u32, height: u32) {
        if !self.owner {
            return;
        }
        let creator_uid = unsafe { read_u32(self.map, HDR_CREATOR_UID_OFFSET) };
        if creator_uid != geteuid() || port >= self.port_count() {
            return;
        }
        let port_off = port_header_offset(port);
        unsafe {
            atomic_store_u32(
                self.map,
                port_off + PORT_WIDTH_OFFSET,
                width,
                Ordering::Relaxed,
            );
            atomic_store_u32(
                self.map,
                port_off + PORT_HEIGHT_OFFSET,
                height,
                Ordering::Relaxed,
            );
        }
    }

    /// Mark a port as temporarily unavailable.
    pub fn mark_no_signal(&self, port: u32) {
        if !self.owner {
            return;
        }
        let creator_uid = unsafe { read_u32(self.map, HDR_CREATOR_UID_OFFSET) };
        if creator_uid != geteuid() || port >= self.port_count() {
            return;
        }
        let port_off = port_header_offset(port);
        unsafe {
            atomic_store_u32(
                self.map,
                port_off + PORT_NO_SIGNAL_OFFSET,
                1,
                Ordering::Release,
            );
            atomic_store_u32(
                self.map,
                port_off + PORT_STREAMING_OFFSET,
                0,
                Ordering::Release,
            );
        }
    }

    /// Name of the POSIX SHM object.
    pub fn name(&self) -> &str {
        let end = self
            .name
            .iter()
            .position(|&b| b == 0)
            .unwrap_or(self.name.len());
        std::str::from_utf8(&self.name[..end]).unwrap_or("")
    }
}

impl Drop for FrameStore {
    fn drop(&mut self) {
        // When we created the store, unlink only if it is still the same
        // inode that this handle created.
        let mut ours = false;
        if self.owner && self.fd >= 0 {
            let c_name = std::ffi::CString::new(self.name()).ok();
            if let Some(c_name) = c_name {
                // SAFETY: c_name is valid.
                let probe = unsafe { libc::shm_open(c_name.as_ptr(), libc::O_RDONLY, 0) };
                if probe >= 0 {
                    let mut created: libc::stat = unsafe { std::mem::zeroed() };
                    let mut current: libc::stat = unsafe { std::mem::zeroed() };
                    // SAFETY: both fds are valid; stat pointers are valid.
                    if unsafe { fs_fstat(self.fd, &mut created) } == 0
                        && unsafe { fs_fstat(probe, &mut current) } == 0
                        && created.st_dev == current.st_dev
                        && created.st_ino == current.st_ino
                    {
                        ours = true;
                    }
                    // SAFETY: probe is valid.
                    unsafe { fs_close(probe) };
                }
            }
        }

        if !self.map.is_null() && self.map_size > 0 {
            // SAFETY: map/map_size describe our mapping.
            unsafe { fs_munmap(self.map as *mut libc::c_void, self.map_size) };
        }
        if self.fd >= 0 {
            // SAFETY: fd is ours.
            unsafe { fs_close(self.fd) };
        }
        if self.owner && ours {
            if let Ok(c_name) = std::ffi::CString::new(self.name()) {
                // SAFETY: c_name is valid.
                unsafe { libc::shm_unlink(c_name.as_ptr()) };
            }
        }
    }
}

fn validate_shm_candidate(cand: &str, buf: &mut [u8]) -> i32 {
    if cand.is_empty() || buf.is_empty() {
        return -libc::EINVAL;
    }
    let bytes = cand.as_bytes();
    if bytes[0] != b'/' || bytes.len() < 2 || cand[1..].contains('/') {
        return -libc::EINVAL;
    }
    if bytes.len() >= FRAMESTORE_NAME_MAX || bytes.len() >= buf.len() {
        return -libc::ENAMETOOLONG;
    }
    buf[..bytes.len()].copy_from_slice(bytes);
    buf[bytes.len()] = 0;
    0
}
