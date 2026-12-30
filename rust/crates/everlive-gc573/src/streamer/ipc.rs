//! Port of `gc573_streamer_ipc.c` — control-socket stats publisher, HDR
//! mode application, and render-thread command dispatch.
//!
//! The socket server itself (`gc573_user_ipc.c`) lives in
//! `crate::user_ipc`; this module is the render-thread side: it builds the
//! `gc573_stats` snapshot, maps the DRM InfoFrame to a tonemapping mode,
//! and applies queued control commands.
//!
//! Sink access: C passes the one global `struct everlive_v4l2out` pointer
//! through every call; the Rust port uses the global-sink design of
//! `output.rs` (the `V4L2_LOCK` mutex *is* the access path), so the sink
//! parameter is subsumed — see `output.rs` module docs.
//!
//! Config/framegen access: C reads `g_fg_config` and `g_framegen` under
//! the single `g_framegen_lock`; the Rust port reads them sequentially
//! through `FG_CONFIG` / `with_framegen` (the documented two-mutex
//! deviation, see `framegen.rs` module docs).

use std::ffi::c_char;
use std::io::Write as _;
use std::sync::atomic::{AtomicBool, Ordering};

use everlive_core::framegen::{
    clamp_multiplier, mode_name, FgConfig, FgStats, EVERLIVE_FG_30_TO_60, EVERLIVE_FG_OFF,
};
use everlive_core::Bar0;

use crate::edid::program_edid_by_name;
use crate::hdr::{hdr_label, hdr_set_mode, HdrType};
use crate::it6664::{enable_source, pulse_hpd};
use crate::it6805::VideoSignal;
use crate::user_ipc::{
    ipc_copy_osd_cards, ipc_publish_stats, IpcCmd, Stats, GC573_IPC_CMD_ASPECT,
    GC573_IPC_CMD_AUDIO_CHANNELS, GC573_IPC_CMD_AUDIO_GAIN, GC573_IPC_CMD_AUDIO_MUTE,
    GC573_IPC_CMD_EDID, GC573_IPC_CMD_FRAMEGEN, GC573_IPC_CMD_HDR, GC573_IPC_CMD_HDR_EV,
    GC573_IPC_CMD_HOTPLUG, GC573_IPC_CMD_LED_MODE, GC573_IPC_CMD_LED_SET, GC573_IPC_CMD_MODE,
    GC573_IPC_CMD_OSD_CARDS, GC573_IPC_CMD_OSD_ENABLE, GC573_IPC_CMD_OSD_MODE,
    GC573_IPC_CMD_OSD_POSITION, GC573_IPC_CMD_QUICKNAV_TOGGLE, GC573_IPC_CMD_RECORD_STATE,
    GC573_IPC_CMD_SCALE, GC573_IPC_CMD_TOAST, GC573_IPC_CMD_V4L2, GC573_IPC_LED_OFF,
    GC573_IPC_LED_RAINBOW, GC573_IPC_LED_WAVE, GC573_IPC_MODE_GAMING,
};
use crate::video::Video;

use super::framegen::{framegen_apply_config, framegen_mode_name, framegen_sync_pacer};
use super::led::{led_mode_set, led_publish_rgb};
use super::osd::{
    osd_card_invalidate, osd_position_changed, osd_set_cards, quicknav_force, quicknav_hide,
    quicknav_is_active, quicknav_sync_cursor, toast_trigger,
};
use super::output::{
    v4l2_pump_stop, v4l2_sink_close_guarded, v4l2_sink_configure_guarded, v4l2_sink_open_guarded,
    v4l2_sink_state, V4l2SinkState,
};
use super::preview::{preview_dropped, preview_taken_age_us};
use super::sdl::{aspect_name, osd_pos_name, scale_name};
use super::sdl_ffi::SDL_Window;
use super::stream_audio::{
    audio_bitstream_osd_name, audio_bump_layout_seq, audio_channel_layout_name,
    audio_channel_mode_get, audio_channel_mode_name, audio_channel_mode_parse,
    audio_channel_mode_set, AudioStream,
};
use super::{
    aspect_from_i32, audio_gain, float_to_bits, hdr_exposure_ev, now_ms, set_hdr_exposure_ev,
    with_framegen, OsdMode, OsdPosition, StreamLedMode, StreamScale, ASPECT, AUDIO_MUTE_FLAG,
    DEFAULT_V4L2_DEVICE, EMBED_LAST_H, EMBED_LAST_W, FG_CONFIG, FG_FALLBACK, FULLSCREEN,
    HDR_ANNOUNCED, HDR_ENABLED, HEADLESS, LED_B, LED_G, LED_R, MODE_REQUEST, OSD_ENABLED, OSD_MODE,
    OSD_POS, OSD_POS_COUNT, PARENT_WINID, PRESENT_REBUILD, RECORDING_FLAG, SCALE_MODE, STATS_DIRTY,
    STATS_HOVER_ACTION, STREAM_ASPECT_COUNT, VSYNC,
};

// libm `powf` (the libc crate does not export it); same declaration
// pattern as the `lroundf` externs in sdl.rs/osd.rs.
#[link(name = "m")]
extern "C" {
    fn powf(x: f32, y: f32) -> f32;
}

/// C string view of a fixed command buffer (up to the first NUL).
fn c_buf_str(buf: &[u8]) -> &str {
    let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
    std::str::from_utf8(&buf[..end]).unwrap_or("")
}

/// C `strcmp(buf, s) == 0` on a fixed command buffer.
fn c_buf_eq(buf: &[u8], s: &str) -> bool {
    c_buf_str(buf) == s
}

/// snprintf("%s", src) into a zeroed fixed buffer: truncate to
/// `buf.len() - 1` bytes; the rest stays zero (C memset + snprintf leaves
/// the post-NUL bytes zero). Byte-level, like C.
fn copy_trunc(buf: &mut [u8], src: &[u8]) {
    let n = src.len().min(buf.len() - 1);
    buf[..n].copy_from_slice(&src[..n]);
}

/// `enum osd_position` from the atomic's i32 (all writers range-check, so
/// only 0/1 occur; the default arm is defensive).
fn osd_pos_from_i32(v: i32) -> OsdPosition {
    match v {
        1 => OsdPosition::Bottom,
        _ => OsdPosition::Top,
    }
}

/// `enum stream_scale` from the atomic's i32 (defensive default arm).
fn scale_from_i32(v: i32) -> StreamScale {
    match v {
        1 => StreamScale::Integer,
        _ => StreamScale::Fit,
    }
}

/// C: function-local `static bool prev_dedup_active` in
/// `publish_ipc_stats`.
static PREV_DEDUP_ACTIVE: AtomicBool = AtomicBool::new(false);

/// C: `publish_ipc_stats`. The C `sink` parameter is subsumed by the
/// global-sink design (`output.rs`); the only call site always passes the
/// one global sink, so the snapshot is always taken and gated on
/// `path[0]` exactly like C.
#[allow(clippy::too_many_arguments)]
pub fn publish_ipc_stats(
    have_signal: bool,
    streaming: bool,
    sig: &VideoSignal,
    in_w: u32,
    in_h: u32,
    out_w: u32,
    out_h: u32,
    fps: f64,
    frames: u64,
    video: &Video,
    audio: &AudioStream,
) {
    // Gather the cross-module inputs (C reads them from globals under
    // g_v4l2_lock / g_framegen_lock; see the module docs for the Rust
    // locking deviations), then build and publish the snapshot.
    let sink = v4l2_sink_state();
    let cfg = *FG_CONFIG.lock().unwrap_or_else(|e| e.into_inner());
    let fgst = with_framegen(|fg| fg.map(|f| f.get_stats()).unwrap_or_default());
    let st = build_stats(
        have_signal,
        streaming,
        sig,
        in_w,
        in_h,
        out_w,
        out_h,
        fps,
        frames,
        video,
        audio,
        &sink,
        preview_dropped(),
        preview_taken_age_us(),
        &cfg,
        &fgst,
    );
    ipc_publish_stats(&st);
}

/// C: the body of `publish_ipc_stats`, with every cross-module input
/// passed explicitly so the whole stats contract is differentially
/// testable (see [`build_stats_for_test`]).
#[allow(clippy::too_many_arguments)]
// The field-by-field assignments after `Stats::default()` mirror C's
// `memset(&st, 0, sizeof(st))` followed by individual field writes —
// kept sequential for 1:1 diffability against the C source.
#[allow(clippy::field_reassign_with_default)]
fn build_stats(
    have_signal: bool,
    streaming: bool,
    sig: &VideoSignal,
    in_w: u32,
    in_h: u32,
    out_w: u32,
    out_h: u32,
    fps: f64,
    frames: u64,
    video: &Video,
    audio: &AudioStream,
    sink: &V4l2SinkState,
    p_dropped: u64,
    frame_age_us: u64,
    cfg: &FgConfig,
    fgst: &FgStats,
) -> Stats {
    let mut st = Stats::default(); // C: memset(&st, 0, sizeof(st))
    st.timestamp_ms = now_ms();
    st.headless = HEADLESS.load(Ordering::Relaxed);
    st.signal_locked = have_signal;
    st.streaming = streaming && have_signal;
    st.width = in_w;
    st.height = in_h;
    st.interlaced = sig.interlaced;
    st.rate_x100 = sig.frame_rate_x100;
    st.pixel_clock_khz = sig.pixel_clock_khz;
    st.output_width = out_w;
    st.output_height = out_h;
    st.fps = fps;
    st.frames = frames;
    st.preview_dropped = p_dropped;
    st.frame_age_us = frame_age_us;
    st.ring_buffers = video.num_buffers;
    st.ring_channels = video.num_channels;
    copy_trunc(
        &mut st.audio_layout,
        audio_channel_mode_name(audio_channel_mode_get()).as_bytes(),
    );
    st.audio_out_channels = audio.playback.channels;

    if audio.streaming {
        if audio.bt_playing {
            copy_trunc(&mut st.audio_state, b"bitstream");
            // C: snprintf(label, size, "%.24s -> %s", name, layout)
            let name = audio_bitstream_osd_name(audio.bitstream);
            let layout = audio_channel_layout_name(if audio.playback.channels != 0 {
                audio.playback.channels
            } else {
                2
            });
            let mut full = Vec::new();
            full.extend_from_slice(&name.as_bytes()[..name.len().min(24)]);
            full.extend_from_slice(b" -> ");
            full.extend_from_slice(layout.as_bytes());
            copy_trunc(&mut st.audio_label, &full);
        } else if audio.audio_output_muted() {
            copy_trunc(&mut st.audio_state, b"muted");
            // C: snprintf(label, size, "%.24s (Muted)", name)
            let name = if audio.non_pcm || !audio.lpcm_verified {
                audio_bitstream_osd_name(audio.bitstream)
            } else {
                "Audio"
            };
            let mut full = Vec::new();
            full.extend_from_slice(&name.as_bytes()[..name.len().min(24)]);
            full.extend_from_slice(b" (Muted)");
            copy_trunc(&mut st.audio_label, &full);
        } else {
            copy_trunc(&mut st.audio_state, b"lpcm");
            // C: snprintf(label, size, "L-PCM %ukHz %s", (rate+500)/1000, layout)
            let layout = audio_channel_layout_name(if audio.playback.channels != 0 {
                audio.playback.channels
            } else {
                2
            });
            let full = format!("L-PCM {}kHz {}", (audio.format_rate + 500) / 1000, layout);
            copy_trunc(&mut st.audio_label, full.as_bytes());
        }
        st.audio_rate = audio.format_rate;
        st.audio_channels = audio.format_channels;
        st.audio_bits = audio.format_bits;
    } else {
        copy_trunc(&mut st.audio_state, b"none");
        copy_trunc(&mut st.audio_label, b"No HDMI audio");
    }

    st.audio_gain = audio_gain();
    st.audio_muted = AUDIO_MUTE_FLAG.load(Ordering::Relaxed) != 0;

    // C: pthread_mutex_lock(&g_v4l2_lock); if (sink->path[0]) { ... }
    if !sink.path.is_empty() {
        // C: snprintf(st.v4l2_path, size, "%.63s", sink->path)
        copy_trunc(
            &mut st.v4l2_path,
            &sink.path.as_bytes()[..sink.path.len().min(63)],
        );
        st.v4l2_configured = sink.configured;
        st.v4l2_width = sink.width;
        st.v4l2_height = sink.height;
        st.v4l2_frames = sink.frames;
        st.v4l2_dropped = sink.dropped;
    }

    st.osd_enabled = OSD_ENABLED.load(Ordering::Relaxed);
    // C: snprintf(st.osd_position, size, "%.15s", osd_pos_name(g_osd_pos))
    let pos_name = osd_pos_name(osd_pos_from_i32(OSD_POS.load(Ordering::Relaxed)));
    copy_trunc(
        &mut st.osd_position,
        &pos_name.as_bytes()[..pos_name.len().min(15)],
    );
    // C: snprintf(st.aspect, size, "%.11s", aspect_name(g_aspect))
    let aspect = aspect_name(aspect_from_i32(ASPECT.load(Ordering::Relaxed)));
    copy_trunc(&mut st.aspect, &aspect.as_bytes()[..aspect.len().min(11)]);
    copy_trunc(
        &mut st.scale,
        scale_name(scale_from_i32(SCALE_MODE.load(Ordering::Relaxed))).as_bytes(),
    );
    st.vsync = VSYNC.load(Ordering::Relaxed);
    st.fullscreen = FULLSCREEN.load(Ordering::Relaxed);
    st.led_r = LED_R.load(Ordering::Relaxed);
    st.led_g = LED_G.load(Ordering::Relaxed);
    st.led_b = LED_B.load(Ordering::Relaxed);

    // lsfg-vk frame generation telemetry. C holds g_framegen_lock across
    // the config reads and the stats copy; the caller gathered them
    // sequentially (documented two-mutex deviation).
    copy_trunc(&mut st.framegen_mode, mode_name(cfg.mode).as_bytes());
    st.framegen_multiplier = if fgst.multiplier > 1 {
        fgst.multiplier
    } else {
        clamp_multiplier(cfg.multiplier)
    };
    st.framegen_flow_scale = cfg.flow_scale;
    st.framegen_perf_mode = cfg.perf_mode;
    st.framegen_low_latency = cfg.low_latency;
    st.framegen_present_fps = fgst.present_fps;
    st.framegen_output_fps = fgst.output_fps;
    st.framegen_unique_fps = fgst.unique_fps;
    st.framegen_raw_fps = fgst.raw_fps;
    st.framegen_layer_found = fgst.layer_found;
    st.framegen_dll_found = fgst.dll_found;
    st.framegen_vulkan_active = fgst.vulkan_active;
    st.framegen_native_backend = fgst.native_backend;
    st.framegen_dedup_active = fgst.deduplicator_active;
    if fgst.deduplicator_active && fgst.unique_fps > 0.5 {
        st.framegen_present_fps = fgst.unique_fps;
        if fgst.layer_found && (fgst.dll_found || fgst.native_backend) && fgst.vulkan_active {
            st.framegen_output_fps = fgst.unique_fps * st.framegen_multiplier as f64;
        }
    }
    if PREV_DEDUP_ACTIVE.swap(st.framegen_dedup_active, Ordering::Relaxed)
        != st.framegen_dedup_active
    {
        framegen_sync_pacer();
    }
    // C: snprintf(st.framegen_dll_path, size, "%.159s", fgst.dll_path)
    copy_trunc(
        &mut st.framegen_dll_path,
        &fgst.dll_path.as_bytes()[..fgst.dll_path.len().min(159)],
    );

    st
}

/// Test hook exposing [`build_stats`] with injected inputs (mirrors the
/// `*_for_test` pattern used across the streamer modules).
#[doc(hidden)]
#[allow(clippy::too_many_arguments)]
pub fn build_stats_for_test(
    have_signal: bool,
    streaming: bool,
    sig: &VideoSignal,
    in_w: u32,
    in_h: u32,
    out_w: u32,
    out_h: u32,
    fps: f64,
    frames: u64,
    video: &Video,
    audio: &AudioStream,
    sink: &V4l2SinkState,
    p_dropped: u64,
    frame_age_us: u64,
    cfg: &FgConfig,
    fgst: &FgStats,
) -> Stats {
    build_stats(
        have_signal,
        streaming,
        sig,
        in_w,
        in_h,
        out_w,
        out_h,
        fps,
        frames,
        video,
        audio,
        sink,
        p_dropped,
        frame_age_us,
        cfg,
        fgst,
    )
}

/// C: `hdr_apply` — map the DRM InfoFrame to a tonemapping mode. Cheap
/// when nothing changed: `hdr_set_mode` only rebuilds the 256-entry table
/// on a real change (C comment). All C call sites pass a non-NULL `sig`,
/// so the Rust port takes a reference and drops C's defensive NULL checks.
pub fn hdr_apply(sig: &VideoSignal, have_signal: bool) {
    let mut hdr_type = HdrType::Sdr;

    if HDR_ENABLED.load(Ordering::Relaxed) && have_signal && sig.hdr_present {
        if sig.eotf == 2 {
            hdr_type = HdrType::Pq;
        } else if sig.eotf == 3 {
            hdr_type = HdrType::Hlg;
        }
    }

    let exposure = if HDR_ENABLED.load(Ordering::Relaxed) {
        // C: powf(2.0f, g_hdr_exposure_ev)
        unsafe { powf(2.0, hdr_exposure_ev()) }
    } else {
        1.0
    };
    hdr_set_mode(hdr_type, exposure);

    if hdr_type as i32 != HDR_ANNOUNCED.load(Ordering::Relaxed) {
        HDR_ANNOUNCED.store(hdr_type as i32, Ordering::Relaxed);
        if hdr_type == HdrType::Sdr {
            println!(
                "[HDR] SDR{}",
                if have_signal && sig.hdr_present && !HDR_ENABLED.load(Ordering::Relaxed) {
                    " (HDR signal, tonemap bypassed)"
                } else {
                    ""
                }
            );
        } else {
            println!(
                "[HDR] {} (MaxCLL {}, MaxFALL {})",
                hdr_label(),
                sig.max_cll,
                sig.max_fall
            );
        }
        let _ = std::io::stdout().flush();
    }
}

/// C: `apply_ipc_command` — apply one queued control command. Runs on the
/// render thread: every value it touches is either render-thread-only or a
/// relaxed atomic polled by the LED and audio workers (C comment).
///
/// The C `sink` parameter is subsumed by the global-sink design
/// (`output.rs`); `bar0` is `None` where C passes NULL, and `window` may
/// be null exactly where C checks it.
///
/// # Safety
/// `window` must be null or a live SDL window owned by the render thread.
pub unsafe fn apply_ipc_command(
    cmd: &IpcCmd,
    bar0: Option<Bar0>,
    window: *mut SDL_Window,
    out_w: u32,
    out_h: u32,
    sig: &VideoSignal,
    have_signal: bool,
) {
    match cmd.kind {
        GC573_IPC_CMD_LED_SET => {
            LED_R.store(cmd.a as u8, Ordering::Relaxed);
            LED_G.store(cmd.b as u8, Ordering::Relaxed);
            LED_B.store(cmd.c as u8, Ordering::Relaxed);
            led_publish_rgb();
            led_mode_set(StreamLedMode::Static);
            println!(
                "[IPC] LED colour #{:02x}{:02x}{:02x}",
                LED_R.load(Ordering::Relaxed),
                LED_G.load(Ordering::Relaxed),
                LED_B.load(Ordering::Relaxed)
            );
        }
        GC573_IPC_CMD_LED_MODE => {
            match cmd.a {
                GC573_IPC_LED_WAVE => led_mode_set(StreamLedMode::Wave),
                GC573_IPC_LED_RAINBOW => led_mode_set(StreamLedMode::Rainbow),
                GC573_IPC_LED_OFF => {
                    LED_R.store(0, Ordering::Relaxed);
                    LED_G.store(0, Ordering::Relaxed);
                    LED_B.store(0, Ordering::Relaxed);
                    led_publish_rgb();
                    led_mode_set(StreamLedMode::Static);
                }
                _ => led_mode_set(StreamLedMode::Static),
            }
            println!("[IPC] LED mode: {}", cmd.a);
        }
        GC573_IPC_CMD_AUDIO_GAIN => {
            super::AUDIO_GAIN_BITS.store(float_to_bits(cmd.f), Ordering::Relaxed);
            if cmd.f > 0.0 {
                AUDIO_MUTE_FLAG.store(0, Ordering::Relaxed);
            }
            STATS_DIRTY.store(true, Ordering::Relaxed);
            osd_card_invalidate();
            // C: (int)(cmd->f * 100.0f + 0.5f) — f32 arithmetic.
            println!("[IPC] Audio gain: {}%", (cmd.f * 100.0 + 0.5) as i32);
        }
        GC573_IPC_CMD_AUDIO_MUTE => {
            AUDIO_MUTE_FLAG.store(if cmd.a != 0 { 1 } else { 0 }, Ordering::Relaxed);
            STATS_DIRTY.store(true, Ordering::Relaxed);
            osd_card_invalidate();
            println!(
                "[IPC] Audio mute: {}",
                if cmd.a != 0 { "on" } else { "off" }
            );
        }
        GC573_IPC_CMD_AUDIO_CHANNELS => {
            let mode_str = c_buf_str(&cmd.mode);
            match audio_channel_mode_parse(mode_str) {
                None => {
                    println!("[IPC] Audio layout: unknown mode '{}'", mode_str);
                }
                Some(mode) => {
                    audio_channel_mode_set(mode);
                    // The format poll re-opens the device; DMA and video
                    // are untouched (C comment).
                    audio_bump_layout_seq();
                    println!(
                        "[IPC] Audio layout: {}",
                        audio_channel_mode_name(audio_channel_mode_get())
                    );
                }
            }
        }
        GC573_IPC_CMD_OSD_ENABLE => {
            OSD_ENABLED.store(cmd.a != 0, Ordering::Relaxed);
            STATS_HOVER_ACTION.store(super::osd_action::NONE, Ordering::Relaxed);
            STATS_DIRTY.store(true, Ordering::Relaxed);
            osd_card_invalidate();
            if !window.is_null() {
                quicknav_sync_cursor();
            }
            println!(
                "[IPC] OSD overlay: {}",
                if OSD_ENABLED.load(Ordering::Relaxed) {
                    "on"
                } else {
                    "off"
                }
            );
        }
        GC573_IPC_CMD_OSD_POSITION => {
            if cmd.a >= 0 && cmd.a < OSD_POS_COUNT {
                OSD_POS.store(cmd.a, Ordering::Relaxed);
            }
            osd_position_changed();
            println!(
                "[IPC] OSD position: {}",
                osd_pos_name(osd_pos_from_i32(OSD_POS.load(Ordering::Relaxed)))
            );
        }
        GC573_IPC_CMD_OSD_CARDS => {
            let mut spec = [0u8; 1024];
            let mut active: i32 = -1;
            ipc_copy_osd_cards(&mut spec, &mut active);
            // SAFETY: `spec` is a live, NUL-terminated buffer (zero-init +
            // copy_trunc inside ipc_copy_osd_cards).
            unsafe { osd_set_cards(spec.as_ptr() as *const c_char, active) };
            println!("[IPC] OSD cards updated (active={})", active);
        }
        GC573_IPC_CMD_RECORD_STATE => {
            RECORDING_FLAG.store(if cmd.a != 0 { 1 } else { 0 }, Ordering::Relaxed);
            osd_card_invalidate();
            println!("[IPC] Recording: {}", if cmd.a != 0 { "on" } else { "off" });
        }
        GC573_IPC_CMD_OSD_MODE => {
            if cmd.a >= 0 && cmd.a <= OsdMode::Card as i32 {
                OSD_MODE.store(cmd.a, Ordering::Relaxed);
                osd_card_invalidate();
            }
            println!("[IPC] OSD mode: {}", cmd.a);
        }
        GC573_IPC_CMD_QUICKNAV_TOGGLE => {
            if quicknav_is_active() {
                quicknav_hide();
                toast_trigger(b"Quick Nav: Off\0".as_ptr() as *const c_char);
            } else {
                quicknav_force();
                toast_trigger(b"Quick Nav: On\0".as_ptr() as *const c_char);
            }
        }
        GC573_IPC_CMD_ASPECT => {
            if cmd.a >= 0 && cmd.a < STREAM_ASPECT_COUNT {
                ASPECT.store(cmd.a, Ordering::Relaxed);
            }
            println!(
                "[IPC] Aspect: {}",
                aspect_name(aspect_from_i32(ASPECT.load(Ordering::Relaxed)))
            );
        }
        GC573_IPC_CMD_MODE => {
            if cmd.path[0] != 0 {
                // C: strtoul(cmd->path, NULL, 0)
                let new_pwid = unsafe {
                    libc::strtoul(cmd.path.as_ptr() as *const c_char, std::ptr::null_mut(), 0)
                } as u64;
                if new_pwid != PARENT_WINID.load(Ordering::Relaxed) {
                    PARENT_WINID.store(new_pwid, Ordering::Relaxed);
                    EMBED_LAST_W.store(0, Ordering::Relaxed);
                    EMBED_LAST_H.store(0, Ordering::Relaxed);
                    if !HEADLESS.load(Ordering::Relaxed) && cmd.a == GC573_IPC_MODE_GAMING {
                        PRESENT_REBUILD.store(true, Ordering::Relaxed);
                    }
                }
            }
            // Applied by the render loop at the top of the next iteration.
            MODE_REQUEST.store(cmd.a, Ordering::Release);
            println!(
                "[IPC] Mode request: {} (parent=0x{:x})",
                if cmd.a == GC573_IPC_MODE_GAMING {
                    "gaming"
                } else {
                    "headless"
                },
                PARENT_WINID.load(Ordering::Relaxed)
            );
        }
        GC573_IPC_CMD_HDR => {
            HDR_ENABLED.store(cmd.a != 0, Ordering::Relaxed);
            if (-2.0..=2.0).contains(&cmd.f) {
                set_hdr_exposure_ev(cmd.f);
            }
            hdr_apply(sig, have_signal);
            println!(
                "[IPC] HDR: {}, exposure {:+.1} EV",
                if HDR_ENABLED.load(Ordering::Relaxed) {
                    "auto"
                } else {
                    "bypass"
                },
                hdr_exposure_ev() as f64
            );
        }
        GC573_IPC_CMD_HDR_EV => {
            if (-2.0..=2.0).contains(&cmd.f) {
                set_hdr_exposure_ev(cmd.f);
            }
            hdr_apply(sig, have_signal);
            println!("[IPC] HDR exposure: {:+.1} EV", hdr_exposure_ev() as f64);
        }
        GC573_IPC_CMD_TOAST => {
            toast_trigger(cmd.path.as_ptr() as *const c_char);
            println!("[IPC] Toast: '{}'", c_buf_str(&cmd.path));
        }
        GC573_IPC_CMD_EDID => {
            if let Some(bar0) = bar0 {
                let path = c_buf_str(&cmd.path);
                let ret = program_edid_by_name(bar0, Some(path), None);
                if ret == 0 {
                    let _ = enable_source(bar0);
                    println!("[IPC] EDID profile set: {}", path);
                } else {
                    pr_warn!("IPC EDID profile set '{}' failed: {}", path, ret);
                }
            }
        }
        GC573_IPC_CMD_HOTPLUG => {
            if let Some(bar0) = bar0 {
                let _ = pulse_hpd(bar0);
                println!("[IPC] HDMI HPD pulsed (source resync)");
            }
        }
        GC573_IPC_CMD_SCALE => {
            SCALE_MODE.store(
                if cmd.a != 0 {
                    StreamScale::Integer as i32
                } else {
                    StreamScale::Fit as i32
                },
                Ordering::Relaxed,
            );
            // The texture is updated by render_frame() via g_scale_applied
            // (C comment).
            println!(
                "[IPC] Scaling: {}",
                scale_name(scale_from_i32(SCALE_MODE.load(Ordering::Relaxed)))
            );
        }
        GC573_IPC_CMD_FRAMEGEN => {
            let cfg = *FG_CONFIG.lock().unwrap_or_else(|e| e.into_inner());
            let mut mode = cfg.mode;
            let mut mult = clamp_multiplier(cfg.multiplier);
            let mut flow = cfg.flow_scale;
            let mut perf = cfg.perf_mode;
            let mut low_latency = cfg.low_latency;
            let mut settings_changed = false;

            if cmd.a >= 0 && cmd.a <= EVERLIVE_FG_30_TO_60 {
                mode = cmd.a;
            }
            if cmd.d >= 2 && cmd.d <= 4 && cmd.d != mult {
                mult = cmd.d;
                settings_changed = true;
            }
            // C has an empty `if (cmd->mode[0])` block here ("Only LSFG
            // backend is supported on dev; ignore legacy native requests")
            // — a no-op kept as a comment for fidelity.
            if cmd.f >= 0.5 && cmd.f <= 1.0 && cmd.f != flow {
                flow = cmd.f;
                settings_changed = true;
            }
            if cmd.b >= 0 && (cmd.b != 0) != perf {
                perf = cmd.b != 0;
                settings_changed = true;
            }
            if cmd.c >= 0 && (cmd.c != 0) != low_latency {
                low_latency = cmd.c != 0;
                settings_changed = true;
            }

            let mut native_backend = cfg.native_backend;
            if cmd.mode[0] != 0 {
                let next_native = c_buf_eq(&cmd.mode, "native");
                if next_native != native_backend {
                    native_backend = next_native;
                    settings_changed = true;
                }
            }
            if mode != cfg.mode {
                // A mode change retries Vulkan or switches to OpenGL.
                FG_FALLBACK.store(false, Ordering::Relaxed);
                PRESENT_REBUILD.store(true, Ordering::Relaxed);
            }
            // Swapchain/layer settings only take effect on a fresh Vulkan
            // instance (C comment).
            if settings_changed && mode != EVERLIVE_FG_OFF {
                PRESENT_REBUILD.store(true, Ordering::Relaxed);
            }

            {
                let mut cfgw = FG_CONFIG.lock().unwrap_or_else(|e| e.into_inner());
                cfgw.mode = mode;
                cfgw.multiplier = mult;
                cfgw.native_backend = native_backend;
                cfgw.flow_scale = flow;
                cfgw.perf_mode = perf;
                cfgw.low_latency = low_latency;
            }

            framegen_apply_config();
            STATS_DIRTY.store(true, Ordering::Relaxed);
            osd_card_invalidate();
            println!(
                "[IPC] Frame generation: {} {}x ({}, flow {}%, perf {}, low-latency {})",
                framegen_mode_name(mode),
                mult,
                if native_backend { "native" } else { "lsfg" },
                (flow * 100.0 + 0.5) as i32,
                if perf { "on" } else { "off" },
                if low_latency { "on" } else { "off" }
            );
        }
        GC573_IPC_CMD_V4L2 => {
            let path: &str = if cmd.path[0] != 0 {
                c_buf_str(&cmd.path)
            } else {
                DEFAULT_V4L2_DEVICE
            };

            if cmd.a != 0 {
                let st = v4l2_sink_state();
                if st.fd_open && st.path == path {
                    println!("[V4L2] Live attach ignored: {} already active", path);
                } else {
                    v4l2_pump_stop();
                    // open() memsets the sink, so drop an old fd first
                    // (C comment).
                    if st.fd_open || !st.path.is_empty() {
                        v4l2_sink_close_guarded();
                    }
                    if v4l2_sink_open_guarded(path) < 0 {
                        pr_warn!("V4L2 live attach failed: {}", path);
                    } else {
                        println!("[V4L2] Live attach to {}", path);
                        // Negotiate immediately when a signal is already
                        // locked, so the very next frame reaches OBS
                        // instead of the first frame after the writer's own
                        // retry interval (C comment).
                        if have_signal && out_w != 0 && out_h != 0 {
                            let _ = v4l2_sink_configure_guarded(out_w, out_h, Some(sig));
                        }
                    }
                }
            } else {
                let st = v4l2_sink_state();
                if !st.fd_open && st.path.is_empty() {
                    println!("[V4L2] Live detach ignored: no sink attached");
                } else {
                    v4l2_pump_stop();
                    v4l2_sink_close_guarded();
                    println!("[V4L2] Live detach");
                }
            }
        }
        _ => {}
    }
    let _ = std::io::stdout().flush();
}
