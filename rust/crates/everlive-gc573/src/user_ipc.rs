// SPDX-License-Identifier: GPL-2.0-only
//! Unix control socket for the EverLive userspace streamer.
//!
//! Faithful port of `tools/opengc573-userd/src/gc573_user_ipc.c`. The
//! streamer owns the VFIO container and the BAR0 mapping exclusively, so the
//! Control Hub talks to the running engine over a Unix domain socket using
//! newline-delimited JSON-RPC 2.0.
//!
//! Design mirrors C exactly:
//! - The control thread (core `IpcServer` epoll thread) owns the socket and
//!   all JSON handling; it never touches VFIO, SDL or the DMA ring.
//! - The main loop publishes a stats snapshot through a seqlock; readers
//!   retry until they observe an even, stable sequence counter.
//! - Mutations travel to the render loop through a lock-free SPSC ring.
//! - Requests are flat JSON objects scanned with the core `json` helpers;
//!   unknown fields are ignored and the raw "id" token is echoed verbatim.

use std::cell::UnsafeCell;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

use everlive_core::ipc_server::{
    send_error, send_result, DispatchCtx, IpcServer, IpcServerConfig, IPC_SERVER_MAX_CLIENTS,
};
use everlive_core::json::{
    json_escape_into, json_get_bool, json_get_double, json_get_long, json_get_string,
};

pub const GC573_IPC_PROTO_VERSION: u32 = 1;
pub const GC573_IPC_MAX_CLIENTS: usize = 8;
pub const GC573_IPC_MAX_FRAME: usize = 65536;
pub const GC573_IPC_CMD_RING: usize = 32;

const IPC_REPLY_MAX: usize = 3072;

/* Neutral codes on the wire; the streamer maps them onto its own enums. */
pub const GC573_IPC_LED_STATIC: i32 = 0;
pub const GC573_IPC_LED_WAVE: i32 = 1;
pub const GC573_IPC_LED_RAINBOW: i32 = 2;
pub const GC573_IPC_LED_OFF: i32 = 3;

pub const GC573_IPC_OSD_TOP: i32 = 0;
pub const GC573_IPC_OSD_BOTTOM: i32 = 1;

pub const GC573_IPC_OSD_MODE_AUTO: i32 = 0;
pub const GC573_IPC_OSD_MODE_COMPACT: i32 = 1;
pub const GC573_IPC_OSD_MODE_CARD: i32 = 2;

pub const GC573_IPC_ASPECT_AUTO: i32 = 0;
pub const GC573_IPC_ASPECT_16_9: i32 = 1;
pub const GC573_IPC_ASPECT_4_3: i32 = 2;
pub const GC573_IPC_ASPECT_STRETCH: i32 = 3;

pub const GC573_IPC_MODE_HEADLESS: i32 = 0;
pub const GC573_IPC_MODE_GAMING: i32 = 1;

pub const GC573_IPC_CMD_LED_SET: i32 = 0;
pub const GC573_IPC_CMD_LED_MODE: i32 = 1;
pub const GC573_IPC_CMD_AUDIO_GAIN: i32 = 2;
pub const GC573_IPC_CMD_AUDIO_MUTE: i32 = 3;
pub const GC573_IPC_CMD_OSD_ENABLE: i32 = 4;
pub const GC573_IPC_CMD_OSD_POSITION: i32 = 5;
pub const GC573_IPC_CMD_ASPECT: i32 = 6;
pub const GC573_IPC_CMD_MODE: i32 = 7;
pub const GC573_IPC_CMD_V4L2: i32 = 8;
pub const GC573_IPC_CMD_HDR: i32 = 9;
pub const GC573_IPC_CMD_SCALE: i32 = 10;
pub const GC573_IPC_CMD_FRAMEGEN: i32 = 11;
pub const GC573_IPC_CMD_AUDIO_CHANNELS: i32 = 12;
pub const GC573_IPC_CMD_TOAST: i32 = 13;
pub const GC573_IPC_CMD_EDID: i32 = 14;
pub const GC573_IPC_CMD_HOTPLUG: i32 = 15;
pub const GC573_IPC_CMD_HDR_EV: i32 = 16;
pub const GC573_IPC_CMD_OSD_MODE: i32 = 17;
pub const GC573_IPC_CMD_RECORD_STATE: i32 = 18;
pub const GC573_IPC_CMD_QUICKNAV_TOGGLE: i32 = 19;
pub const GC573_IPC_CMD_OSD_CARDS: i32 = 20;

/* Frame generation mode values on the wire (sync with everlive_fg_mode). */
pub const GC573_IPC_FG_OFF: i32 = 0;
pub const GC573_IPC_FG_60_TO_120: i32 = 1;
pub const GC573_IPC_FG_30_TO_60: i32 = 2;

/// One queued mutation. Deliberately POD: it travels from the control thread
/// to the render loop through a lock-free single-producer/single-consumer
/// ring.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct IpcCmd {
    pub kind: i32,
    pub a: i32,
    pub b: i32,
    pub c: i32,
    pub d: i32,
    pub f: f32,
    /// Optional device path for GC573_IPC_CMD_V4L2 (empty = streamer default).
    pub path: [u8; 64],
    /// Playback layout for GC573_IPC_CMD_AUDIO_CHANNELS.
    pub mode: [u8; 16],
}

impl Default for IpcCmd {
    /// C: `struct gc573_ipc_cmd cmd = { .kind = X }` zero-initialises the rest.
    fn default() -> Self {
        IpcCmd {
            kind: 0,
            a: 0,
            b: 0,
            c: 0,
            d: 0,
            f: 0.0,
            path: [0; 64],
            mode: [0; 16],
        }
    }
}

/// Snapshot of everything the Control Hub may display. Copied as a whole
/// under the seqlock, so every field belongs to the same instant.
#[derive(Clone, Copy)]
pub struct Stats {
    pub timestamp_ms: u64,
    pub headless: bool,
    pub streaming: bool,
    pub signal_locked: bool,
    pub width: u32,
    pub height: u32,
    pub interlaced: bool,
    pub rate_x100: u32,
    pub pixel_clock_khz: u32,
    pub output_width: u32,
    pub output_height: u32,
    pub fps: f64,
    pub frames: u64,
    pub preview_dropped: u64,
    pub frame_age_us: u64,
    pub ring_buffers: u32,
    pub ring_channels: u32,
    pub audio_state: [u8; 16],
    pub audio_label: [u8; 48],
    pub audio_rate: u32,
    pub audio_channels: u32,
    pub audio_out_channels: u32,
    pub audio_layout: [u8; 12],
    pub audio_bits: u32,
    pub audio_gain: f32,
    pub audio_muted: bool,
    pub v4l2_path: [u8; 64],
    pub v4l2_configured: bool,
    pub v4l2_width: u32,
    pub v4l2_height: u32,
    pub v4l2_frames: u64,
    pub v4l2_dropped: u64,
    pub osd_enabled: bool,
    pub osd_position: [u8; 16],
    pub aspect: [u8; 12],
    pub scale: [u8; 12],
    pub vsync: bool,
    pub fullscreen: bool,
    pub led_r: u8,
    pub led_g: u8,
    pub led_b: u8,
    pub framegen_mode: [u8; 12],
    pub framegen_multiplier: i32,
    pub framegen_present_fps: f64,
    pub framegen_output_fps: f64,
    pub framegen_unique_fps: f64,
    pub framegen_raw_fps: f64,
    pub framegen_flow_scale: f32,
    pub framegen_perf_mode: bool,
    pub framegen_low_latency: bool,
    pub framegen_layer_found: bool,
    pub framegen_dll_found: bool,
    pub framegen_vulkan_active: bool,
    pub framegen_native_backend: bool,
    pub framegen_dedup_active: bool,
    pub framegen_dll_path: [u8; 160],
}

impl Default for Stats {
    /// C: `struct gc573_stats st = { 0 }`.
    fn default() -> Self {
        Stats {
            timestamp_ms: 0,
            headless: false,
            streaming: false,
            signal_locked: false,
            width: 0,
            height: 0,
            interlaced: false,
            rate_x100: 0,
            pixel_clock_khz: 0,
            output_width: 0,
            output_height: 0,
            fps: 0.0,
            frames: 0,
            preview_dropped: 0,
            frame_age_us: 0,
            ring_buffers: 0,
            ring_channels: 0,
            audio_state: [0; 16],
            audio_label: [0; 48],
            audio_rate: 0,
            audio_channels: 0,
            audio_out_channels: 0,
            audio_layout: [0; 12],
            audio_bits: 0,
            audio_gain: 0.0,
            audio_muted: false,
            v4l2_path: [0; 64],
            v4l2_configured: false,
            v4l2_width: 0,
            v4l2_height: 0,
            v4l2_frames: 0,
            v4l2_dropped: 0,
            osd_enabled: false,
            osd_position: [0; 16],
            aspect: [0; 12],
            scale: [0; 12],
            vsync: false,
            fullscreen: false,
            led_r: 0,
            led_g: 0,
            led_b: 0,
            framegen_mode: [0; 12],
            framegen_multiplier: 0,
            framegen_present_fps: 0.0,
            framegen_output_fps: 0.0,
            framegen_unique_fps: 0.0,
            framegen_raw_fps: 0.0,
            framegen_flow_scale: 0.0,
            framegen_perf_mode: false,
            framegen_low_latency: false,
            framegen_layer_found: false,
            framegen_dll_found: false,
            framegen_vulkan_active: false,
            framegen_native_backend: false,
            framegen_dedup_active: false,
            framegen_dll_path: [0; 160],
        }
    }
}

/* ------------------------------------------------------------------ */
/* Seqlock snapshot (published by the main loop, read by control)      */
/* ------------------------------------------------------------------ */

struct Snapshot {
    seq: AtomicU32,
    data: UnsafeCell<Stats>,
}

// SAFETY: seqlock discipline identical to the C original — a single writer
// (ipc_publish_stats, called from the render loop only) stores seq+1 (odd),
// writes `data`, then stores seq+2 (even); readers retry while the sequence
// is odd or changed between the two loads. The Release stores / Acquire
// loads mirror the C __atomic builtins one-to-one.
unsafe impl Sync for Snapshot {}

static SNAPSHOT: Snapshot = Snapshot {
    seq: AtomicU32::new(0),
    data: UnsafeCell::new(Stats {
        timestamp_ms: 0,
        headless: false,
        streaming: false,
        signal_locked: false,
        width: 0,
        height: 0,
        interlaced: false,
        rate_x100: 0,
        pixel_clock_khz: 0,
        output_width: 0,
        output_height: 0,
        fps: 0.0,
        frames: 0,
        preview_dropped: 0,
        frame_age_us: 0,
        ring_buffers: 0,
        ring_channels: 0,
        audio_state: [0; 16],
        audio_label: [0; 48],
        audio_rate: 0,
        audio_channels: 0,
        audio_out_channels: 0,
        audio_layout: [0; 12],
        audio_bits: 0,
        audio_gain: 0.0,
        audio_muted: false,
        v4l2_path: [0; 64],
        v4l2_configured: false,
        v4l2_width: 0,
        v4l2_height: 0,
        v4l2_frames: 0,
        v4l2_dropped: 0,
        osd_enabled: false,
        osd_position: [0; 16],
        aspect: [0; 12],
        scale: [0; 12],
        vsync: false,
        fullscreen: false,
        led_r: 0,
        led_g: 0,
        led_b: 0,
        framegen_mode: [0; 12],
        framegen_multiplier: 0,
        framegen_present_fps: 0.0,
        framegen_output_fps: 0.0,
        framegen_unique_fps: 0.0,
        framegen_raw_fps: 0.0,
        framegen_flow_scale: 0.0,
        framegen_perf_mode: false,
        framegen_low_latency: false,
        framegen_layer_found: false,
        framegen_dll_found: false,
        framegen_vulkan_active: false,
        framegen_native_backend: false,
        framegen_dedup_active: false,
        framegen_dll_path: [0; 160],
    }),
};

/// Publish a new snapshot from the main loop. Lock-free (seqlock); call it
/// from one thread only — the render/DMA loop.
pub fn ipc_publish_stats(stats: &Stats) {
    let seq = SNAPSHOT.seq.load(Ordering::Relaxed);
    SNAPSHOT.seq.store(seq.wrapping_add(1), Ordering::Release);
    // SAFETY: single writer (see the Sync impl); readers only copy while the
    // sequence is even and stable.
    unsafe { *SNAPSHOT.data.get() = *stats };
    SNAPSHOT.seq.store(seq.wrapping_add(2), Ordering::Release);
}

fn snapshot_read(out: &mut Stats) {
    loop {
        let s1 = SNAPSHOT.seq.load(Ordering::Acquire);
        if s1 & 1 != 0 {
            continue; // writer active, retry
        }
        // SAFETY: seq is even; the writer cannot be mid-update. The second
        // load below re-validates before the caller uses the copy.
        unsafe { *out = *SNAPSHOT.data.get() };
        let s2 = SNAPSHOT.seq.load(Ordering::Acquire);
        if s1 == s2 {
            return;
        }
    }
}

/* ------------------------------------------------------------------ */
/* SPSC command ring (control thread -> render loop)                   */
/* ------------------------------------------------------------------ */

struct CmdQueue {
    ring: UnsafeCell<[IpcCmd; GC573_IPC_CMD_RING]>,
    head: AtomicU32,
    tail: AtomicU32,
}

// SAFETY: SPSC discipline identical to the C original — exactly one producer
// (the IPC control thread, via cmd_push) and one consumer (the render loop,
// via ipc_poll_cmd). `head` is only written by the producer and `tail` only
// by the consumer; the Release store of head / Acquire load of tail (and
// vice versa) publishes the slot contents, mirroring the C __atomic builtins.
unsafe impl Sync for CmdQueue {}

static CMDQ: CmdQueue = CmdQueue {
    ring: UnsafeCell::new(
        [IpcCmd {
            kind: 0,
            a: 0,
            b: 0,
            c: 0,
            d: 0,
            f: 0.0,
            path: [0; 64],
            mode: [0; 16],
        }; GC573_IPC_CMD_RING],
    ),
    head: AtomicU32::new(0),
    tail: AtomicU32::new(0),
};

fn cmd_push(cmd: &IpcCmd) -> bool {
    let head = CMDQ.head.load(Ordering::Relaxed);
    let next = (head + 1) % GC573_IPC_CMD_RING as u32;
    if next == CMDQ.tail.load(Ordering::Acquire) {
        return false; // ring full: the render loop is behind
    }
    // SAFETY: single producer; the slot is not in use because `next` differs
    // from the consumer's tail (Acquire load above).
    unsafe { (*CMDQ.ring.get())[head as usize] = *cmd };
    CMDQ.head.store(next, Ordering::Release);
    true
}

/// Dequeue one pending mutation. Called by the render loop. Lock-free.
/// Returns true when a command was dequeued.
pub fn ipc_poll_cmd(out: &mut IpcCmd) -> bool {
    let tail = CMDQ.tail.load(Ordering::Relaxed);
    if tail == CMDQ.head.load(Ordering::Acquire) {
        return false;
    }
    // SAFETY: single consumer; the slot was published by the producer's
    // Release store of head (Acquire load above).
    unsafe { *out = (*CMDQ.ring.get())[tail as usize] };
    CMDQ.tail
        .store((tail + 1) % GC573_IPC_CMD_RING as u32, Ordering::Release);
    true
}

/* ------------------------------------------------------------------ */
/* Server state                                                        */
/* ------------------------------------------------------------------ */

struct IpcState {
    server: IpcServer,
}

static STATE: Mutex<Option<IpcState>> = Mutex::new(None);

/// Run `f` with the IPC state, lazily constructing it on first use (the
/// workspace MSRV is 1.75, so `LazyLock` is not available).
fn with_state<R>(f: impl FnOnce(&mut IpcState) -> R) -> R {
    let mut g = STATE.lock().unwrap_or_else(|e| e.into_inner());
    if g.is_none() {
        *g = Some(IpcState {
            server: IpcServer::new(),
        });
    }
    f(g.as_mut().expect("state initialised"))
}

/// Client active flags, shared so `ipc_has_clients()` never needs the STATE
/// lock (which `ipc_stop` holds while joining the control thread — locking
/// STATE from the dispatch callback would deadlock).
static CLIENTS_ACTIVE: Mutex<Option<Arc<[AtomicBool; IPC_SERVER_MAX_CLIENTS]>>> = Mutex::new(None);

struct OsdCards {
    spec: [u8; 1024],
    active: i32,
}

static OSD_CARDS: Mutex<OsdCards> = Mutex::new(OsdCards {
    spec: [0; 1024],
    active: -1,
});

/* ------------------------------------------------------------------ */
/* Small helpers                                                       */
/* ------------------------------------------------------------------ */

fn now_ms() -> u64 {
    // SAFETY: ts is a valid writable timespec; clock_gettime cannot fail for
    // CLOCK_MONOTONIC on Linux.
    unsafe {
        let mut ts: libc::timespec = std::mem::zeroed();
        libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut ts);
        ts.tv_sec as u64 * 1000 + (ts.tv_nsec as u64) / 1_000_000
    }
}

/// C-string view of a NUL-terminated buffer.
fn buf_str(buf: &[u8]) -> &str {
    let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
    std::str::from_utf8(&buf[..end]).unwrap_or("")
}

/// snprintf("%s", src) into a fixed buffer: truncate to `buf.len() - 1`.
fn copy_trunc(buf: &mut [u8], src: &str) {
    let n = src.len().min(buf.len() - 1);
    buf[..n].copy_from_slice(&src.as_bytes()[..n]);
    buf[n] = 0;
}

fn get_string<'a>(line: &str, key: &str, buf: &'a mut [u8]) -> Option<&'a str> {
    json_get_string(line, key, buf).map(|_| buf_str(buf))
}

/// Format like glibc `printf("%.*f")`: correctly-rounded finite values (Rust's
/// `{:.prec$}` matches glibc), plus glibc's "nan"/"-nan"/"inf"/"-inf"
/// spellings for non-finite values (Rust prints "NaN").
fn push_f(buf: &mut String, value: f64, precision: usize) {
    if value.is_nan() {
        buf.push_str(if value.is_sign_negative() {
            "-nan"
        } else {
            "nan"
        });
    } else if value.is_infinite() {
        buf.push_str(if value.is_sign_negative() {
            "-inf"
        } else {
            "inf"
        });
    } else {
        buf.push_str(&format!("{:.*}", precision, value));
    }
}

fn bool_str(v: bool) -> &'static str {
    if v {
        "true"
    } else {
        "false"
    }
}

/* ------------------------------------------------------------------ */
/* Request handling                                                    */
/* ------------------------------------------------------------------ */

fn ipc_send_status(fd: i32, id: Option<&str>, ctx: &DispatchCtx) {
    let mut st = Stats::default();
    snapshot_read(&mut st);
    let age_ms = if st.timestamp_ms != 0 {
        now_ms().wrapping_sub(st.timestamp_ms)
    } else {
        0
    };

    let mut path_esc = [0u8; 96];
    let mut label_esc = [0u8; 64];
    let mut pos_esc = [0u8; 24];
    let mut aspect_esc = [0u8; 24];
    let mut dll_esc = [0u8; 192];
    let mut scale_esc = [0u8; 24];
    let mut layout_esc = [0u8; 16];
    json_escape_into(&mut path_esc, buf_str(&st.v4l2_path));
    json_escape_into(&mut label_esc, buf_str(&st.audio_label));
    json_escape_into(&mut pos_esc, buf_str(&st.osd_position));
    json_escape_into(&mut aspect_esc, buf_str(&st.aspect));
    json_escape_into(&mut dll_esc, buf_str(&st.framegen_dll_path));
    json_escape_into(&mut scale_esc, buf_str(&st.scale));
    json_escape_into(&mut layout_esc, buf_str(&st.audio_layout));

    // NOTE: audio_state and framegen_mode are inserted raw (unescaped),
    // exactly like the C snprintf — they only ever hold fixed safe tokens.
    let mut r = String::with_capacity(IPC_REPLY_MAX);
    r.push_str("{\"proto\":");
    r.push_str(&GC573_IPC_PROTO_VERSION.to_string());
    r.push_str(",\"version\":\"");
    r.push_str(ctx.version);
    r.push_str("\",\"pid\":");
    // SAFETY: getpid takes no arguments.
    r.push_str(&unsafe { libc::getpid() }.to_string());
    r.push_str(",\"headless\":");
    r.push_str(bool_str(st.headless));
    r.push_str(",\"streaming\":");
    r.push_str(bool_str(st.streaming));
    r.push_str(",\"signal\":{\"locked\":");
    r.push_str(bool_str(st.signal_locked));
    r.push_str(",\"width\":");
    r.push_str(&st.width.to_string());
    r.push_str(",\"height\":");
    r.push_str(&st.height.to_string());
    r.push_str(",\"interlaced\":");
    r.push_str(bool_str(st.interlaced));
    r.push_str(",\"rate_hz\":");
    push_f(&mut r, st.rate_x100 as f64 / 100.0, 2);
    r.push_str(",\"pixel_clock_khz\":");
    r.push_str(&st.pixel_clock_khz.to_string());
    r.push_str("},\"video\":{\"fps\":");
    push_f(&mut r, st.fps, 2);
    r.push_str(",\"frames\":");
    r.push_str(&st.frames.to_string());
    r.push_str(",\"dropped\":");
    r.push_str(&st.preview_dropped.to_string());
    r.push_str(",\"latency_ms\":");
    push_f(&mut r, st.frame_age_us as f64 / 1000.0, 2);
    r.push_str(",\"ring_buffers\":");
    r.push_str(&st.ring_buffers.to_string());
    r.push_str(",\"ring_channels\":");
    r.push_str(&st.ring_channels.to_string());
    r.push_str(",\"output_width\":");
    r.push_str(&st.output_width.to_string());
    r.push_str(",\"output_height\":");
    r.push_str(&st.output_height.to_string());
    r.push_str("},\"audio\":{\"state\":\"");
    r.push_str(buf_str(&st.audio_state));
    r.push_str("\",\"label\":\"");
    r.push_str(buf_str(&label_esc));
    r.push_str("\",\"rate_hz\":");
    r.push_str(&st.audio_rate.to_string());
    r.push_str(",\"channels\":");
    r.push_str(&st.audio_channels.to_string());
    r.push_str(",\"out_channels\":");
    r.push_str(&st.audio_out_channels.to_string());
    r.push_str(",\"layout\":\"");
    r.push_str(buf_str(&layout_esc));
    r.push_str("\",\"bits\":");
    r.push_str(&st.audio_bits.to_string());
    r.push_str(",\"gain\":");
    push_f(&mut r, st.audio_gain as f64, 3);
    r.push_str(",\"muted\":");
    r.push_str(bool_str(st.audio_muted));
    r.push_str("},\"v4l2\":{\"path\":\"");
    r.push_str(buf_str(&path_esc));
    r.push_str("\",\"configured\":");
    r.push_str(bool_str(st.v4l2_configured));
    r.push_str(",\"width\":");
    r.push_str(&st.v4l2_width.to_string());
    r.push_str(",\"height\":");
    r.push_str(&st.v4l2_height.to_string());
    r.push_str(",\"frames\":");
    r.push_str(&st.v4l2_frames.to_string());
    r.push_str(",\"dropped\":");
    r.push_str(&st.v4l2_dropped.to_string());
    r.push_str("},\"osd\":{\"enabled\":");
    r.push_str(bool_str(st.osd_enabled));
    r.push_str(",\"position\":\"");
    r.push_str(buf_str(&pos_esc));
    r.push_str("\"},\"aspect\":\"");
    r.push_str(buf_str(&aspect_esc));
    r.push_str("\",\"scale\":\"");
    r.push_str(buf_str(&scale_esc));
    r.push_str("\",\"vsync\":");
    r.push_str(bool_str(st.vsync));
    r.push_str(",\"fullscreen\":");
    r.push_str(bool_str(st.fullscreen));
    r.push_str(",\"framegen\":{\"mode\":\"");
    r.push_str(buf_str(&st.framegen_mode));
    r.push_str("\",\"multiplier\":");
    r.push_str(
        &(if st.framegen_multiplier > 1 {
            st.framegen_multiplier
        } else {
            2
        })
        .to_string(),
    );
    r.push_str(",\"present_fps\":");
    push_f(&mut r, st.framegen_present_fps, 2);
    r.push_str(",\"output_fps\":");
    push_f(&mut r, st.framegen_output_fps, 2);
    r.push_str(",\"unique_fps\":");
    push_f(&mut r, st.framegen_unique_fps, 2);
    r.push_str(",\"raw_fps\":");
    push_f(&mut r, st.framegen_raw_fps, 2);
    r.push_str(",\"flow_scale\":");
    push_f(&mut r, st.framegen_flow_scale as f64, 2);
    r.push_str(",\"perf_mode\":");
    r.push_str(bool_str(st.framegen_perf_mode));
    r.push_str(",\"low_latency\":");
    r.push_str(bool_str(st.framegen_low_latency));
    r.push_str(",\"layer_found\":");
    r.push_str(bool_str(st.framegen_layer_found));
    r.push_str(",\"dll_found\":");
    r.push_str(bool_str(st.framegen_dll_found));
    r.push_str(",\"dll_path\":\"");
    r.push_str(buf_str(&dll_esc));
    r.push_str("\",\"vulkan_active\":");
    r.push_str(bool_str(st.framegen_vulkan_active));
    r.push_str(",\"backend\":\"");
    r.push_str(if st.framegen_native_backend {
        "native"
    } else {
        "lsfg"
    });
    r.push_str("\",\"deduplicator_active\":");
    r.push_str(bool_str(st.framegen_dedup_active));
    r.push_str("},\"led\":{\"r\":");
    r.push_str(&(st.led_r as u32).to_string());
    r.push_str(",\"g\":");
    r.push_str(&(st.led_g as u32).to_string());
    r.push_str(",\"b\":");
    r.push_str(&(st.led_b as u32).to_string());
    r.push_str("},\"clients\":");
    r.push_str(&(ipc_has_clients() as u32).to_string());
    r.push_str(",\"age_ms\":");
    r.push_str(&age_ms.to_string());
    r.push('}');

    // C: snprintf into result[IPC_REPLY_MAX]; n > 0 && n < sizeof(result).
    if !r.is_empty() && r.len() < IPC_REPLY_MAX {
        send_result(fd, id, &r);
    } else {
        send_error(fd, id, -32603, "status serialization failed");
    }
}

fn ipc_send_hello(fd: i32, id: Option<&str>, ctx: &DispatchCtx) {
    let mut path_esc = [0u8; 128];
    json_escape_into(&mut path_esc, ctx.path);

    let r = format!(
        "{{\"proto\":{},\"app\":\"everlive\",\"version\":\"{}\",\"pid\":{},\"socket\":\"{}\",\"methods\":[\"hello\",\"ping\",\"status.get\",\"led.set\",\"led.mode.set\",\"audio.volume.set\",\"audio.mute.set\",\"audio.channels.set\",\"osd.set\",\"osd.position.set\",\"osd.mode.set\",\"osd.cards.set\",\"osd.quicknav.toggle\",\"record.state\",\"aspect.set\",\"mode.set\",\"v4l2.set\",\"hdr.set\",\"hdr.passthrough\",\"hdr.exposure\",\"scale.set\",\"framegen.set\",\"toast.show\",\"edid.set\",\"hotplug\"]}}",
        GC573_IPC_PROTO_VERSION,
        ctx.version,
        // SAFETY: getpid takes no arguments.
        unsafe { libc::getpid() },
        buf_str(&path_esc)
    );
    // C: snprintf into result[768].
    if !r.is_empty() && r.len() < 768 {
        send_result(fd, id, &r);
    } else {
        send_error(fd, id, -32603, "hello serialization failed");
    }
}

/* ------------------------------------------------------------------ */
/* Mutating methods (queued for the render loop)                       */
/* ------------------------------------------------------------------ */

fn parse_led_mode(name: &str) -> i32 {
    if name.eq_ignore_ascii_case("static") || name.eq_ignore_ascii_case("solid") {
        return GC573_IPC_LED_STATIC;
    }
    if name.eq_ignore_ascii_case("wave") {
        return GC573_IPC_LED_WAVE;
    }
    if name.eq_ignore_ascii_case("rainbow") || name.eq_ignore_ascii_case("cycle") {
        return GC573_IPC_LED_RAINBOW;
    }
    if name.eq_ignore_ascii_case("off") || name.eq_ignore_ascii_case("dark") {
        return GC573_IPC_LED_OFF;
    }
    -1
}

fn parse_osd_position(name: &str) -> i32 {
    if name.eq_ignore_ascii_case("top")
        || name.eq_ignore_ascii_case("tr")
        || name.eq_ignore_ascii_case("tl")
        || name.eq_ignore_ascii_case("top-right")
        || name.eq_ignore_ascii_case("top-left")
    {
        return GC573_IPC_OSD_TOP;
    }
    if name.eq_ignore_ascii_case("bottom")
        || name.eq_ignore_ascii_case("br")
        || name.eq_ignore_ascii_case("bl")
        || name.eq_ignore_ascii_case("bottom-right")
        || name.eq_ignore_ascii_case("bottom-left")
    {
        return GC573_IPC_OSD_BOTTOM;
    }
    -1
}

fn parse_osd_mode(name: &str) -> i32 {
    if name.eq_ignore_ascii_case("auto") {
        return GC573_IPC_OSD_MODE_AUTO;
    }
    if name.eq_ignore_ascii_case("compact") {
        return GC573_IPC_OSD_MODE_COMPACT;
    }
    if name.eq_ignore_ascii_case("card") || name.eq_ignore_ascii_case("full") {
        return GC573_IPC_OSD_MODE_CARD;
    }
    -1
}

fn parse_aspect_mode(name: &str) -> i32 {
    if name.eq_ignore_ascii_case("auto") {
        return GC573_IPC_ASPECT_AUTO;
    }
    if name.eq_ignore_ascii_case("16:9") || name.eq_ignore_ascii_case("16/9") {
        return GC573_IPC_ASPECT_16_9;
    }
    if name.eq_ignore_ascii_case("4:3") || name.eq_ignore_ascii_case("4/3") {
        return GC573_IPC_ASPECT_4_3;
    }
    if name.eq_ignore_ascii_case("stretch") || name.eq_ignore_ascii_case("fill") {
        return GC573_IPC_ASPECT_STRETCH;
    }
    -1
}

/// Canonical playback layout names. The wire protocol only accepts these four
/// spellings (case-insensitive); aliases stay a streamer-side convenience.
fn parse_audio_layout(name: &str) -> Option<&'static str> {
    if name.eq_ignore_ascii_case("auto") {
        return Some("auto");
    }
    if name.eq_ignore_ascii_case("stereo") {
        return Some("stereo");
    }
    if name.eq_ignore_ascii_case("5.1") {
        return Some("5.1");
    }
    if name.eq_ignore_ascii_case("7.1") {
        return Some("7.1");
    }
    None
}

fn push_and_reply(fd: i32, id: Option<&str>, cmd: &IpcCmd) {
    if !cmd_push(cmd) {
        send_error(fd, id, -32001, "command queue full, retry");
        return;
    }
    send_result(fd, id, "{\"ok\":true}");
}

fn handle_led_set(fd: i32, id: Option<&str>, line: &str) {
    let mut cmd = IpcCmd {
        kind: GC573_IPC_CMD_LED_SET,
        ..Default::default()
    };
    let (r, g, b) = match (
        json_get_long(line, "r"),
        json_get_long(line, "g"),
        json_get_long(line, "b"),
    ) {
        (Some(r), Some(g), Some(b)) => (r, g, b),
        _ => {
            send_error(fd, id, -32602, "invalid params: r, g, b required");
            return;
        }
    };
    cmd.a = r.clamp(0, 255) as i32;
    cmd.b = g.clamp(0, 255) as i32;
    cmd.c = b.clamp(0, 255) as i32;
    push_and_reply(fd, id, &cmd);
}

fn handle_led_mode(fd: i32, id: Option<&str>, line: &str) {
    let mut cmd = IpcCmd {
        kind: GC573_IPC_CMD_LED_MODE,
        ..Default::default()
    };
    let mut mode = [0u8; 24];
    let name = match get_string(line, "mode", &mut mode) {
        Some(m) => m.to_string(),
        None => {
            send_error(fd, id, -32602, "invalid params: mode required");
            return;
        }
    };
    let code = parse_led_mode(&name);
    if code < 0 {
        send_error(fd, id, -32602, "unknown mode: static|wave|rainbow|off");
        return;
    }
    cmd.a = code;
    push_and_reply(fd, id, &cmd);
}

fn handle_audio_gain(fd: i32, id: Option<&str>, line: &str) {
    let mut cmd = IpcCmd {
        kind: GC573_IPC_CMD_AUDIO_GAIN,
        ..Default::default()
    };
    let gain = match json_get_double(line, "gain") {
        Some(g) => g,
        None => {
            send_error(fd, id, -32602, "invalid params: gain required");
            return;
        }
    };
    // C uses two separate ifs; f64::clamp is bit-identical here (NaN and
    // -0.0 pass through both forms unchanged).
    let gain = gain.clamp(0.0, 1.5);
    cmd.f = gain as f32;
    push_and_reply(fd, id, &cmd);
}

fn handle_audio_mute(fd: i32, id: Option<&str>, line: &str) {
    let mut cmd = IpcCmd {
        kind: GC573_IPC_CMD_AUDIO_MUTE,
        ..Default::default()
    };
    match json_get_bool(line, "muted") {
        Some(m) => cmd.a = m as i32,
        None => {
            send_error(fd, id, -32602, "invalid params: muted required");
            return;
        }
    }
    push_and_reply(fd, id, &cmd);
}

fn handle_audio_channels(fd: i32, id: Option<&str>, line: &str) {
    let mut cmd = IpcCmd {
        kind: GC573_IPC_CMD_AUDIO_CHANNELS,
        ..Default::default()
    };
    let mut mode = [0u8; 16];
    let name = match get_string(line, "mode", &mut mode) {
        Some(m) => m.to_string(),
        None => {
            send_error(fd, id, -32602, "invalid params: mode required");
            return;
        }
    };
    let canonical = match parse_audio_layout(&name) {
        Some(c) => c,
        None => {
            send_error(fd, id, -32602, "unknown mode: auto|stereo|5.1|7.1");
            return;
        }
    };
    copy_trunc(&mut cmd.mode, canonical);
    push_and_reply(fd, id, &cmd);
}

fn handle_osd_enable(fd: i32, id: Option<&str>, line: &str) {
    let mut cmd = IpcCmd {
        kind: GC573_IPC_CMD_OSD_ENABLE,
        ..Default::default()
    };
    match json_get_bool(line, "enabled") {
        Some(e) => cmd.a = e as i32,
        None => {
            send_error(fd, id, -32602, "invalid params: enabled required");
            return;
        }
    }
    push_and_reply(fd, id, &cmd);
}

fn handle_osd_position(fd: i32, id: Option<&str>, line: &str) {
    let mut cmd = IpcCmd {
        kind: GC573_IPC_CMD_OSD_POSITION,
        ..Default::default()
    };
    let mut pos = [0u8; 24];
    let name = match get_string(line, "pos", &mut pos) {
        Some(p) => p.to_string(),
        None => {
            send_error(fd, id, -32602, "invalid params: pos required");
            return;
        }
    };
    let code = parse_osd_position(&name);
    if code < 0 {
        send_error(fd, id, -32602, "unknown pos: top|bottom");
        return;
    }
    cmd.a = code;
    push_and_reply(fd, id, &cmd);
}

fn handle_osd_mode(fd: i32, id: Option<&str>, line: &str) {
    let mut cmd = IpcCmd {
        kind: GC573_IPC_CMD_OSD_MODE,
        ..Default::default()
    };
    let mut mode = [0u8; 16];
    let name = match get_string(line, "mode", &mut mode) {
        Some(m) => m.to_string(),
        None => {
            send_error(fd, id, -32602, "invalid params: mode required");
            return;
        }
    };
    let code = parse_osd_mode(&name);
    if code < 0 {
        send_error(fd, id, -32602, "unknown mode: auto|compact|card");
        return;
    }
    cmd.a = code;
    push_and_reply(fd, id, &cmd);
}

fn handle_record_state(fd: i32, id: Option<&str>, line: &str) {
    let mut cmd = IpcCmd {
        kind: GC573_IPC_CMD_RECORD_STATE,
        ..Default::default()
    };
    match json_get_bool(line, "active") {
        Some(a) => cmd.a = a as i32,
        None => {
            send_error(fd, id, -32602, "invalid params: active required");
            return;
        }
    }
    push_and_reply(fd, id, &cmd);
}

fn handle_aspect(fd: i32, id: Option<&str>, line: &str) {
    let mut cmd = IpcCmd {
        kind: GC573_IPC_CMD_ASPECT,
        ..Default::default()
    };
    let mut mode = [0u8; 24];
    let name = match get_string(line, "mode", &mut mode) {
        Some(m) => m.to_string(),
        None => {
            send_error(fd, id, -32602, "invalid params: mode required");
            return;
        }
    };
    let code = parse_aspect_mode(&name);
    if code < 0 {
        send_error(fd, id, -32602, "unknown mode: auto|16:9|4:3|stretch");
        return;
    }
    cmd.a = code;
    push_and_reply(fd, id, &cmd);
}

fn handle_scale(fd: i32, id: Option<&str>, line: &str) {
    let mut cmd = IpcCmd {
        kind: GC573_IPC_CMD_SCALE,
        ..Default::default()
    };
    let mut mode = [0u8; 16];
    let name = match get_string(line, "mode", &mut mode) {
        Some(m) => m.to_string(),
        None => {
            send_error(fd, id, -32602, "invalid params: mode required");
            return;
        }
    };
    if name.eq_ignore_ascii_case("integer") || name.eq_ignore_ascii_case("nearest") {
        cmd.a = 1;
    } else if name.eq_ignore_ascii_case("fit") || name.eq_ignore_ascii_case("aspect") {
        cmd.a = 0;
    } else {
        send_error(fd, id, -32602, "unknown mode: fit|integer");
        return;
    }
    push_and_reply(fd, id, &cmd);
}

fn handle_hdr(fd: i32, id: Option<&str>, line: &str) {
    let mut cmd = IpcCmd {
        kind: GC573_IPC_CMD_HDR,
        f: -999.0, // -999 means leave current exposure unchanged
        ..Default::default()
    };
    let mut mode = [0u8; 16];
    let name = match get_string(line, "mode", &mut mode) {
        Some(m) => m.to_string(),
        None => {
            send_error(fd, id, -32602, "invalid params: mode required");
            return;
        }
    };
    if name.eq_ignore_ascii_case("auto") || name.eq_ignore_ascii_case("on") {
        cmd.a = 1;
    } else if name.eq_ignore_ascii_case("passthrough") {
        cmd.a = 1;
        cmd.b = 1;
    } else if name.eq_ignore_ascii_case("off") || name.eq_ignore_ascii_case("bypass") {
        cmd.a = 0;
    } else {
        send_error(fd, id, -32602, "unknown mode: auto|off|passthrough");
        return;
    }
    if let Some(p) = json_get_bool(line, "passthrough") {
        cmd.b = p as i32;
    }
    if let Some(e) = json_get_double(line, "exposure") {
        // Bit-identical to C's two ifs (NaN/-0.0 pass through both).
        cmd.f = e.clamp(-2.0, 2.0) as f32;
    }
    push_and_reply(fd, id, &cmd);
}

fn handle_hdr_passthrough(fd: i32, id: Option<&str>, line: &str) {
    let mut cmd = IpcCmd {
        kind: GC573_IPC_CMD_HDR,
        f: -999.0, // leave exposure unchanged
        ..Default::default()
    };
    let mut enable = false;
    // C: short-circuit — "enabled" wins; "passthrough" only if "enabled"
    // is absent; the "mode" string only if both bools are absent.
    if let Some(v) = json_get_bool(line, "enabled") {
        enable = v;
    } else if let Some(v) = json_get_bool(line, "passthrough") {
        enable = v;
    } else {
        let mut mode = [0u8; 16];
        if let Some(m) = get_string(line, "mode", &mut mode) {
            enable = m.eq_ignore_ascii_case("on")
                || m.eq_ignore_ascii_case("true")
                || m.eq_ignore_ascii_case("passthrough");
        }
    }
    cmd.a = 1; // keep HDR active
    cmd.b = enable as i32;
    push_and_reply(fd, id, &cmd);
}

fn handle_framegen(fd: i32, id: Option<&str>, line: &str) {
    let mut cmd = IpcCmd {
        kind: GC573_IPC_CMD_FRAMEGEN,
        // -1 / negative means "leave unchanged".
        a: -1,
        b: -1,
        c: -1,
        d: -1,
        f: -1.0,
        ..Default::default()
    };

    let mut mode = [0u8; 16];
    if let Some(m) = get_string(line, "mode", &mut mode) {
        let m = m.to_string();
        if m.eq_ignore_ascii_case("off") || m.eq_ignore_ascii_case("none") {
            cmd.a = GC573_IPC_FG_OFF;
        } else if m.eq_ignore_ascii_case("60to120")
            || m.eq_ignore_ascii_case("2x")
            || m.eq_ignore_ascii_case("60")
            || m.eq_ignore_ascii_case("120")
        {
            cmd.a = GC573_IPC_FG_60_TO_120;
            cmd.d = 2;
        } else if m.eq_ignore_ascii_case("3x")
            || m.eq_ignore_ascii_case("60to180")
            || m.eq_ignore_ascii_case("180")
        {
            cmd.a = GC573_IPC_FG_60_TO_120;
            cmd.d = 3;
        } else if m.eq_ignore_ascii_case("4x")
            || m.eq_ignore_ascii_case("60to240")
            || m.eq_ignore_ascii_case("240")
        {
            cmd.a = GC573_IPC_FG_60_TO_120;
            cmd.d = 4;
        } else if m.eq_ignore_ascii_case("30to60")
            || m.eq_ignore_ascii_case("30")
            || m.eq_ignore_ascii_case("dedup")
        {
            cmd.a = GC573_IPC_FG_30_TO_60;
        } else if m.eq_ignore_ascii_case("30to90") || m.eq_ignore_ascii_case("90") {
            cmd.a = GC573_IPC_FG_30_TO_60;
            cmd.d = 3;
        } else if m.eq_ignore_ascii_case("30to120") {
            cmd.a = GC573_IPC_FG_30_TO_60;
            cmd.d = 4;
        } else {
            send_error(fd, id, -32602, "unknown mode: off|2x|3x|4x|60to120|30to60");
            return;
        }
    }

    if let Some(mult) = json_get_double(line, "multiplier") {
        // C: (int)(mult + 0.5) — truncation toward zero. NaN is UB in C;
        // Rust's `as` yields 0 (then clamped to 2), documented divergence on
        // a C-UB input.
        let m = ((mult + 0.5) as i32).clamp(2, 4);
        cmd.d = m;
    }
    if let Some(flag) = json_get_bool(line, "dedup") {
        if cmd.a != GC573_IPC_FG_OFF {
            cmd.a = if flag {
                GC573_IPC_FG_30_TO_60
            } else {
                GC573_IPC_FG_60_TO_120
            };
        }
    }
    if let Some(scale) = json_get_double(line, "flow_scale") {
        // Bit-identical to C's two ifs (NaN/-0.0 pass through both).
        cmd.f = scale.clamp(0.5, 1.0) as f32;
    }
    if let Some(flag) = json_get_bool(line, "perf_mode") {
        cmd.b = flag as i32;
    }
    if let Some(flag) = json_get_bool(line, "low_latency") {
        cmd.c = flag as i32;
    }
    let mut backend = [0u8; 16];
    if let Some(b) = get_string(line, "backend", &mut backend) {
        let b = b.to_string();
        if b.eq_ignore_ascii_case("native") || b.eq_ignore_ascii_case("builtin") {
            copy_trunc(&mut cmd.mode, "native");
        } else if b.eq_ignore_ascii_case("lsfg") || b.eq_ignore_ascii_case("lsfg-vk") {
            copy_trunc(&mut cmd.mode, "lsfg");
        } else {
            send_error(fd, id, -32602, "unknown backend: lsfg|native");
            return;
        }
    }

    if cmd.a < 0 && cmd.b < 0 && cmd.c < 0 && cmd.d < 0 && cmd.f < 0.0 && cmd.mode[0] == 0 {
        send_error(
            fd,
            id,
            -32602,
            "invalid params: mode, multiplier, dedup, backend, flow_scale, perf_mode or low_latency required",
        );
        return;
    }

    push_and_reply(fd, id, &cmd);
}

fn handle_mode(fd: i32, id: Option<&str>, line: &str) {
    let mut cmd = IpcCmd {
        kind: GC573_IPC_CMD_MODE,
        ..Default::default()
    };
    let mut mode = [0u8; 24];
    let name = match get_string(line, "mode", &mut mode) {
        Some(m) => m.to_string(),
        None => {
            send_error(fd, id, -32602, "invalid params: mode required");
            return;
        }
    };
    if name.eq_ignore_ascii_case("gaming") || name.eq_ignore_ascii_case("window") {
        cmd.a = GC573_IPC_MODE_GAMING;
    } else if name.eq_ignore_ascii_case("headless") || name.eq_ignore_ascii_case("studio") {
        cmd.a = GC573_IPC_MODE_HEADLESS;
    } else {
        send_error(fd, id, -32602, "unknown mode: gaming|headless");
        return;
    }

    match json_get_long(line, "parent_winid") {
        Some(pwid) if pwid >= 0 => {
            copy_trunc(&mut cmd.path, &(pwid as u64).to_string());
        }
        _ => {
            let _ = json_get_string(line, "parent_winid", &mut cmd.path);
        }
    }

    push_and_reply(fd, id, &cmd);
}

fn handle_v4l2(fd: i32, id: Option<&str>, line: &str) {
    let mut cmd = IpcCmd {
        kind: GC573_IPC_CMD_V4L2,
        ..Default::default()
    };
    match json_get_bool(line, "enabled") {
        Some(e) => cmd.a = e as i32,
        None => {
            send_error(fd, id, -32602, "invalid params: enabled required");
            return;
        }
    }

    let mut device = [0u8; 64];
    if let Some(dev) = get_string(line, "device", &mut device) {
        let dev = dev.to_string();
        // Only character devices; allowlist /dev/video[0-9]+ (an empty
        // suffix passes, exactly like the C loop over zero characters).
        if !dev.starts_with("/dev/video") || !dev[10..].bytes().all(|b| b.is_ascii_digit()) {
            send_error(fd, id, -32602, "device must match /dev/video[0-9]+");
            return;
        }
        copy_trunc(&mut cmd.path, &dev);
    }

    push_and_reply(fd, id, &cmd);
}

fn handle_edid_set(fd: i32, id: Option<&str>, line: &str) {
    let mut cmd = IpcCmd {
        kind: GC573_IPC_CMD_EDID,
        ..Default::default()
    };
    let mut name = [0u8; 64];
    // C: short-circuit — "profile" wins over "name".
    if get_string(line, "profile", &mut name).is_none()
        && get_string(line, "name", &mut name).is_none()
    {
        send_error(fd, id, -32602, "invalid params: profile required");
        return;
    }
    if name[0] == 0 {
        send_error(fd, id, -32602, "invalid params: empty profile");
        return;
    }
    copy_trunc(&mut cmd.path, buf_str(&name));
    push_and_reply(fd, id, &cmd);
}

fn handle_hotplug(fd: i32, id: Option<&str>, line: &str) {
    let mut cmd = IpcCmd {
        kind: GC573_IPC_CMD_HOTPLUG,
        ..Default::default()
    };
    // C quirk: `bool pulse = true` but cmd.a is only set when the key is
    // present — an absent "pulse" leaves cmd.a = 0.
    if let Some(pulse) = json_get_bool(line, "pulse") {
        cmd.a = pulse as i32;
    }
    let mut action = [0u8; 16];
    if let Some(a) = get_string(line, "action", &mut action) {
        let a = a.to_string();
        cmd.a = (!a.eq_ignore_ascii_case("off")
            && !a.eq_ignore_ascii_case("disable")
            && !a.eq_ignore_ascii_case("0")) as i32;
    }
    push_and_reply(fd, id, &cmd);
}

fn handle_hdr_exposure(fd: i32, id: Option<&str>, line: &str) {
    let mut cmd = IpcCmd {
        kind: GC573_IPC_CMD_HDR_EV,
        ..Default::default()
    };
    let exposure = match json_get_double(line, "exposure").or_else(|| json_get_double(line, "ev")) {
        Some(e) => e,
        None => {
            send_error(fd, id, -32602, "invalid params: exposure required");
            return;
        }
    };
    // Bit-identical to C's two ifs (NaN/-0.0 pass through both).
    cmd.f = exposure.clamp(-2.0, 2.0) as f32;
    push_and_reply(fd, id, &cmd);
}

fn handle_toast_show(fd: i32, id: Option<&str>, line: &str) {
    let mut cmd = IpcCmd {
        kind: GC573_IPC_CMD_TOAST,
        ..Default::default()
    };
    let mut msg = [0u8; 64];
    if get_string(line, "message", &mut msg).is_some()
        || get_string(line, "text", &mut msg).is_some()
    {
        copy_trunc(&mut cmd.path, buf_str(&msg));
    } else {
        copy_trunc(&mut cmd.path, "Notification");
    }
    push_and_reply(fd, id, &cmd);
}

fn handle_osd_cards(fd: i32, id: Option<&str>, line: &str) {
    let cmd = IpcCmd {
        kind: GC573_IPC_CMD_OSD_CARDS,
        ..Default::default()
    };
    let mut spec = [0u8; 1024];
    let _ = json_get_string(line, "cards", &mut spec);
    let active = json_get_long(line, "active").unwrap_or(-1);
    {
        let mut g = OSD_CARDS.lock().unwrap_or_else(|e| e.into_inner());
        copy_trunc(&mut g.spec, buf_str(&spec));
        g.active = active as i32;
    }
    push_and_reply(fd, id, &cmd);
}

fn ipc_dispatch(fd: i32, id: Option<&str>, method: &str, line: &str, ctx: &DispatchCtx) -> bool {
    match method {
        "hello" => ipc_send_hello(fd, id, ctx),
        "ping" => {
            send_result(fd, id, "\"pong\"");
        }
        "status.get" => ipc_send_status(fd, id, ctx),
        "led.set" => handle_led_set(fd, id, line),
        "led.mode.set" => handle_led_mode(fd, id, line),
        "audio.volume.set" => handle_audio_gain(fd, id, line),
        "audio.mute.set" => handle_audio_mute(fd, id, line),
        "audio.channels.set" => handle_audio_channels(fd, id, line),
        "osd.set" => handle_osd_enable(fd, id, line),
        "osd.position.set" => handle_osd_position(fd, id, line),
        "osd.mode.set" => handle_osd_mode(fd, id, line),
        "osd.cards.set" => handle_osd_cards(fd, id, line),
        "osd.quicknav.toggle" => {
            let cmd = IpcCmd {
                kind: GC573_IPC_CMD_QUICKNAV_TOGGLE,
                ..Default::default()
            };
            push_and_reply(fd, id, &cmd);
        }
        "record.state" => handle_record_state(fd, id, line),
        "aspect.set" => handle_aspect(fd, id, line),
        "mode.set" => handle_mode(fd, id, line),
        "v4l2.set" => handle_v4l2(fd, id, line),
        "hdr.set" => handle_hdr(fd, id, line),
        "hdr.passthrough" => handle_hdr_passthrough(fd, id, line),
        "hdr.exposure" => handle_hdr_exposure(fd, id, line),
        "edid.set" => handle_edid_set(fd, id, line),
        "hotplug" => handle_hotplug(fd, id, line),
        "scale.set" => handle_scale(fd, id, line),
        "framegen.set" => handle_framegen(fd, id, line),
        "toast.show" => handle_toast_show(fd, id, line),
        _ => return false,
    }
    true
}

/* ------------------------------------------------------------------ */
/* Public API                                                          */
/* ------------------------------------------------------------------ */

/// Bind the control socket and spawn the control thread.
///
/// Returns Ok(()) on success or Err(negative errno). A failure is never
/// fatal: the streamer keeps capturing, it just cannot be remote controlled.
/// Starting a second server in the same process is a no-op.
pub fn ipc_start(version: &str, socket_override: Option<&str>) -> Result<(), i32> {
    with_state(|st| {
        if st.server.listen_fd() >= 0 {
            return Ok(());
        }

        CMDQ.head.store(0, Ordering::Relaxed);
        CMDQ.tail.store(0, Ordering::Relaxed);

        let cfg = IpcServerConfig {
            version: version.to_string(),
            socket_override: socket_override.map(|s| s.to_string()),
            log_prefix: crate::log::LOG_PREFIX.to_string(),
            dispatch: Some(Arc::new(ipc_dispatch)),
        };
        let ret = st.server.init(&cfg);
        if ret < 0 {
            return Err(ret);
        }
        *CLIENTS_ACTIVE.lock().unwrap_or_else(|e| e.into_inner()) =
            Some(st.server.clients_active_handle());

        let ret = st.server.start_thread();
        if ret < 0 {
            st.server.stop();
            *CLIENTS_ACTIVE.lock().unwrap_or_else(|e| e.into_inner()) = None;
            return Err(ret);
        }

        pr_info!(
            "IPC control socket: {} (JSON-RPC {}, read-only)",
            st.server.socket_path(),
            GC573_IPC_PROTO_VERSION
        );
        Ok(())
    })
}

/// Tear down the control thread and remove the socket. Safe to call when the
/// server was never started and safe to call twice.
pub fn ipc_stop() {
    with_state(|st| {
        st.server.stop();
        *CLIENTS_ACTIVE.lock().unwrap_or_else(|e| e.into_inner()) = None;
    });
}

/// True when at least one client is attached.
pub fn ipc_has_clients() -> bool {
    CLIENTS_ACTIVE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .map(|c| c.iter().any(|f| f.load(Ordering::Acquire)))
        .unwrap_or(false)
}

/// Path of the bound socket, or "" when not running.
pub fn ipc_socket_path() -> String {
    with_state(|st| st.server.socket_path().to_string())
}

/// Copy the OSD cards spec set via `osd.cards.set`.
///
/// Mirrors C `gc573_ipc_copy_osd_cards`: snprintf(buf, size, "%s", spec)
/// semantics (truncate to size - 1, always NUL-terminate when size > 0).
pub fn ipc_copy_osd_cards(buf: &mut [u8], active_out: &mut i32) {
    let g = OSD_CARDS.lock().unwrap_or_else(|e| e.into_inner());
    if !buf.is_empty() {
        copy_trunc(buf, buf_str(&g.spec));
    }
    *active_out = g.active;
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex as StdMutex;

    /// All tests share the global CMDQ/SNAPSHOT/OSD_CARDS state.
    static TEST_SERIAL: StdMutex<()> = StdMutex::new(());

    fn reset_queue() {
        CMDQ.head.store(0, Ordering::Relaxed);
        CMDQ.tail.store(0, Ordering::Relaxed);
    }

    fn drain_queue() -> Vec<IpcCmd> {
        let mut out = Vec::new();
        let mut cmd = IpcCmd::default();
        while ipc_poll_cmd(&mut cmd) {
            out.push(cmd);
        }
        out
    }

    fn socketpair() -> (i32, i32) {
        let mut fds = [0; 2];
        // SAFETY: fds is a valid writable array of two ints.
        let ret =
            unsafe { libc::socketpair(libc::AF_UNIX, libc::SOCK_STREAM, 0, fds.as_mut_ptr()) };
        assert_eq!(ret, 0);
        (fds[0], fds[1])
    }

    fn read_reply(fd: i32) -> String {
        let mut buf = Vec::new();
        let mut b = [0u8; 1];
        loop {
            // SAFETY: b is a valid writable 1-byte buffer.
            let n = unsafe { libc::read(fd, b.as_mut_ptr() as *mut libc::c_void, 1) };
            if n <= 0 {
                break;
            }
            buf.push(b[0]);
            if b[0] == b'\n' {
                break;
            }
        }
        String::from_utf8_lossy(&buf).into_owned()
    }

    fn ctx() -> DispatchCtx<'static> {
        DispatchCtx {
            version: "1.2.3-test",
            path: "/tmp/everlive-test.sock",
        }
    }

    /// Send one flat request through the dispatcher and return the reply.
    fn roundtrip(method: &str, extra: &str) -> (String, Vec<IpcCmd>) {
        reset_queue();
        let (a, b) = socketpair();
        let line = format!(
            "{{\"jsonrpc\":\"2.0\",\"id\":7,\"method\":\"{}\"{}}}",
            method, extra
        );
        let handled = ipc_dispatch(a, Some("7"), method, &line, &ctx());
        assert!(handled, "method {} not handled", method);
        let reply = read_reply(b);
        // SAFETY: both fds are owned by the test.
        unsafe {
            libc::close(a);
            libc::close(b);
        }
        (reply, drain_queue())
    }

    #[test]
    fn cmd_ring_fifo_full_and_wraparound() {
        let _g = TEST_SERIAL.lock().unwrap();
        reset_queue();
        // 31 of 32 slots are usable (one distinguishes full from empty).
        for i in 0..GC573_IPC_CMD_RING - 1 {
            let cmd = IpcCmd {
                kind: GC573_IPC_CMD_LED_SET,
                a: i as i32,
                ..Default::default()
            };
            assert!(cmd_push(&cmd), "push {} failed", i);
        }
        let full = IpcCmd::default();
        assert!(!cmd_push(&full), "ring should be full");
        let cmds = drain_queue();
        assert_eq!(cmds.len(), GC573_IPC_CMD_RING - 1);
        for (i, c) in cmds.iter().enumerate() {
            assert_eq!(c.a, i as i32);
        }
        // Wraparound: fill and drain twice more.
        for round in 0..3 {
            for i in 0..10 {
                let cmd = IpcCmd {
                    kind: GC573_IPC_CMD_TOAST,
                    a: (round * 10 + i) as i32,
                    ..Default::default()
                };
                assert!(cmd_push(&cmd));
            }
            let cmds = drain_queue();
            assert_eq!(cmds.len(), 10);
            for (i, c) in cmds.iter().enumerate() {
                assert_eq!(c.a, (round * 10 + i) as i32);
            }
        }
        reset_queue();
    }

    #[test]
    #[allow(clippy::field_reassign_with_default)] // mirrors the C harness's memset+set style
    fn snapshot_seqlock_roundtrip() {
        let _g = TEST_SERIAL.lock().unwrap();
        let mut st = Stats::default();
        st.frames = 42;
        st.fps = 59.94;
        st.audio_rate = 48000;
        copy_trunc(&mut st.audio_state, "lpcm");
        ipc_publish_stats(&st);
        assert_eq!(SNAPSHOT.seq.load(Ordering::Acquire) & 1, 0);
        let mut out = Stats::default();
        snapshot_read(&mut out);
        assert_eq!(out.frames, 42);
        assert_eq!(out.fps, 59.94);
        assert_eq!(out.audio_rate, 48000);
        assert_eq!(buf_str(&out.audio_state), "lpcm");
        let seq1 = SNAPSHOT.seq.load(Ordering::Acquire);
        ipc_publish_stats(&st);
        assert_eq!(SNAPSHOT.seq.load(Ordering::Acquire), seq1 + 2);
    }

    #[test]
    fn parse_helpers_accept_aliases_case_insensitive() {
        assert_eq!(parse_led_mode("STATIC"), GC573_IPC_LED_STATIC);
        assert_eq!(parse_led_mode("solid"), GC573_IPC_LED_STATIC);
        assert_eq!(parse_led_mode("Wave"), GC573_IPC_LED_WAVE);
        assert_eq!(parse_led_mode("cycle"), GC573_IPC_LED_RAINBOW);
        assert_eq!(parse_led_mode("dark"), GC573_IPC_LED_OFF);
        assert_eq!(parse_led_mode("bogus"), -1);
        assert_eq!(parse_osd_position("TR"), GC573_IPC_OSD_TOP);
        assert_eq!(parse_osd_position("bottom-left"), GC573_IPC_OSD_BOTTOM);
        assert_eq!(parse_osd_position("middle"), -1);
        assert_eq!(parse_osd_mode("FULL"), GC573_IPC_OSD_MODE_CARD);
        assert_eq!(parse_osd_mode("compact"), GC573_IPC_OSD_MODE_COMPACT);
        assert_eq!(parse_osd_mode("auto"), GC573_IPC_OSD_MODE_AUTO);
        assert_eq!(parse_osd_mode("bogus"), -1);
        assert_eq!(parse_aspect_mode("16/9"), GC573_IPC_ASPECT_16_9);
        assert_eq!(parse_aspect_mode("4:3"), GC573_IPC_ASPECT_4_3);
        assert_eq!(parse_aspect_mode("Fill"), GC573_IPC_ASPECT_STRETCH);
        assert_eq!(parse_aspect_mode("auto"), GC573_IPC_ASPECT_AUTO);
        assert_eq!(parse_aspect_mode("bogus"), -1);
        assert_eq!(parse_audio_layout("STEREO"), Some("stereo"));
        assert_eq!(parse_audio_layout("5.1"), Some("5.1"));
        assert_eq!(parse_audio_layout("7.1"), Some("7.1"));
        assert_eq!(parse_audio_layout("auto"), Some("auto"));
        assert_eq!(parse_audio_layout("7.2"), None);
    }

    #[test]
    fn push_f_matches_glibc_spellings() {
        let mut s = String::new();
        push_f(&mut s, f64::NAN, 2);
        assert_eq!(s, "nan");
        s.clear();
        push_f(&mut s, -f64::NAN, 2);
        assert_eq!(s, "-nan");
        s.clear();
        push_f(&mut s, f64::INFINITY, 2);
        assert_eq!(s, "inf");
        s.clear();
        push_f(&mut s, f64::NEG_INFINITY, 3);
        assert_eq!(s, "-inf");
        s.clear();
        push_f(&mut s, -0.0, 2);
        assert_eq!(s, "-0.00");
        s.clear();
        push_f(&mut s, 59.94, 2);
        assert_eq!(s, "59.94");
        s.clear();
        push_f(&mut s, 0.5, 3);
        assert_eq!(s, "0.500");
    }

    #[test]
    fn led_set_clamps_and_reports_errors() {
        let _g = TEST_SERIAL.lock().unwrap();
        let (reply, cmds) = roundtrip("led.set", ",\"r\":300,\"g\":-5,\"b\":128");
        assert_eq!(
            reply,
            "{\"jsonrpc\":\"2.0\",\"id\":7,\"result\":{\"ok\":true}}\n"
        );
        assert_eq!(cmds.len(), 1);
        assert_eq!(cmds[0].kind, GC573_IPC_CMD_LED_SET);
        assert_eq!((cmds[0].a, cmds[0].b, cmds[0].c), (255, 0, 128));

        let (reply, cmds) = roundtrip("led.set", ",\"r\":1,\"b\":2");
        assert!(reply.contains("\"code\":-32602"));
        assert!(reply.contains("invalid params: r, g, b required"));
        assert!(cmds.is_empty());
    }

    #[test]
    fn hotplug_absent_pulse_leaves_a_zero() {
        let _g = TEST_SERIAL.lock().unwrap();
        // C quirk: `bool pulse = true` but cmd.a is only written when the
        // key is present.
        let (_, cmds) = roundtrip("hotplug", "");
        assert_eq!(cmds[0].kind, GC573_IPC_CMD_HOTPLUG);
        assert_eq!(cmds[0].a, 0);
        let (_, cmds) = roundtrip("hotplug", ",\"pulse\":true");
        assert_eq!(cmds[0].a, 1);
        let (_, cmds) = roundtrip("hotplug", ",\"action\":\"off\"");
        assert_eq!(cmds[0].a, 0);
        let (_, cmds) = roundtrip("hotplug", ",\"action\":\"on\"");
        assert_eq!(cmds[0].a, 1);
        let (_, cmds) = roundtrip("hotplug", ",\"pulse\":true,\"action\":\"disable\"");
        assert_eq!(cmds[0].a, 0);
    }

    #[test]
    fn framegen_all_negative_rejected_and_aliases() {
        let _g = TEST_SERIAL.lock().unwrap();
        let (reply, cmds) = roundtrip("framegen.set", "");
        assert!(reply.contains("\"code\":-32602"));
        assert!(cmds.is_empty());

        let (_, cmds) = roundtrip("framegen.set", ",\"mode\":\"2x\"");
        assert_eq!(cmds[0].kind, GC573_IPC_CMD_FRAMEGEN);
        assert_eq!(cmds[0].a, GC573_IPC_FG_60_TO_120);
        assert_eq!(cmds[0].d, 2);

        let (_, cmds) = roundtrip("framegen.set", ",\"mode\":\"60to180\"");
        assert_eq!(cmds[0].a, GC573_IPC_FG_60_TO_120);
        assert_eq!(cmds[0].d, 3);

        let (_, cmds) = roundtrip("framegen.set", ",\"mode\":\"30to90\"");
        assert_eq!(cmds[0].a, GC573_IPC_FG_30_TO_60);
        assert_eq!(cmds[0].d, 3);

        // multiplier: (int)(3.7 + 0.5) = 4
        let (_, cmds) = roundtrip("framegen.set", ",\"multiplier\":3.7");
        assert_eq!(cmds[0].d, 4);
        let (_, cmds) = roundtrip("framegen.set", ",\"multiplier\":1");
        assert_eq!(cmds[0].d, 2);

        // dedup=true with mode=off leaves the mode OFF.
        let (_, cmds) = roundtrip("framegen.set", ",\"mode\":\"off\",\"dedup\":true");
        assert_eq!(cmds[0].a, GC573_IPC_FG_OFF);
        // dedup alone sets 30_TO_60 / 60_TO_120.
        let (_, cmds) = roundtrip("framegen.set", ",\"dedup\":true");
        assert_eq!(cmds[0].a, GC573_IPC_FG_30_TO_60);
        let (_, cmds) = roundtrip("framegen.set", ",\"dedup\":false");
        assert_eq!(cmds[0].a, GC573_IPC_FG_60_TO_120);

        // flow_scale clamping.
        let (_, cmds) = roundtrip("framegen.set", ",\"flow_scale\":2.0");
        assert_eq!(cmds[0].f.to_bits(), 1.0f32.to_bits());
        let (_, cmds) = roundtrip("framegen.set", ",\"flow_scale\":0.1");
        assert_eq!(cmds[0].f.to_bits(), 0.5f32.to_bits());

        // backend spellings.
        let (_, cmds) = roundtrip("framegen.set", ",\"backend\":\"builtin\"");
        assert_eq!(buf_str(&cmds[0].mode), "native");
        let (_, cmds) = roundtrip("framegen.set", ",\"backend\":\"lsfg-vk\"");
        assert_eq!(buf_str(&cmds[0].mode), "lsfg");
        let (reply, cmds) = roundtrip("framegen.set", ",\"backend\":\"bogus\"");
        assert!(reply.contains("unknown backend: lsfg|native"));
        assert!(cmds.is_empty());

        let (reply, _) = roundtrip("framegen.set", ",\"mode\":\"bogus\"");
        assert!(reply.contains("unknown mode: off|2x|3x|4x|60to120|30to60"));
    }

    #[test]
    fn v4l2_device_allowlist() {
        let _g = TEST_SERIAL.lock().unwrap();
        let (_, cmds) = roundtrip("v4l2.set", ",\"enabled\":true,\"device\":\"/dev/video42\"");
        assert_eq!(cmds[0].a, 1);
        assert_eq!(buf_str(&cmds[0].path), "/dev/video42");
        // Empty suffix passes, exactly like the C loop over zero characters.
        let (_, cmds) = roundtrip("v4l2.set", ",\"enabled\":true,\"device\":\"/dev/video\"");
        assert_eq!(buf_str(&cmds[0].path), "/dev/video");
        let (reply, cmds) = roundtrip("v4l2.set", ",\"enabled\":true,\"device\":\"/dev/v4l\"");
        assert!(reply.contains("device must match /dev/video[0-9]+"));
        assert!(cmds.is_empty());
        let (reply, _) = roundtrip("v4l2.set", ",\"enabled\":true,\"device\":\"/dev/video4x\"");
        assert!(reply.contains("device must match /dev/video[0-9]+"));
        let (reply, _) = roundtrip("v4l2.set", ",\"device\":\"/dev/video0\"");
        assert!(reply.contains("invalid params: enabled required"));
    }

    #[test]
    fn mode_set_parent_winid_numeric_and_string() {
        let _g = TEST_SERIAL.lock().unwrap();
        let (_, cmds) = roundtrip("mode.set", ",\"mode\":\"gaming\",\"parent_winid\":12345");
        assert_eq!(cmds[0].a, GC573_IPC_MODE_GAMING);
        assert_eq!(buf_str(&cmds[0].path), "12345");
        let (_, cmds) = roundtrip(
            "mode.set",
            ",\"mode\":\"headless\",\"parent_winid\":\"0xabc\"",
        );
        assert_eq!(cmds[0].a, GC573_IPC_MODE_HEADLESS);
        assert_eq!(buf_str(&cmds[0].path), "0xabc");
        // Negative numeric winid falls through to the string extractor,
        // which fails on a numeric token, leaving path empty (C behavior).
        let (_, cmds) = roundtrip("mode.set", ",\"mode\":\"gaming\",\"parent_winid\":-1");
        assert_eq!(buf_str(&cmds[0].path), "");
        let (reply, _) = roundtrip("mode.set", ",\"mode\":\"bogus\"");
        assert!(reply.contains("unknown mode: gaming|headless"));
    }

    #[test]
    fn hdr_passthrough_short_circuit() {
        let _g = TEST_SERIAL.lock().unwrap();
        // "enabled" wins over "passthrough".
        let (_, cmds) = roundtrip("hdr.passthrough", ",\"enabled\":true,\"passthrough\":false");
        assert_eq!((cmds[0].a, cmds[0].b), (1, 1));
        assert_eq!(cmds[0].f.to_bits(), (-999.0f32).to_bits());
        // "passthrough" used when "enabled" is absent.
        let (_, cmds) = roundtrip("hdr.passthrough", ",\"passthrough\":false");
        assert_eq!((cmds[0].a, cmds[0].b), (1, 0));
        // "mode" string only when both bools are absent.
        let (_, cmds) = roundtrip("hdr.passthrough", ",\"mode\":\"on\"");
        assert_eq!((cmds[0].a, cmds[0].b), (1, 1));
        let (_, cmds) = roundtrip("hdr.passthrough", "");
        assert_eq!((cmds[0].a, cmds[0].b), (1, 0));
    }

    #[test]
    fn hdr_set_exposure_clamp_and_passthrough_override() {
        let _g = TEST_SERIAL.lock().unwrap();
        let (_, cmds) = roundtrip("hdr.set", ",\"mode\":\"auto\"");
        assert_eq!((cmds[0].a, cmds[0].b), (1, 0));
        assert_eq!(cmds[0].f.to_bits(), (-999.0f32).to_bits());
        // explicit passthrough bool overrides the mode-derived b.
        let (_, cmds) = roundtrip("hdr.set", ",\"mode\":\"passthrough\",\"passthrough\":false");
        assert_eq!((cmds[0].a, cmds[0].b), (1, 0));
        // exposure clamped to [-2, 2].
        let (_, cmds) = roundtrip("hdr.set", ",\"mode\":\"off\",\"exposure\":5.0");
        assert_eq!(cmds[0].a, 0);
        assert_eq!(cmds[0].f.to_bits(), 2.0f32.to_bits());
        let (_, cmds) = roundtrip("hdr.set", ",\"mode\":\"on\",\"exposure\":-3.0");
        assert_eq!(cmds[0].f.to_bits(), (-2.0f32).to_bits());
        let (reply, _) = roundtrip("hdr.set", ",\"mode\":\"bogus\"");
        assert!(reply.contains("unknown mode: auto|off|passthrough"));
    }

    #[test]
    fn toast_default_and_edid_empty_profile() {
        let _g = TEST_SERIAL.lock().unwrap();
        let (_, cmds) = roundtrip("toast.show", "");
        assert_eq!(buf_str(&cmds[0].path), "Notification");
        let (_, cmds) = roundtrip("toast.show", ",\"text\":\"World\"");
        assert_eq!(buf_str(&cmds[0].path), "World");
        let (reply, cmds) = roundtrip("edid.set", ",\"profile\":\"\"");
        assert!(reply.contains("invalid params: empty profile"));
        assert!(cmds.is_empty());
        let (_, cmds) = roundtrip("edid.set", ",\"name\":\"hdmi\"");
        assert_eq!(buf_str(&cmds[0].path), "hdmi");
    }

    #[test]
    fn audio_gain_clamps_and_scale_aliases() {
        let _g = TEST_SERIAL.lock().unwrap();
        let (_, cmds) = roundtrip("audio.volume.set", ",\"gain\":2.0");
        assert_eq!(cmds[0].f.to_bits(), 1.5f32.to_bits());
        let (_, cmds) = roundtrip("audio.volume.set", ",\"gain\":-1.0");
        assert_eq!(cmds[0].f.to_bits(), 0.0f32.to_bits());
        let (reply, _) = roundtrip("audio.volume.set", "");
        assert!(reply.contains("invalid params: gain required"));

        let (_, cmds) = roundtrip("scale.set", ",\"mode\":\"nearest\"");
        assert_eq!(cmds[0].a, 1);
        let (_, cmds) = roundtrip("scale.set", ",\"mode\":\"aspect\"");
        assert_eq!(cmds[0].a, 0);
        let (reply, _) = roundtrip("scale.set", ",\"mode\":\"bogus\"");
        assert!(reply.contains("unknown mode: fit|integer"));
    }

    #[test]
    fn osd_cards_spec_roundtrip() {
        let _g = TEST_SERIAL.lock().unwrap();
        let (_, cmds) = roundtrip("osd.cards.set", ",\"cards\":\"A,B,C\",\"active\":2");
        assert_eq!(cmds[0].kind, GC573_IPC_CMD_OSD_CARDS);
        let mut buf = [0u8; 64];
        let mut active = -1;
        ipc_copy_osd_cards(&mut buf, &mut active);
        assert_eq!(buf_str(&buf), "A,B,C");
        assert_eq!(active, 2);
        // Missing keys reset to empty / -1.
        let _ = roundtrip("osd.cards.set", "");
        let mut buf = [0u8; 64];
        let mut active = 0;
        ipc_copy_osd_cards(&mut buf, &mut active);
        assert_eq!(buf_str(&buf), "");
        assert_eq!(active, -1);
    }

    #[test]
    #[allow(clippy::field_reassign_with_default)] // mirrors the C harness's memset+set style
    fn status_get_serializes_snapshot() {
        let _g = TEST_SERIAL.lock().unwrap();
        let mut st = Stats::default();
        st.headless = true;
        st.streaming = true;
        st.signal_locked = true;
        st.width = 2560;
        st.height = 1440;
        st.rate_x100 = 5994;
        st.pixel_clock_khz = 241500;
        st.fps = 59.94;
        st.frames = 1234;
        st.preview_dropped = 5;
        st.frame_age_us = 16666;
        st.ring_buffers = 4;
        st.ring_channels = 2;
        st.output_width = 2560;
        st.output_height = 1440;
        copy_trunc(&mut st.audio_state, "lpcm");
        copy_trunc(&mut st.audio_label, "L-PCM 48kHz");
        st.audio_rate = 48000;
        st.audio_channels = 2;
        st.audio_out_channels = 2;
        copy_trunc(&mut st.audio_layout, "stereo");
        st.audio_bits = 16;
        st.audio_gain = 0.5;
        copy_trunc(&mut st.v4l2_path, "/dev/video42");
        st.v4l2_configured = true;
        st.v4l2_width = 1920;
        st.v4l2_height = 1080;
        st.v4l2_frames = 99;
        st.v4l2_dropped = 1;
        st.osd_enabled = true;
        copy_trunc(&mut st.osd_position, "top");
        copy_trunc(&mut st.aspect, "16:9");
        copy_trunc(&mut st.scale, "fit");
        st.vsync = true;
        st.led_r = 255;
        st.led_g = 128;
        st.led_b = 0;
        copy_trunc(&mut st.framegen_mode, "60to120");
        st.framegen_multiplier = 2;
        st.framegen_present_fps = 60.0;
        st.framegen_output_fps = 120.0;
        st.framegen_flow_scale = 0.75;
        st.framegen_native_backend = true;
        ipc_publish_stats(&st);

        let (a, b) = socketpair();
        ipc_send_status(a, Some("3"), &ctx());
        let reply = read_reply(b);
        // SAFETY: both fds are owned by the test.
        unsafe {
            libc::close(a);
            libc::close(b);
        }
        // pid varies per process; check the stable parts.
        assert!(reply.starts_with("{\"jsonrpc\":\"2.0\",\"id\":3,\"result\":{\"proto\":1,\"version\":\"1.2.3-test\",\"pid\":"));
        assert!(reply.contains("\"headless\":true,\"streaming\":true"));
        assert!(reply.contains("\"signal\":{\"locked\":true,\"width\":2560,\"height\":1440,\"interlaced\":false,\"rate_hz\":59.94,\"pixel_clock_khz\":241500}"));
        assert!(reply.contains("\"video\":{\"fps\":59.94,\"frames\":1234,\"dropped\":5,\"latency_ms\":16.67,\"ring_buffers\":4,\"ring_channels\":2,\"output_width\":2560,\"output_height\":1440}"));
        assert!(reply.contains("\"audio\":{\"state\":\"lpcm\",\"label\":\"L-PCM 48kHz\",\"rate_hz\":48000,\"channels\":2,\"out_channels\":2,\"layout\":\"stereo\",\"bits\":16,\"gain\":0.500,\"muted\":false}"));
        assert!(reply.contains("\"v4l2\":{\"path\":\"/dev/video42\",\"configured\":true,\"width\":1920,\"height\":1080,\"frames\":99,\"dropped\":1}"));
        assert!(reply.contains("\"osd\":{\"enabled\":true,\"position\":\"top\"},\"aspect\":\"16:9\",\"scale\":\"fit\",\"vsync\":true,\"fullscreen\":false"));
        assert!(reply.contains("\"framegen\":{\"mode\":\"60to120\",\"multiplier\":2,\"present_fps\":60.00,\"output_fps\":120.00,\"unique_fps\":0.00,\"raw_fps\":0.00,\"flow_scale\":0.75,\"perf_mode\":false,\"low_latency\":false,\"layer_found\":false,\"dll_found\":false,\"dll_path\":\"\",\"vulkan_active\":false,\"backend\":\"native\",\"deduplicator_active\":false}"));
        assert!(reply.contains("\"led\":{\"r\":255,\"g\":128,\"b\":0},\"clients\":0,\"age_ms\":0}"));
        assert!(reply.ends_with("}\n"));
    }

    #[test]
    fn hello_lists_methods() {
        let _g = TEST_SERIAL.lock().unwrap();
        let (a, b) = socketpair();
        ipc_send_hello(a, Some("9"), &ctx());
        let reply = read_reply(b);
        // SAFETY: both fds are owned by the test.
        unsafe {
            libc::close(a);
            libc::close(b);
        }
        assert!(reply.starts_with("{\"jsonrpc\":\"2.0\",\"id\":9,\"result\":{\"proto\":1,\"app\":\"everlive\",\"version\":\"1.2.3-test\",\"pid\":"));
        assert!(reply.contains("\"socket\":\"/tmp/everlive-test.sock\""));
        assert!(reply.contains("\"hotplug\"]}"));
    }

    #[test]
    fn unknown_method_returns_false() {
        let _g = TEST_SERIAL.lock().unwrap();
        let handled = ipc_dispatch(-1, None, "bogus.method", "{}", &ctx());
        assert!(!handled);
    }
}
