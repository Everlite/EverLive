// SPDX-License-Identifier: GPL-2.0-only
//! HDMI 2.0 receiver equalisation and TMDS character-error (CED) monitoring
//! for the GC573 userspace driver.
//!
//! Faithful port of `tools/opengc573-userd/src/gc573_user_rx_eq.c`
//! (exp/native-framegen). The GC573 has two ITE HDMI receivers in series
//! that share the same receiver core and EQ register layout: the IT6664
//! splitter's input (the card's HDMI IN connector) and the IT6805 capture
//! receiver fed by IT6664 TX1. The IT6664 re-encodes the stream, so input
//! errors are invisible to the IT6805's counters; each receiver is measured
//! and tuned separately.
//!
//! Provides per-channel TMDS character-error (CED) counters (blocking and
//! non-blocking) and a tuning pass for HDMI 2.0 links: hardware
//! successive-approximation auto-EQ, DFE tap derivation from the auto-EQ
//! amplitude readback, a per-channel RS sweep scored by CED when errors
//! remain, and a final RS-fixed skew training pass.
//!
//! Unlike the it6805/it6664 ports there are no file-scope hardware globals
//! beyond the non-blocking CED poll state, which lives in atomics so this
//! module never holds a lock across I2C accesses (the capture port's
//! `set_bank` takes the it6805 state mutex internally, exactly like the C
//! bank cache it fronts).

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use everlive_core::compat::msleep;
use everlive_core::Bar0;

use crate::i2c::{self, GC573_I2C_BUS_PRIMARY};
use crate::it6805;

pub const TMDS_CHANNELS: usize = 3;
pub const RX_PORT_COUNT: usize = 2;

const BANK0: u8 = 0x00;
const BANK3: u8 = 0x03;
const REG_BANK_SELECT: u8 = 0x0f;

const EQ_DONE_TIMEOUT_MS: u64 = 500;
const EQ_POLL_MS: u32 = 10;
const CED_WINDOW_MS: u32 = 100;
const CED_SATURATED: u32 = 0x7fff;

const IT6664_RX_I2C_ADDR: u16 = 0x38;

/// Port of `enum gc573_rx_port`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RxPort {
    /// IT6664 RX: the card's HDMI IN.
    Input = 0,
    /// IT6805 RX: internal hop from IT6664 TX1.
    Capture = 1,
}

impl RxPort {
    fn index(self) -> usize {
        self as usize
    }
}

/// Port of `struct gc573_rx_ced`: per-channel character error counts over
/// one measurement window.
#[derive(Clone, Copy, Debug, Default)]
pub struct RxCed {
    /// Counter reported valid.
    pub valid: [bool; TMDS_CHANNELS],
    /// Errors, saturates at 0x7fff.
    pub count: [u16; TMDS_CHANNELS],
    pub window_ms: u32,
}

/// Port of `struct gc573_rx_eq_state`: EQ settings that left a link
/// error-free, so the next lock can try them before running the hardware
/// auto-EQ. Only RS and the DFE taps are kept; a saved state is always
/// verified by measurement before it is trusted.
#[derive(Clone, Copy, Debug, Default)]
pub struct RxEqState {
    pub valid: bool,
    /// Manual DFE taps enabled.
    pub dfe: bool,
    pub rs: [u8; TMDS_CHANNELS],
    /// DFE tap registers.
    pub taps: [[u8; 3]; TMDS_CHANNELS],
}

/// Port of `struct gc573_rx_eq_result`.
#[derive(Clone, Copy, Debug, Default)]
pub struct RxEqResult {
    /// false: not HDMI 2.0, disabled, or clean.
    pub ran: bool,
    /// The saved settings were clean; no auto-EQ.
    pub used_saved: bool,
    /// Saved settings were applied and measured.
    pub saved_tried: bool,
    /// CED with the saved settings.
    pub saved_errors: u32,
    /// CED counters reported valid counts.
    pub ced_valid: bool,
    /// Baseline window had valid counts.
    pub before_valid: bool,
    /// Hardware auto-EQ reported completion.
    pub auto_eq_done: bool,
    /// DFE taps derived from auto-EQ were applied.
    pub dfe_applied: bool,
    /// Manual per-channel RS sweep was needed.
    pub swept: bool,
    /// Skew retraining improved on skew 0.
    pub skew_trained: bool,
    /// Sweep lost to plain auto-EQ; kept that.
    pub kept_auto: bool,
    /// Final RS per channel (B/G/R).
    pub rs: [u8; TMDS_CHANNELS],
    /// Summed CED over the baseline window.
    pub errors_before: u32,
    /// Summed CED over the final window.
    pub errors_after: u32,
    pub ch_errors_after: [u32; TMDS_CHANNELS],
    pub elapsed_ms: u32,
    /// Valid when the link ended clean.
    pub state: RxEqState,
}

struct RxPortInfo {
    name: &'static str,
    addr: u16,
    dfe: bool,
}

// Hardware-verified: without DFE the TMDS G lane still misdecoded ~2800
// characters/s at 4K60 even at RS 0x00; auto-EQ + DFE brought every lane to
// zero errors.
const RX_PORTS: [RxPortInfo; RX_PORT_COUNT] = [
    RxPortInfo {
        name: "input (IT6664)",
        addr: IT6664_RX_I2C_ADDR,
        dfe: true,
    },
    RxPortInfo {
        name: "capture (IT6805)",
        addr: it6805::IT6805_I2C_ADDR,
        dfe: true,
    },
];

/// Per-port context; `dfe` may be overridden by `EVERLIVE_EQ_INPUT_DFE=0`
/// exactly like the C `port_copy.dfe = port_dfe(port)`.
#[derive(Clone, Copy)]
struct PortCtx {
    port: RxPort,
    addr: u16,
    dfe: bool,
}

impl PortCtx {
    fn new(port: RxPort) -> Self {
        let info = &RX_PORTS[port.index()];
        PortCtx {
            port,
            addr: info.addr,
            dfe: info.dfe,
        }
    }
}

/// RS values the amplitude readback indexes (0x36[3:0] = position).
#[rustfmt::skip]
const RS_LADDER: [u8; 14] = [
    0x7f, 0x7e, 0x3f, 0x3e, 0x1f, 0x1e, 0x0f,
    0x0e, 0x07, 0x06, 0x03, 0x02, 0x01, 0x00,
];
const RS_LADDER_LEN: usize = RS_LADDER.len();
const RS_DEFAULT_INDEX: usize = 4; // 0x1f

/// The manual sweep tries every RS step the receiver defines (`rs_sweep`
/// is `rs_ladder` in C).
const RS_SWEEP: [u8; RS_LADDER_LEN] = RS_LADDER;

#[derive(Clone, Copy, Debug, Default)]
struct DfeTaps {
    tap: [u8; 3],
}

/// Non-blocking CED poll state (`g_ced_poll[]` in C). Atomics so no lock is
/// held across I2C accesses; the C code is effectively single-threaded per
/// port and SeqCst loads/stores preserve its exact semantics.
struct CedPollState {
    armed: AtomicBool,
    armed_at_ms: AtomicU64,
}

static CED_POLL: [CedPollState; RX_PORT_COUNT] = [
    CedPollState {
        armed: AtomicBool::new(false),
        armed_at_ms: AtomicU64::new(0),
    },
    CedPollState {
        armed: AtomicBool::new(false),
        armed_at_ms: AtomicU64::new(0),
    },
];

// ---------------------------------------------------------------------------
// Register helpers
// ---------------------------------------------------------------------------

/// Bank select for one receiver. The IT6664 RX has no shared bank cache, so
/// it is written explicitly every time; the capture port goes through
/// `it6805::set_bank`, which keeps the IT6805 driver's bank cache coherent
/// (and skips the write when the bank is unchanged), exactly like
/// `gc573_user_it6805_set_bank`.
fn set_bank(bar0: Bar0, port: RxPort, bank: u8) -> Result<(), i32> {
    match port {
        RxPort::Input => {
            let val = bank & 0x03;
            i2c::i2c_write(
                bar0,
                GC573_I2C_BUS_PRIMARY,
                IT6664_RX_I2C_ADDR,
                REG_BANK_SELECT as u32,
                1,
                &[val],
            )
        }
        RxPort::Capture => it6805::set_bank(bar0, bank),
    }
}

fn rd(bar0: Bar0, p: &PortCtx, bank: u8, reg: u8) -> Result<u8, i32> {
    set_bank(bar0, p.port, bank)?;
    let mut val = [0u8; 1];
    i2c::i2c_read(bar0, GC573_I2C_BUS_PRIMARY, p.addr, reg as u32, 1, &mut val)?;
    Ok(val[0])
}

fn wr(bar0: Bar0, p: &PortCtx, bank: u8, reg: u8, val: u8) -> Result<(), i32> {
    set_bank(bar0, p.port, bank)?;
    i2c::i2c_write(bar0, GC573_I2C_BUS_PRIMARY, p.addr, reg as u32, 1, &[val])
}

fn upd(bar0: Bar0, p: &PortCtx, bank: u8, reg: u8, mask: u8, val: u8) -> Result<(), i32> {
    let cur = rd(bar0, p, bank, reg)?;
    wr(bar0, p, bank, reg, (cur & !mask) | (val & mask))
}

/// CLOCK_MONOTONIC in milliseconds (`mono_ms()` in C).
fn mono_ms() -> u64 {
    let mut ts = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: `ts` is a valid out-pointer; clock_gettime(CLOCK_MONOTONIC)
    // cannot fail for a valid clock id and never touches other memory.
    unsafe {
        libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut ts);
    }
    (ts.tv_sec as u64) * 1000 + (ts.tv_nsec as u64) / 1_000_000
}

/// Port of `gc573_rx_port_name`. The Rust enum cannot be out of range, so
/// the C "?" fallback is unrepresentable.
pub fn port_name(port: RxPort) -> &'static str {
    RX_PORTS[port.index()].name
}

// ---------------------------------------------------------------------------
// Link state / CED
// ---------------------------------------------------------------------------

/// Port of `gc573_rx_link_is_hdmi2`: true when the capture receiver sees a
/// scrambled HDMI 2.0 (>340 MHz TMDS) link. The IT6664 retransmits at the
/// input rate, so this also describes the input link.
pub fn link_is_hdmi2(bar0: Bar0) -> bool {
    let p = PortCtx::new(RxPort::Capture);
    let status14 = match rd(bar0, &p, BANK0, 0x14) {
        Ok(v) => v,
        Err(_) => return false,
    };
    let hdmi2 = (status14 & 0xc0) != 0;
    let _ = set_bank(bar0, p.port, BANK0);
    hdmi2
}

fn ced_arm(bar0: Bar0, p: &PortCtx) -> Result<(), i32> {
    upd(bar0, p, BANK0, 0x3b, 0x08, 0x08)?;
    upd(bar0, p, BANK3, 0x55, 0x80, 0x00)?;
    wr(bar0, p, BANK3, 0xe9, 0x80)?;
    set_bank(bar0, p.port, BANK0)
}

fn ced_latch(bar0: Bar0, p: &PortCtx, out: &mut RxCed) -> Result<(), i32> {
    // 0xe9[6:5] selects the channel whose count shows in 0xea/0xeb.
    const SELECT: [u8; TMDS_CHANNELS] = [0x00, 0x20, 0x40];

    for (ch, &sel) in SELECT.iter().enumerate() {
        wr(bar0, p, BANK3, 0xe9, sel)?;
        let lo = rd(bar0, p, BANK3, 0xea)?;
        let hi = rd(bar0, p, BANK3, 0xeb)?;
        out.valid[ch] = (hi & 0x80) != 0;
        out.count[ch] = (((hi & 0x7f) as u16) << 8) | lo as u16;
    }
    set_bank(bar0, p.port, BANK0)
}

fn ced_measure_window(bar0: Bar0, p: &PortCtx, window_ms: u32) -> Result<RxCed, i32> {
    let mut out = RxCed::default();
    ced_arm(bar0, p)?;
    msleep(window_ms);
    out.window_ms = window_ms;
    ced_latch(bar0, p, &mut out)?;
    Ok(out)
}

/// Port of `gc573_rx_ced_measure`: blocking CED measurement over
/// `window_ms`. The C `!bar0 || !out` guards are unrepresentable in Rust.
pub fn ced_measure(bar0: Bar0, port: RxPort, window_ms: u32, out: &mut RxCed) -> Result<(), i32> {
    *out = ced_measure_window(bar0, &PortCtx::new(port), window_ms)?;
    Ok(())
}

/// Port of `gc573_rx_ced_poll`: non-blocking CED measurement for the
/// streaming loop. The first call arms the counters and returns -EAGAIN;
/// each later call latches the window since the previous call into `out`
/// and re-arms.
pub fn ced_poll(bar0: Bar0, port: RxPort, now_ms: u64, out: &mut RxCed) -> Result<(), i32> {
    let p = PortCtx::new(port);
    let st = &CED_POLL[port.index()];

    if !st.armed.load(Ordering::SeqCst) {
        ced_arm(bar0, &p)?;
        st.armed_at_ms.store(now_ms, Ordering::SeqCst);
        st.armed.store(true, Ordering::SeqCst);
        return Err(-libc::EAGAIN);
    }

    *out = RxCed::default();
    let mut ret = ced_latch(bar0, &p, out);
    if ret.is_ok() {
        out.window_ms = now_ms.wrapping_sub(st.armed_at_ms.load(Ordering::SeqCst)) as u32;
        ret = ced_arm(bar0, &p);
    }
    if let Err(e) = ret {
        st.armed.store(false, Ordering::SeqCst);
        return Err(e);
    }
    st.armed_at_ms.store(now_ms, Ordering::SeqCst);
    Ok(())
}

/// Port of `gc573_rx_ced_reset`: forget any armed CED windows (call when
/// the signal is lost).
pub fn ced_reset() {
    for st in CED_POLL.iter() {
        st.armed.store(false, Ordering::SeqCst);
        st.armed_at_ms.store(0, Ordering::SeqCst);
    }
}

/// Invalid or saturated channels score as the worst possible value.
#[doc(hidden)] // exposed for the differential test harness
pub fn ced_score(c: &RxCed, ch: usize) -> u32 {
    if c.valid[ch] {
        c.count[ch] as u32
    } else {
        CED_SATURATED
    }
}

#[doc(hidden)] // exposed for the differential test harness
pub fn ced_any_valid(c: &RxCed) -> bool {
    c.valid.iter().any(|&v| v)
}

#[doc(hidden)] // exposed for the differential test harness
pub fn ced_total(c: &RxCed) -> u32 {
    (0..TMDS_CHANNELS).map(|ch| ced_score(c, ch)).sum()
}

// ---------------------------------------------------------------------------
// EQ engine
// ---------------------------------------------------------------------------

/// Pulse the EQ reset bit; leave every other bit of 0x23 as it was.
fn eq_reset_pulse(bar0: Bar0, p: &PortCtx) -> Result<(), i32> {
    let reg23 = rd(bar0, p, BANK0, 0x23)?;
    wr(bar0, p, BANK0, 0x07, 0xff)?;
    wr(bar0, p, BANK0, 0x23, reg23 | 0xb0)?;
    msleep(10);
    wr(bar0, p, BANK0, 0x23, (reg23 | 0xa0) & !0x10)?;
    Ok(())
}

/// Waits for the auto-EQ done/fail IRQ; returns Ok(true) when done,
/// Ok(false) on fail/timeout (C returns 1/0).
fn eq_wait(bar0: Bar0, p: &PortCtx) -> Result<bool, i32> {
    let deadline = mono_ms() + EQ_DONE_TIMEOUT_MS;
    let mut result = false;

    loop {
        let irq = rd(bar0, p, BANK0, 0x07)?;
        if (irq & 0x30) != 0 {
            wr(bar0, p, BANK0, 0x07, irq & 0x30)?;
            result = (irq & 0x10) != 0;
            break;
        }
        if mono_ms() >= deadline {
            break;
        }
        msleep(EQ_POLL_MS);
    }
    // Drop the trigger again once the engine has finished.
    upd(bar0, p, BANK3, 0x22, 0x04, 0x00)?;
    set_bank(bar0, p.port, BANK0)?;
    Ok(result)
}

fn eq_run_auto(bar0: Bar0, p: &PortCtx) -> Result<bool, i32> {
    #[rustfmt::skip]
    const SETUP: [[u8; 2]; 14] = [
        [0x26, 0x00],
        [0x27, 0x1f], [0x28, 0x1f], [0x29, 0x1f],
        [0x30, 0x8c], // skew option on
        [0x31, 0xb0], // AMP time
        [0x32, 0x43], [0x33, 0x47], [0x34, 0x4b], [0x35, 0x53],
        [0x37, 0x0b],
        [0x38, 0xf2], // monitor time
        [0x39, 0x0d], // CED valid threshold
        [0x55, 0x40], // RSM threshold
    ];

    // The trigger must be low before the EQ reset.
    wr(bar0, p, BANK3, 0x20, 0x1b)?;
    wr(bar0, p, BANK3, 0x21, 0x03)?;
    upd(bar0, p, BANK3, 0x20, 0x80, 0x00)?;
    wr(bar0, p, BANK3, 0x22, 0x00)?;

    eq_reset_pulse(bar0, p)?;
    wr(bar0, p, BANK0, 0x3b, 0x23)?;

    upd(bar0, p, BANK3, 0x2c, 0xc0, 0xc0)?;
    upd(bar0, p, BANK3, 0x2d, 0xf7, 0x20)?;
    for s in SETUP.iter() {
        wr(bar0, p, BANK3, s[0], s[1])?;
    }
    upd(bar0, p, BANK3, 0x36, 0xc0, 0x00)?;
    upd(bar0, p, BANK3, 0x4a, 0x80, 0x00)?;
    upd(bar0, p, BANK3, 0x4b, 0x80, 0x00)?;
    upd(bar0, p, BANK3, 0x54, 0x80, 0x80)?;
    upd(bar0, p, BANK3, 0x22, 0x04, 0x04)?;
    eq_wait(bar0, p)
}

/// One DFE tap value from the four amplitude samples, extracted from the
/// inline C math in `eq_read_dfe` so it can be unit/differential tested:
/// tap n is half the difference between sample A and sample n+1, signed,
/// clamped to 5/4/3 bits; the sign bit sits just above the magnitude field.
#[doc(hidden)] // exposed for the differential test harness
pub fn dfe_tap_value(amp: [u8; 4], t: usize) -> u8 {
    const TAP_MAX: [u8; 3] = [0x1f, 0x0f, 0x07];
    const TAP_FLAG: [u8; 3] = [0x40, 0x20, 0x10];

    let negative = amp[0] > amp[t + 1];
    let mut mag: u8 = if negative {
        ((amp[0] as u16 - amp[t + 1] as u16) >> 1) as u8
    } else {
        ((amp[t + 1] as u16 - amp[0] as u16) >> 1) as u8
    };
    if mag > TAP_MAX[t] {
        mag = TAP_MAX[t];
    }
    TAP_FLAG[t] | (if negative { TAP_MAX[t] + 1 } else { 0 }) | mag
}

/// Derive DFE taps for every RS step on one channel from the amplitude
/// samples the auto-EQ engine leaves behind.
fn eq_read_dfe(
    bar0: Bar0,
    p: &PortCtx,
    ch: usize,
    taps: &mut [DfeTaps; RS_LADDER_LEN],
) -> Result<(), i32> {
    upd(bar0, p, BANK3, 0x37, 0xc0, (ch as u8) << 6)?;
    for (i, tap) in taps.iter_mut().enumerate() {
        upd(bar0, p, BANK3, 0x36, 0x0f, i as u8)?;
        let mut amp = [0u8; 4];
        for (k, a) in amp.iter_mut().enumerate() {
            *a = rd(bar0, p, BANK3, 0x5d + k as u8)?;
        }
        for (t, slot) in tap.tap.iter_mut().enumerate() {
            *slot = dfe_tap_value(amp, t);
        }
    }
    Ok(())
}

#[doc(hidden)] // exposed for the differential test harness
pub fn rs_index(rs: u8) -> usize {
    RS_LADDER
        .iter()
        .position(|&v| v == rs)
        .unwrap_or(RS_DEFAULT_INDEX)
}

/// Force one RS value per channel and, when `dfe` is Some, load the
/// matching DFE taps and enable the manual DFE path.
fn eq_apply(
    bar0: Bar0,
    p: &PortCtx,
    rs: &[u8; TMDS_CHANNELS],
    dfe: Option<&[[DfeTaps; RS_LADDER_LEN]; TMDS_CHANNELS]>,
) -> Result<(), i32> {
    for ch in 0..TMDS_CHANNELS {
        wr(bar0, p, BANK3, 0x27 + ch as u8, 0x80 | rs[ch])?;
        if let Some(d) = dfe {
            let t = &d[ch][rs_index(rs[ch])];
            for (k, &v) in t.tap.iter().enumerate() {
                wr(bar0, p, BANK3, 0x4b + (ch * 3 + k) as u8, v)?;
            }
        }
    }
    if p.dfe {
        // 0x4b[7] shares a register with ch0's first tap: set last.
        upd(
            bar0,
            p,
            BANK3,
            0x4b,
            0x80,
            if dfe.is_some() { 0x80 } else { 0x00 },
        )?;
        upd(
            bar0,
            p,
            BANK3,
            0x22,
            0x40,
            if dfe.is_some() { 0x40 } else { 0x00 },
        )?;
    }
    set_bank(bar0, p.port, BANK0)
}

/// Skew training with the RS values already forced.
fn eq_run_skew(bar0: Bar0, p: &PortCtx) -> Result<bool, i32> {
    upd(bar0, p, BANK3, 0x22, 0x04, 0x00)?;
    wr(bar0, p, BANK3, 0x2d, 0x00)?;
    wr(bar0, p, BANK3, 0x30, 0x94)?; // manual RS + skew option
    wr(bar0, p, BANK3, 0x31, 0xb0)?;
    upd(bar0, p, BANK3, 0x37, 0x10, 0x10)?;
    upd(bar0, p, BANK3, 0x54, 0x80, 0x00)?;
    upd(bar0, p, BANK3, 0x22, 0x04, 0x04)?;
    eq_wait(bar0, p)
}

fn eq_force_zero_skew(bar0: Bar0, p: &PortCtx) -> Result<(), i32> {
    wr(bar0, p, BANK3, 0x2c, 0x00)?;
    wr(bar0, p, BANK3, 0x2d, 0x07)?;
    set_bank(bar0, p.port, BANK0)
}

/// Force saved RS values and DFE taps (skew is left as it is).
fn eq_apply_state(bar0: Bar0, p: &PortCtx, st: &RxEqState) -> Result<(), i32> {
    for ch in 0..TMDS_CHANNELS {
        wr(bar0, p, BANK3, 0x27 + ch as u8, 0x80 | st.rs[ch])?;
        if st.dfe {
            for (k, &v) in st.taps[ch].iter().enumerate() {
                wr(bar0, p, BANK3, 0x4b + (ch * 3 + k) as u8, v)?;
            }
        }
    }
    if p.dfe {
        // 0x4b[7] shares a register with ch0's first tap: set last.
        upd(bar0, p, BANK3, 0x4b, 0x80, if st.dfe { 0x80 } else { 0x00 })?;
        upd(bar0, p, BANK3, 0x22, 0x40, if st.dfe { 0x40 } else { 0x00 })?;
    }
    set_bank(bar0, p.port, BANK0)
}

/// C `env_flag`: set, non-empty, and not "0".
#[doc(hidden)] // exposed for the differential test harness
pub fn env_flag(name: &str) -> bool {
    match std::env::var(name) {
        Ok(v) => !v.is_empty() && v != "0",
        Err(_) => false,
    }
}

/// `EVERLIVE_EQ_INPUT_DFE=0` turns DFE off on the IT6664 input for
/// comparison.
#[doc(hidden)] // exposed for the differential test harness
pub fn port_dfe(port: RxPort) -> bool {
    if port == RxPort::Input {
        if let Ok(v) = std::env::var("EVERLIVE_EQ_INPUT_DFE") {
            if v == "0" {
                return false;
            }
        }
    }
    RX_PORTS[port.index()].dfe
}

/// Auto-EQ and apply its result. Returns Ok(true) when the hardware
/// reported completion, Ok(false) if it failed (RS left at the power-on
/// value); `rs`, `dfe` and `dfe_ok` are filled like the C out-params.
fn eq_auto_and_apply(
    bar0: Bar0,
    p: &PortCtx,
    rs: &mut [u8; TMDS_CHANNELS],
    dfe: &mut [[DfeTaps; RS_LADDER_LEN]; TMDS_CHANNELS],
    dfe_ok: &mut bool,
) -> Result<bool, i32> {
    let done = eq_run_auto(bar0, p)?;
    *dfe_ok = false;
    if !done {
        rs.fill(0x1f);
        eq_apply(bar0, p, rs, None)?;
        return Ok(false);
    }

    *dfe_ok = p.dfe;
    for (ch, slot) in rs.iter_mut().enumerate() {
        let r = rd(bar0, p, BANK3, 0xd5 + ch as u8)?;
        *slot = r & 0x7f;
        if !p.dfe {
            continue;
        }
        upd(bar0, p, BANK3, 0x37, 0xc0, (ch as u8) << 6)?;
        let lo = rd(bar0, p, BANK3, 0x63)?;
        let hi = rd(bar0, p, BANK3, 0x64)?;
        if (((hi as u16) << 8) | lo as u16) == 0x3fff {
            *dfe_ok = false; // amplitude search timed out
        }
    }
    if *dfe_ok {
        for (ch, d) in dfe.iter_mut().enumerate() {
            eq_read_dfe(bar0, p, ch, d)?;
        }
    }
    let dfe_opt = if *dfe_ok { Some(&*dfe) } else { None };
    eq_apply(bar0, p, rs, dfe_opt)?;
    Ok(true)
}

// ---------------------------------------------------------------------------
// Public tuning entry point
// ---------------------------------------------------------------------------

/// Port of `gc573_rx_eq_tune`: equalise one receiver on an HDMI 2.0 link.
///
/// Measures CED first and leaves an error-free link untouched. Otherwise
/// tries `saved` (when valid) and keeps it if it measures error-free;
/// failing that, runs the receiver's hardware auto-EQ, applies the result
/// plus DFE taps and, if errors remain, sweeps the RS per TMDS channel and
/// keeps the setting with the fewest errors. `result.state` receives the
/// final settings when the link ends error-free. No-op on HDMI 1.x links or
/// when EVERLIVE_NO_AUTO_EQ=1 is set. Blocks for up to roughly 1.5 s; the
/// link may briefly lose SCDT while EQ runs.
pub fn eq_tune(
    bar0: Bar0,
    port: RxPort,
    saved: Option<&RxEqState>,
    res: &mut RxEqResult,
) -> Result<(), i32> {
    let mut p = PortCtx::new(port);
    p.dfe = port_dfe(port);
    let start = mono_ms();
    let mut dfe_ok = false;
    // Deferred initialization mirrors C's uninitialized locals: every path
    // assigns `ced` (step 1) and `best_rs` (saved path or step 3) before
    // any read.
    let mut ced: RxCed;
    let mut best_rs: [u8; TMDS_CHANNELS];
    let mut best_score = [0u32; TMDS_CHANNELS];
    let mut rs = [0u8; TMDS_CHANNELS];
    let mut dfe = [[DfeTaps::default(); RS_LADDER_LEN]; TMDS_CHANNELS];

    *res = RxEqResult::default();

    if env_flag("EVERLIVE_NO_AUTO_EQ") || !link_is_hdmi2(bar0) {
        return Ok(());
    }
    CED_POLL[port.index()].armed.store(false, Ordering::SeqCst);

    // 1. Baseline on the current EQ; leave an error-free link alone.
    ced = ced_measure_window(bar0, &p, CED_WINDOW_MS)?;
    res.errors_before = ced_total(&ced);
    res.ced_valid = ced_any_valid(&ced);
    res.before_valid = res.ced_valid;
    if res.ced_valid && res.errors_before == 0 {
        res.elapsed_ms = mono_ms().wrapping_sub(start) as u32;
        return Ok(());
    }
    res.ran = true;

    // Steps 2-5 plus the clean-state remembering; `break 'tune` replaces
    // the C `goto finish` in the saved-settings path.
    'tune: {
        // 2. Settings that were clean on this port last time. Source and
        // cable rarely change, so this usually skips the auto-EQ entirely.
        if let Some(saved) = saved {
            if saved.valid && (!saved.dfe || p.dfe) {
                eq_apply_state(bar0, &p, saved)?;
                ced = ced_measure_window(bar0, &p, CED_WINDOW_MS)?;
                res.saved_tried = true;
                res.saved_errors = ced_total(&ced);
                if ced_any_valid(&ced) && ced_total(&ced) == 0 {
                    res.used_saved = true;
                    res.ced_valid = true;
                    res.dfe_applied = saved.dfe;
                    res.state = *saved;
                    best_rs = saved.rs;
                    break 'tune;
                }
            }
        }

        // 3. Hardware auto-EQ (+ DFE where supported).
        let auto_done = eq_auto_and_apply(bar0, &p, &mut rs, &mut dfe, &mut dfe_ok)?;
        res.auto_eq_done = auto_done;
        res.dfe_applied = dfe_ok;

        ced = ced_measure_window(bar0, &p, CED_WINDOW_MS)?;
        let auto_total = ced_total(&ced);
        res.ced_valid |= ced_any_valid(&ced);
        best_rs = rs;
        for (ch, score) in best_score.iter_mut().enumerate() {
            *score = ced_score(&ced, ch);
        }

        // 4. Errors remain: sweep RS per channel with skew forced to 0.
        // The sweep is scored by CED, so it is pointless without valid
        // counts.
        if auto_total != 0 && ced_any_valid(&ced) {
            res.swept = true;
            eq_force_zero_skew(bar0, &p)?;
            for &step in RS_SWEEP.iter() {
                let trial = [step, step, step];
                let dfe_opt = if dfe_ok { Some(&dfe) } else { None };
                eq_apply(bar0, &p, &trial, dfe_opt)?;
                ced = ced_measure_window(bar0, &p, CED_WINDOW_MS)?;
                for (ch, (score, rs_slot)) in
                    best_score.iter_mut().zip(best_rs.iter_mut()).enumerate()
                {
                    let s = ced_score(&ced, ch);
                    if s < *score {
                        *score = s;
                        *rs_slot = step;
                    }
                }
            }
            let sweep_total: u32 = best_score.iter().fold(0u32, |acc, &v| acc.wrapping_add(v));

            // 5. Retrain skew around the chosen RS values.
            let dfe_opt = if dfe_ok { Some(&dfe) } else { None };
            eq_apply(bar0, &p, &best_rs, dfe_opt)?;
            eq_run_skew(bar0, &p)?;
            ced = ced_measure_window(bar0, &p, CED_WINDOW_MS)?;

            res.skew_trained = true;
            // Skew training made it worse: keep skew 0.
            if ced_total(&ced) > sweep_total {
                res.skew_trained = false;
                eq_force_zero_skew(bar0, &p)?;
                let dfe_opt = if dfe_ok { Some(&dfe) } else { None };
                eq_apply(bar0, &p, &best_rs, dfe_opt)?;
                ced = ced_measure_window(bar0, &p, CED_WINDOW_MS)?;
            }

            // Nothing beat plain auto-EQ: run it again and keep that.
            if ced_total(&ced) > auto_total {
                // The C return value (1/0) is deliberately not stored in
                // res->auto_eq_done here; only dfe_applied is updated.
                eq_auto_and_apply(bar0, &p, &mut rs, &mut dfe, &mut dfe_ok)?;
                best_rs = rs;
                res.dfe_applied = dfe_ok;
                res.kept_auto = true;
                ced = ced_measure_window(bar0, &p, CED_WINDOW_MS)?;
            }
        }

        // Remember what a clean link ended on, for the next lock.
        if ced_any_valid(&ced) && ced_total(&ced) == 0 {
            let st = &mut res.state;
            st.valid = true;
            st.dfe = dfe_ok;
            st.rs = best_rs;
            for ch in 0..TMDS_CHANNELS {
                st.taps[ch] = dfe[ch][rs_index(best_rs[ch])].tap;
            }
        }
    }

    // 6. Done: power the EQ engine down and clear its IRQs.
    upd(bar0, &p, BANK3, 0x22, 0x08, 0x00)?;
    wr(bar0, &p, BANK0, 0x07, 0xf0)?;

    res.rs = best_rs;
    res.errors_after = ced_total(&ced);
    for (ch, slot) in res.ch_errors_after.iter_mut().enumerate() {
        *slot = ced_score(&ced, ch);
    }
    res.elapsed_ms = mono_ms().wrapping_sub(start) as u32;
    set_bank(bar0, p.port, BANK0)
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn port_names_match_c() {
        assert_eq!(port_name(RxPort::Input), "input (IT6664)");
        assert_eq!(port_name(RxPort::Capture), "capture (IT6805)");
    }

    #[test]
    fn rs_ladder_matches_c() {
        assert_eq!(
            RS_LADDER,
            [0x7f, 0x7e, 0x3f, 0x3e, 0x1f, 0x1e, 0x0f, 0x0e, 0x07, 0x06, 0x03, 0x02, 0x01, 0x00]
        );
        assert_eq!(RS_LADDER_LEN, 14);
        assert_eq!(RS_DEFAULT_INDEX, 4);
        assert_eq!(RS_LADDER[RS_DEFAULT_INDEX], 0x1f);
    }

    #[test]
    fn rs_index_finds_ladder_values_and_defaults() {
        for (i, &v) in RS_LADDER.iter().enumerate() {
            assert_eq!(rs_index(v), i);
        }
        // Not on the ladder: C returns RS_DEFAULT_INDEX.
        assert_eq!(rs_index(0x55), RS_DEFAULT_INDEX);
        assert_eq!(rs_index(0x80), RS_DEFAULT_INDEX);
    }

    #[test]
    fn ced_score_saturates_invalid_channels() {
        let c = RxCed {
            valid: [true, false, true],
            count: [5, 100, 0x7fff],
            window_ms: 0,
        };
        assert_eq!(ced_score(&c, 0), 5);
        assert_eq!(ced_score(&c, 1), CED_SATURATED);
        assert_eq!(ced_score(&c, 2), 0x7fff);
        assert_eq!(ced_total(&c), 5 + CED_SATURATED + 0x7fff);
        assert!(ced_any_valid(&c));

        let none = RxCed::default();
        assert!(!ced_any_valid(&none));
        assert_eq!(ced_total(&none), 3 * CED_SATURATED);
    }

    #[test]
    fn dfe_tap_value_matches_c_math() {
        // C: negative = amp[0] > amp[t+1]; mag = |diff| >> 1 clamped to
        // tap_max[t]; tap = tap_flag[t] | (negative ? tap_max[t]+1 : 0) | mag.
        // amp[0]=0x40 > amp[1]=0x20: negative, mag=(0x20)>>1=0x10.
        assert_eq!(
            dfe_tap_value([0x40, 0x20, 0x00, 0x00], 0),
            0x40 | 0x20 | 0x10
        );
        // amp[0]=0x10 < amp[1]=0x40: positive, mag=(0x30)>>1=0x18, no sign.
        assert_eq!(dfe_tap_value([0x10, 0x40, 0x00, 0x00], 0), 0x40 | 0x18);
        // Magnitude clamps to the per-tap maximum (0x7f -> tap_max).
        assert_eq!(
            dfe_tap_value([0xff, 0x00, 0x00, 0x00], 0),
            0x40 | 0x20 | 0x1f
        );
        assert_eq!(dfe_tap_value([0x00, 0xff, 0x00, 0x00], 0), 0x40 | 0x1f);
        assert_eq!(
            dfe_tap_value([0xff, 0x00, 0x00, 0x00], 1),
            0x20 | 0x10 | 0x0f
        );
        assert_eq!(
            dfe_tap_value([0xff, 0x00, 0x00, 0x00], 2),
            0x10 | 0x08 | 0x07
        );
        // Equal samples: zero magnitude, no sign bit.
        assert_eq!(dfe_tap_value([0x30, 0x30, 0x30, 0x30], 0), 0x40);
        assert_eq!(dfe_tap_value([0x30, 0x30, 0x30, 0x30], 1), 0x20);
        assert_eq!(dfe_tap_value([0x30, 0x30, 0x30, 0x30], 2), 0x10);
    }

    #[test]
    fn env_flag_semantics() {
        // Mirrors C env_flag: set, non-empty, != "0".
        std::env::set_var("EVERLIVE_RXEQ_TEST_FLAG", "1");
        assert!(env_flag("EVERLIVE_RXEQ_TEST_FLAG"));
        std::env::set_var("EVERLIVE_RXEQ_TEST_FLAG", "0");
        assert!(!env_flag("EVERLIVE_RXEQ_TEST_FLAG"));
        std::env::set_var("EVERLIVE_RXEQ_TEST_FLAG", "");
        assert!(!env_flag("EVERLIVE_RXEQ_TEST_FLAG"));
        std::env::remove_var("EVERLIVE_RXEQ_TEST_FLAG");
        assert!(!env_flag("EVERLIVE_RXEQ_TEST_FLAG"));
    }
}
