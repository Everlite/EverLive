// SPDX-License-Identifier: GPL-2.0-only
//! Port of `tests/test_frame_convert.c`.
//!
//! The C original passes NULL pointers to prove they do not crash; in the
//! Rust port null pointers are unrepresentable in the safe slice API, so
//! those cases are covered by the degenerate-geometry early returns (which
//! must leave the destination untouched, exactly like the C odd-width
//! cases).

use everlive_core::frame::{yuy2_to_rgb, yuy2_to_rgb_scaled};

#[test]
fn yuy2_to_rgb_pure_colors() {
    // Black: Y=0, U=128, V=128
    let black_yuy2 = [0u8, 128, 0, 128];
    let mut black_rgb = [0u8; 6];
    yuy2_to_rgb(&black_yuy2, &mut black_rgb, 2, 1);
    assert_eq!(&black_rgb[0..3], &[0, 0, 0]);
    assert_eq!(&black_rgb[3..6], &[0, 0, 0]);

    // White: Y=255, U=128, V=128
    let white_yuy2 = [255u8, 128, 255, 128];
    let mut white_rgb = [0u8; 6];
    yuy2_to_rgb(&white_yuy2, &mut white_rgb, 2, 1);
    assert_eq!(&white_rgb[0..3], &[255, 255, 255]);
    assert_eq!(&white_rgb[3..6], &[255, 255, 255]);

    // Red: Y=81, U=90, V=240 — red component must dominate
    let red_yuy2 = [81u8, 90, 81, 240];
    let mut red_rgb = [0u8; 6];
    yuy2_to_rgb(&red_yuy2, &mut red_rgb, 2, 1);
    assert!(red_rgb[0] > 200);
    assert!(red_rgb[1] < 100);
    assert!(red_rgb[2] < 100);
}

#[test]
fn yuy2_to_rgb_scaled_downscale() {
    let src_w = 1920usize;
    let src_h = 1080usize;
    let dst_w = 960usize;
    let dst_h = 540usize;

    let mut src = vec![0u8; src_w * src_h * 2];
    let mut dst = vec![0u8; dst_w * dst_h * 3];

    // Alternating pattern
    for i in (0..src_w * src_h * 2).step_by(4) {
        src[i] = 128; // Y0
        src[i + 1] = 64; // U
        src[i + 2] = 200; // Y1
        src[i + 3] = 192; // V
    }

    yuy2_to_rgb_scaled(
        &src,
        &mut dst,
        src_w as i32,
        src_h as i32,
        dst_w as i32,
        dst_h as i32,
    );

    assert!(dst.iter().any(|&b| b > 0), "scaled output must be non-zero");
}

#[test]
fn invalid_parameters_leave_dst_untouched() {
    let buf = [0u8; 16];
    let mut dst = [0xAAu8; 12];

    // Degenerate geometry: no-ops (the C NULL-pointer cases are
    // unrepresentable in the safe API).
    yuy2_to_rgb(&buf, &mut dst, 0, 1);
    yuy2_to_rgb(&buf, &mut dst, 2, 0);
    yuy2_to_rgb(&buf, &mut dst, -2, 1);
    assert!(dst.iter().all(|&b| b == 0xAA));

    yuy2_to_rgb_scaled(&buf, &mut dst, 0, 4, 2, 2);
    yuy2_to_rgb_scaled(&buf, &mut dst, 4, 0, 2, 2);
    yuy2_to_rgb_scaled(&buf, &mut dst, 4, 4, 0, 2);
    yuy2_to_rgb_scaled(&buf, &mut dst, 4, 4, 2, 0);
    assert!(dst.iter().all(|&b| b == 0xAA));

    // Undersized buffers must not be written either.
    let small_src = [0u8; 4];
    let mut small_dst = [0xAAu8; 12];
    yuy2_to_rgb(&small_src, &mut small_dst, 4, 4);
    assert!(small_dst.iter().all(|&b| b == 0xAA));

    // Odd width is not a valid YUY2 layout; the output must stay untouched.
    let odd_src = [0u8; 8];
    let mut odd_dst = [0xAAu8; 12];
    yuy2_to_rgb(&odd_src, &mut odd_dst, 3, 1);
    assert!(odd_dst.iter().all(|&b| b == 0xAA));

    let mut odd_dst = [0x55u8; 12];
    yuy2_to_rgb_scaled(&odd_src, &mut odd_dst, 3, 1, 2, 2);
    assert!(odd_dst.iter().all(|&b| b == 0x55));
}
