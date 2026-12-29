// SPDX-License-Identifier: GPL-2.0-only
//! Port of tests/test_v4l2_shim.c — unit tests for the shared V4L2
//! virtual-camera state machine. The libc interposer is intentionally not
//! linked here; these tests drive `V4l2State` directly, exactly like the C
//! test links `everlive_v4l2_state.c` without the preload DSO.

use std::ffi::c_void;
use std::sync::Mutex;

use everlive_core::framestore::{FrameStore, FrameStoreConfig};
use everlive_core::v4l2::abi::*;
use everlive_core::v4l2::card::{V4l2Card, V4l2Clamp, V4l2Size};
use everlive_core::v4l2::state::{V4l2State, V4L2_MAX_BUFS};
use everlive_core::v4l2::{errno, set_errno, sleep_us};

const TEST_SHM_NAME: &str = "/everlive_v4l2_shim_test";
const FRAME_BYTES: usize = 640 * 360 * 2;

/// The C tests run sequentially in one process; Rust tests run on multiple
/// threads, so serialise them (they share SHM names and env vars).
static SERIAL: Mutex<()> = Mutex::new(());

static TEST_SIZES: &[V4l2Size] = &[
    V4l2Size {
        width: 1920,
        height: 1080,
    },
    V4l2Size {
        width: 1280,
        height: 720,
    },
    V4l2Size {
        width: 640,
        height: 360,
    },
];

static TEST_FPS: &[u32] = &[60, 30, 50];

static TEST_CLAMPS: &[V4l2Clamp] = &[
    V4l2Clamp {
        request_width: 640,
        request_height: 480,
        width: 640,
        height: 360,
    },
    V4l2Clamp {
        request_width: 1280,
        request_height: 720,
        width: 1280,
        height: 720,
    },
    V4l2Clamp {
        request_width: 1920,
        request_height: 1080,
        width: 1920,
        height: 1080,
    },
];

static TEST_CARD: V4l2Card = V4l2Card {
    shm_name: TEST_SHM_NAME,
    slug: "test",
    driver: "test-user",
    card_name: "Test EverLive Camera",
    port_names: ["Test HDMI 1", "Test HDMI 2"],
    bus_suffixes: ["-hdmi1", "-hdmi2"],
    fallback_bdf: "0000:06:00.0",
    node_base: 60,
    port_count: 2,
    max_width: 1920,
    max_height: 1080,
    default_width: 1920,
    default_height: 1080,
    mmap_base: 0x5000_0000,
    mmap_stride: 0x0080_0000,
    sizes: TEST_SIZES,
    fps_denominators: TEST_FPS,
    clamps: TEST_CLAMPS,
};

static CAM_TEST_CARD: V4l2Card = V4l2Card {
    shm_name: "/everlive_cam_nonexistent_test_shm",
    slug: "everlive-cam",
    driver: "test-user",
    card_name: "Test EverLive Camera",
    port_names: ["Test HDMI 1", "Test HDMI 2"],
    bus_suffixes: ["-hdmi1", "-hdmi2"],
    fallback_bdf: "everlive:cam",
    node_base: 60,
    port_count: 2,
    max_width: 1920,
    max_height: 1080,
    default_width: 1920,
    default_height: 1080,
    mmap_base: 0x5000_0000,
    mmap_stride: 0x0080_0000,
    sizes: TEST_SIZES,
    fps_denominators: TEST_FPS,
    clamps: TEST_CLAMPS,
};

fn shm_unlink(name: &str) {
    let c = std::ffi::CString::new(name).unwrap();
    // SAFETY: c is a valid NUL-terminated string.
    unsafe { libc::shm_unlink(c.as_ptr()) };
}

fn cleanup_shm() {
    shm_unlink(TEST_SHM_NAME);
}

fn create_test_store(name: &str, bdf: &str) -> Box<FrameStore> {
    let cfg = FrameStoreConfig {
        name,
        pci_bdf: Some(bdf),
        port_count: 2,
        slot_count: 3,
        frame_stride: (1920 * 1080 * 2) as u32,
    };
    FrameStore::create(&cfg).expect("framestore create")
}

/// Port of the C `check_fmt` helper.
#[allow(clippy::too_many_arguments)]
fn check_fmt(
    st: &mut V4l2State,
    fd: i32,
    req_w: u32,
    req_h: u32,
    req_pf: u32,
    want_w: u32,
    want_h: u32,
    want_pf: u32,
) {
    let mut fmt = v4l2_format {
        type_: V4L2_BUF_TYPE_VIDEO_CAPTURE,
        fmt: v4l2_format_union { raw_data: [0; 200] },
    };
    // SAFETY: fmt is a valid v4l2_format; writing the pix member.
    unsafe {
        let pix = std::ptr::addr_of_mut!(fmt.fmt.pix);
        (*pix).width = req_w;
        (*pix).height = req_h;
        (*pix).pixelformat = req_pf;
    }
    // SAFETY: fmt valid per the ioctl contract.
    assert_eq!(
        unsafe { st.ioctl(fd, VIDIOC_TRY_FMT, &mut fmt as *mut _ as *mut c_void) },
        0
    );
    // SAFETY: fmt was filled by the ioctl.
    let pix = unsafe { fmt.fmt.pix };
    assert_eq!(pix.width, want_w);
    assert_eq!(pix.height, want_h);
    assert_eq!(pix.pixelformat, want_pf);
    assert_eq!(pix.field, V4L2_FIELD_NONE);
    let bpp = if want_pf == V4L2_PIX_FMT_YUYV { 2 } else { 4 };
    assert_eq!(pix.sizeimage, want_w * want_h * bpp);
}

fn set_format(st: &mut V4l2State, fd: i32, width: u32, height: u32) {
    let mut fmt = v4l2_format {
        type_: V4L2_BUF_TYPE_VIDEO_CAPTURE,
        fmt: v4l2_format_union { raw_data: [0; 200] },
    };
    // SAFETY: fmt is a valid v4l2_format; writing the pix member.
    unsafe {
        let pix = std::ptr::addr_of_mut!(fmt.fmt.pix);
        (*pix).width = width;
        (*pix).height = height;
        (*pix).pixelformat = V4L2_PIX_FMT_YUYV;
    }
    // SAFETY: fmt valid per the ioctl contract.
    assert_eq!(
        unsafe { st.ioctl(fd, VIDIOC_S_FMT, &mut fmt as *mut _ as *mut c_void) },
        0
    );
}

fn req_bufs(st: &mut V4l2State, fd: i32, count: u32) -> u32 {
    let mut rb = v4l2_requestbuffers {
        count,
        type_: V4L2_BUF_TYPE_VIDEO_CAPTURE,
        memory: V4L2_MEMORY_MMAP,
        ..Default::default()
    };
    // SAFETY: rb valid per the ioctl contract.
    let r = unsafe { st.ioctl(fd, VIDIOC_REQBUFS, &mut rb as *mut _ as *mut c_void) };
    assert_eq!(r, 0, "REQBUFS failed: errno {}", errno());
    rb.count
}

fn count_open_fds() -> usize {
    let mut count = 0;
    for entry in std::fs::read_dir("/proc/self/fd").expect("read_dir /proc/self/fd") {
        let entry = entry.expect("dir entry");
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if name != "." && name != ".." {
            count += 1;
        }
    }
    count
}

#[test]
fn test_state_machine() {
    let _guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    cleanup_shm();
    std::env::remove_var("EVERLIVE_SHM");
    std::env::remove_var("EVERLIVE_SHM_TEST");

    let fs = create_test_store(TEST_SHM_NAME, "0000:06:00.0");
    // Publishing an empty frame must fail.
    assert!(!fs.publish(0, &[], 0, 0, false, true));

    let mut st = V4l2State::new(&TEST_CARD);
    let fd = st.open_virtual(0, 0);
    assert!(fd >= 0);
    let slot = st.find_slot(fd).expect("handle");
    {
        let h = &st.handles[slot];
        assert_eq!(h.port, 0);
        assert_eq!(h.width, 1920);
        assert_eq!(h.height, 1080);
        assert_eq!(h.pixfmt, V4L2_PIX_FMT_YUYV);
    }

    // QUERYCAP uses the BDF from the store and the port suffix.
    let mut cap = v4l2_capability {
        driver: [0; 16],
        card: [0; 32],
        bus_info: [0; 32],
        version: 0,
        capabilities: 0,
        device_caps: 0,
        reserved: [0; 3],
    };
    // SAFETY: cap valid per the ioctl contract.
    assert_eq!(
        unsafe { st.ioctl(fd, VIDIOC_QUERYCAP, &mut cap as *mut _ as *mut c_void) },
        0
    );
    // SAFETY: cap was filled by the ioctl; fields are NUL-terminated.
    unsafe {
        let driver = std::ffi::CStr::from_ptr(cap.driver.as_ptr() as *const _);
        let card = std::ffi::CStr::from_ptr(cap.card.as_ptr() as *const _);
        let bus = std::ffi::CStr::from_ptr(cap.bus_info.as_ptr() as *const _);
        assert_eq!(driver.to_bytes(), b"test-user");
        assert_eq!(card.to_bytes(), b"Test HDMI 1");
        assert_eq!(bus.to_bytes(), b"PCI:0000:06:00.0-hdmi1");
    }
    assert!(cap.device_caps & V4L2_CAP_VIDEO_CAPTURE != 0);
    assert!(cap.device_caps & V4L2_CAP_STREAMING != 0);
    assert!(cap.device_caps & V4L2_CAP_READWRITE != 0);

    // All seven formats are enumerated.
    for i in 0..7u32 {
        let mut f = v4l2_fmtdesc {
            index: i,
            type_: V4L2_BUF_TYPE_VIDEO_CAPTURE,
            flags: 0,
            description: [0; 32],
            pixelformat: 0,
            mbus_code: 0,
            reserved: [0; 3],
        };
        // SAFETY: f valid per the ioctl contract.
        assert_eq!(
            unsafe { st.ioctl(fd, VIDIOC_ENUM_FMT, &mut f as *mut _ as *mut c_void) },
            0
        );
        assert_ne!(f.pixelformat, 0);
    }
    let mut f = v4l2_fmtdesc {
        index: 7,
        type_: V4L2_BUF_TYPE_VIDEO_CAPTURE,
        flags: 0,
        description: [0; 32],
        pixelformat: 0,
        mbus_code: 0,
        reserved: [0; 3],
    };
    set_errno(0);
    // SAFETY: f valid per the ioctl contract.
    assert_eq!(
        unsafe { st.ioctl(fd, VIDIOC_ENUM_FMT, &mut f as *mut _ as *mut c_void) },
        -1
    );
    assert_eq!(errno(), libc::EINVAL);

    // Default format.
    let mut fmt = v4l2_format {
        type_: V4L2_BUF_TYPE_VIDEO_CAPTURE,
        fmt: v4l2_format_union { raw_data: [0; 200] },
    };
    // SAFETY: fmt valid per the ioctl contract.
    assert_eq!(
        unsafe { st.ioctl(fd, VIDIOC_G_FMT, &mut fmt as *mut _ as *mut c_void) },
        0
    );
    // SAFETY: fmt was filled by the ioctl.
    let pix = unsafe { fmt.fmt.pix };
    assert_eq!(pix.width, 1920);
    assert_eq!(pix.height, 1080);
    assert_eq!(pix.pixelformat, V4L2_PIX_FMT_YUYV);

    // Clamping behaviour matches the legacy GC570D engine.
    check_fmt(
        &mut st,
        fd,
        1920,
        1080,
        V4L2_PIX_FMT_YUYV,
        1920,
        1080,
        V4L2_PIX_FMT_YUYV,
    );
    check_fmt(
        &mut st,
        fd,
        1280,
        720,
        V4L2_PIX_FMT_YUYV,
        1280,
        720,
        V4L2_PIX_FMT_YUYV,
    );
    check_fmt(
        &mut st,
        fd,
        640,
        480,
        V4L2_PIX_FMT_YUYV,
        640,
        360,
        V4L2_PIX_FMT_YUYV,
    );
    check_fmt(
        &mut st,
        fd,
        1921,
        1081,
        V4L2_PIX_FMT_YUYV,
        1920,
        1080,
        V4L2_PIX_FMT_YUYV,
    );
    check_fmt(
        &mut st,
        fd,
        641,
        361,
        V4L2_PIX_FMT_YUYV,
        1280,
        720,
        V4L2_PIX_FMT_YUYV,
    );
    check_fmt(
        &mut st,
        fd,
        800,
        600,
        0x1234_5678,
        1280,
        720,
        V4L2_PIX_FMT_YUYV,
    );

    // Set a small format for the buffer tests.
    set_format(&mut st, fd, 640, 360);
    {
        let h = &st.handles[slot];
        assert_eq!(h.width, 640);
        assert_eq!(h.height, 360);
    }

    // Frame size enumeration.
    for (i, size) in TEST_SIZES.iter().enumerate() {
        let mut fs_enum = v4l2_frmsizeenum {
            index: i as u32,
            pixel_format: 0,
            type_: 0,
            u: v4l2_frmsize_discrete_union {
                discrete: v4l2_discrete_probe {
                    width: 0,
                    height: 0,
                },
            },
            reserved: [0; 2],
        };
        // SAFETY: fs_enum valid per the ioctl contract.
        assert_eq!(
            unsafe {
                st.ioctl(
                    fd,
                    VIDIOC_ENUM_FRAMESIZES,
                    &mut fs_enum as *mut _ as *mut c_void,
                )
            },
            0
        );
        // SAFETY: filled by the ioctl.
        let d = unsafe { fs_enum.u.discrete };
        assert_eq!(d.width, size.width);
        assert_eq!(d.height, size.height);
    }
    let mut fs_enum = v4l2_frmsizeenum {
        index: 3,
        pixel_format: 0,
        type_: 0,
        u: v4l2_frmsize_discrete_union {
            discrete: v4l2_discrete_probe {
                width: 0,
                height: 0,
            },
        },
        reserved: [0; 2],
    };
    set_errno(0);
    // SAFETY: fs_enum valid per the ioctl contract.
    assert_eq!(
        unsafe {
            st.ioctl(
                fd,
                VIDIOC_ENUM_FRAMESIZES,
                &mut fs_enum as *mut _ as *mut c_void,
            )
        },
        -1
    );
    assert_eq!(errno(), libc::EINVAL);

    // Frame interval enumeration.
    for (i, fps) in TEST_FPS.iter().enumerate() {
        let mut fi = v4l2_frmivalenum {
            index: i as u32,
            pixel_format: 0,
            width: 0,
            height: 0,
            type_: 0,
            u: v4l2_frmival_union {
                discrete: v4l2_fract {
                    numerator: 0,
                    denominator: 0,
                },
            },
            reserved: [0; 2],
        };
        // SAFETY: fi valid per the ioctl contract.
        assert_eq!(
            unsafe {
                st.ioctl(
                    fd,
                    VIDIOC_ENUM_FRAMEINTERVALS,
                    &mut fi as *mut _ as *mut c_void,
                )
            },
            0
        );
        // SAFETY: filled by the ioctl.
        let d = unsafe { fi.u.discrete };
        assert_eq!(d.numerator, 1);
        assert_eq!(d.denominator, *fps);
    }
    let mut fi = v4l2_frmivalenum {
        index: 3,
        pixel_format: 0,
        width: 0,
        height: 0,
        type_: 0,
        u: v4l2_frmival_union {
            discrete: v4l2_fract {
                numerator: 0,
                denominator: 0,
            },
        },
        reserved: [0; 2],
    };
    set_errno(0);
    // SAFETY: fi valid per the ioctl contract.
    assert_eq!(
        unsafe {
            st.ioctl(
                fd,
                VIDIOC_ENUM_FRAMEINTERVALS,
                &mut fi as *mut _ as *mut c_void,
            )
        },
        -1
    );
    assert_eq!(errno(), libc::EINVAL);

    // Inputs and timing.
    let mut input = v4l2_input {
        index: 0,
        name: [0; 32],
        type_: 0,
        audioset: 0,
        tuner: 0,
        std: 0,
        status: 0,
        capabilities: 0,
        reserved: [0; 3],
    };
    // SAFETY: input valid per the ioctl contract.
    assert_eq!(
        unsafe { st.ioctl(fd, VIDIOC_ENUMINPUT, &mut input as *mut _ as *mut c_void) },
        0
    );
    // SAFETY: filled by the ioctl; name is NUL-terminated.
    unsafe {
        let name = std::ffi::CStr::from_ptr(input.name.as_ptr() as *const _);
        assert_eq!(name.to_bytes(), b"HDMI IN 1");
    }
    let mut input1 = v4l2_input { index: 1, ..input };
    set_errno(0);
    // SAFETY: input1 valid per the ioctl contract.
    assert_eq!(
        unsafe { st.ioctl(fd, VIDIOC_ENUMINPUT, &mut input1 as *mut _ as *mut c_void) },
        -1
    );
    assert_eq!(errno(), libc::EINVAL);

    let mut selected: i32 = -1;
    // SAFETY: selected valid per the ioctl contract.
    assert_eq!(
        unsafe { st.ioctl(fd, VIDIOC_G_INPUT, &mut selected as *mut _ as *mut c_void) },
        0
    );
    assert_eq!(selected, 0);
    selected = 0;
    // SAFETY: selected valid per the ioctl contract.
    assert_eq!(
        unsafe { st.ioctl(fd, VIDIOC_S_INPUT, &mut selected as *mut _ as *mut c_void) },
        0
    );
    selected = 1;
    set_errno(0);
    // SAFETY: selected valid per the ioctl contract.
    assert_eq!(
        unsafe { st.ioctl(fd, VIDIOC_S_INPUT, &mut selected as *mut _ as *mut c_void) },
        -1
    );
    assert_eq!(errno(), libc::EINVAL);

    let mut parm = v4l2_streamparm {
        type_: V4L2_BUF_TYPE_VIDEO_CAPTURE,
        parm: v4l2_streamparm_union { raw_data: [0; 200] },
    };
    // SAFETY: parm valid per the ioctl contract.
    assert_eq!(
        unsafe { st.ioctl(fd, VIDIOC_G_PARM, &mut parm as *mut _ as *mut c_void) },
        0
    );
    // SAFETY: filled by the ioctl.
    unsafe {
        assert_eq!((*std::ptr::addr_of!(parm.parm.capture)).readbuffers, 4);
        let c = std::ptr::addr_of_mut!(parm.parm.capture);
        (*c).timeperframe.numerator = 1;
        (*c).timeperframe.denominator = 30;
    }
    // SAFETY: parm valid per the ioctl contract.
    assert_eq!(
        unsafe { st.ioctl(fd, VIDIOC_S_PARM, &mut parm as *mut _ as *mut c_void) },
        0
    );
    let mut parm2 = v4l2_streamparm {
        type_: V4L2_BUF_TYPE_VIDEO_CAPTURE,
        parm: v4l2_streamparm_union { raw_data: [0; 200] },
    };
    // SAFETY: parm2 valid per the ioctl contract.
    assert_eq!(
        unsafe { st.ioctl(fd, VIDIOC_G_PARM, &mut parm2 as *mut _ as *mut c_void) },
        0
    );
    // SAFETY: filled by the ioctl.
    unsafe {
        let c = &*std::ptr::addr_of!(parm2.parm.capture);
        assert_eq!(c.timeperframe.numerator, 1);
        assert_eq!(c.timeperframe.denominator, 30);
    }

    // Read path before any frame is published: black output.
    let mut readback = vec![0xaau8; FRAME_BYTES];
    set_errno(0);
    // SAFETY: readback writable for FRAME_BYTES bytes.
    assert_eq!(
        unsafe { st.read_frame(fd, readback.as_mut_ptr(), FRAME_BYTES - 1) },
        -1
    );
    assert_eq!(errno(), libc::EINVAL);
    // SAFETY: readback writable for FRAME_BYTES bytes.
    assert_eq!(
        unsafe { st.read_frame(fd, readback.as_mut_ptr(), FRAME_BYTES) },
        FRAME_BYTES as isize
    );
    assert!(readback.iter().all(|&b| b == 0));

    // REQBUFS clamps 1 to 2 and allocates the right size.
    assert_eq!(req_bufs(&mut st, fd, 1), 2);
    {
        let h = &st.handles[slot];
        assert_eq!(h.req_count, 2);
        assert_eq!(h.bufs[0].size, FRAME_BYTES);
    }

    // Format changes are rejected after buffers exist.
    {
        let mut fmt = v4l2_format {
            type_: V4L2_BUF_TYPE_VIDEO_CAPTURE,
            fmt: v4l2_format_union { raw_data: [0; 200] },
        };
        // SAFETY: fmt valid; writing the pix member.
        unsafe {
            let pix = std::ptr::addr_of_mut!(fmt.fmt.pix);
            (*pix).width = 1280;
            (*pix).height = 720;
            (*pix).pixelformat = V4L2_PIX_FMT_YUYV;
        }
        set_errno(0);
        // SAFETY: fmt valid per the ioctl contract.
        assert_eq!(
            unsafe { st.ioctl(fd, VIDIOC_S_FMT, &mut fmt as *mut _ as *mut c_void) },
            -1
        );
        assert_eq!(errno(), libc::EBUSY);
    }

    // QUERYBUF + mmap offset resolution.
    let mut buf = v4l2_buffer {
        index: 0,
        type_: V4L2_BUF_TYPE_VIDEO_CAPTURE,
        bytesused: 0,
        flags: 0,
        field: 0,
        timestamp: libc::timeval {
            tv_sec: 0,
            tv_usec: 0,
        },
        timecode: v4l2_timecode::default(),
        sequence: 0,
        memory: V4L2_MEMORY_MMAP,
        m: v4l2_buffer_m_union { offset: 0 },
        length: 0,
        reserved2: 0,
        request_fd: 0,
    };
    // SAFETY: buf valid per the ioctl contract.
    assert_eq!(
        unsafe { st.ioctl(fd, VIDIOC_QUERYBUF, &mut buf as *mut _ as *mut c_void) },
        0
    );
    assert_eq!(buf.length as usize, FRAME_BYTES);
    assert_eq!(buf.bytesused as usize, FRAME_BYTES);
    // SAFETY: reading the m union member written by the ioctl.
    let offset = unsafe { buf.m.offset };
    assert_eq!(offset, TEST_CARD.mmap_base);

    let base = TEST_CARD.mmap_base as u64;
    let stride = TEST_CARD.mmap_stride as u64;
    assert!(!st.mmap_buffer(fd, base).is_null());
    assert!(!st.mmap_buffer(fd, base + stride).is_null());
    assert!(st.mmap_buffer(fd, base + 3 * stride).is_null());
    assert!(st.mmap_buffer(fd, 0).is_null());
    assert!(st.mmap_buffer(fd, base - 1).is_null());
    assert!(st.mmap_buffer(fd, base + 1).is_null());
    assert!(st.mmap_buffer(fd, base + stride + 1).is_null());
    assert!(st.mmap_buffer(fd, base + (1u64 << 32) * stride).is_null());
    assert!(st.mmap_buffer(fd, u64::MAX).is_null());
    assert!(st
        .mmap_buffer(fd, base + V4L2_MAX_BUFS as u64 * stride)
        .is_null());

    // Defensive bounds checks must hold even if state is corrupted.
    st.handles[slot].req_count = V4L2_MAX_BUFS as u32 + 1;
    let mut bad = v4l2_buffer {
        index: V4L2_MAX_BUFS as u32,
        type_: V4L2_BUF_TYPE_VIDEO_CAPTURE,
        memory: V4L2_MEMORY_MMAP,
        ..buf
    };
    set_errno(0);
    // SAFETY: bad valid per the ioctl contract.
    assert_eq!(
        unsafe { st.ioctl(fd, VIDIOC_QUERYBUF, &mut bad as *mut _ as *mut c_void) },
        -1
    );
    assert_eq!(errno(), libc::EINVAL);
    set_errno(0);
    // SAFETY: bad valid per the ioctl contract.
    assert_eq!(
        unsafe { st.ioctl(fd, VIDIOC_QBUF, &mut bad as *mut _ as *mut c_void) },
        -1
    );
    assert_eq!(errno(), libc::EINVAL);
    set_errno(0);
    // SAFETY: bad valid per the ioctl contract.
    assert_eq!(
        unsafe { st.ioctl(fd, VIDIOC_DQBUF, &mut bad as *mut _ as *mut c_void) },
        -1
    );
    assert_eq!(errno(), libc::EINVAL);
    st.handles[slot].req_count = 2;

    // QBUF then DQBUF while not streaming: EAGAIN.
    let mut q = v4l2_buffer {
        index: 0,
        type_: V4L2_BUF_TYPE_VIDEO_CAPTURE,
        memory: V4L2_MEMORY_MMAP,
        ..buf
    };
    // SAFETY: q valid per the ioctl contract.
    assert_eq!(
        unsafe { st.ioctl(fd, VIDIOC_QBUF, &mut q as *mut _ as *mut c_void) },
        0
    );
    let mut dq = v4l2_buffer {
        type_: V4L2_BUF_TYPE_VIDEO_CAPTURE,
        memory: V4L2_MEMORY_MMAP,
        ..buf
    };
    set_errno(0);
    // SAFETY: dq valid per the ioctl contract.
    assert_eq!(
        unsafe { st.ioctl(fd, VIDIOC_DQBUF, &mut dq as *mut _ as *mut c_void) },
        -1
    );
    assert_eq!(errno(), libc::EAGAIN);

    // Publish a frame, then stream it.
    let frame = vec![0x80u8; FRAME_BYTES];
    assert!(fs.publish(0, &frame, 640, 360, false, true));
    let mut type_ = V4L2_BUF_TYPE_VIDEO_CAPTURE as i32;
    // SAFETY: type_ valid (STREAMON ignores the argument, like C).
    assert_eq!(
        unsafe { st.ioctl(fd, VIDIOC_STREAMON, &mut type_ as *mut _ as *mut c_void) },
        0
    );

    let mut dq = v4l2_buffer {
        index: u32::MAX, // DQBUF overwrites the caller's index.
        type_: V4L2_BUF_TYPE_VIDEO_CAPTURE,
        memory: V4L2_MEMORY_MMAP,
        ..buf
    };
    // SAFETY: dq valid per the ioctl contract.
    assert_eq!(
        unsafe { st.ioctl(fd, VIDIOC_DQBUF, &mut dq as *mut _ as *mut c_void) },
        0
    );
    assert_eq!(dq.index, 0);
    assert_eq!(dq.bytesused as usize, FRAME_BYTES);
    assert_eq!(dq.length as usize, FRAME_BYTES);
    assert_eq!(dq.sequence, 0);
    {
        let h = &st.handles[slot];
        // SAFETY: bufs[0].addr is a live mapping of bufs[0].size bytes.
        let p = unsafe { std::slice::from_raw_parts(h.bufs[0].addr, FRAME_BYTES) };
        assert!(p.iter().all(|&b| b == 0x80));
    }
    // SAFETY: dq valid per the ioctl contract.
    assert_eq!(
        unsafe { st.ioctl(fd, VIDIOC_QBUF, &mut dq as *mut _ as *mut c_void) },
        0
    );
    // SAFETY: type_ valid (STREAMOFF ignores the argument, like C).
    assert_eq!(
        unsafe { st.ioctl(fd, VIDIOC_STREAMOFF, &mut type_ as *mut _ as *mut c_void) },
        0
    );

    // Full-frame read path now sees the published frame.
    readback.iter_mut().for_each(|b| *b = 0xaa);
    // SAFETY: readback writable for FRAME_BYTES bytes.
    assert_eq!(
        unsafe { st.read_frame(fd, readback.as_mut_ptr(), FRAME_BYTES) },
        FRAME_BYTES as isize
    );
    assert!(readback.iter().all(|&b| b == 0x80));

    // REQBUFS 99 clamps to 8; 0 frees everything.
    assert_eq!(req_bufs(&mut st, fd, 99), V4L2_MAX_BUFS as u32);
    assert_eq!(st.handles[slot].req_count, V4L2_MAX_BUFS as u32);
    assert_eq!(req_bufs(&mut st, fd, 0), 0);
    assert_eq!(st.handles[slot].req_count, 0);
    assert!(st.mmap_buffer(fd, base).is_null());

    // Controls are unsupported, unknown ioctls are ENOTTY.
    set_errno(0);
    // SAFETY: null argument is valid for G_CTRL (rejected with EINVAL).
    assert_eq!(
        unsafe { st.ioctl(fd, VIDIOC_G_CTRL, std::ptr::null_mut()) },
        -1
    );
    assert_eq!(errno(), libc::EINVAL);
    set_errno(0);
    // SAFETY: null argument; unknown request number.
    assert_eq!(
        unsafe { st.ioctl(fd, 0xdead_beef, std::ptr::null_mut()) },
        -1
    );
    assert_eq!(errno(), libc::ENOTTY);

    // Close and duplicate handling.
    // SAFETY: dup has no pointer arguments; fd is a live timerfd.
    let dupfd = unsafe { libc::dup(fd) };
    assert!(dupfd >= 0);
    assert_eq!(st.dup_virtual(fd, dupfd), 0);
    assert!(st.find_handle(dupfd).is_some());
    assert_eq!(st.close_virtual(dupfd), 0);

    assert_eq!(st.close_virtual(fd), 0);
    assert!(st.find_handle(fd).is_none());
    assert_eq!(st.open_count(), 0);

    drop(st);
    drop(fs);
    cleanup_shm();
}

#[test]
fn test_reqbufs_rollback() {
    let _guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    cleanup_shm();
    std::env::remove_var("EVERLIVE_SHM");
    std::env::remove_var("EVERLIVE_SHM_TEST");

    let mut st = V4l2State::new(&TEST_CARD);
    let fd = st.open_virtual(0, 0);
    assert!(fd >= 0);
    let slot = st.find_slot(fd).expect("handle");
    set_format(&mut st, fd, 640, 360);

    st.test_reset_hooks();
    assert_eq!(st.test_live_maps, 0);

    // Fail the third mmap: the two allocated buffers must be rolled back.
    let mut rb = v4l2_requestbuffers {
        count: 4,
        type_: V4L2_BUF_TYPE_VIDEO_CAPTURE,
        memory: V4L2_MEMORY_MMAP,
        ..Default::default()
    };
    st.test_fail_mmap_after(2);
    set_errno(0);
    // SAFETY: rb valid per the ioctl contract.
    assert_eq!(
        unsafe { st.ioctl(fd, VIDIOC_REQBUFS, &mut rb as *mut _ as *mut c_void) },
        -1
    );
    assert_eq!(errno(), libc::ENOMEM);
    assert_eq!(rb.count, 4);
    assert_eq!(st.handles[slot].req_count, 0);
    for b in st.handles[slot].bufs.iter() {
        assert!(b.addr.is_null());
        assert_eq!(b.size, 0);
        assert!(!b.queued);
        assert!(!b.done);
    }
    assert_eq!(st.test_mmap_calls, 3);
    assert_eq!(st.test_munmap_calls, 2);
    assert_eq!(st.test_live_maps, 0);

    let base = TEST_CARD.mmap_base as u64;
    let stride = TEST_CARD.mmap_stride as u64;
    for i in 0..4u64 {
        assert!(st.mmap_buffer(fd, base + i * stride).is_null());
    }
    let mut buf = v4l2_buffer {
        index: 0,
        type_: V4L2_BUF_TYPE_VIDEO_CAPTURE,
        memory: V4L2_MEMORY_MMAP,
        ..Default::default()
    };
    set_errno(0);
    // SAFETY: buf valid per the ioctl contract.
    assert_eq!(
        unsafe { st.ioctl(fd, VIDIOC_QUERYBUF, &mut buf as *mut _ as *mut c_void) },
        -1
    );
    assert_eq!(errno(), libc::EINVAL);

    // The handle must remain usable after a failed allocation.
    st.test_fail_mmap_after(-1);
    // SAFETY: rb valid per the ioctl contract.
    assert_eq!(
        unsafe { st.ioctl(fd, VIDIOC_REQBUFS, &mut rb as *mut _ as *mut c_void) },
        0
    );
    assert_eq!(st.handles[slot].req_count, 4);
    assert_eq!(st.test_live_maps, 4);

    assert_eq!(st.close_virtual(fd), 0);
    assert_eq!(st.test_live_maps, 0);
    assert_eq!(st.open_count(), 0);
    drop(st);
    cleanup_shm();
}

#[test]
fn test_multi_fd_cleanup() {
    let _guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    cleanup_shm();
    std::env::remove_var("EVERLIVE_SHM");
    std::env::remove_var("EVERLIVE_SHM_TEST");

    let baseline_fds = count_open_fds();
    let mut st = V4l2State::new(&TEST_CARD);
    st.test_reset_hooks();

    let fd0 = st.open_virtual(0, 0);
    let fd1 = st.open_virtual(1, 0);
    assert!(fd0 >= 0 && fd1 >= 0 && fd0 != fd1);
    let slot0 = st.find_slot(fd0).expect("h0");
    let slot1 = st.find_slot(fd1).expect("h1");
    assert_ne!(slot0, slot1);
    set_format(&mut st, fd0, 640, 360);
    set_format(&mut st, fd1, 1280, 720);

    assert_eq!(req_bufs(&mut st, fd0, 2), 2);
    assert_eq!(req_bufs(&mut st, fd1, 3), 3);
    assert_eq!(st.handles[slot0].bufs[0].size, 640 * 360 * 2);
    assert_eq!(st.handles[slot1].bufs[0].size, 1280 * 720 * 2);

    for i in 0..st.handles[slot0].req_count as usize {
        assert!(!st.handles[slot0].bufs[i].addr.is_null());
        for j in 0..st.handles[slot1].req_count as usize {
            assert!(!st.handles[slot1].bufs[j].addr.is_null());
            assert_ne!(
                st.handles[slot0].bufs[i].addr,
                st.handles[slot1].bufs[j].addr
            );
        }
    }

    let base = TEST_CARD.mmap_base as u64;
    let stride = TEST_CARD.mmap_stride as u64;
    assert_eq!(
        st.mmap_buffer(fd1, base + 2 * stride),
        st.handles[slot1].bufs[2].addr
    );
    assert!(st.mmap_buffer(fd0, base + 2 * stride).is_null());

    // QBUF/STREAMON on fd0 must not affect fd1.
    let mut buf = v4l2_buffer {
        index: 0,
        type_: V4L2_BUF_TYPE_VIDEO_CAPTURE,
        memory: V4L2_MEMORY_MMAP,
        ..Default::default()
    };
    // SAFETY: buf valid per the ioctl contract.
    assert_eq!(
        unsafe { st.ioctl(fd0, VIDIOC_QBUF, &mut buf as *mut _ as *mut c_void) },
        0
    );
    assert!(st.handles[slot0].bufs[0].queued);
    assert!(!st.handles[slot1].bufs[0].queued);

    let mut type_ = V4L2_BUF_TYPE_VIDEO_CAPTURE as i32;
    // SAFETY: type_ valid (STREAMON ignores the argument, like C).
    assert_eq!(
        unsafe { st.ioctl(fd0, VIDIOC_STREAMON, &mut type_ as *mut _ as *mut c_void) },
        0
    );
    assert!(st.handles[slot0].streaming);
    assert!(!st.handles[slot1].streaming);

    assert_eq!(st.test_live_maps, 5);
    let h1_buf1 = st.handles[slot1].bufs[1].addr;
    assert_eq!(st.close_virtual(fd0), 0);
    assert!(st.find_handle(fd0).is_none());
    assert_eq!(st.find_slot(fd1), Some(slot1));
    assert_eq!(st.handles[slot1].bufs[1].addr, h1_buf1);
    assert_eq!(st.open_count(), 1);
    assert_eq!(st.test_live_maps, 3);

    assert_eq!(st.close_virtual(fd1), 0);
    assert_eq!(st.open_count(), 0);
    assert_eq!(st.test_live_maps, 0);

    // Repeated cycles must not retain timerfds or buffer mappings.
    for _ in 0..8 {
        let fd0 = st.open_virtual(0, 0);
        let fd1 = st.open_virtual(1, 0);
        assert!(fd0 >= 0 && fd1 >= 0);
        set_format(&mut st, fd0, 640, 360);
        set_format(&mut st, fd1, 640, 360);
        assert_eq!(req_bufs(&mut st, fd0, 2), 2);
        assert_eq!(req_bufs(&mut st, fd1, 2), 2);
        assert_eq!(st.close_virtual(fd1), 0);
        assert_eq!(st.close_virtual(fd0), 0);
        assert_eq!(st.test_live_maps, 0);
    }
    assert_eq!(count_open_fds(), baseline_fds);
    drop(st);
    cleanup_shm();
}

#[test]
fn test_nonblock_dqbuf() {
    let _guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    cleanup_shm();
    std::env::remove_var("EVERLIVE_SHM");
    std::env::remove_var("EVERLIVE_SHM_TEST");

    let mut st = V4l2State::new(&TEST_CARD);
    let fd = st.open_virtual(0, libc::O_NONBLOCK);
    assert!(fd >= 0);
    let slot = st.find_slot(fd).expect("handle");
    assert!(st.handles[slot].nonblock);
    set_format(&mut st, fd, 640, 360);
    // A long interval makes the second DQBUF deterministic.
    st.handles[slot].fps_num = 1;
    st.handles[slot].fps_den = 1;

    assert_eq!(req_bufs(&mut st, fd, 2), 2);

    let mut buf = v4l2_buffer {
        index: 0,
        type_: V4L2_BUF_TYPE_VIDEO_CAPTURE,
        memory: V4L2_MEMORY_MMAP,
        ..Default::default()
    };
    // SAFETY: buf valid per the ioctl contract.
    assert_eq!(
        unsafe { st.ioctl(fd, VIDIOC_QBUF, &mut buf as *mut _ as *mut c_void) },
        0
    );
    let mut type_ = V4L2_BUF_TYPE_VIDEO_CAPTURE as i32;
    // SAFETY: type_ valid (STREAMON ignores the argument, like C).
    assert_eq!(
        unsafe { st.ioctl(fd, VIDIOC_STREAMON, &mut type_ as *mut _ as *mut c_void) },
        0
    );

    // Let the timerfd's initial 1 ms tick become readable.
    sleep_us(30_000);
    let mut dq = v4l2_buffer {
        type_: V4L2_BUF_TYPE_VIDEO_CAPTURE,
        memory: V4L2_MEMORY_MMAP,
        ..Default::default()
    };
    // SAFETY: dq valid per the ioctl contract.
    assert_eq!(
        unsafe { st.ioctl(fd, VIDIOC_DQBUF, &mut dq as *mut _ as *mut c_void) },
        0
    );
    assert_eq!(dq.index, 0);

    let mut q = v4l2_buffer {
        index: 0,
        type_: V4L2_BUF_TYPE_VIDEO_CAPTURE,
        memory: V4L2_MEMORY_MMAP,
        ..Default::default()
    };
    // SAFETY: q valid per the ioctl contract.
    assert_eq!(
        unsafe { st.ioctl(fd, VIDIOC_QBUF, &mut q as *mut _ as *mut c_void) },
        0
    );

    // Nothing is ready; O_NONBLOCK must return EAGAIN without the 1 s wait.
    let started = std::time::Instant::now();
    set_errno(0);
    let mut dq2 = v4l2_buffer {
        type_: V4L2_BUF_TYPE_VIDEO_CAPTURE,
        memory: V4L2_MEMORY_MMAP,
        ..Default::default()
    };
    // SAFETY: dq2 valid per the ioctl contract.
    assert_eq!(
        unsafe { st.ioctl(fd, VIDIOC_DQBUF, &mut dq2 as *mut _ as *mut c_void) },
        -1
    );
    assert_eq!(errno(), libc::EAGAIN);
    assert!(started.elapsed().as_millis() < 100);

    // SAFETY: type_ valid (STREAMOFF ignores the argument, like C).
    assert_eq!(
        unsafe { st.ioctl(fd, VIDIOC_STREAMOFF, &mut type_ as *mut _ as *mut c_void) },
        0
    );
    assert_eq!(st.close_virtual(fd), 0);
    drop(st);
    cleanup_shm();
}

#[test]
fn test_absent_store() {
    let _guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    cleanup_shm();
    std::env::remove_var("EVERLIVE_SHM");
    std::env::remove_var("EVERLIVE_SHM_TEST");

    // No frame store exists: reads must produce black frames.
    let mut st = V4l2State::new(&TEST_CARD);
    let fd = st.open_virtual(0, 0);
    assert!(fd >= 0);
    set_format(&mut st, fd, 640, 360);

    let mut frame = vec![0xaau8; FRAME_BYTES];
    // SAFETY: frame writable for FRAME_BYTES bytes.
    assert_eq!(
        unsafe { st.read_frame(fd, frame.as_mut_ptr(), FRAME_BYTES) },
        FRAME_BYTES as isize
    );
    assert!(frame.iter().all(|&b| b == 0));

    assert_eq!(st.close_virtual(fd), 0);
    drop(st);
    cleanup_shm();
}

#[test]
fn test_shm_env_override_and_cam_isolation() {
    let _guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    cleanup_shm();

    let alt_shm = format!("/ev_shim_alt_{}", std::process::id());
    shm_unlink(&alt_shm);
    let alt_fs = create_test_store(&alt_shm, "0000:85:00.0");

    // EVERLIVE_SHM redirects TEST_CARD to alt_shm.
    std::env::set_var("EVERLIVE_SHM", &alt_shm);
    std::env::remove_var("EVERLIVE_SHM_TEST");
    {
        let mut st = V4l2State::new(&TEST_CARD);
        let fd = st.open_virtual(0, 0);
        assert!(fd >= 0);
        let mut cap = v4l2_capability {
            driver: [0; 16],
            card: [0; 32],
            bus_info: [0; 32],
            version: 0,
            capabilities: 0,
            device_caps: 0,
            reserved: [0; 3],
        };
        // SAFETY: cap valid per the ioctl contract.
        assert_eq!(
            unsafe { st.ioctl(fd, VIDIOC_QUERYCAP, &mut cap as *mut _ as *mut c_void) },
            0
        );
        // SAFETY: filled by the ioctl; bus_info is NUL-terminated.
        unsafe {
            let bus = std::ffi::CStr::from_ptr(cap.bus_info.as_ptr() as *const _);
            assert_eq!(bus.to_bytes(), b"PCI:0000:85:00.0-hdmi1");
        }
        assert_eq!(st.close_virtual(fd), 0);
    }

    // everlive-cam ignores the generic EVERLIVE_SHM (stacked PiP safety).
    {
        let mut st = V4l2State::new(&CAM_TEST_CARD);
        let fd = st.open_virtual(0, 0);
        assert!(fd >= 0);
        let mut cap = v4l2_capability {
            driver: [0; 16],
            card: [0; 32],
            bus_info: [0; 32],
            version: 0,
            capabilities: 0,
            device_caps: 0,
            reserved: [0; 3],
        };
        // SAFETY: cap valid per the ioctl contract.
        assert_eq!(
            unsafe { st.ioctl(fd, VIDIOC_QUERYCAP, &mut cap as *mut _ as *mut c_void) },
            0
        );
        // SAFETY: filled by the ioctl; bus_info is NUL-terminated.
        unsafe {
            let bus = std::ffi::CStr::from_ptr(cap.bus_info.as_ptr() as *const _);
            assert_eq!(bus.to_bytes(), b"PCI:everlive:cam-hdmi1");
        }
        assert_eq!(st.close_virtual(fd), 0);
    }

    std::env::remove_var("EVERLIVE_SHM");
    drop(alt_fs);
    shm_unlink(&alt_shm);
    cleanup_shm();
}
