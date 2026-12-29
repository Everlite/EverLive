// SPDX-License-Identifier: GPL-2.0-only
//! Port of `tools/opengc573-userd/src/gc573_user_streamer.c` — the GC573
//! userspace streamer `main()`: CLI parsing, init sequence, SDL event loop,
//! capture state machine, stats publishing and teardown/handoff.
//!
//! The C file's scope globals live in [`super`] (ported as atomics with the
//! C initializers); this module owns the `main()` control flow only. Wire,
//! SHM and IPC behaviour is identical to the C binary; every deviation is
//! documented at the call site.

use std::ffi::{CStr, CString};
use std::os::raw::c_char;
use std::os::unix::ffi::OsStrExt;
use std::ptr::null_mut;
use std::sync::atomic::Ordering;
use std::sync::{Arc, MutexGuard};

use everlive_core::audio_tap::{audio_tap_start, audio_tap_stop, AUDIO_TAP_DEFAULT};
use everlive_core::card::card_audio_tap_name;
use everlive_core::framegen::{
    clamp_multiplier, parse_spec as fg_parse_spec, probe_system, update_native_ext, FgConfig,
    Framegen, EVERLIVE_FG_30_TO_60, EVERLIVE_FG_60_TO_120, EVERLIVE_FG_OFF,
};
use everlive_core::handoff::{HandoffHolder, HandoffPeer, HandoffRole};
use everlive_core::ipc::{
    ipc_describe_error, ipc_is_security_error, ipc_resolve_card_socket_path, IPC_PATH_MAX,
};
use everlive_core::osd::OsdAction;
use everlive_core::{log_init, log_start_time, print_version, Bar0, NoSignal};

use crate::camera::{camera_reset, camera_shm_name, camera_start, camera_stop};
use crate::edid::{
    edid_active_name, edid_advertises_bitstream, edid_select, edid_set_raw_custom,
    program_edid_by_name, GC573_EDID_PROFILE_DEFAULT,
};
use crate::hdr::hdr_init;
use crate::hw::hw_init;
use crate::it6664;
use crate::it6805::{self, SignalProbe, VideoSignal};
use crate::rx_eq::ced_reset;
use crate::streamer::capture::{
    capture_log_ced_tick, colorspace_name, compute_output_and_buffers, configure_and_start,
    display_aspect_for_signal, raise_memlock_limit, resume_quiesce, resume_reinit,
    run_teardown_trace, signal_parameters_equal, signal_usable, tune_link_eq, watch_update,
    ResumeCtx,
};
use crate::streamer::framegen::{
    framegen_cycle_mode, framegen_describe, framegen_frame_filter,
    framegen_maybe_rebuild_presentation, framegen_mode_name, framegen_path_wanted,
    framegen_set_source_hz, framegen_sync_pacer, framegen_teardown,
};
use crate::streamer::ipc::{apply_ipc_command, hdr_apply, publish_ipc_stats};
use crate::streamer::led::{
    apply_led_initial, handoff_claim, handoff_lease_take, handoff_pause, handoff_request_cb,
    led_publish_rgb, parse_led_color, render_standby, standby_install, standby_tick,
    start_led_daemon, start_led_worker, stop_led_daemon, stop_led_worker, with_standby_mut,
    StandbyState,
};
use crate::streamer::osd::{
    help_destroy, osd_card_invalidate, osd_close_popup, osd_destroy, osd_handle_mouse,
    osd_position_changed, osd_set_hover, quicknav_force, quicknav_hide, quicknav_is_active,
    quicknav_sync_cursor, quicknav_tick, toast_trigger,
};
use crate::streamer::output::{
    v4l2_log_sink_tick, v4l2_pump_running, v4l2_pump_start, v4l2_pump_stop,
    v4l2_sink_close_guarded, v4l2_sink_configure_guarded, v4l2_sink_open_guarded,
    v4l2_sink_path_set, v4l2_sink_state, v4l2_update_preview_throttle,
};
use crate::streamer::preview::{
    preview_dropped, preview_stalled, preview_start, preview_stop, preview_taken_age_us,
};
use crate::streamer::sdl::{
    apply_app_identity, aspect_name, embed_forward_key, embed_poll_pointer, embed_revert_focus,
    embed_window_sync_size, ensure_texture, osd_pos_name, parse_aspect, parse_osd_pos, parse_scale,
    presentation_destroy, presentation_open, scale_name, sdl_present_active_frame,
    switch_output_mode,
};
use crate::streamer::sdl_ffi::*;
use crate::streamer::stream_audio::{
    audio_channel_mode_get, audio_channel_mode_name, audio_channel_mode_parse,
    audio_channel_mode_set, audio_hotkey_set_gain, audio_hotkey_toggle_mute, AudioStream,
};
use crate::streamer::x11_ffi::{NO_SYMBOL, XK_ESCAPE, XK_F};
use crate::streamer::{
    aspect_from_i32, float_to_bits, now_ms, now_us, osd_action, set_hdr_exposure_ev,
    timespec_delta_ns, with_framegen, FramegenCell, OsdPosition, PresentDriver, SignalWatch,
    StreamAspect, StreamScale, ASPECT, AUDIO_BITSTREAM_BYTES, AUDIO_DMA_POLL_MS, AUDIO_GAIN_BITS,
    AUDIO_GAIN_MAX, AUDIO_IT6805_POLL_MS, AUDIO_SCRATCH_BYTES, BITSTREAM_ENABLED,
    DEFAULT_V4L2_DEVICE, EVER_STREAMED, FG_CONFIG, FG_FEED, FRAMEGEN_LOCK, FULLSCREEN,
    HANDOFF_RESUME_ENV, HDR_ENABLED, HEADLESS, HELP_OVERLAY, LED_B, LED_G, LED_R, LOOP_START_MS,
    MODE_REQUEST, OSD_ENABLED, OSD_POS, OSD_POS_COUNT, PARENT_WINID, POPUP_OPEN, PRESENT_DRIVER,
    PREVIEW_KEEPALIVE, RUNNING, SCALE_MODE, SIGNAL_CHANGE_HITS, STATS_DIRTY, STATS_HOVER_ACTION,
    STATUS_POLL_STREAM_MS, STATUS_POLL_WAIT_MS, STATUS_SERVICE_MS, STREAM_ASPECT_COUNT,
    STREAM_SCALE_COUNT, TRACE_MODE, TRACE_REQUESTED, VIDEO_STOP_HOT_MS, VSYNC,
};
use crate::user_ipc::{ipc_poll_cmd, ipc_start, ipc_stop, IpcCmd, GC573_IPC_MODE_GAMING};
use crate::vfio::{
    gc573_vfio_cleanup, gc573_vfio_ctx_init, gc573_vfio_init, gc573_vfio_resolve,
    gc573_vfio_setup_msi, Gc573VfioCtx,
};
use crate::video::Video;

/// Build a CString the way C sees the argument: bytes up to the first NUL.
fn c_string(s: &str) -> CString {
    let bytes = s.as_bytes();
    let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    // SAFETY: bytes[..end] contains no NUL byte by construction.
    unsafe { CString::from_vec_unchecked(bytes[..end].to_vec()) }
}

fn c_atof(s: &str) -> f64 {
    let c = c_string(s);
    // SAFETY: c is a valid NUL-terminated string.
    unsafe { libc::atof(c.as_ptr()) }
}

fn c_strtof(s: &str) -> f32 {
    let c = c_string(s);
    // SAFETY: c is valid; a NULL endptr is allowed by strtof.
    unsafe { libc::strtof(c.as_ptr(), null_mut()) }
}

fn c_strtoul0(s: &str) -> u64 {
    let c = c_string(s);
    // SAFETY: c is valid; a NULL endptr is allowed by strtoul.
    unsafe { libc::strtoul(c.as_ptr(), null_mut(), 0) as u64 }
}

fn c_atoi(s: &str) -> i32 {
    let c = c_string(s);
    // SAFETY: c is a valid NUL-terminated string.
    unsafe { libc::atoi(c.as_ptr()) }
}

/// C `parse_unit_float`: strtod must consume the whole string; the value is
/// clamped to [0, 1] with plain comparisons (NaN passes through, like C —
/// `f32::clamp` would panic on NaN, so the comparisons are spelled out).
fn parse_unit_float(text: &str) -> Option<f32> {
    if text.is_empty() {
        return None;
    }
    let c = c_string(text);
    let mut end: *mut c_char = null_mut();
    // SAFETY: c is a valid NUL-terminated string; end is a valid out-pointer.
    let value = unsafe { libc::strtod(c.as_ptr(), &mut end) };
    // SAFETY: strtod sets end into c (or to c itself when no conversion was
    // performed); dereferencing it is sound.
    let ok =
        unsafe { !end.is_null() && !std::ptr::eq(end, c.as_ptr() as *mut c_char) && *end == 0 };
    if !ok {
        return None;
    }
    // C clamps with plain comparisons, so NaN passes through unchanged;
    // f32::clamp would panic on NaN — keep the manual form.
    #[allow(clippy::manual_clamp)]
    let value = if value < 0.0 {
        0.0
    } else if value > 1.0 {
        1.0
    } else {
        value
    };
    Some(value as f32)
}

fn strerror_str(err: i32) -> String {
    // SAFETY: strerror returns a valid static C string for any errnum.
    unsafe { CStr::from_ptr(libc::strerror(err)) }
        .to_string_lossy()
        .into_owned()
}

/// NUL-terminated C buffer (fixed-size char array) to String.
fn buf_str(buf: &[u8]) -> String {
    let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
    String::from_utf8_lossy(&buf[..end]).into_owned()
}

fn on_off(v: bool) -> &'static str {
    if v {
        "on"
    } else {
        "off"
    }
}

fn scale_from_i32(v: i32) -> StreamScale {
    match v {
        1 => StreamScale::Integer,
        _ => StreamScale::Fit,
    }
}

fn osd_pos_from_i32(v: i32) -> OsdPosition {
    match v {
        1 => OsdPosition::Bottom,
        _ => OsdPosition::Top,
    }
}

/// `ctx.bar0` as a validated [`Bar0`]. C reads the raw pointer directly at
/// every use site; `from_raw` re-validates null/zero-size, and re-deriving
/// per use matters because a resume re-init can re-map BAR0 elsewhere.
fn ctx_bar0(ctx: &Gc573VfioCtx) -> Option<Bar0> {
    // SAFETY: mirrors C's `ctx->bar0` dereference sites, which all follow a
    // successful VFIO init; from_raw re-validates the pointer and size.
    unsafe { Bar0::from_raw(ctx.bar0, ctx.bar0_size) }
}

fn set_window_title(window: *mut SDL_Window, title: &str) {
    let c = c_string(title);
    // SAFETY: window is null or a live SDL window (caller contract); c is a
    // valid NUL-terminated string that lives through the call.
    unsafe { SDL_SetWindowTitle(window, c.as_ptr()) };
}

/// C `snprintf(title, sizeof(title), ...)` truncation: keep at most
/// `cap - 1` bytes, on a UTF-8 boundary.
fn truncate_c_buf(s: &str, cap: usize) -> String {
    if s.len() < cap {
        return s.to_string();
    }
    let mut end = cap - 1;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    s[..end].to_string()
}

fn clock_now(clock: libc::clockid_t) -> libc::timespec {
    let mut ts: libc::timespec = unsafe { std::mem::zeroed() };
    // SAFETY: ts is a valid out-pointer; clock is a valid clock id.
    unsafe { libc::clock_gettime(clock, &mut ts) };
    ts
}

fn flush_stdout() {
    use std::io::Write as _;
    let _ = std::io::stdout().flush();
}

/// `g_fg_config` lock helper (poison-proof, like every mutex in this workspace).
fn fg_config() -> MutexGuard<'static, FgConfig> {
    FG_CONFIG.lock().unwrap_or_else(|e| e.into_inner())
}

/// C `g_framegen != NULL` under `g_framegen_lock`.
fn framegen_installed() -> bool {
    FRAMEGEN_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .is_some()
}

/// Process argv holder: keeps the C strings alive so the raw `char **`
/// required by the handoff re-exec paths (`handoff_claim`/`handoff_pause`)
/// stays valid for the whole run, exactly like C's main argv.
pub struct Argv {
    strings: Vec<CString>,
    ptrs: Vec<*mut c_char>,
}

impl Argv {
    /// Build from the process arguments (C `main(argc, argv)`).
    pub fn from_env() -> Self {
        let strings: Vec<CString> = std::env::args_os()
            .map(|a| {
                let bytes = a.as_bytes();
                let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
                // SAFETY: bytes[..end] contains no NUL byte by construction.
                unsafe { CString::from_vec_unchecked(bytes[..end].to_vec()) }
            })
            .collect();
        let mut ptrs: Vec<*mut c_char> =
            strings.iter().map(|s| s.as_ptr() as *mut c_char).collect();
        ptrs.push(null_mut());
        Self { strings, ptrs }
    }

    /// Raw NULL-terminated argv (C `char **argv`).
    pub fn as_ptr(&self) -> *const *mut c_char {
        self.ptrs.as_ptr()
    }

    /// Lossy UTF-8 view of the arguments for CLI parsing.
    fn args(&self) -> Vec<String> {
        self.strings
            .iter()
            .map(|s| s.to_string_lossy().into_owned())
            .collect()
    }
}

extern "C" fn sig_handler(_sig: libc::c_int) {
    RUNNING.store(0, Ordering::Relaxed);
}

/// C `print_usage()` — byte-identical help text.
fn print_usage(prog: &str) {
    println!("Usage: {} [PCI_ADDRESS] [OPTIONS]", prog);
    println!("  --led COLOR       off|blue|green|red|cyan|magenta|yellow|white|#RRGGBB");
    println!("                    LED colour while streaming (default: cyan #00ccff).");
    println!("  --edid VALUE      default|1440p120|1080p240|/path/to/custom.edid");
    println!("                    Every built-in profile advertises L-PCM, AC-3 and");
    println!("                    DTS 5.1; 'bitstream' is a legacy alias for default.");
    println!("                    EDID advertised to the source (default: default).");
    println!("  --raw-edid        Load custom EDID files bit-exact without injecting");
    println!("                    AC-3/DTS descriptors (alias: --no-unify-edid).");
    println!("  -f, --fullscreen  Start the SDL2 window in fullscreen (F toggles).");
    println!("  --vsync           Pace presentation to the display refresh rate.");
    println!("  --no-vsync        Present as soon as a frame is ready (default).");
    println!("  --aspect MODE     auto|16:9|4:3|stretch (default: auto, 'a' cycles).");
    println!("  --scale MODE      fit|integer (default: fit, 'l' cycles).");
    println!("  --integer-scale   Alias for --scale integer.");
    println!("  --osd             Show the on-screen stats overlay (default).");
    println!("  --no-osd          Hide the overlay (same as --streamer-mode).");
    println!("  --osd-pos POS     top|bottom (default: top, 'p' toggles).");
    println!("  -s, --streamer-mode  Clean feed: no OSD, cursor hidden.");
    println!("  --v4l2 DEVICE     Write native YUYV frames to a v4l2loopback output.");
    println!("                    Example: --v4l2 /dev/video10");
    println!(
        "  --loopback [DEV]  Shorthand for --v4l2 (default: {}).",
        DEFAULT_V4L2_DEVICE
    );
    println!("  --headless        No SDL window/video output; capture, V4L2 and audio only.");
    println!("  --sdl             Open the EverLive SDL2 window (default).");
    println!("  --ipc-socket PATH Control socket for the Control Hub remote mode");
    println!("                    (default: $XDG_RUNTIME_DIR/everlive.sock).");
    println!("  --no-ipc          Do not open the control socket.");
    println!("  --shm-name NAME   Override virtual-camera POSIX SHM name (e.g. /gc573-85-00-0_v4l2_shm).");
    println!("  --audio-tap [NAME] Mirror the mixed audio into a PipeWire sink");
    println!("                    (default: {}).", AUDIO_TAP_DEFAULT);
    println!("                    Add 'Monitor of EverLive Capture Audio' in OBS.");
    println!("  --audio-channels MODE  Playback layout: auto|stereo|5.1|7.1");
    println!("                    (default: auto = follow the HDMI source; 5.1/7.1");
    println!("                    falls back to an ITU-R BS.775 stereo downmix).");
    println!("  --no-hdr          Disable HDR10/HLG -> SDR tonemapping (bypass).");
    println!("  --hdr-exposure EV Exposure bias for the tonemapper, -2.0 .. +2.0.");
    println!("  --framegen MODE   off|2x|3x|4x|60to120|30to60|30to90|30to120 (native lsfg-vk).");
    println!("  --fg-mult N       Frame generation multiplier: 2, 3, or 4 (default: 2).");
    println!("  --fg-dedup        Enable 30-in-60 HDMI cadence deduplication (PS5/Console).");
    println!("  --fg-flow-scale F Optical flow quality, 0.5 .. 1.0 (default 1.0).");
    println!("  --fg-perf         LSFG performance mode (lower latency, less quality).");
    println!("  --no-fg-perf      Full LSFG quality (default).");
    println!("  --fg-low-latency  Preserve the minimal Vulkan swapchain image count");
    println!("                    (LSFGVK_PRESERVE_SWAPCHAIN_IMAGE_COUNT=1, default).");
    println!("  --no-fg-low-latency  Let lsfg-vk add its default buffering.");
    println!("  --fg-backend MODE Frame generation backend: lsfg (accepted for parity).");
    println!("  -V, --version     Print version information and exit.");
    println!("  -h, --help        Show this help message and exit.");
    println!("  Hotkeys: g cycles frame generation Off -> 2x -> 3x -> 4x -> Off.");
    println!("  EVERLIVE_LED      fallback used when --led is not given.");
}

/// `main()` of `gc573_user_streamer.c`. Returns the process exit code.
pub fn user_streamer_main(argv: &Argv) -> i32 {
    let args = argv.args();

    let mut pci_addr: Option<String> = None;
    let mut led_spec: Option<String> = None;
    let mut edid_spec: Option<String> = None;
    let mut aspect_spec: Option<String> = None;
    let mut osd_pos_spec: Option<String> = None;
    let mut v4l2_device: Option<String> = None;
    let mut ipc_socket_override: Option<String> = None;
    let mut shm_override: Option<String> = None;
    let mut audio_tap_node: Option<String> = None;
    let mut audio_tap_use_default = false;
    let mut ipc_disabled = false;

    let mut ctx = gc573_vfio_ctx_init();
    let mut video = Video::new();
    let mut audio = AudioStream::new();
    let mut video_ready = false;
    let mut streaming = false;
    let mut window: *mut SDL_Window = null_mut();
    let mut renderer: *mut SDL_Renderer = null_mut();
    let mut texture: *mut SDL_Texture = null_mut();
    let mut ipc_cmd = IpcCmd {
        kind: 0,
        a: 0,
        b: 0,
        c: 0,
        d: 0,
        f: 0.0,
        path: [0; 64],
        mode: [0; 16],
    };
    let mut last_frames: u64 = 0;
    let mut displayed_fps: f64 = 0.0;
    let mut input_width: u32 = 0;
    let mut input_height: u32 = 0;
    let mut input_rate_x100: u32 = 0;
    let mut output_width: u32 = 0;
    let mut output_height: u32 = 0;
    let mut video_aspect: f32 = 16.0 / 9.0;
    let mut current_sig = VideoSignal::default();
    let mut watch = SignalWatch::default();
    let mut have_signal = false;
    let mut signal_lost_hits: u32 = 0;
    let mut rate_probe_after_scdt = false;
    let mut card_id = String::new();
    let handoff_resume = std::env::var_os(HANDOFF_RESUME_ENV).is_some();

    // Internal marker only: never leak it into child processes.
    unsafe { libc::unsetenv(c_string(HANDOFF_RESUME_ENV).as_ptr()) };
    // SAFETY: plain signal() with extern "C" handlers that only do
    // lock-free atomic stores (signal-safe on Linux); SIGPIPE is ignored
    // process-wide like C so EPIPE reaches the write()/send() callers.
    unsafe {
        libc::signal(libc::SIGINT, sig_handler as *const () as libc::sighandler_t);
        libc::signal(
            libc::SIGTERM,
            sig_handler as *const () as libc::sighandler_t,
        );
        libc::signal(libc::SIGPIPE, libc::SIG_IGN);
    }
    TRACE_MODE.store(
        std::env::var_os("GC573_TEARDOWN_TRACE").is_some(),
        Ordering::Relaxed,
    );

    let mut i = 1usize;
    while i < args.len() {
        let arg = args[i].as_str();
        if arg == "--led" && i + 1 < args.len() {
            i += 1;
            led_spec = Some(args[i].clone());
        } else if let Some(v) = arg.strip_prefix("--led=") {
            led_spec = Some(v.to_string());
        } else if arg == "--wave" {
            led_spec = Some("wave".to_string());
        } else if arg == "--rainbow" {
            led_spec = Some("rainbow".to_string());
        } else if arg == "--edid" && i + 1 < args.len() {
            i += 1;
            edid_spec = Some(args[i].clone());
        } else if let Some(v) = arg.strip_prefix("--edid=") {
            edid_spec = Some(v.to_string());
        } else if arg == "--raw-edid" || arg == "--no-unify-edid" {
            edid_set_raw_custom(true);
        } else if arg == "--v4l2" {
            if i + 1 >= args.len() || args[i + 1].starts_with('-') {
                eprintln!(
                    "[V4L2] --v4l2 requires a device path (e.g. {})",
                    DEFAULT_V4L2_DEVICE
                );
                return 1;
            }
            i += 1;
            v4l2_device = Some(args[i].clone());
        } else if let Some(v) = arg.strip_prefix("--v4l2=") {
            v4l2_device = Some(v.to_string());
        } else if arg == "--loopback" {
            if i + 1 < args.len() && args[i + 1].starts_with("/dev/") {
                i += 1;
                v4l2_device = Some(args[i].clone());
            } else {
                v4l2_device = Some(DEFAULT_V4L2_DEVICE.to_string());
            }
        } else if let Some(v) = arg.strip_prefix("--loopback=") {
            v4l2_device = Some(v.to_string());
        } else if arg == "--headless" {
            HEADLESS.store(true, Ordering::Relaxed);
        } else if arg == "--sdl" {
            HEADLESS.store(false, Ordering::Relaxed);
        } else if arg == "--ipc-socket" && i + 1 < args.len() {
            i += 1;
            ipc_socket_override = Some(args[i].clone());
        } else if let Some(v) = arg.strip_prefix("--ipc-socket=") {
            ipc_socket_override = Some(v.to_string());
        } else if arg == "--no-ipc" {
            ipc_disabled = true;
        } else if arg == "--shm-name" && i + 1 < args.len() {
            i += 1;
            shm_override = Some(args[i].clone());
        } else if let Some(v) = arg.strip_prefix("--shm-name=") {
            shm_override = Some(v.to_string());
        } else if arg == "--no-hdr" {
            HDR_ENABLED.store(false, Ordering::Relaxed);
        } else if arg == "--hdr-exposure" && i + 1 < args.len() {
            i += 1;
            set_hdr_exposure_ev(c_atof(&args[i]) as f32);
        } else if let Some(v) = arg.strip_prefix("--hdr-exposure=") {
            set_hdr_exposure_ev(c_atof(v) as f32);
        } else if arg == "--framegen" && i + 1 < args.len() {
            i += 1;
            match fg_parse_spec(&args[i]) {
                None => eprintln!("[FRAMEGEN] Unknown mode '{}'; using off", args[i]),
                Some((mode, mult)) => {
                    let mut cfg = fg_config();
                    cfg.mode = mode;
                    if mode != EVERLIVE_FG_OFF {
                        cfg.multiplier = mult;
                    }
                }
            }
        } else if let Some(v) = arg.strip_prefix("--framegen=") {
            match fg_parse_spec(v) {
                None => eprintln!("[FRAMEGEN] Unknown mode '{}'; using off", v),
                Some((mode, mult)) => {
                    let mut cfg = fg_config();
                    cfg.mode = mode;
                    if mode != EVERLIVE_FG_OFF {
                        cfg.multiplier = mult;
                    }
                }
            }
        } else if arg == "--fg-mult" && i + 1 < args.len() {
            i += 1;
            fg_config().multiplier = clamp_multiplier(c_atoi(&args[i]));
        } else if let Some(v) = arg.strip_prefix("--fg-mult=") {
            fg_config().multiplier = clamp_multiplier(c_atoi(v));
        } else if arg == "--fg-backend" && i + 1 < args.len() {
            i += 1;
            fg_config().native_backend = args[i].eq_ignore_ascii_case("native");
        } else if let Some(v) = arg.strip_prefix("--fg-backend=") {
            fg_config().native_backend = v.eq_ignore_ascii_case("native");
        } else if arg == "--fg-dedup" {
            let mut cfg = fg_config();
            if cfg.mode == EVERLIVE_FG_60_TO_120 {
                cfg.mode = EVERLIVE_FG_30_TO_60;
            }
        } else if arg == "--fg-flow-scale" && i + 1 < args.len() {
            i += 1;
            match parse_unit_float(&args[i]) {
                Some(scale) => {
                    fg_config().flow_scale = if scale < 0.5 { 0.5 } else { scale };
                }
                None => eprintln!("[FRAMEGEN] Invalid flow scale '{}'; using 100%", args[i]),
            }
        } else if let Some(v) = arg.strip_prefix("--fg-flow-scale=") {
            match parse_unit_float(v) {
                Some(scale) => {
                    fg_config().flow_scale = if scale < 0.5 { 0.5 } else { scale };
                }
                None => eprintln!("[FRAMEGEN] Invalid flow scale '{}'; using 100%", v),
            }
        } else if arg == "--fg-perf" {
            fg_config().perf_mode = true;
        } else if arg == "--no-fg-perf" {
            fg_config().perf_mode = false;
        } else if arg == "--fg-low-latency" {
            fg_config().low_latency = true;
        } else if arg == "--no-fg-low-latency" {
            fg_config().low_latency = false;
        } else if arg == "--audio-tap" {
            if i + 1 < args.len()
                && !args[i + 1].starts_with('-')
                && !args[i + 1].starts_with("0000:")
            {
                i += 1;
                audio_tap_node = Some(args[i].clone());
                audio_tap_use_default = false;
            } else {
                audio_tap_node = Some(AUDIO_TAP_DEFAULT.to_string());
                audio_tap_use_default = true;
            }
        } else if let Some(v) = arg.strip_prefix("--audio-tap=") {
            audio_tap_node = Some(v.to_string());
            audio_tap_use_default = false;
        } else if arg == "--audio-channels" && i + 1 < args.len() {
            i += 1;
            match audio_channel_mode_parse(&args[i]) {
                Some(mode) => audio_channel_mode_set(mode),
                None => eprintln!("[AUDIO] Unknown channel mode '{}'; using auto", args[i]),
            }
        } else if let Some(v) = arg.strip_prefix("--audio-channels=") {
            match audio_channel_mode_parse(v) {
                Some(mode) => audio_channel_mode_set(mode),
                None => eprintln!("[AUDIO] Unknown channel mode '{}'; using auto", v),
            }
        } else if arg == "-f" || arg == "--fullscreen" {
            FULLSCREEN.store(true, Ordering::Relaxed);
        } else if arg == "--vsync" {
            VSYNC.store(true, Ordering::Relaxed);
        } else if arg == "--no-vsync" {
            VSYNC.store(false, Ordering::Relaxed);
        } else if arg == "--osd" {
            OSD_ENABLED.store(true, Ordering::Relaxed);
        } else if arg == "--osd-pos" && i + 1 < args.len() {
            i += 1;
            osd_pos_spec = Some(args[i].clone());
        } else if let Some(v) = arg.strip_prefix("--osd-pos=") {
            osd_pos_spec = Some(v.to_string());
        } else if arg == "--no-osd" || arg == "-s" || arg == "--streamer-mode" || arg == "--clean" {
            OSD_ENABLED.store(false, Ordering::Relaxed);
        } else if arg == "--aspect" && i + 1 < args.len() {
            i += 1;
            aspect_spec = Some(args[i].clone());
        } else if let Some(v) = arg.strip_prefix("--aspect=") {
            aspect_spec = Some(v.to_string());
        } else if arg == "--integer-scale" {
            SCALE_MODE.store(StreamScale::Integer as i32, Ordering::Relaxed);
        } else if (arg == "-v" || arg == "--volume") && i + 1 < args.len() {
            i += 1;
            let mut vol = c_strtof(&args[i]);
            // C clamps with plain comparisons (NaN passes through);
            // f32::clamp would panic on NaN — keep the manual form.
            #[allow(clippy::manual_clamp)]
            {
                if vol < 0.0 {
                    vol = 0.0;
                }
                if vol > AUDIO_GAIN_MAX {
                    vol = AUDIO_GAIN_MAX;
                }
            }
            AUDIO_GAIN_BITS.store(float_to_bits(vol), Ordering::Relaxed);
        } else if let Some(v) = arg.strip_prefix("--volume=") {
            let mut vol = c_strtof(v);
            // C clamps with plain comparisons (NaN passes through);
            // f32::clamp would panic on NaN — keep the manual form.
            #[allow(clippy::manual_clamp)]
            {
                if vol < 0.0 {
                    vol = 0.0;
                }
                if vol > AUDIO_GAIN_MAX {
                    vol = AUDIO_GAIN_MAX;
                }
            }
            AUDIO_GAIN_BITS.store(float_to_bits(vol), Ordering::Relaxed);
        } else if arg == "--scale" && i + 1 < args.len() {
            i += 1;
            match parse_scale(&args[i]) {
                Some(mode) => SCALE_MODE.store(mode as i32, Ordering::Relaxed),
                None => eprintln!("[SCALE] Unknown mode '{}'; using fit", args[i]),
            }
        } else if let Some(v) = arg.strip_prefix("--scale=") {
            match parse_scale(v) {
                Some(mode) => SCALE_MODE.store(mode as i32, Ordering::Relaxed),
                None => eprintln!("[SCALE] Unknown mode '{}'; using fit", v),
            }
        } else if arg == "--parent-winid" && i + 1 < args.len() {
            i += 1;
            PARENT_WINID.store(c_strtoul0(&args[i]), Ordering::Relaxed);
        } else if let Some(v) = arg.strip_prefix("--parent-winid=") {
            PARENT_WINID.store(c_strtoul0(v), Ordering::Relaxed);
        } else if arg == "-V" || arg == "--version" {
            print_version(
                "gc573_user_streamer",
                "gc573",
                env!("EVERLIVE_ENGINE_VERSION"),
                env!("EVERLIVE_BUILD_ID"),
            );
            return 0;
        } else if arg == "-h" || arg == "--help" {
            print_usage(&args[0]);
            return 0;
        } else if !arg.starts_with('-') {
            pci_addr = Some(arg.to_string());
        } else {
            eprintln!("[CLI] Unknown option '{}' ignored", arg);
        }
        i += 1;
    }

    if HEADLESS.load(Ordering::Relaxed) && TRACE_MODE.load(Ordering::Relaxed) {
        eprintln!("[ERROR] --headless cannot be combined with GC573_TEARDOWN_TRACE");
        return 1;
    }
    if HEADLESS.load(Ordering::Relaxed) {
        VSYNC.store(false, Ordering::Relaxed);
    }
    if HEADLESS.load(Ordering::Relaxed) && framegen_path_wanted() {
        pr_info!("Frame generation stays idle until the gaming window is opened");
    }

    // --led wins; EVERLIVE_LED is the GUI-friendly fallback.
    if led_spec.as_deref().map_or(true, |s| s.is_empty()) {
        led_spec = std::env::var_os("EVERLIVE_LED").map(|v| v.to_string_lossy().into_owned());
    }
    if let Some(spec) = led_spec.as_deref() {
        if !spec.is_empty() {
            match parse_led_color(spec) {
                Some((r, g, b)) => {
                    LED_R.store(r, Ordering::Relaxed);
                    LED_G.store(g, Ordering::Relaxed);
                    LED_B.store(b, Ordering::Relaxed);
                }
                None => {
                    eprintln!(
                        "[LED] Unknown colour '{}'; using default cyan #00ccff",
                        spec
                    );
                    LED_R.store(0x00, Ordering::Relaxed);
                    LED_G.store(0xcc, Ordering::Relaxed);
                    LED_B.store(0xff, Ordering::Relaxed);
                }
            }
        }
    }
    led_publish_rgb();
    hdr_init();
    if edid_spec.as_deref().map_or(true, |s| s.is_empty()) {
        edid_spec = Some(GC573_EDID_PROFILE_DEFAULT.to_string());
    }
    let edid_spec = edid_spec.as_deref().unwrap_or(GC573_EDID_PROFILE_DEFAULT);

    if let Some(spec) = aspect_spec.as_deref() {
        match parse_aspect(spec) {
            Some(a) => ASPECT.store(a as i32, Ordering::Relaxed),
            None => {
                eprintln!("[OSD] Unknown aspect '{}'; using auto", spec);
                ASPECT.store(StreamAspect::Auto as i32, Ordering::Relaxed);
            }
        }
    }
    if let Some(spec) = osd_pos_spec.as_deref() {
        match parse_osd_pos(spec) {
            Some(p) => OSD_POS.store(p as i32, Ordering::Relaxed),
            None => {
                eprintln!("[OSD] Unknown position '{}'; using top", spec);
                OSD_POS.store(OsdPosition::Top as i32, Ordering::Relaxed);
            }
        }
    }

    log_init();
    println!("==================================================================");
    println!(
        "  EverLive — Userspace VFIO Streamer (v{})",
        env!("EVERLIVE_ENGINE_VERSION")
    );
    println!("==================================================================");
    println!(
        "[LOG] Started {}; line prefixes are seconds since start.\n",
        log_start_time()
    );
    if TRACE_MODE.load(Ordering::Relaxed) {
        println!(
            "[TRACE] Teardown trace enabled: press T while streaming to start the phase test."
        );
    }

    // C: memset(&video/&audio/&standby, 0) + pthread_mutex_init — the Rust
    // constructors are side-effect-free and already zeroed; the standby
    // state is installed into the global C `g_standby` slot.
    standby_install(StandbyState {
        frame: NoSignal::default(),
        texture: null_mut(),
        next_push_ms: 0,
        pushes: 0,
    });

    // Let VFIO pin as much as the process is permitted to (native 4K needs
    // a 15.8 MiB frame; see the C comment at the call site).
    raise_memlock_limit();

    // 0. Yield VFIO if the background hardware/LED daemon holds the device.
    stop_led_daemon();
    unsafe { libc::usleep(150000) };

    // 0b. If another user's engine or LED keeper holds the card, ask it to
    // release it; a busy card is retried for a few seconds below.
    if let Ok((id, _group)) = gc573_vfio_resolve(pci_addr.as_deref()) {
        card_id = id;
    }
    if !card_id.is_empty() {
        unsafe { handoff_claim(argv.as_ptr(), &card_id, handoff_resume) };
    }

    // 1. Initialize the VFIO interface.
    let mut ret = match gc573_vfio_init(&mut ctx, pci_addr.as_deref()) {
        Ok(()) => 0,
        Err(e) => e,
    };
    if ret == -libc::EBUSY && !card_id.is_empty() {
        pr_info!("Capture card is busy; waiting for its owner to answer");
        for _ in 0..20 {
            unsafe { libc::usleep(250000) };
            ret = unsafe { handoff_claim(argv.as_ptr(), &card_id, handoff_resume) };
            if ret != -libc::ENOENT && ret != -libc::EAGAIN {
                break;
            }
        }
        ret = match gc573_vfio_init(&mut ctx, pci_addr.as_deref()) {
            Ok(()) => 0,
            Err(e) => e,
        };
    }
    if ret < 0 {
        eprintln!("[ERROR] Failed to initialize VFIO: {}", ret);
        eprintln!("Ensure device is bound to vfio-pci:");
        eprintln!("  sudo ./tools/opengc573-userd/vfio_pci_bind.sh --bind");
        return 1;
    }

    // 1b. From here on another user may ask for the card.
    let mut handoff: Option<HandoffHolder> = None;
    if !card_id.is_empty() {
        let node = format!("/dev/vfio/{}", ctx.iommu_group);
        let served = HandoffHolder::new(&card_id, HandoffRole::Engine).and_then(|mut h| {
            h.set_callback(Arc::new(|| handoff_request_cb(null_mut())));
            h.serve_with_node(Some(&node)).map(|_| h)
        });
        match served {
            Ok(h) => handoff = Some(h),
            Err(_) => {
                pr_warn!("Handoff listener unavailable; other users cannot take over the card");
            }
        }
    }

    // 2. Initialize FPGA bridge, rails, HDMI link, and assert HPD.
    let Some(bar0) = ctx_bar0(&ctx) else {
        eprintln!("[ERROR] FPGA/bridge init failed: {}", -libc::EINVAL);
        drop(handoff);
        gc573_vfio_cleanup(&mut ctx);
        return 1;
    };
    if let Err(e) = hw_init(bar0) {
        eprintln!("[ERROR] FPGA/bridge init failed: {}", e);
        drop(handoff);
        gc573_vfio_cleanup(&mut ctx);
        return 1;
    }

    // 2b. Apply the selected LED mode and start the worker immediately so
    // the card never sits in the unprogrammed red-blink state during the
    // ~3 seconds of HDMI receiver init and EDID handshake.
    apply_led_initial(bar0);
    if !unsafe { start_led_worker(&mut ctx as *mut Gc573VfioCtx) } {
        pr_warn!("LED worker thread failed to start");
    }

    // 3. Bring up the IT6664 splitter first: the source only sees the
    // splitter's upstream EDID/HPD, so this must happen before the IT6805
    // can lock to TX1.
    if let Err(e) = it6664::init(bar0) {
        eprintln!("[ERROR] IT6664 init failed: {}", e);
        stop_led_worker();
        drop(handoff);
        gc573_vfio_cleanup(&mut ctx);
        return 1;
    }

    // 3b. Select the EDID profile before the IT6805 init programs the DDC
    // RAM and releases its HPD; an unusable profile falls back to default.
    if edid_select(Some(edid_spec), None).is_err() {
        eprintln!(
            "[EDID] Unknown or unusable profile '{}'; using default",
            edid_spec
        );
        let _ = edid_select(Some(GC573_EDID_PROFILE_DEFAULT), None);
    }
    println!("[EDID] Profile: {}", edid_active_name());
    BITSTREAM_ENABLED.store(edid_advertises_bitstream(), Ordering::Relaxed);
    if BITSTREAM_ENABLED.load(Ordering::Relaxed) {
        println!("[AUDIO] EDID advertises AC-3/DTS; bitstream auto-detection enabled.");
    }

    // 4. Initialize the IT6805 HDMI 2.0 receiver.
    if let Err(e) = it6805::init(bar0) {
        eprintln!("[ERROR] IT6805 init failed: {}", e);
        stop_led_worker();
        drop(handoff);
        gc573_vfio_cleanup(&mut ctx);
        return 1;
    }

    // 4b. Program the selected profile explicitly before the source-facing
    // HDMI handshake is released (no-op when init already latched it).
    let active_name = edid_active_name();
    let ret = program_edid_by_name(bar0, Some(&active_name), None);
    if ret < 0 {
        eprintln!("[ERROR] EDID programming failed: {}", ret);
        stop_led_worker();
        drop(handoff);
        gc573_vfio_cleanup(&mut ctx);
        return 1;
    }

    // 5. Power TX1, publish the upstream EDID and release source HPD.
    if let Err(e) = it6664::enable_source(bar0) {
        eprintln!("[ERROR] IT6664 source enable failed: {}", e);
        stop_led_worker();
        drop(handoff);
        gc573_vfio_cleanup(&mut ctx);
        return 1;
    }

    // 6. Setup MSI interrupt via eventfd (video DMA completion).
    if gc573_vfio_setup_msi(&mut ctx).is_err() {
        pr_warn!("Interrupt setup failed; falling back to IRQ polling");
    }

    // Set the application identity before SDL initializes its video and
    // audio backends; PipeWire/PulseAudio read their properties when the
    // first stream is created.
    apply_app_identity();

    if PARENT_WINID.load(Ordering::Relaxed) == 0 {
        if let Some(v) = std::env::var_os("EVERLIVE_PARENT_WINID") {
            let s = v.to_string_lossy();
            if !s.is_empty() {
                PARENT_WINID.store(c_strtoul0(&s), Ordering::Relaxed);
            }
        }
    }
    if PARENT_WINID.load(Ordering::Relaxed) != 0 {
        // SAFETY: static NUL-terminated strings; setenv copies them.
        unsafe {
            SDL_SetHint(
                SDL_HINT_VIDEODRIVER.as_ptr() as *const c_char,
                b"x11\0".as_ptr() as *const c_char,
            );
            libc::setenv(
                b"SDL_VIDEODRIVER\0".as_ptr() as *const c_char,
                b"x11\0".as_ptr() as *const c_char,
                1,
            );
        }
    }

    // 8. Initialize SDL2 (video only when a window is requested).
    let sdl_flags = if HEADLESS.load(Ordering::Relaxed) {
        SDL_INIT_TIMER
    } else {
        SDL_INIT_VIDEO | SDL_INIT_TIMER
    };
    if unsafe { SDL_Init(sdl_flags) } < 0 {
        eprintln!("[ERROR] SDL_Init failed: {}", unsafe { sdl_error_string() });
        drop(handoff);
        gc573_vfio_cleanup(&mut ctx);
        return 1;
    }

    // Audio is optional: a missing or broken audio backend must never
    // prevent the verified video path from running.
    if unsafe { SDL_InitSubSystem(SDL_INIT_AUDIO) } == 0 {
        audio.sdl_ready = true;
    } else {
        println!(
            "[AUDIO] SDL audio unavailable ({}); continuing video-only",
            unsafe { sdl_error_string() }
        );
    }

    // Build the capture ring once for the whole session. C's create can
    // fail on ring allocation and warns; the Rust Framegen::new is
    // infallible (allocation failure aborts like any Vec), so the warn
    // path is unrepresentable here.
    {
        let cfg = *fg_config();
        let fg = Framegen::new(Some(&cfg));
        fg.set_frame_filter(Some(Box::new(framegen_frame_filter)));
        // Publish readiness immediately, even before the window opens.
        let probe = probe_system();
        fg.set_probe(&probe);
        *FRAMEGEN_LOCK.lock().unwrap_or_else(|e| e.into_inner()) =
            Some(FramegenCell(std::sync::Arc::new(fg)));
    }

    if !HEADLESS.load(Ordering::Relaxed)
        && unsafe { presentation_open(&mut window, &mut renderer, &mut texture, 0, 0) } < 0
    {
        eprintln!("[ERROR] Presentation setup failed");
        unsafe { SDL_Quit() };
        drop(handoff);
        gc573_vfio_cleanup(&mut ctx);
        return 1;
    }
    texture = null_mut();

    // Open the optional v4l2loopback sink. Frames are written from the
    // preview ring, so the sink works with or without an SDL window.
    if let Some(dev) = v4l2_device.as_deref() {
        if v4l2_sink_open_guarded(dev) < 0 {
            eprintln!("[ERROR] V4L2 loopback sink unavailable ({}).", dev);
            eprintln!("        Create it with: sudo modprobe v4l2loopback video_nr=10 card_label=\"EverLive Capture\" exclusive_caps=0");
            // C also NULLs renderer/window here; the process returns 1
            // immediately after, so the assignments are dead in both.
            unsafe {
                if !renderer.is_null() {
                    SDL_DestroyRenderer(renderer);
                }
                if !window.is_null() {
                    SDL_DestroyWindow(window);
                }
                SDL_Quit();
            }
            drop(handoff);
            gc573_vfio_cleanup(&mut ctx);
            return 1;
        }
    }

    // Map the two HDMI audio ping-pong buffers (96 KB total). C mallocs
    // and checks for NULL; try_reserve mirrors the failure path (a failed
    // reservation leaves the Vec empty, like a NULL scratch pointer).
    if audio.sdl_ready {
        // try_reserve (not vec![0; N]) preserves C's malloc-failure path:
        // an allocation failure must degrade to video-only, not abort.
        #[allow(clippy::slow_vector_initialization)]
        let mut scratch: Vec<u8> = Vec::new();
        if scratch.try_reserve_exact(AUDIO_SCRATCH_BYTES).is_ok() {
            scratch.resize(AUDIO_SCRATCH_BYTES, 0);
            audio.playback.scratch = scratch;
        } else {
            pr_warn!("Audio scratch allocation failed; continuing video-only");
            audio.sdl_ready = false;
        }
    }
    if audio.sdl_ready {
        // See the scratch buffer above: try_reserve keeps C's failure path.
        #[allow(clippy::slow_vector_initialization)]
        let mut buf: Vec<u8> = Vec::new();
        match buf.try_reserve_exact(AUDIO_BITSTREAM_BYTES) {
            Ok(()) => {
                buf.resize(AUDIO_BITSTREAM_BYTES, 0);
                audio.bitstream_buf = buf;
            }
            Err(_) => {
                pr_warn!("Bitstream scratch allocation failed; compressed audio stays muted")
            }
        }
    }
    if audio.dma.init(&mut ctx, bar0).is_ok() {
        audio.dma_ready = true;
        // C stores ctx in dma->vfio at init; the Rust AudioStream reaches
        // the context through this raw pointer (see set_ctx docs).
        audio.set_ctx(&mut ctx as *mut Gc573VfioCtx);
        if audio.audio_worker_start().is_err() {
            pr_warn!("Audio worker thread failed; using render-loop DMA polling");
        } else {
            pr_info!("Audio worker: draining DMA every {} ms", AUDIO_DMA_POLL_MS);
        }
        pr_info!(
            "Audio: playback layout {} (--audio-channels)",
            audio_channel_mode_name(audio_channel_mode_get())
        );
    } else {
        pr_warn!("Audio DMA mapping failed; continuing video-only");
    }

    if HEADLESS.load(Ordering::Relaxed) {
        println!("[*] Userspace streamer active (headless). Send SIGINT/SIGTERM to exit.");
    } else {
        println!(
            "[*] Userspace streamer active. Press 'q' or ESC to exit, F1 for the hotkey list,"
        );
        println!(
            "    'f' fullscreen, 'a' aspect, '1'/'l' scaling, 'p' OSD top/bottom, Tab/'o' OSD,"
        );
        println!("    '↑'/'↓'/'+'/'-' volume, 'm' mute, 'g' frame generation.");
        let cfg = *fg_config();
        println!(
            "[OSD] Start: fullscreen={} vsync={} aspect={} scale={} overlay={} pos={} framegen={} flow={}% perf={}",
            on_off(FULLSCREEN.load(Ordering::Relaxed)),
            on_off(VSYNC.load(Ordering::Relaxed)),
            aspect_name(aspect_from_i32(ASPECT.load(Ordering::Relaxed))),
            scale_name(scale_from_i32(SCALE_MODE.load(Ordering::Relaxed))),
            on_off(OSD_ENABLED.load(Ordering::Relaxed)),
            osd_pos_name(osd_pos_from_i32(OSD_POS.load(Ordering::Relaxed))),
            framegen_mode_name(cfg.mode),
            (cfg.flow_scale * 100.0f32 + 0.5f32) as i32,
            on_off(cfg.perf_mode)
        );
        quicknav_sync_cursor();
    }
    let sink = v4l2_sink_state();
    if sink.fd_open {
        println!("[V4L2] Loopback output active on {}", sink.path);
    }
    unsafe {
        render_standby(
            window,
            renderer,
            Some("EverLive — Waiting for HDMI signal..."),
        )
    };

    // Open the control socket last: every earlier failure path returns
    // before this point, so the socket never outlives a half-initialized
    // engine. A failure here is non-fatal (except security errors).
    if !ipc_disabled {
        let mut ipc_target: Option<String> = ipc_socket_override.clone();
        let iso_one = std::env::var("EVERLIVE_CARD_ISOLATE")
            .map(|v| v == "1")
            .unwrap_or(false);
        if ipc_target.is_none()
            && std::env::var_os("EVERLIVE_SOCKET").is_none()
            && std::env::var_os("EVERLIVE_CONTROL_SOCKET").is_none()
            && iso_one
        {
            let mut buf = vec![0u8; IPC_PATH_MAX];
            if ipc_resolve_card_socket_path("gc573", Some(ctx.pci_addr_str()), &mut buf) == 0 {
                ipc_target = Some(buf_str(&buf));
            }
        }
        let ipc_ret = match ipc_start(env!("EVERLIVE_ENGINE_VERSION"), ipc_target.as_deref()) {
            Ok(()) => 0,
            Err(e) => e,
        };
        if ipc_ret < 0 {
            if ipc_is_security_error(ipc_ret) {
                let mut msg = [0u8; 512];
                ipc_describe_error(ipc_ret, "", &mut msg);
                pr_warn!("{}", buf_str(&msg));
                drop(handoff);
                return 1;
            }
            pr_warn!(
                "IPC control socket unavailable ({}); continuing without remote control",
                strerror_str(-ipc_ret)
            );
        }
    }

    if let Some(tap_node) = audio_tap_node.as_deref() {
        let mut tap_target = tap_node.to_string();
        let iso_one = std::env::var("EVERLIVE_CARD_ISOLATE")
            .map(|v| v == "1")
            .unwrap_or(false);
        if audio_tap_use_default && iso_one {
            let mut buf = [0u8; 96];
            if card_audio_tap_name("gc573", Some(ctx.pci_addr_str()), &mut buf).is_ok() {
                tap_target = buf_str(&buf);
            }
        }
        let tap_ret = audio_tap_start(Some(&tap_target));
        if tap_ret < 0 {
            pr_warn!(
                "Audio tap unavailable ({}); continuing without it",
                strerror_str(-tap_ret)
            );
        }
    }

    match camera_start(Some(ctx.pci_addr_str()), shm_override.as_deref()) {
        Ok(()) => pr_info!("Virtual camera frame store: /dev/shm{}", camera_shm_name()),
        Err(_) => pr_warn!("Virtual camera frame store unavailable; continuing without it"),
    }

    let mut last_stats = now_ms();
    let mut last_stats_us = now_us();
    let mut last_status_poll: u64 = 0;
    let mut last_service: u64 = 0;
    LOOP_START_MS.store(now_ms(), Ordering::Relaxed);

    let mut resume_mono_prev = clock_now(libc::CLOCK_MONOTONIC);
    let mut resume_boot_prev = clock_now(libc::CLOCK_BOOTTIME);
    let mut last_resume_check_ms = now_ms();
    let mut resume_pending = false;
    let mut resume_quiesced = false;
    let mut resume_retry_at_ms: u64 = 0;
    let mut resume_attempts: u32 = 0;
    // C keeps resume_ctl.worker_was_running across loop iterations; the
    // Rust ResumeCtx is rebuilt per use, so the flag lives here.
    let mut resume_worker_was_running = false;
    // C `static int s_fg_freeze` in the 'b' hotkey handler.
    let mut fg_freeze = false;

    while RUNNING.load(Ordering::Relaxed) != 0 {
        if !window.is_null()
            && PARENT_WINID.load(Ordering::Relaxed) != 0
            && !HEADLESS.load(Ordering::Relaxed)
        {
            unsafe {
                embed_window_sync_size(window);
                embed_poll_pointer(window);
            }
        }

        // SAFETY: zeroed is a valid SDL_Event (all-zero padding);
        // SDL_PollEvent overwrites it with a real event on success.
        let mut event: SDL_Event = unsafe { std::mem::zeroed() };
        while unsafe { SDL_PollEvent(&mut event) } != 0 {
            // SAFETY: SDL_PollEvent filled `event` with an event whose
            // `type_` discriminant selects the active union member; every
            // read below matches that discriminant, exactly like C.
            let etype = unsafe { event.type_ };
            let parent = PARENT_WINID.load(Ordering::Relaxed);

            if parent != 0
                && (etype == SDL_MOUSEBUTTONDOWN
                    || etype == SDL_MOUSEBUTTONUP
                    || etype == SDL_MOUSEMOTION)
            {
                continue;
            }
            if unsafe { osd_handle_mouse(window, &event) } {
                continue;
            }
            if etype == SDL_WINDOWEVENT {
                let wevent = unsafe { event.window.event };
                if wevent == SDL_WINDOWEVENT_LEAVE {
                    osd_set_hover(OsdAction::None);
                }
                if wevent == SDL_WINDOWEVENT_FOCUS_GAINED && parent != 0 {
                    unsafe { embed_revert_focus(window) };
                }
            } else if etype == SDL_MOUSEBUTTONDOWN && parent != 0 {
                unsafe { embed_revert_focus(window) };
                let (clicks, button) = unsafe { (event.button.clicks, event.button.button) };
                if clicks == 2 && button == SDL_BUTTON_LEFT {
                    println!("[HUB] TOGGLE_FULLSCREEN");
                    flush_stdout();
                    unsafe { embed_forward_key(window, std::ptr::null(), XK_F) };
                }
            } else if etype == SDL_QUIT {
                if TRACE_MODE.load(Ordering::Relaxed) && streaming {
                    TRACE_REQUESTED.store(true, Ordering::Relaxed);
                }
                RUNNING.store(0, Ordering::Relaxed);
            } else if etype == SDL_KEYDOWN && !HEADLESS.load(Ordering::Relaxed) {
                let (sym, kmod, repeat) = unsafe {
                    (
                        event.key.keysym.sym,
                        event.key.keysym.mod_,
                        event.key.repeat,
                    )
                };
                if POPUP_OPEN.load(Ordering::Relaxed) && sym == SDLK_ESCAPE {
                    osd_close_popup();
                    continue;
                }
                if sym == SDLK_ESCAPE {
                    // First Esc only dismisses the help card.
                    if HELP_OVERLAY.load(Ordering::Relaxed) {
                        HELP_OVERLAY.store(false, Ordering::Relaxed);
                        println!("[OSD] Help overlay: off");
                        flush_stdout();
                    } else if parent != 0 {
                        // Embedded in Qt host: Esc exits Cinema Fullscreen
                        // instead of killing the stream.
                        println!("[HUB] EXIT_FULLSCREEN");
                        flush_stdout();
                        unsafe { embed_forward_key(window, &event, XK_ESCAPE) };
                    } else {
                        if TRACE_MODE.load(Ordering::Relaxed) && streaming {
                            TRACE_REQUESTED.store(true, Ordering::Relaxed);
                        }
                        RUNNING.store(0, Ordering::Relaxed);
                    }
                } else if sym == SDLK_Q {
                    if parent != 0 {
                        // Embedded in Qt host: 'q' exits Cinema Fullscreen
                        // instead of killing the background engine.
                        println!("[HUB] EXIT_FULLSCREEN");
                        flush_stdout();
                        unsafe { embed_forward_key(window, &event, XK_ESCAPE) };
                    } else {
                        if TRACE_MODE.load(Ordering::Relaxed) && streaming {
                            TRACE_REQUESTED.store(true, Ordering::Relaxed);
                        }
                        RUNNING.store(0, Ordering::Relaxed);
                    }
                } else if sym == SDLK_T && TRACE_MODE.load(Ordering::Relaxed) && streaming {
                    TRACE_REQUESTED.store(true, Ordering::Relaxed);
                    RUNNING.store(0, Ordering::Relaxed);
                } else if sym == SDLK_F || sym == SDLK_F11 {
                    if parent != 0 {
                        // Embedded in Qt host: let Qt toggle Cinema Fullscreen.
                        println!("[HUB] TOGGLE_FULLSCREEN");
                        flush_stdout();
                        unsafe { embed_forward_key(window, &event, XK_F) };
                    } else {
                        let flags = unsafe { SDL_GetWindowFlags(window) };
                        let enable = (flags & SDL_WINDOW_FULLSCREEN_DESKTOP) == 0;
                        unsafe {
                            SDL_SetWindowFullscreen(
                                window,
                                if enable {
                                    SDL_WINDOW_FULLSCREEN_DESKTOP
                                } else {
                                    0
                                },
                            )
                        };
                        println!("[OSD] Fullscreen: {}", on_off(enable));
                        flush_stdout();
                    }
                } else if parent != 0 {
                    // Forward any other hotkeys (M, Tab, G, Ctrl+R, ...) to
                    // the Qt parent window.
                    unsafe { embed_forward_key(window, &event, NO_SYMBOL) };
                } else if sym == SDLK_A {
                    let next = (ASPECT.load(Ordering::Relaxed) + 1) % STREAM_ASPECT_COUNT;
                    ASPECT.store(next, Ordering::Relaxed);
                    println!("[OSD] Aspect: {}", aspect_name(aspect_from_i32(next)));
                    flush_stdout();
                    set_window_title(
                        window,
                        &format!("EverLive — Aspect: {}", aspect_name(aspect_from_i32(next))),
                    );
                } else if sym == SDLK_P {
                    let next = (OSD_POS.load(Ordering::Relaxed) + 1) % OSD_POS_COUNT;
                    OSD_POS.store(next, Ordering::Relaxed);
                    osd_position_changed();
                    println!("[OSD] Position: {}", osd_pos_name(osd_pos_from_i32(next)));
                    flush_stdout();
                } else if sym == SDLK_H {
                    let enabled = !HDR_ENABLED.load(Ordering::Relaxed);
                    HDR_ENABLED.store(enabled, Ordering::Relaxed);
                    hdr_apply(&current_sig, have_signal);
                    println!(
                        "[HDR] Tonemapping: {}",
                        if enabled { "auto" } else { "bypass" }
                    );
                    flush_stdout();
                } else if sym == SDLK_G {
                    framegen_cycle_mode();
                } else if sym == SDLK_L || sym == SDLK_1 {
                    let next = (SCALE_MODE.load(Ordering::Relaxed) + 1) % STREAM_SCALE_COUNT;
                    SCALE_MODE.store(next, Ordering::Relaxed);
                    println!("[SCALE] Scaling: {}", scale_name(scale_from_i32(next)));
                    flush_stdout();
                    set_window_title(
                        window,
                        &format!("EverLive — Scaling: {}", scale_name(scale_from_i32(next))),
                    );
                } else if sym == SDLK_TAB || sym == SDLK_I {
                    let enabled = !OSD_ENABLED.load(Ordering::Relaxed);
                    OSD_ENABLED.store(enabled, Ordering::Relaxed);
                    STATS_HOVER_ACTION.store(osd_action::NONE, Ordering::Relaxed);
                    STATS_DIRTY.store(true, Ordering::Relaxed);
                    osd_card_invalidate();
                    println!("[OSD] Performance HUD: {}", on_off(enabled));
                    flush_stdout();
                    toast_trigger(if enabled {
                        b"Performance HUD: On\0".as_ptr() as *const c_char
                    } else {
                        b"Performance HUD: Off\0".as_ptr() as *const c_char
                    });
                } else if sym == SDLK_Z && (kmod & KMOD_ALT) != 0 {
                    if quicknav_is_active() {
                        quicknav_hide();
                        toast_trigger(b"Quick Nav: Off\0".as_ptr() as *const c_char);
                    } else {
                        quicknav_force();
                        toast_trigger(b"Quick Nav: On\0".as_ptr() as *const c_char);
                    }
                } else if sym == SDLK_S || sym == SDLK_F10 {
                    let enabled = !OSD_ENABLED.load(Ordering::Relaxed);
                    OSD_ENABLED.store(enabled, Ordering::Relaxed);
                    unsafe { SDL_ShowCursor(if enabled { SDL_ENABLE } else { SDL_DISABLE }) };
                    println!(
                        "[OSD] Streamer mode: {} (cursor {})",
                        if enabled { "off" } else { "on" },
                        if enabled { "visible" } else { "hidden" }
                    );
                    flush_stdout();
                } else if sym == SDLK_F1 || sym == SDLK_QUESTION {
                    let enabled = !HELP_OVERLAY.load(Ordering::Relaxed);
                    HELP_OVERLAY.store(enabled, Ordering::Relaxed);
                    println!("[OSD] Help overlay: {}", on_off(enabled));
                    flush_stdout();
                } else if sym == SDLK_V && repeat == 0 {
                    update_native_ext(-1, -1.0, -1, 1, -1);
                    toast_trigger(b"A/B Bypass: Original\0".as_ptr() as *const c_char);
                } else if sym == SDLK_B && repeat == 0 {
                    fg_freeze = !fg_freeze;
                    update_native_ext(-1, -1.0, -1, -1, fg_freeze as i32);
                    toast_trigger(if fg_freeze {
                        b"Frame Frozen\0".as_ptr() as *const c_char
                    } else {
                        b"Frame Live\0".as_ptr() as *const c_char
                    });
                } else if sym == SDLK_M {
                    unsafe { audio_hotkey_toggle_mute(window) };
                } else if sym == SDLK_UP || sym == SDLK_PLUS || sym == SDLK_KP_PLUS {
                    unsafe { audio_hotkey_set_gain(0.05, window) };
                } else if sym == SDLK_DOWN || sym == SDLK_MINUS || sym == SDLK_KP_MINUS {
                    unsafe { audio_hotkey_set_gain(-0.05, window) };
                }
            } else if etype == SDL_KEYUP {
                let sym = unsafe { event.key.keysym.sym };
                if sym == SDLK_V {
                    update_native_ext(-1, -1.0, -1, 0, -1);
                }
                if parent != 0 {
                    unsafe { embed_forward_key(window, &event, NO_SYMBOL) };
                }
            }
        }
        quicknav_tick();
        quicknav_sync_cursor();
        if RUNNING.load(Ordering::Relaxed) == 0 {
            break;
        }

        let mut now = now_ms();

        if !resume_pending && now - last_resume_check_ms >= 250 {
            let mono_now = clock_now(libc::CLOCK_MONOTONIC);
            let boot_now = clock_now(libc::CLOCK_BOOTTIME);
            let mono_delta = timespec_delta_ns(&resume_mono_prev, &mono_now);
            let boot_delta = timespec_delta_ns(&resume_boot_prev, &boot_now);
            resume_mono_prev = mono_now;
            resume_boot_prev = boot_now;
            last_resume_check_ms = now;

            // CLOCK_MONOTONIC stops during suspend while CLOCK_BOOTTIME
            // keeps counting; a boot delta ~2 s larger means the system slept.
            if boot_delta > mono_delta + 2_000_000_000 {
                pr_info!(
                    "System resume detected (slept ~{} ms); reinitialising capture",
                    (boot_delta - mono_delta) / 1_000_000
                );
                resume_pending = true;
                resume_quiesced = false;
                resume_retry_at_ms = 0;
                resume_attempts = 0;
            }
        }

        if resume_pending {
            if !resume_quiesced {
                pr_info!("Quiescing capture for resume recovery");
                {
                    let mut rc = ResumeCtx {
                        vfio: &mut ctx,
                        video: &mut video,
                        audio: &mut audio,
                        pci_addr: pci_addr.as_deref(),
                        edid_spec: Some(edid_spec),
                        video_ready: &mut video_ready,
                        worker_was_running: resume_worker_was_running,
                    };
                    resume_quiesce(&mut rc);
                    resume_worker_was_running = rc.worker_was_running;
                }
                streaming = false;
                have_signal = false;
                video_ready = false;
                signal_lost_hits = 0;
                rate_probe_after_scdt = false;
                current_sig = VideoSignal::default();
                watch = SignalWatch::default();
                output_width = 0;
                output_height = 0;
                if !texture.is_null() {
                    unsafe { SDL_DestroyTexture(texture) };
                    texture = null_mut();
                }
                camera_reset();
                unsafe {
                    render_standby(
                        window,
                        renderer,
                        Some("EverLive — Recovering after system resume..."),
                    )
                };
                resume_quiesced = true;
                resume_retry_at_ms = now;
            }

            if now >= resume_retry_at_ms {
                resume_attempts += 1;
                pr_info!("Resume hardware reinit attempt {}", resume_attempts);
                let resume_ret = {
                    let mut rc = ResumeCtx {
                        vfio: &mut ctx,
                        video: &mut video,
                        audio: &mut audio,
                        pci_addr: pci_addr.as_deref(),
                        edid_spec: Some(edid_spec),
                        video_ready: &mut video_ready,
                        worker_was_running: resume_worker_was_running,
                    };
                    resume_reinit(&mut rc)
                };
                if resume_ret == 0 {
                    pr_info!("Resume hardware reinitialised");
                    resume_pending = false;
                    resume_quiesced = false;
                    resume_retry_at_ms = 0;
                    resume_attempts = 0;
                    streaming = false;
                    have_signal = false;
                    video_ready = false;
                    resume_mono_prev = clock_now(libc::CLOCK_MONOTONIC);
                    resume_boot_prev = clock_now(libc::CLOCK_BOOTTIME);
                    last_resume_check_ms = now_ms();
                    last_stats = now_ms();
                    last_stats_us = now_us();
                    last_status_poll = 0;
                    last_service = 0;
                } else {
                    pr_warn!(
                        "Resume hardware reinit failed ({}); retrying in 5 s",
                        resume_ret
                    );
                    resume_retry_at_ms = now_ms() + 5000;
                }
            }

            if resume_pending {
                unsafe { standby_tick(window, renderer) };
                unsafe { SDL_Delay(5) };
                continue;
            }
        }

        // Apply remote mutations on the render thread: SDL, the OSD state
        // and the DMA ring keep a single writer; the control thread only
        // ever appends to the lock-free command ring.
        while ipc_poll_cmd(&mut ipc_cmd) {
            unsafe {
                apply_ipc_command(
                    &ipc_cmd,
                    ctx_bar0(&ctx),
                    window,
                    output_width,
                    output_height,
                    &current_sig,
                    have_signal,
                )
            };
        }

        // mode.set is applied here: window/renderer/texture belong to this
        // thread, and the DMA ring must not be disturbed.
        let request = MODE_REQUEST.swap(0, Ordering::AcqRel);
        if request != 0 {
            with_standby_mut(|st| unsafe {
                switch_output_mode(
                    request == GC573_IPC_MODE_GAMING,
                    &mut window,
                    &mut renderer,
                    &mut texture,
                    st,
                )
            });
            publish_ipc_stats(
                have_signal,
                streaming,
                &current_sig,
                input_width,
                input_height,
                output_width,
                output_height,
                displayed_fps,
                last_frames,
                &video,
                &audio,
            );
        }

        with_standby_mut(|st| unsafe {
            framegen_maybe_rebuild_presentation(
                &mut window,
                &mut renderer,
                &mut texture,
                st,
                output_width,
                output_height,
            )
        });

        now = now_ms();

        // C reads ctx.bar0 directly from here on; it is valid because the
        // resume-recovery path `continue`s above and VFIO teardown happens
        // after the loop. Skip the iteration defensively if it is not.
        let Some(bar0) = ctx_bar0(&ctx) else {
            unsafe { SDL_Delay(5) };
            continue;
        };

        // Cheap signal probe: reads status, the latched timing registers
        // and the AVI InfoFrame. The pixel-clock sample is only taken when
        // a candidate change is already pending or SCDT just re-locked.
        if now - last_status_poll
            >= if streaming {
                STATUS_POLL_STREAM_MS
            } else {
                STATUS_POLL_WAIT_MS
            }
        {
            last_status_poll = now;

            // Keep the splitter RX-lock and AVMute release serviced.
            if !streaming || now - last_service >= STATUS_SERVICE_MS {
                last_service = now;
                let _ = it6664::poll(bar0, None);
                if streaming {
                    let _ = it6805::unmute(bar0);
                }
            }

            if streaming {
                let mut probe = VideoSignal::default();
                let kind = if watch.active || rate_probe_after_scdt {
                    SignalProbe::Rate
                } else {
                    SignalProbe::Timing
                };

                // The rate probe blocks for ~24 ms; pull any completed
                // audio period into the SDL queue first so playback has
                // the full cushion while the measurement runs.
                if kind == SignalProbe::Rate && !audio.worker_started.load(Ordering::Acquire) {
                    audio.audio_drain_dma();
                    audio.last_dma_poll = now;
                }

                let ret = match it6805::poll_signal_ex(bar0, &mut probe, kind) {
                    Ok(()) => 0,
                    Err(e) => e,
                };
                if kind == SignalProbe::Rate {
                    rate_probe_after_scdt = false;
                }
                if ret < 0 {
                    pr_warn!("IT6805 signal probe failed: {}", ret);
                } else if !probe.scdt_locked {
                    // Sources briefly drop SCDT while changing modes. Keep
                    // the current DMA running for one more probe so a hot
                    // switch does not turn into a full stop/restart.
                    signal_lost_hits += 1;
                    rate_probe_after_scdt = true;
                    if signal_lost_hits >= SIGNAL_CHANGE_HITS {
                        println!("[VIDEO] HDMI signal lost; stopping capture.");
                        ced_reset();
                        audio.audio_stop_capture();
                        if let Err(e) = it6805::audio_disable(bar0) {
                            pr_warn!("IT6805 audio disable failed: {}", e);
                        }
                        preview_stop();
                        video.stop_timeout(&ctx, VIDEO_STOP_HOT_MS as u32);
                        streaming = false;
                        have_signal = false;
                        signal_lost_hits = 0;
                        current_sig = VideoSignal::default();
                        watch = SignalWatch::default();
                        output_width = 0;
                        output_height = 0;
                        if !texture.is_null() {
                            unsafe { SDL_DestroyTexture(texture) };
                            texture = null_mut();
                        }
                        unsafe {
                            render_standby(
                                window,
                                renderer,
                                Some("EverLive — Signal lost, waiting..."),
                            )
                        };
                    }
                } else if probe.width == 0 || probe.height == 0 {
                    // Timing register snapshot not ready; retry next poll.
                } else {
                    signal_lost_hits = 0;
                    if !probe.avi_valid {
                        probe.colorspace = current_sig.colorspace;
                    }

                    if watch_update(&mut watch, &current_sig, &probe) {
                        let reconfigure_start = now_ms();
                        let mut fresh = VideoSignal::default();
                        watch = SignalWatch::default();

                        // Silence audio before the full 175 ms measurement;
                        // the preview thread keeps draining video DMA.
                        audio.audio_stop_capture();
                        tune_link_eq(bar0);
                        let ret = match it6805::poll_signal(bar0, &mut fresh) {
                            Ok(()) => 0,
                            Err(e) => e,
                        };
                        if ret < 0 || !signal_usable(&fresh) {
                            println!("[VIDEO] Signal vanished during re-measurement; waiting.");
                            preview_stop();
                            video.stop_timeout(&ctx, VIDEO_STOP_HOT_MS as u32);
                            streaming = false;
                            have_signal = false;
                            current_sig = VideoSignal::default();
                            output_width = 0;
                            output_height = 0;
                            if !texture.is_null() {
                                unsafe { SDL_DestroyTexture(texture) };
                                texture = null_mut();
                            }
                            unsafe {
                                render_standby(
                                    window,
                                    renderer,
                                    Some("EverLive — Signal lost, waiting..."),
                                )
                            };
                        } else if have_signal && signal_parameters_equal(&fresh, &current_sig, true)
                        {
                            pr_info!("Signal probe was transient; continuing current mode");
                            audio.stream_reset_audio();
                        } else {
                            println!(
                                "[VIDEO] Signal change: {}x{}{} @ {}.{:02} Hz, {} -> {}x{}{} @ {}.{:02} Hz, {}",
                                current_sig.width,
                                current_sig.height,
                                if current_sig.interlaced { "i" } else { "p" },
                                current_sig.frame_rate_x100 / 100,
                                current_sig.frame_rate_x100 % 100,
                                colorspace_name(current_sig.colorspace),
                                fresh.width,
                                fresh.height,
                                if fresh.interlaced { "i" } else { "p" },
                                fresh.frame_rate_x100 / 100,
                                fresh.frame_rate_x100 % 100,
                                colorspace_name(fresh.colorspace)
                            );

                            preview_stop();
                            video.stop_timeout(&ctx, VIDEO_STOP_HOT_MS as u32);
                            let (mut new_out_w, mut new_out_h, mut new_buffers) =
                                (0u32, 0u32, 0u32);
                            let mut ret = match compute_output_and_buffers(&fresh) {
                                Ok((w, h, b)) => {
                                    new_out_w = w;
                                    new_out_h = h;
                                    new_buffers = b;
                                    0
                                }
                                Err(e) => e,
                            };
                            if ret == 0 {
                                ret = configure_and_start(
                                    &mut ctx,
                                    &mut video,
                                    &mut video_ready,
                                    &mut fresh,
                                    new_out_w,
                                    new_out_h,
                                    new_buffers,
                                );
                            }
                            if ret == 0 && !HEADLESS.load(Ordering::Relaxed) {
                                ret = unsafe {
                                    ensure_texture(renderer, &mut texture, new_out_w, new_out_h)
                                };
                            }
                            if ret == 0 && v4l2_sink_path_set() {
                                let _ =
                                    v4l2_sink_configure_guarded(new_out_w, new_out_h, Some(&fresh));
                            }
                            if ret == 0 {
                                let channels = video.num_channels;
                                ret = unsafe {
                                    preview_start(
                                        &mut video as *mut Video,
                                        &mut ctx as *mut Gc573VfioCtx,
                                        new_out_w as usize * new_out_h as usize * 2,
                                        channels,
                                    )
                                };
                            }

                            if ret < 0 {
                                if ret != -libc::ENOMEM {
                                    pr_err!("Hot switch failed: {}", ret);
                                }
                                video.stop_timeout(&ctx, VIDEO_STOP_HOT_MS as u32);
                                streaming = false;
                                have_signal = false;
                                current_sig = VideoSignal::default();
                                output_width = 0;
                                output_height = 0;
                                if !texture.is_null() {
                                    unsafe { SDL_DestroyTexture(texture) };
                                    texture = null_mut();
                                }
                                let msg = if ret == -libc::ENOMEM {
                                    "EverLive — Native mode exceeds RLIMIT_MEMLOCK"
                                } else {
                                    "EverLive — Hot switch failed, waiting..."
                                };
                                unsafe { render_standby(window, renderer, Some(msg)) };
                            } else {
                                streaming = true;
                                have_signal = true;
                                EVER_STREAMED.store(true, Ordering::Relaxed);
                                rate_probe_after_scdt = false;
                                output_width = new_out_w;
                                output_height = new_out_h;
                                video_aspect = display_aspect_for_signal(&fresh);
                                input_width = fresh.width;
                                input_height = fresh.height;
                                input_rate_x100 = fresh.frame_rate_x100;
                                // C: current_sig = fresh (struct copy) — the
                                // move happens after the last read of fresh.
                                current_sig = fresh;
                                framegen_set_source_hz(input_rate_x100);
                                framegen_sync_pacer();
                                last_frames = video.frames.load(Ordering::Relaxed);
                                last_stats = now_ms();
                                last_stats_us = now_us();
                                audio.stream_reset_audio();
                                println!(
                                    "[VIDEO] Hot switch completed in {} ms",
                                    now_ms() - reconfigure_start
                                );
                            }
                        }
                    }
                }
            } else {
                let mut light = VideoSignal::default();
                let ret = match it6805::poll_status(bar0, &mut light) {
                    Ok(()) => 0,
                    Err(e) => e,
                };
                if ret < 0 {
                    pr_warn!("IT6805 status poll failed: {}", ret);
                } else if light.scdt_locked {
                    let mut sig = VideoSignal::default();
                    println!("[VIDEO] SCDT locked; measuring input timing...");
                    tune_link_eq(bar0);
                    let ret = match it6805::poll_signal(bar0, &mut sig) {
                        Ok(()) => 0,
                        Err(e) => e,
                    };
                    if ret == 0 && signal_usable(&sig) {
                        let (mut new_out_w, mut new_out_h, mut new_buffers) = (0u32, 0u32, 0u32);
                        let mut ret = match compute_output_and_buffers(&sig) {
                            Ok((w, h, b)) => {
                                new_out_w = w;
                                new_out_h = h;
                                new_buffers = b;
                                0
                            }
                            Err(e) => e,
                        };
                        if ret == 0 {
                            ret = configure_and_start(
                                &mut ctx,
                                &mut video,
                                &mut video_ready,
                                &mut sig,
                                new_out_w,
                                new_out_h,
                                new_buffers,
                            );
                        }
                        if ret == 0 && !HEADLESS.load(Ordering::Relaxed) {
                            ret = unsafe {
                                ensure_texture(renderer, &mut texture, new_out_w, new_out_h)
                            };
                        }
                        if ret == 0 && v4l2_sink_path_set() {
                            let _ = v4l2_sink_configure_guarded(new_out_w, new_out_h, Some(&sig));
                        }
                        if ret == 0 {
                            let channels = video.num_channels;
                            ret = unsafe {
                                preview_start(
                                    &mut video as *mut Video,
                                    &mut ctx as *mut Gc573VfioCtx,
                                    new_out_w as usize * new_out_h as usize * 2,
                                    channels,
                                )
                            };
                        }

                        if ret < 0 {
                            if ret != -libc::ENOMEM {
                                pr_err!("Capture start failed: {}", ret);
                            }
                            video.stop_timeout(&ctx, VIDEO_STOP_HOT_MS as u32);
                            let msg = if ret == -libc::ENOMEM {
                                "EverLive — Native mode exceeds RLIMIT_MEMLOCK"
                            } else {
                                "EverLive — Waiting for HDMI signal..."
                            };
                            unsafe { render_standby(window, renderer, Some(msg)) };
                        } else {
                            streaming = true;
                            have_signal = true;
                            EVER_STREAMED.store(true, Ordering::Relaxed);
                            signal_lost_hits = 0;
                            rate_probe_after_scdt = false;
                            output_width = new_out_w;
                            output_height = new_out_h;
                            video_aspect = display_aspect_for_signal(&sig);
                            input_width = sig.width;
                            input_height = sig.height;
                            input_rate_x100 = sig.frame_rate_x100;
                            // C: current_sig = sig (struct copy) — the move
                            // happens after the last read of sig.
                            current_sig = sig;
                            framegen_set_source_hz(input_rate_x100);
                            framegen_sync_pacer();
                            last_frames = video.frames.load(Ordering::Relaxed);
                            last_stats = now_ms();
                            last_stats_us = now_us();
                            audio.stream_reset_audio();
                        }
                    } else if ret == 0 {
                        pr_warn!(
                            "SCDT set but timing not ready (5V={} {}x{} {} kHz {} Hz)",
                            u32::from(sig.five_volt_present),
                            sig.width,
                            sig.height,
                            sig.pixel_clock_khz,
                            sig.frame_rate_hz
                        );
                    }
                }
            }
        }

        if streaming && preview_stalled() {
            pr_err!(
                "Video DMA stalled; stopping capture. Diagnostic dump:\n  FPGA VIP Status: 0x{:08x} | Res: {} x {} | VIP Ctrl: 0x{:08x} | DDR: 0x{:08x}\n  DMA Control: 0x{:08x} | Channel: 0x{:08x} | IRQ Stat: 0x{:08x} | IRQ En: 0x{:08x}",
                bar0.readl(0x01004),
                bar0.readl(0x01008) & 0xffff,
                bar0.readl(0x0100c) & 0xffff,
                bar0.readl(0x01000),
                bar0.readl(0x0107c),
                bar0.readl(0x00304),
                bar0.readl(0x00300),
                bar0.readl(0x00010),
                bar0.readl(0x0001c)
            );
            preview_stop();
            video.stop_timeout(&ctx, VIDEO_STOP_HOT_MS as u32);
            streaming = false;
            have_signal = false;
            signal_lost_hits = 0;
            current_sig = VideoSignal::default();
            watch = SignalWatch::default();
            output_width = 0;
            output_height = 0;
            audio.audio_stop_capture();
            let _ = it6805::audio_disable(bar0);
            if !texture.is_null() {
                unsafe { SDL_DestroyTexture(texture) };
                texture = null_mut();
            }
            unsafe {
                render_standby(
                    window,
                    renderer,
                    Some("EverLive — DMA stall, reconnecting..."),
                )
            };
        }

        if streaming {
            let mut have_frame = false;
            // The lsfg-vk path is live when a Vulkan SDL_Renderer owns the
            // window and a frame generation mode is selected; the capture
            // ring is then the only frame source for the window.
            let fg_cfg_mode = fg_config().mode;
            let fg_live = !HEADLESS.load(Ordering::Relaxed)
                && !renderer.is_null()
                && framegen_installed()
                && fg_cfg_mode != EVERLIVE_FG_OFF
                && PRESENT_DRIVER.load(Ordering::Relaxed) == PresentDriver::Vulkan as i32;

            // The capture thread only feeds the ring while this path is live.
            FG_FEED.store(if fg_live { 1 } else { 0 }, Ordering::Relaxed);

            // Follow a capture geometry change; cheap no-op when unchanged.
            if fg_live {
                with_framegen(|fg| {
                    if let Some(fg) = fg {
                        let _ = fg.resize(output_width, output_height);
                    }
                });
            }

            // A mode switch (or a failed allocation during a hot switch)
            // leaves texture == NULL; rebuild it from the current geometry.
            if !HEADLESS.load(Ordering::Relaxed)
                && !renderer.is_null()
                && texture.is_null()
                && output_width != 0
                && output_height != 0
            {
                let _ =
                    unsafe { ensure_texture(renderer, &mut texture, output_width, output_height) };
            }

            // The loopback sink runs off the render thread whenever it is
            // not the window's own frame source (Vulkan path and
            // Studio/headless mode); plain OpenGL gaming keeps the cheap
            // synchronous write.
            let want_pump = (fg_live || HEADLESS.load(Ordering::Relaxed)) && v4l2_sink_path_set();
            if want_pump {
                if !v4l2_pump_running() {
                    let _ = v4l2_pump_start(
                        output_width,
                        output_height,
                        output_width as usize * output_height as usize * 2,
                    );
                }
            } else if v4l2_pump_running() {
                v4l2_pump_stop();
            }

            v4l2_update_preview_throttle(fg_live, want_pump);
            unsafe {
                sdl_present_active_frame(
                    window,
                    renderer,
                    texture,
                    &audio,
                    &current_sig,
                    input_width,
                    input_height,
                    input_rate_x100,
                    output_width,
                    output_height,
                    displayed_fps,
                    video_aspect,
                    fg_live,
                    &mut have_frame,
                )
            };
        } else {
            // No live DMA: run the generated standby card at ~30 fps on
            // screen and on the loopback node. The tick throttles itself.
            FG_FEED.store(0, Ordering::Relaxed);
            PREVIEW_KEEPALIVE.store(0, Ordering::Relaxed);
            v4l2_pump_stop();
            unsafe { standby_tick(window, renderer) };
            unsafe { SDL_Delay(5) };
        }

        if streaming {
            now = now_ms();
            if audio.sdl_ready
                && audio.dma_ready
                && now - audio.last_it6805_poll >= AUDIO_IT6805_POLL_MS
            {
                audio.last_it6805_poll = now;
                audio.audio_poll_format(bar0, now);
            }
            if !audio.worker_started.load(Ordering::Acquire)
                && now - audio.last_dma_poll >= AUDIO_DMA_POLL_MS
            {
                audio.last_dma_poll = now;
                audio.audio_drain_dma();
            }
        }

        // Update title stats once per second.
        now = now_ms();
        if now - last_stats >= 1000 {
            let frames = video.frames.load(Ordering::Relaxed);
            let stats_us = now_us();
            let mut fps = 0.0f64;

            // Divide by the exact monotonic interval, not by the rounded
            // millisecond tick (see the C comment at the call site).
            if stats_us > last_stats_us {
                fps = frames.wrapping_sub(last_frames) as f64 * 1_000_000.0
                    / (stats_us - last_stats_us) as f64;
            }
            displayed_fps = fps;

            // Refresh the DRM InfoFrame once per second: an HDR toggle at
            // an unchanged resolution does not trigger a timing probe.
            if streaming && have_signal {
                if it6805::poll_hdr(bar0, &mut current_sig).is_ok() {
                    hdr_apply(&current_sig, true);
                }
            } else {
                hdr_apply(&current_sig, false);
            }
            publish_ipc_stats(
                have_signal,
                streaming,
                &current_sig,
                input_width,
                input_height,
                output_width,
                output_height,
                fps,
                frames,
                &video,
                &audio,
            );

            let title = if streaming {
                let fg_line = framegen_describe();
                let fg_title = if fg_line.is_empty() {
                    String::new()
                } else {
                    format!(" | {}", fg_line)
                };
                let fs_suffix = if !window.is_null()
                    && (unsafe { SDL_GetWindowFlags(window) } & SDL_WINDOW_FULLSCREEN_DESKTOP) != 0
                {
                    " | FS"
                } else {
                    ""
                };
                let title = format!(
                    "EverLive — {}x{}{} @ {}.{:02} Hz -> {}x{} YUYV @ {:.2} FPS | ring {}/{}ch | AR {}{}{}{}",
                    input_width,
                    input_height,
                    if current_sig.interlaced { "i" } else { "p" },
                    input_rate_x100 / 100,
                    input_rate_x100 % 100,
                    output_width,
                    output_height,
                    fps,
                    video.num_buffers,
                    video.num_channels,
                    aspect_name(aspect_from_i32(ASPECT.load(Ordering::Relaxed))),
                    fs_suffix,
                    if VSYNC.load(Ordering::Relaxed) { " | VSync" } else { "" },
                    fg_title
                );
                if !fg_line.is_empty() {
                    println!("[FRAMEGEN] {}", fg_line);
                }
                println!(
                    "[STREAM] {}x{}{} @ {}.{:02} Hz -> {}x{} | FPS: {:.2} | Frames: {} | ring {}/{}ch | preview drops: {} | age {:.1} ms",
                    input_width,
                    input_height,
                    if current_sig.interlaced { "i" } else { "p" },
                    input_rate_x100 / 100,
                    input_rate_x100 % 100,
                    output_width,
                    output_height,
                    fps,
                    frames,
                    video.num_buffers,
                    video.num_channels,
                    preview_dropped(),
                    preview_taken_age_us() as f64 / 1000.0
                );
                capture_log_ced_tick(bar0, now);
                v4l2_log_sink_tick();
                audio.audio_log_tick();
                title
            } else {
                "EverLive — Waiting for HDMI signal...".to_string()
            };
            let mut title = title;
            if TRACE_MODE.load(Ordering::Relaxed) {
                title.push_str(" | T=teardown trace");
            }
            // C snprintf/strncat into char title[256].
            let title = truncate_c_buf(&title, 256);
            if !window.is_null() {
                set_window_title(window, &title);
            }
            last_frames = frames;
            last_stats = now;
            last_stats_us = stats_us;
        }
    }

    // Drop the control socket before the long teardown so the Control Hub
    // notices within one poll interval that the session ended.
    ipc_stop();
    audio_tap_stop();

    if TRACE_REQUESTED.load(Ordering::Relaxed) && !ctx.bar0.is_null() {
        v4l2_pump_stop();
        audio.audio_cleanup();
        if let Some(b) = ctx_bar0(&ctx) {
            let _ = it6805::audio_disable(b);
        }
        // Join the capture thread and the V4L2 pump before closing the
        // sink: the pump must never write into a fd being torn down.
        preview_stop();
        camera_stop();
        v4l2_sink_close_guarded();
        with_standby_mut(|st| {
            if !st.texture.is_null() {
                unsafe { SDL_DestroyTexture(st.texture) };
                st.texture = null_mut();
            }
            st.frame.destroy();
        });
        framegen_teardown();
        drop(handoff);
        unsafe { run_teardown_trace(&mut ctx, &mut video, video_ready, window, renderer, texture) };
        return 0;
    }

    println!("\n[*] Stopping Userspace Streamer...");

    // Another user asked for the card: release it completely instead of
    // passing it to our own LED daemon. Otherwise stop listening now so
    // the daemon can take over the handoff socket.
    let yielding = handoff.as_ref().map(|h| h.pending()).unwrap_or(false);
    let handoff_peer: Option<HandoffPeer> = if yielding {
        handoff.as_ref().and_then(|h| h.pending_peer())
    } else {
        None
    };

    if yielding {
        // C prints handoff_peer.name, which pending() always fills.
        let peer_name = handoff_peer.as_ref().map(|p| p.name.as_str()).unwrap_or("");
        println!(
            "[HANDOFF] Handing the capture card to user '{}'.",
            peer_name
        );
    } else if let Some(h) = &handoff {
        h.stop();
    }

    // Start the daemon before stopping the video DMA: it re-arms the
    // selected colour at 20 Hz, so the LED never falls back to the red
    // blink while the stream tears down. A quit during resume recovery
    // may leave ctx.bar0 unmapped; skip the BAR0-dependent teardown then.
    let hardware_live = !ctx.bar0.is_null();
    let mut daemon_started = false;

    if hardware_live && !yielding {
        daemon_started = unsafe { start_led_daemon(&mut ctx as *mut Gc573VfioCtx, false) };
    }

    audio.audio_cleanup();
    if let Some(b) = ctx_bar0(&ctx) {
        let _ = it6805::audio_disable(b);
    }
    preview_stop();
    camera_stop();
    // The capture thread is joined; the framegen ring is now safe to free.
    framegen_teardown();
    v4l2_sink_close_guarded();
    if video_ready {
        video.cleanup(&mut ctx);
    }
    with_standby_mut(|st| {
        if !st.texture.is_null() {
            unsafe { SDL_DestroyTexture(st.texture) };
            st.texture = null_mut();
        }
        st.frame.destroy();
    });
    unsafe {
        osd_destroy();
        help_destroy();
        // preview_stop() has joined the capture thread, so the teardown
        // is safe.
        presentation_destroy(&mut window, &mut renderer, &mut texture);
        SDL_Quit();
    }

    stop_led_worker();

    // If the early handoff failed, fall back to the old late handoff.
    // Otherwise the daemon already owns the inherited VFIO descriptors;
    // closing ours is safe because it holds the last references.
    if hardware_live && !daemon_started && !yielding {
        unsafe { start_led_daemon(&mut ctx as *mut Gc573VfioCtx, true) };
    }
    gc573_vfio_cleanup(&mut ctx);

    if yielding {
        let peer = handoff_peer.unwrap_or_default();
        let release = handoff.as_ref().map(|h| h.release());
        drop(handoff.take());
        if let Some(Ok(stream)) = release {
            // Never returns: resumes by re-executing, or exits.
            unsafe { handoff_pause(argv.as_ptr(), &card_id, stream, &peer) };
        }
        // C passes a negative lease fd to handoff_pause, which then fails
        // the wait and re-execs; the Rust release() yields the lease as a
        // UnixStream, so a failure here means the holder was never
        // initialised (unreachable when yielding) — exit instead.
        pr_warn!("Handoff lease release failed; exiting instead of pausing");
    }

    drop(handoff.take());
    // C: close(g_handoff_lease_fd) — dropping the stored UnixStream closes
    // the fd.
    drop(handoff_lease_take());

    println!("[✓] EverLive Userspace Streamer closed cleanly.");
    0
}
