// SPDX-License-Identifier: GPL-2.0-only
//! Shared VFIO-PCI hardware abstraction layer.
//!
//! Faithful port of `tools/libeverlive-core/everlive_vfio.c` (and the public
//! surface of `everlive_vfio.h`). Unifies VFIO container/group/device setup,
//! sysfs BAR0 size validation and MMIO mapping, IOMMU DMA region
//! tracking/teardown, and MSI/INTx eventfd IRQ wiring.
//!
//! Behavioral parity notes (C source is authoritative):
//! * `VFIO_SET_IOMMU` takes the IOMMU type **by value** (not by pointer).
//! * Error paths return the same negative errno codes as C and emit the same
//!   log lines (INFO/WARN to stdout, ERROR to stderr, `[tag]` prefix).
//! * Teardown (`unmap_all_dma`) always drops tracked regions even when the
//!   kernel ioctl fails, so a broken container can never spin teardown
//!   forever.
//! * `unmap_bar` intentionally preserves `bar0_size`/`bar0_offset` (C
//!   behavior; `test_vfio_teardown.c` asserts it).
//! * The `EVERLIVE_TEST_FAIL_UNMAP_DMA=1` fault-injection hook is ported
//!   for hardware-free teardown testing.
//!
//! All `unsafe` is isolated in this module with explicit SAFETY comments.
//! VFIO ioctl numbers and struct layouts are defined here (from
//! `<linux/vfio.h>`) because the `libc` crate does not export them.

use std::ffi::CString;
use std::io::Write;
use std::path::Path;
use std::sync::{Arc, Mutex};

use crate::card::detect_installed_cards;

pub const VFIO_MAX_DMA_REGIONS: usize = 64;
pub const VFIO_BAR0_MAX_SIZE: u64 = 256 * 1024 * 1024;

pub const VFIO_F_NO_BUS_MASTER: u32 = 1 << 0;
pub const VFIO_F_PREFER_TYPE1V2: u32 = 1 << 1;

const DEFAULT_PCI_SYSFS_ROOT: &str = "/sys/bus/pci/devices";

// ---------------------------------------------------------------------------
// VFIO constants from <linux/vfio.h> (not exported by the libc crate)
//
// Ioctl encoding (from <asm-generic/ioctl.h>):
//   _IOC_NRBITS=8, _IOC_TYPEBITS=8, _IOC_SIZEBITS=14, _IOC_DIRBITS=2
//   _IOC_NRSHIFT=0, _IOC_TYPESHIFT=8, _IOC_SIZESHIFT=16, _IOC_DIRSHIFT=30
//   _IO(type,nr) = _IOC(_IOC_NONE=0, type, nr, 0) = (type << 8) | nr
//
// <linux/vfio.h> defines:
//   #define VFIO_TYPE  (';')   /* 0x3b */
//   #define VFIO_BASE  100
//   #define VFIO_GET_API_VERSION  _IO(VFIO_TYPE, VFIO_BASE + 0)
//   ...
// So VFIO_GET_API_VERSION = (0x3b << 8) | 100 = 0x3b64.
// ---------------------------------------------------------------------------

pub const VFIO_API_VERSION: i32 = 0;
pub const VFIO_TYPE1_IOMMU: u32 = 1;
pub const VFIO_TYPE1V2_IOMMU: u32 = 3;

// Region indices (enum in <linux/vfio.h>, starting at 0).
pub const VFIO_PCI_BAR0_REGION_INDEX: u32 = 0;
pub const VFIO_PCI_BAR1_REGION_INDEX: u32 = 1;
pub const VFIO_PCI_BAR2_REGION_INDEX: u32 = 2;
pub const VFIO_PCI_BAR3_REGION_INDEX: u32 = 3;
pub const VFIO_PCI_BAR4_REGION_INDEX: u32 = 4;
pub const VFIO_PCI_BAR5_REGION_INDEX: u32 = 5;
pub const VFIO_PCI_ROM_REGION_INDEX: u32 = 6;
pub const VFIO_PCI_CONFIG_REGION_INDEX: u32 = 7;
pub const VFIO_PCI_VGA_REGION_INDEX: u32 = 8;

// IRQ indices (enum in <linux/vfio.h>, starting at 0).
pub const VFIO_PCI_INTX_IRQ_INDEX: u32 = 0;
pub const VFIO_PCI_MSI_IRQ_INDEX: u32 = 1;
pub const VFIO_PCI_MSIX_IRQ_INDEX: u32 = 2;
pub const VFIO_PCI_ERR_IRQ_INDEX: u32 = 3;
pub const VFIO_PCI_REQ_IRQ_INDEX: u32 = 4;

pub const VFIO_DMA_MAP_FLAG_READ: u32 = 1 << 0;
pub const VFIO_DMA_MAP_FLAG_WRITE: u32 = 1 << 1;
pub const VFIO_DMA_MAP_FLAG_VADDR: u32 = 1 << 2;

pub const VFIO_DMA_UNMAP_FLAG_GET_DIRTY_BITMAP: u32 = 1 << 0;
pub const VFIO_DMA_UNMAP_FLAG_ALL: u32 = 1 << 1;
pub const VFIO_DMA_UNMAP_FLAG_VADDR: u32 = 1 << 2;

pub const VFIO_IRQ_SET_DATA_NONE: u32 = 1 << 0;
pub const VFIO_IRQ_SET_DATA_BOOL: u32 = 1 << 1;
pub const VFIO_IRQ_SET_DATA_EVENTFD: u32 = 1 << 2;
pub const VFIO_IRQ_SET_ACTION_MASK: u32 = 1 << 3;
pub const VFIO_IRQ_SET_ACTION_UNMASK: u32 = 1 << 4;
pub const VFIO_IRQ_SET_ACTION_TRIGGER: u32 = 1 << 5;

pub const VFIO_REGION_INFO_FLAG_READ: u32 = 1 << 0;
pub const VFIO_REGION_INFO_FLAG_WRITE: u32 = 1 << 1;
pub const VFIO_REGION_INFO_FLAG_MMAP: u32 = 1 << 2;
pub const VFIO_REGION_INFO_FLAG_CAPS: u32 = 1 << 3;

pub const VFIO_IRQ_INFO_EVENTFD: u32 = 1 << 0;
pub const VFIO_IRQ_INFO_MASKABLE: u32 = 1 << 1;
pub const VFIO_IRQ_INFO_AUTOMASKED: u32 = 1 << 2;
pub const VFIO_IRQ_INFO_NORESIZE: u32 = 1 << 3;

pub const VFIO_DEVICE_FLAGS_RESET: u32 = 1 << 0;
pub const VFIO_DEVICE_FLAGS_PCI: u32 = 1 << 1;
pub const VFIO_DEVICE_FLAGS_CAPS: u32 = 1 << 7;

pub const VFIO_GROUP_FLAGS_VIABLE: u32 = 1 << 0;
pub const VFIO_GROUP_FLAGS_CONTAINER_SET: u32 = 1 << 1;

pub const VFIO_IOMMU_INFO_PGSIZES: u32 = 1 << 0;
pub const VFIO_IOMMU_INFO_CAPS: u32 = 1 << 1;

/// VFIO ioctl type byte: `';'` (0x3b) per <linux/vfio.h>.
pub const VFIO_TYPE: u64 = b';' as u64;
/// VFIO ioctl base number: 100 per <linux/vfio.h>.
pub const VFIO_BASE: u64 = 100;

/// Encode a VFIO ioctl number: `_IO(VFIO_TYPE, VFIO_BASE + nr)`.
/// All VFIO ioctls use `_IO` (no direction/size bits) in <linux/vfio.h>.
const fn vfio_io(nr: u64) -> u64 {
    (VFIO_TYPE << 8) | (VFIO_BASE + nr)
}

pub const VFIO_GET_API_VERSION: u64 = vfio_io(0); // 0x3b64
pub const VFIO_CHECK_EXTENSION: u64 = vfio_io(1); // 0x3b65
pub const VFIO_SET_IOMMU: u64 = vfio_io(2); // 0x3b66
pub const VFIO_GROUP_GET_STATUS: u64 = vfio_io(3); // 0x3b67
pub const VFIO_GROUP_SET_CONTAINER: u64 = vfio_io(4); // 0x3b68
pub const VFIO_GROUP_UNSET_CONTAINER: u64 = vfio_io(5); // 0x3b69
pub const VFIO_GROUP_GET_DEVICE_FD: u64 = vfio_io(6); // 0x3b6a
pub const VFIO_DEVICE_GET_INFO: u64 = vfio_io(7); // 0x3b6b
pub const VFIO_DEVICE_GET_REGION_INFO: u64 = vfio_io(8); // 0x3b6c
pub const VFIO_DEVICE_GET_IRQ_INFO: u64 = vfio_io(9); // 0x3b6d
pub const VFIO_DEVICE_SET_IRQS: u64 = vfio_io(10); // 0x3b6e
pub const VFIO_DEVICE_RESET: u64 = vfio_io(11); // 0x3b6f
pub const VFIO_DEVICE_GET_PCI_HOT_RESET_INFO: u64 = vfio_io(12); // 0x3b70
pub const VFIO_DEVICE_PCI_HOT_RESET: u64 = vfio_io(13); // 0x3b71
pub const VFIO_DEVICE_QUERY_GFX_PLANE: u64 = vfio_io(14); // 0x3b72
pub const VFIO_DEVICE_GET_GFX_DMABUF: u64 = vfio_io(15); // 0x3b73
pub const VFIO_DEVICE_IOEVENTFD: u64 = vfio_io(16); // 0x3b74

// IOMMU ioctls (these share the same number space as the device ioctls
// above 12 — VFIO_IOMMU_GET_INFO is VFIO_BASE + 12, MAP_DMA is +13,
// UNMAP_DMA is +14, ENABLE is +15, DISABLE is +16; they are distinguished
// by which fd they are issued on).
pub const VFIO_IOMMU_GET_INFO: u64 = vfio_io(12); // 0x3b70
pub const VFIO_IOMMU_MAP_DMA: u64 = vfio_io(13); // 0x3b71
pub const VFIO_IOMMU_UNMAP_DMA: u64 = vfio_io(14); // 0x3b72
pub const VFIO_IOMMU_ENABLE: u64 = vfio_io(15); // 0x3b73
pub const VFIO_IOMMU_DISABLE: u64 = vfio_io(16); // 0x3b74

// PCI config space constants.
pub const PCI_COMMAND: u64 = 0x04;

// ---------------------------------------------------------------------------
// VFIO struct layouts (must match <linux/vfio.h> exactly)
// ---------------------------------------------------------------------------

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct VfioRegionInfo {
    pub argsz: u32,
    pub flags: u32,
    pub index: u32,
    pub cap_offset: u32,
    pub size: u64,
    pub offset: u64,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct VfioIrqInfo {
    pub argsz: u32,
    pub flags: u32,
    pub index: u32,
    pub count: u32,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct VfioIrqSet {
    pub argsz: u32,
    pub flags: u32,
    pub index: u32,
    pub start: u32,
    pub count: u32,
    // Followed by variable-length data[] in the C struct.
}

/// `struct vfio_irq_set` followed by one eventfd in data[] — the exact
/// 24-byte buffer C builds on the stack in `everlive_vfio_setup_msi`.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
struct VfioIrqSetEventfd {
    hdr: VfioIrqSet,
    data: i32,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct VfioIommuType1DmaMap {
    pub argsz: u32,
    pub flags: u32,
    pub vaddr: u64,
    pub iova: u64,
    pub size: u64,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct VfioIommuType1DmaUnmap {
    pub argsz: u32,
    pub flags: u32,
    pub iova: u64,
    pub size: u64,
    // Followed by variable-length data[] in the C struct.
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct VfioGroupStatus {
    pub argsz: u32,
    pub flags: u32,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct VfioDeviceInfo {
    pub argsz: u32,
    pub flags: u32,
    pub num_regions: u32,
    pub num_irqs: u32,
    pub cap_offset: u32,
    pub pad: u32,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct VfioIommuType1Info {
    pub argsz: u32,
    pub flags: u32,
    pub iova_pgsizes: u64,
    pub cap_offset: u32,
    pub pad: u32,
}

// ---------------------------------------------------------------------------
// Public types
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VfioLogLevel {
    Info,
    Warn,
    Err,
}

/// Log callback mirroring `everlive_vfio_ops.log`. Receives the formatted
/// message (without the `[tag]` prefix, which the callback replaces).
pub type VfioLogFn = Arc<dyn Fn(VfioLogLevel, &str) + Send + Sync>;

/// Device-discovery callback mirroring `everlive_vfio_ops.find_device`.
/// Returns 0 on success (filling `out_bdf`/`out_group`) or a negative errno.
pub type VfioFindDeviceFn = Arc<dyn Fn(&mut String, &mut i32) -> i32 + Send + Sync>;

/// Port of `struct everlive_vfio_ops` (policy/discovery/logging hooks).
#[derive(Clone, Default)]
pub struct VfioOps {
    /// Default: "EVERLIVE-VFIO".
    pub log_tag: Option<String>,
    /// Registry slug for default discovery.
    pub model_slug: Option<String>,
    /// Label for "Found <label> at ...".
    pub card_label: Option<String>,
    /// Error text when discovery fails.
    pub not_found_msg: Option<String>,
    /// Hint when /dev/vfio/<group> fails.
    pub bind_hint: Option<String>,
    /// Default: "Mapped BAR0 MMIO".
    pub bar0_mapped_label: Option<String>,
    /// Optional sysfs override for tests.
    pub sysfs_pci_root: Option<String>,
    /// VFIO_F_NO_BUS_MASTER / VFIO_F_PREFER_TYPE1V2.
    pub flags: u32,
    pub find_device: Option<VfioFindDeviceFn>,
    pub log: Option<VfioLogFn>,
}

#[derive(Debug, Clone, Copy)]
pub struct VfioDmaRegion {
    pub vaddr: *mut u8,
    pub size: usize,
    pub iova: u64,
}

// SAFETY: VfioDmaRegion is a plain data struct; the vaddr pointer is only
// dereferenced by the owning VfioContext which guarantees validity.
unsafe impl Send for VfioDmaRegion {}
unsafe impl Sync for VfioDmaRegion {}

/// C `ctx->dma_regions[]` + `ctx->nr_dma_regions` pair, guarded by a
/// Mutex inside [`VfioContext`] so that DMA map/unmap can run through
/// `&self`. The GC570D userspace allocator maps buffers from arbitrary
/// threads under its own global lock, mirroring C's `g_dma_map_lock`
/// discipline around the shared `pdev->vfio`.
#[derive(Clone, Copy)]
pub struct VfioDmaTracker {
    pub regions: [VfioDmaRegion; VFIO_MAX_DMA_REGIONS],
    pub count: usize,
}

impl Default for VfioDmaTracker {
    fn default() -> Self {
        VfioDmaTracker {
            regions: [VfioDmaRegion {
                vaddr: std::ptr::null_mut(),
                size: 0,
                iova: 0,
            }; VFIO_MAX_DMA_REGIONS],
            count: 0,
        }
    }
}

/// Port of `struct everlive_vfio_ctx`.
///
/// Like the C original, this type has no automatic Drop cleanup: callers
/// must call `cleanup()` (or `prepare_inherit()` before exec) explicitly so
/// fd-closing and log-emission order stays identical to C.
pub struct VfioContext {
    pub container_fd: i32,
    pub group_fd: i32,
    pub device_fd: i32,
    pub iommu_group: i32,
    pub pci_addr: [u8; 64],
    /// PCI config space offset within device_fd.
    pub config_offset: u64,
    /// BAR0 MMIO mapping.
    pub bar0: *mut u8,
    pub bar0_size: usize,
    pub bar0_offset: u64,
    /// Userspace DMA regions mapped into the IOMMU (C `dma_regions` +
    /// `nr_dma_regions`), mutex-guarded for `&self` map/unmap.
    pub dma_tracker: Mutex<VfioDmaTracker>,
    /// Interrupts.
    pub irq_efd: i32,
    pub irq_index: u32,
    pub irq_configured: bool,
    pub msi_enabled: bool,
    /// Serializes read/acknowledge pairs on the shared DMA interrupt
    /// status register between the video and audio engines (C: pthread_mutex_t
    /// irq_lock + everlive_vfio_irq_lock/unlock).
    pub irq_lock: Mutex<()>,
    /// Card-specific ops/policy hooks (C: copied by value at ctx_init).
    pub ops: VfioOps,
}

// SAFETY: VfioContext owns raw fds and pointers that are only accessed
// through &mut self methods, under irq_lock, or through the mutex-guarded
// dma_tracker.
unsafe impl Send for VfioContext {}

// SAFETY: every mutable field is either written only through `&mut self`
// methods (setup/teardown, which callers serialize) or guarded by a
// Mutex (dma_tracker, irq_lock); the remaining fields are read-only after
// construction. Shared `&self` map/unmap only touch the mutex-guarded
// tracker and issue ioctls on the (read-only) container fd.
unsafe impl Sync for VfioContext {}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

fn errno() -> i32 {
    std::io::Error::last_os_error()
        .raw_os_error()
        .unwrap_or(libc::EIO)
}

fn strerror(err: i32) -> String {
    // SAFETY: strerror returns a valid, static, NUL-terminated string for
    // any errnum value.
    unsafe { std::ffi::CStr::from_ptr(libc::strerror(err)) }
        .to_string_lossy()
        .into_owned()
}

fn pick_sysfs_root(override_: Option<&str>) -> &str {
    override_
        .filter(|s| !s.is_empty())
        .unwrap_or(DEFAULT_PCI_SYSFS_ROOT)
}

/// Port of `vfio_log_v`: dispatch to the ops log callback, else print with
/// the `[tag]` prefix (INFO/WARN to stdout, ERROR to stderr).
fn log_ops(ops: &VfioOps, level: VfioLogLevel, msg: &str) {
    if let Some(cb) = &ops.log {
        cb(level, msg);
        return;
    }
    let tag = ops
        .log_tag
        .as_deref()
        .filter(|s| !s.is_empty())
        .unwrap_or("EVERLIVE-VFIO");
    match level {
        VfioLogLevel::Info => {
            let _ = writeln!(std::io::stdout(), "[{}] {}", tag, msg);
        }
        VfioLogLevel::Warn => {
            let _ = writeln!(std::io::stdout(), "[{}][WARN] {}", tag, msg);
        }
        VfioLogLevel::Err => {
            let _ = writeln!(std::io::stderr(), "[{}][ERROR] {}", tag, msg);
        }
    }
}

/// Port of `vfio_test_fail_unmap_dma`: hardware-free fault injection for
/// teardown paths (used by test_vfio_teardown.c).
fn test_fail_unmap_dma() -> bool {
    std::env::var("EVERLIVE_TEST_FAIL_UNMAP_DMA")
        .map(|v| v == "1")
        .unwrap_or(false)
}

/// Minimal re-implementation of one `fscanf("%llx")` conversion: skip
/// whitespace, consume an optional `0x` prefix (when followed by a hex
/// digit), then consume hex digits. Returns None on conversion failure.
///
/// This mirrors how C parses `/sys/bus/pci/devices/<bdf>/resource`, where
/// the three conversions may span lines. Sign handling and overflow
/// clamping are omitted: sysfs resource files never contain them.
struct HexScanner<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> HexScanner<'a> {
    fn new(buf: &'a [u8]) -> Self {
        HexScanner { buf, pos: 0 }
    }

    fn scan_u64(&mut self) -> Option<u64> {
        while self.pos < self.buf.len() && self.buf[self.pos].is_ascii_whitespace() {
            self.pos += 1;
        }
        if self.pos + 1 < self.buf.len()
            && self.buf[self.pos] == b'0'
            && (self.buf[self.pos + 1] == b'x' || self.buf[self.pos + 1] == b'X')
            && self.pos + 2 < self.buf.len()
            && self.buf[self.pos + 2].is_ascii_hexdigit()
        {
            self.pos += 2;
        }
        let digits_start = self.pos;
        let mut val: u64 = 0;
        while self.pos < self.buf.len() && self.buf[self.pos].is_ascii_hexdigit() {
            let d = self.buf[self.pos] as char;
            val = val
                .wrapping_mul(16)
                .wrapping_add(d.to_digit(16).unwrap_or(0) as u64);
            self.pos += 1;
        }
        if self.pos == digits_start {
            return None;
        }
        Some(val)
    }
}

// ---------------------------------------------------------------------------
// Discovery (ports of everlive_vfio_find_by_slug / everlive_vfio_resolve)
// ---------------------------------------------------------------------------

/// Port of `everlive_vfio_find_by_slug`: locate a card by registry slug via
/// `everlive_detect_installed_cards` (capped at 8 cards), preferring a match
/// with a valid IOMMU group and falling back to the first slug match.
fn find_by_slug(ops: &VfioOps) -> Result<(String, i32), i32> {
    let slug = match ops.model_slug.as_deref().filter(|s| !s.is_empty()) {
        Some(s) => s,
        None => {
            let msg = ops
                .not_found_msg
                .as_deref()
                .unwrap_or("No PCI address or model slug specified for VFIO discovery");
            log_ops(ops, VfioLogLevel::Err, msg);
            return Err(-libc::ENODEV);
        }
    };

    // detect_installed_cards caps the result at 8 entries like C's
    // `struct everlive_device cards[8]`.
    let cards = detect_installed_cards(ops.sysfs_pci_root.as_deref());
    let mut fallback: Option<(String, i32)> = None;
    for card in &cards {
        if card.desc.model_slug != slug {
            continue;
        }
        if card.iommu_group >= 0 {
            return Ok((card.pci_bdf.clone(), card.iommu_group));
        }
        if fallback.is_none() {
            fallback = Some((card.pci_bdf.clone(), card.iommu_group));
        }
    }

    if let Some((bdf, group)) = fallback {
        return Ok((bdf, group));
    }

    match ops.not_found_msg.as_deref() {
        Some(msg) => log_ops(ops, VfioLogLevel::Err, msg),
        None => log_ops(
            ops,
            VfioLogLevel::Err,
            &format!("No {} device found on PCIe bus!", slug),
        ),
    }
    Err(-libc::ENODEV)
}

/// Port of `everlive_vfio_resolve`: find the card without opening it.
///
/// Returns the PCI BDF and IOMMU group (group may be -1 when the explicit
/// BDF has no iommu_group symlink; `init` rejects that case like C does).
pub fn resolve(pci_addr: Option<&str>, ops: &VfioOps) -> Result<(String, i32), i32> {
    match pci_addr {
        Some(addr) if !addr.is_empty() => {
            let group = VfioContext::read_iommu_group(addr, ops.sysfs_pci_root.as_deref());
            Ok((addr.to_string(), group))
        }
        _ => {
            let mut bdf = String::new();
            let mut group: i32 = -1;
            let ret: i32 = if let Some(find) = &ops.find_device {
                let r = find(&mut bdf, &mut group);
                if r == -libc::ENODEV {
                    if let Some(msg) = ops.not_found_msg.as_deref() {
                        log_ops(ops, VfioLogLevel::Err, msg);
                    }
                }
                r
            } else {
                match find_by_slug(ops) {
                    Ok((b, g)) => {
                        bdf = b;
                        group = g;
                        0
                    }
                    Err(e) => e,
                }
            };
            if ret == 0 {
                Ok((bdf, group))
            } else {
                Err(ret)
            }
        }
    }
}

// ---------------------------------------------------------------------------
// VfioContext
// ---------------------------------------------------------------------------

impl VfioContext {
    /// Port of `everlive_vfio_ctx_init` with NULL ops: safe closed defaults.
    pub fn new() -> Self {
        VfioContext {
            container_fd: -1,
            group_fd: -1,
            device_fd: -1,
            iommu_group: -1,
            pci_addr: [0; 64],
            config_offset: 0,
            bar0: std::ptr::null_mut(),
            bar0_size: 0,
            bar0_offset: 0,
            dma_tracker: Mutex::new(VfioDmaTracker::default()),
            irq_efd: -1,
            irq_index: 0,
            irq_configured: false,
            msi_enabled: false,
            irq_lock: Mutex::new(()),
            ops: VfioOps::default(),
        }
    }

    /// PCI BDF as a string slice (NUL-terminated storage, C `char[64]`).
    pub fn pci_addr_str(&self) -> &str {
        let len = self
            .pci_addr
            .iter()
            .position(|&b| b == 0)
            .unwrap_or(self.pci_addr.len());
        std::str::from_utf8(&self.pci_addr[..len]).unwrap_or("")
    }

    fn set_pci_addr(&mut self, addr: &str) {
        let bytes = addr.as_bytes();
        let n = bytes.len().min(self.pci_addr.len() - 1);
        self.pci_addr[..n].copy_from_slice(&bytes[..n]);
        self.pci_addr[n] = 0;
    }

    fn log(&self, level: VfioLogLevel, msg: &str) {
        log_ops(&self.ops, level, msg);
    }

    /// Port of `everlive_vfio_read_iommu_group`: readlink + strtol with full
    /// validation (leading whitespace allowed, entire remainder must be
    /// consumed, 0 <= val <= INT_MAX).
    pub fn read_iommu_group(bdf: &str, sysfs_pci_root: Option<&str>) -> i32 {
        if bdf.is_empty() {
            return -1;
        }
        let path = format!("{}/{}/iommu_group", pick_sysfs_root(sysfs_pci_root), bdf);
        let link = match std::fs::read_link(&path) {
            Ok(l) => l,
            Err(_) => return -1,
        };
        let target = link.as_os_str().to_string_lossy();
        // C: base = strrchr(link_buf, '/') ? base + 1 : link_buf.
        let base = target.rsplit('/').next().unwrap_or("");
        if base.is_empty() {
            return -1;
        }
        // C: strtol(base, &end, 10) with errno/endptr/*end=='\0'/range checks.
        let val: i64 = match base.trim_start().parse() {
            Ok(v) => v,
            Err(_) => return -1,
        };
        if val < 0 || val > i32::MAX as i64 {
            return -1;
        }
        val as i32
    }

    /// Port of `everlive_vfio_read_sysfs_bar0_size`: parse the first three
    /// `%llx` fields of the `resource` file (flags must be non-zero and
    /// start <= end), fall back to the `resource0` stat size, else -ENODATA.
    pub fn read_sysfs_bar0_size(bdf: &str, sysfs_pci_root: Option<&str>) -> Result<usize, i32> {
        if bdf.is_empty() {
            return Err(-libc::EINVAL);
        }
        let root = pick_sysfs_root(sysfs_pci_root);
        let path = format!("{}/{}/resource", root, bdf);
        if let Ok(content) = std::fs::read(&path) {
            let mut scanner = HexScanner::new(&content);
            let start = scanner.scan_u64();
            let end = scanner.scan_u64();
            let flags = scanner.scan_u64();
            if let (Some(start), Some(end), Some(flags)) = (start, end, flags) {
                if flags != 0 && start <= end && end - start < u64::MAX {
                    return Ok((end - start + 1) as usize);
                }
            }
        }

        // resource0 is only present while the BAR is enabled.
        let path0 = format!("{}/{}/resource0", root, bdf);
        if let Ok(meta) = std::fs::metadata(&path0) {
            if meta.is_file() && meta.len() > 0 {
                return Ok(meta.len() as usize);
            }
        }

        Err(-libc::ENODATA)
    }

    /// Port of `everlive_vfio_validate_bar0_size`. Both sizes must be
    /// non-zero and page-aligned, the sysfs size must not exceed `max_size`
    /// (-E2BIG), and VFIO must not claim more than sysfs advertises
    /// (-EINVAL). Returns the safe mmap length (min of the two).
    pub fn validate_bar0_size(
        region_size: usize,
        sysfs_size: usize,
        page_size: usize,
        max_size: usize,
    ) -> Result<usize, i32> {
        if page_size == 0 {
            return Err(-libc::EINVAL);
        }
        if region_size == 0 || sysfs_size == 0 {
            return Err(-libc::EINVAL);
        }
        if region_size % page_size != 0 || sysfs_size % page_size != 0 {
            return Err(-libc::EINVAL);
        }
        if sysfs_size > max_size {
            return Err(-libc::E2BIG);
        }
        if region_size > sysfs_size {
            return Err(-libc::EINVAL);
        }
        Ok(if region_size < sysfs_size {
            region_size
        } else {
            sysfs_size
        })
    }

    /// Port of `everlive_vfio_init`: initialize VFIO container, group,
    /// device, and BAR0. Uses `self.ops` (set before calling, mirroring C's
    /// ops parameter which is copied into the context).
    pub fn init(&mut self, pci_addr: Option<&str>) -> Result<(), i32> {
        // Raise memlock limit so VFIO can pin large frame buffers without
        // ENOMEM (C: before ctx_init, with getrlimit fallback).
        // SAFETY: `rl` is a valid rlimit struct; setrlimit/getrlimit do not
        // retain the pointer.
        unsafe {
            let rl = libc::rlimit {
                rlim_cur: libc::RLIM_INFINITY,
                rlim_max: libc::RLIM_INFINITY,
            };
            if libc::setrlimit(libc::RLIMIT_MEMLOCK, &rl) < 0 {
                let mut cur = libc::rlimit {
                    rlim_cur: 0,
                    rlim_max: 0,
                };
                if libc::getrlimit(libc::RLIMIT_MEMLOCK, &mut cur) == 0
                    && cur.rlim_cur < cur.rlim_max
                {
                    cur.rlim_cur = cur.rlim_max;
                    libc::setrlimit(libc::RLIMIT_MEMLOCK, &cur);
                }
            }
        }

        // everlive_vfio_ctx_init(ctx, ops): reset to closed defaults but
        // keep the ops the caller installed (C copies them in).
        let ops = self.ops.clone();
        *self = VfioContext::new();
        self.ops = ops;

        let (bdf, group) = resolve(pci_addr, &self.ops)?;
        self.set_pci_addr(&bdf);
        self.iommu_group = group;

        if self.iommu_group < 0 {
            self.log(
                VfioLogLevel::Err,
                &format!(
                    "PCI device {} has no usable IOMMU group (is the IOMMU enabled?)",
                    bdf
                ),
            );
            return Err(-libc::ENODEV);
        }

        let card_label = self
            .ops
            .card_label
            .as_deref()
            .filter(|s| !s.is_empty())
            .unwrap_or("VFIO device");
        self.log(
            VfioLogLevel::Info,
            &format!(
                "Found {} at {} (IOMMU Group {})",
                card_label, bdf, self.iommu_group
            ),
        );

        // 1. Open VFIO container.
        let container_path = CString::new("/dev/vfio/vfio").map_err(|_| -libc::EINVAL)?;
        // SAFETY: container_path is a valid NUL-terminated string.
        self.container_fd =
            unsafe { libc::open(container_path.as_ptr(), libc::O_RDWR | libc::O_CLOEXEC) };
        if self.container_fd < 0 {
            let err = errno();
            self.log(
                VfioLogLevel::Err,
                &format!(
                    "Cannot open /dev/vfio/vfio: {} (Is vfio module loaded?)",
                    strerror(err)
                ),
            );
            return Err(-err);
        }

        // SAFETY: container_fd is valid; VFIO_GET_API_VERSION takes no arg.
        let api_version =
            unsafe { libc::ioctl(self.container_fd, VFIO_GET_API_VERSION as libc::c_ulong) };
        if api_version != VFIO_API_VERSION {
            let err = errno();
            if api_version < 0 {
                self.log(
                    VfioLogLevel::Err,
                    &format!("ioctl(VFIO_GET_API_VERSION) failed: {}", strerror(err)),
                );
                self.cleanup();
                return Err(-err);
            }
            self.log(VfioLogLevel::Err, "Unsupported VFIO API version!");
            self.cleanup();
            return Err(-libc::EINVAL);
        }

        // SAFETY: container_fd is valid; the extension id is passed by value
        // exactly like C's `ioctl(fd, VFIO_CHECK_EXTENSION, VFIO_TYPE1_IOMMU)`.
        let have_type1 = unsafe {
            libc::ioctl(
                self.container_fd,
                VFIO_CHECK_EXTENSION as libc::c_ulong,
                VFIO_TYPE1_IOMMU as libc::c_int,
            )
        };
        if have_type1 <= 0 {
            let err = errno();
            if have_type1 < 0 {
                self.log(
                    VfioLogLevel::Err,
                    &format!("ioctl(VFIO_CHECK_EXTENSION) failed: {}", strerror(err)),
                );
                self.cleanup();
                return Err(-err);
            }
            self.log(
                VfioLogLevel::Err,
                "VFIO_TYPE1_IOMMU extension is not supported by kernel!",
            );
            self.cleanup();
            return Err(-libc::EINVAL);
        }

        // 2. Open IOMMU group.
        let group_path = format!("/dev/vfio/{}", self.iommu_group);
        let group_cstr = CString::new(group_path.clone()).map_err(|_| -libc::EINVAL)?;
        // SAFETY: group_cstr is a valid NUL-terminated string.
        self.group_fd = unsafe { libc::open(group_cstr.as_ptr(), libc::O_RDWR | libc::O_CLOEXEC) };
        if self.group_fd < 0 {
            let err = errno();
            if err == libc::EBUSY {
                self.log(
                    VfioLogLevel::Err,
                    &format!(
                        "Cannot open {}: {} (another process is using the capture card)",
                        group_path,
                        strerror(err)
                    ),
                );
            } else if let Some(hint) = self.ops.bind_hint.as_deref().filter(|s| !s.is_empty()) {
                self.log(
                    VfioLogLevel::Err,
                    &format!("Cannot open {}: {} ({})", group_path, strerror(err), hint),
                );
            } else {
                self.log(
                    VfioLogLevel::Err,
                    &format!(
                        "Cannot open {}: {} (Has vfio-pci claimed the device?)",
                        group_path,
                        strerror(err)
                    ),
                );
            }
            self.cleanup();
            return Err(-err);
        }

        let mut group_status = VfioGroupStatus {
            argsz: std::mem::size_of::<VfioGroupStatus>() as u32,
            flags: 0,
        };
        // SAFETY: group_fd is valid; group_status is a valid writable struct.
        if unsafe {
            libc::ioctl(
                self.group_fd,
                VFIO_GROUP_GET_STATUS as libc::c_ulong,
                &mut group_status,
            )
        } < 0
        {
            let err = errno();
            self.log(
                VfioLogLevel::Err,
                &format!("ioctl(VFIO_GROUP_GET_STATUS) failed: {}", strerror(err)),
            );
            self.cleanup();
            return Err(-err);
        }

        if group_status.flags & VFIO_GROUP_FLAGS_VIABLE == 0 {
            self.log(
                VfioLogLevel::Err,
                &format!(
                    "IOMMU group {} is not viable! Some devices in group might lack drivers.",
                    self.iommu_group
                ),
            );
            self.cleanup();
            return Err(-libc::EBUSY);
        }

        // Attach group to container.
        // SAFETY: group_fd is valid; passes a pointer to container_fd like C.
        if unsafe {
            libc::ioctl(
                self.group_fd,
                VFIO_GROUP_SET_CONTAINER as libc::c_ulong,
                &self.container_fd,
            )
        } < 0
        {
            let err = errno();
            self.log(
                VfioLogLevel::Err,
                &format!("ioctl(VFIO_GROUP_SET_CONTAINER) failed: {}", strerror(err)),
            );
            self.cleanup();
            return Err(-err);
        }

        // Enable Type1 IOMMU (type1v2 first when preferred by policy).
        if let Err(e) = self.set_iommu() {
            self.log(
                VfioLogLevel::Err,
                &format!("ioctl(VFIO_SET_IOMMU) failed: {}", strerror(-e)),
            );
            self.cleanup();
            return Err(e);
        }

        // 3. Get device descriptor.
        let dev_cstr = CString::new(bdf.as_str()).map_err(|_| -libc::EINVAL)?;
        // SAFETY: group_fd is valid; dev_cstr is a valid string pointer.
        self.device_fd = unsafe {
            libc::ioctl(
                self.group_fd,
                VFIO_GROUP_GET_DEVICE_FD as libc::c_ulong,
                dev_cstr.as_ptr(),
            )
        };
        if self.device_fd < 0 {
            let err = errno();
            self.log(
                VfioLogLevel::Err,
                &format!(
                    "ioctl(VFIO_GROUP_GET_DEVICE_FD, {}) failed: {}",
                    bdf,
                    strerror(err)
                ),
            );
            self.cleanup();
            return Err(-err);
        }

        // Query config space offset and enable PCI bus master when requested.
        // Without bus master the FPGA can only DMA when something else
        // happens to set the bit.
        let mut cfg = VfioRegionInfo {
            argsz: std::mem::size_of::<VfioRegionInfo>() as u32,
            flags: 0,
            index: VFIO_PCI_CONFIG_REGION_INDEX,
            cap_offset: 0,
            size: 0,
            offset: 0,
        };
        // SAFETY: device_fd is valid; cfg is a valid writable struct.
        if unsafe {
            libc::ioctl(
                self.device_fd,
                VFIO_DEVICE_GET_REGION_INFO as libc::c_ulong,
                &mut cfg,
            )
        } == 0
        {
            self.config_offset = cfg.offset;
            if self.ops.flags & VFIO_F_NO_BUS_MASTER == 0 {
                let mut command: u16 = 0;
                // SAFETY: device_fd is valid; command points to 2 writable
                // bytes; offset is the config region base + PCI_COMMAND.
                let n = unsafe {
                    libc::pread(
                        self.device_fd,
                        &mut command as *mut u16 as *mut libc::c_void,
                        2,
                        (cfg.offset + PCI_COMMAND) as libc::off_t,
                    )
                };
                if n == 2 && command & 0x0004 == 0 {
                    command |= 0x0006;
                    // SAFETY: same buffer/offset as the pread above.
                    let m = unsafe {
                        libc::pwrite(
                            self.device_fd,
                            &command as *const u16 as *const libc::c_void,
                            2,
                            (cfg.offset + PCI_COMMAND) as libc::off_t,
                        )
                    };
                    if m == 2 {
                        self.log(
                            VfioLogLevel::Info,
                            &format!("PCI bus master enabled (command 0x{:04x})", command),
                        );
                    }
                }
            }
        }

        // 4. Query BAR0 MMIO region.
        let mut bar0_info = VfioRegionInfo {
            argsz: std::mem::size_of::<VfioRegionInfo>() as u32,
            flags: 0,
            index: VFIO_PCI_BAR0_REGION_INDEX,
            cap_offset: 0,
            size: 0,
            offset: 0,
        };
        // SAFETY: device_fd is valid; bar0_info is a valid writable struct.
        if unsafe {
            libc::ioctl(
                self.device_fd,
                VFIO_DEVICE_GET_REGION_INFO as libc::c_ulong,
                &mut bar0_info,
            )
        } < 0
        {
            let err = errno();
            self.log(
                VfioLogLevel::Err,
                &format!(
                    "ioctl(VFIO_DEVICE_GET_REGION_INFO, BAR0) failed: {}",
                    strerror(err)
                ),
            );
            self.cleanup();
            return Err(-err);
        }

        // Never trust the VFIO size on its own: cross-check it against sysfs
        // so a bad descriptor cannot make us mmap an absurd or unaligned
        // window. The validated length is also the one we must unmap later.
        // SAFETY: sysconf(_SC_PAGESIZE) has no pointer arguments.
        let page_size = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
        if page_size <= 0 {
            self.log(VfioLogLevel::Err, "Cannot determine system page size");
            self.cleanup();
            return Err(-libc::EINVAL);
        }
        let sysfs_size = match Self::read_sysfs_bar0_size(&bdf, self.ops.sysfs_pci_root.as_deref())
        {
            Ok(s) => s,
            Err(e) => {
                self.log(
                    VfioLogLevel::Err,
                    &format!(
                        "Cannot read BAR0 size for {} from sysfs: {}",
                        bdf,
                        strerror(-e)
                    ),
                );
                self.cleanup();
                return Err(e);
            }
        };
        let validated_size = match Self::validate_bar0_size(
            bar0_info.size as usize,
            sysfs_size,
            page_size as usize,
            VFIO_BAR0_MAX_SIZE as usize,
        ) {
            Ok(s) => s,
            Err(e) => {
                self.log(
                    VfioLogLevel::Err,
                    &format!(
                        "Refusing BAR0: VFIO size={}, sysfs size={} ({})",
                        bar0_info.size,
                        sysfs_size,
                        strerror(-e)
                    ),
                );
                self.cleanup();
                return Err(e);
            }
        };
        self.bar0_size = validated_size;
        self.bar0_offset = bar0_info.offset;

        // 5. Map BAR0 MMIO into userspace address space.
        // SAFETY: device_fd is valid; bar0_size was validated against sysfs;
        // bar0_offset comes from the kernel's region info.
        let bar0 = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                self.bar0_size,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_SHARED,
                self.device_fd,
                self.bar0_offset as libc::off_t,
            )
        };
        if bar0 == libc::MAP_FAILED {
            let err = errno();
            self.log(
                VfioLogLevel::Err,
                &format!(
                    "mmap(BAR0, size={}) failed: {}",
                    self.bar0_size,
                    strerror(err)
                ),
            );
            self.bar0 = std::ptr::null_mut();
            self.cleanup();
            return Err(-err);
        }
        self.bar0 = bar0 as *mut u8;

        let bar0_label = self
            .ops
            .bar0_mapped_label
            .as_deref()
            .filter(|s| !s.is_empty())
            .unwrap_or("Mapped BAR0 MMIO");
        self.log(
            VfioLogLevel::Info,
            &format!(
                "{} ({} KB) at {:p}",
                bar0_label,
                self.bar0_size / 1024,
                self.bar0
            ),
        );

        Ok(())
    }

    /// Port of `vfio_set_iommu`: optional type1v2 attempt, then type1.
    /// The IOMMU type is passed **by value** (C: `ioctl(fd, VFIO_SET_IOMMU,
    /// VFIO_TYPE1_IOMMU)`), not by pointer.
    fn set_iommu(&self) -> Result<(), i32> {
        if self.ops.flags & VFIO_F_PREFER_TYPE1V2 != 0 {
            // SAFETY: container_fd is valid; type passed by value like C.
            if unsafe {
                libc::ioctl(
                    self.container_fd,
                    VFIO_SET_IOMMU as libc::c_ulong,
                    VFIO_TYPE1V2_IOMMU as libc::c_int,
                )
            } == 0
            {
                return Ok(());
            }
        }
        // SAFETY: container_fd is valid; type passed by value like C.
        if unsafe {
            libc::ioctl(
                self.container_fd,
                VFIO_SET_IOMMU as libc::c_ulong,
                VFIO_TYPE1_IOMMU as libc::c_int,
            )
        } < 0
        {
            return Err(-errno());
        }
        Ok(())
    }

    /// Port of `everlive_vfio_map_dma`. Like C, this performs no page
    /// alignment validation of its own: the caller contract (header doc)
    /// requires page-aligned vaddr and size.
    ///
    /// # SAFETY
    /// `vaddr` must be page-aligned, `size` a multiple of PAGE_SIZE, and the
    /// memory must stay valid and pinned for the duration of the mapping.
    /// Lock the DMA region tracker (poison-tolerant, like the rest of
    /// this crate's lock helpers).
    pub fn lock_dma_tracker(&self) -> std::sync::MutexGuard<'_, VfioDmaTracker> {
        self.dma_tracker.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn map_dma(&self, vaddr: *mut u8, size: usize, iova: u64) -> Result<(), i32> {
        let mut t = self.lock_dma_tracker();
        self.map_dma_locked(&mut t, vaddr, size, iova)
    }

    /// `map_dma` with the tracker lock already held by the caller.
    fn map_dma_locked(
        &self,
        t: &mut VfioDmaTracker,
        vaddr: *mut u8,
        size: usize,
        iova: u64,
    ) -> Result<(), i32> {
        if self.container_fd < 0 || vaddr.is_null() || size == 0 {
            return Err(-libc::EINVAL);
        }

        if t.count >= VFIO_MAX_DMA_REGIONS {
            self.log(
                VfioLogLevel::Err,
                &format!("Too many IOMMU DMA regions (max {})", VFIO_MAX_DMA_REGIONS),
            );
            return Err(-libc::ENOSPC);
        }

        let dma_map = VfioIommuType1DmaMap {
            argsz: std::mem::size_of::<VfioIommuType1DmaMap>() as u32,
            flags: VFIO_DMA_MAP_FLAG_READ | VFIO_DMA_MAP_FLAG_WRITE,
            vaddr: vaddr as u64,
            iova,
            size: size as u64,
        };

        // SAFETY: container_fd is valid; dma_map is a valid struct pointer.
        if unsafe {
            libc::ioctl(
                self.container_fd,
                VFIO_IOMMU_MAP_DMA as libc::c_ulong,
                &dma_map,
            )
        } < 0
        {
            let err = errno();
            self.log(
                VfioLogLevel::Err,
                &format!(
                    "ioctl(VFIO_IOMMU_MAP_DMA, size={}, iova=0x{:x}) failed: {}",
                    size,
                    iova,
                    strerror(err)
                ),
            );
            return Err(-err);
        }

        t.regions[t.count] = VfioDmaRegion { vaddr, size, iova };
        t.count += 1;

        self.log(
            VfioLogLevel::Info,
            &format!(
                "Mapped {} KB DMA buffer (VA: {:p} -> IOVA: 0x{:x})",
                size / 1024,
                vaddr,
                iova
            ),
        );
        Ok(())
    }

    /// Port of `everlive_vfio_unmap_dma`, including the
    /// `EVERLIVE_TEST_FAIL_UNMAP_DMA=1` fault-injection hook and matching
    /// regions by **iova AND size**.
    pub fn unmap_dma(&self, iova: u64, size: usize) -> Result<(), i32> {
        let mut t = self.lock_dma_tracker();
        self.unmap_dma_locked(&mut t, iova, size)
    }

    /// `unmap_dma` with the tracker lock already held by the caller.
    fn unmap_dma_locked(&self, t: &mut VfioDmaTracker, iova: u64, size: usize) -> Result<(), i32> {
        if size == 0 {
            return Err(-libc::EINVAL);
        }

        // Hardware-free fault injection: lets the teardown paths be
        // exercised without a real VFIO container fd.
        if test_fail_unmap_dma() {
            self.log(
                VfioLogLevel::Err,
                &format!(
                    "ioctl(VFIO_IOMMU_UNMAP_DMA, iova=0x{:x}) failed: {} (injected)",
                    iova,
                    strerror(libc::EIO)
                ),
            );
            return Err(-libc::EIO);
        }

        if self.container_fd < 0 {
            return Err(-libc::EINVAL);
        }

        let dma_unmap = VfioIommuType1DmaUnmap {
            argsz: std::mem::size_of::<VfioIommuType1DmaUnmap>() as u32,
            flags: 0,
            iova,
            size: size as u64,
        };

        // SAFETY: container_fd is valid; dma_unmap is a valid struct pointer.
        if unsafe {
            libc::ioctl(
                self.container_fd,
                VFIO_IOMMU_UNMAP_DMA as libc::c_ulong,
                &dma_unmap,
            )
        } < 0
        {
            let err = errno();
            self.log(
                VfioLogLevel::Err,
                &format!(
                    "ioctl(VFIO_IOMMU_UNMAP_DMA, iova=0x{:x}) failed: {}",
                    iova,
                    strerror(err)
                ),
            );
            return Err(-err);
        }

        // Clamp the search to the array bounds: C would read past the array
        // if the region count were ever corrupted above the maximum; the
        // clamp is a no-op for all valid states.
        let search = t.count.min(VFIO_MAX_DMA_REGIONS);
        for i in 0..search {
            if t.regions[i].iova != iova || t.regions[i].size != size {
                continue;
            }
            t.regions[i] = t.regions[search - 1];
            t.count = search - 1;
            break;
        }

        Ok(())
    }

    /// Port of `vfio_unmap_all_dma`: bounded by the hardware limit, iterates
    /// downward, and **always drops the entry even when the ioctl fails** —
    /// a broken/unresponsive container must never turn teardown into an
    /// infinite spin.
    fn unmap_all_dma(&self) {
        let mut first_err: i32 = 0;
        {
            let mut t = self.lock_dma_tracker();
            let n = t.count.min(VFIO_MAX_DMA_REGIONS);

            for i in (1..=n).rev() {
                let region = t.regions[i - 1];
                let ret = self.unmap_dma_locked(&mut t, region.iova, region.size);
                if let Err(e) = ret {
                    if first_err == 0 {
                        first_err = e;
                    }
                }
                t.regions[i - 1] = VfioDmaRegion {
                    vaddr: std::ptr::null_mut(),
                    size: 0,
                    iova: 0,
                };
                t.count = i - 1;
            }
            t.count = 0;
        }

        if first_err != 0 {
            self.log(
                VfioLogLevel::Warn,
                &format!(
                    "Failed to unmap one or more IOMMU DMA regions (first error: {})",
                    strerror(-first_err)
                ),
            );
        }
    }

    /// Port of `everlive_vfio_setup_msi`: create a nonblocking eventfd, try
    /// MSI first, fall back to INTx (with unmask) on failure.
    pub fn setup_msi(&mut self) -> Result<(), i32> {
        if self.device_fd < 0 {
            return Err(-libc::EINVAL);
        }

        if self.irq_efd >= 0 {
            self.release_irq();
        }

        // SAFETY: eventfd syscall with valid arguments.
        self.irq_efd = unsafe { libc::eventfd(0, libc::EFD_NONBLOCK | libc::EFD_CLOEXEC) };
        if self.irq_efd < 0 {
            let err = errno();
            self.log(
                VfioLogLevel::Err,
                &format!("Failed to create eventfd for IRQ: {}", strerror(err)),
            );
            return Err(-err);
        }

        // Same 24-byte stack buffer C builds: vfio_irq_set + one eventfd.
        let mut irq_buf = VfioIrqSetEventfd {
            hdr: VfioIrqSet {
                argsz: std::mem::size_of::<VfioIrqSetEventfd>() as u32,
                flags: VFIO_IRQ_SET_DATA_EVENTFD | VFIO_IRQ_SET_ACTION_TRIGGER,
                index: VFIO_PCI_MSI_IRQ_INDEX,
                start: 0,
                count: 1,
            },
            data: self.irq_efd,
        };
        const _: () = assert!(std::mem::size_of::<VfioIrqSetEventfd>() == 24);

        // SAFETY: device_fd is valid; irq_buf is a valid 24-byte buffer whose
        // first member is the vfio_irq_set header the kernel expects.
        if unsafe {
            libc::ioctl(
                self.device_fd,
                VFIO_DEVICE_SET_IRQS as libc::c_ulong,
                &mut irq_buf.hdr,
            )
        } < 0
        {
            let err = errno();
            self.log(
                VfioLogLevel::Warn,
                &format!("MSI interrupt setup failed, trying INTx: {}", strerror(err)),
            );
            irq_buf.hdr.index = VFIO_PCI_INTX_IRQ_INDEX;
            // SAFETY: same buffer as above, index updated in place.
            if unsafe {
                libc::ioctl(
                    self.device_fd,
                    VFIO_DEVICE_SET_IRQS as libc::c_ulong,
                    &mut irq_buf.hdr,
                )
            } < 0
            {
                let intx_err = errno();
                self.log(
                    VfioLogLevel::Err,
                    &format!("INTx interrupt setup also failed: {}", strerror(intx_err)),
                );
                // SAFETY: irq_efd is a valid open fd owned by this context.
                unsafe { libc::close(self.irq_efd) };
                self.irq_efd = -1;
                self.irq_configured = false;
                self.msi_enabled = false;
                return Err(-intx_err);
            }
            self.irq_index = VFIO_PCI_INTX_IRQ_INDEX;
            self.irq_configured = true;
            self.msi_enabled = false;
            self.unmask_intx();
            self.log(
                VfioLogLevel::Info,
                &format!(
                    "Registered INTx interrupt handler on eventfd {}",
                    self.irq_efd
                ),
            );
            return Ok(());
        }

        self.irq_index = VFIO_PCI_MSI_IRQ_INDEX;
        self.irq_configured = true;
        self.msi_enabled = true;
        self.log(
            VfioLogLevel::Info,
            &format!(
                "Registered MSI interrupt handler on eventfd {}",
                self.irq_efd
            ),
        );
        Ok(())
    }

    /// Port of `everlive_vfio_unmask_intx`: unmask level-triggered INTx if
    /// that is the configured interrupt.
    pub fn unmask_intx(&self) {
        if self.device_fd < 0 || !self.irq_configured || self.irq_index != VFIO_PCI_INTX_IRQ_INDEX {
            return;
        }
        let irq_set = VfioIrqSet {
            argsz: std::mem::size_of::<VfioIrqSet>() as u32,
            flags: VFIO_IRQ_SET_DATA_NONE | VFIO_IRQ_SET_ACTION_UNMASK,
            index: VFIO_PCI_INTX_IRQ_INDEX,
            start: 0,
            count: 1,
        };
        // SAFETY: device_fd is valid; irq_set is a valid struct pointer.
        // The ioctl result is intentionally ignored, as in C.
        unsafe {
            libc::ioctl(
                self.device_fd,
                VFIO_DEVICE_SET_IRQS as libc::c_ulong,
                &irq_set,
            );
        }
    }

    /// Port of `vfio_disable_irq`: trigger-disable with count=0, using the
    /// configured index, else trying MSI then INTx.
    fn disable_irq(&self) {
        if self.device_fd < 0 {
            return;
        }
        let mut irq = VfioIrqSet {
            argsz: std::mem::size_of::<VfioIrqSet>() as u32,
            flags: VFIO_IRQ_SET_DATA_NONE | VFIO_IRQ_SET_ACTION_TRIGGER,
            index: VFIO_PCI_MSI_IRQ_INDEX,
            start: 0,
            count: 0,
        };

        if self.irq_configured {
            irq.index = self.irq_index;
            // SAFETY: device_fd is valid; irq is a valid struct pointer.
            unsafe {
                libc::ioctl(self.device_fd, VFIO_DEVICE_SET_IRQS as libc::c_ulong, &irq);
            }
            return;
        }

        // SAFETY: device_fd is valid; irq is a valid struct pointer.
        if unsafe { libc::ioctl(self.device_fd, VFIO_DEVICE_SET_IRQS as libc::c_ulong, &irq) } < 0 {
            irq.index = VFIO_PCI_INTX_IRQ_INDEX;
            // SAFETY: same as above.
            unsafe {
                libc::ioctl(self.device_fd, VFIO_DEVICE_SET_IRQS as libc::c_ulong, &irq);
            }
        }
    }

    /// Port of `everlive_vfio_release_irq`: disable the device IRQ, clear
    /// both flags, and close the eventfd.
    pub fn release_irq(&mut self) {
        self.disable_irq();
        self.irq_configured = false;
        self.msi_enabled = false;
        if self.irq_efd >= 0 {
            // SAFETY: irq_efd is a valid open fd owned by this context.
            unsafe { libc::close(self.irq_efd) };
            self.irq_efd = -1;
        }
    }

    /// Port of `everlive_vfio_unmap_bar`: unmap BAR0 but keep the VFIO
    /// descriptors open. Like C, `bar0_size`/`bar0_offset` are preserved.
    pub fn unmap_bar(&mut self) {
        if !self.bar0.is_null() && self.bar0_size > 0 {
            // SAFETY: bar0/bar0_size describe our own mapping.
            unsafe {
                libc::munmap(self.bar0 as *mut libc::c_void, self.bar0_size);
            }
            self.bar0 = std::ptr::null_mut();
        }
    }

    /// Port of `vfio_keep_across_exec`: clear FD_CLOEXEC on one fd.
    fn keep_across_exec(fd: i32) {
        if fd < 0 {
            return;
        }
        // SAFETY: fd is valid; fcntl does not retain any pointer.
        let flags = unsafe { libc::fcntl(fd, libc::F_GETFD) };
        if flags >= 0 {
            // SAFETY: same fd; clears only the CLOEXEC bit.
            unsafe {
                libc::fcntl(fd, libc::F_SETFD, flags & !libc::FD_CLOEXEC);
            }
        }
    }

    /// Port of `everlive_vfio_keep_fds`: clear FD_CLOEXEC on the VFIO
    /// descriptors only.
    pub fn keep_fds(&self) {
        Self::keep_across_exec(self.container_fd);
        Self::keep_across_exec(self.group_fd);
        Self::keep_across_exec(self.device_fd);
    }

    /// Port of `everlive_vfio_prepare_inherit`: drop DMA, IRQs and the BAR
    /// mapping, but keep the VFIO fds open across exec. Closing the last
    /// device fd function-resets the FPGA.
    pub fn prepare_inherit(&mut self) {
        self.unmap_all_dma();
        self.release_irq();
        self.unmap_bar();
        self.keep_fds();
    }

    /// Port of `everlive_vfio_cleanup`: unmap memory and close all VFIO
    /// descriptors, then log "VFIO hardware context cleaned up."
    pub fn cleanup(&mut self) {
        self.unmap_all_dma();
        self.unmap_bar();

        if self.irq_configured {
            self.release_irq();
        } else if self.irq_efd >= 0 {
            // SAFETY: irq_efd is a valid open fd owned by this context.
            unsafe { libc::close(self.irq_efd) };
            self.irq_efd = -1;
        }

        for fd in [
            &mut self.device_fd,
            &mut self.group_fd,
            &mut self.container_fd,
        ] {
            if *fd >= 0 {
                // SAFETY: fd is valid and owned by this context.
                unsafe { libc::close(*fd) };
                *fd = -1;
            }
        }

        self.log(VfioLogLevel::Info, "VFIO hardware context cleaned up.");
    }

    /// Read an 8-bit register from BAR0 (port of `readb()` from
    /// everlive_compat.h: volatile load + acquire fence).
    ///
    /// # SAFETY
    /// `offset` must be within the mapped BAR0 region.
    pub unsafe fn read8(&self, offset: usize) -> u8 {
        // SAFETY: Caller guarantees offset is within the live BAR0 mapping.
        let val = unsafe { std::ptr::read_volatile(self.bar0.add(offset)) };
        // Matches __atomic_thread_fence(__ATOMIC_ACQUIRE) after the load.
        std::sync::atomic::fence(std::sync::atomic::Ordering::Acquire);
        val
    }

    /// Write an 8-bit register to BAR0 (port of `writeb()`: release fence +
    /// volatile store).
    ///
    /// # SAFETY
    /// `offset` must be within the mapped BAR0 region.
    pub unsafe fn write8(&self, offset: usize, value: u8) {
        // Matches __atomic_thread_fence(__ATOMIC_RELEASE) before the store.
        std::sync::atomic::fence(std::sync::atomic::Ordering::Release);
        // SAFETY: Caller guarantees offset is within the live BAR0 mapping.
        unsafe { std::ptr::write_volatile(self.bar0.add(offset), value) }
    }

    /// Read a 16-bit register from BAR0 (port of `readw()`: volatile load +
    /// acquire fence + le16toh).
    ///
    /// # SAFETY
    /// `offset` must be within the mapped BAR0 region and 2-byte aligned.
    pub unsafe fn read16(&self, offset: usize) -> u16 {
        // SAFETY: Caller guarantees offset is within BAR0 and 2-aligned.
        let val = unsafe { std::ptr::read_volatile(self.bar0.add(offset) as *const u16) };
        std::sync::atomic::fence(std::sync::atomic::Ordering::Acquire);
        u16::from_le(val)
    }

    /// Write a 16-bit register to BAR0 (port of `writew()`: release fence +
    /// volatile store + htole16).
    ///
    /// # SAFETY
    /// `offset` must be within the mapped BAR0 region and 2-byte aligned.
    pub unsafe fn write16(&self, offset: usize, value: u16) {
        std::sync::atomic::fence(std::sync::atomic::Ordering::Release);
        // SAFETY: Caller guarantees offset is within BAR0 and 2-aligned.
        unsafe { std::ptr::write_volatile(self.bar0.add(offset) as *mut u16, value.to_le()) }
    }

    /// Read a 32-bit register from BAR0 (port of `readl()`: volatile load +
    /// acquire fence + le32toh).
    ///
    /// # SAFETY
    /// `offset` must be within the mapped BAR0 region and 4-byte aligned.
    pub unsafe fn read32(&self, offset: usize) -> u32 {
        // SAFETY: Caller guarantees offset is within BAR0 and 4-aligned.
        let val = unsafe { std::ptr::read_volatile(self.bar0.add(offset) as *const u32) };
        std::sync::atomic::fence(std::sync::atomic::Ordering::Acquire);
        u32::from_le(val)
    }

    /// Write a 32-bit register to BAR0 (port of `writel()`: release fence +
    /// volatile store + htole32).
    ///
    /// # SAFETY
    /// `offset` must be within the mapped BAR0 region and 4-byte aligned.
    pub unsafe fn write32(&self, offset: usize, value: u32) {
        std::sync::atomic::fence(std::sync::atomic::Ordering::Release);
        // SAFETY: Caller guarantees offset is within BAR0 and 4-aligned.
        unsafe { std::ptr::write_volatile(self.bar0.add(offset) as *mut u32, value.to_le()) }
    }
}

impl Default for VfioContext {
    fn default() -> Self {
        Self::new()
    }
}

/// Find a PCI device by vendor/device/subsystem in sysfs.
pub fn find_pci_device(
    vendor: u16,
    device: u16,
    subsystem: u16,
    sysfs_root: Option<&str>,
) -> Option<String> {
    let root = pick_sysfs_root(sysfs_root);
    let dir = std::fs::read_dir(root).ok()?;
    for entry in dir.flatten() {
        let name = entry.file_name();
        let bdf = match name.to_str() {
            Some(s) => s,
            None => continue,
        };
        if bdf.starts_with('.') {
            continue;
        }
        let dev_path = entry.path();
        let v = read_hex_file(&dev_path.join("vendor"))?;
        let d = read_hex_file(&dev_path.join("device"))?;
        if v != vendor || d != device {
            continue;
        }
        if subsystem != 0 {
            let sub = read_hex_file(&dev_path.join("subsystem_device")).unwrap_or(0);
            if sub != subsystem {
                continue;
            }
        }
        return Some(bdf.to_string());
    }
    None
}

fn read_hex_file(path: &Path) -> Option<u16> {
    let content = std::fs::read_to_string(path).ok()?;
    let trimmed = content.trim();
    let hex = trimmed
        .strip_prefix("0x")
        .or_else(|| trimmed.strip_prefix("0X"))
        .unwrap_or(trimmed);
    u16::from_str_radix(hex, 16).ok()
}
