// SPDX-License-Identifier: GPL-2.0-only
//! Tests for the everlive-gc573 crate.
//!
//! Includes the port of `test_gc573_wrapper_smoke` from
//! tests/test_vfio_teardown.c, plus hardware-free tests of the i2c/hw port
//! logic running against anonymous mappings that stand in for BAR0.
//!
//! All tests are serialized through SUITE_LOCK because the GPIO shadow and
//! I2C bus locks are process-global statics (as in C) and cargo runs tests
//! in threads.

use std::sync::{Mutex, MutexGuard};

use everlive_core::compat::Bar0;
use everlive_core::vfio::VFIO_BAR0_MAX_SIZE;
use everlive_gc573::hw;
use everlive_gc573::i2c;
use everlive_gc573::vfio as gvfio;

static SUITE_LOCK: Mutex<()> = Mutex::new(());

fn suite() -> MutexGuard<'static, ()> {
    SUITE_LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

// ---------------------------------------------------------------------------
// Port of test_gc573_wrapper_smoke (tests/test_vfio_teardown.c)
// ---------------------------------------------------------------------------

#[test]
fn test_gc573_wrapper_smoke() {
    let _g = suite();

    let mut ctx = gvfio::gc573_vfio_ctx_init();
    assert_eq!(ctx.container_fd, -1);
    assert_eq!(ctx.group_fd, -1);
    assert_eq!(ctx.device_fd, -1);
    assert_eq!(ctx.irq_efd, -1);

    let ops = gvfio::gc573_vfio_ops();
    assert_eq!(ops.model_slug.as_deref(), Some("gc573"));
    assert_eq!(ops.log_tag.as_deref(), Some("GC573-USER"));
    assert_eq!(ops.card_label.as_deref(), Some("GC573"));
    assert_eq!(
        ops.not_found_msg.as_deref(),
        Some("No AVerMedia GC573 device (1461:0054/0055) found on PCIe bus!")
    );
    assert_eq!(
        ops.bar0_mapped_label.as_deref(),
        Some("Successfully mapped GC573 BAR0 MMIO")
    );

    // gc573_vfio_validate_bar0_size delegates to core.
    let page = 4096usize;
    assert_eq!(
        gvfio::gc573_vfio_validate_bar0_size(page, page, page, VFIO_BAR0_MAX_SIZE as usize),
        Ok(page)
    );

    // irq_lock / irq_unlock smoke (C: gc573_vfio_irq_lock/unlock).
    {
        let _guard = ctx.irq_lock.lock().unwrap();
    }

    gvfio::gc573_vfio_cleanup(&mut ctx);
    assert_eq!(ctx.container_fd, -1);
    assert_eq!(ctx.device_fd, -1);
}

// ---------------------------------------------------------------------------
// Fake-BAR helpers
// ---------------------------------------------------------------------------

const FAKE_BAR_LEN: usize = 0x80000; // covers the 0x50000 VIP register

fn fake_bar() -> (*mut u8, Bar0) {
    // SAFETY: anonymous mmap with valid arguments; checked for MAP_FAILED.
    let ptr = unsafe {
        libc::mmap(
            std::ptr::null_mut(),
            FAKE_BAR_LEN,
            libc::PROT_READ | libc::PROT_WRITE,
            libc::MAP_PRIVATE | libc::MAP_ANONYMOUS,
            -1,
            0,
        )
    };
    assert_ne!(ptr, libc::MAP_FAILED, "fake BAR mmap failed");
    // SAFETY: ptr..ptr+FAKE_BAR_LEN is the live anonymous mapping above.
    let bar0 = unsafe { Bar0::from_raw(ptr as *mut u8, FAKE_BAR_LEN) }.expect("non-null fake BAR");
    (ptr as *mut u8, bar0)
}

/// # SAFETY
/// `ptr` must come from `fake_bar` and still be mapped.
unsafe fn free_bar(ptr: *mut u8) {
    // SAFETY: Caller contract; munmap of our own anonymous mapping.
    unsafe {
        libc::munmap(ptr as *mut libc::c_void, FAKE_BAR_LEN);
    }
}

// ---------------------------------------------------------------------------
// GPIO shadow logic (port of gc573_user_set_gpio/get_gpio)
// ---------------------------------------------------------------------------

#[test]
fn test_gpio_shadow_read_modify_write() {
    let _g = suite();
    let (ptr, bar0) = fake_bar();
    hw::gpio_shadow_invalidate();

    // Fresh zero page: shadow seeds from hardware (0).
    hw::set_gpio(bar0, 4, true, 0).unwrap();
    assert_eq!(bar0.readl(hw::GC573_REG_GPIO), 1 << 4);
    assert!(hw::get_gpio(bar0, 4).unwrap());
    assert!(!hw::get_gpio(bar0, 3).unwrap());

    // A second pin derives from the shadow, not from a read-modify-write of
    // the register (which on real hardware may return live pin levels).
    hw::set_gpio(bar0, 6, true, 0).unwrap();
    assert_eq!(bar0.readl(hw::GC573_REG_GPIO), (1 << 4) | (1 << 6));

    // Clearing one pin preserves the other.
    hw::set_gpio(bar0, 4, false, 0).unwrap();
    assert_eq!(bar0.readl(hw::GC573_REG_GPIO), 1 << 6);

    // Pin range validation (C: pin >= 32 -> -EINVAL).
    assert_eq!(hw::set_gpio(bar0, 32, true, 0), Err(-libc::EINVAL));
    assert_eq!(hw::get_gpio(bar0, 32), Err(-libc::EINVAL));

    // SAFETY: ptr from fake_bar, still mapped.
    unsafe { free_bar(ptr) };
}

#[test]
fn test_gpio_shadow_survives_external_register_change() {
    let _g = suite();
    let (ptr, bar0) = fake_bar();
    hw::gpio_shadow_invalidate();

    hw::set_gpio(bar0, 4, true, 0).unwrap();
    // Simulate the FPGA reloading the latch (e.g. bridge reset) behind our
    // back: the register no longer matches the shadow.
    bar0.writel(hw::GC573_REG_GPIO, 0);
    // The next write must still be derived from the shadow (bit 4 set),
    // not from the clobbered register value.
    hw::set_gpio(bar0, 6, true, 0).unwrap();
    assert_eq!(bar0.readl(hw::GC573_REG_GPIO), (1 << 4) | (1 << 6));

    // After an explicit invalidate, the shadow re-seeds from hardware.
    hw::gpio_shadow_invalidate();
    hw::set_gpio(bar0, 7, true, 0).unwrap();
    assert_eq!(
        bar0.readl(hw::GC573_REG_GPIO),
        (1 << 4) | (1 << 6) | (1 << 7)
    );

    // SAFETY: ptr from fake_bar, still mapped.
    unsafe { free_bar(ptr) };
}

#[test]
fn test_tx_hpd_gate_port_validation() {
    let _g = suite();
    let (ptr, bar0) = fake_bar();
    hw::gpio_shadow_invalidate();

    // Port 1 -> GPIO 7, port 2 -> GPIO 6 (READY1).
    hw::set_tx_hpd_gate(bar0, 1, true).unwrap();
    assert!(hw::get_tx_hpd_gate(bar0, 1).unwrap());
    assert!(!hw::get_tx_hpd_gate(bar0, 2).unwrap());
    hw::set_tx_hpd_gate(bar0, 2, true).unwrap();
    assert!(hw::get_tx_hpd_gate(bar0, 2).unwrap());
    assert_eq!(
        bar0.readl(hw::GC573_REG_GPIO) & ((1 << 7) | (1 << 6)),
        (1 << 7) | (1 << 6)
    );

    assert_eq!(hw::set_tx_hpd_gate(bar0, 0, true), Err(-libc::EINVAL));
    assert_eq!(hw::set_tx_hpd_gate(bar0, 3, true), Err(-libc::EINVAL));
    assert_eq!(hw::get_tx_hpd_gate(bar0, 0), Err(-libc::EINVAL));

    // SAFETY: ptr from fake_bar, still mapped.
    unsafe { free_bar(ptr) };
}

// ---------------------------------------------------------------------------
// Bridge reset / DDR wait (port of gc573_user_bridge_reset / _wait_for_ddr)
// ---------------------------------------------------------------------------

#[test]
fn test_bridge_reset_on_fake_bar() {
    let _g = suite();
    let (ptr, bar0) = fake_bar();

    // Fake memory returns what was written: bit 0's completion bit (bit 3)
    // never appears, so that leg times out with a warning after 11 polls;
    // bits 8/9 complete immediately because the written bit reads back.
    hw::bridge_reset(bar0).unwrap();
    // Last write wins on the fake register: bit 9.
    assert_eq!(bar0.readl(0x0000c), 1 << 9);

    // SAFETY: ptr from fake_bar, still mapped.
    unsafe { free_bar(ptr) };
}

#[test]
fn test_bridge_wait_for_ddr_already_locked() {
    let _g = suite();
    let (ptr, bar0) = fake_bar();

    bar0.writel(hw::GC573_REG_DDR_STATUS, 1);
    // Locked at entry: returns immediately without kicking the gate.
    hw::bridge_wait_for_ddr(bar0).unwrap();
    assert_eq!(bar0.readl(hw::GC573_REG_DDR_STATUS), 1);

    // SAFETY: ptr from fake_bar, still mapped.
    unsafe { free_bar(ptr) };
}

#[test]
fn test_bridge_wait_for_ddr_kick_and_lock() {
    let _g = suite();
    let (ptr, bar0) = fake_bar();

    // Not locked at entry (zero page). The kick writes 0x8 then 0x1; the
    // fake register then reads back bit 0 set, so the poll loop counts 5
    // stable polls and reports a lock on attempt 1.
    hw::bridge_wait_for_ddr(bar0).unwrap();
    assert_eq!(bar0.readl(hw::GC573_REG_DDR_STATUS) & 1, 1);

    // SAFETY: ptr from fake_bar, still mapped.
    unsafe { free_bar(ptr) };
}

// ---------------------------------------------------------------------------
// I2C (port of gc573_user_i2c_read/write)
// ---------------------------------------------------------------------------

#[test]
fn test_i2c_argument_validation() {
    let _g = suite();
    let (ptr, bar0) = fake_bar();

    let mut buf = [0u8; 4];
    // Empty buffer mirrors C's !data || !data_len -> -EINVAL.
    assert_eq!(
        i2c::i2c_read(bar0, 0, i2c::GC573_I2C_ADDR_IT6805, 0, 1, &mut []),
        Err(-libc::EINVAL)
    );
    assert_eq!(
        i2c::i2c_write(bar0, 0, i2c::GC573_I2C_ADDR_IT6805, 0, 1, &[]),
        Err(-libc::EINVAL)
    );
    // Subaddress length outside 1..=4 -> -EINVAL (before any MMIO).
    assert_eq!(
        i2c::i2c_read(bar0, 0, i2c::GC573_I2C_ADDR_IT6805, 0, 0, &mut buf),
        Err(-libc::EINVAL)
    );
    assert_eq!(
        i2c::i2c_read(bar0, 0, i2c::GC573_I2C_ADDR_IT6805, 0, 5, &mut buf),
        Err(-libc::EINVAL)
    );
    assert_eq!(
        i2c::i2c_write(bar0, 1, i2c::GC573_I2C_ADDR_IT6664, 0, 7, &buf),
        Err(-libc::EINVAL)
    );

    // SAFETY: ptr from fake_bar, still mapped.
    unsafe { free_bar(ptr) };
}

#[test]
fn test_i2c_read_success_path_register_sequence() {
    let _g = suite();
    let (ptr, bar0) = fake_bar();

    // Pre-seed the primary bus status register with DONE so the poll loop
    // terminates on the first read (fake hardware completes instantly).
    let base = 0x0180usize;
    bar0.writeb(
        base + i2c::GC555_I2C_REG_STATUS,
        (i2c::GC555_I2C_STATUS_DONE | 0x20) as u8,
    );
    // Pre-seed the RX FIFO register with a recognizable byte.
    bar0.writel(base + i2c::GC555_I2C_REG_RX_FIFO, 0x0000_00a5);

    let mut buf = [0u8; 3];
    i2c::i2c_read(bar0, 0, i2c::GC573_I2C_ADDR_IT6805, 0x10, 1, &mut buf).unwrap();

    // Every read returns the FIFO dword truncated to u8 (C: (u8)readl(...)).
    assert_eq!(buf, [0xa5, 0xa5, 0xa5]);

    // Verify the register sequence the transaction left behind:
    // ADDRESS = slave<<1 | 1 (read), SUBADDR_LEN = code(1 byte) = 0,
    // SUBADDR = 0x10, COUNT = 3, COMMAND = FIFO_RESET (last write).
    assert_eq!(
        bar0.readl(base + i2c::GC555_I2C_REG_ADDRESS),
        (0x48u32 << 1) | 1
    );
    assert_eq!(bar0.readl(base + i2c::GC555_I2C_REG_SUBADDR_LEN), 0);
    assert_eq!(bar0.readl(base + i2c::GC555_I2C_REG_SUBADDR), 0x10);
    assert_eq!(bar0.readl(base + i2c::GC555_I2C_REG_COUNT), 3);
    assert_eq!(
        bar0.readl(base + i2c::GC555_I2C_REG_COMMAND),
        i2c::GC555_I2C_COMMAND_FIFO_RESET
    );

    // SAFETY: ptr from fake_bar, still mapped.
    unsafe { free_bar(ptr) };
}

#[test]
fn test_i2c_write_success_path_register_sequence() {
    let _g = suite();
    let (ptr, bar0) = fake_bar();

    // Secondary bus (base 0x01c0), pre-seeded DONE status.
    let base = 0x01c0usize;
    bar0.writeb(
        base + i2c::GC555_I2C_REG_STATUS,
        i2c::GC555_I2C_STATUS_DONE as u8,
    );

    let payload = [0xde, 0xad, 0xbe, 0xef];
    // 2-byte subaddress -> code 1.
    i2c::i2c_write(bar0, 1, i2c::GC573_I2C_ADDR_IT6664, 0x1234, 2, &payload).unwrap();

    // ADDRESS = slave<<1 (write, no read bit), SUBADDR_LEN code = 1.
    assert_eq!(bar0.readl(base + i2c::GC555_I2C_REG_ADDRESS), 0x5bu32 << 1);
    assert_eq!(bar0.readl(base + i2c::GC555_I2C_REG_SUBADDR_LEN), 1);
    assert_eq!(bar0.readl(base + i2c::GC555_I2C_REG_SUBADDR), 0x1234);
    assert_eq!(bar0.readl(base + i2c::GC555_I2C_REG_COUNT), 4);
    // TX FIFO holds the last written byte; COMMAND holds WRITE (the status
    // poll does not write COMMAND afterwards on the success path).
    assert_eq!(bar0.readl(base + i2c::GC555_I2C_REG_TX_FIFO), 0xef);
    assert_eq!(
        bar0.readl(base + i2c::GC555_I2C_REG_COMMAND),
        i2c::GC555_I2C_COMMAND_WRITE
    );

    // SAFETY: ptr from fake_bar, still mapped.
    unsafe { free_bar(ptr) };
}

#[test]
fn test_i2c_read_timeout_and_error_status() {
    let _g = suite();
    let (ptr, bar0) = fake_bar();

    // Status register reads 0 forever: 1000 polls x 200us without DONE and
    // without ERROR -> -ETIMEDOUT.
    let mut buf = [0u8; 1];
    assert_eq!(
        i2c::i2c_read(bar0, 0, i2c::GC573_I2C_ADDR_IT6805, 0, 1, &mut buf),
        Err(-libc::ETIMEDOUT)
    );

    // Status with ERROR but no DONE -> -EIO (terminal, first poll).
    let base = 0x0180usize;
    bar0.writeb(
        base + i2c::GC555_I2C_REG_STATUS,
        i2c::GC555_I2C_STATUS_ERROR as u8,
    );
    assert_eq!(
        i2c::i2c_read(bar0, 0, i2c::GC573_I2C_ADDR_IT6805, 0, 1, &mut buf),
        Err(-libc::EIO)
    );

    // SAFETY: ptr from fake_bar, still mapped.
    unsafe { free_bar(ptr) };
}

// ---------------------------------------------------------------------------
// LED programming (port of gc573_led_program / set_led_zones)
// ---------------------------------------------------------------------------

#[test]
fn test_set_led_rgb_programs_profile_241() {
    let _g = suite();
    let (ptr, bar0) = fake_bar();

    hw::set_led_rgb(bar0, 0x11, 0x22, 0x33).unwrap();

    // hold = 0xc0010000 | (r << 8) | r at 0x200c; G at 0x2010; B at 0x2014.
    assert_eq!(bar0.readl(0x200c), 0xc0010000 | (0x11 << 8) | 0x11);
    assert_eq!(bar0.readl(0x2010), 0xc0010000 | (0x22 << 8) | 0x22);
    assert_eq!(bar0.readl(0x2014), 0xc0010000 | (0x33 << 8) | 0x33);
    // Sequencer enabled at the end (0x0804 = 0x1f), divider 0x0f at 0x0800.
    assert_eq!(bar0.readl(0x0804), 0x1f);
    assert_eq!(bar0.readl(0x0800), 0x0f);
    // Zone 0 button slots: 3,3,4,4,5,5 at 0x0808 + {0,4,8,12,16,20}.
    assert_eq!(bar0.readl(0x0808), 3);
    assert_eq!(bar0.readl(0x0810), 4);
    assert_eq!(bar0.readl(0x0818), 5);

    // SAFETY: ptr from fake_bar, still mapped.
    unsafe { free_bar(ptr) };
}

#[test]
fn test_set_led_zones_programs_per_zone_slots() {
    let _g = suite();
    let (ptr, bar0) = fake_bar();

    let colors = [
        0x00ff_0000, // zone 0: red
        0x0000_ff00, // zone 1: green
        0x0000_00ff, // zone 2: blue
        0x00ff_ff00, // zone 3: yellow
        0x0000_0000, // zone 4: off
    ];
    hw::set_led_zones(bar0, &colors).unwrap();

    // Zone i color slots live at 0x200c + i*12: R, G, B dwords.
    for (i, &c) in colors.iter().enumerate() {
        let r = (c >> 16) & 0xff;
        let g = (c >> 8) & 0xff;
        let b = c & 0xff;
        let offset = 0x200c + i * 12;
        assert_eq!(
            bar0.readl(offset),
            0xc0010000 | (r << 8) | r,
            "zone {} R",
            i
        );
        assert_eq!(
            bar0.readl(offset + 4),
            0xc0010000 | (g << 8) | g,
            "zone {} G",
            i
        );
        assert_eq!(
            bar0.readl(offset + 8),
            0xc0010000 | (b << 8) | b,
            "zone {} B",
            i,
        );
    }

    // Zone i button slots use command slots 3+i*3 / 4+i*3 / 5+i*3.
    // Zone 2 (i=2): R cmd 9, G cmd 10, B cmd 11 at btn = 0x0808 + 2*24.
    let btn = 0x0808 + 2 * 24;
    assert_eq!(bar0.readl(btn), 9);
    assert_eq!(bar0.readl(btn + 8), 10);
    assert_eq!(bar0.readl(btn + 16), 11);

    assert_eq!(bar0.readl(0x0804), 0x1f);

    // SAFETY: ptr from fake_bar, still mapped.
    unsafe { free_bar(ptr) };
}

// ---------------------------------------------------------------------------
// Full hw_init sequence on a fake BAR (smoke; ~0.6 s of C-identical sleeps)
// ---------------------------------------------------------------------------

#[test]
fn test_hw_init_on_fake_bar() {
    let _g = suite();
    let (ptr, bar0) = fake_bar();
    hw::gpio_shadow_invalidate();

    hw::hw_init(bar0).unwrap();

    // I2C divisors programmed on both buses and the mode register.
    assert_eq!(bar0.readl(0x00180), 312);
    assert_eq!(bar0.readl(0x001c0), 312);
    assert_eq!(bar0.readl(0x00120), 312);
    // VIP reset bits and audio DMA.
    assert_eq!(bar0.readl(0x50000), 3);
    assert_eq!(bar0.readl(0x00008), 0);
    // Host IRQ routing.
    assert_eq!(bar0.readl(0x00010), 0x1fff | (1 << 13));
    assert_eq!(bar0.readl(0x0001c), 0x0b33);
    // Video source 0 selected (bit 0 set, bit 6 cleared).
    assert_eq!(bar0.readl(hw::GC573_REG_VIDEO_SOURCE) & 0x41, 0x01);
    // GPIO shadow accumulated every set_gpio call of the sequence:
    // pins 4, 6, 5, 8, 2 end high; pins 3, 1 end low.
    let gpio = bar0.readl(hw::GC573_REG_GPIO);
    assert_eq!(gpio & (1 << 4), 1 << 4, "READY0 high");
    assert_eq!(gpio & (1 << 6), 1 << 6, "READY1 high");
    assert_eq!(gpio & (1 << 5), 1 << 5, "SPLITTER_RESET high (last write)");
    assert_eq!(gpio & (1 << 8), 1 << 8, "RECEIVER_RESET high (last write)");
    assert_eq!(gpio & (1 << 2), 1 << 2, "INPUT_HPD high");
    assert_eq!(gpio & (1 << 3), 0, "SCDT low");
    assert_eq!(gpio & (1 << 1), 0, "SPLITTER_ENABLE low");

    // SAFETY: ptr from fake_bar, still mapped.
    unsafe { free_bar(ptr) };
}
