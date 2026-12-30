// SPDX-License-Identifier: GPL-2.0-only
//! Coherent DMA buffer allocator and PCI bus-master control.
//!
//! Port of the userspace DMA mapping layer in
//! `tools/opengc570d-userd/src/gc570d-userspace.c` (lines 364-533 and
//! 699-716): a process-global table of `mmap`'d anonymous blocks that are
//! pinned into the IOMMU through `VFIO_IOMMU_MAP_DMA`, with a small
//! free-block cache, plus the `pci_set_master`/`pci_clear_master` config
//! space helpers. The C original guards all of this with the single
//! global `g_dma_map_lock`; this module mirrors that with one global
//! `Mutex`.

use std::sync::{Mutex, MutexGuard, OnceLock};

use crate::dev::Gc570dDev;

/// C `GC570D_MAX_DMA_MAPPINGS` (gc570d-userspace.c:364).
pub const GC570D_MAX_DMA_MAPPINGS: usize = 64;
/// C `GC570D_DMA_CACHE_BLOCKS` (gc570d-userspace.c:371).
pub const GC570D_DMA_CACHE_BLOCKS: u32 = 16;
/// C `GC570D_DMA_CACHE_BYTES` (gc570d-userspace.c:372).
pub const GC570D_DMA_CACHE_BYTES: usize = 32 * 1024 * 1024;
/// 64 KB guard gap between consecutive IOVAs (gc570d-userspace.c:487).
const IOVA_GUARD: u64 = 0x10000;
/// C `g_next_iova` initial value (gc570d-userspace.c:377).
const NEXT_IOVA_START: u64 = 0x1000_0000;

/* PCI config space constants (linux/pci_regs.h). */
pub const PCI_COMMAND: u64 = 0x04;
pub const PCI_COMMAND_MEMORY: u16 = 0x0002;
pub const PCI_COMMAND_MASTER: u16 = 0x0004;
pub const PCI_COMMAND_INTX_DISABLE: u16 = 0x0400;

/// C `struct gc570d_dma_mapping` (gc570d-userspace.c:365-370).
#[derive(Clone, Copy)]
struct DmaMapping {
    in_use: bool,
    vaddr: *mut u8,
    iova: u64,
    aligned_size: usize,
}

impl Default for DmaMapping {
    fn default() -> Self {
        DmaMapping {
            in_use: false,
            vaddr: std::ptr::null_mut(),
            iova: 0,
            aligned_size: 0,
        }
    }
}

// SAFETY: the raw pointer is only dereferenced while the global map lock
// is held or by the owner of an allocated buffer; the mapping table itself
// is only reached through the global Mutex.
unsafe impl Send for DmaMapping {}

struct DmaMapState {
    table: [DmaMapping; GC570D_MAX_DMA_MAPPINGS],
    cached_blocks: u32,
    cached_bytes: usize,
    next_iova: u64,
}

fn state() -> &'static Mutex<DmaMapState> {
    static STATE: OnceLock<Mutex<DmaMapState>> = OnceLock::new();
    STATE.get_or_init(|| {
        Mutex::new(DmaMapState {
            table: [DmaMapping::default(); GC570D_MAX_DMA_MAPPINGS],
            cached_blocks: 0,
            cached_bytes: 0,
            next_iova: NEXT_IOVA_START,
        })
    })
}

fn lock_state() -> MutexGuard<'static, DmaMapState> {
    state().lock().unwrap_or_else(|e| e.into_inner())
}

/// A live coherent DMA allocation (C: the `dma_alloc_coherent` return
/// value plus its `dma_handle` out-param).
#[derive(Clone, Copy)]
pub struct DmaBuffer {
    pub vaddr: *mut u8,
    pub iova: u64,
    pub aligned_size: usize,
}

// SAFETY: the buffer is a live mmap region owned by the global table; it
// is freed only through `dma_free_coherent`, which takes it by value.
unsafe impl Send for DmaBuffer {}
// SAFETY: see above; concurrent access is either under the global lock or
// coordinated by the caller exactly as in C.
unsafe impl Sync for DmaBuffer {}

impl DmaBuffer {
    /// The CPU-side slice of the mapping.
    ///
    /// # SAFETY
    /// The mapping must still be allocated (not freed) and no mutable
    /// alias may exist for the lifetime of the slice.
    pub unsafe fn as_slice(&self) -> &'static mut [u8] {
        // SAFETY: invariants documented on the function; the mapping is
        // page-aligned and `aligned_size` bytes long.
        unsafe { std::slice::from_raw_parts_mut(self.vaddr, self.aligned_size) }
    }
}

/// C `page_align_up` (gc570d-userspace.c:379).
pub fn page_align_up(size: usize) -> usize {
    // SAFETY: sysconf is always async-signal-safe and has no failure mode
    // that matters here; a zero result falls back to 4096 like C.
    let pg = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
    let pg = if pg <= 0 { 4096usize } else { pg as usize };
    size.max(1).saturating_add(pg - 1) & !(pg - 1)
}

/// C `gc570d_dma_unmap_locked` (gc570d-userspace.c:386). Caller must hold
/// the global map lock.
fn unmap_locked(dev: &Gc570dDev, st: &mut DmaMapState, idx: usize) {
    let m = &mut st.table[idx];
    if m.vaddr.is_null() {
        return;
    }
    if dev.pdev.vfio.container_fd >= 0 {
        // &self API: the vfio context's region tracker is mutex-guarded,
        // mirroring C's g_dma_map_lock discipline around shared pdev->vfio.
        let _ = dev.pdev.vfio.unmap_dma(m.iova, m.aligned_size);
    }
    // SAFETY: vaddr/aligned_size come from a live mmap created in
    // `dma_alloc_coherent`; the entry is zeroed right after.
    unsafe {
        libc::munmap(m.vaddr as *mut libc::c_void, m.aligned_size);
    }
    *m = DmaMapping::default();
}

/// C `gc570d_dma_cache_drain_locked` (gc570d-userspace.c:396). Caller
/// must hold the global map lock.
fn cache_drain_locked(dev: &Gc570dDev, st: &mut DmaMapState) {
    for i in 0..GC570D_MAX_DMA_MAPPINGS {
        if !st.table[i].in_use && !st.table[i].vaddr.is_null() {
            unmap_locked(dev, st, i);
        }
    }
    st.cached_blocks = 0;
    st.cached_bytes = 0;
}

/// C `gc570d_dma_cache_drain` (gc570d-userspace.c:413).
pub fn dma_cache_drain(dev: &Gc570dDev) {
    let mut st = lock_state();
    cache_drain_locked(dev, &mut st);
}

/// C `dma_alloc_coherent` (gc570d-userspace.c:416).
///
/// Returns `None` on exhaustion or mapping failure, like C's `NULL`.
pub fn dma_alloc_coherent(dev: &Gc570dDev, size: usize) -> Option<DmaBuffer> {
    let aligned = page_align_up(if size == 0 { 4096 } else { size });
    let mut st = lock_state();

    // Reuse a cached mapping of exactly the requested size.
    for i in 0..GC570D_MAX_DMA_MAPPINGS {
        if !st.table[i].in_use
            && !st.table[i].vaddr.is_null()
            && st.table[i].aligned_size == aligned
        {
            st.table[i].in_use = true;
            st.cached_blocks -= 1;
            st.cached_bytes -= st.table[i].aligned_size;
            let m = st.table[i];
            // dma_alloc_coherent() is documented as zeroed memory.
            // SAFETY: the mapping is live and exclusively owned now.
            unsafe {
                std::ptr::write_bytes(m.vaddr, 0, aligned);
            }
            return Some(DmaBuffer {
                vaddr: m.vaddr,
                iova: m.iova,
                aligned_size: m.aligned_size,
            });
        }
    }

    // Find a pristine slot.
    let mut slot: Option<usize> = None;
    for (i, m) in st.table.iter().enumerate() {
        if !m.in_use && m.vaddr.is_null() {
            slot = Some(i);
            break;
        }
    }
    if slot.is_none() {
        // No pristine slot: evict one cached block to make room.
        for i in 0..GC570D_MAX_DMA_MAPPINGS {
            if !st.table[i].in_use && !st.table[i].vaddr.is_null() {
                st.cached_blocks -= 1;
                st.cached_bytes -= st.table[i].aligned_size;
                unmap_locked(dev, &mut st, i);
                slot = Some(i);
                break;
            }
        }
    }
    let slot = slot?;

    // SAFETY: anonymous private mapping, no fd; checked for MAP_FAILED.
    let vaddr = unsafe {
        libc::mmap(
            std::ptr::null_mut(),
            aligned,
            libc::PROT_READ | libc::PROT_WRITE,
            libc::MAP_PRIVATE | libc::MAP_ANONYMOUS | libc::MAP_POPULATE,
            -1,
            0,
        )
    };
    if vaddr == libc::MAP_FAILED {
        return None;
    }
    // Fault in pages before VFIO_IOMMU_MAP_DMA pins them in the kernel.
    // SAFETY: the mapping is `aligned` bytes and exclusively owned.
    unsafe {
        std::ptr::write_bytes(vaddr as *mut u8, 0, aligned);
    }

    let iova = st.next_iova;
    st.next_iova += aligned as u64 + IOVA_GUARD;

    if dev.pdev.vfio.container_fd >= 0 {
        let err = dev.pdev.vfio.map_dma(vaddr as *mut u8, aligned, iova);
        if let Err(e) = err {
            // SAFETY: the mapping was just created above and is not yet
            // published in the table.
            unsafe {
                libc::munmap(vaddr, aligned);
            }
            let exe_hint = std::env::current_exe()
                .map(|p| p.display().to_string())
                .unwrap_or_else(|_| "opengc570d-userd".to_string());
            eprintln!(
                "[gc570d ERR ] VFIO_IOMMU_MAP_DMA failed (size={} iova=0x{:x}): {}\n              Fix: sudo setcap cap_ipc_lock=+ep {}",
                aligned,
                iova,
                std::io::Error::from_raw_os_error(-e),
                exe_hint
            );
            return None;
        }
    }

    st.table[slot] = DmaMapping {
        in_use: true,
        vaddr: vaddr as *mut u8,
        iova,
        aligned_size: aligned,
    };
    Some(DmaBuffer {
        vaddr: vaddr as *mut u8,
        iova,
        aligned_size: aligned,
    })
}

/// C `dma_free_coherent` (gc570d-userspace.c:512). Unknown buffers are
/// reported and ignored, exactly like C.
pub fn dma_free_coherent(dev: &Gc570dDev, size: usize, buf: DmaBuffer) {
    if buf.vaddr.is_null() {
        return;
    }
    let aligned = page_align_up(if size == 0 { 4096 } else { size });
    let mut st = lock_state();

    let mut found: Option<usize> = None;
    for (i, cand) in st.table.iter().enumerate() {
        if cand.in_use && cand.vaddr == buf.vaddr && (buf.iova == 0 || cand.iova == buf.iova) {
            found = Some(i);
            break;
        }
    }
    let Some(idx) = found else {
        eprintln!(
            "[gc570d WARN] dma_free_coherent: unknown buffer {:?} (handle 0x{:x})",
            buf.vaddr, buf.iova
        );
        return;
    };
    if size != 0 && st.table[idx].aligned_size != aligned {
        eprintln!(
            "[gc570d WARN] dma_free_coherent: size {} != mapped {} for {:?}",
            size, st.table[idx].aligned_size, buf.vaddr
        );
    }

    if st.cached_blocks < GC570D_DMA_CACHE_BLOCKS
        && st.cached_bytes + st.table[idx].aligned_size <= GC570D_DMA_CACHE_BYTES
    {
        st.table[idx].in_use = false;
        st.cached_blocks += 1;
        st.cached_bytes += st.table[idx].aligned_size;
    } else {
        unmap_locked(dev, &mut st, idx);
    }
}

/// C `dma_set_mask_and_coherent` (gc570d-userspace.c:547): the userspace
/// shim always succeeds.
pub fn dma_set_mask_and_coherent(_dev: &Gc570dDev, _mask: u64) -> i32 {
    0
}

/// C `pci_set_master` (gc570d-userspace.c:700): set MEMORY|MASTER in the
/// PCI command register through the VFIO device fd, best-effort.
pub fn pci_set_master(dev: &Gc570dDev) {
    let vfio = &dev.pdev.vfio;
    if vfio.device_fd < 0 {
        return;
    }
    let mut cmd: u16 = 0;
    // SAFETY: pread/pwrite on a valid device fd with a valid stack
    // buffer; failures are best-effort like C.
    unsafe {
        if libc::pread(
            vfio.device_fd,
            &mut cmd as *mut u16 as *mut libc::c_void,
            2,
            (vfio.config_offset + PCI_COMMAND) as i64,
        ) == 2
        {
            cmd |= PCI_COMMAND_MEMORY | PCI_COMMAND_MASTER;
            if !vfio.msi_enabled {
                cmd &= !PCI_COMMAND_INTX_DISABLE;
            }
            libc::pwrite(
                vfio.device_fd,
                &cmd as *const u16 as *const libc::c_void,
                2,
                (vfio.config_offset + PCI_COMMAND) as i64,
            );
        }
    }
}

/// C `pci_clear_master` (gc570d-userspace.c:716): intentionally a no-op —
/// bus master stays enabled across VFIO sessions so concurrent DMA
/// channels never drop.
pub fn pci_clear_master(_dev: &Gc570dDev) {}

/// Test/diagnostic helper: run `f` for every in-use mapping (vaddr, iova,
/// size) while holding the global map lock. Lets hardware-free tests
/// emulate the DMA engine writing into capture buffers.
#[doc(hidden)]
pub fn debug_for_each_in_use(f: &mut dyn FnMut(*mut u8, u64, usize)) {
    let st = lock_state();
    for m in st.table.iter() {
        if m.in_use && !m.vaddr.is_null() {
            f(m.vaddr, m.iova, m.aligned_size);
        }
    }
}

/// Test/diagnostic helper: find the in-use mapping whose IOVA range
/// contains `iova` (DMA engines write at frame offsets inside a mapping).
#[doc(hidden)]
pub fn debug_find_by_iova(iova: u64) -> Option<DmaBuffer> {
    let st = lock_state();
    for m in st.table.iter() {
        if m.in_use && !m.vaddr.is_null() && iova >= m.iova && iova < m.iova + m.aligned_size as u64
        {
            return Some(DmaBuffer {
                vaddr: m.vaddr,
                iova: m.iova,
                aligned_size: m.aligned_size,
            });
        }
    }
    None
}

/// Serializes every test that uses the process-global DMA map table
/// (allocator tests and capture-engine tests share it so parallel tests
/// never observe each other's mappings).
#[doc(hidden)]
pub fn test_serial_lock() -> MutexGuard<'static, ()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(()))
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dev::PciDev;
    use crate::mmio::MockMmio;
    use everlive_core::vfio::VfioContext;
    use std::sync::Arc;

    /// Serializes tests that inspect the process-global map table.
    fn test_lock() -> MutexGuard<'static, ()> {
        test_serial_lock()
    }

    fn make_dev() -> Arc<Gc570dDev> {
        Arc::new(Gc570dDev::new(
            PciDev {
                bdf: String::new(),
                vfio: VfioContext::new(),
                irq_event_valid: std::sync::atomic::AtomicBool::new(false),
                resource0_flags: 0,
            },
            Box::new(MockMmio::new(0x1000)),
            0x1000,
        ))
    }

    #[test]
    fn page_align_up_rounds_to_pages() {
        assert_eq!(page_align_up(1), 4096);
        assert_eq!(page_align_up(4096), 4096);
        assert_eq!(page_align_up(4097), 8192);
        assert_eq!(page_align_up(0), 4096);
    }

    #[test]
    fn alloc_zeroed_and_iova_guard() {
        let _g = test_lock();
        let dev = make_dev();
        let a = dma_alloc_coherent(&dev, 8192).expect("alloc a");
        let b = dma_alloc_coherent(&dev, 8192).expect("alloc b");
        assert_ne!(a.vaddr, b.vaddr);
        assert_ne!(a.iova, b.iova);
        // 64 KB guard between IOVAs of equal-sized blocks.
        assert_eq!(b.iova - a.iova, 8192 + IOVA_GUARD);
        // SAFETY: both buffers are live and exclusively owned here.
        unsafe {
            assert!(a.as_slice().iter().all(|&b| b == 0));
        }
        dma_free_coherent(&dev, 8192, a);
        dma_free_coherent(&dev, 8192, b);
        dma_cache_drain(&dev);
    }

    #[test]
    fn free_caches_and_realloc_reuses_same_size() {
        let _g = test_lock();
        let dev = make_dev();
        let a = dma_alloc_coherent(&dev, 4096).expect("alloc");
        let iova = a.iova;
        let vaddr = a.vaddr;
        // SAFETY: live buffer, exclusively owned.
        unsafe {
            a.as_slice()[0] = 0x5a;
        }
        dma_free_coherent(&dev, 4096, a);
        // Same-size alloc reuses the cached block, zeroed, same IOVA.
        let b = dma_alloc_coherent(&dev, 4096).expect("realloc");
        assert_eq!(b.iova, iova);
        assert_eq!(b.vaddr, vaddr);
        // SAFETY: live buffer, exclusively owned.
        unsafe {
            assert!(b.as_slice().iter().all(|&x| x == 0));
        }
        dma_free_coherent(&dev, 4096, b);
        dma_cache_drain(&dev);
    }

    #[test]
    fn free_unknown_buffer_is_ignored() {
        let _g = test_lock();
        let dev = make_dev();
        // A buffer that was never allocated must not corrupt the table.
        dma_free_coherent(
            &dev,
            4096,
            DmaBuffer {
                vaddr: 0xdead_beefusize as *mut u8,
                iova: 0x1234,
                aligned_size: 4096,
            },
        );
        let a = dma_alloc_coherent(&dev, 4096).expect("alloc still works");
        dma_free_coherent(&dev, 4096, a);
        dma_cache_drain(&dev);
    }

    #[test]
    fn cache_drain_releases_cached_blocks() {
        let _g = test_lock();
        let dev = make_dev();
        let a = dma_alloc_coherent(&dev, 4096).expect("alloc");
        dma_free_coherent(&dev, 4096, a);
        {
            let st = lock_state();
            assert_eq!(st.cached_blocks, 1);
        }
        dma_cache_drain(&dev);
        {
            let st = lock_state();
            assert_eq!(st.cached_blocks, 0);
            assert_eq!(st.cached_bytes, 0);
            assert!(st.table.iter().all(|m| m.vaddr.is_null()));
        }
    }

    #[test]
    fn set_mask_always_succeeds_and_clear_master_is_noop() {
        let dev = make_dev();
        assert_eq!(dma_set_mask_and_coherent(&dev, u64::MAX), 0);
        // No device fd: both must be safe no-ops.
        pci_set_master(&dev);
        pci_clear_master(&dev);
    }
}
