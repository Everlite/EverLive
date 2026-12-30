// SPDX-License-Identifier: GPL-2.0-only
//! everlive_camd — EverLive webcam bridge.
//!
//! Rust port of `tools/everlive-cam/src/everlive_camd.c`. Opens a V4L2
//! webcam once and publishes every frame as YUY2 into an EverLive frame
//! store (`/dev/shm/everlive_cam_v4l2_shm` by default). Readers use the
//! camera concurrently through `libeverlive-cam-v4l2.so` (virtual node
//! /dev/video65).
//!
//! Parity notes / documented deviations from the C original:
//! * **MJPEG is not supported.** The C daemon decodes MJPEG via libavcodec
//!   when built with HAVE_LIBAV; this port keeps the libc-only dependency
//!   constraint, so the negotiation order is YUYV -> NV12 only and the
//!   "no usable format" message reads "(YUYV/NV12)".
//! * Frame copies validate the mapped buffer length before reading (the C
//!   code trusts the driver's bytesperline/height and can read past the
//!   mapping); a frame that would read out of bounds is dropped instead.
//! * Argument parsing uses the real glibc `getopt_long`/`sscanf`/`strtoul`
//!   (declared locally because the libc crate does not expose getopt_long
//!   for linux-gnu), so option permutation, abbreviations and error
//!   messages match the C daemon exactly.

use std::ffi::{CStr, CString};
use std::os::unix::ffi::OsStrExt;
use std::ptr;
use std::sync::atomic::{AtomicBool, Ordering};

use everlive_core::framestore::{FrameStore, FrameStoreConfig};
use everlive_core::v4l2::abi;
use everlive_core::v4l2::abi::*;

const CAMD_DEFAULT_SHM: &str = "/everlive_cam_v4l2_shm";
const CAMD_BUFFERS: usize = 2;
const CAMD_MAX_W: u32 = 3840;
const CAMD_MAX_H: u32 = 2160;
const CAMD_V4L2_PIX_FMT_MJPEG: u32 = u32::from_le_bytes(*b"MJPG");

// ---------------------------------------------------------------------------
// getopt_long binding (glibc; not exposed by the libc crate on linux-gnu)
// ---------------------------------------------------------------------------

#[repr(C)]
struct LongOption {
    name: *const libc::c_char,
    has_arg: libc::c_int,
    flag: *mut libc::c_int,
    val: libc::c_int,
}

const NO_ARGUMENT: libc::c_int = 0;
const REQUIRED_ARGUMENT: libc::c_int = 1;

extern "C" {
    fn getopt_long(
        argc: libc::c_int,
        argv: *const *mut libc::c_char,
        shortopts: *const libc::c_char,
        longopts: *const LongOption,
        longind: *mut libc::c_int,
    ) -> libc::c_int;
    static mut optarg: *mut libc::c_char;
}

// ---------------------------------------------------------------------------
// Small helpers
// ---------------------------------------------------------------------------

static QUIT: AtomicBool = AtomicBool::new(false);

extern "C" fn on_signal(_sig: libc::c_int) {
    // AtomicBool::store is lock-free on all supported targets and therefore
    // async-signal-safe, mirroring the C `volatile sig_atomic_t` flag.
    QUIT.store(true, Ordering::SeqCst);
}

/// Zero-initialise a V4L2 ABI struct.
///
/// # SAFETY
/// `T` must be one of the `#[repr(C)]` plain-old-data structs from
/// `everlive_core::v4l2::abi`, for which the all-zero bit pattern is a
/// valid representation (verified against `<linux/videodev2.h>`).
unsafe fn zeroed<T>() -> T {
    // SAFETY: caller upholds the POD contract documented above.
    unsafe { std::mem::zeroed() }
}

/// Safe wrapper over the ABI xioctl: retries on EINTR like the C original.
fn xioctl<T>(fd: i32, request: u64, arg: &mut T) -> i32 {
    // SAFETY: `arg` is a valid, aligned in/out pointer for `request`; the
    // caller only pairs requests with their documented struct type.
    unsafe { abi::xioctl(fd, request, arg as *mut T as *mut std::ffi::c_void) }
}

/// Interpret a fixed-size C char array as a string (up to the first NUL).
fn c_str(bytes: &[u8]) -> &str {
    let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    std::str::from_utf8(&bytes[..end]).unwrap_or("")
}

/// strerror(3) text for `e`, matching the C daemon's messages.
fn strerror(e: i32) -> String {
    // SAFETY: strerror returns a valid NUL-terminated string for any error
    // number; the returned pointer is only read here (single-threaded).
    unsafe { CStr::from_ptr(libc::strerror(e)) }
        .to_string_lossy()
        .into_owned()
}

fn errno() -> i32 {
    std::io::Error::last_os_error().raw_os_error().unwrap_or(0)
}

fn fourcc_str(f: u32) -> String {
    let bytes = [
        (f & 0xff) as u8,
        ((f >> 8) & 0xff) as u8,
        ((f >> 16) & 0xff) as u8,
        ((f >> 24) & 0xff) as u8,
    ];
    String::from_utf8_lossy(&bytes).into_owned()
}

// ---------------------------------------------------------------------------
// Camera state
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
struct CamBuf {
    start: *mut u8,
    length: usize,
}

struct Cam {
    fd: i32,
    fourcc: u32,
    width: u32,
    height: u32,
    bytesperline: u32,
    fps: f64,
    bufs: [CamBuf; CAMD_BUFFERS],
    nbufs: usize,
}

impl Cam {
    fn new(fd: i32) -> Self {
        Cam {
            fd,
            fourcc: 0,
            width: 0,
            height: 0,
            bytesperline: 0,
            fps: 0.0,
            bufs: [CamBuf {
                start: ptr::null_mut(),
                length: 0,
            }; CAMD_BUFFERS],
            nbufs: 0,
        }
    }
}

// ---------------------------------------------------------------------------
// Device discovery
// ---------------------------------------------------------------------------

/// `/dev/video*` paths in glob(3) order (byte-wise lexicographic sort).
fn video_paths() -> Vec<String> {
    let mut paths: Vec<String> = match std::fs::read_dir("/dev") {
        Ok(rd) => rd
            .filter_map(|e| e.ok())
            .map(|e| e.file_name())
            .filter(|n| n.as_bytes().starts_with(b"video"))
            .map(|n| format!("/dev/{}", n.to_string_lossy()))
            .collect(),
        Err(_) => return Vec::new(),
    };
    paths.sort();
    paths
}

/// True when `path` is a real hardware capture device (webcam, USB capture
/// card, ...); virtual v4l2loopback devices are excluded. Returns the card
/// name on success.
fn is_capture_device(path: &str) -> Option<String> {
    let c_path = CString::new(path).ok()?;
    // SAFETY: c_path is a valid NUL-terminated path.
    let fd = unsafe {
        libc::open(
            c_path.as_ptr(),
            libc::O_RDWR | libc::O_NONBLOCK | libc::O_CLOEXEC,
        )
    };
    if fd < 0 {
        return None;
    }
    // SAFETY: v4l2_capability is a POD struct; all-zero is valid.
    let mut cap: v4l2_capability = unsafe { zeroed() };
    let mut name = None;
    if xioctl(fd, VIDIOC_QUERYCAP, &mut cap) == 0 {
        let caps = if cap.capabilities & V4L2_CAP_DEVICE_CAPS != 0 {
            cap.device_caps
        } else {
            cap.capabilities
        };
        if caps & V4L2_CAP_VIDEO_CAPTURE != 0
            && caps & V4L2_CAP_STREAMING != 0
            && c_str(&cap.driver) != "v4l2 loopback"
        {
            name = Some(c_str(&cap.card).to_string());
        }
    }
    // SAFETY: fd is a valid open file descriptor.
    unsafe { libc::close(fd) };
    name
}

fn list_devices() -> usize {
    let mut found = 0;
    for path in video_paths() {
        if let Some(name) = is_capture_device(&path) {
            println!("{}\t{}", path, name);
            found += 1;
        }
    }
    found
}

fn first_device() -> Option<String> {
    video_paths()
        .into_iter()
        .find(|path| is_capture_device(path).is_some())
}

// ---------------------------------------------------------------------------
// Format negotiation
// ---------------------------------------------------------------------------

/// Fastest discrete rate the camera offers for `fourcc` at `w` x `h`
/// (0 = none).
fn best_rate(fd: i32, fourcc: u32, w: u32, h: u32) -> f64 {
    // SAFETY: v4l2_frmivalenum is a POD struct; all-zero is valid.
    let mut iv: v4l2_frmivalenum = unsafe { zeroed() };
    iv.pixel_format = fourcc;
    iv.width = w;
    iv.height = h;
    let mut best = 0.0f64;
    let mut index = 0u32;
    loop {
        iv.index = index;
        if xioctl(fd, VIDIOC_ENUM_FRAMEINTERVALS, &mut iv) != 0 {
            break;
        }
        // SAFETY: the union member is selected by `type_`, which the driver
        // filled in for this very request; both members are POD.
        let (numer, denom) = unsafe {
            if iv.type_ == V4L2_FRMIVAL_TYPE_DISCRETE {
                let d = iv.u.discrete;
                (d.numerator, d.denominator)
            } else {
                let s = iv.u.stepwise;
                (s.min.numerator, s.min.denominator)
            }
        };
        let fps = if numer != 0 {
            denom as f64 / numer as f64
        } else {
            0.0
        };
        if fps > best {
            best = fps;
        }
        if iv.type_ != V4L2_FRMIVAL_TYPE_DISCRETE {
            break;
        }
        index += 1;
    }
    best
}

fn format_offered(fd: i32, fourcc: u32) -> bool {
    // SAFETY: v4l2_fmtdesc is a POD struct; all-zero is valid.
    let mut d: v4l2_fmtdesc = unsafe { zeroed() };
    d.type_ = V4L2_BUF_TYPE_VIDEO_CAPTURE;
    let mut index = 0u32;
    loop {
        d.index = index;
        if xioctl(fd, VIDIOC_ENUM_FMT, &mut d) != 0 {
            return false;
        }
        if d.pixelformat == fourcc {
            return true;
        }
        index += 1;
    }
}

fn set_format(c: &mut Cam, fourcc: u32, w: u32, h: u32, fps: u32) -> i32 {
    let pix = v4l2_pix_format {
        width: w,
        height: h,
        pixelformat: fourcc,
        field: V4L2_FIELD_NONE,
        ..Default::default()
    };
    let mut f = v4l2_format {
        type_: V4L2_BUF_TYPE_VIDEO_CAPTURE,
        fmt: v4l2_format_union { pix },
    };
    if xioctl(c.fd, VIDIOC_S_FMT, &mut f) < 0 {
        return -1;
    }
    // SAFETY: for V4L2_BUF_TYPE_VIDEO_CAPTURE the driver fills the `pix`
    // union member; it is POD and Copy.
    let granted = unsafe { f.fmt.pix };
    if granted.pixelformat != fourcc {
        return -1;
    }
    if granted.width > CAMD_MAX_W || granted.height > CAMD_MAX_H {
        return -1;
    }
    c.fourcc = fourcc;
    c.width = granted.width & !1;
    c.height = granted.height;
    c.bytesperline = granted.bytesperline;

    let capture = v4l2_captureparm {
        timeperframe: v4l2_fract {
            numerator: 1,
            denominator: fps,
        },
        ..Default::default()
    };
    let mut p = v4l2_streamparm {
        type_: V4L2_BUF_TYPE_VIDEO_CAPTURE,
        parm: v4l2_streamparm_union { capture },
    };
    if xioctl(c.fd, VIDIOC_S_PARM, &mut p) == 0 {
        // SAFETY: for VIDEO_CAPTURE the driver fills the `capture` member.
        let cap = unsafe { p.parm.capture };
        if cap.timeperframe.numerator != 0 {
            c.fps = cap.timeperframe.denominator as f64 / cap.timeperframe.numerator as f64;
            return 0;
        }
    }
    c.fps = fps as f64;
    0
}

/// Pick the first of YUYV, NV12, MJPEG that runs at the requested size and rate;
/// if none reaches the rate, the format with the best rate wins.
fn negotiate(c: &mut Cam, w: u32, h: u32, fps: u32) -> i32 {
    const ORDER: [u32; 3] = [
        V4L2_PIX_FMT_YUYV,
        V4L2_PIX_FMT_NV12,
        CAMD_V4L2_PIX_FMT_MJPEG,
    ];
    let mut pick = 0u32;
    let mut pick_rate = 0.0f64;
    for &fmt in ORDER.iter() {
        if !format_offered(c.fd, fmt) {
            continue;
        }
        let rate = best_rate(c.fd, fmt, w, h);
        if rate + 0.5 >= fps as f64 {
            pick = fmt;
            break;
        }
        if rate > pick_rate {
            pick = fmt;
            pick_rate = rate;
        }
    }
    if pick == 0 {
        // No frame-interval info: let the driver decide.
        for &fmt in ORDER.iter() {
            if format_offered(c.fd, fmt) {
                pick = fmt;
                break;
            }
        }
    }
    if pick == 0 {
        return -1;
    }
    set_format(c, pick, w, h, fps)
}

// ---------------------------------------------------------------------------
// Streaming
// ---------------------------------------------------------------------------

fn start_stream(c: &mut Cam) -> i32 {
    let mut rb = v4l2_requestbuffers {
        count: CAMD_BUFFERS as u32,
        type_: V4L2_BUF_TYPE_VIDEO_CAPTURE,
        memory: V4L2_MEMORY_MMAP,
        ..Default::default()
    };
    if xioctl(c.fd, VIDIOC_REQBUFS, &mut rb) < 0 || rb.count < 2 {
        return -1;
    }
    c.nbufs = (rb.count as usize).min(CAMD_BUFFERS);
    for i in 0..c.nbufs {
        let mut b = v4l2_buffer {
            type_: V4L2_BUF_TYPE_VIDEO_CAPTURE,
            memory: V4L2_MEMORY_MMAP,
            index: i as u32,
            ..Default::default()
        };
        if xioctl(c.fd, VIDIOC_QUERYBUF, &mut b) < 0 {
            return -1;
        }
        // SAFETY: the union member `offset` is valid for V4L2_MEMORY_MMAP.
        let offset = unsafe { b.m.offset };
        c.bufs[i].length = b.length as usize;
        // SAFETY: mmap on a valid V4L2 fd with the driver-provided length
        // and offset; the returned mapping is checked for MAP_FAILED.
        let p = unsafe {
            libc::mmap(
                ptr::null_mut(),
                b.length as usize,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_SHARED,
                c.fd,
                offset as libc::off_t,
            )
        };
        if p == libc::MAP_FAILED {
            c.bufs[i].start = ptr::null_mut();
            return -1;
        }
        c.bufs[i].start = p as *mut u8;
        if xioctl(c.fd, VIDIOC_QBUF, &mut b) < 0 {
            return -1;
        }
    }
    let mut type_ = V4L2_BUF_TYPE_VIDEO_CAPTURE;
    xioctl(c.fd, VIDIOC_STREAMON, &mut type_)
}

fn stop_stream(c: &mut Cam) {
    let mut type_ = V4L2_BUF_TYPE_VIDEO_CAPTURE;
    xioctl(c.fd, VIDIOC_STREAMOFF, &mut type_);
    for buf in c.bufs.iter_mut().take(c.nbufs) {
        if !buf.start.is_null() && buf.start as *mut std::ffi::c_void != libc::MAP_FAILED {
            // SAFETY: start/length came from a successful mmap above and are
            // unmapped exactly once here.
            unsafe { libc::munmap(buf.start as *mut std::ffi::c_void, buf.length) };
            buf.start = ptr::null_mut();
        }
    }
    c.nbufs = 0;
}

// ---------------------------------------------------------------------------
// Conversion to YUY2
// ---------------------------------------------------------------------------

/// Copy a YUYV frame, honouring the driver's bytesperline stride.
///
/// Returns false (frame dropped) when the copy would read past the mapped
/// buffer or write past `dst` — the C original reads out of bounds in that
/// case (documented hardening deviation).
fn yuyv_copy(c: &Cam, src: &[u8], dst: &mut [u8]) -> bool {
    let row = c.width as usize * 2;
    let stride = if c.bytesperline != 0 {
        c.bytesperline as usize
    } else {
        row
    };
    let height = c.height as usize;
    if height == 0 || dst.len() < row * height {
        return false;
    }
    let needed = stride * (height - 1) + row;
    if needed > src.len() {
        return false;
    }
    for y in 0..height {
        dst[y * row..y * row + row].copy_from_slice(&src[y * stride..y * stride + row]);
    }
    true
}

/// Repack an NV12 frame (Y plane + interleaved UV plane) to YUY2.
///
/// Returns false when the conversion would read past the mapped buffer or
/// write past `dst` (see [`yuyv_copy`]).
fn nv12_to_yuyv(c: &Cam, src: &[u8], dst: &mut [u8]) -> bool {
    let width = c.width as usize;
    let height = c.height as usize;
    let stride = if c.bytesperline != 0 {
        c.bytesperline as usize
    } else {
        width
    };
    if width == 0 || height == 0 || stride < width || dst.len() < width * height * 2 {
        return false;
    }
    let uv_rows = height.div_ceil(2);
    let needed = stride * height + stride * uv_rows;
    if needed > src.len() {
        return false;
    }
    let uv_plane = &src[stride * height..];
    for y in 0..height {
        let yr = &src[y * stride..y * stride + width];
        let uv = &uv_plane[(y / 2) * stride..(y / 2) * stride + width];
        let o = &mut dst[y * width * 2..(y + 1) * width * 2];
        for x in (0..width).step_by(2) {
            o[x * 2] = yr[x];
            o[x * 2 + 1] = uv[x];
            o[x * 2 + 2] = yr[x + 1];
            o[x * 2 + 3] = uv[x + 1];
        }
    }
    true
}

/// Convert packed RGB24 pixels (`width * height * 3`) to BT.601 YUYV (`width * height * 2`).
fn rgb_to_yuyv(rgb: &[u8], width: usize, height: usize, dst: &mut [u8]) -> bool {
    if width < 2
        || width % 2 != 0
        || rgb.len() < width * height * 3
        || dst.len() < width * height * 2
    {
        return false;
    }
    let clamp_u8 = |v: i32| v.clamp(0, 255) as u8;
    for y in 0..height {
        let row = &rgb[y * width * 3..(y + 1) * width * 3];
        let out = &mut dst[y * width * 2..(y + 1) * width * 2];
        for x in (0..width).step_by(2) {
            let (r0, g0, b0) = (
                row[x * 3] as i32,
                row[x * 3 + 1] as i32,
                row[x * 3 + 2] as i32,
            );
            let (r1, g1, b1) = (
                row[(x + 1) * 3] as i32,
                row[(x + 1) * 3 + 1] as i32,
                row[(x + 1) * 3 + 2] as i32,
            );
            let y0 = ((66 * r0 + 129 * g0 + 25 * b0 + 128) >> 8) + 16;
            let y1 = ((66 * r1 + 129 * g1 + 25 * b1 + 128) >> 8) + 16;
            let r_avg = (r0 + r1) >> 1;
            let g_avg = (g0 + g1) >> 1;
            let b_avg = (b0 + b1) >> 1;
            let u = ((-38 * r_avg - 74 * g_avg + 112 * b_avg + 128) >> 8) + 128;
            let v = ((112 * r_avg - 94 * g_avg - 18 * b_avg + 128) >> 8) + 128;
            out[x * 2] = clamp_u8(y0);
            out[x * 2 + 1] = clamp_u8(u);
            out[x * 2 + 2] = clamp_u8(y1);
            out[x * 2 + 3] = clamp_u8(v);
        }
    }
    true
}

/// Decode an MJPEG frame via `zune-jpeg` and convert it to YUYV.
fn mjpeg_to_yuyv(c: &Cam, src: &[u8], dst: &mut [u8]) -> bool {
    use zune_jpeg::zune_core::colorspace::ColorSpace;
    use zune_jpeg::zune_core::options::DecoderOptions;
    let opts = DecoderOptions::default().jpeg_set_out_colorspace(ColorSpace::RGB);
    let mut dec = zune_jpeg::JpegDecoder::new_with_options(src, opts);
    let Ok(rgb) = dec.decode() else {
        return false;
    };
    let Some(info) = dec.info() else {
        return false;
    };
    let w = info.width as usize;
    let h = info.height as usize;
    if w != c.width as usize || h != c.height as usize {
        return false;
    }
    rgb_to_yuyv(&rgb, w, h, dst)
}

// ---------------------------------------------------------------------------
// main
// ---------------------------------------------------------------------------

fn usage(argv0: &str) {
    println!(
        "Usage: {} [OPTIONS]\n\
         \x20 -d, --device PATH   webcam (default: first V4L2 capture device)\n\
         \x20 -s, --size WxH      capture size (default 1920x1080)\n\
         \x20 -r, --fps N         frame rate (default 30)\n\
         \x20     --shm NAME      frame store name (default {})\n\
         \x20 -l, --list          list webcams (path<TAB>name) and exit\n\
         \x20 -h, --help          this help\n\
         Readers: libeverlive-cam-v4l2.so presents the store as /dev/video65.",
        argv0, CAMD_DEFAULT_SHM
    );
}

fn main() {
    std::process::exit(run());
}

fn run() -> i32 {
    // Rebuild argv as C strings so getopt_long can permute it exactly like
    // the C original (args_os preserves non-UTF8 bytes).
    let args: Vec<CString> = std::env::args_os()
        .map(|a| CString::new(a.as_bytes()).unwrap_or_default())
        .collect();
    let mut argv: Vec<*mut libc::c_char> = args
        .iter()
        .map(|a| a.as_ptr() as *mut libc::c_char)
        .collect();
    argv.push(ptr::null_mut());
    let argc = args.len() as libc::c_int;
    let argv0 = args
        .first()
        .map(|a| a.to_string_lossy().into_owned())
        .unwrap_or_else(|| "everlive_camd".to_string());

    let long_opts = [
        LongOption {
            name: b"device\0".as_ptr() as *const libc::c_char,
            has_arg: REQUIRED_ARGUMENT,
            flag: ptr::null_mut(),
            val: b'd' as libc::c_int,
        },
        LongOption {
            name: b"size\0".as_ptr() as *const libc::c_char,
            has_arg: REQUIRED_ARGUMENT,
            flag: ptr::null_mut(),
            val: b's' as libc::c_int,
        },
        LongOption {
            name: b"fps\0".as_ptr() as *const libc::c_char,
            has_arg: REQUIRED_ARGUMENT,
            flag: ptr::null_mut(),
            val: b'r' as libc::c_int,
        },
        LongOption {
            name: b"shm\0".as_ptr() as *const libc::c_char,
            has_arg: REQUIRED_ARGUMENT,
            flag: ptr::null_mut(),
            val: b'S' as libc::c_int,
        },
        LongOption {
            name: b"list\0".as_ptr() as *const libc::c_char,
            has_arg: NO_ARGUMENT,
            flag: ptr::null_mut(),
            val: b'l' as libc::c_int,
        },
        LongOption {
            name: b"help\0".as_ptr() as *const libc::c_char,
            has_arg: NO_ARGUMENT,
            flag: ptr::null_mut(),
            val: b'h' as libc::c_int,
        },
        LongOption {
            name: ptr::null(),
            has_arg: 0,
            flag: ptr::null_mut(),
            val: 0,
        },
    ];
    let short_opts = b"d:s:r:lh\0";

    let mut device = String::new();
    let mut shm = CAMD_DEFAULT_SHM.to_string();
    let mut req_w: u32 = 1920;
    let mut req_h: u32 = 1080;
    let mut req_fps: u32 = 30;

    loop {
        // SAFETY: argc/argv are a valid C argument vector (NUL-terminated
        // argv[argc]); long_opts is terminated by a zeroed entry;
        // short_opts is NUL-terminated. getopt_long permutes `argv`, which
        // is why it is passed as a mutable pointer array.
        let opt = unsafe {
            getopt_long(
                argc,
                argv.as_ptr(),
                short_opts.as_ptr() as *const libc::c_char,
                long_opts.as_ptr(),
                ptr::null_mut(),
            )
        };
        if opt == -1 {
            break;
        }
        // SAFETY: optarg is only dereferenced for options declared with
        // required_argument, where getopt guarantees it points into argv.
        let optarg_p = unsafe { *ptr::addr_of!(optarg) };
        let arg_str = || -> String {
            if optarg_p.is_null() {
                return String::new();
            }
            // SAFETY: optarg points to a NUL-terminated string in argv.
            unsafe { CStr::from_ptr(optarg_p) }
                .to_string_lossy()
                .into_owned()
        };
        match opt {
            o if o == b'd' as libc::c_int => {
                // snprintf(device, 256, "%s", optarg): truncate to 255 bytes.
                let s = arg_str();
                let mut b = s.into_bytes();
                b.truncate(255);
                device = String::from_utf8_lossy(&b).into_owned();
            }
            o if o == b's' as libc::c_int => {
                let s = arg_str();
                let c_s = CString::new(s).unwrap_or_default();
                let mut w: u32 = 0;
                let mut h: u32 = 0;
                // SAFETY: c_s is a valid C string; "%ux%u" expects exactly
                // two `unsigned int *` arguments, which w/h provide.
                let n = unsafe {
                    libc::sscanf(
                        c_s.as_ptr(),
                        b"%ux%u\0".as_ptr() as *const libc::c_char,
                        &mut w,
                        &mut h,
                    )
                };
                if n != 2 || w == 0 || h == 0 || w > CAMD_MAX_W || h > CAMD_MAX_H {
                    eprintln!("[CAM] bad --size '{}'", c_s.to_string_lossy());
                    return 2;
                }
                req_w = w;
                req_h = h;
            }
            o if o == b'r' as libc::c_int => {
                let s = arg_str();
                let c_s = CString::new(s).unwrap_or_default();
                // SAFETY: c_s is a valid C string; null endptr is allowed.
                let v = unsafe { libc::strtoul(c_s.as_ptr(), ptr::null_mut(), 10) } as u32;
                req_fps = v;
                if !(1..=120).contains(&req_fps) {
                    req_fps = 30;
                }
            }
            o if o == b'S' as libc::c_int => {
                shm = arg_str();
            }
            o if o == b'l' as libc::c_int => {
                return if list_devices() > 0 { 0 } else { 1 };
            }
            o if o == b'h' as libc::c_int => {
                usage(&argv0);
                return 0;
            }
            _ => {
                usage(&argv0);
                return 2;
            }
        }
    }

    if device.is_empty() {
        match first_device() {
            Some(d) => device = d,
            None => {
                eprintln!("[CAM] no webcam found");
                return 1;
            }
        }
    }

    // Signal handlers: no SA_RESTART (matching the zeroed C sigaction), so
    // poll() returns EINTR and the loop observes QUIT at the top.
    // SAFETY: `sa` is a valid sigaction with a plain handler and an empty
    // mask; on_signal has the C signal-handler signature.
    unsafe {
        let mut sa: libc::sigaction = std::mem::zeroed();
        sa.sa_sigaction = on_signal as *const () as usize;
        libc::sigemptyset(&mut sa.sa_mask);
        libc::sigaction(libc::SIGINT, &sa, ptr::null_mut());
        libc::sigaction(libc::SIGTERM, &sa, ptr::null_mut());
        // A reader closing the frame pipe must not terminate the bridge.
        libc::signal(libc::SIGPIPE, libc::SIG_IGN);
    }

    let c_device = CString::new(device.clone()).unwrap_or_default();
    // SAFETY: c_device is a valid NUL-terminated path.
    let fd = unsafe {
        libc::open(
            c_device.as_ptr(),
            libc::O_RDWR | libc::O_NONBLOCK | libc::O_CLOEXEC,
        )
    };
    if fd < 0 {
        eprintln!("[CAM] {}: {}", device, strerror(errno()));
        return 1;
    }
    let mut c = Cam::new(fd);

    let mut fs: Option<Box<FrameStore>> = None;
    // Drop-flag initialisation: only assigned on the path that reaches the
    // streaming loop, and only read there.
    let mut yuyv: Vec<u8>;
    let mut rc = 1;

    // 'out' cleanup path, mirroring the C goto out structure.
    'out: {
        if negotiate(&mut c, req_w, req_h, req_fps) < 0 {
            eprintln!("[CAM] {}: no usable format (YUYV/NV12)", device);
            break 'out;
        }

        let frame_stride = c.width as u64 * c.height as u64 * 2;
        let cfg = FrameStoreConfig {
            name: &shm,
            pci_bdf: Some("everlive:cam"),
            port_count: 1,
            slot_count: 3,
            frame_stride: frame_stride as u32,
        };
        fs = FrameStore::create(&cfg);
        yuyv = vec![0u8; frame_stride as usize];
        let fs_ref = match fs.as_ref() {
            Some(f) => f,
            None => {
                eprintln!("[CAM] cannot create frame store {}", shm);
                break 'out;
            }
        };
        fs_ref.set_geometry(0, c.width, c.height);

        if start_stream(&mut c) < 0 {
            eprintln!(
                "[CAM] {}: cannot start streaming: {}",
                device,
                strerror(errno())
            );
            break 'out;
        }
        println!(
            "[CAM] {}: {}x{} @ {:.2} fps {} -> /dev/shm{}",
            device,
            c.width,
            c.height,
            c.fps,
            fourcc_str(c.fourcc),
            shm
        );
        use std::io::Write;
        let _ = std::io::stdout().flush();

        rc = 0;
        let mut frames: u64 = 0;
        let mut last_report: u64 = 0;
        while !QUIT.load(Ordering::SeqCst) {
            let mut pfd = libc::pollfd {
                fd: c.fd,
                events: libc::POLLIN,
                revents: 0,
            };
            // SAFETY: pfd is a valid pollfd array of one element.
            let pr = unsafe { libc::poll(&mut pfd, 1, 1000) };
            if pr < 0 && errno() == libc::EINTR {
                continue;
            }
            if pr == 0 {
                if let Some(f) = fs.as_ref() {
                    f.mark_no_signal(0);
                }
                continue;
            }
            if pr < 0 || pfd.revents & (libc::POLLERR | libc::POLLHUP) != 0 {
                eprintln!("[CAM] {}: device lost", device);
                rc = 3;
                break;
            }
            let mut b = v4l2_buffer {
                type_: V4L2_BUF_TYPE_VIDEO_CAPTURE,
                memory: V4L2_MEMORY_MMAP,
                ..Default::default()
            };
            if xioctl(c.fd, VIDIOC_DQBUF, &mut b) < 0 {
                if errno() == libc::EAGAIN {
                    continue;
                }
                eprintln!("[CAM] DQBUF: {}", strerror(errno()));
                rc = 3;
                break;
            }

            // Drain queue: if newer frames arrived, skip older ones to keep
            // latency minimal.
            let mut next_b = v4l2_buffer {
                type_: V4L2_BUF_TYPE_VIDEO_CAPTURE,
                memory: V4L2_MEMORY_MMAP,
                ..Default::default()
            };
            while xioctl(c.fd, VIDIOC_DQBUF, &mut next_b) == 0 {
                xioctl(c.fd, VIDIOC_QBUF, &mut b);
                b = next_b;
                next_b = v4l2_buffer {
                    type_: V4L2_BUF_TYPE_VIDEO_CAPTURE,
                    memory: V4L2_MEMORY_MMAP,
                    ..Default::default()
                };
            }

            let mut ok = false;
            let idx = b.index as usize;
            if idx < c.nbufs
                && !c.bufs[idx].start.is_null()
                && c.bufs[idx].start as *mut std::ffi::c_void != libc::MAP_FAILED
                && b.flags & V4L2_BUF_FLAG_ERROR == 0
            {
                // SAFETY: bufs[idx] is a live mapping of bufs[idx].length
                // bytes obtained from mmap in start_stream; it stays mapped
                // until stop_stream, which runs after this loop.
                let src =
                    unsafe { std::slice::from_raw_parts(c.bufs[idx].start, c.bufs[idx].length) };
                if c.fourcc == V4L2_PIX_FMT_YUYV {
                    ok = yuyv_copy(&c, src, &mut yuyv);
                } else if c.fourcc == V4L2_PIX_FMT_NV12 {
                    ok = nv12_to_yuyv(&c, src, &mut yuyv);
                } else if c.fourcc == CAMD_V4L2_PIX_FMT_MJPEG {
                    let used = (b.bytesused as usize).min(src.len());
                    ok = mjpeg_to_yuyv(&c, &src[..used], &mut yuyv);
                }
            }
            xioctl(c.fd, VIDIOC_QBUF, &mut b);
            if ok {
                if let Some(f) = fs.as_ref() {
                    // Return value intentionally ignored, as in C.
                    let _ = f.publish(0, &yuyv, c.width, c.height, false, true);
                }
                frames += 1;
            }
            if frames - last_report >= (c.fps * 60.0 + 0.5) as u64 {
                last_report = frames;
                println!("[CAM] {} frames", frames);
                use std::io::Write;
                let _ = std::io::stdout().flush();
            }
        }
        stop_stream(&mut c);
        println!("[CAM] stopped after {} frames", frames);
    }

    // out: dropping fs runs the FrameStore Drop impl, which mirrors
    // everlive_framestore_destroy (munmap + conditional shm_unlink).
    drop(fs);
    if c.fd >= 0 {
        // SAFETY: c.fd is the open device fd, closed exactly once here.
        unsafe { libc::close(c.fd) };
    }
    rc
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rgb_to_yuyv_handles_black_and_bounds() {
        let rgb = [0u8; 4 * 2 * 3];
        let mut yuyv = [0u8; 4 * 2 * 2];
        assert!(rgb_to_yuyv(&rgb, 4, 2, &mut yuyv));
        assert_eq!(&yuyv[0..4], &[16, 128, 16, 128]);
        assert!(!rgb_to_yuyv(&rgb, 3, 2, &mut yuyv));
    }

    #[test]
    fn mjpeg_to_yuyv_rejects_corrupt_data() {
        let cam = Cam {
            fd: -1,
            fourcc: CAMD_V4L2_PIX_FMT_MJPEG,
            width: 2,
            height: 2,
            bytesperline: 0,
            fps: 30.0,
            nbufs: 0,
            bufs: [CamBuf {
                start: ptr::null_mut(),
                length: 0,
            }; CAMD_BUFFERS],
        };
        let mut yuyv = [0u8; 8];
        assert!(!mjpeg_to_yuyv(&cam, b"not-a-jpeg", &mut yuyv));
    }
}
