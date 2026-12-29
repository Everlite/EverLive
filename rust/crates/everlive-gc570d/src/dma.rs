// SPDX-License-Identifier: GPL-2.0-only
//! Video DMA rings, scatter-gather descriptors, VIP/scaler programming,
//! and reset sequencing for both GC570D channels.
//!
//! Port of `tools/opengc570d-userd/src/gc570d-dma.c`. This slice covers
//! every function whose dependencies are already ported:
//! - channel reset sequencing (Xilinx 0xfc prefix + RESET_STATUS polls)
//! - format detection helpers (interlaced frame height, frame-rate
//!   normalization, VIP1 format detect via the receiver I2C wrappers)
//! - VIP1 (channel 1) YUY2/scaler programming and `gc570d_vip_init`
//! - the video0 signal classification helpers, Xilinx video0 control word,
//!   `gc570d_xilinx_prepare_video0`, the video0 transform rebuild and
//!   `gc570d_vip0_program_yuy2`
//! - the VIP/VIP0 register dump shows
//!
//! Deferred to later slices (dependencies in parentheses):
//! - `gc570d_vip0_detect_signal` / `vip0_profile_show` / `vip0_init_write`
//!   (it68051_select_page from receiver.c, splitter_measure_rx_timing from
//!   splitter.c)
//! - `gc570d_dma_capture_frames_channel` and its debugfs wrappers,
//!   `dma_status_show`, `dma_frame_read` (dma_alloc_coherent from
//!   userspace.c plus the detect chain above)

use std::sync::atomic::Ordering;

use crate::dev::{dev_err, dev_err_probe, dev_info, dev_warn, Gc570dDev};
use crate::hw::{xilinx_read32, xilinx_write32};
use crate::receiver::receiver_read8;
use crate::regs::*;
use crate::runtime::{div_u64, genmask, msleep, read_poll_timeout};

/// C `enum gc570d_video0_profile`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Video0Profile {
    #[default]
    HdrBt2020,
    SdrRgb,
    SdrYuv420Bt709,
}

impl Video0Profile {
    /// The profile name used in the C log/show strings.
    pub fn name(self) -> &'static str {
        match self {
            Video0Profile::HdrBt2020 => "HDR-BT.2020",
            Video0Profile::SdrRgb => "SDR-RGB",
            Video0Profile::SdrYuv420Bt709 => "SDR-YCbCr420-BT.709",
        }
    }
}

/// C `struct gc570d_video0_signal`.
#[derive(Clone, Copy, Debug, Default)]
pub struct Video0Signal {
    pub profile: Video0Profile,
    pub detected_width: u16,
    pub detected_height: u16,
    pub vip_width: u16,
    pub vip_height: u16,
    pub frame_rate: u16,
    pub working_mode: u8,
    pub xilinx_mode: u8,
    pub interlaced: bool,
}

/* ------------------------------------------------------------------ */
/* Channel reset sequencing                                            */
/* ------------------------------------------------------------------ */

/// The Xilinx 0xfc toggle prefix the official driver drives before every
/// video-0 bridge reset (0 -> 1 with 2 ms delays). Channel-0 only.
fn xilinx_video0_reset_prefix(dev: &Gc570dDev) {
    let mut ret = xilinx_write32(dev, 0x0000fc, 0);
    if ret == 0 {
        msleep(2);
        ret = xilinx_write32(dev, 0x0000fc, 1);
        msleep(2);
    }
    if ret != 0 {
        dev_warn(
            dev.dev_name(),
            &format!("Xilinx video-0 reset prefix failed: {}", ret),
        );
    }
}

/// C `gc570d_reset_channel`: video + audio reset of one channel.
pub fn reset_channel(dev: &Gc570dDev, channel: u32) {
    let video_reset = bit(channel);
    let audio_reset = bit(channel + 8);

    if channel == 0 {
        xilinx_video0_reset_prefix(dev);
    }

    dev.mmio.writel(GC570D_REG_RESET_STATUS, video_reset);
    let _ = read_poll_timeout(
        || dev.mmio.readl(GC570D_REG_RESET_STATUS),
        |status| status & bit(channel + 3) != 0,
        1000,
        11000,
    );
    msleep(30);

    dev.mmio.writel(GC570D_REG_RESET_STATUS, audio_reset);
    let _ = read_poll_timeout(
        || dev.mmio.readl(GC570D_REG_RESET_STATUS),
        |status| status & audio_reset != 0,
        1000,
        11000,
    );
    msleep(30);
}

/// C `gc570d_reset_video_channel`.
pub fn reset_video_channel(dev: &Gc570dDev, channel: u32) {
    let video_reset = bit(channel);

    if channel == 0 {
        xilinx_video0_reset_prefix(dev);
    }

    dev.mmio.writel(GC570D_REG_RESET_STATUS, video_reset);
    let _ = read_poll_timeout(
        || dev.mmio.readl(GC570D_REG_RESET_STATUS),
        |status| status & bit(channel + 3) != 0,
        1000,
        11000,
    );
    msleep(30);
}

/// C `gc570d_reset_audio_channel`.
pub fn reset_audio_channel(dev: &Gc570dDev, channel: u32) {
    let audio_reset = bit(channel + 8);

    dev.mmio.writel(GC570D_REG_RESET_STATUS, audio_reset);
    let _ = read_poll_timeout(
        || dev.mmio.readl(GC570D_REG_RESET_STATUS),
        |status| status & audio_reset != 0,
        1000,
        11000,
    );
    msleep(30);
}

/* ------------------------------------------------------------------ */
/* Format detection helpers                                            */
/* ------------------------------------------------------------------ */

/// C `gc570d_interlaced_frame_height`: normalize the field/frame height
/// conventions of different receivers (240/288 fields, 540-line 1080i).
pub fn interlaced_frame_height(hactive: u16, vactive: u16) -> Result<u16, i32> {
    if !(640..=1920).contains(&hactive) || (hactive & 1) != 0 {
        return Err(-libc::ERANGE);
    }
    match vactive {
        240 => Ok(480),
        288 => Ok(576),
        540 => Ok(1080),
        480 | 576 | 1080 => Ok(vactive),
        _ => Err(-libc::EINVAL),
    }
}

/// C `gc570d_normalize_frame_rate`: map a measured rate onto the supported
/// HDMI cadence families with a +/-3 Hz tolerance. Zero means "unknown".
pub fn normalize_frame_rate(measured: u32) -> u16 {
    const FAMILIES: [u16; 7] = [24, 25, 30, 50, 60, 100, 120];
    if measured == 0 {
        return 0;
    }
    let mut best: u16 = 0;
    let mut best_delta: u32 = u32::MAX;
    for f in FAMILIES {
        let delta = measured.abs_diff(f as u32);
        if delta < best_delta {
            best_delta = delta;
            best = f;
        }
    }
    if best_delta <= 3 {
        best
    } else {
        0
    }
}

/// C `gc570d_dma_detect_vip1_format`: detect the channel-1 (HDMI IN 2)
/// input format through the IT6802 receiver registers.
pub fn dma_detect_vip1_format(
    dev: &Gc570dDev,
    width_out: Option<&mut u16>,
    height_out: Option<&mut u16>,
    interlaced_out: Option<&mut bool>,
) -> i32 {
    let bus = &GC570D_RECEIVER_BUSES[1];
    const REGISTERS: [u8; 6] = [0x0a, 0x99, 0x9e, 0x9f, 0xa4, 0xa5];
    let mut value = [0u8; 6];
    let mut last_irq: u32 = 0;
    let mut last_status: u32 = 0;

    for (i, reg) in REGISTERS.iter().enumerate() {
        let ret = receiver_read8(
            dev,
            bus,
            *reg,
            Some(&mut value[i]),
            Some(&mut last_irq),
            Some(&mut last_status),
        );
        if ret != 0 {
            return ret;
        }
    }

    let hactive = (((value[3] as u16) & 0x3f) << 8) | value[2] as u16;
    let vactive = (((value[4] as u16) & 0xf0) << 4) | value[5] as u16;
    if value[0] & 0x80 == 0 {
        return -libc::ENOLINK;
    }
    // Accept both the interlace flag and the field-height conventions
    // used by different receivers (240/288 fields, 540-line 1080i).
    let interlaced = (value[1] & 0x02) != 0
        || vactive == 240
        || vactive == 288
        || (hactive == 1920 && vactive == 540);
    let frame_height: u16;
    if interlaced {
        match interlaced_frame_height(hactive, vactive) {
            Ok(h) => frame_height = h,
            Err(e) => return e,
        }
    } else {
        if !(640..=1920).contains(&hactive)
            || !(480..=1080).contains(&vactive)
            || (hactive & 1) != 0
            || (vactive & 1) != 0
        {
            return -libc::ERANGE;
        }
        frame_height = vactive;
    }

    if let Some(p) = width_out {
        *p = hactive;
    }
    if let Some(p) = height_out {
        *p = frame_height;
    }
    if let Some(p) = interlaced_out {
        *p = interlaced;
    }
    0
}

/// C `gc570d_dma_validate_format`.
pub fn dma_validate_format(dev: &Gc570dDev) -> i32 {
    dma_detect_vip1_format(dev, None, None, None)
}

/* ------------------------------------------------------------------ */
/* VIP1 (channel 1) programming                                        */
/* ------------------------------------------------------------------ */

/// C `gc570d_vip_program_yuy2`: CVDecVIP::Start, channel 1, packed YUY2
/// with optional VIP1 scaling.
pub fn vip_program_yuy2(
    dev: &Gc570dDev,
    input_width: u16,
    input_height: u16,
    output_width: u16,
    output_height: u16,
    interlaced: bool,
) {
    let out_w = if output_width != 0 {
        output_width
    } else {
        GC570D_WIDTH as u16
    };
    let out_h = if output_height != 0 {
        output_height
    } else {
        GC570D_HEIGHT as u16
    };
    let in_h = if interlaced {
        input_height >> 1
    } else {
        input_height
    };
    let scaler_in_h = in_h as u32;
    let scaler_out_h = out_h as u32;
    let scaler_flags = (if (out_w as u32) * 2 < input_width as u32 {
        bit(0)
    } else {
        0
    }) | (if scaler_in_h > scaler_out_h * 2 {
        bit(4)
    } else {
        0
    });
    let scale = input_width != out_w
        || scaler_in_h != scaler_out_h
        || input_width as u32 != GC570D_WIDTH
        || in_h as u32 != GC570D_HEIGHT;

    let mut value = dev.mmio.readl(GC570D_VIP_GLOBAL_FORMAT);
    dev.mmio
        .writel(GC570D_VIP_GLOBAL_FORMAT, value & !genmask(1, 0));
    value = dev.mmio.readl(GC570D_VIP_GLOBAL_ENABLE);
    dev.mmio.writel(GC570D_VIP_GLOBAL_ENABLE, value | bit(2));

    value = dev.mmio.readl(GC570D_VIP_CHANNEL_CTRL);
    value &= !(genmask(15, 8) | bit(7));
    if scale {
        value |= bit(7);
    }
    dev.mmio.writel(GC570D_VIP_CHANNEL_CTRL, value);
    dev.mmio.writel(GC570D_VIP_CHANNEL_CLOCK, 0);

    dev.mmio.writel(GC570D_VIP_CROP_WIDTH, input_width as u32);
    dev.mmio.writel(GC570D_VIP_OUTPUT_WIDTH, input_width as u32);
    dev.mmio.writel(GC570D_VIP_CROP_HEIGHT, in_h as u32);
    dev.mmio.writel(GC570D_VIP_OUTPUT_HEIGHT, in_h as u32);

    dev.mmio.writel(GC570D_VIP_SCALER_CTRL, 0);
    dev.mmio.writel(
        GC570D_VIP_SCALE_X,
        div_u64((input_width as u64) << 20, out_w as u32) as u32,
    );
    dev.mmio.writel(
        GC570D_VIP_SCALE_Y,
        div_u64((scaler_in_h as u64) << 20, scaler_out_h) as u32,
    );
    dev.mmio.writel(
        GC570D_VIP_INPUT_SIZE,
        (scaler_in_h << 16) | input_width as u32,
    );
    dev.mmio
        .writel(GC570D_VIP_INPUT_X_LAST, ((input_width as u32) - 1) << 16);
    dev.mmio
        .writel(GC570D_VIP_INPUT_Y_LAST, (scaler_in_h - 1) << 16);
    dev.mmio
        .writel(GC570D_VIP_OUTPUT_SIZE, (scaler_out_h << 16) | out_w as u32);
    dev.mmio.writel(GC570D_VIP_SCALER_PHASE, 0x00004040);
    dev.mmio.writel(GC570D_VIP_SCALER_FLAGS, scaler_flags);
    if !dev.video0_dma_active.load(Ordering::SeqCst) {
        dev.mmio.writel(GC570D_VIP_BYPASS, 0);
    }
    dev.mmio.writel(GC570D_VIP_SCALER_CTRL, 3);
    dev.mmio.writel(GC570D_VIP_AUX_1, 0);
    dev.mmio.writel(GC570D_VIP_AUX_0, 0);
    dev.mmio.writel(GC570D_VIP_AUX_2, 0);
    dev.mmio.writel(GC570D_VIP_AUX_3, 0);

    value = dev.mmio.readl(GC570D_VIP_CHANNEL_CTRL);
    dev.mmio.writel(GC570D_VIP_CHANNEL_CTRL, value | bit(0));
    // The colour-default registers are shared with VIP0: preserve the
    // values HDMI IN 1 programmed while its DMA is active.
    if !dev.video0_dma_active.load(Ordering::SeqCst) {
        dev.mmio.writel(GC570D_VIP_COLOR_0, 0);
        // GC570D stream-start defaults selected by the official driver.
        dev.mmio.writel(GC570D_VIP_COLOR_1, 0x000005a0);
        dev.mmio.writel(GC570D_VIP_COLOR_2, 0x00000009);
        dev.mmio.writel(GC570D_VIP_COLOR_3, 0x000c000c);
    }
    value = dev.mmio.readl(GC570D_VIP_GLOBAL_START);
    dev.mmio.writel(GC570D_VIP_GLOBAL_START, value | bit(0));
    let _ = dev.mmio.readl(GC570D_VIP_GLOBAL_START);
}

/// C `gc570d_vip_init`.
pub fn vip_init(dev: &Gc570dDev) -> i32 {
    let mut input_width: u16 = GC570D_WIDTH as u16;
    let mut input_height: u16 = GC570D_HEIGHT as u16;
    let output_width: u16 = match dev.video_width.load(Ordering::SeqCst) {
        0 => GC570D_WIDTH as u16,
        w => w as u16,
    };
    let output_height: u16 = match dev.video_height.load(Ordering::SeqCst) {
        0 => GC570D_HEIGHT as u16,
        h => h as u16,
    };
    let mut interlaced = false;

    let ret = dma_detect_vip1_format(
        dev,
        Some(&mut input_width),
        Some(&mut input_height),
        Some(&mut interlaced),
    );
    if ret != 0 {
        return dev_err_probe(
            dev.dev_name(),
            ret,
            "VIP init requires 480p..1080p or 1080i on channel 1",
        );
    }

    dev.video_input_width
        .store(input_width as u32, Ordering::SeqCst);
    dev.video_input_height
        .store(input_height as u32, Ordering::SeqCst);
    dev.video_input_interlaced
        .store(interlaced, Ordering::SeqCst);
    vip_program_yuy2(
        dev,
        input_width,
        input_height,
        output_width,
        output_height,
        interlaced,
    );
    dev_info(
        dev.dev_name(),
        &format!(
            "VIP channel 1 initialized: {}x{}{} input to {}x{} packed YUY2",
            input_width,
            input_height,
            if interlaced { "i" } else { "p" },
            output_width,
            output_height
        ),
    );
    0
}

/// C `gc570d_vip_registers_show`.
pub fn vip_registers_show(dev: &Gc570dDev) -> String {
    const OFFSETS: [u32; 23] = [
        GC570D_VIP_GLOBAL_FORMAT,
        GC570D_VIP_GLOBAL_ENABLE,
        GC570D_VIP_BYPASS,
        GC570D_VIP_GLOBAL_START,
        GC570D_VIP_COLOR_0,
        GC570D_VIP_COLOR_1,
        GC570D_VIP_COLOR_2,
        GC570D_VIP_COLOR_3,
        GC570D_VIP_CHANNEL_CTRL,
        GC570D_VIP_CHANNEL_CLOCK,
        GC570D_VIP_SCALER_CTRL,
        GC570D_VIP_CROP_WIDTH,
        GC570D_VIP_OUTPUT_WIDTH,
        GC570D_VIP_CROP_HEIGHT,
        GC570D_VIP_OUTPUT_HEIGHT,
        GC570D_VIP_SCALE_X,
        GC570D_VIP_SCALE_Y,
        GC570D_VIP_INPUT_SIZE,
        GC570D_VIP_INPUT_X_LAST,
        GC570D_VIP_INPUT_Y_LAST,
        GC570D_VIP_OUTPUT_SIZE,
        GC570D_VIP_SCALER_PHASE,
        GC570D_VIP_SCALER_FLAGS,
    ];
    let mut out = String::new();
    for off in OFFSETS {
        out.push_str(&format!("0x{:04x} 0x{:08x}\n", off, dev.mmio.readl(off)));
    }
    out
}

/* ------------------------------------------------------------------ */
/* Video0 (channel 0) classification and programming                   */
/* ------------------------------------------------------------------ */

/// C `gc570d_video0_geometry_class`.
pub fn video0_geometry_class(width: u16, height: u16) -> u8 {
    if width < 1921 {
        if width <= 720 && height <= 576 {
            return 0;
        }
        return 1;
    }
    if height < 1080 {
        1
    } else {
        2
    }
}

/// C `gc570d_xilinx_video0_control`: pack the geometry class, profile
/// nibble and HDR enable bit into the Xilinx control word.
pub fn xilinx_video0_control(signal: &Video0Signal, width: u16, height: u16) -> u32 {
    let xilinx_width = if signal.working_mode < 2 {
        signal.vip_width
    } else {
        width
    };
    let xilinx_height = if signal.working_mode < 2 {
        signal.vip_height
    } else {
        height
    };

    let mut control = (((video0_geometry_class(xilinx_width, xilinx_height) as u32) + 2) << 8)
        | match signal.profile {
            Video0Profile::HdrBt2020 => 0x05,
            Video0Profile::SdrRgb => 0x10,
            Video0Profile::SdrYuv420Bt709 => 0x33,
        };
    if signal.profile == Video0Profile::HdrBt2020 {
        control |= bit(16);
    }
    control
}

/// C `gc570d_xilinx_prepare_video0`: select the Xilinx mode and rebuild
/// the packed format/control word, verifying both writes.
pub fn xilinx_prepare_video0(
    dev: &Gc570dDev,
    signal: &Video0Signal,
    output_width: u16,
    output_height: u16,
) -> i32 {
    let mut raw = [0u8; 4];
    let mut last_irq: u32 = 0;
    let mut last_status: u32 = 0;
    let mut mode: u32 = 0;
    let mut verified: u32 = 0;

    // Preserve every unrelated bit in logical register 0x000000.
    let mut ret = xilinx_read32(
        dev,
        0x000000,
        &mut mode,
        &mut raw,
        &mut last_irq,
        &mut last_status,
    );
    if ret != 0 {
        return ret;
    }
    mode = (mode & !genmask(1, 0)) | signal.xilinx_mode as u32;
    ret = xilinx_write32(dev, 0x000000, mode);
    if ret != 0 {
        return ret;
    }
    ret = xilinx_read32(
        dev,
        0x000000,
        &mut verified,
        &mut raw,
        &mut last_irq,
        &mut last_status,
    );
    if ret != 0 {
        return ret;
    }
    if (verified & genmask(1, 0)) != signal.xilinx_mode as u32 {
        return -libc::EIO;
    }

    let mut control: u32 = 0;
    ret = xilinx_read32(
        dev,
        0x000004,
        &mut control,
        &mut raw,
        &mut last_irq,
        &mut last_status,
    );
    if ret != 0 {
        return ret;
    }

    // Do not write logical register 0x08 here; the clock is written later,
    // after programming the VIP scaler block.
    control = xilinx_video0_control(signal, output_width, output_height);
    ret = xilinx_write32(dev, 0x000004, control);
    if ret != 0 {
        return ret;
    }
    ret = xilinx_read32(
        dev,
        0x000004,
        &mut verified,
        &mut raw,
        &mut last_irq,
        &mut last_status,
    );
    if ret != 0 {
        return ret;
    }
    if (verified & (bit(16) | genmask(11, 0))) != control {
        return -libc::EIO;
    }

    0
}

/// C `gc570d_xilinx_program_video0_transform`: rebuild the three
/// format/geometry nibbles in Xilinx register 0x04 at stream start,
/// preserving only the independent enable bit 16.
pub fn xilinx_program_video0_transform(
    dev: &Gc570dDev,
    signal: &Video0Signal,
    output_width: u16,
    output_height: u16,
) -> i32 {
    let mut raw = [0u8; 4];
    let mut last_irq: u32 = 0;
    let mut last_status: u32 = 0;
    let mut control: u32 = 0;
    let mut verified: u32 = 0;

    let mut ret = xilinx_read32(
        dev,
        0x000004,
        &mut control,
        &mut raw,
        &mut last_irq,
        &mut last_status,
    );
    if ret != 0 {
        return ret;
    }
    control = (control & bit(16))
        | (xilinx_video0_control(signal, output_width, output_height) & genmask(11, 0));
    ret = xilinx_write32(dev, 0x000004, control);
    if ret != 0 {
        return ret;
    }
    ret = xilinx_read32(
        dev,
        0x000004,
        &mut verified,
        &mut raw,
        &mut last_irq,
        &mut last_status,
    );
    if ret != 0 {
        return ret;
    }
    if (verified & genmask(11, 0))
        != (xilinx_video0_control(signal, output_width, output_height) & genmask(11, 0))
    {
        return -libc::EIO;
    }

    0
}

/// C `gc570d_vip0_program_yuy2`: program the VIP0 scaler block for the
/// detected channel-0 signal.
pub fn vip0_program_yuy2(
    dev: &Gc570dDev,
    signal: &Video0Signal,
    output_width: u16,
    output_height: u16,
    frame_interval: u32,
) -> i32 {
    let input_width = signal.vip_width;
    let input_height = signal.vip_height;
    let input_field_height = (input_height >> 1) as u32;
    let output_field_height = (output_height >> 1) as u32;
    let mut scaler_in_height = input_field_height;
    let mut scaler_out_height = output_field_height;
    let mut scaler_flags = if (output_width as u32) * 2 < input_width as u32 {
        bit(0)
    } else {
        0
    };
    let scale = input_width != output_width || input_height != output_height;
    // VIP0 consumes a progressive upscale as complete frames; the
    // software-interlace half-height encoding must not be applied there.
    let progressive_upscale = !signal.interlaced && input_height < output_height;

    if input_width == 0 || input_field_height == 0 || output_width == 0 || output_field_height == 0
    {
        return -libc::EINVAL;
    }

    if progressive_upscale {
        scaler_in_height = input_height as u32;
        scaler_out_height = output_height as u32;
    }

    // The official driver preserves every existing 0x1040 bit and sets bit 2.
    let mut value = dev.mmio.readl(GC570D_VIP_GLOBAL_ENABLE);
    dev.mmio.writel(GC570D_VIP_GLOBAL_ENABLE, value | bit(2));

    value = dev.mmio.readl(GC570D_VIP0_CHANNEL_CTRL);
    value &= !(genmask(15, 8) | bit(7) | bit(0));
    dev.mmio.writel(GC570D_VIP0_CHANNEL_CTRL, value);
    let ret = xilinx_program_video0_transform(dev, signal, output_width, output_height);
    if ret != 0 {
        return ret;
    }

    // The official driver selects the input alignment in BAR+0x0004.
    value = dev.mmio.readl(GC570D_VIP_GLOBAL_FORMAT);
    dev.mmio
        .writel(GC570D_VIP_GLOBAL_FORMAT, value & !genmask(1, 0));

    // The first and third operands are the zero-based window origins.
    dev.mmio.writel(GC570D_VIP0_WINDOW_WIDTH, 0);
    dev.mmio
        .writel(GC570D_VIP0_OUTPUT_WIDTH, input_width as u32);
    dev.mmio.writel(GC570D_VIP0_WINDOW_HEIGHT, 0);
    dev.mmio.writel(
        GC570D_VIP0_OUTPUT_HEIGHT,
        if progressive_upscale {
            input_height as u32
        } else {
            ((input_height as u32) & !1) << 15 | input_field_height
        },
    );

    dev.mmio.writel(GC570D_VIP0_SCALER_CTRL, 0);
    dev.mmio.writel(
        GC570D_VIP0_SCALE_X,
        div_u64((input_width as u64) << 20, output_width as u32) as u32,
    );
    dev.mmio.writel(
        GC570D_VIP0_SCALE_Y,
        div_u64((scaler_in_height as u64) << 20, scaler_out_height) as u32,
    );
    dev.mmio.writel(
        GC570D_VIP0_INPUT_SIZE,
        (scaler_in_height << 16) | input_width as u32,
    );
    dev.mmio
        .writel(GC570D_VIP0_INPUT_X_LAST, ((input_width as u32) - 1) << 16);
    dev.mmio
        .writel(GC570D_VIP0_INPUT_Y_LAST, (scaler_in_height - 1) << 16);
    dev.mmio.writel(
        GC570D_VIP0_OUTPUT_SIZE,
        (scaler_out_height << 16) | output_width as u32,
    );
    dev.mmio.writel(GC570D_VIP0_SCALER_PHASE, 0x00004040);
    if scaler_in_height > scaler_out_height * 2 {
        scaler_flags |= bit(4);
    }
    dev.mmio.writel(GC570D_VIP0_SCALER_FLAGS, scaler_flags);

    // The clock is programmed only after the scaler block: prefer the
    // measured source rate; the 25/50 Hz family uses the 50 Hz PLL.
    let clock_interval = if signal.frame_rate == 25 || signal.frame_rate == 50 {
        200000
    } else if signal.frame_rate != 0 {
        166666
    } else {
        frame_interval
    };
    let ret = xilinx_write32(
        dev,
        0x000008,
        if clock_interval == 200000 {
            GC570D_XILINX_50HZ_CLOCK
        } else {
            GC570D_XILINX_60HZ_CLOCK
        },
    );
    if ret != 0 {
        return ret;
    }

    // Equal logical sides take the bypass branch and clear channel bit 7.
    value = dev.mmio.readl(GC570D_VIP0_CHANNEL_CTRL);
    dev.mmio.writel(
        GC570D_VIP0_CHANNEL_CTRL,
        if scale {
            value | bit(7)
        } else {
            value & !bit(7)
        },
    );
    if !dev.video_dma_active.load(Ordering::SeqCst) {
        dev.mmio.writel(
            GC570D_VIP_BYPASS,
            if !scale && signal.working_mode == 2 {
                1
            } else {
                0
            },
        );
    }
    dev.mmio.writel(GC570D_VIP0_SCALER_CTRL, 3);
    dev.mmio.writel(GC570D_VIP_AUX_1, 0);
    dev.mmio.writel(GC570D_VIP_AUX_0, 0);
    dev.mmio.writel(GC570D_VIP_AUX_2, 0);
    dev.mmio.writel(GC570D_VIP_AUX_3, 0);

    value = dev.mmio.readl(GC570D_VIP0_CHANNEL_CTRL);
    dev.mmio.writel(GC570D_VIP0_CHANNEL_CTRL, value | bit(0));
    // The Capture Video path writes zero to all four color defaults (the
    // 0/0x5a0/9/12 values belong exclusively to the auxiliary path).
    if !dev.video_dma_active.load(Ordering::SeqCst) {
        dev.mmio.writel(GC570D_VIP_COLOR_0, 0);
        dev.mmio.writel(GC570D_VIP_COLOR_1, 0);
        dev.mmio.writel(GC570D_VIP_COLOR_2, 0);
        dev.mmio.writel(GC570D_VIP_COLOR_3, 0);
    }
    value = dev.mmio.readl(GC570D_VIP_GLOBAL_START);
    dev.mmio.writel(GC570D_VIP_GLOBAL_START, value | bit(0));
    let _ = dev.mmio.readl(GC570D_VIP_GLOBAL_START);

    0
}

/// C `gc570d_vip0_registers_show`.
pub fn vip0_registers_show(dev: &Gc570dDev) -> String {
    const OFFSETS: [u32; 25] = [
        GC570D_VIP_GLOBAL_FORMAT,
        GC570D_VIP_GLOBAL_ENABLE,
        GC570D_VIP_BYPASS,
        GC570D_VIP_GLOBAL_START,
        GC570D_VIP_COLOR_0,
        GC570D_VIP_COLOR_1,
        GC570D_VIP_COLOR_2,
        GC570D_VIP_COLOR_3,
        GC570D_VIP0_CHANNEL_CTRL,
        GC570D_VIP0_EVENT_STATUS,
        GC570D_VIP0_ACTIVE_STATUS,
        GC570D_VIP0_PERIOD_STATUS,
        GC570D_VIP0_WINDOW_WIDTH,
        GC570D_VIP0_OUTPUT_WIDTH,
        GC570D_VIP0_WINDOW_HEIGHT,
        GC570D_VIP0_OUTPUT_HEIGHT,
        GC570D_VIP0_SCALER_CTRL,
        GC570D_VIP0_SCALE_X,
        GC570D_VIP0_SCALE_Y,
        GC570D_VIP0_INPUT_SIZE,
        GC570D_VIP0_INPUT_X_LAST,
        GC570D_VIP0_INPUT_Y_LAST,
        GC570D_VIP0_OUTPUT_SIZE,
        GC570D_VIP0_SCALER_PHASE,
        GC570D_VIP0_SCALER_FLAGS,
    ];
    let mut out = String::new();
    for off in OFFSETS {
        out.push_str(&format!("0x{:04x} 0x{:08x}\n", off, dev.mmio.readl(off)));
    }
    out
}

/// C `gc570d_vip0_detect_signal` (gc570d-dma.c:377).
///
/// Validates the IT68051 channel-0 input signal, classifies the video0
/// profile, and derives the working mode / Xilinx mode. The 4:2:0
/// horizontal sample count is doubled back to the logical pixel width,
/// exactly like C. All validation returns happen after the page-0
/// restore, mirroring the C `out_restore_page` label placement.
pub fn vip0_detect_signal(dev: &Gc570dDev, signal: &mut Video0Signal) -> i32 {
    let bus = &GC570D_RECEIVER_BUSES[0];
    const REGISTERS: [u8; 7] = [0x19, 0x98, 0x9d, 0x9e, 0xa4, 0xa5, 0x6b];
    let mut value = [0u8; 7];
    let mut last_irq: u32 = 0;
    let mut last_status: u32 = 0;
    let mut width: u16 = 0;
    let mut height: u16 = 0;
    let mut output_color: u8 = 0;
    let mut input_color: u8 = 0;
    let mut colorimetry: u8 = 0;
    let mut extended_colorimetry: u8 = 0;
    let mut ret: i32;

    ret = crate::receiver::it68051_select_page(dev, 0);
    if ret != 0 {
        return ret;
    }
    'read_regs: {
        for (i, reg) in REGISTERS.iter().enumerate() {
            ret = receiver_read8(
                dev,
                bus,
                *reg,
                Some(&mut value[i]),
                Some(&mut last_irq),
                Some(&mut last_status),
            );
            if ret != 0 {
                break 'read_regs;
            }
        }

        width = value[2] as u16 | (((value[3] & 0x3f) as u16) << 8);
        height = value[4] as u16 | (((value[5] & 0x3f) as u16) << 8);
        output_color = (value[6] >> 2) & 0x03;

        ret = crate::receiver::it68051_select_page(dev, 2);
        if ret != 0 {
            break 'read_regs;
        }
        let mut avi15: u8 = 0;
        let mut avi16: u8 = 0;
        let mut avi17: u8 = 0;
        ret = receiver_read8(
            dev,
            bus,
            0x15,
            Some(&mut avi15),
            Some(&mut last_irq),
            Some(&mut last_status),
        );
        if ret != 0 {
            break 'read_regs;
        }
        ret = receiver_read8(
            dev,
            bus,
            0x16,
            Some(&mut avi16),
            Some(&mut last_irq),
            Some(&mut last_status),
        );
        if ret != 0 {
            break 'read_regs;
        }
        ret = receiver_read8(
            dev,
            bus,
            0x17,
            Some(&mut avi17),
            Some(&mut last_irq),
            Some(&mut last_status),
        );
        if ret != 0 {
            break 'read_regs;
        }
        input_color = (avi15 >> 5) & 0x03;
        colorimetry = avi16 >> 6;
        extended_colorimetry = (avi17 >> 4) & 0x07;

        // IT68051 reports the horizontal sample count for YCbCr 4:2:0;
        // expand it back to the logical pixel width (C: width *= 2).
        if input_color == 3 {
            width = width.wrapping_mul(2);
        }
    }

    // out_restore_page:
    let restore_ret = crate::receiver::it68051_select_page(dev, 0);
    if ret == 0 {
        ret = restore_ret;
    }
    if ret != 0 {
        return ret;
    }

    if (value[0] & 0x80) == 0 {
        return -libc::ENOLINK;
    }
    let interlaced: bool = (value[1] & 0x02) != 0
        || height == 240
        || height == 288
        || (width == 1920 && height == 540);
    signal.interlaced = interlaced;
    if interlaced {
        match interlaced_frame_height(width, height) {
            Ok(frame_height) => height = frame_height,
            Err(e) => return e,
        }
    } else if width < 640 || height < 480 || (width & 1) != 0 || (height & 1) != 0 {
        return -libc::ERANGE;
    }
    dev.video0_input_interlaced
        .store(interlaced, Ordering::SeqCst);
    dev.video0_input_frame_rate.store(0, Ordering::SeqCst);

    if colorimetry == 3 && (extended_colorimetry == 5 || extended_colorimetry == 6) {
        if output_color != 0 {
            return -libc::EILSEQ;
        }
        signal.profile = Video0Profile::HdrBt2020;
    } else if input_color == 0 && colorimetry != 3 {
        // Native RGB SDR stays RGB444 on the IT68051 output bus.
        if output_color != 0 {
            return -libc::EILSEQ;
        }
        signal.profile = Video0Profile::SdrRgb;
    } else if input_color != 0 && colorimetry != 3 && output_color == 0 {
        // Full-range SDR YCbCr 4:2:2/4:4:4 converted to RGB444 by the
        // receiver; same SDR RGB transform as native RGB.
        signal.profile = Video0Profile::SdrRgb;
    } else if input_color != 0 && colorimetry != 3 && output_color == 2 {
        // Limited/unspecified-range SDR YCbCr (incl. 4:2:0) stays
        // YCbCr 4:4:4 and takes the no-CSC Xilinx path.
        signal.profile = Video0Profile::SdrYuv420Bt709;
    } else {
        return -libc::ENODATA;
    }

    signal.detected_width = width;
    signal.detected_height = height;
    signal.working_mode = video0_geometry_class(width, height);
    // Above 1920 pixels wide the channel-0 path clamps the VIP side to
    // 1920x1080 because the Xilinx supplies the downscaled image.
    if width > 1920 {
        signal.vip_width = 1920;
        signal.vip_height = 1080;
    } else {
        signal.vip_width = width;
        signal.vip_height = height;
    }

    // Classes 0/1 select Xilinx mode 3 only above 60 Hz, so measure the
    // same read-only receiver timing the passthrough worker uses.
    let mut timing = crate::splitter::SplitterRxTiming::default();
    ret = crate::splitter::measure_rx_timing(dev, 0, &mut timing);
    if ret != 0 && signal.working_mode != 2 {
        return ret;
    }
    signal.frame_rate = if ret != 0 {
        0
    } else {
        normalize_frame_rate(timing.frame_rate as u32)
    };
    signal.xilinx_mode = if signal.working_mode == 2 || signal.frame_rate > 60 {
        3
    } else {
        0
    };
    dev.video0_input_frame_rate
        .store(signal.frame_rate as u32, Ordering::SeqCst);

    // Detection also runs from diagnostic paths, so keep the log rate
    // limited (C dev_info_ratelimited).
    crate::dev::dev_info_ratelimited(
        dev.dev_name(),
        &format!(
            "VIP0 signal validated: {}x{}@{} class={} xilinx_mode={} vip={}x{} profile={} input_color={} C={} EC={} output={}",
            width,
            height,
            signal.frame_rate,
            signal.working_mode,
            signal.xilinx_mode,
            signal.vip_width,
            signal.vip_height,
            signal.profile.name(),
            input_color,
            colorimetry,
            extended_colorimetry,
            if output_color == 0 { "RGB" } else { "YCbCr444" }
        ),
    );

    0
}

/* ------------------------------------------------------------------ */
/* Debugfs write/show handlers (gc570d-dma.c:311-340, 547-582,         */
/* 870-919, 1700-1733)                                                 */
/* ------------------------------------------------------------------ */

/// C `gc570d_vip_init_write` (gc570d-dma.c:311). Returns `Ok(count)` on
/// success (C returns the written byte count) or `Err(-errno)`.
pub fn vip_init_write(dev: &Gc570dDev, input: &str) -> Result<usize, i32> {
    let requested = crate::runtime::kstrtobool_from_user(input)?;
    if !requested {
        return Err(-libc::EINVAL);
    }
    let _guard = dev.capture_lock.lock().unwrap_or_else(|e| e.into_inner());
    if crate::hw::subsystem_busy(dev) {
        return Err(-libc::EBUSY);
    }
    let ret = vip_init(dev);
    if ret != 0 {
        Err(ret)
    } else {
        Ok(input.len())
    }
}

/// C `gc570d_vip0_profile_show` (gc570d-dma.c:547).
pub fn vip0_profile_show(dev: &Gc570dDev) -> String {
    let mut signal = Video0Signal::default();
    let ret = {
        let _guard = dev.capture_lock.lock().unwrap_or_else(|e| e.into_inner());
        vip0_detect_signal(dev, &mut signal)
    };
    if ret != 0 {
        return format!("profile=unsupported error={}\n", ret);
    }

    let width = dev.video0_width.load(Ordering::SeqCst) as u16;
    let height = dev.video0_height.load(Ordering::SeqCst) as u16;
    let mut control = xilinx_video0_control(&signal, width, height);
    if signal.profile == Video0Profile::HdrBt2020 {
        control |= 1 << 16;
    }
    format!(
        "profile={} source={}x{}@{} class={} vip={}x{} xilinx_mode={} output={}x{} xilinx_control=0x{:08x} hdr_lut={}\n",
        signal.profile.name(),
        signal.detected_width,
        signal.detected_height,
        signal.frame_rate,
        signal.working_mode,
        signal.vip_width,
        signal.vip_height,
        signal.xilinx_mode,
        width,
        height,
        control,
        if signal.profile == Video0Profile::HdrBt2020 {
            "required"
        } else {
            "skipped"
        }
    )
}

/// C `gc570d_vip0_init_write` (gc570d-dma.c:870). Returns `Ok(count)` on
/// success (C returns the written byte count) or `Err(-errno)`.
pub fn vip0_init_write(dev: &Gc570dDev, input: &str) -> Result<usize, i32> {
    let requested = crate::runtime::kstrtobool_from_user(input)?;
    if !requested {
        return Err(-libc::EINVAL);
    }
    let mut signal = Video0Signal::default();
    let ret = {
        let _guard = dev.capture_lock.lock().unwrap_or_else(|e| e.into_inner());
        if crate::hw::subsystem_busy(dev) {
            -libc::EBUSY
        } else {
            let ret = vip0_detect_signal(dev, &mut signal);
            if ret == 0 {
                vip0_program_yuy2(
                    dev,
                    &signal,
                    dev.video0_width.load(Ordering::SeqCst) as u16,
                    dev.video0_height.load(Ordering::SeqCst) as u16,
                    dev.video0_frame_interval.load(Ordering::SeqCst),
                )
            } else {
                ret
            }
        }
    };
    if ret != 0 {
        dev_err(
            dev.dev_name(),
            &format!("VIP0 Capture Video initialization failed: {}\n", ret),
        );
        return Err(ret);
    }

    dev_info(
        dev.dev_name(),
        &format!(
            "VIP channel 0 initialized for {}x{} {} input to {}x{} packed YUY2\n",
            signal.detected_width,
            signal.detected_height,
            match signal.profile {
                Video0Profile::HdrBt2020 => "BT.2020 HDR",
                Video0Profile::SdrRgb => "RGB SDR",
                Video0Profile::SdrYuv420Bt709 => "BT.709 YCbCr420 SDR",
            },
            dev.video0_width.load(Ordering::SeqCst),
            dev.video0_height.load(Ordering::SeqCst)
        ),
    );
    Ok(input.len())
}

/// C `gc570d_dma_frame_read` (gc570d-dma.c:1700): `simple_read_from_buffer`
/// over the last diagnostic capture. Returns the bytes read; an empty
/// vector is EOF (C returns 0).
pub fn dma_frame_read(dev: &Gc570dDev, position: u64, count: usize) -> Vec<u8> {
    let _guard = dev.capture_lock.lock().unwrap_or_else(|e| e.into_inner());
    let data = dev.capture_data.lock().unwrap_or_else(|e| e.into_inner());
    let size = dev.capture_size.load(Ordering::SeqCst);
    if position >= size as u64 {
        return Vec::new();
    }
    let pos = position as usize;
    let avail = count.min(size - pos).min(data.len().saturating_sub(pos));
    data[pos..pos + avail].to_vec()
}

/// C `gc570d_dma_status_show` (gc570d-dma.c:1720).
pub fn dma_status_show(dev: &Gc570dDev) -> String {
    let _guard = dev.capture_lock.lock().unwrap_or_else(|e| e.into_inner());
    format!(
        "error={} irq=0x{:08x} index={} control=0x{:08x} changed={} size={} elapsed_us={}\n",
        dev.capture_error.load(Ordering::SeqCst),
        dev.capture_irq.load(Ordering::SeqCst),
        dev.capture_index.load(Ordering::SeqCst),
        dev.capture_control.load(Ordering::SeqCst),
        dev.capture_changed.load(Ordering::SeqCst),
        dev.capture_size.load(Ordering::SeqCst),
        dev.capture_elapsed_us.load(Ordering::SeqCst)
    )
}

/* ------------------------------------------------------------------ */
/* Diagnostic DMA capture engine (gc570d-dma.c:948-1733)               */
/* ------------------------------------------------------------------ */

/// Kernel `%pad` formatting for a dma_addr_t.
fn fmt_pad(addr: u64) -> String {
    if addr >> 32 != 0 {
        format!("0x{:08x}_{:08x}", addr >> 32, addr & 0xffff_ffff)
    } else {
        format!("0x{:08x}", addr)
    }
}

/// C `gc570d_dma_capture_frames_channel` (gc570d-dma.c:948).
///
/// Arms the channel's DMA descriptor ring, waits for frame completions,
/// and copies the captured frames into `dev.capture_data`. All diagnostic
/// dev_info logs of the C original are preserved.
///
/// Memory-safety deviations from C (which trusts the negotiated geometry
/// blindly): the channel-0 scanline SG table must fit into
/// `GC570D_DMA_SG_SIZE` and the frame size must fit into
/// `GC570D_DMA_IMAGE_SIZE`; violations return -EINVAL instead of
/// corrupting the mapping.
pub fn dma_capture_frames_channel(
    dev: &Gc570dDev,
    channel: u32,
    frame_count: u32,
    buffer_count: u32,
) -> i32 {
    use std::sync::atomic::fence;

    if channel > 1
        || frame_count == 0
        || buffer_count == 0
        || buffer_count as usize > GC570D_DMA_BURST_FRAMES
    {
        return -libc::EINVAL;
    }
    if channel == 0 && frame_count as usize > GC570D_DMA_BURST_FRAMES {
        return -libc::EINVAL;
    }
    let dma0_continuous = channel == 0 && frame_count > 1;
    let desc_index = GC570D_DMA0_DESC_INDEX + channel * 0x800;
    let desc_control = GC570D_DMA0_DESC_CONTROL + channel * 0x800;
    let desc_address = GC570D_DMA0_DESC_ADDRESS + channel * 0x800;
    let frame_irq = 1u32 << (channel * 2 + 1);
    let ring_slots: u32 = if channel == 0 {
        GC570D_DMA_BURST_FRAMES as u32
    } else {
        1
    };
    let capture_width = if channel == 0 {
        dev.video0_width.load(Ordering::SeqCst) as u16
    } else {
        dev.video_width.load(Ordering::SeqCst) as u16
    };
    let capture_height = if channel == 0 {
        dev.video0_height.load(Ordering::SeqCst) as u16
    } else {
        dev.video_height.load(Ordering::SeqCst) as u16
    };
    let frame_size = capture_width as usize * capture_height as usize * 2;
    let capture_bytes = (buffer_count.max(ring_slots) as usize) * frame_size;
    let descriptor_bytes = frame_size;
    let inspected_bytes = if channel == 0 {
        ring_slots as usize * descriptor_bytes
    } else {
        capture_bytes
    };
    let sg_alloc_size = ring_slots as usize * GC570D_DMA_SG_SIZE as usize;

    // Safety validations (see the function doc).
    if channel == 0
        && (capture_height as usize * 16 > GC570D_DMA_SG_SIZE as usize
            || frame_size > GC570D_DMA_IMAGE_SIZE as usize)
    {
        return -libc::EINVAL;
    }

    let mut ret: i32;
    let mut irq_status: u32 = 0;
    let mut control: u32 = 0;
    let mut index: u32 = 0;
    let mut completed: u32 = 0;
    let mut changed: usize = 0;
    let mut elapsed_us: i64 = 0;
    let mut signal = Video0Signal::default();

    /* Diagnostic sampling state (C locals, preserved for the logs). */
    let mut vip_event_before = 0u32;
    let mut vip_active_before = 0u32;
    let mut vip_period_before = 0u32;
    let mut vip_event_after = 0u32;
    let mut vip_active_after = 0u32;
    let mut vip_period_after = 0u32;
    let mut dma0_control_before = 0u32;
    let mut dma0_control_publish = [0u32; GC570D_DMA_BURST_FRAMES];
    let mut dma0_index_before_preprocess = 0u32;
    let mut dma0_index_before_publish = 0u32;
    let mut dma0_index_publish = [0u32; GC570D_DMA_BURST_FRAMES];
    let mut dma0_index_after_start = 0u32;
    let mut dma0_index_after_vip = 0u32;
    let mut dma0_vip_event_before_ack = 0u32;
    let mut dma0_vip_event_after_ack = 0u32;
    let mut dma0_vip_poll_ack_before = 0u32;
    let mut dma0_vip_poll_ack_after = 0u32;
    let mut dma0_vip_poll_ack_count = 0u32;
    let mut dma0_poll_index_first = 0u32;
    let mut dma0_poll_index_last = 0u32;
    let mut dma0_poll_index_changes = 0u32;
    let mut dma0_poll_index_low_nonzero = 0u32;
    let mut dma0_poll_control_first = 0u32;
    let mut dma0_poll_control_last = 0u32;
    let mut dma0_poll_control_changes = 0u32;
    let mut dma0_poll_irq_or = 0u32;
    let mut dma0_completion_index = [0u32; GC570D_DMA_BURST_FRAMES];
    let mut dma0_poll_sampled = false;

    let mut slot_image: [Option<crate::dmamap::DmaBuffer>; GC570D_DMA_BURST_FRAMES] =
        [None; GC570D_DMA_BURST_FRAMES];
    let mut slot_sg: [Option<crate::dmamap::DmaBuffer>; GC570D_DMA_BURST_FRAMES] =
        [None; GC570D_DMA_BURST_FRAMES];
    let mut image: Option<crate::dmamap::DmaBuffer> = None;
    let mut sg: Option<crate::dmamap::DmaBuffer> = None;

    let _guard = dev.capture_lock.lock().unwrap_or_else(|e| e.into_inner());

    'out_status: {
        if dev.video_streaming.load(Ordering::SeqCst) || dev.video0_streaming.load(Ordering::SeqCst)
        {
            ret = -libc::EBUSY;
            break 'out_status;
        }
        if dev.audio_prepared.load(Ordering::SeqCst) || dev.audio0_prepared.load(Ordering::SeqCst) {
            ret = -libc::EBUSY;
            break 'out_status;
        }
        // vfree(gc->capture_data); gc->capture_data = NULL; + field reset.
        dev.capture_data
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
        dev.capture_size.store(0, Ordering::SeqCst);
        dev.capture_irq.store(0, Ordering::SeqCst);
        dev.capture_index.store(0, Ordering::SeqCst);
        dev.capture_control.store(0, Ordering::SeqCst);
        dev.capture_changed.store(0, Ordering::SeqCst);
        dev.capture_elapsed_us.store(0, Ordering::SeqCst);
        dev.capture_error.store(0, Ordering::SeqCst);

        if channel == 0 {
            ret = vip0_detect_signal(dev, &mut signal);
        } else {
            ret = dma_validate_format(dev);
        }
        if ret != 0 {
            break 'out_status;
        }

        if channel == 0 {
            dma0_index_before_preprocess = dev.mmio.readl(desc_index);
        }

        control = dev.mmio.readl(desc_control);
        if channel == 0 {
            dma0_control_before = control;
        }
        if control & 0x1f != 0 {
            ret = -libc::EBUSY;
            break 'out_status;
        }

        ret = crate::dmamap::dma_set_mask_and_coherent(dev, u64::MAX);
        if ret != 0 {
            break 'out_status;
        }

        if channel == 0 {
            // Enable the Xilinx preprocessing path before the coherent
            // ring allocations, exactly like the official driver.
            ret = xilinx_prepare_video0(dev, &signal, capture_width, capture_height);
            if ret != 0 {
                break 'out_status;
            }
            if signal.profile == Video0Profile::HdrBt2020 {
                ret = crate::hw::xilinx_load_hdr_lut_3000(dev);
                if ret != 0 {
                    break 'out_status;
                }
            }
            ret = xilinx_prepare_video0(dev, &signal, capture_width, capture_height);
            if ret != 0 {
                break 'out_status;
            }
            dev_info(
                dev.dev_name(),
                &format!(
                    "DMA0 Xilinx {} profile prepared before descriptor allocation\n",
                    if signal.profile == Video0Profile::HdrBt2020 {
                        "HDR preprocessing/LUT"
                    } else {
                        "SDR bypass"
                    }
                ),
            );
        }

        'out_free: {
            if channel == 0 {
                for i in 0..ring_slots as usize {
                    let buf = match crate::dmamap::dma_alloc_coherent(
                        dev,
                        GC570D_DMA_IMAGE_SIZE as usize,
                    ) {
                        Some(b) => b,
                        None => {
                            ret = -libc::ENOMEM;
                            break 'out_free;
                        }
                    };
                    slot_image[i] = Some(buf);
                    let sb =
                        match crate::dmamap::dma_alloc_coherent(dev, GC570D_DMA_SG_SIZE as usize) {
                            Some(b) => b,
                            None => {
                                ret = -libc::ENOMEM;
                                break 'out_free;
                            }
                        };
                    slot_sg[i] = Some(sb);
                    // SAFETY: both mappings are live and exclusively owned
                    // by this function; sizes are the mapped sizes.
                    unsafe {
                        std::ptr::write_bytes(
                            buf.vaddr,
                            GC570D_DMA_SENTINEL,
                            GC570D_DMA_IMAGE_SIZE as usize,
                        );
                        std::ptr::write_bytes(sb.vaddr, 0, GC570D_DMA_SG_SIZE as usize);
                    }
                }
                image = slot_image[0];
                sg = slot_sg[0];
            } else {
                image = match crate::dmamap::dma_alloc_coherent(dev, capture_bytes) {
                    Some(b) => Some(b),
                    None => {
                        ret = -libc::ENOMEM;
                        break 'out_free;
                    }
                };
                sg = match crate::dmamap::dma_alloc_coherent(dev, sg_alloc_size) {
                    Some(b) => Some(b),
                    None => {
                        ret = -libc::ENOMEM;
                        break 'out_free;
                    }
                };
                let ib = image.unwrap();
                let sb = sg.unwrap();
                // SAFETY: live, exclusively owned mappings.
                unsafe {
                    std::ptr::write_bytes(ib.vaddr, GC570D_DMA_SENTINEL, capture_bytes);
                    std::ptr::write_bytes(sb.vaddr, 0, sg_alloc_size);
                }
            }

            crate::dmamap::pci_set_master(dev);
            dev.irq_total.store(0, Ordering::SeqCst);
            dev.irq_dma.store(0, Ordering::SeqCst);
            dev.irq_dma0.store(0, Ordering::SeqCst);
            dev.irq_dma1.store(0, Ordering::SeqCst);
            dev.irq_other.store(0, Ordering::SeqCst);
            dev.irq_other_status.store(0, Ordering::SeqCst);
            dev.dma0_continuous.store(dma0_continuous, Ordering::SeqCst);
            crate::hw::video_irq_get_locked(dev);

            if channel == 0 {
                dev.mmio.writel(GC570D_REG_IRQ_STATUS, frame_irq);
                dev.dma0_completion.reinit();
                dev.dma0_irq_status.store(0, Ordering::SeqCst);
                dma0_index_before_publish = dev.mmio.readl(desc_index);
            }
            let capture_start = std::time::Instant::now();

            'frames: for i in 0..frame_count as usize {
                let mut ring_control: u32 = 0;

                if channel != 0 || i == 0 {
                    for slot in 0..ring_slots as usize {
                        let (sg_slot_dma, frame_dma, sg_slot_ptr) = if channel == 0 {
                            let sb = slot_sg[slot].unwrap();
                            let ib = slot_image[slot].unwrap();
                            (sb.iova, ib.iova, sb.vaddr as *mut u32)
                        } else {
                            let sb = sg.unwrap();
                            let ib = image.unwrap();
                            (
                                sb.iova + slot as u64 * GC570D_DMA_SG_SIZE as u64,
                                ib.iova + (i % buffer_count as usize) as u64 * frame_size as u64,
                                // SAFETY: slot offset within the sg mapping.
                                unsafe {
                                    sb.vaddr.add(slot * GC570D_DMA_SG_SIZE as usize) as *mut u32
                                },
                            )
                        };
                        let slot_address = desc_address + slot as u32 * 0x0c;
                        let mut sg_entries: u32 = 1;

                        if channel == 0 {
                            // One fragment per scanline, published
                            // bottom-to-top with the stream SG flags.
                            for line in 0..capture_height as usize {
                                let line_dma = frame_dma
                                    + (capture_height as usize - 1 - line) as u64
                                        * capture_width as u64
                                        * 2;
                                // SAFETY: line*4+3 < capture_height*4 u32s,
                                // validated against GC570D_DMA_SG_SIZE above.
                                unsafe {
                                    let entry = sg_slot_ptr.add(line * 4);
                                    *entry = line_dma as u32;
                                    *entry.add(1) = (line_dma >> 32) as u32;
                                    *entry.add(2) = (capture_width as u32 * 2) / 4;
                                    *entry.add(3) = GC570D_DMA_STREAM_SG_FLAGS;
                                }
                            }
                            sg_entries = capture_height as u32;
                        } else {
                            // SAFETY: the sg mapping holds at least one
                            // 16-byte descriptor (sg_alloc_size >= SG_SIZE).
                            unsafe {
                                *sg_slot_ptr = frame_dma as u32;
                                *sg_slot_ptr.add(1) = (frame_dma >> 32) as u32;
                                *sg_slot_ptr.add(2) = (descriptor_bytes / 4) as u32;
                                *sg_slot_ptr.add(3) = 0x8000_6000;
                            }
                        }
                        fence(Ordering::Release); // dma_wmb()
                        dev.mmio.writel(slot_address, sg_slot_dma as u32);
                        dev.mmio
                            .writel(slot_address + 4, (sg_slot_dma >> 32) as u32);
                        dev.mmio.writel(slot_address + 8, sg_entries);
                        ring_control |= 1 << (slot + 1);

                        if channel == 0 {
                            let v = dev.mmio.readl(desc_control) | (1 << (slot + 1));
                            dev.mmio.writel(desc_control, v);
                            dma0_control_publish[slot] = dev.mmio.readl(desc_control);
                            dma0_index_publish[slot] = dev.mmio.readl(desc_index);
                        } else {
                            dev.mmio.writel(desc_control, ring_control);
                        }
                    }
                }

                if channel != 0 {
                    dev.mmio.writel(GC570D_REG_IRQ_STATUS, frame_irq);
                    dev.dma_completion.reinit();
                    dev.dma_irq_status.store(0, Ordering::SeqCst);
                }
                fence(Ordering::SeqCst); // wmb()
                if channel == 0 {
                    let v = dev.mmio.readl(desc_control) | 1;
                    dev.mmio.writel(desc_control, v);
                } else {
                    dev.mmio.writel(desc_control, ring_control | 1);
                }
                if channel == 0 {
                    dma0_index_after_start = dev.mmio.readl(desc_index);
                }

                if channel == 0 {
                    dma0_vip_event_before_ack = dev.mmio.readl(GC570D_VIP0_EVENT_STATUS);
                    if dma0_vip_event_before_ack & 0x3 == 0x3 {
                        dev.mmio.writel(GC570D_VIP0_EVENT_STATUS, 1 << 1);
                    }
                    dma0_vip_event_after_ack = dev.mmio.readl(GC570D_VIP0_EVENT_STATUS);
                    ret = vip0_program_yuy2(
                        dev,
                        &signal,
                        capture_width,
                        capture_height,
                        dev.video0_frame_interval.load(Ordering::SeqCst),
                    );
                    if ret != 0 {
                        break 'frames;
                    }
                    dma0_index_after_vip = dev.mmio.readl(desc_index);
                }
                let (image_dma, sg_dma, sg_cpu) = match (image, sg) {
                    (Some(ib), Some(sb)) => (ib.iova, sb.iova, sb.vaddr as *const u32),
                    _ => (0, 0, std::ptr::null()),
                };
                dev_info(
                    dev.dev_name(),
                    &format!(
                        "DMA{} armed image={} sg={} start=0x{:08x} irq_mask=0x{:08x} irq=0x{:08x} reset=0x{:08x} index=0x{:08x} control=0x{:08x} desc0={:08x}:{:08x}/{} sg0={:08x}:{:08x}/{:08x}/{:08x}\n",
                        channel,
                        fmt_pad(image_dma),
                        fmt_pad(sg_dma),
                        dev.mmio.readl(GC570D_REG_DMA_START),
                        dev.mmio.readl(GC570D_REG_IRQ_MASK),
                        dev.mmio.readl(GC570D_REG_IRQ_STATUS),
                        dev.mmio.readl(GC570D_REG_RESET_STATUS),
                        dev.mmio.readl(desc_index),
                        dev.mmio.readl(desc_control),
                        dev.mmio.readl(desc_address + 4),
                        dev.mmio.readl(desc_address),
                        dev.mmio.readl(desc_address + 8),
                        // SAFETY: sg_cpu points at the live sg mapping;
                        // reading the first descriptor is in bounds.
                        unsafe { *sg_cpu.add(1) },
                        unsafe { *sg_cpu },
                        unsafe { *sg_cpu.add(2) },
                        unsafe { *sg_cpu.add(3) }
                    ),
                );
                if channel == 0 {
                    dev_info(
                        dev.dev_name(),
                        &format!(
                            "DMA0 control RMW before={:08x} publish={:08x}/{:08x}/{:08x}/{:08x} start={:08x}\n",
                            dma0_control_before,
                            dma0_control_publish[0],
                            dma0_control_publish[1],
                            dma0_control_publish[2],
                            dma0_control_publish[3],
                            dev.mmio.readl(desc_control)
                        ),
                    );
                    dev_info(
                        dev.dev_name(),
                        &format!(
                            "DMA0 index stages pre_preprocess={:08x} pre_publish={:08x} publish={:08x}/{:08x}/{:08x}/{:08x} post_start={:08x} post_vip={:08x}\n",
                            dma0_index_before_preprocess,
                            dma0_index_before_publish,
                            dma0_index_publish[0],
                            dma0_index_publish[1],
                            dma0_index_publish[2],
                            dma0_index_publish[3],
                            dma0_index_after_start,
                            dma0_index_after_vip
                        ),
                    );
                    dev_info(
                        dev.dev_name(),
                        &format!(
                            "DMA0 official-driver pre-VIP event ACK={:08x}->{:08x}\n",
                            dma0_vip_event_before_ack, dma0_vip_event_after_ack
                        ),
                    );

                    vip_event_before = dev.mmio.readl(GC570D_VIP0_EVENT_STATUS);
                    vip_active_before = dev.mmio.readl(GC570D_VIP0_ACTIVE_STATUS);
                    vip_period_before = dev.mmio.readl(GC570D_VIP0_PERIOD_STATUS);
                    for slot in 0..ring_slots as usize {
                        let sb = slot_sg[slot].unwrap();
                        let ib = slot_image[slot].unwrap();
                        let slot_address = desc_address + slot as u32 * 0x0c;
                        let sg = sb.vaddr as *const u32;
                        let last = (capture_height as usize - 1) * 4;
                        dev_info(
                            dev.dev_name(),
                            &format!(
                                "DMA0 slot{} desc={:08x}:{:08x}/{} sg_first={:08x}:{:08x}/{:08x}/{:08x} sg_last={:08x}:{:08x}/{:08x}/{:08x} image={} sg_dma={}\n",
                                slot,
                                dev.mmio.readl(slot_address + 4),
                                dev.mmio.readl(slot_address),
                                dev.mmio.readl(slot_address + 8),
                                // SAFETY: first/last descriptor reads are
                                // within the validated SG table bounds.
                                unsafe { *sg.add(1) },
                                unsafe { *sg },
                                unsafe { *sg.add(2) },
                                unsafe { *sg.add(3) },
                                unsafe { *sg.add(last + 1) },
                                unsafe { *sg.add(last) },
                                unsafe { *sg.add(last + 2) },
                                unsafe { *sg.add(last + 3) },
                                fmt_pad(ib.iova),
                                fmt_pad(sb.iova)
                            ),
                        );
                    }
                }
                if channel == 0 {
                    dev_info(
                        dev.dev_name(),
                        &format!(
                            "VIP0 armed ctrl={:08x} enable={:08x} aux={:08x}/{:08x}/{:08x}/{:08x} bypass={:08x} start={:08x} window={:08x}/{:08x}/{:08x}/{:08x} scaler={:08x} scale={:08x}/{:08x} size={:08x}/{:08x}\n",
                            dev.mmio.readl(GC570D_VIP0_CHANNEL_CTRL),
                            dev.mmio.readl(GC570D_VIP_GLOBAL_ENABLE),
                            dev.mmio.readl(GC570D_VIP_AUX_0),
                            dev.mmio.readl(GC570D_VIP_AUX_1),
                            dev.mmio.readl(GC570D_VIP_AUX_2),
                            dev.mmio.readl(GC570D_VIP_AUX_3),
                            dev.mmio.readl(GC570D_VIP_BYPASS),
                            dev.mmio.readl(GC570D_VIP_GLOBAL_START),
                            dev.mmio.readl(GC570D_VIP0_WINDOW_WIDTH),
                            dev.mmio.readl(GC570D_VIP0_OUTPUT_WIDTH),
                            dev.mmio.readl(GC570D_VIP0_WINDOW_HEIGHT),
                            dev.mmio.readl(GC570D_VIP0_OUTPUT_HEIGHT),
                            dev.mmio.readl(GC570D_VIP0_SCALER_CTRL),
                            dev.mmio.readl(GC570D_VIP0_SCALE_X),
                            dev.mmio.readl(GC570D_VIP0_SCALE_Y),
                            dev.mmio.readl(GC570D_VIP0_INPUT_SIZE),
                            dev.mmio.readl(GC570D_VIP0_OUTPUT_SIZE)
                        ),
                    );
                }

                if channel == 0 {
                    ret = -libc::ETIMEDOUT;
                    for poll in 0..40 {
                        if dev.dma0_completion.wait_timeout(50) != 0 {
                            ret = 0;
                            break;
                        }
                        let poll_index = dev.mmio.readl(desc_index);
                        let poll_control = dev.mmio.readl(desc_control);
                        let poll_irq = dev.mmio.readl(GC570D_REG_IRQ_STATUS);
                        if !dma0_poll_sampled {
                            dma0_poll_index_first = poll_index;
                            dma0_poll_control_first = poll_control;
                            dma0_poll_sampled = true;
                        } else {
                            if poll_index != dma0_poll_index_last {
                                dma0_poll_index_changes += 1;
                                dev_info(
                                    dev.dev_name(),
                                    &format!(
                                        "DMA0 50-ms poll{} index transition={:08x}->{:08x}\n",
                                        poll, dma0_poll_index_last, poll_index
                                    ),
                                );
                            }
                            if poll_control != dma0_poll_control_last {
                                dma0_poll_control_changes += 1;
                                dev_info(
                                    dev.dev_name(),
                                    &format!(
                                        "DMA0 50-ms poll{} control transition={:08x}->{:08x}\n",
                                        poll, dma0_poll_control_last, poll_control
                                    ),
                                );
                            }
                        }
                        dma0_poll_index_last = poll_index;
                        dma0_poll_control_last = poll_control;
                        if poll_index & 7 != 0 {
                            dma0_poll_index_low_nonzero += 1;
                        }
                        dma0_poll_irq_or |= poll_irq;
                        dma0_vip_poll_ack_before = dev.mmio.readl(GC570D_VIP0_EVENT_STATUS);
                        if dma0_vip_poll_ack_before & 0x3 == 0x3 {
                            dev.mmio.writel(GC570D_VIP0_EVENT_STATUS, 1 << 1);
                            dma0_vip_poll_ack_count += 1;
                        }
                        dma0_vip_poll_ack_after = dev.mmio.readl(GC570D_VIP0_EVENT_STATUS);
                    }
                } else if dev.dma_completion.wait_timeout(2000) == 0 {
                    ret = -libc::ETIMEDOUT;
                } else {
                    ret = 0;
                }
                if channel == 0 {
                    vip_event_after = dev.mmio.readl(GC570D_VIP0_EVENT_STATUS);
                    vip_active_after = dev.mmio.readl(GC570D_VIP0_ACTIVE_STATUS);
                    vip_period_after = dev.mmio.readl(GC570D_VIP0_PERIOD_STATUS);
                }
                irq_status = if channel == 0 {
                    dev.dma0_irq_status.load(Ordering::SeqCst)
                } else {
                    dev.dma_irq_status.load(Ordering::SeqCst)
                };
                control = dev.mmio.readl(desc_control);
                let hardware_index = dev.mmio.readl(desc_index) & 7;
                if ret != 0 || hardware_index == 0 || hardware_index > ring_slots {
                    if ret == 0 {
                        ret = -libc::EIO;
                    }
                    break 'frames;
                }
                if channel == 0 {
                    // frame_count <= GC570D_DMA_BURST_FRAMES for channel 0
                    // (validated above), so the slot always exists.
                    if let Some(slot) = dma0_completion_index.get_mut(i) {
                        *slot = hardware_index;
                    }
                }
                completed += 1;
                dev.mmio.writel(GC570D_REG_IRQ_STATUS, frame_irq);
                if dma0_continuous && i + 1 < frame_count as usize {
                    dev.dma0_completion.reinit();
                    dev.dma0_irq_status.store(0, Ordering::SeqCst);
                    fence(Ordering::Release); // dma_wmb()
                    let v = dev.mmio.readl(desc_control) | (1 << hardware_index);
                    dev.mmio.writel(desc_control, v);
                } else {
                    dev.mmio.writel(desc_control, 0);
                }
            }
            elapsed_us = capture_start.elapsed().as_micros() as i64;
            index = dev.mmio.readl(desc_index) & 7;

            fence(Ordering::Acquire); // dma_rmb()
            if channel == 0 {
                for slot in slot_image.iter().take(ring_slots as usize) {
                    let ib = slot.unwrap();
                    // SAFETY: descriptor_bytes <= IMAGE_SIZE (validated);
                    // the mapping is live.
                    let frame = unsafe { std::slice::from_raw_parts(ib.vaddr, descriptor_bytes) };
                    for &b in frame.iter() {
                        changed += (b != GC570D_DMA_SENTINEL) as usize;
                    }
                }
            } else {
                let ib = image.unwrap();
                // SAFETY: capture_bytes is the mapped size; live mapping.
                let frame = unsafe { std::slice::from_raw_parts(ib.vaddr, capture_bytes) };
                for &b in frame.iter() {
                    changed += (b != GC570D_DMA_SENTINEL) as usize;
                }
            }
            crate::hw::video_irq_put_locked(dev);
            dev.mmio.writel(GC570D_REG_IRQ_STATUS, frame_irq);
            dev.mmio.writel(desc_control, 0);
            if channel == GC570D_DMA_CHANNEL {
                reset_channel(dev, channel);
            } else {
                reset_video_channel(dev, channel);
            }
            crate::dmamap::pci_clear_master(dev);

            if ret != 0 {
                break 'out_free;
            }
            if completed != frame_count {
                ret = -libc::EIO;
                break 'out_free;
            }

            fence(Ordering::Acquire); // dma_rmb()
                                      // vmalloc(capture_bytes) + memcpy from the coherent slots.
            let mut data = vec![0u8; capture_bytes];
            if channel == 0 {
                for (i, slot) in slot_image.iter().enumerate().take(ring_slots as usize) {
                    let ib = slot.unwrap();
                    // SAFETY: frame_size <= IMAGE_SIZE (validated); the
                    // destination slice is exactly frame_size long.
                    unsafe {
                        std::ptr::copy_nonoverlapping(
                            ib.vaddr,
                            data.as_mut_ptr().add(i * frame_size),
                            frame_size,
                        );
                    }
                }
            } else {
                let ib = image.unwrap();
                // SAFETY: capture_bytes is the mapped size.
                unsafe {
                    std::ptr::copy_nonoverlapping(ib.vaddr, data.as_mut_ptr(), capture_bytes);
                }
            }
            *dev.capture_data.lock().unwrap_or_else(|e| e.into_inner()) = data;
            dev.capture_size.store(capture_bytes, Ordering::SeqCst);
        }

        // out_free: release every coherent mapping (C frees sg before
        // image, per slot for channel 0).
        if channel == 0 {
            for i in 0..ring_slots as usize {
                if let Some(b) = slot_sg[i] {
                    crate::dmamap::dma_free_coherent(dev, GC570D_DMA_SG_SIZE as usize, b);
                }
                if let Some(b) = slot_image[i] {
                    crate::dmamap::dma_free_coherent(dev, GC570D_DMA_IMAGE_SIZE as usize, b);
                }
            }
        } else {
            if let Some(b) = sg {
                crate::dmamap::dma_free_coherent(dev, sg_alloc_size, b);
            }
            if let Some(b) = image {
                crate::dmamap::dma_free_coherent(dev, capture_bytes, b);
            }
        }
    }

    // out_status:
    dev.capture_irq.store(irq_status, Ordering::SeqCst);
    dev.capture_index.store(index, Ordering::SeqCst);
    dev.capture_control.store(control, Ordering::SeqCst);
    dev.capture_changed.store(changed, Ordering::SeqCst);
    dev.capture_elapsed_us
        .store(elapsed_us as u64, Ordering::SeqCst);
    dev.capture_error.store(ret, Ordering::SeqCst);
    dev_info(
        dev.dev_name(),
        &format!(
            "DMA{} capture frames={} buffers={} completed={} result={} elapsed_us={} irq=0x{:08x} control=0x{:08x} changed={}/{}\n",
            channel, frame_count, buffer_count, completed, ret, elapsed_us,
            irq_status, control, changed, inspected_bytes
        ),
    );
    if channel == 0 {
        dev_info(
            dev.dev_name(),
            &format!(
                "VIP0 official-driver status event={:08x}->{:08x} active={:08x}->{:08x} period={:08x}->{:08x}\n",
                vip_event_before, vip_event_after,
                vip_active_before, vip_active_after,
                vip_period_before, vip_period_after
            ),
        );
        dev_info(
            dev.dev_name(),
            &format!(
                "VIP0 official-driver 50-ms poll ACK count={} last={:08x}->{:08x}\n",
                dma0_vip_poll_ack_count, dma0_vip_poll_ack_before, dma0_vip_poll_ack_after
            ),
        );
        dev_info(
            dev.dev_name(),
            &format!(
                "DMA0 official-driver-wait polling index={:08x}->{:08x} changes={} low_nonzero={} control={:08x}->{:08x} changes={} irq_or={:08x}\n",
                dma0_poll_index_first, dma0_poll_index_last,
                dma0_poll_index_changes, dma0_poll_index_low_nonzero,
                dma0_poll_control_first, dma0_poll_control_last,
                dma0_poll_control_changes, dma0_poll_irq_or
            ),
        );
        dev_info(
            dev.dev_name(),
            &format!(
                "DMA0 completion indices={}/{}/{}/{}\n",
                dma0_completion_index[0],
                dma0_completion_index[1],
                dma0_completion_index[2],
                dma0_completion_index[3]
            ),
        );
    }
    dev.dma0_continuous.store(false, Ordering::SeqCst);

    ret
}

/// C `gc570d_dma_capture_frames` (gc570d-dma.c:1563).
pub fn dma_capture_frames(dev: &Gc570dDev, frame_count: u32, buffer_count: u32) -> i32 {
    dma_capture_frames_channel(dev, GC570D_DMA_CHANNEL, frame_count, buffer_count)
}

/// C `gc570d_dma0_capture_write` (gc570d-dma.c:1571).
pub fn dma0_capture_write(dev: &Gc570dDev, input: &str) -> Result<usize, i32> {
    let requested = crate::runtime::kstrtobool_from_user(input)?;
    if !requested {
        return Err(-libc::EINVAL);
    }
    let ret = dma_capture_frames_channel(dev, 0, 1, 1);
    if ret != 0 {
        Err(ret)
    } else {
        Ok(input.len())
    }
}

/// C `gc570d_dma0_burst_write` (gc570d-dma.c:1596).
pub fn dma0_burst_write(dev: &Gc570dDev, input: &str) -> Result<usize, i32> {
    let requested = crate::runtime::kstrtobool_from_user(input)?;
    if !requested {
        return Err(-libc::EINVAL);
    }
    let ret = dma_capture_frames_channel(
        dev,
        0,
        GC570D_DMA_BURST_FRAMES as u32,
        GC570D_DMA_BURST_FRAMES as u32,
    );
    if ret != 0 {
        Err(ret)
    } else {
        Ok(input.len())
    }
}

/// C `gc570d_dma_capture_write` (gc570d-dma.c:1623).
pub fn dma_capture_write(dev: &Gc570dDev, input: &str) -> Result<usize, i32> {
    let requested = crate::runtime::kstrtobool_from_user(input)?;
    if !requested {
        return Err(-libc::EINVAL);
    }
    let ret = dma_capture_frames(dev, 1, 1);
    if ret != 0 {
        Err(ret)
    } else {
        Ok(input.len())
    }
}

/// C `gc570d_dma_burst_write` (gc570d-dma.c:1648).
pub fn dma_burst_write(dev: &Gc570dDev, input: &str) -> Result<usize, i32> {
    let requested = crate::runtime::kstrtobool_from_user(input)?;
    if !requested {
        return Err(-libc::EINVAL);
    }
    let ret = dma_capture_frames(
        dev,
        GC570D_DMA_BURST_FRAMES as u32,
        GC570D_DMA_BURST_FRAMES as u32,
    );
    if ret != 0 {
        Err(ret)
    } else {
        Ok(input.len())
    }
}

/// C `gc570d_dma_stress_write` (gc570d-dma.c:1674).
pub fn dma_stress_write(dev: &Gc570dDev, input: &str) -> Result<usize, i32> {
    let requested = crate::runtime::kstrtobool_from_user(input)?;
    if !requested {
        return Err(-libc::EINVAL);
    }
    let ret = dma_capture_frames(
        dev,
        GC570D_DMA_STRESS_FRAMES,
        GC570D_DMA_BURST_FRAMES as u32,
    );
    if ret != 0 {
        Err(ret)
    } else {
        Ok(input.len())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dev::PciDev;
    use crate::mmio::{Mmio, MockMmio};
    use everlive_core::vfio::VfioContext;
    use std::collections::HashMap;
    use std::sync::atomic::AtomicBool;
    use std::sync::{Arc, Mutex};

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

    /// Test rig: mock BAR0 + device models for the I2C1 receiver, the I2C3
    /// Xilinx bridge (latching register map) and the RESET_STATUS
    /// completion bits.
    struct Rig {
        dev: Arc<Gc570dDev>,
        mock: Arc<MockMmio>,
        xilinx: Arc<Mutex<HashMap<u32, u32>>>,
        receiver: Arc<Mutex<HashMap<u8, u8>>>,
    }

    fn make_rig(latch_xilinx: bool) -> Rig {
        let mock = Arc::new(MockMmio::new(0x2000));
        let xilinx = Arc::new(Mutex::new(HashMap::new()));
        let receiver = Arc::new(Mutex::new(HashMap::new()));
        let pending = Arc::new(Mutex::new(0u32));

        let x2 = Arc::clone(&xilinx);
        let r2 = Arc::clone(&receiver);
        let p2 = Arc::clone(&pending);
        // RESET_STATUS status bits latch on real hardware; the mock
        // register file overwrites on write, so accumulate separately.
        let reset_acc = Arc::new(Mutex::new(0u32));
        let ra2 = Arc::clone(&reset_acc);
        mock.set_hook(Some(Box::new(move |m: &MockMmio, off: u32, val: u32| {
            // --- RESET_STATUS completion emulation ---
            if off == GC570D_REG_RESET_STATUS {
                let mut acc = ra2.lock().unwrap();
                *acc |= val;
                for b in 0..32 {
                    if val & (1 << b) != 0 && b < 8 {
                        *acc |= 1 << (b + 3);
                    }
                }
                m.set_reg(GC570D_REG_RESET_STATUS, *acc);
                return;
            }
            // --- I2C1 receiver (channel 1 / IT6802) ---
            let i2c1 = GC570D_REG_I2C1_BASE;
            if (i2c1..i2c1 + 0x40).contains(&off) {
                if off == i2c1 + GC570D_I2C_COMMAND && val == GC570D_I2C_READ_COMMAND {
                    let addr = m.get_reg(i2c1 + GC570D_I2C_ADDRESS) as u8;
                    let v = r2.lock().unwrap().get(&addr).copied().unwrap_or(0);
                    m.set_reg(i2c1 + GC570D_I2C_STATUS, GC570D_I2C_READ_OK);
                    m.set_reg(i2c1 + GC570D_I2C_READ_FIFO, v as u32);
                    m.raise_irq(GC570D_IRQ_I2C1);
                } else if off == i2c1 + GC570D_I2C_COMMAND && val == GC570D_I2C_WRITE_COMMAND {
                    let addr = m.get_reg(i2c1 + GC570D_I2C_ADDRESS) as u8;
                    let v = m.get_reg(i2c1 + GC570D_I2C_WRITE_FIFO) as u8;
                    r2.lock().unwrap().insert(addr, v);
                    m.set_reg(i2c1 + GC570D_I2C_STATUS, GC570D_I2C_WRITE_OK);
                    m.raise_irq(GC570D_IRQ_I2C1);
                }
                return;
            }
            // --- I2C3 Xilinx bridge ---
            if off == GC570D_REG_I2C3_WRITE_FIFO {
                *p2.lock().unwrap() = val;
            } else if off == GC570D_REG_I2C3_COMMAND && val == GC570D_I2C_WRITE_COMMAND {
                let addr = m.get_reg(GC570D_REG_I2C3_ADDRESS);
                let v = *p2.lock().unwrap();
                if latch_xilinx {
                    x2.lock().unwrap().insert(addr, v);
                }
                m.set_reg(GC570D_REG_I2C3_STATUS, GC570D_I2C_WRITE_OK);
                m.raise_irq(GC570D_IRQ_I2C3);
            } else if off == GC570D_REG_I2C3_COMMAND && val == GC570D_I2C_READ_COMMAND {
                let addr = m.get_reg(GC570D_REG_I2C3_ADDRESS);
                let v = if latch_xilinx {
                    x2.lock().unwrap().get(&addr).copied().unwrap_or(0)
                } else {
                    0
                };
                m.set_reg(GC570D_REG_I2C3_STATUS, GC570D_I2C_READ_OK);
                m.set_reg(GC570D_REG_I2C3_READ_FIFO, v);
                m.raise_irq(GC570D_IRQ_I2C3);
            }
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
        Rig {
            dev,
            mock,
            xilinx,
            receiver,
        }
    }

    fn signal_1080p60() -> Video0Signal {
        Video0Signal {
            profile: Video0Profile::SdrRgb,
            detected_width: 1920,
            detected_height: 1080,
            vip_width: 1920,
            vip_height: 1080,
            frame_rate: 60,
            working_mode: 1,
            xilinx_mode: 0,
            interlaced: false,
        }
    }

    /* ---- Pure helpers ---- */

    #[test]
    fn interlaced_frame_height_conventions() {
        assert_eq!(interlaced_frame_height(1920, 240), Ok(480));
        assert_eq!(interlaced_frame_height(1920, 288), Ok(576));
        assert_eq!(interlaced_frame_height(1920, 540), Ok(1080));
        assert_eq!(interlaced_frame_height(1280, 480), Ok(480));
        assert_eq!(interlaced_frame_height(1920, 1080), Ok(1080));
        assert_eq!(interlaced_frame_height(639, 480), Err(-libc::ERANGE));
        assert_eq!(interlaced_frame_height(1921, 480), Err(-libc::ERANGE));
        assert_eq!(interlaced_frame_height(641, 480), Err(-libc::ERANGE));
        assert_eq!(interlaced_frame_height(1920, 500), Err(-libc::EINVAL));
    }

    #[test]
    fn normalize_frame_rate_families() {
        assert_eq!(normalize_frame_rate(0), 0);
        assert_eq!(normalize_frame_rate(60), 60);
        assert_eq!(normalize_frame_rate(58), 60);
        assert_eq!(normalize_frame_rate(57), 60); // delta 3 accepted
        assert_eq!(normalize_frame_rate(56), 0); // delta 4 rejected
        assert_eq!(normalize_frame_rate(24), 24);
        assert_eq!(normalize_frame_rate(23), 24);
        assert_eq!(normalize_frame_rate(27), 25); // nearest family wins
        assert_eq!(normalize_frame_rate(50), 50);
        assert_eq!(normalize_frame_rate(100), 100);
        assert_eq!(normalize_frame_rate(119), 120);
        assert_eq!(normalize_frame_rate(125), 0);
    }

    #[test]
    fn geometry_class_boundaries() {
        assert_eq!(video0_geometry_class(720, 576), 0);
        assert_eq!(video0_geometry_class(640, 480), 0);
        assert_eq!(video0_geometry_class(1280, 720), 1);
        assert_eq!(video0_geometry_class(1920, 1080), 1);
        assert_eq!(video0_geometry_class(1920, 540), 1);
        assert_eq!(video0_geometry_class(1921, 1080), 2);
        assert_eq!(video0_geometry_class(3840, 2160), 2);
        assert_eq!(video0_geometry_class(2560, 1072), 1);
    }

    #[test]
    fn xilinx_control_word_packing() {
        // 1920x1080 class 1: (1+2)<<8 | nibble — matches the C mode constants.
        let mut s = signal_1080p60();
        assert_eq!(xilinx_video0_control(&s, 1920, 1080), 0x310);
        s.profile = Video0Profile::HdrBt2020;
        assert_eq!(xilinx_video0_control(&s, 1920, 1080), 0x305 | bit(16));
        s.profile = Video0Profile::SdrYuv420Bt709;
        assert_eq!(xilinx_video0_control(&s, 1920, 1080), 0x333);
        // Working mode 2 uses the output geometry, not vip_width/height.
        let mut s2 = signal_1080p60();
        s2.working_mode = 2;
        s2.vip_width = 640;
        s2.vip_height = 480;
        assert_eq!(xilinx_video0_control(&s2, 3840, 2160), (2 + 2) << 8 | 0x10);
        // Class 0 geometry: (0+2)<<8.
        let mut s3 = signal_1080p60();
        s3.vip_width = 720;
        s3.vip_height = 576;
        assert_eq!(xilinx_video0_control(&s3, 0, 0), 2 << 8 | 0x10);
    }

    /* ---- Reset sequencing ---- */

    #[test]
    fn reset_audio_channel_polls_completion() {
        let rig = make_rig(true);
        reset_audio_channel(&rig.dev, 0);
        // The device model set the audio reset status bit.
        assert_eq!(rig.mock.get_reg(GC570D_REG_RESET_STATUS) & bit(8), bit(8));
    }

    #[test]
    fn reset_video_channel1_skips_xilinx_prefix() {
        let rig = make_rig(true);
        reset_video_channel(&rig.dev, 1);
        assert_eq!(rig.mock.get_reg(GC570D_REG_RESET_STATUS) & bit(4), bit(4));
        // No Xilinx traffic for channel 1.
        assert!(rig.xilinx.lock().unwrap().is_empty());
    }

    #[test]
    fn reset_channel0_runs_xilinx_prefix_then_both_resets() {
        let rig = make_rig(true);
        reset_channel(&rig.dev, 0);
        // Xilinx 0xfc toggled 0 -> 1 (latching model keeps the last value).
        assert_eq!(rig.xilinx.lock().unwrap().get(&0xfc), Some(&1));
        let status = rig.mock.get_reg(GC570D_REG_RESET_STATUS);
        assert_eq!(status & bit(3), bit(3)); // video reset done
        assert_eq!(status & bit(8), bit(8)); // audio reset done
    }

    /* ---- VIP1 format detection ---- */

    fn receiver_1080p60(rig: &Rig) {
        let mut r = rig.receiver.lock().unwrap();
        r.insert(0x0a, 0x80); // signal present
        r.insert(0x99, 0x00); // progressive
        r.insert(0x9e, 0x80); // hactive low (1920 = 0x780)
        r.insert(0x9f, 0x07); // hactive high
        r.insert(0xa4, 0x40); // vactive high nibble (1080 = 0x438)
        r.insert(0xa5, 0x38); // vactive low
    }

    #[test]
    fn detect_vip1_1080p60() {
        let rig = make_rig(true);
        receiver_1080p60(&rig);
        let mut w: u16 = 0;
        let mut h: u16 = 0;
        let mut interlaced = true;
        let ret =
            dma_detect_vip1_format(&rig.dev, Some(&mut w), Some(&mut h), Some(&mut interlaced));
        assert_eq!(ret, 0);
        assert_eq!((w, h, interlaced), (1920, 1080, false));
    }

    #[test]
    fn detect_vip1_1080i_normalizes_frame_height() {
        let rig = make_rig(true);
        {
            let mut r = rig.receiver.lock().unwrap();
            r.insert(0x0a, 0x80);
            r.insert(0x99, 0x00);
            r.insert(0x9e, 0x80);
            r.insert(0x9f, 0x07);
            r.insert(0xa4, 0x20); // vactive = (0x20<<4)|0x1c = 540
            r.insert(0xa5, 0x1c);
        }
        let mut w: u16 = 0;
        let mut h: u16 = 0;
        let mut interlaced = false;
        let ret =
            dma_detect_vip1_format(&rig.dev, Some(&mut w), Some(&mut h), Some(&mut interlaced));
        assert_eq!(ret, 0);
        assert_eq!((w, h, interlaced), (1920, 1080, true));
    }

    #[test]
    fn detect_vip1_no_signal_is_enolink() {
        let rig = make_rig(true);
        rig.receiver.lock().unwrap().insert(0x0a, 0x00);
        assert_eq!(dma_validate_format(&rig.dev), -libc::ENOLINK);
    }

    #[test]
    fn detect_vip1_out_of_range_is_erange() {
        let rig = make_rig(true);
        {
            let mut r = rig.receiver.lock().unwrap();
            r.insert(0x0a, 0x80);
            r.insert(0x99, 0x00);
            r.insert(0x9e, 0x80);
            r.insert(0x9f, 0x07);
            r.insert(0xa4, 0x40);
            r.insert(0xa5, 0x3a); // vactive = 1082 > 1080
        }
        assert_eq!(dma_validate_format(&rig.dev), -libc::ERANGE);
    }

    /* ---- VIP1 programming ---- */

    #[test]
    fn vip_program_yuy2_identity_1080p() {
        let rig = make_rig(true);
        vip_program_yuy2(&rig.dev, 1920, 1080, 0, 0, false);
        let m = &rig.mock;
        // No scaling: channel bit 7 clear, bit 0 set at the end.
        let ctrl = m.get_reg(GC570D_VIP_CHANNEL_CTRL);
        assert_eq!(ctrl & bit(7), 0);
        assert_eq!(ctrl & bit(0), bit(0));
        assert_eq!(m.get_reg(GC570D_VIP_SCALE_X), 1 << 20);
        assert_eq!(m.get_reg(GC570D_VIP_SCALE_Y), 1 << 20);
        assert_eq!(m.get_reg(GC570D_VIP_INPUT_SIZE), (1080 << 16) | 1920);
        assert_eq!(m.get_reg(GC570D_VIP_OUTPUT_SIZE), (1080 << 16) | 1920);
        assert_eq!(m.get_reg(GC570D_VIP_SCALER_CTRL), 3);
        assert_eq!(m.get_reg(GC570D_VIP_SCALER_PHASE), 0x4040);
        // Stream-start color defaults (video0 not active).
        assert_eq!(m.get_reg(GC570D_VIP_COLOR_1), 0x5a0);
        assert_eq!(m.get_reg(GC570D_VIP_COLOR_2), 9);
        assert_eq!(m.get_reg(GC570D_VIP_COLOR_3), 0x000c000c);
        assert_eq!(m.get_reg(GC570D_VIP_BYPASS), 0);
        assert_eq!(m.get_reg(GC570D_VIP_GLOBAL_START) & bit(0), bit(0));
        assert_eq!(m.get_reg(GC570D_VIP_GLOBAL_ENABLE) & bit(2), bit(2));
    }

    #[test]
    fn vip_program_yuy2_scaling_sets_bit7() {
        let rig = make_rig(true);
        vip_program_yuy2(&rig.dev, 1280, 720, 0, 0, false);
        let m = &rig.mock;
        assert_eq!(m.get_reg(GC570D_VIP_CHANNEL_CTRL) & bit(7), bit(7));
        // div_u64(1280<<20, 1920) = 0xAAAAA.
        assert_eq!(m.get_reg(GC570D_VIP_SCALE_X), 0x000a_aaaa);
        assert_eq!(m.get_reg(GC570D_VIP_CROP_WIDTH), 1280);
        assert_eq!(m.get_reg(GC570D_VIP_CROP_HEIGHT), 720);
    }

    #[test]
    fn vip_program_yuy2_preserves_shared_regs_when_video0_active() {
        let rig = make_rig(true);
        rig.dev.video0_dma_active.store(true, Ordering::SeqCst);
        rig.mock.set_reg(GC570D_VIP_BYPASS, 0xdead);
        rig.mock.set_reg(GC570D_VIP_COLOR_1, 0xbeef);
        vip_program_yuy2(&rig.dev, 1920, 1080, 0, 0, false);
        assert_eq!(rig.mock.get_reg(GC570D_VIP_BYPASS), 0xdead);
        assert_eq!(rig.mock.get_reg(GC570D_VIP_COLOR_1), 0xbeef);
    }

    #[test]
    fn vip_init_detects_and_programs() {
        let rig = make_rig(true);
        receiver_1080p60(&rig);
        assert_eq!(vip_init(&rig.dev), 0);
        assert_eq!(rig.dev.video_input_width.load(Ordering::SeqCst), 1920);
        assert_eq!(rig.dev.video_input_height.load(Ordering::SeqCst), 1080);
        assert!(!rig.dev.video_input_interlaced.load(Ordering::SeqCst));
        assert_eq!(rig.mock.get_reg(GC570D_VIP_CHANNEL_CTRL) & bit(0), bit(0));
    }

    #[test]
    fn vip_init_no_signal_returns_err() {
        let rig = make_rig(true);
        rig.receiver.lock().unwrap().insert(0x0a, 0x00);
        assert_eq!(vip_init(&rig.dev), -libc::ENOLINK);
    }

    /* ---- Xilinx prepare / VIP0 programming ---- */

    #[test]
    fn xilinx_prepare_video0_latches_mode_and_control() {
        let rig = make_rig(true);
        rig.xilinx.lock().unwrap().insert(0x000000, 0xABCD);
        let mut s = signal_1080p60();
        s.xilinx_mode = 3;
        assert_eq!(xilinx_prepare_video0(&rig.dev, &s, 1920, 1080), 0);
        let x = rig.xilinx.lock().unwrap();
        // Mode: unrelated bits preserved, low 2 bits replaced.
        assert_eq!(x.get(&0x000000), Some(&((0xABCD & !3) | 3)));
        // Control word for SDR RGB 1080p class 1.
        assert_eq!(x.get(&0x000004), Some(&0x310));
    }

    #[test]
    fn xilinx_prepare_video0_verify_failure_is_eio() {
        let rig = make_rig(false); // reads always return 0: nothing latches
        let mut s = signal_1080p60();
        s.xilinx_mode = 3;
        assert_eq!(xilinx_prepare_video0(&rig.dev, &s, 1920, 1080), -libc::EIO);
    }

    #[test]
    fn vip0_program_yuy2_1080p60() {
        let rig = make_rig(true);
        let s = signal_1080p60();
        assert_eq!(vip0_program_yuy2(&rig.dev, &s, 1920, 1080, 166666), 0);
        let m = &rig.mock;
        // Software-interlace field encoding: (1080 & ~1) << 15 | 540.
        assert_eq!(
            m.get_reg(GC570D_VIP0_OUTPUT_HEIGHT),
            ((1080u32 & !1) << 15) | 540
        );
        assert_eq!(m.get_reg(GC570D_VIP0_SCALE_X), 1 << 20);
        assert_eq!(m.get_reg(GC570D_VIP0_SCALE_Y), 1 << 20);
        assert_eq!(m.get_reg(GC570D_VIP0_SCALER_CTRL), 3);
        // 60 Hz family -> 60 Hz PLL clock at Xilinx register 0x08.
        assert_eq!(
            rig.xilinx.lock().unwrap().get(&0x000008),
            Some(&GC570D_XILINX_60HZ_CLOCK)
        );
        // Transform rebuilt in register 0x04 (SDR RGB control nibble).
        assert_eq!(
            rig.xilinx.lock().unwrap().get(&0x000004),
            Some(&(0x310 & genmask(11, 0)))
        );
        // Equal sides, working mode 1: bypass 0; VIP0 color defaults zero.
        assert_eq!(m.get_reg(GC570D_VIP_BYPASS), 0);
        assert_eq!(m.get_reg(GC570D_VIP_COLOR_1), 0);
        assert_eq!(m.get_reg(GC570D_VIP0_CHANNEL_CTRL) & bit(0), bit(0));
        assert_eq!(m.get_reg(GC570D_VIP0_CHANNEL_CTRL) & bit(7), 0);
    }

    #[test]
    fn vip0_program_yuy2_50hz_uses_50hz_pll() {
        let rig = make_rig(true);
        let mut s = signal_1080p60();
        s.frame_rate = 50;
        assert_eq!(vip0_program_yuy2(&rig.dev, &s, 1920, 1080, 166666), 0);
        assert_eq!(
            rig.xilinx.lock().unwrap().get(&0x000008),
            Some(&GC570D_XILINX_50HZ_CLOCK)
        );
    }

    #[test]
    fn vip0_program_yuy2_unknown_rate_uses_frame_interval() {
        let rig = make_rig(true);
        let mut s = signal_1080p60();
        s.frame_rate = 0;
        // frame_interval 200000 selects the 50 Hz PLL.
        assert_eq!(vip0_program_yuy2(&rig.dev, &s, 1920, 1080, 200000), 0);
        assert_eq!(
            rig.xilinx.lock().unwrap().get(&0x000008),
            Some(&GC570D_XILINX_50HZ_CLOCK)
        );
    }

    #[test]
    fn vip0_program_yuy2_equal_mode2_bypasses() {
        let rig = make_rig(true);
        let mut s = signal_1080p60();
        s.working_mode = 2;
        assert_eq!(vip0_program_yuy2(&rig.dev, &s, 1920, 1080, 166666), 0);
        assert_eq!(rig.mock.get_reg(GC570D_VIP_BYPASS), 1);
    }

    #[test]
    fn vip0_program_yuy2_progressive_upscale_uses_full_heights() {
        let rig = make_rig(true);
        let mut s = signal_1080p60();
        s.vip_width = 1280;
        s.vip_height = 720;
        s.detected_width = 1280;
        s.detected_height = 720;
        assert_eq!(vip0_program_yuy2(&rig.dev, &s, 1920, 1080, 166666), 0);
        let m = &rig.mock;
        // Progressive upscale: full heights, not the field encoding.
        assert_eq!(m.get_reg(GC570D_VIP0_OUTPUT_HEIGHT), 720);
        assert_eq!(
            m.get_reg(GC570D_VIP0_SCALE_Y),
            div_u64((720u64) << 20, 1080) as u32
        );
        // Scaling: channel bit 7 set.
        assert_eq!(m.get_reg(GC570D_VIP0_CHANNEL_CTRL) & bit(7), bit(7));
    }

    #[test]
    fn vip0_program_yuy2_rejects_zero_geometry() {
        let rig = make_rig(true);
        let s = Video0Signal::default();
        assert_eq!(
            vip0_program_yuy2(&rig.dev, &s, 1920, 1080, 166666),
            -libc::EINVAL
        );
    }

    /* ---- Register shows ---- */

    #[test]
    fn vip_register_shows_line_counts() {
        let rig = make_rig(true);
        assert_eq!(vip_registers_show(&rig.dev).lines().count(), 23);
        assert_eq!(vip0_registers_show(&rig.dev).lines().count(), 25);
        let out = vip_registers_show(&rig.dev);
        assert!(out.starts_with("0x0004 0x00000000\n"));
    }

    /* -------------------------------------------------------------- */
    /* vip0_detect_signal (I2C0 rig: receiver 0x90 + splitter 0x70)   */
    /* -------------------------------------------------------------- */

    struct Rig0 {
        dev: Arc<Gc570dDev>,
        mock: Arc<MockMmio>,
        receiver: Arc<Mutex<HashMap<u8, u8>>>,
        splitter: Arc<Mutex<HashMap<u8, u8>>>,
        #[allow(dead_code)]
        xilinx: Arc<Mutex<HashMap<u32, u32>>>,
    }

    /// Rig modeling the I2C0 controller (base 0x180, IRQ BIT(11)) with two
    /// slaves: the IT68051 receiver (0x90) and the video splitter (0x70).
    fn make_rig0() -> Rig0 {
        let mock = Arc::new(MockMmio::new(0x2000));
        let receiver = Arc::new(Mutex::new(HashMap::new()));
        let splitter = Arc::new(Mutex::new(HashMap::new()));
        let xilinx = Arc::new(Mutex::new(HashMap::new()));
        let pending_x = Arc::new(Mutex::new(0u32));
        let r2 = Arc::clone(&receiver);
        let s2 = Arc::clone(&splitter);
        let x2 = Arc::clone(&xilinx);
        let p2 = Arc::clone(&pending_x);
        let base = GC570D_RECEIVER_BUSES[0].base;
        let irq = GC570D_RECEIVER_BUSES[0].irq;
        mock.set_hook(Some(Box::new(move |m: &MockMmio, off: u32, val: u32| {
            // --- I2C3 Xilinx bridge (latching, like make_rig(true)) ---
            if off == GC570D_REG_I2C3_WRITE_FIFO {
                *p2.lock().unwrap() = val;
                return;
            }
            if off == GC570D_REG_I2C3_COMMAND && val == GC570D_I2C_WRITE_COMMAND {
                let addr = m.get_reg(GC570D_REG_I2C3_ADDRESS);
                let v = *p2.lock().unwrap();
                x2.lock().unwrap().insert(addr, v);
                m.set_reg(GC570D_REG_I2C3_STATUS, GC570D_I2C_WRITE_OK);
                m.raise_irq(GC570D_IRQ_I2C3);
                return;
            }
            if off == GC570D_REG_I2C3_COMMAND && val == GC570D_I2C_READ_COMMAND {
                let addr = m.get_reg(GC570D_REG_I2C3_ADDRESS);
                let v = x2.lock().unwrap().get(&addr).copied().unwrap_or(0);
                m.set_reg(GC570D_REG_I2C3_STATUS, GC570D_I2C_READ_OK);
                m.set_reg(GC570D_REG_I2C3_READ_FIFO, v);
                m.raise_irq(GC570D_IRQ_I2C3);
                return;
            }
            if off != base + GC570D_I2C_COMMAND {
                return;
            }
            if val == GC570D_I2C_READ_COMMAND {
                let slave = m.get_reg(base + GC570D_I2C_SLAVE) as u8;
                let addr = m.get_reg(base + GC570D_I2C_ADDRESS) as u8;
                let v = if slave == (GC570D_I2C_RECEIVER_ADDR8 as u8 | 1) {
                    *r2.lock().unwrap().get(&addr).unwrap_or(&0)
                } else if slave == (0x70 | 1) {
                    *s2.lock().unwrap().get(&addr).unwrap_or(&0)
                } else {
                    0
                };
                m.set_reg(base + GC570D_I2C_READ_FIFO, v as u32);
                m.set_reg(base + GC570D_I2C_STATUS, GC570D_I2C_READ_OK);
                m.raise_irq(irq);
            } else if val == GC570D_I2C_WRITE_COMMAND {
                let slave = m.get_reg(base + GC570D_I2C_SLAVE) as u8;
                let addr = m.get_reg(base + GC570D_I2C_ADDRESS) as u8;
                let v = m.get_reg(base + GC570D_I2C_WRITE_FIFO) as u8;
                if slave == GC570D_I2C_RECEIVER_ADDR8 as u8 {
                    r2.lock().unwrap().insert(addr, v);
                } else if slave == 0x70 {
                    s2.lock().unwrap().insert(addr, v);
                }
                m.set_reg(base + GC570D_I2C_STATUS, GC570D_I2C_WRITE_OK);
                m.raise_irq(irq);
            }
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
        Rig0 {
            dev,
            mock,
            receiver,
            splitter,
            xilinx,
        }
    }

    fn r0(rig: &Rig0, addr: u8, val: u8) {
        rig.receiver.lock().unwrap().insert(addr, val);
    }

    fn s0(rig: &Rig0, addr: u8, val: u8) {
        rig.splitter.lock().unwrap().insert(addr, val);
    }

    /// Splitter timing for 1920x1080 with counter sample 342 (as in the
    /// receiver.rs tests) and rclk 90000 -> pixel clock 144167 kHz.
    fn setup_splitter0_1080p(rig: &Rig0) {
        s0(rig, 0x9a, 0x01);
        s0(rig, 0x99, 0x56);
        s0(rig, 0x9c, 0x08);
        s0(rig, 0x9b, 0x98); // htotal 2200
        s0(rig, 0x9e, 0x07);
        s0(rig, 0x9d, 0x80); // hactive 1920
        s0(rig, 0xa1, 0x00);
        s0(rig, 0xa0, 0x2c);
        s0(rig, 0x9f, 0x2c);
        s0(rig, 0xaa, 0x00);
        s0(rig, 0xa3, 0x04);
        s0(rig, 0xa2, 0x65); // vtotal 1125
        s0(rig, 0xa5, 0x04);
        s0(rig, 0xa4, 0x38); // vactive 1080
        s0(rig, 0xa8, 0x00);
        s0(rig, 0xa7, 0x04);
        s0(rig, 0xa6, 0x05);
        s0(rig, 0x98, 0x00);
        rig.dev.splitter_rclk.store(90000, Ordering::SeqCst);
    }

    /// Receiver registers for a locked 1920x1080 RGB source.
    fn setup_receiver0_1080p_rgb(rig: &Rig0) {
        r0(rig, 0x19, 0x80); // locked
        r0(rig, 0x98, 0x00); // not interlaced
        r0(rig, 0x9d, 0x80);
        r0(rig, 0x9e, 0x07); // width 1920
        r0(rig, 0xa4, 0x38);
        r0(rig, 0xa5, 0x04); // height 1080
        r0(rig, 0x6b, 0x00); // output_color 0 (RGB)
        r0(rig, 0x15, 0x00); // input_color 0
        r0(rig, 0x16, 0x80); // colorimetry 2
        r0(rig, 0x17, 0x00); // extended colorimetry 0
    }

    #[test]
    fn vip0_detect_enolink_when_not_locked() {
        let rig = make_rig0();
        setup_receiver0_1080p_rgb(&rig);
        r0(&rig, 0x19, 0x00);
        let mut signal = Video0Signal::default();
        assert_eq!(vip0_detect_signal(&rig.dev, &mut signal), -libc::ENOLINK);
    }

    #[test]
    fn vip0_detect_1080p60_rgb() {
        let rig = make_rig0();
        setup_receiver0_1080p_rgb(&rig);
        setup_splitter0_1080p(&rig);
        let mut signal = Video0Signal::default();
        assert_eq!(vip0_detect_signal(&rig.dev, &mut signal), 0);
        assert_eq!(signal.profile, Video0Profile::SdrRgb);
        assert_eq!(signal.detected_width, 1920);
        assert_eq!(signal.detected_height, 1080);
        assert_eq!(signal.vip_width, 1920);
        assert_eq!(signal.vip_height, 1080);
        assert_eq!(signal.working_mode, 1);
        assert!(!signal.interlaced);
        // pclk 144167 -> line 65530 -> 58 Hz -> normalized to 60.
        assert_eq!(signal.frame_rate, 60);
        assert_eq!(signal.xilinx_mode, 0);
        assert_eq!(rig.dev.video0_input_frame_rate.load(Ordering::SeqCst), 60);
        assert!(!rig.dev.video0_input_interlaced.load(Ordering::SeqCst));
    }

    #[test]
    fn vip0_detect_4k420_hdr_clamps_vip() {
        let rig = make_rig0();
        setup_receiver0_1080p_rgb(&rig);
        // 4:2:0 HDR BT.2020: raw sample width 1920 -> logical 3840.
        r0(&rig, 0x15, 0x60); // input_color 3
        r0(&rig, 0x16, 0xc0); // colorimetry 3
        r0(&rig, 0x17, 0x50); // extended colorimetry 5
        r0(&rig, 0xa4, 0x70);
        r0(&rig, 0xa5, 0x08); // height 2160
                              // Splitter timing for 3840x2160 (measure is called with
                              // input_color 0, so no doubling on this path).
        s0(&rig, 0x9a, 0x01);
        s0(&rig, 0x99, 0x56);
        s0(&rig, 0x9c, 0x11);
        s0(&rig, 0x9b, 0x30); // htotal 4400
        s0(&rig, 0x9e, 0x0f);
        s0(&rig, 0x9d, 0x00); // hactive 3840
        s0(&rig, 0xa3, 0x08);
        s0(&rig, 0xa2, 0xca); // vtotal 2250
        s0(&rig, 0xa5, 0x08);
        s0(&rig, 0xa4, 0x70); // vactive 2160
        rig.dev.splitter_rclk.store(90000, Ordering::SeqCst);

        let mut signal = Video0Signal::default();
        assert_eq!(vip0_detect_signal(&rig.dev, &mut signal), 0);
        assert_eq!(signal.profile, Video0Profile::HdrBt2020);
        assert_eq!(signal.detected_width, 3840);
        assert_eq!(signal.detected_height, 2160);
        // VIP side clamped to 1920x1080 above 1920 pixels wide.
        assert_eq!(signal.vip_width, 1920);
        assert_eq!(signal.vip_height, 1080);
        assert_eq!(signal.working_mode, 2);
        // Working mode 2 forces Xilinx mode 3 regardless of rate.
        assert_eq!(signal.xilinx_mode, 3);
    }

    #[test]
    fn vip0_detect_interlaced_1080i_expands_height() {
        let rig = make_rig0();
        setup_receiver0_1080p_rgb(&rig);
        setup_splitter0_1080p(&rig);
        r0(&rig, 0xa4, 0x1c);
        r0(&rig, 0xa5, 0x02); // height 540 -> 1920x540 interlaced convention
        let mut signal = Video0Signal::default();
        assert_eq!(vip0_detect_signal(&rig.dev, &mut signal), 0);
        assert!(signal.interlaced);
        assert_eq!(signal.detected_height, 1080);
        assert!(rig.dev.video0_input_interlaced.load(Ordering::SeqCst));
    }

    #[test]
    fn vip0_detect_erange_on_odd_width() {
        let rig = make_rig0();
        setup_receiver0_1080p_rgb(&rig);
        r0(&rig, 0x9d, 0x81); // width 1921 (odd)
        let mut signal = Video0Signal::default();
        assert_eq!(vip0_detect_signal(&rig.dev, &mut signal), -libc::ERANGE);
    }

    #[test]
    fn vip0_detect_enodata_on_unclassifiable_profile() {
        let rig = make_rig0();
        setup_receiver0_1080p_rgb(&rig);
        // input_color 0 with colorimetry 3 and EC 0 matches no branch.
        r0(&rig, 0x16, 0xc0);
        r0(&rig, 0x17, 0x00);
        let mut signal = Video0Signal::default();
        assert_eq!(vip0_detect_signal(&rig.dev, &mut signal), -libc::ENODATA);
    }

    #[test]
    fn vip0_detect_eilseq_when_hdr_output_not_rgb() {
        let rig = make_rig0();
        setup_receiver0_1080p_rgb(&rig);
        r0(&rig, 0x16, 0xc0); // colorimetry 3
        r0(&rig, 0x17, 0x50); // EC 5 -> HDR branch
        r0(&rig, 0x6b, 0x08); // output_color 2 -> must be 0 for HDR
        let mut signal = Video0Signal::default();
        assert_eq!(vip0_detect_signal(&rig.dev, &mut signal), -libc::EILSEQ);
    }
    /* ---- Debugfs write/show handlers ---- */

    #[test]
    fn vip_init_write_rejects_bad_input() {
        let rig = make_rig(true);
        assert_eq!(vip_init_write(&rig.dev, "maybe"), Err(-libc::EINVAL));
        assert_eq!(vip_init_write(&rig.dev, "0"), Err(-libc::EINVAL));
        assert_eq!(vip_init_write(&rig.dev, ""), Err(-libc::EINVAL));
    }

    #[test]
    fn vip_init_write_busy_when_streaming() {
        let rig = make_rig(true);
        rig.dev.video_streaming.store(true, Ordering::SeqCst);
        assert_eq!(vip_init_write(&rig.dev, "1"), Err(-libc::EBUSY));
    }

    #[test]
    fn vip_init_write_happy() {
        let rig = make_rig(true);
        receiver_1080p60(&rig);
        assert_eq!(vip_init_write(&rig.dev, "y"), Ok(1));
        assert_eq!(rig.dev.video_input_width.load(Ordering::SeqCst), 1920);
    }

    #[test]
    fn vip0_profile_show_unsupported() {
        let rig = make_rig0();
        let out = vip0_profile_show(&rig.dev);
        assert!(out.starts_with("profile=unsupported error=-"), "{}", out);
    }

    #[test]
    fn vip0_profile_show_happy() {
        let rig = make_rig0();
        setup_receiver0_1080p_rgb(&rig);
        setup_splitter0_1080p(&rig);
        rig.dev.video0_width.store(1920, Ordering::SeqCst);
        rig.dev.video0_height.store(1080, Ordering::SeqCst);
        let out = vip0_profile_show(&rig.dev);
        assert!(out.contains("profile=SDR-RGB"), "{}", out);
        assert!(out.contains("source=1920x1080@60"), "{}", out);
        assert!(out.contains("class=1"), "{}", out);
        assert!(out.contains("vip=1920x1080"), "{}", out);
        assert!(out.contains("xilinx_mode=0"), "{}", out);
        assert!(out.contains("output=1920x1080"), "{}", out);
        assert!(out.contains("hdr_lut=skipped"), "{}", out);
    }

    #[test]
    fn vip0_init_write_rejects_bad_input() {
        let rig = make_rig0();
        assert_eq!(vip0_init_write(&rig.dev, "maybe"), Err(-libc::EINVAL));
        assert_eq!(vip0_init_write(&rig.dev, "0"), Err(-libc::EINVAL));
    }

    #[test]
    fn vip0_init_write_busy_when_streaming() {
        let rig = make_rig0();
        rig.dev.video0_streaming.store(true, Ordering::SeqCst);
        assert_eq!(vip0_init_write(&rig.dev, "1"), Err(-libc::EBUSY));
    }

    #[test]
    fn vip0_init_write_detect_failure() {
        let rig = make_rig0();
        // No locked source: detect fails with -ENOLINK.
        assert_eq!(vip0_init_write(&rig.dev, "1"), Err(-libc::ENOLINK));
    }

    #[test]
    fn vip0_init_write_happy() {
        let rig = make_rig0();
        setup_receiver0_1080p_rgb(&rig);
        setup_splitter0_1080p(&rig);
        rig.dev.video0_width.store(1920, Ordering::SeqCst);
        rig.dev.video0_height.store(1080, Ordering::SeqCst);
        rig.dev
            .video0_frame_interval
            .store(166666, Ordering::SeqCst);
        assert_eq!(vip0_init_write(&rig.dev, "1"), Ok(1));
        // VIP0 channel came up.
        assert_ne!(rig.dev.mmio.readl(GC570D_VIP_GLOBAL_ENABLE) & bit(2), 0);
    }

    #[test]
    fn dma_frame_read_empty_and_partial() {
        let rig = make_rig(true);
        // No capture yet: EOF everywhere.
        assert!(dma_frame_read(&rig.dev, 0, 16).is_empty());
        {
            let mut data = rig.dev.capture_data.lock().unwrap();
            *data = vec![0x11, 0x22, 0x33, 0x44, 0x55];
        }
        rig.dev.capture_size.store(5, Ordering::SeqCst);
        assert_eq!(dma_frame_read(&rig.dev, 0, 3), vec![0x11, 0x22, 0x33]);
        assert_eq!(dma_frame_read(&rig.dev, 3, 10), vec![0x44, 0x55]);
        assert!(dma_frame_read(&rig.dev, 5, 1).is_empty());
        assert!(dma_frame_read(&rig.dev, 99, 1).is_empty());
    }

    #[test]
    fn dma_status_show_format() {
        let rig = make_rig(true);
        rig.dev.capture_error.store(-5, Ordering::SeqCst);
        rig.dev.capture_irq.store(0x22, Ordering::SeqCst);
        rig.dev.capture_index.store(3, Ordering::SeqCst);
        rig.dev.capture_control.store(0x1f, Ordering::SeqCst);
        rig.dev.capture_changed.store(1000, Ordering::SeqCst);
        rig.dev.capture_size.store(4096, Ordering::SeqCst);
        rig.dev.capture_elapsed_us.store(2500, Ordering::SeqCst);
        assert_eq!(
            dma_status_show(&rig.dev),
            "error=-5 irq=0x00000022 index=3 control=0x0000001f changed=1000 size=4096 elapsed_us=2500\n"
        );
    }
    /* ---- DMA capture engine ---- */

    /// Installs a read hook emulating the DMA engine: on the first
    /// desc_index read after the ring is armed (desc_control BIT(0)), it
    /// writes 0x5a into every live image mapping (all mappings except the
    /// SG-sized ones), publishes hardware index 1 and completes the
    /// channel's completion.
    fn install_dma_completion_hook(dev: &Arc<Gc570dDev>, mock: &Arc<MockMmio>, channel: u32) {
        let dev2 = Arc::clone(dev);
        let fired = Arc::new(AtomicBool::new(false));
        let f2 = Arc::clone(&fired);
        let desc_index = GC570D_DMA0_DESC_INDEX + channel * 0x800;
        let desc_control = GC570D_DMA0_DESC_CONTROL + channel * 0x800;
        mock.set_read_hook(Some(Box::new(move |m: &MockMmio, off: u32| {
            if off != desc_index || f2.load(Ordering::SeqCst) {
                return None;
            }
            if m.get_reg(desc_control) & 1 == 0 {
                return None; // ring not armed yet
            }
            f2.store(true, Ordering::SeqCst);
            crate::dmamap::debug_for_each_in_use(&mut |vaddr, _iova, size| {
                if size != GC570D_DMA_SG_SIZE as usize {
                    // SAFETY: live mapping exclusively owned by the capture
                    // under test (all allocator users serialize on
                    // dmamap::test_serial_lock).
                    unsafe { std::ptr::write_bytes(vaddr, 0x5a, size) };
                }
            });
            m.set_reg(desc_index, 1); // hardware index 1
            if channel == 0 {
                dev2.dma0_irq_status.store(0x2, Ordering::SeqCst);
                dev2.dma0_completion.complete();
            } else {
                dev2.dma_irq_status.store(0x8, Ordering::SeqCst);
                dev2.dma_completion.complete();
            }
            Some(1)
        })));
    }

    #[test]
    fn capture_validation_errors() {
        let _g = crate::dmamap::test_serial_lock();
        let rig = make_rig(true);
        assert_eq!(dma_capture_frames_channel(&rig.dev, 2, 1, 1), -libc::EINVAL);
        assert_eq!(dma_capture_frames_channel(&rig.dev, 1, 0, 1), -libc::EINVAL);
        assert_eq!(dma_capture_frames_channel(&rig.dev, 1, 1, 0), -libc::EINVAL);
        assert_eq!(dma_capture_frames_channel(&rig.dev, 1, 1, 5), -libc::EINVAL);
        assert_eq!(dma_capture_frames_channel(&rig.dev, 0, 5, 1), -libc::EINVAL);
        // Channel-0 geometry that would overflow the SG table / image
        // slot is rejected (memory-safety validation, see the fn doc).
        rig.dev.video0_width.store(1920, Ordering::SeqCst);
        rig.dev.video0_height.store(10000, Ordering::SeqCst);
        assert_eq!(dma_capture_frames_channel(&rig.dev, 0, 1, 1), -libc::EINVAL);
    }

    #[test]
    fn capture_busy_when_streaming() {
        let _g = crate::dmamap::test_serial_lock();
        let rig = make_rig(true);
        rig.dev.video_streaming.store(true, Ordering::SeqCst);
        assert_eq!(dma_capture_frames_channel(&rig.dev, 1, 1, 1), -libc::EBUSY);
        assert_eq!(rig.dev.capture_error.load(Ordering::SeqCst), -libc::EBUSY);
        rig.dev.video_streaming.store(false, Ordering::SeqCst);
        rig.dev.audio0_prepared.store(true, Ordering::SeqCst);
        assert_eq!(dma_capture_frames_channel(&rig.dev, 1, 1, 1), -libc::EBUSY);
    }

    #[test]
    fn capture_detect_failure() {
        let _g = crate::dmamap::test_serial_lock();
        let rig = make_rig(true);
        // No receiver signal: format validation fails.
        let ret = dma_capture_frames_channel(&rig.dev, 1, 1, 1);
        assert!(ret < 0, "ret={}", ret);
        assert_eq!(rig.dev.capture_error.load(Ordering::SeqCst), ret);
        assert_eq!(rig.dev.capture_size.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn capture_ch1_happy() {
        let _g = crate::dmamap::test_serial_lock();
        let rig = make_rig(true);
        receiver_1080p60(&rig);
        rig.dev.video_width.store(1920, Ordering::SeqCst);
        rig.dev.video_height.store(1080, Ordering::SeqCst);
        install_dma_completion_hook(&rig.dev, &rig.mock, 1);

        assert_eq!(dma_capture_frames_channel(&rig.dev, 1, 1, 1), 0);
        let frame_bytes = 1920 * 1080 * 2;
        assert_eq!(rig.dev.capture_size.load(Ordering::SeqCst), frame_bytes);
        assert_eq!(rig.dev.capture_changed.load(Ordering::SeqCst), frame_bytes);
        assert_eq!(rig.dev.capture_error.load(Ordering::SeqCst), 0);
        assert_eq!(rig.dev.capture_index.load(Ordering::SeqCst), 1);
        // The copied frame contains the emulated DMA pattern.
        let data = rig.dev.capture_data.lock().unwrap();
        assert_eq!(data.len(), frame_bytes);
        assert!(data.iter().all(|&b| b == 0x5a));
        drop(data);
        // dma_frame_read serves the capture.
        let head = dma_frame_read(&rig.dev, 0, 16);
        assert_eq!(head, vec![0x5a; 16]);
        assert!(dma_status_show(&rig.dev).starts_with("error=0 "));
        // Buffers were released back to the allocator cache.
        crate::dmamap::dma_cache_drain(&rig.dev);
    }

    #[test]
    fn capture_ch1_timeout() {
        let _g = crate::dmamap::test_serial_lock();
        let rig = make_rig(true);
        receiver_1080p60(&rig);
        rig.dev.video_width.store(1920, Ordering::SeqCst);
        rig.dev.video_height.store(1080, Ordering::SeqCst);
        // No completion hook: the 2 s wait times out.
        assert_eq!(
            dma_capture_frames_channel(&rig.dev, 1, 1, 1),
            -libc::ETIMEDOUT
        );
        assert_eq!(
            rig.dev.capture_error.load(Ordering::SeqCst),
            -libc::ETIMEDOUT
        );
        assert_eq!(rig.dev.capture_size.load(Ordering::SeqCst), 0);
        crate::dmamap::dma_cache_drain(&rig.dev);
    }

    #[test]
    fn capture_ch0_happy() {
        let _g = crate::dmamap::test_serial_lock();
        let rig = make_rig0();
        setup_receiver0_1080p_rgb(&rig);
        setup_splitter0_1080p(&rig);
        rig.dev.video0_width.store(1920, Ordering::SeqCst);
        rig.dev.video0_height.store(1080, Ordering::SeqCst);
        rig.dev
            .video0_frame_interval
            .store(166666, Ordering::SeqCst);
        install_dma_completion_hook(&rig.dev, &rig.mock, 0);

        assert_eq!(dma_capture_frames_channel(&rig.dev, 0, 1, 1), 0);
        let frame_bytes = 1920 * 1080 * 2;
        let total = 4 * frame_bytes; // ring_slots * frame_size
        assert_eq!(rig.dev.capture_size.load(Ordering::SeqCst), total);
        assert_eq!(rig.dev.capture_changed.load(Ordering::SeqCst), total);
        assert_eq!(rig.dev.capture_error.load(Ordering::SeqCst), 0);
        assert_eq!(rig.dev.capture_index.load(Ordering::SeqCst), 1);
        let data = rig.dev.capture_data.lock().unwrap();
        assert_eq!(data.len(), total);
        assert!(data.iter().all(|&b| b == 0x5a));
        drop(data);
        crate::dmamap::dma_cache_drain(&rig.dev);
    }

    #[test]
    fn capture_wrappers_reject_bad_input() {
        let _g = crate::dmamap::test_serial_lock();
        let rig = make_rig(true);
        assert_eq!(dma0_capture_write(&rig.dev, "0"), Err(-libc::EINVAL));
        assert_eq!(dma0_burst_write(&rig.dev, "x"), Err(-libc::EINVAL));
        assert_eq!(dma_capture_write(&rig.dev, "0"), Err(-libc::EINVAL));
        assert_eq!(dma_burst_write(&rig.dev, "x"), Err(-libc::EINVAL));
        assert_eq!(dma_stress_write(&rig.dev, "0"), Err(-libc::EINVAL));
    }
}
