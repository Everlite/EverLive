// SPDX-License-Identifier: GPL-2.0-only
//! Userspace FPGA bridge, GPIO and HDMI link initialization.
//!
//! Port of `tools/opengc573-userd/src/gc573_user_hw.c` / `.h`. Register
//! offsets, reset bit order, poll budgets, sleep durations, and the GPIO
//! output-shadow logic are identical to the C original. Function names drop
//! the C `gc573_user_` prefix (the module path replaces it); constant names
//! are kept verbatim for grep-ability against the C source. The C
//! `void *bar0` NULL checks are unrepresentable because [`Bar0`] guarantees
//! a live mapping.

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Mutex;

use everlive_core::compat::{bit, msleep, usleep_range};
use everlive_core::Bar0;

pub const GC573_REG_VIDEO_SOURCE: usize = 0x01000;
pub const GC573_REG_VIDEO_STATUS: usize = 0x01004;
pub const GC573_REG_VIDEO_WIDTH: usize = 0x01008;
pub const GC573_REG_VIDEO_HEIGHT: usize = 0x0100c;
pub const GC573_REG_DDR_STATUS: usize = 0x0107c;
pub const GC573_REG_GPIO: usize = 0x00040;

// GPIO pin definitions.
pub const GC573_GPIO_SPLITTER_ENABLE: u32 = 1;
pub const GC573_GPIO_INPUT_HPD: u32 = 2;
pub const GC573_GPIO_SPLITTER_SCDT: u32 = 3;
pub const GC573_GPIO_SPLITTER_READY0: u32 = 4;
pub const GC573_GPIO_SPLITTER_RESET: u32 = 5;
pub const GC573_GPIO_SPLITTER_READY1: u32 = 6;
/// The legacy kernel driver also uses READY1 as the TX2 (HDMI OUT) HPD gate.
pub const GC573_GPIO_TX2_HPD_GATE: u32 = GC573_GPIO_SPLITTER_READY1;
pub const GC573_GPIO_TX1_HPD_GATE: u32 = 7;
pub const GC573_GPIO_RECEIVER_RESET: u32 = 8;

/// FPGA DDR sampler gate: budget per attempt and poll interval.
const DDR_LOCK_TIMEOUT_MS: u32 = 2000;
const DDR_LOCK_POLL_MS: u32 = 10;
const DDR_LOCK_STABLE_POLLS: u32 = 5; // 50 ms of continuous lock

/// Software copy of the GPIO output latch (reg 0x00040), its validity flag,
/// and the per-pin mismatch-reported mask (C: `g_gpio_lock` +
/// `g_gpio_shadow` / `g_gpio_shadow_valid` / `g_gpio_mismatch_reported`).
///
/// The FPGA may return live pin levels rather than the last written value on
/// readback. A read-modify-write would then fold input levels back into the
/// register and could clear outputs such as the TX2 HPD gate (GPIO 6). The
/// shadow is seeded from the hardware once and every later write is derived
/// from the shadow only. A one-time warning per pin reports a readback that
/// disagrees with what was written.
struct GpioState {
    shadow: u32,
    shadow_valid: bool,
    mismatch_reported: u32,
}

static GPIO_STATE: Mutex<GpioState> = Mutex::new(GpioState {
    shadow: 0,
    shadow_valid: false,
    mismatch_reported: 0,
});

fn gpio_state() -> std::sync::MutexGuard<'static, GpioState> {
    GPIO_STATE.lock().unwrap_or_else(|e| e.into_inner())
}

/// Port of `gc573_user_set_gpio`.
pub fn set_gpio(bar0: Bar0, pin: u32, high: bool, delay_ms: u32) -> Result<(), i32> {
    if pin >= 32 {
        return Err(-libc::EINVAL);
    }

    {
        let mut st = gpio_state();
        if !st.shadow_valid {
            st.shadow = bar0.readl(GC573_REG_GPIO);
            st.shadow_valid = true;
        }
        let mut val = st.shadow;
        if high {
            val |= bit(pin) as u32;
        } else {
            val &= !(bit(pin) as u32);
        }
        st.shadow = val;

        bar0.writel(GC573_REG_GPIO, val);

        let readback = bar0.readl(GC573_REG_GPIO);
        if ((readback ^ val) & (bit(pin) as u32)) != 0
            && (st.mismatch_reported & (bit(pin) as u32)) == 0
        {
            st.mismatch_reported |= bit(pin) as u32;
            pr_warn!(
                "GPIO{} readback mismatch: wrote 0x{:08x} read 0x{:08x}",
                pin,
                val,
                readback
            );
        }
    }

    if delay_ms != 0 {
        msleep(delay_ms);
    }

    Ok(())
}

/// Port of `gc573_user_gpio_shadow_invalidate`: re-seed the GPIO output
/// shadow. Call after anything that may reload the GPIO latch (bridge reset).
pub fn gpio_shadow_invalidate() {
    let mut st = gpio_state();
    st.shadow_valid = false;
}

/// Port of `gc573_user_get_gpio`.
pub fn get_gpio(bar0: Bar0, pin: u32) -> Result<bool, i32> {
    if pin >= 32 {
        return Err(-libc::EINVAL);
    }
    let val = bar0.readl(GC573_REG_GPIO);
    Ok((val & (bit(pin) as u32)) != 0)
}

/// Port of `gc573_user_set_tx_hpd_gate`: drive the per-port TX HPD gate.
/// `port` is 1 (capture path, GPIO7) or 2 (HDMI OUT, GPIO6).
pub fn set_tx_hpd_gate(bar0: Bar0, port: u32, high: bool) -> Result<(), i32> {
    let pin = match port {
        1 => GC573_GPIO_TX1_HPD_GATE,
        2 => GC573_GPIO_TX2_HPD_GATE,
        _ => return Err(-libc::EINVAL),
    };
    set_gpio(bar0, pin, high, 0)
}

/// Port of `gc573_user_get_tx_hpd_gate`.
pub fn get_tx_hpd_gate(bar0: Bar0, port: u32) -> Result<bool, i32> {
    match port {
        1 => get_gpio(bar0, GC573_GPIO_TX1_HPD_GATE),
        2 => get_gpio(bar0, GC573_GPIO_TX2_HPD_GATE),
        _ => Err(-libc::EINVAL),
    }
}

/// Port of `gc573_user_bridge_reset`: bridge unit resets on register 0x0000c.
pub fn bridge_reset(bar0: Bar0) -> Result<(), i32> {
    const RESET_BITS: [u32; 3] = [bit(0) as u32, bit(8) as u32, bit(9) as u32];

    for reset_bit in RESET_BITS {
        let completion_bit = if reset_bit == bit(0) as u32 {
            bit(3) as u32
        } else {
            reset_bit
        };
        let mut status: u32 = 0;

        bar0.writel(0x0000c, reset_bit);

        // C: `for (int retry = 0; retry <= 10; retry++)` — 11 polls.
        for _ in 0..=10 {
            usleep_range(1000, 2000);
            status = bar0.readl(0x0000c);
            if status & completion_bit != 0 {
                break;
            }
        }

        if status & completion_bit == 0 {
            pr_warn!(
                "Bridge reset bit 0x{:x} timed out, status 0x{:x}",
                reset_bit,
                status
            );
        }
        msleep(30);
    }
    Ok(())
}

/// Port of `gc573_user_bridge_wait_for_ddr`: wait for the FPGA DDR sampler
/// gate (0x0107c).
pub fn bridge_wait_for_ddr(bar0: Bar0) -> Result<(), i32> {
    let mut status = bar0.readl(GC573_REG_DDR_STATUS);
    if status & (bit(0) as u32) != 0 {
        pr_info!("FPGA DDR sampler locked (status 0x{:08x})", status);
        return Ok(());
    }

    for attempt in 0..3 {
        bar0.writel(GC573_REG_DDR_STATUS, 0x8);
        bar0.writel(GC573_REG_DDR_STATUS, 0x1);

        // Poll instead of sleeping the whole window: the sampler normally
        // locks long before the 2 s budget runs out. Only accept a lock that
        // holds for several consecutive polls, so a transient bit right
        // after the kick is not mistaken for it.
        let mut stable = 0;
        let mut waited = DDR_LOCK_POLL_MS;
        while waited <= DDR_LOCK_TIMEOUT_MS {
            msleep(DDR_LOCK_POLL_MS);
            status = bar0.readl(GC573_REG_DDR_STATUS);
            stable = if status & (bit(0) as u32) != 0 {
                stable + 1
            } else {
                0
            };
            if stable >= DDR_LOCK_STABLE_POLLS {
                pr_info!(
                    "FPGA DDR sampler locked on attempt {} after {} ms (status 0x{:08x})",
                    attempt + 1,
                    waited,
                    status
                );
                return Ok(());
            }
            waited += DDR_LOCK_POLL_MS;
        }
    }

    pr_warn!("FPGA DDR sampler init timed out (status 0x{:08x})", status);
    Err(-libc::ETIMEDOUT)
}

/// Port of `gc573_user_hw_init`: full FPGA bridge and link reset sequence.
///
/// Releases IT6805 / IT6664 from hardware reset, asserts HDMI HPD to the
/// console, and sets up the I2C bus controllers. Like C, the return values
/// of the sub-steps are ignored (they cannot fail with a valid BAR0 and
/// in-range pins).
pub fn hw_init(bar0: Bar0) -> Result<(), i32> {
    pr_info!("Initializing FPGA bridge, GPIO rails and HDMI link...");

    // The bridge reset below may reload the GPIO latch: re-seed it.
    gpio_shadow_invalidate();

    // 1. Bridge hardware reset: pulse core & DMA reset bits on 0x0000c.
    let _ = bridge_reset(bar0);

    // 2. Wait for and prime the FPGA DDR sampler gate (0x0107c).
    let _ = bridge_wait_for_ddr(bar0);

    // 3. Assert Splitter Ready 0 (GPIO 4) and clear Splitter SCDT until
    // sync (GPIO 3).
    let _ = set_gpio(bar0, 4, true, 10);
    let _ = set_gpio(bar0, 3, false, 10);

    // 4. Stop FPGA RGB LED hardware sequencer (MMIO 0x0804 = 0).
    bar0.writel(0x0804, 0);

    // 5. Configure FPGA I2C mode.
    bar0.writel(0x00120, 0x3d);
    bar0.writel(0x00124, 0x00);
    bar0.writel(0x00128, 0x80);
    msleep(100);

    // Set I2C divisors (312 for 400kHz).
    let divisor: u32 = 312;
    bar0.writel(0x00180, divisor);
    bar0.writel(0x001c0, divisor);
    bar0.writel(0x00120, divisor);
    usleep_range(10000, 11000);

    // 6. Initialize VIP reset bits (0x50000) and Audio DMA (0x00008).
    bar0.writel(0x50000, 0x3);
    bar0.writel(0x00008, 0x0);

    // 7. Enable FPGA bridge host IRQ routing so PCIe MSI triggers.
    bar0.writel(0x00010, 0x1fff | (bit(13) as u32));
    bar0.writel(0x0001c, 0x0b33);

    // 3. Link: Prepare Splitter.
    msleep(200);
    let _ = set_gpio(bar0, GC573_GPIO_SPLITTER_READY0, true, 2);
    let _ = set_gpio(bar0, GC573_GPIO_SPLITTER_READY1, true, 2);
    let _ = set_gpio(bar0, GC573_GPIO_SPLITTER_ENABLE, false, 2);
    let _ = set_gpio(bar0, GC573_GPIO_SPLITTER_RESET, true, 5);
    let _ = set_gpio(bar0, GC573_GPIO_SPLITTER_RESET, false, 10);
    let _ = set_gpio(bar0, GC573_GPIO_SPLITTER_RESET, true, 5);

    // 4. Link: Reset Receiver (IT6805) via GPIO 8 pulse.
    let _ = set_gpio(bar0, GC573_GPIO_RECEIVER_RESET, true, 5);
    let _ = set_gpio(bar0, GC573_GPIO_RECEIVER_RESET, false, 10);
    let _ = set_gpio(bar0, GC573_GPIO_RECEIVER_RESET, true, 10);

    // 5. Select Video Source 0.
    let src_val = bar0.readl(GC573_REG_VIDEO_SOURCE);
    let src_val = (src_val & !(bit(6) as u32)) | (bit(0) as u32);
    bar0.writel(GC573_REG_VIDEO_SOURCE, src_val);

    // 6. Assert HDMI HPD (Hot-Plug Detect) to console.
    let _ = set_gpio(bar0, GC573_GPIO_INPUT_HPD, true, 50);

    pr_info!("Hardware reset sequence complete. HDMI HPD asserted.");
    Ok(())
}

/// Serializing barrier slot for [`led_write`].
static LED_BARRIER: AtomicU32 = AtomicU32::new(0);

/// Vendor bridge write ends with `lock orl $0,(%rsp)` so a later store
/// cannot pass it (C: `asm volatile("lock orl $0, (%%rsp)" ::: "memory",
/// "cc")`). A SeqCst locked read-modify-write (`fetch_or`) is the same class
/// of serializing locked instruction on x86 and provides the identical
/// full-barrier semantics.
fn led_write(bar0: Bar0, offset: usize, val: u32) {
    bar0.writel(offset, val);
    LED_BARRIER.fetch_or(0, Ordering::SeqCst);
}

/// Port of `gc573_user_bridge_restore_for_led`: DDR gate and VIP release
/// after a core reset. `gc573_user_fpga_reset_dma()` pulses 0x0000c bit 0
/// and returns the LED block to the bitstream default; profile 241 only
/// sticks once this has finished.
pub fn bridge_restore_for_led(bar0: Bar0) -> Result<(), i32> {
    let mut reset = bar0.readl(0x0000c);
    // Bit 0 is the request. Completion is bit 3.
    if reset & (bit(3) as u32) == 0 {
        // C: `for (int i = 0; i < 50 && !(reset & BIT(3)); i++)`.
        let mut i = 0;
        while i < 50 && reset & (bit(3) as u32) == 0 {
            usleep_range(1000, 2000);
            reset = bar0.readl(0x0000c);
            i += 1;
        }
    }
    let _ = bridge_wait_for_ddr(bar0);
    bar0.writel(0x0804, 0);
    bar0.writel(0x50000, 3);
    bar0.writel(0x00008, 0);
    pr_info!(
        "LED bridge reset 0x{:08x} ddr 0x{:08x} vip 0x{:08x}",
        bar0.readl(0x0000c),
        bar0.readl(0x0107c),
        bar0.readl(0x50000)
    );
    Ok(())
}

/// Port of `gc573_led_program` (static in C): profile 241 constant-colour
/// program, same as `gc573_fpga_write_rgb()`.
fn led_program(bar0: Bar0, r: u8, g: u8, b: u8, verbose: bool) {
    let hold = 0xc0010000u32 | ((r as u32) << 8) | (r as u32);

    led_write(bar0, 0x0804, 0);
    usleep_range(1000, 2000);
    led_write(bar0, 0x0800, 0x0000000f);
    for i in 0..5u32 {
        let btn = 0x0808 + i * 24;
        led_write(bar0, btn as usize, 3); // C: btn + 0
        led_write(bar0, (btn + 4) as usize, 3);
        led_write(bar0, (btn + 8) as usize, 4);
        led_write(bar0, (btn + 12) as usize, 4);
        led_write(bar0, (btn + 16) as usize, 5);
        led_write(bar0, (btn + 20) as usize, 5);
    }
    led_write(bar0, 0x2008, 0x00000000);
    led_write(bar0, 0x200c, hold);
    led_write(bar0, 0x2010, 0xc0010000 | ((g as u32) << 8) | (g as u32));
    led_write(bar0, 0x2014, 0xc0010000 | ((b as u32) << 8) | (b as u32));
    if verbose {
        pr_info!(
            "LED script before go 0x{:08x} 0x{:08x} 0x{:08x}",
            bar0.readl(0x2008),
            bar0.readl(0x200c),
            bar0.readl(0x2010)
        );
    }
    led_write(bar0, 0x0804, 0x1f);
    if verbose {
        pr_info!(
            "LED profile {} divider 0x{:08x} button 0x{:08x} enable 0x{:08x}",
            if (r | g | b) != 0 { "color" } else { "off" },
            bar0.readl(0x0800),
            bar0.readl(0x0808),
            bar0.readl(0x0804)
        );
    }
}

/// Port of `gc573_user_set_led_rgb`: set onboard RGB LED color.
pub fn set_led_rgb(bar0: Bar0, r: u8, g: u8, b: u8) -> Result<(), i32> {
    led_program(bar0, r, g, b, true);
    Ok(())
}

/// Port of `gc573_user_set_led_zones`: set individual RGB colors for each
/// of the 5 onboard LED zones. `colors` holds 5 `0x00RRGGBB` values.
pub fn set_led_zones(bar0: Bar0, colors: &[u32; 5]) -> Result<(), i32> {
    led_write(bar0, 0x0804, 0);
    usleep_range(1000, 2000);
    led_write(bar0, 0x0800, 0x0000000f);

    // Assign each of the 5 zones distinct script command slots:
    // Zone i -> R: slot (3 + i*3), G: slot (4 + i*3), B: slot (5 + i*3).
    for i in 0..5u32 {
        let btn = 0x0808 + i * 24;
        let r_cmd = 3 + i * 3;
        let g_cmd = 4 + i * 3;
        let b_cmd = 5 + i * 3;

        led_write(bar0, btn as usize, r_cmd); // C: btn + 0
        led_write(bar0, (btn + 4) as usize, r_cmd);
        led_write(bar0, (btn + 8) as usize, g_cmd);
        led_write(bar0, (btn + 12) as usize, g_cmd);
        led_write(bar0, (btn + 16) as usize, b_cmd);
        led_write(bar0, (btn + 20) as usize, b_cmd);
    }

    led_write(bar0, 0x2008, 0x00000000);

    for (i, &c) in colors.iter().enumerate() {
        let r = (c >> 16) & 0xff;
        let g = (c >> 8) & 0xff;
        let b = c & 0xff;

        let offset = 0x200c + (i as u32) * 12;
        led_write(bar0, offset as usize, 0xc0010000 | (r << 8) | r); // C: offset + 0
        led_write(bar0, (offset + 4) as usize, 0xc0010000 | (g << 8) | g);
        led_write(bar0, (offset + 8) as usize, 0xc0010000 | (b << 8) | b);
    }

    led_write(bar0, 0x0804, 0x1f);
    Ok(())
}

/// Port of `gc573_user_led_refresh`: re-program the same LED profile
/// without logging. Used by the teardown diagnostic and the background
/// daemon to test whether the LED block needs periodic re-arming after the
/// video DMA stops.
pub fn led_refresh(bar0: Bar0, r: u8, g: u8, b: u8) {
    led_program(bar0, r, g, b, false);
}
