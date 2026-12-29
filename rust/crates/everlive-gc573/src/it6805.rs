// SPDX-License-Identifier: GPL-2.0-only
//! Userspace IT6805 HDMI 2.0 Receiver driver for GC573.
//!
//! Faithful port of `tools/opengc573-userd/src/gc573_user_it6805.c`
//! (exp/native-framegen): register bank switching, the receiver base
//! initialization sequence, CAOF clock-alignment calibration (port 0 + 1),
//! OCLK oscillator calibration, TTL/LVDS output configuration, HDMI 2.0 PHY
//! switching, signal/timing/AVI/DRM polling, video unmute with the AVMute
//! gate, and the HDMI audio state machine.
//!
//! The C file keeps its runtime state in file-scope globals (`g_current_bank`,
//! `g_reference_khz`, `g_audio`, ...). The port collects them in
//! [`It6805State`] behind a single mutex; every internal function takes
//! `&mut It6805State` explicitly (C's implicit global), and the public
//! entry points lock the state once and delegate to the `_locked` variants.
//! Public functions never call each other while holding the lock.

use std::sync::{Mutex, MutexGuard};

use everlive_core::compat::{bit, msleep, usleep_range};
use everlive_core::Bar0;

use crate::hw;
use crate::i2c::{self, GC573_I2C_BUS_PRIMARY};

pub const IT6805_I2C_ADDR: u16 = 0x48;
pub const IT6805_EDID_I2C_ADDR: u16 = 0x54;
const IT6805_REG_BANK_SELECT: u8 = 0x0f;

pub const IT6805_BANK_0: u8 = 0x00;
pub const IT6805_BANK_1: u8 = 0x01;
pub const IT6805_BANK_2: u8 = 0x02;
pub const IT6805_BANK_3: u8 = 0x03;
pub const IT6805_BANK_5: u8 = 0x05;
pub const IT6805_BANK_CAOF_PORT0: u8 = 0x03;
pub const IT6805_BANK_CAOF_PORT1_CONTROL: u8 = 0x04;
pub const IT6805_BANK_CAOF_PORT1: u8 = 0x07;

const IT6805_CAOF_DONE_MASK: u8 = 0x30; // GENMASK(5, 4)
const IT6805_CAOF_PULSE_AFTER_POLLS: u32 = 5;
const IT6805_CAOF_MAX_RESTARTS: u32 = 6;
const IT6805_CAOF_DELAY_MS: u32 = 10;

const IT6805_OCLK_READY: u8 = 0x19;
const IT6805_OCLK_MAX_POLLS: u32 = 50;
const IT6805_OCLK_MIN_KHZ: u32 = 28500;
const IT6805_OCLK_MAX_KHZ: u32 = 47500;
const IT6805_OCLK_DEFAULT_KHZ: u32 = 38000;

const IT6805_TMDS_SAMPLE_COUNT: u32 = 10;
const IT6805_TMDS_SAMPLE_DELAY_MS: u32 = 10;
const IT6805_TMDS_SAMPLE_BIAS: u32 = 10;
const IT6805_PCLK_SAMPLE_COUNT: u32 = 64;
const IT6805_PCLK_QUICK_SAMPLE_COUNT: u32 = 8;
const IT6805_PCLK_MAX_SAMPLES: usize = 96;
const IT6805_PCLK_SAMPLE_DELAY_MS: u32 = 3;
const IT6805_PCLK_SAMPLE_SCALE: u64 = 0x200;
const IT6805_LOCK_SETTLE_MS: u32 = 150;

const IT6805_AUDIO_REQUEST_DELAY_POLLS: u8 = 4;
const IT6805_AUDIO_MONITOR_DELAY_POLLS: u8 = 3;
const IT6805_AUDIO_RATE_MISMATCH_LIMIT: u8 = 16;
const IT6805_AUDIO_TMDS_SAMPLE_COUNT: u64 = 10;
const IT6805_AUDIO_TMDS_SAMPLE_DELAY_MS: u32 = 3;
const IT6805_AUDIO_N_TOLERANCE: u32 = 32;
const IT6805_COMMON_IRQ_AUDIO: u8 = 0x80; // BIT(7)

const IT6805_BRIDGE_AUDIO_DIVISOR: usize = 0x010a0;
const IT6805_BRIDGE_AUDIO_CLOCK_HZ: u32 = 100_000_000;
const IT6805_BRIDGE_AUDIO_RATE_STEP_HZ: u32 = 100;

const IT6805_DRM_PACKET_TYPE: u8 = 0x87;
const IT6805_DRM_INFOFRAME_SIZE: usize = 31;
const IT6805_DRM_EOTF_MASK: u8 = 0x07;
const IT6805_DRM_OFFSET: u8 = 0x24;

/// AVI InfoFrame colour space (IT6805 bank 2, byte 1 bits 6:5).
pub const GC573_USER_COLORSPACE_RGB: u8 = 0;
pub const GC573_USER_COLORSPACE_YCBCR422: u8 = 1;
pub const GC573_USER_COLORSPACE_YCBCR444: u8 = 2;
pub const GC573_USER_COLORSPACE_YCBCR420: u8 = 3;

/// Port of `struct gc573_user_video_signal`.
#[derive(Clone, Debug, Default)]
pub struct VideoSignal {
    pub width: u32,
    pub height: u32,
    pub pixel_clock_khz: u32,
    pub frame_rate_hz: u32,
    pub frame_rate_x100: u32,
    pub scdt_locked: bool,
    pub five_volt_present: bool,
    pub interlaced: bool,
    pub avi_valid: bool,
    pub is_dvi: bool,
    pub dual_pixel: bool,
    pub ddr: bool,
    pub vic: u8,
    pub colorspace: u8,
    pub colorimetry: u8,
    pub extended_colorimetry: u8,
    pub rgb_quantization: u8,
    pub ycc_quantization: u8,
    pub status15: u8,
    pub avi_raw: [u8; 6],
    pub hdr_present: bool,
    pub eotf: u8,
    pub max_cll: u16,
    pub max_fall: u16,
}

/// Port of `enum gc573_user_signal_probe`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SignalProbe {
    Timing = 0,
    Rate = 1,
    Full = 2,
}

/// Port of `struct gc573_user_audio_format`.
#[derive(Clone, Debug, Default)]
pub struct AudioFormat {
    pub rate_hz: u32,
    pub channels: u8,
    pub sample_bits: u8,
    pub channel_allocation: u8,
    pub transport: u8,
    pub valid: bool,
    pub non_pcm: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
enum AudioState {
    #[default]
    Off,
    Request,
    WaitReady,
    On,
}

/// Port of `struct it6805_audio_runtime`.
#[derive(Default)]
struct AudioRuntime {
    state: AudioState,
    n: u32,
    cts: u32,
    sample_rate_hz: u32,
    format_b0: u8,
    format_b1: u8,
    format_b2: u8,
    channel_count: u8,
    receiver_rate_code: u8,
    selected_rate_code: u8,
    request_delay_polls: u8,
    monitor_delay_polls: u8,
    rate_mismatch_count: u8,
    format_valid: bool,
    measurement_refresh_pending: bool,
    change_pending: bool,
    output_enabled: bool,
    ready_wait_reported: bool,
    non_pcm: bool,
}

/// All file-scope globals of the C translation unit, collected in one
/// struct. `current_bank` starts at 0xff like C's `g_current_bank`.
pub struct It6805State {
    reference_khz: u32,
    tmds_clock_khz: u32,
    current_bank: u8,
    audio: AudioRuntime,
    audio_path_enabled: bool,
    last_5v: bool,
    /// C's function-local `static u8 seen` in gc573_user_it6805_unmute().
    unmute_seen: u8,
}

impl It6805State {
    const fn new() -> Self {
        It6805State {
            reference_khz: 0,
            tmds_clock_khz: 0,
            current_bank: 0xff,
            audio: AudioRuntime {
                state: AudioState::Off,
                n: 0,
                cts: 0,
                sample_rate_hz: 0,
                format_b0: 0,
                format_b1: 0,
                format_b2: 0,
                channel_count: 0,
                receiver_rate_code: 0,
                selected_rate_code: 0,
                request_delay_polls: 0,
                monitor_delay_polls: 0,
                rate_mismatch_count: 0,
                format_valid: false,
                measurement_refresh_pending: false,
                change_pending: false,
                output_enabled: false,
                ready_wait_reported: false,
                non_pcm: false,
            },
            audio_path_enabled: false,
            last_5v: false,
            unmute_seen: 0,
        }
    }
}

static STATE: Mutex<It6805State> = Mutex::new(It6805State::new());

fn state() -> MutexGuard<'static, It6805State> {
    STATE.lock().unwrap_or_else(|e| e.into_inner())
}

/// Lock the global it6805 state (for cross-module users like
/// `edid::program_edid` that need the bank-cached `set_bank`).
pub(crate) fn lock_state() -> MutexGuard<'static, It6805State> {
    state()
}

// ---------------------------------------------------------------------------
// Low-level register access (bank-cached)
// ---------------------------------------------------------------------------

/// Port of `gc573_user_it6805_set_bank` (internal, state already held).
pub(crate) fn set_bank_locked(st: &mut It6805State, bar0: Bar0, bank: u8) -> Result<(), i32> {
    if st.current_bank == bank {
        return Ok(());
    }
    let b = bank & 0x07;
    i2c::i2c_write(
        bar0,
        GC573_I2C_BUS_PRIMARY,
        IT6805_I2C_ADDR,
        IT6805_REG_BANK_SELECT as u32,
        1,
        &[b],
    )?;
    st.current_bank = bank;
    Ok(())
}

/// Port of `gc573_user_it6805_set_bank` (public wrapper).
pub fn set_bank(bar0: Bar0, bank: u8) -> Result<(), i32> {
    set_bank_locked(&mut state(), bar0, bank)
}

fn read_reg(bar0: Bar0, reg: u8) -> Result<u8, i32> {
    let mut val = [0u8; 1];
    i2c::i2c_read(
        bar0,
        GC573_I2C_BUS_PRIMARY,
        IT6805_I2C_ADDR,
        reg as u32,
        1,
        &mut val,
    )?;
    Ok(val[0])
}

fn write_reg(bar0: Bar0, reg: u8, val: u8) -> Result<(), i32> {
    i2c::i2c_write(
        bar0,
        GC573_I2C_BUS_PRIMARY,
        IT6805_I2C_ADDR,
        reg as u32,
        1,
        &[val],
    )
}

fn update_bits(bar0: Bar0, reg: u8, mask: u8, val: u8) -> Result<(), i32> {
    let cur = read_reg(bar0, reg)?;
    let new_val = (cur & !mask) | (val & mask);
    if new_val == cur {
        return Ok(());
    }
    write_reg(bar0, reg, new_val)
}

#[derive(Clone, Copy)]
struct RegUpdate {
    reg: u8,
    mask: u8,
    value: u8,
}

fn apply_updates(st: &mut It6805State, bar0: Bar0, updates: &[RegUpdate]) -> Result<(), i32> {
    for up in updates {
        if up.reg == IT6805_REG_BANK_SELECT {
            set_bank_locked(st, bar0, up.value & 0x07)?;
        } else {
            update_bits(bar0, up.reg, up.mask, up.value)?;
        }
    }
    Ok(())
}

/// Receiver base initialization sequence from gc573-it6805-core.c
#[rustfmt::skip]
const IT6805_INITIAL_SEQUENCE: &[RegUpdate] = &[
    RegUpdate { reg: 0x0f, mask: 0xff, value: 0x00 },
    RegUpdate { reg: 0x22, mask: 0xff, value: 0x08 },
    RegUpdate { reg: 0x22, mask: 0xff, value: 0x17 },
    RegUpdate { reg: 0x23, mask: 0xff, value: 0x1f },
    RegUpdate { reg: 0x2b, mask: 0xff, value: 0x1f },
    RegUpdate { reg: 0x24, mask: 0xff, value: 0xf8 },
    RegUpdate { reg: 0x22, mask: 0xff, value: 0x10 },
    RegUpdate { reg: 0x23, mask: 0xff, value: 0xa0 },
    RegUpdate { reg: 0x2b, mask: 0xff, value: 0xa0 },
    RegUpdate { reg: 0x24, mask: 0xff, value: 0x00 },
    RegUpdate { reg: 0x34, mask: 0xff, value: 0x00 },
    RegUpdate { reg: 0x0f, mask: 0xff, value: 0x03 },
    RegUpdate { reg: 0xaa, mask: 0xff, value: 0xec },
    RegUpdate { reg: 0x0f, mask: 0xff, value: 0x00 },
    RegUpdate { reg: 0x0f, mask: 0xff, value: 0x03 },
    RegUpdate { reg: 0xac, mask: 0xff, value: 0x40 },
    RegUpdate { reg: 0x0f, mask: 0xff, value: 0x00 },
    RegUpdate { reg: 0x3a, mask: 0xff, value: 0x89 },
    RegUpdate { reg: 0x49, mask: 0xff, value: 0xe1 },
    RegUpdate { reg: 0x43, mask: 0xff, value: 0x01 },
    RegUpdate { reg: 0x0f, mask: 0xff, value: 0x04 },
    RegUpdate { reg: 0x43, mask: 0xff, value: 0x01 },
    RegUpdate { reg: 0x3a, mask: 0xff, value: 0x89 },
    RegUpdate { reg: 0x0f, mask: 0xff, value: 0x03 },
    RegUpdate { reg: 0xa8, mask: 0xff, value: 0x0b },
    RegUpdate { reg: 0x0f, mask: 0xff, value: 0x00 },
    RegUpdate { reg: 0x4f, mask: 0xff, value: 0x84 },
    RegUpdate { reg: 0x44, mask: 0xff, value: 0x19 },
    RegUpdate { reg: 0x46, mask: 0xff, value: 0x15 },
    RegUpdate { reg: 0x47, mask: 0xff, value: 0x88 },
    RegUpdate { reg: 0xd9, mask: 0xff, value: 0x00 },
    RegUpdate { reg: 0xf0, mask: 0xff, value: 0x78 },
    RegUpdate { reg: 0xf1, mask: 0xff, value: 0x10 },
    RegUpdate { reg: 0x0f, mask: 0xff, value: 0x03 },
    RegUpdate { reg: 0x3a, mask: 0xff, value: 0x02 },
    RegUpdate { reg: 0x0f, mask: 0xff, value: 0x00 },
    RegUpdate { reg: 0x28, mask: 0xff, value: 0x88 },
    RegUpdate { reg: 0x6e, mask: 0xff, value: 0x80 },
    RegUpdate { reg: 0x77, mask: 0xff, value: 0x87 },
    RegUpdate { reg: 0x7b, mask: 0xff, value: 0x00 },
    RegUpdate { reg: 0x86, mask: 0xff, value: 0x00 },
    RegUpdate { reg: 0x0f, mask: 0xff, value: 0x00 },
    RegUpdate { reg: 0x36, mask: 0xff, value: 0x06 },
    RegUpdate { reg: 0x8f, mask: 0xff, value: 0x41 },
    RegUpdate { reg: 0x0f, mask: 0xff, value: 0x01 },
    RegUpdate { reg: 0xc0, mask: 0xff, value: 0x42 },
    RegUpdate { reg: 0xc4, mask: 0x70, value: 0x00 },
    RegUpdate { reg: 0xc4, mask: 0x80, value: 0x00 },
    RegUpdate { reg: 0xc5, mask: 0xff, value: 0x00 },
    RegUpdate { reg: 0xc6, mask: 0xff, value: 0x00 },
    RegUpdate { reg: 0xc7, mask: 0xff, value: 0x00 },
    RegUpdate { reg: 0xc8, mask: 0xff, value: 0x00 },
    RegUpdate { reg: 0xc9, mask: 0xff, value: 0x99 },
    RegUpdate { reg: 0xca, mask: 0xff, value: 0x99 },
    RegUpdate { reg: 0x0f, mask: 0xff, value: 0x00 },
    RegUpdate { reg: 0x86, mask: 0x0c, value: 0x08 },
    RegUpdate { reg: 0x81, mask: 0x80, value: 0x80 },
    RegUpdate { reg: 0x0f, mask: 0x07, value: 0x01 },
    RegUpdate { reg: 0x10, mask: 0xff, value: 0x00 },
    RegUpdate { reg: 0x11, mask: 0xff, value: 0x00 },
    RegUpdate { reg: 0x12, mask: 0xff, value: 0x00 },
    RegUpdate { reg: 0x13, mask: 0xff, value: 0x00 },
    RegUpdate { reg: 0x28, mask: 0xff, value: 0x00 },
    RegUpdate { reg: 0x29, mask: 0xff, value: 0x00 },
    RegUpdate { reg: 0x2a, mask: 0xff, value: 0x00 },
    RegUpdate { reg: 0x2b, mask: 0xff, value: 0x00 },
    RegUpdate { reg: 0x2c, mask: 0xff, value: 0x00 },
    RegUpdate { reg: 0xc0, mask: 0xc0, value: 0x40 },
    RegUpdate { reg: 0x0f, mask: 0x07, value: 0x03 },
    RegUpdate { reg: 0xe3, mask: 0xff, value: 0x07 },
    RegUpdate { reg: 0x27, mask: 0xff, value: 0x9f },
    RegUpdate { reg: 0x28, mask: 0xff, value: 0x9f },
    RegUpdate { reg: 0x29, mask: 0xff, value: 0x9f },
    RegUpdate { reg: 0xa7, mask: 0x40, value: 0x40 },
    RegUpdate { reg: 0x0f, mask: 0x07, value: 0x07 },
    RegUpdate { reg: 0xe3, mask: 0xff, value: 0x07 },
    RegUpdate { reg: 0x27, mask: 0xff, value: 0x9f },
    RegUpdate { reg: 0x28, mask: 0xff, value: 0x9f },
    RegUpdate { reg: 0x29, mask: 0xff, value: 0x9f },
    RegUpdate { reg: 0xa7, mask: 0x40, value: 0x40 },
    RegUpdate { reg: 0x0f, mask: 0x07, value: 0x00 },
    RegUpdate { reg: 0xf8, mask: 0xff, value: 0xc3 },
    RegUpdate { reg: 0xf8, mask: 0xff, value: 0xa5 },
    RegUpdate { reg: 0x0f, mask: 0x07, value: 0x01 },
    RegUpdate { reg: 0x5f, mask: 0xff, value: 0x04 },
    RegUpdate { reg: 0x58, mask: 0xff, value: 0x12 },
    RegUpdate { reg: 0x58, mask: 0xff, value: 0x02 },
    RegUpdate { reg: 0x5f, mask: 0xff, value: 0x00 },
    RegUpdate { reg: 0x0f, mask: 0x07, value: 0x00 },
    RegUpdate { reg: 0xf8, mask: 0xff, value: 0xff },
    RegUpdate { reg: 0x0f, mask: 0x07, value: 0x05 },
    RegUpdate { reg: 0x20, mask: 0x03, value: 0x01 },
    RegUpdate { reg: 0x0f, mask: 0x07, value: 0x00 },
    RegUpdate { reg: 0x0f, mask: 0x07, value: 0x04 },
    RegUpdate { reg: 0x3c, mask: 0x20, value: 0x00 },
    RegUpdate { reg: 0x0f, mask: 0x07, value: 0x00 },
    RegUpdate { reg: 0x91, mask: 0x40, value: 0x40 },
    RegUpdate { reg: 0x0f, mask: 0x07, value: 0x03 },
    RegUpdate { reg: 0xf0, mask: 0xff, value: 0xc0 },
    RegUpdate { reg: 0x0f, mask: 0x07, value: 0x00 },
    RegUpdate { reg: 0x21, mask: 0x40, value: 0x40 },
    RegUpdate { reg: 0xce, mask: 0x30, value: 0x00 },
    RegUpdate { reg: 0x0f, mask: 0x07, value: 0x04 },
    RegUpdate { reg: 0xce, mask: 0x30, value: 0x00 },
    RegUpdate { reg: 0x42, mask: 0xe0, value: 0xc0 },
    RegUpdate { reg: 0x0f, mask: 0x07, value: 0x00 },
    RegUpdate { reg: 0x42, mask: 0xe0, value: 0xc0 },
    RegUpdate { reg: 0x7b, mask: 0x10, value: 0x10 },
    RegUpdate { reg: 0x3c, mask: 0x21, value: 0x00 },
    RegUpdate { reg: 0x3b, mask: 0xff, value: 0x23 },
    RegUpdate { reg: 0xf6, mask: 0xff, value: 0x08 },
    RegUpdate { reg: 0x0f, mask: 0x07, value: 0x04 },
    RegUpdate { reg: 0x3c, mask: 0x21, value: 0x00 },
    RegUpdate { reg: 0x3b, mask: 0xff, value: 0x23 },
    RegUpdate { reg: 0x0f, mask: 0x07, value: 0x00 },
    RegUpdate { reg: 0x59, mask: 0xff, value: 0x00 },
];

#[rustfmt::skip]
const IT6805_CAOF_ENABLE: &[RegUpdate] = &[
    RegUpdate { reg: 0x3a, mask: 0x80, value: 0x00 },
    RegUpdate { reg: 0xa0, mask: 0x80, value: 0x80 },
    RegUpdate { reg: 0xa1, mask: 0x80, value: 0x80 },
    RegUpdate { reg: 0xa2, mask: 0x80, value: 0x80 },
    RegUpdate { reg: 0xa4, mask: 0x08, value: 0x08 },
    RegUpdate { reg: 0x3b, mask: 0xc0, value: 0x00 },
    RegUpdate { reg: 0xa7, mask: 0x10, value: 0x10 },
    RegUpdate { reg: 0x48, mask: 0x80, value: 0x80 },
];

#[rustfmt::skip]
const IT6805_CAOF_DISABLE: &[RegUpdate] = &[
    RegUpdate { reg: 0x3a, mask: 0x80, value: 0x00 },
    RegUpdate { reg: 0xa0, mask: 0x80, value: 0x00 },
    RegUpdate { reg: 0xa1, mask: 0x80, value: 0x00 },
    RegUpdate { reg: 0xa2, mask: 0x80, value: 0x00 },
];

// ---------------------------------------------------------------------------
// CAOF clock-alignment calibration
// ---------------------------------------------------------------------------

#[derive(Default)]
struct CaofResult {
    completion: [u8; 2],
    interrupt: [u8; 2],
    status: [u16; 2],
    restarts: u32,
}

fn write_zero_range(bar0: Bar0, first_reg: u8, count: u8) -> Result<(), i32> {
    for i in 0..count {
        write_reg(bar0, first_reg.wrapping_add(i), 0)?;
    }
    Ok(())
}

fn caof_prepare(st: &mut It6805State, bar0: Bar0) -> Result<(), i32> {
    apply_updates(st, bar0, IT6805_CAOF_ENABLE)?;

    set_bank_locked(st, bar0, IT6805_BANK_0)?;
    update_bits(bar0, 0x29, 0x01, 0x01)?;
    update_bits(bar0, 0x2a, 0x41, 0x41)?;
    msleep(IT6805_CAOF_DELAY_MS);
    update_bits(bar0, 0x2a, 0x40, 0x00)?;
    update_bits(bar0, 0x24, 0x04, 0x04)?;
    write_zero_range(bar0, 0x25, 4)?;
    update_bits(bar0, 0x3c, 0x10, 0x00)?;

    set_bank_locked(st, bar0, IT6805_BANK_CAOF_PORT1)?;
    apply_updates(st, bar0, IT6805_CAOF_ENABLE)?;

    set_bank_locked(st, bar0, IT6805_BANK_0)?;
    update_bits(bar0, 0x32, 0x41, 0x41)?;
    msleep(IT6805_CAOF_DELAY_MS);
    update_bits(bar0, 0x32, 0x40, 0x00)?;
    update_bits(bar0, 0x2c, 0x04, 0x04)?;
    write_zero_range(bar0, 0x2d, 4)?;
    set_bank_locked(st, bar0, IT6805_BANK_CAOF_PORT1_CONTROL)?;
    update_bits(bar0, 0x3c, 0x10, 0x00)?;

    set_bank_locked(st, bar0, IT6805_BANK_CAOF_PORT0)?;
    update_bits(bar0, 0x3a, 0x80, 0x80)?;
    set_bank_locked(st, bar0, IT6805_BANK_CAOF_PORT1)?;
    update_bits(bar0, 0x3a, 0x80, 0x80)?;

    set_bank_locked(st, bar0, IT6805_BANK_0)
}

/// 0x08/0x0d are bank-0 completion flags for both CAOF ports.
fn caof_read_done_at(bar0: Bar0, result: &mut CaofResult) -> Result<(), i32> {
    result.completion[0] = read_reg(bar0, 0x08)? & IT6805_CAOF_DONE_MASK;
    result.completion[1] = read_reg(bar0, 0x0d)? & IT6805_CAOF_DONE_MASK;
    Ok(())
}

fn caof_complete(result: &CaofResult) -> bool {
    result.completion[0] != 0 && result.completion[1] != 0
}

fn caof_pulse(bar0: Bar0, reg: u8) -> Result<(), i32> {
    update_bits(bar0, reg, 0x40, 0x40)?;
    msleep(IT6805_CAOF_DELAY_MS);
    update_bits(bar0, reg, 0x40, 0x00)
}

fn caof_force_retry(st: &mut It6805State, bar0: Bar0, port: u32) -> Result<(), i32> {
    let bank = if port != 0 {
        IT6805_BANK_CAOF_PORT1
    } else {
        IT6805_BANK_CAOF_PORT0
    };
    let pulse_reg = if port != 0 { 0x32 } else { 0x2a };

    set_bank_locked(st, bar0, bank)?;
    update_bits(bar0, 0x3a, 0x80, 0x00)?;
    set_bank_locked(st, bar0, IT6805_BANK_0)?;
    caof_pulse(bar0, pulse_reg)
}

fn caof_wait(st: &mut It6805State, bar0: Bar0, result: &mut CaofResult) -> Result<(), i32> {
    let mut polls: u32 = 0;

    caof_read_done_at(bar0, result)?;

    while !caof_complete(result) {
        caof_read_done_at(bar0, result)?;

        if polls >= IT6805_CAOF_PULSE_AFTER_POLLS {
            if result.completion[0] == 0 {
                caof_pulse(bar0, 0x2a)?;
            }
            if result.completion[1] == 0 {
                caof_pulse(bar0, 0x32)?;
            }
            polls = 0;
            result.restarts += 1;
        }

        if result.restarts >= IT6805_CAOF_MAX_RESTARTS {
            break;
        }
        msleep(IT6805_CAOF_DELAY_MS);
        polls += 1;
    }

    if result.restarts < IT6805_CAOF_MAX_RESTARTS {
        return Ok(());
    }

    if result.completion[0] == 0 {
        caof_force_retry(st, bar0, 0)?;
    }
    if result.completion[1] == 0 {
        return caof_force_retry(st, bar0, 1);
    }
    Ok(())
}

fn caof_read_status(st: &mut It6805State, bar0: Bar0, result: &mut CaofResult) -> Result<(), i32> {
    for port in 0..2usize {
        let bank = if port != 0 {
            IT6805_BANK_CAOF_PORT1
        } else {
            IT6805_BANK_CAOF_PORT0
        };
        set_bank_locked(st, bar0, bank)?;
        let status_high = read_reg(bar0, 0x5a)?;
        let status_low = read_reg(bar0, 0x59)?;
        let interrupt = read_reg(bar0, 0x59)?;

        result.status[port] = ((status_high as u16) << 4) | (status_low as u16 & 0x0f);
        result.interrupt[port] = interrupt & 0xc0;
    }
    Ok(())
}

fn caof_cleanup(st: &mut It6805State, bar0: Bar0) -> Result<(), i32> {
    set_bank_locked(st, bar0, IT6805_BANK_0)?;
    update_bits(bar0, 0x08, 0x30, 0x30)?;
    update_bits(bar0, 0x0d, 0x30, 0x30)?;
    update_bits(bar0, 0x29, 0x01, 0x00)?;
    update_bits(bar0, 0x24, 0x04, 0x00)?;
    update_bits(bar0, 0x3c, 0x10, 0x10)?;
    update_bits(bar0, 0x2c, 0x04, 0x00)?;

    set_bank_locked(st, bar0, IT6805_BANK_CAOF_PORT1_CONTROL)?;
    update_bits(bar0, 0x3c, 0x10, 0x10)?;

    set_bank_locked(st, bar0, IT6805_BANK_CAOF_PORT0)?;
    apply_updates(st, bar0, IT6805_CAOF_DISABLE)?;
    set_bank_locked(st, bar0, IT6805_BANK_CAOF_PORT1)?;
    apply_updates(st, bar0, IT6805_CAOF_DISABLE)?;

    set_bank_locked(st, bar0, IT6805_BANK_0)
}

fn run_caof(st: &mut It6805State, bar0: Bar0, result: &mut CaofResult) -> Result<(), i32> {
    *result = CaofResult::default();
    let mut ret = caof_prepare(st, bar0);
    if ret.is_ok() {
        ret = caof_wait(st, bar0, result);
    }
    if ret.is_ok() {
        ret = caof_read_status(st, bar0, result);
    }

    let cleanup_ret = caof_cleanup(st, bar0);
    if ret.is_ok() {
        ret = cleanup_ret;
    }

    pr_info!(
        "CAOF calibration: done={}/{} status=0x{:03x}/0x{:03x} irq=0x{:02x}/0x{:02x} restarts={}",
        result.completion[0],
        result.completion[1],
        result.status[0],
        result.status[1],
        result.interrupt[0],
        result.interrupt[1],
        result.restarts
    );
    ret
}

// ---------------------------------------------------------------------------
// OCLK oscillator calibration
// ---------------------------------------------------------------------------

#[derive(Default)]
struct OclkResult {
    raw_count: u32,
    clock_khz: u32,
    reference_khz: u32,
    probe: [u16; 2],
    count: [u16; 2],
    status_initial: u8,
    status_final: u8,
    selector_offset: u8,
    scale: u8,
    reg91: u8,
    reg92: u8,
    regfd: u8,
    reg44: u8,
    reg45: u8,
    reg46: u8,
    reg47: u8,
    polls: u32,
    fallback: bool,
}

fn oclk_read_selector(bar0: Bar0, offset: u8, selector: u8) -> Result<u16, i32> {
    write_reg(bar0, 0x50, offset)?;
    write_reg(bar0, 0x51, selector)?;
    write_reg(bar0, 0x54, 0x04)?;
    let low = read_reg(bar0, 0x61)?;
    let high = read_reg(bar0, 0x62)?;
    Ok(((high as u16) << 8) | low as u16)
}

fn oclk_cleanup(st: &mut It6805State, bar0: Bar0) -> Result<(), i32> {
    set_bank_locked(st, bar0, IT6805_BANK_1)?;
    write_reg(bar0, 0x5f, 0x00)?;
    set_bank_locked(st, bar0, IT6805_BANK_0)?;
    write_reg(bar0, 0xf8, 0x00)
}

fn load_oclk(st: &mut It6805State, bar0: Bar0, result: &mut OclkResult) -> Result<(), i32> {
    let mut ret = (|| -> Result<(), i32> {
        set_bank_locked(st, bar0, IT6805_BANK_0)?;
        write_reg(bar0, 0xf8, 0xc3)?;
        write_reg(bar0, 0xf8, 0xa5)?;
        write_reg(bar0, 0x34, 0x00)?;
        set_bank_locked(st, bar0, IT6805_BANK_1)?;
        write_reg(bar0, 0x5f, 0x04)?;
        write_reg(bar0, 0x5f, 0x05)?;
        write_reg(bar0, 0x58, 0x12)?;
        write_reg(bar0, 0x58, 0x02)?;
        result.status_initial = read_reg(bar0, 0x60)?;
        result.status_final = result.status_initial;

        if result.status_initial != IT6805_OCLK_READY {
            write_reg(bar0, 0xf8, 0xc3)?;
            write_reg(bar0, 0xf8, 0xa5)?;
            write_reg(bar0, 0x5f, 0x04)?;
            write_reg(bar0, 0x58, 0x12)?;
            write_reg(bar0, 0x58, 0x02)?;

            for i in 0..IT6805_OCLK_MAX_POLLS {
                result.status_final = read_reg(bar0, 0x60)?;
                result.polls = i + 1;
                usleep_range(1000, 2000);
                if result.status_final == IT6805_OCLK_READY {
                    break;
                }
            }

            usleep_range(10000, 11000);
            set_bank_locked(st, bar0, IT6805_BANK_0)?;
            update_bits(bar0, 0xcf, 0x01, 0x01)?;
            set_bank_locked(st, bar0, IT6805_BANK_1)?;
        }

        write_reg(bar0, 0x57, 0x01)?;
        result.probe[0] = oclk_read_selector(bar0, 0x00, 0x00)?;
        result.probe[1] = oclk_read_selector(bar0, 0x00, 0x01)?;
        if result.probe[0] == 0xffff && result.probe[1] == 0 {
            result.selector_offset = 0x04;
        }

        result.count[0] = oclk_read_selector(bar0, result.selector_offset, 0xb0)?;
        result.count[1] = oclk_read_selector(bar0, result.selector_offset, 0xb1)?;

        result.scale = (result.count[1] >> 8) as u8;
        result.raw_count = (((result.count[1] & 0xff) as u32) << 16) | result.count[0] as u32;
        let mut measured_khz = result.raw_count;
        if (result.scale & 0xc0) == 0xc0 {
            measured_khz /= 100;
        }
        if !(IT6805_OCLK_MIN_KHZ..=IT6805_OCLK_MAX_KHZ).contains(&measured_khz) {
            measured_khz = IT6805_OCLK_DEFAULT_KHZ;
            result.fallback = true;
        }
        result.clock_khz = measured_khz;
        Ok(())
    })();

    let cleanup_ret = oclk_cleanup(st, bar0);
    if ret.is_ok() {
        ret = cleanup_ret;
    }
    ret
}

fn program_oclk(st: &mut It6805State, bar0: Bar0, result: &mut OclkResult) -> Result<(), i32> {
    let timer_khz = result.clock_khz / 20 + (result.clock_khz >> 1);
    result.reference_khz = result.clock_khz >> 1;
    result.reg91 = ((timer_khz / 1000) & 0x3f) as u8;
    result.reg92 = (((timer_khz % 1000) * 0x100) / 1000) as u8;
    result.regfd = ((result.clock_khz >> 3) / 25) as u8;
    result.reg45 = ((result.clock_khz >> 3) / 39) as u8;
    result.reg44 = (result.clock_khz / 1560) as u8;
    result.reg46 = (result.clock_khz / 2320) as u8;
    result.reg47 = (result.clock_khz / 5312) as u8;

    set_bank_locked(st, bar0, IT6805_BANK_CAOF_PORT0)?;
    update_bits(bar0, 0xaa, 0x1f, 0x0c)?;
    set_bank_locked(st, bar0, IT6805_BANK_0)?;
    update_bits(bar0, 0x91, 0x3f, result.reg91)?;
    write_reg(bar0, 0x92, result.reg92)?;
    set_bank_locked(st, bar0, IT6805_BANK_1)?;
    write_reg(bar0, 0xfd, result.regfd)?;
    update_bits(bar0, 0xfe, 0x20, 0x00)?;
    update_bits(bar0, 0xfe, 0x0f, 0x0c)?;
    update_bits(bar0, 0xfe, 0x10, 0x10)?;
    update_bits(bar0, 0xfe, 0x80, 0x80)?;
    set_bank_locked(st, bar0, IT6805_BANK_0)?;
    write_reg(bar0, 0x45, result.reg45)?;
    write_reg(bar0, 0x44, result.reg44)?;
    write_reg(bar0, 0x46, result.reg46)?;
    write_reg(bar0, 0x47, result.reg47)?;
    Ok(())
}

fn calibrate_oclk(
    st: &mut It6805State,
    bar0: Bar0,
    revision: u8,
    result: &mut OclkResult,
) -> Result<(), i32> {
    *result = OclkResult::default();
    load_oclk(st, bar0, result)?;

    if revision != 0xb1 {
        pr_warn!(
            "OCLK programming skipped: IT6805 revision 0x{:02x}",
            revision
        );
        return Ok(());
    }

    program_oclk(st, bar0, result)?;

    pr_info!(
        "OCLK calibration: {} kHz (raw 0x{:05x} scale 0x{:02x}, {}, status 0x{:02x}->0x{:02x}, polls {})",
        result.clock_khz,
        result.raw_count,
        result.scale,
        if result.fallback { "fallback" } else { "measured" },
        result.status_initial,
        result.status_final,
        result.polls
    );
    Ok(())
}

// ---------------------------------------------------------------------------
// Video output disable / TTL configure / port-0 selection / EQ reset
// ---------------------------------------------------------------------------

fn disable_video_output(st: &mut It6805State, bar0: Bar0) -> Result<(), i32> {
    set_bank_locked(st, bar0, IT6805_BANK_0)?;
    write_reg(bar0, 0x28, 0x88)?;
    set_bank_locked(st, bar0, IT6805_BANK_1)?;
    write_reg(bar0, 0xc5, 0xff)?;
    write_reg(bar0, 0xc6, 0xff)?;
    set_bank_locked(st, bar0, IT6805_BANK_0)
}

fn configure_ttl(st: &mut It6805State, bar0: Bar0) -> Result<(), i32> {
    set_bank_locked(st, bar0, IT6805_BANK_1)?;
    update_bits(bar0, 0xc0, 0x06, 0x02)?;
    update_bits(bar0, 0xc1, 0x02, 0x02)?;
    update_bits(bar0, 0xc1, 0x20, 0x00)?;
    set_bank_locked(st, bar0, IT6805_BANK_0)
}

fn select_port0(st: &mut It6805State, bar0: Bar0) -> Result<(), i32> {
    set_bank_locked(st, bar0, IT6805_BANK_0)?;
    let status13 = read_reg(bar0, 0x13)?;
    let status16 = read_reg(bar0, 0x16)?;

    let selected_port = if (status13 & bit(0) as u8) != 0 {
        0
    } else if (status16 & bit(0) as u8) != 0 {
        1
    } else {
        0
    };
    if selected_port != 0 {
        pr_err!("IT6805 port 1 is active, but GC573 capture uses port 0!");
        return Err(-libc::EOPNOTSUPP);
    }

    update_bits(bar0, 0x35, 0x01, 0x00)?;
    set_bank_locked(st, bar0, IT6805_BANK_CAOF_PORT0)?;
    update_bits(bar0, 0xe5, 0x1c, 0x00)?;
    set_bank_locked(st, bar0, IT6805_BANK_CAOF_PORT1)?;
    update_bits(bar0, 0xe5, 0x1c, 0x00)?;
    set_bank_locked(st, bar0, IT6805_BANK_0)?;

    write_reg(bar0, 0x25, 0x00)?;
    write_reg(bar0, 0x26, 0x00)?;
    write_reg(bar0, 0x27, 0x00)?;
    write_reg(bar0, 0x2a, 0x01)?;
    write_reg(bar0, 0x2d, 0xff)?;
    write_reg(bar0, 0x2e, 0xff)?;
    write_reg(bar0, 0x2f, 0xff)?;
    write_reg(bar0, 0x32, 0x3e)?;

    set_bank_locked(st, bar0, IT6805_BANK_CAOF_PORT0)?;
    update_bits(bar0, 0xa8, 0x08, 0x08)?;
    set_bank_locked(st, bar0, IT6805_BANK_CAOF_PORT1)?;
    update_bits(bar0, 0xa8, 0x08, 0x00)?;
    set_bank_locked(st, bar0, IT6805_BANK_0)?;
    update_bits(bar0, 0xc5, 0x10, 0x10)?;
    usleep_range(1000, 2000);
    update_bits(bar0, 0xc5, 0x10, 0x00)
}

fn reset_eq_port0(st: &mut It6805State, bar0: Bar0, set_reg23_bit: bool) -> Result<(), i32> {
    set_bank_locked(st, bar0, IT6805_BANK_CAOF_PORT0)?;
    write_reg(bar0, 0x2c, 0x00)?;
    write_reg(bar0, 0x2d, 0x07)?;
    set_bank_locked(st, bar0, IT6805_BANK_0)?;
    write_reg(bar0, 0x07, 0xff)?;
    write_reg(bar0, 0x23, 0xb0)?;
    usleep_range(1000, 2000);
    write_reg(bar0, 0x23, 0xa0)?;
    if set_reg23_bit {
        update_bits(bar0, 0x23, 0x02, 0x02)?;
    }
    set_bank_locked(st, bar0, IT6805_BANK_CAOF_PORT0)?;
    write_reg(bar0, 0x27, 0x9f)?;
    write_reg(bar0, 0x28, 0x9f)?;
    write_reg(bar0, 0x29, 0x9f)?;
    write_reg(bar0, 0x22, 0x00)?;
    update_bits(bar0, 0x4b, 0x80, 0x00)?;
    set_bank_locked(st, bar0, IT6805_BANK_0)
}

fn enter_no_signal(st: &mut It6805State, bar0: Bar0) -> Result<(), i32> {
    set_bank_locked(st, bar0, IT6805_BANK_CAOF_PORT0)?;
    update_bits(bar0, 0xe5, 0x1c, 0x00)?;
    set_bank_locked(st, bar0, IT6805_BANK_0)?;
    write_reg(bar0, 0x08, 0x04)?;
    write_reg(bar0, 0x0d, 0x04)?;
    write_reg(bar0, 0x22, 0x12)?;
    write_reg(bar0, 0x22, 0x10)?;
    update_bits(bar0, 0x23, 0xfd, 0xac)?;
    update_bits(bar0, 0x23, 0xfd, 0xa0)?;
    update_bits(bar0, 0x2b, 0xfd, 0xac)?;
    update_bits(bar0, 0x2b, 0xfd, 0xa0)?;
    disable_video_output(st, bar0)
}

fn set_port0_hpd(st: &mut It6805State, bar0: Bar0, high: bool) -> Result<(), i32> {
    set_bank_locked(st, bar0, IT6805_BANK_0)?;
    let mut status = read_reg(bar0, 0x13)?;
    if (status & bit(0) as u8) == 0 {
        hw::set_gpio(bar0, hw::GC573_GPIO_INPUT_HPD, high, 2)?;
    }

    set_bank_locked(st, bar0, IT6805_BANK_0)?;
    status = read_reg(bar0, 0x13)?;
    if (status & bit(6) as u8) == 0 {
        hw::set_gpio(bar0, hw::GC573_GPIO_INPUT_HPD, high, 2)?;
    }

    set_bank_locked(st, bar0, IT6805_BANK_0)
}

fn handle_5v_port0(
    st: &mut It6805State,
    bar0: Bar0,
    set_reg23_bit: bool,
    present: &mut bool,
) -> Result<(), i32> {
    set_bank_locked(st, bar0, IT6805_BANK_0)?;
    let status = read_reg(bar0, 0x13)?;
    *present = (status & bit(0) as u8) != 0;

    if *present {
        disable_video_output(st, bar0)?;
        return set_port0_hpd(st, bar0, true);
    }

    set_port0_hpd(st, bar0, false)?;
    enter_no_signal(st, bar0)?;
    reset_eq_port0(st, bar0, set_reg23_bit)
}

fn set_hdmi2_phy(st: &mut It6805State, bar0: Bar0, hdmi2: bool) -> Result<(), i32> {
    set_bank_locked(st, bar0, IT6805_BANK_3)?;
    let current = read_reg(bar0, 0x3a)?;

    let wanted: u8 = if hdmi2 { 0x04 } else { 0x02 };
    if (current & 0x06) == wanted {
        return set_bank_locked(st, bar0, IT6805_BANK_0);
    }

    update_bits(bar0, 0x3a, 0x06, wanted)?;
    set_bank_locked(st, bar0, IT6805_BANK_0)?;

    pr_info!(
        "IT6805 PHY switched to {} (bank3 0x3a: 0x{:02x} -> 0x{:02x})",
        if hdmi2 { "HDMI 2.0" } else { "HDMI 1.4" },
        current,
        (current & !0x06) | wanted
    );
    Ok(())
}

// ---------------------------------------------------------------------------
// Public: full initialization
// ---------------------------------------------------------------------------

fn init_locked(st: &mut It6805State, bar0: Bar0) -> Result<(), i32> {
    st.audio = AudioRuntime::default();
    st.audio.state = AudioState::Off;
    st.audio_path_enabled = false;

    pr_info!("Starting IT6805 userspace initialization...");

    set_bank_locked(st, bar0, IT6805_BANK_0)?;
    let mut identity = [0u8; 4];
    for (i, slot) in identity.iter_mut().enumerate() {
        *slot = read_reg(bar0, i as u8)?;
    }
    let revision = read_reg(bar0, 0x04)?;
    pr_info!(
        "IT6805 identity {:02x} {:02x} {:02x} {:02x}, revision 0x{:02x}",
        identity[0],
        identity[1],
        identity[2],
        identity[3],
        revision
    );
    if identity[0] != 0x54
        || identity[1] != 0x49
        || (identity[2] != 0x05 && identity[2] != 0x07)
        || identity[3] != 0x68
    {
        pr_err!("Unexpected IT6805 identity!");
        return Err(-libc::ENODEV);
    }

    // 1. Apply the receiver base initialization sequence.
    if let Err(ret) = apply_updates(st, bar0, IT6805_INITIAL_SEQUENCE) {
        pr_err!("IT6805 initial sequence failed: {}", ret);
        return Err(ret);
    }

    // 2. Run CAOF clock-alignment calibration for both input ports.
    let mut caof = CaofResult::default();
    if let Err(ret) = run_caof(st, bar0, &mut caof) {
        pr_err!("IT6805 CAOF calibration failed: {}", ret);
        return Err(ret);
    }

    // 3. Disable the video output until a valid signal is confirmed.
    disable_video_output(st, bar0)?;

    // 4. Calibrate the internal oscillator (needed for timing measurement).
    let mut oclk = OclkResult::default();
    if let Err(ret) = calibrate_oclk(st, bar0, revision, &mut oclk) {
        pr_err!("IT6805 OCLK calibration failed: {}", ret);
        return Err(ret);
    }
    st.reference_khz = oclk.reference_khz;

    // 5. Program and verify the EDID, then release HPD.
    let ret = crate::edid::program_edid_locked(st, bar0);
    if ret < 0 {
        pr_err!("IT6805 EDID programming failed: {}", ret);
        return Err(ret);
    }

    // 6. Configure the TTL output and select input port 0.
    configure_ttl(st, bar0)?;
    select_port0(st, bar0)?;

    // 7. Reset the port-0 equalizer and service the 5V/HPD state twice.
    reset_eq_port0(st, bar0, true)?;
    let mut present = false;
    for pass in 0..2 {
        handle_5v_port0(st, bar0, pass == 0, &mut present)?;
    }

    set_bank_locked(st, bar0, IT6805_BANK_0)?;

    st.last_5v = present;
    pr_info!(
        "[✓] IT6805 initialization complete (5V={}, HPD released).",
        present as u32
    );
    Ok(())
}

/// Port of `gc573_user_it6805_init`.
pub fn init(bar0: Bar0) -> Result<(), i32> {
    init_locked(&mut state(), bar0)
}

// ---------------------------------------------------------------------------
// Frame-rate normalization helpers (pure functions)
// ---------------------------------------------------------------------------

/// Port of `it6805_rescale_frame_rate`.
#[doc(hidden)]
pub fn rescale_frame_rate(frame_rate_hz: u32, pixel_clock_khz: u32, rate: &mut u8) -> bool {
    const STD_KHZ: [u32; 8] = [25200, 27000, 74250, 148500, 241500, 297000, 483400, 594000];
    const STD_FPS: [u8; 9] = [24, 25, 30, 50, 60, 120, 144, 180, 240];

    if frame_rate_hz == 0 || pixel_clock_khz == 0 {
        return false;
    }

    for &fps in STD_FPS.iter() {
        if frame_rate_hz == fps as u32 {
            *rate = fps;
            return true;
        }
    }

    let mut ref_khz: u32 = 0;
    let mut ref_diff: u32 = 0;
    for &std in STD_KHZ.iter() {
        let diff = pixel_clock_khz.abs_diff(std);
        if ref_khz == 0 || diff < ref_diff {
            ref_khz = std;
            ref_diff = diff;
        }
    }
    if pixel_clock_khz * 100 < ref_khz * 80 || pixel_clock_khz * 100 > ref_khz * 92 {
        return false;
    }

    let scaled = (((frame_rate_hz as u64) * ref_khz as u64 + (pixel_clock_khz / 2) as u64)
        / pixel_clock_khz as u64) as u32;
    for &fps in STD_FPS.iter() {
        let fps32 = fps as u32;
        let diff = scaled.abs_diff(fps32);
        if diff * 100 <= fps32 * 5 {
            *rate = fps;
            return true;
        }
    }
    false
}

/// Port of `it6805_normalize_frame_rate`.
#[doc(hidden)]
pub fn normalize_frame_rate(frame_rate_x100: u32, pixel_clock_khz: u32) -> u8 {
    const NOMINAL_RATES: [u8; 11] = [24, 25, 30, 50, 60, 75, 100, 120, 144, 180, 240];

    if frame_rate_x100 == 0 {
        return 0;
    }
    let mut scaled: u8 = 0;
    if rescale_frame_rate((frame_rate_x100 + 50) / 100, pixel_clock_khz, &mut scaled) {
        return scaled;
    }

    let mut best_error: u32 = u32::MAX;
    let mut best_rate: u8 = 0;
    for &nominal in NOMINAL_RATES.iter() {
        let nominal_x100 = nominal as u32 * 100;
        let error = frame_rate_x100.abs_diff(nominal_x100);
        if error < best_error {
            best_error = error;
            best_rate = nominal;
        }
    }

    // Allow wider tolerance (up to 5%) for high-refresh modes (>= 100 Hz),
    // matching the kernel driver's handling of genlocked retro scalers.
    if best_rate >= 100 {
        if best_error <= best_rate as u32 * 5 {
            return best_rate;
        }
    } else if best_error <= best_rate as u32 * 3 {
        return best_rate;
    }

    ((frame_rate_x100 + 50) / 100).min(255) as u8
}

/// Port of `it6805_vic_frame_rate`.
#[doc(hidden)]
pub fn vic_frame_rate(vic: u8) -> u8 {
    match vic {
        32 | 93 | 98 | 103 => 24,
        33 | 94 | 99 | 104 => 25,
        34 | 95 | 100 | 105 => 30,
        17 | 18 | 19 | 20 | 21 | 22 | 23 | 24 | 25 | 26 | 27 | 28 | 29 | 30 | 31 | 39 | 96
        | 101 | 106 => 50,
        1 | 2 | 3 | 4 | 5 | 6 | 7 | 8 | 9 | 10 | 11 | 12 | 13 | 14 | 15 | 16 | 40 | 97 | 102
        | 107 => 60,
        41 | 64 => 100,
        46 | 47 | 63 => 120,
        _ => 0,
    }
}

// ---------------------------------------------------------------------------
// AVI / DRM InfoFrame reads
// ---------------------------------------------------------------------------

fn read_avi_info(st: &mut It6805State, bar0: Bar0, sig: &mut VideoSignal) -> Result<(), i32> {
    let mut raw = [0u8; 6];

    set_bank_locked(st, bar0, IT6805_BANK_2)?;

    let mut ret = Ok(());
    for (i, slot) in raw.iter_mut().enumerate() {
        match read_reg(bar0, 0x14 + i as u8) {
            Ok(v) => *slot = v,
            Err(e) => {
                ret = Err(e);
                break;
            }
        }
    }

    if ret.is_ok() {
        sig.avi_raw = raw;
        sig.colorspace = (raw[1] >> 5) & 0x03;
        sig.colorimetry = raw[2] >> 6;
        sig.extended_colorimetry = (raw[3] >> 4) & 0x07;
        sig.rgb_quantization = (raw[3] >> 2) & 0x03;
        sig.vic = raw[4] & 0x7f;
        sig.ycc_quantization = raw[5] >> 6;
        if sig.rgb_quantization == 0 {
            sig.rgb_quantization = 2 - (sig.vic > 1) as u8;
        }
        sig.avi_valid = true;
    }

    let cleanup_ret = set_bank_locked(st, bar0, IT6805_BANK_0);
    if ret.is_ok() {
        ret = cleanup_ret;
    }
    ret
}

fn read_drm_info(st: &mut It6805State, bar0: Bar0, sig: &mut VideoSignal) -> Result<(), i32> {
    let mut raw = [0u8; IT6805_DRM_INFOFRAME_SIZE];

    sig.hdr_present = false;
    sig.eotf = 0;
    sig.max_cll = 0;
    sig.max_fall = 0;

    set_bank_locked(st, bar0, IT6805_BANK_2)?;

    let mut ret = Ok(());
    for (i, slot) in raw.iter_mut().enumerate() {
        match read_reg(bar0, IT6805_DRM_OFFSET + i as u8) {
            Ok(v) => *slot = v,
            Err(e) => {
                ret = Err(e);
                break;
            }
        }
    }

    if ret.is_ok() && raw[0] == IT6805_DRM_PACKET_TYPE {
        sig.hdr_present = true;
        sig.eotf = raw[4] & IT6805_DRM_EOTF_MASK;
        // Static metadata is little-endian; MaxCLL/MaxFALL at +22/+24.
        sig.max_cll = u16::from_le_bytes([raw[4 + 22], raw[4 + 23]]);
        sig.max_fall = u16::from_le_bytes([raw[4 + 24], raw[4 + 25]]);
    }

    let cleanup_ret = set_bank_locked(st, bar0, IT6805_BANK_0);
    if ret.is_ok() {
        ret = cleanup_ret;
    }
    ret
}

/// Port of `gc573_user_it6805_poll_hdr`.
pub fn poll_hdr(bar0: Bar0, sig: &mut VideoSignal) -> Result<(), i32> {
    read_drm_info(&mut state(), bar0, sig)
}

// ---------------------------------------------------------------------------
// Video unmute (AVMute gate)
// ---------------------------------------------------------------------------

fn unmute_locked(st: &mut It6805State, bar0: Bar0) -> Result<(), i32> {
    set_bank_locked(st, bar0, IT6805_BANK_0)?;
    let reg4f = read_reg(bar0, 0x4f)?;
    let mut regaa = read_reg(bar0, 0xaa)?;

    // Same gate as the IT68051 stable-video path in OpenGC570D: page 0
    // 0x4f bit 5 stays set while 0xaa bit 3 says the source is still
    // sending Set AVMute. Releasing during that packet leaves legal-range
    // black (10 80) in every DMA frame.
    if (regaa & bit(3) as u8) != 0 {
        // Same W1C sequence as it6805_ack_common_irq_locked(). A latched
        // Set-AVMute packet stays visible in 0xaa until the common and
        // packet IRQs are acknowledged.
        let irq10 = read_reg(bar0, 0x10)?;
        if irq10 != 0 {
            write_reg(bar0, 0x10, irq10)?;
        }
        let irq11 = read_reg(bar0, 0x11)?;
        write_reg(bar0, 0x11, irq11 & 0xbf)?;
        let irq12 = read_reg(bar0, 0x12)?;
        write_reg(bar0, 0x12, irq12 & 0x7f)?;
        if (irq12 & bit(7) as u8) != 0 {
            let pkt_a = read_reg(bar0, 0x1a)?;
            let pkt_b = read_reg(bar0, 0x1b)?;
            write_reg(bar0, 0x12, bit(7) as u8)?;
            if regaa != st.unmute_seen {
                pr_info!("IT6805 GCP packet 1a={:02x} 1b={:02x}", pkt_a, pkt_b);
            }
        }
        let irq1d = read_reg(bar0, 0x1d)?;
        write_reg(bar0, 0x1d, irq1d)?;
        let irqd4 = read_reg(bar0, 0xd4)?;
        write_reg(bar0, 0xd4, irqd4)?;
        let irqd5 = read_reg(bar0, 0xd5)?;
        write_reg(bar0, 0xd5, irqd5)?;
        regaa = read_reg(bar0, 0xaa)?;
        if regaa != st.unmute_seen {
            pr_info!(
                "IT6805 AVMute gate regaa=0x{:02x} reg4f=0x{:02x} irq={:02x}/{:02x}/{:02x}",
                regaa,
                reg4f,
                irq10,
                irq11,
                irq12
            );
            st.unmute_seen = regaa;
        }
        if (regaa & bit(3) as u8) != 0 {
            return Err(-libc::EAGAIN);
        }
    }
    if (reg4f & bit(5) as u8) == 0 {
        return Ok(());
    }

    set_bank_locked(st, bar0, IT6805_BANK_1)?;
    update_bits(bar0, 0xc5, bit(0) as u8, bit(0) as u8)?;
    update_bits(bar0, 0xc5, bit(0) as u8, 0)?;
    let regc0 = read_reg(bar0, 0xc0)?;
    if (regc0 & bit(0) as u8) != 0 {
        update_bits(bar0, 0xc5, bit(0) as u8, bit(0) as u8)?;
    }
    set_bank_locked(st, bar0, IT6805_BANK_0)?;
    update_bits(bar0, 0x4f, 0xa0, 0xa0)?;
    update_bits(bar0, 0x4f, 0xa0, bit(7) as u8)?;

    pr_info!(
        "IT6805 video unmuted (regaa=0x{:02x} regc0=0x{:02x})",
        regaa,
        regc0
    );
    Ok(())
}

/// Port of `gc573_user_it6805_unmute`.
pub fn unmute(bar0: Bar0) -> Result<(), i32> {
    unmute_locked(&mut state(), bar0)
}

// ---------------------------------------------------------------------------
// Video timing measurement
// ---------------------------------------------------------------------------

/// Average the per-sample reference-clock counts after sorting and dropping
/// the lowest/highest 12.5%.
#[doc(hidden)]
pub fn pclk_trimmed_mean_khz(counts: &mut [u16], count: usize, reference_khz: u32) -> u32 {
    if count == 0 {
        return 0;
    }

    // Insertion sort; count is bounded by IT6805_PCLK_MAX_SAMPLES.
    for i in 1..count {
        let key = counts[i];
        let mut j = i;
        while j > 0 && counts[j - 1] > key {
            counts[j] = counts[j - 1];
            j -= 1;
        }
        counts[j] = key;
    }

    let mut trim = if count >= 8 { count / 8 } else { 0 };
    if trim * 2 >= count {
        trim = 0;
    }
    let kept = count - 2 * trim;

    let mut sum: u32 = 0;
    for &c in counts[trim..count - trim].iter() {
        sum += c as u32;
    }

    if sum == 0 || kept == 0 {
        return 0;
    }

    ((reference_khz as u64 * IT6805_PCLK_SAMPLE_SCALE * kept as u64) / sum as u64) as u32
}

/// Convert a measured pixel clock and total frame geometry into 1/100 Hz.
#[doc(hidden)]
pub fn frame_rate_x100(pixel_clock_khz: u32, htotal: u16, vtotal: u16) -> u32 {
    let total_pixels = htotal as u64 * vtotal as u64;
    if pixel_clock_khz == 0 || total_pixels == 0 {
        return 0;
    }
    (((pixel_clock_khz as u64 * 100000) + total_pixels / 2) / total_pixels) as u32
}

fn read_video_timing(
    st: &mut It6805State,
    bar0: Bar0,
    sig: &mut VideoSignal,
    pclk_samples: u32,
    sample_tmds: bool,
) -> Result<(), i32> {
    let mut tmds_sum: u32 = IT6805_TMDS_SAMPLE_BIAS;
    let mut pclk_counts = [0u16; IT6805_PCLK_MAX_SAMPLES];
    let mut pclk_count: usize = 0;
    let measure_rate = pclk_samples != 0;
    let pclk_samples = pclk_samples.min(IT6805_PCLK_MAX_SAMPLES as u32);

    if measure_rate && st.reference_khz == 0 {
        return Err(-libc::EAGAIN);
    }

    set_bank_locked(st, bar0, IT6805_BANK_0)?;

    if measure_rate {
        let reg14 = read_reg(bar0, 0x14)?;
        // C ignores the return value of it6805_set_hdmi2_phy() here.
        let _ = set_hdmi2_phy(st, bar0, (reg14 & (bit(6) as u8 | bit(7) as u8)) != 0);
    }

    if sample_tmds {
        write_reg(bar0, 0x90, 0x8f)?;
        for _ in 0..IT6805_TMDS_SAMPLE_COUNT {
            msleep(IT6805_TMDS_SAMPLE_DELAY_MS);
            let sample = read_reg(bar0, 0x48)?;
            tmds_sum += sample as u32;
        }
        let reg43 = read_reg(bar0, 0x43)?;
        let tmds_factor: u32 = if (reg43 & bit(7) as u8) != 0 {
            0x2800
        } else if (reg43 & bit(6) as u8) != 0 {
            0x1400
        } else if (reg43 & bit(5) as u8) != 0 {
            0x0a00
        } else {
            0x0500
        };
        st.tmds_clock_khz = st.reference_khz * tmds_factor / tmds_sum;
        // Retained for TMDS diagnostics; timing uses the pclk path.
    }

    for _ in 0..pclk_samples {
        msleep(IT6805_PCLK_SAMPLE_DELAY_MS);
        update_bits(bar0, 0x9a, bit(7) as u8, 0)?;
        let high = read_reg(bar0, 0x9a)?;
        let low = read_reg(bar0, 0x99)?;
        let count = (((high as u32) << 8) | low as u32) & 0x7ff;
        // A zeroed/aborted latch must not bias the pixel clock.
        if count != 0 && pclk_count < IT6805_PCLK_MAX_SAMPLES {
            pclk_counts[pclk_count] = count as u16;
            pclk_count += 1;
        }
        update_bits(bar0, 0x9a, bit(7) as u8, bit(7) as u8)?;
    }

    let reg98 = read_reg(bar0, 0x98)?;
    let mut htotal: u16 = 0;
    let mut vtotal: u16 = 0;
    if measure_rate {
        let high = read_reg(bar0, 0x9c)?;
        let low = read_reg(bar0, 0x9b)?;
        htotal = (((high as u16) << 8) | low as u16) & 0x3fff;
    }
    let high = read_reg(bar0, 0x9e)?;
    let low = read_reg(bar0, 0x9d)?;
    let hactive = (((high as u16) << 8) | low as u16) & 0x3fff;
    if measure_rate {
        let high = read_reg(bar0, 0xa3)?;
        let low = read_reg(bar0, 0xa2)?;
        vtotal = (((high as u16) << 8) | low as u16) & 0x3fff;
    }
    let high = read_reg(bar0, 0xa5)?;
    let low = read_reg(bar0, 0xa4)?;
    let vactive = (((high as u16) << 8) | low as u16) & 0x3fff;

    sig.width = hactive as u32;
    sig.height = vactive as u32;
    sig.interlaced = (reg98 & bit(1) as u8) != 0;

    // The timing-only probe stops here. It is used by the streaming hot
    // path, which must not spend the IT6805's ~200 ms pixel-clock sample
    // window on every poll.
    if !measure_rate {
        return if hactive != 0 && vactive != 0 {
            Ok(())
        } else {
            Err(-libc::EAGAIN)
        };
    }

    if pclk_count == 0 || htotal == 0 || vtotal == 0 || hactive == 0 || vactive == 0 {
        return Err(-libc::EAGAIN);
    }

    let pclk_khz = pclk_trimmed_mean_khz(&mut pclk_counts, pclk_count, st.reference_khz);
    if pclk_khz == 0 {
        return Err(-libc::EAGAIN);
    }

    sig.pixel_clock_khz = pclk_khz;
    sig.frame_rate_x100 = frame_rate_x100(pclk_khz, htotal, vtotal);
    sig.frame_rate_hz = normalize_frame_rate(sig.frame_rate_x100, pclk_khz) as u32;
    if sig.interlaced && sig.frame_rate_hz != 0 {
        sig.frame_rate_hz /= 2;
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Public: status / signal polling
// ---------------------------------------------------------------------------

fn poll_status_locked(st: &mut It6805State, bar0: Bar0, sig: &mut VideoSignal) -> Result<(), i32> {
    set_bank_locked(st, bar0, IT6805_BANK_0)?;
    let status13 = read_reg(bar0, 0x13)?;
    let status14 = read_reg(bar0, 0x14)?;
    let status15 = read_reg(bar0, 0x15)?;
    let scdt = read_reg(bar0, 0x19)?;

    sig.five_volt_present = (status13 & bit(0) as u8) != 0;
    sig.status15 = status15;

    if sig.five_volt_present && !st.last_5v {
        st.last_5v = true;
        pr_info!("IT6805 5V detected on port 0; re-arming HPD and receiver...");
        let mut present = false;
        // C ignores the return value here.
        let _ = handle_5v_port0(st, bar0, false, &mut present);
    } else if !sig.five_volt_present && st.last_5v {
        st.last_5v = false;
        pr_info!("IT6805 5V lost on port 0; entering standby...");
        let mut present = false;
        let _ = handle_5v_port0(st, bar0, false, &mut present);
    }

    // 1440p120 / 4K60 use scrambled HDMI 2.0. Reg 0x14[7:6] is set by
    // the source once it negotiates the high-speed link; follow it with
    // the PHY selector in bank 3 reg 0x3a[2:1].
    let hdmi2_status = (status14 & (bit(6) as u8 | bit(7) as u8)) != 0;
    set_hdmi2_phy(st, bar0, hdmi2_status)?;

    // Authoritative SCDT sync lock from kernel driver.
    sig.scdt_locked = scdt != 0xff && (scdt & bit(7) as u8) != 0;

    Ok(())
}

/// Port of `gc573_user_it6805_poll_status`.
pub fn poll_status(bar0: Bar0, sig: &mut VideoSignal) -> Result<(), i32> {
    poll_status_locked(&mut state(), bar0, sig)
}

fn poll_signal_ex_locked(
    st: &mut It6805State,
    bar0: Bar0,
    sig: &mut VideoSignal,
    probe: SignalProbe,
) -> Result<(), i32> {
    let measure_rate = probe != SignalProbe::Timing;

    *sig = VideoSignal::default();

    poll_status_locked(st, bar0, sig)?;
    if !sig.scdt_locked {
        return Ok(());
    }

    // A fresh SCDT assertion needs the same settling window the kernel uses
    // (IT6805_VIDEO_CONFIRM_POLLS * 20 ms) before the timing registers and
    // the pixel-clock sampler are trustworthy. Only the full measurement
    // pays this cost; TIMING/RATE remain cheap for the streaming loop.
    if probe == SignalProbe::Full {
        msleep(IT6805_LOCK_SETTLE_MS);
        poll_status_locked(st, bar0, sig)?;
        if !sig.scdt_locked {
            return Ok(());
        }
    }

    let pclk_samples = match probe {
        SignalProbe::Full => IT6805_PCLK_SAMPLE_COUNT,
        SignalProbe::Rate => IT6805_PCLK_QUICK_SAMPLE_COUNT,
        SignalProbe::Timing => 0,
    };

    // C swallows the timing error after zeroing the measured fields.
    if read_video_timing(st, bar0, sig, pclk_samples, probe == SignalProbe::Full).is_err() {
        sig.width = 0;
        sig.height = 0;
        sig.pixel_clock_khz = 0;
        sig.frame_rate_hz = 0;
        sig.frame_rate_x100 = 0;
        sig.interlaced = false;
    }

    match read_avi_info(st, bar0, sig) {
        Err(ret) => {
            pr_warn!("IT6805 AVI InfoFrame read failed: {}", ret);
        }
        Ok(()) => {
            if measure_rate {
                let mut frame_rate = vic_frame_rate(sig.vic);
                if sig.interlaced && frame_rate != 0 {
                    frame_rate /= 2;
                }
                // A 1440p120 source often still carries a 60 Hz VIC. The
                // measured pixel clock is the rate the VIP must run at.
                // Never let the VIC raise an over-read rate: doing so turned
                // genuine 59.72/59.93 Hz retro-scaler modes into 60 Hz and
                // programmed a too-short VIP frame period.
                let vic_x100 = frame_rate as u32 * 100;
                if frame_rate != 0
                    && sig.frame_rate_x100 != 0
                    && vic_x100 <= sig.frame_rate_x100
                    && sig.frame_rate_x100 - vic_x100 <= 500
                {
                    sig.frame_rate_hz = frame_rate as u32;
                }
            }
            if sig.colorspace == GC573_USER_COLORSPACE_YCBCR420 {
                sig.width *= 2;
            }
        }
    }

    // The DRM InfoFrame costs 31 extra I2C reads; only refresh it on a
    // full probe (lock / hot switch). Note: unlike the AVI block above,
    // this runs even when the AVI read failed (C brace structure).
    if probe == SignalProbe::Full {
        if let Err(hdr_ret) = read_drm_info(st, bar0, sig) {
            pr_warn!("IT6805 DRM InfoFrame read failed: {}", hdr_ret);
        }
    }

    if sig.interlaced {
        sig.height *= 2;
    }

    Ok(())
}

/// Port of `gc573_user_it6805_poll_signal_ex`.
pub fn poll_signal_ex(bar0: Bar0, sig: &mut VideoSignal, probe: SignalProbe) -> Result<(), i32> {
    poll_signal_ex_locked(&mut state(), bar0, sig, probe)
}

/// Port of `gc573_user_it6805_poll_signal`.
pub fn poll_signal(bar0: Bar0, sig: &mut VideoSignal) -> Result<(), i32> {
    poll_signal_ex_locked(&mut state(), bar0, sig, SignalProbe::Full)
}

// ---------------------------------------------------------------------------
// Video output configuration
// ---------------------------------------------------------------------------

#[doc(hidden)]
pub fn use_high_bandwidth(sig: &VideoSignal) -> bool {
    if sig.colorspace == GC573_USER_COLORSPACE_YCBCR420 {
        return false;
    }
    // From the official AVXGC573_x64.sys Windows driver:
    // HActive <= 1920 && PCLK <= 150000 -> SDR mode (single-pixel TTL)
    // Otherwise -> DDR mode (dual-pixel / high-bandwidth TTL).
    sig.width > 1920 || sig.pixel_clock_khz > 150000
}

fn apply_ttl_video_path(
    st: &mut It6805State,
    bar0: Bar0,
    pixel_mode: u8,
    set_colorspace: bool,
    colorspace: u8,
) -> Result<(), i32> {
    let pixel_value: u8 = match pixel_mode {
        0 => 0,
        1 => bit(1) as u8,
        _ => return Err(-libc::EOPNOTSUPP),
    };

    set_bank_locked(st, bar0, IT6805_BANK_1)?;
    update_bits(bar0, 0xc0, 0x06, 0x02)?;
    update_bits(bar0, 0xc1, bit(1) as u8, pixel_value)?;
    update_bits(bar0, 0xc1, bit(5) as u8, 0)?;
    set_bank_locked(st, bar0, IT6805_BANK_0)?;
    if set_colorspace {
        update_bits(bar0, 0x6b, 0x0c, colorspace << 2)?;
    }
    Ok(())
}

fn apply_lvds_video_path(st: &mut It6805State, bar0: Bar0, path_mode: u8) -> Result<(), i32> {
    let pixel_value: u8 = match path_mode {
        1 => 0,
        2 => bit(4) as u8,
        _ => return Err(-libc::EOPNOTSUPP),
    };

    set_bank_locked(st, bar0, IT6805_BANK_1)?;
    if path_mode == 2 {
        update_bits(bar0, 0xc0, bit(0) as u8, bit(0) as u8)?;
    }
    set_bank_locked(st, bar0, IT6805_BANK_5)?;
    update_bits(bar0, 0xd1, bit(0) as u8, 0)?;
    update_bits(bar0, 0xd1, 0x0c, bit(2) as u8)?;
    update_bits(bar0, 0xda, bit(4) as u8, 0)?;
    write_reg(bar0, 0xd0, 0xf3)?;
    set_bank_locked(st, bar0, IT6805_BANK_1)?;
    update_bits(bar0, 0xbd, 0x30, pixel_value)?;
    write_reg(bar0, 0xbe, 0x00)?;
    update_bits(bar0, 0xfe, bit(4) as u8, bit(4) as u8)?;
    set_bank_locked(st, bar0, IT6805_BANK_0)
}

fn set_pixel_clock_gate(st: &mut It6805State, bar0: Bar0, pixel_clock_khz: u32) -> Result<(), i32> {
    set_bank_locked(st, bar0, IT6805_BANK_0)?;
    let reg1b = read_reg(bar0, 0x1b)?;

    let pixel_selector = ((0x04010201u32 >> ((reg1b as u32 >> 1) & 0x18)) & 0xff) as u8;
    if pixel_selector == 0 {
        return Err(-libc::ERANGE);
    }

    set_bank_locked(st, bar0, IT6805_BANK_1)?;
    update_bits(
        bar0,
        0xb0,
        bit(0) as u8,
        if pixel_clock_khz / pixel_selector as u32 > 24999 {
            bit(0) as u8
        } else {
            0
        },
    )?;
    let regc0 = read_reg(bar0, 0xc0)?;
    if (regc0 & bit(0) as u8) == 0 {
        update_bits(bar0, 0xb0, bit(0) as u8, 0)?;
    }
    set_bank_locked(st, bar0, IT6805_BANK_0)
}

fn set_color_depth(st: &mut It6805State, bar0: Bar0) -> Result<(), i32> {
    let table: u64 = 0x2010000000000;

    set_bank_locked(st, bar0, IT6805_BANK_0)?;
    let reg98 = read_reg(bar0, 0x98)?;

    let mut value = (table >> ((reg98 as u64 >> 1) & 0x38)) as u8;
    if reg98 > 0x6f {
        value = 0;
    }

    update_bits(bar0, 0x6b, 0x03, value)
}

fn detect_dvi(st: &mut It6805State, bar0: Bar0, is_dvi: &mut bool) -> Result<(), i32> {
    set_bank_locked(st, bar0, IT6805_BANK_0)?;
    let mode = read_reg(bar0, 0x13)?;
    *is_dvi = (mode & bit(1) as u8) == 0;
    Ok(())
}

fn clear_audio_output(st: &mut It6805State, bar0: Bar0) -> Result<(), i32> {
    set_bank_locked(st, bar0, IT6805_BANK_0)?;
    update_bits(bar0, 0x81, bit(6) as u8, 0)?;
    set_bank_locked(st, bar0, IT6805_BANK_1)?;
    write_reg(bar0, 0xc7, 0x7f)?;
    set_bank_locked(st, bar0, IT6805_BANK_0)
}

fn release_video_tristate(st: &mut It6805State, bar0: Bar0) -> Result<(), i32> {
    set_bank_locked(st, bar0, IT6805_BANK_0)?;
    let reg98 = read_reg(bar0, 0x98)?;
    let depth = reg98 & 0xf0;
    set_bank_locked(st, bar0, IT6805_BANK_1)?;
    update_bits(bar0, 0xc5, bit(7) as u8, 0)?;
    update_bits(bar0, 0xc6, bit(7) as u8, 0)?;
    let regc0 = read_reg(bar0, 0xc0)?;

    let reg: u8;
    let mut value: u8 = 0;
    let mut write_tail = true;

    if (regc0 & bit(0) as u8) == 0 {
        let is_10bit = depth == 0x10 || depth == 0x50;
        let is_12bit = depth == 0x20 || depth == 0x60;

        reg = 0xc5;
        match regc0 & 0xc0 {
            0x80 => {
                value = if is_12bit {
                    0x23
                } else if is_10bit {
                    0x63
                } else {
                    0x03
                };
            }
            0x40 | 0x00 => {
                value = if is_12bit {
                    0x38
                } else if is_10bit {
                    0x78
                } else {
                    0x18
                };
            }
            _ => {
                write_tail = false;
            }
        }
    } else {
        let is_10bit = depth == 0x10 || depth == 0x50;
        reg = 0xc6;
        value = if is_10bit { 0x40 } else { 0 };
    }

    if write_tail {
        write_reg(bar0, reg, value)?;
    }

    set_bank_locked(st, bar0, IT6805_BANK_0)
}

fn configure_video_output(
    st: &mut It6805State,
    bar0: Bar0,
    sig: &mut VideoSignal,
) -> Result<(), i32> {
    let high_bandwidth = use_high_bandwidth(sig);
    let mut lvds_path_mode: u8 = 1;
    let mut lvds_pixel_mode: u8 = 0;
    let mut ttl_pixel_mode: u8 = 0;
    let mut regc4: u8 = 0;

    if sig.colorspace == GC573_USER_COLORSPACE_YCBCR420 {
        lvds_path_mode = 2;
        lvds_pixel_mode = 1;
    } else if high_bandwidth {
        ttl_pixel_mode = 1;
        lvds_path_mode = 2;
        lvds_pixel_mode = 1;
        regc4 = bit(4) as u8;
    }

    set_bank_locked(st, bar0, IT6805_BANK_0)?;
    update_bits(bar0, 0x64, bit(2) as u8, 0)?;
    update_bits(bar0, 0x64, bit(1) as u8, bit(1) as u8)?;
    update_bits(bar0, 0x64, bit(1) as u8, 0)?;
    set_bank_locked(st, bar0, IT6805_BANK_5)?;
    update_bits(bar0, 0x20, bit(6) as u8, bit(6) as u8)?;
    set_bank_locked(st, bar0, IT6805_BANK_1)?;
    update_bits(bar0, 0xc0, bit(0) as u8, 0)?;
    apply_ttl_video_path(st, bar0, ttl_pixel_mode, false, sig.colorspace)?;
    apply_lvds_video_path(st, bar0, lvds_path_mode)?;
    set_bank_locked(st, bar0, IT6805_BANK_1)?;
    write_reg(bar0, 0xc4, regc4)?;
    set_bank_locked(st, bar0, IT6805_BANK_0)?;
    update_bits(bar0, 0x64, bit(2) as u8, 0)?;
    update_bits(bar0, 0x64, bit(1) as u8, bit(1) as u8)?;
    update_bits(bar0, 0x64, bit(1) as u8, 0)?;

    sig.dual_pixel = lvds_pixel_mode == 1;
    sig.ddr = ttl_pixel_mode == 1;
    Ok(())
}

fn enable_video_output(st: &mut It6805State, bar0: Bar0, sig: &mut VideoSignal) -> Result<(), i32> {
    let mut is_dvi = false;

    detect_dvi(st, bar0, &mut is_dvi)?;
    set_pixel_clock_gate(st, bar0, sig.pixel_clock_khz)?;
    update_bits(
        bar0,
        0x6b,
        0x30,
        if is_dvi {
            bit(4) as u8
        } else {
            sig.colorspace << 4
        },
    )?;
    update_bits(
        bar0,
        0x6b,
        bit(0) as u8,
        if is_dvi { bit(0) as u8 } else { 0 },
    )?;
    if is_dvi {
        let reg48 = read_reg(bar0, 0x48)?;
        sig.colorimetry = if reg48 < 0x34 { 2 } else { 1 };
    }
    apply_ttl_video_path(st, bar0, if sig.ddr { 1 } else { 0 }, true, sig.colorspace)?;
    write_reg(bar0, 0x6e, 0xa0)?;
    set_bank_locked(st, bar0, IT6805_BANK_1)?;
    write_reg(bar0, 0x86, 0x00)?;
    set_bank_locked(st, bar0, IT6805_BANK_0)?;
    update_bits(bar0, 0x6c, 0x03, 0)?;
    set_bank_locked(st, bar0, IT6805_BANK_1)?;
    write_reg(bar0, 0x85, 0x00)?;
    set_bank_locked(st, bar0, IT6805_BANK_0)?;
    set_color_depth(st, bar0)?;
    update_bits(bar0, 0x4f, 0xa0, 0xa0)?;
    set_bank_locked(st, bar0, IT6805_BANK_1)?;
    update_bits(bar0, 0xc5, bit(7) as u8, bit(7) as u8)?;
    clear_audio_output(st, bar0)?;
    update_bits(bar0, 0x22, bit(0) as u8, bit(0) as u8)?;
    msleep(1);
    update_bits(bar0, 0x22, bit(0) as u8, 0)?;
    update_bits(bar0, 0x10, bit(1) as u8, bit(1) as u8)?;
    update_bits(bar0, 0x12, bit(7) as u8, bit(7) as u8)?;
    release_video_tristate(st, bar0)?;

    sig.is_dvi = is_dvi;
    Ok(())
}

fn begin_audio_output(st: &mut It6805State, bar0: Bar0, is_dvi: bool) {
    if is_dvi {
        let _ = audio_disable_locked(st, bar0);
        return;
    }
    st.audio = AudioRuntime::default();
    st.audio.state = AudioState::Request;
    st.audio_path_enabled = true;
}

fn apply_signal_output_locked(
    st: &mut It6805State,
    bar0: Bar0,
    sig: &mut VideoSignal,
) -> Result<(), i32> {
    if !sig.scdt_locked
        || !sig.avi_valid
        || sig.width == 0
        || sig.height == 0
        || sig.pixel_clock_khz == 0
        || sig.frame_rate_hz == 0
    {
        return Err(-libc::ENOLINK);
    }

    configure_video_output(st, bar0, sig)?;
    enable_video_output(st, bar0, sig)?;

    // The kernel arms the audio request state at the end of its video
    // output enable path. DVI sources have no audio path.
    begin_audio_output(st, bar0, sig.is_dvi);

    match unmute_locked(st, bar0) {
        Err(ret) if ret == -libc::EAGAIN => {
            pr_info!("IT6805 video unmute deferred (source AVMute still set)");
            Ok(())
        }
        other => other,
    }
}

/// Port of `gc573_user_it6805_apply_signal_output`.
pub fn apply_signal_output(bar0: Bar0, sig: &mut VideoSignal) -> Result<(), i32> {
    apply_signal_output_locked(&mut state(), bar0, sig)
}

// ---------------------------------------------------------------------------
// HDMI audio state machine
// ---------------------------------------------------------------------------

#[doc(hidden)]
pub fn audio_delta(left: u32, right: u32) -> u32 {
    left.abs_diff(right)
}

fn read_audio_clock(st: &mut It6805State, bar0: Bar0) -> Result<(u32, u32), i32> {
    set_bank_locked(st, bar0, IT6805_BANK_0)?;
    update_bits(bar0, 0x86, bit(0) as u8, bit(0) as u8)?;
    set_bank_locked(st, bar0, IT6805_BANK_2)?;

    let result = (|| -> Result<(u32, u32), i32> {
        let n_high = read_reg(bar0, 0xbe)?;
        let n_mid = read_reg(bar0, 0xbf)?;
        let n_low = read_reg(bar0, 0xc0)?;
        // C reads 0xc0 twice: once for n_low, once for cts_low.
        let cts_low = read_reg(bar0, 0xc0)?;
        let cts_mid = read_reg(bar0, 0xc1)?;
        let cts_high = read_reg(bar0, 0xc2)?;

        let n = ((n_high as u32) << 12) | ((n_mid as u32) << 4) | (n_low as u32 & 0x0f);
        let cts = ((cts_mid as u32) << 12) | ((cts_high as u32) << 4) | (cts_low as u32 >> 4);
        Ok((n, cts))
    })();

    let cleanup_ret = set_bank_locked(st, bar0, IT6805_BANK_0);
    match result {
        Ok(v) => {
            cleanup_ret?;
            Ok(v)
        }
        Err(e) => Err(e),
    }
}

fn read_audio_format(st: &mut It6805State, bar0: Bar0) -> Result<(u8, u8, u8), i32> {
    set_bank_locked(st, bar0, IT6805_BANK_0)?;
    let b0 = read_reg(bar0, 0xb0)?;
    let b1 = read_reg(bar0, 0xb1)?;
    let b2 = read_reg(bar0, 0xb2)?;
    Ok((b0, b1, b2))
}

fn reset_audio_logic(st: &mut It6805State, bar0: Bar0) -> Result<(), i32> {
    set_bank_locked(st, bar0, IT6805_BANK_0)?;
    update_bits(bar0, 0x22, bit(1) as u8, bit(1) as u8)?;
    update_bits(bar0, 0x22, bit(1) as u8, 0)?;
    let reg8a = read_reg(bar0, 0x8a)?;
    // C: for (i = 0; ret >= 0 && i < 4; i++) ret = write_reg(...)
    let mut ret = Ok(());
    for _ in 0..4 {
        if ret.is_err() {
            break;
        }
        ret = write_reg(bar0, 0x8a, reg8a);
    }
    ret
}

fn set_audio_tristate(st: &mut It6805State, bar0: Bar0, tristate: bool) -> Result<(), i32> {
    set_bank_locked(st, bar0, IT6805_BANK_1)?;
    write_reg(bar0, 0xc7, if tristate { 0x7f } else { 0x00 })?;
    set_bank_locked(st, bar0, IT6805_BANK_0)
}

/// Port of `it6805_audio_rate_code`.
#[doc(hidden)]
pub fn audio_rate_code(rate_khz: u32) -> u8 {
    const RANGES: &[(u32, u32, u8)] = &[
        (26, 38, 0x03), // 32 kHz
        (39, 45, 0x00), // 44.1 kHz
        (46, 58, 0x02), // 48 kHz
        (59, 78, 0x0b),
        (79, 92, 0x08),  // 88.2 kHz
        (93, 106, 0x0a), // 96 kHz
        (107, 166, 0x2b),
        (167, 182, 0x0c), // 176.4 kHz
        (183, 202, 0x0e), // 192 kHz
        (225, 320, 0x1b),
        (321, 448, 0x05),
        (449, 638, 0x3b),
        (639, 894, 0x09),
    ];
    for &(min, max, code) in RANGES {
        if rate_khz >= min && rate_khz <= max {
            return code;
        }
    }
    0x35 // 1024 kHz
}

/// Port of `it6805_audio_channel_count`.
#[doc(hidden)]
pub fn audio_channel_count(b0: u8, b1: u8, previous_count: u8) -> u8 {
    if (b0 & bit(6) as u8) != 0 {
        return 2;
    }
    match b1 & 0x3f {
        0x01 => 2,
        0x03 => 4,
        0x07 => 6,
        0x0f => 8,
        0x1f => 10,
        0x3f => 12,
        // Keep the stable count until allocation bits settle.
        _ => previous_count,
    }
}

fn measure_audio_tmds(st: &mut It6805State, bar0: Bar0) -> Result<u32, i32> {
    if st.reference_khz == 0 {
        return Err(-libc::EAGAIN);
    }

    set_bank_locked(st, bar0, IT6805_BANK_0)?;
    let mut sample_sum: u32 = 0;
    let mut ret = Ok(());
    for _ in 0..IT6805_AUDIO_TMDS_SAMPLE_COUNT {
        if ret.is_err() {
            break;
        }
        msleep(IT6805_AUDIO_TMDS_SAMPLE_DELAY_MS);
        match read_reg(bar0, 0x48) {
            Ok(sample) => sample_sum += sample as u32 + 1,
            Err(e) => ret = Err(e),
        }
    }
    ret?;
    let reg43 = read_reg(bar0, 0x43)?;
    if sample_sum == 0 {
        return Err(-libc::EAGAIN);
    }

    let factor: u64 = if (reg43 & bit(7) as u8) != 0 {
        0x400
    } else if (reg43 & bit(6) as u8) != 0 {
        0x200
    } else if (reg43 & bit(5) as u8) != 0 {
        0x100
    } else {
        0x080
    };

    Ok(
        ((st.reference_khz as u64 * IT6805_AUDIO_TMDS_SAMPLE_COUNT * factor) / sample_sum as u64)
            as u32,
    )
}

fn bridge_audio_rate(bar0: Bar0) -> Result<u32, i32> {
    for _ in 0..5 {
        let divisor = bar0.readl(IT6805_BRIDGE_AUDIO_DIVISOR);
        if divisor == 0 {
            continue;
        }
        let measured = IT6805_BRIDGE_AUDIO_CLOCK_HZ / divisor;
        let rounded = ((measured + IT6805_BRIDGE_AUDIO_RATE_STEP_HZ / 2)
            / IT6805_BRIDGE_AUDIO_RATE_STEP_HZ)
            * IT6805_BRIDGE_AUDIO_RATE_STEP_HZ;
        match rounded {
            32000 | 44100 | 48000 | 96000 | 192000 => return Ok(rounded),
            _ => {}
        }
    }
    Err(-libc::EAGAIN)
}

fn update_audio_clock(st: &mut It6805State, bar0: Bar0) -> Result<(), i32> {
    let (n, cts) = read_audio_clock(st, bar0)?;
    let tmds_clock_khz = measure_audio_tmds(st, bar0)?;

    st.audio.n = n;
    st.audio.cts = cts;
    st.audio.sample_rate_hz = 0;
    if cts == 0 || tmds_clock_khz == 0 {
        return Ok(());
    }

    let rate_khz = ((tmds_clock_khz as u64 * n as u64) / ((cts as u64) << 7)) as u32;
    let rate_code = audio_rate_code(rate_khz);
    st.audio.sample_rate_hz = rate_khz * 1000;
    st.audio.selected_rate_code = rate_code;

    set_bank_locked(st, bar0, IT6805_BANK_0)?;
    let regb5 = read_reg(bar0, 0xb5)?;
    let regb6 = read_reg(bar0, 0xb6)?;

    st.audio.receiver_rate_code = (regb6 >> 2 & 0x30) | (regb5 & 0x0f);
    if st.audio.receiver_rate_code == rate_code {
        let reg81 = read_reg(bar0, 0x81)?;
        update_bits(bar0, 0x81, bit(6) as u8, 0)?;
        if (reg81 & bit(6) as u8) != 0 {
            reset_audio_logic(st, bar0)?;
        }
        st.audio.rate_mismatch_count = 0;
        return Ok(());
    }

    st.audio.rate_mismatch_count += 1;
    if st.audio.rate_mismatch_count < IT6805_AUDIO_RATE_MISMATCH_LIMIT {
        return Ok(());
    }

    update_bits(bar0, 0x81, bit(6) as u8, bit(6) as u8)?;
    update_bits(bar0, 0x8a, 0x3f, rate_code)?;
    let ret = reset_audio_logic(st, bar0);
    if ret.is_ok() {
        st.audio.rate_mismatch_count = 0;
    }
    ret
}

fn start_audio_output(st: &mut It6805State, bar0: Bar0) -> Result<(), i32> {
    let result = (|| -> Result<(), i32> {
        let (b0, b1, b2) = read_audio_format(st, bar0)?;
        st.audio.non_pcm = (b0 & bit(6) as u8) != 0;
        st.audio.channel_count = audio_channel_count(b0, b1, st.audio.channel_count);
        reset_audio_logic(st, bar0)?;
        update_audio_clock(st, bar0)?;
        set_audio_tristate(st, bar0, false)?;

        st.audio.state = AudioState::On;
        st.audio.monitor_delay_polls = IT6805_AUDIO_MONITOR_DELAY_POLLS;
        st.audio.change_pending = false;
        st.audio.output_enabled = true;

        pr_info!(
            "IT6805 audio: output enabled (b0={:02x} b1={:02x} b2={:02x}, {} Hz, {} ch)",
            b0,
            b1,
            b2,
            st.audio.sample_rate_hz,
            st.audio.channel_count
        );
        Ok(())
    })();

    if let Err(ret) = result {
        // C: fail: it6805_clear_audio_output(bar0); return ret;
        let _ = clear_audio_output(st, bar0);
        return Err(ret);
    }
    Ok(())
}

fn probe_audio_ready(st: &mut It6805State, bar0: Bar0) -> Result<(), i32> {
    set_bank_locked(st, bar0, IT6805_BANK_0)?;
    let regb9 = read_reg(bar0, 0xb9)?;
    if regb9 > 0x3f {
        reset_audio_logic(st, bar0)?;
    }
    let reg19 = read_reg(bar0, 0x19)?;
    let mut reg10 = read_reg(bar0, 0x10)?;
    // The kernel acknowledges the latched common interrupts on every
    // service pass. Clear just the audio bit (W1C) before evaluating
    // the state.
    if (reg10 & IT6805_COMMON_IRQ_AUDIO) != 0 {
        write_reg(bar0, 0x10, IT6805_COMMON_IRQ_AUDIO)?;
        reg10 &= !IT6805_COMMON_IRQ_AUDIO;
        pr_info!("IT6805 audio: cleared latched audio IRQ");
    }
    let regb1 = read_reg(bar0, 0xb1)?;

    let ready = reg19 != 0xff
        && (reg19 & bit(7) as u8) != 0
        && (regb1 & bit(7) as u8) != 0
        && (reg10 & IT6805_COMMON_IRQ_AUDIO) == 0;
    if !ready {
        if !st.audio.ready_wait_reported {
            pr_info!(
                "IT6805 audio: readiness pending (0xb9=0x{:02x} 0x19=0x{:02x} 0x10=0x{:02x} 0xb1=0x{:02x})",
                regb9,
                reg19,
                reg10,
                regb1
            );
            st.audio.ready_wait_reported = true;
        }
        st.audio.request_delay_polls = IT6805_AUDIO_REQUEST_DELAY_POLLS;
        return Ok(());
    }

    start_audio_output(st, bar0)
}

fn refresh_audio_format(st: &mut It6805State, bar0: Bar0) -> Result<(), i32> {
    let (b0, b1, b2) = read_audio_format(st, bar0)?;
    update_bits(
        bar0,
        0x8c,
        bit(3) as u8,
        if (b2 & bit(1) as u8) != 0 {
            bit(3) as u8
        } else {
            0
        },
    )?;

    st.audio.format_b0 = b0 & 0xf0;
    st.audio.format_b1 = b1;
    st.audio.format_b2 = b2 & bit(1) as u8;
    st.audio.non_pcm = (b0 & bit(6) as u8) != 0;
    st.audio.channel_count = audio_channel_count(b0, b1, st.audio.channel_count);
    st.audio.format_valid = true;
    st.audio.measurement_refresh_pending = false;
    Ok(())
}

fn restart_audio(st: &mut It6805State, bar0: Bar0) -> Result<(), i32> {
    clear_audio_output(st, bar0)?;
    st.audio = AudioRuntime::default();
    st.audio.state = AudioState::Request;
    Ok(())
}

fn monitor_audio(st: &mut It6805State, bar0: Bar0) -> Result<(), i32> {
    if st.audio.monitor_delay_polls != 0 {
        st.audio.monitor_delay_polls -= 1;
        return Ok(());
    }
    st.audio.monitor_delay_polls = IT6805_AUDIO_MONITOR_DELAY_POLLS;

    if st.audio.measurement_refresh_pending {
        return refresh_audio_format(st, bar0);
    }

    let (n, cts) = read_audio_clock(st, bar0)?;
    let (b0, b1, b2) = read_audio_format(st, bar0)?;

    let mut mismatch = (b0 & 0xf0) != st.audio.format_b0
        || b1 != st.audio.format_b1
        || (b2 & bit(1) as u8) != st.audio.format_b2
        || audio_delta(n, st.audio.n) > IT6805_AUDIO_N_TOLERANCE;
    if !mismatch {
        if let Ok(bridge_rate_hz) = bridge_audio_rate(bar0) {
            mismatch = audio_rate_code(bridge_rate_hz / 1000) != st.audio.selected_rate_code;
        }
    }
    if !mismatch {
        st.audio.cts = cts;
        return Ok(());
    }

    // Source format changed: drop the old stream and request again.
    restart_audio(st, bar0)
}

fn handle_audio_change(st: &mut It6805State, bar0: Bar0) -> Result<(), i32> {
    if !st.audio.change_pending {
        return Ok(());
    }
    if st.audio.state != AudioState::On {
        st.audio.change_pending = false;
        return Ok(());
    }

    let (n, cts) = read_audio_clock(st, bar0)?;
    if audio_delta(n, st.audio.n) > IT6805_AUDIO_N_TOLERANCE {
        return restart_audio(st, bar0);
    }

    st.audio.n = n;
    st.audio.cts = cts;
    st.audio.change_pending = false;
    Ok(())
}

fn service_audio(st: &mut It6805State, bar0: Bar0) -> Result<(), i32> {
    if !st.audio_path_enabled {
        return Ok(());
    }

    match st.audio.state {
        AudioState::Off => Ok(()),
        AudioState::Request => {
            let ret = (|| -> Result<(), i32> {
                set_bank_locked(st, bar0, IT6805_BANK_0)?;
                update_bits(bar0, 0x8c, bit(4) as u8, bit(4) as u8)?;
                update_bits(bar0, 0x8c, bit(4) as u8, 0)
            })();
            if let Err(e) = ret {
                // C ignores both cleanup results on this path.
                let _ = set_bank_locked(st, bar0, IT6805_BANK_0);
                let _ = update_bits(bar0, 0x8c, bit(4) as u8, 0);
                return Err(e);
            }
            st.audio.format_b0 = 0;
            st.audio.format_b1 = 0;
            st.audio.format_b2 = 0;
            st.audio.format_valid = false;
            st.audio.measurement_refresh_pending = true;
            st.audio.ready_wait_reported = false;
            st.audio.state = AudioState::WaitReady;
            st.audio.request_delay_polls = IT6805_AUDIO_REQUEST_DELAY_POLLS;
            Ok(())
        }
        AudioState::WaitReady => {
            if st.audio.request_delay_polls != 0 {
                st.audio.request_delay_polls -= 1;
                return Ok(());
            }
            probe_audio_ready(st, bar0)
        }
        AudioState::On => {
            let ret = handle_audio_change(st, bar0);
            if ret.is_err() || st.audio.state != AudioState::On {
                return ret;
            }
            monitor_audio(st, bar0)
        }
    }
}

fn nominal_audio_rate(st: &It6805State) -> u32 {
    match st.audio.selected_rate_code {
        0x03 => 32000,
        0x00 => 44100,
        0x02 => 48000,
        _ => st.audio.sample_rate_hz,
    }
}

fn snapshot_audio_format(st: &It6805State, format: &mut AudioFormat) {
    *format = AudioFormat::default();
    if st.audio.state != AudioState::On
        || !st.audio.format_valid
        || !st.audio.output_enabled
        || st.audio.sample_rate_hz == 0
    {
        return;
    }

    format.rate_hz = nominal_audio_rate(st);
    format.channels = st.audio.channel_count;
    format.sample_bits = if (st.audio.format_b2 & bit(1) as u8) != 0 {
        24
    } else {
        16
    };
    format.channel_allocation = st.audio.format_b1 & 0x3f;
    format.transport = st.audio.format_b0 >> 4;
    format.non_pcm = st.audio.non_pcm;
    format.valid = true;
}

/// Port of `gc573_user_it6805_audio_poll`.
pub fn audio_poll(bar0: Bar0, format: &mut AudioFormat) -> Result<(), i32> {
    let st = &mut state();
    *format = AudioFormat::default();
    if let Err(ret) = service_audio(st, bar0) {
        if ret != -libc::EAGAIN {
            return Err(ret);
        }
    }
    snapshot_audio_format(st, format);
    Ok(())
}

fn audio_disable_locked(st: &mut It6805State, bar0: Bar0) -> Result<(), i32> {
    st.audio_path_enabled = false;
    st.audio = AudioRuntime::default();
    st.audio.state = AudioState::Off;
    clear_audio_output(st, bar0)
}

/// Port of `gc573_user_it6805_audio_disable`.
pub fn audio_disable(bar0: Bar0) -> Result<(), i32> {
    audio_disable_locked(&mut state(), bar0)
}

// ---------------------------------------------------------------------------
// Unit tests for the pure helpers (hardware-free)
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vic_frame_rate_table() {
        assert_eq!(vic_frame_rate(1), 60);
        assert_eq!(vic_frame_rate(16), 60);
        assert_eq!(vic_frame_rate(17), 50);
        assert_eq!(vic_frame_rate(31), 50);
        assert_eq!(vic_frame_rate(32), 24);
        assert_eq!(vic_frame_rate(33), 25);
        assert_eq!(vic_frame_rate(34), 30);
        assert_eq!(vic_frame_rate(39), 50);
        assert_eq!(vic_frame_rate(40), 60);
        assert_eq!(vic_frame_rate(41), 100);
        assert_eq!(vic_frame_rate(46), 120);
        assert_eq!(vic_frame_rate(47), 120);
        assert_eq!(vic_frame_rate(63), 120);
        assert_eq!(vic_frame_rate(64), 100);
        assert_eq!(vic_frame_rate(93), 24);
        assert_eq!(vic_frame_rate(107), 60);
        assert_eq!(vic_frame_rate(0), 0);
        assert_eq!(vic_frame_rate(255), 0);
    }

    #[test]
    fn normalize_standard_rates() {
        // Exact standard rates pass through the rescale fast path.
        assert_eq!(normalize_frame_rate(6000, 148500), 60);
        assert_eq!(normalize_frame_rate(2400, 74250), 24);
        assert_eq!(normalize_frame_rate(12000, 297000), 120);
        assert_eq!(normalize_frame_rate(0, 148500), 0);
        // 59.94 Hz measured as 5994 x100 Hz at 148.35 MHz stays 60.
        assert_eq!(normalize_frame_rate(5994, 148352), 60);
        // 59.72 Hz retro-scaler mode must not round up to 60.
        let r = normalize_frame_rate(5972, 148500);
        assert!(r == 59 || r == 60, "got {}", r);
    }

    #[test]
    fn rescale_1440p120_overread() {
        // The motivating case from the C comment: 1440p120 arrives as
        // ~100 fps at ~413 MHz; 483.4 MHz is the CVT-RB clock, so the
        // rescale must pick 120 over 100.
        let mut rate = 0u8;
        assert!(rescale_frame_rate(100, 413000, &mut rate));
        assert_eq!(rate, 120);
        // A rate that is already a standard step is left alone.
        let mut rate = 0u8;
        assert!(rescale_frame_rate(60, 148500, &mut rate));
        assert_eq!(rate, 60);
        // Zero inputs never rescale.
        let mut rate = 7u8;
        assert!(!rescale_frame_rate(0, 148500, &mut rate));
        assert!(!rescale_frame_rate(100, 0, &mut rate));
    }

    #[test]
    fn frame_rate_x100_rounding() {
        // 148500 kHz / (2200*1125) = 60.0 Hz exactly.
        assert_eq!(frame_rate_x100(148500, 2200, 1125), 6000);
        // 74.25 MHz / (1980*750) = 50.0 Hz.
        assert_eq!(frame_rate_x100(74250, 1980, 750), 5000);
        assert_eq!(frame_rate_x100(0, 2200, 1125), 0);
        assert_eq!(frame_rate_x100(148500, 0, 1125), 0);
    }

    #[test]
    fn pclk_trimmed_mean() {
        // Uniform counts: mean is exact regardless of trim.
        let mut counts = [100u16; 16];
        assert_eq!(
            pclk_trimmed_mean_khz(&mut counts, 16, 27000),
            27000 * 0x200 / 100
        );
        // Outliers are trimmed: 12.5% low + 12.5% high dropped.
        let mut counts = [100u16; 16];
        counts[0] = 1;
        counts[15] = 60000;
        let v = pclk_trimmed_mean_khz(&mut counts, 16, 27000);
        assert_eq!(v, 27000 * 0x200 / 100);
        // Fewer than 8 samples: no trim.
        let mut counts = [100u16, 200, 300, 400];
        let sum: u32 = 100 + 200 + 300 + 400;
        assert_eq!(
            pclk_trimmed_mean_khz(&mut counts, 4, 27000),
            (27000u64 * 0x200 * 4 / sum as u64) as u32
        );
        assert_eq!(pclk_trimmed_mean_khz(&mut counts, 0, 27000), 0);
        let mut zeros = [0u16; 8];
        assert_eq!(pclk_trimmed_mean_khz(&mut zeros, 8, 27000), 0);
    }

    #[test]
    fn audio_rate_code_ranges() {
        assert_eq!(audio_rate_code(32), 0x03);
        assert_eq!(audio_rate_code(44), 0x00);
        assert_eq!(audio_rate_code(48), 0x02);
        assert_eq!(audio_rate_code(88), 0x08);
        assert_eq!(audio_rate_code(96), 0x0a);
        assert_eq!(audio_rate_code(176), 0x0c);
        assert_eq!(audio_rate_code(192), 0x0e);
        assert_eq!(audio_rate_code(1000), 0x35); // out of range -> 1024 kHz code
        assert_eq!(audio_rate_code(0), 0x35);
        assert_eq!(audio_rate_code(60), 0x0b);
        assert_eq!(audio_rate_code(150), 0x2b);
    }

    #[test]
    fn audio_channel_count_table() {
        // Non-PCM forces 2 channels.
        assert_eq!(audio_channel_count(0x40, 0x00, 8), 2);
        assert_eq!(audio_channel_count(0x00, 0x01, 8), 2);
        assert_eq!(audio_channel_count(0x00, 0x03, 8), 4);
        assert_eq!(audio_channel_count(0x00, 0x07, 8), 6);
        assert_eq!(audio_channel_count(0x00, 0x0f, 8), 8);
        assert_eq!(audio_channel_count(0x00, 0x1f, 8), 10);
        assert_eq!(audio_channel_count(0x00, 0x3f, 8), 12);
        // Unknown allocation keeps the previous stable count.
        assert_eq!(audio_channel_count(0x00, 0x00, 8), 8);
        assert_eq!(audio_channel_count(0x00, 0x02, 6), 6);
    }

    #[test]
    fn high_bandwidth_selection() {
        let mut sig = VideoSignal {
            width: 1920,
            pixel_clock_khz: 148500,
            colorspace: GC573_USER_COLORSPACE_RGB,
            ..Default::default()
        };
        assert!(!use_high_bandwidth(&sig));
        sig.width = 1921;
        assert!(use_high_bandwidth(&sig));
        sig.width = 1920;
        sig.pixel_clock_khz = 150001;
        assert!(use_high_bandwidth(&sig));
        // YCbCr 4:2:0 never uses the high-bandwidth path.
        sig.colorspace = GC573_USER_COLORSPACE_YCBCR420;
        sig.width = 3840;
        assert!(!use_high_bandwidth(&sig));
    }

    #[test]
    fn audio_delta_symmetry() {
        assert_eq!(audio_delta(100, 132), 32);
        assert_eq!(audio_delta(132, 100), 32);
        assert_eq!(audio_delta(5, 5), 0);
    }
}
