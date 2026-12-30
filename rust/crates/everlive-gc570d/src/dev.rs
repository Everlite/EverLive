// SPDX-License-Identifier: GPL-2.0-only
//! Device model for the GC570D userspace driver.
//!
//! Port of the userspace parts of `struct pci_dev` / `struct gc570d_dev`
//! (`gc570d.h` + `gc570d-user-compat.h`) and of the global IRQ control
//! plane of `gc570d-userspace.c` (`request_irq`/`free_irq`/`enable_irq`/
//! `disable_irq`/`synchronize_irq` and the `vfio_irq_thread_fn` loop).
//!
//! The C code keeps the IRQ state in file-scope globals because exactly
//! one device exists per process; the port keeps the same single-device
//! assumption but stores the state in [`Gc570dDev`] so the driver code
//! reaches it through `gc->irq` like C reaches the globals.
//!
//! Fields accessed from both the main thread and the IRQ thread are
//! atomics or mutex-protected (C relies on READ_ONCE/WRITE_ONCE/atomics
//! and the documented lock hierarchy); everything else is plain data
//! owned by the main thread.

use std::sync::atomic::{
    AtomicBool, AtomicI32, AtomicI64, AtomicU16, AtomicU32, AtomicU64, AtomicU8, AtomicUsize,
    Ordering,
};

/// C `GC570D_HOTPLUG_PRESERVE` (gc570d.h:78).
pub const GC570D_HOTPLUG_PRESERVE: u8 = 0;
/// C `GC570D_HOTPLUG_RENEGOTIATE` (gc570d.h:79).
pub const GC570D_HOTPLUG_RENEGOTIATE: u8 = 1;
use std::collections::VecDeque;
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::JoinHandle;

use everlive_core::vfio::VfioContext;

use crate::mmio::Mmio;
use crate::regs;
use crate::runtime::{Completion, Kthread, WaitQueue};

fn lock_unpoisoned<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/* ------------------------------------------------------------------ */
/* Logging (C: gc570d_log_msg + dev_* macros)                          */
/* ------------------------------------------------------------------ */

static LOG_LOCK: Mutex<()> = Mutex::new(());

/// C `gc570d_log_msg`: `[gc570d LEVEL] name: msg\n` on stderr, serialized
/// through a global lock.
pub fn log_msg(level: &str, dev_name: Option<&str>, msg: &str) {
    let _g = lock_unpoisoned(&LOG_LOCK);
    match dev_name {
        Some(name) => eprintln!("[gc570d {}] {}: {}", level, name, msg),
        None => eprintln!("[gc570d {}] {}", level, msg),
    }
}

/// C `dev_info`.
pub fn dev_info(dev_name: Option<&str>, msg: &str) {
    log_msg("INFO", dev_name, msg);
}

/// C `dev_info_ratelimited` (gc570d-user-compat.h): logs at most once per
/// 5 s window. The C macro keeps a per-call-site static timestamp; this
/// port uses one function-local static, which is equivalent as long as
/// there is a single call site (currently `vip0_detect_signal`).
pub fn dev_info_ratelimited(dev_name: Option<&str>, msg: &str) {
    static NEXT_NS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let now = crate::runtime::ktime_get_ns();
    let next = NEXT_NS.load(Ordering::SeqCst);
    if now >= next {
        NEXT_NS.store(now + 5_000_000_000, Ordering::SeqCst);
        log_msg("INFO", dev_name, msg);
    }
}

/// C `dev_warn`.
pub fn dev_warn(dev_name: Option<&str>, msg: &str) {
    log_msg("WARN", dev_name, msg);
}

/// C `dev_warn_ratelimited`: logs at most once per 5 s window (one
/// function-local static, equivalent while there is a single call site).
pub fn dev_warn_ratelimited(dev_name: Option<&str>, msg: &str) {
    static NEXT_NS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let now = crate::runtime::ktime_get_ns();
    let next = NEXT_NS.load(Ordering::SeqCst);
    if now >= next {
        NEXT_NS.store(now + 5_000_000_000, Ordering::SeqCst);
        log_msg("WARN", dev_name, msg);
    }
}

/// C `dev_err`.
pub fn dev_err(dev_name: Option<&str>, msg: &str) {
    log_msg("ERR ", dev_name, msg);
}

/// C `gc570d_debug_on()`: lazy `GC570D_DEBUG` env check.
pub fn debug_on() -> bool {
    static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ENABLED.get_or_init(|| {
        std::env::var("GC570D_DEBUG")
            .map(|v| !v.is_empty() && v != "0")
            .unwrap_or(false)
    })
}

/// C `dev_dbg`.
pub fn dev_dbg(dev_name: Option<&str>, msg: &str) {
    if debug_on() {
        log_msg("DBG ", dev_name, msg);
    }
}

/// C `dev_dbg_ratelimited`: logs at most once per 5 s window when debug is on.
pub fn dev_dbg_ratelimited(dev_name: Option<&str>, msg: &str) {
    if !debug_on() {
        return;
    }
    static NEXT_NS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let now = crate::runtime::ktime_get_ns();
    let next = NEXT_NS.load(Ordering::SeqCst);
    if now >= next {
        NEXT_NS.store(now + 5_000_000_000, Ordering::SeqCst);
        log_msg("DBG ", dev_name, msg);
    }
}

/// C `dev_err_probe`: log an error and return the errno unchanged.
pub fn dev_err_probe(dev_name: Option<&str>, err: i32, msg: &str) -> i32 {
    log_msg("ERR ", dev_name, msg);
    err
}

/* ------------------------------------------------------------------ */
/* PCI device                                                          */
/* ------------------------------------------------------------------ */

/// Port of the userspace `struct pci_dev` (gc570d-user-compat.h): the BDF
/// string, the VFIO context and the IRQ eventfd validity flag.
pub struct PciDev {
    pub bdf: String,
    pub vfio: VfioContext,
    pub irq_event_valid: AtomicBool,
    /// `resource[0].flags` (C: IORESOURCE_MEM).
    pub resource0_flags: u64,
}

pub const IORESOURCE_MEM: u64 = 0x0000_0200;

impl PciDev {
    /// C `pci_name()`: the BDF, or the "no device" placeholder.
    pub fn pci_name(&self) -> &str {
        if self.bdf.is_empty() {
            "0000:00:00.0"
        } else {
            &self.bdf
        }
    }
}

/* ------------------------------------------------------------------ */
/* video0 event ring (IRQ thread -> video0 thread)                     */
/* ------------------------------------------------------------------ */

/// The video0 event ring, guarded by `video0_qlock` in C (a spinlock; a
/// plain mutex here — the critical section is a few stores).
#[derive(Default)]
pub struct Video0EventRing {
    pub events: [u8; 16],
    pub head: u8,
    pub tail: u8,
    pub overflow: bool,
}

/// Userspace audio ring per HDMI input (C `g_astreams[port]` in
/// `gc570d-userspace.c:1004, 2195-2222`).
#[derive(Default)]
pub struct AudioStreamRing {
    pub ring: Vec<u8>,
    pub head: usize,
    pub tail: usize,
    pub fill: usize,
    pub periods_published: u64,
    pub prebuffering: bool,
}

/* ------------------------------------------------------------------ */
/* Capture buffer model (gc570d.h:250, compat vb2_buffer)              */
/* ------------------------------------------------------------------ */

/// Backing store of a capture buffer. C attaches either a dma-coherent
/// mapping (port 1 shares one mapping between all buffers; the diagnostic
/// paths allocate per-buffer mappings) or plain userspace memory
/// (port 0 uses calloc'd buffers).
#[derive(Default)]
pub enum BufferBacking {
    #[default]
    None,
    Dma(crate::dmamap::DmaBuffer),
    Owned(Vec<u8>),
}

/// Port of `struct gc570d_buffer` (gc570d.h:250) — the C `list_head`
/// node becomes VecDeque membership in the owning queue; the embedded
/// `vb2_v4l2_buffer` fields live here directly.
#[derive(Default)]
pub struct Gc570dBuffer {
    pub timestamp: u64,
    pub dma_addr: u64,
    pub plane_size: usize,
    pub payload: usize,
    pub index: u32,
    pub sequence: u32,
    pub field: u32,
    pub backing: BufferBacking,
}

impl Gc570dBuffer {
    /// C `vb2_plane_vaddr(vb, 0)`: null when the buffer has no backing.
    pub fn vaddr(&self) -> *mut u8 {
        match &self.backing {
            BufferBacking::None => std::ptr::null_mut(),
            BufferBacking::Dma(b) => b.vaddr,
            BufferBacking::Owned(v) => v.as_ptr() as *mut u8,
        }
    }

    /// The CPU-visible plane contents (C callers memcpy through vaddr).
    pub fn as_slice(&self) -> Option<&[u8]> {
        match &self.backing {
            BufferBacking::None => None,
            BufferBacking::Dma(b) => {
                // SAFETY: the mapping is live while the buffer owns it;
                // plane_size never exceeds the mapped size (callers
                // validate geometry before publishing descriptors).
                Some(unsafe { std::slice::from_raw_parts(b.vaddr, b.aligned_size) })
            }
            BufferBacking::Owned(v) => Some(v.as_slice()),
        }
    }

    /// Mutable plane contents.
    pub fn as_mut_slice(&mut self) -> Option<&mut [u8]> {
        match &mut self.backing {
            BufferBacking::None => None,
            BufferBacking::Dma(b) => {
                // SAFETY: same argument as as_slice; the buffer is
                // exclusively owned by the queue holder here.
                Some(unsafe { std::slice::from_raw_parts_mut(b.vaddr, b.aligned_size) })
            }
            BufferBacking::Owned(v) => Some(v.as_mut_slice()),
        }
    }
}

/// C `struct snd_jack` userspace emulation (gc570d-user-compat.h:1280):
/// just a name and a status word.
pub struct SndJack {
    pub name: String,
    pub status: AtomicI32,
}

impl SndJack {
    pub fn new(name: &str) -> Self {
        SndJack {
            name: name.to_string(),
            status: AtomicI32::new(0),
        }
    }
}

/// C `SND_JACK_LINEIN` (gc570d-user-compat.h:1215).
pub const SND_JACK_LINEIN: i32 = 0x0004;

/// C `snd_jack_report` (gc570d-userspace.c:2131): store the status word.
pub fn snd_jack_report(jack: &SndJack, status: i32) {
    jack.status.store(status, Ordering::SeqCst);
}

/// The most recent published frame per port (C `g_vstreams[port]`
/// latest_yuy2/latest_width/latest_height/latest_seq/latest_ts_ns). The
/// PipeWire publication layer (userspace slice) reads from these slots.
#[derive(Default)]
pub struct LatestFrame {
    pub data: Vec<u8>,
    pub width: u32,
    pub height: u32,
    pub seq: u64,
    pub ts_ns: u64,
}

/// Software/hardware state for the GC570D enclosure RGB LEDs (`gc570d-led.c`).
#[derive(Clone, Debug)]
pub struct LedState {
    pub active: bool,
    pub initialized: bool,
    pub removing: bool,
    pub breathing: bool,
    pub colorful: bool,
    pub rgb: [u8; 3],
    pub intensity: [u8; 3],
    pub brightness: u8,
    pub step: u8,
    pub descending: bool,
    pub palette_index: usize,
}

impl Default for LedState {
    fn default() -> Self {
        LedState {
            active: false,
            initialized: false,
            removing: false,
            breathing: false,
            colorful: false,
            rgb: [0, 0, regs::GC570D_LED_WINDOWS_BLUE as u8],
            intensity: [0, 0, regs::GC570D_LED_WINDOWS_BLUE as u8],
            brightness: regs::GC570D_LED_MAX_BRIGHTNESS as u8,
            step: 1,
            descending: false,
            palette_index: 0,
        }
    }
}

/* ------------------------------------------------------------------ */
/* The device                                                           */
/* ------------------------------------------------------------------ */

/// Port of `struct gc570d_dev` — currently the fields used by the ported
/// modules (foundation, IRQ, I2C, Xilinx); further fields land with their
/// modules (video/audio/splitter/LED slices).
///
/// Lock hierarchy (C comment in gc570d.h, outer to inner):
///
/// 1. `capture_lock` (splitter state machine & streaming switches)
/// 2. video/video0 locks (V4L2 device state per channel)
/// 3. `i2c_lock` (hardware I2C transactions)
/// 4. led_lock
///
/// Never acquire capture_lock while holding video/video0/i2c locks.
pub struct Gc570dDev {
    pub pdev: PciDev,
    /// BAR0 register access (C: `gc->bar0`).
    pub mmio: Box<dyn Mmio>,
    /// C `gc->bar0_len`.
    pub bar0_len: u64,

    pub i2c_lock: Mutex<()>,
    pub capture_lock: Mutex<()>,

    /// C `atomic_t control_irq_seen`.
    pub control_irq_seen: AtomicI32,
    /// C `gc->irq` (always 1 in the userspace shim).
    pub irq: i32,

    /* IRQ statistics (C atomic64_t). */
    pub irq_total: AtomicI64,
    pub irq_dma: AtomicI64,
    pub irq_dma0: AtomicI64,
    pub irq_dma1: AtomicI64,
    pub irq_audio: AtomicI64,
    pub irq_audio_term: AtomicI64,
    pub irq_audio0: AtomicI64,
    pub irq_audio0_term: AtomicI64,
    pub irq_other: AtomicI64,
    /// C `atomic_t irq_other_status`.
    pub irq_other_status: AtomicI32,

    /// C `atomic_t audio_irq_pending` / `audio0_irq_pending`.
    pub audio_irq_pending: AtomicI32,
    pub audio0_irq_pending: AtomicI32,

    /// C `u32 dma_irq_status` / `dma0_irq_status` (WRITE_ONCE/READ_ONCE).
    pub dma_irq_status: AtomicU32,
    pub dma0_irq_status: AtomicU32,

    pub dma_completion: Completion,
    pub dma0_completion: Completion,

    /// C `unsigned int video_irq_users` (managed under capture_lock).
    pub video_irq_users: AtomicU32,

    /* Streaming state read by the IRQ thread (C READ_ONCE bools). */
    pub video_streaming: AtomicBool,
    pub video0_streaming: AtomicBool,
    pub audio_prepared: AtomicBool,
    pub audio0_prepared: AtomicBool,
    pub dma0_continuous: AtomicBool,
    pub video_dma_active: AtomicBool,
    pub video0_dma_active: AtomicBool,

    /* Negotiated/detected video geometry (C plain u16/u32 fields; atomics
     * here because diagnostic paths read them under capture_lock while
     * the video config paths write them). */
    pub video_width: AtomicU32,
    pub video_height: AtomicU32,
    pub video0_width: AtomicU32,
    pub video0_height: AtomicU32,
    pub video0_frame_interval: AtomicU32,
    pub video_input_width: AtomicU32,
    pub video_input_height: AtomicU32,
    pub video_input_interlaced: AtomicBool,
    pub video_input_frame_rate: AtomicU32,
    pub video0_input_interlaced: AtomicBool,
    pub video0_input_frame_rate: AtomicU32,

    /* Diagnostic DMA capture result (gc570d.h:406-413); all guarded by
     * capture_lock in C. capture_data is the vmalloc'd frame copy. */
    pub capture_data: Mutex<Vec<u8>>,
    pub capture_size: AtomicUsize,
    pub capture_irq: AtomicU32,
    pub capture_index: AtomicU32,
    pub capture_control: AtomicU32,
    pub capture_changed: AtomicUsize,
    pub capture_elapsed_us: AtomicU64,
    pub capture_error: AtomicI32,

    /* Streaming control state (gc570d.h:344-404). The SG mappings and
     * no-signal frames are owned under capture_lock; atomics mirror the
     * C READ_ONCE/WRITE_ONCE bools read by the IRQ and video threads. */
    pub video_frame_interval: AtomicU32,
    pub video_stopping: AtomicBool,
    pub video_no_signal: AtomicBool,
    pub video_irq_active: AtomicBool,
    pub video_sg: Mutex<Option<crate::dmamap::DmaBuffer>>,
    pub video_no_signal_frame: Mutex<Option<Vec<u8>>>,
    pub video0_stopping: AtomicBool,
    pub video0_no_signal: AtomicBool,
    pub video0_irq_active: AtomicBool,
    pub video0_sg: Mutex<[Option<crate::dmamap::DmaBuffer>; crate::regs::GC570D_DMA_BURST_FRAMES]>,
    pub video0_dma: Mutex<[Option<crate::dmamap::DmaBuffer>; crate::regs::GC570D_DMA_BURST_FRAMES]>,
    pub video0_dma_size: AtomicUsize,
    pub video0_no_signal_frame: Mutex<Option<Vec<u8>>>,

    /* Buffer queues and streaming threads (gc570d.h:340-342, 367-379,
     * 499). C guards video_buffers with the video_qlock spinlock and
     * video0_buffers + the event ring with video0_qlock; the Rust port
     * uses one Mutex per queue (VecDeque) and keeps the event ring in
     * video0_qlock — never hold two of these locks at once. */
    pub video_qlock: Mutex<VecDeque<Gc570dBuffer>>,
    pub video0_buffers: Mutex<VecDeque<Gc570dBuffer>>,
    pub video_wait: WaitQueue,
    pub video_sequence: AtomicU32,
    pub video0_sequence: AtomicU32,
    /// C `vq->streaming` per port (distinct from gc->video_streaming).
    pub queue_streaming: [AtomicBool; 2],
    /// C global `g_daemon_quit`.
    pub quit: AtomicBool,
    pub removing: AtomicBool,
    pub suspended: AtomicBool,
    pub copy_edid: AtomicBool,
    pub audio_recovering: AtomicBool,
    pub video_source_width: AtomicU32,
    pub video_source_height: AtomicU32,
    pub video_source_fps: AtomicU32,
    pub video_source_profile: AtomicU8,
    pub video0_source_width: AtomicU32,
    pub video0_source_height: AtomicU32,
    pub video0_source_fps: AtomicU32,
    pub video0_source_profile: AtomicU8,
    pub hdmi1_jack: SndJack,
    pub hdmi2_jack: SndJack,
    pub video_thread_handle: Mutex<Option<Kthread>>,
    pub video0_thread_handle: Mutex<Option<Kthread>>,
    /// C global `g_framestore` (populated by the userspace slice).
    pub framestore: Mutex<Option<Box<everlive_core::framestore::FrameStore>>>,
    /// C `g_vstreams[port]` latest-frame slots.
    pub video_latest: [Mutex<LatestFrame>; 2],
    /// C `g_vstreams[1].shared_dma_vaddr` (port-1 buffers share one
    /// coherent mapping).
    pub video_shared_dma: Mutex<Option<crate::dmamap::DmaBuffer>>,

    /* Channel-0 receiver output state (gc570d.h:390-398). */
    pub video0_receiver_output_valid: AtomicBool,
    pub video0_receiver_interlaced: AtomicBool,
    pub video0_reconfigure_pending: AtomicBool,
    pub video0_receiver_width: AtomicU32,
    pub video0_receiver_height: AtomicU32,
    pub video0_receiver_input_color: AtomicU8,
    pub video0_receiver_colorimetry: AtomicU8,
    pub video0_receiver_extended_colorimetry: AtomicU8,
    pub video0_receiver_dual_pixel: AtomicBool,

    /* Channel-0 and Channel-1 audio PCM state (gc570d.h:440-472). */
    pub audio_pcm_lock: Mutex<()>,
    pub audio_running: AtomicBool,
    pub audio_irq_active: AtomicBool,
    pub audio_stop_pending: AtomicBool,
    pub audio_term_baseline: AtomicU64,
    pub audio_thread_error: AtomicI32,
    pub audio_pcm_pos: AtomicUsize,
    pub audio_pcm_cursor: AtomicU32,
    pub audio_channels: AtomicU8,
    pub audio_rate: AtomicU16,
    pub audio_pcm_buffers: Mutex<[Option<crate::dmamap::DmaBuffer>; 2]>,
    pub audio_thread_handle: Mutex<Option<Kthread>>,

    pub audio0_running: AtomicBool,
    pub audio0_recovering: AtomicBool,
    pub audio0_irq_active: AtomicBool,
    pub audio0_stop_pending: AtomicBool,
    pub audio0_term_baseline: AtomicU64,
    pub audio0_thread_error: AtomicI32,
    pub audio0_pcm_pos: AtomicUsize,
    pub audio0_pcm_cursor: AtomicU32,
    pub audio0_channels: AtomicU8,
    pub audio0_rate: AtomicU16,
    pub audio0_pcm_buffers: Mutex<[Option<crate::dmamap::DmaBuffer>; 2]>,
    pub audio0_thread_handle: Mutex<Option<Kthread>>,

    pub audio_streams: [Mutex<AudioStreamRing>; 2],
    pub audio_active_port: AtomicU8,
    pub audio_volume_pct: AtomicI32,
    pub audio_muted: AtomicBool,
    pub audio_tap_enabled: AtomicBool,

    /* Splitter measurement/state (gc570d.h:475-486). */
    pub splitter_rclk: AtomicU32,
    pub splitter_edid_published: AtomicBool,
    pub splitter_eq_state: AtomicU8,
    pub splitter_eq_retry: AtomicU8,
    pub splitter_video_stable_pending: AtomicBool,
    pub splitter_worker_completed_mask: AtomicU8,
    pub splitter_worker_state4_mask: AtomicU8,
    /// C `struct task_struct *splitter_pump_thread`: NULL vs running.
    pub splitter_pump_thread: AtomicBool,
    pub splitter_main_timer_serviced: AtomicBool,
    pub splitter_channel_active_mask: AtomicU8,
    pub splitter_video_stable_mask: AtomicU8,
    pub splitter_pclk: [AtomicU32; 4],
    pub splitter_vclk: [AtomicU32; 4],
    pub splitter_receiver_hdcp_off: AtomicBool,
    /// C `atomic_t splitter_scdc_errors`.
    pub splitter_scdc_errors: AtomicU32,
    /// C `u8 splitter_pump_last_main05`.
    pub splitter_pump_last_main05: AtomicU8,
    /// C `u32 splitter_pump_cycles`.
    pub splitter_pump_cycles: AtomicU32,
    /// C `u32 splitter_pump_events`.
    pub splitter_pump_events: AtomicU32,
    /// C `int splitter_pump_last_error`.
    pub splitter_pump_last_error: AtomicI32,
    /// C `enum gc570d_hdmi1_hotplug_policy hdmi1_hotplug_policy`.
    pub hdmi1_hotplug_policy: AtomicU8,
    /// Rust ownership of the C `struct task_struct *splitter_pump_thread`
    /// handle (the AtomicBool above mirrors NULL vs running).
    pub splitter_pump_handle: Mutex<Option<crate::runtime::Kthread>>,

    /* HDMI1 auto phase machine (gc570d.h:494-495, gc570d-main.c:11). */
    pub auto_hdmi1: AtomicBool,
    pub hdmi1_auto_phase: AtomicU8,
    pub hdmi1_auto_ready: AtomicBool,

    /// C `spinlock_t video0_qlock` + the event ring it protects.
    pub video0_qlock: Mutex<Video0EventRing>,

    pub video0_wait: WaitQueue,
    pub audio_wait: WaitQueue,
    pub audio0_wait: WaitQueue,

    /* IRQ thread control plane (C globals g_irq_*). */
    pub irq_enabled: AtomicBool,
    pub irq_thread_stop: AtomicBool,
    /// C `g_irq_sync_lock`: serializes handler invocation;
    /// `synchronize_irq` is a lock/unlock pair on it.
    pub irq_sync: Mutex<()>,
    pub irq_thread: Mutex<Option<JoinHandle<()>>>,

    /* Enclosure RGB LED state (gc570d-led.c). */
    pub led_lock: Mutex<LedState>,
    pub led_rgb: [AtomicU8; 3],
    pub led_thread: Mutex<Option<crate::runtime::Kthread>>,

    /// C `GC570D_CONTROL_IRQ_TIMEOUT_US`. A field (not a constant) so
    /// unit tests can shorten the 3 s timeout; production always uses the
    /// C value.
    pub control_irq_timeout_us: u64,
}

// SAFETY: every field that the IRQ thread or worker threads touch is an
// atomic, a Mutex, a WaitQueue/Completion (internally synchronized), or
// read-only after construction (pdev.bdf, mmio, bar0_len, irq). The MMIO
// mapping behind `mmio` stays valid until teardown, which joins all
// threads first (C teardown order). VfioContext is Send and only touched
// through &self methods that take internal locks or happen before the
// device is shared.
unsafe impl Send for Gc570dDev {}
// SAFETY: see above; shared references only reach synchronized state.
unsafe impl Sync for Gc570dDev {}

impl Gc570dDev {
    /// Construct the device around an initialized VFIO context and its
    /// BAR0 mapping.
    pub fn new(pdev: PciDev, mmio: Box<dyn Mmio>, bar0_len: u64) -> Self {
        Gc570dDev {
            pdev,
            mmio,
            bar0_len,
            i2c_lock: Mutex::new(()),
            capture_lock: Mutex::new(()),
            control_irq_seen: AtomicI32::new(0),
            irq: 1,
            irq_total: AtomicI64::new(0),
            irq_dma: AtomicI64::new(0),
            irq_dma0: AtomicI64::new(0),
            irq_dma1: AtomicI64::new(0),
            irq_audio: AtomicI64::new(0),
            irq_audio_term: AtomicI64::new(0),
            irq_audio0: AtomicI64::new(0),
            irq_audio0_term: AtomicI64::new(0),
            irq_other: AtomicI64::new(0),
            irq_other_status: AtomicI32::new(0),
            audio_irq_pending: AtomicI32::new(0),
            audio0_irq_pending: AtomicI32::new(0),
            dma_irq_status: AtomicU32::new(0),
            dma0_irq_status: AtomicU32::new(0),
            dma_completion: Completion::new(),
            dma0_completion: Completion::new(),
            video_irq_users: AtomicU32::new(0),
            video_streaming: AtomicBool::new(false),
            video0_streaming: AtomicBool::new(false),
            audio_prepared: AtomicBool::new(false),
            audio0_prepared: AtomicBool::new(false),
            dma0_continuous: AtomicBool::new(false),
            video_dma_active: AtomicBool::new(false),
            video0_dma_active: AtomicBool::new(false),
            video_width: AtomicU32::new(0),
            video_height: AtomicU32::new(0),
            video0_width: AtomicU32::new(0),
            video0_height: AtomicU32::new(0),
            video0_frame_interval: AtomicU32::new(0),
            video_input_width: AtomicU32::new(0),
            video_input_height: AtomicU32::new(0),
            video_input_interlaced: AtomicBool::new(false),
            video_input_frame_rate: AtomicU32::new(0),
            video0_input_interlaced: AtomicBool::new(false),
            video0_input_frame_rate: AtomicU32::new(0),
            capture_data: Mutex::new(Vec::new()),
            capture_size: AtomicUsize::new(0),
            capture_irq: AtomicU32::new(0),
            capture_index: AtomicU32::new(0),
            capture_control: AtomicU32::new(0),
            capture_changed: AtomicUsize::new(0),
            capture_elapsed_us: AtomicU64::new(0),
            capture_error: AtomicI32::new(0),
            video_frame_interval: AtomicU32::new(0),
            video_stopping: AtomicBool::new(false),
            video_no_signal: AtomicBool::new(false),
            video_irq_active: AtomicBool::new(false),
            video_sg: Mutex::new(None),
            video_no_signal_frame: Mutex::new(None),
            video0_stopping: AtomicBool::new(false),
            video0_no_signal: AtomicBool::new(false),
            video0_irq_active: AtomicBool::new(false),
            video0_sg: Mutex::new([None; crate::regs::GC570D_DMA_BURST_FRAMES]),
            video0_dma: Mutex::new([None; crate::regs::GC570D_DMA_BURST_FRAMES]),
            video0_dma_size: AtomicUsize::new(0),
            video0_no_signal_frame: Mutex::new(None),
            video_qlock: Mutex::new(VecDeque::new()),
            video0_buffers: Mutex::new(VecDeque::new()),
            video_wait: WaitQueue::new(),
            video_sequence: AtomicU32::new(0),
            video0_sequence: AtomicU32::new(0),
            queue_streaming: [AtomicBool::new(false), AtomicBool::new(false)],
            quit: AtomicBool::new(false),
            removing: AtomicBool::new(false),
            suspended: AtomicBool::new(false),
            copy_edid: AtomicBool::new(false),
            audio_recovering: AtomicBool::new(false),
            video_source_width: AtomicU32::new(0),
            video_source_height: AtomicU32::new(0),
            video_source_fps: AtomicU32::new(0),
            video_source_profile: AtomicU8::new(0),
            video0_source_width: AtomicU32::new(0),
            video0_source_height: AtomicU32::new(0),
            video0_source_fps: AtomicU32::new(0),
            video0_source_profile: AtomicU8::new(0),
            hdmi1_jack: SndJack::new("HDMI1"),
            hdmi2_jack: SndJack::new("HDMI2"),
            video_thread_handle: Mutex::new(None),
            video0_thread_handle: Mutex::new(None),
            framestore: Mutex::new(None),
            video_latest: std::array::from_fn(|_| Mutex::new(LatestFrame::default())),
            video_shared_dma: Mutex::new(None),
            video0_receiver_output_valid: AtomicBool::new(false),
            video0_receiver_interlaced: AtomicBool::new(false),
            video0_reconfigure_pending: AtomicBool::new(false),
            video0_receiver_width: AtomicU32::new(0),
            video0_receiver_height: AtomicU32::new(0),
            video0_receiver_input_color: AtomicU8::new(0),
            video0_receiver_colorimetry: AtomicU8::new(0),
            video0_receiver_extended_colorimetry: AtomicU8::new(0),
            video0_receiver_dual_pixel: AtomicBool::new(false),
            audio_pcm_lock: Mutex::new(()),
            audio_running: AtomicBool::new(false),
            audio_irq_active: AtomicBool::new(false),
            audio_stop_pending: AtomicBool::new(false),
            audio_term_baseline: AtomicU64::new(0),
            audio_thread_error: AtomicI32::new(0),
            audio_pcm_pos: AtomicUsize::new(0),
            audio_pcm_cursor: AtomicU32::new(0),
            audio_channels: AtomicU8::new(2),
            audio_rate: AtomicU16::new(48000),
            audio_pcm_buffers: Mutex::new([None, None]),
            audio_thread_handle: Mutex::new(None),
            audio0_running: AtomicBool::new(false),
            audio0_recovering: AtomicBool::new(false),
            audio0_irq_active: AtomicBool::new(false),
            audio0_stop_pending: AtomicBool::new(false),
            audio0_term_baseline: AtomicU64::new(0),
            audio0_thread_error: AtomicI32::new(0),
            audio0_pcm_pos: AtomicUsize::new(0),
            audio0_pcm_cursor: AtomicU32::new(0),
            audio0_channels: AtomicU8::new(2),
            audio0_rate: AtomicU16::new(48000),
            audio0_pcm_buffers: Mutex::new([None, None]),
            audio0_thread_handle: Mutex::new(None),
            audio_streams: std::array::from_fn(|_| Mutex::new(AudioStreamRing::default())),
            audio_active_port: AtomicU8::new(0),
            audio_volume_pct: AtomicI32::new(100),
            audio_muted: AtomicBool::new(false),
            audio_tap_enabled: AtomicBool::new(false),
            splitter_rclk: AtomicU32::new(0),
            splitter_edid_published: AtomicBool::new(false),
            splitter_eq_state: AtomicU8::new(0),
            splitter_eq_retry: AtomicU8::new(0),
            splitter_video_stable_pending: AtomicBool::new(false),
            splitter_worker_completed_mask: AtomicU8::new(0),
            splitter_worker_state4_mask: AtomicU8::new(0),
            splitter_pump_thread: AtomicBool::new(false),
            splitter_main_timer_serviced: AtomicBool::new(false),
            splitter_channel_active_mask: AtomicU8::new(0),
            splitter_video_stable_mask: AtomicU8::new(0),
            splitter_pclk: Default::default(),
            splitter_vclk: Default::default(),
            splitter_receiver_hdcp_off: AtomicBool::new(false),
            splitter_scdc_errors: AtomicU32::new(0),
            splitter_pump_last_main05: AtomicU8::new(0),
            splitter_pump_cycles: AtomicU32::new(0),
            splitter_pump_events: AtomicU32::new(0),
            splitter_pump_last_error: AtomicI32::new(0),
            hdmi1_hotplug_policy: AtomicU8::new(GC570D_HOTPLUG_PRESERVE),
            splitter_pump_handle: Mutex::new(None),
            auto_hdmi1: AtomicBool::new(true),
            hdmi1_auto_phase: AtomicU8::new(0),
            hdmi1_auto_ready: AtomicBool::new(false),
            video0_qlock: Mutex::new(Video0EventRing::default()),
            video0_wait: WaitQueue::new(),
            audio_wait: WaitQueue::new(),
            audio0_wait: WaitQueue::new(),
            irq_enabled: AtomicBool::new(false),
            irq_thread_stop: AtomicBool::new(false),
            irq_sync: Mutex::new(()),
            irq_thread: Mutex::new(None),
            led_lock: Mutex::new(LedState::default()),
            led_rgb: [
                AtomicU8::new(0),
                AtomicU8::new(0),
                AtomicU8::new(regs::GC570D_LED_WINDOWS_BLUE as u8),
            ],
            led_thread: Mutex::new(None),
            control_irq_timeout_us: regs::GC570D_CONTROL_IRQ_TIMEOUT_US,
        }
    }

    /// The device name used in log lines (C `gc->pdev->dev.name`).
    pub fn dev_name(&self) -> Option<&str> {
        Some(self.pdev.pci_name())
    }
}

/* ------------------------------------------------------------------ */
/* IRQ control plane (C: request_irq/free_irq/enable_irq/disable_irq/  */
/* synchronize_irq + pci_alloc_irq_vectors/pci_free_irq_vectors)       */
/* ------------------------------------------------------------------ */

/// C `pci_alloc_irq_vectors`: try MSI/INTx eventfd setup through VFIO.
/// Returns 1 in both success and fallback (C never fails here), setting
/// `irq_event_valid` accordingly. Takes `&mut` because VFIO setup mutates
/// the context; called during probe before the device is shared.
pub fn pci_alloc_irq_vectors(dev: &mut Gc570dDev) -> i32 {
    dev.pdev.irq_event_valid.store(false, Ordering::SeqCst);
    match dev.pdev.vfio.setup_msi() {
        Ok(()) => {
            dev.pdev.irq_event_valid.store(true, Ordering::SeqCst);
            dev_info(
                dev.dev_name(),
                &format!(
                    "VFIO interrupt configured using {}",
                    if dev.pdev.vfio.msi_enabled {
                        "MSI"
                    } else {
                        "INTx"
                    }
                ),
            );
            1
        }
        Err(_) => {
            dev_warn(
                dev.dev_name(),
                "VFIO_DEVICE_SET_IRQS unavailable; using 2ms low-latency MMIO IRQ polling",
            );
            dev.pdev.irq_event_valid.store(false, Ordering::SeqCst);
            1
        }
    }
}

/// C `pci_free_irq_vectors`.
pub fn pci_free_irq_vectors(dev: &mut Gc570dDev) {
    dev.pdev.vfio.release_irq();
    dev.pdev.irq_event_valid.store(false, Ordering::SeqCst);
}

/// C `request_irq`: install the handler and spawn the VFIO IRQ thread.
///
/// The handler is always `Gc570dDev::irq_handler` for this driver (C
/// stores a function pointer; there is exactly one handler in the tree).
pub fn request_irq(dev: &Arc<Gc570dDev>) -> i32 {
    dev.irq_enabled.store(true, Ordering::SeqCst);
    dev.irq_thread_stop.store(false, Ordering::SeqCst);
    let dev2 = Arc::clone(dev);
    let builder = std::thread::Builder::new().name("gc570d-vfio-irq".to_string());
    match builder.spawn(move || crate::irq::vfio_irq_thread_fn(dev2)) {
        Ok(h) => {
            *lock_unpoisoned(&dev.irq_thread) = Some(h);
            0
        }
        Err(_) => -libc::EAGAIN,
    }
}

/// C `free_irq`: stop the thread, wake it through the eventfd, join.
pub fn free_irq(dev: &Arc<Gc570dDev>) {
    dev.irq_thread_stop.store(true, Ordering::SeqCst);
    let efd = dev.pdev.vfio.irq_efd;
    if efd >= 0 {
        let val: u64 = 1;
        // SAFETY: plain write to a valid eventfd; errors ignored like C.
        unsafe {
            libc::write(efd, &val as *const u64 as *const libc::c_void, 8);
        }
    }
    let handle = lock_unpoisoned(&dev.irq_thread).take();
    if let Some(h) = handle {
        let _ = h.join();
    }
    dev.irq_enabled.store(false, Ordering::SeqCst);
}

/// C `enable_irq`: set the enabled flag and unmask INTx.
pub fn enable_irq(dev: &Gc570dDev) {
    dev.irq_enabled.store(true, Ordering::SeqCst);
    dev.pdev.vfio.unmask_intx();
}

/// C `disable_irq`: take the sync lock, clear the flag, release — after
/// this returns no handler can be running.
pub fn disable_irq(dev: &Gc570dDev) {
    let _g = lock_unpoisoned(&dev.irq_sync);
    dev.irq_enabled.store(false, Ordering::SeqCst);
}

/// C `synchronize_irq`: lock/unlock the sync mutex (waits for any
/// in-flight handler to finish).
pub fn synchronize_irq(dev: &Gc570dDev) {
    let _g = lock_unpoisoned(&dev.irq_sync);
}
