// SPDX-License-Identifier: GPL-2.0-only
//! Procedural YUYV "NO HDMI SIGNAL" standby frame.
//!
//! Port of `everlive_nosignal.c`. Generates a dark-gaming standby picture
//! entirely in software and hands it out as a 16-bit YUYV buffer.

use std::sync::Mutex;

pub const NO_SIGNAL_DEFAULT_WIDTH: u32 = 1920;
pub const NO_SIGNAL_DEFAULT_HEIGHT: u32 = 1080;
const NS_MAX_WIDTH: u32 = 7680;
const NS_MAX_HEIGHT: u32 = 4320;

// ---------------------------------------------------------------------------
// 8x8 bitmap font (port of third_party/font8x8.h — public domain font by
// Daniel Hepper, font8x8_basic). Only the glyphs used by the standby screen
// are needed, but we include the full basic set for completeness.
// ---------------------------------------------------------------------------

#[rustfmt::skip]
static FONT8X8_BASIC: [[u8; 8]; 128] = [
    [0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00], // 0x00
    [0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00], // 0x01
    [0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00], // 0x02
    [0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00], // 0x03
    [0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00], // 0x04
    [0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00], // 0x05
    [0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00], // 0x06
    [0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00], // 0x07
    [0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00], // 0x08
    [0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00], // 0x09
    [0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00], // 0x0A
    [0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00], // 0x0B
    [0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00], // 0x0C
    [0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00], // 0x0D
    [0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00], // 0x0E
    [0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00], // 0x0F
    [0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00], // 0x10
    [0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00], // 0x11
    [0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00], // 0x12
    [0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00], // 0x13
    [0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00], // 0x14
    [0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00], // 0x15
    [0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00], // 0x16
    [0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00], // 0x17
    [0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00], // 0x18
    [0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00], // 0x19
    [0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00], // 0x1A
    [0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00], // 0x1B
    [0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00], // 0x1C
    [0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00], // 0x1D
    [0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00], // 0x1E
    [0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00], // 0x1F
    [0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00], // 0x20 ' '
    [0x18,0x3C,0x3C,0x18,0x18,0x00,0x18,0x00], // 0x21 '!'
    [0x36,0x36,0x00,0x00,0x00,0x00,0x00,0x00], // 0x22 '"'
    [0x36,0x36,0x7F,0x36,0x7F,0x36,0x36,0x00], // 0x23 '#'
    [0x0C,0x3E,0x03,0x1E,0x30,0x1F,0x0C,0x00], // 0x24 '$'
    [0x00,0x63,0x33,0x18,0x0C,0x66,0x63,0x00], // 0x25 '%'
    [0x1C,0x36,0x1C,0x6E,0x3B,0x33,0x6E,0x00], // 0x26 '&'
    [0x06,0x06,0x03,0x00,0x00,0x00,0x00,0x00], // 0x27 '''
    [0x18,0x0C,0x06,0x06,0x06,0x0C,0x18,0x00], // 0x28 '('
    [0x06,0x0C,0x18,0x18,0x18,0x0C,0x06,0x00], // 0x29 ')'
    [0x00,0x66,0x3C,0xFF,0x3C,0x66,0x00,0x00], // 0x2A '*'
    [0x00,0x0C,0x0C,0x3F,0x0C,0x0C,0x00,0x00], // 0x2B '+'
    [0x00,0x00,0x00,0x00,0x00,0x0C,0x0C,0x06], // 0x2C ','
    [0x00,0x00,0x00,0x3F,0x00,0x00,0x00,0x00], // 0x2D '-'
    [0x00,0x00,0x00,0x00,0x00,0x0C,0x0C,0x00], // 0x2E '.'
    [0x60,0x30,0x18,0x0C,0x06,0x03,0x01,0x00], // 0x2F '/'
    [0x3E,0x63,0x73,0x7B,0x6F,0x67,0x3E,0x00], // 0x30 '0'
    [0x0C,0x0E,0x0C,0x0C,0x0C,0x0C,0x3F,0x00], // 0x31 '1'
    [0x1E,0x33,0x30,0x1C,0x06,0x33,0x3F,0x00], // 0x32 '2'
    [0x1E,0x33,0x30,0x1C,0x30,0x33,0x1E,0x00], // 0x33 '3'
    [0x38,0x3C,0x36,0x33,0x7F,0x30,0x78,0x00], // 0x34 '4'
    [0x3F,0x03,0x1F,0x30,0x30,0x33,0x1E,0x00], // 0x35 '5'
    [0x1C,0x06,0x03,0x1F,0x33,0x33,0x1E,0x00], // 0x36 '6'
    [0x3F,0x33,0x30,0x18,0x0C,0x0C,0x0C,0x00], // 0x37 '7'
    [0x1E,0x33,0x33,0x1E,0x33,0x33,0x1E,0x00], // 0x38 '8'
    [0x1E,0x33,0x33,0x3E,0x30,0x18,0x0E,0x00], // 0x39 '9'
    [0x00,0x0C,0x0C,0x00,0x00,0x0C,0x0C,0x00], // 0x3A ':'
    [0x00,0x0C,0x0C,0x00,0x00,0x0C,0x0C,0x06], // 0x3B ';'
    [0x18,0x0C,0x06,0x03,0x06,0x0C,0x18,0x00], // 0x3C '<'
    [0x00,0x00,0x3F,0x00,0x00,0x3F,0x00,0x00], // 0x3D '='
    [0x06,0x0C,0x18,0x30,0x18,0x0C,0x06,0x00], // 0x3E '>'
    [0x1E,0x33,0x30,0x18,0x0C,0x00,0x0C,0x00], // 0x3F '?'
    [0x3E,0x63,0x7B,0x7B,0x7B,0x03,0x1E,0x00], // 0x40 '@'
    [0x0C,0x1E,0x33,0x33,0x3F,0x33,0x33,0x00], // 0x41 'A'
    [0x3F,0x66,0x66,0x3E,0x66,0x66,0x3F,0x00], // 0x42 'B'
    [0x3C,0x66,0x03,0x03,0x03,0x66,0x3C,0x00], // 0x43 'C'
    [0x1F,0x36,0x66,0x66,0x66,0x36,0x1F,0x00], // 0x44 'D'
    [0x7F,0x46,0x16,0x1E,0x16,0x46,0x7F,0x00], // 0x45 'E'
    [0x7F,0x46,0x16,0x1E,0x16,0x06,0x0F,0x00], // 0x46 'F'
    [0x3C,0x66,0x03,0x03,0x73,0x66,0x7C,0x00], // 0x47 'G'
    [0x33,0x33,0x33,0x3F,0x33,0x33,0x33,0x00], // 0x48 'H'
    [0x1E,0x0C,0x0C,0x0C,0x0C,0x0C,0x1E,0x00], // 0x49 'I'
    [0x78,0x30,0x30,0x30,0x33,0x33,0x1E,0x00], // 0x4A 'J'
    [0x67,0x66,0x36,0x1E,0x36,0x66,0x67,0x00], // 0x4B 'K'
    [0x0F,0x06,0x06,0x06,0x46,0x66,0x7F,0x00], // 0x4C 'L'
    [0x63,0x77,0x7F,0x7F,0x6B,0x63,0x63,0x00], // 0x4D 'M'
    [0x63,0x67,0x6F,0x7B,0x73,0x63,0x63,0x00], // 0x4E 'N'
    [0x1C,0x36,0x63,0x63,0x63,0x36,0x1C,0x00], // 0x4F 'O'
    [0x3F,0x66,0x66,0x3E,0x06,0x06,0x0F,0x00], // 0x50 'P'
    [0x1E,0x33,0x33,0x33,0x3B,0x1E,0x38,0x00], // 0x51 'Q'
    [0x3F,0x66,0x66,0x3E,0x36,0x66,0x67,0x00], // 0x52 'R'
    [0x1E,0x33,0x07,0x0E,0x38,0x33,0x1E,0x00], // 0x53 'S'
    [0x3F,0x2D,0x0C,0x0C,0x0C,0x0C,0x1E,0x00], // 0x54 'T'
    [0x33,0x33,0x33,0x33,0x33,0x33,0x3F,0x00], // 0x55 'U'
    [0x33,0x33,0x33,0x33,0x33,0x1E,0x0C,0x00], // 0x56 'V'
    [0x63,0x63,0x63,0x6B,0x7F,0x77,0x63,0x00], // 0x57 'W'
    [0x63,0x63,0x36,0x1C,0x1C,0x36,0x63,0x00], // 0x58 'X'
    [0x33,0x33,0x33,0x1E,0x0C,0x0C,0x1E,0x00], // 0x59 'Y'
    [0x7F,0x63,0x31,0x18,0x4C,0x66,0x7F,0x00], // 0x5A 'Z'
    [0x1E,0x06,0x06,0x06,0x06,0x06,0x1E,0x00], // 0x5B '['
    [0x03,0x06,0x0C,0x18,0x30,0x60,0x40,0x00], // 0x5C '\'
    [0x1E,0x18,0x18,0x18,0x18,0x18,0x1E,0x00], // 0x5D ']'
    [0x08,0x1C,0x36,0x63,0x00,0x00,0x00,0x00], // 0x5E '^'
    [0x00,0x00,0x00,0x00,0x00,0x00,0x00,0xFF], // 0x5F '_'
    [0x0C,0x0C,0x18,0x00,0x00,0x00,0x00,0x00], // 0x60 '`'
    [0x00,0x00,0x1E,0x30,0x3E,0x33,0x6E,0x00], // 0x61 'a'
    [0x07,0x06,0x06,0x3E,0x66,0x66,0x3B,0x00], // 0x62 'b'
    [0x00,0x00,0x1E,0x33,0x03,0x33,0x1E,0x00], // 0x63 'c'
    [0x38,0x30,0x30,0x3E,0x33,0x33,0x6E,0x00], // 0x64 'd'
    [0x00,0x00,0x1E,0x33,0x3F,0x03,0x1E,0x00], // 0x65 'e'
    [0x1C,0x36,0x06,0x0F,0x06,0x06,0x0F,0x00], // 0x66 'f'
    [0x00,0x00,0x6E,0x33,0x33,0x3E,0x30,0x1F], // 0x67 'g'
    [0x07,0x06,0x36,0x6E,0x66,0x66,0x67,0x00], // 0x68 'h'
    [0x0C,0x00,0x0E,0x0C,0x0C,0x0C,0x1E,0x00], // 0x69 'i'
    [0x30,0x00,0x30,0x30,0x30,0x33,0x33,0x1E], // 0x6A 'j'
    [0x07,0x06,0x66,0x36,0x1E,0x36,0x67,0x00], // 0x6B 'k'
    [0x0E,0x0C,0x0C,0x0C,0x0C,0x0C,0x1E,0x00], // 0x6C 'l'
    [0x00,0x00,0x33,0x7F,0x7F,0x6B,0x63,0x00], // 0x6D 'm'
    [0x00,0x00,0x1F,0x33,0x33,0x33,0x33,0x00], // 0x6E 'n'
    [0x00,0x00,0x1E,0x33,0x33,0x33,0x1E,0x00], // 0x6F 'o'
    [0x00,0x00,0x3B,0x66,0x66,0x3E,0x06,0x0F], // 0x70 'p'
    [0x00,0x00,0x6E,0x33,0x33,0x3E,0x30,0x78], // 0x71 'q'
    [0x00,0x00,0x3B,0x6E,0x66,0x06,0x0F,0x00], // 0x72 'r'
    [0x00,0x00,0x3E,0x03,0x1E,0x30,0x1F,0x00], // 0x73 's'
    [0x08,0x0C,0x3E,0x0C,0x0C,0x2C,0x18,0x00], // 0x74 't'
    [0x00,0x00,0x33,0x33,0x33,0x33,0x6E,0x00], // 0x75 'u'
    [0x00,0x00,0x33,0x33,0x33,0x1E,0x0C,0x00], // 0x76 'v'
    [0x00,0x00,0x63,0x6B,0x7F,0x7F,0x36,0x00], // 0x77 'w'
    [0x00,0x00,0x63,0x36,0x1C,0x36,0x63,0x00], // 0x78 'x'
    [0x00,0x00,0x33,0x33,0x33,0x3E,0x30,0x1F], // 0x79 'y'
    [0x00,0x00,0x3F,0x19,0x0C,0x26,0x3F,0x00], // 0x7A 'z'
    [0x38,0x0C,0x0C,0x07,0x0C,0x0C,0x38,0x00], // 0x7B '{'
    [0x18,0x18,0x18,0x00,0x18,0x18,0x18,0x00], // 0x7C '|'
    [0x07,0x0C,0x0C,0x38,0x0C,0x0C,0x07,0x00], // 0x7D '}'
    [0x6E,0x3B,0x00,0x00,0x00,0x00,0x00,0x00], // 0x7E '~'
    [0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00], // 0x7F
];

// ---------------------------------------------------------------------------
// Drawing helpers (f32 math mirrors the C float operations)
// ---------------------------------------------------------------------------

fn clampf(v: f32, lo: f32, hi: f32) -> f32 {
    if v < lo {
        lo
    } else if v > hi {
        hi
    } else {
        v
    }
}

fn blend_at(rgb: &mut [u8], w: u32, h: u32, x: i32, y: i32, r: i32, g: i32, b: i32, alpha: f32) {
    if alpha <= 0.0 {
        return;
    }
    if x < 0 || y < 0 || x as u32 >= w || y as u32 >= h {
        return;
    }
    let alpha = clampf(alpha, 0.0, 1.0);
    let idx = ((y as usize) * (w as usize) + (x as usize)) * 3;
    if idx + 2 >= rgb.len() {
        return;
    }
    rgb[idx] = (rgb[idx] as f32 + (r as f32 - rgb[idx] as f32) * alpha) as u8;
    rgb[idx + 1] = (rgb[idx + 1] as f32 + (g as f32 - rgb[idx + 1] as f32) * alpha) as u8;
    rgb[idx + 2] = (rgb[idx + 2] as f32 + (b as f32 - rgb[idx + 2] as f32) * alpha) as u8;
}

#[allow(clippy::too_many_arguments)]
fn fill_rect(
    rgb: &mut [u8],
    w: u32,
    h: u32,
    x: i32,
    y: i32,
    rw: i32,
    rh: i32,
    r: i32,
    g: i32,
    b: i32,
    alpha: f32,
) {
    for yy in y..y + rh {
        for xx in x..x + rw {
            blend_at(rgb, w, h, xx, yy, r, g, b, alpha);
        }
    }
}

fn round_box_dist(px: f32, py: f32, hw: f32, hh: f32, radius: f32) -> f32 {
    let qx = px.abs() - hw + radius;
    let qy = py.abs() - hh + radius;
    let ax = if qx > 0.0 { qx } else { 0.0 };
    let ay = if qy > 0.0 { qy } else { 0.0 };
    let outside = (ax * ax + ay * ay).sqrt();
    let inside = qx.max(qy).min(0.0);
    outside + inside - radius
}

#[allow(clippy::too_many_arguments)]
fn fill_round_box(
    rgb: &mut [u8],
    w: u32,
    h: u32,
    cx: f32,
    cy: f32,
    hw: f32,
    hh: f32,
    radius: f32,
    r: i32,
    g: i32,
    b: i32,
    alpha: f32,
) {
    let x0 = (cx - hw).floor() as i32 - 1;
    let y0 = (cy - hh).floor() as i32 - 1;
    let x1 = (cx + hw).ceil() as i32 + 1;
    let y1 = (cy + hh).ceil() as i32 + 1;
    for y in y0..=y1 {
        for x in x0..=x1 {
            let d = round_box_dist(x as f32 + 0.5 - cx, y as f32 + 0.5 - cy, hw, hh, radius);
            blend_at(rgb, w, h, x, y, r, g, b, clampf(0.5 - d, 0.0, 1.0) * alpha);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn stroke_round_box(
    rgb: &mut [u8],
    w: u32,
    h: u32,
    cx: f32,
    cy: f32,
    hw: f32,
    hh: f32,
    radius: f32,
    thickness: f32,
    r: i32,
    g: i32,
    b: i32,
    alpha: f32,
) {
    let half = thickness * 0.5;
    let x0 = (cx - hw - half).floor() as i32 - 2;
    let y0 = (cy - hh - half).floor() as i32 - 2;
    let x1 = (cx + hw + half).ceil() as i32 + 2;
    let y1 = (cy + hh + half).ceil() as i32 + 2;
    for y in y0..=y1 {
        for x in x0..=x1 {
            let d = round_box_dist(x as f32 + 0.5 - cx, y as f32 + 0.5 - cy, hw, hh, radius);
            let coverage = clampf(half + 0.5 - d.abs(), 0.0, 1.0);
            blend_at(rgb, w, h, x, y, r, g, b, coverage * alpha);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_segment(
    rgb: &mut [u8],
    w: u32,
    h: u32,
    x0: f32,
    y0: f32,
    x1: f32,
    y1: f32,
    thickness: f32,
    r: i32,
    g: i32,
    b: i32,
    alpha: f32,
) {
    let dx = x1 - x0;
    let dy = y1 - y0;
    let len2 = dx * dx + dy * dy;
    let half = thickness * 0.5;
    if len2 <= 0.0 {
        return;
    }
    let bx0 = x0.min(x1).floor() as i32 - half as i32 - 2;
    let by0 = y0.min(y1).floor() as i32 - half as i32 - 2;
    let bx1 = x0.max(x1).ceil() as i32 + half as i32 + 2;
    let by1 = y0.max(y1).ceil() as i32 + half as i32 + 2;
    for y in by0..=by1 {
        for x in bx0..=bx1 {
            let px = x as f32 + 0.5 - x0;
            let py = y as f32 + 0.5 - y0;
            let t = clampf((px * dx + py * dy) / len2, 0.0, 1.0);
            let ex = px - dx * t;
            let ey = py - dy * t;
            let dist = (ex * ex + ey * ey).sqrt();
            blend_at(
                rgb,
                w,
                h,
                x,
                y,
                r,
                g,
                b,
                clampf(half + 0.5 - dist, 0.0, 1.0) * alpha,
            );
        }
    }
}

fn text_width(text: &str, scale: i32, tracking: i32) -> i32 {
    let len = text.len() as i32;
    if len <= 0 {
        return 0;
    }
    len * 8 * scale + (len - 1) * tracking
}

#[allow(clippy::too_many_arguments)]
fn draw_text(
    rgb: &mut [u8],
    w: u32,
    h: u32,
    x: f32,
    y: f32,
    scale: i32,
    tracking: i32,
    text: &str,
    r: i32,
    g: i32,
    b: i32,
    alpha: f32,
) {
    let mut pen_x = x.round() as i32;
    let pen_y = y.round() as i32;
    for &byte in text.as_bytes() {
        let glyph = if byte > 127 { b'?' } else { byte };
        let bitmap = &FONT8X8_BASIC[glyph as usize];
        for (row, &bits) in bitmap.iter().enumerate() {
            if bits == 0 {
                continue;
            }
            for col in 0..8 {
                if bits & (1 << col) == 0 {
                    continue;
                }
                fill_rect(
                    rgb,
                    w,
                    h,
                    pen_x + col * scale,
                    pen_y + row as i32 * scale,
                    scale,
                    scale,
                    r,
                    g,
                    b,
                    alpha,
                );
            }
        }
        pen_x += 8 * scale + tracking;
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_text_shadow(
    rgb: &mut [u8],
    w: u32,
    h: u32,
    x: f32,
    y: f32,
    scale: i32,
    tracking: i32,
    text: &str,
    offset: f32,
    alpha: f32,
) {
    draw_text(
        rgb,
        w,
        h,
        x + offset,
        y + offset,
        scale,
        tracking,
        text,
        0,
        0,
        0,
        alpha,
    );
}

// ---------------------------------------------------------------------------
// Background / grid / layout
// ---------------------------------------------------------------------------

fn draw_background(rgb: &mut [u8], w: u32, h: u32) {
    let cx = w as f32 * 0.5;
    let cy = h as f32 * 0.42;
    let inv_w = 1.0 / (if w > 1 { w - 1 } else { 1 }) as f32;
    let inv_h = 1.0 / (if h > 1 { h - 1 } else { 1 }) as f32;

    for y in 0..h {
        let ty = y as f32 * inv_h;
        for x in 0..w {
            let tx = x as f32 * inv_w;
            let m = 0.72 * ty + 0.28 * (1.0 - tx);
            let mut r = 7.0 + 9.0 * m;
            let mut g = 11.0 + 13.0 * m;
            let mut b = 20.0 + 20.0 * m;
            let gx = (x as f32 - cx) / (0.42 * w as f32);
            let gy = (y as f32 - cy) / (0.55 * h as f32);
            let d2 = gx * gx + gy * gy;
            let vx = (x as f32 - cx) / (0.62 * w as f32);
            let vy = (y as f32 - h as f32 * 0.5) / (0.62 * h as f32);
            let vignette = 1.0 - 0.22 * (vx * vx + vy * vy).min(1.0);

            if d2 < 1.0 {
                let k = 1.0 - d2;
                let a = 0.07 * k * k;
                r += (30.0 - r) * a;
                g += (120.0 - g) * a;
                b += (150.0 - b) * a;
            }

            let idx = ((y as usize) * (w as usize) + (x as usize)) * 3;
            rgb[idx] = clampf(r * vignette, 0.0, 255.0) as u8;
            rgb[idx + 1] = clampf(g * vignette, 0.0, 255.0) as u8;
            rgb[idx + 2] = clampf(b * vignette, 0.0, 255.0) as u8;
        }
    }
}

fn draw_grid(rgb: &mut [u8], w: u32, h: u32) {
    let s = h as f32 / 1080.0;
    let mut step = (80.0 * s).round() as u32;
    if step < 24 {
        step = 24;
    }

    let mut row = 0u32;
    let mut y = 0u32;
    while y < h {
        let alpha = if row % 3 == 0 { 0.075 } else { 0.035 };
        for x in 0..w {
            blend_at(rgb, w, h, x as i32, y as i32, 148, 163, 184, alpha);
        }
        y += step;
        row += 1;
    }
    let mut col = 0u32;
    let mut x = 0u32;
    while x < w {
        let alpha = if col % 3 == 0 { 0.075 } else { 0.035 };
        for y in 0..h {
            blend_at(rgb, w, h, x as i32, y as i32, 148, 163, 184, alpha);
        }
        x += step;
        col += 1;
    }
}

fn draw_layout(rgb: &mut [u8], w: u32, h: u32) {
    let s = h as f32 / 1080.0;
    let cx = w as f32 * 0.5;
    let title = "NO HDMI SIGNAL";
    let subtitle = "Waiting for console / input...";
    let footer = "EVERLIVE  |  USERSPACE VFIO ENGINE";

    // ---- wordmark ----
    let mut mark_scale = (22.0 * s / 8.0).round() as i32;
    if mark_scale < 1 {
        mark_scale = 1;
    }
    let mark_track = (4.0 * s).round() as i32;
    let mark_w = text_width("EVERLIVE", mark_scale, mark_track);
    let mark_y = 0.20 * h as f32;
    draw_text(
        rgb,
        w,
        h,
        cx - mark_w as f32 * 0.5,
        mark_y,
        mark_scale,
        mark_track,
        "EVERLIVE",
        34,
        211,
        238,
        0.92,
    );

    let bar_w = 64.0 * s;
    let bar_h = 2.0f32.max(3.0 * s);
    let bar_y = mark_y + (8 * mark_scale) as f32 + 18.0 * s;
    fill_rect(
        rgb,
        w,
        h,
        (cx - bar_w * 0.5).round() as i32,
        bar_y.round() as i32,
        bar_w.round() as i32,
        bar_h.round() as i32,
        34,
        211,
        238,
        0.55,
    );

    // ---- monitor icon ----
    let mut icon_w = 520.0 * s;
    if icon_w > 0.60 * w as f32 {
        icon_w = 0.60 * w as f32;
    }
    let icon_h = icon_w * 0.58;
    let radius = 6.0f32.max(18.0 * s);
    let stroke = 3.0f32.max(6.0 * s);
    let icon_cy = bar_y + bar_h + 42.0 * s + icon_h * 0.5;

    fill_round_box(
        rgb,
        w,
        h,
        cx,
        icon_cy,
        icon_w * 0.5,
        icon_h * 0.5,
        radius,
        10,
        17,
        28,
        0.60,
    );
    stroke_round_box(
        rgb,
        w,
        h,
        cx,
        icon_cy,
        icon_w * 0.5,
        icon_h * 0.5,
        radius,
        stroke,
        56,
        189,
        248,
        0.85,
    );

    // stand
    draw_segment(
        rgb,
        w,
        h,
        cx,
        icon_cy + icon_h * 0.5,
        cx,
        icon_cy + icon_h * 0.5 + 26.0 * s,
        stroke * 0.9,
        56,
        189,
        248,
        0.75,
    );
    draw_segment(
        rgb,
        w,
        h,
        cx - icon_w * 0.16,
        icon_cy + icon_h * 0.5 + 26.0 * s,
        cx + icon_w * 0.16,
        icon_cy + icon_h * 0.5 + 26.0 * s,
        stroke,
        56,
        189,
        248,
        0.75,
    );

    // slash
    draw_segment(
        rgb,
        w,
        h,
        cx - icon_w * 0.40,
        icon_cy - icon_h * 0.33,
        cx + icon_w * 0.40,
        icon_cy + icon_h * 0.33,
        stroke * 2.4,
        8,
        11,
        18,
        0.70,
    );
    draw_segment(
        rgb,
        w,
        h,
        cx - icon_w * 0.40,
        icon_cy - icon_h * 0.33,
        cx + icon_w * 0.40,
        icon_cy + icon_h * 0.33,
        stroke * 1.35,
        248,
        113,
        113,
        0.95,
    );

    // ---- headline ----
    let mut title_scale = (72.0 * s / 8.0).round() as i32;
    if title_scale < 1 {
        title_scale = 1;
    }
    let title_track = (2.0 * s).round() as i32;
    let title_w = text_width(title, title_scale, title_track);
    let title_y = icon_cy + icon_h * 0.5 + 26.0 * s + 44.0 * s;

    draw_text_shadow(
        rgb,
        w,
        h,
        cx - title_w as f32 * 0.5,
        title_y,
        title_scale,
        title_track,
        title,
        2.0f32.max(3.0 * s),
        0.55,
    );
    draw_text(
        rgb,
        w,
        h,
        cx - title_w as f32 * 0.5,
        title_y,
        title_scale,
        title_track,
        title,
        226,
        232,
        240,
        1.0,
    );

    // ---- subtitle ----
    let mut sub_scale = (26.0 * s / 8.0).round() as i32;
    if sub_scale < 1 {
        sub_scale = 1;
    }
    let sub_track = (1.0 * s).round() as i32;
    let sub_w = text_width(subtitle, sub_scale, sub_track);
    let sub_y = title_y + (8 * title_scale) as f32 + 20.0 * s;
    draw_text(
        rgb,
        w,
        h,
        cx - sub_w as f32 * 0.5,
        sub_y,
        sub_scale,
        sub_track,
        subtitle,
        100,
        116,
        139,
        1.0,
    );

    // ---- footer ----
    let foot_scale = 2;
    let foot_track = (2.0 * s).round() as i32;
    let foot_w = text_width(footer, foot_scale, foot_track);
    let foot_y = h as f32 - 46.0 * s;
    draw_text(
        rgb,
        w,
        h,
        cx - foot_w as f32 * 0.5,
        foot_y,
        foot_scale,
        foot_track,
        footer,
        51,
        65,
        85,
        0.9,
    );
}

// ---------------------------------------------------------------------------
// BT.601 limited-range RGB -> YUYV conversion
// ---------------------------------------------------------------------------

fn y_bt601(r: i32, g: i32, b: i32) -> u8 {
    let v = 16 + (66 * r + 129 * g + 25 * b + 128) / 256;
    v.clamp(16, 235) as u8
}

fn u_bt601(r: i32, g: i32, b: i32) -> u8 {
    let v = 128 + (-38 * r - 74 * g + 112 * b + 128) / 256;
    v.clamp(16, 240) as u8
}

fn v_bt601(r: i32, g: i32, b: i32) -> u8 {
    let v = 128 + (112 * r - 94 * g - 18 * b + 128) / 256;
    v.clamp(16, 240) as u8
}

fn rgb_to_yuyv(rgb: &[u8], yuyv: &mut [u8], w: u32, h: u32) {
    for y in 0..h {
        let src_row = (y as usize) * (w as usize) * 3;
        let dst_row = (y as usize) * (w as usize) * 2;
        let mut x = 0usize;
        while x < w as usize {
            let p0 = src_row + x * 3;
            let p1 = p0 + 3;
            let r = (rgb[p0] as i32 + rgb[p1] as i32 + 1) / 2;
            let g = (rgb[p0 + 1] as i32 + rgb[p1 + 1] as i32 + 1) / 2;
            let b = (rgb[p0 + 2] as i32 + rgb[p1 + 2] as i32 + 1) / 2;

            let d = dst_row + x * 2;
            yuyv[d] = y_bt601(rgb[p0] as i32, rgb[p0 + 1] as i32, rgb[p0 + 2] as i32);
            yuyv[d + 1] = u_bt601(r, g, b);
            yuyv[d + 2] = y_bt601(rgb[p1] as i32, rgb[p1 + 1] as i32, rgb[p1 + 2] as i32);
            yuyv[d + 3] = v_bt601(r, g, b);
            x += 2;
        }
    }
}

fn generate(yuyv: &mut [u8], w: u32, h: u32) -> Result<(), i32> {
    let rgb_size = (w as usize) * (h as usize) * 3;
    let mut rgb = vec![0u8; rgb_size];
    draw_background(&mut rgb, w, h);
    draw_grid(&mut rgb, w, h);
    draw_layout(&mut rgb, w, h);
    rgb_to_yuyv(&rgb, yuyv, w, h);
    Ok(())
}

// ---------------------------------------------------------------------------
// Public API
// ---------------------------------------------------------------------------

pub struct NoSignal {
    inner: Mutex<NoSignalInner>,
}

struct NoSignalInner {
    pixels: Option<Vec<u8>>,
    width: u32,
    height: u32,
    generation: u64,
}

impl NoSignal {
    pub fn new() -> Self {
        NoSignal {
            inner: Mutex::new(NoSignalInner {
                pixels: None,
                width: 0,
                height: 0,
                generation: 0,
            }),
        }
    }

    /// (Re)generate the standby frame for a geometry.
    /// Returns Ok(()) on success, Err(-EINVAL) for unusable geometry.
    pub fn ensure(&self, width: u32, height: u32) -> Result<(), i32> {
        if width < 16
            || height < 16
            || (width & 1) != 0
            || width > NS_MAX_WIDTH
            || height > NS_MAX_HEIGHT
        {
            return Err(-libc::EINVAL);
        }
        let mut inner = self.inner.lock().unwrap();
        if inner.pixels.is_some() && inner.width == width && inner.height == height {
            return Ok(());
        }
        let bytes = (width as usize) * (height as usize) * 2;
        let mut pixels = vec![0u8; bytes];
        generate(&mut pixels, width, height)?;
        inner.pixels = Some(pixels);
        inner.width = width;
        inner.height = height;
        inner.generation += 1;
        Ok(())
    }

    /// C `everlive_no_signal_destroy`: free the pixel buffer and reset the
    /// geometry (generation is left untouched, like C).
    pub fn destroy(&self) {
        let mut inner = self.inner.lock().unwrap();
        inner.pixels = None;
        inner.width = 0;
        inner.height = 0;
    }

    /// Borrow the current immutable YUYV frame.
    pub fn with_frame<R>(&self, f: impl FnOnce(&[u8]) -> R) -> Option<R> {
        let inner = self.inner.lock().unwrap();
        inner.pixels.as_deref().map(f)
    }

    pub fn width(&self) -> u32 {
        self.inner.lock().unwrap().width
    }

    pub fn height(&self) -> u32 {
        self.inner.lock().unwrap().height
    }

    pub fn generation(&self) -> u64 {
        self.inner.lock().unwrap().generation
    }
}

impl Default for NoSignal {
    fn default() -> Self {
        Self::new()
    }
}
