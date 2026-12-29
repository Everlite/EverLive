// SPDX-License-Identifier: GPL-2.0-only
//! YUY2 frame conversion for the virtual camera.
//!
//! Port of the conversion half of `everlive_v4l2_state.c`
//! (`calc_bytesperline`, `calc_sizeimage`, `yuv_to_rgb`, `convert_yuy2_frame`).
//!
//! Hardening note (deliberate deviation from C): the C original trusts the
//! published frame geometry and can read past the source slot when a publisher
//! advertises a width < 2 (the clamp `src_w = max_w` then enlarges the read
//! window beyond the validated `frame_bytes`). The Rust port takes the source
//! buffer length and refuses to convert (black frame) when the clamped source
//! geometry would exceed it. For every well-formed publisher the behaviour is
//! byte-identical to C.

use super::abi::*;
use super::card::V4l2Card;

pub fn calc_bytesperline(w: u32, pixfmt: u32) -> u32 {
    if pixfmt == V4L2_PIX_FMT_YUYV || pixfmt == V4L2_PIX_FMT_UYVY {
        return w.wrapping_mul(2);
    }
    if pixfmt == V4L2_PIX_FMT_NV12 || pixfmt == V4L2_PIX_FMT_YUV420 {
        return w;
    }
    if pixfmt == V4L2_PIX_FMT_RGB24 || pixfmt == V4L2_PIX_FMT_BGR24 {
        return w.wrapping_mul(3);
    }
    w.wrapping_mul(4)
}

pub fn calc_sizeimage(w: u32, h: u32, pixfmt: u32) -> u32 {
    if pixfmt == V4L2_PIX_FMT_YUYV || pixfmt == V4L2_PIX_FMT_UYVY {
        return w.wrapping_mul(h).wrapping_mul(2);
    }
    if pixfmt == V4L2_PIX_FMT_NV12 || pixfmt == V4L2_PIX_FMT_YUV420 {
        return w.wrapping_mul(h).wrapping_mul(3) / 2;
    }
    if pixfmt == V4L2_PIX_FMT_RGB24 || pixfmt == V4L2_PIX_FMT_BGR24 {
        return w.wrapping_mul(h).wrapping_mul(3);
    }
    w.wrapping_mul(h).wrapping_mul(4)
}

fn clamp_byte(v: i32) -> u8 {
    if v < 0 {
        0
    } else if v > 255 {
        255
    } else {
        v as u8
    }
}

fn yuv_to_rgb(y: i32, u: i32, v: i32) -> (u8, u8, u8) {
    let mut c = y - 16;
    let d = u - 128;
    let e = v - 128;
    if c < 0 {
        c = 0;
    }
    (
        clamp_byte((298 * c + 459 * e + 128) >> 8),
        clamp_byte((298 * c - 55 * d - 136 * e + 128) >> 8),
        clamp_byte((298 * c + 541 * d + 128) >> 8),
    )
}

/// Convert one YUY2 source frame into `dst` in the requested pixel format.
///
/// * `src` may be null/empty — the destination is zeroed (black frame).
/// * `src_len` is the number of readable bytes at `src` (see the hardening
///   note in the module docs).
/// * If `dst` is too small for the requested geometry the function returns
///   without touching it, exactly like the C original.
///
/// # SAFETY
/// `src` (when non-null) must be readable for `src_len` bytes and `dst` must
/// be writable for `dst_max` bytes. Both are validated by the callers against
/// the frame-store layout / buffer allocation sizes.
#[allow(clippy::too_many_arguments)]
pub unsafe fn convert_yuy2_frame(
    card: &V4l2Card,
    src: *const u8,
    src_len: usize,
    src_w: u32,
    src_h: u32,
    dst: *mut u8,
    dst_max: usize,
    dst_w: u32,
    dst_h: u32,
    pixfmt: u32,
) {
    let max_w = if card.max_width >= 2 {
        card.max_width
    } else {
        1920
    };
    let max_h = if card.max_height >= 2 {
        card.max_height
    } else {
        1080
    };

    let mut src_w = src_w;
    let mut src_h = src_h;
    let mut dst_w = dst_w;
    let mut dst_h = dst_h;

    if src_w < 2 || src_w > max_w {
        src_w = max_w;
    }
    if src_h < 2 || src_h > max_h {
        src_h = max_h;
    }
    src_w &= !1; // YUV 4:2:2 requires an even width
    src_h &= !1;
    dst_w &= !1;
    dst_h &= !1;

    let needed = calc_sizeimage(dst_w, dst_h, pixfmt) as usize;
    if dst.is_null() || dst_max < needed {
        return;
    }

    // Hardening: never read past the validated source buffer. Well-formed
    // publishers always satisfy src_w * src_h * 2 == src_len.
    let src_need = (src_w as u64) * (src_h as u64) * 2;
    if !src.is_null() && src_need > src_len as u64 {
        // SAFETY: dst is writable for `needed` bytes (checked above).
        unsafe { std::ptr::write_bytes(dst, 0, needed) };
        return;
    }

    if src.is_null() {
        // SAFETY: dst is writable for `needed` bytes (checked above).
        unsafe { std::ptr::write_bytes(dst, 0, needed) };
        return;
    }

    // From here on the source geometry is validated: every row read stays
    // within src_w * src_h * 2 <= src_len bytes.
    if pixfmt == V4L2_PIX_FMT_YUYV {
        if dst_w == src_w && dst_h == src_h {
            // SAFETY: both regions are `needed` bytes; src validated above.
            unsafe { std::ptr::copy_nonoverlapping(src, dst, needed) };
            return;
        }
        for y in 0..dst_h {
            let sy = (y as u64 * src_h as u64) / dst_h as u64;
            // SAFETY: row offsets bounded by the validated source geometry.
            unsafe {
                let srow = src.add((sy as usize) * (src_w as usize) * 2);
                let drow = dst.add((y as usize) * (dst_w as usize) * 2);
                let mut x = 0;
                while x < dst_w {
                    let sx = ((x as u64 * src_w as u64) / dst_w as u64) & !1;
                    std::ptr::copy_nonoverlapping(
                        srow.add((sx as usize) * 2),
                        drow.add((x as usize) * 2),
                        4,
                    );
                    x += 2;
                }
            }
        }
        return;
    }

    if pixfmt == V4L2_PIX_FMT_UYVY {
        for y in 0..dst_h {
            let sy = (y as u64 * src_h as u64) / dst_h as u64;
            // SAFETY: row offsets bounded by the validated source geometry.
            unsafe {
                let srow = src.add((sy as usize) * (src_w as usize) * 2);
                let drow = dst.add((y as usize) * (dst_w as usize) * 2);
                let mut x = 0;
                while x < dst_w {
                    let sx = ((x as u64 * src_w as u64) / dst_w as u64) & !1;
                    let p = srow.add((sx as usize) * 2);
                    *drow.add((x * 2) as usize) = *p.add(1);
                    *drow.add((x * 2 + 1) as usize) = *p;
                    *drow.add((x * 2 + 2) as usize) = *p.add(3);
                    *drow.add((x * 2 + 3) as usize) = *p.add(2);
                    x += 2;
                }
            }
        }
        return;
    }

    if pixfmt == V4L2_PIX_FMT_YUV420 || pixfmt == V4L2_PIX_FMT_NV12 {
        let y_size = (dst_w as usize) * (dst_h as usize);
        // SAFETY: dst has `needed` >= y_size * 3 / 2 bytes; plane pointers
        // stay inside that region for even dst_w/dst_h.
        unsafe {
            let y_plane = dst;
            let u_plane = dst.add(y_size);
            let v_plane = dst.add(y_size + y_size / 4);

            for y in 0..dst_h {
                let sy = (y as u64 * src_h as u64) / dst_h as u64;
                let srow = src.add((sy as usize) * (src_w as usize) * 2);
                let yd = y_plane.add((y as usize) * (dst_w as usize));
                let even_y = (y & 1) == 0;

                let mut x = 0;
                while x < dst_w {
                    let sx = ((x as u64 * src_w as u64) / dst_w as u64) & !1;
                    let p = srow.add((sx as usize) * 2);
                    *yd.add(x as usize) = *p;
                    *yd.add((x + 1) as usize) = *p.add(2);
                    if even_y {
                        if pixfmt == V4L2_PIX_FMT_NV12 {
                            let uv = u_plane.add((y as usize / 2) * (dst_w as usize) + x as usize);
                            *uv = *p.add(1);
                            *uv.add(1) = *p.add(3);
                        } else {
                            *u_plane
                                .add((y as usize / 2) * (dst_w as usize / 2) + (x as usize / 2)) =
                                *p.add(1);
                            *v_plane
                                .add((y as usize / 2) * (dst_w as usize / 2) + (x as usize / 2)) =
                                *p.add(3);
                        }
                    }
                    x += 2;
                }
            }
        }
        return;
    }

    if pixfmt == V4L2_PIX_FMT_RGB24 || pixfmt == V4L2_PIX_FMT_BGR24 {
        let bgr = pixfmt == V4L2_PIX_FMT_BGR24;
        for y in 0..dst_h {
            let sy = (y as u64 * src_h as u64) / dst_h as u64;
            // SAFETY: row offsets bounded by the validated source geometry.
            unsafe {
                let srow = src.add((sy as usize) * (src_w as usize) * 2);
                let drow = dst.add((y as usize) * (dst_w as usize) * 3);
                let mut x = 0;
                while x < dst_w {
                    let sx = ((x as u64 * src_w as u64) / dst_w as u64) & !1;
                    let p = srow.add((sx as usize) * 2);
                    let (r0, g0, b0) = yuv_to_rgb(*p as i32, *p.add(1) as i32, *p.add(3) as i32);
                    let (r1, g1, b1) =
                        yuv_to_rgb(*p.add(2) as i32, *p.add(1) as i32, *p.add(3) as i32);
                    if bgr {
                        *drow.add((x * 3) as usize) = b0;
                        *drow.add((x * 3 + 1) as usize) = g0;
                        *drow.add((x * 3 + 2) as usize) = r0;
                        *drow.add(((x + 1) * 3) as usize) = b1;
                        *drow.add(((x + 1) * 3 + 1) as usize) = g1;
                        *drow.add(((x + 1) * 3 + 2) as usize) = r1;
                    } else {
                        *drow.add((x * 3) as usize) = r0;
                        *drow.add((x * 3 + 1) as usize) = g0;
                        *drow.add((x * 3 + 2) as usize) = b0;
                        *drow.add(((x + 1) * 3) as usize) = r1;
                        *drow.add(((x + 1) * 3 + 1) as usize) = g1;
                        *drow.add(((x + 1) * 3 + 2) as usize) = b1;
                    }
                    x += 2;
                }
            }
        }
        return;
    }

    if pixfmt == V4L2_PIX_FMT_XBGR32 || pixfmt == V4L2_PIX_FMT_BGR32 {
        for y in 0..dst_h {
            let sy = (y as u64 * src_h as u64) / dst_h as u64;
            // SAFETY: row offsets bounded by the validated source geometry.
            unsafe {
                let srow = src.add((sy as usize) * (src_w as usize) * 2);
                let drow = dst.add((y as usize) * (dst_w as usize) * 4);
                let mut x = 0;
                while x < dst_w {
                    let sx = ((x as u64 * src_w as u64) / dst_w as u64) & !1;
                    let p = srow.add((sx as usize) * 2);
                    let (r0, g0, b0) = yuv_to_rgb(*p as i32, *p.add(1) as i32, *p.add(3) as i32);
                    let (r1, g1, b1) =
                        yuv_to_rgb(*p.add(2) as i32, *p.add(1) as i32, *p.add(3) as i32);
                    *drow.add((x * 4) as usize) = b0;
                    *drow.add((x * 4 + 1) as usize) = g0;
                    *drow.add((x * 4 + 2) as usize) = r0;
                    *drow.add((x * 4 + 3) as usize) = 255;
                    *drow.add(((x + 1) * 4) as usize) = b1;
                    *drow.add(((x + 1) * 4 + 1) as usize) = g1;
                    *drow.add(((x + 1) * 4 + 2) as usize) = r1;
                    *drow.add(((x + 1) * 4 + 3) as usize) = 255;
                    x += 2;
                }
            }
        }
    }
}
