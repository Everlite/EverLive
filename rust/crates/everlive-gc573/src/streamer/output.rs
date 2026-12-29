//! Port of `gc573_streamer_output.c` — V4L2 loopback sink guarded wrappers
//! and the asynchronous pump thread.
//!
//! Sink ownership: C has exactly one `struct everlive_v4l2out` in the
//! streamer (a local in `gc573_user_streamer()` that `g_standby_sink` and
//! `g_v4l2_pump.sink` alias), and every cross-thread access takes
//! `g_v4l2_lock`. The Rust port therefore keeps the sink inside the
//! `V4L2_LOCK` mutex (see `super::V4L2_LOCK`) and the "guarded" entry
//! points take no sink parameter — the lock *is* the access path, so the
//! C lock/pointer pairing cannot get out of sync.
//!
//! Pump write-size invariant (verified at the C call sites,
//! `gc573_user_streamer.c`): `preview_start` is called with
//! `out_w * out_h * 2` bytes and `v4l2_pump_start` with the same
//! `output_width * output_height * 2`, so the pump always writes
//! `pump->bytes` from a preview slot of `g_preview.bytes` — equal sizes.

use std::cell::UnsafeCell;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};

use everlive_core::v4l2::abi::{
    V4L2_COLORSPACE_BT2020, V4L2_COLORSPACE_REC709, V4L2_COLORSPACE_SMPTE170M, V4L2_COLORSPACE_SRGB,
};
use everlive_core::v4l2::v4l2out::reader_active;

use crate::camera::camera_active;
use crate::fpga::Colorimetry;
use crate::it6805::VideoSignal;

use super::preview::{preview_release, preview_take};
use super::{
    now_ms, v4l2_lock, HEADLESS, PREVIEW_KEEPALIVE, PREVIEW_NEEDED, V4L2_LOCK, V4L2_READER_POLL_MS,
    V4L2_SINK_IDLE,
};

/// `v4l2_colorspace_for_signal()`.
pub fn v4l2_colorspace_for_signal(sig: Option<&VideoSignal>) -> u32 {
    if let Some(sig) = sig {
        if sig.colorimetry == Colorimetry::Bt2020 as u8 {
            return V4L2_COLORSPACE_BT2020;
        }
        if sig.height >= 720 {
            return V4L2_COLORSPACE_REC709;
        }
        return V4L2_COLORSPACE_SMPTE170M;
    }
    V4L2_COLORSPACE_SRGB
}

/// `v4l2_sink_open_guarded()` (C takes the sink pointer; see module docs).
pub fn v4l2_sink_open_guarded(path: &str) -> i32 {
    let mut sink = v4l2_lock();
    sink.open(path)
}

/// `v4l2_sink_configure_guarded()`. C passes colorspace 0 when `sig` is
/// NULL — preserved here.
pub fn v4l2_sink_configure_guarded(width: u32, height: u32, sig: Option<&VideoSignal>) -> i32 {
    let cs = match sig {
        Some(s) => v4l2_colorspace_for_signal(Some(s)),
        None => 0,
    };
    let mut sink = v4l2_lock();
    sink.configure(width, height, cs)
}

/// `v4l2_sink_write_guarded()`.
///
/// # Safety
/// `data` must be valid for `bytes` bytes. Held by both call sites: the
/// pump writes `pump->bytes` from a preview slot of `g_preview.bytes`
/// (equal by construction, see module docs), and the render thread writes
/// a slice it just borrowed from the same slot.
pub unsafe fn v4l2_sink_write_guarded(data: *const u8, bytes: usize, width: u32, height: u32) {
    let mut sink = v4l2_lock();
    if sink.fd >= 0 || !sink.path.is_empty() {
        // SAFETY: caller invariant from the function docs; the v4l2out
        // write path validates the frame size itself.
        unsafe { sink.write(data, bytes, width, height) };
    }
}

/// `v4l2_sink_close_guarded()`.
pub fn v4l2_sink_close_guarded() {
    let mut sink = v4l2_lock();
    sink.close();
}

/// C call-site gate `v4l2_sink->path[0]` (gc573_streamer_sdl.c
/// sdl_present_active_frame): true when a sink path is configured.
pub fn v4l2_sink_path_set() -> bool {
    let sink = v4l2_lock();
    !sink.path.is_empty()
}

/// Snapshot of the sink state for the IPC stats publisher and the
/// `apply_ipc_command` V4L2 case (gc573_streamer_ipc.c). C reads these
/// under `g_v4l2_lock` (stats publisher) or racily next to it (command
/// apply, where the render thread is the only fd/path writer); the Rust
/// port always takes the lock — strictly stronger, same values.
pub struct V4l2SinkState {
    pub fd_open: bool,
    pub path: String,
    pub configured: bool,
    pub width: u32,
    pub height: u32,
    pub frames: u64,
    pub dropped: u64,
}

/// `v4l2_sink_state()` — coherent snapshot under `V4L2_LOCK`.
pub fn v4l2_sink_state() -> V4l2SinkState {
    let sink = v4l2_lock();
    V4l2SinkState {
        fd_open: sink.fd >= 0,
        path: sink.path.clone(),
        configured: sink.configured,
        width: sink.width,
        height: sink.height,
        frames: sink.frames,
        dropped: sink.dropped,
    }
}

/* ------------------------------------------------------------------ *
 * Asynchronous V4L2 loopback pump
 * ------------------------------------------------------------------ */

/// Port of `struct v4l2_pump`. C's `sink` pointer field is subsumed by the
/// global sink design (the only call site ever passes the one global
/// sink); `thread` is only touched by the start/stop calling thread.
struct V4l2Pump {
    started: AtomicBool,
    stop: AtomicBool,
    frames: AtomicU64,
    writes: AtomicU64,
    width: AtomicU32,
    height: AtomicU32,
    bytes: AtomicUsize,
    thread: UnsafeCell<Option<std::thread::JoinHandle<()>>>,
}

// SAFETY: all fields are atomic except `thread`, which is only accessed
// by the thread that calls v4l2_pump_start/v4l2_pump_stop (the main loop),
// mirroring C where pthread_join/pthread_create happen on that thread.
unsafe impl Sync for V4l2Pump {}

/// `g_v4l2_pump`.
static PUMP: V4l2Pump = V4l2Pump {
    started: AtomicBool::new(false),
    stop: AtomicBool::new(false),
    frames: AtomicU64::new(0),
    writes: AtomicU64::new(0),
    width: AtomicU32::new(0),
    height: AtomicU32::new(0),
    bytes: AtomicUsize::new(0),
    thread: UnsafeCell::new(None),
};

/// `v4l2_pump_running()`.
pub fn v4l2_pump_running() -> bool {
    PUMP.started.load(Ordering::Relaxed)
}

/// `v4l2_pump_stop()`.
pub fn v4l2_pump_stop() {
    if !PUMP.started.load(Ordering::Relaxed) {
        return;
    }
    PUMP.stop.store(true, Ordering::Release);
    let handle = unsafe { (*PUMP.thread.get()).take() };
    if let Some(h) = handle {
        let _ = h.join();
    }
    PUMP.started.store(false, Ordering::Relaxed);
    // C: pump->sink = NULL — no sink pointer in the Rust design.
}

/// `v4l2_pump_start()`. C also rejects a NULL sink; the Rust global sink
/// always exists, and the only C call site gates on `v4l2_sink.path[0]`
/// before calling, so that check is subsumed.
pub fn v4l2_pump_start(width: u32, height: u32, bytes: usize) -> i32 {
    v4l2_pump_stop();
    if width == 0 || height == 0 || bytes == 0 {
        return -libc::EINVAL;
    }

    PUMP.width.store(width, Ordering::Relaxed);
    PUMP.height.store(height, Ordering::Relaxed);
    PUMP.bytes.store(bytes, Ordering::Relaxed);
    PUMP.stop.store(false, Ordering::Release);

    match std::thread::Builder::new().spawn(pump_thread) {
        Ok(h) => {
            unsafe { *PUMP.thread.get() = Some(h) };
        }
        Err(e) => {
            return -e.raw_os_error().unwrap_or(libc::EAGAIN);
        }
    }

    PUMP.started.store(true, Ordering::Relaxed);
    pr_info!(
        "V4L2 sink offloaded to its own thread ({}x{})",
        width,
        height
    );
    0
}

fn pump_thread() {
    while !PUMP.stop.load(Ordering::Acquire) {
        let mut pixels: *mut u8 = std::ptr::null_mut();
        let ph = preview_take(&mut pixels);

        if ph <= 0 {
            // C: SDL_Delay(1).
            std::thread::sleep(std::time::Duration::from_millis(1));
            continue;
        }

        // SAFETY: `pixels` points at a preview slot of `g_preview.bytes`
        // bytes (busy until preview_release below); pump bytes == preview
        // bytes by construction (module docs).
        unsafe {
            v4l2_sink_write_guarded(
                pixels,
                PUMP.bytes.load(Ordering::Relaxed),
                PUMP.width.load(Ordering::Relaxed),
                PUMP.height.load(Ordering::Relaxed),
            )
        };
        preview_release(ph);

        PUMP.writes.fetch_add(1, Ordering::Relaxed);
        PUMP.frames.fetch_add(1, Ordering::Relaxed);
    }
}

/// C: function-local `static uint64_t last_reader_poll_ms` in
/// `v4l2_update_preview_throttle` (only the main-loop thread calls it).
static LAST_READER_POLL_MS: AtomicU64 = AtomicU64::new(0);

/// `v4l2_update_preview_throttle()` (C takes the sink pointer; global here).
pub fn v4l2_update_preview_throttle(fg_live: bool, want_pump: bool) {
    let mut sink_throttle = false;

    if want_pump {
        let nowm = now_ms();
        let last = LAST_READER_POLL_MS.load(Ordering::Relaxed);
        if last == 0 || nowm - last >= V4L2_READER_POLL_MS {
            let was_idle = V4L2_SINK_IDLE.load(Ordering::Relaxed);
            LAST_READER_POLL_MS.store(nowm, Ordering::Relaxed);
            // C: pthread_mutex_trylock(&g_v4l2_lock); on failure the whole
            // block (including the g_v4l2_sink_idle store) is skipped.
            if let Ok(mut sink) = V4L2_LOCK.try_lock() {
                let idle = !reader_active(&sink.path) && sink.configured && !sink.scaled;
                if !idle && was_idle != 0 && sink.target_width != 0 && sink.target_height != 0 {
                    let (tw, th) = (sink.target_width, sink.target_height);
                    let _ = sink.configure(tw, th, 0);
                }
                drop(sink);
                V4L2_SINK_IDLE.store(if idle { 1 } else { 0 }, Ordering::Relaxed);
            }
        }
        sink_throttle = fg_live && V4L2_SINK_IDLE.load(Ordering::Relaxed) != 0;
    } else {
        LAST_READER_POLL_MS.store(0, Ordering::Relaxed);
        V4L2_SINK_IDLE.store(0, Ordering::Relaxed);
    }

    let camera = camera_active();

    let needed = ((!HEADLESS.load(Ordering::Relaxed) && !fg_live)
        || (want_pump && !sink_throttle)
        || camera) as i32;
    PREVIEW_NEEDED.store(needed, Ordering::Relaxed);
    PREVIEW_KEEPALIVE.store(if sink_throttle { 1 } else { 0 }, Ordering::Relaxed);
}

/// `v4l2_log_sink_tick()` — plain printf to stdout (no log prefix), while
/// holding `g_v4l2_lock`, exactly like C.
pub fn v4l2_log_sink_tick() {
    let sink = v4l2_lock();
    if !sink.path.is_empty() {
        if sink.configured {
            println!(
                "[V4L2] {}x{} YUYV{} | written {} | dropped {}",
                sink.width,
                sink.height,
                if sink.scaled {
                    " (rescaled to reader)"
                } else {
                    ""
                },
                sink.frames,
                sink.dropped
            );
        } else {
            println!(
                "[V4L2] negotiating {}x{} YUYV on {} | dropped {}",
                sink.target_width, sink.target_height, sink.path, sink.dropped
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex as StdMutex;

    static TEST_LOCK: StdMutex<()> = StdMutex::new(());

    fn test_guard() -> std::sync::MutexGuard<'static, ()> {
        TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn sig(width: u32, height: u32, colorimetry: u8) -> VideoSignal {
        VideoSignal {
            width,
            height,
            colorimetry,
            ..Default::default()
        }
    }

    #[test]
    fn colorspace_matches_c() {
        let _g = test_guard();
        // NULL signal -> SRGB
        assert_eq!(v4l2_colorspace_for_signal(None), V4L2_COLORSPACE_SRGB);
        // BT2020 colorimetry wins regardless of height
        assert_eq!(
            v4l2_colorspace_for_signal(Some(&sig(3840, 2160, Colorimetry::Bt2020 as u8))),
            V4L2_COLORSPACE_BT2020
        );
        assert_eq!(
            v4l2_colorspace_for_signal(Some(&sig(640, 480, Colorimetry::Bt2020 as u8))),
            V4L2_COLORSPACE_BT2020
        );
        // height >= 720 -> REC709
        assert_eq!(
            v4l2_colorspace_for_signal(Some(&sig(1280, 720, Colorimetry::Bt709 as u8))),
            V4L2_COLORSPACE_REC709
        );
        assert_eq!(
            v4l2_colorspace_for_signal(Some(&sig(1920, 1080, Colorimetry::Unknown as u8))),
            V4L2_COLORSPACE_REC709
        );
        // below 720 -> SMPTE170M
        assert_eq!(
            v4l2_colorspace_for_signal(Some(&sig(720, 480, Colorimetry::Bt601 as u8))),
            V4L2_COLORSPACE_SMPTE170M
        );
        assert_eq!(
            v4l2_colorspace_for_signal(Some(&sig(640, 479, Colorimetry::Bt709 as u8))),
            V4L2_COLORSPACE_SMPTE170M
        );
    }

    #[test]
    fn pump_start_validates_args() {
        let _g = test_guard();
        // Stop any leftover pump first (mirrors C entry behavior).
        v4l2_pump_stop();
        assert_eq!(v4l2_pump_start(0, 720, 1280 * 720 * 2), -libc::EINVAL);
        assert_eq!(v4l2_pump_start(1280, 0, 1280 * 720 * 2), -libc::EINVAL);
        assert_eq!(v4l2_pump_start(1280, 720, 0), -libc::EINVAL);
        assert!(!v4l2_pump_running());
    }

    #[test]
    fn throttle_sets_preview_flags() {
        // Also takes the camera test lock: the assertions on PREVIEW_NEEDED
        // depend on camera_active(), and camera tests run in parallel
        // threads of the same test binary.
        let _cam = crate::camera::tests::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let _g = test_guard();
        // want_pump=false resets idle and keepalive; preview_needed follows
        // (!headless && !fg_live) || camera.
        HEADLESS.store(false, Ordering::Relaxed);
        V4L2_SINK_IDLE.store(1, Ordering::Relaxed);
        v4l2_update_preview_throttle(false, false);
        assert_eq!(V4L2_SINK_IDLE.load(Ordering::Relaxed), 0);
        assert_eq!(PREVIEW_KEEPALIVE.load(Ordering::Relaxed), 0);
        assert_eq!(PREVIEW_NEEDED.load(Ordering::Relaxed), 1); // !headless && !fg_live

        HEADLESS.store(true, Ordering::Relaxed);
        v4l2_update_preview_throttle(false, false);
        assert_eq!(PREVIEW_NEEDED.load(Ordering::Relaxed), 0); // headless, no pump, no camera

        v4l2_update_preview_throttle(true, false);
        assert_eq!(PREVIEW_NEEDED.load(Ordering::Relaxed), 0); // fg_live suppresses
        HEADLESS.store(false, Ordering::Relaxed);
    }
}
