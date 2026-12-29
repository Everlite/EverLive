//! Port of the preview ring from `gc573_streamer_capture.c` (the
//! `struct frame_preview g_preview` global, `preview_thread`,
//! `preview_start`/`preview_stop`/`preview_take`/`preview_release` and
//! `preview_depth`).
//!
//! The preview thread is the sole DMA poller while it runs: it polls the
//! video engine, optionally feeds the framegen ring, copies frames into a
//! small slot ring, tonemaps in place, publishes to the virtual camera,
//! and marks the slot latest. Consumers (SDL render thread, async V4L2
//! pump) take the newest slot via `preview_take` and return it with
//! `preview_release`.
//!
//! Concurrency contract (mirrors C exactly):
//! - `shared` (busy/latest/seq/consumed/ts_us/count) is guarded by
//!   `preview->lock` — here the `shared` mutex.
//! - `started`/`stop`/`stalled`/`dropped`/`taken_age_us`/`bytes`/
//!   `width`/`height` are plain or __atomic in C; atomics here (strictly
//!   stronger, same values).
//! - `video`/`ctx`/`buffers`/`thread` are set by the calling (main-loop)
//!   thread before the preview thread is spawned and only dereferenced by
//!   the preview thread while it runs; `preview_stop` joins the thread
//!   before the owner touches video/ctx again. Raw pointers model this
//!   with `UnsafeCell` + SAFETY comments, like C.
//! - Rust deviation forced by the earlier `video.rs` design: C stores
//!   `video->vfio` inside the video struct; the Rust `Video` takes the
//!   VFIO context as a parameter, so the preview stores both pointers.

use std::cell::UnsafeCell;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Mutex, MutexGuard};

use crate::camera;
use crate::hdr;
use crate::vfio::Gc573VfioCtx;
use crate::video::Video;

use super::output::v4l2_pump_stop;
use super::{
    now_us, with_framegen, FG_FEED, PREVIEW_KEEPALIVE, PREVIEW_NEEDED, TRACE_MODE,
    V4L2_SINK_KEEPALIVE_MS,
};
use super::{PREVIEW_MAX_BUFFERS, PREVIEW_MIN_BUFFERS};

/// Fields protected by C's `preview->lock`.
struct PreviewShared {
    busy: [bool; PREVIEW_MAX_BUFFERS as usize],
    latest: i32,
    seq: u64,
    consumed: u64,
    ts_us: [u64; PREVIEW_MAX_BUFFERS as usize],
    count: u32,
}

/// Port of `struct frame_preview`.
pub struct FramePreview {
    shared: Mutex<PreviewShared>,
    /// C: `bool started` (main-loop thread only writes).
    started: AtomicBool,
    /// C: `bool stop`.
    stop: AtomicBool,
    /// C: `bool stalled` (__atomic store in the thread, __atomic load in main).
    stalled: AtomicBool,
    /// C: `uint64_t dropped` (__atomic).
    dropped: AtomicU64,
    /// C: `uint64_t taken_age_us` (written under lock, read lock-free elsewhere).
    taken_age_us: AtomicU64,
    /// C: `size_t bytes` (set at start, read lock-free by sdl/ipc).
    bytes: AtomicUsize,
    /// C: `unsigned int width` / `height` (set at start, read by the thread).
    width: AtomicU32,
    height: AtomicU32,
    /// C: `struct gc573_user_video *video` (+ the vfio ctx, see module docs).
    video: UnsafeCell<*mut Video>,
    ctx: UnsafeCell<*mut Gc573VfioCtx>,
    /// C: `uint8_t *buffers[PREVIEW_MAX_BUFFERS]` (malloc'd at start).
    buffers: [UnsafeCell<*mut u8>; PREVIEW_MAX_BUFFERS as usize],
    /// C: `pthread_t thread` (only the start/stop calling thread touches it).
    thread: UnsafeCell<Option<std::thread::JoinHandle<()>>>,
}

// SAFETY: every field is either atomic, behind `shared`, or a raw
// pointer/handle that follows the start/spawn/join discipline documented
// in the module docs (set before spawn, dereferenced only by the preview
// thread while running, joined before reuse). This is exactly the C
// contract for `g_preview`.
unsafe impl Sync for FramePreview {}

const fn null_buf() -> UnsafeCell<*mut u8> {
    UnsafeCell::new(std::ptr::null_mut())
}

/// `g_preview`.
pub static PREVIEW: FramePreview = FramePreview {
    shared: Mutex::new(PreviewShared {
        busy: [false; PREVIEW_MAX_BUFFERS as usize],
        latest: -1,
        seq: 0,
        consumed: 0,
        ts_us: [0; PREVIEW_MAX_BUFFERS as usize],
        count: 0,
    }),
    started: AtomicBool::new(false),
    stop: AtomicBool::new(false),
    stalled: AtomicBool::new(false),
    dropped: AtomicU64::new(0),
    taken_age_us: AtomicU64::new(0),
    bytes: AtomicUsize::new(0),
    width: AtomicU32::new(0),
    height: AtomicU32::new(0),
    video: UnsafeCell::new(std::ptr::null_mut()),
    ctx: UnsafeCell::new(std::ptr::null_mut()),
    buffers: [null_buf(), null_buf(), null_buf(), null_buf()],
    thread: UnsafeCell::new(None),
};

fn lock_shared() -> MutexGuard<'static, PreviewShared> {
    PREVIEW.shared.lock().unwrap_or_else(|e| e.into_inner())
}

/// `g_preview.stalled` load (C: __atomic_load_n Relaxed).
pub fn preview_stalled() -> bool {
    PREVIEW.stalled.load(Ordering::Relaxed)
}

/// `g_preview.dropped` load (C: __atomic_load_n Relaxed).
pub fn preview_dropped() -> u64 {
    PREVIEW.dropped.load(Ordering::Relaxed)
}

/// `g_preview.taken_age_us` load (C: plain read).
pub fn preview_taken_age_us() -> u64 {
    PREVIEW.taken_age_us.load(Ordering::Relaxed)
}

/// `g_preview.bytes` load (C: plain read).
pub fn preview_bytes() -> usize {
    PREVIEW.bytes.load(Ordering::Relaxed)
}

/// Arguments passed to the preview thread.
///
/// SAFETY: the pointers are stored in `PREVIEW` before the thread is
/// spawned (thread spawn is a happens-before edge) and are only
/// dereferenced by the preview thread while it runs; `preview_stop`
/// joins the thread before the main loop reinitializes or frees the
/// video engine or VFIO context. Mirrors the C contract for
/// `preview->video` (which also carried `video->vfio`).
struct PreviewThreadArgs {
    video: *mut Video,
    ctx: *mut Gc573VfioCtx,
}
unsafe impl Send for PreviewThreadArgs {}

/// C: function-local `static uint64_t last_keepalive_us` in
/// `preview_thread` (only the preview thread touches it).
static LAST_KEEPALIVE_US: AtomicU64 = AtomicU64::new(0);

fn preview_thread(args: PreviewThreadArgs) {
    // SAFETY: invariant from PreviewThreadArgs — sole dereference site,
    // valid while the thread runs.
    let video: &mut Video = unsafe { &mut *args.video };
    let ctx: &Gc573VfioCtx = unsafe { &*args.ctx };

    while !PREVIEW.stop.load(Ordering::Relaxed) {
        let index = video.poll(ctx, 2);
        if index == -2 {
            PREVIEW.stalled.store(true, Ordering::Relaxed);
            break;
        }
        if index < 0 {
            continue;
        }
        let index = index as usize;

        // Diagnostic frame dumps must never run on the hot path (C comment:
        // stdout can block for milliseconds and starve the DMA ring).
        if TRACE_MODE.load(Ordering::Relaxed) {
            let frame_no = video.frames.load(Ordering::Relaxed);
            if frame_no == 1 || frame_no == 60 || frame_no % 300 == 0 {
                let p = video.buffers[index].vaddr;
                // SAFETY: `p` is the mapped DMA frame buffer for `index`;
                // the C code reads 16 bytes from the same pointer.
                let b = unsafe { std::slice::from_raw_parts(p, 16) };
                println!(
                    "[FRAME #{}] Buf {} (vaddr={:p}): {:02x} {:02x} {:02x} {:02x} {:02x} {:02x} {:02x} {:02x} | {:02x} {:02x} {:02x} {:02x} {:02x} {:02x} {:02x} {:02x}",
                    frame_no, index, p, b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7], b[8],
                    b[9], b[10], b[11], b[12], b[13], b[14], b[15]
                );
            }
        }

        // Frame generation: feed the capture ring on EVERY DMA frame while
        // a frame generation mode is selected (C comment).
        with_framegen(|fg| {
            if let Some(fg) = fg {
                if FG_FEED.load(Ordering::Relaxed) != 0 {
                    let fg_ts = video.frame_time_us(index as i32);
                    let p = video.buffers[index].vaddr;
                    let bytes = PREVIEW.bytes.load(Ordering::Relaxed);
                    // SAFETY: `p` is the mapped DMA frame buffer; the slice
                    // length is the preview frame size. C reads
                    // `fg->slot_bytes` from the same pointer; the core
                    // drops the frame when slot_bytes > len where C would
                    // read out of bounds (documented core deviation).
                    let slice = unsafe { std::slice::from_raw_parts(p, bytes) };
                    fg.input(slice, fg_ts);
                }
            }
        });

        // Skip the per-frame copy when neither the Vulkan path nor the
        // async V4L2 pump consumes the ring (C comment); a low-rate
        // keepalive copy keeps OBS instant-open safe when the sink idles.
        let mut need = PREVIEW_NEEDED.load(Ordering::Relaxed) != 0;
        if !need && PREVIEW_KEEPALIVE.load(Ordering::Relaxed) != 0 {
            let n = now_us();
            let last = LAST_KEEPALIVE_US.load(Ordering::Relaxed);
            if last == 0 || n - last >= V4L2_SINK_KEEPALIVE_MS * 1000 {
                LAST_KEEPALIVE_US.store(n, Ordering::Relaxed);
                need = true;
            }
        }
        if !need {
            video.release(ctx, index as i32);
            continue;
        }

        let slot = {
            let shared = lock_shared();
            let mut slot = -1i32;
            for i in 0..shared.count as usize {
                if !shared.busy[i] && i as i32 != shared.latest {
                    slot = i as i32;
                    break;
                }
            }
            slot
        };

        if slot < 0 {
            PREVIEW.dropped.fetch_add(1, Ordering::Relaxed);
            video.release(ctx, index as i32);
            continue;
        }
        let slot = slot as usize;

        let frame_us = video.frame_time_us(index as i32);
        let bytes = PREVIEW.bytes.load(Ordering::Relaxed);
        let dst = unsafe { *PREVIEW.buffers[slot].get() };
        let src = video.buffers[index].vaddr;

        // Not published and not busy: this slot belongs to this thread.
        // SAFETY: `dst` is a malloc'd slot of `bytes` bytes, free and not
        // latest (just verified under the lock); `src` is a mapped DMA
        // buffer holding at least `bytes` (frame_bytes == out_w*out_h*2 ==
        // preview bytes by construction at the call site).
        unsafe { std::ptr::copy_nonoverlapping(src, dst, bytes) };

        // Tonemap once, in place, before the window and the async V4L2
        // pump read the slot (C comment).
        if hdr::hdr_active() {
            let width = PREVIEW.width.load(Ordering::Relaxed);
            let height = PREVIEW.height.load(Ordering::Relaxed);
            // SAFETY: `dst` is valid for `bytes` bytes (the slot
            // allocation); the tonemap validates the length itself.
            let slice = unsafe { std::slice::from_raw_parts_mut(dst, bytes) };
            hdr::hdr_tonemap_yuyv(slice, width, height);
        }

        {
            let width = PREVIEW.width.load(Ordering::Relaxed);
            let height = PREVIEW.height.load(Ordering::Relaxed);
            // SAFETY: `dst` is valid for `bytes` bytes (slot allocation).
            let slice = unsafe { std::slice::from_raw_parts(dst, bytes) };
            camera::camera_publish(slice, width, height, false);
        }

        {
            let mut shared = lock_shared();
            shared.ts_us[slot] = frame_us;
            shared.latest = slot as i32;
            shared.seq += 1;
        }

        video.release(ctx, index as i32);
    }
}

fn preview_free_buffers() {
    let mut shared = lock_shared();
    // Mirrors the C loop over the fixed-size arrays; the index also
    // addresses `shared.busy`/`shared.ts_us` through the mutex guard.
    #[allow(clippy::needless_range_loop)]
    for i in 0..PREVIEW_MAX_BUFFERS as usize {
        let p = unsafe { *PREVIEW.buffers[i].get() };
        if !p.is_null() {
            // SAFETY: `p` was returned by libc::malloc in preview_start and
            // not yet freed (null-checked here); freed exactly once because
            // the pointer is nulled afterwards.
            unsafe { libc::free(p as *mut libc::c_void) };
            unsafe { *PREVIEW.buffers[i].get() = std::ptr::null_mut() };
        }
        shared.busy[i] = false;
        shared.ts_us[i] = 0;
    }
    shared.count = 0;
    shared.latest = -1;
}

/// `preview_stop()` — joins the async V4L2 pump first (it consumes preview
/// slots), then the preview thread, then frees the ring buffers.
pub fn preview_stop() {
    v4l2_pump_stop();
    if PREVIEW.started.load(Ordering::Relaxed) {
        PREVIEW.stop.store(true, Ordering::Relaxed);
        let handle = unsafe { (*PREVIEW.thread.get()).take() };
        if let Some(h) = handle {
            let _ = h.join();
        }
        PREVIEW.started.store(false, Ordering::Relaxed);
    }
    preview_free_buffers();
    camera::camera_mark_no_signal();
}

/// `preview_depth()` — ring depth between the DMA thread and the renderer.
fn preview_depth(channels: u32, bytes: usize) -> u32 {
    let mut depth = channels + 1;
    if depth < PREVIEW_MIN_BUFFERS {
        depth = PREVIEW_MIN_BUFFERS;
    }
    // Large frames are copied in ~1 ms; three slots are already plenty.
    if bytes > 8 * 1024 * 1024 && depth > PREVIEW_MIN_BUFFERS {
        depth = PREVIEW_MIN_BUFFERS;
    }
    if depth > PREVIEW_MAX_BUFFERS {
        depth = PREVIEW_MAX_BUFFERS;
    }
    depth
}

/// Differential/test hook: exposes the private `preview_depth` (C: static).
#[doc(hidden)]
pub fn preview_depth_for_test(channels: u32, bytes: usize) -> u32 {
    preview_depth(channels, bytes)
}

/// `preview_start()`.
///
/// # Safety
/// `video`/`ctx` must stay valid until the matching `preview_stop()`
/// returns (same contract as C's `preview_start(struct gc573_user_video *)`,
/// which dereferences the pointer and stores it for the preview thread).
pub unsafe fn preview_start(
    video: *mut Video,
    ctx: *mut Gc573VfioCtx,
    bytes: usize,
    channels: u32,
) -> i32 {
    let depth = preview_depth(channels, bytes);

    preview_stop();
    for i in 0..depth as usize {
        // SAFETY: libc::malloc with a plain size; the result is
        // null-checked before use.
        let p = unsafe { libc::malloc(bytes) } as *mut u8;
        if p.is_null() {
            preview_free_buffers();
            return -libc::ENOMEM;
        }
        unsafe { *PREVIEW.buffers[i].get() = p };
        let mut shared = lock_shared();
        shared.busy[i] = false;
        shared.ts_us[i] = 0;
    }
    // C: pthread_mutex_init once (lock_ready); the Rust Mutex is
    // const-initialized, so there is nothing to do here.
    {
        let mut shared = lock_shared();
        shared.count = depth;
        shared.seq = 0;
        shared.consumed = 0;
        shared.latest = -1;
    }
    // SAFETY: `video` is valid per the caller contract (mirrors C reading
    // video->width/height at start).
    let (w, h) = unsafe { ((*video).width, (*video).height) };
    PREVIEW.width.store(w, Ordering::Relaxed);
    PREVIEW.height.store(h, Ordering::Relaxed);
    PREVIEW.bytes.store(bytes, Ordering::Relaxed);
    unsafe {
        *PREVIEW.video.get() = video;
        *PREVIEW.ctx.get() = ctx;
    }
    PREVIEW.dropped.store(0, Ordering::Relaxed);
    PREVIEW.taken_age_us.store(0, Ordering::Relaxed);
    PREVIEW.stop.store(false, Ordering::Relaxed);
    PREVIEW.stalled.store(false, Ordering::Relaxed);

    let args = PreviewThreadArgs { video, ctx };
    match std::thread::Builder::new().spawn(move || preview_thread(args)) {
        Ok(h) => {
            unsafe { *PREVIEW.thread.get() = Some(h) };
        }
        Err(e) => {
            preview_free_buffers();
            return -e.raw_os_error().unwrap_or(libc::EAGAIN);
        }
    }
    PREVIEW.started.store(true, Ordering::Relaxed);
    0
}

/// `preview_take()` — returns a handle (>0) for the newest frame and
/// points `pixels` at its buffer; 0 when no new frame is available.
/// The caller must call `preview_release()` once it has copied the data.
pub fn preview_take(pixels: &mut *mut u8) -> i32 {
    if !PREVIEW.started.load(Ordering::Relaxed) {
        return 0;
    }

    let slot = {
        let mut shared = lock_shared();
        if shared.latest < 0 || shared.seq == shared.consumed {
            return 0;
        }
        let slot = shared.latest;
        shared.latest = -1;
        shared.busy[slot as usize] = true;
        shared.consumed = shared.seq;
        let now = now_us();
        let ts = shared.ts_us[slot as usize];
        // C: `(now > ts) ? now - ts : 0` — identical to saturating_sub
        // (now == ts yields 0 in both forms).
        PREVIEW
            .taken_age_us
            .store(now.saturating_sub(ts), Ordering::Relaxed);
        slot
    };

    // SAFETY: the slot buffer was allocated in preview_start and is only
    // freed in preview_free_buffers, which runs after the preview thread
    // is joined and the pump stopped; the busy flag prevents the preview
    // thread from reusing this slot until preview_release.
    *pixels = unsafe { *PREVIEW.buffers[slot as usize].get() };
    slot + 1
}

/// `preview_release()`.
pub fn preview_release(handle: i32) {
    let slot = handle - 1;
    if slot < 0 || slot >= PREVIEW_MAX_BUFFERS as i32 {
        return;
    }
    let mut shared = lock_shared();
    shared.busy[slot as usize] = false;
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex as StdMutex;

    /// Serializes tests that touch the global PREVIEW state.
    static TEST_LOCK: StdMutex<()> = StdMutex::new(());

    fn test_guard() -> std::sync::MutexGuard<'static, ()> {
        TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn reset_preview() {
        PREVIEW.started.store(false, Ordering::Relaxed);
        PREVIEW.stop.store(false, Ordering::Relaxed);
        PREVIEW.stalled.store(false, Ordering::Relaxed);
        PREVIEW.dropped.store(0, Ordering::Relaxed);
        PREVIEW.taken_age_us.store(0, Ordering::Relaxed);
        PREVIEW.bytes.store(0, Ordering::Relaxed);
        {
            let mut shared = lock_shared();
            shared.busy = [false; PREVIEW_MAX_BUFFERS as usize];
            shared.latest = -1;
            shared.seq = 0;
            shared.consumed = 0;
            shared.ts_us = [0; PREVIEW_MAX_BUFFERS as usize];
            shared.count = 0;
        }
        for buf in PREVIEW.buffers.iter() {
            unsafe { *buf.get() = std::ptr::null_mut() };
        }
    }

    #[test]
    fn depth_matches_c_formula() {
        let _g = test_guard();
        // channels + 1, clamped to [PREVIEW_MIN_BUFFERS, PREVIEW_MAX_BUFFERS]
        assert_eq!(preview_depth(1, 1280 * 720 * 2), 3); // 2 -> min 3
        assert_eq!(preview_depth(2, 1280 * 720 * 2), 3);
        assert_eq!(preview_depth(3, 1280 * 720 * 2), 4); // 4 -> max 4
        assert_eq!(preview_depth(4, 1280 * 720 * 2), 4); // 5 -> clamp 4
                                                         // >8 MiB frames collapse to the minimum
        assert_eq!(preview_depth(4, 9 * 1024 * 1024), 3);
        assert_eq!(preview_depth(1, 9 * 1024 * 1024), 3);
        // exactly 8 MiB does not collapse
        assert_eq!(preview_depth(4, 8 * 1024 * 1024), 4);
    }

    #[test]
    fn take_release_roundtrip() {
        let _g = test_guard();
        reset_preview();

        // Not started: take returns 0.
        let mut pixels: *mut u8 = std::ptr::null_mut();
        assert_eq!(preview_take(&mut pixels), 0);

        // Simulate a started preview with one published frame.
        PREVIEW.started.store(true, Ordering::Relaxed);
        {
            let mut shared = lock_shared();
            shared.count = 3;
            shared.busy = [false; PREVIEW_MAX_BUFFERS as usize];
            shared.ts_us[1] = now_us() - 5_000;
            shared.latest = 1;
            shared.seq = 1;
        }
        // Fake slot buffer so take returns a non-null pointer (malloc'd,
        // matching how preview_start allocates real slots).
        let fake = unsafe { libc::malloc(64) } as *mut u8;
        assert!(!fake.is_null());
        unsafe { *PREVIEW.buffers[1].get() = fake };

        let h = preview_take(&mut pixels);
        assert_eq!(h, 2); // slot 1 + 1
        assert_eq!(pixels, fake);
        // Slot is busy and latest cleared; consumed == seq.
        {
            let shared = lock_shared();
            assert!(shared.busy[1]);
            assert_eq!(shared.latest, -1);
            assert_eq!(shared.consumed, 1);
        }
        // taken_age_us ≈ 5 ms (allow scheduling slack).
        let age = preview_taken_age_us();
        assert!((5_000..1_000_000).contains(&age), "age={}", age);

        // No new frame: seq == consumed -> 0.
        assert_eq!(preview_take(&mut pixels), 0);

        preview_release(h);
        {
            let shared = lock_shared();
            assert!(!shared.busy[1]);
        }

        // Out-of-range handles are ignored (C bounds check).
        preview_release(0);
        preview_release(-1);
        preview_release(PREVIEW_MAX_BUFFERS as i32 + 1);

        // Cleanup.
        PREVIEW.started.store(false, Ordering::Relaxed);
        unsafe {
            libc::free(fake as *mut libc::c_void);
            *PREVIEW.buffers[1].get() = std::ptr::null_mut();
        }
        reset_preview();
    }

    #[test]
    fn take_skips_when_latest_negative() {
        let _g = test_guard();
        reset_preview();
        PREVIEW.started.store(true, Ordering::Relaxed);
        {
            let mut shared = lock_shared();
            shared.count = 3;
            shared.latest = -1;
            shared.seq = 5;
            shared.consumed = 0;
        }
        let mut pixels: *mut u8 = std::ptr::null_mut();
        assert_eq!(preview_take(&mut pixels), 0);
        PREVIEW.started.store(false, Ordering::Relaxed);
        reset_preview();
    }
}
