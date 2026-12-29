// SPDX-License-Identifier: GPL-2.0-only
//! gc573_user_probe — Userspace VFIO hardware probe tool for AVerMedia GC573.
//!
//! Faithful port of `tools/opengc573-userd/src/gc573_user_probe.c`.

use std::process::ExitCode;

use everlive_core::Bar0;
use everlive_gc573::hw;
use everlive_gc573::i2c::{
    self, GC573_I2C_ADDR_IT6664, GC573_I2C_ADDR_IT6805, GC573_I2C_ADDR_MCU_LED,
    GC573_I2C_BUS_PRIMARY, GC573_I2C_BUS_SECONDARY,
};
use everlive_gc573::vfio;

const GC555_BRIDGE_REG_VERSION: usize = 0x00000;
const GC555_BRIDGE_REG_GPIO: usize = 0x00040;
const GC555_BRIDGE_REG_VIDEO_STATUS: usize = 0x01004;
const GC555_BRIDGE_REG_VIDEO_WIDTH: usize = 0x01008;
const GC555_BRIDGE_REG_VIDEO_HEIGHT: usize = 0x0100c;
const GC555_BRIDGE_REG_DDR_STATUS: usize = 0x0107c;

fn main() -> ExitCode {
    let pci_addr = std::env::args().nth(1);

    println!("====================================================");
    println!("  OpenGC573 Userspace Driver Hardware Probe (VFIO)  ");
    println!("====================================================\n");

    let mut ctx = vfio::gc573_vfio_ctx_init();
    if let Err(ret) = vfio::gc573_vfio_init(&mut ctx, pci_addr.as_deref()) {
        eprintln!(
            "\n[FATAL] Failed to initialize GC573 VFIO interface: {}",
            ret
        );
        eprintln!("Make sure the card is bound to vfio-pci:");
        eprintln!("  sudo ./tools/opengc573-userd/vfio_pci_bind.sh --bind\n");
        return ExitCode::from(1);
    }

    // SAFETY: gc573_vfio_init() succeeded, so ctx.bar0 is a live MMIO
    // mapping of ctx.bar0_size bytes owned by ctx; it stays mapped until
    // gc573_vfio_cleanup() at the end of main.
    let Some(bar0) = (unsafe { Bar0::from_raw(ctx.bar0, ctx.bar0_size) }) else {
        eprintln!("[FATAL] VFIO init succeeded but BAR0 is not mapped");
        vfio::gc573_vfio_cleanup(&mut ctx);
        return ExitCode::from(1);
    };

    println!("\n--- Reading FPGA Registers via Userspace MMIO ---");
    let version = bar0.readl(GC555_BRIDGE_REG_VERSION);
    let vid_status = bar0.readl(GC555_BRIDGE_REG_VIDEO_STATUS);
    let vid_w = bar0.readl(GC555_BRIDGE_REG_VIDEO_WIDTH);
    let vid_h = bar0.readl(GC555_BRIDGE_REG_VIDEO_HEIGHT);
    let ddr_status = bar0.readl(GC555_BRIDGE_REG_DDR_STATUS);
    let gpio = bar0.readl(GC555_BRIDGE_REG_GPIO);

    println!("  FPGA Firmware Version : 0x{:08x}", version);
    println!("  DDR Memory Status     : 0x{:08x}", ddr_status);
    println!("  GPIO Register         : 0x{:08x}", gpio);
    println!("  Video Engine Status   : 0x{:08x}", vid_status);
    println!("  Reported Resolution   : {} x {}", vid_w, vid_h);

    println!("\n--- Initializing FPGA Rails, Link Reset and LED ---");
    let _ = hw::hw_init(bar0);

    // Set LED to solid Cyan to visually confirm Userspace control
    let _ = hw::set_led_rgb(bar0, 0x00, 0xcc, 0xff);
    println!("  [✓] Set Onboard RGB LED to solid Cyan (Userspace Active)");

    println!("\n--- Probing I2C Devices ---");
    let mut it6805_id = [0u8; 4];
    match i2c::i2c_read(
        bar0,
        GC573_I2C_BUS_PRIMARY,
        GC573_I2C_ADDR_IT6805,
        0x00,
        1,
        &mut it6805_id,
    ) {
        Ok(()) => println!(
            "  [✓] IT6805 HDMI 2.0 Receiver responded at 0x{:02x}: {:02x} {:02x} {:02x} {:02x}",
            GC573_I2C_ADDR_IT6805, it6805_id[0], it6805_id[1], it6805_id[2], it6805_id[3]
        ),
        Err(ret) => println!(
            "  [!] IT6805 probe returned {} (might need GPIO reset pulse)",
            ret
        ),
    }

    // Probe IT6664 (HDMI Transmitter / Passthrough) on Primary Bus (0x5b)
    let mut it6664_id = [0u8; 4];
    match i2c::i2c_read(
        bar0,
        GC573_I2C_BUS_PRIMARY,
        GC573_I2C_ADDR_IT6664,
        0x00,
        1,
        &mut it6664_id,
    ) {
        Ok(()) => println!(
            "  [✓] IT6664 HDMI Transmitter responded at 0x{:02x}: {:02x} {:02x} {:02x} {:02x}",
            GC573_I2C_ADDR_IT6664, it6664_id[0], it6664_id[1], it6664_id[2], it6664_id[3]
        ),
        Err(ret) => println!("  [!] IT6664 probe returned {}", ret),
    }

    // Probe RGB LED MCU on Secondary Bus (0x20)
    let mut mcu_id = [0u8; 4];
    match i2c::i2c_read(
        bar0,
        GC573_I2C_BUS_SECONDARY,
        GC573_I2C_ADDR_MCU_LED,
        0x00,
        1,
        &mut mcu_id,
    ) {
        Ok(()) => println!(
            "  [✓] RGB LED Controller responded at 0x{:02x}: {:02x} {:02x} {:02x} {:02x}",
            GC573_I2C_ADDR_MCU_LED, mcu_id[0], mcu_id[1], mcu_id[2], mcu_id[3]
        ),
        Err(ret) => println!("  [!] RGB LED MCU probe returned {}", ret),
    }

    println!("\n--- Testing Userspace IOMMU DMA Buffer Allocation ---");
    let test_dma_size: usize = 4 * 1024 * 1024; // 4 MB (fits within default 8MB user memlock limit)
                                                // SAFETY: anonymous private mapping of test_dma_size bytes; the returned
                                                // pointer is checked against MAP_FAILED before use and munmap'd below.
    let dma_buf = unsafe {
        libc::mmap(
            std::ptr::null_mut(),
            test_dma_size,
            libc::PROT_READ | libc::PROT_WRITE,
            libc::MAP_PRIVATE | libc::MAP_ANONYMOUS,
            -1,
            0,
        )
    };
    if dma_buf != libc::MAP_FAILED {
        let test_iova: u64 = 0x2000_0000;
        match vfio::gc573_vfio_map_dma(&mut ctx, dma_buf as *mut u8, test_dma_size, test_iova) {
            Ok(()) => {
                println!(
                    "  [✓] IOMMU DMA Mapping succeeded (4 MB at IOVA 0x{:x})",
                    test_iova
                );
                let _ = vfio::gc573_vfio_unmap_dma(&mut ctx, test_iova, test_dma_size);
            }
            Err(ret) => println!("  [!] IOMMU DMA Mapping failed: {}", ret),
        }
        // SAFETY: dma_buf/test_dma_size are the exact pair returned by the
        // mmap above; the IOMMU mapping was dropped first.
        unsafe { libc::munmap(dma_buf, test_dma_size) };
    } else {
        println!("  [!] Failed to allocate userspace test memory");
    }

    println!("\n--- Testing MSI Interrupt EventFD Setup ---");
    match vfio::gc573_vfio_setup_msi(&mut ctx) {
        Ok(()) => println!(
            "  [✓] Hardware MSI interrupt line wired to userspace eventfd: {}",
            ctx.irq_efd
        ),
        Err(ret) => println!("  [!] Interrupt setup failed: {}", ret),
    }

    println!("\n--- Cleaning up and Releasing Hardware ---");
    vfio::gc573_vfio_cleanup(&mut ctx);

    println!("\n[SUCCESS] Userspace driver probe sequence completed.\n");
    ExitCode::SUCCESS
}
