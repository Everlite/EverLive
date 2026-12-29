// SPDX-License-Identifier: GPL-2.0-only
//! Port of `gc573_streamer_osd.c` — QuickNav, OSD card/stats/popup, help
//! overlay and toasts.
//!
//! Threading contract (documented in gc573_user_streamer.c: "Apply remote
//! mutations on the render thread. SDL, the OSD state and the DMA ring
//! therefore keep a single writer"): every function in this module runs on
//! the render/main thread. The file-scope globals of the C file live in an
//! `UnsafeCell` static under that contract — identical to C's unlocked
//! globals. The handful of globals the C header shares with other modules
//! (`g_popup_open`, `g_stats_dirty`, `g_stats_hover_action`,
//! `g_help_overlay`, `g_hover_action`, ...) already live as atomics in
//! `streamer/mod.rs` and are used from there.
//!
//! Format-string fidelity: every C `snprintf` into a fixed buffer is
//! reproduced with byte-level truncation at the same buffer size (C
//! truncates mid-UTF-8-sequence if needed; [`c_buf`]/[`snprintf_copy`]
//! mirror that). The pure `everlive_osd_format_*` helpers live in
//! `everlive_core::osd` and return untruncated Strings; the C buffer sizes
//! are applied here at the call sites.

#![allow(clippy::too_many_arguments)]

use std::cell::UnsafeCell;
use std::ffi::{c_char, c_void, CStr, CString};
use std::io::Write as _;
use std::ptr::{null, null_mut};
use std::sync::atomic::Ordering;

use everlive_core::osd::*;
use libc::c_int;

use super::framegen::framegen_describe;
use super::osd_render::*;
use super::sdl::aspect_name;
use super::sdl_ffi::*;
use super::*;

// libm `lroundf` (the libc crate does not export it); same declaration as
// osd_render.rs uses.
#[link(name = "m")]
extern "C" {
    fn lroundf(x: f32) -> libc::c_long;
}

/// C: `struct osd_overlay` (gc573_streamer_internal.h).
#[repr(C)]
pub struct OsdOverlay {
    pub texture: *mut c_void,
    pub width: c_int,
    pub height: c_int,
    pub scale: c_int,
    pub text: [u8; 640],
}

impl OsdOverlay {
    const fn new() -> Self {
        OsdOverlay {
            texture: null_mut(),
            width: 0,
            height: 0,
            scale: 0,
            text: [0; 640],
        }
    }
}

/// File-scope globals of gc573_streamer_osd.c that are not shared through
/// `streamer/mod.rs` atomics.
pub struct OsdState {
    /// `g_card`.
    pub card: OsdCard,
    /// `g_stats`.
    pub stats: OsdStats,
    /// `g_popup`.
    pub popup: OsdPopup,
    /// `g_popup_kind`.
    pub popup_kind: OsdPopupKind,
    /// `g_volume_dragging`.
    pub volume_dragging: bool,
    /// `g_popup_dirty`.
    pub popup_dirty: bool,
    /// `g_popup_scale`.
    pub popup_scale: f32,
    /// `g_popup_selected`.
    pub popup_selected: c_int,
    /// `g_popup_hover`.
    pub popup_hover: c_int,
    /// `g_osd_cards`.
    pub osd_cards: [OsdCardEntry; EVERLIVE_OSD_MAX_CARDS],
    /// `g_osd_card_count`.
    pub osd_card_count: c_int,
    /// `g_osd_card_active`.
    pub osd_card_active: c_int,
    /// `g_osd_font_init_attempted`.
    pub font_init_attempted: bool,
    /// `g_card_dest` / `g_stats_dest` / `g_popup_dest`.
    pub card_dest: OsdRect,
    pub stats_dest: OsdRect,
    pub popup_dest: OsdRect,
    /// `g_quicknav_forced`.
    pub quicknav_forced: bool,
    /// `g_quicknav_wake_ms`.
    pub quicknav_wake_ms: u64,
    /// `g_quicknav_enabled`.
    pub quicknav_enabled: bool,
    /// `quicknav_sync_cursor`'s function-local `static int last_cursor_state`.
    pub last_cursor_state: c_int,
    /// `g_help`.
    pub help: OsdOverlay,
    /// `g_toast`.
    pub toast: OsdOverlay,
    /// `g_toast_until_ms`.
    pub toast_until_ms: u64,
    /// `g_toast_text`.
    pub toast_text: [u8; 64],
    /// `g_toast_tone`.
    pub toast_tone: OsdTone,
    /// `g_toast_scale`.
    pub toast_scale: c_int,
    /// `g_osd_dma_ms`.
    pub osd_dma_ms: f64,
    /// `osd_update`'s function-local `static uint64_t last_hud_ms`.
    pub last_hud_ms: u64,
    /// `osd_effective_cards`' static fallback entry.
    pub fallback_card: OsdCardEntry,
}

/// C: the static fallback card entry in `osd_effective_cards`:
/// `{ .id = "gc573", .short_label = "GC573",
///    .display_name = "GC573 \xC2\xB7 Live Gamer 4K" }` (bus zeroed).
const fn make_fallback_card() -> OsdCardEntry {
    let mut e = OsdCardEntry {
        id: [0; 64],
        short_label: [0; 32],
        display_name: [0; 96],
        bus: [0; 32],
    };
    let id = b"gc573";
    let short = b"GC573";
    let display = b"GC573 \xC2\xB7 Live Gamer 4K";
    let mut i = 0;
    while i < id.len() {
        e.id[i] = id[i];
        i += 1;
    }
    let mut i = 0;
    while i < short.len() {
        e.short_label[i] = short[i];
        i += 1;
    }
    let mut i = 0;
    while i < display.len() {
        e.display_name[i] = display[i];
        i += 1;
    }
    e
}

/// Zeroed constructors for the const static initializer (`Default::default()`
/// is not const). Field lists mirror the `Default` impls in
/// `everlive_core::osd` exactly.
const fn zeroed_rect() -> OsdRect {
    OsdRect {
        x: 0,
        y: 0,
        w: 0,
        h: 0,
    }
}

const fn zeroed_hitbox() -> OsdHitbox {
    OsdHitbox {
        rect: zeroed_rect(),
        action: OsdAction::None,
    }
}

const fn zeroed_entry() -> OsdCardEntry {
    OsdCardEntry {
        id: [0; 64],
        short_label: [0; 32],
        display_name: [0; 96],
        bus: [0; 32],
    }
}

const fn zeroed_card() -> OsdCard {
    OsdCard {
        texture: null_mut(),
        width: 0,
        height: 0,
        scale: 0.0,
        viewport_w: 0,
        viewport_h: 0,
        generation: 0,
        cache_key: [0; 768],
        tooltip: null_mut(),
        tooltip_width: 0,
        tooltip_height: 0,
        tooltip_action: OsdAction::None,
        tooltip_scale: 0.0,
        tooltip_key: [0; 96],
        details: null_mut(),
        details_width: 0,
        details_height: 0,
        details_scale: 0.0,
        details_text: [0; 192],
        details_key: [0; 224],
        input_index: 0,
        aspect_index: 0,
        scale_integer: false,
        volume_track: zeroed_rect(),
        hits: [zeroed_hitbox(); EVERLIVE_OSD_ACTION_COUNT],
        hit_count: 0,
    }
}

const fn zeroed_stats() -> OsdStats {
    OsdStats {
        texture: null_mut(),
        width: 0,
        height: 0,
        scale: 0.0,
        viewport_w: 0,
        viewport_h: 0,
        generation: 0,
        cache_key: [0; 768],
        hits: [zeroed_hitbox(); 1],
        hit_count: 0,
        hover_action: OsdAction::None,
    }
}

const fn zeroed_popup() -> OsdPopup {
    OsdPopup {
        texture: null_mut(),
        width: 0,
        height: 0,
        kind: OsdPopupKind::None,
        aspect_rows: [zeroed_rect(); 4],
        card_rows: [zeroed_rect(); EVERLIVE_OSD_MAX_CARDS],
        card_row_count: 0,
    }
}

impl OsdState {
    const fn new() -> Self {
        OsdState {
            card: zeroed_card(),
            stats: zeroed_stats(),
            popup: zeroed_popup(),
            popup_kind: OsdPopupKind::None,
            volume_dragging: false,
            popup_dirty: false,
            popup_scale: 0.0,
            popup_selected: 0,
            popup_hover: -1,
            osd_cards: [zeroed_entry(); EVERLIVE_OSD_MAX_CARDS],
            osd_card_count: 0,
            osd_card_active: -1,
            font_init_attempted: false,
            card_dest: zeroed_rect(),
            stats_dest: zeroed_rect(),
            popup_dest: zeroed_rect(),
            quicknav_forced: false,
            quicknav_wake_ms: 0,
            quicknav_enabled: true,
            last_cursor_state: -1,
            help: OsdOverlay::new(),
            toast: OsdOverlay::new(),
            toast_until_ms: 0,
            toast_text: [0; 64],
            toast_tone: OsdTone::Neutral,
            toast_scale: 0,
            osd_dma_ms: 0.0,
            last_hud_ms: 0,
            fallback_card: make_fallback_card(),
        }
    }
}

struct OsdStateCell(UnsafeCell<OsdState>);

// SAFETY: every access goes through `state_ref()`/`state_mut()` and follows
// the single-writer render-thread contract documented in the module docs —
// identical to the C original's unlocked file-scope globals.
unsafe impl Sync for OsdStateCell {}

static OSD_STATE: OsdStateCell = OsdStateCell(UnsafeCell::new(OsdState::new()));

fn state_ref() -> &'static OsdState {
    // SAFETY: single-writer render-thread contract (module docs).
    unsafe { &*OSD_STATE.0.get() }
}

fn state_mut() -> &'static mut OsdState {
    // SAFETY: single-writer render-thread contract (module docs).
    unsafe { &mut *OSD_STATE.0.get() }
}

/// Read-only state access for differential harnesses.
///
/// # Safety
/// Single-writer contract: no osd function may run concurrently.
pub unsafe fn debug_state() -> &'static OsdState {
    state_ref()
}

// ---------------------------------------------------------------------------
// Small helpers
// ---------------------------------------------------------------------------

/// Bytes of a NUL-padded C char array up to its first NUL.
fn c_bytes(field: &[u8]) -> &[u8] {
    let end = field.iter().position(|&b| b == 0).unwrap_or(field.len());
    &field[..end]
}

/// `snprintf(dst, size, "%s", src)` semantics: copy at most `size - 1`
/// bytes and NUL-terminate; bytes past the terminator are left untouched.
fn snprintf_copy(dst: &mut [u8], src: &[u8]) {
    if dst.is_empty() {
        return;
    }
    let n = src.len().min(dst.len() - 1);
    dst[..n].copy_from_slice(&src[..n]);
    dst[n] = 0;
}

/// Truncate a string to C `snprintf(buf, size, "%s", s)` semantics at the
/// byte level (C truncates mid-UTF-8-sequence when the buffer is too small)
/// and return a CString.
fn c_buf(s: &str, size: usize) -> CString {
    let b = s.as_bytes();
    let n = b.len().min(size - 1);
    CString::new(&b[..n]).expect("formatted string has no interior NUL")
}

/// `enum everlive_osd_action` from the shared i32 atomics. Unknown values
/// map to `None` (they cannot occur from valid code paths; C would keep the
/// raw value, which only affects comparisons that are all false anyway).
fn action_from_i32(v: i32) -> OsdAction {
    match v {
        1 => OsdAction::Card,
        2 => OsdAction::Input1,
        3 => OsdAction::Input2,
        4 => OsdAction::Aspect,
        5 => OsdAction::Scale,
        6 => OsdAction::Pip,
        7 => OsdAction::Volume,
        8 => OsdAction::Mute,
        9 => OsdAction::Fullscreen,
        10 => OsdAction::Record,
        11 => OsdAction::Stats,
        12 => OsdAction::Hide,
        13 => OsdAction::StatsClose,
        14 => OsdAction::Info,
        15 => OsdAction::Count,
        _ => OsdAction::None,
    }
}

/// `enum stream_aspect` from the shared i32 atomic; unknown values map to
/// `Auto`, which is also C's `default:` case in `aspect_name`.
fn aspect_from_i32(v: i32) -> StreamAspect {
    match v {
        1 => StreamAspect::Sixteen9,
        2 => StreamAspect::Four3,
        3 => StreamAspect::Stretch,
        _ => StreamAspect::Auto,
    }
}

/// Field-wise OsdRect -> SDL_Rect (layout-identical types).
fn to_sdl(r: &OsdRect) -> SDL_Rect {
    SDL_Rect {
        x: r.x,
        y: r.y,
        w: r.w,
        h: r.h,
    }
}

/// `g_osd_pos == OSD_POS_BOTTOM` load.
fn osd_pos_bottom() -> bool {
    OSD_POS.load(Ordering::Relaxed) == OsdPosition::Bottom as i32
}

/// Lazy font init used by `osd_card_update`/`osd_build` (C: the
/// `g_osd_font_init_attempted` pattern). Returns false when unavailable.
unsafe fn ensure_fonts() -> bool {
    if !everlive_osd_available() {
        let st = state_mut();
        if !st.font_init_attempted {
            st.font_init_attempted = true;
            // SAFETY: single-writer contract; paired with osd_destroy.
            unsafe { everlive_osd_init() };
        }
        if !everlive_osd_available() {
            return false;
        }
    }
    true
}

// ---------------------------------------------------------------------------
// QuickNav (C: quicknav_wake .. quicknav_sync_cursor)
// ---------------------------------------------------------------------------

/// C: `quicknav_wake`.
pub fn quicknav_wake() {
    let st = state_mut();
    if !st.quicknav_enabled {
        return;
    }
    st.quicknav_wake_ms = now_ms();
}

/// C: `quicknav_force`.
pub fn quicknav_force() {
    {
        let st = state_mut();
        st.quicknav_enabled = true;
        st.quicknav_forced = true;
    }
    quicknav_wake();
}

/// C: `quicknav_hide`.
pub fn quicknav_hide() {
    {
        let st = state_mut();
        st.quicknav_enabled = false;
        st.quicknav_forced = false;
        st.quicknav_wake_ms = 0;
        st.volume_dragging = false;
        st.popup_kind = OsdPopupKind::None;
        st.popup_hover = -1;
    }
    POPUP_OPEN.store(false, Ordering::Relaxed);
    HOVER_ACTION.store(osd_action::NONE, Ordering::Relaxed);
    STATS_HOVER_ACTION.store(osd_action::NONE, Ordering::Relaxed);
    STATS_DIRTY.store(true, Ordering::Relaxed);
}

/// C: `quicknav_is_active`.
pub fn quicknav_is_active() -> bool {
    let st = state_ref();
    if !st.quicknav_enabled {
        return false;
    }
    if POPUP_OPEN.load(Ordering::Relaxed)
        || st.volume_dragging
        || HOVER_ACTION.load(Ordering::Relaxed) != osd_action::NONE
    {
        return true;
    }
    now_ms().wrapping_sub(st.quicknav_wake_ms) < 3000
}

/// C: `quicknav_tick`.
pub fn quicknav_tick() {
    if state_ref().quicknav_forced && !quicknav_is_active() {
        state_mut().quicknav_forced = false;
    }
}

/// C: `quicknav_sync_cursor`.
pub fn quicknav_sync_cursor() {
    if PARENT_WINID.load(Ordering::Relaxed) != 0 {
        return;
    }
    let show =
        if quicknav_is_active() || STATS_HOVER_ACTION.load(Ordering::Relaxed) != osd_action::NONE {
            SDL_ENABLE
        } else {
            SDL_DISABLE
        };
    let st = state_mut();
    if show != st.last_cursor_state {
        // SAFETY: SDL_ShowCursor takes a plain toggle value.
        unsafe { SDL_ShowCursor(show) };
        st.last_cursor_state = show;
    }
}

// ---------------------------------------------------------------------------
// Destroy (C: toast_destroy / osd_destroy / help_destroy)
// ---------------------------------------------------------------------------

/// C: `toast_destroy`.
pub fn toast_destroy() {
    let st = state_mut();
    if !st.toast.texture.is_null() {
        // SAFETY: texture created by the OSD builders; single-writer contract.
        unsafe { SDL_DestroyTexture(st.toast.texture as *mut SDL_Texture) };
        st.toast.texture = null_mut();
    }
    st.toast.width = 0;
    st.toast.height = 0;
    st.toast.scale = 0;
    st.toast.text[0] = 0;
    st.toast_until_ms = 0;
    st.toast_text[0] = 0;
    st.toast_tone = OsdTone::Neutral;
    st.toast_scale = 0;
}

/// C: `osd_destroy`.
///
/// # Safety
/// Single-writer contract; no OSD call may run concurrently.
pub unsafe fn osd_destroy() {
    {
        let st = state_mut();
        // SAFETY: textures created by the OSD builders (or null).
        unsafe {
            everlive_osd_destroy_stats(&mut st.stats);
            everlive_osd_destroy_card(&mut st.card);
            everlive_osd_destroy_popup(&mut st.popup);
        }
        st.popup_kind = OsdPopupKind::None;
        st.popup_hover = -1;
    }
    POPUP_OPEN.store(false, Ordering::Relaxed);
    STATS_HOVER_ACTION.store(osd_action::NONE, Ordering::Relaxed);
    STATS_DIRTY.store(true, Ordering::Relaxed);
    toast_destroy();
}

/// C: `help_destroy`.
///
/// # Safety
/// Single-writer contract.
pub unsafe fn help_destroy() {
    let st = state_mut();
    if !st.help.texture.is_null() {
        // SAFETY: texture created by osd_build; single-writer contract.
        unsafe { SDL_DestroyTexture(st.help.texture as *mut SDL_Texture) };
        st.help.texture = null_mut();
    }
    st.help.width = 0;
    st.help.height = 0;
    st.help.scale = 0;
    st.help.text[0] = 0;
    // The card belongs to the renderer that just went away.
    HELP_OVERLAY.store(false, Ordering::Relaxed);
}

// ---------------------------------------------------------------------------
// Card activity / output label (C: osd_window_is_fullscreen .. osd_output_label)
// ---------------------------------------------------------------------------

/// C: `osd_window_is_fullscreen`.
///
/// # Safety
/// `window` must be null or a valid SDL_Window.
unsafe fn osd_window_is_fullscreen(window: *mut SDL_Window) -> bool {
    if window.is_null() {
        return false;
    }
    // SAFETY: caller contract.
    let flags = unsafe { SDL_GetWindowFlags(window) };
    (flags & (SDL_WINDOW_FULLSCREEN | SDL_WINDOW_FULLSCREEN_DESKTOP)) != 0
}

/// C: `osd_card_active`.
///
/// # Safety
/// See [`osd_window_is_fullscreen`].
unsafe fn osd_card_active(window: *mut SDL_Window) -> bool {
    if state_ref().quicknav_forced {
        return true;
    }
    let mode = OSD_MODE.load(Ordering::Relaxed);
    if mode == OsdMode::Card as i32 {
        return true;
    }
    if mode == OsdMode::Compact as i32 {
        return false;
    }
    // SAFETY: forwarded caller contract.
    unsafe { osd_window_is_fullscreen(window) }
}

/// C: `osd_output_label` — writes the "1080p60"-style label into `out`
/// with `snprintf(out, n, ...)` truncation semantics.
fn osd_output_label(out: &mut [u8], w: c_int, h: c_int, interlaced: bool, rate_x100: u32) {
    let rate = rate_x100 as f64 / 100.0;
    let scan = if interlaced { 'i' } else { 'p' };
    let s = match h {
        2160 => format!("2160{scan}{rate:.0}"),
        1440 => format!("1440{scan}{rate:.0}"),
        1080 => format!("1080{scan}{rate:.0}"),
        720 => format!("720{scan}{rate:.0}"),
        _ => format!("{}x{}{scan}{rate:.0}", w as u32, h as u32),
    };
    snprintf_copy(out, s.as_bytes());
}

// ---------------------------------------------------------------------------
// Card list / invalidation (C: osd_card_invalidate .. osd_position_changed)
// ---------------------------------------------------------------------------

/// C: `osd_card_invalidate`.
pub fn osd_card_invalidate() {
    state_mut().card.cache_key[0] = 0;
}

/// C: `osd_set_cards`.
///
/// # Safety
/// `spec` must be null or a valid NUL-terminated string. Non-UTF-8 specs
/// are lossy-converted (C feeds the raw bytes to the parser; card specs
/// from the Hub are ASCII in practice).
pub unsafe fn osd_set_cards(spec: *const c_char, active: c_int) {
    let spec_str = if spec.is_null() {
        String::new()
    } else {
        // SAFETY: caller contract; CStr requires NUL-terminated.
        unsafe { CStr::from_ptr(spec) }
            .to_string_lossy()
            .into_owned()
    };
    let st = state_mut();
    let count = parse_cards(&spec_str, &mut st.osd_cards) as c_int;
    st.osd_card_count = count;
    if active >= 0 && active < count {
        st.osd_card_active = active;
    } else {
        st.osd_card_active = if count > 0 { 0 } else { -1 };
    }
    if POPUP_OPEN.load(Ordering::Relaxed) && st.popup_kind == OsdPopupKind::Cards {
        st.popup_dirty = true;
    }
    osd_card_invalidate();
}

/// C: `osd_position_changed`.
pub fn osd_position_changed() {
    STATS_DIRTY.store(true, Ordering::Relaxed);
    state_mut().popup_dirty = true;
    osd_card_invalidate();
}

// ---------------------------------------------------------------------------
// Card update (C: osd_card_update)
// ---------------------------------------------------------------------------

/// C: `osd_card_update`.
///
/// # Safety
/// `renderer`/`window` null or valid SDL objects; `chroma_text` null or a
/// valid NUL-terminated string. Single-writer contract.
unsafe fn osd_card_update(
    renderer: *mut SDL_Renderer,
    window: *mut SDL_Window,
    in_w: u32,
    in_h: u32,
    interlaced: bool,
    rate_x100: u32,
    chroma_text: *const c_char,
    audio_ch: u32,
    audio_rate: u32,
) {
    if renderer.is_null() || window.is_null() {
        return;
    }

    // SAFETY: single-writer contract.
    if !unsafe { ensure_fonts() } {
        return;
    }

    let mut win_w: c_int = 0;
    let mut win_h: c_int = 0;
    // SAFETY: window valid per caller contract.
    unsafe { SDL_GetWindowSize(window, &mut win_w, &mut win_h) };
    if win_w <= 0 || win_h <= 0 {
        return;
    }

    {
        let st = state_ref();
        if !st.card.texture.is_null()
            && st.card.cache_key[0] != 0
            && win_w == st.card.viewport_w
            && win_h == st.card.viewport_h
        {
            return;
        }
    }

    let scale = win_h as f32 / 1080.0;
    let mut input_label = [0u8; 32];
    if in_w != 0 && in_h != 0 {
        osd_output_label(
            &mut input_label,
            in_w as c_int,
            in_h as c_int,
            interlaced,
            rate_x100,
        );
    } else {
        snprintf_copy(&mut input_label, b"No signal");
    }
    let title = b"GC573\0";
    let mut audio_ch = audio_ch;
    if audio_ch == 0 {
        audio_ch = 2;
    }
    let mut audio_rate = audio_rate;
    if audio_rate == 0 {
        audio_rate = 48000;
    }
    // C: snprintf(details, sizeof(details), "%s • %s • %u ch %u Hz", ...)
    // — " • " is space + U+2022 (E2 80 A2) + space; buffer char[220].
    let chroma: &[u8] = if !chroma_text.is_null() && unsafe { *chroma_text } != 0 {
        // SAFETY: caller contract; CStr requires NUL-terminated.
        unsafe { CStr::from_ptr(chroma_text) }.to_bytes()
    } else {
        b"YUV"
    };
    let mut details = [0u8; 220];
    {
        let mut v: Vec<u8> = Vec::new();
        v.extend_from_slice(c_bytes(&input_label));
        v.extend_from_slice(b" \xE2\x80\xA2 ");
        v.extend_from_slice(chroma);
        v.extend_from_slice(b" \xE2\x80\xA2 ");
        v.extend_from_slice(format!("{audio_ch} ch {audio_rate} Hz").as_bytes());
        snprintf_copy(&mut details, &v);
    }

    let gain = audio_gain();
    let st = state_ref();
    let snap = OsdSnapshot {
        title: title.as_ptr() as *const c_char,
        details: details.as_ptr() as *const c_char,
        cards: if st.osd_card_count > 0 {
            st.osd_cards.as_ptr()
        } else {
            null()
        },
        card_count: st.osd_card_count,
        active_card_index: st.osd_card_active,
        signal_live: in_w > 0 && in_h > 0,
        show_input: false,
        input_index: -1,
        aspect_index: ASPECT.load(Ordering::Relaxed),
        scale_integer: SCALE_MODE.load(Ordering::Relaxed) == StreamScale::Integer as i32,
        pip: false,
        muted: AUDIO_MUTE_FLAG.load(Ordering::Relaxed) != 0,
        // SAFETY: window valid per caller contract.
        fullscreen: unsafe { osd_window_is_fullscreen(window) },
        recording: RECORDING_FLAG.load(Ordering::Relaxed) != 0,
        stats_active: OSD_ENABLED.load(Ordering::Relaxed),
        interactive: !HEADLESS.load(Ordering::Relaxed),
        hover_action: action_from_i32(HOVER_ACTION.load(Ordering::Relaxed)),
        // C: (int)(gain * 100.0f + 0.5f) — f32 arithmetic, truncating cast.
        volume_pct: (gain * 100.0 + 0.5) as c_int,
    };

    // SAFETY: renderer valid; snap pointers reference locals/state that
    // outlive the call; card textures owned by the OSD module.
    unsafe { everlive_osd_build_card(renderer, &snap, scale, win_w, win_h, &mut state_mut().card) };
}

// ---------------------------------------------------------------------------
// Overlay build / scale (C: osd_build / osd_scale_for_height)
// ---------------------------------------------------------------------------

/// C: `osd_build`.
///
/// # Safety
/// `renderer` null or valid; `text` null or NUL-terminated; `out` null or a
/// valid OsdOverlay whose texture is null or created by the OSD builders.
unsafe fn osd_build(
    renderer: *mut SDL_Renderer,
    scale: c_int,
    text: *const c_char,
    out: *mut OsdOverlay,
) {
    if renderer.is_null() || out.is_null() {
        return;
    }
    // SAFETY: single-writer contract.
    if !unsafe { ensure_fonts() } {
        return;
    }
    // SAFETY: caller contract.
    let out = unsafe { &mut *out };
    // SAFETY: renderer valid; out fields are valid out-pointers.
    if !unsafe {
        everlive_osd_build_text(
            renderer,
            text,
            1080,
            &mut out.texture,
            &mut out.width,
            &mut out.height,
            null_mut(),
        )
    } {
        return;
    }
    out.scale = scale;
    if !text.is_null() {
        // SAFETY: caller contract; CStr requires NUL-terminated.
        snprintf_copy(&mut out.text, unsafe { CStr::from_ptr(text) }.to_bytes());
    }
}

/// C: `osd_scale_for_height`.
fn osd_scale_for_height(win_h: c_int) -> c_int {
    if win_h >= 1800 {
        return 3;
    }
    if win_h >= 1000 {
        return 2;
    }
    1
}

// ---------------------------------------------------------------------------
// Stats readout (C: osd_note_dma_age / stats_append / osd_update)
// ---------------------------------------------------------------------------

/// C: `osd_note_dma_age` — quantise to 0.5 ms with a 1 ms dead band.
pub fn osd_note_dma_age(age_us: u64) {
    let ms = age_us as f64 / 1000.0;
    let mut quantised = (ms * 2.0 + 0.5).floor() / 2.0;
    if quantised < 0.0 {
        quantised = 0.0;
    }
    let st = state_mut();
    if st.osd_dma_ms <= 0.0 || (quantised - st.osd_dma_ms).abs() >= 1.0 {
        st.osd_dma_ms = quantised;
    }
}

/// C: `stats_append` — appends `text` to the fixed `buf` with a
/// " \xC2\xB7 " separator, `snprintf(buf + len, size - len, "%s%s", ...)`
/// truncation semantics.
fn stats_append(buf: &mut [u8], text: &[u8]) {
    if text.is_empty() || buf.is_empty() {
        return;
    }
    let len = c_bytes(buf).len();
    if len >= buf.len() - 1 {
        return;
    }
    let sep: &[u8] = if len > 0 { b" \xC2\xB7 " } else { b"" };
    let avail = buf.len() - len; // C: size - len
    let mut combined: Vec<u8> = Vec::with_capacity(sep.len() + text.len());
    combined.extend_from_slice(sep);
    combined.extend_from_slice(text);
    let n = combined.len().min(avail - 1);
    buf[len..len + n].copy_from_slice(&combined[..n]);
    buf[len + n] = 0;
}

/// C: `osd_update`.
///
/// # Safety
/// `renderer`/`window` null or valid SDL objects; `audio_text`/`hdr_text`/
/// `chroma_text` null or valid NUL-terminated strings. Single-writer
/// contract. Non-UTF-8 label bytes are lossy-converted where the pure core
/// format helpers require `&str` (C feeds raw bytes through; Hub labels are
/// ASCII in practice).
pub unsafe fn osd_update(
    renderer: *mut SDL_Renderer,
    window: *mut SDL_Window,
    in_w: u32,
    in_h: u32,
    out_w: u32,
    out_h: u32,
    interlaced: bool,
    rate_x100: u32,
    fps: f64,
    audio_text: *const c_char,
    audio_ch: u32,
    audio_rate: u32,
    hdr_text: *const c_char,
    chroma_text: *const c_char,
) {
    let _ = audio_text; // C: (void)audio_text;
    if window.is_null() {
        return;
    }

    let signal_live = in_w > 0 && in_h > 0;
    let muted = AUDIO_MUTE_FLAG.load(Ordering::Relaxed) != 0;
    let gain = audio_gain();
    // C: (int)(gain * 100.0f + 0.5f) — f32 arithmetic, truncating cast.
    let vol = (gain * 100.0 + 0.5) as c_int;

    // SAFETY: window valid per caller contract.
    if unsafe { osd_card_active(window) } && quicknav_is_active() {
        // SAFETY: forwarded caller contract.
        unsafe {
            osd_card_update(
                renderer,
                window,
                in_w,
                in_h,
                interlaced,
                rate_x100,
                chroma_text,
                audio_ch,
                audio_rate,
            )
        };
    }

    if !OSD_ENABLED.load(Ordering::Relaxed) {
        let st = state_mut();
        if !st.stats.texture.is_null() {
            // SAFETY: texture created by the OSD builders.
            unsafe { everlive_osd_destroy_stats(&mut st.stats) };
        }
        STATS_HOVER_ACTION.store(osd_action::NONE, Ordering::Relaxed);
        STATS_DIRTY.store(false, Ordering::Relaxed);
        return;
    }

    let now_ms_val = now_ms();
    {
        let st = state_mut();
        if !STATS_DIRTY.load(Ordering::Relaxed)
            && !st.stats.texture.is_null()
            && now_ms_val.wrapping_sub(st.last_hud_ms) < 500
        {
            return;
        }
        st.last_hud_ms = now_ms_val;
    }
    STATS_DIRTY.store(false, Ordering::Relaxed);

    let mut win_w: c_int = 0;
    let mut win_h: c_int = 0;
    // SAFETY: window valid per caller contract.
    unsafe { SDL_GetWindowSize(window, &mut win_w, &mut win_h) };
    let scale = win_h as f32 / 1080.0;

    // C buffer sizes: header[64], row1[384], row2[384], fields[320],
    // fg[128], tag[48].
    let header = c_buf(&format_stats_header(Some("GC573"), -1), 64);
    let row1 = c_buf(
        &format_stats_row1(signal_live, in_w, in_h, out_w, out_h, fps, None),
        384,
    );

    let mut fields = [0u8; 320];
    if signal_live && !hdr_text.is_null() {
        // SAFETY: caller contract; CStr requires NUL-terminated.
        stats_append(&mut fields, unsafe { CStr::from_ptr(hdr_text) }.to_bytes());
    }
    {
        let dma_ms = state_ref().osd_dma_ms;
        if dma_ms > 0.0 {
            // C: snprintf(tag, sizeof(tag), "DMA %.1fms", g_osd_dma_ms)
            let tag = c_buf(&format!("DMA {dma_ms:.1}ms"), 48);
            stats_append(&mut fields, tag.to_bytes());
        }
    }
    let fg = c_buf(&framegen_describe(), 128);
    let fg_bytes = fg.to_bytes();
    if !fg_bytes.is_empty() {
        stats_append(&mut fields, fg_bytes);
    }

    let fields_str = String::from_utf8_lossy(c_bytes(&fields)).into_owned();
    let aspect_str = aspect_name(aspect_from_i32(ASPECT.load(Ordering::Relaxed)));
    let is_int = SCALE_MODE.load(Ordering::Relaxed) == StreamScale::Integer as i32;
    let row2 = c_buf(
        &format_stats_row2(
            signal_live,
            None,
            if aspect_str != "auto" {
                Some(aspect_str)
            } else {
                None
            },
            is_int,
            audio_ch,
            muted,
            vol,
            if fields[0] != 0 {
                Some(fields_str.as_str())
            } else {
                None
            },
        ),
        384,
    );

    if !unsafe { ensure_fonts() } {
        return;
    }

    let max_width = stats_max_width(win_w, state_ref().card.width, scale);
    let hover = action_from_i32(STATS_HOVER_ACTION.load(Ordering::Relaxed));
    // SAFETY: renderer valid per caller contract; strings are live
    // CStrings; stats texture owned by the OSD module.
    unsafe {
        everlive_osd_build_stats(
            renderer,
            header.as_ptr(),
            signal_live,
            row1.as_ptr(),
            row2.as_ptr(),
            max_width,
            hover,
            scale,
            win_w,
            win_h,
            &mut state_mut().stats,
        )
    };
}

// ---------------------------------------------------------------------------
// Rect scaling / hit lookup / effective cards
// (C: osd_scale_rect / osd_card_hit / osd_effective_cards)
// ---------------------------------------------------------------------------

/// C: `osd_scale_rect` — scale a window-space rect to renderer output
/// space. Note C tests `SDL_GetRendererOutputSize(...) < 0` here (unlike
/// the `== 0` test in everlive_osd_render_stats).
///
/// # Safety
/// `renderer` null or a valid SDL_Renderer.
unsafe fn osd_scale_rect(
    dst: &mut OsdRect,
    src: &OsdRect,
    renderer: *mut SDL_Renderer,
    win_w: c_int,
    win_h: c_int,
) {
    let mut out_w: c_int = 0;
    let mut out_h: c_int = 0;

    if src.w <= 0
        || src.h <= 0
        || win_w <= 0
        || win_h <= 0
        || renderer.is_null()
        // SAFETY: renderer valid per caller contract (null checked above).
        || unsafe { SDL_GetRendererOutputSize(renderer, &mut out_w, &mut out_h) } < 0
        || out_w <= 0
        || out_h <= 0
    {
        *dst = *src;
        return;
    }
    dst.x = unsafe { lroundf(src.x as f32 * out_w as f32 / win_w as f32) } as c_int;
    dst.y = unsafe { lroundf(src.y as f32 * out_h as f32 / win_h as f32) } as c_int;
    dst.w = unsafe { lroundf(src.w as f32 * out_w as f32 / win_w as f32) } as c_int;
    dst.h = unsafe { lroundf(src.h as f32 * out_h as f32 / win_h as f32) } as c_int;
}

/// C: `osd_card_hit` — returns a copy of the hitbox (C returns a pointer
/// into `g_card.hits`; the copy is read-only at every call site).
fn osd_card_hit(action: OsdAction) -> Option<OsdHitbox> {
    let st = state_ref();
    // Deviation: C trusts `hit_count <= array size` and would read out of
    // bounds otherwise; Rust clamps the iteration to the array length
    // (same deviation as core `stats_hit`). everlive_osd_build_card always
    // caps hit_count at the array size, so this is unreachable in practice.
    let n = (st.card.hit_count.max(0) as usize).min(st.card.hits.len());
    for hit in st.card.hits.iter().take(n) {
        if hit.action == action {
            return Some(*hit);
        }
    }
    None
}

/// C: `osd_effective_cards` — returns (count, cards pointer, active index).
/// The pointer refers to state storage (or the state's fallback entry) and
/// is only dereferenced during the calling build call, like C.
fn osd_effective_cards() -> (c_int, *const OsdCardEntry, c_int) {
    let st = state_ref();
    if st.osd_card_count > 0 {
        (st.osd_card_count, st.osd_cards.as_ptr(), st.osd_card_active)
    } else {
        (1, &st.fallback_card as *const OsdCardEntry, 0)
    }
}

// ---------------------------------------------------------------------------
// Popup (C: osd_popup_build / osd_render_popup)
// ---------------------------------------------------------------------------

/// C: `osd_popup_build`.
///
/// # Safety
/// `renderer` null or a valid SDL_Renderer. Single-writer contract.
unsafe fn osd_popup_build(renderer: *mut SDL_Renderer, scale: f32) {
    if !POPUP_OPEN.load(Ordering::Relaxed) {
        return;
    }
    {
        let (kind, selected, hover) = {
            let st = state_ref();
            (st.popup_kind, st.popup_selected, st.popup_hover)
        };
        let anchor_action = if kind == OsdPopupKind::Aspect {
            OsdAction::Aspect
        } else if kind == OsdPopupKind::Cards {
            OsdAction::Card
        } else {
            OsdAction::None
        };
        let anchor = if anchor_action != OsdAction::None {
            osd_card_hit(anchor_action)
        } else {
            None
        };
        let min_width = anchor.map_or(0, |h| h.rect.w);
        let mut cards: *const OsdCardEntry = null();
        let mut card_count: c_int = 0;
        if kind == OsdPopupKind::Cards {
            let (count, ptr, _active) = osd_effective_cards();
            cards = ptr;
            card_count = count;
        }
        // SAFETY: renderer valid per caller contract; cards pointer refers
        // to state storage that outlives the call (single-writer contract).
        unsafe {
            everlive_osd_build_popup(
                renderer,
                kind,
                selected,
                hover,
                cards,
                card_count,
                min_width,
                osd_pos_bottom(),
                scale,
                &mut state_mut().popup,
            )
        };
    }
    let st = state_mut();
    st.popup_scale = scale;
    st.popup_dirty = false;
}

/// C: `osd_render_popup`.
///
/// # Safety
/// `renderer` null or a valid SDL_Renderer. Single-writer contract.
unsafe fn osd_render_popup(renderer: *mut SDL_Renderer, win_w: c_int, win_h: c_int, scale: f32) {
    if !POPUP_OPEN.load(Ordering::Relaxed) {
        return;
    }
    {
        let st = state_ref();
        // C: fabsf(g_popup_scale - scale) > 0.001f — f32 arithmetic.
        if st.popup.texture.is_null() || st.popup_dirty || (st.popup_scale - scale).abs() > 0.001 {
            // SAFETY: forwarded caller contract.
            unsafe { osd_popup_build(renderer, scale) };
        }
    }
    let (texture, kind) = {
        let st = state_ref();
        (st.popup.texture, st.popup_kind)
    };
    if texture.is_null() {
        return;
    }
    let action = if kind == OsdPopupKind::Cards {
        OsdAction::Card
    } else {
        OsdAction::Aspect
    };
    let Some(anchor) = osd_card_hit(action) else {
        return;
    };
    let st = state_mut();
    place_popup(
        &mut st.popup_dest,
        &st.popup,
        &st.card_dest,
        &anchor.rect,
        osd_pos_bottom(),
        scale,
        win_w,
        win_h,
    );
    let mut draw = OsdRect::default();
    // SAFETY: renderer valid per caller contract.
    unsafe { osd_scale_rect(&mut draw, &st.popup_dest, renderer, win_w, win_h) };
    // SAFETY: renderer/texture valid; draw converted field-wise.
    unsafe {
        SDL_RenderCopy(
            renderer,
            texture as *mut SDL_Texture,
            null(),
            &to_sdl(&draw),
        )
    };
}

// ---------------------------------------------------------------------------
// Render (C: osd_render / osd_render_tooltip)
// ---------------------------------------------------------------------------

/// C: `osd_render`.
///
/// # Safety
/// `renderer`/`window` null or valid SDL objects. Single-writer contract.
pub unsafe fn osd_render(renderer: *mut SDL_Renderer, window: *mut SDL_Window) {
    if window.is_null() {
        return;
    }

    let mut win_w: c_int = 0;
    let mut win_h: c_int = 0;
    // SAFETY: window valid per caller contract.
    unsafe { SDL_GetWindowSize(window, &mut win_w, &mut win_h) };
    let scale = win_h as f32 / 1080.0;
    // C: g_card.texture used as a bool (non-null).
    let card_visible = unsafe { osd_card_active(window) }
        && quicknav_is_active()
        && !state_ref().card.texture.is_null();
    if card_visible {
        let st = state_mut();
        let mut dst = OsdRect::default();
        place_card(&mut dst, &st.card, osd_pos_bottom(), scale, win_w, win_h);
        st.card_dest = dst;
        let mut draw = OsdRect::default();
        // SAFETY: renderer valid per caller contract.
        unsafe { osd_scale_rect(&mut draw, &dst, renderer, win_w, win_h) };
        let texture = st.card.texture;
        // SAFETY: renderer/texture valid.
        unsafe {
            SDL_RenderCopy(
                renderer,
                texture as *mut SDL_Texture,
                null(),
                &to_sdl(&draw),
            )
        };
    }
    if OSD_ENABLED.load(Ordering::Relaxed) && !state_ref().stats.texture.is_null() {
        let st = state_mut();
        place_stats(
            &mut st.stats_dest,
            &st.stats,
            osd_pos_bottom(),
            Some(&st.card_dest),
            card_visible,
            scale,
            win_w,
            win_h,
        );
        // SAFETY: renderer valid; stats texture owned by the OSD module.
        unsafe { everlive_osd_render_stats(renderer, &st.stats, &st.stats_dest, win_w, win_h) };
    }
    if card_visible {
        // SAFETY: forwarded caller contract.
        unsafe { osd_render_tooltip(renderer, win_w, win_h, scale) };
    }
    if card_visible {
        // SAFETY: forwarded caller contract.
        unsafe { osd_render_popup(renderer, win_w, win_h, scale) };
    }
}

/// C: `osd_render_tooltip` (static in gc573_streamer_osd.c).
///
/// # Safety
/// `renderer` null or a valid SDL_Renderer. Single-writer contract.
unsafe fn osd_render_tooltip(renderer: *mut SDL_Renderer, win_w: c_int, win_h: c_int, scale: f32) {
    let hover = action_from_i32(HOVER_ACTION.load(Ordering::Relaxed));
    if POPUP_OPEN.load(Ordering::Relaxed) || state_ref().volume_dragging || hover == OsdAction::None
    {
        return;
    }
    let Some(anchor) = osd_card_hit(hover) else {
        return;
    };
    let screen = {
        let st = state_ref();
        OsdRect {
            x: st.card_dest.x + anchor.rect.x,
            y: st.card_dest.y + anchor.rect.y,
            w: anchor.rect.w,
            h: anchor.rect.h,
        }
    };
    if hover == OsdAction::Info {
        // SAFETY: renderer valid; card owned by the OSD module.
        if unsafe { everlive_osd_build_details(renderer, &mut state_mut().card, scale) } {
            // SAFETY: renderer valid; screen is a local.
            unsafe {
                everlive_osd_render_details(renderer, &state_ref().card, &screen, win_w, win_h)
            };
        }
        return;
    }
    // SAFETY: renderer valid; card owned by the OSD module.
    if unsafe { everlive_osd_build_tooltip(renderer, &mut state_mut().card, hover, scale) } {
        // SAFETY: renderer valid; screen is a local.
        unsafe { everlive_osd_render_tooltip(renderer, &state_ref().card, &screen, win_w, win_h) };
    }
}

// ---------------------------------------------------------------------------
// Volume / mute / fullscreen / scale actions
// (C: osd_apply_volume .. osd_cycle_scale)
// ---------------------------------------------------------------------------

/// C: `osd_apply_volume`.
fn osd_apply_volume(pct: c_int) {
    // C: sequential early-return ifs; identical for integers.
    let pct = pct.clamp(0, EVERLIVE_OSD_VOLUME_MAX);
    // C: float_to_bits((float)pct / 100.0f) — f32 division.
    AUDIO_GAIN_BITS.store(float_to_bits(pct as f32 / 100.0), Ordering::Relaxed);
    if pct > 0 {
        AUDIO_MUTE_FLAG.store(0, Ordering::Relaxed);
    }
    osd_card_invalidate();
}

/// C: `osd_apply_mute`.
fn osd_apply_mute(muted: bool) {
    AUDIO_MUTE_FLAG.store(if muted { 1 } else { 0 }, Ordering::Relaxed);
    osd_card_invalidate();
}

/// C: `osd_toggle_fullscreen`.
///
/// # Safety
/// `window` must be null or a valid SDL_Window.
unsafe fn osd_toggle_fullscreen(window: *mut SDL_Window) {
    if PARENT_WINID.load(Ordering::Relaxed) != 0 {
        println!("[HUB] TOGGLE_FULLSCREEN");
        let _ = std::io::stdout().flush();
        return;
    }
    // SAFETY: caller contract.
    let flags = unsafe { SDL_GetWindowFlags(window) };
    let enable = (flags & SDL_WINDOW_FULLSCREEN_DESKTOP) == 0;
    // SAFETY: caller contract.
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
    osd_card_invalidate();
}

/// C: `osd_cycle_scale`. The em dash in the title is U+2014 (E2 80 94),
/// hexdump-verified against the C source.
///
/// # Safety
/// `window` must be null or a valid SDL_Window.
unsafe fn osd_cycle_scale(window: *mut SDL_Window) {
    let next = (SCALE_MODE.load(Ordering::Relaxed) + 1) % STREAM_SCALE_COUNT;
    SCALE_MODE.store(next, Ordering::Relaxed);
    let label = if next == StreamScale::Integer as i32 {
        "Integer"
    } else {
        "Bilinear"
    };
    // C: char title[128]; char message[64].
    let title = c_buf(&format!("EverLive \u{2014} Scaling: {label}"), 128);
    let message = c_buf(&format!("Scale: {label}"), 64);
    // SAFETY: caller contract; title is a live CString.
    unsafe { SDL_SetWindowTitle(window, title.as_ptr()) };
    toast_trigger(message.as_ptr());
    osd_card_invalidate();
}

// ---------------------------------------------------------------------------
// Popup open/close (C: osd_open_popup / osd_close_popup)
// ---------------------------------------------------------------------------

/// C: `osd_open_popup`.
fn osd_open_popup(kind: OsdPopupKind) {
    let st = state_mut();
    st.popup_hover = -1;
    st.popup_kind = kind;
    POPUP_OPEN.store(true, Ordering::Relaxed);
    st.popup_dirty = true;
    if kind == OsdPopupKind::Aspect {
        st.popup_selected = ASPECT.load(Ordering::Relaxed);
    }
    // SAFETY: popup texture created by the OSD builders (or null);
    // single-writer contract.
    unsafe { everlive_osd_destroy_popup(&mut st.popup) };
    osd_card_invalidate();
}

/// C: `osd_close_popup`.
pub fn osd_close_popup() {
    let st = state_mut();
    POPUP_OPEN.store(false, Ordering::Relaxed);
    st.volume_dragging = false;
    st.popup_kind = OsdPopupKind::None;
    st.popup_hover = -1;
    // SAFETY: popup texture created by the OSD builders (or null);
    // single-writer contract.
    unsafe { everlive_osd_destroy_popup(&mut st.popup) };
}

// ---------------------------------------------------------------------------
// Hit lookup (C: osd_hit_card_raw .. osd_hit_stats_raw)
// ---------------------------------------------------------------------------

/// C: `osd_hit_card_raw`.
fn osd_hit_card_raw(x: c_int, y: c_int) -> OsdAction {
    let st = state_ref();
    let point = SDL_Point {
        x: x - st.card_dest.x,
        y: y - st.card_dest.y,
    };
    if st.card.texture.is_null() || st.card_dest.w <= 0 {
        return OsdAction::None;
    }
    // Deviation: clamp like [`osd_card_hit`] (C trusts hit_count).
    let n = (st.card.hit_count.max(0) as usize).min(st.card.hits.len());
    for hit in st.card.hits.iter().take(n) {
        if SDL_PointInRect(&point, &to_sdl(&hit.rect)) {
            return hit.action;
        }
    }
    OsdAction::None
}

/// C: `osd_hit_card` (with the `EVERLIVE_OSD_DEBUG` trace).
fn osd_hit_card(x: c_int, y: c_int) -> OsdAction {
    let hit = osd_hit_card_raw(x, y);
    if std::env::var_os("EVERLIVE_OSD_DEBUG").is_some() {
        let st = state_ref();
        let d = &st.card_dest;
        eprintln!(
            "[OSD] click {},{} local={},{} dest={},{} {}x{} gen={} hit={}",
            x,
            y,
            x - d.x,
            y - d.y,
            d.x,
            d.y,
            d.w,
            d.h,
            st.card.generation,
            hit as i32
        );
    }
    hit
}

/// C: `osd_hit_stats_raw`.
fn osd_hit_stats_raw(x: c_int, y: c_int) -> OsdAction {
    let st = state_ref();
    if st.stats.texture.is_null() || st.stats_dest.w <= 0 {
        return OsdAction::None;
    }
    stats_hit(&st.stats, x - st.stats_dest.x, y - st.stats_dest.y)
        .map_or(OsdAction::None, |h| h.action)
}

// ---------------------------------------------------------------------------
// Hover tracking (C: osd_set_stats_hover .. osd_update_hover)
// ---------------------------------------------------------------------------

/// C: `osd_set_stats_hover`.
fn osd_set_stats_hover(action: OsdAction) {
    if STATS_HOVER_ACTION.load(Ordering::Relaxed) == action as i32 {
        return;
    }
    STATS_HOVER_ACTION.store(action as i32, Ordering::Relaxed);
    STATS_DIRTY.store(true, Ordering::Relaxed);
    if std::env::var_os("EVERLIVE_OSD_DEBUG").is_some() {
        eprintln!("[OSD] stats hover={}", action as i32);
    }
}

/// C: `osd_set_hover`.
pub fn osd_set_hover(action: OsdAction) {
    let old = HOVER_ACTION.load(Ordering::Relaxed);
    if old == action as i32 {
        return;
    }
    HOVER_ACTION.store(action as i32, Ordering::Relaxed);
    let visual_old = old != osd_action::NONE && old != osd_action::INFO;
    let visual_new = action != OsdAction::None && action != OsdAction::Info;
    if visual_old || visual_new {
        osd_card_invalidate();
    }
    if std::env::var_os("EVERLIVE_OSD_DEBUG").is_some() {
        eprintln!("[OSD] hover={}", action as i32);
    }
}

/// C: `osd_update_hover`.
///
/// # Safety
/// `window` must be null or a valid SDL_Window. Single-writer contract.
pub unsafe fn osd_update_hover(window: *mut SDL_Window, x: c_int, y: c_int) {
    if window.is_null() || HEADLESS.load(Ordering::Relaxed) || POPUP_OPEN.load(Ordering::Relaxed) {
        osd_set_hover(OsdAction::None);
        osd_set_stats_hover(OsdAction::None);
        return;
    }
    let mut win_w: c_int = 0;
    let mut win_h: c_int = 0;
    // SAFETY: window valid per caller contract (null checked above).
    unsafe { SDL_GetWindowSize(window, &mut win_w, &mut win_h) };
    if win_w <= 0 || win_h <= 0 || x < 0 || y < 0 || x >= win_w || y >= win_h {
        osd_set_hover(OsdAction::None);
        osd_set_stats_hover(OsdAction::None);
        return;
    }
    let scale = win_h as f32 / 1080.0;
    // SAFETY: forwarded caller contract.
    let card_visible = unsafe { osd_card_active(window) }
        && quicknav_is_active()
        && !state_ref().card.texture.is_null();
    if card_visible {
        let st = state_mut();
        place_card(
            &mut st.card_dest,
            &st.card,
            osd_pos_bottom(),
            scale,
            win_w,
            win_h,
        );
    }
    if OSD_ENABLED.load(Ordering::Relaxed) && !state_ref().stats.texture.is_null() {
        let st = state_mut();
        place_stats(
            &mut st.stats_dest,
            &st.stats,
            osd_pos_bottom(),
            Some(&st.card_dest),
            card_visible,
            scale,
            win_w,
            win_h,
        );
    }
    let stats_hit_action =
        if OSD_ENABLED.load(Ordering::Relaxed) && !state_ref().stats.texture.is_null() {
            osd_hit_stats_raw(x, y)
        } else {
            OsdAction::None
        };
    let card_hit = if card_visible {
        osd_hit_card_raw(x, y)
    } else {
        OsdAction::None
    };
    if stats_hit_action != OsdAction::None {
        osd_set_stats_hover(stats_hit_action);
        osd_set_hover(OsdAction::None);
    } else {
        osd_set_stats_hover(OsdAction::None);
        osd_set_hover(card_hit);
    }
}

// ---------------------------------------------------------------------------
// Inline volume drag / popup hover (C: osd_inline_volume_event /
// osd_update_popup_hover)
// ---------------------------------------------------------------------------

/// C: `osd_inline_volume_event`.
fn osd_inline_volume_event(x: c_int, press: bool) {
    let (track, dest_x) = {
        let st = state_ref();
        (st.card.volume_track, st.card_dest.x)
    };
    if track.w <= 0 {
        return;
    }
    let mut rel = x - (dest_x + track.x);
    if rel < 0 {
        rel = 0;
    }
    if rel > track.w {
        rel = track.w;
    }
    // C: int arithmetic — (rel * 100 + track.w / 2) / track.w.
    let pct = (rel * EVERLIVE_OSD_VOLUME_MAX + track.w / 2) / track.w;
    if press {
        state_mut().volume_dragging = true;
    }
    if state_ref().volume_dragging {
        osd_apply_volume(pct);
    }
}

/// C: `osd_update_popup_hover`.
pub fn osd_update_popup_hover(x: c_int, y: c_int) {
    let point = SDL_Point { x, y };
    let mut hover: c_int = -1;

    if !POPUP_OPEN.load(Ordering::Relaxed) {
        let st = state_mut();
        if st.popup_hover != -1 {
            st.popup_hover = -1;
        }
        return;
    }
    {
        let st = state_ref();
        if st.popup_dest.w > 0 && SDL_PointInRect(&point, &to_sdl(&st.popup_dest)) {
            let local = SDL_Point {
                x: x - st.popup_dest.x,
                y: y - st.popup_dest.y,
            };
            if st.popup.kind == OsdPopupKind::Aspect {
                for (i, row) in st.popup.aspect_rows.iter().enumerate() {
                    if SDL_PointInRect(&local, &to_sdl(row)) {
                        hover = i as c_int;
                        break;
                    }
                }
            } else if st.popup.kind == OsdPopupKind::Cards {
                // Deviation: clamp like core `stats_hit` (C trusts
                // card_row_count <= array size).
                let n = (st.popup.card_row_count.max(0) as usize).min(st.popup.card_rows.len());
                for (i, row) in st.popup.card_rows[..n].iter().enumerate() {
                    if SDL_PointInRect(&local, &to_sdl(row)) {
                        hover = i as c_int;
                        break;
                    }
                }
            }
        }
    }
    let st = state_mut();
    if hover != st.popup_hover {
        st.popup_hover = hover;
        st.popup_dirty = true;
    }
}

// ---------------------------------------------------------------------------
// Mouse dispatch (C: osd_handle_mouse)
// ---------------------------------------------------------------------------

/// C: `osd_handle_mouse`.
///
/// # Safety
/// `window`/`event` null or valid SDL objects. Union members are read only
/// under their type tag (`SDL_MOUSEMOTION` -> `motion`, button events ->
/// `button`), mirroring the C original. Single-writer contract.
pub unsafe fn osd_handle_mouse(window: *mut SDL_Window, event: *const SDL_Event) -> bool {
    if window.is_null() || event.is_null() || HEADLESS.load(Ordering::Relaxed) {
        return false;
    }
    // SAFETY: event valid per caller contract (null checked above).
    let ty = unsafe { (*event).type_ };
    // SAFETY: window valid per caller contract.
    let card_mode = unsafe { osd_card_active(window) };
    let card_visible = card_mode && quicknav_is_active() && !state_ref().card.texture.is_null();
    if !card_mode && !(OSD_ENABLED.load(Ordering::Relaxed) && !state_ref().stats.texture.is_null())
    {
        return false;
    }

    if card_mode && ty == SDL_MOUSEMOTION {
        // SAFETY: type tag checked above; motion member is active.
        let m = unsafe { (*event).motion };
        if m.xrel != 0 || m.yrel != 0 {
            quicknav_wake();
        }
    } else if card_mode && ty == SDL_MOUSEBUTTONDOWN {
        quicknav_wake();
    }

    {
        let mut win_w: c_int = 0;
        let mut win_h: c_int = 0;
        // SAFETY: window valid per caller contract.
        unsafe { SDL_GetWindowSize(window, &mut win_w, &mut win_h) };
        if card_visible && win_w > 0 && win_h > 0 {
            let st = state_mut();
            place_card(
                &mut st.card_dest,
                &st.card,
                osd_pos_bottom(),
                win_h as f32 / 1080.0,
                win_w,
                win_h,
            );
        }
    }
    if ty == SDL_MOUSEMOTION {
        // SAFETY: type tag checked above.
        let m = unsafe { (*event).motion };
        // SAFETY: forwarded caller contract.
        unsafe { osd_update_hover(window, m.x, m.y) };
    } else if ty == SDL_MOUSEBUTTONDOWN || ty == SDL_MOUSEBUTTONUP {
        // SAFETY: type tag checked above.
        let b = unsafe { (*event).button };
        // SAFETY: forwarded caller contract.
        unsafe { osd_update_hover(window, b.x, b.y) };
    }
    if POPUP_OPEN.load(Ordering::Relaxed) {
        if ty == SDL_MOUSEMOTION {
            // SAFETY: type tag checked above.
            let m = unsafe { (*event).motion };
            osd_update_popup_hover(m.x, m.y);
        } else if ty == SDL_MOUSEBUTTONDOWN || ty == SDL_MOUSEBUTTONUP {
            // SAFETY: type tag checked above.
            let b = unsafe { (*event).button };
            osd_update_popup_hover(b.x, b.y);
        }
    }

    if ty == SDL_MOUSEBUTTONUP {
        // SAFETY: type tag checked above.
        let b = unsafe { (*event).button };
        if b.button == SDL_BUTTON_LEFT {
            let was_dragging = state_ref().volume_dragging;
            state_mut().volume_dragging = false;
            return was_dragging;
        }
    }
    if ty == SDL_MOUSEMOTION {
        if state_ref().volume_dragging {
            // SAFETY: type tag checked above.
            let m = unsafe { (*event).motion };
            osd_inline_volume_event(m.x, false);
            return true;
        }
        return false;
    }
    if ty == SDL_MOUSEBUTTONDOWN {
        // SAFETY: type tag checked above.
        let b = unsafe { (*event).button };
        if b.button == SDL_BUTTON_RIGHT {
            let action = if card_visible {
                osd_hit_card_raw(b.x, b.y)
            } else {
                OsdAction::None
            };
            if action == OsdAction::Volume {
                let next = AUDIO_MUTE_FLAG.load(Ordering::Relaxed) == 0;
                osd_apply_mute(next);
                toast_str(if next { "Mute: On" } else { "Mute: Off" });
                state_mut().popup_dirty = true;
                return true;
            }
            return false;
        }
    }
    if ty != SDL_MOUSEBUTTONDOWN {
        return false;
    }
    // SAFETY: type tag checked above.
    let b = unsafe { (*event).button };
    if b.button != SDL_BUTTON_LEFT {
        return false;
    }
    let x = b.x;
    let y = b.y;

    if POPUP_OPEN.load(Ordering::Relaxed) {
        // Window-space first; popup internals use local space.
        let point = SDL_Point { x, y };
        let popup_dest = state_ref().popup_dest;
        if popup_dest.w > 0 && SDL_PointInRect(&point, &to_sdl(&popup_dest)) {
            let local = SDL_Point {
                x: x - popup_dest.x,
                y: y - popup_dest.y,
            };
            let kind = state_ref().popup.kind;
            if kind == OsdPopupKind::Cards {
                let (row_count, rows, card_count, active, cards) = {
                    let st = state_ref();
                    (
                        st.popup.card_row_count,
                        st.popup.card_rows,
                        st.osd_card_count,
                        st.osd_card_active,
                        st.osd_cards,
                    )
                };
                // C: i < g_popup.card_row_count && i < g_osd_card_count.
                // Deviation: additionally clamped to the array lengths
                // (C would read out of bounds on corrupt state).
                let n = (row_count.max(0) as usize)
                    .min(rows.len())
                    .min(card_count.max(0) as usize);
                for i in 0..n {
                    if SDL_PointInRect(&local, &to_sdl(&rows[i])) {
                        if i as c_int != active && cards[i].id[0] != 0 {
                            let id = c_bytes(&cards[i].id);
                            // Byte-exact printf("[HUB] SWITCH_CARD %s\n", id).
                            let stdout = std::io::stdout();
                            let mut out = stdout.lock();
                            let _ = out.write_all(b"[HUB] SWITCH_CARD ");
                            let _ = out.write_all(id);
                            let _ = out.write_all(b"\n");
                            let _ = out.flush();
                            let label = if cards[i].short_label[0] != 0 {
                                c_bytes(&cards[i].short_label)
                            } else {
                                id
                            };
                            // C: char msg[96];
                            // snprintf(msg, sizeof(msg), "Switching to %s...", label)
                            let mut msg: Vec<u8> = Vec::new();
                            msg.extend_from_slice(b"Switching to ");
                            msg.extend_from_slice(label);
                            msg.extend_from_slice(b"...");
                            let n = msg.len().min(95);
                            let msg_c =
                                CString::new(&msg[..n]).expect("card label has no interior NUL");
                            toast_trigger(msg_c.as_ptr());
                        }
                        break;
                    }
                }
                osd_close_popup();
            } else if kind == OsdPopupKind::Aspect {
                const NAMES: [&str; 4] = ["Auto", "16:9", "4:3", "Stretch"];
                let rows = state_ref().popup.aspect_rows;
                for (i, row) in rows.iter().enumerate() {
                    if SDL_PointInRect(&local, &to_sdl(row)) {
                        ASPECT.store(i as i32, Ordering::Relaxed);
                        // C: char msg[64]; snprintf(msg, sizeof(msg), "Aspect: %s", ...)
                        let msg = c_buf(&format!("Aspect: {}", NAMES[i]), 64);
                        toast_trigger(msg.as_ptr());
                        osd_card_invalidate();
                        break;
                    }
                }
                osd_close_popup();
            }
            return true;
        }
        osd_close_popup();
    }

    let stats_action =
        if OSD_ENABLED.load(Ordering::Relaxed) && !state_ref().stats.texture.is_null() {
            osd_hit_stats_raw(x, y)
        } else {
            OsdAction::None
        };
    if stats_action != OsdAction::None {
        if stats_action == OsdAction::StatsClose {
            OSD_ENABLED.store(false, Ordering::Relaxed);
            // SAFETY: stats texture created by the OSD builders (or null).
            unsafe { everlive_osd_destroy_stats(&mut state_mut().stats) };
            STATS_HOVER_ACTION.store(osd_action::NONE, Ordering::Relaxed);
            STATS_DIRTY.store(true, Ordering::Relaxed);
            osd_card_invalidate();
            toast_str("Performance HUD: Off");
        }
        return true;
    }
    let action = if card_visible {
        osd_hit_card(x, y)
    } else {
        OsdAction::None
    };
    if b.clicks >= 2 && action == OsdAction::None {
        // SAFETY: forwarded caller contract.
        unsafe { osd_toggle_fullscreen(window) };
        toast_str("Fullscreen toggled");
        return true;
    }
    match action {
        OsdAction::Card => {
            if POPUP_OPEN.load(Ordering::Relaxed) && state_ref().popup.kind == OsdPopupKind::Cards {
                osd_close_popup();
            } else {
                let (_, _, active) = osd_effective_cards();
                state_mut().popup_selected = active;
                osd_open_popup(OsdPopupKind::Cards);
            }
        }
        OsdAction::Aspect => osd_open_popup(OsdPopupKind::Aspect),
        OsdAction::Scale => {
            // SAFETY: forwarded caller contract.
            unsafe { osd_cycle_scale(window) }
        }
        OsdAction::Volume => osd_inline_volume_event(x, true),
        OsdAction::Mute => {
            let next = AUDIO_MUTE_FLAG.load(Ordering::Relaxed) == 0;
            osd_apply_mute(next);
            toast_str(if next { "Mute: On" } else { "Mute: Off" });
        }
        OsdAction::Fullscreen => {
            // SAFETY: forwarded caller contract.
            unsafe { osd_toggle_fullscreen(window) };
            toast_str("Fullscreen toggled");
        }
        OsdAction::Record => {
            println!("[HUB] TOGGLE_RECORD");
            let _ = std::io::stdout().flush();
        }
        OsdAction::Stats => {
            let cur = OSD_ENABLED.load(Ordering::Relaxed);
            OSD_ENABLED.store(!cur, Ordering::Relaxed);
            STATS_HOVER_ACTION.store(osd_action::NONE, Ordering::Relaxed);
            STATS_DIRTY.store(true, Ordering::Relaxed);
            toast_str(if !cur {
                "Performance HUD: On"
            } else {
                "Performance HUD: Off"
            });
            osd_card_invalidate();
        }
        OsdAction::Hide => {
            quicknav_hide();
            toast_str("Quick Nav: hidden");
            println!("[OSD] Quick Nav: off");
            let _ = std::io::stdout().flush();
        }
        _ => {}
    }
    action != OsdAction::None
}

// ---------------------------------------------------------------------------
// F1 help overlay (C: g_help_text / help_render)
// ---------------------------------------------------------------------------

/// C: `g_help_text` — exact string, NUL-terminated for the `osd_build`
/// call (C string literal concatenation).
const G_HELP_TEXT: &[u8] = concat!(
    "EVERLIVE HOTKEYS\n",
    "F11 / F    Fullscreen\n",
    "1 / L      Scaling (Fit / Integer)\n",
    "G          Frame Generation (Off / 60->120 / 30->60)\n",
    "A          Aspect Ratio (Auto/16:9/4:3/Stretch)\n",
    "H          HDR Filmic Tonemap Toggle\n",
    "Up / Down  Volume Up / Down (5%) [or + / -]\n",
    "M          Audio Mute Toggle\n",
    "P          OSD Position (TR/BR/BL/TL)\n",
    "Tab / I    OSD Performance Overlay Toggle\n",
    "O          Quick Navigation Bar Toggle\n",
    "F1 / ?     Close Help Overlay\n",
    "Esc / Q    Quit Streamer",
    "\0"
)
.as_bytes();

/// C: `help_render`.
///
/// # Safety
/// `renderer`/`window` null or valid SDL objects (null checks below are
/// defensive; C relies on the caller contract). Single-writer contract.
pub unsafe fn help_render(renderer: *mut SDL_Renderer, window: *mut SDL_Window) {
    if !HELP_OVERLAY.load(Ordering::Relaxed) || renderer.is_null() || window.is_null() {
        return;
    }
    let mut win_w: c_int = 0;
    let mut win_h: c_int = 0;
    // SAFETY: window valid per caller contract (null checked above).
    unsafe { SDL_GetWindowSize(window, &mut win_w, &mut win_h) };
    if win_w <= 0 || win_h <= 0 {
        return;
    }
    let scale = osd_scale_for_height(win_h);
    {
        let st = state_ref();
        if scale != st.help.scale || c_bytes(&st.help.text) != &G_HELP_TEXT[..G_HELP_TEXT.len() - 1]
        {
            // SAFETY: renderer valid per caller contract; G_HELP_TEXT is a
            // static NUL-terminated string.
            unsafe {
                osd_build(
                    renderer,
                    scale,
                    G_HELP_TEXT.as_ptr() as *const c_char,
                    &mut state_mut().help,
                )
            };
        }
    }
    let st = state_ref();
    if st.help.texture.is_null() {
        return;
    }
    let mut dst = SDL_Rect {
        x: (win_w - st.help.width) / 2,
        y: (win_h - st.help.height) / 2,
        w: st.help.width,
        h: st.help.height,
    };
    if dst.x < 0 {
        dst.x = 0;
    }
    if dst.y < 0 {
        dst.y = 0;
    }
    // C renders the help overlay directly in window space (no
    // osd_scale_rect), unlike the card/popup paths.
    // SAFETY: renderer/texture valid per caller contract.
    unsafe { SDL_RenderCopy(renderer, st.help.texture as *mut SDL_Texture, null(), &dst) };
}

// ---------------------------------------------------------------------------
// Toasts (C: toast_trigger_tone / toast_trigger / toast_render)
// ---------------------------------------------------------------------------

/// C: `toast_trigger_tone`.
fn toast_trigger_tone(msg: *const c_char, tone: OsdTone) {
    if msg.is_null() {
        return;
    }
    // SAFETY: caller contract; CStr requires NUL-terminated.
    let bytes = unsafe { CStr::from_ptr(msg) }.to_bytes();
    if bytes.is_empty() {
        return;
    }
    let st = state_mut();
    snprintf_copy(&mut st.toast_text, bytes);
    st.toast_tone = tone;
    // C: clock_gettime(CLOCK_MONOTONIC) + sec*1000 + nsec/1000000 + 2500,
    // which is exactly now_ms() + 2500 (integer-division property).
    st.toast_until_ms = now_ms().wrapping_add(2500);
}

/// C: `toast_trigger`.
pub fn toast_trigger(msg: *const c_char) {
    toast_trigger_tone(msg, OsdTone::Neutral);
}

/// Internal convenience wrapper around [`toast_trigger`] for Rust string
/// literals. Byte-equivalent to the C call sites: C formats into a fixed
/// buffer (64/96 bytes) and `toast_trigger` then copies into
/// `g_toast_text[64]`; truncation composes as min(63, min(N, len)) =
/// min(63, len), so passing the untruncated string yields the same final
/// `g_toast_text` bytes.
fn toast_str(msg: &str) {
    let c = CString::new(msg).expect("toast message has no interior NUL");
    toast_trigger(c.as_ptr());
}

/// C: `toast_render`.
///
/// # Safety
/// `renderer`/`window` null or valid SDL objects (null checks below are
/// defensive; C relies on the caller contract). Single-writer contract.
pub unsafe fn toast_render(renderer: *mut SDL_Renderer, window: *mut SDL_Window) {
    if POPUP_OPEN.load(Ordering::Relaxed) {
        return;
    }
    if renderer.is_null() || window.is_null() {
        return;
    }
    if state_ref().toast_text[0] == 0 {
        return;
    }
    let now = now_ms();
    if now >= state_ref().toast_until_ms {
        return;
    }
    let mut win_w: c_int = 0;
    let mut win_h: c_int = 0;
    // SAFETY: window valid per caller contract (null checked above).
    unsafe { SDL_GetWindowSize(window, &mut win_w, &mut win_h) };
    if win_w <= 0 || win_h <= 0 {
        return;
    }
    let scale = osd_scale_for_height(win_h);
    // C: (int)((float)win_h / 1080.0f * 1000.0f + 0.5f) — f32, left-to-right.
    let scale_key = (win_h as f32 / 1080.0 * 1000.0 + 0.5) as c_int;

    let cache_hit = {
        let st = state_ref();
        !st.toast.texture.is_null()
            && st.toast_scale == scale_key
            && c_bytes(&st.toast.text) == c_bytes(&st.toast_text)
    };
    if !cache_hit {
        // Copy to a local so the build call does not alias the state it
        // writes (C passes the global directly; build_toast only reads
        // the text, so the copy is behavior-identical).
        let (local, tone) = {
            let st = state_ref();
            let mut local = [0u8; 64];
            local.copy_from_slice(&st.toast_text);
            (local, st.toast_tone)
        };
        let st = state_mut();
        // SAFETY: renderer valid per caller contract; `local` is a live
        // NUL-padded buffer; out-pointers refer to disjoint state fields.
        if !unsafe {
            everlive_osd_build_toast(
                renderer,
                local.as_ptr() as *const c_char,
                tone,
                win_h,
                &mut st.toast.texture,
                &mut st.toast.width,
                &mut st.toast.height,
                &mut st.toast_scale,
            )
        } {
            return;
        }
        st.toast.scale = scale;
        snprintf_copy(&mut st.toast.text, c_bytes(&local));
    }

    let st = state_ref();
    if st.toast.texture.is_null() {
        return;
    }
    let mut dst = SDL_Rect {
        x: (win_w - st.toast.width) / 2,
        y: 0,
        w: st.toast.width,
        h: st.toast.height,
    };
    // C: f32 left-to-right, then clamped.
    let mut gap =
        (EVERLIVE_OSD_NOTIFY_GAP * EVERLIVE_OSD_HUB_SCALE * win_h as f32 / 1080.0 + 0.5) as c_int;
    let mut edge =
        (EVERLIVE_OSD_BAR_PAD_X * EVERLIVE_OSD_HUB_SCALE * win_h as f32 / 1080.0 + 0.5) as c_int;
    if gap < 6 {
        gap = 6;
    }
    if edge < 8 {
        edge = 8;
    }
    let bottom = osd_pos_bottom();
    if OSD_ENABLED.load(Ordering::Relaxed) && !st.stats.texture.is_null() && st.stats_dest.h > 0 {
        dst.y = if bottom {
            st.stats_dest.y - dst.h - gap
        } else {
            st.stats_dest.y + st.stats_dest.h + gap
        };
    } else if unsafe { osd_card_active(window) } && quicknav_is_active() && st.card_dest.h > 0 {
        dst.y = if bottom {
            st.card_dest.y - dst.h - gap
        } else {
            st.card_dest.y + st.card_dest.h + gap
        };
    } else {
        dst.y = if bottom { win_h - dst.h - edge } else { edge };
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
    // C renders the toast directly in window space (no osd_scale_rect).
    // SAFETY: renderer/texture valid per caller contract.
    unsafe { SDL_RenderCopy(renderer, st.toast.texture as *mut SDL_Texture, null(), &dst) };
}

// ---------------------------------------------------------------------------
// Differential-harness hooks (mirrors the `*_for_test` pattern in led.rs)
// ---------------------------------------------------------------------------

/// Test hook wrapping the private [`osd_output_label`] for the
/// `/tmp/strmdiff` differential harness.
#[doc(hidden)]
pub fn osd_output_label_for_test(
    out: &mut [u8],
    w: c_int,
    h: c_int,
    interlaced: bool,
    rate_x100: u32,
) {
    osd_output_label(out, w, h, interlaced, rate_x100);
}

/// Test hook wrapping the private [`osd_scale_for_height`].
#[doc(hidden)]
pub fn osd_scale_for_height_for_test(win_h: c_int) -> c_int {
    osd_scale_for_height(win_h)
}

/// Test hook wrapping the private [`stats_append`].
#[doc(hidden)]
pub fn stats_append_for_test(buf: &mut [u8], text: &[u8]) {
    stats_append(buf, text);
}
