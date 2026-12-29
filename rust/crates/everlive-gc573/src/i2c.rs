// SPDX-License-Identifier: GPL-2.0-only
//! Userspace I2C master driver over FPGA BAR0 MMIO.
//!
//! Port of `tools/opengc573-userd/src/gc573_user_i2c.c` / `.h`. Register
//! offsets, command/status bit values, poll counts, and sleep durations are
//! identical to the C original. The C `void *bar0` NULL checks are
//! unrepresentable here because [`Bar0`] guarantees a live mapping.

use std::sync::Mutex;

use everlive_core::compat::{msleep, usleep};
use everlive_core::Bar0;

use crate::hw::{set_gpio, GC573_GPIO_SPLITTER_SCDT};

pub const GC573_I2C_BUS_PRIMARY: u32 = 0;
pub const GC573_I2C_BUS_SECONDARY: u32 = 1;

// Known I2C addresses on GC573.
pub const GC573_I2C_ADDR_IT6805: u16 = 0x48; // IT6805 HDMI 2.0 Receiver
pub const GC573_I2C_ADDR_IT6664: u16 = 0x5b; // IT6664 HDMI 2.0 Transmitter / Passthrough
pub const GC573_I2C_ADDR_MCU_LED: u16 = 0x20; // RGB LED MCU

// FPGA I2C controller register offsets (from the bus base).
pub const GC555_I2C_REG_DIVISOR: usize = 0x00;
pub const GC555_I2C_REG_ADDRESS: usize = 0x04;
pub const GC555_I2C_REG_SUBADDR_LEN: usize = 0x08;
pub const GC555_I2C_REG_WIDTH: usize = 0x0c;
pub const GC555_I2C_REG_SUBADDR: usize = 0x10;
pub const GC555_I2C_REG_COUNT: usize = 0x14;
pub const GC555_I2C_REG_TX_FIFO: usize = 0x18;
pub const GC555_I2C_REG_RX_FIFO: usize = 0x1c;
pub const GC555_I2C_REG_COMMAND: usize = 0x20;
pub const GC555_I2C_REG_STATUS: usize = 0x24;

pub const GC555_I2C_COMMAND_WRITE: u32 = 0x4;
pub const GC555_I2C_COMMAND_READ: u32 = 0x8;
pub const GC555_I2C_COMMAND_FIFO_RESET: u32 = 0x10;
pub const GC555_I2C_STATUS_DONE: u32 = 1 << 0 | 1 << 2;
pub const GC555_I2C_STATUS_ERROR: u32 = 1 << 1;
pub const GC555_I2C_STATUS_TERMINAL: u32 = GC555_I2C_STATUS_DONE | GC555_I2C_STATUS_ERROR;

/// Each FPGA I2C controller has a single command/status/FIFO register set,
/// so two concurrent transactions on the same bus would corrupt each other's
/// address, count and readback. Serialize per bus; the two buses remain
/// fully independent (C: `static pthread_mutex_t g_i2c_bus_locks[2]`).
static I2C_BUS_LOCKS: [Mutex<()>; 2] = [Mutex::new(()), Mutex::new(())];

#[inline]
fn bus_lock_index(bus: u32) -> usize {
    if bus == GC573_I2C_BUS_SECONDARY {
        1
    } else {
        0
    }
}

#[inline]
fn bus_base(bus: u32) -> usize {
    if bus == GC573_I2C_BUS_SECONDARY {
        0x01c0
    } else {
        0x0180
    }
}

/// Subaddress length (1-4 bytes) to hardware code (0-3); else -EINVAL.
fn subaddr_code(len: u32) -> Result<u32, i32> {
    match len {
        1 => Ok(0),
        2 => Ok(1),
        3 => Ok(2),
        4 => Ok(3),
        _ => Err(-libc::EINVAL),
    }
}

/// Port of `gc573_user_i2c_init`: configure I2C bus clock divisors on the
/// FPGA. C returns void; the `set_gpio` result is ignored there as well.
pub fn i2c_init(bar0: Bar0) {
    // 1. Release hardware reset for IT6805 / IT6664 HDMI chips (GPIO 3 =
    // high). Routed through the shared GPIO helper so the output shadow and
    // its lock stay coherent with every other caller.
    let _ = set_gpio(bar0, GC573_GPIO_SPLITTER_SCDT, true, 100);

    // 2. Stop FPGA RGB hardware sequencer to disable red error blink.
    bar0.writel(0x0804, 0);

    // 3. Configure FPGA I2C mode and controllers.
    bar0.writel(0x00120, 0x3d);
    bar0.writel(0x00124, 0x00);
    bar0.writel(0x00128, 0x80);
    msleep(100);

    // Divisor = 125000 / 400 = 312 for 400kHz.
    let divisor: u32 = 312;
    bar0.writel(0x00180, divisor);
    bar0.writel(0x001c0, divisor);
    usleep(10000);
}

/// Port of `gc573_user_i2c_read`.
///
/// `data.len()` takes the role of C's `data_len`; an empty slice mirrors
/// the C `!data || !data_len` -EINVAL case.
pub fn i2c_read(
    bar0: Bar0,
    bus: u32,
    addr: u16,
    subaddr: u32,
    subaddr_len: u32,
    data: &mut [u8],
) -> Result<(), i32> {
    if data.is_empty() {
        return Err(-libc::EINVAL);
    }
    let code = subaddr_code(subaddr_len)?;
    let lock_index = bus_lock_index(bus);
    let reg = bus_base(bus);
    let slave = (addr as u32) << 1;

    let _guard = I2C_BUS_LOCKS[lock_index]
        .lock()
        .unwrap_or_else(|e| e.into_inner());

    bar0.writel(reg + GC555_I2C_REG_ADDRESS, slave | 1);
    bar0.writel(reg + GC555_I2C_REG_SUBADDR_LEN, code);
    bar0.writel(reg + GC555_I2C_REG_SUBADDR, subaddr);
    bar0.writel(reg + GC555_I2C_REG_COMMAND, GC555_I2C_COMMAND_FIFO_RESET);
    bar0.writel(reg + GC555_I2C_REG_WIDTH, 0);
    bar0.writel(reg + GC555_I2C_REG_COUNT, data.len() as u32);

    // Trigger read command.
    bar0.writel(reg + GC555_I2C_REG_COMMAND, GC555_I2C_COMMAND_READ);

    // Poll status (C: `while (timeout-- > 0)` — body runs at most 1000 times,
    // sleeping 200us after every non-terminal read including the last).
    let mut status: u8 = 0;
    let mut timeout = 1000;
    while timeout > 0 {
        timeout -= 1;
        status = bar0.readb(reg + GC555_I2C_REG_STATUS);
        if status as u32 & GC555_I2C_STATUS_TERMINAL != 0 {
            break;
        }
        usleep(200);
    }

    if status as u32 & GC555_I2C_STATUS_DONE == 0 {
        pr_debug!(
            "I2C read timed out (status 0x{:02x}) on addr 0x{:02x} reg 0x{:x}",
            status,
            addr,
            subaddr
        );
        return Err(if status as u32 & GC555_I2C_STATUS_ERROR != 0 {
            -libc::EIO
        } else {
            -libc::ETIMEDOUT
        });
    }

    // Reset FIFO pointer for reading.
    bar0.writel(reg + GC555_I2C_REG_COMMAND, GC555_I2C_COMMAND_FIFO_RESET);

    for byte in data.iter_mut() {
        *byte = bar0.readl(reg + GC555_I2C_REG_RX_FIFO) as u8;
    }

    Ok(())
}

/// Port of `gc573_user_i2c_write`.
pub fn i2c_write(
    bar0: Bar0,
    bus: u32,
    addr: u16,
    subaddr: u32,
    subaddr_len: u32,
    data: &[u8],
) -> Result<(), i32> {
    if data.is_empty() {
        return Err(-libc::EINVAL);
    }
    let code = subaddr_code(subaddr_len)?;
    let lock_index = bus_lock_index(bus);
    let reg = bus_base(bus);
    let slave = (addr as u32) << 1;

    let _guard = I2C_BUS_LOCKS[lock_index]
        .lock()
        .unwrap_or_else(|e| e.into_inner());

    bar0.writel(reg + GC555_I2C_REG_ADDRESS, slave);
    bar0.writel(reg + GC555_I2C_REG_SUBADDR_LEN, code);
    bar0.writel(reg + GC555_I2C_REG_SUBADDR, subaddr);
    bar0.writel(reg + GC555_I2C_REG_COMMAND, GC555_I2C_COMMAND_FIFO_RESET);
    bar0.writel(reg + GC555_I2C_REG_WIDTH, 0);
    bar0.writel(reg + GC555_I2C_REG_COUNT, data.len() as u32);

    for &byte in data.iter() {
        bar0.writel(reg + GC555_I2C_REG_TX_FIFO, byte as u32);
    }

    // Trigger write command.
    bar0.writel(reg + GC555_I2C_REG_COMMAND, GC555_I2C_COMMAND_WRITE);

    // Poll status (same 1000 x 200us budget as the read path).
    let mut status: u8 = 0;
    let mut timeout = 1000;
    while timeout > 0 {
        timeout -= 1;
        status = bar0.readb(reg + GC555_I2C_REG_STATUS);
        if status as u32 & GC555_I2C_STATUS_TERMINAL != 0 {
            break;
        }
        usleep(200);
    }

    if status as u32 & GC555_I2C_STATUS_DONE == 0 {
        pr_debug!(
            "I2C write timed out (status 0x{:02x}) on addr 0x{:02x} reg 0x{:x}",
            status,
            addr,
            subaddr
        );
        return Err(if status as u32 & GC555_I2C_STATUS_ERROR != 0 {
            -libc::EIO
        } else {
            -libc::ETIMEDOUT
        });
    }

    Ok(())
}
