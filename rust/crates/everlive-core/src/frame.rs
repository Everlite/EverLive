// SPDX-License-Identifier: GPL-2.0-only
//! Pixel format conversions — Rust port of `tools/libeverlive-core/everlive_frame.c`.
//!
//! Fast fixed-point BT.601 YUY2 -> RGB888 conversion used by the preview and
//! capture paths. The C API takes raw pointers and validates them at runtime;
//! the Rust API takes slices, so null pointers are unrepresentable and the
//! remaining C edge cases (non-positive dimensions, odd width, undersized
//! buffers) map to early returns that leave the destination untouched.

/// Arithmetic right shift by 8 without relying on implementation-defined
/// behaviour for negative operands (mirrors the C `shift8`).
fn shift8(val: i32) -> i32 {
    if val >= 0 {
        val >> 8
    } else {
        -((-val + 255) >> 8)
    }
}

#[inline]
fn clamp_u8(val: i32) -> u8 {
    val.clamp(0, 255) as u8
}

/// Convert packed YUY2 (YUYV) 4:2:2 to packed 24-bit RGB (RGB888).
///
/// Mirrors `everlive_yuy2_to_rgb`: returns without touching `dst` when the
/// geometry is invalid (empty buffers, odd width) or the buffers are too
/// small for the requested frame.
pub fn yuy2_to_rgb(src: &[u8], dst: &mut [u8], width: i32, height: i32) {
    if width <= 0 || height <= 0 {
        return;
    }
    // YUY2 packs two pixels into each 4-byte macro-pixel, so an odd width
    // cannot be represented; reject it rather than desynchronising rows.
    if (width & 1) != 0 {
        return;
    }
    let total_pairs = (width as usize) * (height as usize) / 2;
    if src.len() < total_pairs * 4 || dst.len() < total_pairs * 6 {
        return;
    }

    let mut s = 0usize;
    let mut d = 0usize;
    for _ in 0..total_pairs {
        let y0 = src[s] as i32;
        let u = src[s + 1] as i32 - 128;
        let y1 = src[s + 2] as i32;
        let v = src[s + 3] as i32 - 128;
        s += 4;

        let r_off = shift8(359 * v);
        let g_off = shift8(88 * u + 183 * v);
        let b_off = shift8(454 * u);

        // Pixel 0
        dst[d] = clamp_u8(y0 + r_off);
        dst[d + 1] = clamp_u8(y0 - g_off);
        dst[d + 2] = clamp_u8(y0 + b_off);
        // Pixel 1
        dst[d + 3] = clamp_u8(y1 + r_off);
        dst[d + 4] = clamp_u8(y1 - g_off);
        dst[d + 5] = clamp_u8(y1 + b_off);
        d += 6;
    }
}

/// Convert and downscale packed YUY2 to packed RGB888 using nearest-neighbour
/// point sampling (mirrors `everlive_yuy2_to_rgb_scaled`).
#[allow(clippy::too_many_arguments)]
pub fn yuy2_to_rgb_scaled(
    src: &[u8],
    dst: &mut [u8],
    src_w: i32,
    src_h: i32,
    dst_w: i32,
    dst_h: i32,
) {
    if src_w <= 0 || src_h <= 0 || dst_w <= 0 || dst_h <= 0 || (src_w & 1) != 0 {
        return;
    }
    let (src_w, src_h, dst_w, dst_h) = (
        src_w as usize,
        src_h as usize,
        dst_w as usize,
        dst_h as usize,
    );
    if src.len() < src_w * src_h * 2 || dst.len() < dst_w * dst_h * 3 {
        return;
    }

    // Fixed-point step in 16.16 format
    let step_x = ((src_w as u32) << 16) / (dst_w as u32);
    let step_y = ((src_h as u32) << 16) / (dst_h as u32);

    let mut src_y_fp: u32 = 0;
    for dy in 0..dst_h {
        let mut sy = (src_y_fp >> 16) as usize;
        if sy >= src_h {
            sy = src_h - 1;
        }
        src_y_fp = src_y_fp.wrapping_add(step_y);

        let row = &src[sy * src_w * 2..];
        let d_row = dy * dst_w * 3;
        let mut src_x_fp: u32 = 0;

        for dx in 0..dst_w {
            let mut sx = (src_x_fp >> 16) as usize;
            if sx >= src_w {
                sx = src_w - 1;
            }
            src_x_fp = src_x_fp.wrapping_add(step_x);

            // In YUY2, pair index is (sx & !1) * 2
            let pair_base = (sx & !1) * 2;
            let y = if (sx & 1) != 0 {
                row[pair_base + 2] as i32
            } else {
                row[pair_base] as i32
            };
            let u = row[pair_base + 1] as i32 - 128;
            let v = row[pair_base + 3] as i32 - 128;

            let r_off = shift8(359 * v);
            let g_off = shift8(88 * u + 183 * v);
            let b_off = shift8(454 * u);

            let d = d_row + dx * 3;
            dst[d] = clamp_u8(y + r_off);
            dst[d + 1] = clamp_u8(y - g_off);
            dst[d + 2] = clamp_u8(y + b_off);
        }
    }
}
