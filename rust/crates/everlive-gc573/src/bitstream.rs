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
//! Version-portable FFmpeg FFI (`mod sys` below):
//! - Delegates all FFmpeg struct layouts, codec IDs, and channel-layout
//!   APIs to `bitstream_ffmpeg_shim.c` via an opaque-pointer C ABI so the
//!   crate builds and runs cleanly across FFmpeg 4.4 and FFmpeg 6/7/8/9.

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
// Version-portable FFmpeg C shim FFI (opaque pointers only)
// ---------------------------------------------------------------------------

#[allow(non_camel_case_types)]
pub mod sys {
    use std::ffi::c_int;

    /// Opaque bitstream decoder handle owned by `bitstream_ffmpeg_shim.c`.
    pub enum EverliveFfBitstream {}
    /// Opaque drift-compensation resampler handle owned by `bitstream_ffmpeg_shim.c`.
    pub enum EverliveFfDriftSwr {}

    pub const EVERLIVE_FF_CODEC_AC3: c_int = 1;
    pub const EVERLIVE_FF_CODEC_EAC3: c_int = 2;
    pub const EVERLIVE_FF_CODEC_DTS: c_int = 3;
    pub const EVERLIVE_FF_CODEC_TRUEHD: c_int = 4;
    pub const EVERLIVE_FF_CODEC_MLP: c_int = 5;

    extern "C" {
        pub fn everlive_ff_bitstream_open(
            codec_tag: c_int,
            out_rate_hz: c_int,
            out_channels: c_int,
            out_dec: *mut *mut EverliveFfBitstream,
        ) -> c_int;

        pub fn everlive_ff_bitstream_decode_packet(
            dec: *mut EverliveFfBitstream,
            data: *const u8,
            len: usize,
            out_s16le: *mut u8,
            out_cap_bytes: usize,
            out_written_bytes: *mut usize,
            out_frames_decoded: *mut u64,
        ) -> c_int;

        pub fn everlive_ff_bitstream_flush(dec: *mut EverliveFfBitstream);

        pub fn everlive_ff_bitstream_close(dec: *mut EverliveFfBitstream);

        pub fn everlive_ff_drift_swr_create(
            channels: c_int,
            sample_rate: c_int,
            is_s32: c_int,
        ) -> *mut EverliveFfDriftSwr;

        pub fn everlive_ff_drift_swr_set_compensation(
            ctx: *mut EverliveFfDriftSwr,
            sample_delta: c_int,
            compensation_distance: c_int,
        ) -> c_int;

        pub fn everlive_ff_drift_swr_get_out_samples(
            ctx: *mut EverliveFfDriftSwr,
            in_samples: c_int,
        ) -> c_int;

        pub fn everlive_ff_drift_swr_convert(
            ctx: *mut EverliveFfDriftSwr,
            out_ptr: *mut u8,
            out_cap_samples: c_int,
            in_ptr: *const u8,
            in_samples: c_int,
        ) -> c_int;

        pub fn everlive_ff_drift_swr_free(ctx: *mut *mut EverliveFfDriftSwr);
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
/// the C struct; the opaque C shim handle is owned by this struct and
/// released by [`BitstreamDecoder::close`] (callers must call it, like C).
pub struct BitstreamDecoder {
    pub codec: BitstreamCodec,
    pub handle: *mut sys::EverliveFfBitstream,

    pub out_rate_hz: c_int,
    pub out_channels: c_int,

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
            handle: std::ptr::null_mut(),
            out_rate_hz: 0,
            out_channels: 0,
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

    /// Port of `bitstream_decode_packet`: word-swap one burst payload and
    /// decode + resample via the version-portable C shim.
    fn decode_packet(
        &mut self,
        data: &[u8],
        out: *mut u8,
        cap: usize,
        written: &mut usize,
    ) -> Result<(), i32> {
        let mut swapped = vec![0u8; data.len()];
        swap_words(&mut swapped, data);
        let mut produced = 0usize;
        let mut frames = 0u64;
        // SAFETY: `self.handle` is a live decoder handle from `init`;
        // `swapped` and `out[..cap]` are valid buffers for the call.
        let ret = unsafe {
            sys::everlive_ff_bitstream_decode_packet(
                self.handle,
                swapped.as_ptr(),
                swapped.len(),
                out,
                cap,
                &mut produced,
                &mut frames,
            )
        };
        *written += produced;
        self.frames_decoded += frames;
        if ret < 0 {
            Err(ret)
        } else {
            Ok(())
        }
    }

    /// Flush buffered decoder frames on stream discontinuity.
    pub fn flush(&mut self) {
        if !self.handle.is_null() {
            // SAFETY: `self.handle` is a live decoder handle from `init`.
            unsafe { sys::everlive_ff_bitstream_flush(self.handle) };
        }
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

        let codec_tag = match codec {
            BitstreamCodec::Ac3 => sys::EVERLIVE_FF_CODEC_AC3,
            BitstreamCodec::Dts => sys::EVERLIVE_FF_CODEC_DTS,
            BitstreamCodec::None => return Err(-libc::EINVAL),
        };

        let mut handle: *mut sys::EverliveFfBitstream = std::ptr::null_mut();
        // SAFETY: `handle` is a valid out-pointer.
        let ret = unsafe {
            sys::everlive_ff_bitstream_open(codec_tag, out_rate_hz, out_channels, &mut handle)
        };
        if ret < 0 {
            return Err(ret);
        }
        self.handle = handle;
        Ok(())
    }

    /// Port of `gc573_bitstream_decoder_close`: release all decoder
    /// resources. Idempotent (all pointers are nulled), like C.
    pub fn close(&mut self) {
        if !self.handle.is_null() {
            // SAFETY: `self.handle` is a live handle owned by this decoder.
            unsafe { sys::everlive_ff_bitstream_close(self.handle) };
            self.handle = std::ptr::null_mut();
        }

        // SAFETY: `self.pending` is null or a live heap block from
        // libc::realloc in `reserve`; free(null) is a no-op like C.
        unsafe { libc::free(self.pending as *mut c_void) };
        self.pending = std::ptr::null_mut();
        self.pending_len = 0;
        self.pending_cap = 0;
    }

    /// Port of `gc573_bitstream_decoder_feed`: feed raw IEC 61937 bytes
    /// and emit PCM. Bursts may span calls; incomplete data is retained
    /// internally. Returns the number of PCM bytes written to `out_buf`
    /// (C stores it in `*out_bytes` and returns 0), or a negative errno
    /// on a hard failure. Individual corrupt bursts are counted in
    /// `decode_errors` and skipped.
    pub fn feed(&mut self, data: &[u8], out_buf: &mut [u8]) -> Result<usize, i32> {
        if self.handle.is_null() {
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

    #[test]
    fn ffmpeg_shim_lifecycle_and_drift_swr() {
        let mut h: *mut sys::EverliveFfBitstream = std::ptr::null_mut();
        // Invalid codec tag -> -EINVAL.
        assert_eq!(
            unsafe { sys::everlive_ff_bitstream_open(999, 48000, 2, &mut h) },
            -libc::EINVAL
        );
        assert!(h.is_null());

        // Drift resampler round-trip (48 kHz stereo S16).
        let mut swr = unsafe { sys::everlive_ff_drift_swr_create(2, 48000, 0) };
        assert!(!swr.is_null());
        assert_eq!(
            unsafe { sys::everlive_ff_drift_swr_set_compensation(swr, 0, 48000) },
            0
        );
        let cap = unsafe { sys::everlive_ff_drift_swr_get_out_samples(swr, 256) };
        assert!(cap >= 256);
        let input = vec![0u8; 256 * 4];
        let mut output = vec![0u8; cap as usize * 4];
        let got = unsafe {
            sys::everlive_ff_drift_swr_convert(swr, output.as_mut_ptr(), cap, input.as_ptr(), 256)
        };
        assert!(got >= 0);
        unsafe { sys::everlive_ff_drift_swr_free(&mut swr) };
        assert!(swr.is_null());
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

    /// A decoder with a dummy non-null handle exercises the feed()
    /// reassembly paths that never reach the decoder (no matching
    /// complete burst). The pointer is never dereferenced on these paths.
    fn dummy_decoder(codec: BitstreamCodec) -> BitstreamDecoder {
        let mut d = BitstreamDecoder::new();
        d.codec = codec;
        d.handle = 1 as *mut sys::EverliveFfBitstream;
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
        d.handle = std::ptr::null_mut();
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

        d.handle = std::ptr::null_mut();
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

        d.handle = std::ptr::null_mut();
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
                assert!(!d.handle.is_null());
                assert_eq!(d.codec, BitstreamCodec::Ac3);
                assert_eq!(d.out_rate_hz, 48000);
                assert_eq!(d.out_channels, 2);
                d.flush();
                d.close();
                // Close is idempotent and nulls the handle.
                assert!(d.handle.is_null());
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
