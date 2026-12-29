// SPDX-License-Identifier: GPL-2.0-only
//! Userspace GC573 FPGA VIP / scaler configuration.
//!
//! Faithful port of `tools/opengc573-userd/src/gc573_user_fpga.c`
//! (exp/native-framegen), derived from open_gc573/gc573-fpga.c
//! (GPL-2.0-only). The userspace driver targets packed YUYV output; RGB
//! input is converted by the FPGA's RGB->YUV matrix, YUV input is passed
//! through.
//!
//! All MMIO goes through the safe [`Bar0`] accessor (volatile + fences,
//! bounds-checked). The pure helpers (mode tables, rate check, frame
//! period, phase-word builder, coefficient packing) are exposed
//! `#[doc(hidden)]` for the differential test harness; the coefficient
//! tables are generated from the C source (see the table comments).

use everlive_core::compat::{bit, genmask, msleep, usleep_range};
use everlive_core::Bar0;

pub const FPGA_MAX_WIDTH: u32 = 4096;
pub const FPGA_MAX_HEIGHT: u32 = 2160;
pub const FPGA_MAX_FRAME_RATE: u32 = 240;

// Register offsets used by the VIP and DMA engines (gc573_user_fpga.h).
pub const FPGA_TLP_FIX: usize = 0x00004;
pub const FPGA_VIP_CTRL: usize = 0x01000;
pub const FPGA_VIP_FRAME_PERIOD: usize = 0x0103c;
pub const FPGA_VIP_COLOR_CTRL: usize = 0x01040;
pub const FPGA_VIP_FRAME_RATE: usize = 0x01080;
pub const FPGA_VIP_PIXEL_MODE: usize = 0x01088;
pub const FPGA_VIP_RESET: usize = 0x50000;

pub const DMA_RESET: usize = 0x0000c;
pub const DMA_RESET_VIDEO: u32 = bit(0) as u32;
pub const DMA_INTERRUPT_STATUS: usize = 0x00010;
pub const DMA_INTERRUPT_ENABLE: usize = 0x0001c;
pub const DMA_CONTROL: usize = 0x00304;
pub const DMA_TABLE_BASE: usize = 0x00308;
pub const DMA_CHROMA_CONTROL: usize = 0x00504;
pub const DMA_THIRD_CONTROL: usize = 0x00604;
pub const DMA_VIDEO_CHANNEL: usize = 0x00300;

pub const DMA_IRQ_TERMINATED: u32 = bit(0) as u32;
pub const DMA_IRQ_COMPLETE: u32 = bit(1) as u32;
pub const DMA_IRQ_AUDIO_COMPLETE: u32 = bit(5) as u32;
pub const DMA_IRQ_MASK: u32 = DMA_IRQ_TERMINATED | DMA_IRQ_COMPLETE;
pub const DMA_IRQ_ACK_MASK: u32 = 0x8000_1fff | bit(13) as u32;
/// The video path may acknowledge everything except the audio period bit.
/// Audio owns BIT(5) and clears it under the same IRQ lock, so neither
/// engine can erase the other's completion.
pub const DMA_IRQ_VIDEO_ACK_MASK: u32 = DMA_IRQ_ACK_MASK & !DMA_IRQ_AUDIO_COMPLETE;
pub const DMA_DESCRIPTOR_CONTROL: u32 = 0x8000_8000;

const HSCALER_BASE: usize = 0x40000;
const VSCALER_BASE: usize = 0x60000;
const SCALER_COEFF_OFFSET: usize = 0x800;
const HSCALER_PHASE_OFFSET: usize = 0x2000;
const SCALER_PHASES: u32 = 64;
const SCALER_TAPS: u32 = 6;
const PIXELS_PER_CLOCK: u32 = 4;
const RGB_MATRIX_COEFFS: u32 = 13;
const PHASE_SHIFT: u32 = 6;
const CLOCK_HZ: u64 = 148_500_000;

const COLOR_INPUT_MODE_MASK: u32 = (bit(19) | bit(5) | bit(0)) as u32;
const OUTPUT_FORMAT_MASK: u32 = genmask(15, 8) as u32;
const COLOR_ADJUST_ENABLE: u32 = bit(2) as u32;

const BRIGHTNESS_DEFAULT: u32 = 0x200;
const CONTRAST_DEFAULT: u32 = 0x100;
const HUE_DEFAULT: u32 = 0;
const SATURATION_DEFAULT: u32 = 0x80;

const FPGA_BRIGHTNESS: usize = 0x01060;
const FPGA_CONTRAST: usize = 0x0105c;
const FPGA_HUE: usize = 0x01064;
const FPGA_SATURATION: usize = 0x01068;

/// 2 % safety margin, matching the kernel driver default.
const FRAME_PERIOD_MARGIN: u64 = 20;

/// Port of `enum gc573_rgb_to_yuv_selector`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum RgbToYuvSelector {
    Bt709Full = 0,
    Bt709Limited = 1,
    Bt601Full = 2,
    Bt601Limited = 3,
    Bt2020Full = 4,
    Bt2020Limited = 5,
}

/// Port of `enum gc573_user_input_class`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum InputClass {
    Sd = 0,
    Hd = 1,
    Uhd = 2,
}

/// Port of `enum gc573_user_encoding`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum Encoding {
    RgbFull = 0,
    RgbLimited = 1,
    Yuv = 2,
}

/// Port of `enum gc573_user_sampling`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum Sampling {
    Rgb = 0,
    Yuv422 = 1,
    Yuv444 = 2,
    Yuv420 = 3,
}

/// Port of `enum gc573_user_colorimetry`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum Colorimetry {
    Unknown = 0,
    Bt601 = 1,
    Bt709 = 2,
    Bt2020 = 3,
}

/// Port of `struct gc573_user_fpga_config`.
#[derive(Clone, Copy, Debug)]
pub struct FpgaConfig {
    pub input_width: u32,
    pub input_height: u32,
    pub output_width: u32,
    pub output_height: u32,
    pub input_frame_rate_hz: u32,
    pub input_frame_rate_x100: u32,
    pub output_frame_rate_hz: u32,
    pub input_class: InputClass,
    pub input_encoding: Encoding,
    pub input_sampling: Sampling,
    pub input_colorimetry: Colorimetry,
    pub interlaced: bool,
    pub dual_pixel: bool,
    pub ddr: bool,
}

// ---------------------------------------------------------------------------
// MMIO helpers (C gc573_fpga_read/write/update_bits)
// ---------------------------------------------------------------------------

#[inline]
fn fpga_read(bar0: Bar0, offset: usize) -> u32 {
    bar0.readl(offset)
}

#[inline]
fn fpga_write(bar0: Bar0, offset: usize, value: u32) {
    bar0.writel(offset, value);
}

/// C `gc573_fpga_update_bits` always writes (no skip-if-equal).
fn fpga_update_bits(bar0: Bar0, offset: usize, mask: u32, value: u32) {
    let reg = fpga_read(bar0, offset);
    fpga_write(bar0, offset, (reg & !mask) | (value & mask));
}

// ---------------------------------------------------------------------------
// Mode tables and rate check (pure)
// ---------------------------------------------------------------------------

/// Dimensions verified by the kernel mode table. The rate check below is
/// intentionally a little wider than an exact match so PAL 50/100 Hz,
/// 1080p 144/180/240 Hz and film BFI (95.94 Hz) all pass.
#[doc(hidden)] // exposed for the differential test harness
pub fn rate_known(frame_rate_hz: u32, frame_rate_x100: u32) -> bool {
    let measured: u32 = if frame_rate_x100 != 0 {
        frame_rate_x100
    } else {
        frame_rate_hz.wrapping_mul(100)
    };
    // C checks `if (!measured) return false;` inside the loop; it fires on
    // the first iteration, so hoisting it is equivalent.
    if measured == 0 {
        return false;
    }

    for &nominal in NOMINAL_RATES_HZ.iter() {
        let nominal_x100 = nominal * 100;
        let tolerance = 200u32.max(nominal * 6);
        if measured.abs_diff(nominal_x100) <= tolerance {
            return true;
        }
    }
    false
}

/// Port of `gc573_user_fpga_mode_known`: check a mode against the kernel's
/// verified table. The userspace engine still attempts unknown modes, but
/// logging them makes retro scaler and hot-switch diagnosis easier.
pub fn mode_known(width: u32, height: u32, frame_rate_hz: u32, frame_rate_x100: u32) -> bool {
    let dimensions_known = VERIFIED_MODES
        .iter()
        .any(|&[w, h]| w as u32 == width && h as u32 == height);

    dimensions_known && rate_known(frame_rate_hz, frame_rate_x100)
}

/// Mirrors the kernel's high-bandwidth mode families: wide scans and
/// 1920-wide modes above 94 Hz (or 1920x1200p60) use dual-pixel DDR output.
/// 240p super-resolution modes are accepted in either transport.
#[doc(hidden)] // exposed for the differential test harness
pub fn high_bandwidth(cfg: &FpgaConfig) -> bool {
    if cfg.interlaced || cfg.input_height == 240 {
        return false;
    }
    if cfg.input_width > 1920 {
        return true;
    }
    if cfg.input_width == 1920 && cfg.input_height == 1200 && cfg.input_frame_rate_hz >= 57 {
        return true;
    }
    cfg.input_width == 1920 && cfg.input_height == 1080 && cfg.input_frame_rate_hz >= 94
}

// ---------------------------------------------------------------------------
// Validation (pure apart from the C pr_err/pr_warn logging)
// ---------------------------------------------------------------------------

/// Port of `gc573_user_fpga_validate_config`: reject configurations the VIP
/// cannot run. Input and output geometry must match: the userspace DMA path
/// does not wire the FPGA downscaler, and a mismatched output leaves the VIP
/// producing input-height lines into a short buffer (DMA stall).
pub fn validate_config(cfg: &FpgaConfig) -> Result<(), i32> {
    if cfg.input_width == 0
        || cfg.input_height == 0
        || cfg.output_width == 0
        || cfg.output_height == 0
    {
        return Err(-libc::EINVAL);
    }
    if cfg.input_width > FPGA_MAX_WIDTH
        || cfg.output_width > FPGA_MAX_WIDTH
        || cfg.input_height > FPGA_MAX_HEIGHT
        || cfg.output_height > FPGA_MAX_HEIGHT
    {
        return Err(-libc::ERANGE);
    }
    if (cfg.output_width & 1) != 0 {
        return Err(-libc::EINVAL);
    }
    if cfg.input_width != cfg.output_width || cfg.input_height != cfg.output_height {
        pr_err!(
            "FPGA geometry mismatch: input {}x{}, output {}x{}; userspace downscaling is disabled",
            cfg.input_width,
            cfg.input_height,
            cfg.output_width,
            cfg.output_height
        );
        return Err(-libc::EOPNOTSUPP);
    }
    if cfg.interlaced && cfg.input_height < 2 {
        return Err(-libc::EINVAL);
    }
    if cfg.output_frame_rate_hz == 0 || cfg.output_frame_rate_hz > FPGA_MAX_FRAME_RATE * 2 {
        return Err(-libc::ERANGE);
    }

    let hb = high_bandwidth(cfg);
    if cfg.input_sampling == Sampling::Yuv420 {
        // The kernel requires dual-pixel LVDS and no DDR for 4:2:0.
        if !(cfg.dual_pixel && !cfg.ddr) {
            pr_warn!(
                "FPGA transport mismatch for {}x{}@{}: YCbCr 4:2:0 needs dual-pixel LVDS (dual={} ddr={})",
                cfg.input_width,
                cfg.input_height,
                cfg.input_frame_rate_hz,
                cfg.dual_pixel as u32,
                cfg.ddr as u32
            );
        }
    } else if cfg.input_height == 240
        && (cfg.input_width == 1440 || cfg.input_width == 1920 || cfg.input_width == 2880)
    {
        // CRT super-resolution accepts single- and dual-pixel output.
    } else if hb && !(cfg.dual_pixel && cfg.ddr) {
        pr_warn!(
            "FPGA transport mismatch for {}x{}@{}: expected dual-pixel DDR (dual={} ddr={})",
            cfg.input_width,
            cfg.input_height,
            cfg.input_frame_rate_hz,
            cfg.dual_pixel as u32,
            cfg.ddr as u32
        );
    } else if !hb && (cfg.dual_pixel || cfg.ddr) {
        pr_warn!(
            "FPGA transport mismatch for {}x{}@{}: expected single-pixel TTL (dual={} ddr={})",
            cfg.input_width,
            cfg.input_height,
            cfg.input_frame_rate_hz,
            cfg.dual_pixel as u32,
            cfg.ddr as u32
        );
    }

    Ok(())
}

// ---------------------------------------------------------------------------
// Frame period (pure)
// ---------------------------------------------------------------------------

/// Port of `gc573_user_fpga_frame_period`.
pub fn frame_period(frame_rate_hz: u32, frame_rate_x100: u32) -> u32 {
    let mut rate_x100: u64 = if (500..=FPGA_MAX_FRAME_RATE * 100).contains(&frame_rate_x100) {
        frame_rate_x100 as u64
    } else {
        frame_rate_hz as u64 * 100
    };

    if rate_x100 == 0 {
        rate_x100 = 6000;
    }

    ((CLOCK_HZ * 100 * 1000) / (rate_x100 * (1000 + FRAME_PERIOD_MARGIN))) as u32
}

// ---------------------------------------------------------------------------
// Color path (pure selectors + MMIO programming)
// ---------------------------------------------------------------------------

fn program_color_adjustment(bar0: Bar0) {
    fpga_write(bar0, FPGA_BRIGHTNESS, BRIGHTNESS_DEFAULT);
    fpga_write(bar0, FPGA_CONTRAST, CONTRAST_DEFAULT);
    fpga_write(bar0, FPGA_HUE, HUE_DEFAULT);
    fpga_write(bar0, FPGA_SATURATION, SATURATION_DEFAULT);
    fpga_update_bits(bar0, FPGA_VIP_COLOR_CTRL, COLOR_ADJUST_ENABLE, 0);
}

/// Port of `gc573_fpga_input_mode` (pure).
#[doc(hidden)] // exposed for the differential test harness
pub fn input_mode(cfg: &FpgaConfig) -> u32 {
    let mut mode: u32 = 0;

    if cfg.input_sampling == Sampling::Yuv422 {
        mode |= bit(0) as u32;
    } else if cfg.input_sampling == Sampling::Yuv420 {
        mode |= bit(19) as u32;
    }
    if cfg.input_class == InputClass::Uhd {
        mode |= bit(5) as u32;
    }

    mode
}

/// Packed dword writes of `gc573_fpga_program_rgb_matrix`, extracted so the
/// packing can be differentially tested: dword 0 is coeff[0] at 0x10c0,
/// dwords 1..7 are coeff pairs at 0x10c4..0x10d8.
#[doc(hidden)] // exposed for the differential test harness
pub fn rgb_matrix_words(coeff: &[u16; RGB_MATRIX_COEFFS as usize]) -> [u32; 7] {
    let mut words = [0u32; 7];
    words[0] = coeff[0] as u32;
    for pair in 0..6usize {
        let index = pair * 2 + 1;
        words[pair + 1] = (coeff[index] as u32) | ((coeff[index + 1] as u32) << 16);
    }
    words
}

fn program_rgb_matrix(bar0: Bar0, coeff: &[u16; RGB_MATRIX_COEFFS as usize]) {
    let words = rgb_matrix_words(coeff);
    fpga_write(bar0, 0x10c0, words[0]);
    for (i, &w) in words.iter().enumerate().skip(1) {
        fpga_write(bar0, 0x10c0 + i * 4, w);
    }
}

/// Port of `gc573_fpga_rgb_to_yuv_selector` (pure).
#[doc(hidden)] // exposed for the differential test harness
pub fn rgb_to_yuv_selector(cfg: &FpgaConfig) -> RgbToYuvSelector {
    let limited = cfg.input_encoding == Encoding::RgbLimited;

    // SD sources (<= 576 lines, including 240p super-resolution) use the
    // BT.601 matrix even when the source leaves colorimetry unspecified.
    if cfg.input_class == InputClass::Sd || cfg.input_colorimetry == Colorimetry::Bt601 {
        return if limited {
            RgbToYuvSelector::Bt601Limited
        } else {
            RgbToYuvSelector::Bt601Full
        };
    }

    match cfg.input_colorimetry {
        Colorimetry::Bt2020 => {
            if limited {
                RgbToYuvSelector::Bt2020Limited
            } else {
                RgbToYuvSelector::Bt2020Full
            }
        }
        // C: `case UNKNOWN: case BT709: default:` — BT.601 never reaches
        // the switch (the SD/BT.601 early return above handles it), and
        // C's default maps anything else to BT.709.
        Colorimetry::Unknown | Colorimetry::Bt709 | Colorimetry::Bt601 => {
            if limited {
                RgbToYuvSelector::Bt709Limited
            } else {
                RgbToYuvSelector::Bt709Full
            }
        }
    }
}

fn program_color_path(bar0: Bar0, cfg: &FpgaConfig) {
    let mut frame_rate_flags: u32 = 0;

    if cfg.input_encoding == Encoding::Yuv {
        frame_rate_flags |= bit(1) as u32;
    }

    fpga_update_bits(
        bar0,
        FPGA_VIP_COLOR_CTRL,
        COLOR_INPUT_MODE_MASK,
        input_mode(cfg),
    );
    fpga_update_bits(
        bar0,
        FPGA_VIP_FRAME_RATE,
        (bit(1) | bit(2)) as u32,
        frame_rate_flags,
    );

    if cfg.input_encoding == Encoding::Yuv {
        // YCbCr 4:2:2/4:4:4/4:2:0 input is already in the DMA's YUV domain.
        // Bypass the RGB->YUV matrix and pass it through.
        fpga_update_bits(bar0, FPGA_VIP_COLOR_CTRL, (bit(1) | bit(3)) as u32, 0);
        return;
    }

    let selector = rgb_to_yuv_selector(cfg);
    program_rgb_matrix(bar0, &RGB_TO_YUV_COEFF[selector as usize]);
    fpga_update_bits(
        bar0,
        FPGA_VIP_COLOR_CTRL,
        genmask(10, 8) as u32,
        (selector as u32) << 8,
    );
    fpga_update_bits(bar0, FPGA_VIP_COLOR_CTRL, bit(1) as u32, bit(1) as u32);
    fpga_update_bits(bar0, FPGA_VIP_COLOR_CTRL, bit(3) as u32, 0);
}

// ---------------------------------------------------------------------------
// Scalers
// ---------------------------------------------------------------------------

/// One packed coefficient dword of `gc573_fpga_program_coefficients`:
/// `low | (high << 16)` with both taps truncated to 16 bits like the C
/// `(u16)` casts of the s16 table.
#[doc(hidden)] // exposed for the differential test harness
pub fn scaler_coeff_word(phase: usize, pair: usize) -> u32 {
    let low = SIX_TAP_COEFF[phase][pair * 2] as u16 as u32;
    let high = SIX_TAP_COEFF[phase][pair * 2 + 1] as u16 as u32;
    low | (high << 16)
}

fn program_coefficients(bar0: Bar0, scaler_base: usize) {
    for phase in 0..SCALER_PHASES as usize {
        for pair in 0..(SCALER_TAPS / 2) as usize {
            let index = phase * (SCALER_TAPS / 2) as usize + pair;
            fpga_write(
                bar0,
                scaler_base + SCALER_COEFF_OFFSET + index * 4,
                scaler_coeff_word(phase, pair),
            );
        }
    }
}

/// Port of `gc573_fpga_build_phase_word` (pure state machine). The u32
/// accumulator arithmetic wraps like C.
#[doc(hidden)] // exposed for the differential test harness
pub fn build_phase_word(
    phase_accumulator: &mut u32,
    source_lane: &mut u32,
    output_pixel: &mut u32,
    output_width: u32,
    phase_step: u32,
) -> u64 {
    let mut packed: u64 = 0;

    for lane in 0..PIXELS_PER_CLOCK {
        let phase = (*phase_accumulator >> (16 - PHASE_SHIFT)) & (SCALER_PHASES - 1);
        let mut valid: u32 = 0;

        if (*phase_accumulator >> 16) != 0 {
            *phase_accumulator = phase_accumulator.wrapping_sub(1 << 16);
            *source_lane = source_lane.wrapping_add(1);
        }
        if (*phase_accumulator >> 16) == 0 && *output_pixel < output_width {
            *phase_accumulator = phase_accumulator.wrapping_add(phase_step);
            *output_pixel = output_pixel.wrapping_add(1);
            valid = 1;
        }

        packed |= ((phase | (*source_lane << 6) | (valid << 9)) as u64) << (lane * 10);
    }

    if *source_lane >= PIXELS_PER_CLOCK {
        *source_lane &= PIXELS_PER_CLOCK - 1;
    }

    packed
}

/// All 1024 horizontal phase words for a geometry, extracted from
/// `gc573_fpga_program_horizontal_phases` so the phase machine can be
/// differentially tested without MMIO. Entry order and values are identical
/// to what the C loop writes (the C loop interleaves the pure computation
/// with the writes; no MMIO reads happen in between).
///
/// Precondition like C: `output_width != 0` (validate_config guarantees it).
#[doc(hidden)] // exposed for the differential test harness
pub fn horizontal_phase_words(input_width: u32, output_width: u32) -> Vec<u64> {
    let mut phase_accumulator: u32 = 0;
    let mut source_lane: u32 = 0;
    let mut output_pixel: u32 = 0;
    let phase_step: u32 = input_width.wrapping_shl(16) / output_width;
    let active_entries: u32 = input_width
        .max(output_width)
        .wrapping_add(PIXELS_PER_CLOCK - 1)
        / PIXELS_PER_CLOCK;
    let max_entries: u32 = FPGA_MAX_WIDTH / PIXELS_PER_CLOCK;

    let mut words = Vec::with_capacity(max_entries as usize);
    for entry in 0..max_entries {
        let mut packed: u64 = 0;
        if entry < active_entries {
            packed = build_phase_word(
                &mut phase_accumulator,
                &mut source_lane,
                &mut output_pixel,
                output_width,
                phase_step,
            );
        }
        words.push(packed);
    }
    words
}

fn program_horizontal_phases(bar0: Bar0, input_width: u32, output_width: u32) {
    for (entry, packed) in horizontal_phase_words(input_width, output_width)
        .iter()
        .enumerate()
    {
        let offset = HSCALER_BASE + HSCALER_PHASE_OFFSET + entry * 8;
        fpga_write(bar0, offset, *packed as u32);
        fpga_write(bar0, offset + 4, (*packed >> 32) as u32);
    }
}

fn setup_scalers(bar0: Bar0, cfg: &FpgaConfig) {
    let vertical_step: u32 = cfg.input_height.wrapping_shl(16) / cfg.output_height;
    let horizontal_step: u32 = cfg.input_width.wrapping_shl(16) / cfg.output_width;

    program_coefficients(bar0, VSCALER_BASE);
    fpga_write(bar0, VSCALER_BASE + 0x10, cfg.input_height);
    fpga_write(bar0, VSCALER_BASE + 0x18, cfg.input_width);
    fpga_write(bar0, VSCALER_BASE + 0x20, cfg.output_height);
    fpga_write(bar0, VSCALER_BASE + 0x28, vertical_step);

    program_coefficients(bar0, HSCALER_BASE);
    program_horizontal_phases(bar0, cfg.input_width, cfg.output_width);
    fpga_write(bar0, HSCALER_BASE + 0x10, cfg.output_height);
    fpga_write(bar0, HSCALER_BASE + 0x18, cfg.input_width);
    fpga_write(bar0, HSCALER_BASE + 0x20, cfg.output_width);
    fpga_write(bar0, HSCALER_BASE + 0x28, 0);
    fpga_write(bar0, HSCALER_BASE + 0x30, horizontal_step);
}

fn start_scaler(bar0: Bar0, scaler_base: usize) {
    fpga_write(bar0, scaler_base, 0x80);
    let control = fpga_read(bar0, scaler_base);
    fpga_write(bar0, scaler_base, (control & 0x80) | bit(0) as u32);
}

/// Packed YUYV is naturally aligned; the kernel uses mode 0.
fn tlp_fix_mode() -> u32 {
    0
}

// ---------------------------------------------------------------------------
// Public entry points
// ---------------------------------------------------------------------------

/// Port of `gc573_user_fpga_configure`: program the VIP, color path and
/// scalers. Leaves the VIP output disabled; call [`set_output_enabled`]
/// after the DMA descriptor tables have been armed.
pub fn configure(bar0: Bar0, cfg: &FpgaConfig) -> Result<(), i32> {
    validate_config(cfg)?;

    // The C source repeats these dimension checks after validate_config;
    // kept for faithfulness (they are unreachable after a passing
    // validation).
    if cfg.input_width == 0
        || cfg.input_height == 0
        || cfg.output_width == 0
        || cfg.output_height == 0
    {
        return Err(-libc::EINVAL);
    }
    if cfg.input_width > FPGA_MAX_WIDTH
        || cfg.output_width > FPGA_MAX_WIDTH
        || cfg.input_height > FPGA_MAX_HEIGHT
        || cfg.output_height > FPGA_MAX_HEIGHT
    {
        return Err(-libc::ERANGE);
    }
    if (cfg.output_width & 1) != 0 {
        return Err(-libc::EINVAL);
    }

    let mut clip_height: u32 = cfg.input_height;
    if cfg.interlaced {
        let field_height: u32 = cfg.input_height / 2;
        clip_height = (field_height << 16) | field_height;
    }

    // DMA enables output only after its descriptor tables are armed.
    fpga_update_bits(bar0, FPGA_VIP_CTRL, bit(0) as u32, 0);
    fpga_update_bits(bar0, FPGA_TLP_FIX, genmask(1, 0) as u32, tlp_fix_mode());
    let _ = fpga_read(bar0, 0x1010);
    program_color_adjustment(bar0);
    fpga_update_bits(bar0, FPGA_VIP_CTRL, OUTPUT_FORMAT_MASK, 0);
    fpga_update_bits(bar0, FPGA_VIP_CTRL, (bit(2) | bit(3)) as u32, 0);
    fpga_write(bar0, 0x1020, 0);
    fpga_write(bar0, 0x1024, cfg.input_width);
    fpga_write(bar0, 0x1028, 0);
    fpga_write(bar0, 0x102c, clip_height);
    msleep(50);

    fpga_write(bar0, FPGA_VIP_RESET, 0);
    usleep_range(5000, 6000);
    fpga_write(bar0, FPGA_VIP_RESET, 3);
    usleep_range(5000, 6000);

    setup_scalers(bar0, cfg);
    program_color_path(bar0, cfg);

    let frame_rate: u32 = cfg.output_frame_rate_hz.clamp(5, FPGA_MAX_FRAME_RATE);
    fpga_update_bits(
        bar0,
        FPGA_VIP_FRAME_RATE,
        genmask(31, 16) as u32,
        frame_rate << 16,
    );
    fpga_update_bits(bar0, FPGA_VIP_CTRL, bit(5) as u32, 0);
    fpga_write(
        bar0,
        FPGA_VIP_FRAME_PERIOD,
        frame_period(frame_rate, cfg.input_frame_rate_x100),
    );
    fpga_update_bits(bar0, FPGA_VIP_CTRL, bit(7) as u32, 0);
    fpga_write(
        bar0,
        FPGA_VIP_PIXEL_MODE,
        (if cfg.ddr { bit(1) as u32 } else { 0 })
            | (if cfg.dual_pixel { bit(0) as u32 } else { 0 }),
    );
    start_scaler(bar0, VSCALER_BASE);
    start_scaler(bar0, HSCALER_BASE);
    fpga_update_bits(bar0, FPGA_VIP_CTRL, bit(6) as u32, 0);

    Ok(())
}

/// Port of `gc573_user_fpga_set_output_enabled`.
pub fn set_output_enabled(bar0: Bar0, enabled: bool) -> Result<(), i32> {
    fpga_update_bits(
        bar0,
        FPGA_VIP_CTRL,
        bit(0) as u32,
        if enabled { bit(0) as u32 } else { 0 },
    );
    Ok(())
}

/// Port of `gc573_user_fpga_reset_vip`.
pub fn reset_vip(bar0: Bar0) -> Result<(), i32> {
    fpga_write(bar0, FPGA_VIP_RESET, 0);
    usleep_range(5000, 6000);
    fpga_write(bar0, FPGA_VIP_RESET, 3);
    Ok(())
}

/// Port of `gc573_user_fpga_reset_dma`: reset the video DMA engine. Mirrors
/// gc555_dma_reset_video(): pulse RESET bit 0 and wait for it to self-clear
/// (the core reset completes on bit 3).
pub fn reset_dma(bar0: Bar0) -> Result<(), i32> {
    let mut status: u32 = 0;
    let mut completed = false;

    fpga_write(bar0, DMA_RESET, DMA_RESET_VIDEO);
    for _ in 0..11 {
        usleep_range(1000, 2000);
        status = fpga_read(bar0, DMA_RESET);
        if (status & bit(3) as u32) != 0 {
            completed = true;
            break;
        }
    }
    msleep(30);

    if !completed {
        pr_warn!(
            "DMA reset bit was not observed, settled status 0x{:08x}",
            status
        );
    }

    Ok(())
}
/// Port of `gc573_six_tap_coeff[64][6]` (generated from the C source;
/// do not edit by hand — regenerate with tools/gen_fpga_tables.py).
#[rustfmt::skip]
#[doc(hidden)] // exposed for the differential test harness
pub const SIX_TAP_COEFF: [[i16; 6]; 64] = [
    [ -132,   236,  3824,   236,  -132,   64],
    [ -116,   184,  3816,   292,  -144,   64],
    [ -100,   132,  3812,   348,  -160,   64],
    [  -88,    84,  3808,   404,  -176,   64],
    [  -72,    36,  3796,   464,  -192,   64],
    [  -60,    -8,  3780,   524,  -208,   68],
    [  -48,   -52,  3768,   588,  -228,   68],
    [  -32,   -96,  3748,   652,  -244,   68],
    [  -20,  -136,  3724,   716,  -260,   72],
    [   -8,  -172,  3696,   784,  -276,   72],
    [    0,  -208,  3676,   848,  -292,   72],
    [   12,  -244,  3640,   920,  -308,   76],
    [   20,  -276,  3612,   988,  -324,   76],
    [   32,  -304,  3568,  1060,  -340,   80],
    [   40,  -332,  3532,  1132,  -356,   80],
    [   48,  -360,  3492,  1204,  -372,   84],
    [   56,  -384,  3448,  1276,  -388,   88],
    [   64,  -408,  3404,  1352,  -404,   88],
    [   72,  -428,  3348,  1428,  -416,   92],
    [   76,  -448,  3308,  1500,  -432,   92],
    [   84,  -464,  3248,  1576,  -444,   96],
    [   88,  -480,  3200,  1652,  -460,   96],
    [   92,  -492,  3140,  1728,  -472,  100],
    [   96,  -504,  3080,  1804,  -484,  104],
    [  100,  -516,  3020,  1880,  -492,  104],
    [  104,  -524,  2956,  1960,  -504,  104],
    [  104,  -532,  2892,  2036,  -512,  108],
    [  108,  -540,  2832,  2108,  -520,  108],
    [  108,  -544,  2764,  2184,  -528,  112],
    [  112,  -544,  2688,  2260,  -532,  112],
    [  112,  -548,  2624,  2336,  -540,  112],
    [  112,  -548,  2556,  2408,  -544,  112],
    [  112,  -544,  2480,  2480,  -544,  112],
    [  112,  -544,  2408,  2556,  -548,  112],
    [  112,  -540,  2336,  2624,  -548,  112],
    [  112,  -532,  2260,  2688,  -544,  112],
    [  112,  -528,  2184,  2764,  -544,  108],
    [  108,  -520,  2108,  2832,  -540,  108],
    [  108,  -512,  2036,  2892,  -532,  104],
    [  104,  -504,  1960,  2956,  -524,  104],
    [  104,  -492,  1880,  3020,  -516,  100],
    [  104,  -484,  1804,  3080,  -504,   96],
    [  100,  -472,  1728,  3140,  -492,   92],
    [   96,  -460,  1652,  3200,  -480,   88],
    [   96,  -444,  1576,  3248,  -464,   84],
    [   92,  -432,  1500,  3308,  -448,   76],
    [   92,  -416,  1428,  3348,  -428,   72],
    [   88,  -404,  1352,  3404,  -408,   64],
    [   88,  -388,  1276,  3448,  -384,   56],
    [   84,  -372,  1204,  3492,  -360,   48],
    [   80,  -356,  1132,  3532,  -332,   40],
    [   80,  -340,  1060,  3568,  -304,   32],
    [   76,  -324,   988,  3612,  -276,   20],
    [   76,  -308,   920,  3640,  -244,   12],
    [   72,  -292,   848,  3676,  -208,    0],
    [   72,  -276,   784,  3696,  -172,   -8],
    [   72,  -260,   716,  3724,  -136,  -20],
    [   68,  -244,   652,  3748,   -96,  -32],
    [   68,  -228,   588,  3768,   -52,  -48],
    [   68,  -208,   524,  3780,    -8,  -60],
    [   64,  -192,   464,  3796,    36,  -72],
    [   64,  -176,   404,  3808,    84,  -88],
    [   64,  -160,   348,  3812,   132, -100],
    [   64,  -144,   292,  3816,   184, -116],
];

/// Port of `gc573_rgb_to_yuv_coeff[6][13]` (generated from the C source).
#[rustfmt::skip]
#[doc(hidden)] // exposed for the differential test harness
pub const RGB_TO_YUV_COEFF: [[u16; 13]; 6] = [
    [0x0350, 0x274f, 0x03f8, 0x0bb0, 0x0100, 0x15ac, 0x1c1c, 0x0670, 0x0800, 0x1988, 0x0294, 0x1c1c, 0x0800],
    [0x0350, 0x2dc6, 0x049f, 0x0d9b, 0x0000, 0x193b, 0x20bb, 0x0780, 0x0800, 0x1dba, 0x0300, 0x20bb, 0x0800],
    [0x0350, 0x2043, 0x0644, 0x106f, 0x0100, 0x12a0, 0x1c1c, 0x097c, 0x0800, 0x1788, 0x0493, 0x1c1c, 0x0800],
    [0x0350, 0x2591, 0x074c, 0x1323, 0x0000, 0x15af, 0x20bb, 0x0b0c, 0x0800, 0x1b68, 0x0553, 0x20bb, 0x0800],
    [0x0350, 0x2544, 0x0342, 0x0e70, 0x0100, 0x1443, 0x1c1c, 0x07d9, 0x0800, 0x19d9, 0x0242, 0x1c1c, 0x0800],
    [0x0350, 0x2b64, 0x03cc, 0x10d0, 0x0000, 0x1797, 0x20bb, 0x0924, 0x0800, 0x1e19, 0x02a1, 0x20bb, 0x0800],
];

/// Port of `gc573_verified_modes[]` (generated from the C source).
#[rustfmt::skip]
#[doc(hidden)] // exposed for the differential test harness
pub const VERIFIED_MODES: [[u16; 2]; 27] = [
    [640, 400], [640, 480], [720, 400], [720, 480], [720, 576], [800, 600], [1024, 768],
    [1280, 800], [1280, 960], [1280, 720], [1280, 1024], [1360, 765], [1440, 240], [1440, 480],
    [1440, 576], [1440, 900], [1680, 1050], [1920, 240], [1920, 1080], [1920, 1200], [2560, 1080],
    [2560, 1440], [2880, 240], [2880, 2160], [3440, 1440], [3840, 1080], [3840, 2160],
];

/// Port of `gc573_nominal_rates_hz[]` (generated from the C source).
#[doc(hidden)] // exposed for the differential test harness
pub const NOMINAL_RATES_HZ: [u32; 14] =
    [24, 25, 30, 50, 60, 70, 75, 95, 96, 100, 120, 144, 180, 240];

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg_1080p60() -> FpgaConfig {
        FpgaConfig {
            input_width: 1920,
            input_height: 1080,
            output_width: 1920,
            output_height: 1080,
            input_frame_rate_hz: 60,
            input_frame_rate_x100: 0,
            output_frame_rate_hz: 60,
            input_class: InputClass::Hd,
            input_encoding: Encoding::RgbFull,
            input_sampling: Sampling::Rgb,
            input_colorimetry: Colorimetry::Bt709,
            interlaced: false,
            dual_pixel: false,
            ddr: false,
        }
    }

    #[test]
    fn mode_known_accepts_verified_modes() {
        assert!(mode_known(1920, 1080, 60, 0));
        assert!(mode_known(1920, 1080, 60, 5994)); // within tolerance
        assert!(mode_known(2560, 1440, 60, 0));
        assert!(mode_known(3840, 2160, 30, 0));
        assert!(!mode_known(123, 456, 60, 0)); // unknown dimensions
        assert!(!mode_known(1920, 1080, 0, 0)); // no measurable rate
    }

    #[test]
    fn rate_known_tolerance_window() {
        // nominal 60 Hz: tolerance max(200, 360) = 360 centi-Hz.
        assert!(rate_known(60, 6000));
        assert!(rate_known(60, 6360));
        assert!(rate_known(60, 5640));
        assert!(!rate_known(60, 6361));
        assert!(!rate_known(60, 5639));
        // x100 = 0 falls back to hz * 100.
        assert!(rate_known(60, 0));
        assert!(!rate_known(0, 0));
    }

    #[test]
    fn frame_period_math() {
        // Both fall back to rate_x100 = 6000.
        assert_eq!(frame_period(60, 0), frame_period(0, 0));
        // 148500000*100*1000 / (6000 * 1020) = 2426470 (truncated).
        assert_eq!(frame_period(60, 0), 2_426_470);
        // x100 in [500, 24000] is used directly.
        assert_eq!(
            frame_period(60, 6000),
            (148_500_000u64 * 100 * 1000 / (6000 * 1020)) as u32
        );
        // Out-of-window x100 falls back to hz * 100.
        assert_eq!(frame_period(60, 100), frame_period(60, 0));
        assert_eq!(frame_period(60, 30_000), frame_period(60, 0));
    }

    #[test]
    fn validate_config_error_codes() {
        let mut cfg = cfg_1080p60();
        assert!(validate_config(&cfg).is_ok());

        cfg.input_width = 0;
        assert_eq!(validate_config(&cfg), Err(-libc::EINVAL));

        let mut cfg = cfg_1080p60();
        cfg.input_width = 8192;
        assert_eq!(validate_config(&cfg), Err(-libc::ERANGE));

        let mut cfg = cfg_1080p60();
        cfg.output_width = 1921;
        assert_eq!(validate_config(&cfg), Err(-libc::EINVAL));

        let mut cfg = cfg_1080p60();
        cfg.output_width = 1280;
        cfg.output_height = 720;
        assert_eq!(validate_config(&cfg), Err(-libc::EOPNOTSUPP));

        let mut cfg = cfg_1080p60();
        cfg.output_frame_rate_hz = 0;
        assert_eq!(validate_config(&cfg), Err(-libc::ERANGE));

        let mut cfg = cfg_1080p60();
        cfg.output_frame_rate_hz = 481;
        assert_eq!(validate_config(&cfg), Err(-libc::ERANGE));

        let mut cfg = cfg_1080p60();
        cfg.interlaced = true;
        cfg.input_height = 1;
        cfg.output_height = 1;
        assert_eq!(validate_config(&cfg), Err(-libc::EINVAL));
    }

    #[test]
    fn high_bandwidth_families() {
        let mut cfg = cfg_1080p60();
        assert!(!high_bandwidth(&cfg)); // 1080p60: single-pixel TTL
        cfg.input_frame_rate_hz = 94;
        assert!(high_bandwidth(&cfg)); // 1080p94+
        cfg.input_height = 1200;
        cfg.input_frame_rate_hz = 57;
        assert!(high_bandwidth(&cfg)); // 1920x1200p57+
        cfg.input_width = 2560;
        cfg.input_height = 1440;
        assert!(high_bandwidth(&cfg)); // wider than 1920
        cfg.interlaced = true;
        assert!(!high_bandwidth(&cfg)); // interlaced never
        cfg.interlaced = false;
        cfg.input_height = 240;
        assert!(!high_bandwidth(&cfg)); // 240p super-resolution never
    }

    #[test]
    fn input_mode_bits() {
        let mut cfg = cfg_1080p60();
        assert_eq!(input_mode(&cfg), 0);
        cfg.input_sampling = Sampling::Yuv422;
        assert_eq!(input_mode(&cfg), 1);
        cfg.input_sampling = Sampling::Yuv420;
        assert_eq!(input_mode(&cfg), 1 << 19);
        cfg.input_class = InputClass::Uhd;
        assert_eq!(input_mode(&cfg), (1 << 19) | (1 << 5));
        cfg.input_sampling = Sampling::Yuv422;
        assert_eq!(input_mode(&cfg), 1 | (1 << 5));
    }

    #[test]
    fn rgb_to_yuv_selector_matrix() {
        let mut cfg = cfg_1080p60();
        assert_eq!(rgb_to_yuv_selector(&cfg), RgbToYuvSelector::Bt709Full);
        cfg.input_encoding = Encoding::RgbLimited;
        assert_eq!(rgb_to_yuv_selector(&cfg), RgbToYuvSelector::Bt709Limited);
        cfg.input_colorimetry = Colorimetry::Bt2020;
        assert_eq!(rgb_to_yuv_selector(&cfg), RgbToYuvSelector::Bt2020Limited);
        cfg.input_encoding = Encoding::RgbFull;
        assert_eq!(rgb_to_yuv_selector(&cfg), RgbToYuvSelector::Bt2020Full);
        // SD class forces BT.601 regardless of colorimetry.
        cfg.input_class = InputClass::Sd;
        cfg.input_colorimetry = Colorimetry::Bt2020;
        assert_eq!(rgb_to_yuv_selector(&cfg), RgbToYuvSelector::Bt601Full);
        // Explicit BT.601 colorimetry also forces BT.601.
        cfg.input_class = InputClass::Hd;
        cfg.input_colorimetry = Colorimetry::Bt601;
        assert_eq!(rgb_to_yuv_selector(&cfg), RgbToYuvSelector::Bt601Full);
    }

    #[test]
    fn rgb_matrix_words_packing() {
        let words = rgb_matrix_words(&RGB_TO_YUV_COEFF[0]);
        assert_eq!(words[0], 0x0350);
        // pair (0x274f, 0x03f8) -> 0x03f8274f
        assert_eq!(words[1], 0x03f8_274f);
        assert_eq!(words[6], 0x0800_1c1c);
    }

    #[test]
    fn scaler_coeff_word_sign_extension() {
        // Phase 0 pair 0: taps -132, 236 -> low 0xff7c, high 0x00ec.
        assert_eq!(scaler_coeff_word(0, 0), 0x00ec_ff7c);
        // Phase 0 pair 2: taps -132, 64 -> 0x0040ff7c.
        assert_eq!(scaler_coeff_word(0, 2), 0x0040_ff7c);
        // Last phase, last pair: 184, -116 -> 0xff8c_00b8.
        assert_eq!(scaler_coeff_word(63, 2), 0xff8c_00b8);
    }

    #[test]
    fn horizontal_phase_words_one_to_one() {
        // 1:1 geometry: phase_step = 65536, 480 active entries for 1920.
        let words = horizontal_phase_words(1920, 1920);
        assert_eq!(words.len(), 1024);
        // Entries beyond the active count are zero.
        assert!(words[480..].iter().all(|&w| w == 0));
        // First word: lane 0 emits pixel 0 with phase 0, valid bit set.
        assert_eq!(words[0] & 0x3ff, 0x200);
        // Every active word has all four valid bits set for 1:1.
        for &w in &words[..480] {
            for lane in 0..4u64 {
                assert_eq!((w >> (lane * 10)) & 0x200, 0x200);
            }
        }
    }

    #[test]
    fn generated_tables_spot_check() {
        assert_eq!(SIX_TAP_COEFF[0], [-132, 236, 3824, 236, -132, 64]);
        assert_eq!(SIX_TAP_COEFF[63], [64, -144, 292, 3816, 184, -116]);
        assert_eq!(RGB_TO_YUV_COEFF[0][0], 0x0350);
        assert_eq!(RGB_TO_YUV_COEFF[5][12], 0x0800);
        assert!(VERIFIED_MODES.contains(&[1920, 1080]));
        assert!(VERIFIED_MODES.contains(&[3840, 2160]));
        assert_eq!(NOMINAL_RATES_HZ[4], 60);
        assert_eq!(NOMINAL_RATES_HZ.len(), 14);
    }
}
