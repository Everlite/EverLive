// SPDX-License-Identifier: GPL-2.0-only
//! MMIO access layer for the GC570D bridge.
//!
//! The C driver accesses BAR0 through `readl`/`writel` from
//! `everlive_compat.h` (volatile access + acquire/release fences, no bounds
//! checks). The port routes every register access through the [`Mmio`]
//! trait so that:
//! - production uses [`Bar0Mmio`] over the VFIO BAR0 mapping with the exact
//!   C ordering semantics (release fence before writes, acquire fence after
//!   reads, little-endian conversion);
//! - unit tests use [`MockMmio`], a register file with write-1-to-clear
//!   emulation for the IRQ status register and a device-model hook.
//!
//! All `unsafe` is isolated in `Bar0Mmio`.

use std::sync::atomic::{AtomicU32, Ordering};

use crate::regs::GC570D_REG_IRQ_STATUS;

/// Register access interface (C: `readl`/`writel` on `gc->bar0 + off`).
pub trait Mmio: Send + Sync {
    /// 32-bit little-endian MMIO read at `offset` (C `readl`).
    fn readl(&self, offset: u32) -> u32;
    /// 32-bit little-endian MMIO write at `offset` (C `writel`).
    fn writel(&self, offset: u32, val: u32);
    /// Length of the mapped register space in bytes.
    fn len(&self) -> usize;

    /// Whether the mapped register space is empty.
    fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/* ------------------------------------------------------------------ */
/* Real BAR0 mapping                                                   */
/* ------------------------------------------------------------------ */

/// MMIO over the VFIO BAR0 mapping.
///
/// # Safety invariants
/// `ptr` must be a valid mapping of at least `len` bytes for the entire
/// lifetime of this value; the mapping is only unmapped during teardown
/// after all threads that hold a reference to the device have been joined
/// (mirrors the C teardown order).
pub struct Bar0Mmio {
    ptr: *mut u8,
    len: usize,
}

// SAFETY: see the struct docs — the mapping outlives all users and is
// accessed through volatile reads/writes only.
unsafe impl Send for Bar0Mmio {}
// SAFETY: same; concurrent MMIO access is exactly what the hardware
// expects (the C driver accesses BAR0 from several threads).
unsafe impl Sync for Bar0Mmio {}

impl Bar0Mmio {
    /// Wrap an existing BAR0 mapping.
    ///
    /// # Safety
    /// `ptr` must be valid for `len` bytes for the lifetime of the value
    /// (see the struct docs).
    pub unsafe fn new(ptr: *mut u8, len: usize) -> Self {
        Bar0Mmio { ptr, len }
    }
}

impl Mmio for Bar0Mmio {
    fn readl(&self, offset: u32) -> u32 {
        debug_assert!(
            (offset as usize) + 4 <= self.len,
            "readl out of BAR0 bounds: offset=0x{:x} len=0x{:x}",
            offset,
            self.len
        );
        // SAFETY: bounds checked above (and guaranteed by the constructor
        // contract in release builds, matching C's unchecked access); the
        // mapping is valid per the struct invariants. Volatile read plus
        // acquire fence matches everlive_compat.h `readl`.
        unsafe {
            let p = self.ptr.add(offset as usize) as *const u32;
            let val = std::ptr::read_volatile(p);
            std::sync::atomic::fence(Ordering::Acquire);
            u32::from_le(val)
        }
    }

    fn writel(&self, offset: u32, val: u32) {
        debug_assert!(
            (offset as usize) + 4 <= self.len,
            "writel out of BAR0 bounds: offset=0x{:x} len=0x{:x}",
            offset,
            self.len
        );
        // SAFETY: same argument as readl; release fence before the
        // volatile write matches everlive_compat.h `writel`.
        unsafe {
            std::sync::atomic::fence(Ordering::Release);
            let p = self.ptr.add(offset as usize) as *mut u32;
            std::ptr::write_volatile(p, val.to_le());
        }
    }

    fn len(&self) -> usize {
        self.len
    }
}

/* ------------------------------------------------------------------ */
/* Mock register file (unit tests)                                     */
/* ------------------------------------------------------------------ */

/// Device-model hook invoked after every mock write. The callback receives
/// the mock itself so it can update status registers / raise IRQ bits to
/// emulate the hardware completing a transaction.
pub type MockHook = Box<dyn Fn(&MockMmio, u32, u32) + Send + Sync>;

/// Optional device-model read hook invoked on every mock read. Returning
/// `Some(value)` overrides the stored register value; `None` falls through
/// to the register file. The hook must not call [`MockMmio::readl`]
/// (the hook mutex is held while it runs); use `get_reg`/`set_reg`.
pub type MockReadHook = Box<dyn Fn(&MockMmio, u32) -> Option<u32> + Send + Sync>;

/// In-memory register file emulating the bridge for unit tests.
///
/// - `GC570D_REG_IRQ_STATUS` is write-1-to-clear, like the real hardware
///   (the C driver acks IRQs by writing the bit mask back).
/// - All other registers are plain read/write storage.
/// - An optional hook runs after each write so tests can emulate the I2C
///   controller / DMA engine responding to commands.
pub struct MockMmio {
    regs: Vec<AtomicU32>,
    hook: std::sync::Mutex<Option<MockHook>>,
    read_hook: std::sync::Mutex<Option<MockReadHook>>,
}

impl MockMmio {
    /// Create a mock with `len` bytes of register space (must be a
    /// multiple of 4).
    pub fn new(len: usize) -> Self {
        assert_eq!(len % 4, 0);
        let mut regs = Vec::with_capacity(len / 4);
        regs.resize_with(len / 4, || AtomicU32::new(0));
        MockMmio {
            regs,
            hook: std::sync::Mutex::new(None),
            read_hook: std::sync::Mutex::new(None),
        }
    }

    /// Install the device-model hook (replaces any previous hook).
    pub fn set_hook(&self, hook: Option<MockHook>) {
        *self.hook.lock().unwrap_or_else(|e| e.into_inner()) = hook;
    }

    /// Install the device-model read hook (replaces any previous hook).
    pub fn set_read_hook(&self, hook: Option<MockReadHook>) {
        *self.read_hook.lock().unwrap_or_else(|e| e.into_inner()) = hook;
    }

    /// Direct register store for test setup / device models.
    pub fn set_reg(&self, offset: u32, val: u32) {
        self.regs[(offset / 4) as usize].store(val, Ordering::SeqCst);
    }

    /// Direct register load for test assertions.
    pub fn get_reg(&self, offset: u32) -> u32 {
        self.regs[(offset / 4) as usize].load(Ordering::SeqCst)
    }

    /// Raise IRQ status bits (device-model helper): sets the bits in the
    /// IRQ status register.
    pub fn raise_irq(&self, bits: u32) {
        self.regs[(GC570D_REG_IRQ_STATUS / 4) as usize].fetch_or(bits, Ordering::SeqCst);
    }
}

impl Mmio for MockMmio {
    fn readl(&self, offset: u32) -> u32 {
        {
            let hook = self.read_hook.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(h) = hook.as_ref() {
                if let Some(v) = h(self, offset) {
                    return v;
                }
            }
        }
        self.regs[(offset / 4) as usize].load(Ordering::SeqCst)
    }

    fn writel(&self, offset: u32, val: u32) {
        let idx = (offset / 4) as usize;
        if offset == GC570D_REG_IRQ_STATUS {
            // Write-1-to-clear, like the real interrupt status register.
            self.regs[idx].fetch_and(!val, Ordering::SeqCst);
        } else {
            self.regs[idx].store(val, Ordering::SeqCst);
        }
        let hook = self.hook.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(h) = hook.as_ref() {
            h(self, offset, val);
        }
    }

    fn len(&self) -> usize {
        self.regs.len() * 4
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mock_irq_status_is_write_one_to_clear() {
        let m = MockMmio::new(0x200);
        m.raise_irq(0b1010);
        assert_eq!(m.readl(GC570D_REG_IRQ_STATUS), 0b1010);
        m.writel(GC570D_REG_IRQ_STATUS, 0b0010);
        assert_eq!(m.readl(GC570D_REG_IRQ_STATUS), 0b1000);
        m.writel(GC570D_REG_IRQ_STATUS, 0b1000);
        assert_eq!(m.readl(GC570D_REG_IRQ_STATUS), 0);
    }

    #[test]
    fn mock_plain_registers_roundtrip() {
        let m = MockMmio::new(0x200);
        m.writel(0x40, 0xdead_beef);
        assert_eq!(m.readl(0x40), 0xdead_beef);
        assert_eq!(m.get_reg(0x40), 0xdead_beef);
        m.set_reg(0x44, 12);
        assert_eq!(m.readl(0x44), 12);
    }

    #[test]
    fn mock_hook_observes_writes() {
        use std::sync::Mutex;
        let seen = std::sync::Arc::new(Mutex::new(Vec::new()));
        let seen2 = std::sync::Arc::clone(&seen);
        let m = MockMmio::new(0x200);
        m.set_hook(Some(Box::new(move |_m, off, val| {
            seen2.lock().unwrap().push((off, val));
        })));
        m.writel(0x10, 4);
        m.writel(0x20, 8);
        let s = seen.lock().unwrap();
        assert_eq!(s.as_slice(), &[(0x10u32, 4u32), (0x20, 8)]);
    }

    #[test]
    fn bar0_mmio_read_write_with_fences() {
        // Exercise Bar0Mmio against a heap buffer standing in for a mapping.
        let mut buf = vec![0u8; 0x100];
        let ptr = buf.as_mut_ptr();
        // SAFETY: buf outlives the Bar0Mmio and is not moved while in use.
        let m = unsafe { Bar0Mmio::new(ptr, buf.len()) };
        m.writel(0x20, 0x1122_3344);
        assert_eq!(m.readl(0x20), 0x1122_3344);
        // Little-endian byte order in the backing memory.
        assert_eq!(buf[0x20], 0x44);
        assert_eq!(buf[0x23], 0x11);
        assert_eq!(m.len(), 0x100);
    }
}
