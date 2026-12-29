// SPDX-License-Identifier: GPL-2.0-only
//! Shared v4l2loopback YUYV output sink — port of `everlive_v4l2out.c`.
//!
//! Publishes YUYV frames to a v4l2loopback node (e.g. /dev/video10). When an
//! active reader (such as OBS) has locked a different YUYV geometry, the
//! writer adopts it and rescales frames so video appears immediately, while
//! retrying native geometry periodically once no capture consumer holds
//! buffers.

use std::ffi::CString;

use super::abi::*;
use super::monotonic_now_ns;

pub const V4L2OUT_RETRY_MS: u64 = 250;
pub const V4L2OUT_UPGRADE_MS: u64 = 2000;

/// Port of `struct everlive_v4l2out`.
pub struct V4l2Out {
    pub fd: i32,
    pub path: String,
    pub width: u32,
    pub height: u32,
    pub frame_bytes: usize,
    pub target_width: u32,
    pub target_height: u32,
    pub target_colorspace: u32,
    pub last_retry_ms: u64,
    pub last_upgrade_ms: u64,
    pub configured: bool,
    pub scaled: bool,
    pub format_warned: bool,
    pub write_error_reported: bool,
    pub reopen_error_reported: bool,
    scale_buf: Vec<u8>,
    pub frames: u64,
    pub dropped: u64,
}

impl V4l2Out {
    /// Const constructor mirroring `Default`, for use in statics (the
    /// streamer keeps its single sink inside the `g_v4l2_lock` mutex).
    pub const fn new_const() -> Self {
        V4l2Out {
            fd: -1,
            path: String::new(),
            width: 0,
            height: 0,
            frame_bytes: 0,
            target_width: 0,
            target_height: 0,
            target_colorspace: V4L2_COLORSPACE_SRGB,
            last_retry_ms: 0,
            last_upgrade_ms: 0,
            configured: false,
            scaled: false,
            format_warned: false,
            write_error_reported: false,
            reopen_error_reported: false,
            scale_buf: Vec::new(),
            frames: 0,
            dropped: 0,
        }
    }
}

impl Default for V4l2Out {
    fn default() -> Self {
        Self::new_const()
    }
}

fn now_ms() -> u64 {
    monotonic_now_ns() / 1_000_000
}

fn fill_pix_format(width: u32, height: u32, colorspace: u32) -> v4l2_format {
    v4l2_format {
        type_: V4L2_BUF_TYPE_VIDEO_OUTPUT,
        fmt: v4l2_format_union {
            pix: v4l2_pix_format {
                width,
                height,
                pixelformat: V4L2_PIX_FMT_YUYV,
                field: V4L2_FIELD_NONE,
                bytesperline: width.wrapping_mul(2),
                sizeimage: (width as usize)
                    .wrapping_mul(height as usize)
                    .wrapping_mul(2) as u32,
                colorspace,
                priv_: 0,
                flags: 0,
                ycbcr_enc: 0,
                quantization: 0,
                xfer_func: 0,
            },
        },
    }
}

fn fourcc_str(fourcc: u32) -> String {
    let bytes = [
        (fourcc & 0xff) as u8,
        ((fourcc >> 8) & 0xff) as u8,
        ((fourcc >> 16) & 0xff) as u8,
        ((fourcc >> 24) & 0xff) as u8,
    ];
    bytes
        .iter()
        .map(|&b| {
            if b.is_ascii_graphic() || b == b' ' {
                (b as char).to_string()
            } else {
                "?".to_string()
            }
        })
        .collect()
}

impl V4l2Out {
    /// Port of `everlive_v4l2out_open`. Returns 0 or -errno.
    pub fn open(&mut self, path: &str) -> i32 {
        *self = V4l2Out::default();
        if path.is_empty() {
            return -libc::EINVAL;
        }
        self.path = path.to_string();
        let c_path = match CString::new(path) {
            Ok(p) => p,
            Err(_) => return -libc::EINVAL,
        };
        // SAFETY: c_path is a valid NUL-terminated string.
        self.fd = unsafe {
            libc::open(
                c_path.as_ptr(),
                libc::O_RDWR | libc::O_NONBLOCK | libc::O_CLOEXEC,
            )
        };
        if self.fd < 0 {
            let err = std::io::Error::last_os_error()
                .raw_os_error()
                .unwrap_or(libc::EIO);
            eprintln!(
                "[V4L2][ERROR] cannot open {}: {}",
                path,
                std::io::Error::from_raw_os_error(err)
            );
            return -err;
        }
        eprintln!("[V4L2] {} opened", path);
        0
    }

    fn reopen(&mut self) -> i32 {
        if self.path.is_empty() {
            return -libc::EINVAL;
        }
        self.configured = false;
        if self.fd >= 0 {
            // SAFETY: fd is ours.
            unsafe { libc::close(self.fd) };
            self.fd = -1;
        }
        let c_path = match CString::new(self.path.as_str()) {
            Ok(p) => p,
            Err(_) => return -libc::EINVAL,
        };
        // SAFETY: c_path is a valid NUL-terminated string.
        let fd = unsafe {
            libc::open(
                c_path.as_ptr(),
                libc::O_RDWR | libc::O_NONBLOCK | libc::O_CLOEXEC,
            )
        };
        if fd < 0 {
            let err = std::io::Error::last_os_error()
                .raw_os_error()
                .unwrap_or(libc::EIO);
            if !self.reopen_error_reported {
                eprintln!(
                    "[V4L2][WARN] cannot reopen {}: {}",
                    self.path,
                    std::io::Error::from_raw_os_error(err)
                );
                self.reopen_error_reported = true;
            }
            return -err;
        }
        self.fd = fd;
        self.reopen_error_reported = false;
        0
    }

    fn try_format(
        &mut self,
        width: u32,
        height: u32,
        colorspace: u32,
    ) -> Result<v4l2_pix_format, i32> {
        let mut fmt = fill_pix_format(width, height, colorspace);
        // SAFETY: fmt is a valid v4l2_format in/out pointer.
        if unsafe { libc::ioctl(self.fd, VIDIOC_TRY_FMT as libc::c_ulong, &mut fmt) } < 0 {
            return Err(std::io::Error::last_os_error()
                .raw_os_error()
                .unwrap_or(libc::EIO));
        }
        // SAFETY: fmt was filled by the ioctl.
        let pix = unsafe { fmt.fmt.pix };
        if pix.width == 0 || pix.height == 0 {
            return Err(libc::EINVAL);
        }
        Ok(pix)
    }

    fn current_format(&mut self) -> Result<v4l2_pix_format, i32> {
        let mut fmt = v4l2_format {
            type_: V4L2_BUF_TYPE_VIDEO_OUTPUT,
            fmt: v4l2_format_union { raw_data: [0; 200] },
        };
        // SAFETY: fmt is a valid v4l2_format in/out pointer.
        if unsafe { libc::ioctl(self.fd, VIDIOC_G_FMT as libc::c_ulong, &mut fmt) } < 0 {
            return Err(std::io::Error::last_os_error()
                .raw_os_error()
                .unwrap_or(libc::EIO));
        }
        // SAFETY: fmt was filled by the ioctl.
        let pix = unsafe { fmt.fmt.pix };
        if pix.width == 0 || pix.height == 0 {
            return Err(libc::EINVAL);
        }
        Ok(pix)
    }

    /// Read the reader-locked format from sysfs (port of `v4l2out_sysfs_format`).
    fn sysfs_format(&self) -> Result<v4l2_pix_format, i32> {
        let name = self
            .path
            .rsplit('/')
            .next()
            .filter(|s| !s.is_empty())
            .ok_or(libc::EINVAL)?;
        let path = format!("/sys/class/video4linux/{}/format", name);
        let c_path = CString::new(path).map_err(|_| libc::EINVAL)?;
        // SAFETY: c_path is a valid NUL-terminated string.
        let fd = unsafe { libc::open(c_path.as_ptr(), libc::O_RDONLY | libc::O_CLOEXEC) };
        if fd < 0 {
            return Err(std::io::Error::last_os_error()
                .raw_os_error()
                .unwrap_or(libc::EIO));
        }
        let mut buf = [0u8; 64];
        // SAFETY: buf is writable for 63 bytes; fd is valid.
        let n = unsafe { libc::read(fd, buf.as_mut_ptr() as *mut _, 63) };
        // SAFETY: fd is ours.
        unsafe { libc::close(fd) };
        if n <= 0 {
            return Err(libc::ENODATA);
        }
        let text = String::from_utf8_lossy(&buf[..n as usize]);
        // Parse "YYYY:WxH" like sscanf("%4s:%ux%u").
        let (fourcc, rest) = text.split_at(text.find(':').unwrap_or(text.len()));
        let rest = rest.strip_prefix(':').unwrap_or(rest);
        let mut parts = rest.split('x');
        let w: u32 = parts
            .next()
            .and_then(|s| s.trim().parse().ok())
            .unwrap_or(0);
        let h: u32 = parts
            .next()
            .and_then(|s| s.trim().parse().ok())
            .unwrap_or(0);
        let fb = fourcc.as_bytes();
        if fb.len() < 4 || w == 0 || h == 0 {
            return Err(libc::EINVAL);
        }
        Ok(v4l2_pix_format {
            width: w,
            height: h,
            pixelformat: v4l2_fourcc(fb[0], fb[1], fb[2], fb[3]),
            field: 0,
            bytesperline: w.wrapping_mul(2),
            sizeimage: (w as usize).wrapping_mul(h as usize).wrapping_mul(2) as u32,
            colorspace: 0,
            priv_: 0,
            flags: 0,
            ycbcr_enc: 0,
            quantization: 0,
            xfer_func: 0,
        })
    }

    fn drop_scaler(&mut self) {
        self.scale_buf = Vec::new();
        self.scaled = false;
    }

    fn adopt_native(&mut self, pix: &v4l2_pix_format) -> i32 {
        let same =
            self.configured && !self.scaled && self.width == pix.width && self.height == pix.height;
        self.drop_scaler();
        self.width = pix.width;
        self.height = pix.height;
        self.frame_bytes = if pix.bytesperline != 0 {
            pix.bytesperline as usize * pix.height as usize
        } else {
            pix.width as usize * pix.height as usize * 2
        };
        self.configured = true;
        self.write_error_reported = false;
        self.format_warned = false;
        if !same {
            eprintln!(
                "[V4L2] {}x{} YUYV, {} KB/frame on {}",
                self.width,
                self.height,
                self.frame_bytes / 1024,
                self.path
            );
        }
        0
    }

    fn adopt_scaled(&mut self, pix: &v4l2_pix_format, why: &str) -> i32 {
        if pix.width == 0 || pix.height == 0 || (pix.width & 1) != 0 {
            return -libc::EINVAL;
        }
        if pix.pixelformat != V4L2_PIX_FMT_YUYV {
            if !self.format_warned {
                eprintln!(
                    "[V4L2][WARN] {} is locked to {} {}x{}; EverLive only produces YUYV. Select YUYV in the OBS source properties (or restart OBS).",
                    self.path,
                    fourcc_str(pix.pixelformat),
                    pix.width,
                    pix.height
                );
                self.format_warned = true;
            }
            self.configured = false;
            return -libc::EPROTO;
        }
        let same =
            self.configured && self.scaled && self.width == pix.width && self.height == pix.height;
        self.width = pix.width;
        self.height = pix.height;
        self.frame_bytes = if pix.bytesperline != 0 {
            pix.bytesperline as usize * pix.height as usize
        } else {
            pix.width as usize * pix.height as usize * 2
        };
        self.configured = true;
        self.scaled = true;
        self.write_error_reported = false;
        self.format_warned = false;
        if !same {
            eprintln!(
                "[V4L2] reader holds {}x{} YUYV ({}); rescaling native {}x{} into it. Native retry every {} ms.",
                self.width, self.height, why, self.target_width, self.target_height,
                V4L2OUT_UPGRADE_MS
            );
        }
        0
    }

    /// Port of `everlive_v4l2out_configure`. Returns 0 or -errno.
    pub fn configure(&mut self, width: u32, height: u32, colorspace: u32) -> i32 {
        if width == 0 || height == 0 || (width & 1) != 0 || self.path.is_empty() {
            return -libc::EINVAL;
        }
        if colorspace != 0 {
            self.target_colorspace = colorspace;
        }
        let (prev_w, prev_h) = (self.target_width, self.target_height);
        if self.target_width != width || self.target_height != height {
            self.last_upgrade_ms = 0;
        }
        self.target_width = width;
        self.target_height = height;

        let geometry_change =
            (!self.scaled && self.configured && (self.width != width || self.height != height))
                || (prev_w != width || prev_h != height);

        if self.fd < 0 && self.reopen() < 0 {
            return -libc::EBADF;
        }
        if self.configured && !self.scaled && self.width == width && self.height == height {
            return 0;
        }

        let mut fmt = fill_pix_format(width, height, self.target_colorspace);
        // SAFETY: fmt is a valid v4l2_format in/out pointer.
        if unsafe { libc::ioctl(self.fd, VIDIOC_S_FMT as libc::c_ulong, &mut fmt) } == 0 {
            // SAFETY: fmt was filled by the ioctl.
            let pix = unsafe { fmt.fmt.pix };
            if pix.pixelformat == V4L2_PIX_FMT_YUYV && pix.width == width && pix.height == height {
                return self.adopt_native(&pix);
            }
            return self.adopt_scaled(&pix, "granted by VIDIOC_S_FMT");
        }

        let err = std::io::Error::last_os_error()
            .raw_os_error()
            .unwrap_or(libc::EIO);
        if err != libc::EBUSY {
            self.configured = false;
            eprintln!(
                "[V4L2][ERROR] VIDIOC_S_FMT {}x{} YUYV failed on {}: {}",
                width,
                height,
                self.path,
                std::io::Error::from_raw_os_error(err)
            );
            return -err;
        }

        if (geometry_change || self.scaled) && !reader_active(&self.path) {
            self.last_upgrade_ms = now_ms();
            if self.reopen() != 0 {
                self.configured = false;
                return -libc::EBUSY;
            }
            let mut fmt = fill_pix_format(width, height, self.target_colorspace);
            // SAFETY: fmt is a valid v4l2_format in/out pointer.
            if unsafe { libc::ioctl(self.fd, VIDIOC_S_FMT as libc::c_ulong, &mut fmt) } == 0 {
                // SAFETY: fmt was filled by the ioctl.
                let pix = unsafe { fmt.fmt.pix };
                if pix.pixelformat == V4L2_PIX_FMT_YUYV
                    && pix.width == width
                    && pix.height == height
                {
                    return self.adopt_native(&pix);
                }
                return self.adopt_scaled(&pix, "granted after writer reopen");
            }
            let err = std::io::Error::last_os_error()
                .raw_os_error()
                .unwrap_or(libc::EIO);
            if err != libc::EBUSY {
                self.configured = false;
                eprintln!(
                    "[V4L2][ERROR] VIDIOC_S_FMT {}x{} YUYV failed after reopen on {}: {}",
                    width,
                    height,
                    self.path,
                    std::io::Error::from_raw_os_error(err)
                );
                return -err;
            }
        }

        let mut granted: Option<v4l2_pix_format> =
            self.try_format(width, height, self.target_colorspace).ok();

        // C enters the current/sysfs probe when TRY_FMT failed OR when it
        // granted exactly the native format (bug-compatible).
        let need_probe = match granted {
            None => true,
            Some(g) => g.pixelformat == V4L2_PIX_FMT_YUYV && g.width == width && g.height == height,
        };
        if need_probe {
            let current = self.current_format().ok();
            let sysfs = self.sysfs_format().ok();
            let probed = match (sysfs, current) {
                (Some(s), Some(c))
                    if s.width != c.width
                        || s.height != c.height
                        || s.pixelformat != c.pixelformat =>
                {
                    Some(s)
                }
                (Some(s), None) => Some(s),
                (_, Some(c)) => Some(c),
                (None, None) => None,
            };
            // C only overwrites `granted` when the probe found something;
            // otherwise the TRY_FMT result (if any) survives.
            if let Some(p) = probed {
                granted = Some(p);
            }
            if granted.is_none() {
                self.configured = false;
                self.last_retry_ms = now_ms();
                if !self.format_warned {
                    eprintln!("[V4L2][WARN] format negotiation pending on {}", self.path);
                    self.format_warned = true;
                }
                return -libc::EBUSY;
            }
        }

        let g = granted.unwrap();
        if g.pixelformat == V4L2_PIX_FMT_YUYV && g.width == width && g.height == height {
            return self.adopt_native(&g);
        }
        self.adopt_scaled(&g, "held by reader")
    }

    /// Nearest-neighbour YUYV scale, two pixels (one 32-bit macropixel) at a
    /// time (port of `v4l2out_rescale_yuyv`). Returns 0 or -errno.
    ///
    /// # SAFETY
    /// `data` must be readable for `src_width * src_height * 2` bytes.
    unsafe fn rescale_yuyv(&mut self, data: *const u8, src_width: u32, src_height: u32) -> i32 {
        if src_width == 0
            || src_height == 0
            || (src_width & 1) != 0
            || self.width == 0
            || self.height == 0
            || (self.width & 1) != 0
        {
            return -libc::EINVAL;
        }
        let need = self.width as usize * self.height as usize * 2;
        if self.scale_buf.len() < need {
            if self
                .scale_buf
                .try_reserve(need - self.scale_buf.len())
                .is_err()
            {
                return -libc::ENOMEM;
            }
            self.scale_buf.resize(need, 0);
        }
        let smp = (src_width / 2) as usize;
        let dmp = (self.width / 2) as usize;
        // SAFETY: data readable for src_width*src_height*2 bytes (caller
        // contract); scale_buf writable for `need` bytes.
        unsafe {
            for y in 0..self.height as usize {
                let sy = (y * src_height as usize) / self.height as usize;
                let srow = data.add(sy * src_width as usize * 2);
                let drow = self.scale_buf.as_mut_ptr().add(y * self.width as usize * 2);
                for x in 0..dmp {
                    let sx = (x * smp) / dmp;
                    std::ptr::copy_nonoverlapping(srow.add(sx * 4), drow.add(x * 4), 4);
                }
            }
        }
        0
    }

    /// Port of `everlive_v4l2out_write`.
    ///
    /// # SAFETY
    /// `data` must be readable for `bytes` bytes.
    pub unsafe fn write(&mut self, data: *const u8, bytes: usize, src_width: u32, src_height: u32) {
        if data.is_null() || self.path.is_empty() {
            return;
        }
        if self.target_width == 0 && src_width != 0 && src_height != 0 {
            self.target_width = src_width;
            self.target_height = src_height;
        }
        if self.fd < 0 && self.reopen() < 0 {
            return;
        }
        if self.scaled {
            let now = now_ms();
            if now.saturating_sub(self.last_upgrade_ms) >= V4L2OUT_UPGRADE_MS {
                self.last_upgrade_ms = now;
                if !reader_active(&self.path) {
                    let (tw, th) = (self.target_width, self.target_height);
                    self.configure(tw, th, 0);
                }
            }
        }
        if !self.configured {
            if self.target_width == 0 || self.target_height == 0 {
                return;
            }
            let now = now_ms();
            if now.saturating_sub(self.last_retry_ms) < V4L2OUT_RETRY_MS {
                return;
            }
            self.last_retry_ms = now;
            let (tw, th) = (self.target_width, self.target_height);
            self.configure(tw, th, 0);
            if !self.configured || self.fd < 0 {
                return;
            }
        }

        let mut data = data;
        let mut bytes = bytes;
        if self.scaled && (src_width != self.width || src_height != self.height) {
            // SAFETY: data readable for src_width*src_height*2 (caller
            // contract; callers pass complete frames).
            if unsafe { self.rescale_yuyv(data, src_width, src_height) } < 0 {
                self.dropped += 1;
                return;
            }
            data = self.scale_buf.as_ptr();
            bytes = self.frame_bytes;
        }
        if bytes != self.frame_bytes {
            self.dropped += 1;
            return;
        }

        // SAFETY: data readable for `bytes` bytes; fd is ours.
        let written = unsafe {
            loop {
                let w = libc::write(self.fd, data as *const _, bytes);
                if w < 0 && std::io::Error::last_os_error().raw_os_error() == Some(libc::EINTR) {
                    continue;
                }
                break w;
            }
        };
        if written == bytes as isize {
            self.frames += 1;
            return;
        }
        self.dropped += 1;
        let err = std::io::Error::last_os_error().raw_os_error().unwrap_or(0);
        if written < 0
            && err != libc::EAGAIN
            && err != libc::EWOULDBLOCK
            && !self.write_error_reported
        {
            eprintln!(
                "[V4L2][WARN] write failed on {}: {}",
                self.path,
                std::io::Error::from_raw_os_error(err)
            );
            self.write_error_reported = true;
        }
    }

    /// Port of `everlive_v4l2out_close`.
    pub fn close(&mut self) {
        self.drop_scaler();
        if self.fd >= 0 {
            eprintln!(
                "[V4L2] closing {} ({} frames, {} dropped)",
                self.path, self.frames, self.dropped
            );
            // SAFETY: fd is ours.
            unsafe { libc::close(self.fd) };
            self.fd = -1;
        }
        self.configured = false;
        self.path.clear();
    }
}

impl Drop for V4l2Out {
    fn drop(&mut self) {
        if self.fd >= 0 {
            // SAFETY: fd is ours.
            unsafe { libc::close(self.fd) };
            self.fd = -1;
        }
    }
}

/// Port of `everlive_v4l2out_reader_active`: true when a capture consumer
/// holds the v4l2loopback node open.
pub fn reader_active(device: &str) -> bool {
    if device.is_empty() {
        return false;
    }
    let name = match device.rsplit('/').next().filter(|s| !s.is_empty()) {
        Some(n) => n,
        None => return false,
    };

    let state_path = format!("/sys/class/video4linux/{}/state", name);
    if let Ok(c_path) = CString::new(state_path) {
        // SAFETY: c_path is a valid NUL-terminated string.
        let fd = unsafe { libc::open(c_path.as_ptr(), libc::O_RDONLY | libc::O_CLOEXEC) };
        if fd >= 0 {
            let mut buf = [0u8; 64];
            // SAFETY: buf writable for 63 bytes; fd valid.
            let n = unsafe { libc::read(fd, buf.as_mut_ptr() as *mut _, 63) };
            // SAFETY: fd is ours.
            unsafe { libc::close(fd) };
            if n > 0 {
                let text = String::from_utf8_lossy(&buf[..n as usize]);
                let trimmed = text.trim_start_matches([' ', '\t', '\n']);
                let tb = trimmed.as_bytes();
                return tb.len() >= 7 && tb[..7].eq_ignore_ascii_case(b"capture");
            }
        }
    }

    let buffers_path = format!("/sys/class/video4linux/{}/buffers", name);
    let c_path = match CString::new(buffers_path) {
        Ok(p) => p,
        Err(_) => return false,
    };
    // SAFETY: c_path is a valid NUL-terminated string.
    let fd = unsafe { libc::open(c_path.as_ptr(), libc::O_RDONLY | libc::O_CLOEXEC) };
    if fd < 0 {
        return false;
    }
    let mut buf = [0u8; 64];
    // SAFETY: buf writable for 63 bytes; fd valid.
    let n = unsafe { libc::read(fd, buf.as_mut_ptr() as *mut _, 63) };
    // SAFETY: fd is ours.
    unsafe { libc::close(fd) };
    if n <= 0 {
        return false;
    }
    let text = String::from_utf8_lossy(&buf[..n as usize]);
    text.trim().parse::<u64>().is_ok_and(|v| v > 0)
}
