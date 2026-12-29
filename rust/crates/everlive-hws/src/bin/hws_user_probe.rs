// SPDX-License-Identifier: GPL-2.0-only
//! `hws_user_probe` — bring-up and validation tool for the HWS UHD family
//! (ACASIS VS2583 / AVMatrix VC12-4K) under vfio-pci.
//!
//! Faithful port of `tools/openhws-userd/src/hws_user_probe.c`. Opens the
//! card through VFIO, reports identity, link and input, then runs zero-copy
//! video DMA (rotating frame slots) and HDMI audio DMA for a while and
//! reports frame and audio rates, dropped/torn frames and IRQ health.
//! Optionally writes the last captured frame (.yuv and .ppm) and the audio
//! (.wav).
//!
//!   hws_user_probe [BDF] [--seconds N] [--slots N] [--frame PREFIX]
//!                  [--wav FILE] [--no-audio] [--regs] [--wait N]

use std::io::Write;
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering};

use everlive_hws::getopt::{getopt_long, Action, ArgKind, OptSpec};
use everlive_hws::hw::{self, HwsUserDev, HwsUserEvents, HwsUserInput};
use everlive_hws::regs::{
    hws_cap, HWS_AUDIO_CHANNELS, HWS_AUDIO_PACKET_BYTES, HWS_AUDIO_RATE, HWS_MAX_HEIGHT,
    HWS_MAX_WIDTH, HWS_REG_AUDIO_ENABLE, HWS_REG_DEVINFO, HWS_REG_DMA_MAX, HWS_REG_HDCP,
    HWS_REG_INPUT_FPS, HWS_REG_INPUT_SIZE, HWS_REG_INT_STATUS, HWS_REG_PICTURE, HWS_REG_SIGNAL,
    HWS_REG_STATUS, HWS_REG_VIDEO_ENABLE,
};

extern "C" {
    /// C `lrintf` (round to nearest, ties to even) — not exposed by the libc
    /// crate; declared here to match the C probe's clamp8 exactly.
    fn lrintf(x: f32) -> libc::c_long;
}

const AUDIO_STALE_PACKETS: u32 = 2; // old packets the card replays after an enable

static STOP: AtomicBool = AtomicBool::new(false);

extern "C" fn on_signal(_sig: libc::c_int) {
    STOP.store(true, Ordering::SeqCst);
}

fn now_us() -> u64 {
    let mut ts = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: ts is a valid, aligned timespec; CLOCK_MONOTONIC cannot fail
    // with a valid pointer.
    unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut ts) };
    (ts.tv_sec as u64) * 1_000_000 + (ts.tv_nsec as u64) / 1_000
}

/// `strerror(err)` as an owned String.
fn strerror(err: i32) -> String {
    // SAFETY: strerror returns a valid NUL-terminated static string for
    // any errnum (POSIX guarantees non-NULL).
    unsafe {
        let p = libc::strerror(err);
        if p.is_null() {
            return format!("unknown error {err}");
        }
        std::ffi::CStr::from_ptr(p).to_string_lossy().into_owned()
    }
}

/// C `strtoul(optarg, NULL, 0)` (base 0: decimal, 0x hex, 0 octal).
fn c_strtoul0(s: &str) -> u64 {
    let c = std::ffi::CString::new(s).unwrap_or_default();
    // SAFETY: c is a valid NUL-terminated string; NULL endptr is allowed.
    unsafe { libc::strtoul(c.as_ptr(), std::ptr::null_mut(), 0) as u64 }
}

fn usage(argv0: &str) {
    eprintln!(
        "Usage: {} [BDF] [options]\n\
         \x20 --seconds N     capture for N seconds (default 10)\n\
         \x20 --slots N       frame slots in the DMA ring, {}..{} (default 3)\n\
         \x20 --frame PREFIX  write the last good frame to PREFIX.yuv and PREFIX.ppm\n\
         \x20 --wav FILE      write captured HDMI audio to FILE\n\
         \x20 --no-audio      do not enable audio DMA\n\
         \x20 --wait N        wait up to N seconds for a signal (default 10)\n\
         \x20 --regs          print identity, link and input registers, then exit",
        argv0,
        hw::HWS_USER_MIN_SLOTS,
        hw::HWS_USER_MAX_SLOTS
    );
}

fn print_input(input: &HwsUserInput) {
    if !input.present {
        println!("  input       : no signal");
        return;
    }
    println!(
        "  input       : {}x{}{} @ {} fps{}",
        input.width,
        if input.interlaced {
            input.height * 2
        } else {
            input.height
        },
        if input.interlaced { "i" } else { "p" },
        input.fps,
        if input.hdcp {
            "  [HDCP active: card withholds video]"
        } else {
            ""
        }
    );
}

fn dump_regs(dev: &HwsUserDev) {
    println!("  status (r0) : 0x{:08x}", dev.rd(HWS_REG_STATUS));
    println!("  int    (r1) : 0x{:08x}", dev.rd(HWS_REG_INT_STATUS));
    println!("  venable(r2) : 0x{:08x}", dev.rd(HWS_REG_VIDEO_ENABLE));
    println!("  aenable(r3) : 0x{:08x}", dev.rd(HWS_REG_AUDIO_ENABLE));
    println!("  r4          : 0x{:08x}", dev.rd(hws_cap(4)));
    println!("  signal (r5) : 0x{:08x}", dev.rd(HWS_REG_SIGNAL));
    println!("  hdcp   (r8) : 0x{:08x}", dev.rd(HWS_REG_HDCP));
    println!("  dmamax (r9) : 0x{:08x}", dev.rd(HWS_REG_DMA_MAX));
    println!("  devinfo(r88): 0x{:08x}", dev.rd(HWS_REG_DEVINFO));
    println!("  insize (r90): 0x{:08x}", dev.rd(HWS_REG_INPUT_SIZE));
    println!("  picture(r91): 0x{:08x}", dev.rd(HWS_REG_PICTURE));
    println!("  infps (r110): 0x{:08x}", dev.rd(HWS_REG_INPUT_FPS));
}

/// C `clamp8`: plain comparisons (NaN would fall through to lrintf, exactly
/// like C) then `lrintf` rounding.
fn clamp8(v: f32) -> u8 {
    if v < 0.0 {
        0
    } else if v > 255.0 {
        255
    } else {
        // SAFETY: lrintf is a pure libm call on a finite-or-NaN f32.
        unsafe { lrintf(v) as u8 }
    }
}

/// YUYV -> binary PPM, BT.709 full range (the card's default output).
/// Returns Ok(()) or the negative errno C would return.
fn write_ppm(path: &str, yuyv: &[u8], w: u32, h: u32) -> Result<(), i32> {
    let mut f = match std::fs::File::create(path) {
        Ok(f) => f,
        Err(e) => return Err(-(e.raw_os_error().unwrap_or(libc::EIO))),
    };
    let mut row = vec![0u8; w as usize * 3];
    if write!(f, "P6\n{} {}\n255\n", w, h).is_err() {
        return Err(-libc::EIO);
    }
    for y in 0..h as usize {
        let base = y * w as usize * 2;
        let mut x = 0usize;
        while x < w as usize {
            let s = &yuyv[base + x * 2..base + x * 2 + 4];
            let u = s[1] as f32 - 128.0;
            let v = s[3] as f32 - 128.0;
            let y0 = s[0] as f32;
            let y1 = s[2] as f32;
            let dr = 1.5748 * v;
            let dg = -0.1873 * u - 0.4681 * v;
            let db = 1.8556 * u;
            let d = &mut row[x * 3..x * 3 + 6];
            d[0] = clamp8(y0 + dr);
            d[1] = clamp8(y0 + dg);
            d[2] = clamp8(y0 + db);
            d[3] = clamp8(y1 + dr);
            d[4] = clamp8(y1 + dg);
            d[5] = clamp8(y1 + db);
            x += 2;
        }
        if f.write_all(&row).is_err() {
            return Err(-libc::EIO);
        }
    }
    Ok(())
}

fn put_le32(p: &mut [u8], v: u32) {
    p[0] = v as u8;
    p[1] = (v >> 8) as u8;
    p[2] = (v >> 16) as u8;
    p[3] = (v >> 24) as u8;
}

fn put_le16(p: &mut [u8], v: u16) {
    p[0] = v as u8;
    p[1] = (v >> 8) as u8;
}

/// Rewrite the 44-byte WAV header at the start of `f` (C seeks to 0 and
/// rewrites; a failure only warns).
fn write_wav_header(f: &mut std::fs::File, data_bytes: u32) {
    let mut h = [0u8; 44];
    h[0..4].copy_from_slice(b"RIFF");
    put_le32(&mut h[4..8], 36 + data_bytes);
    h[8..16].copy_from_slice(b"WAVEfmt ");
    put_le32(&mut h[16..20], 16);
    put_le16(&mut h[20..22], 1);
    put_le16(&mut h[22..24], HWS_AUDIO_CHANNELS as u16);
    put_le32(&mut h[24..28], HWS_AUDIO_RATE);
    put_le32(&mut h[28..32], HWS_AUDIO_RATE * HWS_AUDIO_CHANNELS * 2);
    put_le16(&mut h[32..34], (HWS_AUDIO_CHANNELS * 2) as u16);
    put_le16(&mut h[34..36], 16);
    h[36..40].copy_from_slice(b"data");
    put_le32(&mut h[40..44], data_bytes);
    use std::io::{Seek, SeekFrom};
    if f.seek(SeekFrom::Start(0)).is_err() || f.write_all(&h).is_err() {
        eprintln!("[HWS] WAV header write failed: {}", strerror(libc::EIO));
    }
}

#[derive(Default)]
struct ProbeStats {
    irqs: u64,
    spurious: u64,
    halves: u64,
    frames: u64,
    dropped_top: u64,
    dropped_bottom: u64,
    torn: u64,
    audio_packets: u64,
    audio_skipped: u64,
    size_changes: u64,
    first_frame_us: u64,
    last_frame_us: u64,
    rate_frames: u64,
    max_service_us: u64,
    unknown_bits: u32,
    audio_peak: i32,
}

/// Parsed command line (C: the getopt_long loop plus the optind BDF).
struct Cli {
    bdf: Option<String>,
    frame_prefix: Option<String>,
    wav_path: Option<String>,
    seconds: u32,
    slots: u32,
    wait_s: u32,
    audio: bool,
    regs_only: bool,
}

/// getopt_long option table, in C declaration order.
const OPTS: &[OptSpec] = &[
    OptSpec {
        long: "seconds",
        short: Some(b's'),
        arg: ArgKind::Required,
    },
    OptSpec {
        long: "slots",
        short: Some(b'n'),
        arg: ArgKind::Required,
    },
    OptSpec {
        long: "frame",
        short: Some(b'f'),
        arg: ArgKind::Required,
    },
    OptSpec {
        long: "wav",
        short: Some(b'w'),
        arg: ArgKind::Required,
    },
    OptSpec {
        long: "no-audio",
        short: Some(b'A'),
        arg: ArgKind::None,
    },
    OptSpec {
        long: "wait",
        short: Some(b'W'),
        arg: ArgKind::Required,
    },
    OptSpec {
        long: "regs",
        short: Some(b'r'),
        arg: ArgKind::None,
    },
    OptSpec {
        long: "help",
        short: Some(b'h'),
        arg: ArgKind::None,
    },
];

/// Parse the command line with the shared getopt_long emulation.
///
/// Returns Err(exit code) when the process must exit: either getopt
/// returned '?' (diagnostic already printed; usage is printed here, the C
/// `default:` case) or an option requested an early exit from inside the
/// loop ('h' prints usage itself, like the C `case 'h'`).
fn parse_cli(args: &[String], argv0: &str) -> Result<Cli, u8> {
    let cli = std::cell::RefCell::new(Cli {
        bdf: None,
        frame_prefix: None,
        wav_path: None,
        seconds: 10,
        slots: 3,
        wait_s: 10,
        audio: true,
        regs_only: false,
    });
    let mut positionals: Vec<String> = Vec::new();
    let res = getopt_long(
        args,
        argv0,
        OPTS,
        &mut |idx, value| {
            let mut c = cli.borrow_mut();
            match OPTS[idx].long {
                "seconds" => c.seconds = c_strtoul0(&value.expect("has_arg")) as u32,
                "slots" => c.slots = c_strtoul0(&value.expect("has_arg")) as u32,
                "frame" => c.frame_prefix = value,
                "wav" => c.wav_path = value,
                "no-audio" => c.audio = false,
                "wait" => c.wait_s = c_strtoul0(&value.expect("has_arg")) as u32,
                "regs" => c.regs_only = true,
                "help" => {
                    usage(argv0);
                    return Action::Exit(0);
                }
                _ => unreachable!("option table"),
            }
            Action::Continue
        },
        &mut |arg| positionals.push(arg.to_string()),
        &mut |_, _| false, // the C probe never peeks after optional args
    );
    match res {
        Err(code) => {
            // C `default:` case: usage + return 2.
            usage(argv0);
            Err(code)
        }
        Ok(Some(code)) => Err(code),
        Ok(None) => {
            let mut c = cli.into_inner();
            // C: `if (optind < argc) bdf = argv[optind];` — first positional
            // wins, the rest are ignored.
            c.bdf = positionals.into_iter().next();
            Ok(c)
        }
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().collect();
    let argv0 = args
        .first()
        .cloned()
        .unwrap_or_else(|| "hws_user_probe".into());

    let cli = match parse_cli(&args, &argv0) {
        Ok(c) => c,
        Err(code) => return ExitCode::from(code),
    };
    let Cli {
        bdf,
        frame_prefix,
        wav_path,
        seconds,
        slots,
        wait_s,
        audio,
        regs_only,
    } = cli;

    // SAFETY: installing plain C signal handlers; on_signal only performs a
    // lock-free atomic store, which is async-signal-safe on this platform.
    unsafe {
        libc::signal(libc::SIGINT, on_signal as *const () as libc::sighandler_t);
        libc::signal(libc::SIGTERM, on_signal as *const () as libc::sighandler_t);
    }

    let mut dev = HwsUserDev::new();
    if let Err(e) = hw::open(&mut dev, bdf.as_deref(), slots) {
        eprintln!("[HWS] open failed: {}", strerror(-e));
        return ExitCode::FAILURE;
    }
    println!(
        "HWS UHD card {} (device 0x{:04x})",
        dev.vfio.pci_addr_str(),
        dev.device_id
    );
    println!(
        "  FPGA        : version {}, sub-version {} (devinfo 0x{:08x})",
        dev.fpga_version, dev.fpga_subversion, dev.devinfo
    );
    println!("  PCIe link   : {}", hw::link_string(&dev));
    println!(
        "  DMA arena   : {} slots x {} KiB + audio, IOVA 0x{:x}",
        dev.nslots,
        dev.slot_stride / 1024,
        hw::HWS_USER_IOVA_BASE
    );
    let mut input = HwsUserInput::default();
    hw::read_input(&dev, &mut input);
    print_input(&input);
    if regs_only {
        dump_regs(&dev);
        hw::close(&mut dev);
        return ExitCode::SUCCESS;
    }

    // Wait for a usable progressive input.
    let t0 = now_us();
    while !STOP.load(Ordering::SeqCst) {
        if hw::read_input(&dev, &mut input) {
            break;
        }
        if now_us() - t0 > wait_s as u64 * 1_000_000 {
            eprint!("[HWS] no usable signal after {} s", wait_s);
            if input.present && input.interlaced {
                eprint!(" (interlaced input is not supported by the probe)");
            }
            eprintln!();
            hw::close(&mut dev);
            return ExitCode::FAILURE;
        }
        // SAFETY: usleep with a valid duration.
        unsafe { libc::usleep(100 * 1000) };
    }
    if STOP.load(Ordering::SeqCst) {
        hw::close(&mut dev);
        return ExitCode::FAILURE;
    }
    print_input(&input);

    let mut snap: Option<Vec<u8>> = None;
    if frame_prefix.is_some() {
        snap = Some(vec![
            0u8;
            HWS_MAX_WIDTH as usize * HWS_MAX_HEIGHT as usize * 2
        ]);
    }
    let mut snap_w: u32 = 0;
    let mut snap_h: u32 = 0;

    let mut wav: Option<std::fs::File> = None;
    let mut wav_bytes: u32 = 0;
    if let (Some(path), true) = (wav_path.as_deref(), audio) {
        match std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(true) // C: fopen(wav_path, "w+b")
            .open(path)
        {
            Ok(mut f) => {
                write_wav_header(&mut f, 0);
                wav = Some(f);
            }
            Err(e) => eprintln!(
                "[HWS] cannot write {}: {}",
                path,
                strerror(e.raw_os_error().unwrap_or(libc::EIO))
            ),
        }
    }

    let ret = match hw::set_geometry(&mut dev, input.width, input.height) {
        Ok(()) => hw::start(&mut dev, audio).err().unwrap_or(0),
        Err(e) => e,
    };
    if ret < 0 {
        eprintln!("[HWS] start failed: {}", strerror(-ret));
        drop(snap);
        drop(wav);
        hw::close(&mut dev);
        return ExitCode::FAILURE;
    }
    println!(
        "Capturing {}x{} for {} s ({} slots, audio {})...",
        dev.width,
        dev.height,
        seconds,
        dev.nslots,
        if audio { "on" } else { "off" }
    );

    let mut st = ProbeStats::default();
    let mut top_pending = false;
    let mut top_slot: i32 = -1;
    let mut audio_skip: u32 = AUDIO_STALE_PACKETS;
    let start = now_us();
    let mut last_poll = start;
    let mut last_frame_seen = start;

    while !STOP.load(Ordering::SeqCst) && now_us() - start < seconds as u64 * 1_000_000 {
        let mut pfd = libc::pollfd {
            fd: dev.vfio.irq_efd,
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: pfd is a valid writable pollfd; timeout 50 ms.
        let pr = unsafe { libc::poll(&mut pfd, 1, 50) };
        if pr < 0 {
            // SAFETY: reads the thread-local errno.
            let errno = unsafe { *libc::__errno_location() };
            if errno != libc::EINTR {
                break;
            }
        }
        if pr > 0 {
            let mut cnt: u64 = 0;
            // SAFETY: cnt is a valid writable 8-byte buffer; irq_efd is a
            // live eventfd while the device is open.
            let n = unsafe {
                libc::read(
                    dev.vfio.irq_efd,
                    &mut cnt as *mut u64 as *mut libc::c_void,
                    8,
                )
            };
            if n == 8 {
                st.irqs += 1;
            }
        }
        let t_irq = now_us();

        // Service on every wake, also on a timeout, in case an MSI went missing.
        let mut ev = HwsUserEvents::default();
        hw::service_irq(&mut dev, &mut ev);
        if ev.gone {
            eprintln!("[HWS] card stopped answering (register 0 all ones)");
            break;
        }
        if ev.spurious && pr > 0 {
            st.spurious += 1;
        }
        st.unknown_bits |= ev.unknown_bits;

        for &half in ev.halves.iter().take(ev.nhalves as usize) {
            st.halves += 1;
            if half == 1 {
                // Top half: quarters 0,1 of their slot are done.
                let s = dev.quarter_slot[0];
                if top_pending {
                    st.dropped_bottom += 1; // previous frame lost its bottom half
                }
                top_pending = true;
                top_slot = if hw::pair_written(&dev, 0, s) {
                    s as i32
                } else {
                    -1
                };
                let nslots = dev.nslots;
                hw::point_pair(&mut dev, 0, (s + 1) % nslots);
            } else {
                // Bottom half: quarters 2,3 done; the frame in that slot is complete.
                let s = dev.quarter_slot[2];
                let ok = hw::pair_written(&dev, 1, s);
                if !top_pending {
                    st.dropped_top += 1;
                } else if top_slot != s as i32 || !ok {
                    st.torn += 1;
                } else {
                    let t = now_us();
                    st.rate_frames += 1;
                    if st.rate_frames == 1 {
                        st.first_frame_us = t;
                    }
                    st.last_frame_us = t;
                    st.frames += 1;
                    last_frame_seen = t;
                    if let Some(snap_buf) = snap.as_mut() {
                        if st.frames % 30 == 1 || snap_w == 0 {
                            // SAFETY: slot s < nslots (programmed by the
                            // card); frame_bytes <= slot_stride; snap_buf is
                            // HWS_MAX_WIDTH*HWS_MAX_HEIGHT*2 >= frame_bytes
                            // for every accepted geometry.
                            unsafe {
                                std::ptr::copy_nonoverlapping(
                                    dev.slot(s),
                                    snap_buf.as_mut_ptr(),
                                    dev.frame_bytes,
                                );
                            }
                            snap_w = dev.width;
                            snap_h = dev.height;
                        }
                    }
                }
                top_pending = false;
                // Follow the top pair into its new slot.
                let q0 = dev.quarter_slot[0];
                hw::point_pair(&mut dev, 1, q0);
            }
        }

        for &audio_idx in ev.audio.iter().take(ev.naudio as usize) {
            // SAFETY: audio_idx is a ring index published by the card's IRQ
            // handler (validated in service_irq); the packet lives in the
            // device's audio ring until the next enable.
            let pk = unsafe { hw::audio_packet(&dev, audio_idx as i32) };
            if audio_skip != 0 {
                audio_skip -= 1;
                st.audio_skipped += 1;
                continue;
            }
            st.audio_packets += 1;
            // SAFETY: pk points at HWS_AUDIO_PACKET_BYTES valid bytes in the
            // audio ring (see audio_packet's contract).
            let samples =
                unsafe { std::slice::from_raw_parts(pk, (HWS_AUDIO_PACKET_BYTES / 2) as usize) };
            for &sample in samples {
                let a = (sample as i32).abs();
                if a > st.audio_peak {
                    st.audio_peak = a;
                }
            }
            if let Some(f) = wav.as_mut() {
                // SAFETY: pk is valid for HWS_AUDIO_PACKET_BYTES (above).
                let bytes = unsafe {
                    std::slice::from_raw_parts(pk as *const u8, HWS_AUDIO_PACKET_BYTES as usize)
                };
                let _ = f.write_all(bytes);
                wav_bytes += HWS_AUDIO_PACKET_BYTES;
            }
        }

        // C calls now_us() twice here; mirror that exactly.
        if now_us() - t_irq > st.max_service_us {
            st.max_service_us = now_us() - t_irq;
        }

        // Every 250 ms: follow input size changes.
        if now_us() - last_poll > 250_000 {
            let mut cur = HwsUserInput::default();
            last_poll = now_us();
            if hw::read_input(&dev, &mut cur)
                && (cur.width != dev.width || cur.height != dev.height)
            {
                println!(
                    "  input changed to {}x{}, restarting video",
                    cur.width, cur.height
                );
                st.size_changes += 1;
                hw::stop(&mut dev);
                if hw::set_geometry(&mut dev, cur.width, cur.height).is_ok() {
                    let _ = hw::start(&mut dev, audio);
                }
                top_pending = false;
                audio_skip = AUDIO_STALE_PACKETS;
                st.rate_frames = 0;
            }
            if now_us() - last_frame_seen > 2_000_000 {
                eprintln!(
                    "  no frame for 2 s (irqs {}, halves {})",
                    st.irqs, st.halves
                );
                last_frame_seen = now_us();
            }
        }
    }

    hw::stop(&mut dev);

    let span = if st.rate_frames > 1 {
        (st.last_frame_us - st.first_frame_us) as f64 / 1e6
    } else {
        0.0
    };
    let fps = if span > 0.0 {
        (st.rate_frames - 1) as f64 / span
    } else {
        0.0
    };
    let secs = (now_us() - start) as f64 / 1e6;

    println!("\nResults over {:.1} s", secs);
    println!(
        "  interrupts  : {} ({} spurious), unknown bits 0x{:x}",
        st.irqs, st.spurious, st.unknown_bits
    );
    println!(
        "  video       : {} frames, {:.2} fps, {} half events",
        st.frames, fps, st.halves
    );
    println!(
        "  lost        : {} no-top, {} no-bottom, {} torn/unwritten",
        st.dropped_top, st.dropped_bottom, st.torn
    );
    println!("  max service : {} us per wake", st.max_service_us);
    if audio {
        println!(
            "  audio       : {} packets ({:.0} Hz effective), peak {}, {} stale skipped",
            st.audio_packets,
            if secs > 0.0 {
                st.audio_packets as f64 * 1024.0 / secs
            } else {
                0.0
            },
            st.audio_peak,
            st.audio_skipped
        );
    }
    if st.size_changes != 0 {
        println!("  size changes: {}", st.size_changes);
    }

    if let (Some(f), Some(path)) = (wav.as_mut(), wav_path.as_deref()) {
        write_wav_header(f, wav_bytes);
        drop(wav);
        println!("  wrote {} ({} bytes of PCM)", path, wav_bytes);
    }
    if let (Some(snap_buf), Some(prefix)) = (snap.as_ref(), frame_prefix.as_deref()) {
        if snap_w != 0 {
            // C: snprintf into char path[1024] (truncating).
            let yuv_path = format!("{}.yuv", prefix);
            let yuv_path = &yuv_path[..yuv_path.len().min(1023)];
            if let Ok(mut f) = std::fs::File::create(yuv_path) {
                let n = snap_w as usize * snap_h as usize * 2;
                let _ = f.write_all(&snap_buf[..n]);
                println!("  wrote {} (YUYV {}x{})", yuv_path, snap_w, snap_h);
            }
            let ppm_path = format!("{}.ppm", prefix);
            let ppm_path = &ppm_path[..ppm_path.len().min(1023)];
            if write_ppm(
                ppm_path,
                &snap_buf[..snap_w as usize * snap_h as usize * 2],
                snap_w,
                snap_h,
            )
            .is_ok()
            {
                println!("  wrote {}", ppm_path);
            }
        }
    }
    hw::close(&mut dev);
    if st.frames != 0 {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}
