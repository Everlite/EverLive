//! Port of `tools/opengc573-userd/src/gc573_streamer_audio.c`.
//!
//! HDMI audio streaming: IT6805 format poll, DMA capture drain, IEC 61937
//! bitstream detection/decode (FFmpeg), LPCM verification windows, SDL
//! audio device playback with swresample drift compensation, ITU-R BS.775
//! downmix, remote gain with click-free ramp, and the dedicated worker
//! thread.
//!
//! Deviations from C (deliberate, documented):
//! - Rust `Audio` DMA methods take `ctx: &Gc573VfioCtx` (C reads
//!   `dma->vfio` implicitly); [`AudioStream`] stores a raw ctx pointer
//!   that the main loop sets once after VFIO init ([`AudioStream::set_ctx`]),
//!   mirroring the implicit `dma->vfio` lifetime the C worker relies on.
//! - C passes `void *` buffers through the queue path; Rust uses raw
//!   parts (`*const u8, usize`) with the invariant documented on
//!   [`parts_to_slice`]: incoming buffers are only read, never mutated,
//!   by the callee chain.
//! - Main-thread readers (`audio_log_tick`, `audio_osd_text`,
//!   `audio_output_muted`) take `as->lock` briefly; C reads the same
//!   fields lock-free (benign races). Strictly stronger, output
//!   identical. Private `*_unlocked` variants serve callers that
//!   already hold the lock (no recursive locking).
//! - `audio_osd_text` returns a `String` instead of writing into a
//!   caller buffer; the text is byte-identical.
//! - C's main loop mallocs `playback.scratch` / `bitstream_buf`;
//!   [`AudioStream::new`] allocates them eagerly (allocation failure
//!   aborts instead of returning -ENOMEM) and [`AudioStream::alloc_buffers`]
//!   re-allocates after [`AudioStream::audio_cleanup`], mirroring the C
//!   setup sequence.

use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, Ordering};
use std::sync::{Mutex, MutexGuard};

use libc::{c_int, c_void};

use everlive_core::audio_tap::{audio_tap_set_format, audio_tap_write};
use everlive_core::Bar0;

use crate::audio::Audio;
use crate::bitstream::sys as ff; // FFmpeg FFI (avutil/avcodec/swresample)
use crate::bitstream::{
    has_preamble, unpack_iec_words, BitstreamCodec, BitstreamDecoder, WordAlign,
};
use crate::it6805::{self, AudioFormat};
use crate::vfio::Gc573VfioCtx;

use super::sdl_ffi::{
    sdl_audio_driver_string, sdl_error_string, SDL_AudioDeviceID, SDL_AudioSpec, SDL_Window,
    AUDIO_S16LSB, AUDIO_S32LSB, SDL_AUDIO_ALLOW_SAMPLES_CHANGE,
};
use super::{float_from_bits, float_to_bits};

// libm rounding functions used by the C code (lrintf/lrint); the libc
// crate does not expose them, so declare them here. glibc keeps them
// in libm.
#[link(name = "m")]
extern "C" {
    fn lrintf(x: f32) -> libc::c_long;
    fn lrint(x: f64) -> libc::c_long;
}

// ---------------------------------------------------------------------------
// Constants (gc573_streamer_internal.h, verbatim)
// ---------------------------------------------------------------------------

pub const AUDIO_IT6805_POLL_MS: u64 = 100;
pub const AUDIO_DMA_POLL_MS: u64 = 5;
pub const AUDIO_QUEUE_LIMIT_MS: u64 = 200;
pub const AUDIO_CUSHION_MS: u64 = 60;
pub const AUDIO_LOST_STOP_MS: u64 = 1000;
pub const AUDIO_FORMAT_WAIT_MS: u64 = 3000;
pub const AUDIO_RETRY_MS: u64 = 2000;
pub const AUDIO_SCRATCH_BYTES: usize = 32768;
pub const AUDIO_BITSTREAM_BYTES: usize = 16384;
pub const AUDIO_LPCM_CONFIRM_BLOCKS: u32 = 40;
pub const AUDIO_LPCM_START_BLOCKS: u32 = 4;
const AUDIO_GAIN_RAMP_MS: u64 = 20;
const AUDIO_GAIN_MAX: f32 = 1.5;
const AUDIO_GAIN_SCRATCH: usize = 65536;

const SWR_FLAG_RESAMPLE: i64 = 1;
const AV_SAMPLE_FMT_S16: c_int = 1;
const AV_SAMPLE_FMT_S32: c_int = 2;

// ---------------------------------------------------------------------------
// Channel mode (C: enum audio_channel_mode + static g_audio_channel_mode,
// static uint32_t g_audio_layout_seq)
// ---------------------------------------------------------------------------

pub const AUDIO_CHANNELS_AUTO: i32 = 0;
pub const AUDIO_CHANNELS_STEREO: i32 = 1;
pub const AUDIO_CHANNELS_5_1: i32 = 2;
pub const AUDIO_CHANNELS_7_1: i32 = 3;

static G_AUDIO_CHANNEL_MODE: AtomicI32 = AtomicI32::new(AUDIO_CHANNELS_AUTO);
static G_AUDIO_LAYOUT_SEQ: AtomicU32 = AtomicU32::new(0);

/// C: `audio_channel_mode_get` (__ATOMIC_RELAXED load).
pub fn audio_channel_mode_get() -> i32 {
    G_AUDIO_CHANNEL_MODE.load(Ordering::Relaxed)
}

/// C: `audio_channel_mode_set` (__ATOMIC_RELAXED store).
pub fn audio_channel_mode_set(mode: i32) {
    G_AUDIO_CHANNEL_MODE.store(mode, Ordering::Relaxed);
}

/// C: `audio_channel_mode_name`.
pub fn audio_channel_mode_name(mode: i32) -> &'static str {
    match mode {
        AUDIO_CHANNELS_STEREO => "stereo",
        AUDIO_CHANNELS_5_1 => "5.1",
        AUDIO_CHANNELS_7_1 => "7.1",
        _ => "auto",
    }
}

/// C: `audio_channel_mode_parse` — returns None on failure (C returns
/// false and leaves `*out` untouched; empty/NULL value fails).
pub fn audio_channel_mode_parse(value: &str) -> Option<i32> {
    if value.is_empty() {
        return None;
    }
    if value.eq_ignore_ascii_case("auto") || value.eq_ignore_ascii_case("source") {
        return Some(AUDIO_CHANNELS_AUTO);
    }
    if value.eq_ignore_ascii_case("stereo")
        || value.eq_ignore_ascii_case("2")
        || value.eq_ignore_ascii_case("2.0")
    {
        return Some(AUDIO_CHANNELS_STEREO);
    }
    if value.eq_ignore_ascii_case("5.1") || value.eq_ignore_ascii_case("6") {
        return Some(AUDIO_CHANNELS_5_1);
    }
    if value.eq_ignore_ascii_case("7.1") || value.eq_ignore_ascii_case("8") {
        return Some(AUDIO_CHANNELS_7_1);
    }
    None
}

/// C: `audio_output_channels` — channels the playback device should be
/// opened with; "auto" follows the source but never goes below stereo.
pub fn audio_output_channels(source_channels: u32) -> u32 {
    match audio_channel_mode_get() {
        AUDIO_CHANNELS_STEREO => 2,
        AUDIO_CHANNELS_5_1 => 6,
        AUDIO_CHANNELS_7_1 => 8,
        _ => {
            if source_channels >= 6 {
                source_channels
            } else {
                2
            }
        }
    }
}

/// C: `audio_channel_layout_name`.
pub fn audio_channel_layout_name(channels: u32) -> &'static str {
    match channels {
        6 => "5.1",
        8 => "7.1",
        _ => "Stereo",
    }
}

/// C: `audio_bump_layout_seq` (__atomic_add_fetch, returns the new value).
pub fn audio_bump_layout_seq() -> u32 {
    G_AUDIO_LAYOUT_SEQ
        .fetch_add(1, Ordering::Release)
        .wrapping_add(1)
}

fn audio_layout_seq_load() -> u32 {
    G_AUDIO_LAYOUT_SEQ.load(Ordering::Acquire)
}

// ---------------------------------------------------------------------------
// Bitstream kind (C: enum audio_bitstream_kind — distinct from the
// decoder's gc573_bitstream_codec)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum AudioBitstreamKind {
    None,
    Ac3,
    Dts,
    Other,
}

/// C: `audio_bitstream_name`.
pub fn audio_bitstream_name(kind: AudioBitstreamKind) -> &'static str {
    match kind {
        AudioBitstreamKind::Ac3 => "Dolby Digital AC-3 (5.1)",
        AudioBitstreamKind::Dts => "DTS (5.1)",
        AudioBitstreamKind::Other => "unknown compressed stream",
        AudioBitstreamKind::None => "non-PCM",
    }
}

/// C: `audio_bitstream_osd_name`.
pub fn audio_bitstream_osd_name(kind: AudioBitstreamKind) -> &'static str {
    match kind {
        AudioBitstreamKind::Ac3 => "Dolby Digital",
        AudioBitstreamKind::Dts => "DTS",
        _ => "Bitstream",
    }
}

/// C: `audio_bitstream_codec_for_kind`.
fn audio_bitstream_codec_for_kind(kind: AudioBitstreamKind) -> BitstreamCodec {
    match kind {
        AudioBitstreamKind::Ac3 => BitstreamCodec::Ac3,
        AudioBitstreamKind::Dts => BitstreamCodec::Dts,
        _ => BitstreamCodec::None,
    }
}

// ---------------------------------------------------------------------------
// Remote gain globals (C: uint32_t g_audio_gain_bits = 0x3F800000u,
// int g_audio_mute_flag — defined in gc573_user_streamer.c; aliases the
// shared streamer/mod.rs atomics so hotkey, IPC, OSD, and playback share
// one source of truth).
// ---------------------------------------------------------------------------

use super::{AUDIO_GAIN_BITS as G_AUDIO_GAIN_BITS, AUDIO_MUTE_FLAG as G_AUDIO_MUTE_FLAG};

/// Current linear gain (C reads `g_audio_gain_bits` directly).
pub fn audio_gain_value() -> f32 {
    float_from_bits(G_AUDIO_GAIN_BITS.load(Ordering::Relaxed))
}

/// Current mute flag (C reads `g_audio_mute_flag` directly).
pub fn audio_mute_flag() -> bool {
    G_AUDIO_MUTE_FLAG.load(Ordering::Relaxed) != 0
}

/// C: `audio_hotkey_report`.
///
/// # Safety
/// `window` must be null or a live `SDL_Window` owned by the caller.
pub unsafe fn audio_hotkey_report(window: *mut SDL_Window) {
    let bits = G_AUDIO_GAIN_BITS.load(Ordering::Relaxed);
    let muted = G_AUDIO_MUTE_FLAG.load(Ordering::Relaxed) != 0;
    // C: (int)(float_from_bits(bits) * 100.0f + 0.5f) — f32 math, then
    // truncation toward zero.
    let percent = (float_from_bits(bits) * 100.0f32 + 0.5f32) as i32;

    println!(
        "[AUDIO] Volume: {}% {}",
        percent,
        if muted { "(Muted)" } else { "" }
    );
    use std::io::Write;
    let _ = std::io::stdout().flush();

    if !window.is_null() {
        let title = format!(
            "EverLive [USERSPACE VFIO] — Volume: {}%{}",
            percent,
            if muted { " (Muted)" } else { "" }
        );
        let c_title = std::ffi::CString::new(title).unwrap_or_default();
        // SAFETY: `window` is a live SDL_Window owned by the caller (null
        // checked above); CString outlives the call.
        unsafe { super::sdl_ffi::SDL_SetWindowTitle(window, c_title.as_ptr()) };
    }
}

/// C: `audio_hotkey_set_gain` — clamps to [0.0, 1.5]; turning volume up
/// automatically unmutes.
///
/// # Safety
/// `window` must be null or a live `SDL_Window` owned by the caller.
pub unsafe fn audio_hotkey_set_gain(delta: f32, window: *mut SDL_Window) {
    let bits = G_AUDIO_GAIN_BITS.load(Ordering::Relaxed);
    let mut gain = float_from_bits(bits) + delta;

    // C: two sequential ifs; clamp is identical incl. NaN/-0.0.
    gain = gain.clamp(0.0, AUDIO_GAIN_MAX);

    G_AUDIO_GAIN_BITS.store(float_to_bits(gain), Ordering::Relaxed);
    if delta > 0.0 {
        G_AUDIO_MUTE_FLAG.store(0, Ordering::Relaxed);
    }

    // SAFETY: `window` validity is this function's caller contract.
    unsafe { audio_hotkey_report(window) };
}

/// C: `audio_hotkey_toggle_mute`.
///
/// # Safety
/// `window` must be null or a live `SDL_Window` owned by the caller.
pub unsafe fn audio_hotkey_toggle_mute(window: *mut SDL_Window) {
    let muted = if G_AUDIO_MUTE_FLAG.load(Ordering::Relaxed) != 0 {
        0
    } else {
        1
    };
    G_AUDIO_MUTE_FLAG.store(muted, Ordering::Relaxed);
    // SAFETY: `window` validity is this function's caller contract.
    unsafe { audio_hotkey_report(window) };
}

// ---------------------------------------------------------------------------
// PCM sample helpers (C: audio_pcm_read/write/saturate)
// ---------------------------------------------------------------------------

/// C: `audio_pcm_read`. `sample_bytes <= 2` reads a little-endian i16;
/// larger reads S24_3LE left-aligned in the S32LSB playback sample
/// (C reads exactly three bytes even for a 4-byte carrier — preserved).
fn audio_pcm_read(sample: &[u8], sample_bytes: u32) -> i32 {
    if sample_bytes <= 2 {
        return i16::from_le_bytes([sample[0], sample[1]]) as i32;
    }
    // S24_3LE, left-aligned in the S32LSB playback sample.
    ((sample[0] as u32) << 8 | (sample[1] as u32) << 16 | (sample[2] as u32) << 24) as i32
}

/// C: `audio_pcm_write`.
fn audio_pcm_write(sample: &mut [u8], sample_bytes: u32, value: i32) {
    let v = value as u32;
    if sample_bytes <= 2 {
        sample[0] = (v & 0xff) as u8;
        sample[1] = ((v >> 8) & 0xff) as u8;
    } else {
        sample[0] = (v & 0xff) as u8;
        sample[1] = ((v >> 8) & 0xff) as u8;
        sample[2] = ((v >> 16) & 0xff) as u8;
        sample[3] = ((v >> 24) & 0xff) as u8;
    }
}

/// C: `audio_pcm_saturate`.
fn audio_pcm_saturate(value: i64, sample_bytes: u32) -> i32 {
    if sample_bytes <= 2 {
        if value > 32767 {
            return 32767;
        }
        if value < -32768 {
            return -32768;
        }
    } else {
        if value > 2147483647 {
            return 2147483647;
        }
        if value < -2147483648 {
            return -2147483648;
        }
    }
    value as i32
}

// ---------------------------------------------------------------------------
// BS.775 downmix / layout conversion (C: audio_convert_pcm)
// ---------------------------------------------------------------------------

// FPGA audio slot order (legacy kernel driver):
//   0=FL 1=FR 2=FC 3=LFE 4=SL 5=SR 6=RL 7=RR
const AUDIO_SLOT_FL: usize = 0;
const AUDIO_SLOT_FR: usize = 1;
const AUDIO_SLOT_FC: usize = 2;
const AUDIO_SLOT_SL: usize = 4;
const AUDIO_SLOT_SR: usize = 5;
const AUDIO_SLOT_RL: usize = 6;
const AUDIO_SLOT_RR: usize = 7;

/// Output channel -> DMA slot for a discrete 7.1 (8 channel) layout
/// (C: `audio_slot_71_to_dma`).
const AUDIO_SLOT_71_TO_DMA: [u32; 8] = [
    AUDIO_SLOT_FL as u32,
    AUDIO_SLOT_FR as u32,
    AUDIO_SLOT_FC as u32,
    3, // LFE
    AUDIO_SLOT_RL as u32,
    AUDIO_SLOT_RR as u32,
    AUDIO_SLOT_SL as u32,
    AUDIO_SLOT_SR as u32,
];

// ITU-R BS.775 downmix coefficients in Q15 (C: AUDIO_DM_*).
const AUDIO_DM_UNITY_Q15: i64 = 32768; // 1.0
const AUDIO_DM_MINUS3DB_Q15: i64 = 23170; // 0.7071
const AUDIO_DM_MINUS6DB_Q15: i64 = 16384; // 0.5
const AUDIO_DM_SHIFT: u32 = 15;

/// C: `audio_convert_pcm` — convert one DMA period into the playback
/// layout. `out_channels` is what the SDL device accepted: 2 uses the
/// BS.775 downmix for a 5.1/7.1 source, 6 and 8 keep the discrete
/// channels (rear pair remapped for 7.1). Missing source channels are
/// silenced. Integer math only, never allocates. Returns bytes written
/// to `dst`.
pub fn audio_convert_pcm(dma: &Audio, out_channels: u32, src: &[u8], dst: &mut [u8]) -> usize {
    let mut in_ch = dma.channels;
    if dma.dma_channels == 0 || dma.sample_bytes == 0 || in_ch == 0 {
        return 0;
    }
    if out_channels != 2 && out_channels != 6 && out_channels != 8 {
        return 0;
    }
    if in_ch > dma.dma_channels {
        in_ch = dma.dma_channels;
    }

    let sample_bytes = dma.sample_bytes as usize;
    let in_frame = dma.dma_channels as usize * sample_bytes;
    // S24_3LE is widened to the 4-byte S32LSB the SDL device expects.
    let out_sample_bytes = if dma.sample_bits > 16 { 4usize } else { 2usize };
    let out_frame = out_sample_bytes * out_channels as usize;
    let mut frames = src.len() / in_frame;
    if frames == 0 || out_frame == 0 {
        return 0;
    }

    // Never read past the caller's buffer, even for an upmix request.
    let max_frames = dst.len() / out_frame;
    if frames > max_frames {
        frames = max_frames;
    }
    let out_bytes = frames * out_frame;
    if out_bytes == 0 {
        return 0;
    }

    // Slot read helper: C reads `in_frame_ptr + slot * sample_bytes`
    // unconditionally in the downmix branch. For every reachable
    // configuration (dma_channels is 2 or 8 — see Audio::start) the
    // slots read are inside the frame; the bounds check only guards
    // against configurations the format validation excludes, where C
    // would read out of bounds. Returns 0 there (documented deviation).
    let read_slot = |frame: &[u8], slot: usize| -> i32 {
        let off = slot * sample_bytes;
        if off + sample_bytes <= frame.len() {
            audio_pcm_read(&frame[off..], dma.sample_bytes)
        } else {
            0
        }
    };

    for frame_idx in 0..frames {
        let in_off = frame_idx * in_frame;
        let out_off = frame_idx * out_frame;
        let frame = &src[in_off..in_off + in_frame];
        let out = &mut dst[out_off..out_off + out_frame];

        if out_channels == 2 && in_ch > 2 {
            // ITU-R BS.775: L/R + 0.7071 FC + 0.7071 surround; a second
            // (rear) pair adds at -6 dB; LFE is discarded.
            let mut left = read_slot(frame, AUDIO_SLOT_FL) as i64 * AUDIO_DM_UNITY_Q15;
            let mut right = read_slot(frame, AUDIO_SLOT_FR) as i64 * AUDIO_DM_UNITY_Q15;
            let center = read_slot(frame, AUDIO_SLOT_FC) as i64;
            let side_left = read_slot(frame, AUDIO_SLOT_SL) as i64;
            let side_right = read_slot(frame, AUDIO_SLOT_SR) as i64;

            left += center * AUDIO_DM_MINUS3DB_Q15;
            right += center * AUDIO_DM_MINUS3DB_Q15;
            left += side_left * AUDIO_DM_MINUS3DB_Q15;
            right += side_right * AUDIO_DM_MINUS3DB_Q15;

            if in_ch >= 8 {
                left += read_slot(frame, AUDIO_SLOT_RL) as i64 * AUDIO_DM_MINUS6DB_Q15;
                right += read_slot(frame, AUDIO_SLOT_RR) as i64 * AUDIO_DM_MINUS6DB_Q15;
            }

            audio_pcm_write(
                &mut out[0..],
                out_sample_bytes as u32,
                audio_pcm_saturate(left >> AUDIO_DM_SHIFT, out_sample_bytes as u32),
            );
            audio_pcm_write(
                &mut out[out_sample_bytes..],
                out_sample_bytes as u32,
                audio_pcm_saturate(right >> AUDIO_DM_SHIFT, out_sample_bytes as u32),
            );
            continue;
        }

        // Discrete layout (or plain stereo passthrough): map each output
        // channel onto its source slot and silence the ones the source
        // does not carry.
        for out_ch in 0..out_channels as usize {
            let mut slot = out_ch as u32;
            if in_ch >= 8 && out_channels == 8 {
                slot = AUDIO_SLOT_71_TO_DMA[out_ch];
            }
            let o = &mut out[out_ch * out_sample_bytes..(out_ch + 1) * out_sample_bytes];
            if slot >= in_ch {
                for b in o.iter_mut() {
                    *b = 0;
                }
                continue;
            }
            let v = read_slot(frame, slot as usize);
            audio_pcm_write(o, out_sample_bytes as u32, v);
        }
    }

    out_bytes
}

// ---------------------------------------------------------------------------
// IEC 61937 preamble (C: audio_parse_iec61937_preamble / audio_scan_bitstream)
// ---------------------------------------------------------------------------

/// C: `audio_parse_iec61937_preamble` — returns the data type when a
/// valid Pa/Pb sync is found at the start of `p` (both byte orders
/// accepted), else None. `p` must hold at least 6 bytes (C reads
/// p[0..5]; the caller's `i + 6 <= bytes` loop bound guarantees it).
pub fn audio_parse_iec61937_preamble(p: &[u8]) -> Option<u8> {
    if p.len() < 6 {
        return None;
    }
    let pc: u16 = if p[0] == 0x72 && p[1] == 0xf8 && p[2] == 0x1f && p[3] == 0x4e {
        u16::from_le_bytes([p[4], p[5]])
    } else if p[0] == 0xf8 && p[1] == 0x72 && p[2] == 0x4e && p[3] == 0x1f {
        u16::from_be_bytes([p[4], p[5]])
    } else {
        return None;
    };

    let mut value = (pc & 0x1f) as u8;
    if value != 0x01 && value != 0x0b {
        let alt = ((pc >> 8) & 0x1f) as u8;
        if alt == 0x01 || alt == 0x0b {
            value = alt;
        }
    }
    Some(value)
}

// ---------------------------------------------------------------------------
// struct audio_playback (C)
// ---------------------------------------------------------------------------

pub struct AudioPlayback {
    pub drift_swr: *mut ff::SwrContext,
    pub drift_buf: Vec<u8>,
    pub drift_queue_ms: f64,
    pub drift_valid: bool,
    pub drift_failed: bool,
    pub dev: SDL_AudioDeviceID,
    pub rate: i32,
    pub bits: i32,
    pub channels: u32,
    pub bytes_per_frame: u32,
    pub scratch: Vec<u8>,
    pub queue_error_reported: bool,
    pub primed: bool,
}

impl AudioPlayback {
    fn new() -> Self {
        AudioPlayback {
            drift_swr: std::ptr::null_mut(),
            drift_buf: Vec::new(),
            drift_queue_ms: 0.0,
            drift_valid: false,
            drift_failed: false,
            dev: 0,
            rate: 0,
            bits: 0,
            channels: 0,
            bytes_per_frame: 0,
            scratch: Vec::new(),
            queue_error_reported: false,
            primed: false,
        }
    }
}

/// C: `audio_close_device`.
fn audio_close_device(playback: &mut AudioPlayback) {
    // SAFETY: swr_free accepts a pointer to a null context (no-op) and
    // sets it to null; drift_swr is either null or a live swr context
    // owned by this struct.
    unsafe { ff::swr_free(&mut playback.drift_swr) };
    playback.drift_buf = Vec::new();
    playback.drift_valid = false;
    playback.drift_failed = false;
    if playback.dev != 0 {
        // SAFETY: dev is a live SDL audio device opened by
        // audio_open_device and not yet closed.
        unsafe {
            super::sdl_ffi::SDL_PauseAudioDevice(playback.dev, 1);
            super::sdl_ffi::SDL_CloseAudioDevice(playback.dev);
        }
    }
    playback.dev = 0;
    playback.rate = 0;
    playback.bits = 0;
    playback.channels = 0;
    playback.bytes_per_frame = 0;
    playback.queue_error_reported = false;
    playback.primed = false;
}

/// C: `audio_open_device`. Opens the SDL audio device, trying the
/// requested layout first and plain stereo second (the BS.775 downmix
/// then feeds the stereo device). Returns Err(-ENOMEM) when no scratch
/// buffer is allocated, Err(-EIO) when no device could be opened.
fn audio_open_device(
    playback: &mut AudioPlayback,
    rate_hz: u32,
    sample_bits: u32,
    channels: u32,
) -> Result<(), i32> {
    if playback.scratch.is_empty() {
        return Err(-libc::ENOMEM);
    }
    let mut channels = channels;
    if channels < 2 {
        channels = 2;
    }
    if playback.dev != 0
        && playback.rate == rate_hz as i32
        && playback.bits == sample_bits as i32
        && playback.channels == channels
    {
        return Ok(());
    }

    audio_close_device(playback);

    let mut want = SDL_AudioSpec::zeroed();
    want.freq = rate_hz as c_int;
    want.format = if sample_bits == 24 {
        AUDIO_S32LSB
    } else {
        AUDIO_S16LSB
    };
    want.samples = 512;
    want.callback = None;

    // Ask for the requested layout first; the second attempt is always
    // plain stereo, which audio_convert_pcm() then feeds with the ITU-R
    // BS.775 downmix instead of dropping everything but FL/FR.
    let attempts = [channels, 2];
    let tries = if channels > 2 { 2usize } else { 1usize };

    let mut have = SDL_AudioSpec::zeroed();
    let mut i = 0usize;
    while i < tries {
        want.channels = attempts[i] as u8;
        have = SDL_AudioSpec::zeroed();
        // SAFETY: want/have are valid specs; a null device name selects
        // the default output device.
        playback.dev = unsafe {
            super::sdl_ffi::SDL_OpenAudioDevice(
                std::ptr::null(),
                0,
                &want,
                &mut have,
                SDL_AUDIO_ALLOW_SAMPLES_CHANGE,
            )
        };
        if playback.dev != 0
            && have.freq == want.freq
            && have.channels == want.channels
            && have.format == want.format
        {
            break;
        }

        if playback.dev != 0 {
            pr_warn!(
                "SDL audio: device returned {} Hz, {} ch, format 0x{:04x}; need {} Hz, {} ch, format 0x{:04x}",
                have.freq,
                have.channels,
                have.format,
                want.freq,
                want.channels,
                want.format
            );
            // SAFETY: dev was just returned by SDL_OpenAudioDevice.
            unsafe { super::sdl_ffi::SDL_CloseAudioDevice(playback.dev) };
            playback.dev = 0;
        } else if attempts[i] > 2 {
            pr_info!(
                "SDL audio: {}-channel output unavailable ({}); using the ITU-R BS.775 stereo downmix",
                attempts[i],
                unsafe { sdl_error_string() }
            );
        }
        i += 1;
    }

    if playback.dev == 0 {
        pr_warn!(
            "SDL audio: cannot open {} Hz {}-bit {} ch: {}",
            rate_hz,
            sample_bits,
            channels,
            unsafe { sdl_error_string() }
        );
        return Err(-libc::EIO);
    }

    let downmix = (have.channels as u32) < channels;
    playback.rate = want.freq;
    playback.bits = sample_bits as i32;
    playback.channels = have.channels as u32;
    // Match the SDL format, not the source container: 24-bit is widened
    // to S32LSB, so a frame is 4 bytes per channel, not 3.
    playback.bytes_per_frame = (if sample_bits > 16 { 4u32 } else { 2u32 }) * have.channels as u32;
    playback.primed = false;
    audio_tap_set_format(playback.rate as u32, playback.channels);
    // Stay paused until audio_queue_pcm_bytes() has built the cushion.
    // SAFETY: dev is the live device opened above.
    unsafe { super::sdl_ffi::SDL_PauseAudioDevice(playback.dev, 1) };
    let driver = unsafe { sdl_audio_driver_string() };
    pr_info!(
        "SDL audio: opened {} Hz, {} ch{}, {}-bit via {} (cushion {} ms)",
        rate_hz,
        have.channels,
        if downmix { " (BS.775 downmix)" } else { "" },
        sample_bits,
        if driver.is_empty() {
            "unknown"
        } else {
            &driver
        },
        AUDIO_CUSHION_MS
    );
    if driver == "dummy" {
        pr_warn!(
            "SDL audio: dummy driver selected; playback is silent (fix the audio backend or set SDL_AUDIODRIVER)"
        );
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Raw-parts slice helper for the queue path
// ---------------------------------------------------------------------------

/// Reconstruct a shared slice from raw parts.
///
/// SAFETY invariant for the whole queue path (mirrors the C pointer
/// flow): a buffer passed in as `data` is only ever *read* by the
/// callee chain; the buffers the chain mutates (`gain_scratch`,
/// `drift_buf`, `bitstream_buf`, `playback.scratch`) never alias the
/// incoming `data`. Each returned slice stays valid until the next call
/// that mutates the same buffer, and no reference derived from it
/// outlives that call.
unsafe fn parts_to_slice<'a>(ptr: *const u8, len: usize) -> &'a [u8] {
    debug_assert!(!ptr.is_null() || len == 0);
    // SAFETY: guaranteed by the caller per the invariant above.
    unsafe { std::slice::from_raw_parts(ptr, len) }
}

// ---------------------------------------------------------------------------
// Drift compensation (C: audio_drift_adjust)
// ---------------------------------------------------------------------------

/// C `failed:` path of audio_drift_adjust.
fn audio_drift_failed(playback: &mut AudioPlayback) {
    pr_warn!("SDL audio: adaptive resampler failed; using original PCM");
    // SAFETY: drift_swr is null or a live context owned by playback.
    unsafe { ff::swr_free(&mut playback.drift_swr) };
    playback.drift_failed = true;
}

/// C: `audio_drift_adjust` — soft queue feedback via swresample
/// compensation. Returns the (possibly resampled) buffer as raw parts;
/// on any failure the original `data`/`bytes` are returned unchanged.
fn audio_drift_adjust(
    playback: &mut AudioPlayback,
    queued: u32,
    data: *const u8,
    bytes: usize,
) -> (*const u8, usize) {
    let bpf = playback.bytes_per_frame as usize;
    if playback.drift_failed
        || bpf == 0
        || playback.rate <= 0
        || bytes % bpf != 0
        || bytes / bpf > i32::MAX as usize
    {
        return (data, bytes);
    }
    let frames = (bytes / bpf) as c_int;
    if frames == 0 {
        return (data, bytes);
    }

    if playback.drift_swr.is_null() {
        let fmt = if playback.bits > 16 {
            AV_SAMPLE_FMT_S32
        } else {
            AV_SAMPLE_FMT_S16
        };
        let mut layout = ff::AVChannelLayout::zeroed();
        // SAFETY: layout is a valid out-struct; channels > 0 whenever a
        // device is open.
        unsafe { ff::av_channel_layout_default(&mut layout, playback.channels as c_int) };
        // SAFETY: all pointers valid; log_ctx null as in C.
        let ret = unsafe {
            ff::swr_alloc_set_opts2(
                &mut playback.drift_swr,
                &layout,
                fmt,
                playback.rate,
                &layout,
                fmt,
                playback.rate,
                0,
                std::ptr::null_mut(),
            )
        };
        // SAFETY: layout was initialized by av_channel_layout_default.
        unsafe { ff::av_channel_layout_uninit(&mut layout) };
        if ret < 0
            || playback.drift_swr.is_null()
            || unsafe {
                ff::av_opt_set_int(
                    playback.drift_swr as *mut c_void,
                    b"flags\0".as_ptr() as *const libc::c_char,
                    SWR_FLAG_RESAMPLE,
                    0,
                )
            } < 0
            || unsafe { ff::swr_init(playback.drift_swr) } < 0
        {
            audio_drift_failed(playback);
            return (data, bytes);
        }
    }

    let mut correction = 0.0f64;
    if playback.primed {
        let ms = 1000.0 * queued as f64 / (playback.rate as f64 * bpf as f64);
        let alpha = frames as f64 / (3.0 * playback.rate as f64 + frames as f64);
        if !playback.drift_valid {
            playback.drift_queue_ms = AUDIO_CUSHION_MS as f64;
            playback.drift_valid = true;
        }
        playback.drift_queue_ms += alpha * (ms - playback.drift_queue_ms);
        correction = (AUDIO_CUSHION_MS as f64 - playback.drift_queue_ms) / 12000.0;
        // C: two sequential ifs; clamp is identical incl. NaN.
        correction = correction.clamp(-0.005, 0.005);
    } else {
        playback.drift_valid = false;
    }

    // C: delta = (int)lrint(correction * p->rate);
    let delta = unsafe { lrint(correction * playback.rate as f64) } as c_int;
    // SAFETY: drift_swr is a live, initialized context here.
    if unsafe { ff::swr_set_compensation(playback.drift_swr, delta, playback.rate) } < 0 {
        audio_drift_failed(playback);
        return (data, bytes);
    }
    let capacity = unsafe { ff::swr_get_out_samples(playback.drift_swr, frames) };
    if capacity <= 0 || capacity as u64 > u32::MAX as u64 / bpf as u64 {
        audio_drift_failed(playback);
        return (data, bytes);
    }
    let needed = capacity as usize * bpf;
    if needed > playback.drift_buf.len() {
        // C reallocs; a Vec resize keeps the allocation across calls
        // like C's drift_capacity. OOM aborts (C would goto failed).
        playback.drift_buf.resize(needed, 0);
    }

    let mut out_arr: [*mut u8; 1] = [playback.drift_buf.as_mut_ptr()];
    let in_arr: [*const u8; 1] = [data];
    // SAFETY: out_arr points into drift_buf (>= needed bytes), in_arr
    // into the caller's buffer (>= frames*bpf bytes); both valid for
    // the duration of the call. The input buffer is only read.
    let produced = unsafe {
        ff::swr_convert(
            playback.drift_swr,
            out_arr.as_mut_ptr(),
            capacity,
            in_arr.as_ptr(),
            frames,
        )
    };
    if produced < 0 {
        audio_drift_failed(playback);
        return (data, bytes);
    }
    (playback.drift_buf.as_ptr(), produced as usize * bpf)
}

// ---------------------------------------------------------------------------
// struct audio_stream (C)
// ---------------------------------------------------------------------------

pub struct AudioStream {
    pub dma: Audio,
    ctx: *mut Gc573VfioCtx,
    pub dma_ready: bool,
    pub sdl_ready: bool,
    pub streaming: bool,
    pub non_pcm: bool,
    pub preamble_muted: bool,
    pub lpcm_verified: bool,
    pub clean_blocks: u32,
    pub bitstream: AudioBitstreamKind,
    pub bitstream_type: u8,
    pub bt: BitstreamDecoder,
    pub bt_ready: bool,
    pub bt_playing: bool,
    pub bt_codec: BitstreamCodec,
    pub bt_channels: u32,
    pub bt_error_reported: bool,
    pub bitstream_buf: Vec<u8>,
    pub word_align: WordAlign,
    pub word_align_known: bool,
    pub format_rate: u32,
    pub format_channels: u32,
    pub format_bits: u32,
    pub layout_seq: u32,
    pub layout_retry_ms: u64,
    pub format_lost_since: u64,
    pub format_wait_since: u64,
    pub format_wait_reported: bool,
    pub last_it6805_poll: u64,
    pub last_dma_poll: u64,
    pub retry_after: u64,
    pub last_error_ms: u64,
    pub unsupported_reported: bool,
    pub dma_blocks: u64,
    pub queued_blocks: u64,
    pub dropped_blocks: u64,
    pub last_dma_blocks: u64,
    pub last_queued_blocks: u64,
    pub last_dropped_blocks: u64,
    pub underruns: u64,
    pub peak: u32,
    pub playback: AudioPlayback,
    /// C: static float g_audio_gain_current (worker-private).
    gain_current: f32,
    /// C: static uint8_t g_gain_scratch[65536] (worker-private).
    gain_scratch: Vec<u8>,
    // worker thread control (C: pthread_t worker, pthread_mutex_t lock,
    // bool lock_ready/worker_started/worker_stop)
    worker: Option<std::thread::JoinHandle<()>>,
    pub lock: Mutex<()>,
    pub lock_ready: AtomicBool,
    pub worker_started: AtomicBool,
    pub worker_stop: AtomicBool,
}

// SAFETY: the worker thread reaches the AudioStream through a raw
// pointer (see WorkerPtr) and only under `lock`; the main loop joins
// the worker (audio_worker_stop) before the AudioStream is dropped or
// moved, exactly like C's pthread_join before teardown.
unsafe impl Send for AudioStream {}

impl AudioStream {
    pub fn new() -> Self {
        let mut s = AudioStream {
            dma: Audio::new(),
            ctx: std::ptr::null_mut(),
            dma_ready: false,
            sdl_ready: false,
            streaming: false,
            non_pcm: false,
            preamble_muted: false,
            lpcm_verified: false,
            clean_blocks: 0,
            bitstream: AudioBitstreamKind::None,
            bitstream_type: 0,
            bt: BitstreamDecoder::default(),
            bt_ready: false,
            bt_playing: false,
            bt_codec: BitstreamCodec::None,
            bt_channels: 0,
            bt_error_reported: false,
            bitstream_buf: Vec::new(),
            word_align: WordAlign::Msb,
            word_align_known: false,
            format_rate: 0,
            format_channels: 0,
            format_bits: 0,
            layout_seq: 0,
            layout_retry_ms: 0,
            format_lost_since: 0,
            format_wait_since: 0,
            format_wait_reported: false,
            last_it6805_poll: 0,
            last_dma_poll: 0,
            retry_after: 0,
            last_error_ms: 0,
            unsupported_reported: false,
            dma_blocks: 0,
            queued_blocks: 0,
            dropped_blocks: 0,
            last_dma_blocks: 0,
            last_queued_blocks: 0,
            last_dropped_blocks: 0,
            underruns: 0,
            peak: 0,
            playback: AudioPlayback::new(),
            gain_current: 1.0,
            gain_scratch: vec![0u8; AUDIO_GAIN_SCRATCH],
            worker: None,
            lock: Mutex::new(()),
            lock_ready: AtomicBool::new(false),
            worker_started: AtomicBool::new(false),
            worker_stop: AtomicBool::new(false),
        };
        s.alloc_buffers();
        s
    }

    /// C main-loop setup: `playback.scratch = malloc(AUDIO_SCRATCH_BYTES)`,
    /// `bitstream_buf = malloc(AUDIO_BITSTREAM_BYTES)`. Called by
    /// [`AudioStream::new`]; call again after [`AudioStream::audio_cleanup`]
    /// when re-initializing, mirroring the C setup sequence.
    pub fn alloc_buffers(&mut self) {
        self.playback.scratch = vec![0u8; AUDIO_SCRATCH_BYTES];
        self.bitstream_buf = vec![0u8; AUDIO_BITSTREAM_BYTES];
    }

    /// Set the VFIO context used for all DMA operations (C reads
    /// `dma->vfio` implicitly). Must be called once after VFIO init and
    /// before any capture start; the ctx must outlive the AudioStream.
    pub fn set_ctx(&mut self, ctx: *mut Gc573VfioCtx) {
        self.ctx = ctx;
    }

    /// Raw VFIO ctx pointer (C reads `dma->vfio` implicitly). Copy it to
    /// a local before calling `self.dma.*` methods so the borrow checker
    /// does not see an immutable borrow of `self` across the `&mut
    /// self.dma` call; the pointee lifetime is guaranteed by set_ctx
    /// (see the field doc).
    fn ctx_ptr(&self) -> *mut Gc573VfioCtx {
        debug_assert!(!self.ctx.is_null());
        self.ctx
    }

    // ------------------------------------------------------------------
    // Gain (C: audio_apply_gain)
    // ------------------------------------------------------------------

    /// C: `audio_apply_gain` — scale a PCM block by the remote gain with
    /// a short linear ramp. Returns the buffer to queue as raw parts:
    /// the caller's data at unity gain, otherwise the shared scratch.
    /// Only the audio worker calls this, so the scratch needs no locking.
    fn audio_apply_gain(&mut self, data: *const u8, bytes: usize) -> (*const u8, usize) {
        let bits = G_AUDIO_GAIN_BITS.load(Ordering::Relaxed);
        let muted = G_AUDIO_MUTE_FLAG.load(Ordering::Relaxed) != 0;
        let mut target = if muted { 0.0f32 } else { float_from_bits(bits) };
        let mut current = self.gain_current;
        let sample_bytes = if self.playback.bits > 16 {
            4usize
        } else {
            2usize
        };

        if current == target && target == 1.0 {
            return (data, bytes); // unity: nothing to do
        }
        if bytes == 0 || bytes > self.gain_scratch.len() {
            return (data, bytes);
        }

        // C: two sequential ifs; clamp is identical incl. NaN/-0.0.
        target = target.clamp(0.0, AUDIO_GAIN_MAX);

        let samples = bytes / sample_bytes;
        if samples == 0 {
            return (data, bytes);
        }

        // C: (size_t)as->playback.rate * AUDIO_GAIN_RAMP_MS / 1000U
        let mut ramp_samples = self.playback.rate as usize * AUDIO_GAIN_RAMP_MS as usize / 1000;
        if ramp_samples == 0 {
            ramp_samples = 1;
        }

        let delta = (target - current) / ramp_samples as f32;
        // SAFETY: data is valid for `bytes` reads per the parts_to_slice
        // invariant; gain_scratch never aliases the incoming data.
        self.gain_scratch[..bytes].copy_from_slice(unsafe { parts_to_slice(data, bytes) });

        let channels = if self.playback.channels != 0 {
            self.playback.channels as usize
        } else {
            2
        };

        {
            let dst = &mut self.gain_scratch[..bytes];
            let mut i = 0usize;
            while i < samples {
                if i % channels == 0 && current != target {
                    current += delta;
                    if (delta > 0.0 && current > target) || (delta < 0.0 && current < target) {
                        current = target;
                    }
                }

                if sample_bytes == 2 {
                    let v = i16::from_le_bytes([dst[i * 2], dst[i * 2 + 1]]);
                    // C: two sequential ifs; clamp is identical incl. NaN.
                    let scaled = (v as f32 * current).clamp(-32768.0, 32767.0);
                    // C: v = (int16_t)lrintf(scaled) — libm rounding.
                    let v = unsafe { lrintf(scaled) } as i16;
                    dst[i * 2..i * 2 + 2].copy_from_slice(&v.to_le_bytes());
                } else {
                    let v = i32::from_le_bytes([
                        dst[i * 4],
                        dst[i * 4 + 1],
                        dst[i * 4 + 2],
                        dst[i * 4 + 3],
                    ]);
                    // C: two sequential ifs; clamp is identical incl. NaN.
                    let scaled = (v as f32 * current).clamp(-2147483648.0, 2147483520.0);
                    let v = unsafe { lrintf(scaled) } as i32;
                    dst[i * 4..i * 4 + 4].copy_from_slice(&v.to_le_bytes());
                }
                i += 1;
            }
        }

        self.gain_current = current;
        (self.gain_scratch.as_ptr(), bytes)
    }

    // ------------------------------------------------------------------
    // Queue (C: audio_queue_pcm_bytes)
    // ------------------------------------------------------------------

    /// C: `audio_queue_pcm_bytes`. `data`/`bytes` follow the
    /// [`parts_to_slice`] invariant (only read by this call chain).
    fn audio_queue_pcm_bytes(&mut self, data: *const u8, bytes: usize) {
        if self.playback.dev == 0 || bytes == 0 {
            return;
        }

        let rate = self.playback.rate as u64;
        let bpf = self.playback.bytes_per_frame as u64;
        // C: (uint32_t)((uint64_t)rate * bytes_per_frame * LIMIT / 1000U)
        let max_queued = (rate * bpf * AUDIO_QUEUE_LIMIT_MS / 1000) as u32;
        let target_queued = (rate * bpf * AUDIO_CUSHION_MS / 1000) as u32;
        // SAFETY: dev is a live SDL audio device.
        let mut queued = unsafe { super::sdl_ffi::SDL_GetQueuedAudioSize(self.playback.dev) };

        // Drift/underrun protection: if the device ran dry, pause it and
        // rebuild the cushion instead of restarting from an empty queue.
        if self.playback.primed && queued == 0 {
            // SAFETY: dev is live.
            unsafe { super::sdl_ffi::SDL_PauseAudioDevice(self.playback.dev, 1) };
            self.playback.primed = false;
            self.playback.drift_valid = false;
            self.underruns += 1;
        }

        if queued >= max_queued {
            self.dropped_blocks += 1;
            return;
        }

        let (d, b) = self.audio_apply_gain(data, bytes);
        let (d, b) = audio_drift_adjust(&mut self.playback, queued, d, b);
        if b == 0 {
            self.queued_blocks += 1;
            return;
        }

        // Mirror exactly what SDL is about to play. The tap normalises
        // to S16 and never feeds back into the playback path.
        // SAFETY: (d, b) came from apply_gain/drift_adjust and stays
        // valid until the next call that mutates the same buffer; the
        // slice is not held across any mutation of that buffer.
        let slice = unsafe { parts_to_slice(d, b) };
        audio_tap_write(slice, self.playback.bits as u32);

        // SAFETY: dev is live; slice is valid for b bytes.
        if unsafe {
            super::sdl_ffi::SDL_QueueAudio(
                self.playback.dev,
                slice.as_ptr() as *const c_void,
                b as u32,
            )
        } < 0
        {
            if !self.playback.queue_error_reported {
                pr_warn!("SDL audio: SDL_QueueAudio failed: {}", unsafe {
                    sdl_error_string()
                });
                self.playback.queue_error_reported = true;
            }
            return;
        }

        self.queued_blocks += 1;

        if !self.playback.primed {
            // SAFETY: dev is live.
            queued = unsafe { super::sdl_ffi::SDL_GetQueuedAudioSize(self.playback.dev) };
            if target_queued != 0 && queued >= target_queued {
                // SAFETY: dev is live.
                unsafe { super::sdl_ffi::SDL_PauseAudioDevice(self.playback.dev, 0) };
                self.playback.primed = true;
            }
        }
    }

    // ------------------------------------------------------------------
    // Bitstream decode path (C: audio_bitstream_prepare / _decode /
    // audio_unpack_block / audio_queue_block)
    // ------------------------------------------------------------------

    /// C: `audio_bitstream_prepare`.
    fn audio_bitstream_prepare(&mut self) -> bool {
        let codec = audio_bitstream_codec_for_kind(self.bitstream);
        let mut out_channels = audio_output_channels(self.format_channels);

        if codec == BitstreamCodec::None {
            return false;
        }

        // Open the device first: it may fall back to stereo, and the
        // decoder has to produce exactly the layout the device accepted.
        if self.playback.dev != 0
            && (self.playback.rate != 48000
                || self.playback.bits != 16
                || self.playback.channels != out_channels)
        {
            audio_close_device(&mut self.playback);
        }
        if self.playback.dev == 0
            && audio_open_device(&mut self.playback, 48000, 16, out_channels).is_err()
        {
            return false;
        }
        if self.playback.dev != 0 {
            out_channels = self.playback.channels;
        }

        if !self.bt_ready || self.bt_codec != codec || self.bt_channels != out_channels {
            if self.bt_ready {
                self.bt.close();
                self.bt_ready = false;
            }
            if self.bt.init(codec, 48000, out_channels as c_int).is_err() {
                if !self.bt_error_reported {
                    pr_warn!(
                        "Bitstream: libavcodec has no usable {} decoder; output stays muted",
                        if codec == BitstreamCodec::Ac3 {
                            "AC-3"
                        } else {
                            "DTS"
                        }
                    );
                    self.bt_error_reported = true;
                }
                return false;
            }
            self.bt_ready = true;
            self.bt_codec = codec;
            self.bt_channels = out_channels;
            self.bt_error_reported = false;
            pr_info!(
                "Bitstream: {} decoder ready -> 48000 Hz {} ch S16",
                if codec == BitstreamCodec::Ac3 {
                    "AC-3"
                } else {
                    "DTS"
                },
                out_channels
            );
        }

        true
    }

    /// C: `audio_bitstream_decode`.
    fn audio_bitstream_decode(&mut self, data: *const u8, bytes: usize) {
        if !self.bt_ready || self.playback.dev == 0 || self.playback.scratch.is_empty() {
            return;
        }

        // SAFETY: data valid for `bytes` reads (parts_to_slice
        // invariant); scratch is a disjoint buffer.
        let out_bytes = match self.bt.feed(
            unsafe { parts_to_slice(data, bytes) },
            &mut self.playback.scratch,
        ) {
            Ok(n) => n,
            Err(_) => return,
        };
        if out_bytes == 0 {
            return;
        }

        self.bt_playing = true;
        let ptr = self.playback.scratch.as_ptr();
        self.audio_queue_pcm_bytes(ptr, out_bytes);
    }

    /// C: `audio_unpack_block`.
    fn audio_unpack_block(&mut self, data: *const u8, bytes: usize, align: WordAlign) -> usize {
        if self.bitstream_buf.is_empty() {
            return 0;
        }

        let frame_bytes = self.dma.dma_channels * self.dma.sample_bytes;
        // SAFETY: data valid for `bytes` reads; bitstream_buf is a
        // disjoint buffer owned by self.
        unpack_iec_words(
            unsafe { parts_to_slice(data, bytes) },
            frame_bytes,
            self.dma.sample_bytes,
            align,
            &mut self.bitstream_buf,
        )
    }

    /// C: `audio_scan_bitstream` — inspect a block for IEC 61937
    /// preambles; updates `bitstream`/`bitstream_type` and returns true
    /// when any preamble (including type 0x00 NULL bursts) is found.
    fn audio_scan_bitstream(&mut self, data: *const u8, bytes: usize) -> bool {
        if bytes < 6 {
            return false;
        }
        // SAFETY: data valid for `bytes` reads (parts_to_slice
        // invariant); the slice is not held across mutations of the
        // underlying buffer (scan only reads it).
        let buf = unsafe { parts_to_slice(data, bytes) };

        for i in 0..=(bytes - 6) {
            let ptype = match audio_parse_iec61937_preamble(&buf[i..]) {
                Some(t) => t,
                None => continue,
            };

            // Type 0x00 is a NULL/padding burst. It is still a valid IEC
            // 61937 preamble and MUST count as bitstream, otherwise a run
            // of padding bursts looks like clean LPCM. Optionally name
            // the codec from the AC-3 sync word that follows an
            // unreliable Pc word.
            if ptype == 0x00 {
                // Payload words are LSB-first: AC-3 sync 0x0B77 reads 77 0B.
                if i + 10 <= bytes
                    && buf[i + 8] == 0x77
                    && buf[i + 9] == 0x0b
                    && self.bitstream != AudioBitstreamKind::Ac3
                {
                    self.bitstream = AudioBitstreamKind::Ac3;
                    self.bitstream_type = 0x01;
                    println!(
                        "[AUDIO] Bitstream detected: {} (NULL burst with AC-3 sync, muted)",
                        audio_bitstream_name(AudioBitstreamKind::Ac3)
                    );
                }
                return true;
            }

            let kind = match ptype {
                0x01 => AudioBitstreamKind::Ac3,
                0x0b => AudioBitstreamKind::Dts,
                _ => AudioBitstreamKind::Other,
            };

            if kind != self.bitstream || ptype != self.bitstream_type {
                self.bitstream = kind;
                self.bitstream_type = ptype;
                println!(
                    "[AUDIO] Bitstream detected: {} (IEC 61937 type 0x{:02x}, muted)",
                    audio_bitstream_name(kind),
                    ptype
                );
            }
            return true;
        }

        false
    }

    /// C: `audio_queue_block` — the per-DMA-block router: IEC 61937
    /// compaction, preamble scan, LPCM verification window, bitstream
    /// decode or PCM convert + queue.
    fn audio_queue_block(&mut self, data: *const u8, bytes: usize) {
        let mut scan_data = data;
        let mut scan_bytes = bytes;

        // HDMI carries IEC 61937 in the first two channels. An S24_3LE
        // carrier stores the 16-bit words MSB-aligned, so Pa and Pb are
        // separated by a padding byte. Compact the words into a plain
        // 16-bit stream first; S16 carriers only need the first two
        // channels copied.
        if self.dma.sample_bytes >= 2
            && self.dma.dma_channels >= 2
            && !self.bitstream_buf.is_empty()
        {
            if self.dma.sample_bytes == 3 {
                if !self.word_align_known {
                    let n = self.audio_unpack_block(data, bytes, WordAlign::Msb);
                    // SAFETY: bitstream_buf valid for n bytes (n came
                    // from unpack_iec_words into this buffer).
                    if has_preamble(unsafe { parts_to_slice(self.bitstream_buf.as_ptr(), n) }) {
                        self.word_align = WordAlign::Msb;
                        self.word_align_known = true;
                    } else {
                        let n = self.audio_unpack_block(data, bytes, WordAlign::Lsb);
                        if has_preamble(unsafe { parts_to_slice(self.bitstream_buf.as_ptr(), n) }) {
                            self.word_align = WordAlign::Lsb;
                            self.word_align_known = true;
                        }
                    }
                }
                scan_bytes = self.audio_unpack_block(
                    data,
                    bytes,
                    if self.word_align_known {
                        self.word_align
                    } else {
                        WordAlign::Msb
                    },
                );
            } else {
                scan_bytes = self.audio_unpack_block(data, bytes, WordAlign::Msb);
            }
            if scan_bytes != 0 {
                scan_data = self.bitstream_buf.as_ptr();
            } else {
                scan_bytes = bytes;
            }
        }

        // Inspect every block first. Any IEC 61937 preamble - including
        // type 0x00 NULL/padding bursts - switches the stream into
        // decoder mode and must never be mistaken for clean LPCM.
        let preamble = self.audio_scan_bitstream(scan_data, scan_bytes);
        let unambiguous_lpcm = self.format_channels >= 8 && self.format_bits == 16;

        if preamble {
            if !self.preamble_muted {
                println!(
                    "[AUDIO] IEC 61937 preamble found; routing through the compressed decoder"
                );
                if self.playback.dev != 0 {
                    // SAFETY: dev is a live SDL audio device.
                    unsafe { super::sdl_ffi::SDL_ClearQueuedAudio(self.playback.dev) };
                }
            }
            self.preamble_muted = true;
            self.lpcm_verified = false;
            self.clean_blocks = 0;
        } else if !self.lpcm_verified {
            // No preamble in this block, so it is a candidate for LPCM.
            // The 8ch/16-bit carrier is unambiguous and trusted at once;
            // ambiguous carriers (2ch, 24-bit) stay silent for a
            // confirmation window so a streamer that starts mid-burst
            // cannot leak compressed data. After a detected bitstream
            // the window is longer, because some sources send a few
            // hundred ms of digital silence before LPCM resumes.
            let verify_blocks = if self.preamble_muted {
                AUDIO_LPCM_CONFIRM_BLOCKS
            } else {
                AUDIO_LPCM_START_BLOCKS
            };

            self.clean_blocks += 1;
            if unambiguous_lpcm || self.clean_blocks >= verify_blocks {
                let was_muted = self.preamble_muted;

                self.preamble_muted = false;
                self.lpcm_verified = true;
                self.bt_playing = false;
                if self.bt_ready {
                    self.bt.close();
                    self.bt_ready = false;
                    self.bt_codec = BitstreamCodec::None;
                    self.bt_channels = 0;
                }
                if was_muted {
                    println!(
                        "[AUDIO] LPCM confirmed after {} clean blocks; switching back to PCM",
                        self.clean_blocks
                    );
                }
                self.clean_blocks = 0;
            }
        }

        let decode_mode = self.non_pcm || preamble || (self.preamble_muted && !unambiguous_lpcm);

        if decode_mode {
            // S24: do not feed a wrong word alignment into the decoder.
            if self.dma.sample_bytes == 3 && !self.word_align_known {
                return;
            }
            if self.audio_bitstream_prepare() {
                self.audio_bitstream_decode(scan_data, scan_bytes);
            }
            return;
        }

        // Ambiguous carriers stay silent until the LPCM window confirmed.
        if !self.lpcm_verified {
            return;
        }

        if self.playback.dev == 0 {
            return;
        }

        // SAFETY: data valid for `bytes` reads; scratch is disjoint.
        let out_bytes = audio_convert_pcm(
            &self.dma,
            self.playback.channels,
            unsafe { parts_to_slice(data, bytes) },
            &mut self.playback.scratch,
        );
        if out_bytes == 0 {
            return;
        }

        if self.dma.sample_bits == 16 {
            let mut i = 0usize;
            while i + 1 < out_bytes {
                let sample =
                    i16::from_le_bytes([self.playback.scratch[i], self.playback.scratch[i + 1]]);
                let magnitude = if sample < 0 {
                    (-(sample as i32)) as u32
                } else {
                    sample as u32
                };
                if magnitude > self.peak {
                    self.peak = magnitude;
                }
                i += 2;
            }
        } else {
            let mut i = 0usize;
            while i + 3 < out_bytes {
                let sample = i32::from_le_bytes([
                    self.playback.scratch[i],
                    self.playback.scratch[i + 1],
                    self.playback.scratch[i + 2],
                    self.playback.scratch[i + 3],
                ]);
                let magnitude = if sample < 0 {
                    (-(sample as i64)) as u32
                } else {
                    sample as u32
                };
                if magnitude > self.peak {
                    self.peak = magnitude;
                }
                i += 4;
            }
        }

        let ptr = self.playback.scratch.as_ptr();
        self.audio_queue_pcm_bytes(ptr, out_bytes);
    }

    // ------------------------------------------------------------------
    // Capture control (C: audio_stop_capture_locked / audio_stop_capture
    // / audio_switch_layout / audio_handle_format / audio_poll_format /
    // audio_drain_dma)
    // ------------------------------------------------------------------

    /// C: `audio_stop_capture_locked` (caller holds as->lock when
    /// lock_ready).
    fn audio_stop_capture_locked(&mut self) {
        // Drop transitional samples immediately, before the DMA stop wait.
        if self.playback.dev != 0 {
            // SAFETY: dev is a live SDL audio device.
            unsafe { super::sdl_ffi::SDL_ClearQueuedAudio(self.playback.dev) };
        }
        if self.dma_ready && self.dma.streaming {
            let ctx = self.ctx_ptr();
            // SAFETY: ctx set by the main loop after VFIO init and
            // outliving the AudioStream (see set_ctx).
            self.dma.stop(unsafe { &*ctx });
        }
        audio_close_device(&mut self.playback);
        self.streaming = false;
        self.non_pcm = false;
        self.lpcm_verified = false;
        self.clean_blocks = 0;
        self.bt_playing = false;
        self.word_align_known = false;
        if self.bt_ready {
            self.bt.close();
            self.bt_ready = false;
            self.bt_codec = BitstreamCodec::None;
            self.bt_channels = 0;
        }
        // preamble_muted and the detected codec deliberately survive a
        // format change. The PS5 reports b0 bit6 = 0 even for AC-3, so a
        // restart must never fall back to unverified PCM playback.
        self.format_rate = 0;
        self.format_channels = 0;
        self.format_bits = 0;
        self.format_lost_since = 0;
        self.format_wait_since = 0;
        self.format_wait_reported = false;
        self.dma_blocks = 0;
        self.queued_blocks = 0;
        self.dropped_blocks = 0;
        self.underruns = 0;
        self.last_dma_blocks = 0;
        self.last_queued_blocks = 0;
        self.last_dropped_blocks = 0;
        self.peak = 0;
    }

    /// C: `audio_stop_capture`.
    pub fn audio_stop_capture(&mut self) {
        if self.lock_ready.load(Ordering::Acquire) {
            let _g = lock_guard!(&self.lock);
            self.audio_stop_capture_locked();
        } else {
            self.audio_stop_capture_locked();
        }
    }

    /// C: `audio_switch_layout` — apply a playback-layout change at run
    /// time. Only the SDL device is re-opened: the DMA ring, the FPGA
    /// audio engine and the video pipeline are untouched.
    fn audio_switch_layout(&mut self, format: &AudioFormat, now: u64) {
        let want = audio_output_channels(format.channels as u32);

        self.layout_seq = audio_layout_seq_load();
        if self.playback.dev == 0 || want == self.playback.channels {
            return;
        }
        if self.layout_retry_ms != 0 && now < self.layout_retry_ms {
            return;
        }

        // Compressed streams always play from the fixed 48 kHz S16 decoder.
        let rate = if self.non_pcm { 48000 } else { format.rate_hz };
        let bits = if self.non_pcm {
            16
        } else {
            format.sample_bits as u32
        };

        let opened = if self.lock_ready.load(Ordering::Acquire) {
            let _g = lock_guard!(&self.lock);
            audio_close_device(&mut self.playback);
            // The decoder is re-armed for the new layout on its next burst.
            self.bt_channels = 0;
            audio_open_device(&mut self.playback, rate, bits, want)
        } else {
            audio_close_device(&mut self.playback);
            self.bt_channels = 0;
            audio_open_device(&mut self.playback, rate, bits, want)
        };

        if opened.is_err() {
            self.layout_retry_ms = now + AUDIO_RETRY_MS;
            pr_warn!("HDMI audio: layout switch to {} ch failed; retrying", want);
            return;
        }

        self.layout_retry_ms = 0;
        self.peak = 0;
        pr_info!(
            "HDMI audio: live layout switch to {} ch ({}, source {} ch)",
            self.playback.channels,
            audio_channel_layout_name(self.playback.channels),
            format.channels
        );
    }

    /// C: `audio_handle_format`.
    fn audio_handle_format(&mut self, format: &AudioFormat, now: u64) {
        let bitstream = format.non_pcm;

        if !format.valid {
            if self.streaming {
                if self.format_lost_since == 0 {
                    self.format_lost_since = now;
                } else if now - self.format_lost_since >= AUDIO_LOST_STOP_MS {
                    pr_info!(
                        "HDMI audio absent for {} ms; stopping audio capture",
                        AUDIO_LOST_STOP_MS
                    );
                    self.audio_stop_capture();
                }
            } else if self.format_wait_since == 0 {
                self.format_wait_since = now;
            } else if !self.format_wait_reported
                && now - self.format_wait_since >= AUDIO_FORMAT_WAIT_MS
            {
                pr_info!(
                    "HDMI audio: receiver reports no playable stream after {} ms; check the source's HDMI audio output (Linear PCM, 2 ch)",
                    AUDIO_FORMAT_WAIT_MS
                );
                self.format_wait_reported = true;
            }
            return;
        }

        self.format_wait_since = 0;
        self.format_wait_reported = false;
        self.format_lost_since = 0;
        let channels_ok = format.channels == 2 || format.channels == 6 || format.channels == 8;
        let rate_ok = format.rate_hz == 32000 || format.rate_hz == 44100 || format.rate_hz == 48000;
        if !channels_ok
            || !rate_ok
            || (format.sample_bits != 16 && format.sample_bits != 24)
            || (!bitstream && format.transport != 0)
        {
            if !self.unsupported_reported {
                pr_warn!(
                    "HDMI audio format not playable: {} Hz, {} ch, {}-bit, transport {}{}; audio disabled",
                    format.rate_hz,
                    format.channels,
                    format.sample_bits,
                    format.transport,
                    if bitstream { " (non-PCM)" } else { "" }
                );
                self.unsupported_reported = true;
            }
            if self.streaming {
                self.audio_stop_capture();
            }
            return;
        }
        self.unsupported_reported = false;

        // A layout change from audio.channels.set re-opens only the SDL
        // device; the DMA ring, the FPGA audio engine and the video path
        // keep running.
        if self.streaming && self.layout_seq != audio_layout_seq_load() {
            self.audio_switch_layout(format, now);
        }

        if self.streaming
            && self.format_rate == format.rate_hz
            && self.format_channels == format.channels as u32
            && self.format_bits == format.sample_bits as u32
            && self.non_pcm == bitstream
        {
            return;
        }

        if self.streaming {
            pr_info!("HDMI audio format changed; restarting capture");
            self.audio_stop_capture();
        }

        if !self.sdl_ready || !self.dma_ready || now < self.retry_after {
            return;
        }

        // Compressed audio is decoded to 48 kHz S16 stereo. Only a
        // non-PCM channel status pre-opens the device in the decoder
        // format; ordinary LPCM keeps the source rate so nothing plays
        // at the wrong pitch. audio_bitstream_prepare() reopens the
        // device at 48 kHz/16-bit as soon as the first IEC 61937
        // preamble is detected.
        let decode_capable = bitstream;
        if audio_open_device(
            &mut self.playback,
            if decode_capable {
                48000
            } else {
                format.rate_hz
            },
            if decode_capable {
                16
            } else {
                format.sample_bits as u32
            },
            audio_output_channels(format.channels as u32),
        )
        .is_err()
        {
            self.retry_after = now + AUDIO_RETRY_MS;
            return;
        }

        let ctx = self.ctx_ptr();
        if self
            .dma
            .start(
                // SAFETY: see set_ctx; the ctx outlives the AudioStream.
                unsafe { &*ctx },
                format.rate_hz,
                format.channels as u32,
                format.sample_bits as u32,
            )
            .is_err()
        {
            pr_warn!(
                "HDMI audio DMA start failed for {} Hz, {} ch, {}-bit",
                format.rate_hz,
                format.channels,
                format.sample_bits
            );
            audio_close_device(&mut self.playback);
            self.retry_after = now + AUDIO_RETRY_MS;
            return;
        }

        if self.lock_ready.load(Ordering::Acquire) {
            let _g = lock_guard!(&self.lock);
            self.set_streaming_state(bitstream, format);
        } else {
            self.set_streaming_state(bitstream, format);
        }

        if bitstream {
            println!(
                "[AUDIO] Bitstream stream active ({} Hz, non-PCM); decoding to stereo",
                format.rate_hz
            );
        }
    }

    /// The final state-set of C's audio_handle_format (runs under
    /// as->lock when lock_ready).
    fn set_streaming_state(&mut self, bitstream: bool, format: &AudioFormat) {
        self.streaming = true;
        self.non_pcm = bitstream;
        self.lpcm_verified = false;
        self.clean_blocks = 0;
        if bitstream {
            self.preamble_muted = true;
        }
        self.format_rate = format.rate_hz;
        self.format_channels = format.channels as u32;
        self.format_bits = format.sample_bits as u32;
        self.retry_after = 0;
    }

    /// C: `audio_poll_format`.
    pub fn audio_poll_format(&mut self, bar0: Bar0, now: u64) {
        if !self.sdl_ready {
            return;
        }

        let mut format = AudioFormat::default();
        if let Err(ret) = it6805::audio_poll(bar0, &mut format) {
            if now - self.last_error_ms >= 5000 {
                pr_warn!("IT6805 audio poll failed: {}", ret);
                self.last_error_ms = now;
            }
            return;
        }
        self.audio_handle_format(&format, now);
    }

    /// C: `audio_drain_dma` — pull up to 4 blocks from the FPGA
    /// ping-pong ring and route each through audio_queue_block.
    pub fn audio_drain_dma(&mut self) {
        if !self.dma_ready || !self.streaming {
            return;
        }

        let ctx = self.ctx_ptr();
        for _ in 0..4 {
            let mut data: *const u8 = std::ptr::null();
            let mut bytes: usize = 0;
            // SAFETY: see set_ctx; the ctx outlives the AudioStream.
            let ret = self.dma.poll(unsafe { &*ctx }, &mut data, &mut bytes);
            if ret <= 0 {
                break;
            }
            self.dma_blocks += 1;
            self.audio_queue_block(data, bytes);
        }
    }

    // ------------------------------------------------------------------
    // Worker thread (C: audio_worker_thread / audio_worker_start /
    // audio_worker_stop / audio_cleanup / stream_reset_audio)
    // ------------------------------------------------------------------

    /// C: `audio_worker_start`.
    pub fn audio_worker_start(&mut self) -> Result<(), i32> {
        // C initializes the mutex here; the Rust Mutex is always valid,
        // the flag is kept for parity with the C lock_ready checks.
        self.lock_ready.store(true, Ordering::Release);

        self.worker_stop.store(false, Ordering::Release);
        let ptr = WorkerPtr(self as *mut AudioStream);
        match std::thread::Builder::new()
            .name("everlive-audio".to_string())
            .spawn(move || audio_worker_main(ptr))
        {
            Ok(h) => {
                self.worker = Some(h);
                self.worker_started.store(true, Ordering::Release);
                Ok(())
            }
            Err(_) => Err(-1),
        }
    }

    /// C: `audio_worker_stop`.
    pub fn audio_worker_stop(&mut self) {
        if !self.worker_started.load(Ordering::Acquire) {
            return;
        }

        {
            let _g = lock_mutex(&self.lock);
            self.worker_stop.store(true, Ordering::Release);
        }
        if let Some(h) = self.worker.take() {
            let _ = h.join();
        }
        self.worker_started.store(false, Ordering::Release);
    }

    /// C: `audio_cleanup`.
    pub fn audio_cleanup(&mut self) {
        self.audio_worker_stop();
        self.audio_stop_capture();
        self.playback.scratch = Vec::new();
        self.bitstream_buf = Vec::new();
        if self.dma_ready {
            let ctx = self.ctx_ptr();
            // SAFETY: see set_ctx; teardown is serialized on the main
            // thread (worker already joined above), so no other
            // reference to the ctx is live across this call.
            self.dma.cleanup(unsafe { &mut *ctx });
            self.dma_ready = false;
        }
    }

    /// C: `stream_reset_audio` — a video handshake invalidates both the
    /// FPGA audio engine and the IT6805 audio path; stop the capture so
    /// the next valid format really restarts DMA instead of being
    /// swallowed by the "format unchanged" early return.
    pub fn stream_reset_audio(&mut self) {
        self.audio_stop_capture();

        self.last_it6805_poll = 0;
        self.last_dma_poll = 0;
        self.retry_after = 0;
        self.unsupported_reported = false;
        self.format_lost_since = 0;
        self.format_wait_since = 0;
        self.format_wait_reported = false;
        self.last_error_ms = 0;
    }

    // ------------------------------------------------------------------
    // Main-thread readers (C reads these lock-free; see module docs)
    // ------------------------------------------------------------------

    fn output_muted_unlocked(&self) -> bool {
        if self.bt_playing && self.playback.dev != 0 {
            return false;
        }
        // Compressed carriers and the LPCM verification window stay silent.
        self.non_pcm || !self.lpcm_verified
    }

    /// C: `audio_output_muted`.
    pub fn audio_output_muted(&self) -> bool {
        let _g = lock_mutex(&self.lock);
        self.output_muted_unlocked()
    }

    /// C: `audio_osd_text` — compact audio description for the OSD,
    /// shared by the SDL_Renderer and the OpenGL presentation paths.
    pub fn audio_osd_text(&self) -> String {
        let _g = lock_mutex(&self.lock);
        self.audio_osd_text_unlocked()
    }

    fn audio_osd_text_unlocked(&self) -> String {
        if self.streaming {
            if self.bt_playing {
                return format!(
                    "{} -> {}",
                    audio_bitstream_osd_name(self.bitstream),
                    audio_channel_layout_name(if self.playback.channels != 0 {
                        self.playback.channels
                    } else {
                        2
                    })
                );
            } else if self.output_muted_unlocked() {
                if self.non_pcm || self.preamble_muted {
                    return format!("{} (Muted)", audio_bitstream_osd_name(self.bitstream));
                } else {
                    return "Audio (Muted)".to_string();
                }
            } else {
                return format!(
                    "L-PCM {}kHz {}",
                    (self.format_rate + 500) / 1000,
                    audio_channel_layout_name(if self.playback.channels != 0 {
                        self.playback.channels
                    } else {
                        2
                    })
                );
            }
        }

        if self.sdl_ready && self.dma_ready {
            "No HDMI audio".to_string()
        } else {
            "Audio unavailable".to_string()
        }
    }

    /// C: `audio_log_tick` (1 Hz status line from the render loop).
    pub fn audio_log_tick(&mut self) {
        let _g = lock_guard!(&self.lock);

        if self.streaming && self.bt_playing {
            println!(
                "[AUDIO] Decoding {} -> {} | bursts {} | frames {} | errors {}",
                audio_bitstream_name(self.bitstream),
                audio_channel_layout_name(if self.playback.channels != 0 {
                    self.playback.channels
                } else {
                    2
                }),
                self.bt.bursts,
                self.bt.frames_decoded,
                self.bt.decode_errors
            );
        } else if self.streaming && self.output_muted_unlocked() {
            let dma_delta = self.dma_blocks - self.last_dma_blocks;

            println!(
                "[AUDIO] {} (muted) | DMA {} blocks/s | SDL output disabled",
                if self.non_pcm || self.preamble_muted {
                    audio_bitstream_name(self.bitstream)
                } else {
                    "LPCM verification"
                },
                dma_delta
            );
            self.last_dma_blocks = self.dma_blocks;
        } else if self.streaming && self.playback.dev != 0 {
            let dma_delta = self.dma_blocks - self.last_dma_blocks;
            let queued_delta = self.queued_blocks - self.last_queued_blocks;
            let dropped_delta = self.dropped_blocks - self.last_dropped_blocks;

            println!(
                "[AUDIO] {} Hz {} ch {}-bit | DMA {} blocks/s | queued {}/s | dropped {}/s | underruns {} | SDL {} B | peak {}",
                self.format_rate,
                self.format_channels,
                self.format_bits,
                dma_delta,
                queued_delta,
                dropped_delta,
                self.underruns,
                unsafe { super::sdl_ffi::SDL_GetQueuedAudioSize(self.playback.dev) },
                self.peak
            );
            self.last_dma_blocks = self.dma_blocks;
            self.last_queued_blocks = self.queued_blocks;
            self.last_dropped_blocks = self.dropped_blocks;
            self.peak = 0;
        }
    }
}

impl Default for AudioStream {
    fn default() -> Self {
        Self::new()
    }
}

// ---------------------------------------------------------------------------
// Worker thread
// ---------------------------------------------------------------------------

/// Raw AudioStream pointer for the worker thread.
///
/// SAFETY: the pointer targets the AudioStream owned by the main loop;
/// the main loop joins the worker (audio_worker_stop) before the
/// AudioStream is dropped or moved, so the pointer stays valid for the
/// thread's whole lifetime. All access inside the thread happens under
/// `as->lock`, mirroring C's pthread mutex discipline.
struct WorkerPtr(*mut AudioStream);

unsafe impl Send for WorkerPtr {}

/// C: `audio_worker_thread` — the FPGA has only two 20 ms audio
/// ping-pong slots; a dedicated worker polls every few ms so
/// SDL_RenderPresent() (VSync/compositor) cannot starve the ring.
fn audio_worker_main(ptr: WorkerPtr) {
    let as_ptr = ptr.0;

    loop {
        {
            // SAFETY: see WorkerPtr; the main loop keeps the AudioStream
            // alive until after audio_worker_stop joins this thread, and
            // every access below happens under the lock.
            let _g = lock_guard!(unsafe { &(*as_ptr).lock });
            // SAFETY: under the lock; see WorkerPtr.
            if unsafe { (*as_ptr).worker_stop.load(Ordering::Acquire) } {
                break;
            }
            // SAFETY: under the lock; see WorkerPtr.
            unsafe { (*as_ptr).audio_drain_dma() };
        }
        // C: nanosleep({0, AUDIO_DMA_POLL_MS * 1000000L}).
        std::thread::sleep(std::time::Duration::from_millis(AUDIO_DMA_POLL_MS));
    }
}

/// Lock helper: poison-tolerant (a panicking worker must not wedge the
/// main loop; C's pthread mutex has no poisoning).
fn lock_mutex(m: &Mutex<()>) -> MutexGuard<'_, ()> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Lock a struct's `lock` field without tying the guard's lifetime to a
/// borrow of the struct, so the caller can keep accessing fields while
/// the guard is live — exactly the C sections that hold `as->lock`
/// across field accesses (audio_stop_capture, audio_switch_layout, the
/// audio_handle_format state-set, audio_log_tick, the worker loop).
///
/// SAFETY: the guard borrows only the Mutex (interior mutability); every
/// field access made while the guard is live is serialized by it,
/// mirroring C's pthread mutex discipline. The struct must outlive the
/// guard (all guards here are scoped locals of methods on the struct or
/// of the worker, which the main loop joins before teardown).
macro_rules! lock_guard {
    ($lock:expr) => {{
        let lock_ptr = ($lock) as *const Mutex<()>;
        lock_mutex(unsafe { &*lock_ptr })
    }};
}

pub(crate) use lock_guard;

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex as StdMutex;

    /// Serializes tests that touch the process-global channel mode /
    /// gain state.
    static TEST_SERIAL: StdMutex<()> = StdMutex::new(());

    fn serial() -> std::sync::MutexGuard<'static, ()> {
        TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner())
    }

    #[test]
    fn channel_mode_names_and_parse() {
        let _g = serial();
        assert_eq!(audio_channel_mode_name(AUDIO_CHANNELS_AUTO), "auto");
        assert_eq!(audio_channel_mode_name(AUDIO_CHANNELS_STEREO), "stereo");
        assert_eq!(audio_channel_mode_name(AUDIO_CHANNELS_5_1), "5.1");
        assert_eq!(audio_channel_mode_name(AUDIO_CHANNELS_7_1), "7.1");
        assert_eq!(audio_channel_mode_name(99), "auto");

        assert_eq!(audio_channel_mode_parse("auto"), Some(AUDIO_CHANNELS_AUTO));
        assert_eq!(
            audio_channel_mode_parse("SOURCE"),
            Some(AUDIO_CHANNELS_AUTO)
        );
        assert_eq!(
            audio_channel_mode_parse("stereo"),
            Some(AUDIO_CHANNELS_STEREO)
        );
        assert_eq!(audio_channel_mode_parse("2"), Some(AUDIO_CHANNELS_STEREO));
        assert_eq!(audio_channel_mode_parse("2.0"), Some(AUDIO_CHANNELS_STEREO));
        assert_eq!(audio_channel_mode_parse("5.1"), Some(AUDIO_CHANNELS_5_1));
        assert_eq!(audio_channel_mode_parse("6"), Some(AUDIO_CHANNELS_5_1));
        assert_eq!(audio_channel_mode_parse("7.1"), Some(AUDIO_CHANNELS_7_1));
        assert_eq!(audio_channel_mode_parse("8"), Some(AUDIO_CHANNELS_7_1));
        assert_eq!(audio_channel_mode_parse(""), None);
        assert_eq!(audio_channel_mode_parse("5"), None);
        assert_eq!(audio_channel_mode_parse("garbage"), None);
    }

    #[test]
    fn output_channels_follow_mode() {
        let _g = serial();
        audio_channel_mode_set(AUDIO_CHANNELS_AUTO);
        assert_eq!(audio_output_channels(2), 2);
        assert_eq!(audio_output_channels(4), 2);
        assert_eq!(audio_output_channels(6), 6);
        assert_eq!(audio_output_channels(8), 8);
        audio_channel_mode_set(AUDIO_CHANNELS_STEREO);
        assert_eq!(audio_output_channels(8), 2);
        audio_channel_mode_set(AUDIO_CHANNELS_5_1);
        assert_eq!(audio_output_channels(2), 6);
        audio_channel_mode_set(AUDIO_CHANNELS_7_1);
        assert_eq!(audio_output_channels(2), 8);
        audio_channel_mode_set(AUDIO_CHANNELS_AUTO);
    }

    #[test]
    fn layout_and_bitstream_names() {
        assert_eq!(audio_channel_layout_name(2), "Stereo");
        assert_eq!(audio_channel_layout_name(6), "5.1");
        assert_eq!(audio_channel_layout_name(8), "7.1");
        assert_eq!(audio_channel_layout_name(4), "Stereo");

        assert_eq!(
            audio_bitstream_name(AudioBitstreamKind::Ac3),
            "Dolby Digital AC-3 (5.1)"
        );
        assert_eq!(audio_bitstream_name(AudioBitstreamKind::Dts), "DTS (5.1)");
        assert_eq!(
            audio_bitstream_name(AudioBitstreamKind::Other),
            "unknown compressed stream"
        );
        assert_eq!(audio_bitstream_name(AudioBitstreamKind::None), "non-PCM");

        assert_eq!(
            audio_bitstream_osd_name(AudioBitstreamKind::Ac3),
            "Dolby Digital"
        );
        assert_eq!(audio_bitstream_osd_name(AudioBitstreamKind::Dts), "DTS");
        assert_eq!(
            audio_bitstream_osd_name(AudioBitstreamKind::Other),
            "Bitstream"
        );
        assert_eq!(
            audio_bitstream_osd_name(AudioBitstreamKind::None),
            "Bitstream"
        );
    }

    #[test]
    fn pcm_read_write_saturate() {
        // S16 little-endian.
        assert_eq!(audio_pcm_read(&[0x00, 0x40], 2), 16384);
        assert_eq!(audio_pcm_read(&[0x00, 0xC0], 2), -16384);
        // S24_3LE left-aligned: bytes 12 34 56 -> 0x56341200.
        assert_eq!(
            audio_pcm_read(&[0x12, 0x34, 0x56], 3),
            0x5634_1200u32 as i32
        );
        // C reads exactly three bytes even for sample_bytes == 4.
        assert_eq!(
            audio_pcm_read(&[0x12, 0x34, 0x56, 0x78], 4),
            0x5634_1200u32 as i32
        );

        let mut buf = [0u8; 4];
        audio_pcm_write(&mut buf, 2, -2);
        assert_eq!(&buf[..2], &[0xFE, 0xFF]);
        audio_pcm_write(&mut buf, 4, 0x5634_1200u32 as i32);
        assert_eq!(buf, [0x00, 0x12, 0x34, 0x56]);

        assert_eq!(audio_pcm_saturate(40000, 2), 32767);
        assert_eq!(audio_pcm_saturate(-40000, 2), -32768);
        assert_eq!(audio_pcm_saturate(12345, 2), 12345);
        assert_eq!(audio_pcm_saturate(3_000_000_000, 4), 2147483647);
        assert_eq!(audio_pcm_saturate(-3_000_000_000, 4), -2147483648);
        assert_eq!(audio_pcm_saturate(1_000_000_000, 4), 1_000_000_000);
    }

    /// Build a fake DMA descriptor for convert_pcm tests.
    fn fake_dma(channels: u32, dma_channels: u32, sample_bits: u32) -> Audio {
        let mut a = Audio::new();
        a.channels = channels;
        a.dma_channels = dma_channels;
        a.sample_bits = sample_bits;
        a.sample_bytes = sample_bits / 8;
        a
    }

    fn put_s16(buf: &mut [u8], frame: usize, slot: usize, dma_ch: usize, v: i16) {
        let off = frame * dma_ch * 2 + slot * 2;
        buf[off..off + 2].copy_from_slice(&v.to_le_bytes());
    }

    fn get_s16(buf: &[u8], frame: usize, ch: usize, out_ch: usize) -> i16 {
        let off = frame * out_ch * 2 + ch * 2;
        i16::from_le_bytes([buf[off], buf[off + 1]])
    }

    #[test]
    fn convert_pcm_guards() {
        let dma = fake_dma(2, 2, 16);
        let src = [0u8; 64];
        let mut dst = [0u8; 64];
        // Unsupported out_channels.
        assert_eq!(audio_convert_pcm(&dma, 4, &src, &mut dst), 0);
        // Zero dma_channels.
        let d0 = fake_dma(2, 0, 16);
        assert_eq!(audio_convert_pcm(&d0, 2, &src, &mut dst), 0);
        // Empty src.
        assert_eq!(audio_convert_pcm(&dma, 2, &[], &mut dst), 0);
        // dst too small for one frame.
        let mut tiny = [0u8; 2];
        assert_eq!(audio_convert_pcm(&dma, 2, &src, &mut tiny), 0);
    }

    #[test]
    fn convert_pcm_stereo_passthrough() {
        let dma = fake_dma(2, 2, 16);
        let mut src = [0u8; 8]; // 2 frames of 2ch S16
        put_s16(&mut src, 0, 0, 2, 1000);
        put_s16(&mut src, 0, 1, 2, -1000);
        put_s16(&mut src, 1, 0, 2, 2000);
        put_s16(&mut src, 1, 1, 2, -2000);
        let mut dst = [0u8; 8];
        let n = audio_convert_pcm(&dma, 2, &src, &mut dst);
        assert_eq!(n, 8);
        assert_eq!(get_s16(&dst, 0, 0, 2), 1000);
        assert_eq!(get_s16(&dst, 0, 1, 2), -1000);
        assert_eq!(get_s16(&dst, 1, 0, 2), 2000);
        assert_eq!(get_s16(&dst, 1, 1, 2), -2000);
    }

    #[test]
    fn convert_pcm_bs775_downmix_51() {
        // 5.1 source (6ch in 8 DMA slots), all slots = 8192.
        // left = 8192*(32768 + 23170 + 23170) >> 15 = 19777 exactly.
        let dma = fake_dma(6, 8, 16);
        let mut src = [0u8; 16]; // 1 frame, 8 slots
        for slot in 0..8 {
            put_s16(&mut src, 0, slot, 8, 8192);
        }
        let mut dst = [0u8; 4];
        let n = audio_convert_pcm(&dma, 2, &src, &mut dst);
        assert_eq!(n, 4);
        assert_eq!(get_s16(&dst, 0, 0, 2), 19777);
        assert_eq!(get_s16(&dst, 0, 1, 2), 19777);
    }

    #[test]
    fn convert_pcm_bs775_downmix_71_adds_rear_at_minus6db() {
        // 7.1 source, all 8 slots = 8192:
        // left = 8192*(32768 + 23170 + 23170 + 16384) >> 15 = 23873.
        let dma = fake_dma(8, 8, 16);
        let mut src = [0u8; 16];
        for slot in 0..8 {
            put_s16(&mut src, 0, slot, 8, 8192);
        }
        let mut dst = [0u8; 4];
        let n = audio_convert_pcm(&dma, 2, &src, &mut dst);
        assert_eq!(n, 4);
        assert_eq!(get_s16(&dst, 0, 0, 2), 23873);
        assert_eq!(get_s16(&dst, 0, 1, 2), 23873);
    }

    #[test]
    fn convert_pcm_downmix_discards_lfe() {
        // Only LFE (slot 3) non-zero -> silent stereo output.
        let dma = fake_dma(6, 8, 16);
        let mut src = [0u8; 16];
        put_s16(&mut src, 0, 3, 8, 30000);
        let mut dst = [0u8; 4];
        audio_convert_pcm(&dma, 2, &src, &mut dst);
        assert_eq!(get_s16(&dst, 0, 0, 2), 0);
        assert_eq!(get_s16(&dst, 0, 1, 2), 0);
    }

    #[test]
    fn convert_pcm_downmix_saturates() {
        let dma = fake_dma(6, 8, 16);
        let mut src = [0u8; 16];
        for slot in 0..8 {
            put_s16(&mut src, 0, slot, 8, 32767);
        }
        let mut dst = [0u8; 4];
        audio_convert_pcm(&dma, 2, &src, &mut dst);
        assert_eq!(get_s16(&dst, 0, 0, 2), 32767);
        assert_eq!(get_s16(&dst, 0, 1, 2), 32767);
    }

    #[test]
    fn convert_pcm_discrete_51_passthrough() {
        // 6ch source -> 6ch out: identity on slots 0..5.
        let dma = fake_dma(6, 8, 16);
        let mut src = [0u8; 16];
        for slot in 0..8 {
            put_s16(&mut src, 0, slot, 8, (slot as i16 + 1) * 100);
        }
        let mut dst = [0u8; 12];
        let n = audio_convert_pcm(&dma, 6, &src, &mut dst);
        assert_eq!(n, 12);
        for ch in 0..6 {
            assert_eq!(get_s16(&dst, 0, ch, 6), (ch as i16 + 1) * 100);
        }
    }

    #[test]
    fn convert_pcm_upmix_silences_missing_channels() {
        // 6ch source -> 8ch out: out channels 6,7 (slots 6,7 >= in_ch=6)
        // are silenced; no 7.1 remap because in_ch < 8.
        let dma = fake_dma(6, 8, 16);
        let mut src = [0u8; 16];
        for slot in 0..8 {
            put_s16(&mut src, 0, slot, 8, (slot as i16 + 1) * 100);
        }
        let mut dst = [0u8; 16];
        let n = audio_convert_pcm(&dma, 8, &src, &mut dst);
        assert_eq!(n, 16);
        for ch in 0..6 {
            assert_eq!(get_s16(&dst, 0, ch, 8), (ch as i16 + 1) * 100);
        }
        assert_eq!(get_s16(&dst, 0, 6, 8), 0);
        assert_eq!(get_s16(&dst, 0, 7, 8), 0);
    }

    #[test]
    fn convert_pcm_71_remap() {
        // 8ch -> 8ch: SMPTE order remap [FL,FR,FC,LFE,RL,RR,SL,SR].
        let dma = fake_dma(8, 8, 16);
        let mut src = [0u8; 16];
        for slot in 0..8 {
            put_s16(&mut src, 0, slot, 8, (slot as i16 + 1) * 100);
        }
        let mut dst = [0u8; 16];
        let n = audio_convert_pcm(&dma, 8, &src, &mut dst);
        assert_eq!(n, 16);
        // out ch -> source slot: 0->0, 1->1, 2->2, 3->3, 4->6, 5->7, 6->4, 7->5
        let expect = [100, 200, 300, 400, 700, 800, 500, 600];
        for (ch, &e) in expect.iter().enumerate() {
            assert_eq!(get_s16(&dst, 0, ch, 8), e, "ch {}", ch);
        }
    }

    #[test]
    fn convert_pcm_s24_widened_to_s32() {
        // 24-bit stereo carrier: 3 bytes per sample, widened to 4-byte
        // S32LSB (left-aligned).
        let dma = fake_dma(2, 2, 24);
        // frame: ch0 = 12 34 56, ch1 = 78 9A BC
        let src: [u8; 6] = [0x12, 0x34, 0x56, 0x78, 0x9A, 0xBC];
        let mut dst = [0u8; 8];
        let n = audio_convert_pcm(&dma, 2, &src, &mut dst);
        assert_eq!(n, 8);
        // ch0 read = 0x56341200, written as 4-byte LE.
        assert_eq!(&dst[0..4], &[0x00, 0x12, 0x34, 0x56]);
        assert_eq!(&dst[4..8], &[0x00, 0x78, 0x9A, 0xBC]);
    }

    #[test]
    fn convert_pcm_clamps_frames_to_dst() {
        let dma = fake_dma(2, 2, 16);
        let src = [0u8; 16]; // 4 frames
        let mut dst = [0u8; 4]; // room for 1 frame only
        let n = audio_convert_pcm(&dma, 2, &src, &mut dst);
        assert_eq!(n, 4);
    }

    #[test]
    fn iec61937_preamble_parse() {
        // Little-endian word order, Pc = 0x0001 (AC-3).
        let le_ac3 = [0x72, 0xf8, 0x1f, 0x4e, 0x01, 0x00];
        assert_eq!(audio_parse_iec61937_preamble(&le_ac3), Some(0x01));
        // Little-endian, Pc = 0x000b (DTS).
        let le_dts = [0x72, 0xf8, 0x1f, 0x4e, 0x0b, 0x00];
        assert_eq!(audio_parse_iec61937_preamble(&le_dts), Some(0x0b));
        // Big-endian byte order, Pc = 0x0100 -> value 0x00, alt 0x01.
        let be_ac3 = [0xf8, 0x72, 0x4e, 0x1f, 0x01, 0x00];
        assert_eq!(audio_parse_iec61937_preamble(&be_ac3), Some(0x01));
        // Pc[12:8] fallback: pc = 0x0b00 -> value 0x00, alt 0x0b.
        let alt_dts = [0x72, 0xf8, 0x1f, 0x4e, 0x00, 0x0b];
        assert_eq!(audio_parse_iec61937_preamble(&alt_dts), Some(0x0b));
        // NULL burst type 0x00 is a valid preamble.
        let null_burst = [0x72, 0xf8, 0x1f, 0x4e, 0x00, 0x00];
        assert_eq!(audio_parse_iec61937_preamble(&null_burst), Some(0x00));
        // Bad sync.
        let bad = [0x00, 0xf8, 0x1f, 0x4e, 0x01, 0x00];
        assert_eq!(audio_parse_iec61937_preamble(&bad), None);
        // Too short.
        assert_eq!(audio_parse_iec61937_preamble(&[0x72, 0xf8]), None);
    }

    #[test]
    fn scan_bitstream_detects_and_names() {
        let _g = serial();
        let mut ast = AudioStream::new();

        // Clean PCM -> false, kind untouched.
        let pcm = [0u8; 64];
        assert!(!ast.audio_scan_bitstream(pcm.as_ptr(), pcm.len()));
        assert_eq!(ast.bitstream, AudioBitstreamKind::None);

        // AC-3 preamble at offset 3.
        let mut buf = [0u8; 64];
        buf[3..9].copy_from_slice(&[0x72, 0xf8, 0x1f, 0x4e, 0x01, 0x00]);
        assert!(ast.audio_scan_bitstream(buf.as_ptr(), buf.len()));
        assert_eq!(ast.bitstream, AudioBitstreamKind::Ac3);
        assert_eq!(ast.bitstream_type, 0x01);

        // DTS preamble changes the kind.
        let mut buf2 = [0u8; 64];
        buf2[0..6].copy_from_slice(&[0x72, 0xf8, 0x1f, 0x4e, 0x0b, 0x00]);
        assert!(ast.audio_scan_bitstream(buf2.as_ptr(), buf2.len()));
        assert_eq!(ast.bitstream, AudioBitstreamKind::Dts);
        assert_eq!(ast.bitstream_type, 0x0b);

        // Unknown type -> Other.
        let mut buf3 = [0u8; 64];
        buf3[0..6].copy_from_slice(&[0x72, 0xf8, 0x1f, 0x4e, 0x07, 0x00]);
        assert!(ast.audio_scan_bitstream(buf3.as_ptr(), buf3.len()));
        assert_eq!(ast.bitstream, AudioBitstreamKind::Other);
        assert_eq!(ast.bitstream_type, 0x07);
    }

    #[test]
    fn scan_bitstream_null_burst_counts() {
        let _g = serial();
        let mut ast = AudioStream::new();

        // NULL burst without AC-3 sync: still bitstream, kind unchanged.
        let mut buf = [0u8; 64];
        buf[0..6].copy_from_slice(&[0x72, 0xf8, 0x1f, 0x4e, 0x00, 0x00]);
        assert!(ast.audio_scan_bitstream(buf.as_ptr(), buf.len()));
        assert_eq!(ast.bitstream, AudioBitstreamKind::None);

        // NULL burst with AC-3 sync 77 0B at i+8/i+9 -> named AC-3.
        let mut buf2 = [0u8; 64];
        buf2[0..6].copy_from_slice(&[0x72, 0xf8, 0x1f, 0x4e, 0x00, 0x00]);
        buf2[8] = 0x77;
        buf2[9] = 0x0b;
        assert!(ast.audio_scan_bitstream(buf2.as_ptr(), buf2.len()));
        assert_eq!(ast.bitstream, AudioBitstreamKind::Ac3);
        assert_eq!(ast.bitstream_type, 0x01);
    }

    #[test]
    fn apply_gain_unity_passthrough() {
        let _g = serial();
        G_AUDIO_GAIN_BITS.store(float_to_bits(1.0), Ordering::Relaxed);
        G_AUDIO_MUTE_FLAG.store(0, Ordering::Relaxed);
        let mut ast = AudioStream::new();
        ast.gain_current = 1.0;
        ast.playback.bits = 16;
        ast.playback.rate = 48000;
        ast.playback.channels = 2;

        let data = [1u8, 2, 3, 4];
        let (ptr, len) = ast.audio_apply_gain(data.as_ptr(), data.len());
        assert_eq!(ptr, data.as_ptr());
        assert_eq!(len, data.len());
    }

    #[test]
    fn apply_gain_steady_half() {
        let _g = serial();
        G_AUDIO_GAIN_BITS.store(float_to_bits(0.5), Ordering::Relaxed);
        G_AUDIO_MUTE_FLAG.store(0, Ordering::Relaxed);
        let mut ast = AudioStream::new();
        ast.gain_current = 0.5; // already at target: delta == 0
        ast.playback.bits = 16;
        ast.playback.rate = 48000;
        ast.playback.channels = 2;

        let mut data = Vec::new();
        for v in [16384i16, -16384, 1000, -1000] {
            data.extend_from_slice(&v.to_le_bytes());
        }
        let (ptr, len) = ast.audio_apply_gain(data.as_ptr(), data.len());
        assert_eq!(len, data.len());
        assert_ne!(ptr, data.as_ptr()); // scaled into the scratch
        let out = unsafe { parts_to_slice(ptr, len) };
        assert_eq!(i16::from_le_bytes([out[0], out[1]]), 8192);
        assert_eq!(i16::from_le_bytes([out[2], out[3]]), -8192);
        assert_eq!(i16::from_le_bytes([out[4], out[5]]), 500);
        assert_eq!(i16::from_le_bytes([out[6], out[7]]), -500);
        G_AUDIO_GAIN_BITS.store(float_to_bits(1.0), Ordering::Relaxed);
    }

    #[test]
    fn apply_gain_clamps_output() {
        let _g = serial();
        G_AUDIO_GAIN_BITS.store(float_to_bits(1.5), Ordering::Relaxed);
        G_AUDIO_MUTE_FLAG.store(0, Ordering::Relaxed);
        let mut ast = AudioStream::new();
        ast.gain_current = 1.5;
        ast.playback.bits = 16;
        ast.playback.rate = 48000;
        ast.playback.channels = 2;

        let mut data = Vec::new();
        for v in [32767i16, -32768] {
            data.extend_from_slice(&v.to_le_bytes());
        }
        let (ptr, len) = ast.audio_apply_gain(data.as_ptr(), data.len());
        let out = unsafe { parts_to_slice(ptr, len) };
        // 32767 * 1.5 = 49150.5 -> clamped to 32767.
        assert_eq!(i16::from_le_bytes([out[0], out[1]]), 32767);
        // -32768 * 1.5 = -49152 -> clamped to -32768.
        assert_eq!(i16::from_le_bytes([out[2], out[3]]), -32768);
        G_AUDIO_GAIN_BITS.store(float_to_bits(1.0), Ordering::Relaxed);
    }

    #[test]
    fn apply_gain_mute_ramps_to_zero() {
        let _g = serial();
        G_AUDIO_GAIN_BITS.store(float_to_bits(1.0), Ordering::Relaxed);
        G_AUDIO_MUTE_FLAG.store(1, Ordering::Relaxed);
        let mut ast = AudioStream::new();
        ast.gain_current = 1.0;
        // rate 1000 -> ramp_samples = 1000*20/1000 = 20 samples.
        ast.playback.bits = 16;
        ast.playback.rate = 1000;
        ast.playback.channels = 2;

        let mut data = Vec::new();
        for _ in 0..40 {
            data.extend_from_slice(&10000i16.to_le_bytes());
        }
        let (ptr, len) = ast.audio_apply_gain(data.as_ptr(), data.len());
        let out = unsafe { parts_to_slice(ptr, len) };
        // First frame: current steps to 0.95 before scaling.
        assert_eq!(i16::from_le_bytes([out[0], out[1]]), 9500);
        assert_eq!(i16::from_le_bytes([out[2], out[3]]), 9500);
        // After 20 ramp steps (40 samples = 20 frames at 2ch) the gain
        // has reached the target and stays clamped there.
        assert_eq!(i16::from_le_bytes([out[76], out[77]]), 0);
        assert_eq!(i16::from_le_bytes([out[78], out[79]]), 0);
        assert_eq!(ast.gain_current, 0.0);
        G_AUDIO_MUTE_FLAG.store(0, Ordering::Relaxed);
    }

    #[test]
    fn apply_gain_s32_path() {
        let _g = serial();
        G_AUDIO_GAIN_BITS.store(float_to_bits(0.5), Ordering::Relaxed);
        G_AUDIO_MUTE_FLAG.store(0, Ordering::Relaxed);
        let mut ast = AudioStream::new();
        ast.gain_current = 0.5;
        ast.playback.bits = 24; // > 16 -> 4-byte samples
        ast.playback.rate = 48000;
        ast.playback.channels = 2;

        let mut data = Vec::new();
        for v in [1_000_000_000i32, -1_000_000_000] {
            data.extend_from_slice(&v.to_le_bytes());
        }
        let (ptr, len) = ast.audio_apply_gain(data.as_ptr(), data.len());
        let out = unsafe { parts_to_slice(ptr, len) };
        assert_eq!(
            i32::from_le_bytes([out[0], out[1], out[2], out[3]]),
            500_000_000
        );
        assert_eq!(
            i32::from_le_bytes([out[4], out[5], out[6], out[7]]),
            -500_000_000
        );
        G_AUDIO_GAIN_BITS.store(float_to_bits(1.0), Ordering::Relaxed);
    }

    #[test]
    fn hotkey_gain_clamps_and_unmutes() {
        let _g = serial();
        G_AUDIO_GAIN_BITS.store(float_to_bits(1.0), Ordering::Relaxed);
        G_AUDIO_MUTE_FLAG.store(1, Ordering::Relaxed);

        // Positive delta unmutes.
        unsafe { audio_hotkey_set_gain(0.25, std::ptr::null_mut()) };
        assert!(!audio_mute_flag());
        assert_eq!(audio_gain_value(), 1.25);

        // Clamps at 1.5.
        unsafe { audio_hotkey_set_gain(1.0, std::ptr::null_mut()) };
        assert_eq!(audio_gain_value(), 1.5);

        // Clamps at 0.0.
        unsafe { audio_hotkey_set_gain(-10.0, std::ptr::null_mut()) };
        assert_eq!(audio_gain_value(), 0.0);

        // Toggle mute.
        assert!(!audio_mute_flag());
        unsafe { audio_hotkey_toggle_mute(std::ptr::null_mut()) };
        assert!(audio_mute_flag());
        unsafe { audio_hotkey_toggle_mute(std::ptr::null_mut()) };
        assert!(!audio_mute_flag());

        G_AUDIO_GAIN_BITS.store(float_to_bits(1.0), Ordering::Relaxed);
    }

    #[test]
    fn output_muted_logic() {
        let _g = serial();
        let mut ast = AudioStream::new();
        // Not streaming, nothing verified -> muted.
        assert!(ast.audio_output_muted());
        ast.lpcm_verified = true;
        assert!(!ast.audio_output_muted());
        ast.non_pcm = true;
        assert!(ast.audio_output_muted());
        // Bitstream playing on a live device -> not muted.
        ast.bt_playing = true;
        ast.playback.dev = 1; // fake non-zero id; no SDL call is made here
        assert!(!ast.audio_output_muted());
        ast.playback.dev = 0;
        assert!(ast.audio_output_muted());
    }

    #[test]
    fn osd_text_states() {
        let _g = serial();
        let mut ast = AudioStream::new();
        assert_eq!(ast.audio_osd_text(), "Audio unavailable");
        ast.sdl_ready = true;
        ast.dma_ready = true;
        assert_eq!(ast.audio_osd_text(), "No HDMI audio");

        ast.streaming = true;
        ast.lpcm_verified = true;
        ast.format_rate = 48000;
        ast.playback.channels = 2;
        assert_eq!(ast.audio_osd_text(), "L-PCM 48kHz Stereo");

        ast.playback.channels = 6;
        assert_eq!(ast.audio_osd_text(), "L-PCM 48kHz 5.1");

        ast.non_pcm = true;
        ast.bitstream = AudioBitstreamKind::Ac3;
        assert_eq!(ast.audio_osd_text(), "Dolby Digital (Muted)");

        ast.bt_playing = true;
        ast.playback.dev = 1;
        assert_eq!(ast.audio_osd_text(), "Dolby Digital -> 5.1");
        ast.playback.dev = 0;
        ast.bt_playing = false;

        ast.non_pcm = false;
        ast.preamble_muted = false;
        ast.lpcm_verified = false;
        assert_eq!(ast.audio_osd_text(), "Audio (Muted)");
    }

    #[test]
    fn stop_capture_resets_but_preserves_preamble_state() {
        let _g = serial();
        let mut ast = AudioStream::new();
        ast.streaming = true;
        ast.non_pcm = true;
        ast.preamble_muted = true; // must survive (PS5 quirk)
        ast.bitstream = AudioBitstreamKind::Ac3; // must survive
        ast.bitstream_type = 0x01;
        ast.lpcm_verified = true;
        ast.clean_blocks = 7;
        ast.bt_playing = true;
        ast.word_align_known = true;
        ast.format_rate = 48000;
        ast.format_channels = 6;
        ast.format_bits = 24;
        ast.format_lost_since = 5;
        ast.format_wait_since = 6;
        ast.format_wait_reported = true;
        ast.dma_blocks = 10;
        ast.queued_blocks = 9;
        ast.dropped_blocks = 1;
        ast.underruns = 2;
        ast.peak = 1234;
        ast.last_dma_blocks = 3;
        ast.last_queued_blocks = 3;
        ast.last_dropped_blocks = 3;

        ast.audio_stop_capture();

        assert!(!ast.streaming);
        assert!(!ast.non_pcm);
        assert!(ast.preamble_muted);
        assert_eq!(ast.bitstream, AudioBitstreamKind::Ac3);
        assert_eq!(ast.bitstream_type, 0x01);
        assert!(!ast.lpcm_verified);
        assert_eq!(ast.clean_blocks, 0);
        assert!(!ast.bt_playing);
        assert!(!ast.word_align_known);
        assert_eq!(ast.format_rate, 0);
        assert_eq!(ast.format_channels, 0);
        assert_eq!(ast.format_bits, 0);
        assert_eq!(ast.format_lost_since, 0);
        assert_eq!(ast.format_wait_since, 0);
        assert!(!ast.format_wait_reported);
        assert_eq!(ast.dma_blocks, 0);
        assert_eq!(ast.queued_blocks, 0);
        assert_eq!(ast.dropped_blocks, 0);
        assert_eq!(ast.underruns, 0);
        assert_eq!(ast.peak, 0);
        assert_eq!(ast.last_dma_blocks, 0);
        assert_eq!(ast.last_queued_blocks, 0);
        assert_eq!(ast.last_dropped_blocks, 0);
    }

    #[test]
    #[allow(clippy::field_reassign_with_default)] // C-style field setup reads clearer here
    fn handle_format_wait_and_lost_timers() {
        let _g = serial();
        let mut ast = AudioStream::new();
        let mut fmt = AudioFormat::default();
        fmt.valid = false;

        // Not streaming: first invalid poll starts the wait timer.
        ast.audio_handle_format(&fmt, 1000);
        assert_eq!(ast.format_wait_since, 1000);
        assert!(!ast.format_wait_reported);

        // Before FORMAT_WAIT_MS: no report.
        ast.audio_handle_format(&fmt, 1000 + AUDIO_FORMAT_WAIT_MS - 1);
        assert!(!ast.format_wait_reported);

        // At the threshold: reported once.
        ast.audio_handle_format(&fmt, 1000 + AUDIO_FORMAT_WAIT_MS);
        assert!(ast.format_wait_reported);

        // Streaming + lost: stop after AUDIO_LOST_STOP_MS.
        let mut as2 = AudioStream::new();
        as2.streaming = true;
        as2.audio_handle_format(&fmt, 5000);
        assert_eq!(as2.format_lost_since, 5000);
        assert!(as2.streaming);
        as2.audio_handle_format(&fmt, 5000 + AUDIO_LOST_STOP_MS);
        assert!(!as2.streaming);
    }

    #[test]
    #[allow(clippy::field_reassign_with_default)] // C-style field setup reads clearer here
    fn handle_format_unsupported_and_not_ready() {
        let _g = serial();
        let mut ast = AudioStream::new();

        // Unsupported channel count.
        let mut fmt = AudioFormat::default();
        fmt.valid = true;
        fmt.rate_hz = 48000;
        fmt.channels = 3;
        fmt.sample_bits = 16;
        ast.audio_handle_format(&fmt, 0);
        assert!(ast.unsupported_reported);
        assert!(!ast.streaming);

        // Supported format but sdl_ready == false -> no capture start,
        // no device open, no state change.
        let mut as2 = AudioStream::new();
        let mut ok = AudioFormat::default();
        ok.valid = true;
        ok.rate_hz = 48000;
        ok.channels = 2;
        ok.sample_bits = 16;
        as2.audio_handle_format(&ok, 0);
        assert!(!as2.streaming);
        assert_eq!(as2.format_rate, 0);
        assert!(!as2.unsupported_reported);

        // Non-PCM transport with transport != 0 is fine; LPCM with
        // transport != 0 is unsupported.
        let mut as3 = AudioStream::new();
        let mut lpcm_t = ok.clone();
        lpcm_t.transport = 1;
        as3.audio_handle_format(&lpcm_t, 0);
        assert!(as3.unsupported_reported);

        let mut as4 = AudioStream::new();
        let mut bs_t = ok;
        bs_t.non_pcm = true;
        bs_t.transport = 1;
        as4.audio_handle_format(&bs_t, 0);
        assert!(!as4.unsupported_reported);
    }

    #[test]
    fn stream_reset_audio_clears_transient_state() {
        let _g = serial();
        let mut ast = AudioStream::new();
        ast.last_it6805_poll = 1;
        ast.last_dma_poll = 2;
        ast.retry_after = 3;
        ast.unsupported_reported = true;
        ast.format_lost_since = 4;
        ast.format_wait_since = 5;
        ast.format_wait_reported = true;
        ast.last_error_ms = 6;

        ast.stream_reset_audio();

        assert_eq!(ast.last_it6805_poll, 0);
        assert_eq!(ast.last_dma_poll, 0);
        assert_eq!(ast.retry_after, 0);
        assert!(!ast.unsupported_reported);
        assert_eq!(ast.format_lost_since, 0);
        assert_eq!(ast.format_wait_since, 0);
        assert!(!ast.format_wait_reported);
        assert_eq!(ast.last_error_ms, 0);
    }

    #[test]
    fn worker_start_stop_smoke() {
        let _g = serial();
        let mut ast = AudioStream::new();
        // dma_ready == false -> the worker's drain_dma returns immediately.
        assert!(ast.audio_worker_start().is_ok());
        assert!(ast.worker_started.load(Ordering::Acquire));
        std::thread::sleep(std::time::Duration::from_millis(20));
        ast.audio_worker_stop();
        assert!(!ast.worker_started.load(Ordering::Acquire));
        // Stopping twice is a no-op.
        ast.audio_worker_stop();
    }

    #[test]
    fn layout_seq_bumps() {
        let _g = serial();
        let before = audio_layout_seq_load();
        let new = audio_bump_layout_seq();
        assert_eq!(new, before.wrapping_add(1));
        assert_eq!(audio_layout_seq_load(), new);
    }
}
