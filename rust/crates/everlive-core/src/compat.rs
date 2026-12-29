// SPDX-License-Identifier: GPL-2.0-only
//! Shared userspace compatibility definitions for EverLive VFIO engines.
//!
//! Port of `tools/libeverlive-core/everlive_compat.h`: kernel-style MMIO
//! accessors (volatile + acquire/release fences + little-endian conversion),
//! timing primitives, `[EVERLIVE]`-prefixed logging, and bit/math helpers.
//!
//! Also provides [`Bar0`], a safe abstraction over a live BAR0 MMIO mapping
//! that encapsulates all raw-pointer MMIO access for the engine crates.

use std::fmt;
use std::io::Write;
use std::ptr::NonNull;

// ---------------------------------------------------------------------------
// Bit / math helpers (everlive_compat.h)
// ---------------------------------------------------------------------------

/// `BIT(nr)` — `1UL << nr` (unsigned long is 64-bit on the target).
pub const fn bit(nr: u32) -> u64 {
    1u64 << nr
}

/// `GENMASK(h, l)` from everlive_compat.h (64-bit unsigned long).
pub const fn genmask(h: u32, l: u32) -> u64 {
    (u64::MAX - (1u64 << l) + 1) & (u64::MAX >> (63 - h))
}

// ---------------------------------------------------------------------------
// Sleep / delay wrappers (everlive_compat.h)
// ---------------------------------------------------------------------------

/// POSIX `usleep(3)` as used directly by the engine sources.
pub fn usleep(us: u32) {
    // SAFETY: usleep takes the delay by value and retains no pointers.
    unsafe {
        libc::usleep(us);
    }
}

/// `usleep_range(min_us, max_us)` — the C helper sleeps for `min_us` and
/// ignores `max_us` entirely (nanosleep with no remaining-time output).
pub fn usleep_range(min_us: u64, _max_us: u64) {
    let req = libc::timespec {
        tv_sec: (min_us / 1_000_000) as libc::time_t,
        tv_nsec: ((min_us % 1_000_000) * 1000) as libc::c_long,
    };
    // SAFETY: `req` is a valid timespec; the rem pointer is NULL like C.
    unsafe {
        libc::nanosleep(&req, std::ptr::null_mut());
    }
}

/// `msleep(msecs)` — wraps usleep_range(msecs*1000, msecs*1000).
pub fn msleep(msecs: u32) {
    usleep_range(msecs as u64 * 1000, msecs as u64 * 1000);
}

/// `udelay(usecs)` — wraps usleep_range(usecs, usecs).
pub fn udelay(usecs: u64) {
    usleep_range(usecs, usecs);
}

// ---------------------------------------------------------------------------
// Logging (everlive_compat.h: pr_info / pr_warn / pr_err / pr_debug)
//
// The prefix is per translation unit in C: libeverlive-core is compiled
// without EVERLIVE_COMPAT_LOG_PREFIX (default "EVERLIVE"), while the
// opengc573-userd Makefile passes -DEVERLIVE_COMPAT_LOG_PREFIX='"GC573-USER"'
// for every gc573_user_*.c file. The macros below default to "EVERLIVE";
// crates that mirror a C binary built with a custom prefix (everlive-gc573)
// call the log_*_prefix functions through their own local macros.
// pr_debug is a no-op in C (its arguments are not evaluated); the macro
// here likewise discards them.
// ---------------------------------------------------------------------------

#[doc(hidden)]
pub fn log_info_prefix(prefix: &str, args: fmt::Arguments) {
    let _ = writeln!(std::io::stdout(), "[{}] {}", prefix, args);
}

#[doc(hidden)]
pub fn log_warn_prefix(prefix: &str, args: fmt::Arguments) {
    let _ = writeln!(std::io::stdout(), "[{}][WARN] {}", prefix, args);
}

#[doc(hidden)]
pub fn log_err_prefix(prefix: &str, args: fmt::Arguments) {
    let _ = writeln!(std::io::stderr(), "[{}][ERROR] {}", prefix, args);
}

#[doc(hidden)]
pub fn log_info(args: fmt::Arguments) {
    log_info_prefix("EVERLIVE", args);
}

#[doc(hidden)]
pub fn log_warn(args: fmt::Arguments) {
    log_warn_prefix("EVERLIVE", args);
}

#[doc(hidden)]
pub fn log_err(args: fmt::Arguments) {
    log_err_prefix("EVERLIVE", args);
}

/// `pr_info(fmt, ...)` — prints `[EVERLIVE] <msg>` to stdout.
#[macro_export]
macro_rules! pr_info {
    ($($arg:tt)*) => { $crate::compat::log_info(format_args!($($arg)*)) };
}

/// `pr_warn(fmt, ...)` — prints `[EVERLIVE][WARN] <msg>` to stdout.
#[macro_export]
macro_rules! pr_warn {
    ($($arg:tt)*) => { $crate::compat::log_warn(format_args!($($arg)*)) };
}

/// `pr_err(fmt, ...)` — prints `[EVERLIVE][ERROR] <msg>` to stderr.
#[macro_export]
macro_rules! pr_err {
    ($($arg:tt)*) => { $crate::compat::log_err(format_args!($($arg)*)) };
}

/// `pr_debug(fmt, ...)` — no-op, exactly like the C macro (arguments are
/// not evaluated).
#[macro_export]
macro_rules! pr_debug {
    ($($arg:tt)*) => {{}};
}

// ---------------------------------------------------------------------------
// Raw MMIO accessors (everlive_compat.h readb/writeb/readw/writew/readl/
// writel): volatile access + acquire fence after reads / release fence
// before writes + little-endian conversion.
// ---------------------------------------------------------------------------

/// `readb(addr)` — volatile u8 load + acquire fence.
///
/// # SAFETY
/// `addr` must point to a readable MMIO byte within a live mapping.
pub unsafe fn readb(addr: *const u8) -> u8 {
    // SAFETY: Caller guarantees a valid MMIO address.
    let val = unsafe { std::ptr::read_volatile(addr) };
    std::sync::atomic::fence(std::sync::atomic::Ordering::Acquire);
    val
}

/// `writeb(val, addr)` — release fence + volatile u8 store.
///
/// # SAFETY
/// `addr` must point to a writable MMIO byte within a live mapping.
pub unsafe fn writeb(addr: *mut u8, val: u8) {
    std::sync::atomic::fence(std::sync::atomic::Ordering::Release);
    // SAFETY: Caller guarantees a valid MMIO address.
    unsafe { std::ptr::write_volatile(addr, val) }
}

/// `readw(addr)` — volatile u16 load + acquire fence + le16toh.
///
/// # SAFETY
/// `addr` must be 2-byte aligned and point to a readable MMIO word.
pub unsafe fn readw(addr: *const u16) -> u16 {
    // SAFETY: Caller guarantees a valid, aligned MMIO address.
    let val = unsafe { std::ptr::read_volatile(addr) };
    std::sync::atomic::fence(std::sync::atomic::Ordering::Acquire);
    u16::from_le(val)
}

/// `writew(val, addr)` — release fence + volatile u16 store + htole16.
///
/// # SAFETY
/// `addr` must be 2-byte aligned and point to a writable MMIO word.
pub unsafe fn writew(addr: *mut u16, val: u16) {
    std::sync::atomic::fence(std::sync::atomic::Ordering::Release);
    // SAFETY: Caller guarantees a valid, aligned MMIO address.
    unsafe { std::ptr::write_volatile(addr, val.to_le()) }
}

/// `readl(addr)` — volatile u32 load + acquire fence + le32toh.
///
/// # SAFETY
/// `addr` must be 4-byte aligned and point to a readable MMIO dword.
pub unsafe fn readl(addr: *const u32) -> u32 {
    // SAFETY: Caller guarantees a valid, aligned MMIO address.
    let val = unsafe { std::ptr::read_volatile(addr) };
    std::sync::atomic::fence(std::sync::atomic::Ordering::Acquire);
    u32::from_le(val)
}

/// `writel(val, addr)` — release fence + volatile u32 store + htole32.
///
/// # SAFETY
/// `addr` must be 4-byte aligned and point to a writable MMIO dword.
pub unsafe fn writel(addr: *mut u32, val: u32) {
    std::sync::atomic::fence(std::sync::atomic::Ordering::Release);
    // SAFETY: Caller guarantees a valid, aligned MMIO address.
    unsafe { std::ptr::write_volatile(addr, val.to_le()) }
}

// ---------------------------------------------------------------------------
// Bar0 — safe abstraction over a live BAR0 MMIO mapping
// ---------------------------------------------------------------------------

/// A live, non-null BAR0 MMIO mapping of `len` bytes.
///
/// Possessing a `Bar0` witnesses that the mapping is valid; all accessor
/// methods are therefore safe and encapsulate the raw volatile accesses
/// (with the same fences as the C `readl`/`writel` helpers). Out-of-range
/// offsets panic with a clear message instead of invoking the undefined
/// behavior C would have.
#[derive(Clone, Copy, Debug)]
pub struct Bar0 {
    ptr: NonNull<u8>,
    len: usize,
}

// SAFETY: A Bar0 witnesses a process-wide live MMIO mapping; the mapping
// does not move or free itself, and all accesses go through volatile
// operations with acquire/release fences, so sharing across threads matches
// how the C engines use the BAR0 pointer.
unsafe impl Send for Bar0 {}
// SAFETY: See the Send impl above.
unsafe impl Sync for Bar0 {}

impl Bar0 {
    /// Wrap a raw BAR0 mapping.
    ///
    /// Returns `None` for a null pointer or zero length (the cases C checks
    /// with `if (!bar0) return -EINVAL;`).
    ///
    /// # SAFETY
    /// `ptr..ptr+len` must be a live, mapped MMIO region that stays valid
    /// for as long as any copy of the returned `Bar0` is used, and `ptr`
    /// must be at least 4-byte aligned (all register accesses are 32-bit).
    pub unsafe fn from_raw(ptr: *mut u8, len: usize) -> Option<Self> {
        if len == 0 {
            return None;
        }
        Some(Bar0 {
            ptr: NonNull::new(ptr)?,
            len,
        })
    }

    /// Length of the mapping in bytes.
    pub fn len(&self) -> usize {
        self.len
    }

    /// True when the mapping has zero length (never for a constructed Bar0).
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    #[inline]
    fn check(&self, offset: usize, width: usize) {
        assert!(
            offset.saturating_add(width) <= self.len,
            "MMIO access at offset {:#x} (width {}) outside BAR0 mapping of {:#x} bytes",
            offset,
            width,
            self.len
        );
    }

    #[inline]
    fn addr(&self, offset: usize) -> *mut u8 {
        // SAFETY: check() proved offset is within the mapping; the mapping
        // is live for the lifetime of self (see from_raw contract).
        unsafe { self.ptr.as_ptr().add(offset) }
    }

    /// `readb(base + offset)`.
    pub fn readb(&self, offset: usize) -> u8 {
        self.check(offset, 1);
        // SAFETY: bounds-checked above; mapping is live (from_raw contract).
        unsafe { readb(self.addr(offset)) }
    }

    /// `writeb(val, base + offset)`.
    pub fn writeb(&self, offset: usize, val: u8) {
        self.check(offset, 1);
        // SAFETY: bounds-checked above; mapping is live (from_raw contract).
        unsafe { writeb(self.addr(offset), val) }
    }

    /// `readw(base + offset)` — offset must be 2-byte aligned.
    pub fn readw(&self, offset: usize) -> u16 {
        self.check(offset, 2);
        // SAFETY: bounds-checked above; mapping is live (from_raw contract).
        unsafe { readw(self.addr(offset) as *const u16) }
    }

    /// `writew(val, base + offset)` — offset must be 2-byte aligned.
    pub fn writew(&self, offset: usize, val: u16) {
        self.check(offset, 2);
        // SAFETY: bounds-checked above; mapping is live (from_raw contract).
        unsafe { writew(self.addr(offset) as *mut u16, val) }
    }

    /// `readl(base + offset)` — offset must be 4-byte aligned.
    pub fn readl(&self, offset: usize) -> u32 {
        self.check(offset, 4);
        // SAFETY: bounds-checked above; mapping is live (from_raw contract).
        unsafe { readl(self.addr(offset) as *const u32) }
    }

    /// `writel(val, base + offset)` — offset must be 4-byte aligned.
    pub fn writel(&self, offset: usize, val: u32) {
        self.check(offset, 4);
        // SAFETY: bounds-checked above; mapping is live (from_raw contract).
        unsafe { writel(self.addr(offset) as *mut u32, val) }
    }
}
