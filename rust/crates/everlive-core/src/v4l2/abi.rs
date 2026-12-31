// SPDX-License-Identifier: GPL-2.0-only
//! V4L2 userspace ABI — struct layouts and constants from `<linux/videodev2.h>`.
//!
//! Every layout and constant in this module was extracted from the system
//! kernel header with a C probe (sizeof/offsetof/constant dump) and is
//! asserted in `tests/test_v4l2_abi.rs`. The virtual camera state machine
//! and the `everlive_camd` daemon both speak this ABI, so any drift here is
//! a wire-compatibility break with real V4L2 clients (OBS, v4l2-ctl, ...).

#![allow(non_snake_case)]
#![allow(non_camel_case_types)]
#![allow(dead_code)]

use std::ffi::c_void;

// ---------------------------------------------------------------------------
// Pixel formats (fourcc)
// ---------------------------------------------------------------------------

pub const fn v4l2_fourcc(a: u8, b: u8, c: u8, d: u8) -> u32 {
    (a as u32) | ((b as u32) << 8) | ((c as u32) << 16) | ((d as u32) << 24)
}

pub const V4L2_PIX_FMT_YUYV: u32 = v4l2_fourcc(b'Y', b'U', b'Y', b'V');
pub const V4L2_PIX_FMT_UYVY: u32 = v4l2_fourcc(b'U', b'Y', b'V', b'Y');
pub const V4L2_PIX_FMT_NV12: u32 = v4l2_fourcc(b'N', b'V', b'1', b'2');
pub const V4L2_PIX_FMT_YUV420: u32 = v4l2_fourcc(b'Y', b'U', b'1', b'2');
pub const V4L2_PIX_FMT_RGB24: u32 = v4l2_fourcc(b'R', b'G', b'B', b'3');
pub const V4L2_PIX_FMT_BGR24: u32 = v4l2_fourcc(b'B', b'G', b'R', b'3');
pub const V4L2_PIX_FMT_XBGR32: u32 = v4l2_fourcc(b'X', b'R', b'2', b'4');
pub const V4L2_PIX_FMT_BGR32: u32 = v4l2_fourcc(b'B', b'G', b'R', b'4');
pub const V4L2_PIX_FMT_MJPEG: u32 = v4l2_fourcc(b'M', b'J', b'P', b'G');

// ---------------------------------------------------------------------------
// Buffer types / memory / fields
// ---------------------------------------------------------------------------

pub const V4L2_BUF_TYPE_VIDEO_CAPTURE: u32 = 1;
pub const V4L2_BUF_TYPE_VIDEO_OUTPUT: u32 = 2;
pub const V4L2_MEMORY_MMAP: u32 = 1;
pub const V4L2_FIELD_NONE: u32 = 1;

// ---------------------------------------------------------------------------
// Capabilities
// ---------------------------------------------------------------------------

pub const V4L2_CAP_VIDEO_CAPTURE: u32 = 0x0000_0001;
pub const V4L2_CAP_STREAMING: u32 = 0x0400_0000;
pub const V4L2_CAP_READWRITE: u32 = 0x0100_0000;
pub const V4L2_CAP_DEVICE_CAPS: u32 = 0x8000_0000;
pub const V4L2_CAP_TIMEPERFRAME: u32 = 0x0000_1000;

// ---------------------------------------------------------------------------
// Enumeration types
// ---------------------------------------------------------------------------

pub const V4L2_FRMSIZE_TYPE_DISCRETE: u32 = 1;
pub const V4L2_FRMIVAL_TYPE_DISCRETE: u32 = 1;
pub const V4L2_INPUT_TYPE_CAMERA: u32 = 2;

// ---------------------------------------------------------------------------
// Buffer flags
// ---------------------------------------------------------------------------

pub const V4L2_BUF_FLAG_MAPPED: u32 = 0x0000_0001;
pub const V4L2_BUF_FLAG_QUEUED: u32 = 0x0000_0002;
pub const V4L2_BUF_FLAG_DONE: u32 = 0x0000_0004;
pub const V4L2_BUF_FLAG_ERROR: u32 = 0x0000_0040;
pub const V4L2_BUF_FLAG_TIMESTAMP_MONOTONIC: u32 = 0x0000_2000;

// ---------------------------------------------------------------------------
// Colorspace / encoding
// ---------------------------------------------------------------------------

pub const V4L2_COLORSPACE_SMPTE170M: u32 = 1;
pub const V4L2_COLORSPACE_REC709: u32 = 3;
pub const V4L2_COLORSPACE_SRGB: u32 = 8;
pub const V4L2_COLORSPACE_BT2020: u32 = 10;
pub const V4L2_YCBCR_ENC_709: u32 = 2;
pub const V4L2_QUANTIZATION_LIM_RANGE: u32 = 2;
pub const V4L2_XFER_FUNC_709: u32 = 1;
pub const V4L2_XFER_FUNC_SMPTE2084: u32 = 7;

// ---------------------------------------------------------------------------
// Structs (layouts verified against <linux/videodev2.h>, x86_64)
// ---------------------------------------------------------------------------

#[repr(C)]
#[derive(Clone, Copy)]
pub struct v4l2_capability {
    pub driver: [u8; 16],
    pub card: [u8; 32],
    pub bus_info: [u8; 32],
    pub version: u32,
    pub capabilities: u32,
    pub device_caps: u32,
    pub reserved: [u32; 3],
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct v4l2_fmtdesc {
    pub index: u32,
    pub type_: u32,
    pub flags: u32,
    pub description: [u8; 32],
    pub pixelformat: u32,
    pub mbus_code: u32,
    pub reserved: [u32; 3],
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct v4l2_pix_format {
    pub width: u32,
    pub height: u32,
    pub pixelformat: u32,
    pub field: u32,
    pub bytesperline: u32,
    pub sizeimage: u32,
    pub colorspace: u32,
    pub priv_: u32,
    pub flags: u32,
    pub ycbcr_enc: u32,
    pub quantization: u32,
    pub xfer_func: u32,
}

// The C union contains struct v4l2_window (pointer members), which forces
// 8-byte alignment; `align_force` reproduces that so `fmt` lands at offset 8.
#[repr(C)]
#[derive(Clone, Copy)]
pub union v4l2_format_union {
    pub pix: v4l2_pix_format,
    pub raw_data: [u8; 200],
    pub align_force: u64,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct v4l2_format {
    pub type_: u32,
    pub fmt: v4l2_format_union,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct v4l2_discrete_probe {
    pub width: u32,
    pub height: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub union v4l2_frmsize_discrete_union {
    pub discrete: v4l2_discrete_probe,
    pub stepwise: v4l2_stepwise_size,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct v4l2_stepwise_size {
    pub min_width: u32,
    pub max_width: u32,
    pub step_width: u32,
    pub min_height: u32,
    pub max_height: u32,
    pub step_height: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct v4l2_frmsizeenum {
    pub index: u32,
    pub pixel_format: u32,
    pub type_: u32,
    pub u: v4l2_frmsize_discrete_union,
    pub reserved: [u32; 2],
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct v4l2_fract {
    pub numerator: u32,
    pub denominator: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct v4l2_stepwise_interval {
    pub min: v4l2_fract,
    pub max: v4l2_fract,
    pub step: v4l2_fract,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub union v4l2_frmival_union {
    pub discrete: v4l2_fract,
    pub stepwise: v4l2_stepwise_interval,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct v4l2_frmivalenum {
    pub index: u32,
    pub pixel_format: u32,
    pub width: u32,
    pub height: u32,
    pub type_: u32,
    pub u: v4l2_frmival_union,
    pub reserved: [u32; 2],
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct v4l2_input {
    pub index: u32,
    pub name: [u8; 32],
    pub type_: u32,
    pub audioset: u32,
    pub tuner: u32,
    pub std: u64, // v4l2_std_id
    pub status: u32,
    pub capabilities: u32,
    pub reserved: [u32; 3],
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct v4l2_timecode {
    pub type_: u32,
    pub flags: u32,
    pub frames: u8,
    pub seconds: u8,
    pub minutes: u8,
    pub hours: u8,
    pub userbits: [u8; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct v4l2_captureparm {
    pub capability: u32,
    pub capturemode: u32,
    pub timeperframe: v4l2_fract,
    pub extendedmode: u32,
    pub readbuffers: u32,
    pub reserved: [u32; 4],
}

#[repr(C)]
#[derive(Clone, Copy)]
pub union v4l2_streamparm_union {
    pub capture: v4l2_captureparm,
    pub raw_data: [u8; 200],
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct v4l2_streamparm {
    pub type_: u32,
    pub parm: v4l2_streamparm_union,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct v4l2_requestbuffers {
    pub count: u32,
    pub type_: u32,
    pub memory: u32,
    pub capabilities: u32,
    pub flags: u8,
    pub reserved: [u8; 3],
}

#[repr(C)]
#[derive(Clone, Copy)]
pub union v4l2_buffer_m_union {
    pub offset: u32,
    pub userptr: usize,
    pub fd: i32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct v4l2_buffer {
    pub index: u32,
    pub type_: u32,
    pub bytesused: u32,
    pub flags: u32,
    pub field: u32,
    pub timestamp: libc::timeval,
    pub timecode: v4l2_timecode,
    pub sequence: u32,
    pub memory: u32,
    pub m: v4l2_buffer_m_union,
    pub length: u32,
    pub reserved2: u32,
    pub request_fd: i32,
}

impl Default for v4l2_buffer {
    fn default() -> Self {
        // SAFETY: all-zero is a valid representation for this C struct.
        unsafe { std::mem::zeroed() }
    }
}

// ---------------------------------------------------------------------------
// ioctl request numbers
// ---------------------------------------------------------------------------
// _IOC(dir, type, nr, size) = dir<<30 | type<<8 | nr | size<<16
// V4L2 uses type 'V' (0x56); verified against <linux/videodev2.h>.

const IOC_WRITE: u64 = 1;
const IOC_READ: u64 = 2;
const IOC_DIRMASK: u64 = IOC_WRITE | IOC_READ;

const fn ioc(dir: u64, type_: u64, nr: u64, size: u64) -> u64 {
    (dir << 30) | (type_ << 8) | nr | (size << 16)
}

const fn ior(type_: u64, nr: u64, size: u64) -> u64 {
    ioc(IOC_READ, type_, nr, size)
}

const fn iow(type_: u64, nr: u64, size: u64) -> u64 {
    ioc(IOC_WRITE, type_, nr, size)
}

const fn iowr(type_: u64, nr: u64, size: u64) -> u64 {
    ioc(IOC_DIRMASK, type_, nr, size)
}

const V4L2_IOC_TYPE: u64 = b'V' as u64;
const SIZE_CAPABILITY: u64 = 104;
const SIZE_FMTDESC: u64 = 64;
const SIZE_FORMAT: u64 = 208;
const SIZE_FRAMESIZE: u64 = 44;
const SIZE_FRMIVAL: u64 = 52;
const SIZE_INPUT: u64 = 80;
const SIZE_STREAMPARM: u64 = 204;
const SIZE_REQUESTBUFFERS: u64 = 20;
const SIZE_BUFFER: u64 = 88;
const SIZE_INT: u64 = 4;
const SIZE_QUERYCTRL: u64 = 68;
const SIZE_QUERY_EXT_CTRL: u64 = 232;
const SIZE_QUERYMENU: u64 = 44;
const SIZE_CTRL: u64 = 8;
const SIZE_EXT_CTRLS: u64 = 32;

pub const VIDIOC_QUERYCAP: u64 = ior(V4L2_IOC_TYPE, 0, SIZE_CAPABILITY);
pub const VIDIOC_ENUM_FMT: u64 = iowr(V4L2_IOC_TYPE, 2, SIZE_FMTDESC);
pub const VIDIOC_G_FMT: u64 = iowr(V4L2_IOC_TYPE, 4, SIZE_FORMAT);
pub const VIDIOC_S_FMT: u64 = iowr(V4L2_IOC_TYPE, 5, SIZE_FORMAT);
pub const VIDIOC_REQBUFS: u64 = iowr(V4L2_IOC_TYPE, 8, SIZE_REQUESTBUFFERS);
pub const VIDIOC_QUERYBUF: u64 = iowr(V4L2_IOC_TYPE, 9, SIZE_BUFFER);
pub const VIDIOC_G_FBUF: u64 = ior(V4L2_IOC_TYPE, 10, 32);
pub const VIDIOC_S_FBUF: u64 = iow(V4L2_IOC_TYPE, 11, 32);
pub const VIDIOC_OVERLAY: u64 = iow(V4L2_IOC_TYPE, 14, SIZE_INT);
pub const VIDIOC_QBUF: u64 = iowr(V4L2_IOC_TYPE, 15, SIZE_BUFFER);
pub const VIDIOC_DQBUF: u64 = iowr(V4L2_IOC_TYPE, 17, SIZE_BUFFER);
pub const VIDIOC_STREAMON: u64 = iow(V4L2_IOC_TYPE, 18, SIZE_INT);
pub const VIDIOC_STREAMOFF: u64 = iow(V4L2_IOC_TYPE, 19, SIZE_INT);
pub const VIDIOC_G_PARM: u64 = iowr(V4L2_IOC_TYPE, 21, SIZE_STREAMPARM);
pub const VIDIOC_S_PARM: u64 = iowr(V4L2_IOC_TYPE, 22, SIZE_STREAMPARM);
pub const VIDIOC_G_STD: u64 = ior(V4L2_IOC_TYPE, 23, 8);
pub const VIDIOC_S_STD: u64 = iow(V4L2_IOC_TYPE, 24, 8);
pub const VIDIOC_ENUMINPUT: u64 = iowr(V4L2_IOC_TYPE, 26, SIZE_INPUT);
pub const VIDIOC_G_CTRL: u64 = iowr(V4L2_IOC_TYPE, 27, SIZE_CTRL);
pub const VIDIOC_S_CTRL: u64 = iowr(V4L2_IOC_TYPE, 28, SIZE_CTRL);
pub const VIDIOC_G_INPUT: u64 = ior(V4L2_IOC_TYPE, 38, SIZE_INT);
pub const VIDIOC_S_INPUT: u64 = iowr(V4L2_IOC_TYPE, 39, SIZE_INT);
pub const VIDIOC_QUERYCTRL: u64 = iowr(V4L2_IOC_TYPE, 36, SIZE_QUERYCTRL);
pub const VIDIOC_QUERYMENU: u64 = iowr(V4L2_IOC_TYPE, 37, SIZE_QUERYMENU);
pub const VIDIOC_ENUM_FRAMESIZES: u64 = iowr(V4L2_IOC_TYPE, 74, SIZE_FRAMESIZE);
pub const VIDIOC_ENUM_FRAMEINTERVALS: u64 = iowr(V4L2_IOC_TYPE, 75, SIZE_FRMIVAL);
pub const VIDIOC_G_EXT_CTRLS: u64 = iowr(V4L2_IOC_TYPE, 71, SIZE_EXT_CTRLS);
pub const VIDIOC_S_EXT_CTRLS: u64 = iowr(V4L2_IOC_TYPE, 72, SIZE_EXT_CTRLS);
pub const VIDIOC_TRY_EXT_CTRLS: u64 = iowr(V4L2_IOC_TYPE, 73, SIZE_EXT_CTRLS);
pub const VIDIOC_QUERY_EXT_CTRL: u64 = iowr(V4L2_IOC_TYPE, 103, SIZE_QUERY_EXT_CTRL);
pub const VIDIOC_TRY_FMT: u64 = iowr(V4L2_IOC_TYPE, 64, SIZE_FORMAT);

/// Helper for the camd daemon: issue an ioctl retrying on EINTR.
///
/// # SAFETY
/// `arg` must be a valid pointer for the given request (or null when the
/// request takes no argument), exactly as with libc::ioctl.
pub unsafe fn xioctl(fd: i32, request: u64, arg: *mut c_void) -> i32 {
    loop {
        // SAFETY: caller upholds the ioctl contract for `arg`.
        let r = unsafe { libc::ioctl(fd, request as libc::c_ulong, arg) };
        if r < 0 && std::io::Error::last_os_error().raw_os_error() == Some(libc::EINTR) {
            continue;
        }
        return r;
    }
}
