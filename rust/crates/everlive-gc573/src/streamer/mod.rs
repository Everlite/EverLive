//! Streamer complex — port of `gc573_user_streamer.c` and its satellite
//! modules (`gc573_streamer_*.c`, `everlive_vk_pacer.c`), which share ~70
//! file-scope globals declared in `gc573_streamer_internal.h`.
//!
//! Module map (C file -> Rust module):
//! - `gc573_streamer_internal.h` constants/enums/helpers/globals -> this file
//! - `gc573_streamer_capture.c` preview ring -> `preview` (rest of capture
//!   lands here as it is ported)
//! - `gc573_streamer_output.c` -> `output`
//! - `gc573_streamer_led.c` -> `led` (pending)
//! - `gc573_streamer_audio.c` -> `stream_audio` (pending)
//! - `gc573_streamer_osd.c` -> `osd` (pending)
//! - `gc573_streamer_sdl.c` -> `sdl` (pending)
//! - `gc573_streamer_framegen.c` -> `framegen` (pending)
//! - `everlive_vk_pacer.c` -> `pacer` (pending)
//! - `gc573_streamer_ipc.c` -> `ipc` (pending)
//! - `gc573_user_streamer.c` main loop -> `run` (pending)
//!
//! Global-state mapping: C file-scope globals become statics here. Plain
//! C bools/ints that are only ever read/written under a mutex or before
//! threads start are still modeled as atomics — strictly stronger than C,
//! behavior-identical for every actual access pattern. Globals that C
//! protects with a named mutex (`g_v4l2_lock`, `g_framegen_lock`) live
//! *inside* the corresponding Rust `Mutex`, so the lock and the data can
//! never get out of sync.

pub mod capture;
pub mod framegen;
pub mod ipc;
pub mod led;
pub mod osd;
/// Re-export shim: the module moved to the `everlive-osd` crate
/// (shared with the HWS engine); paths stay source-compatible.
pub mod osd_render {
    pub use everlive_osd::osd_render::*;
}
pub mod output;
pub mod preview;
pub mod run;
pub mod sdl;
pub mod sdl_ffi {
    pub use everlive_osd::sdl_ffi::*;
}
pub mod stream_audio;
pub mod ttf_ffi {
    pub use everlive_osd::ttf_ffi::*;
}
pub mod x11_ffi {
    pub use everlive_osd::x11_ffi::*;
}

use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, AtomicU64, AtomicU8, Ordering};
use std::sync::Mutex;

use everlive_core::framegen::{FgConfig, Framegen, EVERLIVE_FG_OFF};

pub const EVERLIVE_WINDOW_TITLE: &str = "EverLive";
pub const EVERLIVE_WM_CLASS: &str = "EverLive";
pub const EVERLIVE_APP_NAME: &str = "EverLive";

pub const DEFAULT_WINDOW_WIDTH: u32 = 1280;
pub const DEFAULT_WINDOW_HEIGHT: u32 = 720;
pub const DEFAULT_V4L2_DEVICE: &str = "/dev/video10";

pub const VIDEO_RING_720P: u32 = 8;
pub const VIDEO_RING_1080P: u32 = 7;
pub const VIDEO_RING_1440P: u32 = 6;
pub const VIDEO_RING_4K: u32 = 3;
pub const VIDEO_RING_MIN: u32 = 3;
pub const PREVIEW_MIN_BUFFERS: u32 = 3;
pub const PREVIEW_MAX_BUFFERS: u32 = 4;

pub const STATUS_POLL_STREAM_MS: u64 = 50;
pub const STATUS_POLL_WAIT_MS: u64 = 200;
pub const STATUS_SERVICE_MS: u64 = 250;
pub const VIDEO_STOP_HOT_MS: u64 = 150;
pub const MEMLOCK_RESERVE_BYTES: u64 = 512 * 1024;
pub const SIGNAL_CHANGE_HITS: u32 = 2;

pub const AUDIO_IT6805_POLL_MS: u64 = 100;
pub const AUDIO_DMA_POLL_MS: u64 = 5;
pub const AUDIO_QUEUE_LIMIT_MS: u64 = 200;
pub const AUDIO_CUSHION_MS: u64 = 60;
pub const AUDIO_LOST_STOP_MS: u64 = 1000;
pub const AUDIO_FORMAT_WAIT_MS: u64 = 3000;
pub const AUDIO_RETRY_MS: u64 = 2000;
pub const AUDIO_SCRATCH_BYTES: usize = 32768;
pub const AUDIO_GAIN_MAX: f32 = 1.5;
pub const AUDIO_BITSTREAM_BYTES: usize = 16384;
pub const AUDIO_LPCM_CONFIRM_BLOCKS: u32 = 40;
pub const AUDIO_LPCM_START_BLOCKS: u32 = 4;

pub const V4L2_READER_POLL_MS: u64 = 500;
pub const V4L2_SINK_KEEPALIVE_MS: u64 = 250;

pub const HANDOFF_RELEASE_TIMEOUT_MS: u64 = 15000;
pub const HANDOFF_RESUME_GRACE_MS: u64 = 2000;
pub const HANDOFF_RESUME_ENV: &str = "EVERLIVE_HANDOFF_RESUME";

pub const STANDBY_INTERVAL_MS: u64 = 33;
pub const SINK_STARTUP_GRACE_MS: u64 = 600;

/// Port of `enum audio_channel_mode`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(i32)]
pub enum AudioChannelMode {
    Auto = 0,
    Stereo = 1,
    Five1 = 2,
    Seven1 = 3,
}

/// Port of `enum present_driver`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(i32)]
pub enum PresentDriver {
    OpenGl = 0,
    Vulkan = 1,
}

/// Port of `enum stream_led_mode`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(i32)]
pub enum StreamLedMode {
    Static = 0,
    Wave = 1,
    Rainbow = 2,
}

/// Port of `enum stream_aspect`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(i32)]
pub enum StreamAspect {
    Auto = 0,
    Sixteen9 = 1,
    Four3 = 2,
    Stretch = 3,
    // COUNT = 4
}

pub const STREAM_ASPECT_COUNT: i32 = 4;

/// `enum stream_aspect` from the shared i32 atomic; unknown values map to
/// `Auto`, which is also C's `default:` case in `aspect_name`/`aspect_ratio`.
pub fn aspect_from_i32(v: i32) -> StreamAspect {
    match v {
        1 => StreamAspect::Sixteen9,
        2 => StreamAspect::Four3,
        3 => StreamAspect::Stretch,
        _ => StreamAspect::Auto,
    }
}

/// Port of `enum stream_scale`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(i32)]
pub enum StreamScale {
    Fit = 0,
    Integer = 1,
    // COUNT = 2
}

pub const STREAM_SCALE_COUNT: i32 = 2;

/// Port of `enum osd_position`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(i32)]
pub enum OsdPosition {
    Top = 0,
    Bottom = 1,
    // COUNT = 2
}

pub const OSD_POS_COUNT: i32 = 2;

/// Port of `enum osd_mode`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(i32)]
pub enum OsdMode {
    Auto = 0,
    Compact = 1,
    Card = 2,
}

/// Port of `enum audio_bitstream_kind`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(i32)]
pub enum AudioBitstreamKind {
    None = 0,
    Ac3 = 1,
    Dts = 2,
    Other = 3,
}

/// Port of `enum everlive_osd_action` (tools/libeverlive-core/osd/everlive_osd.h).
pub mod osd_action {
    pub const NONE: i32 = 0;
    pub const CARD: i32 = 1;
    pub const INPUT_1: i32 = 2;
    pub const INPUT_2: i32 = 3;
    pub const ASPECT: i32 = 4;
    pub const SCALE: i32 = 5;
    pub const PIP: i32 = 6;
    pub const VOLUME: i32 = 7;
    pub const MUTE: i32 = 8;
    pub const FULLSCREEN: i32 = 9;
    pub const RECORD: i32 = 10;
    pub const STATS: i32 = 11;
    pub const HIDE: i32 = 12;
    pub const STATS_CLOSE: i32 = 13;
    pub const INFO: i32 = 14;
    pub const COUNT: i32 = 15;
}

/// Port of `struct signal_watch` (plain data, owned by the main loop).
#[derive(Clone, Copy, Debug, Default)]
pub struct SignalWatch {
    pub active: bool,
    pub rate_valid: bool,
    pub timing_diff: bool,
    pub interlaced: bool,
    pub width: u32,
    pub height: u32,
    pub frame_rate_hz: u32,
    pub frame_rate_x100: u32,
    pub colorspace: u8,
    pub hits: u32,
}

/* Inline time and bit-cast helpers (gc573_streamer_internal.h) */

/// `now_us()` — CLOCK_MONOTONIC in microseconds.
pub fn now_us() -> u64 {
    let mut ts = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: `ts` is a valid out-pointer; clock_gettime cannot fail for
    // CLOCK_MONOTONIC on Linux.
    unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut ts) };
    (ts.tv_sec as u64) * 1_000_000 + (ts.tv_nsec as u64) / 1000
}

/// `now_ms()`.
pub fn now_ms() -> u64 {
    now_us() / 1000
}

/// `timespec_delta_ns()` — 0 when `b` is not strictly after `a`.
/// (C casts to int64_t; on this LP64 target `tv_sec`/`tv_nsec` are already
/// i64, so the casts are no-ops and omitted.)
pub fn timespec_delta_ns(a: &libc::timespec, b: &libc::timespec) -> u64 {
    let sec = b.tv_sec - a.tv_sec;
    let nsec = b.tv_nsec - a.tv_nsec;
    if sec < 0 || (sec == 0 && nsec <= 0) {
        return 0;
    }
    (sec as u64) * 1_000_000_000 + (nsec as u64)
}

/// `float_from_bits()`.
pub fn float_from_bits(bits: u32) -> f32 {
    f32::from_bits(bits)
}

/// `float_to_bits()`.
pub fn float_to_bits(value: f32) -> u32 {
    value.to_bits()
}

/* Shared globals (defined in gc573_user_streamer.c unless noted) */

/// `g_running` (volatile sig_atomic_t).
pub static RUNNING: AtomicI32 = AtomicI32::new(1);
/// `g_trace_mode`.
pub static TRACE_MODE: AtomicBool = AtomicBool::new(false);
/// `g_trace_requested`.
pub static TRACE_REQUESTED: AtomicBool = AtomicBool::new(false);
/// `g_headless`.
pub static HEADLESS: AtomicBool = AtomicBool::new(false);
/// `g_mode_request`.
pub static MODE_REQUEST: AtomicI32 = AtomicI32::new(0);

/// `g_present_driver`.
pub static PRESENT_DRIVER: AtomicI32 = AtomicI32::new(PresentDriver::OpenGl as i32);
/// `g_fg_fallback`.
pub static FG_FALLBACK: AtomicBool = AtomicBool::new(false);
/// `g_present_rebuild`.
pub static PRESENT_REBUILD: AtomicBool = AtomicBool::new(false);

/// `g_preview_needed` / `g_preview_keepalive` / `g_v4l2_sink_idle` / `g_fg_feed`
/// (C: plain ints accessed with __atomic builtins).
pub static PREVIEW_NEEDED: AtomicI32 = AtomicI32::new(0);
pub static PREVIEW_KEEPALIVE: AtomicI32 = AtomicI32::new(0);
pub static V4L2_SINK_IDLE: AtomicI32 = AtomicI32::new(0);
pub static FG_FEED: AtomicI32 = AtomicI32::new(0);

/// `g_led_r` / `g_led_g` / `g_led_b` (C defaults: cyan #00ccff).
pub static LED_R: AtomicU8 = AtomicU8::new(0x00);
pub static LED_G: AtomicU8 = AtomicU8::new(0xcc);
pub static LED_B: AtomicU8 = AtomicU8::new(0xff);
/// `g_led_mode_raw` (C: int, read via __atomic in the `g_led_mode` macro).
pub static LED_MODE_RAW: AtomicI32 = AtomicI32::new(StreamLedMode::Static as i32);
/// `g_led_packed` (C default: 0x0000ccff, cyan).
pub static LED_PACKED: AtomicU32 = AtomicU32::new(0x0000ccff);

/// `g_bitstream_enabled`.
pub static BITSTREAM_ENABLED: AtomicBool = AtomicBool::new(false);
/// `g_scale_mode` / `g_scale_applied`.
pub static SCALE_MODE: AtomicI32 = AtomicI32::new(StreamScale::Fit as i32);
pub static SCALE_APPLIED: AtomicI32 = AtomicI32::new(STREAM_SCALE_COUNT);
/// `g_fullscreen` / `g_vsync` / `g_osd_enabled`.
pub static FULLSCREEN: AtomicBool = AtomicBool::new(false);
pub static VSYNC: AtomicBool = AtomicBool::new(false);
pub static OSD_ENABLED: AtomicBool = AtomicBool::new(true);
/// `g_aspect`.
pub static ASPECT: AtomicI32 = AtomicI32::new(StreamAspect::Auto as i32);
/// `g_hdr_enabled` (C default: true).
pub static HDR_ENABLED: AtomicBool = AtomicBool::new(true);
/// `g_hdr_exposure_ev` (C: float, zero-initialized = 0.0 EV; stored as
/// bits for atomic access. f32::to_bits is not const before Rust 1.83,
/// and the workspace MSRV is 1.75, hence the literal.)
pub static HDR_EXPOSURE_BITS: AtomicU32 = AtomicU32::new(0);
/// `g_hdr_announced` (enum gc573_hdr_type).
pub static HDR_ANNOUNCED: AtomicI32 = AtomicI32::new(0);
/// `g_osd_pos` / `g_osd_mode`.
pub static OSD_POS: AtomicI32 = AtomicI32::new(OsdPosition::Top as i32);
pub static OSD_MODE: AtomicI32 = AtomicI32::new(OsdMode::Auto as i32);
/// `g_recording_flag`.
pub static RECORDING_FLAG: AtomicI32 = AtomicI32::new(0);
/// `g_hover_action` / `g_stats_hover_action` (enum everlive_osd_action).
pub static HOVER_ACTION: AtomicI32 = AtomicI32::new(osd_action::NONE);
pub static STATS_HOVER_ACTION: AtomicI32 = AtomicI32::new(osd_action::NONE);

/// `g_handoff_takeback` (volatile sig_atomic_t).
pub static HANDOFF_TAKEBACK: AtomicI32 = AtomicI32::new(0);
/// `g_handoff_lease_fd`.
pub static HANDOFF_LEASE_FD: AtomicI32 = AtomicI32::new(-1);

/// `g_audio_gain_bits` (C: uint32_t holding float bits; 0x3F80_0000 = 1.0f32,
/// see HDR_EXPOSURE_BITS for why the literal is used).
pub static AUDIO_GAIN_BITS: AtomicU32 = AtomicU32::new(0x3F80_0000);
/// `g_audio_mute_flag`.
pub static AUDIO_MUTE_FLAG: AtomicI32 = AtomicI32::new(0);
/// `g_parent_winid` (C: unsigned long).
pub static PARENT_WINID: AtomicU64 = AtomicU64::new(0);
/// `g_embed_last_w` / `g_embed_last_h`.
pub static EMBED_LAST_W: AtomicI32 = AtomicI32::new(0);
pub static EMBED_LAST_H: AtomicI32 = AtomicI32::new(0);

/// `g_loop_start_ms` (C: uint64_t).
pub static LOOP_START_MS: AtomicU64 = AtomicU64::new(0);
/// `g_ever_streamed`.
pub static EVER_STREAMED: AtomicBool = AtomicBool::new(false);

/// `g_stats_dirty` / `g_popup_open` / `g_help_overlay`.
pub static STATS_DIRTY: AtomicBool = AtomicBool::new(false);
pub static POPUP_OPEN: AtomicBool = AtomicBool::new(false);
pub static HELP_OVERLAY: AtomicBool = AtomicBool::new(false);
/// `g_has_saved_win` + saved geometry.
pub static HAS_SAVED_WIN: AtomicBool = AtomicBool::new(false);
pub static SAVED_WIN_X: AtomicI32 = AtomicI32::new(0);
pub static SAVED_WIN_Y: AtomicI32 = AtomicI32::new(0);
pub static SAVED_WIN_W: AtomicI32 = AtomicI32::new(0);
pub static SAVED_WIN_H: AtomicI32 = AtomicI32::new(0);
pub static SAVED_WIN_MAX: AtomicBool = AtomicBool::new(false);

/// `g_led_mode` macro equivalent: relaxed load of `g_led_mode_raw`.
pub fn led_mode() -> StreamLedMode {
    match LED_MODE_RAW.load(Ordering::Relaxed) {
        1 => StreamLedMode::Wave,
        2 => StreamLedMode::Rainbow,
        _ => StreamLedMode::Static,
    }
}

/// `g_hdr_exposure_ev` load/store helpers (bit-preserving, like C float).
pub fn hdr_exposure_ev() -> f32 {
    float_from_bits(HDR_EXPOSURE_BITS.load(Ordering::Relaxed))
}

pub fn set_hdr_exposure_ev(v: f32) {
    HDR_EXPOSURE_BITS.store(float_to_bits(v), Ordering::Relaxed);
}

/// `g_audio_gain` load/store helpers (C: float accessed via bits).
pub fn audio_gain() -> f32 {
    float_from_bits(AUDIO_GAIN_BITS.load(Ordering::Relaxed))
}

pub fn set_audio_gain(v: f32) {
    AUDIO_GAIN_BITS.store(float_to_bits(v), Ordering::Relaxed);
}

/* Framegen global (g_framegen + g_framegen_lock + g_fg_config) */

/// Wrapper making the boxed `Framegen` sendable across the lock boundary.
///
/// SAFETY: the `Framegen` is only ever accessed while holding
/// `FRAMEGEN_LOCK` (this mutex *is* C's `g_framegen_lock`), so all access
/// is serialized exactly like C. The dlopen'd native layer handle inside
/// `Framegen` stays valid for the process lifetime (C never dlcloses it
/// while the streamer runs either).
pub struct FramegenCell(pub std::sync::Arc<Framegen>);
unsafe impl Send for FramegenCell {}
unsafe impl Sync for FramegenCell {}

/// `g_framegen_lock` + `g_framegen`: the mutex guards the option, mirroring
/// C where every `g_framegen` dereference happens under `g_framegen_lock`.
pub static FRAMEGEN_LOCK: Mutex<Option<FramegenCell>> = Mutex::new(None);

/// `g_fg_config` (struct everlive_fg_config). C reads/writes it both under
/// `g_framegen_lock` and (for a few scalar fields) without; the Rust port
/// always takes this mutex — strictly stronger, same values. The const
/// initializer mirrors `FgConfig::default()` (C `everlive_framegen_create(NULL)`).
pub static FG_CONFIG: Mutex<FgConfig> = Mutex::new(FgConfig {
    mode: EVERLIVE_FG_OFF,
    multiplier: 2,
    native_backend: false,
    flow_scale: 1.0,
    perf_mode: false,
    low_latency: true,
});

/// Helper: run `f` with a cloned `Arc` handle to the active `Framegen` so
/// `FRAMEGEN_LOCK` is released immediately — preventing reentrant self-deadlocks
/// (e.g. `sdl_present_active_frame` -> `present_osd_update` -> `framegen_describe`)
/// and avoiding capture-thread starvation during `fg.wait()` / `SDL_RenderPresent`.
pub fn with_framegen<R>(f: impl FnOnce(Option<&Framegen>) -> R) -> R {
    let fg = {
        let guard = FRAMEGEN_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        guard.as_ref().map(|c| std::sync::Arc::clone(&c.0))
    };
    f(fg.as_deref())
}

/* V4L2 sink global (g_v4l2_lock + the single sink object) */

/// C has exactly one `struct everlive_v4l2out` in the streamer: a local in
/// `gc573_user_streamer()` that `g_standby_sink` and `g_v4l2_pump.sink`
/// alias. Every cross-thread access goes through `g_v4l2_lock`, so the
/// Rust port stores the sink *inside* the mutex that plays the role of
/// `g_v4l2_lock` — the lock and the data cannot get out of sync.
pub static V4L2_LOCK: Mutex<everlive_core::v4l2::v4l2out::V4l2Out> =
    Mutex::new(everlive_core::v4l2::v4l2out::V4l2Out::new_const());

/// Lock `g_v4l2_lock` (poison-proof, like every test mutex in this workspace).
pub fn v4l2_lock() -> std::sync::MutexGuard<'static, everlive_core::v4l2::v4l2out::V4l2Out> {
    V4L2_LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

/// `sig_handler()` (C: gc573_user_streamer.c) — async-signal-safe body:
/// only clears `g_running`.
pub fn sig_handler(_sig: i32) {
    RUNNING.store(0, Ordering::SeqCst);
}
