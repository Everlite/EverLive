// SPDX-License-Identifier: GPL-2.0-only
//! EverLive engine for the HWS UHD capture family — streamer main loop.
//!
//! Faithful port of `tools/openhws-userd/src/hws_user_streamer.c`.
//! Three threads as in C:
//! - capture thread (crate `capture`, ported separately)
//! - output thread: frame store (virtual camera) + v4l2loopback
//! - main thread: headless loop + control socket (this module)
//!
//! Port status: complete — CLI, capture/output threads, IPC command
//! application, status logging, stats publishing and the full SDL2 window
//! presenter (run_window, OSD card/popup/stats/toast rendering,
//! mouse/keyboard handling, X11 embedding) in `presenter`, mirroring the
//! `#ifdef HAVE_SDL2` blocks of the C file.
//!
//! Presenter threading: all SDL/OSD state lives in `presenter::PRESENTER`
//! (main-thread only, one mutex). Lock ordering is PRESENTER → TOAST only;
//! the main loop never holds the presenter lock across `poll_ipc()`.
//! The SDL audio device id is `AUDIO_DEV` (atomic) because the capture
//! thread reads it in `audio_packet`.

use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use everlive_core::audio_tap::{
    audio_tap_active, audio_tap_set_format, audio_tap_start, audio_tap_stop, audio_tap_write,
    AUDIO_TAP_DEFAULT,
};
use everlive_core::osd::OsdTone;
use everlive_core::v4l2::v4l2out::V4l2Out;
use everlive_core::{
    card_audio_tap_name, ipc_describe_error, ipc_is_security_error, ipc_resolve_card_socket_path,
    log_init, print_version, NoSignal, IPC_PATH_MAX, NO_SIGNAL_DEFAULT_HEIGHT,
    NO_SIGNAL_DEFAULT_WIDTH,
};

use crate::camera;
use crate::capture::{HwsAudioCb, HwsCapture, HwsCaptureCfg, HwsCaptureStatus, HwsFrameRef};
use crate::getopt::{getopt_long, Action, ArgKind, OptSpec};
use crate::ipc::{
    self, IpcCmd, Stats, HWS_IPC_CMD_ASPECT, HWS_IPC_CMD_AUDIO_CHANNELS, HWS_IPC_CMD_AUDIO_GAIN,
    HWS_IPC_CMD_AUDIO_MUTE, HWS_IPC_CMD_MODE, HWS_IPC_CMD_OSD_CARDS, HWS_IPC_CMD_OSD_ENABLE,
    HWS_IPC_CMD_OSD_MODE, HWS_IPC_CMD_OSD_POSITION, HWS_IPC_CMD_QUICKNAV_TOGGLE,
    HWS_IPC_CMD_RECORD_STATE, HWS_IPC_CMD_SCALE, HWS_IPC_CMD_TOAST, HWS_IPC_CMD_V4L2,
    HWS_IPC_MODE_HEADLESS, HWS_IPC_OSD_BOTTOM,
};
use crate::regs::{HWS_AUDIO_CHANNELS, HWS_AUDIO_PACKET_BYTES, HWS_AUDIO_RATE};

pub mod presenter;

/// C `g_audio_dev` — the SDL audio device id. Atomic because the capture
/// thread reads it in `audio_packet` while the main thread opens it in
/// `presenter::audio_open` and closes it during shutdown (after the capture
/// thread has stopped, mirroring C's teardown order).
pub static AUDIO_DEV: AtomicU32 = AtomicU32::new(0);

/// Public view of `buf_str` for the presenter submodule.
pub fn buf_str_pub(buf: &[u8]) -> &str {
    buf_str(buf)
}

/// Public view of `copy_trunc` for the presenter submodule.
pub fn copy_trunc_pub(buf: &mut [u8], src: &str) {
    copy_trunc(buf, src)
}

/// Public view of `flush_stdout` for the presenter submodule.
pub fn flush_stdout_pub() {
    flush_stdout()
}

/// Snapshot of the toast text state (C: g_toast / g_toast_until_ms /
/// g_toast_tone). Takes the TOAST lock — callers must not hold it already
/// (lock ordering: PRESENTER → TOAST).
pub fn toast_snapshot() -> (String, u64, OsdTone) {
    let t = TOAST.lock().unwrap_or_else(|e| e.into_inner());
    (buf_str(&t.msg).to_string(), t.until_ms, t.tone)
}

/// `SDL_GetError()` as a Rust string (presenter helper).
pub fn sdl_error_pub() -> String {
    // SAFETY: SDL_GetError returns a static NUL-terminated string owned by
    // SDL; sdl_error_string copies it before returning.
    unsafe { everlive_osd::sdl_ffi::sdl_error_string() }
}

/// Public view of the standby-card generator for the presenter submodule.
pub fn nosignal_pub() -> &'static NoSignal {
    nosignal()
}

pub const WINDOW_TITLE: &str = "EverLive — HWS UHD Capture";
pub const DEFAULT_WINDOW_W: u32 = 1280;
pub const DEFAULT_WINDOW_H: u32 = 720;
pub const NO_SIGNAL_PERIOD_US: u64 = 33333; // standby card at ~30 fps
pub const AUDIO_MAX_QUEUE_MS: u32 = 80; // drop playback backlog beyond this

pub const CONSUMER_PRESENT: i32 = 0;
pub const CONSUMER_OUTPUT: i32 = 1;

pub const ASPECT_AUTO: i32 = 0;
pub const ASPECT_16_9: i32 = 1;
pub const ASPECT_4_3: i32 = 2;
pub const ASPECT_STRETCH: i32 = 3;

/// C `kAspectNames`.
pub const ASPECT_NAMES: [&str; 4] = ["auto", "16:9", "4:3", "stretch"];
/// C `kOsdPosNames`.
pub const OSD_POS_NAMES: [&str; 2] = ["top", "bottom"];

/// C `EVERLIVE_OSD_VOLUME_MAX` (everlive_osd.h).
pub const OSD_VOLUME_MAX: i32 = 100;

extern "C" {
    /// C `lrint` (round to nearest, ties to even) — not exposed by the libc
    /// crate; declared here to match the C streamer's rate math exactly.
    fn lrint(x: f64) -> libc::c_long;
    /// C `lrintf`.
    fn lrintf(x: f32) -> libc::c_long;
}

/* ------------------------------------------------------------------ */
/* Globals (C file-scope statics)                                      */
/* ------------------------------------------------------------------ */

pub static QUIT: AtomicBool = AtomicBool::new(false);
pub static HEADLESS: AtomicBool = AtomicBool::new(false);
pub static FULLSCREEN: AtomicBool = AtomicBool::new(false);
pub static VSYNC: AtomicBool = AtomicBool::new(false);
pub static OSD: AtomicBool = AtomicBool::new(true);
pub static OSD_POS: AtomicI32 = AtomicI32::new(0);
pub static OSD_MODE: AtomicI32 = AtomicI32::new(crate::ipc::HWS_IPC_OSD_MODE_CARD);
pub static RECORDING: AtomicBool = AtomicBool::new(false);
pub static ASPECT: AtomicI32 = AtomicI32::new(ASPECT_AUTO);
pub static SCALE_INTEGER: AtomicBool = AtomicBool::new(false);
pub static STREAMER_MODE: AtomicBool = AtomicBool::new(false);
pub static PARENT_WINID: AtomicU64 = AtomicU64::new(0);
pub static PLAY_AUDIO: AtomicBool = AtomicBool::new(true);
pub static CAMERA: AtomicBool = AtomicBool::new(true);
/// C `static bool g_mode_switch` — leave the current main loop to switch mode.
pub static MODE_SWITCH: AtomicBool = AtomicBool::new(false);

/// C `static _Atomic float g_gain = 1.0f` (read by the capture thread).
/// 0x3F80_0000 is the IEEE-754 bit pattern of 1.0f32 (`f32::to_bits` is not
/// const on the workspace MSRV 1.75).
static GAIN_BITS: AtomicU32 = AtomicU32::new(0x3F80_0000);
/// C `static atomic_bool g_muted`.
static MUTED: AtomicBool = AtomicBool::new(false);

pub fn gain_load() -> f32 {
    f32::from_bits(GAIN_BITS.load(Ordering::SeqCst))
}

pub fn gain_store(v: f32) {
    GAIN_BITS.store(v.to_bits(), Ordering::SeqCst);
}

pub fn muted_load() -> bool {
    MUTED.load(Ordering::SeqCst)
}

pub fn muted_store(v: bool) {
    MUTED.store(v, Ordering::SeqCst);
}

/* Quicknav state (C: g_quicknav_wake_ms / g_quicknav_enabled /
 * g_quicknav_forced) lives in the SDL presenter — main-thread only. The
 * wrappers below mirror the C entry points and lock the presenter. */

/* Toast state (C: g_toast[128], g_toast_until_ms, g_toast_tone). */
struct ToastState {
    msg: [u8; 128],
    until_ms: u64,
    tone: OsdTone,
}

impl ToastState {
    const fn new() -> Self {
        ToastState {
            msg: [0; 128],
            until_ms: 0,
            tone: OsdTone::Neutral,
        }
    }
}

static TOAST: Mutex<ToastState> = Mutex::new(ToastState::new());

/* V4L2 output state (C: g_v4l2_lock, g_v4l2_path[64], g_v4l2_enabled,
 * g_v4l2_dirty, g_v4l2). One mutex covers all of it — see the module docs
 * for why (C races on g_v4l2 fields between the output and main threads). */
struct V4l2State {
    out: V4l2Out,
    path: [u8; 64],
    enabled: bool,
    dirty: bool,
}

impl V4l2State {
    const fn new() -> Self {
        V4l2State {
            out: V4l2Out::new_const(),
            path: [0; 64],
            enabled: false,
            dirty: false,
        }
    }
}

static V4L2: Mutex<V4l2State> = Mutex::new(V4l2State::new());

/* Standby card generator (C: static struct everlive_no_signal g_nosignal). */
static NOSIGNAL: OnceLock<NoSignal> = OnceLock::new();

fn nosignal() -> &'static NoSignal {
    NOSIGNAL.get_or_init(NoSignal::new)
}

/* ------------------------------------------------------------------ */
/* Small helpers                                                       */
/* ------------------------------------------------------------------ */

pub fn now_us() -> u64 {
    let mut ts = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: ts is a valid, aligned timespec; CLOCK_MONOTONIC cannot fail
    // with a valid pointer.
    unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut ts) };
    (ts.tv_sec as u64) * 1_000_000 + (ts.tv_nsec as u64) / 1_000
}

pub fn now_ms() -> u64 {
    now_us() / 1000
}

/// C-string view of a NUL-terminated buffer.
fn buf_str(buf: &[u8]) -> &str {
    let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
    std::str::from_utf8(&buf[..end]).unwrap_or("")
}

/// snprintf("%s", src) into a fixed buffer: truncate to `buf.len() - 1`.
fn copy_trunc(buf: &mut [u8], src: &str) {
    let n = src.len().min(buf.len() - 1);
    buf[..n].copy_from_slice(&src.as_bytes()[..n]);
    buf[n] = 0;
}

/// `strerror(err)` as an owned String.
fn strerror(err: i32) -> String {
    // SAFETY: strerror returns a valid NUL-terminated static string for
    // any errnum (POSIX guarantees non-NULL).
    unsafe {
        let p = libc::strerror(err);
        if p.is_null() {
            return format!("unknown error {err}");
        }
        std::ffi::CStr::from_ptr(p).to_string_lossy().into_owned()
    }
}

/// C `strtoul(s, NULL, 0)` (base 0: decimal, 0x hex, 0 octal).
fn c_strtoul0(s: &str) -> u64 {
    let c = std::ffi::CString::new(s).unwrap_or_default();
    // SAFETY: c is a valid NUL-terminated string; NULL endptr is allowed.
    unsafe { libc::strtoul(c.as_ptr(), std::ptr::null_mut(), 0) as u64 }
}

/// C `strtof(s, NULL)`.
fn c_strtof(s: &str) -> f32 {
    let c = std::ffi::CString::new(s).unwrap_or_default();
    // SAFETY: c is a valid NUL-terminated string; NULL endptr is allowed.
    unsafe { libc::strtof(c.as_ptr(), std::ptr::null_mut()) }
}

/// C `lrint(x)` as u32 (rate math in log_status / publish_stats).
fn lrint_u32(x: f64) -> u32 {
    // SAFETY: lrint is a pure libm call.
    unsafe { lrint(x) as u32 }
}

/// C `lrintf(x)` as i32 (volume percent).
#[allow(dead_code)]
fn lrintf_i32(x: f32) -> i32 {
    // SAFETY: lrintf is a pure libm call.
    unsafe { lrintf(x) as i32 }
}

/* ------------------------------------------------------------------ */
/* Quicknav (C: quicknav_wake/force/hide/is_active/tick)               */
/* ------------------------------------------------------------------ */

pub fn quicknav_wake() {
    presenter::quicknav_wake();
}

pub fn quicknav_force() {
    presenter::quicknav_force();
}

pub fn quicknav_hide() {
    presenter::quicknav_hide();
}

pub fn quicknav_is_active() -> bool {
    presenter::quicknav_is_active()
}

pub fn quicknav_tick() {
    presenter::with(|p| p.quicknav_tick_pub());
}

/// C `hws_card_invalidate` — clears the OSD card cache key in the presenter.
pub fn card_invalidate() {
    presenter::card_invalidate();
}

/* ------------------------------------------------------------------ */
/* Toast (C: toast_tone / toast)                                       */
/* ------------------------------------------------------------------ */

pub fn toast_tone(msg: &str, tone: OsdTone) {
    {
        let mut t = TOAST.lock().unwrap_or_else(|e| e.into_inner());
        copy_trunc(&mut t.msg, msg);
        t.tone = tone;
        t.until_ms = now_ms() + 2500;
    }
    // C: printf("[HWS-USER] %s\n", msg) — stdout, like every status line.
    println!("[HWS-USER] {}", msg);
}

pub fn toast(msg: &str) {
    toast_tone(msg, OsdTone::Neutral);
}

/* ------------------------------------------------------------------ */
/* Audio (capture thread callback)                                     */
/* ------------------------------------------------------------------ */

/// C `audio_packet`: apply gain/mute, mirror into the audio tap.
///
/// # Safety
/// `pcm` must be valid for `bytes` bytes (the capture thread passes a
/// pointer into the card's audio ring; the C protocol guarantees the packet
/// stays valid for the duration of the callback).
pub unsafe fn audio_packet(pcm: *const i16, bytes: usize) {
    let mut buf = [0i16; (HWS_AUDIO_PACKET_BYTES / 2) as usize];
    let mut n = bytes / 2;
    let gain = gain_load();

    if n > buf.len() {
        n = buf.len();
    }
    if muted_load() {
        // buf is already zeroed (C: memset(buf, 0, n * 2)).
    } else if gain == 1.0 {
        // SAFETY: pcm is valid for n samples per the callback contract.
        unsafe { std::ptr::copy_nonoverlapping(pcm, buf.as_mut_ptr(), n) };
    } else {
        // SAFETY: pcm is valid for n samples per the callback contract.
        let src = unsafe { std::slice::from_raw_parts(pcm, n) };
        for i in 0..n {
            let v = src[i] as f32 * gain;
            // C: v > 32767.f ? 32767 : v < -32768.f ? -32768 : (int16_t)v.
            // NaN fails both comparisons; the C cast is UB there but x86
            // cvttss2si yields 0 after truncation, which is exactly what
            // Rust's saturating `as` cast produces for NaN.
            buf[i] = if v > 32767.0 {
                32767
            } else if v < -32768.0 {
                -32768
            } else {
                v as i16
            };
        }
    }
    if audio_tap_active() {
        // SAFETY: buf is valid for n * 2 bytes.
        let raw = unsafe { std::slice::from_raw_parts(buf.as_ptr() as *const u8, n * 2) };
        audio_tap_write(raw, 16);
    }
    // C (HAVE_SDL2): queue into the SDL audio device, dropping the playback
    // backlog beyond AUDIO_MAX_QUEUE_MS first.
    let dev = AUDIO_DEV.load(Ordering::SeqCst);
    if dev != 0 {
        let max = HWS_AUDIO_RATE * 4 * AUDIO_MAX_QUEUE_MS / 1000;
        // SAFETY: dev is a live SDL audio device — opened on the main thread
        // in presenter::audio_open and closed only during shutdown, after
        // the capture thread (this caller) has been joined. buf is valid for
        // n * 2 bytes.
        unsafe {
            if everlive_osd::sdl_ffi::SDL_GetQueuedAudioSize(dev) > max {
                everlive_osd::sdl_ffi::SDL_ClearQueuedAudio(dev);
            }
            everlive_osd::sdl_ffi::SDL_QueueAudio(
                dev,
                buf.as_ptr() as *const std::ffi::c_void,
                (n * 2) as u32,
            );
        }
    }
}

/// The capture-config callback (C: `ccfg.audio_cb = audio_packet`).
pub fn audio_cb() -> HwsAudioCb {
    Arc::new(|pcm, bytes| {
        // SAFETY: the capture thread upholds the packet-lifetime contract.
        unsafe { audio_packet(pcm, bytes) }
    })
}

/* ------------------------------------------------------------------ */
/* Output thread: frame store + v4l2loopback                           */
/* ------------------------------------------------------------------ */

/// C `output_apply_v4l2_config`. Runs on the output thread.
fn output_apply_v4l2_config() {
    let mut v = V4L2.lock().unwrap_or_else(|e| e.into_inner());
    if !v.dirty {
        return;
    }
    v.dirty = false;
    let enabled = v.enabled;
    let path = buf_str(&v.path).to_string();
    // C drops g_v4l2_lock before close/open; the port keeps the single
    // mutex held (see module docs) — no other thread needs it meanwhile.
    v.out.close();
    if enabled && !path.is_empty() {
        v.out.open(&path);
    }
}

/// C `output_publish`: virtual camera + v4l2loopback.
fn output_publish(frame: &[u8], w: u32, h: u32, no_signal: bool) {
    if camera::camera_active() {
        camera::camera_publish(frame, w, h, no_signal);
    }
    let mut v = V4L2.lock().unwrap_or_else(|e| e.into_inner());
    if v.out.fd >= 0 {
        // SAFETY: frame is valid for frame.len() bytes (caller contract;
        // the capture hold protocol keeps the DMA slot alive until release).
        unsafe { v.out.write(frame.as_ptr(), frame.len(), w, h) };
    }
}

/// C `output_thread`.
pub fn output_thread(cap: Arc<HwsCapture>) {
    let mut last_seq: u64 = 0;
    let mut last_standby: u64 = 0;

    while !QUIT.load(Ordering::SeqCst) {
        let mut f = HwsFrameRef::default();

        output_apply_v4l2_config();
        if cap.acquire(CONSUMER_OUTPUT, last_seq, 40, &mut f) == 0 {
            last_seq = f.seq;
            // SAFETY: f.data points into the DMA arena and the slot is held
            // for CONSUMER_OUTPUT until release (C protocol).
            let frame = unsafe { std::slice::from_raw_parts(f.data, f.bytes) };
            output_publish(frame, f.width, f.height, false);
            cap.release(CONSUMER_OUTPUT);
            continue;
        }
        // No live frame: keep consumers fed with the standby card.
        if now_us().wrapping_sub(last_standby) >= NO_SIGNAL_PERIOD_US {
            let mut st = HwsCaptureStatus::default();
            cap.get_status(&mut st);
            if st.signal {
                continue;
            }
            last_standby = now_us();
            if nosignal()
                .ensure(NO_SIGNAL_DEFAULT_WIDTH, NO_SIGNAL_DEFAULT_HEIGHT)
                .is_err()
            {
                continue;
            }
            let w = nosignal().width();
            let h = nosignal().height();
            // C: pix = everlive_no_signal_frame(...); if (pix) publish.
            let _ = nosignal().with_frame(|pix| output_publish(pix, w, h, true));
        }
    }
    cap.release(CONSUMER_OUTPUT);
}

/* ------------------------------------------------------------------ */
/* Control socket command application                                  */
/* ------------------------------------------------------------------ */

/// C `apply_cmd`.
pub fn apply_cmd(cmd: &IpcCmd) {
    match cmd.kind {
        HWS_IPC_CMD_AUDIO_GAIN => {
            let max_gain = OSD_VOLUME_MAX as f32 / 100.0;
            // C: plain comparisons — NaN passes through unchanged.
            let g = if cmd.f < 0.0 {
                0.0
            } else if cmd.f > max_gain {
                max_gain
            } else {
                cmd.f
            };
            gain_store(g);
            if cmd.f > 0.0 {
                muted_store(false);
            }
            card_invalidate();
        }
        HWS_IPC_CMD_AUDIO_MUTE => {
            muted_store(cmd.a != 0);
            card_invalidate();
        }
        HWS_IPC_CMD_AUDIO_CHANNELS => {
            // stereo is the only layout
        }
        HWS_IPC_CMD_OSD_ENABLE => {
            OSD.store(cmd.a != 0, Ordering::SeqCst);
            card_invalidate();
        }
        HWS_IPC_CMD_OSD_POSITION => {
            OSD_POS.store(cmd.a & 1, Ordering::SeqCst);
            card_invalidate();
        }
        HWS_IPC_CMD_OSD_CARDS => {
            // C: the entire case body is inside #ifdef HAVE_SDL2 (parses the
            // cards spec into the presenter state).
            presenter::apply_osd_cards();
        }
        HWS_IPC_CMD_RECORD_STATE => {
            RECORDING.store(cmd.a != 0, Ordering::SeqCst);
            card_invalidate();
        }
        HWS_IPC_CMD_OSD_MODE => {
            OSD_MODE.store(cmd.a & 3, Ordering::SeqCst);
            card_invalidate();
        }
        HWS_IPC_CMD_QUICKNAV_TOGGLE => {
            if quicknav_is_active() {
                quicknav_hide();
                toast("Quick Nav: Off");
            } else {
                quicknav_force();
                toast("Quick Nav: On");
            }
        }
        HWS_IPC_CMD_ASPECT => {
            ASPECT.store(cmd.a & 3, Ordering::SeqCst);
        }
        HWS_IPC_CMD_SCALE => {
            SCALE_INTEGER.store(cmd.a != 0, Ordering::SeqCst);
        }
        HWS_IPC_CMD_MODE => {
            let headless = cmd.a == HWS_IPC_MODE_HEADLESS;
            if cmd.path[0] != 0 {
                PARENT_WINID.store(c_strtoul0(buf_str(&cmd.path)), Ordering::SeqCst);
            }
            if headless != HEADLESS.load(Ordering::SeqCst) || cmd.path[0] != 0 {
                HEADLESS.store(headless, Ordering::SeqCst);
                MODE_SWITCH.store(true, Ordering::SeqCst);
            }
        }
        HWS_IPC_CMD_V4L2 => {
            let enabled = {
                let mut v = V4L2.lock().unwrap_or_else(|e| e.into_inner());
                v.enabled = cmd.a != 0;
                if cmd.path[0] != 0 {
                    copy_trunc(&mut v.path, buf_str(&cmd.path));
                } else if v.path[0] == 0 {
                    copy_trunc(&mut v.path, "/dev/video10");
                }
                v.dirty = true;
                v.enabled
            };
            toast(if enabled {
                "Virtual camera on"
            } else {
                "Virtual camera off"
            });
        }
        HWS_IPC_CMD_TOAST => {
            toast(buf_str(&cmd.path));
        }
        _ => {}
    }
}

/// C `poll_ipc`.
pub fn poll_ipc() {
    let mut cmd = IpcCmd::default();
    while ipc::ipc_poll_cmd(&mut cmd) {
        apply_cmd(&cmd);
    }
}

/* ------------------------------------------------------------------ */
/* Status logging (C: log_status)                                      */
/* ------------------------------------------------------------------ */

struct LogState {
    was_live: bool,
    announced_wait: bool,
    live_w: u32,
    live_h: u32,
    last_audio_packets: u64,
    first_us: u64,
}

impl LogState {
    const fn new() -> Self {
        LogState {
            was_live: false,
            announced_wait: false,
            live_w: 0,
            live_h: 0,
            last_audio_packets: 0,
            first_us: 0,
        }
    }
}

static LOG_STATE: Mutex<LogState> = Mutex::new(LogState::new());

/// C `log_status` — the [VIDEO]/[STREAM]/[AUDIO] lines the Console Hub
/// follows in the engine log. Called once per second.
pub fn log_status(cap: &HwsCapture) {
    let mut ls = LOG_STATE.lock().unwrap_or_else(|e| e.into_inner());
    if ls.first_us == 0 {
        ls.first_us = now_us();
    }
    let mut cs = HwsCaptureStatus::default();
    cap.get_status(&mut cs);
    if !cs.signal {
        // Capture needs a moment to deliver the first frame after start.
        if !ls.was_live && !ls.announced_wait && now_us() - ls.first_us < 2_000_000 {
            return;
        }
        if ls.was_live {
            println!("[HWS-USER] HDMI signal lost");
        } else if !ls.announced_wait {
            let suffix = if cs.present && cs.interlaced {
                " (interlaced input is not supported)"
            } else if cs.hdcp {
                " (HDCP: the card withholds video)"
            } else {
                ""
            };
            println!("[HWS-USER] Waiting for HDMI signal{}", suffix);
        }
        ls.announced_wait = true;
        ls.was_live = false;
        flush_stdout();
        return;
    }
    if !ls.was_live || cs.width != ls.live_w || cs.height != ls.live_h {
        println!(
            "[VIDEO] Capturing {}x{}p @ {}.00 Hz (HWS UHD, YCbCr 4:2:2, pclk 0 kHz) -> YUYV zero-copy",
            cs.width, cs.height, cs.input_fps
        );
        ls.was_live = true;
        ls.announced_wait = false;
        ls.live_w = cs.width;
        ls.live_h = cs.height;
    }
    if cs.fps > 0.5 {
        // Report the card's rate register unless the measurement shows a
        // fractional mode (59.94 etc.); per-second jitter is not news.
        let hz = if cs.input_fps != 0 && (cs.fps - cs.input_fps as f64).abs() < 0.05 {
            cs.input_fps as f64
        } else {
            cs.fps
        };
        let hz100 = lrint_u32(hz * 100.0);
        println!(
            "[STREAM] {}x{}p @ {}.{:02} Hz -> {}x{} | FPS: {:.1} | Frames: {} | preview drops: {}",
            cs.width,
            cs.height,
            hz100 / 100,
            hz100 % 100,
            cs.width,
            cs.height,
            cs.fps,
            cs.frames,
            cs.dropped
        );
    }
    if cs.audio_packets != ls.last_audio_packets {
        println!(
            "[AUDIO] {} Hz {} ch 16-bit",
            HWS_AUDIO_RATE, HWS_AUDIO_CHANNELS
        );
    }
    ls.last_audio_packets = cs.audio_packets;
    flush_stdout();
}

/// C `fflush(stdout)`.
fn flush_stdout() {
    use std::io::Write;
    let _ = std::io::stdout().flush();
}

/* ------------------------------------------------------------------ */
/* Stats publishing (C: publish_stats)                                 */
/* ------------------------------------------------------------------ */

/// C `publish_stats` (win_w/win_h are unused by the HWS engine).
///
/// The sequential field assignments mirror C's `memset(&st, 0, ...)` followed
/// by per-field fills; a single struct literal would obscure the mapping, so
/// the lint is allowed here.
#[allow(clippy::field_reassign_with_default)]
pub fn publish_stats(cap: &HwsCapture) {
    let mut cs = HwsCaptureStatus::default();
    cap.get_status(&mut cs);

    let mut st = Stats::default();
    st.timestamp_ms = now_ms();
    st.headless = HEADLESS.load(Ordering::SeqCst);
    st.streaming = cs.signal;
    st.signal_locked = cs.signal;
    st.width = cs.width;
    st.height = cs.height;
    st.interlaced = cs.interlaced;
    st.rate_x100 = if cs.signal && cs.fps > 0.0 {
        lrint_u32(cs.fps * 100.0)
    } else {
        cs.input_fps.wrapping_mul(100)
    };
    st.output_width = if cs.signal { cs.width } else { 0 };
    st.output_height = if cs.signal { cs.height } else { 0 };
    st.fps = cs.fps;
    st.frames = cs.frames;
    st.preview_dropped = cs.dropped;
    st.ring_buffers = cs.nslots;
    st.ring_channels = 4; // quarters per frame
    let audio_state = if muted_load() {
        "muted"
    } else if cs.audio_packets != 0 {
        "lpcm"
    } else {
        "none"
    };
    copy_trunc(&mut st.audio_state, audio_state);
    copy_trunc(&mut st.audio_label, "L-PCM 48kHz stereo");
    st.audio_rate = HWS_AUDIO_RATE;
    st.audio_channels = HWS_AUDIO_CHANNELS;
    st.audio_out_channels = HWS_AUDIO_CHANNELS;
    copy_trunc(&mut st.audio_layout, "stereo");
    st.audio_bits = 16;
    st.audio_gain = gain_load();
    st.audio_muted = muted_load();
    {
        let v = V4L2.lock().unwrap_or_else(|e| e.into_inner());
        // C reads g_v4l2 fields unlocked here (race); the port holds the
        // mutex (see module docs).
        let path = if v.enabled { buf_str(&v.path) } else { "" };
        copy_trunc(&mut st.v4l2_path, path);
        st.v4l2_configured = v.out.configured;
        st.v4l2_width = v.out.width;
        st.v4l2_height = v.out.height;
        st.v4l2_frames = v.out.frames;
        st.v4l2_dropped = v.out.dropped;
    }
    st.osd_enabled = OSD.load(Ordering::SeqCst);
    copy_trunc(
        &mut st.osd_position,
        OSD_POS_NAMES[(OSD_POS.load(Ordering::SeqCst) & 1) as usize],
    );
    copy_trunc(
        &mut st.aspect,
        ASPECT_NAMES[(ASPECT.load(Ordering::SeqCst) & 3) as usize],
    );
    copy_trunc(
        &mut st.scale,
        if SCALE_INTEGER.load(Ordering::SeqCst) {
            "integer"
        } else {
            "fit"
        },
    );
    st.vsync = VSYNC.load(Ordering::SeqCst);
    st.fullscreen = FULLSCREEN.load(Ordering::SeqCst);
    copy_trunc(&mut st.framegen_mode, "off");
    st.framegen_multiplier = 2;
    st.framegen_flow_scale = 1.0;
    ipc::ipc_publish_stats(&st);
}

/* ------------------------------------------------------------------ */
/* Headless loop (C: run_headless)                                     */
/* ------------------------------------------------------------------ */

/// C `run_headless`.
pub fn run_headless(cap: &HwsCapture) {
    let mut last_stats: u64 = 0;

    {
        let v = V4L2.lock().unwrap_or_else(|e| e.into_inner());
        if v.enabled {
            println!("[HWS-USER] headless: frame store + {}", buf_str(&v.path));
        } else {
            println!("[HWS-USER] headless: frame store");
        }
    }
    flush_stdout();
    MODE_SWITCH.store(false, Ordering::SeqCst);
    while !QUIT.load(Ordering::SeqCst) && !MODE_SWITCH.load(Ordering::SeqCst) {
        poll_ipc();
        if now_ms().wrapping_sub(last_stats) >= 1000 {
            last_stats = now_ms();
            publish_stats(cap);
            log_status(cap);
        }
        // SAFETY: usleep with a valid duration.
        unsafe { libc::usleep(20000) };
    }
}

/* ------------------------------------------------------------------ */
/* CLI (C: usage / parse_osd_pos / parse_aspect / main option table)   */
/* ------------------------------------------------------------------ */

/// C `usage` — printed to **stdout** (printf), unlike the probe's stderr.
pub fn usage(argv0: &str) {
    println!(
        "Usage: {} [PCI_ADDRESS] [OPTIONS]\n\
         \x20 -f, --fullscreen       start fullscreen\n\
         \x20 --vsync / --no-vsync   pace presentation to the display (default off)\n\
         \x20 --aspect MODE          auto|16:9|4:3|stretch\n\
         \x20 --scale MODE           fit|integer (alias --integer-scale)\n\
         \x20 -v, --volume GAIN      0.0..1.5 (default 1.0)\n\
         \x20 --mute                 start muted\n\
         \x20 --osd / --no-osd       stats overlay (default on)\n\
         \x20 --osd-pos POS          top|bottom\n\
         \x20 --streamer-mode        hide overlay and cursor\n\
         \x20 --v4l2 DEVICE          write frames to a v4l2loopback node\n\
         \x20 --loopback [DEVICE]    same, default /dev/video10\n\
         \x20 --headless             no window: frame store, V4L2 and audio tap only\n\
         \x20 --sdl                  open the EverLive SDL2 window (default)\n\
         \x20 --audio-tap [NAME]     mirror audio into a PipeWire sink\n\
         \x20 --no-audio             no local audio playback\n\
         \x20 --no-camera            do not publish /dev/shm{}\n\
         \x20 --ipc-socket PATH      control socket (default $XDG_RUNTIME_DIR/everlive.sock)\n\
         \x20 --no-ipc               no control socket\n\
         \x20 --shm-name NAME        override virtual-camera POSIX SHM name\n\
         \x20 --parent-winid ID      embed into an X11 window (Console Hub)\n\
         \x20 --slots N              DMA frame slots (default {})\n\
         \x20 --fg-backend MODE      frame generation backend (ignored on HWS UHD)\n\
         \x20 -V, --version          print version information and exit\n\
         \x20 -h, --help             show this help message and exit\n\
         Hotkeys: f fullscreen, a aspect, l scale, up/down volume, m mute,\n\
         \x20        o OSD, p OSD top/bottom, s streamer mode, F1 help, q quit",
        argv0,
        crate::camera::CAMERA_SHM_NAME,
        crate::capture::HWS_CAPTURE_DEFAULT_SLOTS
    );
}

/// C `parse_osd_pos`: any unrecognised string maps to TOP (no error).
fn parse_osd_pos(s: &str) -> i32 {
    if s.eq_ignore_ascii_case("bottom")
        || s.eq_ignore_ascii_case("br")
        || s.eq_ignore_ascii_case("bl")
        || s.eq_ignore_ascii_case("bottom-right")
        || s.eq_ignore_ascii_case("bottom-left")
    {
        HWS_IPC_OSD_BOTTOM
    } else {
        crate::ipc::HWS_IPC_OSD_TOP
    }
}

/// C `parse_aspect`: "16:9"/"4:3" are case-SENSITIVE (strcmp), stretch/fill
/// case-insensitive; anything else maps to AUTO.
fn parse_aspect(s: &str) -> i32 {
    if s == "16:9" {
        ASPECT_16_9
    } else if s == "4:3" {
        ASPECT_4_3
    } else if s.eq_ignore_ascii_case("stretch") || s.eq_ignore_ascii_case("fill") {
        ASPECT_STRETCH
    } else {
        ASPECT_AUTO
    }
}

/// Option table indices (C enum order matters for ambiguous-prefix messages).
const OPT_FULLSCREEN: usize = 0;
const OPT_VSYNC: usize = 1;
const OPT_NO_VSYNC: usize = 2;
const OPT_ASPECT: usize = 3;
const OPT_SCALE: usize = 4;
const OPT_INTEGER: usize = 5;
const OPT_VOLUME: usize = 6;
const OPT_MUTE: usize = 7;
const OPT_OSD: usize = 8;
const OPT_NO_OSD: usize = 9;
const OPT_OSD_POS: usize = 10;
const OPT_STREAMER: usize = 11;
const OPT_V4L2: usize = 12;
const OPT_LOOPBACK: usize = 13;
const OPT_HEADLESS: usize = 14;
const OPT_AUDIO_TAP: usize = 15;
const OPT_NO_AUDIO: usize = 16;
const OPT_NO_CAMERA: usize = 17;
const OPT_IPC_SOCKET: usize = 18;
const OPT_NO_IPC: usize = 19;
const OPT_SHM_NAME: usize = 20;
const OPT_PARENT: usize = 21;
const OPT_SLOTS: usize = 22;
const OPT_AUDIO_CHANNELS: usize = 23;
const OPT_SDL: usize = 24;
// 25..=41: GC573 options for hardware this card does not have (ignored).
const OPT_VERSION: usize = 42;
const OPT_HELP: usize = 43;

const OPTS: &[OptSpec] = &[
    OptSpec {
        long: "fullscreen",
        short: Some(b'f'),
        arg: ArgKind::None,
    }, // 0
    OptSpec {
        long: "vsync",
        short: None,
        arg: ArgKind::None,
    }, // 1
    OptSpec {
        long: "no-vsync",
        short: None,
        arg: ArgKind::None,
    }, // 2
    OptSpec {
        long: "aspect",
        short: None,
        arg: ArgKind::Required,
    }, // 3
    OptSpec {
        long: "scale",
        short: None,
        arg: ArgKind::Required,
    }, // 4
    OptSpec {
        long: "integer-scale",
        short: None,
        arg: ArgKind::None,
    }, // 5
    OptSpec {
        long: "volume",
        short: Some(b'v'),
        arg: ArgKind::Required,
    }, // 6
    OptSpec {
        long: "mute",
        short: None,
        arg: ArgKind::None,
    }, // 7
    OptSpec {
        long: "osd",
        short: None,
        arg: ArgKind::None,
    }, // 8
    OptSpec {
        long: "no-osd",
        short: None,
        arg: ArgKind::None,
    }, // 9
    OptSpec {
        long: "osd-pos",
        short: None,
        arg: ArgKind::Required,
    }, // 10
    OptSpec {
        long: "streamer-mode",
        short: None,
        arg: ArgKind::None,
    }, // 11
    OptSpec {
        long: "v4l2",
        short: None,
        arg: ArgKind::Required,
    }, // 12
    OptSpec {
        long: "loopback",
        short: None,
        arg: ArgKind::Optional,
    }, // 13
    OptSpec {
        long: "headless",
        short: None,
        arg: ArgKind::None,
    }, // 14
    OptSpec {
        long: "audio-tap",
        short: None,
        arg: ArgKind::Optional,
    }, // 15
    OptSpec {
        long: "no-audio",
        short: None,
        arg: ArgKind::None,
    }, // 16
    OptSpec {
        long: "no-camera",
        short: None,
        arg: ArgKind::None,
    }, // 17
    OptSpec {
        long: "ipc-socket",
        short: None,
        arg: ArgKind::Required,
    }, // 18
    OptSpec {
        long: "no-ipc",
        short: None,
        arg: ArgKind::None,
    }, // 19
    OptSpec {
        long: "shm-name",
        short: None,
        arg: ArgKind::Required,
    }, // 20
    OptSpec {
        long: "parent-winid",
        short: None,
        arg: ArgKind::Required,
    }, // 21
    OptSpec {
        long: "slots",
        short: None,
        arg: ArgKind::Required,
    }, // 22
    OptSpec {
        long: "audio-channels",
        short: None,
        arg: ArgKind::Required,
    }, // 23
    OptSpec {
        long: "sdl",
        short: None,
        arg: ArgKind::None,
    }, // 24
    // GC573 options for hardware this card does not have (accepted, ignored).
    OptSpec {
        long: "led",
        short: None,
        arg: ArgKind::Required,
    }, // 25
    OptSpec {
        long: "edid",
        short: None,
        arg: ArgKind::Required,
    }, // 26
    OptSpec {
        long: "framegen",
        short: None,
        arg: ArgKind::Required,
    }, // 27
    OptSpec {
        long: "fg-mult",
        short: None,
        arg: ArgKind::Required,
    }, // 28
    OptSpec {
        long: "fg-flow-scale",
        short: None,
        arg: ArgKind::Required,
    }, // 29
    OptSpec {
        long: "fg-backend",
        short: None,
        arg: ArgKind::Required,
    }, // 30
    OptSpec {
        long: "hdr-exposure",
        short: None,
        arg: ArgKind::Required,
    }, // 31
    OptSpec {
        long: "wave",
        short: None,
        arg: ArgKind::None,
    }, // 32
    OptSpec {
        long: "rainbow",
        short: None,
        arg: ArgKind::None,
    }, // 33
    OptSpec {
        long: "raw-edid",
        short: None,
        arg: ArgKind::None,
    }, // 34
    OptSpec {
        long: "no-unify-edid",
        short: None,
        arg: ArgKind::None,
    }, // 35
    OptSpec {
        long: "fg-dedup",
        short: None,
        arg: ArgKind::None,
    }, // 36
    OptSpec {
        long: "fg-perf",
        short: None,
        arg: ArgKind::None,
    }, // 37
    OptSpec {
        long: "no-fg-perf",
        short: None,
        arg: ArgKind::None,
    }, // 38
    OptSpec {
        long: "fg-low-latency",
        short: None,
        arg: ArgKind::None,
    }, // 39
    OptSpec {
        long: "no-fg-low-latency",
        short: None,
        arg: ArgKind::None,
    }, // 40
    OptSpec {
        long: "no-hdr",
        short: None,
        arg: ArgKind::None,
    }, // 41
    OptSpec {
        long: "version",
        short: Some(b'V'),
        arg: ArgKind::None,
    }, // 42
    OptSpec {
        long: "help",
        short: Some(b'h'),
        arg: ArgKind::None,
    }, // 43
];

/// Parsed CLI state that is not a global (C main locals).
struct CliLocals {
    bdf: Option<String>,
    ipc_socket: Option<String>,
    audio_tap: Option<String>,
    audio_tap_use_default: bool,
    shm_override: Option<String>,
    use_ipc: bool,
    slots: u32,
}

/// C `main`'s getopt loop. Returns Err(exit code) when the process must exit
/// (usage/version already printed, or getopt error + usage printed here).
fn parse_cli(args: &[String], argv0: &str) -> Result<CliLocals, u8> {
    let locals = std::cell::RefCell::new(CliLocals {
        bdf: None,
        ipc_socket: None,
        audio_tap: None,
        audio_tap_use_default: false,
        shm_override: None,
        use_ipc: true,
        slots: 0,
    });
    let mut positionals: Vec<String> = Vec::new();

    let res = getopt_long(
        args,
        argv0,
        OPTS,
        &mut |idx, value| {
            let mut lc = locals.borrow_mut();
            match idx {
                OPT_FULLSCREEN => FULLSCREEN.store(true, Ordering::SeqCst),
                OPT_VSYNC => VSYNC.store(true, Ordering::SeqCst),
                OPT_NO_VSYNC => VSYNC.store(false, Ordering::SeqCst),
                OPT_ASPECT => {
                    ASPECT.store(parse_aspect(&value.expect("required")), Ordering::SeqCst)
                }
                OPT_SCALE => SCALE_INTEGER.store(
                    value.expect("required").eq_ignore_ascii_case("integer"),
                    Ordering::SeqCst,
                ),
                OPT_INTEGER => SCALE_INTEGER.store(true, Ordering::SeqCst),
                OPT_VOLUME => {
                    let g = c_strtof(&value.expect("required"));
                    let max_gain = OSD_VOLUME_MAX as f32 / 100.0;
                    // C: plain comparisons — NaN passes through unchanged.
                    let g = if g < 0.0 {
                        0.0
                    } else if g > max_gain {
                        max_gain
                    } else {
                        g
                    };
                    gain_store(g);
                }
                OPT_MUTE => muted_store(true),
                OPT_OSD => OSD.store(true, Ordering::SeqCst),
                OPT_NO_OSD => OSD.store(false, Ordering::SeqCst),
                OPT_OSD_POS => {
                    OSD_POS.store(parse_osd_pos(&value.expect("required")), Ordering::SeqCst)
                }
                OPT_STREAMER => {
                    STREAMER_MODE.store(true, Ordering::SeqCst);
                    OSD.store(false, Ordering::SeqCst);
                }
                OPT_V4L2 => {
                    let mut v = V4L2.lock().unwrap_or_else(|e| e.into_inner());
                    copy_trunc(&mut v.path, &value.expect("required"));
                    v.enabled = true;
                    v.dirty = true;
                }
                OPT_LOOPBACK => {
                    let path = value.unwrap_or_else(|| "/dev/video10".to_string());
                    let mut v = V4L2.lock().unwrap_or_else(|e| e.into_inner());
                    copy_trunc(&mut v.path, &path);
                    v.enabled = true;
                    v.dirty = true;
                }
                OPT_HEADLESS => HEADLESS.store(true, Ordering::SeqCst),
                OPT_AUDIO_TAP => match value {
                    Some(name) => {
                        lc.audio_tap = Some(name);
                        lc.audio_tap_use_default = false;
                    }
                    None => {
                        lc.audio_tap = Some(AUDIO_TAP_DEFAULT.to_string());
                        lc.audio_tap_use_default = true;
                    }
                },
                OPT_NO_AUDIO => PLAY_AUDIO.store(false, Ordering::SeqCst),
                OPT_NO_CAMERA => CAMERA.store(false, Ordering::SeqCst),
                OPT_IPC_SOCKET => lc.ipc_socket = value,
                OPT_NO_IPC => lc.use_ipc = false,
                OPT_SHM_NAME => lc.shm_override = value,
                OPT_PARENT => {
                    PARENT_WINID.store(c_strtoul0(&value.expect("required")), Ordering::SeqCst)
                }
                OPT_SLOTS => lc.slots = c_strtoul0(&value.expect("required")) as u32,
                OPT_AUDIO_CHANNELS => {
                    let mode = value.expect("required");
                    if !mode.eq_ignore_ascii_case("auto") && !mode.eq_ignore_ascii_case("stereo") {
                        eprintln!(
                            "[HWS-USER][WARN] --audio-channels {}: the card is stereo only",
                            mode
                        );
                    }
                }
                OPT_SDL => HEADLESS.store(false, Ordering::SeqCst),
                OPT_VERSION => {
                    print_version(
                        "hws_user_streamer",
                        "hwsuhd",
                        env!("EVERLIVE_ENGINE_VERSION"),
                        env!("EVERLIVE_BUILD_ID"),
                    );
                    return Action::Exit(0);
                }
                OPT_HELP => {
                    usage(argv0);
                    return Action::Exit(0);
                }
                // GC573 options for hardware this card does not have.
                _ => {}
            }
            Action::Continue
        },
        &mut |arg| positionals.push(arg.to_string()),
        &mut |idx, next| {
            // C manual optind peeks after optional-argument options:
            // --loopback consumes a following "/dev/..." element;
            // --audio-tap consumes a following element that is not an option
            // and not a "0000:"-prefixed BDF.
            match idx {
                OPT_LOOPBACK => next.starts_with("/dev/"),
                OPT_AUDIO_TAP => !next.starts_with('-') && !next.starts_with("0000:"),
                _ => false,
            }
        },
    );

    match res {
        Err(code) => {
            // C `default:` case: usage (stdout) + return 2.
            usage(argv0);
            Err(code)
        }
        Ok(Some(code)) => Err(code),
        Ok(None) => {
            let mut lc = locals.into_inner();
            // C: `if (optind < argc) ccfg.bdf = argv[optind];`
            lc.bdf = positionals.into_iter().next();
            Ok(lc)
        }
    }
}

/* ------------------------------------------------------------------ */
/* Main (C: main)                                                      */
/* ------------------------------------------------------------------ */

extern "C" fn on_signal(_sig: libc::c_int) {
    QUIT.store(true, Ordering::SeqCst);
}

/// C `main`. Returns the process exit code.
pub fn run() -> i32 {
    let args: Vec<String> = std::env::args().collect();
    let argv0 = args
        .first()
        .cloned()
        .unwrap_or_else(|| "hws_user_streamer".into());

    let cli = match parse_cli(&args, &argv0) {
        Ok(c) => c,
        Err(code) => return code as i32,
    };

    log_init();

    // SAFETY: installing plain C signal handlers; on_signal only performs a
    // lock-free atomic store, which is async-signal-safe on this platform.
    unsafe {
        libc::signal(libc::SIGINT, on_signal as *const () as libc::sighandler_t);
        libc::signal(libc::SIGTERM, on_signal as *const () as libc::sighandler_t);
        libc::signal(libc::SIGPIPE, libc::SIG_IGN);
    }

    println!(
        "[HWS-USER] EverLive HWS UHD engine {}",
        env!("HWS_ENGINE_VERSION")
    );

    let cfg = HwsCaptureCfg {
        bdf: cli.bdf.clone(),
        nslots: cli.slots,
        audio: true,
        audio_cb: Some(audio_cb()),
    };
    let cap = match HwsCapture::start(&cfg) {
        Ok(c) => Arc::new(c),
        Err(e) => {
            eprintln!(
                "[HWS-USER][ERROR] cannot open the capture card: {}",
                strerror(-e)
            );
            return 1;
        }
    };

    {
        let mut cs = HwsCaptureStatus::default();
        cap.get_status(&mut cs);
        println!(
            "[HWS-USER] card {}, FPGA {}, PCIe {}, {} frame slots",
            cs.bdf, cs.fpga_version, cs.link, cs.nslots
        );

        if CAMERA.load(Ordering::SeqCst)
            && camera::camera_start(Some(cs.bdf.as_str()), cli.shm_override.as_deref()).is_ok()
        {
            println!(
                "[HWS-USER] virtual camera frame store: /dev/shm{}",
                camera::camera_shm_name()
            );
        }

        if let Some(tap) = cli.audio_tap.as_deref() {
            let iso = std::env::var("EVERLIVE_CARD_ISOLATE")
                .map(|v| v == "1")
                .unwrap_or(false);
            let mut target = tap.to_string();
            if cli.audio_tap_use_default && iso {
                let mut buf = [0u8; 96];
                if card_audio_tap_name("hwsuhd", Some(cs.bdf.as_str()), &mut buf).is_ok() {
                    target = buf_str(&buf).to_string();
                }
            }
            if audio_tap_start(Some(&target)) == 0 {
                audio_tap_set_format(HWS_AUDIO_RATE, HWS_AUDIO_CHANNELS);
            } else {
                eprintln!("[HWS-USER][WARN] audio tap {} unavailable", target);
            }
        }

        if cli.use_ipc {
            let iso = std::env::var("EVERLIVE_CARD_ISOLATE")
                .map(|v| v == "1")
                .unwrap_or(false);
            let mut target: Option<String> = cli.ipc_socket.clone();
            if target.is_none()
                && std::env::var("EVERLIVE_SOCKET").is_err()
                && std::env::var("EVERLIVE_CONTROL_SOCKET").is_err()
                && iso
            {
                let mut buf = [0u8; IPC_PATH_MAX];
                if ipc_resolve_card_socket_path("hwsuhd", Some(cs.bdf.as_str()), &mut buf) == 0 {
                    target = Some(buf_str(&buf).to_string());
                }
            }
            if let Err(e) = ipc::ipc_start(env!("HWS_ENGINE_VERSION"), target.as_deref()) {
                if ipc_is_security_error(e) {
                    let mut msg = [0u8; 512];
                    ipc_describe_error(e, "", &mut msg);
                    eprintln!("[HWS-USER][ERR] {}", buf_str(&msg));
                    return 1;
                }
                eprintln!(
                    "[HWS-USER][WARN] control socket unavailable (another EverLive engine running?)"
                );
            }
        }
    }

    // C (HAVE_SDL2): SDL_Init(0) + audio_open(), unconditionally —
    // audio_open() itself returns early when headless / --no-audio.
    // SAFETY: plain SDL calls.
    unsafe {
        if everlive_osd::sdl_ffi::SDL_Init(0) < 0 {
            eprintln!("[HWS-USER][WARN] SDL: {}", sdl_error_pub());
            HEADLESS.store(true, Ordering::SeqCst);
        }
        presenter::audio_open();
    }

    let cap2 = Arc::clone(&cap);
    // C: pthread_create's return is unchecked; a spawn failure leaves the
    // engine running without an output thread. Mirror that instead of
    // panicking.
    let out_thread = match std::thread::Builder::new()
        .name("hws-output".to_string())
        .spawn(move || output_thread(cap2))
    {
        Ok(h) => Some(h),
        Err(e) => {
            eprintln!("[HWS-USER][WARN] cannot spawn output thread: {}", e);
            None
        }
    };

    while !QUIT.load(Ordering::SeqCst) {
        // C (HAVE_SDL2): if (!g_headless) { ... run_window(); continue; }
        if !HEADLESS.load(Ordering::SeqCst) {
            if PARENT_WINID.load(Ordering::SeqCst) != 0 {
                // SAFETY: plain SDL/posix calls with static NUL-terminated
                // strings.
                unsafe {
                    everlive_osd::sdl_ffi::SDL_SetHint(
                        everlive_osd::sdl_ffi::SDL_HINT_VIDEODRIVER.as_ptr()
                            as *const std::ffi::c_char,
                        b"x11\0".as_ptr() as *const std::ffi::c_char,
                    );
                    libc::setenv(
                        b"SDL_VIDEODRIVER\0".as_ptr() as *const std::ffi::c_char,
                        b"x11\0".as_ptr() as *const std::ffi::c_char,
                        1,
                    );
                }
            }
            // SAFETY: plain SDL calls.
            unsafe {
                if everlive_osd::sdl_ffi::SDL_WasInit(everlive_osd::sdl_ffi::SDL_INIT_VIDEO) == 0
                    && everlive_osd::sdl_ffi::SDL_InitSubSystem(
                        everlive_osd::sdl_ffi::SDL_INIT_VIDEO,
                    ) < 0
                {
                    eprintln!(
                        "[HWS-USER][WARN] SDL video: {}; running headless",
                        sdl_error_pub()
                    );
                    HEADLESS.store(true, Ordering::SeqCst);
                    continue;
                }
                // SAFETY: the presenter runs on the main thread; cap is live
                // for the whole loop.
                presenter::run_window(&cap);
            }
            continue;
        }
        run_headless(&cap);
    }

    println!("[HWS-USER] shutting down");
    if let Some(h) = out_thread {
        let _ = h.join();
    }
    // Dropping the last Arc runs HwsCapture::drop -> shutdown (C
    // hws_capture_stop): stop flag, join capture thread, close the device.
    drop(cap);
    camera::camera_stop();
    {
        let mut v = V4L2.lock().unwrap_or_else(|e| e.into_inner());
        v.out.close();
    }
    audio_tap_stop();
    if cli.use_ipc {
        ipc::ipc_stop();
    }
    // C (HAVE_SDL2): close the audio device and quit SDL after the capture
    // thread has stopped (drop(cap) above joins it), so audio_packet can
    // never touch a closed device.
    let dev = AUDIO_DEV.load(Ordering::SeqCst);
    if dev != 0 {
        // SAFETY: dev was opened by presenter::audio_open on this thread's
        // behalf and the capture thread is stopped.
        unsafe { everlive_osd::sdl_ffi::SDL_CloseAudioDevice(dev) };
        AUDIO_DEV.store(0, Ordering::SeqCst);
    }
    // SAFETY: plain SDL call.
    unsafe { everlive_osd::sdl_ffi::SDL_Quit() };
    if let Some(ns) = NOSIGNAL.get() {
        ns.destroy();
    }
    0
}
