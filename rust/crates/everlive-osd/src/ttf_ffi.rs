//! Minimal hand-written SDL2_ttf FFI — thin `extern "C"` declarations only.
//! Signatures verified against the installed SDL2_ttf 2.24.0 header
//! (`/usr/include/SDL2/SDL_ttf.h`) with a C ground-truth program;
//! `TTF_HINTING_LIGHT`=1, `TTF_GetError` is a macro for `SDL_GetError`.
//!
//! All functions are unsafe to call: font pointers must be valid `TTF_Font*`
//! returned by `TTF_OpenFont` and released with `TTF_CloseFont`. Like the C
//! original, the OSD renderer calls these from a single thread (SDL_ttf
//! mutates font state in `TTF_SetFontSize`), which is the same threading
//! contract `everlive_osd.c` has.

#![allow(non_camel_case_types)]
#![allow(dead_code)]

use libc::{c_char, c_int};

use crate::sdl_ffi::{SDL_Color, SDL_RWops, SDL_Surface};

#[repr(C)]
pub struct TTF_Font {
    _private: [u8; 0],
}

pub const TTF_HINTING_NORMAL: c_int = 0;
pub const TTF_HINTING_LIGHT: c_int = 1;
pub const TTF_HINTING_MONO: c_int = 2;
pub const TTF_HINTING_NONE: c_int = 3;

#[link(name = "SDL2_ttf")]
extern "C" {
    pub fn TTF_Init() -> c_int;
    pub fn TTF_Quit();
    pub fn TTF_WasInit() -> c_int;
    pub fn TTF_OpenFont(file: *const c_char, ptsize: c_int) -> *mut TTF_Font;
    pub fn TTF_OpenFontRW(src: *mut SDL_RWops, freesrc: c_int, ptsize: c_int) -> *mut TTF_Font;
    pub fn TTF_CloseFont(font: *mut TTF_Font);
    pub fn TTF_SetFontSize(font: *mut TTF_Font, ptsize: c_int) -> c_int;
    pub fn TTF_SetFontHinting(font: *mut TTF_Font, hinting: c_int);
    pub fn TTF_FontHeight(font: *const TTF_Font) -> c_int;
    pub fn TTF_SizeUTF8(
        font: *mut TTF_Font,
        text: *const c_char,
        w: *mut c_int,
        h: *mut c_int,
    ) -> c_int;
    pub fn TTF_GlyphMetrics32(
        font: *mut TTF_Font,
        ch: u32,
        minx: *mut c_int,
        maxx: *mut c_int,
        miny: *mut c_int,
        maxy: *mut c_int,
        advance: *mut c_int,
    ) -> c_int;
    pub fn TTF_RenderUTF8_Blended(
        font: *mut TTF_Font,
        text: *const c_char,
        fg: SDL_Color,
    ) -> *mut SDL_Surface;
    pub fn TTF_RenderGlyph32_Blended(
        font: *mut TTF_Font,
        ch: u32,
        fg: SDL_Color,
    ) -> *mut SDL_Surface;
}
