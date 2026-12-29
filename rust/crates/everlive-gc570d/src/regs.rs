// SPDX-License-Identifier: GPL-2.0-only
//! Register definitions, constants and bus tables for the GC570D bridge.
//!
//! Faithful port of the `#define` block of
//! `tools/opengc570d-userd/src/gc570d.h` plus the I2C bus tables of
//! `gc570d-i2c.c` and the diagnostic register tables of `gc570d-hw.c`.
//! Every value is copied verbatim from the C header; the unit tests at the
//! bottom pin the exact numbers.

/// `BIT(nr)` from the C header.
pub const fn bit(nr: u32) -> u32 {
    1u32 << nr
}

pub const GC570D_VENDOR_ID: u32 = 0x1461;
pub const GC570D_DEVICE_ID: u32 = 0x0054;
pub const GC570D_SUBSYSTEM_VENDOR_ID: u32 = 0x1461;
pub const GC570D_SUBSYSTEM_ID: u32 = 0x5700;

pub const GC570D_BAR: u32 = 0;
pub const GC570D_EXPECTED_BAR_SIZE: u64 = 0x0008_0000; // SZ_512K

pub const GC570D_REG_IRQ_STATUS: u32 = 0x0010;
pub const GC570D_REG_DMA_START: u32 = 0x0008;
pub const GC570D_REG_RESET_STATUS: u32 = 0x000c;
pub const GC570D_REG_IRQ_MASK: u32 = 0x001c;
pub const GC570D_REG_IRQ_CONTROL: u32 = 0x0034;
pub const GC570D_REG_IRQ_MODE: u32 = 0x0038;
pub const GC570D_REG_XILINX_RESET: u32 = 0x0040;
pub const GC570D_IRQ_XILINX_INTC: u32 = bit(10);
pub const GC570D_IRQ_I2C0: u32 = bit(11);
pub const GC570D_IRQ_I2C1: u32 = bit(12);
pub const GC570D_IRQ_I2C2: u32 = bit(13);
pub const GC570D_IRQ_I2C3: u32 = bit(14);
pub const GC570D_REG_I2C2_BASE: u32 = 0x0120;
pub const GC570D_REG_I2C0_BASE: u32 = 0x0180;
pub const GC570D_REG_I2C1_BASE: u32 = 0x01c0;
pub const GC570D_REG_I2C3_CLOCK: u32 = 0x0150;
pub const GC570D_REG_I2C3_SLAVE: u32 = 0x0154;
pub const GC570D_REG_I2C3_ADDR_LEN: u32 = 0x0158;
pub const GC570D_REG_I2C3_WIDTH: u32 = 0x015c;
pub const GC570D_REG_I2C3_ADDRESS: u32 = 0x0160;
pub const GC570D_REG_I2C3_COUNT: u32 = 0x0164;
pub const GC570D_REG_I2C3_WRITE_FIFO: u32 = 0x0168;
pub const GC570D_REG_I2C3_READ_FIFO: u32 = 0x016c;
pub const GC570D_REG_I2C3_COMMAND: u32 = 0x0170;
pub const GC570D_REG_I2C3_STATUS: u32 = 0x0174;
pub const GC570D_RST_RECEIVER_A: u32 = 5;
pub const GC570D_RST_RECEIVER_B: u32 = 6;

pub const GC570D_I2C_XILINX_ADDR: u32 = 0x4e;
pub const GC570D_I2C_RECEIVER_ADDR8: u32 = 0x90;
pub const GC570D_I2C_EDID_ADDR8: u32 = 0xa8;
pub const GC570D_I2C_LED_ADDR8: u32 = 0xe8;
pub const GC570D_I2C_READ_COMMAND: u32 = 0x08;
pub const GC570D_I2C_WRITE_COMMAND: u32 = 0x04;
pub const GC570D_I2C_CLEAR_COMMAND: u32 = 0x10;
pub const GC570D_I2C_WRITE_OK: u32 = bit(0);
pub const GC570D_I2C_READ_OK: u32 = bit(2);
pub const GC570D_I2C3_CLOCK_VALUE: u32 = 0x007d;
pub const GC570D_I2C_RX_CLOCK_VALUE: u32 = 0x0138;

pub const GC570D_LED_NAME: &str = "gc570d:rgb:status";
pub const GC570D_LED_MAX_BRIGHTNESS: u32 = 0xff;
pub const GC570D_LED_WINDOWS_BLUE: u32 = 0xb2;
pub const GC570D_LED_BREATH_STEPS: u32 = 50;
pub const GC570D_LED_BREATH_DELAY_MS: u32 = 20;

pub const GC570D_DMA_CHANNEL: u32 = 1;
pub const GC570D_DMA_FRAME_SIZE: u32 = 1920 * 1080 * 2;
pub const GC570D_DMA_BURST_FRAMES: usize = 4;
pub const GC570D_DMA_STRESS_FRAMES: u32 = 120;
pub const GC570D_WIDTH: u32 = 1920;
pub const GC570D_HEIGHT: u32 = 1080;
pub const GC570D_DMA_IMAGE_SIZE: u32 = 0x021c_0000;
pub const GC570D_DMA_SG_SIZE: u32 = 0x0002_2000;
pub const GC570D_DMA_DESC_INDEX: u32 = 0x0b00;
pub const GC570D_DMA_DESC_CONTROL: u32 = 0x0b04;
pub const GC570D_DMA_DESC_ADDRESS: u32 = 0x0b08;
pub const GC570D_DMA_FRAME_IRQ: u32 = bit(3);
pub const GC570D_DMA0_DESC_INDEX: u32 = 0x0300;
pub const GC570D_DMA0_DESC_CONTROL: u32 = 0x0304;
pub const GC570D_DMA0_DESC_ADDRESS: u32 = 0x0308;
pub const GC570D_DMA0_FRAME_IRQ: u32 = bit(1);
pub const GC570D_DMA_STREAM_SG_FLAGS: u32 = 0x8000_8000;
pub const GC570D_VIDEO_TERM_IRQS: u32 = bit(0) | bit(2);
pub const GC570D_DMA_SENTINEL: u8 = 0xa5;
pub const GC570D_NO_SIGNAL_WIDTH: u32 = 640;
pub const GC570D_NO_SIGNAL_HEIGHT: u32 = 360;
pub const GC570D_NO_SIGNAL_INTERVAL: u32 = 166666;

pub const GC570D_AUDIO_CHANNEL: u32 = 1;
pub const GC570D_AUDIO_FORMAT: u32 = 0x0280;
pub const GC570D_AUDIO_GLOBAL_FORMAT: u32 = 0x0270;
pub const GC570D_AUDIO_BUFFER0: u32 = 0x0288;
pub const GC570D_AUDIO_BUFFER1: u32 = 0x0290;
pub const GC570D_AUDIO_RATE: u32 = 0x029c;
pub const GC570D_AUDIO_START: u32 = GC570D_REG_DMA_START;
pub const GC570D_AUDIO_START_BIT: u32 = bit(3);
pub const GC570D_AUDIO0_TERM_IRQ: u32 = bit(4);
pub const GC570D_AUDIO0_IRQ: u32 = bit(5);
pub const GC570D_AUDIO_TERM_IRQ: u32 = bit(8);
pub const GC570D_AUDIO_TERM_IRQS: u32 = GC570D_AUDIO0_TERM_IRQ | GC570D_AUDIO_TERM_IRQ;
pub const GC570D_AUDIO_IRQ: u32 = bit(9);
pub const GC570D_AUDIO_BUFFER_SIZE: u32 = 0x0000_c000;
pub const GC570D_AUDIO_STAGING_SIZE: u32 = 0x0000_b400;
pub const GC570D_AUDIO_PERIOD_BYTES: u32 = 0x0000_0780;
pub const GC570D_AUDIO_RECORD_PERIODS: u32 = 1000;
pub const GC570D_AUDIO_SENTINEL: u8 = 0x5a;
pub const GC570D_AUDIO_RATE_HZ: u32 = 48000;
pub const GC570D_AUDIO_CHANNELS: u32 = 2;
pub const GC570D_AUDIO_PERIOD_FRAMES: u32 = 480;
pub const GC570D_AUDIO_PCM_BUFFER_MAX: u32 = GC570D_AUDIO_PERIOD_BYTES * 64;
pub const GC570D_AUDIO_WAIT_TIME_MS: u32 = 500;

pub const GC570D_AUDIO0_CHANNEL: u32 = 0;
pub const GC570D_AUDIO0_FORMAT: u32 = 0x0200;
pub const GC570D_AUDIO0_BUFFER0: u32 = 0x0208;
pub const GC570D_AUDIO0_BUFFER1: u32 = 0x0210;
pub const GC570D_AUDIO0_RATE: u32 = 0x021c;
pub const GC570D_AUDIO0_START_BIT: u32 = bit(1);

pub const GC570D_VIP_GLOBAL_FORMAT: u32 = 0x0004;
pub const GC570D_VIP_GLOBAL_ENABLE: u32 = 0x1040;
pub const GC570D_VIP_AUX_0: u32 = 0x105c;
pub const GC570D_VIP_AUX_1: u32 = 0x1060;
pub const GC570D_VIP_AUX_2: u32 = 0x1064;
pub const GC570D_VIP_AUX_3: u32 = 0x1068;
pub const GC570D_VIP_BYPASS: u32 = 0x1084;
pub const GC570D_VIP_GLOBAL_START: u32 = 0x108c;
pub const GC570D_VIP_COLOR_0: u32 = 0x1090;
pub const GC570D_VIP_COLOR_1: u32 = 0x1094;
pub const GC570D_VIP_COLOR_2: u32 = 0x1098;
pub const GC570D_VIP_COLOR_3: u32 = 0x109c;
pub const GC570D_VIP_CHANNEL_CTRL: u32 = 0x1400;
pub const GC570D_VIP_CHANNEL_CLOCK: u32 = 0x14a4;
pub const GC570D_VIP_SCALER_CTRL: u32 = 0x1600;
pub const GC570D_VIP_CROP_WIDTH: u32 = 0x1620;
pub const GC570D_VIP_OUTPUT_WIDTH: u32 = 0x1624;
pub const GC570D_VIP_CROP_HEIGHT: u32 = 0x1628;
pub const GC570D_VIP_OUTPUT_HEIGHT: u32 = 0x162c;
pub const GC570D_VIP_SCALE_X: u32 = 0x1700;
pub const GC570D_VIP_SCALE_Y: u32 = 0x1704;
pub const GC570D_VIP_INPUT_SIZE: u32 = 0x1708;
pub const GC570D_VIP_INPUT_X_LAST: u32 = 0x170c;
pub const GC570D_VIP_INPUT_Y_LAST: u32 = 0x1710;
pub const GC570D_VIP_OUTPUT_SIZE: u32 = 0x1714;
pub const GC570D_VIP_SCALER_PHASE: u32 = 0x1718;
pub const GC570D_VIP_SCALER_FLAGS: u32 = 0x171c;

pub const GC570D_VIP0_CHANNEL_CTRL: u32 = 0x1000;
pub const GC570D_VIP0_EVENT_STATUS: u32 = 0x1004;
pub const GC570D_VIP0_ACTIVE_STATUS: u32 = 0x100c;
pub const GC570D_VIP0_PERIOD_STATUS: u32 = 0x1010;
pub const GC570D_VIP0_WINDOW_WIDTH: u32 = 0x1020;
pub const GC570D_VIP0_OUTPUT_WIDTH: u32 = 0x1024;
pub const GC570D_VIP0_WINDOW_HEIGHT: u32 = 0x1028;
pub const GC570D_VIP0_OUTPUT_HEIGHT: u32 = 0x102c;
pub const GC570D_VIP0_SCALER_CTRL: u32 = 0x1200;
pub const GC570D_VIP0_SCALE_X: u32 = 0x1300;
pub const GC570D_VIP0_SCALE_Y: u32 = 0x1304;
pub const GC570D_VIP0_INPUT_SIZE: u32 = 0x1308;
pub const GC570D_VIP0_INPUT_X_LAST: u32 = 0x130c;
pub const GC570D_VIP0_INPUT_Y_LAST: u32 = 0x1310;
pub const GC570D_VIP0_OUTPUT_SIZE: u32 = 0x1314;
pub const GC570D_VIP0_SCALER_PHASE: u32 = 0x1318;
pub const GC570D_VIP0_SCALER_FLAGS: u32 = 0x131c;

pub const GC570D_XILINX_HDR_RGB_FULL_TO_1080_MODE: u32 = 0x0000_0305;
pub const GC570D_XILINX_SDR_RGB_FULL_TO_1080_MODE: u32 = 0x0000_0310;
pub const GC570D_XILINX_60HZ_CLOCK: u32 = 2475000;
pub const GC570D_XILINX_50HZ_CLOCK: u32 = 2970000;

/* I2C controller register offsets relative to a bus base (gc570d.h). */
pub const GC570D_I2C_CLOCK: u32 = 0x00;
pub const GC570D_I2C_SLAVE: u32 = 0x04;
pub const GC570D_I2C_ADDR_LEN: u32 = 0x08;
pub const GC570D_I2C_WIDTH: u32 = 0x0c;
pub const GC570D_I2C_ADDRESS: u32 = 0x10;
pub const GC570D_I2C_COUNT: u32 = 0x14;
pub const GC570D_I2C_WRITE_FIFO: u32 = 0x18;
pub const GC570D_I2C_READ_FIFO: u32 = 0x1c;
pub const GC570D_I2C_COMMAND: u32 = 0x20;
pub const GC570D_I2C_STATUS: u32 = 0x24;

/// All four I2C controller interrupt bits (gc570d-hw.c `GC570D_I2C_IRQS`).
pub const GC570D_I2C_IRQS: u32 =
    GC570D_IRQ_I2C0 | GC570D_IRQ_I2C1 | GC570D_IRQ_I2C2 | GC570D_IRQ_I2C3;

/// Control-transaction IRQ timeout (gc570d-hw.c
/// `GC570D_CONTROL_IRQ_TIMEOUT_US`): lets a control transaction survive a
/// starved DMA1 descriptor and its reset.
pub const GC570D_CONTROL_IRQ_TIMEOUT_US: u64 = 3_000_000;

/// Port of `struct gc570d_i2c_bus`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct I2cBus {
    pub base: u32,
    pub irq: u32,
    pub expected_device: u8,
    pub receiver: &'static str,
}

/// C `gc570d_receiver_buses[]` (gc570d-i2c.c).
pub const GC570D_RECEIVER_BUSES: [I2cBus; 2] = [
    I2cBus {
        base: GC570D_REG_I2C0_BASE,
        irq: GC570D_IRQ_I2C0,
        expected_device: 0x05,
        receiver: "IT68051",
    },
    I2cBus {
        base: GC570D_REG_I2C1_BASE,
        irq: GC570D_IRQ_I2C1,
        expected_device: 0x02,
        receiver: "IT6802",
    },
];

/// C `gc570d_splitter_bus` (gc570d-i2c.c).
pub const GC570D_SPLITTER_BUS: I2cBus = I2cBus {
    base: GC570D_REG_I2C0_BASE,
    irq: GC570D_IRQ_I2C0,
    expected_device: 0x00,
    receiver: "VideoSplitter",
};

/// C `gc570d_led_bus` (gc570d-i2c.c): the official driver routes the
/// enclosure LED controller through bridge I2C2.
pub const GC570D_LED_BUS: I2cBus = I2cBus {
    base: GC570D_REG_I2C2_BASE,
    irq: GC570D_IRQ_I2C2,
    expected_device: 0x00,
    receiver: "GC570D LED",
};

/// C `gc570d_probe_buses[3]` (gc570d-i2c.c).
pub const GC570D_PROBE_BUSES: [I2cBus; 3] = [
    I2cBus {
        base: GC570D_REG_I2C0_BASE,
        irq: GC570D_IRQ_I2C0,
        expected_device: 0x00,
        receiver: "I2C0",
    },
    I2cBus {
        base: GC570D_REG_I2C1_BASE,
        irq: GC570D_IRQ_I2C1,
        expected_device: 0x00,
        receiver: "I2C1",
    },
    I2cBus {
        base: GC570D_REG_I2C2_BASE,
        irq: GC570D_IRQ_I2C2,
        expected_device: 0x00,
        receiver: "I2C2",
    },
];

/// Port of `struct gc570d_register` (gc570d-hw.c diagnostic table entry).
#[derive(Clone, Copy, Debug)]
pub struct DiagRegister {
    pub offset: u32,
    pub name: &'static str,
}

/// C `gc570d_diagnostic_registers[]`: registers observed being read by the
/// official driver GC570D bridge implementation.
pub const GC570D_DIAGNOSTIC_REGISTERS: &[DiagRegister] = &[
    DiagRegister {
        offset: 0x0000,
        name: "firmware_version",
    },
    DiagRegister {
        offset: 0x000c,
        name: "reset_status",
    },
    DiagRegister {
        offset: 0x0010,
        name: "interrupt_status",
    },
    DiagRegister {
        offset: 0x0014,
        name: "audio_descriptor_index",
    },
    DiagRegister {
        offset: 0x0034,
        name: "interrupt_control",
    },
    DiagRegister {
        offset: 0x0038,
        name: "interrupt_mode",
    },
    DiagRegister {
        offset: 0x0040,
        name: "xilinx_reset_control",
    },
    DiagRegister {
        offset: 0x0144,
        name: "gc_event_2000",
    },
    DiagRegister {
        offset: 0x0150,
        name: "i2c3_clock",
    },
    DiagRegister {
        offset: 0x0154,
        name: "i2c3_slave",
    },
    DiagRegister {
        offset: 0x0158,
        name: "i2c3_address_length",
    },
    DiagRegister {
        offset: 0x015c,
        name: "i2c3_data_width",
    },
    DiagRegister {
        offset: 0x0160,
        name: "i2c3_address",
    },
    DiagRegister {
        offset: 0x0164,
        name: "i2c3_count",
    },
    DiagRegister {
        offset: 0x016c,
        name: "i2c3_read_fifo",
    },
    DiagRegister {
        offset: 0x0170,
        name: "i2c3_command",
    },
    DiagRegister {
        offset: 0x0174,
        name: "i2c3_status",
    },
    DiagRegister {
        offset: 0x01a4,
        name: "event_0800",
    },
    DiagRegister {
        offset: 0x01e4,
        name: "gc_event_1000",
    },
    DiagRegister {
        offset: 0x0180,
        name: "i2c0_clock",
    },
    DiagRegister {
        offset: 0x0184,
        name: "i2c0_slave",
    },
    DiagRegister {
        offset: 0x0188,
        name: "i2c0_address_length",
    },
    DiagRegister {
        offset: 0x018c,
        name: "i2c0_data_width",
    },
    DiagRegister {
        offset: 0x0190,
        name: "i2c0_address",
    },
    DiagRegister {
        offset: 0x0194,
        name: "i2c0_count",
    },
    DiagRegister {
        offset: 0x019c,
        name: "i2c0_read_fifo",
    },
    DiagRegister {
        offset: 0x01a0,
        name: "i2c0_command",
    },
    DiagRegister {
        offset: 0x01c0,
        name: "i2c1_clock",
    },
    DiagRegister {
        offset: 0x01c4,
        name: "i2c1_slave",
    },
    DiagRegister {
        offset: 0x01c8,
        name: "i2c1_address_length",
    },
    DiagRegister {
        offset: 0x01cc,
        name: "i2c1_data_width",
    },
    DiagRegister {
        offset: 0x01d0,
        name: "i2c1_address",
    },
    DiagRegister {
        offset: 0x01d4,
        name: "i2c1_count",
    },
    DiagRegister {
        offset: 0x01dc,
        name: "i2c1_read_fifo",
    },
    DiagRegister {
        offset: 0x01e0,
        name: "i2c1_command",
    },
    DiagRegister {
        offset: 0x0300,
        name: "video0_descriptor_index",
    },
    DiagRegister {
        offset: 0x0304,
        name: "video0_descriptor_control",
    },
    DiagRegister {
        offset: 0x0704,
        name: "aux_descriptor_control",
    },
    DiagRegister {
        offset: 0x0728,
        name: "aux_descriptor_offset",
    },
    DiagRegister {
        offset: 0x0b00,
        name: "video1_descriptor_index",
    },
    DiagRegister {
        offset: 0x0b04,
        name: "video1_descriptor_control",
    },
    DiagRegister {
        offset: 0x109c,
        name: "aux_line_count",
    },
];

/// Port of `struct gc570d_xilinx_register` (gc570d-hw.c).
#[derive(Clone, Copy, Debug)]
pub struct XilinxRegister {
    pub address: u32,
    pub name: &'static str,
}

/// C `gc570d_xilinx_registers[]`.
pub const GC570D_XILINX_REGISTERS: &[XilinxRegister] = &[
    XilinxRegister {
        address: 0x000000,
        name: "preprocess_mode",
    },
    XilinxRegister {
        address: 0x000004,
        name: "preprocess_control",
    },
    XilinxRegister {
        address: 0x000008,
        name: "preprocess_frequency",
    },
    XilinxRegister {
        address: 0x001000,
        name: "hdr_lut_first",
    },
    XilinxRegister {
        address: 0x001400,
        name: "hdr_lut_middle",
    },
    XilinxRegister {
        address: 0x0017fc,
        name: "hdr_lut_last",
    },
    XilinxRegister {
        address: 0x0000f4,
        name: "preprocess_id",
    },
    XilinxRegister {
        address: 0x0000f0,
        name: "preprocess_version",
    },
];

/// C `gc570d_xilinx_input_registers[]`: raw input/status words sampled by
/// CVPreprocessXilinx::GetInputState().
pub const GC570D_XILINX_INPUT_REGISTERS: &[XilinxRegister] = &[
    XilinxRegister {
        address: 0x000080,
        name: "input_status_80",
    },
    XilinxRegister {
        address: 0x000084,
        name: "input_status_84",
    },
    XilinxRegister {
        address: 0x000088,
        name: "input_status_88",
    },
    XilinxRegister {
        address: 0x00008c,
        name: "input_status_8c",
    },
    XilinxRegister {
        address: 0x000090,
        name: "input_status_90",
    },
    XilinxRegister {
        address: 0x000091,
        name: "input_status_91",
    },
    XilinxRegister {
        address: 0x0000a1,
        name: "input_status_a1",
    },
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pci_ids_match_header() {
        assert_eq!(GC570D_VENDOR_ID, 0x1461);
        assert_eq!(GC570D_DEVICE_ID, 0x0054);
        assert_eq!(GC570D_SUBSYSTEM_VENDOR_ID, 0x1461);
        assert_eq!(GC570D_SUBSYSTEM_ID, 0x5700);
        assert_eq!(GC570D_EXPECTED_BAR_SIZE, 512 * 1024);
    }

    #[test]
    fn irq_bits_match_header() {
        assert_eq!(GC570D_IRQ_XILINX_INTC, 1 << 10);
        assert_eq!(GC570D_IRQ_I2C0, 1 << 11);
        assert_eq!(GC570D_IRQ_I2C1, 1 << 12);
        assert_eq!(GC570D_IRQ_I2C2, 1 << 13);
        assert_eq!(GC570D_IRQ_I2C3, 1 << 14);
        assert_eq!(GC570D_DMA0_FRAME_IRQ, 1 << 1);
        assert_eq!(GC570D_DMA_FRAME_IRQ, 1 << 3);
        assert_eq!(GC570D_AUDIO0_TERM_IRQ, 1 << 4);
        assert_eq!(GC570D_AUDIO0_IRQ, 1 << 5);
        assert_eq!(GC570D_AUDIO_TERM_IRQ, 1 << 8);
        assert_eq!(GC570D_AUDIO_IRQ, 1 << 9);
        assert_eq!(GC570D_VIDEO_TERM_IRQS, (1 << 0) | (1 << 2));
        assert_eq!(GC570D_AUDIO_TERM_IRQS, (1 << 4) | (1 << 8));
    }

    #[test]
    fn i2c_register_block_layout() {
        // Relative offsets within one controller (gc570d.h).
        assert_eq!(GC570D_I2C_CLOCK, 0x00);
        assert_eq!(GC570D_I2C_SLAVE, 0x04);
        assert_eq!(GC570D_I2C_ADDR_LEN, 0x08);
        assert_eq!(GC570D_I2C_WIDTH, 0x0c);
        assert_eq!(GC570D_I2C_ADDRESS, 0x10);
        assert_eq!(GC570D_I2C_COUNT, 0x14);
        assert_eq!(GC570D_I2C_WRITE_FIFO, 0x18);
        assert_eq!(GC570D_I2C_READ_FIFO, 0x1c);
        assert_eq!(GC570D_I2C_COMMAND, 0x20);
        assert_eq!(GC570D_I2C_STATUS, 0x24);
        // Bus bases.
        assert_eq!(GC570D_REG_I2C2_BASE, 0x0120);
        assert_eq!(GC570D_REG_I2C0_BASE, 0x0180);
        assert_eq!(GC570D_REG_I2C1_BASE, 0x01c0);
        // I2C3 is a flat (non-based) register block.
        assert_eq!(GC570D_REG_I2C3_CLOCK, 0x0150);
        assert_eq!(GC570D_REG_I2C3_STATUS, 0x0174);
        // Commands / status bits / clock values.
        assert_eq!(GC570D_I2C_READ_COMMAND, 0x08);
        assert_eq!(GC570D_I2C_WRITE_COMMAND, 0x04);
        assert_eq!(GC570D_I2C_CLEAR_COMMAND, 0x10);
        assert_eq!(GC570D_I2C_WRITE_OK, 1);
        assert_eq!(GC570D_I2C_READ_OK, 4);
        assert_eq!(GC570D_I2C3_CLOCK_VALUE, 0x007d);
        assert_eq!(GC570D_I2C_RX_CLOCK_VALUE, 0x0138);
        assert_eq!(GC570D_I2C_XILINX_ADDR, 0x4e);
    }

    #[test]
    fn bus_tables_match_c() {
        assert_eq!(GC570D_RECEIVER_BUSES.len(), 2);
        assert_eq!(GC570D_RECEIVER_BUSES[0].base, 0x0180);
        assert_eq!(GC570D_RECEIVER_BUSES[0].irq, 1 << 11);
        assert_eq!(GC570D_RECEIVER_BUSES[0].expected_device, 0x05);
        assert_eq!(GC570D_RECEIVER_BUSES[0].receiver, "IT68051");
        assert_eq!(GC570D_RECEIVER_BUSES[1].base, 0x01c0);
        assert_eq!(GC570D_RECEIVER_BUSES[1].expected_device, 0x02);
        assert_eq!(GC570D_RECEIVER_BUSES[1].receiver, "IT6802");
        assert_eq!(GC570D_SPLITTER_BUS.base, 0x0180);
        assert_eq!(GC570D_SPLITTER_BUS.receiver, "VideoSplitter");
        assert_eq!(GC570D_LED_BUS.base, 0x0120);
        assert_eq!(GC570D_LED_BUS.irq, 1 << 13);
        assert_eq!(GC570D_LED_BUS.receiver, "GC570D LED");
        assert_eq!(GC570D_PROBE_BUSES.len(), 3);
        assert_eq!(GC570D_PROBE_BUSES[2].base, 0x0120);
    }

    #[test]
    fn dma_and_audio_geometry() {
        assert_eq!(GC570D_DMA_FRAME_SIZE, 1920 * 1080 * 2);
        assert_eq!(GC570D_DMA_BURST_FRAMES, 4);
        assert_eq!(GC570D_DMA_IMAGE_SIZE, 0x021c0000);
        assert_eq!(GC570D_DMA_SG_SIZE, 0x00022000);
        assert_eq!(GC570D_DMA_STREAM_SG_FLAGS, 0x80008000);
        assert_eq!(GC570D_AUDIO_BUFFER_SIZE, 0xc000);
        assert_eq!(GC570D_AUDIO_STAGING_SIZE, 0xb400);
        assert_eq!(GC570D_AUDIO_PERIOD_BYTES, 0x780);
        assert_eq!(GC570D_AUDIO_PCM_BUFFER_MAX, 0x780 * 64);
        assert_eq!(GC570D_AUDIO_RATE_HZ, 48000);
        assert_eq!(GC570D_AUDIO_CHANNELS, 2);
        assert_eq!(GC570D_AUDIO_PERIOD_FRAMES, 480);
        assert_eq!(GC570D_NO_SIGNAL_WIDTH, 640);
        assert_eq!(GC570D_NO_SIGNAL_HEIGHT, 360);
        assert_eq!(GC570D_NO_SIGNAL_INTERVAL, 166666);
    }

    #[test]
    fn diagnostic_tables_match_c() {
        assert_eq!(GC570D_DIAGNOSTIC_REGISTERS.len(), 42);
        assert_eq!(GC570D_DIAGNOSTIC_REGISTERS[0].offset, 0x0000);
        assert_eq!(GC570D_DIAGNOSTIC_REGISTERS[0].name, "firmware_version");
        assert_eq!(GC570D_DIAGNOSTIC_REGISTERS[41].offset, 0x109c);
        assert_eq!(GC570D_DIAGNOSTIC_REGISTERS[41].name, "aux_line_count");
        assert_eq!(GC570D_XILINX_REGISTERS.len(), 8);
        assert_eq!(GC570D_XILINX_REGISTERS[3].address, 0x1000);
        assert_eq!(GC570D_XILINX_INPUT_REGISTERS.len(), 7);
        assert_eq!(GC570D_XILINX_INPUT_REGISTERS[6].address, 0x00a1);
    }

    #[test]
    fn control_irq_timeout_matches_c() {
        assert_eq!(GC570D_CONTROL_IRQ_TIMEOUT_US, 3_000_000);
    }
}
