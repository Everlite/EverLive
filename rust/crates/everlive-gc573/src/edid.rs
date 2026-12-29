// SPDX-License-Identifier: GPL-2.0-only
//! Userspace EDID programming for the IT6805 HDMI Receiver.
//!
//! Port of `tools/opengc573-userd/src/gc573_user_edid.c` / `.h`. The three
//! built-in 256-byte tables are transcribed bit-exact from the C source
//! (checksums verified). Validation, profile unification, file loading and
//! selection are fully ported, as are `program_edid` /
//! `program_edid_by_name` (they need `gc573_user_it6805_set_bank` from the
//! it6805 slice, whose bank-cached state is passed in as `&mut It6805State`).
//!
//! C file-scope globals live behind one mutex (`EdidState`); functions that
//! C declares with out-params keep C-style `i32` return codes and
//! `Option<&mut u32>` out-params so caller information flow is identical.

use std::io::{Read, Write};
use std::sync::{Mutex, MutexGuard, OnceLock};

use everlive_core::compat::usleep;
use everlive_core::Bar0;

use crate::hw;
use crate::i2c::{i2c_read, i2c_write, GC573_I2C_BUS_PRIMARY};
use crate::it6805::{self, It6805State};

pub const GC573_EDID_SIZE: usize = 256;
/// The GC573 hardware only exposes a base block plus one CTA-861 extension.
pub const GC573_EDID_MAX_BLOCKS: usize = 2;

pub const GC573_EDID_PROFILE_DEFAULT: &str = "default";
pub const GC573_EDID_PROFILE_1440P120: &str = "1440p120";
pub const GC573_EDID_PROFILE_1080P240: &str = "1080p240";
/// Legacy alias: every built-in profile advertises AC-3 and DTS 5.1 next to
/// multi-channel L-PCM, so "bitstream" resolves to the unified default.
pub const GC573_EDID_PROFILE_BITSTREAM: &str = "bitstream";

const IT6805_I2C_ADDR: u16 = 0x48;
const IT6805_EDID_I2C_ADDR: u16 = 0x54;
const IT6805_BANK_0: u8 = 0x00;
const IT6805_BANK_CAOF_PORT1_CTRL: u8 = 0x04;

const EDID_BLOCK_SIZE: usize = 128;
const EDID_CTA_OFFSET: usize = 128;
const EDID_CTA_DATA_OFFSET: usize = 132;
const EDID_CTA_CHECKSUM_OFFSET: usize = 255;
const EDID_CTA_AUDIO_TAG: u8 = 1;
const EDID_CTA_EXTENDED_TAG: u8 = 7;
const EDID_CTA_EXT_VIDEO_CAPABILITY: u8 = 0x00;
const EDID_DTD_SIZE: usize = 18;

static DEFAULT_EDID: [u8; GC573_EDID_SIZE] = [
    0x00, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x00, 0x06, 0xd8, 0x36, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x10, 0x1c, 0x01, 0x03, 0x80, 0xa0, 0x5a, 0x78, 0xea, 0x08, 0xa5, 0xa2, 0x57, 0x4f, 0xa2, 0x28,
    0x0f, 0x50, 0x54, 0x25, 0x0b, 0x00, 0xd1, 0xc0, 0x81, 0x40, 0x81, 0x80, 0x81, 0x00, 0x8b, 0xc0,
    0x95, 0x00, 0xb3, 0x00, 0x3b, 0x80, 0x08, 0xe8, 0x00, 0x30, 0xf2, 0x70, 0x5a, 0x80, 0xb0, 0x58,
    0x8a, 0x00, 0x6d, 0x55, 0x21, 0x00, 0x00, 0x1e, 0x0c, 0xdf, 0x80, 0xa0, 0x70, 0x38, 0x40, 0x40,
    0x30, 0x40, 0x35, 0x00, 0x20, 0x2f, 0x21, 0x00, 0x00, 0x1e, 0x00, 0x00, 0x00, 0xfc, 0x00, 0x41,
    0x56, 0x54, 0x20, 0x47, 0x43, 0x35, 0x37, 0x33, 0x0a, 0x20, 0x20, 0x20, 0x00, 0x00, 0x00, 0xfd,
    0x00, 0x32, 0xf0, 0x1e, 0xde, 0x3c, 0x00, 0x0a, 0x20, 0x20, 0x20, 0x20, 0x20, 0x20, 0x01, 0x11,
    0x02, 0x03, 0x44, 0xf1, 0x59, 0x61, 0x60, 0x5f, 0x5e, 0x5d, 0x10, 0x1f, 0x5a, 0x3f, 0x05, 0x14,
    0x04, 0x13, 0x12, 0x11, 0x03, 0x02, 0x01, 0x22, 0x21, 0x20, 0x16, 0x15, 0x07, 0x06, 0x23, 0x0f,
    0x07, 0x07, 0x83, 0x4f, 0x00, 0x00, 0x67, 0x03, 0x0c, 0x00, 0x10, 0x00, 0x38, 0x3c, 0x67, 0xd8,
    0x5d, 0xc4, 0x01, 0x78, 0x80, 0x03, 0xe2, 0x00, 0xcf, 0xe3, 0x05, 0xc0, 0x00, 0xe2, 0x0f, 0x03,
    0xe3, 0x06, 0x05, 0x01, 0x6f, 0xc2, 0x00, 0xa0, 0xa0, 0xa0, 0x55, 0x50, 0x30, 0x20, 0x35, 0x00,
    0x55, 0x50, 0x21, 0x00, 0x00, 0x1e, 0x9e, 0xe8, 0x00, 0x78, 0xa0, 0xa0, 0x67, 0x50, 0x08, 0x20,
    0x98, 0x04, 0x55, 0x50, 0x21, 0x00, 0x00, 0x1e, 0x56, 0x5e, 0x00, 0xa0, 0xa0, 0xa0, 0x29, 0x50,
    0x30, 0x20, 0x35, 0x00, 0x55, 0x50, 0x21, 0x00, 0x00, 0x18, 0x00, 0x00, 0x00, 0x00, 0x00, 0x06,
];

static EDID_1440P120: [u8; GC573_EDID_SIZE] = [
    0x00, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x00, 0x06, 0xd8, 0x36, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x10, 0x1c, 0x01, 0x03, 0x80, 0xa0, 0x5a, 0x78, 0xea, 0x08, 0xa5, 0xa2, 0x57, 0x4f, 0xa2, 0x28,
    0x0f, 0x50, 0x54, 0x25, 0x0b, 0x00, 0xd1, 0xc0, 0x81, 0x40, 0x81, 0x80, 0x81, 0x00, 0x8b, 0xc0,
    0x95, 0x00, 0xb3, 0x00, 0x3b, 0x80, 0x6f, 0xc2, 0x00, 0xa0, 0xa0, 0xa0, 0x55, 0x50, 0x30, 0x20,
    0x35, 0x00, 0x55, 0x50, 0x21, 0x00, 0x00, 0x1e, 0x0c, 0xdf, 0x80, 0xa0, 0x70, 0x38, 0x40, 0x40,
    0x30, 0x40, 0x35, 0x00, 0x20, 0x2f, 0x21, 0x00, 0x00, 0x1e, 0x00, 0x00, 0x00, 0xfc, 0x00, 0x41,
    0x56, 0x54, 0x20, 0x47, 0x43, 0x35, 0x37, 0x33, 0x0a, 0x20, 0x20, 0x20, 0x00, 0x00, 0x00, 0xfd,
    0x00, 0x32, 0xf0, 0x1e, 0xde, 0x3c, 0x00, 0x0a, 0x20, 0x20, 0x20, 0x20, 0x20, 0x20, 0x01, 0xe1,
    0x02, 0x03, 0x3c, 0xf0, 0x54, 0x10, 0x1f, 0x5a, 0x3f, 0x05, 0x14, 0x04, 0x13, 0x12, 0x11, 0x03,
    0x02, 0x01, 0x22, 0x21, 0x20, 0x16, 0x15, 0x07, 0x06, 0x23, 0x0f, 0x07, 0x07, 0x83, 0x4f, 0x00,
    0x00, 0x67, 0x03, 0x0c, 0x00, 0x10, 0x00, 0x38, 0x3c, 0x67, 0xd8, 0x5d, 0xc4, 0x01, 0x78, 0x80,
    0x03, 0xe2, 0x00, 0xcf, 0xe3, 0x05, 0xc0, 0x00, 0xe3, 0x06, 0x05, 0x01, 0x9e, 0xe8, 0x00, 0x78,
    0xa0, 0xa0, 0x67, 0x50, 0x08, 0x20, 0x98, 0x04, 0x55, 0x50, 0x21, 0x00, 0x00, 0x1e, 0x56, 0x5e,
    0x00, 0xa0, 0xa0, 0xa0, 0x29, 0x50, 0x30, 0x20, 0x35, 0x00, 0x55, 0x50, 0x21, 0x00, 0x00, 0x18,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x02,
];

static EDID_1080P240: [u8; GC573_EDID_SIZE] = [
    0x00, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x00, 0x06, 0xd8, 0x36, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x10, 0x1c, 0x01, 0x03, 0x80, 0xa0, 0x5a, 0x78, 0xea, 0x08, 0xa5, 0xa2, 0x57, 0x4f, 0xa2, 0x28,
    0x0f, 0x50, 0x54, 0x25, 0x0b, 0x00, 0xd1, 0xc0, 0x81, 0x40, 0x81, 0x80, 0x81, 0x00, 0x8b, 0xc0,
    0x95, 0x00, 0xb3, 0x00, 0x3b, 0x80, 0x0c, 0xdf, 0x80, 0xa0, 0x70, 0x38, 0x40, 0x40, 0x30, 0x40,
    0x35, 0x00, 0x20, 0x2f, 0x21, 0x00, 0x00, 0x1e, 0x00, 0x00, 0x00, 0x10, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xfc, 0x00, 0x41,
    0x56, 0x54, 0x20, 0x47, 0x43, 0x35, 0x37, 0x33, 0x0a, 0x20, 0x20, 0x20, 0x00, 0x00, 0x00, 0xfd,
    0x00, 0x32, 0xf0, 0x1e, 0xde, 0x3c, 0x00, 0x0a, 0x20, 0x20, 0x20, 0x20, 0x20, 0x20, 0x01, 0xf0,
    0x02, 0x03, 0x3b, 0xf0, 0x53, 0x10, 0x1f, 0x3f, 0x05, 0x14, 0x04, 0x13, 0x12, 0x11, 0x03, 0x02,
    0x01, 0x22, 0x21, 0x20, 0x16, 0x15, 0x07, 0x06, 0x23, 0x0f, 0x07, 0x07, 0x83, 0x4f, 0x00, 0x00,
    0x67, 0x03, 0x0c, 0x00, 0x10, 0x00, 0x38, 0x3c, 0x67, 0xd8, 0x5d, 0xc4, 0x01, 0x78, 0x80, 0x03,
    0xe2, 0x00, 0xcf, 0xe3, 0x05, 0xc0, 0x00, 0xe3, 0x06, 0x05, 0x01, 0xfc, 0x7e, 0x80, 0x88, 0x70,
    0x38, 0x12, 0x40, 0x18, 0x20, 0x35, 0x00, 0x20, 0x2f, 0x21, 0x00, 0x00, 0x1e, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xf4,
];

/// Every built-in profile advertises L-PCM (8 ch) plus Dolby Digital (AC-3)
/// and DTS 5.1 in the CTA-861 Audio Data Block (C: g_gc573_edid_audio_sads).
static AUDIO_SADS: [u8; 9] = [
    0x0f, 0x07, 0x07, // LPCM, 8 ch, 32/44.1/48 kHz, 24-bit
    0x15, 0x07, 0x50, // AC-3, 6 ch, 32/44.1/48 kHz, 640 kbit/s
    0x3d, 0x06, 0xc0, // DTS, 6 ch, 44.1/48 kHz, 1536 kbit/s
];

// ---------------------------------------------------------------------------
// Validation (port of gc573_user_edid_validate)
// ---------------------------------------------------------------------------

/// Port of `gc573_user_edid_validate`. The C NULL-buffer check is
/// unrepresentable (a slice is never null); all length/block/header/
/// checksum/CTA-bounds rules are identical and return -EINVAL like C.
pub fn edid_validate(edid: &[u8]) -> Result<(), i32> {
    const HEADER: [u8; 8] = [0x00, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x00];

    if edid.len() < GC573_EDID_SIZE || edid.len() % EDID_BLOCK_SIZE != 0 {
        pr_err!(
            "EDID: invalid buffer length {} (expected {}-byte blocks)",
            edid.len(),
            EDID_BLOCK_SIZE
        );
        return Err(-libc::EINVAL);
    }

    let blocks = edid.len() / EDID_BLOCK_SIZE;
    if blocks > GC573_EDID_MAX_BLOCKS {
        pr_err!(
            "EDID: {} blocks exceeds the {} supported",
            blocks,
            GC573_EDID_MAX_BLOCKS
        );
        return Err(-libc::EINVAL);
    }
    if edid[126] as usize + 1 != blocks {
        pr_err!(
            "EDID: extension count {} does not match a {}-byte image",
            edid[126],
            edid.len()
        );
        return Err(-libc::EINVAL);
    }
    if edid[..8] != HEADER {
        pr_err!("EDID: invalid base block header");
        return Err(-libc::EINVAL);
    }
    if edid[EDID_CTA_OFFSET] != 0x02 {
        pr_err!("EDID: missing CEA-861 extension block");
        return Err(-libc::EINVAL);
    }

    for block in 0..blocks {
        let sum = edid[block * EDID_BLOCK_SIZE..(block + 1) * EDID_BLOCK_SIZE]
            .iter()
            .fold(0u8, |a, &b| a.wrapping_add(b));
        if sum != 0 {
            pr_err!("EDID: block {} checksum mismatch", block);
            return Err(-libc::EINVAL);
        }
    }

    // Walk the CTA-861 Data Block Collection so a malformed collection is
    // rejected here instead of being copied to the receiver.
    let dtd_offset = edid[EDID_CTA_OFFSET + 2] as usize;
    // C: `if (dtd_offset < 4 || dtd_offset >= EDID_BLOCK_SIZE)`.
    if !(4..EDID_BLOCK_SIZE).contains(&dtd_offset) {
        pr_err!("EDID: CTA-861 DTD offset {} out of range", dtd_offset);
        return Err(-libc::EINVAL);
    }
    let data_end = EDID_CTA_OFFSET + dtd_offset;
    let mut offset = EDID_CTA_DATA_OFFSET;
    while offset < data_end {
        let block_len = (edid[offset] & 0x1f) as usize;
        if offset + 1 + block_len > data_end {
            pr_err!(
                "EDID: CTA-861 data block at {} overruns the collection",
                offset
            );
            return Err(-libc::EINVAL);
        }
        offset += 1 + block_len;
    }

    Ok(())
}

// ---------------------------------------------------------------------------
// Unified audio profile builder (port of edid_build_unified_profile)
// ---------------------------------------------------------------------------

/// Rewrite the CTA-861 data block collection of `src` with the unified
/// audio block; every other block keeps its order and content.
///
/// The audio block grows by six bytes (two extra SADs), which shifts the
/// following data blocks and the detailed timings. When a DTD would no
/// longer fit, the optional Video Capability Data Block (extended tag 0x00)
/// is dropped to reclaim three bytes; should even that be insufficient,
/// the build fails and the caller falls back to the unmodified EDID.
fn build_unified_profile(src: &[u8; GC573_EDID_SIZE]) -> Result<[u8; GC573_EDID_SIZE], i32> {
    let src_dtd_offset = src[EDID_CTA_OFFSET + 2] as usize;
    let data_end = EDID_CTA_OFFSET + src_dtd_offset;
    let new_audio_len = 1 + AUDIO_SADS.len(); // EDID_CTA_BLOCK_LEN(EDID_CTA_AUDIO_LEN)
    let mut audio_off = 0usize;
    let mut audio_len = 0usize;
    let mut vcdb_off = 0usize;
    let mut vcdb_len = 0usize;
    let mut num_dtds = 0usize;
    let mut drop_vcdb = false;

    if src_dtd_offset < 4 || data_end > EDID_CTA_CHECKSUM_OFFSET {
        return Err(-libc::EINVAL);
    }

    let mut src_off = EDID_CTA_DATA_OFFSET;
    while src_off < data_end {
        let tag = src[src_off] >> 5;
        let len = (src[src_off] & 0x1f) as usize;

        if src_off + 1 + len > data_end {
            return Err(-libc::EINVAL);
        }
        if tag == EDID_CTA_AUDIO_TAG && audio_off == 0 {
            audio_off = src_off;
            audio_len = len;
        } else if tag == EDID_CTA_EXTENDED_TAG
            && len >= 1
            && src[src_off + 1] == EDID_CTA_EXT_VIDEO_CAPABILITY
        {
            vcdb_off = src_off;
            vcdb_len = len;
        }
        src_off += 1 + len;
    }

    // Count the detailed timings that follow the data block collection.
    let mut dtd = data_end;
    while dtd + EDID_DTD_SIZE <= EDID_CTA_CHECKSUM_OFFSET {
        if src[dtd] == 0 && src[dtd + 1] == 0 {
            break;
        }
        num_dtds += 1;
        dtd += EDID_DTD_SIZE;
    }

    // Budget for the rebuilt collection: replace the existing audio block
    // (usually +6 bytes) or append a new one (10 bytes).
    let mut base_len = data_end - EDID_CTA_DATA_OFFSET;
    if audio_off != 0 {
        base_len -= 1 + audio_len;
    }
    base_len += new_audio_len;

    // Keep every detailed timing: reclaim the optional Video Capability Data
    // Block before giving up.
    if EDID_CTA_DATA_OFFSET + base_len + num_dtds * EDID_DTD_SIZE > EDID_CTA_CHECKSUM_OFFSET {
        if vcdb_off == 0 {
            return Err(-libc::EINVAL);
        }
        drop_vcdb = true;
        base_len -= 1 + vcdb_len;
    }
    if EDID_CTA_DATA_OFFSET + base_len + num_dtds * EDID_DTD_SIZE > EDID_CTA_CHECKSUM_OFFSET {
        return Err(-libc::EINVAL);
    }

    let mut dst = *src;

    // Rebuild the collection so the audio block can change length.
    let mut dst_off = EDID_CTA_DATA_OFFSET;
    src_off = EDID_CTA_DATA_OFFSET;
    while src_off < data_end {
        let len = (src[src_off] & 0x1f) as usize;

        if audio_off != 0 && src_off == audio_off {
            dst[dst_off] = (EDID_CTA_AUDIO_TAG << 5) | (AUDIO_SADS.len() as u8 & 0x1f);
            dst[dst_off + 1..dst_off + 1 + AUDIO_SADS.len()].copy_from_slice(&AUDIO_SADS);
            dst_off += new_audio_len;
        } else if drop_vcdb && src_off == vcdb_off {
            // Optional block dropped to keep every detailed timing.
        } else {
            dst[dst_off..dst_off + 1 + len].copy_from_slice(&src[src_off..src_off + 1 + len]);
            dst_off += 1 + len;
        }
        src_off += 1 + len;
    }

    // No audio block in the source: append the unified one.
    if audio_off == 0 {
        dst[dst_off] = (EDID_CTA_AUDIO_TAG << 5) | (AUDIO_SADS.len() as u8 & 0x1f);
        dst[dst_off + 1..dst_off + 1 + AUDIO_SADS.len()].copy_from_slice(&AUDIO_SADS);
        dst_off += new_audio_len;
    }

    if dst_off != EDID_CTA_DATA_OFFSET + base_len || dst_off > EDID_CTA_CHECKSUM_OFFSET {
        return Err(-libc::EINVAL);
    }

    dst[EDID_CTA_OFFSET + 2] = (dst_off - EDID_CTA_OFFSET) as u8;
    for byte in &mut dst[dst_off..EDID_CTA_CHECKSUM_OFFSET] {
        *byte = 0;
    }

    dtd = data_end;
    while dtd + EDID_DTD_SIZE <= EDID_CTA_CHECKSUM_OFFSET {
        if src[dtd] == 0 && src[dtd + 1] == 0 {
            break;
        }
        if dst_off + EDID_DTD_SIZE > EDID_CTA_CHECKSUM_OFFSET {
            return Err(-libc::EINVAL);
        }
        dst[dst_off..dst_off + EDID_DTD_SIZE].copy_from_slice(&src[dtd..dtd + EDID_DTD_SIZE]);
        dst_off += EDID_DTD_SIZE;
        dtd += EDID_DTD_SIZE;
    }

    let sum = dst[EDID_CTA_OFFSET..EDID_CTA_CHECKSUM_OFFSET]
        .iter()
        .fold(0u8, |a, &b| a.wrapping_add(b));
    dst[EDID_CTA_CHECKSUM_OFFSET] = (0x100u16 - sum as u16) as u8;

    edid_validate(&dst)?;
    Ok(dst)
}

// ---------------------------------------------------------------------------
// Profile state (C file-scope globals, behind one mutex)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq)]
enum ActiveTable {
    Default,
    P1440P120,
    P1080P240,
    Custom,
}

struct EdidState {
    active: Option<ActiveTable>,
    active_name: String,
    custom_edid: [u8; GC573_EDID_SIZE],
    programmed: bool,
    raw_custom: bool,
    default_unified: [u8; GC573_EDID_SIZE],
    default_ready: bool,
    p1440_unified: [u8; GC573_EDID_SIZE],
    p1440_ready: bool,
    p1080_unified: [u8; GC573_EDID_SIZE],
    p1080_ready: bool,
}

impl EdidState {
    fn new() -> Self {
        EdidState {
            active: None,
            active_name: GC573_EDID_PROFILE_DEFAULT.to_string(),
            custom_edid: [0; GC573_EDID_SIZE],
            programmed: false,
            raw_custom: false,
            default_unified: [0; GC573_EDID_SIZE],
            default_ready: false,
            p1440_unified: [0; GC573_EDID_SIZE],
            p1440_ready: false,
            p1080_unified: [0; GC573_EDID_SIZE],
            p1080_ready: false,
        }
    }

    fn active_bytes(&self) -> [u8; GC573_EDID_SIZE] {
        match self.active {
            Some(ActiveTable::Default) => self.default_unified,
            Some(ActiveTable::P1440P120) => self.p1440_unified,
            Some(ActiveTable::P1080P240) => self.p1080_unified,
            Some(ActiveTable::Custom) => self.custom_edid,
            None => DEFAULT_EDID,
        }
    }
}

static EDID_STATE: OnceLock<Mutex<EdidState>> = OnceLock::new();

fn state() -> MutexGuard<'static, EdidState> {
    EDID_STATE
        .get_or_init(|| Mutex::new(EdidState::new()))
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

/// Port of `edid_use_profile` (pointer compare becomes enum compare).
fn use_profile(st: &mut EdidState, table: ActiveTable, name: &str) {
    if st.active != Some(table) {
        st.programmed = false;
    }
    st.active = Some(table);
    st.active_name = name.to_string();
}

/// Port of `edid_use_unified`: materialise the unified table on first use,
/// then select it.
fn use_unified(st: &mut EdidState, which: ActiveTable, name: &str) -> Result<(), i32> {
    let built = match which {
        ActiveTable::Default => st.default_ready,
        ActiveTable::P1440P120 => st.p1440_ready,
        ActiveTable::P1080P240 => st.p1080_ready,
        ActiveTable::Custom => unreachable!("custom tables are never unified on select"),
    };

    if !built {
        let base = match which {
            ActiveTable::Default => &DEFAULT_EDID,
            ActiveTable::P1440P120 => &EDID_1440P120,
            ActiveTable::P1080P240 => &EDID_1080P240,
            ActiveTable::Custom => unreachable!(),
        };
        let unified = build_unified_profile(base).map_err(|e| {
            pr_err!("EDID: cannot build unified profile '{}'", name);
            e
        })?;
        match which {
            ActiveTable::Default => {
                st.default_unified = unified;
                st.default_ready = true;
            }
            ActiveTable::P1440P120 => {
                st.p1440_unified = unified;
                st.p1440_ready = true;
            }
            ActiveTable::P1080P240 => {
                st.p1080_unified = unified;
                st.p1080_ready = true;
            }
            ActiveTable::Custom => unreachable!(),
        }
    }

    use_profile(st, which, name);
    Ok(())
}

/// Port of `edid_current`: resolve the active table, materialising the
/// unified default on first use. On build failure C returns the raw default
/// table without latching it; the same happens here.
fn edid_current(st: &mut EdidState) -> [u8; GC573_EDID_SIZE] {
    if st.active.is_none()
        && use_unified(st, ActiveTable::Default, GC573_EDID_PROFILE_DEFAULT).is_err()
    {
        return DEFAULT_EDID;
    }
    st.active_bytes()
}

// ---------------------------------------------------------------------------
// File loading and profile selection
// ---------------------------------------------------------------------------

/// Port of `edid_load_file`. Read semantics mirror C exactly: up to 256
/// bytes, one extra byte probe (a larger file is rejected, not truncated),
/// ferror -> -EIO, short file -> -EINVAL.
fn load_file(st: &mut EdidState, path: &str) -> Result<(), i32> {
    let mut file = match std::fs::File::open(path) {
        Ok(f) => f,
        Err(e) => {
            let errno = e.raw_os_error().unwrap_or(libc::EIO);
            pr_err!("EDID: cannot open '{}': {}", path, errno);
            return Err(-errno);
        }
    };

    let mut buffer = [0u8; GC573_EDID_SIZE];
    let mut bytes = 0usize;
    let mut read_err = false;
    while bytes < GC573_EDID_SIZE {
        match file.read(&mut buffer[bytes..]) {
            Ok(0) => break,
            Ok(n) => bytes += n,
            Err(ref e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => {
                read_err = true;
                break;
            }
        }
    }

    if bytes == GC573_EDID_SIZE {
        // Read one extra byte: an EDID image is exactly one or more 128-byte
        // blocks. A larger file must be rejected instead of silently
        // truncated (C: extra != EOF || ferror -> -EINVAL).
        let mut extra = [0u8; 1];
        match file.read(&mut extra) {
            Ok(0) => {}
            Ok(_) => {
                pr_err!("EDID: '{}' is larger than {} bytes", path, GC573_EDID_SIZE);
                return Err(-libc::EINVAL);
            }
            Err(_) => {
                pr_err!("EDID: '{}' is larger than {} bytes", path, GC573_EDID_SIZE);
                return Err(-libc::EINVAL);
            }
        }
    }
    if read_err {
        pr_err!("EDID: read error on '{}'", path);
        return Err(-libc::EIO);
    }
    if bytes != GC573_EDID_SIZE {
        pr_err!(
            "EDID: '{}' has {} bytes, expected {}",
            path,
            bytes,
            GC573_EDID_SIZE
        );
        return Err(-libc::EINVAL);
    }

    edid_validate(&buffer)?;

    // Custom EDIDs from CRU or scaler tools usually advertise L-PCM only, so
    // a console greys out Dolby/DTS. Rewrite the CTA audio block (or append
    // one) unless the caller asked for bit-exact passthrough. These three
    // messages use plain stdout with an "[EDID]" prefix, exactly like C's
    // printf calls (not pr_info).
    let selected: [u8; GC573_EDID_SIZE] = if st.raw_custom {
        let _ = writeln!(
            std::io::stdout(),
            "[EDID] Loading '{}' bit-exact (--raw-edid)",
            path
        );
        buffer
    } else if let Ok(unified) = build_unified_profile(&buffer) {
        let _ = writeln!(
            std::io::stdout(),
            "[EDID] Injected unified AC-3/DTS audio descriptors into custom EDID '{}'",
            path
        );
        unified
    } else {
        let _ = writeln!(
            std::io::stdout(),
            "[EDID] Using raw audio block from '{}' (unification bypassed: no space for SADs)",
            path
        );
        buffer
    };

    if selected != st.custom_edid {
        st.custom_edid = selected;
        st.programmed = false;
    }
    st.active = Some(ActiveTable::Custom);
    st.active_name = path.to_string();
    Ok(())
}

/// Port of `gc573_user_edid_select`. `custom_path` (when non-empty) wins
/// over `profile_name`; name matching is ASCII-case-insensitive like
/// strcasecmp.
pub fn edid_select(profile_name: Option<&str>, custom_path: Option<&str>) -> Result<(), i32> {
    let mut st = state();

    if let Some(path) = custom_path.filter(|p| !p.is_empty()) {
        return load_file(&mut st, path);
    }
    let name = match profile_name.filter(|n| !n.is_empty()) {
        Some(n) => n,
        None => {
            return use_unified(&mut st, ActiveTable::Default, GC573_EDID_PROFILE_DEFAULT);
        }
    };

    if name.eq_ignore_ascii_case("default")
        || name.eq_ignore_ascii_case("auto")
        || name.eq_ignore_ascii_case("4k60")
    {
        return use_unified(&mut st, ActiveTable::Default, GC573_EDID_PROFILE_DEFAULT);
    }
    if name.eq_ignore_ascii_case(GC573_EDID_PROFILE_1440P120) || name.eq_ignore_ascii_case("1440p")
    {
        return use_unified(&mut st, ActiveTable::P1440P120, GC573_EDID_PROFILE_1440P120);
    }
    if name.eq_ignore_ascii_case(GC573_EDID_PROFILE_1080P240) || name.eq_ignore_ascii_case("1080p")
    {
        return use_unified(&mut st, ActiveTable::P1080P240, GC573_EDID_PROFILE_1080P240);
    }
    if name.eq_ignore_ascii_case(GC573_EDID_PROFILE_BITSTREAM)
        || name.eq_ignore_ascii_case("ac3")
        || name.eq_ignore_ascii_case("dts")
    {
        // Backward compatibility: AC-3/DTS are advertised by every profile
        // now, so the legacy alias selects the unified default.
        pr_info!(
            "EDID: '{}' is a legacy alias; using the unified default profile",
            name
        );
        return use_unified(&mut st, ActiveTable::Default, GC573_EDID_PROFILE_DEFAULT);
    }

    // Anything that looks like a file is treated as a custom EDID.
    if name.contains('/') || name.contains(".bin") || name.contains(".edid") {
        return load_file(&mut st, name);
    }

    pr_err!("EDID: unknown profile '{}'", name);
    Err(-libc::EINVAL)
}

/// Port of `gc573_user_edid_active_name`.
pub fn edid_active_name() -> String {
    state().active_name.clone()
}

/// Port of `gc573_user_edid_set_raw_custom`.
pub fn edid_set_raw_custom(enable: bool) {
    state().raw_custom = enable;
}

/// Port of `gc573_user_edid_data` (C returns a process-lifetime pointer;
/// Rust returns a copy of the active 256-byte table).
pub fn edid_data() -> [u8; GC573_EDID_SIZE] {
    let mut st = state();
    edid_current(&mut st)
}

// ---------------------------------------------------------------------------
// Comparison and bitstream detection (pure w.r.t. hardware)
// ---------------------------------------------------------------------------

/// Port of `gc573_user_edid_compare`. Returns 0 on match, -EIO on mismatch,
/// -EINVAL on a bad buffer size; out-params mirror the C optional pointers.
/// Checksum bytes (offset & 0x7f == 0x7f) are excluded because the IT6805
/// generates them itself.
pub fn edid_compare(
    edid: &[u8],
    mismatches: Option<&mut u32>,
    first_offset: Option<&mut u32>,
) -> i32 {
    if edid.len() != GC573_EDID_SIZE {
        return -libc::EINVAL;
    }

    let mut st = state();
    let active = edid_current(&mut st);

    let mut count = 0u32;
    let mut first = 0u32;
    for (i, (&a, &b)) in edid.iter().zip(active.iter()).enumerate() {
        if (i & 0x7f) == 0x7f {
            continue;
        }
        if a == b {
            continue;
        }
        if count == 0 {
            first = i as u32;
        }
        count += 1;
    }

    if let Some(m) = mismatches {
        *m = count;
    }
    if let Some(f) = first_offset {
        *f = first;
    }

    if count != 0 {
        -libc::EIO
    } else {
        0
    }
}

/// Port of `gc573_user_edid_advertises_bitstream`: scans the CTA-861 Audio
/// Data Block for Short Audio Descriptors whose format code is not L-PCM.
pub fn edid_advertises_bitstream() -> bool {
    let mut st = state();
    let edid = edid_current(&mut st);

    let dtd_offset = edid[EDID_CTA_OFFSET + 2] as usize;
    let data_end = EDID_CTA_OFFSET + dtd_offset;

    if edid[EDID_CTA_OFFSET] != 0x02
        || edid[EDID_CTA_OFFSET + 1] < 3
        || dtd_offset < 4
        || data_end > EDID_CTA_CHECKSUM_OFFSET
    {
        return false;
    }

    let mut off = EDID_CTA_DATA_OFFSET;
    while off < data_end {
        let tag = edid[off] >> 5;
        let len = (edid[off] & 0x1f) as usize;

        if off + 1 + len > data_end {
            return false;
        }
        if tag != EDID_CTA_AUDIO_TAG {
            off += 1 + len;
            continue;
        }

        // Format code 1 is L-PCM; anything else is compressed audio.
        let mut sad = 0usize;
        while sad + 3 <= len {
            if (edid[off + 1 + sad] >> 3) != 0x01 {
                return true;
            }
            sad += 3;
        }
        return false;
    }

    false
}

// ---------------------------------------------------------------------------
// IT6805 register helpers and EDID RAM readback (i2c-based; the bank-switch
// (bank switching itself lives in the it6805 module)
// ---------------------------------------------------------------------------

fn it6805_write_reg(bar0: Bar0, reg: u8, val: u8) -> i32 {
    match i2c_write(
        bar0,
        GC573_I2C_BUS_PRIMARY,
        IT6805_I2C_ADDR,
        reg as u32,
        1,
        &[val],
    ) {
        Ok(()) => 0,
        Err(e) => e,
    }
}

fn it6805_read_reg(bar0: Bar0, reg: u8, val: &mut u8) -> i32 {
    match i2c_read(
        bar0,
        GC573_I2C_BUS_PRIMARY,
        IT6805_I2C_ADDR,
        reg as u32,
        1,
        std::slice::from_mut(val),
    ) {
        Ok(()) => 0,
        Err(e) => e,
    }
}

fn it6805_update_bits(bar0: Bar0, reg: u8, mask: u8, val: u8) -> i32 {
    let mut cur = 0u8;
    let ret = it6805_read_reg(bar0, reg, &mut cur);
    if ret < 0 {
        return ret;
    }
    let new_val = (cur & !mask) | (val & mask);
    if new_val == cur {
        return 0;
    }
    it6805_write_reg(bar0, reg, new_val)
}

/// Port of `it6805_find_hdmi_physical_address`: locate the HDMI VSDB
/// physical address in the CTA block; returns the offset of the two address
/// bytes, or 0 when not found. The C `size != 256` check is unrepresentable
/// (array-typed argument).
fn find_hdmi_physical_address(edid: &[u8; GC573_EDID_SIZE]) -> u8 {
    if edid[EDID_CTA_OFFSET] != 0x02
        || edid[EDID_CTA_OFFSET + 1] != 0x03
        || edid[EDID_CTA_OFFSET + 2] <= 4
    {
        return 0;
    }

    let data_end = EDID_CTA_OFFSET + edid[EDID_CTA_OFFSET + 2] as usize;
    if data_end > GC573_EDID_SIZE {
        return 0;
    }

    let mut offset = EDID_CTA_DATA_OFFSET;
    while offset < data_end {
        let length = (edid[offset] & 0x1f) as usize;
        let next = offset + length + 1;

        if next > data_end {
            return 0;
        }
        if (edid[offset] >> 5) == 0x03
            && length >= 5
            && edid[offset + 1] == 0x03
            && edid[offset + 2] == 0x0c
            && edid[offset + 3] == 0x00
        {
            return (offset + 4) as u8;
        }
        offset = next;
    }

    0
}

/// Port of `gc573_user_read_edid`: read the EDID RAM back from the IT6805
/// (256 single-byte I2C reads at the EDID slave address).
pub fn read_edid(bar0: Bar0, edid: &mut [u8; GC573_EDID_SIZE]) -> i32 {
    for (i, byte) in edid.iter_mut().enumerate() {
        let ret = match i2c_read(
            bar0,
            GC573_I2C_BUS_PRIMARY,
            IT6805_EDID_I2C_ADDR,
            i as u32,
            1,
            std::slice::from_mut(byte),
        ) {
            Ok(()) => 0,
            Err(e) => e,
        };
        if ret < 0 {
            pr_err!("EDID readback failed at offset {}: {}", i, ret);
            return ret;
        }
    }
    0
}

/// Port of `gc573_user_verify_edid`: read the EDID RAM back and compare it
/// against the selected table.
pub fn verify_edid(
    bar0: Bar0,
    mismatches: Option<&mut u32>,
    first_offset: Option<&mut u32>,
) -> i32 {
    let mut edid = [0u8; GC573_EDID_SIZE];
    let ret = read_edid(bar0, &mut edid);
    if ret < 0 {
        return ret;
    }
    edid_compare(&edid, mismatches, first_offset)
}

// ---------------------------------------------------------------------------
// EDID programming into the IT6805 DDC RAM (needs the it6805 bank state)
// ---------------------------------------------------------------------------

/// Convert a C-style i32 status from the local helpers into a Result.
fn status(ret: i32) -> Result<(), i32> {
    if ret < 0 {
        Err(ret)
    } else {
        Ok(())
    }
}

fn it6805_write_edid_byte(bar0: Bar0, offset: u32, value: u8) -> Result<(), i32> {
    let ret = match i2c_write(
        bar0,
        GC573_I2C_BUS_PRIMARY,
        IT6805_EDID_I2C_ADDR,
        offset,
        1,
        &[value],
    ) {
        Ok(()) => 0,
        Err(e) => e,
    };
    if ret < 0 {
        pr_err!("EDID write failed at offset {}: {}", offset, ret);
    }
    status(ret)
}

/// Port of `gc573_user_program_edid` (internal; the caller holds the
/// it6805 state lock). The active profile is snapshotted under the EDID
/// state lock up front because `verify_edid` re-locks it via
/// `edid_compare`; C reads the globals directly throughout.
pub(crate) fn program_edid_locked(it: &mut It6805State, bar0: Bar0) -> i32 {
    let (already_programmed, name, active) = {
        let mut st = state();
        let bytes = edid_current(&mut st);
        (st.programmed, st.active_name.clone(), bytes)
    };
    if already_programmed {
        return 0;
    }

    let ret = (|| -> Result<(), i32> {
        pr_info!(
            "Programming GC573 256-byte EDID profile '{}' into IT6805 DDC RAM...",
            name
        );

        // 1. Pull HPD low so the console acknowledges the EDID refresh.
        let _ = hw::set_gpio(bar0, hw::GC573_GPIO_INPUT_HPD, false, 120);
        if let Ok(hpd_high) = hw::get_gpio(bar0, hw::GC573_GPIO_INPUT_HPD) {
            if hpd_high {
                pr_warn!("HPD did not go low before EDID programming!");
            }
        }

        // 2. Configure DDC access.
        it6805::set_bank_locked(it, bar0, IT6805_BANK_0)?;
        status(it6805_write_reg(bar0, 0x4b, 0xa9))?;

        // 3. Program Block 0 (bytes 0..126).
        let mut sum: u8 = 0;
        for (i, &b) in active[..127].iter().enumerate() {
            it6805_write_edid_byte(bar0, i as u32, b)?;
            sum = sum.wrapping_add(b);
        }
        let block_checksum0 = sum.wrapping_neg();

        it6805::set_bank_locked(it, bar0, IT6805_BANK_0)?;
        status(it6805_write_reg(bar0, 0xc9, block_checksum0))?;
        it6805::set_bank_locked(it, bar0, IT6805_BANK_CAOF_PORT1_CTRL)?;
        status(it6805_write_reg(bar0, 0xc9, block_checksum0))?;

        // 4. Program Block 1 (bytes 128..254).
        let mut sum: u8 = 0;
        for (i, &b) in active[128..255].iter().enumerate() {
            it6805_write_edid_byte(bar0, (128 + i) as u32, b)?;
            sum = sum.wrapping_add(b);
        }
        let block_checksum1 = sum.wrapping_neg();

        // 5. Calculate HDMI VSDB physical address and per-port checksums.
        let offset = find_hdmi_physical_address(&active);
        if offset == 0 {
            pr_err!("Failed to locate HDMI physical address in EDID!");
            return Err(-libc::EINVAL);
        }
        let offset = offset as usize;

        let port_checksum0 = block_checksum1
            .wrapping_add(active[offset])
            .wrapping_add(active[offset + 1])
            .wrapping_sub(0x10);
        let port_checksum1 = block_checksum1
            .wrapping_add(active[offset])
            .wrapping_add(active[offset + 1])
            .wrapping_sub(0x20);

        it6805::set_bank_locked(it, bar0, IT6805_BANK_0)?;
        status(it6805_write_reg(bar0, 0xc6, offset as u8))?;
        status(it6805_write_reg(bar0, 0xc7, 0x10))?;
        status(it6805_write_reg(bar0, 0xc8, 0x00))?;
        status(it6805_write_reg(bar0, 0xca, port_checksum0))?;

        it6805::set_bank_locked(it, bar0, IT6805_BANK_CAOF_PORT1_CTRL)?;
        status(it6805_write_reg(bar0, 0xc7, 0x20))?;
        status(it6805_write_reg(bar0, 0xc8, 0x00))?;
        status(it6805_write_reg(bar0, 0xca, port_checksum1))?;

        // 6. Verify the EDID RAM contents before latching them.
        let mut mismatches: u32 = 0;
        let mut first: u32 = 0;
        let vret = verify_edid(bar0, Some(&mut mismatches), Some(&mut first));
        if vret < 0 {
            pr_err!(
                "EDID verification failed: {} mismatches (first at {})",
                mismatches,
                first
            );
            return Err(vret);
        }
        pr_info!("EDID RAM verified: 256 bytes match the built-in table.");

        // 7. Latch EDID DDC RAM in IT6805 hardware.
        it6805::set_bank_locked(it, bar0, IT6805_BANK_0)?;
        status(it6805_update_bits(bar0, 0xc5, 0x01, 0x00))?;
        it6805::set_bank_locked(it, bar0, IT6805_BANK_CAOF_PORT1_CTRL)?;
        status(it6805_update_bits(bar0, 0xc5, 0x01, 0x00))?;

        it6805::set_bank_locked(it, bar0, IT6805_BANK_0)?;
        status(it6805_update_bits(bar0, 0xc5, 0x10, 0x10))?;
        usleep(2000);
        status(it6805_update_bits(bar0, 0xc5, 0x10, 0x00))?;

        it6805::set_bank_locked(it, bar0, IT6805_BANK_CAOF_PORT1_CTRL)?;
        status(it6805_update_bits(bar0, 0xc5, 0x10, 0x10))?;
        usleep(2000);
        status(it6805_update_bits(bar0, 0xc5, 0x10, 0x00))?;

        it6805::set_bank_locked(it, bar0, IT6805_BANK_0)?;

        // 8. Enable video input port 0.
        status(it6805_write_reg(bar0, 0x22, 0x10))?;

        pr_info!(
            "[✓] EDID programmed and latched (DDC checksums 0x{:02x} / 0x{:02x}, offset {}).",
            port_checksum0,
            port_checksum1,
            offset
        );
        Ok(())
    })();

    let ret = match ret {
        Ok(()) => 0,
        Err(e) => e,
    };

    // out: Always release HPD after programming. The console polls DDC only
    // while HPD is high, so a failed write must not leave it stuck low.
    let _ = hw::set_gpio(bar0, hw::GC573_GPIO_INPUT_HPD, true, 150);
    if let Ok(hpd_high) = hw::get_gpio(bar0, hw::GC573_GPIO_INPUT_HPD) {
        if !hpd_high {
            pr_err!("HPD readback is still low after EDID programming!");
        }
    }

    if ret == 0 {
        state().programmed = true;
    }

    ret
}

/// Port of `gc573_user_program_edid` (public wrapper; locks the it6805
/// state, then delegates to [`program_edid_locked`]).
pub fn program_edid(bar0: Bar0) -> i32 {
    let mut guard = crate::it6805::lock_state();
    program_edid_locked(&mut guard, bar0)
}

/// Port of `gc573_user_program_edid_by_name`.
pub fn program_edid_by_name(
    bar0: Bar0,
    profile_name: Option<&str>,
    custom_path: Option<&str>,
) -> i32 {
    let ret = match edid_select(profile_name, custom_path) {
        Ok(()) => 0,
        Err(e) => e,
    };
    if ret < 0 {
        return ret;
    }
    program_edid(bar0)
}
