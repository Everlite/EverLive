// SPDX-License-Identifier: GPL-2.0-only
//! IEC 61937 (S/PDIF) AC-3/DTS bitstream decode and stereo downmix.
//!
//! Faithful port of `tools/opengc573-userd/src/gc573_user_bitstream.c`
//! (exp/native-framegen). The GC573 audio DMA delivers raw HDMI audio
//! subframes; for compressed sources these are IEC 61937 bursts (Pa/Pb
//! preamble, Pc burst info, Pd payload length) carrying AC-3 or DTS
//! frames. This module extracts the bursts, decodes them with libavcodec
//! and resamples the result to stereo S16_LE with libswresample.
//!
//! IEC 61937 burst layout (16-bit little-endian words):
//!   Pa = 0xF872, Pb = 0x4E1F, Pc bits 4:0 = data type (0x01 AC-3,
//!   0x0b DTS), Pd = payload length in bits, payload follows the 8-byte
//!   preamble and is 16-bit-word byte-swapped.
//!
//! Differences from C, all semantics-preserving:
//! - Buffer parameters become slices (`data: &[u8]`, `out_buf: &mut [u8]`);
//!   C null checks on them are unrepresentable. `feed` returns the bytes
//!   written as `Ok(usize)` instead of an out-pointer (C returns 0 and
//!   stores the count in `*out_bytes`).
//! - `find_preamble` returns `Option<usize>` instead of SIZE_MAX.
//! - Length arithmetic that could overflow in C (payload bits + 7,
//!   `pending_len + extra`) uses checked/wider math; the divergent cases
//!   are absurd inputs where C would overflow or read out of bounds.
//! - Like C, the caller must call [`BitstreamDecoder::close`]; there is no
//!   Drop impl (video.rs/audio.rs precedent). `init` on a live decoder
//!   leaks the old resources exactly like C's memset.
//!
//! FFmpeg FFI notes (`mod sys` below):
//! - Thin `extern "C"` declarations only, no wrapper crates; the crate
//!   links `libavutil`/`libavcodec`/`libswresample` exactly like the C
//!   opengc573-userd Makefile links `AV_LIBS`.
//! - The mirrored struct layouts and constants match the installed
//!   FFmpeg n9.1 headers (libavutil 61.19, libavcodec 63.24,
//!   libswresample 7.6) and are verified field-by-field against the C
//!   headers by `tests::ffi_layout_matches_headers`. Note that FFmpeg
//!   n9 renumbered the codec IDs (AC-3 = 86019, DTS = 86020); older
//!   FFmpeg releases used different values, so the mirrors are version
//!   specific.

use std::ffi::{c_int, c_void};

/// `GC573_BITSTREAM_MAX_PENDING_BYTES`.
pub const MAX_PENDING_BYTES: usize = 256 * 1024;
/// `GC573_BITSTREAM_MAX_BURST_BYTES`.
pub const MAX_BURST_BYTES: usize = 32768;

const IEC61937_PA_0: u8 = 0x72;
const IEC61937_PA_1: u8 = 0xf8;
const IEC61937_PB_0: u8 = 0x1f;
const IEC61937_PB_1: u8 = 0x4e;
const IEC61937_HEADER_BYTES: usize = 8;
const IEC61937_TYPE_AC3: u8 = 0x01;
const IEC61937_TYPE_DTS: u8 = 0x0b;

/// Port of `enum gc573_bitstream_codec`.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum BitstreamCodec {
    #[default]
    None = 0,
    Ac3 = 1,
    Dts = 2,
}

/// Port of `enum gc573_bitstream_word_align`: how the 16-bit IEC word
/// sits inside a 24-bit HDMI subframe.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum WordAlign {
    /// S24 sample = word << 8 (byte 0 padding).
    Msb = 0,
    /// S24 sample = word (byte 2 padding).
    Lsb = 1,
}

// ---------------------------------------------------------------------------
// FFmpeg FFI (thin declarations; layouts verified against the C headers)
// ---------------------------------------------------------------------------

#[allow(non_camel_case_types)]
pub mod sys {
    use std::ffi::{c_char, c_int, c_void};

    // Opaque FFmpeg types (only ever handled through pointers).
    pub enum AVCodec {}
    pub enum AVCodecContext {}
    pub enum SwrContext {}
    pub enum AVBufferRef {}
    pub enum AVDictionary {}
    pub enum AVFrameSideData {}
    pub enum AVPacketSideData {}
    pub enum AVChannelCustom {}

    /// `AV_CODEC_ID_AC3` — FFmpeg n9.1 (libavcodec 63); older releases
    /// used different numeric values.
    pub const AV_CODEC_ID_AC3: c_int = 86019;
    /// `AV_CODEC_ID_DTS` — FFmpeg n9.1 (libavcodec 63).
    pub const AV_CODEC_ID_DTS: c_int = 86020;
    /// `AV_SAMPLE_FMT_S16`.
    pub const AV_SAMPLE_FMT_S16: c_int = 1;
    /// `AV_ROUND_UP`.
    pub const AV_ROUND_UP: c_int = 3;
    /// `AVERROR_EOF` = -MKTAG('E','O','F',' ').
    pub const AVERROR_EOF: c_int = -541478725;

    /// `AVRational` (libavutil 61).
    #[repr(C)]
    #[derive(Clone, Copy)]
    pub struct AVRational {
        pub num: c_int,
        pub den: c_int,
    }

    /// The `u` union of `AVChannelLayout`.
    #[repr(C)]
    #[derive(Clone, Copy)]
    pub union AVChannelLayoutUnion {
        pub mask: u64,
        pub map: *mut AVChannelCustom,
    }

    /// `AVChannelLayout` (libavutil 61): 24 bytes, align 8.
    #[repr(C)]
    #[derive(Clone, Copy)]
    pub struct AVChannelLayout {
        pub order: c_int,
        pub nb_channels: c_int,
        pub u: AVChannelLayoutUnion,
        pub opaque: *mut c_void,
    }

    impl AVChannelLayout {
        /// The all-zero layout (C memset / `AV_CHANNEL_ORDER_UNSPEC`).
        pub const fn zeroed() -> Self {
            AVChannelLayout {
                order: 0,
                nb_channels: 0,
                u: AVChannelLayoutUnion { mask: 0 },
                opaque: std::ptr::null_mut(),
            }
        }
    }

    /// `AVFrame` (libavutil 61.19): 424 bytes, align 8. Only the fields
    /// the port reads are commented; the rest exist to keep the layout
    /// exact (verified by tests::ffi_layout_matches_headers).
    #[repr(C)]
    pub struct AVFrame {
        pub data: [*mut u8; 8],
        pub linesize: [c_int; 8],
        pub extended_data: *mut *mut u8,
        pub width: c_int,
        pub height: c_int,
        pub nb_samples: c_int,
        pub format: c_int,
        pub pict_type: c_int,
        pub sample_aspect_ratio: AVRational,
        pub pts: i64,
        pub pkt_dts: i64,
        pub time_base: AVRational,
        pub quality: c_int,
        pub opaque: *mut c_void,
        pub repeat_pict: c_int,
        pub sample_rate: c_int,
        pub buf: [*mut AVBufferRef; 8],
        pub extended_buf: *mut *mut AVBufferRef,
        pub nb_extended_buf: c_int,
        pub side_data: *mut *mut AVFrameSideData,
        pub nb_side_data: c_int,
        pub flags: c_int,
        pub color_range: c_int,
        pub color_primaries: c_int,
        pub color_trc: c_int,
        pub colorspace: c_int,
        pub chroma_location: c_int,
        pub best_effort_timestamp: i64,
        pub metadata: *mut AVDictionary,
        pub decode_error_flags: c_int,
        pub hw_frames_ctx: *mut AVBufferRef,
        pub opaque_ref: *mut AVBufferRef,
        pub crop_top: usize,
        pub crop_bottom: usize,
        pub crop_left: usize,
        pub crop_right: usize,
        pub private_ref: *mut c_void,
        pub ch_layout: AVChannelLayout,
        pub duration: i64,
        pub alpha_mode: c_int,
    }

    /// `AVPacket` (libavcodec 63): 104 bytes, align 8.
    #[repr(C)]
    pub struct AVPacket {
        pub buf: *mut AVBufferRef,
        pub pts: i64,
        pub dts: i64,
        pub data: *mut u8,
        pub size: c_int,
        pub stream_index: c_int,
        pub flags: c_int,
        pub side_data: *mut AVPacketSideData,
        pub side_data_elems: c_int,
        pub duration: i64,
        pub pos: i64,
        pub opaque: *mut c_void,
        pub opaque_ref: *mut AVBufferRef,
        pub time_base: AVRational,
    }

    #[link(name = "avutil")]
    #[link(name = "avcodec")]
    #[link(name = "swresample")]
    extern "C" {
        pub fn avcodec_find_decoder(id: c_int) -> *const AVCodec;
        pub fn avcodec_alloc_context3(codec: *const AVCodec) -> *mut AVCodecContext;
        pub fn avcodec_open2(
            avctx: *mut AVCodecContext,
            codec: *const AVCodec,
            options: *mut *mut AVDictionary,
        ) -> c_int;
        pub fn avcodec_free_context(avctx: *mut *mut AVCodecContext);
        pub fn avcodec_send_packet(avctx: *mut AVCodecContext, pkt: *const AVPacket) -> c_int;
        pub fn avcodec_receive_frame(avctx: *mut AVCodecContext, frame: *mut AVFrame) -> c_int;

        pub fn av_frame_alloc() -> *mut AVFrame;
        pub fn av_frame_free(frame: *mut *mut AVFrame);
        pub fn av_frame_unref(frame: *mut AVFrame);

        pub fn av_packet_alloc() -> *mut AVPacket;
        pub fn av_packet_free(pkt: *mut *mut AVPacket);
        pub fn av_packet_unref(pkt: *mut AVPacket);
        pub fn av_new_packet(pkt: *mut AVPacket, size: c_int) -> c_int;

        pub fn av_channel_layout_default(layout: *mut AVChannelLayout, nb_channels: c_int);
        pub fn av_channel_layout_uninit(layout: *mut AVChannelLayout);
        pub fn av_channel_layout_compare(
            chl: *const AVChannelLayout,
            chl1: *const AVChannelLayout,
        ) -> c_int;
        pub fn av_channel_layout_copy(
            dst: *mut AVChannelLayout,
            src: *const AVChannelLayout,
        ) -> c_int;

        pub fn swr_alloc_set_opts2(
            ps: *mut *mut SwrContext,
            out_ch_layout: *const AVChannelLayout,
            out_sample_fmt: c_int,
            out_sample_rate: c_int,
            in_ch_layout: *const AVChannelLayout,
            in_sample_fmt: c_int,
            in_sample_rate: c_int,
            log_offset: c_int,
            log_ctx: *mut c_void,
        ) -> c_int;
        pub fn swr_init(s: *mut SwrContext) -> c_int;
        pub fn swr_free(s: *mut *mut SwrContext);
        pub fn swr_convert(
            s: *mut SwrContext,
            out: *mut *mut u8,
            out_count: c_int,
            in_: *const *const u8,
            in_count: c_int,
        ) -> c_int;
        pub fn swr_get_delay(s: *mut SwrContext, base: i64) -> i64;
        pub fn swr_set_compensation(
            s: *mut SwrContext,
            sample_delta: c_int,
            compensation_distance: c_int,
        ) -> c_int;
        pub fn swr_get_out_samples(s: *mut SwrContext, in_samples: c_int) -> c_int;
        pub fn av_opt_set_int(
            obj: *mut c_void,
            name: *const c_char,
            val: i64,
            search_flags: c_int,
        ) -> c_int;

        pub fn av_rescale_rnd(a: i64, b: i64, c: i64, rnd: c_int) -> i64;
    }
}

// ---------------------------------------------------------------------------
// Pure IEC 61937 helpers
// ---------------------------------------------------------------------------

/// Port of `bitstream_find_preamble`: offset of the next Pa/Pb sync pair
/// that leaves room for a full 8-byte header, or None (C: SIZE_MAX).
fn find_preamble(data: &[u8]) -> Option<usize> {
    if data.len() < IEC61937_HEADER_BYTES {
        return None;
    }
    (0..=(data.len() - IEC61937_HEADER_BYTES)).find(|&i| {
        data[i] == IEC61937_PA_0
            && data[i + 1] == IEC61937_PA_1
            && data[i + 2] == IEC61937_PB_0
            && data[i + 3] == IEC61937_PB_1
    })
}

/// Port of `bitstream_data_type`: Pc bits 4:0, with the Pc[12:8]
/// fallback some implementations use.
fn data_type(pc: u16) -> u8 {
    let mut t = (pc & 0x1f) as u8;

    if t != IEC61937_TYPE_AC3 && t != IEC61937_TYPE_DTS {
        let alt = ((pc >> 8) & 0x1f) as u8;
        if alt == IEC61937_TYPE_AC3 || alt == IEC61937_TYPE_DTS {
            t = alt;
        }
    }

    t
}

/// Port of `bitstream_swap_words`: the payload is carried LSB-first in
/// 16-bit S/PDIF words; libavcodec wants the codec's normal MSB-first
/// elementary stream, so swap every word. Processes `min(dst, src)`
/// bytes (C trusts dst >= bytes and would overflow otherwise).
fn swap_words(dst: &mut [u8], src: &[u8]) {
    let bytes = dst.len().min(src.len());
    let mut i = 0;
    while i + 1 < bytes {
        dst[i] = src[i + 1];
        dst[i + 1] = src[i];
        i += 2;
    }
    if i < bytes {
        dst[i] = src[i];
    }
}

/// Port of `gc573_bitstream_unpack_iec_words`: compact the 16-bit IEC
/// words from HDMI samples. HDMI carries IEC 61937 in the first two
/// channels; in S24_3LE the word is normally MSB-aligned, which would
/// hide the Pa/Pb pair from a byte scan. Returns the number of bytes
/// written to `dst` (4 per stereo frame).
pub fn unpack_iec_words(
    src: &[u8],
    frame_bytes: u32,
    sample_bytes: u32,
    align: WordAlign,
    dst: &mut [u8],
) -> usize {
    // C: `if (!src || !dst || !frame_bytes || sample_bytes < 2 ||
    //         frame_bytes < 2U * sample_bytes) return 0;`
    // (u64 math: 2U * sample_bytes can wrap in C for absurd inputs.)
    if frame_bytes == 0 || sample_bytes < 2 || (frame_bytes as u64) < 2 * (sample_bytes as u64) {
        return 0;
    }
    let frame_bytes = frame_bytes as usize;
    let sample_bytes = sample_bytes as usize;

    let mut frames = src.len() / frame_bytes;
    let max_frames = dst.len() / 4;
    if frames > max_frames {
        frames = max_frames;
    }

    for i in 0..frames {
        // All reads stay inside frame i (frame_bytes >= 2*sample_bytes
        // guarantees the indices below are in range) and inside src
        // (i < src.len() / frame_bytes).
        let p = &src[i * frame_bytes..];
        let (left, right): (u16, u16) = if sample_bytes == 2 {
            // S16: the two channel words are already adjacent.
            (
                u16::from_le_bytes([p[0], p[1]]),
                u16::from_le_bytes([p[2], p[3]]),
            )
        } else if align == WordAlign::Lsb {
            (
                u16::from_le_bytes([p[0], p[1]]),
                u16::from_le_bytes([p[sample_bytes], p[sample_bytes + 1]]),
            )
        } else {
            // S24_3LE, MSB-aligned: upper 16 bits of each sample.
            (
                u16::from_le_bytes([p[1], p[2]]),
                u16::from_le_bytes([p[sample_bytes + 1], p[sample_bytes + 2]]),
            )
        };

        dst[4 * i] = (left & 0xff) as u8;
        dst[4 * i + 1] = (left >> 8) as u8;
        dst[4 * i + 2] = (right & 0xff) as u8;
        dst[4 * i + 3] = (right >> 8) as u8;
    }

    frames * 4
}

/// Port of `gc573_bitstream_has_preamble`: check for a Pa/Pb sync pair.
pub fn has_preamble(data: &[u8]) -> bool {
    if data.len() < 4 {
        return false;
    }
    (0..=(data.len() - 4)).any(|i| {
        data[i] == IEC61937_PA_0
            && data[i + 1] == IEC61937_PA_1
            && data[i + 2] == IEC61937_PB_0
            && data[i + 3] == IEC61937_PB_1
    })
}

// ---------------------------------------------------------------------------
// Decoder
// ---------------------------------------------------------------------------

/// Port of `struct gc573_bitstream_decoder`. All fields are public like
/// the C struct; the raw pointers are owned by this struct and released
/// by [`BitstreamDecoder::close`] (callers must call it, like C).
pub struct BitstreamDecoder {
    pub codec: BitstreamCodec,
    pub codec_ctx: *mut sys::AVCodecContext,
    pub frame: *mut sys::AVFrame,
    pub pkt: *mut sys::AVPacket,
    pub swr_ctx: *mut sys::SwrContext,

    pub out_rate_hz: c_int,
    pub out_channels: c_int,
    pub in_rate_hz: c_int,
    pub in_format: c_int,
    pub in_layout: sys::AVChannelLayout,

    pub pending: *mut u8,
    pub pending_len: usize,
    pub pending_cap: usize,

    pub bursts: u64,
    pub frames_decoded: u64,
    pub decode_errors: u64,
}

// SAFETY: the raw pointers are owned by this struct and released only in
// `close`/`init` (which take `&mut self`). The C streamer serializes all
// decoder calls with its `as->lock` mutex (audio worker thread and render
// loop never race); the Rust streamer port must keep the same discipline.
unsafe impl Send for BitstreamDecoder {}

impl Default for BitstreamDecoder {
    /// The all-zero state (C caller zero-initialises the struct).
    fn default() -> Self {
        BitstreamDecoder {
            codec: BitstreamCodec::None,
            codec_ctx: std::ptr::null_mut(),
            frame: std::ptr::null_mut(),
            pkt: std::ptr::null_mut(),
            swr_ctx: std::ptr::null_mut(),
            out_rate_hz: 0,
            out_channels: 0,
            in_rate_hz: 0,
            in_format: 0,
            in_layout: sys::AVChannelLayout::zeroed(),
            pending: std::ptr::null_mut(),
            pending_len: 0,
            pending_cap: 0,
            bursts: 0,
            frames_decoded: 0,
            decode_errors: 0,
        }
    }
}

impl BitstreamDecoder {
    pub fn new() -> Self {
        Self::default()
    }

    /// Port of `bitstream_reserve`: grow the reassembly buffer.
    fn reserve(&mut self, extra: usize) -> Result<(), i32> {
        // C: `size_t need = dec->pending_len + extra;` — checked here;
        // the overflow case is an absurd input where C would wrap.
        let Some(need) = self.pending_len.checked_add(extra) else {
            return Err(-libc::EOVERFLOW);
        };
        if need > MAX_PENDING_BYTES {
            return Err(-libc::EOVERFLOW);
        }
        if need <= self.pending_cap {
            return Ok(());
        }

        let mut cap = if self.pending_cap != 0 {
            self.pending_cap
        } else {
            16384
        };
        while cap < need {
            cap <<= 1;
        }
        if cap > MAX_PENDING_BYTES {
            cap = MAX_PENDING_BYTES;
        }

        // SAFETY: `self.pending` is either null or a live heap block from
        // a previous realloc; realloc preserves the old block on failure
        // (C relies on the same semantics). `cap` is in (0, 256 KiB].
        let buf = unsafe { libc::realloc(self.pending as *mut c_void, cap) as *mut u8 };
        if buf.is_null() {
            return Err(-libc::ENOMEM);
        }

        self.pending = buf;
        self.pending_cap = cap;
        Ok(())
    }

    /// Port of `bitstream_consume`: drop `bytes` from the front of the
    /// reassembly buffer.
    fn consume(&mut self, bytes: usize) {
        if bytes >= self.pending_len {
            self.pending_len = 0;
            return;
        }
        // SAFETY: `self.pending` is a live heap block of `pending_cap`
        // >= `pending_len` bytes; both ranges are inside it and may
        // overlap — memmove handles that (C uses memmove too).
        unsafe {
            libc::memmove(
                self.pending as *mut c_void,
                self.pending.add(bytes) as *const c_void,
                self.pending_len - bytes,
            );
        }
        self.pending_len -= bytes;
    }

    /// Port of `bitstream_ensure_swr`: (re)create the resampler when the
    /// decoded frame format changes.
    fn ensure_swr(&mut self, frame: &sys::AVFrame) -> Result<(), i32> {
        // C copies the layout struct by value (shallow: the union's
        // map pointer is shared, exactly like the C struct assignment).
        let mut frame_layout = frame.ch_layout;
        let mut owned_layout = false;

        if frame_layout.nb_channels <= 0 {
            // SAFETY: `frame_layout` is a valid out-pointer.
            unsafe { sys::av_channel_layout_default(&mut frame_layout, 2) };
            owned_layout = true;
        }

        if !self.swr_ctx.is_null()
            && self.in_rate_hz == frame.sample_rate
            && self.in_format == frame.format
            && self.in_layout.nb_channels > 0
            // SAFETY: both layouts are valid live structs.
            && unsafe { sys::av_channel_layout_compare(&self.in_layout, &frame_layout) } == 0
        {
            if owned_layout {
                // SAFETY: `frame_layout` was default-initialized above.
                unsafe { sys::av_channel_layout_uninit(&mut frame_layout) };
            }
            return Ok(());
        }

        // SAFETY: all pointers are either null or live objects owned by
        // this decoder; the free/uninit functions null them out.
        unsafe {
            sys::swr_free(&mut self.swr_ctx);
            sys::av_channel_layout_uninit(&mut self.in_layout);
        }

        let mut out_layout = sys::AVChannelLayout::zeroed();
        // SAFETY: `out_layout` is a valid out-pointer.
        unsafe { sys::av_channel_layout_default(&mut out_layout, self.out_channels) };
        // SAFETY: `self.swr_ctx` is a valid out-pointer; the layout
        // pointers reference live stack structs for the duration of the
        // call (swr_alloc_set_opts2 copies what it needs).
        let ret = unsafe {
            sys::swr_alloc_set_opts2(
                &mut self.swr_ctx,
                &out_layout,
                sys::AV_SAMPLE_FMT_S16,
                self.out_rate_hz,
                &frame_layout,
                frame.format,
                frame.sample_rate,
                0,
                std::ptr::null_mut(),
            )
        };
        // SAFETY: `out_layout` was default-initialized above.
        unsafe { sys::av_channel_layout_uninit(&mut out_layout) };
        if owned_layout {
            // SAFETY: `frame_layout` was default-initialized above.
            unsafe { sys::av_channel_layout_uninit(&mut frame_layout) };
        }
        if ret < 0 {
            return Err(ret);
        }

        // SAFETY: `self.swr_ctx` was just allocated by swr_alloc_set_opts2.
        let ret = unsafe { sys::swr_init(self.swr_ctx) };
        if ret < 0 {
            // SAFETY: see above; swr_free nulls the pointer.
            unsafe { sys::swr_free(&mut self.swr_ctx) };
            return Err(ret);
        }

        // C copies from `frame->ch_layout` (the original, not the
        // defaulted copy) — mirrored exactly.
        // SAFETY: both layouts are valid live structs.
        let ret = unsafe { sys::av_channel_layout_copy(&mut self.in_layout, &frame.ch_layout) };
        if ret < 0 {
            return Err(ret);
        }

        self.in_rate_hz = frame.sample_rate;
        self.in_format = frame.format;
        Ok(())
    }

    /// Port of `bitstream_convert_frame`: resample one decoded frame into
    /// the output buffer. `out`/`cap` are the remaining output window;
    /// `written` is the in/out byte count within that window.
    fn convert_frame(
        &mut self,
        frame: &sys::AVFrame,
        out: *mut u8,
        cap: usize,
        written: &mut usize,
    ) -> Result<(), i32> {
        if frame.nb_samples <= 0 || frame.sample_rate <= 0 {
            return Ok(());
        }

        self.ensure_swr(frame)?;

        // SAFETY: `self.swr_ctx` is live (ensure_swr succeeded).
        let delay = unsafe { sys::swr_get_delay(self.swr_ctx, frame.sample_rate as i64) };
        // SAFETY: pure function.
        let out_samples = unsafe {
            sys::av_rescale_rnd(
                delay + frame.nb_samples as i64,
                self.out_rate_hz as i64,
                frame.sample_rate as i64,
                sys::AV_ROUND_UP,
            )
        } as c_int;
        if out_samples <= 0 {
            return Ok(());
        }

        // C: `available = cap - *written` — the invariant written <= cap
        // holds by construction; saturating_sub keeps a broken invariant
        // from wrapping (C would underflow and overflow the buffer).
        let available = cap.saturating_sub(*written);
        let bytes_per_sample = self.out_channels as usize * 2; // sizeof(int16_t)
        let needed = out_samples as usize * bytes_per_sample;
        let mut out_samples = out_samples;
        if needed > available {
            out_samples = (available / bytes_per_sample) as c_int;
            if out_samples <= 0 {
                return Err(-libc::ENOSPC);
            }
        }

        // SAFETY: `out.add(*written)` stays inside the caller's buffer:
        // out_samples was clamped so out_samples * bytes_per_sample <=
        // available. `frame.extended_data` points to decoder-owned plane
        // pointers valid for nb_samples samples (libavcodec contract).
        let mut dst = unsafe { out.add(*written) };
        let in_planes = frame.extended_data as *const *const u8;
        // SAFETY: see above; swr_convert writes at most
        // out_samples * out_channels * 2 bytes to dst.
        let got = unsafe {
            sys::swr_convert(
                self.swr_ctx,
                &mut dst,
                out_samples,
                in_planes,
                frame.nb_samples,
            )
        };
        if got < 0 {
            return Err(got);
        }

        *written += got as usize * bytes_per_sample;
        self.frames_decoded += 1;
        Ok(())
    }

    /// Port of `bitstream_drain_frames`: pull all pending decoded frames.
    fn drain_frames(&mut self, out: *mut u8, cap: usize, written: &mut usize) -> Result<(), i32> {
        loop {
            // SAFETY: `self.codec_ctx` and `self.frame` are live objects
            // owned by this decoder (init succeeded).
            let ret = unsafe { sys::avcodec_receive_frame(self.codec_ctx, self.frame) };
            if ret == -libc::EAGAIN || ret == sys::AVERROR_EOF {
                return Ok(());
            }
            if ret < 0 {
                return Err(ret);
            }

            // SAFETY: receive_frame succeeded, so `self.frame` holds a
            // valid referenced frame until av_frame_unref below.
            let r = self.convert_frame(unsafe { &*self.frame }, out, cap, written);
            // SAFETY: `self.frame` is a live AVFrame owned by this decoder.
            unsafe { sys::av_frame_unref(self.frame) };
            r?;
        }
    }

    /// Port of `bitstream_decode_packet`: word-swap one burst payload
    /// into a fresh packet and send it to the decoder.
    fn decode_packet(
        &mut self,
        data: &[u8],
        out: *mut u8,
        cap: usize,
        written: &mut usize,
    ) -> Result<(), i32> {
        // SAFETY: `self.pkt` is a live AVPacket owned by this decoder.
        unsafe { sys::av_packet_unref(self.pkt) };
        // SAFETY: same; av_new_packet allocates data with `data.len()`
        // bytes plus padding.
        let ret = unsafe { sys::av_new_packet(self.pkt, data.len() as c_int) };
        if ret < 0 {
            return Err(ret);
        }
        // SAFETY: av_new_packet succeeded, so `(*self.pkt).data` is a
        // live buffer of at least data.len() bytes; swap_words writes
        // exactly data.len() bytes.
        let pkt_data = unsafe { std::slice::from_raw_parts_mut((*self.pkt).data, data.len()) };
        swap_words(pkt_data, data);

        // SAFETY: `self.codec_ctx`/`self.pkt` are live owned objects.
        let mut ret = unsafe { sys::avcodec_send_packet(self.codec_ctx, self.pkt) };
        if ret == -libc::EAGAIN {
            if let Err(e) = self.drain_frames(out, cap, written) {
                // SAFETY: see above (C unrefs before returning the error).
                unsafe { sys::av_packet_unref(self.pkt) };
                return Err(e);
            }
            // SAFETY: see above.
            ret = unsafe { sys::avcodec_send_packet(self.codec_ctx, self.pkt) };
        }
        // SAFETY: see above.
        unsafe { sys::av_packet_unref(self.pkt) };
        if ret < 0 && ret != sys::AVERROR_EOF {
            return Err(ret);
        }

        self.drain_frames(out, cap, written)
    }

    /// Port of `gc573_bitstream_decoder_init`: open the AC-3 or DTS
    /// decoder. Returns -ENOSYS when libavcodec has no such decoder.
    ///
    /// Like C's memset, calling this on a live decoder leaks the old
    /// resources — call [`BitstreamDecoder::close`] first.
    pub fn init(
        &mut self,
        codec: BitstreamCodec,
        out_rate_hz: c_int,
        out_channels: c_int,
    ) -> Result<(), i32> {
        if out_rate_hz <= 0 || out_channels <= 0 {
            return Err(-libc::EINVAL);
        }

        *self = BitstreamDecoder::default();
        self.codec = codec;
        self.out_rate_hz = out_rate_hz;
        self.out_channels = out_channels;

        let codec_id = match codec {
            BitstreamCodec::Ac3 => sys::AV_CODEC_ID_AC3,
            BitstreamCodec::Dts => sys::AV_CODEC_ID_DTS,
            BitstreamCodec::None => return Err(-libc::EINVAL),
        };

        // SAFETY: pure lookup; the returned pointer is a static codec
        // descriptor owned by libavcodec.
        let impl_ = unsafe { sys::avcodec_find_decoder(codec_id) };
        if impl_.is_null() {
            return Err(-libc::ENOSYS);
        }

        // SAFETY: `impl_` is a valid codec descriptor.
        self.codec_ctx = unsafe { sys::avcodec_alloc_context3(impl_) };
        if self.codec_ctx.is_null() {
            self.close();
            return Err(-libc::ENOMEM);
        }

        // SAFETY: `self.codec_ctx` is a live context; null options.
        if unsafe { sys::avcodec_open2(self.codec_ctx, impl_, std::ptr::null_mut()) } < 0 {
            self.close();
            return Err(-libc::EIO);
        }

        // SAFETY: pure allocators.
        self.frame = unsafe { sys::av_frame_alloc() };
        self.pkt = unsafe { sys::av_packet_alloc() };
        if self.frame.is_null() || self.pkt.is_null() {
            self.close();
            return Err(-libc::ENOMEM);
        }

        Ok(())
    }

    /// Port of `gc573_bitstream_decoder_close`: release all decoder
    /// resources. Idempotent (all pointers are nulled), like C.
    pub fn close(&mut self) {
        // SAFETY: each function takes a pointer to one of our fields and
        // sets it to null; every field is either null or a live object
        // owned by this decoder.
        unsafe {
            sys::swr_free(&mut self.swr_ctx);
            sys::av_frame_free(&mut self.frame);
            sys::av_packet_free(&mut self.pkt);
            sys::avcodec_free_context(&mut self.codec_ctx);
            sys::av_channel_layout_uninit(&mut self.in_layout);
        }

        // SAFETY: `self.pending` is null or a live heap block from
        // libc::realloc in `reserve`; free(null) is a no-op like C.
        unsafe { libc::free(self.pending as *mut c_void) };
        self.pending = std::ptr::null_mut();
        self.pending_len = 0;
        self.pending_cap = 0;
        self.in_rate_hz = 0;
        self.in_format = 0;
    }

    /// Port of `gc573_bitstream_decoder_feed`: feed raw IEC 61937 bytes
    /// and emit PCM. Bursts may span calls; incomplete data is retained
    /// internally. Returns the number of PCM bytes written to `out_buf`
    /// (C stores it in `*out_bytes` and returns 0), or a negative errno
    /// on a hard failure. Individual corrupt bursts are counted in
    /// `decode_errors` and skipped.
    pub fn feed(&mut self, data: &[u8], out_buf: &mut [u8]) -> Result<usize, i32> {
        // C: `if (!dec || !dec->codec_ctx || !data || !out_buf ||
        //         !out_bytes) return -EINVAL;` — the pointer checks are
        // unrepresentable with slices/references.
        if self.codec_ctx.is_null() {
            return Err(-libc::EINVAL);
        }
        let cap = out_buf.len();
        if cap == 0 {
            return Err(-libc::EINVAL);
        }

        if let Err(e) = self.reserve(data.len()) {
            self.pending_len = 0;
            return Err(e);
        }
        // SAFETY: reserve guaranteed pending_cap >= pending_len +
        // data.len(); the destination range is inside the heap block and
        // does not overlap `data` (caller's buffer).
        unsafe {
            std::ptr::copy_nonoverlapping(
                data.as_ptr(),
                self.pending.add(self.pending_len),
                data.len(),
            );
        }
        self.pending_len += data.len();

        let mut written = 0usize;
        loop {
            // SAFETY: `self.pending` is a live block of pending_cap >=
            // pending_len bytes (reserve ran above; consume only shrinks
            // pending_len).
            let pending = unsafe { std::slice::from_raw_parts(self.pending, self.pending_len) };
            let off = match find_preamble(pending) {
                None => {
                    // Keep a possible partial Pa/Pb header for the next block.
                    if self.pending_len > IEC61937_HEADER_BYTES - 1 {
                        let keep = IEC61937_HEADER_BYTES - 1;
                        self.consume(self.pending_len - keep);
                    }
                    break;
                }
                Some(o) => o,
            };
            if off != 0 {
                self.consume(off);
            }
            if self.pending_len < IEC61937_HEADER_BYTES {
                break;
            }

            // Re-borrow after consume (the slice above is stale).
            // SAFETY: same contract as above.
            let pending = unsafe { std::slice::from_raw_parts(self.pending, self.pending_len) };
            let pc = u16::from_le_bytes([pending[4], pending[5]]);
            // Pd is the payload length in bits (IEC 61937-1); div_ceil
            // matches C's `(pd + 7U) / 8U` for all 16-bit pd values.
            let pd = pending[6] as usize | (pending[7] as usize) << 8;
            let payload = pd.div_ceil(8);
            let t = data_type(pc);

            if payload > MAX_BURST_BYTES {
                // Desynchronised length: resync one byte later.
                self.consume(1);
                continue;
            }

            let need = IEC61937_HEADER_BYTES + payload;
            if self.pending_len < need {
                break; // wait for the rest of the burst
            }

            if t == 0x00 || payload == 0 {
                // NULL/padding burst, or nothing to decode.
                self.consume(need);
                continue;
            }

            if (t == IEC61937_TYPE_AC3 && self.codec != BitstreamCodec::Ac3)
                || (t == IEC61937_TYPE_DTS && self.codec != BitstreamCodec::Dts)
                || (t != IEC61937_TYPE_AC3 && t != IEC61937_TYPE_DTS)
            {
                self.consume(need);
                continue;
            }

            self.bursts += 1;
            let mut produced = 0usize;
            // SAFETY: `need <= pending_len`, so pending[8..8+payload] is
            // inside the live block. The output window is
            // out_buf[written..written + (cap - written)].
            let payload_slice = unsafe {
                std::slice::from_raw_parts(self.pending.add(IEC61937_HEADER_BYTES), payload)
            };
            let r = self.decode_packet(
                payload_slice,
                unsafe { out_buf.as_mut_ptr().add(written) },
                cap.saturating_sub(written),
                &mut produced,
            );
            self.consume(need);
            if r.is_err() {
                self.decode_errors += 1;
                continue;
            }

            written += produced;
            if written >= cap {
                break; // output full; keep the rest for next call
            }
        }

        Ok(written)
    }
}

// ---------------------------------------------------------------------------
// Differential-harness accessors (not part of the C API)
// ---------------------------------------------------------------------------

/// Direct access to `find_preamble` for differential testing.
#[doc(hidden)]
pub fn find_preamble_for_test(data: &[u8]) -> Option<usize> {
    find_preamble(data)
}

/// Direct access to `data_type` for differential testing.
#[doc(hidden)]
pub fn data_type_for_test(pc: u16) -> u8 {
    data_type(pc)
}

/// Direct access to `swap_words` for differential testing.
#[doc(hidden)]
pub fn swap_words_for_test(dst: &mut [u8], src: &[u8]) {
    swap_words(dst, src)
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use std::mem::{align_of, offset_of, size_of};

    /// Offsets/sizes printed by a C program including the installed
    /// FFmpeg n9.1 headers (/tmp/ffoffsets.c). If these fail, the sys
    /// mirrors do not match the headers they were transcribed from.
    #[test]
    fn ffi_layout_matches_headers() {
        // AVChannelLayout (libavutil 61.19)
        assert_eq!(size_of::<sys::AVChannelLayout>(), 24);
        assert_eq!(align_of::<sys::AVChannelLayout>(), 8);
        assert_eq!(offset_of!(sys::AVChannelLayout, order), 0);
        assert_eq!(offset_of!(sys::AVChannelLayout, nb_channels), 4);
        assert_eq!(offset_of!(sys::AVChannelLayout, u), 8);
        assert_eq!(offset_of!(sys::AVChannelLayout, opaque), 16);

        // AVRational
        assert_eq!(size_of::<sys::AVRational>(), 8);
        assert_eq!(align_of::<sys::AVRational>(), 4);

        // AVFrame (libavutil 61.19)
        assert_eq!(size_of::<sys::AVFrame>(), 424);
        assert_eq!(align_of::<sys::AVFrame>(), 8);
        assert_eq!(offset_of!(sys::AVFrame, data), 0);
        assert_eq!(offset_of!(sys::AVFrame, linesize), 64);
        assert_eq!(offset_of!(sys::AVFrame, extended_data), 96);
        assert_eq!(offset_of!(sys::AVFrame, width), 104);
        assert_eq!(offset_of!(sys::AVFrame, height), 108);
        assert_eq!(offset_of!(sys::AVFrame, nb_samples), 112);
        assert_eq!(offset_of!(sys::AVFrame, format), 116);
        assert_eq!(offset_of!(sys::AVFrame, pict_type), 120);
        assert_eq!(offset_of!(sys::AVFrame, sample_aspect_ratio), 124);
        assert_eq!(offset_of!(sys::AVFrame, pts), 136);
        assert_eq!(offset_of!(sys::AVFrame, pkt_dts), 144);
        assert_eq!(offset_of!(sys::AVFrame, time_base), 152);
        assert_eq!(offset_of!(sys::AVFrame, quality), 160);
        assert_eq!(offset_of!(sys::AVFrame, opaque), 168);
        assert_eq!(offset_of!(sys::AVFrame, repeat_pict), 176);
        assert_eq!(offset_of!(sys::AVFrame, sample_rate), 180);
        assert_eq!(offset_of!(sys::AVFrame, buf), 184);
        assert_eq!(offset_of!(sys::AVFrame, extended_buf), 248);
        assert_eq!(offset_of!(sys::AVFrame, nb_extended_buf), 256);
        assert_eq!(offset_of!(sys::AVFrame, side_data), 264);
        assert_eq!(offset_of!(sys::AVFrame, nb_side_data), 272);
        assert_eq!(offset_of!(sys::AVFrame, flags), 276);
        assert_eq!(offset_of!(sys::AVFrame, color_range), 280);
        assert_eq!(offset_of!(sys::AVFrame, color_primaries), 284);
        assert_eq!(offset_of!(sys::AVFrame, color_trc), 288);
        assert_eq!(offset_of!(sys::AVFrame, colorspace), 292);
        assert_eq!(offset_of!(sys::AVFrame, chroma_location), 296);
        assert_eq!(offset_of!(sys::AVFrame, best_effort_timestamp), 304);
        assert_eq!(offset_of!(sys::AVFrame, metadata), 312);
        assert_eq!(offset_of!(sys::AVFrame, decode_error_flags), 320);
        assert_eq!(offset_of!(sys::AVFrame, hw_frames_ctx), 328);
        assert_eq!(offset_of!(sys::AVFrame, opaque_ref), 336);
        assert_eq!(offset_of!(sys::AVFrame, crop_top), 344);
        assert_eq!(offset_of!(sys::AVFrame, crop_bottom), 352);
        assert_eq!(offset_of!(sys::AVFrame, crop_left), 360);
        assert_eq!(offset_of!(sys::AVFrame, crop_right), 368);
        assert_eq!(offset_of!(sys::AVFrame, private_ref), 376);
        assert_eq!(offset_of!(sys::AVFrame, ch_layout), 384);
        assert_eq!(offset_of!(sys::AVFrame, duration), 408);
        assert_eq!(offset_of!(sys::AVFrame, alpha_mode), 416);

        // AVPacket (libavcodec 63.24)
        assert_eq!(size_of::<sys::AVPacket>(), 104);
        assert_eq!(align_of::<sys::AVPacket>(), 8);
        assert_eq!(offset_of!(sys::AVPacket, buf), 0);
        assert_eq!(offset_of!(sys::AVPacket, pts), 8);
        assert_eq!(offset_of!(sys::AVPacket, dts), 16);
        assert_eq!(offset_of!(sys::AVPacket, data), 24);
        assert_eq!(offset_of!(sys::AVPacket, size), 32);
        assert_eq!(offset_of!(sys::AVPacket, stream_index), 36);
        assert_eq!(offset_of!(sys::AVPacket, flags), 40);
        assert_eq!(offset_of!(sys::AVPacket, side_data), 48);
        assert_eq!(offset_of!(sys::AVPacket, side_data_elems), 56);
        assert_eq!(offset_of!(sys::AVPacket, duration), 64);
        assert_eq!(offset_of!(sys::AVPacket, pos), 72);
        assert_eq!(offset_of!(sys::AVPacket, opaque), 80);
        assert_eq!(offset_of!(sys::AVPacket, opaque_ref), 88);
        assert_eq!(offset_of!(sys::AVPacket, time_base), 96);

        // Constants (FFmpeg n9.1 headers)
        assert_eq!(sys::AV_CODEC_ID_AC3, 86019);
        assert_eq!(sys::AV_CODEC_ID_DTS, 86020);
        assert_eq!(sys::AV_SAMPLE_FMT_S16, 1);
        assert_eq!(sys::AV_ROUND_UP, 3);
        assert_eq!(sys::AVERROR_EOF, -541478725);
    }

    #[test]
    fn find_preamble_positions() {
        assert_eq!(find_preamble(&[]), None);
        assert_eq!(find_preamble(&[0x72, 0xf8, 0x1f]), None); // < 8 bytes
                                                              // Preamble at 0 with a full header.
        let d = [0x72, 0xf8, 0x1f, 0x4e, 1, 0, 0, 0];
        assert_eq!(find_preamble(&d), Some(0));
        // Preamble at offset 3.
        let d = [9, 9, 9, 0x72, 0xf8, 0x1f, 0x4e, 1, 0, 0, 0];
        assert_eq!(find_preamble(&d), Some(3));
        // Partial preamble at the end is not found (needs 8 bytes total).
        let d = [0x72, 0xf8, 0x1f, 0x4e, 1, 0, 0];
        assert_eq!(find_preamble(&d), None);
        // 0x72 0xf8 0x1f 0x4e spanning the last 4 bytes but with only
        // 7 bytes total: not found.
        let d = [0, 0, 0, 0x72, 0xf8, 0x1f, 0x4e];
        assert_eq!(find_preamble(&d), None);
        // False friends: Pa/Pb bytes in the wrong order.
        let d = [0xf8, 0x72, 0x4e, 0x1f, 0, 0, 0, 0];
        assert_eq!(find_preamble(&d), None);
    }

    #[test]
    fn data_type_decoding() {
        assert_eq!(data_type(0x0001), 0x01); // AC-3 in bits 4:0
        assert_eq!(data_type(0x000b), 0x0b); // DTS in bits 4:0
        assert_eq!(data_type(0x0000), 0x00); // NULL burst
        assert_eq!(data_type(0x0002), 0x02); // unknown type stays
                                             // Fallback: type in Pc[12:8].
        assert_eq!(data_type(0x0100), 0x01); // AC-3 via alt field
        assert_eq!(data_type(0x0b00), 0x0b); // DTS via alt field
                                             // Primary field wins when both are present.
        assert_eq!(data_type(0x0b01), 0x01);
        // Unknown in both fields.
        assert_eq!(data_type(0x0200), 0x00);
        // High bits outside both 5-bit fields are ignored.
        assert_eq!(data_type(0xf801), 0x01);
    }

    #[test]
    fn swap_words_even_and_odd() {
        let src = [0x11, 0x22, 0x33, 0x44];
        let mut dst = [0u8; 4];
        swap_words(&mut dst, &src);
        assert_eq!(dst, [0x22, 0x11, 0x44, 0x33]);

        // Odd length: the last byte is copied unswapped.
        let src = [0x11, 0x22, 0x33];
        let mut dst = [0u8; 3];
        swap_words(&mut dst, &src);
        assert_eq!(dst, [0x22, 0x11, 0x33]);

        // Empty.
        let mut dst: [u8; 0] = [];
        swap_words(&mut dst, &[]);
    }

    #[test]
    fn unpack_s16_path() {
        // 2 channels x 2 bytes = 4 bytes per frame; 3 frames.
        let src: Vec<u8> = (0..12).collect();
        let mut dst = [0u8; 12];
        let n = unpack_iec_words(&src, 4, 2, WordAlign::Msb, &mut dst);
        assert_eq!(n, 12);
        // Frame 0: left = 0x0100, right = 0x0302 (little-endian words).
        assert_eq!(&dst[0..4], &[0x00, 0x01, 0x02, 0x03]);
        assert_eq!(&dst[4..8], &[0x04, 0x05, 0x06, 0x07]);
        assert_eq!(&dst[8..12], &[0x08, 0x09, 0x0a, 0x0b]);
    }

    #[test]
    fn unpack_s24_msb_and_lsb() {
        // 2 channels x 3 bytes = 6 bytes per frame.
        // Frame: ch0 = [0xAA, 0x72, 0xF8], ch1 = [0xBB, 0x1F, 0x4E].
        let src = [0xAA, 0x72, 0xF8, 0xBB, 0x1F, 0x4E];
        let mut dst = [0u8; 4];

        // MSB-aligned: word = upper 16 bits (bytes 1..2 of each sample).
        let n = unpack_iec_words(&src, 6, 3, WordAlign::Msb, &mut dst);
        assert_eq!(n, 4);
        assert_eq!(dst, [0x72, 0xF8, 0x1F, 0x4E]);

        // LSB-aligned: word = lower 16 bits (bytes 0..1 of each sample).
        let n = unpack_iec_words(&src, 6, 3, WordAlign::Lsb, &mut dst);
        assert_eq!(n, 4);
        assert_eq!(dst, [0xAA, 0x72, 0xBB, 0x1F]);
    }

    #[test]
    fn unpack_guards_and_clamping() {
        let src = [0u8; 24];
        let mut dst = [0u8; 16];

        // frame_bytes == 0.
        assert_eq!(unpack_iec_words(&src, 0, 2, WordAlign::Msb, &mut dst), 0);
        // sample_bytes < 2.
        assert_eq!(unpack_iec_words(&src, 4, 1, WordAlign::Msb, &mut dst), 0);
        // frame_bytes < 2 * sample_bytes.
        assert_eq!(unpack_iec_words(&src, 5, 3, WordAlign::Msb, &mut dst), 0);
        // Empty src.
        assert_eq!(unpack_iec_words(&[], 4, 2, WordAlign::Msb, &mut dst), 0);

        // dst smaller than the frame count: clamped to dst.len() / 4.
        let n = unpack_iec_words(&src, 4, 2, WordAlign::Msb, &mut dst[..8]);
        assert_eq!(n, 8);

        // Trailing partial frame is ignored (bytes / frame_bytes).
        let n = unpack_iec_words(&src[..10], 4, 2, WordAlign::Msb, &mut dst);
        assert_eq!(n, 8); // 2 full frames, 2 bytes left over
    }

    #[test]
    fn has_preamble_scan() {
        assert!(!has_preamble(&[]));
        assert!(!has_preamble(&[0x72, 0xf8, 0x1f]));
        assert!(has_preamble(&[0x72, 0xf8, 0x1f, 0x4e]));
        assert!(has_preamble(&[0, 0, 0x72, 0xf8, 0x1f, 0x4e, 0]));
        assert!(!has_preamble(&[0x72, 0xf8, 0x1f, 0x4f]));
    }

    /// A decoder with a dummy non-null codec_ctx exercises the feed()
    /// reassembly paths that never reach the decoder (no matching
    /// complete burst). The pointer is never dereferenced on these paths.
    fn dummy_decoder(codec: BitstreamCodec) -> BitstreamDecoder {
        let mut d = BitstreamDecoder::new();
        d.codec = codec;
        d.codec_ctx = 1 as *mut sys::AVCodecContext;
        d.out_rate_hz = 48000;
        d.out_channels = 2;
        d
    }

    /// Build one IEC 61937 burst header + payload.
    fn burst(data_type: u8, payload: &[u8]) -> Vec<u8> {
        let mut v = vec![0x72, 0xf8, 0x1f, 0x4e];
        let pc: u16 = data_type as u16;
        v.extend_from_slice(&pc.to_le_bytes());
        let bits: u16 = (payload.len() * 8) as u16;
        v.extend_from_slice(&bits.to_le_bytes());
        v.extend_from_slice(payload);
        v
    }

    #[test]
    fn feed_requires_codec_ctx_and_capacity() {
        let mut d = BitstreamDecoder::new();
        let mut out = [0u8; 64];
        // No codec_ctx: -EINVAL.
        assert_eq!(d.feed(&[1, 2, 3], &mut out), Err(-libc::EINVAL));
        // Zero-capacity output: -EINVAL (checked before reserve, so
        // nothing is allocated).
        let mut d2 = dummy_decoder(BitstreamCodec::Ac3);
        assert_eq!(d2.feed(&[1, 2, 3], &mut []), Err(-libc::EINVAL));
        // Nothing was allocated and there is no Drop impl, so dropping
        // d2 here is inert (the dummy codec_ctx is never dereferenced).
    }

    #[test]
    fn feed_garbage_keeps_partial_header() {
        let mut d = dummy_decoder(BitstreamCodec::Ac3);
        let mut out = [0u8; 64];

        // Garbage without a preamble: all but the last 7 bytes dropped
        // (a partial Pa/Pb header may straddle the block boundary).
        let garbage = [0xAAu8; 20];
        assert_eq!(d.feed(&garbage, &mut out), Ok(0));
        assert_eq!(d.pending_len, 7);

        // A preamble split across two feeds is reassembled: the first
        // half alone cannot be found (find_preamble needs 8 bytes from
        // the match), so the tail is kept again.
        let b = burst(0x00, &[0u8; 4]); // NULL burst: consumed, no decode
        let (h1, h2) = b.split_at(5);
        assert_eq!(d.feed(h1, &mut out), Ok(0));
        assert_eq!(d.pending_len, 7);
        // The second half completes the burst behind the kept garbage;
        // the preamble is found, the garbage before it is dropped, and
        // the NULL burst is consumed without decoding.
        assert_eq!(d.feed(h2, &mut out), Ok(0));
        assert_eq!(d.pending_len, 0);
        assert_eq!(d.bursts, 0);
        assert_eq!(d.decode_errors, 0);

        // Disarm the dummy codec_ctx, then free the reassembly buffer.
        d.codec_ctx = std::ptr::null_mut();
        d.close();
    }

    #[test]
    fn feed_null_and_mismatched_bursts_are_skipped() {
        let mut d = dummy_decoder(BitstreamCodec::Dts);
        let mut out = [0u8; 64];

        // NULL burst (type 0): consumed without decode.
        let null_burst = burst(0x00, &[1, 2, 3, 4]);
        assert_eq!(d.feed(&null_burst, &mut out), Ok(0));
        assert_eq!(d.pending_len, 0);
        assert_eq!(d.bursts, 0);

        // AC-3 burst on a DTS decoder: type mismatch, consumed silently.
        let ac3 = burst(0x01, &[0xAA; 16]);
        assert_eq!(d.feed(&ac3, &mut out), Ok(0));
        assert_eq!(d.pending_len, 0);
        assert_eq!(d.bursts, 0);
        assert_eq!(d.decode_errors, 0);

        // Unknown type (0x02): consumed silently.
        let unknown = burst(0x02, &[0xBB; 8]);
        assert_eq!(d.feed(&unknown, &mut out), Ok(0));
        assert_eq!(d.pending_len, 0);
        assert_eq!(d.bursts, 0);

        // Zero-length payload with a valid type: consumed (payload == 0
        // check fires before the type check).
        let empty_ac3 = burst(0x01, &[]);
        assert_eq!(d.feed(&empty_ac3, &mut out), Ok(0));
        assert_eq!(d.pending_len, 0);
        assert_eq!(d.bursts, 0);

        d.codec_ctx = std::ptr::null_mut();
        d.close();
    }

    #[test]
    fn feed_incomplete_burst_waits_for_rest() {
        // Pd is a 16-bit field, so the payload is at most 8192 bytes and
        // the C `payload > GC573_BITSTREAM_MAX_BURST_BYTES` (32768)
        // resync check is unreachable defensive code — mirrored as-is.
        // What is reachable: an incomplete burst is retained whole.
        let mut d = dummy_decoder(BitstreamCodec::Dts);
        let mut out = [0u8; 64];

        let mut inc = vec![0x72, 0xf8, 0x1f, 0x4e];
        inc.extend_from_slice(&1u16.to_le_bytes()); // Pc: AC-3
        inc.extend_from_slice(&800u16.to_le_bytes()); // Pd: 100 bytes
        inc.extend_from_slice(&[0x5Au8; 50]); // only half the payload
        assert_eq!(d.feed(&inc, &mut out), Ok(0));
        // Header + partial payload retained, nothing decoded.
        assert_eq!(d.pending_len, 8 + 50);
        assert_eq!(d.bursts, 0);

        // Completing the burst: the decoder is DTS and the burst is
        // AC-3, so the type-mismatch path consumes it without touching
        // the (dummy) decoder.
        let rest = [0x5Au8; 50];
        assert_eq!(d.feed(&rest, &mut out), Ok(0));
        assert_eq!(d.pending_len, 0);
        assert_eq!(d.bursts, 0);
        assert_eq!(d.decode_errors, 0);

        d.codec_ctx = std::ptr::null_mut();
        d.close();
    }

    #[test]
    fn reserve_growth_policy() {
        let mut d = BitstreamDecoder::new();
        // First allocation: 16384.
        assert_eq!(d.reserve(1), Ok(()));
        assert_eq!(d.pending_cap, 16384);
        // Growing within capacity is a no-op.
        d.pending_len = 100;
        assert_eq!(d.reserve(100), Ok(()));
        assert_eq!(d.pending_cap, 16384);
        // Doubling policy.
        d.pending_len = 16000;
        assert_eq!(d.reserve(1000), Ok(()));
        assert_eq!(d.pending_cap, 32768);
        // Clamped at MAX_PENDING_BYTES.
        d.pending_len = MAX_PENDING_BYTES - 100;
        assert_eq!(d.reserve(50), Ok(()));
        assert_eq!(d.pending_cap, MAX_PENDING_BYTES);
        // Over the limit: -EOVERFLOW and the buffer is untouched.
        let cap_before = d.pending_cap;
        assert_eq!(d.reserve(200), Err(-libc::EOVERFLOW));
        assert_eq!(d.pending_cap, cap_before);
        d.close();
    }

    #[test]
    fn consume_semantics() {
        let mut d = BitstreamDecoder::new();
        assert_eq!(d.reserve(16), Ok(()));
        // Fill the buffer with a known pattern.
        for i in 0..16 {
            // SAFETY: reserve allocated >= 16 bytes.
            unsafe { *d.pending.add(i) = i as u8 };
        }
        d.pending_len = 16;

        // Partial consume shifts the remainder down.
        d.consume(5);
        assert_eq!(d.pending_len, 11);
        // SAFETY: pending holds >= 11 live bytes.
        let rest = unsafe { std::slice::from_raw_parts(d.pending, 11) };
        assert_eq!(rest, &[5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15]);

        // Consuming everything resets the length.
        d.consume(11);
        assert_eq!(d.pending_len, 0);
        // Over-consume is clamped to empty (C: bytes >= pending_len).
        d.pending_len = 3;
        d.consume(10);
        assert_eq!(d.pending_len, 0);
        d.close();
    }

    #[test]
    fn init_validation_and_codec_open() {
        let mut d = BitstreamDecoder::new();
        // Invalid output parameters.
        assert_eq!(d.init(BitstreamCodec::Ac3, 0, 2), Err(-libc::EINVAL));
        assert_eq!(d.init(BitstreamCodec::Ac3, 48000, 0), Err(-libc::EINVAL));
        assert_eq!(d.init(BitstreamCodec::None, 48000, 2), Err(-libc::EINVAL));

        // Real decoder open against the installed libavcodec (AC-3
        // decoder is present on this system; verified by the link test).
        match d.init(BitstreamCodec::Ac3, 48000, 2) {
            Ok(()) => {
                assert!(!d.codec_ctx.is_null());
                assert!(!d.frame.is_null());
                assert!(!d.pkt.is_null());
                assert_eq!(d.codec, BitstreamCodec::Ac3);
                assert_eq!(d.out_rate_hz, 48000);
                assert_eq!(d.out_channels, 2);
                d.close();
                // Close is idempotent and nulls the pointers.
                assert!(d.codec_ctx.is_null());
                assert!(d.frame.is_null());
                assert!(d.pkt.is_null());
                assert!(d.pending.is_null());
                d.close();
            }
            Err(e) if e == -libc::ENOSYS => {
                // Decoder not available in this libavcodec build; the
                // end-to-end differential harness covers the decode path
                // on systems that have it.
            }
            Err(e) => panic!("unexpected init error {e}"),
        }
    }
}
