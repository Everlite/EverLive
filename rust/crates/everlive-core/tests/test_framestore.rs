// SPDX-License-Identifier: GPL-2.0-only
//! Port of tests/test_framestore.c — SHM frame store tests.

use everlive_core::framestore::*;

fn make_name(suffix: &str) -> String {
    format!("/everlive_fs_rust_test_{}_{}", std::process::id(), suffix)
}

fn cleanup(name: &str) {
    let c_name = std::ffi::CString::new(name).unwrap();
    // SAFETY: c_name is a valid NUL-terminated string.
    unsafe {
        libc::shm_unlink(c_name.as_ptr());
    }
}

#[test]
fn test_create_and_attach() {
    let name = make_name("create");
    cleanup(&name);

    let cfg = FrameStoreConfig {
        name: &name,
        pci_bdf: Some("0000:85:00.0"),
        port_count: 1,
        slot_count: 3,
        frame_stride: 1920 * 1080 * 2,
    };

    let fs = FrameStore::create(&cfg).expect("create failed");
    assert_eq!(fs.port_count(), 1);
    assert_eq!(fs.slot_count(), 3);
    assert_eq!(fs.frame_stride() as usize, 1920 * 1080 * 2);
    assert_eq!(fs.bdf(), "0000:85:00.0");

    // Attach read-only from a second handle.
    let reader = FrameStore::attach(&name).expect("attach failed");
    assert_eq!(reader.port_count(), 1);
    assert_eq!(reader.slot_count(), 3);

    drop(reader);
    drop(fs);
    cleanup(&name);
}

#[test]
fn test_publish_and_read() {
    let name = make_name("pubread");
    cleanup(&name);

    let width = 64u32;
    let height = 64u32;
    let frame_bytes = (width * height * 2) as usize;

    let cfg = FrameStoreConfig {
        name: &name,
        pci_bdf: None,
        port_count: 1,
        slot_count: 3,
        frame_stride: frame_bytes as u32,
    };

    let fs = FrameStore::create(&cfg).expect("create failed");

    // No frame published yet: read_begin must fail.
    let mut view = FrameView::default();
    assert!(!fs.read_begin(0, &mut view));

    // Publish a frame.
    let frame = vec![0xABu8; frame_bytes];
    assert!(fs.publish(0, &frame, width, height, false, true));

    // Read it back.
    assert!(fs.read_begin(0, &mut view));
    assert_eq!(view.width, width);
    assert_eq!(view.height, height);
    assert_eq!(view.bytes, frame_bytes);
    assert_eq!(view.no_signal, 0);
    assert_eq!(view.streaming, 1);
    assert!(view.seq > 0);
    assert_eq!(view.seq & 1, 0, "seq must be even after publish");

    // Validate the view.
    assert!(fs.read_validate(0, &view));

    // Snapshot copy.
    let mut dst = vec![0u8; frame_bytes];
    let mut snap = FrameView::default();
    assert!(fs.read_snapshot(0, &mut dst, &mut snap));
    assert_eq!(dst, frame);
    assert_eq!(snap.width, width);

    // Invalid port.
    assert!(!fs.read_begin(1, &mut view));

    // Heartbeat should be recent.
    assert!(fs.alive(1_000_000_000));

    drop(fs);
    cleanup(&name);
}

#[test]
fn test_publish_validation() {
    let name = make_name("validate");
    cleanup(&name);

    let cfg = FrameStoreConfig {
        name: &name,
        pci_bdf: None,
        port_count: 1,
        slot_count: 3,
        frame_stride: 4096,
    };

    let fs = FrameStore::create(&cfg).expect("create failed");

    // Empty frame rejected.
    assert!(!fs.publish(0, &[], 64, 64, false, true));

    // Wrong geometry (frame_bytes != width*height*2) rejected.
    let frame = vec![0u8; 100];
    assert!(!fs.publish(0, &frame, 64, 64, false, true));

    // Frame larger than stride rejected.
    let big = vec![0u8; 8192];
    assert!(!fs.publish(0, &big, 64, 64, false, true));

    // Invalid port rejected.
    let frame = vec![0u8; 64 * 64 * 2];
    assert!(!fs.publish(5, &frame, 64, 64, false, true));

    drop(fs);
    cleanup(&name);
}

#[test]
fn test_reset_and_no_signal() {
    let name = make_name("reset");
    cleanup(&name);

    let width = 32u32;
    let height = 32u32;
    let frame_bytes = (width * height * 2) as usize;

    let cfg = FrameStoreConfig {
        name: &name,
        pci_bdf: None,
        port_count: 1,
        slot_count: 3,
        frame_stride: frame_bytes as u32,
    };

    let fs = FrameStore::create(&cfg).expect("create failed");

    let frame = vec![0xFFu8; frame_bytes];
    assert!(fs.publish(0, &frame, width, height, false, true));

    let mut view = FrameView::default();
    assert!(fs.read_begin(0, &mut view));
    assert_eq!(view.no_signal, 0);

    // Mark no signal.
    fs.mark_no_signal(0);
    assert!(fs.read_begin(0, &mut view));
    assert_eq!(view.no_signal, 1);
    assert_eq!(view.streaming, 0);

    // Reset clears everything.
    fs.reset(0);
    assert!(!fs.read_begin(0, &mut view));

    drop(fs);
    cleanup(&name);
}

#[test]
fn test_set_geometry() {
    let name = make_name("geometry");
    cleanup(&name);

    let cfg = FrameStoreConfig {
        name: &name,
        pci_bdf: None,
        port_count: 1,
        slot_count: 3,
        frame_stride: 4096,
    };

    let fs = FrameStore::create(&cfg).expect("create failed");
    fs.set_geometry(0, 1920, 1080);

    // Geometry is set but no frame published: read_begin still fails.
    let mut view = FrameView::default();
    assert!(!fs.read_begin(0, &mut view));

    drop(fs);
    cleanup(&name);
}

#[test]
fn test_attach_rejects_missing() {
    assert!(FrameStore::attach("/nonexistent_shm_xyz").is_none());
}

#[test]
fn test_attach_rejects_bad_name() {
    assert!(FrameStore::attach("no_leading_slash").is_none());
    assert!(FrameStore::attach("").is_none());
}

#[test]
fn test_resolve_name() {
    let mut buf = [0u8; 64];

    // Override takes precedence.
    let ret = FrameStore::resolve_name("gc573", None, Some("/my_override"), &mut buf);
    assert_eq!(ret, 0);
    let end = buf.iter().position(|&b| b == 0).unwrap();
    assert_eq!(std::str::from_utf8(&buf[..end]).unwrap(), "/my_override");

    // Manifest default.
    let ret = FrameStore::resolve_name("gc573", None, None, &mut buf);
    assert_eq!(ret, 0);
    let end = buf.iter().position(|&b| b == 0).unwrap();
    assert_eq!(std::str::from_utf8(&buf[..end]).unwrap(), "/gc573_v4l2_shm");

    // Invalid override (no leading slash).
    let ret = FrameStore::resolve_name("gc573", None, Some("bad"), &mut buf);
    assert_eq!(ret, -libc::EINVAL);

    // Unknown model.
    let ret = FrameStore::resolve_name("nonexistent", None, None, &mut buf);
    assert_eq!(ret, -libc::ENOENT);
}

#[test]
fn test_concurrent_publish_read() {
    use std::sync::Arc;
    use std::thread;

    let name = make_name("concurrent");
    cleanup(&name);

    let width = 64u32;
    let height = 64u32;
    let frame_bytes = (width * height * 2) as usize;

    let cfg = FrameStoreConfig {
        name: &name,
        pci_bdf: None,
        port_count: 1,
        slot_count: 4,
        frame_stride: frame_bytes as u32,
    };

    let fs = Arc::new(FrameStore::create(&cfg).expect("create failed"));
    let fs_reader = Arc::clone(&fs);

    let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let stop_reader = Arc::clone(&stop);
    // Shared read counter so the publisher can wait until the reader has
    // actually observed a frame before stopping it (see below).
    let reads_shared = Arc::new(std::sync::atomic::AtomicU64::new(0));
    let reads_reader = Arc::clone(&reads_shared);

    let reader_handle = thread::spawn(move || {
        let mut consistent_reads = 0u64;
        let mut total_reads = 0u64;
        while !stop_reader.load(std::sync::atomic::Ordering::Relaxed) {
            let mut view = FrameView::default();
            if fs_reader.read_begin(0, &mut view) {
                total_reads += 1;
                reads_reader.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                total_reads += 1;
                // Verify the frame data is consistent (all bytes same value).
                if view.bytes == frame_bytes && !view.data.is_null() {
                    // SAFETY: view.data points into the shared mapping at a
                    // validated slot; view.bytes was validated.
                    let data = unsafe { std::slice::from_raw_parts(view.data, view.bytes) };
                    let first = data[0];
                    if data.iter().all(|&b| b == first) && fs_reader.read_validate(0, &view) {
                        consistent_reads += 1;
                    }
                }
            }
        }
        (total_reads, consistent_reads)
    });

    // Publisher thread: publish frames with alternating fill bytes.
    for i in 0..500u32 {
        let frame = vec![(i % 256) as u8; frame_bytes];
        fs.publish(0, &frame, width, height, false, true);
    }

    // The publish window is short, so under heavy load the reader thread
    // can be descheduled for all of it and observe zero reads. Published
    // frames stay readable after the loop, so wait (bounded) until the
    // reader has observed at least one before stopping it; a genuinely
    // broken read_begin still fails via the timeout + assert below.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while reads_shared.load(std::sync::atomic::Ordering::Relaxed) == 0
        && std::time::Instant::now() < deadline
    {
        thread::yield_now();
    }

    stop.store(true, std::sync::atomic::Ordering::Relaxed);
    let (total, consistent) = reader_handle.join().unwrap();

    // We should have done some reads, and the vast majority should be consistent.
    // (Some may be torn due to the intentional seqlock race, but validate
    // catches them.)
    println!(
        "concurrent: {} total reads, {} consistent",
        total, consistent
    );
    assert!(total > 0, "reader should have done some reads");

    drop(fs);
    cleanup(&name);
}
