// SPDX-License-Identifier: GPL-2.0-only
//! `gc573_user_diag` — Rust port of
//! `tools/opengc573-userd/src/gc573_user_diag.c`: userspace VFIO diagnostic
//! tool for the AVerMedia GC573. Initializes the card exactly like the
//! userspace streamer/daemon, then dumps the IT6805 HDMI receiver state and
//! verifies the EDID RAM contents.
//!
//! Unlike the C original, the EDID compare cannot NULL-deref: the Rust
//! `edid::edid_compare` resolves the active table by value (materialising
//! the unified default on first use), so running the diag before any
//! `edid_select` is safe — the C version's pre-existing `g_active_edid`
//! NULL deref is structurally impossible here.

use everlive_core::Bar0;
use everlive_gc573::edid::{edid_compare, GC573_EDID_SIZE};
use everlive_gc573::hw::{hw_init, set_led_rgb};
use everlive_gc573::i2c::{i2c_read, GC573_I2C_BUS_PRIMARY};
use everlive_gc573::it6664::{self, It6664Status};
use everlive_gc573::it6805::{self, VideoSignal};
use everlive_gc573::vfio::{
    gc573_vfio_cleanup, gc573_vfio_ctx_init, gc573_vfio_init, Gc573VfioCtx,
};

const IT6805_I2C_ADDR: u16 = 0x48;
const IT6805_EDID_I2C_ADDR: u16 = 0x54;

const IT6664_SWITCH_ADDR: u16 = 0x2c;
const IT6664_RX_ADDR: u16 = 0x38;
const IT6664_EDID_ADDR: u16 = 0x6c;
const IT6664_TX_COMMON_ADDR: u16 = 0x4b;
const IT6664_TX0_ADDR: u16 = 0x34;
const IT6664_TX1_ADDR: u16 = 0x35;
const IT6664_TX2_ADDR: u16 = 0x36;

/// `ctx.bar0` as a validated [`Bar0`] (see `streamer::run::ctx_bar0`).
fn ctx_bar0(ctx: &Gc573VfioCtx) -> Option<Bar0> {
    // SAFETY: mirrors C's `ctx->bar0` dereferences, which all follow a
    // successful VFIO init; from_raw re-validates pointer and size.
    unsafe { Bar0::from_raw(ctx.bar0, ctx.bar0_size) }
}

/// C `it6805_read`: select the register bank, then read one register.
fn it6805_read(bar0: Bar0, bank: u8, reg: u8, val: &mut u8) -> i32 {
    if it6805::set_bank(bar0, bank).is_err() {
        return -1;
    }
    match i2c_read(
        bar0,
        GC573_I2C_BUS_PRIMARY,
        IT6805_I2C_ADDR,
        reg as u32,
        1,
        std::slice::from_mut(val),
    ) {
        Ok(()) => 0,
        Err(_) => -1,
    }
}

/// C `it6664_read`: read one register from an IT6664 I2C slave.
fn it6664_read(bar0: Bar0, addr: u16, reg: u8, val: &mut u8) -> i32 {
    match i2c_read(
        bar0,
        GC573_I2C_BUS_PRIMARY,
        addr,
        reg as u32,
        1,
        std::slice::from_mut(val),
    ) {
        Ok(()) => 0,
        Err(_) => -1,
    }
}

fn dump_it6664(bar0: Bar0) {
    const REGS: &[(u16, u8, &str)] = &[
        (IT6664_SWITCH_ADDR, 0x00, "SW ID0"),
        (IT6664_SWITCH_ADDR, 0x01, "SW ID1"),
        (IT6664_SWITCH_ADDR, 0x02, "SW ID2"),
        (IT6664_SWITCH_ADDR, 0x03, "SW ID3"),
        (IT6664_RX_ADDR, 0x00, "RX ID0"),
        (IT6664_RX_ADDR, 0x01, "RX ID1"),
        (IT6664_RX_ADDR, 0x02, "RX ID2"),
        (IT6664_RX_ADDR, 0x03, "RX ID3"),
        (IT6664_RX_ADDR, 0x08, "RX CAOF"),
        (IT6664_RX_ADDR, 0x13, "RX SYS13"),
        (IT6664_RX_ADDR, 0x14, "RX SYS14"),
        (IT6664_RX_ADDR, 0x19, "RX SCDT"),
        (IT6664_RX_ADDR, 0x26, "RX HPD"),
        (IT6664_EDID_ADDR, 0x00, "EDID[0]"),
        (IT6664_EDID_ADDR, 0x7f, "EDID[127]"),
        (IT6664_EDID_ADDR, 0x80, "EDID[128]"),
        (IT6664_EDID_ADDR, 0xff, "EDID[255]"),
        (IT6664_TX_COMMON_ADDR, 0x50, "TXCOM50"),
        (IT6664_TX0_ADDR, 0x03, "TX0 STS"),
        (IT6664_TX1_ADDR, 0x03, "TX1 STS"),
        (IT6664_TX2_ADDR, 0x03, "TX2 STS"),
        (IT6664_TX1_ADDR, 0xc0, "TX1 MODE"),
    ];

    println!("\n--- IT6664 register dump ---");
    for &(addr, reg, name) in REGS {
        let mut val: u8 = 0;
        let ret = it6664_read(bar0, addr, reg, &mut val);
        if ret < 0 {
            println!("  0x{:02x} 0x{:02x} {:<8} : <I2C error>", addr, reg, name);
        } else {
            println!(
                "  0x{:02x} 0x{:02x} {:<8} : 0x{:02x} ({})",
                addr, reg, name, val, val
            );
        }
    }
}

fn dump_it6805(bar0: Bar0) {
    const REGS: &[(u8, u8, &str)] = &[
        (0, 0x00, "ID0"),
        (0, 0x01, "ID1"),
        (0, 0x02, "ID2"),
        (0, 0x03, "ID3"),
        (0, 0x04, "REV"),
        (0, 0x13, "SYS13"),
        (0, 0x14, "SYS14"),
        (0, 0x15, "SYS15"),
        (0, 0x19, "SCDT"),
        (0, 0x1a, "IRQ1A"),
        (0, 0x1b, "IRQ1B"),
        (0, 0x40, "MUTE"),
        (0, 0x4b, "EDIDCTL"),
        (0, 0x98, "DEPTH"),
        (0, 0xaa, "AVMUTE"),
        (3, 0x3a, "PHY3"),
        (7, 0x3a, "PHY7"),
        (3, 0x5a, "CAOF3H"),
        (3, 0x59, "CAOF3L"),
        (7, 0x5a, "CAOF7H"),
        (7, 0x59, "CAOF7L"),
    ];

    println!("\n--- IT6805 register dump ---");
    for &(bank, reg, name) in REGS {
        let mut val: u8 = 0;
        let ret = it6805_read(bar0, bank, reg, &mut val);
        if ret < 0 {
            println!("  bank{} 0x{:02x} {:<8} : <I2C error>", bank, reg, name);
        } else {
            println!(
                "  bank{} 0x{:02x} {:<8} : 0x{:02x} ({})",
                bank, reg, name, val, val
            );
        }
    }
}

/// C `verify_edid`: read the whole EDID RAM back over I2C and compare it
/// against the table known to `program_edid`. Returns the compare result.
fn verify_edid(bar0: Bar0) -> i32 {
    let mut data = [0u8; GC573_EDID_SIZE];
    let mut errors = 0;

    for (i, byte) in data.iter_mut().enumerate() {
        if i2c_read(
            bar0,
            GC573_I2C_BUS_PRIMARY,
            IT6805_EDID_I2C_ADDR,
            i as u32,
            1,
            std::slice::from_mut(byte),
        )
        .is_err()
        {
            errors += 1;
            *byte = 0xff;
        }
    }

    println!(
        "\n--- EDID RAM readback (0x{:02x}) ---",
        IT6805_EDID_I2C_ADDR
    );
    println!(
        "  Header: {:02x} {:02x} {:02x} {:02x} {:02x} {:02x} {:02x} {:02x}",
        data[0], data[1], data[2], data[3], data[4], data[5], data[6], data[7]
    );
    println!(
        "  Bytes 126..129: {:02x} {:02x} {:02x} {:02x}",
        data[126], data[127], data[128], data[129]
    );
    println!(
        "  Bytes 252..255: {:02x} {:02x} {:02x} {:02x}",
        data[252], data[253], data[254], data[255]
    );
    println!("  I2C read errors: {}", errors);

    // Compare against the EDID table known to gc573_user_program_edid().
    // The Rust edid_compare resolves the active table by value, so the
    // C version's g_active_edid NULL deref cannot happen here.
    let mut mismatches: u32 = 0;
    let mut first: u32 = 0;
    let ret = edid_compare(&data, Some(&mut mismatches), Some(&mut first));

    println!(
        "  Compare result: {} (mismatches {}, first offset {})",
        ret, mismatches, first
    );
    ret
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let pci_addr: Option<&str> = if args.len() > 1 {
        Some(args[1].as_str())
    } else {
        None
    };

    println!("==================================================================");
    println!("  OpenGC573 Userspace VFIO Diagnostic (IT6805 / EDID / HPD)       ");
    println!("==================================================================\n");

    let mut ctx = gc573_vfio_ctx_init();
    if let Err(e) = gc573_vfio_init(&mut ctx, pci_addr) {
        eprintln!("[ERROR] VFIO init failed: {}", e);
        std::process::exit(1);
    }

    let Some(bar0) = ctx_bar0(&ctx) else {
        eprintln!("[ERROR] VFIO init succeeded but BAR0 is unmapped");
        gc573_vfio_cleanup(&mut ctx);
        std::process::exit(1);
    };

    println!("\n--- FPGA registers before init ---");
    println!("  Version       : 0x{:08x}", bar0.readl(0x00000));
    println!("  GPIO          : 0x{:08x}", bar0.readl(0x00040));
    println!("  Video status  : 0x{:08x}", bar0.readl(0x01004));
    println!(
        "  Resolution    : {} x {}",
        bar0.readl(0x01008) & 0xffff,
        bar0.readl(0x0100c) & 0xffff
    );
    println!("  DDR status    : 0x{:08x}", bar0.readl(0x0107c));

    // C ignores the hw_init return value here.
    let _ = hw_init(bar0);
    // C: printf("\n--- IT6664 state before init ---") — no trailing
    // newline; the following dump's leading \n separates the headers.
    print!("\n--- IT6664 state before init ---");
    dump_it6664(bar0);
    let ret = match it6664::init(bar0) {
        Ok(()) => 0,
        Err(e) => e,
    };
    println!("\n[diag] gc573_user_it6664_init() = {}", ret);
    let ret = match it6805::init(bar0) {
        Ok(()) => 0,
        Err(e) => e,
    };
    println!("\n[diag] gc573_user_it6805_init() = {}", ret);
    let ret = match it6664::enable_source(bar0) {
        Ok(()) => 0,
        Err(e) => e,
    };
    println!("\n[diag] gc573_user_it6664_enable_source() = {}", ret);
    verify_edid(bar0);

    println!("\n--- FPGA registers after init ---");
    let gpio = bar0.readl(0x00040);
    println!(
        "  GPIO          : 0x{:08x} (HPD bit2={})",
        gpio,
        u32::from((gpio & (1 << 2)) != 0)
    );
    println!("  Video status  : 0x{:08x}", bar0.readl(0x01004));
    println!(
        "  Resolution    : {} x {}",
        bar0.readl(0x01008) & 0xffff,
        bar0.readl(0x0100c) & 0xffff
    );

    dump_it6805(bar0);
    dump_it6664(bar0);

    for i in 0..10 {
        let mut sig = VideoSignal::default();
        let mut it6664_status = It6664Status::default();

        // SAFETY: plain sleep(3), no pointers involved.
        unsafe { libc::sleep(1) };
        let _ = it6664::poll(bar0, Some(&mut it6664_status));
        let _ = it6805::poll_signal(bar0, &mut sig);
        println!(
            "[poll {}] 5V={} SCDT={} {}x{}@{} ({} kHz) | IT6664 5V={} RXSCDT={} TX1={:02x}/{} TX2={:02x}/{} | GPIO=0x{:08x}",
            i + 1,
            u32::from(sig.five_volt_present),
            u32::from(sig.scdt_locked),
            sig.width,
            sig.height,
            sig.frame_rate_hz,
            sig.pixel_clock_khz,
            u32::from(it6664_status.five_volt_present),
            u32::from(it6664_status.scdt_locked),
            it6664_status.tx1_status,
            u32::from(it6664_status.tx1_hpd),
            it6664_status.tx2_status,
            u32::from(it6664_status.tx2_hpd),
            bar0.readl(0x00040)
        );
    }

    // C ignores the return value.
    let _ = set_led_rgb(bar0, 0x00, 0xcc, 0xff);
    gc573_vfio_cleanup(&mut ctx);
    println!("\n[diag] done.");
}
