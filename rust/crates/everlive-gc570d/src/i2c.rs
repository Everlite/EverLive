// SPDX-License-Identifier: GPL-2.0-only
//! Internal I2C-controller transactions used to communicate with the HDMI
//! receivers, video splitter, and LED controller.
//!
//! Faithful port of `tools/opengc570d-userd/src/gc570d-i2c.c`. The exact
//! MMIO write ordering of each transaction is preserved (the reads program
//! WIDTH before ADDRESS, the writes issue CLEAR before WIDTH/COUNT — the
//! two paths differ in C and so do they here), as are the error paths and
//! the control-IRQ prepare/wait/finish bracketing.

use crate::dev::Gc570dDev;
use crate::hw::{control_irq_finish, control_irq_prepare, control_irq_wait};
use crate::regs::*;

/// C `gc570d_i2c_read8`.
///
/// `value`, `last_irq` and `last_status` mirror the C nullable
/// out-pointers.
pub fn i2c_read8(
    dev: &Gc570dDev,
    bus: &I2cBus,
    slave_addr8: u8,
    address: u8,
    value: Option<&mut u8>,
    last_irq: Option<&mut u32>,
    last_status: Option<&mut u32>,
) -> i32 {
    let base = bus.base;
    let _g = dev.i2c_lock.lock().unwrap_or_else(|e| e.into_inner());

    dev.mmio
        .writel(base + GC570D_I2C_CLOCK, GC570D_I2C_RX_CLOCK_VALUE);
    control_irq_prepare(dev, bus.irq);
    dev.mmio
        .writel(base + GC570D_I2C_SLAVE, (slave_addr8 | 1) as u32);
    dev.mmio.writel(base + GC570D_I2C_ADDR_LEN, 0);
    dev.mmio.writel(base + GC570D_I2C_WIDTH, 0);
    dev.mmio.writel(base + GC570D_I2C_ADDRESS, address as u32);
    dev.mmio.writel(base + GC570D_I2C_COUNT, 1);
    dev.mmio
        .writel(base + GC570D_I2C_COMMAND, GC570D_I2C_CLEAR_COMMAND);
    dev.mmio
        .writel(base + GC570D_I2C_COMMAND, GC570D_I2C_READ_COMMAND);

    let mut irq_status: u32 = 0;
    let ret = control_irq_wait(dev, bus.irq, &mut irq_status);

    if let Some(p) = last_irq {
        *p = irq_status;
    }

    let transaction_status = dev.mmio.readl(base + GC570D_I2C_STATUS);
    if let Some(p) = last_status {
        *p = transaction_status;
    }

    if ret != 0 {
        dev.mmio
            .writel(base + GC570D_I2C_COMMAND, GC570D_I2C_CLEAR_COMMAND);
        control_irq_finish(dev, bus.irq);
        return ret;
    }

    control_irq_finish(dev, bus.irq);
    if transaction_status & GC570D_I2C_READ_OK == 0 {
        dev.mmio
            .writel(base + GC570D_I2C_COMMAND, GC570D_I2C_CLEAR_COMMAND);
        return -libc::EIO;
    }

    dev.mmio
        .writel(base + GC570D_I2C_COMMAND, GC570D_I2C_CLEAR_COMMAND);

    if let Some(p) = value {
        *p = dev.mmio.readl(base + GC570D_I2C_READ_FIFO) as u8;
    }

    ret
}

/// C `gc570d_i2c_read_buf`.
pub fn i2c_read_buf(
    dev: &Gc570dDev,
    bus: &I2cBus,
    slave_addr8: u8,
    address: u8,
    values: &mut [u8],
    last_irq: Option<&mut u32>,
    last_status: Option<&mut u32>,
) -> i32 {
    let count = values.len();
    if count == 0 || count > 32 {
        return -libc::EINVAL;
    }
    let base = bus.base;
    let _g = dev.i2c_lock.lock().unwrap_or_else(|e| e.into_inner());

    dev.mmio
        .writel(base + GC570D_I2C_CLOCK, GC570D_I2C_RX_CLOCK_VALUE);
    control_irq_prepare(dev, bus.irq);
    dev.mmio
        .writel(base + GC570D_I2C_SLAVE, (slave_addr8 | 1) as u32);
    dev.mmio.writel(base + GC570D_I2C_ADDR_LEN, 0);
    dev.mmio.writel(base + GC570D_I2C_WIDTH, 0);
    dev.mmio.writel(base + GC570D_I2C_ADDRESS, address as u32);
    dev.mmio.writel(base + GC570D_I2C_COUNT, count as u32);
    dev.mmio
        .writel(base + GC570D_I2C_COMMAND, GC570D_I2C_CLEAR_COMMAND);
    dev.mmio
        .writel(base + GC570D_I2C_COMMAND, GC570D_I2C_READ_COMMAND);

    let mut irq_status: u32 = 0;
    let mut ret = control_irq_wait(dev, bus.irq, &mut irq_status);

    if let Some(p) = last_irq {
        *p = irq_status;
    }

    let transaction_status = dev.mmio.readl(base + GC570D_I2C_STATUS);
    if let Some(p) = last_status {
        *p = transaction_status;
    }

    if ret == 0 && transaction_status & GC570D_I2C_READ_OK == 0 {
        ret = -libc::EIO;
    }

    if ret == 0 {
        dev.mmio
            .writel(base + GC570D_I2C_COMMAND, GC570D_I2C_CLEAR_COMMAND);
        for v in values.iter_mut() {
            *v = dev.mmio.readl(base + GC570D_I2C_READ_FIFO) as u8;
        }
    } else {
        // out_clear:
        dev.mmio
            .writel(base + GC570D_I2C_COMMAND, GC570D_I2C_CLEAR_COMMAND);
    }

    // out_finish:
    control_irq_finish(dev, bus.irq);
    ret
}

/// C `gc570d_i2c_write8`.
pub fn i2c_write8(dev: &Gc570dDev, bus: &I2cBus, slave_addr8: u8, address: u8, value: u8) -> i32 {
    let base = bus.base;
    let _g = dev.i2c_lock.lock().unwrap_or_else(|e| e.into_inner());

    dev.mmio
        .writel(base + GC570D_I2C_CLOCK, GC570D_I2C_RX_CLOCK_VALUE);
    control_irq_prepare(dev, bus.irq);
    dev.mmio.writel(base + GC570D_I2C_SLAVE, slave_addr8 as u32);
    dev.mmio.writel(base + GC570D_I2C_ADDR_LEN, 0);
    dev.mmio.writel(base + GC570D_I2C_ADDRESS, address as u32);
    dev.mmio
        .writel(base + GC570D_I2C_COMMAND, GC570D_I2C_CLEAR_COMMAND);
    dev.mmio.writel(base + GC570D_I2C_WIDTH, 0);
    dev.mmio.writel(base + GC570D_I2C_COUNT, 1);
    dev.mmio.writel(base + GC570D_I2C_WRITE_FIFO, value as u32);
    dev.mmio
        .writel(base + GC570D_I2C_COMMAND, GC570D_I2C_WRITE_COMMAND);

    let mut irq_status: u32 = 0;
    let mut ret = control_irq_wait(dev, bus.irq, &mut irq_status);
    let status = dev.mmio.readl(base + GC570D_I2C_STATUS);
    control_irq_finish(dev, bus.irq);
    if ret == 0 && status & GC570D_I2C_WRITE_OK == 0 {
        ret = -libc::EIO;
    }
    dev.mmio
        .writel(base + GC570D_I2C_COMMAND, GC570D_I2C_CLEAR_COMMAND);

    ret
}

/// C `gc570d_i2c_write_buf`.
pub fn i2c_write_buf(
    dev: &Gc570dDev,
    bus: &I2cBus,
    slave_addr8: u8,
    address: u8,
    values: &[u8],
) -> i32 {
    let count = values.len();
    if count == 0 || count > 32 {
        return -libc::EINVAL;
    }
    let base = bus.base;
    let _g = dev.i2c_lock.lock().unwrap_or_else(|e| e.into_inner());

    dev.mmio
        .writel(base + GC570D_I2C_CLOCK, GC570D_I2C_RX_CLOCK_VALUE);
    control_irq_prepare(dev, bus.irq);
    dev.mmio.writel(base + GC570D_I2C_SLAVE, slave_addr8 as u32);
    dev.mmio.writel(base + GC570D_I2C_ADDR_LEN, 0);
    dev.mmio.writel(base + GC570D_I2C_ADDRESS, address as u32);
    dev.mmio
        .writel(base + GC570D_I2C_COMMAND, GC570D_I2C_CLEAR_COMMAND);
    dev.mmio.writel(base + GC570D_I2C_WIDTH, 0);
    dev.mmio.writel(base + GC570D_I2C_COUNT, count as u32);
    for v in values {
        dev.mmio.writel(base + GC570D_I2C_WRITE_FIFO, *v as u32);
    }
    dev.mmio
        .writel(base + GC570D_I2C_COMMAND, GC570D_I2C_WRITE_COMMAND);

    let mut irq_status: u32 = 0;
    let mut ret = control_irq_wait(dev, bus.irq, &mut irq_status);
    let status = dev.mmio.readl(base + GC570D_I2C_STATUS);
    control_irq_finish(dev, bus.irq);
    if ret == 0 && status & GC570D_I2C_WRITE_OK == 0 {
        ret = -libc::EIO;
    }
    dev.mmio
        .writel(base + GC570D_I2C_COMMAND, GC570D_I2C_CLEAR_COMMAND);

    ret
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dev::PciDev;
    use crate::mmio::{Mmio, MockMmio};
    use everlive_core::vfio::VfioContext;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;

    /// Build a device whose mock I2C controller completes every
    /// transaction successfully (READ_OK/WRITE_OK set, IRQ raised) when
    /// the READ/WRITE command is issued, emulating the hardware.
    fn test_dev() -> (Arc<Gc570dDev>, Arc<MockMmio>) {
        let mock = Arc::new(MockMmio::new(0x2000));
        let mock2 = Arc::clone(&mock);
        mock.set_hook(Some(Box::new(move |m: &MockMmio, off: u32, val: u32| {
            // Identify which bus register block was written.
            let (base, irq) = if (GC570D_REG_I2C0_BASE..GC570D_REG_I2C0_BASE + 0x40).contains(&off)
            {
                (GC570D_REG_I2C0_BASE, GC570D_IRQ_I2C0)
            } else if (GC570D_REG_I2C1_BASE..GC570D_REG_I2C1_BASE + 0x40).contains(&off) {
                (GC570D_REG_I2C1_BASE, GC570D_IRQ_I2C1)
            } else if (GC570D_REG_I2C2_BASE..GC570D_REG_I2C2_BASE + 0x40).contains(&off) {
                (GC570D_REG_I2C2_BASE, GC570D_IRQ_I2C2)
            } else {
                return;
            };
            if off == base + GC570D_I2C_COMMAND && val == GC570D_I2C_READ_COMMAND {
                m.set_reg(base + GC570D_I2C_STATUS, GC570D_I2C_READ_OK);
                m.set_reg(base + GC570D_I2C_READ_FIFO, 0xab);
                m.raise_irq(irq);
            } else if off == base + GC570D_I2C_COMMAND && val == GC570D_I2C_WRITE_COMMAND {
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
        let dev = Arc::new(Gc570dDev::new(pdev, Box::new(ArcMmio(mock2)), 0x2000));
        (dev, mock)
    }

    /// Share the Arc<MockMmio> as the device's Mmio trait object.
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

    #[test]
    fn read8_success_programs_registers_in_c_order() {
        let (dev, mock) = test_dev();
        let bus = &GC570D_RECEIVER_BUSES[0];
        let mut value: u8 = 0;
        let mut last_irq: u32 = 0;
        let mut last_status: u32 = 0;
        let ret = i2c_read8(
            &dev,
            bus,
            0x90,
            0x42,
            Some(&mut value),
            Some(&mut last_irq),
            Some(&mut last_status),
        );
        assert_eq!(ret, 0);
        assert_eq!(value, 0xab);
        assert_eq!(last_irq & bus.irq, bus.irq);
        assert_eq!(last_status & GC570D_I2C_READ_OK, GC570D_I2C_READ_OK);
        let base = bus.base;
        assert_eq!(
            mock.get_reg(base + GC570D_I2C_CLOCK),
            GC570D_I2C_RX_CLOCK_VALUE
        );
        assert_eq!(mock.get_reg(base + GC570D_I2C_SLAVE), 0x91);
        assert_eq!(mock.get_reg(base + GC570D_I2C_ADDR_LEN), 0);
        assert_eq!(mock.get_reg(base + GC570D_I2C_WIDTH), 0);
        assert_eq!(mock.get_reg(base + GC570D_I2C_ADDRESS), 0x42);
        assert_eq!(mock.get_reg(base + GC570D_I2C_COUNT), 1);
        // Transaction closed with CLEAR after the FIFO drain.
        assert_eq!(
            mock.get_reg(base + GC570D_I2C_COMMAND),
            GC570D_I2C_CLEAR_COMMAND
        );
        // control_irq_finish cleared the seen bit.
        assert_eq!(dev.control_irq_seen.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn read8_no_read_ok_is_eio() {
        let (dev, mock) = test_dev();
        // Device model that raises the IRQ but never sets READ_OK.
        mock.set_hook(Some(Box::new(move |m: &MockMmio, off: u32, val: u32| {
            if off == GC570D_REG_I2C0_BASE + GC570D_I2C_COMMAND && val == GC570D_I2C_READ_COMMAND {
                m.set_reg(GC570D_REG_I2C0_BASE + GC570D_I2C_STATUS, 0);
                m.raise_irq(GC570D_IRQ_I2C0);
            }
        })));
        let bus = &GC570D_RECEIVER_BUSES[0];
        let mut value: u8 = 0;
        let ret = i2c_read8(&dev, bus, 0x90, 0x42, Some(&mut value), None, None);
        assert_eq!(ret, -libc::EIO);
    }

    #[test]
    fn read8_timeout_returns_etimedout() {
        let mock = Arc::new(MockMmio::new(0x2000));
        // No hook: the controller never completes the transaction.
        let pdev = PciDev {
            bdf: "0000:01:00.0".to_string(),
            vfio: VfioContext::new(),
            irq_event_valid: AtomicBool::new(false),
            resource0_flags: crate::dev::IORESOURCE_MEM,
        };
        let mut dev = Gc570dDev::new(pdev, Box::new(ArcMmio(mock)), 0x2000);
        dev.control_irq_timeout_us = 20_000; // 20 ms instead of 3 s
        let dev = Arc::new(dev);
        let bus = &GC570D_RECEIVER_BUSES[0];
        let mut value: u8 = 0;
        let ret = i2c_read8(&dev, bus, 0x90, 0x42, Some(&mut value), None, None);
        assert_eq!(ret, -libc::ETIMEDOUT);
    }

    #[test]
    fn read_buf_validates_count() {
        let (dev, _mock) = test_dev();
        let bus = &GC570D_RECEIVER_BUSES[0];
        let mut empty: [u8; 0] = [];
        assert_eq!(
            i2c_read_buf(&dev, bus, 0x90, 0, &mut empty, None, None),
            -libc::EINVAL
        );
        let mut too_big = [0u8; 33];
        assert_eq!(
            i2c_read_buf(&dev, bus, 0x90, 0, &mut too_big, None, None),
            -libc::EINVAL
        );
    }

    #[test]
    fn read_buf_reads_count_bytes() {
        let (dev, mock) = test_dev();
        let bus = &GC570D_RECEIVER_BUSES[0];
        let mut values = [0u8; 4];
        let ret = i2c_read_buf(&dev, bus, 0x90, 0x10, &mut values, None, None);
        assert_eq!(ret, 0);
        assert_eq!(mock.get_reg(GC570D_REG_I2C0_BASE + GC570D_I2C_COUNT), 4);
        // The default device model serves 0xab from the read FIFO.
        assert_eq!(values, [0xab, 0xab, 0xab, 0xab]);
    }

    #[test]
    fn write8_success_and_register_order() {
        let (dev, mock) = test_dev();
        let bus = &GC570D_RECEIVER_BUSES[0];
        let ret = i2c_write8(&dev, bus, 0x90, 0x42, 0x77);
        assert_eq!(ret, 0);
        let base = bus.base;
        // Write path: slave without the read bit.
        assert_eq!(mock.get_reg(base + GC570D_I2C_SLAVE), 0x90);
        assert_eq!(mock.get_reg(base + GC570D_I2C_ADDRESS), 0x42);
        assert_eq!(mock.get_reg(base + GC570D_I2C_WIDTH), 0);
        assert_eq!(mock.get_reg(base + GC570D_I2C_COUNT), 1);
        assert_eq!(mock.get_reg(base + GC570D_I2C_WRITE_FIFO), 0x77);
        assert_eq!(
            mock.get_reg(base + GC570D_I2C_COMMAND),
            GC570D_I2C_CLEAR_COMMAND
        );
    }

    #[test]
    fn write8_no_write_ok_is_eio() {
        let (dev, mock) = test_dev();
        mock.set_hook(Some(Box::new(move |m: &MockMmio, off: u32, val: u32| {
            if off == GC570D_REG_I2C0_BASE + GC570D_I2C_COMMAND && val == GC570D_I2C_WRITE_COMMAND {
                m.set_reg(GC570D_REG_I2C0_BASE + GC570D_I2C_STATUS, 0);
                m.raise_irq(GC570D_IRQ_I2C0);
            }
        })));
        let bus = &GC570D_RECEIVER_BUSES[0];
        let ret = i2c_write8(&dev, bus, 0x90, 0x42, 0x77);
        assert_eq!(ret, -libc::EIO);
    }

    #[test]
    fn write_buf_programs_count_and_fifo() {
        let (dev, mock) = test_dev();
        let bus = &GC570D_RECEIVER_BUSES[0];
        let ret = i2c_write_buf(&dev, bus, 0xa8, 0x00, &[1, 2, 3]);
        assert_eq!(ret, 0);
        let base = bus.base;
        assert_eq!(mock.get_reg(base + GC570D_I2C_SLAVE), 0xa8);
        assert_eq!(mock.get_reg(base + GC570D_I2C_COUNT), 3);
        // FIFO keeps the last written byte in the flat mock.
        assert_eq!(mock.get_reg(base + GC570D_I2C_WRITE_FIFO), 3);
    }

    #[test]
    fn write_buf_validates_count() {
        let (dev, _mock) = test_dev();
        let bus = &GC570D_RECEIVER_BUSES[0];
        assert_eq!(i2c_write_buf(&dev, bus, 0xa8, 0, &[]), -libc::EINVAL);
        let big = [0u8; 33];
        assert_eq!(i2c_write_buf(&dev, bus, 0xa8, 0, &big), -libc::EINVAL);
    }
}
