// SPDX-License-Identifier: GPL-2.0-only
//! Port of `tools/openhws-userd/src/hws_capture.c` + `hws_capture.h` —
//! capture thread for the HWS UHD engine.
//!
//! The thread owns the card: it services interrupts, rotates the zero-copy
//! frame slots, follows the input (signal loss, mode changes) and forwards
//! HDMI audio packets. Consumers (the presenter and the output thread) take
//! the newest complete frame by reference; a held slot is never handed back
//! to the card until it is released.
//!
//! Threading model (identical to C): the capture thread owns `dev` while
//! running; the main thread touches it only through `acquire` (arena
//! pointer arithmetic) and `close` after the join. The device is boxed so
//! its address is stable while the thread holds a raw pointer to it (the
//! same pattern as the GC573 port's `AudioStream::set_ctx`).

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use crate::hw::{self, HwsUserDev, HwsUserEvents, HwsUserInput};
use crate::regs::HWS_AUDIO_PACKET_BYTES;

pub const HWS_CAPTURE_MAX_CONSUMERS: usize = 2;
pub const HWS_CAPTURE_DEFAULT_SLOTS: u32 = 5; // 2 card-side + newest + 2 held

const AUDIO_STALE_PACKETS: u32 = 2; // the card replays old packets after an enable
const INPUT_POLL_US: u64 = 100_000; // follow the input every 100 ms
const STALL_US: u64 = 1_000_000; // live but no frame for 1 s: restart video

/// C `now_us` (CLOCK_MONOTONIC in microseconds).
fn now_us() -> u64 {
    let mut ts: libc::timespec = unsafe { std::mem::zeroed() };
    // SAFETY: ts is a valid out-pointer.
    unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut ts) };
    ts.tv_sec as u64 * 1_000_000 + ts.tv_nsec as u64 / 1_000
}

fn flush_stdout() {
    use std::io::Write as _;
    let _ = std::io::stdout().flush();
}

/// Audio callback type. C: `void (*)(const int16_t *pcm, size_t bytes,
/// void *user)` — the Rust closure captures what C passes as `user`.
///
/// The `pcm` pointer borrows the device's DMA arena and is valid only for
/// the duration of the call (C protocol).
pub type HwsAudioCb = Arc<dyn Fn(*const i16, usize) + Send + Sync>;

/// Port of `struct hws_capture_cfg`.
#[derive(Clone, Default)]
pub struct HwsCaptureCfg {
    /// `None`: first card found.
    pub bdf: Option<String>,
    pub nslots: u32,
    pub audio: bool,
    pub audio_cb: Option<HwsAudioCb>,
}

/// Port of `struct hws_frame_ref`. `data` borrows the DMA arena; a held
/// slot is not handed back to the card until `release` (C protocol).
pub struct HwsFrameRef {
    pub slot: i32,
    pub seq: u64,
    pub width: u32,
    pub height: u32,
    pub bytes: usize,
    /// CLOCK_MONOTONIC at frame completion.
    pub ts_us: u64,
    pub data: *const u8,
}

// SAFETY: `data` points into the capture's DMA arena, which outlives the
// reference under the C hold/release protocol (the arena is freed only in
// `stop`, after the capture thread joined and consumers released).
unsafe impl Send for HwsFrameRef {}

impl Default for HwsFrameRef {
    fn default() -> Self {
        HwsFrameRef {
            slot: -1,
            seq: 0,
            width: 0,
            height: 0,
            bytes: 0,
            ts_us: 0,
            data: std::ptr::null(),
        }
    }
}

/// Port of `struct hws_capture_status`. C uses `char bdf[32]` /
/// `char link[32]` (snprintf-truncated to 31 chars); the Rust port stores
/// Strings truncated to 31 bytes at fill time — identical for every real
/// input (BDFs and link strings are far shorter).
#[derive(Clone, Debug, Default)]
pub struct HwsCaptureStatus {
    pub bdf: String,
    pub fpga_version: u32,
    pub link: String,
    /// Usable progressive input, DMA running.
    pub signal: bool,
    /// Card sees a signal (may be unsupported).
    pub present: bool,
    pub interlaced: bool,
    pub hdcp: bool,
    pub width: u32,
    pub height: u32,
    /// Card's whole-fps register.
    pub input_fps: u32,
    /// Measured completed frames per second.
    pub fps: f64,
    pub frames: u64,
    /// Lost or torn frames.
    pub dropped: u64,
    pub audio_packets: u64,
    /// Video engine restarts (mode change, stall).
    pub restarts: u64,
    pub nslots: u32,
    /// Card stopped answering.
    pub failed: bool,
}

/// C truncation to a 31-char buffer (%.31s).
fn trunc31(s: &str) -> String {
    let mut end = s.len().min(31);
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    s[..end].to_string()
}

/// State protected by the C `c->lock`.
struct SharedState {
    latest_slot: i32,
    latest_seq: u64,
    latest_ts: u64,
    latest_w: u32,
    latest_h: u32,
    held: [i32; HWS_CAPTURE_MAX_CONSUMERS],
    st: HwsCaptureStatus,
}

/// Shared between the capture thread and the main thread (C: the fields
/// under `c->lock`, plus the lock-free `c->stop`/`c->live` reads).
struct Shared {
    state: Mutex<SharedState>,
    cond: Condvar,
    /// C: `c->live` — written by the capture thread, read lock-free by
    /// `get_status` (benign race in C; atomic here).
    live: AtomicBool,
    /// Set once at start; the arena does not move while the device is open.
    arena_base: *mut u8,
    slot_stride: usize,
    nslots: u32,
}

// SAFETY: `arena_base` points into the DMA arena owned by the capture's
// boxed device; it is dereferenced only for frame data under the C
// hold/release protocol, and the arena is freed only in `shutdown` after
// the capture thread joined.
unsafe impl Send for Shared {}
// SAFETY: same reasoning as `Send`; all other fields are synchronized.
unsafe impl Sync for Shared {}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, SharedState> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// Capture-thread-private state (C: the fields never touched by the main
/// thread except `live`, which lives in `Shared` as an atomic).
struct Priv {
    top_pending: bool,
    top_slot: i32,
    audio_skip: u32,
    last_frame_us: u64,
    rate_t0: u64,
    rate_frames: u64,
}

/// Raw device pointer sent to the capture thread (C: the thread gets `c`
/// and dereferences `c->dev`).
struct DevPtr(*mut HwsUserDev);

// SAFETY: the pointer targets the capture's boxed device (stable address);
// the thread runs only until `shutdown` joins it, and `close` runs after
// the join — exactly the C lifetime.
unsafe impl Send for DevPtr {}

/// Port of `struct hws_capture`.
pub struct HwsCapture {
    dev: Box<HwsUserDev>,
    shared: Arc<Shared>,
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
    #[allow(dead_code)]
    cfg: HwsCaptureCfg,
}

/// C `pick_slot_locked`: a slot that is neither newest, held, nor being
/// written. Called with the state lock held.
fn pick_slot_locked(st: &SharedState, n: u32, busy: u32) -> u32 {
    // P2-3 / #103: an unstarted device has no slots; avoid % 0.
    if n == 0 {
        return 0;
    }
    for k in 1..=n {
        let s = (busy + k) % n;
        let mut used = s == busy || s as i32 == st.latest_slot;
        for &h in st.held.iter() {
            if used {
                break;
            }
            used = h == s as i32;
        }
        if !used {
            return s;
        }
    }
    (busy + 1) % n // cannot happen with >= 5 slots and 2 consumers
}

/// C `video_start`.
fn video_start(
    dev: &mut HwsUserDev,
    shared: &Shared,
    priv_: &mut Priv,
    cfg: &HwsCaptureCfg,
    w: u32,
    h: u32,
) {
    hw::stop(dev);
    {
        let mut st = shared.lock();
        st.latest_slot = -1; // old frames have the old geometry
    }
    if hw::set_geometry(dev, w, h).is_err() || hw::start(dev, cfg.audio).is_err() {
        shared.live.store(false, Ordering::Relaxed);
        return;
    }
    shared.live.store(true, Ordering::Relaxed);
    priv_.top_pending = false;
    priv_.audio_skip = AUDIO_STALE_PACKETS;
    priv_.last_frame_us = now_us();
    priv_.rate_t0 = 0;
    priv_.rate_frames = 0;
    {
        let mut st = shared.lock();
        st.st.restarts += 1;
    }
    println!("[HWS-USER] capturing {}x{}", w, h);
    flush_stdout();
}

/// C `video_halt`.
fn video_halt(dev: &mut HwsUserDev, shared: &Shared) {
    hw::stop(dev);
    shared.live.store(false, Ordering::Relaxed);
    let mut st = shared.lock();
    st.latest_slot = -1;
    st.st.signal = false;
    st.st.fps = 0.0;
    shared.cond.notify_all();
}

/// C `follow_input`.
fn follow_input(dev: &mut HwsUserDev, shared: &Shared, priv_: &mut Priv, cfg: &HwsCaptureCfg) {
    let mut input = HwsUserInput::default();
    let usable = hw::read_input(dev, &mut input);

    {
        let mut st = shared.lock();
        st.st.present = input.present;
        st.st.interlaced = input.interlaced;
        st.st.hdcp = input.hdcp;
        st.st.input_fps = input.fps;
        if input.present {
            st.st.width = input.width;
            st.st.height = input.height;
        }
    }

    if !usable {
        if shared.live.load(Ordering::Relaxed) {
            println!("[HWS-USER] signal lost");
            flush_stdout();
            video_halt(dev, shared);
        }
        return;
    }
    if !shared.live.load(Ordering::Relaxed)
        || input.width != dev.width
        || input.height != dev.height
    {
        video_start(dev, shared, priv_, cfg, input.width, input.height);
        return;
    }
    if now_us() - priv_.last_frame_us > STALL_US {
        println!("[HWS-USER] no frame for 1 s; restarting video");
        flush_stdout();
        video_start(dev, shared, priv_, cfg, input.width, input.height);
    }
}

/// C `on_top_half`.
fn on_top_half(dev: &mut HwsUserDev, shared: &Shared, priv_: &mut Priv) {
    let s = dev.quarter_slot[0];

    if priv_.top_pending {
        let mut st = shared.lock();
        st.st.dropped += 1;
    }
    priv_.top_pending = true;
    priv_.top_slot = if hw::pair_written(dev, 0, s) {
        s as i32
    } else {
        -1
    };
    let next = {
        let st = shared.lock();
        pick_slot_locked(&st, shared.nslots, s)
    };
    hw::point_pair(dev, 0, next);
}

/// C `on_bottom_half`.
fn on_bottom_half(dev: &mut HwsUserDev, shared: &Shared, priv_: &mut Priv) {
    let s = dev.quarter_slot[2];
    let ok = priv_.top_pending && priv_.top_slot == s as i32 && hw::pair_written(dev, 1, s);
    let t = now_us();

    priv_.top_pending = false;
    // Follow the top pair into the slot it now points at.
    let top = dev.quarter_slot[0];
    hw::point_pair(dev, 1, top);

    let mut st = shared.lock();
    if !ok {
        st.st.dropped += 1;
    } else {
        st.latest_slot = s as i32;
        st.latest_seq += 1;
        st.latest_ts = t;
        st.latest_w = dev.width;
        st.latest_h = dev.height;
        st.st.frames += 1;
        st.st.signal = true;
        priv_.last_frame_us = t;
        if priv_.rate_t0 == 0 {
            priv_.rate_t0 = t;
            priv_.rate_frames = 0;
        } else {
            // C: `else if (++c->rate_frames && t - c->rate_t0 >= 1000000)`.
            priv_.rate_frames += 1;
            if priv_.rate_frames != 0 && t - priv_.rate_t0 >= 1_000_000 {
                st.st.fps = priv_.rate_frames as f64 * 1e6 / (t - priv_.rate_t0) as f64;
                priv_.rate_t0 = t;
                priv_.rate_frames = 0;
            }
        }
        shared.cond.notify_all();
    }
}

/// C `capture_thread`.
fn capture_thread(dev_ptr: DevPtr, shared: Arc<Shared>, stop: Arc<AtomicBool>, cfg: HwsCaptureCfg) {
    // SAFETY: DevPtr contract — the device outlives the thread (joined in
    // `shutdown` before `close`).
    let dev: &mut HwsUserDev = unsafe { &mut *dev_ptr.0 };
    let mut priv_ = Priv {
        top_pending: false,
        top_slot: -1,
        audio_skip: 0,
        last_frame_us: 0,
        rate_t0: 0,
        rate_frames: 0,
    };
    let mut last_poll: u64 = 0;

    while !stop.load(Ordering::Relaxed) {
        let mut pfd = libc::pollfd {
            fd: dev.vfio.irq_efd,
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: pfd is a valid pollfd; the fd is the live eventfd.
        let pr = unsafe { libc::poll(&mut pfd, 1, 20) };
        if pr > 0 {
            let mut cnt: u64 = 0;
            // SAFETY: cnt is a valid 8-byte buffer; reading the eventfd
            // counter is the C acknowledge.
            unsafe {
                libc::read(
                    dev.vfio.irq_efd,
                    &mut cnt as *mut u64 as *mut libc::c_void,
                    std::mem::size_of::<u64>(),
                )
            };
        }
        // Service on timeouts too, in case an MSI went missing.
        let mut ev = HwsUserEvents::default();
        hw::service_irq(dev, &mut ev);
        if ev.gone {
            eprintln!("[HWS-USER][ERROR] card stopped answering (register 0 all ones)");
            let mut st = shared.lock();
            st.st.failed = true;
            st.st.signal = false;
            st.latest_slot = -1;
            shared.cond.notify_all();
            break;
        }
        if shared.live.load(Ordering::Relaxed) {
            for &half in ev.halves.iter().take(ev.nhalves as usize) {
                if half == 1 {
                    on_top_half(dev, &shared, &mut priv_);
                } else {
                    on_bottom_half(dev, &shared, &mut priv_);
                }
            }
        }
        for &audio_idx in ev.audio.iter().take(ev.naudio as usize) {
            if priv_.audio_skip != 0 {
                priv_.audio_skip -= 1;
                continue;
            }
            {
                let mut st = shared.lock();
                st.st.audio_packets += 1;
            }
            if let Some(cb) = &cfg.audio_cb {
                // SAFETY: the packet lives in the device's audio ring; the
                // callback consumes it synchronously (C protocol).
                let pkt = unsafe { hw::audio_packet(dev, audio_idx as i32) };
                cb(pkt, HWS_AUDIO_PACKET_BYTES as usize);
            }
        }
        if now_us() - last_poll >= INPUT_POLL_US {
            last_poll = now_us();
            follow_input(dev, &shared, &mut priv_, &cfg);
        }
    }
}

impl HwsCapture {
    /// Port of `hws_capture_start`.
    pub fn start(cfg: &HwsCaptureCfg) -> Result<HwsCapture, i32> {
        let mut dev = Box::new(HwsUserDev::new());
        let nslots = if cfg.nslots != 0 {
            cfg.nslots
        } else {
            HWS_CAPTURE_DEFAULT_SLOTS
        };
        hw::open(&mut dev, cfg.bdf.as_deref(), nslots)?;

        if dev.nslots < HWS_CAPTURE_DEFAULT_SLOTS {
            eprintln!(
                "[HWS-USER][WARN] {} slots: held frames may be overwritten (5 recommended)",
                dev.nslots
            );
        }
        let st = HwsCaptureStatus {
            bdf: trunc31(dev.vfio.pci_addr_str()),
            fpga_version: dev.fpga_version,
            nslots: dev.nslots,
            link: trunc31(&hw::link_string(&dev)),
            ..Default::default()
        };

        let shared = Arc::new(Shared {
            state: Mutex::new(SharedState {
                latest_slot: -1,
                latest_seq: 0,
                latest_ts: 0,
                latest_w: 0,
                latest_h: 0,
                held: [-1; HWS_CAPTURE_MAX_CONSUMERS],
                st,
            }),
            cond: Condvar::new(),
            live: AtomicBool::new(false),
            arena_base: dev.arena_base(),
            slot_stride: dev.slot_stride,
            nslots: dev.nslots,
        });
        let stop = Arc::new(AtomicBool::new(false));

        let dev_ptr = DevPtr(&mut *dev as *mut HwsUserDev);
        let shared2 = Arc::clone(&shared);
        let stop2 = Arc::clone(&stop);
        let cfg2 = cfg.clone();
        let handle = std::thread::Builder::new()
            .name("hws-capture".to_string())
            .spawn(move || capture_thread(dev_ptr, shared2, stop2, cfg2));
        let thread = match handle {
            Ok(h) => h,
            Err(_) => {
                // C: hws_user_close(&c->dev); free(c); return -EAGAIN.
                hw::close(&mut dev);
                return Err(-libc::EAGAIN);
            }
        };

        Ok(HwsCapture {
            dev,
            shared,
            stop,
            thread: Some(thread),
            cfg: cfg.clone(),
        })
    }

    /// C `hws_capture_stop` (which also frees). Idempotent; also runs from
    /// `Drop` so a forgotten stop cannot leave the thread dangling.
    fn shutdown(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(h) = self.thread.take() {
            let _ = h.join();
        }
        {
            let _guard = self.shared.lock();
            self.shared.cond.notify_all();
        }
        hw::close(&mut self.dev);
    }

    /// C `hws_capture_stop`.
    pub fn stop(mut self) {
        self.shutdown();
    }

    /// Port of `hws_capture_acquire`: wait up to `timeout_ms` for a frame
    /// newer than `after_seq` and hold it for `consumer`. A consumer holds
    /// at most one frame; a previous hold is released first. Returns 0 or
    /// -ETIMEDOUT.
    ///
    /// Deviation: C waits on a CLOCK_REALTIME absolute deadline; Rust's
    /// `Condvar::wait_timeout` uses a monotonic Instant. No behavioral
    /// difference absent a system clock jump.
    pub fn acquire(
        &self,
        consumer: i32,
        after_seq: u64,
        timeout_ms: i32,
        out: &mut HwsFrameRef,
    ) -> i32 {
        if consumer < 0 || consumer >= HWS_CAPTURE_MAX_CONSUMERS as i32 {
            return -libc::EINVAL;
        }
        let consumer = consumer as usize;
        let mut st = self.shared.lock();
        st.held[consumer] = -1;
        let deadline = Instant::now() + Duration::from_millis(timeout_ms.max(0) as u64);
        let mut ret = 0;
        while !self.stop.load(Ordering::Relaxed)
            && (st.latest_slot < 0 || st.latest_seq <= after_seq)
        {
            let now = Instant::now();
            if now >= deadline {
                ret = -libc::ETIMEDOUT;
                break;
            }
            let (g, res) = self
                .shared
                .cond
                .wait_timeout(st, deadline - now)
                .unwrap_or_else(|e| e.into_inner());
            st = g;
            if res.timed_out() {
                ret = -libc::ETIMEDOUT;
                break;
            }
        }
        if ret == 0 && (self.stop.load(Ordering::Relaxed) || st.latest_slot < 0) {
            ret = -libc::ETIMEDOUT;
        }
        if ret == 0 {
            st.held[consumer] = st.latest_slot;
            out.slot = st.latest_slot;
            out.seq = st.latest_seq;
            out.width = st.latest_w;
            out.height = st.latest_h;
            out.bytes = st.latest_w as usize * st.latest_h as usize * 2;
            out.ts_us = st.latest_ts;
            // SAFETY: the arena outlives the capture (freed in `shutdown`
            // after the join); the slot is held for this consumer until
            // `release` (C protocol).
            out.data = unsafe {
                self.shared
                    .arena_base
                    .add(st.latest_slot as usize * self.shared.slot_stride)
            };
        }
        ret
    }

    /// Port of `hws_capture_release`.
    pub fn release(&self, consumer: i32) {
        if consumer < 0 || consumer >= HWS_CAPTURE_MAX_CONSUMERS as i32 {
            return;
        }
        let mut st = self.shared.lock();
        st.held[consumer as usize] = -1;
    }

    /// Port of `hws_capture_get_status`.
    pub fn get_status(&self, st: &mut HwsCaptureStatus) {
        let state = self.shared.lock();
        *st = state.st.clone();
        if !self.shared.live.load(Ordering::Relaxed) {
            st.signal = false;
        }
    }
}

impl Drop for HwsCapture {
    fn drop(&mut self) {
        self.shutdown();
    }
}
