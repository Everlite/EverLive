// SPDX-License-Identifier: GPL-2.0-only
//! SDL2 UVC presenter, X11 `--parent-winid` embedding, shared `everlive-osd`
//! overlay, HDR/exposure tonemapping, `everlive_core::framegen`, `FrameStore`
//! SHM publisher, and full Hub-compatible JSON-RPC control socket for
//! `everlive-display`.

use std::ffi::{c_void, CString};
use std::io::Write;
use std::os::raw::{c_int, c_uint};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use everlive_core::framegen::{
    apply_env, clamp_multiplier, mode_name, mode_parse, parse_spec, probe_system, target_output_hz,
    update_native_config, update_native_ext, update_native_source_hz, update_pacer_hz, write_toml,
    FgCadence, FgConfig, FgProbe, FgStats, EVERLIVE_FG_30_TO_60, EVERLIVE_FG_60_TO_120,
    EVERLIVE_FG_DUPLICATE, EVERLIVE_FG_OFF,
};
use everlive_core::framestore::{FrameStore, FrameStoreConfig};
use everlive_core::ipc_server::{send_error, send_result, DispatchCtx, IpcServer, IpcServerConfig};
use everlive_core::json::{
    json_escape_into, json_get_bool, json_get_double, json_get_long, json_get_raw, json_get_string,
};
use everlive_core::osd::{
    format_stats_header, format_stats_row1, format_stats_row2, parse_cards, place_card,
    place_stats, stats_max_width, OsdAction, OsdCard, OsdCardEntry, OsdRect, OsdSnapshot, OsdStats,
    OsdTone, EVERLIVE_OSD_BAR_PAD_X, EVERLIVE_OSD_HUB_SCALE, EVERLIVE_OSD_MAX_CARDS,
    EVERLIVE_OSD_NOTIFY_GAP,
};
use everlive_osd::osd_render::{
    everlive_osd_available, everlive_osd_build_card, everlive_osd_build_stats,
    everlive_osd_build_toast, everlive_osd_destroy_card, everlive_osd_destroy_stats,
    everlive_osd_init, everlive_osd_render_stats, everlive_osd_shutdown,
};
use everlive_osd::sdl_ffi::{
    SDL_CreateRenderer, SDL_CreateTexture, SDL_CreateWindow, SDL_DestroyRenderer,
    SDL_DestroyTexture, SDL_DestroyWindow, SDL_Event, SDL_GetRendererOutputSize, SDL_GetWindowSize,
    SDL_GetWindowWMInfo, SDL_Init, SDL_InitSubSystem, SDL_PollEvent, SDL_Quit, SDL_Rect,
    SDL_RenderClear, SDL_RenderCopy, SDL_RenderPresent, SDL_RenderSetVSync, SDL_SetHint,
    SDL_SetRenderDrawColor, SDL_SetWindowFullscreen, SDL_SetWindowSize, SDL_ShowWindow,
    SDL_SysWMinfo, SDL_Texture, SDL_UpdateTexture, SDL_Window, SDL_version, KMOD_ALT, KMOD_CTRL,
    SDLK_A, SDLK_ESCAPE, SDLK_F, SDLK_F11, SDLK_F9, SDLK_G, SDLK_H, SDLK_M, SDLK_O, SDLK_P, SDLK_Q,
    SDLK_R, SDLK_TAB, SDLK_Z, SDL_INIT_VIDEO, SDL_KEYDOWN, SDL_QUIT, SDL_RENDERER_ACCELERATED,
    SDL_RENDERER_PRESENTVSYNC, SDL_SYSWM_X11, SDL_TEXTUREACCESS_STREAMING, SDL_WINDOWPOS_CENTERED,
    SDL_WINDOW_FULLSCREEN_DESKTOP, SDL_WINDOW_HIDDEN, SDL_WINDOW_OPENGL, SDL_WINDOW_RESIZABLE,
    SDL_WINDOW_SHOWN, SDL_WINDOW_VULKAN,
};
use everlive_osd::x11_ffi::{
    default_root_window, Display, Window, XAddToSaveSet, XErrorEvent, XFlush, XFree,
    XGetWindowAttributes, XMapRaised, XMoveResizeWindow, XQueryTree, XReparentWindow,
    XSetErrorHandler, XSync, XWindowAttributes,
};

use crate::audio::{self, AudioPipeline};
use crate::capture::{detect_uvc_device, UvcCapture};
use crate::cli::{parse_args, usage, CliAction, DisplayConfig};

#[link(name = "X11")]
extern "C" {
    fn XUnmapWindow(dpy: *mut Display, w: Window) -> c_int;
}

const SDL_PIXELFORMAT_YUY2: u32 = 0x3259_5559;

static QUIT: AtomicBool = AtomicBool::new(false);
static GLOBAL_STATE: OnceLock<Arc<DisplayState>> = OnceLock::new();

extern "C" fn on_sig(_sig: libc::c_int) {
    QUIT.store(true, Ordering::SeqCst);
}

unsafe extern "C" fn x11_ignore_error(_dpy: *mut Display, _ev: *mut XErrorEvent) -> c_int {
    0
}

/* ------------------------------------------------------------------ */
/* Aspect, Scale & HDR/Exposure pure helpers                          */
/* ------------------------------------------------------------------ */

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(i32)]
pub enum AspectMode {
    Auto = 0,
    Sixteen9 = 1,
    Four3 = 2,
    Fill = 3,
}

impl AspectMode {
    pub fn from_i32(v: i32) -> Self {
        match v {
            1 => Self::Sixteen9,
            2 => Self::Four3,
            3 => Self::Fill,
            _ => Self::Auto,
        }
    }
}

pub fn parse_aspect_mode(s: &str) -> Option<AspectMode> {
    match s.trim().to_ascii_lowercase().as_str() {
        "auto" => Some(AspectMode::Auto),
        "16:9" | "16x9" => Some(AspectMode::Sixteen9),
        "4:3" | "4x3" => Some(AspectMode::Four3),
        "fill" | "stretch" => Some(AspectMode::Fill),
        _ => None,
    }
}

pub fn aspect_mode_name(a: AspectMode) -> &'static str {
    match a {
        AspectMode::Auto => "auto",
        AspectMode::Sixteen9 => "16:9",
        AspectMode::Four3 => "4:3",
        AspectMode::Fill => "fill",
    }
}

pub fn aspect_mode_label(a: AspectMode) -> &'static str {
    match a {
        AspectMode::Auto => "Auto",
        AspectMode::Sixteen9 => "16:9",
        AspectMode::Four3 => "4:3",
        AspectMode::Fill => "Fill",
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(i32)]
pub enum ScaleMode {
    Fit = 0,
    Integer = 1,
    Stretch = 2,
}

impl ScaleMode {
    pub fn from_i32(v: i32) -> Self {
        match v {
            1 => Self::Integer,
            2 => Self::Stretch,
            _ => Self::Fit,
        }
    }
}

pub fn parse_scale_mode(s: &str) -> Option<ScaleMode> {
    match s.trim().to_ascii_lowercase().as_str() {
        "fit" | "bilinear" => Some(ScaleMode::Fit),
        "integer" | "nearest" => Some(ScaleMode::Integer),
        "stretch" | "fill" => Some(ScaleMode::Stretch),
        _ => None,
    }
}

pub fn scale_mode_name(s: ScaleMode) -> &'static str {
    match s {
        ScaleMode::Fit => "fit",
        ScaleMode::Integer => "integer",
        ScaleMode::Stretch => "stretch",
    }
}

/// Compute destination `SDL_Rect` inside `(out_w, out_h)` from `aspect` and `scale`.
pub fn compute_dest_rect(
    out_w: i32,
    out_h: i32,
    src_w: u32,
    src_h: u32,
    aspect: AspectMode,
    scale: ScaleMode,
) -> SDL_Rect {
    let mut dst = SDL_Rect {
        x: 0,
        y: 0,
        w: out_w.max(1),
        h: out_h.max(1),
    };
    if src_w == 0 || src_h == 0 || out_w <= 0 || out_h <= 0 {
        return dst;
    }
    if aspect == AspectMode::Fill || scale == ScaleMode::Stretch {
        return dst;
    }

    let anamorphic_4_3 = src_w == 720 && (src_h == 480 || src_h == 576);
    if scale == ScaleMode::Integer
        && aspect == AspectMode::Auto
        && !anamorphic_4_3
        && out_w >= src_w as i32
        && out_h >= src_h as i32
    {
        let sx = out_w / src_w as i32;
        let sy = out_h / src_h as i32;
        let factor = sx.min(sy).max(1);
        let fit_w = src_w as i32 * factor;
        let fit_h = src_h as i32 * factor;
        dst.x = ((out_w - fit_w) / 2) & !1;
        dst.y = (out_h - fit_h) / 2;
        dst.w = fit_w;
        dst.h = fit_h;
        return dst;
    }

    let (ar_num, ar_den): (u64, u64) = match aspect {
        AspectMode::Sixteen9 => (16, 9),
        AspectMode::Four3 => (4, 3),
        AspectMode::Auto if anamorphic_4_3 => (4, 3),
        _ => (src_w as u64, src_h as u64),
    };

    let (fit_w, fit_h) = if (out_w as u64) * ar_den <= (out_h as u64) * ar_num {
        (out_w, ((out_w as u64) * ar_den / ar_num).max(1) as i32)
    } else {
        (((out_h as u64) * ar_num / ar_den).max(1) as i32, out_h)
    };
    dst.x = (out_w - fit_w) / 2;
    dst.y = (out_h - fit_h) / 2;
    dst.w = fit_w;
    dst.h = fit_h;
    dst
}

/// Convert CLI/IPC exposure value to EV bias in `[-2.0, 2.0]`.
/// Values in `[-2.0, 2.0]` are treated directly as EV; legacy CLI values `> 2.0`
/// (from `1.0..=40.0`) are mapped via `log2(v / 10.0)`.
pub fn exposure_ev_from_param(v: f32) -> f32 {
    if !v.is_finite() {
        return 0.0;
    }
    if v > 2.0 {
        (v / 10.0).max(0.01).log2().clamp(-2.0, 2.0)
    } else {
        v.clamp(-2.0, 2.0)
    }
}

fn pq_to_linear(n: f32) -> f32 {
    const M1: f32 = 0.159_301_76;
    const M2: f32 = 78.843_75;
    const C1: f32 = 0.835_937_5;
    const C2: f32 = 18.851_563;
    const C3: f32 = 18.687_5;
    let n_inv = n.clamp(0.0, 1.0).powf(1.0 / M2);
    let num = (n_inv - C1).max(0.0);
    let den = (C2 - C3 * n_inv).max(1e-5);
    (num / den).powf(1.0 / M1)
}

fn tonemap_aces(x: f32) -> f32 {
    let a = 2.51;
    let b = 0.03;
    let c = 2.43;
    let d = 0.59;
    let e = 0.14;
    ((x * (a * x + b)) / (x * (c * x + d) + e)).clamp(0.0, 1.0)
}

fn srgb_oetf(lin: f32) -> f32 {
    let x = lin.clamp(0.0, 1.0);
    if x <= 0.003_130_8 {
        x * 12.92
    } else {
        1.055 * x.powf(1.0 / 2.4) - 0.055
    }
}

fn srgb_eotf(s: f32) -> f32 {
    let x = s.clamp(0.0, 1.0);
    if x <= 0.040_45 {
        x / 12.92
    } else {
        ((x + 0.055) / 1.055).powf(2.4)
    }
}

/// Build a 256-entry limited-range luma LUT for HDR PQ tonemapping and/or EV exposure bias.
pub fn build_y_lut(hdr_active: bool, exposure_ev: f32) -> [u8; 256] {
    let mut lut = [0u8; 256];
    let gain = 2.0_f32.powf(exposure_ev.clamp(-2.0, 2.0));
    for (i, slot) in lut.iter_mut().enumerate() {
        let norm = ((i as f32 - 16.0) / 219.0).clamp(0.0, 1.0);
        let out_norm = if hdr_active {
            let lin = pq_to_linear(norm) * gain * 10.0;
            srgb_oetf(tonemap_aces(lin))
        } else {
            let lin = srgb_eotf(norm) * gain;
            srgb_oetf(lin)
        };
        *slot = (out_norm * 219.0 + 16.0).round().clamp(16.0, 235.0) as u8;
    }
    lut
}

/// Apply HDR tonemapping and exposure gain in-place on a packed YUYV buffer.
pub fn apply_hdr_exposure_yuyv(yuyv: &mut [u8], hdr_active: bool, exposure_ev: f32) {
    if !hdr_active && exposure_ev.abs() < 0.01 {
        return;
    }
    let lut = build_y_lut(hdr_active, exposure_ev);
    for pair in yuyv.chunks_exact_mut(2) {
        pair[0] = lut[pair[0] as usize];
    }
}

/* ------------------------------------------------------------------ */
/* Shared State (IPC <-> Presentation Loop)                           */
/* ------------------------------------------------------------------ */

struct UvcFgState {
    cfg: FgConfig,
    probe: FgProbe,
    cadence: FgCadence,
    hud_protect: i32,
    dedup: bool,
    present_fps: f64,
    raw_fps: f64,
    vulkan_active: bool,
    raw_win_start: Instant,
    raw_win_frames: u32,
    present_win_start: Instant,
    present_win_frames: u32,
}

impl UvcFgState {
    fn new(cfg: &DisplayConfig) -> Self {
        let mut fg_cfg = FgConfig {
            native_backend: true,
            ..FgConfig::default()
        };
        let parsed_mode = mode_parse(&cfg.fg_mode);
        if let Some((m, mult)) = parse_spec(&cfg.fg_mode) {
            fg_cfg.mode = m;
            fg_cfg.multiplier = mult;
        } else {
            fg_cfg.mode = parsed_mode;
            fg_cfg.multiplier = clamp_multiplier(cfg.fg_multiplier);
        }
        let probe = probe_system();
        let mut cadence = FgCadence::new(1920, 1080);
        cadence.reset();
        Self {
            cfg: fg_cfg,
            probe,
            cadence,
            hud_protect: cfg.fg_hud_protect.clamp(0, 4),
            dedup: cfg.fg_dedup,
            present_fps: 0.0,
            raw_fps: 0.0,
            vulkan_active: false,
            raw_win_start: Instant::now(),
            raw_win_frames: 0,
            present_win_start: Instant::now(),
            present_win_frames: 0,
        }
    }

    fn stats(&self) -> FgStats {
        let mult = if self.cfg.mode == EVERLIVE_FG_OFF {
            1
        } else {
            clamp_multiplier(self.cfg.multiplier)
        };
        let unique_fps = if self.dedup {
            self.cadence.unique_fps()
        } else {
            self.raw_fps
        };
        let output_fps = if self.cfg.mode == EVERLIVE_FG_OFF {
            self.present_fps
        } else if self.dedup {
            unique_fps * mult as f64
        } else {
            self.raw_fps * mult as f64
        };
        FgStats {
            mode: self.cfg.mode,
            multiplier: clamp_multiplier(self.cfg.multiplier),
            layer_found: self.probe.layer_found,
            dll_found: self.probe.dll_found,
            dll_path: self.probe.dll_path.clone(),
            vulkan_active: self.vulkan_active,
            native_backend: self.cfg.native_backend,
            deduplicator_active: self.dedup,
            flow_scale: self.cfg.flow_scale,
            perf_mode: self.cfg.perf_mode,
            low_latency: self.cfg.low_latency,
            present_fps: self.present_fps,
            output_fps,
            raw_fps: self.raw_fps,
            unique_fps,
            ..Default::default()
        }
    }
}

struct CardList {
    cards: [OsdCardEntry; EVERLIVE_OSD_MAX_CARDS],
    count: usize,
    active: i32,
}

impl Default for CardList {
    fn default() -> Self {
        Self {
            cards: [OsdCardEntry::default(); EVERLIVE_OSD_MAX_CARDS],
            count: 0,
            active: -1,
        }
    }
}

pub struct DisplayState {
    pub headless: AtomicBool,
    pub streaming: AtomicBool,
    pub parent_winid: AtomicU64,
    pub mode_dirty: AtomicBool,

    pub vsync: AtomicBool,
    pub vsync_dirty: AtomicBool,
    pub fullscreen: AtomicBool,
    pub fullscreen_dirty: AtomicBool,

    pub streamer_mode: AtomicBool,
    pub osd_enabled: AtomicBool,
    pub osd_pos_bottom: AtomicBool,
    pub osd_mode: AtomicI32, // 0=auto, 1=compact, 2=card
    pub quicknav_visible: AtomicBool,
    pub recording: AtomicBool,

    pub aspect: AtomicI32,
    pub scale: AtomicI32,

    pub hdr_mode: AtomicI32, // 0=auto, 1=on, 2=off
    pub hdr_detected: AtomicBool,
    pub hdr_exposure_bits: AtomicU32,

    pub fg_rebuild_dirty: AtomicBool,
    pub fg_fallback: AtomicBool,

    pub signal_locked: AtomicBool,
    pub width: AtomicU32,
    pub height: AtomicU32,
    pub interlaced: AtomicBool,
    pub rate_hz_x100: AtomicU32,

    pub fps_x100: AtomicU32,
    pub frames: AtomicU64,
    pub dropped: AtomicU64,
    pub latency_us: AtomicU64,

    fg: Mutex<UvcFgState>,
    cards: Mutex<CardList>,
    pending_toast: Mutex<Option<(String, OsdTone)>>,
}

impl DisplayState {
    pub fn from_config(cfg: &DisplayConfig) -> Arc<Self> {
        let aspect = parse_aspect_mode(&cfg.aspect).unwrap_or(AspectMode::Auto) as i32;
        let scale = parse_scale_mode(&cfg.scale).unwrap_or(ScaleMode::Fit) as i32;
        let ev = exposure_ev_from_param(cfg.hdr_exposure);
        Arc::new(Self {
            headless: AtomicBool::new(cfg.headless),
            streaming: AtomicBool::new(false),
            parent_winid: AtomicU64::new(cfg.parent_winid),
            mode_dirty: AtomicBool::new(false),
            vsync: AtomicBool::new(cfg.vsync),
            vsync_dirty: AtomicBool::new(false),
            fullscreen: AtomicBool::new(cfg.fullscreen),
            fullscreen_dirty: AtomicBool::new(false),
            streamer_mode: AtomicBool::new(cfg.streamer_mode),
            osd_enabled: AtomicBool::new(cfg.osd_enabled && !cfg.streamer_mode),
            osd_pos_bottom: AtomicBool::new(cfg.osd_pos.eq_ignore_ascii_case("bottom")),
            osd_mode: AtomicI32::new(if cfg.streamer_mode { 1 } else { 0 }),
            quicknav_visible: AtomicBool::new(false),
            recording: AtomicBool::new(false),
            aspect: AtomicI32::new(aspect),
            scale: AtomicI32::new(scale),
            hdr_mode: AtomicI32::new(cfg.hdr_mode),
            hdr_detected: AtomicBool::new(false),
            hdr_exposure_bits: AtomicU32::new(ev.to_bits()),
            fg_rebuild_dirty: AtomicBool::new(false),
            fg_fallback: AtomicBool::new(false),
            signal_locked: AtomicBool::new(false),
            width: AtomicU32::new(0),
            height: AtomicU32::new(0),
            interlaced: AtomicBool::new(false),
            rate_hz_x100: AtomicU32::new(6000),
            fps_x100: AtomicU32::new(0),
            frames: AtomicU64::new(0),
            dropped: AtomicU64::new(0),
            latency_us: AtomicU64::new(0),
            fg: Mutex::new(UvcFgState::new(cfg)),
            cards: Mutex::new(CardList::default()),
            pending_toast: Mutex::new(None),
        })
    }

    pub fn hdr_exposure(&self) -> f32 {
        f32::from_bits(self.hdr_exposure_bits.load(Ordering::Relaxed))
    }

    pub fn set_hdr_exposure(&self, ev: f32) {
        self.hdr_exposure_bits
            .store(exposure_ev_from_param(ev).to_bits(), Ordering::Relaxed);
    }

    pub fn queue_toast(&self, msg: &str, tone: OsdTone) {
        *self.pending_toast.lock().unwrap_or_else(|e| e.into_inner()) =
            Some((msg.to_string(), tone));
    }

    pub fn effective_hdr_active(&self) -> bool {
        match self.hdr_mode.load(Ordering::Relaxed) {
            1 => true,
            0 => self.hdr_detected.load(Ordering::Relaxed),
            _ => false,
        }
    }

    fn take_toast(&self) -> Option<(String, OsdTone)> {
        self.pending_toast
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
    }

    pub fn format_framegen_json(&self) -> String {
        let fg = self.fg.lock().unwrap_or_else(|e| e.into_inner());
        let st = fg.stats();
        let mult = clamp_multiplier(st.multiplier);
        let backend = if st.native_backend { "native" } else { "lsfg" };
        let mut esc = [0u8; 384];
        json_escape_into(&mut esc, &st.dll_path);
        let end = esc.iter().position(|&b| b == 0).unwrap_or(esc.len());
        let dll_path = String::from_utf8_lossy(&esc[..end]);
        format!(
            "{{\"mode\":\"{}\",\"multiplier\":{},\"present_fps\":{:.2},\"output_fps\":{:.2},\"unique_fps\":{:.2},\"raw_fps\":{:.2},\"flow_scale\":{:.2},\"perf_mode\":{},\"low_latency\":{},\"layer_found\":{},\"dll_found\":{},\"dll_path\":\"{}\",\"vulkan_active\":{},\"backend\":\"{}\",\"deduplicator_active\":{},\"hud_protect\":{}}}",
            mode_name(st.mode),
            mult,
            st.present_fps,
            st.output_fps,
            st.unique_fps,
            st.raw_fps,
            st.flow_scale,
            st.perf_mode,
            st.low_latency,
            st.layer_found,
            st.dll_found,
            dll_path,
            st.vulkan_active,
            backend,
            st.deduplicator_active,
            fg.hud_protect
        )
    }
}

/* ------------------------------------------------------------------ */
/* JSON-RPC Dispatch                                                  */
/* ------------------------------------------------------------------ */

fn json_escape_str(s: &str) -> String {
    let mut buf = [0u8; 512];
    json_escape_into(&mut buf, s);
    let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
    String::from_utf8_lossy(&buf[..end]).into_owned()
}

fn param_str(params: &str, key: &str) -> Option<String> {
    let mut buf = [0u8; 512];
    let len = json_get_string(params, key, &mut buf)?;
    Some(String::from_utf8_lossy(&buf[..len]).into_owned())
}

fn param_str_large(params: &str, key: &str) -> Option<String> {
    let mut buf = [0u8; 2048];
    let len = json_get_string(params, key, &mut buf)?;
    Some(String::from_utf8_lossy(&buf[..len]).into_owned())
}

fn extract_params(line: &str) -> String {
    let mut buf = [0u8; 2048];
    if let Some(n) = json_get_raw(line, "params", &mut buf) {
        String::from_utf8_lossy(&buf[..n]).into_owned()
    } else {
        line.to_string()
    }
}

pub fn build_status_json(st: &DisplayState) -> String {
    let pid = unsafe { libc::getpid() };
    let version = env!("CARGO_PKG_VERSION");
    let headless = st.headless.load(Ordering::Relaxed);
    let streaming = st.streaming.load(Ordering::Relaxed);
    let locked = st.signal_locked.load(Ordering::Relaxed);
    let width = st.width.load(Ordering::Relaxed);
    let height = st.height.load(Ordering::Relaxed);
    let interlaced = st.interlaced.load(Ordering::Relaxed);
    let rate_hz = st.rate_hz_x100.load(Ordering::Relaxed) as f64 / 100.0;
    let fps = st.fps_x100.load(Ordering::Relaxed) as f64 / 100.0;
    let frames = st.frames.load(Ordering::Relaxed);
    let dropped = st.dropped.load(Ordering::Relaxed);
    let latency_ms = st.latency_us.load(Ordering::Relaxed) as f64 / 1000.0;

    let aud = audio::snapshot();
    let audio_label = json_escape_str(&aud.label);

    let osd_enabled = st.osd_enabled.load(Ordering::Relaxed);
    let osd_pos = if st.osd_pos_bottom.load(Ordering::Relaxed) {
        "bottom"
    } else {
        "top"
    };
    let aspect = aspect_mode_name(AspectMode::from_i32(st.aspect.load(Ordering::Relaxed)));
    let scale = scale_mode_name(ScaleMode::from_i32(st.scale.load(Ordering::Relaxed)));
    let vsync = st.vsync.load(Ordering::Relaxed);
    let fullscreen = st.fullscreen.load(Ordering::Relaxed);
    let hdr_mode = match st.hdr_mode.load(Ordering::Relaxed) {
        1 => "on",
        2 => "off",
        _ => "auto",
    };
    let hdr_exp = st.hdr_exposure();
    let fg_json = st.format_framegen_json();

    format!(
        "{{\"ok\":true,\"proto\":1,\"card\":\"uvc\",\"version\":\"{version}\",\"pid\":{pid},\"headless\":{headless},\"streaming\":{streaming},\"signal\":{{\"locked\":{locked},\"width\":{width},\"height\":{height},\"interlaced\":{interlaced},\"rate_hz\":{rate_hz:.2}}},\"video\":{{\"fps\":{fps:.2},\"frames\":{frames},\"dropped\":{dropped},\"latency_ms\":{latency_ms:.2},\"output_width\":{width},\"output_height\":{height}}},\"audio\":{{\"state\":\"{}\",\"label\":\"{audio_label}\",\"rate_hz\":{},\"channels\":{},\"layout\":\"{}\",\"gain\":{:.3},\"muted\":{},\"underruns\":{}}},\"osd\":{{\"enabled\":{osd_enabled},\"position\":\"{osd_pos}\"}},\"aspect\":\"{aspect}\",\"scale\":\"{scale}\",\"vsync\":{vsync},\"fullscreen\":{fullscreen},\"hdr\":{{\"mode\":\"{hdr_mode}\",\"exposure\":{hdr_exp:.2}}},\"framegen\":{fg_json}}}",
        aud.state,
        aud.rate_hz,
        aud.channels,
        aud.layout,
        aud.gain,
        aud.muted,
        aud.underruns,
    )
}

/// Pure JSON-RPC request handler for `everlive-display`.
pub fn handle_ipc_method(
    st: &DisplayState,
    method: &str,
    line: &str,
) -> Result<String, (i32, &'static str)> {
    let params = extract_params(line);
    match method {
        "ping" => Ok("\"pong\"".to_string()),
        "hello" => {
            let pid = unsafe { libc::getpid() };
            let version = env!("CARGO_PKG_VERSION");
            Ok(format!(
                "{{\"proto\":1,\"app\":\"everlive\",\"card\":\"uvc\",\"version\":\"{version}\",\"pid\":{pid},\"methods\":[\"hello\",\"ping\",\"status.get\",\"audio.volume.set\",\"audio.mute.set\",\"osd.set\",\"osd.position.set\",\"osd.mode.set\",\"osd.cards.set\",\"osd.quicknav.toggle\",\"aspect.set\",\"scale.set\",\"fg.set\",\"framegen.set\",\"hdr.set\",\"hdr.exposure\",\"vsync.set\",\"fullscreen.set\",\"mode.set\",\"record.state\",\"toast.show\"]}}"
            ))
        }
        "status.get" => Ok(build_status_json(st)),
        "audio.volume.set" => {
            if let Some(g) = json_get_double(&params, "gain") {
                audio::set_gain(g as f32);
                Ok(format!("{{\"ok\":true,\"gain\":{:.3}}}", audio::gain()))
            } else {
                Err((-32602, "expected numeric gain"))
            }
        }
        "audio.mute.set" => {
            if let Some(m) = json_get_bool(&params, "muted") {
                audio::set_muted(m);
                Ok(format!("{{\"ok\":true,\"muted\":{m}}}"))
            } else {
                Err((-32602, "expected boolean muted"))
            }
        }
        "osd.set" => {
            if let Some(e) = json_get_bool(&params, "enabled") {
                st.osd_enabled.store(e, Ordering::Relaxed);
                Ok(format!("{{\"ok\":true,\"enabled\":{e}}}"))
            } else {
                Err((-32602, "expected boolean enabled"))
            }
        }
        "osd.position.set" => {
            let pos = param_str(&params, "position").or_else(|| param_str(&params, "pos"));
            match pos.as_deref().map(str::trim) {
                Some(p) if p.eq_ignore_ascii_case("top") => {
                    st.osd_pos_bottom.store(false, Ordering::Relaxed);
                    Ok("{\"ok\":true,\"position\":\"top\"}".to_string())
                }
                Some(p) if p.eq_ignore_ascii_case("bottom") => {
                    st.osd_pos_bottom.store(true, Ordering::Relaxed);
                    Ok("{\"ok\":true,\"position\":\"bottom\"}".to_string())
                }
                _ => Err((-32602, "expected position 'top' or 'bottom'")),
            }
        }
        "osd.mode.set" => match param_str(&params, "mode").as_deref().map(str::trim) {
            Some("auto") => {
                st.osd_mode.store(0, Ordering::Relaxed);
                Ok("{\"ok\":true,\"mode\":\"auto\"}".to_string())
            }
            Some("compact") => {
                st.osd_mode.store(1, Ordering::Relaxed);
                st.quicknav_visible.store(false, Ordering::Relaxed);
                Ok("{\"ok\":true,\"mode\":\"compact\"}".to_string())
            }
            Some("card") => {
                st.osd_mode.store(2, Ordering::Relaxed);
                Ok("{\"ok\":true,\"mode\":\"card\"}".to_string())
            }
            _ => Err((-32602, "expected mode auto|compact|card")),
        },
        "osd.cards.set" => {
            if let Some(spec) = param_str_large(&params, "cards") {
                let active = json_get_long(&params, "active").unwrap_or(-1) as i32;
                let mut g = st.cards.lock().unwrap_or_else(|e| e.into_inner());
                g.count = parse_cards(&spec, &mut g.cards);
                g.active = active;
                Ok("{\"ok\":true}".to_string())
            } else {
                Err((-32602, "expected cards"))
            }
        }
        "osd.quicknav.toggle" => {
            let next = !st.quicknav_visible.load(Ordering::Relaxed);
            st.quicknav_visible.store(next, Ordering::Relaxed);
            Ok(format!("{{\"ok\":true,\"visible\":{next}}}"))
        }
        "aspect.set" => {
            let val = param_str(&params, "aspect").or_else(|| param_str(&params, "mode"));
            if let Some(a) = val.as_deref().and_then(parse_aspect_mode) {
                st.aspect.store(a as i32, Ordering::Relaxed);
                Ok(format!(
                    "{{\"ok\":true,\"aspect\":\"{}\"}}",
                    aspect_mode_name(a)
                ))
            } else {
                Err((-32602, "expected aspect auto|16:9|4:3|fill|stretch"))
            }
        }
        "scale.set" => {
            let val = param_str(&params, "scale").or_else(|| param_str(&params, "mode"));
            if let Some(s) = val.as_deref().and_then(parse_scale_mode) {
                st.scale.store(s as i32, Ordering::Relaxed);
                Ok(format!(
                    "{{\"ok\":true,\"scale\":\"{}\"}}",
                    scale_mode_name(s)
                ))
            } else {
                Err((-32602, "expected scale fit|integer|stretch"))
            }
        }
        "fg.set" | "framegen.set" => {
            let mut fg = st.fg.lock().unwrap_or_else(|e| e.into_inner());
            let prev_mode = fg.cfg.mode;
            let prev_native = fg.cfg.native_backend;
            if let Some(m_str) = param_str(&params, "mode") {
                if let Some((parsed_mode, parsed_mult)) = parse_spec(&m_str) {
                    fg.cfg.mode = parsed_mode;
                    if parsed_mode != EVERLIVE_FG_OFF {
                        fg.cfg.multiplier = parsed_mult;
                    }
                } else {
                    let parsed = mode_parse(&m_str);
                    if parsed == EVERLIVE_FG_OFF
                        && !m_str.eq_ignore_ascii_case("off")
                        && m_str != "0"
                    {
                        return Err((-32602, "expected mode off|60to120|30to60|2x|3x|4x"));
                    }
                    fg.cfg.mode = parsed;
                }
            }
            if let Some(mult) = json_get_long(&params, "multiplier") {
                if mult == 1 {
                    fg.cfg.mode = EVERLIVE_FG_OFF;
                } else if (2..=4).contains(&mult) {
                    fg.cfg.multiplier = clamp_multiplier(mult as i32);
                    if fg.cfg.mode == EVERLIVE_FG_OFF {
                        fg.cfg.mode = if fg.dedup {
                            EVERLIVE_FG_30_TO_60
                        } else {
                            EVERLIVE_FG_60_TO_120
                        };
                    }
                } else {
                    return Err((-32602, "expected multiplier in 1..4"));
                }
            }
            if let Some(dedup) = json_get_bool(&params, "dedup") {
                fg.dedup = dedup;
                if fg.cfg.mode != EVERLIVE_FG_OFF {
                    fg.cfg.mode = if dedup {
                        EVERLIVE_FG_30_TO_60
                    } else {
                        EVERLIVE_FG_60_TO_120
                    };
                }
            }
            if let Some(hp) = json_get_long(&params, "hud_protect") {
                fg.hud_protect = (hp as i32).clamp(0, 4);
            } else if let Some(hp_b) = json_get_bool(&params, "hud_protect") {
                fg.hud_protect = if hp_b { 4 } else { 0 };
            }
            if let Some(backend) = param_str(&params, "backend") {
                if backend.eq_ignore_ascii_case("native") {
                    fg.cfg.native_backend = true;
                } else if backend.eq_ignore_ascii_case("lsfg") {
                    fg.cfg.native_backend = false;
                } else {
                    return Err((-32602, "expected backend 'lsfg' or 'native'"));
                }
            }
            if let Some(fs) = json_get_double(&params, "flow_scale") {
                if !fs.is_finite() || !(0.5..=1.0).contains(&fs) {
                    return Err((-32602, "expected flow_scale in 0.5..1.0"));
                }
                fg.cfg.flow_scale = fs as f32;
            }
            if let Some(perf) = json_get_bool(&params, "perf_mode") {
                fg.cfg.perf_mode = perf;
            }
            if let Some(ll) = json_get_bool(&params, "low_latency") {
                fg.cfg.low_latency = ll;
            }
            let need_rebuild = (prev_mode == EVERLIVE_FG_OFF) != (fg.cfg.mode == EVERLIVE_FG_OFF)
                || (fg.cfg.mode != EVERLIVE_FG_OFF && prev_native != fg.cfg.native_backend);
            let cfg_copy = fg.cfg;
            let hp_copy = fg.hud_protect;
            let src_hz = if fg.raw_fps >= 1.0 {
                fg.raw_fps
            } else {
                st.rate_hz_x100.load(Ordering::Relaxed) as f64 / 100.0
            };
            drop(fg);
            update_native_config(&cfg_copy);
            update_native_ext(0, 0.0, hp_copy, 0, 0);
            update_pacer_hz(target_output_hz(&cfg_copy, src_hz));
            if need_rebuild {
                st.fg_rebuild_dirty.store(true, Ordering::Release);
            }
            Ok(st.format_framegen_json())
        }
        "hdr.set" => {
            if let Some(mode) = param_str(&params, "mode") {
                let m = match mode.trim().to_ascii_lowercase().as_str() {
                    "auto" | "passthrough" => 0,
                    "on" | "1" => 1,
                    "off" | "sdr" | "0" => 2,
                    _ => return Err((-32602, "expected mode auto|on|off|passthrough")),
                };
                st.hdr_mode.store(m, Ordering::Relaxed);
            }
            if let Some(exp) = json_get_double(&params, "exposure") {
                st.set_hdr_exposure(exp as f32);
            }
            let m_str = match st.hdr_mode.load(Ordering::Relaxed) {
                1 => "on",
                2 => "off",
                _ => "auto",
            };
            Ok(format!(
                "{{\"ok\":true,\"mode\":\"{m_str}\",\"exposure\":{:.2}}}",
                st.hdr_exposure()
            ))
        }
        "hdr.exposure" => {
            if let Some(exp) = json_get_double(&params, "exposure") {
                st.set_hdr_exposure(exp as f32);
                Ok(format!(
                    "{{\"ok\":true,\"exposure\":{:.2}}}",
                    st.hdr_exposure()
                ))
            } else {
                Err((-32602, "expected numeric exposure"))
            }
        }
        "vsync.set" => {
            let v = json_get_bool(&params, "enabled").or_else(|| json_get_bool(&params, "vsync"));
            if let Some(en) = v {
                st.vsync.store(en, Ordering::Relaxed);
                st.vsync_dirty.store(true, Ordering::Release);
                Ok(format!("{{\"ok\":true,\"vsync\":{en}}}"))
            } else {
                Err((-32602, "expected boolean enabled"))
            }
        }
        "fullscreen.set" => {
            let f =
                json_get_bool(&params, "enabled").or_else(|| json_get_bool(&params, "fullscreen"));
            if let Some(en) = f {
                st.fullscreen.store(en, Ordering::Relaxed);
                st.fullscreen_dirty.store(true, Ordering::Release);
                Ok(format!("{{\"ok\":true,\"fullscreen\":{en}}}"))
            } else {
                Err((-32602, "expected boolean enabled"))
            }
        }
        "mode.set" => {
            let Some(mode) = param_str(&params, "mode") else {
                return Err((-32602, "expected mode 'gaming' or 'headless'"));
            };
            let want_gaming = if mode.eq_ignore_ascii_case("gaming") {
                true
            } else if mode.eq_ignore_ascii_case("headless") {
                false
            } else {
                return Err((-32602, "expected mode 'gaming' or 'headless'"));
            };
            let pwid = if let Some(s) = param_str(&params, "parent_winid") {
                let t = s.trim();
                if let Some(hex) = t.strip_prefix("0x").or_else(|| t.strip_prefix("0X")) {
                    u64::from_str_radix(hex, 16).unwrap_or(0)
                } else {
                    t.parse::<u64>().unwrap_or(0)
                }
            } else if let Some(n) = json_get_long(&params, "parent_winid") {
                if n > 0 {
                    n as u64
                } else {
                    0
                }
            } else {
                0
            };
            st.parent_winid.store(pwid, Ordering::Relaxed);
            st.headless.store(!want_gaming, Ordering::Relaxed);
            st.mode_dirty.store(true, Ordering::Release);
            Ok(format!(
                "{{\"ok\":true,\"mode\":\"{}\",\"headless\":{}}}",
                if want_gaming { "gaming" } else { "headless" },
                !want_gaming
            ))
        }
        "record.state" => {
            if let Some(active) = json_get_bool(&params, "active") {
                st.recording.store(active, Ordering::Relaxed);
                Ok(format!("{{\"ok\":true,\"active\":{active}}}"))
            } else {
                Err((-32602, "expected boolean active"))
            }
        }
        "toast.show" => {
            let text = param_str(&params, "text").unwrap_or_else(|| "Notification".to_string());
            let tone = match param_str(&params, "tone").as_deref() {
                Some("warn") => OsdTone::Warn,
                Some("danger") => OsdTone::Danger,
                _ => OsdTone::Mint,
            };
            st.queue_toast(&text, tone);
            Ok("{\"ok\":true}".to_string())
        }
        _ => Err((-32601, "method not found")),
    }
}

fn ipc_dispatch(fd: i32, id: Option<&str>, method: &str, line: &str, _ctx: &DispatchCtx) -> bool {
    let Some(st) = GLOBAL_STATE.get() else {
        send_error(fd, id, -32000, "state not initialized");
        return true;
    };
    match handle_ipc_method(st, method, line) {
        Ok(json) => {
            send_result(fd, id, &json);
        }
        Err((code, msg)) => {
            send_error(fd, id, code, msg);
        }
    }
    true
}

/* ------------------------------------------------------------------ */
/* SDL2 + X11 Embed Presenter & Shared OSD                            */
/* ------------------------------------------------------------------ */

struct SdlPresenter {
    window: *mut SDL_Window,
    renderer: *mut everlive_osd::sdl_ffi::SDL_Renderer,
    texture: *mut SDL_Texture,
    tex_w: u32,
    tex_h: u32,
    parent_winid: u64,
    parent_lost: bool,
    embed_last_w: i32,
    embed_last_h: i32,
    embed_last_sync: Instant,
    font_init_attempted: bool,
    stats: OsdStats,
    stats_dest: OsdRect,
    stats_built_at: Instant,
    card: OsdCard,
    card_dest: OsdRect,
    toast_tex: *mut c_void,
    toast_w: i32,
    toast_h: i32,
    toast_scale: i32,
    toast_built: String,
    toast_text: String,
    toast_tone: OsdTone,
    toast_until: Instant,
}

impl SdlPresenter {
    fn create(st: &DisplayState, cap_w: u32, cap_h: u32) -> Option<Self> {
        let pwid = st.parent_winid.load(Ordering::Relaxed);
        let (fg_cfg, fg_hp, src_hz) = {
            let fg = st.fg.lock().unwrap_or_else(|e| e.into_inner());
            let hz = if fg.raw_fps >= 1.0 {
                fg.raw_fps
            } else {
                st.rate_hz_x100.load(Ordering::Relaxed) as f64 / 100.0
            };
            (fg.cfg, fg.hud_protect, hz)
        };
        let want_vk = fg_cfg.mode != EVERLIVE_FG_OFF && !st.fg_fallback.load(Ordering::Relaxed);

        let set_sdl_hint = |name: &str, val: &str| {
            let k = CString::new(name).unwrap();
            let v = CString::new(val).unwrap();
            unsafe { SDL_SetHint(k.as_ptr(), v.as_ptr()) };
        };

        if pwid != 0 {
            set_sdl_hint("SDL_VIDEODRIVER", "x11");
        }

        let mut use_vk = want_vk;
        if use_vk {
            let mut probe = FgProbe::default();
            apply_env(&fg_cfg, &mut probe);
            write_toml(&fg_cfg, Some(&probe));
            update_pacer_hz(target_output_hz(&fg_cfg, src_hz));
            {
                let mut fg = st.fg.lock().unwrap_or_else(|e| e.into_inner());
                fg.probe = probe;
            }
            set_sdl_hint("SDL_RENDER_DRIVER", "vulkan");
            set_sdl_hint("SDL_RENDER_VSYNC", "1");
        } else {
            set_sdl_hint("SDL_RENDER_DRIVER", "opengl");
            set_sdl_hint(
                "SDL_RENDER_VSYNC",
                if st.vsync.load(Ordering::Relaxed) {
                    "1"
                } else {
                    "0"
                },
            );
        }

        if unsafe { SDL_InitSubSystem(SDL_INIT_VIDEO) } != 0 {
            return None;
        }
        let title = CString::new("EverLive UVC").unwrap();
        let mut base_flags = if pwid != 0 {
            SDL_WINDOW_HIDDEN | SDL_WINDOW_RESIZABLE
        } else {
            SDL_WINDOW_SHOWN | SDL_WINDOW_RESIZABLE
        };
        if pwid == 0 && st.fullscreen.load(Ordering::Relaxed) {
            base_flags |= SDL_WINDOW_FULLSCREEN_DESKTOP;
        }

        let mut win = unsafe {
            SDL_CreateWindow(
                title.as_ptr(),
                SDL_WINDOWPOS_CENTERED,
                SDL_WINDOWPOS_CENTERED,
                cap_w.max(640) as i32,
                cap_h.max(360) as i32,
                base_flags
                    | if use_vk {
                        SDL_WINDOW_VULKAN
                    } else {
                        SDL_WINDOW_OPENGL
                    },
            )
        };
        if win.is_null() && use_vk {
            eprintln!("[UVC][WARN] Vulkan window creation failed; falling back to OpenGL");
            st.fg_fallback.store(true, Ordering::Release);
            use_vk = false;
            set_sdl_hint("SDL_RENDER_DRIVER", "opengl");
            win = unsafe {
                SDL_CreateWindow(
                    title.as_ptr(),
                    SDL_WINDOWPOS_CENTERED,
                    SDL_WINDOWPOS_CENTERED,
                    cap_w.max(640) as i32,
                    cap_h.max(360) as i32,
                    base_flags | SDL_WINDOW_OPENGL,
                )
            };
        }
        if win.is_null() {
            return None;
        }

        let ren_flags = if use_vk || st.vsync.load(Ordering::Relaxed) {
            SDL_RENDERER_ACCELERATED | SDL_RENDERER_PRESENTVSYNC
        } else {
            SDL_RENDERER_ACCELERATED
        };
        let mut ren = unsafe { SDL_CreateRenderer(win, -1, ren_flags) };
        if ren.is_null() && use_vk {
            eprintln!("[UVC][WARN] Vulkan renderer creation failed; falling back to OpenGL");
            unsafe { SDL_DestroyWindow(win) };
            st.fg_fallback.store(true, Ordering::Release);
            use_vk = false;
            set_sdl_hint("SDL_RENDER_DRIVER", "opengl");
            win = unsafe {
                SDL_CreateWindow(
                    title.as_ptr(),
                    SDL_WINDOWPOS_CENTERED,
                    SDL_WINDOWPOS_CENTERED,
                    cap_w.max(640) as i32,
                    cap_h.max(360) as i32,
                    base_flags | SDL_WINDOW_OPENGL,
                )
            };
            if win.is_null() {
                return None;
            }
            let gl_flags = if st.vsync.load(Ordering::Relaxed) {
                SDL_RENDERER_ACCELERATED | SDL_RENDERER_PRESENTVSYNC
            } else {
                SDL_RENDERER_ACCELERATED
            };
            ren = unsafe { SDL_CreateRenderer(win, -1, gl_flags) };
        }
        if ren.is_null() {
            unsafe { SDL_DestroyWindow(win) };
            return None;
        }

        {
            let mut fg = st.fg.lock().unwrap_or_else(|e| e.into_inner());
            fg.vulkan_active = use_vk;
        }
        if use_vk {
            update_native_config(&fg_cfg);
            update_native_ext(0, 0.0, fg_hp, 0, 0);
            update_native_source_hz(src_hz);
        }
        let tex = unsafe {
            SDL_CreateTexture(
                ren,
                SDL_PIXELFORMAT_YUY2,
                SDL_TEXTUREACCESS_STREAMING,
                cap_w as i32,
                cap_h as i32,
            )
        };

        let mut pres = Self {
            window: win,
            renderer: ren,
            texture: tex,
            tex_w: cap_w,
            tex_h: cap_h,
            parent_winid: pwid,
            parent_lost: false,
            embed_last_w: cap_w as i32,
            embed_last_h: cap_h as i32,
            embed_last_sync: Instant::now() - Duration::from_secs(1),
            font_init_attempted: false,
            stats: OsdStats::default(),
            stats_dest: OsdRect::default(),
            stats_built_at: Instant::now() - Duration::from_secs(10),
            card: OsdCard::default(),
            card_dest: OsdRect::default(),
            toast_tex: null_mut(),
            toast_w: 0,
            toast_h: 0,
            toast_scale: 0,
            toast_built: String::new(),
            toast_text: String::new(),
            toast_tone: OsdTone::Mint,
            toast_until: Instant::now(),
        };

        if pwid != 0 && !pres.embed_attach() {
            pres.parent_lost = true;
        }
        Some(pres)
    }

    fn embed_attach(&mut self) -> bool {
        if self.window.is_null() || self.parent_winid == 0 {
            return true;
        }
        let mut wminfo = SDL_SysWMinfo {
            version: SDL_version {
                major: 2,
                minor: 0,
                patch: 0,
            },
            subsystem: 0,
            info: unsafe { std::mem::zeroed() },
        };
        if unsafe { SDL_GetWindowWMInfo(self.window, &mut wminfo) } == 0
            || wminfo.subsystem != SDL_SYSWM_X11
        {
            eprintln!(
                "[UVC][WARN] Embedded mode requested (0x{:x}), but SDL is not using X11",
                self.parent_winid
            );
            return false;
        }
        let dpy = unsafe { wminfo.info.x11.display } as *mut Display;
        let sdl_xwin = unsafe { wminfo.info.x11.window } as Window;
        let parent_xwin = self.parent_winid as Window;

        let old_handler = unsafe { XSetErrorHandler(Some(x11_ignore_error)) };
        let mut attr: XWindowAttributes = unsafe { std::mem::zeroed() };
        if unsafe { XGetWindowAttributes(dpy, parent_xwin, &mut attr) } == 0 {
            unsafe { XSetErrorHandler(old_handler) };
            eprintln!(
                "[UVC][WARN] Embedded parent X11 window 0x{:x} is unavailable",
                self.parent_winid
            );
            return false;
        }

        self.embed_last_w = if attr.width > 1 { attr.width } else { 1280 };
        self.embed_last_h = if attr.height > 1 { attr.height } else { 720 };

        unsafe {
            XAddToSaveSet(dpy, sdl_xwin);
            XReparentWindow(dpy, sdl_xwin, parent_xwin, 0, 0);
            XMoveResizeWindow(
                dpy,
                sdl_xwin,
                0,
                0,
                self.embed_last_w as c_uint,
                self.embed_last_h as c_uint,
            );
            SDL_SetWindowSize(self.window, self.embed_last_w, self.embed_last_h);
            SDL_ShowWindow(self.window);
            XMoveResizeWindow(
                dpy,
                sdl_xwin,
                0,
                0,
                self.embed_last_w as c_uint,
                self.embed_last_h as c_uint,
            );
            XMapRaised(dpy, sdl_xwin);
            XSync(dpy, 0);
            XSetErrorHandler(old_handler);
        }
        self.embed_last_sync = Instant::now();
        true
    }

    fn embed_sync_size(&mut self, st: &DisplayState) -> bool {
        if self.window.is_null() {
            return true;
        }
        if self.parent_lost {
            return false;
        }
        if self.parent_winid == 0 {
            return true;
        }
        if self.embed_last_sync.elapsed() < Duration::from_millis(25) {
            return true;
        }
        self.embed_last_sync = Instant::now();

        let mut wminfo = SDL_SysWMinfo {
            version: SDL_version {
                major: 2,
                minor: 0,
                patch: 0,
            },
            subsystem: 0,
            info: unsafe { std::mem::zeroed() },
        };
        if unsafe { SDL_GetWindowWMInfo(self.window, &mut wminfo) } == 0
            || wminfo.subsystem != SDL_SYSWM_X11
        {
            return true;
        }
        let dpy = unsafe { wminfo.info.x11.display } as *mut Display;
        let sdl_xwin = unsafe { wminfo.info.x11.window } as Window;
        let parent_xwin = self.parent_winid as Window;

        let old_handler = unsafe { XSetErrorHandler(Some(x11_ignore_error)) };
        let mut root_ret: Window = 0;
        let mut cur_parent: Window = 0;
        let mut children: *mut Window = null_mut();
        let mut nchildren: c_uint = 0;
        if unsafe {
            XQueryTree(
                dpy,
                sdl_xwin,
                &mut root_ret,
                &mut cur_parent,
                &mut children,
                &mut nchildren,
            )
        } != 0
        {
            if !children.is_null() {
                unsafe { XFree(children as *mut c_void) };
            }
            if cur_parent != parent_xwin {
                unsafe {
                    XReparentWindow(dpy, sdl_xwin, parent_xwin, 0, 0);
                    XMapRaised(dpy, sdl_xwin);
                }
            }
        }

        let mut attr: XWindowAttributes = unsafe { std::mem::zeroed() };
        if unsafe { XGetWindowAttributes(dpy, parent_xwin, &mut attr) } == 0
            || attr.width <= 1
            || attr.height <= 1
        {
            unsafe {
                XSync(dpy, 0);
                XSetErrorHandler(old_handler);
                XUnmapWindow(dpy, sdl_xwin);
                XFlush(dpy);
            }
            self.parent_lost = true;
            st.headless.store(true, Ordering::Relaxed);
            return false;
        }

        if attr.width != self.embed_last_w || attr.height != self.embed_last_h {
            self.embed_last_w = attr.width;
            self.embed_last_h = attr.height;
            unsafe {
                SDL_SetWindowSize(self.window, attr.width, attr.height);
                XMoveResizeWindow(
                    dpy,
                    sdl_xwin,
                    0,
                    0,
                    attr.width as c_uint,
                    attr.height as c_uint,
                );
                XFlush(dpy);
            }
        }
        unsafe { XSetErrorHandler(old_handler) };
        true
    }

    fn embed_detach(&mut self) {
        if self.window.is_null() || self.parent_winid == 0 {
            return;
        }
        let mut wminfo = SDL_SysWMinfo {
            version: SDL_version {
                major: 2,
                minor: 0,
                patch: 0,
            },
            subsystem: 0,
            info: unsafe { std::mem::zeroed() },
        };
        if unsafe { SDL_GetWindowWMInfo(self.window, &mut wminfo) } != 0
            && wminfo.subsystem == SDL_SYSWM_X11
        {
            let dpy = unsafe { wminfo.info.x11.display } as *mut Display;
            let sdl_xwin = unsafe { wminfo.info.x11.window } as Window;
            let old_handler = unsafe { XSetErrorHandler(Some(x11_ignore_error)) };
            unsafe {
                XUnmapWindow(dpy, sdl_xwin);
                let root = default_root_window(dpy);
                XReparentWindow(dpy, sdl_xwin, root, 0, 0);
                XSync(dpy, 0);
                XSetErrorHandler(old_handler);
            }
        }
    }

    fn handle_events(&mut self, st: &DisplayState) {
        let mut ev: SDL_Event = unsafe { std::mem::zeroed() };
        while unsafe { SDL_PollEvent(&mut ev) } != 0 {
            let etype = unsafe { ev.type_ };
            if etype == SDL_QUIT {
                QUIT.store(true, Ordering::SeqCst);
            } else if etype == SDL_KEYDOWN {
                let sym = unsafe { ev.key.keysym.sym };
                let mod_ = unsafe { ev.key.keysym.mod_ };
                let alt = (mod_ & KMOD_ALT) != 0;
                let ctrl = (mod_ & KMOD_CTRL) != 0;

                if sym == SDLK_F || sym == SDLK_F11 {
                    if self.parent_winid != 0 {
                        println!("[HUB] TOGGLE_FULLSCREEN");
                        let _ = std::io::stdout().flush();
                    } else {
                        let next = !st.fullscreen.load(Ordering::Relaxed);
                        st.fullscreen.store(next, Ordering::Relaxed);
                        st.fullscreen_dirty.store(true, Ordering::Release);
                    }
                } else if sym == SDLK_ESCAPE {
                    if self.parent_winid != 0 {
                        println!("[HUB] EXIT_FULLSCREEN");
                        let _ = std::io::stdout().flush();
                    } else if st.fullscreen.load(Ordering::Relaxed) {
                        st.fullscreen.store(false, Ordering::Relaxed);
                        st.fullscreen_dirty.store(true, Ordering::Release);
                    } else {
                        QUIT.store(true, Ordering::SeqCst);
                    }
                } else if ctrl && sym == SDLK_R {
                    println!("[HUB] TOGGLE_RECORD");
                    let _ = std::io::stdout().flush();
                } else if alt && sym == SDLK_Z {
                    let next = !st.quicknav_visible.load(Ordering::Relaxed);
                    st.quicknav_visible.store(next, Ordering::Relaxed);
                } else if sym == SDLK_Q && self.parent_winid == 0 {
                    QUIT.store(true, Ordering::SeqCst);
                } else if sym == SDLK_M {
                    let m = !audio::is_muted();
                    audio::set_muted(m);
                    st.queue_toast(
                        if m { "Audio Muted" } else { "Audio Unmuted" },
                        if m { OsdTone::Warn } else { OsdTone::Mint },
                    );
                } else if sym == SDLK_TAB || sym == SDLK_O {
                    let next = !st.osd_enabled.load(Ordering::Relaxed);
                    st.osd_enabled.store(next, Ordering::Relaxed);
                    st.queue_toast(
                        if next { "OSD Enabled" } else { "OSD Hidden" },
                        OsdTone::Mint,
                    );
                } else if sym == SDLK_P {
                    let bottom = !st.osd_pos_bottom.load(Ordering::Relaxed);
                    st.osd_pos_bottom.store(bottom, Ordering::Relaxed);
                    st.queue_toast(
                        if bottom { "OSD: Bottom" } else { "OSD: Top" },
                        OsdTone::Mint,
                    );
                } else if sym == SDLK_H {
                    let cur = st.hdr_mode.load(Ordering::Relaxed);
                    let next = if cur == 2 { 1 } else { 2 };
                    st.hdr_mode.store(next, Ordering::Relaxed);
                    st.queue_toast(
                        if next == 1 {
                            "HDR Tonemap: ON"
                        } else {
                            "HDR Tonemap: OFF"
                        },
                        OsdTone::Mint,
                    );
                } else if sym == SDLK_A {
                    let cur = st.aspect.load(Ordering::Relaxed);
                    let next = (cur + 1) % 4;
                    st.aspect.store(next, Ordering::Relaxed);
                    let lbl = aspect_mode_label(AspectMode::from_i32(next));
                    st.queue_toast(&format!("Aspect: {lbl}"), OsdTone::Mint);
                } else if sym == SDLK_G || sym == SDLK_F9 {
                    let mut fg = st.fg.lock().unwrap_or_else(|e| e.into_inner());
                    let prev_mode = fg.cfg.mode;
                    let next_mult = if fg.cfg.mode == EVERLIVE_FG_OFF {
                        2
                    } else if fg.cfg.multiplier < 4 {
                        fg.cfg.multiplier + 1
                    } else {
                        0
                    };
                    if next_mult == 0 {
                        fg.cfg.mode = EVERLIVE_FG_OFF;
                    } else {
                        fg.cfg.multiplier = next_mult;
                        fg.cfg.mode = if fg.dedup {
                            EVERLIVE_FG_30_TO_60
                        } else {
                            EVERLIVE_FG_60_TO_120
                        };
                    }
                    let need_rebuild =
                        (prev_mode == EVERLIVE_FG_OFF) != (fg.cfg.mode == EVERLIVE_FG_OFF);
                    let cfg_copy = fg.cfg;
                    let hp_copy = fg.hud_protect;
                    let src_hz = if fg.raw_fps >= 1.0 {
                        fg.raw_fps
                    } else {
                        st.rate_hz_x100.load(Ordering::Relaxed) as f64 / 100.0
                    };
                    drop(fg);
                    update_native_config(&cfg_copy);
                    update_native_ext(0, 0.0, hp_copy, 0, 0);
                    update_pacer_hz(target_output_hz(&cfg_copy, src_hz));
                    if need_rebuild {
                        st.fg_rebuild_dirty.store(true, Ordering::Release);
                    }
                    println!("[HUB] FG_MULT {next_mult}");
                    let _ = std::io::stdout().flush();
                    let msg = if next_mult == 0 {
                        "FrameGen: OFF".to_string()
                    } else {
                        format!("FrameGen: {next_mult}x")
                    };
                    st.queue_toast(&msg, OsdTone::Mint);
                }
            }
        }
    }

    fn render_osd(&mut self, st: &DisplayState, win_w: i32, win_h: i32) {
        if st.streamer_mode.load(Ordering::Relaxed) {
            return;
        }
        if !everlive_osd_available() {
            if !self.font_init_attempted {
                self.font_init_attempted = true;
                unsafe { everlive_osd_init() };
            }
            if !everlive_osd_available() {
                return;
            }
        }

        let bottom = st.osd_pos_bottom.load(Ordering::Relaxed);
        let osd_scale = (win_h as f32 / 1080.0).max(0.5);
        let show_card =
            st.quicknav_visible.load(Ordering::Relaxed) || st.osd_mode.load(Ordering::Relaxed) == 2;

        if show_card {
            let sig_live = st.signal_locked.load(Ordering::Relaxed);
            let w = st.width.load(Ordering::Relaxed);
            let h = st.height.load(Ordering::Relaxed);
            let fps = (st.rate_hz_x100.load(Ordering::Relaxed) + 50) / 100;
            let src_lbl = if sig_live && w > 0 && h > 0 {
                format!("{h}p{fps}")
            } else {
                "No signal".to_string()
            };
            let aud = audio::snapshot();
            let details = format!("{src_lbl} • UVC • {} ch {} Hz", aud.channels, aud.rate_hz);
            let title_c = CString::new("UVC").unwrap();
            let details_c = CString::new(details).unwrap_or_else(|_| CString::new("").unwrap());
            let (card_entries, card_count, active_card) = {
                let g = st.cards.lock().unwrap_or_else(|e| e.into_inner());
                (g.cards, g.count, g.active)
            };
            let snap = OsdSnapshot {
                title: title_c.as_ptr(),
                details: details_c.as_ptr(),
                cards: card_entries.as_ptr(),
                card_count: card_count as c_int,
                active_card_index: active_card,
                signal_live: sig_live,
                show_input: false,
                input_index: 0,
                aspect_index: st.aspect.load(Ordering::Relaxed),
                scale_integer: ScaleMode::from_i32(st.scale.load(Ordering::Relaxed))
                    == ScaleMode::Integer,
                pip: false,
                muted: aud.muted,
                fullscreen: st.fullscreen.load(Ordering::Relaxed),
                recording: st.recording.load(Ordering::Relaxed),
                stats_active: st.osd_enabled.load(Ordering::Relaxed),
                interactive: false,
                hover_action: OsdAction::None,
                volume_pct: (aud.gain * 100.0).round() as i32,
            };
            unsafe {
                everlive_osd_build_card(
                    self.renderer,
                    &snap,
                    osd_scale,
                    win_w,
                    win_h,
                    &mut self.card,
                );
            }
            if !self.card.texture.is_null() {
                place_card(
                    &mut self.card_dest,
                    &self.card,
                    bottom,
                    osd_scale,
                    win_w,
                    win_h,
                );
                let dst = SDL_Rect {
                    x: self.card_dest.x,
                    y: self.card_dest.y,
                    w: self.card_dest.w,
                    h: self.card_dest.h,
                };
                unsafe {
                    SDL_RenderCopy(
                        self.renderer,
                        self.card.texture as *mut SDL_Texture,
                        null(),
                        &dst,
                    );
                }
            }
        }

        if st.osd_enabled.load(Ordering::Relaxed) {
            if self.stats.texture.is_null()
                || self.stats_built_at.elapsed() >= Duration::from_millis(500)
            {
                let sig_live = st.signal_locked.load(Ordering::Relaxed);
                let w = st.width.load(Ordering::Relaxed);
                let h = st.height.load(Ordering::Relaxed);
                let fps = st.fps_x100.load(Ordering::Relaxed) as f64 / 100.0;
                let aud = audio::snapshot();
                let header = format_stats_header(Some("UVC"), 0);
                let row1 = format_stats_row1(sig_live, w, h, w, h, fps, None);
                let row2 = format_stats_row2(
                    sig_live,
                    Some("YUYV"),
                    Some(aspect_mode_label(AspectMode::from_i32(
                        st.aspect.load(Ordering::Relaxed),
                    ))),
                    ScaleMode::from_i32(st.scale.load(Ordering::Relaxed)) == ScaleMode::Integer,
                    aud.channels,
                    aud.muted,
                    (aud.gain * 100.0).round() as i32,
                    None,
                );
                let max_w = stats_max_width(win_w, self.card.width, osd_scale);
                if let (Ok(hc), Ok(r1c), Ok(r2c)) =
                    (CString::new(header), CString::new(row1), CString::new(row2))
                {
                    unsafe {
                        everlive_osd_build_stats(
                            self.renderer,
                            hc.as_ptr(),
                            sig_live,
                            r1c.as_ptr(),
                            r2c.as_ptr(),
                            max_w,
                            OsdAction::None,
                            osd_scale,
                            win_w,
                            win_h,
                            &mut self.stats,
                        );
                    }
                    self.stats_built_at = Instant::now();
                }
            }
            if !self.stats.texture.is_null() {
                place_stats(
                    &mut self.stats_dest,
                    &self.stats,
                    bottom,
                    Some(&self.card_dest),
                    show_card && !self.card.texture.is_null(),
                    osd_scale,
                    win_w,
                    win_h,
                );
                unsafe {
                    everlive_osd_render_stats(
                        self.renderer,
                        &self.stats,
                        &self.stats_dest,
                        win_w,
                        win_h,
                    );
                }
            }
        } else if !self.stats.texture.is_null() {
            unsafe { everlive_osd_destroy_stats(&mut self.stats) };
        }

        if let Some((msg, tone)) = st.take_toast() {
            self.toast_text = msg;
            self.toast_tone = tone;
            self.toast_until = Instant::now() + Duration::from_millis(2500);
        }
        if !self.toast_text.is_empty() && Instant::now() < self.toast_until {
            let want_scale = (osd_scale * 1000.0 + 0.5) as i32;
            if self.toast_tex.is_null()
                || self.toast_built != self.toast_text
                || self.toast_scale != want_scale
            {
                if let Ok(msg_c) = CString::new(self.toast_text.as_str()) {
                    let ok = unsafe {
                        everlive_osd_build_toast(
                            self.renderer,
                            msg_c.as_ptr(),
                            self.toast_tone,
                            win_h,
                            &mut self.toast_tex,
                            &mut self.toast_w,
                            &mut self.toast_h,
                            &mut self.toast_scale,
                        )
                    };
                    if ok {
                        self.toast_built = self.toast_text.clone();
                    }
                }
            }
            if !self.toast_tex.is_null() {
                let gap = ((EVERLIVE_OSD_NOTIFY_GAP * EVERLIVE_OSD_HUB_SCALE * osd_scale + 0.5)
                    as i32)
                    .max(6);
                let edge = ((EVERLIVE_OSD_BAR_PAD_X * EVERLIVE_OSD_HUB_SCALE * osd_scale + 0.5)
                    as i32)
                    .max(8);
                let y = if st.osd_enabled.load(Ordering::Relaxed)
                    && !self.stats.texture.is_null()
                    && self.stats_dest.h > 0
                {
                    if bottom {
                        self.stats_dest.y - self.toast_h - gap
                    } else {
                        self.stats_dest.y + self.stats_dest.h + gap
                    }
                } else if bottom {
                    win_h - self.toast_h - edge
                } else {
                    edge
                };
                let dst = SDL_Rect {
                    x: (win_w - self.toast_w) / 2,
                    y: y.max(8).min((win_h - self.toast_h - 8).max(8)),
                    w: self.toast_w,
                    h: self.toast_h,
                };
                unsafe {
                    SDL_RenderCopy(
                        self.renderer,
                        self.toast_tex as *mut SDL_Texture,
                        null(),
                        &dst,
                    );
                }
            }
        }
    }

    fn present_frame(&mut self, st: &DisplayState, yuyv: Option<&[u8]>, cap_w: u32, cap_h: u32) {
        if st.vsync_dirty.swap(false, Ordering::AcqRel) {
            unsafe {
                SDL_RenderSetVSync(
                    self.renderer,
                    if st.vsync.load(Ordering::Relaxed) {
                        1
                    } else {
                        0
                    },
                );
            }
        }
        if st.fullscreen_dirty.swap(false, Ordering::AcqRel) && self.parent_winid == 0 {
            let fs = st.fullscreen.load(Ordering::Relaxed);
            unsafe {
                SDL_SetWindowFullscreen(
                    self.window,
                    if fs { SDL_WINDOW_FULLSCREEN_DESKTOP } else { 0 },
                );
            }
        }

        if let Some(frame) = yuyv {
            if self.texture.is_null() || self.tex_w != cap_w || self.tex_h != cap_h {
                if !self.texture.is_null() {
                    unsafe { SDL_DestroyTexture(self.texture) };
                }
                self.texture = unsafe {
                    SDL_CreateTexture(
                        self.renderer,
                        SDL_PIXELFORMAT_YUY2,
                        SDL_TEXTUREACCESS_STREAMING,
                        cap_w as i32,
                        cap_h as i32,
                    )
                };
                self.tex_w = cap_w;
                self.tex_h = cap_h;
            }
            if !self.texture.is_null() {
                unsafe {
                    SDL_UpdateTexture(
                        self.texture,
                        null_mut(),
                        frame.as_ptr() as *const c_void,
                        (cap_w * 2) as i32,
                    );
                }
            }
        }

        unsafe {
            let mut ww = 0;
            let mut wh = 0;
            if SDL_GetRendererOutputSize(self.renderer, &mut ww, &mut wh) != 0 || ww <= 0 || wh <= 0
            {
                SDL_GetWindowSize(self.window, &mut ww, &mut wh);
            }
            let ww = ww.max(1);
            let wh = wh.max(1);

            SDL_SetRenderDrawColor(self.renderer, 0, 0, 0, 255);
            SDL_RenderClear(self.renderer);
            if !self.texture.is_null() {
                let aspect = AspectMode::from_i32(st.aspect.load(Ordering::Relaxed));
                let scale = ScaleMode::from_i32(st.scale.load(Ordering::Relaxed));
                let dst = compute_dest_rect(ww, wh, cap_w, cap_h, aspect, scale);
                SDL_RenderCopy(self.renderer, self.texture, null_mut(), &dst);
            }
            self.render_osd(st, ww, wh);
            SDL_RenderPresent(self.renderer);
        }
    }
}

impl Drop for SdlPresenter {
    fn drop(&mut self) {
        self.embed_detach();
        unsafe {
            everlive_osd_destroy_stats(&mut self.stats);
            everlive_osd_destroy_card(&mut self.card);
            if !self.toast_tex.is_null() {
                SDL_DestroyTexture(self.toast_tex as *mut SDL_Texture);
            }
            if everlive_osd_available() {
                everlive_osd_shutdown();
            }
            if !self.texture.is_null() {
                SDL_DestroyTexture(self.texture);
            }
            if !self.renderer.is_null() {
                SDL_DestroyRenderer(self.renderer);
            }
            if !self.window.is_null() {
                SDL_DestroyWindow(self.window);
            }
        }
    }
}

/* ------------------------------------------------------------------ */
/* Entrypoint                                                         */
/* ------------------------------------------------------------------ */

pub fn run() -> i32 {
    let cfg: DisplayConfig = match parse_args(std::env::args()) {
        Ok(CliAction::Help) => {
            print!("{}", usage("everlive-display"));
            return 0;
        }
        Ok(CliAction::Run(c)) => *c,
        Err(e) => {
            eprintln!("[UVC] {e}");
            return 2;
        }
    };

    unsafe {
        libc::signal(libc::SIGINT, on_sig as *const () as libc::sighandler_t);
        libc::signal(libc::SIGTERM, on_sig as *const () as libc::sighandler_t);
        libc::signal(libc::SIGPIPE, libc::SIG_IGN);
        SDL_Init(0);
    }

    audio::set_gain(cfg.volume);

    let Some(dev) = cfg.device.clone().or_else(detect_uvc_device) else {
        eprintln!("[UVC] No USB/UVC capture device found.");
        unsafe { SDL_Quit() };
        return 1;
    };

    let Ok(mut cap) = UvcCapture::open(&dev, cfg.pixel_pref) else {
        eprintln!("[UVC] Failed to open V4L2 capture device {dev}");
        unsafe { SDL_Quit() };
        return 1;
    };

    let state = DisplayState::from_config(&cfg);
    state.width.store(cap.width, Ordering::Relaxed);
    state.height.store(cap.height, Ordering::Relaxed);
    state
        .hdr_detected
        .store(cap.hdr_detected, Ordering::Relaxed);
    state.streaming.store(true, Ordering::Relaxed);
    let _ = GLOBAL_STATE.set(Arc::clone(&state));

    let frame_stride = cap.width * cap.height * 2;
    let fs = FrameStore::create(&FrameStoreConfig {
        name: &cfg.shm_name,
        pci_bdf: Some("everlive:uvc"),
        port_count: 1,
        slot_count: 3,
        frame_stride,
    });

    let mut ipc = IpcServer::new();
    let ipc_cfg = IpcServerConfig {
        version: env!("CARGO_PKG_VERSION").to_string(),
        socket_override: cfg.ipc_socket.clone(),
        log_prefix: "UVC".to_string(),
        dispatch: Some(Arc::new(ipc_dispatch)),
    };
    if ipc.init(&ipc_cfg) >= 0 {
        let _ = ipc.start_thread();
    }

    let mut audio_pipe = AudioPipeline::start(
        cfg.no_audio,
        cfg.audio_dev.clone(),
        cfg.pw_node.clone(),
        cfg.audio_tap.clone(),
    );

    let mut yuyv = vec![0u8; (cap.width * cap.height * 2) as usize];
    let mut presenter: Option<SdlPresenter> = if !state.headless.load(Ordering::Relaxed) {
        SdlPresenter::create(&state, cap.width, cap.height)
    } else {
        None
    };

    let start_instant = Instant::now();
    let mut fps_win_start = Instant::now();
    let mut fps_win_frames = 0u32;

    while !QUIT.load(Ordering::SeqCst) {
        if state.mode_dirty.swap(false, Ordering::AcqRel)
            || state.fg_rebuild_dirty.swap(false, Ordering::AcqRel)
        {
            let want_headless = state.headless.load(Ordering::Relaxed);
            presenter = None;
            if !want_headless {
                presenter = SdlPresenter::create(&state, cap.width, cap.height);
            }
        }

        if let Some(ref mut pres) = presenter {
            pres.handle_events(&state);
            if !pres.embed_sync_size(&state) {
                presenter = None;
            }
        }

        let timeout = if presenter.is_some() { 16 } else { 50 };
        let frame_t0 = Instant::now();
        let mut should_present = false;
        let got_frame = match cap.poll_frame(&mut yuyv, timeout) {
            Ok(true) => {
                state.signal_locked.store(true, Ordering::Relaxed);
                let frame_idx = state.frames.fetch_add(1, Ordering::Relaxed) + 1;
                if frame_idx % 60 == 0 {
                    state
                        .hdr_detected
                        .store(cap.refresh_hdr_status(), Ordering::Relaxed);
                }
                let hdr_active = state.effective_hdr_active();
                let exp_ev = state.hdr_exposure();
                apply_hdr_exposure_yuyv(&mut yuyv, hdr_active, exp_ev);

                if let Some(store) = fs.as_ref() {
                    let _ = store.publish(0, &yuyv, cap.width, cap.height, false, true);
                }

                let mut sync_hz: Option<(FgConfig, f64)> = None;
                {
                    let mut fg = state.fg.lock().unwrap_or_else(|e| e.into_inner());
                    fg.raw_win_frames += 1;
                    let now_us = start_instant.elapsed().as_micros() as u64;
                    let skip_dup = if fg.dedup || fg.cfg.mode == EVERLIVE_FG_30_TO_60 {
                        let cls = fg.cadence.classify(&yuyv, now_us);
                        fg.cfg.mode != EVERLIVE_FG_OFF && cls == EVERLIVE_FG_DUPLICATE
                    } else {
                        false
                    };
                    should_present = !skip_dup;
                    if should_present {
                        fg.present_win_frames += 1;
                    }
                    let elapsed = fg.raw_win_start.elapsed().as_secs_f64();
                    if elapsed >= 0.5 {
                        let raw_fps = fg.raw_win_frames as f64 / elapsed;
                        let p_elapsed = fg.present_win_start.elapsed().as_secs_f64().max(0.001);
                        fg.raw_fps = raw_fps;
                        fg.present_fps = fg.present_win_frames as f64 / p_elapsed;
                        fg.raw_win_frames = 0;
                        fg.raw_win_start = Instant::now();
                        fg.present_win_frames = 0;
                        fg.present_win_start = Instant::now();
                        if fg.cfg.mode != EVERLIVE_FG_OFF {
                            let src_hz = if fg.dedup || fg.cfg.mode == EVERLIVE_FG_30_TO_60 {
                                fg.cadence.unique_fps().max(raw_fps * 0.5)
                            } else {
                                raw_fps
                            };
                            sync_hz = Some((fg.cfg, src_hz));
                        }
                    }
                }
                if let Some((fg_cfg, src_hz)) = sync_hz {
                    update_native_source_hz(src_hz);
                    update_pacer_hz(target_output_hz(&fg_cfg, src_hz));
                }

                fps_win_frames += 1;
                let elapsed = fps_win_start.elapsed().as_secs_f64();
                if elapsed >= 0.5 {
                    let fps_x100 = ((fps_win_frames as f64 / elapsed) * 100.0).round() as u32;
                    state.fps_x100.store(fps_x100, Ordering::Relaxed);
                    fps_win_frames = 0;
                    fps_win_start = Instant::now();
                }
                true
            }
            Ok(false) => false,
            Err(_) => {
                state.signal_locked.store(false, Ordering::Relaxed);
                state.dropped.fetch_add(1, Ordering::Relaxed);
                false
            }
        };

        if let Some(ref mut pres) = presenter {
            if !got_frame || should_present {
                pres.present_frame(
                    &state,
                    if got_frame && should_present {
                        Some(&yuyv)
                    } else {
                        None
                    },
                    cap.width,
                    cap.height,
                );
            }
            if got_frame && should_present {
                state
                    .latency_us
                    .store(frame_t0.elapsed().as_micros() as u64, Ordering::Relaxed);
            }
        }
    }

    drop(presenter);
    audio_pipe.stop();
    state.streaming.store(false, Ordering::Relaxed);
    unsafe { SDL_Quit() };
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hdr_auto_mode_follows_hdr_detected_and_fg_rebuild_triggers() {
        let cfg = DisplayConfig::default();
        let st = DisplayState::from_config(&cfg);
        // mode 0 = auto: follows hdr_detected.
        st.hdr_mode.store(0, Ordering::Relaxed);
        st.hdr_detected.store(false, Ordering::Relaxed);
        assert!(!st.effective_hdr_active());
        st.hdr_detected.store(true, Ordering::Relaxed);
        assert!(st.effective_hdr_active());
        // mode 1 = on, mode 2 = off.
        st.hdr_mode.store(2, Ordering::Relaxed);
        assert!(!st.effective_hdr_active());
        st.hdr_mode.store(1, Ordering::Relaxed);
        st.hdr_detected.store(false, Ordering::Relaxed);
        assert!(st.effective_hdr_active());

        // fg.set off -> 2x sets fg_rebuild_dirty.
        assert!(!st.fg_rebuild_dirty.load(Ordering::Relaxed));
        let res = handle_ipc_method(
            &st,
            "fg.set",
            r#"{"method":"fg.set","params":{"mode":"2x"}}"#,
        )
        .unwrap();
        assert!(res.contains("\"mode\":\"60to120\""));
        assert!(st.fg_rebuild_dirty.swap(false, Ordering::Relaxed));
        let res_off = handle_ipc_method(
            &st,
            "fg.set",
            r#"{"method":"fg.set","params":{"mode":"off"}}"#,
        )
        .unwrap();
        assert!(res_off.contains("\"mode\":\"off\""));
        assert!(st.fg_rebuild_dirty.load(Ordering::Relaxed));
    }

    #[test]
    fn compute_dest_rect_covers_aspect_scale_and_anamorphic() {
        // 16:9 source in 16:9 window -> full window.
        let r = compute_dest_rect(1920, 1080, 1920, 1080, AspectMode::Auto, ScaleMode::Fit);
        assert_eq!((r.x, r.y, r.w, r.h), (0, 0, 1920, 1080));

        // 4:3 aspect in 1920x1080 -> 1440x1080 centered at x=240.
        let r = compute_dest_rect(1920, 1080, 1920, 1080, AspectMode::Four3, ScaleMode::Fit);
        assert_eq!((r.x, r.y, r.w, r.h), (240, 0, 1440, 1080));

        // 16:9 aspect in 1280x1024 -> 1280x720 centered at y=152.
        let r = compute_dest_rect(1280, 1024, 1920, 1080, AspectMode::Sixteen9, ScaleMode::Fit);
        assert_eq!((r.x, r.y, r.w, r.h), (0, 152, 1280, 720));

        // Fill / Stretch fills output regardless of source aspect.
        let r = compute_dest_rect(1920, 1080, 640, 480, AspectMode::Fill, ScaleMode::Fit);
        assert_eq!((r.x, r.y, r.w, r.h), (0, 0, 1920, 1080));
        let r = compute_dest_rect(1920, 1080, 640, 480, AspectMode::Auto, ScaleMode::Stretch);
        assert_eq!((r.x, r.y, r.w, r.h), (0, 0, 1920, 1080));

        // Integer scaling: 640x480 inside 1920x1080 -> 2x = 1280x960 centered.
        let r = compute_dest_rect(1920, 1080, 640, 480, AspectMode::Auto, ScaleMode::Integer);
        assert_eq!((r.x, r.y, r.w, r.h), (320, 60, 1280, 960));

        // Anamorphic 720x480 -> treated as 4:3 (1440x1080 in 1920x1080).
        let r = compute_dest_rect(1920, 1080, 720, 480, AspectMode::Auto, ScaleMode::Fit);
        assert_eq!((r.x, r.y, r.w, r.h), (240, 0, 1440, 1080));
    }

    #[test]
    fn hdr_exposure_lut_and_yuyv_transform() {
        let mut buf = [128u8, 128, 128, 128];
        // No-op when SDR and exposure 0.
        apply_hdr_exposure_yuyv(&mut buf, false, 0.0);
        assert_eq!(buf, [128, 128, 128, 128]);

        // Positive EV brightens luma while leaving chroma untouched.
        apply_hdr_exposure_yuyv(&mut buf, false, 1.0);
        assert!(buf[0] > 128 && buf[2] > 128);
        assert_eq!(buf[1], 128);
        assert_eq!(buf[3], 128);

        // HDR tonemapping compresses mid-PQ values cleanly into [16, 235].
        let lut = build_y_lut(true, 0.0);
        assert_eq!(lut[16], 16);
        assert!(lut[128] > 16 && lut[128] <= 235);
    }

    #[test]
    fn status_get_matches_hub_telemetry_schema() {
        let st = DisplayState::from_config(&DisplayConfig::default());
        st.streaming.store(true, Ordering::Relaxed);
        st.signal_locked.store(true, Ordering::Relaxed);
        st.width.store(1920, Ordering::Relaxed);
        st.height.store(1080, Ordering::Relaxed);
        st.rate_hz_x100.store(6000, Ordering::Relaxed);
        st.fps_x100.store(5994, Ordering::Relaxed);
        st.frames.store(120, Ordering::Relaxed);

        let reply = handle_ipc_method(&st, "status.get", r#"{"method":"status.get"}"#).unwrap();
        for key in [
            "\"proto\":1",
            "\"version\":",
            "\"pid\":",
            "\"headless\":false",
            "\"streaming\":true",
            "\"signal\":{",
            "\"locked\":true",
            "\"width\":1920",
            "\"height\":1080",
            "\"interlaced\":false",
            "\"rate_hz\":60.00",
            "\"video\":{",
            "\"fps\":59.94",
            "\"frames\":120",
            "\"dropped\":0",
            "\"latency_ms\":",
            "\"output_width\":1920",
            "\"output_height\":1080",
            "\"audio\":{",
            "\"state\":",
            "\"label\":",
            "\"rate_hz\":48000",
            "\"channels\":2",
            "\"layout\":\"stereo\"",
            "\"gain\":",
            "\"muted\":",
            "\"osd\":{",
            "\"enabled\":true",
            "\"position\":\"top\"",
            "\"aspect\":\"auto\"",
            "\"scale\":\"fit\"",
            "\"vsync\":true",
            "\"fullscreen\":false",
            "\"framegen\":{",
        ] {
            assert!(reply.contains(key), "missing {key} in {reply}");
        }
    }

    #[test]
    fn ipc_dispatch_handles_all_new_methods() {
        let st = DisplayState::from_config(&DisplayConfig::default());

        assert_eq!(handle_ipc_method(&st, "ping", "{}").unwrap(), "\"pong\"");
        let hello = handle_ipc_method(&st, "hello", "{}").unwrap();
        assert!(hello.contains("\"aspect.set\""));
        assert!(hello.contains("\"fg.set\""));
        assert!(hello.contains("\"mode.set\""));

        let r = handle_ipc_method(
            &st,
            "aspect.set",
            r#"{"method":"aspect.set","params":{"mode":"16:9"}}"#,
        )
        .unwrap();
        assert!(r.contains("\"aspect\":\"16:9\""));
        assert_eq!(
            st.aspect.load(Ordering::Relaxed),
            AspectMode::Sixteen9 as i32
        );

        let r = handle_ipc_method(
            &st,
            "scale.set",
            r#"{"method":"scale.set","params":{"mode":"integer"}}"#,
        )
        .unwrap();
        assert!(r.contains("\"scale\":\"integer\""));
        assert_eq!(st.scale.load(Ordering::Relaxed), ScaleMode::Integer as i32);

        let r = handle_ipc_method(
            &st,
            "fg.set",
            r#"{"method":"fg.set","params":{"multiplier":3,"dedup":true,"hud_protect":2}}"#,
        )
        .unwrap();
        assert!(r.contains("\"multiplier\":3"));
        assert!(r.contains("\"deduplicator_active\":true"));
        assert!(r.contains("\"hud_protect\":2"));

        let r = handle_ipc_method(
            &st,
            "hdr.exposure",
            r#"{"method":"hdr.exposure","params":{"exposure":1.25}}"#,
        )
        .unwrap();
        assert!(r.contains("\"exposure\":1.25"));

        let r = handle_ipc_method(
            &st,
            "vsync.set",
            r#"{"method":"vsync.set","params":{"enabled":false}}"#,
        )
        .unwrap();
        assert!(r.contains("\"vsync\":false"));
        assert!(!st.vsync.load(Ordering::Relaxed));

        let r = handle_ipc_method(
            &st,
            "fullscreen.set",
            r#"{"method":"fullscreen.set","params":{"enabled":true}}"#,
        )
        .unwrap();
        assert!(r.contains("\"fullscreen\":true"));
        assert!(st.fullscreen.load(Ordering::Relaxed));

        let r = handle_ipc_method(
            &st,
            "osd.position.set",
            r#"{"method":"osd.position.set","params":{"pos":"bottom"}}"#,
        )
        .unwrap();
        assert!(r.contains("\"position\":\"bottom\""));
        assert!(st.osd_pos_bottom.load(Ordering::Relaxed));

        let r = handle_ipc_method(
            &st,
            "mode.set",
            r#"{"method":"mode.set","params":{"mode":"gaming","parent_winid":"0x3600001"}}"#,
        )
        .unwrap();
        assert!(r.contains("\"mode\":\"gaming\""));
        assert_eq!(st.parent_winid.load(Ordering::Relaxed), 0x3600001);
        assert!(!st.headless.load(Ordering::Relaxed));

        assert!(handle_ipc_method(&st, "no.such.method", "{}").is_err());
    }
}
