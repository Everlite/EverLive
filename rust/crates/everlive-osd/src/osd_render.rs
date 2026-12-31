// SPDX-License-Identifier: GPL-2.0-only
//! SDL_ttf rendering stack — Rust port of the rendering half of
//! `tools/libeverlive-core/osd/everlive_osd.c` (lines ~56-2836: surface
//! drawing helpers, text metrics, font management and every
//! `everlive_osd_build_*` / `everlive_osd_render_*` / `everlive_osd_destroy_*`
//! entry point).
//!
//! The pure (non-SDL) half of that C file — theme constants, enums, struct
//! layouts, card-spec parsing, stats formatting, placement math and hit
//! testing — lives in `everlive_core::osd` (ported earlier); this module
//! reuses those types and adds the SDL/SDL_ttf-dependent rendering on top.
//! Like the C original, it deliberately lives outside `everlive-core` so the
//! core crate grows no SDL dependency.
//!
//! Fidelity notes (verified against the C source):
//! - All geometry uses the same f32/f64 evaluation order as C; pixel
//!   blending is the same integer arithmetic (`blend_pixel_argb`).
//! - `build_card` computes `track_y` from the *pre-clamp* `track_h`, exactly
//!   like the C original (the clamp happens after the `track_y` initializer).
//! - Cache keys are built with the same printf formats and truncated to the
//!   same buffer sizes (`snprintf` semantics), so cache-hit behaviour is
//!   bit-identical, including keys that overflow their C buffers.
//! - The `EVERLIVE_OSD_DEBUG` print in `build_card` reproduces the C quirk of
//!   a literal `\\n` in the format string (prints "\n" as text, no newline).
//!
//! Threading contract (same as the C original, which has no locks): all
//! `everlive_osd_*` calls must come from a single thread. The font globals
//! are held in an `UnsafeCell` static under that contract.

#![allow(clippy::too_many_arguments)]

use std::cell::UnsafeCell;
use std::ffi::{c_char, c_void, CStr, CString};
use std::ptr::{null, null_mut};

use everlive_core::osd::*;
use everlive_core::utf8::{utf8_next, utf8_prev};
use libc::c_int;

use crate::sdl_ffi::*;
use crate::ttf_ffi::*;

// libm `lroundf` (round half away from zero, returns long); the libc crate
// does not export it. Used wherever the C code calls lroundf().
#[link(name = "m")]
extern "C" {
    fn lroundf(x: f32) -> libc::c_long;
}

const OSD_FONT_REGULAR: &str = "NotoSans-Regular.ttf";
const OSD_FONT_SEMIBOLD: &str = "NotoSans-SemiBold.ttf";
const OSD_FONT_EXTRABOLD: &str = "NotoSans-ExtraBold.ttf";
const OSD_FONT_MONO: &str = "NotoSansMono-SemiBold.ttf";
const OSD_FONT_ICONS: &str = "fa-solid-900.ttf";

const EMBEDDED_FONT_REGULAR: &[u8] =
    include_bytes!("../../everlive-hub/assets/fonts/NotoSans-Regular.ttf");
const EMBEDDED_FONT_SEMIBOLD: &[u8] =
    include_bytes!("../../everlive-hub/assets/fonts/NotoSans-SemiBold.ttf");
const EMBEDDED_FONT_EXTRABOLD: &[u8] =
    include_bytes!("../../everlive-hub/assets/fonts/NotoSans-ExtraBold.ttf");
const EMBEDDED_FONT_MONO: &[u8] =
    include_bytes!("../../everlive-hub/assets/fonts/NotoSansMono-SemiBold.ttf");
const EMBEDDED_FONT_ICONS: &[u8] =
    include_bytes!("../../everlive-hub/assets/fonts/fa-solid-900.ttf");

/// Open a TTF font from a static embedded byte slice via SDL_RWFromConstMem.
///
/// # Safety
/// `bytes` is `'static`, so the backing memory remains valid for the entire
/// lifetime of the returned `TTF_Font*` (`freesrc = 1` frees only `SDL_RWops`).
unsafe fn open_embedded_font(bytes: &'static [u8], ptsize: c_int) -> *mut TTF_Font {
    let rw = unsafe { SDL_RWFromConstMem(bytes.as_ptr().cast(), bytes.len() as c_int) };
    if rw.is_null() {
        return null_mut();
    }
    unsafe { TTF_OpenFontRW(rw, 1, ptsize) }
}

/// Empty C string ("" in C).
static EMPTY_CSTR: &[u8] = b"\0";

/// `"literal"` as a NUL-terminated C string pointer (MSRV-safe replacement
/// for c"..." literals, which need Rust 1.77).
macro_rules! cstr {
    ($s:literal) => {
        concat!($s, "\0").as_ptr() as *const c_char
    };
}

// ---------------------------------------------------------------------------
// Font globals (C: g_font_* / g_available / g_initialised / g_font_dir)
// ---------------------------------------------------------------------------

struct FontState {
    regular: *mut TTF_Font,
    semibold: *mut TTF_Font,
    extrabold: *mut TTF_Font,
    mono: *mut TTF_Font,
    icons: *mut TTF_Font,
    available: bool,
    initialised: bool,
    font_dir: [u8; 512],
}

impl FontState {
    const fn new() -> Self {
        FontState {
            regular: null_mut(),
            semibold: null_mut(),
            extrabold: null_mut(),
            mono: null_mut(),
            icons: null_mut(),
            available: false,
            initialised: false,
            font_dir: [0; 512],
        }
    }
}

struct FontsCell(UnsafeCell<FontState>);

// SAFETY: every access goes through `fonts()`/`fonts_mut()` and follows the
// single-threaded OSD contract documented in the module docs — identical to
// the C original's unlocked file-scope globals. No field is ever touched
// concurrently.
unsafe impl Sync for FontsCell {}

static FONTS: FontsCell = FontsCell(UnsafeCell::new(FontState::new()));

fn fonts() -> &'static FontState {
    // SAFETY: single-threaded OSD contract (module docs).
    unsafe { &*FONTS.0.get() }
}

fn fonts_mut() -> &'static mut FontState {
    // SAFETY: single-threaded OSD contract (module docs).
    unsafe { &mut *FONTS.0.get() }
}

// ---------------------------------------------------------------------------
// C-string helpers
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

/// `strcmp(field, s) == 0` where `field` is a NUL-padded C array and `s`
/// the exact key bytes (no terminator).
fn c_str_eq(field: &[u8], s: &[u8]) -> bool {
    c_bytes(field) == s
}

/// C `strstr(haystack, needle) != NULL` on two NUL-terminated strings.
///
/// # Safety
/// Both pointers must be valid NUL-terminated strings (caller contract,
/// same as C).
unsafe fn c_str_str(haystack: *const c_char, needle: *const c_char) -> bool {
    // SAFETY: caller contract; CStr::from_ptr requires NUL-terminated.
    let h = unsafe { CStr::from_ptr(haystack) }.to_bytes();
    // SAFETY: same.
    let n = unsafe { CStr::from_ptr(needle) }.to_bytes();
    if n.is_empty() {
        return true; // strstr with empty needle returns haystack
    }
    h.windows(n.len()).any(|w| w == n)
}

/// C `clamp01`. `f32::clamp` is identical to the C ternary chain,
/// including NaN (both comparisons false, value passes through) and -0.0
/// (neither comparison fires, -0.0 is returned) — same reasoning as
/// `everlive_core::osd::clamp_scale`.
fn clamp01(v: f32) -> f32 {
    v.clamp(0.0, 1.0)
}

// ---------------------------------------------------------------------------
// Surface drawing helpers (C: surface_color .. draw_icon_button)
// ---------------------------------------------------------------------------

/// C: `surface_color`.
///
/// # Safety
/// `surface` must be a valid SDL_Surface.
unsafe fn surface_color(surface: *mut SDL_Surface, rgb: u32, alpha: u8) -> u32 {
    // SAFETY: caller contract; format is owned by the surface.
    unsafe {
        SDL_MapRGBA(
            (*surface).format,
            ((rgb >> 16) & 0xff) as u8,
            ((rgb >> 8) & 0xff) as u8,
            (rgb & 0xff) as u8,
            alpha,
        )
    }
}

/// C: `blend_pixel_argb` — identical integer arithmetic (all intermediates
/// fit u32: max numerator ~33.2M, max divisor 130050).
fn blend_pixel_argb(dst: &mut u32, sr: u8, sg: u8, sb: u8, sa: u8) {
    if sa == 0 {
        return;
    }
    let d = *dst;
    let da = (d >> 24) as u8;
    if sa == 255 || da == 0 {
        *dst = ((sa as u32) << 24) | ((sr as u32) << 16) | ((sg as u32) << 8) | (sb as u32);
        return;
    }
    let inv = 255u32 - sa as u32;
    let out_a = sa as u32 + ((da as u32 * inv + 127) / 255);
    if out_a == 0 {
        *dst = 0;
        return;
    }
    let dr = (d >> 16) & 0xff;
    let dg = (d >> 8) & 0xff;
    let db = d & 0xff;
    let or_ = (((sr as u32 * sa as u32 * 255) + (dr * da as u32 * inv) + out_a * 127)
        / (out_a * 255)) as u8;
    let og = (((sg as u32 * sa as u32 * 255) + (dg * da as u32 * inv) + out_a * 127)
        / (out_a * 255)) as u8;
    let ob = (((sb as u32 * sa as u32 * 255) + (db * da as u32 * inv) + out_a * 127)
        / (out_a * 255)) as u8;
    *dst = (out_a << 24) | ((or_ as u32) << 16) | ((og as u32) << 8) | (ob as u32);
}

/// C: `sdf_rounded_box` — same f32 evaluation order (sqrtss == sqrtf).
fn sdf_rounded_box(
    px: f32,
    py: f32,
    cx: f32,
    cy: f32,
    hx: f32,
    hy: f32,
    rtl: f32,
    rtr: f32,
    rbr: f32,
    rbl: f32,
) -> f32 {
    let dx = px - cx;
    let dy = py - cy;
    let r = if dx < 0.0 {
        if dy < 0.0 {
            rtl
        } else {
            rbl
        }
    } else if dy < 0.0 {
        rtr
    } else {
        rbr
    };
    let qx = dx.abs() - hx + r;
    let qy = dy.abs() - hy + r;
    let mx = if qx > 0.0 { qx } else { 0.0 };
    let my = if qy > 0.0 { qy } else { 0.0 };
    let mut inside = if qx > qy { qx } else { qy };
    if inside > 0.0 {
        inside = 0.0;
    }
    (mx * mx + my * my).sqrt() + inside - r
}

/// C: `aa_coverage`.
fn aa_coverage(dist: f32) -> f32 {
    let t = clamp01((0.625 - dist) / 1.25);
    t * t * (3.0 - 2.0 * t)
}

/// C: `draw_rounded_box_corners`.
///
/// # Safety
/// `surface` must be a valid, locked-if-needed SDL_Surface with 32-bit
/// ARGB pixels; the pixel loop writes within the clipped bounds computed
/// from `surface->w/h/pitch`, exactly like the C original.
unsafe fn draw_rounded_box_corners(
    surface: *mut SDL_Surface,
    x: c_int,
    y: c_int,
    w: c_int,
    h: c_int,
    rtl: c_int,
    rtr: c_int,
    rbr: c_int,
    rbl: c_int,
    fill_rgb: u32,
    fill_a: u8,
    border_w: f32,
    border_rgb: u32,
    border_a: u8,
) {
    let mut rtl = rtl;
    let mut rtr = rtr;
    let mut rbr = rbr;
    let mut rbl = rbl;
    if surface.is_null() || w <= 0 || h <= 0 {
        return;
    }
    // SAFETY: surface validated non-null above; fields read like C.
    let (sw, sh) = unsafe { ((*surface).w, (*surface).h) };
    let max_r = (if w < h { w } else { h }) / 2;
    if rtl < 0 {
        rtl = 0;
    } else if rtl > max_r {
        rtl = max_r;
    }
    if rtr < 0 {
        rtr = 0;
    } else if rtr > max_r {
        rtr = max_r;
    }
    if rbr < 0 {
        rbr = 0;
    } else if rbr > max_r {
        rbr = max_r;
    }
    if rbl < 0 {
        rbl = 0;
    } else if rbl > max_r {
        rbl = max_r;
    }

    let x0 = if x - 1 < 0 { 0 } else { x - 1 };
    let y0 = if y - 1 < 0 { 0 } else { y - 1 };
    let x1 = if x + w + 1 > sw { sw } else { x + w + 1 };
    let y1 = if y + h + 1 > sh { sh } else { y + h + 1 };
    if x0 >= x1 || y0 >= y1 {
        return;
    }

    let mut inset = rtl;
    if rtr > inset {
        inset = rtr;
    }
    if rbr > inset {
        inset = rbr;
    }
    if rbl > inset {
        inset = rbl;
    }
    let has_border = border_w > 0.0 && border_a > 0;
    if has_border {
        inset += (border_w.ceil() as c_int) + 2;
    } else {
        inset += 2;
    }

    let fr = ((fill_rgb >> 16) & 0xff) as u8;
    let fg = ((fill_rgb >> 8) & 0xff) as u8;
    let fb = (fill_rgb & 0xff) as u8;
    let br = ((border_rgb >> 16) & 0xff) as u8;
    let bg = ((border_rgb >> 8) & 0xff) as u8;
    let bb = (border_rgb & 0xff) as u8;

    let mut ix0 = 0;
    let mut iy0 = 0;
    let mut ix1 = 0;
    let mut iy1 = 0;
    let mut has_fast = false;

    if fill_a == 255 && w > inset * 2 && h > inset * 2 {
        ix0 = x + inset;
        iy0 = y + inset;
        ix1 = x + w - inset;
        iy1 = y + h - inset;
        if ix0 < x0 {
            ix0 = x0;
        }
        if iy0 < y0 {
            iy0 = y0;
        }
        if ix1 > x1 {
            ix1 = x1;
        }
        if iy1 > y1 {
            iy1 = y1;
        }
        if ix0 < ix1 && iy0 < iy1 {
            let inner = SDL_Rect {
                x: ix0,
                y: iy0,
                w: ix1 - ix0,
                h: iy1 - iy0,
            };
            // SAFETY: surface valid; inner rect clamped to surface bounds.
            unsafe {
                SDL_FillRect(surface, &inner, surface_color(surface, fill_rgb, 255));
            }
            has_fast = true;
        }
    }

    let mut locked = false;
    // SAFETY: surface valid; SDL_MUSTLOCK(S) == (flags & SDL_RLEACCEL) != 0.
    if unsafe { (*surface).flags } & SDL_RLEACCEL != 0 {
        // SAFETY: surface valid.
        if unsafe { SDL_LockSurface(surface) } == 0 {
            locked = true;
        } else {
            return;
        }
    }
    let cx = x as f32 + w as f32 * 0.5;
    let cy = y as f32 + h as f32 * 0.5;
    let hx = w as f32 * 0.5;
    let hy = h as f32 * 0.5;
    // SAFETY: surface valid; pixels/pitch read like C. The loop bounds are
    // clipped to [0, surface->w/h) so every `row.offset(ix)` write stays
    // inside the surface allocation (pitch_px * h 32-bit pixels).
    let (pixels, pitch_px) = unsafe { ((*surface).pixels as *mut u32, (*surface).pitch / 4) };

    let mut iy = y0;
    while iy < y1 {
        // SAFETY: iy in [y0, y1) ⊆ [0, sh); row start within allocation.
        let row = unsafe { pixels.offset(iy.wrapping_mul(pitch_px) as isize) };
        let py = iy as f32 + 0.5;
        let mut ix = x0;
        while ix < x1 {
            if has_fast && ix >= ix0 && ix < ix1 && iy >= iy0 && iy < iy1 {
                ix += 1;
                continue;
            }
            let dist = sdf_rounded_box(
                ix as f32 + 0.5,
                py,
                cx,
                cy,
                hx,
                hy,
                rtl as f32,
                rtr as f32,
                rbr as f32,
                rbl as f32,
            );
            let outer_cov = aa_coverage(dist);
            if outer_cov <= 0.0 {
                ix += 1;
                continue;
            }
            if has_border {
                let inner_cov = aa_coverage(dist + border_w);
                let wf = inner_cov * (fill_a as f32 / 255.0);
                let wb = (outer_cov - inner_cov) * (border_a as f32 / 255.0);
                let oa = wf + wb;
                if oa <= 0.0 {
                    ix += 1;
                    continue;
                }
                let sa = unsafe { lroundf(clamp01(oa) * 255.0) } as u8;
                let sr = unsafe { lroundf((fr as f32 * wf + br as f32 * wb) / oa) } as u8;
                let sg = unsafe { lroundf((fg as f32 * wf + bg as f32 * wb) / oa) } as u8;
                let sb = unsafe { lroundf((fb as f32 * wf + bb as f32 * wb) / oa) } as u8;
                // SAFETY: ix in [x0, x1) ⊆ [0, sw); within the row.
                blend_pixel_argb(unsafe { &mut *row.offset(ix as isize) }, sr, sg, sb, sa);
            } else if fill_a > 0 {
                let sa = unsafe { lroundf(fill_a as f32 * outer_cov) } as u8;
                // SAFETY: same bounds argument as above.
                blend_pixel_argb(unsafe { &mut *row.offset(ix as isize) }, fr, fg, fb, sa);
            }
            ix += 1;
        }
        iy += 1;
    }
    if locked {
        // SAFETY: surface was locked above and is still valid.
        unsafe { SDL_UnlockSurface(surface) };
    }
}

/// C: `draw_rounded_box`.
///
/// # Safety
/// See [`draw_rounded_box_corners`].
unsafe fn draw_rounded_box(
    surface: *mut SDL_Surface,
    x: c_int,
    y: c_int,
    w: c_int,
    h: c_int,
    radius: c_int,
    fill_rgb: u32,
    fill_a: u8,
    border_w: f32,
    border_rgb: u32,
    border_a: u8,
) {
    // SAFETY: forwarded caller contract.
    unsafe {
        draw_rounded_box_corners(
            surface, x, y, w, h, radius, radius, radius, radius, fill_rgb, fill_a, border_w,
            border_rgb, border_a,
        )
    }
}

/// C: `fill_circle_aa`.
///
/// # Safety
/// See [`draw_rounded_box_corners`].
unsafe fn fill_circle_aa(
    surface: *mut SDL_Surface,
    cx: f32,
    cy: f32,
    radius: f32,
    rgb: u32,
    alpha: u8,
) {
    if surface.is_null() || radius <= 0.0 || alpha == 0 {
        return;
    }
    let sr = ((rgb >> 16) & 0xff) as u8;
    let sg = ((rgb >> 8) & 0xff) as u8;
    let sb = (rgb & 0xff) as u8;
    // SAFETY: surface validated non-null above.
    let (sw, sh) = unsafe { ((*surface).w, (*surface).h) };
    let mut x0 = (cx - radius - 2.0).floor() as c_int;
    let mut y0 = (cy - radius - 2.0).floor() as c_int;
    let mut x1 = (cx + radius + 2.0).ceil() as c_int;
    let mut y1 = (cy + radius + 2.0).ceil() as c_int;
    if x0 < 0 {
        x0 = 0;
    }
    if y0 < 0 {
        y0 = 0;
    }
    if x1 > sw {
        x1 = sw;
    }
    if y1 > sh {
        y1 = sh;
    }
    if x0 >= x1 || y0 >= y1 {
        return;
    }

    let mut locked = false;
    // SAFETY: surface valid; SDL_MUSTLOCK expansion verified against header.
    if unsafe { (*surface).flags } & SDL_RLEACCEL != 0 {
        if unsafe { SDL_LockSurface(surface) } == 0 {
            locked = true;
        } else {
            return;
        }
    }
    // SAFETY: bounds clipped to the surface as in C (see draw_rounded_box_corners).
    let (pixels, pitch_px) = unsafe { ((*surface).pixels as *mut u32, (*surface).pitch / 4) };
    let mut iy = y0;
    while iy < y1 {
        let row = unsafe { pixels.offset(iy.wrapping_mul(pitch_px) as isize) };
        let dy = (iy as f32 + 0.5) - cy;
        let mut ix = x0;
        while ix < x1 {
            let dx = (ix as f32 + 0.5) - cx;
            let dist = (dx * dx + dy * dy).sqrt() - radius;
            let cov = aa_coverage(dist);
            if cov <= 0.0 {
                ix += 1;
                continue;
            }
            let sa = unsafe { lroundf(alpha as f32 * cov) } as u8;
            blend_pixel_argb(unsafe { &mut *row.offset(ix as isize) }, sr, sg, sb, sa);
            ix += 1;
        }
        iy += 1;
    }
    if locked {
        unsafe { SDL_UnlockSurface(surface) };
    }
}

/// C: `blit_surface` — sets blend mode, blits at (x, y) and frees `src`.
///
/// # Safety
/// `dst`/`src` must be valid SDL_Surfaces; `src` is consumed (freed) like C.
unsafe fn blit_surface(dst: *mut SDL_Surface, src: *mut SDL_Surface, x: c_int, y: c_int) {
    if dst.is_null() || src.is_null() {
        return;
    }
    let mut pos = SDL_Rect { x, y, w: 0, h: 0 };
    // SAFETY: caller contract; SDL_UpperBlit is what SDL_BlitSurface expands to.
    unsafe {
        SDL_SetSurfaceBlendMode(src, SDL_BLENDMODE_BLEND);
        SDL_UpperBlit(src, null(), dst, &mut pos);
        SDL_FreeSurface(src);
    }
}

// ---------------------------------------------------------------------------
// Text helpers (C: render_text .. draw_icon_button)
// ---------------------------------------------------------------------------

/// C: `render_text`.
///
/// # Safety
/// `text` must be NUL-terminated (or null); `font` a valid TTF_Font (or null).
unsafe fn render_text(
    text: *const c_char,
    font: *mut TTF_Font,
    size: c_int,
    rgb: u32,
    alpha: u8,
) -> *mut SDL_Surface {
    let color = SDL_Color {
        r: ((rgb >> 16) & 0xff) as u8,
        g: ((rgb >> 8) & 0xff) as u8,
        b: (rgb & 0xff) as u8,
        a: alpha,
    };
    if text.is_null() || unsafe { *text } == 0 || font.is_null() {
        return null_mut();
    }
    // SAFETY: caller contract (font valid, text NUL-terminated).
    unsafe {
        if TTF_SetFontSize(font, size) < 0 {
            return null_mut();
        }
        TTF_RenderUTF8_Blended(font, text, color)
    }
}

/// C: `render_glyph` (uses the global icons font).
///
/// # Safety
/// Same contract as [`render_text`]; the icons font is process-global.
unsafe fn render_glyph(codepoint: u32, size: c_int, rgb: u32, alpha: u8) -> *mut SDL_Surface {
    let color = SDL_Color {
        r: ((rgb >> 16) & 0xff) as u8,
        g: ((rgb >> 8) & 0xff) as u8,
        b: (rgb & 0xff) as u8,
        a: alpha,
    };
    let icons = fonts().icons;
    if icons.is_null() {
        return null_mut();
    }
    // SAFETY: icons font is opened in everlive_osd_init and closed only in
    // everlive_osd_shutdown (single-thread contract).
    unsafe {
        if TTF_SetFontSize(icons, size) < 0 {
            return null_mut();
        }
        TTF_RenderGlyph32_Blended(icons, codepoint, color)
    }
}

/// C: `text_width`.
///
/// # Safety
/// See [`render_text`].
unsafe fn text_width(text: *const c_char, font: *mut TTF_Font, size: c_int) -> c_int {
    if text.is_null() || unsafe { *text } == 0 || font.is_null() {
        return 0;
    }
    let mut w = 0;
    let mut h = 0;
    // SAFETY: caller contract.
    unsafe {
        if TTF_SetFontSize(font, size) < 0 {
            return 0;
        }
        if TTF_SizeUTF8(font, text, &mut w, &mut h) < 0 {
            return 0;
        }
    }
    w
}

/// C: `text_height` (returns `size` on failure, like C).
///
/// # Safety
/// `font` must be a valid TTF_Font or null.
unsafe fn text_height(font: *mut TTF_Font, size: c_int) -> c_int {
    if font.is_null() {
        return size;
    }
    // SAFETY: caller contract.
    unsafe {
        if TTF_SetFontSize(font, size) < 0 {
            return size;
        }
        TTF_FontHeight(font)
    }
}

/// C: `glyph_width` (returns `size` on failure, like C).
///
/// # Safety
/// Relies on the global icons font being valid (init/shutdown contract).
unsafe fn glyph_width(codepoint: u32, size: c_int) -> c_int {
    let icons = fonts().icons;
    if icons.is_null() {
        return size;
    }
    let mut minx = 0;
    let mut maxx = 0;
    let mut miny = 0;
    let mut maxy = 0;
    let mut advance = 0;
    // SAFETY: icons font valid under the init/shutdown contract.
    unsafe {
        if TTF_SetFontSize(icons, size) < 0 {
            return size;
        }
        if TTF_GlyphMetrics32(
            icons,
            codepoint,
            &mut minx,
            &mut maxx,
            &mut miny,
            &mut maxy,
            &mut advance,
        ) < 0
        {
            return size;
        }
    }
    if maxx > minx {
        maxx - minx
    } else {
        advance
    }
}

/// C: `draw_text`.
///
/// # Safety
/// See [`render_text`] and [`blit_surface`]; `out_w` may be null.
unsafe fn draw_text(
    surface: *mut SDL_Surface,
    text: *const c_char,
    font: *mut TTF_Font,
    size: c_int,
    x: c_int,
    y: c_int,
    rgb: u32,
    alpha: u8,
    out_w: *mut c_int,
) {
    // SAFETY: forwarded caller contract.
    let rendered = unsafe { render_text(text, font, size, rgb, alpha) };
    if rendered.is_null() {
        if !out_w.is_null() {
            unsafe { *out_w = 0 };
        }
        return;
    }
    if !out_w.is_null() {
        unsafe { *out_w = (*rendered).w };
    }
    // SAFETY: rendered is a fresh surface owned by us; blit_surface frees it.
    unsafe { blit_surface(surface, rendered, x, y) };
}

/// Copy one UTF-8 glyph (≤4 bytes) into a zero-padded 5-byte C string
/// buffer, mirroring C's `char glyph[5] = { 0 }; memcpy(glyph, p, n);`.
fn glyph_buf(bytes: &[u8]) -> [u8; 5] {
    let mut g = [0u8; 5];
    g[..bytes.len()].copy_from_slice(bytes);
    g
}

/// C: `text_width_tracked`.
///
/// # Safety
/// See [`render_text`].
unsafe fn text_width_tracked(
    text: *const c_char,
    font: *mut TTF_Font,
    size: c_int,
    tracking: c_int,
) -> c_int {
    if text.is_null() || unsafe { *text } == 0 || font.is_null() {
        return 0;
    }
    // SAFETY: caller contract; CStr requires NUL-terminated.
    let bytes = unsafe { CStr::from_ptr(text) }.to_bytes();
    let mut width = 0;
    let mut first = true;
    let mut i = 0usize;
    while i < bytes.len() {
        let n = utf8_next(&bytes[i..]);
        if n == 0 {
            break;
        }
        let glyph = glyph_buf(&bytes[i..i + n]);
        if !first {
            width += tracking;
        }
        width += unsafe { text_width(glyph.as_ptr() as *const c_char, font, size) };
        first = false;
        i += n;
    }
    width
}

/// C: `draw_text_tracked`.
///
/// # Safety
/// See [`draw_text`]; `out_w` may be null.
unsafe fn draw_text_tracked(
    surface: *mut SDL_Surface,
    text: *const c_char,
    font: *mut TTF_Font,
    size: c_int,
    x: c_int,
    y: c_int,
    rgb: u32,
    alpha: u8,
    tracking: c_int,
    out_w: *mut c_int,
) {
    let mut x = x;
    if !out_w.is_null() {
        unsafe { *out_w = 0 };
    }
    if text.is_null() || unsafe { *text } == 0 || font.is_null() {
        return;
    }
    // SAFETY: caller contract; CStr requires NUL-terminated.
    let bytes = unsafe { CStr::from_ptr(text) }.to_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        let n = utf8_next(&bytes[i..]);
        if n == 0 {
            break;
        }
        let glyph = glyph_buf(&bytes[i..i + n]);
        let mut w = 0;
        // SAFETY: glyph buffer is NUL-padded; surface/font per contract.
        unsafe {
            draw_text(
                surface,
                glyph.as_ptr() as *const c_char,
                font,
                size,
                x,
                y,
                rgb,
                alpha,
                &mut w,
            )
        };
        x += w + tracking;
        if !out_w.is_null() {
            unsafe { *out_w += w + tracking };
        }
        i += n;
    }
    if !out_w.is_null() && unsafe { *out_w } > 0 {
        unsafe { *out_w -= tracking };
    }
}

/// C: `elide_text` — truncates `text` into the fixed `out` buffer with an
/// ellipsis so it fits `max_width` pixels. `out` must be NUL-terminated on
/// entry/exit exactly like the C char array.
///
/// # Safety
/// `text` must be NUL-terminated or null; `font` valid or null.
unsafe fn elide_text(
    text: *const c_char,
    font: *mut TTF_Font,
    size: c_int,
    max_width: c_int,
    out: &mut [u8],
) {
    const ELLIPSIS: &[u8] = b"\xE2\x80\xA6\0"; // C: "\xE2\x80\xA6", sizeof == 4
    if out.is_empty() {
        return;
    }
    if text.is_null() {
        out[0] = 0;
        return;
    }
    // SAFETY: caller contract; CStr requires NUL-terminated.
    let src = unsafe { CStr::from_ptr(text) }.to_bytes();
    snprintf_copy(out, src);
    // SAFETY: out is NUL-terminated by snprintf_copy.
    if max_width <= 0
        || unsafe { text_width(out.as_ptr() as *const c_char, font, size) } <= max_width
    {
        return;
    }

    let ellipsis_w = unsafe { text_width(ELLIPSIS.as_ptr() as *const c_char, font, size) };
    let mut len = c_bytes(out).len();
    while len > 0 {
        len = utf8_prev(out, len);
        out[len] = 0;
        // SAFETY: out is NUL-terminated at `len`.
        if unsafe { text_width(out.as_ptr() as *const c_char, font, size) } + ellipsis_w
            <= max_width
        {
            let cur = c_bytes(out).len();
            // C: if (strlen(out) + sizeof(ellipsis) <= out_size) strcat(...)
            if cur + ELLIPSIS.len() <= out.len() {
                out[cur..cur + 3].copy_from_slice(&ELLIPSIS[..3]);
                out[cur + 3] = 0;
            }
            return;
        }
    }
    out[0] = 0;
}

/// C: `draw_glyph`.
///
/// # Safety
/// See [`render_glyph`] and [`blit_surface`].
unsafe fn draw_glyph(
    surface: *mut SDL_Surface,
    codepoint: u32,
    size: c_int,
    x: c_int,
    y: c_int,
    rgb: u32,
    alpha: u8,
) {
    // SAFETY: forwarded caller contract.
    let rendered = unsafe { render_glyph(codepoint, size, rgb, alpha) };
    if !rendered.is_null() {
        unsafe { blit_surface(surface, rendered, x, y) };
    }
}

/// C: `draw_chip`.
///
/// # Safety
/// See [`draw_rounded_box`].
unsafe fn draw_chip(
    surface: *mut SDL_Surface,
    x: c_int,
    y: c_int,
    w: c_int,
    h: c_int,
    radius: c_int,
    fill: u32,
    border: u32,
) {
    // SAFETY: forwarded caller contract.
    unsafe { draw_rounded_box(surface, x, y, w, h, radius, fill, 255, 1.0, border, 255) }
}

/// C: `draw_icon_button`.
///
/// # Safety
/// See [`draw_chip`] and [`render_glyph`].
unsafe fn draw_icon_button(
    surface: *mut SDL_Surface,
    x: c_int,
    y: c_int,
    size: c_int,
    radius: c_int,
    glyph: u32,
    glyph_size: c_int,
    fill: u32,
    border: u32,
    color: u32,
    filled: bool,
    hovered: bool,
) {
    if filled {
        // SAFETY: forwarded caller contract.
        unsafe { draw_chip(surface, x, y, size, size, radius, fill, border) };
    } else if hovered {
        unsafe {
            draw_chip(
                surface,
                x,
                y,
                size,
                size,
                radius,
                EVERLIVE_OSD_HOVER_BG,
                EVERLIVE_OSD_HOVER_BORDER,
            )
        };
    }
    // SAFETY: forwarded caller contract.
    let rendered = unsafe { render_glyph(glyph, glyph_size, color, 255) };
    if !rendered.is_null() {
        // SAFETY: rendered valid; blit frees it. Centered like C.
        unsafe {
            blit_surface(
                surface,
                rendered,
                x + (size - (*rendered).w) / 2,
                y + (size - (*rendered).h) / 2,
            )
        };
    }
}

// ---------------------------------------------------------------------------
// Font discovery / init / shutdown (C: file_exists .. everlive_osd_shutdown)
// ---------------------------------------------------------------------------

/// C: `file_exists` — `access(path, R_OK) == 0`.
///
/// # Safety
/// `path` must be NUL-terminated or null.
unsafe fn file_exists(path: *const c_char) -> bool {
    if path.is_null() || unsafe { *path } == 0 {
        return false;
    }
    // SAFETY: caller contract; access(2) takes a NUL-terminated path.
    unsafe { libc::access(path, libc::R_OK) == 0 }
}

/// C: `font_path` — builds `dir/name` into `out` (snprintf semantics) and
/// returns whether it exists. Returns false when the joined path would not
/// fit (C: `snprintf(...) >= size`).
///
/// # Safety
/// `dir` must be NUL-terminated or null.
unsafe fn font_path(out: &mut [u8], dir: *const c_char, name: &str) -> bool {
    if dir.is_null() || unsafe { *dir } == 0 {
        return false;
    }
    // SAFETY: caller contract; CStr requires NUL-terminated.
    let dir_bytes = unsafe { CStr::from_ptr(dir) }.to_bytes();
    let mut full = Vec::with_capacity(dir_bytes.len() + 1 + name.len());
    full.extend_from_slice(dir_bytes);
    full.push(b'/');
    full.extend_from_slice(name.as_bytes());
    // C: if (snprintf(out, size, "%s/%s", dir, name) >= (int)size) return false;
    if full.len() >= out.len() {
        return false;
    }
    out[..full.len()].copy_from_slice(&full);
    out[full.len()] = 0;
    // SAFETY: out is NUL-terminated at full.len().
    unsafe { file_exists(out.as_ptr() as *const c_char) }
}

/// C: `font_directory` — returns a pointer into the static `g_font_dir`
/// buffer, or null when no candidate directory exists.
fn font_directory() -> *const c_char {
    const CANDIDATES: [&str; 2] = [
        "/usr/share/everlive/fonts",
        "/usr/local/share/everlive/fonts",
    ];

    if let Some(env) = std::env::var_os("EVERLIVE_FONT_DIR") {
        use std::os::unix::ffi::OsStrExt;
        let bytes = env.as_os_str().as_bytes();
        if let Ok(cs) = CString::new(bytes) {
            // SAFETY: cs is NUL-terminated.
            if unsafe { file_exists(cs.as_ptr()) } {
                snprintf_copy(&mut fonts_mut().font_dir, bytes);
                return fonts().font_dir.as_ptr() as *const c_char;
            }
        }
    }
    for cand in CANDIDATES {
        let cs = CString::new(cand).expect("static candidate has no NUL");
        // SAFETY: cs is NUL-terminated.
        if unsafe { file_exists(cs.as_ptr()) } {
            snprintf_copy(&mut fonts_mut().font_dir, cand.as_bytes());
            return fonts().font_dir.as_ptr() as *const c_char;
        }
    }
    // C: SDL_GetBasePath() + "../everlive/fonts" into char base[512]
    // (snprintf truncation is NOT checked in C — the truncated path is
    // tested as-is; reproduced here).
    // SAFETY: SDL_GetBasePath returns an SDL-allocated string or null.
    unsafe {
        let base_path = SDL_GetBasePath();
        if !base_path.is_null() {
            let base = CStr::from_ptr(base_path).to_bytes();
            let mut full = Vec::with_capacity(base.len() + 18);
            full.extend_from_slice(base);
            full.extend_from_slice(b"../everlive/fonts");
            let mut buf = [0u8; 512];
            snprintf_copy(&mut buf, &full);
            let found = file_exists(buf.as_ptr() as *const c_char);
            SDL_free(base_path as *mut c_void);
            if found {
                snprintf_copy(&mut fonts_mut().font_dir, c_bytes(&buf));
                return fonts().font_dir.as_ptr() as *const c_char;
            }
        }
    }
    null()
}

/// C: `everlive_osd_set_font_dir`.
///
/// # Safety
/// `dir` must be NUL-terminated or null.
pub unsafe fn everlive_osd_set_font_dir(dir: *const c_char) {
    if !dir.is_null() && unsafe { *dir } != 0 {
        // SAFETY: caller contract; CStr requires NUL-terminated.
        let bytes = unsafe { CStr::from_ptr(dir) }.to_bytes();
        snprintf_copy(&mut fonts_mut().font_dir, bytes);
    }
}

/// C: `everlive_osd_init`. Returns 0 on success, -1 on failure (and on
/// repeated calls after a failure), exactly like C.
///
/// # Safety
/// Single-threaded OSD contract (module docs); must be paired with
/// [`everlive_osd_shutdown`].
pub unsafe fn everlive_osd_init() -> c_int {
    if fonts().initialised {
        return if fonts().available { 0 } else { -1 };
    }
    fonts_mut().initialised = true;

    // SAFETY: TTF_Init takes no arguments.
    if unsafe { TTF_Init() } < 0 {
        // SAFETY: SDL_GetError returns a static string.
        eprintln!("[OSD] SDL_ttf init failed: {}", unsafe {
            sdl_error_string()
        });
        return -1;
    }
    let dir: *const c_char = if fonts().font_dir[0] != 0 {
        fonts().font_dir.as_ptr() as *const c_char
    } else {
        font_directory()
    };
    let mut path = [0u8; 768];
    let mut open_font = |name: &str, embedded: &'static [u8]| -> *mut TTF_Font {
        if !dir.is_null() && unsafe { font_path(&mut path, dir, name) } {
            let f = unsafe { TTF_OpenFont(path.as_ptr() as *const c_char, 32) };
            if !f.is_null() {
                return f;
            }
        }
        unsafe { open_embedded_font(embedded, 32) }
    };

    fonts_mut().regular = open_font(OSD_FONT_REGULAR, EMBEDDED_FONT_REGULAR);
    if fonts().regular.is_null() {
        eprintln!("[OSD] Cannot open {}", OSD_FONT_REGULAR);
        return -1;
    }
    fonts_mut().semibold = open_font(OSD_FONT_SEMIBOLD, EMBEDDED_FONT_SEMIBOLD);
    if fonts().semibold.is_null() {
        eprintln!("[OSD] Cannot open {}", OSD_FONT_SEMIBOLD);
        return -1;
    }
    fonts_mut().icons = open_font(OSD_FONT_ICONS, EMBEDDED_FONT_ICONS);
    if fonts().icons.is_null() {
        eprintln!("[OSD] Cannot open {}", OSD_FONT_ICONS);
        return -1;
    }
    fonts_mut().extrabold = open_font(OSD_FONT_EXTRABOLD, EMBEDDED_FONT_EXTRABOLD);
    fonts_mut().mono = open_font(OSD_FONT_MONO, EMBEDDED_FONT_MONO);
    if fonts().extrabold.is_null() {
        fonts_mut().extrabold = fonts().semibold;
    }
    if fonts().mono.is_null() {
        fonts_mut().mono = fonts().regular;
    }

    // SAFETY: all five fonts are valid here (fallbacks assigned above).
    unsafe {
        TTF_SetFontHinting(fonts().regular, TTF_HINTING_LIGHT);
        TTF_SetFontHinting(fonts().semibold, TTF_HINTING_LIGHT);
        TTF_SetFontHinting(fonts().extrabold, TTF_HINTING_LIGHT);
        TTF_SetFontHinting(fonts().mono, TTF_HINTING_LIGHT);
        TTF_SetFontHinting(fonts().icons, TTF_HINTING_LIGHT);
    }
    fonts_mut().available = true;
    0
}

/// C: `everlive_osd_available`.
pub fn everlive_osd_available() -> bool {
    fonts().available
}

/// C: `everlive_osd_shutdown`.
///
/// # Safety
/// Single-threaded OSD contract; no OSD call may run concurrently.
pub unsafe fn everlive_osd_shutdown() {
    let (regular, semibold, extrabold, mono, icons, initialised) = {
        let f = fonts();
        (
            f.regular,
            f.semibold,
            f.extrabold,
            f.mono,
            f.icons,
            f.initialised,
        )
    };
    // SAFETY: fonts opened by everlive_osd_init; each closed at most once
    // (extrabold/mono may alias semibold/regular — guarded like C).
    unsafe {
        if !regular.is_null() {
            TTF_CloseFont(regular);
        }
        if !semibold.is_null() {
            TTF_CloseFont(semibold);
        }
        if !extrabold.is_null() && extrabold != semibold {
            TTF_CloseFont(extrabold);
        }
        if !mono.is_null() && mono != regular {
            TTF_CloseFont(mono);
        }
        if !icons.is_null() {
            TTF_CloseFont(icons);
        }
    }
    let fm = fonts_mut();
    fm.regular = null_mut();
    fm.semibold = null_mut();
    fm.extrabold = null_mut();
    fm.mono = null_mut();
    fm.icons = null_mut();
    fm.available = false;
    if initialised {
        // SAFETY: paired with the TTF_Init in everlive_osd_init.
        unsafe { TTF_Quit() };
    }
    fm.initialised = false;
}

// ---------------------------------------------------------------------------
// Toast (C: everlive_osd_build_toast)
// ---------------------------------------------------------------------------

/// C: `everlive_osd_build_toast`.
///
/// # Safety
/// `renderer` must be a valid SDL_Renderer; `text` NUL-terminated or null;
/// `texture`/`width`/`height`/`scale_out` valid out-pointers or null
/// (`texture` must be non-null, like C). `*texture` must be null or a
/// texture previously returned here (it is destroyed on replace).
pub unsafe fn everlive_osd_build_toast(
    renderer: *mut SDL_Renderer,
    text: *const c_char,
    tone: OsdTone,
    viewport_h: c_int,
    texture: *mut *mut c_void,
    width: *mut c_int,
    height: *mut c_int,
    scale_out: *mut c_int,
) -> bool {
    let s = clamp_scale(viewport_h as f32 / 1080.0);
    let u = EVERLIVE_OSD_HUB_SCALE * s;
    let mut font_size = uscale(EVERLIVE_OSD_TOAST_SIZE, u);
    let mut pad_x = uscale(EVERLIVE_OSD_TOAST_PAD_X, u);
    let mut gap = uscale(EVERLIVE_OSD_GAP, u);
    let mut dot = uscale(EVERLIVE_OSD_TOAST_DOT, u);
    let mut radius = uscale(EVERLIVE_OSD_RADIUS_TOAST, u);
    let surf_pad = 1;

    if renderer.is_null()
        || texture.is_null()
        || !fonts().available
        || text.is_null()
        || unsafe { *text } == 0
    {
        return false;
    }
    if font_size < 11 {
        font_size = 11;
    }
    if pad_x < 8 {
        pad_x = 8;
    }
    if gap < 6 {
        gap = 6;
    }
    if dot < 5 {
        dot = 5;
    }
    if radius < 4 {
        radius = 4;
    }
    let (bg, border_color, fg) = match tone {
        OsdTone::Mint => (
            EVERLIVE_OSD_MINT_BG,
            EVERLIVE_OSD_MINT_BORDER,
            EVERLIVE_OSD_MINT,
        ),
        OsdTone::Warn => (
            EVERLIVE_OSD_WARN_BG,
            EVERLIVE_OSD_WARN_BORDER,
            EVERLIVE_OSD_WARN,
        ),
        OsdTone::Danger => (
            EVERLIVE_OSD_DANGER_BG,
            EVERLIVE_OSD_DANGER_BORDER,
            EVERLIVE_OSD_DANGER,
        ),
        OsdTone::Neutral => (
            EVERLIVE_OSD_CHIP_BG,
            EVERLIVE_OSD_CHIP_BORDER,
            EVERLIVE_OSD_TEXT_MUTED,
        ),
    };
    // SAFETY: caller contract; fonts valid under init contract.
    let text_w = unsafe { text_width(text, fonts().semibold, font_size) };
    let text_h = unsafe { text_height(fonts().semibold, font_size) };
    let w = pad_x * 2 + dot + gap + text_w;
    let mut h = uscale(EVERLIVE_OSD_TOAST_H, u);
    if h < text_h + pad_x {
        h = text_h + pad_x;
    }
    if w < 1 || h < 1 {
        return false;
    }

    let surf_w = w + surf_pad * 2;
    let surf_h = h + surf_pad * 2;
    // SAFETY: SDL call with plain values.
    let surface =
        unsafe { SDL_CreateRGBSurfaceWithFormat(0, surf_w, surf_h, 32, SDL_PIXELFORMAT_ARGB8888) };
    if surface.is_null() {
        return false;
    }
    // SAFETY: surface valid; NULL rect fills the whole surface.
    unsafe {
        SDL_FillRect(surface, null(), 0);
        draw_rounded_box(
            surface,
            surf_pad,
            surf_pad,
            w,
            h,
            radius,
            bg,
            255,
            1.0,
            border_color,
            255,
        );
        fill_circle_aa(
            surface,
            (surf_pad + pad_x) as f32 + dot as f32 * 0.5,
            surf_pad as f32 + h as f32 * 0.5,
            dot as f32 * 0.5,
            fg,
            255,
        );
        draw_text(
            surface,
            text,
            fonts().semibold,
            font_size,
            surf_pad + pad_x + dot + gap,
            surf_pad + (h - text_h) / 2,
            fg,
            255,
            null_mut(),
        );
    }

    // SAFETY: renderer/surface valid per caller contract.
    let built = unsafe { SDL_CreateTextureFromSurface(renderer, surface) };
    unsafe { SDL_FreeSurface(surface) };
    if built.is_null() {
        return false;
    }
    // SAFETY: built is a fresh texture.
    unsafe {
        SDL_SetTextureBlendMode(built, SDL_BLENDMODE_BLEND);
        SDL_SetTextureScaleMode(built, SDL_SCALE_MODE_LINEAR);
        if !(*texture).is_null() {
            SDL_DestroyTexture(*texture as *mut SDL_Texture);
        }
        *texture = built as *mut c_void;
        if !width.is_null() {
            *width = surf_w;
        }
        if !height.is_null() {
            *height = surf_h;
        }
        if !scale_out.is_null() {
            // C: (int)(s * 1000.0f + 0.5f) — f32 arithmetic, truncating cast.
            *scale_out = (s * 1000.0 + 0.5) as c_int;
        }
    }
    true
}

// ---------------------------------------------------------------------------
// Card / popup destruction + hit registration
// ---------------------------------------------------------------------------

/// C: `everlive_osd_destroy_card`.
///
/// # Safety
/// `card` must be null or a valid OsdCard whose texture fields are null or
/// textures created by this module.
pub unsafe fn everlive_osd_destroy_card(card: *mut OsdCard) {
    if card.is_null() {
        return;
    }
    // SAFETY: caller contract.
    let c = unsafe { &mut *card };
    // SAFETY: texture fields are SDL textures created by this module.
    unsafe {
        if !c.texture.is_null() {
            SDL_DestroyTexture(c.texture as *mut SDL_Texture);
        }
        if !c.tooltip.is_null() {
            SDL_DestroyTexture(c.tooltip as *mut SDL_Texture);
        }
        if !c.details.is_null() {
            SDL_DestroyTexture(c.details as *mut SDL_Texture);
        }
    }
    c.texture = null_mut();
    c.tooltip = null_mut();
    c.details = null_mut();
    c.width = 0;
    c.height = 0;
    c.tooltip_width = 0;
    c.tooltip_height = 0;
    c.tooltip_action = OsdAction::None;
    c.tooltip_scale = 0.0;
    c.tooltip_key[0] = 0;
    c.details_width = 0;
    c.details_height = 0;
    c.details_scale = 0.0;
    c.details_text[0] = 0;
    c.details_key[0] = 0;
    c.scale = 0.0;
    c.hit_count = 0;
    c.cache_key[0] = 0;
}

/// C: `everlive_osd_destroy_popup`.
///
/// # Safety
/// Same contract as [`everlive_osd_destroy_card`].
pub unsafe fn everlive_osd_destroy_popup(popup: *mut OsdPopup) {
    if popup.is_null() {
        return;
    }
    // SAFETY: caller contract.
    let p = unsafe { &mut *popup };
    if !p.texture.is_null() {
        // SAFETY: texture created by this module.
        unsafe { SDL_DestroyTexture(p.texture as *mut SDL_Texture) };
    }
    p.texture = null_mut();
    p.width = 0;
    p.height = 0;
    p.kind = OsdPopupKind::None;
    p.card_row_count = 0;
    // C: memset(popup->card_rows, 0, sizeof(popup->card_rows)) — aspect_rows
    // are NOT cleared.
    p.card_rows = [OsdRect::default(); EVERLIVE_OSD_MAX_CARDS];
}

/// C: `add_hit`.
///
/// # Safety
/// `card` must be a valid OsdCard.
unsafe fn add_hit(card: *mut OsdCard, rect: OsdRect, action: OsdAction) {
    // SAFETY: caller contract.
    let c = unsafe { &mut *card };
    if c.hit_count >= EVERLIVE_OSD_ACTION_COUNT as c_int {
        return;
    }
    let idx = c.hit_count as usize;
    c.hits[idx].rect = rect;
    c.hits[idx].action = action;
    c.hit_count += 1;
}

// ---------------------------------------------------------------------------
// Card (C: everlive_osd_build_card)
// ---------------------------------------------------------------------------

/// C: `DRAW_ICON_BUTTON` macro — draws an icon button at `x`, registers its
/// hitbox and advances `x`.
macro_rules! draw_icon_button_hit {
    ($x:ident, $right_gap:ident, $surface:expr, $control_y:expr, $control_h:expr,
     $radius_control:expr, $icon_size:expr, $snap:expr, $out:expr, $action:expr,
     $glyph:expr, $filled:expr, $fill:expr, $border:expr, $active:expr, $idle:expr) => {{
        let hot__ = snapshot_hover($snap, $action);
        let icon_color__ = if $filled {
            $active
        } else if hot__ {
            EVERLIVE_OSD_TITLE
        } else {
            $idle
        };
        // SAFETY: surface/out per enclosing fn contract.
        unsafe {
            draw_icon_button(
                $surface,
                $x,
                $control_y,
                $control_h,
                $radius_control,
                $glyph,
                $icon_size,
                $fill,
                $border,
                icon_color__,
                $filled,
                hot__,
            );
            add_hit(
                $out,
                OsdRect {
                    x: $x,
                    y: $control_y,
                    w: $control_h,
                    h: $control_h,
                },
                $action,
            );
        }
        $x += $control_h + $right_gap;
    }};
}

/// C: `everlive_osd_build_card`.
///
/// # Safety
/// `renderer` must be a valid SDL_Renderer; `snap` null or a valid
/// OsdSnapshot whose string/card pointers are valid (C contract); `out` a
/// valid OsdCard whose texture fields are null or textures created by this
/// module. Single-threaded OSD contract.
pub unsafe fn everlive_osd_build_card(
    renderer: *mut SDL_Renderer,
    snap: *const OsdSnapshot,
    scale: f32,
    viewport_w: c_int,
    viewport_h: c_int,
    out: *mut OsdCard,
) -> bool {
    if renderer.is_null() || out.is_null() || !fonts().available {
        return false;
    }
    if viewport_w <= 0 || viewport_h <= 0 {
        return false;
    }
    // SAFETY: caller contract (snap/out valid or null as documented).
    let snap_opt: Option<&OsdSnapshot> = unsafe { snap.as_ref() };
    let out = unsafe { &mut *out };

    let s = clamp_scale(scale);
    let u = EVERLIVE_OSD_HUB_SCALE * s;

    let title: *const c_char = match snap_opt {
        Some(sn) if !sn.title.is_null() => sn.title,
        _ => EMPTY_CSTR.as_ptr() as *const c_char,
    };
    let show_input = snap_opt.is_some_and(|sn| sn.show_input);

    let input_index: c_int = if show_input && snap_opt.is_some_and(|sn| sn.input_index == 1) {
        1
    } else {
        0
    };
    let mut aspect_index: c_int = snap_opt.map_or(0, |sn| sn.aspect_index);
    if !(0..=3).contains(&aspect_index) {
        aspect_index = 0;
    }
    let scale_integer = snap_opt.is_some_and(|sn| sn.scale_integer);
    let signal_live = snap_opt.is_some_and(|sn| sn.signal_live);
    // C: sequential if-clamps; i32::clamp is identical for integers.
    let vol_pct: c_int = snap_opt
        .map_or(100, |sn| sn.volume_pct)
        .clamp(0, EVERLIVE_OSD_VOLUME_MAX);
    let audio_muted = snap_opt.is_some_and(|sn| sn.muted || vol_pct <= 0);

    // snprintf(out->details_text, sizeof(out->details_text), "%s", ...)
    let details_src: *const c_char = match snap_opt {
        Some(sn) if !sn.details.is_null() => sn.details,
        _ => EMPTY_CSTR.as_ptr() as *const c_char,
    };
    // SAFETY: details_src is null-checked above / points to a C string.
    snprintf_copy(
        &mut out.details_text,
        unsafe { CStr::from_ptr(details_src) }.to_bytes(),
    );
    out.input_index = input_index;
    out.aspect_index = aspect_index;
    out.scale_integer = scale_integer;
    out.volume_track = OsdRect::default();

    let mut hover: c_int = snap_opt.map_or(0, |sn| sn.hover_action as i32);
    if hover == OsdAction::Info as i32 {
        hover = OsdAction::None as i32;
    }

    // snprintf(key, sizeof(key), "%s|%d|...|%d|%.3f|%dx%d", ...) — char[768].
    let mut key: Vec<u8> = Vec::new();
    // SAFETY: title is a valid C string (snapshot contract or EMPTY_CSTR).
    key.extend_from_slice(unsafe { CStr::from_ptr(title) }.to_bytes());
    let pip = snap_opt.is_some_and(|sn| sn.pip) as i32;
    let fullscreen = snap_opt.is_some_and(|sn| sn.fullscreen) as i32;
    let recording = snap_opt.is_some_and(|sn| sn.recording) as i32;
    let stats_active = snap_opt.is_some_and(|sn| sn.stats_active) as i32;
    let card_count = snap_opt.map_or(0, |sn| sn.card_count);
    let active_card_index = snap_opt.map_or(-1, |sn| sn.active_card_index);
    let rest = format!(
        "|{}|{}|{}|{}|{}|{}|{}|{}|{}|{}|{}|{}|{}|{}|{:.3}|{}x{}",
        input_index,
        aspect_index,
        scale_integer as i32,
        signal_live as i32,
        show_input as i32,
        pip,
        audio_muted as i32,
        vol_pct,
        fullscreen,
        recording,
        stats_active,
        card_count,
        active_card_index,
        hover,
        s as f64,
        viewport_w,
        viewport_h
    );
    key.extend_from_slice(rest.as_bytes());
    key.truncate(767); // snprintf into char key[768]

    if !out.texture.is_null()
        && out.scale == s
        && out.viewport_w == viewport_w
        && out.viewport_h == viewport_h
        && c_str_eq(&out.cache_key, &key)
    {
        return true;
    }

    out.hit_count = 0;

    let mut title_size = uscale(EVERLIVE_OSD_TITLE_SIZE, u);
    let mut label_size = uscale(EVERLIVE_OSD_LABEL_SIZE, u);
    let mut icon_size = uscale(EVERLIVE_OSD_ICON_SIZE, u);
    let mut chevron_size = uscale(EVERLIVE_OSD_CHEVRON_SIZE, u);
    let mut pad_x = uscale(EVERLIVE_OSD_BAR_PAD_X, u);
    let mut pad_y = uscale(EVERLIVE_OSD_BAR_PAD_Y, u);
    let mut gap = uscale(EVERLIVE_OSD_GAP, u);
    let mut left_gap = uscale(8.0, u);
    let mut div_pad = uscale(10.0, u);
    let mut right_gap = uscale(6.0, u);
    let mut control_h = uscale(EVERLIVE_OSD_CONTROL_H, u);
    let mut control_pad = uscale(EVERLIVE_OSD_CONTROL_PAD_X, u);
    let mut control_gap = uscale(EVERLIVE_OSD_CONTROL_GAP, u);
    let mut radius_card = uscale(EVERLIVE_OSD_RADIUS_CARD, u);
    let mut radius_control = uscale(EVERLIVE_OSD_RADIUS_CONTROL, u);
    let title_tracking = uscale(EVERLIVE_OSD_TITLE_TRACKING, u);
    let mut dot_size = uscale(EVERLIVE_OSD_DOT_SIZE, u);
    let mut divider_w = uscale(EVERLIVE_OSD_DIVIDER_W, u);
    if title_size < 12 {
        title_size = 12;
    }
    if label_size < 11 {
        label_size = 11;
    }
    if icon_size < 12 {
        icon_size = 12;
    }
    if chevron_size < 9 {
        chevron_size = 9;
    }
    if pad_x < 10 {
        pad_x = 10;
    }
    if pad_y < 8 {
        pad_y = 8;
    }
    if gap < 6 {
        gap = 6;
    }
    if left_gap < 6 {
        left_gap = 6;
    }
    if div_pad < 8 {
        div_pad = 8;
    }
    if right_gap < 5 {
        right_gap = 5;
    }
    if control_h < 26 {
        control_h = 26;
    }
    if control_pad < 8 {
        control_pad = 8;
    }
    if control_gap < 5 {
        control_gap = 5;
    }
    if radius_card < 6 {
        radius_card = 6;
    }
    if radius_control < 4 {
        radius_control = 4;
    }
    if dot_size < 5 {
        dot_size = 5;
    }
    if divider_w < 1 {
        divider_w = 1;
    }

    // SAFETY: fonts valid under the init contract.
    let title_h = unsafe { text_height(fonts().extrabold, title_size) };
    let title_w =
        unsafe { text_width_tracked(title, fonts().extrabold, title_size, title_tracking) };
    let mut seg_pad = uscale(3.0, u);
    if seg_pad < 2 {
        seg_pad = 2;
    }
    let mut seg_gap = uscale(4.0, u);
    if seg_gap < 3 {
        seg_gap = 3;
    }
    let radius_seg = {
        let mut min_seg_r = uscale(4.0, u);
        if min_seg_r < 3 {
            min_seg_r = 3;
        }
        let mut rs = radius_control - seg_pad;
        if rs < min_seg_r {
            rs = min_seg_r;
        }
        rs
    };

    let mut input_seg_w = 0;
    let mut input_group_w = 0;
    if show_input {
        let w1 = unsafe { text_width(cstr!("HDMI 1"), fonts().semibold, label_size) };
        let w2 = unsafe { text_width(cstr!("HDMI 2"), fonts().semibold, label_size) };
        let label_w = if w1 > w2 { w1 } else { w2 };
        input_seg_w = control_pad * 2 + label_w;
        input_group_w = seg_pad * 2 + input_seg_w * 2 + seg_gap;
    }
    let aspect_w = {
        let icon_w = unsafe { glyph_width(EVERLIVE_OSD_ICON_EXPAND, icon_size) };
        let label_w = unsafe { text_width(cstr!("Stretch"), fonts().semibold, label_size) };
        control_pad * 2 + icon_w + control_gap + label_w + control_gap + chevron_size
    };
    let scale_w = {
        let icon_w = unsafe { glyph_width(EVERLIVE_OSD_ICON_TABLE_CELLS, icon_size) };
        let label_w = unsafe { text_width(cstr!("Bilinear"), fonts().semibold, label_size) };
        control_pad * 2 + icon_w + control_gap + label_w
    };
    let mut vol_mute_btn = control_h - seg_pad * 2;
    if vol_mute_btn < 20 {
        vol_mute_btn = 20;
    }
    let mut vol_track_w = uscale(58.0, u);
    if vol_track_w < 44 {
        vol_track_w = 44;
    }
    let mut vol_gap = uscale(6.0, u);
    if vol_gap < 5 {
        vol_gap = 5;
    }
    let mut vol_pad_r = uscale(10.0, u);
    if vol_pad_r < 8 {
        vol_pad_r = 8;
    }
    let mut vol_label_size = uscale(12.0, u);
    if vol_label_size < 10 {
        vol_label_size = 10;
    }
    let vol_label_w = {
        let w_pct = unsafe { text_width(cstr!("100%"), fonts().mono, vol_label_size) };
        let w_mute = unsafe { text_width(cstr!("Mute"), fonts().mono, vol_label_size) };
        if w_pct > w_mute {
            w_pct
        } else {
            w_mute
        }
    };
    let vol_pill_w =
        seg_pad + vol_mute_btn + vol_gap + vol_track_w + vol_gap + vol_label_w + vol_pad_r;

    let icon_count = 4 + if show_input { 1 } else { 0 };
    let icons_w = icon_count * control_h + icon_count * right_gap + vol_pill_w;

    let info_w = control_pad + dot_size + gap + title_w + control_gap + chevron_size + control_pad;
    let content_w = info_w
        + left_gap
        + if show_input {
            input_group_w + left_gap
        } else {
            0
        }
        + aspect_w
        + left_gap
        + scale_w
        + div_pad
        + divider_w
        + div_pad
        + icons_w;
    let mut width = pad_x * 2 + content_w;
    let mut max_width = viewport_w - uscale(10.0, u) * 2;
    if max_width < 1 {
        max_width = viewport_w;
    }
    if width > max_width {
        width = max_width;
    }
    if width < 1 {
        return false;
    }
    let mut height = pad_y * 2 + control_h;

    let surf_pad = 1;
    let surf_w = width + surf_pad * 2;
    let surf_h = height + surf_pad * 2;
    // SAFETY: SDL call with plain values.
    let surface =
        unsafe { SDL_CreateRGBSurfaceWithFormat(0, surf_w, surf_h, 32, SDL_PIXELFORMAT_ARGB8888) };
    if surface.is_null() {
        return false;
    }
    // SAFETY: surface valid; NULL rect fills the whole surface.
    unsafe { SDL_FillRect(surface, null(), 0) };
    let divider_color = unsafe { surface_color(surface, EVERLIVE_OSD_DIVIDER, 255) };

    // SAFETY: surface valid; all draw helpers follow the surface contract.
    unsafe {
        draw_rounded_box(
            surface,
            surf_pad,
            surf_pad,
            width,
            height,
            radius_card,
            EVERLIVE_OSD_CARD_BG,
            EVERLIVE_OSD_CARD_ALPHA as u8,
            1.0,
            EVERLIVE_OSD_CARD_BORDER,
            255,
        );
    }

    let control_y = surf_pad + (height - control_h) / 2;
    {
        let hot = snapshot_hover(snap_opt, OsdAction::Card);
        let card_x = surf_pad + pad_x;
        let dot_x = card_x + control_pad;
        let cx = dot_x as f32 + dot_size as f32 * 0.5;
        let cy = control_y as f32 + control_h as f32 * 0.5;
        let dot_color = if signal_live {
            EVERLIVE_OSD_LIVE
        } else {
            EVERLIVE_OSD_LIVE_OFF
        };

        // SAFETY: surface valid.
        unsafe {
            draw_chip(
                surface,
                card_x,
                control_y,
                info_w,
                control_h,
                radius_control,
                if hot {
                    EVERLIVE_OSD_HOVER_BG
                } else {
                    EVERLIVE_OSD_CHIP_BG
                },
                if hot {
                    EVERLIVE_OSD_BLUE_BORDER
                } else {
                    EVERLIVE_OSD_GROUP_BORDER
                },
            );
        }
        let title_x = dot_x + dot_size + gap;
        let title_y = control_y + (control_h - title_h) / 2;
        // SAFETY: surface valid.
        unsafe {
            fill_circle_aa(surface, cx, cy, dot_size as f32 * 0.5, dot_color, 255);
            draw_text_tracked(
                surface,
                title,
                fonts().extrabold,
                title_size,
                title_x,
                title_y,
                EVERLIVE_OSD_TITLE,
                255,
                title_tracking,
                null_mut(),
            );
            draw_glyph(
                surface,
                EVERLIVE_OSD_ICON_CHEVRON,
                chevron_size,
                card_x + info_w - control_pad - chevron_size,
                control_y + (control_h - chevron_size) / 2,
                if hot {
                    EVERLIVE_OSD_TITLE
                } else {
                    EVERLIVE_OSD_TEXT_MUTED
                },
                255,
            );
            add_hit(
                out,
                OsdRect {
                    x: card_x,
                    y: control_y,
                    w: info_w,
                    h: control_h,
                },
                OsdAction::Card,
            );
        }
    }

    let mut x = surf_pad + pad_x + info_w + left_gap;
    width = surf_w;
    height = surf_h;

    if show_input {
        let group_hot = snapshot_hover(snap_opt, OsdAction::Input1)
            || snapshot_hover(snap_opt, OsdAction::Input2);
        // SAFETY: surface valid.
        unsafe {
            draw_chip(
                surface,
                x,
                control_y,
                input_group_w,
                control_h,
                radius_control,
                EVERLIVE_OSD_SEGMENT_BG,
                if group_hot {
                    EVERLIVE_OSD_HOVER_BORDER
                } else {
                    EVERLIVE_OSD_CARD_BORDER
                },
            );
        }
        for i in 0..2i32 {
            let active = i == input_index;
            let hot = snapshot_hover(
                snap_opt,
                if i == 0 {
                    OsdAction::Input1
                } else {
                    OsdAction::Input2
                },
            );
            let color = if active {
                EVERLIVE_OSD_ON_ACCENT
            } else if hot {
                EVERLIVE_OSD_TITLE
            } else {
                EVERLIVE_OSD_TEXT_MUTED
            };
            let label: *const c_char = if i == 0 {
                cstr!("HDMI 1")
            } else {
                cstr!("HDMI 2")
            };
            let label_w = unsafe { text_width(label, fonts().semibold, label_size) };
            let seg_x = x + seg_pad + i * (input_seg_w + seg_gap);
            let seg_y = control_y + seg_pad;
            let seg_h = control_h - seg_pad * 2;

            // SAFETY: surface valid.
            unsafe {
                if active {
                    draw_rounded_box(
                        surface,
                        seg_x,
                        seg_y,
                        input_seg_w,
                        seg_h,
                        radius_seg,
                        EVERLIVE_OSD_BLUE,
                        255,
                        0.0,
                        0,
                        0,
                    );
                } else if hot {
                    draw_rounded_box(
                        surface,
                        seg_x,
                        seg_y,
                        input_seg_w,
                        seg_h,
                        radius_seg,
                        EVERLIVE_OSD_HOVER_BG,
                        255,
                        0.0,
                        0,
                        0,
                    );
                }
            }
            let text_y = seg_y + (seg_h - unsafe { text_height(fonts().semibold, label_size) }) / 2;
            let text_x = seg_x + (input_seg_w - label_w) / 2;
            // SAFETY: surface valid; label is a static C string.
            unsafe {
                draw_text(
                    surface,
                    label,
                    fonts().semibold,
                    label_size,
                    text_x,
                    text_y,
                    color,
                    255,
                    null_mut(),
                );
                add_hit(
                    out,
                    OsdRect {
                        x: seg_x,
                        y: control_y,
                        w: input_seg_w,
                        h: control_h,
                    },
                    if i == 0 {
                        OsdAction::Input1
                    } else {
                        OsdAction::Input2
                    },
                );
            }
        }
        x += input_group_w + left_gap;
    }

    {
        let names: [&[u8]; 4] = [b"Auto\0", b"16:9\0", b"4:3\0", b"Stretch\0"];
        let hot = snapshot_hover(snap_opt, OsdAction::Aspect);
        let icon_w = unsafe { glyph_width(EVERLIVE_OSD_ICON_EXPAND, icon_size) };

        // SAFETY: surface valid.
        unsafe {
            if hot {
                draw_chip(
                    surface,
                    x,
                    control_y,
                    aspect_w,
                    control_h,
                    radius_control,
                    EVERLIVE_OSD_HOVER_BG,
                    EVERLIVE_OSD_BLUE_BORDER,
                );
            } else {
                draw_chip(
                    surface,
                    x,
                    control_y,
                    aspect_w,
                    control_h,
                    radius_control,
                    EVERLIVE_OSD_CHIP_BG,
                    EVERLIVE_OSD_INPUT_BORDER,
                );
            }
            draw_glyph(
                surface,
                EVERLIVE_OSD_ICON_EXPAND,
                icon_size,
                x + control_pad,
                control_y + (control_h - icon_size) / 2,
                EVERLIVE_OSD_TEXT_MUTED,
                255,
            );
        }
        let icon_x = x + control_pad;
        let text_x = icon_x + icon_w + control_gap;
        let text_y =
            control_y + (control_h - unsafe { text_height(fonts().semibold, label_size) }) / 2;
        // SAFETY: surface valid; aspect_index clamped to 0..=3 above.
        unsafe {
            draw_text(
                surface,
                names[aspect_index as usize].as_ptr() as *const c_char,
                fonts().semibold,
                label_size,
                text_x,
                text_y,
                EVERLIVE_OSD_TITLE,
                255,
                null_mut(),
            );
            draw_glyph(
                surface,
                EVERLIVE_OSD_ICON_CHEVRON,
                chevron_size,
                x + aspect_w - control_pad - chevron_size,
                control_y + (control_h - chevron_size) / 2,
                EVERLIVE_OSD_TEXT_MUTED,
                255,
            );
            add_hit(
                out,
                OsdRect {
                    x,
                    y: control_y,
                    w: aspect_w,
                    h: control_h,
                },
                OsdAction::Aspect,
            );
        }
        x += aspect_w + left_gap;
    }

    {
        let hot = snapshot_hover(snap_opt, OsdAction::Scale);
        let icon_w = unsafe { glyph_width(EVERLIVE_OSD_ICON_TABLE_CELLS, icon_size) };

        // SAFETY: surface valid.
        unsafe {
            if hot {
                draw_chip(
                    surface,
                    x,
                    control_y,
                    scale_w,
                    control_h,
                    radius_control,
                    EVERLIVE_OSD_HOVER_BG,
                    EVERLIVE_OSD_HOVER_BORDER,
                );
            } else {
                draw_chip(
                    surface,
                    x,
                    control_y,
                    scale_w,
                    control_h,
                    radius_control,
                    EVERLIVE_OSD_CHIP_BG,
                    EVERLIVE_OSD_GROUP_BORDER,
                );
            }
            draw_glyph(
                surface,
                EVERLIVE_OSD_ICON_TABLE_CELLS,
                icon_size,
                x + control_pad,
                control_y + (control_h - icon_size) / 2,
                EVERLIVE_OSD_TEXT_MUTED,
                255,
            );
        }
        let icon_x = x + control_pad;
        let text_x = icon_x + icon_w + control_gap;
        let text_y =
            control_y + (control_h - unsafe { text_height(fonts().semibold, label_size) }) / 2;
        let label: *const c_char = if scale_integer {
            cstr!("Integer")
        } else {
            cstr!("Bilinear")
        };
        // SAFETY: surface valid.
        unsafe {
            draw_text(
                surface,
                label,
                fonts().semibold,
                label_size,
                text_x,
                text_y,
                EVERLIVE_OSD_TITLE,
                255,
                null_mut(),
            );
            add_hit(
                out,
                OsdRect {
                    x,
                    y: control_y,
                    w: scale_w,
                    h: control_h,
                },
                OsdAction::Scale,
            );
        }
        x += scale_w + div_pad;
    }

    {
        let divider = SDL_Rect {
            x,
            y: control_y + uscale(6.0, u),
            w: divider_w,
            h: control_h - uscale(12.0, u),
        };
        // SAFETY: surface valid; divider rect within surface bounds.
        unsafe { SDL_FillRect(surface, &divider, divider_color) };
    }
    x += divider_w + div_pad;

    {
        let rec_active = snap_opt.is_some_and(|sn| sn.recording);
        let rec_hot = snapshot_hover(snap_opt, OsdAction::Record);

        // SAFETY: surface valid.
        unsafe {
            if rec_active {
                draw_icon_button(
                    surface,
                    x,
                    control_y,
                    control_h,
                    radius_control,
                    EVERLIVE_OSD_ICON_STOP,
                    icon_size,
                    EVERLIVE_OSD_DANGER,
                    EVERLIVE_OSD_DANGER_BORDER,
                    EVERLIVE_OSD_ON_ACCENT,
                    true,
                    rec_hot,
                );
            } else {
                let mut rec_dot_r = (icon_size * 7) / 20;
                if rec_dot_r < 5 {
                    rec_dot_r = 5;
                }
                draw_chip(
                    surface,
                    x,
                    control_y,
                    control_h,
                    control_h,
                    radius_control,
                    if rec_hot {
                        EVERLIVE_OSD_DANGER_BORDER
                    } else {
                        EVERLIVE_OSD_DANGER_BG
                    },
                    EVERLIVE_OSD_DANGER_BORDER,
                );
                fill_circle_aa(
                    surface,
                    x as f32 + control_h as f32 * 0.5,
                    control_y as f32 + control_h as f32 * 0.5,
                    rec_dot_r as f32,
                    EVERLIVE_OSD_DANGER,
                    255,
                );
            }
            add_hit(
                out,
                OsdRect {
                    x,
                    y: control_y,
                    w: control_h,
                    h: control_h,
                },
                OsdAction::Record,
            );
        }
        x += control_h + right_gap;
    }
    if show_input {
        draw_icon_button_hit!(
            x,
            right_gap,
            surface,
            control_y,
            control_h,
            radius_control,
            icon_size,
            snap_opt,
            out,
            OsdAction::Pip,
            EVERLIVE_OSD_ICON_PIP,
            snap_opt.is_some_and(|sn| sn.pip),
            EVERLIVE_OSD_BLUE,
            EVERLIVE_OSD_BLUE_BORDER,
            EVERLIVE_OSD_BLUE_TEXT,
            EVERLIVE_OSD_TEXT_MUTED
        );
    }
    {
        let mute_hot = snapshot_hover(snap_opt, OsdAction::Mute);
        let vol_hot = snapshot_hover(snap_opt, OsdAction::Volume);
        let mute_x = x + seg_pad;
        let mute_y = control_y + seg_pad;
        let mut vol_icon_size = (icon_size * 85) / 100;
        let track_x = mute_x + vol_mute_btn + vol_gap;
        let mut track_h = uscale(EVERLIVE_OSD_TRACK_H, u);
        // C quirk preserved: track_y is computed from the PRE-clamp track_h
        // (the `if (track_h < 3)` clamp runs after this initializer).
        let track_y = control_y + (control_h - track_h) / 2;
        let mut knob_r = uscale(5.0, u);
        let hit_pad = vol_gap / 2;

        if vol_icon_size < 11 {
            vol_icon_size = 11;
        }
        if track_h < 3 {
            track_h = 3;
        }
        if knob_r < 4 {
            knob_r = 4;
        }
        let mut usable_w = vol_track_w - knob_r * 2;
        if usable_w < 1 {
            usable_w = 1;
        }

        // SAFETY: surface valid.
        unsafe {
            draw_chip(
                surface,
                x,
                control_y,
                vol_pill_w,
                control_h,
                radius_control,
                EVERLIVE_OSD_SEGMENT_BG,
                if mute_hot || vol_hot {
                    EVERLIVE_OSD_HOVER_BORDER
                } else {
                    EVERLIVE_OSD_CARD_BORDER
                },
            );

            draw_icon_button(
                surface,
                mute_x,
                mute_y,
                vol_mute_btn,
                radius_seg,
                if audio_muted {
                    EVERLIVE_OSD_ICON_MUTE
                } else {
                    EVERLIVE_OSD_ICON_VOLUME
                },
                vol_icon_size,
                EVERLIVE_OSD_DANGER_BG,
                EVERLIVE_OSD_DANGER_BORDER,
                if audio_muted {
                    EVERLIVE_OSD_DANGER
                } else if mute_hot {
                    EVERLIVE_OSD_TITLE
                } else {
                    EVERLIVE_OSD_TEXT_MUTED
                },
                audio_muted,
                mute_hot,
            );
            add_hit(
                out,
                OsdRect {
                    x,
                    y: control_y,
                    w: seg_pad + vol_mute_btn + hit_pad,
                    h: control_h,
                },
                OsdAction::Mute,
            );
        }

        let knob_cx = track_x
            + knob_r
            + if audio_muted {
                0
            } else {
                (usable_w * vol_pct + EVERLIVE_OSD_VOLUME_MAX / 2) / EVERLIVE_OSD_VOLUME_MAX
            };
        let fill_w = if audio_muted { 0 } else { knob_cx - track_x };
        // SAFETY: surface valid.
        unsafe {
            draw_rounded_box(
                surface,
                track_x,
                track_y,
                vol_track_w,
                track_h,
                track_h / 2,
                EVERLIVE_OSD_TRACK,
                255,
                0.0,
                0,
                0,
            );
            if fill_w > 0 {
                draw_rounded_box(
                    surface,
                    track_x,
                    track_y,
                    fill_w,
                    track_h,
                    track_h / 2,
                    EVERLIVE_OSD_BLUE,
                    255,
                    0.0,
                    0,
                    0,
                );
            }
            fill_circle_aa(
                surface,
                knob_cx as f32,
                track_y as f32 + track_h as f32 * 0.5,
                knob_r as f32,
                EVERLIVE_OSD_KNOB,
                255,
            );
        }
        out.volume_track = OsdRect {
            x: track_x + knob_r,
            y: control_y,
            w: usable_w,
            h: control_h,
        };
        // SAFETY: out valid.
        unsafe {
            add_hit(
                out,
                OsdRect {
                    x: track_x - hit_pad,
                    y: control_y,
                    w: vol_track_w + hit_pad * 2,
                    h: control_h,
                },
                OsdAction::Volume,
            );
        }

        let mut vol_text = [0u8; 16];
        if audio_muted {
            snprintf_copy(&mut vol_text, b"Mute");
        } else {
            // C: snprintf(vol_text, sizeof(vol_text), "%d%%", vol_pct)
            snprintf_copy(&mut vol_text, format!("{}%", vol_pct).as_bytes());
        }
        let vol_tw = unsafe {
            text_width(
                vol_text.as_ptr() as *const c_char,
                fonts().mono,
                vol_label_size,
            )
        };
        // SAFETY: surface valid; vol_text NUL-terminated.
        unsafe {
            draw_text(
                surface,
                vol_text.as_ptr() as *const c_char,
                fonts().mono,
                vol_label_size,
                x + vol_pill_w - vol_pad_r - vol_tw,
                control_y + (control_h - text_height(fonts().mono, vol_label_size)) / 2,
                if audio_muted {
                    EVERLIVE_OSD_DANGER
                } else {
                    EVERLIVE_OSD_TITLE
                },
                255,
                null_mut(),
            );
        }
        x += vol_pill_w + right_gap;
    }
    draw_icon_button_hit!(
        x,
        right_gap,
        surface,
        control_y,
        control_h,
        radius_control,
        icon_size,
        snap_opt,
        out,
        OsdAction::Fullscreen,
        if snap_opt.is_some_and(|sn| sn.fullscreen) {
            EVERLIVE_OSD_ICON_MINIMIZE
        } else {
            EVERLIVE_OSD_ICON_MAXIMIZE
        },
        false,
        0,
        0,
        EVERLIVE_OSD_TITLE,
        EVERLIVE_OSD_TEXT_MUTED
    );
    draw_icon_button_hit!(
        x,
        right_gap,
        surface,
        control_y,
        control_h,
        radius_control,
        icon_size,
        snap_opt,
        out,
        OsdAction::Stats,
        EVERLIVE_OSD_ICON_CHART,
        snap_opt.is_some_and(|sn| sn.stats_active),
        EVERLIVE_OSD_BLUE,
        EVERLIVE_OSD_BLUE_BORDER,
        EVERLIVE_OSD_BLUE_TEXT,
        EVERLIVE_OSD_TEXT_MUTED
    );
    draw_icon_button_hit!(
        x,
        right_gap,
        surface,
        control_y,
        control_h,
        radius_control,
        icon_size,
        snap_opt,
        out,
        OsdAction::Hide,
        EVERLIVE_OSD_ICON_HIDE,
        false,
        0,
        0,
        EVERLIVE_OSD_TEXT_MUTED,
        EVERLIVE_OSD_TEXT_MUTED
    );
    // C advances x past the last button as well; the value is unused after.
    let _ = x;

    // SAFETY: renderer/surface valid per caller contract.
    let texture = unsafe { SDL_CreateTextureFromSurface(renderer, surface) };
    unsafe { SDL_FreeSurface(surface) };
    if texture.is_null() {
        return false;
    }
    // SAFETY: texture fresh; out.texture is an old texture of ours or null.
    unsafe {
        SDL_SetTextureBlendMode(texture, SDL_BLENDMODE_BLEND);
        SDL_SetTextureScaleMode(texture, SDL_SCALE_MODE_LINEAR);
        if !out.texture.is_null() {
            SDL_DestroyTexture(out.texture as *mut SDL_Texture);
        }
    }
    out.texture = texture as *mut c_void;
    out.width = width;
    out.height = height;
    out.scale = s;
    out.viewport_w = viewport_w;
    out.viewport_h = viewport_h;
    out.generation = out.generation.wrapping_add(1);
    snprintf_copy(&mut out.cache_key, &key);
    if std::env::var_os("EVERLIVE_OSD_DEBUG").is_some() {
        // C quirk preserved: the format string literally contains "\\n"
        // (prints a backslash + 'n', no newline).
        eprint!(
            "[OSD] bar gen={} scale={:.2} viewport={}x{} size={}x{} hits={}\\n",
            out.generation, s, viewport_w, viewport_h, width, height, out.hit_count
        );
    }
    true
}

// ---------------------------------------------------------------------------
// Stats (C: everlive_osd_destroy_stats / build_stats / render_stats)
// ---------------------------------------------------------------------------

/// C: `everlive_osd_destroy_stats`.
///
/// # Safety
/// `stats` must be null or a valid OsdStats whose texture is null or created
/// by this module.
pub unsafe fn everlive_osd_destroy_stats(stats: *mut OsdStats) {
    if stats.is_null() {
        return;
    }
    // SAFETY: caller contract.
    let st = unsafe { &mut *stats };
    if !st.texture.is_null() {
        // SAFETY: texture created by this module.
        unsafe { SDL_DestroyTexture(st.texture as *mut SDL_Texture) };
        st.texture = null_mut();
    }
    st.width = 0;
    st.height = 0;
    st.scale = 0.0;
    st.viewport_w = 0;
    st.viewport_h = 0;
    st.cache_key[0] = 0;
    st.hit_count = 0;
    st.hover_action = OsdAction::None;
}

/// C: `everlive_osd_build_stats`.
///
/// # Safety
/// `renderer` valid; `title`/`row1`/`row2` NUL-terminated or null; `out` a
/// valid OsdStats (texture null or created here). Single-thread contract.
pub unsafe fn everlive_osd_build_stats(
    renderer: *mut SDL_Renderer,
    title: *const c_char,
    signal_live: bool,
    row1: *const c_char,
    row2: *const c_char,
    max_width: c_int,
    hover_action: OsdAction,
    scale: f32,
    viewport_w: c_int,
    viewport_h: c_int,
    out: *mut OsdStats,
) -> bool {
    if renderer.is_null() || out.is_null() || !fonts().available {
        return false;
    }
    if viewport_w <= 0 || viewport_h <= 0 {
        return false;
    }
    let mut max_width = max_width;
    if max_width <= 0 {
        max_width = viewport_w / 2;
    }
    // SAFETY: caller contract.
    let out = unsafe { &mut *out };

    let s = clamp_scale(scale);
    let u = EVERLIVE_OSD_HUB_SCALE * s;
    let mut pad_x = uscale(16.0, u);
    let mut pad_y = uscale(14.0, u);
    let mut button = uscale(30.0, u);
    let mut icon_size = uscale(16.0, u);
    let mut dot_size = uscale(EVERLIVE_OSD_DOT_SIZE, u);
    let mut dot_gap = uscale(8.0, u);
    let mut radius = uscale(12.0, u);
    let mut button_radius = uscale(8.0, u);
    let mut title_size = uscale(14.0, u);
    let mut row1_size = uscale(13.5, u);
    let mut row2_size = uscale(12.0, u);
    let mut text_gap = uscale(5.0, u);
    let mut header_gap = uscale(9.0, u);
    let mut close_gap = uscale(8.0, u);

    if pad_x < 10 {
        pad_x = 10;
    }
    if pad_y < 8 {
        pad_y = 8;
    }
    if button < 22 {
        button = 22;
    }
    if icon_size < 11 {
        icon_size = 11;
    }
    if dot_size < 5 {
        dot_size = 5;
    }
    if dot_gap < 5 {
        dot_gap = 5;
    }
    if radius < 6 {
        radius = 6;
    }
    if button_radius < 4 {
        button_radius = 4;
    }
    if title_size < 11 {
        title_size = 11;
    }
    if row1_size < 11 {
        row1_size = 11;
    }
    if row2_size < 10 {
        row2_size = 10;
    }
    if text_gap < 3 {
        text_gap = 3;
    }
    if header_gap < 5 {
        header_gap = 5;
    }
    if close_gap < 4 {
        close_gap = 4;
    }

    // C: title ? title : "EverLive" — NULL check only (empty stays empty).
    let title_eff: *const c_char = if title.is_null() {
        cstr!("EverLive")
    } else {
        title
    };
    let row1_eff: *const c_char = if row1.is_null() {
        EMPTY_CSTR.as_ptr() as *const c_char
    } else {
        row1
    };
    let row2_eff: *const c_char = if row2.is_null() {
        EMPTY_CSTR.as_ptr() as *const c_char
    } else {
        row2
    };

    // SAFETY: fonts valid; strings per caller contract.
    let title_w = unsafe { text_width(title_eff, fonts().semibold, title_size) };
    let row1_w = unsafe { text_width(row1_eff, fonts().semibold, row1_size) };
    let row2_w = unsafe { text_width(row2_eff, fonts().mono, row2_size) };
    let mut content_w = dot_size + dot_gap + title_w + button + close_gap;
    if row1_w > content_w {
        content_w = row1_w;
    }
    if row2_w > content_w {
        content_w = row2_w;
    }
    content_w += pad_x * 2;
    // Keep a stable minimum panel width while streaming so digit/FPS jitter
    // never makes the stats pill visibly grow and shrink every update.
    let min_panel_w = ((400.0_f32 * scale) as c_int).max(260);
    if signal_live && content_w < min_panel_w {
        content_w = min_panel_w;
    }
    let mut panel_w = if content_w < max_width {
        content_w
    } else {
        max_width
    };
    if panel_w < 1 {
        return false;
    }
    let mut text_max_w = panel_w - pad_x * 2;
    if text_max_w < 60 {
        text_max_w = 60;
    }
    let mut title_max_w = text_max_w - dot_size - dot_gap - button - close_gap;
    if title_max_w < 40 {
        title_max_w = 40;
    }

    let mut title_text = [0u8; 192];
    let mut text1 = [0u8; 512];
    let mut text2 = [0u8; 512];
    // SAFETY: strings per caller contract; buffers are fixed C arrays.
    unsafe {
        elide_text(
            title_eff,
            fonts().semibold,
            title_size,
            title_max_w,
            &mut title_text,
        );
        elide_text(
            row1_eff,
            fonts().semibold,
            row1_size,
            text_max_w,
            &mut text1,
        );
        elide_text(row2_eff, fonts().mono, row2_size, text_max_w, &mut text2);
    }

    let mut hash = 2166136261u32;
    hash = stats_hash_text(hash, c_bytes(&title_text));
    hash = stats_hash_text(hash, c_bytes(&text1));
    hash = stats_hash_text(hash, c_bytes(&text2));

    // snprintf(key, sizeof(key), "%08x|%d|%d|%d|%.3f|%dx%d", ...) — char[768].
    let mut key = format!(
        "{:08x}|{}|{}|{}|{:.3}|{}x{}",
        hash, signal_live as i32, max_width, hover_action as i32, s as f64, viewport_w, viewport_h
    )
    .into_bytes();
    key.truncate(767);

    if !out.texture.is_null()
        && out.scale == s
        && out.viewport_w == viewport_w
        && out.viewport_h == viewport_h
        && c_str_eq(&out.cache_key, &key)
    {
        out.hover_action = hover_action;
        return true;
    }

    // SAFETY: fonts valid under the init contract.
    let title_h = unsafe { text_height(fonts().semibold, title_size) };
    let row1_h = unsafe { text_height(fonts().semibold, row1_size) };
    let row2_h = unsafe { text_height(fonts().mono, row2_size) };
    let header_h = if button > title_h { button } else { title_h };
    let text_h = row1_h + text_gap + row2_h;
    let mut panel_h = pad_y * 2 + header_h + header_gap + text_h;
    if panel_h < 1 {
        return false;
    }

    let surf_pad = 1;
    let surf_w = panel_w + surf_pad * 2;
    let surf_h = panel_h + surf_pad * 2;
    // SAFETY: SDL call with plain values.
    let surface =
        unsafe { SDL_CreateRGBSurfaceWithFormat(0, surf_w, surf_h, 32, SDL_PIXELFORMAT_ARGB8888) };
    if surface.is_null() {
        return false;
    }
    // SAFETY: surface valid.
    unsafe {
        SDL_FillRect(surface, null(), 0);
        draw_rounded_box(
            surface,
            surf_pad,
            surf_pad,
            panel_w,
            panel_h,
            radius,
            EVERLIVE_OSD_CARD_BG,
            EVERLIVE_OSD_CARD_ALPHA as u8,
            1.0,
            EVERLIVE_OSD_CARD_BORDER,
            255,
        );

        draw_icon_button(
            surface,
            surf_pad + panel_w - pad_x - button,
            surf_pad + pad_y + (header_h - button) / 2,
            button,
            button_radius,
            EVERLIVE_OSD_ICON_XMARK,
            icon_size,
            0,
            0,
            if hover_action == OsdAction::StatsClose {
                EVERLIVE_OSD_TITLE
            } else {
                EVERLIVE_OSD_TEXT_MUTED
            },
            false,
            hover_action == OsdAction::StatsClose,
        );
    }
    out.hits[0].rect = OsdRect {
        x: surf_pad + panel_w - pad_x - button,
        y: surf_pad + pad_y + (header_h - button) / 2,
        w: button,
        h: button,
    };
    out.hits[0].action = OsdAction::StatsClose;
    out.hit_count = 1;

    let text_x = surf_pad + pad_x;
    {
        let dot_color = if signal_live {
            EVERLIVE_OSD_LIVE
        } else {
            EVERLIVE_OSD_LIVE_OFF
        };
        // SAFETY: surface valid. C: (float)(surf_pad + pad_y) — int add first.
        unsafe {
            fill_circle_aa(
                surface,
                text_x as f32 + dot_size as f32 * 0.5,
                (surf_pad + pad_y) as f32 + header_h as f32 * 0.5,
                dot_size as f32 * 0.5,
                dot_color,
                255,
            );
            draw_text(
                surface,
                title_text.as_ptr() as *const c_char,
                fonts().semibold,
                title_size,
                text_x + dot_size + dot_gap,
                surf_pad + pad_y + (header_h - title_h) / 2,
                EVERLIVE_OSD_TITLE,
                255,
                null_mut(),
            );
        }
    }
    let mut text_y = surf_pad + pad_y + header_h + header_gap;
    // SAFETY: surface valid; text buffers NUL-terminated by elide_text.
    unsafe {
        draw_text(
            surface,
            text1.as_ptr() as *const c_char,
            fonts().semibold,
            row1_size,
            text_x,
            text_y,
            if signal_live {
                EVERLIVE_OSD_TITLE
            } else {
                EVERLIVE_OSD_TEXT_MUTED
            },
            255,
            null_mut(),
        );
    }
    text_y += row1_h + text_gap;
    // SAFETY: same.
    unsafe {
        draw_text(
            surface,
            text2.as_ptr() as *const c_char,
            fonts().mono,
            row2_size,
            text_x,
            text_y,
            EVERLIVE_OSD_TEXT_MUTED,
            255,
            null_mut(),
        );
    }
    panel_w = surf_w;
    panel_h = surf_h;

    // SAFETY: renderer/surface valid per caller contract.
    let texture = unsafe { SDL_CreateTextureFromSurface(renderer, surface) };
    unsafe { SDL_FreeSurface(surface) };
    if texture.is_null() {
        return false;
    }
    // SAFETY: texture fresh; out.texture old or null.
    unsafe {
        SDL_SetTextureBlendMode(texture, SDL_BLENDMODE_BLEND);
        SDL_SetTextureScaleMode(texture, SDL_SCALE_MODE_LINEAR);
        if !out.texture.is_null() {
            SDL_DestroyTexture(out.texture as *mut SDL_Texture);
        }
    }
    out.texture = texture as *mut c_void;
    out.width = panel_w;
    out.height = panel_h;
    out.scale = s;
    out.viewport_w = viewport_w;
    out.viewport_h = viewport_h;
    out.hover_action = hover_action;
    out.generation = out.generation.wrapping_add(1);
    snprintf_copy(&mut out.cache_key, &key);
    if std::env::var_os("EVERLIVE_OSD_DEBUG").is_some() {
        eprintln!(
            "[OSD] stats gen={} scale={:.2} {}x{} hits={}",
            out.generation, s, panel_w, panel_h, out.hit_count
        );
    }
    true
}

/// C: `everlive_osd_render_stats`.
///
/// # Safety
/// `renderer` valid; `stats`/`dest` null or valid (stats.texture null or
/// created here).
pub unsafe fn everlive_osd_render_stats(
    renderer: *mut SDL_Renderer,
    stats: *const OsdStats,
    dest: *const OsdRect,
    win_w: c_int,
    win_h: c_int,
) {
    if renderer.is_null() || stats.is_null() || dest.is_null() {
        return;
    }
    // SAFETY: caller contract.
    let (stats, dest) = unsafe { (&*stats, &*dest) };
    if stats.texture.is_null() {
        return;
    }
    if win_w <= 0 || win_h <= 0 {
        return;
    }
    let mut draw = SDL_Rect {
        x: dest.x,
        y: dest.y,
        w: dest.w,
        h: dest.h,
    };
    let mut out_w = 0;
    let mut out_h = 0;
    // SAFETY: renderer valid; out pointers valid.
    if unsafe { SDL_GetRendererOutputSize(renderer, &mut out_w, &mut out_h) } == 0
        && out_w > 0
        && out_h > 0
    {
        draw.x = unsafe { lroundf(dest.x as f32 * out_w as f32 / win_w as f32) } as c_int;
        draw.y = unsafe { lroundf(dest.y as f32 * out_h as f32 / win_h as f32) } as c_int;
        draw.w = unsafe { lroundf(dest.w as f32 * out_w as f32 / win_w as f32) } as c_int;
        draw.h = unsafe { lroundf(dest.h as f32 * out_h as f32 / win_h as f32) } as c_int;
    }
    // SAFETY: renderer/texture valid; NULL srcrect copies the whole texture.
    unsafe { SDL_RenderCopy(renderer, stats.texture as *mut SDL_Texture, null(), &draw) };
}

// ---------------------------------------------------------------------------
// Tooltip (C: everlive_osd_build_tooltip / render_tooltip)
// ---------------------------------------------------------------------------

/// C: `everlive_osd_build_tooltip`.
///
/// # Safety
/// `renderer` valid; `card` a valid OsdCard (tooltip null or created here).
/// Single-thread contract.
pub unsafe fn everlive_osd_build_tooltip(
    renderer: *mut SDL_Renderer,
    card: *mut OsdCard,
    action: OsdAction,
    scale: f32,
) -> bool {
    if renderer.is_null() || card.is_null() || !fonts().available {
        return false;
    }
    // C: action <= NONE || action >= COUNT (enum can only be None/Count here).
    if action == OsdAction::None || action == OsdAction::Count {
        return false;
    }
    // SAFETY: caller contract.
    let card = unsafe { &mut *card };

    let s = clamp_scale(scale);
    let u = EVERLIVE_OSD_HUB_SCALE * s;
    let label = match action_label(action) {
        Some(l) => l,
        None => return false,
    };
    let shortcut = action_shortcut(action);
    let detail = action_detail(card, action);

    // snprintf(key, sizeof(key), "%d|%s|%.3f", ...) — char key[96].
    let mut key =
        format!("{}|{}|{:.3}", action as i32, detail.unwrap_or(""), s as f64).into_bytes();
    key.truncate(95);

    if !card.tooltip.is_null()
        && card.tooltip_action == action
        && card.tooltip_scale == s
        && c_str_eq(&card.tooltip_key, &key)
    {
        return true;
    }

    let label_c = CString::new(label).expect("static label has no NUL");
    let detail_c = detail.map(|d| CString::new(d).expect("static detail has no NUL"));
    let shortcut_c = shortcut.map(|sc| CString::new(sc).expect("static shortcut has no NUL"));

    let mut label_size = uscale(EVERLIVE_OSD_TOOLTIP_SIZE, u);
    let mut key_size = uscale(EVERLIVE_OSD_KEY_SIZE, u);
    if label_size < 11 {
        label_size = 11;
    }
    if key_size < 10 {
        key_size = 10;
    }
    let pad = uscale(EVERLIVE_OSD_TOOLTIP_PAD, u);
    let gap = uscale(EVERLIVE_OSD_TOOLTIP_GAP, u);
    let key_pad = uscale(EVERLIVE_OSD_KEY_PAD_X, u);
    let radius = uscale(EVERLIVE_OSD_RADIUS_TOOLTIP, u);
    // SAFETY: fonts valid; CStrings NUL-terminated.
    let label_w = unsafe { text_width(label_c.as_ptr(), fonts().semibold, label_size) };
    let label_h = unsafe { text_height(fonts().semibold, label_size) };
    let mut detail_w = 0;
    let mut detail_h = 0;
    if let Some(dc) = &detail_c {
        detail_w = unsafe { text_width(dc.as_ptr(), fonts().regular, label_size) };
        detail_h = unsafe { text_height(fonts().regular, label_size) };
    }
    let (key_h, cap_h, cap_w) = if let Some(sc) = &shortcut_c {
        let key_w = unsafe { text_width(sc.as_ptr(), fonts().mono, key_size) };
        let kh = unsafe { text_height(fonts().mono, key_size) };
        (kh, kh + uscale(4.0, u), key_w + key_pad * 2)
    } else {
        (0, 0, 0)
    };
    let mut content_h = if label_h > cap_h { label_h } else { cap_h };
    if detail_h > content_h {
        content_h = detail_h;
    }
    let mut width = pad * 2 + label_w;
    if detail_c.is_some() {
        width += gap + detail_w;
    }
    if shortcut_c.is_some() {
        width += gap + cap_w;
    }
    let height = pad * 2 + content_h;
    if width < 1 || height < 1 {
        return false;
    }

    let surf_pad = 1;
    let surf_w = width + surf_pad * 2;
    let surf_h = height + surf_pad * 2;
    // SAFETY: SDL call with plain values.
    let surface =
        unsafe { SDL_CreateRGBSurfaceWithFormat(0, surf_w, surf_h, 32, SDL_PIXELFORMAT_ARGB8888) };
    if surface.is_null() {
        return false;
    }
    // SAFETY: surface valid.
    unsafe {
        SDL_FillRect(surface, null(), 0);
        draw_rounded_box(
            surface,
            surf_pad,
            surf_pad,
            width,
            height,
            radius,
            EVERLIVE_OSD_TOOLTIP_BG,
            250,
            1.0,
            EVERLIVE_OSD_TOOLTIP_BORDER,
            255,
        );
    }
    let label_y = surf_pad + (height - label_h) / 2;
    // SAFETY: surface valid.
    unsafe {
        draw_text(
            surface,
            label_c.as_ptr(),
            fonts().semibold,
            label_size,
            surf_pad + pad,
            label_y,
            EVERLIVE_OSD_TITLE,
            255,
            null_mut(),
        );
    }
    let detail_x = surf_pad + pad + label_w + gap;
    if let Some(dc) = &detail_c {
        let detail_y = surf_pad + (height - detail_h) / 2;
        // SAFETY: surface valid.
        unsafe {
            draw_text(
                surface,
                dc.as_ptr(),
                fonts().regular,
                label_size,
                detail_x,
                detail_y,
                EVERLIVE_OSD_TEXT_MUTED,
                255,
                null_mut(),
            );
        }
    }
    if let Some(sc) = &shortcut_c {
        let cap_x = if detail_c.is_some() {
            detail_x + detail_w + gap
        } else {
            surf_pad + pad + label_w + gap
        };
        let cap_y = surf_pad + (height - cap_h) / 2;
        // SAFETY: surface valid.
        unsafe {
            draw_chip(
                surface,
                cap_x,
                cap_y,
                cap_w,
                cap_h,
                uscale(6.0, u),
                EVERLIVE_OSD_KBD_BG,
                EVERLIVE_OSD_GROUP_BORDER,
            );
            draw_text(
                surface,
                sc.as_ptr(),
                fonts().mono,
                key_size,
                cap_x + key_pad,
                cap_y + (cap_h - key_h) / 2,
                EVERLIVE_OSD_TITLE,
                255,
                null_mut(),
            );
        }
    }

    // SAFETY: renderer/surface valid per caller contract.
    let texture = unsafe { SDL_CreateTextureFromSurface(renderer, surface) };
    unsafe { SDL_FreeSurface(surface) };
    if texture.is_null() {
        return false;
    }
    // SAFETY: texture fresh; card.tooltip old or null.
    unsafe {
        SDL_SetTextureBlendMode(texture, SDL_BLENDMODE_BLEND);
        SDL_SetTextureScaleMode(texture, SDL_SCALE_MODE_LINEAR);
        if !card.tooltip.is_null() {
            SDL_DestroyTexture(card.tooltip as *mut SDL_Texture);
        }
    }
    card.tooltip = texture as *mut c_void;
    card.tooltip_width = surf_w;
    card.tooltip_height = surf_h;
    card.tooltip_action = action;
    card.tooltip_scale = s;
    snprintf_copy(&mut card.tooltip_key, &key);
    true
}

/// C: `everlive_osd_render_tooltip`.
///
/// # Safety
/// `renderer` valid; `card`/`anchor` null or valid (card.tooltip null or
/// created here).
pub unsafe fn everlive_osd_render_tooltip(
    renderer: *mut SDL_Renderer,
    card: *const OsdCard,
    anchor: *const OsdRect,
    viewport_w: c_int,
    viewport_h: c_int,
) {
    if renderer.is_null() || card.is_null() || anchor.is_null() {
        return;
    }
    // SAFETY: caller contract.
    let (card, anchor) = unsafe { (&*card, &*anchor) };
    if card.tooltip.is_null() {
        return;
    }
    if viewport_w <= 0 || viewport_h <= 0 {
        return;
    }
    let ts = if card.tooltip_scale > 0.0 {
        card.tooltip_scale
    } else {
        1.0
    };
    let gap = iscale(8.0 * ts);
    let margin = iscale(8.0 * ts);
    let mut dst = SDL_Rect {
        x: 0,
        y: 0,
        w: card.tooltip_width,
        h: card.tooltip_height,
    };
    dst.x = anchor.x + (anchor.w - dst.w) / 2;
    dst.y = anchor.y + anchor.h + gap;
    if dst.x < margin {
        dst.x = margin;
    }
    if dst.x + dst.w > viewport_w - margin {
        dst.x = viewport_w - dst.w - margin;
    }
    if dst.y + dst.h > viewport_h - margin {
        dst.y = anchor.y - dst.h - gap;
        if dst.y < margin {
            dst.y = margin;
        }
    }

    let mut scaled = dst;
    let mut out_w = 0;
    let mut out_h = 0;
    // SAFETY: renderer valid.
    if unsafe { SDL_GetRendererOutputSize(renderer, &mut out_w, &mut out_h) } == 0
        && out_w > 0
        && out_h > 0
    {
        scaled.x = unsafe { lroundf(dst.x as f32 * out_w as f32 / viewport_w as f32) } as c_int;
        scaled.y = unsafe { lroundf(dst.y as f32 * out_h as f32 / viewport_h as f32) } as c_int;
        scaled.w = unsafe { lroundf(dst.w as f32 * out_w as f32 / viewport_w as f32) } as c_int;
        scaled.h = unsafe { lroundf(dst.h as f32 * out_h as f32 / viewport_h as f32) } as c_int;
    }
    // SAFETY: renderer/texture valid.
    unsafe { SDL_RenderCopy(renderer, card.tooltip as *mut SDL_Texture, null(), &scaled) };
}

// ---------------------------------------------------------------------------
// Details (C: everlive_osd_build_details / render_details)
// ---------------------------------------------------------------------------

/// C: `everlive_osd_build_details`.
///
/// # Safety
/// `renderer` valid; `card` a valid OsdCard (details null or created here).
/// Single-thread contract.
pub unsafe fn everlive_osd_build_details(
    renderer: *mut SDL_Renderer,
    card: *mut OsdCard,
    scale: f32,
) -> bool {
    if renderer.is_null() || card.is_null() || !fonts().available {
        return false;
    }
    // SAFETY: caller contract.
    let card = unsafe { &mut *card };
    if card.details_text[0] == 0 {
        return false;
    }

    let s = clamp_scale(scale);
    let u = EVERLIVE_OSD_HUB_SCALE * s;
    // snprintf(key, sizeof(key), "%s|%.3f", card->details_text, s) — char[224].
    let mut key: Vec<u8> = Vec::new();
    key.extend_from_slice(c_bytes(&card.details_text));
    key.extend_from_slice(format!("|{:.3}", s as f64).as_bytes());
    key.truncate(223);

    if !card.details.is_null() && card.details_scale == s && c_str_eq(&card.details_key, &key) {
        return true;
    }

    let mut font_size = uscale(EVERLIVE_OSD_DETAIL_SIZE, u);
    if font_size < 11 {
        font_size = 11;
    }
    let mut pad_x = uscale(EVERLIVE_OSD_DETAIL_PAD_X, u);
    let mut pad_y = uscale(EVERLIVE_OSD_DETAIL_PAD_Y, u);
    let mut radius = uscale(EVERLIVE_OSD_RADIUS_CONTROL, u);
    if pad_x < 8 {
        pad_x = 8;
    }
    if pad_y < 6 {
        pad_y = 6;
    }
    if radius < 4 {
        radius = 4;
    }
    // SAFETY: fonts valid; details_text is a NUL-padded C array.
    let text_h = unsafe { text_height(fonts().mono, font_size) };
    let text_w = unsafe {
        text_width(
            card.details_text.as_ptr() as *const c_char,
            fonts().mono,
            font_size,
        )
    };
    let width = pad_x * 2 + text_w;
    let mut height = pad_y * 2 + text_h;
    if height < uscale(EVERLIVE_OSD_TOAST_H, u) {
        height = uscale(EVERLIVE_OSD_TOAST_H, u);
    }
    if width < 1 || height < 1 {
        return false;
    }

    let surf_pad = 1;
    let surf_w = width + surf_pad * 2;
    let surf_h = height + surf_pad * 2;
    // SAFETY: SDL call with plain values.
    let surface =
        unsafe { SDL_CreateRGBSurfaceWithFormat(0, surf_w, surf_h, 32, SDL_PIXELFORMAT_ARGB8888) };
    if surface.is_null() {
        return false;
    }
    // SAFETY: surface valid.
    unsafe {
        SDL_FillRect(surface, null(), 0);
        draw_rounded_box(
            surface,
            surf_pad,
            surf_pad,
            width,
            height,
            radius,
            EVERLIVE_OSD_CHIP_BG,
            255,
            1.0,
            EVERLIVE_OSD_CHIP_BORDER,
            255,
        );
        draw_text(
            surface,
            card.details_text.as_ptr() as *const c_char,
            fonts().mono,
            font_size,
            surf_pad + pad_x,
            surf_pad + (height - text_h) / 2,
            EVERLIVE_OSD_TEXT_MUTED,
            255,
            null_mut(),
        );
    }

    // SAFETY: renderer/surface valid per caller contract.
    let texture = unsafe { SDL_CreateTextureFromSurface(renderer, surface) };
    unsafe { SDL_FreeSurface(surface) };
    if texture.is_null() {
        return false;
    }
    // SAFETY: texture fresh; card.details old or null.
    unsafe {
        SDL_SetTextureBlendMode(texture, SDL_BLENDMODE_BLEND);
        SDL_SetTextureScaleMode(texture, SDL_SCALE_MODE_LINEAR);
        if !card.details.is_null() {
            SDL_DestroyTexture(card.details as *mut SDL_Texture);
        }
    }
    card.details = texture as *mut c_void;
    card.details_width = surf_w;
    card.details_height = surf_h;
    card.details_scale = s;
    snprintf_copy(&mut card.details_key, &key);
    if std::env::var_os("EVERLIVE_OSD_DEBUG").is_some() {
        eprintln!(
            "[OSD] details '{}' {}x{}",
            String::from_utf8_lossy(c_bytes(&card.details_text)),
            card.details_width,
            card.details_height
        );
    }
    true
}

/// C: `everlive_osd_render_details`.
///
/// # Safety
/// `renderer` valid; `card`/`anchor` null or valid (card.details null or
/// created here).
pub unsafe fn everlive_osd_render_details(
    renderer: *mut SDL_Renderer,
    card: *const OsdCard,
    anchor: *const OsdRect,
    viewport_w: c_int,
    viewport_h: c_int,
) {
    if renderer.is_null() || card.is_null() || anchor.is_null() {
        return;
    }
    // SAFETY: caller contract.
    let (card, anchor) = unsafe { (&*card, &*anchor) };
    if card.details.is_null() {
        return;
    }
    if viewport_w <= 0 || viewport_h <= 0 {
        return;
    }
    let s = if card.details_scale > 0.0 {
        card.details_scale
    } else {
        1.0
    };
    let gap = iscale(12.0 * s);
    let margin = iscale(10.0 * s);
    let mut dst = SDL_Rect {
        x: 0,
        y: 0,
        w: card.details_width,
        h: card.details_height,
    };
    dst.x = anchor.x;
    dst.y = anchor.y + anchor.h + gap;
    if dst.x < margin {
        dst.x = margin;
    }
    if dst.x + dst.w > viewport_w - margin {
        dst.x = viewport_w - dst.w - margin;
    }
    if dst.y + dst.h > viewport_h - margin {
        dst.y = anchor.y - dst.h - gap;
        if dst.y < margin {
            dst.y = margin;
        }
    }

    let mut scaled = dst;
    let mut out_w = 0;
    let mut out_h = 0;
    // SAFETY: renderer valid.
    if unsafe { SDL_GetRendererOutputSize(renderer, &mut out_w, &mut out_h) } == 0
        && out_w > 0
        && out_h > 0
    {
        scaled.x = unsafe { lroundf(dst.x as f32 * out_w as f32 / viewport_w as f32) } as c_int;
        scaled.y = unsafe { lroundf(dst.y as f32 * out_h as f32 / viewport_h as f32) } as c_int;
        scaled.w = unsafe { lroundf(dst.w as f32 * out_w as f32 / viewport_w as f32) } as c_int;
        scaled.h = unsafe { lroundf(dst.h as f32 * out_h as f32 / viewport_h as f32) } as c_int;
    }
    // SAFETY: renderer/texture valid.
    unsafe { SDL_RenderCopy(renderer, card.details as *mut SDL_Texture, null(), &scaled) };
}

// ---------------------------------------------------------------------------
// Popup (C: everlive_osd_build_popup)
// ---------------------------------------------------------------------------

/// C: `everlive_osd_build_popup`.
///
/// # Safety
/// `renderer` valid; `cards` null or an array of `card_count` valid
/// OsdCardEntry; `out` a valid OsdPopup (texture null or created here).
/// Single-thread contract.
pub unsafe fn everlive_osd_build_popup(
    renderer: *mut SDL_Renderer,
    kind: OsdPopupKind,
    selected_input: c_int,
    hover_input: c_int,
    cards: *const OsdCardEntry,
    card_count: c_int,
    min_width: c_int,
    above: bool,
    scale: f32,
    out: *mut OsdPopup,
) -> bool {
    let _ = above; // C: (void)above;
    if renderer.is_null() || out.is_null() || !fonts().available {
        return false;
    }
    if kind != OsdPopupKind::Aspect && kind != OsdPopupKind::Cards {
        return false;
    }
    // SAFETY: caller contract.
    let out = unsafe { &mut *out };

    let s = clamp_scale(scale);
    let u = EVERLIVE_OSD_HUB_SCALE * s;
    let mut popup_radius = uscale(8.0, u);
    let mut popup_pad = uscale(5.0, u);
    let mut row_radius = uscale(5.0, u);
    let mut row_pad_x = uscale(10.0, u);
    let mut row_h = uscale(EVERLIVE_OSD_POPUP_ROW_H, u);
    let mut row_gap = uscale(4.0, u);
    let mut label_size = uscale(EVERLIVE_OSD_POPUP_TEXT_SIZE, u);
    let mut dot_size = uscale(EVERLIVE_OSD_DOT_SIZE, u);
    let mut dot_gap = uscale(EVERLIVE_OSD_GAP, u);
    let border = 1;
    let surf_pad = 1;

    if popup_radius < 4 {
        popup_radius = 4;
    }
    if popup_pad < 3 {
        popup_pad = 3;
    }
    if row_radius < 3 {
        row_radius = 3;
    }
    if row_pad_x < 6 {
        row_pad_x = 6;
    }
    if row_h < 22 {
        row_h = 22;
    }
    if row_gap < 2 {
        row_gap = 2;
    }
    if label_size < 11 {
        label_size = 11;
    }
    if dot_size < 5 {
        dot_size = 5;
    }
    if dot_gap < 6 {
        dot_gap = 6;
    }

    out.card_row_count = 0;
    out.card_rows = [OsdRect::default(); EVERLIVE_OSD_MAX_CARDS];

    let (width, height, count): (c_int, c_int, c_int) = if kind == OsdPopupKind::Aspect {
        let labels: [&[u8]; 4] = [b"Auto\0", b"16:9\0", b"4:3\0", b"Stretch\0"];
        let mut text_w = 0;
        let min_w = if min_width > 0 { min_width } else { 0 };

        for label in labels.iter() {
            // SAFETY: fonts valid; static NUL-terminated labels.
            let w = unsafe {
                text_width(
                    label.as_ptr() as *const c_char,
                    fonts().semibold,
                    label_size,
                )
            };
            if w > text_w {
                text_w = w;
            }
        }
        let mut width =
            row_pad_x + dot_size + dot_gap + text_w + row_pad_x + (border + popup_pad) * 2;
        if width < min_w {
            width = min_w;
        }
        let height = (border + popup_pad) * 2 + row_h * 4 + row_gap * 3;
        (width, height, 0)
    } else {
        let mut bus_size = uscale(EVERLIVE_OSD_KEY_SIZE, u);
        let pill_pad_x = uscale(6.0, u);
        let bus_gap = uscale(16.0, u);
        let mut min_w = if min_width > 0 { min_width } else { 0 };
        let floor_w = uscale(240.0, u);
        let max_w = uscale(540.0, u);
        let mut max_row_w = 0;

        if cards.is_null() || card_count <= 0 {
            return false;
        }
        let count = if card_count > EVERLIVE_OSD_MAX_CARDS as c_int {
            EVERLIVE_OSD_MAX_CARDS as c_int
        } else {
            card_count
        };
        if bus_size < 10 {
            bus_size = 10;
        }
        if floor_w > min_w {
            min_w = floor_w;
        }
        for i in 0..count as usize {
            // SAFETY: cards array valid for card_count entries (caller contract).
            let entry = unsafe { &*cards.add(i) };
            let name: *const c_char = if entry.display_name[0] != 0 {
                entry.display_name.as_ptr() as *const c_char
            } else if entry.short_label[0] != 0 {
                entry.short_label.as_ptr() as *const c_char
            } else {
                entry.id.as_ptr() as *const c_char
            };
            // SAFETY: fonts valid; entry arrays are NUL-padded C strings.
            let mut row_w = row_pad_x
                + dot_size
                + dot_gap
                + unsafe { text_width(name, fonts().semibold, label_size) }
                + row_pad_x;

            if entry.bus[0] != 0 && !unsafe { c_str_str(name, entry.bus.as_ptr() as *const c_char) }
            {
                let pill_w = unsafe {
                    text_width(entry.bus.as_ptr() as *const c_char, fonts().mono, bus_size)
                } + pill_pad_x * 2;
                row_w += bus_gap + pill_w;
            }
            if row_w > max_row_w {
                max_row_w = row_w;
            }
        }
        let mut width = max_row_w + (border + popup_pad) * 2;
        if width < min_w {
            width = min_w;
        }
        if max_w > min_w && width > max_w {
            width = max_w;
        }
        let height = (border + popup_pad) * 2
            + row_h * count
            + if count > 1 { row_gap * (count - 1) } else { 0 };
        (width, height, count)
    };
    if width < 1 || height < 1 {
        return false;
    }

    let surf_w = width + surf_pad * 2;
    let surf_h = height + surf_pad * 2;
    // SAFETY: SDL call with plain values.
    let surface =
        unsafe { SDL_CreateRGBSurfaceWithFormat(0, surf_w, surf_h, 32, SDL_PIXELFORMAT_ARGB8888) };
    if surface.is_null() {
        return false;
    }
    // SAFETY: surface valid.
    unsafe {
        SDL_FillRect(surface, null(), 0);
        draw_rounded_box(
            surface,
            surf_pad,
            surf_pad,
            width,
            height,
            popup_radius,
            EVERLIVE_OSD_CARD_BG,
            EVERLIVE_OSD_CARD_ALPHA as u8,
            border as f32,
            EVERLIVE_OSD_GROUP_BORDER,
            255,
        );
    }

    out.kind = kind;
    out.width = surf_w;
    out.height = surf_h;
    if kind == OsdPopupKind::Aspect {
        let labels: [&[u8]; 4] = [b"Auto\0", b"16:9\0", b"4:3\0", b"Stretch\0"];

        for (i, label) in labels.iter().enumerate() {
            let row = OsdRect {
                x: surf_pad + border + popup_pad,
                y: surf_pad + border + popup_pad + (i as c_int) * (row_h + row_gap),
                w: width - (border + popup_pad) * 2,
                h: row_h,
            };
            let selected = i as c_int == selected_input;
            let hovered = i as c_int == hover_input;

            // SAFETY: surface valid.
            unsafe {
                if hovered {
                    draw_rounded_box(
                        surface,
                        row.x,
                        row.y,
                        row.w,
                        row.h,
                        row_radius,
                        EVERLIVE_OSD_BLUE,
                        120,
                        0.0,
                        0,
                        0,
                    );
                } else if selected {
                    draw_rounded_box(
                        surface,
                        row.x,
                        row.y,
                        row.w,
                        row.h,
                        row_radius,
                        EVERLIVE_OSD_BLUE,
                        77,
                        0.0,
                        0,
                        0,
                    );
                }
                if selected {
                    // C: (float)(row.x + row_pad_x) — int add first.
                    fill_circle_aa(
                        surface,
                        (row.x + row_pad_x) as f32 + dot_size as f32 * 0.5,
                        row.y as f32 + row_h as f32 * 0.5,
                        dot_size as f32 * 0.5,
                        EVERLIVE_OSD_LIVE,
                        255,
                    );
                }
                draw_text(
                    surface,
                    label.as_ptr() as *const c_char,
                    fonts().semibold,
                    label_size,
                    row.x + row_pad_x + dot_size + dot_gap,
                    row.y + (row_h - text_height(fonts().semibold, label_size)) / 2,
                    if selected || hovered {
                        EVERLIVE_OSD_ON_ACCENT
                    } else {
                        EVERLIVE_OSD_TITLE
                    },
                    255,
                    null_mut(),
                );
            }
            out.aspect_rows[i] = row;
        }
    } else {
        let mut bus_size = uscale(EVERLIVE_OSD_KEY_SIZE, u);
        let pill_pad_x = uscale(6.0, u);
        let pill_h = uscale(20.0, u);
        let pill_radius = uscale(4.0, u);
        let bus_gap = uscale(16.0, u);

        if bus_size < 10 {
            bus_size = 10;
        }
        out.card_row_count = count;
        for (i, row_slot) in out.card_rows.iter_mut().enumerate().take(count as usize) {
            // SAFETY: cards array valid for count entries (caller contract).
            let entry = unsafe { &*cards.add(i) };
            let row = OsdRect {
                x: surf_pad + border + popup_pad,
                y: surf_pad + border + popup_pad + (i as c_int) * (row_h + row_gap),
                w: width - (border + popup_pad) * 2,
                h: row_h,
            };
            let selected = i as c_int == selected_input;
            let hovered = i as c_int == hover_input;
            let name: *const c_char = if entry.display_name[0] != 0 {
                entry.display_name.as_ptr() as *const c_char
            } else if entry.short_label[0] != 0 {
                entry.short_label.as_ptr() as *const c_char
            } else {
                entry.id.as_ptr() as *const c_char
            };
            let name_x = row.x + row_pad_x + dot_size + dot_gap;
            let mut pill_w = 0;

            // SAFETY: surface valid.
            unsafe {
                if hovered {
                    draw_rounded_box(
                        surface,
                        row.x,
                        row.y,
                        row.w,
                        row.h,
                        row_radius,
                        EVERLIVE_OSD_BLUE,
                        120,
                        0.0,
                        0,
                        0,
                    );
                } else if selected {
                    draw_rounded_box(
                        surface,
                        row.x,
                        row.y,
                        row.w,
                        row.h,
                        row_radius,
                        EVERLIVE_OSD_BLUE,
                        77,
                        0.0,
                        0,
                        0,
                    );
                }
                // C: dot drawn for every row (unlike the aspect branch).
                fill_circle_aa(
                    surface,
                    (row.x + row_pad_x) as f32 + dot_size as f32 * 0.5,
                    row.y as f32 + row_h as f32 * 0.5,
                    dot_size as f32 * 0.5,
                    if selected {
                        EVERLIVE_OSD_LIVE
                    } else {
                        EVERLIVE_OSD_LIVE_OFF
                    },
                    255,
                );
            }
            if entry.bus[0] != 0 && !unsafe { c_str_str(name, entry.bus.as_ptr() as *const c_char) }
            {
                // SAFETY: fonts valid; entry arrays NUL-padded.
                let bus_w = unsafe {
                    text_width(entry.bus.as_ptr() as *const c_char, fonts().mono, bus_size)
                };
                let bus_h = unsafe { text_height(fonts().mono, bus_size) };
                pill_w = bus_w + pill_pad_x * 2;
                let pill_x = row.x + row.w - row_pad_x - pill_w;
                let pill_y = row.y + (row_h - pill_h) / 2;
                // SAFETY: surface valid.
                unsafe {
                    draw_rounded_box(
                        surface,
                        pill_x,
                        pill_y,
                        pill_w,
                        pill_h,
                        pill_radius,
                        EVERLIVE_OSD_SEGMENT_BG,
                        255,
                        border as f32,
                        EVERLIVE_OSD_CARD_BORDER,
                        255,
                    );
                    draw_text(
                        surface,
                        entry.bus.as_ptr() as *const c_char,
                        fonts().mono,
                        bus_size,
                        pill_x + pill_pad_x,
                        pill_y + (pill_h - bus_h) / 2,
                        EVERLIVE_OSD_TEXT_MUTED,
                        255,
                        null_mut(),
                    );
                }
            }
            let mut name_max_w =
                row.x + row.w - row_pad_x - name_x - if pill_w > 0 { pill_w + bus_gap } else { 0 };
            if name_max_w < 40 {
                name_max_w = 40;
            }
            let mut name_buf = [0u8; 128];
            // SAFETY: name is a valid C string; name_buf a fixed C array.
            unsafe {
                elide_text(
                    name,
                    fonts().semibold,
                    label_size,
                    name_max_w,
                    &mut name_buf,
                )
            };
            // SAFETY: surface valid; name_buf NUL-terminated by elide_text.
            unsafe {
                draw_text(
                    surface,
                    name_buf.as_ptr() as *const c_char,
                    fonts().semibold,
                    label_size,
                    name_x,
                    row.y + (row_h - text_height(fonts().semibold, label_size)) / 2,
                    if selected || hovered {
                        EVERLIVE_OSD_ON_ACCENT
                    } else {
                        EVERLIVE_OSD_TITLE
                    },
                    255,
                    null_mut(),
                );
            }
            *row_slot = row;
        }
    }

    // SAFETY: renderer/surface valid per caller contract.
    let texture = unsafe { SDL_CreateTextureFromSurface(renderer, surface) };
    unsafe { SDL_FreeSurface(surface) };
    if texture.is_null() {
        return false;
    }
    // SAFETY: texture fresh; out.texture old or null.
    unsafe {
        SDL_SetTextureBlendMode(texture, SDL_BLENDMODE_BLEND);
        SDL_SetTextureScaleMode(texture, SDL_SCALE_MODE_LINEAR);
        if !out.texture.is_null() {
            SDL_DestroyTexture(out.texture as *mut SDL_Texture);
        }
    }
    out.texture = texture as *mut c_void;
    true
}

// ---------------------------------------------------------------------------
// Multi-line text (C: everlive_osd_build_text)
// ---------------------------------------------------------------------------

/// C: `everlive_osd_build_text`.
///
/// # Safety
/// `renderer` valid; `text` NUL-terminated or null; `texture` non-null
/// out-pointer (its value null or a texture created here); `width`/`height`/
/// `scale_out` valid out-pointers or null. Single-thread contract.
pub unsafe fn everlive_osd_build_text(
    renderer: *mut SDL_Renderer,
    text: *const c_char,
    viewport_h: c_int,
    texture: *mut *mut c_void,
    width: *mut c_int,
    height: *mut c_int,
    scale_out: *mut c_int,
) -> bool {
    if renderer.is_null() || texture.is_null() || !fonts().available || text.is_null() {
        return false;
    }
    let s = clamp_scale(viewport_h as f32 / 1080.0);
    let mut font_size = iscale(16.0 * s);
    if font_size < 11 {
        font_size = 11;
    }
    // SAFETY: fonts valid under the init contract.
    let line_h = unsafe { text_height(fonts().regular, font_size) };
    let gap = iscale(5.0 * s);
    let pad = iscale(10.0 * s);

    // C: char copy[1024]; snprintf(copy, sizeof(copy), "%s", text);
    let mut copy = [0u8; 1024];
    // SAFETY: text is a valid C string (caller contract).
    snprintf_copy(&mut copy, unsafe { CStr::from_ptr(text) }.to_bytes());

    // C: char *lines[24]; lines[line_count++] = copy; then split on '\n'.
    let mut lines: [*const c_char; 24] = [null(); 24];
    let mut line_count = 0usize;
    lines[line_count] = copy.as_ptr() as *const c_char;
    line_count += 1;
    let mut idx = 0usize;
    while idx < copy.len() && copy[idx] != 0 && line_count < lines.len() {
        if copy[idx] == b'\n' {
            copy[idx] = 0;
            // SAFETY: idx + 1 <= copy.len(); pointer stays inside `copy`.
            lines[line_count] = unsafe { copy.as_ptr().add(idx + 1) } as *const c_char;
            line_count += 1;
        }
        idx += 1;
    }
    let mut max_w = 0;
    for line in lines.iter().take(line_count) {
        // SAFETY: each lines[i] points into `copy` at a NUL-terminated string.
        let w = unsafe { text_width(*line, fonts().regular, font_size) };
        if w > max_w {
            max_w = w;
        }
    }
    if max_w <= 0 {
        return false;
    }
    let surf_pad = 1;
    let w = max_w + pad * 2;
    let h = pad * 2 + line_count as c_int * line_h + (line_count as c_int - 1) * gap;
    let surf_w = w + surf_pad * 2;
    let surf_h = h + surf_pad * 2;

    // SAFETY: SDL call with plain values.
    let surface =
        unsafe { SDL_CreateRGBSurfaceWithFormat(0, surf_w, surf_h, 32, SDL_PIXELFORMAT_ARGB8888) };
    if surface.is_null() {
        return false;
    }
    // SAFETY: surface valid.
    unsafe {
        SDL_FillRect(surface, null(), 0);
        draw_rounded_box(
            surface,
            surf_pad,
            surf_pad,
            w,
            h,
            iscale(8.0 * s),
            EVERLIVE_OSD_TOOLTIP_BG,
            235,
            1.0,
            EVERLIVE_OSD_GROUP_BORDER,
            255,
        );
    }
    let mut y = surf_pad + pad;
    for line in lines.iter().take(line_count) {
        // SAFETY: surface valid; line points into `copy` (NUL-terminated).
        unsafe {
            draw_text(
                surface,
                *line,
                fonts().regular,
                font_size,
                surf_pad + pad,
                y,
                EVERLIVE_OSD_TITLE,
                255,
                null_mut(),
            );
        }
        y += line_h + gap;
    }
    // SAFETY: renderer/surface valid per caller contract.
    let built = unsafe { SDL_CreateTextureFromSurface(renderer, surface) };
    unsafe { SDL_FreeSurface(surface) };
    if built.is_null() {
        return false;
    }
    // SAFETY: built fresh; *texture old or null (caller contract).
    unsafe {
        SDL_SetTextureBlendMode(built, SDL_BLENDMODE_BLEND);
        SDL_SetTextureScaleMode(built, SDL_SCALE_MODE_LINEAR);
        if !(*texture).is_null() {
            SDL_DestroyTexture(*texture as *mut SDL_Texture);
        }
        *texture = built as *mut c_void;
        if !width.is_null() {
            *width = surf_w;
        }
        if !height.is_null() {
            *height = surf_h;
        }
        if !scale_out.is_null() {
            // C: (int)(s * 2.0f + 0.5f) — f32 arithmetic, truncating cast.
            *scale_out = (s * 2.0 + 0.5) as c_int;
        }
    }
    true
}

// ---------------------------------------------------------------------------
// Tests — pure helpers against ground-truth vectors generated by compiling
// the verbatim C functions (blend_pixel_argb / sdf_rounded_box /
// aa_coverage) with gcc -O2. The full rendering stack is verified
// pixel-exactly by the differential harness (c_osdrender.c vs
// rh/src/bin/osdrender.rs, 23 render hashes, 0 diff).
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blend_pixel_argb_vectors() {
        // (dst, sr, sg, sb, sa) -> expected, from the C ground-truth program.
        let cases: [(u32, u8, u8, u8, u8, u32); 8] = [
            (0x00000000, 255, 0, 0, 0, 0x00000000),
            (0x00000000, 255, 0, 0, 255, 0xffff0000),
            (0x00000000, 10, 20, 30, 128, 0x800a141e),
            (0x80402010, 255, 255, 255, 128, 0xc0bfb5af),
            (0xff000000, 1, 2, 3, 1, 0xff000000),
            (0x40ffffff, 0, 0, 0, 200, 0xd6101010),
            (0x7f112233, 0xee, 0xdd, 0xcc, 0x55, 0xaa7f7f7f),
            (0x01020304, 5, 6, 7, 254, 0xfe050607),
        ];
        for (dst, sr, sg, sb, sa, expected) in cases {
            let mut d = dst;
            blend_pixel_argb(&mut d, sr, sg, sb, sa);
            assert_eq!(d, expected, "dst={dst:08x} sa={sa}");
        }
    }

    #[test]
    fn sdf_rounded_box_vectors() {
        // (px, py, cx, cy, hx, hy, rtl, rtr, rbr, rbl) -> expected f32 bits.
        let cases: [([f32; 10], u32); 6] = [
            (
                [10.5, 10.5, 50.0, 50.0, 40.0, 40.0, 8.0, 8.0, 8.0, 8.0],
                0x4026d290,
            ),
            (
                [0.5, 0.5, 50.0, 50.0, 40.0, 40.0, 8.0, 8.0, 8.0, 8.0],
                0x4185fd6a,
            ),
            (
                [50.5, 50.5, 50.0, 50.0, 40.0, 40.0, 8.0, 8.0, 8.0, 8.0],
                0xc21e0000,
            ),
            (
                [91.5, 91.5, 50.0, 50.0, 40.0, 40.0, 8.0, 8.0, 8.0, 8.0],
                0x40adebc2,
            ),
            (
                [12.25, 87.75, 50.0, 50.0, 40.0, 40.0, 4.0, 12.0, 20.0, 6.0],
                0xbf325ae0,
            ),
            (
                [50.5, 10.5, 50.0, 50.0, 40.0, 40.0, 4.0, 12.0, 20.0, 6.0],
                0xbf000000,
            ),
        ];
        for (v, expected) in cases {
            let got = sdf_rounded_box(v[0], v[1], v[2], v[3], v[4], v[5], v[6], v[7], v[8], v[9]);
            assert_eq!(got.to_bits(), expected, "input={v:?}");
        }
    }

    #[test]
    fn aa_coverage_vectors() {
        let cases: [(f32, u32); 8] = [
            (-2.0, 0x3f800000),
            (-0.625, 0x3f800000),
            (-0.3, 0x3f551506),
            (0.0, 0x3f000000),
            (0.3, 0x3e2babea),
            (0.625, 0x00000000),
            (1.0, 0x00000000),
            (5.0, 0x00000000),
        ];
        for (dist, expected) in cases {
            assert_eq!(aa_coverage(dist).to_bits(), expected, "dist={dist}");
        }
    }

    #[test]
    fn clamp01_edges() {
        // NaN and -0.0 pass through exactly like the C ternary chain.
        assert!(clamp01(f32::NAN).is_nan());
        assert_eq!(clamp01(-0.0).to_bits(), (-0.0f32).to_bits());
        assert_eq!(clamp01(-1.0), 0.0);
        assert_eq!(clamp01(2.0), 1.0);
        assert_eq!(clamp01(0.5), 0.5);
    }

    #[test]
    fn snprintf_copy_truncates_like_c() {
        let mut buf = [0xAAu8; 8];
        snprintf_copy(&mut buf, b"abcdefgh");
        // 7 bytes copied + NUL at index 7 (snprintf truncation).
        assert_eq!(&buf, b"abcdefg\0");
        // Short src: bytes past the terminator stay untouched (C snprintf).
        let mut pad = [0xAAu8; 8];
        snprintf_copy(&mut pad, b"abc");
        assert_eq!(&pad, b"abc\0\xAA\xAA\xAA\xAA");
        let mut small = [0u8; 4];
        snprintf_copy(&mut small, b"abcdefgh");
        assert_eq!(&small, b"abc\0");
        let mut empty: [u8; 0] = [];
        snprintf_copy(&mut empty, b"x"); // must not panic
    }

    #[test]
    fn c_str_eq_semantics() {
        let mut field = [0u8; 8];
        field[..3].copy_from_slice(b"abc");
        assert!(c_str_eq(&field, b"abc"));
        assert!(!c_str_eq(&field, b"abcd"));
        assert!(!c_str_eq(&field, b"ab"));
        assert!(c_str_eq(&[0u8; 8], b""));
    }

    #[test]
    fn glyph_buf_zero_pads() {
        let g = glyph_buf(&[0xC3, 0xA9]);
        assert_eq!(&g, &[0xC3, 0xA9, 0, 0, 0]);
        let g1 = glyph_buf(b"A");
        assert_eq!(&g1, &[b'A', 0, 0, 0, 0]);
    }
}
