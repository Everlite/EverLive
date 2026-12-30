// SPDX-License-Identifier: GPL-2.0-only
//! Enclosure RGB LED controller for the GC570D (`gc570d-led.c`).
//!
//! Drives the IS31FL32xx-compatible LED matrix controller on `GC570D_LED_BUS`
//! (`0x0120`, 8-bit I2C address `0xe8`) with static RGB, breathing, and
//! colorful-breathing animations.

use std::sync::atomic::Ordering;
use std::sync::Arc;

use crate::dev::{dev_err, dev_info, dev_warn, Gc570dDev};
use crate::i2c::{i2c_write8, i2c_write_buf};
use crate::regs::{
    GC570D_I2C_LED_ADDR8, GC570D_LED_BREATH_DELAY_MS, GC570D_LED_BREATH_STEPS, GC570D_LED_BUS,
    GC570D_LED_MAX_BRIGHTNESS, GC570D_LED_WINDOWS_BLUE,
};
use crate::runtime::{kthread_should_stop, msleep, Kthread};

const LED_CONTROLLER_INIT: &[(u8, u8)] = &[
    (0xfd, 0x0b),
    (0x0a, 0x00),
    (0x01, 0x08),
    (0x0d, 0xe4),
    (0x0e, 0x01),
    (0x14, 0x55),
    (0x15, 0x00),
    (0x18, 0xaa),
    (0x19, 0xaa),
    (0x1a, 0xaa),
    (0x0f, 0xbf),
    (0xfd, 0x00),
];

const LED_COLORFUL_PALETTE: &[(u8, u8, u8)] = &[
    (0xff, 0x00, 0x00), // red
    (0xff, 0xff, 0x00), // yellow
    (0x00, 0xff, 0x00), // green
    (0x00, 0xff, 0xff), // cyan
    (0x00, 0x00, 0xff), // blue
    (0xff, 0x00, 0xff), // magenta
    (0xff, 0xff, 0xff), // final white
];

const LED_RED_REGS: [u8; 5] = [0x2a, 0x29, 0x28, 0x27, 0x26];
const LED_GREEN_REGS: [u8; 5] = [0x36, 0x35, 0x34, 0x33, 0x32];
const LED_BLUE_REGS: [u8; 5] = [0x42, 0x41, 0x40, 0x3f, 0x3e];

fn led_write8(dev: &Gc570dDev, address: u8, value: u8) -> i32 {
    i2c_write8(
        dev,
        &GC570D_LED_BUS,
        GC570D_I2C_LED_ADDR8 as u8,
        address,
        value,
    )
}

fn led_bulk_write(dev: &Gc570dDev, address: u8, values: &[u8]) -> i32 {
    let mut offset = 0usize;
    while offset < values.len() {
        let chunk = (values.len() - offset).min(32);
        let ret = i2c_write_buf(
            dev,
            &GC570D_LED_BUS,
            GC570D_I2C_LED_ADDR8 as u8,
            address.wrapping_add(offset as u8),
            &values[offset..offset + chunk],
        );
        if ret != 0 {
            return ret;
        }
        offset += chunk;
    }
    0
}

fn led_shutdown_locked(dev: &Gc570dDev, state: &mut crate::dev::LedState) -> i32 {
    let mut ret = led_write8(dev, 0xfd, 0x0b);
    if ret == 0 {
        ret = led_write8(dev, 0x0a, 0x00);
    }
    if ret == 0 {
        state.active = false;
        state.initialized = false;
    }
    ret
}

fn led_hw_init_locked(dev: &Gc570dDev, state: &mut crate::dev::LedState) -> i32 {
    if state.initialized {
        return 0;
    }

    for &(addr, val) in LED_CONTROLLER_INIT {
        let ret = led_write8(dev, addr, val);
        if ret != 0 {
            dev_err(
                dev.dev_name(),
                &format!("LED FAIL: controller init register 0x{:02x}: {}", addr, ret),
            );
            let _ = led_shutdown_locked(dev, state);
            return ret;
        }
    }

    let zeros = [0x00u8; 0xb4];
    let ret = led_bulk_write(dev, 0x00, &zeros);
    if ret != 0 {
        dev_err(
            dev.dev_name(),
            &format!("LED FAIL: clear frame-zero PWM registers: {}", ret),
        );
        let _ = led_shutdown_locked(dev, state);
        return ret;
    }

    let mut ret = led_write8(dev, 0xfd, 0x0d);
    if ret == 0 {
        let matrix = [0x55u8; 0x24];
        ret = led_bulk_write(dev, 0x00, &matrix);
    }
    if ret != 0 {
        dev_err(
            dev.dev_name(),
            &format!("LED FAIL: configure matrix page: {}", ret),
        );
        let _ = led_shutdown_locked(dev, state);
        return ret;
    }

    for &(addr, val) in &[
        (0xfd, 0x0b),
        (0x0a, 0x00),
        (0xfd, 0x0b),
        (0x09, 0x00),
        (0x08, 0x00),
        (0xfd, 0x0b),
        (0x0a, 0x01),
        (0xfd, 0x00),
    ] {
        ret = led_write8(dev, addr, val);
        if ret != 0 {
            dev_err(
                dev.dev_name(),
                &format!("LED FAIL: official-driver enable sequence: {}", ret),
            );
            let _ = led_shutdown_locked(dev, state);
            return ret;
        }
    }

    let ones = [0xffu8; 0x12];
    ret = led_bulk_write(dev, 0x00, &ones);
    if ret != 0 {
        dev_err(
            dev.dev_name(),
            &format!("LED FAIL: enable matrix locations: {}", ret),
        );
        let _ = led_shutdown_locked(dev, state);
        return ret;
    }

    state.active = true;
    state.initialized = true;
    dev_info(
        dev.dev_name(),
        "LED PASS: official-driver controller initialization completed",
    );
    0
}

fn led_hw_set_rgb(dev: &Gc570dDev, red: u8, green: u8, blue: u8) -> i32 {
    let ret = led_write8(dev, 0xfd, 0x00);
    if ret != 0 {
        return ret;
    }

    for ((&red_reg, &green_reg), &blue_reg) in LED_RED_REGS
        .iter()
        .zip(LED_GREEN_REGS.iter())
        .zip(LED_BLUE_REGS.iter())
    {
        let mut r = led_write8(dev, red_reg, red);
        if r == 0 {
            r = led_write8(dev, green_reg, green);
        }
        if r == 0 {
            r = led_write8(dev, blue_reg, blue);
        }
        if r != 0 {
            return r;
        }
    }
    0
}

fn update_led_rgb_atomics(dev: &Gc570dDev, red: u8, green: u8, blue: u8) {
    dev.led_rgb[0].store(red, Ordering::Relaxed);
    dev.led_rgb[1].store(green, Ordering::Relaxed);
    dev.led_rgb[2].store(blue, Ordering::Relaxed);
}

fn stop_led_thread(dev: &Gc570dDev) {
    if let Some(t) = dev
        .led_thread
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take()
    {
        t.stop();
    }
}

fn scale_channel(val: u8, brightness: u8, step: u8) -> u8 {
    let max_b = GC570D_LED_MAX_BRIGHTNESS;
    let steps = GC570D_LED_BREATH_STEPS;
    let scaled = (val as u32 * brightness as u32) / max_b;
    ((scaled * step as u32) / steps) as u8
}

fn led_breath_step(dev: &Gc570dDev) -> bool {
    let mut state = dev.led_lock.lock().unwrap_or_else(|e| e.into_inner());
    if (!state.breathing && !state.colorful)
        || state.removing
        || dev.suspended.load(Ordering::SeqCst)
        || dev.removing.load(Ordering::SeqCst)
    {
        return false;
    }

    let (red, green, blue) = if state.colorful {
        let color = LED_COLORFUL_PALETTE[state.palette_index % LED_COLORFUL_PALETTE.len()];
        let b = state.brightness;
        (
            scale_channel(color.0, b, state.step),
            scale_channel(color.1, b, state.step),
            scale_channel(color.2, b, state.step),
        )
    } else {
        let steps = GC570D_LED_BREATH_STEPS;
        (
            ((state.rgb[0] as u32 * state.step as u32) / steps) as u8,
            ((state.rgb[1] as u32 * state.step as u32) / steps) as u8,
            ((state.rgb[2] as u32 * state.step as u32) / steps) as u8,
        )
    };

    let ret = led_hw_set_rgb(dev, red, green, blue);
    if ret != 0 {
        state.breathing = false;
        state.colorful = false;
        dev_err(
            dev.dev_name(),
            &format!(
                "LED FAIL: breathing PWM update at step {}: {}",
                state.step, ret
            ),
        );
        return false;
    }
    update_led_rgb_atomics(dev, red, green, blue);

    let max_step = GC570D_LED_BREATH_STEPS as u8;
    if !state.descending {
        if state.step >= max_step {
            state.descending = true;
        } else {
            state.step += 1;
        }
    } else if state.step <= 1 {
        state.descending = false;
        if state.colorful {
            state.palette_index = (state.palette_index + 1) % LED_COLORFUL_PALETTE.len();
        }
    } else {
        state.step -= 1;
    }
    true
}

/// Set a static RGB colour, cancelling any breathing/colorful animation.
pub fn led_set_rgb(dev: &Gc570dDev, red: u8, green: u8, blue: u8) -> i32 {
    if dev.removing.load(Ordering::SeqCst) {
        return -libc::ENODEV;
    }

    stop_led_thread(dev);

    let mut state = dev.led_lock.lock().unwrap_or_else(|e| e.into_inner());
    if state.removing || dev.removing.load(Ordering::SeqCst) {
        return -libc::ENODEV;
    }

    state.breathing = false;
    state.colorful = false;
    state.rgb = [red, green, blue];
    state.intensity = [red, green, blue];
    state.brightness = if red != 0 || green != 0 || blue != 0 {
        GC570D_LED_MAX_BRIGHTNESS as u8
    } else {
        0
    };
    update_led_rgb_atomics(dev, red, green, blue);

    let mut ret = led_hw_init_locked(dev, &mut state);
    if ret == 0 {
        ret = led_hw_set_rgb(dev, red, green, blue);
    }
    ret
}

/// Select an LED effect by name: `"off"`, `"static"`, `"breathing"` (`"breathe"`,
/// `"wave"`), or `"colorful"` (`"colorful-breathing"`, `"rainbow"`).
pub fn led_set_effect(dev: &Arc<Gc570dDev>, effect: &str) -> i32 {
    let (breathing, colorful, off) = match effect {
        "colorful" | "colorful-breathing" | "rainbow" => (false, true, false),
        "breathing" | "breathe" | "wave" => (true, false, false),
        "static" => (false, false, false),
        "off" => (false, false, true),
        _ => return -libc::EINVAL,
    };

    if dev.removing.load(Ordering::SeqCst) {
        return -libc::ENODEV;
    }

    stop_led_thread(dev);

    {
        let mut state = dev.led_lock.lock().unwrap_or_else(|e| e.into_inner());
        if state.removing || dev.removing.load(Ordering::SeqCst) {
            return -libc::ENODEV;
        }

        if off {
            state.breathing = false;
            state.colorful = false;
            state.brightness = 0;
            update_led_rgb_atomics(dev, 0, 0, 0);
            return led_shutdown_locked(dev, &mut state);
        }

        if state.brightness == 0 {
            state.brightness = GC570D_LED_MAX_BRIGHTNESS as u8;
        }
        if breathing && state.intensity == [0, 0, 0] {
            state.intensity[2] = GC570D_LED_WINDOWS_BLUE as u8;
        }
        let max_b = GC570D_LED_MAX_BRIGHTNESS;
        state.rgb = [
            ((state.intensity[0] as u32 * state.brightness as u32) / max_b) as u8,
            ((state.intensity[1] as u32 * state.brightness as u32) / max_b) as u8,
            ((state.intensity[2] as u32 * state.brightness as u32) / max_b) as u8,
        ];

        let ret = led_hw_init_locked(dev, &mut state);
        if ret != 0 {
            return ret;
        }

        state.breathing = breathing;
        state.colorful = colorful;
        if breathing || colorful {
            state.step = 1;
            state.descending = false;
            state.palette_index = 0;
        } else {
            let [r, g, b] = state.rgb;
            update_led_rgb_atomics(dev, r, g, b);
            return led_hw_set_rgb(dev, r, g, b);
        }
    }

    let dev_worker = Arc::clone(dev);
    match Kthread::spawn("gc570d-led", move || {
        while !kthread_should_stop() && !dev_worker.removing.load(Ordering::SeqCst) {
            if !led_breath_step(&dev_worker) {
                break;
            }
            msleep(GC570D_LED_BREATH_DELAY_MS);
        }
    }) {
        Ok(t) => {
            *dev.led_thread.lock().unwrap_or_else(|e| e.into_inner()) = Some(t);
            0
        }
        Err(e) => {
            dev_warn(
                dev.dev_name(),
                &format!("failed to spawn LED animation thread: {}", e),
            );
            -libc::EIO
        }
    }
}

/// Read the current enclosure LED RGB values lock-free.
pub fn led_current_rgb(dev: &Gc570dDev) -> (u8, u8, u8) {
    (
        dev.led_rgb[0].load(Ordering::Relaxed),
        dev.led_rgb[1].load(Ordering::Relaxed),
        dev.led_rgb[2].load(Ordering::Relaxed),
    )
}

/// Apply an initial `--led` CLI spec (`#rrggbb` hex or effect name such as
/// `off`, `static`, `wave`, `breathing`, `rainbow`, `colorful`).
pub fn led_apply_spec(dev: &Arc<Gc570dDev>, spec: &str) -> i32 {
    let trimmed = spec.trim();
    let hex = trimmed.strip_prefix('#').unwrap_or(trimmed);
    if hex.len() == 6 && hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        if let (Ok(r), Ok(g), Ok(b)) = (
            u8::from_str_radix(&hex[0..2], 16),
            u8::from_str_radix(&hex[2..4], 16),
            u8::from_str_radix(&hex[4..6], 16),
        ) {
            return led_set_rgb(dev, r, g, b);
        }
    }

    let lower = trimmed.to_ascii_lowercase();
    let mapped = match lower.as_str() {
        "wave" => "breathing",
        "rainbow" => "colorful",
        "off" | "static" | "breathing" | "breathe" | "colorful" | "colorful-breathing" => {
            lower.as_str()
        }
        _ => {
            dev_warn(
                dev.dev_name(),
                &format!("Unknown --led spec '{}' ignored", spec),
            );
            return -libc::EINVAL;
        }
    };
    led_set_effect(dev, mapped)
}

/// Stop any LED animation thread and shut down the controller if active.
pub fn led_shutdown_dev(dev: &Gc570dDev) {
    {
        let mut state = dev.led_lock.lock().unwrap_or_else(|e| e.into_inner());
        state.removing = true;
        state.breathing = false;
        state.colorful = false;
    }
    stop_led_thread(dev);

    let mut state = dev.led_lock.lock().unwrap_or_else(|e| e.into_inner());
    if state.active {
        let ret = led_shutdown_locked(dev, &mut state);
        if ret != 0 {
            dev_warn(
                dev.dev_name(),
                &format!("LED shutdown during remove failed: {}", ret),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dev::PciDev;
    use crate::mmio::{Mmio, MockMmio};
    use crate::regs::{
        GC570D_I2C_COMMAND, GC570D_I2C_READ_COMMAND, GC570D_I2C_READ_OK, GC570D_I2C_STATUS,
        GC570D_I2C_WRITE_COMMAND, GC570D_I2C_WRITE_OK,
    };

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

    fn make_test_dev() -> Arc<Gc570dDev> {
        let mock = Arc::new(MockMmio::new(0x10000));
        mock.set_hook(Some(Box::new(move |m2, off, val| {
            let base = GC570D_LED_BUS.base;
            if off == base + GC570D_I2C_COMMAND && val == GC570D_I2C_READ_COMMAND {
                m2.set_reg(base + GC570D_I2C_STATUS, GC570D_I2C_READ_OK);
                m2.raise_irq(GC570D_LED_BUS.irq);
            } else if off == base + GC570D_I2C_COMMAND && val == GC570D_I2C_WRITE_COMMAND {
                m2.set_reg(base + GC570D_I2C_STATUS, GC570D_I2C_WRITE_OK);
                m2.raise_irq(GC570D_LED_BUS.irq);
            }
        })));
        let pdev = PciDev {
            bdf: String::new(),
            vfio: everlive_core::vfio::VfioContext::new(),
            irq_event_valid: std::sync::atomic::AtomicBool::new(false),
            resource0_flags: 0,
        };
        let mut dev = Gc570dDev::new(pdev, Box::new(ArcMmio(mock)), 0x10000);
        dev.control_irq_timeout_us = 10_000;
        Arc::new(dev)
    }

    #[test]
    fn led_set_rgb_and_effects_mock() {
        let dev = make_test_dev();
        assert_eq!(led_set_rgb(&dev, 12, 34, 56), 0);
        assert_eq!(led_current_rgb(&dev), (12, 34, 56));
        {
            let st = dev.led_lock.lock().unwrap_or_else(|e| e.into_inner());
            assert!(st.initialized);
            assert!(st.active);
            assert!(!st.breathing);
            assert!(!st.colorful);
        }

        assert_eq!(led_set_effect(&dev, "invalid-effect"), -libc::EINVAL);
        assert_eq!(led_set_effect(&dev, "static"), 0);
        assert_eq!(led_current_rgb(&dev), (12, 34, 56));

        assert_eq!(led_set_effect(&dev, "breathing"), 0);
        msleep(30);
        assert_eq!(led_set_effect(&dev, "rainbow"), 0);
        msleep(30);
        assert_eq!(led_set_effect(&dev, "off"), 0);
        assert_eq!(led_current_rgb(&dev), (0, 0, 0));

        assert_eq!(led_apply_spec(&dev, "#00ccff"), 0);
        assert_eq!(led_current_rgb(&dev), (0x00, 0xcc, 0xff));
        assert_eq!(led_apply_spec(&dev, "wave"), 0);
        msleep(30);
        assert_eq!(led_apply_spec(&dev, "rainbow"), 0);
        msleep(30);
        assert_eq!(led_apply_spec(&dev, "off"), 0);
        assert_eq!(led_apply_spec(&dev, "not-a-led-spec"), -libc::EINVAL);
        {
            let st = dev.led_lock.lock().unwrap_or_else(|e| e.into_inner());
            assert!(!st.active);
            assert!(!st.initialized);
        }
        led_shutdown_dev(&dev);
    }
}
