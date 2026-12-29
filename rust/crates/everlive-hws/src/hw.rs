// SPDX-License-Identifier: GPL-2.0-only
//! Port of `tools/openhws-userd/src/hws_user_hw.c` + `hws_user_hw.h` —
//! userspace VFIO hardware layer for the HWS UHD family.
//!
//! DMA model (from the C header): the card writes a frame as four
//! "quarters", quarter q through card-side window q, translated by bridge
//! entry q. Each window is 512 MiB, so every buffer sits inside one
//! 512 MiB-aligned host bus range. Under VFIO the IOVA is ours to choose:
//! all four translation entries point at the same window
//! ([`HWS_USER_IOVA_BASE`]) and the quarters of a frame are laid out back to
//! back in one frame slot — a completed frame is a contiguous YUYV image
//! with no copy. The quarter address registers are latched per frame; the
//! engine rotates through `nslots` frame slots by repointing quarter pair
//! 0/1 after the top-half interrupt and pair 2/3 after the bottom-half one.
//! The HDMI audio ring (two 4 KiB packets) follows the frame slots in the
//! same window.
//!
//! Card discovery is a private sysfs scan (like C): this engine only ever
//! considers its own PCI IDs, independent of the shared card registry.

use std::sync::Arc;

use everlive_core::vfio::{resolve, VfioContext, VfioFindDeviceFn, VfioOps};
use everlive_core::Bar0;

use crate::regs::*;

pub const HWS_USER_IOVA_BASE: u64 = 0x20000000; // 512 MiB-aligned window
pub const HWS_USER_MIN_SLOTS: u32 = 2;
pub const HWS_USER_MAX_SLOTS: u32 = 8;
/// Past the frame: quarter 3 rounds up a block and a run can overshoot one.
pub const HWS_USER_SLOT_SLACK: usize = 4 * HWS_DMA_BLOCK as usize;

/// Written where a quarter's data ends; the card overwrites it when it
/// writes the quarter.
pub const HWS_USER_SENTINEL: u32 = 0x55AAAA55;

pub const HWS_USER_MAX_EVENTS: usize = 8;

const HWS_SUBSYSTEM_DEVICE: u32 = 0x0007;

/// Supported PCI IDs (C `kHwsIds`): vendor, device.
const HWS_IDS: [(u32, u32); 4] = [
    (0x8888, 0x8581),
    (0x8888, 0x85a1),
    (0x8888, 0x8591),
    (0x1f33, 0x8581),
];

/// Port of `struct hws_user_input`.
#[derive(Clone, Copy, Debug, Default)]
pub struct HwsUserInput {
    pub present: bool,
    pub interlaced: bool,
    pub hdcp: bool,
    pub width: u32,
    /// Per field when interlaced.
    pub height: u32,
    /// Whole fps from the card, 0 if unknown.
    pub fps: u32,
}

/// Port of `struct hws_user_events` — what one interrupt service pass found.
#[derive(Clone, Copy, Debug)]
pub struct HwsUserEvents {
    /// Video half events in order: 1 = top half (quarters 0,1) done,
    /// 0 = bottom half (2,3).
    pub halves: [i8; HWS_USER_MAX_EVENTS],
    pub nhalves: u32,
    /// Index (0/1) of each audio packet the card finished.
    pub audio: [i8; HWS_USER_MAX_EVENTS],
    pub naudio: u32,
    pub unknown_bits: u32,
    /// Register 0 read all ones.
    pub gone: bool,
    /// Eventfd fired but the card raised nothing.
    pub spurious: bool,
}

impl Default for HwsUserEvents {
    fn default() -> Self {
        HwsUserEvents {
            halves: [0; HWS_USER_MAX_EVENTS],
            nhalves: 0,
            audio: [0; HWS_USER_MAX_EVENTS],
            naudio: 0,
            unknown_bits: 0,
            gone: false,
            spurious: false,
        }
    }
}

/// Port of `struct hws_user_dev`.
///
/// The DMA arena is raw memory shared with the card; like the C struct it
/// is shared between the capture and main threads, so `Send`/`Sync` are
/// asserted manually — every field access follows the C threading model
/// (register state owned by whichever thread the C code gives it to; the
/// arena itself is only touched through the sentinel/quarter protocol).
pub struct HwsUserDev {
    pub vfio: VfioContext,
    bar0: Option<Bar0>,
    pub vfio_open: bool,

    /* Identity */
    pub device_id: u16,
    pub devinfo: u32,
    pub fpga_version: u32,
    pub fpga_subversion: u32,
    /// 0 = YUYV.
    pub out_format: u32,

    /* DMA arena: nslots frame slots, then the audio ring */
    arena: *mut u8,
    arena_size: usize,
    pub arena_mapped: bool,
    pub nslots: u32,
    pub slot_stride: usize,
    audio: *mut u8,
    pub audio_iova: u64,

    /* Current geometry */
    pub width: u32,
    pub height: u32,
    pub frame_bytes: usize,
    qlen: [u32; 4],
    qoff: [u32; 4],
    /// Slot each quarter register points at (C: read by the capture thread).
    pub quarter_slot: [u32; 4],

    /* Engine state */
    pub running: bool,
    pub video_on: bool,
    pub audio_on: bool,
    /// Last seen register 32 bit 0.
    video_toggle: i32,
}

// SAFETY: see the struct doc — the C struct is shared between threads under
// the same access protocol; the raw arena pointers stay valid for the
// device's lifetime (freed only in `close`, which joins no thread because
// the C callers stop the capture thread first).
unsafe impl Send for HwsUserDev {}
// SAFETY: same reasoning as `Send`; all shared state is either atomics in
// the core vfio context or accessed under the C threading protocol.
unsafe impl Sync for HwsUserDev {}

impl HwsUserDev {
    /// C: `memset(dev, 0, sizeof(*dev)); dev->video_toggle = -1;` at open.
    pub fn new() -> Self {
        let mut vfio = VfioContext::new();
        vfio.ops = hws_vfio_ops();
        HwsUserDev {
            vfio,
            bar0: None,
            vfio_open: false,
            device_id: 0,
            devinfo: 0,
            fpga_version: 0,
            fpga_subversion: 0,
            out_format: 0,
            arena: std::ptr::null_mut(),
            arena_size: 0,
            arena_mapped: false,
            nslots: 0,
            slot_stride: 0,
            audio: std::ptr::null_mut(),
            audio_iova: 0,
            width: 0,
            height: 0,
            frame_bytes: 0,
            qlen: [0; 4],
            qoff: [0; 4],
            quarter_slot: [0; 4],
            running: false,
            video_on: false,
            audio_on: false,
            video_toggle: -1,
        }
    }

    /// `hws_user_rd` — 32-bit MMIO read at byte offset `off`.
    ///
    /// Public like the C static inline in `hws_user_hw.h` (the probe's
    /// `--regs` dump calls it directly).
    pub fn rd(&self, off: u32) -> u32 {
        match self.bar0 {
            Some(b) => b.readl(off as usize),
            // C would dereference NULL here; every call site is guarded by
            // a successful `open`. Treat an unmapped BAR0 as card-gone.
            None => HWS_STATUS_GONE,
        }
    }

    /// `hws_user_wr` — 32-bit MMIO write at byte offset `off`.
    fn wr(&self, off: u32, val: u32) {
        if let Some(b) = self.bar0 {
            b.writel(off as usize, val);
        }
        // C would dereference NULL; see `rd`.
    }

    /// Arena base pointer (C: `dev->arena`). Consumers compute frame data
    /// pointers from it; the arena lives until `close`.
    pub fn arena_base(&self) -> *mut u8 {
        self.arena
    }

    /// `hws_user_slot` — frame slot base address in the arena.
    ///
    /// # Safety
    /// `slot` must be < `nslots` (every C caller guarantees this; the
    /// pointer stays inside the live arena mapping, which lives until
    /// `close`).
    pub unsafe fn slot(&self, slot: u32) -> *mut u8 {
        self.slot_ptr(slot)
    }

    /// `hws_user_slot` — frame slot base address in the arena.
    fn slot_ptr(&self, slot: u32) -> *mut u8 {
        // SAFETY: arena is a live mapping of arena_size bytes (open
        // contract); slot < nslots is guaranteed by every caller, and
        // slot_stride * nslots + 64 KiB <= arena_size.
        unsafe { self.arena.add(slot as usize * self.slot_stride) }
    }

    /// `sentinel_ptr` — where the card's write of quarter q ends: the
    /// frame's last word for q = 3.
    fn sentinel_ptr(&self, q: u32, slot: u32) -> *mut u32 {
        let end = if q == 3 {
            self.frame_bytes
        } else {
            self.qoff[q as usize] as usize + self.qlen[q as usize] as usize
        };
        // SAFETY: end >= 4 for any programmed geometry (quarters are whole
        // 2 KiB blocks) and end <= slot_stride (set_geometry checks
        // off[3] + len[3] + HWS_DMA_BLOCK <= slot_stride), so the pointer
        // stays inside the slot.
        unsafe { self.slot_ptr(slot).add(end - 4) as *mut u32 }
    }
}

impl Default for HwsUserDev {
    fn default() -> Self {
        Self::new()
    }
}

/* ---- Card discovery (private sysfs scan, like C) ---------------------- */

/// C `read_sysfs_hex`: read a hex attribute from
/// /sys/bus/pci/devices/<bdf>/<attr>.
fn read_sysfs_hex(bdf: &str, attr: &str) -> Result<u32, i32> {
    let path = format!("/sys/bus/pci/devices/{}/{}", bdf, attr);
    let text = match std::fs::read_to_string(&path) {
        Ok(t) => t,
        Err(e) => {
            return Err(-e.raw_os_error().unwrap_or(libc::EIO));
        }
    };
    // C: fscanf(f, "%x", out) — accepts an optional 0x prefix and trailing
    // whitespace; anything unparseable is -EINVAL.
    let trimmed = text.trim();
    let digits = trimmed
        .strip_prefix("0x")
        .or_else(|| trimmed.strip_prefix("0X"))
        .unwrap_or(trimmed);
    u32::from_str_radix(digits, 16).map_err(|_| -libc::EINVAL)
}

/// C `hws_pci_is_supported`.
fn hws_pci_is_supported(bdf: &str) -> bool {
    let (Ok(v), Ok(d), Ok(sd)) = (
        read_sysfs_hex(bdf, "vendor"),
        read_sysfs_hex(bdf, "device"),
        read_sysfs_hex(bdf, "subsystem_device"),
    ) else {
        return false;
    };
    if sd != HWS_SUBSYSTEM_DEVICE {
        return false;
    }
    HWS_IDS.iter().any(|&(hv, hd)| hv == v && hd == d)
}

/// C `find_hws_pci_device`: lowest supported BDF first (stable across
/// boots). Fills `out_addr`/`out_group`; returns 0 or a negative errno.
fn find_hws_pci_device(out_addr: &mut String, out_group: &mut i32) -> i32 {
    let entries = match std::fs::read_dir("/sys/bus/pci/devices") {
        Ok(e) => e,
        Err(_) => return -libc::ENODEV,
    };
    let mut best: Option<String> = None;
    for ent in entries.flatten() {
        let name = ent.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') || !hws_pci_is_supported(&name) {
            continue;
        }
        // Lowest BDF first (byte-wise like C strcmp).
        if best.as_ref().map_or(true, |b| name.as_str() < b.as_str()) {
            best = Some(name);
        }
    }
    let Some(best) = best else {
        return -libc::ENODEV;
    };
    *out_group = VfioContext::read_iommu_group(&best, None);
    *out_addr = best;
    0
}

/// Port of `kHwsVfioOps` — the HWS policy/discovery ops table. Like C, there
/// is no registry slug: discovery is the private sysfs scan only.
pub fn hws_vfio_ops() -> VfioOps {
    let find: VfioFindDeviceFn = Arc::new(find_hws_pci_device);
    VfioOps {
        log_tag: Some("HWS-USER".to_string()),
        model_slug: None,
        card_label: Some("HWS UHD card".to_string()),
        not_found_msg: Some(
            "No HWS UHD capture card (8888:8581/85A1/8591, 1F33:8581, subsystem 0007) found"
                .to_string(),
        ),
        bind_hint: Some("Has vfio-pci claimed the device? Run hws-vfio-bind.sh --bind".to_string()),
        bar0_mapped_label: Some("Mapped BAR0 MMIO".to_string()),
        find_device: Some(find),
        ..Default::default()
    }
}

/* ---- Pure geometry ---------------------------------------------------- */

/// Port of `hws_user_quarter_layout`: quarter lengths/offsets (in bytes) of
/// a w x h YUYV frame. Returns `None` when invalid (C returns -1).
pub fn quarter_layout(w: u32, h: u32) -> Option<([u32; 4], [u32; 4])> {
    if w == 0 || h == 0 || (w & 1) != 0 || w > HWS_MAX_WIDTH || h > HWS_MAX_HEIGHT {
        return None;
    }
    let frame = w as u64 * h as u64 * 2;
    // Quarters 0-2: a quarter of the frame in whole 2 KiB blocks.
    let q = frame / (4 * HWS_DMA_BLOCK as u64) * HWS_DMA_BLOCK as u64;
    if q == 0 {
        return None;
    }
    let rest = frame - 3 * q;
    let mut len = [0u32; 4];
    len[0] = q as u32;
    len[1] = q as u32;
    len[2] = q as u32;
    // Quarter 3: the rest, rounded up to the next block as the card expects.
    len[3] = ((rest / HWS_DMA_BLOCK as u64 + 1) * HWS_DMA_BLOCK as u64) as u32;
    let off = [0u32, len[0], len[0] + len[1], len[0] + len[1] + len[2]];
    Some((len, off))
}

/// Port of `hws_user_slot_stride`: size of one frame slot able to hold any
/// supported input.
// Keep the C ROUND_UP expression verbatim (wrapping arithmetic included)
// rather than div_ceil, so the port stays reviewable against hws_user_hw.c.
#[allow(clippy::manual_div_ceil)]
pub fn slot_stride() -> usize {
    let max = HWS_MAX_WIDTH as usize * HWS_MAX_HEIGHT as usize * 2 + 2 * HWS_DMA_BLOCK as usize;
    // C: ROUND_UP(max + HWS_USER_SLOT_SLACK, 64 * 1024).
    let x = max + HWS_USER_SLOT_SLACK;
    let a = 64 * 1024;
    (x + a - 1) / a * a
}

/* ---- Helpers ---------------------------------------------------------- */

/// C `card_addr`: card-side address of `iova` in `window`.
fn card_addr(iova: u64, window: u32) -> u32 {
    ((window as u64 + 1) * HWS_WINDOW_SIZE + (iova & HWS_WINDOW_MASK)) as u32
}

/// C `slot_iova`.
fn slot_iova(dev: &HwsUserDev, slot: u32) -> u64 {
    HWS_USER_IOVA_BASE + slot as u64 * dev.slot_stride as u64
}

fn usleep(us: u32) {
    // SAFETY: plain usleep(3), no pointers involved.
    unsafe { libc::usleep(us) };
}

/* ---- Open / close ------------------------------------------------------ */

/// Port of `hws_user_open`: open the card through VFIO, map BAR0 and the
/// DMA arena, set up MSI and run the capture core (no capture engine enabled
/// yet), so the input registers are live. `bdf` `None` picks the first
/// supported card from the private sysfs scan. `nslots` is clamped to
/// [MIN, MAX].
pub fn open(dev: &mut HwsUserDev, bdf: Option<&str>, nslots: u32) -> Result<(), i32> {
    *dev = HwsUserDev::new();

    let addr: String = match bdf {
        Some(b) if !b.is_empty() => {
            if !hws_pci_is_supported(b) {
                eprintln!("[HWS] {} is not an HWS UHD card; refusing to touch it", b);
                return Err(-libc::ENODEV);
            }
            b.to_string()
        }
        _ => match resolve(None, &hws_vfio_ops()) {
            Ok((a, _group)) => a,
            Err(e) => return Err(e),
        },
    };
    if let Ok(id) = read_sysfs_hex(&addr, "device") {
        dev.device_id = id as u16;
    }

    dev.vfio.ops = hws_vfio_ops();
    dev.vfio.init(Some(&addr))?;
    dev.vfio_open = true;
    // SAFETY: vfio.init succeeded, so ctx.bar0/bar0_size describe a live
    // mapping; from_raw re-validates.
    dev.bar0 = unsafe { Bar0::from_raw(dev.vfio.bar0, dev.vfio.bar0_size) };
    if dev.vfio.bar0_size < hws_cap(128) as usize {
        eprintln!(
            "[HWS] BAR0 is {} bytes, too small for the capture block",
            dev.vfio.bar0_size
        );
        close(dev);
        return Err(-libc::ENODEV);
    }

    dev.devinfo = dev.rd(HWS_REG_DEVINFO);
    if dev.devinfo == HWS_STATUS_GONE {
        eprintln!("[HWS] card reads all ones; is it powered and linked?");
        close(dev);
        return Err(-libc::EIO);
    }
    dev.fpga_version = (dev.devinfo >> 8) & 0xFF;
    dev.fpga_subversion = (dev.devinfo >> 16) & 0xFF;
    dev.out_format = (dev.devinfo >> 28) & 0x0F;
    if dev.out_format != 0 {
        eprintln!(
            "[HWS] output format {} is not YUYV; unsupported",
            dev.out_format
        );
        close(dev);
        return Err(-libc::ENOTSUP);
    }

    let nslots = nslots.clamp(HWS_USER_MIN_SLOTS, HWS_USER_MAX_SLOTS);
    dev.nslots = nslots;
    dev.slot_stride = slot_stride();
    dev.arena_size = dev.slot_stride * nslots as usize + 64 * 1024; // + audio ring page
    if dev.arena_size as u64 > HWS_WINDOW_SIZE {
        close(dev);
        return Err(-libc::E2BIG);
    }
    // SAFETY: mmap with a null hint and no fd; the result is checked for
    // MAP_FAILED before use. Anonymous mappings are zero-filled by the
    // kernel (C's memset is redundant). The mapping is owned by `dev` and
    // freed in `close`.
    let arena = unsafe {
        libc::mmap(
            std::ptr::null_mut(),
            dev.arena_size,
            libc::PROT_READ | libc::PROT_WRITE,
            libc::MAP_PRIVATE | libc::MAP_ANONYMOUS | libc::MAP_POPULATE,
            -1,
            0,
        )
    };
    if arena == libc::MAP_FAILED {
        let e = std::io::Error::last_os_error()
            .raw_os_error()
            .unwrap_or(libc::EIO);
        close(dev);
        return Err(-e);
    }
    dev.arena = arena as *mut u8;
    if let Err(e) = dev
        .vfio
        .map_dma(dev.arena, dev.arena_size, HWS_USER_IOVA_BASE)
    {
        eprintln!(
            "[HWS] pinning {} MiB failed; raise RLIMIT_MEMLOCK or setcap cap_ipc_lock=+ep",
            dev.arena_size >> 20
        );
        close(dev);
        return Err(e);
    }
    dev.arena_mapped = true;
    // SAFETY: audio ring follows the frame slots inside the same arena
    // mapping (arena_size includes the extra 64 KiB page).
    dev.audio = unsafe { dev.arena.add(dev.slot_stride * nslots as usize) };
    dev.audio_iova = HWS_USER_IOVA_BASE + (dev.slot_stride * nslots as usize) as u64;

    if let Err(e) = dev.vfio.setup_msi() {
        close(dev);
        return Err(e);
    }

    // Reset, then run the core with a placeholder geometry: the input
    // registers only report the live signal while it runs. No capture
    // engine is enabled, so nothing is written to memory yet.
    dev.wr(HWS_BR_INT_ENABLE, 0);
    core_probe_reset(dev);
    if let Err(e) = set_geometry(dev, 1920, 1080) {
        close(dev);
        return Err(e);
    }
    core_run(dev);
    usleep(50 * 1000); // let the input registers settle
    Ok(())
}

/// Port of `hws_user_close`: stop the engine, disable interrupts and release
/// every VFIO resource.
pub fn close(dev: &mut HwsUserDev) {
    if dev.vfio_open && dev.bar0.is_some() {
        core_shutdown(dev);
    }
    if dev.vfio_open {
        // Unmaps the arena from the IOMMU and closes every descriptor.
        dev.vfio.cleanup();
        dev.vfio_open = false;
    }
    dev.arena_mapped = false;
    if !dev.arena.is_null() {
        // SAFETY: arena was returned by mmap in `open` with arena_size
        // bytes and is freed exactly once here (pointer nulled after).
        unsafe { libc::munmap(dev.arena as *mut libc::c_void, dev.arena_size) };
        dev.arena = std::ptr::null_mut();
    }
    dev.bar0 = None;
}

/* ---- Info / input ------------------------------------------------------ */

/// Port of `hws_user_link_string`: PCIe link as negotiated by the card's
/// bridge, e.g. "5 GT/s x4".
pub fn link_string(dev: &HwsUserDev) -> String {
    const WIDTHS: [&str; 4] = ["x1", "x2", "x4", "x8"];
    let v = dev.rd(HWS_BR_LINK_STATUS);
    format!(
        "{} GT/s {}",
        if (v & 1) != 0 { "5" } else { "2.5" },
        WIDTHS[((v >> 1) & 3) as usize]
    )
}

/// Port of `hws_user_read_input`: read the input state. Returns true when a
/// usable progressive signal is present.
pub fn read_input(dev: &HwsUserDev, input: &mut HwsUserInput) -> bool {
    *input = HwsUserInput::default();
    let sig = dev.rd(HWS_REG_SIGNAL);
    if sig == HWS_STATUS_GONE {
        return false;
    }
    input.present = (sig & 1) != 0;
    input.interlaced = ((sig >> 8) & 1) != 0;
    if !input.present {
        return false;
    }
    let size = dev.rd(HWS_REG_INPUT_SIZE);
    input.width = size & 0xFFFF;
    input.height = size >> 16;
    let hdcp = dev.rd(HWS_REG_HDCP);
    input.hdcp = hdcp != HWS_STATUS_GONE && (hdcp & 1) != 0;
    if dev.fpga_version >= 122 {
        let fps = dev.rd(HWS_REG_INPUT_FPS);
        input.fps = if (1..=300).contains(&fps) { fps } else { 0 };
    }
    !input.interlaced
        && input.width != 0
        && input.height != 0
        && input.width <= HWS_MAX_WIDTH
        && input.height <= HWS_MAX_HEIGHT
        && (input.width & 1) == 0
}

/* ---- Geometry / engine control ---------------------------------------- */

/// Port of `hws_user_set_geometry`: program quarter lengths and the DMA run
/// cap for a w x h input.
pub fn set_geometry(dev: &mut HwsUserDev, w: u32, h: u32) -> Result<(), i32> {
    let Some((len, off)) = quarter_layout(w, h) else {
        return Err(-libc::EINVAL);
    };
    if off[3] as usize + len[3] as usize + HWS_DMA_BLOCK as usize > dev.slot_stride {
        return Err(-libc::E2BIG);
    }
    dev.qlen = len;
    dev.qoff = off;
    dev.width = w;
    dev.height = h;
    dev.frame_bytes = w as usize * h as usize * 2;
    let mut max = 0u32;
    for q in 0..4u32 {
        dev.wr(hws_reg_quarter_len(q), len[q as usize] / 16);
        if len[q as usize] > max {
            max = len[q as usize];
        }
    }
    dev.rd(hws_reg_quarter_len(3));
    // Cap a stale-length run at the largest quarter.
    dev.wr(HWS_REG_DMA_MAX, max / 16);
    Ok(())
}

/// Port of `hws_user_point_pair`: point quarter pair `pair` (0 = quarters
/// 0,1; 1 = quarters 2,3) at `slot`, arming its sentinels.
pub fn point_pair(dev: &mut HwsUserDev, pair: u32, slot: u32) {
    let q0 = pair * 2;
    for q in q0..q0 + 2 {
        // SAFETY: sentinel_ptr stays inside the slot (see its doc); the
        // volatile write matches C's `*(volatile uint32_t *)`.
        unsafe { std::ptr::write_volatile(dev.sentinel_ptr(q, slot), HWS_USER_SENTINEL) };
        dev.wr(
            hws_reg_quarter_addr(q),
            card_addr(slot_iova(dev, slot) + dev.qoff[q as usize] as u64, q),
        );
        dev.quarter_slot[q as usize] = slot;
    }
    // Flush the posted writes before the next quarter can start.
    dev.rd(hws_reg_quarter_addr(q0 + 1));
}

/// Port of `hws_user_pair_written`: true when the card overwrote both
/// sentinels of `pair` in `slot`.
pub fn pair_written(dev: &HwsUserDev, pair: u32, slot: u32) -> bool {
    let q0 = pair * 2;
    // C: __atomic_thread_fence(__ATOMIC_ACQUIRE).
    std::sync::atomic::fence(std::sync::atomic::Ordering::Acquire);
    // SAFETY: sentinel_ptr stays inside the slot; volatile reads match C.
    unsafe {
        std::ptr::read_volatile(dev.sentinel_ptr(q0, slot)) != HWS_USER_SENTINEL
            && std::ptr::read_volatile(dev.sentinel_ptr(q0 + 1, slot)) != HWS_USER_SENTINEL
    }
}

/// C `set_enable_bit`.
fn set_enable_bit(dev: &HwsUserDev, reg: u32, on: bool) {
    let v = dev.rd(reg);
    let v = if on { v | 1 } else { v & !1 };
    dev.wr(reg, v);
    // Once the cleared bit reads back, the card has finished its burst.
    dev.rd(reg);
}

/// C `core_probe_reset`.
fn core_probe_reset(dev: &HwsUserDev) {
    dev.wr(HWS_REG_STATUS, HWS_CTL_RESET);
    usleep(100);
    dev.wr(HWS_REG_STATUS, HWS_CTL_STOP);
    usleep(500);
}

/// C `core_run`: program the address translation and the audio ring, enable
/// interrupts and run the capture core. The input registers (size, rate)
/// are only current while the core runs, so this happens at open, not at
/// capture start.
fn core_run(dev: &mut HwsUserDev) {
    dev.wr(HWS_REG_STATUS, HWS_CTL_RESET);

    // Every window translates onto the one host range the arena lives in.
    for i in 0..HWS_XLAT_ENTRIES {
        dev.wr(hws_br_xlat_hi(i), (HWS_USER_IOVA_BASE >> 32) as u32);
        dev.wr(
            hws_br_xlat_lo(i),
            (HWS_USER_IOVA_BASE & !HWS_WINDOW_MASK) as u32,
        );
        dev.rd(hws_br_xlat_lo(i));
    }
    point_pair(dev, 0, 0);
    point_pair(dev, 1, 0);
    // C ignores the return value here.
    let _ = set_geometry(dev, dev.width, dev.height);
    dev.wr(HWS_REG_AUDIO_ADDR, card_addr(dev.audio_iova, 0));
    dev.rd(HWS_REG_AUDIO_ADDR);

    dev.wr(HWS_BR_INT_ENABLE, HWS_BR_INT_ENABLE_ALL);
    dev.wr(HWS_REG_STATUS, HWS_CTL_START_A);
    usleep(500);
    dev.wr(HWS_REG_STATUS, HWS_CTL_START_B);
    dev.wr(HWS_REG_STATUS, HWS_CTL_RUN);
    dev.running = true;
}

/// Port of `hws_user_start`: point both quarter pairs at slot 0 and enable
/// video (and audio when `audio`).
pub fn start(dev: &mut HwsUserDev, audio: bool) -> Result<(), i32> {
    if dev.width == 0 {
        return Err(-libc::EINVAL);
    }
    let st = dev.rd(HWS_REG_STATUS);
    if st == HWS_STATUS_GONE {
        return Err(-libc::ENODEV);
    }
    // The core can lose its run state (resume, link retrain): bring it back.
    if !dev.running || (st & HWS_STATUS_RUNNING) == 0 {
        core_run(dev);
    } else {
        point_pair(dev, 0, 0);
        point_pair(dev, 1, 0);
        // C ignores the return value here.
        let _ = set_geometry(dev, dev.width, dev.height);
    }

    dev.video_toggle = 0; // the first event after an enable is a top half
    set_enable_bit(dev, HWS_REG_VIDEO_ENABLE, true);
    dev.video_on = true;
    if audio && !dev.audio_on {
        set_enable_bit(dev, HWS_REG_AUDIO_ENABLE, true);
        dev.audio_on = true;
    }
    Ok(())
}

/// Port of `hws_user_stop`: disable the video and audio engines; the core
/// keeps running. Safe when stopped.
pub fn stop(dev: &mut HwsUserDev) {
    if dev.bar0.is_none() {
        return;
    }
    if dev.rd(HWS_REG_STATUS) == HWS_STATUS_GONE {
        dev.running = false;
        dev.video_on = false;
        dev.audio_on = false;
        return;
    }
    if dev.video_on {
        set_enable_bit(dev, HWS_REG_VIDEO_ENABLE, false);
        usleep(200); // margin; the burst in flight ends before the read-back
        dev.video_on = false;
    }
    if dev.audio_on {
        set_enable_bit(dev, HWS_REG_AUDIO_ENABLE, false);
        dev.audio_on = false;
    }
}

/// C `core_shutdown`.
fn core_shutdown(dev: &mut HwsUserDev) {
    stop(dev);
    if dev.bar0.is_none() || dev.rd(HWS_REG_STATUS) == HWS_STATUS_GONE {
        return;
    }
    dev.wr(HWS_REG_STATUS, HWS_CTL_STOP);
    usleep(1000);
    dev.wr(HWS_REG_VIDEO_ENABLE, 0);
    dev.wr(HWS_REG_AUDIO_ENABLE, 0);
    dev.wr(HWS_BR_INT_ENABLE, 0);
    dev.running = false;
}

/// Port of `hws_user_service_irq`: read status, collect events and
/// acknowledge them. Call after the eventfd fires.
pub fn service_irq(dev: &mut HwsUserDev, ev: &mut HwsUserEvents) {
    let known = HWS_INT_VIDEO0 | HWS_INT_AUDIO0;
    *ev = HwsUserEvents::default();
    let st = dev.rd(HWS_REG_STATUS);
    if st == HWS_STATUS_GONE {
        ev.gone = true;
        return;
    }
    if (st & HWS_STATUS_IRQ) == 0 {
        ev.spurious = true;
        return;
    }
    let mut is = dev.rd(HWS_REG_INT_STATUS);
    if is == 0 {
        ev.spurious = true;
        return;
    }
    let mut pass = 0;
    while pass < 16 && is != 0 {
        if (is & HWS_INT_VIDEO0) != 0 {
            let t = (dev.rd(HWS_REG_VIDEO_TOGGLE) & 1) as i32;
            if t != dev.video_toggle && (ev.nhalves as usize) < HWS_USER_MAX_EVENTS {
                dev.video_toggle = t;
                ev.halves[ev.nhalves as usize] = t as i8;
                ev.nhalves += 1;
            }
        }
        if (is & HWS_INT_AUDIO0) != 0 && (ev.naudio as usize) < HWS_USER_MAX_EVENTS {
            let t = (dev.rd(HWS_REG_AUDIO_TOGGLE) & 1) as i32;
            // The toggle names the packet being filled; the other is done.
            ev.audio[ev.naudio as usize] = if t != 0 { 0 } else { 1 };
            ev.naudio += 1;
        }
        ev.unknown_bits |= is & !known;
        dev.wr(HWS_REG_INT_STATUS, is & HWS_INT_ACK_MASK);
        is = dev.rd(HWS_REG_INT_STATUS);
        pass += 1;
    }
}

/// Port of `hws_user_audio_packet`: finished audio packet `idx` (0/1) as a
/// byte slice of `HWS_AUDIO_PACKET_BYTES`.
///
/// # Safety
/// The returned slice borrows the device's DMA arena; the caller must
/// ensure the device stays open and the packet is not being overwritten
/// (the C code hands the packet to the audio callback under the same
/// protocol).
pub unsafe fn audio_packet(dev: &HwsUserDev, idx: i32) -> *const i16 {
    // SAFETY: caller contract (see doc); idx & 1 keeps the offset inside
    // the 2-packet audio ring that follows the frame slots.
    unsafe {
        dev.audio
            .add((idx & 1) as usize * HWS_AUDIO_PACKET_BYTES as usize) as *const i16
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quarter_layout_rejects_invalid() {
        assert!(quarter_layout(0, 1080).is_none());
        assert!(quarter_layout(1920, 0).is_none());
        assert!(quarter_layout(1921, 1080).is_none()); // odd width
        assert!(quarter_layout(4097, 1080).is_none());
        assert!(quarter_layout(1920, 2161).is_none());
        // Too small for one whole 2 KiB block per quarter.
        assert!(quarter_layout(2, 2).is_none());
    }

    #[test]
    fn quarter_layout_1080p() {
        // 1920x1080 YUYV = 4 147 200 bytes; q = frame/8192*2048.
        let (len, off) = quarter_layout(1920, 1080).unwrap();
        let frame = 1920u64 * 1080 * 2;
        let q = frame / 8192 * 2048;
        assert_eq!(len[0], q as u32);
        assert_eq!(len[1], q as u32);
        assert_eq!(len[2], q as u32);
        let rest = frame - 3 * q;
        assert_eq!(len[3], ((rest / 2048 + 1) * 2048) as u32);
        assert_eq!(off[0], 0);
        assert_eq!(off[1], len[0]);
        assert_eq!(off[2], len[0] + len[1]);
        assert_eq!(off[3], len[0] + len[1] + len[2]);
        // Quarters cover the whole frame (q3 rounds up).
        assert!(off[3] as u64 + len[3] as u64 >= frame);
    }

    #[test]
    fn slot_stride_covers_max_frame() {
        let stride = slot_stride();
        let max_frame = HWS_MAX_WIDTH as usize * HWS_MAX_HEIGHT as usize * 2;
        assert!(stride >= max_frame + HWS_USER_SLOT_SLACK);
        assert_eq!(stride % (64 * 1024), 0);
    }

    #[test]
    fn card_addr_window_math() {
        // Window 0 starts at 1 * 512 MiB; the IOVA low bits pass through.
        assert_eq!(card_addr(HWS_USER_IOVA_BASE, 0), 0x20000000);
        assert_eq!(
            card_addr(HWS_USER_IOVA_BASE + 0x1000, 1),
            0x40000000 + 0x1000
        );
    }
}
