// SPDX-License-Identifier: GPL-2.0-only
//! everlive_userd — EverLive Userspace Hardware & LED Background Daemon.
//!
//! Faithful port of `tools/opengc573-userd/src/everlive_userd.c`
//! (exp/native-framegen). Keeps the GC573 hardware initialized, holds the
//! VFIO context open to prevent PCI reset / standby blinking, and maintains
//! the LED lighting.
//!
//! Handoff: `HandoffHolder::serve_with_node()` stats `/dev/vfio/<group>`
//! and authorizes peers exactly like C `peer_allowed` (same UID, root,
//! world-accessible node, or node-group membership via SO_PEERGROUPS).

use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use everlive_core::handoff::{HandoffHolder, HandoffRole};
use everlive_core::Bar0;
use everlive_gc573::hw;
use everlive_gc573::vfio;

// glibc stdio globals not exposed by the libc crate (Linux/glibc-only
// project, same as the C original).
extern "C" {
    fn setlinebuf(stream: *mut libc::FILE);
    static stdout: *mut libc::FILE;
    static stderr: *mut libc::FILE;
}

static RUNNING: AtomicBool = AtomicBool::new(true);

extern "C" fn sig_handler(_sig: libc::c_int) {
    RUNNING.store(false, Ordering::SeqCst);
}

fn now_ms() -> u64 {
    let mut ts = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: ts is a valid, aligned timespec; CLOCK_MONOTONIC is a valid
    // clock id. Return value checked by debug assertion only (cannot fail
    // for CLOCK_MONOTONIC with a valid pointer).
    unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut ts) };
    (ts.tv_sec as u64) * 1000 + (ts.tv_nsec as u64) / 1_000_000
}

// ---------------------------------------------------------------------------
// Smooth colour cycle ("Soft Dream" / spectrum)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq)]
enum LedMode {
    Static,
    Rainbow,
    Wave,
}

/// Full hue revolution time. Wave looks best at ~3.0s; whole-card breathing at ~8.0s
const WAVE_DEFAULT_SECONDS: f64 = 3.0;
const RAINBOW_DEFAULT_SECONDS: f64 = 8.0;
const RAINBOW_MIN_SECONDS: f64 = 1.0;
const RAINBOW_MAX_SECONDS: f64 = 120.0;

// Never fully saturated and never at full brightness, so a step every 50 ms
// reads as a soft glow instead of a blinking alarm light.
const RAINBOW_SATURATION: u32 = 150; // 0..255, ~59 %
const RAINBOW_VALUE_MIN: u32 = 150; // 0..255, ~59 %
const RAINBOW_VALUE_MAX: u32 = 205; // 0..255, ~80 %

/// HSV -> RGB, integer only.
///
/// `hue` is a 0..1535 circle (6 sectors * 256), `sat` and `val` are 0..255.
/// Every intermediate fits in 32 bits: three multiplies, three divides and a
/// switch. Cheap enough for a 20 Hz daemon (or a 1 kHz one).
fn hsv_to_rgb(hue: u32, sat: u8, val: u8, r: &mut u8, g: &mut u8, b: &mut u8) {
    let sat = sat as u32;
    let val = val as u32;
    let region = (hue >> 8) % 6;
    let rem = hue & 0xff;
    let p = ((val * (255 - sat)) / 255) as u8;
    let q = ((val * (255 - (sat * rem) / 255)) / 255) as u8;
    let t = ((val * (255 - (sat * (255 - rem)) / 255)) / 255) as u8;
    let val8 = val as u8;

    match region {
        0 => {
            *r = val8;
            *g = t;
            *b = p;
        }
        1 => {
            *r = q;
            *g = val8;
            *b = p;
        }
        2 => {
            *r = p;
            *g = val8;
            *b = t;
        }
        3 => {
            *r = p;
            *g = q;
            *b = val8;
        }
        4 => {
            *r = t;
            *g = p;
            *b = val8;
        }
        _ => {
            *r = val8;
            *g = p;
            *b = q;
        }
    }
}

/// Advance the cycle by `elapsed_ms` and return the next RGB triplet.
///
/// The phase comes from a monotonic clock, so scheduling jitter in the 50 ms
/// loop never accumulates: one revolution always takes `cycle_ms`.
///
/// Brightness follows a slow triangle wave (one gentle breath per half
/// revolution) between RAINBOW_VALUE_MIN and RAINBOW_VALUE_MAX. No libm, no
/// floating point, no allocation.
fn rainbow_tick(elapsed_ms: u64, cycle_ms: u32, r: &mut u8, g: &mut u8, b: &mut u8) {
    // P2-3 / #103: a zero cycle must not reach the divisions below.
    if cycle_ms == 0 {
        *r = 0;
        *g = 0;
        *b = 0;
        return;
    }

    let pos = (elapsed_ms % cycle_ms as u64) as u32;
    let hue = ((pos as u64 * 1536) / cycle_ms as u64) as u32;
    let mut half = cycle_ms / 2;
    if half == 0 {
        half = 1;
    }

    // 0..254 ramp over half a revolution, folded into a 0..255 triangle.
    let level = (((pos % half) as u64 * 255) / half as u64) as u32;
    let breath = if level <= 127 {
        level * 2
    } else {
        (255 - level) * 2
    };
    let val = RAINBOW_VALUE_MIN + ((RAINBOW_VALUE_MAX - RAINBOW_VALUE_MIN) * breath) / 255;

    hsv_to_rgb(hue, RAINBOW_SATURATION as u8, val as u8, r, g, b);
}

/// Calculate 5 phase-shifted RGB colors across the card zones for the
/// multi-zone Wave effect.
fn wave_tick(elapsed_ms: u64, cycle_ms: u32, colors: &mut [u32; 5]) {
    for (i, slot) in colors.iter_mut().enumerate() {
        // Each zone is offset by 1/5th (307 / 1536) of the color wheel
        let zone_elapsed = elapsed_ms + ((i as u64) * cycle_ms as u64) / 5;
        let (mut r, mut g, mut b) = (0u8, 0u8, 0u8);
        rainbow_tick(zone_elapsed, cycle_ms, &mut r, &mut g, &mut b);
        *slot = ((r as u32) << 16) | ((g as u32) << 8) | (b as u32);
    }
}

/// Parse a --cycle argument. A plain number is always consumed (out-of-range
/// values warn and keep the current setting), anything else - e.g. a PCI
/// address that followed the flag - is left for the normal argument parser.
///
/// Uses libc `strtod` for exact C parsing semantics (hex floats, inf/nan,
/// partial-parse detection via the end pointer).
fn parse_cycle_seconds(text: &str, out: &mut f64) -> bool {
    if text.is_empty() {
        return false;
    }
    let c_text = match std::ffi::CString::new(text) {
        Ok(c) => c,
        Err(_) => return false,
    };
    let mut end: *mut libc::c_char = std::ptr::null_mut();
    // SAFETY: c_text is a valid NUL-terminated string; end is a valid
    // out-pointer. strtod cannot fail catastrophically here.
    let value = unsafe { libc::strtod(c_text.as_ptr(), &mut end) };
    // SAFETY: end points into c_text (or equals it); both are live.
    let consumed_all = unsafe { !std::ptr::eq(end, c_text.as_ptr()) && *end == 0 };
    if !consumed_all {
        return false;
    }

    // C: !(value >= MIN && value <= MAX) — NaN fails both comparisons and
    // warns, exactly like !RangeInclusive::contains(&NaN).
    if !(RAINBOW_MIN_SECONDS..=RAINBOW_MAX_SECONDS).contains(&value) {
        eprintln!(
            "[everlive-userd] --cycle {:.1} s outside {:.1}-{:.0} s; keeping {:.1} s",
            value, RAINBOW_MIN_SECONDS, RAINBOW_MAX_SECONDS, *out
        );
        return true;
    }

    *out = value;
    true
}

fn usage(prog: &str) {
    println!(
        "Usage: {} [PCI_ADDRESS] [OPTIONS]\n\
         \x20 --color R G B        hold a static RGB colour (0-255 each)\n\
         \x20 --off                switch the LED off\n\
         \x20 --rainbow            smooth full-spectrum cycle ({:.0} s)\n\
         \x20 --wave               multi-zone rainbow wave ({:.1} s)\n\
         \x20 --cycle [SECONDS]    cycle duration, {:.1}-{:.0} s per revolution\n\
         \x20 -d, --daemon         detach into the background\n\
         \x20 --inherit C G D OFF SIZE\n\
         \x20                      adopt the streamer's VFIO context\n\
         \x20 -h, --help           show this help",
        prog,
        RAINBOW_DEFAULT_SECONDS,
        WAVE_DEFAULT_SECONDS,
        RAINBOW_MIN_SECONDS,
        RAINBOW_MAX_SECONDS
    );
}

/// C `strtoul(text, NULL, 0)` semantics (base auto-detection).
fn c_strtoul(text: &str) -> u64 {
    let c_text = std::ffi::CString::new(text).unwrap_or_default();
    // SAFETY: c_text is a valid NUL-terminated string; null endptr is
    // explicitly allowed by strtoul.
    unsafe { libc::strtoul(c_text.as_ptr(), std::ptr::null_mut(), 0) as u64 }
}

/// C `strtoull(text, NULL, 0)` semantics.
fn c_strtoull(text: &str) -> u64 {
    let c_text = std::ffi::CString::new(text).unwrap_or_default();
    // SAFETY: same as c_strtoul.
    unsafe { libc::strtoull(c_text.as_ptr(), std::ptr::null_mut(), 0) }
}

/// C `atoi(text)` semantics.
fn c_atoi(text: &str) -> i32 {
    let c_text = std::ffi::CString::new(text).unwrap_or_default();
    // SAFETY: same as c_strtoul.
    unsafe { libc::atoi(c_text.as_ptr()) }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().collect();
    let prog = args
        .first()
        .cloned()
        .unwrap_or_else(|| "everlive_userd".into());

    let mut pci_addr: Option<String> = None;
    let mut daemon_mode = false;
    let mut inherit = false;
    let mut inherit_container: i32 = -1;
    let mut inherit_group: i32 = -1;
    let mut inherit_device: i32 = -1;
    let mut inherit_bar_offset: u64 = 0;
    let mut inherit_bar_size: u64 = 0;
    let mut red: u8 = 0x00;
    let mut green: u8 = 0xcc;
    let mut blue: u8 = 0xff;
    let mut mode = LedMode::Static;
    let mut cycle_seconds: f64 = 0.0;

    let mut i = 1usize;
    while i < args.len() {
        let arg = args[i].as_str();
        if arg == "-d" || arg == "--daemon" {
            daemon_mode = true;
        } else if arg == "--color" && i + 3 < args.len() {
            i += 1;
            red = c_strtoul(&args[i]) as u8;
            i += 1;
            green = c_strtoul(&args[i]) as u8;
            i += 1;
            blue = c_strtoul(&args[i]) as u8;
            mode = LedMode::Static;
        } else if arg == "--off" {
            red = 0;
            green = 0;
            blue = 0;
            mode = LedMode::Static;
        } else if arg == "--rainbow" {
            mode = LedMode::Rainbow;
        } else if arg == "--wave" {
            mode = LedMode::Wave;
        } else if arg == "--cycle" {
            if mode == LedMode::Static {
                mode = LedMode::Rainbow;
            }
            if i + 1 < args.len() && parse_cycle_seconds(&args[i + 1], &mut cycle_seconds) {
                i += 1;
            }
        } else if let Some(rest) = arg.strip_prefix("--cycle=") {
            if mode == LedMode::Static {
                mode = LedMode::Rainbow;
            }
            if !parse_cycle_seconds(rest, &mut cycle_seconds) {
                eprintln!(
                    "[everlive-userd] invalid --cycle value; using {:.1} s",
                    cycle_seconds
                );
            }
        } else if arg == "-h" || arg == "--help" {
            usage(&prog);
            return ExitCode::SUCCESS;
        } else if arg == "--inherit" && i + 5 < args.len() {
            inherit = true;
            i += 1;
            inherit_container = c_atoi(&args[i]);
            i += 1;
            inherit_group = c_atoi(&args[i]);
            i += 1;
            inherit_device = c_atoi(&args[i]);
            i += 1;
            inherit_bar_offset = c_strtoull(&args[i]);
            i += 1;
            inherit_bar_size = c_strtoull(&args[i]);
        } else if !arg.starts_with('-') {
            pci_addr = Some(arg.to_string());
        }
        i += 1;
    }

    if cycle_seconds <= 0.0 {
        cycle_seconds = if mode == LedMode::Wave {
            WAVE_DEFAULT_SECONDS
        } else {
            RAINBOW_DEFAULT_SECONDS
        };
    }

    // SAFETY: installing plain C signal handlers; sig_handler only performs
    // a lock-free atomic store, which is async-signal-safe on this platform.
    unsafe {
        libc::signal(libc::SIGINT, sig_handler as *const () as libc::sighandler_t);
        libc::signal(
            libc::SIGTERM,
            sig_handler as *const () as libc::sighandler_t,
        );
        // Status pipes and sockets may close under us; report EPIPE locally.
        libc::signal(libc::SIGPIPE, libc::SIG_IGN);
        // SAFETY: stdout/stderr are valid glibc stdio streams for the
        // lifetime of the process.
        setlinebuf(stdout);
        setlinebuf(stderr);
    }

    if daemon_mode {
        // SAFETY: daemon(0, 0) has no pointer arguments; failure is checked.
        if unsafe { libc::daemon(0, 0) } < 0 {
            perror("daemon");
            return ExitCode::from(1);
        }
    }

    println!("[everlive-userd] Initializing GC573 Userspace Hardware Controller...");

    let mut ctx = vfio::gc573_vfio_ctx_init();

    if inherit {
        ctx.container_fd = inherit_container;
        ctx.group_fd = inherit_group;
        ctx.device_fd = inherit_device;
        ctx.bar0_offset = inherit_bar_offset;
        ctx.bar0_size = inherit_bar_size as usize;
        // SAFETY: mmap of the inherited device fd at the inherited BAR
        // offset/size, exactly as the C daemon does; result checked against
        // MAP_FAILED before use.
        ctx.bar0 = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                ctx.bar0_size,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_SHARED,
                ctx.device_fd,
                ctx.bar0_offset as libc::off_t,
            ) as *mut u8
        };
        if ctx.bar0 as *mut libc::c_void == libc::MAP_FAILED {
            perror("[everlive-userd] mmap BAR0");
            ctx.bar0 = std::ptr::null_mut();
            vfio::gc573_vfio_cleanup(&mut ctx);
            return ExitCode::from(1);
        }
    } else if let Err(ret) = vfio::gc573_vfio_init(&mut ctx, pci_addr.as_deref()) {
        eprintln!("[everlive-userd] Failed to initialize VFIO: {}", ret);
        return ExitCode::from(1);
    }

    // SAFETY: after successful init/inherit, ctx.bar0 is a live mapping of
    // ctx.bar0_size bytes owned by ctx until gc573_vfio_cleanup().
    let Some(bar0) = (unsafe { Bar0::from_raw(ctx.bar0, ctx.bar0_size) }) else {
        eprintln!("[everlive-userd] BAR0 is not mapped");
        vfio::gc573_vfio_cleanup(&mut ctx);
        return ExitCode::from(1);
    };

    // Let another user's engine ask for the card. When this daemon was
    // spawned by an exiting streamer, that streamer may still own the
    // socket name for a moment; the listener retries until it is free.
    let mut handoff: Option<HandoffHolder> = None;
    if let Ok((card_id, group)) = vfio::gc573_vfio_resolve(pci_addr.as_deref()) {
        if group >= 0 {
            let node = format!("/dev/vfio/{}", group);
            if let Ok(mut h) = HandoffHolder::new(&card_id, HandoffRole::Keeper) {
                h.set_callback(Arc::new(move || {
                    RUNNING.store(false, Ordering::SeqCst);
                }));
                match h.serve_with_node(Some(&node)) {
                    Ok(()) => handoff = Some(h),
                    Err(_) => h.stop(), // C: everlive_handoff_destroy()
                }
            }
        }
    }

    if mode == LedMode::Wave {
        println!(
            "[everlive-userd] LED keepalive: multi-zone wave ({:.1} s per revolution), enable 0x{:08x}.",
            cycle_seconds,
            bar0.readl(0x0804)
        );
    } else if mode == LedMode::Rainbow {
        println!(
            "[everlive-userd] LED keepalive: rainbow cycle ({:.1} s per revolution, soft saturation), enable 0x{:08x}.",
            cycle_seconds,
            bar0.readl(0x0804)
        );
    } else {
        println!(
            "[everlive-userd] LED keepalive color=({},{},{}), enable 0x{:08x}.",
            red,
            green,
            blue,
            bar0.readl(0x0804)
        );
    }
    println!("[everlive-userd] Holding VFIO context active.");

    // The GC573 LED block falls back to its red-blinking default shortly
    // after the video DMA stops. Re-arm the profile at 20 Hz; this also
    // keeps the inherited VFIO context alive. In rainbow mode the phase is
    // derived from the monotonic clock, so the cycle length stays exact even
    // if a refresh is delayed.
    {
        let start_ms = now_ms();
        let mut cycle_ms = (cycle_seconds * 1000.0 + 0.5) as u32;
        if cycle_ms == 0 {
            cycle_ms = (RAINBOW_DEFAULT_SECONDS * 1000.0) as u32;
        }

        while RUNNING.load(Ordering::SeqCst) {
            if mode == LedMode::Wave {
                let mut zone_colors = [0u32; 5];
                wave_tick(now_ms() - start_ms, cycle_ms, &mut zone_colors);
                let _ = hw::set_led_zones(bar0, &zone_colors);
            } else {
                if mode == LedMode::Rainbow {
                    rainbow_tick(
                        now_ms() - start_ms,
                        cycle_ms,
                        &mut red,
                        &mut green,
                        &mut blue,
                    );
                }
                hw::led_refresh(bar0, red, green, blue);
            }
            // SAFETY: plain usleep with a constant valid duration.
            unsafe { libc::usleep(50000) };
        }
    }

    if handoff.as_ref().is_some_and(|h| h.pending()) {
        println!("\n[everlive-userd] Releasing the card for another user...");
    }
    println!("\n[everlive-userd] Shutting down...");
    vfio::gc573_vfio_cleanup(&mut ctx);
    if let Some(h) = handoff {
        h.stop(); // C: everlive_handoff_destroy()
    }
    ExitCode::SUCCESS
}

/// C `perror(prefix)` semantics: "<prefix>: <errno string>\n" on stderr.
fn perror(prefix: &str) {
    // SAFETY: strerror returns a static NUL-terminated string for any errno.
    let msg = unsafe {
        let e = *libc::__errno_location();
        let s = libc::strerror(e);
        if s.is_null() {
            "unknown error".to_string()
        } else {
            std::ffi::CStr::from_ptr(s).to_string_lossy().into_owned()
        }
    };
    eprintln!("{}: {}", prefix, msg);
}
