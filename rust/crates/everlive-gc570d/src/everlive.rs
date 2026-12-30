// SPDX-License-Identifier: GPL-2.0-only
//! EverLive GC570D SDL2/X11/Vulkan presentation, OSD, audio playback, and
//! FrameGen frontend (`gc570d_everlive.c`).

use std::ffi::{c_char, c_void, CStr, CString};
use std::io::Write as _;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, AtomicU64, AtomicU8, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

use everlive_core::framegen::{
    apply_env, clamp_multiplier, mode_name, update_native_config, update_native_source_hz,
    update_pacer_hz, write_toml, FgCadence, FgConfig, FgProbe, FgStats, EVERLIVE_FG_30_TO_60,
    EVERLIVE_FG_OFF, EVERLIVE_FG_UNIQUE,
};
use everlive_core::osd::{
    format_stats_header, format_stats_row1, format_stats_row2, parse_cards, place_card,
    place_popup, place_stats, stats_hit, stats_max_width, OsdAction, OsdCard, OsdCardEntry,
    OsdPopup, OsdPopupKind, OsdRect, OsdSnapshot, OsdStats, OsdTone, EVERLIVE_OSD_BAR_PAD_X,
    EVERLIVE_OSD_HUB_SCALE, EVERLIVE_OSD_MAX_CARDS, EVERLIVE_OSD_NOTIFY_GAP,
    EVERLIVE_OSD_VOLUME_MAX,
};
use everlive_osd::osd_render::{
    everlive_osd_available, everlive_osd_build_card, everlive_osd_build_details,
    everlive_osd_build_popup, everlive_osd_build_stats, everlive_osd_build_toast,
    everlive_osd_build_tooltip, everlive_osd_destroy_card, everlive_osd_destroy_popup,
    everlive_osd_destroy_stats, everlive_osd_init, everlive_osd_render_details,
    everlive_osd_render_stats, everlive_osd_render_tooltip,
};
use everlive_osd::sdl_ffi::{
    sdl_error_string, SDL_AudioDeviceID, SDL_AudioSpec, SDL_ClearQueuedAudio, SDL_CloseAudioDevice,
    SDL_CreateRenderer, SDL_CreateTexture, SDL_CreateWindow, SDL_DestroyRenderer,
    SDL_DestroyTexture, SDL_DestroyWindow, SDL_Event, SDL_GetQueuedAudioSize, SDL_GetRendererInfo,
    SDL_GetRendererOutputSize, SDL_GetWindowFlags, SDL_GetWindowSize, SDL_GetWindowWMInfo,
    SDL_InitSubSystem, SDL_OpenAudioDevice, SDL_PauseAudioDevice, SDL_Point, SDL_PointInRect,
    SDL_PollEvent, SDL_QueueAudio, SDL_Quit, SDL_Rect, SDL_RenderClear, SDL_RenderCopy,
    SDL_RenderPresent, SDL_RenderSetVSync, SDL_Renderer, SDL_RendererInfo, SDL_SetHint,
    SDL_SetRenderDrawColor, SDL_SetTextureBlendMode, SDL_SetWindowFullscreen, SDL_SetWindowSize,
    SDL_ShowCursor, SDL_ShowWindow, SDL_SysWMinfo, SDL_Texture, SDL_UpdateTexture, SDL_Window,
    SDL_version, AUDIO_S16LSB, KMOD_ALT, SDL_BLENDMODE_BLEND, SDL_BUTTON_LEFT, SDL_BUTTON_LMASK,
    SDL_BUTTON_RIGHT, SDL_DISABLE, SDL_ENABLE, SDL_HINT_APP_NAME, SDL_HINT_RENDER_DRIVER,
    SDL_HINT_RENDER_SCALE_QUALITY, SDL_HINT_RENDER_VSYNC, SDL_HINT_VIDEODRIVER, SDL_INIT_AUDIO,
    SDL_INIT_VIDEO, SDL_KEYDOWN, SDL_MOUSEBUTTONDOWN, SDL_MOUSEBUTTONUP, SDL_MOUSEMOTION,
    SDL_PIXELFORMAT_YUY2, SDL_PRESSED, SDL_QUIT, SDL_RELEASED, SDL_RENDERER_ACCELERATED,
    SDL_RENDERER_PRESENTVSYNC, SDL_SYSWM_X11, SDL_TEXTUREACCESS_STREAMING, SDL_WINDOWEVENT,
    SDL_WINDOWEVENT_LEAVE, SDL_WINDOWPOS_CENTERED, SDL_WINDOW_BORDERLESS, SDL_WINDOW_FULLSCREEN,
    SDL_WINDOW_FULLSCREEN_DESKTOP, SDL_WINDOW_HIDDEN, SDL_WINDOW_OPENGL, SDL_WINDOW_RESIZABLE,
    SDL_WINDOW_SHOWN, SDL_WINDOW_VULKAN,
};
use everlive_osd::x11_ffi::{
    default_root_window, pointer_hits_window, Display, Window, XAddToSaveSet, XErrorEvent,
    XErrorHandler, XFlush, XFree, XGetWindowAttributes, XMapRaised, XMoveResizeWindow,
    XQueryPointer, XQueryTree, XReparentWindow, XSetErrorHandler, XSync, XTranslateCoordinates,
    XWindowAttributes, BUTTON1_MASK, IS_VIEWABLE,
};
use libc::{c_int, c_uint};

use crate::dev::Gc570dDev;
use crate::regs::{GC570D_HEIGHT, GC570D_WIDTH};
use crate::runtime::{ktime_get_ns, msleep};
use crate::userspace::Gc570dOptions;
use crate::video::{GC570D_NO_SIGNAL_HEIGHT, GC570D_NO_SIGNAL_WIDTH, GC570D_NO_SIGNAL_YUYV};

const EVERLIVE_FRAME_BYTES: usize = 1920 * 1080 * 2;
const EVERLIVE_STATUS_NS: u64 = 1_000_000_000;
const QUICKNAV_IDLE_NS: u64 = 3_000_000_000;
const TOAST_DURATION_NS: u64 = 2_200_000_000;

const SDL_BLENDMODE_NONE: c_int = 0;
const SDL_INIT_EVENTS: u32 = 0x0000_4000;

// SDL_Scancode values (SDL_scancode.h).
const SDL_SCANCODE_A: c_int = 4;
const SDL_SCANCODE_C: c_int = 6;
const SDL_SCANCODE_F: c_int = 9;
const SDL_SCANCODE_I: c_int = 12;
const SDL_SCANCODE_L: c_int = 15;
const SDL_SCANCODE_M: c_int = 16;
const SDL_SCANCODE_P: c_int = 19;
const SDL_SCANCODE_Q: c_int = 20;
const SDL_SCANCODE_Z: c_int = 29;
const SDL_SCANCODE_1: c_int = 30;
const SDL_SCANCODE_2: c_int = 31;
const SDL_SCANCODE_ESCAPE: c_int = 41;
const SDL_SCANCODE_TAB: c_int = 43;
const SDL_SCANCODE_MINUS: c_int = 45;
const SDL_SCANCODE_EQUALS: c_int = 46;
const SDL_SCANCODE_F11: c_int = 68;
const SDL_SCANCODE_DOWN: c_int = 81;
const SDL_SCANCODE_UP: c_int = 82;
const SDL_SCANCODE_KP_MINUS: c_int = 86;
const SDL_SCANCODE_KP_PLUS: c_int = 87;

const BAD_WINDOW: u8 = 3;
const BAD_MATCH: u8 = 8;
const BAD_DRAWABLE: u8 = 9;

#[link(name = "SDL2")]
extern "C" {
    fn SDL_SetRenderDrawBlendMode(renderer: *mut SDL_Renderer, blend_mode: c_int) -> c_int;
    fn SDL_RenderDrawRect(renderer: *mut SDL_Renderer, rect: *const SDL_Rect) -> c_int;
}

#[link(name = "X11")]
extern "C" {
    fn XUnmapWindow(dpy: *mut Display, w: Window) -> c_int;
}

#[link(name = "m")]
extern "C" {
    fn lroundf(x: f32) -> libc::c_long;
}

/* ------------------------------------------------------------------ */
/* Enums and pure helpers                                              */
/* ------------------------------------------------------------------ */

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PresentDriver {
    OpenGl,
    Vulkan,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(i32)]
pub enum AspectMode {
    Auto = 0,
    Sixteen9 = 1,
    Four3 = 2,
    Stretch = 3,
}

impl AspectMode {
    pub fn from_i32(v: i32) -> Self {
        match v {
            1 => AspectMode::Sixteen9,
            2 => AspectMode::Four3,
            3 => AspectMode::Stretch,
            _ => AspectMode::Auto,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(i32)]
pub enum ScaleMode {
    Fit = 0,
    Integer = 1,
}

impl ScaleMode {
    pub fn from_i32(v: i32) -> Self {
        match v {
            1 => ScaleMode::Integer,
            _ => ScaleMode::Fit,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(i32)]
pub enum OsdPos {
    Top = 0,
    Bottom = 1,
}

impl OsdPos {
    pub fn from_i32(v: i32) -> Self {
        match v {
            1 => OsdPos::Bottom,
            _ => OsdPos::Top,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(i32)]
pub enum OsdMode {
    Auto = 0,
    Compact = 1,
    Card = 2,
}

impl OsdMode {
    pub fn from_i32(v: i32) -> Self {
        match v {
            1 => OsdMode::Compact,
            2 => OsdMode::Card,
            _ => OsdMode::Auto,
        }
    }
}

pub fn parse_aspect_mode(s: &str) -> Option<AspectMode> {
    if s.eq_ignore_ascii_case("auto") {
        Some(AspectMode::Auto)
    } else if s.eq_ignore_ascii_case("16:9") || s.eq_ignore_ascii_case("16/9") {
        Some(AspectMode::Sixteen9)
    } else if s.eq_ignore_ascii_case("4:3") || s.eq_ignore_ascii_case("4/3") {
        Some(AspectMode::Four3)
    } else if s.eq_ignore_ascii_case("stretch") || s.eq_ignore_ascii_case("fill") {
        Some(AspectMode::Stretch)
    } else {
        None
    }
}

pub fn aspect_mode_name(aspect: AspectMode) -> &'static str {
    match aspect {
        AspectMode::Sixteen9 => "16:9",
        AspectMode::Four3 => "4:3",
        AspectMode::Stretch => "stretch",
        AspectMode::Auto => "auto",
    }
}

pub fn aspect_mode_label(aspect: AspectMode) -> &'static str {
    match aspect {
        AspectMode::Sixteen9 => "16:9",
        AspectMode::Four3 => "4:3",
        AspectMode::Stretch => "Stretch",
        AspectMode::Auto => "Auto",
    }
}

pub fn parse_scale_mode(s: &str) -> Option<ScaleMode> {
    if s.eq_ignore_ascii_case("integer")
        || s.eq_ignore_ascii_case("nearest")
        || s.eq_ignore_ascii_case("pixel")
    {
        Some(ScaleMode::Integer)
    } else if s.eq_ignore_ascii_case("fit")
        || s.eq_ignore_ascii_case("aspect")
        || s.eq_ignore_ascii_case("linear")
    {
        Some(ScaleMode::Fit)
    } else {
        None
    }
}

pub fn scale_mode_name(scale: ScaleMode) -> &'static str {
    match scale {
        ScaleMode::Integer => "integer",
        ScaleMode::Fit => "fit",
    }
}

pub fn parse_osd_pos(s: &str) -> Option<OsdPos> {
    if s.eq_ignore_ascii_case("bottom")
        || s.eq_ignore_ascii_case("br")
        || s.eq_ignore_ascii_case("bl")
        || s.eq_ignore_ascii_case("bottom-right")
        || s.eq_ignore_ascii_case("bottom-left")
    {
        Some(OsdPos::Bottom)
    } else if s.eq_ignore_ascii_case("top")
        || s.eq_ignore_ascii_case("tr")
        || s.eq_ignore_ascii_case("tl")
        || s.eq_ignore_ascii_case("top-right")
        || s.eq_ignore_ascii_case("top-left")
    {
        Some(OsdPos::Top)
    } else {
        None
    }
}

pub fn osd_pos_name(pos: OsdPos) -> &'static str {
    match pos {
        OsdPos::Bottom => "bottom",
        OsdPos::Top => "top",
    }
}

pub fn parse_osd_mode(s: &str) -> Option<OsdMode> {
    if s.eq_ignore_ascii_case("compact") {
        Some(OsdMode::Compact)
    } else if s.eq_ignore_ascii_case("card") || s.eq_ignore_ascii_case("full") {
        Some(OsdMode::Card)
    } else if s.eq_ignore_ascii_case("auto") {
        Some(OsdMode::Auto)
    } else {
        None
    }
}

/// Desired SDL presentation driver for the current FrameGen config.
pub fn desired_present_driver(cfg: &FgConfig, headless: bool, fallback: bool) -> PresentDriver {
    if cfg.mode != EVERLIVE_FG_OFF && !headless && !fallback {
        PresentDriver::Vulkan
    } else {
        PresentDriver::OpenGl
    }
}

/// Compute destination rectangle inside `(out_w, out_h)` (`sdl_fit_rect` in C).
pub fn fit_rect(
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
        w: out_w,
        h: out_h,
    };
    if src_w == 0 || src_h == 0 || out_w <= 0 || out_h <= 0 {
        return dst;
    }
    if aspect == AspectMode::Stretch {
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
        (out_w, ((out_w as u64) * ar_den / ar_num) as i32)
    } else {
        (((out_h as u64) * ar_num / ar_den) as i32, out_h)
    };
    dst.x = (out_w - fit_w) / 2;
    dst.y = (out_h - fit_h) / 2;
    dst.w = fit_w;
    dst.h = fit_h;
    dst
}

fn json_escape_str(s: &str) -> String {
    let mut buf = [0u8; 384];
    everlive_core::json::json_escape_into(&mut buf, s);
    let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
    String::from_utf8_lossy(&buf[..end]).into_owned()
}

/// Serialize `FgStats` into the exact JSON object expected by `everlive-hub`
/// and `tools/everlive/` (`"deduplicator_active"` key preserved).
pub fn format_framegen_json(st: &FgStats) -> String {
    let mult = clamp_multiplier(st.multiplier);
    let backend = if st.native_backend { "native" } else { "lsfg" };
    let dll_path = json_escape_str(&st.dll_path);
    format!(
        "{{\"mode\":\"{}\",\"multiplier\":{},\"present_fps\":{:.2},\"output_fps\":{:.2},\"unique_fps\":{:.2},\"raw_fps\":{:.2},\"flow_scale\":{:.2},\"perf_mode\":{},\"low_latency\":{},\"layer_found\":{},\"dll_found\":{},\"dll_path\":\"{}\",\"vulkan_active\":{},\"backend\":\"{}\",\"deduplicator_active\":{}}}",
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
        st.deduplicator_active
    )
}

/* ------------------------------------------------------------------ */
/* Shared state between JSON-RPC control plane and presentation thread */
/* ------------------------------------------------------------------ */

#[derive(Clone, Debug, Default)]
pub struct V4l2StatusSnapshot {
    pub path: String,
    pub configured: bool,
    pub width: u32,
    pub height: u32,
    pub frames: u64,
    pub dropped: u64,
}

struct FgRuntimeState {
    cfg: FgConfig,
    probe: FgProbe,
    vulkan_active: bool,
    fallback: bool,
    cadence: FgCadence,
    cadence_fast: bool,
    prev_raw_ns: u64,
    present_fps: f64,
    raw_fps: f64,
    present_win_ns: u64,
    present_win_count: u32,
    raw_win_ns: u64,
    raw_win_count: u32,
    last_source_hz: u32,
}

struct CardListState {
    cards: [OsdCardEntry; EVERLIVE_OSD_MAX_CARDS],
    count: usize,
    active: i32,
}

impl Default for CardListState {
    fn default() -> Self {
        CardListState {
            cards: [OsdCardEntry::default(); EVERLIVE_OSD_MAX_CARDS],
            count: 0,
            active: -1,
        }
    }
}

pub struct EverliveState {
    pub dev: Arc<Gc570dDev>,
    pub title: String,
    pub running: AtomicBool,
    pub quit: AtomicBool,
    pub port: AtomicU8,
    pub pip: AtomicBool,
    pub osd: AtomicBool,
    pub osd_pos: AtomicI32,
    pub osd_mode: AtomicI32,
    pub recording: AtomicBool,
    pub osd_dirty: AtomicBool,
    pub aspect: AtomicI32,
    pub scale: AtomicI32,
    pub volume_pct: AtomicI32,
    pub muted: AtomicBool,
    pub headless: AtomicBool,
    pub fullscreen: AtomicBool,
    pub vsync: AtomicBool,
    pub pending_mode: AtomicI32,
    pub pending_parent_winid: AtomicU64,
    pub fg_rebuild_needed: AtomicBool,
    pub clear_audio_needed: AtomicBool,
    pub fps_x100: AtomicU32,
    pub frames: AtomicU64,
    pub output_w: AtomicU32,
    pub output_h: AtomicU32,
    fg: Mutex<FgRuntimeState>,
    cards: Mutex<CardListState>,
    v4l2_status: Mutex<[V4l2StatusSnapshot; 2]>,
}

impl EverliveState {
    pub fn new(dev: Arc<Gc570dDev>, opts: &Gc570dOptions) -> Arc<Self> {
        let mut fg_cfg = opts.fg;
        if fg_cfg.mode < EVERLIVE_FG_OFF || fg_cfg.mode > EVERLIVE_FG_30_TO_60 {
            fg_cfg.mode = EVERLIVE_FG_OFF;
        }
        fg_cfg.multiplier = clamp_multiplier(fg_cfg.multiplier);
        fg_cfg.flow_scale = fg_cfg.flow_scale.clamp(0.5, 1.0);

        let v4l2_init = [
            V4l2StatusSnapshot {
                path: opts.v4l2[0].clone().unwrap_or_default(),
                ..Default::default()
            },
            V4l2StatusSnapshot {
                path: opts.v4l2[1].clone().unwrap_or_default(),
                ..Default::default()
            },
        ];

        Arc::new(EverliveState {
            dev,
            title: opts.title.clone(),
            running: AtomicBool::new(false),
            quit: AtomicBool::new(false),
            port: AtomicU8::new(if opts.port != 0 { 1 } else { 0 }),
            pip: AtomicBool::new(opts.pip),
            osd: AtomicBool::new(opts.osd),
            osd_pos: AtomicI32::new(parse_osd_pos(&opts.osd_pos).unwrap_or(OsdPos::Top) as i32),
            osd_mode: AtomicI32::new(OsdMode::Card as i32),
            recording: AtomicBool::new(false),
            osd_dirty: AtomicBool::new(false),
            aspect: AtomicI32::new(
                parse_aspect_mode(&opts.aspect).unwrap_or(AspectMode::Auto) as i32
            ),
            scale: AtomicI32::new(parse_scale_mode(&opts.scale).unwrap_or(ScaleMode::Fit) as i32),
            volume_pct: AtomicI32::new(opts.volume_pct.clamp(0, EVERLIVE_OSD_VOLUME_MAX)),
            muted: AtomicBool::new(false),
            headless: AtomicBool::new(opts.headless),
            fullscreen: AtomicBool::new(opts.fullscreen),
            vsync: AtomicBool::new(opts.vsync),
            pending_mode: AtomicI32::new(0),
            pending_parent_winid: AtomicU64::new(opts.parent_winid.unwrap_or_else(|| {
                std::env::var("EVERLIVE_PARENT_WINID")
                    .ok()
                    .and_then(|v| {
                        let t = v.trim();
                        if let Some(hex) = t.strip_prefix("0x").or_else(|| t.strip_prefix("0X")) {
                            u64::from_str_radix(hex, 16).ok()
                        } else {
                            t.parse::<u64>().ok()
                        }
                    })
                    .unwrap_or(0)
            })),
            fg_rebuild_needed: AtomicBool::new(false),
            clear_audio_needed: AtomicBool::new(false),
            fps_x100: AtomicU32::new(0),
            frames: AtomicU64::new(0),
            output_w: AtomicU32::new(GC570D_WIDTH),
            output_h: AtomicU32::new(GC570D_HEIGHT),
            fg: Mutex::new(FgRuntimeState {
                cfg: fg_cfg,
                probe: FgProbe::default(),
                vulkan_active: false,
                fallback: false,
                cadence: FgCadence::new(GC570D_WIDTH, GC570D_HEIGHT),
                cadence_fast: false,
                prev_raw_ns: 0,
                present_fps: 0.0,
                raw_fps: 0.0,
                present_win_ns: 0,
                present_win_count: 0,
                raw_win_ns: 0,
                raw_win_count: 0,
                last_source_hz: 0,
            }),
            cards: Mutex::new(CardListState::default()),
            v4l2_status: Mutex::new(v4l2_init),
        })
    }

    pub fn set_port(&self, port: u8) {
        let next = if port != 0 { 1 } else { 0 };
        let prev = self.port.swap(next, Ordering::Relaxed);
        crate::audio::audio_set_active_port(&self.dev, next);
        if prev != next {
            self.clear_audio_needed.store(true, Ordering::Release);
            self.osd_dirty.store(true, Ordering::Relaxed);
        }
    }

    pub fn active_port(&self) -> u8 {
        if self.port.load(Ordering::Relaxed) != 0 {
            1
        } else {
            0
        }
    }

    pub fn set_pip(&self, enabled: bool) {
        self.pip.store(enabled, Ordering::Relaxed);
        self.osd_dirty.store(true, Ordering::Relaxed);
    }

    pub fn set_osd(&self, enabled: bool) {
        self.osd.store(enabled, Ordering::Relaxed);
        self.osd_dirty.store(true, Ordering::Relaxed);
    }

    pub fn set_osd_pos(&self, pos: OsdPos) {
        self.osd_pos.store(pos as i32, Ordering::Relaxed);
        self.osd_dirty.store(true, Ordering::Relaxed);
    }

    pub fn set_osd_mode(&self, mode: OsdMode) {
        self.osd_mode.store(mode as i32, Ordering::Relaxed);
        self.osd_dirty.store(true, Ordering::Relaxed);
    }

    pub fn set_cards(&self, spec: &str, active: i32) {
        let mut parsed = [OsdCardEntry::default(); EVERLIVE_OSD_MAX_CARDS];
        let count = parse_cards(spec, &mut parsed);
        let mut guard = self.cards.lock().unwrap_or_else(|e| e.into_inner());
        guard.count = count;
        guard.cards[..count].copy_from_slice(&parsed[..count]);
        guard.active = if active >= 0 && (active as usize) < count {
            active
        } else if count > 0 {
            0
        } else {
            -1
        };
        self.osd_dirty.store(true, Ordering::Release);
    }

    pub fn set_recording(&self, active: bool) {
        self.recording.store(active, Ordering::Relaxed);
        self.osd_dirty.store(true, Ordering::Relaxed);
    }

    pub fn set_aspect(&self, aspect: AspectMode) {
        self.aspect.store(aspect as i32, Ordering::Relaxed);
        self.osd_dirty.store(true, Ordering::Relaxed);
    }

    pub fn set_scale(&self, scale: ScaleMode) {
        self.scale.store(scale as i32, Ordering::Relaxed);
        self.osd_dirty.store(true, Ordering::Relaxed);
    }

    pub fn set_volume(&self, pct: i32) {
        let clamped = pct.clamp(0, EVERLIVE_OSD_VOLUME_MAX);
        self.volume_pct.store(clamped, Ordering::Relaxed);
        crate::audio::audio_set_volume(&self.dev, clamped);
        self.osd_dirty.store(true, Ordering::Relaxed);
    }

    pub fn set_mute(&self, muted: bool) {
        self.muted.store(muted, Ordering::Relaxed);
        crate::audio::audio_set_muted(&self.dev, muted);
        if muted {
            self.clear_audio_needed.store(true, Ordering::Release);
        }
        self.osd_dirty.store(true, Ordering::Relaxed);
    }

    pub fn set_framegen(
        &self,
        mode: Option<i32>,
        multiplier: Option<i32>,
        backend_native: Option<bool>,
        flow_scale: Option<f32>,
        perf_mode: Option<bool>,
        low_latency: Option<bool>,
    ) {
        let mut rebuild = false;
        let cfg_copy = {
            let mut fg = self.fg.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(m) = mode {
                if (EVERLIVE_FG_OFF..=EVERLIVE_FG_30_TO_60).contains(&m) && m != fg.cfg.mode {
                    fg.cfg.mode = m;
                    rebuild = true;
                    fg.fallback = false;
                    fg.cadence.reset();
                    fg.present_fps = 0.0;
                    fg.raw_fps = 0.0;
                    fg.present_win_ns = 0;
                    fg.present_win_count = 0;
                    fg.raw_win_ns = 0;
                    fg.raw_win_count = 0;
                }
            }
            if let Some(mult) = multiplier {
                let c = clamp_multiplier(mult);
                if c != fg.cfg.multiplier {
                    fg.cfg.multiplier = c;
                    if fg.cfg.mode != EVERLIVE_FG_OFF && !fg.cfg.native_backend {
                        rebuild = true;
                    }
                }
            }
            if let Some(native) = backend_native {
                if native != fg.cfg.native_backend {
                    fg.cfg.native_backend = native;
                    fg.fallback = false;
                    if fg.cfg.mode != EVERLIVE_FG_OFF {
                        rebuild = true;
                    }
                }
            }
            if let Some(fs) = flow_scale {
                if (0.5..=1.0).contains(&fs) && (fs - fg.cfg.flow_scale).abs() > f32::EPSILON {
                    fg.cfg.flow_scale = fs;
                    if fg.cfg.mode != EVERLIVE_FG_OFF && !fg.cfg.native_backend {
                        rebuild = true;
                    }
                }
            }
            if let Some(perf) = perf_mode {
                if perf != fg.cfg.perf_mode {
                    fg.cfg.perf_mode = perf;
                    if fg.cfg.mode != EVERLIVE_FG_OFF && !fg.cfg.native_backend {
                        rebuild = true;
                    }
                }
            }
            if let Some(ll) = low_latency {
                if ll != fg.cfg.low_latency {
                    fg.cfg.low_latency = ll;
                    if fg.cfg.mode != EVERLIVE_FG_OFF && !fg.cfg.native_backend {
                        rebuild = true;
                    }
                }
            }
            fg.cfg
        };

        update_native_config(&cfg_copy);
        if rebuild {
            self.fg_rebuild_needed.store(true, Ordering::Release);
        }
        self.osd_dirty.store(true, Ordering::Relaxed);
    }

    pub fn get_framegen_stats(&self) -> FgStats {
        let fg = self.fg.lock().unwrap_or_else(|e| e.into_inner());
        let mult = clamp_multiplier(fg.cfg.multiplier);
        let ready_out = fg.probe.layer_found
            && (fg.probe.dll_found || fg.cfg.native_backend)
            && fg.vulkan_active;
        FgStats {
            mode: fg.cfg.mode,
            multiplier: mult,
            layer_found: fg.probe.layer_found,
            dll_found: fg.probe.dll_found,
            dll_path: fg.probe.dll_path.clone(),
            vulkan_active: fg.vulkan_active,
            native_backend: fg.cfg.native_backend,
            deduplicator_active: fg.cadence_fast
                && (fg.cfg.mode == EVERLIVE_FG_30_TO_60 || fg.cadence.auto_locked),
            flow_scale: fg.cfg.flow_scale,
            perf_mode: fg.cfg.perf_mode,
            low_latency: fg.cfg.low_latency,
            present_fps: fg.present_fps,
            output_fps: if ready_out {
                fg.present_fps * (mult as f64)
            } else {
                fg.present_fps
            },
            raw_fps: fg.raw_fps,
            unique_fps: fg.cadence.unique_fps(),
            unique_frames: fg.cadence.unique_frames,
            duplicates: fg.cadence.duplicates,
            parity_flips: fg.cadence.parity_flips,
            input_dropped: 0,
            queued: 0,
        }
    }

    pub fn request_mode(&self, want_gaming: bool, parent_winid: u64) {
        self.pending_parent_winid
            .store(parent_winid, Ordering::Relaxed);
        self.pending_mode
            .store(if want_gaming { 1 } else { 2 }, Ordering::Release);
    }

    pub fn update_v4l2_status(&self, idx: usize, snap: V4l2StatusSnapshot) {
        if idx < 2 {
            let mut guard = self.v4l2_status.lock().unwrap_or_else(|e| e.into_inner());
            guard[idx] = snap;
        }
    }

    pub fn v4l2_snapshot(&self, idx: usize) -> V4l2StatusSnapshot {
        if idx >= 2 {
            return V4l2StatusSnapshot::default();
        }
        self.v4l2_status.lock().unwrap_or_else(|e| e.into_inner())[idx].clone()
    }

    pub fn quit_requested(&self) -> bool {
        self.quit.load(Ordering::Relaxed)
    }

    fn copy_osd_cards(&self, out: &mut [OsdCardEntry; EVERLIVE_OSD_MAX_CARDS]) -> (usize, i32) {
        let guard = self.cards.lock().unwrap_or_else(|e| e.into_inner());
        let count = guard.count.min(EVERLIVE_OSD_MAX_CARDS);
        if count > 0 {
            out[..count].copy_from_slice(&guard.cards[..count]);
            return (count, guard.active);
        }
        let mut fallback = OsdCardEntry::default();
        copy_c_bytes(&mut fallback.id, b"gc570d");
        copy_c_bytes(&mut fallback.short_label, b"GC570D");
        copy_c_bytes(
            &mut fallback.display_name,
            b"GC570D \xC2\xB7 Live Gamer DUO",
        );
        out[0] = fallback;
        (1, 0)
    }

    fn source_width(&self, port: usize, fallback_w: u32) -> u32 {
        let w = if port == 0 {
            let sw = self.dev.video0_source_width.load(Ordering::Relaxed);
            if sw != 0 {
                sw
            } else {
                self.dev.video0_width.load(Ordering::Relaxed)
            }
        } else {
            let sw = self.dev.video_source_width.load(Ordering::Relaxed);
            if sw != 0 {
                sw
            } else {
                GC570D_WIDTH
            }
        };
        if w != 0 {
            w
        } else {
            fallback_w
        }
    }

    fn source_height(&self, port: usize, fallback_h: u32) -> u32 {
        let h = if port == 0 {
            let sh = self.dev.video0_source_height.load(Ordering::Relaxed);
            if sh != 0 {
                sh
            } else {
                self.dev.video0_height.load(Ordering::Relaxed)
            }
        } else {
            let sh = self.dev.video_source_height.load(Ordering::Relaxed);
            if sh != 0 {
                sh
            } else {
                GC570D_HEIGHT
            }
        };
        if h != 0 {
            h
        } else {
            fallback_h
        }
    }

    fn source_fps(&self, port: usize) -> u32 {
        let fps = if port == 0 {
            self.dev.video0_source_fps.load(Ordering::Relaxed)
        } else {
            self.dev.video_source_fps.load(Ordering::Relaxed)
        };
        if fps != 0 {
            fps
        } else {
            60
        }
    }

    fn source_interlaced(&self, port: usize) -> bool {
        if port == 0 {
            self.dev.video0_input_interlaced.load(Ordering::Relaxed)
        } else {
            self.dev.video_input_interlaced.load(Ordering::Relaxed)
        }
    }

    fn no_signal(&self, port: usize) -> bool {
        if port == 0 {
            self.dev.video0_no_signal.load(Ordering::Relaxed)
        } else {
            self.dev.video_no_signal.load(Ordering::Relaxed)
        }
    }

    fn audio_channels(&self, port: usize) -> u32 {
        let ch = if port == 0 {
            self.dev.audio0_channels.load(Ordering::Relaxed)
        } else {
            self.dev.audio_channels.load(Ordering::Relaxed)
        };
        if ch != 0 {
            ch as u32
        } else {
            2
        }
    }

    fn audio_rate(&self, port: usize) -> u32 {
        let rate = if port == 0 {
            self.dev.audio0_rate.load(Ordering::Relaxed)
        } else {
            self.dev.audio_rate.load(Ordering::Relaxed)
        };
        if rate != 0 {
            rate as u32
        } else {
            48000
        }
    }
}

fn copy_c_bytes(dst: &mut [u8], src: &[u8]) {
    if dst.is_empty() {
        return;
    }
    let n = src.len().min(dst.len() - 1);
    dst[..n].copy_from_slice(&src[..n]);
    dst[n] = 0;
}

fn to_sdl_rect(r: &OsdRect) -> SDL_Rect {
    SDL_Rect {
        x: r.x,
        y: r.y,
        w: r.w,
        h: r.h,
    }
}

/* ------------------------------------------------------------------ */
/* X11 tolerant error handler for embedding                            */
/* ------------------------------------------------------------------ */

static PREV_X_ERROR_HANDLER: AtomicU64 = AtomicU64::new(0);

unsafe extern "C" fn gc570d_x11_ignore_error(_dpy: *mut Display, _ev: *mut XErrorEvent) -> c_int {
    0
}

unsafe extern "C" fn gc570d_x11_tolerant_error(dpy: *mut Display, ev: *mut XErrorEvent) -> c_int {
    if !ev.is_null() {
        // SAFETY: `ev` is non-null from Xlib error callback.
        let code = unsafe { (*ev).error_code };
        if code == BAD_WINDOW || code == BAD_DRAWABLE || code == BAD_MATCH {
            return 0;
        }
    }
    let prev = PREV_X_ERROR_HANDLER.load(Ordering::Relaxed);
    if prev != 0 {
        // SAFETY: `prev` was returned by `XSetErrorHandler`.
        let handler: unsafe extern "C" fn(*mut Display, *mut XErrorEvent) -> c_int =
            unsafe { std::mem::transmute(prev as usize) };
        // SAFETY: forwarding Xlib error to SDL's prior handler.
        return unsafe { handler(dpy, ev) };
    }
    0
}

fn install_tolerant_x11_handler() {
    // SAFETY: `gc570d_x11_tolerant_error` has the exact `XErrorHandler` signature.
    let prev: XErrorHandler = unsafe { XSetErrorHandler(Some(gc570d_x11_tolerant_error)) };
    if let Some(f) = prev {
        PREV_X_ERROR_HANDLER.store(f as usize as u64, Ordering::Relaxed);
    }
}

/* ------------------------------------------------------------------ */
/* SDL presentation + OSD state (owned by presentation thread)         */
/* ------------------------------------------------------------------ */

struct FrameSlot {
    width: u32,
    height: u32,
    seq: u64,
    pixels: Vec<u8>,
}

impl FrameSlot {
    fn new_standby() -> Self {
        let mut pixels = vec![0u8; EVERLIVE_FRAME_BYTES];
        let src = GC570D_NO_SIGNAL_YUYV.as_slice();
        let copy_len = src.len().min(pixels.len());
        pixels[..copy_len].copy_from_slice(&src[..copy_len]);
        FrameSlot {
            width: GC570D_NO_SIGNAL_WIDTH,
            height: GC570D_NO_SIGNAL_HEIGHT,
            seq: 0,
            pixels,
        }
    }
}

struct SdlContext {
    window: *mut SDL_Window,
    renderer: *mut SDL_Renderer,
    texture: [*mut SDL_Texture; 2],
    texture_w: [u32; 2],
    texture_h: [u32; 2],
    texture_scale: [i32; 2],
    card: OsdCard,
    stats: OsdStats,
    popup: OsdPopup,
    card_dest: OsdRect,
    stats_dest: OsdRect,
    popup_dest: OsdRect,
    stats_built_ns: u64,
    stats_hover: OsdAction,
    stats_dirty: bool,
    hover_action: OsdAction,
    quicknav_enabled: bool,
    quicknav_forced: bool,
    quicknav_wake_ns: u64,
    last_cursor_state: c_int,
    font_init_attempted: bool,
    popup_kind: OsdPopupKind,
    popup_open: bool,
    popup_dirty: bool,
    popup_above: bool,
    popup_scale: f32,
    popup_selected: c_int,
    popup_hover: c_int,
    volume_dragging: bool,
    toast_texture: *mut c_void,
    toast_text: String,
    toast_built: String,
    toast_until_ns: u64,
    toast_w: c_int,
    toast_h: c_int,
    toast_scale: c_int,
    toast_tone: OsdTone,
    audio_dev: SDL_AudioDeviceID,
    fullscreen: bool,
    parent_winid: u64,
    parent_lost: bool,
    embed_last_w: c_int,
    embed_last_h: c_int,
    embed_last_sync_ns: u64,
    embed_mouse_down: bool,
    embed_click_ns: u64,
    embed_click_x: c_int,
    embed_click_y: c_int,
    embed_last_poll_ns: u64,
    embed_last_local_x: c_int,
    embed_last_local_y: c_int,
}

impl Default for SdlContext {
    fn default() -> Self {
        SdlContext {
            window: null_mut(),
            renderer: null_mut(),
            texture: [null_mut(), null_mut()],
            texture_w: [0, 0],
            texture_h: [0, 0],
            texture_scale: [0, 0],
            card: OsdCard::default(),
            stats: OsdStats::default(),
            popup: OsdPopup::default(),
            card_dest: OsdRect::default(),
            stats_dest: OsdRect::default(),
            popup_dest: OsdRect::default(),
            stats_built_ns: 0,
            stats_hover: OsdAction::None,
            stats_dirty: true,
            hover_action: OsdAction::None,
            quicknav_enabled: true,
            quicknav_forced: false,
            quicknav_wake_ns: 0,
            last_cursor_state: -1,
            font_init_attempted: false,
            popup_kind: OsdPopupKind::None,
            popup_open: false,
            popup_dirty: false,
            popup_above: false,
            popup_scale: 0.0,
            popup_selected: 0,
            popup_hover: -1,
            volume_dragging: false,
            toast_texture: null_mut(),
            toast_text: String::new(),
            toast_built: String::new(),
            toast_until_ns: 0,
            toast_w: 0,
            toast_h: 0,
            toast_scale: 0,
            toast_tone: OsdTone::Neutral,
            audio_dev: 0,
            fullscreen: false,
            parent_winid: 0,
            parent_lost: false,
            embed_last_w: 0,
            embed_last_h: 0,
            embed_last_sync_ns: 0,
            embed_mouse_down: false,
            embed_click_ns: 0,
            embed_click_x: 0,
            embed_click_y: 0,
            embed_last_poll_ns: 0,
            embed_last_local_x: -1,
            embed_last_local_y: -1,
        }
    }
}

impl SdlContext {
    fn quicknav_wake(&mut self, now: u64) {
        if self.quicknav_enabled {
            self.quicknav_wake_ns = now;
        }
    }

    fn quicknav_force(&mut self, now: u64) {
        self.quicknav_enabled = true;
        self.quicknav_forced = true;
        self.quicknav_wake(now);
    }

    fn set_hover(&mut self, action: OsdAction) {
        let old = self.hover_action;
        if old == action {
            return;
        }
        self.hover_action = action;
        let visual_old = old != OsdAction::None && old != OsdAction::Info;
        let visual_new = action != OsdAction::None && action != OsdAction::Info;
        if visual_old || visual_new {
            self.invalidate_card();
        }
    }

    fn quicknav_hide(&mut self) {
        self.quicknav_enabled = false;
        self.quicknav_forced = false;
        self.quicknav_wake_ns = 0;
        self.popup_open = false;
        self.volume_dragging = false;
        self.popup_kind = OsdPopupKind::None;
        self.popup_hover = -1;
        self.stats_hover = OsdAction::None;
        self.stats_dirty = true;
        self.set_hover(OsdAction::None);
    }

    fn quicknav_is_active(&self, now: u64) -> bool {
        if !self.quicknav_enabled {
            return false;
        }
        if self.popup_open || self.volume_dragging || self.hover_action != OsdAction::None {
            return true;
        }
        now.saturating_sub(self.quicknav_wake_ns) < QUICKNAV_IDLE_NS
    }

    fn quicknav_tick(&mut self, now: u64) {
        if self.quicknav_forced && !self.quicknav_is_active(now) {
            self.quicknav_forced = false;
        }
    }

    fn sync_cursor(&mut self, now: u64) {
        if self.parent_winid != 0 {
            return;
        }
        let show = if self.quicknav_is_active(now) || self.stats_hover != OsdAction::None {
            SDL_ENABLE
        } else {
            SDL_DISABLE
        };
        if show != self.last_cursor_state {
            // SAFETY: SDL video initialized on presentation thread.
            unsafe { SDL_ShowCursor(show) };
            self.last_cursor_state = show;
        }
    }

    fn invalidate_card(&mut self) {
        self.card.cache_key[0] = 0;
        self.stats_built_ns = 0;
    }

    fn toast(&mut self, message: &str, tone: OsdTone, now: u64) {
        if message.is_empty() {
            return;
        }
        self.toast_text = message.to_string();
        self.toast_tone = tone;
        self.toast_until_ns = now + TOAST_DURATION_NS;
        self.toast_built.clear();
        if !self.toast_texture.is_null() {
            // SAFETY: `toast_texture` is a valid SDL_Texture created on this thread.
            unsafe { SDL_DestroyTexture(self.toast_texture as *mut SDL_Texture) };
            self.toast_texture = null_mut();
        }
    }

    fn close_popup(&mut self) {
        self.popup_open = false;
        self.popup_hover = -1;
        self.popup_kind = OsdPopupKind::None;
        // SAFETY: single-writer presentation thread owns `self.popup`.
        unsafe { everlive_osd_destroy_popup(&mut self.popup) };
    }

    fn open_popup(&mut self, kind: OsdPopupKind) {
        if self.hover_action != OsdAction::None {
            self.hover_action = OsdAction::None;
            self.invalidate_card();
        }
        self.popup_hover = -1;
        self.popup_kind = kind;
        self.popup_open = true;
        self.popup_dirty = true;
        // SAFETY: single-writer presentation thread owns `self.popup`.
        unsafe { everlive_osd_destroy_popup(&mut self.popup) };
    }

    fn card_mode_active(&self, st: &EverliveState) -> bool {
        if self.quicknav_forced {
            return true;
        }
        match OsdMode::from_i32(st.osd_mode.load(Ordering::Relaxed)) {
            OsdMode::Card => return true,
            OsdMode::Compact => return false,
            OsdMode::Auto => {}
        }
        if self.window.is_null() {
            return self.fullscreen;
        }
        // SAFETY: `self.window` is non-null and owned by this thread.
        let flags = unsafe { SDL_GetWindowFlags(self.window) };
        self.fullscreen || (flags & (SDL_WINDOW_FULLSCREEN | SDL_WINDOW_FULLSCREEN_DESKTOP)) != 0
    }
}

fn set_hint(name: &[u8], val: &[u8]) {
    // SAFETY: both `name` and `val` are NUL-terminated static byte slices.
    unsafe {
        SDL_SetHint(
            name.as_ptr() as *const c_char,
            val.as_ptr() as *const c_char,
        );
    }
}

fn apply_sdl_identity() {
    set_hint(SDL_HINT_APP_NAME, b"EverLive\0");
    set_hint(b"SDL_AUDIO_DEVICE_APP_NAME\0", b"EverLive\0");
    set_hint(b"SDL_AUDIO_DEVICE_STREAM_NAME\0", b"HDMI Game Audio\0");
    set_hint(b"SDL_AUDIO_DEVICE_STREAM_ROLE\0", b"game\0");
}

fn sdl_audio_open(sdl: &mut SdlContext) {
    if sdl.audio_dev > 0 {
        return;
    }
    apply_sdl_identity();
    // SAFETY: SDL audio init on presentation thread.
    if unsafe { SDL_InitSubSystem(SDL_INIT_AUDIO) } != 0 {
        // SAFETY: SDL_GetError returns a static string.
        let err = unsafe { sdl_error_string() };
        eprintln!(
            "[gc570d WARN] SDL audio unavailable ({}); PipeWire capture nodes remain active",
            err
        );
        return;
    }
    let mut want = SDL_AudioSpec::zeroed();
    want.freq = 48000;
    want.format = AUDIO_S16LSB;
    want.channels = 2;
    want.samples = 1024;
    let mut have = SDL_AudioSpec::zeroed();
    // SAFETY: `want` and `have` are valid `SDL_AudioSpec` structs.
    let dev_id = unsafe { SDL_OpenAudioDevice(null(), 0, &want, &mut have, 0) };
    if dev_id > 0 {
        // SAFETY: `dev_id` is a valid opened SDL audio device.
        unsafe { SDL_PauseAudioDevice(dev_id, 0) };
        sdl.audio_dev = dev_id;
        println!(
            "SDL audio: opened {} Hz, {} ch, 16-bit",
            have.freq, have.channels
        );
        let _ = std::io::stdout().flush();
    } else {
        // SAFETY: SDL_GetError returns a static string.
        let err = unsafe { sdl_error_string() };
        eprintln!(
            "[gc570d WARN] SDL audio unavailable ({}); PipeWire capture nodes remain active",
            err
        );
    }
}

fn sdl_audio_close(sdl: &mut SdlContext) {
    if sdl.audio_dev > 0 {
        // SAFETY: `sdl.audio_dev` is an active SDL audio device.
        unsafe { SDL_CloseAudioDevice(sdl.audio_dev) };
        sdl.audio_dev = 0;
    }
}

fn sdl_embed_attach(sdl: &mut SdlContext) -> bool {
    if sdl.window.is_null() || sdl.parent_winid == 0 {
        return true;
    }
    sdl.parent_lost = false;
    let mut wminfo = SDL_SysWMinfo {
        version: SDL_version {
            major: 2,
            minor: 0,
            patch: 0,
        },
        subsystem: 0,
        info: unsafe { std::mem::zeroed() }, // SAFETY: plain-old-data union initialized by SDL_GetWindowWMInfo.
    };
    // SAFETY: `sdl.window` is live and `wminfo` is properly sized.
    if unsafe { SDL_GetWindowWMInfo(sdl.window, &mut wminfo) } == 0
        || wminfo.subsystem != SDL_SYSWM_X11
    {
        eprintln!(
            "[gc570d WARN] Embedded mode requested (0x{:x}), but SDL is not using X11",
            sdl.parent_winid
        );
        return false;
    }
    // SAFETY: `subsystem == SDL_SYSWM_X11` guarantees `wminfo.info.x11` is active.
    let dpy = unsafe { wminfo.info.x11.display } as *mut Display;
    // SAFETY: same as above.
    let sdl_xwin = unsafe { wminfo.info.x11.window } as Window;
    let parent_xwin = sdl.parent_winid as Window;

    // SAFETY: `gc570d_x11_ignore_error` is a valid XErrorHandler.
    let old_handler = unsafe { XSetErrorHandler(Some(gc570d_x11_ignore_error)) };
    // SAFETY: XWindowAttributes is POD.
    let mut attr: XWindowAttributes = unsafe { std::mem::zeroed() };
    // SAFETY: `dpy` and `parent_xwin` are X11 handles; `attr` is writable.
    if unsafe { XGetWindowAttributes(dpy, parent_xwin, &mut attr) } == 0 {
        // SAFETY: restoring previous X11 error handler.
        unsafe { XSetErrorHandler(old_handler) };
        eprintln!(
            "[gc570d WARN] Embedded parent X11 window 0x{:x} is unavailable",
            sdl.parent_winid
        );
        return false;
    }

    if attr.width > 1 && attr.height > 1 {
        sdl.embed_last_w = attr.width;
        sdl.embed_last_h = attr.height;
    } else {
        sdl.embed_last_w = 1280;
        sdl.embed_last_h = 720;
    }

    // SAFETY: valid X11 Display/Window handles and SDL_Window on presentation thread.
    unsafe {
        XAddToSaveSet(dpy, sdl_xwin);
        XReparentWindow(dpy, sdl_xwin, parent_xwin, 0, 0);
        XMoveResizeWindow(
            dpy,
            sdl_xwin,
            0,
            0,
            sdl.embed_last_w as c_uint,
            sdl.embed_last_h as c_uint,
        );
        SDL_SetWindowSize(sdl.window, sdl.embed_last_w, sdl.embed_last_h);
        SDL_ShowWindow(sdl.window);
        XMoveResizeWindow(
            dpy,
            sdl_xwin,
            0,
            0,
            sdl.embed_last_w as c_uint,
            sdl.embed_last_h as c_uint,
        );
        XMapRaised(dpy, sdl_xwin);
        XSync(dpy, 0);
        XSetErrorHandler(old_handler);
    }
    sdl.embed_last_sync_ns = ktime_get_ns();
    true
}

fn sdl_embed_sync_size(st: &EverliveState, sdl: &mut SdlContext, now: u64) -> bool {
    if sdl.window.is_null() {
        return true;
    }
    if sdl.parent_lost {
        return false;
    }
    if sdl.parent_winid == 0 {
        return true;
    }
    if now.saturating_sub(sdl.embed_last_sync_ns) < 25_000_000 {
        return true;
    }
    sdl.embed_last_sync_ns = now;

    let mut wminfo = SDL_SysWMinfo {
        version: SDL_version {
            major: 2,
            minor: 0,
            patch: 0,
        },
        subsystem: 0,
        info: unsafe { std::mem::zeroed() }, // SAFETY: POD union filled by SDL_GetWindowWMInfo.
    };
    // SAFETY: `sdl.window` is live.
    if unsafe { SDL_GetWindowWMInfo(sdl.window, &mut wminfo) } == 0
        || wminfo.subsystem != SDL_SYSWM_X11
    {
        return true;
    }
    // SAFETY: `subsystem == SDL_SYSWM_X11` guarantees `x11` union member is valid.
    let dpy = unsafe { wminfo.info.x11.display } as *mut Display;
    // SAFETY: same.
    let sdl_xwin = unsafe { wminfo.info.x11.window } as Window;
    let parent_xwin = sdl.parent_winid as Window;

    // SAFETY: installing temporary ignore handler while querying X11 tree.
    let old_handler = unsafe { XSetErrorHandler(Some(gc570d_x11_ignore_error)) };
    let mut root_ret: Window = 0;
    let mut cur_parent: Window = 0;
    let mut children: *mut Window = null_mut();
    let mut nchildren: c_uint = 0;
    // SAFETY: valid X11 Display and out-pointers.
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
            // SAFETY: `children` allocated by `XQueryTree`.
            unsafe { XFree(children as *mut c_void) };
        }
        if cur_parent != parent_xwin {
            // SAFETY: valid X11 handles.
            unsafe {
                XReparentWindow(dpy, sdl_xwin, parent_xwin, 0, 0);
                XMapRaised(dpy, sdl_xwin);
            }
        }
    }

    // SAFETY: POD XWindowAttributes.
    let mut attr: XWindowAttributes = unsafe { std::mem::zeroed() };
    // SAFETY: `dpy` and `parent_xwin` are valid X11 handles.
    if unsafe { XGetWindowAttributes(dpy, parent_xwin, &mut attr) } == 0
        || attr.width <= 1
        || attr.height <= 1
    {
        // SAFETY: unmap child window and restore X11 error handler.
        unsafe {
            XSync(dpy, 0);
            XSetErrorHandler(old_handler);
            XUnmapWindow(dpy, sdl_xwin);
            XFlush(dpy);
        }
        sdl.parent_lost = true;
        println!("[MODE] Embedded parent window lost; preview suspended");
        let _ = std::io::stdout().flush();
        st.headless.store(true, Ordering::Release);
        return false;
    }

    // SAFETY: POD XWindowAttributes.
    let mut self_attr: XWindowAttributes = unsafe { std::mem::zeroed() };
    // SAFETY: `dpy` and `sdl_xwin` are valid X11 handles.
    let self_ok = unsafe { XGetWindowAttributes(dpy, sdl_xwin, &mut self_attr) } != 0;
    let geom_mismatch = !self_ok
        || self_attr.x != 0
        || self_attr.y != 0
        || self_attr.width != attr.width
        || self_attr.height != attr.height;

    if attr.width != sdl.embed_last_w || attr.height != sdl.embed_last_h || geom_mismatch {
        sdl.embed_last_w = attr.width;
        sdl.embed_last_h = attr.height;
        // SAFETY: `dpy`, `sdl_xwin`, `sdl.window` are valid on presentation thread.
        unsafe {
            XMoveResizeWindow(
                dpy,
                sdl_xwin,
                0,
                0,
                attr.width as c_uint,
                attr.height as c_uint,
            );
            SDL_SetWindowSize(sdl.window, attr.width, attr.height);
            if self_ok && self_attr.map_state != IS_VIEWABLE {
                XMapRaised(dpy, sdl_xwin);
            }
            XFlush(dpy);
        }
    }
    // SAFETY: sync and restore X11 error handler.
    unsafe {
        XSync(dpy, 0);
        XSetErrorHandler(old_handler);
    }
    true
}

fn sdl_embed_detach(sdl: &mut SdlContext) {
    if sdl.window.is_null() {
        return;
    }
    let mut wminfo = SDL_SysWMinfo {
        version: SDL_version {
            major: 2,
            minor: 0,
            patch: 0,
        },
        subsystem: 0,
        info: unsafe { std::mem::zeroed() }, // SAFETY: POD union filled by SDL_GetWindowWMInfo.
    };
    // SAFETY: `sdl.window` is live.
    if unsafe { SDL_GetWindowWMInfo(sdl.window, &mut wminfo) } == 0
        || wminfo.subsystem != SDL_SYSWM_X11
    {
        return;
    }
    // SAFETY: `subsystem == SDL_SYSWM_X11`.
    let dpy = unsafe { wminfo.info.x11.display } as *mut Display;
    // SAFETY: same.
    let sdl_xwin = unsafe { wminfo.info.x11.window } as Window;
    // SAFETY: `dpy` is valid open X11 display.
    let root = unsafe { default_root_window(dpy) };
    // SAFETY: valid X11 handles.
    let old_handler = unsafe { XSetErrorHandler(Some(gc570d_x11_ignore_error)) };
    // SAFETY: valid X11 handles and SDL_Window.
    unsafe {
        XReparentWindow(dpy, sdl_xwin, root, 100, 100);
        XMoveResizeWindow(dpy, sdl_xwin, 100, 100, 1280, 720);
        SDL_SetWindowSize(sdl.window, 1280, 720);
        XMapRaised(dpy, sdl_xwin);
        XSync(dpy, 0);
        XSetErrorHandler(old_handler);
    }
    sdl.embed_last_w = 0;
    sdl.embed_last_h = 0;
    sdl.embed_last_sync_ns = 0;
    sdl.parent_lost = false;
}

fn sdl_presentation_close(sdl: &mut SdlContext) {
    for i in 0..2 {
        if !sdl.texture[i].is_null() {
            // SAFETY: `sdl.texture[i]` is a live texture owned by this thread.
            unsafe { SDL_DestroyTexture(sdl.texture[i]) };
            sdl.texture[i] = null_mut();
        }
        sdl.texture_w[i] = 0;
        sdl.texture_h[i] = 0;
        sdl.texture_scale[i] = 0;
    }
    sdl.stats_built_ns = 0;
    // SAFETY: single-writer presentation thread owns OSD structs.
    unsafe {
        everlive_osd_destroy_stats(&mut sdl.stats);
        everlive_osd_destroy_card(&mut sdl.card);
        everlive_osd_destroy_popup(&mut sdl.popup);
    }
    sdl.stats_hover = OsdAction::None;
    sdl.stats_dirty = true;
    if !sdl.toast_texture.is_null() {
        // SAFETY: `toast_texture` owned by this thread.
        unsafe { SDL_DestroyTexture(sdl.toast_texture as *mut SDL_Texture) };
        sdl.toast_texture = null_mut();
    }
    sdl.toast_text.clear();
    sdl.toast_built.clear();
    sdl.toast_until_ns = 0;
    sdl.popup_open = false;
    sdl.popup_dirty = false;
    sdl.popup_hover = -1;
    if !sdl.renderer.is_null() {
        // SAFETY: `sdl.renderer` owned by this thread.
        unsafe { SDL_DestroyRenderer(sdl.renderer) };
        sdl.renderer = null_mut();
    }
    if !sdl.window.is_null() {
        // SAFETY: `sdl.window` owned by this thread.
        unsafe { SDL_DestroyWindow(sdl.window) };
        sdl.window = null_mut();
    }
    sdl.parent_winid = 0;
    sdl.parent_lost = false;
    sdl.embed_last_w = 0;
    sdl.embed_last_h = 0;
    sdl.embed_last_sync_ns = 0;
    sdl.fullscreen = false;
}

fn sdl_presentation_open(st: &EverliveState, sdl: &mut SdlContext, parent_winid: u64) -> bool {
    let (fg_cfg, mut fg_fallback) = {
        let fg = st.fg.lock().unwrap_or_else(|e| e.into_inner());
        (fg.cfg, fg.fallback)
    };
    let headless_flag = st.headless.load(Ordering::Relaxed);
    let mut want_vk =
        desired_present_driver(&fg_cfg, headless_flag, fg_fallback) == PresentDriver::Vulkan;

    sdl.parent_winid = parent_winid;
    let mut base_flags = SDL_WINDOW_RESIZABLE | SDL_WINDOW_SHOWN;
    if parent_winid != 0 {
        set_hint(SDL_HINT_VIDEODRIVER, b"x11\0");
        // SAFETY: setting process env before SDL_InitSubSystem(VIDEO) on presentation thread.
        unsafe {
            libc::setenv(
                b"SDL_VIDEODRIVER\0".as_ptr() as *const c_char,
                b"x11\0".as_ptr() as *const c_char,
                1,
            );
        }
        base_flags = SDL_WINDOW_RESIZABLE | SDL_WINDOW_HIDDEN | SDL_WINDOW_BORDERLESS;
    }

    let vsync_opt = st.vsync.load(Ordering::Relaxed);
    let mut renderer_flags = SDL_RENDERER_ACCELERATED;
    let win_flags;
    if want_vk {
        let mut probe = FgProbe::default();
        apply_env(&fg_cfg, &mut probe);
        write_toml(&fg_cfg, Some(&probe));
        update_pacer_hz(0.0);
        {
            let mut fg = st.fg.lock().unwrap_or_else(|e| e.into_inner());
            fg.probe = probe;
        }
        set_hint(SDL_HINT_RENDER_DRIVER, b"vulkan\0");
        set_hint(SDL_HINT_RENDER_VSYNC, b"1\0");
        win_flags = base_flags | SDL_WINDOW_VULKAN;
        renderer_flags |= SDL_RENDERER_PRESENTVSYNC;
    } else {
        set_hint(SDL_HINT_RENDER_DRIVER, b"opengl\0");
        set_hint(
            SDL_HINT_RENDER_VSYNC,
            if vsync_opt { b"1\0" } else { b"0\0" },
        );
        win_flags = base_flags | SDL_WINDOW_OPENGL;
        if vsync_opt {
            renderer_flags |= SDL_RENDERER_PRESENTVSYNC;
        }
    }

    apply_sdl_identity();

    // SAFETY: initializing SDL video + events on presentation thread.
    if unsafe { SDL_InitSubSystem(SDL_INIT_VIDEO | SDL_INIT_EVENTS) } < 0 {
        // SAFETY: static SDL error string.
        let err = unsafe { sdl_error_string() };
        eprintln!("[gc570d WARN] SDL video unavailable: {}", err);
        return false;
    }

    let title_c = CString::new(st.title.as_str())
        .unwrap_or_else(|_| CString::new("EverLive DUO").expect("static fallback title"));
    let pos = if parent_winid != 0 {
        0
    } else {
        SDL_WINDOWPOS_CENTERED
    };

    // SAFETY: `title_c` is valid NUL-terminated string.
    sdl.window = unsafe { SDL_CreateWindow(title_c.as_ptr(), pos, pos, 1280, 720, win_flags) };
    if sdl.window.is_null() && want_vk {
        // SAFETY: static SDL error string.
        let err = unsafe { sdl_error_string() };
        eprintln!(
            "[gc570d WARN] Vulkan window failed ({}); falling back to OpenGL",
            err
        );
        fg_fallback = true;
        want_vk = false;
        set_hint(SDL_HINT_RENDER_DRIVER, b"opengl\0");
        set_hint(
            SDL_HINT_RENDER_VSYNC,
            if vsync_opt { b"1\0" } else { b"0\0" },
        );
        renderer_flags = SDL_RENDERER_ACCELERATED
            | if vsync_opt {
                SDL_RENDERER_PRESENTVSYNC
            } else {
                0
            };
        // SAFETY: `title_c` is valid NUL-terminated string.
        sdl.window = unsafe {
            SDL_CreateWindow(
                title_c.as_ptr(),
                pos,
                pos,
                1280,
                720,
                base_flags | SDL_WINDOW_OPENGL,
            )
        };
    }
    if sdl.window.is_null() {
        // SAFETY: static SDL error string.
        let err = unsafe { sdl_error_string() };
        eprintln!("[gc570d WARN] SDL window failed: {}", err);
        return false;
    }
    if sdl.parent_winid != 0 && !sdl_embed_attach(sdl) {
        sdl_presentation_close(sdl);
        return false;
    }

    // SAFETY: `sdl.window` is live.
    sdl.renderer = unsafe { SDL_CreateRenderer(sdl.window, -1, renderer_flags) };
    if sdl.renderer.is_null() && want_vk {
        // SAFETY: static SDL error string.
        let err = unsafe { sdl_error_string() };
        eprintln!(
            "[gc570d WARN] Vulkan renderer unavailable ({}); falling back to OpenGL",
            err
        );
        fg_fallback = true;
        want_vk = false;
        // SAFETY: `sdl.window` is live.
        unsafe { SDL_DestroyWindow(sdl.window) };
        sdl.window = null_mut();
        set_hint(SDL_HINT_RENDER_DRIVER, b"opengl\0");
        set_hint(
            SDL_HINT_RENDER_VSYNC,
            if vsync_opt { b"1\0" } else { b"0\0" },
        );
        // SAFETY: `title_c` is valid NUL-terminated string.
        sdl.window = unsafe {
            SDL_CreateWindow(
                title_c.as_ptr(),
                pos,
                pos,
                1280,
                720,
                base_flags | SDL_WINDOW_OPENGL,
            )
        };
        if !sdl.window.is_null() {
            // SAFETY: `sdl.window` is live.
            sdl.renderer = unsafe {
                SDL_CreateRenderer(
                    sdl.window,
                    -1,
                    SDL_RENDERER_ACCELERATED
                        | if vsync_opt {
                            SDL_RENDERER_PRESENTVSYNC
                        } else {
                            0
                        },
                )
            };
        }
    }
    if sdl.renderer.is_null() {
        // SAFETY: `sdl.window` is live.
        sdl.renderer = unsafe { SDL_CreateRenderer(sdl.window, -1, 0) };
        if sdl.renderer.is_null() {
            // SAFETY: static SDL error string.
            let err = unsafe { sdl_error_string() };
            eprintln!("[gc570d WARN] SDL renderer failed: {}", err);
            // SAFETY: `sdl.window` is live.
            unsafe { SDL_DestroyWindow(sdl.window) };
            sdl.window = null_mut();
            return false;
        }
    }
    if sdl.parent_winid != 0 && !sdl_embed_attach(sdl) {
        sdl_presentation_close(sdl);
        return false;
    }

    if want_vk && !fg_fallback {
        // SAFETY: POD SDL_RendererInfo.
        let mut info: SDL_RendererInfo = unsafe { std::mem::zeroed() };
        // SAFETY: `sdl.renderer` is live and `info` is writable.
        if unsafe { SDL_GetRendererInfo(sdl.renderer, &mut info) } == 0 && !info.name.is_null() {
            // SAFETY: `info.name` is a static NUL-terminated string from SDL.
            let name = unsafe { CStr::from_ptr(info.name) }.to_string_lossy();
            if !name.contains("vulkan") {
                eprintln!(
                    "[gc570d WARN] Renderer '{}' is not Vulkan; framegen disabled",
                    name
                );
                fg_fallback = true;
            }
        }
    }

    if want_vk && !fg_fallback {
        // SAFETY: `sdl.renderer` is live.
        if unsafe { SDL_RenderSetVSync(sdl.renderer, 1) } < 0 {
            eprintln!("[gc570d WARN] Vulkan renderer rejected VSync");
        }
    }

    {
        let mut fg = st.fg.lock().unwrap_or_else(|e| e.into_inner());
        fg.fallback = fg_fallback;
        fg.vulkan_active = want_vk && !fg_fallback;
    }

    // SAFETY: `sdl.renderer` is live.
    unsafe { SDL_SetRenderDrawBlendMode(sdl.renderer, SDL_BLENDMODE_BLEND) };
    if st.fullscreen.load(Ordering::Relaxed) && sdl.parent_winid == 0 {
        // SAFETY: `sdl.window` is live.
        unsafe { SDL_SetWindowFullscreen(sdl.window, SDL_WINDOW_FULLSCREEN_DESKTOP) };
        sdl.fullscreen = true;
    }
    install_tolerant_x11_handler();
    true
}

fn sdl_update_texture(st: &EverliveState, sdl: &mut SdlContext, port: usize, frame: &FrameSlot) {
    if sdl.renderer.is_null() || frame.width == 0 || frame.height == 0 {
        return;
    }
    let want_scale = st.scale.load(Ordering::Relaxed);
    if sdl.texture[port].is_null()
        || sdl.texture_w[port] != frame.width
        || sdl.texture_h[port] != frame.height
        || sdl.texture_scale[port] != want_scale
    {
        if !sdl.texture[port].is_null() {
            // SAFETY: `sdl.texture[port]` is live.
            unsafe { SDL_DestroyTexture(sdl.texture[port]) };
            sdl.texture[port] = null_mut();
        }
        set_hint(
            SDL_HINT_RENDER_SCALE_QUALITY,
            if want_scale == ScaleMode::Integer as i32 {
                b"0\0"
            } else {
                b"1\0"
            },
        );
        // SAFETY: `sdl.renderer` is live.
        sdl.texture[port] = unsafe {
            SDL_CreateTexture(
                sdl.renderer,
                SDL_PIXELFORMAT_YUY2,
                SDL_TEXTUREACCESS_STREAMING,
                frame.width as c_int,
                frame.height as c_int,
            )
        };
        if !sdl.texture[port].is_null() {
            // SAFETY: `sdl.texture[port]` was just created by SDL.
            unsafe { SDL_SetTextureBlendMode(sdl.texture[port], SDL_BLENDMODE_NONE) };
            sdl.texture_w[port] = frame.width;
            sdl.texture_h[port] = frame.height;
            sdl.texture_scale[port] = want_scale;
        } else {
            sdl.texture_w[port] = 0;
            sdl.texture_h[port] = 0;
        }
    }
    if sdl.texture[port].is_null() {
        return;
    }
    let pitch = (frame.width * 2) as usize;
    let needed = pitch * (frame.height as usize);
    if frame.pixels.len() < needed {
        return;
    }
    // SAFETY: `sdl.texture[port]` is live and `frame.pixels` holds at least `needed` bytes.
    unsafe {
        SDL_UpdateTexture(
            sdl.texture[port],
            null(),
            frame.pixels.as_ptr() as *const c_void,
            pitch as c_int,
        );
    }
}

fn sdl_scale_rect(
    src: &OsdRect,
    renderer: *mut SDL_Renderer,
    win_w: c_int,
    win_h: c_int,
) -> SDL_Rect {
    let mut out_w: c_int = 0;
    let mut out_h: c_int = 0;
    // SAFETY: `renderer` is checked non-null and out-pointers are valid.
    if src.w <= 0
        || src.h <= 0
        || win_w <= 0
        || win_h <= 0
        || renderer.is_null()
        || unsafe { SDL_GetRendererOutputSize(renderer, &mut out_w, &mut out_h) } < 0
        || out_w <= 0
        || out_h <= 0
    {
        return to_sdl_rect(src);
    }
    // SAFETY: `lroundf` is a pure libm function.
    unsafe {
        SDL_Rect {
            x: lroundf(src.x as f32 * out_w as f32 / win_w as f32) as c_int,
            y: lroundf(src.y as f32 * out_h as f32 / win_h as f32) as c_int,
            w: lroundf(src.w as f32 * out_w as f32 / win_w as f32) as c_int,
            h: lroundf(src.h as f32 * out_h as f32 / win_h as f32) as c_int,
        }
    }
}

fn sdl_card_hit(sdl: &SdlContext, action: OsdAction) -> Option<&everlive_core::osd::OsdHitbox> {
    let n = (sdl.card.hit_count as usize).min(sdl.card.hits.len());
    sdl.card.hits[..n].iter().find(|h| h.action == action)
}

fn sdl_card_update(
    st: &EverliveState,
    sdl: &mut SdlContext,
    port: usize,
    aspect: i32,
    win_w: c_int,
    win_h: c_int,
) {
    if !everlive_osd_available() {
        if !sdl.font_init_attempted {
            sdl.font_init_attempted = true;
            // SAFETY: single-writer presentation thread.
            unsafe { everlive_osd_init() };
        }
        if !everlive_osd_available() {
            return;
        }
    }
    if !sdl.card.texture.is_null()
        && sdl.card.cache_key[0] != 0
        && win_w == sdl.card.viewport_w
        && win_h == sdl.card.viewport_h
    {
        return;
    }

    let scale_mode = ScaleMode::from_i32(st.scale.load(Ordering::Relaxed));
    let src_w = st.source_width(port, 0);
    let src_h = st.source_height(port, 0);
    let src_fps = st.source_fps(port);
    let interlaced = st.source_interlaced(port);
    let channels = st.audio_channels(port);
    let rate = st.audio_rate(port);
    let vol = st.volume_pct.load(Ordering::Relaxed);
    let muted = st.muted.load(Ordering::Relaxed);
    let signal_live = !st.no_signal(port) && src_w > 0 && src_h > 0;

    let src_label = if src_w > 0 && src_h > 0 {
        format!(
            "{}{}{}",
            src_h,
            if interlaced { 'i' } else { 'p' },
            if src_fps != 0 { src_fps } else { 60 }
        )
    } else {
        "No signal".to_string()
    };
    let details = format!(
        "{} \u{2022} YUYV \u{2022} {} ch {} Hz",
        src_label, channels, rate
    );

    let title_c = CString::new("GC570D").expect("static title");
    let details_c = CString::new(details).unwrap_or_else(|_| CString::new("").expect("empty"));

    let mut cards = [OsdCardEntry::default(); EVERLIVE_OSD_MAX_CARDS];
    let (card_count, active_card) = st.copy_osd_cards(&mut cards);
    // SAFETY: `sdl.window` is live when non-null.
    let fs_flag = !sdl.window.is_null()
        && (unsafe { SDL_GetWindowFlags(sdl.window) }
            & (SDL_WINDOW_FULLSCREEN | SDL_WINDOW_FULLSCREEN_DESKTOP))
            != 0;

    let snap = OsdSnapshot {
        title: title_c.as_ptr(),
        details: details_c.as_ptr(),
        cards: cards.as_ptr(),
        card_count: card_count as c_int,
        active_card_index: active_card,
        signal_live,
        show_input: true,
        input_index: port as c_int,
        aspect_index: aspect,
        scale_integer: scale_mode == ScaleMode::Integer,
        pip: st.pip.load(Ordering::Relaxed),
        muted,
        fullscreen: sdl.fullscreen || fs_flag,
        recording: st.recording.load(Ordering::Relaxed),
        stats_active: st.osd.load(Ordering::Relaxed),
        interactive: true,
        hover_action: sdl.hover_action,
        volume_pct: vol,
    };

    // SAFETY: `sdl.renderer`, `snap`, and `sdl.card` are valid on presentation thread.
    unsafe {
        everlive_osd_build_card(
            sdl.renderer,
            &snap,
            win_h as f32 / 1080.0,
            win_w,
            win_h,
            &mut sdl.card,
        );
    }
}

fn sdl_render_tooltip(sdl: &mut SdlContext, win_w: c_int, win_h: c_int, scale: f32) {
    if sdl.popup_open || sdl.volume_dragging || sdl.hover_action == OsdAction::None {
        return;
    }
    let Some(anchor) = sdl_card_hit(sdl, sdl.hover_action) else {
        return;
    };
    let screen = OsdRect {
        x: sdl.card_dest.x + anchor.rect.x,
        y: sdl.card_dest.y + anchor.rect.y,
        w: anchor.rect.w,
        h: anchor.rect.h,
    };
    if sdl.hover_action == OsdAction::Info {
        // SAFETY: `sdl.renderer` and `sdl.card` live on presentation thread.
        unsafe {
            if everlive_osd_build_details(sdl.renderer, &mut sdl.card, scale) {
                everlive_osd_render_details(sdl.renderer, &sdl.card, &screen, win_w, win_h);
            }
        }
        return;
    }
    // SAFETY: `sdl.renderer` and `sdl.card` live on presentation thread.
    unsafe {
        if everlive_osd_build_tooltip(sdl.renderer, &mut sdl.card, sdl.hover_action, scale) {
            everlive_osd_render_tooltip(sdl.renderer, &sdl.card, &screen, win_w, win_h);
        }
    }
}

fn sdl_render_popup(
    st: &EverliveState,
    sdl: &mut SdlContext,
    win_w: c_int,
    win_h: c_int,
    scale: f32,
) {
    if !sdl.popup_open {
        return;
    }
    let above = st.osd_pos.load(Ordering::Relaxed) == OsdPos::Bottom as i32;
    if above != sdl.popup_above {
        sdl.popup_above = above;
        sdl.popup_dirty = true;
    }
    if sdl.popup.texture.is_null() || sdl.popup_dirty || (sdl.popup_scale - scale).abs() > 0.001 {
        let anchor_action = match sdl.popup_kind {
            OsdPopupKind::Aspect => OsdAction::Aspect,
            OsdPopupKind::Cards => OsdAction::Card,
            OsdPopupKind::None => OsdAction::None,
        };
        let min_width = if anchor_action != OsdAction::None {
            sdl_card_hit(sdl, anchor_action)
                .map(|h| h.rect.w)
                .unwrap_or(0)
        } else {
            0
        };
        let mut cards = [OsdCardEntry::default(); EVERLIVE_OSD_MAX_CARDS];
        let card_count = if sdl.popup_kind == OsdPopupKind::Cards {
            st.copy_osd_cards(&mut cards).0
        } else {
            0
        };
        // SAFETY: `sdl.renderer` and `sdl.popup` live on presentation thread.
        unsafe {
            everlive_osd_build_popup(
                sdl.renderer,
                sdl.popup_kind,
                sdl.popup_selected,
                sdl.popup_hover,
                if card_count > 0 {
                    cards.as_ptr()
                } else {
                    null()
                },
                card_count as c_int,
                min_width,
                sdl.popup_above,
                scale,
                &mut sdl.popup,
            );
        }
        sdl.popup_scale = scale;
        sdl.popup_dirty = false;
    }
    if sdl.popup.texture.is_null() {
        return;
    }
    let anchor_action = if sdl.popup_kind == OsdPopupKind::Cards {
        OsdAction::Card
    } else {
        OsdAction::Aspect
    };
    let Some(anchor_rect) = sdl_card_hit(sdl, anchor_action).map(|h| h.rect) else {
        return;
    };
    place_popup(
        &mut sdl.popup_dest,
        &sdl.popup,
        &sdl.card_dest,
        &anchor_rect,
        sdl.popup_above,
        scale,
        win_w,
        win_h,
    );
    let draw = sdl_scale_rect(&sdl.popup_dest, sdl.renderer, win_w, win_h);
    // SAFETY: `sdl.renderer` and `sdl.popup.texture` are live.
    unsafe {
        SDL_RenderCopy(
            sdl.renderer,
            sdl.popup.texture as *mut SDL_Texture,
            null(),
            &draw,
        );
    }
}

fn sdl_render_toast(
    st: &EverliveState,
    sdl: &mut SdlContext,
    win_w: c_int,
    win_h: c_int,
    now: u64,
) {
    if sdl.toast_text.is_empty() || now >= sdl.toast_until_ns {
        return;
    }
    let scale = win_h as f32 / 1080.0;
    let want_scale = (scale * 1000.0 + 0.5) as c_int;
    if sdl.toast_texture.is_null()
        || sdl.toast_built != sdl.toast_text
        || sdl.toast_scale != want_scale
    {
        let Ok(msg_c) = CString::new(sdl.toast_text.as_str()) else {
            return;
        };
        // SAFETY: `sdl.renderer` and `msg_c` are valid on presentation thread.
        let ok = unsafe {
            everlive_osd_build_toast(
                sdl.renderer,
                msg_c.as_ptr(),
                sdl.toast_tone,
                win_h,
                &mut sdl.toast_texture,
                &mut sdl.toast_w,
                &mut sdl.toast_h,
                &mut sdl.toast_scale,
            )
        };
        if !ok {
            return;
        }
        sdl.toast_built = sdl.toast_text.clone();
    }
    let pos = st.osd_pos.load(Ordering::Relaxed);
    let mut dst = OsdRect {
        x: (win_w - sdl.toast_w) / 2,
        y: 0,
        w: sdl.toast_w,
        h: sdl.toast_h,
    };
    let gap = ((EVERLIVE_OSD_NOTIFY_GAP * EVERLIVE_OSD_HUB_SCALE * scale + 0.5) as c_int).max(6);
    let edge = ((EVERLIVE_OSD_BAR_PAD_X * EVERLIVE_OSD_HUB_SCALE * scale + 0.5) as c_int).max(8);

    if st.osd.load(Ordering::Relaxed) && !sdl.stats.texture.is_null() && sdl.stats_dest.h > 0 {
        dst.y = if pos == OsdPos::Bottom as i32 {
            sdl.stats_dest.y - dst.h - gap
        } else {
            sdl.stats_dest.y + sdl.stats_dest.h + gap
        };
    } else if sdl.card_mode_active(st)
        && sdl.quicknav_is_active(now)
        && !sdl.card.texture.is_null()
        && sdl.card_dest.h > 0
    {
        dst.y = if pos == OsdPos::Bottom as i32 {
            sdl.card_dest.y - dst.h - gap
        } else {
            sdl.card_dest.y + sdl.card_dest.h + gap
        };
    } else {
        dst.y = if pos == OsdPos::Bottom as i32 {
            win_h - dst.h - edge
        } else {
            edge
        };
    }
    if dst.x < 8 {
        dst.x = 8;
    }
    if dst.y < 8 {
        dst.y = 8;
    }
    if dst.y + dst.h > win_h - 8 {
        dst.y = win_h - dst.h - 8;
    }
    let draw = sdl_scale_rect(&dst, sdl.renderer, win_w, win_h);
    // SAFETY: `sdl.renderer` and `sdl.toast_texture` are live.
    unsafe {
        SDL_RenderCopy(
            sdl.renderer,
            sdl.toast_texture as *mut SDL_Texture,
            null(),
            &draw,
        );
    }
}

fn sdl_render_frame(st: &EverliveState, sdl: &mut SdlContext, frames: &[FrameSlot; 2], now: u64) {
    let port = st.active_port() as usize;
    let aspect = AspectMode::from_i32(st.aspect.load(Ordering::Relaxed));
    let scale_mode = ScaleMode::from_i32(st.scale.load(Ordering::Relaxed));
    let mut out_w: c_int = 1280;
    let mut out_h: c_int = 720;

    // SAFETY: `sdl.renderer` is live.
    unsafe {
        SDL_GetRendererOutputSize(sdl.renderer, &mut out_w, &mut out_h);
        SDL_SetRenderDrawColor(sdl.renderer, 5, 7, 11, 255);
        SDL_RenderClear(sdl.renderer);
    }

    if !sdl.texture[port].is_null() {
        let dst = fit_rect(
            out_w,
            out_h,
            frames[port].width,
            frames[port].height,
            aspect,
            scale_mode,
        );
        // SAFETY: `sdl.renderer` and `sdl.texture[port]` are live.
        unsafe { SDL_RenderCopy(sdl.renderer, sdl.texture[port], null(), &dst) };
    }

    if st.pip.load(Ordering::Relaxed) {
        let other = if port != 0 { 0 } else { 1 };
        if !sdl.texture[other].is_null() {
            let pip_w = out_w / 4;
            let pip_h = out_h / 4;
            let pip_dst = SDL_Rect {
                x: out_w - pip_w - 24,
                y: out_h - pip_h - 24,
                w: pip_w,
                h: pip_h,
            };
            // SAFETY: `sdl.renderer` and `sdl.texture[other]` are live.
            unsafe {
                SDL_SetRenderDrawColor(sdl.renderer, 0, 204, 255, 255);
                SDL_RenderDrawRect(sdl.renderer, &pip_dst);
                SDL_RenderCopy(sdl.renderer, sdl.texture[other], null(), &pip_dst);
            }
        }
    }

    let pos_bottom = st.osd_pos.load(Ordering::Relaxed) == OsdPos::Bottom as i32;
    let stats_enabled = st.osd.load(Ordering::Relaxed);
    let card_visible =
        sdl.card_mode_active(st) && sdl.quicknav_is_active(now) && !sdl.card.texture.is_null();
    let mut win_w: c_int = 0;
    let mut win_h: c_int = 0;
    // SAFETY: `sdl.window` is live.
    unsafe { SDL_GetWindowSize(sdl.window, &mut win_w, &mut win_h) };
    if win_w > 0 && win_h > 0 {
        let scale = win_h as f32 / 1080.0;
        if card_visible {
            place_card(
                &mut sdl.card_dest,
                &sdl.card,
                pos_bottom,
                scale,
                win_w,
                win_h,
            );
            let draw = sdl_scale_rect(&sdl.card_dest, sdl.renderer, win_w, win_h);
            // SAFETY: `sdl.renderer` and `sdl.card.texture` are live.
            unsafe {
                SDL_RenderCopy(
                    sdl.renderer,
                    sdl.card.texture as *mut SDL_Texture,
                    null(),
                    &draw,
                );
            }
        }
        if stats_enabled && !sdl.stats.texture.is_null() {
            place_stats(
                &mut sdl.stats_dest,
                &sdl.stats,
                pos_bottom,
                Some(&sdl.card_dest),
                card_visible,
                scale,
                win_w,
                win_h,
            );
            // SAFETY: `sdl.renderer` and `sdl.stats` are live.
            unsafe {
                everlive_osd_render_stats(sdl.renderer, &sdl.stats, &sdl.stats_dest, win_w, win_h);
            }
        }
        if card_visible {
            sdl_render_tooltip(sdl, win_w, win_h, scale);
            sdl_render_popup(st, sdl, win_w, win_h, scale);
        }
        if !sdl.popup_open && (card_visible || (stats_enabled && !sdl.stats.texture.is_null())) {
            sdl_render_toast(st, sdl, win_w, win_h, now);
        }
    }

    // SAFETY: `sdl.renderer` is live.
    unsafe { SDL_RenderPresent(sdl.renderer) };
}

fn sdl_hit_card_raw(sdl: &SdlContext, x: c_int, y: c_int) -> OsdAction {
    if sdl.card.texture.is_null() || sdl.card_dest.w <= 0 {
        return OsdAction::None;
    }
    let pt = SDL_Point {
        x: x - sdl.card_dest.x,
        y: y - sdl.card_dest.y,
    };
    let n = (sdl.card.hit_count as usize).min(sdl.card.hits.len());
    for hit in &sdl.card.hits[..n] {
        let r = to_sdl_rect(&hit.rect);
        if SDL_PointInRect(&pt, &r) {
            return hit.action;
        }
    }
    OsdAction::None
}

fn sdl_hit_stats_raw(sdl: &SdlContext, x: c_int, y: c_int) -> OsdAction {
    if sdl.stats.texture.is_null() || sdl.stats_dest.w <= 0 {
        return OsdAction::None;
    }
    stats_hit(&sdl.stats, x - sdl.stats_dest.x, y - sdl.stats_dest.y)
        .map(|h| h.action)
        .unwrap_or(OsdAction::None)
}

fn sdl_update_hover(st: &EverliveState, sdl: &mut SdlContext, x: c_int, y: c_int, now: u64) {
    if sdl.window.is_null() || sdl.popup_open {
        sdl.set_hover(OsdAction::None);
        if sdl.stats_hover != OsdAction::None {
            sdl.stats_hover = OsdAction::None;
            sdl.stats_dirty = true;
        }
        return;
    }
    let mut win_w: c_int = 0;
    let mut win_h: c_int = 0;
    // SAFETY: `sdl.window` is live.
    unsafe { SDL_GetWindowSize(sdl.window, &mut win_w, &mut win_h) };
    if win_w <= 0 || win_h <= 0 || x < 0 || y < 0 || x >= win_w || y >= win_h {
        sdl.set_hover(OsdAction::None);
        if sdl.stats_hover != OsdAction::None {
            sdl.stats_hover = OsdAction::None;
            sdl.stats_dirty = true;
        }
        return;
    }

    let scale = win_h as f32 / 1080.0;
    let pos_bottom = st.osd_pos.load(Ordering::Relaxed) == OsdPos::Bottom as i32;
    let stats_enabled = st.osd.load(Ordering::Relaxed);
    let card_visible =
        sdl.card_mode_active(st) && sdl.quicknav_is_active(now) && !sdl.card.texture.is_null();
    if card_visible {
        place_card(
            &mut sdl.card_dest,
            &sdl.card,
            pos_bottom,
            scale,
            win_w,
            win_h,
        );
    }
    if stats_enabled && !sdl.stats.texture.is_null() {
        place_stats(
            &mut sdl.stats_dest,
            &sdl.stats,
            pos_bottom,
            Some(&sdl.card_dest),
            card_visible,
            scale,
            win_w,
            win_h,
        );
    }

    let stats_hit_act = if stats_enabled && !sdl.stats.texture.is_null() {
        sdl_hit_stats_raw(sdl, x, y)
    } else {
        OsdAction::None
    };
    let card_hit_act = if card_visible {
        sdl_hit_card_raw(sdl, x, y)
    } else {
        OsdAction::None
    };

    if stats_hit_act != OsdAction::None {
        if sdl.stats_hover != stats_hit_act {
            sdl.stats_hover = stats_hit_act;
            sdl.stats_dirty = true;
        }
        sdl.set_hover(OsdAction::None);
    } else {
        if sdl.stats_hover != OsdAction::None {
            sdl.stats_hover = OsdAction::None;
            sdl.stats_dirty = true;
        }
        sdl.set_hover(card_hit_act);
    }
}

fn sdl_update_popup_hover(sdl: &mut SdlContext, x: c_int, y: c_int) {
    if !sdl.popup_open {
        sdl.popup_hover = -1;
        return;
    }
    let pt = SDL_Point { x, y };
    let dest = to_sdl_rect(&sdl.popup_dest);
    let mut hover: c_int = -1;
    if sdl.popup_dest.w > 0 && SDL_PointInRect(&pt, &dest) {
        let local = SDL_Point {
            x: x - sdl.popup_dest.x,
            y: y - sdl.popup_dest.y,
        };
        if sdl.popup.kind == OsdPopupKind::Aspect {
            for (i, row) in sdl.popup.aspect_rows.iter().enumerate() {
                if SDL_PointInRect(&local, &to_sdl_rect(row)) {
                    hover = i as c_int;
                    break;
                }
            }
        } else if sdl.popup.kind == OsdPopupKind::Cards {
            let n = (sdl.popup.card_row_count as usize).min(sdl.popup.card_rows.len());
            for (i, row) in sdl.popup.card_rows[..n].iter().enumerate() {
                if SDL_PointInRect(&local, &to_sdl_rect(row)) {
                    hover = i as c_int;
                    break;
                }
            }
        }
    }
    if hover != sdl.popup_hover {
        sdl.popup_hover = hover;
        sdl.popup_dirty = true;
    }
}

fn sdl_toggle_fullscreen(sdl: &mut SdlContext, now: u64) {
    if sdl.parent_winid != 0 {
        println!("[HUB] TOGGLE_FULLSCREEN");
        let _ = std::io::stdout().flush();
        sdl.toast("Fullscreen requested", OsdTone::Neutral, now);
        return;
    }
    sdl.fullscreen = !sdl.fullscreen;
    // SAFETY: `sdl.window` is live.
    unsafe {
        SDL_SetWindowFullscreen(
            sdl.window,
            if sdl.fullscreen {
                SDL_WINDOW_FULLSCREEN_DESKTOP
            } else {
                0
            },
        );
    }
    sdl.toast(
        if sdl.fullscreen {
            "Fullscreen: On"
        } else {
            "Fullscreen: Off"
        },
        OsdTone::Neutral,
        now,
    );
    sdl.invalidate_card();
}

fn sdl_inline_volume(st: &EverliveState, sdl: &mut SdlContext, x: c_int, press: bool) {
    let track = sdl.card.volume_track;
    if track.w <= 0 {
        return;
    }
    let rel = (x - (sdl.card_dest.x + track.x)).clamp(0, track.w);
    let pct = (rel * EVERLIVE_OSD_VOLUME_MAX + track.w / 2) / track.w;
    if press {
        sdl.volume_dragging = true;
    }
    if sdl.volume_dragging {
        if pct > 0 && st.muted.load(Ordering::Relaxed) {
            st.set_mute(false);
        }
        st.set_volume(pct);
        sdl.invalidate_card();
    }
}

fn sdl_handle_mouse(st: &EverliveState, sdl: &mut SdlContext, ev: &SDL_Event, now: u64) -> bool {
    // SAFETY: `ev.type_` is the discriminant of the SDL_Event union.
    let ev_type = unsafe { ev.type_ };
    if ev_type != SDL_MOUSEMOTION && ev_type != SDL_MOUSEBUTTONDOWN && ev_type != SDL_MOUSEBUTTONUP
    {
        return false;
    }
    let stats_enabled = st.osd.load(Ordering::Relaxed);
    let card_mode = sdl.card_mode_active(st);
    let card_visible = card_mode && sdl.quicknav_is_active(now) && !sdl.card.texture.is_null();
    if !card_mode && !(stats_enabled && !sdl.stats.texture.is_null()) {
        return false;
    }

    // SAFETY: union member matches `ev_type`.
    let (mx, my, xrel, yrel, btn, clicks) = unsafe {
        if ev_type == SDL_MOUSEMOTION {
            (
                ev.motion.x,
                ev.motion.y,
                ev.motion.xrel,
                ev.motion.yrel,
                0u8,
                0u8,
            )
        } else {
            (
                ev.button.x,
                ev.button.y,
                0,
                0,
                ev.button.button,
                ev.button.clicks,
            )
        }
    };

    if card_mode
        && ((ev_type == SDL_MOUSEMOTION && (xrel != 0 || yrel != 0))
            || ev_type == SDL_MOUSEBUTTONDOWN)
    {
        sdl.quicknav_wake(now);
    }

    let mut win_w: c_int = 0;
    let mut win_h: c_int = 0;
    // SAFETY: `sdl.window` is live.
    unsafe { SDL_GetWindowSize(sdl.window, &mut win_w, &mut win_h) };
    if card_visible && win_w > 0 && win_h > 0 {
        let pos_bottom = st.osd_pos.load(Ordering::Relaxed) == OsdPos::Bottom as i32;
        place_card(
            &mut sdl.card_dest,
            &sdl.card,
            pos_bottom,
            win_h as f32 / 1080.0,
            win_w,
            win_h,
        );
    }
    sdl_update_hover(st, sdl, mx, my, now);
    if sdl.popup_open {
        sdl_update_popup_hover(sdl, mx, my);
    }

    if ev_type == SDL_MOUSEBUTTONUP && btn == SDL_BUTTON_LEFT {
        let was_dragging = sdl.volume_dragging;
        sdl.volume_dragging = false;
        return was_dragging;
    }
    if ev_type == SDL_MOUSEMOTION {
        if sdl.volume_dragging {
            sdl_inline_volume(st, sdl, mx, false);
            return true;
        }
        return false;
    }
    if ev_type == SDL_MOUSEBUTTONDOWN && btn == SDL_BUTTON_RIGHT {
        let action = if card_visible {
            sdl_hit_card_raw(sdl, mx, my)
        } else {
            OsdAction::None
        };
        if action == OsdAction::Volume {
            let next_mute = !st.muted.load(Ordering::Relaxed);
            st.set_mute(next_mute);
            sdl.toast(
                if next_mute { "Mute: On" } else { "Mute: Off" },
                OsdTone::Neutral,
                now,
            );
            sdl.invalidate_card();
            sdl.popup_dirty = true;
            return true;
        }
        return false;
    }
    if ev_type != SDL_MOUSEBUTTONDOWN || btn != SDL_BUTTON_LEFT {
        return false;
    }

    if sdl.popup_open {
        let pt = SDL_Point { x: mx, y: my };
        if sdl.popup_dest.w > 0 && SDL_PointInRect(&pt, &to_sdl_rect(&sdl.popup_dest)) {
            let local = SDL_Point {
                x: mx - sdl.popup_dest.x,
                y: my - sdl.popup_dest.y,
            };
            if sdl.popup.kind == OsdPopupKind::Cards {
                let mut cards = [OsdCardEntry::default(); EVERLIVE_OSD_MAX_CARDS];
                let (card_count, active_card) = st.copy_osd_cards(&mut cards);
                let n = (sdl.popup.card_row_count as usize).min(card_count);
                for (i, row) in sdl.popup.card_rows[..n].iter().enumerate() {
                    if SDL_PointInRect(&local, &to_sdl_rect(row)) {
                        if i as i32 != active_card && cards[i].id[0] != 0 {
                            let id = cards[i].id_str();
                            let short = cards[i].short_label_str();
                            println!("[HUB] SWITCH_CARD {}", id);
                            let _ = std::io::stdout().flush();
                            let label = if short.is_empty() { &id } else { &short };
                            sdl.toast(&format!("Switching to {}...", label), OsdTone::Neutral, now);
                        }
                        break;
                    }
                }
            } else if sdl.popup.kind == OsdPopupKind::Aspect {
                const NAMES: [&str; 4] = ["Auto", "16:9", "4:3", "Stretch"];
                for (i, row) in sdl.popup.aspect_rows.iter().enumerate() {
                    if SDL_PointInRect(&local, &to_sdl_rect(row)) {
                        st.set_aspect(AspectMode::from_i32(i as i32));
                        sdl.toast(&format!("Aspect: {}", NAMES[i]), OsdTone::Neutral, now);
                        sdl.invalidate_card();
                        break;
                    }
                }
            }
            sdl.close_popup();
            return true;
        }
        sdl.close_popup();
    }

    let stats_action = if stats_enabled && !sdl.stats.texture.is_null() {
        sdl_hit_stats_raw(sdl, mx, my)
    } else {
        OsdAction::None
    };
    if stats_action != OsdAction::None {
        if stats_action == OsdAction::StatsClose {
            st.set_osd(false);
            // SAFETY: single-writer presentation thread owns `sdl.stats`.
            unsafe { everlive_osd_destroy_stats(&mut sdl.stats) };
            sdl.stats_hover = OsdAction::None;
            sdl.stats_dirty = true;
            sdl.invalidate_card();
            sdl.toast("Performance HUD: Off", OsdTone::Neutral, now);
        }
        return true;
    }

    let action = if card_visible {
        sdl_hit_card_raw(sdl, mx, my)
    } else {
        OsdAction::None
    };
    if clicks >= 2 && action == OsdAction::None {
        sdl_toggle_fullscreen(sdl, now);
        return true;
    }

    match action {
        OsdAction::Card => {
            if sdl.popup_open && sdl.popup.kind == OsdPopupKind::Cards {
                sdl.close_popup();
            } else {
                let mut cards = [OsdCardEntry::default(); EVERLIVE_OSD_MAX_CARDS];
                let (_, active_card) = st.copy_osd_cards(&mut cards);
                sdl.popup_selected = active_card;
                sdl.popup_above = st.osd_pos.load(Ordering::Relaxed) == OsdPos::Bottom as i32;
                sdl.open_popup(OsdPopupKind::Cards);
            }
        }
        OsdAction::Input1 => {
            st.set_port(0);
            sdl.toast("Input: HDMI 1", OsdTone::Neutral, now);
            sdl.invalidate_card();
        }
        OsdAction::Input2 => {
            st.set_port(1);
            sdl.toast("Input: HDMI 2", OsdTone::Neutral, now);
            sdl.invalidate_card();
        }
        OsdAction::Aspect => {
            sdl.popup_selected = st.aspect.load(Ordering::Relaxed);
            sdl.popup_above = st.osd_pos.load(Ordering::Relaxed) == OsdPos::Bottom as i32;
            sdl.open_popup(OsdPopupKind::Aspect);
        }
        OsdAction::Scale => {
            let next = if st.scale.load(Ordering::Relaxed) == ScaleMode::Integer as i32 {
                ScaleMode::Fit
            } else {
                ScaleMode::Integer
            };
            st.set_scale(next);
            sdl.toast(
                if next == ScaleMode::Integer {
                    "Scale: Integer"
                } else {
                    "Scale: Bilinear"
                },
                OsdTone::Neutral,
                now,
            );
            sdl.invalidate_card();
        }
        OsdAction::Pip => {
            let next = !st.pip.load(Ordering::Relaxed);
            st.set_pip(next);
            sdl.toast(
                if next { "PiP: On" } else { "PiP: Off" },
                OsdTone::Neutral,
                now,
            );
            sdl.invalidate_card();
        }
        OsdAction::Volume => sdl_inline_volume(st, sdl, mx, true),
        OsdAction::Mute => {
            let next = !st.muted.load(Ordering::Relaxed);
            st.set_mute(next);
            sdl.toast(
                if next { "Mute: On" } else { "Mute: Off" },
                OsdTone::Neutral,
                now,
            );
            sdl.invalidate_card();
        }
        OsdAction::Fullscreen => sdl_toggle_fullscreen(sdl, now),
        OsdAction::Record => {
            println!("[HUB] TOGGLE_RECORD");
            let _ = std::io::stdout().flush();
        }
        OsdAction::Stats => {
            let next = !st.osd.load(Ordering::Relaxed);
            st.set_osd(next);
            sdl.stats_hover = OsdAction::None;
            sdl.stats_dirty = true;
            sdl.toast(
                if next {
                    "Performance HUD: On"
                } else {
                    "Performance HUD: Off"
                },
                OsdTone::Neutral,
                now,
            );
            sdl.invalidate_card();
        }
        OsdAction::Hide => {
            sdl.quicknav_hide();
            sdl.toast("Quick Nav: hidden", OsdTone::Neutral, now);
        }
        _ => {}
    }

    action != OsdAction::None
}

fn sdl_poll_embedded_pointer(st: &EverliveState, sdl: &mut SdlContext, now: u64) {
    if sdl.window.is_null() || sdl.parent_winid == 0 {
        sdl.embed_mouse_down = false;
        return;
    }
    if now.saturating_sub(sdl.embed_last_poll_ns) < 8_000_000 {
        return;
    }
    sdl.embed_last_poll_ns = now;

    let mut wminfo = SDL_SysWMinfo {
        version: SDL_version {
            major: 2,
            minor: 0,
            patch: 0,
        },
        subsystem: 0,
        info: unsafe { std::mem::zeroed() }, // SAFETY: POD union filled by SDL_GetWindowWMInfo.
    };
    // SAFETY: `sdl.window` is live.
    if unsafe { SDL_GetWindowWMInfo(sdl.window, &mut wminfo) } == 0
        || wminfo.subsystem != SDL_SYSWM_X11
    {
        return;
    }
    // SAFETY: `subsystem == SDL_SYSWM_X11`.
    let dpy = unsafe { wminfo.info.x11.display } as *mut Display;
    // SAFETY: same.
    let xwin = unsafe { wminfo.info.x11.window } as Window;
    if dpy.is_null() {
        return;
    }
    // SAFETY: `dpy` and `xwin` are valid X11 handles.
    if !unsafe { pointer_hits_window(dpy, xwin) } {
        sdl.embed_mouse_down = false;
        sdl.embed_click_ns = 0;
        return;
    }

    let mut root_ret: Window = 0;
    let mut child_ret: Window = 0;
    let mut root_x: c_int = 0;
    let mut root_y: c_int = 0;
    let mut win_x: c_int = 0;
    let mut win_y: c_int = 0;
    let mut local_x: c_int = 0;
    let mut local_y: c_int = 0;
    let mut mask: c_uint = 0;
    // SAFETY: valid X11 display and out-pointers.
    let ok = unsafe {
        let root = default_root_window(dpy);
        XQueryPointer(
            dpy,
            root,
            &mut root_ret,
            &mut child_ret,
            &mut root_x,
            &mut root_y,
            &mut win_x,
            &mut win_y,
            &mut mask,
        ) != 0
            && XTranslateCoordinates(
                dpy,
                root,
                xwin,
                root_x,
                root_y,
                &mut local_x,
                &mut local_y,
                &mut child_ret,
            ) != 0
    };
    if !ok {
        return;
    }

    // SAFETY: POD XWindowAttributes.
    let mut xa: XWindowAttributes = unsafe { std::mem::zeroed() };
    let mut ww: c_int = 0;
    let mut wh: c_int = 0;
    // SAFETY: `sdl.window`, `dpy`, `xwin` are live.
    unsafe {
        SDL_GetWindowSize(sdl.window, &mut ww, &mut wh);
        if XGetWindowAttributes(dpy, xwin, &mut xa) != 0
            && xa.width > 0
            && xa.height > 0
            && ww > 0
            && wh > 0
        {
            local_x = (local_x * ww + xa.width / 2) / xa.width;
            local_y = (local_y * wh + xa.height / 2) / xa.height;
        }
    }

    if (local_x - sdl.embed_last_local_x).abs() > 1 || (local_y - sdl.embed_last_local_y).abs() > 1
    {
        sdl.quicknav_wake(now);
        sdl.embed_last_local_x = local_x;
        sdl.embed_last_local_y = local_y;
    }
    sdl_update_hover(st, sdl, local_x, local_y, now);
    if sdl.popup_open {
        sdl_update_popup_hover(sdl, local_x, local_y);
    }

    let down = (mask & BUTTON1_MASK) != 0;
    // SAFETY: POD SDL_Event zeroed before populating specific variant.
    let mut synth: SDL_Event = unsafe { std::mem::zeroed() };
    if down && !sdl.embed_mouse_down {
        let clicks = if now.saturating_sub(sdl.embed_click_ns) < 450_000_000
            && (local_x - sdl.embed_click_x).abs() < 8
            && (local_y - sdl.embed_click_y).abs() < 8
        {
            2
        } else {
            1
        };
        synth.type_ = SDL_MOUSEBUTTONDOWN;
        synth.button.button = SDL_BUTTON_LEFT;
        synth.button.state = SDL_PRESSED;
        synth.button.clicks = clicks;
        synth.button.x = local_x;
        synth.button.y = local_y;
        sdl_handle_mouse(st, sdl, &synth, now);
        sdl.embed_click_ns = now;
        sdl.embed_click_x = local_x;
        sdl.embed_click_y = local_y;
    } else if down && sdl.embed_mouse_down {
        synth.type_ = SDL_MOUSEMOTION;
        synth.motion.x = local_x;
        synth.motion.y = local_y;
        synth.motion.state = SDL_BUTTON_LMASK;
        sdl_handle_mouse(st, sdl, &synth, now);
    } else if !down && sdl.embed_mouse_down {
        synth.type_ = SDL_MOUSEBUTTONUP;
        synth.button.button = SDL_BUTTON_LEFT;
        synth.button.state = SDL_RELEASED;
        synth.button.x = local_x;
        synth.button.y = local_y;
        sdl_handle_mouse(st, sdl, &synth, now);
    }
    sdl.embed_mouse_down = down;
}

fn sdl_handle_events(st: &EverliveState, sdl: &mut SdlContext, now: u64) -> bool {
    // SAFETY: POD SDL_Event filled by SDL_PollEvent.
    let mut event: SDL_Event = unsafe { std::mem::zeroed() };
    // SAFETY: presentation thread owns the SDL event pump.
    while unsafe { SDL_PollEvent(&mut event) } != 0 {
        // SAFETY: `type_` is the union discriminant.
        let ev_type = unsafe { event.type_ };
        if sdl.parent_winid != 0
            && (ev_type == SDL_MOUSEBUTTONDOWN
                || ev_type == SDL_MOUSEBUTTONUP
                || ev_type == SDL_MOUSEMOTION)
        {
            continue;
        }
        if sdl_handle_mouse(st, sdl, &event, now) {
            continue;
        }
        if ev_type == SDL_WINDOWEVENT {
            // SAFETY: `ev_type == SDL_WINDOWEVENT` selects `event.window`.
            let win_ev = unsafe { event.window.event };
            if win_ev == SDL_WINDOWEVENT_LEAVE {
                sdl.set_hover(OsdAction::None);
                if sdl.stats_hover != OsdAction::None {
                    sdl.stats_hover = OsdAction::None;
                    sdl.stats_dirty = true;
                }
            }
        }
        if ev_type == SDL_QUIT {
            return false;
        }
        if ev_type != SDL_KEYDOWN {
            continue;
        }
        // SAFETY: `ev_type == SDL_KEYDOWN` selects `event.key`.
        let key = unsafe { event.key };
        if key.repeat != 0 {
            continue;
        }
        let sc = key.keysym.scancode;
        if sdl.popup_open && sc == SDL_SCANCODE_ESCAPE {
            sdl.close_popup();
            continue;
        }
        match sc {
            SDL_SCANCODE_1 => {
                st.set_port(0);
                sdl.stats_built_ns = 0;
            }
            SDL_SCANCODE_2 => {
                st.set_port(1);
                sdl.stats_built_ns = 0;
            }
            SDL_SCANCODE_P => {
                let next = !st.pip.load(Ordering::Relaxed);
                st.set_pip(next);
            }
            SDL_SCANCODE_TAB | SDL_SCANCODE_I => {
                let next = !st.osd.load(Ordering::Relaxed);
                st.set_osd(next);
                sdl.stats_hover = OsdAction::None;
                sdl.stats_dirty = true;
                sdl.invalidate_card();
                sdl.toast(
                    if next {
                        "Performance HUD: On"
                    } else {
                        "Performance HUD: Off"
                    },
                    OsdTone::Neutral,
                    now,
                );
            }
            SDL_SCANCODE_Z if (key.keysym.mod_ & KMOD_ALT) != 0 => {
                if sdl.quicknav_is_active(now) {
                    sdl.quicknav_hide();
                    sdl.toast("Quick Nav: Off", OsdTone::Neutral, now);
                } else {
                    sdl.quicknav_force(now);
                    sdl.toast("Quick Nav: On", OsdTone::Neutral, now);
                }
            }
            SDL_SCANCODE_C => {
                let next = if st.osd_pos.load(Ordering::Relaxed) == OsdPos::Bottom as i32 {
                    OsdPos::Top
                } else {
                    OsdPos::Bottom
                };
                st.set_osd_pos(next);
                sdl.stats_dirty = true;
                sdl.popup_dirty = true;
                sdl.invalidate_card();
            }
            SDL_SCANCODE_A => {
                let next = AspectMode::from_i32((st.aspect.load(Ordering::Relaxed) + 1) & 3);
                st.set_aspect(next);
                sdl.stats_built_ns = 0;
            }
            SDL_SCANCODE_L => {
                let next = if st.scale.load(Ordering::Relaxed) == ScaleMode::Integer as i32 {
                    ScaleMode::Fit
                } else {
                    ScaleMode::Integer
                };
                st.set_scale(next);
                sdl.stats_built_ns = 0;
            }
            SDL_SCANCODE_M => {
                let next = !st.muted.load(Ordering::Relaxed);
                st.set_mute(next);
                sdl.stats_built_ns = 0;
            }
            SDL_SCANCODE_UP | SDL_SCANCODE_EQUALS | SDL_SCANCODE_KP_PLUS => {
                let v = (st.volume_pct.load(Ordering::Relaxed) + 5).min(EVERLIVE_OSD_VOLUME_MAX);
                st.set_mute(false);
                st.set_volume(v);
                sdl.stats_built_ns = 0;
            }
            SDL_SCANCODE_DOWN | SDL_SCANCODE_MINUS | SDL_SCANCODE_KP_MINUS => {
                let v = (st.volume_pct.load(Ordering::Relaxed) - 5).max(0);
                st.set_volume(v);
                sdl.stats_built_ns = 0;
            }
            SDL_SCANCODE_F | SDL_SCANCODE_F11 => {
                sdl_toggle_fullscreen(sdl, now);
            }
            SDL_SCANCODE_ESCAPE | SDL_SCANCODE_Q => return false,
            _ => {}
        }
    }
    sdl.quicknav_tick(now);
    sdl.sync_cursor(now);
    true
}

fn everlive_switch_mode(
    st: &EverliveState,
    sdl: &mut SdlContext,
    sdl_ready: &mut bool,
    want_gaming: bool,
    parent_winid: u64,
) {
    let was_headless = st.headless.load(Ordering::Relaxed);
    if want_gaming {
        if !*sdl_ready {
            if !sdl_presentation_open(st, sdl, parent_winid) {
                eprintln!(
                    "[gc570d WARN] mode.set: video presentation unavailable; staying headless"
                );
                return;
            }
            *sdl_ready = true;
        } else if sdl.parent_lost || parent_winid != sdl.parent_winid {
            sdl.parent_winid = parent_winid;
            sdl.parent_lost = false;
            sdl.embed_last_w = 0;
            sdl.embed_last_h = 0;
            sdl.embed_last_sync_ns = 0;
            if parent_winid != 0 {
                if !sdl_embed_attach(sdl) {
                    eprintln!(
                        "[gc570d WARN] mode.set: failed to embed into 0x{:x}; staying headless",
                        parent_winid
                    );
                    sdl_presentation_close(sdl);
                    *sdl_ready = false;
                    st.headless.store(true, Ordering::Release);
                    return;
                }
            } else {
                sdl_embed_detach(sdl);
            }
        }
        if was_headless {
            println!("[MODE] Gaming window opened; DMA, V4L2, SHM and audio untouched");
        }
        if sdl.audio_dev == 0 {
            sdl_audio_open(sdl);
        }
        st.headless.store(false, Ordering::Release);
    } else {
        if *sdl_ready && !sdl.parent_lost {
            sdl_presentation_close(sdl);
            *sdl_ready = false;
            let mut fg = st.fg.lock().unwrap_or_else(|e| e.into_inner());
            fg.vulkan_active = false;
        }
        if !was_headless {
            println!("[MODE] Headless: DMA, V4L2, SHM and audio keep running");
        }
        st.headless.store(true, Ordering::Release);
    }
    let _ = std::io::stdout().flush();
}

fn snapshot_port_frame(st: &EverliveState, port: usize, dst: &mut FrameSlot) -> bool {
    let latest = st.dev.video_latest[port]
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if latest.seq == 0 || latest.seq == dst.seq || latest.width == 0 || latest.height == 0 {
        return false;
    }
    let bytes = (latest.width as usize) * (latest.height as usize) * 2;
    if bytes == 0 || bytes > EVERLIVE_FRAME_BYTES || latest.data.len() < bytes {
        return false;
    }
    dst.pixels[..bytes].copy_from_slice(&latest.data[..bytes]);
    dst.width = latest.width;
    dst.height = latest.height;
    dst.seq = latest.seq;
    true
}

fn pump_sdl_audio(st: &EverliveState, sdl: &SdlContext, scratch: &mut [u8]) {
    if sdl.audio_dev == 0 {
        return;
    }
    if st.clear_audio_needed.swap(false, Ordering::AcqRel) {
        // SAFETY: `sdl.audio_dev` is an opened SDL audio device.
        unsafe { SDL_ClearQueuedAudio(sdl.audio_dev) };
    }
    let port = st.active_port() as usize;
    let muted = st.muted.load(Ordering::Relaxed);
    let vol = st.volume_pct.load(Ordering::Relaxed);
    let available = {
        let mut ring = st.dev.audio_streams[port]
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let n = ring.ring.len().min(scratch.len());
        scratch[..n].copy_from_slice(&ring.ring[..n]);
        ring.ring.drain(..n);
        n
    };
    if available == 0 || muted || vol <= 0 {
        return;
    }
    if vol != 100 {
        for chunk in scratch[..available].chunks_exact_mut(2) {
            let s = i16::from_le_bytes([chunk[0], chunk[1]]) as i32;
            let scaled = ((s * vol) / 100).clamp(-32768, 32767) as i16;
            let le = scaled.to_le_bytes();
            chunk[0] = le[0];
            chunk[1] = le[1];
        }
    }
    // Bound SDL audio latency to ~120 ms (48000 Hz * 4 bytes * 0.12s = 23040 bytes).
    // SAFETY: `sdl.audio_dev` is live and `scratch[..available]` is valid readable memory.
    unsafe {
        if SDL_GetQueuedAudioSize(sdl.audio_dev) > 23040 {
            SDL_ClearQueuedAudio(sdl.audio_dev);
        }
        SDL_QueueAudio(
            sdl.audio_dev,
            scratch.as_ptr() as *const c_void,
            available as u32,
        );
    }
}

/* ------------------------------------------------------------------ */
/* Frontend lifecycle handle                                           */
/* ------------------------------------------------------------------ */

pub struct EverliveFrontend {
    state: Arc<EverliveState>,
    thread: Option<JoinHandle<()>>,
}

impl EverliveFrontend {
    pub fn start(state: Arc<EverliveState>, enable_sdl: bool) -> Self {
        let st = Arc::clone(&state);
        let parent_winid = state.pending_parent_winid.load(Ordering::Relaxed);
        let initial_headless = state.headless.load(Ordering::Relaxed);
        st.running.store(true, Ordering::Release);

        let handle = std::thread::Builder::new()
            .name("gc570d-everlive".to_string())
            .spawn(move || {
                let mut sdl = SdlContext::default();
                let mut sdl_ready = false;
                if enable_sdl && !initial_headless {
                    sdl_ready = sdl_presentation_open(&st, &mut sdl, parent_winid);
                    if !sdl_ready {
                        eprintln!("[gc570d WARN] EverLive SDL window unavailable; continuing without a preview");
                    }
                }
                if enable_sdl || initial_headless {
                    sdl_audio_open(&mut sdl);
                }

                let mut frames = [FrameSlot::new_standby(), FrameSlot::new_standby()];
                let mut audio_scratch = vec![0u8; 8192];
                let mut last_fps_ns = ktime_get_ns();
                let mut last_fps_seq = 0u64;
                let mut keep_running = true;

                while !st.quit.load(Ordering::Relaxed) {
                    let now = ktime_get_ns();
                    let active_port = st.active_port() as usize;

                    let pending = st.pending_mode.swap(0, Ordering::AcqRel);
                    if pending == 1 || pending == 2 {
                        let pwid = st.pending_parent_winid.load(Ordering::Relaxed);
                        everlive_switch_mode(&st, &mut sdl, &mut sdl_ready, pending == 1, pwid);
                    }

                    if st.fg_rebuild_needed.swap(false, Ordering::AcqRel)
                        && sdl_ready
                        && !st.headless.load(Ordering::Relaxed)
                    {
                        let saved_pwid = sdl.parent_winid;
                        let saved_fs = sdl.fullscreen;
                        sdl_presentation_close(&mut sdl);
                        {
                            let mut fg = st.fg.lock().unwrap_or_else(|e| e.into_inner());
                            fg.vulkan_active = false;
                        }
                        sdl_ready = sdl_presentation_open(&st, &mut sdl, saved_pwid);
                        if sdl_ready && saved_fs && saved_pwid == 0 {
                            // SAFETY: `sdl.window` is live.
                            unsafe {
                                SDL_SetWindowFullscreen(sdl.window, SDL_WINDOW_FULLSCREEN_DESKTOP);
                            }
                            sdl.fullscreen = true;
                        }
                    }

                    let mut updated = [false, false];
                    for (i, slot) in frames.iter_mut().enumerate() {
                        if snapshot_port_frame(&st, i, slot) {
                            updated[i] = true;
                        }
                    }

                    st.output_w.store(frames[active_port].width, Ordering::Relaxed);
                    st.output_h.store(frames[active_port].height, Ordering::Relaxed);
                    st.frames.store(frames[active_port].seq, Ordering::Relaxed);
                    if now >= last_fps_ns + EVERLIVE_STATUS_NS {
                        let dseq = frames[active_port].seq.saturating_sub(last_fps_seq);
                        let dt = now.saturating_sub(last_fps_ns).max(1);
                        let fps_x100 = ((dseq as f64) * 1_000_000_000.0 / (dt as f64) * 100.0) as u32;
                        st.fps_x100.store(fps_x100, Ordering::Relaxed);
                        last_fps_ns = now;
                        last_fps_seq = frames[active_port].seq;
                    }

                    pump_sdl_audio(&st, &sdl, &mut audio_scratch);

                    if sdl_ready {
                        let (fg_wanted, fg_vk_active, fg_accepted) = {
                            let src_fps = st.source_fps(active_port);
                            let mut fg = st.fg.lock().unwrap_or_else(|e| e.into_inner());
                            let fg_cfg = fg.cfg;
                            let vk_active = fg.vulkan_active;
                            let wanted = fg_cfg.mode != EVERLIVE_FG_OFF;
                            let mut accepted = updated[active_port];

                            if src_fps != fg.last_source_hz {
                                fg.last_source_hz = src_fps;
                                update_native_source_hz(src_fps as f64);
                            }

                            if wanted
                                && updated[active_port]
                                && frames[active_port].width >= 16
                                && frames[active_port].height >= 16
                            {
                                fg.raw_win_count += 1;
                                if fg.raw_win_ns == 0 {
                                    fg.raw_win_ns = now;
                                }
                                if now > fg.raw_win_ns + EVERLIVE_STATUS_NS {
                                    let dt = now - fg.raw_win_ns;
                                    fg.raw_fps = (fg.raw_win_count as f64) * 1_000_000_000.0
                                        / (dt as f64);
                                    fg.raw_win_ns = now;
                                    fg.raw_win_count = 0;
                                }

                                let fw = frames[active_port].width;
                                let fh = frames[active_port].height;
                                if fg.cadence.width != fw || fg.cadence.height != fh {
                                    fg.cadence = FgCadence::new(fw, fh);
                                }

                                let fast = if src_fps > 0 {
                                    src_fps > 45 && src_fps <= 90
                                } else if fg.prev_raw_ns != 0 && now > fg.prev_raw_ns {
                                    let dt = now - fg.prev_raw_ns;
                                    (11_000_000..24_000_000).contains(&dt)
                                } else {
                                    true
                                };
                                fg.prev_raw_ns = now;
                                fg.cadence_fast = fast;

                                if fast {
                                    let cls = fg
                                        .cadence
                                        .classify(&frames[active_port].pixels, now / 1000);
                                    if fg_cfg.mode == EVERLIVE_FG_30_TO_60 || fg.cadence.auto_locked
                                    {
                                        accepted = cls == EVERLIVE_FG_UNIQUE;
                                    }
                                }
                            }
                            (wanted, vk_active, accepted)
                        };

                        if st.osd_dirty.swap(false, Ordering::Relaxed) {
                            sdl.invalidate_card();
                            sdl.stats_built_ns = 0;
                            sdl.stats_dirty = true;
                            sdl.popup_dirty = true;
                        }

                        for (i, slot) in frames.iter().enumerate() {
                            let do_up = if i == active_port { fg_accepted } else { updated[i] };
                            if do_up
                                || (sdl.texture[i].is_null() && slot.width > 0 && slot.height > 0)
                            {
                                sdl_update_texture(&st, &mut sdl, i, slot);
                            }
                        }

                        let port = st.active_port() as usize;
                        let aspect = st.aspect.load(Ordering::Relaxed);
                        let scale_mode = ScaleMode::from_i32(st.scale.load(Ordering::Relaxed));
                        let vol = st.volume_pct.load(Ordering::Relaxed);
                        let muted = st.muted.load(Ordering::Relaxed);
                        let stats_enabled = st.osd.load(Ordering::Relaxed);
                        let mut win_w: c_int = 0;
                        let mut win_h: c_int = 0;
                        // SAFETY: `sdl.window` is live.
                        unsafe { SDL_GetWindowSize(sdl.window, &mut win_w, &mut win_h) };

                        if sdl.card_mode_active(&st) && sdl.quicknav_is_active(now) {
                            sdl_card_update(&st, &mut sdl, port, aspect, win_w, win_h);
                        }
                        if !stats_enabled {
                            if !sdl.stats.texture.is_null() {
                                // SAFETY: single-writer presentation thread owns `sdl.stats`.
                                unsafe { everlive_osd_destroy_stats(&mut sdl.stats) };
                            }
                            sdl.stats_hover = OsdAction::None;
                            sdl.stats_built_ns = 0;
                            sdl.stats_dirty = false;
                        } else if sdl.stats.texture.is_null()
                            || sdl.stats_dirty
                            || now.saturating_sub(sdl.stats_built_ns) >= EVERLIVE_STATUS_NS
                        {
                            let src_w = st.source_width(port, 0);
                            let src_h = st.source_height(port, 0);
                            let src_fps = st.source_fps(port);
                            let signal_live = !st.no_signal(port) && src_w > 0 && src_h > 0;
                            let out_w = if frames[port].width > 0 {
                                frames[port].width
                            } else {
                                GC570D_WIDTH
                            };
                            let out_h = if frames[port].height > 0 {
                                frames[port].height
                            } else {
                                GC570D_HEIGHT
                            };
                            let header = format_stats_header(Some("GC570D"), port as c_int);
                            let row1 = format_stats_row1(
                                signal_live,
                                src_w,
                                src_h,
                                out_w,
                                out_h,
                                src_fps as f64,
                                None,
                            );
                            let row2 = format_stats_row2(
                                signal_live,
                                Some("YUYV"),
                                Some(aspect_mode_label(AspectMode::from_i32(aspect))),
                                scale_mode == ScaleMode::Integer,
                                st.audio_channels(port),
                                muted,
                                vol,
                                None,
                            );
                            let osd_scale = win_h as f32 / 1080.0;
                            let max_w = stats_max_width(win_w, sdl.card.width, osd_scale);
                            if let (Ok(hc), Ok(r1c), Ok(r2c)) =
                                (CString::new(header), CString::new(row1), CString::new(row2))
                            {
                                // SAFETY: `sdl.renderer`, CStrings, and `sdl.stats` are valid.
                                unsafe {
                                    everlive_osd_build_stats(
                                        sdl.renderer,
                                        hc.as_ptr(),
                                        signal_live,
                                        r1c.as_ptr(),
                                        r2c.as_ptr(),
                                        max_w,
                                        sdl.stats_hover,
                                        osd_scale,
                                        win_w,
                                        win_h,
                                        &mut sdl.stats,
                                    );
                                }
                            }
                            sdl.stats_built_ns = now;
                            sdl.stats_dirty = false;
                        }

                        if !sdl_handle_events(&st, &mut sdl, now) {
                            keep_running = false;
                            break;
                        }

                        if sdl_embed_sync_size(&st, &mut sdl, now) {
                            sdl_poll_embedded_pointer(&st, &mut sdl, now);
                            if !fg_wanted || !fg_vk_active || fg_accepted {
                                sdl_render_frame(&st, &mut sdl, &frames, now);
                                if fg_wanted {
                                    let mut fg = st.fg.lock().unwrap_or_else(|e| e.into_inner());
                                    fg.present_win_count += 1;
                                    if fg.present_win_ns == 0 {
                                        fg.present_win_ns = now;
                                    }
                                    if now > fg.present_win_ns + EVERLIVE_STATUS_NS {
                                        let dt = now - fg.present_win_ns;
                                        fg.present_fps = (fg.present_win_count as f64)
                                            * 1_000_000_000.0
                                            / (dt as f64);
                                        fg.present_win_ns = now;
                                        fg.present_win_count = 0;
                                    }
                                }
                            }
                        }
                    }

                    msleep(2);
                }

                if !keep_running {
                    st.quit.store(true, Ordering::Relaxed);
                }
                if sdl_ready || sdl.audio_dev > 0 {
                    sdl_audio_close(&mut sdl);
                    sdl_presentation_close(&mut sdl);
                    // SAFETY: presentation thread owns SDL lifecycle.
                    unsafe { SDL_Quit() };
                }
                st.running.store(false, Ordering::Release);
            })
            .ok();

        EverliveFrontend {
            state,
            thread: handle,
        }
    }

    pub fn stop(&mut self) {
        self.state.quit.store(true, Ordering::Relaxed);
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
        self.state.running.store(false, Ordering::Release);
    }
}

impl Drop for EverliveFrontend {
    fn drop(&mut self) {
        self.stop();
    }
}

/* ------------------------------------------------------------------ */
/* Unit tests                                                          */
/* ------------------------------------------------------------------ */

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dev::PciDev;
    use crate::mmio::MockMmio;
    use everlive_core::framegen::EVERLIVE_FG_60_TO_120;

    fn make_test_state() -> Arc<EverliveState> {
        let mmio = MockMmio::new(0x10000);
        let pdev = PciDev {
            bdf: String::new(),
            vfio: everlive_core::vfio::VfioContext::new(),
            irq_event_valid: AtomicBool::new(false),
            resource0_flags: 0,
        };
        let dev = Arc::new(Gc570dDev::new(pdev, Box::new(mmio), 0x10000));
        EverliveState::new(dev, &Gc570dOptions::default())
    }

    #[test]
    fn desired_driver_selection_matrix() {
        let mut cfg = FgConfig::default();
        assert_eq!(
            desired_present_driver(&cfg, false, false),
            PresentDriver::OpenGl
        );

        cfg.mode = EVERLIVE_FG_60_TO_120;
        assert_eq!(
            desired_present_driver(&cfg, false, false),
            PresentDriver::Vulkan
        );
        assert_eq!(
            desired_present_driver(&cfg, true, false),
            PresentDriver::OpenGl
        );
        assert_eq!(
            desired_present_driver(&cfg, false, true),
            PresentDriver::OpenGl
        );

        cfg.mode = EVERLIVE_FG_30_TO_60;
        assert_eq!(
            desired_present_driver(&cfg, false, false),
            PresentDriver::Vulkan
        );
    }

    #[test]
    fn framegen_json_serialization_matches_wire_contract() {
        let st = FgStats {
            mode: EVERLIVE_FG_60_TO_120,
            multiplier: 3,
            layer_found: true,
            dll_found: true,
            dll_path: "/usr/lib/libeverlive-fg-native.so".to_string(),
            vulkan_active: true,
            native_backend: true,
            deduplicator_active: false,
            flow_scale: 0.75,
            perf_mode: true,
            low_latency: false,
            present_fps: 59.94,
            output_fps: 179.82,
            raw_fps: 59.94,
            unique_fps: 59.94,
            ..Default::default()
        };
        let json = format_framegen_json(&st);
        assert!(json.contains("\"mode\":\"60to120\""));
        assert!(json.contains("\"multiplier\":3"));
        assert!(json.contains("\"backend\":\"native\""));
        assert!(json.contains("\"flow_scale\":0.75"));
        assert!(json.contains("\"perf_mode\":true"));
        assert!(json.contains("\"low_latency\":false"));
        assert!(json.contains("\"vulkan_active\":true"));
        assert!(json.contains("\"deduplicator_active\":false"));
    }

    #[test]
    fn state_set_framegen_triggers_rebuild_on_mode_and_backend_changes() {
        let st = make_test_state();
        assert!(!st.fg_rebuild_needed.load(Ordering::Relaxed));

        st.set_framegen(
            Some(EVERLIVE_FG_60_TO_120),
            Some(3),
            Some(true),
            Some(0.85),
            Some(true),
            Some(false),
        );
        assert!(st.fg_rebuild_needed.swap(false, Ordering::AcqRel));
        let stats = st.get_framegen_stats();
        assert_eq!(stats.mode, EVERLIVE_FG_60_TO_120);
        assert_eq!(stats.multiplier, 3);
        assert!(stats.native_backend);
        assert!((stats.flow_scale - 0.85).abs() < 0.001);
        assert!(stats.perf_mode);
        assert!(!stats.low_latency);

        // Switching backend back to lsfg while active triggers rebuild.
        st.set_framegen(None, None, Some(false), None, None, None);
        assert!(st.fg_rebuild_needed.swap(false, Ordering::AcqRel));
        assert!(!st.get_framegen_stats().native_backend);

        // Turning off triggers rebuild.
        st.set_framegen(Some(EVERLIVE_FG_OFF), None, None, None, None, None);
        assert!(st.fg_rebuild_needed.swap(false, Ordering::AcqRel));
        assert_eq!(st.get_framegen_stats().mode, EVERLIVE_FG_OFF);
    }

    #[test]
    fn fit_rect_handles_aspect_stretch_and_integer_scaling() {
        let stretch = fit_rect(1920, 1080, 1280, 720, AspectMode::Stretch, ScaleMode::Fit);
        assert_eq!(
            (stretch.x, stretch.y, stretch.w, stretch.h),
            (0, 0, 1920, 1080)
        );

        let int_scale = fit_rect(2560, 1440, 1280, 720, AspectMode::Auto, ScaleMode::Integer);
        assert_eq!(
            (int_scale.x, int_scale.y, int_scale.w, int_scale.h),
            (0, 0, 2560, 1440)
        );

        let four_three = fit_rect(1920, 1080, 720, 480, AspectMode::Auto, ScaleMode::Fit);
        assert_eq!(
            (four_three.x, four_three.y, four_three.w, four_three.h),
            (240, 0, 1440, 1080)
        );
    }
}
