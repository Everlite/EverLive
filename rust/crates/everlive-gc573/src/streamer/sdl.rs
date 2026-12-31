//! Port of `gc573_streamer_sdl.c` — SDL presentation, scaling, and X11
//! embedding.
//!
//! Ported: scale/OSD-position/aspect name+parse helpers, `aspect_ratio`,
//! `fit_destination`, `fit_destination_integer`, `apply_scale_mode`,
//! `ensure_texture`, `render_frame`, `apply_app_identity`, the window-icon
//! lookup and `set_window_icon`, `colorspace_short`, and the X11 embed
//! complex (`embed_poll_pointer`, `embed_revert_focus`,
//! `embed_forward_key`, `embed_window_attach`, `embed_window_sync_size`),
//! and the presentation complex (`presentation_open`,
//! `presentation_destroy`, `switch_output_mode`,
//! `sdl_present_active_frame`).
//!
//! **Deferred boundary:** the `VK_LAYER_EVERLIVE_pacer` Vulkan layer
//! itself (`everlive_vk_pacer.c`, a separately loaded
//! `libeverlive-vk-pacer.so`) is not userd code; the userd side
//! (env/manifest/dlsym wiring) lives in `everlive_core::framegen` and
//! `streamer/framegen.rs`.

use std::ffi::{c_char, c_void, CStr, CString};
use std::io::Write as _;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU64, Ordering};

use libc::{c_int, c_uint};

use everlive_core::framegen::update_pacer_hz;

use crate::hdr::{hdr_active, hdr_label};
use crate::it6805::{
    VideoSignal, GC573_USER_COLORSPACE_RGB, GC573_USER_COLORSPACE_YCBCR420,
    GC573_USER_COLORSPACE_YCBCR422, GC573_USER_COLORSPACE_YCBCR444,
};

use super::framegen::{
    framegen_create_window, framegen_desired_driver, framegen_path_wanted, framegen_prepare_vulkan,
};
use super::led::StandbyState;
use super::osd::{
    help_destroy, help_render, osd_destroy, osd_handle_mouse, osd_note_dma_age, osd_render,
    osd_update, osd_update_hover, osd_update_popup_hover, quicknav_sync_cursor, quicknav_wake,
    toast_render,
};
use super::output::{v4l2_pump_running, v4l2_sink_path_set, v4l2_sink_write_guarded};
use super::preview::{preview_bytes, preview_release, preview_take, preview_taken_age_us};
use super::sdl_ffi::*;
use super::stream_audio::AudioStream;
use super::x11_ffi::*;
use super::{
    aspect_from_i32, now_ms, now_us, with_framegen, OsdPosition, PresentDriver, StreamAspect,
    StreamScale, ASPECT, AUDIO_MUTE_FLAG, DEFAULT_WINDOW_HEIGHT, DEFAULT_WINDOW_WIDTH,
    EMBED_LAST_H, EMBED_LAST_W, EVERLIVE_APP_NAME, EVERLIVE_WM_CLASS, FG_FALLBACK, HEADLESS,
    PARENT_WINID, POPUP_OPEN, PRESENT_DRIVER, SCALE_APPLIED, SCALE_MODE, VSYNC,
};

// libm `lroundf` (the libc crate does not export it); same declaration as
// osd.rs uses.
#[link(name = "m")]
extern "C" {
    fn lroundf(x: f32) -> libc::c_long;
}

/// `fit_destination()` — letterbox `src_aspect` into the window rect.
/// Pure integer/float math, bit-identical to C (same operation order).
pub fn fit_destination(dst: &mut SDL_Rect, win_w: c_int, win_h: c_int, src_aspect: f32) {
    dst.x = 0;
    dst.y = 0;
    dst.w = win_w;
    dst.h = win_h;

    // "stretch": use the whole window, ignoring the source aspect.
    if src_aspect <= 0.0 {
        return;
    }

    let win_aspect = win_w as f32 / win_h as f32;

    if win_aspect > src_aspect {
        dst.h = win_h;
        dst.w = (win_h as f32 * src_aspect) as c_int;
        dst.x = (win_w - dst.w) / 2;
    } else {
        dst.w = win_w;
        dst.h = (win_w as f32 / src_aspect) as c_int;
        dst.y = (win_h - dst.h) / 2;
    }
}

/// `apply_scale_mode()` — set the render scale quality hint (covers
/// textures created later) and the per-texture scale mode when non-null.
///
/// # Safety
/// `texture` must be a live SDL_Texture or null.
pub unsafe fn apply_scale_mode(texture: *mut SDL_Texture, mode: StreamScale) {
    let quality = if mode == StreamScale::Integer {
        b"0\0".as_ptr()
    } else {
        b"1\0".as_ptr()
    };
    // SAFETY: static NUL-terminated strings.
    unsafe {
        SDL_SetHint(
            SDL_HINT_RENDER_SCALE_QUALITY.as_ptr() as *const libc::c_char,
            quality as *const libc::c_char,
        )
    };
    if !texture.is_null() {
        // SAFETY: caller guarantees a live texture (function contract).
        unsafe {
            SDL_SetTextureScaleMode(
                texture,
                if mode == StreamScale::Integer {
                    SDL_SCALE_MODE_NEAREST
                } else {
                    SDL_SCALE_MODE_LINEAR
                },
            )
        };
    }
}

/// `ensure_texture()` — recreate the streaming YUY2 texture when the
/// geometry changed; keeps the current scale mode on new textures.
///
/// # Safety
/// `renderer` must be a live SDL_Renderer; `texture` must point to
/// a live SDL_Texture pointer or null (owned by the caller, destroyed and
/// replaced here exactly like C).
pub unsafe fn ensure_texture(
    renderer: *mut SDL_Renderer,
    texture: *mut *mut SDL_Texture,
    width: u32,
    height: u32,
) -> i32 {
    // SAFETY: caller contract (function docs).
    let cur = unsafe { *texture };
    if !cur.is_null() {
        let mut tw: c_int = 0;
        let mut th: c_int = 0;
        // SAFETY: `cur` is a live texture per the caller contract.
        unsafe {
            SDL_QueryTexture(
                cur,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                &mut tw,
                &mut th,
            )
        };
        if tw == width as c_int && th == height as c_int {
            return 0;
        }
    }

    // SAFETY: `renderer` is live per the caller contract.
    let new_texture = unsafe {
        SDL_CreateTexture(
            renderer,
            SDL_PIXELFORMAT_YUY2,
            SDL_TEXTUREACCESS_STREAMING,
            width as c_int,
            height as c_int,
        )
    };
    if new_texture.is_null() {
        // SAFETY: SDL_GetError returns a valid static string.
        let err = unsafe { sdl_error_string() };
        pr_err!("SDL_CreateTexture({}x{}) failed: {}", width, height, err);
        return -libc::EIO;
    }

    // New textures are created with the current filtering mode.
    let mode = current_scale_mode();
    // SAFETY: `new_texture` was just created by SDL and is live.
    unsafe { apply_scale_mode(new_texture, mode) };
    SCALE_APPLIED.store(
        SCALE_MODE.load(std::sync::atomic::Ordering::Relaxed),
        std::sync::atomic::Ordering::Relaxed,
    );

    if !cur.is_null() {
        // SAFETY: `cur` is a live texture per the caller contract; it is
        // replaced immediately afterwards.
        unsafe { SDL_DestroyTexture(cur) };
    }
    // SAFETY: caller contract — `texture` is a valid out-pointer.
    unsafe { *texture = new_texture };
    0
}

/// C: `aspect_name` (gc573_streamer_sdl.c). The rest of that file lands
/// with the SDL presentation slice.
pub fn aspect_name(aspect: StreamAspect) -> &'static str {
    match aspect {
        StreamAspect::Sixteen9 => "16:9",
        StreamAspect::Four3 => "4:3",
        StreamAspect::Stretch => "stretch",
        StreamAspect::Auto => "auto",
    }
}

// ---------------------------------------------------------------------------
// Scale / OSD-position / aspect helpers (C: scale_name .. parse_aspect)
// ---------------------------------------------------------------------------

/// C: `scale_name`.
pub fn scale_name(mode: StreamScale) -> &'static str {
    match mode {
        StreamScale::Integer => "integer",
        _ => "fit",
    }
}

/// C: `parse_scale` — returns the parsed mode (C: bool + out-param).
/// C's `strcasecmp` runs in the C locale (no setlocale call in the
/// program), folding only ASCII A-Z — exactly `eq_ignore_ascii_case`.
pub fn parse_scale(value: &str) -> Option<StreamScale> {
    if value.is_empty() {
        return None;
    }
    if value.eq_ignore_ascii_case("fit")
        || value.eq_ignore_ascii_case("aspect")
        || value.eq_ignore_ascii_case("linear")
    {
        return Some(StreamScale::Fit);
    }
    if value.eq_ignore_ascii_case("integer")
        || value.eq_ignore_ascii_case("nearest")
        || value.eq_ignore_ascii_case("pixel")
    {
        return Some(StreamScale::Integer);
    }
    None
}

/// C: `osd_pos_name`.
pub fn osd_pos_name(pos: OsdPosition) -> &'static str {
    if pos == OsdPosition::Bottom {
        "bottom"
    } else {
        "top"
    }
}

/// C: `parse_osd_pos`.
pub fn parse_osd_pos(value: &str) -> Option<OsdPosition> {
    if value.is_empty() {
        return None;
    }
    if value.eq_ignore_ascii_case("top")
        || value.eq_ignore_ascii_case("tr")
        || value.eq_ignore_ascii_case("tl")
        || value.eq_ignore_ascii_case("top-right")
        || value.eq_ignore_ascii_case("top-left")
    {
        return Some(OsdPosition::Top);
    }
    if value.eq_ignore_ascii_case("bottom")
        || value.eq_ignore_ascii_case("br")
        || value.eq_ignore_ascii_case("bl")
        || value.eq_ignore_ascii_case("bottom-right")
        || value.eq_ignore_ascii_case("bottom-left")
    {
        return Some(OsdPosition::Bottom);
    }
    None
}

/// C: `aspect_ratio` — a return value <= 0 means "fill the window"
/// (stretch). C's `default:` arm (ASPECT_AUTO and any invalid value)
/// returns `auto_aspect`.
pub fn aspect_ratio(aspect: StreamAspect, auto_aspect: f32) -> f32 {
    match aspect {
        StreamAspect::Sixteen9 => 16.0 / 9.0,
        StreamAspect::Four3 => 4.0 / 3.0,
        StreamAspect::Stretch => 0.0,
        StreamAspect::Auto => auto_aspect,
    }
}

/// C: `parse_aspect`.
pub fn parse_aspect(value: &str) -> Option<StreamAspect> {
    if value.is_empty() {
        return None;
    }
    if value.eq_ignore_ascii_case("auto") {
        return Some(StreamAspect::Auto);
    }
    if value.eq_ignore_ascii_case("16:9") || value.eq_ignore_ascii_case("16/9") {
        return Some(StreamAspect::Sixteen9);
    }
    if value.eq_ignore_ascii_case("4:3") || value.eq_ignore_ascii_case("4/3") {
        return Some(StreamAspect::Four3);
    }
    if value.eq_ignore_ascii_case("stretch") || value.eq_ignore_ascii_case("fill") {
        return Some(StreamAspect::Stretch);
    }
    None
}

/// Current `g_scale_mode` as an enum (C reads the raw enum global;
/// any value other than SCALE_INTEGER behaves as SCALE_FIT everywhere).
fn current_scale_mode() -> StreamScale {
    match SCALE_MODE.load(Ordering::Relaxed) {
        1 => StreamScale::Integer,
        _ => StreamScale::Fit,
    }
}

// ---------------------------------------------------------------------------
// Integer fit (C: fit_destination_integer)
// ---------------------------------------------------------------------------

/// C: `fit_destination_integer` — largest whole multiple of the source
/// that still fits. Returns false when the monitor cannot hold one full
/// copy (integer scaling cannot shrink; the caller falls back to the
/// bilinear aspect fit) or for anamorphic content.
fn fit_destination_integer(
    dst: &mut SDL_Rect,
    win_w: c_int,
    win_h: c_int,
    src_w: c_int,
    src_h: c_int,
    display_aspect: f32,
) -> bool {
    if src_w <= 0 || src_h <= 0 || win_w <= 0 || win_h <= 0 {
        return false;
    }
    // C: `if (!(display_aspect > 0.0f))` — rejects NaN as well; written as
    // `is_nan() || <= 0.0`, which is equivalent for every f32 value.
    if display_aspect.is_nan() || display_aspect <= 0.0 {
        return false;
    }
    // Picture width measured in square pixels (pixel-aspect correction).
    // SAFETY: lroundf is a pure libm function.
    let disp_w = unsafe { lroundf(src_h as f32 * display_aspect) } as c_int;
    if disp_w <= 0 {
        return false;
    }
    // Anamorphic content (e.g. 3840x1080 squeezed into 16:9) would need
    // a fractional horizontal factor; fall back to the aspect fit.
    if disp_w < src_w {
        return false;
    }
    let scale_x = win_w / disp_w;
    let scale_y = win_h / src_h;
    let scale = if scale_x < scale_y { scale_x } else { scale_y };
    if scale < 1 {
        // Downscale is never integer.
        return false;
    }
    dst.w = disp_w * scale;
    dst.h = src_h * scale;
    dst.x = (win_w - dst.w) / 2;
    dst.y = (win_h - dst.h) / 2;
    // YUYV is 4:2:2: an odd destination x shifts the chroma pairing by
    // one source pixel per column (colour fringing on text).
    dst.x &= !1;
    true
}

// ---------------------------------------------------------------------------
// Colorspace label (C: colorspace_short)
// ---------------------------------------------------------------------------

/// C: `colorspace_short` — `None` mirrors C's NULL return.
pub fn colorspace_short(colorspace: u8) -> Option<&'static str> {
    match colorspace {
        GC573_USER_COLORSPACE_RGB => Some("RGB"),
        GC573_USER_COLORSPACE_YCBCR422 => Some("YUV422"),
        GC573_USER_COLORSPACE_YCBCR444 => Some("YUV444"),
        GC573_USER_COLORSPACE_YCBCR420 => Some("YUV420"),
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// App identity (C: apply_app_identity)
// ---------------------------------------------------------------------------

/// C: `apply_app_identity` — SDL hints plus non-overwriting environment
/// variables for PipeWire/PulseAudio.
pub fn apply_app_identity() {
    let app_name = CString::new(EVERLIVE_APP_NAME).expect("app name has no interior NUL");
    let wm_class = CString::new(EVERLIVE_WM_CLASS).expect("wm class has no interior NUL");
    let stream_name = CString::new(format!("{EVERLIVE_APP_NAME} Audio")).expect("no interior NUL");
    // SAFETY: all pointers are live CStrings or static NUL-terminated
    // byte strings for the duration of the calls.
    unsafe {
        SDL_SetHint(
            SDL_HINT_APP_NAME.as_ptr() as *const c_char,
            app_name.as_ptr(),
        );
        SDL_SetHint(
            b"SDL_AUDIO_DEVICE_APP_NAME\0".as_ptr() as *const c_char,
            app_name.as_ptr(),
        );
        SDL_SetHint(
            b"SDL_AUDIO_DEVICE_STREAM_NAME\0".as_ptr() as *const c_char,
            stream_name.as_ptr(),
        );
        SDL_SetHint(
            b"SDL_AUDIO_DEVICE_STREAM_ROLE\0".as_ptr() as *const c_char,
            b"game\0".as_ptr() as *const c_char,
        );
        SDL_SetHint(
            b"SDL_VIDEO_X11_WMCLASS\0".as_ptr() as *const c_char,
            wm_class.as_ptr(),
        );
        SDL_SetHint(
            b"SDL_VIDEO_WAYLAND_WMCLASS\0".as_ptr() as *const c_char,
            wm_class.as_ptr(),
        );
    }

    // PipeWire and PulseAudio read these while creating the stream. A
    // non-overwriting setenv() keeps an explicit user override intact.
    // The PIPEWIRE_PROPS value is the exact C string concatenation:
    // "{ application.name = \"<APP>\" application.icon-name = \"everlive\"
    //  application.id = \"everlive\" media.role = \"game\" }".
    let pipewire_props = CString::new(format!(
        "{{ application.name = \"{EVERLIVE_APP_NAME}\" application.icon-name = \"everlive\" application.id = \"everlive\" media.role = \"game\" }}"
    ))
    .expect("no interior NUL");
    let icon_name = CString::new("everlive").expect("no interior NUL");
    let role = CString::new("game").expect("no interior NUL");
    // SAFETY: all pointers are live CStrings / static NUL-terminated
    // strings; overwrite=0 mirrors C.
    unsafe {
        libc::setenv(
            b"PIPEWIRE_PROPS\0".as_ptr() as *const c_char,
            pipewire_props.as_ptr(),
            0,
        );
        libc::setenv(
            b"PULSE_PROP_application.name\0".as_ptr() as *const c_char,
            app_name.as_ptr(),
            0,
        );
        libc::setenv(
            b"PULSE_PROP_application.icon_name\0".as_ptr() as *const c_char,
            icon_name.as_ptr(),
            0,
        );
        libc::setenv(
            b"PULSE_PROP_media.role\0".as_ptr() as *const c_char,
            role.as_ptr(),
            0,
        );
    }
}

// ---------------------------------------------------------------------------
// Window icon (C: icon_file_readable / find_window_icon / set_window_icon)
// ---------------------------------------------------------------------------

/// C: `icon_file_readable`.
fn icon_file_readable(path: &CString) -> bool {
    !path.as_bytes().is_empty()
        // SAFETY: `path` is a live NUL-terminated CString.
        && unsafe { libc::access(path.as_ptr(), libc::R_OK) } == 0
}

/// C: `find_window_icon` — first readable candidate wins. C returns a
/// pointer to a static buffer or a string literal; the single call site
/// uses the result immediately, so an owned CString is equivalent.
fn find_window_icon() -> Option<CString> {
    const PATH_MAX: usize = 4096;
    let mut exe_path = [0u8; PATH_MAX];
    // SAFETY: `exe_path` is a valid writable buffer of PATH_MAX bytes;
    // the path argument is a static NUL-terminated string.
    let len = unsafe {
        libc::readlink(
            b"/proc/self/exe\0".as_ptr() as *const c_char,
            exe_path.as_mut_ptr() as *mut c_char,
            exe_path.len() - 1,
        )
    };
    let exe_dir: Vec<u8> = if len > 0 {
        let len = len as usize;
        exe_path[len] = 0;
        match exe_path[..len].iter().rposition(|&b| b == b'/') {
            Some(slash) => exe_path[..slash].to_vec(),
            None => b".".to_vec(),
        }
    } else {
        b".".to_vec()
    };

    let dir = String::from_utf8_lossy(&exe_dir).into_owned();
    let candidates = [
        "/usr/share/everlive/icons/everlive.bmp".to_string(),
        "/usr/local/share/everlive/icons/everlive.bmp".to_string(),
        "/usr/share/pixmaps/everlive.bmp".to_string(),
        format!("{dir}/everlive.bmp"),
        "everlive.bmp".to_string(),
    ];
    for candidate in &candidates {
        let path = CString::new(candidate.as_str()).expect("path has no interior NUL");
        if icon_file_readable(&path) {
            return Some(path);
        }
    }
    None
}

const EMBEDDED_ICON_BMP: &[u8] = include_bytes!("../../assets/everlive.bmp");

/// C: `set_window_icon`.
///
/// # Safety
/// `window` must be null or a valid SDL_Window.
pub unsafe fn set_window_icon(window: *mut SDL_Window) {
    if window.is_null() {
        return;
    }
    let mut icon: *mut SDL_Surface = null_mut();
    let mut loaded_from: Option<String> = None;
    if let Some(icon_path) = find_window_icon() {
        let loaded = unsafe { sdl_load_bmp(icon_path.as_ptr()) };
        if !loaded.is_null() {
            icon = loaded;
            loaded_from = Some(icon_path.to_string_lossy().into_owned());
        }
    }
    if icon.is_null() {
        let rw = unsafe {
            everlive_osd::sdl_ffi::SDL_RWFromConstMem(
                EMBEDDED_ICON_BMP.as_ptr().cast(),
                EMBEDDED_ICON_BMP.len() as c_int,
            )
        };
        if !rw.is_null() {
            icon = unsafe { everlive_osd::sdl_ffi::SDL_LoadBMP_RW(rw, 1) };
            if !icon.is_null() {
                loaded_from = Some("embedded".to_string());
            }
        }
    }
    if icon.is_null() {
        let err = unsafe { sdl_error_string() };
        pr_warn!("Cannot load window icon everlive.bmp: {}", err);
        return;
    }
    // SDL_SetWindowIcon copies the surface, so it can be freed right away.
    // SAFETY: `window` valid per caller contract; `icon` from the load
    // above.
    unsafe {
        SDL_SetWindowIcon(window, icon);
        SDL_FreeSurface(icon);
    }
    if let Some(src) = loaded_from {
        pr_info!("Window icon: {}", src);
    }
}

// ---------------------------------------------------------------------------
// Frame render (C: render_frame)
// ---------------------------------------------------------------------------

/// C: `render_frame`.
///
/// # Safety
/// `window`/`renderer`/`texture` must be null or valid SDL objects
/// (`texture` may be null — C passes it straight to SDL_RenderCopy).
pub unsafe fn render_frame(
    window: *mut SDL_Window,
    renderer: *mut SDL_Renderer,
    texture: *mut SDL_Texture,
    src_aspect: f32,
    src_w: c_int,
    src_h: c_int,
) {
    let mut win_w: c_int = 0;
    let mut win_h: c_int = 0;
    // SAFETY: caller contract.
    unsafe { SDL_GetWindowSize(window, &mut win_w, &mut win_h) };
    if win_w <= 0 || win_h <= 0 {
        return;
    }

    if SCALE_APPLIED.load(Ordering::Relaxed) != SCALE_MODE.load(Ordering::Relaxed) {
        // SAFETY: caller contract; apply_scale_mode handles a null
        // texture like C.
        unsafe { apply_scale_mode(texture, current_scale_mode()) };
        SCALE_APPLIED.store(SCALE_MODE.load(Ordering::Relaxed), Ordering::Relaxed);
    }

    let mut dst = SDL_Rect::default();
    if current_scale_mode() != StreamScale::Integer
        || !fit_destination_integer(&mut dst, win_w, win_h, src_w, src_h, src_aspect)
    {
        fit_destination(&mut dst, win_w, win_h, src_aspect);
    }

    // SAFETY: caller contract.
    unsafe {
        SDL_SetRenderDrawColor(renderer, 0, 0, 0, 255);
        SDL_RenderClear(renderer);
        SDL_RenderCopy(renderer, texture, std::ptr::null(), &dst);
    }
    // SAFETY: caller contract; single-writer render-thread contract for
    // the OSD module (module docs of `super::osd`).
    unsafe {
        osd_render(renderer, window);
        help_render(renderer, window);
        toast_render(renderer, window);
        SDL_RenderPresent(renderer);
    }
}

// ---------------------------------------------------------------------------
// X11 embedding (C: x11_ignore_error .. embed_window_sync_size)
// ---------------------------------------------------------------------------
//
// The C file guards these with `#if defined(SDL_VIDEO_DRIVER_X11)`; this
// crate links libX11 unconditionally (see `x11_ffi`), so the X11 path is
// always compiled. The runtime `subsystem != SDL_SYSWM_X11` checks mirror
// C's behavior when SDL runs on another video driver.

/* File-scope embed state (C: static globals in gc573_streamer_sdl.c).
 * Accessed from the render/main thread only; atomics mirror C's plain
 * globals while keeping aliasing rules explicit. */
static EMBED_MOUSE_DOWN: AtomicBool = AtomicBool::new(false);
static EMBED_CLICK_MS: AtomicU64 = AtomicU64::new(0);
static EMBED_CLICK_X: AtomicI32 = AtomicI32::new(0);
static EMBED_CLICK_Y: AtomicI32 = AtomicI32::new(0);
static EMBED_LAST_SYNC_MS: AtomicU64 = AtomicU64::new(0);
/* Function-local statics of embed_poll_pointer (C: static locals). */
static EMBED_LAST_POLL_MS: AtomicU64 = AtomicU64::new(0);
static EMBED_LAST_LOCAL_X: AtomicI32 = AtomicI32::new(-1);
static EMBED_LAST_LOCAL_Y: AtomicI32 = AtomicI32::new(-1);

/// `SDL_VERSION(&info.version)` — must match the headers the C code
/// builds against (ground truth: SDL 2.32.76, /tmp/sdlgt/gt), otherwise
/// SDL_GetWindowWMInfo rejects the call.
fn sdl_version() -> SDL_version {
    SDL_version {
        major: 2,
        minor: 32,
        patch: 76,
    }
}

/// Zero-initialized `SDL_SysWMinfo` with the version field set —
/// mirrors C's `SDL_SysWMinfo info; SDL_VERSION(&info.version);`.
fn syswm_info() -> SDL_SysWMinfo {
    SDL_SysWMinfo {
        version: sdl_version(),
        subsystem: 0,
        info: SDL_SysWMinfoUnion { padding: [0; 64] },
    }
}

/// C: `x11_ignore_error` — swallows X errors from the embed operations
/// (the parent window may disappear mid-operation).
unsafe extern "C" fn x11_ignore_error(_dpy: *mut Display, _ev: *mut XErrorEvent) -> c_int {
    0
}

/// C: `embed_revert_focus`.
///
/// # Safety
/// `window` must be null or a valid SDL_Window.
pub unsafe fn embed_revert_focus(window: *mut SDL_Window) {
    let parent_winid = PARENT_WINID.load(Ordering::Relaxed);
    if window.is_null() || parent_winid == 0 {
        return;
    }
    let mut wminfo = syswm_info();
    // SAFETY: caller contract; `wminfo` is a valid out-pointer.
    if unsafe { SDL_GetWindowWMInfo(window, &mut wminfo) } != 0 && wminfo.subsystem == SDL_SYSWM_X11
    {
        // SAFETY: subsystem checked above; the x11 union member is active.
        let dpy = unsafe { wminfo.info.x11.display } as *mut Display;
        // SAFETY: `dpy` is SDL's live display connection.
        let old_handler = unsafe { XSetErrorHandler(Some(x11_ignore_error)) };
        // SAFETY: `dpy` live; the parent winid comes from the Hub
        // handshake (C stores it in g_parent_winid).
        unsafe {
            XSetInputFocus(dpy, parent_winid as Window, REVERT_TO_PARENT, CURRENT_TIME);
            XFlush(dpy);
        }
        // SAFETY: restore the previous handler.
        unsafe { XSetErrorHandler(old_handler) };
    }
}

/// C: `embed_forward_key`.
///
/// # Safety
/// `window` must be null or a valid SDL_Window; `ev` null or a valid
/// SDL_Event. Union members are read under the same conditions as C
/// (including the untyped `ev->key.keysym.mod` read, which is sound
/// here because every bit pattern is a valid u16).
pub unsafe fn embed_forward_key(
    window: *mut SDL_Window,
    ev: *const SDL_Event,
    fallback_sym: KeySym,
) {
    let parent_winid = PARENT_WINID.load(Ordering::Relaxed);
    if window.is_null() || parent_winid == 0 {
        return;
    }
    let mut wminfo = syswm_info();
    // SAFETY: caller contract.
    if unsafe { SDL_GetWindowWMInfo(window, &mut wminfo) } == 0 || wminfo.subsystem != SDL_SYSWM_X11
    {
        return;
    }
    // SAFETY: subsystem checked above; the x11 union member is active.
    let dpy = unsafe { wminfo.info.x11.display } as *mut Display;
    let parent = parent_winid as Window;
    // SAFETY: `dpy` is SDL's live display connection.
    let old_handler = unsafe { XSetErrorHandler(Some(x11_ignore_error)) };
    let mut sym: KeySym = fallback_sym;

    if sym == NO_SYMBOL && !ev.is_null() {
        // SAFETY: `ev` valid per caller contract.
        let ty = unsafe { (*ev).type_ };
        if ty == SDL_KEYDOWN || ty == SDL_KEYUP {
            // SAFETY: type tag checked above; the key member is active.
            let key_sym = unsafe { (*ev).key.keysym.sym };
            // C: switch (ev->key.keysym.sym) with `default: break;`
            // (leaves sym unchanged).
            sym = match key_sym {
                SDLK_F => XK_F,
                SDLK_F11 => XK_F11,
                SDLK_ESCAPE => XK_ESCAPE,
                SDLK_M => XK_M,
                SDLK_TAB => XK_TAB,
                SDLK_G => XK_G,
                SDLK_Q => XK_ESCAPE,
                SDLK_P => XK_P,
                SDLK_Z => XK_Z,
                SDLK_A => XK_A,
                SDLK_L => XK_L,
                SDLK_1 => XK_1,
                SDLK_I => XK_I,
                SDLK_H => XK_H,
                SDLK_PLUS | SDLK_KP_PLUS | SDLK_EQUALS => XK_PLUS,
                SDLK_MINUS | SDLK_KP_MINUS => XK_MINUS,
                SDLK_F1 => XK_F1,
                SDLK_R => XK_R,
                SDLK_T => XK_T,
                _ => sym,
            };
        }
    }

    // SAFETY: all-zero is a valid XKeyEvent (POD; pointers become null
    // and are overwritten below where required).
    let mut xev: XKeyEvent = unsafe { std::mem::zeroed() };
    // SAFETY: `ev` valid per caller contract (null-checked).
    xev.type_ = if !ev.is_null() && unsafe { (*ev).type_ } == SDL_KEYUP {
        KEY_RELEASE
    } else {
        KEY_PRESS
    };
    xev.display = dpy;
    xev.window = parent;
    // SAFETY: `dpy` live per above.
    xev.root = unsafe { default_root_window(dpy) };
    xev.subwindow = 0;
    xev.time = CURRENT_TIME;
    xev.x = 1;
    xev.y = 1;
    xev.x_root = 1;
    xev.y_root = 1;
    xev.state = 0;
    if !ev.is_null() {
        // SAFETY: `ev` valid per caller contract. C reads
        // `ev->key.keysym.mod` here without checking the event type.
        let mods = unsafe { (*ev).key.keysym.mod_ };
        if mods & KMOD_SHIFT != 0 {
            xev.state |= SHIFT_MASK;
        }
        if mods & KMOD_CTRL != 0 {
            xev.state |= CONTROL_MASK;
        }
        if mods & KMOD_ALT != 0 {
            xev.state |= MOD1_MASK;
        }
    }

    if sym != NO_SYMBOL {
        // SAFETY: `dpy` live; `sym` is a keysym value.
        xev.keycode = unsafe { XKeysymToKeycode(dpy, sym) } as c_uint;
        if xev.keycode != 0 {
            // SAFETY: `dpy`/`parent` valid; `xev` outlives the call.
            // C passes `(XEvent *)&xev` — the same pointer value.
            unsafe {
                XSendEvent(
                    dpy,
                    parent,
                    TRUE,
                    KEY_PRESS_MASK | KEY_RELEASE_MASK,
                    &mut xev as *mut XKeyEvent as *mut XEvent,
                )
            };
        }
    }
    // SAFETY: `dpy`/`parent` valid per above.
    unsafe {
        XSetInputFocus(dpy, parent, REVERT_TO_PARENT, CURRENT_TIME);
        XFlush(dpy);
        XSetErrorHandler(old_handler);
    }
}

/// C: `embed_window_attach`.
///
/// # Safety
/// `window` must be null or a valid SDL_Window.
pub unsafe fn embed_window_attach(window: *mut SDL_Window) -> bool {
    let parent_winid = PARENT_WINID.load(Ordering::Relaxed);
    if window.is_null() || parent_winid == 0 {
        return true;
    }
    let mut wminfo = syswm_info();
    // SAFETY: caller contract.
    if unsafe { SDL_GetWindowWMInfo(window, &mut wminfo) } == 0 || wminfo.subsystem != SDL_SYSWM_X11
    {
        pr_warn!(
            "Embedded mode requested (0x{:x}), but SDL is not using X11",
            parent_winid
        );
        return false;
    }
    // SAFETY: subsystem checked above; the x11 union member is active.
    let dpy = unsafe { wminfo.info.x11.display } as *mut Display;
    let sdl_xwin = unsafe { wminfo.info.x11.window } as Window;
    let parent_xwin = parent_winid as Window;

    // SAFETY: `dpy` is SDL's live display connection.
    let old_handler = unsafe { XSetErrorHandler(Some(x11_ignore_error)) };
    // SAFETY: all-zero is a valid XWindowAttributes (POD; pointers
    // become null and XGetWindowAttributes fills the struct on success).
    let mut attr: XWindowAttributes = unsafe { std::mem::zeroed() };
    // SAFETY: `dpy`/`parent_xwin` valid; `attr` a valid out-pointer.
    if unsafe { XGetWindowAttributes(dpy, parent_xwin, &mut attr) } == 0 {
        // SAFETY: restore the previous handler.
        unsafe { XSetErrorHandler(old_handler) };
        pr_warn!(
            "Embedded parent X11 window 0x{:x} is unavailable",
            parent_winid
        );
        return false;
    }
    let (mut last_w, mut last_h) = (attr.width, attr.height);
    if last_w <= 1 || last_h <= 1 {
        last_w = DEFAULT_WINDOW_WIDTH as c_int;
        last_h = DEFAULT_WINDOW_HEIGHT as c_int;
    }
    EMBED_LAST_W.store(last_w, Ordering::Relaxed);
    EMBED_LAST_H.store(last_h, Ordering::Relaxed);

    // SAFETY: `dpy` and the window ids are valid per above.
    unsafe {
        XAddToSaveSet(dpy, sdl_xwin);
        XReparentWindow(dpy, sdl_xwin, parent_xwin, 0, 0);
        XMoveResizeWindow(dpy, sdl_xwin, 0, 0, last_w as c_uint, last_h as c_uint);
    }
    // SAFETY: caller contract.
    unsafe { SDL_SetWindowSize(window, last_w, last_h) };

    // Keep pointer events on the child so the OSD card stays clickable
    // inside the Hub viewport; drop key events so keyboard focus stays
    // with the Hub.
    // SAFETY: all-zero is a valid XWindowAttributes.
    let mut self_attr: XWindowAttributes = unsafe { std::mem::zeroed() };
    // SAFETY: `dpy`/`sdl_xwin` valid; `self_attr` a valid out-pointer.
    if unsafe { XGetWindowAttributes(dpy, sdl_xwin, &mut self_attr) } != 0 {
        let mask = self_attr.your_event_mask & !(KEY_PRESS_MASK | KEY_RELEASE_MASK);
        // SAFETY: `dpy`/`sdl_xwin` valid.
        unsafe { XSelectInput(dpy, sdl_xwin, mask) };
    }

    // Let mouse clicks, double-clicks, pointer motion and key events
    // propagate up to the hosting Qt widget (C comment), while the
    // InputHint keeps keyboard focus with the Hub.
    // SAFETY: all-zero is a valid XWMHints.
    let mut hints: XWMHints = unsafe { std::mem::zeroed() };
    hints.flags = INPUT_HINT;
    hints.input = FALSE;
    // SAFETY: `dpy`/`sdl_xwin` valid; `hints` outlives the call.
    unsafe { XSetWMHints(dpy, sdl_xwin, &mut hints) };

    // SAFETY: caller contract.
    unsafe { SDL_ShowWindow(window) };
    // SAFETY: `dpy`/`sdl_xwin` valid.
    unsafe {
        XMoveResizeWindow(dpy, sdl_xwin, 0, 0, last_w as c_uint, last_h as c_uint);
        XMapRaised(dpy, sdl_xwin);
        XSync(dpy, FALSE);
        XSetErrorHandler(old_handler);
    }

    EMBED_LAST_SYNC_MS.store(now_ms(), Ordering::Relaxed);
    pr_info!(
        "Embedded SDL viewport (0x{:x}) into parent X11 window 0x{:x} ({}x{})",
        sdl_xwin,
        parent_winid,
        last_w,
        last_h
    );
    true
}

/// C: `embed_window_sync_size`.
///
/// # Safety
/// `window` must be null or a valid SDL_Window.
pub unsafe fn embed_window_sync_size(window: *mut SDL_Window) {
    let parent_winid = PARENT_WINID.load(Ordering::Relaxed);
    if window.is_null() || parent_winid == 0 || HEADLESS.load(Ordering::Relaxed) {
        return;
    }
    let now = now_ms();
    if now.wrapping_sub(EMBED_LAST_SYNC_MS.load(Ordering::Relaxed)) < 250 {
        return;
    }
    EMBED_LAST_SYNC_MS.store(now, Ordering::Relaxed);

    let mut wminfo = syswm_info();
    // SAFETY: caller contract.
    if unsafe { SDL_GetWindowWMInfo(window, &mut wminfo) } == 0 || wminfo.subsystem != SDL_SYSWM_X11
    {
        return;
    }
    // SAFETY: subsystem checked above; the x11 union member is active.
    let dpy = unsafe { wminfo.info.x11.display } as *mut Display;
    let sdl_xwin = unsafe { wminfo.info.x11.window } as Window;
    let parent_xwin = parent_winid as Window;

    // SAFETY: `dpy` is SDL's live display connection.
    let old_handler = unsafe { XSetErrorHandler(Some(x11_ignore_error)) };
    // SAFETY: all-zero is a valid XWindowAttributes.
    let mut attr: XWindowAttributes = unsafe { std::mem::zeroed() };
    let last_w = EMBED_LAST_W.load(Ordering::Relaxed);
    let last_h = EMBED_LAST_H.load(Ordering::Relaxed);
    // SAFETY: `dpy`/`parent_xwin` valid; `attr` a valid out-pointer.
    if unsafe { XGetWindowAttributes(dpy, parent_xwin, &mut attr) } != 0
        && attr.width > 1
        && attr.height > 1
        && (last_w == 0
            || last_h == 0
            || (attr.width - last_w).abs() > 1
            || (attr.height - last_h).abs() > 1)
    {
        EMBED_LAST_W.store(attr.width, Ordering::Relaxed);
        EMBED_LAST_H.store(attr.height, Ordering::Relaxed);
        // SAFETY: `dpy`/`sdl_xwin` valid.
        unsafe {
            XMoveResizeWindow(
                dpy,
                sdl_xwin,
                0,
                0,
                attr.width as c_uint,
                attr.height as c_uint,
            );
        }
        // SAFETY: caller contract.
        unsafe { SDL_SetWindowSize(window, attr.width, attr.height) };
        // SAFETY: all-zero is a valid XWindowAttributes.
        let mut self_attr: XWindowAttributes = unsafe { std::mem::zeroed() };
        // SAFETY: `dpy`/`sdl_xwin` valid; `self_attr` a valid out-pointer.
        if unsafe { XGetWindowAttributes(dpy, sdl_xwin, &mut self_attr) } != 0
            && self_attr.map_state != IS_VIEWABLE
        {
            // SAFETY: `dpy`/`sdl_xwin` valid.
            unsafe { XMapRaised(dpy, sdl_xwin) };
        }
        // SAFETY: `dpy` valid.
        unsafe { XFlush(dpy) };
    }
    // SAFETY: restore the previous handler.
    unsafe { XSetErrorHandler(old_handler) };
}

/// C: `embed_poll_pointer` — polls the X11 pointer when embedded in the
/// Hub and synthesizes the SDL mouse events the OSD expects (SDL does
/// not deliver them to a reparented window).
///
/// # Safety
/// `window` must be null or a valid SDL_Window.
pub unsafe fn embed_poll_pointer(window: *mut SDL_Window) {
    let parent_winid = PARENT_WINID.load(Ordering::Relaxed);
    if window.is_null() || parent_winid == 0 {
        EMBED_MOUSE_DOWN.store(false, Ordering::Relaxed);
        return;
    }
    {
        let poll_now = now_ms();
        if poll_now.wrapping_sub(EMBED_LAST_POLL_MS.load(Ordering::Relaxed)) < 33 {
            return;
        }
        EMBED_LAST_POLL_MS.store(poll_now, Ordering::Relaxed);
    }
    let mut wminfo = syswm_info();
    // SAFETY: caller contract.
    if unsafe { SDL_GetWindowWMInfo(window, &mut wminfo) } == 0
        || wminfo.subsystem != SDL_SYSWM_X11
        || unsafe { wminfo.info.x11.display }.is_null()
    {
        return;
    }
    // SAFETY: subsystem checked above; the x11 union member is active.
    let dpy = unsafe { wminfo.info.x11.display } as *mut Display;
    let xwin = unsafe { wminfo.info.x11.window } as Window;
    // SAFETY: `dpy`/`xwin` valid per above.
    if !unsafe { pointer_hits_window(dpy, xwin) } {
        EMBED_MOUSE_DOWN.store(false, Ordering::Relaxed);
        EMBED_CLICK_MS.store(0, Ordering::Relaxed);
        return;
    }
    let mut root_ret: Window = 0;
    let mut child_ret: Window = 0;
    let mut root_x: c_int = 0;
    let mut root_y: c_int = 0;
    let mut win_x: c_int = 0;
    let mut win_y: c_int = 0;
    let mut mask: c_uint = 0;
    // SAFETY: `dpy` live; all out-pointers are valid locals.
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
    // SAFETY: `dpy` live; all out-pointers are valid locals.
    if unsafe {
        XTranslateCoordinates(
            dpy,
            default_root_window(dpy),
            xwin,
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
        let mut ww: c_int = 0;
        let mut wh: c_int = 0;
        // X11 reports physical pixels; SDL mouse events are logical.
        // SAFETY: caller contract.
        unsafe { SDL_GetWindowSize(window, &mut ww, &mut wh) };
        let last_w = EMBED_LAST_W.load(Ordering::Relaxed);
        let last_h = EMBED_LAST_H.load(Ordering::Relaxed);
        if last_w > 0 && last_h > 0 && ww > 0 && wh > 0 {
            local_x = (local_x * ww + last_w / 2) / last_w;
            local_y = (local_y * wh + last_h / 2) / last_h;
        }
    }
    let _ = (win_x, win_y); // C: (void)win_x; (void)win_y;
    {
        let last_x = EMBED_LAST_LOCAL_X.load(Ordering::Relaxed);
        let last_y = EMBED_LAST_LOCAL_Y.load(Ordering::Relaxed);
        if (local_x - last_x).abs() > 1 || (local_y - last_y).abs() > 1 {
            quicknav_wake();
            EMBED_LAST_LOCAL_X.store(local_x, Ordering::Relaxed);
            EMBED_LAST_LOCAL_Y.store(local_y, Ordering::Relaxed);
        }
    }
    // SAFETY: caller contract; single-writer render-thread contract for
    // the OSD module.
    unsafe { osd_update_hover(window, local_x, local_y) };
    if POPUP_OPEN.load(Ordering::Relaxed) {
        osd_update_popup_hover(local_x, local_y);
    }
    let down = (mask & BUTTON1_MASK) != 0;
    let was_down = EMBED_MOUSE_DOWN.load(Ordering::Relaxed);
    if down && !was_down {
        let now = now_ms();
        let clicks: u8 = if now.wrapping_sub(EMBED_CLICK_MS.load(Ordering::Relaxed)) < 450
            && (local_x - EMBED_CLICK_X.load(Ordering::Relaxed)).abs() < 8
            && (local_y - EMBED_CLICK_Y.load(Ordering::Relaxed)).abs() < 8
        {
            2
        } else {
            1
        };
        let mut event = SDL_Event { padding: [0; 56] };
        event.type_ = SDL_MOUSEBUTTONDOWN;
        event.button.button = SDL_BUTTON_LEFT;
        event.button.state = SDL_PRESSED;
        event.button.clicks = clicks;
        event.button.x = local_x;
        event.button.y = local_y;
        // SAFETY: caller contract; `event` outlives the call.
        unsafe { osd_handle_mouse(window, &event) };
        EMBED_CLICK_MS.store(now, Ordering::Relaxed);
        EMBED_CLICK_X.store(local_x, Ordering::Relaxed);
        EMBED_CLICK_Y.store(local_y, Ordering::Relaxed);
    } else if down && was_down {
        let mut event = SDL_Event { padding: [0; 56] };
        event.type_ = SDL_MOUSEMOTION;
        event.motion.x = local_x;
        event.motion.y = local_y;
        event.motion.state = SDL_BUTTON_LMASK;
        // SAFETY: caller contract; `event` outlives the call.
        unsafe { osd_handle_mouse(window, &event) };
    } else if !down && was_down {
        let mut event = SDL_Event { padding: [0; 56] };
        event.type_ = SDL_MOUSEBUTTONUP;
        event.button.button = SDL_BUTTON_LEFT;
        event.button.state = SDL_RELEASED;
        event.button.x = local_x;
        event.button.y = local_y;
        // SAFETY: caller contract; `event` outlives the call.
        unsafe { osd_handle_mouse(window, &event) };
    }
    EMBED_MOUSE_DOWN.store(down, Ordering::Relaxed);
}

// ---------------------------------------------------------------------------
// Differential-harness hooks (mirrors the `*_for_test` pattern in led.rs)
// ---------------------------------------------------------------------------

/// Test hook wrapping the private [`fit_destination_integer`].
#[doc(hidden)]
#[allow(clippy::too_many_arguments)]
pub fn fit_destination_integer_for_test(
    dst: &mut SDL_Rect,
    win_w: c_int,
    win_h: c_int,
    src_w: c_int,
    src_h: c_int,
    display_aspect: f32,
) -> bool {
    fit_destination_integer(dst, win_w, win_h, src_w, src_h, display_aspect)
}

/// Test hook wrapping the private [`find_window_icon`].
#[doc(hidden)]
pub fn find_window_icon_for_test() -> Option<String> {
    find_window_icon().map(|c| c.to_string_lossy().into_owned())
}

// ---------------------------------------------------------------------------
// Presentation complex (gc573_streamer_sdl.c lines 757-1132)
// ---------------------------------------------------------------------------

/// C: function-local `static uint64_t last_osd_update_us` (fg-live branch
/// of `sdl_present_active_frame`).
static LAST_OSD_UPDATE_US: AtomicU64 = AtomicU64::new(0);
/// C: function-local `static bool reported` (fg-live SDL_UpdateTexture).
static SDL_UPDATE_REPORTED_FG: AtomicBool = AtomicBool::new(false);
/// C: function-local `static bool reported` (preview SDL_UpdateTexture).
static SDL_UPDATE_REPORTED_PREVIEW: AtomicBool = AtomicBool::new(false);

/// `strstr()` equivalent on byte slices.
fn contains_bytes(haystack: &[u8], needle: &[u8]) -> bool {
    if needle.is_empty() {
        return true;
    }
    haystack.windows(needle.len()).any(|w| w == needle)
}

/// `strstr()` equivalent on a C string pointer.
///
/// # Safety
/// `haystack` must be null or point to a valid NUL-terminated string.
unsafe fn c_str_contains(haystack: *const c_char, needle: &[u8]) -> bool {
    if haystack.is_null() {
        return false;
    }
    // SAFETY: caller contract.
    contains_bytes(unsafe { CStr::from_ptr(haystack) }.to_bytes(), needle)
}

/// C: `char audio_text[64]; audio_osd_text(audio, audio_text,
/// sizeof(audio_text))` plus the optional
/// `snprintf(audio_text + strlen(audio_text), sizeof(audio_text) -
/// strlen(audio_text), " (Muted)")` append — byte-level, including the
/// 64-byte total truncation and the `strstr(audio_text, "(Muted)")` gate.
fn audio_text_buffer(audio: &AudioStream, append_muted: bool) -> [u8; 64] {
    let mut buf = [0u8; 64];
    let text = audio.audio_osd_text();
    let bytes = text.as_bytes();
    let n = bytes.len().min(63);
    buf[..n].copy_from_slice(&bytes[..n]);
    if append_muted && audio.streaming && AUDIO_MUTE_FLAG.load(Ordering::Relaxed) != 0 {
        // strlen(audio_text): first NUL (buf is zero-filled past n).
        let len = buf.iter().position(|&b| b == 0).unwrap_or(64);
        if len < 64 && !contains_bytes(&buf[..len], b"(Muted)") {
            let avail = 64 - len;
            // snprintf semantics: at most avail-1 chars plus the NUL.
            let w = 8.min(avail - 1);
            buf[len..len + w].copy_from_slice(&b" (Muted)"[..w]);
        }
    }
    buf
}

/// Shared `osd_update` call of [`sdl_present_active_frame`] — both the
/// fg-live and the preview branch build the same argument list; only the
/// audio-text mute append differs (`append_muted`).
///
/// # Safety
/// `renderer`/`window` must be live SDL objects per the caller contract.
#[allow(clippy::too_many_arguments)]
unsafe fn present_osd_update(
    renderer: *mut SDL_Renderer,
    window: *mut SDL_Window,
    input_width: u32,
    input_height: u32,
    output_width: u32,
    output_height: u32,
    current_sig: &VideoSignal,
    input_rate_x100: u32,
    displayed_fps: f64,
    audio: &AudioStream,
    append_muted: bool,
) {
    let audio_buf = audio_text_buffer(audio, append_muted);
    let hdr_cstr = if hdr_active() {
        Some(CString::new(hdr_label()).expect("hdr label has no interior NUL"))
    } else {
        None
    };
    let chroma_cstr = colorspace_short(current_sig.colorspace)
        .map(|s| CString::new(s).expect("colorspace name has no interior NUL"));
    // SAFETY: caller contract; the CStrings and audio_buf outlive the call.
    unsafe {
        osd_update(
            renderer,
            window,
            input_width,
            input_height,
            output_width,
            output_height,
            current_sig.interlaced,
            input_rate_x100,
            displayed_fps,
            audio_buf.as_ptr() as *const c_char,
            if audio.playback.channels != 0 {
                audio.playback.channels
            } else {
                2
            },
            if audio.format_rate != 0 {
                audio.format_rate
            } else {
                48000
            },
            hdr_cstr.as_ref().map_or(null(), |c| c.as_ptr()),
            chroma_cstr.as_ref().map_or(null(), |c| c.as_ptr()),
        )
    };
}

/// C: `presentation_open`.
///
/// # Safety
/// `window`/`renderer`/`texture` must be valid out-pointers owned by the
/// main-loop thread.
pub unsafe fn presentation_open(
    window: *mut *mut SDL_Window,
    renderer: *mut *mut SDL_Renderer,
    texture: *mut *mut SDL_Texture,
    tex_w: u32,
    tex_h: u32,
) -> i32 {
    let _ = (tex_w, tex_h); // C: (void)tex_w; (void)tex_h;
    let base_flags = SDL_WINDOW_SHOWN | SDL_WINDOW_RESIZABLE;
    let gl_flags = base_flags | SDL_WINDOW_OPENGL;
    let mut want_vk =
        framegen_desired_driver() == PresentDriver::Vulkan && !HEADLESS.load(Ordering::Relaxed);
    let mut flags = base_flags;
    let mut renderer_flags = SDL_RENDERER_ACCELERATED;

    // SAFETY: caller contract — `texture` is a valid out-pointer.
    unsafe { *texture = null_mut() };

    let use_gl_vsync = VSYNC.load(Ordering::Relaxed);

    if want_vk {
        framegen_prepare_vulkan();
        // SAFETY: static NUL-terminated strings.
        unsafe {
            SDL_SetHint(
                SDL_HINT_RENDER_DRIVER.as_ptr() as *const c_char,
                b"vulkan\0".as_ptr() as *const c_char,
            );
            // Vulkan frame generation requires FIFO presentation (VSync)
            // to pace frames into VBlanks (C comment).
            SDL_SetHint(
                SDL_HINT_RENDER_VSYNC.as_ptr() as *const c_char,
                b"1\0".as_ptr() as *const c_char,
            );
        }
        flags |= SDL_WINDOW_VULKAN;
        renderer_flags |= SDL_RENDERER_PRESENTVSYNC;
    } else {
        // SAFETY: static NUL-terminated strings.
        unsafe {
            SDL_SetHint(
                SDL_HINT_RENDER_DRIVER.as_ptr() as *const c_char,
                b"opengl\0".as_ptr() as *const c_char,
            );
            SDL_SetHint(
                SDL_HINT_RENDER_VSYNC.as_ptr() as *const c_char,
                (if use_gl_vsync {
                    b"1\0".as_ptr()
                } else {
                    b"0\0".as_ptr()
                }) as *const c_char,
            );
        }
        flags |= SDL_WINDOW_OPENGL;
        if use_gl_vsync {
            renderer_flags |= SDL_RENDERER_PRESENTVSYNC;
        }
    }

    // SAFETY: caller contract — `window` is a valid out-pointer.
    let create_ret = unsafe { framegen_create_window(window, flags) };
    if create_ret < 0 && want_vk {
        pr_warn!("Vulkan window creation failed; falling back to opengl");
        FG_FALLBACK.store(true, Ordering::Relaxed);
        want_vk = false;
        PRESENT_DRIVER.store(PresentDriver::OpenGl as i32, Ordering::Relaxed);
        // SAFETY: static NUL-terminated strings.
        unsafe {
            SDL_SetHint(
                SDL_HINT_RENDER_DRIVER.as_ptr() as *const c_char,
                b"opengl\0".as_ptr() as *const c_char,
            )
        };
        renderer_flags = SDL_RENDERER_ACCELERATED;
        if VSYNC.load(Ordering::Relaxed) {
            renderer_flags |= SDL_RENDERER_PRESENTVSYNC;
        }
        // SAFETY: caller contract.
        if unsafe { framegen_create_window(window, gl_flags) } < 0 {
            return -libc::EIO;
        }
    } else if unsafe { *window }.is_null() {
        return -libc::EIO;
    }

    // SAFETY: *window live per the checks above; `renderer` a valid
    // out-pointer.
    unsafe { *renderer = SDL_CreateRenderer(*window, -1, renderer_flags) };
    if unsafe { *renderer }.is_null() && want_vk {
        pr_warn!(
            "Vulkan renderer unavailable ({}); falling back to opengl",
            unsafe { sdl_error_string() }
        );
        FG_FALLBACK.store(true, Ordering::Relaxed);
        // SAFETY: *window live; `window` a valid out-pointer.
        unsafe {
            SDL_DestroyWindow(*window);
            *window = null_mut();
            SDL_SetHint(
                SDL_HINT_RENDER_DRIVER.as_ptr() as *const c_char,
                b"opengl\0".as_ptr() as *const c_char,
            )
        };
        // SAFETY: caller contract.
        if unsafe { framegen_create_window(window, gl_flags) } < 0 {
            return -libc::EIO;
        }
        // SAFETY: *window live; `renderer` a valid out-pointer.
        unsafe { *renderer = SDL_CreateRenderer(*window, -1, SDL_RENDERER_ACCELERATED) };
    }
    if unsafe { *renderer }.is_null() && VSYNC.load(Ordering::Relaxed) {
        // SAFETY: *window live; `renderer` a valid out-pointer.
        unsafe { *renderer = SDL_CreateRenderer(*window, -1, SDL_RENDERER_ACCELERATED) };
    }
    if unsafe { *renderer }.is_null() {
        // SAFETY: *window live; `renderer` a valid out-pointer.
        unsafe { *renderer = SDL_CreateRenderer(*window, -1, 0) };
    }
    if unsafe { *renderer }.is_null() {
        pr_err!("SDL_CreateRenderer failed: {}", unsafe {
            sdl_error_string()
        });
        // SAFETY: *window live; `window` a valid out-pointer.
        unsafe {
            SDL_DestroyWindow(*window);
            *window = null_mut();
        }
        return -libc::EIO;
    }

    // Ensure the final X11 window owned by the renderer is reparented into
    // the host container even if SDL_CreateRenderer recreated the window
    // (C comment).
    if PARENT_WINID.load(Ordering::Relaxed) != 0 {
        // SAFETY: *window live per the checks above.
        if !unsafe { embed_window_attach(*window) } {
            // SAFETY: *renderer/*window live; out-pointers valid.
            unsafe {
                SDL_DestroyRenderer(*renderer);
                *renderer = null_mut();
                SDL_DestroyWindow(*window);
                *window = null_mut();
            }
            return -libc::EIO;
        }
    }

    if want_vk && !FG_FALLBACK.load(Ordering::Relaxed) {
        // A driver hint can silently degrade; verify it really is Vulkan
        // (C comment). Zero init is the safe equivalent of C's
        // uninitialized stack struct, which is only read when the getter
        // returns 0 (i.e. after it has been filled).
        let mut info: SDL_RendererInfo = unsafe { std::mem::zeroed() };
        // SAFETY: *renderer live; `info` a valid out-pointer.
        if unsafe { SDL_GetRendererInfo(*renderer, &mut info) } == 0
            && !info.name.is_null()
            && !unsafe { c_str_contains(info.name, b"vulkan") }
        {
            // SAFETY: info.name validated non-null above.
            let name = unsafe { CStr::from_ptr(info.name) }.to_string_lossy();
            pr_warn!(
                "Renderer '{}' is not Vulkan; frame generation disabled",
                name
            );
            FG_FALLBACK.store(true, Ordering::Relaxed);
        }
    }

    if want_vk && !FG_FALLBACK.load(Ordering::Relaxed) {
        PRESENT_DRIVER.store(PresentDriver::Vulkan as i32, Ordering::Relaxed);
        // Vulkan frame generation requires FIFO presentation (VSync) to
        // pace frames into VBlanks (C comment).
        // SAFETY: *renderer live.
        if unsafe { SDL_RenderSetVSync(*renderer, 1) } < 0 {
            pr_warn!("Vulkan renderer rejected VSync; framegen pacing may jitter");
        }
    } else {
        PRESENT_DRIVER.store(PresentDriver::OpenGl as i32, Ordering::Relaxed);
        // SAFETY: *renderer live.
        if unsafe { SDL_RenderSetVSync(*renderer, if use_gl_vsync { 1 } else { 0 }) } < 0
            && use_gl_vsync
        {
            pr_warn!("VSync not available on this renderer; using present-on-new-frame pacing");
            VSYNC.store(false, Ordering::Relaxed);
        }
    }

    let vk_active = PRESENT_DRIVER.load(Ordering::Relaxed) == PresentDriver::Vulkan as i32;
    with_framegen(|fg| {
        if let Some(fg) = fg {
            fg.set_vulkan_active(vk_active);
        }
    });

    quicknav_sync_cursor();
    0
}

/// C: `presentation_destroy`.
///
/// # Safety
/// All three out-pointers must be valid; their current values are either
/// NULL or live SDL objects owned by the main-loop thread.
pub unsafe fn presentation_destroy(
    window: *mut *mut SDL_Window,
    renderer: *mut *mut SDL_Renderer,
    texture: *mut *mut SDL_Texture,
) {
    // SAFETY: caller contract.
    unsafe {
        if !(*texture).is_null() {
            SDL_DestroyTexture(*texture);
            *texture = null_mut();
        }
        if !(*renderer).is_null() {
            SDL_DestroyRenderer(*renderer);
            *renderer = null_mut();
        }
        if !(*window).is_null() {
            SDL_DestroyWindow(*window);
            *window = null_mut();
        }
    }
    PRESENT_DRIVER.store(PresentDriver::OpenGl as i32, Ordering::Relaxed);
    with_framegen(|fg| {
        if let Some(fg) = fg {
            fg.set_vulkan_active(false);
        }
    });
    if !framegen_path_wanted() {
        update_pacer_hz(0.0);
    }
}

/// C: `switch_output_mode` — switch the presentation layer between the
/// interactive window and headless operation without touching the DMA
/// ring, the V4L2 sink or the audio path. The main loop owns
/// window/renderer/texture, so the switch happens on that thread and the
/// render path can never observe a half-torn triple (C comment).
///
/// # Safety
/// `window`/`renderer`/`texture` must be valid out-pointers owned by the
/// main-loop thread; `standby` is the main loop's standby state.
pub unsafe fn switch_output_mode(
    want_gaming: bool,
    window: *mut *mut SDL_Window,
    renderer: *mut *mut SDL_Renderer,
    texture: *mut *mut SDL_Texture,
    standby: &mut StandbyState,
) {
    if want_gaming == !HEADLESS.load(Ordering::Relaxed) {
        return; // already in the requested mode
    }

    if !want_gaming {
        if !standby.texture.is_null() {
            // SAFETY: standby texture owned by the main-loop thread.
            unsafe { SDL_DestroyTexture(standby.texture) };
            standby.texture = null_mut();
        }
        // SAFETY: single-writer render-thread contract for the OSD modules.
        unsafe { osd_destroy() };
        unsafe { help_destroy() };
        // SAFETY: caller contract.
        unsafe { presentation_destroy(window, renderer, texture) };
        HEADLESS.store(true, Ordering::Relaxed);
        println!("[MODE] Headless: DMA, V4L2 and audio keep running");
        let _ = std::io::stdout().flush();
        return;
    }

    // A process started with --headless never initialised SDL video, so do
    // it on demand; the subsystem then stays up for later switches
    // (C comment).
    if PARENT_WINID.load(Ordering::Relaxed) != 0 {
        // SAFETY: static NUL-terminated strings.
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
    // SAFETY: SDL global state.
    if unsafe { SDL_WasInit(SDL_INIT_VIDEO) } == 0
        && unsafe { SDL_InitSubSystem(SDL_INIT_VIDEO) } < 0
    {
        pr_warn!("Mode switch: SDL video unavailable ({})", unsafe {
            sdl_error_string()
        });
        return;
    }

    // presentation_open() derives the renderer driver from g_headless and
    // g_fg_fallback, so both must describe the TARGET mode before the
    // window exists (C comment).
    HEADLESS.store(false, Ordering::Relaxed);
    FG_FALLBACK.store(false, Ordering::Relaxed);
    // SAFETY: caller contract.
    if unsafe { presentation_open(window, renderer, texture, 0, 0) } < 0 {
        pr_warn!("Mode switch: presentation setup failed; staying headless");
        HEADLESS.store(true, Ordering::Relaxed);
        return;
    }

    println!("[MODE] Gaming window opened; DMA ring untouched");
    let _ = std::io::stdout().flush();
}

/// C: `sdl_present_active_frame`. The C `v4l2_sink` parameter is subsumed
/// by the global sink design — the call-site gate `v4l2_sink->path[0]` is
/// [`v4l2_sink_path_set`] (see `output.rs`).
///
/// # Safety
/// `window`/`renderer`/`texture` must be live SDL objects (or NULL where
/// C checks them) owned by the main-loop render thread; `audio`,
/// `current_sig` and `have_frame` are the main loop's state.
#[allow(clippy::too_many_arguments)]
pub unsafe fn sdl_present_active_frame(
    window: *mut SDL_Window,
    renderer: *mut SDL_Renderer,
    texture: *mut SDL_Texture,
    audio: &AudioStream,
    current_sig: &VideoSignal,
    input_width: u32,
    input_height: u32,
    input_rate_x100: u32,
    output_width: u32,
    output_height: u32,
    displayed_fps: f64,
    video_aspect: f32,
    fg_live: bool,
    have_frame: &mut bool,
) {
    if fg_live {
        with_framegen(|fg| {
            let Some(fg) = fg else {
                return;
            };
            if let Some(frame) = fg.take() {
                if !texture.is_null() && output_width != 0 && output_height != 0 {
                    let now_osd_us = now_us();
                    if now_osd_us.wrapping_sub(LAST_OSD_UPDATE_US.load(Ordering::Relaxed)) >= 50000
                    {
                        LAST_OSD_UPDATE_US.store(now_osd_us, Ordering::Relaxed);
                        // SAFETY: main-loop render-thread contract.
                        unsafe {
                            present_osd_update(
                                renderer,
                                window,
                                input_width,
                                input_height,
                                output_width,
                                output_height,
                                current_sig,
                                input_rate_x100,
                                displayed_fps,
                                audio,
                                false,
                            )
                        };
                    }
                    let pitch = output_width.wrapping_mul(2) as c_int;
                    // SAFETY: texture live; `frame` derefs to the taken
                    // slot buffer held until drop.
                    if unsafe {
                        SDL_UpdateTexture(texture, null(), frame.as_ptr() as *const c_void, pitch)
                    } < 0
                        && !SDL_UPDATE_REPORTED_FG.swap(true, Ordering::Relaxed)
                    {
                        println!("[SDL-ERR] SDL_UpdateTexture failed: {}", unsafe {
                            sdl_error_string()
                        });
                    }
                    // SAFETY: main-loop render-thread contract.
                    unsafe {
                        render_frame(
                            window,
                            renderer,
                            texture,
                            aspect_ratio(
                                aspect_from_i32(ASPECT.load(Ordering::Relaxed)),
                                video_aspect,
                            ),
                            output_width as c_int,
                            output_height as c_int,
                        )
                    };
                }
                // `frame` (TakenFrame) drops here — the same point as C's
                // explicit everlive_framegen_release(g_framegen).
            } else {
                let _ = fg.wait(1500);
            }
        });
    } else if !HEADLESS.load(Ordering::Relaxed) {
        let mut pixels: *mut u8 = null_mut();
        let ph = preview_take(&mut pixels);

        if ph > 0 {
            *have_frame = true;
            osd_note_dma_age(preview_taken_age_us());
            if v4l2_sink_path_set() {
                // SAFETY: `pixels` is the preview slot held by `ph`.
                unsafe {
                    v4l2_sink_write_guarded(pixels, preview_bytes(), output_width, output_height)
                };
            }
            if !texture.is_null() {
                let pitch = output_width.wrapping_mul(2) as c_int;
                // SAFETY: texture live; `pixels` held by preview_take.
                let uret =
                    unsafe { SDL_UpdateTexture(texture, null(), pixels as *const c_void, pitch) };
                if uret < 0 && !SDL_UPDATE_REPORTED_PREVIEW.swap(true, Ordering::Relaxed) {
                    println!("[SDL-ERR] SDL_UpdateTexture failed: {}", unsafe {
                        sdl_error_string()
                    });
                }
            }
            preview_release(ph);
        }

        if !texture.is_null()
            && (*have_frame || (VSYNC.load(Ordering::Relaxed) && !framegen_path_wanted()))
        {
            // SAFETY: main-loop render-thread contract.
            unsafe {
                present_osd_update(
                    renderer,
                    window,
                    input_width,
                    input_height,
                    output_width,
                    output_height,
                    current_sig,
                    input_rate_x100,
                    displayed_fps,
                    audio,
                    true,
                );
                render_frame(
                    window,
                    renderer,
                    texture,
                    aspect_ratio(
                        aspect_from_i32(ASPECT.load(Ordering::Relaxed)),
                        video_aspect,
                    ),
                    output_width as c_int,
                    output_height as c_int,
                );
            }
        } else {
            // SAFETY: SDL global.
            unsafe { SDL_Delay(1) };
        }
    } else {
        if !v4l2_pump_running() {
            let mut pixels: *mut u8 = null_mut();
            let ph = preview_take(&mut pixels);
            if ph > 0 {
                if v4l2_sink_path_set() {
                    // SAFETY: `pixels` is the preview slot held by `ph`.
                    unsafe {
                        v4l2_sink_write_guarded(
                            pixels,
                            preview_bytes(),
                            output_width,
                            output_height,
                        )
                    };
                }
                preview_release(ph);
            }
        }
        // SAFETY: SDL global.
        unsafe { SDL_Delay(1) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ffi_layouts_match_ground_truth() {
        // Ground truth: /tmp/sdlgt/gt (SDL 2.32.76 + system X11 headers).
        assert_eq!(std::mem::size_of::<SDL_Event>(), 56);
        assert_eq!(std::mem::size_of::<SDL_KeyboardEvent>(), 32);
        assert_eq!(std::mem::size_of::<SDL_Keysym>(), 16);
        assert_eq!(std::mem::size_of::<SDL_SysWMinfo>(), 72);
        assert_eq!(std::mem::size_of::<XKeyEvent>(), 96);
        assert_eq!(std::mem::size_of::<XEvent>(), 192);
        assert_eq!(std::mem::size_of::<XErrorEvent>(), 40);
        assert_eq!(std::mem::size_of::<XWMHints>(), 56);
    }

    #[test]
    fn fit_destination_matches_c_cases() {
        // Cases verified against the C function (see /tmp/strmdiff
        // differential for the LED slice).
        let mut r = SDL_Rect::default();

        // stretch (aspect <= 0): whole window
        fit_destination(&mut r, 1000, 800, 0.0);
        assert_eq!((r.x, r.y, r.w, r.h), (0, 0, 1000, 800));
        fit_destination(&mut r, 1000, 800, -1.0);
        assert_eq!((r.x, r.y, r.w, r.h), (0, 0, 1000, 800));

        // window wider than source: pillarbox
        fit_destination(&mut r, 1000, 800, 16.0 / 9.0);
        // win_aspect = 1.25 < 1.777 -> else branch: w=1000, h=(int)(1000/1.7777)=562
        assert_eq!(r.w, 1000);
        assert_eq!(r.h, 562);
        assert_eq!(r.x, 0);
        assert_eq!(r.y, (800 - 562) / 2);

        // window narrower than source: letterbox
        fit_destination(&mut r, 800, 1000, 16.0 / 9.0);
        // win_aspect = 0.8 < 1.777 -> else branch again
        assert_eq!(r.w, 800);
        assert_eq!(r.h, (800.0f32 / (16.0f32 / 9.0f32)) as i32);
        assert_eq!(r.y, (1000 - r.h) / 2);

        // window aspect exactly equals source aspect -> else branch
        fit_destination(&mut r, 1600, 900, 16.0 / 9.0);
        assert_eq!(r.w, 1600);
        assert_eq!(r.h, 900);
        assert_eq!((r.x, r.y), (0, 0));

        // wide window: win_aspect > src_aspect -> first branch
        fit_destination(&mut r, 2000, 500, 1.0);
        assert_eq!(r.h, 500);
        assert_eq!(r.w, 500);
        assert_eq!(r.x, (2000 - 500) / 2);
        assert_eq!(r.y, 0);
    }
}
