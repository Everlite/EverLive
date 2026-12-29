// SPDX-License-Identifier: GPL-2.0-only
//! Port of tests/test_nosignal.c — procedural YUYV standby frame tests.

use everlive_core::nosignal::*;

#[test]
fn test_ensure_valid_geometry() {
    let ns = NoSignal::new();
    assert!(ns.ensure(1920, 1080).is_ok());
    assert_eq!(ns.width(), 1920);
    assert_eq!(ns.height(), 1080);
    assert_eq!(ns.generation(), 1);
}

#[test]
fn test_ensure_cached() {
    let ns = NoSignal::new();
    assert!(ns.ensure(1280, 720).is_ok());
    assert_eq!(ns.generation(), 1);

    // Same geometry: no regeneration.
    assert!(ns.ensure(1280, 720).is_ok());
    assert_eq!(ns.generation(), 1);

    // Different geometry: regenerate.
    assert!(ns.ensure(1920, 1080).is_ok());
    assert_eq!(ns.generation(), 2);
}

#[test]
fn test_ensure_invalid_geometry() {
    let ns = NoSignal::new();

    // Too small.
    assert!(ns.ensure(8, 8).is_err());
    assert!(ns.ensure(15, 1080).is_err());

    // Odd width.
    assert!(ns.ensure(1921, 1080).is_err());

    // Too large.
    assert!(ns.ensure(7682, 1080).is_err());
    assert!(ns.ensure(1920, 4322).is_err());
}

#[test]
fn test_frame_content() {
    let ns = NoSignal::new();
    assert!(ns.ensure(64, 64).is_ok());

    ns.with_frame(|frame| {
        assert_eq!(frame.len(), 64 * 64 * 2);
        // YUYV frames should not be all zeros (the background gradient
        // guarantees non-zero luma values).
        assert!(frame.iter().any(|&b| b != 0));
        // Y values should be in the valid BT.601 limited range [16, 235].
        for chunk in frame.chunks_exact(4) {
            let y0 = chunk[0];
            let y1 = chunk[2];
            assert!((16..=235).contains(&y0), "Y0 {} out of range", y0);
            assert!((16..=235).contains(&y1), "Y1 {} out of range", y1);
            // U/V in [16, 240].
            assert!((16..=240).contains(&chunk[1]));
            assert!((16..=240).contains(&chunk[3]));
        }
    })
    .expect("frame should exist");
}

#[test]
fn test_frame_borrow() {
    let ns = NoSignal::new();
    assert!(ns.ensure(320, 240).is_ok());

    let len = ns.with_frame(|f| f.len());
    assert_eq!(len, Some(320 * 240 * 2));
}

#[test]
fn test_default_dimensions() {
    assert_eq!(NO_SIGNAL_DEFAULT_WIDTH, 1920);
    assert_eq!(NO_SIGNAL_DEFAULT_HEIGHT, 1080);
}

#[test]
fn test_various_resolutions() {
    let ns = NoSignal::new();
    for (w, h) in [
        (16u32, 16u32),
        (640, 480),
        (1280, 720),
        (1920, 1080),
        (2560, 1440),
        (3840, 2160),
    ] {
        assert!(ns.ensure(w, h).is_ok(), "failed for {}x{}", w, h);
        assert_eq!(ns.width(), w);
        assert_eq!(ns.height(), h);
        ns.with_frame(|f| {
            assert_eq!(f.len(), (w * h * 2) as usize);
        })
        .expect("frame should exist");
    }
}
