// SPDX-License-Identifier: GPL-2.0-only
//! V4L2 MMAP capture loop for USB/UVC devices supporting YUYV, NV12, MJPEG
//! (via `zune-jpeg`), BGR24, and RGB32, normalizing output to packed YUYV.

use std::ffi::CStr;
use std::fs;
use std::os::unix::io::AsRawFd;
use std::path::Path;
use std::ptr;

use everlive_core::v4l2::abi::{
    v4l2_buffer, v4l2_capability, v4l2_fmtdesc, v4l2_format, v4l2_format_union, v4l2_pix_format,
    v4l2_requestbuffers, xioctl, V4L2_BUF_FLAG_ERROR, V4L2_BUF_TYPE_VIDEO_CAPTURE,
    V4L2_CAP_VIDEO_CAPTURE, V4L2_COLORSPACE_BT2020, V4L2_FIELD_NONE, V4L2_MEMORY_MMAP,
    V4L2_PIX_FMT_NV12, V4L2_PIX_FMT_YUYV, V4L2_XFER_FUNC_SMPTE2084, VIDIOC_DQBUF, VIDIOC_ENUM_FMT,
    VIDIOC_G_FMT, VIDIOC_QBUF, VIDIOC_QUERYBUF, VIDIOC_QUERYCAP, VIDIOC_REQBUFS, VIDIOC_STREAMOFF,
    VIDIOC_STREAMON,
};

use crate::cli::PixelPref;

pub const V4L2_PIX_FMT_MJPEG: u32 = u32::from_le_bytes(*b"MJPG");
pub const V4L2_PIX_FMT_BGR24: u32 = u32::from_le_bytes(*b"BGR3");
pub const V4L2_PIX_FMT_RGB32: u32 = u32::from_le_bytes(*b"RGB4");

const UVC_BUFFERS: usize = 4;

#[derive(Clone, Copy)]
struct MmapBuf {
    start: *mut u8,
    length: usize,
}

pub fn is_virtual_capture_node(driver: &str, card: &str) -> bool {
    let d = driver.to_ascii_lowercase();
    let c = card.to_ascii_lowercase();
    d.contains("v4l2 loopback")
        || d.contains("v4l2loopback")
        || c.contains("everlive")
        || c.contains("gc573")
        || c.contains("gc570d")
        || c.contains("hwsuhd")
}

fn cstr_lossy(buf: &[u8]) -> String {
    let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
    CStr::from_bytes_with_nul(&buf[..=end.min(buf.len().saturating_sub(1))])
        .ok()
        .and_then(|s| s.to_str().ok())
        .map(|s| s.trim().to_string())
        .unwrap_or_else(|| String::from_utf8_lossy(&buf[..end]).trim().to_string())
}

/// Detect the first real UVC capture device (`/dev/video*`), preferring GC553G2 if connected.
pub fn detect_uvc_device() -> Option<String> {
    if let Some(gc553) = crate::gc553g2::find_gc553g2_devices(Path::new("/sys/bus/usb/devices"))
        .first()
        .and_then(|d| {
            crate::gc553g2::find_gc553g2_video_node(d, Path::new("/sys/class/video4linux"))
        })
    {
        return Some(gc553);
    }
    let entries = fs::read_dir("/dev").ok()?;
    let mut paths: Vec<String> = entries
        .flatten()
        .filter_map(|e| {
            let n = e.file_name().to_string_lossy().into_owned();
            if n.starts_with("video") {
                Some(format!("/dev/{n}"))
            } else {
                None
            }
        })
        .collect();
    paths.sort();

    for path in paths {
        let Ok(file) = fs::OpenOptions::new().read(true).write(true).open(&path) else {
            continue;
        };
        let mut cap = unsafe { std::mem::zeroed::<v4l2_capability>() };
        let rc = unsafe {
            xioctl(
                file.as_raw_fd(),
                VIDIOC_QUERYCAP,
                &mut cap as *mut _ as *mut libc::c_void,
            )
        };
        if rc < 0 {
            continue;
        }
        let caps = if cap.device_caps != 0 {
            cap.device_caps
        } else {
            cap.capabilities
        };
        if caps & V4L2_CAP_VIDEO_CAPTURE == 0 {
            continue;
        }
        let drv = cstr_lossy(&cap.driver);
        let card = cstr_lossy(&cap.card);
        if is_virtual_capture_node(&drv, &card) {
            continue;
        }
        return Some(path);
    }
    None
}

/// Return true when the negotiated V4L2 colorspace or transfer function
/// indicates HDR (BT.2020 or SMPTE ST2084 PQ).
pub fn is_v4l2_hdr(colorspace: u32, xfer_func: u32) -> bool {
    colorspace == V4L2_COLORSPACE_BT2020 || xfer_func == V4L2_XFER_FUNC_SMPTE2084
}

pub struct UvcCapture {
    fd: i32,
    pub width: u32,
    pub height: u32,
    pub fourcc: u32,
    pub bytesperline: u32,
    pub colorspace: u32,
    pub xfer_func: u32,
    pub hdr_detected: bool,
    bufs: [MmapBuf; UVC_BUFFERS],
    nbufs: usize,
    streaming: bool,
}

impl UvcCapture {
    pub fn open(device: &str, pref: PixelPref) -> Result<Self, String> {
        let c_dev = std::ffi::CString::new(device).map_err(|_| "invalid device path")?;
        let fd = unsafe { libc::open(c_dev.as_ptr(), libc::O_RDWR | libc::O_NONBLOCK) };
        if fd < 0 {
            return Err(format!("open {device} failed"));
        }

        let order: Vec<u32> = match pref {
            PixelPref::Yuyv => vec![V4L2_PIX_FMT_YUYV],
            PixelPref::Nv12 => vec![V4L2_PIX_FMT_NV12],
            PixelPref::Mjpeg => vec![V4L2_PIX_FMT_MJPEG],
            PixelPref::Bgr24 => vec![V4L2_PIX_FMT_BGR24],
            PixelPref::Rgb32 => vec![V4L2_PIX_FMT_RGB32],
            PixelPref::Auto => vec![
                V4L2_PIX_FMT_YUYV,
                V4L2_PIX_FMT_NV12,
                V4L2_PIX_FMT_MJPEG,
                V4L2_PIX_FMT_BGR24,
                V4L2_PIX_FMT_RGB32,
            ],
        };

        let mut chosen_fmt = V4L2_PIX_FMT_YUYV;
        let mut idx = 0u32;
        let mut offered = Vec::new();
        loop {
            let mut desc: v4l2_fmtdesc = unsafe { std::mem::zeroed() };
            desc.index = idx;
            desc.type_ = V4L2_BUF_TYPE_VIDEO_CAPTURE;
            let rc = unsafe {
                xioctl(
                    fd,
                    VIDIOC_ENUM_FMT,
                    &mut desc as *mut _ as *mut libc::c_void,
                )
            };
            if rc < 0 {
                break;
            }
            offered.push(desc.pixelformat);
            idx += 1;
        }
        if let Some(&f) = order.iter().find(|f| offered.contains(f)) {
            chosen_fmt = f;
        }

        let pix = v4l2_pix_format {
            width: 1920,
            height: 1080,
            pixelformat: chosen_fmt,
            field: V4L2_FIELD_NONE,
            ..Default::default()
        };
        let mut fmt = v4l2_format {
            type_: V4L2_BUF_TYPE_VIDEO_CAPTURE,
            fmt: v4l2_format_union { pix },
        };
        if unsafe {
            xioctl(
                fd,
                everlive_core::v4l2::abi::VIDIOC_S_FMT,
                &mut fmt as *mut _ as *mut libc::c_void,
            )
        } < 0
        {
            unsafe { libc::close(fd) };
            return Err("VIDIOC_S_FMT failed".into());
        }
        let granted = unsafe { fmt.fmt.pix };
        let hdr_detected = is_v4l2_hdr(granted.colorspace, granted.xfer_func);
        let mut cap = Self {
            fd,
            width: granted.width & !1,
            height: granted.height,
            fourcc: granted.pixelformat,
            bytesperline: granted.bytesperline,
            colorspace: granted.colorspace,
            xfer_func: granted.xfer_func,
            hdr_detected,
            bufs: [MmapBuf {
                start: ptr::null_mut(),
                length: 0,
            }; UVC_BUFFERS],
            nbufs: 0,
            streaming: false,
        };
        cap.start_mmap()?;
        Ok(cap)
    }

    /// Re-query `VIDIOC_G_FMT` to detect mid-session SDR <-> HDR transitions.
    pub fn refresh_hdr_status(&mut self) -> bool {
        let mut fmt = v4l2_format {
            type_: V4L2_BUF_TYPE_VIDEO_CAPTURE,
            fmt: v4l2_format_union {
                pix: v4l2_pix_format::default(),
            },
        };
        if unsafe {
            xioctl(
                self.fd,
                VIDIOC_G_FMT,
                &mut fmt as *mut _ as *mut libc::c_void,
            )
        } == 0
        {
            let pix = unsafe { fmt.fmt.pix };
            self.colorspace = pix.colorspace;
            self.xfer_func = pix.xfer_func;
            self.hdr_detected = is_v4l2_hdr(pix.colorspace, pix.xfer_func);
        }
        self.hdr_detected
    }

    fn start_mmap(&mut self) -> Result<(), String> {
        let mut rb = v4l2_requestbuffers {
            count: UVC_BUFFERS as u32,
            type_: V4L2_BUF_TYPE_VIDEO_CAPTURE,
            memory: V4L2_MEMORY_MMAP,
            ..Default::default()
        };
        if unsafe {
            xioctl(
                self.fd,
                VIDIOC_REQBUFS,
                &mut rb as *mut _ as *mut libc::c_void,
            )
        } < 0
            || rb.count == 0
        {
            return Err("VIDIOC_REQBUFS failed".into());
        }
        self.nbufs = (rb.count as usize).min(UVC_BUFFERS);
        for i in 0..self.nbufs {
            let mut b = v4l2_buffer {
                type_: V4L2_BUF_TYPE_VIDEO_CAPTURE,
                memory: V4L2_MEMORY_MMAP,
                index: i as u32,
                ..Default::default()
            };
            if unsafe {
                xioctl(
                    self.fd,
                    VIDIOC_QUERYBUF,
                    &mut b as *mut _ as *mut libc::c_void,
                )
            } < 0
            {
                return Err("VIDIOC_QUERYBUF failed".into());
            }
            let off = unsafe { b.m.offset };
            let ptr = unsafe {
                libc::mmap(
                    ptr::null_mut(),
                    b.length as usize,
                    libc::PROT_READ | libc::PROT_WRITE,
                    libc::MAP_SHARED,
                    self.fd,
                    off as libc::off_t,
                )
            };
            if ptr == libc::MAP_FAILED {
                return Err("mmap failed".into());
            }
            self.bufs[i] = MmapBuf {
                start: ptr as *mut u8,
                length: b.length as usize,
            };
            let _ = unsafe { xioctl(self.fd, VIDIOC_QBUF, &mut b as *mut _ as *mut libc::c_void) };
        }
        let mut ty = V4L2_BUF_TYPE_VIDEO_CAPTURE;
        if unsafe {
            xioctl(
                self.fd,
                VIDIOC_STREAMON,
                &mut ty as *mut _ as *mut libc::c_void,
            )
        } < 0
        {
            return Err("VIDIOC_STREAMON failed".into());
        }
        self.streaming = true;
        Ok(())
    }

    pub fn poll_frame(&mut self, yuyv_out: &mut [u8], timeout_ms: i32) -> Result<bool, String> {
        let mut pfd = libc::pollfd {
            fd: self.fd,
            events: libc::POLLIN,
            revents: 0,
        };
        let pr = unsafe { libc::poll(&mut pfd, 1, timeout_ms) };
        if pr <= 0 {
            return Ok(false);
        }
        if pfd.revents & (libc::POLLERR | libc::POLLHUP) != 0 {
            return Err("UVC device disconnected".into());
        }
        let mut b = v4l2_buffer {
            type_: V4L2_BUF_TYPE_VIDEO_CAPTURE,
            memory: V4L2_MEMORY_MMAP,
            ..Default::default()
        };
        if unsafe { xioctl(self.fd, VIDIOC_DQBUF, &mut b as *mut _ as *mut libc::c_void) } < 0 {
            return Ok(false);
        }
        let idx = b.index as usize;
        let mut ok = false;
        if idx < self.nbufs
            && !self.bufs[idx].start.is_null()
            && (b.flags & V4L2_BUF_FLAG_ERROR) == 0
        {
            let src =
                unsafe { std::slice::from_raw_parts(self.bufs[idx].start, self.bufs[idx].length) };
            ok = match self.fourcc {
                V4L2_PIX_FMT_YUYV => copy_yuyv(
                    src,
                    self.width as usize,
                    self.height as usize,
                    self.bytesperline as usize,
                    yuyv_out,
                ),
                V4L2_PIX_FMT_NV12 => nv12_to_yuyv(
                    src,
                    self.width as usize,
                    self.height as usize,
                    self.bytesperline as usize,
                    yuyv_out,
                ),
                V4L2_PIX_FMT_BGR24 => {
                    bgr24_to_yuyv(src, self.width as usize, self.height as usize, yuyv_out)
                }
                V4L2_PIX_FMT_RGB32 => {
                    rgb32_to_yuyv(src, self.width as usize, self.height as usize, yuyv_out)
                }
                V4L2_PIX_FMT_MJPEG => {
                    let used = (b.bytesused as usize).min(src.len());
                    mjpeg_to_yuyv(
                        &src[..used],
                        self.width as usize,
                        self.height as usize,
                        yuyv_out,
                    )
                }
                _ => false,
            };
        }
        let _ = unsafe { xioctl(self.fd, VIDIOC_QBUF, &mut b as *mut _ as *mut libc::c_void) };
        Ok(ok)
    }
}

impl Drop for UvcCapture {
    fn drop(&mut self) {
        if self.streaming {
            let mut ty = V4L2_BUF_TYPE_VIDEO_CAPTURE;
            let _ = unsafe {
                xioctl(
                    self.fd,
                    VIDIOC_STREAMOFF,
                    &mut ty as *mut _ as *mut libc::c_void,
                )
            };
        }
        for buf in self.bufs.iter().take(self.nbufs) {
            if !buf.start.is_null() {
                unsafe {
                    libc::munmap(buf.start as *mut libc::c_void, buf.length);
                }
            }
        }
        if self.fd >= 0 {
            unsafe { libc::close(self.fd) };
        }
    }
}

pub fn copy_yuyv(src: &[u8], w: usize, h: usize, bpl: usize, dst: &mut [u8]) -> bool {
    let row = w * 2;
    let stride = if bpl >= row { bpl } else { row };
    if w == 0 || h == 0 || dst.len() < row * h || stride * (h - 1) + row > src.len() {
        return false;
    }
    for y in 0..h {
        dst[y * row..(y + 1) * row].copy_from_slice(&src[y * stride..y * stride + row]);
    }
    true
}

pub fn nv12_to_yuyv(src: &[u8], w: usize, h: usize, bpl: usize, dst: &mut [u8]) -> bool {
    let stride = if bpl >= w { bpl } else { w };
    if w < 2 || w % 2 != 0 || h == 0 || dst.len() < w * h * 2 {
        return false;
    }
    let uv_rows = h.div_ceil(2);
    if stride * (h + uv_rows) > src.len() {
        return false;
    }
    let uv_plane = &src[stride * h..];
    for y in 0..h {
        let yr = &src[y * stride..y * stride + w];
        let uv = &uv_plane[(y / 2) * stride..(y / 2) * stride + w];
        let o = &mut dst[y * w * 2..(y + 1) * w * 2];
        for x in (0..w).step_by(2) {
            o[x * 2] = yr[x];
            o[x * 2 + 1] = uv[x];
            o[x * 2 + 2] = yr[x + 1];
            o[x * 2 + 3] = uv[x + 1];
        }
    }
    true
}

pub fn rgb_to_yuyv_pair(r0: i32, g0: i32, b0: i32, r1: i32, g1: i32, b1: i32) -> [u8; 4] {
    let clamp = |v: i32| v.clamp(0, 255) as u8;
    let y0 = ((66 * r0 + 129 * g0 + 25 * b0 + 128) >> 8) + 16;
    let y1 = ((66 * r1 + 129 * g1 + 25 * b1 + 128) >> 8) + 16;
    let r = (r0 + r1) >> 1;
    let g = (g0 + g1) >> 1;
    let b = (b0 + b1) >> 1;
    let u = ((-38 * r - 74 * g + 112 * b + 128) >> 8) + 128;
    let v = ((112 * r - 94 * g - 18 * b + 128) >> 8) + 128;
    [clamp(y0), clamp(u), clamp(y1), clamp(v)]
}

pub fn bgr24_to_yuyv(src: &[u8], w: usize, h: usize, dst: &mut [u8]) -> bool {
    if w < 2 || w % 2 != 0 || src.len() < w * h * 3 || dst.len() < w * h * 2 {
        return false;
    }
    for y in 0..h {
        let row = &src[y * w * 3..(y + 1) * w * 3];
        let out = &mut dst[y * w * 2..(y + 1) * w * 2];
        for x in (0..w).step_by(2) {
            let p = rgb_to_yuyv_pair(
                row[x * 3 + 2] as i32,
                row[x * 3 + 1] as i32,
                row[x * 3] as i32,
                row[(x + 1) * 3 + 2] as i32,
                row[(x + 1) * 3 + 1] as i32,
                row[(x + 1) * 3] as i32,
            );
            out[x * 2..x * 2 + 4].copy_from_slice(&p);
        }
    }
    true
}

pub fn rgb32_to_yuyv(src: &[u8], w: usize, h: usize, dst: &mut [u8]) -> bool {
    if w < 2 || w % 2 != 0 || src.len() < w * h * 4 || dst.len() < w * h * 2 {
        return false;
    }
    for y in 0..h {
        let row = &src[y * w * 4..(y + 1) * w * 4];
        let out = &mut dst[y * w * 2..(y + 1) * w * 2];
        for x in (0..w).step_by(2) {
            let p = rgb_to_yuyv_pair(
                row[x * 4 + 2] as i32,
                row[x * 4 + 1] as i32,
                row[x * 4] as i32,
                row[(x + 1) * 4 + 2] as i32,
                row[(x + 1) * 4 + 1] as i32,
                row[(x + 1) * 4] as i32,
            );
            out[x * 2..x * 2 + 4].copy_from_slice(&p);
        }
    }
    true
}

pub fn mjpeg_to_yuyv(src: &[u8], expected_w: usize, expected_h: usize, dst: &mut [u8]) -> bool {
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
    if w != expected_w || h != expected_h || rgb.len() < w * h * 3 || dst.len() < w * h * 2 {
        return false;
    }
    for y in 0..h {
        let row = &rgb[y * w * 3..(y + 1) * w * 3];
        let out = &mut dst[y * w * 2..(y + 1) * w * 2];
        for x in (0..w).step_by(2) {
            let p = rgb_to_yuyv_pair(
                row[x * 3] as i32,
                row[x * 3 + 1] as i32,
                row[x * 3 + 2] as i32,
                row[(x + 1) * 3] as i32,
                row[(x + 1) * 3 + 1] as i32,
                row[(x + 1) * 3 + 2] as i32,
            );
            out[x * 2..x * 2 + 4].copy_from_slice(&p);
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filters_virtual_nodes_and_converts_formats() {
        assert!(is_virtual_capture_node("v4l2 loopback", "EverLive Capture"));
        assert!(!is_virtual_capture_node("uvcvideo", "Live Gamer ULTRA 2.1"));

        let bgr = [0u8; 4 * 2 * 3];
        let mut yuyv = [0u8; 4 * 2 * 2];
        assert!(bgr24_to_yuyv(&bgr, 4, 2, &mut yuyv));
        assert_eq!(&yuyv[0..4], &[16, 128, 16, 128]);
    }

    #[test]
    fn detects_v4l2_hdr_colorspace_and_xfer() {
        assert!(is_v4l2_hdr(V4L2_COLORSPACE_BT2020, 0));
        assert!(is_v4l2_hdr(0, V4L2_XFER_FUNC_SMPTE2084));
        assert!(!is_v4l2_hdr(
            everlive_core::v4l2::abi::V4L2_COLORSPACE_REC709,
            1
        ));
    }
}
