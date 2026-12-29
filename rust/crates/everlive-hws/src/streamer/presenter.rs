// SPDX-License-Identifier: GPL-2.0-only
//! SDL2 window presenter for the HWS UHD streamer.
//!
//! Port of the `#ifdef HAVE_SDL2` parts of
//! `tools/openhws-userd/src/hws_user_streamer.c`: X11 embedding
//! (embed_attach/embed_sync), the OSD card/stats/popup/toast rendering,
//! mouse and keyboard handling, the pointer poller for embedded mode, and
//! the run_window present loop.
//!
//! Threading: every function here runs on the **main thread** (the C code
//! accesses its globals from the main loop, the event handlers and
//! apply_cmd — all main-thread). All mutable presenter state lives in one
//! [`Presenter`] behind [`PRESENTER`]; methods take `&mut Presenter` and
//! only the outermost entry points lock, so the lock is never held across
//! `poll_ipc`/`apply_cmd` (which lock it themselves per command).
//!
//! Lock ordering (deadlock-free): PRESENTER → TOAST (mod.rs) only.
//! mod.rs never locks PRESENTER while holding TOAST.
//!
//! The SDL audio device id lives in mod.rs as an AtomicU32 because the
//! capture thread reads it in audio_packet (C reads g_audio_dev unlocked
//! there; the atomic makes that race-free).

use std::ffi::{c_int, c_void, CString};
use std::sync::Mutex;

use everlive_core::osd::{
    self, OsdAction, OsdCard, OsdCardEntry, OsdPopup, OsdPopupKind, OsdRect, OsdSnapshot, OsdStats,
    OsdTone, EVERLIVE_OSD_MAX_CARDS, EVERLIVE_OSD_NOTIFY_GAP,
};
use everlive_osd::osd_render::{
    everlive_osd_available, everlive_osd_build_card, everlive_osd_build_details,
    everlive_osd_build_popup, everlive_osd_build_stats, everlive_osd_build_toast,
    everlive_osd_build_tooltip, everlive_osd_destroy_card, everlive_osd_destroy_popup,
    everlive_osd_destroy_stats, everlive_osd_init, everlive_osd_render_details,
    everlive_osd_render_stats, everlive_osd_render_tooltip,
};
use everlive_osd::sdl_ffi::*;
use everlive_osd::x11_ffi::*;

use super::{gain_load, gain_store, muted_load, muted_store};
use super::{
    now_ms, toast, ASPECT, DEFAULT_WINDOW_H, DEFAULT_WINDOW_W, FULLSCREEN, HEADLESS, OSD, OSD_POS,
    OSD_VOLUME_MAX, PARENT_WINID, PLAY_AUDIO, QUIT, RECORDING, SCALE_INTEGER, STREAMER_MODE, VSYNC,
    WINDOW_TITLE,
};
use crate::capture::{HwsCapture, HwsCaptureStatus, HwsFrameRef};
use crate::ipc::{HWS_IPC_OSD_BOTTOM, HWS_IPC_OSD_MODE_CARD, HWS_IPC_OSD_MODE_COMPACT};
use crate::regs::{HWS_AUDIO_CHANNELS, HWS_AUDIO_RATE};

extern "C" {
    /// C `lroundf`/`lround` (round half away from zero) — not in the libc
    /// crate; declared here to match the C presenter's rect math exactly.
    fn lroundf(x: f32) -> libc::c_long;
    fn lround(x: f64) -> libc::c_long;
}

/// C `EVERLIVE_OSD_BAR_PAD_X` (everlive_osd.h theme).
const BAR_PAD_X: f32 = osd::EVERLIVE_OSD_BAR_PAD_X;

/// SDL version the C code builds against (ground truth: SDL 2.32.76,
/// verified by the gc573 port with a C ground-truth program); SDL versions
/// the headers differently rejects SDL_GetWindowWMInfo.
fn sdl_version() -> SDL_version {
    SDL_version {
        major: 2,
        minor: 32,
        patch: 76,
    }
}

/// Zero-initialized `SDL_SysWMinfo` with the version field set — mirrors
/// C's `SDL_SysWMinfo info; SDL_VERSION(&info.version);`.
fn syswm_info() -> SDL_SysWMinfo {
    SDL_SysWMinfo {
        version: sdl_version(),
        subsystem: 0,
        info: SDL_SysWMinfoUnion { padding: [0; 64] },
    }
}

/// C `x11_ignore_error`.
unsafe extern "C" fn x11_ignore_error(_dpy: *mut Display, _ev: *mut XErrorEvent) -> c_int {
    0
}

/// All main-thread presenter state (C file-scope globals of the
/// `#ifdef HAVE_SDL2` section plus the quicknav/toast-texture state).
pub struct Presenter {
    /* Quicknav (C: g_quicknav_wake_ms, g_quicknav_enabled, g_quicknav_forced) */
    pub quicknav_wake_ms: u64,
    pub quicknav_enabled: bool,
    pub quicknav_forced: bool,
    last_cursor_state: i32,

    /* Toast texture cache (C: g_toast_texture, g_toast_built[128],
     * g_toast_w/h/scale, g_toast_built_tone) — the toast TEXT state lives
     * in mod.rs (TOAST mutex). */
    toast_texture: *mut c_void,
    toast_built: [u8; 128],
    toast_w: c_int,
    toast_h: c_int,
    toast_scale: c_int,
    toast_built_tone: OsdTone,

    /* OSD card (C: g_card, g_card_dest) */
    pub card: OsdCard,
    pub card_dest: OsdRect,

    /* Stats overlay (C: g_stats, g_stats_dest, g_stats_hover_action,
     * g_stats_dirty, g_stats_built_ms) */
    pub stats: OsdStats,
    pub stats_dest: OsdRect,
    pub stats_hover_action: OsdAction,
    pub stats_dirty: bool,
    stats_built_ms: u64,

    /* Popup (C: g_popup, g_popup_dest, g_popup_open, g_volume_dragging,
     * g_popup_dirty, g_popup_kind, g_popup_selected, g_popup_hover,
     * g_popup_scale) */
    pub popup: OsdPopup,
    pub popup_dest: OsdRect,
    pub popup_open: bool,
    pub volume_dragging: bool,
    pub popup_dirty: bool,
    pub popup_kind: OsdPopupKind,
    pub popup_selected: c_int,
    pub popup_hover: c_int,
    popup_scale: f32,

    /* Hover (C: g_hover_action) */
    pub hover_action: OsdAction,

    /* OSD cards (C: g_osd_cards, g_osd_card_count, g_osd_card_active,
     * g_osd_font_attempted) */
    pub osd_cards: [OsdCardEntry; EVERLIVE_OSD_MAX_CARDS],
    pub osd_card_count: usize,
    pub osd_card_active: c_int,
    osd_font_attempted: bool,

    /* X11 embedding (C: g_embed_w/h, g_embed_sync_ms, g_embed_mouse_down,
     * g_embed_click_ms/x/y) */
    embed_w: c_int,
    embed_h: c_int,
    embed_sync_ms: u64,
    embed_mouse_down: bool,
    embed_click_ms: u64,
    embed_click_x: c_int,
    embed_click_y: c_int,

    /* Pointer-poll throttle + last-position tracking
     * (C: statics in hws_poll_pointer) */
    embed_poll_ms: u64,
    last_local_x: c_int,
    last_local_y: c_int,
}

// SAFETY: every field is only ever accessed from the main thread under the
// PRESENTER mutex (the capture thread never touches presenter state; the
// SDL audio device id is a separate atomic in mod.rs). The raw texture
// pointers are SDL objects created and destroyed on this same thread.
unsafe impl Send for Presenter {}

impl Presenter {
    fn new() -> Self {
        Presenter {
            quicknav_wake_ms: 0,
            quicknav_enabled: true,
            quicknav_forced: false,
            last_cursor_state: -1,
            toast_texture: std::ptr::null_mut(),
            toast_built: [0; 128],
            toast_w: 0,
            toast_h: 0,
            toast_scale: 0,
            toast_built_tone: OsdTone::Neutral,
            card: OsdCard::default(),
            card_dest: OsdRect::default(),
            stats: OsdStats::default(),
            stats_dest: OsdRect::default(),
            stats_hover_action: OsdAction::None,
            stats_dirty: true,
            stats_built_ms: 0,
            popup: OsdPopup::default(),
            popup_dest: OsdRect::default(),
            popup_open: false,
            volume_dragging: false,
            popup_dirty: false,
            popup_kind: OsdPopupKind::None,
            popup_selected: 0,
            popup_hover: -1,
            popup_scale: 0.0,
            hover_action: OsdAction::None,
            osd_cards: std::array::from_fn(|_| OsdCardEntry::default()),
            osd_card_count: 0,
            osd_card_active: -1,
            osd_font_attempted: false,
            embed_w: 0,
            embed_h: 0,
            embed_sync_ms: 0,
            embed_mouse_down: false,
            embed_click_ms: 0,
            embed_click_x: 0,
            embed_click_y: 0,
            embed_poll_ms: 0,
            last_local_x: -1,
            last_local_y: -1,
        }
    }

    /* ---- Quicknav (C: quicknav_wake/force/hide/is_active/tick) ---- */

    fn quicknav_wake(&mut self) {
        if !self.quicknav_enabled {
            return;
        }
        self.quicknav_wake_ms = now_ms();
    }

    fn quicknav_force(&mut self) {
        self.quicknav_enabled = true;
        self.quicknav_forced = true;
        self.quicknav_wake();
    }

    fn quicknav_hide(&mut self) {
        self.quicknav_enabled = false;
        self.quicknav_forced = false;
        self.quicknav_wake_ms = 0;
        self.popup_open = false;
        self.volume_dragging = false;
        self.popup_kind = OsdPopupKind::None;
        self.popup_hover = -1;
        self.hover_action = OsdAction::None;
        self.stats_hover_action = OsdAction::None;
        self.stats_dirty = true;
    }

    fn quicknav_is_active(&self) -> bool {
        if !self.quicknav_enabled {
            return false;
        }
        if self.popup_open || self.volume_dragging || self.hover_action != OsdAction::None {
            return true;
        }
        now_ms().wrapping_sub(self.quicknav_wake_ms) < 3000
    }

    fn quicknav_tick(&mut self) {
        if self.quicknav_forced && !self.quicknav_is_active() {
            self.quicknav_forced = false;
        }
    }

    /// Public entry for mod.rs's `quicknav_tick` wrapper.
    pub fn quicknav_tick_pub(&mut self) {
        self.quicknav_tick();
    }

    /// C `quicknav_sync_cursor` (SDL_ShowCursor on change).
    fn quicknav_sync_cursor(&mut self) {
        if PARENT_WINID.load(std::sync::atomic::Ordering::SeqCst) != 0 {
            return;
        }
        let show = if self.quicknav_is_active() || self.stats_hover_action != OsdAction::None {
            SDL_ENABLE
        } else {
            SDL_DISABLE
        };
        if show != self.last_cursor_state {
            // SAFETY: SDL_ShowCursor takes a plain toggle value.
            unsafe { SDL_ShowCursor(show) };
            self.last_cursor_state = show;
        }
    }

    /* ---- Card / stats / popup invalidation ---- */

    /// C `hws_card_invalidate`.
    pub fn card_invalidate(&mut self) {
        self.card.cache_key[0] = 0;
    }

    /// C `hws_ensure_osd_fonts`.
    fn ensure_osd_fonts(&mut self) -> bool {
        if !everlive_osd_available() && !self.osd_font_attempted {
            self.osd_font_attempted = true;
            // SAFETY: one-time global init, called from the main thread.
            unsafe { everlive_osd_init() };
        }
        everlive_osd_available()
    }
}

/// The global presenter state (main-thread only; see the Send impl).
/// Initialized lazily because `Presenter::new()` is not const (MSRV 1.75:
/// no `LazyLock`).
static PRESENTER_CELL: std::sync::OnceLock<Mutex<Presenter>> = std::sync::OnceLock::new();

fn presenter_cell() -> &'static Mutex<Presenter> {
    PRESENTER_CELL.get_or_init(|| Mutex::new(Presenter::new()))
}

/// Run `f` with the presenter state locked.
pub fn with<R>(f: impl FnOnce(&mut Presenter) -> R) -> R {
    let mut g = presenter_cell().lock().unwrap_or_else(|e| e.into_inner());
    f(&mut g)
}

/* ------------------------------------------------------------------ */
/* Entry points used from mod.rs (they lock PRESENTER themselves)      */
/* ------------------------------------------------------------------ */

/// C `quicknav_wake` (mod.rs wrapper).
pub fn quicknav_wake() {
    with(|p| p.quicknav_wake());
}

/// C `quicknav_force` (mod.rs wrapper).
pub fn quicknav_force() {
    with(|p| p.quicknav_force());
}

/// C `quicknav_hide` (mod.rs wrapper).
pub fn quicknav_hide() {
    with(|p| p.quicknav_hide());
}

/// C `quicknav_is_active` (mod.rs wrapper).
pub fn quicknav_is_active() -> bool {
    with(|p| p.quicknav_is_active())
}

/// C `hws_card_invalidate` (mod.rs wrapper).
pub fn card_invalidate() {
    with(|p| p.card_invalidate());
}

/// C `apply_cmd`'s HWS_IPC_CMD_OSD_CARDS body (HAVE_SDL2 only in C).
pub fn apply_osd_cards() {
    with(|p| {
        let mut spec = [0u8; 1024];
        let mut active: i32 = -1;
        crate::ipc::ipc_copy_osd_cards(&mut spec, &mut active);
        let spec_str = super::buf_str_pub(&spec);
        let count = osd::parse_cards(spec_str, &mut p.osd_cards);
        p.osd_card_count = count;
        p.osd_card_active = if active >= 0 && (active as usize) < count {
            active
        } else if count > 0 {
            0
        } else {
            -1
        };
        if p.popup_open && p.popup_kind == OsdPopupKind::Cards {
            p.popup_dirty = true;
        }
        p.card_invalidate();
    });
}

/* ------------------------------------------------------------------ */
/* X11 embedding (C: embed_info / embed_attach / embed_sync)           */
/* ------------------------------------------------------------------ */

/// C `embed_info`: resolve the SDL window's X11 display and window id.
unsafe fn embed_info(w: *mut SDL_Window) -> Option<(*mut Display, Window)> {
    let mut info = syswm_info();
    // SAFETY: w is a live SDL window; info is a valid out-pointer.
    if unsafe { SDL_GetWindowWMInfo(w, &mut info) } == 0 || info.subsystem != SDL_SYSWM_X11 {
        return None;
    }
    // SAFETY: subsystem checked above; the x11 union member is active.
    let dpy = unsafe { info.info.x11.display } as *mut Display;
    // SAFETY: same union member.
    let win = unsafe { info.info.x11.window } as Window;
    Some((dpy, win))
}

/// C `embed_attach` (X11 build).
unsafe fn embed_attach(p: &mut Presenter, w: *mut SDL_Window) -> bool {
    let parent_winid = PARENT_WINID.load(std::sync::atomic::Ordering::SeqCst);
    if parent_winid == 0 {
        return true;
    }
    let Some((dpy, this)) = (unsafe { embed_info(w) }) else {
        eprintln!("[HWS-USER][WARN] --parent-winid needs SDL on X11");
        return false;
    };
    let parent = parent_winid as Window;
    // SAFETY: dpy is SDL's live display connection.
    let old = unsafe { XSetErrorHandler(Some(x11_ignore_error)) };
    let mut attr: XWindowAttributes = unsafe { std::mem::zeroed() };
    // SAFETY: dpy live; parent comes from the Hub handshake; attr valid out.
    if unsafe { XGetWindowAttributes(dpy, parent, &mut attr) } == 0 {
        // SAFETY: restore the previous handler.
        unsafe { XSetErrorHandler(old) };
        eprintln!(
            "[HWS-USER][WARN] embedded parent X11 window 0x{:x} unavailable",
            parent_winid
        );
        return false;
    }
    if attr.width > 1 && attr.height > 1 {
        p.embed_w = attr.width;
        p.embed_h = attr.height;
    } else {
        p.embed_w = DEFAULT_WINDOW_W as c_int;
        p.embed_h = DEFAULT_WINDOW_H as c_int;
    }
    // SAFETY: dpy live; `this` is the SDL window's X11 id.
    unsafe {
        XAddToSaveSet(dpy, this);
        XReparentWindow(dpy, this, parent, 0, 0);
        XMoveResizeWindow(dpy, this, 0, 0, p.embed_w as u32, p.embed_h as u32);
        SDL_SetWindowSize(w, p.embed_w, p.embed_h);
        // Keep pointer events on the child so the OSD card stays clickable.
        SDL_ShowWindow(w);
        XMapRaised(dpy, this);
        XSync(dpy, 0);
        XSetErrorHandler(old);
    }
    p.embed_sync_ms = now_ms();
    println!(
        "[HWS-USER] embedded into X11 window 0x{:x} ({}x{})",
        parent_winid, p.embed_w, p.embed_h
    );
    true
}

/// C `embed_sync` (X11 build).
unsafe fn embed_sync(p: &mut Presenter, w: *mut SDL_Window) {
    let parent_winid = PARENT_WINID.load(std::sync::atomic::Ordering::SeqCst);
    if parent_winid == 0 || now_ms().wrapping_sub(p.embed_sync_ms) < 25 {
        return;
    }
    let Some((dpy, this)) = (unsafe { embed_info(w) }) else {
        return;
    };
    p.embed_sync_ms = now_ms();
    let parent = parent_winid as Window;
    // SAFETY: dpy is SDL's live display connection.
    let old = unsafe { XSetErrorHandler(Some(x11_ignore_error)) };
    let mut root: Window = 0;
    let mut cur: Window = 0;
    let mut kids: *mut Window = std::ptr::null_mut();
    let mut nkids: u32 = 0;
    // SAFETY: all out-pointers valid; kids freed below when non-null.
    if unsafe { XQueryTree(dpy, this, &mut root, &mut cur, &mut kids, &mut nkids) } != 0 {
        if !kids.is_null() {
            // SAFETY: kids was allocated by XQueryTree.
            unsafe { XFree(kids as *mut c_void) };
        }
        if cur != parent {
            // SAFETY: dpy live; reparent back into the Hub widget.
            unsafe {
                XReparentWindow(dpy, this, parent, 0, 0);
                XMapRaised(dpy, this);
            }
        }
    }
    let mut attr: XWindowAttributes = unsafe { std::mem::zeroed() };
    // SAFETY: dpy live; attr valid out-pointer.
    if unsafe { XGetWindowAttributes(dpy, parent, &mut attr) } != 0
        && attr.width > 1
        && attr.height > 1
        && (attr.width != p.embed_w || attr.height != p.embed_h)
    {
        p.embed_w = attr.width;
        p.embed_h = attr.height;
        // SAFETY: dpy live; resize the child to the parent's new size.
        unsafe {
            XMoveResizeWindow(dpy, this, 0, 0, attr.width as u32, attr.height as u32);
            SDL_SetWindowSize(w, attr.width, attr.height);
            XFlush(dpy);
        }
    }
    // SAFETY: restore the previous handler.
    unsafe { XSetErrorHandler(old) };
}

/* ------------------------------------------------------------------ */
/* Card activity / scaling helpers                                     */
/* ------------------------------------------------------------------ */

/// C `hws_card_active`.
fn card_active(p: &Presenter, win: *mut SDL_Window) -> bool {
    if p.quicknav_forced {
        return true;
    }
    let mode = super::OSD_MODE.load(std::sync::atomic::Ordering::SeqCst);
    if mode == HWS_IPC_OSD_MODE_CARD {
        return true;
    }
    if mode == HWS_IPC_OSD_MODE_COMPACT {
        return false;
    }
    // SAFETY: win is a live SDL window.
    let flags = unsafe { SDL_GetWindowFlags(win) };
    FULLSCREEN.load(std::sync::atomic::Ordering::SeqCst)
        || (flags & (SDL_WINDOW_FULLSCREEN | SDL_WINDOW_FULLSCREEN_DESKTOP)) != 0
}

/// C `hws_scale_rect`: scale a window-space rect into renderer output
/// pixels (HiDPI). Falls back to the identity when the output size is
/// unavailable.
fn scale_rect(
    dst: &mut SDL_Rect,
    src: &SDL_Rect,
    renderer: *mut SDL_Renderer,
    win_w: c_int,
    win_h: c_int,
) {
    let mut out_w: c_int = 0;
    let mut out_h: c_int = 0;
    // SAFETY: renderer is live or null (checked); out pointers valid.
    let ok = src.w != 0
        && src.h != 0
        && win_w > 0
        && win_h > 0
        && !renderer.is_null()
        && unsafe { SDL_GetRendererOutputSize(renderer, &mut out_w, &mut out_h) } >= 0
        && out_w > 0
        && out_h > 0;
    if !ok {
        *dst = *src;
        return;
    }
    // SAFETY: lroundf is a pure libm call.
    dst.x = unsafe { lroundf(src.x as f32 * out_w as f32 / win_w as f32) } as c_int;
    // SAFETY: same.
    dst.y = unsafe { lroundf(src.y as f32 * out_h as f32 / win_h as f32) } as c_int;
    // SAFETY: same.
    dst.w = unsafe { lroundf(src.w as f32 * out_w as f32 / win_w as f32) } as c_int;
    // SAFETY: same.
    dst.h = unsafe { lroundf(src.h as f32 * out_h as f32 / win_h as f32) } as c_int;
}

/// View conversion: core `OsdRect` <-> sdl_ffi `SDL_Rect` (layout-identical).
fn rect_osd_to_sdl(r: &OsdRect) -> SDL_Rect {
    SDL_Rect {
        x: r.x,
        y: r.y,
        w: r.w,
        h: r.h,
    }
}

/* ------------------------------------------------------------------ */
/* Toast box (C: draw_toast_box)                                       */
/* ------------------------------------------------------------------ */

/// C `draw_toast_box`.
unsafe fn draw_toast_box(
    p: &mut Presenter,
    r: *mut SDL_Renderer,
    win: *mut SDL_Window,
    win_w: c_int,
    win_h: c_int,
) {
    let (toast_msg, toast_until, toast_tone) = super::toast_snapshot();
    if toast_msg.is_empty() || now_ms() >= toast_until {
        return;
    }
    let s = win_h as f32 / 1080.0;
    let scale_key = (s * 1000.0 + 0.5) as c_int;
    let msg_c = CString::new(toast_msg.as_str()).unwrap_or_default();
    if p.toast_texture.is_null()
        || super::buf_str_pub(&p.toast_built) != toast_msg.as_str()
        || p.toast_built_tone != toast_tone
        || p.toast_scale != scale_key
    {
        let mut tex: *mut c_void = std::ptr::null_mut();
        let mut tw: c_int = 0;
        let mut th: c_int = 0;
        let mut tscale: c_int = 0;
        // SAFETY: r live; msg_c valid; out-pointers valid.
        let ok = unsafe {
            everlive_osd_build_toast(
                r,
                msg_c.as_ptr(),
                toast_tone,
                win_h,
                &mut tex,
                &mut tw,
                &mut th,
                &mut tscale,
            )
        };
        if !ok {
            return;
        }
        p.toast_texture = tex;
        p.toast_w = tw;
        p.toast_h = th;
        p.toast_scale = tscale;
        super::copy_trunc_pub(&mut p.toast_built, &toast_msg);
        p.toast_built_tone = toast_tone;
    }
    let mut bx = (win_w - p.toast_w) / 2;
    let mut gap = (EVERLIVE_OSD_NOTIFY_GAP * osd::EVERLIVE_OSD_HUB_SCALE * s + 0.5) as c_int;
    let mut edge = (BAR_PAD_X * osd::EVERLIVE_OSD_HUB_SCALE * s + 0.5) as c_int;
    if gap < 6 {
        gap = 6;
    }
    if edge < 8 {
        edge = 8;
    }
    let bottom = OSD_POS.load(std::sync::atomic::Ordering::SeqCst) == HWS_IPC_OSD_BOTTOM;
    let mut by;
    if OSD.load(std::sync::atomic::Ordering::SeqCst)
        && !p.stats.texture.is_null()
        && p.stats_dest.h > 0
    {
        by = if bottom {
            p.stats_dest.y - p.toast_h - gap
        } else {
            p.stats_dest.y + p.stats_dest.h + gap
        };
    } else if card_active(p, win)
        && p.quicknav_is_active()
        && !p.card.texture.is_null()
        && p.card_dest.h > 0
    {
        by = if bottom {
            p.card_dest.y - p.toast_h - gap
        } else {
            p.card_dest.y + p.card_dest.h + gap
        };
    } else {
        by = if bottom {
            win_h - p.toast_h - edge
        } else {
            edge
        };
    }
    if bx < 8 {
        bx = 8;
    }
    if by < 8 {
        by = 8;
    }
    if by + p.toast_h > win_h - 8 {
        by = win_h - p.toast_h - 8;
    }
    let draw = SDL_Rect {
        x: bx,
        y: by,
        w: p.toast_w,
        h: p.toast_h,
    };
    let mut scaled = SDL_Rect::default();
    scale_rect(&mut scaled, &draw, r, win_w, win_h);
    // SAFETY: r live; toast_texture is a live SDL texture; rects valid.
    unsafe {
        SDL_RenderCopy(
            r,
            p.toast_texture as *mut SDL_Texture,
            std::ptr::null(),
            &scaled,
        );
    }
}

/* ------------------------------------------------------------------ */
/* Card update / draw (C: hws_card_update, hws_draw_card)              */
/* ------------------------------------------------------------------ */

/// C `hws_card_update`.
unsafe fn card_update(
    p: &mut Presenter,
    cap: &HwsCapture,
    r: *mut SDL_Renderer,
    win: *mut SDL_Window,
    win_w: c_int,
    win_h: c_int,
) {
    if !p.ensure_osd_fonts() {
        return;
    }
    if !p.card.texture.is_null()
        && p.card.cache_key[0] != 0
        && win_w == p.card.viewport_w
        && win_h == p.card.viewport_h
    {
        return;
    }
    let mut cs = HwsCaptureStatus::default();
    cap.get_status(&mut cs);
    let title = CString::new("HWS UHD").unwrap();
    let source_label = if cs.signal && cs.width != 0 && cs.height != 0 {
        let fps = if cs.input_fps != 0 {
            cs.input_fps
        } else {
            (cs.fps + 0.5) as u32
        };
        format!(
            "{}{}{}",
            cs.height,
            if cs.interlaced { 'i' } else { 'p' },
            if fps != 0 { fps } else { 60 }
        )
    } else {
        "No signal".to_string()
    };
    let details = CString::new(format!("{} • YUYV • 2 ch 48000 Hz", source_label)).unwrap();
    // SAFETY: win is a live SDL window.
    let flags = unsafe { SDL_GetWindowFlags(win) };
    let gain = gain_load();
    let muted = muted_load();
    let snap = OsdSnapshot {
        title: title.as_ptr(),
        details: details.as_ptr(),
        cards: if p.osd_card_count > 0 {
            p.osd_cards.as_ptr()
        } else {
            std::ptr::null()
        },
        card_count: p.osd_card_count as c_int,
        active_card_index: p.osd_card_active,
        signal_live: cs.signal && cs.width != 0 && cs.height != 0,
        show_input: false,
        input_index: -1,
        aspect_index: ASPECT.load(std::sync::atomic::Ordering::SeqCst) & 3,
        scale_integer: SCALE_INTEGER.load(std::sync::atomic::Ordering::SeqCst),
        pip: false,
        muted,
        fullscreen: FULLSCREEN.load(std::sync::atomic::Ordering::SeqCst)
            || (flags & (SDL_WINDOW_FULLSCREEN | SDL_WINDOW_FULLSCREEN_DESKTOP)) != 0,
        recording: RECORDING.load(std::sync::atomic::Ordering::SeqCst),
        stats_active: OSD.load(std::sync::atomic::Ordering::SeqCst),
        interactive: true,
        hover_action: p.hover_action,
        volume_pct: unsafe { lroundf(gain * 100.0) } as c_int,
    };
    // SAFETY: r live; snap pointers valid for the call; p.card valid out.
    unsafe { everlive_osd_build_card(r, &snap, win_h as f32 / 1080.0, win_w, win_h, &mut p.card) };
}

/// C `hws_draw_card`.
unsafe fn draw_card(
    p: &mut Presenter,
    cap: &HwsCapture,
    r: *mut SDL_Renderer,
    win: *mut SDL_Window,
) {
    if !card_active(p, win) || !p.quicknav_is_active() {
        return;
    }
    let mut win_w: c_int = 0;
    let mut win_h: c_int = 0;
    // SAFETY: win live; out-pointers valid.
    unsafe { SDL_GetWindowSize(win, &mut win_w, &mut win_h) };
    if win_w <= 0 || win_h <= 0 {
        return;
    }
    let scale = win_h as f32 / 1080.0;
    unsafe { card_update(p, cap, r, win, win_w, win_h) };
    if p.card.texture.is_null() {
        return;
    }
    let bottom = OSD_POS.load(std::sync::atomic::Ordering::SeqCst) == HWS_IPC_OSD_BOTTOM;
    osd::place_card(&mut p.card_dest, &p.card, bottom, scale, win_w, win_h);
    let mut draw = SDL_Rect::default();
    scale_rect(&mut draw, &rect_osd_to_sdl(&p.card_dest), r, win_w, win_h);
    // SAFETY: r live; card texture live; rect valid.
    unsafe {
        SDL_RenderCopy(
            r,
            p.card.texture as *mut SDL_Texture,
            std::ptr::null(),
            &draw,
        );
    }
}

/* ------------------------------------------------------------------ */
/* Popup / tooltip rendering                                           */
/* ------------------------------------------------------------------ */

/// The built-in fallback card entry (C: static const fallback in
/// hws_effective_cards). "HWS UHD · 4K60 Capture" with a UTF-8 middot.
fn fallback_card() -> OsdCardEntry {
    let mut e = OsdCardEntry::default();
    e.id[..6].copy_from_slice(b"hwsuhd");
    e.short_label[..7].copy_from_slice(b"HWS UHD");
    let name = "HWS UHD \u{00B7} 4K60 Capture";
    let b = name.as_bytes();
    e.display_name[..b.len()].copy_from_slice(b);
    e
}

/// C `hws_popup_build`.
unsafe fn popup_build(p: &mut Presenter, r: *mut SDL_Renderer, scale: f32) {
    if !p.popup_open {
        return;
    }
    let anchor_action = match p.popup_kind {
        OsdPopupKind::Aspect => OsdAction::Aspect,
        OsdPopupKind::Cards => OsdAction::Card,
        _ => OsdAction::None,
    };
    let mut anchor: Option<OsdRect> = None;
    if anchor_action != OsdAction::None {
        let n = (p.card.hit_count.max(0) as usize).min(p.card.hits.len());
        for hit in p.card.hits[..n].iter() {
            if hit.action == anchor_action {
                anchor = Some(hit.rect);
                break;
            }
        }
    }
    let min_width = anchor.map(|a| a.w).unwrap_or(0);
    let fallback = fallback_card();
    let (cards_ptr, card_count) = if p.popup_kind == OsdPopupKind::Cards {
        if p.osd_card_count > 0 {
            (p.osd_cards.as_ptr(), p.osd_card_count as c_int)
        } else {
            (&fallback as *const OsdCardEntry, 1)
        }
    } else {
        (std::ptr::null(), 0)
    };
    let bottom = OSD_POS.load(std::sync::atomic::Ordering::SeqCst) == HWS_IPC_OSD_BOTTOM;
    // SAFETY: r live; cards_ptr valid for card_count entries (fallback is a
    // local that outlives the call); p.popup valid out.
    unsafe {
        everlive_osd_build_popup(
            r,
            p.popup_kind,
            p.popup_selected,
            p.popup_hover,
            cards_ptr,
            card_count,
            min_width,
            bottom,
            scale,
            &mut p.popup,
        )
    };
    p.popup_scale = scale;
    p.popup_dirty = false;
}

/// C `hws_render_popup`.
unsafe fn render_popup(
    p: &mut Presenter,
    r: *mut SDL_Renderer,
    win_w: c_int,
    win_h: c_int,
    scale: f32,
) {
    if !p.popup_open {
        return;
    }
    let action = if p.popup_kind == OsdPopupKind::Cards {
        OsdAction::Card
    } else {
        OsdAction::Aspect
    };
    if p.popup.texture.is_null() || p.popup_dirty || (p.popup_scale - scale).abs() > 0.001 {
        unsafe { popup_build(p, r, scale) };
    }
    if p.popup.texture.is_null() {
        return;
    }
    let mut anchor: Option<OsdRect> = None;
    let n = (p.card.hit_count.max(0) as usize).min(p.card.hits.len());
    for hit in p.card.hits[..n].iter() {
        if hit.action == action {
            anchor = Some(hit.rect);
            break;
        }
    }
    let Some(anchor) = anchor else {
        return;
    };
    let bottom = OSD_POS.load(std::sync::atomic::Ordering::SeqCst) == HWS_IPC_OSD_BOTTOM;
    osd::place_popup(
        &mut p.popup_dest,
        &p.popup,
        &p.card_dest,
        &anchor,
        bottom,
        scale,
        win_w,
        win_h,
    );
    let mut draw = SDL_Rect::default();
    scale_rect(&mut draw, &rect_osd_to_sdl(&p.popup_dest), r, win_w, win_h);
    // SAFETY: r live; popup texture live; rect valid.
    unsafe {
        SDL_RenderCopy(
            r,
            p.popup.texture as *mut SDL_Texture,
            std::ptr::null(),
            &draw,
        );
    }
}

/// C `hws_card_hit`: find the hitbox for an action.
fn card_hit(p: &Presenter, action: OsdAction) -> Option<OsdRect> {
    let n = (p.card.hit_count.max(0) as usize).min(p.card.hits.len());
    for hit in p.card.hits[..n].iter() {
        if hit.action == action {
            return Some(hit.rect);
        }
    }
    None
}

/// C `hws_render_tooltip`.
unsafe fn render_tooltip(
    p: &mut Presenter,
    r: *mut SDL_Renderer,
    win_w: c_int,
    win_h: c_int,
    scale: f32,
) {
    if p.popup_open || p.volume_dragging || p.hover_action == OsdAction::None {
        return;
    }
    let Some(anchor) = card_hit(p, p.hover_action) else {
        return;
    };
    let screen = OsdRect {
        x: p.card_dest.x + anchor.x,
        y: p.card_dest.y + anchor.y,
        w: anchor.w,
        h: anchor.h,
    };
    if p.hover_action == OsdAction::Info {
        // SAFETY: r live; p.card valid.
        if unsafe { everlive_osd_build_details(r, &mut p.card, scale) } {
            // SAFETY: r live; card/screen valid.
            unsafe {
                everlive_osd_render_details(r, &p.card, &screen, win_w, win_h);
            }
        }
        return;
    }
    // SAFETY: r live; p.card valid.
    if unsafe { everlive_osd_build_tooltip(r, &mut p.card, p.hover_action, scale) } {
        // SAFETY: r live; card/screen valid.
        unsafe {
            everlive_osd_render_tooltip(r, &p.card, &screen, win_w, win_h);
        }
    }
}

/* ------------------------------------------------------------------ */
/* Volume / hit testing / hover                                        */
/* ------------------------------------------------------------------ */

/// C `hws_apply_volume`.
fn apply_volume(p: &mut Presenter, pct: c_int) {
    let pct = pct.clamp(0, OSD_VOLUME_MAX);
    gain_store(pct as f32 / 100.0);
    if pct > 0 {
        muted_store(false);
    }
    p.card_invalidate();
}

/// C `hws_hit_card_raw`.
fn hit_card_raw(p: &Presenter, x: c_int, y: c_int) -> OsdAction {
    if p.card.texture.is_null() || p.card_dest.w <= 0 {
        return OsdAction::None;
    }
    let point = SDL_Point {
        x: x - p.card_dest.x,
        y: y - p.card_dest.y,
    };
    let n = (p.card.hit_count.max(0) as usize).min(p.card.hits.len());
    for hit in p.card.hits[..n].iter() {
        if SDL_PointInRect(&point, &rect_osd_to_sdl(&hit.rect)) {
            return hit.action;
        }
    }
    OsdAction::None
}

/// C `hws_hit_card` (with the EVERLIVE_OSD_DEBUG trace).
fn hit_card(p: &Presenter, x: c_int, y: c_int) -> OsdAction {
    let hit = hit_card_raw(p, x, y);
    if std::env::var("EVERLIVE_OSD_DEBUG").is_ok() {
        eprintln!(
            "[OSD] click {},{} local={},{} dest={},{} {}x{} gen={} hit={}",
            x,
            y,
            x - p.card_dest.x,
            y - p.card_dest.y,
            p.card_dest.x,
            p.card_dest.y,
            p.card_dest.w,
            p.card_dest.h,
            p.card.generation,
            hit as i32
        );
    }
    hit
}

/// C `hws_hit_stats_raw`.
fn hit_stats_raw(p: &Presenter, x: c_int, y: c_int) -> OsdAction {
    if p.stats.texture.is_null() || p.stats_dest.w <= 0 {
        return OsdAction::None;
    }
    match osd::stats_hit(&p.stats, x - p.stats_dest.x, y - p.stats_dest.y) {
        Some(hit) => hit.action,
        None => OsdAction::None,
    }
}

/// C `hws_set_stats_hover`.
fn set_stats_hover(p: &mut Presenter, action: OsdAction) {
    if p.stats_hover_action == action {
        return;
    }
    p.stats_hover_action = action;
    p.stats_dirty = true;
    if std::env::var("EVERLIVE_OSD_DEBUG").is_ok() {
        eprintln!("[OSD] stats hover={}", action as i32);
    }
}

/// C `hws_set_hover`.
fn set_hover(p: &mut Presenter, action: OsdAction) {
    let old = p.hover_action;
    if old == action {
        return;
    }
    p.hover_action = action;
    let visual_old = old != OsdAction::None && old != OsdAction::Info;
    let visual_new = action != OsdAction::None && action != OsdAction::Info;
    if visual_old || visual_new {
        p.card_invalidate();
    }
    if std::env::var("EVERLIVE_OSD_DEBUG").is_ok() {
        eprintln!("[OSD] hover={}", action as i32);
    }
}

/// C `hws_update_hover`.
unsafe fn update_hover(p: &mut Presenter, win: *mut SDL_Window, x: c_int, y: c_int) {
    if win.is_null() || STREAMER_MODE.load(std::sync::atomic::Ordering::SeqCst) || p.popup_open {
        set_hover(p, OsdAction::None);
        set_stats_hover(p, OsdAction::None);
        return;
    }
    let mut win_w: c_int = 0;
    let mut win_h: c_int = 0;
    // SAFETY: win live; out-pointers valid.
    unsafe { SDL_GetWindowSize(win, &mut win_w, &mut win_h) };
    if win_w <= 0 || win_h <= 0 || x < 0 || y < 0 || x >= win_w || y >= win_h {
        set_hover(p, OsdAction::None);
        set_stats_hover(p, OsdAction::None);
        return;
    }
    let scale = win_h as f32 / 1080.0;
    let bottom = OSD_POS.load(std::sync::atomic::Ordering::SeqCst) == HWS_IPC_OSD_BOTTOM;
    let card_visible = card_active(p, win) && p.quicknav_is_active() && !p.card.texture.is_null();
    if card_visible {
        osd::place_card(&mut p.card_dest, &p.card, bottom, scale, win_w, win_h);
    }
    if OSD.load(std::sync::atomic::Ordering::SeqCst) && !p.stats.texture.is_null() {
        osd::place_stats(
            &mut p.stats_dest,
            &p.stats,
            bottom,
            Some(&p.card_dest),
            card_visible,
            scale,
            win_w,
            win_h,
        );
    }
    let stats_hit = if OSD.load(std::sync::atomic::Ordering::SeqCst) && !p.stats.texture.is_null() {
        hit_stats_raw(p, x, y)
    } else {
        OsdAction::None
    };
    let card_hit_v = if card_visible {
        hit_card_raw(p, x, y)
    } else {
        OsdAction::None
    };
    if stats_hit != OsdAction::None {
        set_stats_hover(p, stats_hit);
        set_hover(p, OsdAction::None);
    } else {
        set_stats_hover(p, OsdAction::None);
        set_hover(p, card_hit_v);
    }
}

/// C `hws_inline_volume_event`.
fn inline_volume_event(p: &mut Presenter, x: c_int, press: bool) {
    let track = p.card.volume_track;
    if track.w <= 0 {
        return;
    }
    let mut rel = x - (p.card_dest.x + track.x);
    if rel < 0 {
        rel = 0;
    }
    if rel > track.w {
        rel = track.w;
    }
    let pct = (rel * OSD_VOLUME_MAX + track.w / 2) / track.w;
    if press {
        p.volume_dragging = true;
    }
    if p.volume_dragging {
        apply_volume(p, pct);
    }
}

/// C `hws_update_popup_hover`.
fn update_popup_hover(p: &mut Presenter, x: c_int, y: c_int) {
    if !p.popup_open {
        if p.popup_hover != -1 {
            p.popup_hover = -1;
        }
        return;
    }
    let mut hover: c_int = -1;
    let point = SDL_Point { x, y };
    if p.popup_dest.w > 0 && SDL_PointInRect(&point, &rect_osd_to_sdl(&p.popup_dest)) {
        let local = SDL_Point {
            x: x - p.popup_dest.x,
            y: y - p.popup_dest.y,
        };
        if p.popup.kind == OsdPopupKind::Aspect {
            for (i, row) in p.popup.aspect_rows.iter().enumerate() {
                if SDL_PointInRect(&local, &rect_osd_to_sdl(row)) {
                    hover = i as c_int;
                    break;
                }
            }
        } else if p.popup.kind == OsdPopupKind::Cards {
            let n = (p.popup.card_row_count.max(0) as usize).min(p.popup.card_rows.len());
            for (i, row) in p.popup.card_rows[..n].iter().enumerate() {
                if SDL_PointInRect(&local, &rect_osd_to_sdl(row)) {
                    hover = i as c_int;
                    break;
                }
            }
        }
    }
    if hover != p.popup_hover {
        p.popup_hover = hover;
        p.popup_dirty = true;
    }
}

/* ------------------------------------------------------------------ */
/* Keyboard (C: handle_key)                                            */
/* ------------------------------------------------------------------ */

/// C `handle_key`.
unsafe fn handle_key(p: &mut Presenter, win: *mut SDL_Window, k: c_int, mod_: u16) {
    match k {
        SDLK_ESCAPE | SDLK_Q => {
            if PARENT_WINID.load(std::sync::atomic::Ordering::SeqCst) == 0 {
                QUIT.store(true, std::sync::atomic::Ordering::SeqCst);
            }
        }
        SDLK_F | SDLK_F11 => {
            if PARENT_WINID.load(std::sync::atomic::Ordering::SeqCst) != 0 {
                return;
            }
            let fs = !FULLSCREEN.load(std::sync::atomic::Ordering::SeqCst);
            FULLSCREEN.store(fs, std::sync::atomic::Ordering::SeqCst);
            // SAFETY: win live (null only when parent_winid != 0, returned above).
            unsafe {
                SDL_SetWindowFullscreen(win, if fs { SDL_WINDOW_FULLSCREEN_DESKTOP } else { 0 })
            };
        }
        SDLK_A => {
            let a = (ASPECT.load(std::sync::atomic::Ordering::SeqCst) + 1) & 3;
            ASPECT.store(a, std::sync::atomic::Ordering::SeqCst);
            toast(&format!("Aspect: {}", super::ASPECT_NAMES[a as usize]));
        }
        SDLK_1 | SDLK_L => {
            let v = !SCALE_INTEGER.load(std::sync::atomic::Ordering::SeqCst);
            SCALE_INTEGER.store(v, std::sync::atomic::Ordering::SeqCst);
            toast(if v {
                "Scaling: integer"
            } else {
                "Scaling: bilinear"
            });
        }
        SDLK_UP | SDLK_PLUS | SDLK_EQUALS | SDLK_DOWN | SDLK_MINUS => {
            let max_gain = OSD_VOLUME_MAX as f32 / 100.0;
            let down = k == SDLK_DOWN || k == SDLK_MINUS;
            let mut g = gain_load() + if down { -0.05 } else { 0.05 };
            // C: plain comparisons — NaN passes through.
            g = if g < 0.0 {
                0.0
            } else if g > max_gain {
                max_gain
            } else {
                g
            };
            gain_store(g);
            toast(&format!("Volume {}%", unsafe { lroundf(g * 100.0) }));
        }
        SDLK_M => {
            let m = !muted_load();
            muted_store(m);
            toast(if m { "Muted" } else { "Unmuted" });
        }
        SDLK_I | SDLK_TAB => {
            let v = !OSD.load(std::sync::atomic::Ordering::SeqCst);
            OSD.store(v, std::sync::atomic::Ordering::SeqCst);
            p.stats_hover_action = OsdAction::None;
            p.stats_dirty = true;
            p.card_invalidate();
            toast(if v {
                "Performance HUD: On"
            } else {
                "Performance HUD: Off"
            });
        }
        SDLK_Z => {
            if mod_ & KMOD_ALT == 0 {
                return;
            }
            if p.quicknav_is_active() {
                p.quicknav_hide();
                toast("Quick Nav: Off");
            } else {
                p.quicknav_force();
                toast("Quick Nav: On");
            }
        }
        SDLK_P => {
            let cur = OSD_POS.load(std::sync::atomic::Ordering::SeqCst);
            OSD_POS.store(cur ^ 1, std::sync::atomic::Ordering::SeqCst);
            p.stats_dirty = true;
            p.popup_dirty = true;
            p.card_invalidate();
        }
        SDLK_S | SDLK_F10 => {
            let v = !STREAMER_MODE.load(std::sync::atomic::Ordering::SeqCst);
            STREAMER_MODE.store(v, std::sync::atomic::Ordering::SeqCst);
            OSD.store(!v, std::sync::atomic::Ordering::SeqCst);
            p.stats_dirty = true;
            // SAFETY: plain toggle value.
            unsafe { SDL_ShowCursor(if v { SDL_DISABLE } else { SDL_ENABLE }) };
        }
        SDLK_F1 | SDLK_SLASH => {
            toast("f fullscreen  a aspect  l scale  up/down vol  m mute  o OSD  p corner  q quit");
        }
        _ => {}
    }
}

/* ------------------------------------------------------------------ */
/* Mouse (C: hws_handle_mouse)                                         */
/* ------------------------------------------------------------------ */

/// C `hws_handle_mouse`. Returns true when the event was consumed.
unsafe fn handle_mouse(p: &mut Presenter, event: &SDL_Event, win: *mut SDL_Window) -> bool {
    if STREAMER_MODE.load(std::sync::atomic::Ordering::SeqCst) {
        return false;
    }
    let etype = event.type_;
    let card_mode = card_active(p, win);
    let card_visible = card_mode && p.quicknav_is_active() && !p.card.texture.is_null();
    let stats_visible = OSD.load(std::sync::atomic::Ordering::SeqCst) && !p.stats.texture.is_null();
    if !card_mode && !stats_visible {
        return false;
    }
    if card_mode && etype == SDL_MOUSEMOTION {
        // SAFETY: union member active for this event type.
        let m = unsafe { event.motion };
        if m.xrel != 0 || m.yrel != 0 {
            p.quicknav_wake();
        }
    } else if card_mode && etype == SDL_MOUSEBUTTONDOWN {
        p.quicknav_wake();
    }
    let mut win_w: c_int = 0;
    let mut win_h: c_int = 0;
    // SAFETY: win live; out-pointers valid.
    unsafe { SDL_GetWindowSize(win, &mut win_w, &mut win_h) };
    if win_w <= 0 || win_h <= 0 {
        return false;
    }
    let bottom = OSD_POS.load(std::sync::atomic::Ordering::SeqCst) == HWS_IPC_OSD_BOTTOM;
    if card_visible {
        osd::place_card(
            &mut p.card_dest,
            &p.card,
            bottom,
            win_h as f32 / 1080.0,
            win_w,
            win_h,
        );
    }
    let (ex, ey) = if etype == SDL_MOUSEMOTION {
        // SAFETY: union member active for this event type.
        let m = unsafe { event.motion };
        (m.x, m.y)
    } else {
        // SAFETY: union member active for button events.
        let b = unsafe { event.button };
        (b.x, b.y)
    };
    if etype == SDL_MOUSEMOTION || etype == SDL_MOUSEBUTTONDOWN || etype == SDL_MOUSEBUTTONUP {
        unsafe { update_hover(p, win, ex, ey) };
    }
    if p.popup_open
        && (etype == SDL_MOUSEMOTION || etype == SDL_MOUSEBUTTONDOWN || etype == SDL_MOUSEBUTTONUP)
    {
        update_popup_hover(p, ex, ey);
    }

    if etype == SDL_MOUSEBUTTONUP {
        // SAFETY: union member active for this event type.
        let b = unsafe { event.button };
        if b.button == SDL_BUTTON_LEFT {
            let was_dragging = p.volume_dragging;
            p.volume_dragging = false;
            return was_dragging;
        }
    }
    if etype == SDL_MOUSEMOTION {
        if p.volume_dragging {
            inline_volume_event(p, ex, false);
            return true;
        }
        return false;
    }
    if etype == SDL_MOUSEBUTTONDOWN {
        // SAFETY: union member active for this event type.
        let b = unsafe { event.button };
        if b.button == SDL_BUTTON_RIGHT {
            let action = if card_visible {
                hit_card_raw(p, b.x, b.y)
            } else {
                OsdAction::None
            };
            if action == OsdAction::Volume {
                unsafe { handle_key(p, win, SDLK_M, 0) };
                p.card_invalidate();
                p.popup_dirty = true;
                return true;
            }
            return false;
        }
    }
    if etype != SDL_MOUSEBUTTONDOWN {
        return false;
    }
    // SAFETY: union member active for this event type.
    let b = unsafe { event.button };
    if b.button != SDL_BUTTON_LEFT {
        return false;
    }
    let x = b.x;
    let y = b.y;

    if p.popup_open {
        // Window-space first; popup internals use local space.
        let point = SDL_Point { x, y };
        if p.popup_dest.w > 0 && SDL_PointInRect(&point, &rect_osd_to_sdl(&p.popup_dest)) {
            let local = SDL_Point {
                x: x - p.popup_dest.x,
                y: y - p.popup_dest.y,
            };
            if p.popup.kind == OsdPopupKind::Cards {
                let n = (p.popup.card_row_count.max(0) as usize)
                    .min(p.popup.card_rows.len())
                    .min(p.osd_card_count);
                for i in 0..n {
                    if SDL_PointInRect(&local, &rect_osd_to_sdl(&p.popup.card_rows[i])) {
                        if i as c_int != p.osd_card_active && p.osd_cards[i].id[0] != 0 {
                            let id = super::buf_str_pub(&p.osd_cards[i].id).to_string();
                            println!("[HUB] SWITCH_CARD {}", id);
                            super::flush_stdout_pub();
                            let label = if p.osd_cards[i].short_label[0] != 0 {
                                super::buf_str_pub(&p.osd_cards[i].short_label).to_string()
                            } else {
                                id
                            };
                            toast(&format!("Switching to {}...", label));
                        }
                        break;
                    }
                }
                p.popup_open = false;
                p.popup_hover = -1;
                // SAFETY: p.popup valid; destroys the SDL texture.
                unsafe { everlive_osd_destroy_popup(&mut p.popup) };
            } else if p.popup.kind == OsdPopupKind::Aspect {
                const NAMES: [&str; 4] = ["Auto", "16:9", "4:3", "Stretch"];
                for (i, row) in p.popup.aspect_rows.iter().enumerate() {
                    if SDL_PointInRect(&local, &rect_osd_to_sdl(row)) {
                        ASPECT.store(i as i32, std::sync::atomic::Ordering::SeqCst);
                        toast(&format!("Aspect: {}", NAMES[i]));
                        p.card_invalidate();
                        break;
                    }
                }
                p.popup_open = false;
                p.popup_hover = -1;
                // SAFETY: p.popup valid.
                unsafe { everlive_osd_destroy_popup(&mut p.popup) };
            }
            return true;
        }
        p.popup_open = false;
        p.popup_hover = -1;
        // SAFETY: p.popup valid.
        unsafe { everlive_osd_destroy_popup(&mut p.popup) };
    }
    let stats_action = if stats_visible {
        hit_stats_raw(p, x, y)
    } else {
        OsdAction::None
    };
    if stats_action != OsdAction::None {
        if stats_action == OsdAction::StatsClose {
            OSD.store(false, std::sync::atomic::Ordering::SeqCst);
            // SAFETY: p.stats valid.
            unsafe { everlive_osd_destroy_stats(&mut p.stats) };
            p.stats_hover_action = OsdAction::None;
            p.stats_dirty = true;
            p.card_invalidate();
            toast("Performance HUD: Off");
        }
        return true;
    }
    let action = if card_visible {
        hit_card(p, x, y)
    } else {
        OsdAction::None
    };
    if b.clicks >= 2 && action == OsdAction::None {
        if PARENT_WINID.load(std::sync::atomic::Ordering::SeqCst) != 0 {
            println!("[HUB] TOGGLE_FULLSCREEN");
            super::flush_stdout_pub();
        } else {
            unsafe { handle_key(p, win, SDLK_F, 0) };
        }
        return true;
    }
    match action {
        OsdAction::Card => {
            if p.popup_open && p.popup.kind == OsdPopupKind::Cards {
                p.popup_open = false;
                p.popup_hover = -1;
                // SAFETY: p.popup valid.
                unsafe { everlive_osd_destroy_popup(&mut p.popup) };
            } else {
                let active_card = if p.osd_card_count > 0 {
                    p.osd_card_active
                } else {
                    0
                };
                set_hover(p, OsdAction::None);
                p.popup_kind = OsdPopupKind::Cards;
                p.popup_selected = active_card;
                p.popup_hover = -1;
                p.popup_open = true;
                p.popup_dirty = true;
                // SAFETY: p.popup valid.
                unsafe { everlive_osd_destroy_popup(&mut p.popup) };
            }
        }
        OsdAction::Aspect => {
            set_hover(p, OsdAction::None);
            p.popup_kind = OsdPopupKind::Aspect;
            p.popup_selected = ASPECT.load(std::sync::atomic::Ordering::SeqCst) & 3;
            p.popup_hover = -1;
            p.popup_open = true;
            p.popup_dirty = true;
            // SAFETY: p.popup valid.
            unsafe { everlive_osd_destroy_popup(&mut p.popup) };
        }
        OsdAction::Scale => {
            unsafe { handle_key(p, win, SDLK_L, 0) };
            p.card_invalidate();
        }
        OsdAction::Volume => {
            inline_volume_event(p, x, true);
        }
        OsdAction::Mute => {
            unsafe { handle_key(p, win, SDLK_M, 0) };
            p.card_invalidate();
        }
        OsdAction::Fullscreen => {
            if PARENT_WINID.load(std::sync::atomic::Ordering::SeqCst) != 0 {
                println!("[HUB] TOGGLE_FULLSCREEN");
                super::flush_stdout_pub();
            } else {
                unsafe { handle_key(p, win, SDLK_F, 0) };
            }
            p.card_invalidate();
        }
        OsdAction::Record => {
            println!("[HUB] TOGGLE_RECORD");
            super::flush_stdout_pub();
        }
        OsdAction::Stats => {
            let v = !OSD.load(std::sync::atomic::Ordering::SeqCst);
            OSD.store(v, std::sync::atomic::Ordering::SeqCst);
            p.stats_hover_action = OsdAction::None;
            p.stats_dirty = true;
            toast(if v {
                "Performance HUD: On"
            } else {
                "Performance HUD: Off"
            });
            p.card_invalidate();
        }
        OsdAction::Hide => {
            p.quicknav_hide();
            toast("Quick Nav: hidden");
        }
        _ => {}
    }
    action != OsdAction::None
}

/* ------------------------------------------------------------------ */
/* Stats overlay (C: hws_stats_update)                                 */
/* ------------------------------------------------------------------ */

/// C `hws_stats_update`.
unsafe fn stats_update(
    p: &mut Presenter,
    cap: &HwsCapture,
    r: *mut SDL_Renderer,
    win_w: c_int,
    win_h: c_int,
) {
    if !OSD.load(std::sync::atomic::Ordering::SeqCst) {
        if !p.stats.texture.is_null() {
            // SAFETY: p.stats valid.
            unsafe { everlive_osd_destroy_stats(&mut p.stats) };
        }
        p.stats_hover_action = OsdAction::None;
        p.stats_dirty = false;
        return;
    }
    let now = now_ms();
    if !p.stats.texture.is_null() && !p.stats_dirty && now.wrapping_sub(p.stats_built_ms) < 500 {
        return;
    }
    let mut cs = HwsCaptureStatus::default();
    cap.get_status(&mut cs);
    let vol = unsafe { lroundf(gain_load() * 100.0) } as c_int;
    let muted = muted_load();
    let scale = win_h as f32 / 1080.0;

    let header = osd::format_stats_header(Some("HWS UHD"), -1);
    let row1 = osd::format_stats_row1(
        cs.signal,
        cs.width,
        cs.height,
        cs.width,
        cs.height,
        cs.fps,
        if cs.hdcp { Some("HDCP") } else { None },
    );
    let extra = if !cs.link.is_empty() {
        format!("Dropped {} · PCIe {}", cs.dropped, cs.link)
    } else {
        format!("Dropped {}", cs.dropped)
    };
    let aspect_name =
        super::ASPECT_NAMES[(ASPECT.load(std::sync::atomic::Ordering::SeqCst) & 3) as usize];
    let row2 = osd::format_stats_row2(
        cs.signal,
        Some("YUYV"),
        Some(aspect_name),
        SCALE_INTEGER.load(std::sync::atomic::Ordering::SeqCst),
        HWS_AUDIO_CHANNELS,
        muted,
        vol,
        Some(&extra),
    );
    let max_width = osd::stats_max_width(win_w, p.card.width, scale);
    let header_c = CString::new(header).unwrap_or_default();
    let row1_c = CString::new(row1).unwrap_or_default();
    let row2_c = CString::new(row2).unwrap_or_default();
    // SAFETY: r live; strings valid; p.stats valid out.
    unsafe {
        everlive_osd_build_stats(
            r,
            header_c.as_ptr(),
            cs.signal,
            row1_c.as_ptr(),
            row2_c.as_ptr(),
            max_width,
            p.stats_hover_action,
            scale,
            win_w,
            win_h,
            &mut p.stats,
        )
    };
    p.stats_built_ms = now;
    p.stats_dirty = false;
}

/* ------------------------------------------------------------------ */
/* OSD composition (C: draw_osd)                                       */
/* ------------------------------------------------------------------ */

/// C `draw_osd`.
unsafe fn draw_osd(
    p: &mut Presenter,
    cap: &HwsCapture,
    r: *mut SDL_Renderer,
    win: *mut SDL_Window,
) {
    if STREAMER_MODE.load(std::sync::atomic::Ordering::SeqCst) {
        return;
    }
    let card_visible = card_active(p, win) && p.quicknav_is_active() && !p.card.texture.is_null();
    let mut win_w: c_int = 0;
    let mut win_h: c_int = 0;
    // SAFETY: win live; out-pointers valid.
    unsafe { SDL_GetWindowSize(win, &mut win_w, &mut win_h) };
    if win_w <= 0 || win_h <= 0 {
        return;
    }
    let scale = win_h as f32 / 1080.0;
    if card_visible {
        unsafe { draw_card(p, cap, r, win) };
    }
    unsafe { stats_update(p, cap, r, win_w, win_h) };
    if OSD.load(std::sync::atomic::Ordering::SeqCst) && !p.stats.texture.is_null() {
        let bottom = OSD_POS.load(std::sync::atomic::Ordering::SeqCst) == HWS_IPC_OSD_BOTTOM;
        osd::place_stats(
            &mut p.stats_dest,
            &p.stats,
            bottom,
            Some(&p.card_dest),
            card_visible,
            scale,
            win_w,
            win_h,
        );
        // SAFETY: r live; stats/dest valid.
        unsafe {
            everlive_osd_render_stats(r, &p.stats, &p.stats_dest, win_w, win_h);
        }
    }
    if card_visible {
        unsafe { render_tooltip(p, r, win_w, win_h, scale) };
        unsafe { render_popup(p, r, win_w, win_h, scale) };
    }
}

/* ------------------------------------------------------------------ */
/* Embedded pointer polling (C: hws_poll_pointer)                      */
/* ------------------------------------------------------------------ */

/// C `hws_poll_pointer` (X11 build). Inlines the C logic directly; the
/// throttle/last-position statics live in the Presenter.
unsafe fn poll_pointer(p: &mut Presenter, win: *mut SDL_Window) {
    if win.is_null() || PARENT_WINID.load(std::sync::atomic::Ordering::SeqCst) == 0 {
        p.embed_mouse_down = false;
        return;
    }
    {
        let poll_now = now_ms();
        if poll_now.wrapping_sub(p.embed_poll_ms) < 8 {
            return;
        }
        p.embed_poll_ms = poll_now;
    }
    let Some((dpy, this)) = (unsafe { embed_info(win) }) else {
        return;
    };
    // SAFETY: dpy is SDL's live display connection; `this` its window.
    if !unsafe { pointer_hits_window(dpy, this) } {
        p.embed_mouse_down = false;
        p.embed_click_ms = 0;
        return;
    }
    let mut root_ret: Window = 0;
    let mut child_ret: Window = 0;
    let mut root_x: c_int = 0;
    let mut root_y: c_int = 0;
    let mut win_x: c_int = 0;
    let mut win_y: c_int = 0;
    let mut mask: u32 = 0;
    // SAFETY: dpy live; all out-pointers valid.
    if unsafe {
        XQueryPointer(
            dpy,
            default_root_window(dpy),
            &mut root_ret,
            &mut child_ret,
            &mut root_x,
            &mut root_y,
            &mut win_x,
            &mut win_y,
            &mut mask,
        )
    } == 0
    {
        return;
    }
    let mut local_x: c_int = 0;
    let mut local_y: c_int = 0;
    // SAFETY: dpy live; all out-pointers valid.
    if unsafe {
        XTranslateCoordinates(
            dpy,
            default_root_window(dpy),
            this,
            root_x,
            root_y,
            &mut local_x,
            &mut local_y,
            &mut child_ret,
        )
    } == 0
    {
        return;
    }
    {
        let mut xa: XWindowAttributes = unsafe { std::mem::zeroed() };
        let mut ww: c_int = 0;
        let mut wh: c_int = 0;
        // X11 reports physical pixels; SDL mouse events are logical.
        // SAFETY: win live; out-pointers valid.
        unsafe { SDL_GetWindowSize(win, &mut ww, &mut wh) };
        // SAFETY: dpy live; xa valid out-pointer.
        if unsafe { XGetWindowAttributes(dpy, this, &mut xa) } != 0
            && xa.width > 0
            && xa.height > 0
            && ww > 0
            && wh > 0
        {
            local_x = (local_x * ww + xa.width / 2) / xa.width;
            local_y = (local_y * wh + xa.height / 2) / xa.height;
        }
    }
    let _ = (win_x, win_y);
    if (local_x - p.last_local_x).abs() > 1 || (local_y - p.last_local_y).abs() > 1 {
        p.quicknav_wake();
        p.last_local_x = local_x;
        p.last_local_y = local_y;
    }
    unsafe { update_hover(p, win, local_x, local_y) };
    if p.popup_open {
        update_popup_hover(p, local_x, local_y);
    }
    let down = (mask & BUTTON1_MASK) != 0;
    if down && !p.embed_mouse_down {
        let now = now_ms();
        let clicks: u8 = if now.wrapping_sub(p.embed_click_ms) < 450
            && (local_x - p.embed_click_x).abs() < 8
            && (local_y - p.embed_click_y).abs() < 8
        {
            2
        } else {
            1
        };
        let mut event: SDL_Event = unsafe { std::mem::zeroed() };
        event.type_ = SDL_MOUSEBUTTONDOWN;
        event.button.button = SDL_BUTTON_LEFT;
        event.button.state = SDL_PRESSED;
        event.button.clicks = clicks;
        event.button.x = local_x;
        event.button.y = local_y;
        // SAFETY: event is a valid BUTTONDOWN union.
        if !unsafe { handle_mouse(p, &event, win) } && clicks == 2 {
            let mut ww: c_int = 0;
            let mut wh: c_int = 0;
            // SAFETY: win live; out-pointers valid.
            unsafe { SDL_GetWindowSize(win, &mut ww, &mut wh) };
            if local_x >= 0 && local_y >= 0 && local_x < ww && local_y < wh {
                println!("[HUB] TOGGLE_FULLSCREEN");
                super::flush_stdout_pub();
            }
        }
        p.embed_click_ms = now;
        p.embed_click_x = local_x;
        p.embed_click_y = local_y;
    } else if down && p.embed_mouse_down {
        let mut event: SDL_Event = unsafe { std::mem::zeroed() };
        event.type_ = SDL_MOUSEMOTION;
        event.motion.x = local_x;
        event.motion.y = local_y;
        event.motion.state = SDL_BUTTON_LMASK;
        // SAFETY: event is a valid MOTION union.
        unsafe { handle_mouse(p, &event, win) };
    } else if !down && p.embed_mouse_down {
        let mut event: SDL_Event = unsafe { std::mem::zeroed() };
        event.type_ = SDL_MOUSEBUTTONUP;
        event.button.button = SDL_BUTTON_LEFT;
        event.button.state = SDL_RELEASED;
        event.button.x = local_x;
        event.button.y = local_y;
        // SAFETY: event is a valid BUTTONUP union.
        unsafe { handle_mouse(p, &event, win) };
    }
    p.embed_mouse_down = down;
}

/* ------------------------------------------------------------------ */
/* Destination rect (C: dest_rect)                                     */
/* ------------------------------------------------------------------ */

/// C `dest_rect`: aspect/scale-aware presentation rectangle.
fn dest_rect(win_w: c_int, win_h: c_int, fw: u32, fh: u32) -> SDL_Rect {
    let mut d = SDL_Rect {
        x: 0,
        y: 0,
        w: win_w,
        h: win_h,
    };
    let aspect = ASPECT.load(std::sync::atomic::Ordering::SeqCst);
    if fw == 0 || fh == 0 || aspect == super::ASPECT_STRETCH {
        return d;
    }
    if SCALE_INTEGER.load(std::sync::atomic::Ordering::SeqCst) && aspect == super::ASPECT_AUTO {
        let k = ((win_w as f64 / fw as f64).min(win_h as f64 / fh as f64)) as c_int;
        if k >= 1 {
            d.w = fw as c_int * k;
            d.h = fh as c_int * k;
            d.x = (win_w - d.w) / 2;
            d.y = (win_h - d.h) / 2;
            return d;
        }
    }
    let ar = if aspect == super::ASPECT_16_9 {
        16.0 / 9.0
    } else if aspect == super::ASPECT_4_3 {
        4.0 / 3.0
    } else {
        fw as f64 / fh as f64
    };
    if win_w as f64 / win_h as f64 > ar {
        d.h = win_h;
        // SAFETY: lround is a pure libm call.
        d.w = unsafe { lround(win_h as f64 * ar) } as c_int;
    } else {
        d.w = win_w;
        // SAFETY: same.
        d.h = unsafe { lround(win_w as f64 / ar) } as c_int;
    }
    d.x = (win_w - d.w) / 2;
    d.y = (win_h - d.h) / 2;
    d
}

/* ------------------------------------------------------------------ */
/* Audio open (C: audio_open)                                          */
/* ------------------------------------------------------------------ */

/// C `audio_open`. Stores the device id in mod.rs's AUDIO_DEV atomic.
///
/// # Safety
/// Must be called on the main thread after `SDL_Init(0)`; SDL audio
/// functions are only valid once the audio subsystem is initialized.
pub unsafe fn audio_open() {
    if !PLAY_AUDIO.load(std::sync::atomic::Ordering::SeqCst)
        || HEADLESS.load(std::sync::atomic::Ordering::SeqCst)
    {
        return;
    }
    // SAFETY: plain SDL call.
    if unsafe { SDL_InitSubSystem(SDL_INIT_AUDIO) } < 0 {
        eprintln!("[HWS-USER][WARN] SDL audio: {}", super::sdl_error_pub());
        return;
    }
    let mut want: SDL_AudioSpec = unsafe { std::mem::zeroed() };
    want.freq = HWS_AUDIO_RATE as c_int;
    want.format = AUDIO_S16LSB;
    want.channels = HWS_AUDIO_CHANNELS as u8;
    want.samples = 512;
    let mut have: SDL_AudioSpec = unsafe { std::mem::zeroed() };
    // SAFETY: want/have valid; NULL device name opens the default.
    let dev = unsafe { SDL_OpenAudioDevice(std::ptr::null(), 0, &want, &mut have, 0) };
    if dev == 0 {
        eprintln!("[HWS-USER][WARN] SDL audio: {}", super::sdl_error_pub());
        return;
    }
    // SAFETY: dev is a live audio device.
    unsafe { SDL_PauseAudioDevice(dev, 0) };
    super::AUDIO_DEV.store(dev, std::sync::atomic::Ordering::SeqCst);
    // SAFETY: SDL_GetCurrentAudioDriver returns a static string.
    let driver = unsafe {
        let ptr = SDL_GetCurrentAudioDriver();
        if ptr.is_null() {
            "unknown".to_string()
        } else {
            std::ffi::CStr::from_ptr(ptr).to_string_lossy().into_owned()
        }
    };
    println!(
        "SDL audio: playing {} Hz, 2 ch, 16-bit via {}",
        have.freq, driver
    );
}

/* ------------------------------------------------------------------ */
/* Window present loop (C: run_window)                                 */
/* ------------------------------------------------------------------ */

/// C `run_window`.
///
/// # Safety
/// Must be called on the main thread with the SDL video subsystem
/// initialized; `cap` must stay alive for the whole present loop (the
/// capture it references is stopped only after this function returns).
pub unsafe fn run_window(cap: &HwsCapture) {
    super::MODE_SWITCH.store(false, std::sync::atomic::Ordering::SeqCst);
    let parent_winid = PARENT_WINID.load(std::sync::atomic::Ordering::SeqCst);
    let mut flags = SDL_WINDOW_RESIZABLE | SDL_WINDOW_ALLOW_HIGHDPI;
    // Create the window GL-capable up front, as the GC573 engine does.
    // Otherwise SDL_CreateRenderer() may recreate it (SDL3/sdl2-compat),
    // and the replacement is a new top-level window outside the Hub.
    if parent_winid != 0 {
        flags |= SDL_WINDOW_HIDDEN | SDL_WINDOW_BORDERLESS | SDL_WINDOW_OPENGL;
    } else if FULLSCREEN.load(std::sync::atomic::Ordering::SeqCst) {
        flags |= SDL_WINDOW_SHOWN | SDL_WINDOW_FULLSCREEN_DESKTOP;
    } else {
        flags |= SDL_WINDOW_SHOWN;
    }
    let title = CString::new(WINDOW_TITLE).unwrap();
    // SAFETY: plain SDL call; title valid.
    let win = unsafe {
        SDL_CreateWindow(
            title.as_ptr(),
            if parent_winid != 0 {
                0
            } else {
                SDL_WINDOWPOS_CENTERED
            },
            if parent_winid != 0 {
                0
            } else {
                SDL_WINDOWPOS_CENTERED
            },
            DEFAULT_WINDOW_W as c_int,
            DEFAULT_WINDOW_H as c_int,
            flags,
        )
    };
    if win.is_null() {
        eprintln!(
            "[HWS-USER][ERROR] SDL_CreateWindow: {}; running headless",
            super::sdl_error_pub()
        );
        HEADLESS.store(true, std::sync::atomic::Ordering::SeqCst);
        return;
    }
    let ok = with(|p| unsafe { embed_attach(p, win) });
    if parent_winid != 0 && !ok {
        // SAFETY: win live.
        unsafe { SDL_DestroyWindow(win) };
        HEADLESS.store(true, std::sync::atomic::Ordering::SeqCst);
        return;
    }
    // SAFETY: win live; plain SDL call.
    let ren = unsafe {
        SDL_CreateRenderer(
            win,
            -1,
            SDL_RENDERER_ACCELERATED
                | if VSYNC.load(std::sync::atomic::Ordering::SeqCst) {
                    SDL_RENDERER_PRESENTVSYNC
                } else {
                    0
                },
        )
    };
    if ren.is_null() {
        eprintln!(
            "[HWS-USER][ERROR] SDL_CreateRenderer: {}; running headless",
            super::sdl_error_pub()
        );
        // SAFETY: win live.
        unsafe { SDL_DestroyWindow(win) };
        HEADLESS.store(true, std::sync::atomic::Ordering::SeqCst);
        return;
    }
    let ok = with(|p| unsafe { embed_attach(p, win) });
    if parent_winid != 0 && !ok {
        // SAFETY: ren/win live.
        unsafe {
            SDL_DestroyRenderer(ren);
            SDL_DestroyWindow(win);
        }
        HEADLESS.store(true, std::sync::atomic::Ordering::SeqCst);
        return;
    }
    // SAFETY: plain toggle value.
    unsafe {
        SDL_ShowCursor(if STREAMER_MODE.load(std::sync::atomic::Ordering::SeqCst) {
            SDL_DISABLE
        } else {
            SDL_ENABLE
        })
    };

    let mut tex: *mut SDL_Texture = std::ptr::null_mut();
    let mut tex_w: u32 = 0;
    let mut tex_h: u32 = 0;
    let mut tex_nosignal = false;
    let mut tex_integer = false;
    let mut last_seq: u64 = 0;
    let mut last_stats: u64 = 0;

    while !QUIT.load(std::sync::atomic::Ordering::SeqCst)
        && !super::MODE_SWITCH.load(std::sync::atomic::Ordering::SeqCst)
    {
        // --- Event processing (presenter lock held) ---
        with(|p| {
            loop {
                let mut e: SDL_Event = unsafe { std::mem::zeroed() };
                // SAFETY: e valid out-pointer.
                if unsafe { SDL_PollEvent(&mut e) } == 0 {
                    break;
                }
                let etype = e.type_;
                if parent_winid != 0
                    && (etype == SDL_MOUSEBUTTONDOWN
                        || etype == SDL_MOUSEBUTTONUP
                        || etype == SDL_MOUSEMOTION)
                {
                    continue;
                }
                if etype == SDL_WINDOWEVENT {
                    // SAFETY: union member active for this event type.
                    let we = unsafe { e.window };
                    if we.event == SDL_WINDOWEVENT_LEAVE {
                        set_hover(p, OsdAction::None);
                    }
                }
                // SAFETY: e is a valid event union.
                if unsafe { handle_mouse(p, &e, win) } {
                    continue;
                }
                if etype == SDL_KEYDOWN {
                    // SAFETY: union member active for this event type.
                    let ke = unsafe { e.key };
                    if ke.repeat == 0 && p.popup_open && ke.keysym.sym == SDLK_ESCAPE {
                        p.popup_open = false;
                        // SAFETY: p.popup valid.
                        unsafe { everlive_osd_destroy_popup(&mut p.popup) };
                        continue;
                    }
                }
                if etype == SDL_QUIT {
                    QUIT.store(true, std::sync::atomic::Ordering::SeqCst);
                } else if etype == SDL_KEYDOWN {
                    // SAFETY: union member active for this event type.
                    let ke = unsafe { e.key };
                    if ke.repeat == 0 {
                        unsafe { handle_key(p, win, ke.keysym.sym, ke.keysym.mod_) };
                    }
                } else if etype == SDL_MOUSEBUTTONDOWN {
                    // SAFETY: union member active for this event type.
                    let b = unsafe { e.button };
                    if b.clicks == 2 && parent_winid == 0 {
                        unsafe { handle_key(p, win, SDLK_F, 0) };
                    }
                }
            }
            p.quicknav_tick();
            p.quicknav_sync_cursor();
        });

        // --- IPC commands (no presenter lock held; apply_cmd locks per cmd) ---
        super::poll_ipc();

        // --- Embed sync + pointer polling (presenter lock held) ---
        with(|p| unsafe {
            embed_sync(p, win);
            if parent_winid != 0 {
                poll_pointer(p, win);
            }
        });

        let mut win_w: c_int = 0;
        let mut win_h: c_int = 0;
        // SAFETY: ren live; out-pointers valid.
        unsafe { SDL_GetRendererOutputSize(ren, &mut win_w, &mut win_h) };

        let mut f = HwsFrameRef::default();
        let have_frame = cap.acquire(
            super::CONSUMER_PRESENT,
            last_seq,
            if VSYNC.load(std::sync::atomic::Ordering::SeqCst) {
                4
            } else {
                8
            },
            &mut f,
        ) == 0;
        if have_frame {
            last_seq = f.seq;
            let scale_integer = SCALE_INTEGER.load(std::sync::atomic::Ordering::SeqCst);
            if tex.is_null()
                || tex_w != f.width
                || tex_h != f.height
                || tex_nosignal
                || tex_integer != scale_integer
            {
                if !tex.is_null() {
                    // SAFETY: tex live.
                    unsafe { SDL_DestroyTexture(tex) };
                }
                // SAFETY: ren live; plain SDL call.
                tex = unsafe {
                    SDL_CreateTexture(
                        ren,
                        SDL_PIXELFORMAT_YUY2,
                        SDL_TEXTUREACCESS_STREAMING,
                        f.width as c_int,
                        f.height as c_int,
                    )
                };
                tex_w = f.width;
                tex_h = f.height;
                tex_integer = scale_integer;
                if !tex.is_null() {
                    // SAFETY: tex live.
                    unsafe {
                        SDL_SetTextureScaleMode(
                            tex,
                            if scale_integer {
                                SDL_SCALE_MODE_NEAREST
                            } else {
                                SDL_SCALE_MODE_LINEAR
                            },
                        )
                    };
                }
            }
            tex_nosignal = false;
            if !tex.is_null() {
                // SAFETY: f.data valid for f.width*f.height*2 bytes (capture
                // hold protocol); tex live.
                unsafe {
                    SDL_UpdateTexture(
                        tex,
                        std::ptr::null(),
                        f.data as *const c_void,
                        (f.width * 2) as c_int,
                    )
                };
            }
            cap.release(super::CONSUMER_PRESENT);
        } else {
            let mut cs = HwsCaptureStatus::default();
            cap.get_status(&mut cs);
            if !cs.signal && !tex_nosignal {
                let ns = super::nosignal_pub();
                if ns
                    .ensure(
                        everlive_core::NO_SIGNAL_DEFAULT_WIDTH,
                        everlive_core::NO_SIGNAL_DEFAULT_HEIGHT,
                    )
                    .is_ok()
                {
                    let w = ns.width();
                    let h = ns.height();
                    if !tex.is_null() {
                        // SAFETY: tex live.
                        unsafe { SDL_DestroyTexture(tex) };
                    }
                    // SAFETY: ren live.
                    tex = unsafe {
                        SDL_CreateTexture(
                            ren,
                            SDL_PIXELFORMAT_YUY2,
                            SDL_TEXTUREACCESS_STREAMING,
                            w as c_int,
                            h as c_int,
                        )
                    };
                    if !tex.is_null() {
                        // SAFETY: tex live; the closure runs while the
                        // no-signal frame buffer is held stable.
                        ns.with_frame(|b| unsafe {
                            SDL_SetTextureScaleMode(tex, SDL_SCALE_MODE_LINEAR);
                            SDL_UpdateTexture(
                                tex,
                                std::ptr::null(),
                                b.as_ptr() as *const c_void,
                                (w * 2) as c_int,
                            );
                        });
                    }
                    tex_w = w;
                    tex_h = h;
                    tex_nosignal = true;
                }
            } else if !VSYNC.load(std::sync::atomic::Ordering::SeqCst) {
                // Nothing new; avoid re-presenting the same frame in a busy loop.
                // SAFETY: plain SDL call.
                unsafe { SDL_Delay(1) };
            }
        }

        // --- Render ---
        // SAFETY: ren live.
        unsafe {
            SDL_SetRenderDrawColor(ren, 0, 0, 0, 255);
            SDL_RenderClear(ren);
        }
        if !tex.is_null() {
            let d = if tex_nosignal {
                SDL_Rect {
                    x: 0,
                    y: 0,
                    w: win_w,
                    h: win_h,
                }
            } else {
                dest_rect(win_w, win_h, tex_w, tex_h)
            };
            // SAFETY: ren/tex live; rect valid.
            unsafe { SDL_RenderCopy(ren, tex, std::ptr::null(), &d) };
        }
        with(|p| unsafe {
            draw_osd(p, cap, ren, win);
            let (_, toast_until, _) = super::toast_snapshot();
            if now_ms() < toast_until && !p.popup_open {
                draw_toast_box(p, ren, win, win_w, win_h);
            }
        });
        // SAFETY: ren live.
        unsafe { SDL_RenderPresent(ren) };

        if now_ms().wrapping_sub(last_stats) >= 1000 {
            last_stats = now_ms();
            super::publish_stats(cap);
            super::log_status(cap);
        }
    }
    cap.release(super::CONSUMER_PRESENT);
    if !tex.is_null() {
        // SAFETY: tex live.
        unsafe { SDL_DestroyTexture(tex) };
    }
    with(|p| unsafe {
        everlive_osd_destroy_card(&mut p.card);
        everlive_osd_destroy_popup(&mut p.popup);
        if !p.toast_texture.is_null() {
            SDL_DestroyTexture(p.toast_texture as *mut SDL_Texture);
            p.toast_texture = std::ptr::null_mut();
        }
    });
    // SAFETY: ren/win live.
    unsafe {
        SDL_DestroyRenderer(ren);
        SDL_DestroyWindow(win);
    }
}
