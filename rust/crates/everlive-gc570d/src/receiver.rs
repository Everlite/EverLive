// SPDX-License-Identifier: GPL-2.0-only
//! Port of the EDID tables from `tools/opengc570d-userd/src/gc570d-receiver.c`.
//!
//! More of the IT68051 receiver driver lands here incrementally; for now
//! this module carries the bundled EDID images the splitter bridge code
//! and the ported `tests/test_edid.c` suite depend on.

/// Port of `const u8 gc570d_it68051_edid[256]` (gc570d-receiver.c:124) —
/// the bundled `customer_edidGC570D_4k.bin` payload: 1080p144 base with a
/// CTA extension advertising up to 1440p120. Byte-for-byte identical to C
/// (verified against the ported test suite's checksum expectations:
/// block 0 checksum 0x9a, block 1 checksum 0x81).
pub const GC570D_IT68051_EDID: [u8; 256] = [
    0x00, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x00, 0x06, 0xd8, 0x50, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x08, 0x1e, 0x01, 0x03, 0x80, 0xa0, 0x5a, 0x78, 0xea, 0x08, 0xa5, 0xa2, 0x57, 0x4f, 0xa2, 0x28,
    0x0f, 0x50, 0x54, 0x24, 0x0b, 0x00, 0xd1, 0xc0, 0x3b, 0x80, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01,
    0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x08, 0xe8, 0x00, 0x30, 0xf2, 0x70, 0x5a, 0x80, 0xb0, 0x58,
    0x8a, 0x00, 0x6d, 0x55, 0x21, 0x00, 0x00, 0x1e, 0x0c, 0xdf, 0x80, 0xa0, 0x70, 0x38, 0x40, 0x40,
    0x30, 0x40, 0x35, 0x00, 0x20, 0x2f, 0x21, 0x00, 0x00, 0x1e, 0x00, 0x00, 0x00, 0xfc, 0x00, 0x41,
    0x56, 0x54, 0x20, 0x47, 0x43, 0x35, 0x37, 0x30, 0x2d, 0x44, 0x0a, 0x20, 0x00, 0x00, 0x00, 0xfd,
    0x00, 0x32, 0xf0, 0x1e, 0xde, 0x3c, 0x00, 0x0a, 0x20, 0x20, 0x20, 0x20, 0x20, 0x20, 0x01, 0x9a,
    0x02, 0x03, 0x49, 0xf1, 0x58, 0x61, 0x60, 0x5f, 0x5e, 0x5d, 0x10, 0x1f, 0x5a, 0x3f, 0x05, 0x14,
    0x04, 0x13, 0x11, 0x03, 0x02, 0x01, 0x22, 0x21, 0x20, 0x16, 0x15, 0x07, 0x06, 0x23, 0x0f, 0x07,
    0x07, 0x83, 0x4f, 0x00, 0x00, 0x6d, 0x03, 0x0c, 0x00, 0x10, 0x00, 0x38, 0x3c, 0x20, 0x00, 0x60,
    0x01, 0x02, 0x03, 0x67, 0xd8, 0x5d, 0xc4, 0x01, 0x78, 0x80, 0x03, 0xe2, 0x00, 0xcf, 0xe3, 0x05,
    0xc0, 0x00, 0xe2, 0x0f, 0x03, 0xe3, 0x06, 0x05, 0x01, 0x6f, 0xc2, 0x00, 0xa0, 0xa0, 0xa0, 0x55,
    0x50, 0x30, 0x20, 0x35, 0x00, 0x55, 0x50, 0x21, 0x00, 0x00, 0x1e, 0x9e, 0xe8, 0x00, 0x78, 0xa0,
    0xa0, 0x67, 0x50, 0x08, 0x20, 0x98, 0x04, 0x55, 0x50, 0x21, 0x00, 0x00, 0x1e, 0xfc, 0x7e, 0x80,
    0x88, 0x70, 0x38, 0x12, 0x40, 0x18, 0x20, 0x35, 0x00, 0x20, 0x2f, 0x21, 0x00, 0x00, 0x1e, 0x81,
];

/* ------------------------------------------------------------------ */
/* Receiver I2C helpers (gc570d-receiver.c)                            */
/* ------------------------------------------------------------------ */

use crate::dev::Gc570dDev;
use crate::i2c::{i2c_read8, i2c_write8};
use crate::regs::{I2cBus, GC570D_AUDIO_RATE_HZ, GC570D_I2C_RECEIVER_ADDR8, GC570D_RECEIVER_BUSES};
use std::sync::atomic::Ordering;

/// C `gc570d_receiver_read8`: read one receiver register (slave 0x90).
pub fn receiver_read8(
    dev: &Gc570dDev,
    bus: &I2cBus,
    address: u8,
    value: Option<&mut u8>,
    last_irq: Option<&mut u32>,
    last_status: Option<&mut u32>,
) -> i32 {
    i2c_read8(
        dev,
        bus,
        GC570D_I2C_RECEIVER_ADDR8 as u8,
        address,
        value,
        last_irq,
        last_status,
    )
}

/// C `gc570d_receiver_write8`: write one receiver register (slave 0x90).
pub fn receiver_write8(dev: &Gc570dDev, bus: &I2cBus, address: u8, value: u8) -> i32 {
    i2c_write8(dev, bus, GC570D_I2C_RECEIVER_ADDR8 as u8, address, value)
}

/// C `gc570d_receiver_update8`: read-modify-write of a register mask.
pub fn receiver_update8(dev: &Gc570dDev, bus: &I2cBus, address: u8, mask: u8, value: u8) -> i32 {
    let mut old_value: u8 = 0;
    let mut last_irq: u32 = 0;
    let mut last_status: u32 = 0;
    let ret = receiver_read8(
        dev,
        bus,
        address,
        Some(&mut old_value),
        Some(&mut last_irq),
        Some(&mut last_status),
    );
    if ret != 0 {
        return ret;
    }
    receiver_write8(dev, bus, address, (old_value & !mask) | (value & mask))
}

/* ------------------------------------------------------------------ */
/* IT6802 (channel 1 / HDMI IN 2) driver                               */
/* ------------------------------------------------------------------ */

use crate::dev::{dev_dbg, dev_err, dev_info, dev_warn};
use crate::hw::set_reset_bit;
use crate::receiver_tables::{
    ReceiverInitEntry, CSC_601_FULL, CSC_601_LIMITED, CSC_709_FULL, CSC_709_LIMITED, IT6802_EDID,
    IT6802_INIT_TABLE, IT68051_INIT_TABLE,
};
use crate::regs::GC570D_I2C_EDID_ADDR8;
use crate::runtime::msleep;

fn it6802_edid_verify(dev: &Gc570dDev, bad_byte: &mut usize) -> i32 {
    let bus = &GC570D_RECEIVER_BUSES[1];
    let mut last_irq: u32 = 0;
    let mut last_status: u32 = 0;

    for block in 0..2usize {
        for i in 0..127usize {
            let address = block * 128 + i;
            let mut value: u8 = 0;
            // IT6802 stores 127 payload bytes per block; checksums are registers.
            let ret = i2c_read8(
                dev,
                bus,
                GC570D_I2C_EDID_ADDR8 as u8,
                address as u8,
                Some(&mut value),
                Some(&mut last_irq),
                Some(&mut last_status),
            );
            if ret != 0 || value != IT6802_EDID[address] {
                *bad_byte = address;
                return if ret != 0 { ret } else { -libc::EILSEQ };
            }
        }
    }
    0
}

/// C `gc570d_it6802_program_edid`.
pub fn it6802_program_edid(dev: &Gc570dDev) -> i32 {
    let bus = &GC570D_RECEIVER_BUSES[1];
    let mut bad_byte: usize = 0;

    for block in 0..2usize {
        for i in 0..127usize {
            let address = block * 128 + i;
            let ret = i2c_write8(
                dev,
                bus,
                GC570D_I2C_EDID_ADDR8 as u8,
                address as u8,
                IT6802_EDID[address],
            );
            if ret != 0 {
                dev_err(
                    dev.dev_name(),
                    &format!("IT6802 EDID write failed at byte {}: {}", address, ret),
                );
                return ret;
            }
        }
    }

    // EDID RAM patch/checksum registers used by IT6802 EDIDRAMInitial().
    for (reg, val) in [
        (0xc1u8, 0xa3u8),
        (0xc2, 0x20),
        (0xc3, 0x00),
        (0xc4, IT6802_EDID[127]),
        (0xc5, IT6802_EDID[255]),
        (0xc6, 0xa3),
        (0xc7, 0x30),
        (0xc8, IT6802_EDID[127]),
        (0xc9, IT6802_EDID[255].wrapping_sub(0x10)),
    ] {
        let ret = receiver_write8(dev, bus, reg, val);
        if ret != 0 {
            return ret;
        }
    }

    let ret = it6802_edid_verify(dev, &mut bad_byte);
    if ret != 0 {
        dev_err(
            dev.dev_name(),
            &format!(
                "IT6802 EDID verification failed at byte {}: {}",
                bad_byte, ret
            ),
        );
        return ret;
    }

    dev_info(
        dev.dev_name(),
        &format!(
            "IT6802 AVerMedia FHD EDID programmed and verified, port0 checksums=0x{:02x}/0x{:02x}",
            IT6802_EDID[127], IT6802_EDID[255]
        ),
    );
    0
}

/// C `gc570d_it6802_link_status`.
pub fn it6802_link_status(dev: &Gc570dDev, source_5v: &mut bool, scdt: &mut bool) -> i32 {
    let bus = &GC570D_RECEIVER_BUSES[1];
    let mut reg0a: u8 = 0;
    let mut last_irq: u32 = 0;
    let mut last_status: u32 = 0;

    let ret = receiver_read8(
        dev,
        bus,
        0x0a,
        Some(&mut reg0a),
        Some(&mut last_irq),
        Some(&mut last_status),
    );
    if ret != 0 {
        return ret;
    }

    *source_5v = reg0a & 0x01 != 0;
    *scdt = reg0a & 0x80 != 0;
    0
}

/// C `gc570d_it6802_set_hpd`.
fn it6802_set_hpd(dev: &Gc570dDev, high: bool) -> i32 {
    let bus = &GC570D_RECEIVER_BUSES[1];
    let mut reg0a: u8 = 0;
    let mut last_irq: u32 = 0;
    let mut last_status: u32 = 0;

    let ret = receiver_read8(
        dev,
        bus,
        0x0a,
        Some(&mut reg0a),
        Some(&mut last_irq),
        Some(&mut last_status),
    );
    if ret != 0 {
        return ret;
    }

    // Without source 5 V, the official driver leaves the HPD output tri-stated.
    let hpd: u8 = if reg0a & 0x01 != 0 {
        if high {
            0x03
        } else {
            0x01
        }
    } else {
        0
    };

    let ret = receiver_update8(dev, bus, 0x0f, 0x03, 0x01);
    if ret != 0 {
        return ret;
    }
    let ret = receiver_update8(dev, bus, 0xb0, 0x03, hpd);
    let restore_ret = receiver_update8(dev, bus, 0x0f, 0x03, 0x00);
    if ret != 0 {
        ret
    } else {
        restore_ret
    }
}

/// C `gc570d_it6802_pulse_hpd`.
pub fn it6802_pulse_hpd(dev: &Gc570dDev) -> i32 {
    let ret = it6802_set_hpd(dev, false);
    if ret != 0 {
        dev_err(
            dev.dev_name(),
            &format!("IT6802 failed to drive HPD low: {}", ret),
        );
        return ret;
    }
    msleep(300);
    let ret = it6802_set_hpd(dev, true);
    if ret != 0 {
        dev_err(
            dev.dev_name(),
            &format!("IT6802 failed to drive HPD high: {}", ret),
        );
        return ret;
    }

    dev_info(dev.dev_name(), "IT6802 HPD low/high pulse completed");
    0
}

/// C `gc570d_it6802_audio_rate`.
pub fn it6802_audio_rate(code: u8) -> u32 {
    match code {
        0x0 => 44100,
        0x2 => 48000,
        0x3 => 32000,
        0x4 => 88200,
        0x6 => 24000,
        0xa => 96000,
        0xc => 176400,
        0xe => 192000,
        _ => 0,
    }
}

/// C `gc570d_it6802_audio_output_set`.
pub fn it6802_audio_output_set(dev: &Gc570dDev, enable: bool) -> i32 {
    let bus = &GC570D_RECEIVER_BUSES[1];
    let mut last_irq: u32 = 0;
    let mut last_status: u32 = 0;

    if !enable {
        let ret = receiver_update8(dev, bus, 0x52, 0x1f, 0x1f);
        if ret != 0 {
            return ret;
        }
        dev_info(dev.dev_name(), "IT6802 audio output disabled");
        return 0;
    }

    let mut regaa: u8 = 0;
    let mut regab: u8 = 0;
    let mut regae: u8 = 0;
    let mut ret = receiver_read8(
        dev,
        bus,
        0xaa,
        Some(&mut regaa),
        Some(&mut last_irq),
        Some(&mut last_status),
    );
    if ret == 0 {
        ret = receiver_read8(
            dev,
            bus,
            0xab,
            Some(&mut regab),
            Some(&mut last_irq),
            Some(&mut last_status),
        );
    }
    if ret == 0 {
        ret = receiver_read8(
            dev,
            bus,
            0xae,
            Some(&mut regae),
            Some(&mut last_irq),
            Some(&mut last_status),
        );
    }
    if ret != 0 {
        return ret;
    }
    if regaa & 0x80 == 0 {
        dev_dbg(dev.dev_name(), "IT6802 audio output requires valid audio");
        return -libc::ENODATA;
    }
    if (regaa & (0x40 | 0x20)) != 0 || (regab & 0x01) != 0 {
        dev_dbg(
            dev.dev_name(),
            "IT6802 audio output currently supports LPCM only",
        );
        return -libc::EOPNOTSUPP;
    }
    if it6802_audio_rate(regae & 0x0f) == 0 {
        dev_dbg(dev.dev_name(), "IT6802 reported an unknown audio rate code");
        return -libc::EINVAL;
    }

    // RequestAudio and WaitForReady transitions from the official driver.
    ret = receiver_update8(dev, bus, 0x52, 0x1f, 0x1f);
    if ret == 0 {
        ret = receiver_update8(dev, bus, 0x54, 0x70, 0x10);
    }
    if ret == 0 {
        ret = receiver_update8(dev, bus, 0x7d, 0x10, 0x00);
    }
    if ret == 0 {
        ret = receiver_update8(dev, bus, 0x7d, 0x20, 0x20);
    }
    if ret == 0 {
        ret = receiver_update8(dev, bus, 0x10, 0x02, 0x02);
    }
    if ret == 0 {
        ret = receiver_update8(dev, bus, 0x10, 0x02, 0x00);
    }
    let mut infoframe: u8 = 0;
    if ret == 0 {
        ret = receiver_read8(
            dev,
            bus,
            0x7b,
            Some(&mut infoframe),
            Some(&mut last_irq),
            Some(&mut last_status),
        );
    }
    for _ in 0..4 {
        if ret != 0 {
            break;
        }
        ret = receiver_write8(dev, bus, 0x7b, infoframe);
    }
    if ret == 0 {
        ret = receiver_update8(dev, bus, 0x7d, 0x10, 0x10);
    }
    if ret == 0 {
        ret = receiver_update8(dev, bus, 0x7d, 0x10, 0x00);
    }
    if ret != 0 {
        // mute:
        receiver_update8(dev, bus, 0x52, 0x1f, 0x1f);
        return ret;
    }

    msleep(210);
    ret = receiver_update8(dev, bus, 0x52, 0x1f, 0x00);
    if ret != 0 {
        receiver_update8(dev, bus, 0x52, 0x1f, 0x1f);
        return ret;
    }

    dev_info(
        dev.dev_name(),
        &format!(
            "IT6802 LPCM audio output enabled, channels_code={} rate={}",
            regaa & 0x0f,
            it6802_audio_rate(regae & 0x0f)
        ),
    );
    0
}

/// C `gc570d_it6802_read_page`.
fn it6802_read_page(dev: &Gc570dDev, page: u8, address: u8, value: &mut u8) -> i32 {
    let bus = &GC570D_RECEIVER_BUSES[1];
    let mut last_irq: u32 = 0;
    let mut last_status: u32 = 0;

    let ret = receiver_update8(dev, bus, 0x0f, 0x03, page);
    if ret != 0 {
        return ret;
    }
    let ret = receiver_read8(
        dev,
        bus,
        address,
        Some(value),
        Some(&mut last_irq),
        Some(&mut last_status),
    );
    let restore_ret = receiver_update8(dev, bus, 0x0f, 0x03, 0x00);
    if ret != 0 {
        ret
    } else {
        restore_ret
    }
}

/// C `gc570d_vic_frame_rate`: the IT6802 does not expose a directly
/// measured frame rate; its AVI VIC identifies the CEA mode. Zero means
/// "unknown".
pub fn vic_frame_rate(vic: u8) -> u16 {
    match vic {
        1..=16 | 35..=36 => 60,
        17..=31 | 37..=39 => 50,
        32 | 60 => 24,
        33 | 61 => 25,
        34 | 62 => 30,
        40..=45 | 64 => 100,
        46..=51 | 63 => 120,
        52..=55 => 200,
        56..=59 => 240,
        _ => 0,
    }
}

/// C `gc570d_it6802_frame_rate`.
pub fn it6802_frame_rate(dev: &Gc570dDev, frame_rate: &mut u16) -> i32 {
    let mut vic: u8 = 0;
    let ret = it6802_read_page(dev, 2, 0x18, &mut vic);
    if ret != 0 {
        return ret;
    }
    *frame_rate = vic_frame_rate(vic);
    0
}

/// C `gc570d_it6802_write_csc`.
fn it6802_write_csc(dev: &Gc570dDev, matrix: &[u8]) -> i32 {
    let bus = &GC570D_RECEIVER_BUSES[1];
    let mut last_irq: u32 = 0;
    let mut last_status: u32 = 0;

    let mut ret = receiver_update8(dev, bus, 0x0f, 0x03, 0x01);
    if ret != 0 {
        return ret;
    }
    for (i, b) in matrix.iter().enumerate() {
        ret = receiver_write8(dev, bus, 0x70 + i as u8, *b);
        if ret != 0 {
            break;
        }
    }
    for (i, b) in matrix.iter().enumerate() {
        if ret != 0 {
            break;
        }
        let mut value: u8 = 0;
        ret = receiver_read8(
            dev,
            bus,
            0x70 + i as u8,
            Some(&mut value),
            Some(&mut last_irq),
            Some(&mut last_status),
        );
        if ret == 0 && value != *b {
            dev_err(
                dev.dev_name(),
                &format!(
                    "IT6802 CSC verify failed at 0x{:02x}: expected=0x{:02x} actual=0x{:02x}",
                    0x70 + i,
                    b,
                    value
                ),
            );
            ret = -libc::EILSEQ;
        }
    }
    let restore_ret = receiver_update8(dev, bus, 0x0f, 0x03, 0x00);
    if ret != 0 {
        ret
    } else {
        restore_ret
    }
}

/// C `gc570d_it6802_format_init`.
pub fn it6802_format_init(dev: &Gc570dDev) -> i32 {
    let bus = &GC570D_RECEIVER_BUSES[1];
    let mut avi_colorspace: u8 = 0;
    let mut avi_colorimetry: u8 = 0;
    let mut avi_quantization: u8 = 0;
    let mut avi_vic: u8 = 0;

    let mut ret = it6802_read_page(dev, 2, 0x15, &mut avi_colorspace);
    if ret != 0 {
        return ret;
    }
    ret = it6802_read_page(dev, 2, 0x16, &mut avi_colorimetry);
    if ret != 0 {
        return ret;
    }
    ret = it6802_read_page(dev, 2, 0x17, &mut avi_quantization);
    if ret != 0 {
        return ret;
    }
    ret = it6802_read_page(dev, 2, 0x18, &mut avi_vic);
    if ret != 0 {
        return ret;
    }

    let input_mode = (avi_colorspace >> 5) & 0x03;
    let bt709 = if (avi_colorimetry & 0xc0) == 0x80 {
        true
    } else if (avi_colorimetry & 0xc0) == 0x40 {
        false
    } else if avi_vic >= 60 {
        true
    } else {
        // SetColorimetryByInfoFrame() fallback for an unspecified AVI C
        // field. u128 shift keeps vic >= 64 well-defined (C's BIT_ULL(vic)
        // is UB there; vic < 64 matches exactly).
        (0x0fff3c787fe6ffceu128 >> avi_vic) & 1 == 0
    };
    let limited = ((avi_quantization >> 2) & 0x03) == 1;
    dev.video_input_frame_rate
        .store(vic_frame_rate(avi_vic) as u32, Ordering::SeqCst);

    // The official driver clears reg71[2] before selecting the physical
    // output mode.
    ret = receiver_update8(dev, bus, 0x71, 0x04, 0x00);
    if ret != 0 {
        return ret;
    }

    if input_mode == 0 {
        let matrix: &[u8; 21] = if bt709 {
            if limited {
                &CSC_709_LIMITED
            } else {
                &CSC_709_FULL
            }
        } else if limited {
            &CSC_601_LIMITED
        } else {
            &CSC_601_FULL
        };
        ret = it6802_write_csc(dev, matrix);
        if ret != 0 {
            return ret;
        }
        ret = receiver_update8(dev, bus, 0x65, 0x03, 0x02);
    } else {
        ret = receiver_update8(dev, bus, 0x65, 0x03, 0x00);
    }
    if ret != 0 {
        return ret;
    }

    ret = receiver_update8(dev, bus, 0x67, 0x07, 0x00);
    if ret != 0 {
        return ret;
    }
    ret = receiver_update8(dev, bus, 0x51, 0x80, 0x00);
    if ret != 0 {
        return ret;
    }
    // The official driver uses a 24-bit YUV444 bus here; VIP performs
    // YUY2 packing.
    ret = receiver_update8(dev, bus, 0x65, 0x30, 0x20);
    if ret != 0 {
        return ret;
    }

    dev_info(
        dev.dev_name(),
        &format!(
            "IT6802 output format initialized: input={} vic={} bt709={} limited={} output=YUV444",
            input_mode, avi_vic, bt709 as u8, limited as u8
        ),
    );
    0
}

/// C `gc570d_it6802_output_enable`.
pub fn it6802_output_enable(dev: &Gc570dDev) -> i32 {
    let bus = &GC570D_RECEIVER_BUSES[1];
    let mut last_irq: u32 = 0;
    let mut last_status: u32 = 0;
    let mut link_status: u8 = 0;
    let mut video_mode: u8 = 0;

    let mut ret = receiver_read8(
        dev,
        bus,
        0x0a,
        Some(&mut link_status),
        Some(&mut last_irq),
        Some(&mut last_status),
    );
    if ret != 0 {
        return ret;
    }
    if link_status & 0x80 == 0 {
        dev_dbg(dev.dev_name(), "IT6802 output enable requires SCDT");
        return -libc::ENOLINK;
    }

    ret = receiver_read8(
        dev,
        bus,
        0x99,
        Some(&mut video_mode),
        Some(&mut last_irq),
        Some(&mut last_status),
    );
    if ret != 0 {
        return ret;
    }
    let color_clock: u8 = if (video_mode & 0xf0) == 0x50 {
        0x04
    } else if (video_mode & 0xf0) == 0x60 {
        0x08
    } else {
        0
    };

    // Stable-signal transition in CVDecITE6802::SetState(10).
    ret = receiver_update8(dev, bus, 0x65, 0x0c, color_clock);
    if ret != 0 {
        return ret;
    }
    ret = receiver_update8(dev, bus, 0x64, 0x80, 0x80);
    if ret != 0 {
        return ret;
    }
    ret = receiver_update8(dev, bus, 0x64, 0x80, 0x00);
    if ret != 0 {
        return ret;
    }
    msleep(50);
    ret = receiver_update8(dev, bus, 0x53, 0x0f, 0x00);
    if ret != 0 {
        return ret;
    }
    ret = receiver_update8(dev, bus, 0x52, 0x1f, 0x1f);
    if ret != 0 {
        return ret;
    }
    ret = receiver_write8(dev, bus, 0x84, 0x8f);
    if ret != 0 {
        return ret;
    }
    ret = receiver_write8(dev, bus, 0x6a, 0x81);
    if ret != 0 {
        return ret;
    }

    dev_info(
        dev.dev_name(),
        &format!(
            "IT6802 stable output transition completed, mode=0x{:02x}",
            video_mode
        ),
    );
    0
}

/// C `gc570d_it6802_init`.
pub fn it6802_init(dev: &Gc570dDev) -> i32 {
    let bus = &GC570D_RECEIVER_BUSES[1];

    for (i, entry) in IT6802_INIT_TABLE.iter().enumerate() {
        let ReceiverInitEntry {
            address,
            mask,
            value,
        } = *entry;
        let ret = receiver_update8(dev, bus, address, mask, value);
        if ret != 0 {
            dev_err(
                dev.dev_name(),
                &format!(
                    "IT6802 init failed at entry {} register 0x{:02x}: {}",
                    i, address, ret
                ),
            );
            return ret;
        }
    }

    // Tail of CVDecITE6802::Init after the base table.
    let mut ret = receiver_update8(dev, bus, 0xc0, 0x20, 0x20);
    if ret != 0 {
        return ret;
    }
    msleep(1);
    ret = receiver_update8(dev, bus, 0xc0, 0x20, 0x00);
    if ret != 0 {
        return ret;
    }
    ret = receiver_update8(dev, bus, 0x51, 0x01, 0x00);
    if ret != 0 {
        return ret;
    }

    dev_info(
        dev.dev_name(),
        "IT6802 minimal initialization table completed",
    );
    0
}

/* ------------------------------------------------------------------ */
/* IT68051 (channel 0 / HDMI IN 1) driver                              */
/* ------------------------------------------------------------------ */

pub const IT68051_REG_CHIP_REV: u8 = 0x00;
pub const IT68051_REG_SYS_RESET: u8 = 0x4b;
pub const IT68051_REG_PORT0_RESET: u8 = 0x6b;
pub const IT68051_REG_OUTPUT_WIDTH_LATCH: u8 = 0xc0;
pub const IT68051_REG_OUTPUT_CLK_CTRL: u8 = 0xc1;
pub const IT68051_REG_EDID_LATCH_CTRL: u8 = 0xc5;
pub const IT68051_REG_VSDB_ADDR: u8 = 0xc6;
pub const IT68051_REG_PHYS_ADDR_AB: u8 = 0xc7;
pub const IT68051_REG_PHYS_ADDR_CD: u8 = 0xc8;
pub const IT68051_REG_BLOCK0_CHECKSUM: u8 = 0xc9;
pub const IT68051_REG_BLOCK1_CHECKSUM: u8 = 0xca;

pub const EDID_BLOCK_SIZE: usize = 128;
pub const EDID_BLOCK_PAYLOAD_SIZE: usize = 127;
pub const IT68051_VSDB_DEFAULT_ADDR: u8 = 0xa9;
pub const IT68051_EDID_RAM_ENABLE: u8 = 0xa9;

/// C `gc570d_it68051_select_page`.
pub fn it68051_select_page(dev: &Gc570dDev, page: u8) -> i32 {
    receiver_update8(dev, &GC570D_RECEIVER_BUSES[0], 0x0f, 0x07, page)
}

/// C `gc570d_it68051_apply_base_table`.
pub fn it68051_apply_base_table(dev: &Gc570dDev) -> i32 {
    let bus = &GC570D_RECEIVER_BUSES[0];
    let table = IT68051_INIT_TABLE;
    let mut i = 0usize;

    while i + 2 < table.len() {
        let address = table[i];
        let mask = table[i + 1];
        let value = table[i + 2];

        if address == 0xff {
            break;
        }
        let ret = receiver_update8(dev, bus, address, mask, value);
        if ret != 0 {
            dev_err(
                dev.dev_name(),
                &format!(
                    "IT68051 base init failed at entry {} register 0x{:02x}: {}",
                    i / 3,
                    address,
                    ret
                ),
            );
            // Best-effort page-0 recovery for later diagnostics.
            receiver_update8(dev, bus, 0x0f, 0x07, 0x00);
            return ret;
        }
        i += 3;
    }

    let ret = receiver_update8(dev, bus, 0x0f, 0x07, 0x00);
    if ret == 0 {
        dev_info(
            dev.dev_name(),
            &format!(
                "IT68051 base table completed: {} entries, page 0 restored",
                i / 3
            ),
        );
    }
    ret
}

fn it68051_edid_verify(dev: &Gc570dDev, bad_byte: &mut usize) -> i32 {
    let bus = &GC570D_RECEIVER_BUSES[0];
    let mut last_irq: u32 = 0;
    let mut last_status: u32 = 0;

    for block in 0..2usize {
        for i in 0..EDID_BLOCK_PAYLOAD_SIZE {
            let address = block * EDID_BLOCK_SIZE + i;
            let mut value: u8 = 0;
            let ret = i2c_read8(
                dev,
                bus,
                GC570D_I2C_EDID_ADDR8 as u8,
                address as u8,
                Some(&mut value),
                Some(&mut last_irq),
                Some(&mut last_status),
            );
            if ret != 0 || value != GC570D_IT68051_EDID[address] {
                *bad_byte = address;
                return if ret != 0 { ret } else { -libc::EILSEQ };
            }
        }
    }
    0
}

/// C `gc570d_it68051_calculate_edid_checksums`.
fn it68051_calculate_edid_checksums(out_blk0: Option<&mut u8>, out_blk1: Option<&mut u8>) -> i32 {
    let mut blk0: u8 = 0;
    let mut blk1: u8 = 0;

    for i in 0..EDID_BLOCK_PAYLOAD_SIZE {
        blk0 = blk0.wrapping_sub(GC570D_IT68051_EDID[i]);
        blk1 = blk1.wrapping_sub(GC570D_IT68051_EDID[EDID_BLOCK_SIZE + i]);
    }
    if blk0 != GC570D_IT68051_EDID[EDID_BLOCK_PAYLOAD_SIZE]
        || blk1 != GC570D_IT68051_EDID[EDID_BLOCK_SIZE + EDID_BLOCK_PAYLOAD_SIZE]
    {
        return -libc::EILSEQ;
    }

    if let Some(p) = out_blk0 {
        *p = blk0;
    }
    if let Some(p) = out_blk1 {
        *p = blk1;
    }
    0
}

fn it68051_write_edid_blocks(dev: &Gc570dDev, bus: &I2cBus) -> i32 {
    for block in 0..2usize {
        for i in 0..EDID_BLOCK_PAYLOAD_SIZE {
            let address = block * EDID_BLOCK_SIZE + i;
            let ret = i2c_write8(
                dev,
                bus,
                GC570D_I2C_EDID_ADDR8 as u8,
                address as u8,
                GC570D_IT68051_EDID[address],
            );
            if ret != 0 {
                dev_err(
                    dev.dev_name(),
                    &format!(
                        "IT68051 EDID write failed at addr 0x{:02x} byte {} (val 0x{:02x}): {}",
                        GC570D_I2C_EDID_ADDR8, address, GC570D_IT68051_EDID[address], ret
                    ),
                );
                return ret;
            }
        }
    }
    0
}

fn it68051_program_port_registers(
    dev: &Gc570dDev,
    bus: &I2cBus,
    block0_checksum: u8,
    block1_checksum: u8,
    port1_checksum: u8,
) -> i32 {
    // Program Port 0 (Page 0) checksums and VSDB physical address (1.0.0.0).
    let mut ret = it68051_select_page(dev, 0);
    if ret != 0 {
        return ret;
    }
    for (reg, val) in [
        (IT68051_REG_BLOCK0_CHECKSUM, block0_checksum),
        (IT68051_REG_VSDB_ADDR, IT68051_VSDB_DEFAULT_ADDR),
        (IT68051_REG_PHYS_ADDR_AB, 0x10),
        (IT68051_REG_PHYS_ADDR_CD, 0x00),
        (IT68051_REG_BLOCK1_CHECKSUM, block1_checksum),
    ] {
        ret = receiver_write8(dev, bus, reg, val);
        if ret != 0 {
            return ret;
        }
    }

    // Program Port 1 (Page 4) checksums and VSDB physical address (2.0.0.0).
    ret = it68051_select_page(dev, 4);
    if ret != 0 {
        return ret;
    }
    for (reg, val) in [
        (IT68051_REG_BLOCK0_CHECKSUM, block0_checksum),
        (IT68051_REG_PHYS_ADDR_AB, 0x20),
        (IT68051_REG_PHYS_ADDR_CD, 0x00),
        (IT68051_REG_BLOCK1_CHECKSUM, port1_checksum),
    ] {
        ret = receiver_write8(dev, bus, reg, val);
        if ret != 0 {
            return ret;
        }
    }

    0
}

fn it68051_latch_edid(dev: &Gc570dDev, bus: &I2cBus) -> i32 {
    // Latch updated shared EDID on port 0 and port 1.
    let mut ret = it68051_select_page(dev, 0);
    if ret != 0 {
        return ret;
    }
    ret = receiver_update8(dev, bus, IT68051_REG_EDID_LATCH_CTRL, 0x01, 0x00);
    if ret != 0 {
        return ret;
    }

    ret = it68051_select_page(dev, 4);
    if ret != 0 {
        return ret;
    }
    ret = receiver_update8(dev, bus, IT68051_REG_EDID_LATCH_CTRL, 0x01, 0x00);
    if ret != 0 {
        return ret;
    }

    // HPD pulse toggles to trigger source re-read on both ports.
    ret = it68051_select_page(dev, 0);
    if ret != 0 {
        return ret;
    }
    ret = receiver_update8(dev, bus, IT68051_REG_EDID_LATCH_CTRL, 0x10, 0x10);
    if ret != 0 {
        return ret;
    }
    msleep(1);
    ret = receiver_update8(dev, bus, IT68051_REG_EDID_LATCH_CTRL, 0x10, 0x00);
    if ret != 0 {
        return ret;
    }

    ret = it68051_select_page(dev, 4);
    if ret != 0 {
        return ret;
    }
    ret = receiver_update8(dev, bus, IT68051_REG_EDID_LATCH_CTRL, 0x10, 0x10);
    if ret != 0 {
        return ret;
    }
    msleep(1);
    ret = receiver_update8(dev, bus, IT68051_REG_EDID_LATCH_CTRL, 0x10, 0x00);
    if ret != 0 {
        return ret;
    }

    // Configure official driver defaults on page 1.
    ret = it68051_select_page(dev, 1);
    if ret != 0 {
        return ret;
    }
    ret = receiver_update8(dev, bus, IT68051_REG_OUTPUT_WIDTH_LATCH, 0x01, 0x00);
    if ret != 0 {
        return ret;
    }
    ret = receiver_update8(dev, bus, IT68051_REG_OUTPUT_WIDTH_LATCH, 0x06, 0x02);
    if ret != 0 {
        return ret;
    }
    ret = receiver_update8(dev, bus, IT68051_REG_OUTPUT_CLK_CTRL, 0x02, 0x00);
    if ret != 0 {
        return ret;
    }
    ret = receiver_update8(dev, bus, IT68051_REG_OUTPUT_CLK_CTRL, 0x20, 0x00);
    if ret != 0 {
        return ret;
    }

    ret = it68051_select_page(dev, 0);
    if ret != 0 {
        return ret;
    }
    receiver_update8(dev, bus, IT68051_REG_PORT0_RESET, 0x0c, 0x08)
}

/// C `gc570d_it68051_program_edid`.
pub fn it68051_program_edid(dev: &Gc570dDev) -> i32 {
    let bus = &GC570D_RECEIVER_BUSES[0];
    let mut block0_checksum: u8 = 0;
    let mut block1_checksum: u8 = 0;
    let mut bad_byte: usize = 0;

    let mut ret =
        it68051_calculate_edid_checksums(Some(&mut block0_checksum), Some(&mut block1_checksum));
    if ret != 0 {
        return ret;
    }
    let port1_checksum = block1_checksum.wrapping_sub(0x10);

    // The official driver enables the internal EDID RAM at write address 0xa8.
    'program: {
        ret = it68051_select_page(dev, 0);
        if ret != 0 {
            break 'program;
        }
        ret = receiver_update8(dev, bus, IT68051_REG_CHIP_REV, 0x88, 0x00);
        if ret != 0 {
            break 'program;
        }
        ret = receiver_write8(dev, bus, IT68051_REG_SYS_RESET, IT68051_EDID_RAM_ENABLE);
        if ret != 0 {
            break 'program;
        }

        let mut attempt = 1;
        loop {
            ret = it68051_write_edid_blocks(dev, bus);
            if ret != 0 {
                break 'program;
            }

            ret = it68051_program_port_registers(
                dev,
                bus,
                block0_checksum,
                block1_checksum,
                port1_checksum,
            );
            if ret != 0 {
                break 'program;
            }

            ret = it68051_edid_verify(dev, &mut bad_byte);
            if ret == 0 {
                break;
            }

            dev_warn(
                dev.dev_name(),
                &format!(
                    "IT68051 EDID verification failed at byte {}: {} (attempt {}/3); retrying write...",
                    bad_byte, ret, attempt
                ),
            );
            if attempt == 3 {
                dev_err(
                    dev.dev_name(),
                    &format!(
                        "IT68051 EDID verification failed after 3 attempts at byte {}: {}",
                        bad_byte, ret
                    ),
                );
                break 'program;
            }
            msleep(5);
            attempt += 1;
        }

        ret = it68051_latch_edid(dev, bus);
    }

    // out_restore_page:
    let restore_ret = it68051_select_page(dev, 0);
    if restore_ret != 0 && ret == 0 {
        ret = restore_ret;
    }
    if ret == 0 {
        dev_info(
            dev.dev_name(),
            &format!(
                "IT68051 4K EDID programmed and verified, checksums=0x{:02x}/0x{:02x} port1=0x{:02x}",
                block0_checksum, block1_checksum, port1_checksum
            ),
        );
    } else {
        dev_err(
            dev.dev_name(),
            &format!(
                "IT68051 EDID programming failed or restored with error: {}",
                ret
            ),
        );
    }
    ret
}

/// C `gc570d_it68051_pulse_hpd`.
pub fn it68051_pulse_hpd(dev: &Gc570dDev) -> i32 {
    let bus = &GC570D_RECEIVER_BUSES[0];
    let mut last_irq: u32 = 0;
    let mut last_status: u32 = 0;
    let mut reg13: u8 = 0;

    // Record the port-0 state used by the official driver before driving HPD.
    let mut ret = it68051_select_page(dev, 0);
    if ret != 0 {
        return ret;
    }
    ret = receiver_read8(
        dev,
        bus,
        0x13,
        Some(&mut reg13),
        Some(&mut last_irq),
        Some(&mut last_status),
    );
    if ret != 0 {
        return ret;
    }
    // The official driver maps port-0 HPD to bridge GPIO bank 0, bit 7.
    {
        let _g = dev.i2c_lock.lock().unwrap_or_else(|e| e.into_inner());
        set_reset_bit(dev, 7, false);
    }
    msleep(300);
    {
        let _g = dev.i2c_lock.lock().unwrap_or_else(|e| e.into_inner());
        set_reset_bit(dev, 7, true);
    }
    msleep(2);

    dev_info(
        dev.dev_name(),
        &format!(
            "IT68051 HPD low/high pulse completed, source reg13=0x{:02x}",
            reg13
        ),
    );
    0
}

/* ------------------------------------------------------------------ */
/* IT68051 stable-state video output (STATEV_VidStable reconstruction) */
/* ------------------------------------------------------------------ */

/// C `gc570d_it68051_video_output_on` (gc570d-receiver.c:1924).
///
/// Full reconstruction of the official driver's STATEV_VidStable output
/// setup: signal-lock gate, AVI decode, splitter timing measurement,
/// dual-pixel selection, the official-driver prologue, CSC selection,
/// AVMute assert/deferred-release, and the receiver-state cache update.
pub fn it68051_video_output_on(dev: &Gc570dDev) -> i32 {
    const YUV_BT2020_TO_RGB_FULL_CSC: [u8; 22] = [
        0x04, 0x00, 0xa7, 0x4f, 0x09, 0xcc, 0x3a, 0x7e, 0x3e, 0x4f, 0x09, 0x69, 0x0d, 0x0b, 0x00,
        0x4f, 0x09, 0xfe, 0x3f, 0x1d, 0x11, 0x00,
    ];
    const YUV_BT709_TO_RGB_FULL_CSC: [u8; 22] = [
        0x04, 0x00, 0xa7, 0x4f, 0x09, 0xbb, 0x3b, 0x4c, 0x3e, 0x4f, 0x09, 0x58, 0x0e, 0x00, 0x00,
        0x4f, 0x09, 0x00, 0x00, 0xec, 0x10, 0x00,
    ];
    const YUV_BT601_TO_RGB_FULL_CSC: [u8; 22] = [
        0x04, 0x00, 0xa7, 0x4f, 0x09, 0x81, 0x39, 0xdd, 0x3c, 0x4f, 0x09, 0xc4, 0x0c, 0x00, 0x00,
        0x4f, 0x09, 0x00, 0x00, 0x17, 0x10, 0x00,
    ];

    let bus = &GC570D_RECEIVER_BUSES[0];
    let mut last_irq: u32 = 0;
    let mut last_status: u32 = 0;
    let mut reg19: u8 = 0;
    let mut avi15: u8 = 0;
    let mut avi16: u8 = 0;
    let mut avi17: u8 = 0;
    let mut mode: u8 = 0;
    let mut c5: u8 = 0;
    let mut c6: u8 = 0;
    let mut avmute_packet: u8 = 0;
    let mut avmute_control: u8 = 0;
    // Assigned unconditionally inside the 'out block before any read
    // (C declares these without initializers).
    let input_color: u8;
    let colorimetry: u8;
    let extended_colorimetry: u8;
    let hdr_bt2020: bool;
    let output_color: u8;
    let dual_pixel: bool;
    let mut rx_timing = crate::splitter::SplitterRxTiming::default();
    // C `int ret;`: every path assigns before out_restore_page reads it.
    let mut ret: i32;

    // Early-out before any I2C access (C READ_ONCE/WRITE_ONCE semantics).
    if (dev.hdmi1_auto_phase.load(Ordering::SeqCst) != 0
        && !dev.hdmi1_auto_ready.load(Ordering::SeqCst))
        || (dev.splitter_pump_thread.load(Ordering::SeqCst)
            && (dev.splitter_video_stable_pending.load(Ordering::SeqCst)
                || (dev.splitter_worker_completed_mask.load(Ordering::SeqCst) & 0x02) == 0
                || (dev.splitter_worker_state4_mask.load(Ordering::SeqCst) & 0x02) != 0))
    {
        dev.video0_receiver_output_valid
            .store(false, Ordering::SeqCst);
        return -libc::ENOLINK;
    }

    macro_rules! upd {
        ($l:lifetime, $reg:expr, $mask:expr, $val:expr) => {
            ret = receiver_update8(dev, bus, $reg, $mask, $val);
            if ret != 0 {
                break $l;
            }
        };
    }
    macro_rules! wr {
        ($l:lifetime, $reg:expr, $val:expr) => {
            ret = receiver_write8(dev, bus, $reg, $val);
            if ret != 0 {
                break $l;
            }
        };
    }
    macro_rules! rd {
        ($l:lifetime, $reg:expr, $val:ident) => {
            ret = receiver_read8(
                dev,
                bus,
                $reg,
                Some(&mut $val),
                Some(&mut last_irq),
                Some(&mut last_status),
            );
            if ret != 0 {
                break $l;
            }
        };
    }
    macro_rules! page {
        ($l:lifetime, $p:expr) => {
            ret = it68051_select_page(dev, $p);
            if ret != 0 {
                break $l;
            }
        };
    }

    'out: {
        // Require a locked IT68051 signal before querying the splitter or
        // enabling output.
        page!('out, 0);
        rd!('out, 0x19, reg19);
        if (reg19 & 0x80) == 0 {
            dev.video0_receiver_output_valid
                .store(false, Ordering::SeqCst);
            ret = -libc::ENOLINK;
            break 'out;
        }
        // The official driver: stable-state marker.
        wr!('out, 0x90, 0x8f);

        // The official driver: current AVI input color.
        page!('out, 2);
        rd!('out, 0x15, avi15);
        rd!('out, 0x16, avi16);
        rd!('out, 0x17, avi17);
        input_color = (avi15 >> 5) & 0x03;
        colorimetry = avi16 >> 6;
        extended_colorimetry = (avi17 >> 4) & 0x07;
        hdr_bt2020 = colorimetry == 3 && (extended_colorimetry == 5 || extended_colorimetry == 6);

        ret = crate::splitter::measure_rx_timing(dev, input_color, &mut rx_timing);
        if ret != 0 {
            break 'out;
        }
        if rx_timing.hactive < 640
            || rx_timing.hactive > 4096
            || (rx_timing.hactive & 1) != 0
            || rx_timing.vactive < 240
            || rx_timing.vactive > 2160
        {
            dev.video0_receiver_output_valid
                .store(false, Ordering::SeqCst);
            ret = -libc::ENOLINK;
            break 'out;
        }
        dual_pixel = input_color == 3
            || rx_timing.hactive > 1920
            || (rx_timing.pixel_clock >= 150001
                && (rx_timing.hactive >= 1920 || rx_timing.vactive >= 2160));

        // Retain a unchanged stable output (official driver fast path).
        if dev.video0_receiver_output_valid.load(Ordering::SeqCst)
            && rx_timing.hactive != 0
            && rx_timing.vactive != 0
            && dev.video0_receiver_width.load(Ordering::SeqCst) == rx_timing.hactive as u32
            && dev.video0_receiver_height.load(Ordering::SeqCst) == rx_timing.vactive as u32
            && dev.video0_receiver_interlaced.load(Ordering::SeqCst)
                == ((rx_timing.flags & 0x01) != 0)
            && dev.video0_receiver_input_color.load(Ordering::SeqCst) == input_color
            && dev.video0_receiver_colorimetry.load(Ordering::SeqCst) == colorimetry
            && dev
                .video0_receiver_extended_colorimetry
                .load(Ordering::SeqCst)
                == extended_colorimetry
            && dev.video0_receiver_dual_pixel.load(Ordering::SeqCst) == dual_pixel
        {
            let mut cur4f: u8 = 0;
            ret = it68051_select_page(dev, 0);
            if ret == 0 {
                ret = receiver_read8(
                    dev,
                    bus,
                    0x4f,
                    Some(&mut cur4f),
                    Some(&mut last_irq),
                    Some(&mut last_status),
                );
            }
            if ret == 0 && (cur4f & 0x20) == 0 {
                dev_dbg(
                    dev.dev_name(),
                    &format!(
                        "IT68051 stable output retained: {}x{} input={} C={} EC={} pixel_mode={} pclk={}",
                        rx_timing.hactive,
                        rx_timing.vactive,
                        input_color,
                        colorimetry,
                        extended_colorimetry,
                        if dual_pixel { "dual" } else { "single" },
                        rx_timing.pixel_clock
                    ),
                );
                break 'out;
            }
            // A failed retention read is ignored in C (the prologue
            // reassigns ret); fall through to the full reprogram.
            dev.video0_receiver_output_valid
                .store(false, Ordering::SeqCst);
        }

        dev.video0_receiver_output_valid
            .store(false, Ordering::SeqCst);
        if dev.audio0_prepared.load(Ordering::SeqCst) && dev.audio0_running.load(Ordering::SeqCst) {
            dev.audio0_recovering.store(true, Ordering::SeqCst);
            dev.audio0_wait.wake();
        }

        // The C source duplicates this block verbatim; preserved as-is.
        dev.video0_receiver_output_valid
            .store(false, Ordering::SeqCst);
        if dev.audio0_prepared.load(Ordering::SeqCst) && dev.audio0_running.load(Ordering::SeqCst) {
            dev.audio0_recovering.store(true, Ordering::SeqCst);
            dev.audio0_wait.wake();
        }
        if dev.video0_dma_active.load(Ordering::SeqCst) {
            dev.video0_reconfigure_pending.store(true, Ordering::SeqCst);
            dev.video0_wait.wake();
        }

        // The official driver prologue.
        page!('out, 0);
        upd!('out, 0x64, 0x04, 0x00);
        upd!('out, 0x64, 0x02, 0x02);
        upd!('out, 0x64, 0x02, 0x00);
        page!('out, 5);
        upd!('out, 0x20, 0x40, 0x40);

        // The official driver: clock mode; initialization output is YUV444.
        page!('out, 1);
        upd!('out, 0xc0, 0x06, 0x02);
        upd!('out, 0xc1, 0x02, if dual_pixel { 0x02 } else { 0x00 });
        upd!('out, 0xc1, 0x20, 0x00);
        page!('out, 0);
        upd!('out, 0x6b, 0x0c, 0x08);

        // The official driver: single- or dual-pixel output.
        page!('out, 1);
        upd!('out, 0xc0, 0x01, if dual_pixel { 0x01 } else { 0x00 });
        page!('out, 5);
        upd!('out, 0xd1, 0x01, 0x00);
        upd!('out, 0xd1, 0x0c, 0x04);
        upd!('out, 0xda, 0x10, 0x00);
        wr!('out, 0xd0, 0xf3);
        page!('out, 1);
        upd!('out, 0xbd, 0x30, if dual_pixel { 0x10 } else { 0x00 });
        wr!('out, 0xbe, 0x00);
        upd!('out, 0xfe, 0x10, 0x10);
        wr!(
            'out,
            0xc4,
            if dual_pixel && input_color != 3 {
                0x10
            } else {
                0x00
            }
        );

        // End of the official driver: latch the selected even/odd pixel mode.
        page!('out, 0);
        upd!('out, 0x64, 0x04, 0x00);
        upd!('out, 0x64, 0x02, 0x02);
        upd!('out, 0x64, 0x02, 0x00);

        // Enable the high-clock HDMI output path (measured pixel clock
        // after the reg1b divisor exceeds 25 MHz on every locked mode).
        page!('out, 1);
        upd!('out, 0xb0, 0x01, 0x01);

        // Output color policy (see the C comment block): 4K60 SDR BT.709
        // YCbCr 4:2:0 keeps YCbCr 4:4:4 output; HDR BT.2020 and other YCbCr
        // inputs drive RGB444 with the hardware YCbCr-to-RGB CSC.
        output_color = if input_color == 3 && !hdr_bt2020 {
            2
        } else {
            0
        };
        page!('out, 0);
        upd!('out, 0x6b, 0x31, input_color << 4);
        upd!('out, 0x6b, 0x0c, output_color << 2);
        wr!('out, 0x6e, 0xa0);
        page!('out, 1);
        wr!('out, 0x86, 0x00);
        page!('out, 0);
        upd!(
            'out,
            0x6c,
            0x03,
            if output_color == 0 && input_color != 0 {
                0x03
            } else {
                0x00
            }
        );
        if output_color == 0 && input_color != 0 {
            // Select BT.2020 HDR, BT.601 SD, or BT.709 HD YCbCr-to-RGB CSC.
            let bt601 = colorimetry == 1
                || (colorimetry == 0 && rx_timing.vactive <= 576 && (rx_timing.flags & 0x01) == 0);
            let csc: &[u8; 22] = if hdr_bt2020 {
                &YUV_BT2020_TO_RGB_FULL_CSC
            } else if bt601 {
                &YUV_BT601_TO_RGB_FULL_CSC
            } else {
                &YUV_BT709_TO_RGB_FULL_CSC
            };
            page!('out, 1);
            for (i, b) in csc.iter().enumerate() {
                wr!('out, 0x70 + i as u8, *b);
            }
        } else {
            // The no-conversion branch clears page-1 reg85.
            page!('out, 1);
            wr!('out, 0x85, 0x00);
        }

        // The official driver: assert AVMute while the output is restarted.
        page!('out, 0);
        upd!('out, 0x4f, 0xa0, 0xa0);
        page!('out, 1);
        upd!('out, 0xc5, 0x80, 0x80);

        // Apply the official driver's pre-output enable sequence.
        page!('out, 0);
        upd!('out, 0x22, 0x01, 0x01);
        crate::runtime::usleep_range(1000, 2000);
        upd!('out, 0x22, 0x01, 0x00);
        upd!('out, 0x10, 0x02, 0x02);
        upd!('out, 0x12, 0x80, 0x80);

        page!('out, 1);
        upd!('out, 0xc5, 0x80, 0x00);
        upd!('out, 0xc6, 0x80, 0x00);
        rd!('out, 0xc0, mode);

        if (mode & 0x01) != 0 {
            ret = receiver_write8(dev, bus, 0xc6, 0x00);
        } else if (mode & 0xc0) == 0x00 || (mode & 0xc0) == 0x40 {
            ret = receiver_write8(dev, bus, 0xc5, 0x38);
        } else if (mode & 0xc0) == 0x80 {
            ret = receiver_write8(dev, bus, 0xc5, 0x23);
        }
        if ret != 0 {
            break 'out;
        }

        rd!('out, 0xc5, c5);
        rd!('out, 0xc6, c6);

        // Deferred AVMute release: poll page-0 reg 0xaa bit 3 (source Set
        // AVMute packet) up to 5 times, 10 ms apart.
        page!('out, 0);
        let mut i = 0;
        while i < 5 {
            ret = receiver_read8(
                dev,
                bus,
                0xaa,
                Some(&mut avmute_packet),
                Some(&mut last_irq),
                Some(&mut last_status),
            );
            if ret != 0 || (avmute_packet & 0x08) == 0 {
                break;
            }
            msleep(10);
            i += 1;
        }
        if ret != 0 {
            break 'out;
        }
        if (avmute_packet & 0x08) == 0 {
            // Exact HDMI/dual-pixel branch of the official driver.
            page!('out, 1);
            upd!('out, 0xc5, 0x01, 0x01);
            upd!('out, 0xc5, 0x01, 0x00);
            if (mode & 0x01) != 0 {
                upd!('out, 0xc5, 0x01, 0x01);
            }
            page!('out, 0);
            upd!('out, 0x4f, 0xa0, 0xa0);
            upd!('out, 0x4f, 0xa0, 0x80);
        }

        page!('out, 0);
        ret = receiver_read8(
            dev,
            bus,
            0x4f,
            Some(&mut avmute_control),
            Some(&mut last_irq),
            Some(&mut last_status),
        );
        if ret == 0 {
            dev_info(
                dev.dev_name(),
                &format!(
                    "IT68051 official-driver stable video enabled: AVI={:02x}/{:02x}/{:02x} input={} C={} EC={} hdr_bt2020={} output={} pixel_mode={} pclk={} hactive={} vactive={} page1 c0={:02x} c5={:02x} c6={:02x} source_avmute={} page0_4f={:02x}",
                    avi15,
                    avi16,
                    avi17,
                    input_color,
                    colorimetry,
                    extended_colorimetry,
                    if hdr_bt2020 { "yes" } else { "no" },
                    output_color,
                    if dual_pixel { "dual" } else { "single" },
                    rx_timing.pixel_clock,
                    rx_timing.hactive,
                    rx_timing.vactive,
                    mode,
                    c5,
                    c6,
                    if (avmute_packet & 0x08) != 0 { "yes" } else { "no" },
                    avmute_control
                ),
            );
        }
        if ret == 0 && (c5 & 0x80) != 0 {
            ret = -libc::EAGAIN;
            break 'out;
        }
        if ret == 0 {
            dev.video0_receiver_width
                .store(rx_timing.hactive as u32, Ordering::SeqCst);
            dev.video0_receiver_height
                .store(rx_timing.vactive as u32, Ordering::SeqCst);
            dev.video0_receiver_interlaced
                .store((rx_timing.flags & 0x01) != 0, Ordering::SeqCst);
            dev.video0_receiver_input_color
                .store(input_color, Ordering::SeqCst);
            dev.video0_receiver_colorimetry
                .store(colorimetry, Ordering::SeqCst);
            dev.video0_receiver_extended_colorimetry
                .store(extended_colorimetry, Ordering::SeqCst);
            dev.video0_receiver_dual_pixel
                .store(dual_pixel, Ordering::SeqCst);
            dev.video0_receiver_output_valid
                .store(true, Ordering::SeqCst);
        }
    }

    // out_restore_page:
    let restore_ret = it68051_select_page(dev, 0);
    if ret == 0 {
        ret = restore_ret;
    }
    ret
}

/// C `gc570d_it68051_audio_rate` (gc570d-splitter.c:7634).
pub fn it68051_audio_rate(b5: u8, b6: u8) -> u32 {
    let code = (b5 & 0x0f) | ((b6 >> 2) & 0x30);
    match code {
        0x03 => 32000,
        0x00 => 44100,
        0x02 => 48000,
        0x08 => 88200,
        0x0a => 96000,
        0x0c => 176400,
        0x0e => 192000,
        _ => 0,
    }
}

/// C `gc570d_it68051_audio_channels` (gc570d-splitter.c:7659).
pub fn it68051_audio_channels(b1: u8) -> u32 {
    let mask = b1 & 0x3f;
    if mask == 0 {
        2
    } else {
        2 * (8 - mask.leading_zeros())
    }
}

/// C `gc570d_it68051_audio_output_set` (gc570d-splitter.c:7752).
pub fn it68051_audio_output_set(dev: &Gc570dDev, enable: bool) -> i32 {
    let bus = &GC570D_RECEIVER_BUSES[0];
    let mut prev_b0: u8 = 0;
    let mut prev_b1: u8 = 0;
    let mut prev_b5: u8 = 0;
    let mut prev_b6: u8 = 0;
    let mut prev_ready = false;
    let mut saw_ready = false;
    let mut reg19: u8 = 0;
    let mut reg10: u8 = 0;
    let mut regb0: u8 = 0;
    let mut regb1: u8 = 0;
    let mut regb5: u8 = 0;
    let mut regb6: u8 = 0;
    let mut reg8a: u8 = 0;
    let mut old_c7: u8 = 0;
    let mut last_irq: u32 = 0;
    let mut last_status: u32 = 0;
    let mut channels: u32;
    let mut rate: u32;

    let mut ret = it68051_select_page(dev, 1);
    if ret != 0 {
        let _ = it68051_select_page(dev, 0);
        return ret;
    }
    ret = receiver_read8(
        dev,
        bus,
        0xc7,
        Some(&mut old_c7),
        Some(&mut last_irq),
        Some(&mut last_status),
    );
    if ret != 0 {
        let _ = it68051_select_page(dev, 0);
        return ret;
    }
    if !enable {
        ret = receiver_write8(dev, bus, 0xc7, 0x7f);
        let restore_ret = it68051_select_page(dev, 0);
        return if ret == 0 { restore_ret } else { ret };
    }

    ret = it68051_select_page(dev, 0);
    if ret != 0 {
        let _ = it68051_select_page(dev, 0);
        return ret;
    }

    macro_rules! audio_read {
        ($l:lifetime, $reg:expr, $val:ident) => {
            ret = receiver_read8(
                dev,
                bus,
                $reg,
                Some(&mut $val),
                Some(&mut last_irq),
                Some(&mut last_status),
            );
            if ret != 0 {
                break $l;
            }
        };
    }

    let mut restore_output = true;
    'out: {
        audio_read!('out, 0x19, reg19);
        audio_read!('out, 0x10, reg10);
        audio_read!('out, 0xb1, regb1);
        if reg19 & 0x80 == 0 {
            dev_dbg(
                dev.dev_name(),
                &format!(
                    "IT68051 audio SCDT not present: reg19={:02x} regb1={:02x}",
                    reg19, regb1
                ),
            );
            ret = -libc::ENODATA;
            break 'out;
        }

        if reg10 & 0x80 != 0 {
            ret = receiver_write8(dev, bus, 0x10, 0x80);
            if ret != 0 {
                break 'out;
            }
        }
        for _ in 0..15 {
            audio_read!('out, 0x19, reg19);
            audio_read!('out, 0xb0, regb0);
            audio_read!('out, 0xb1, regb1);
            audio_read!('out, 0xb5, regb5);
            audio_read!('out, 0xb6, regb6);
            if reg19 & 0x80 == 0 {
                break;
            }
            channels = it68051_audio_channels(regb1);
            rate = it68051_audio_rate(regb5, regb6);
            if regb1 & 0x80 != 0 {
                saw_ready = true;
                if (regb0 & 0xf0) == 0
                    && (2..=8).contains(&channels)
                    && rate == GC570D_AUDIO_RATE_HZ
                {
                    break;
                }
                if prev_ready
                    && regb0 == prev_b0
                    && regb1 == prev_b1
                    && regb5 == prev_b5
                    && regb6 == prev_b6
                {
                    break;
                }
                prev_ready = true;
                prev_b0 = regb0;
                prev_b1 = regb1;
                prev_b5 = regb5;
                prev_b6 = regb6;
            } else {
                prev_ready = false;
            }
            msleep(20);
        }
        if ret != 0 {
            break 'out;
        }
        if reg19 & 0x80 == 0 {
            dev_dbg(
                dev.dev_name(),
                &format!(
                    "IT68051 audio SCDT not present: reg19={:02x} regb1={:02x}",
                    reg19, regb1
                ),
            );
            ret = -libc::ENODATA;
            break 'out;
        }
        channels = it68051_audio_channels(regb1);
        rate = it68051_audio_rate(regb5, regb6);
        if saw_ready && (regb1 & 0x80 != 0) {
            if regb0 & 0xf0 != 0 {
                crate::dev::dev_warn_ratelimited(
                    dev.dev_name(),
                    &format!(
                        "IT68051 non-LPCM audio stream rejected: regb0={:02x} regb1={:02x}",
                        regb0, regb1
                    ),
                );
                ret = -libc::EOPNOTSUPP;
                break 'out;
            }
            if !(2..=8).contains(&channels) || rate != GC570D_AUDIO_RATE_HZ {
                crate::dev::dev_warn_ratelimited(
                    dev.dev_name(),
                    &format!(
                        "IT68051 unsupported LPCM audio format: channels={} rate={} (regb1={:02x} regb5={:02x} regb6={:02x})",
                        channels, rate, regb1, regb5, regb6
                    ),
                );
                ret = -libc::ERANGE;
                break 'out;
            }
        }

        // RequestAudio: disable forced audio and mute the receiver pins.
        ret = receiver_update8(dev, bus, 0x81, 0x40, 0x00);
        if ret != 0 {
            break 'out;
        }
        ret = it68051_select_page(dev, 1);
        if ret != 0 {
            break 'out;
        }
        ret = receiver_write8(dev, bus, 0xc7, 0x7f);
        if ret != 0 {
            break 'out;
        }

        // WaitForReady: exact page-0 0x8c[4] pulse, 80-ms wait, and optional 20-ms W1C clear.
        ret = it68051_select_page(dev, 0);
        if ret != 0 {
            break 'out;
        }
        if (reg10 & 0x80 != 0) || (regb1 & 0x80 == 0) {
            ret = receiver_update8(dev, bus, 0x22, 0x02, 0x02);
            if ret == 0 {
                ret = receiver_update8(dev, bus, 0x22, 0x02, 0x00);
            }
            if ret == 0 && (reg10 & 0x80 != 0) {
                ret = receiver_write8(dev, bus, 0x10, 0x80);
            }
            if ret != 0 {
                break 'out;
            }
        }
        ret = receiver_update8(dev, bus, 0x8c, 0x10, 0x10);
        if ret == 0 {
            ret = receiver_update8(dev, bus, 0x8c, 0x10, 0x00);
        }
        if ret != 0 {
            break 'out;
        }
        msleep(80);
        audio_read!('out, 0x10, reg10);
        if reg10 & 0x80 != 0 {
            ret = receiver_write8(dev, bus, 0x10, 0x80);
            if ret != 0 {
                break 'out;
            }
            msleep(20);
        }
        audio_read!('out, 0x19, reg19);
        audio_read!('out, 0xb1, regb1);
        if (reg19 & 0x80 == 0) || (regb1 & 0x80 == 0) {
            dev_dbg(
                dev.dev_name(),
                &format!(
                    "IT68051 audio not ready after reset: reg19={:02x} regb1={:02x}",
                    reg19, regb1
                ),
            );
            ret = -libc::ENODATA;
            break 'out;
        }
        audio_read!('out, 0xb0, regb0);
        audio_read!('out, 0xb5, regb5);
        audio_read!('out, 0xb6, regb6);
        channels = it68051_audio_channels(regb1);
        rate = it68051_audio_rate(regb5, regb6);
        if regb0 & 0xf0 != 0 {
            crate::dev::dev_warn_ratelimited(
                dev.dev_name(),
                &format!(
                    "IT68051 non-LPCM audio stream rejected: regb0={:02x} regb1={:02x}",
                    regb0, regb1
                ),
            );
            ret = -libc::EOPNOTSUPP;
            break 'out;
        }
        if !(2..=8).contains(&channels) || rate != GC570D_AUDIO_RATE_HZ {
            crate::dev::dev_warn_ratelimited(
                dev.dev_name(),
                &format!(
                    "IT68051 unsupported LPCM audio format: channels={} rate={} (regb1={:02x} regb5={:02x} regb6={:02x})",
                    channels, rate, regb1, regb5, regb6
                ),
            );
            ret = -libc::ERANGE;
            break 'out;
        }

        // AudioOn: the official driver reset pulse and four reg8a rewrites.
        ret = receiver_update8(dev, bus, 0x22, 0x02, 0x02);
        if ret == 0 {
            ret = receiver_update8(dev, bus, 0x22, 0x02, 0x00);
        }
        if ret != 0 {
            break 'out;
        }
        audio_read!('out, 0x8a, reg8a);
        for _ in 0..4 {
            ret = receiver_write8(dev, bus, 0x8a, reg8a);
            if ret != 0 {
                break 'out;
            }
        }
        ret = it68051_select_page(dev, 1);
        if ret == 0 {
            ret = receiver_write8(dev, bus, 0xc7, 0x00);
        }
        if ret == 0 {
            dev.audio0_channels.store(channels as u8, Ordering::SeqCst);
            dev.audio0_rate.store(rate as u16, Ordering::SeqCst);
            dev_info(
                dev.dev_name(),
                &format!(
                    "IT68051 LPCM output enabled: channels={} rate={} p1_c7=00",
                    channels, rate
                ),
            );
            restore_output = false;
        }
    }

    if restore_output && it68051_select_page(dev, 1) == 0 {
        let _ = receiver_write8(dev, bus, 0xc7, old_c7);
    }
    let restore_ret = it68051_select_page(dev, 0);
    if ret == 0 {
        ret = restore_ret;
    }
    ret
}

/* ------------------------------------------------------------------ */
/* IT68051 calibration / clock measurement / timing init               */
/* ------------------------------------------------------------------ */

/// C `gc570d_it68051_calibrate`: the two-port CAOF sequence from
/// CVDecITE68051::Init(), including the 36-iteration lock poll with
/// periodic re-toggles and the final cleanup register writes.
pub fn it68051_calibrate(dev: &Gc570dDev) -> i32 {
    let bus = &GC570D_RECEIVER_BUSES[0];
    let mut last_irq: u32 = 0;
    let mut last_status: u32 = 0;
    let mut reg08: u8 = 0;
    let mut reg0d: u8 = 0;
    let mut port0_59: u8 = 0;
    let mut port0_5a: u8 = 0;
    let mut port1_59: u8 = 0;
    let mut port1_5a: u8 = 0;
    let mut poll: u32 = 0;
    // C `int ret;`: every path assigns before out_restore_page reads it.
    let mut ret: i32;

    // Port of the C IT68051_UPDATE macro + `goto out_restore_page`.
    macro_rules! upd {
        ($l:lifetime, $reg:expr, $mask:expr, $val:expr) => {
            ret = receiver_update8(dev, bus, $reg, $mask, $val);
            if ret != 0 {
                break $l;
            }
        };
    }

    'out: {
        // CVDecITE68051::Init() calls this exact two-port CAOF sequence.
        upd!('out, 0x0f, 0x07, 0x03);
        upd!('out, 0x3a, 0x80, 0x00);
        upd!('out, 0xa0, 0x80, 0x80);
        upd!('out, 0xa1, 0x80, 0x80);
        upd!('out, 0xa2, 0x80, 0x80);
        upd!('out, 0xa4, 0x08, 0x08);
        upd!('out, 0x3b, 0xc0, 0x00);
        upd!('out, 0xa7, 0x10, 0x10);
        upd!('out, 0x48, 0x80, 0x80);
        upd!('out, 0x0f, 0x07, 0x00);
        upd!('out, 0x29, 0x01, 0x01);
        upd!('out, 0x2a, 0x41, 0x41);
        msleep(10);
        upd!('out, 0x2a, 0x40, 0x00);
        upd!('out, 0x24, 0x04, 0x04);
        upd!('out, 0x25, 0xff, 0x00);
        upd!('out, 0x26, 0xff, 0x00);
        upd!('out, 0x27, 0xff, 0x00);
        upd!('out, 0x28, 0xff, 0x00);
        upd!('out, 0x3c, 0x10, 0x00);

        upd!('out, 0x0f, 0x07, 0x07);
        upd!('out, 0x3a, 0x80, 0x00);
        upd!('out, 0xa0, 0x80, 0x80);
        upd!('out, 0xa1, 0x80, 0x80);
        upd!('out, 0xa2, 0x80, 0x80);
        upd!('out, 0xa4, 0x08, 0x08);
        upd!('out, 0x3b, 0xc0, 0x00);
        upd!('out, 0xa7, 0x10, 0x10);
        upd!('out, 0x48, 0x80, 0x80);
        upd!('out, 0x0f, 0x07, 0x00);
        upd!('out, 0x32, 0x41, 0x41);
        msleep(10);
        upd!('out, 0x32, 0x40, 0x00);
        upd!('out, 0x2c, 0x04, 0x04);
        upd!('out, 0x2d, 0xff, 0x00);
        upd!('out, 0x2e, 0xff, 0x00);
        upd!('out, 0x2f, 0xff, 0x00);
        upd!('out, 0x30, 0xff, 0x00);
        upd!('out, 0x0f, 0x07, 0x04);
        upd!('out, 0x3c, 0x10, 0x00);
        upd!('out, 0x0f, 0x07, 0x03);
        upd!('out, 0x3a, 0x80, 0x80);
        upd!('out, 0x0f, 0x07, 0x07);
        upd!('out, 0x3a, 0x80, 0x80);
        upd!('out, 0x0f, 0x07, 0x00);

        while poll < 36 {
            ret = receiver_read8(
                dev,
                bus,
                0x08,
                Some(&mut reg08),
                Some(&mut last_irq),
                Some(&mut last_status),
            );
            if ret != 0 {
                break 'out;
            }
            ret = receiver_read8(
                dev,
                bus,
                0x0d,
                Some(&mut reg0d),
                Some(&mut last_irq),
                Some(&mut last_status),
            );
            if ret != 0 {
                break 'out;
            }
            if (reg08 & 0x30) != 0 && (reg0d & 0x30) != 0 {
                break;
            }
            if (poll + 1) % 6 == 0 {
                if (reg08 & 0x30) == 0 {
                    upd!('out, 0x2a, 0x40, 0x40);
                    msleep(10);
                    upd!('out, 0x2a, 0x40, 0x00);
                }
                if (reg0d & 0x30) == 0 {
                    upd!('out, 0x32, 0x40, 0x40);
                    msleep(10);
                    upd!('out, 0x32, 0x40, 0x00);
                }
            }
            msleep(10);
            poll += 1;
        }

        if (reg08 & 0x30) == 0 {
            upd!('out, 0x0f, 0x07, 0x03);
            upd!('out, 0x3a, 0x80, 0x00);
            upd!('out, 0x0f, 0x07, 0x00);
            upd!('out, 0x2a, 0x40, 0x40);
            msleep(10);
            upd!('out, 0x2a, 0x40, 0x00);
        }
        if (reg0d & 0x30) == 0 {
            upd!('out, 0x0f, 0x07, 0x07);
            upd!('out, 0x3a, 0x80, 0x00);
            upd!('out, 0x0f, 0x07, 0x00);
            upd!('out, 0x32, 0x40, 0x40);
            msleep(10);
            upd!('out, 0x32, 0x40, 0x00);
        }

        upd!('out, 0x0f, 0x07, 0x03);
        ret = receiver_read8(
            dev,
            bus,
            0x5a,
            Some(&mut port0_5a),
            Some(&mut last_irq),
            Some(&mut last_status),
        );
        if ret != 0 {
            break 'out;
        }
        ret = receiver_read8(
            dev,
            bus,
            0x59,
            Some(&mut port0_59),
            Some(&mut last_irq),
            Some(&mut last_status),
        );
        if ret != 0 {
            break 'out;
        }
        upd!('out, 0x0f, 0x07, 0x07);
        ret = receiver_read8(
            dev,
            bus,
            0x5a,
            Some(&mut port1_5a),
            Some(&mut last_irq),
            Some(&mut last_status),
        );
        if ret != 0 {
            break 'out;
        }
        ret = receiver_read8(
            dev,
            bus,
            0x59,
            Some(&mut port1_59),
            Some(&mut last_irq),
            Some(&mut last_status),
        );
        if ret != 0 {
            break 'out;
        }

        upd!('out, 0x0f, 0x07, 0x00);
        upd!('out, 0x08, 0x30, 0x30);
        upd!('out, 0x0d, 0x30, 0x30);
        upd!('out, 0x29, 0x01, 0x00);
        upd!('out, 0x24, 0x04, 0x00);
        upd!('out, 0x3c, 0x10, 0x10);
        upd!('out, 0x2c, 0x04, 0x00);
        upd!('out, 0x0f, 0x07, 0x04);
        upd!('out, 0x3c, 0x10, 0x10);
        upd!('out, 0x0f, 0x07, 0x03);
        upd!('out, 0x3a, 0x80, 0x00);
        upd!('out, 0xa0, 0x80, 0x00);
        upd!('out, 0xa1, 0x80, 0x00);
        upd!('out, 0xa2, 0x80, 0x00);
        upd!('out, 0x0f, 0x07, 0x07);
        upd!('out, 0x3a, 0x80, 0x00);
        upd!('out, 0xa0, 0x80, 0x00);
        upd!('out, 0xa1, 0x80, 0x00);
        upd!('out, 0xa2, 0x80, 0x00);
        upd!('out, 0x0f, 0x07, 0x00);

        dev_info(
            dev.dev_name(),
            &format!(
                "IT68051 CAOF completed: polls={} reg08=0x{:02x} reg0d=0x{:02x} port0={:02x}:{:02x} port1={:02x}:{:02x}",
                poll, reg08, reg0d, port0_5a, port0_59, port1_5a, port1_59
            ),
        );
        ret = 0;
    }

    // out_restore_page:
    let restore_ret = receiver_update8(dev, bus, 0x0f, 0x07, 0x00);
    if ret == 0 {
        ret = restore_ret;
    }
    ret
}

/// C `gc570d_it68051_measure_cpoclk`.
pub fn it68051_measure_cpoclk(dev: &Gc570dDev, cpoclk: &mut u32) -> i32 {
    let bus = &GC570D_RECEIVER_BUSES[0];
    let mut last_irq: u32 = 0;
    let mut last_status: u32 = 0;
    let mut offset: u8 = 0;
    let mut reg60: u8 = 0;
    let mut a61: u8 = 0;
    let mut a62: u8 = 0;
    let mut b61: u8 = 0;
    let mut b62: u8 = 0;
    let mut c61: u8 = 0;
    let mut c62: u8 = 0;
    let mut d61: u8 = 0;
    let mut d62: u8 = 0;
    // C `int ret;`: every path assigns before out_restore_page reads it.
    let mut ret: i32;

    macro_rules! wr {
        ($l:lifetime, $reg:expr, $val:expr) => {
            ret = receiver_write8(dev, bus, $reg, $val);
            if ret != 0 {
                break $l;
            }
        };
    }
    macro_rules! rd {
        ($l:lifetime, $reg:expr, $val:ident) => {
            ret = receiver_read8(
                dev,
                bus,
                $reg,
                Some(&mut $val),
                Some(&mut last_irq),
                Some(&mut last_status),
            );
            if ret != 0 {
                break $l;
            }
        };
    }
    macro_rules! page {
        ($l:lifetime, $p:expr) => {
            ret = receiver_update8(dev, bus, 0x0f, 0x07, $p);
            if ret != 0 {
                break $l;
            }
        };
    }

    'out: {
        page!('out, 0);
        wr!('out, 0xf8, 0xc3);
        wr!('out, 0xf8, 0xa5);
        wr!('out, 0x34, 0x00);
        page!('out, 1);
        wr!('out, 0x5f, 0x04);
        wr!('out, 0x5f, 0x05);
        wr!('out, 0x58, 0x12);
        wr!('out, 0x58, 0x02);
        rd!('out, 0x60, reg60);
        if reg60 != 0x19 {
            wr!('out, 0xf8, 0xc3);
            wr!('out, 0xf8, 0xa5);
            wr!('out, 0x5f, 0x04);
            wr!('out, 0x58, 0x12);
            wr!('out, 0x58, 0x02);
            let mut poll = 0;
            while poll < 50 {
                rd!('out, 0x60, reg60);
                if reg60 == 0x19 {
                    break;
                }
                msleep(1);
                poll += 1;
            }
            msleep(10);
            page!('out, 0);
            ret = receiver_update8(dev, bus, 0xcf, 0x01, 0x01);
            if ret != 0 {
                break 'out;
            }
            page!('out, 1);
        }

        wr!('out, 0x57, 0x01);
        wr!('out, 0x50, 0x00);
        wr!('out, 0x51, 0x00);
        wr!('out, 0x54, 0x04);
        rd!('out, 0x61, a61);
        rd!('out, 0x62, a62);
        wr!('out, 0x50, 0x00);
        wr!('out, 0x51, 0x01);
        wr!('out, 0x54, 0x04);
        rd!('out, 0x61, b61);
        rd!('out, 0x62, b62);
        if a61 == 0xff && a62 == 0xff && b61 == 0x00 && b62 == 0x00 {
            offset = 4;
        }

        wr!('out, 0x50, offset);
        wr!('out, 0x51, 0xb0);
        wr!('out, 0x54, 0x04);
        rd!('out, 0x61, c61);
        rd!('out, 0x62, c62);
        wr!('out, 0x50, offset);
        wr!('out, 0x51, 0xb1);
        wr!('out, 0x54, 0x04);
        rd!('out, 0x61, d61);
        rd!('out, 0x62, d62);

        let mut value: u32 = ((d61 as u32) << 16) | ((c62 as u32) << 8) | c61 as u32;
        if (d62 & 0xc0) == 0xc0 {
            value /= 100;
        }
        if value < 0x6f54 || value - 0x6f54 >= 0x4a39 {
            value = 38000;
        }
        *cpoclk = value;

        wr!('out, 0x5f, 0x00);
        page!('out, 0);
        wr!('out, 0xf8, 0x00);
        ret = 0;
    }

    // out_restore_page:
    let restore_ret = receiver_update8(dev, bus, 0x0f, 0x07, 0x00);
    if ret == 0 {
        ret = restore_ret;
    }
    ret
}

/// C `gc570d_it68051_timing_init`.
pub fn it68051_timing_init(dev: &Gc570dDev) -> i32 {
    let bus = &GC570D_RECEIVER_BUSES[0];
    let mut last_irq: u32 = 0;
    let mut last_status: u32 = 0;
    let mut cpoclk: u32 = 0;
    let mut revision: u8 = 0;
    // C `int ret;`: every path assigns before out_restore_page reads it.
    let mut ret: i32;

    macro_rules! upd {
        ($l:lifetime, $reg:expr, $mask:expr, $val:expr) => {
            ret = receiver_update8(dev, bus, $reg, $mask, $val);
            if ret != 0 {
                break $l;
            }
        };
    }
    macro_rules! wr {
        ($l:lifetime, $reg:expr, $val:expr) => {
            ret = receiver_write8(dev, bus, $reg, $val);
            if ret != 0 {
                break $l;
            }
        };
    }

    'out: {
        // The official driver: tristate both video outputs before clock setup.
        upd!('out, 0x0f, 0x07, 0x01);
        wr!('out, 0xc5, 0xff);
        wr!('out, 0xc6, 0xff);
        upd!('out, 0x0f, 0x07, 0x00);

        ret = receiver_read8(
            dev,
            bus,
            0x04,
            Some(&mut revision),
            Some(&mut last_irq),
            Some(&mut last_status),
        );
        if ret != 0 {
            break 'out;
        }
        ret = it68051_measure_cpoclk(dev, &mut cpoclk);
        if ret != 0 {
            break 'out;
        }

        upd!('out, 0x0f, 0x07, 0x03);
        upd!('out, 0xaa, 0x1f, 0x0c);
        upd!('out, 0x0f, 0x07, 0x00);

        let rclk = cpoclk / 2;
        let timer = rclk + rclk / 10;
        let fraction = ((timer % 1000) * 0x100) / 1000;
        upd!('out, 0x91, 0x3f, (timer / 1000).min(0x3f) as u8);
        wr!('out, 0x92, fraction.min(0xff) as u8);

        let short_timer = (rclk / 100).min(0xff) as u8;
        if revision == 0xb0 {
            upd!('out, 0x0f, 0x07, 0x03);
            wr!('out, 0xfa, short_timer);
        } else if revision == 0xb1 {
            upd!('out, 0x0f, 0x07, 0x01);
            wr!('out, 0xfd, short_timer);
            upd!('out, 0xfe, 0x20, 0x00);
            upd!('out, 0xfe, 0x0f, 0x0c);
            upd!('out, 0xfe, 0x10, 0x10);
            upd!('out, 0xfe, 0x80, 0x80);
        }

        upd!('out, 0x0f, 0x07, 0x00);
        wr!('out, 0x45, (cpoclk / 0x138).min(0xff) as u8);
        wr!('out, 0x44, ((cpoclk / 0x138) / 5).min(0xff) as u8);
        wr!('out, 0x46, (cpoclk / 0x910).min(0xff) as u8);
        wr!('out, 0x47, (cpoclk / 0x14c0).min(0xff) as u8);

        dev_info(
            dev.dev_name(),
            &format!(
                "IT68051 timing initialized: CPOCLK={} kHz RCLK={} kHz timer={}.{:03} MHz revision=0x{:02x}",
                cpoclk,
                rclk,
                timer / 1000,
                timer % 1000,
                revision
            ),
        );
        ret = 0;
    }

    // out_restore_page:
    let restore_ret = receiver_update8(dev, bus, 0x0f, 0x07, 0x00);
    if ret == 0 {
        ret = restore_ret;
    }
    ret
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dev::PciDev;
    use crate::mmio::{Mmio, MockMmio};
    use crate::regs::{
        GC570D_I2C_ADDRESS, GC570D_I2C_COMMAND, GC570D_I2C_COUNT, GC570D_I2C_READ_COMMAND,
        GC570D_I2C_READ_FIFO, GC570D_I2C_READ_OK, GC570D_I2C_SLAVE, GC570D_I2C_STATUS,
        GC570D_I2C_WRITE_COMMAND, GC570D_I2C_WRITE_FIFO, GC570D_I2C_WRITE_OK,
        GC570D_REG_XILINX_RESET,
    };
    use everlive_core::vfio::VfioContext;
    use std::collections::HashMap;
    use std::sync::atomic::AtomicBool;
    use std::sync::{Arc, Mutex};

    /// Device model for the two receiver I2C buses: a flat register file
    /// per bus for the receiver slave (0x90) plus a 256-byte EDID RAM per
    /// bus for the EDID slave (0xa8). Page-based register banking of the
    /// real receivers is NOT emulated (tests assert only page-independent
    /// state or final values after the page-0 restore).
    struct SlaveFile {
        /// Shared registers (including the bank-select reg 0x0f) and the
        /// whole file for non-banked slaves.
        flat: HashMap<u8, u8>,
        /// Banked registers keyed by (bank, addr); only used when
        /// `banked_mode` is set.
        banked: HashMap<(u8, u8), u8>,
        bank: u8,
        banked_mode: bool,
    }

    impl SlaveFile {
        fn new(banked_mode: bool) -> Self {
            SlaveFile {
                flat: HashMap::new(),
                banked: HashMap::new(),
                bank: 0,
                banked_mode,
            }
        }

        fn read(&self, addr: u8) -> u8 {
            if self.banked_mode && addr != 0x0f {
                *self.banked.get(&(self.bank, addr)).unwrap_or(&0)
            } else {
                *self.flat.get(&addr).unwrap_or(&0)
            }
        }

        fn write(&mut self, addr: u8, v: u8) {
            if self.banked_mode && addr != 0x0f {
                let bank = self.bank;
                self.banked.insert((bank, addr), v);
            } else {
                self.flat.insert(addr, v);
                if self.banked_mode && addr == 0x0f {
                    self.bank = v & 0x03;
                }
            }
        }
    }

    struct Model {
        regs: [HashMap<u8, u8>; 2],
        edid: [[u8; 256]; 2],
        /// Splitter-bus slave register files, served on bus 0 (the
        /// splitter shares the I2C0 controller with receiver bus[0]).
        /// Slave 0x70 emulates register banking via reg 0x0f (low 2 bits),
        /// like the real hardware; reg 0x0f itself is shared across banks.
        slaves: HashMap<u8, SlaveFile>,
        /// Scripted read values keyed by register address (checked before
        /// the flat files); emulates hardware-side state changes between
        /// reads (e.g. the IT68051 CPOCLK measurement banks).
        read_script: HashMap<u8, std::collections::VecDeque<u8>>,
        write_count: [usize; 2],
        /// Optional EDID-write corruption rule for negative tests.
        corrupt: Option<CorruptRule>,
        /// Per-bus read-FIFO queues, filled when a READ command completes
        /// and popped by each READ_FIFO register read (multi-byte
        /// `i2c_read_buf` transactions).
        fifo: [std::collections::VecDeque<u8>; 2],
        /// Downstream sink EDID images served by the emulated aux-port DDC
        /// engine, indexed by aux port number (slave 0x68 + 2*port; the
        /// EDID chain uses ports 1 and 2).
        downstream_edid: [[u8; 512]; 4],
        /// When set, aux-port writes to reg 0x2e (DDC trigger/abort)
        /// auto-complete by raising status reg 0x2f to 0xb8.
        ddc_auto_complete: bool,
        /// When set, writes to the slave-0x70 detail IRQ registers
        /// (0x05-0x09, 0x10-0x15, 0x19-0x1b, 0x1d) emulate the hardware
        /// write-1-to-clear semantics instead of plain stores. Default
        /// off: most tests assert plain store values.
        w1c70_irq: bool,
    }

    struct CorruptRule {
        addr: u8,
        xor: u8,
        /// usize::MAX = corrupt every write to `addr`.
        remaining: usize,
    }

    struct ArcMmio(Arc<MockMmio>);
    impl Mmio for ArcMmio {
        fn readl(&self, offset: u32) -> u32 {
            self.0.readl(offset)
        }
        fn writel(&self, offset: u32, val: u32) {
            self.0.writel(offset, val)
        }
        fn len(&self) -> usize {
            self.0.len()
        }
    }

    fn make_rig() -> (Arc<Gc570dDev>, Arc<MockMmio>, Arc<Mutex<Model>>) {
        let mock = Arc::new(MockMmio::new(0x2000));
        let model = Arc::new(Mutex::new(Model {
            regs: [HashMap::new(), HashMap::new()],
            edid: [[0; 256], [0; 256]],
            slaves: {
                let mut m = HashMap::new();
                // Slave 0x70 banks via reg 0x0f; the other splitter
                // slaves are flat in these tests.
                m.insert(0x70u8, SlaveFile::new(true));
                for slave in [0x58u8, 0x96, 0x68, 0x6a, 0x6c, 0x6e, 0xd8] {
                    m.insert(slave, SlaveFile::new(false));
                }
                m
            },
            read_script: HashMap::new(),
            write_count: [0, 0],
            corrupt: None,
            fifo: [
                std::collections::VecDeque::new(),
                std::collections::VecDeque::new(),
            ],
            downstream_edid: [[0; 512]; 4],
            ddc_auto_complete: true,
            w1c70_irq: false,
        }));
        let model2 = Arc::clone(&model);
        let bus0 = GC570D_RECEIVER_BUSES[0];
        let bus1 = GC570D_RECEIVER_BUSES[1];
        mock.set_hook(Some(Box::new(move |m: &MockMmio, off: u32, val: u32| {
            let (idx, base, irq) = if (bus0.base..bus0.base + 0x40).contains(&off) {
                (0usize, bus0.base, bus0.irq)
            } else if (bus1.base..bus1.base + 0x40).contains(&off) {
                (1usize, bus1.base, bus1.irq)
            } else {
                return;
            };
            if off != base + GC570D_I2C_COMMAND {
                return;
            }
            let mut md = model2.lock().unwrap_or_else(|e| e.into_inner());
            if val == GC570D_I2C_READ_COMMAND {
                let slave = m.get_reg(base + GC570D_I2C_SLAVE) as u8;
                let addr = m.get_reg(base + GC570D_I2C_ADDRESS) as u8;
                let count = (m.get_reg(base + GC570D_I2C_COUNT) as usize).max(1);
                let mut bytes: Vec<u8> = Vec::with_capacity(count);
                if count > 1 && addr == 0x30 && matches!(slave & !1, 0x68 | 0x6a | 0x6c | 0x6e) {
                    // Emulated DDC engine: serve the window programmed via
                    // regs 0x2a (offset) / 0x2d (segment) from the
                    // downstream EDID image of this aux port.
                    let port_idx = ((slave & !1) - 0x68) / 2;
                    let (seg, off) = match md.slaves.get(&(slave & !1)) {
                        Some(sf) => (
                            sf.flat.get(&0x2d).copied().unwrap_or(0),
                            sf.flat.get(&0x2a).copied().unwrap_or(0),
                        ),
                        None => (0, 0),
                    };
                    let linear = seg as usize * 256 + off as usize;
                    for k in 0..count {
                        let li = linear + k;
                        bytes.push(if li < 512 {
                            md.downstream_edid[port_idx as usize][li]
                        } else {
                            0
                        });
                    }
                } else {
                    for _ in 0..count {
                        let v = if let Some(q) = md.read_script.get_mut(&addr) {
                            q.pop_front().unwrap_or(0)
                        } else if slave == (GC570D_I2C_EDID_ADDR8 as u8 | 1) {
                            md.edid[idx][addr as usize]
                        } else if slave == (GC570D_I2C_RECEIVER_ADDR8 as u8 | 1) {
                            *md.regs[idx].get(&addr).unwrap_or(&0)
                        } else if let Some(sf) = md.slaves.get(&(slave & !1)) {
                            sf.read(addr)
                        } else {
                            0
                        };
                        bytes.push(v);
                    }
                }
                let last = bytes.last().copied().unwrap_or(0);
                md.fifo[idx] = bytes.into_iter().collect();
                m.set_reg(base + GC570D_I2C_READ_FIFO, last as u32);
                m.set_reg(base + GC570D_I2C_STATUS, GC570D_I2C_READ_OK);
                m.raise_irq(irq);
            } else if val == GC570D_I2C_WRITE_COMMAND {
                let slave = m.get_reg(base + GC570D_I2C_SLAVE) as u8;
                let addr = m.get_reg(base + GC570D_I2C_ADDRESS) as u8;
                let mut v = m.get_reg(base + GC570D_I2C_WRITE_FIFO) as u8;
                let ddc_auto_complete = md.ddc_auto_complete;
                let w1c70_irq = md.w1c70_irq;
                md.write_count[idx] += 1;
                if slave == GC570D_I2C_EDID_ADDR8 as u8 {
                    if let Some(rule) = md.corrupt.as_mut() {
                        if rule.addr == addr && rule.remaining > 0 {
                            v ^= rule.xor;
                            rule.remaining = rule.remaining.saturating_sub(1);
                        }
                    }
                    md.edid[idx][addr as usize] = v;
                } else if slave == GC570D_I2C_RECEIVER_ADDR8 as u8 {
                    md.regs[idx].insert(addr, v);
                } else if let Some(sf) = md.slaves.get_mut(&slave) {
                    if w1c70_irq
                        && slave == 0x70
                        && matches!(
                            addr,
                            0x05 | 0x06
                                | 0x07
                                | 0x08
                                | 0x09
                                | 0x10
                                | 0x11
                                | 0x12
                                | 0x13
                                | 0x14
                                | 0x15
                                | 0x19
                                | 0x1a
                                | 0x1b
                                | 0x1d
                        )
                    {
                        // Hardware write-1-to-clear IRQ semantics.
                        let cur = sf.read(addr);
                        sf.write(addr, cur & !v);
                    } else {
                        sf.write(addr, v);
                    }
                    // Emulated DDC engine: trigger/abort commands
                    // auto-complete by raising status reg 0x2f.
                    if ddc_auto_complete
                        && matches!(slave, 0x68 | 0x6a | 0x6c | 0x6e)
                        && addr == 0x2e
                    {
                        sf.flat.insert(0x2f, 0xb8);
                    }
                }
                m.set_reg(base + GC570D_I2C_STATUS, GC570D_I2C_WRITE_OK);
                m.raise_irq(irq);
            }
        })));
        let model3 = Arc::clone(&model);
        mock.set_read_hook(Some(Box::new(move |_m: &MockMmio, off: u32| {
            let (idx, base) = if (bus0.base..bus0.base + 0x40).contains(&off) {
                (0usize, bus0.base)
            } else if (bus1.base..bus1.base + 0x40).contains(&off) {
                (1usize, bus1.base)
            } else {
                return None;
            };
            if off != base + GC570D_I2C_READ_FIFO {
                return None;
            }
            let mut md = model3.lock().unwrap_or_else(|e| e.into_inner());
            md.fifo[idx].pop_front().map(|v| v as u32)
        })));
        let pdev = PciDev {
            bdf: "0000:01:00.0".to_string(),
            vfio: VfioContext::new(),
            irq_event_valid: AtomicBool::new(false),
            resource0_flags: crate::dev::IORESOURCE_MEM,
        };
        let dev = Arc::new(Gc570dDev::new(
            pdev,
            Box::new(ArcMmio(Arc::clone(&mock))),
            0x2000,
        ));
        (dev, mock, model)
    }

    fn reg(model: &Arc<Mutex<Model>>, bus: usize, addr: u8) -> u8 {
        *model.lock().unwrap().regs[bus].get(&addr).unwrap_or(&0)
    }

    fn set_reg(model: &Arc<Mutex<Model>>, bus: usize, addr: u8, val: u8) {
        model.lock().unwrap().regs[bus].insert(addr, val);
    }

    fn set_splitter_reg(model: &Arc<Mutex<Model>>, addr: u8, val: u8) {
        set_slave_bank_reg(model, 0x70, 0, addr, val);
    }

    fn set_slave_reg(model: &Arc<Mutex<Model>>, slave: u8, addr: u8, val: u8) {
        model
            .lock()
            .unwrap()
            .slaves
            .get_mut(&slave)
            .expect("slave not modeled")
            .flat
            .insert(addr, val);
    }

    fn set_slave_bank_reg(model: &Arc<Mutex<Model>>, slave: u8, bank: u8, addr: u8, val: u8) {
        let mut m = model.lock().unwrap();
        let sf = m.slaves.get_mut(&slave).expect("slave not modeled");
        if sf.banked_mode && addr != 0x0f {
            sf.banked.insert((bank, addr), val);
        } else {
            sf.flat.insert(addr, val);
        }
    }

    fn get_slave_reg(model: &Arc<Mutex<Model>>, slave: u8, addr: u8) -> u8 {
        model
            .lock()
            .unwrap()
            .slaves
            .get(&slave)
            .expect("slave not modeled")
            .read(addr)
    }

    fn get_slave_bank_reg(model: &Arc<Mutex<Model>>, slave: u8, bank: u8, addr: u8) -> u8 {
        let m = model.lock().unwrap();
        let sf = m.slaves.get(&slave).expect("slave not modeled");
        if sf.banked_mode && addr != 0x0f {
            *sf.banked.get(&(bank, addr)).unwrap_or(&0)
        } else {
            *sf.flat.get(&addr).unwrap_or(&0)
        }
    }

    fn script_reads(model: &Arc<Mutex<Model>>, addr: u8, values: &[u8]) {
        model
            .lock()
            .unwrap()
            .read_script
            .insert(addr, values.iter().copied().collect());
    }

    /// Program the splitter slave registers for a 1920x1080 timing with a
    /// fixed 10-bit counter sample of 0x156 (342) per read.
    fn setup_splitter_1080p(model: &Arc<Mutex<Model>>) {
        set_splitter_reg(model, 0x9a, 0x01);
        set_splitter_reg(model, 0x99, 0x56);
        // htotal 2200 (0x898), hactive 1920 (0x780)
        set_splitter_reg(model, 0x9c, 0x08);
        set_splitter_reg(model, 0x9b, 0x98);
        set_splitter_reg(model, 0x9e, 0x07);
        set_splitter_reg(model, 0x9d, 0x80);
        // hfront 44, hsync 44, flags 0
        set_splitter_reg(model, 0xa1, 0x00);
        set_splitter_reg(model, 0xa0, 0x2c);
        set_splitter_reg(model, 0x9f, 0x2c);
        set_splitter_reg(model, 0xaa, 0x00);
        // vtotal 1125 (0x465), vactive 1080 (0x438)
        set_splitter_reg(model, 0xa3, 0x04);
        set_splitter_reg(model, 0xa2, 0x65);
        set_splitter_reg(model, 0xa5, 0x04);
        set_splitter_reg(model, 0xa4, 0x38);
        // vfront 4, vsync 5, depth code 0
        set_splitter_reg(model, 0xa8, 0x00);
        set_splitter_reg(model, 0xa7, 0x04);
        set_splitter_reg(model, 0xa6, 0x05);
        set_splitter_reg(model, 0x98, 0x00);
    }

    /// Expected pixel clock (kHz) for the model above, computed with the
    /// C formula: (rclk * 0xc800 / counter_sum) * 107 / 100 with
    /// counter_sum = 100 * 342.
    fn expected_pixel_clock(rclk: u32) -> u32 {
        let counter_sum: u64 = 100 * 342;
        (((rclk as u64) * 0xc800 / counter_sum) * 107 / 100) as u32
    }

    #[test]
    fn vic_frame_rate_cea_mapping() {
        // Boundaries of every CEA range in gc570d_vic_frame_rate().
        for vic in 1..=16 {
            assert_eq!(vic_frame_rate(vic), 60, "vic {vic}");
        }
        assert_eq!(vic_frame_rate(35), 60);
        assert_eq!(vic_frame_rate(36), 60);
        for vic in 17..=31 {
            assert_eq!(vic_frame_rate(vic), 50, "vic {vic}");
        }
        for vic in 37..=39 {
            assert_eq!(vic_frame_rate(vic), 50, "vic {vic}");
        }
        assert_eq!(vic_frame_rate(32), 24);
        assert_eq!(vic_frame_rate(60), 24);
        assert_eq!(vic_frame_rate(33), 25);
        assert_eq!(vic_frame_rate(61), 25);
        assert_eq!(vic_frame_rate(34), 30);
        assert_eq!(vic_frame_rate(62), 30);
        for vic in 40..=45 {
            assert_eq!(vic_frame_rate(vic), 100, "vic {vic}");
        }
        assert_eq!(vic_frame_rate(64), 100);
        for vic in 46..=51 {
            assert_eq!(vic_frame_rate(vic), 120, "vic {vic}");
        }
        assert_eq!(vic_frame_rate(63), 120);
        for vic in 52..=55 {
            assert_eq!(vic_frame_rate(vic), 200, "vic {vic}");
        }
        for vic in 56..=59 {
            assert_eq!(vic_frame_rate(vic), 240, "vic {vic}");
        }
        assert_eq!(vic_frame_rate(0), 0);
        assert_eq!(vic_frame_rate(65), 0);
        assert_eq!(vic_frame_rate(255), 0);
    }

    #[test]
    fn it6802_audio_rate_codes() {
        assert_eq!(it6802_audio_rate(0x0), 44100);
        assert_eq!(it6802_audio_rate(0x2), 48000);
        assert_eq!(it6802_audio_rate(0x3), 32000);
        assert_eq!(it6802_audio_rate(0x4), 88200);
        assert_eq!(it6802_audio_rate(0x6), 24000);
        assert_eq!(it6802_audio_rate(0xa), 96000);
        assert_eq!(it6802_audio_rate(0xc), 176400);
        assert_eq!(it6802_audio_rate(0xe), 192000);
        for code in [0x1, 0x5, 0x7, 0x8, 0x9, 0xb, 0xd, 0xf] {
            assert_eq!(it6802_audio_rate(code), 0, "code {code:#x}");
        }
    }

    #[test]
    fn it68051_edid_checksums_match_known_values() {
        let mut blk0: u8 = 0;
        let mut blk1: u8 = 0;
        let ret = it68051_calculate_edid_checksums(Some(&mut blk0), Some(&mut blk1));
        assert_eq!(ret, 0);
        // Independently computed from the C table (wrapping subtract).
        assert_eq!(blk0, 0x9a);
        assert_eq!(blk1, 0x81);
        assert_eq!(blk0, GC570D_IT68051_EDID[127]);
        assert_eq!(blk1, GC570D_IT68051_EDID[255]);
        // Nullable out-pointers are accepted like in C.
        assert_eq!(it68051_calculate_edid_checksums(None, None), 0);
    }

    #[test]
    fn it68051_select_page_is_masked_rmw() {
        let (dev, _mock, model) = make_rig();
        set_reg(&model, 0, 0x0f, 0xf8);
        assert_eq!(it68051_select_page(&dev, 4), 0);
        // (0xf8 & !0x07) | (4 & 0x07) = 0xfc
        assert_eq!(reg(&model, 0, 0x0f), 0xfc);
        assert_eq!(it68051_select_page(&dev, 0), 0);
        assert_eq!(reg(&model, 0, 0x0f), 0xf8);
    }

    #[test]
    fn it68051_apply_base_table_happy_path() {
        let (dev, _mock, model) = make_rig();
        assert_eq!(it68051_apply_base_table(&dev), 0);
        // 116 table entries + the final page-0 restore, each update8 =
        // one receiver-slave write.
        assert_eq!(model.lock().unwrap().write_count[0], 117);
        // Page 0 restored (register 0x0f low 3 bits clear).
        assert_eq!(reg(&model, 0, 0x0f) & 0x07, 0);
    }

    #[test]
    fn it6802_init_happy_path() {
        let (dev, _mock, model) = make_rig();
        assert_eq!(it6802_init(&dev), 0);
        // 82 table entries + 3 tail updates (0xc0 set, 0xc0 clear, 0x51).
        assert_eq!(model.lock().unwrap().write_count[1], 85);
        assert_eq!(reg(&model, 1, 0xc0) & 0x20, 0);
        assert_eq!(reg(&model, 1, 0x51) & 0x01, 0);
    }

    #[test]
    fn it6802_program_edid_happy_path() {
        let (dev, _mock, model) = make_rig();
        assert_eq!(it6802_program_edid(&dev), 0);
        {
            let md = model.lock().unwrap();
            // All 254 payload bytes landed in the EDID RAM.
            for block in 0..2usize {
                for i in 0..127usize {
                    let address = block * 128 + i;
                    assert_eq!(md.edid[1][address], IT6802_EDID[address], "byte {address}");
                }
            }
        }
        // Checksum/patch registers (receiver slave).
        assert_eq!(reg(&model, 1, 0xc1), 0xa3);
        assert_eq!(reg(&model, 1, 0xc4), IT6802_EDID[127]);
        assert_eq!(reg(&model, 1, 0xc5), IT6802_EDID[255]);
        assert_eq!(reg(&model, 1, 0xc8), IT6802_EDID[127]);
        assert_eq!(reg(&model, 1, 0xc9), IT6802_EDID[255].wrapping_sub(0x10));
    }

    #[test]
    fn it6802_program_edid_detects_corruption() {
        let (dev, _mock, model) = make_rig();
        // Corrupt every EDID write to byte 5.
        model.lock().unwrap().corrupt = Some(CorruptRule {
            addr: 5,
            xor: 0xff,
            remaining: usize::MAX,
        });
        let ret = it6802_program_edid(&dev);
        assert_eq!(ret, -libc::EILSEQ);
    }

    #[test]
    fn it68051_program_edid_happy_path() {
        let (dev, _mock, model) = make_rig();
        assert_eq!(it68051_program_edid(&dev), 0);
        let md = model.lock().unwrap();
        for block in 0..2usize {
            for i in 0..127usize {
                let address = block * 128 + i;
                assert_eq!(
                    md.edid[0][address], GC570D_IT68051_EDID[address],
                    "byte {address}"
                );
            }
        }
        drop(md);
        // Flat model: the page-4 port register writes overwrite the
        // page-0 ones (same addresses), so the final values are the
        // port-1 ones. Port-1 physical address 2.0.0.0, port-1 checksum
        // = block1 - 0x10 = 0x71.
        assert_eq!(reg(&model, 0, 0xc7), 0x20);
        assert_eq!(reg(&model, 0, 0xc8), 0x00);
        assert_eq!(reg(&model, 0, 0xca), 0x71);
        assert_eq!(reg(&model, 0, 0xc9), 0x9a);
        // Latch sequence tail: page 0 selected, port-0 reset update
        // 0x6b mask 0x0c value 0x08 applied to an initial 0.
        assert_eq!(reg(&model, 0, 0x0f) & 0x07, 0);
        assert_eq!(reg(&model, 0, 0x6b) & 0x0c, 0x08);
    }

    #[test]
    fn it68051_program_edid_retries_after_transient_corruption() {
        let (dev, _mock, model) = make_rig();
        // Corrupt only the first write to byte 5; the retry rewrites it
        // correctly and verification passes on attempt 2.
        model.lock().unwrap().corrupt = Some(CorruptRule {
            addr: 5,
            xor: 0xff,
            remaining: 1,
        });
        assert_eq!(it68051_program_edid(&dev), 0);
        assert_eq!(model.lock().unwrap().edid[0][5], GC570D_IT68051_EDID[5]);
    }

    #[test]
    fn it68051_program_edid_fails_after_three_attempts() {
        let (dev, _mock, model) = make_rig();
        model.lock().unwrap().corrupt = Some(CorruptRule {
            addr: 5,
            xor: 0xff,
            remaining: usize::MAX,
        });
        let ret = it68051_program_edid(&dev);
        assert_eq!(ret, -libc::EILSEQ);
        // Page 0 restored even on the error path.
        assert_eq!(reg(&model, 0, 0x0f) & 0x07, 0);
    }

    #[test]
    fn it6802_link_status_decodes_reg0a() {
        let (dev, _mock, model) = make_rig();
        let mut source_5v = false;
        let mut scdt = false;

        set_reg(&model, 1, 0x0a, 0x81);
        assert_eq!(it6802_link_status(&dev, &mut source_5v, &mut scdt), 0);
        assert!(source_5v);
        assert!(scdt);

        set_reg(&model, 1, 0x0a, 0x01);
        assert_eq!(it6802_link_status(&dev, &mut source_5v, &mut scdt), 0);
        assert!(source_5v);
        assert!(!scdt);

        set_reg(&model, 1, 0x0a, 0x80);
        assert_eq!(it6802_link_status(&dev, &mut source_5v, &mut scdt), 0);
        assert!(!source_5v);
        assert!(scdt);

        set_reg(&model, 1, 0x0a, 0x00);
        assert_eq!(it6802_link_status(&dev, &mut source_5v, &mut scdt), 0);
        assert!(!source_5v);
        assert!(!scdt);
    }

    #[test]
    fn it6802_set_hpd_tristate_without_source_5v() {
        let (dev, _mock, model) = make_rig();
        // No source 5 V: HPD output stays tri-stated (hpd = 0).
        set_reg(&model, 1, 0x0a, 0x00);
        set_reg(&model, 1, 0xb0, 0xff);
        assert_eq!(it6802_set_hpd(&dev, true), 0);
        // update8(0xb0, 0x03, 0x00) on 0xff -> 0xfc
        assert_eq!(reg(&model, 1, 0xb0), 0xfc);
        // Page select restored to 0 around the 0xb0 access.
        assert_eq!(reg(&model, 1, 0x0f) & 0x03, 0);
    }

    #[test]
    fn it6802_set_hpd_high_low_with_source_5v() {
        let (dev, _mock, model) = make_rig();
        set_reg(&model, 1, 0x0a, 0x01);
        set_reg(&model, 1, 0xb0, 0xff);
        assert_eq!(it6802_set_hpd(&dev, true), 0);
        // hpd = 0x03: (0xff & !0x03) | 0x03 = 0xff
        assert_eq!(reg(&model, 1, 0xb0), 0xff);
        assert_eq!(it6802_set_hpd(&dev, false), 0);
        // hpd = 0x01: (0xff & !0x03) | 0x01 = 0xfd
        assert_eq!(reg(&model, 1, 0xb0), 0xfd);
        assert_eq!(reg(&model, 1, 0x0f) & 0x03, 0);
    }

    #[test]
    fn it6802_frame_rate_reads_vic_from_page2() {
        let (dev, _mock, model) = make_rig();
        // VIC 16 (1080p60) in the flat model's register 0x18.
        set_reg(&model, 1, 0x18, 16);
        let mut rate: u16 = 0;
        assert_eq!(it6802_frame_rate(&dev, &mut rate), 0);
        assert_eq!(rate, 60);
        // Page select restored after the read.
        assert_eq!(reg(&model, 1, 0x0f) & 0x03, 0);

        set_reg(&model, 1, 0x18, 0);
        assert_eq!(it6802_frame_rate(&dev, &mut rate), 0);
        assert_eq!(rate, 0);
    }

    #[test]
    fn it6802_format_init_unspecified_colorimetry_vic1_selects_601_limited() {
        let (dev, _mock, model) = make_rig();
        // input_mode = 0 (RGB), colorimetry unspecified, quantization
        // limited, VIC 1 -> bt709 fallback bit clear -> 601 limited.
        set_reg(&model, 1, 0x15, 0x00);
        set_reg(&model, 1, 0x16, 0x00);
        set_reg(&model, 1, 0x17, 0x04);
        set_reg(&model, 1, 0x18, 0x01);
        assert_eq!(it6802_format_init(&dev), 0);
        assert_eq!(dev.video_input_frame_rate.load(Ordering::SeqCst), 60);
        for (i, b) in CSC_601_LIMITED.iter().enumerate() {
            assert_eq!(reg(&model, 1, 0x70 + i as u8), *b, "csc byte {i}");
        }
        // 0x65: update8(0x03, 0x02) then update8(0x30, 0x20) on initial 0
        // -> 0x02 | 0x20 = 0x22.
        assert_eq!(reg(&model, 1, 0x65), 0x22);
        assert_eq!(reg(&model, 1, 0x0f) & 0x03, 0);
    }

    #[test]
    fn it6802_format_init_bt709_full_from_colorimetry() {
        let (dev, _mock, model) = make_rig();
        set_reg(&model, 1, 0x15, 0x00);
        // C field = 0x80 -> bt709; quantization 0 -> full range.
        set_reg(&model, 1, 0x16, 0x80);
        set_reg(&model, 1, 0x17, 0x00);
        set_reg(&model, 1, 0x18, 0x10);
        assert_eq!(it6802_format_init(&dev), 0);
        for (i, b) in CSC_709_FULL.iter().enumerate() {
            assert_eq!(reg(&model, 1, 0x70 + i as u8), *b, "csc byte {i}");
        }
        assert_eq!(dev.video_input_frame_rate.load(Ordering::SeqCst), 60);
    }

    #[test]
    fn it6802_format_init_vic60_fallback_is_bt709() {
        let (dev, _mock, model) = make_rig();
        set_reg(&model, 1, 0x15, 0x00);
        // Unspecified C field, VIC >= 60 -> bt709 = true (C fallback).
        set_reg(&model, 1, 0x16, 0x00);
        set_reg(&model, 1, 0x17, 0x04);
        set_reg(&model, 1, 0x18, 60);
        assert_eq!(it6802_format_init(&dev), 0);
        for (i, b) in CSC_709_LIMITED.iter().enumerate() {
            assert_eq!(reg(&model, 1, 0x70 + i as u8), *b, "csc byte {i}");
        }
        assert_eq!(dev.video_input_frame_rate.load(Ordering::SeqCst), 24);
    }

    #[test]
    fn it6802_format_init_yuv_input_skips_csc() {
        let (dev, _mock, model) = make_rig();
        // input_mode = 1 (YUV 4:2:2) -> no CSC matrix write, 0x65 = 0x00
        // from the else branch, then 0x20 from the bus-width update.
        set_reg(&model, 1, 0x15, 0x20);
        set_reg(&model, 1, 0x16, 0x80);
        set_reg(&model, 1, 0x17, 0x00);
        set_reg(&model, 1, 0x18, 0x10);
        assert_eq!(it6802_format_init(&dev), 0);
        assert_eq!(reg(&model, 1, 0x70), 0);
        assert_eq!(reg(&model, 1, 0x65), 0x20);
    }

    #[test]
    fn it6802_output_enable_requires_scdt() {
        let (dev, _mock, model) = make_rig();
        set_reg(&model, 1, 0x0a, 0x01); // 5 V present, no SCDT
        assert_eq!(it6802_output_enable(&dev), -libc::ENOLINK);
    }

    #[test]
    fn it6802_output_enable_happy_path() {
        let (dev, _mock, model) = make_rig();
        set_reg(&model, 1, 0x0a, 0x80); // SCDT
        set_reg(&model, 1, 0x99, 0x50); // -> color_clock 0x04
        assert_eq!(it6802_output_enable(&dev), 0);
        assert_eq!(reg(&model, 1, 0x65) & 0x0c, 0x04);
        assert_eq!(reg(&model, 1, 0x84), 0x8f);
        assert_eq!(reg(&model, 1, 0x6a), 0x81);
        assert_eq!(reg(&model, 1, 0x52) & 0x1f, 0x1f);

        // Deep-color mode 0x60 -> color_clock 0x08.
        set_reg(&model, 1, 0x99, 0x60);
        assert_eq!(it6802_output_enable(&dev), 0);
        assert_eq!(reg(&model, 1, 0x65) & 0x0c, 0x08);
    }

    #[test]
    fn it6802_audio_output_set_disabled_mutes() {
        let (dev, _mock, model) = make_rig();
        assert_eq!(it6802_audio_output_set(&dev, false), 0);
        assert_eq!(reg(&model, 1, 0x52) & 0x1f, 0x1f);
    }

    #[test]
    fn it6802_audio_output_set_rejects_invalid_audio() {
        let (dev, _mock, model) = make_rig();
        // AUDIO_VALID (bit 7) clear.
        set_reg(&model, 1, 0xaa, 0x02);
        assert_eq!(it6802_audio_output_set(&dev, true), -libc::ENODATA);

        // Non-LPCM (bit 6 set).
        set_reg(&model, 1, 0xaa, 0xc2);
        assert_eq!(it6802_audio_output_set(&dev, true), -libc::EOPNOTSUPP);

        // Unknown sample-rate code.
        set_reg(&model, 1, 0xaa, 0x82);
        set_reg(&model, 1, 0xab, 0x00);
        set_reg(&model, 1, 0xae, 0x01);
        assert_eq!(it6802_audio_output_set(&dev, true), -libc::EINVAL);
    }

    #[test]
    fn it6802_audio_output_set_happy_path_unmutes() {
        let (dev, _mock, model) = make_rig();
        // AUDIO_VALID | channels code 2, LPCM, 48 kHz.
        set_reg(&model, 1, 0xaa, 0x82);
        set_reg(&model, 1, 0xab, 0x00);
        set_reg(&model, 1, 0xae, 0x02);
        assert_eq!(it6802_audio_output_set(&dev, true), 0);
        // Final update8(0x52, 0x1f, 0x00) unmutes: 0x1f -> 0x00.
        assert_eq!(reg(&model, 1, 0x52) & 0x1f, 0x00);
    }

    #[test]
    fn it68051_pulse_hpd_toggles_bridge_reset_bit7() {
        let (dev, mock, model) = make_rig();
        set_reg(&model, 0, 0x13, 0xa5);
        assert_eq!(it68051_pulse_hpd(&dev), 0);
        // set_reset_bit(7, false) then set_reset_bit(7, true): the final
        // XILINX_RESET value has bit 7 set (initial register value 0).
        assert_eq!(mock.get_reg(GC570D_REG_XILINX_RESET) & (1 << 7), 1 << 7);
        // Page 0 was selected for the reg13 read and left selected.
        assert_eq!(reg(&model, 0, 0x0f) & 0x07, 0);
    }

    #[test]
    fn set_reset_bit_rmw_preserves_other_bits() {
        let (dev, mock, _model) = make_rig();
        mock.set_reg(GC570D_REG_XILINX_RESET, 0x0000_0025);
        set_reset_bit(&dev, 7, true);
        assert_eq!(mock.get_reg(GC570D_REG_XILINX_RESET), 0x0000_00a5);
        set_reset_bit(&dev, 7, false);
        assert_eq!(mock.get_reg(GC570D_REG_XILINX_RESET), 0x0000_0025);
        set_reset_bit(&dev, 0, false);
        assert_eq!(mock.get_reg(GC570D_REG_XILINX_RESET), 0x0000_0024);
    }

    /* -------------------------------------------------------------- */
    /* splitter::measure_rx_timing                                    */
    /* -------------------------------------------------------------- */

    #[test]
    fn measure_rx_timing_requires_rclk() {
        let (dev, _mock, model) = make_rig();
        setup_splitter_1080p(&model);
        // splitter_rclk defaults to 0.
        let mut timing = crate::splitter::SplitterRxTiming::default();
        assert_eq!(
            crate::splitter::measure_rx_timing(&dev, 0, &mut timing),
            -libc::EAGAIN
        );
    }

    #[test]
    fn measure_rx_timing_decodes_1080p_timing() {
        let (dev, _mock, model) = make_rig();
        setup_splitter_1080p(&model);
        dev.splitter_rclk.store(100000, Ordering::SeqCst);
        let mut timing = crate::splitter::SplitterRxTiming::default();
        assert_eq!(crate::splitter::measure_rx_timing(&dev, 0, &mut timing), 0);
        assert_eq!(timing.counter_sum, 100 * 342);
        let pclk = expected_pixel_clock(100000);
        assert_eq!(timing.pixel_clock, pclk);
        assert_eq!(timing.tmds_clock, pclk); // depth code 0
        assert_eq!(timing.htotal, 2200);
        assert_eq!(timing.hactive, 1920);
        assert_eq!(timing.hfront, 44);
        assert_eq!(timing.hsync, 44);
        assert_eq!(timing.vtotal, 1125);
        assert_eq!(timing.vactive, 1080);
        assert_eq!(timing.vfront, 4);
        assert_eq!(timing.vsync, 5);
        assert_eq!(timing.flags, 0);
        assert_eq!(timing.depth_code, 0);
        // frame_rate = pclk*1000/htotal/vtotal (u32 math, truncated to u16)
        let expected_rate = (pclk * 1000 / 2200 / 1125) as u16;
        assert_eq!(timing.frame_rate, expected_rate);
    }

    #[test]
    fn measure_rx_timing_420_doubles_hactive() {
        let (dev, _mock, model) = make_rig();
        setup_splitter_1080p(&model);
        dev.splitter_rclk.store(100000, Ordering::SeqCst);
        let mut timing = crate::splitter::SplitterRxTiming::default();
        assert_eq!(crate::splitter::measure_rx_timing(&dev, 3, &mut timing), 0);
        assert_eq!(timing.hactive, 3840);
    }

    #[test]
    fn measure_rx_timing_depth_code_scales_tmds() {
        let (dev, _mock, model) = make_rig();
        setup_splitter_1080p(&model);
        dev.splitter_rclk.store(100000, Ordering::SeqCst);
        let pclk = expected_pixel_clock(100000);

        set_splitter_reg(&model, 0x98, 0x10); // depth_code 1
        let mut timing = crate::splitter::SplitterRxTiming::default();
        assert_eq!(crate::splitter::measure_rx_timing(&dev, 0, &mut timing), 0);
        assert_eq!(timing.depth_code, 1);
        assert_eq!(timing.tmds_clock, pclk * 125 / 100);

        set_splitter_reg(&model, 0x98, 0x20); // depth_code 2
        let mut timing = crate::splitter::SplitterRxTiming::default();
        assert_eq!(crate::splitter::measure_rx_timing(&dev, 0, &mut timing), 0);
        assert_eq!(timing.depth_code, 2);
        assert_eq!(timing.tmds_clock, pclk * 150 / 100);
    }

    #[test]
    fn measure_rx_timing_zero_counter_uses_denominator_one() {
        let (dev, _mock, model) = make_rig();
        setup_splitter_1080p(&model);
        set_splitter_reg(&model, 0x9a, 0x00);
        set_splitter_reg(&model, 0x99, 0x00);
        dev.splitter_rclk.store(1000, Ordering::SeqCst);
        let mut timing = crate::splitter::SplitterRxTiming::default();
        assert_eq!(crate::splitter::measure_rx_timing(&dev, 0, &mut timing), 0);
        assert_eq!(timing.counter_sum, 0);
        // denominator forced to 1: (1000 * 0xc800 / 1) * 107 / 100
        assert_eq!(timing.pixel_clock, ((1000u64 * 0xc800) * 107 / 100) as u32);
    }

    /* -------------------------------------------------------------- */
    /* it68051_calibrate                                               */
    /* -------------------------------------------------------------- */

    #[test]
    fn it68051_calibrate_locked_on_first_poll() {
        let (dev, _mock, model) = make_rig();
        set_reg(&model, 0, 0x08, 0x30);
        set_reg(&model, 0, 0x0d, 0x30);
        assert_eq!(it68051_calibrate(&dev), 0);
        // Final cleanup writes.
        assert_eq!(reg(&model, 0, 0x08) & 0x30, 0x30);
        assert_eq!(reg(&model, 0, 0x29) & 0x01, 0x00);
        assert_eq!(reg(&model, 0, 0x24) & 0x04, 0x00);
        assert_eq!(reg(&model, 0, 0x3c) & 0x10, 0x10);
        // Page 0 restored.
        assert_eq!(reg(&model, 0, 0x0f) & 0x07, 0);
    }

    #[test]
    fn it68051_calibrate_unlocked_runs_full_poll_and_recovers() {
        let (dev, _mock, model) = make_rig();
        // No lock bits: all 36 polls expire, re-toggles fire every 6th
        // poll, and the post-loop recovery sequence runs.
        assert_eq!(it68051_calibrate(&dev), 0);
        // Re-toggle sequences end with the bit cleared.
        assert_eq!(reg(&model, 0, 0x2a) & 0x40, 0x00);
        assert_eq!(reg(&model, 0, 0x32) & 0x40, 0x00);
        assert_eq!(reg(&model, 0, 0x0f) & 0x07, 0);
    }

    /* -------------------------------------------------------------- */
    /* it68051_measure_cpoclk                                          */
    /* -------------------------------------------------------------- */

    /// Script the a/b/c/d measurement bank reads for a cpoclk of 28500
    /// (0x6f54): a=(ff,ff), b=(00,00) -> offset 4, c=(54,6f), d=(00,00).
    fn script_cpoclk_28500(model: &Arc<Mutex<Model>>) {
        set_reg(model, 0, 0x60, 0x19); // ready on the first check
        script_reads(model, 0x61, &[0xff, 0x00, 0x54, 0x00]);
        script_reads(model, 0x62, &[0xff, 0x00, 0x6f, 0x00]);
    }

    #[test]
    fn it68051_measure_cpoclk_happy_path() {
        let (dev, _mock, model) = make_rig();
        script_cpoclk_28500(&model);
        let mut cpoclk: u32 = 0;
        assert_eq!(it68051_measure_cpoclk(&dev, &mut cpoclk), 0);
        assert_eq!(cpoclk, 0x6f54);
        // offset = 4 detected from the a/b banks and written to reg 0x50.
        assert_eq!(reg(&model, 0, 0x50), 4);
        // Unlock sequence finished: 0xf8 cleared, page 0 restored.
        assert_eq!(reg(&model, 0, 0xf8), 0x00);
        assert_eq!(reg(&model, 0, 0x0f) & 0x07, 0);
    }

    #[test]
    fn it68051_measure_cpoclk_div100_path() {
        let (dev, _mock, model) = make_rig();
        set_reg(&model, 0, 0x60, 0x19);
        // value = 0x39f3c0 = 3797952; d62 = 0xc0 -> /100 = 37979, in range.
        script_reads(&model, 0x61, &[0xff, 0x00, 0xc0, 0x39]);
        script_reads(&model, 0x62, &[0xff, 0x00, 0xf3, 0xc0]);
        let mut cpoclk: u32 = 0;
        assert_eq!(it68051_measure_cpoclk(&dev, &mut cpoclk), 0);
        assert_eq!(cpoclk, 37979);
    }

    #[test]
    fn it68051_measure_cpoclk_clamps_out_of_range() {
        let (dev, _mock, model) = make_rig();
        set_reg(&model, 0, 0x60, 0x19);
        // All-zero banks: a==(00,00) so offset stays 0; value 0 < 0x6f54.
        script_reads(&model, 0x61, &[0x00, 0x00, 0x00, 0x00]);
        script_reads(&model, 0x62, &[0x00, 0x00, 0x00, 0x00]);
        let mut cpoclk: u32 = 0;
        assert_eq!(it68051_measure_cpoclk(&dev, &mut cpoclk), 0);
        assert_eq!(cpoclk, 38000);
        assert_eq!(reg(&model, 0, 0x50), 0);
    }

    #[test]
    fn it68051_measure_cpoclk_retries_when_not_ready() {
        let (dev, _mock, model) = make_rig();
        // First 0x60 read says not-ready, the poll read says ready.
        script_reads(&model, 0x60, &[0x00, 0x19]);
        script_reads(&model, 0x61, &[0xff, 0x00, 0x54, 0x00]);
        script_reads(&model, 0x62, &[0xff, 0x00, 0x6f, 0x00]);
        let mut cpoclk: u32 = 0;
        assert_eq!(it68051_measure_cpoclk(&dev, &mut cpoclk), 0);
        assert_eq!(cpoclk, 0x6f54);
        // The retry path ran the page-0 0xcf update.
        assert_eq!(reg(&model, 0, 0xcf) & 0x01, 0x01);
    }

    /* -------------------------------------------------------------- */
    /* it68051_timing_init                                             */
    /* -------------------------------------------------------------- */

    #[test]
    fn it68051_timing_init_rev_b0() {
        let (dev, _mock, model) = make_rig();
        set_reg(&model, 0, 0x04, 0xb0);
        script_cpoclk_28500(&model);
        assert_eq!(it68051_timing_init(&dev), 0);
        // cpoclk = 28500 -> rclk 14250, timer 15675, fraction 172.
        assert_eq!(reg(&model, 0, 0x91) & 0x3f, 15);
        assert_eq!(reg(&model, 0, 0x92), 172);
        // revision 0xb0: page-3 short timer write.
        assert_eq!(reg(&model, 0, 0xfa), 142);
        assert_eq!(reg(&model, 0, 0xfd), 0);
        // Clock divider registers.
        assert_eq!(reg(&model, 0, 0x45), 91); // 28500 / 0x138
        assert_eq!(reg(&model, 0, 0x44), 18); // (28500 / 0x138) / 5
        assert_eq!(reg(&model, 0, 0x46), 12); // 28500 / 0x910
        assert_eq!(reg(&model, 0, 0x47), 5); // 28500 / 0x14c0
        assert_eq!(reg(&model, 0, 0xaa) & 0x1f, 0x0c);
        assert_eq!(reg(&model, 0, 0x0f) & 0x07, 0);
    }

    #[test]
    fn it68051_timing_init_rev_b1() {
        let (dev, _mock, model) = make_rig();
        set_reg(&model, 0, 0x04, 0xb1);
        script_cpoclk_28500(&model);
        assert_eq!(it68051_timing_init(&dev), 0);
        // revision 0xb1: page-1 0xfd write plus the 0xfe update chain
        // (flat model accumulates: 0x0c | 0x10 | 0x80 = 0x9c).
        assert_eq!(reg(&model, 0, 0xfd), 142);
        assert_eq!(reg(&model, 0, 0xfe), 0x9c);
        assert_eq!(reg(&model, 0, 0xfa), 0);
        assert_eq!(reg(&model, 0, 0x45), 91);
    }

    /* -------------------------------------------------------------- */
    /* it68051_video_output_on                                         */
    /* -------------------------------------------------------------- */

    /// Program a locked 1080p RGB source: receiver regs + splitter timing
    /// with rclk 90000 (pixel clock below the 150001 kHz dual-pixel
    /// threshold).
    fn setup_locked_1080p_rgb(dev: &Arc<Gc570dDev>, model: &Arc<Mutex<Model>>) {
        set_reg(model, 0, 0x19, 0x80); // signal locked
        set_reg(model, 0, 0x15, 0x00); // input_color 0 (RGB)
        set_reg(model, 0, 0x16, 0x80); // colorimetry 2
        set_reg(model, 0, 0x17, 0x00); // extended colorimetry 0
        set_reg(model, 0, 0xaa, 0x00); // no source AVMute packet
        set_reg(model, 0, 0xc0, 0x00); // page-1 mode: (mode&0xc0)==0
        setup_splitter_1080p(model);
        dev.splitter_rclk.store(90000, Ordering::SeqCst);
    }

    #[test]
    fn video_output_on_early_out_when_auto_phase_not_ready() {
        let (dev, _mock, model) = make_rig();
        setup_locked_1080p_rgb(&dev, &model);
        dev.hdmi1_auto_phase.store(1, Ordering::SeqCst);
        dev.hdmi1_auto_ready.store(false, Ordering::SeqCst);
        assert_eq!(it68051_video_output_on(&dev), -libc::ENOLINK);
        assert!(!dev.video0_receiver_output_valid.load(Ordering::SeqCst));
        // No I2C traffic at all on the early-out path.
        assert_eq!(model.lock().unwrap().write_count[0], 0);
    }

    #[test]
    fn video_output_on_early_out_when_splitter_pump_busy() {
        let (dev, _mock, model) = make_rig();
        setup_locked_1080p_rgb(&dev, &model);
        dev.splitter_pump_thread.store(true, Ordering::SeqCst);
        // completed_mask BIT(1) clear -> busy.
        dev.splitter_worker_completed_mask
            .store(0, Ordering::SeqCst);
        assert_eq!(it68051_video_output_on(&dev), -libc::ENOLINK);
        assert_eq!(model.lock().unwrap().write_count[0], 0);
    }

    #[test]
    fn video_output_on_requires_signal_lock() {
        let (dev, _mock, model) = make_rig();
        setup_locked_1080p_rgb(&dev, &model);
        set_reg(&model, 0, 0x19, 0x00); // not locked
        assert_eq!(it68051_video_output_on(&dev), -libc::ENOLINK);
        assert!(!dev.video0_receiver_output_valid.load(Ordering::SeqCst));
    }

    #[test]
    fn video_output_on_happy_path_rgb_single_pixel() {
        let (dev, _mock, model) = make_rig();
        setup_locked_1080p_rgb(&dev, &model);
        assert_eq!(it68051_video_output_on(&dev), 0);
        assert!(dev.video0_receiver_output_valid.load(Ordering::SeqCst));
        assert_eq!(dev.video0_receiver_width.load(Ordering::SeqCst), 1920);
        assert_eq!(dev.video0_receiver_height.load(Ordering::SeqCst), 1080);
        assert_eq!(dev.video0_receiver_input_color.load(Ordering::SeqCst), 0);
        assert_eq!(dev.video0_receiver_colorimetry.load(Ordering::SeqCst), 2);
        assert!(!dev.video0_receiver_dual_pixel.load(Ordering::SeqCst));
        // RGB input: no CSC matrix written, page-1 reg85 cleared instead.
        assert_eq!(reg(&model, 0, 0x70), 0);
        assert_eq!(reg(&model, 0, 0x85), 0x00);
        // AVMute asserted then released to 0x80 on page-0 reg 0x4f.
        assert_eq!(reg(&model, 0, 0x4f), 0x80);
        // mode (0xc0 & 0xc0) == 0 -> 0xc5 = 0x38, released back to 0x38.
        assert_eq!(reg(&model, 0, 0xc5), 0x38);
        // Stable-state marker written before the AVI decode.
        assert_eq!(reg(&model, 0, 0x90), 0x8f);
        assert_eq!(reg(&model, 0, 0x0f) & 0x07, 0);
    }

    #[test]
    fn video_output_on_yuv420_dual_pixel() {
        let (dev, _mock, model) = make_rig();
        setup_locked_1080p_rgb(&dev, &model);
        set_reg(&model, 0, 0x15, 0x60); // input_color 3 (YCbCr 4:2:0)
        set_reg(&model, 0, 0x16, 0x40); // colorimetry 1 (BT.601)
        set_reg(&model, 0, 0xc0, 0x01); // mode BIT(0): write 0xc6 path
        assert_eq!(it68051_video_output_on(&dev), 0);
        assert!(dev.video0_receiver_output_valid.load(Ordering::SeqCst));
        // measure_rx_timing doubles the 4:2:0 sample count.
        assert_eq!(dev.video0_receiver_width.load(Ordering::SeqCst), 3840);
        assert!(dev.video0_receiver_dual_pixel.load(Ordering::SeqCst));
        // output_color = 2 (4:2:0 SDR keeps YCbCr444): 0x6b holds
        // input_color<<4 | output_color<<2 = 0x30 | 0x08 = 0x38.
        assert_eq!(reg(&model, 0, 0x6b), 0x38);
        // dual-pixel page-1 registers.
        assert_eq!(reg(&model, 0, 0xbd) & 0x30, 0x10);
        // input_color == 3 -> 0xc4 written with 0x00.
        assert_eq!(reg(&model, 0, 0xc4), 0x00);
        // mode BIT(0) release path leaves 0xc5 bit 0 set.
        assert_eq!(reg(&model, 0, 0xc5) & 0x01, 0x01);
        assert_eq!(reg(&model, 0, 0x4f), 0x80);
    }

    #[test]
    fn video_output_on_retention_fast_path() {
        let (dev, _mock, model) = make_rig();
        setup_locked_1080p_rgb(&dev, &model);
        // Pre-existing valid output matching the measured signal.
        dev.video0_receiver_output_valid
            .store(true, Ordering::SeqCst);
        dev.video0_receiver_width.store(1920, Ordering::SeqCst);
        dev.video0_receiver_height.store(1080, Ordering::SeqCst);
        dev.video0_receiver_interlaced
            .store(false, Ordering::SeqCst);
        dev.video0_receiver_input_color.store(0, Ordering::SeqCst);
        dev.video0_receiver_colorimetry.store(2, Ordering::SeqCst);
        dev.video0_receiver_extended_colorimetry
            .store(0, Ordering::SeqCst);
        dev.video0_receiver_dual_pixel
            .store(false, Ordering::SeqCst);
        // Page-0 reg 0x4f BIT(5) clear -> retained.
        set_reg(&model, 0, 0x4f, 0x00);
        assert_eq!(it68051_video_output_on(&dev), 0);
        assert!(dev.video0_receiver_output_valid.load(Ordering::SeqCst));
        // The full reprogram prologue never ran: reg 0x64 untouched and
        // only a handful of writes happened (lock check + marker + AVI +
        // retention read + restore).
        assert_eq!(reg(&model, 0, 0x64), 0x00);
        assert!(model.lock().unwrap().write_count[0] < 20);
    }

    #[test]
    fn video_output_on_eagain_when_c5_bit7_set() {
        let (dev, _mock, model) = make_rig();
        setup_locked_1080p_rgb(&dev, &model);
        // Script the page-1 0x c5 reads: RMW reads see 0x00/0x80, the
        // direct read after the mode write returns 0x80 (hardware AVMute
        // status) -> -EAGAIN.
        script_reads(&model, 0xc5, &[0x00, 0x80, 0x80]);
        assert_eq!(it68051_video_output_on(&dev), -libc::EAGAIN);
        assert!(!dev.video0_receiver_output_valid.load(Ordering::SeqCst));
        assert_eq!(reg(&model, 0, 0x0f) & 0x07, 0);
    }

    /* -------------------------------------------------------------- */
    /* splitter init sequences (gc570d-splitter.c:170-1900)           */
    /* -------------------------------------------------------------- */

    fn setup_splitter_core_identity(model: &Arc<Mutex<Model>>) {
        set_slave_reg(model, 0x58, 0x00, 0x54);
        set_slave_reg(model, 0x58, 0x01, 0x49);
        set_slave_reg(model, 0x58, 0x02, 0x63);
        set_slave_reg(model, 0x58, 0x03, 0x66);
        set_slave_reg(model, 0x58, 0x60, 0x19);
    }

    #[test]
    fn splitter_core_preamble_happy_path() {
        let (dev, _mock, model) = make_rig();
        setup_splitter_core_identity(&model);
        dev.splitter_edid_published.store(true, Ordering::SeqCst);
        assert_eq!(crate::splitter::splitter_core_preamble(&dev), 0);
        assert!(!dev.splitter_edid_published.load(Ordering::SeqCst));
        // Reset released, programming writes landed (slave 0x58).
        assert_eq!(get_slave_reg(&model, 0x58, 0x0a), 0x00);
        assert_eq!(get_slave_reg(&model, 0x58, 0x10), 0x6e);
        assert_eq!(get_slave_reg(&model, 0x58, 0xf0), 0x71);
        assert_eq!(get_slave_reg(&model, 0x58, 0xf1), 0x97);
        assert_eq!(get_slave_reg(&model, 0x58, 0x08) & 0x0f, 0x0f);
    }

    #[test]
    fn splitter_core_preamble_rejects_bad_identity() {
        let (dev, _mock, model) = make_rig();
        setup_splitter_core_identity(&model);
        set_slave_reg(&model, 0x58, 0x00, 0x00);
        assert_eq!(crate::splitter::splitter_core_preamble(&dev), -libc::ENODEV);
    }

    #[test]
    fn splitter_core_preamble_rejects_bad_firmware() {
        let (dev, _mock, model) = make_rig();
        setup_splitter_core_identity(&model);
        set_slave_reg(&model, 0x58, 0x60, 0x18);
        assert_eq!(
            crate::splitter::splitter_core_preamble(&dev),
            -libc::EOPNOTSUPP
        );
    }

    #[test]
    fn splitter_core_preamble_eio_when_firmware_lost_after_reset() {
        let (dev, _mock, model) = make_rig();
        setup_splitter_core_identity(&model);
        // First 0x60 read OK, the post-reset read returns garbage.
        script_reads(&model, 0x60, &[0x19, 0x00]);
        assert_eq!(crate::splitter::splitter_core_preamble(&dev), -libc::EIO);
    }

    /// Slave 0x58/0x96 state after a successful core preamble, as
    /// required by clock_init's validation reads.
    fn setup_after_core_preamble(model: &Arc<Mutex<Model>>) {
        set_slave_reg(model, 0x58, 0x08, 0x0f);
        set_slave_reg(model, 0x58, 0x10, 0x6e);
    }

    #[test]
    fn splitter_clock_init_happy_path() {
        let (dev, _mock, model) = make_rig();
        setup_after_core_preamble(&model);
        // initial[0]=0x1234, initial[1]=0 -> seed 0x00b0;
        // sample[0]=0x55f0, sample[1]=0 -> sipdata 22000 -> rclk 22000.
        script_reads(&model, 0x61, &[0x34, 0x00, 0xf0, 0x00]);
        script_reads(&model, 0x62, &[0x12, 0x00, 0x55, 0x00]);
        assert_eq!(crate::splitter::splitter_clock_init(&dev), 0);
        assert_eq!(dev.splitter_rclk.load(Ordering::SeqCst), 22000);
        // time_lo_max = 220000 = 0x35b60.
        assert_eq!(get_slave_reg(&model, 0x96, 0x11), 0x60);
        assert_eq!(get_slave_reg(&model, 0x96, 0x12), 0x5b);
        assert_eq!(get_slave_reg(&model, 0x96, 0x13) & 0x03, 0x03);
        assert_eq!(get_slave_reg(&model, 0x58, 0x1e) & 0x3f, 22);
        assert_eq!(get_slave_reg(&model, 0x58, 0x1f), 0x00);
        // Measurement cleanup ran: 0x5f/0x0f cleared, 0xff released.
        assert_eq!(get_slave_reg(&model, 0x58, 0x5f), 0x00);
        assert_eq!(get_slave_reg(&model, 0x58, 0x0f), 0x00);
        assert_eq!(get_slave_reg(&model, 0x58, 0xff), 0xff);
    }

    #[test]
    fn splitter_clock_init_validates_preamble() {
        let (dev, _mock, model) = make_rig();
        // reg 0x08 low nibble != 0x0f -> -EAGAIN before any unlock, so
        // the cleanup writes must NOT run.
        set_slave_reg(&model, 0x58, 0x08, 0x00);
        set_slave_reg(&model, 0x58, 0x10, 0x6e);
        assert_eq!(crate::splitter::splitter_clock_init(&dev), -libc::EAGAIN);
        assert_eq!(get_slave_reg(&model, 0x58, 0xff), 0x00);
        assert_eq!(dev.splitter_rclk.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn splitter_clock_init_clamps_rclk_and_divides_by_100() {
        let (dev, _mock, model) = make_rig();
        setup_after_core_preamble(&model);
        // sample[1] = 0xc001: (sample[1]&0xc000)==0xc000 -> sipdata
        // = (0x01<<16)|0 = 65536, /100 = 655; delta 21345 >= 12001 ->
        // rclk clamped to 22000.
        script_reads(&model, 0x61, &[0x34, 0x00, 0x00, 0x01]);
        script_reads(&model, 0x62, &[0x12, 0x00, 0x00, 0xc0]);
        assert_eq!(crate::splitter::splitter_clock_init(&dev), 0);
        assert_eq!(dev.splitter_rclk.load(Ordering::SeqCst), 22000);
    }

    #[test]
    fn splitter_route_init_happy_path() {
        let (dev, _mock, model) = make_rig();
        set_slave_reg(&model, 0x58, 0x1e, 0x16);
        set_slave_reg(&model, 0x96, 0x13, 0x03);
        assert_eq!(crate::splitter::splitter_route_init(&dev), 0);
        assert_eq!(get_slave_reg(&model, 0x96, 0x50) & 0x04, 0x00);
        assert_eq!(get_slave_reg(&model, 0x96, 0x2c), 0x69);
        assert_eq!(get_slave_reg(&model, 0x96, 0x2d), 0x6b);
        assert_eq!(get_slave_reg(&model, 0x96, 0x2e), 0x6d);
        assert_eq!(get_slave_reg(&model, 0x96, 0x2f), 0x6f);
    }

    #[test]
    fn splitter_route_init_eagain_without_rclk() {
        let (dev, _mock, model) = make_rig();
        set_slave_reg(&model, 0x58, 0x1e, 0x00);
        assert_eq!(crate::splitter::splitter_route_init(&dev), -libc::EAGAIN);
    }

    #[test]
    fn splitter_route_init_eilseq_on_verify_mismatch() {
        let (dev, _mock, model) = make_rig();
        set_slave_reg(&model, 0x58, 0x1e, 0x16);
        set_slave_reg(&model, 0x96, 0x13, 0x03);
        // The verify read of 0x2c returns a stale value.
        script_reads(&model, 0x2c, &[0x00]);
        assert_eq!(crate::splitter::splitter_route_init(&dev), -libc::EILSEQ);
    }

    fn setup_splitter_route(model: &Arc<Mutex<Model>>) {
        set_slave_reg(model, 0x96, 0x2c, 0x69);
        set_slave_reg(model, 0x96, 0x2d, 0x6b);
        set_slave_reg(model, 0x96, 0x2e, 0x6d);
        set_slave_reg(model, 0x96, 0x2f, 0x6f);
    }

    #[test]
    fn splitter_output_preamble_happy_path() {
        let (dev, _mock, model) = make_rig();
        setup_splitter_route(&model);
        assert_eq!(crate::splitter::splitter_output_preamble(&dev), 0);
        // Final state of the reset/start/stop sequence (slave 0x70 bank 0).
        assert_eq!(get_slave_bank_reg(&model, 0x70, 0, 0x22), 0x00);
        assert_eq!(get_slave_bank_reg(&model, 0x70, 0, 0x23), 0xa0);
        assert_eq!(get_slave_bank_reg(&model, 0x70, 0, 0x24), 0x00);
    }

    #[test]
    fn splitter_output_preamble_eagain_on_route_mismatch() {
        let (dev, _mock, model) = make_rig();
        setup_splitter_route(&model);
        set_slave_reg(&model, 0x96, 0x2c, 0x00);
        assert_eq!(
            crate::splitter::splitter_output_preamble(&dev),
            -libc::EAGAIN
        );
    }

    /// Slave 0x70 bank-0 state after a successful output preamble, as
    /// required by post_reset_init's validation reads.
    fn setup_after_output_preamble(model: &Arc<Mutex<Model>>) {
        set_slave_bank_reg(model, 0x70, 0, 0x22, 0x00);
        set_slave_bank_reg(model, 0x70, 0, 0x23, 0xa0);
        set_slave_bank_reg(model, 0x70, 0, 0x24, 0x00);
    }

    #[test]
    fn splitter_post_reset_init_happy_path() {
        let (dev, _mock, model) = make_rig();
        setup_after_output_preamble(&model);
        // reg 0x08 reads: initial CAOF read sees the lock bits (loop
        // skipped), the set-08-30 RMW read and the verify read see 0
        // (hardware W1C status bits; the flat model cannot express that).
        script_reads(&model, 0x08, &[0x30, 0x00, 0x00]);
        assert_eq!(crate::splitter::splitter_post_reset_init(&dev), 0);
        assert_eq!(get_slave_bank_reg(&model, 0x70, 0, 0x3c) & 0x10, 0x10);
        assert_eq!(get_slave_bank_reg(&model, 0x70, 0, 0x29) & 0x01, 0x00);
        assert_eq!(get_slave_bank_reg(&model, 0x70, 0, 0x24) & 0x04, 0x00);
        // Bank 0 restored.
        assert_eq!(get_slave_reg(&model, 0x70, 0x0f) & 0x03, 0x00);
    }

    #[test]
    fn splitter_post_reset_init_caof_timeout_recovers() {
        let (dev, _mock, model) = make_rig();
        setup_after_output_preamble(&model);
        // All 0x08 reads return 0: the 31-poll loop expires, the timeout
        // recovery runs, and the final verify still passes.
        script_reads(&model, 0x08, &[0x00; 40]);
        assert_eq!(crate::splitter::splitter_post_reset_init(&dev), 0);
        // Restart toggles end cleared.
        assert_eq!(get_slave_bank_reg(&model, 0x70, 0, 0x2a) & 0x40, 0x00);
        assert_eq!(get_slave_reg(&model, 0x70, 0x0f) & 0x03, 0x00);
    }

    #[test]
    fn splitter_output_mode_init_happy_path() {
        let (dev, _mock, model) = make_rig();
        // Validation: 0x24 bit 2 clear, 0x3c bit 4 set (bank 0).
        set_slave_bank_reg(&model, 0x70, 0, 0x24, 0x00);
        set_slave_bank_reg(&model, 0x70, 0, 0x3c, 0x10);
        assert_eq!(crate::splitter::splitter_output_mode_init(&dev), 0);
        // Bank emulation proof: reg 0xe3 holds different values per bank.
        assert_eq!(get_slave_bank_reg(&model, 0x70, 0, 0xe3), 0x04);
        assert_eq!(get_slave_bank_reg(&model, 0x70, 3, 0xe3), 0x03);
        assert_eq!(get_slave_bank_reg(&model, 0x70, 0, 0x28), 0xd9);
        assert_eq!(get_slave_bank_reg(&model, 0x70, 3, 0x28), 0x9f);
        assert_eq!(get_slave_bank_reg(&model, 0x70, 3, 0xf0), 0xa0);
        // Bank 0 restored.
        assert_eq!(get_slave_reg(&model, 0x70, 0x0f) & 0x03, 0x00);
    }

    #[test]
    fn splitter_output_mode_init_eagain_on_validation() {
        let (dev, _mock, model) = make_rig();
        set_slave_bank_reg(&model, 0x70, 0, 0x24, 0x04);
        set_slave_bank_reg(&model, 0x70, 0, 0x3c, 0x10);
        assert_eq!(
            crate::splitter::splitter_output_mode_init(&dev),
            -libc::EAGAIN
        );
    }

    /// Slave 0x70 state after a successful output_mode_init, as required
    /// by output_followup's validation reads.
    fn setup_after_output_mode_init(model: &Arc<Mutex<Model>>) {
        set_slave_bank_reg(model, 0x70, 0, 0x26, 0xff);
        set_slave_bank_reg(model, 0x70, 0, 0x28, 0xd9);
    }

    #[test]
    fn splitter_output_followup_happy_path_with_hpd_transition() {
        let (dev, _mock, model) = make_rig();
        setup_after_output_mode_init(&model);
        // Bank-3 HPD register reads 0xca -> transition branch runs.
        set_slave_bank_reg(&model, 0x70, 3, 0xab, 0xca);
        assert_eq!(crate::splitter::splitter_output_followup(&dev), 0);
        assert_eq!(get_slave_bank_reg(&model, 0x70, 3, 0xab), 0x00);
        assert_eq!(get_slave_bank_reg(&model, 0x70, 3, 0xac), 0x00);
        assert_eq!(get_slave_bank_reg(&model, 0x70, 3, 0x27), 0x9f);
        assert_eq!(get_slave_bank_reg(&model, 0x70, 3, 0x20), 0x1b);
        assert_eq!(get_slave_bank_reg(&model, 0x70, 3, 0x21), 0x03);
        assert_eq!(get_slave_bank_reg(&model, 0x70, 0, 0x26), 0xff);
        assert_eq!(get_slave_reg(&model, 0x70, 0x0f) & 0x03, 0x00);
    }

    #[test]
    fn splitter_output_followup_skips_hpd_transition() {
        let (dev, _mock, model) = make_rig();
        setup_after_output_mode_init(&model);
        set_slave_bank_reg(&model, 0x70, 3, 0xab, 0x00);
        set_slave_bank_reg(&model, 0x70, 3, 0xac, 0x55);
        assert_eq!(crate::splitter::splitter_output_followup(&dev), 0);
        // No transition: 0xab/0xac untouched.
        assert_eq!(get_slave_bank_reg(&model, 0x70, 3, 0xab), 0x00);
        assert_eq!(get_slave_bank_reg(&model, 0x70, 3, 0xac), 0x55);
    }

    #[test]
    fn splitter_aux_enable_pulse_happy_path() {
        let (dev, _mock, model) = make_rig();
        set_slave_bank_reg(&model, 0x70, 0, 0x55, 0x00);
        assert_eq!(crate::splitter::splitter_aux_enable_pulse(&dev), 0);
        assert_eq!(get_slave_bank_reg(&model, 0x70, 0, 0xc5) & 0x01, 0x01);
        assert_eq!(get_slave_reg(&model, 0x96, 0x20), 0x00);
    }

    #[test]
    fn splitter_aux_ports_init_happy_path() {
        let (dev, _mock, model) = make_rig();
        // Hardware default: aux reg 0x18 reads 0x03 (the verify expects
        // (0x18 & 0xdf) == 0x03 after the power sequences).
        for slave in [0x68u8, 0x6a, 0x6c, 0x6e] {
            set_slave_reg(&model, slave, 0x18, 0x03);
        }
        assert_eq!(crate::splitter::splitter_aux_ports_init(&dev), 0);
        assert_eq!(get_slave_reg(&model, 0x96, 0x15) & 0x08, 0x08);
        assert_eq!(get_slave_reg(&model, 0x58, 0x08) & 0x0f, 0x00);
        assert_eq!(get_slave_reg(&model, 0x58, 0x0d), 0x00);
        // Ports 1/2 were marked completed-mask-cleared by power-down.
        assert_eq!(
            dev.splitter_worker_completed_mask.load(Ordering::SeqCst) & 0x06,
            0x00
        );
    }

    #[test]
    fn splitter_irq_init_happy_path() {
        let (dev, _mock, model) = make_rig();
        // reg 0x07 is write-only on hardware (reads back 0); the flat
        // model would return the written 0x1f, so script the verify read.
        script_reads(&model, 0x07, &[0x00]);
        assert_eq!(crate::splitter::splitter_irq_init(&dev), 0);
        assert_eq!(get_slave_reg(&model, 0x58, 0x08) & 0x0f, 0x0f);
        assert_eq!(get_slave_reg(&model, 0x58, 0x19), 0x1f);
        assert_eq!(get_slave_reg(&model, 0x58, 0x1a), 0x01);
        assert_eq!(get_slave_reg(&model, 0x58, 0x1c), 0x2f);
        for slave in [0x68u8, 0x6a, 0x6c, 0x6e] {
            assert_eq!(get_slave_reg(&model, slave, 0xc1) & 0x01, 0x01);
            assert_eq!(get_slave_reg(&model, slave, 0x88) & 0x01, 0x01);
            assert_eq!(get_slave_reg(&model, slave, 0x41) & 0x01, 0x00);
        }
    }

    /* -------------------------------------------------------------- */
    /* measure_channel_clock / scdt_channel_setup / tmds_low_rate_eq  */
    /* -------------------------------------------------------------- */

    #[test]
    fn measure_channel_clock_requires_rclk() {
        let (dev, _mock, _model) = make_rig();
        let mut pclk = 0u32;
        let mut vclk = 0u32;
        assert_eq!(
            crate::splitter::measure_channel_clock(&dev, 0, &mut pclk, &mut vclk, None),
            -libc::EAGAIN
        );
    }

    #[test]
    fn measure_channel_clock_happy_path() {
        let (dev, _mock, model) = make_rig();
        dev.splitter_rclk.store(22000, Ordering::SeqCst);
        // Slave 0x68 (port 0): counter sample ((0x01&0x0f)<<8|0x80)*2 = 768
        // -> divider 1; the aux 0x07 RMWs restore 0x01 before the initial
        // read and oscillate 0x11/0x91 in the loop (same 10-bit sample).
        set_slave_reg(&model, 0x68, 0x06, 0x80);
        set_slave_reg(&model, 0x68, 0x07, 0x01);
        set_slave_bank_reg(&model, 0x70, 0, 0x98, 0x00); // depth code 0
        let mut pclk = 0u32;
        let mut vclk = 0u32;
        let mut sample = crate::splitter::SplitterClockSample::default();
        assert_eq!(
            crate::splitter::measure_channel_clock(
                &dev,
                0,
                &mut pclk,
                &mut vclk,
                Some(&mut sample)
            ),
            0
        );
        assert_eq!(sample.initial_counter, 768);
        assert_eq!(sample.counter_sum, 7680);
        assert_eq!(sample.divisor, 384);
        assert_eq!(sample.divider, 1);
        assert_eq!(sample.depth_code, 0);
        // pclk = ((22000<<12)/384)*107/100 = 251092; vclk = pclk*107/100.
        assert_eq!(pclk, 251092);
        assert_eq!(vclk, 268668);
    }

    #[test]
    fn measure_channel_clock_depth_scaling() {
        let (dev, _mock, model) = make_rig();
        dev.splitter_rclk.store(22000, Ordering::SeqCst);
        set_slave_reg(&model, 0x68, 0x06, 0x80);
        set_slave_reg(&model, 0x68, 0x07, 0x01);
        set_slave_bank_reg(&model, 0x70, 0, 0x98, 0x10); // depth code 1
        let mut pclk = 0u32;
        let mut vclk = 0u32;
        assert_eq!(
            crate::splitter::measure_channel_clock(&dev, 0, &mut pclk, &mut vclk, None),
            0
        );
        // depth 1: pclk = 251092*5/4 = 313865; vclk = 313865*107/100.
        assert_eq!(pclk, 313865);
        assert_eq!(vclk, 335835);
    }

    #[test]
    fn scdt_channel_setup_requires_rclk() {
        let (dev, _mock, _model) = make_rig();
        let mut pclk = 0u32;
        let mut vclk = 0u32;
        assert_eq!(
            crate::splitter::scdt_channel_setup(&dev, 0, &mut pclk, &mut vclk),
            -libc::EAGAIN
        );
    }

    #[test]
    fn scdt_channel_setup_happy_path_port0() {
        let (dev, _mock, model) = make_rig();
        dev.splitter_rclk.store(22000, Ordering::SeqCst);
        set_slave_reg(&model, 0x68, 0x06, 0x80);
        set_slave_reg(&model, 0x68, 0x07, 0x01);
        set_slave_bank_reg(&model, 0x70, 0, 0x98, 0x00);
        let mut pclk = 0u32;
        let mut vclk = 0u32;
        assert_eq!(
            crate::splitter::scdt_channel_setup(&dev, 0, &mut pclk, &mut vclk),
            0
        );
        assert_eq!(pclk, 251092);
        assert_eq!(vclk, 268668);
        // vclk 268668: >100000 -> 0x84=0x04; >162000 -> 0x88 bit2;
        // port 0, <310001 -> reg87=0x09, reg8b=0x09, reg89=0x21.
        assert_eq!(get_slave_reg(&model, 0x68, 0x84) & 0x07, 0x04);
        assert_eq!(get_slave_reg(&model, 0x68, 0x88) & 0x04, 0x04);
        assert_eq!(get_slave_reg(&model, 0x68, 0x87) & 0x1f, 0x09);
        assert_eq!(get_slave_reg(&model, 0x68, 0x89) & 0xbf, 0x21);
        assert_eq!(get_slave_reg(&model, 0x68, 0x8b) & 0x0f, 0x09);
        assert_eq!(get_slave_reg(&model, 0x68, 0x18) & 0x80, 0x80);
        // IRQ byte clears 0x10..0x15 and the double 0x01=0 writes landed.
        for reg in 0x10u8..=0x15 {
            assert_eq!(get_slave_reg(&model, 0x68, reg), 0x00);
        }
    }

    #[test]
    fn scdt_channel_setup_port1_invalidates_receiver_and_audio() {
        let (dev, _mock, model) = make_rig();
        dev.splitter_rclk.store(22000, Ordering::SeqCst);
        set_slave_reg(&model, 0x6a, 0x06, 0x80);
        set_slave_reg(&model, 0x6a, 0x07, 0x01);
        set_slave_bank_reg(&model, 0x70, 0, 0x98, 0x00);
        dev.video0_receiver_output_valid
            .store(true, Ordering::SeqCst);
        dev.audio0_prepared.store(true, Ordering::SeqCst);
        dev.audio0_running.store(true, Ordering::SeqCst);
        dev.splitter_worker_completed_mask
            .store(0x06, Ordering::SeqCst);
        let mut pclk = 0u32;
        let mut vclk = 0u32;
        assert_eq!(
            crate::splitter::scdt_channel_setup(&dev, 1, &mut pclk, &mut vclk),
            0
        );
        assert!(!dev.video0_receiver_output_valid.load(Ordering::SeqCst));
        assert!(dev.audio0_recovering.load(Ordering::SeqCst));
        // Port 1 cleared from the completed mask (bit 1), bit 2 kept.
        assert_eq!(
            dev.splitter_worker_completed_mask.load(Ordering::SeqCst) & 0x06,
            0x04
        );
    }

    #[test]
    fn tmds_low_rate_equalize_no_receiver_state_returns_zero() {
        let (dev, _mock, model) = make_rig();
        // detail13 bit 4 clear -> early return 0 with no writes.
        set_slave_bank_reg(&model, 0x70, 0, 0x13, 0x00);
        set_slave_bank_reg(&model, 0x70, 0, 0x14, 0x00);
        assert_eq!(crate::splitter::tmds_low_rate_equalize(&dev), 0);
        assert_eq!(model.lock().unwrap().write_count[0], 0);
    }

    #[test]
    fn tmds_low_rate_equalize_rejects_hdmi2_mode() {
        let (dev, _mock, model) = make_rig();
        set_slave_bank_reg(&model, 0x70, 0, 0x13, 0x10);
        set_slave_bank_reg(&model, 0x70, 0, 0x14, 0x40);
        assert_eq!(
            crate::splitter::tmds_low_rate_equalize(&dev),
            -libc::EOPNOTSUPP
        );
    }

    #[test]
    fn tmds_low_rate_equalize_happy_path() {
        let (dev, _mock, model) = make_rig();
        set_slave_bank_reg(&model, 0x70, 0, 0x13, 0x10);
        set_slave_bank_reg(&model, 0x70, 0, 0x14, 0x00);
        // First IRQ07 poll read reports done (0xc0).
        script_reads(&model, 0x07, &[0xc0]);
        // Bank-3 lane raw values and status: lanes 0/1 OK, lane 2 not.
        set_slave_bank_reg(&model, 0x70, 3, 0xd5, 0x90);
        set_slave_bank_reg(&model, 0x70, 3, 0xd6, 0x85);
        set_slave_bank_reg(&model, 0x70, 3, 0xd7, 0x9f);
        set_slave_bank_reg(&model, 0x70, 3, 0xd0, 0x0f);
        assert_eq!(crate::splitter::tmds_low_rate_equalize(&dev), 0);
        assert_eq!(dev.splitter_eq_state.load(Ordering::SeqCst), 4);
        assert_eq!(dev.splitter_eq_retry.load(Ordering::SeqCst), 0);
        // Coefficients (raw - 0x80, fallback = lane0 raw 0x10 for lane 2)
        // are written in bank 3 by the state-3 finalizer.
        assert_eq!(get_slave_bank_reg(&model, 0x70, 3, 0x27), 0x90);
        assert_eq!(get_slave_bank_reg(&model, 0x70, 3, 0x28), 0x85);
        assert_eq!(get_slave_bank_reg(&model, 0x70, 3, 0x29), 0x90);
        assert_eq!(get_slave_bank_reg(&model, 0x70, 0, 0x53) & 0x20, 0x20);
        assert_eq!(get_slave_bank_reg(&model, 0x70, 0, 0x05) & 0x20, 0x20);
    }

    #[test]
    fn tmds_low_rate_equalize_retries_three_times_then_succeeds() {
        let (dev, _mock, model) = make_rig();
        set_slave_bank_reg(&model, 0x70, 0, 0x13, 0x10);
        set_slave_bank_reg(&model, 0x70, 0, 0x14, 0x00);
        // Each attempt's first IRQ07 poll read reports done.
        script_reads(&model, 0x07, &[0xc0, 0xc0, 0xc0]);
        // No lane ever reports OK (0xd0 = 0): coefficients fall back to
        // 0x9f; attempt 3 exits via the attempt >= 3 rule.
        set_slave_bank_reg(&model, 0x70, 3, 0xd0, 0x00);
        assert_eq!(crate::splitter::tmds_low_rate_equalize(&dev), 0);
        assert_eq!(dev.splitter_eq_state.load(Ordering::SeqCst), 4);
        assert_eq!(dev.splitter_eq_retry.load(Ordering::SeqCst), 0);
        assert_eq!(get_slave_bank_reg(&model, 0x70, 3, 0x27), 0x9f);
    }
    /* splitter EDID/CTA chain (gc570d-splitter.c:2985-4331)         */

    /// Build a valid 128-byte EDID base block advertising `extensions`
    /// extension blocks.
    fn make_edid_base(extensions: u8) -> [u8; 128] {
        let mut blk = [0u8; 128];
        blk[..8].copy_from_slice(&[0x00, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x00]);
        blk[8] = 0x26;
        blk[9] = 0x85;
        blk[0x12] = 1;
        blk[0x13] = 3;
        blk[0x7e] = extensions;
        let sum = blk[..127].iter().fold(0u8, |a, b| a.wrapping_add(*b));
        blk[127] = 0u8.wrapping_sub(sum);
        blk
    }

    /// Build a CTA-861 extension block whose first data block is an HDMI
    /// VSDB with physical address `vsdb_phys`, followed by `extra`
    /// (header, payload) data blocks.
    fn make_cta_block(vsdb_phys: (u8, u8), extra: &[(u8, &[u8])]) -> [u8; 128] {
        let mut blk = [0u8; 128];
        blk[0] = 0x02;
        blk[1] = 0x03;
        let mut off = 4usize;
        blk[off] = 0x65; // tag 3 (vendor), length 5
        blk[off + 1] = 0x03;
        blk[off + 2] = 0x0c;
        blk[off + 3] = 0x00;
        blk[off + 4] = vsdb_phys.0;
        blk[off + 5] = vsdb_phys.1;
        off += 6;
        for (header, payload) in extra {
            blk[off] = *header;
            blk[off + 1..off + 1 + payload.len()].copy_from_slice(payload);
            off += 1 + payload.len();
        }
        blk[2] = off as u8;
        let sum = blk[..127].iter().fold(0u8, |a, b| a.wrapping_add(*b));
        blk[127] = 0u8.wrapping_sub(sum);
        blk
    }

    #[test]
    fn cta_physical_address_finds_hdmi_vsdb() {
        let cta = make_cta_block((0x10, 0x00), &[]);
        let (mut hi, mut lo) = (0u8, 0u8);
        assert_eq!(
            crate::splitter::cta_physical_address(&cta, &mut hi, &mut lo),
            0
        );
        assert_eq!((hi, lo), (0x10, 0x00));
    }

    #[test]
    fn cta_physical_address_rejects_malformed_cta() {
        let (mut hi, mut lo) = (0u8, 0u8);
        // Not a CTA extension block.
        let cta = [0u8; 128];
        assert_eq!(
            crate::splitter::cta_physical_address(&cta, &mut hi, &mut lo),
            -libc::EILSEQ
        );
        // Data-block collection end out of bounds.
        let mut cta = [0u8; 128];
        cta[0] = 0x02;
        cta[1] = 0x03;
        cta[2] = 3;
        assert_eq!(
            crate::splitter::cta_physical_address(&cta, &mut hi, &mut lo),
            -libc::EILSEQ
        );
        // Data block overrunning the collection end.
        let mut cta = [0u8; 128];
        cta[0] = 0x02;
        cta[1] = 0x03;
        cta[2] = 7;
        cta[4] = 0x7f; // tag 3, length 31 -> 4 + 31 >= 7
        assert_eq!(
            crate::splitter::cta_physical_address(&cta, &mut hi, &mut lo),
            -libc::EILSEQ
        );
        // Valid CTA without an HDMI VSDB.
        let mut cta = [0u8; 128];
        cta[0] = 0x02;
        cta[1] = 0x03;
        cta[2] = 7;
        cta[4] = 0x42; // tag 2 (video), length 2
        cta[5] = 0x01;
        cta[6] = 0x02;
        assert_eq!(
            crate::splitter::cta_physical_address(&cta, &mut hi, &mut lo),
            -libc::ENODATA
        );
    }

    #[test]
    fn windows_filter_cta_clears_unsupported_bits() {
        let mut cta = [0u8; 128];
        // HDMI VSDB 3D-present bit: pattern 03 0c 00 clears bit 6 of i+5.
        cta[5] = 0x03;
        cta[6] = 0x0c;
        cta[7] = 0x00;
        cta[10] = 0xff;
        // HDMI Forum VSDB deep-color-420 bit: pattern d8 5d c4 clears
        // bit 2 of i+6.
        cta[20] = 0xd8;
        cta[21] = 0x5d;
        cta[22] = 0xc4;
        cta[26] = 0xff;
        crate::splitter::windows_filter_cta(&mut cta);
        assert_eq!(cta[10], 0xbf);
        assert_eq!(cta[26], 0xfb);
        // Unrelated bytes are untouched.
        assert_eq!(cta[11], 0x00);
        assert_eq!(cta[27], 0x00);
    }

    #[test]
    fn read_downstream_edid_rejects_bad_port_and_missing_sink() {
        let (dev, _mock, _model) = make_rig();
        let mut edid = [0u8; 128];
        assert_eq!(
            crate::splitter::read_downstream_edid(&dev, 0, 0, &mut edid),
            -libc::EINVAL
        );
        assert_eq!(
            crate::splitter::read_downstream_edid(&dev, 3, 0, &mut edid),
            -libc::EINVAL
        );
        // Port 1 presence bit clear -> -ENOLINK.
        assert_eq!(
            crate::splitter::read_downstream_edid(&dev, 1, 0, &mut edid),
            -libc::ENOLINK
        );
    }

    #[test]
    fn read_downstream_edid_reads_full_block_via_ddc() {
        let (dev, _mock, model) = make_rig();
        let base = make_edid_base(0);
        model.lock().unwrap().downstream_edid[1][..128].copy_from_slice(&base);
        set_slave_reg(&model, 0x6a, 0x03, 0x01); // port 1 sink present

        let mut edid = [0u8; 128];
        assert_eq!(
            crate::splitter::read_downstream_edid(&dev, 1, 0, &mut edid),
            0
        );
        assert_eq!(edid, base);
        // The DDC engine was programmed for 32-byte chunks of block 0;
        // the last chunk used offset 96.
        assert_eq!(get_slave_reg(&model, 0x6a, 0x2b), 32);
        assert_eq!(get_slave_reg(&model, 0x6a, 0x2d), 0);
        assert_eq!(get_slave_reg(&model, 0x6a, 0x2a), 96);
        // DDC enable bit was released again by the chunk cleanup.
        assert_eq!(get_slave_reg(&model, 0x6a, 0x28) & 0x01, 0);
    }

    #[test]
    fn read_downstream_edid_ddc_timeout() {
        let (dev, _mock, model) = make_rig();
        let base = make_edid_base(0);
        model.lock().unwrap().downstream_edid[1][..128].copy_from_slice(&base);
        set_slave_reg(&model, 0x6a, 0x03, 0x01);
        // With the emulated DDC engine never completing, the chunk poll
        // times out and the DDC recover between attempts times out too.
        model.lock().unwrap().ddc_auto_complete = false;
        let mut edid = [0u8; 128];
        let ret = crate::splitter::read_downstream_edid(&dev, 1, 0, &mut edid);
        assert_eq!(ret, -libc::ETIMEDOUT);
    }

    #[test]
    fn edid_read_validates_downstream_image() {
        let (dev, _mock, model) = make_rig();
        let base = make_edid_base(1);
        let cta = make_cta_block((0x20, 0x00), &[]);
        {
            let mut m = model.lock().unwrap();
            m.downstream_edid[2][..128].copy_from_slice(&base);
            m.downstream_edid[2][128..256].copy_from_slice(&cta);
        }
        set_slave_reg(&model, 0x6c, 0x03, 0x01); // port 2 sink present
        assert_eq!(crate::splitter::edid_read(&dev), 0);
    }

    #[test]
    fn edid_read_requires_present_port() {
        let (dev, _mock, _model) = make_rig();
        assert_eq!(crate::splitter::edid_read(&dev), -libc::ENOLINK);
    }

    #[test]
    fn hpd_high_happy_path() {
        let (dev, _mock, model) = make_rig();
        set_slave_bank_reg(&model, 0x70, 0, 0x13, 0x01); // source present
        set_slave_reg(&model, 0x6a, 0x03, 0x01); // downstream present
        set_slave_bank_reg(&model, 0x70, 3, 0xab, 0x00); // HPD currently low

        assert_eq!(crate::splitter::hpd_high(&dev), 0);
        // Bank-3 AB register was raised and verified.
        assert_eq!(get_slave_bank_reg(&model, 0x70, 3, 0xab), 0xca);
        // Bank-0 HPD path registers.
        assert_eq!(get_slave_bank_reg(&model, 0x70, 0, 0x26), 0x00);
        assert_eq!(get_slave_bank_reg(&model, 0x70, 0, 0x55), 0xff);
        // Bank select restored to bank 0.
        assert_eq!(get_slave_reg(&model, 0x70, 0x0f) & 0x03, 0);
    }

    #[test]
    fn hpd_high_requires_source_and_downstream() {
        let (dev, _mock, model) = make_rig();
        // No source on 0x13 bit 0.
        assert_eq!(crate::splitter::hpd_high(&dev), -libc::ENOLINK);
        // Source present but no downstream sink on either aux port.
        set_slave_bank_reg(&model, 0x70, 0, 0x13, 0x01);
        assert_eq!(crate::splitter::hpd_high(&dev), -libc::ENOLINK);
    }

    #[test]
    fn windows_hpd_low_pulses_ab_register() {
        let (dev, _mock, model) = make_rig();
        set_slave_bank_reg(&model, 0x70, 3, 0xab, 0xca); // HPD currently high
        let mut stage: &str = "";
        assert_eq!(crate::splitter::windows_hpd(&dev, false, &mut stage), 0);
        // Low pulse: ab 0xca -> 0x4a -> 0x00, ac cleared, bank-0 path low.
        assert_eq!(get_slave_bank_reg(&model, 0x70, 3, 0xab), 0x00);
        assert_eq!(get_slave_bank_reg(&model, 0x70, 3, 0xac), 0x00);
        assert_eq!(get_slave_bank_reg(&model, 0x70, 0, 0x26), 0xff);
        assert_eq!(get_slave_bank_reg(&model, 0x70, 0, 0x55), 0x00);
        assert_eq!(get_slave_reg(&model, 0x70, 0x0f) & 0x03, 0);
    }

    #[test]
    fn windows_hpd_high_raises_ab_register() {
        let (dev, _mock, model) = make_rig();
        set_slave_bank_reg(&model, 0x70, 0, 0x13, 0x01);
        set_slave_bank_reg(&model, 0x70, 3, 0xab, 0x00);
        let mut stage: &str = "";
        assert_eq!(crate::splitter::windows_hpd(&dev, true, &mut stage), 0);
        assert_eq!(get_slave_bank_reg(&model, 0x70, 3, 0xab), 0xca);
        assert_eq!(get_slave_bank_reg(&model, 0x70, 0, 0x26), 0x00);
        assert_eq!(get_slave_bank_reg(&model, 0x70, 0, 0x55), 0xff);
    }

    #[test]
    fn windows_receiver_hdcp_off_happy_path_and_maintain() {
        let (dev, _mock, model) = make_rig();
        // HPD starts high so the low pulse writes are exercised.
        set_slave_bank_reg(&model, 0x70, 3, 0xab, 0xca);
        set_slave_bank_reg(&model, 0x70, 0, 0x13, 0x01);

        assert_eq!(crate::splitter::windows_receiver_hdcp_off(&dev), 0);
        assert!(dev.splitter_receiver_hdcp_off.load(Ordering::SeqCst));
        assert_eq!(get_slave_reg(&model, 0x58, 0x0a) & 0x04, 0x04);
        assert_eq!(get_slave_reg(&model, 0x58, 0x0c) & 0x04, 0x04);
        assert_eq!(get_slave_bank_reg(&model, 0x70, 0, 0x23) & 0x42, 0x42);
        // HPD pulse completed low then high.
        assert_eq!(get_slave_bank_reg(&model, 0x70, 3, 0xab), 0xca);
        assert_eq!(get_slave_bank_reg(&model, 0x70, 0, 0x55), 0xff);

        // Maintain re-applies the bits without the HPD pulse.
        assert_eq!(crate::splitter::windows_receiver_hdcp_off_maintain(&dev), 0);
        assert_eq!(get_slave_reg(&model, 0x58, 0x0a) & 0x04, 0x04);
    }

    #[test]
    fn windows_receiver_hdcp_off_maintain_requires_transition() {
        let (dev, _mock, _model) = make_rig();
        assert_eq!(
            crate::splitter::windows_receiver_hdcp_off_maintain(&dev),
            -libc::EAGAIN
        );
    }

    #[test]
    fn windows_receiver_hdcp_off_rejects_nonzero_bank() {
        let (dev, _mock, model) = make_rig();
        set_slave_reg(&model, 0x70, 0x0f, 0x03); // bank select != 0
        assert_eq!(
            crate::splitter::windows_receiver_hdcp_off(&dev),
            -libc::EAGAIN
        );
    }

    #[test]
    fn windows_edid_publish_bridge_profile() {
        let (dev, _mock, model) = make_rig();
        set_slave_reg(&model, 0x6a, 0x03, 0x01); // port 1 present
        set_slave_bank_reg(&model, 0x70, 0, 0x13, 0x01);

        assert_eq!(crate::splitter::windows_bridge_edid(&dev), 0);
        assert!(dev.splitter_edid_published.load(Ordering::SeqCst));

        // The published image is the dynamic bridge EDID.
        let mut expected = [0u8; 256];
        crate::splitter::build_bridge_edid(&mut expected);
        for (i, b) in expected[..127].iter().enumerate() {
            assert_eq!(get_slave_reg(&model, 0xd8, i as u8), *b, "byte {}", i);
        }
        for (i, b) in expected[128..255].iter().enumerate() {
            assert_eq!(
                get_slave_reg(&model, 0xd8, (128 + i) as u8),
                *b,
                "byte {}",
                128 + i
            );
        }
        assert_eq!(get_slave_bank_reg(&model, 0x70, 0, 0xc9), expected[0x7f]);
        assert_eq!(get_slave_bank_reg(&model, 0x70, 0, 0xca), expected[0xff]);
        // The HDMI VSDB physical address was cached into c7/c8.
        let mut cta = [0u8; 128];
        cta.copy_from_slice(&expected[128..256]);
        let (mut hi, mut lo) = (0u8, 0u8);
        assert_eq!(
            crate::splitter::cta_physical_address(&cta, &mut hi, &mut lo),
            0
        );
        assert_eq!(get_slave_bank_reg(&model, 0x70, 0, 0xc7), hi);
        assert_eq!(get_slave_bank_reg(&model, 0x70, 0, 0xc8), lo);
        // Publication state verified: main0f bit0 clear, main10 bit6 set,
        // c5 bit0 clear, reg34 bit0 set.
        assert_eq!(get_slave_reg(&model, 0x58, 0x0f) & 0x01, 0);
        assert_eq!(get_slave_reg(&model, 0x58, 0x10) & 0x40, 0x40);
        assert_eq!(get_slave_bank_reg(&model, 0x70, 0, 0xc5) & 0x01, 0);
        assert_eq!(get_slave_bank_reg(&model, 0x70, 0, 0x34) & 0x01, 0x01);
        // HPD ended high.
        assert_eq!(get_slave_bank_reg(&model, 0x70, 3, 0xab), 0xca);
        assert_eq!(get_slave_bank_reg(&model, 0x70, 0, 0x55), 0xff);
    }

    #[test]
    fn windows_edid_publish_copy_mode_port1() {
        let (dev, _mock, model) = make_rig();
        set_slave_reg(&model, 0x6a, 0x03, 0x01); // port 1 present only
        set_slave_bank_reg(&model, 0x70, 0, 0x13, 0x01);

        assert_eq!(crate::splitter::windows_edid_copy(&dev), 0);
        assert!(dev.splitter_edid_published.load(Ordering::SeqCst));

        // The static WINDOWS_EDID image was published; checksum bytes go
        // to 0xc9/0xca instead of the EDID RAM.
        for (i, b) in crate::splitter::WINDOWS_EDID[..127].iter().enumerate() {
            assert_eq!(get_slave_reg(&model, 0xd8, i as u8), *b, "byte {}", i);
        }
        for (i, b) in crate::splitter::WINDOWS_EDID[128..255].iter().enumerate() {
            assert_eq!(
                get_slave_reg(&model, 0xd8, (128 + i) as u8),
                *b,
                "byte {}",
                128 + i
            );
        }
        assert_eq!(
            get_slave_bank_reg(&model, 0x70, 0, 0xc9),
            crate::splitter::WINDOWS_EDID[0x7f]
        );
        assert_eq!(
            get_slave_bank_reg(&model, 0x70, 0, 0xca),
            crate::splitter::WINDOWS_EDID[0xff]
        );
        // No VSDB parse on this path: c7/c8 stay zero.
        assert_eq!(get_slave_bank_reg(&model, 0x70, 0, 0xc7), 0);
        assert_eq!(get_slave_bank_reg(&model, 0x70, 0, 0xc8), 0);
    }

    #[test]
    fn windows_edid_publish_copy_mode_port2_live() {
        let (dev, _mock, model) = make_rig();
        // Port 2 sink with a two-block EDID (base + CTA with HDMI VSDB).
        let base = make_edid_base(1);
        let cta = make_cta_block((0x30, 0x00), &[(0x23, &[0x01, 0x02, 0x03])]);
        {
            let mut m = model.lock().unwrap();
            m.downstream_edid[2][..128].copy_from_slice(&base);
            m.downstream_edid[2][128..256].copy_from_slice(&cta);
        }
        set_slave_reg(&model, 0x6c, 0x03, 0x01);
        set_slave_bank_reg(&model, 0x70, 0, 0x13, 0x01);

        assert_eq!(crate::splitter::windows_edid_copy(&dev), 0);
        assert!(dev.splitter_edid_published.load(Ordering::SeqCst));

        // Expected image: base block with extension count forced to 1,
        // the filtered CTA block, both re-checksummed.
        let mut expected = [0u8; 256];
        expected[..128].copy_from_slice(&base);
        expected[128..256].copy_from_slice(&cta);
        let mut filtered = [0u8; 128];
        filtered.copy_from_slice(&cta);
        crate::splitter::windows_filter_cta(&mut filtered);
        expected[128..256].copy_from_slice(&filtered);
        expected[0x7e] = 1;
        expected[0x7f] = 0;
        expected[0xff] = 0;
        for i in 0..127usize {
            expected[0x7f] = expected[0x7f].wrapping_sub(expected[i]);
            expected[0xff] = expected[0xff].wrapping_sub(expected[128 + i]);
        }

        for (i, b) in expected[..127].iter().enumerate() {
            assert_eq!(get_slave_reg(&model, 0xd8, i as u8), *b, "byte {}", i);
        }
        for (i, b) in expected[128..255].iter().enumerate() {
            assert_eq!(
                get_slave_reg(&model, 0xd8, (128 + i) as u8),
                *b,
                "byte {}",
                128 + i
            );
        }
        assert_eq!(get_slave_bank_reg(&model, 0x70, 0, 0xc9), expected[0x7f]);
        assert_eq!(get_slave_bank_reg(&model, 0x70, 0, 0xca), expected[0xff]);
        // VSDB physical address from the live CTA cached into c7/c8.
        assert_eq!(get_slave_bank_reg(&model, 0x70, 0, 0xc7), 0x30);
        assert_eq!(get_slave_bank_reg(&model, 0x70, 0, 0xc8), 0x00);
    }

    #[test]
    fn windows_edid_publish_requires_present_port() {
        let (dev, _mock, _model) = make_rig();
        assert_eq!(crate::splitter::windows_edid_copy(&dev), -libc::ENOLINK);
        assert!(!dev.splitter_edid_published.load(Ordering::SeqCst));
    }
    /* splitter source_power_event (gc570d-splitter.c:2464-2954)     */

    #[test]
    fn source_power_event_idle_returns_enodata() {
        let (dev, _mock, _model) = make_rig();
        // All-zero IRQ snapshot with no live status 0x13 bit 0.
        assert_eq!(
            crate::splitter::source_power_event(&dev, false),
            -libc::ENODATA
        );
        assert_eq!(
            crate::splitter::source_power_event(&dev, true),
            -libc::ENODATA
        );
    }

    #[test]
    fn source_power_event_synthesizes_initial_power() {
        let (dev, _mock, model) = make_rig();
        model.lock().unwrap().w1c70_irq = true;
        // No latched IRQs, but live status 0x13 bit 0 set and no cached
        // pclk: the dispatcher synthesizes the initial power flag.
        set_slave_bank_reg(&model, 0x70, 0, 0x13, 0x01);
        assert_eq!(crate::splitter::source_power_event(&dev, false), 0);
        // The synthesized power event ran the HDMI power path.
        assert_eq!(get_slave_reg(&model, 0x58, 0x10) & 0x40, 0x40);
        assert_eq!(get_slave_bank_reg(&model, 0x70, 3, 0x3a) & 0x06, 0x02);
        assert_eq!(get_slave_reg(&model, 0x70, 0x0f) & 0x03, 0);
    }

    #[test]
    fn source_power_event_power_clears_stable_state() {
        let (dev, _mock, model) = make_rig();
        model.lock().unwrap().w1c70_irq = true;
        set_slave_bank_reg(&model, 0x70, 0, 0x05, 0x01); // IRQ05 power
        set_slave_bank_reg(&model, 0x70, 0, 0x13, 0x01); // live status
                                                         // Pre-existing per-port state that the power event must clear.
        dev.splitter_video_stable_pending
            .store(true, Ordering::SeqCst);
        dev.splitter_channel_active_mask
            .store(0x06, Ordering::SeqCst);
        dev.splitter_video_stable_mask.store(0x06, Ordering::SeqCst);
        dev.splitter_worker_completed_mask
            .store(0x06, Ordering::SeqCst);
        dev.splitter_worker_state4_mask
            .store(0x06, Ordering::SeqCst);
        dev.splitter_pclk[1].store(12345, Ordering::SeqCst);
        dev.splitter_vclk[1].store(23456, Ordering::SeqCst);
        dev.video0_receiver_output_valid
            .store(true, Ordering::SeqCst);
        dev.audio0_prepared.store(true, Ordering::SeqCst);
        dev.audio0_running.store(true, Ordering::SeqCst);
        dev.splitter_eq_state.store(3, Ordering::SeqCst);
        dev.splitter_eq_retry.store(2, Ordering::SeqCst);
        dev.splitter_main_timer_serviced
            .store(true, Ordering::SeqCst);

        assert_eq!(crate::splitter::source_power_event(&dev, false), 0);

        assert!(!dev.splitter_main_timer_serviced.load(Ordering::SeqCst));
        assert!(!dev.splitter_video_stable_pending.load(Ordering::SeqCst));
        assert_eq!(dev.splitter_channel_active_mask.load(Ordering::SeqCst), 0);
        assert_eq!(dev.splitter_video_stable_mask.load(Ordering::SeqCst), 0);
        assert_eq!(dev.splitter_worker_completed_mask.load(Ordering::SeqCst), 0);
        assert_eq!(dev.splitter_worker_state4_mask.load(Ordering::SeqCst), 0);
        assert_eq!(dev.splitter_pclk[1].load(Ordering::SeqCst), 0);
        assert_eq!(dev.splitter_vclk[1].load(Ordering::SeqCst), 0);
        assert!(!dev.video0_receiver_output_valid.load(Ordering::SeqCst));
        assert!(dev.audio0_recovering.load(Ordering::SeqCst));
        assert_eq!(dev.splitter_eq_state.load(Ordering::SeqCst), 0);
        assert_eq!(dev.splitter_eq_retry.load(Ordering::SeqCst), 0);
        // Source-power toggle completed: 0x58 0x0c bit 2 pulsed back
        // low, 0x58 0x10 bit 6 left set, HDCP-path registers cleared.
        assert_eq!(get_slave_reg(&model, 0x58, 0x0c) & 0x04, 0);
        assert_eq!(get_slave_reg(&model, 0x58, 0x10) & 0x40, 0x40);
        assert_eq!(get_slave_bank_reg(&model, 0x70, 3, 0x3a) & 0x06, 0x02);
        assert_eq!(get_slave_bank_reg(&model, 0x70, 0, 0x29) & 0x01, 0);
        assert_eq!(get_slave_bank_reg(&model, 0x70, 0, 0x26) & 0x0c, 0);
        assert_eq!(get_slave_reg(&model, 0x58, 0x69) & 0x2f, 0);
    }

    #[test]
    fn source_power_event_clock_stable() {
        let (dev, _mock, model) = make_rig();
        model.lock().unwrap().w1c70_irq = true;
        set_slave_bank_reg(&model, 0x70, 0, 0x05, 0x04); // IRQ05 clock-stable
        set_slave_bank_reg(&model, 0x70, 0, 0x13, 0x09); // live + stable
        assert_eq!(crate::splitter::source_power_event(&dev, false), 0);
        // Stable-clock recovery programmed the bank-3 EQ coefficients
        // and the main-timer registers.
        assert_eq!(get_slave_bank_reg(&model, 0x70, 3, 0x27), 0x87);
        assert_eq!(get_slave_bank_reg(&model, 0x70, 3, 0x28), 0x87);
        assert_eq!(get_slave_bank_reg(&model, 0x70, 3, 0x29), 0x87);
        assert_eq!(get_slave_reg(&model, 0x58, 0x1d), 0x85);
        assert_eq!(get_slave_reg(&model, 0x58, 0x07), 0x2f);
        assert_eq!(get_slave_reg(&model, 0x58, 0x1a) & 0x02, 0x02);
        assert_eq!(get_slave_reg(&model, 0x58, 0x19) & 0x20, 0x20);
        assert_eq!(get_slave_bank_reg(&model, 0x70, 0, 0x54) & 0x01, 0x01);
        assert_eq!(get_slave_reg(&model, 0x70, 0x0f) & 0x03, 0);
    }

    #[test]
    fn source_power_event_clock_unstable() {
        let (dev, _mock, model) = make_rig();
        model.lock().unwrap().w1c70_irq = true;
        set_slave_bank_reg(&model, 0x70, 0, 0x05, 0x04); // IRQ05 clock-stable
        set_slave_bank_reg(&model, 0x70, 0, 0x13, 0x01); // live, NOT stable
        assert_eq!(crate::splitter::source_power_event(&dev, false), 0);
        // Unstable path: all four aux ports got the 0x88 reset and the
        // 0x23 pulses completed back to zero.
        for slave in [0x68u8, 0x6a, 0x6c, 0x6e] {
            assert_eq!(get_slave_reg(&model, slave, 0x88) & 0x03, 0x03);
        }
        assert_eq!(get_slave_bank_reg(&model, 0x70, 0, 0x23) & 0x12, 0);
        assert_eq!(get_slave_bank_reg(&model, 0x70, 0, 0x54) & 0x01, 0);
    }

    #[test]
    fn source_power_event_symbol_lock_runs_equalizer() {
        let (dev, _mock, model) = make_rig();
        model.lock().unwrap().w1c70_irq = true;
        // IRQ06 symbol event + IRQ10 video-mode bit; live status 0x13
        // carries bit 0, bit 4 (EQ request) and bit 7 (symbol locked).
        set_slave_bank_reg(&model, 0x70, 0, 0x06, 0x01);
        set_slave_bank_reg(&model, 0x70, 0, 0x10, 0x04);
        set_slave_bank_reg(&model, 0x70, 0, 0x13, 0x91);
        // Snapshot read of reg 0x07 returns 0; the equalizer's IRQ07
        // poll then sees the completion bits.
        script_reads(&model, 0x07, &[0x00, 0xc0]);
        // Bank-3 lane sample: lanes 0/1 OK, lane 2 not.
        set_slave_bank_reg(&model, 0x70, 3, 0xd5, 0x90);
        set_slave_bank_reg(&model, 0x70, 3, 0xd6, 0x85);
        set_slave_bank_reg(&model, 0x70, 3, 0xd7, 0x9f);
        set_slave_bank_reg(&model, 0x70, 3, 0xd0, 0x0f);

        assert_eq!(crate::splitter::source_power_event(&dev, false), 0);
        // Symbol lock moved the idle equalizer to state 2 and the
        // dispatcher then ran it to completion (state 4).
        assert_eq!(dev.splitter_eq_state.load(Ordering::SeqCst), 4);
        assert_eq!(dev.splitter_eq_retry.load(Ordering::SeqCst), 0);
        assert_eq!(get_slave_bank_reg(&model, 0x70, 3, 0x27), 0x90);
        assert_eq!(get_slave_bank_reg(&model, 0x70, 3, 0x28), 0x85);
        assert_eq!(get_slave_bank_reg(&model, 0x70, 3, 0x29), 0x90);
        // Symbol-locked branch output flags.
        assert_eq!(get_slave_bank_reg(&model, 0x70, 0, 0x53) & 0xe0, 0xe0);
        assert_eq!(get_slave_bank_reg(&model, 0x70, 0, 0x55) & 0x07, 0x07);
        assert_eq!(get_slave_bank_reg(&model, 0x70, 0, 0x5f) & 0x01, 0x01);
    }

    #[test]
    fn source_power_event_scdt_publishes_channel_clocks() {
        let (dev, _mock, model) = make_rig();
        model.lock().unwrap().w1c70_irq = true;
        dev.splitter_rclk.store(22000, Ordering::SeqCst);
        set_slave_bank_reg(&model, 0x70, 0, 0x05, 0x01); // IRQ05 power
        set_slave_bank_reg(&model, 0x70, 0, 0x10, 0x02); // IRQ10 SCDT
        set_slave_bank_reg(&model, 0x70, 0, 0x13, 0x01); // live status
        set_slave_bank_reg(&model, 0x70, 0, 0x19, 0x80); // detail19 bit 7
                                                         // Port 1 sink present with a fixed counter sample; port 2 absent.
        set_slave_reg(&model, 0x6a, 0x03, 0x01);
        set_slave_reg(&model, 0x6a, 0x06, 0x80);
        set_slave_reg(&model, 0x6a, 0x07, 0x01);
        set_slave_bank_reg(&model, 0x70, 0, 0x98, 0x00);

        assert_eq!(crate::splitter::source_power_event(&dev, false), 0);
        // The SCDT branch measured port 1 and published its clocks.
        assert_eq!(
            dev.splitter_channel_active_mask.load(Ordering::SeqCst),
            0x02
        );
        assert_eq!(dev.splitter_pclk[1].load(Ordering::SeqCst), 251092);
        assert_eq!(dev.splitter_vclk[1].load(Ordering::SeqCst), 268668);
        assert_eq!(dev.splitter_pclk[2].load(Ordering::SeqCst), 0);
        // Final routing landed.
        assert_eq!(get_slave_reg(&model, 0x58, 0x67) & 0x0f, 0);
        assert_eq!(get_slave_reg(&model, 0x58, 0x68), 0x00);
        assert_eq!(get_slave_reg(&model, 0x70, 0x0f) & 0x03, 0);
    }

    #[test]
    fn source_power_event_scdt_without_sink_fails() {
        let (dev, _mock, model) = make_rig();
        model.lock().unwrap().w1c70_irq = true;
        dev.splitter_rclk.store(22000, Ordering::SeqCst);
        set_slave_bank_reg(&model, 0x70, 0, 0x10, 0x02); // IRQ10 SCDT
        set_slave_bank_reg(&model, 0x70, 0, 0x13, 0x11); // live + bit4
        set_slave_bank_reg(&model, 0x70, 0, 0x19, 0x80); // detail19 bit 7
                                                         // Validation needs a real IRQ: IRQ10 bit 1 with detail13 bit 4
                                                         // satisfies the first clause; no aux port is present.
        assert_eq!(
            crate::splitter::source_power_event(&dev, false),
            -libc::ENOLINK
        );
        assert_eq!(dev.splitter_channel_active_mask.load(Ordering::SeqCst), 0);
    }
    /* splitter channel connect / IRQ dispatch (batch 4a)            */

    #[test]
    fn main_timer_irq_idle_returns_enodata() {
        let (dev, _mock, _model) = make_rig();
        assert_eq!(crate::splitter::main_timer_irq(&dev), -libc::ENODATA);
    }

    #[test]
    fn main_timer_irq_timer0_tick() {
        let (dev, _mock, model) = make_rig();
        set_slave_reg(&model, 0x58, 0x05, 0x60);
        set_slave_reg(&model, 0x58, 0x07, 0x10); // timer-0 tick only
        assert_eq!(crate::splitter::main_timer_irq(&dev), 0);
        assert!(dev.splitter_main_timer_serviced.load(Ordering::SeqCst));
        // Page register restored after the page-1 IRQ acknowledgement.
        assert_eq!(get_slave_reg(&model, 0x58, 0x0f), 0x00);
    }

    #[test]
    fn main_timer_irq_timer1_sequence() {
        let (dev, _mock, model) = make_rig();
        set_slave_reg(&model, 0x58, 0x05, 0x60);
        set_slave_reg(&model, 0x58, 0x07, 0x30); // timer-0 + timer-1 ticks
        set_slave_bank_reg(&model, 0x70, 0, 0x14, 0x00); // detail14
        set_slave_bank_reg(&model, 0x70, 0, 0x13, 0x10); // detail13 bit 4
        set_slave_bank_reg(&model, 0x70, 3, 0xe5, 0x00);
        assert_eq!(crate::splitter::main_timer_irq(&dev), 0);
        assert!(dev.splitter_main_timer_serviced.load(Ordering::SeqCst));
        // Timer-1 main sequence.
        assert_eq!(get_slave_reg(&model, 0x58, 0x1d), 0x81);
        assert_eq!(get_slave_reg(&model, 0x58, 0x07), 0xff);
        assert_eq!(get_slave_reg(&model, 0x58, 0x1a) & 0x02, 0x02);
        assert_eq!(get_slave_reg(&model, 0x58, 0x19) & 0x20, 0x20);
        // Timer-1 receiver sequence (bank 3, then restored to bank 0).
        assert_eq!(get_slave_bank_reg(&model, 0x70, 3, 0xe5), 0x1c);
        assert_eq!(get_slave_reg(&model, 0x70, 0x0f) & 0x03, 0);
    }

    #[test]
    fn main_timer_irq_verify_failure() {
        let (dev, _mock, model) = make_rig();
        set_slave_reg(&model, 0x58, 0x05, 0x60);
        set_slave_reg(&model, 0x58, 0x07, 0x10);
        // Initial main06 read returns 0 (validation), the verify read
        // returns a stale nonzero latch.
        script_reads(&model, 0x06, &[0x00, 0x01]);
        assert_eq!(crate::splitter::main_timer_irq(&dev), -libc::EILSEQ);
        assert!(!dev.splitter_main_timer_serviced.load(Ordering::SeqCst));
    }

    #[test]
    fn channel_irq_on_mask_no_active_port() {
        let (dev, _mock, _model) = make_rig();
        assert_eq!(crate::splitter::channel_irq_on(&dev), -libc::ENODATA);
    }

    #[test]
    fn channel_irq_on_mask_rejects_unexpected_bits() {
        let (dev, _mock, model) = make_rig();
        set_slave_reg(&model, 0x58, 0x05, 0x02); // main05 port 1
        set_slave_reg(&model, 0x6a, 0x10, 0x87); // valid bits + bit 2
        assert_eq!(crate::splitter::channel_irq_on(&dev), -libc::ENODATA);
    }

    #[test]
    fn channel_irq_on_mask_happy_port1() {
        let (dev, _mock, model) = make_rig();
        set_slave_reg(&model, 0x58, 0x05, 0x02); // main05 port 1
        set_slave_reg(&model, 0x6a, 0x10, 0x83); // HPD|RxSense|Stable
        set_slave_reg(&model, 0x6a, 0x03, 0x03); // presence
        set_slave_bank_reg(&model, 0x70, 0, 0x13, 0x01); // hpd_high source
        dev.splitter_main_timer_serviced
            .store(true, Ordering::SeqCst);
        dev.splitter_worker_completed_mask
            .store(0x06, Ordering::SeqCst);

        assert_eq!(crate::splitter::channel_irq_on(&dev), 0);
        assert!(!dev.splitter_main_timer_serviced.load(Ordering::SeqCst));
        assert_eq!(
            dev.splitter_channel_active_mask.load(Ordering::SeqCst),
            0x02
        );
        assert!(dev.splitter_video_stable_pending.load(Ordering::SeqCst));
        assert_eq!(dev.splitter_video_stable_mask.load(Ordering::SeqCst), 0x02);
        assert_eq!(dev.splitter_worker_completed_mask.load(Ordering::SeqCst), 0);
        // Channel main enable + power-up table landed.
        assert_eq!(get_slave_reg(&model, 0x58, 0x08) & 0x02, 0x02);
        assert_eq!(get_slave_reg(&model, 0x6a, 0xc1) & 0xf0, 0x80);
        assert_eq!(get_slave_reg(&model, 0x6a, 0x86) & 0x08, 0x08);
        assert_eq!(get_slave_reg(&model, 0x6a, 0x84) & 0xe0, 0x80);
        assert_eq!(get_slave_reg(&model, 0x6a, 0x88) & 0x03, 0x01);
        assert_eq!(get_slave_reg(&model, 0x6a, 0x19) & 0x07, 0x07);
        // hpd_high reassert completed.
        assert_eq!(get_slave_bank_reg(&model, 0x70, 3, 0xab), 0xca);
        assert_eq!(get_slave_bank_reg(&model, 0x70, 0, 0x55), 0xff);
    }

    #[test]
    fn channel_video_stable_irq_no_active_port() {
        let (dev, _mock, _model) = make_rig();
        assert_eq!(
            crate::splitter::channel_video_stable_irq(&dev),
            -libc::ENODATA
        );
    }

    /// Shared setup for the Video-Stable IRQ tests: port 1 active with a
    /// bundled stable snapshot; the main05 verify read is scripted to
    /// report the acknowledged latch as cleared.
    fn setup_video_stable_port1(model: &Arc<Mutex<Model>>) {
        set_slave_reg(model, 0x58, 0x05, 0x02); // main05 port 1
        set_slave_bank_reg(model, 0x70, 0, 0x13, 0x10); // receiver stable
        set_slave_reg(model, 0x6a, 0x10, 0x80); // IRQ10 Video Stable On
        set_slave_reg(model, 0x6a, 0x03, 0x85); // aux03 stable bits
        set_slave_reg(model, 0x6c, 0x03, 0x00); // no port-2 monitor
        script_reads(model, 0x05, &[0x02, 0x00]);
    }

    #[test]
    fn channel_video_stable_irq_happy_port1() {
        let (dev, _mock, model) = make_rig();
        setup_video_stable_port1(&model);
        dev.splitter_main_timer_serviced
            .store(true, Ordering::SeqCst);

        assert_eq!(crate::splitter::channel_video_stable_irq(&dev), 0);
        assert!(dev.splitter_video_stable_pending.load(Ordering::SeqCst));
        assert_eq!(dev.splitter_video_stable_mask.load(Ordering::SeqCst), 0x02);
        assert!(!dev.splitter_main_timer_serviced.load(Ordering::SeqCst));
    }

    #[test]
    fn channel_video_stable_irq_repeated_returns_ealready() {
        let (dev, _mock, model) = make_rig();
        setup_video_stable_port1(&model);
        // Port 1 already armed by a previous pass: the repeated level
        // must not rearm the worker.
        dev.splitter_video_stable_mask.store(0x02, Ordering::SeqCst);
        assert_eq!(
            crate::splitter::channel_video_stable_irq(&dev),
            -libc::EALREADY
        );
        assert_eq!(dev.splitter_video_stable_mask.load(Ordering::SeqCst), 0x02);
    }

    #[test]
    fn channel_video_stable_irq_await_returns_eagain() {
        let (dev, _mock, model) = make_rig();
        setup_video_stable_port1(&model);
        // aux03 lacks the stable bits: the IRQ is acknowledged but the
        // worker is not armed yet.
        set_slave_reg(&model, 0x6a, 0x03, 0x05);
        assert_eq!(
            crate::splitter::channel_video_stable_irq(&dev),
            -libc::EAGAIN
        );
        assert!(!dev.splitter_video_stable_pending.load(Ordering::SeqCst));
        assert_eq!(dev.splitter_video_stable_mask.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn windows_channel2_connect_no_ports_returns_enolink() {
        let (dev, _mock, _model) = make_rig();
        // Neither port present: the disconnect path falls through to the
        // port-1 presence check.
        assert_eq!(
            crate::splitter::windows_channel2_connect(&dev, false),
            -libc::ENOLINK
        );
    }

    #[test]
    fn windows_channel2_connect_disconnect_preserves_edid() {
        let (dev, _mock, model) = make_rig();
        dev.splitter_rclk.store(22000, Ordering::SeqCst);
        dev.splitter_edid_published.store(true, Ordering::SeqCst);
        set_slave_reg(&model, 0x58, 0x05, 0x00); // no port-2 IRQ
        set_slave_reg(&model, 0x6a, 0x03, 0x01); // port 1 present
        set_slave_reg(&model, 0x6c, 0x03, 0x00); // port 2 disconnected
        set_slave_bank_reg(&model, 0x70, 0, 0x34, 0x01); // EDID published
        set_slave_bank_reg(&model, 0x70, 0, 0x13, 0x10); // detail13 bit 4
        set_slave_reg(&model, 0x6a, 0x88, 0x00);
        set_slave_reg(&model, 0x6a, 0xc1, 0x00);
        set_slave_reg(&model, 0x6a, 0x06, 0x80);
        set_slave_reg(&model, 0x6a, 0x07, 0x01);
        set_slave_bank_reg(&model, 0x70, 0, 0x98, 0x00);
        dev.splitter_channel_active_mask
            .store(0x04, Ordering::SeqCst);
        dev.splitter_pclk[2].store(111, Ordering::SeqCst);
        dev.splitter_vclk[2].store(222, Ordering::SeqCst);

        assert_eq!(crate::splitter::windows_channel2_connect(&dev, false), 0);
        // Port 2 powered down and deactivated; port 1 kept capture with
        // the preserved EDID (no HPD pulse, no republish).
        assert_eq!(
            dev.splitter_channel_active_mask.load(Ordering::SeqCst) & 0x04,
            0
        );
        assert_ne!(
            dev.splitter_channel_active_mask.load(Ordering::SeqCst) & 0x02,
            0
        );
        assert_eq!(dev.splitter_pclk[2].load(Ordering::SeqCst), 0);
        assert_eq!(dev.splitter_vclk[2].load(Ordering::SeqCst), 0);
        // The port-1 re-measurement ran and armed the stable worker.
        assert_eq!(dev.splitter_pclk[1].load(Ordering::SeqCst), 251092);
        assert_eq!(dev.splitter_vclk[1].load(Ordering::SeqCst), 268668);
        assert!(dev.splitter_video_stable_pending.load(Ordering::SeqCst));
        assert_ne!(
            dev.splitter_video_stable_mask.load(Ordering::SeqCst) & 0x02,
            0
        );
    }
    /* splitter stable worker: probe / AVI-CSC / link / SCDC / output */

    #[test]
    fn windows_avi_csc_rgb_hdmi14_single_path() {
        let (dev, _mock, model) = make_rig();
        set_slave_bank_reg(&model, 0x70, 2, 0x15, 0x00); // input_color 0 (RGB)
        set_slave_bank_reg(&model, 0x70, 2, 0x16, 0x00); // ITU601
        set_slave_bank_reg(&model, 0x70, 0, 0x14, 0x00); // HDMI 1.4
        let mut out: u8 = 0xff;
        assert_eq!(crate::splitter::windows_avi_csc(&dev, Some(&mut out)), 0);
        assert_eq!(out, 0);
        // Only path 0x70 programmed.
        assert_eq!(get_slave_reg(&model, 0x58, 0x70), 0x00);
        assert_eq!(get_slave_reg(&model, 0x58, 0x71), 0x80);
        assert_eq!(get_slave_reg(&model, 0x58, 0x72), 0x10);
        assert_eq!(get_slave_reg(&model, 0x58, 0x73), 0xb2); // RGB_MATRIX[0][0]
        assert_eq!(get_slave_reg(&model, 0x58, 0x84), 0x04); // RGB_MATRIX[0][17]
        assert_eq!(get_slave_reg(&model, 0x58, 0x89), 0x00); // second path untouched
        assert_eq!(get_slave_reg(&model, 0x58, 0x6b), 0x4a);
        assert_eq!(get_slave_reg(&model, 0x58, 0x6c), 0x00);
        assert_eq!(get_slave_reg(&model, 0x70, 0x0f) & 0x03, 0); // bank restored
    }

    #[test]
    fn windows_avi_csc_ycbcr420_dual_path() {
        let (dev, _mock, model) = make_rig();
        set_slave_bank_reg(&model, 0x70, 2, 0x15, 0x60); // input_color 3 (4:2:0)
        set_slave_bank_reg(&model, 0x70, 2, 0x16, 0x80); // ITU709
        set_slave_bank_reg(&model, 0x70, 0, 0x14, 0x00);
        let mut out: u8 = 0xff;
        assert_eq!(crate::splitter::windows_avi_csc(&dev, Some(&mut out)), 0);
        assert_eq!(out, 3);
        // Both paths programmed with the YCbCr matrix.
        assert_eq!(get_slave_reg(&model, 0x58, 0x93), 0x00); // YCBCR_MATRIX[1][0]
        assert_eq!(get_slave_reg(&model, 0x58, 0x94), 0x08);
        assert_eq!(get_slave_reg(&model, 0x58, 0x73), 0x00);
        assert_eq!(get_slave_reg(&model, 0x58, 0x74), 0x08);
        assert_eq!(get_slave_reg(&model, 0x58, 0x6b), 0x28);
        assert_eq!(get_slave_reg(&model, 0x58, 0x6c), 0x28);
    }

    #[test]
    fn windows_avi_csc_rgb_hdmi20_dual_path() {
        let (dev, _mock, model) = make_rig();
        set_slave_bank_reg(&model, 0x70, 2, 0x15, 0x00); // RGB
        set_slave_bank_reg(&model, 0x70, 2, 0x16, 0x80); // ITU709
        set_slave_bank_reg(&model, 0x70, 0, 0x14, 0x80); // HDMI 2.0
        let mut out: u8 = 0xff;
        assert_eq!(crate::splitter::windows_avi_csc(&dev, Some(&mut out)), 0);
        assert_eq!(out, 0);
        // HDMI-2.0 RGB programs both paths with RGB_MATRIX[1].
        assert_eq!(get_slave_reg(&model, 0x58, 0x89), 0x80); // second-path preamble
        assert_eq!(get_slave_reg(&model, 0x58, 0x8a), 0x10);
        assert_eq!(get_slave_reg(&model, 0x58, 0x93), 0xb8); // RGB_MATRIX[1][0]
        assert_eq!(get_slave_reg(&model, 0x58, 0x73), 0xb8);
        assert_eq!(get_slave_reg(&model, 0x58, 0x6b), 0x7a);
        assert_eq!(get_slave_reg(&model, 0x58, 0x6c), 0x10);
    }

    #[test]
    fn stable_worker_probe_no_live_port() {
        let (dev, _mock, _model) = make_rig();
        assert_eq!(crate::splitter::stable_worker_probe(&dev), -libc::ENODATA);
    }

    #[test]
    fn stable_worker_probe_estale_when_pending_mask_mismatch() {
        let (dev, _mock, model) = make_rig();
        set_slave_reg(&model, 0x6a, 0x03, 0x85); // port 1 live+stable
        dev.splitter_video_stable_pending
            .store(true, Ordering::SeqCst);
        dev.splitter_video_stable_mask.store(0x04, Ordering::SeqCst); // port 2 only
        assert_eq!(crate::splitter::stable_worker_probe(&dev), -libc::ESTALE);
    }

    #[test]
    fn stable_worker_probe_happy_port1() {
        let (dev, _mock, model) = make_rig();
        dev.splitter_rclk.store(22000, Ordering::SeqCst);
        set_slave_reg(&model, 0x6a, 0x03, 0x85); // port 1 live+stable
        set_slave_reg(&model, 0x6c, 0x03, 0x00);
        set_slave_bank_reg(&model, 0x70, 0, 0x13, 0x11); // detail13 bits 0+4
        set_slave_bank_reg(&model, 0x70, 0, 0x19, 0x80); // detail19 bit 7
        set_slave_bank_reg(&model, 0x70, 2, 0x15, 0x00); // bank2 color RGB
        set_slave_bank_reg(&model, 0x70, 2, 0x16, 0x00);
        set_slave_bank_reg(&model, 0x70, 2, 0x17, 0x00);
        set_slave_reg(&model, 0x6a, 0x06, 0x80); // clock counter sample
        set_slave_reg(&model, 0x6a, 0x07, 0x01);
        setup_splitter_1080p(&model); // receiver timing registers
        assert_eq!(crate::splitter::stable_worker_probe(&dev), 0);
        assert_eq!(get_slave_reg(&model, 0x70, 0x0f) & 0x03, 0); // bank restored
    }

    #[test]
    fn stable_worker_link_setup_port_not_stable() {
        let (dev, _mock, model) = make_rig();
        set_slave_reg(&model, 0x6a, 0x03, 0x01); // present but not stable
        assert_eq!(
            crate::splitter::stable_worker_link_setup_port(&dev, 1),
            -libc::ENODATA
        );
    }

    #[test]
    fn stable_worker_link_setup_port_happy_port1() {
        let (dev, _mock, model) = make_rig();
        dev.splitter_rclk.store(22000, Ordering::SeqCst);
        set_slave_reg(&model, 0x6a, 0x03, 0x85); // port 1 stable
        set_slave_reg(&model, 0x6c, 0x03, 0x00);
        set_slave_bank_reg(&model, 0x70, 0, 0x13, 0x13); // detail13 bits 0/1/4
        set_slave_bank_reg(&model, 0x70, 0, 0x98, 0x00); // depth code 0
        set_slave_bank_reg(&model, 0x70, 0, 0x14, 0x00); // HDMI 1.4
        set_slave_bank_reg(&model, 0x70, 2, 0x15, 0x00); // RGB
        set_slave_bank_reg(&model, 0x70, 2, 0x16, 0x00);
        set_slave_reg(&model, 0x58, 0x0d, 0x00); // main0d == 0 -> pulse runs
        set_slave_reg(&model, 0x6a, 0x06, 0x80);
        set_slave_reg(&model, 0x6a, 0x07, 0x01);
        setup_splitter_1080p(&model);
        dev.video0_receiver_output_valid
            .store(true, Ordering::SeqCst);

        assert_eq!(crate::splitter::stable_worker_link_setup_port(&dev, 1), 0);
        // Port-1 invalidation happened.
        assert!(!dev.video0_receiver_output_valid.load(Ordering::SeqCst));
        // Format-prerequisite pulse completed back to zero.
        assert_eq!(get_slave_reg(&model, 0x58, 0x0b) & 0xfc, 0x00);
        assert_eq!(get_slave_reg(&model, 0x58, 0x4e) & 0x0f, 0x00);
        // AVI/CSC propagation (RGB HDMI1.4 single path).
        assert_eq!(get_slave_reg(&model, 0x58, 0x6b), 0x4a);
        // Original/bypass format: HDMI-mode bit follows detail13 bit 1.
        assert_eq!(get_slave_reg(&model, 0x6a, 0xc0) & 0x01, 0x01);
        assert_eq!(get_slave_reg(&model, 0x6a, 0xc1) & 0xf4, 0x00);
        // Link band for vclk 268668 (150001..310000 band).
        assert_eq!(get_slave_reg(&model, 0x6a, 0x84) & 0x07, 0x04);
        assert_eq!(get_slave_reg(&model, 0x6a, 0x88) & 0x04, 0x04);
        assert_eq!(get_slave_reg(&model, 0x6a, 0x87) & 0x1f, 0x09);
        assert_eq!(get_slave_reg(&model, 0x6a, 0x89) & 0xbf, 0x21);
        assert_eq!(get_slave_reg(&model, 0x6a, 0x8b) & 0x0f, 0x09);
        assert_eq!(get_slave_reg(&model, 0x70, 0x0f) & 0x03, 0);
    }

    #[test]
    fn stable_worker_output_setup_port_not_present() {
        let (dev, _mock, model) = make_rig();
        set_slave_reg(&model, 0x6a, 0x03, 0x01); // present, not stable
        assert_eq!(
            crate::splitter::stable_worker_output_setup_port(&dev, 1),
            -libc::ENODATA
        );
    }

    /// Shared setup for the output-setup tests: port 1 locked
    /// (aux03 0x8f), HDMI format valid, clock counter sample programmed.
    fn setup_output_port1(model: &Arc<Mutex<Model>>, reg06: u8, reg07: u8) {
        set_slave_reg(model, 0x6a, 0x03, 0x8f); // present+stable+low nibble lock
        set_slave_reg(model, 0x6c, 0x03, 0x00);
        set_slave_bank_reg(model, 0x70, 0, 0x13, 0x13);
        set_slave_bank_reg(model, 0x70, 0, 0x98, 0x00);
        set_slave_bank_reg(model, 0x70, 2, 0x15, 0x00);
        set_slave_reg(model, 0x6a, 0x06, reg06);
        set_slave_reg(model, 0x6a, 0x07, reg07);
    }

    #[test]
    fn stable_worker_output_setup_port_hdmi14_happy() {
        let (dev, _mock, model) = make_rig();
        dev.splitter_rclk.store(22000, Ordering::SeqCst);
        setup_output_port1(&model, 0x80, 0x01); // vclk 268668 < 310001
        assert_eq!(crate::splitter::stable_worker_output_setup_port(&dev, 1), 0);
        // Output prefix + transmitter enable landed.
        assert_eq!(get_slave_reg(&model, 0x6a, 0x18) & 0x0c, 0x0c);
        assert_eq!(get_slave_reg(&model, 0x6a, 0x85), 0x19);
        assert_eq!(get_slave_reg(&model, 0x6a, 0x1a) & 0x0b, 0x0b);
        assert_eq!(get_slave_reg(&model, 0x6a, 0xc1) & 0x08, 0x08);
        assert_eq!(get_slave_reg(&model, 0x6a, 0xc2) & 0x80, 0x80);
        assert_eq!(get_slave_reg(&model, 0x6a, 0xc3) & 0x30, 0x30);
        // HDMI1.4: scrambling cleared below 340 MHz after the (deliberately
        // false) second-SCDC flag; no SCDC errors counted.
        assert_eq!(get_slave_reg(&model, 0x6a, 0xc0) & 0x02, 0x00);
        assert_eq!(dev.splitter_scdc_errors.load(Ordering::SeqCst), 0);
        // Worker IRQs acknowledged; no state-4 arm without RXHDCP_OFF.
        assert_eq!(get_slave_reg(&model, 0x6a, 0x12), 0xff);
        assert_eq!(dev.splitter_worker_state4_mask.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn stable_worker_output_setup_port_hdmi2_happy() {
        let (dev, _mock, model) = make_rig();
        dev.splitter_rclk.store(22000, Ordering::SeqCst);
        // Counter sample 128 -> divider 3 -> vclk ~6.4 MHz >= 310001.
        setup_output_port1(&model, 0x40, 0x00);
        dev.splitter_receiver_hdcp_off.store(true, Ordering::SeqCst);
        assert_eq!(crate::splitter::stable_worker_output_setup_port(&dev, 1), 0);
        // HDMI2 SCDC path programmed scrambling on and negotiated 0x03.
        assert_eq!(get_slave_reg(&model, 0x6a, 0xc0) & 0x46, 0x46);
        assert_eq!(get_slave_reg(&model, 0x6a, 0x83) & 0x08, 0x08);
        assert_eq!(dev.splitter_scdc_errors.load(Ordering::SeqCst), 0);
        // RXHDCP_OFF output arms the per-port state-4 mask.
        assert_eq!(
            dev.splitter_worker_state4_mask.load(Ordering::SeqCst) & 0x02,
            0x02
        );
        assert_eq!(get_slave_reg(&model, 0x6a, 0x12), 0xff);
    }
    /* splitter state pump / state-4 / ordered workers / EQ start     */

    #[test]
    fn state4_followup_empty_mask() {
        let (dev, _mock, _model) = make_rig();
        assert_eq!(
            crate::splitter::stable_worker_state4_followup(&dev, 0),
            -libc::ENODATA
        );
        // Bits outside ports 1/2 are masked out.
        assert_eq!(
            crate::splitter::stable_worker_state4_followup(&dev, 0x01),
            -libc::ENODATA
        );
    }

    #[test]
    fn state4_followup_happy_port1() {
        let (dev, _mock, model) = make_rig();
        set_slave_reg(&model, 0x6a, 0x91, 0x10);
        set_slave_reg(&model, 0x6a, 0xc1, 0x01);
        dev.splitter_worker_state4_mask
            .store(0x02, Ordering::SeqCst);
        dev.video0_receiver_output_valid
            .store(true, Ordering::SeqCst);
        dev.audio0_prepared.store(true, Ordering::SeqCst);
        dev.audio0_running.store(true, Ordering::SeqCst);

        assert_eq!(
            crate::splitter::stable_worker_state4_followup(&dev, 0x02),
            0
        );
        // Content path released: aux91[4] then auxc1[0] cleared.
        assert_eq!(get_slave_reg(&model, 0x6a, 0x91) & 0x10, 0);
        assert_eq!(get_slave_reg(&model, 0x6a, 0xc1) & 0x01, 0);
        assert_eq!(dev.splitter_worker_state4_mask.load(Ordering::SeqCst), 0);
        assert!(!dev.video0_receiver_output_valid.load(Ordering::SeqCst));
        assert!(dev.audio0_recovering.load(Ordering::SeqCst));
    }

    #[test]
    fn state4_followup_verify_failure() {
        let (dev, _mock, model) = make_rig();
        dev.splitter_worker_state4_mask
            .store(0x02, Ordering::SeqCst);
        // The update8 read sees the bit set, the verify read still
        // reports it set (stale latch).
        script_reads(&model, 0x91, &[0x10, 0x10]);
        assert_eq!(
            crate::splitter::stable_worker_state4_followup(&dev, 0x02),
            -libc::EILSEQ
        );
        // Nothing completed: the state-4 mask is retained.
        assert_eq!(dev.splitter_worker_state4_mask.load(Ordering::SeqCst), 0x02);
    }

    #[test]
    fn windows_order_nothing_pending() {
        let (dev, _mock, _model) = make_rig();
        assert_eq!(
            crate::splitter::stable_workers_windows_order(&dev),
            -libc::ENODATA
        );
        // Pending but no stable mask and no port-1 presence to auto-include.
        dev.splitter_video_stable_pending
            .store(true, Ordering::SeqCst);
        assert_eq!(
            crate::splitter::stable_workers_windows_order(&dev),
            -libc::ENODATA
        );
        assert!(!dev.splitter_video_stable_pending.load(Ordering::SeqCst));
    }

    #[test]
    fn windows_order_happy_port1() {
        let (dev, _mock, model) = make_rig();
        dev.splitter_rclk.store(22000, Ordering::SeqCst);
        // Port 1 present+stable+locked; auto-included into the stable mask.
        set_slave_reg(&model, 0x6a, 0x03, 0x8f);
        set_slave_reg(&model, 0x6c, 0x03, 0x00);
        set_slave_bank_reg(&model, 0x70, 0, 0x13, 0x13);
        set_slave_bank_reg(&model, 0x70, 0, 0x98, 0x00);
        set_slave_bank_reg(&model, 0x70, 0, 0x14, 0x00);
        set_slave_bank_reg(&model, 0x70, 2, 0x15, 0x00);
        set_slave_bank_reg(&model, 0x70, 2, 0x16, 0x00);
        set_slave_reg(&model, 0x58, 0x0d, 0x00);
        set_slave_reg(&model, 0x6a, 0x06, 0x80);
        set_slave_reg(&model, 0x6a, 0x07, 0x01);
        setup_splitter_1080p(&model);
        dev.splitter_video_stable_pending
            .store(true, Ordering::SeqCst);

        assert_eq!(crate::splitter::stable_workers_windows_order(&dev), 0);
        // The missing clocks were measured via SCDC channel setup.
        assert_eq!(dev.splitter_pclk[1].load(Ordering::SeqCst), 251092);
        assert_eq!(dev.splitter_vclk[1].load(Ordering::SeqCst), 268668);
        // Link prefix + output enable completed for port 1.
        assert_ne!(
            dev.splitter_worker_completed_mask.load(Ordering::SeqCst) & 0x02,
            0
        );
        assert_eq!(get_slave_reg(&model, 0x6a, 0xc1) & 0x08, 0x08);
        assert!(!dev.splitter_video_stable_pending.load(Ordering::SeqCst));
    }

    #[test]
    fn windows_state_pump_once_idle() {
        let (dev, _mock, model) = make_rig();
        set_slave_reg(&model, 0x58, 0x05, 0x00);
        assert_eq!(crate::splitter::windows_state_pump_once(&dev), 0);
        assert_eq!(dev.splitter_pump_events.load(Ordering::SeqCst), 0);
        assert_eq!(dev.splitter_pump_last_main05.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn windows_state_pump_once_receiver_event() {
        let (dev, _mock, model) = make_rig();
        model.lock().unwrap().w1c70_irq = true;
        set_slave_reg(&model, 0x58, 0x05, 0x10); // main05 receiver bit
        set_slave_bank_reg(&model, 0x70, 0, 0x05, 0x01); // IRQ05 power
        set_slave_bank_reg(&model, 0x70, 0, 0x13, 0x01); // live status
        assert_eq!(crate::splitter::windows_state_pump_once(&dev), 0);
        assert_eq!(dev.splitter_pump_events.load(Ordering::SeqCst), 1);
        assert_eq!(dev.splitter_pump_last_main05.load(Ordering::SeqCst), 0x10);
    }

    #[test]
    fn eq_start_validation_failure() {
        let (dev, _mock, _model) = make_rig();
        assert_eq!(crate::splitter::eq_start(&dev), -libc::ENODATA);
    }

    #[test]
    fn eq_start_happy() {
        let (dev, _mock, model) = make_rig();
        set_slave_reg(&model, 0x58, 0x05, 0x10); // main05 bit 4
        set_slave_bank_reg(&model, 0x70, 0, 0x05, 0x04); // detail05 bit 2
        set_slave_bank_reg(&model, 0x70, 0, 0x13, 0x1d);
        set_slave_bank_reg(&model, 0x70, 0, 0x14, 0xc0);
        set_slave_bank_reg(&model, 0x70, 0, 0x19, 0x30);

        assert_eq!(crate::splitter::eq_start(&dev), 0);
        // arm-eq-event landed on bank 0.
        assert_eq!(get_slave_bank_reg(&model, 0x70, 0, 0x05) & 0x20, 0x20);
        // Bank-3 EQ table programmed.
        assert_eq!(get_slave_bank_reg(&model, 0x70, 3, 0x27), 0x1f);
        assert_eq!(get_slave_bank_reg(&model, 0x70, 3, 0x30), 0x80);
        assert_eq!(get_slave_bank_reg(&model, 0x70, 3, 0x38), 0xf2);
        assert_eq!(get_slave_bank_reg(&model, 0x70, 3, 0x54) & 0xb8, 0xb8);
        assert_eq!(get_slave_bank_reg(&model, 0x70, 3, 0x55), 0x40);
        assert_eq!(get_slave_bank_reg(&model, 0x70, 3, 0x22) & 0x04, 0x04);
        // Bank restored to 0.
        assert_eq!(get_slave_reg(&model, 0x70, 0x0f) & 0x03, 0);
    }

    #[test]
    fn pump_start_stop_lifecycle() {
        let (dev, _mock, _model) = make_rig();
        // RXHDCP_OFF not established yet.
        assert_eq!(
            crate::splitter::windows_state_pump_start(&dev),
            -libc::EAGAIN
        );
        dev.splitter_receiver_hdcp_off.store(true, Ordering::SeqCst);
        assert_eq!(crate::splitter::windows_state_pump_start(&dev), 0);
        assert!(dev.splitter_pump_thread.load(Ordering::SeqCst));
        // Already running.
        assert_eq!(
            crate::splitter::windows_state_pump_start(&dev),
            -libc::EALREADY
        );
        // Let the pump run a few idle passes, then stop it.
        crate::runtime::msleep(60);
        crate::splitter::windows_state_pump_stop(&dev);
        assert!(!dev.splitter_pump_thread.load(Ordering::SeqCst));
        assert!(dev.splitter_pump_cycles.load(Ordering::SeqCst) >= 1);
        // Restart after stop works.
        assert_eq!(crate::splitter::windows_state_pump_start(&dev), 0);
        crate::splitter::windows_state_pump_stop(&dev);
        assert!(!dev.splitter_pump_thread.load(Ordering::SeqCst));
    }
}
