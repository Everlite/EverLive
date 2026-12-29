//! Port of `gc573_streamer_capture.c` — memlock budget, RX EQ state,
//! signal watch, capture configuration, CED logging, and the teardown
//! trace complex (`trace_dump`/`trace_draw_digit`/`trace_show_phase`/
//! `trace_wait`/`run_teardown_trace`).
//!
//! Already ported in [`super::preview`]: the preview ring
//! (`struct frame_preview`, `preview_thread`, `preview_start/stop/take/
//! release`, `preview_depth`).

use std::io::Write as _;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::sync::{Mutex, MutexGuard};

use everlive_core::Bar0;

use crate::camera::camera_mark_no_signal;
use crate::edid::{self, GC573_EDID_PROFILE_DEFAULT};
use crate::fpga::{self, Encoding, FpgaConfig, InputClass, Sampling};
use crate::hw;
use crate::it6664;
use crate::it6805::{
    self, VideoSignal, GC573_USER_COLORSPACE_RGB, GC573_USER_COLORSPACE_YCBCR420,
    GC573_USER_COLORSPACE_YCBCR422, GC573_USER_COLORSPACE_YCBCR444,
};
use crate::rx_eq::{self, RxEqResult, RxEqState, RxPort, RX_PORT_COUNT};
use crate::vfio::{
    gc573_vfio_cleanup, gc573_vfio_init, gc573_vfio_release_irq, gc573_vfio_setup_msi,
    gc573_vfio_unmap_bar, Gc573VfioCtx,
};
use crate::video::{Video, DESC_TABLE_SIZE, MAX_BUFFERS};

use super::led::{apply_led_initial, start_led_daemon, start_led_worker, stop_led_worker};
use super::osd::{help_destroy, osd_destroy};
use super::output::v4l2_pump_stop;
use super::preview::preview_stop;
use super::sdl_ffi::*;
use super::stream_audio::AudioStream;
use super::{
    led_mode, SignalWatch, StreamLedMode, BITSTREAM_ENABLED, LED_B, LED_G, LED_R,
    MEMLOCK_RESERVE_BYTES, SIGNAL_CHANGE_HITS, VIDEO_RING_1080P, VIDEO_RING_1440P, VIDEO_RING_4K,
    VIDEO_RING_720P, VIDEO_RING_MIN, VIDEO_STOP_HOT_MS,
};

/// `strerror()` for log messages (C prints the plain strerror text, not
/// Rust's "… (os error N)" io::Error display).
fn strerror(errno: i32) -> String {
    // SAFETY: strerror returns a valid static C string for any errnum.
    unsafe {
        let p = libc::strerror(errno);
        if p.is_null() {
            return format!("errno {}", errno);
        }
        std::ffi::CStr::from_ptr(p).to_string_lossy().into_owned()
    }
}

/// `colorspace_name()`.
pub fn colorspace_name(colorspace: u8) -> &'static str {
    match colorspace {
        GC573_USER_COLORSPACE_RGB => "RGB",
        GC573_USER_COLORSPACE_YCBCR422 => "YCbCr 4:2:2",
        GC573_USER_COLORSPACE_YCBCR444 => "YCbCr 4:4:4",
        GC573_USER_COLORSPACE_YCBCR420 => "YCbCr 4:2:0",
        _ => "unknown",
    }
}

/// `signal_input_class()` (C: static).
fn signal_input_class(sig: &VideoSignal) -> InputClass {
    if sig.width >= 1920 && sig.height >= 2160 {
        return InputClass::Uhd;
    }
    if sig.height <= 576 {
        return InputClass::Sd;
    }
    if sig.width > 720 || sig.height > 576 {
        return InputClass::Hd;
    }
    InputClass::Sd
}

/// `signal_sampling()` (C: static).
fn signal_sampling(sig: &VideoSignal) -> Sampling {
    match sig.colorspace {
        GC573_USER_COLORSPACE_RGB => Sampling::Rgb,
        GC573_USER_COLORSPACE_YCBCR422 => Sampling::Yuv422,
        GC573_USER_COLORSPACE_YCBCR444 => Sampling::Yuv444,
        _ => Sampling::Yuv420,
    }
}

/// `signal_colorimetry()` (C: static).
fn signal_colorimetry(sig: &VideoSignal) -> fpga::Colorimetry {
    // SD, including 240p super-resolution, is always BT.601.
    if signal_input_class(sig) == InputClass::Sd {
        return fpga::Colorimetry::Bt601;
    }
    if sig.colorimetry == 3 && (5..=6).contains(&sig.extended_colorimetry) {
        return fpga::Colorimetry::Bt2020;
    }
    fpga::Colorimetry::Bt709
}

/// `signal_encoding()` (C: static).
fn signal_encoding(sig: &VideoSignal) -> Encoding {
    if sig.colorspace != GC573_USER_COLORSPACE_RGB {
        return Encoding::Yuv;
    }
    if sig.rgb_quantization == 1 {
        Encoding::RgbLimited
    } else {
        Encoding::RgbFull
    }
}

/* Differential/test hooks for the C-static helpers */

#[doc(hidden)]
pub fn signal_input_class_for_test(sig: &VideoSignal) -> u32 {
    signal_input_class(sig) as u32
}

#[doc(hidden)]
pub fn signal_sampling_for_test(sig: &VideoSignal) -> u32 {
    signal_sampling(sig) as u32
}

#[doc(hidden)]
pub fn signal_colorimetry_for_test(sig: &VideoSignal) -> u32 {
    signal_colorimetry(sig) as u32
}

#[doc(hidden)]
pub fn signal_encoding_for_test(sig: &VideoSignal) -> u32 {
    signal_encoding(sig) as u32
}

#[doc(hidden)]
pub fn parse_eq_line_for_test(line: &str) -> Option<ParsedEqLine> {
    parse_eq_line(line)
}

/// `raise_memlock_limit()`.
pub fn raise_memlock_limit() {
    let mut rl: libc::rlimit = unsafe { std::mem::zeroed() };
    // SAFETY: rl is a valid out-pointer.
    if unsafe { libc::getrlimit(libc::RLIMIT_MEMLOCK, &mut rl) } < 0 {
        return;
    }

    if rl.rlim_cur == libc::RLIM_INFINITY && rl.rlim_max == libc::RLIM_INFINITY {
        pr_info!("RLIMIT_MEMLOCK: unlimited");
        return;
    }

    // Prefer a fully unlimited limit (needs CAP_SYS_RESOURCE); otherwise
    // raise the soft limit to the existing hard limit (never privileged).
    let mut want = libc::rlimit {
        rlim_cur: libc::RLIM_INFINITY,
        rlim_max: libc::RLIM_INFINITY,
    };
    // SAFETY: want is a valid rlimit pointer.
    if unsafe { libc::setrlimit(libc::RLIMIT_MEMLOCK, &want) } == 0 {
        rl = want;
    } else if rl.rlim_cur != rl.rlim_max {
        want = rl;
        want.rlim_cur = rl.rlim_max;
        // SAFETY: want is a valid rlimit pointer.
        if unsafe { libc::setrlimit(libc::RLIMIT_MEMLOCK, &want) } == 0 {
            rl = want;
        } else {
            let errno = std::io::Error::last_os_error().raw_os_error().unwrap_or(0);
            pr_warn!(
                "Cannot raise RLIMIT_MEMLOCK to the hard limit: {}",
                strerror(errno)
            );
        }
    }

    if rl.rlim_cur == libc::RLIM_INFINITY {
        pr_info!("RLIMIT_MEMLOCK: unlimited");
    } else {
        pr_info!(
            "RLIMIT_MEMLOCK: {} KB (hard limit {} KB)",
            rl.rlim_cur / 1024,
            rl.rlim_max / 1024
        );
    }
}

/* capget(2) structures — layouts verified against <linux/capability.h>
 * (__user_cap_header_struct: u32 version + i32 pid = 8 bytes;
 * __user_cap_data_struct: 3 × u32 = 12 bytes). */
#[repr(C)]
struct UserCapHeader {
    version: u32,
    pid: i32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct UserCapData {
    effective: u32,
    permitted: u32,
    inheritable: u32,
}

const LINUX_CAPABILITY_VERSION_3: u32 = 0x2008_0522;
const LINUX_CAPABILITY_U32S_3: usize = 2;
const CAP_IPC_LOCK: u32 = 14;

/// `has_cap_ipc_lock()` (C: static) — raw capget syscall, no libcap.
fn has_cap_ipc_lock() -> bool {
    let hdr = UserCapHeader {
        version: LINUX_CAPABILITY_VERSION_3,
        pid: 0,
    };
    let mut data = [UserCapData {
        effective: 0,
        permitted: 0,
        inheritable: 0,
    }; LINUX_CAPABILITY_U32S_3];
    // SAFETY: hdr/data are valid pointers with the kernel's expected
    // layouts; syscall(SYS_capget) writes at most sizeof(data).
    let ret = unsafe { libc::syscall(libc::SYS_capget, &hdr, data.as_mut_ptr()) };
    if ret < 0 {
        return false;
    }
    let idx = (CAP_IPC_LOCK >> 5) as usize;
    let mask = 1u32 << (CAP_IPC_LOCK & 31);
    (data[idx].effective & mask) != 0
}

/// `memlock_budget_bytes()` (C: static).
fn memlock_budget_bytes() -> usize {
    if has_cap_ipc_lock() {
        return usize::MAX;
    }
    let mut rl: libc::rlimit = unsafe { std::mem::zeroed() };
    // SAFETY: rl is a valid out-pointer.
    if unsafe { libc::getrlimit(libc::RLIMIT_MEMLOCK, &mut rl) } < 0 {
        return 0;
    }
    if rl.rlim_cur == libc::RLIM_INFINITY {
        return usize::MAX;
    }
    if rl.rlim_cur <= MEMLOCK_RESERVE_BYTES {
        return 0;
    }
    (rl.rlim_cur - MEMLOCK_RESERVE_BYTES) as usize
}

/* C: function-local statics in compute_output_and_buffers (rate-limit
 * state for the ENOMEM error); only the main-loop thread calls it. */
static REPORTED_WIDTH: AtomicU32 = AtomicU32::new(0);
static REPORTED_HEIGHT: AtomicU32 = AtomicU32::new(0);
static REPORTED_NEED: AtomicUsize = AtomicUsize::new(0);

/// `compute_output_and_buffers()` — returns (out_width, out_height,
/// num_buffers) or a negative errno. Native capture only: always request
/// the native frame size (C comment: a smaller output stalls the DMA).
pub fn compute_output_and_buffers(sig: &VideoSignal) -> Result<(u32, u32, u32), i32> {
    let budget = memlock_budget_bytes();
    let width = sig.width;
    let height = sig.height;

    if width == 0 || height == 0 || (width & 1) != 0 {
        return Err(-libc::EINVAL);
    }

    // C: ((size_t)width * height * 2U + 4095U) & ~(size_t)4095U — unsigned
    // wrap semantics preserved with wrapping ops.
    let frame_map = (width as usize)
        .wrapping_mul(height as usize)
        .wrapping_mul(2)
        .wrapping_add(4095)
        & !4095usize;
    let buffer_cost = frame_map.wrapping_add(DESC_TABLE_SIZE);

    // Pick a ring depth that keeps at least two FPGA channels armed while
    // one buffer is copied in software (C comment).
    let mut target = if frame_map <= 2 * 1024 * 1024 {
        VIDEO_RING_720P
    } else if frame_map <= 4 * 1024 * 1024 {
        VIDEO_RING_1080P
    } else if frame_map <= 8 * 1024 * 1024 {
        VIDEO_RING_1440P
    } else {
        VIDEO_RING_4K
    };

    if target > MAX_BUFFERS as u32 {
        target = MAX_BUFFERS as u32;
    }
    // Never go below three buffers while the budget allows two free channels.
    if target < VIDEO_RING_MIN {
        target = VIDEO_RING_MIN;
    }

    if budget != usize::MAX && buffer_cost > budget {
        if width != REPORTED_WIDTH.load(Ordering::Relaxed)
            || height != REPORTED_HEIGHT.load(Ordering::Relaxed)
            || buffer_cost != REPORTED_NEED.load(Ordering::Relaxed)
        {
            pr_err!(
                "Cannot map native {}x{} YUYV frame ({} KB) plus descriptor page: RLIMIT_MEMLOCK budget is {} KB; raise it with 'ulimit -l unlimited', LimitMEMLOCK=64M or CAP_IPC_LOCK",
                width,
                height,
                frame_map / 1024,
                budget / 1024
            );
            REPORTED_WIDTH.store(width, Ordering::Relaxed);
            REPORTED_HEIGHT.store(height, Ordering::Relaxed);
            REPORTED_NEED.store(buffer_cost, Ordering::Relaxed);
        }
        return Err(-libc::ENOMEM);
    }

    REPORTED_WIDTH.store(0, Ordering::Relaxed);
    REPORTED_HEIGHT.store(0, Ordering::Relaxed);
    REPORTED_NEED.store(0, Ordering::Relaxed);

    let buffers = if budget == usize::MAX || buffer_cost == 0 {
        target
    } else {
        let mut b = (budget / buffer_cost) as u32;
        if b == 0 {
            b = 1;
        }
        if b > target {
            b = target;
        }
        b
    };

    if buffers < target {
        pr_info!(
            "RLIMIT_MEMLOCK allows {} of {} DMA buffers for {}x{} ({} KB each)",
            buffers,
            target,
            width,
            height,
            buffer_cost / 1024
        );
    }

    Ok((width, height, buffers))
}

/// `wait_capture_scdt()` (C: static) — poll the IT6805 for SCDT, 20 ms
/// between polls, up to `timeout_ms` total.
fn wait_capture_scdt(bar0: Bar0, timeout_ms: u32) -> bool {
    let mut waited = 0u32;
    while waited < timeout_ms {
        let mut st = VideoSignal::default();
        if it6805::poll_status(bar0, &mut st).is_ok() && st.scdt_locked {
            return true;
        }
        // C: SDL_Delay(20).
        std::thread::sleep(std::time::Duration::from_millis(20));
        waited += 20;
    }
    false
}

/* Link EQ saved state (C: static struct gc573_rx_eq_state
 * g_eq_saved[GC573_RX_PORT_COUNT] + g_eq_saved_loaded). */

const EQ_STATE_KEYS: [&str; RX_PORT_COUNT] = ["input", "capture"];

static EQ_SAVED: Mutex<[RxEqState; RX_PORT_COUNT]> = Mutex::new([
    RxEqState {
        valid: false,
        dfe: false,
        rs: [0; 3],
        taps: [[0; 3]; 3],
    },
    RxEqState {
        valid: false,
        dfe: false,
        rs: [0; 3],
        taps: [[0; 3]; 3],
    },
]);
static EQ_SAVED_LOADED: AtomicBool = AtomicBool::new(false);

fn eq_saved_lock() -> MutexGuard<'static, [RxEqState; RX_PORT_COUNT]> {
    EQ_SAVED.lock().unwrap_or_else(|e| e.into_inner())
}

/// `eq_state_path()` (C: static) — $XDG_STATE_HOME/everlive/link-eq or
/// ~/.local/state/everlive/link-eq; optionally creates missing dirs.
fn eq_state_path(create_dir: bool) -> Option<String> {
    let base = std::env::var_os("XDG_STATE_HOME").filter(|v| !v.is_empty());
    let home = std::env::var_os("HOME").filter(|v| !v.is_empty());
    let dir = if let Some(base) = base {
        format!("{}/everlive", base.to_string_lossy())
    } else {
        let home = home?;
        format!("{}/.local/state/everlive", home.to_string_lossy())
    };
    // C: snprintf into char dir[PATH_MAX]; truncation rejects the path.
    if dir.len() >= libc::PATH_MAX as usize {
        return None;
    }
    if create_dir {
        // Create each missing component (~/.local/state may not exist).
        // C mkdir()s every prefix and ignores errors (EEXIST included).
        let bytes = dir.as_bytes();
        for i in 1..bytes.len() {
            if bytes[i] == b'/' {
                let _ = std::fs::create_dir(&dir[..i]);
            }
        }
        let _ = std::fs::create_dir(&dir);
    }
    let path = format!("{}/link-eq", dir);
    // C: n = snprintf(buf, len, "%s/link-eq", dir); return n > 0 && n < len.
    if path.is_empty() || path.len() >= libc::PATH_MAX as usize {
        return None;
    }
    Some(path)
}

/// C isspace() for byte inputs (scanf whitespace directives).
fn is_c_space(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | b'\n' | 0x0b | 0x0c | b'\r')
}

/// Mirror of the C sscanf call in `eq_state_load`:
/// `sscanf(line, "%15s dfe=%u rs=%x,%x,%x taps=%x,%x,%x,%x,%x,%x,%x,%x,%x", ...)`
/// with 14 conversions. Returns the parsed values only when all 14
/// conversions succeed (C: `!= 14 → continue`). glibc semantics mirrored:
/// whitespace directives skip any amount of whitespace, `%u`/`%x` accept an
/// optional sign, `%x` accepts an optional 0x prefix when a hex digit
/// follows, values clamp at ULONG_MAX like glibc strtoul and then
/// truncate to the target unsigned int.
struct EqScan<'a> {
    b: &'a [u8],
    pos: usize,
}

impl<'a> EqScan<'a> {
    fn skip_ws(&mut self) {
        while self.pos < self.b.len() && is_c_space(self.b[self.pos]) {
            self.pos += 1;
        }
    }

    fn lit(&mut self, c: u8) -> bool {
        if self.pos < self.b.len() && self.b[self.pos] == c {
            self.pos += 1;
            true
        } else {
            false
        }
    }

    /// `%15s` — skip leading whitespace, read up to 15 non-whitespace bytes.
    fn scan_key(&mut self) -> Option<String> {
        self.skip_ws();
        let start = self.pos;
        while self.pos < self.b.len() && !is_c_space(self.b[self.pos]) && self.pos - start < 15 {
            self.pos += 1;
        }
        if self.pos == start {
            return None;
        }
        Some(String::from_utf8_lossy(&self.b[start..self.pos]).into_owned())
    }

    /// `%u` (base 10) or `%x` (base 16) into an unsigned int.
    fn scan_uint(&mut self, base: u32) -> Option<u32> {
        self.skip_ws();
        let mut neg = false;
        if self.pos < self.b.len() && (self.b[self.pos] == b'+' || self.b[self.pos] == b'-') {
            neg = self.b[self.pos] == b'-';
            self.pos += 1;
        }
        // glibc strtoul base-16: consume "0x"/"0X" only when a hex digit
        // follows.
        if base == 16
            && self.pos + 2 < self.b.len()
            && self.b[self.pos] == b'0'
            && (self.b[self.pos + 1] == b'x' || self.b[self.pos + 1] == b'X')
            && (self.b[self.pos + 2] as char).is_ascii_hexdigit()
        {
            self.pos += 2;
        }
        let dstart = self.pos;
        let mut val: u64 = 0;
        while self.pos < self.b.len() {
            let c = self.b[self.pos] as char;
            let Some(d) = c.to_digit(base) else { break };
            // glibc strtoul clamps at ULONG_MAX on overflow (ERANGE),
            // then scanf truncates to the target unsigned int.
            val = val.saturating_mul(base as u64).saturating_add(d as u64);
            self.pos += 1;
        }
        if self.pos == dstart {
            return None;
        }
        if neg {
            val = val.wrapping_neg();
        }
        Some(val as u32)
    }
}

/// Parsed saved-EQ line: key, dfe, rs (7-bit masked), taps (u8-truncated).
type ParsedEqLine = (String, bool, [u8; 3], [[u8; 3]; 3]);

/// Parse one saved-EQ line; None when the C sscanf would return != 14.
fn parse_eq_line(line: &str) -> Option<ParsedEqLine> {
    let mut s = EqScan {
        b: line.as_bytes(),
        pos: 0,
    };
    let key = s.scan_key()?;
    s.skip_ws();
    if !s.lit(b'd') || !s.lit(b'f') || !s.lit(b'e') || !s.lit(b'=') {
        return None;
    }
    let dfe = s.scan_uint(10)?;
    s.skip_ws();
    if !s.lit(b'r') || !s.lit(b's') || !s.lit(b'=') {
        return None;
    }
    let mut rs = [0u32; 3];
    for (i, r) in rs.iter_mut().enumerate() {
        *r = s.scan_uint(16)?;
        if i < 2 && !s.lit(b',') {
            return None;
        }
    }
    s.skip_ws();
    if !s.lit(b't') || !s.lit(b'a') || !s.lit(b'p') || !s.lit(b's') || !s.lit(b'=') {
        return None;
    }
    let mut t = [0u32; 9];
    for (i, v) in t.iter_mut().enumerate() {
        *v = s.scan_uint(16)?;
        if i < 8 && !s.lit(b',') {
            return None;
        }
    }
    // C: st.dfe = dfe != 0; st.rs[ch] = (u8)(rs[ch] & 0x7f);
    //    st.taps[ch][k] = (u8)t[ch*3+k];
    let mut rs8 = [0u8; 3];
    let mut taps = [[0u8; 3]; 3];
    for ch in 0..3 {
        rs8[ch] = (rs[ch] & 0x7f) as u8;
        for k in 0..3 {
            taps[ch][k] = t[ch * 3 + k] as u8;
        }
    }
    Some((key, dfe != 0, rs8, taps))
}

/// `eq_state_load()` — read $XDG_STATE_HOME/everlive/link-eq (or the
/// ~/.local/state fallback) into the in-memory saved EQ table.
pub fn eq_state_load() {
    EQ_SAVED_LOADED.store(true, Ordering::Relaxed);
    let Some(path) = eq_state_path(false) else {
        return;
    };
    let Ok(content) = std::fs::read(&path) else {
        return;
    };
    // C reads with fgets(line, 256, f): chunks of at most 255 bytes, split
    // at '\n' (kept in the buffer). Mirror the chunking so over-long
    // corrupt lines are parsed exactly like C.
    let mut pos = 0usize;
    while pos < content.len() {
        let mut end = pos;
        while end < content.len() && end - pos < 255 && content[end] != b'\n' {
            end += 1;
        }
        if end < content.len() && content[end] == b'\n' && end - pos < 255 {
            end += 1; // keep the newline, like fgets
        }
        let line = String::from_utf8_lossy(&content[pos..end]);
        pos = end;

        if let Some((key, dfe, rs, taps)) = parse_eq_line(&line) {
            let st = RxEqState {
                valid: true,
                dfe,
                rs,
                taps,
            };
            let mut saved = eq_saved_lock();
            for (port, key_name) in EQ_STATE_KEYS.iter().enumerate() {
                if key == *key_name {
                    saved[port] = st;
                }
            }
        }
    }
}

/// `eq_state_save()` — write the saved EQ table atomically (tmp + rename).
pub fn eq_state_save() {
    let Some(path) = eq_state_path(true) else {
        return;
    };
    let tmp = format!("{}.tmp", path);
    let saved = eq_saved_lock();
    let mut out =
        String::from("# EverLive GC573 link EQ that was error-free last time (safe to delete)\n");
    for (port, key) in EQ_STATE_KEYS.iter().enumerate() {
        let st = &saved[port];
        if !st.valid {
            continue;
        }
        out.push_str(&format!(
            "{} dfe={} rs={:02x},{:02x},{:02x} taps={:02x},{:02x},{:02x},{:02x},{:02x},{:02x},{:02x},{:02x},{:02x}\n",
            key,
            if st.dfe { 1 } else { 0 },
            st.rs[0],
            st.rs[1],
            st.rs[2],
            st.taps[0][0],
            st.taps[0][1],
            st.taps[0][2],
            st.taps[1][0],
            st.taps[1][1],
            st.taps[1][2],
            st.taps[2][0],
            st.taps[2][1],
            st.taps[2][2]
        ));
    }
    drop(saved);
    // C: fopen(tmp, "w") fails → return; fclose fails → unlink(tmp).
    if std::fs::write(&tmp, out.as_bytes()).is_err() {
        return;
    }
    if std::fs::rename(&tmp, &path).is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
}

/// `tune_link_eq()` — equalise the HDMI 2.0 link (card input first, then
/// the internal hop) before the timing is measured.
pub fn tune_link_eq(bar0: Bar0) {
    let mut touched = false;
    let mut save = false;

    if !rx_eq::link_is_hdmi2(bar0) {
        return;
    }
    if !EQ_SAVED_LOADED.load(Ordering::Relaxed) {
        eq_state_load();
    }

    for port in [RxPort::Input, RxPort::Capture] {
        let name = rx_eq::port_name(port);
        // C passes &g_eq_saved[port] (const); copy it out so the mutex is
        // not held across the (long) hardware tune.
        let saved_copy = eq_saved_lock()[port as usize];
        let mut eq = RxEqResult::default();
        let ret = rx_eq::eq_tune(bar0, port, Some(&saved_copy), &mut eq);

        if let Err(e) = ret {
            pr_warn!("HDMI 2.0 link EQ ({}) failed: {}", name, e);
            touched = true;
            continue;
        }
        if !eq.ran {
            if eq.ced_valid {
                println!("[HDMI] Link EQ {}: error-free; keeping current EQ", name);
            } else if std::env::var_os("EVERLIVE_NO_AUTO_EQ").is_none() {
                println!("[HDMI] Link EQ {}: skipped", name);
            }
            continue;
        }
        touched = true;
        if eq.state.valid && !eq.used_saved {
            eq_saved_lock()[port as usize] = eq.state;
            save = true;
        }
        let saved_info = if !eq.saved_tried {
            "none".to_string()
        } else {
            format!("{} errors", eq.saved_errors)
        };
        let before = if eq.before_valid {
            format!("{}", eq.errors_before)
        } else {
            "n/a".to_string()
        };
        let after = if eq.ced_valid {
            format!("{}", eq.errors_after)
        } else {
            "n/a".to_string()
        };
        println!(
            "[HDMI] Link EQ {}: TMDS errors {} -> {} per 100 ms (B/G/R {}/{}/{}) | RS B/G/R 0x{:02x}/0x{:02x}/0x{:02x} | saved EQ {} | auto-EQ {} | DFE {} | sweep {} | skew {} | {} ms",
            name,
            before,
            after,
            eq.ch_errors_after[0],
            eq.ch_errors_after[1],
            eq.ch_errors_after[2],
            eq.rs[0],
            eq.rs[1],
            eq.rs[2],
            saved_info,
            if eq.used_saved {
                "skipped"
            } else if eq.auto_eq_done {
                "done"
            } else {
                "failed"
            },
            if eq.dfe_applied { "on" } else { "off" },
            if !eq.swept {
                "no"
            } else if eq.kept_auto {
                "lost to auto-EQ"
            } else {
                "yes"
            },
            if !eq.swept {
                "auto"
            } else if eq.skew_trained {
                "trained"
            } else {
                "forced 0"
            },
            eq.elapsed_ms
        );
    }
    if save {
        eq_state_save();
    }
    if !touched {
        return;
    }

    if wait_capture_scdt(bar0, 500) {
        return;
    }
    // Retuning the input can leave the IT6664's TX1 on a stale clock
    // without the RX ever reporting a sync loss (C comment); re-arm.
    pr_warn!("SCDT did not re-lock within 500 ms after link EQ; re-arming the IT6664 outputs");
    if it6664::relink_outputs(bar0).is_err() {
        pr_warn!("IT6664 output re-arm failed");
        return;
    }
    if wait_capture_scdt(bar0, 1000) {
        pr_info!("Capture link re-locked after re-arming the IT6664 outputs");
    } else {
        pr_warn!("SCDT still not locked after re-arming the IT6664 outputs");
    }
}

/// `signal_usable()`.
pub fn signal_usable(sig: &VideoSignal) -> bool {
    sig.scdt_locked
        && sig.avi_valid
        && sig.width != 0
        && sig.height != 0
        && sig.pixel_clock_khz != 0
        && sig.frame_rate_hz != 0
}

/// `signal_rate_changed()` — mirrors the kernel's 2 Hz frame-rate
/// hysteresis plus the x100 bucket check.
pub fn signal_rate_changed(hz_a: u32, x100_a: u32, hz_b: u32, x100_b: u32) -> bool {
    if hz_a == 0 || hz_b == 0 {
        return hz_a != hz_b;
    }

    // C: hz_a > hz_b ? hz_a - hz_b : hz_b - hz_a — identical to abs_diff
    // for unsigned integers.
    let hz_diff = hz_a.abs_diff(hz_b);
    if hz_diff >= 2 {
        return true;
    }

    // A short pixel-clock sample can under-read 1440p120 by several Hz
    // while normalizing to the same nominal rate (C comment).
    if x100_a == 0 || x100_b == 0 {
        return false;
    }
    let x100_diff = x100_a.abs_diff(x100_b);
    x100_diff > 1000
}

/// `signal_parameters_equal()`.
pub fn signal_parameters_equal(a: &VideoSignal, b: &VideoSignal, compare_rate: bool) -> bool {
    if a.width != b.width
        || a.height != b.height
        || a.interlaced != b.interlaced
        || a.colorspace != b.colorspace
    {
        return false;
    }

    !compare_rate
        || !signal_rate_changed(
            a.frame_rate_hz,
            a.frame_rate_x100,
            b.frame_rate_hz,
            b.frame_rate_x100,
        )
}

/// `display_aspect_for_signal()` — 3840x1080 is RetroTINK-4K Pro
/// anamorphic 16:9; 240p/288p/480i/576i are presented as 4:3 (C comments).
pub fn display_aspect_for_signal(sig: &VideoSignal) -> f32 {
    if sig.width == 3840 && sig.height == 1080 {
        return 16.0 / 9.0;
    }

    match sig.height {
        240 | 288 | 480 | 576 => 4.0 / 3.0,
        _ => sig.width as f32 / sig.height as f32,
    }
}

/// `configure_and_start()` — program the IT6805 output path, configure the
/// FPGA VIP, (re)initialize the video DMA ring and start capture.
pub fn configure_and_start(
    ctx: &mut Gc573VfioCtx,
    video: &mut Video,
    video_ready: &mut bool,
    sig: &mut VideoSignal,
    out_width: u32,
    out_height: u32,
    num_buffers: u32,
) -> i32 {
    // SAFETY: ctx is a live VFIO context (caller contract, mirrors C
    // passing ctx->bar0); Bar0::from_raw validates null/zero-size.
    let Some(bar0) = (unsafe { Bar0::from_raw(ctx.bar0, ctx.bar0_size) }) else {
        return -libc::EINVAL;
    };

    // Program the IT6805 output path first: TTL/LVDS mode, DDR/dual-pixel
    // selection, colour space and the final tristate release (C comment).
    if let Err(e) = it6805::apply_signal_output(bar0, sig) {
        pr_err!("IT6805 output path enable failed: {}", e);
        return e;
    }

    let cfg = FpgaConfig {
        input_width: sig.width,
        input_height: sig.height,
        output_width: out_width,
        output_height: out_height,
        input_frame_rate_hz: sig.frame_rate_hz,
        input_frame_rate_x100: sig.frame_rate_x100,
        output_frame_rate_hz: sig.frame_rate_hz,
        input_class: signal_input_class(sig),
        input_encoding: signal_encoding(sig),
        input_sampling: signal_sampling(sig),
        input_colorimetry: signal_colorimetry(sig),
        interlaced: sig.interlaced,
        dual_pixel: sig.dual_pixel,
        ddr: sig.ddr,
    };

    // Ensure FPGA DDR sampler is armed.
    let _ = hw::bridge_wait_for_ddr(bar0);

    if let Err(e) = fpga::reset_dma(bar0) {
        pr_err!("FPGA DMA reset failed: {}", e);
        return e;
    }

    if let Err(e) = fpga::configure(bar0, &cfg) {
        pr_err!("FPGA VIP configuration failed: {}", e);
        return e;
    }

    if *video_ready && (video.width != out_width || video.height != out_height) {
        video.stop_timeout(ctx, VIDEO_STOP_HOT_MS as u32);
        video.cleanup(ctx);
        *video_ready = false;
    }

    if !*video_ready {
        let mut ret = video.init(ctx, bar0, out_width, out_height, num_buffers);
        if let Err(e) = ret {
            if num_buffers > 1 && (e == -libc::ENOMEM || e == -libc::EPERM || e == -libc::EAGAIN) {
                // VFIO pins every mapped frame against RLIMIT_MEMLOCK.
                // Keep the image alive with one buffer instead of failing
                // capture completely (C comment).
                pr_warn!(
                    "VFIO memlock limit reached with {} DMA buffers; retrying with 1 buffer",
                    num_buffers
                );
                ret = video.init(ctx, bar0, out_width, out_height, 1);
            }
        }
        if let Err(e) = ret {
            pr_err!("Video DMA initialization failed: {}", e);
            return e;
        }
        *video_ready = true;
    }

    if let Err(e) = video.start(ctx) {
        pr_err!("Video DMA start failed: {}", e);
        return e;
    }

    // The DMA reset can return the LED block to the bitstream default.
    // Re-arm the selected colour (C comment).
    if led_mode() == StreamLedMode::Wave {
        let default_zones: [u32; 5] = [0x00ff0000, 0x00ffff00, 0x0000ff00, 0x0000ffff, 0x008000ff];
        let _ = hw::set_led_zones(bar0, &default_zones);
    } else {
        hw::led_refresh(
            bar0,
            LED_R.load(Ordering::Relaxed),
            LED_G.load(Ordering::Relaxed),
            LED_B.load(Ordering::Relaxed),
        );
    }

    if !fpga::mode_known(
        sig.width,
        sig.height,
        sig.frame_rate_hz,
        sig.frame_rate_x100,
    ) {
        pr_info!(
            "Mode {}x{}{} @ {}.{:02} Hz is not in the verified kernel table; attempting anyway",
            sig.width,
            sig.height,
            if sig.interlaced { "i" } else { "p" },
            sig.frame_rate_x100 / 100,
            sig.frame_rate_x100 % 100
        );
    }

    println!(
        "[VIDEO] Capturing {}x{}{} @ {}.{:02} Hz (VIP period {:.2} Hz, {}, pclk {} kHz) -> {}x{} YUYV{}",
        sig.width,
        sig.height,
        if sig.interlaced { "i" } else { "p" },
        sig.frame_rate_x100 / 100,
        sig.frame_rate_x100 % 100,
        sig.frame_rate_x100 as f64 / 100.0,
        colorspace_name(sig.colorspace),
        sig.pixel_clock_khz,
        out_width,
        out_height,
        if out_width != sig.width || out_height != sig.height {
            " (scaled)"
        } else {
            ""
        }
    );
    println!(
        "[VIDEO] IT6805 output: DDR={} dual-pixel={} DVI={}",
        sig.ddr as u32, sig.dual_pixel as u32, sig.is_dvi as u32
    );
    if sig.interlaced {
        let field_height = sig.height / 2;
        println!(
            "[VIDEO] Interlaced field {}x{}, clip_height=0x{:08x}",
            sig.width,
            field_height,
            (field_height << 16) | field_height
        );
    }

    let vstat = bar0.readl(0x1004);
    let vwidth = bar0.readl(0x1008);
    let vheight = bar0.readl(0x100c);
    let vddr = bar0.readl(0x107c);
    let gpio = bar0.readl(0x40);
    println!(
        "[VIDEO] FPGA Bridge: status=0x{:08x} size={}x{} DDR=0x{:08x} GPIO=0x{:08x} (Splitter SCDT Pin3={})",
        vstat,
        vwidth & 0xffff,
        vheight & 0xffff,
        vddr,
        gpio,
        ((gpio & (1 << 3)) != 0) as u32
    );
    println!(
        "[VIDEO] VIP regs period=0x{:08x} rate=0x{:08x}",
        bar0.readl(0x103c),
        bar0.readl(0x1080)
    );

    0
}

/// `watch_capture()` (C: static) — latch a candidate signal into the watch.
fn watch_capture(watch: &mut SignalWatch, probe: &VideoSignal, timing_diff: bool) {
    watch.active = true;
    watch.width = probe.width;
    watch.height = probe.height;
    watch.interlaced = probe.interlaced;
    watch.colorspace = probe.colorspace;
    watch.frame_rate_hz = probe.frame_rate_hz;
    watch.frame_rate_x100 = probe.frame_rate_x100;
    watch.rate_valid = probe.frame_rate_hz != 0;
    watch.timing_diff = timing_diff;
    watch.hits = 1;
}

/// `watch_update()` — signal-change hysteresis state machine.
pub fn watch_update(watch: &mut SignalWatch, current: &VideoSignal, probe: &VideoSignal) -> bool {
    let probe_rate_valid = probe.frame_rate_hz != 0;
    let timing_current = probe.width == current.width
        && probe.height == current.height
        && probe.interlaced == current.interlaced
        && probe.colorspace == current.colorspace;
    let rate_current = !probe_rate_valid
        || current.frame_rate_hz == 0
        || !signal_rate_changed(
            probe.frame_rate_hz,
            probe.frame_rate_x100,
            current.frame_rate_hz,
            current.frame_rate_x100,
        );

    if !watch.active {
        if timing_current && rate_current {
            return false;
        }
        watch_capture(watch, probe, !timing_current);
        return false;
    }

    let timing_candidate = watch.width == probe.width
        && watch.height == probe.height
        && watch.interlaced == probe.interlaced
        && watch.colorspace == probe.colorspace;
    let rate_candidate = !probe_rate_valid
        || !watch.rate_valid
        || !signal_rate_changed(
            probe.frame_rate_hz,
            probe.frame_rate_x100,
            watch.frame_rate_hz,
            watch.frame_rate_x100,
        );

    if timing_candidate && rate_candidate {
        // A cheap timing probe cannot confirm a rate-only change. Require
        // two pixel-clock probes for that case, but let a timing probe
        // confirm a candidate that already differs in geometry or
        // colorspace (C comment).
        if !probe_rate_valid && !watch.timing_diff {
            return false;
        }
        if probe_rate_valid {
            watch.frame_rate_hz = probe.frame_rate_hz;
            watch.frame_rate_x100 = probe.frame_rate_x100;
            watch.rate_valid = true;
        }
        watch.hits += 1;
        return watch.hits >= SIGNAL_CHANGE_HITS;
    }

    if timing_current && rate_current {
        *watch = SignalWatch::default();
        return false;
    }

    watch_capture(watch, probe, !timing_current);
    false
}

/// C: function-local `static unsigned int ced_quiet_ticks` in
/// capture_log_ced_tick (only the main-loop thread calls it).
static CED_QUIET_TICKS: AtomicU32 = AtomicU32::new(0);

/// `capture_log_ced_tick()` — periodic TMDS error counters per receiver.
pub fn capture_log_ced_tick(bar0: Bar0, now: u64) {
    let mut ced = [rx_eq::RxCed::default(); RX_PORT_COUNT];
    let mut have = [false; RX_PORT_COUNT];
    let mut any = false;
    let mut errors = false;

    for port in [RxPort::Input, RxPort::Capture] {
        let c = &mut ced[port as usize];
        // C: `if (gc573_rx_ced_poll(...) != 0 || !(valid[0]||valid[1]||valid[2])) continue;`
        if rx_eq::ced_poll(bar0, port, now, c).is_err() || !(c.valid[0] || c.valid[1] || c.valid[2])
        {
            continue;
        }
        have[port as usize] = true;
        any = true;
        if c.count[0] != 0 || c.count[1] != 0 || c.count[2] != 0 {
            errors = true;
        }
    }
    // C: `if (any && (errors || ++ced_quiet_ticks >= 10))` — the
    // increment is short-circuited away when errors is true.
    if any {
        let quiet = if errors {
            CED_QUIET_TICKS.load(Ordering::Relaxed)
        } else {
            CED_QUIET_TICKS.fetch_add(1, Ordering::Relaxed) + 1
        };
        if errors || quiet >= 10 {
            CED_QUIET_TICKS.store(0, Ordering::Relaxed);
            let mut line = String::from("[HDMI] TMDS errors B/G/R");
            for port in [RxPort::Input, RxPort::Capture] {
                let c = &ced[port as usize];
                if !have[port as usize] {
                    line.push_str(&format!(" | {} n/a", rx_eq::port_name(port)));
                    continue;
                }
                line.push_str(&format!(
                    " | {} {}/{}/{} in {} ms",
                    rx_eq::port_name(port),
                    if c.valid[0] { c.count[0] as u32 } else { 0 },
                    if c.valid[1] { c.count[1] as u32 } else { 0 },
                    if c.valid[2] { c.count[2] as u32 } else { 0 },
                    c.window_ms
                ));
            }
            line.push_str(if errors { "" } else { " (clean)" });
            println!("{}", line);
        }
    }
}

// ---------------------------------------------------------------------------
// System-resume recovery (C: resume_quiesce / resume_reinit)
// ---------------------------------------------------------------------------

/// `struct resume_ctx`. C holds raw pointers; Rust uses borrows — the
/// main loop (gc573_user_streamer.c port) owns all four objects and
/// lends them here for the duration of the recovery, so the null checks
/// C performs (`if (rc->video_ready)`, `rc->edid_spec ? ... : ...`) are
/// unrepresentable except for the `Option` fields.
pub struct ResumeCtx<'a> {
    pub vfio: &'a mut Gc573VfioCtx,
    pub video: &'a mut Video,
    pub audio: &'a mut AudioStream,
    pub pci_addr: Option<&'a str>,
    pub edid_spec: Option<&'a str>,
    pub video_ready: &'a mut bool,
    pub worker_was_running: bool,
}

/// C: `resume_quiesce` — tear everything down so the hardware can be
/// re-initialized after a system resume. Runs on the main loop thread;
/// the audio worker is stopped (and joined) here before the VFIO
/// context is cleaned up.
pub fn resume_quiesce(rc: &mut ResumeCtx<'_>) {
    rc.worker_was_running = rc.audio.worker_started.load(Ordering::Acquire);

    v4l2_pump_stop();
    preview_stop();
    stop_led_worker();
    rc.audio.audio_stop_capture();
    rc.audio.audio_worker_stop();
    rc.video.stop_timeout(rc.vfio, VIDEO_STOP_HOT_MS as u32);
    camera_mark_no_signal();

    if rc.audio.dma_ready {
        rc.audio.dma.cleanup(rc.vfio);
        rc.audio.dma_ready = false;
    }
    rc.video.cleanup(rc.vfio);
    *rc.video_ready = false;
    gc573_vfio_cleanup(rc.vfio);
}

/// C: `resume_reinit` — re-run the startup hardware bring-up. Video/audio
/// DMA mappings and worker threads were already torn down by
/// [`resume_quiesce`]. On failure the VFIO context is cleaned up so the
/// caller can retry with a fresh container. Returns 0 on success, a
/// negative errno on failure (C: `ret < 0 ? ret : -EIO`; every goto in
/// C carries a negative `ret`, so the errno is returned directly).
pub fn resume_reinit(rc: &mut ResumeCtx<'_>) -> i32 {
    if let Err(e) = gc573_vfio_init(rc.vfio, rc.pci_addr) {
        gc573_vfio_cleanup(rc.vfio);
        return e;
    }

    // The AudioStream reaches the VFIO context through the raw pointer
    // set at startup (C reads dma->vfio implicitly); re-assert it against
    // the same, re-initialized-in-place context struct.
    rc.audio.set_ctx(rc.vfio as *mut Gc573VfioCtx);

    // SAFETY: ctx is a live VFIO context just re-initialized above
    // (caller contract, mirrors C passing ctx->bar0); Bar0::from_raw
    // validates null/zero-size. C's gc573_user_hw_init(NULL) returns
    // -EINVAL, which is what the None arm returns.
    let Some(bar0) = (unsafe { Bar0::from_raw(rc.vfio.bar0, rc.vfio.bar0_size) }) else {
        gc573_vfio_cleanup(rc.vfio);
        return -libc::EINVAL;
    };

    if let Err(e) = hw::hw_init(bar0) {
        gc573_vfio_cleanup(rc.vfio);
        return e;
    }

    apply_led_initial(bar0);
    // SAFETY: rc.vfio stays valid until stop_led_worker() returns; the
    // worker is stopped on every failure path below and by the caller's
    // next resume_quiesce, mirroring C's lifetime rule.
    if !unsafe { start_led_worker(rc.vfio as *mut Gc573VfioCtx) } {
        pr_warn!("LED worker restart failed after resume");
    }

    if let Err(e) = it6664::init(bar0) {
        stop_led_worker();
        gc573_vfio_cleanup(rc.vfio);
        return e;
    }

    if edid::edid_select(rc.edid_spec, None).is_err() {
        pr_warn!(
            "EDID profile '{}' unusable after resume; using default",
            rc.edid_spec.unwrap_or("(default)")
        );
        let _ = edid::edid_select(Some(GC573_EDID_PROFILE_DEFAULT), None);
    }
    BITSTREAM_ENABLED.store(edid::edid_advertises_bitstream(), Ordering::Relaxed);

    if let Err(e) = it6805::init(bar0) {
        stop_led_worker();
        gc573_vfio_cleanup(rc.vfio);
        return e;
    }

    let active_name = edid::edid_active_name();
    let ret = edid::program_edid_by_name(bar0, Some(&active_name), None);
    if ret < 0 {
        stop_led_worker();
        gc573_vfio_cleanup(rc.vfio);
        return ret;
    }

    if let Err(e) = it6664::enable_source(bar0) {
        stop_led_worker();
        gc573_vfio_cleanup(rc.vfio);
        return e;
    }

    if gc573_vfio_setup_msi(rc.vfio).is_err() {
        pr_warn!("Interrupt setup failed after resume; falling back to IRQ polling");
    }

    if rc.audio.dma.init(rc.vfio, bar0).is_ok() {
        rc.audio.dma_ready = true;
        if rc.worker_was_running && rc.audio.audio_worker_start().is_err() {
            pr_warn!("Audio worker restart failed after resume");
        }
    } else {
        pr_warn!("Audio DMA remap failed after resume; continuing video-only");
        rc.audio.dma_ready = false;
    }

    rc.audio.stream_reset_audio();
    0
}

// ---------------------------------------------------------------------------
// Teardown trace complex (C: trace_dump .. run_teardown_trace)
// ---------------------------------------------------------------------------
//
// Diagnostic helper: walks the teardown sequence phase by phase, dumping
// MMIO state and showing a large phase number in the window so a human can
// correlate the LED colour with the exact teardown step. Ported 1:1,
// including the printf/fflush ordering. The em dashes in the phase titles
// are U+2014 (E2 80 94), hexdump-verified against the C source.

/// C: `trace_dump`. C's `%-28s` left-justifies the tag to width 28 (longer
/// tags print in full) — identical to Rust's `{:<28}`.
fn trace_dump(ctx: &Gc573VfioCtx, tag: &str) {
    // C: `if (!ctx || !ctx->bar0)` — the Rust reference is never null.
    let bar0 = if ctx.bar0.is_null() {
        None
    } else {
        // SAFETY: bar0/bar0_size describe the live VFIO mapping owned by
        // `ctx`; it stays mapped until `gc573_vfio_unmap_bar`, which the
        // caller sequences after the last trace_dump (mirroring C).
        unsafe { Bar0::from_raw(ctx.bar0, ctx.bar0_size) }
    };
    let Some(bar0) = bar0 else {
        println!("[TRACE] {:<28} BAR not mapped", tag);
        let _ = std::io::stdout().flush();
        return;
    };
    // Exact C register offsets; all within the GC573 BAR0 window (2 MiB),
    // so Bar0's bounds check never fires here.
    println!(
        "[TRACE] {:<28} rst={:08x} irq={:08x}/{:08x} ctl={:08x} ch={:08x} leddiv={:08x} leden={:08x} scr={:08x},{:08x},{:08x},{:08x} vip={:08x} ddr={:08x} vrst={:08x}",
        tag,
        bar0.readl(0x0000c),
        bar0.readl(0x00010),
        bar0.readl(0x0001c),
        bar0.readl(0x00304),
        bar0.readl(0x00300),
        bar0.readl(0x00800),
        bar0.readl(0x00804),
        bar0.readl(0x02008),
        bar0.readl(0x0200c),
        bar0.readl(0x02010),
        bar0.readl(0x02014),
        bar0.readl(0x01000),
        bar0.readl(0x0107c),
        bar0.readl(0x50000),
    );
    let _ = std::io::stdout().flush();
}

/// C: `trace_draw_digit` (seven-segment phase number).
///
/// # Safety
/// `renderer` must be null or a valid SDL_Renderer.
unsafe fn trace_draw_digit(
    renderer: *mut SDL_Renderer,
    digit: libc::c_int,
    x: libc::c_int,
    y: libc::c_int,
    w: libc::c_int,
    h: libc::c_int,
) {
    // Seven-segment masks for 0..9.
    const MASKS: [u32; 10] = [0x3f, 0x06, 0x5b, 0x4f, 0x66, 0x6d, 0x7d, 0x07, 0x7f, 0x6f];
    let mask = if (0..=9).contains(&digit) {
        MASKS[digit as usize]
    } else {
        0
    };
    let t = w / 6;
    // SAFETY: caller contract.
    unsafe { SDL_SetRenderDrawColor(renderer, 240, 240, 240, 255) };
    // C: #define SEG(bit, rx, ry, rw, rh) — draws the segment when the
    // mask bit is set.
    macro_rules! seg {
        ($bit:expr, $rx:expr, $ry:expr, $rw:expr, $rh:expr) => {
            if mask & (1u32 << $bit) != 0 {
                let seg = SDL_Rect {
                    x: $rx,
                    y: $ry,
                    w: $rw,
                    h: $rh,
                };
                // SAFETY: caller contract.
                unsafe { SDL_RenderFillRect(renderer, &seg) };
            }
        };
    }
    seg!(0, x + t, y, w - 2 * t, t); // top
    seg!(1, x + w - t, y + t, t, h / 2 - t); // upper right
    seg!(2, x + w - t, y + h / 2, t, h / 2 - t); // lower right
    seg!(3, x + t, y + h - t, w - 2 * t, t); // bottom
    seg!(4, x, y + h / 2, t, h / 2 - t); // lower left
    seg!(5, x, y + t, t, h / 2 - t); // upper left
    seg!(6, x + t, y + h / 2 - t / 2, w - 2 * t, t); // middle
}

/// C: `trace_show_phase`.
///
/// # Safety
/// `window`/`renderer` must be null or valid SDL objects.
unsafe fn trace_show_phase(
    window: *mut SDL_Window,
    renderer: *mut SDL_Renderer,
    phase: libc::c_int,
    title: &str,
) {
    if !window.is_null() {
        let title_c = std::ffi::CString::new(title).expect("trace title has no interior NUL");
        // SAFETY: caller contract.
        unsafe { SDL_SetWindowTitle(window, title_c.as_ptr()) };
    }
    println!("[TRACE] {title}");
    let _ = std::io::stdout().flush();

    if renderer.is_null() || window.is_null() {
        return;
    }
    let mut out_w: libc::c_int = 0;
    let mut out_h: libc::c_int = 0;
    // SAFETY: renderer valid per caller contract (null checked above).
    unsafe { SDL_GetRendererOutputSize(renderer, &mut out_w, &mut out_h) };
    // SAFETY: renderer valid per caller contract.
    unsafe {
        SDL_SetRenderDrawColor(renderer, 8, 10, 18, 255);
        SDL_RenderClear(renderer);
    }

    let mut digit_h = out_h * 2 / 3;
    let mut digit_w = digit_h / 2;
    if digit_w > out_w / 2 {
        digit_w = out_w / 2;
        digit_h = digit_w * 2;
    }
    // SAFETY: renderer valid per caller contract.
    unsafe {
        trace_draw_digit(
            renderer,
            phase,
            (out_w - digit_w) / 2,
            (out_h - digit_h) / 2,
            digit_w,
            digit_h,
        )
    };

    // Progress pips along the bottom.
    for i in 0..=8 {
        let pip = SDL_Rect {
            x: out_w / 2 - 9 * 22 + i * 44,
            y: out_h - 42,
            w: 28,
            h: 14,
        };
        // SAFETY: renderer valid per caller contract.
        unsafe {
            if i <= phase {
                SDL_SetRenderDrawColor(renderer, 0, 220, 240, 255);
            } else {
                SDL_SetRenderDrawColor(renderer, 60, 65, 80, 255);
            }
            SDL_RenderFillRect(renderer, &pip);
        }
    }
    // SAFETY: renderer valid per caller contract.
    unsafe { SDL_RenderPresent(renderer) };
}

/// C: `trace_wait`.
fn trace_wait(sec: u32) {
    for _ in 0..sec * 10 {
        // SAFETY: both take no pointers.
        unsafe {
            SDL_PumpEvents();
            SDL_Delay(100);
        }
    }
}

/// C: `run_teardown_trace`.
///
/// # Safety
/// `window`/`renderer`/`texture` must be null or valid SDL objects created
/// by the streamer; `ctx`/`video` must be the live streamer objects.
/// After `start_led_daemon` takes over, `ctx` is owned by the LED daemon
/// thread and must not be touched again (same contract as C). Single-writer
/// render-thread contract for the OSD destroy calls.
#[allow(clippy::too_many_arguments)]
pub unsafe fn run_teardown_trace(
    ctx: &mut Gc573VfioCtx,
    video: &mut Video,
    video_ready: bool,
    window: *mut SDL_Window,
    renderer: *mut SDL_Renderer,
    texture: *mut SDL_Texture,
) {
    println!();
    println!(
        "[TRACE] Starting teardown phase trace. The window stays open and shows a large phase number. Watch the LED and note the number when it turns red."
    );
    let _ = std::io::stdout().flush();

    // Keep the title bar and the phase number visible.
    if !window.is_null() {
        // SAFETY: caller contract.
        unsafe {
            SDL_SetWindowFullscreen(window, 0);
            SDL_RaiseWindow(window);
        }
    }

    trace_dump(ctx, "phase 0: streaming");
    // SAFETY: caller contract.
    unsafe {
        trace_show_phase(
            window,
            renderer,
            0,
            "TRACE 0/8 \u{2014} streaming; LED should show the selected colour",
        )
    };
    trace_wait(6);

    preview_stop();
    if video_ready {
        video.stop(ctx);
    }
    trace_dump(ctx, "phase 1: DMA stopped");
    // SAFETY: caller contract.
    unsafe {
        trace_show_phase(
            window,
            renderer,
            1,
            "TRACE 1/8 \u{2014} DMA stopped; LED probably red",
        )
    };
    trace_wait(6);

    // Candidate fix: keep the VIP pixel source running after the DMA
    // engine has been shut down, then reload the LED profile while the
    // video pipeline is alive again.
    if !ctx.bar0.is_null() {
        // SAFETY: bar0 live per the ctx contract (non-null checked above).
        if let Some(bar0) = unsafe { Bar0::from_raw(ctx.bar0, ctx.bar0_size) } {
            // C ignores the return value.
            let _ = fpga::set_output_enabled(bar0, true);
        }
    }
    trace_dump(ctx, "phase 2: VIP re-enabled");
    // SAFETY: caller contract.
    unsafe {
        trace_show_phase(
            window,
            renderer,
            2,
            "TRACE 2/8 \u{2014} VIP re-enabled; still red?",
        )
    };
    trace_wait(6);

    // SAFETY: caller contract.
    unsafe {
        trace_show_phase(
            window,
            renderer,
            3,
            "TRACE 3/8 \u{2014} re-arming LED 20x/s; colour back?",
        )
    };
    if !ctx.bar0.is_null() {
        // SAFETY: bar0 live per the ctx contract (non-null checked above).
        if let Some(bar0) = unsafe { Bar0::from_raw(ctx.bar0, ctx.bar0_size) } {
            for _ in 0..160 {
                hw::led_refresh(
                    bar0,
                    LED_R.load(Ordering::Relaxed),
                    LED_G.load(Ordering::Relaxed),
                    LED_B.load(Ordering::Relaxed),
                );
                // SAFETY: both take no pointers.
                unsafe {
                    SDL_PumpEvents();
                    SDL_Delay(50);
                }
            }
        }
    }
    trace_dump(ctx, "phase 3: LED re-armed for 8s");

    if video_ready {
        video.unmap(ctx);
    }
    trace_dump(ctx, "phase 4: DMA unmapped");
    // SAFETY: caller contract.
    unsafe {
        trace_show_phase(
            window,
            renderer,
            4,
            "TRACE 4/8 \u{2014} DMA unmapped; watch LED",
        )
    };
    trace_wait(6);

    gc573_vfio_release_irq(ctx);
    trace_dump(ctx, "phase 5: IRQ released");
    // SAFETY: caller contract.
    unsafe {
        trace_show_phase(
            window,
            renderer,
            5,
            "TRACE 5/8 \u{2014} IRQ released; watch LED",
        )
    };
    trace_wait(6);

    trace_dump(ctx, "phase 6: before BAR unmap");
    gc573_vfio_unmap_bar(ctx);
    // SAFETY: caller contract.
    unsafe {
        trace_show_phase(
            window,
            renderer,
            6,
            "TRACE 6/8 \u{2014} BAR unmapped; watch LED",
        )
    };
    trace_wait(6);

    // SAFETY: caller contract; afterwards the daemon thread owns `ctx`
    // (same hand-off as C) and it is not touched again below.
    let _ = unsafe { start_led_daemon(ctx, true) };
    // SAFETY: caller contract.
    unsafe {
        trace_show_phase(
            window,
            renderer,
            7,
            "TRACE 7/8 \u{2014} VFIO handed to daemon; watch LED",
        )
    };
    trace_wait(6);

    if !texture.is_null() {
        // SAFETY: caller contract.
        unsafe { SDL_DestroyTexture(texture) };
    }
    // SAFETY: single-writer render-thread contract (module docs of
    // `super::osd`); no OSD call runs concurrently during teardown.
    unsafe {
        osd_destroy();
        help_destroy();
    }
    if !renderer.is_null() {
        // SAFETY: caller contract.
        unsafe { SDL_DestroyRenderer(renderer) };
    }
    if !window.is_null() {
        // SAFETY: caller contract.
        unsafe { SDL_DestroyWindow(window) };
    }
    // SAFETY: global SDL teardown, mirrors C.
    unsafe { SDL_Quit() };

    println!("[TRACE] phase 8: SDL quit; waiting 4 s for final LED state");
    let _ = std::io::stdout().flush();
    // SAFETY: libc sleep with a plain duration; mirrors C `sleep(4)`
    // (interruptible by signals, unlike std::thread::sleep).
    unsafe { libc::sleep(4) };
    println!("[TRACE] done");
    let _ = std::io::stdout().flush();
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex as StdMutex;

    static TEST_LOCK: StdMutex<()> = StdMutex::new(());

    fn test_guard() -> std::sync::MutexGuard<'static, ()> {
        TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn sig(w: u32, h: u32) -> VideoSignal {
        VideoSignal {
            width: w,
            height: h,
            ..Default::default()
        }
    }

    #[test]
    fn colorspace_names_match_c() {
        let _g = test_guard();
        assert_eq!(colorspace_name(GC573_USER_COLORSPACE_RGB), "RGB");
        assert_eq!(
            colorspace_name(GC573_USER_COLORSPACE_YCBCR422),
            "YCbCr 4:2:2"
        );
        assert_eq!(
            colorspace_name(GC573_USER_COLORSPACE_YCBCR444),
            "YCbCr 4:4:4"
        );
        assert_eq!(
            colorspace_name(GC573_USER_COLORSPACE_YCBCR420),
            "YCbCr 4:2:0"
        );
        assert_eq!(colorspace_name(99), "unknown");
    }

    #[test]
    fn rate_changed_hysteresis() {
        let _g = test_guard();
        // Zero handling.
        assert!(!signal_rate_changed(0, 0, 0, 0));
        assert!(signal_rate_changed(0, 0, 60, 6000));
        assert!(signal_rate_changed(60, 6000, 0, 0));
        // < 2 Hz difference: not changed (kernel hysteresis).
        assert!(!signal_rate_changed(60, 6000, 61, 6100));
        assert!(!signal_rate_changed(61, 6100, 60, 6000));
        // >= 2 Hz: changed.
        assert!(signal_rate_changed(60, 6000, 62, 6200));
        // Same nominal bucket, x100 difference <= 1000: not changed.
        assert!(!signal_rate_changed(60, 6000, 60, 7000));
        assert!(!signal_rate_changed(60, 7000, 60, 6000));
        // x100 difference > 1000 inside the bucket: changed.
        assert!(signal_rate_changed(60, 6000, 60, 7001));
        // Zero x100 on either side: not changed (when hz equal).
        assert!(!signal_rate_changed(60, 0, 60, 6000));
        assert!(!signal_rate_changed(60, 6000, 60, 0));
    }

    #[test]
    #[allow(clippy::field_reassign_with_default)] // mirrors C memset+set style
    fn parameters_equal_and_aspect() {
        let _g = test_guard();
        let mut a = sig(1920, 1080);
        a.frame_rate_hz = 60;
        a.frame_rate_x100 = 6000;
        a.colorspace = GC573_USER_COLORSPACE_RGB;
        let mut b = a.clone();
        assert!(signal_parameters_equal(&a, &b, true));
        b.height = 720;
        assert!(!signal_parameters_equal(&a, &b, true));
        let mut b = a.clone();
        b.frame_rate_hz = 59;
        b.frame_rate_x100 = 5940;
        // 1 Hz < 2 hysteresis and x100 diff 60 <= 1000 -> rate NOT changed.
        assert!(signal_parameters_equal(&a, &b, true));
        b.frame_rate_hz = 63;
        b.frame_rate_x100 = 6300;
        assert!(!signal_parameters_equal(&a, &b, true)); // 3 Hz >= 2 -> changed
        assert!(signal_parameters_equal(&a, &b, false));
        // Aspect special cases.
        assert_eq!(display_aspect_for_signal(&sig(3840, 1080)), 16.0 / 9.0);
        assert_eq!(display_aspect_for_signal(&sig(720, 480)), 4.0 / 3.0);
        assert_eq!(display_aspect_for_signal(&sig(720, 576)), 4.0 / 3.0);
        assert_eq!(display_aspect_for_signal(&sig(640, 240)), 4.0 / 3.0);
        assert_eq!(display_aspect_for_signal(&sig(1280, 720)), 1280.0 / 720.0);
    }

    #[test]
    fn eq_line_parser_matches_sscanf_format() {
        let _g = test_guard();
        // Well-formed line as written by eq_state_save.
        let (key, dfe, rs, taps) =
            parse_eq_line("input dfe=1 rs=0a,0b,0c taps=01,02,03,04,05,06,07,08,09\n").unwrap();
        assert_eq!(key, "input");
        assert!(dfe);
        assert_eq!(rs, [0x0a, 0x0b, 0x0c]);
        assert_eq!(taps[0], [1, 2, 3]);
        assert_eq!(taps[2], [7, 8, 9]);
        // RS values are masked to 7 bits; taps truncate to 8 bits.
        let (_, _, rs, taps) =
            parse_eq_line("capture dfe=0 rs=ff,80,7f taps=1ff,00,ab,00,00,00,00,00,00").unwrap();
        assert_eq!(rs, [0x7f, 0x00, 0x7f]);
        assert_eq!(taps[0][0], 0xff);
        // Corrupt lines are rejected (C: sscanf != 14 → continue).
        assert!(parse_eq_line("").is_none());
        assert!(parse_eq_line("input").is_none());
        assert!(parse_eq_line("input dfe=1 rs=0a,0b taps=01,02").is_none());
        assert!(parse_eq_line("input dfe=x rs=0a,0b,0c taps=01,02,03,04,05,06,07,08,09").is_none());
        assert!(parse_eq_line("input dfe=1 rs=0a,0b,0c taps=01,02,03,04,05,06,07,08").is_none());
        assert!(parse_eq_line("input dfe=1 rs=0a 0b 0c taps=01,02,03,04,05,06,07,08,09").is_none());
        // glibc quirks: %x accepts a 0x prefix and signs.
        let (_, dfe, rs, _) =
            parse_eq_line("input dfe=+1 rs=0x0a,-1,0X0c taps=01,02,03,04,05,06,07,08,09").unwrap();
        assert!(dfe);
        assert_eq!(rs[0], 0x0a);
        assert_eq!(rs[1], 0x7f); // (u32)(-1) & 0x7f
        assert_eq!(rs[2], 0x0c);
        // Key longer than 15 chars: %15s truncates, literal match fails.
        assert!(parse_eq_line(
            "abcdefghijklmnop dfe=1 rs=0a,0b,0c taps=01,02,03,04,05,06,07,08,09"
        )
        .is_none());
    }

    #[test]
    #[allow(clippy::field_reassign_with_default)] // mirrors C memset+set style
    fn watch_update_state_machine() {
        let _g = test_guard();
        let mut watch = SignalWatch::default();
        let mut current = sig(1920, 1080);
        current.frame_rate_hz = 60;
        current.frame_rate_x100 = 6000;
        current.colorspace = GC573_USER_COLORSPACE_RGB;

        // Same signal: no change, watch stays inactive.
        let probe = current.clone();
        assert!(!watch_update(&mut watch, &current, &probe));
        assert!(!watch.active);

        // New geometry: first hit latches the candidate, no change yet.
        let mut probe = sig(1280, 720);
        probe.frame_rate_hz = 60;
        probe.frame_rate_x100 = 6000;
        probe.colorspace = GC573_USER_COLORSPACE_RGB;
        assert!(!watch_update(&mut watch, &current, &probe));
        assert!(watch.active);
        assert_eq!(watch.hits, 1);
        // Second identical probe: SIGNAL_CHANGE_HITS (2) reached.
        assert!(watch_update(&mut watch, &current, &probe));

        // Candidate matches current again: watch resets.
        let mut watch = SignalWatch::default();
        watch.active = true;
        watch.width = 1280;
        watch.height = 720;
        watch.frame_rate_hz = 60;
        watch.frame_rate_x100 = 6000;
        watch.rate_valid = true;
        watch.hits = 1;
        assert!(!watch_update(&mut watch, &current, &current));
        assert!(!watch.active);
    }

    #[test]
    fn compute_output_validation() {
        let _g = test_guard();
        // Invalid geometry.
        assert_eq!(
            compute_output_and_buffers(&sig(0, 1080)),
            Err(-libc::EINVAL)
        );
        assert_eq!(
            compute_output_and_buffers(&sig(1920, 0)),
            Err(-libc::EINVAL)
        );
        assert_eq!(
            compute_output_and_buffers(&sig(1921, 1080)),
            Err(-libc::EINVAL)
        );
        // Valid geometry: native size out, ring depth by frame size.
        // (Budget-dependent buffer count: just check width/height pass
        // through and the count is within 1..=MAX_BUFFERS.)
        if let Ok((w, h, n)) = compute_output_and_buffers(&sig(1280, 720)) {
            assert_eq!((w, h), (1280, 720));
            assert!((1..=MAX_BUFFERS as u32).contains(&n));
        }
        if let Ok((w, h, n)) = compute_output_and_buffers(&sig(3840, 2160)) {
            assert_eq!((w, h), (3840, 2160));
            assert!((1..=MAX_BUFFERS as u32).contains(&n));
        }
    }
}
