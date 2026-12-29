// SPDX-License-Identifier: GPL-2.0-only
//! Unit tests for the pure path-matching helpers of the preload crate.

use std::ffi::CString;
use std::sync::Mutex;

use everlive_core::v4l2::card::{V4l2Card, V4l2Clamp, V4l2Size};
use everlive_core::v4l2::errno;

use crate::{
    fill_fake_video_stat, is_sysfs_video_dir, match_virtual_sysfs_stat, match_virtual_video_path,
    open_virtual_sysfs, reset_target_allowed, shim_target_allowed,
};

static SERIAL: Mutex<()> = Mutex::new(());

static TEST_SIZES: &[V4l2Size] = &[V4l2Size {
    width: 1920,
    height: 1080,
}];
static TEST_FPS: &[u32] = &[60];
static TEST_CLAMPS: &[V4l2Clamp] = &[V4l2Clamp {
    request_width: 1920,
    request_height: 1080,
    width: 1920,
    height: 1080,
}];

static TEST_CARD: V4l2Card = V4l2Card {
    shm_name: "/test_shm",
    slug: "test",
    driver: "test-user",
    card_name: "Test Card",
    port_names: ["Test HDMI 1", "Test HDMI 2"],
    bus_suffixes: ["-hdmi1", "-hdmi2"],
    fallback_bdf: "0000:06:00.0",
    node_base: 60,
    port_count: 2,
    max_width: 1920,
    max_height: 1080,
    default_width: 1920,
    default_height: 1080,
    mmap_base: 0x4000_0000,
    mmap_stride: 0x0080_0000,
    sizes: TEST_SIZES,
    fps_denominators: TEST_FPS,
    clamps: TEST_CLAMPS,
};

fn c(s: &str) -> CString {
    CString::new(s).unwrap()
}

#[test]
fn test_match_virtual_video_path() {
    let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    std::env::remove_var("EVERLIVE_V4L2_TARGET");
    reset_target_allowed();
    unsafe {
        assert_eq!(
            match_virtual_video_path(&TEST_CARD, c("/dev/video60").as_ptr()),
            0
        );
        assert_eq!(
            match_virtual_video_path(&TEST_CARD, c("/dev/video61").as_ptr()),
            1
        );
        assert_eq!(
            match_virtual_video_path(&TEST_CARD, c("video60").as_ptr()),
            0
        );
        assert_eq!(
            match_virtual_video_path(&TEST_CARD, c("/dev/video62").as_ptr()),
            -1
        );
        assert_eq!(
            match_virtual_video_path(&TEST_CARD, c("/dev/null").as_ptr()),
            -1
        );
        assert_eq!(match_virtual_video_path(&TEST_CARD, std::ptr::null()), -1);
    }
}

#[test]
fn test_target_filtering() {
    let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    unsafe {
        // Unset = allowed everywhere.
        std::env::remove_var("EVERLIVE_V4L2_TARGET");
        reset_target_allowed();
        assert!(shim_target_allowed());

        // "*" = allowed.
        std::env::set_var("EVERLIVE_V4L2_TARGET", "*");
        reset_target_allowed();
        assert!(shim_target_allowed());

        // A list not containing this process = dormant.
        std::env::set_var("EVERLIVE_V4L2_TARGET", "someotherapp, third");
        reset_target_allowed();
        assert!(!shim_target_allowed());
        // Path matching must be inert while dormant.
        assert_eq!(
            match_virtual_video_path(&TEST_CARD, c("/dev/video60").as_ptr()),
            -1
        );

        std::env::remove_var("EVERLIVE_V4L2_TARGET");
        reset_target_allowed();
    }
}

#[test]
fn test_sysfs_dir_detection() {
    assert!(is_sysfs_video_dir(b"/sys/class/video4linux"));
    assert!(is_sysfs_video_dir(b"/sys/class/video4linux/"));
    assert!(is_sysfs_video_dir(b"/sys/subsystem/video4linux/devices"));
    assert!(!is_sysfs_video_dir(b"/sys/class/video4linux/video60"));
    assert!(!is_sysfs_video_dir(b"/dev"));
}

#[test]
fn test_match_virtual_sysfs_stat() {
    let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    std::env::remove_var("EVERLIVE_V4L2_TARGET");
    reset_target_allowed();
    unsafe {
        let mut st: libc::stat = std::mem::zeroed();

        // The sysfs video dir itself.
        assert_eq!(
            match_virtual_sysfs_stat(&TEST_CARD, c("/sys/class/video4linux").as_ptr(), &mut st),
            0
        );
        assert_eq!(st.st_mode & libc::S_IFMT, libc::S_IFDIR);
        assert_eq!(st.st_nlink, 4);

        // A per-node directory.
        assert_eq!(
            match_virtual_sysfs_stat(
                &TEST_CARD,
                c("/sys/class/video4linux/video60").as_ptr(),
                &mut st
            ),
            0
        );
        assert_eq!(st.st_mode & libc::S_IFMT, libc::S_IFDIR);
        assert_eq!(st.st_nlink, 2);

        // An attribute file below a node.
        assert_eq!(
            match_virtual_sysfs_stat(
                &TEST_CARD,
                c("/sys/class/video4linux/video60/name").as_ptr(),
                &mut st
            ),
            0
        );
        assert_eq!(st.st_mode & libc::S_IFMT, libc::S_IFREG);
        assert_eq!(st.st_size, 64);

        // The /sys/dev/char alias.
        assert_eq!(
            match_virtual_sysfs_stat(
                &TEST_CARD,
                c("/sys/dev/char/81:60/uevent").as_ptr(),
                &mut st
            ),
            0
        );
        assert_eq!(st.st_mode & libc::S_IFMT, libc::S_IFREG);

        // "./" prefixes are stripped, leaving no leading slash, so the
        // result no longer matches the /sys/... patterns (bug-compatible
        // with the C original, which behaves the same way).
        assert_eq!(
            match_virtual_sysfs_stat(
                &TEST_CARD,
                c("./sys/class/video4linux/video61").as_ptr(),
                &mut st
            ),
            -1
        );

        // Unrelated paths pass through.
        assert_eq!(
            match_virtual_sysfs_stat(&TEST_CARD, c("/sys/class/net").as_ptr(), &mut st),
            -1
        );
        assert_eq!(
            match_virtual_sysfs_stat(
                &TEST_CARD,
                c("/sys/class/video4linux/video62").as_ptr(),
                &mut st
            ),
            -1
        );
    }
}

#[test]
fn test_open_virtual_sysfs_content() {
    let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    std::env::remove_var("EVERLIVE_V4L2_TARGET");
    reset_target_allowed();
    unsafe {
        let mut buf = [0u8; 128];

        let fd = open_virtual_sysfs(
            &TEST_CARD,
            c("/sys/class/video4linux/video60/name").as_ptr(),
        );
        assert!(fd >= 0);
        let n = libc::read(fd, buf.as_mut_ptr() as *mut _, buf.len());
        assert!(n > 0);
        libc::close(fd);
        assert_eq!(&buf[..n as usize], b"Test HDMI 1\n");

        let fd = open_virtual_sysfs(&TEST_CARD, c("/sys/class/video4linux/video61/dev").as_ptr());
        assert!(fd >= 0);
        let n = libc::read(fd, buf.as_mut_ptr() as *mut _, buf.len());
        assert!(n > 0);
        libc::close(fd);
        assert_eq!(&buf[..n as usize], b"81:61\n");

        let fd = open_virtual_sysfs(&TEST_CARD, c("/sys/dev/char/81:60/uevent").as_ptr());
        assert!(fd >= 0);
        let n = libc::read(fd, buf.as_mut_ptr() as *mut _, buf.len());
        assert!(n > 0);
        libc::close(fd);
        assert_eq!(
            &buf[..n as usize],
            b"MAJOR=81\nMINOR=60\nDEVNAME=video60\nSUBSYSTEM=video4linux\n"
        );

        let fd = open_virtual_sysfs(
            &TEST_CARD,
            c("/sys/class/video4linux/video61/index").as_ptr(),
        );
        assert!(fd >= 0);
        let n = libc::read(fd, buf.as_mut_ptr() as *mut _, buf.len());
        assert!(n > 0);
        libc::close(fd);
        assert_eq!(&buf[..n as usize], b"1\n");

        // Unknown attribute and unknown node are rejected.
        assert_eq!(
            open_virtual_sysfs(
                &TEST_CARD,
                c("/sys/class/video4linux/video60/bogus").as_ptr()
            ),
            -1
        );
        assert_eq!(
            open_virtual_sysfs(
                &TEST_CARD,
                c("/sys/class/video4linux/video62/name").as_ptr()
            ),
            -1
        );
    }
}

#[test]
fn test_fill_fake_video_stat() {
    let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    unsafe {
        let mut st: libc::stat = std::mem::zeroed();
        assert_eq!(fill_fake_video_stat(&TEST_CARD, 0, &mut st), 0);
        assert_eq!(st.st_mode & libc::S_IFMT, libc::S_IFCHR);
        assert_eq!(st.st_mode & 0o777, 0o666);
        assert_eq!(libc::major(st.st_rdev), 81);
        assert_eq!(libc::minor(st.st_rdev), 60);

        assert_eq!(fill_fake_video_stat(&TEST_CARD, 1, &mut st), 0);
        assert_eq!(libc::minor(st.st_rdev), 61);

        // Out-of-range port and null buffer are rejected.
        assert_eq!(fill_fake_video_stat(&TEST_CARD, 2, &mut st), -1);
        assert_eq!(errno(), libc::ENOENT);
        assert_eq!(
            fill_fake_video_stat(&TEST_CARD, 0, std::ptr::null_mut()),
            -1
        );
        assert_eq!(errno(), libc::EFAULT);
    }
}
