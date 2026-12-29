// SPDX-License-Identifier: GPL-2.0-only
//! ABI assertions for the V4L2 module: every struct layout and ioctl constant
//! must match `<linux/videodev2.h>` exactly (values extracted with a C probe
//! on the build host, x86_64).

use everlive_core::v4l2::abi::*;
use std::mem::{align_of, size_of};

#[test]
fn test_v4l2_struct_sizes() {
    assert_eq!(size_of::<v4l2_capability>(), 104);
    assert_eq!(align_of::<v4l2_capability>(), 4);
    assert_eq!(size_of::<v4l2_fmtdesc>(), 64);
    assert_eq!(size_of::<v4l2_pix_format>(), 48);
    assert_eq!(size_of::<v4l2_format>(), 208);
    assert_eq!(align_of::<v4l2_format>(), 8);
    assert_eq!(size_of::<v4l2_frmsizeenum>(), 44);
    assert_eq!(size_of::<v4l2_frmivalenum>(), 52);
    assert_eq!(size_of::<v4l2_input>(), 80);
    assert_eq!(align_of::<v4l2_input>(), 8);
    assert_eq!(size_of::<v4l2_timecode>(), 16);
    assert_eq!(size_of::<v4l2_captureparm>(), 40);
    assert_eq!(size_of::<v4l2_streamparm>(), 204);
    assert_eq!(size_of::<v4l2_requestbuffers>(), 20);
    assert_eq!(size_of::<v4l2_buffer>(), 88);
    assert_eq!(align_of::<v4l2_buffer>(), 8);
}

#[test]
fn test_v4l2_struct_field_offsets() {
    use std::mem::offset_of;

    // v4l2_capability
    assert_eq!(offset_of!(v4l2_capability, driver), 0);
    assert_eq!(offset_of!(v4l2_capability, card), 16);
    assert_eq!(offset_of!(v4l2_capability, bus_info), 48);
    assert_eq!(offset_of!(v4l2_capability, version), 80);
    assert_eq!(offset_of!(v4l2_capability, capabilities), 84);
    assert_eq!(offset_of!(v4l2_capability, device_caps), 88);

    // v4l2_fmtdesc
    assert_eq!(offset_of!(v4l2_fmtdesc, index), 0);
    assert_eq!(offset_of!(v4l2_fmtdesc, type_), 4);
    assert_eq!(offset_of!(v4l2_fmtdesc, flags), 8);
    assert_eq!(offset_of!(v4l2_fmtdesc, description), 12);
    assert_eq!(offset_of!(v4l2_fmtdesc, pixelformat), 44);

    // v4l2_pix_format
    assert_eq!(offset_of!(v4l2_pix_format, width), 0);
    assert_eq!(offset_of!(v4l2_pix_format, height), 4);
    assert_eq!(offset_of!(v4l2_pix_format, pixelformat), 8);
    assert_eq!(offset_of!(v4l2_pix_format, field), 12);
    assert_eq!(offset_of!(v4l2_pix_format, bytesperline), 16);
    assert_eq!(offset_of!(v4l2_pix_format, sizeimage), 20);
    assert_eq!(offset_of!(v4l2_pix_format, colorspace), 24);
    assert_eq!(offset_of!(v4l2_pix_format, ycbcr_enc), 36);
    assert_eq!(offset_of!(v4l2_pix_format, quantization), 40);
    assert_eq!(offset_of!(v4l2_pix_format, xfer_func), 44);

    // v4l2_format: type at 0, fmt.pix at 8 (union is 8-byte aligned)
    assert_eq!(offset_of!(v4l2_format, type_), 0);
    assert_eq!(offset_of!(v4l2_format, fmt), 8);

    // v4l2_frmsizeenum
    assert_eq!(offset_of!(v4l2_frmsizeenum, index), 0);
    assert_eq!(offset_of!(v4l2_frmsizeenum, pixel_format), 4);
    assert_eq!(offset_of!(v4l2_frmsizeenum, type_), 8);
    assert_eq!(offset_of!(v4l2_frmsizeenum, u), 12);

    // v4l2_frmivalenum
    assert_eq!(offset_of!(v4l2_frmivalenum, index), 0);
    assert_eq!(offset_of!(v4l2_frmivalenum, pixel_format), 4);
    assert_eq!(offset_of!(v4l2_frmivalenum, width), 8);
    assert_eq!(offset_of!(v4l2_frmivalenum, height), 12);
    assert_eq!(offset_of!(v4l2_frmivalenum, type_), 16);
    assert_eq!(offset_of!(v4l2_frmivalenum, u), 20);

    // v4l2_input (note the u64 v4l2_std_id forces 8-byte alignment)
    assert_eq!(offset_of!(v4l2_input, index), 0);
    assert_eq!(offset_of!(v4l2_input, name), 4);
    assert_eq!(offset_of!(v4l2_input, type_), 36);
    assert_eq!(offset_of!(v4l2_input, status), 56);

    // v4l2_captureparm
    assert_eq!(offset_of!(v4l2_captureparm, capability), 0);
    assert_eq!(offset_of!(v4l2_captureparm, capturemode), 4);
    assert_eq!(offset_of!(v4l2_captureparm, timeperframe), 8);
    assert_eq!(offset_of!(v4l2_captureparm, extendedmode), 16);
    assert_eq!(offset_of!(v4l2_captureparm, readbuffers), 20);

    // v4l2_streamparm
    assert_eq!(offset_of!(v4l2_streamparm, type_), 0);
    assert_eq!(offset_of!(v4l2_streamparm, parm), 4);

    // v4l2_requestbuffers
    assert_eq!(offset_of!(v4l2_requestbuffers, count), 0);
    assert_eq!(offset_of!(v4l2_requestbuffers, type_), 4);
    assert_eq!(offset_of!(v4l2_requestbuffers, memory), 8);

    // v4l2_buffer
    assert_eq!(offset_of!(v4l2_buffer, index), 0);
    assert_eq!(offset_of!(v4l2_buffer, type_), 4);
    assert_eq!(offset_of!(v4l2_buffer, bytesused), 8);
    assert_eq!(offset_of!(v4l2_buffer, flags), 12);
    assert_eq!(offset_of!(v4l2_buffer, field), 16);
    assert_eq!(offset_of!(v4l2_buffer, timestamp), 24);
    assert_eq!(offset_of!(v4l2_buffer, timecode), 40);
    assert_eq!(offset_of!(v4l2_buffer, sequence), 56);
    assert_eq!(offset_of!(v4l2_buffer, memory), 60);
    assert_eq!(offset_of!(v4l2_buffer, m), 64);
    assert_eq!(offset_of!(v4l2_buffer, length), 72);
    assert_eq!(offset_of!(v4l2_buffer, request_fd), 80);
}

#[test]
fn test_v4l2_ioctl_constants() {
    // All values verified against <linux/videodev2.h> with a C probe.
    assert_eq!(VIDIOC_QUERYCAP, 0x8068_5600);
    assert_eq!(VIDIOC_ENUM_FMT, 0xc040_5602);
    assert_eq!(VIDIOC_G_FMT, 0xc0d0_5604);
    assert_eq!(VIDIOC_S_FMT, 0xc0d0_5605);
    assert_eq!(VIDIOC_TRY_FMT, 0xc0d0_5640);
    assert_eq!(VIDIOC_ENUM_FRAMESIZES, 0xc02c_564a);
    assert_eq!(VIDIOC_ENUM_FRAMEINTERVALS, 0xc034_564b);
    assert_eq!(VIDIOC_ENUMINPUT, 0xc050_561a);
    assert_eq!(VIDIOC_G_INPUT, 0x8004_5626);
    assert_eq!(VIDIOC_S_INPUT, 0xc004_5627);
    assert_eq!(VIDIOC_G_PARM, 0xc0cc_5615);
    assert_eq!(VIDIOC_S_PARM, 0xc0cc_5616);
    assert_eq!(VIDIOC_REQBUFS, 0xc014_5608);
    assert_eq!(VIDIOC_QUERYBUF, 0xc058_5609);
    assert_eq!(VIDIOC_QBUF, 0xc058_560f);
    assert_eq!(VIDIOC_DQBUF, 0xc058_5611);
    assert_eq!(VIDIOC_STREAMON, 0x4004_5612);
    assert_eq!(VIDIOC_STREAMOFF, 0x4004_5613);
    assert_eq!(VIDIOC_QUERYCTRL, 0xc044_5624);
    assert_eq!(VIDIOC_QUERY_EXT_CTRL, 0xc0e8_5667);
    assert_eq!(VIDIOC_QUERYMENU, 0xc02c_5625);
    assert_eq!(VIDIOC_G_CTRL, 0xc008_561b);
    assert_eq!(VIDIOC_S_CTRL, 0xc008_561c);
    assert_eq!(VIDIOC_G_EXT_CTRLS, 0xc020_5647);
    assert_eq!(VIDIOC_S_EXT_CTRLS, 0xc020_5648);
    assert_eq!(VIDIOC_TRY_EXT_CTRLS, 0xc020_5649);
}

#[test]
fn test_v4l2_pixfmt_constants() {
    assert_eq!(V4L2_PIX_FMT_YUYV, 0x5659_5559);
    assert_eq!(V4L2_PIX_FMT_UYVY, 0x5956_5955);
    assert_eq!(V4L2_PIX_FMT_NV12, 0x3231_564e);
    assert_eq!(V4L2_PIX_FMT_YUV420, 0x3231_5559);
    assert_eq!(V4L2_PIX_FMT_RGB24, 0x3342_4752);
    assert_eq!(V4L2_PIX_FMT_BGR24, 0x3352_4742);
    assert_eq!(V4L2_PIX_FMT_XBGR32, 0x3432_5258);
    assert_eq!(V4L2_PIX_FMT_BGR32, 0x3452_4742);
    assert_eq!(V4L2_PIX_FMT_MJPEG, 0x4750_4a4d);
}

#[test]
fn test_v4l2_misc_constants() {
    assert_eq!(V4L2_BUF_TYPE_VIDEO_CAPTURE, 1);
    assert_eq!(V4L2_BUF_TYPE_VIDEO_OUTPUT, 2);
    assert_eq!(V4L2_MEMORY_MMAP, 1);
    assert_eq!(V4L2_FIELD_NONE, 1);
    assert_eq!(V4L2_CAP_VIDEO_CAPTURE, 0x1);
    assert_eq!(V4L2_CAP_STREAMING, 0x0400_0000);
    assert_eq!(V4L2_CAP_READWRITE, 0x0100_0000);
    assert_eq!(V4L2_CAP_DEVICE_CAPS, 0x8000_0000);
    assert_eq!(V4L2_CAP_TIMEPERFRAME, 0x1000);
    assert_eq!(V4L2_FRMSIZE_TYPE_DISCRETE, 1);
    assert_eq!(V4L2_FRMIVAL_TYPE_DISCRETE, 1);
    assert_eq!(V4L2_INPUT_TYPE_CAMERA, 2);
    assert_eq!(V4L2_BUF_FLAG_MAPPED, 0x1);
    assert_eq!(V4L2_BUF_FLAG_QUEUED, 0x2);
    assert_eq!(V4L2_BUF_FLAG_DONE, 0x4);
    assert_eq!(V4L2_BUF_FLAG_ERROR, 0x40);
    assert_eq!(V4L2_BUF_FLAG_TIMESTAMP_MONOTONIC, 0x2000);
    assert_eq!(V4L2_COLORSPACE_REC709, 3);
    assert_eq!(V4L2_COLORSPACE_SRGB, 8);
    assert_eq!(V4L2_YCBCR_ENC_709, 2);
    assert_eq!(V4L2_QUANTIZATION_LIM_RANGE, 2);
    assert_eq!(V4L2_XFER_FUNC_709, 1);
}

#[test]
fn test_v4l2_card_descriptors() {
    use everlive_core::v4l2::card::*;

    // GC573: /dev/video63
    assert_eq!(GC573_CARD.node_base, 63);
    assert_eq!(GC573_CARD.port_count, 1);
    assert_eq!(GC573_CARD.shm_name, "/gc573_v4l2_shm");
    assert_eq!(GC573_CARD.mmap_base, 0x5000_0000);
    assert_eq!(GC573_CARD.mmap_stride, 0x0200_0000);
    assert_eq!(GC573_CARD.sizes.len(), 5);
    assert_eq!(GC573_CARD.fps_denominators, &[60, 120, 240, 144, 30, 50]);

    // GC570D: /dev/video60 + /dev/video61
    assert_eq!(GC570D_CARD.node_base, 60);
    assert_eq!(GC570D_CARD.port_count, 2);
    assert_eq!(GC570D_CARD.shm_name, "/gc570d_v4l2_shm");
    assert_eq!(GC570D_CARD.mmap_base, 0x4000_0000);
    assert_eq!(GC570D_CARD.mmap_stride, 0x0080_0000);
    assert_eq!(GC570D_CARD.bus_suffixes, ["-hdmi1", "-hdmi2"]);
    assert_eq!(GC570D_CARD.fps_denominators, &[60, 30, 50]);

    // HWS UHD: /dev/video64
    assert_eq!(HWSUHD_CARD.node_base, 64);
    assert_eq!(HWSUHD_CARD.shm_name, "/hwsuhd_v4l2_shm");
    assert_eq!(HWSUHD_CARD.mmap_base, 0x6000_0000);

    // Webcam bridge: /dev/video65
    assert_eq!(CAM_CARD.node_base, 65);
    assert_eq!(CAM_CARD.shm_name, "/everlive_cam_v4l2_shm");
    assert_eq!(CAM_CARD.mmap_base, 0x7000_0000);
    assert_eq!(CAM_CARD.slug, "everlive-cam");
    assert_eq!(CAM_CARD.fps_denominators, &[30, 60, 25, 24]);

    // mmap ranges must be disjoint across cards (co-load safety).
    let bases = [
        GC573_CARD.mmap_base,
        GC570D_CARD.mmap_base,
        HWSUHD_CARD.mmap_base,
        CAM_CARD.mmap_base,
    ];
    for (i, a) in bases.iter().enumerate() {
        for b in bases.iter().skip(i + 1) {
            assert_ne!(a, b, "mmap_base ranges must be disjoint");
        }
    }
}
