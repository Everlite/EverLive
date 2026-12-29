// SPDX-License-Identifier: GPL-2.0-only
//! Port of `tools/openhws-userd/src/hws_user_regs.h` — BAR0 register map of
//! the HWS UHD capture family (ACASIS VS2583, AVMatrix VC12-4K and siblings,
//! PCI 8888:8581 et al.).
//!
//! The card is an Artix-7 behind a Xilinx AXI-PCIe bridge. All registers are
//! 32 bits wide. The capture block sits at BAR0 + 0x4000; "capture register
//! n" means BAR0 + 0x4000 + 4 * n.

/* ---- PCIe bridge ------------------------------------------------------ */

/// Interrupt enable; 0x3FFFF enables every source the card has.
pub const HWS_BR_INT_ENABLE: u32 = 0x0134;
pub const HWS_BR_INT_ENABLE_ALL: u32 = 0x0003FFFF;

/// PHY status: bit 0 = 5 GT/s, bits 2:1 = width (1 x2, 2 x4, 3 x8).
pub const HWS_BR_LINK_STATUS: u32 = 0x0144;

/// AXI-to-PCIe address translation, entry i at 0x208 + 8 * i: upper 32 bits
/// of the host bus address at +0, the 512 MiB-aligned lower part at +4.
/// Entry i backs the card-side window starting at (i + 1) * 0x20000000.
pub const fn hws_br_xlat_hi(i: u32) -> u32 {
    0x0208 + 8 * i
}
pub const fn hws_br_xlat_lo(i: u32) -> u32 {
    0x020C + 8 * i
}
pub const HWS_XLAT_ENTRIES: u32 = 4;

pub const HWS_WINDOW_SIZE: u64 = 0x20000000; // 512 MiB
pub const HWS_WINDOW_MASK: u64 = HWS_WINDOW_SIZE - 1;

/* ---- Capture block ---------------------------------------------------- */

pub const HWS_CAP_BASE: u32 = 0x4000;

/// Capture register n = BAR0 + 0x4000 + 4 * n.
pub const fn hws_cap(n: u32) -> u32 {
    HWS_CAP_BASE + 4 * n
}

/// Register 0: read = global status, write = run control.
pub const HWS_REG_STATUS: u32 = hws_cap(0);
pub const HWS_STATUS_RUNNING: u32 = 1 << 0;
pub const HWS_STATUS_IRQ: u32 = 1 << 2;
/// 0xFFFFFFFF = card gone (surprise removal / link down).
pub const HWS_STATUS_GONE: u32 = 0xFFFFFFFF;

pub const HWS_CTL_RESET: u32 = 0x00000000;
pub const HWS_CTL_STOP: u32 = 0x00000010;
pub const HWS_CTL_START_A: u32 = 0x80000000;
pub const HWS_CTL_START_B: u32 = 0x80FFFFFF;
pub const HWS_CTL_RUN: u32 = 0x00000013;

/// Register 1: interrupt status, write the handled bits back to acknowledge.
pub const HWS_REG_INT_STATUS: u32 = hws_cap(1);
pub const HWS_INT_VIDEO0: u32 = 1 << 0;
pub const HWS_INT_AUDIO0: u32 = 1 << 8;
pub const HWS_INT_LINEIN: u32 = 1 << 12;
pub const HWS_INT_ACK_MASK: u32 = 0x00FFFFFF;

pub const HWS_REG_VIDEO_ENABLE: u32 = hws_cap(2); // bit ch
pub const HWS_REG_AUDIO_ENABLE: u32 = hws_cap(3); // bit ch
pub const HWS_REG_SIGNAL: u32 = hws_cap(5); // bit ch present, bit 8+ch interlaced
pub const HWS_REG_HDCP: u32 = hws_cap(8); // bit ch: source uses HDCP

/// Register 9: longest DMA run in 16-byte units (caps a stale-length run).
pub const HWS_REG_DMA_MAX: u32 = hws_cap(9);

/// Registers 16..19: card address of video quarter q (window q).
pub const fn hws_reg_quarter_addr(q: u32) -> u32 {
    hws_cap(16 + q)
}
/// Register 24: HDMI audio ring address of channel 0 (window 1).
pub const HWS_REG_AUDIO_ADDR: u32 = hws_cap(24);

/// Register 32 bit 0: which half the engine is filling (1 = bottom).
pub const HWS_REG_VIDEO_TOGGLE: u32 = hws_cap(32);
/// Register 40 bit 0: which audio packet the engine is filling.
pub const HWS_REG_AUDIO_TOGGLE: u32 = hws_cap(40);

/// Registers 50..53: length of quarter q in 16-byte units.
pub const fn hws_reg_quarter_len(q: u32) -> u32 {
    hws_cap(50 + q)
}

/// Register 88: device info. bits 15:8 FPGA version, 23:16 sub-version,
/// 25:24 port id, 31:28 output format (0 = YUYV).
pub const HWS_REG_DEVINFO: u32 = hws_cap(88);

/// Register 90: input size, width in 15:0, height in 31:16 (per field).
pub const HWS_REG_INPUT_SIZE: u32 = hws_cap(90);
/// Register 91: saturation<<24 | hue<<16 | contrast<<8 | brightness.
pub const HWS_REG_PICTURE: u32 = hws_cap(91);
/// Register 110: input frame rate in whole fps (FPGA 122 and later).
pub const HWS_REG_INPUT_FPS: u32 = hws_cap(110);

/* ---- Geometry --------------------------------------------------------- */

/// The card moves 2 KiB bursts.
pub const HWS_DMA_BLOCK: u32 = 2048;
pub const HWS_MAX_WIDTH: u32 = 4096;
pub const HWS_MAX_HEIGHT: u32 = 2160;

/// HDMI audio: two 4096-byte packets (1024 frames of S16LE stereo, 21.3 ms
/// at 48 kHz). The toggle names the packet being filled, so the finished one
/// is the other: toggle 0 -> packet 1, toggle 1 -> packet 0.
pub const HWS_AUDIO_PACKET_BYTES: u32 = 4096;
pub const HWS_AUDIO_RATE: u32 = 48000;
pub const HWS_AUDIO_CHANNELS: u32 = 2;
