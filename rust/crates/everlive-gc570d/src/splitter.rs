// SPDX-License-Identifier: GPL-2.0-only
//! Port of the EDID helpers from `tools/opengc570d-userd/src/gc570d-splitter.c`:
//! downstream EDID validation, the dynamic 1440p60 bridge EDID construction
//! and CTA-861 data-block merging. These are pure functions (no hardware
//! access), ported byte-exactly; the ported `tests/test_edid.c` suite in
//! `tests/test_edid.rs` pins their behavior.
//!
//! Index arithmetic note: the C code does all offset math in `u8`. Every
//! intermediate was proven unable to wrap (offsets stay ≤ 127, block
//! lengths ≤ 32, DTD counts ≤ 6 → sums ≤ 253), so the Rust port uses
//! `usize` indices with identical comparison semantics.

use crate::receiver::GC570D_IT68051_EDID;

/// EDID base-block header (00 FF FF FF FF FF FF 00).
const EDID_HEADER: [u8; 8] = [0x00, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x00];

/// Port of `gc570d_splitter_edid_validate` (gc570d-splitter.c:3320).
///
/// Returns the number of 128-byte blocks (1..=4) for a valid EDID, or a
/// negative errno: `-EINVAL` for a missing/truncated image or an
/// extension count that exceeds the buffer, `-EILSEQ` for a bad header or
/// checksum. `None` mirrors the C NULL pointer.
pub fn edid_validate(edid: Option<&[u8]>) -> i32 {
    let Some(edid) = edid else {
        return -libc::EINVAL;
    };
    if edid.len() < 128 {
        return -libc::EINVAL;
    }
    if edid[..8] != EDID_HEADER {
        return -libc::EILSEQ;
    }

    // C: u8 checksum accumulator — wrapping sum mod 256.
    let checksum = edid[..128].iter().fold(0u8, |a, &b| a.wrapping_add(b));
    if checksum != 0 {
        return -libc::EILSEQ;
    }

    // edid[0x7e] == 0xff would wrap to zero if kept as u8; widen first.
    let mut block_count = edid[0x7e] as u32 + 1;
    if block_count > 4 {
        block_count = 4;
    }
    if edid.len() < block_count as usize * 128 {
        return -libc::EINVAL;
    }

    for block in 1..block_count as usize {
        let sum = edid[block * 128..block * 128 + 128]
            .iter()
            .fold(0u8, |a, &b| a.wrapping_add(b));
        if sum != 0 {
            return -libc::EILSEQ;
        }
    }

    block_count as i32
}

/// Port of `gc570d_splitter_build_bridge_edid` (gc570d-splitter.c:3549).
///
/// Constructs the internal 2-block bridge EDID from the bundled
/// [`GC570D_IT68051_EDID`], replacing the redundant 1080p144 CTA DTD at
/// offset 109 of block 1 with a standard 2560x1440@60 Hz (CVT-RB) DTD so
/// sources such as the Nintendo Switch 2 and PS5 can negotiate both
/// 1440p60 and 1440p120 SDR/HDR.
pub fn build_bridge_edid(edid: &mut [u8; 256]) {
    const DTD_1440P60: [u8; 18] = [
        0x56, 0x5e, 0x00, 0xa0, 0xa0, 0xa0, 0x29, 0x50, 0x30, 0x20, 0x35, 0x00, 0x55, 0x50, 0x21,
        0x00, 0x00, 0x18,
    ];

    edid.copy_from_slice(&GC570D_IT68051_EDID);
    edid[128 + 109..128 + 109 + 18].copy_from_slice(&DTD_1440P60);
    // C: edid[255] = 0; for (i = 128; i < 255; i++) edid[255] -= edid[i];
    // u8 wrapping subtraction, mod 256.
    let mut checksum = 0u8;
    for &b in &edid[128..255] {
        checksum = checksum.wrapping_sub(b);
    }
    edid[255] = checksum;
}

/// Port of `gc570d_splitter_cta_has_data_block` (gc570d-splitter.c:3804):
/// true when the CTA block already contains a data block identical to
/// `db[..total_len]`.
fn cta_has_data_block(cta: &[u8; 128], db: &[u8], total_len: usize) -> bool {
    let end = if cta[2] != 0 { cta[2] as usize } else { 127 };
    if !(4..=127).contains(&end) {
        return false;
    }
    let mut offset = 4usize;
    while offset < end {
        let len = (cta[offset] & 0x1f) as usize;
        let cur_total = len + 1;
        if offset + cur_total > end {
            break;
        }
        if cur_total == total_len && cta[offset..offset + total_len] == db[..total_len] {
            return true;
        }
        offset += cur_total;
    }
    false
}

/// Port of `gc570d_splitter_merge_cta_data_blocks` (gc570d-splitter.c:3833):
/// merge the source CTA block's data blocks (audio/video/vendor/HDR) into
/// the destination CTA block, keeping the destination's DTDs and updating
/// its DTD offset. Malformed inputs are ignored exactly like C.
pub fn merge_cta_data_blocks(dst_cta: &mut [u8; 128], src_cta: &[u8; 128]) {
    let mut dst_d = dst_cta[2] as usize;
    let src_d = src_cta[2] as usize;

    if dst_cta[0] != 0x02 || dst_cta[1] != 0x03 || src_cta[0] != 0x02 || src_cta[1] != 0x03 {
        return;
    }
    if !(4..=127).contains(&dst_d) || !(5..=127).contains(&src_d) {
        return;
    }

    dst_cta[3] |= src_cta[3] & 0x70;
    let mut offset = 4usize;
    while offset < src_d {
        let header = src_cta[offset];
        let tag = header >> 5;
        let len = (header & 0x1f) as usize;
        let total = len + 1;

        if offset + total > src_d {
            break;
        }
        if matches!(tag, 1 | 2 | 3 | 4 | 7)
            && !cta_has_data_block(dst_cta, &src_cta[offset..offset + total], total)
            && dst_d + total <= 127
        {
            // Count the destination DTDs that must be preserved (an empty
            // DTD — first two bytes zero — ends the list).
            let mut dtd_count = 0usize;
            let mut dtd_pos = dst_d;
            while dtd_pos + 18 <= 127 {
                if dst_cta[dtd_pos] == 0 && dst_cta[dtd_pos + 1] == 0 {
                    break;
                }
                dtd_count += 1;
                dtd_pos += 18;
            }
            while dtd_count > 0 && dst_d + total + dtd_count * 18 > 127 {
                dtd_count -= 1;
            }
            let kept_dtd_bytes = dtd_count * 18;
            if kept_dtd_bytes != 0 {
                // C: memmove(dst_cta + dst_d + total, dst_cta + dst_d, kept).
                dst_cta.copy_within(dst_d..dst_d + kept_dtd_bytes, dst_d + total);
            }
            dst_cta[dst_d..dst_d + total].copy_from_slice(&src_cta[offset..offset + total]);
            dst_d += total;
            dst_cta[2] = dst_d as u8;
            if dst_d + kept_dtd_bytes < 127 {
                let start = dst_d + kept_dtd_bytes;
                for b in &mut dst_cta[start..127] {
                    *b = 0;
                }
            }
        }
        offset += total;
    }
}

/* ------------------------------------------------------------------ */
/* Splitter RX timing measurement (gc570d-splitter.c)                  */
/* ------------------------------------------------------------------ */
/*
 * Port of `gc570d_splitter_measure_rx_timing`: derives the received HDMI
 * timing from the splitter's clock counter and timing registers. The
 * remaining splitter.c state machine (pump thread, worker, transmitter
 * programming) is deferred until its dependencies (userspace.c buffer
 * allocation, video.c) are ported.
 */

use crate::dev::Gc570dDev;
use crate::i2c::i2c_read8;
use crate::regs::GC570D_SPLITTER_BUS;
use std::sync::atomic::Ordering;

/// C `struct gc570d_splitter_rx_timing` (gc570d.h).
#[derive(Clone, Copy, Debug, Default)]
pub struct SplitterRxTiming {
    pub counter_sum: u32,
    pub pixel_clock: u32,
    pub tmds_clock: u32,
    pub htotal: u16,
    pub hactive: u16,
    pub vtotal: u16,
    pub vactive: u16,
    pub hfront: u16,
    pub hsync: u16,
    pub vfront: u16,
    pub vsync: u16,
    pub frame_rate: u16,
    pub depth_code: u8,
    pub flags: u8,
}

/// C `gc570d_splitter_measure_rx_timing`.
///
/// Flushes the receiver's measurement pipeline, averages one hundred
/// 10-bit clock-counter samples, then decodes the timing registers.
/// `input_color == 3` (YCbCr 4:2:0) doubles the reported horizontal
/// sample count back to the logical pixel width, exactly like C.
pub fn measure_rx_timing(dev: &Gc570dDev, input_color: u8, timing: &mut SplitterRxTiming) -> i32 {
    const TIMING_REGS: [u8; 15] = [
        0x9c, 0x9b, 0x9e, 0x9d, 0xa1, 0xa0, 0x9f, 0xaa, 0xa3, 0xa2, 0xa5, 0xa4, 0xa8, 0xa7, 0xa6,
    ];
    let bus = &GC570D_SPLITTER_BUS;
    let mut values = [0u8; 15];
    let mut counter_sum: u32 = 0;
    let mut last_irq: u32 = 0;
    let mut last_status: u32 = 0;

    let rclk = dev.splitter_rclk.load(Ordering::SeqCst);
    if rclk == 0 {
        return -libc::EAGAIN;
    }

    // The official driver first flushes the receiver's measurement
    // pipeline, then averages one hundred 10-bit clock-counter samples.
    for _ in 0..100 {
        let mut discard: u8 = 0;
        let ret = i2c_read8(
            dev,
            bus,
            0x70,
            0x48,
            Some(&mut discard),
            Some(&mut last_irq),
            Some(&mut last_status),
        );
        if ret != 0 {
            return ret;
        }
    }
    {
        let mut discard: u8 = 0;
        let ret = i2c_read8(
            dev,
            bus,
            0x70,
            0x43,
            Some(&mut discard),
            Some(&mut last_irq),
            Some(&mut last_status),
        );
        if ret != 0 {
            return ret;
        }
    }
    for _ in 0..100 {
        let mut reg9a: u8 = 0;
        let mut reg99: u8 = 0;
        let ret = i2c_read8(
            dev,
            bus,
            0x70,
            0x9a,
            Some(&mut reg9a),
            Some(&mut last_irq),
            Some(&mut last_status),
        );
        if ret != 0 {
            return ret;
        }
        let ret = i2c_read8(
            dev,
            bus,
            0x70,
            0x99,
            Some(&mut reg99),
            Some(&mut last_irq),
            Some(&mut last_status),
        );
        if ret != 0 {
            return ret;
        }
        counter_sum = counter_sum.wrapping_add((((reg9a & 0x03) as u32) << 8) | reg99 as u32);
    }
    for (i, reg) in TIMING_REGS.iter().enumerate() {
        let ret = i2c_read8(
            dev,
            bus,
            0x70,
            *reg,
            Some(&mut values[i]),
            Some(&mut last_irq),
            Some(&mut last_status),
        );
        if ret != 0 {
            return ret;
        }
    }
    let mut reg98: u8 = 0;
    let ret = i2c_read8(
        dev,
        bus,
        0x70,
        0x98,
        Some(&mut reg98),
        Some(&mut last_irq),
        Some(&mut last_status),
    );
    if ret != 0 {
        return ret;
    }

    let denominator = if counter_sum != 0 { counter_sum } else { 1 };
    // C: (u32)(((u64)rclk * 0xc800 / denominator) * 107 / 100)
    let pixel_clock =
        (((rclk as u64).wrapping_mul(0xc800) / denominator as u64).wrapping_mul(107) / 100) as u32;
    let mut tmds_clock = pixel_clock;
    let depth_code = (reg98 >> 4) & 0x03;
    if depth_code == 1 {
        tmds_clock = tmds_clock.wrapping_mul(125) / 100;
    } else if depth_code == 2 {
        tmds_clock = tmds_clock.wrapping_mul(150) / 100;
    }

    timing.counter_sum = counter_sum;
    timing.pixel_clock = pixel_clock;
    timing.tmds_clock = tmds_clock;
    timing.depth_code = depth_code;
    timing.htotal = (((values[0] & 0x3f) as u16) << 8) | values[1] as u16;
    timing.hactive = (((values[2] & 0x3f) as u16) << 8) | values[3] as u16;
    timing.hfront = (((values[4] & 0xf0) as u16) << 4) | values[5] as u16;
    timing.hsync = (((values[4] & 0x01) as u16) << 8) | values[6] as u16;
    timing.vtotal = (((values[8] & 0x3f) as u16) << 8) | values[9] as u16;
    timing.vactive = (((values[10] & 0x3f) as u16) << 8) | values[11] as u16;
    timing.vfront = (((values[12] & 0xf0) as u16) << 4) | values[13] as u16;
    timing.vsync = (((values[12] & 0x01) as u16) << 8) | values[14] as u16;
    timing.flags = values[7];
    if input_color == 3 {
        timing.hactive = timing.hactive.wrapping_mul(2);
    }
    let htotal = if timing.htotal != 0 { timing.htotal } else { 1 };
    let line_rate = pixel_clock.wrapping_mul(1000) / htotal as u32;
    let vtotal = if timing.vtotal != 0 { timing.vtotal } else { 1 };
    // C assigns the u32 quotient to the u16 field (truncating).
    timing.frame_rate = (line_rate / vtotal as u32) as u16;
    0
}

/* ------------------------------------------------------------------ */
/* Splitter init sequences (gc570d-splitter.c:170-1900)                */
/* ------------------------------------------------------------------ */

use crate::dev::{dev_err, dev_info, dev_warn};
use crate::i2c::i2c_write8;
use crate::runtime::msleep;

/// C `gc570d_splitter_update8`: read-modify-write of one register on an
/// arbitrary splitter-bus slave.
pub fn splitter_update8(dev: &Gc570dDev, slave: u8, address: u8, mask: u8, value: u8) -> i32 {
    let mut old_value: u8 = 0;
    let mut last_irq: u32 = 0;
    let mut last_status: u32 = 0;
    let ret = i2c_read8(
        dev,
        &GC570D_SPLITTER_BUS,
        slave,
        address,
        Some(&mut old_value),
        Some(&mut last_irq),
        Some(&mut last_status),
    );
    if ret != 0 {
        return ret;
    }
    i2c_write8(
        dev,
        &GC570D_SPLITTER_BUS,
        slave,
        address,
        (old_value & !mask) | (value & mask),
    )
}

/// C `gc570d_splitter_core_preamble` (gc570d-splitter.c:188).
pub fn splitter_core_preamble(dev: &Gc570dDev) -> i32 {
    const IDENTITY_REGISTERS: [u8; 4] = [0x00, 0x01, 0x02, 0x03];
    const VERIFY_REGISTERS: [u8; 5] = [0x08, 0x0e, 0x10, 0xf0, 0xf1];
    const AUXILIARY_ADDRESSES: [u8; 3] = [0x68, 0x70, 0x96];
    let mut identity = [0u8; 4];
    let mut verify = [0u8; 5];
    let mut last_irq: u32 = 0;
    let mut last_status: u32 = 0;
    let mut firmware: u8 = 0;
    let mut stage: &str = "identity";
    // C `int ret;` — assigned on every path before `out` reads it.
    let mut ret: i32;

    macro_rules! rd {
        ($l:lifetime, $reg:expr, $val:expr) => {
            ret = i2c_read8(
                dev,
                &GC570D_SPLITTER_BUS,
                0x58,
                $reg,
                Some($val),
                Some(&mut last_irq),
                Some(&mut last_status),
            );
            if ret != 0 {
                break $l;
            }
        };
    }
    macro_rules! wr {
        ($l:lifetime, $reg:expr, $val:expr) => {
            ret = i2c_write8(dev, &GC570D_SPLITTER_BUS, 0x58, $reg, $val);
            if ret != 0 {
                break $l;
            }
        };
    }
    macro_rules! upd {
        ($l:lifetime, $reg:expr, $mask:expr, $val:expr) => {
            ret = splitter_update8(dev, 0x58, $reg, $mask, $val);
            if ret != 0 {
                break $l;
            }
        };
    }

    'out: {
        for (i, r) in IDENTITY_REGISTERS.iter().enumerate() {
            rd!('out, *r, &mut identity[i]);
        }
        stage = "firmware-before-reset";
        rd!('out, 0x60, &mut firmware);
        if identity[0] != 0x54
            || identity[1] != 0x49
            || (identity[2] != 0x63 && identity[2] != 0x64)
            || identity[3] != 0x66
        {
            ret = -libc::ENODEV;
            break 'out;
        }
        if firmware != 0x19 {
            ret = -libc::EOPNOTSUPP;
            break 'out;
        }

        // Enter the official driver's state-2 reset sequence.
        dev.splitter_edid_published.store(false, Ordering::SeqCst);
        stage = "page-select-0f";
        wr!('out, 0x0f, 0x00);
        stage = "logical-reset-assert-0a";
        wr!('out, 0x0a, 0x01);
        stage = "logical-reset-release-0a";
        wr!('out, 0x0a, 0x00);
        // Repeated NACK probes inhibit recovery; match the official
        // driver 30-ms tick.
        stage = "firmware-after-quiet-delay";
        msleep(30);
        rd!('out, 0x60, &mut firmware);
        if firmware != 0x19 {
            ret = -libc::EIO;
            break 'out;
        }
        dev_info(
            dev.dev_name(),
            &format!(
                "VideoSplitter core recovered after logical reset: quiet_ms=30 firmware=0x{:02x}",
                firmware
            ),
        );
        stage = "write-10";
        wr!('out, 0x10, 0x6e);
        stage = "write-f0-first";
        wr!('out, 0xf0, 0x71);
        stage = "update-0e";
        upd!('out, 0x0e, 0x07, 0x00);
        stage = "update-08";
        upd!('out, 0x08, 0x0f, 0x0f);
        stage = "write-f0-second";
        wr!('out, 0xf0, 0x71);
        stage = "write-f1";
        wr!('out, 0xf1, 0x97);

        stage = "verify";
        for (i, r) in VERIFY_REGISTERS.iter().enumerate() {
            rd!('out, *r, &mut verify[i]);
        }
        dev_info(
            dev.dev_name(),
            &format!(
                "VideoSplitter core preamble completed: id={:02x}:{:02x}:{:02x}:{:02x} firmware={:02x} verify 08={:02x} 0e={:02x} 10={:02x} f0={:02x} f1={:02x}",
                identity[0], identity[1], identity[2], identity[3], firmware,
                verify[0], verify[1], verify[2], verify[3], verify[4]
            ),
        );

        // Post-preamble auxiliary probes: errors are logged, not
        // propagated (C overwrites ret each iteration, then sets ret = 0).
        for a in AUXILIARY_ADDRESSES {
            let mut probe_value: u8 = 0;
            let probe_ret = i2c_read8(
                dev,
                &GC570D_SPLITTER_BUS,
                a,
                0x05,
                Some(&mut probe_value),
                Some(&mut last_irq),
                Some(&mut last_status),
            );
            dev_info(
                dev.dev_name(),
                &format!(
                    "VideoSplitter post-preamble probe slave8=0x{:02x} ack={} value=0x{:02x} error={}",
                    a,
                    if probe_ret != 0 { "no" } else { "yes" },
                    if probe_ret != 0 { 0 } else { probe_value },
                    probe_ret
                ),
            );
        }
        ret = 0;
    }

    // out:
    if ret != 0 {
        dev_err(
            dev.dev_name(),
            &format!("VideoSplitter core preamble failed at {}: {}", stage, ret),
        );
    }
    ret
}

/// C `gc570d_splitter_clock_init` (gc570d-splitter.c:329).
pub fn splitter_clock_init(dev: &Gc570dDev) -> i32 {
    const SETUP_REGISTERS: [u8; 6] = [0x0f, 0x5f, 0x5f, 0x58, 0x58, 0x57];
    const SETUP_VALUES: [u8; 6] = [0x00, 0x04, 0x05, 0x12, 0x02, 0x01];
    let mut initial = [0u16; 2];
    let mut sample = [0u16; 2];
    let mut last_irq: u32 = 0;
    let mut last_status: u32 = 0;
    let mut value: u8 = 0;
    let mut low: u8 = 0;
    let mut high: u8 = 0;
    let mut verify96 = [0u8; 3];
    let mut verify58 = [0u8; 2];
    let mut stage: &str = "validate-preamble";
    let mut cleanup_needed = false;
    let mut ret: i32;

    macro_rules! rd {
        ($l:lifetime, $slave:expr, $reg:expr, $val:expr) => {
            ret = i2c_read8(
                dev,
                &GC570D_SPLITTER_BUS,
                $slave,
                $reg,
                Some($val),
                Some(&mut last_irq),
                Some(&mut last_status),
            );
            if ret != 0 {
                break $l;
            }
        };
    }
    macro_rules! wr {
        ($l:lifetime, $slave:expr, $reg:expr, $val:expr) => {
            ret = i2c_write8(dev, &GC570D_SPLITTER_BUS, $slave, $reg, $val);
            if ret != 0 {
                break $l;
            }
        };
    }
    macro_rules! upd {
        ($l:lifetime, $slave:expr, $reg:expr, $mask:expr, $val:expr) => {
            ret = splitter_update8(dev, $slave, $reg, $mask, $val);
            if ret != 0 {
                break $l;
            }
        };
    }

    'out: {
        rd!('out, 0x58, 0x08, &mut value);
        if (value & 0x0f) != 0x0f {
            ret = -libc::EAGAIN;
            break 'out;
        }
        rd!('out, 0x58, 0x10, &mut value);
        if value != 0x6e {
            ret = -libc::EAGAIN;
            break 'out;
        }
        stage = "validate-0x96";
        rd!('out, 0x96, 0x05, &mut value);

        stage = "measurement-unlock";
        wr!('out, 0x58, 0xff, 0xc3);
        cleanup_needed = true;
        wr!('out, 0x58, 0xff, 0xa5);
        for i in 0..SETUP_REGISTERS.len() {
            wr!('out, 0x58, SETUP_REGISTERS[i], SETUP_VALUES[i]);
        }

        stage = "initial-measurement";
        for (i, slot) in initial.iter_mut().enumerate() {
            wr!('out, 0x58, 0x50, 0x00);
            wr!('out, 0x58, 0x51, i as u8);
            wr!('out, 0x58, 0x54, 0x04);
            rd!('out, 0x58, 0x61, &mut low);
            rd!('out, 0x58, 0x62, &mut high);
            *slot = low as u16 | ((high as u16) << 8);
        }

        let mut seed: u16 = if initial[0] != 0xffff || initial[1] != 0 {
            0x00b0
        } else {
            0x04b0
        };
        stage = "rclk-measurement";
        for (i, slot) in sample.iter_mut().enumerate() {
            seed = seed.wrapping_add(i as u16);
            wr!('out, 0x58, 0x50, ((seed >> 8) & 0x0f) as u8);
            wr!('out, 0x58, 0x51, (seed & 0xff) as u8);
            wr!('out, 0x58, 0x54, 0x04);
            rd!('out, 0x58, 0x61, &mut low);
            rd!('out, 0x58, 0x62, &mut high);
            *slot = low as u16 | ((high as u16) << 8);
        }

        let mut sipdata: u32 = (((sample[1] & 0xff) as u32) << 16) | sample[0] as u32;
        if (sample[1] & 0xc000) == 0xc000 {
            sipdata /= 100;
        }
        let delta: u32 = sipdata.abs_diff(22000);
        let rclk: u32 = if delta < 12001 { sipdata } else { 22000 };
        dev.splitter_rclk.store(rclk, Ordering::SeqCst);
        let time_lo_max: u32 = rclk.wrapping_mul(10);

        stage = "program-derived-timing";
        wr!('out, 0x96, 0x11, (time_lo_max & 0xff) as u8);
        wr!('out, 0x96, 0x12, ((time_lo_max >> 8) & 0xff) as u8);
        upd!('out, 0x96, 0x13, 0x03, ((time_lo_max >> 16) & 0x03) as u8);
        upd!('out, 0x58, 0x1e, 0x3f, ((rclk / 1000) & 0x3f) as u8);
        wr!('out, 0x58, 0x1f, (((rclk % 1000) * 256) / 1000) as u8);

        stage = "verify-derived-timing";
        for (i, slot) in verify96.iter_mut().enumerate() {
            rd!('out, 0x96, 0x11 + i as u8, slot);
        }
        for (i, slot) in verify58.iter_mut().enumerate() {
            rd!('out, 0x58, 0x1e + i as u8, slot);
        }
        dev_info(
            dev.dev_name(),
            &format!(
                "VideoSplitter RCLK initialized: initial={:04x}/{:04x} samples={:04x}/{:04x} sipdata={} rclk={} time_lo_max={} verify96={:02x}:{:02x}:{:02x} verify58={:02x}:{:02x}",
                initial[0], initial[1], sample[0], sample[1], sipdata, rclk,
                time_lo_max, verify96[0], verify96[1], verify96[2],
                verify58[0], verify58[1]
            ),
        );
        ret = 0;
    }

    // out_cleanup:
    if cleanup_needed {
        let cleanup_ret = i2c_write8(dev, &GC570D_SPLITTER_BUS, 0x58, 0x5f, 0x00);
        if ret == 0 && cleanup_ret != 0 {
            stage = "measurement-cleanup";
            ret = cleanup_ret;
        }
        let cleanup_ret = i2c_write8(dev, &GC570D_SPLITTER_BUS, 0x58, 0x0f, 0x00);
        if ret == 0 && cleanup_ret != 0 {
            stage = "measurement-cleanup";
            ret = cleanup_ret;
        }
        let cleanup_ret = i2c_write8(dev, &GC570D_SPLITTER_BUS, 0x58, 0xff, 0xff);
        if ret == 0 && cleanup_ret != 0 {
            stage = "measurement-cleanup";
            ret = cleanup_ret;
        }
    }
    // out_log_error:
    if ret != 0 {
        dev_err(
            dev.dev_name(),
            &format!(
                "VideoSplitter RCLK initialization failed at {}: {}",
                stage, ret
            ),
        );
    }
    ret
}

/// C `gc570d_splitter_route_init` (gc570d-splitter.c:509).
pub fn splitter_route_init(dev: &Gc570dDev) -> i32 {
    const ROUTE_REGISTERS: [u8; 5] = [0x50, 0x2c, 0x2d, 0x2e, 0x2f];
    let mut verify = [0u8; 5];
    let mut last_irq: u32 = 0;
    let mut last_status: u32 = 0;
    let mut value: u8 = 0;
    let mut stage: &str = "validate-rclk";
    let mut ret: i32;

    'out: {
        ret = i2c_read8(
            dev,
            &GC570D_SPLITTER_BUS,
            0x58,
            0x1e,
            Some(&mut value),
            Some(&mut last_irq),
            Some(&mut last_status),
        );
        if ret != 0 {
            break 'out;
        }
        if (value & 0x3f) == 0 {
            ret = -libc::EAGAIN;
            break 'out;
        }
        ret = i2c_read8(
            dev,
            &GC570D_SPLITTER_BUS,
            0x96,
            0x13,
            Some(&mut value),
            Some(&mut last_irq),
            Some(&mut last_status),
        );
        if ret != 0 {
            break 'out;
        }
        if (value & 0x03) == 0 {
            ret = -libc::EAGAIN;
            break 'out;
        }

        stage = "update-96-50";
        ret = splitter_update8(dev, 0x96, 0x50, 0x04, 0x00);
        if ret != 0 {
            break 'out;
        }
        stage = "write-96-2c";
        ret = i2c_write8(dev, &GC570D_SPLITTER_BUS, 0x96, 0x2c, 0x69);
        if ret != 0 {
            break 'out;
        }
        stage = "write-96-2d";
        ret = i2c_write8(dev, &GC570D_SPLITTER_BUS, 0x96, 0x2d, 0x6b);
        if ret != 0 {
            break 'out;
        }
        stage = "write-96-2e";
        ret = i2c_write8(dev, &GC570D_SPLITTER_BUS, 0x96, 0x2e, 0x6d);
        if ret != 0 {
            break 'out;
        }
        stage = "write-96-2f";
        ret = i2c_write8(dev, &GC570D_SPLITTER_BUS, 0x96, 0x2f, 0x6f);
        if ret != 0 {
            break 'out;
        }

        stage = "verify-route";
        for (i, r) in ROUTE_REGISTERS.iter().enumerate() {
            ret = i2c_read8(
                dev,
                &GC570D_SPLITTER_BUS,
                0x96,
                *r,
                Some(&mut verify[i]),
                Some(&mut last_irq),
                Some(&mut last_status),
            );
            if ret != 0 {
                break 'out;
            }
        }
        if (verify[0] & 0x04) != 0
            || verify[1] != 0x69
            || verify[2] != 0x6b
            || verify[3] != 0x6d
            || verify[4] != 0x6f
        {
            ret = -libc::EILSEQ;
            break 'out;
        }
        dev_info(
            dev.dev_name(),
            &format!(
                "VideoSplitter auxiliary route initialized: verify96 50={:02x} 2c={:02x} 2d={:02x} 2e={:02x} 2f={:02x}",
                verify[0], verify[1], verify[2], verify[3], verify[4]
            ),
        );
        return 0;
    }

    // out:
    dev_err(
        dev.dev_name(),
        &format!("VideoSplitter auxiliary route failed at {}: {}", stage, ret),
    );
    ret
}

/// C `gc570d_splitter_output_preamble` (gc570d-splitter.c:615).
pub fn splitter_output_preamble(dev: &Gc570dDev) -> i32 {
    const ROUTE_REGISTERS: [u8; 4] = [0x2c, 0x2d, 0x2e, 0x2f];
    const ROUTE_VALUES: [u8; 4] = [0x69, 0x6b, 0x6d, 0x6f];
    let mut verify = [0u8; 3];
    let mut last_irq: u32 = 0;
    let mut last_status: u32 = 0;
    let mut value: u8 = 0;
    let mut stage: &str = "validate-route";
    let mut ret: i32;

    macro_rules! out_wr {
        ($l:lifetime, $stage:expr, $reg:expr, $val:expr) => {
            stage = $stage;
            ret = i2c_write8(dev, &GC570D_SPLITTER_BUS, 0x70, $reg, $val);
            if ret != 0 {
                break $l;
            }
        };
    }

    'out: {
        for i in 0..ROUTE_REGISTERS.len() {
            ret = i2c_read8(
                dev,
                &GC570D_SPLITTER_BUS,
                0x96,
                ROUTE_REGISTERS[i],
                Some(&mut value),
                Some(&mut last_irq),
                Some(&mut last_status),
            );
            if ret != 0 {
                break 'out;
            }
            if value != ROUTE_VALUES[i] {
                ret = -libc::EAGAIN;
                break 'out;
            }
        }

        out_wr!('out, "write-22-reset", 0x22, 0x08);
        out_wr!('out, "write-23-reset", 0x23, 0x01);
        out_wr!('out, "write-22-start", 0x22, 0x17);
        out_wr!('out, "write-24-start", 0x24, 0xf8);
        msleep(10);
        out_wr!('out, "write-23-release", 0x23, 0xa0);
        out_wr!('out, "write-22-stop", 0x22, 0x00);
        out_wr!('out, "write-24-stop", 0x24, 0x00);

        stage = "verify-output-preamble";
        for (i, slot) in verify.iter_mut().enumerate() {
            ret = i2c_read8(
                dev,
                &GC570D_SPLITTER_BUS,
                0x70,
                0x22 + i as u8,
                Some(slot),
                Some(&mut last_irq),
                Some(&mut last_status),
            );
            if ret != 0 {
                break 'out;
            }
        }
        if verify[0] != 0x00 || verify[1] != 0xa0 || verify[2] != 0x00 {
            ret = -libc::EILSEQ;
            break 'out;
        }
        dev_info(
            dev.dev_name(),
            &format!(
                "VideoSplitter output preamble completed: verify70 22={:02x} 23={:02x} 24={:02x}",
                verify[0], verify[1], verify[2]
            ),
        );
        return 0;
    }

    // out:
    dev_err(
        dev.dev_name(),
        &format!("VideoSplitter output preamble failed at {}: {}", stage, ret),
    );
    ret
}

/// C `gc570d_splitter_post_reset_init` (gc570d-splitter.c:712).
pub fn splitter_post_reset_init(dev: &Gc570dDev) -> i32 {
    let mut verify08: u8 = 0;
    let mut verify24: u8 = 0;
    let mut verify29: u8 = 0;
    let mut verify3c: u8 = 0;
    let mut verifyce: u8 = 0;
    let mut value: u8 = 0;
    let mut last_irq: u32 = 0;
    let mut last_status: u32 = 0;
    let mut stage: &str = "validate-output-preamble";
    let mut ret: i32;

    macro_rules! upd {
        ($l:lifetime, $stage:expr, $reg:expr, $mask:expr, $val:expr) => {
            stage = $stage;
            ret = splitter_update8(dev, 0x70, $reg, $mask, $val);
            if ret != 0 {
                break $l;
            }
        };
    }
    macro_rules! wr {
        ($l:lifetime, $stage:expr, $reg:expr, $val:expr) => {
            stage = $stage;
            ret = i2c_write8(dev, &GC570D_SPLITTER_BUS, 0x70, $reg, $val);
            if ret != 0 {
                break $l;
            }
        };
    }
    macro_rules! rd {
        ($l:lifetime, $stage:expr, $reg:expr, $val:expr) => {
            stage = $stage;
            ret = i2c_read8(
                dev,
                &GC570D_SPLITTER_BUS,
                0x70,
                $reg,
                Some($val),
                Some(&mut last_irq),
                Some(&mut last_status),
            );
            if ret != 0 {
                break $l;
            }
        };
    }

    'out: {
        ret = i2c_read8(
            dev,
            &GC570D_SPLITTER_BUS,
            0x70,
            0x22,
            Some(&mut value),
            Some(&mut last_irq),
            Some(&mut last_status),
        );
        if ret != 0 {
            break 'out;
        }
        if value != 0x00 {
            ret = -libc::EAGAIN;
            break 'out;
        }
        ret = i2c_read8(
            dev,
            &GC570D_SPLITTER_BUS,
            0x70,
            0x23,
            Some(&mut value),
            Some(&mut last_irq),
            Some(&mut last_status),
        );
        if ret != 0 {
            break 'out;
        }
        if value != 0xa0 {
            ret = -libc::EAGAIN;
            break 'out;
        }
        ret = i2c_read8(
            dev,
            &GC570D_SPLITTER_BUS,
            0x70,
            0x24,
            Some(&mut value),
            Some(&mut last_irq),
            Some(&mut last_status),
        );
        if ret != 0 {
            break 'out;
        }
        if value != 0x00 {
            ret = -libc::EAGAIN;
            break 'out;
        }

        upd!('out, "bank-0-initial", 0x0f, 0x03, 0x00);
        upd!('out, "enable-29", 0x29, 0x01, 0x01);
        upd!('out, "configure-2a", 0x2a, 0x41, 0x41);
        upd!('out, "bank-3-initial", 0x0f, 0x03, 0x03);
        upd!('out, "clear-3a", 0x3a, 0x80, 0x00);
        upd!('out, "clear-3b", 0x3b, 0xc0, 0x00);
        upd!('out, "set-a0", 0xa0, 0x80, 0x80);
        upd!('out, "set-a1", 0xa1, 0x80, 0x80);
        upd!('out, "set-a2", 0xa2, 0x80, 0x80);
        upd!('out, "set-a7", 0xa7, 0x10, 0x10);
        upd!('out, "set-48", 0x48, 0x80, 0x80);
        upd!('out, "bank-0-caof", 0x0f, 0x03, 0x00);
        upd!('out, "clear-2a-40", 0x2a, 0x40, 0x00);
        upd!('out, "set-24-04", 0x24, 0x04, 0x04);
        wr!('out, "clear-25", 0x25, 0x00);
        wr!('out, "clear-26", 0x26, 0x00);
        wr!('out, "clear-27", 0x27, 0x00);
        wr!('out, "clear-28", 0x28, 0x00);
        upd!('out, "clear-3c-10", 0x3c, 0x10, 0x00);
        upd!('out, "bank-3-caof", 0x0f, 0x03, 0x03);
        upd!('out, "set-3a-caof", 0x3a, 0x80, 0x80);
        upd!('out, "bank-0-poll", 0x0f, 0x03, 0x00);

        rd!('out, "caof-initial-read", 0x08, &mut value);
        let mut polls: u32 = 0;
        while polls < 31 && (value & 0x30) == 0 {
            rd!('out, "caof-poll", 0x08, &mut value);
            if polls > 2 {
                upd!('out, "caof-restart-set", 0x2a, 0x40, 0x40);
                upd!('out, "caof-restart-clear", 0x2a, 0x40, 0x00);
            }
            // FIX: Prevent tight infinite looping timeout hardware race
            // conditions (C comment).
            msleep(10);
            polls += 1;
        }
        let caof_value = value;
        if (value & 0x30) == 0 {
            upd!('out, "bank-3-caof-timeout", 0x0f, 0x03, 0x03);
            upd!('out, "clear-3a-caof-timeout", 0x3a, 0x80, 0x00);
            upd!('out, "bank-0-caof-timeout", 0x0f, 0x03, 0x00);
            upd!('out, "caof-timeout-restart-set", 0x2a, 0x40, 0x40);
            upd!('out, "caof-timeout-restart-clear", 0x2a, 0x40, 0x00);
        }

        upd!('out, "bank-3-final", 0x0f, 0x03, 0x03);
        rd!('out, "read-5a", 0x5a, &mut value);
        rd!('out, "read-59-first", 0x59, &mut value);
        rd!('out, "read-59-second", 0x59, &mut value);
        upd!('out, "clear-3a-final", 0x3a, 0x80, 0x00);
        upd!('out, "clear-a0", 0xa0, 0x80, 0x00);
        upd!('out, "clear-a1", 0xa1, 0x80, 0x00);
        upd!('out, "clear-a2", 0xa2, 0x80, 0x00);
        upd!('out, "bank-0-final", 0x0f, 0x03, 0x00);
        upd!('out, "set-08-30", 0x08, 0x30, 0x30);
        upd!('out, "clear-29", 0x29, 0x01, 0x00);
        upd!('out, "clear-24-04", 0x24, 0x04, 0x00);
        upd!('out, "set-3c-10", 0x3c, 0x10, 0x10);
        upd!('out, "clear-ce-20", 0xce, 0x20, 0x00);

        rd!('out, "verify-08", 0x08, &mut verify08);
        rd!('out, "verify-24", 0x24, &mut verify24);
        rd!('out, "verify-29", 0x29, &mut verify29);
        rd!('out, "verify-3c", 0x3c, &mut verify3c);
        rd!('out, "verify-ce", 0xce, &mut verifyce);
        // reg08[5:4] are status bits cleared by writing ones, not latches.
        if (verify08 & 0x30) != 0
            || (verify24 & 0x04) != 0
            || (verify29 & 0x01) != 0
            || (verify3c & 0x10) == 0
            || (verifyce & 0x20) != 0
        {
            ret = -libc::EILSEQ;
            stage = "verify-final";
            break 'out;
        }

        dev_info(
            dev.dev_name(),
            &format!(
                "VideoSplitter post-reset initialization completed: polls={} caof=0x{:02x} verify70 08={:02x} 24={:02x} 29={:02x} 3c={:02x} ce={:02x}",
                polls, caof_value, verify08, verify24, verify29, verify3c, verifyce
            ),
        );
        return 0;
    }

    // out_restore_bank:
    let cleanup_ret = splitter_update8(dev, 0x70, 0x0f, 0x03, 0x00);
    if cleanup_ret != 0 {
        dev_warn(
            dev.dev_name(),
            &format!("VideoSplitter failed to restore bank 0: {}", cleanup_ret),
        );
    }
    // out:
    dev_err(
        dev.dev_name(),
        &format!(
            "VideoSplitter post-reset initialization failed at {}: {}",
            stage, ret
        ),
    );
    ret
}

/// C `gc570d_splitter_output_mode_init` (gc570d-splitter.c:907).
pub fn splitter_output_mode_init(dev: &Gc570dDev) -> i32 {
    struct RegOp {
        reg: u8,
        mask: u8,
        value: u8,
        direct: bool,
    }
    const OPERATIONS: &[RegOp] = &[
        RegOp {
            reg: 0x56,
            mask: 0xff,
            value: 0xff,
            direct: true,
        },
        RegOp {
            reg: 0x57,
            mask: 0xff,
            value: 0xff,
            direct: true,
        },
        RegOp {
            reg: 0x0f,
            mask: 0x03,
            value: 0x03,
            direct: false,
        },
        RegOp {
            reg: 0xa8,
            mask: 0x08,
            value: 0x08,
            direct: false,
        },
        RegOp {
            reg: 0xa7,
            mask: 0x40,
            value: 0x40,
            direct: false,
        },
        RegOp {
            reg: 0x26,
            mask: 0x20,
            value: 0x00,
            direct: false,
        },
        // The official driver sets object+0xb85 to 1 for this path.
        RegOp {
            reg: 0x27,
            mask: 0xff,
            value: 0x9f,
            direct: false,
        },
        RegOp {
            reg: 0x28,
            mask: 0xff,
            value: 0x9f,
            direct: false,
        },
        RegOp {
            reg: 0x29,
            mask: 0xff,
            value: 0x9f,
            direct: false,
        },
        RegOp {
            reg: 0x0f,
            mask: 0x03,
            value: 0x00,
            direct: false,
        },
        RegOp {
            reg: 0x28,
            mask: 0x59,
            value: 0x59,
            direct: false,
        },
        RegOp {
            reg: 0x2a,
            mask: 0x01,
            value: 0x01,
            direct: false,
        },
        RegOp {
            reg: 0x43,
            mask: 0x02,
            value: 0x00,
            direct: false,
        },
        RegOp {
            reg: 0x44,
            mask: 0x3f,
            value: 0x19,
            direct: false,
        },
        RegOp {
            reg: 0x3c,
            mask: 0x01,
            value: 0x00,
            direct: false,
        },
        RegOp {
            reg: 0x45,
            mask: 0xff,
            value: 0xdf,
            direct: true,
        },
        RegOp {
            reg: 0x46,
            mask: 0x3f,
            value: 0x15,
            direct: false,
        },
        RegOp {
            reg: 0x47,
            mask: 0xff,
            value: 0x88,
            direct: false,
        },
        RegOp {
            reg: 0x49,
            mask: 0xff,
            value: 0xe1,
            direct: true,
        },
        RegOp {
            reg: 0x23,
            mask: 0xff,
            value: 0xa0,
            direct: true,
        },
        RegOp {
            reg: 0x53,
            mask: 0xff,
            value: 0x0f,
            direct: true,
        },
        RegOp {
            reg: 0xe3,
            mask: 0xff,
            value: 0x04,
            direct: true,
        },
        RegOp {
            reg: 0xce,
            mask: 0x80,
            value: 0x00,
            direct: false,
        },
        RegOp {
            reg: 0x3c,
            mask: 0x20,
            value: 0x00,
            direct: false,
        },
        RegOp {
            reg: 0x0f,
            mask: 0x03,
            value: 0x03,
            direct: false,
        },
        RegOp {
            reg: 0xe3,
            mask: 0x01,
            value: 0x01,
            direct: false,
        },
        RegOp {
            reg: 0xe3,
            mask: 0x06,
            value: 0x03,
            direct: false,
        },
        RegOp {
            reg: 0xf0,
            mask: 0xff,
            value: 0xa0,
            direct: true,
        },
        RegOp {
            reg: 0x0f,
            mask: 0x03,
            value: 0x00,
            direct: false,
        },
        RegOp {
            reg: 0x28,
            mask: 0x88,
            value: 0x88,
            direct: false,
        },
        RegOp {
            reg: 0x3b,
            mask: 0x20,
            value: 0x20,
            direct: false,
        },
        RegOp {
            reg: 0x26,
            mask: 0xff,
            value: 0xff,
            direct: true,
        },
        RegOp {
            reg: 0x42,
            mask: 0x20,
            value: 0x00,
            direct: false,
        },
    ];
    const BANK0_REGISTERS: [u8; 18] = [
        0x23, 0x26, 0x28, 0x2a, 0x3b, 0x3c, 0x42, 0x43, 0x44, 0x45, 0x46, 0x47, 0x49, 0x53, 0x56,
        0x57, 0xce, 0xe3,
    ];
    const BANK3_REGISTERS: [u8; 8] = [0x26, 0x27, 0x28, 0x29, 0xa7, 0xa8, 0xe3, 0xf0];
    let mut bank0 = [0u8; 18];
    let mut bank3 = [0u8; 8];
    let mut last_irq: u32 = 0;
    let mut last_status: u32 = 0;
    let mut value: u8 = 0;
    let mut stage: &str = "validate-post-reset";
    let mut ret: i32;

    'out: {
        ret = i2c_read8(
            dev,
            &GC570D_SPLITTER_BUS,
            0x70,
            0x24,
            Some(&mut value),
            Some(&mut last_irq),
            Some(&mut last_status),
        );
        if ret != 0 {
            break 'out;
        }
        if (value & 0x04) != 0 {
            ret = -libc::EAGAIN;
            break 'out;
        }
        ret = i2c_read8(
            dev,
            &GC570D_SPLITTER_BUS,
            0x70,
            0x3c,
            Some(&mut value),
            Some(&mut last_irq),
            Some(&mut last_status),
        );
        if ret != 0 {
            break 'out;
        }
        if (value & 0x10) == 0 {
            ret = -libc::EAGAIN;
            break 'out;
        }

        for (i, op) in OPERATIONS.iter().enumerate() {
            stage = "apply-operation";
            if op.direct {
                ret = i2c_write8(dev, &GC570D_SPLITTER_BUS, 0x70, op.reg, op.value);
            } else {
                ret = splitter_update8(dev, 0x70, op.reg, op.mask, op.value);
            }
            if ret != 0 {
                dev_err(
                    dev.dev_name(),
                    &format!(
                        "VideoSplitter output-mode operation {} reg={:02x} mask={:02x} value={:02x} failed: {}",
                        i, op.reg, op.mask, op.value, ret
                    ),
                );
                break 'out;
            }
        }

        stage = "verify-bank-0";
        for (i, r) in BANK0_REGISTERS.iter().enumerate() {
            ret = i2c_read8(
                dev,
                &GC570D_SPLITTER_BUS,
                0x70,
                *r,
                Some(&mut bank0[i]),
                Some(&mut last_irq),
                Some(&mut last_status),
            );
            if ret != 0 {
                break 'out;
            }
        }
        if bank0[0] != 0xa0
            || bank0[1] != 0xff
            || (bank0[2] & 0xd9) != 0xd9
            || (bank0[3] & 0x01) == 0
            || (bank0[4] & 0x20) == 0
            || (bank0[5] & 0x21) != 0
            || (bank0[6] & 0x20) != 0
            || (bank0[7] & 0x02) != 0
            || (bank0[8] & 0x3f) != 0x19
            || bank0[9] != 0xdf
            || (bank0[10] & 0x3f) != 0x15
            || bank0[11] != 0x88
            || bank0[12] != 0xe1
            || bank0[13] != 0x0f
            || bank0[14] != 0xff
            || bank0[15] != 0xff
            || (bank0[16] & 0x80) != 0
            || bank0[17] != 0x04
        {
            ret = -libc::EILSEQ;
            break 'out;
        }

        stage = "select-bank-3-verify";
        ret = splitter_update8(dev, 0x70, 0x0f, 0x03, 0x03);
        if ret != 0 {
            break 'out;
        }
        stage = "verify-bank-3";
        for (i, r) in BANK3_REGISTERS.iter().enumerate() {
            ret = i2c_read8(
                dev,
                &GC570D_SPLITTER_BUS,
                0x70,
                *r,
                Some(&mut bank3[i]),
                Some(&mut last_irq),
                Some(&mut last_status),
            );
            if ret != 0 {
                break 'out;
            }
        }
        if (bank3[0] & 0x20) != 0
            || bank3[1] != 0x9f
            || bank3[2] != 0x9f
            || bank3[3] != 0x9f
            || (bank3[4] & 0x40) == 0
            || (bank3[5] & 0x08) == 0
            || (bank3[6] & 0x07) != 0x03
            || bank3[7] != 0xa0
        {
            ret = -libc::EILSEQ;
            break 'out;
        }

        stage = "restore-bank-0";
        ret = splitter_update8(dev, 0x70, 0x0f, 0x03, 0x00);
        if ret != 0 {
            break 'out;
        }

        dev_info(
            dev.dev_name(),
            &format!(
                "VideoSplitter output mode initialized: bank0 23={:02x} 26={:02x} 28={:02x} 3b={:02x} 3c={:02x} 44={:02x} 53={:02x} e3={:02x} bank3 27={:02x} 28={:02x} 29={:02x} a7={:02x} a8={:02x} e3={:02x} f0={:02x}",
                bank0[0], bank0[1], bank0[2], bank0[4], bank0[5],
                bank0[8], bank0[13], bank0[17], bank3[1], bank3[2],
                bank3[3], bank3[4], bank3[5], bank3[6], bank3[7]
            ),
        );
        return 0;
    }

    // out_restore_bank:
    let cleanup_ret = splitter_update8(dev, 0x70, 0x0f, 0x03, 0x00);
    if cleanup_ret != 0 {
        dev_warn(
            dev.dev_name(),
            &format!(
                "VideoSplitter output mode failed to restore bank 0: {}",
                cleanup_ret
            ),
        );
    }
    // out:
    dev_err(
        dev.dev_name(),
        &format!(
            "VideoSplitter output mode initialization failed at {}: {}",
            stage, ret
        ),
    );
    ret
}

/// C `gc570d_splitter_output_followup` (gc570d-splitter.c:1103).
pub fn splitter_output_followup(dev: &Gc570dDev) -> i32 {
    let mut hpd_initial: u8 = 0;
    let mut verify26: u8 = 0;
    let mut verify53: u8 = 0;
    let mut verify54: u8 = 0;
    let mut verify55: u8 = 0;
    let mut verify57: u8 = 0;
    let mut verifyc5: u8 = 0;
    let mut verify_main0a: u8 = 0;
    let mut bank3 = [0u8; 5];
    let mut last_irq: u32 = 0;
    let mut last_status: u32 = 0;
    let mut stage: &str = "validate-output-mode";
    let mut ret: i32;

    macro_rules! upd {
        ($l:lifetime, $stage:expr, $slave:expr, $reg:expr, $mask:expr, $val:expr) => {
            stage = $stage;
            ret = splitter_update8(dev, $slave, $reg, $mask, $val);
            if ret != 0 {
                break $l;
            }
        };
    }
    macro_rules! wr {
        ($l:lifetime, $stage:expr, $reg:expr, $val:expr) => {
            stage = $stage;
            ret = i2c_write8(dev, &GC570D_SPLITTER_BUS, 0x70, $reg, $val);
            if ret != 0 {
                break $l;
            }
        };
    }
    macro_rules! rd {
        ($l:lifetime, $stage:expr, $slave:expr, $reg:expr, $val:expr) => {
            stage = $stage;
            ret = i2c_read8(
                dev,
                &GC570D_SPLITTER_BUS,
                $slave,
                $reg,
                Some($val),
                Some(&mut last_irq),
                Some(&mut last_status),
            );
            if ret != 0 {
                break $l;
            }
        };
    }

    'out: {
        ret = i2c_read8(
            dev,
            &GC570D_SPLITTER_BUS,
            0x70,
            0x26,
            Some(&mut verify26),
            Some(&mut last_irq),
            Some(&mut last_status),
        );
        if ret != 0 {
            break 'out;
        }
        ret = i2c_read8(
            dev,
            &GC570D_SPLITTER_BUS,
            0x70,
            0x28,
            Some(&mut verify53),
            Some(&mut last_irq),
            Some(&mut last_status),
        );
        if ret != 0 {
            break 'out;
        }
        if verify26 != 0xff || (verify53 & 0xd9) != 0xd9 {
            ret = -libc::EAGAIN;
            break 'out;
        }

        upd!('out, "clear-53", 0x70, 0x53, 0xe0, 0x00);
        upd!('out, "clear-54", 0x70, 0x54, 0xff, 0x00);
        upd!('out, "clear-55-low", 0x70, 0x55, 0x07, 0x00);
        upd!('out, "clear-57-low", 0x70, 0x57, 0x0f, 0x00);
        upd!('out, "pulse-c5-set", 0x70, 0xc5, 0x10, 0x10);
        upd!('out, "pulse-c5-clear", 0x70, 0xc5, 0x10, 0x00);
        upd!('out, "main-pulse-set", 0x58, 0x0a, 0x04, 0x04);
        msleep(1);
        upd!('out, "main-pulse-clear", 0x58, 0x0a, 0x04, 0x00);

        // Initial state+0x15 is zero here, so the official driver calls
        // helper(..., 0).
        upd!('out, "select-bank-3-hpd", 0x70, 0x0f, 0x03, 0x03);
        rd!('out, "read-hpd", 0x70, 0xab, &mut hpd_initial);
        if hpd_initial == 0xca {
            wr!('out, "hpd-transition", 0xab, 0x4a);
            wr!('out, "hpd-low", 0xab, 0x00);
            wr!('out, "clear-ac", 0xac, 0x00);
        }
        upd!('out, "select-bank-0-helper", 0x70, 0x0f, 0x03, 0x00);
        wr!('out, "write-26-helper", 0x26, 0xff);
        wr!('out, "write-55-helper", 0x55, 0x00);

        upd!('out, "select-bank-3-final", 0x70, 0x0f, 0x03, 0x03);
        wr!('out, "write-27-final", 0x27, 0x9f);
        wr!('out, "write-28-final", 0x28, 0x9f);
        wr!('out, "write-29-final", 0x29, 0x9f);
        wr!('out, "write-20-final", 0x20, 0x1b);
        wr!('out, "write-21-final", 0x21, 0x03);
        upd!('out, "select-bank-0-final", 0x70, 0x0f, 0x03, 0x00);

        rd!('out, "verify-26", 0x70, 0x26, &mut verify26);
        rd!('out, "verify-53", 0x70, 0x53, &mut verify53);
        rd!('out, "verify-54", 0x70, 0x54, &mut verify54);
        rd!('out, "verify-55", 0x70, 0x55, &mut verify55);
        rd!('out, "verify-57", 0x70, 0x57, &mut verify57);
        rd!('out, "verify-c5", 0x70, 0xc5, &mut verifyc5);
        rd!('out, "verify-main-0a", 0x58, 0x0a, &mut verify_main0a);
        if verify26 != 0xff
            || (verify53 & 0xe0) != 0
            || verify54 != 0x00
            || verify55 != 0x00
            || (verify57 & 0x0f) != 0
            || (verifyc5 & 0x10) != 0
            || (verify_main0a & 0x04) != 0
        {
            ret = -libc::EILSEQ;
            stage = "verify-bank-0";
            break 'out;
        }

        upd!('out, "select-bank-3-verify", 0x70, 0x0f, 0x03, 0x03);
        for (i, slot) in bank3.iter_mut().enumerate() {
            let reg = if i < 3 {
                0x27 + i as u8
            } else {
                0x20 + i as u8 - 3
            };
            rd!('out, "verify-bank-3", 0x70, reg, slot);
        }
        if bank3[0] != 0x9f
            || bank3[1] != 0x9f
            || bank3[2] != 0x9f
            || bank3[3] != 0x1b
            || bank3[4] != 0x03
        {
            ret = -libc::EILSEQ;
            stage = "verify-bank-3-values";
            break 'out;
        }
        upd!('out, "restore-bank-0", 0x70, 0x0f, 0x03, 0x00);

        dev_info(
            dev.dev_name(),
            &format!(
                "VideoSplitter output follow-up completed: hpd_initial={:02x} bank0 26={:02x} 53={:02x} 54={:02x} 55={:02x} 57={:02x} c5={:02x} main0a={:02x} bank3 27={:02x} 28={:02x} 29={:02x} 20={:02x} 21={:02x}",
                hpd_initial, verify26, verify53, verify54, verify55, verify57,
                verifyc5, verify_main0a, bank3[0], bank3[1], bank3[2],
                bank3[3], bank3[4]
            ),
        );
        return 0;
    }

    // out_restore_bank:
    let cleanup_ret = splitter_update8(dev, 0x70, 0x0f, 0x03, 0x00);
    if cleanup_ret != 0 {
        dev_warn(
            dev.dev_name(),
            &format!(
                "VideoSplitter follow-up failed to restore bank 0: {}",
                cleanup_ret
            ),
        );
    }
    // out:
    dev_err(
        dev.dev_name(),
        &format!(
            "VideoSplitter output follow-up failed at {}: {}",
            stage, ret
        ),
    );
    ret
}

/// C `gc570d_splitter_aux_enable_pulse` (gc570d-splitter.c:1274).
pub fn splitter_aux_enable_pulse(dev: &Gc570dDev) -> i32 {
    let mut verify_c5: u8 = 0;
    let mut verify_96_20: u8 = 0;
    let mut aux_value: u8 = 0;
    let mut last_irq: u32 = 0;
    let mut last_status: u32 = 0;
    let mut ret: i32;

    'out: {
        ret = i2c_read8(
            dev,
            &GC570D_SPLITTER_BUS,
            0x70,
            0x55,
            Some(&mut verify_c5),
            Some(&mut last_irq),
            Some(&mut last_status),
        );
        if ret != 0 {
            break 'out;
        }
        if verify_c5 != 0x00 {
            ret = -libc::EAGAIN;
            break 'out;
        }

        ret = splitter_update8(dev, 0x70, 0xc5, 0x01, 0x01);
        if ret != 0 {
            break 'out;
        }
        ret = i2c_write8(dev, &GC570D_SPLITTER_BUS, 0x96, 0x20, 0x02);
        if ret != 0 {
            break 'out;
        }
        ret = i2c_write8(dev, &GC570D_SPLITTER_BUS, 0x96, 0x20, 0x00);
        if ret != 0 {
            break 'out;
        }

        ret = i2c_read8(
            dev,
            &GC570D_SPLITTER_BUS,
            0x70,
            0xc5,
            Some(&mut verify_c5),
            Some(&mut last_irq),
            Some(&mut last_status),
        );
        if ret != 0 {
            break 'out;
        }
        ret = i2c_read8(
            dev,
            &GC570D_SPLITTER_BUS,
            0x96,
            0x20,
            Some(&mut verify_96_20),
            Some(&mut last_irq),
            Some(&mut last_status),
        );
        if ret != 0 {
            break 'out;
        }
        if (verify_c5 & 0x01) == 0 || verify_96_20 != 0x00 {
            ret = -libc::EILSEQ;
            break 'out;
        }

        let aux_ret = i2c_read8(
            dev,
            &GC570D_SPLITTER_BUS,
            0x68,
            0x00,
            Some(&mut aux_value),
            Some(&mut last_irq),
            Some(&mut last_status),
        );
        dev_info(
            dev.dev_name(),
            &format!(
                "VideoSplitter auxiliary enable pulse completed: c5={:02x} 96_20={:02x} aux68_ack={} aux68_00={:02x} aux_error={} irq=0x{:08x} status=0x{:08x}",
                verify_c5, verify_96_20,
                if aux_ret != 0 { "no" } else { "yes" },
                aux_value, aux_ret, last_irq, last_status
            ),
        );
        return 0;
    }

    // out:
    dev_err(
        dev.dev_name(),
        &format!("VideoSplitter auxiliary enable pulse failed: {}", ret),
    );
    ret
}

/* ------------------------------------------------------------------ */
/* Auxiliary (internal channel) port helpers                           */
/* ------------------------------------------------------------------ */

/// C `gc570d_splitter_aux_update8` (slave 0x68 + 2*port).
fn aux_update8(dev: &Gc570dDev, port: u8, reg: u8, mask: u8, value: u8) -> i32 {
    splitter_update8(dev, 0x68 + 2 * port, reg, mask, value)
}

/// C `gc570d_splitter_aux_write8`.
fn aux_write8(dev: &Gc570dDev, port: u8, reg: u8, value: u8) -> i32 {
    i2c_write8(dev, &GC570D_SPLITTER_BUS, 0x68 + 2 * port, reg, value)
}

/// C `gc570d_splitter_aux_analog_setup`.
fn aux_analog_setup(dev: &Gc570dDev, port: u8) -> i32 {
    let mut ret = aux_write8(dev, port, 0x01, 0x06);
    if ret != 0 {
        return ret;
    }
    ret = aux_update8(dev, port, 0x94, 0x01, 0x01);
    if ret != 0 {
        return ret;
    }
    ret = aux_update8(dev, port, 0x94, 0x01, 0x00);
    if ret != 0 {
        return ret;
    }
    ret = aux_write8(dev, port, 0x01, 0x04);
    if ret != 0 {
        return ret;
    }
    aux_write8(dev, port, 0x01, 0x00)
}

/// C `gc570d_splitter_aux_port_setup`.
fn aux_port_setup(dev: &Gc570dDev, port: u8) -> i32 {
    const ZERO_REGISTERS: [u8; 4] = [0x19, 0x1a, 0x1b, 0x1c];
    let mut ret = aux_analog_setup(dev, port);
    if ret != 0 {
        return ret;
    }
    ret = aux_update8(dev, port, 0x01, 0x20, 0x20);
    if ret != 0 {
        return ret;
    }
    ret = aux_update8(dev, port, 0x01, 0x20, 0x00);
    if ret != 0 {
        return ret;
    }
    ret = splitter_update8(dev, 0x58, 0x0c, 1u8 << (port + 4), 1u8 << (port + 4));
    if ret != 0 {
        return ret;
    }
    ret = splitter_update8(dev, 0x58, 0x0c, 1u8 << (port + 4), 0x00);
    if ret != 0 {
        return ret;
    }
    ret = aux_update8(dev, port, 0x18, 0x80, 0x00);
    if ret != 0 {
        return ret;
    }
    for r in ZERO_REGISTERS {
        ret = aux_write8(dev, port, r, 0x00);
        if ret != 0 {
            return ret;
        }
    }
    ret = aux_update8(dev, port, 0x35, 0x10, 0x10);
    if ret != 0 {
        return ret;
    }
    aux_update8(dev, port, 0x35, 0x10, 0x00)
}

/// C `gc570d_splitter_aux_power_down`.
fn aux_power_down(dev: &Gc570dDev, port: u8) -> i32 {
    const OPERATIONS: &[(u8, u8, u8)] = &[
        (0x18, 0xdc, 0x00),
        (0x19, 0x07, 0x00),
        (0x1a, 0xff, 0x00),
        (0x1b, 0xff, 0x00),
        (0x1c, 0xff, 0x00),
        (0x84, 0x60, 0x60),
        (0x84, 0x80, 0x00),
        (0x86, 0x08, 0x00),
        (0x88, 0x03, 0x03),
        (0x01, 0x26, 0x26),
    ];
    let mut last_irq: u32 = 0;
    let mut last_status: u32 = 0;
    let mut ignored: u8 = 0;

    let mut ret = splitter_update8(dev, 0x58, 0x08, 1u8 << port, 0x00);
    if ret != 0 {
        return ret;
    }
    for &(reg, mask, value) in OPERATIONS {
        ret = aux_update8(dev, port, reg, mask, value);
        if ret != 0 {
            return ret;
        }
    }

    if (1..=2).contains(&port) {
        dev.splitter_worker_completed_mask
            .fetch_and(!(1u8 << port), Ordering::SeqCst);
    }
    // Initial software port state is zero, so the official driver skips
    // its state branches.
    ret = splitter_update8(dev, 0x58, 0x0d, 0x03u8 << (port * 2), 0x00);
    if ret != 0 {
        return ret;
    }
    ret = i2c_read8(
        dev,
        &GC570D_SPLITTER_BUS,
        0x6a,
        0x03,
        Some(&mut ignored),
        Some(&mut last_irq),
        Some(&mut last_status),
    );
    if ret != 0 {
        return ret;
    }
    ret = i2c_read8(
        dev,
        &GC570D_SPLITTER_BUS,
        0x6c,
        0x03,
        Some(&mut ignored),
        Some(&mut last_irq),
        Some(&mut last_status),
    );
    if ret != 0 {
        return ret;
    }
    aux_port_setup(dev, port)
}

/// C `gc570d_splitter_aux_table`.
fn aux_table(dev: &Gc570dDev, port: u8) -> i32 {
    const OPERATIONS: &[(u8, u8, u8)] = &[
        (0x08, 0x1c, 0x00),
        (0x02, 0x02, 0x02),
        (0x41, 0x01, 0x00),
        (0xc0, 0x01, 0x01),
        (0x34, 0xc0, 0x80),
        (0x35, 0x03, 0x00),
        (0x3a, 0xfc, 0x90),
        (0x93, 0xff, 0x40),
        (0x94, 0x3e, 0x26),
        (0xc0, 0x10, 0x10),
        (0xc1, 0x04, 0x00),
        (0xc3, 0x0f, 0x01),
        (0x18, 0x03, 0x03),
    ];
    const WRITES: &[(u8, u8)] = &[
        (0x19, 0x07),
        (0x1a, 0x03),
        (0x1b, 0xff),
        (0x1c, 0x03),
        (0x88, 0x54),
        (0x8a, 0x00),
        (0x8b, 0x07),
    ];
    for &(reg, mask, value) in OPERATIONS {
        let ret = aux_update8(dev, port, reg, mask, value);
        if ret != 0 {
            return ret;
        }
    }
    for &(reg, value) in WRITES {
        let ret = aux_write8(dev, port, reg, value);
        if ret != 0 {
            return ret;
        }
    }
    0
}

/// C `gc570d_splitter_aux_ports_init` (gc570d-splitter.c:1535).
pub fn splitter_aux_ports_init(dev: &Gc570dDev) -> i32 {
    let mut verify = [[0u8; 4]; 4];
    let mut verify_main08: u8 = 0;
    let mut verify_main0d: u8 = 0;
    let mut verify_96_15: u8 = 0;
    let mut last_irq: u32 = 0;
    let mut last_status: u32 = 0;
    let mut stage: &str = "validate-aux-visible";
    let mut ret: i32;

    'out: {
        ret = i2c_read8(
            dev,
            &GC570D_SPLITTER_BUS,
            0x68,
            0x00,
            Some(&mut verify[0][0]),
            Some(&mut last_irq),
            Some(&mut last_status),
        );
        if ret != 0 {
            break 'out;
        }

        stage = "power-down-port-0";
        ret = aux_power_down(dev, 0);
        if ret != 0 {
            break 'out;
        }
        stage = "power-down-port-3";
        ret = aux_power_down(dev, 3);
        if ret != 0 {
            break 'out;
        }

        for port in 1..3u8 {
            stage = if port == 1 {
                "prepare-port-1"
            } else {
                "prepare-port-2"
            };
            ret = aux_update8(dev, port, 0xc1, 0x03, 0x03);
            if ret != 0 {
                break 'out;
            }
            ret = aux_update8(dev, port, 0x01, 0x03, 0x01);
            if ret != 0 {
                break 'out;
            }
            ret = aux_update8(dev, port, 0x01, 0x01, 0x00);
            if ret != 0 {
                break 'out;
            }
            ret = aux_table(dev, port);
            if ret != 0 {
                break 'out;
            }
            ret = aux_port_setup(dev, port);
            if ret != 0 {
                break 'out;
            }
            ret = aux_power_down(dev, port);
            if ret != 0 {
                break 'out;
            }
        }

        stage = "enable-96-15";
        ret = splitter_update8(dev, 0x96, 0x15, 0x08, 0x08);
        if ret != 0 {
            break 'out;
        }

        stage = "verify";
        const REGISTERS: [u8; 4] = [0x01, 0x18, 0x19, 0x84];
        for port in 0..4u8 {
            for (i, r) in REGISTERS.iter().enumerate() {
                ret = i2c_read8(
                    dev,
                    &GC570D_SPLITTER_BUS,
                    0x68 + 2 * port,
                    *r,
                    Some(&mut verify[port as usize][i]),
                    Some(&mut last_irq),
                    Some(&mut last_status),
                );
                if ret != 0 {
                    break 'out;
                }
            }
            let v = &verify[port as usize];
            if (v[0] & 0x26) != 0x00
                || (v[1] & 0xdf) != 0x03
                || v[2] != 0x00
                || (v[3] & 0xe0) != 0x60
            {
                dev_err(
                    dev.dev_name(),
                    &format!(
                        "VideoSplitter internal channel {} verify mismatch: 01={:02x} 18={:02x} 19={:02x} 84={:02x}",
                        port, v[0], v[1], v[2], v[3]
                    ),
                );
                ret = -libc::EILSEQ;
                break 'out;
            }
        }
        ret = i2c_read8(
            dev,
            &GC570D_SPLITTER_BUS,
            0x58,
            0x08,
            Some(&mut verify_main08),
            Some(&mut last_irq),
            Some(&mut last_status),
        );
        if ret != 0 {
            break 'out;
        }
        ret = i2c_read8(
            dev,
            &GC570D_SPLITTER_BUS,
            0x58,
            0x0d,
            Some(&mut verify_main0d),
            Some(&mut last_irq),
            Some(&mut last_status),
        );
        if ret != 0 {
            break 'out;
        }
        ret = i2c_read8(
            dev,
            &GC570D_SPLITTER_BUS,
            0x96,
            0x15,
            Some(&mut verify_96_15),
            Some(&mut last_irq),
            Some(&mut last_status),
        );
        if ret != 0 {
            break 'out;
        }
        if (verify_main08 & 0x0f) != 0 || verify_main0d != 0x00 || (verify_96_15 & 0x08) == 0 {
            dev_err(
                dev.dev_name(),
                &format!(
                    "VideoSplitter auxiliary final verify mismatch: main08={:02x} main0d={:02x} 96_15={:02x}",
                    verify_main08, verify_main0d, verify_96_15
                ),
            );
            ret = -libc::EILSEQ;
            break 'out;
        }

        dev_info(
            dev.dev_name(),
            &format!(
                "VideoSplitter auxiliary internal channels initialized: main08={:02x} main0d={:02x} 96_15={:02x} ch0={:02x}/{:02x}/{:02x}/{:02x} ch1={:02x}/{:02x}/{:02x}/{:02x} ch2={:02x}/{:02x}/{:02x}/{:02x} ch3={:02x}/{:02x}/{:02x}/{:02x}",
                verify_main08, verify_main0d, verify_96_15,
                verify[0][0], verify[0][1], verify[0][2], verify[0][3],
                verify[1][0], verify[1][1], verify[1][2], verify[1][3],
                verify[2][0], verify[2][1], verify[2][2], verify[2][3],
                verify[3][0], verify[3][1], verify[3][2], verify[3][3]
            ),
        );
        return 0;
    }

    // out:
    dev_err(
        dev.dev_name(),
        &format!(
            "VideoSplitter auxiliary internal channels initialization failed at {}: {}",
            stage, ret
        ),
    );
    ret
}

/// C `gc570d_splitter_irq_init` (gc570d-splitter.c:1681).
pub fn splitter_irq_init(dev: &Gc570dDev) -> i32 {
    const MAIN_SETUP: &[(u8, u8, u8)] = &[
        (0x08, 0x0f, 0x0f),
        (0x0d, 0xff, 0x00),
        (0x6b, 0x3c, 0x00),
        (0x6c, 0x38, 0x20),
        (0x18, 0x10, 0x10),
        (0x0f, 0x01, 0x01),
        (0x10, 0x49, 0x41),
        (0x1d, 0x80, 0x80),
        (0x20, 0x78, 0x78),
        (0x0f, 0x01, 0x00),
        (0x19, 0x3f, 0x0f),
    ];
    const AUX_SETUP: &[(u8, u8, u8)] =
        &[(0x41, 0x01, 0x00), (0xc1, 0x01, 0x01), (0x88, 0x01, 0x01)];
    const MAIN_FINISH: &[(u8, u8, u8)] = &[
        (0x1a, 0x01, 0x00),
        (0x19, 0x10, 0x00),
        (0x19, 0x10, 0x10),
        (0x1a, 0x01, 0x01),
    ];
    const VERIFY_REGS: [u8; 11] = [
        0x08, 0x0d, 0x6b, 0x6c, 0x18, 0x10, 0x1d, 0x20, 0x19, 0x07, 0x1a,
    ];
    let mut verify = [0u8; 11];
    let mut aux_verify = [[0u8; 3]; 4];
    let mut ignored: u8 = 0;
    let mut last_irq: u32 = 0;
    let mut last_status: u32 = 0;
    let mut stage: &str = "read-initial-status";
    let mut ret: i32;

    'out: {
        // Match the read-only prefix of the official driver's state-2 path.
        ret = i2c_read8(
            dev,
            &GC570D_SPLITTER_BUS,
            0x68,
            0x03,
            Some(&mut ignored),
            Some(&mut last_irq),
            Some(&mut last_status),
        );
        if ret != 0 {
            break 'out;
        }
        const PREGS: [u8; 3] = [0x84, 0x86, 0x88];
        for r in PREGS {
            ret = i2c_read8(
                dev,
                &GC570D_SPLITTER_BUS,
                0x68,
                r,
                Some(&mut ignored),
                Some(&mut last_irq),
                Some(&mut last_status),
            );
            if ret != 0 {
                break 'out;
            }
            ret = i2c_read8(
                dev,
                &GC570D_SPLITTER_BUS,
                0x6e,
                r,
                Some(&mut ignored),
                Some(&mut last_irq),
                Some(&mut last_status),
            );
            if ret != 0 {
                break 'out;
            }
        }

        for &(reg, mask, value) in MAIN_SETUP {
            stage = "main-setup";
            ret = splitter_update8(dev, 0x58, reg, mask, value);
            if ret != 0 {
                break 'out;
            }
        }

        stage = "main-set-2b";
        ret = i2c_write8(dev, &GC570D_SPLITTER_BUS, 0x58, 0x2b, 0xff);
        if ret != 0 {
            break 'out;
        }
        stage = "main-set-2d";
        ret = i2c_write8(dev, &GC570D_SPLITTER_BUS, 0x58, 0x2d, 0x0f);
        if ret != 0 {
            break 'out;
        }
        stage = "main-set-2e";
        ret = i2c_write8(dev, &GC570D_SPLITTER_BUS, 0x58, 0x2e, 0xff);
        if ret != 0 {
            break 'out;
        }
        stage = "main-set-30";
        ret = i2c_write8(dev, &GC570D_SPLITTER_BUS, 0x58, 0x30, 0x0f);
        if ret != 0 {
            break 'out;
        }
        stage = "main-clear-6d";
        ret = splitter_update8(dev, 0x58, 0x6d, 0x30, 0x00);
        if ret != 0 {
            break 'out;
        }

        msleep(10);
        for port in 0..4u8 {
            for &(reg, mask, value) in AUX_SETUP {
                stage = "aux-irq-setup";
                ret = aux_update8(dev, port, reg, mask, value);
                if ret != 0 {
                    break 'out;
                }
            }
        }

        for (i, &(reg, mask, value)) in MAIN_FINISH.iter().enumerate() {
            stage = "main-finish";
            ret = splitter_update8(dev, 0x58, reg, mask, value);
            if ret != 0 {
                break 'out;
            }
            if i == 1 {
                stage = "main-set-1c";
                ret = i2c_write8(dev, &GC570D_SPLITTER_BUS, 0x58, 0x1c, 0x2f);
                if ret != 0 {
                    break 'out;
                }
            } else if i == 2 {
                stage = "main-set-07";
                ret = i2c_write8(dev, &GC570D_SPLITTER_BUS, 0x58, 0x07, 0x1f);
                if ret != 0 {
                    break 'out;
                }
            }
        }

        stage = "verify";
        for (i, r) in VERIFY_REGS.iter().enumerate() {
            ret = i2c_read8(
                dev,
                &GC570D_SPLITTER_BUS,
                0x58,
                *r,
                Some(&mut verify[i]),
                Some(&mut last_irq),
                Some(&mut last_status),
            );
            if ret != 0 {
                break 'out;
            }
        }
        const AREGS: [u8; 3] = [0x41, 0xc1, 0x88];
        for port in 0..4u8 {
            for (i, r) in AREGS.iter().enumerate() {
                ret = i2c_read8(
                    dev,
                    &GC570D_SPLITTER_BUS,
                    0x68 + 2 * port,
                    *r,
                    Some(&mut aux_verify[port as usize][i]),
                    Some(&mut last_irq),
                    Some(&mut last_status),
                );
                if ret != 0 {
                    break 'out;
                }
            }
            let av = &aux_verify[port as usize];
            if (av[0] & 0x01) != 0 || (av[1] & 0x01) == 0 || (av[2] & 0x01) == 0 {
                ret = -libc::EILSEQ;
                break 'out;
            }
        }
        if (verify[0] & 0x0f) != 0x0f
            || verify[1] != 0x00
            || (verify[2] & 0x3c) != 0x00
            || (verify[3] & 0x38) != 0x20
            || (verify[4] & 0x10) == 0
            || (verify[6] & 0x80) == 0
            || (verify[8] & 0x3f) != 0x1f
            || verify[9] != 0x00
            || (verify[10] & 0x01) == 0
        {
            dev_err(
                dev.dev_name(),
                &format!(
                    "VideoSplitter state-2 main verify mismatch: 08={:02x} 0d={:02x} 6b={:02x} 6c={:02x} 18={:02x} 10={:02x} 1d={:02x} 20={:02x} 19={:02x} 07={:02x} 1a={:02x}",
                    verify[0], verify[1], verify[2], verify[3], verify[4],
                    verify[5], verify[6], verify[7], verify[8], verify[9],
                    verify[10]
                ),
            );
            ret = -libc::EILSEQ;
            break 'out;
        }

        dev_info(
            dev.dev_name(),
            &format!(
                "VideoSplitter state-2 interrupt setup completed: main 08={:02x} 0d={:02x} 6b={:02x} 6c={:02x} 18={:02x} 10={:02x} 1d={:02x} 20={:02x} 19={:02x} 07={:02x} 1a={:02x} aux0={:02x}/{:02x}/{:02x} aux1={:02x}/{:02x}/{:02x} aux2={:02x}/{:02x}/{:02x} aux3={:02x}/{:02x}/{:02x}",
                verify[0], verify[1], verify[2], verify[3], verify[4],
                verify[5], verify[6], verify[7], verify[8], verify[9],
                verify[10], aux_verify[0][0], aux_verify[0][1],
                aux_verify[0][2], aux_verify[1][0], aux_verify[1][1],
                aux_verify[1][2], aux_verify[2][0], aux_verify[2][1],
                aux_verify[2][2], aux_verify[3][0], aux_verify[3][1],
                aux_verify[3][2]
            ),
        );
        return 0;
    }

    // out:
    dev_err(
        dev.dev_name(),
        &format!(
            "VideoSplitter state-2 interrupt setup failed at {}: {}",
            stage, ret
        ),
    );
    ret
}

/* ------------------------------------------------------------------ */
/* Channel clock measurement / SCDT setup / low-rate TMDS equalize     */
/* ------------------------------------------------------------------ */

/// C `struct gc570d_splitter_clock_sample` (gc570d-splitter.c:1898).
#[derive(Clone, Copy, Debug, Default)]
pub struct SplitterClockSample {
    pub initial_counter: u32,
    pub counter_sum: u32,
    pub divisor: u32,
    pub divider: u8,
    pub depth_code: u8,
}

/// C `gc570d_splitter_measure_channel_clock` (gc570d-splitter.c:2001).
pub fn measure_channel_clock(
    dev: &Gc570dDev,
    port: u8,
    pclk_out: &mut u32,
    vclk_out: &mut u32,
    sample: Option<&mut SplitterClockSample>,
) -> i32 {
    let mut counter_sum: u32 = 0;
    let mut last_irq: u32 = 0;
    let mut last_status: u32 = 0;
    let mut divider: u8 = 7;
    let slave = 0x68 + 2 * port;

    let rclk = dev.splitter_rclk.load(Ordering::SeqCst);
    if rclk == 0 {
        return -libc::EAGAIN;
    }

    // The official driver selects the counter prescaler from one sample,
    // then averages ten gated measurements before deriving PCLK/VCLK.
    let mut ret = aux_update8(dev, port, 0x07, 0x80, 0x80);
    if ret != 0 {
        return ret;
    }
    crate::runtime::usleep_range(1000, 2000);
    ret = aux_update8(dev, port, 0x07, 0x80, 0x00);
    if ret != 0 {
        return ret;
    }
    let mut reg06: u8 = 0;
    let mut reg07: u8 = 0;
    ret = i2c_read8(
        dev,
        &GC570D_SPLITTER_BUS,
        slave,
        0x06,
        Some(&mut reg06),
        Some(&mut last_irq),
        Some(&mut last_status),
    );
    if ret != 0 {
        return ret;
    }
    ret = i2c_read8(
        dev,
        &GC570D_SPLITTER_BUS,
        slave,
        0x07,
        Some(&mut reg07),
        Some(&mut last_irq),
        Some(&mut last_status),
    );
    if ret != 0 {
        return ret;
    }
    let counter: u32 = ((((reg07 & 0x0f) as u32) << 8) | reg06 as u32) * 2;
    if counter > 0x3ff {
        divider = 0;
    } else if counter > 0x1ff {
        divider = 1;
    } else if counter > 0xff {
        divider = 2;
    } else if counter > 0x7f {
        divider = 3;
    } else if counter > 0x3f {
        divider = 4;
    } else if counter > 0x1f {
        divider = 5;
    } else if counter > 0x0f {
        divider = 6;
    }

    for _ in 0..10 {
        ret = aux_update8(dev, port, 0x07, 0xf0, (divider + 8) << 4);
        if ret != 0 {
            return ret;
        }
        ret = aux_update8(dev, port, 0x07, 0xf0, divider << 4);
        if ret != 0 {
            return ret;
        }
        ret = i2c_read8(
            dev,
            &GC570D_SPLITTER_BUS,
            slave,
            0x06,
            Some(&mut reg06),
            Some(&mut last_irq),
            Some(&mut last_status),
        );
        if ret != 0 {
            return ret;
        }
        ret = i2c_read8(
            dev,
            &GC570D_SPLITTER_BUS,
            slave,
            0x07,
            Some(&mut reg07),
            Some(&mut last_irq),
            Some(&mut last_status),
        );
        if ret != 0 {
            return ret;
        }
        counter_sum = counter_sum.wrapping_add(((((reg07 & 0x0f) as u32) << 8) | reg06 as u32) * 2);
    }

    let mut divisor: u32 = counter_sum / (10u32 << divider);
    if divisor == 0 {
        divisor = 1;
    }
    let mut pclk: u32 = ((((rclk as u64) << 12) / divisor as u64).wrapping_mul(107) / 100) as u32;
    let mut reg98: u8 = 0;
    ret = i2c_read8(
        dev,
        &GC570D_SPLITTER_BUS,
        0x70,
        0x98,
        Some(&mut reg98),
        Some(&mut last_irq),
        Some(&mut last_status),
    );
    if ret != 0 {
        return ret;
    }
    let value = (reg98 >> 4) & 0x03;
    if value == 1 {
        pclk = pclk.wrapping_mul(5) / 4;
    } else if value == 2 {
        pclk = pclk.wrapping_mul(3) / 2;
    }

    *pclk_out = pclk;
    *vclk_out = pclk.wrapping_mul(107) / 100;
    if let Some(s) = sample {
        s.initial_counter = counter;
        s.counter_sum = counter_sum;
        s.divisor = divisor;
        s.divider = divider;
        s.depth_code = value;
    }
    0
}

/// C `gc570d_splitter_aux_power_up_common` (gc570d-splitter.c:2106).
fn aux_power_up_common(dev: &Gc570dDev, port: u8) -> i32 {
    const POWER_UP: &[(u8, u8, u8)] = &[
        (0xc1, 0xf0, 0x80),
        (0x86, 0x08, 0x08),
        (0x84, 0xe0, 0x00),
        (0x88, 0x03, 0x01),
        (0x84, 0x80, 0x80),
        (0x02, 0x01, 0x00),
        (0x19, 0x07, 0x07),
        (0xaf, 0xff, 0x00),
    ];
    let mut ret = splitter_update8(dev, 0x58, 0x08, 1u8 << port, 1u8 << port);
    if ret != 0 {
        return ret;
    }
    for &(reg, mask, value) in POWER_UP {
        ret = aux_update8(dev, port, reg, mask, value);
        if ret != 0 {
            return ret;
        }
    }
    0
}

/// C `gc570d_splitter_scdt_channel_setup` (gc570d-splitter.c:2134).
pub fn scdt_channel_setup(
    dev: &Gc570dDev,
    port: u8,
    pclk_out: &mut u32,
    vclk_out: &mut u32,
) -> i32 {
    if dev.splitter_rclk.load(Ordering::SeqCst) == 0 {
        return -libc::EAGAIN;
    }

    if (1..=2).contains(&port) {
        dev.splitter_worker_completed_mask
            .fetch_and(!(1u8 << port), Ordering::SeqCst);
    }
    if port == 1 {
        dev.video0_receiver_output_valid
            .store(false, Ordering::SeqCst);
        if dev.audio0_prepared.load(Ordering::SeqCst) && dev.audio0_running.load(Ordering::SeqCst) {
            dev.audio0_recovering.store(true, Ordering::SeqCst);
        }
    }

    let mut ret = aux_power_up_common(dev, port);
    if ret != 0 {
        return ret;
    }

    // The official driver sets the receiver-stable state before running
    // the SCDT-ON power-up sequence: clear all six saved transmitter IRQ
    // bytes and issue its two direct aux01=0 writes.
    for reg in 0x10u8..=0x15 {
        ret = aux_write8(dev, port, reg, 0x00);
        if ret != 0 {
            return ret;
        }
    }
    ret = aux_write8(dev, port, 0x01, 0x00);
    if ret != 0 {
        return ret;
    }
    ret = aux_write8(dev, port, 0x01, 0x00);
    if ret != 0 {
        return ret;
    }

    let mut pclk: u32 = 0;
    let mut vclk: u32 = 0;
    ret = measure_channel_clock(dev, port, &mut pclk, &mut vclk, None);
    if ret != 0 {
        return ret;
    }

    ret = aux_update8(dev, port, 0xaf, 0xc0, 0x00);
    if ret != 0 {
        return ret;
    }
    ret = aux_update8(
        dev,
        port,
        0x84,
        0x07,
        if vclk > 100000 { 0x04 } else { 0x03 },
    );
    if ret != 0 {
        return ret;
    }
    ret = aux_update8(
        dev,
        port,
        0x88,
        0x04,
        if vclk > 162000 { 0x04 } else { 0x00 },
    );
    if ret != 0 {
        return ret;
    }
    let (reg87, reg8b): (u8, u8) = if port == 2 {
        if vclk < 150001 {
            (0x05, 0x03)
        } else {
            (0x0d, 0x09)
        }
    } else if vclk < 150001 {
        (0x03, 0x03)
    } else if vclk < 310001 {
        (0x09, 0x09)
    } else if vclk < 375001 {
        (0x0d, 0x0b)
    } else {
        (0x0e, 0x0d)
    };
    let reg89: u8 = if vclk < 150001 {
        0x80
    } else if vclk < 310001 {
        0x21
    } else {
        0x25
    };
    ret = aux_update8(dev, port, 0x87, 0x1f, reg87);
    if ret != 0 {
        return ret;
    }
    ret = aux_update8(dev, port, 0x89, 0xbf, reg89);
    if ret != 0 {
        return ret;
    }
    ret = aux_update8(dev, port, 0x8a, 0x0f, 0x00);
    if ret != 0 {
        return ret;
    }
    ret = aux_update8(dev, port, 0x8b, 0x0f, reg8b);
    if ret != 0 {
        return ret;
    }

    msleep(100);
    ret = aux_analog_setup(dev, port);
    if ret != 0 {
        return ret;
    }
    ret = aux_update8(dev, port, 0x18, 0x80, 0x80);
    if ret != 0 {
        return ret;
    }

    *pclk_out = pclk;
    *vclk_out = vclk;
    0
}

/// C `gc570d_splitter_tmds_low_rate_equalize` (gc570d-splitter.c:2248).
///
/// Synchronous form of the low-rate TMDS branch of the official driver
/// state machine: bounded 50-poll IRQ wait, lane coefficient sampling
/// with fallback, up to 3 attempts (C `for(;;)` with attempt >= 3 exit).
pub fn tmds_low_rate_equalize(dev: &Gc570dDev) -> i32 {
    let mut detail13: u8 = 0;
    let mut detail14: u8 = 0;
    let mut irq07: u8 = 0;
    let mut lane_raw = [0u8; 3];
    let mut lane_ok = [false; 3];
    let mut lane_coeff = [0x9fu8; 3];
    let mut lane_status = [0u8; 3];
    let mut fallback: u8 = 0;
    let mut last_irq: u32 = 0;
    let mut last_status: u32 = 0;
    let mut stage: &str = "read-receiver-state";
    let mut ret: i32;

    macro_rules! wr70 {
        ($l:lifetime, $reg:expr, $val:expr) => {
            ret = i2c_write8(dev, &GC570D_SPLITTER_BUS, 0x70, $reg, $val);
            if ret != 0 {
                break $l;
            }
        };
    }
    macro_rules! upd70 {
        ($l:lifetime, $reg:expr, $mask:expr, $val:expr) => {
            ret = splitter_update8(dev, 0x70, $reg, $mask, $val);
            if ret != 0 {
                break $l;
            }
        };
    }
    macro_rules! rd70 {
        ($l:lifetime, $reg:expr, $val:expr) => {
            ret = i2c_read8(
                dev,
                &GC570D_SPLITTER_BUS,
                0x70,
                $reg,
                Some($val),
                Some(&mut last_irq),
                Some(&mut last_status),
            );
            if ret != 0 {
                break $l;
            }
        };
    }

    'outer: {
        ret = i2c_read8(
            dev,
            &GC570D_SPLITTER_BUS,
            0x70,
            0x14,
            Some(&mut detail14),
            Some(&mut last_irq),
            Some(&mut last_status),
        );
        if ret != 0 {
            break 'outer;
        }
        ret = i2c_read8(
            dev,
            &GC570D_SPLITTER_BUS,
            0x70,
            0x13,
            Some(&mut detail13),
            Some(&mut last_irq),
            Some(&mut last_status),
        );
        if ret != 0 {
            break 'outer;
        }
        if (detail13 & 0x10) == 0 {
            return 0;
        }
        if (detail14 & 0x40) != 0 {
            return -libc::EOPNOTSUPP;
        }

        loop {
            let attempt = dev.splitter_eq_retry.fetch_add(1, Ordering::SeqCst) + 1;
            dev.splitter_eq_state.store(0, Ordering::SeqCst);

            // Start low-rate TMDS equalization as the official driver does.
            stage = "clear-eq-irqs";
            wr70!('outer, 0x07, 0xff);
            wr70!('outer, 0x23, 0xb0);
            wr70!('outer, 0x23, 0xa0);

            stage = "program-low-rate-tmds-eq";
            upd70!('outer, 0x0f, 0x03, 0x03);
            wr70!('outer, 0x2c, 0x00);
            wr70!('outer, 0x2d, 0x00);
            wr70!('outer, 0x20, 0x36);
            wr70!('outer, 0x21, 0x0e);
            wr70!('outer, 0x26, 0x00);
            for lane in 0..3u8 {
                wr70!('outer, 0x27 + lane, 0x1f);
            }
            upd70!('outer, 0x22, 0x38, 0x38);
            upd70!('outer, 0x22, 0x04, 0x04);
            msleep(1);
            upd70!('outer, 0x22, 0x04, 0x00);
            upd70!('outer, 0x0f, 0x03, 0x00);

            // The official driver's 20-ms pump changes state on EQ done
            // or EQ fail.
            stage = "wait-low-rate-tmds-eq-irq";
            irq07 = 0;
            for _poll in 0..50 {
                msleep(20);
                rd70!('outer, 0x07, &mut irq07);
                if (irq07 & 0xc0) != 0 {
                    break;
                }
            }
            if (irq07 & 0xc0) == 0 {
                ret = -libc::ETIMEDOUT;
                break 'outer;
            }
            wr70!('outer, 0x07, irq07);
            dev.splitter_eq_state.store(3, Ordering::SeqCst);

            // Sample all lanes and choose the fallback as the official
            // driver does.
            stage = "read-low-rate-tmds-eq-result";
            upd70!('outer, 0x0f, 0x03, 0x03);
            for (lane, raw) in lane_raw.iter_mut().enumerate() {
                rd70!('outer, 0xd5 + lane as u8, raw);
                *raw &= 0x7f;
            }
            for lane in 0..3usize {
                rd70!('outer, 0xd0, &mut lane_status[lane]);
                lane_ok[lane] = ((lane_status[lane] >> (lane * 2)) & 0x03) == 0x03;
            }
            let success = lane_ok[0] || lane_ok[1] || lane_ok[2];
            if success {
                for lane in 0..3usize {
                    if lane_ok[lane] {
                        fallback = lane_raw[lane];
                        break;
                    }
                }
                for lane in 0..3usize {
                    lane_coeff[lane] = (if lane_ok[lane] {
                        lane_raw[lane]
                    } else {
                        fallback
                    })
                    .wrapping_sub(0x80);
                }
            } else {
                lane_coeff = [0x9f; 3];
            }

            // Low-rate TMDS state-3 finalizer from the official driver.
            stage = "apply-low-rate-tmds-eq-result";
            upd70!('outer, 0x22, 0x38, 0x00);
            for lane in 0..3u8 {
                wr70!('outer, 0x27 + lane, lane_coeff[lane as usize]);
            }
            wr70!('outer, 0xe9, 0x80);
            msleep(10);
            upd70!('outer, 0x0f, 0x03, 0x00);

            if success || attempt >= 3 {
                dev.splitter_eq_state.store(4, Ordering::SeqCst);
                dev.splitter_eq_retry.store(0, Ordering::SeqCst);
            } else {
                dev.splitter_eq_state.store(2, Ordering::SeqCst);
            }
            upd70!('outer, 0x53, 0x20, 0x20);
            upd70!('outer, 0x05, 0x20, 0x20);

            dev_info(
                dev.dev_name(),
                &format!(
                    "VideoSplitter low-rate TMDS EQ attempt {} completed: irq07={:02x} status={:02x}/{:02x}/{:02x} raw={:02x}/{:02x}/{:02x} coefficients={:02x}/{:02x}/{:02x} success={} state={}",
                    attempt, irq07, lane_status[0], lane_status[1],
                    lane_status[2], lane_raw[0], lane_raw[1], lane_raw[2],
                    lane_coeff[0], lane_coeff[1], lane_coeff[2],
                    if success { "yes" } else { "no" },
                    dev.splitter_eq_state.load(Ordering::SeqCst)
                ),
            );

            if dev.splitter_eq_state.load(Ordering::SeqCst) == 4 {
                return 0;
            }
            msleep(20);
        }
    }

    // out:
    let cleanup_ret = splitter_update8(dev, 0x70, 0x0f, 0x03, 0x00);
    if ret == 0 {
        ret = cleanup_ret;
    }
    dev_err(
        dev.dev_name(),
        &format!(
            "VideoSplitter low-rate TMDS EQ failed at {}: {} state={} retry={} receiver={:02x}/{:02x} irq07={:02x}",
            stage,
            ret,
            dev.splitter_eq_state.load(Ordering::SeqCst),
            dev.splitter_eq_retry.load(Ordering::SeqCst),
            detail13,
            detail14,
            irq07
        ),
    );
    ret
}

/* ------------------------------------------------------------------ */
/* Splitter EDID/CTA chain (gc570d-splitter.c:2985-4331)               */
/* ------------------------------------------------------------------ */

use crate::i2c::i2c_read_buf;
use crate::runtime::{ktime_get_ns, usleep_range};

/// C `read_poll_timeout(gc570d_i2c_read8, ret, !ret && (*status & mask),
/// 1000, 200000, false, ...)` on the splitter bus: poll `slave`/`reg`
/// until `*status & mask != 0`. Returns 0 on success, the i2c error if a
/// read fails, or `-ETIMEDOUT` after 200 ms.
fn poll_splitter_status(
    dev: &Gc570dDev,
    slave: u8,
    reg: u8,
    mask: u8,
    status: &mut u8,
    last_irq: &mut u32,
    last_status: &mut u32,
) -> i32 {
    let start_ns = ktime_get_ns();
    let timeout_ns = 200_000u64 * 1000;
    loop {
        let ret = i2c_read8(
            dev,
            &GC570D_SPLITTER_BUS,
            slave,
            reg,
            Some(status),
            Some(last_irq),
            Some(last_status),
        );
        if ret != 0 {
            return ret;
        }
        if (*status & mask) != 0 {
            return 0;
        }
        if ktime_get_ns().saturating_sub(start_ns) >= timeout_ns {
            let ret = i2c_read8(
                dev,
                &GC570D_SPLITTER_BUS,
                slave,
                reg,
                Some(status),
                Some(last_irq),
                Some(last_status),
            );
            if ret != 0 {
                return ret;
            }
            return if (*status & mask) != 0 {
                0
            } else {
                -libc::ETIMEDOUT
            };
        }
        usleep_range(1000, 2000);
    }
}

/// C `gc570d_splitter_ddc_recover` (gc570d-splitter.c:3130).
fn ddc_recover(dev: &Gc570dDev, port: u8) -> i32 {
    let mut status: u8 = 0;
    let mut last_irq: u32 = 0;
    let mut last_status: u32 = 0;

    let mut ret = aux_update8(dev, port, 0x35, 0x10, 0x10);
    if ret != 0 {
        return ret;
    }
    ret = aux_update8(dev, port, 0x35, 0x10, 0x00);
    if ret != 0 {
        return ret;
    }
    ret = aux_update8(dev, port, 0x28, 0x01, 0x01);
    if ret != 0 {
        return ret;
    }
    ret = aux_update8(dev, port, 0x28, 0x01, 0x00);
    if ret != 0 {
        return ret;
    }

    // The official driver issues this abort/reset command twice and waits
    // for either completion or a classified DDC error after each pass.
    for _pass in 0..2 {
        ret = aux_write8(dev, port, 0x2e, 0x0f);
        if ret != 0 && ret != -libc::EIO {
            return ret;
        }
        ret = poll_splitter_status(
            dev,
            0x68 + 2 * port,
            0x2f,
            0xb8,
            &mut status,
            &mut last_irq,
            &mut last_status,
        );
        if ret != 0 {
            return ret;
        }
    }
    0
}

/// C `gc570d_splitter_read_edid_chunk` (gc570d-splitter.c:3169).
///
/// Reads one 32-byte chunk of `block` at `offset` into `values` through
/// the aux port's DDC engine. `stage` receives the failure point, like
/// the C `const char **stage` out-parameter.
#[allow(clippy::too_many_arguments)]
fn read_edid_chunk(
    dev: &Gc570dDev,
    port: u8,
    block: u8,
    offset: u8,
    values: &mut [u8],
    ddc_status: &mut u8,
    last_irq: &mut u32,
    last_status: &mut u32,
    stage: &mut &str,
) -> i32 {
    let slave = 0x68 + 2 * port;
    let mut ret: i32;

    *stage = "enable-ddc";
    ret = aux_update8(dev, port, 0x28, 0x01, 0x01);
    if ret != 0 {
        return ret;
    }

    'cleanup: {
        ret = aux_update8(dev, port, 0x19, 0x04, 0x04);
        if ret != 0 {
            break 'cleanup;
        }
        ret = aux_update8(dev, port, 0x1d, 0x08, 0x08);
        if ret != 0 {
            break 'cleanup;
        }

        // The official driver configures one 32-byte EDID read from DDC
        // address 0x50 (0xa0 in the transmitter's 8-bit convention).
        *stage = "program-ddc";
        ret = aux_write8(dev, port, 0x2e, 0x09);
        if ret != 0 {
            break 'cleanup;
        }
        ret = aux_write8(dev, port, 0x29, 0xa0);
        if ret != 0 {
            break 'cleanup;
        }
        ret = aux_write8(
            dev,
            port,
            0x2a,
            (((block as u16) << 7) + offset as u16) as u8,
        );
        if ret != 0 {
            break 'cleanup;
        }
        ret = aux_write8(dev, port, 0x2b, 32);
        if ret != 0 {
            break 'cleanup;
        }
        ret = aux_write8(dev, port, 0x2c, 0x00);
        if ret != 0 {
            break 'cleanup;
        }
        ret = aux_write8(dev, port, 0x2d, block >> 1);
        if ret != 0 {
            break 'cleanup;
        }

        *stage = "start-ddc";
        let trigger_ret = aux_write8(dev, port, 0x2e, 0x03);
        if trigger_ret != 0 && trigger_ret != -libc::EIO {
            ret = trigger_ret;
            break 'cleanup;
        }
        // The trigger write can report outer-I2C EIO after the inner DDC
        // engine has already accepted it. The official driver ignores
        // that write result and judges the operation from reg 0x2f after
        // a 15-ms settling interval.
        msleep(15);
        ret = poll_splitter_status(dev, slave, 0x2f, 0xb8, ddc_status, last_irq, last_status);
        if ret != 0 {
            break 'cleanup;
        }
        if (*ddc_status & 0x80) == 0 {
            ret = -libc::EIO;
            break 'cleanup;
        }

        *stage = "read-ddc-fifo";
        ret = i2c_read_buf(
            dev,
            &GC570D_SPLITTER_BUS,
            slave,
            0x30,
            values,
            Some(last_irq),
            Some(last_status),
        );
    }

    // out_cleanup:
    let cleanup_ret = aux_update8(dev, port, 0x28, 0x01, 0x00);
    if ret == 0 && cleanup_ret != 0 {
        *stage = "disable-ddc";
        ret = cleanup_ret;
    }
    ret
}

/// C `gc570d_splitter_read_downstream_edid` (gc570d-splitter.c:3251).
///
/// Reads one complete 128-byte EDID block from the downstream sink on
/// `port` (1 or 2), retrying the whole block up to three times with a
/// DDC recover between attempts.
pub fn read_downstream_edid(dev: &Gc570dDev, port: u8, block: u8, edid: &mut [u8]) -> i32 {
    assert!(edid.len() >= 128);
    let slave = 0x68 + 2 * port;
    let mut ddc_status: u8 = 0;
    let mut presence: u8 = 0;
    let mut attempt: u8 = 0;
    let mut offset: u8 = 0;
    let mut last_irq: u32 = 0;
    let mut last_status: u32 = 0;
    let mut stage: &str = "validate-port";
    let mut ret: i32;

    if !(1..=2).contains(&port) {
        return -libc::EINVAL;
    }

    ret = i2c_read8(
        dev,
        &GC570D_SPLITTER_BUS,
        slave,
        0x03,
        Some(&mut presence),
        Some(&mut last_irq),
        Some(&mut last_status),
    );
    if ret != 0 {
        dev_err(
            dev.dev_name(),
            &format!(
                "VideoSplitter downstream EDID read failed at {}: {} port={} block={} attempt={} offset={} presence={:02x} ddc_status={:02x} irq=0x{:08x} status=0x{:08x}",
                stage, ret, port, block, attempt + 1, offset, presence, ddc_status, last_irq, last_status
            ),
        );
        return ret;
    }
    if (presence & 0x01) == 0 {
        ret = -libc::ENOLINK;
        dev_err(
            dev.dev_name(),
            &format!(
                "VideoSplitter downstream EDID read failed at {}: {} port={} block={} attempt={} offset={} presence={:02x} ddc_status={:02x} irq=0x{:08x} status=0x{:08x}",
                stage, ret, port, block, attempt + 1, offset, presence, ddc_status, last_irq, last_status
            ),
        );
        return ret;
    }

    // The official driver retries the whole 128-byte block three times.
    'attempts: for a in 0..3u8 {
        attempt = a;
        offset = 0;
        while offset < 128 {
            ret = read_edid_chunk(
                dev,
                port,
                block,
                offset,
                &mut edid[offset as usize..offset as usize + 32],
                &mut ddc_status,
                &mut last_irq,
                &mut last_status,
                &mut stage,
            );
            if ret != 0 {
                break;
            }
            offset += 32;
        }
        if ret == 0 {
            return 0;
        }

        stage = "recover-ddc";
        ret = ddc_recover(dev, port);
        if ret != 0 {
            break 'attempts;
        }
        if attempt == 2 {
            stage = "ddc-retries-exhausted";
            ret = -libc::EIO;
            break 'attempts;
        }
    }

    dev_err(
        dev.dev_name(),
        &format!(
            "VideoSplitter downstream EDID read failed at {}: {} port={} block={} attempt={} offset={} presence={:02x} ddc_status={:02x} irq=0x{:08x} status=0x{:08x}",
            stage, ret, port, block, attempt + 1, offset, presence, ddc_status, last_irq, last_status
        ),
    );
    ret
}

/// C `gc570d_splitter_edid_read` (gc570d-splitter.c:3358): debugfs
/// diagnostic that reads and validates the full downstream EDID.
pub fn edid_read(dev: &Gc570dDev) -> i32 {
    let mut presence = [0u8; 3];
    let mut presence_mask: u8 = 0;
    let mut last_irq: u32 = 0;
    let mut last_status: u32 = 0;
    let mut ret: i32;

    // The official driver builds the downstream-presence mask before
    // Copy_Mode and selects its highest set port when the GC570D feature
    // bit is active.
    for port in 1..=2u8 {
        ret = i2c_read8(
            dev,
            &GC570D_SPLITTER_BUS,
            0x68 + 2 * port,
            0x03,
            Some(&mut presence[port as usize]),
            Some(&mut last_irq),
            Some(&mut last_status),
        );
        if ret != 0 {
            return ret;
        }
        if (presence[port as usize] & 0x01) != 0 {
            presence_mask |= 1 << port;
        }
    }
    if presence_mask == 0 {
        dev_err(
            dev.dev_name(),
            &format!(
                "VideoSplitter downstream EDID read found no present port: aux03={:02x}/{:02x} irq=0x{:08x} status=0x{:08x}",
                presence[1], presence[2], last_irq, last_status
            ),
        );
        return -libc::ENOLINK;
    }
    let port = if (presence_mask & (1 << 2)) != 0 {
        2u8
    } else {
        1u8
    };

    let mut edid = [[0u8; 128]; 4];
    ret = read_downstream_edid(dev, port, 0, &mut edid[0]);
    if ret != 0 {
        return ret;
    }
    let mut checksum: u8 = 0;
    for b in edid[0].iter() {
        checksum = checksum.wrapping_add(*b);
    }
    if edid[0][..8] != EDID_HEADER || checksum != 0 {
        dev_err(
            dev.dev_name(),
            &format!(
                "VideoSplitter downstream EDID invalid: header={:02x?} checksum={:02x} extensions={}",
                &edid[0][..8],
                checksum,
                edid[0][0x7e]
            ),
        );
        return -libc::EILSEQ;
    }

    // Bound this diagnostic to the same four 128-byte blocks so a
    // malformed sink cannot grow the transaction indefinitely. The count
    // is widened before adding so 0xff cannot wrap to zero.
    let mut blocks = edid[0][0x7e] as u32 + 1;
    if blocks > 4 {
        blocks = 4;
    }
    let block_count = blocks as u8;
    for block in 1..block_count {
        ret = read_downstream_edid(dev, port, block, &mut edid[block as usize]);
        if ret != 0 {
            return ret;
        }
    }

    let mut flat = Vec::with_capacity(block_count as usize * 128);
    for blk in edid.iter().take(block_count as usize) {
        flat.extend_from_slice(blk);
    }
    ret = edid_validate(Some(&flat));
    if ret < 0 {
        dev_err(
            dev.dev_name(),
            &format!(
                "VideoSplitter downstream EDID invalid: port={} blocks={} err={}",
                port, block_count, ret
            ),
        );
        return ret;
    }

    dev_info(
        dev.dev_name(),
        &format!(
            "VideoSplitter downstream EDID read: port={} presence_mask={:02x} aux03={:02x}/{:02x} manufacturer={:02x}{:02x} product={:02x}{:02x} version={}.{} extensions={} blocks={} checksum={:02x}",
            port,
            presence_mask,
            presence[1],
            presence[2],
            edid[0][8],
            edid[0][9],
            edid[0][10],
            edid[0][11],
            edid[0][18],
            edid[0][19],
            edid[0][0x7e],
            block_count,
            edid[0][0x7f]
        ),
    );
    0
}

/// C `gc570d_splitter_hpd_high` (gc570d-splitter.c:2985): debugfs
/// diagnostic that raises the output HPD and verifies the register path.
pub fn hpd_high(dev: &Gc570dDev) -> i32 {
    let mut source13: u8 = 0;
    let mut aux1_03: u8 = 0;
    let mut aux2_03: u8 = 0;
    let mut initial_ab: u8 = 0;
    let mut final_ab: u8 = 0;
    let mut final26: u8 = 0;
    let mut final55: u8 = 0;
    let mut final_bank: u8 = 0;
    let mut last_irq: u32 = 0;
    let mut last_status: u32 = 0;
    let mut stage: &str = "validate-source";
    let mut ret: i32;

    'out: {
        ret = i2c_read8(
            dev,
            &GC570D_SPLITTER_BUS,
            0x70,
            0x13,
            Some(&mut source13),
            Some(&mut last_irq),
            Some(&mut last_status),
        );
        if ret != 0 {
            break 'out;
        }
        if (source13 & 0x01) == 0 {
            ret = -libc::ENOLINK;
            break 'out;
        }

        stage = "validate-downstream";
        ret = i2c_read8(
            dev,
            &GC570D_SPLITTER_BUS,
            0x6a,
            0x03,
            Some(&mut aux1_03),
            Some(&mut last_irq),
            Some(&mut last_status),
        );
        if ret != 0 {
            break 'out;
        }
        ret = i2c_read8(
            dev,
            &GC570D_SPLITTER_BUS,
            0x6c,
            0x03,
            Some(&mut aux2_03),
            Some(&mut last_irq),
            Some(&mut last_status),
        );
        if ret != 0 {
            break 'out;
        }
        if (aux1_03 & 0x01) == 0 && (aux2_03 & 0x01) == 0 {
            ret = -libc::ENOLINK;
            break 'out;
        }

        // Exact HDMI branch of the official driver.
        stage = "select-bank-3";
        ret = splitter_update8(dev, 0x70, 0x0f, 0x03, 0x03);
        if ret != 0 {
            break 'out;
        }
        ret = i2c_read8(
            dev,
            &GC570D_SPLITTER_BUS,
            0x70,
            0xab,
            Some(&mut initial_ab),
            Some(&mut last_irq),
            Some(&mut last_status),
        );
        if ret != 0 {
            break 'out;
        }
        if initial_ab != 0xca {
            stage = "raise-hpd";
            ret = i2c_write8(dev, &GC570D_SPLITTER_BUS, 0x70, 0xab, 0xca);
            if ret != 0 {
                break 'out;
            }
        }
        stage = "select-bank-0";
        ret = splitter_update8(dev, 0x70, 0x0f, 0x03, 0x00);
        if ret != 0 {
            break 'out;
        }
        stage = "enable-hdmi-hpd-path";
        ret = i2c_write8(dev, &GC570D_SPLITTER_BUS, 0x70, 0x26, 0x00);
        if ret != 0 {
            break 'out;
        }
        ret = i2c_write8(dev, &GC570D_SPLITTER_BUS, 0x70, 0x55, 0xff);
        if ret != 0 {
            break 'out;
        }

        msleep(100);
        stage = "verify";
        ret = splitter_update8(dev, 0x70, 0x0f, 0x03, 0x03);
        if ret != 0 {
            break 'out;
        }
        ret = i2c_read8(
            dev,
            &GC570D_SPLITTER_BUS,
            0x70,
            0xab,
            Some(&mut final_ab),
            Some(&mut last_irq),
            Some(&mut last_status),
        );
        if ret != 0 {
            break 'out;
        }
        ret = splitter_update8(dev, 0x70, 0x0f, 0x03, 0x00);
        if ret != 0 {
            break 'out;
        }
        ret = i2c_read8(
            dev,
            &GC570D_SPLITTER_BUS,
            0x70,
            0x26,
            Some(&mut final26),
            Some(&mut last_irq),
            Some(&mut last_status),
        );
        if ret != 0 {
            break 'out;
        }
        ret = i2c_read8(
            dev,
            &GC570D_SPLITTER_BUS,
            0x70,
            0x55,
            Some(&mut final55),
            Some(&mut last_irq),
            Some(&mut last_status),
        );
        if ret != 0 {
            break 'out;
        }
        ret = i2c_read8(
            dev,
            &GC570D_SPLITTER_BUS,
            0x70,
            0x0f,
            Some(&mut final_bank),
            Some(&mut last_irq),
            Some(&mut last_status),
        );
        if ret != 0 {
            break 'out;
        }
        if final_ab != 0xca || final26 != 0x00 || final55 != 0xff || (final_bank & 0x03) != 0 {
            ret = -libc::EILSEQ;
            break 'out;
        }

        dev_info(
            dev.dev_name(),
            &format!(
                "VideoSplitter HPD high completed: source13={:02x} downstream03={:02x}/{:02x} bank3_ab={:02x}->{:02x} bank0_26={:02x} 55={:02x}",
                source13, aux1_03, aux2_03, initial_ab, final_ab, final26, final55
            ),
        );
        return 0;
    }

    // out:
    let cleanup_ret = splitter_update8(dev, 0x70, 0x0f, 0x03, 0x00);
    if ret == 0 {
        ret = cleanup_ret;
    }
    dev_err(
        dev.dev_name(),
        &format!(
            "VideoSplitter HPD high failed at {}: {} source13={:02x} downstream03={:02x}/{:02x} bank3_ab={:02x}->{:02x} bank0_26={:02x} 55={:02x}",
            stage, ret, source13, aux1_03, aux2_03, initial_ab, final_ab, final26, final55
        ),
    );
    ret
}

/// C `gc570d_splitter_windows_hpd` (gc570d-splitter.c:3566): drive the
/// output HPD low/high through the bank-3 AB register and the bank-0
/// 0x26/0x55 path registers.
pub fn windows_hpd(dev: &Gc570dDev, high: bool, stage: &mut &str) -> i32 {
    let mut ab: u8 = 0;
    let mut source13: u8 = 0;
    let mut last_irq: u32 = 0;
    let mut last_status: u32 = 0;
    let mut ret: i32;

    if high {
        *stage = "hpd-high-source";
        ret = i2c_read8(
            dev,
            &GC570D_SPLITTER_BUS,
            0x70,
            0x13,
            Some(&mut source13),
            Some(&mut last_irq),
            Some(&mut last_status),
        );
        if ret != 0 {
            return ret;
        }
    }

    *stage = if high {
        "hpd-high-bank-3"
    } else {
        "hpd-low-bank-3"
    };
    ret = splitter_update8(dev, 0x70, 0x0f, 0x03, 0x03);
    if ret != 0 {
        return ret;
    }
    ret = i2c_read8(
        dev,
        &GC570D_SPLITTER_BUS,
        0x70,
        0xab,
        Some(&mut ab),
        Some(&mut last_irq),
        Some(&mut last_status),
    );
    if ret != 0 {
        return ret;
    }
    if high {
        if ab != 0xca {
            ret = i2c_write8(dev, &GC570D_SPLITTER_BUS, 0x70, 0xab, 0xca);
            if ret != 0 {
                return ret;
            }
        }
    } else if ab == 0xca {
        ret = i2c_write8(dev, &GC570D_SPLITTER_BUS, 0x70, 0xab, 0x4a);
        if ret != 0 {
            return ret;
        }
        ret = i2c_write8(dev, &GC570D_SPLITTER_BUS, 0x70, 0xab, 0x00);
        if ret != 0 {
            return ret;
        }
        ret = i2c_write8(dev, &GC570D_SPLITTER_BUS, 0x70, 0xac, 0x00);
        if ret != 0 {
            return ret;
        }
    }

    *stage = if high {
        "hpd-high-bank-0"
    } else {
        "hpd-low-bank-0"
    };
    ret = splitter_update8(dev, 0x70, 0x0f, 0x03, 0x00);
    if ret != 0 {
        return ret;
    }
    ret = i2c_write8(
        dev,
        &GC570D_SPLITTER_BUS,
        0x70,
        0x26,
        if high { 0x00 } else { 0xff },
    );
    if ret != 0 {
        return ret;
    }
    i2c_write8(
        dev,
        &GC570D_SPLITTER_BUS,
        0x70,
        0x55,
        if high { 0xff } else { 0x00 },
    )
}

/// C `gc570d_splitter_windows_receiver_hdcp_off` (gc570d-splitter.c:3632).
pub fn windows_receiver_hdcp_off(dev: &Gc570dDev) -> i32 {
    let mut main0a: u8 = 0;
    let mut main0c: u8 = 0;
    let mut detail23: u8 = 0;
    let mut bank: u8 = 0;
    let mut last_irq: u32 = 0;
    let mut last_status: u32 = 0;
    let mut stage: &str = "validate-bank-0";
    let mut ret: i32;

    'out: {
        ret = i2c_read8(
            dev,
            &GC570D_SPLITTER_BUS,
            0x70,
            0x0f,
            Some(&mut bank),
            Some(&mut last_irq),
            Some(&mut last_status),
        );
        if ret != 0 {
            break 'out;
        }
        if (bank & 0x03) != 0 {
            ret = -libc::EAGAIN;
            break 'out;
        }

        stage = "disable-receiver-hdcp";
        ret = splitter_update8(dev, 0x58, 0x0a, 0x04, 0x04);
        if ret != 0 {
            break 'out;
        }
        ret = splitter_update8(dev, 0x70, 0x23, 0x42, 0x42);
        if ret != 0 {
            break 'out;
        }
        ret = splitter_update8(dev, 0x58, 0x0c, 0x04, 0x04);
        if ret != 0 {
            break 'out;
        }

        stage = "receiver-hdcp-hpd-low";
        ret = windows_hpd(dev, false, &mut stage);
        if ret != 0 {
            break 'out;
        }
        msleep(100);
        stage = "receiver-hdcp-hpd-high";
        ret = windows_hpd(dev, true, &mut stage);
        if ret != 0 {
            break 'out;
        }

        stage = "verify-receiver-hdcp-off";
        ret = i2c_read8(
            dev,
            &GC570D_SPLITTER_BUS,
            0x58,
            0x0a,
            Some(&mut main0a),
            Some(&mut last_irq),
            Some(&mut last_status),
        );
        if ret != 0 {
            break 'out;
        }
        ret = i2c_read8(
            dev,
            &GC570D_SPLITTER_BUS,
            0x58,
            0x0c,
            Some(&mut main0c),
            Some(&mut last_irq),
            Some(&mut last_status),
        );
        if ret != 0 {
            break 'out;
        }
        ret = i2c_read8(
            dev,
            &GC570D_SPLITTER_BUS,
            0x70,
            0x23,
            Some(&mut detail23),
            Some(&mut last_irq),
            Some(&mut last_status),
        );
        if ret != 0 {
            break 'out;
        }
        if (main0a & 0x04) != 0x04 || (main0c & 0x04) != 0x04 || (detail23 & 0x42) != 0x42 {
            ret = -libc::EIO;
            break 'out;
        }

        dev_info(
            dev.dev_name(),
            &format!(
                "VideoSplitter official-driver receiver HDCP-off state completed: main0a={:02x} main0c={:02x} detail23={:02x} hpd_pulse=low/100ms/high",
                main0a, main0c, detail23
            ),
        );
        dev.splitter_receiver_hdcp_off.store(true, Ordering::SeqCst);
        return 0;
    }

    dev_err(
        dev.dev_name(),
        &format!(
            "VideoSplitter official-driver receiver HDCP-off state failed at {}: {} bank={:02x} main0a={:02x} main0c={:02x} detail23={:02x} irq=0x{:08x} status=0x{:08x}",
            stage, ret, bank, main0a, main0c, detail23, last_irq, last_status
        ),
    );
    ret
}

/// C `gc570d_splitter_windows_receiver_hdcp_off_maintain`
/// (gc570d-splitter.c:3706): reapply the RXHDCP_OFF bits on every
/// state-4 pass without repeating the HPD pulse.
pub fn windows_receiver_hdcp_off_maintain(dev: &Gc570dDev) -> i32 {
    if !dev.splitter_receiver_hdcp_off.load(Ordering::SeqCst) {
        return -libc::EAGAIN;
    }

    let mut ret = splitter_update8(dev, 0x58, 0x0a, 0x04, 0x04);
    if ret != 0 {
        return ret;
    }
    ret = splitter_update8(dev, 0x70, 0x23, 0x42, 0x42);
    if ret != 0 {
        return ret;
    }
    splitter_update8(dev, 0x58, 0x0c, 0x04, 0x04)
}

/// C `gc570d_splitter_windows_filter_cta` (gc570d-splitter.c:3755):
/// clear the HDMI VSDB 3D-present bit and the HDMI Forum VSDB
/// deep-color-420 bit before Copy_Mode publishes block 1.
pub fn windows_filter_cta(cta: &mut [u8; 128]) {
    for i in 0..122usize {
        if cta[i] == 0x03 && cta[i + 1] == 0x0c && cta[i + 2] == 0x00 {
            cta[i + 5] &= !0x40;
        }
    }
    for i in 0..121usize {
        if cta[i] == 0xd8 && cta[i + 1] == 0x5d && cta[i + 2] == 0xc4 {
            cta[i + 6] &= !0x04;
        }
    }
}

/// C `gc570d_splitter_cta_physical_address` (gc570d-splitter.c:3774):
/// find the HDMI VSDB in a CTA block and return its physical address.
/// Returns 0, `-EILSEQ` for a malformed CTA, or `-ENODATA` when no HDMI
/// VSDB is present.
pub fn cta_physical_address(cta: &[u8; 128], high: &mut u8, low: &mut u8) -> i32 {
    if cta[0] != 0x02 || cta[1] != 0x03 {
        return -libc::EILSEQ;
    }
    let end = if cta[2] != 0 { cta[2] } else { 127 };
    if !(4..=127).contains(&end) {
        return -libc::EILSEQ;
    }

    let mut offset = 4usize;
    while offset < end as usize {
        let length = (cta[offset] & 0x1f) as usize;

        if offset + length >= end as usize {
            return -libc::EILSEQ;
        }
        if (cta[offset] >> 5) == 3
            && length >= 5
            && cta[offset + 1] == 0x03
            && cta[offset + 2] == 0x0c
            && cta[offset + 3] == 0x00
        {
            *high = cta[offset + 4];
            *low = cta[offset + 5];
            return 0;
        }
        offset += length + 1;
    }
    -libc::ENODATA
}

/// C `gc570d_splitter_report_downstream_edid` (gc570d-splitter.c:3893):
/// in preserve mode, read the downstream HDMI OUT EDID only to report
/// whether the connected display supports the currently active source
/// mode. Never publishes the downstream EDID or pulses upstream HPD.
pub fn report_downstream_edid(dev: &Gc570dDev) {
    let mut edid_buf = [0u8; 512];
    let mut sum: u8 = 0;
    let mut has_cta = false;
    let mut has_4k60 = false;
    let mut has_hdr = false;
    let mut compatible = true;
    let active_vclk = dev.splitter_vclk[1].load(Ordering::SeqCst);

    let mut ret = read_downstream_edid(dev, 2, 0, &mut edid_buf[0..128]);
    if ret != 0 {
        return;
    }
    for b in edid_buf[..128].iter() {
        sum = sum.wrapping_add(*b);
    }
    if edid_buf[..8] != EDID_HEADER || sum != 0 {
        dev_warn(
            dev.dev_name(),
            "VideoSplitter preserve mode: downstream EDID base block checksum/header invalid",
        );
        return;
    }

    let mut blocks = edid_buf[0x7e] as u32 + 1;
    if blocks > 4 {
        blocks = 4;
    }
    let block_count = blocks as u8;
    for block in 1..block_count {
        let bs = block as usize * 128;
        ret = read_downstream_edid(dev, 2, block, &mut edid_buf[bs..bs + 128]);
        if ret != 0 {
            break;
        }
        sum = 0;
        for b in edid_buf[bs..bs + 128].iter() {
            sum = sum.wrapping_add(*b);
        }
        let blk = &edid_buf[bs..bs + 128];
        if sum != 0 || blk[0] != 0x02 || blk[1] != 0x03 {
            continue;
        }
        has_cta = true;
        let end = if blk[2] != 0 { blk[2] } else { 127 };
        if !(4..=127).contains(&end) {
            continue;
        }
        let mut offset = 4usize;
        while offset < end as usize {
            let tag = blk[offset] >> 5;
            let len = (blk[offset] & 0x1f) as usize;

            if offset + len >= end as usize {
                break;
            }
            if tag == 2 {
                for j in 1..=len {
                    let vic = blk[offset + j] & 0x7f;
                    if vic == 96 || vic == 97 || vic == 106 || vic == 107 {
                        has_4k60 = true;
                    }
                }
            } else if tag == 3
                && len >= 5
                && blk[offset + 1] == 0xd8
                && blk[offset + 2] == 0x5d
                && blk[offset + 3] == 0xc4
                && blk[offset + 5] >= 68
            {
                has_4k60 = true;
            } else if tag == 7 && len >= 2 {
                let ext_tag = blk[offset + 1];
                if ext_tag == 0x06 {
                    has_hdr = true;
                } else if ext_tag == 0x0e {
                    has_4k60 = true;
                }
            }
            offset += len + 1;
        }
    }

    if active_vclk > 340000 && !has_4k60 {
        compatible = false;
    }

    dev_info(
        dev.dev_name(),
        &format!(
            "VideoSplitter preserve mode: downstream HDMI OUT EDID read (blocks={} cta={} 4k60={} hdr={} active_vclk={} compatible={}); keeping internal EDID published without HPD pulse",
            block_count,
            if has_cta { "yes" } else { "no" },
            if has_4k60 { "yes" } else { "no" },
            if has_hdr { "yes" } else { "no" },
            active_vclk,
            if compatible { "yes" } else { "no" }
        ),
    );
}

/// C `gc570d_splitter_windows_edid` (gc570d-splitter.c:3478): the
/// two-block EDID the official driver returns for GC570D splitter
/// port 1. The Copy_Mode path does not issue downstream DDC on that
/// port: it copies this image and publishes it through the splitter's
/// internal EDID slave (0xd8).
pub const WINDOWS_EDID: [u8; 256] = [
    0x00, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x00, 0x26, 0x85, 0x05, 0x68, 0x21, 0x43, 0x65, 0x87,
    0x2e, 0x19, 0x01, 0x03, 0x80, 0x3e, 0x22, 0x78, 0xea, 0x08, 0xa5, 0xa2, 0x57, 0x4f, 0xa2, 0x28,
    0x0f, 0x50, 0x54, 0xa5, 0x4b, 0x00, 0xd1, 0xc0, 0xa9, 0x40, 0x81, 0x80, 0x81, 0x00, 0x71, 0x4f,
    0xe1, 0x00, 0x01, 0x01, 0x01, 0x01, 0x08, 0xe8, 0x00, 0x30, 0xf2, 0x70, 0x5a, 0x80, 0xb0, 0x58,
    0x8a, 0x00, 0x6d, 0x55, 0x21, 0x00, 0x00, 0x1e, 0x00, 0x00, 0x00, 0xff, 0x00, 0x49, 0x54, 0x36,
    0x38, 0x30, 0x35, 0x45, 0x56, 0x42, 0x34, 0x30, 0x39, 0x36, 0x00, 0x00, 0x00, 0xfc, 0x00, 0x49,
    0x54, 0x45, 0x36, 0x38, 0x30, 0x35, 0x31, 0x20, 0x44, 0x45, 0x4d, 0x4f, 0x00, 0x00, 0x00, 0xfd,
    0x00, 0x1d, 0x4b, 0x1f, 0x8c, 0x3c, 0x00, 0x0a, 0x20, 0x20, 0x20, 0x20, 0x20, 0x20, 0x01, 0xc2,
    0x02, 0x03, 0x3c, 0xf1, 0x56, 0x65, 0x66, 0x61, 0x60, 0x5f, 0x5e, 0x5d, 0x62, 0x63, 0x64, 0x10,
    0x1f, 0x20, 0x05, 0x14, 0x04, 0x13, 0x12, 0x11, 0x03, 0x02, 0x01, 0x23, 0x09, 0x07, 0x07, 0x83,
    0x01, 0x00, 0x00, 0x6d, 0x03, 0x0c, 0x00, 0x10, 0x00, 0x00, 0x3c, 0x20, 0x00, 0x60, 0x01, 0x02,
    0x03, 0x67, 0xd8, 0x5d, 0xc4, 0x01, 0x78, 0x80, 0x03, 0xe2, 0x0f, 0x0f, 0x04, 0x74, 0x00, 0x30,
    0xf2, 0x70, 0x5a, 0x80, 0xb0, 0x58, 0x8a, 0x00, 0x6d, 0x55, 0x21, 0x00, 0x00, 0x1e, 0x02, 0x3a,
    0x80, 0x18, 0x71, 0x38, 0x2d, 0x40, 0x58, 0x2c, 0x45, 0x00, 0xe0, 0x0e, 0x11, 0x00, 0x00, 0x1e,
    0x01, 0x1d, 0x00, 0x72, 0x51, 0xd0, 0x1e, 0x20, 0x6e, 0x28, 0x55, 0x00, 0x40, 0xb4, 0x10, 0x00,
    0x00, 0x1e, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x56,
];

/// C `gc570d_splitter_windows_edid_publish` (gc570d-splitter.c:3991).
///
/// Publishes a two-block EDID through the splitter's internal EDID RAM
/// (slave 0xd8): with `bridge_default` the dynamic 1440p60 bridge
/// profile, on port 2 without it the live downstream EDID (Copy_Mode,
/// CTA blocks merged and filtered), otherwise the static
/// [`WINDOWS_EDID`]. Ends with the official driver's low/500 ms/high
/// HPD pulse and verifies the publication state.
pub fn windows_edid_publish(dev: &Gc570dDev, bridge_default: bool) -> i32 {
    let mut live_buf = [0u8; 512];
    let mut cache_c7: u8 = 0;
    let mut cache_c8: u8 = 0;
    let mut initial_bank: u8 = 0;
    let mut presence = [0u8; 3];
    let mut presence_mask: u8 = 0;
    let mut verify_c5: u8 = 0;
    let mut verify34: u8 = 0;
    let mut verify_main0f: u8 = 0;
    let mut verify_main10: u8 = 0;
    let mut last_irq: u32 = 0;
    let mut last_status: u32 = 0;
    let mut stage: &str = "select-port";
    let mut ret: i32;

    'out: {
        // ---- select-port ----
        for p in 1..=2u8 {
            ret = i2c_read8(
                dev,
                &GC570D_SPLITTER_BUS,
                0x68 + 2 * p,
                0x03,
                Some(&mut presence[p as usize]),
                Some(&mut last_irq),
                Some(&mut last_status),
            );
            if ret != 0 {
                break 'out;
            }
            if (presence[p as usize] & 0x01) != 0 {
                presence_mask |= 1 << p;
            }
        }
        if presence_mask == 0 {
            ret = -libc::ENOLINK;
            break 'out;
        }
        let port = if (presence_mask & (1 << 2)) != 0 {
            2u8
        } else {
            1u8
        };

        // ---- build the publish image ----
        let mut image = [0u8; 256];
        if bridge_default {
            build_bridge_edid(&mut image);
            // The official driver caches the HDMI VSDB physical address
            // and publishes those bytes through detail c7/c8 before
            // loading the EDID RAM.
            stage = "parse-bridge-cta";
            let mut cta = [0u8; 128];
            cta.copy_from_slice(&image[128..256]);
            ret = cta_physical_address(&cta, &mut cache_c7, &mut cache_c8);
            if ret != 0 {
                break 'out;
            }
        } else if port == 2 {
            stage = "read-live-edid-base";
            ret = read_downstream_edid(dev, port, 0, &mut live_buf[0..128]);
            if ret != 0 {
                break 'out;
            }
            let mut checksum0: u8 = 0;
            for b in live_buf[..128].iter() {
                checksum0 = checksum0.wrapping_add(*b);
            }
            if live_buf[..8] != EDID_HEADER || checksum0 != 0 || live_buf[0x7e] == 0 {
                ret = -libc::EILSEQ;
                break 'out;
            }

            let block_count = live_buf[0x7e].wrapping_add(1).min(4);
            stage = "read-live-edid-extensions";
            let mut cta_blk: Option<usize> = None;
            let mut cta_has_vsdb = false;
            for block in 1..block_count {
                let bs = block as usize * 128;
                let mut tmp_c7: u8 = 0;
                let mut tmp_c8: u8 = 0;

                ret = read_downstream_edid(dev, port, block, &mut live_buf[bs..bs + 128]);
                if ret != 0 {
                    break 'out;
                }
                let mut checksum1: u8 = 0;
                for b in live_buf[bs..bs + 128].iter() {
                    checksum1 = checksum1.wrapping_add(*b);
                }
                if checksum1 != 0 {
                    ret = -libc::EILSEQ;
                    break 'out;
                }
                if live_buf[bs] == 0x02 && live_buf[bs + 1] == 0x03 {
                    let mut cta = [0u8; 128];
                    cta.copy_from_slice(&live_buf[bs..bs + 128]);
                    if !cta_has_vsdb && cta_physical_address(&cta, &mut tmp_c7, &mut tmp_c8) == 0 {
                        cta_blk = Some(block as usize);
                        cta_has_vsdb = true;
                    } else if cta_blk.is_none() {
                        cta_blk = Some(block as usize);
                    }
                }
            }
            let cta_idx = match cta_blk {
                Some(i) => i,
                None => {
                    ret = -libc::EILSEQ;
                    break 'out;
                }
            };
            for block in 1..block_count {
                let bs = block as usize * 128;
                if block as usize != cta_idx && live_buf[bs] == 0x02 && live_buf[bs + 1] == 0x03 {
                    let mut dst = [0u8; 128];
                    let mut src = [0u8; 128];
                    dst.copy_from_slice(&live_buf[cta_idx * 128..cta_idx * 128 + 128]);
                    src.copy_from_slice(&live_buf[bs..bs + 128]);
                    merge_cta_data_blocks(&mut dst, &src);
                    live_buf[cta_idx * 128..cta_idx * 128 + 128].copy_from_slice(&dst);
                }
            }
            stage = "parse-live-cta";
            let mut cta = [0u8; 128];
            cta.copy_from_slice(&live_buf[cta_idx * 128..cta_idx * 128 + 128]);
            ret = cta_physical_address(&cta, &mut cache_c7, &mut cache_c8);
            if ret != 0 {
                break 'out;
            }
            // Build an explicit two-block EDID image in live_buf[0..256]:
            // base block with extension count = 1, then the
            // selected/merged CTA block, filtered and re-checksummed.
            if cta_idx != 1 {
                let mut tmp = [0u8; 128];
                tmp.copy_from_slice(&live_buf[cta_idx * 128..cta_idx * 128 + 128]);
                live_buf[128..256].copy_from_slice(&tmp);
            }
            let mut cta128 = [0u8; 128];
            cta128.copy_from_slice(&live_buf[128..256]);
            windows_filter_cta(&mut cta128);
            live_buf[128..256].copy_from_slice(&cta128);
            live_buf[0x7e] = 1;
            live_buf[0x7f] = 0;
            live_buf[0xff] = 0;
            for i in 0..127usize {
                live_buf[0x7f] = live_buf[0x7f].wrapping_sub(live_buf[i]);
                live_buf[0xff] = live_buf[0xff].wrapping_sub(live_buf[128 + i]);
            }
            image.copy_from_slice(&live_buf[0..256]);
        } else {
            image.copy_from_slice(&WINDOWS_EDID);
        }

        // ---- validate-edid ----
        stage = "validate-edid";
        let mut checksum0: u8 = 0;
        let mut checksum1: u8 = 0;
        for (a, b) in image[..128].iter().zip(image[128..256].iter()) {
            checksum0 = checksum0.wrapping_add(*a);
            checksum1 = checksum1.wrapping_add(*b);
        }
        if image[..8] != EDID_HEADER || checksum0 != 0 || checksum1 != 0 {
            ret = -libc::EILSEQ;
            break 'out;
        }

        // ---- validate-bank-0 ----
        stage = "validate-bank-0";
        ret = i2c_read8(
            dev,
            &GC570D_SPLITTER_BUS,
            0x70,
            0x0f,
            Some(&mut initial_bank),
            Some(&mut last_irq),
            Some(&mut last_status),
        );
        if ret != 0 {
            break 'out;
        }
        if (initial_bank & 0x03) != 0 {
            ret = -libc::EAGAIN;
            break 'out;
        }

        // ---- publication sequence (errors restore bank 0) ----
        'restore: {
            stage = "disable-edid-publication";
            ret = splitter_update8(dev, 0x70, 0x34, 0x01, 0x00);
            if ret != 0 {
                break 'restore;
            }
            ret = i2c_write8(dev, &GC570D_SPLITTER_BUS, 0x70, 0xc6, 0x00);
            if ret != 0 {
                break 'restore;
            }
            ret = i2c_write8(dev, &GC570D_SPLITTER_BUS, 0x70, 0xc7, cache_c7);
            if ret != 0 {
                break 'restore;
            }
            ret = i2c_write8(dev, &GC570D_SPLITTER_BUS, 0x70, 0xc8, cache_c8);
            if ret != 0 {
                break 'restore;
            }
            ret = i2c_write8(dev, &GC570D_SPLITTER_BUS, 0x70, 0x4b, 0xd9);
            if ret != 0 {
                break 'restore;
            }

            stage = "write-copy-edid";
            for (i, b) in image[..127].iter().enumerate() {
                ret = i2c_write8(dev, &GC570D_SPLITTER_BUS, 0xd8, i as u8, *b);
                if ret != 0 {
                    break 'restore;
                }
            }
            ret = i2c_write8(dev, &GC570D_SPLITTER_BUS, 0x70, 0xc9, image[0x7f]);
            if ret != 0 {
                break 'restore;
            }
            for (i, b) in image[128..255].iter().enumerate() {
                ret = i2c_write8(dev, &GC570D_SPLITTER_BUS, 0xd8, (128 + i) as u8, *b);
                if ret != 0 {
                    break 'restore;
                }
            }
            ret = i2c_write8(dev, &GC570D_SPLITTER_BUS, 0x70, 0xca, image[0xff]);
            if ret != 0 {
                break 'restore;
            }

            stage = "publish-edid-state";
            ret = splitter_update8(dev, 0x58, 0x0f, 0x01, 0x01);
            if ret != 0 {
                break 'restore;
            }
            ret = splitter_update8(dev, 0x58, 0x10, 0x40, 0x40);
            if ret != 0 {
                break 'restore;
            }
            ret = splitter_update8(dev, 0x58, 0x0f, 0x01, 0x00);
            if ret != 0 {
                break 'restore;
            }
            ret = splitter_update8(dev, 0x70, 0xc5, 0x01, 0x01);
            if ret != 0 {
                break 'restore;
            }

            ret = windows_hpd(dev, false, &mut stage);
            if ret != 0 {
                break 'restore;
            }
            stage = "official-driver-output-follow-up";
            ret = splitter_update8(dev, 0x70, 0x53, 0xe0, 0x00);
            if ret != 0 {
                break 'restore;
            }
            ret = splitter_update8(dev, 0x70, 0x54, 0xff, 0x00);
            if ret != 0 {
                break 'restore;
            }
            ret = splitter_update8(dev, 0x70, 0x55, 0x07, 0x00);
            if ret != 0 {
                break 'restore;
            }
            ret = splitter_update8(dev, 0x70, 0x57, 0x0f, 0x00);
            if ret != 0 {
                break 'restore;
            }
            ret = splitter_update8(dev, 0x70, 0xc5, 0x10, 0x10);
            if ret != 0 {
                break 'restore;
            }
            ret = splitter_update8(dev, 0x70, 0xc5, 0x10, 0x00);
            if ret != 0 {
                break 'restore;
            }
            ret = splitter_update8(dev, 0x58, 0x0a, 0x04, 0x04);
            if ret != 0 {
                break 'restore;
            }
            usleep_range(1000, 2000);
            ret = splitter_update8(dev, 0x58, 0x0a, 0x04, 0x00);
            if ret != 0 {
                break 'restore;
            }
            ret = windows_hpd(dev, false, &mut stage);
            if ret != 0 {
                break 'restore;
            }
            stage = "restore-output-bank-3";
            ret = splitter_update8(dev, 0x70, 0x0f, 0x03, 0x03);
            if ret != 0 {
                break 'restore;
            }
            ret = i2c_write8(dev, &GC570D_SPLITTER_BUS, 0x70, 0x27, 0x9f);
            if ret != 0 {
                break 'restore;
            }
            ret = i2c_write8(dev, &GC570D_SPLITTER_BUS, 0x70, 0x28, 0x9f);
            if ret != 0 {
                break 'restore;
            }
            ret = i2c_write8(dev, &GC570D_SPLITTER_BUS, 0x70, 0x29, 0x9f);
            if ret != 0 {
                break 'restore;
            }
            ret = i2c_write8(dev, &GC570D_SPLITTER_BUS, 0x70, 0x20, 0x1b);
            if ret != 0 {
                break 'restore;
            }
            ret = i2c_write8(dev, &GC570D_SPLITTER_BUS, 0x70, 0x21, 0x03);
            if ret != 0 {
                break 'restore;
            }
            ret = splitter_update8(dev, 0x70, 0x0f, 0x03, 0x00);
            if ret != 0 {
                break 'restore;
            }

            stage = "official-driver-hpd-delay";
            msleep(500);
            ret = windows_hpd(dev, true, &mut stage);
            if ret != 0 {
                break 'restore;
            }
            stage = "finish-publication";
            ret = splitter_update8(dev, 0x70, 0xc5, 0x01, 0x00);
            if ret != 0 {
                break 'restore;
            }
            ret = splitter_update8(dev, 0x70, 0x34, 0x01, 0x01);
            if ret != 0 {
                break 'restore;
            }

            stage = "verify-final";
            ret = i2c_read8(
                dev,
                &GC570D_SPLITTER_BUS,
                0x58,
                0x0f,
                Some(&mut verify_main0f),
                Some(&mut last_irq),
                Some(&mut last_status),
            );
            if ret != 0 {
                break 'restore;
            }
            ret = i2c_read8(
                dev,
                &GC570D_SPLITTER_BUS,
                0x58,
                0x10,
                Some(&mut verify_main10),
                Some(&mut last_irq),
                Some(&mut last_status),
            );
            if ret != 0 {
                break 'restore;
            }
            ret = i2c_read8(
                dev,
                &GC570D_SPLITTER_BUS,
                0x70,
                0xc5,
                Some(&mut verify_c5),
                Some(&mut last_irq),
                Some(&mut last_status),
            );
            if ret != 0 {
                break 'restore;
            }
            ret = i2c_read8(
                dev,
                &GC570D_SPLITTER_BUS,
                0x70,
                0x34,
                Some(&mut verify34),
                Some(&mut last_irq),
                Some(&mut last_status),
            );
            if ret != 0 {
                break 'restore;
            }
            if (verify_main0f & 0x01) != 0
                || (verify_main10 & 0x40) == 0
                || (verify_c5 & 0x01) != 0
                || (verify34 & 0x01) == 0
            {
                ret = -libc::EILSEQ;
                break 'restore;
            }

            dev.splitter_edid_published.store(true, Ordering::SeqCst);
            dev_info(
                dev.dev_name(),
                &format!(
                    "VideoSplitter official-driver {} EDID publication completed: port={} presence_mask={:02x} blocks=2 checksums={:02x}/{:02x} c7={:02x} c8={:02x} main0f={:02x} main10={:02x} c5={:02x} reg34={:02x}",
                    if bridge_default {
                        "bridge-limited 4K420 profile"
                    } else {
                        "Copy_Mode"
                    },
                    port,
                    presence_mask,
                    image[0x7f],
                    image[0xff],
                    cache_c7,
                    cache_c8,
                    verify_main0f,
                    verify_main10,
                    verify_c5,
                    verify34
                ),
            );
            return 0;
        }

        // out_restore_bank:
        let cleanup_ret = splitter_update8(dev, 0x70, 0x0f, 0x03, 0x00);
        if ret == 0 {
            ret = cleanup_ret;
        }
    }

    // out:
    dev_err(
        dev.dev_name(),
        &format!(
            "VideoSplitter official-driver {} EDID publication failed at {}: {} presence_mask={:02x} aux03={:02x}/{:02x} irq=0x{:08x} status=0x{:08x}",
            if bridge_default {
                "bridge-limited 4K420 profile"
            } else {
                "Copy_Mode"
            },
            stage,
            ret,
            presence_mask,
            presence[1],
            presence[2],
            last_irq,
            last_status
        ),
    );
    ret
}

/// C `gc570d_splitter_windows_edid_copy` (gc570d-splitter.c:4333).
pub fn windows_edid_copy(dev: &Gc570dDev) -> i32 {
    windows_edid_publish(dev, false)
}

/// C `gc570d_splitter_windows_bridge_edid` (gc570d-splitter.c:4338).
pub fn windows_bridge_edid(dev: &Gc570dDev) -> i32 {
    windows_edid_publish(dev, true)
}

/* ------------------------------------------------------------------ */
/* Splitter source power/clock event dispatcher                        */
/* (gc570d-splitter.c:2464-2954)                                       */
/* ------------------------------------------------------------------ */

/// C `gc570d_splitter_source_power_event`: validate a detail-IRQ
/// snapshot from slave 0x70, run the official driver's power/clock/
/// symbol/SCDT branches, and publish the measured per-port clocks.
/// With `quiet_idle`, an `-ENODATA` idle sample is not logged.
pub fn source_power_event(dev: &Gc570dDev, quiet_idle: bool) -> i32 {
    const IRQ_REGS: [u8; 15] = [
        0x05, 0x06, 0x07, 0x08, 0x09, 0x10, 0x11, 0x12, 0x13, 0x14, 0x15, 0x19, 0x1a, 0x1b, 0x1d,
    ];
    let mut irq_values = [0u8; 15];
    let mut aux03 = [0u8; 4];
    let mut final_main05: u8 = 0;
    let mut final_detail05: u8 = 0;
    let mut final_detail10: u8 = 0;
    let mut final_detail13: u8 = 0;
    let mut final_detail19: u8 = 0;
    let mut final_bank: u8 = 0;
    let mut scdt_ports: u8 = 0;
    let mut pclk = [0u32; 4];
    let mut vclk = [0u32; 4];
    let mut last_irq: u32 = 0;
    let mut last_status: u32 = 0;
    let mut stage: &str = "read-irq-snapshot";
    let mut ret: i32;

    'out: {
        for i in 0..IRQ_REGS.len() {
            ret = i2c_read8(
                dev,
                &GC570D_SPLITTER_BUS,
                0x70,
                IRQ_REGS[i],
                Some(&mut irq_values[i]),
                Some(&mut last_irq),
                Some(&mut last_status),
            );
            if ret != 0 {
                break 'out;
            }
        }

        // If the source was already connected before IRQ latches were
        // cleared, synthesize the initial power/clock/SCDT flags from
        // live status 0x13/0x19.
        if (irq_values[0] & 0x7f) == 0
            && (irq_values[5] & 0x06) == 0
            && dev.splitter_pclk[1].load(Ordering::SeqCst) == 0
            && (irq_values[8] & 0x01) != 0
        {
            irq_values[0] |= 0x01;
            if (irq_values[8] & 0x08) != 0 {
                irq_values[0] |= 0x04;
            }
            if (irq_values[8] & 0x10) != 0 && (irq_values[11] & 0x80) != 0 {
                irq_values[5] |= 0x02;
            }
        }

        if ((irq_values[0] & 0x7f) == 0
            && !((irq_values[5] & 0x06) != 0 && (irq_values[8] & 0x10) != 0))
            || (irq_values[0] & 0x80) != 0
            || (irq_values[2] & !0x07u8) != 0
            || (irq_values[8] & 0x01) == 0
            || ((irq_values[5] & 0x02) != 0 && (irq_values[11] & 0x80) == 0)
        {
            ret = -libc::ENODATA;
            break 'out;
        }

        // Start a new dispatch snapshot only after a real receiver IRQ
        // has been validated; an idle sample must not erase the live
        // per-port state retained by the preceding Video-Stable worker.
        dev.splitter_main_timer_serviced
            .store(false, Ordering::SeqCst);
        if (irq_values[0] & 0x01) != 0 || (irq_values[5] & 0x06) != 0 {
            dev.splitter_video_stable_pending
                .store(false, Ordering::SeqCst);
            dev.splitter_channel_active_mask.store(0, Ordering::SeqCst);
            dev.splitter_video_stable_mask.store(0, Ordering::SeqCst);
            dev.splitter_worker_completed_mask
                .store(0, Ordering::SeqCst);
            dev.splitter_worker_state4_mask.store(0, Ordering::SeqCst);
            for p in dev.splitter_pclk.iter() {
                p.store(0, Ordering::SeqCst);
            }
            for v in dev.splitter_vclk.iter() {
                v.store(0, Ordering::SeqCst);
            }
            dev.video0_receiver_output_valid
                .store(false, Ordering::SeqCst);
            if dev.audio0_prepared.load(Ordering::SeqCst)
                && dev.audio0_running.load(Ordering::SeqCst)
            {
                dev.audio0_recovering.store(true, Ordering::SeqCst);
            }
            dev.video0_wait.wake();
            dev.audio0_wait.wake();
        }
        if (irq_values[0] & 0x01) != 0 {
            dev.splitter_eq_state.store(0, Ordering::SeqCst);
            dev.splitter_eq_retry.store(0, Ordering::SeqCst);
        }

        // The official driver acknowledges detailed IRQ registers 05
        // through 11, then IRQ12 after consuming its packet
        // notifications.
        stage = "ack-detail-irq";
        for i in 0..7usize {
            ret = i2c_write8(dev, &GC570D_SPLITTER_BUS, 0x70, IRQ_REGS[i], irq_values[i]);
            if ret != 0 {
                break 'out;
            }
        }
        ret = i2c_write8(dev, &GC570D_SPLITTER_BUS, 0x70, 0x12, irq_values[7]);
        if ret != 0 {
            break 'out;
        }

        if (irq_values[0] & 0x01) != 0 {
            stage = "source-power-toggle";
            ret = splitter_update8(dev, 0x58, 0x0c, 0x04, 0x04);
            if ret != 0 {
                break 'out;
            }
            ret = splitter_update8(dev, 0x58, 0x10, 0x40, 0x00);
            if ret != 0 {
                break 'out;
            }
            ret = splitter_update8(dev, 0x58, 0x10, 0x40, 0x40);
            if ret != 0 {
                break 'out;
            }
            ret = splitter_update8(dev, 0x58, 0x0c, 0x04, 0x00);
            if ret != 0 {
                break 'out;
            }

            // Current HDMI path of the official driver; the freshly
            // cleared EDID flags intentionally keep its conditional HPD
            // helper inactive.
            stage = "select-bank-0";
            ret = splitter_update8(dev, 0x70, 0x0f, 0x03, 0x00);
            if ret != 0 {
                break 'out;
            }
            if (irq_values[8] & 0x41) != 0x01 {
                ret = -libc::EPROTO;
                break 'out;
            }
            stage = "configure-hdmi-power-path";
            ret = splitter_update8(dev, 0x70, 0x0f, 0x03, 0x03);
            if ret != 0 {
                break 'out;
            }
            ret = splitter_update8(dev, 0x70, 0x3a, 0x06, 0x02);
            if ret != 0 {
                break 'out;
            }
            ret = splitter_update8(dev, 0x70, 0x0f, 0x03, 0x00);
            if ret != 0 {
                break 'out;
            }
            ret = splitter_update8(dev, 0x70, 0x29, 0x01, 0x00);
            if ret != 0 {
                break 'out;
            }
            ret = splitter_update8(dev, 0x70, 0x26, 0x0c, 0x00);
            if ret != 0 {
                break 'out;
            }
            ret = splitter_update8(dev, 0x58, 0x69, 0x2f, 0x00);
            if ret != 0 {
                break 'out;
            }
        }

        // With HDCP disabled the first receiver IRQ can combine power,
        // clock-on, clock-stable, and the reserved bit 3. Reproduce the
        // stable-clock branch of the official driver after its common
        // W1C snapshot acknowledgement.
        if (irq_values[0] & 0x04) != 0 {
            stage = "clock-stable-reset";
            ret = i2c_write8(dev, &GC570D_SPLITTER_BUS, 0x70, 0x05, 0x04);
            if ret != 0 {
                break 'out;
            }
            ret = splitter_update8(dev, 0x70, 0x53, 0xe0, 0x00);
            if ret != 0 {
                break 'out;
            }
            ret = splitter_update8(dev, 0x70, 0x54, 0xff, 0x00);
            if ret != 0 {
                break 'out;
            }
            ret = splitter_update8(dev, 0x70, 0x55, 0x07, 0x00);
            if ret != 0 {
                break 'out;
            }
            ret = i2c_write8(dev, &GC570D_SPLITTER_BUS, 0x70, 0x05, 0xe8);
            if ret != 0 {
                break 'out;
            }
            ret = i2c_write8(dev, &GC570D_SPLITTER_BUS, 0x70, 0x06, 0xfe);
            if ret != 0 {
                break 'out;
            }
            if (irq_values[8] & 0x08) == 0 {
                stage = "clock-unstable-receiver";
                ret = splitter_update8(dev, 0x70, 0x54, 0x01, 0x00);
                if ret != 0 {
                    break 'out;
                }
                ret = splitter_update8(dev, 0x70, 0x23, 0x10, 0x10);
                if ret != 0 {
                    break 'out;
                }
                ret = splitter_update8(dev, 0x70, 0x23, 0x10, 0x00);
                if ret != 0 {
                    break 'out;
                }
                for port in 0..4u8 {
                    ret = aux_update8(dev, port, 0x88, 0x03, 0x03);
                    if ret != 0 {
                        break 'out;
                    }
                }
                ret = splitter_update8(dev, 0x70, 0x23, 0x02, 0x02);
                if ret != 0 {
                    break 'out;
                }
                ret = splitter_update8(dev, 0x70, 0x23, 0x02, 0x00);
                if ret != 0 {
                    break 'out;
                }
                // C `goto handle_symbol_irq`: skip the stable branches.
            } else {
                stage = "clock-stable-receiver";
                ret = splitter_update8(dev, 0x70, 0x23, 0x02, 0x00);
                if ret != 0 {
                    break 'out;
                }
                ret = splitter_update8(dev, 0x70, 0x54, 0x01, 0x01);
                if ret != 0 {
                    break 'out;
                }

                stage = "clock-stable-recovery";
                ret = splitter_update8(dev, 0x70, 0x0f, 0x03, 0x03);
                if ret != 0 {
                    break 'out;
                }
                for i in 0x27u8..=0x29 {
                    ret = i2c_write8(dev, &GC570D_SPLITTER_BUS, 0x70, i, 0x87);
                    if ret != 0 {
                        break 'out;
                    }
                }
                ret = splitter_update8(dev, 0x70, 0x0f, 0x03, 0x00);
                if ret != 0 {
                    break 'out;
                }

                stage = "clock-stable-timer";
                ret = splitter_update8(dev, 0x58, 0x1a, 0x02, 0x00);
                if ret != 0 {
                    break 'out;
                }
                ret = splitter_update8(dev, 0x58, 0x19, 0x20, 0x00);
                if ret != 0 {
                    break 'out;
                }
                ret = i2c_write8(dev, &GC570D_SPLITTER_BUS, 0x58, 0x1d, 0x85);
                if ret != 0 {
                    break 'out;
                }
                ret = splitter_update8(dev, 0x58, 0x19, 0x20, 0x20);
                if ret != 0 {
                    break 'out;
                }
                ret = i2c_write8(dev, &GC570D_SPLITTER_BUS, 0x58, 0x07, 0x2f);
                if ret != 0 {
                    break 'out;
                }
                ret = splitter_update8(dev, 0x58, 0x1a, 0x02, 0x02);
                if ret != 0 {
                    break 'out;
                }
            }
        }

        // handle_symbol_irq:
        // IRQ06 bit 0 follows every IRQ05 branch in the official driver.
        if (irq_values[1] & 0x01) != 0 {
            stage = "symbol-lock-event";
            if (irq_values[8] & 0x80) != 0 {
                ret = splitter_update8(dev, 0x70, 0x53, 0xe0, 0xe0);
                if ret != 0 {
                    break 'out;
                }
                ret = splitter_update8(dev, 0x70, 0x55, 0x07, 0x07);
                if ret != 0 {
                    break 'out;
                }
                ret = splitter_update8(dev, 0x70, 0x57, 0x0f, 0x0f);
                if ret != 0 {
                    break 'out;
                }
                ret = splitter_update8(dev, 0x70, 0x5d, 0x06, 0x06);
                if ret != 0 {
                    break 'out;
                }
                ret = splitter_update8(dev, 0x70, 0x5e, 0x08, 0x08);
                if ret != 0 {
                    break 'out;
                }
                ret = splitter_update8(dev, 0x70, 0x5f, 0x01, 0x01);
                if ret != 0 {
                    break 'out;
                }
                // The official driver moves an idle low-rate TMDS
                // equalizer to state 2 on symbol lock. A completed state
                // remains completed until a real source-power transition
                // resets it above.
                if dev.splitter_eq_state.load(Ordering::SeqCst) == 0 {
                    dev.splitter_eq_state.store(2, Ordering::SeqCst);
                }
            } else {
                ret = splitter_update8(dev, 0x70, 0x53, 0xe0, 0x00);
                if ret != 0 {
                    break 'out;
                }
                ret = splitter_update8(dev, 0x70, 0x55, 0x07, 0x00);
                if ret != 0 {
                    break 'out;
                }
                ret = splitter_update8(dev, 0x70, 0x5d, 0x06, 0x00);
                if ret != 0 {
                    break 'out;
                }
                ret = splitter_update8(dev, 0x70, 0x5e, 0x08, 0x00);
                if ret != 0 {
                    break 'out;
                }
                ret = splitter_update8(dev, 0x70, 0x5f, 0x01, 0x00);
                if ret != 0 {
                    break 'out;
                }
            }
        }

        // IRQ10 bit 2 is the official driver Video-Mode-Changed branch.
        if (irq_values[5] & 0x04) != 0 {
            stage = "video-mode-change";
            ret = splitter_update8(dev, 0x70, 0x40, 0x03, 0x00);
            if ret != 0 {
                break 'out;
            }
        }

        // IRQ10 bit 1 is SCDT. When detail19 bit 7 is set, this is the
        // first official-driver branch that resets the receiver video
        // FIFO and derives the active downstream transmitter clock from
        // live measurements.
        if (irq_values[5] & 0x02) != 0 {
            stage = "scdt-on-receiver-reset";
            ret = splitter_update8(dev, 0x70, 0x40, 0x03, 0x00);
            if ret != 0 {
                break 'out;
            }
            ret = i2c_write8(dev, &GC570D_SPLITTER_BUS, 0x58, 0x0b, 0xff);
            if ret != 0 {
                break 'out;
            }
            ret = i2c_write8(dev, &GC570D_SPLITTER_BUS, 0x58, 0x0b, 0x00);
            if ret != 0 {
                break 'out;
            }
            ret = splitter_update8(dev, 0x58, 0x4e, 0x0f, 0x0f);
            if ret != 0 {
                break 'out;
            }
            ret = splitter_update8(dev, 0x58, 0x0c, 0x08, 0x08);
            if ret != 0 {
                break 'out;
            }
            ret = splitter_update8(dev, 0x58, 0x0c, 0x08, 0x00);
            if ret != 0 {
                break 'out;
            }
            ret = splitter_update8(dev, 0x58, 0x4e, 0x0f, 0x00);
            if ret != 0 {
                break 'out;
            }

            for port in 1..3u8 {
                stage = "scdt-read-channel-presence";
                ret = i2c_read8(
                    dev,
                    &GC570D_SPLITTER_BUS,
                    0x68 + 2 * port,
                    0x03,
                    Some(&mut aux03[port as usize]),
                    Some(&mut last_irq),
                    Some(&mut last_status),
                );
                if ret != 0 {
                    break 'out;
                }
                if (aux03[port as usize] & 0x01) == 0 {
                    continue;
                }
                scdt_ports |= 1 << port;
                stage = "scdt-channel-setup";
                ret = scdt_channel_setup(
                    dev,
                    port,
                    &mut pclk[port as usize],
                    &mut vclk[port as usize],
                );
                if ret != 0 {
                    break 'out;
                }
            }
            if scdt_ports == 0 {
                ret = -libc::ENOLINK;
                break 'out;
            }

            stage = "scdt-final-routing";
            ret = splitter_update8(dev, 0x58, 0x67, 0x0f, 0x00);
            if ret != 0 {
                break 'out;
            }
            ret = i2c_write8(dev, &GC570D_SPLITTER_BUS, 0x58, 0x68, 0x00);
            if ret != 0 {
                break 'out;
            }
            ret = splitter_update8(dev, 0x70, 0x0f, 0x03, 0x03);
            if ret != 0 {
                break 'out;
            }
            ret = splitter_update8(dev, 0x70, 0xa7, 0x40, (irq_values[9] & 0x01) << 6);
            if ret != 0 {
                break 'out;
            }
            ret = splitter_update8(dev, 0x70, 0x0f, 0x03, 0x00);
            if ret != 0 {
                break 'out;
            }
        }

        // The official driver invokes the equalizer immediately after
        // the receiver IRQ dispatcher and before the auxiliary output
        // worker.
        if dev.splitter_eq_state.load(Ordering::SeqCst) == 2
            && (irq_values[8] & 0x10) != 0
            && (irq_values[9] & 0x40) == 0
        {
            stage = "low-rate-tmds-equalization";
            ret = tmds_low_rate_equalize(dev);
            if ret != 0 {
                break 'out;
            }
        }

        stage = "sample-internal-links";
        for port in 0..4u8 {
            ret = i2c_read8(
                dev,
                &GC570D_SPLITTER_BUS,
                0x68 + 2 * port,
                0x03,
                Some(&mut aux03[port as usize]),
                Some(&mut last_irq),
                Some(&mut last_status),
            );
            if ret != 0 {
                break 'out;
            }
        }

        stage = "verify-event-result";
        ret = i2c_read8(
            dev,
            &GC570D_SPLITTER_BUS,
            0x58,
            0x05,
            Some(&mut final_main05),
            Some(&mut last_irq),
            Some(&mut last_status),
        );
        if ret != 0 {
            break 'out;
        }
        ret = i2c_read8(
            dev,
            &GC570D_SPLITTER_BUS,
            0x70,
            0x05,
            Some(&mut final_detail05),
            Some(&mut last_irq),
            Some(&mut last_status),
        );
        if ret != 0 {
            break 'out;
        }
        ret = i2c_read8(
            dev,
            &GC570D_SPLITTER_BUS,
            0x70,
            0x10,
            Some(&mut final_detail10),
            Some(&mut last_irq),
            Some(&mut last_status),
        );
        if ret != 0 {
            break 'out;
        }
        ret = i2c_read8(
            dev,
            &GC570D_SPLITTER_BUS,
            0x70,
            0x13,
            Some(&mut final_detail13),
            Some(&mut last_irq),
            Some(&mut last_status),
        );
        if ret != 0 {
            break 'out;
        }
        ret = i2c_read8(
            dev,
            &GC570D_SPLITTER_BUS,
            0x70,
            0x19,
            Some(&mut final_detail19),
            Some(&mut last_irq),
            Some(&mut last_status),
        );
        if ret != 0 {
            break 'out;
        }
        ret = i2c_read8(
            dev,
            &GC570D_SPLITTER_BUS,
            0x70,
            0x0f,
            Some(&mut final_bank),
            Some(&mut last_irq),
            Some(&mut last_status),
        );
        if ret != 0 {
            break 'out;
        }
        if (final_detail05 & 0x01) != 0 || (final_detail13 & 0x01) == 0 || (final_bank & 0x03) != 0
        {
            ret = -libc::EILSEQ;
            break 'out;
        }
        if (irq_values[0] & 0x01) != 0 {
            for port in 0..4usize {
                dev.splitter_pclk[port].store(0, Ordering::SeqCst);
                dev.splitter_vclk[port].store(0, Ordering::SeqCst);
            }
        }
        if scdt_ports != 0 {
            dev.splitter_channel_active_mask
                .fetch_or(scdt_ports, Ordering::SeqCst);
        }
        for port in 0..4usize {
            if (scdt_ports & (1 << port)) != 0 {
                dev.splitter_pclk[port].store(pclk[port], Ordering::SeqCst);
                dev.splitter_vclk[port].store(vclk[port], Ordering::SeqCst);
            }
        }

        dev_info(
            dev.dev_name(),
            &format!(
                "VideoSplitter source/clock event completed: irq05={:02x} irq06={:02x} irq07={:02x} irq10={:02x} irq13={:02x} irq19={:02x} final main05={:02x} detail05={:02x} detail10={:02x} detail13={:02x} detail19={:02x} bank={:02x} aux03={:02x}/{:02x}/{:02x}/{:02x} scdt_ports={:02x} pclk1={} vclk1={} pclk2={} vclk2={} hpd_deferred=yes",
                irq_values[0],
                irq_values[1],
                irq_values[2],
                irq_values[5],
                irq_values[8],
                irq_values[11],
                final_main05,
                final_detail05,
                final_detail10,
                final_detail13,
                final_detail19,
                final_bank,
                aux03[0],
                aux03[1],
                aux03[2],
                aux03[3],
                scdt_ports,
                pclk[1],
                vclk[1],
                pclk[2],
                vclk[2]
            ),
        );
        return 0;
    }

    // out:
    let cleanup_ret = splitter_update8(dev, 0x70, 0x0f, 0x03, 0x00);
    if ret == 0 {
        ret = cleanup_ret;
    }
    if !quiet_idle || ret != -libc::ENODATA {
        dev_err(
            dev.dev_name(),
            &format!(
                "VideoSplitter source-5-V event failed at {}: {} irq05={:02x} irq06={:02x} irq07={:02x} irq10={:02x} irq13={:02x} irq19={:02x} final main05={:02x} detail05={:02x} detail13={:02x} bank={:02x}",
                stage,
                ret,
                irq_values[0],
                irq_values[1],
                irq_values[2],
                irq_values[5],
                irq_values[8],
                irq_values[11],
                final_main05,
                final_detail05,
                final_detail13,
                final_bank
            ),
        );
    }
    ret
}

/* ------------------------------------------------------------------ */
/* Splitter channel connect / IRQ dispatch (gc570d-splitter.c:4410-    */
/* 5055)                                                               */
/* ------------------------------------------------------------------ */

use crate::dev::{dev_dbg, dev_warn_ratelimited};

/// C `gc570d_splitter_windows_channel2_connect` (gc570d-splitter.c:4410).
///
/// Reproduces the official driver's port-2 IRQ10=HPD|RxSense path:
/// consume the saved channel IRQ, handle HPD first, synchronously
/// detect/publish EDID, then execute the RxSense power-down/power-up
/// branch. `bridge_default` selects the preserve (bridge EDID) policy.
pub fn windows_channel2_connect(dev: &Gc570dDev, bridge_default: bool) -> i32 {
    const IRQ_REGS: [u8; 5] = [0x10, 0x11, 0x12, 0x13, 0x14];
    const VERIFY_REGS: [u8; 6] = [0x03, 0xc1, 0x86, 0x84, 0x88, 0x19];
    let mut irq_values = [0u8; 5];
    let mut port1_irqs = [0u8; 5];
    let mut verify = [0u8; 6];
    let mut main_snapshot: u8 = 0;
    let mut final_main05: u8 = 0;
    let mut aux03_port1: u8 = 0;
    let mut aux03_hpd: u8 = 0;
    let mut aux03_rxsense: u8 = 0;
    let mut edid_ctrl: u8 = 0;
    let mut stable_mask: u8 = 0;
    let mut detail13: u8 = 0;
    let mut target_port: u8 = 2;
    let mut target_slave: u8 = 0x6c;
    let edid_published: bool;
    let mut preserve_hotplug = false;
    let mut bridge_default = bridge_default;
    let mut last_irq: u32 = 0;
    let mut last_status: u32 = 0;
    let mut stage: &str = "read-main-status";
    let mut ret: i32;

    'out: {
        ret = i2c_read8(
            dev,
            &GC570D_SPLITTER_BUS,
            0x58,
            0x05,
            Some(&mut main_snapshot),
            Some(&mut last_irq),
            Some(&mut last_status),
        );
        if ret != 0 {
            break 'out;
        }

        stage = "read-port-presence";
        ret = i2c_read8(
            dev,
            &GC570D_SPLITTER_BUS,
            0x6a,
            0x03,
            Some(&mut aux03_port1),
            Some(&mut last_irq),
            Some(&mut last_status),
        );
        if ret != 0 {
            break 'out;
        }
        ret = i2c_read8(
            dev,
            &GC570D_SPLITTER_BUS,
            0x6c,
            0x03,
            Some(&mut aux03_hpd),
            Some(&mut last_irq),
            Some(&mut last_status),
        );
        if ret != 0 {
            break 'out;
        }
        ret = i2c_read8(
            dev,
            &GC570D_SPLITTER_BUS,
            0x70,
            0x34,
            Some(&mut edid_ctrl),
            Some(&mut last_irq),
            Some(&mut last_status),
        );
        if ret != 0 {
            break 'out;
        }
        edid_published =
            dev.splitter_edid_published.load(Ordering::SeqCst) && (edid_ctrl & 0x01) != 0;

        if (main_snapshot & 0x04) != 0 {
            stage = "read-port2-irq";
            for i in 0..IRQ_REGS.len() {
                ret = i2c_read8(
                    dev,
                    &GC570D_SPLITTER_BUS,
                    0x6c,
                    IRQ_REGS[i],
                    Some(&mut irq_values[i]),
                    Some(&mut last_irq),
                    Some(&mut last_status),
                );
                if ret != 0 {
                    break 'out;
                }
            }
            stage = "ack-port2-irq";
            for i in 0..IRQ_REGS.len() {
                if irq_values[i] == 0 {
                    continue;
                }
                ret = i2c_write8(dev, &GC570D_SPLITTER_BUS, 0x6c, IRQ_REGS[i], irq_values[i]);
                if ret != 0 {
                    break 'out;
                }
            }
        }

        // When the external HDMI OUT display on port 2 is absent or
        // disconnected, cleanly power down port 2. If an EDID is already
        // published, disconnecting HDMI OUT must NOT replace the
        // published EDID or pulse upstream HPD.
        if (aux03_hpd & 0x03) != 0x03 {
            stage = "port2-disconnect-power-down";
            ret = aux_power_down(dev, 2);
            if ret != 0 {
                break 'out;
            }
            dev.splitter_channel_active_mask
                .fetch_and(!0x04, Ordering::SeqCst);
            dev.splitter_video_stable_mask
                .fetch_and(!0x04, Ordering::SeqCst);
            dev.splitter_worker_completed_mask
                .fetch_and(!0x04, Ordering::SeqCst);
            dev.splitter_worker_state4_mask
                .fetch_and(!0x04, Ordering::SeqCst);
            dev.splitter_pclk[2].store(0, Ordering::SeqCst);
            dev.splitter_vclk[2].store(0, Ordering::SeqCst);

            if (aux03_port1 & 0x01) == 0 {
                ret = -libc::ENOLINK;
                break 'out;
            }
            dev.splitter_channel_active_mask
                .fetch_or(0x02, Ordering::SeqCst);

            if edid_published {
                let mut aux88_p1: u8 = 0;
                let mut auxc1_p1: u8 = 0;

                ret = i2c_read8(
                    dev,
                    &GC570D_SPLITTER_BUS,
                    0x70,
                    0x13,
                    Some(&mut detail13),
                    Some(&mut last_irq),
                    Some(&mut last_status),
                );
                // The official driver ignores these two read results.
                let _ = i2c_read8(
                    dev,
                    &GC570D_SPLITTER_BUS,
                    0x6a,
                    0x88,
                    Some(&mut aux88_p1),
                    Some(&mut last_irq),
                    Some(&mut last_status),
                );
                let _ = i2c_read8(
                    dev,
                    &GC570D_SPLITTER_BUS,
                    0x6a,
                    0xc1,
                    Some(&mut auxc1_p1),
                    Some(&mut last_irq),
                    Some(&mut last_status),
                );
                if ret == 0
                    && (detail13 & 0x10) != 0
                    && ((aux03_port1 & 0x85) != 0x85
                        || (aux88_p1 & 0x03) != 0x00
                        || (auxc1_p1 & 0x01) != 0)
                {
                    let mut pclk1 = dev.splitter_pclk[1].load(Ordering::SeqCst);
                    let mut vclk1 = dev.splitter_vclk[1].load(Ordering::SeqCst);
                    ret = scdt_channel_setup(dev, 1, &mut pclk1, &mut vclk1);
                    dev.splitter_pclk[1].store(pclk1, Ordering::SeqCst);
                    dev.splitter_vclk[1].store(vclk1, Ordering::SeqCst);
                    if ret == 0 {
                        dev.splitter_video_stable_pending
                            .store(true, Ordering::SeqCst);
                        dev.splitter_video_stable_mask
                            .fetch_or(0x02, Ordering::SeqCst);
                    }
                }
                dev_info(
                    dev.dev_name(),
                    &format!(
                        "VideoSplitter port-2 disconnect handled: policy={} port1_03={:02x} port1_88={:02x} port1_c1={:02x} detail13={:02x} edid_preserved=yes capture_preserved=yes",
                        if bridge_default {
                            "preserve"
                        } else {
                            "renegotiate"
                        },
                        aux03_port1,
                        aux88_p1,
                        auxc1_p1,
                        detail13
                    ),
                );
                return 0;
            }

            target_port = 1;
            target_slave = 0x6a;
            bridge_default = true;
        }

        if target_port == 1 && (main_snapshot & 0x02) != 0 {
            stage = "read-port1-irq";
            for i in 0..IRQ_REGS.len() {
                ret = i2c_read8(
                    dev,
                    &GC570D_SPLITTER_BUS,
                    0x6a,
                    IRQ_REGS[i],
                    Some(&mut port1_irqs[i]),
                    Some(&mut last_irq),
                    Some(&mut last_status),
                );
                if ret != 0 {
                    break 'out;
                }
            }
            stage = "ack-port1-irq";
            for i in 0..IRQ_REGS.len() {
                if port1_irqs[i] == 0 {
                    continue;
                }
                ret = i2c_write8(dev, &GC570D_SPLITTER_BUS, 0x6a, IRQ_REGS[i], port1_irqs[i]);
                if ret != 0 {
                    break 'out;
                }
            }
        }

        // In preserve mode, if the internal EDID is already published
        // when HDMI OUT (port 2) is connected later, do NOT republish
        // the EDID or pulse upstream HPD.
        if target_port == 2 && bridge_default && edid_published {
            preserve_hotplug = true;
            report_downstream_edid(dev);
        } else {
            stage = "hpd-upstream-high";
            ret = windows_hpd(dev, true, &mut stage);
            if ret != 0 {
                break 'out;
            }
            stage = if bridge_default {
                "bridge-edid-dispatch"
            } else {
                "copy-edid-dispatch"
            };
            ret = windows_edid_publish(dev, bridge_default);
            if ret != 0 {
                // If reading the downstream EDID in renegotiate mode
                // fails, keep the existing published EDID if one is
                // already active, or fall back to the internal EDID on
                // port 1.
                if !bridge_default && (aux03_port1 & 0x01) != 0 {
                    bridge_default = true;
                    target_port = 1;
                    target_slave = 0x6a;
                    if edid_published {
                        ret = 0;
                    } else {
                        ret = windows_edid_publish(dev, true);
                    }
                }
                if ret != 0 {
                    break 'out;
                }
            } else if target_port == 2 && bridge_default {
                report_downstream_edid(dev);
            }
        }

        stage = "rxsense-read-presence";
        ret = i2c_read8(
            dev,
            &GC570D_SPLITTER_BUS,
            target_slave,
            0x03,
            Some(&mut aux03_rxsense),
            Some(&mut last_irq),
            Some(&mut last_status),
        );
        if ret != 0 {
            break 'out;
        }
        if target_port == 2 && (aux03_rxsense & 0x02) == 0 {
            // Monitor lost RxSense; fall back to port 1 without pulsing
            // HPD.
            ret = aux_power_down(dev, 2);
            if ret != 0 {
                break 'out;
            }
            dev.splitter_channel_active_mask
                .fetch_and(!0x04, Ordering::SeqCst);
            dev.splitter_video_stable_mask
                .fetch_and(!0x04, Ordering::SeqCst);
            dev.splitter_worker_completed_mask
                .fetch_and(!0x04, Ordering::SeqCst);
            dev.splitter_worker_state4_mask
                .fetch_and(!0x04, Ordering::SeqCst);
            target_port = 1;
            target_slave = 0x6a;
            ret = i2c_read8(
                dev,
                &GC570D_SPLITTER_BUS,
                target_slave,
                0x03,
                Some(&mut aux03_rxsense),
                Some(&mut last_irq),
                Some(&mut last_status),
            );
            if ret != 0 {
                break 'out;
            }
        }
        if (aux03_rxsense & 0x01) == 0 {
            ret = -libc::ENOLINK;
            break 'out;
        }

        stage = "rxsense-power-down";
        ret = aux_power_down(dev, target_port);
        if ret != 0 {
            break 'out;
        }

        stage = "rxsense-power-up-common";
        ret = aux_power_up_common(dev, target_port);
        if ret != 0 {
            break 'out;
        }
        if target_port == 2 && (aux03_port1 & 0x01) != 0 && !preserve_hotplug {
            let _ = aux_power_down(dev, 1);
            let _ = aux_power_up_common(dev, 1);
        }

        if !preserve_hotplug {
            stage = "rxsense-upstream-hpd-high";
            ret = windows_hpd(dev, true, &mut stage);
            if ret != 0 {
                break 'out;
            }
        }

        stage = "verify-channel";
        for i in 0..VERIFY_REGS.len() {
            ret = i2c_read8(
                dev,
                &GC570D_SPLITTER_BUS,
                target_slave,
                VERIFY_REGS[i],
                Some(&mut verify[i]),
                Some(&mut last_irq),
                Some(&mut last_status),
            );
            if ret != 0 {
                break 'out;
            }
        }
        if (verify[2] & 0x08) == 0
            || (verify[3] & 0xe0) != 0x80
            || (verify[4] & 0x03) != 0x01
            || (verify[5] & 0x07) != 0x07
        {
            ret = -libc::EILSEQ;
            break 'out;
        }

        ret = i2c_read8(
            dev,
            &GC570D_SPLITTER_BUS,
            0x58,
            0x05,
            Some(&mut final_main05),
            Some(&mut last_irq),
            Some(&mut last_status),
        );
        if ret != 0 {
            break 'out;
        }

        // When an HPD renegotiation occurred, invalidate the cached
        // receiver output state so both ports re-run link setup once the
        // new signal locks.
        if !preserve_hotplug {
            dev.video0_receiver_output_valid
                .store(false, Ordering::SeqCst);
            if dev.audio0_prepared.load(Ordering::SeqCst)
                && dev.audio0_running.load(Ordering::SeqCst)
            {
                dev.audio0_recovering.store(true, Ordering::SeqCst);
            }
            dev.splitter_video_stable_mask.store(0, Ordering::SeqCst);
            dev.splitter_worker_completed_mask
                .store(0, Ordering::SeqCst);
            dev.video0_wait.wake();
            dev.audio0_wait.wake();
        } else {
            dev.splitter_worker_completed_mask
                .fetch_and(!0x04, Ordering::SeqCst);
        }
        // C sets stage = "check-upstream-video-stable" here, but no
        // subsequent error path reads it (a failed read is swallowed and
        // the function still returns 0), so the store is omitted.
        ret = i2c_read8(
            dev,
            &GC570D_SPLITTER_BUS,
            0x70,
            0x13,
            Some(&mut detail13),
            Some(&mut last_irq),
            Some(&mut last_status),
        );
        if ret == 0 && (detail13 & 0x10) != 0 {
            if (aux03_port1 & 0x01) != 0 && !preserve_hotplug {
                let mut pclk1 = dev.splitter_pclk[1].load(Ordering::SeqCst);
                let mut vclk1 = dev.splitter_vclk[1].load(Ordering::SeqCst);
                let _ = scdt_channel_setup(dev, 1, &mut pclk1, &mut vclk1);
                dev.splitter_pclk[1].store(pclk1, Ordering::SeqCst);
                dev.splitter_vclk[1].store(vclk1, Ordering::SeqCst);
                stable_mask |= 0x02;
            }
            if target_port == 2 {
                let mut pclk2 = dev.splitter_pclk[2].load(Ordering::SeqCst);
                let mut vclk2 = dev.splitter_vclk[2].load(Ordering::SeqCst);
                let _ = scdt_channel_setup(dev, 2, &mut pclk2, &mut vclk2);
                dev.splitter_pclk[2].store(pclk2, Ordering::SeqCst);
                dev.splitter_vclk[2].store(vclk2, Ordering::SeqCst);
            }
            stable_mask |= 1 << target_port;
        }

        dev.splitter_main_timer_serviced
            .store(false, Ordering::SeqCst);
        dev.splitter_channel_active_mask
            .fetch_or(1 << target_port, Ordering::SeqCst);
        if (aux03_port1 & 0x01) != 0 {
            dev.splitter_channel_active_mask
                .fetch_or(0x02, Ordering::SeqCst);
        }
        if stable_mask != 0 {
            dev.splitter_video_stable_pending
                .store(true, Ordering::SeqCst);
            dev.splitter_video_stable_mask
                .fetch_or(stable_mask, Ordering::SeqCst);
        }

        dev_info(
            dev.dev_name(),
            &format!(
                "VideoSplitter port-{} connect completed: policy={} preserve_hotplug={} main05={:02x} irq={:02x}/{:02x}/{:02x}/{:02x}/{:02x} port1_03={:02x} port2_03={:02x} rxsense03={:02x} final main05={:02x} verify={:02x}/{:02x}/{:02x}/{:02x}/{:02x}/{:02x} worker_pending={}",
                target_port,
                if bridge_default { "preserve" } else { "renegotiate" },
                if preserve_hotplug { "yes" } else { "no" },
                main_snapshot,
                irq_values[0],
                irq_values[1],
                irq_values[2],
                irq_values[3],
                irq_values[4],
                aux03_port1,
                aux03_hpd,
                aux03_rxsense,
                final_main05,
                verify[0],
                verify[1],
                verify[2],
                verify[3],
                verify[4],
                verify[5],
                if stable_mask != 0 { "yes" } else { "no" }
            ),
        );
        return 0;
    }

    dev_err(
        dev.dev_name(),
        &format!(
            "VideoSplitter port-{} connect failed at {}: {} policy={} main05={:02x} irq={:02x}/{:02x}/{:02x}/{:02x}/{:02x} port1_03={:02x} port2_03={:02x} rxsense03={:02x} irq_status=0x{:08x} status=0x{:08x}",
            target_port,
            stage,
            ret,
            if bridge_default { "preserve" } else { "renegotiate" },
            main_snapshot,
            irq_values[0],
            irq_values[1],
            irq_values[2],
            irq_values[3],
            irq_values[4],
            aux03_port1,
            aux03_hpd,
            aux03_rxsense,
            last_irq,
            last_status
        ),
    );
    ret
}

/// C `gc570d_splitter_channel_irq_on_mask` (gc570d-splitter.c:4795):
/// handle the downstream channel IRQ10 bits 0 (HPD), 1 (RxSense) and 7
/// (Video Stable On) for the ports selected by `requested_mask`.
pub fn channel_irq_on_mask(dev: &Gc570dDev, requested_mask: u8) -> i32 {
    const POWER_UP: [(u8, u8, u8); 8] = [
        (0xc1, 0xf0, 0x80),
        (0x86, 0x08, 0x08),
        (0x84, 0xe0, 0x00),
        (0x88, 0x03, 0x01),
        (0x84, 0x80, 0x80),
        (0x02, 0x01, 0x00),
        (0x19, 0x07, 0x07),
        (0xaf, 0xff, 0x00),
    ];
    const VERIFY_REGS: [u8; 6] = [0x03, 0xc1, 0x86, 0x84, 0x88, 0x19];
    let mut irq_values = [[0u8; 5]; 2];
    let mut verify = [[0u8; 6]; 2];
    let mut main_snapshot: u8 = 0;
    let mut active_mask: u8 = 0;
    let mut stable_mask: u8 = 0;
    let mut final_main05: u8 = 0;
    let mut last_irq: u32 = 0;
    let mut last_status: u32 = 0;
    let mut stage: &str = "read-channel-irq";
    let mut ret: i32;

    'out: {
        ret = i2c_read8(
            dev,
            &GC570D_SPLITTER_BUS,
            0x58,
            0x05,
            Some(&mut main_snapshot),
            Some(&mut last_irq),
            Some(&mut last_status),
        );
        if ret != 0 {
            break 'out;
        }
        active_mask = main_snapshot & requested_mask & 0x06;
        if active_mask == 0 {
            ret = -libc::ENODATA;
            break 'out;
        }

        // Snapshot every downstream IRQ before changing either channel.
        for port in 1..3u8 {
            let index = (port - 1) as usize;
            let slave = 0x68 + 2 * port;
            for (i, slot) in irq_values[index].iter_mut().enumerate() {
                ret = i2c_read8(
                    dev,
                    &GC570D_SPLITTER_BUS,
                    slave,
                    0x10 + i as u8,
                    Some(slot),
                    Some(&mut last_irq),
                    Some(&mut last_status),
                );
                if ret != 0 {
                    break 'out;
                }
            }
        }

        for port in 1..3u8 {
            let index = (port - 1) as usize;
            let slave = 0x68 + 2 * port;

            if (active_mask & (1 << port)) == 0 {
                continue;
            }
            if irq_values[index].iter().all(|&v| v == 0) {
                continue;
            }
            if (irq_values[index][0] & 0x03) == 0
                || (irq_values[index][0] & !0x83u8) != 0
                || irq_values[index][1] != 0
                || irq_values[index][2] != 0
                || irq_values[index][3] != 0
                || irq_values[index][4] != 0
            {
                ret = -libc::ENODATA;
                break 'out;
            }
            if (irq_values[index][0] & 0x80) != 0 {
                stable_mask |= 1 << port;
            }

            stage = "ack-channel-irq";
            for (i, v) in irq_values[index].iter().enumerate() {
                ret = i2c_write8(dev, &GC570D_SPLITTER_BUS, slave, 0x10 + i as u8, *v);
                if ret != 0 {
                    break 'out;
                }
            }

            stage = "validate-channel-presence";
            ret = i2c_read8(
                dev,
                &GC570D_SPLITTER_BUS,
                slave,
                0x03,
                Some(&mut verify[index][0]),
                Some(&mut last_irq),
                Some(&mut last_status),
            );
            if ret != 0 {
                break 'out;
            }
            if (verify[index][0] & 0x03) != 0x03 {
                ret = -libc::ENOLINK;
                break 'out;
            }

            // Current RxSense-ON branch: reset the baseline transmitter,
            // then apply the official driver power-up table.
            stage = "channel-power-down";
            ret = aux_power_down(dev, port);
            if ret != 0 {
                break 'out;
            }
            stage = "channel-main-enable";
            ret = splitter_update8(dev, 0x58, 0x08, 1 << port, 1 << port);
            if ret != 0 {
                break 'out;
            }
            for (reg, mask, value) in POWER_UP.iter() {
                stage = "channel-power-up";
                ret = aux_update8(dev, port, *reg, *mask, *value);
                if ret != 0 {
                    break 'out;
                }
            }

            stage = "reassert-upstream-hpd";
            ret = hpd_high(dev);
            if ret != 0 {
                break 'out;
            }
        }

        msleep(100);
        stage = "verify";
        for port in 1..3u8 {
            let index = (port - 1) as usize;
            let slave = 0x68 + 2 * port;

            if (active_mask & (1 << port)) == 0 {
                continue;
            }
            for i in 0..VERIFY_REGS.len() {
                ret = i2c_read8(
                    dev,
                    &GC570D_SPLITTER_BUS,
                    slave,
                    VERIFY_REGS[i],
                    Some(&mut verify[index][i]),
                    Some(&mut last_irq),
                    Some(&mut last_status),
                );
                if ret != 0 {
                    break 'out;
                }
            }
            if (verify[index][2] & 0x08) == 0
                || (verify[index][3] & 0xe0) != 0x80
                || (verify[index][4] & 0x03) != 0x01
                || (verify[index][5] & 0x07) != 0x07
            {
                ret = -libc::EILSEQ;
                break 'out;
            }
        }
        ret = i2c_read8(
            dev,
            &GC570D_SPLITTER_BUS,
            0x58,
            0x05,
            Some(&mut final_main05),
            Some(&mut last_irq),
            Some(&mut last_status),
        );
        if ret != 0 {
            break 'out;
        }

        dev_info(
            dev.dev_name(),
            &format!(
                "VideoSplitter downstream channel IRQs handled: main05={:02x} active={:02x} stable={:02x} irq1={:02x}/{:02x}/{:02x}/{:02x}/{:02x} irq2={:02x}/{:02x}/{:02x}/{:02x}/{:02x} final main05={:02x} ch1={:02x}/{:02x}/{:02x}/{:02x}/{:02x}/{:02x} ch2={:02x}/{:02x}/{:02x}/{:02x}/{:02x}/{:02x} worker_pending={}",
                main_snapshot,
                active_mask,
                stable_mask,
                irq_values[0][0],
                irq_values[0][1],
                irq_values[0][2],
                irq_values[0][3],
                irq_values[0][4],
                irq_values[1][0],
                irq_values[1][1],
                irq_values[1][2],
                irq_values[1][3],
                irq_values[1][4],
                final_main05,
                verify[0][0],
                verify[0][1],
                verify[0][2],
                verify[0][3],
                verify[0][4],
                verify[0][5],
                verify[1][0],
                verify[1][1],
                verify[1][2],
                verify[1][3],
                verify[1][4],
                verify[1][5],
                if stable_mask != 0 { "yes" } else { "no" }
            ),
        );
        dev.splitter_main_timer_serviced
            .store(false, Ordering::SeqCst);
        dev.splitter_channel_active_mask
            .store(active_mask, Ordering::SeqCst);
        dev.splitter_video_stable_pending
            .store(stable_mask != 0, Ordering::SeqCst);
        dev.splitter_video_stable_mask
            .store(stable_mask, Ordering::SeqCst);
        dev.splitter_worker_completed_mask
            .store(0, Ordering::SeqCst);
        return 0;
    }

    dev_err(
        dev.dev_name(),
        &format!(
            "VideoSplitter downstream channel IRQ handling failed at {}: {} main05={:02x} active={:02x} irq1={:02x}/{:02x}/{:02x}/{:02x}/{:02x} irq2={:02x}/{:02x}/{:02x}/{:02x}/{:02x}",
            stage,
            ret,
            main_snapshot,
            active_mask,
            irq_values[0][0],
            irq_values[0][1],
            irq_values[0][2],
            irq_values[0][3],
            irq_values[0][4],
            irq_values[1][0],
            irq_values[1][1],
            irq_values[1][2],
            irq_values[1][3],
            irq_values[1][4]
        ),
    );
    ret
}

/// C `gc570d_splitter_channel_irq_on` (gc570d-splitter.c:4975).
pub fn channel_irq_on(dev: &Gc570dDev) -> i32 {
    channel_irq_on_mask(dev, 0x06)
}

/// C `gc570d_splitter_channel1_irq_on` (gc570d-splitter.c:4980).
pub fn channel1_irq_on(dev: &Gc570dDev) -> i32 {
    channel_irq_on_mask(dev, 0x02)
}

/// C `gc570d_splitter_main_timer_irq` (gc570d-splitter.c:5055): handle
/// the main-timer IRQ snapshot (main05/06/07), acknowledge the page-1
/// IRQ registers, and run the timer-1 main/receiver sequences.
pub fn main_timer_irq(dev: &Gc570dDev) -> i32 {
    const PAGE1_REGS: [u8; 3] = [0x21, 0x22, 0x23];
    let mut page1_values = [0u8; 3];
    let mut main05: u8 = 0;
    let mut main06: u8 = 0;
    let mut main07: u8 = 0;
    let mut page: u8 = 0;
    let mut final05: u8 = 0;
    let mut final06: u8 = 0;
    let mut final07: u8 = 0;
    let mut detail13: u8 = 0;
    let mut detail14: u8 = 0;
    let mut detail_e5: u8 = 0;
    let mut last_irq: u32 = 0;
    let mut last_status: u32 = 0;
    let mut stage: &str = "read-main-status";
    let mut ret: i32;

    'out: {
        ret = i2c_read8(
            dev,
            &GC570D_SPLITTER_BUS,
            0x58,
            0x05,
            Some(&mut main05),
            Some(&mut last_irq),
            Some(&mut last_status),
        );
        if ret != 0 {
            break 'out;
        }
        ret = i2c_read8(
            dev,
            &GC570D_SPLITTER_BUS,
            0x58,
            0x06,
            Some(&mut main06),
            Some(&mut last_irq),
            Some(&mut last_status),
        );
        if ret != 0 {
            break 'out;
        }
        ret = i2c_read8(
            dev,
            &GC570D_SPLITTER_BUS,
            0x58,
            0x07,
            Some(&mut main07),
            Some(&mut last_irq),
            Some(&mut last_status),
        );
        if ret != 0 {
            break 'out;
        }
        if (main05 & 0x60) == 0 || main06 != 0 || (main07 & 0x30) == 0 || (main07 & !0x30u8) != 0 {
            ret = -libc::ENODATA;
            break 'out;
        }

        stage = "ack-main-irq";
        ret = i2c_write8(dev, &GC570D_SPLITTER_BUS, 0x58, 0x06, main06);
        if ret != 0 {
            break 'out;
        }
        ret = i2c_write8(dev, &GC570D_SPLITTER_BUS, 0x58, 0x07, main07);
        if ret != 0 {
            break 'out;
        }

        stage = "read-page";
        ret = i2c_read8(
            dev,
            &GC570D_SPLITTER_BUS,
            0x58,
            0x0f,
            Some(&mut page),
            Some(&mut last_irq),
            Some(&mut last_status),
        );
        if ret != 0 {
            break 'out;
        }
        stage = "ack-page1-irq";
        ret = i2c_write8(dev, &GC570D_SPLITTER_BUS, 0x58, 0x0f, page | 0x01);
        if ret != 0 {
            break 'out;
        }
        for i in 0..PAGE1_REGS.len() {
            ret = i2c_read8(
                dev,
                &GC570D_SPLITTER_BUS,
                0x58,
                PAGE1_REGS[i],
                Some(&mut page1_values[i]),
                Some(&mut last_irq),
                Some(&mut last_status),
            );
            if ret != 0 {
                break;
            }
            ret = i2c_write8(
                dev,
                &GC570D_SPLITTER_BUS,
                0x58,
                PAGE1_REGS[i],
                page1_values[i],
            );
            if ret != 0 {
                break;
            }
        }
        let restore_ret = i2c_write8(dev, &GC570D_SPLITTER_BUS, 0x58, 0x0f, page);
        if ret == 0 {
            ret = restore_ret;
        }
        if ret != 0 {
            break 'out;
        }

        // reg07 bit 4 is the official driver's timer-0 tick; bit 5 is
        // the timer-1 tick handled below.
        if (main07 & 0x20) != 0 {
            stage = "timer-1-status";
            ret = i2c_read8(
                dev,
                &GC570D_SPLITTER_BUS,
                0x70,
                0x14,
                Some(&mut detail14),
                Some(&mut last_irq),
                Some(&mut last_status),
            );
            if ret != 0 {
                break 'out;
            }
            ret = i2c_read8(
                dev,
                &GC570D_SPLITTER_BUS,
                0x70,
                0x13,
                Some(&mut detail13),
                Some(&mut last_irq),
                Some(&mut last_status),
            );
            if ret != 0 {
                break 'out;
            }

            if (detail14 & 0x38) == 0 && (detail13 & 0x10) != 0 {
                stage = "timer-1-main-sequence";
                ret = splitter_update8(dev, 0x58, 0x1a, 0x02, 0x00);
                if ret != 0 {
                    break 'out;
                }
                ret = splitter_update8(dev, 0x58, 0x19, 0x20, 0x00);
                if ret != 0 {
                    break 'out;
                }
                ret = i2c_write8(dev, &GC570D_SPLITTER_BUS, 0x58, 0x1d, 0x81);
                if ret != 0 {
                    break 'out;
                }
                ret = splitter_update8(dev, 0x58, 0x19, 0x20, 0x20);
                if ret != 0 {
                    break 'out;
                }
                ret = i2c_write8(dev, &GC570D_SPLITTER_BUS, 0x58, 0x07, 0xff);
                if ret != 0 {
                    break 'out;
                }
                ret = splitter_update8(dev, 0x58, 0x1a, 0x02, 0x02);
                if ret != 0 {
                    break 'out;
                }

                stage = "timer-1-receiver-sequence";
                ret = splitter_update8(dev, 0x70, 0x0f, 0x03, 0x03);
                if ret != 0 {
                    break 'out;
                }
                ret = i2c_read8(
                    dev,
                    &GC570D_SPLITTER_BUS,
                    0x70,
                    0xe5,
                    Some(&mut detail_e5),
                    Some(&mut last_irq),
                    Some(&mut last_status),
                );
                if ret != 0 {
                    break 'out;
                }
                ret = splitter_update8(
                    dev,
                    0x70,
                    0xe5,
                    0x0c,
                    if (detail_e5 & 0x0c) != 0 { 0x00 } else { 0x0c },
                );
                if ret != 0 {
                    break 'out;
                }
                ret = splitter_update8(dev, 0x70, 0xe5, 0x10, 0x10);
                if ret != 0 {
                    break 'out;
                }
                ret = splitter_update8(dev, 0x70, 0x0f, 0x03, 0x00);
                if ret != 0 {
                    break 'out;
                }
            }
        }

        msleep(20);
        stage = "verify";
        ret = i2c_read8(
            dev,
            &GC570D_SPLITTER_BUS,
            0x58,
            0x05,
            Some(&mut final05),
            Some(&mut last_irq),
            Some(&mut last_status),
        );
        if ret != 0 {
            break 'out;
        }
        ret = i2c_read8(
            dev,
            &GC570D_SPLITTER_BUS,
            0x58,
            0x06,
            Some(&mut final06),
            Some(&mut last_irq),
            Some(&mut last_status),
        );
        if ret != 0 {
            break 'out;
        }
        ret = i2c_read8(
            dev,
            &GC570D_SPLITTER_BUS,
            0x58,
            0x07,
            Some(&mut final07),
            Some(&mut last_irq),
            Some(&mut last_status),
        );
        if ret != 0 {
            break 'out;
        }
        if final06 != 0 {
            ret = -libc::EILSEQ;
            break 'out;
        }
        if !dev.splitter_main_timer_serviced.load(Ordering::SeqCst) {
            dev_info(
                dev.dev_name(),
                &format!(
                    "VideoSplitter main timer IRQs handled: main={:02x}/{:02x}/{:02x} page1={:02x}/{:02x}/{:02x} detail13={:02x} detail14={:02x} e5={:02x} final={:02x}/{:02x}/{:02x}",
                    main05,
                    main06,
                    main07,
                    page1_values[0],
                    page1_values[1],
                    page1_values[2],
                    detail13,
                    detail14,
                    detail_e5,
                    final05,
                    final06,
                    final07
                ),
            );
        }
        dev.splitter_main_timer_serviced
            .store(true, Ordering::SeqCst);
        return 0;
    }

    let _ = splitter_update8(dev, 0x70, 0x0f, 0x03, 0x00);
    dev_err(
        dev.dev_name(),
        &format!(
            "VideoSplitter main timer IRQ handling failed at {}: {} main={:02x}/{:02x}/{:02x} page1={:02x}/{:02x}/{:02x}",
            stage,
            ret,
            main05,
            main06,
            main07,
            page1_values[0],
            page1_values[1],
            page1_values[2]
        ),
    );
    ret
}

/// C `gc570d_splitter_channel_video_stable_irq`
/// (gc570d-splitter.c:5267): dispatch the downstream Video-Stable-On
/// IRQ10 bit 7 snapshots, acknowledge them, and arm the output worker on
/// the first stable 0->1 transition of the required port.
pub fn channel_video_stable_irq(dev: &Gc570dDev) -> i32 {
    let mut irq_values = [[0u8; 5]; 2];
    let mut final_irq = [[0u8; 5]; 2];
    let mut aux03 = [0u8; 2];
    let mut main05: u8 = 0;
    let mut active_mask: u8 = 0;
    let mut detail13: u8 = 0;
    let mut final_main05: u8 = 0;
    let mut stable_mask: u8 = 0;
    let mut acked_mask: u8 = 0;
    let mut last_irq: u32 = 0;
    let mut last_status: u32 = 0;
    let timer_serviced = dev.splitter_main_timer_serviced.load(Ordering::SeqCst);
    let mut stage: &str = "read-main-status";
    let mut ret: i32;

    'out: {
        ret = i2c_read8(
            dev,
            &GC570D_SPLITTER_BUS,
            0x58,
            0x05,
            Some(&mut main05),
            Some(&mut last_irq),
            Some(&mut last_status),
        );
        if ret != 0 {
            break 'out;
        }
        active_mask = main05 & 0x06;
        if active_mask == 0 {
            ret = -libc::ENODATA;
            break 'out;
        }

        stage = "read-receiver-stability";
        ret = i2c_read8(
            dev,
            &GC570D_SPLITTER_BUS,
            0x70,
            0x13,
            Some(&mut detail13),
            Some(&mut last_irq),
            Some(&mut last_status),
        );
        if ret != 0 {
            break 'out;
        }
        if (detail13 & 0x10) == 0 {
            ret = -libc::ENOLINK;
            break 'out;
        }

        stage = "read-channel-irq";
        for port in 1..3u8 {
            let index = (port - 1) as usize;
            let slave = 0x68 + 2 * port;

            for (i, slot) in irq_values[index].iter_mut().enumerate() {
                ret = i2c_read8(
                    dev,
                    &GC570D_SPLITTER_BUS,
                    slave,
                    0x10 + i as u8,
                    Some(slot),
                    Some(&mut last_irq),
                    Some(&mut last_status),
                );
                if ret != 0 {
                    break 'out;
                }
            }
            if (active_mask & (1 << port)) == 0 {
                continue;
            }
            if irq_values[index].iter().all(|&v| v == 0) {
                continue;
            }
            if (irq_values[index][0] & !0x83u8) != 0
                || (irq_values[index][1] & !0x07u8) != 0
                || irq_values[index][2] != 0
                || irq_values[index][3] != 0
                || irq_values[index][4] != 0
            {
                ret = -libc::ENODATA;
                break 'out;
            }
            if port == 2
                && (irq_values[index][0] & 0x03) != 0
                && (dev.splitter_channel_active_mask.load(Ordering::SeqCst) & 0x04) == 0
            {
                continue;
            }
            acked_mask |= 1 << port;
            if (irq_values[index][0] & 0x80) == 0 {
                continue;
            }
            ret = i2c_read8(
                dev,
                &GC570D_SPLITTER_BUS,
                slave,
                0x03,
                Some(&mut aux03[index]),
                Some(&mut last_irq),
                Some(&mut last_status),
            );
            if ret != 0 {
                break 'out;
            }
            if (aux03[index] & 0x85) != 0x85 {
                continue;
            }
            stable_mask |= 1 << port;
        }

        // Common W1C prefix of the official driver.
        stage = "ack-video-stable-irq";
        for port in 1..3u8 {
            let index = (port - 1) as usize;
            let slave = 0x68 + 2 * port;

            if (acked_mask & (1 << port)) == 0 {
                continue;
            }
            for (i, v) in irq_values[index].iter().enumerate() {
                ret = i2c_write8(dev, &GC570D_SPLITTER_BUS, slave, 0x10 + i as u8, *v);
                if ret != 0 {
                    break 'out;
                }
            }
        }

        msleep(20);
        stage = "verify";
        for port in 1..3u8 {
            let index = (port - 1) as usize;
            let slave = 0x68 + 2 * port;

            if (acked_mask & (1 << port)) == 0 {
                continue;
            }
            for (i, slot) in final_irq[index].iter_mut().enumerate() {
                ret = i2c_read8(
                    dev,
                    &GC570D_SPLITTER_BUS,
                    slave,
                    0x10 + i as u8,
                    Some(slot),
                    Some(&mut last_irq),
                    Some(&mut last_status),
                );
                if ret != 0 {
                    break 'out;
                }
            }
            if (final_irq[index][0] & !0x83u8) != 0
                || (final_irq[index][1] & !0x07u8) != 0
                || final_irq[index][2] != 0
                || final_irq[index][3] != 0
                || final_irq[index][4] != 0
            {
                ret = -libc::EILSEQ;
                break 'out;
            }
            if final_irq[index][0] != 0 || final_irq[index][1] != 0 {
                for (i, v) in final_irq[index][..2].iter().enumerate() {
                    if *v == 0 {
                        continue;
                    }
                    ret = i2c_write8(dev, &GC570D_SPLITTER_BUS, slave, 0x10 + i as u8, *v);
                    if ret != 0 {
                        break 'out;
                    }
                }
                if (final_irq[index][0] & 0x80) != 0 {
                    ret = i2c_read8(
                        dev,
                        &GC570D_SPLITTER_BUS,
                        slave,
                        0x03,
                        Some(&mut aux03[index]),
                        Some(&mut last_irq),
                        Some(&mut last_status),
                    );
                    if ret != 0 {
                        break 'out;
                    }
                    if (aux03[index] & 0x85) == 0x85 {
                        stable_mask |= 1 << port;
                    }
                }
            }
        }
        ret = i2c_read8(
            dev,
            &GC570D_SPLITTER_BUS,
            0x58,
            0x05,
            Some(&mut final_main05),
            Some(&mut last_irq),
            Some(&mut last_status),
        );
        if ret != 0 {
            break 'out;
        }
        // Only require the ports actually acknowledged by this pass to
        // have cleared; a later port-2 stable interrupt is left for the
        // next dispatcher pass.
        if (final_main05 & acked_mask) != 0 {
            ret = -libc::EAGAIN;
            break 'out;
        }
        {
            let mut p1_03: u8 = 0;
            if i2c_read8(
                dev,
                &GC570D_SPLITTER_BUS,
                0x6a,
                0x03,
                Some(&mut p1_03),
                Some(&mut last_irq),
                Some(&mut last_status),
            ) == 0
                && (p1_03 & 0x85) == 0x85
            {
                stable_mask |= 0x02;
            }
        }
        let new_stable_mask = stable_mask & !dev.splitter_video_stable_mask.load(Ordering::SeqCst);
        if new_stable_mask != 0 {
            dev.splitter_video_stable_pending
                .store(true, Ordering::SeqCst);
            dev.splitter_video_stable_mask
                .fetch_or(new_stable_mask, Ordering::SeqCst);
        }
        // Wait for port 2 when a downstream monitor is present on port
        // 2; otherwise arm on port 1 for standalone capture.
        {
            let mut port2_present: u8 = 0;
            let mut required_bit: u8 = 0x02;

            if i2c_read8(
                dev,
                &GC570D_SPLITTER_BUS,
                0x6c,
                0x03,
                Some(&mut port2_present),
                Some(&mut last_irq),
                Some(&mut last_status),
            ) == 0
                && (port2_present & 0x03) == 0x03
            {
                required_bit = 0x04;
            }

            if (new_stable_mask & required_bit) == 0 {
                dev.splitter_main_timer_serviced
                    .store(false, Ordering::SeqCst);
                if (stable_mask & required_bit) != 0
                    || (dev.splitter_video_stable_mask.load(Ordering::SeqCst) & required_bit) != 0
                {
                    dev_dbg(
                        dev.dev_name(),
                        &format!(
                            "VideoSplitter repeated Video Stable IRQ (mask={:02x}) acknowledged without rearming worker",
                            stable_mask
                        ),
                    );
                    return -libc::EALREADY;
                }
                stage = "await-video-stable";
                ret = -libc::EAGAIN;
                break 'out;
            }
        }
        dev.splitter_main_timer_serviced
            .store(false, Ordering::SeqCst);

        dev_info(
            dev.dev_name(),
            &format!(
                "VideoSplitter Video Stable On IRQ handled: main05={:02x} active={:02x} stable={:02x} timer_serviced={} detail13={:02x} aux03={:02x}/{:02x} irq1={:02x}/{:02x}/{:02x}/{:02x}/{:02x} irq2={:02x}/{:02x}/{:02x}/{:02x}/{:02x} final main05={:02x} worker_pending=yes",
                main05,
                active_mask,
                stable_mask,
                if timer_serviced { "yes" } else { "no" },
                detail13,
                aux03[0],
                aux03[1],
                irq_values[0][0],
                irq_values[0][1],
                irq_values[0][2],
                irq_values[0][3],
                irq_values[0][4],
                irq_values[1][0],
                irq_values[1][1],
                irq_values[1][2],
                irq_values[1][3],
                irq_values[1][4],
                final_main05
            ),
        );
        return 0;
    }

    if ret == -libc::ENOLINK
        || ret == -libc::ENODATA
        || ret == -libc::EAGAIN
        || ret == -libc::EALREADY
    {
        dev_dbg(
            dev.dev_name(),
            &format!(
                "VideoSplitter Video Stable On IRQ deferred at {}: {} main05={:02x} active={:02x} timer_serviced={} detail13={:02x} aux03={:02x}/{:02x} irq1={:02x}/{:02x}/{:02x}/{:02x}/{:02x} irq2={:02x}/{:02x}/{:02x}/{:02x}/{:02x}",
                stage,
                ret,
                main05,
                active_mask,
                if dev.splitter_main_timer_serviced.load(Ordering::SeqCst) {
                    "yes"
                } else {
                    "no"
                },
                detail13,
                aux03[0],
                aux03[1],
                irq_values[0][0],
                irq_values[0][1],
                irq_values[0][2],
                irq_values[0][3],
                irq_values[0][4],
                irq_values[1][0],
                irq_values[1][1],
                irq_values[1][2],
                irq_values[1][3],
                irq_values[1][4]
            ),
        );
    } else {
        dev_warn_ratelimited(
            dev.dev_name(),
            &format!(
                "VideoSplitter Video Stable On IRQ failed at {}: {} main05={:02x} active={:02x} timer_serviced={} detail13={:02x} aux03={:02x}/{:02x} irq1={:02x}/{:02x}/{:02x}/{:02x}/{:02x} irq2={:02x}/{:02x}/{:02x}/{:02x}/{:02x}",
                stage,
                ret,
                main05,
                active_mask,
                if dev.splitter_main_timer_serviced.load(Ordering::SeqCst) {
                    "yes"
                } else {
                    "no"
                },
                detail13,
                aux03[0],
                aux03[1],
                irq_values[0][0],
                irq_values[0][1],
                irq_values[0][2],
                irq_values[0][3],
                irq_values[0][4],
                irq_values[1][0],
                irq_values[1][1],
                irq_values[1][2],
                irq_values[1][3],
                irq_values[1][4]
            ),
        );
    }
    ret
}

/* ------------------------------------------------------------------ */
/* Splitter stable worker: probe / AVI-CSC / link / SCDC / output      */
/* (gc570d-splitter.c:5562-6800)                                       */
/* ------------------------------------------------------------------ */

/// C `gc570d_splitter_stable_worker_probe` (gc570d-splitter.c:5562):
/// read-only diagnostic probe of the live worker inputs for the
/// selected stable port. Performs no output writes.
pub fn stable_worker_probe(dev: &Gc570dDev) -> i32 {
    const DETAIL_REGS: [u8; 6] = [0x13, 0x14, 0x19, 0x9d, 0x9e, 0x98];
    const BANK2_REGS: [u8; 3] = [0x15, 0x16, 0x17];
    const AUX_REGS: [u8; 8] = [0x03, 0x06, 0x07, 0x18, 0x83, 0x84, 0x85, 0xc0];
    const COLOR_NAMES: [&str; 4] = ["RGB444", "YCbCr422", "YCbCr444", "YCbCr420"];
    let mut detail = [0u8; 6];
    let mut bank2 = [0u8; 3];
    let mut aux = [0u8; 8];
    let mut live_aux03 = [0u8; 2];
    let mut main05: u8 = 0;
    let mut main07: u8 = 0;
    let mut port: u8 = 0;
    let mut live_mask: u8 = 0;
    let mut clock_measured = false;
    let mut probe_pclk: u32;
    let mut probe_vclk: u32;
    let mut clock_sample = SplitterClockSample::default();
    let mut rx_timing = SplitterRxTiming::default();
    let mut last_irq: u32 = 0;
    let mut last_status: u32 = 0;
    let mut stage: &str = "read-live-channel-state";
    let mut ret: i32;

    'out: {
        for port in 1..3u8 {
            ret = i2c_read8(
                dev,
                &GC570D_SPLITTER_BUS,
                0x68 + 2 * port,
                0x03,
                Some(&mut live_aux03[(port - 1) as usize]),
                Some(&mut last_irq),
                Some(&mut last_status),
            );
            if ret != 0 {
                break 'out;
            }
            if (live_aux03[(port - 1) as usize] & 0x85) == 0x85 {
                live_mask |= 1 << port;
            }
        }

        stage = "validate-live-worker";
        if live_mask == 0 {
            ret = -libc::ENODATA;
            break 'out;
        }
        let selected_mask = if (live_mask & 0x04) != 0 { 0x04 } else { 0x02 };
        if dev.splitter_video_stable_pending.load(Ordering::SeqCst)
            && (dev.splitter_video_stable_mask.load(Ordering::SeqCst) & selected_mask) == 0
        {
            ret = -libc::ESTALE;
            break 'out;
        }
        port = 3;
        for p in 1..3u8 {
            if (selected_mask & (1 << p)) != 0 {
                port = p;
                break;
            }
        }
        if port >= 3 {
            ret = -libc::ENODATA;
            break 'out;
        }

        stage = "read-main-status";
        ret = i2c_read8(
            dev,
            &GC570D_SPLITTER_BUS,
            0x58,
            0x05,
            Some(&mut main05),
            Some(&mut last_irq),
            Some(&mut last_status),
        );
        if ret != 0 {
            break 'out;
        }
        ret = i2c_read8(
            dev,
            &GC570D_SPLITTER_BUS,
            0x58,
            0x07,
            Some(&mut main07),
            Some(&mut last_irq),
            Some(&mut last_status),
        );
        if ret != 0 {
            break 'out;
        }

        stage = "read-receiver-bank0";
        for i in 0..DETAIL_REGS.len() {
            ret = i2c_read8(
                dev,
                &GC570D_SPLITTER_BUS,
                0x70,
                DETAIL_REGS[i],
                Some(&mut detail[i]),
                Some(&mut last_irq),
                Some(&mut last_status),
            );
            if ret != 0 {
                break 'out;
            }
        }
        if (detail[0] & 0x11) != 0x11 || (detail[2] & 0x80) == 0 {
            stage = "validate-live-receiver";
            ret = -libc::ENOLINK;
            break 'out;
        }

        stage = "select-receiver-bank2";
        ret = splitter_update8(dev, 0x70, 0x0f, 0x03, 0x02);
        if ret != 0 {
            break 'out;
        }
        stage = "read-receiver-bank2";
        for i in 0..BANK2_REGS.len() {
            ret = i2c_read8(
                dev,
                &GC570D_SPLITTER_BUS,
                0x70,
                BANK2_REGS[i],
                Some(&mut bank2[i]),
                Some(&mut last_irq),
                Some(&mut last_status),
            );
            if ret != 0 {
                // restore_bank:
                let cleanup_ret = splitter_update8(dev, 0x70, 0x0f, 0x03, 0x00);
                if ret == 0 {
                    ret = cleanup_ret;
                }
                break 'out;
            }
        }
        stage = "restore-receiver-bank0";
        ret = splitter_update8(dev, 0x70, 0x0f, 0x03, 0x00);
        if ret != 0 {
            break 'out;
        }

        let clock_cached = dev.splitter_vclk[port as usize].load(Ordering::SeqCst) != 0;
        probe_pclk = dev.splitter_pclk[port as usize].load(Ordering::SeqCst);
        probe_vclk = dev.splitter_vclk[port as usize].load(Ordering::SeqCst);
        if !clock_cached {
            stage = "measure-bridge-clock";
            ret = measure_channel_clock(
                dev,
                port,
                &mut probe_pclk,
                &mut probe_vclk,
                Some(&mut clock_sample),
            );
            if ret != 0 {
                break 'out;
            }
            clock_measured = true;
        }

        stage = "read-channel-inputs";
        for i in 0..AUX_REGS.len() {
            ret = i2c_read8(
                dev,
                &GC570D_SPLITTER_BUS,
                0x68 + 2 * port,
                AUX_REGS[i],
                Some(&mut aux[i]),
                Some(&mut last_irq),
                Some(&mut last_status),
            );
            if ret != 0 {
                break 'out;
            }
        }

        let color = (bank2[0] >> 5) & 0x03;
        let depth_code = (detail[5] >> 4) & 0x03;
        let timing_code = (((detail[4] & 0x3f) as u16) << 8) | detail[3] as u16;
        stage = "measure-receiver-timing";
        ret = measure_rx_timing(dev, color, &mut rx_timing);
        if ret != 0 {
            break 'out;
        }
        let vclk_band = if probe_vclk == 0 {
            "zero-invalid"
        } else if probe_vclk < 150001 {
            "lt150001"
        } else if probe_vclk < 310001 {
            "150001-310000"
        } else if probe_vclk < 375001 {
            "310001-375000"
        } else if probe_vclk <= 620999 {
            "375001-620999"
        } else {
            "invalid-over620999"
        };
        dev_info(
            dev.dev_name(),
            &format!(
                "VideoSplitter stable worker inputs: port={} pending={} pending_mask={:02x} live_mask={:02x} live_aux03={:02x}/{:02x} main={:02x}/{:02x} detail13={:02x} detail14={:02x} detail19={:02x} detail9d={:02x} detail9e={:02x} detail98={:02x} bank2_15={:02x} bank2_16={:02x} bank2_17={:02x} input_color={} bank2_15_low={} rx_hdmi_mode_bit={} depth_code={} timing_code={:04x} timing_signature={} rx_counter_sum={} rx_pixel_clock={} rx_tmds_clock={} rx_htotal={} rx_hactive={} rx_hfront={} rx_hsync={} rx_vtotal={} rx_vactive={} rx_vfront={} rx_vsync={} rx_frame_rate={} rx_interlaced={} rx_tmds_over_bridge_guard={} clock_cached={} clock_measured={} counter_initial={} counter_sum={} counter_divider={} counter_divisor={} counter_depth={} pclk={} vclk={} vclk_band={} gt270mhz={} gt300mhz={} gt340mhz={} windows_vclk_guard_valid={} aux03={:02x} aux06={:02x} aux07={:02x} aux18={:02x} aux83={:02x} aux84={:02x} aux85={:02x} auxc0={:02x} measurement_writes_only=yes format_prerequisite_applied=no no_output_writes=yes",
                port,
                if dev.splitter_video_stable_pending.load(Ordering::SeqCst) { "yes" } else { "no" },
                dev.splitter_video_stable_mask.load(Ordering::SeqCst),
                live_mask,
                live_aux03[0],
                live_aux03[1],
                main05,
                main07,
                detail[0],
                detail[1],
                detail[2],
                detail[3],
                detail[4],
                detail[5],
                bank2[0],
                bank2[1],
                bank2[2],
                COLOR_NAMES[color as usize],
                bank2[0] & 0x1f,
                if (detail[0] & 0x02) != 0 { "yes" } else { "no" },
                depth_code,
                timing_code,
                if (timing_code.wrapping_sub(0x0f00) & 0xfeff) == 0 { "yes" } else { "no" },
                rx_timing.counter_sum,
                rx_timing.pixel_clock,
                rx_timing.tmds_clock,
                rx_timing.htotal,
                rx_timing.hactive,
                rx_timing.hfront,
                rx_timing.hsync,
                rx_timing.vtotal,
                rx_timing.vactive,
                rx_timing.vfront,
                rx_timing.vsync,
                rx_timing.frame_rate,
                if (rx_timing.flags & 0x01) != 0 { "yes" } else { "no" },
                if rx_timing.tmds_clock > 620999 { "yes" } else { "no" },
                if clock_cached { "yes" } else { "no" },
                if clock_measured { "yes" } else { "no" },
                clock_sample.initial_counter,
                clock_sample.counter_sum,
                clock_sample.divider,
                clock_sample.divisor,
                clock_sample.depth_code,
                probe_pclk,
                probe_vclk,
                vclk_band,
                if probe_vclk > 270000 { "yes" } else { "no" },
                if probe_vclk > 300000 { "yes" } else { "no" },
                if probe_vclk > 340000 { "yes" } else { "no" },
                if probe_vclk > 0 && probe_vclk <= 620999 { "yes" } else { "no" },
                aux[0],
                aux[1],
                aux[2],
                aux[3],
                aux[4],
                aux[5],
                aux[6],
                aux[7]
            ),
        );
        return 0;
    }

    dev_err(
        dev.dev_name(),
        &format!(
            "VideoSplitter stable worker input probe failed at {}: {} pending={} mask={:02x} live_mask={:02x} live_aux03={:02x}/{:02x} port={} irq=0x{:08x} status=0x{:08x}",
            stage,
            ret,
            if dev.splitter_video_stable_pending.load(Ordering::SeqCst) { "yes" } else { "no" },
            dev.splitter_video_stable_mask.load(Ordering::SeqCst),
            live_mask,
            live_aux03[0],
            live_aux03[1],
            port,
            last_irq,
            last_status
        ),
    );
    ret
}

/// C `gc570d_splitter_windows_avi_csc` (gc570d-splitter.c:5795):
/// propagate the receiver AVI color selector into the matching CSC
/// matrix path(s) and the packed main6b/main6c selectors.
pub fn windows_avi_csc(dev: &Gc570dDev, input_color_out: Option<&mut u8>) -> i32 {
    const RGB_PREAMBLE: [u8; 3] = [0x00, 0x80, 0x10];
    const YCBCR_PREAMBLE: [u8; 3] = [0x00, 0x00, 0x00];
    const RGB_MATRIX: [[u8; 18]; 2] = [
        [
            0xb2, 0x04, 0x65, 0x02, 0xe9, 0x00, 0x93, 0x3c, 0x18, 0x04, 0x55, 0x3f, 0x49, 0x3d,
            0x9f, 0x3e, 0x18, 0x04,
        ],
        [
            0xb8, 0x05, 0xb4, 0x01, 0x94, 0x00, 0x4a, 0x3c, 0x17, 0x04, 0x9f, 0x3f, 0xd9, 0x3c,
            0x10, 0x3f, 0x17, 0x04,
        ],
    ];
    const YCBCR_MATRIX: [[u8; 18]; 2] = [
        [
            0x00, 0x08, 0x6b, 0x3a, 0x50, 0x3d, 0x00, 0x08, 0xf5, 0x0a, 0x02, 0x00, 0x00, 0x08,
            0xfd, 0x3f, 0xda, 0x0d,
        ],
        [
            0x00, 0x08, 0x55, 0x3c, 0x88, 0x3e, 0x00, 0x08, 0x51, 0x0c, 0x00, 0x00, 0x00, 0x08,
            0x00, 0x00, 0x84, 0x0e,
        ],
    ];
    const COLOR_NAME: [&str; 4] = ["RGB444", "YCbCr422", "YCbCr444", "YCbCr420"];
    let mut bank2_15: u8 = 0;
    let mut bank2_16: u8 = 0;
    let mut detail14: u8 = 0;
    let mut last_irq: u32 = 0;
    let mut last_status: u32 = 0;
    let mut ret: i32;

    ret = splitter_update8(dev, 0x70, 0x0f, 0x03, 0x02);
    if ret != 0 {
        return ret;
    }
    ret = i2c_read8(
        dev,
        &GC570D_SPLITTER_BUS,
        0x70,
        0x15,
        Some(&mut bank2_15),
        Some(&mut last_irq),
        Some(&mut last_status),
    );
    if ret == 0 {
        ret = i2c_read8(
            dev,
            &GC570D_SPLITTER_BUS,
            0x70,
            0x16,
            Some(&mut bank2_16),
            Some(&mut last_irq),
            Some(&mut last_status),
        );
    }
    let cleanup_ret = splitter_update8(dev, 0x70, 0x0f, 0x03, 0x00);
    if ret != 0 {
        return ret;
    }
    if cleanup_ret != 0 {
        return cleanup_ret;
    }
    ret = i2c_read8(
        dev,
        &GC570D_SPLITTER_BUS,
        0x70,
        0x14,
        Some(&mut detail14),
        Some(&mut last_irq),
        Some(&mut last_status),
    );
    if ret != 0 {
        return ret;
    }

    let input_color = (bank2_15 >> 5) & 0x03;
    let matrix_index = ((bank2_16 & 0xc0) == 0x80) as usize;
    let hdmi20 = (detail14 & 0x80) != 0;
    let preamble: &[u8; 3] = if input_color == 0 {
        &RGB_PREAMBLE
    } else {
        &YCBCR_PREAMBLE
    };
    let matrix: &[u8; 18] = if input_color == 0 {
        &RGB_MATRIX[matrix_index]
    } else {
        &YCBCR_MATRIX[matrix_index]
    };
    // The official driver programs both paths for 4:2:0 and for
    // HDMI-2.0 RGB/4:4:4. Its HDMI-2.0 4:2:2 branch deliberately
    // programs only path 0x70.
    let write_second_path = input_color == 3 || (hdmi20 && (input_color == 0 || input_color == 2));
    if write_second_path {
        for (i, b) in preamble.iter().enumerate() {
            ret = i2c_write8(dev, &GC570D_SPLITTER_BUS, 0x58, 0x88 + i as u8, *b);
            if ret != 0 {
                return ret;
            }
        }
        for (i, b) in matrix.iter().enumerate() {
            ret = i2c_write8(dev, &GC570D_SPLITTER_BUS, 0x58, 0x93 + i as u8, *b);
            if ret != 0 {
                return ret;
            }
        }
    }
    for (i, b) in preamble.iter().enumerate() {
        ret = i2c_write8(dev, &GC570D_SPLITTER_BUS, 0x58, 0x70 + i as u8, *b);
        if ret != 0 {
            return ret;
        }
    }
    for (i, b) in matrix.iter().enumerate() {
        ret = i2c_write8(dev, &GC570D_SPLITTER_BUS, 0x58, 0x73 + i as u8, *b);
        if ret != 0 {
            return ret;
        }
    }

    // Exact packed selector values produced by the official driver from
    // the reset-state caches initialized by its state-2 path.
    let (main6b, main6c): (u8, u8) = if input_color == 3 {
        (0x28, 0x28)
    } else if input_color == 0 && hdmi20 {
        (0x7a, 0x10)
    } else if input_color == 2 && hdmi20 {
        (0x73, 0x18)
    } else if input_color == 0 {
        (0x4a, 0x00)
    } else {
        (0x43, 0x00)
    };
    ret = i2c_write8(dev, &GC570D_SPLITTER_BUS, 0x58, 0x6b, main6b);
    if ret != 0 {
        return ret;
    }
    ret = i2c_write8(dev, &GC570D_SPLITTER_BUS, 0x58, 0x6c, main6c);
    if ret != 0 {
        return ret;
    }
    if let Some(out) = input_color_out {
        *out = input_color;
    }

    dev_info(
        dev.dev_name(),
        &format!(
            "VideoSplitter official-driver AVI/CSC propagation completed: input={} transport={} colorimetry={} main6b={:02x} main6c={:02x} paths={}",
            COLOR_NAME[input_color as usize],
            if hdmi20 { "HDMI2.0" } else { "HDMI1.4" },
            if matrix_index != 0 { "ITU709" } else { "ITU601" },
            main6b,
            main6c,
            if write_second_path { "70/88" } else { "70" }
        ),
    );
    0
}

/// C `gc570d_splitter_stable_worker_link_setup_port`
/// (gc570d-splitter.c:5930): the official driver's link-setup prefix
/// for one port (format prerequisite pulse, AVI/CSC propagation,
/// original/bypass format, link-band programming, analog setup).
/// The SCDC/output-enable suffix remains in
/// [`stable_worker_output_setup_port`].
pub fn stable_worker_link_setup_port(dev: &Gc570dDev, port: u8) -> i32 {
    const VERIFY_REGS: [u8; 13] = [
        0x84, 0x87, 0x88, 0x89, 0x8a, 0x8b, 0x94, 0xa0, 0xa3, 0xad, 0xaf, 0xc0, 0xc1,
    ];
    let mut verify = [0u8; 13];
    let mut aux03_1: u8 = 0;
    let mut aux03_2: u8 = 0;
    let mut detail13: u8 = 0;
    let mut detail98: u8 = 0;
    let mut bank2_15: u8 = 0;
    let mut input_color: u8;
    let depth_code: u8;
    let mut main0d: u8 = 0;
    let mut port1_streaming = false;
    let slave = 0x68 + 2 * port;
    let mut pclk: u32 = 0;
    let mut vclk: u32 = 0;
    let mut last_irq: u32 = 0;
    let mut last_status: u32 = 0;
    let mut sample = SplitterClockSample::default();
    let mut rx_timing = SplitterRxTiming::default();
    let mut stage: &str = "read-live-channel-state";
    let mut ret: i32;

    'out: {
        ret = i2c_read8(
            dev,
            &GC570D_SPLITTER_BUS,
            0x6a,
            0x03,
            Some(&mut aux03_1),
            Some(&mut last_irq),
            Some(&mut last_status),
        );
        if ret != 0 {
            break 'out;
        }
        ret = i2c_read8(
            dev,
            &GC570D_SPLITTER_BUS,
            0x6c,
            0x03,
            Some(&mut aux03_2),
            Some(&mut last_irq),
            Some(&mut last_status),
        );
        if ret != 0 {
            break 'out;
        }
        stage = "validate-selected-port-stable";
        if ((if port == 1 { aux03_1 } else { aux03_2 }) & 0x85) != 0x85 {
            ret = -libc::ENODATA;
            break 'out;
        }

        stage = "read-receiver-format";
        ret = i2c_read8(
            dev,
            &GC570D_SPLITTER_BUS,
            0x70,
            0x13,
            Some(&mut detail13),
            Some(&mut last_irq),
            Some(&mut last_status),
        );
        if ret != 0 {
            break 'out;
        }
        ret = i2c_read8(
            dev,
            &GC570D_SPLITTER_BUS,
            0x70,
            0x98,
            Some(&mut detail98),
            Some(&mut last_irq),
            Some(&mut last_status),
        );
        if ret != 0 {
            break 'out;
        }
        ret = splitter_update8(dev, 0x70, 0x0f, 0x03, 0x02);
        if ret != 0 {
            break 'out;
        }
        ret = i2c_read8(
            dev,
            &GC570D_SPLITTER_BUS,
            0x70,
            0x15,
            Some(&mut bank2_15),
            Some(&mut last_irq),
            Some(&mut last_status),
        );
        let cleanup_ret = splitter_update8(dev, 0x70, 0x0f, 0x03, 0x00);
        if ret != 0 {
            break 'out;
        }
        if cleanup_ret != 0 {
            ret = cleanup_ret;
            break 'out;
        }
        stage = "validate-live-hdmi-format";
        if (detail13 & 0x13) != 0x13 {
            ret = -libc::EOPNOTSUPP;
            break 'out;
        }
        depth_code = (detail98 >> 4) & 0x03;
        input_color = (bank2_15 >> 5) & 0x03;

        // The official driver performs this receiver timing/FIFO pulse
        // before it chooses the per-port output format, gated on main0d
        // being zero (both CP states are zero in the bridge profile).
        stage = "read-format-prerequisite";
        ret = i2c_read8(
            dev,
            &GC570D_SPLITTER_BUS,
            0x58,
            0x0d,
            Some(&mut main0d),
            Some(&mut last_irq),
            Some(&mut last_status),
        );
        if ret != 0 {
            break 'out;
        }
        if port == 1 {
            dev.video0_receiver_output_valid
                .store(false, Ordering::SeqCst);
            if dev.audio0_prepared.load(Ordering::SeqCst)
                && dev.audio0_running.load(Ordering::SeqCst)
            {
                dev.audio0_recovering.store(true, Ordering::SeqCst);
            }
            dev.video0_wait.wake();
            dev.audio0_wait.wake();
        }
        if port == 2
            && (aux03_1 & 0x85) == 0x85
            && (dev.splitter_worker_completed_mask.load(Ordering::SeqCst) & 0x02) != 0
            && (dev.splitter_worker_state4_mask.load(Ordering::SeqCst) & 0x02) == 0
        {
            port1_streaming = true;
        }
        if main0d == 0 && !port1_streaming {
            stage = "pulse-format-prerequisite";
            ret = splitter_update8(dev, 0x58, 0x0b, 0xfc, 0xfc);
            if ret != 0 {
                break 'out;
            }
            ret = splitter_update8(dev, 0x58, 0x0b, 0xfc, 0x00);
            if ret != 0 {
                break 'out;
            }
            ret = splitter_update8(dev, 0x58, 0x4e, 0x0f, 0x0c);
            if ret != 0 {
                break 'out;
            }
            msleep(10);
            ret = splitter_update8(dev, 0x58, 0x4e, 0x0f, 0x00);
            if ret != 0 {
                break 'out;
            }

            stage = "measure-format-prerequisite";
            ret = measure_rx_timing(dev, 3, &mut rx_timing);
            if ret != 0 {
                break 'out;
            }
        }

        stage = "propagate-windows-avi-csc";
        ret = windows_avi_csc(dev, Some(&mut input_color));
        if ret != 0 {
            break 'out;
        }

        // The official driver configures original/bypass output here.
        // The transmitter HDMI-mode bit follows receiver reg13 bit 1
        // and is suppressed for a DVI sink.
        stage = "apply-original-bypass-format";
        ret = aux_update8(
            dev,
            port,
            0xc0,
            0x01,
            if (detail13 & 0x02) != 0 { 0x01 } else { 0x00 },
        );
        if ret != 0 {
            break 'out;
        }
        // Only 8-bit original streams clear auxc1[7:4]; 10/12-bit
        // bypass preserves the receiver's color-depth encoding, then
        // deep color is mirrored into auxc1[2].
        if depth_code == 0 {
            ret = aux_update8(dev, port, 0xc1, 0xf0, 0x00);
            if ret != 0 {
                break 'out;
            }
        }
        ret = aux_update8(
            dev,
            port,
            0xc1,
            0x04,
            if depth_code != 0 { 0x04 } else { 0x00 },
        );
        if ret != 0 {
            break 'out;
        }
        // Original/bypass is zero for both ports; the packed main0d
        // field is port-specific (bits 3:2 port 1, bits 5:4 port 2).
        ret = splitter_update8(dev, 0x58, 0x0d, 0x03 << (port * 2), 0x00);
        if ret != 0 {
            break 'out;
        }
        ret = aux_update8(dev, port, 0xad, 0x81, 0x00);
        if ret != 0 {
            break 'out;
        }
        ret = aux_update8(dev, port, 0xa0, 0x30, 0x00);
        if ret != 0 {
            break 'out;
        }
        // The bridge EDID advertises PQ, so HDR is not suppressed.
        ret = aux_update8(dev, port, 0xa3, 0x80, 0x00);
        if ret != 0 {
            break 'out;
        }

        stage = "measure-formatted-link-clock";
        ret = measure_channel_clock(dev, port, &mut pclk, &mut vclk, Some(&mut sample));
        if ret != 0 {
            break 'out;
        }
        // Exact four-band selection in the official driver. Port 2 has
        // a final override for reg87/reg8b.
        let (mut band87, band89, mut band8b): (u8, u8, u8) = if vclk < 150001 {
            (0x03, 0x80, 0x03)
        } else if vclk < 310001 {
            (0x09, 0x21, 0x09)
        } else if vclk < 375001 {
            (0x0d, 0x25, 0x0b)
        } else {
            (0x0e, 0x25, 0x0d)
        };
        if port == 2 {
            band87 = if vclk < 150001 { 0x05 } else { 0x0d };
            band8b = if vclk < 150001 { 0x03 } else { 0x09 };
        }
        stage = "apply-windows-link-band";
        ret = aux_update8(
            dev,
            port,
            0x84,
            0x07,
            if vclk > 100000 { 0x04 } else { 0x03 },
        );
        if ret != 0 {
            break 'out;
        }
        ret = aux_update8(
            dev,
            port,
            0x88,
            0x04,
            if vclk > 162000 { 0x04 } else { 0x00 },
        );
        if ret != 0 {
            break 'out;
        }
        ret = aux_update8(dev, port, 0x87, 0x1f, band87);
        if ret != 0 {
            break 'out;
        }
        ret = aux_update8(dev, port, 0x89, 0xbf, band89);
        if ret != 0 {
            break 'out;
        }
        ret = aux_update8(dev, port, 0x8a, 0x0f, 0x00);
        if ret != 0 {
            break 'out;
        }
        ret = aux_update8(dev, port, 0x8b, 0x0f, band8b);
        if ret != 0 {
            break 'out;
        }

        stage = "pulse-windows-analog-setup";
        // The official driver waits 50 ms after link-band programming.
        msleep(50);
        ret = aux_analog_setup(dev, port);
        if ret != 0 {
            break 'out;
        }

        stage = "verify-link-prefix";
        ret = i2c_read8(
            dev,
            &GC570D_SPLITTER_BUS,
            0x58,
            0x0d,
            Some(&mut main0d),
            Some(&mut last_irq),
            Some(&mut last_status),
        );
        if ret != 0 {
            break 'out;
        }
        for i in 0..VERIFY_REGS.len() {
            ret = i2c_read8(
                dev,
                &GC570D_SPLITTER_BUS,
                slave,
                VERIFY_REGS[i],
                Some(&mut verify[i]),
                Some(&mut last_irq),
                Some(&mut last_status),
            );
            if ret != 0 {
                break 'out;
            }
        }
        dev_info(
            dev.dev_name(),
            &format!(
                "VideoSplitter official-driver stable worker link prefix completed: port={} input_color={} depth_code={} pclk={} vclk={} hdmi2={} counter={}/{} divider={} divisor={} main0d={:02x} aux84={:02x} aux87={:02x} aux88={:02x} aux89={:02x} aux8a={:02x} aux8b={:02x} aux94={:02x} auxa0={:02x} auxa3={:02x} auxad={:02x} auxaf={:02x} auxc0={:02x} auxc1={:02x} output_setup_deferred=yes scdc_deferred=yes",
                port,
                input_color,
                depth_code,
                pclk,
                vclk,
                if vclk >= 310001 { "yes" } else { "no" },
                sample.initial_counter,
                sample.counter_sum,
                sample.divider,
                sample.divisor,
                main0d,
                verify[0],
                verify[1],
                verify[2],
                verify[3],
                verify[4],
                verify[5],
                verify[6],
                verify[7],
                verify[8],
                verify[9],
                verify[10],
                verify[11],
                verify[12]
            ),
        );
        return 0;
    }

    dev_err(
        dev.dev_name(),
        &format!(
            "VideoSplitter official-driver stable worker link prefix failed at {}: {} aux03={:02x}/{:02x} detail13={:02x} detail98={:02x} bank2_15={:02x} irq=0x{:08x} status=0x{:08x}",
            stage, ret, aux03_1, aux03_2, detail13, detail98, bank2_15, last_irq, last_status
        ),
    );
    ret
}

/// C `gc570d_splitter_stable_worker_link_setup`
/// (gc570d-splitter.c:6163): port-2 entry point.
pub fn stable_worker_link_setup(dev: &Gc570dDev) -> i32 {
    stable_worker_link_setup_port(dev, 2)
}

/// C `gc570d_splitter_scdc_byte` (gc570d-splitter.c:6252): transfer one
/// SCDC byte through the aux port's DDC engine (8-bit DDC address 0xa8,
/// byte count in reg 0x2b, reg 0x30 as the write FIFO). Command 0x01 is
/// a write, 0x00 a read; both keep the reg 0x28 request gate cleared.
#[allow(clippy::too_many_arguments)]
fn scdc_byte(
    dev: &Gc570dDev,
    port: u8,
    offset: u8,
    value: &mut u8,
    write: bool,
    ddc_status: &mut u8,
    last_irq: &mut u32,
    last_status: &mut u32,
) -> i32 {
    let slave = 0x68 + 2 * port;
    let mut aux03: u8 = 0;
    let mut ret: i32;

    ret = i2c_read8(
        dev,
        &GC570D_SPLITTER_BUS,
        slave,
        0x03,
        Some(&mut aux03),
        Some(last_irq),
        Some(last_status),
    );
    if ret != 0 {
        return ret;
    }
    if (aux03 & 0x01) == 0 {
        return -libc::ENODATA;
    }

    ret = aux_update8(dev, port, 0x28, 0x01, 0x00);
    if ret != 0 {
        return ret;
    }
    ret = aux_write8(dev, port, 0x2e, 0x09);
    if ret != 0 {
        return ret;
    }
    ret = aux_write8(dev, port, 0x29, 0xa8);
    if ret != 0 {
        return ret;
    }
    ret = aux_write8(dev, port, 0x2a, offset);
    if ret != 0 {
        return ret;
    }
    ret = aux_write8(dev, port, 0x2b, 0x01);
    if ret != 0 {
        return ret;
    }
    ret = aux_update8(dev, port, 0x2c, 0x03, 0x00);
    if ret != 0 {
        return ret;
    }
    if write {
        ret = aux_write8(dev, port, 0x30, *value);
        if ret != 0 {
            return ret;
        }
    }
    let trigger_ret = aux_write8(dev, port, 0x2e, if write { 0x01 } else { 0x00 });
    if trigger_ret != 0 && trigger_ret != -libc::EIO {
        return trigger_ret;
    }
    ret = aux_update8(dev, port, 0x28, 0x01, 0x00);
    if ret != 0 {
        return ret;
    }

    // The official driver ignores the trigger's outer-I2C result and
    // accepts the normal transaction when reg2f bit 7 appears in its
    // first 15-ms sample. If that first sample misses, it takes a
    // second sample, resets the DDC engine, and performs its exact two
    // bounded recovery polls before reporting failure.
    msleep(15);
    ret = i2c_read8(
        dev,
        &GC570D_SPLITTER_BUS,
        slave,
        0x2f,
        Some(ddc_status),
        Some(last_irq),
        Some(last_status),
    );
    if ret != 0 {
        return ret;
    }
    if (*ddc_status & 0x80) != 0 {
        if !write {
            ret = i2c_read8(
                dev,
                &GC570D_SPLITTER_BUS,
                slave,
                0x30,
                Some(value),
                Some(last_irq),
                Some(last_status),
            );
        } else {
            ret = 0;
        }
    } else {
        let mut recovery: u8 = 0;

        msleep(15);
        ret = i2c_read8(
            dev,
            &GC570D_SPLITTER_BUS,
            slave,
            0x2f,
            Some(ddc_status),
            Some(last_irq),
            Some(last_status),
        );
        if ret != 0 {
            return ret;
        }
        ret = i2c_read8(
            dev,
            &GC570D_SPLITTER_BUS,
            slave,
            0x12,
            Some(&mut recovery),
            Some(last_irq),
            Some(last_status),
        );
        if ret != 0 {
            return ret;
        }
        ret = aux_update8(dev, port, 0x35, 0x10, 0x10);
        if ret != 0 {
            return ret;
        }
        ret = aux_update8(dev, port, 0x35, 0x10, 0x00);
        if ret != 0 {
            return ret;
        }
        ret = aux_update8(dev, port, 0x28, 0x01, 0x01);
        if ret != 0 {
            return ret;
        }
        ret = aux_update8(dev, port, 0x28, 0x01, 0x00);
        if ret != 0 {
            return ret;
        }
        for _pass in 0..2 {
            ret = aux_write8(dev, port, 0x2e, 0x0f);
            if ret != 0 && ret != -libc::EIO {
                return ret;
            }
            for _poll in 0..200 {
                ret = i2c_read8(
                    dev,
                    &GC570D_SPLITTER_BUS,
                    slave,
                    0x2f,
                    Some(ddc_status),
                    Some(last_irq),
                    Some(last_status),
                );
                if ret != 0 {
                    return ret;
                }
                if (*ddc_status & 0xb8) != 0 {
                    break;
                }
                msleep(1);
            }
        }
        ret = if trigger_ret != 0 {
            trigger_ret
        } else {
            -libc::EIO
        };
    }

    // Both official driver helpers clear the DDC request gate before
    // returning.
    let gate_ret = aux_update8(dev, port, 0x28, 0x01, 0x00);
    if ret != 0 {
        ret
    } else {
        gate_ret
    }
}

/// C `gc570d_splitter_scdc_note` (gc570d-splitter.c:6363): count SCDC
/// helper failures so a silent FRL/HDMI-2 mis-negotiation stays visible.
fn scdc_note(dev: &Gc570dDev, ret: i32) {
    if ret != 0 {
        dev.splitter_scdc_errors.fetch_add(1, Ordering::SeqCst);
    }
}

/// C `gc570d_splitter_windows_scdc_hdmi2` (gc570d-splitter.c:6380):
/// HDMI 2.0 SCDC negotiation. Publishes source version 1 at offset 0x02,
/// TMDS_Config at offset 0x20, retries the read at most eleven times,
/// and returns the success state of the final DDC read. The result of
/// each DDC write helper is deliberately ignored (only counted).
#[allow(clippy::too_many_arguments)]
fn windows_scdc_hdmi2(
    dev: &Gc570dDev,
    port: u8,
    desired: u8,
    readback: &mut u8,
    ddc_status: &mut u8,
    attempts: &mut u8,
    retried: &mut bool,
    last_irq: &mut u32,
    last_status: &mut u32,
) -> bool {
    let mut value: u8 = 0x01;
    let mut read_ok = false;
    let mut ret: i32;

    ret = aux_update8(dev, port, 0x83, 0x08, 0x08);
    if ret != 0 {
        return false;
    }
    ret = aux_update8(dev, port, 0xc0, 0x46, 0x46);
    if ret != 0 {
        return false;
    }
    msleep(50);
    ret = aux_update8(dev, port, 0x3a, 0x03, 0x00);
    if ret != 0 {
        return false;
    }

    scdc_note(
        dev,
        scdc_byte(
            dev,
            port,
            0x02,
            &mut value,
            true,
            ddc_status,
            last_irq,
            last_status,
        ),
    );
    value = 0;
    scdc_note(
        dev,
        scdc_byte(
            dev,
            port,
            0x02,
            &mut value,
            false,
            ddc_status,
            last_irq,
            last_status,
        ),
    );

    value = desired;
    scdc_note(
        dev,
        scdc_byte(
            dev,
            port,
            0x20,
            &mut value,
            true,
            ddc_status,
            last_irq,
            last_status,
        ),
    );

    *attempts = 1;
    while *attempts <= 11 {
        value = 0;
        ret = scdc_byte(
            dev,
            port,
            0x20,
            &mut value,
            false,
            ddc_status,
            last_irq,
            last_status,
        );
        read_ok = ret == 0;
        if read_ok && (value & 0x03) == desired {
            break;
        }
        *retried = true;
        *attempts += 1;
    }
    if *attempts > 11 {
        *attempts = 11;
    }

    *readback = value;
    read_ok
}

/// C `gc570d_splitter_windows_scdc_hdmi14` (gc570d-splitter.c:6443):
/// HDMI 1.4 branch. Deliberately keeps its read_ok output false in the
/// early-return paths; the downstream SCDC write/read is still issued
/// but never blocks legacy-TMDS output.
#[allow(clippy::too_many_arguments)]
fn windows_scdc_hdmi14(
    dev: &Gc570dDev,
    port: u8,
    readback: &mut u8,
    ddc_status: &mut u8,
    attempts: &mut u8,
    read_ok: &mut bool,
    last_irq: &mut u32,
    last_status: &mut u32,
) {
    let mut value: u8 = 0;
    let mut ret: i32;

    *attempts = 1;
    *read_ok = false;

    ret = aux_update8(dev, port, 0x83, 0x08, 0x00);
    if ret != 0 {
        return;
    }
    ret = aux_update8(dev, port, 0xc0, 0x46, 0x00);
    if ret != 0 {
        return;
    }
    msleep(50);
    ret = aux_update8(dev, port, 0x3a, 0x03, 0x00);
    if ret != 0 {
        return;
    }

    scdc_note(
        dev,
        scdc_byte(
            dev,
            port,
            0x20,
            &mut value,
            true,
            ddc_status,
            last_irq,
            last_status,
        ),
    );
    value = 0;
    ret = scdc_byte(
        dev,
        port,
        0x20,
        &mut value,
        false,
        ddc_status,
        last_irq,
        last_status,
    );
    *readback = value;
    *read_ok = ret == 0;
}

/// C `gc570d_splitter_stable_worker_output_setup_port`
/// (gc570d-splitter.c:6491): the official driver's output-enable suffix
/// for one port (output prefix, SCDC negotiation, transmitter enable,
/// second SCDC decision, clock verification with one analog-reset
/// recovery, IRQ acknowledgement).
pub fn stable_worker_output_setup_port(dev: &Gc570dDev, port: u8) -> i32 {
    const VERIFY_REGS: [u8; 12] = [
        0x03, 0x18, 0x1a, 0x28, 0x2f, 0x83, 0x85, 0x88, 0xc0, 0xc1, 0xc2, 0xc3,
    ];
    let mut verify = [0u8; 12];
    let mut aux03_1: u8 = 0;
    let mut aux03_2: u8 = 0;
    let mut detail13: u8 = 0;
    let mut detail98: u8 = 0;
    let mut bank2_15: u8 = 0;
    let input_color: u8;
    let depth_code: u8;
    let mut ddc_status: u8 = 0;
    let mut scdc_value: u8 = 0;
    let mut scdc_attempts: u8 = 0;
    let slave = 0x68 + 2 * port;
    let mut scdc_retried = false;
    let mut second_scdc_ok = false;
    let mut legacy_scdc_read_ok = false;
    let mut pclk: u32 = 0;
    let mut vclk: u32 = 0;
    let mut last_irq: u32 = 0;
    let mut last_status: u32 = 0;
    let mut sample = SplitterClockSample::default();
    let mut stage: &str = "read-live-state";
    let mut ret: i32;

    'out: {
        ret = i2c_read8(
            dev,
            &GC570D_SPLITTER_BUS,
            0x6a,
            0x03,
            Some(&mut aux03_1),
            Some(&mut last_irq),
            Some(&mut last_status),
        );
        if ret != 0 {
            break 'out;
        }
        ret = i2c_read8(
            dev,
            &GC570D_SPLITTER_BUS,
            0x6c,
            0x03,
            Some(&mut aux03_2),
            Some(&mut last_irq),
            Some(&mut last_status),
        );
        if ret != 0 {
            break 'out;
        }
        // Only presence and the stable indication are prerequisites at
        // this boundary; the full low-nibble lock is checked later.
        stage = "validate-selected-port-after-link-prefix";
        if ((if port == 1 { aux03_1 } else { aux03_2 }) & 0x81) != 0x81 {
            ret = -libc::ENODATA;
            break 'out;
        }

        stage = "read-receiver-format";
        ret = i2c_read8(
            dev,
            &GC570D_SPLITTER_BUS,
            0x70,
            0x13,
            Some(&mut detail13),
            Some(&mut last_irq),
            Some(&mut last_status),
        );
        if ret != 0 {
            break 'out;
        }
        ret = i2c_read8(
            dev,
            &GC570D_SPLITTER_BUS,
            0x70,
            0x98,
            Some(&mut detail98),
            Some(&mut last_irq),
            Some(&mut last_status),
        );
        if ret != 0 {
            break 'out;
        }
        ret = splitter_update8(dev, 0x70, 0x0f, 0x03, 0x02);
        if ret != 0 {
            break 'out;
        }
        ret = i2c_read8(
            dev,
            &GC570D_SPLITTER_BUS,
            0x70,
            0x15,
            Some(&mut bank2_15),
            Some(&mut last_irq),
            Some(&mut last_status),
        );
        let cleanup_ret = splitter_update8(dev, 0x70, 0x0f, 0x03, 0x00);
        if ret != 0 {
            break 'out;
        }
        if cleanup_ret != 0 {
            ret = cleanup_ret;
            break 'out;
        }
        stage = "validate-live-hdmi-format";
        if (detail13 & 0x13) != 0x13 {
            ret = -libc::EOPNOTSUPP;
            break 'out;
        }
        depth_code = (detail98 >> 4) & 0x03;
        input_color = (bank2_15 >> 5) & 0x03;

        stage = "measure-link-clock";
        ret = measure_channel_clock(dev, port, &mut pclk, &mut vclk, Some(&mut sample));
        if ret != 0 {
            break 'out;
        }
        let hdmi2 = vclk >= 310001;

        // The official driver prefix and mode-selected state.
        stage = "program-output-prefix";
        ret = aux_update8(dev, port, 0x18, 0x0c, 0x0c);
        if ret != 0 {
            break 'out;
        }
        ret = aux_write8(dev, port, 0x85, 0x19);
        if ret != 0 {
            break 'out;
        }
        ret = aux_update8(dev, port, 0x1a, 0x0b, 0x0b);
        if ret != 0 {
            break 'out;
        }
        scdc_value = 0;
        if hdmi2 {
            if !windows_scdc_hdmi2(
                dev,
                port,
                0x03,
                &mut scdc_value,
                &mut ddc_status,
                &mut scdc_attempts,
                &mut scdc_retried,
                &mut last_irq,
                &mut last_status,
            ) {
                dev.splitter_scdc_errors.fetch_add(1, Ordering::SeqCst);
            }
        } else {
            windows_scdc_hdmi14(
                dev,
                port,
                &mut scdc_value,
                &mut ddc_status,
                &mut scdc_attempts,
                &mut legacy_scdc_read_ok,
                &mut last_irq,
                &mut last_status,
            );
        }
        // A separate 100-ms settling delay after the first SCDC call,
        // in addition to the 50-ms delay inside the helper itself.
        msleep(100);

        stage = "enable-output";
        ret = aux_update8(dev, port, 0xc1, 0x08, 0x00);
        if ret != 0 {
            break 'out;
        }
        ret = aux_update8(dev, port, 0xc1, 0x08, 0x08);
        if ret != 0 {
            break 'out;
        }
        ret = aux_update8(dev, port, 0xc2, 0x80, 0x80);
        if ret != 0 {
            break 'out;
        }
        ret = aux_update8(dev, port, 0xc3, 0x30, 0x30);
        if ret != 0 {
            break 'out;
        }
        ret = aux_update8(dev, port, 0x88, 0x03, 0x00);
        if ret != 0 {
            break 'out;
        }
        msleep(100);

        // The official driver repeats the SCDC decision after enabling
        // the output.
        scdc_value = 0;
        if hdmi2 {
            second_scdc_ok = windows_scdc_hdmi2(
                dev,
                port,
                0x03,
                &mut scdc_value,
                &mut ddc_status,
                &mut scdc_attempts,
                &mut scdc_retried,
                &mut last_irq,
                &mut last_status,
            );
        } else {
            windows_scdc_hdmi14(
                dev,
                port,
                &mut scdc_value,
                &mut ddc_status,
                &mut scdc_attempts,
                &mut legacy_scdc_read_ok,
                &mut last_irq,
                &mut last_status,
            );
        }

        stage = "verify-output-clock";
        for i in 0..VERIFY_REGS.len() {
            ret = i2c_read8(
                dev,
                &GC570D_SPLITTER_BUS,
                slave,
                VERIFY_REGS[i],
                Some(&mut verify[i]),
                Some(&mut last_irq),
                Some(&mut last_status),
            );
            if ret != 0 {
                break 'out;
            }
        }
        // An output with VCLK-not-stable gets one additional analog
        // reset, forces auxc1[7:4]=8, waits 50 ms, and samples aux03
        // again before the link is declared unavailable.
        if (verify[0] & 0x08) == 0 {
            stage = "recover-unstable-output-clock";
            ret = aux_analog_setup(dev, port);
            if ret != 0 {
                break 'out;
            }
            ret = aux_update8(dev, port, 0xc1, 0xf0, 0x80);
            if ret != 0 {
                break 'out;
            }
            msleep(50);
            ret = i2c_read8(
                dev,
                &GC570D_SPLITTER_BUS,
                slave,
                0x03,
                Some(&mut verify[0]),
                Some(&mut last_irq),
                Some(&mut last_status),
            );
            if ret != 0 {
                break 'out;
            }
        }
        if (verify[0] & 0x0f) != 0x0f {
            ret = -libc::EAGAIN;
            break 'out;
        }
        // A successful second SCDC returns before every fallback. When
        // it fails, scrambling is only cleared below 340 MHz; at or
        // above 340 MHz the port returns to Video-Stable for a retry.
        if !second_scdc_ok {
            if vclk < 340000 {
                ret = aux_update8(dev, port, 0xc0, 0x02, 0x00);
                if ret != 0 {
                    break 'out;
                }
            } else {
                stage = "retry-high-speed-scdc";
                ret = -libc::EAGAIN;
                break 'out;
            }
        }
        ret = i2c_read8(
            dev,
            &GC570D_SPLITTER_BUS,
            slave,
            0xc0,
            Some(&mut verify[8]),
            Some(&mut last_irq),
            Some(&mut last_status),
        );
        if ret != 0 {
            break 'out;
        }

        // Acknowledge every remaining port IRQ after the stable-output
        // routine returns, then the worker exits.
        stage = "acknowledge-worker-irqs";
        ret = aux_write8(dev, port, 0x12, 0xff);
        if ret != 0 {
            break 'out;
        }
        // The completed RXHDCP_OFF output is not unmuted in this
        // invocation; the per-port worker stays in software state 4.
        if dev.splitter_receiver_hdcp_off.load(Ordering::SeqCst) {
            dev.splitter_worker_state4_mask
                .fetch_or(1 << port, Ordering::SeqCst);
        }
        dev_info(
            dev.dev_name(),
            &format!(
                "VideoSplitter official-driver stable worker output completed: port={} input_color={} depth_code={} pclk={} vclk={} hdmi2={} scdc_path={} scdc20={:02x} ddc_status={:02x} scdc_attempts={} scdc_retry={} second_scdc_ok={} legacy_scdc_read_ok={} aux03={:02x} aux18={:02x} aux1a={:02x} aux28={:02x} aux2f={:02x} aux83={:02x} aux85={:02x} aux88={:02x} auxc0={:02x} auxc1={:02x} auxc2={:02x} auxc3={:02x} aux12_written=ff ratio={} scrambling={} worker_next={}",
                port,
                input_color,
                depth_code,
                pclk,
                vclk,
                if hdmi2 { "yes" } else { "no" },
                if hdmi2 { "hdmi2" } else { "hdmi14" },
                scdc_value,
                ddc_status,
                scdc_attempts,
                if scdc_retried { "yes" } else { "no" },
                if second_scdc_ok { "yes" } else { "no" },
                if legacy_scdc_read_ok { "yes" } else { "no" },
                verify[0],
                verify[1],
                verify[2],
                verify[3],
                verify[4],
                verify[5],
                verify[6],
                verify[7],
                verify[8],
                verify[9],
                verify[10],
                verify[11],
                if hdmi2 { "1/40" } else { "1/10" },
                if hdmi2 {
                    if second_scdc_ok { "on" } else { "fallback-off" }
                } else {
                    "off"
                },
                if dev.splitter_receiver_hdcp_off.load(Ordering::SeqCst) {
                    "state4"
                } else {
                    "hdcp"
                }
            ),
        );
        return 0;
    }

    dev_err(
        dev.dev_name(),
        &format!(
            "VideoSplitter official-driver stable worker output failed at {}: {} aux03={:02x}/{:02x} detail13={:02x} detail98={:02x} bank2_15={:02x} pclk={} vclk={} scdc20={:02x} ddc_status={:02x} irq=0x{:08x} status=0x{:08x}",
            stage,
            ret,
            aux03_1,
            aux03_2,
            detail13,
            detail98,
            bank2_15,
            pclk,
            vclk,
            scdc_value,
            ddc_status,
            last_irq,
            last_status
        ),
    );
    ret
}

/// C `gc570d_splitter_stable_worker_output_setup`
/// (gc570d-splitter.c:6700): port-2 entry point.
pub fn stable_worker_output_setup(dev: &Gc570dDev) -> i32 {
    stable_worker_output_setup_port(dev, 2)
}

/* ------------------------------------------------------------------ */
/* Splitter state pump, state-4 follow-up, ordered workers, EQ start   */
/* (gc570d-splitter.c:6799-7464)                                       */
/* ------------------------------------------------------------------ */

use crate::dev::GC570D_HOTPLUG_PRESERVE;
use crate::runtime::Kthread;

/// C `gc570d_splitter_stable_worker_state4_followup`
/// (gc570d-splitter.c:6799): per-port software state 4 content release
/// (clear aux91[4] then auxc1[0], in that order) for the ports selected
/// by `requested_mask`.
pub fn stable_worker_state4_followup(dev: &Gc570dDev, requested_mask: u8) -> i32 {
    let mut aux91 = [0u8; 2];
    let mut auxc1 = [0u8; 2];
    let mut completed_mask: u8 = 0;
    let requested_mask = requested_mask & 0x06;

    if requested_mask == 0 {
        return -libc::ENODATA;
    }

    let (port, ret) = 'out: {
        for p in 1..3u8 {
            let index = (p - 1) as usize;
            let slave = 0x68 + 2 * p;
            let mut last_irq: u32 = 0;
            let mut last_status: u32 = 0;
            let mut ret: i32;

            if (requested_mask & (1 << p)) == 0 {
                continue;
            }
            ret = aux_update8(dev, p, 0x91, 0x10, 0x00);
            if ret != 0 {
                break 'out (p, ret);
            }
            ret = aux_update8(dev, p, 0xc1, 0x01, 0x00);
            if ret != 0 {
                break 'out (p, ret);
            }
            ret = i2c_read8(
                dev,
                &GC570D_SPLITTER_BUS,
                slave,
                0x91,
                Some(&mut aux91[index]),
                Some(&mut last_irq),
                Some(&mut last_status),
            );
            if ret != 0 {
                break 'out (p, ret);
            }
            ret = i2c_read8(
                dev,
                &GC570D_SPLITTER_BUS,
                slave,
                0xc1,
                Some(&mut auxc1[index]),
                Some(&mut last_irq),
                Some(&mut last_status),
            );
            if ret != 0 {
                break 'out (p, ret);
            }
            if (aux91[index] & 0x10) != 0 || (auxc1[index] & 0x01) != 0 {
                ret = -libc::EILSEQ;
                break 'out (p, ret);
            }
            completed_mask |= 1 << p;
        }

        dev.splitter_worker_state4_mask
            .fetch_and(!completed_mask, Ordering::SeqCst);
        if (completed_mask & 0x02) != 0 {
            dev.video0_receiver_output_valid
                .store(false, Ordering::SeqCst);
            if dev.audio0_prepared.load(Ordering::SeqCst)
                && dev.audio0_running.load(Ordering::SeqCst)
            {
                dev.audio0_recovering.store(true, Ordering::SeqCst);
            }
            dev.video0_wait.wake();
            dev.audio0_wait.wake();
        }
        dev_info(
            dev.dev_name(),
            &format!(
                "VideoSplitter official-driver worker state-4 follow-up completed: requested={:02x} completed={:02x} aux91={:02x}/{:02x} auxc1={:02x}/{:02x} content_release=yes",
                requested_mask, completed_mask, aux91[0], aux91[1], auxc1[0], auxc1[1]
            ),
        );
        return 0;
    };

    dev.splitter_worker_state4_mask
        .fetch_and(!completed_mask, Ordering::SeqCst);
    dev_err(
        dev.dev_name(),
        &format!(
            "VideoSplitter official-driver worker state-4 follow-up failed: port={} requested={:02x} completed={:02x} aux91={:02x}/{:02x} auxc1={:02x}/{:02x} error={} remaining={:02x}",
            port,
            requested_mask,
            completed_mask,
            aux91[0],
            aux91[1],
            auxc1[0],
            auxc1[1],
            ret,
            dev.splitter_worker_state4_mask.load(Ordering::SeqCst)
        ),
    );
    ret
}

/// C `gc570d_splitter_stable_workers_windows_order`
/// (gc570d-splitter.c:6876): walk ports 1 and 2 in that exact order,
/// keeping each port's link prefix and output enable contiguous.
pub fn stable_workers_windows_order(dev: &Gc570dDev) -> i32 {
    let mut completed_mask: u8 = 0;
    let mut p1_03: u8 = 0;
    let mut last_irq: u32 = 0;
    let mut last_status: u32 = 0;

    // Always include port 1 (internal capture leg) if present when it
    // has not yet been programmed for the current source mode.
    if i2c_read8(
        dev,
        &GC570D_SPLITTER_BUS,
        0x6a,
        0x03,
        Some(&mut p1_03),
        Some(&mut last_irq),
        Some(&mut last_status),
    ) == 0
        && (p1_03 & 0x01) != 0
        && (dev.splitter_video_stable_mask.load(Ordering::SeqCst) & 0x02) == 0
    {
        dev.splitter_video_stable_mask
            .fetch_or(0x02, Ordering::SeqCst);
    }

    let requested_mask = (dev.splitter_video_stable_mask.load(Ordering::SeqCst)
        & !dev.splitter_worker_completed_mask.load(Ordering::SeqCst))
        & 0x06;
    if !dev.splitter_video_stable_pending.load(Ordering::SeqCst) || requested_mask == 0 {
        dev.splitter_video_stable_pending
            .store(false, Ordering::SeqCst);
        return -libc::ENODATA;
    }

    let (port, ret) = 'out: {
        for p in 1..3u8 {
            let mut port_03: u8 = 0;
            let mut ret: i32;

            if (requested_mask & (1 << p)) == 0 {
                continue;
            }

            if dev.splitter_pclk[p as usize].load(Ordering::SeqCst) == 0
                || dev.splitter_vclk[p as usize].load(Ordering::SeqCst) == 0
                || (i2c_read8(
                    dev,
                    &GC570D_SPLITTER_BUS,
                    0x68 + 2 * p,
                    0x03,
                    Some(&mut port_03),
                    Some(&mut last_irq),
                    Some(&mut last_status),
                ) == 0
                    && (port_03 & 0x85) != 0x85)
            {
                let mut pclk = dev.splitter_pclk[p as usize].load(Ordering::SeqCst);
                let mut vclk = dev.splitter_vclk[p as usize].load(Ordering::SeqCst);
                let _ = scdt_channel_setup(dev, p, &mut pclk, &mut vclk);
                dev.splitter_pclk[p as usize].store(pclk, Ordering::SeqCst);
                dev.splitter_vclk[p as usize].store(vclk, Ordering::SeqCst);
            }

            ret = stable_worker_link_setup_port(dev, p);
            if ret == -libc::ENODATA {
                msleep(50);
                ret = stable_worker_link_setup_port(dev, p);
            }
            if ret != 0 {
                break 'out (p, ret);
            }
            ret = stable_worker_output_setup_port(dev, p);
            if ret != 0 {
                break 'out (p, ret);
            }
            completed_mask |= 1 << p;
            dev.splitter_worker_completed_mask
                .fetch_or(1 << p, Ordering::SeqCst);
        }

        dev.splitter_video_stable_pending
            .store(false, Ordering::SeqCst);
        dev_info(
            dev.dev_name(),
            &format!(
                "VideoSplitter official-driver ordered stable workers completed: requested={:02x} completed={:02x} order=port1/port2 pending=no",
                requested_mask, completed_mask
            ),
        );
        return 0;
    };

    dev_err(
        dev.dev_name(),
        &format!(
            "VideoSplitter official-driver ordered stable workers failed: port={} requested={:02x} completed={:02x} error={} pending=yes",
            port, requested_mask, completed_mask, ret
        ),
    );
    ret
}

/// C `gc570d_splitter_pump_transient_error` (gc570d-splitter.c:6963).
fn pump_transient_error(ret: i32) -> bool {
    ret == -libc::ENODATA || ret == -libc::EAGAIN || ret == -libc::EALREADY || ret == -libc::ENOLINK
}

/// C `gc570d_splitter_windows_state_pump_once`
/// (gc570d-splitter.c:6980): one 20-ms state-pump pass over a single
/// saved main05 snapshot, in the official driver branch order:
/// receiver, timers, port 1/2 hotplugs, Video Stable, state-4
/// follow-up, ordered workers, RXHDCP_OFF maintenance.
pub fn windows_state_pump_once(dev: &Gc570dDev) -> i32 {
    let preserve_hotplug =
        dev.hdmi1_hotplug_policy.load(Ordering::SeqCst) == GC570D_HOTPLUG_PRESERVE;
    let mut main05: u8 = 0;
    let worker_state4_mask = dev.splitter_worker_state4_mask.load(Ordering::SeqCst);
    let mut last_irq: u32 = 0;
    let mut last_status: u32 = 0;
    let mut events: u32 = 0;
    let mut first_error: i32 = 0;
    let mut ret: i32;

    ret = i2c_read8(
        dev,
        &GC570D_SPLITTER_BUS,
        0x58,
        0x05,
        Some(&mut main05),
        Some(&mut last_irq),
        Some(&mut last_status),
    );
    if ret != 0 {
        return ret;
    }
    dev.splitter_pump_last_main05
        .store(main05, Ordering::SeqCst);

    if (main05 & 0x10) != 0 {
        ret = source_power_event(dev, true);
        if ret == 0 {
            events += 1;
        } else if !pump_transient_error(ret) {
            first_error = ret;
        }
    }

    if (main05 & 0x60) != 0 {
        ret = main_timer_irq(dev);
        if ret == 0 {
            events += 1;
        } else if first_error == 0 && !pump_transient_error(ret) {
            first_error = ret;
        }
    }

    if (main05 & 0x06) != 0 {
        let mut irq10: u8 = 0;

        // Service downstream HPD/RxSense hotplugs before Video Stable.
        if (main05 & 0x04) != 0 {
            ret = i2c_read8(
                dev,
                &GC570D_SPLITTER_BUS,
                0x6c,
                0x10,
                Some(&mut irq10),
                Some(&mut last_irq),
                Some(&mut last_status),
            );
            if ret == 0 && (irq10 & 0x03) != 0 {
                ret = windows_channel2_connect(dev, preserve_hotplug);
                if ret == 0 {
                    events += 1;
                } else if first_error == 0 && !pump_transient_error(ret) {
                    first_error = ret;
                }
            }
        }
        if (main05 & 0x02) != 0 {
            ret = i2c_read8(
                dev,
                &GC570D_SPLITTER_BUS,
                0x6a,
                0x10,
                Some(&mut irq10),
                Some(&mut last_irq),
                Some(&mut last_status),
            );
            if ret == 0 && (irq10 & 0x03) != 0 {
                ret = channel1_irq_on(dev);
                if ret == 0 {
                    events += 1;
                } else if first_error == 0 && !pump_transient_error(ret) {
                    first_error = ret;
                }
            }
        }

        if i2c_read8(
            dev,
            &GC570D_SPLITTER_BUS,
            0x58,
            0x05,
            Some(&mut main05),
            Some(&mut last_irq),
            Some(&mut last_status),
        ) == 0
            && (main05 & 0x06) != 0
        {
            ret = channel_video_stable_irq(dev);
            if ret == 0 {
                events += 1;
            } else if first_error == 0 && !pump_transient_error(ret) {
                first_error = ret;
            }
        }
    }

    // Snapshot taken at pass entry: an output worker below can arm
    // state 4, but the follow-up runs on the next pass.
    if worker_state4_mask != 0 {
        ret = stable_worker_state4_followup(dev, worker_state4_mask);
        if ret == 0 {
            events += 1;
        } else if first_error == 0 && !pump_transient_error(ret) {
            first_error = ret;
        }
    }

    if dev.splitter_video_stable_pending.load(Ordering::SeqCst) {
        ret = stable_workers_windows_order(dev);
        if ret == 0 {
            events += 1;
        } else if first_error == 0 && !pump_transient_error(ret) {
            first_error = ret;
        }
    }

    ret = windows_receiver_hdcp_off_maintain(dev);
    if ret != 0 && first_error == 0 && !pump_transient_error(ret) {
        first_error = ret;
    }

    dev.splitter_pump_events.fetch_add(events, Ordering::SeqCst);
    first_error
}

/// C `gc570d_splitter_windows_state_pump_thread`
/// (gc570d-splitter.c:7078): the 20-ms state pump thread body with
/// idle backoff to 200 ms after 5 consecutive idle passes.
fn windows_state_pump_thread(dev: std::sync::Arc<Gc570dDev>) {
    let mut idle_count: u32 = 0;

    dev_info(
        dev.dev_name(),
        "VideoSplitter official-driver state pump started: interval_ms=20",
    );
    while !crate::runtime::kthread_should_stop() {
        let busy;
        {
            let _g = dev.capture_lock.lock().unwrap_or_else(|e| e.into_inner());
            let prev_events = dev.splitter_pump_events.load(Ordering::SeqCst);
            let ret = windows_state_pump_once(&dev);
            dev.splitter_pump_cycles.fetch_add(1, Ordering::SeqCst);
            busy = (dev.splitter_pump_events.load(Ordering::SeqCst) != prev_events)
                || dev.splitter_video_stable_pending.load(Ordering::SeqCst)
                || dev.splitter_worker_state4_mask.load(Ordering::SeqCst) != 0
                || (dev.splitter_pump_last_main05.load(Ordering::SeqCst) & 0x76) != 0;
            if ret != 0 && ret != -libc::EBUSY {
                dev.splitter_pump_last_error.store(ret, Ordering::SeqCst);
                dev_warn_ratelimited(
                    dev.dev_name(),
                    &format!(
                        "VideoSplitter official-driver state pump pass failed: error={} main05={:02x} cycles={} events={}",
                        ret,
                        dev.splitter_pump_last_main05.load(Ordering::SeqCst),
                        dev.splitter_pump_cycles.load(Ordering::SeqCst),
                        dev.splitter_pump_events.load(Ordering::SeqCst)
                    ),
                );
            }
        }

        // Keep the 20 ms cadence whenever an event was processed or
        // follow-up work is pending; back off to 200 ms after 5
        // consecutive idle passes.
        if busy {
            idle_count = 0;
        } else {
            idle_count = (idle_count + 1).min(9);
        }
        let sleep_ms: u64 = if idle_count < 5 { 20 } else { 200 };

        // C `msleep_interruptible(sleep_ms) && kthread_should_stop()`:
        // sleep in slices so a stop request is honored promptly.
        let mut slept: u64 = 0;
        while slept < sleep_ms {
            if crate::runtime::kthread_should_stop() {
                break;
            }
            msleep(5);
            slept += 5;
        }
        if crate::runtime::kthread_should_stop() {
            break;
        }
    }
    dev_info(
        dev.dev_name(),
        &format!(
            "VideoSplitter official-driver state pump stopped: cycles={} events={} last_main05={:02x} last_error={}",
            dev.splitter_pump_cycles.load(Ordering::SeqCst),
            dev.splitter_pump_events.load(Ordering::SeqCst),
            dev.splitter_pump_last_main05.load(Ordering::SeqCst),
            dev.splitter_pump_last_error.load(Ordering::SeqCst)
        ),
    );
}

/// C `gc570d_splitter_windows_state_pump_stop`
/// (gc570d-splitter.c:7129).
pub fn windows_state_pump_stop(dev: &Gc570dDev) {
    let handle = dev
        .splitter_pump_handle
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take();
    if let Some(h) = handle {
        h.stop();
    }
    dev.splitter_pump_thread.store(false, Ordering::SeqCst);
}

/// C `gc570d_splitter_windows_state_pump_start`
/// (gc570d-splitter.c:7138).
pub fn windows_state_pump_start(dev: &std::sync::Arc<Gc570dDev>) -> i32 {
    if !dev.splitter_receiver_hdcp_off.load(Ordering::SeqCst) {
        return -libc::EAGAIN;
    }
    if dev.splitter_pump_thread.load(Ordering::SeqCst) {
        return -libc::EALREADY;
    }

    dev.splitter_pump_last_main05.store(0, Ordering::SeqCst);
    dev.splitter_pump_cycles.store(0, Ordering::SeqCst);
    dev.splitter_pump_events.store(0, Ordering::SeqCst);
    dev.splitter_scdc_errors.store(0, Ordering::SeqCst);
    dev.splitter_pump_last_error.store(0, Ordering::SeqCst);
    let dev2 = std::sync::Arc::clone(dev);
    let thread = match Kthread::spawn("gc570d-splitter", move || windows_state_pump_thread(dev2)) {
        Ok(t) => t,
        Err(e) => return -e.raw_os_error().unwrap_or(libc::EIO),
    };
    *dev.splitter_pump_handle
        .lock()
        .unwrap_or_else(|e| e.into_inner()) = Some(thread);
    dev.splitter_pump_thread.store(true, Ordering::SeqCst);
    0
}

/// C `gc570d_splitter_eq_start` (gc570d-splitter.c:7248): the official
/// driver state-2 high-speed branch followed by the exact HDMI 2.0
/// EQ-start register sequence.
pub fn eq_start(dev: &Gc570dDev) -> i32 {
    let mut main05: u8 = 0;
    let mut detail05: u8 = 0;
    let mut detail13: u8 = 0;
    let mut detail14: u8 = 0;
    let mut detail19: u8 = 0;
    let mut final05: u8 = 0;
    let mut final13: u8 = 0;
    let mut final14: u8 = 0;
    let mut final19: u8 = 0;
    let mut final20: u8 = 0;
    let mut final22: u8 = 0;
    let mut final30: u8 = 0;
    let mut final54: u8 = 0;
    let mut final55: u8 = 0;
    let mut last_irq: u32 = 0;
    let mut last_status: u32 = 0;
    let mut stage: &str = "validate-state";
    let mut ret: i32;

    'out: {
        ret = i2c_read8(
            dev,
            &GC570D_SPLITTER_BUS,
            0x58,
            0x05,
            Some(&mut main05),
            Some(&mut last_irq),
            Some(&mut last_status),
        );
        if ret != 0 {
            break 'out;
        }
        ret = i2c_read8(
            dev,
            &GC570D_SPLITTER_BUS,
            0x70,
            0x05,
            Some(&mut detail05),
            Some(&mut last_irq),
            Some(&mut last_status),
        );
        if ret != 0 {
            break 'out;
        }
        ret = i2c_read8(
            dev,
            &GC570D_SPLITTER_BUS,
            0x70,
            0x13,
            Some(&mut detail13),
            Some(&mut last_irq),
            Some(&mut last_status),
        );
        if ret != 0 {
            break 'out;
        }
        ret = i2c_read8(
            dev,
            &GC570D_SPLITTER_BUS,
            0x70,
            0x14,
            Some(&mut detail14),
            Some(&mut last_irq),
            Some(&mut last_status),
        );
        if ret != 0 {
            break 'out;
        }
        ret = i2c_read8(
            dev,
            &GC570D_SPLITTER_BUS,
            0x70,
            0x19,
            Some(&mut detail19),
            Some(&mut last_irq),
            Some(&mut last_status),
        );
        if ret != 0 {
            break 'out;
        }
        if (main05 & 0x10) == 0
            || (detail05 & 0x04) == 0
            || (detail13 & 0x1d) != 0x1d
            || (detail14 & 0xc0) != 0xc0
            || (detail19 & 0x30) != 0x30
        {
            ret = -libc::ENODATA;
            break 'out;
        }

        stage = "arm-eq-event";
        ret = splitter_update8(dev, 0x70, 0x53, 0x20, 0x00);
        if ret != 0 {
            break 'out;
        }
        ret = splitter_update8(dev, 0x70, 0x05, 0x20, 0x20);
        if ret != 0 {
            break 'out;
        }

        stage = "eq-bank3-preamble";
        ret = splitter_update8(dev, 0x70, 0x0f, 0x03, 0x03);
        if ret != 0 {
            break 'out;
        }
        ret = splitter_update8(dev, 0x70, 0x20, 0x80, 0x00);
        if ret != 0 {
            break 'out;
        }
        ret = i2c_write8(dev, &GC570D_SPLITTER_BUS, 0x70, 0x22, 0x00);
        if ret != 0 {
            break 'out;
        }
        ret = splitter_update8(dev, 0x70, 0x0f, 0x03, 0x00);
        if ret != 0 {
            break 'out;
        }

        stage = "eq-trigger";
        ret = i2c_write8(dev, &GC570D_SPLITTER_BUS, 0x70, 0x07, 0xff);
        if ret != 0 {
            break 'out;
        }
        ret = i2c_write8(dev, &GC570D_SPLITTER_BUS, 0x70, 0x23, 0xb0);
        if ret != 0 {
            break 'out;
        }
        ret = i2c_write8(dev, &GC570D_SPLITTER_BUS, 0x70, 0x23, 0xa0);
        if ret != 0 {
            break 'out;
        }
        ret = splitter_update8(dev, 0x70, 0x3b, 0x07, 0x03);
        if ret != 0 {
            break 'out;
        }

        stage = "eq-bank3-table";
        ret = splitter_update8(dev, 0x70, 0x0f, 0x03, 0x03);
        if ret != 0 {
            break 'out;
        }
        ret = i2c_write8(dev, &GC570D_SPLITTER_BUS, 0x70, 0x26, 0x00);
        if ret != 0 {
            break 'out;
        }
        ret = i2c_write8(dev, &GC570D_SPLITTER_BUS, 0x70, 0x27, 0x1f);
        if ret != 0 {
            break 'out;
        }
        ret = i2c_write8(dev, &GC570D_SPLITTER_BUS, 0x70, 0x28, 0x1f);
        if ret != 0 {
            break 'out;
        }
        ret = i2c_write8(dev, &GC570D_SPLITTER_BUS, 0x70, 0x29, 0x1f);
        if ret != 0 {
            break 'out;
        }
        ret = splitter_update8(dev, 0x70, 0x2d, 0x07, 0x00);
        if ret != 0 {
            break 'out;
        }
        ret = i2c_write8(dev, &GC570D_SPLITTER_BUS, 0x70, 0x30, 0x80);
        if ret != 0 {
            break 'out;
        }
        ret = i2c_write8(dev, &GC570D_SPLITTER_BUS, 0x70, 0x31, 0xb0);
        if ret != 0 {
            break 'out;
        }
        ret = i2c_write8(dev, &GC570D_SPLITTER_BUS, 0x70, 0x32, 0x43);
        if ret != 0 {
            break 'out;
        }
        ret = i2c_write8(dev, &GC570D_SPLITTER_BUS, 0x70, 0x33, 0x47);
        if ret != 0 {
            break 'out;
        }
        ret = i2c_write8(dev, &GC570D_SPLITTER_BUS, 0x70, 0x34, 0x4b);
        if ret != 0 {
            break 'out;
        }
        ret = i2c_write8(dev, &GC570D_SPLITTER_BUS, 0x70, 0x35, 0x53);
        if ret != 0 {
            break 'out;
        }
        ret = splitter_update8(dev, 0x70, 0x36, 0xc0, 0x00);
        if ret != 0 {
            break 'out;
        }
        ret = i2c_write8(dev, &GC570D_SPLITTER_BUS, 0x70, 0x37, 0x0b);
        if ret != 0 {
            break 'out;
        }
        ret = i2c_write8(dev, &GC570D_SPLITTER_BUS, 0x70, 0x38, 0xf2);
        if ret != 0 {
            break 'out;
        }
        ret = i2c_write8(dev, &GC570D_SPLITTER_BUS, 0x70, 0x39, 0x0d);
        if ret != 0 {
            break 'out;
        }
        ret = splitter_update8(dev, 0x70, 0x4a, 0x80, 0x00);
        if ret != 0 {
            break 'out;
        }
        ret = splitter_update8(dev, 0x70, 0x4b, 0x80, 0x00);
        if ret != 0 {
            break 'out;
        }
        ret = splitter_update8(dev, 0x70, 0x54, 0x80, 0x80);
        if ret != 0 {
            break 'out;
        }
        ret = splitter_update8(dev, 0x70, 0x54, 0x38, 0x38);
        if ret != 0 {
            break 'out;
        }
        ret = i2c_write8(dev, &GC570D_SPLITTER_BUS, 0x70, 0x55, 0x40);
        if ret != 0 {
            break 'out;
        }
        ret = splitter_update8(dev, 0x70, 0x22, 0x04, 0x04);
        if ret != 0 {
            break 'out;
        }

        stage = "verify";
        ret = i2c_read8(
            dev,
            &GC570D_SPLITTER_BUS,
            0x70,
            0x20,
            Some(&mut final20),
            Some(&mut last_irq),
            Some(&mut last_status),
        );
        if ret != 0 {
            break 'out;
        }
        ret = i2c_read8(
            dev,
            &GC570D_SPLITTER_BUS,
            0x70,
            0x22,
            Some(&mut final22),
            Some(&mut last_irq),
            Some(&mut last_status),
        );
        if ret != 0 {
            break 'out;
        }
        ret = i2c_read8(
            dev,
            &GC570D_SPLITTER_BUS,
            0x70,
            0x30,
            Some(&mut final30),
            Some(&mut last_irq),
            Some(&mut last_status),
        );
        if ret != 0 {
            break 'out;
        }
        ret = i2c_read8(
            dev,
            &GC570D_SPLITTER_BUS,
            0x70,
            0x54,
            Some(&mut final54),
            Some(&mut last_irq),
            Some(&mut last_status),
        );
        if ret != 0 {
            break 'out;
        }
        ret = i2c_read8(
            dev,
            &GC570D_SPLITTER_BUS,
            0x70,
            0x55,
            Some(&mut final55),
            Some(&mut last_irq),
            Some(&mut last_status),
        );
        if ret != 0 {
            break 'out;
        }
        ret = splitter_update8(dev, 0x70, 0x0f, 0x03, 0x00);
        if ret != 0 {
            break 'out;
        }

        msleep(20);
        ret = i2c_read8(
            dev,
            &GC570D_SPLITTER_BUS,
            0x70,
            0x05,
            Some(&mut final05),
            Some(&mut last_irq),
            Some(&mut last_status),
        );
        if ret != 0 {
            break 'out;
        }
        ret = i2c_read8(
            dev,
            &GC570D_SPLITTER_BUS,
            0x70,
            0x13,
            Some(&mut final13),
            Some(&mut last_irq),
            Some(&mut last_status),
        );
        if ret != 0 {
            break 'out;
        }
        ret = i2c_read8(
            dev,
            &GC570D_SPLITTER_BUS,
            0x70,
            0x14,
            Some(&mut final14),
            Some(&mut last_irq),
            Some(&mut last_status),
        );
        if ret != 0 {
            break 'out;
        }
        ret = i2c_read8(
            dev,
            &GC570D_SPLITTER_BUS,
            0x70,
            0x19,
            Some(&mut final19),
            Some(&mut last_irq),
            Some(&mut last_status),
        );
        if ret != 0 {
            break 'out;
        }

        dev_info(
            dev.dev_name(),
            &format!(
                "VideoSplitter HDMI 2.0 EQ start completed: initial main05={:02x} detail={:02x}/{:02x}/{:02x}/{:02x} bank3 20={:02x} 22={:02x} 30={:02x} 54={:02x} 55={:02x} final detail={:02x}/{:02x}/{:02x}/{:02x}",
                main05,
                detail05,
                detail13,
                detail14,
                detail19,
                final20,
                final22,
                final30,
                final54,
                final55,
                final05,
                final13,
                final14,
                final19
            ),
        );
        return 0;
    }

    let cleanup_ret = splitter_update8(dev, 0x70, 0x0f, 0x03, 0x00);
    if ret == 0 {
        ret = cleanup_ret;
    }
    dev_err(
        dev.dev_name(),
        &format!(
            "VideoSplitter HDMI 2.0 EQ start failed at {}: {} main05={:02x} detail={:02x}/{:02x}/{:02x}/{:02x}",
            stage, ret, main05, detail05, detail13, detail14, detail19
        ),
    );
    ret
}
