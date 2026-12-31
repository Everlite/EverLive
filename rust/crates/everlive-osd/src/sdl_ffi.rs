//! Minimal hand-written SDL2 FFI — thin `extern "C"` declarations only, no
//! wrapper crate (project constraint: lean, audit-friendly dependencies).
//! Constants verified against the installed SDL 2.32.76 headers with a C
//! ground-truth program (`SDL_PIXELFORMAT_YUY2`=0x32595559 fourcc
//! 'Y','U','Y','2', `SDL_TEXTUREACCESS_STREAMING`=1, scale modes 0/1/2,
//! `sizeof(SDL_Rect)`=16).
//!
//! All functions are unsafe to call: pointers must be valid SDL objects
//! created by SDL itself and freed with the matching SDL destructor.
//! `#[link(name = "SDL2")]` resolves against the system libSDL2.

#![allow(non_camel_case_types)]
#![allow(dead_code)]

use libc::{c_char, c_int, c_void};

#[repr(C)]
pub struct SDL_Window {
    _private: [u8; 0],
}

#[repr(C)]
pub struct SDL_Renderer {
    _private: [u8; 0],
}

#[repr(C)]
pub struct SDL_Texture {
    _private: [u8; 0],
}

/// `SDL_Rect` — verified 16 bytes, four c_int fields.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct SDL_Rect {
    pub x: c_int,
    pub y: c_int,
    pub w: c_int,
    pub h: c_int,
}

pub const SDL_PIXELFORMAT_YUY2: u32 = 0x3259_5559;
pub const SDL_TEXTUREACCESS_STATIC: c_int = 0;
pub const SDL_TEXTUREACCESS_STREAMING: c_int = 1;
pub const SDL_SCALE_MODE_NEAREST: c_int = 0;
pub const SDL_SCALE_MODE_LINEAR: c_int = 1;
pub const SDL_SCALE_MODE_BEST: c_int = 2;
pub const SDL_HINT_RENDER_SCALE_QUALITY: &[u8] = b"SDL_RENDER_SCALE_QUALITY\0";

#[link(name = "SDL2")]
extern "C" {
    pub fn SDL_SetHint(name: *const c_char, value: *const c_char) -> c_int;
    pub fn SDL_SetTextureScaleMode(texture: *mut SDL_Texture, scale_mode: c_int) -> c_int;
    pub fn SDL_QueryTexture(
        texture: *mut SDL_Texture,
        format: *mut u32,
        access: *mut c_int,
        w: *mut c_int,
        h: *mut c_int,
    ) -> c_int;
    pub fn SDL_CreateTexture(
        renderer: *mut SDL_Renderer,
        format: u32,
        access: c_int,
        w: c_int,
        h: c_int,
    ) -> *mut SDL_Texture;
    pub fn SDL_DestroyTexture(texture: *mut SDL_Texture);
    pub fn SDL_UpdateTexture(
        texture: *mut SDL_Texture,
        rect: *const SDL_Rect,
        pixels: *const c_void,
        pitch: c_int,
    ) -> c_int;
    pub fn SDL_GetError() -> *mut c_char;
    pub fn SDL_SetWindowTitle(window: *mut SDL_Window, title: *const c_char);
    pub fn SDL_GetWindowSize(window: *mut SDL_Window, w: *mut c_int, h: *mut c_int);
    pub fn SDL_SetRenderDrawColor(renderer: *mut SDL_Renderer, r: u8, g: u8, b: u8, a: u8)
        -> c_int;
    pub fn SDL_RenderClear(renderer: *mut SDL_Renderer) -> c_int;
    pub fn SDL_RenderCopy(
        renderer: *mut SDL_Renderer,
        texture: *mut SDL_Texture,
        srcrect: *const SDL_Rect,
        dstrect: *const SDL_Rect,
    ) -> c_int;
    pub fn SDL_RenderPresent(renderer: *mut SDL_Renderer);
}

// ---------------------------------------------------------------------------
// SDL surface API (everlive_osd.c rendering stack). SDL_Surface layout
// verified against SDL 2.32.76 with a C ground-truth program:
//   flags u32@0, format ptr@8, w@16, h@20, pitch@24, pixels ptr@32,
//   userdata ptr@40, locked c_int@48, list_blitmap ptr@56,
//   clip_rect SDL_Rect@64, map ptr@80, refcount c_int@88 => sizeof = 96.
// ---------------------------------------------------------------------------

#[repr(C)]
pub struct SDL_Surface {
    pub flags: u32,
    /// `SDL_PixelFormat *` (opaque; only passed back to SDL_MapRGBA).
    pub format: *mut c_void,
    pub w: c_int,
    pub h: c_int,
    pub pitch: c_int,
    pub pixels: *mut c_void,
    pub userdata: *mut c_void,
    pub locked: c_int,
    pub list_blitmap: *mut c_void,
    pub clip_rect: SDL_Rect,
    pub map: *mut c_void,
    pub refcount: c_int,
}

/// `SDL_Color` — verified 4 bytes, r@0 g@1 b@2 a@3.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct SDL_Color {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
}

pub const SDL_PIXELFORMAT_ARGB8888: u32 = 0x1636_2004;
pub const SDL_BLENDMODE_BLEND: c_int = 0x1;
/// `SDL_RLEACCEL` — `SDL_MUSTLOCK(S)` is `((S)->flags & SDL_RLEACCEL) != 0`
/// (verified against SDL_surface.h 2.32.76).
pub const SDL_RLEACCEL: u32 = 0x2;
pub const SDL_INIT_TIMER: u32 = 0x0000_0001;
pub const SDL_INIT_AUDIO: u32 = 0x0000_0010;
pub const SDL_INIT_VIDEO: u32 = 0x0000_0020;

#[link(name = "SDL2")]
extern "C" {
    pub fn SDL_Init(flags: u32) -> c_int;
    pub fn SDL_CreateRGBSurfaceWithFormat(
        flags: u32,
        width: c_int,
        height: c_int,
        depth: c_int,
        format: u32,
    ) -> *mut SDL_Surface;
    pub fn SDL_FreeSurface(surface: *mut SDL_Surface);
    pub fn SDL_MapRGBA(format: *const c_void, r: u8, g: u8, b: u8, a: u8) -> u32;
    pub fn SDL_FillRect(dst: *mut SDL_Surface, rect: *const SDL_Rect, color: u32) -> c_int;
    /// `SDL_BlitSurface` is a macro for `SDL_UpperBlit`.
    pub fn SDL_UpperBlit(
        src: *mut SDL_Surface,
        srcrect: *const SDL_Rect,
        dst: *mut SDL_Surface,
        dstrect: *mut SDL_Rect,
    ) -> c_int;
    pub fn SDL_LockSurface(surface: *mut SDL_Surface) -> c_int;
    pub fn SDL_UnlockSurface(surface: *mut SDL_Surface);
    pub fn SDL_SetSurfaceBlendMode(surface: *mut SDL_Surface, blend_mode: c_int) -> c_int;
    pub fn SDL_CreateTextureFromSurface(
        renderer: *mut SDL_Renderer,
        surface: *mut SDL_Surface,
    ) -> *mut SDL_Texture;
    pub fn SDL_SetTextureBlendMode(texture: *mut SDL_Texture, blend_mode: c_int) -> c_int;
    pub fn SDL_GetRendererOutputSize(
        renderer: *mut SDL_Renderer,
        w: *mut c_int,
        h: *mut c_int,
    ) -> c_int;
    pub fn SDL_CreateSoftwareRenderer(surface: *mut SDL_Surface) -> *mut SDL_Renderer;
    pub fn SDL_DestroyRenderer(renderer: *mut SDL_Renderer);
    pub fn SDL_GetBasePath() -> *mut c_char;
    pub fn SDL_free(mem: *mut c_void);
}

/// `SDL_GetError()` as a Rust string (lossy; SDL returns a static string).
///
/// # Safety
/// SDL_GetError returns a valid NUL-terminated string owned by SDL; the
/// returned pointer must not be freed by the caller.
pub unsafe fn sdl_error_string() -> String {
    let p = unsafe { SDL_GetError() };
    if p.is_null() {
        return String::new();
    }
    // SAFETY: see above; CStr::from_ptr requires a valid NUL-terminated
    // string, which SDL guarantees for its error buffer.
    unsafe { std::ffi::CStr::from_ptr(p) }
        .to_string_lossy()
        .into_owned()
}

// ---------------------------------------------------------------------------
// SDL audio device API (gc573_streamer_audio.c). SDL_AudioSpec layout
// verified against SDL 2.32.76 with a C ground-truth program:
//   freq c_int@0, format u16@4, channels u8@6, silence u8@7,
//   samples u16@8, (padding u16@10), size u32@12, callback ptr@16,
//   userdata ptr@24  =>  sizeof = 32.
// ---------------------------------------------------------------------------

pub type SDL_AudioDeviceID = u32;

pub const AUDIO_S16LSB: u16 = 0x8010;
pub const AUDIO_S32LSB: u16 = 0x8020;
/// Verified against SDL_audio.h 2.32.76 (0x0008, not 0x4).
pub const SDL_AUDIO_ALLOW_SAMPLES_CHANGE: c_int = 0x0008;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct SDL_AudioSpec {
    pub freq: c_int,
    pub format: u16,
    pub channels: u8,
    pub silence: u8,
    pub samples: u16,
    pub padding: u16,
    pub size: u32,
    pub callback: Option<unsafe extern "C" fn(*mut c_void, *mut u8, c_int)>,
    pub userdata: *mut c_void,
}

impl SDL_AudioSpec {
    /// All-zero spec (C `memset(&spec, 0, sizeof(spec))`).
    pub const fn zeroed() -> Self {
        SDL_AudioSpec {
            freq: 0,
            format: 0,
            channels: 0,
            silence: 0,
            samples: 0,
            padding: 0,
            size: 0,
            callback: None,
            userdata: std::ptr::null_mut(),
        }
    }
}

#[link(name = "SDL2")]
extern "C" {
    pub fn SDL_OpenAudioDevice(
        device: *const c_char,
        iscapture: c_int,
        desired: *const SDL_AudioSpec,
        obtained: *mut SDL_AudioSpec,
        allowed_changes: c_int,
    ) -> SDL_AudioDeviceID;
    pub fn SDL_PauseAudioDevice(dev: SDL_AudioDeviceID, pause_on: c_int);
    pub fn SDL_CloseAudioDevice(dev: SDL_AudioDeviceID);
    pub fn SDL_QueueAudio(dev: SDL_AudioDeviceID, data: *const c_void, len: u32) -> c_int;
    pub fn SDL_GetQueuedAudioSize(dev: SDL_AudioDeviceID) -> u32;
    pub fn SDL_ClearQueuedAudio(dev: SDL_AudioDeviceID);
    pub fn SDL_GetCurrentAudioDriver() -> *const c_char;
}

/// `SDL_GetCurrentAudioDriver()` as a Rust string (empty when null).
///
/// # Safety
/// Same contract as [`sdl_error_string`]: the pointer is owned by SDL.
pub unsafe fn sdl_audio_driver_string() -> String {
    let p = unsafe { SDL_GetCurrentAudioDriver() };
    if p.is_null() {
        return String::new();
    }
    // SAFETY: see above; SDL returns a static NUL-terminated string.
    unsafe { std::ffi::CStr::from_ptr(p) }
        .to_string_lossy()
        .into_owned()
}

// ---------------------------------------------------------------------------
// Window / event / misc API (gc573_streamer_osd.c + teardown trace).
// Layouts verified against SDL 2.32.76 with a C ground-truth program:
//   sizeof(SDL_Event)=56; SDL_MouseMotionEvent: type@0 ts@4 win@8 which@12
//   state@16 x@20 y@24 xrel@28 yrel@32 (size 36); SDL_MouseButtonEvent:
//   type@0 ts@4 win@8 which@12 button@16 state@17 clicks@18 x@20 y@24
//   (size 28); SDL_Point: x@0 y@4 (size 8).
// ---------------------------------------------------------------------------

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct SDL_Point {
    pub x: c_int,
    pub y: c_int,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct SDL_MouseMotionEvent {
    pub type_: u32,
    pub timestamp: u32,
    pub window_id: u32,
    pub which: u32,
    pub state: u32,
    pub x: c_int,
    pub y: c_int,
    pub xrel: c_int,
    pub yrel: c_int,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct SDL_MouseButtonEvent {
    pub type_: u32,
    pub timestamp: u32,
    pub window_id: u32,
    pub which: u32,
    pub button: u8,
    pub state: u8,
    pub clicks: u8,
    pub padding1: u8,
    pub x: c_int,
    pub y: c_int,
}

/// SDL_WindowEvent (SDL_events.h, SDL 2.32.76 ground truth): type u32,
/// timestamp u32, windowID u32, event u8, padding1-3 u8, data1/data2 i32
/// = 24 bytes.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct SDL_WindowEvent {
    pub type_: u32,
    pub timestamp: u32,
    pub window_id: u32,
    pub event: u8,
    pub padding1: u8,
    pub padding2: u8,
    pub padding3: u8,
    pub data1: c_int,
    pub data2: c_int,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub union SDL_Event {
    pub type_: u32,
    pub motion: SDL_MouseMotionEvent,
    pub button: SDL_MouseButtonEvent,
    pub key: SDL_KeyboardEvent,
    pub window: SDL_WindowEvent,
    pub padding: [u8; 56],
}

// Event types (SDL_events.h ground truth).
pub const SDL_QUIT: u32 = 0x100;
pub const SDL_WINDOWEVENT: u32 = 0x200;
// SDL_WindowEventID values (SDL_video.h ground truth).
pub const SDL_WINDOWEVENT_LEAVE: u8 = 11;
pub const SDL_WINDOWEVENT_FOCUS_GAINED: u8 = 12;

pub const SDL_MOUSEMOTION: u32 = 0x400;
pub const SDL_MOUSEBUTTONDOWN: u32 = 0x401;
pub const SDL_MOUSEBUTTONUP: u32 = 0x402;
pub const SDL_BUTTON_LEFT: u8 = 1;
pub const SDL_BUTTON_RIGHT: u8 = 3;
pub const SDL_ENABLE: c_int = 1;
pub const SDL_DISABLE: c_int = 0;
pub const SDL_WINDOW_FULLSCREEN: u32 = 0x0000_0001;
pub const SDL_WINDOW_FULLSCREEN_DESKTOP: u32 = 0x0000_1001;

/// `SDL_PointInRect` (static inline in SDL_rect.h):
/// `(p->x >= r->x) && (p->x < r->x + r->w) && (p->y >= r->y) && (p->y < r->y + r->h)`.
#[allow(non_snake_case)]
pub fn SDL_PointInRect(p: &SDL_Point, r: &SDL_Rect) -> bool {
    p.x >= r.x && p.x < r.x + r.w && p.y >= r.y && p.y < r.y + r.h
}

#[link(name = "SDL2")]
extern "C" {
    pub fn SDL_GetWindowFlags(window: *mut SDL_Window) -> u32;
    pub fn SDL_ShowCursor(toggle: c_int) -> c_int;
    pub fn SDL_SetWindowFullscreen(window: *mut SDL_Window, flags: u32) -> c_int;
    pub fn SDL_RaiseWindow(window: *mut SDL_Window);
    pub fn SDL_RenderFillRect(renderer: *mut SDL_Renderer, rect: *const SDL_Rect) -> c_int;
    pub fn SDL_PumpEvents();
    pub fn SDL_Delay(ms: u32);
    pub fn SDL_DestroyWindow(window: *mut SDL_Window);
    pub fn SDL_Quit();
    pub fn SDL_CreateWindow(
        title: *const c_char,
        x: c_int,
        y: c_int,
        w: c_int,
        h: c_int,
        flags: u32,
    ) -> *mut SDL_Window;
    pub fn SDL_CreateRenderer(
        window: *mut SDL_Window,
        index: c_int,
        flags: u32,
    ) -> *mut SDL_Renderer;
    pub fn SDL_RenderReadPixels(
        renderer: *mut SDL_Renderer,
        rect: *const SDL_Rect,
        format: u32,
        pixels: *mut c_void,
        pitch: c_int,
    ) -> c_int;
}

pub const SDL_WINDOWPOS_UNDEFINED: c_int = 0x1FFF_0000;
pub const SDL_RENDERER_SOFTWARE: u32 = 0x0000_0001;

// ---------------------------------------------------------------------------
// Keyboard events, window manager info and misc window/icon API
// (gc573_streamer_sdl.c). Layouts verified against SDL 2.32.76 with a C
// ground-truth program (/tmp/sdlgt/gt):
//   SDL_Keysym: scancode i32@0, sym i32@4, mod u16@8, unused u32@12 (16B)
//   SDL_KeyboardEvent: type@0 ts@4 win@8 state u8@12 repeat u8@13
//     pad@14..16 keysym@16 (32B)
//   SDL_SysWMinfo: version(3B)@0 subsystem c_int@4 info union@8 (64B)
//     => 72B; info.x11: display ptr@8 window c_ulong@16 (16B)
// ---------------------------------------------------------------------------

#[repr(C)]
#[derive(Clone, Copy)]
pub struct SDL_version {
    pub major: u8,
    pub minor: u8,
    pub patch: u8,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct SDL_Keysym {
    pub scancode: c_int,
    pub sym: c_int,
    pub mod_: u16,
    pub unused: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct SDL_KeyboardEvent {
    pub type_: u32,
    pub timestamp: u32,
    pub window_id: u32,
    pub state: u8,
    pub repeat: u8,
    pub padding2: u8,
    pub padding3: u8,
    pub keysym: SDL_Keysym,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct SDL_SysWMX11 {
    pub display: *mut c_void,
    pub window: libc::c_ulong,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub union SDL_SysWMinfoUnion {
    pub x11: SDL_SysWMX11,
    pub padding: [u8; 64],
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct SDL_SysWMinfo {
    pub version: SDL_version,
    pub subsystem: c_int,
    pub info: SDL_SysWMinfoUnion,
}

/// Opaque SDL_RWops (SDL_rwops.h).
#[repr(C)]
pub struct SDL_RWops {
    _private: [u8; 0],
}

pub const SDL_SYSWM_X11: c_int = 2;

pub const SDL_WINDOW_SHOWN: u32 = 0x0000_0004;
pub const SDL_WINDOW_RESIZABLE: u32 = 0x0000_0020;
pub const SDL_WINDOW_OPENGL: u32 = 0x0000_0002;
pub const SDL_WINDOW_VULKAN: u32 = 0x1000_0000;
pub const SDL_RENDERER_ACCELERATED: u32 = 0x0000_0002;
pub const SDL_RENDERER_PRESENTVSYNC: u32 = 0x0000_0004;

pub const SDL_KEYDOWN: u32 = 0x300;
pub const SDL_KEYUP: u32 = 0x301;
pub const SDL_PRESSED: u8 = 1;
pub const SDL_RELEASED: u8 = 0;
pub const SDL_BUTTON_LMASK: u32 = 1;

pub const KMOD_SHIFT: u16 = 0x0003;
pub const KMOD_CTRL: u16 = 0x00C0;
pub const KMOD_ALT: u16 = 0x0300;

/* SDL keycodes used by embed_forward_key (ground truth: SDL 2.32.76;
 * scancode-based codes are (1<<30) | scancode). Letter keys are uppercased
 * per Rust const convention: SDLK_F here is C's SDLK_f, etc. */
pub const SDLK_F1: c_int = 0x4000_003A;
pub const SDLK_F11: c_int = 0x4000_0044;
pub const SDLK_KP_MINUS: c_int = 0x4000_0056;
pub const SDLK_KP_PLUS: c_int = 0x4000_0057;
pub const SDLK_ESCAPE: c_int = 27;
pub const SDLK_TAB: c_int = 9;
pub const SDLK_1: c_int = 49;
pub const SDLK_PLUS: c_int = 43;
pub const SDLK_EQUALS: c_int = 61;
pub const SDLK_MINUS: c_int = 45;
pub const SDLK_A: c_int = 97;
pub const SDLK_F: c_int = 102;
pub const SDLK_G: c_int = 103;
pub const SDLK_H: c_int = 104;
pub const SDLK_I: c_int = 105;
pub const SDLK_L: c_int = 108;
pub const SDLK_M: c_int = 109;
pub const SDLK_P: c_int = 112;
pub const SDLK_Q: c_int = 113;
pub const SDLK_R: c_int = 114;
pub const SDLK_T: c_int = 116;
pub const SDLK_Z: c_int = 122;
pub const SDLK_B: c_int = 98;
pub const SDLK_S: c_int = 115;
pub const SDLK_V: c_int = 118;
pub const SDLK_QUESTION: c_int = 63;
pub const SDLK_F9: c_int = 0x4000_0042;
pub const SDLK_F10: c_int = 0x4000_0043;
pub const SDLK_SLASH: c_int = 47;
pub const SDLK_O: c_int = 111;
pub const SDLK_DOWN: c_int = 0x4000_0051;
pub const SDLK_UP: c_int = 0x4000_0052;

pub const SDL_HINT_APP_NAME: &[u8] = b"SDL_APP_NAME\0";
pub const SDL_HINT_RENDER_DRIVER: &[u8] = b"SDL_RENDER_DRIVER\0";
pub const SDL_HINT_RENDER_VSYNC: &[u8] = b"SDL_RENDER_VSYNC\0";
pub const SDL_HINT_VIDEODRIVER: &[u8] = b"SDL_VIDEODRIVER\0";

#[link(name = "SDL2")]
extern "C" {
    pub fn SDL_SetWindowSize(window: *mut SDL_Window, w: c_int, h: c_int);
    pub fn SDL_ShowWindow(window: *mut SDL_Window);
    pub fn SDL_SetWindowIcon(window: *mut SDL_Window, icon: *mut SDL_Surface);
    pub fn SDL_RWFromFile(file: *const c_char, mode: *const c_char) -> *mut SDL_RWops;
    pub fn SDL_RWFromConstMem(mem: *const c_void, size: c_int) -> *mut SDL_RWops;
    pub fn SDL_LoadBMP_RW(src: *mut SDL_RWops, freesrc: c_int) -> *mut SDL_Surface;
    /// Returns SDL_bool (SDL_TRUE=1) as c_int.
    pub fn SDL_GetWindowWMInfo(window: *mut SDL_Window, info: *mut SDL_SysWMinfo) -> c_int;
    pub fn SDL_GetHint(name: *const c_char) -> *const c_char;
}

/// `SDL_LoadBMP(file)` — C macro expanding to
/// `SDL_LoadBMP_RW(SDL_RWFromFile(file, "rb"), 1)` (there is no
/// `SDL_LoadBMP` symbol in libSDL2; verified with nm).
///
/// # Safety
/// `file` must be a valid NUL-terminated path pointer.
pub unsafe fn sdl_load_bmp(file: *const c_char) -> *mut SDL_Surface {
    // SAFETY: caller contract; "rb" is a static NUL-terminated string.
    let rw = unsafe { SDL_RWFromFile(file, b"rb\0".as_ptr() as *const c_char) };
    if rw.is_null() {
        return std::ptr::null_mut();
    }
    // SAFETY: `rw` is a live RWops from SDL_RWFromFile; freesrc=1 mirrors
    // the macro (SDL frees the RWops after the load).
    unsafe { SDL_LoadBMP_RW(rw, 1) }
}

// ---------------------------------------------------------------------------
// Presentation open/rebuild API (gc573_streamer_framegen.c +
// gc573_streamer_sdl.c presentation_open). SDL_RendererInfo layout verified
// against SDL 2.32.76 (/tmp/sdlgt/gt2): name ptr@0, flags u32@8,
// num_texture_formats u32@12, texture_formats [u32;16]@16, max_texture_width
// c_int@80, max_texture_height c_int@84 => 88 bytes.
// ---------------------------------------------------------------------------

#[repr(C)]
#[derive(Clone, Copy)]
pub struct SDL_RendererInfo {
    pub name: *const c_char,
    pub flags: u32,
    pub num_texture_formats: u32,
    pub texture_formats: [u32; 16],
    pub max_texture_width: c_int,
    pub max_texture_height: c_int,
}

pub const SDL_WINDOWPOS_CENTERED: c_int = 0x2FFF_0000;
pub const SDL_WINDOW_HIDDEN: u32 = 0x0000_0008;
pub const SDL_WINDOW_BORDERLESS: u32 = 0x0000_0010;
pub const SDL_WINDOW_ALLOW_HIGHDPI: u32 = 0x0000_2000;
pub const SDL_WINDOW_MAXIMIZED: u32 = 0x0000_0080;

#[link(name = "SDL2")]
extern "C" {
    pub fn SDL_MaximizeWindow(window: *mut SDL_Window);
    pub fn SDL_GetWindowPosition(window: *mut SDL_Window, x: *mut c_int, y: *mut c_int);
    pub fn SDL_GetRendererInfo(renderer: *mut SDL_Renderer, info: *mut SDL_RendererInfo) -> c_int;
    pub fn SDL_RenderSetVSync(renderer: *mut SDL_Renderer, vsync: c_int) -> c_int;
    pub fn SDL_WasInit(flags: u32) -> u32;
    pub fn SDL_InitSubSystem(flags: u32) -> c_int;
    pub fn SDL_PollEvent(event: *mut SDL_Event) -> c_int;
}
