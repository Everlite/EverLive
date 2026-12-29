// SPDX-License-Identifier: GPL-2.0-only
//! Userspace IT6664 HDMI splitter bring-up for GC573.
//!
//! Faithful port of `tools/opengc573-userd/src/gc573_user_it6664.c`
//! (exp/native-framegen): switch reset and internal map unlock, reference
//! clock calibration from SIPROM, RX CAOF calibration and RX register setup,
//! TX path reset and switch routing, upstream EDID publication and
//! source-facing HPD, TX1 power-on / AFE calibration once the RX locks, the
//! optional TX2 (HDMI OUT) passthrough arm/enable logic, and the SCDC
//! scrambling setup.
//!
//! Signal routing: source -> IT6664 RX port 0 -> TX port 1 -> IT6805 port 0
//! (capture) and -> TX port 2 -> HDMI passthrough.
//!
//! Like the it6805 port, the C file-scope globals are collected in
//! [`It6664State`] behind one mutex; internal functions take
//! `&mut It6664State` and the public entry points lock once and delegate.
//! Note: unlike the IT6805, the IT6664 RX bank register is written before
//! every RX access in C (no bank cache), so no bank state lives here; the
//! `apply_rx_bank_updates` helper keeps its bank in a local like C does.

use std::sync::{Mutex, MutexGuard};

use everlive_core::compat::{bit, msleep, usleep, usleep_range};
use everlive_core::Bar0;

use crate::edid;
use crate::hw;
use crate::i2c::{self, GC573_I2C_BUS_PRIMARY};

pub const IT6664_SWITCH_ADDR: u16 = 0x2c;
pub const IT6664_RX_ADDR: u16 = 0x38;
pub const IT6664_EDID_ADDR: u16 = 0x6c;
pub const IT6664_TX_COMMON_ADDR: u16 = 0x4b;
pub const IT6664_TX0_ADDR: u16 = 0x34;
pub const IT6664_TX1_ADDR: u16 = 0x35;
pub const IT6664_TX2_ADDR: u16 = 0x36;
pub const IT6664_TX3_ADDR: u16 = 0x37;

const IT6664_SW_REG_BANK: u8 = 0x0f;
const IT6664_RX_REG_BANK: u8 = 0x0f;
const IT6664_RX_REG_CAOF_STATUS: u8 = 0x08;
const IT6664_RX_REG_STATUS: u8 = 0x13;
const IT6664_RX_REG_STATUS_14: u8 = 0x14;
const IT6664_RX_REG_SCDT: u8 = 0x19;
const IT6664_RX_REG_EDID_ENABLE: u8 = 0x34;
const IT6664_RX_REG_EDID_ADDR_HI: u8 = 0xc6;
const IT6664_RX_REG_EDID_ADDR_LO: u8 = 0xc7;
const IT6664_RX_REG_EDID_PORT: u8 = 0xc8;
const IT6664_RX_REG_EDID_CHECKSUM0: u8 = 0xc9;
const IT6664_RX_REG_EDID_CHECKSUM1: u8 = 0xca;

const IT6664_RX_BANK_0: u8 = 0x00;
const IT6664_RX_BANK_2: u8 = 0x02;
const IT6664_RX_BANK_3: u8 = 0x03;

const IT6664_TX_REG_STATUS: u8 = 0x03;
const IT6664_TX_REG_IRQ_BASE: u8 = 0x10;
const IT6664_TX_REG_DDC_ENABLE: u8 = 0x28;
const IT6664_TX_REG_DDC_SLAVE: u8 = 0x29;
const IT6664_TX_REG_DDC_OFFSET: u8 = 0x2a;
const IT6664_TX_REG_DDC_COUNT: u8 = 0x2b;
const IT6664_TX_REG_DDC_HEADER: u8 = 0x2c;
const IT6664_TX_REG_DDC_COMMAND: u8 = 0x2e;
const IT6664_TX_REG_DDC_STATUS: u8 = 0x2f;
const IT6664_TX_REG_DDC_FIFO: u8 = 0x30;
const IT6664_TX_SCDC_SLAVE: u8 = 0xa8;
const IT6664_TX_SCDC_VERSION: u8 = 0x02;
const IT6664_TX_SCDC_TMDS_CONFIG: u8 = 0x20;
const IT6664_TX_SCDC_RETRIES: u32 = 11;

const IT6664_TX_COMMON_REG_TIMER_LO: u8 = 0x11;
const IT6664_TX_COMMON_REG_TIMER_HI: u8 = 0x12;
const IT6664_TX_COMMON_REG_TIMER_TOP: u8 = 0x13;
const IT6664_TX_COMMON_REG_50: u8 = 0x50;

const IT6664_EDID_BLOCK_SIZE: usize = 128;
const IT6664_EDID_SIZE: usize = 256;

const IT6664_HEAVY_INIT_DELAY_MS: u32 = 70 + 20 + 30;
const IT6664_RX_CAOF_POLL_COUNT: u32 = 0x1f;
const IT6664_RCLK_MIN_KHZ: u32 = 10000;
const IT6664_RCLK_MAX_KHZ: u32 = 34000;
const IT6664_RCLK_DEFAULT_KHZ: u32 = 22000;
const IT6664_TX_PCLK_SAMPLES: u32 = 10;
const IT6664_TX_PCLK_MAX_KHZ: u64 = 621000;

/// Port of `struct gc573_user_it6664_status`.
#[derive(Clone, Debug, Default)]
pub struct It6664Status {
    pub five_volt_present: bool,
    pub scdt_locked: bool,
    pub tx1_hpd: bool,
    pub tx2_hpd: bool,
    pub rx_status13: u8,
    pub rx_status14: u8,
    pub rx_scdt: u8,
    pub tx1_status: u8,
    pub tx2_status: u8,
}

/// All file-scope globals of the C translation unit.
pub struct It6664State {
    tx1_powered: bool,
    tx2_powered: bool,
    tx2_output_enabled: bool,
    tx2_error_reported: bool,
    tx2_hpd_last: bool,
    rx_locked: bool,
    rx_last_5v: bool,
    rclk_khz: u32,
    rx_color_depth: u8,
    tx1_pclk_khz: u32,
    tx2_pclk_khz: u32,
}

impl It6664State {
    const fn new() -> Self {
        It6664State {
            tx1_powered: false,
            tx2_powered: false,
            tx2_output_enabled: false,
            tx2_error_reported: false,
            tx2_hpd_last: false,
            rx_locked: false,
            rx_last_5v: false,
            rclk_khz: 0,
            rx_color_depth: 0,
            tx1_pclk_khz: 0,
            tx2_pclk_khz: 0,
        }
    }
}

static STATE: Mutex<It6664State> = Mutex::new(It6664State::new());

fn state() -> MutexGuard<'static, It6664State> {
    STATE.lock().unwrap_or_else(|e| e.into_inner())
}

// ---------------------------------------------------------------------------
// Low-level register access
// ---------------------------------------------------------------------------

fn raw_read(bar0: Bar0, addr: u16, reg: u8) -> Result<u8, i32> {
    let mut val = [0u8; 1];
    i2c::i2c_read(bar0, GC573_I2C_BUS_PRIMARY, addr, reg as u32, 1, &mut val)?;
    Ok(val[0])
}

fn raw_write(bar0: Bar0, addr: u16, reg: u8, val: u8) -> Result<(), i32> {
    i2c::i2c_write(bar0, GC573_I2C_BUS_PRIMARY, addr, reg as u32, 1, &[val])
}

fn update_bits(bar0: Bar0, addr: u16, reg: u8, mask: u8, val: u8) -> Result<(), i32> {
    let cur = raw_read(bar0, addr, reg)?;
    let new_val = (cur & !mask) | (val & mask);
    if new_val == cur {
        return Ok(());
    }
    raw_write(bar0, addr, reg, new_val)
}

fn sw_read(bar0: Bar0, reg: u8) -> Result<u8, i32> {
    raw_read(bar0, IT6664_SWITCH_ADDR, reg)
}

fn sw_write(bar0: Bar0, reg: u8, val: u8) -> Result<(), i32> {
    raw_write(bar0, IT6664_SWITCH_ADDR, reg, val)
}

fn sw_update(bar0: Bar0, reg: u8, mask: u8, val: u8) -> Result<(), i32> {
    update_bits(bar0, IT6664_SWITCH_ADDR, reg, mask, val)
}

fn sw_select_bank(bar0: Bar0, bank: u8) -> Result<(), i32> {
    sw_update(bar0, IT6664_SW_REG_BANK, 0x01, bank & 0x01)
}

fn rx_read(bar0: Bar0, bank: u8, reg: u8) -> Result<u8, i32> {
    raw_write(bar0, IT6664_RX_ADDR, IT6664_RX_REG_BANK, bank & 0x03)?;
    raw_read(bar0, IT6664_RX_ADDR, reg)
}

fn rx_write(bar0: Bar0, bank: u8, reg: u8, val: u8) -> Result<(), i32> {
    raw_write(bar0, IT6664_RX_ADDR, IT6664_RX_REG_BANK, bank & 0x03)?;
    raw_write(bar0, IT6664_RX_ADDR, reg, val)
}

fn rx_update(bar0: Bar0, bank: u8, reg: u8, mask: u8, val: u8) -> Result<(), i32> {
    let cur = rx_read(bar0, bank, reg)?;
    let new_val = (cur & !mask) | (val & mask);
    if new_val == cur {
        return Ok(());
    }
    rx_write(bar0, bank, reg, new_val)
}

fn tx_read(bar0: Bar0, addr: u16, reg: u8) -> Result<u8, i32> {
    raw_read(bar0, addr, reg)
}

fn tx_write(bar0: Bar0, addr: u16, reg: u8, val: u8) -> Result<(), i32> {
    raw_write(bar0, addr, reg, val)
}

fn tx_update(bar0: Bar0, addr: u16, reg: u8, mask: u8, val: u8) -> Result<(), i32> {
    update_bits(bar0, addr, reg, mask, val)
}

#[derive(Clone, Copy)]
struct RegUpdate {
    reg: u8,
    mask: u8,
    value: u8,
}

#[derive(Clone, Copy)]
struct SwSequence {
    reg: u8,
    value: u8,
}

fn apply_rx_bank_updates(bar0: Bar0, bank: &mut u8, updates: &[RegUpdate]) -> Result<(), i32> {
    for up in updates {
        if up.reg == IT6664_RX_REG_BANK {
            *bank = up.value & 0x03;
            raw_write(bar0, IT6664_RX_ADDR, IT6664_RX_REG_BANK, *bank)?;
        } else {
            rx_update(bar0, *bank, up.reg, up.mask, up.value)?;
        }
    }
    Ok(())
}

fn sw_write_sequence(bar0: Bar0, seq: &[SwSequence]) -> Result<(), i32> {
    for s in seq {
        sw_write(bar0, s.reg, s.value)?;
    }
    Ok(())
}

fn rx_write_sequence(bar0: Bar0, bank: u8, seq: &[SwSequence]) -> Result<(), i32> {
    for s in seq {
        rx_write(bar0, bank, s.reg, s.value)?;
    }
    Ok(())
}

#[rustfmt::skip]
const IT6664_SIPROM_SETUP: &[SwSequence] = &[
    SwSequence { reg: 0xff, value: 0xc3 },
    SwSequence { reg: 0xff, value: 0xa5 },
    SwSequence { reg: 0x0f, value: 0x00 },
    SwSequence { reg: 0x5f, value: 0x04 },
    SwSequence { reg: 0x5f, value: 0x05 },
    SwSequence { reg: 0x58, value: 0x12 },
    SwSequence { reg: 0x58, value: 0x02 },
    SwSequence { reg: 0x57, value: 0x01 },
    SwSequence { reg: 0x50, value: 0x00 },
    SwSequence { reg: 0x51, value: 0x00 },
    SwSequence { reg: 0x54, value: 0x04 },
];

#[rustfmt::skip]
const IT6664_SIPROM_CLEANUP: &[SwSequence] = &[
    SwSequence { reg: 0x5f, value: 0x00 },
    SwSequence { reg: 0x0f, value: 0x00 },
    SwSequence { reg: 0xff, value: 0xff },
];

#[rustfmt::skip]
const IT6664_POST_RCLK_SEQUENCE: &[SwSequence] = &[
    SwSequence { reg: 0x2c, value: 0x69 },
    SwSequence { reg: 0x2d, value: 0x6b },
    SwSequence { reg: 0x2e, value: 0x6d },
    SwSequence { reg: 0x2f, value: 0x6f },
];

#[rustfmt::skip]
const IT6664_RX_RESET_SEQUENCE: &[SwSequence] = &[
    SwSequence { reg: 0x22, value: 0x08 },
    SwSequence { reg: 0x23, value: 0x01 },
    SwSequence { reg: 0x22, value: 0x17 },
    SwSequence { reg: 0x24, value: 0xf8 },
    SwSequence { reg: 0x23, value: 0xa0 },
    SwSequence { reg: 0x22, value: 0x00 },
    SwSequence { reg: 0x24, value: 0x00 },
];

#[rustfmt::skip]
const IT6664_CAOF_PREFIX_UPDATES: &[RegUpdate] = &[
    RegUpdate { reg: IT6664_RX_REG_BANK, mask: 0x03, value: IT6664_RX_BANK_0 },
    RegUpdate { reg: 0x29, mask: 0x01, value: 0x01 },
    RegUpdate { reg: 0x2a, mask: 0x41, value: 0x41 },
    RegUpdate { reg: IT6664_RX_REG_BANK, mask: 0x03, value: IT6664_RX_BANK_3 },
    RegUpdate { reg: 0x3a, mask: 0x80, value: 0x00 },
    RegUpdate { reg: 0x3b, mask: 0xc0, value: 0x00 },
    RegUpdate { reg: 0xa0, mask: 0x80, value: 0x80 },
    RegUpdate { reg: 0xa1, mask: 0x80, value: 0x80 },
    RegUpdate { reg: 0xa2, mask: 0x80, value: 0x80 },
    RegUpdate { reg: 0xa7, mask: 0x10, value: 0x10 },
    RegUpdate { reg: 0x48, mask: 0x80, value: 0x80 },
    RegUpdate { reg: IT6664_RX_REG_BANK, mask: 0x03, value: IT6664_RX_BANK_0 },
    RegUpdate { reg: 0x2a, mask: 0x40, value: 0x00 },
    RegUpdate { reg: 0x24, mask: 0x04, value: 0x04 },
];

#[rustfmt::skip]
const IT6664_CAOF_ZERO_SEQUENCE: &[SwSequence] = &[
    SwSequence { reg: 0x25, value: 0x00 },
    SwSequence { reg: 0x26, value: 0x00 },
    SwSequence { reg: 0x27, value: 0x00 },
    SwSequence { reg: 0x28, value: 0x00 },
];

#[rustfmt::skip]
const IT6664_CAOF_PREFIX_TAIL: &[RegUpdate] = &[
    RegUpdate { reg: 0x3c, mask: 0x10, value: 0x00 },
    RegUpdate { reg: IT6664_RX_REG_BANK, mask: 0x03, value: IT6664_RX_BANK_3 },
    RegUpdate { reg: 0x3a, mask: 0x80, value: 0x80 },
    RegUpdate { reg: IT6664_RX_REG_BANK, mask: 0x03, value: IT6664_RX_BANK_0 },
];

#[rustfmt::skip]
const IT6664_CAOF_POST_UPDATES: &[RegUpdate] = &[
    RegUpdate { reg: 0x3a, mask: 0x80, value: 0x00 },
    RegUpdate { reg: 0xa0, mask: 0x80, value: 0x00 },
    RegUpdate { reg: 0xa1, mask: 0x80, value: 0x00 },
    RegUpdate { reg: 0xa2, mask: 0x80, value: 0x00 },
    RegUpdate { reg: IT6664_RX_REG_BANK, mask: 0x03, value: IT6664_RX_BANK_0 },
    RegUpdate { reg: IT6664_RX_REG_CAOF_STATUS, mask: 0x30, value: 0x30 },
    RegUpdate { reg: 0x29, mask: 0x01, value: 0x00 },
    RegUpdate { reg: 0x24, mask: 0x04, value: 0x00 },
    RegUpdate { reg: 0x3c, mask: 0x10, value: 0x10 },
    RegUpdate { reg: 0xce, mask: 0x20, value: 0x00 },
];

const IT6664_TX_IRQ_ENABLE: [u8; 6] = [0xc0, 0xff, 0xff, 0xff, 0xff, 0xff];

fn identity_valid(id: &[u8; 4]) -> bool {
    id[0] == 0x54 && id[1] == 0x49 && (id[2] == 0x63 || id[2] == 0x64) && id[3] == 0x66
}

// ---------------------------------------------------------------------------
// Pre-RCLK unlock and SIPROM reference-clock calibration
// ---------------------------------------------------------------------------

fn apply_pre_rclk(bar0: Bar0) -> Result<(), i32> {
    sw_write(bar0, 0x0a, 0x01)?;
    sw_write(bar0, 0x0a, 0x00)?;

    // Bank-1 RX latch right after switch reset.
    sw_select_bank(bar0, 1)?;
    sw_update(bar0, 0x73, 0x04, 0x04)?;
    // Bank-1 bit 7 lets the chip answer SCDC (scramble + 1/40 clock)
    // ahead of firmware. Reg 0x20 bits 6:3 are the matching flag.
    // 1440p120 is 483 MHz and the PS5 drops the link without this.
    sw_update(bar0, 0x1d, 0x80, 0x80)?;
    sw_update(bar0, 0x20, 0x78, 0x78)?;
    sw_select_bank(bar0, 0)?;

    sw_write(bar0, 0x10, 0x6e)?;
    sw_write(bar0, 0xf0, 0x71)?;
    sw_update(bar0, 0x0e, 0x07, 0x00)?;
    sw_update(bar0, 0x08, 0x0f, 0x0f)?;
    sw_write(bar0, 0xf0, 0x71)?;

    sw_write(bar0, 0xf1, 0x97)
}

fn siprom_set_address(bar0: Bar0, address: u16) -> Result<(), i32> {
    sw_write(bar0, 0x50, ((address >> 8) & 0x0f) as u8)?;
    sw_write(bar0, 0x51, (address & 0xff) as u8)?;
    sw_write(bar0, 0x54, 0x04)
}

fn read_siprom_pair(bar0: Bar0) -> Result<(u8, u8), i32> {
    let low = sw_read(bar0, 0x61)?;
    let high = sw_read(bar0, 0x62)?;
    Ok((low, high))
}

fn read_siprom(bar0: Bar0) -> Result<u32, i32> {
    let ret = read_siprom_body(bar0);

    // C cleanup semantics: on success the cleanup result replaces ret
    // (a cleanup failure fails the whole read); on error the original
    // error is kept and the cleanup result is discarded.
    let cleanup_ret = sw_write_sequence(bar0, IT6664_SIPROM_CLEANUP);
    match ret {
        Ok(v) => cleanup_ret.map(|_| v),
        Err(e) => Err(e),
    }
}

fn read_siprom_body(bar0: Bar0) -> Result<u32, i32> {
    sw_write_sequence(bar0, IT6664_SIPROM_SETUP)?;
    let (low0, high0) = read_siprom_pair(bar0)?;

    siprom_set_address(bar0, 0x0001)?;
    let (low1, high1) = read_siprom_pair(bar0)?;

    let word0 = ((high0 as u16) << 8) | low0 as u16;
    let word1 = ((high1 as u16) << 8) | low1 as u16;
    let address: u16 = if word0 == 0xffff && word1 == 0x0000 {
        0x04b0
    } else {
        0x00b0
    };

    siprom_set_address(bar0, address)?;
    let (low0, high0) = read_siprom_pair(bar0)?;

    siprom_set_address(bar0, address + 1)?;
    let (low1, high1) = read_siprom_pair(bar0)?;

    let mut raw = low0 as u32 | ((high0 as u32) << 8) | ((low1 as u32) << 16);
    if high1 > 0xbf {
        raw /= 100;
    }
    Ok(raw)
}

fn calibrate_rclk(st: &mut It6664State, bar0: Bar0) -> Result<(), i32> {
    let raw = read_siprom(bar0)?;

    let rclk_khz = if (IT6664_RCLK_MIN_KHZ..=IT6664_RCLK_MAX_KHZ).contains(&raw) {
        raw
    } else {
        IT6664_RCLK_DEFAULT_KHZ
    };

    let timer = rclk_khz * 10;
    tx_write(
        bar0,
        IT6664_TX_COMMON_ADDR,
        IT6664_TX_COMMON_REG_TIMER_LO,
        (timer & 0xff) as u8,
    )?;
    tx_write(
        bar0,
        IT6664_TX_COMMON_ADDR,
        IT6664_TX_COMMON_REG_TIMER_HI,
        ((timer >> 8) & 0xff) as u8,
    )?;
    tx_update(
        bar0,
        IT6664_TX_COMMON_ADDR,
        IT6664_TX_COMMON_REG_TIMER_TOP,
        0x03,
        ((timer >> 16) & 0x03) as u8,
    )?;

    let integer = ((rclk_khz / 1000) & 0x3f) as u8;
    sw_update(bar0, 0x1e, 0x3f, integer)?;
    let fraction = (((rclk_khz % 1000) * 0x100) / 1000) as u8;
    sw_write(bar0, 0x1f, fraction)?;

    tx_update(
        bar0,
        IT6664_TX_COMMON_ADDR,
        IT6664_TX_COMMON_REG_50,
        0x04,
        0x00,
    )?;
    for s in IT6664_POST_RCLK_SEQUENCE {
        tx_write(bar0, IT6664_TX_COMMON_ADDR, s.reg, s.value)?;
    }

    st.rclk_khz = rclk_khz;
    pr_info!(
        "IT6664 RCLK calibration: SIPROM raw {} kHz -> {} kHz",
        raw,
        rclk_khz
    );
    Ok(())
}

// ---------------------------------------------------------------------------
// RX reset / CAOF / register init
// ---------------------------------------------------------------------------

fn reset_rx(bar0: Bar0) -> Result<(), i32> {
    for (i, s) in IT6664_RX_RESET_SEQUENCE.iter().enumerate() {
        if i == 4 {
            usleep_range(10000, 11000);
        }
        rx_write(bar0, IT6664_RX_BANK_0, s.reg, s.value)?;
    }
    Ok(())
}

fn prepare_rx_caof(bar0: Bar0) -> Result<(), i32> {
    let mut bank = IT6664_RX_BANK_0;

    apply_rx_bank_updates(bar0, &mut bank, IT6664_CAOF_PREFIX_UPDATES)?;
    rx_write_sequence(bar0, bank, IT6664_CAOF_ZERO_SEQUENCE)?;
    apply_rx_bank_updates(bar0, &mut bank, IT6664_CAOF_PREFIX_TAIL)
}

fn caof_pulse(bar0: Bar0) -> Result<(), i32> {
    rx_update(bar0, IT6664_RX_BANK_0, 0x2a, 0x40, 0x40)?;
    rx_update(bar0, IT6664_RX_BANK_0, 0x2a, 0x40, 0x00)
}

fn wait_rx_caof(bar0: Bar0, final_status: &mut u8, polls: &mut u32) -> Result<(), i32> {
    let mut status: u8 = 0;
    let mut timed_out = true;

    for attempt in 0..IT6664_RX_CAOF_POLL_COUNT {
        status = rx_read(bar0, IT6664_RX_BANK_0, IT6664_RX_REG_CAOF_STATUS)?;
        *polls = attempt + 1;
        if (status & 0x30) != 0 {
            timed_out = false;
            break;
        }
        if attempt > 2 {
            caof_pulse(bar0)?;
        }
    }

    *final_status = status;
    if !timed_out {
        return Ok(());
    }

    pr_warn!("IT6664 RX CAOF timed out (status 0x{:02x})", status);
    rx_update(bar0, IT6664_RX_BANK_3, 0x3a, 0x80, 0x00)?;
    caof_pulse(bar0)
}

fn finish_rx_caof(bar0: Bar0, reg5a: &mut u8, reg59: &mut u8) -> Result<(), i32> {
    let mut bank = IT6664_RX_BANK_3;

    *reg5a = rx_read(bar0, IT6664_RX_BANK_3, 0x5a)?;
    *reg59 = rx_read(bar0, IT6664_RX_BANK_3, 0x59)?;

    apply_rx_bank_updates(bar0, &mut bank, IT6664_CAOF_POST_UPDATES)
}

fn initialize_rx_caof(bar0: Bar0) -> Result<(), i32> {
    let mut status: u8 = 0;
    let mut reg5a: u8 = 0;
    let mut reg59: u8 = 0;
    let mut polls: u32 = 0;

    reset_rx(bar0)?;
    prepare_rx_caof(bar0)?;
    wait_rx_caof(bar0, &mut status, &mut polls)?;
    finish_rx_caof(bar0, &mut reg5a, &mut reg59)?;

    pr_info!(
        "IT6664 RX CAOF: status 0x{:02x} polls={} post=0x{:02x}/0x{:02x}",
        status,
        polls,
        reg5a,
        reg59
    );
    Ok(())
}

fn initialize_rx_registers(bar0: Bar0) -> Result<(), i32> {
    rx_write(bar0, IT6664_RX_BANK_0, 0x56, 0xff)?;
    rx_write(bar0, IT6664_RX_BANK_0, 0x57, 0xff)?;
    rx_update(bar0, IT6664_RX_BANK_3, 0xa8, 0x08, 0x08)?;
    rx_update(bar0, IT6664_RX_BANK_3, 0xa7, 0x40, 0x40)?;
    rx_update(bar0, IT6664_RX_BANK_3, 0x26, 0x20, 0x00)?;
    rx_write(bar0, IT6664_RX_BANK_3, 0x27, 0x9f)?;
    rx_write(bar0, IT6664_RX_BANK_3, 0x28, 0x9f)?;
    rx_write(bar0, IT6664_RX_BANK_3, 0x29, 0x9f)?;

    rx_update(bar0, IT6664_RX_BANK_0, 0x28, 0x59, 0x59)?;
    rx_update(bar0, IT6664_RX_BANK_0, 0x2a, 0x01, 0x01)?;
    rx_update(bar0, IT6664_RX_BANK_0, 0x43, 0x02, 0x00)?;
    rx_update(bar0, IT6664_RX_BANK_0, 0x44, 0x3f, 0x19)?;
    rx_update(bar0, IT6664_RX_BANK_0, 0x3c, 0x01, 0x00)?;
    rx_write(bar0, IT6664_RX_BANK_0, 0x45, 0xdf)?;
    rx_update(bar0, IT6664_RX_BANK_0, 0x46, 0x3f, 0x15)?;
    rx_update(bar0, IT6664_RX_BANK_0, 0x47, 0xff, 0x88)?;
    rx_write(bar0, IT6664_RX_BANK_0, 0x49, 0xe1)?;
    rx_write(bar0, IT6664_RX_BANK_0, 0x23, 0xa0)?;
    rx_write(bar0, IT6664_RX_BANK_0, 0x53, 0x0f)?;
    rx_write(bar0, IT6664_RX_BANK_0, 0xe3, 0x04)?;
    rx_update(bar0, IT6664_RX_BANK_0, 0xce, 0x80, 0x00)?;
    rx_update(bar0, IT6664_RX_BANK_0, 0x3c, 0x20, 0x00)?;

    rx_update(bar0, IT6664_RX_BANK_3, 0xe3, 0x01, 0x01)?;
    rx_update(bar0, IT6664_RX_BANK_3, 0xe3, 0x06, 0x06)?;
    rx_write(bar0, IT6664_RX_BANK_3, 0xf0, 0xa0)?;

    rx_update(bar0, IT6664_RX_BANK_0, 0x28, 0x88, 0x88)?;
    rx_update(bar0, IT6664_RX_BANK_0, 0x3b, 0x20, 0x20)?;
    rx_write(bar0, IT6664_RX_BANK_0, 0x26, 0xff)?;
    rx_update(bar0, IT6664_RX_BANK_0, 0x42, 0x20, 0x00)
}

/// Official RXHDCP_OFF bits from the GC570D Windows trace: leave the
/// splitter receiver in cleartext mode so a source with HDCP disabled
/// stops sending Set AVMute. Without this the IT6805 stays muted and
/// every DMA frame is legal-range black.
fn set_rx_hdcp_off(bar0: Bar0) -> Result<(), i32> {
    sw_select_bank(bar0, 0)?;
    sw_update(bar0, 0x0a, 0x04, 0x04)?;
    rx_update(bar0, IT6664_RX_BANK_0, 0x23, 0x42, 0x42)?;
    sw_update(bar0, 0x0c, 0x04, 0x04)
}

fn rx_set_hpd(bar0: Bar0, high: bool) -> Result<(), i32> {
    if high {
        let value = rx_read(bar0, IT6664_RX_BANK_0, IT6664_RX_REG_STATUS)?;
        if (value & 0x01) == 0 {
            return Ok(());
        }
    }

    let value = rx_read(bar0, IT6664_RX_BANK_3, 0xab)?;
    if high && value != 0xca {
        rx_write(bar0, IT6664_RX_BANK_3, 0xab, 0xca)?;
    } else if !high && value == 0xca {
        rx_write(bar0, IT6664_RX_BANK_3, 0xab, 0x4a)?;
        rx_write(bar0, IT6664_RX_BANK_3, 0xab, 0x00)?;
        rx_write(bar0, IT6664_RX_BANK_3, 0xac, 0x00)?;
    }

    rx_write(bar0, IT6664_RX_BANK_0, 0x26, if high { 0x00 } else { 0xff })?;
    rx_write(bar0, IT6664_RX_BANK_0, 0x55, if high { 0xff } else { 0x00 })
}

fn quiesce_rx(bar0: Bar0) -> Result<(), i32> {
    rx_update(bar0, IT6664_RX_BANK_0, 0x53, 0xe0, 0x00)?;
    rx_update(bar0, IT6664_RX_BANK_0, 0x54, 0xff, 0x00)?;
    rx_update(bar0, IT6664_RX_BANK_0, 0x55, 0x07, 0x00)?;
    rx_update(bar0, IT6664_RX_BANK_0, 0x57, 0x0f, 0x00)?;
    rx_update(bar0, IT6664_RX_BANK_0, 0xc5, 0x10, 0x10)?;
    rx_update(bar0, IT6664_RX_BANK_0, 0xc5, 0x10, 0x00)?;

    sw_update(bar0, 0x0a, 0x04, 0x04)?;
    usleep_range(1000, 2000);
    sw_update(bar0, 0x0a, 0x04, 0x00)?;

    rx_set_hpd(bar0, false)?;

    rx_write(bar0, IT6664_RX_BANK_3, 0x27, 0x9f)?;
    rx_write(bar0, IT6664_RX_BANK_3, 0x28, 0x9f)?;
    rx_write(bar0, IT6664_RX_BANK_3, 0x29, 0x9f)?;
    rx_write(bar0, IT6664_RX_BANK_3, 0x20, 0x1b)?;
    rx_write(bar0, IT6664_RX_BANK_3, 0x21, 0x03)
}

fn initialize_rx_power_state(bar0: Bar0) -> Result<(), i32> {
    rx_write(bar0, IT6664_RX_BANK_3, 0xab, 0x4a)?;
    rx_write(bar0, IT6664_RX_BANK_3, 0xac, 0x40)?;
    quiesce_rx(bar0)
}

// ---------------------------------------------------------------------------
// TX path reset / switch routing
// ---------------------------------------------------------------------------

fn reset_tx_video_clock(bar0: Bar0, addr: u16) -> Result<(), i32> {
    tx_write(bar0, addr, 0x01, 0x06)?;
    tx_update(bar0, addr, 0x94, 0x01, 0x01)?;
    tx_update(bar0, addr, 0x94, 0x01, 0x00)?;
    tx_write(bar0, addr, 0x01, 0x04)?;
    tx_write(bar0, addr, 0x01, 0x00)
}

fn reset_tx_port(bar0: Bar0, addr: u16, port: u32) -> Result<(), i32> {
    reset_tx_video_clock(bar0, addr)?;
    tx_update(bar0, addr, 0x01, 0x20, 0x20)?;
    tx_update(bar0, addr, 0x01, 0x20, 0x00)?;
    sw_write(bar0, 0x0c, (0x10u32 << port) as u8)?;
    sw_write(bar0, 0x0c, 0x00)?;
    tx_update(bar0, addr, 0x18, 0x80, 0x00)?;
    tx_write(bar0, addr, 0x19, 0x00)?;
    tx_write(bar0, addr, 0x1a, 0x00)?;
    tx_write(bar0, addr, 0x1b, 0x00)?;
    tx_write(bar0, addr, 0x1c, 0x00)?;
    tx_update(bar0, addr, 0x35, 0x10, 0x10)?;
    tx_update(bar0, addr, 0x35, 0x10, 0x00)
}

fn initialize_tx_port(bar0: Bar0, addr: u16) -> Result<(), i32> {
    tx_update(bar0, addr, 0x08, 0x1c, 0x00)?;
    tx_update(bar0, addr, 0x02, 0x02, 0x02)?;
    tx_update(bar0, addr, 0x41, 0x01, 0x00)?;
    tx_update(bar0, addr, 0xc0, 0x01, 0x01)?;
    tx_update(bar0, addr, 0x34, 0xc0, 0x80)?;
    tx_update(bar0, addr, 0x35, 0x03, 0x00)?;
    tx_update(bar0, addr, 0x3a, 0xfc, 0x90)?;
    tx_update(bar0, addr, 0x93, 0xff, 0x40)?;
    tx_update(bar0, addr, 0x94, 0x3e, 0x26)?;
    tx_update(bar0, addr, 0xc0, 0x10, 0x10)?;
    tx_update(bar0, addr, 0xc1, 0x04, 0x00)?;
    tx_update(bar0, addr, 0xc3, 0x0f, 0x01)?;
    tx_update(bar0, addr, 0x18, 0x03, 0x03)?;
    tx_write(bar0, addr, 0x19, 0x07)?;
    tx_write(bar0, addr, 0x1a, 0x03)?;
    tx_write(bar0, addr, 0x1b, 0xff)?;
    tx_write(bar0, addr, 0x1c, 0x03)?;
    tx_write(bar0, addr, 0x88, 0x54)?;
    tx_write(bar0, addr, 0x8a, 0x00)?;
    tx_write(bar0, addr, 0x8b, 0x07)
}

fn reset_inactive_tx_paths(bar0: Bar0) -> Result<(), i32> {
    let status1 = tx_read(bar0, IT6664_TX1_ADDR, IT6664_TX_REG_STATUS)?;
    let status2 = tx_read(bar0, IT6664_TX2_ADDR, IT6664_TX_REG_STATUS)?;
    if ((status1 | status2) & 0x01) != 0 {
        return Ok(());
    }

    sw_update(bar0, 0x1a, 0x02, 0x00)?;
    sw_write(bar0, 0x19, 0x0f)?;
    sw_write(bar0, 0x1d, 0xaf)?;
    sw_write(bar0, 0x19, 0x3f)?;
    sw_write(bar0, 0x07, 0xff)?;
    sw_update(bar0, 0x1a, 0x02, 0x02)
}

fn power_down_tx_port(bar0: Bar0, port: u32) -> Result<(), i32> {
    const ADDR_MAP: [u16; 4] = [
        IT6664_TX0_ADDR,
        IT6664_TX1_ADDR,
        IT6664_TX2_ADDR,
        IT6664_TX3_ADDR,
    ];
    let addr = ADDR_MAP[port as usize];

    sw_update(bar0, 0x08, bit(port) as u8, 0x00)?;
    tx_update(bar0, addr, 0x18, 0xdc, 0x00)?;
    tx_update(bar0, addr, 0x19, 0x07, 0x00)?;
    tx_update(bar0, addr, 0x1a, 0xff, 0x00)?;
    tx_update(bar0, addr, 0x1b, 0xff, 0x00)?;
    tx_update(bar0, addr, 0x1c, 0xff, 0x00)?;
    tx_update(bar0, addr, 0x84, 0x60, 0x60)?;
    tx_update(bar0, addr, 0x86, 0x08, 0x00)?;
    tx_update(bar0, addr, 0x88, 0x03, 0x03)?;
    tx_update(bar0, addr, 0x01, 0x26, 0x26)?;
    sw_update(bar0, 0x0d, (0x03u32 << (port * 2)) as u8, 0x00)?;
    reset_inactive_tx_paths(bar0)?;
    reset_tx_port(bar0, addr, port)
}

fn initialize_tx_reset_path(bar0: Bar0) -> Result<(), i32> {
    rx_update(bar0, IT6664_RX_BANK_0, 0xc5, 0x01, 0x01)?;
    tx_write(bar0, IT6664_TX_COMMON_ADDR, 0x20, 0x02)?;
    tx_write(bar0, IT6664_TX_COMMON_ADDR, 0x20, 0x00)?;
    power_down_tx_port(bar0, 0)?;
    power_down_tx_port(bar0, 3)?;

    for port in 1..=2u32 {
        let addr = if port == 1 {
            IT6664_TX1_ADDR
        } else {
            IT6664_TX2_ADDR
        };

        tx_update(bar0, addr, 0xc1, 0x01, 0x01)?;
        tx_update(bar0, addr, 0x01, 0x01, 0x01)?;
        tx_update(bar0, addr, 0x01, 0x01, 0x00)?;
        initialize_tx_port(bar0, addr)?;
        reset_tx_port(bar0, addr, port)?;
        power_down_tx_port(bar0, port)?;
    }

    tx_update(bar0, IT6664_TX_COMMON_ADDR, 0x15, 0x08, 0x08)
}

fn configure_tx_switch(bar0: Bar0) -> Result<(), i32> {
    tx_write(bar0, IT6664_TX0_ADDR, 0x03, 0x03)?;
    tx_write(bar0, IT6664_TX0_ADDR, 0x84, 0x60)?;
    tx_write(bar0, IT6664_TX0_ADDR, 0x86, 0x00)?;
    tx_write(bar0, IT6664_TX0_ADDR, 0x88, 0x0b)?;

    tx_write(bar0, IT6664_TX3_ADDR, 0x84, 0x60)?;
    tx_write(bar0, IT6664_TX3_ADDR, 0x86, 0x00)?;
    tx_write(bar0, IT6664_TX3_ADDR, 0x88, 0x0b)?;

    sw_update(bar0, 0x08, 0x0f, 0x0f)?;
    sw_update(bar0, 0x0d, 0xff, 0x00)?;
    sw_update(bar0, 0x6b, 0x3c, 0x00)?;
    sw_update(bar0, 0x6c, 0x38, 0x20)?;
    sw_update(bar0, 0x18, 0x10, 0x10)?;

    sw_select_bank(bar0, 1)?;
    sw_update(bar0, 0x10, 0x49, 0x41)?;
    sw_update(bar0, 0x1d, 0x80, 0x80)?;
    sw_update(bar0, 0x20, 0x78, 0x78)?;
    sw_select_bank(bar0, 0)?;

    sw_update(bar0, 0x19, 0x3f, 0x0f)?;
    sw_write(bar0, 0x2b, 0xff)?;
    sw_write(bar0, 0x2d, 0x0f)?;
    sw_write(bar0, 0x2e, 0xff)?;
    sw_write(bar0, 0x30, 0x0f)?;
    sw_update(bar0, 0x6d, 0x30, 0x00)?;
    usleep_range(10000, 11000);

    const ADDR_MAP: [u16; 4] = [
        IT6664_TX0_ADDR,
        IT6664_TX1_ADDR,
        IT6664_TX2_ADDR,
        IT6664_TX3_ADDR,
    ];
    for addr in ADDR_MAP {
        tx_update(bar0, addr, 0x41, 0x01, 0x00)?;
        tx_update(bar0, addr, 0xc1, 0x01, 0x01)?;
        tx_update(bar0, addr, 0x88, 0x01, 0x01)?;
    }

    Ok(())
}

// ---------------------------------------------------------------------------
// TX pixel-clock measurement and AFE configuration
// ---------------------------------------------------------------------------

fn refresh_rx_color_depth(st: &mut It6664State, bar0: Bar0) -> Result<(), i32> {
    let value = rx_read(bar0, IT6664_RX_BANK_0, 0x98)?;
    st.rx_color_depth = value >> 4;
    Ok(())
}

fn measure_tx_pclk(st: &mut It6664State, bar0: Bar0, addr: u16) -> Result<u32, i32> {
    tx_update(bar0, addr, 0x07, 0x80, 0x80)?;
    usleep_range(1000, 2000);
    tx_update(bar0, addr, 0x07, 0x80, 0x00)?;
    let count_lo = tx_read(bar0, addr, 0x06)?;
    let count_hi = tx_read(bar0, addr, 0x07)?;

    let initial_count = (((count_hi as u32) & 0x0f) << 9) | ((count_lo as u32) << 1);
    let divider: u32 = if initial_count < 0x10 {
        7
    } else if initial_count < 0x20 {
        6
    } else if initial_count < 0x40 {
        5
    } else if initial_count < 0x80 {
        4
    } else if initial_count < 0x100 {
        3
    } else if initial_count < 0x200 {
        2
    } else if initial_count < 0x400 {
        1
    } else {
        0
    };

    let mut sample_sum: u32 = 0;
    for _ in 0..IT6664_TX_PCLK_SAMPLES {
        let selector = (divider << 4) as u8;

        tx_update(bar0, addr, 0x07, 0xf0, selector | 0x80)?;
        tx_update(bar0, addr, 0x07, 0xf0, selector)?;
        let count_lo = tx_read(bar0, addr, 0x06)?;
        let count_hi = tx_read(bar0, addr, 0x07)?;
        sample_sum += (((count_hi as u32) & 0x0f) << 9) | ((count_lo as u32) << 1);
    }

    let denominator = IT6664_TX_PCLK_SAMPLES << divider;
    let average_count = if sample_sum >= denominator {
        sample_sum / denominator
    } else {
        1
    };
    if st.rclk_khz == 0 {
        return Err(-libc::ERANGE);
    }
    let mut pclk: u64 = ((st.rclk_khz as u64) << 12) / average_count as u64;

    refresh_rx_color_depth(st, bar0)?;
    tx_update(bar0, addr, 0xaf, 0xc0, 0x00)?;
    if (st.rx_color_depth & 0x03) == 1 {
        pclk = pclk * 5 / 4;
    } else if (st.rx_color_depth & 0x03) == 2 {
        pclk = pclk * 3 / 2;
    }
    if pclk >= IT6664_TX_PCLK_MAX_KHZ {
        pclk = 0;
    }

    Ok(pclk as u32)
}

fn configure_tx_afe(bar0: Bar0, addr: u16, pclk_khz: u32) -> Result<(), i32> {
    let low_clock_value: u8 = if pclk_khz > 150000 { 0x09 } else { 0x03 };
    let reg84: u8 = if pclk_khz > 100000 { 0x04 } else { 0x03 };
    let reg88: u8 = if pclk_khz > 162000 { 0x04 } else { 0x00 };
    let reg87: u8;
    let reg89: u8;
    let reg8b: u8;

    if pclk_khz > 375000 {
        reg87 = 0x0e;
        reg89 = 0x25;
        reg8b = 0x0d;
    } else if pclk_khz > 310000 {
        reg87 = 0x0d;
        reg89 = 0x25;
        reg8b = 0x0b;
    } else {
        reg87 = low_clock_value;
        reg89 = if pclk_khz > 150000 { 0x21 } else { 0x80 };
        reg8b = low_clock_value;
    }

    // TX2 splits the same RX stream but drives its own PLL, and the kernel
    // clamps the port-2 AFE to the low-clock values regardless of the
    // measured frequency (gc573-it6664-tx.c).
    let (reg87, reg8b) = if addr == IT6664_TX2_ADDR {
        (low_clock_value, low_clock_value)
    } else {
        (reg87, reg8b)
    };

    tx_update(bar0, addr, 0x84, 0x07, reg84)?;
    tx_update(bar0, addr, 0x88, 0x04, reg88)?;
    tx_update(bar0, addr, 0x87, 0x1f, reg87)?;
    tx_update(bar0, addr, 0x89, 0xbf, reg89)?;
    tx_update(bar0, addr, 0x8a, 0x0f, 0x00)?;
    tx_update(bar0, addr, 0x8b, 0x0f, reg8b)
}

/// Power on one TX port (1 = IT6805 capture path, 2 = HDMI OUT passthrough).
fn power_on_tx_port(st: &mut It6664State, bar0: Bar0, port: u32) -> Result<(), i32> {
    if port != 1 && port != 2 {
        return Err(-libc::EINVAL);
    }
    let addr = if port == 1 {
        IT6664_TX1_ADDR
    } else {
        IT6664_TX2_ADDR
    };
    let power_bit: u8 = if port == 1 { 0x02 } else { 0x04 };

    sw_update(bar0, 0x08, power_bit, power_bit)?;
    tx_update(bar0, addr, 0xc1, 0xf0, 0x80)?;
    tx_update(bar0, addr, 0x84, 0xe0, 0x80)?;
    tx_update(bar0, addr, 0x86, 0x08, 0x08)?;
    tx_update(bar0, addr, 0x02, 0x01, 0x00)?;
    tx_update(bar0, addr, 0x19, 0x07, 0x07)?;

    // The AFE needs a live stream to measure against.
    if st.rx_locked {
        for (i, &v) in IT6664_TX_IRQ_ENABLE.iter().enumerate() {
            tx_write(bar0, addr, IT6664_TX_REG_IRQ_BASE + i as u8, v)?;
        }

        tx_write(bar0, addr, 0x01, 0x24)?;
        tx_write(bar0, addr, 0x01, 0x00)?;

        // TX2 splits the identical RX stream. Its own counter only sees
        // noise while the port is still unrouted (~25 MHz), which would
        // configure the AFE far too low and keep the video PLL from
        // locking. Reuse TX1's measurement; only fall back to the local
        // counter before TX1 has locked.
        let pclk_khz = if port == 1 || st.tx1_pclk_khz == 0 {
            measure_tx_pclk(st, bar0, addr)?
        } else {
            st.tx1_pclk_khz
        };
        if port == 1 {
            st.tx1_pclk_khz = pclk_khz;
        } else {
            st.tx2_pclk_khz = pclk_khz;
        }
        configure_tx_afe(bar0, addr, pclk_khz)?;
        msleep(100);
        reset_tx_video_clock(bar0, addr)?;
        tx_update(bar0, addr, 0x18, 0x80, 0x80)?;
        pr_info!(
            "IT6664 TX{} AFE configured for {} kHz (RX depth 0x{:02x})",
            port,
            pclk_khz,
            st.rx_color_depth
        );
    }

    if port == 1 {
        st.tx1_powered = true;
    } else {
        st.tx2_powered = true;
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Upstream EDID publication
// ---------------------------------------------------------------------------

fn write_upstream_edid(bar0: Bar0, edid: &[u8; IT6664_EDID_SIZE]) -> Result<(), i32> {
    // EDID write gate: open, program, always re-close. Mirrors the C
    // close_gate pattern: on success the gate-close result replaces ret.
    rx_update(
        bar0,
        IT6664_RX_BANK_0,
        IT6664_RX_REG_EDID_ENABLE,
        0x01,
        0x00,
    )?;

    let ret: i32 = match write_upstream_edid_body(bar0, edid) {
        Ok(()) => 0,
        Err(e) => e,
    };
    let gate_ret: i32 = match rx_update(
        bar0,
        IT6664_RX_BANK_0,
        IT6664_RX_REG_EDID_ENABLE,
        0x01,
        0x01,
    ) {
        Ok(()) => 0,
        Err(e) => e,
    };
    let ret = if ret >= 0 { gate_ret } else { ret };
    if ret < 0 {
        Err(ret)
    } else {
        Ok(())
    }
}

fn write_upstream_edid_body(bar0: Bar0, edid: &[u8; IT6664_EDID_SIZE]) -> Result<(), i32> {
    rx_write(bar0, IT6664_RX_BANK_0, IT6664_RX_REG_EDID_ADDR_HI, 0x00)?;
    rx_write(bar0, IT6664_RX_BANK_0, IT6664_RX_REG_EDID_ADDR_LO, 0x10)?;
    rx_write(bar0, IT6664_RX_BANK_0, IT6664_RX_REG_EDID_PORT, 0x00)?;
    rx_write(bar0, IT6664_RX_BANK_0, 0x4b, 0xd9)?;

    for (i, &byte) in edid[..IT6664_EDID_BLOCK_SIZE - 1].iter().enumerate() {
        raw_write(bar0, IT6664_EDID_ADDR, i as u8, byte)?;
    }
    rx_write(
        bar0,
        IT6664_RX_BANK_0,
        IT6664_RX_REG_EDID_CHECKSUM0,
        edid[IT6664_EDID_BLOCK_SIZE - 1],
    )?;

    for i in 0..IT6664_EDID_BLOCK_SIZE - 1 {
        raw_write(
            bar0,
            IT6664_EDID_ADDR,
            (IT6664_EDID_BLOCK_SIZE + i) as u8,
            edid[IT6664_EDID_BLOCK_SIZE + i],
        )?;
    }
    rx_write(
        bar0,
        IT6664_RX_BANK_0,
        IT6664_RX_REG_EDID_CHECKSUM1,
        edid[IT6664_EDID_SIZE - 1],
    )?;
    Ok(())
}

fn apply_upstream_edid(bar0: Bar0, edid: &[u8; IT6664_EDID_SIZE]) -> Result<(), i32> {
    write_upstream_edid(bar0, edid)?;

    sw_select_bank(bar0, 1)?;
    sw_update(bar0, 0x10, 0x40, 0x40)?;
    sw_select_bank(bar0, 0)?;

    rx_update(bar0, IT6664_RX_BANK_0, 0xc5, 0x01, 0x01)?;
    rx_set_hpd(bar0, false)?;
    quiesce_rx(bar0)?;
    msleep(500);
    rx_set_hpd(bar0, true)?;
    rx_update(bar0, IT6664_RX_BANK_0, 0xc5, 0x01, 0x00)?;
    rx_update(
        bar0,
        IT6664_RX_BANK_0,
        IT6664_RX_REG_EDID_ENABLE,
        0x01,
        0x01,
    )
}

fn verify_upstream_edid(bar0: Bar0, edid: &[u8; IT6664_EDID_SIZE]) -> Result<(), i32> {
    let mut mismatches: u32 = 0;

    for (i, &expected) in edid.iter().enumerate() {
        // Checksum bytes are generated by the splitter itself.
        if (i & (IT6664_EDID_BLOCK_SIZE - 1)) == IT6664_EDID_BLOCK_SIZE - 1 {
            continue;
        }
        let value = raw_read(bar0, IT6664_EDID_ADDR, i as u8)?;
        if value != expected {
            mismatches += 1;
        }
    }

    if mismatches != 0 {
        pr_err!("IT6664 upstream EDID mismatch: {} bytes", mismatches);
        return Err(-libc::EIO);
    }
    pr_info!(
        "IT6664 upstream EDID verified: {} bytes match.",
        IT6664_EDID_SIZE
    );
    Ok(())
}

// ---------------------------------------------------------------------------
// Public entry points
// ---------------------------------------------------------------------------

/// Port of `gc573_user_it6664_init`: unlock and initialize the splitter.
/// RX HPD is left low. Like C, only the TX/RX lock flags and the colour
/// depth are reset here; `rx_last_5v`, `rclk_khz` and the pclk caches keep
/// their previous values.
pub fn init(bar0: Bar0) -> Result<(), i32> {
    let mut st = state();
    init_locked(&mut st, bar0)
}

fn init_locked(st: &mut It6664State, bar0: Bar0) -> Result<(), i32> {
    st.tx1_powered = false;
    st.tx2_powered = false;
    st.tx2_output_enabled = false;
    st.tx2_error_reported = false;
    st.tx2_hpd_last = false;
    st.rx_locked = false;
    st.rx_color_depth = 0;

    pr_info!("Starting IT6664 userspace initialization...");

    let mut identity = [0u8; 4];
    for (i, byte) in identity.iter_mut().enumerate() {
        match sw_read(bar0, i as u8) {
            Ok(v) => *byte = v,
            Err(e) => {
                pr_err!("IT6664 identity read failed at reg {}: {}", i, e);
                return Err(e);
            }
        }
    }
    pr_info!(
        "IT6664 identity {:02x} {:02x} {:02x} {:02x}",
        identity[0],
        identity[1],
        identity[2],
        identity[3]
    );
    if !identity_valid(&identity) {
        pr_err!("Unexpected IT6664 identity!");
        return Err(-libc::ENODEV);
    }

    msleep(IT6664_HEAVY_INIT_DELAY_MS);

    if let Err(e) = apply_pre_rclk(bar0) {
        pr_err!("IT6664 pre-RCLK unlock failed: {}", e);
        return Err(e);
    }

    // Sub-maps are routed now; verify RX and TX-common access.
    let rx_reg08 = match rx_read(bar0, IT6664_RX_BANK_0, IT6664_RX_REG_CAOF_STATUS) {
        Ok(v) => v,
        Err(e) => {
            pr_err!("IT6664 RX map not reachable: {}", e);
            return Err(e);
        }
    };
    let tx_reg50 = match tx_read(bar0, IT6664_TX_COMMON_ADDR, IT6664_TX_COMMON_REG_50) {
        Ok(v) => v,
        Err(e) => {
            pr_err!("IT6664 TX-common map not reachable: {}", e);
            return Err(e);
        }
    };
    pr_info!(
        "IT6664 maps online (RX 0x08=0x{:02x}, TXCOM 0x50=0x{:02x})",
        rx_reg08,
        tx_reg50
    );

    if let Err(e) = calibrate_rclk(st, bar0) {
        pr_err!("IT6664 RCLK calibration failed: {}", e);
        return Err(e);
    }
    if let Err(e) = initialize_rx_caof(bar0) {
        pr_err!("IT6664 RX CAOF calibration failed: {}", e);
        return Err(e);
    }
    if let Err(e) = initialize_rx_registers(bar0) {
        pr_err!("IT6664 RX register init failed: {}", e);
        return Err(e);
    }
    if let Err(e) = initialize_rx_power_state(bar0) {
        pr_err!("IT6664 RX power state init failed: {}", e);
        return Err(e);
    }
    if let Err(e) = initialize_tx_reset_path(bar0) {
        pr_err!("IT6664 TX reset path failed: {}", e);
        return Err(e);
    }
    if let Err(e) = configure_tx_switch(bar0) {
        pr_err!("IT6664 TX switch setup failed: {}", e);
        return Err(e);
    }

    pr_info!("[✓] IT6664 initialization complete (RX HPD low).");
    Ok(())
}

/// Port of `gc573_user_it6664_enable_source`: power TX1 when the downstream
/// HPD is present, arm the optional TX2 passthrough, program the 256-byte
/// capture EDID into the upstream EDID RAM and raise the source-facing HPD.
/// Must be called after `it6805::init` so the IT6805 EDID RAM and its HPD
/// line are ready.
pub fn enable_source(bar0: Bar0) -> Result<(), i32> {
    let mut st = state();
    enable_source_locked(&mut st, bar0)
}

fn enable_source_locked(st: &mut It6664State, bar0: Bar0) -> Result<(), i32> {
    let edid = edid::edid_data();

    // The IT6805 HPD is ready. Release both TX HPD gates before sampling any
    // status: a gated port reports HPD = 0 and would be skipped, and both
    // downstream sinks need a moment to assert HPD after the gate goes high.
    hw::set_tx_hpd_gate(bar0, 1, true)?;
    hw::set_tx_hpd_gate(bar0, 2, true)?;
    msleep(50);

    let value = tx_read(bar0, IT6664_TX1_ADDR, IT6664_TX_REG_STATUS)?;
    let tx1_hpd = (value & 0x01) != 0;
    pr_info!("IT6664 TX1 status 0x{:02x} (HPD={})", value, tx1_hpd as u8);

    if tx1_hpd && !st.tx1_powered {
        power_on_tx_port(st, bar0, 1)?;
    }

    let value = tx_read(bar0, IT6664_TX2_ADDR, IT6664_TX_REG_STATUS)?;
    let tx2_hpd = (value & 0x01) != 0;
    // HDMI OUT is optional: never abort the source enable for it.
    if tx2_hpd && !st.tx2_powered {
        let _ = arm_tx2(st, bar0);
    }

    pr_info!(
        "Programming IT6664 upstream EDID ({} bytes)...",
        IT6664_EDID_SIZE
    );
    if let Err(e) = apply_upstream_edid(bar0, &edid) {
        pr_err!("IT6664 upstream EDID programming failed: {}", e);
        return Err(e);
    }
    verify_upstream_edid(bar0, &edid)?;

    set_rx_hdcp_off(bar0)?;
    rx_set_hpd(bar0, false)?;
    msleep(100);
    rx_set_hpd(bar0, true)?;

    let value = rx_read(bar0, IT6664_RX_BANK_0, IT6664_RX_REG_STATUS)?;
    st.rx_last_5v = (value & 0x01) != 0;
    pr_info!(
        "[✓] IT6664 source enabled, RX HDCP off (RX status 0x{:02x}, 5V={}).",
        value,
        value & 0x01
    );
    Ok(())
}

// ---------------------------------------------------------------------------
// SCDC (HDMI 2.0 scrambling) over the TX DDC engine
// ---------------------------------------------------------------------------

fn wait_tx_scdc(bar0: Bar0, addr: u16) -> Result<(), i32> {
    usleep_range(15000, 16000);
    let status = tx_read(bar0, addr, IT6664_TX_REG_DDC_STATUS)?;
    if (status & 0x80) != 0 {
        return Ok(());
    }

    usleep_range(15000, 16000);
    tx_read(bar0, addr, IT6664_TX_REG_DDC_STATUS)?;
    tx_read(bar0, addr, IT6664_TX_REG_DDC_STATUS)?;
    tx_read(bar0, addr, 0x12)?;
    tx_update(bar0, addr, 0x35, 0x10, 0x10)?;
    tx_update(bar0, addr, 0x35, 0x10, 0x00)?;
    tx_update(bar0, addr, IT6664_TX_REG_DDC_ENABLE, 0x01, 0x00)?;
    tx_update(bar0, addr, IT6664_TX_REG_DDC_ENABLE, 0x01, 0x01)?;
    tx_write(bar0, addr, IT6664_TX_REG_DDC_COMMAND, 0x0f)?;
    for _ in 0..0xc8 {
        let status = tx_read(bar0, addr, IT6664_TX_REG_DDC_STATUS)?;
        if (status & 0xb8) != 0 {
            break;
        }
        usleep_range(1000, 2000);
    }

    tx_write(bar0, addr, IT6664_TX_REG_DDC_COMMAND, 0x0f)?;
    for _ in 0..0xc8 {
        let status = tx_read(bar0, addr, IT6664_TX_REG_DDC_STATUS)?;
        if (status & 0xb8) != 0 {
            break;
        }
        usleep_range(1000, 2000);
    }

    // C quirk, verified against gc573_user_it6664.c: after the two poll
    // loops the function returns -EAGAIN unconditionally; only the first
    // `status & 0x80` check above can report success. Ported verbatim.
    Err(-libc::EAGAIN)
}

fn write_tx_scdc(bar0: Bar0, addr: u16, offset: u8, value: u8) -> Result<(), i32> {
    // C cleanup pattern: the DDC engine is always disabled afterwards; on
    // success the cleanup result replaces ret (`if (!ret) ret = cleanup_ret`).
    match write_tx_scdc_body(bar0, addr, offset, value) {
        Ok(()) => tx_update(bar0, addr, IT6664_TX_REG_DDC_ENABLE, 0x01, 0x00),
        Err(e) => {
            let _ = tx_update(bar0, addr, IT6664_TX_REG_DDC_ENABLE, 0x01, 0x00);
            Err(e)
        }
    }
}

fn write_tx_scdc_body(bar0: Bar0, addr: u16, offset: u8, value: u8) -> Result<(), i32> {
    let status = tx_read(bar0, addr, IT6664_TX_REG_STATUS)?;
    if (status & 0x01) == 0 {
        return Err(-libc::ENOLINK);
    }
    tx_update(bar0, addr, IT6664_TX_REG_DDC_ENABLE, 0x01, 0x00)?;
    tx_write(bar0, addr, IT6664_TX_REG_DDC_COMMAND, 0x09)?;
    tx_write(bar0, addr, IT6664_TX_REG_DDC_SLAVE, IT6664_TX_SCDC_SLAVE)?;
    tx_write(bar0, addr, IT6664_TX_REG_DDC_OFFSET, offset)?;
    tx_write(bar0, addr, IT6664_TX_REG_DDC_COUNT, 0x01)?;
    tx_update(bar0, addr, IT6664_TX_REG_DDC_HEADER, 0x03, 0x00)?;
    tx_write(bar0, addr, IT6664_TX_REG_DDC_FIFO, value)?;
    tx_write(bar0, addr, IT6664_TX_REG_DDC_COMMAND, 0x01)?;
    wait_tx_scdc(bar0, addr)
}

fn read_tx_scdc(bar0: Bar0, addr: u16, offset: u8) -> Result<u8, i32> {
    // Same cleanup pattern as write_tx_scdc. The C `if (!value) return
    // -EINVAL` guard is unrepresentable in Rust (reference is never null).
    match read_tx_scdc_body(bar0, addr, offset) {
        Ok(v) => match tx_update(bar0, addr, IT6664_TX_REG_DDC_ENABLE, 0x01, 0x00) {
            Ok(()) => Ok(v),
            Err(e) => Err(e),
        },
        Err(e) => {
            let _ = tx_update(bar0, addr, IT6664_TX_REG_DDC_ENABLE, 0x01, 0x00);
            Err(e)
        }
    }
}

fn read_tx_scdc_body(bar0: Bar0, addr: u16, offset: u8) -> Result<u8, i32> {
    let status = tx_read(bar0, addr, IT6664_TX_REG_STATUS)?;
    if (status & 0x01) == 0 {
        return Err(-libc::ENOLINK);
    }
    tx_update(bar0, addr, IT6664_TX_REG_DDC_ENABLE, 0x01, 0x00)?;
    tx_write(bar0, addr, IT6664_TX_REG_DDC_COMMAND, 0x09)?;
    tx_write(bar0, addr, IT6664_TX_REG_DDC_SLAVE, IT6664_TX_SCDC_SLAVE)?;
    tx_write(bar0, addr, IT6664_TX_REG_DDC_OFFSET, offset)?;
    tx_write(bar0, addr, IT6664_TX_REG_DDC_COUNT, 0x01)?;
    tx_update(bar0, addr, IT6664_TX_REG_DDC_HEADER, 0x03, 0x00)?;
    tx_write(bar0, addr, IT6664_TX_REG_DDC_COMMAND, 0x00)?;
    tx_update(bar0, addr, IT6664_TX_REG_DDC_ENABLE, 0x01, 0x01)?;
    wait_tx_scdc(bar0, addr)?;
    tx_read(bar0, addr, IT6664_TX_REG_DDC_FIFO)
}

fn setup_tx_scdc(bar0: Bar0, addr: u16) -> Result<(), i32> {
    let mut first_ret: i32 = 0;
    let mut read_ok = false;

    tx_update(bar0, addr, 0x83, 0x08, 0x08)?;
    tx_update(bar0, addr, 0xc0, 0x46, 0x46)?;
    msleep(50);
    tx_update(bar0, addr, 0x3a, 0x03, 0x00)?;

    if let Err(e) = write_tx_scdc(bar0, addr, IT6664_TX_SCDC_VERSION, 0x01) {
        if first_ret == 0 {
            first_ret = e;
        }
    }
    if let Err(e) = read_tx_scdc(bar0, addr, IT6664_TX_SCDC_VERSION) {
        if first_ret == 0 {
            first_ret = e;
        }
    }

    for _ in 0..IT6664_TX_SCDC_RETRIES {
        if let Err(e) = write_tx_scdc(bar0, addr, IT6664_TX_SCDC_TMDS_CONFIG, 0x03) {
            if first_ret == 0 {
                first_ret = e;
            }
        }
        let value = match read_tx_scdc(bar0, addr, IT6664_TX_SCDC_TMDS_CONFIG) {
            Ok(v) => {
                read_ok = true;
                v
            }
            Err(e) => {
                read_ok = false;
                if first_ret == 0 {
                    first_ret = e;
                }
                0
            }
        };

        let status = tx_read(bar0, addr, IT6664_TX_REG_STATUS)?;
        if (status & 0x01) == 0 {
            return Err(-libc::ENOLINK);
        }
        if read_ok && (value & 0x03) == 0x03 {
            return Ok(());
        }
    }

    // C: `return read_ok ? 0 : first_ret ? first_ret : -EAGAIN;`
    if read_ok {
        Ok(())
    } else if first_ret != 0 {
        Err(first_ret)
    } else {
        Err(-libc::EAGAIN)
    }
}

fn clear_tx_scdc(bar0: Bar0, addr: u16) -> Result<(), i32> {
    let mut config: u8 = 0;
    let mut first_ret: i32 = 0;

    for _ in 0..IT6664_TX_SCDC_RETRIES {
        if let Err(e) = write_tx_scdc(bar0, addr, IT6664_TX_SCDC_TMDS_CONFIG, 0x00) {
            if first_ret == 0 {
                first_ret = e;
            }
        }
        match read_tx_scdc(bar0, addr, IT6664_TX_SCDC_TMDS_CONFIG) {
            Ok(v) => {
                config = v;
                if (config & 0x03) == 0 {
                    break;
                }
            }
            Err(e) => {
                if first_ret == 0 {
                    first_ret = e;
                }
            }
        }
    }

    tx_update(bar0, addr, 0xc0, 0x02, 0x00)?;
    if (config & 0x03) != 0 {
        // C: `return first_ret ? first_ret : -EAGAIN;`
        return Err(if first_ret != 0 {
            first_ret
        } else {
            -libc::EAGAIN
        });
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// CSC routing and TX source selection
// ---------------------------------------------------------------------------

/// Same tables as `it6664_csc_rgb_to_ycbcr[]` in gc573-it6664-core.c.
#[rustfmt::skip]
const IT6664_CSC_RGB_TO_YCBCR: [[u8; 18]; 2] = [
    [0xb2, 0x04, 0x65, 0x02, 0xe9, 0x00, 0x93, 0x3c, 0x18,
     0x04, 0x55, 0x3f, 0x49, 0x3d, 0x9f, 0x3e, 0x18, 0x04],
    [0xb8, 0x05, 0xb4, 0x01, 0x94, 0x00, 0x4a, 0x3c, 0x17,
     0x04, 0x9f, 0x3f, 0xd9, 0x3c, 0x10, 0x3f, 0x17, 0x04],
];

fn write_bytes(bar0: Bar0, reg: u8, data: &[u8]) -> Result<(), i32> {
    // C: `for (i = 0; ret >= 0 && i < len; i++) ret = sw_write(reg + i, ...)`
    // with the u8 register arithmetic wrapping like the C integer promotion.
    let mut ret: i32 = 0;
    let mut i: usize = 0;
    while ret >= 0 && i < data.len() {
        ret = match sw_write(bar0, reg.wrapping_add(i as u8), data[i]) {
            Ok(()) => 0,
            Err(e) => e,
        };
        i += 1;
    }
    if ret < 0 {
        Err(ret)
    } else {
        Ok(())
    }
}

fn load_rgb_csc(bar0: Bar0, table: usize, high: bool) -> Result<(), i32> {
    const ZERO: [u8; 3] = [0x00, 0x00, 0x00];
    let offset_reg: u8 = if high { 0x88 } else { 0x70 };
    let matrix_reg: u8 = if high { 0x93 } else { 0x73 };

    write_bytes(bar0, offset_reg, &ZERO)?;
    write_bytes(bar0, matrix_reg, &IT6664_CSC_RGB_TO_YCBCR[table])
}

/// TX1 (the link into the IT6805) cannot carry deep colour directly; the
/// switch CSC repacks that stream and clears scrambling. `csc_route` is set
/// when the CSC route was taken (mirrors the C out-pointer).
fn select_tx1_source(
    st: &It6664State,
    bar0: Bar0,
    addr: u16,
    csc_route: &mut bool,
) -> Result<(), i32> {
    let deep_color = st.rx_color_depth & 0x03;

    *csc_route = false;
    if deep_color != 0 {
        let avi0 = rx_read(bar0, IT6664_RX_BANK_2, 0x15)?;
        let avi1 = rx_read(bar0, IT6664_RX_BANK_2, 0x16)?;
        let reg14 = rx_read(bar0, IT6664_RX_BANK_0, IT6664_RX_REG_STATUS_14)?;
        let colorspace = (avi0 >> 5) & 0x03;
        let table: usize = if (avi1 & 0xc0) == 0x80 { 1 } else { 0 };
        // RGB only. YCbCr deep colour needs the other matrix.
        if colorspace == 0 {
            if (reg14 & 0x80) != 0 {
                load_rgb_csc(bar0, table, true)?;
                load_rgb_csc(bar0, table, false)?;
                sw_write(bar0, 0x6b, 0x7a)?;
                sw_write(bar0, 0x6c, 0x10)?;
            } else {
                load_rgb_csc(bar0, table, false)?;
                sw_write(bar0, 0x6b, 0x4a)?;
                sw_write(bar0, 0x6c, 0x00)?;
            }
            sw_update(bar0, 0x6b, 0x42, 0x00)?;
            sw_update(bar0, 0x67, 0x02, 0x02)?;
            tx_update(
                bar0,
                addr,
                0xaf,
                0xc0,
                if deep_color == 1 { 0x40 } else { 0x80 },
            )?;
            tx_update(bar0, addr, 0xc1, 0xf0, 0x00)?;
            tx_update(bar0, addr, 0xc1, 0x04, 0x04)?;
            // Port 1 source field: CSC = 1.
            sw_update(bar0, 0x0d, 0x0c, 0x04)?;
            tx_update(bar0, addr, 0xad, 0x85, 0x85)?;
            tx_update(bar0, addr, 0xae, 0x07, 0x00)?;
            tx_update(bar0, addr, 0xae, 0xc0, 0x00)?;
            tx_update(bar0, addr, 0xa0, 0x30, 0x00)?;
            *csc_route = true;
            pr_info!(
                "IT6664 TX1 deep colour via CSC (depth 0x{:02x} status14=0x{:02x} table {})",
                st.rx_color_depth,
                reg14,
                table
            );
            return Ok(());
        }
    }

    if deep_color == 0 {
        tx_update(bar0, addr, 0xc1, 0xf0, 0x00)?;
    }
    tx_update(
        bar0,
        addr,
        0xc1,
        0x04,
        if deep_color != 0 { 0x04 } else { 0x00 },
    )?;
    sw_update(bar0, 0x0d, 0x0c, 0x00)?;
    tx_update(bar0, addr, 0xad, 0x81, 0x00)?;
    tx_update(bar0, addr, 0xa0, 0x30, 0x00)
}

/// TX2 drives the physical HDMI OUT connector and always takes the RX stream
/// directly: the CSC repack belongs to the capture path. Switch register 0x0d
/// carries one two-bit source field per TX port; port 2 uses bits 5:4.
fn select_tx2_source(st: &It6664State, bar0: Bar0) -> Result<(), i32> {
    let addr = IT6664_TX2_ADDR;
    let deep_color = st.rx_color_depth & 0x03;

    if deep_color == 0 {
        tx_update(bar0, addr, 0xc1, 0xf0, 0x00)?;
    }
    tx_update(
        bar0,
        addr,
        0xc1,
        0x04,
        if deep_color != 0 { 0x04 } else { 0x00 },
    )?;
    sw_update(bar0, 0x0d, 0x30, 0x00)?;
    tx_update(bar0, addr, 0xad, 0x81, 0x00)?;
    tx_update(bar0, addr, 0xa0, 0x30, 0x00)
}

fn select_tx_source(
    st: &It6664State,
    bar0: Bar0,
    port: u32,
    csc_route: &mut bool,
) -> Result<(), i32> {
    if port == 1 {
        return select_tx1_source(st, bar0, IT6664_TX1_ADDR, csc_route);
    }

    *csc_route = false;
    select_tx2_source(st, bar0)
}

// ---------------------------------------------------------------------------
// TX output enable
// ---------------------------------------------------------------------------

/// Kernel `it6664_reset_tx_hdcp()` when the source reports no HDCP. A TX port
/// with 0xc1 bit 0 left set makes the splitter emit Set AVMute toward its
/// sink, which then fills every frame with limited black.
fn clear_tx_hdcp(bar0: Bar0, addr: u16) -> Result<(), i32> {
    tx_update(bar0, addr, 0x91, 0x10, 0x00)?;
    tx_update(bar0, addr, 0xc1, 0x01, 0x00)?;
    tx_update(bar0, addr, 0xc2, 0x80, 0x00)
}

/// Program the TX protocol mode (reg 0xc0 bit 0: 1 = HDMI, 0 = DVI). Writes
/// only on a mismatch so it can run from the poll loop without disturbing a
/// live link. `changed` is set on a rewrite (mirrors the C out-pointer).
fn set_tx_hdmi_mode(
    bar0: Bar0,
    addr: u16,
    hdmi: bool,
    mut changed: Option<&mut bool>,
) -> Result<(), i32> {
    let want: u8 = if hdmi { 0x01 } else { 0x00 };

    if let Some(ch) = changed.as_mut() {
        **ch = false;
    }
    let cur = tx_read(bar0, addr, 0xc0)?;
    if (cur & 0x01) == want {
        return Ok(());
    }
    tx_update(bar0, addr, 0xc0, 0x01, want)?;
    if let Some(ch) = changed.as_mut() {
        **ch = true;
    }
    pr_info!(
        "IT6664 TX 0x{:02x} protocol mode -> {} (0xc0 0x{:02x})",
        addr,
        if want != 0 { "HDMI" } else { "DVI" },
        (cur & !0x01) | want
    );
    Ok(())
}

fn enable_tx_output(st: &mut It6664State, bar0: Bar0, port: u32) -> Result<(), i32> {
    if port != 1 && port != 2 {
        return Err(-libc::EINVAL);
    }
    let addr: u16 = if port == 1 {
        IT6664_TX1_ADDR
    } else {
        IT6664_TX2_ADDR
    };
    let pclk_khz: u32 = if port == 1 {
        st.tx1_pclk_khz
    } else {
        st.tx2_pclk_khz
    };
    let mut csc_route = false;
    // The CSC repack is 8-bit, so it does not scramble. A direct deep-colour
    // link still follows the 340 MHz TMDS rule.
    let mut first_scdc_ret: i32 = 0;

    // Follow the RX HDMI/DVI mode in the TX protocol control.
    let rx_status = rx_read(bar0, IT6664_RX_BANK_0, IT6664_RX_REG_STATUS)?;
    // TX1 mirrors the RX protocol (HDMI vs DVI). TX2 drives a physical HDMI
    // sink and is always driven in HDMI mode.
    set_tx_hdmi_mode(bar0, addr, port == 2 || (rx_status & 0x02) != 0, None)?;

    select_tx_source(st, bar0, port, &mut csc_route)?;
    let scrambling_required = !csc_route && pclk_khz >= 340000;

    tx_update(bar0, addr, 0x18, 0x0c, 0x0c)?;
    tx_write(bar0, addr, 0x85, 0x19)?;
    tx_update(bar0, addr, 0x1a, 0x0b, 0x0b)?;

    if scrambling_required {
        // Result intentionally unchecked here, exactly like C: it is only
        // logged at the end of the function.
        first_scdc_ret = match setup_tx_scdc(bar0, addr) {
            Ok(()) => 0,
            Err(e) => e,
        };
        msleep(100);
    } else {
        clear_tx_scdc(bar0, addr)?;
    }
    tx_update(bar0, addr, 0xc1, 0x08, 0x00)?;
    tx_update(bar0, addr, 0xc1, 0x08, 0x08)?;
    tx_update(bar0, addr, 0xc2, 0x80, 0x80)?;
    tx_update(bar0, addr, 0xc3, 0x30, 0x30)?;
    // Latch switch stream routing FIFO for the port
    // (Windows CSpliterITE6664::SetTXSource). Bit 2 for port 1, bit 3 for
    // port 2.
    let fifo_bit: u8 = if port == 1 { 0x04 } else { 0x08 };
    sw_update(bar0, 0x4e, 0x0f, fifo_bit)?;
    usleep_range(10000, 11000);
    sw_update(bar0, 0x4e, 0x0f, 0x00)?;

    // Open TX OE: clear bit 7 of 0x19 (AVMute/Disable) and bits 1:0 of 0x88.
    tx_update(bar0, addr, 0x19, 0x80, 0x00)?;
    tx_update(bar0, addr, 0x88, 0x03, 0x00)?;
    msleep(100);
    let second_scdc_ret: i32 = if scrambling_required {
        match setup_tx_scdc(bar0, addr) {
            Ok(()) => 0,
            Err(e) => e,
        }
    } else {
        match clear_tx_scdc(bar0, addr) {
            Ok(()) => 0,
            Err(e) => e,
        }
    };
    if !scrambling_required && second_scdc_ret < 0 {
        return Err(second_scdc_ret);
    }

    let mut status = tx_read(bar0, addr, IT6664_TX_REG_STATUS)?;
    if (status & 0x08) == 0 {
        // PLL not locked yet: re-latch the configured AFE clock once.
        reset_tx_video_clock(bar0, addr)?;
        tx_update(bar0, addr, 0xc1, 0xf0, 0x80)?;
        msleep(50);
        status = tx_read(bar0, addr, IT6664_TX_REG_STATUS)?;
    }

    tx_write(bar0, addr, 0x12, 0xff)?;
    clear_tx_hdcp(bar0, addr)?;

    // Bit 3 reports the video PLL lock (e.g. 0x9d = locked, 0x15 = unlocked).
    pr_info!(
        "IT6664 TX{} output enabled (status=0x{:02x} pclk={} kHz PLL={} SCDC={}/{}{})",
        port,
        status,
        pclk_khz,
        if (status & 0x08) != 0 {
            "locked"
        } else {
            "unlocked"
        },
        first_scdc_ret,
        second_scdc_ret,
        if scrambling_required {
            " scrambled"
        } else {
            ""
        }
    );
    if (status & 0x08) == 0 {
        pr_warn!(
            "IT6664 TX{} video PLL did not lock (status=0x{:02x}, pclk={} kHz)",
            port,
            status,
            pclk_khz
        );
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// TX2 (HDMI OUT passthrough) arm / enable
// ---------------------------------------------------------------------------

/// (Re-)assert the TX2 HPD gate (GPIO6). The legacy kernel driver does this
/// after every TX2 power-on. If the pin is found low it is logged, because a
/// gate that stays low keeps the HDMI OUT sink from ever seeing the link.
fn assert_tx2_gate(bar0: Bar0) -> Result<(), i32> {
    if let Ok(high) = hw::get_tx_hpd_gate(bar0, 2) {
        if !high {
            pr_warn!(
                "IT6664 TX2 HPD gate (GPIO{}) was low; re-asserting",
                hw::GC573_GPIO_TX2_HPD_GATE
            );
        }
    }
    hw::set_tx_hpd_gate(bar0, 2, true)
}

/// Log the HDMI OUT state on every transition. status / 0xc0 protocol mode /
/// 0x85 video-path value distinguish "PLL locked but output never enabled"
/// from "no sink" during field debugging.
fn log_tx2_state(st: &It6664State, bar0: Bar0, what: &str) {
    let status = match tx_read(bar0, IT6664_TX2_ADDR, IT6664_TX_REG_STATUS) {
        Ok(v) => v,
        Err(_) => return,
    };
    let mode = match tx_read(bar0, IT6664_TX2_ADDR, 0xc0) {
        Ok(v) => v,
        Err(_) => return,
    };
    let path = match tx_read(bar0, IT6664_TX2_ADDR, 0x85) {
        Ok(v) => v,
        Err(_) => return,
    };
    pr_info!(
        "IT6664 TX2 {}: status=0x{:02x} {} mode=0x{:02x} path=0x{:02x} powered={} enabled={} pclk={} kHz",
        what,
        status,
        if (status & 0x01) != 0 { "HPD" } else { "no-HPD" },
        mode,
        path,
        st.tx2_powered as u8,
        st.tx2_output_enabled as u8,
        st.tx2_pclk_khz
    );
}

/// Enable (unblank) the HDMI OUT transmitter. The splitter must transmit
/// continuously like a hardware distribution amplifier: several monitors only
/// assert HPD once they see a TMDS clock, so gating the unblank sequence on
/// HPD deadlocks. Returns -EAGAIN when the video PLL is not locked, so the
/// caller can fall back to a full power cycle.
fn enable_tx2_output(st: &mut It6664State, bar0: Bar0) -> Result<(), i32> {
    let _ = assert_tx2_gate(bar0);
    if let Err(e) = enable_tx_output(st, bar0, 2) {
        if !st.tx2_error_reported {
            pr_warn!("IT6664 TX2 output enable failed: {}", e);
            st.tx2_error_reported = true;
        }
        return Err(e);
    }

    let status = tx_read(bar0, IT6664_TX2_ADDR, IT6664_TX_REG_STATUS)?;
    if (status & 0x08) == 0 {
        // Video PLL did not lock: a full power-on is the only way out.
        if !st.tx2_error_reported {
            pr_warn!(
                "IT6664 TX2 PLL not locked after enable (status=0x{:02x})",
                status
            );
            st.tx2_error_reported = true;
        }
        return Err(-libc::EAGAIN);
    }

    st.tx2_output_enabled = true;
    st.tx2_error_reported = false;
    log_tx2_state(st, bar0, "output enabled");
    Ok(())
}

/// Arm the optional HDMI OUT port: power it, configure the AFE and unblank
/// the output stage so the transmitter runs for as long as the RX is locked.
/// A monitor that is absent, unplugged or misbehaving must never fail the
/// capture path, so callers ignore the result and failures are logged once
/// until the next HPD edge or RX re-lock.
fn arm_tx2(st: &mut It6664State, bar0: Bar0) -> Result<(), i32> {
    let tx2_status = tx_read(bar0, IT6664_TX2_ADDR, IT6664_TX_REG_STATUS)?;
    st.tx2_hpd_last = (tx2_status & 0x01) != 0;

    // Proceed when the port is cable-connected (HPD or cable detect) or
    // whenever the upstream RX is locked. Waiting for persistent HPD would
    // recreate the deadlock where the monitor never sees HDMI come alive.
    if (tx2_status & 0x11) == 0 && !st.rx_locked {
        return Ok(());
    }

    // Never disturb a running passthrough link.
    if st.tx2_powered && st.tx2_output_enabled {
        return Ok(());
    }

    // A warm port already runs its video PLL from TX1's clock. Re-powering
    // it would reset the TX video clock and blank TMDS, so only re-apply the
    // output stage.
    if st.tx2_powered {
        if !st.rx_locked {
            return Ok(());
        }
        return enable_tx2_output(st, bar0);
    }

    // TX2 mirrors TX1's pixel clock whenever it is already known.
    if st.tx1_pclk_khz != 0 {
        st.tx2_pclk_khz = st.tx1_pclk_khz;
    }

    if let Err(e) = power_on_tx_port(st, bar0, 2) {
        if !st.tx2_error_reported {
            pr_warn!("IT6664 TX2 power-on failed: {}; HDMI OUT stays off", e);
            st.tx2_error_reported = true;
        }
        return Err(e);
    }
    let _ = assert_tx2_gate(bar0);
    log_tx2_state(st, bar0, "port powered");

    // Without RX sync the AFE has no clock to lock onto.
    if !st.rx_locked {
        return Ok(());
    }

    enable_tx2_output(st, bar0)
}

// ---------------------------------------------------------------------------
// RX lock handling and public poll / relink / pulse
// ---------------------------------------------------------------------------

fn handle_rx_lock(st: &mut It6664State, bar0: Bar0) -> Result<(), i32> {
    rx_update(bar0, IT6664_RX_BANK_0, 0x40, 0x03, 0x00)?;
    // Tell the splitter that the capture receiver has sync (splitter SCDT
    // GPIO, pin 3).
    hw::set_gpio(bar0, hw::GC573_GPIO_SPLITTER_SCDT, true, 0)?;
    sw_write(bar0, 0x0b, 0xff)?;
    sw_write(bar0, 0x0b, 0x00)?;
    sw_update(bar0, 0x4e, 0x0f, 0x0f)?;
    sw_update(bar0, 0x0c, 0x08, 0x08)?;
    sw_update(bar0, 0x0c, 0x08, 0x00)?;
    sw_update(bar0, 0x4e, 0x0f, 0x00)?;

    // The kernel powers the connected TX ports here, while RX SCDT is
    // asserted, so the TX AFE can measure the real pixel clock before the
    // downstream routing registers are latched.
    tx_read(bar0, IT6664_TX1_ADDR, IT6664_TX_REG_STATUS)?;
    // Clear the switch CSC gate before TX1 enable. The deep-colour route
    // sets bit 1 again; doing this afterwards would drop that route.
    sw_update(bar0, 0x67, 0x0f, 0x00)?;
    sw_write(bar0, 0x68, 0x00)?;

    // TX1 is the internal PCB trace connecting IT6664 directly to the IT6805
    // capture receiver. Unlike external HDMI OUT (TX2), TX1 is hardwired on
    // the board and MUST always be powered and enabled when RX is locked.
    // Never gate TX1 power or output on HPD, otherwise the two chips
    // deadlock.
    let _ = hw::set_tx_hpd_gate(bar0, 1, true);

    if let Err(e) = power_on_tx_port(st, bar0, 1) {
        pr_warn!("IT6664 TX1 power on failed: {}", e);
    }

    match enable_tx_output(st, bar0, 1) {
        Err(e) => pr_warn!("IT6664 TX1 output enable failed: {}", e),
        Ok(()) => pr_info!("IT6664 TX1 output enabled (capture link active)."),
    }

    // HDMI OUT passthrough is optional and must never fail capture.
    let _ = arm_tx2(st, bar0);

    set_rx_hdcp_off(bar0)?;

    let status14 = rx_read(bar0, IT6664_RX_BANK_0, IT6664_RX_REG_STATUS_14)?;
    rx_update(bar0, IT6664_RX_BANK_3, 0xa7, 0x40, (status14 & 0x01) << 6)?;

    pr_info!("IT6664 RX lock handled (status14=0x{:02x}).", status14);
    Ok(())
}

/// Port of `gc573_user_it6664_relink_outputs`: re-arm TX1 (capture) and TX2
/// (HDMI OUT) as after a fresh RX lock. No-op unless the RX is locked.
pub fn relink_outputs(bar0: Bar0) -> Result<(), i32> {
    let mut st = state();
    if !st.rx_locked {
        return Ok(());
    }
    // Same state reset as an RX sync loss, then the normal lock path.
    st.tx2_powered = false;
    st.tx2_output_enabled = false;
    st.tx2_error_reported = false;
    st.tx1_powered = false;
    st.tx1_pclk_khz = 0;
    handle_rx_lock(&mut st, bar0)
}

/// Port of `gc573_user_it6664_poll`: refresh splitter state and follow RX
/// lock. `status` is an optional snapshot out-pointer like in C.
pub fn poll(bar0: Bar0, status: Option<&mut It6664Status>) -> Result<(), i32> {
    let mut st = state();
    let mut local = It6664Status::default();
    let status = status.unwrap_or(&mut local);
    poll_locked(&mut st, bar0, status)
}

fn poll_locked(st: &mut It6664State, bar0: Bar0, status: &mut It6664Status) -> Result<(), i32> {
    *status = It6664Status::default();

    let value = rx_read(bar0, IT6664_RX_BANK_0, IT6664_RX_REG_STATUS)?;
    status.rx_status13 = value;
    status.five_volt_present = (value & 0x01) != 0;

    if status.five_volt_present && !st.rx_last_5v {
        st.rx_last_5v = true;
        pr_info!("IT6664 5V detected (console powered on / connected); pulsing RX HPD...");
        // HPD pulse results intentionally ignored, exactly like C.
        let _ = rx_set_hpd(bar0, false);
        msleep(120);
        let _ = rx_set_hpd(bar0, true);
    } else if !status.five_volt_present && st.rx_last_5v {
        st.rx_last_5v = false;
    }

    let value = rx_read(bar0, IT6664_RX_BANK_0, IT6664_RX_REG_STATUS_14)?;
    status.rx_status14 = value;

    let value = rx_read(bar0, IT6664_RX_BANK_0, IT6664_RX_REG_SCDT)?;
    status.rx_scdt = value;
    status.scdt_locked = (value & 0x80) != 0;

    let value = tx_read(bar0, IT6664_TX1_ADDR, IT6664_TX_REG_STATUS)?;
    status.tx1_status = value;
    status.tx1_hpd = (value & 0x01) != 0;

    let value = tx_read(bar0, IT6664_TX2_ADDR, IT6664_TX_REG_STATUS)?;
    status.tx2_status = value;
    status.tx2_hpd = (value & 0x01) != 0;

    if status.scdt_locked && !st.rx_locked {
        st.rx_locked = true;
        pr_info!(
            "IT6664 RX locked (status13=0x{:02x} scdt=0x{:02x}).",
            status.rx_status13,
            status.rx_scdt
        );
        handle_rx_lock(st, bar0)?;
    } else if !status.scdt_locked && st.rx_locked {
        st.rx_locked = false;
        let _ = hw::set_gpio(bar0, hw::GC573_GPIO_SPLITTER_SCDT, false, 0);
        // Forget TX states so a re-lock re-arms TX1 and TX2 cleanly.
        st.tx2_powered = false;
        st.tx2_output_enabled = false;
        st.tx2_error_reported = false;
        st.tx2_hpd_last = status.tx2_hpd;
        st.tx1_powered = false;
        st.tx1_pclk_khz = 0;
        pr_info!(
            "IT6664 RX lost sync (status13=0x{:02x} scdt=0x{:02x}).",
            status.rx_status13,
            status.rx_scdt
        );
    }

    if status.tx1_hpd && !st.tx1_powered {
        power_on_tx_port(st, bar0, 1)?;
    }

    // HDMI OUT behaves like a hardware distribution amplifier: it keeps
    // transmitting for as long as the RX is locked, independent of the
    // downstream HPD. HPD edges are only logged; a live link is never
    // re-armed and the video PLL is never reset.
    if st.rx_locked {
        let sink = status.tx2_hpd;
        let hpd_rise = sink && !st.tx2_hpd_last;
        let can_retry = !st.tx2_error_reported || hpd_rise;

        if st.tx2_output_enabled {
            // A live link is left completely alone: re-running the output
            // stage on an HPD edge would blank the picture the monitor is
            // just locking onto. Only keep the protocol mode in sync
            // (write-on-mismatch).
            let _ = set_tx_hdmi_mode(bar0, IT6664_TX2_ADDR, true, None);
        } else if can_retry {
            if let Err(e) = arm_tx2(st, bar0) {
                if e == -libc::EAGAIN {
                    // Video PLL down: recover with a full power cycle.
                    st.tx2_powered = false;
                    let _ = arm_tx2(st, bar0);
                }
            }
        }

        if sink != st.tx2_hpd_last {
            log_tx2_state(
                st,
                bar0,
                if sink {
                    "sink HPD asserted"
                } else {
                    "sink HPD lost (output kept live)"
                },
            );
        }
        st.tx2_hpd_last = sink;
    } else if st.tx2_powered || st.tx2_output_enabled || st.tx2_error_reported {
        st.tx2_powered = false;
        st.tx2_output_enabled = false;
        st.tx2_error_reported = false;
        st.tx2_hpd_last = status.tx2_hpd;
        pr_info!("IT6664 TX2 passthrough idle (RX not locked).");
    }

    Ok(())
}

/// Port of `gc573_user_it6664_pulse_hpd`: pulse upstream HDMI RX HPD to
/// trigger source re-sync.
pub fn pulse_hpd(bar0: Bar0) -> Result<(), i32> {
    rx_set_hpd(bar0, false)?;
    usleep(150000);
    rx_set_hpd(bar0, true)
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identity_valid_accepts_it6664_ids() {
        // C it6664_identity_valid: 0x54 0x49 (0x63|0x64) 0x66.
        assert!(identity_valid(&[0x54, 0x49, 0x63, 0x66]));
        assert!(identity_valid(&[0x54, 0x49, 0x64, 0x66]));
    }

    #[test]
    fn identity_valid_rejects_erased_and_random() {
        assert!(!identity_valid(&[0x00, 0x00, 0x00, 0x00]));
        assert!(!identity_valid(&[0xff, 0xff, 0xff, 0xff]));
        assert!(!identity_valid(&[0x54, 0x49, 0x65, 0x66]));
        assert!(!identity_valid(&[0x12, 0x34, 0x56, 0x78]));
    }

    #[test]
    fn csc_tables_match_c_source() {
        // Transcribed from it6664_csc_rgb_to_ycbcr[2][18] in
        // gc573_user_it6664.c; guard against accidental edits.
        assert_eq!(IT6664_CSC_RGB_TO_YCBCR[0][0], 0xb2);
        assert_eq!(IT6664_CSC_RGB_TO_YCBCR[0][17], 0x04);
        assert_eq!(IT6664_CSC_RGB_TO_YCBCR[1][0], 0xb8);
        assert_eq!(IT6664_CSC_RGB_TO_YCBCR[1][17], 0x04);
        assert_eq!(
            IT6664_CSC_RGB_TO_YCBCR[0],
            [
                0xb2, 0x04, 0x65, 0x02, 0xe9, 0x00, 0x93, 0x3c, 0x18, 0x04, 0x55, 0x3f, 0x49, 0x3d,
                0x9f, 0x3e, 0x18, 0x04
            ]
        );
        assert_eq!(
            IT6664_CSC_RGB_TO_YCBCR[1],
            [
                0xb8, 0x05, 0xb4, 0x01, 0x94, 0x00, 0x4a, 0x3c, 0x17, 0x04, 0x9f, 0x3f, 0xd9, 0x3c,
                0x10, 0x3f, 0x17, 0x04
            ]
        );
    }

    #[test]
    fn i2c_addresses_match_c_header() {
        assert_eq!(IT6664_SWITCH_ADDR, 0x2c);
        assert_eq!(IT6664_RX_ADDR, 0x38);
        assert_eq!(IT6664_EDID_ADDR, 0x6c);
        assert_eq!(IT6664_TX_COMMON_ADDR, 0x4b);
        assert_eq!(IT6664_TX0_ADDR, 0x34);
        assert_eq!(IT6664_TX1_ADDR, 0x35);
        assert_eq!(IT6664_TX2_ADDR, 0x36);
        assert_eq!(IT6664_TX3_ADDR, 0x37);
    }
}
