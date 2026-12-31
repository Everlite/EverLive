// SPDX-License-Identifier: GPL-2.0-only
//! Userspace daemon runtime, CLI parsing, VFIO/handoff probe, SHM
//! framestore publication, V4L2 loopback output, and hardware watchdog.
//!
//! Port of `tools/opengc570d-userd/src/gc570d-userspace.c` and the
//! probe/init/teardown lifecycle of `gc570d-main.c`.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use everlive_core::audio_tap::AUDIO_TAP_DEFAULT;
use everlive_core::card::card_shm_name;
use everlive_core::framegen::{
    clamp_multiplier, parse_spec, FgConfig, EVERLIVE_FG_30_TO_60, EVERLIVE_FG_60_TO_120,
    EVERLIVE_FG_OFF,
};
use everlive_core::framestore::{FrameStore, FrameStoreConfig};
use everlive_core::handoff::{
    handoff_connect, handoff_request, HandoffHolder, HandoffRole, HANDOFF_GONE, HANDOFF_RELEASED,
};
use everlive_core::ipc::ipc_resolve_card_socket_path;
use everlive_core::v4l2::v4l2out::V4l2Out;
use everlive_core::vfio::{
    resolve as vfio_resolve, VfioContext, VfioLogLevel, VfioOps, VFIO_F_NO_BUS_MASTER,
    VFIO_F_PREFER_TYPE1V2,
};
use everlive_core::{Bar0, EVERLIVE_VERSION_STRING};

use crate::config::{cfg, load_config};
use crate::dev::{
    dev_err, dev_info, dev_warn, free_irq, log_msg, pci_alloc_irq_vectors, pci_free_irq_vectors,
    request_irq, BufferBacking, Gc570dBuffer, Gc570dDev, PciDev, GC570D_HOTPLUG_PRESERVE,
    GC570D_HOTPLUG_RENEGOTIATE, IORESOURCE_MEM,
};
use crate::mmio::Bar0Mmio;
use crate::regs::{
    GC570D_DMA_FRAME_SIZE, GC570D_EXPECTED_BAR_SIZE, GC570D_HEIGHT, GC570D_REG_DMA_START,
    GC570D_REG_IRQ_CONTROL, GC570D_REG_IRQ_MASK, GC570D_REG_IRQ_MODE, GC570D_REG_IRQ_STATUS,
    GC570D_RST_RECEIVER_A, GC570D_RST_RECEIVER_B, GC570D_WIDTH,
};
use crate::runtime::{ktime_get_ns, msleep, Kthread, NSEC_PER_MSEC, NSEC_PER_SEC};

const USER_VIDEO_BUFFERS: usize = 4;

/* ------------------------------------------------------------------ */
/* CLI options and parser                                              */
/* ------------------------------------------------------------------ */

/// Parsed CLI options for `opengc570d-userd` (mirroring
/// `struct gc570d_everlive_options` + main() flags in `gc570d-userspace.c`).
#[derive(Clone, Debug)]
pub struct Gc570dOptions {
    pub requested_bdf: Option<String>,
    pub copy_edid: bool,
    pub no_auto_hdmi1: bool,
    pub edid_policy: u8,
    pub headless: bool,
    pub studio: bool,
    pub parent_winid: Option<u64>,
    pub fullscreen: bool,
    pub vsync: bool,
    pub port: u8,
    pub pip: bool,
    pub osd: bool,
    pub osd_pos: String,
    pub aspect: String,
    pub scale: String,
    pub volume_pct: i32,
    pub title: String,
    pub v4l2: [Option<String>; 2],
    pub ipc_socket: Option<String>,
    pub ipc_disabled: bool,
    pub shm_name: Option<String>,
    pub audio_tap: Option<String>,
    pub audio_tap_use_default: bool,
    pub fg: FgConfig,
    pub fg_dedup: bool,
    pub led: Option<String>,
    pub edid: Option<String>,
}

impl Default for Gc570dOptions {
    fn default() -> Self {
        Gc570dOptions {
            requested_bdf: None,
            copy_edid: false,
            no_auto_hdmi1: false,
            edid_policy: GC570D_HOTPLUG_PRESERVE,
            headless: false,
            studio: false,
            parent_winid: None,
            fullscreen: false,
            vsync: false,
            port: 0,
            pip: false,
            osd: true,
            osd_pos: "top".to_string(),
            aspect: "auto".to_string(),
            scale: "fit".to_string(),
            volume_pct: 100,
            title: "EverLive DUO".to_string(),
            v4l2: [None, None],
            ipc_socket: None,
            ipc_disabled: false,
            shm_name: None,
            audio_tap: None,
            audio_tap_use_default: false,
            fg: FgConfig::default(),
            fg_dedup: false,
            led: None,
            edid: None,
        }
    }
}

impl PartialEq for Gc570dOptions {
    fn eq(&self, other: &Self) -> bool {
        self.requested_bdf == other.requested_bdf
            && self.copy_edid == other.copy_edid
            && self.no_auto_hdmi1 == other.no_auto_hdmi1
            && self.edid_policy == other.edid_policy
            && self.headless == other.headless
            && self.studio == other.studio
            && self.parent_winid == other.parent_winid
            && self.fullscreen == other.fullscreen
            && self.vsync == other.vsync
            && self.port == other.port
            && self.pip == other.pip
            && self.osd == other.osd
            && self.osd_pos == other.osd_pos
            && self.aspect == other.aspect
            && self.scale == other.scale
            && self.volume_pct == other.volume_pct
            && self.title == other.title
            && self.v4l2 == other.v4l2
            && self.ipc_socket == other.ipc_socket
            && self.ipc_disabled == other.ipc_disabled
            && self.shm_name == other.shm_name
            && self.audio_tap == other.audio_tap
            && self.audio_tap_use_default == other.audio_tap_use_default
            && self.fg.mode == other.fg.mode
            && self.fg.multiplier == other.fg.multiplier
            && self.fg.native_backend == other.fg.native_backend
            && self.fg.flow_scale == other.fg.flow_scale
            && self.fg.perf_mode == other.fg.perf_mode
            && self.fg.low_latency == other.fg.low_latency
            && self.fg_dedup == other.fg_dedup
            && self.led == other.led
            && self.edid == other.edid
    }
}

/// Top-level CLI outcome.
#[derive(Clone, Debug, PartialEq)]
pub enum CliAction {
    Run(Box<Gc570dOptions>),
    Help,
    Version,
}

fn parse_winid(s: &str) -> Result<u64, String> {
    let trimmed = s.trim();
    if trimmed.is_empty() {
        return Err("--parent-winid requires a window ID".to_string());
    }
    if let Some(hex) = trimmed
        .strip_prefix("0x")
        .or_else(|| trimmed.strip_prefix("0X"))
    {
        u64::from_str_radix(hex, 16).map_err(|_| format!("invalid --parent-winid '{}'", s))
    } else {
        trimmed
            .parse::<u64>()
            .map_err(|_| format!("invalid --parent-winid '{}'", s))
    }
}

fn parse_port(s: &str) -> Result<u8, String> {
    if s == "1" || s.eq_ignore_ascii_case("hdmi1") {
        Ok(0)
    } else if s == "2" || s.eq_ignore_ascii_case("hdmi2") {
        Ok(1)
    } else {
        Err(format!("invalid input port '{}' (expected 1 or 2)", s))
    }
}

fn parse_edid_policy(s: &str) -> Result<u8, String> {
    if s.eq_ignore_ascii_case("preserve") {
        Ok(GC570D_HOTPLUG_PRESERVE)
    } else if s.eq_ignore_ascii_case("renegotiate") {
        Ok(GC570D_HOTPLUG_RENEGOTIATE)
    } else {
        Err(format!(
            "invalid --edid-policy '{}' (expected 'preserve' or 'renegotiate')",
            s
        ))
    }
}

fn parse_volume(s: &str) -> Result<i32, String> {
    let val: f64 = s
        .trim()
        .parse()
        .map_err(|_| format!("invalid --volume '{}'", s))?;
    if !val.is_finite() {
        return Err(format!("invalid --volume '{}'", s));
    }
    let pct = if val <= 1.5 && s.contains('.') {
        (val * 100.0 + 0.5) as i32
    } else {
        (val + 0.5) as i32
    };
    Ok(pct.clamp(0, crate::audio::GC570D_AUDIO_VOLUME_MAX))
}

fn parse_unit_float(s: &str) -> Result<f32, String> {
    let val: f64 = s
        .trim()
        .parse()
        .map_err(|_| format!("invalid flow scale '{}'", s))?;
    if !val.is_finite() {
        return Err(format!("invalid flow scale '{}'", s));
    }
    Ok(val.clamp(0.5, 1.0) as f32)
}

fn take_value<'a>(args: &[&'a str], i: &mut usize, flag: &str) -> Result<&'a str, String> {
    if *i + 1 >= args.len() {
        return Err(format!("{} requires an argument", flag));
    }
    *i += 1;
    Ok(args[*i])
}

/// Parse CLI arguments (`args` without `argv[0]`).
pub fn parse_args(args: &[&str]) -> Result<CliAction, String> {
    let mut opts = Gc570dOptions::default();
    let mut i = 0usize;

    while i < args.len() {
        let arg = args[i];

        if arg == "--help" || arg == "-h" {
            return Ok(CliAction::Help);
        } else if arg == "--version" || arg == "-V" {
            return Ok(CliAction::Version);
        } else if arg == "--pci" {
            opts.requested_bdf = Some(take_value(args, &mut i, "--pci")?.to_string());
        } else if let Some(val) = arg.strip_prefix("--pci=") {
            if val.is_empty() {
                return Err("--pci= requires a PCI BDF".to_string());
            }
            opts.requested_bdf = Some(val.to_string());
        } else if arg == "--copy-edid" {
            opts.copy_edid = true;
        } else if arg == "--edid" {
            let v = take_value(args, &mut i, "--edid")?;
            opts.edid = Some(v.to_string());
            if v.eq_ignore_ascii_case("copy")
                || v.eq_ignore_ascii_case("passthrough")
                || v.eq_ignore_ascii_case("downstream")
            {
                opts.copy_edid = true;
            } else if v.eq_ignore_ascii_case("default")
                || v.eq_ignore_ascii_case("bridge")
                || v.eq_ignore_ascii_case("internal")
            {
                opts.copy_edid = false;
            }
        } else if let Some(val) = arg.strip_prefix("--edid=") {
            if val.is_empty() {
                return Err("--edid= requires a mode".to_string());
            }
            opts.edid = Some(val.to_string());
            if val.eq_ignore_ascii_case("copy")
                || val.eq_ignore_ascii_case("passthrough")
                || val.eq_ignore_ascii_case("downstream")
            {
                opts.copy_edid = true;
            } else if val.eq_ignore_ascii_case("default")
                || val.eq_ignore_ascii_case("bridge")
                || val.eq_ignore_ascii_case("internal")
            {
                opts.copy_edid = false;
            }
        } else if arg == "--led" {
            let v = take_value(args, &mut i, "--led")?;
            opts.led = Some(v.to_string());
        } else if let Some(val) = arg.strip_prefix("--led=") {
            if val.is_empty() {
                return Err("--led= requires a mode or colour".to_string());
            }
            opts.led = Some(val.to_string());
        } else if arg == "--no-hdr" {
            // Accepted for Hub parity; GC570D is SDR.
        } else if arg == "--hdr-exposure" || arg == "--audio-channels" || arg == "--user" {
            let _ = take_value(args, &mut i, arg)?;
        } else if let Some(val) = arg
            .strip_prefix("--hdr-exposure=")
            .or_else(|| arg.strip_prefix("--audio-channels="))
            .or_else(|| arg.strip_prefix("--user="))
        {
            if val.is_empty() {
                return Err(format!("{} requires an argument", arg));
            }
        } else if arg == "--no-auto-hdmi1" {
            opts.no_auto_hdmi1 = true;
        } else if arg == "--edid-policy" {
            let v = take_value(args, &mut i, "--edid-policy")?;
            opts.edid_policy = parse_edid_policy(v)?;
        } else if let Some(val) = arg.strip_prefix("--edid-policy=") {
            opts.edid_policy = parse_edid_policy(val)?;
        } else if arg == "--sdl" {
            opts.headless = false;
            opts.studio = false;
        } else if arg == "--headless" {
            opts.headless = true;
        } else if arg == "-s" || arg == "--studio" {
            opts.headless = true;
            opts.studio = true;
            opts.osd = false;
        } else if arg == "--parent-winid" {
            let v = take_value(args, &mut i, "--parent-winid")?;
            opts.parent_winid = Some(parse_winid(v)?);
        } else if let Some(val) = arg.strip_prefix("--parent-winid=") {
            opts.parent_winid = Some(parse_winid(val)?);
        } else if arg == "--streamer-mode" || arg == "--clean" || arg == "--no-osd" {
            opts.osd = false;
        } else if arg == "--osd" {
            opts.osd = true;
        } else if arg == "--osd-pos" || arg == "--osd-position" {
            let v = take_value(args, &mut i, arg)?;
            if v != "top" && v != "bottom" {
                return Err(format!("invalid {} '{}' (expected top or bottom)", arg, v));
            }
            opts.osd_pos = v.to_string();
        } else if let Some(val) = arg
            .strip_prefix("--osd-pos=")
            .or_else(|| arg.strip_prefix("--osd-position="))
        {
            if val != "top" && val != "bottom" {
                return Err(format!(
                    "invalid --osd-pos '{}' (expected top or bottom)",
                    val
                ));
            }
            opts.osd_pos = val.to_string();
        } else if arg == "-f" || arg == "--fullscreen" {
            opts.fullscreen = true;
        } else if arg == "--vsync" {
            opts.vsync = true;
        } else if arg == "--no-vsync" {
            opts.vsync = false;
        } else if arg == "--pip" {
            opts.pip = true;
        } else if arg == "--port" || arg == "--input" {
            let v = take_value(args, &mut i, arg)?;
            opts.port = parse_port(v)?;
        } else if let Some(val) = arg
            .strip_prefix("--port=")
            .or_else(|| arg.strip_prefix("--input="))
        {
            opts.port = parse_port(val)?;
        } else if arg == "--aspect" {
            let v = take_value(args, &mut i, "--aspect")?;
            if !matches!(v, "auto" | "16:9" | "4:3" | "stretch") {
                return Err(format!("invalid --aspect '{}'", v));
            }
            opts.aspect = v.to_string();
        } else if let Some(val) = arg.strip_prefix("--aspect=") {
            if !matches!(val, "auto" | "16:9" | "4:3" | "stretch") {
                return Err(format!("invalid --aspect '{}'", val));
            }
            opts.aspect = val.to_string();
        } else if arg == "--scale" {
            let v = take_value(args, &mut i, "--scale")?;
            if !matches!(v, "fit" | "integer") {
                return Err(format!("invalid --scale '{}'", v));
            }
            opts.scale = v.to_string();
        } else if let Some(val) = arg.strip_prefix("--scale=") {
            if !matches!(val, "fit" | "integer") {
                return Err(format!("invalid --scale '{}'", val));
            }
            opts.scale = val.to_string();
        } else if arg == "--integer-scale" {
            opts.scale = "integer".to_string();
        } else if arg == "--volume" || arg == "-v" {
            let v = take_value(args, &mut i, arg)?;
            opts.volume_pct = parse_volume(v)?;
        } else if let Some(val) = arg.strip_prefix("--volume=") {
            opts.volume_pct = parse_volume(val)?;
        } else if arg == "--title" {
            opts.title = take_value(args, &mut i, "--title")?.to_string();
        } else if let Some(val) = arg.strip_prefix("--title=") {
            opts.title = val.to_string();
        } else if arg == "--v4l2" || arg == "--v4l2-out" {
            let v = take_value(args, &mut i, arg)?;
            opts.v4l2[0] = Some(v.to_string());
        } else if let Some(val) = arg
            .strip_prefix("--v4l2=")
            .or_else(|| arg.strip_prefix("--v4l2-out="))
        {
            opts.v4l2[0] = Some(val.to_string());
        } else if arg == "--v4l2-2" || arg == "--loopback-2" {
            let v = take_value(args, &mut i, arg)?;
            opts.v4l2[1] = Some(v.to_string());
        } else if let Some(val) = arg
            .strip_prefix("--v4l2-2=")
            .or_else(|| arg.strip_prefix("--loopback-2="))
        {
            opts.v4l2[1] = Some(val.to_string());
        } else if arg == "--loopback" {
            if i + 1 < args.len() && args[i + 1].starts_with("/dev/") {
                i += 1;
                opts.v4l2[0] = Some(args[i].to_string());
            } else {
                opts.v4l2[0] = Some("/dev/video10".to_string());
            }
        } else if let Some(val) = arg.strip_prefix("--loopback=") {
            opts.v4l2[0] = Some(val.to_string());
        } else if arg == "--ipc-socket" {
            opts.ipc_socket = Some(take_value(args, &mut i, "--ipc-socket")?.to_string());
        } else if let Some(val) = arg.strip_prefix("--ipc-socket=") {
            if val.is_empty() {
                return Err("--ipc-socket= requires a path".to_string());
            }
            opts.ipc_socket = Some(val.to_string());
        } else if arg == "--no-ipc" {
            opts.ipc_disabled = true;
        } else if arg == "--shm-name" {
            opts.shm_name = Some(take_value(args, &mut i, "--shm-name")?.to_string());
        } else if let Some(val) = arg.strip_prefix("--shm-name=") {
            if val.is_empty() {
                return Err("--shm-name= requires a name".to_string());
            }
            opts.shm_name = Some(val.to_string());
        } else if arg == "--audio-tap" {
            if i + 1 < args.len()
                && !args[i + 1].starts_with('-')
                && !args[i + 1].starts_with("0000:")
            {
                i += 1;
                opts.audio_tap = Some(args[i].to_string());
                opts.audio_tap_use_default = false;
            } else {
                opts.audio_tap = Some(AUDIO_TAP_DEFAULT.to_string());
                opts.audio_tap_use_default = true;
            }
        } else if let Some(val) = arg.strip_prefix("--audio-tap=") {
            opts.audio_tap = Some(val.to_string());
            opts.audio_tap_use_default = false;
        } else if arg == "--framegen" {
            let v = take_value(args, &mut i, "--framegen")?;
            let (mode, mult) =
                parse_spec(v).ok_or_else(|| format!("unknown framegen mode '{}'", v))?;
            opts.fg.mode = mode;
            if mode != EVERLIVE_FG_OFF {
                opts.fg.multiplier = mult;
            }
        } else if let Some(val) = arg.strip_prefix("--framegen=") {
            let (mode, mult) =
                parse_spec(val).ok_or_else(|| format!("unknown framegen mode '{}'", val))?;
            opts.fg.mode = mode;
            if mode != EVERLIVE_FG_OFF {
                opts.fg.multiplier = mult;
            }
        } else if arg == "--fg-mult" {
            let v = take_value(args, &mut i, "--fg-mult")?;
            let raw: i32 = v
                .parse()
                .map_err(|_| format!("invalid --fg-mult '{}'", v))?;
            opts.fg.multiplier = clamp_multiplier(raw);
        } else if let Some(val) = arg.strip_prefix("--fg-mult=") {
            let raw: i32 = val
                .parse()
                .map_err(|_| format!("invalid --fg-mult '{}'", val))?;
            opts.fg.multiplier = clamp_multiplier(raw);
        } else if arg == "--fg-backend" {
            let v = take_value(args, &mut i, "--fg-backend")?;
            if v.eq_ignore_ascii_case("native") {
                opts.fg.native_backend = true;
            } else if v.eq_ignore_ascii_case("lsfg") {
                opts.fg.native_backend = false;
            } else {
                return Err(format!(
                    "invalid --fg-backend '{}' (expected lsfg|native)",
                    v
                ));
            }
        } else if let Some(val) = arg.strip_prefix("--fg-backend=") {
            if val.eq_ignore_ascii_case("native") {
                opts.fg.native_backend = true;
            } else if val.eq_ignore_ascii_case("lsfg") {
                opts.fg.native_backend = false;
            } else {
                return Err(format!(
                    "invalid --fg-backend '{}' (expected lsfg|native)",
                    val
                ));
            }
        } else if arg == "--fg-dedup" {
            opts.fg_dedup = true;
        } else if arg == "--fg-flow-scale" {
            let v = take_value(args, &mut i, "--fg-flow-scale")?;
            opts.fg.flow_scale = parse_unit_float(v)?;
        } else if let Some(val) = arg.strip_prefix("--fg-flow-scale=") {
            opts.fg.flow_scale = parse_unit_float(val)?;
        } else if arg == "--fg-perf" {
            opts.fg.perf_mode = true;
        } else if arg == "--no-fg-perf" {
            opts.fg.perf_mode = false;
        } else if arg == "--fg-low-latency" {
            opts.fg.low_latency = true;
        } else if arg == "--no-fg-low-latency" {
            opts.fg.low_latency = false;
        } else if !arg.starts_with('-') {
            opts.requested_bdf = Some(arg.to_string());
        } else {
            eprintln!("[gc570d WARN] Unknown option '{}' ignored", arg);
        }

        i += 1;
    }

    if opts.fg_dedup && opts.fg.mode == EVERLIVE_FG_60_TO_120 {
        opts.fg.mode = EVERLIVE_FG_30_TO_60;
    }
    if opts.headless {
        opts.vsync = false;
    }

    Ok(CliAction::Run(Box::new(opts)))
}

/// Print CLI help text matching `gc570d-userspace.c`.
pub fn print_usage(prog: &str) {
    println!("Usage: {} [PCI_ADDRESS] [OPTIONS]", prog);
    println!();
    println!("AVerMedia Live Gamer DUO (GC570D) userspace VFIO engine.");
    println!();
    println!("  --pci BDF            PCI address (default: auto-detect 1461:5700)");
    println!("  --copy-edid          Copy the downstream EDID (default: internal 4K60 bridge)");
    println!("  --no-auto-hdmi1      Disable automatic HDMI IN 1 receiver setup");
    println!("  --edid-policy POL    preserve|renegotiate (default: preserve)");
    println!();
    println!("Presentation:");
    println!("  --sdl                Open the EverLive SDL2 window (default)");
    println!("  --headless           No SDL window; capture, V4L2 and audio only");
    println!("  -s, --studio         Alias for --headless (clean OBS/Studio mode)");
    println!("  --parent-winid XID   Embed presentation inside an existing X11 window");
    println!("  -f, --fullscreen     Start fullscreen (F/F11 toggles)");
    println!("  --vsync              Pace presentation to the display refresh rate");
    println!("  --no-vsync           Disable VSync");
    println!("  --input, --port N    Initial input: 1/2 (default: 1)");
    println!("  --pip                Show the other HDMI input as picture-in-picture");
    println!("  --osd                Show the on-screen overlay (default)");
    println!("  --no-osd             Hide the overlay (same as --streamer-mode)");
    println!("  --streamer-mode      Clean feed: no OSD");
    println!("  --osd-position POS   top|bottom (default: top)");
    println!("  --aspect MODE        auto|16:9|4:3|stretch (default: auto)");
    println!("  --scale MODE         fit|integer (default: fit)");
    println!("  -v, --volume VOL     Initial audio volume (0.0-1.5 or 0-150)");
    println!("  --title TEXT         Window title (default: EverLive DUO)");
    println!("  --framegen MODE      Framegen: off|2x|3x|4x|60to120|30to60 (default: off)");
    println!("  --fg-mult N          Framegen multiplier: 2|3|4 (default: 2)");
    println!("  --fg-backend MODE    Framegen backend: lsfg|native (default: lsfg)");
    println!("  --fg-dedup           Enable 30-in-60 parity deduplication");
    println!("  --fg-flow-scale N    Flow scale 0.50-1.00 (default: 1.00)");
    println!("  --fg-perf            Enable framegen performance mode");
    println!("  --no-fg-perf         Disable framegen performance mode");
    println!("  --fg-low-latency     Preserve minimal Vulkan swapchain depth");
    println!("  --no-fg-low-latency  Allow deeper swapchain buffering");
    println!();
    println!("Audio & Control:");
    println!("  --audio-tap [NAME]   Mirror active input audio into a PipeWire sink");
    println!("                       (default: {})", AUDIO_TAP_DEFAULT);
    println!("  --ipc-socket PATH    Control socket for the Control Hub");
    println!("  --no-ipc             Do not open the control sockets");
    println!("  --shm-name NAME      Override virtual-camera POSIX SHM name");
    println!("  -V, --version        Print version information and exit");
    println!("  -h, --help           Show this help message and exit");
    println!();
    println!("Virtual cameras:");
    println!("  --v4l2-out, --v4l2 DEV  Publish selected input to DEV (e.g. /dev/video10)");
    println!("  --v4l2-2 DEV            Publish HDMI 2 to DEV (e.g. /dev/video11)");
    println!("  --loopback [DEV]        Alias for --v4l2 (default: /dev/video10)");
}

/* ------------------------------------------------------------------ */
/* Resource name resolution                                            */
/* ------------------------------------------------------------------ */

/// Resolved per-card IPC, SHM, PipeWire audio, and handoff identifiers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResolvedResources {
    pub shm_name: String,
    pub ipc_socket_path: Option<String>,
    pub audio_nodes: [String; 2],
    pub audio_tap: String,
    pub handoff_card_id: String,
}

fn c_buf_to_string(buf: &[u8]) -> String {
    let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
    String::from_utf8_lossy(&buf[..end]).into_owned()
}

/// Resolve SHM, IPC socket, PipeWire audio node/tap, and handoff names
/// for single-card (`isolated = false`) or multi-card (`isolated = true`)
/// operation.
pub fn resolve_resources(
    opts: &Gc570dOptions,
    bdf: Option<&str>,
    isolated: bool,
) -> ResolvedResources {
    let bdf_opt = bdf.filter(|s| !s.is_empty());
    let iso_bdf = if isolated { bdf_opt } else { None };

    let mut shm_buf = [0u8; 64];
    let shm_name = if let Some(ov) = opts.shm_name.as_deref().filter(|s| !s.is_empty()) {
        if FrameStore::resolve_name("gc570d", iso_bdf, Some(ov), &mut shm_buf) == 0 {
            c_buf_to_string(&shm_buf)
        } else {
            ov.to_string()
        }
    } else if card_shm_name("gc570d", iso_bdf, &mut shm_buf).is_ok() {
        c_buf_to_string(&shm_buf)
    } else {
        "/gc570d_v4l2_shm".to_string()
    };

    let ipc_socket_path = if opts.ipc_disabled {
        None
    } else if let Some(ov) = opts.ipc_socket.as_deref().filter(|s| !s.is_empty()) {
        Some(ov.to_string())
    } else {
        let mut sock_buf = [0u8; everlive_core::ipc::IPC_PATH_MAX];
        if ipc_resolve_card_socket_path("gc570d", iso_bdf, &mut sock_buf) == 0 {
            Some(c_buf_to_string(&sock_buf))
        } else {
            None
        }
    };

    let audio_nodes = [
        crate::audio::audio_node_name(0, iso_bdf),
        crate::audio::audio_node_name(1, iso_bdf),
    ];

    let audio_tap = match opts.audio_tap.as_deref() {
        Some(name) if !opts.audio_tap_use_default && !name.is_empty() => name.to_string(),
        _ => crate::audio::audio_tap_name(iso_bdf),
    };

    let handoff_card_id = bdf_opt.unwrap_or("gc570d").to_string();

    ResolvedResources {
        shm_name,
        ipc_socket_path,
        audio_nodes,
        audio_tap,
        handoff_card_id,
    }
}

/// Convenience wrapper reading `EVERLIVE_CARD_ISOLATE` from the environment.
pub fn resolve_resources_from_env(opts: &Gc570dOptions, bdf: Option<&str>) -> ResolvedResources {
    let isolated = std::env::var("EVERLIVE_CARD_ISOLATE")
        .map(|v| v == "1")
        .unwrap_or(false);
    resolve_resources(opts, bdf, isolated)
}

/* ------------------------------------------------------------------ */
/* Hardware probe / init / HDMI1 auto worker (gc570d-main.c)           */
/* ------------------------------------------------------------------ */

const HDMI1_AUTO_RECEIVER: u8 = 0;
const HDMI1_AUTO_SPLITTER: u8 = 1;
const HDMI1_AUTO_SOURCE: u8 = 2;
const HDMI1_AUTO_HDCP_OFF: u8 = 3;
const HDMI1_AUTO_MAIN_TIMER: u8 = 4;
const HDMI1_AUTO_CONNECT: u8 = 5;
const HDMI1_AUTO_RECEIVER_EVENT: u8 = 6;
const HDMI1_AUTO_POST_TIMER: u8 = 7;
const HDMI1_AUTO_STABLE_IRQ: u8 = 8;
const HDMI1_AUTO_WORKER_PROBE: u8 = 9;
const HDMI1_AUTO_WORKERS: u8 = 10;
const HDMI1_AUTO_PUMP: u8 = 11;
const HDMI1_AUTO_READY: u8 = 12;

/// C `gc570d_bridge_init` (gc570d-main.c:26).
pub fn bridge_init(dev: &Gc570dDev) -> i32 {
    dev.mmio.writel(GC570D_REG_DMA_START, 0);
    dev.mmio.writel(GC570D_REG_IRQ_STATUS, 0x7fff);
    crate::dma::reset_channel(dev, 0);
    crate::dma::reset_channel(dev, 1);

    {
        let _g = dev.i2c_lock.lock().unwrap_or_else(|e| e.into_inner());
        dev.mmio.writel(0x0180, 0x0138);
        dev.mmio.writel(0x01c0, 0x0138);
        dev.mmio.writel(0x0120, 0x0138);
        dev.mmio.writel(0x0150, 0x007d);
        dev.mmio.writel(0x0100, 0x00f9);
        dev.mmio.writel(0x0104, 0x0000);
        dev.mmio.writel(0x0108, 0x0080);
        msleep(100);

        dev.mmio.writel(GC570D_REG_IRQ_STATUS, 0x7fff);
        dev.mmio.writel(GC570D_REG_IRQ_MASK, 0x0fff);
        let _ = dev.mmio.readl(GC570D_REG_IRQ_CONTROL);
        dev.mmio.writel(GC570D_REG_IRQ_MODE, 5);
    }

    dev_info(dev.dev_name(), "bridge initialization sequence completed");
    0
}

fn pulse_xilinx_reset(dev: &Gc570dDev, bit_idx: u32, high_ms: u32, low_ms: u32, settle_ms: u32) {
    crate::hw::set_reset_bit(dev, bit_idx, true);
    msleep(high_ms);
    crate::hw::set_reset_bit(dev, bit_idx, false);
    msleep(low_ms);
    crate::hw::set_reset_bit(dev, bit_idx, true);
    msleep(settle_ms);
}

/// C `gc570d_frontend_init` (gc570d-main.c:130).
pub fn frontend_init(dev: &Gc570dDev) -> i32 {
    {
        let _g = dev.i2c_lock.lock().unwrap_or_else(|e| e.into_inner());
        msleep(200);
        pulse_xilinx_reset(dev, 4, 5, 10, 5);
        pulse_xilinx_reset(dev, 0, 2, 2, 2);
    }
    dev_info(dev.dev_name(), "frontend initialization sequence completed");
    0
}

/// C `gc570d_receiver_reset` (gc570d-main.c:171).
pub fn receiver_reset(dev: &Gc570dDev) -> i32 {
    {
        let _g = dev.i2c_lock.lock().unwrap_or_else(|e| e.into_inner());
        pulse_xilinx_reset(dev, GC570D_RST_RECEIVER_A, 5, 10, 10);
        pulse_xilinx_reset(dev, GC570D_RST_RECEIVER_B, 5, 10, 10);
    }
    dev_info(dev.dev_name(), "receiver reset sequence completed");
    0
}

/// C `gc570d_hdmi2_base_init` (gc570d-main.c:226).
pub fn hdmi2_base_init(dev: &Gc570dDev) -> i32 {
    let ret = {
        let _guard = dev.capture_lock.lock().unwrap_or_else(|e| e.into_inner());
        let mut r = bridge_init(dev);
        if r == 0 {
            r = frontend_init(dev);
        }
        if r == 0 {
            r = receiver_reset(dev);
        }
        if r == 0 {
            dev.mmio.writel(GC570D_REG_IRQ_STATUS, 0x7fff);
            r = crate::receiver::it6802_init(dev);
        }
        if r == 0 {
            r = crate::receiver::it6802_program_edid(dev);
        }
        if r == 0 {
            r = crate::receiver::it6802_pulse_hpd(dev);
        }
        r
    };
    if ret == 0 {
        msleep(2000);
        dev_info(dev.dev_name(), "HDMI IN 2 base initialization completed");
    }
    ret
}

/// Advance the HDMI IN 1 + splitter automatic initialization state machine
/// by one step (`gc570d_hdmi1_auto_work`). Returns `(ret, next_delay_ms)`.
pub fn hdmi1_auto_step(dev: &Arc<Gc570dDev>) -> (i32, Option<u64>) {
    if dev.removing.load(Ordering::SeqCst)
        || dev.suspended.load(Ordering::SeqCst)
        || !dev.auto_hdmi1.load(Ordering::SeqCst)
    {
        return (0, None);
    }

    let _guard = dev.capture_lock.lock().unwrap_or_else(|e| e.into_inner());
    let phase = dev.hdmi1_auto_phase.load(Ordering::SeqCst);
    if (dev.video0_streaming.load(Ordering::SeqCst) && !dev.video0_no_signal.load(Ordering::SeqCst))
        || (dev.audio0_running.load(Ordering::SeqCst)
            && !dev.audio0_recovering.load(Ordering::SeqCst))
    {
        return (-libc::EBUSY, Some(1000));
    }

    let mut next_delay_ms = 0u64;
    let mut ret: i32;

    match phase {
        HDMI1_AUTO_RECEIVER => {
            ret = crate::receiver::it68051_apply_base_table(dev);
            if ret == 0 {
                ret = crate::receiver::it68051_calibrate(dev);
            }
            if ret == 0 {
                ret = crate::receiver::it68051_timing_init(dev);
            }
            if ret == 0 {
                ret = crate::receiver::it68051_program_edid(dev);
            }
            if ret == 0 {
                ret = crate::receiver::it68051_pulse_hpd(dev);
            }
            if ret == 0 {
                dev.hdmi1_auto_phase
                    .store(HDMI1_AUTO_SPLITTER, Ordering::SeqCst);
            }
        }
        HDMI1_AUTO_SPLITTER => {
            ret = crate::splitter::splitter_core_preamble(dev);
            if ret == 0 {
                ret = crate::splitter::splitter_clock_init(dev);
            }
            if ret == 0 {
                ret = crate::splitter::splitter_route_init(dev);
            }
            if ret == 0 {
                ret = crate::splitter::splitter_output_preamble(dev);
            }
            if ret == 0 {
                ret = crate::splitter::splitter_post_reset_init(dev);
            }
            if ret == 0 {
                ret = crate::splitter::splitter_output_mode_init(dev);
            }
            if ret == 0 {
                ret = crate::splitter::splitter_output_followup(dev);
            }
            if ret == 0 {
                ret = crate::splitter::splitter_aux_enable_pulse(dev);
            }
            if ret == 0 {
                ret = crate::splitter::splitter_aux_ports_init(dev);
            }
            if ret == 0 {
                ret = crate::splitter::splitter_irq_init(dev);
            }
            if ret == 0 {
                dev.hdmi1_auto_phase
                    .store(HDMI1_AUTO_SOURCE, Ordering::SeqCst);
            }
        }
        HDMI1_AUTO_SOURCE => {
            ret = crate::splitter::source_power_event(dev, true);
            if ret == 0 || ret == -libc::ENODATA || ret == -libc::ENOLINK {
                ret = 0;
                dev.hdmi1_auto_phase
                    .store(HDMI1_AUTO_HDCP_OFF, Ordering::SeqCst);
            }
        }
        HDMI1_AUTO_HDCP_OFF => {
            ret = crate::splitter::windows_receiver_hdcp_off(dev);
            if ret == 0 {
                dev.hdmi1_auto_phase
                    .store(HDMI1_AUTO_MAIN_TIMER, Ordering::SeqCst);
                next_delay_ms = 500;
            }
        }
        HDMI1_AUTO_MAIN_TIMER => {
            ret = crate::splitter::main_timer_irq(dev);
            if ret == 0 || ret == -libc::ENODATA {
                ret = 0;
                dev.hdmi1_auto_phase
                    .store(HDMI1_AUTO_CONNECT, Ordering::SeqCst);
            }
        }
        HDMI1_AUTO_CONNECT => {
            let preserve = dev.hdmi1_hotplug_policy.load(Ordering::SeqCst)
                == GC570D_HOTPLUG_PRESERVE
                && !dev.copy_edid.load(Ordering::SeqCst);
            ret = crate::splitter::windows_channel2_connect(dev, preserve);
            if ret == 0 || ret == -libc::ENOLINK || ret == -libc::ENODATA {
                ret = 0;
                dev.hdmi1_auto_phase
                    .store(HDMI1_AUTO_RECEIVER_EVENT, Ordering::SeqCst);
                next_delay_ms = 1500;
            }
        }
        HDMI1_AUTO_RECEIVER_EVENT => {
            ret = crate::splitter::source_power_event(dev, true);
            if ret == 0 {
                dev.splitter_eq_retry.store(0, Ordering::SeqCst);
                dev.hdmi1_auto_phase
                    .store(HDMI1_AUTO_POST_TIMER, Ordering::SeqCst);
                next_delay_ms = 1500;
            } else if ret == -libc::ENODATA || ret == -libc::ENOLINK {
                let retries = dev.splitter_eq_retry.fetch_add(1, Ordering::SeqCst) + 1;
                if dev.splitter_video_stable_pending.load(Ordering::SeqCst) || retries >= 4 {
                    dev.splitter_eq_retry.store(0, Ordering::SeqCst);
                    ret = 0;
                    dev.hdmi1_auto_phase
                        .store(HDMI1_AUTO_POST_TIMER, Ordering::SeqCst);
                    next_delay_ms = 200;
                }
            }
        }
        HDMI1_AUTO_POST_TIMER => {
            ret = crate::splitter::main_timer_irq(dev);
            if ret == 0 || ret == -libc::ENODATA {
                ret = 0;
                dev.hdmi1_auto_phase
                    .store(HDMI1_AUTO_STABLE_IRQ, Ordering::SeqCst);
            }
        }
        HDMI1_AUTO_STABLE_IRQ => {
            ret = crate::splitter::channel_video_stable_irq(dev);
            let retries = if ret == -libc::EAGAIN {
                dev.splitter_eq_retry.fetch_add(1, Ordering::SeqCst) + 1
            } else {
                0
            };
            if ret == -libc::ENOLINK
                || ret == -libc::ENODATA
                || (ret == -libc::EAGAIN && retries >= 3)
            {
                dev.splitter_eq_retry.store(0, Ordering::SeqCst);
                dev_info(
                    dev.dev_name(),
                    "No passthrough sink stable yet; starting state pump for standalone HDMI IN 1 capture",
                );
                let next = if dev.splitter_video_stable_pending.load(Ordering::SeqCst) {
                    HDMI1_AUTO_WORKERS
                } else {
                    HDMI1_AUTO_PUMP
                };
                dev.hdmi1_auto_phase.store(next, Ordering::SeqCst);
                ret = 0;
            } else if ret == 0 || ret == -libc::EALREADY {
                dev.splitter_eq_retry.store(0, Ordering::SeqCst);
                ret = 0;
                dev.hdmi1_auto_phase
                    .store(HDMI1_AUTO_WORKER_PROBE, Ordering::SeqCst);
            }
        }
        HDMI1_AUTO_WORKER_PROBE => {
            ret = crate::splitter::stable_worker_probe(dev);
            if ret == -libc::ENOLINK || ret == -libc::ENODATA {
                let next = if dev.splitter_video_stable_pending.load(Ordering::SeqCst) {
                    HDMI1_AUTO_WORKERS
                } else {
                    HDMI1_AUTO_PUMP
                };
                dev.hdmi1_auto_phase.store(next, Ordering::SeqCst);
                ret = 0;
            } else if ret == 0 {
                dev.hdmi1_auto_phase
                    .store(HDMI1_AUTO_WORKERS, Ordering::SeqCst);
            }
        }
        HDMI1_AUTO_WORKERS => {
            ret = crate::splitter::stable_workers_windows_order(dev);
            if ret == 0 {
                dev.hdmi1_auto_phase
                    .store(HDMI1_AUTO_PUMP, Ordering::SeqCst);
            }
        }
        HDMI1_AUTO_PUMP => {
            ret = crate::splitter::windows_state_pump_start(dev);
            if ret == 0 || ret == -libc::EALREADY {
                ret = 0;
                dev.hdmi1_auto_phase
                    .store(HDMI1_AUTO_READY, Ordering::SeqCst);
                dev.hdmi1_auto_ready.store(true, Ordering::SeqCst);
                dev.video0_wait.wake();
                dev.audio0_wait.wake();
                dev_info(
                    dev.dev_name(),
                    "HDMI IN 1 and passthrough automatic initialization completed",
                );
            }
        }
        HDMI1_AUTO_READY => {
            dev.hdmi1_auto_ready.store(true, Ordering::SeqCst);
            return (0, None);
        }
        _ => ret = -libc::EINVAL,
    }

    if ret != 0 || dev.hdmi1_auto_phase.load(Ordering::SeqCst) != HDMI1_AUTO_READY {
        let delay = if ret != 0 { 1000 } else { next_delay_ms };
        (ret, Some(delay))
    } else {
        (0, None)
    }
}

fn spawn_hdmi1_auto_thread(dev: &Arc<Gc570dDev>) -> Option<Kthread> {
    let dev2 = Arc::clone(dev);
    match Kthread::spawn("gc570d-hdmi1-auto", move || {
        while !crate::runtime::kthread_should_stop() && !dev2.removing.load(Ordering::SeqCst) {
            let (_ret, next_ms) = hdmi1_auto_step(&dev2);
            let Some(delay) = next_ms else {
                break;
            };
            if delay > 0 {
                let deadline = ktime_get_ns() + delay * NSEC_PER_MSEC;
                while ktime_get_ns() < deadline
                    && !crate::runtime::kthread_should_stop()
                    && !dev2.removing.load(Ordering::SeqCst)
                {
                    msleep(20);
                }
            }
        }
    }) {
        Ok(t) => Some(t),
        Err(e) => {
            dev_warn(
                dev.dev_name(),
                &format!("failed to spawn HDMI IN 1 auto-init thread: {}", e),
            );
            None
        }
    }
}

/* ------------------------------------------------------------------ */
/* VFIO open / PCI enable / handoff                                    */
/* ------------------------------------------------------------------ */

/// Enable PCI memory space, bus mastering, and INTx in VFIO config space
/// (waking from D3hot -> D0 if needed; `pcim_enable_device` in `gc570d-userspace.c`).
pub fn pci_enable_device_vfio(vfio: &VfioContext) {
    const PCI_COMMAND: u64 = 0x04;
    const PCI_STATUS: u64 = 0x06;
    const PCI_CAPABILITY_LIST: u64 = 0x34;
    const PCI_STATUS_CAP_LIST: u16 = 0x0010;
    const PCI_CAP_ID_PM: u8 = 0x01;
    const PCI_PM_CTRL: u64 = 4;
    const PCI_PM_CTRL_STATE_MASK: u16 = 0x0003;
    const PCI_PM_CTRL_PME_STATUS: u16 = 0x8000;
    const PCI_COMMAND_MEMORY: u16 = 0x0002;
    const PCI_COMMAND_MASTER: u16 = 0x0004;
    const PCI_COMMAND_INTX_DISABLE: u16 = 0x0400;

    if vfio.device_fd < 0 {
        return;
    }

    let mut status: u16 = 0;
    // SAFETY: `status` is a valid 2-byte writable buffer; pread on valid VFIO device_fd.
    let n = unsafe {
        libc::pread(
            vfio.device_fd,
            &mut status as *mut u16 as *mut libc::c_void,
            2,
            (vfio.config_offset + PCI_STATUS) as libc::off_t,
        )
    };
    if n == 2 && (status & PCI_STATUS_CAP_LIST) != 0 {
        let mut pos: u8 = 0;
        // SAFETY: `pos` is a valid 1-byte writable buffer.
        let n = unsafe {
            libc::pread(
                vfio.device_fd,
                &mut pos as *mut u8 as *mut libc::c_void,
                1,
                (vfio.config_offset + PCI_CAPABILITY_LIST) as libc::off_t,
            )
        };
        if n == 1 {
            pos &= !0x03;
            for _ in 0..48 {
                if pos < 0x40 {
                    break;
                }
                let mut cap = [0u8; 2];
                // SAFETY: `cap` is a valid 2-byte writable buffer.
                let nr = unsafe {
                    libc::pread(
                        vfio.device_fd,
                        cap.as_mut_ptr() as *mut libc::c_void,
                        2,
                        (vfio.config_offset + pos as u64) as libc::off_t,
                    )
                };
                if nr != 2 {
                    break;
                }
                if cap[0] == PCI_CAP_ID_PM {
                    let mut pmcsr: u16 = 0;
                    // SAFETY: `pmcsr` is a valid 2-byte writable buffer.
                    let pn = unsafe {
                        libc::pread(
                            vfio.device_fd,
                            &mut pmcsr as *mut u16 as *mut libc::c_void,
                            2,
                            (vfio.config_offset + pos as u64 + PCI_PM_CTRL) as libc::off_t,
                        )
                    };
                    if pn == 2 && (pmcsr & PCI_PM_CTRL_STATE_MASK) != 0 {
                        pmcsr = (pmcsr & !PCI_PM_CTRL_STATE_MASK) | PCI_PM_CTRL_PME_STATUS;
                        // SAFETY: `pmcsr` is a valid 2-byte readable buffer.
                        unsafe {
                            libc::pwrite(
                                vfio.device_fd,
                                &pmcsr as *const u16 as *const libc::c_void,
                                2,
                                (vfio.config_offset + pos as u64 + PCI_PM_CTRL) as libc::off_t,
                            );
                        }
                        msleep(20);
                    }
                    break;
                }
                pos = cap[1] & !0x03;
            }
        }
    }

    let mut cmd: u16 = 0;
    // SAFETY: `cmd` is a valid 2-byte writable buffer.
    let cn = unsafe {
        libc::pread(
            vfio.device_fd,
            &mut cmd as *mut u16 as *mut libc::c_void,
            2,
            (vfio.config_offset + PCI_COMMAND) as libc::off_t,
        )
    };
    if cn == 2 {
        cmd |= PCI_COMMAND_MEMORY | PCI_COMMAND_MASTER;
        cmd &= !PCI_COMMAND_INTX_DISABLE;
        // SAFETY: `cmd` is a valid 2-byte readable buffer.
        unsafe {
            libc::pwrite(
                vfio.device_fd,
                &cmd as *const u16 as *const libc::c_void,
                2,
                (vfio.config_offset + PCI_COMMAND) as libc::off_t,
            );
        }
    }
}

/// Open the GC570D via VFIO (requesting handoff if currently held by another
/// EverLive process), map BAR0 into `Bar0Mmio`, and start our `HandoffHolder`.
pub fn vfio_open_gc570d(
    requested_bdf: Option<&str>,
    quit_flag: Arc<AtomicBool>,
) -> Result<(PciDev, Bar0Mmio, Option<HandoffHolder>), i32> {
    let ops = VfioOps {
        log_tag: Some("gc570d".to_string()),
        model_slug: Some("gc570d".to_string()),
        card_label: Some("AVerMedia GC570D".to_string()),
        not_found_msg: Some(
            "Could not find AVerMedia GC570D (PCI 1461:0054) in /sys/bus/pci/devices".to_string(),
        ),
        bind_hint: Some(
            "Ensure the card is bound to vfio-pci and permissions are applied via 99-gc570d-vfio.rules"
                .to_string(),
        ),
        bar0_mapped_label: Some("Mapped BAR0 MMIO".to_string()),
        sysfs_pci_root: None,
        flags: VFIO_F_NO_BUS_MASTER | VFIO_F_PREFER_TYPE1V2,
        find_device: None,
        log: Some(Arc::new(|level, msg| {
            let lvl = match level {
                VfioLogLevel::Info => "INFO",
                VfioLogLevel::Warn => "WARN",
                VfioLogLevel::Err => "ERR ",
            };
            log_msg(lvl, None, msg);
        })),
    };

    let (bdf, _group) = vfio_resolve(requested_bdf, &ops)?;

    if let Ok((mut stream, peer)) = handoff_connect(&bdf) {
        log_msg(
            "INFO",
            Some(&bdf),
            &format!(
                "Another process ({}) holds this card; requesting VFIO handoff...",
                peer.name
            ),
        );
        match handoff_request(&mut stream, false, 5000) {
            Ok(HANDOFF_RELEASED) | Ok(HANDOFF_GONE) => {}
            Ok(_) | Err(_) => {
                log_msg("WARN", Some(&bdf), "VFIO handoff wait timed out or failed");
            }
        }
    }

    let mut vfio = VfioContext::new();
    vfio.ops = ops;
    vfio.init(Some(&bdf))?;

    if vfio.bar0.is_null() || vfio.bar0_size < GC570D_EXPECTED_BAR_SIZE as usize {
        log_msg(
            "ERR ",
            Some(&bdf),
            &format!(
                "BAR0 missing or too small: {} bytes (expected >= {})",
                vfio.bar0_size, GC570D_EXPECTED_BAR_SIZE
            ),
        );
        vfio.cleanup();
        return Err(-libc::ENODEV);
    }

    // SAFETY: `vfio.bar0` was just mapped by `vfio.init()` for `vfio.bar0_size`
    // bytes and stays valid until `vfio.cleanup()` runs after all worker/IRQ
    // threads are stopped and `Arc<Gc570dDev>` is dropped.
    let Some(bar0) = (unsafe { Bar0::from_raw(vfio.bar0, vfio.bar0_size) }) else {
        vfio.cleanup();
        return Err(-libc::ENOMEM);
    };
    let mmio = Bar0Mmio::from_bar0(bar0);

    let access_node = format!("/dev/vfio/{}", vfio.iommu_group);
    let holder = match HandoffHolder::new(&bdf, HandoffRole::Engine) {
        Ok(mut h) => {
            h.set_callback(Arc::new(move || {
                quit_flag.store(true, Ordering::SeqCst);
            }));
            if let Err(e) = h.serve_with_node(Some(&access_node)) {
                log_msg(
                    "WARN",
                    Some(&bdf),
                    &format!("Handoff listener unavailable: {}", e),
                );
                None
            } else {
                Some(h)
            }
        }
        Err(e) => {
            log_msg(
                "WARN",
                Some(&bdf),
                &format!("Handoff holder init skipped: {}", e),
            );
            None
        }
    };

    let pdev = PciDev {
        bdf,
        vfio,
        irq_event_valid: AtomicBool::new(false),
        resource0_flags: IORESOURCE_MEM,
    };

    Ok((pdev, mmio, holder))
}

/* ------------------------------------------------------------------ */
/* Video/audio stream startup & V4L2 loopback pump                     */
/* ------------------------------------------------------------------ */

fn init_latest_frame_black(dev: &Gc570dDev) {
    let size = GC570D_DMA_FRAME_SIZE as usize;
    for slot in &dev.video_latest {
        let mut latest = slot.lock().unwrap_or_else(|e| e.into_inner());
        latest.data.resize(size, 0);
        for px in latest.data.chunks_exact_mut(4) {
            px[0] = 16;
            px[1] = 128;
            px[2] = 16;
            px[3] = 128;
        }
        latest.width = GC570D_WIDTH;
        latest.height = GC570D_HEIGHT;
        latest.seq = 0;
        latest.ts_ns = 0;
    }
}

/// Start both HDMI IN 1 (port 0) and HDMI IN 2 (port 1) userspace capture streams.
pub fn start_user_video_streams(dev: &Arc<Gc570dDev>) -> i32 {
    init_latest_frame_black(dev);
    let mut first_err = 0;

    // Port 0: HDMI IN 1 (owned host buffers; driver copies from 4-slot DMA0 ring).
    let frame_size = GC570D_DMA_FRAME_SIZE as usize;
    for i in 0..USER_VIDEO_BUFFERS {
        let buf = Gc570dBuffer {
            index: i as u32,
            plane_size: frame_size,
            payload: frame_size,
            backing: BufferBacking::Owned(vec![0u8; frame_size]),
            ..Default::default()
        };
        crate::video::video0_buffer_queue(dev, buf);
    }
    dev.queue_streaming[0].store(true, Ordering::SeqCst);
    let r0 = crate::video::video0_start_streaming(dev);
    if r0 != 0 {
        dev.queue_streaming[0].store(false, Ordering::SeqCst);
        first_err = r0;
    }

    // Port 1: HDMI IN 2 (shared coherent DMA buffer).
    if let Some(shared) = crate::dmamap::dma_alloc_coherent(dev, frame_size) {
        *dev.video_shared_dma
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(shared);
        for i in 0..USER_VIDEO_BUFFERS {
            let buf = Gc570dBuffer {
                index: i as u32,
                dma_addr: shared.iova,
                plane_size: frame_size,
                payload: frame_size,
                backing: BufferBacking::Dma(shared),
                ..Default::default()
            };
            crate::video::video_buffer_queue(dev, 1, buf);
        }
        dev.queue_streaming[1].store(true, Ordering::SeqCst);
        let r1 = crate::video::video_start_streaming(dev);
        if r1 != 0 {
            dev.queue_streaming[1].store(false, Ordering::SeqCst);
            if first_err == 0 {
                first_err = r1;
            }
        }
    } else if first_err == 0 {
        first_err = -libc::ENOMEM;
    }

    first_err
}

/// Stop both userspace video streams and free the shared port-1 DMA mapping.
pub fn stop_user_video_streams(dev: &Arc<Gc570dDev>) {
    dev.queue_streaming[0].store(false, Ordering::SeqCst);
    dev.queue_streaming[1].store(false, Ordering::SeqCst);
    crate::video::video0_stop_streaming(dev);
    crate::video::video_stop_streaming(dev);

    if let Some(shared) = dev
        .video_shared_dma
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take()
    {
        crate::dmamap::dma_free_coherent(dev, GC570D_DMA_FRAME_SIZE as usize, shared);
    }
}

/// Start both HDMI audio capture streams when enabled in `gc570d_cfg`.
pub fn start_user_audio_streams(dev: &Arc<Gc570dDev>) {
    if !cfg().enable_audio {
        return;
    }
    let r0 = crate::audio::audio0_start(dev);
    if r0 != 0 {
        dev_warn(
            dev.dev_name(),
            &format!("Audio channel 0 start failed: {}", r0),
        );
    }
    let r1 = crate::audio::audio_start(dev);
    if r1 != 0 {
        dev_warn(
            dev.dev_name(),
            &format!("Audio channel 1 start failed: {}", r1),
        );
    }
}

/// Stop both HDMI audio capture streams.
pub fn stop_user_audio_streams(dev: &Gc570dDev) {
    crate::audio::audio0_stop(dev);
    crate::audio::audio_stop(dev);
}

struct LoopbackSlot {
    out: V4l2Out,
    last_seq: u64,
    scratch: Vec<u8>,
}

struct V4l2LoopbackPump {
    slots: [Option<LoopbackSlot>; 2],
}

impl V4l2LoopbackPump {
    fn open(opts: &Gc570dOptions) -> Self {
        let mut slots: [Option<LoopbackSlot>; 2] = [None, None];
        for (idx, path_opt) in opts.v4l2.iter().enumerate() {
            if let Some(path) = path_opt.as_deref().filter(|s| !s.is_empty()) {
                let mut out = V4l2Out::default();
                let rc = out.open(path);
                if rc == 0 {
                    slots[idx] = Some(LoopbackSlot {
                        out,
                        last_seq: 0,
                        scratch: Vec::new(),
                    });
                } else {
                    log_msg(
                        "WARN",
                        None,
                        &format!("V4L2 loopback '{}' unavailable: {}", path, rc),
                    );
                }
            }
        }
        V4l2LoopbackPump { slots }
    }

    fn tick(&mut self, dev: &Gc570dDev, active_port: usize) {
        for (idx, slot_opt) in self.slots.iter_mut().enumerate() {
            let Some(slot) = slot_opt.as_mut() else {
                continue;
            };
            let port = if idx == 0 { active_port.min(1) } else { 1 };
            let (w, h, len) = {
                let latest = dev.video_latest[port]
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                if latest.seq == slot.last_seq || latest.width == 0 || latest.height == 0 {
                    continue;
                }
                let frame_bytes = (latest.width as usize) * (latest.height as usize) * 2;
                if frame_bytes == 0 || latest.data.len() < frame_bytes {
                    continue;
                }
                slot.scratch.resize(frame_bytes, 0);
                slot.scratch.copy_from_slice(&latest.data[..frame_bytes]);
                slot.last_seq = latest.seq;
                (latest.width, latest.height, frame_bytes)
            };
            // SAFETY: `slot.scratch` holds `len == w * h * 2` valid bytes.
            unsafe {
                slot.out.write(slot.scratch.as_ptr(), len, w, h);
            }
        }
    }

    fn close(&mut self) {
        for slot in self.slots.iter_mut().flatten() {
            slot.out.close();
        }
    }
}

/* ------------------------------------------------------------------ */
/* Health watchdog (gc570d-userspace.c:2745-2885)                      */
/* ------------------------------------------------------------------ */

const HEALTH_GRACE_NS: u64 = 15 * NSEC_PER_SEC;
const HEALTH_STALL_NS: u64 = 5 * NSEC_PER_SEC;
const HEALTH_RETRY_NS: u64 = 60 * NSEC_PER_SEC;
const HEALTH_DECAY_NS: u64 = 10 * 60 * NSEC_PER_SEC;
const HEALTH_MAX_TRIES: u32 = 3;

#[derive(Default)]
struct HealthInput {
    last_irq: u64,
    stall_since_ns: u64,
}

impl HealthInput {
    fn stalled(&mut self, counter: u64, active: bool, now_ns: u64) -> bool {
        if !active {
            self.last_irq = counter;
            self.stall_since_ns = 0;
            return false;
        }
        if counter != self.last_irq {
            self.last_irq = counter;
            self.stall_since_ns = 0;
            return false;
        }
        if self.stall_since_ns == 0 {
            self.stall_since_ns = now_ns;
            return false;
        }
        now_ns.saturating_sub(self.stall_since_ns) >= HEALTH_STALL_NS
    }
}

/// Capture-pipeline stall detector (`gc570d_health`).
#[derive(Default)]
pub struct HealthWatchdog {
    hdmi1: HealthInput,
    hdmi2: HealthInput,
    last_attempt_ns: u64,
    arm_at_ns: u64,
    attempts: u32,
}

impl HealthWatchdog {
    pub fn arm(&mut self, dev: &Gc570dDev, now_ns: u64) {
        self.hdmi1 = HealthInput::default();
        self.hdmi2 = HealthInput::default();
        self.arm_at_ns = now_ns + HEALTH_GRACE_NS;
        self.hdmi1.last_irq = dev.irq_dma0.load(Ordering::SeqCst) as u64;
        self.hdmi2.last_irq = dev.irq_dma1.load(Ordering::SeqCst) as u64;
    }

    pub fn tick(&mut self, dev: &Gc570dDev, now_ns: u64) -> bool {
        if dev.removing.load(Ordering::SeqCst) || dev.suspended.load(Ordering::SeqCst) {
            return false;
        }
        if now_ns < self.arm_at_ns {
            return false;
        }
        let dma0 = dev.irq_dma0.load(Ordering::SeqCst) as u64;
        let dma1 = dev.irq_dma1.load(Ordering::SeqCst) as u64;

        let hdmi1_active = dev.video0_streaming.load(Ordering::SeqCst)
            && dev.video0_dma_active.load(Ordering::SeqCst)
            && !dev.video0_no_signal.load(Ordering::SeqCst);
        let hdmi2_buffers = !dev
            .video_qlock
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_empty();
        let hdmi2_active = dev.video_streaming.load(Ordering::SeqCst)
            && dev.video_dma_active.load(Ordering::SeqCst)
            && !dev.video_no_signal.load(Ordering::SeqCst)
            && hdmi2_buffers;

        let hdmi1_stalled = self.hdmi1.stalled(dma0, hdmi1_active, now_ns);
        let hdmi2_stalled = self.hdmi2.stalled(dma1, hdmi2_active, now_ns);

        if !hdmi1_stalled && !hdmi2_stalled {
            if self.attempts > 0
                && self.last_attempt_ns != 0
                && now_ns.saturating_sub(self.last_attempt_ns) >= HEALTH_DECAY_NS
            {
                self.attempts = 0;
            }
            return false;
        }

        if self.attempts >= HEALTH_MAX_TRIES {
            if self.attempts == HEALTH_MAX_TRIES {
                dev_err(
                    dev.dev_name(),
                    &format!(
                        "capture pipeline still stalled after {} automatic recoveries; restart the daemon",
                        self.attempts
                    ),
                );
                self.attempts += 1;
            }
            return false;
        }

        if self.last_attempt_ns != 0
            && now_ns.saturating_sub(self.last_attempt_ns) < HEALTH_RETRY_NS
        {
            return false;
        }

        dev_warn(
            dev.dev_name(),
            &format!(
                "capture pipeline stalled on HDMI IN {}{}; re-initializing (irq_dma0={} irq_dma1={})",
                if hdmi1_stalled { "1" } else { "" },
                if hdmi2_stalled {
                    if hdmi1_stalled { "+2" } else { "2" }
                } else {
                    ""
                },
                dma0,
                dma1
            ),
        );
        self.hdmi1.stall_since_ns = 0;
        self.hdmi2.stall_since_ns = 0;
        self.last_attempt_ns = now_ns;
        self.attempts += 1;
        true
    }
}

/* ------------------------------------------------------------------ */
/* Slice 4 extension hooks & daemon main loop                          */
/* ------------------------------------------------------------------ */

/// Extension hooks for Slice 4 (`everlive.rs` presentation & `jsonrpc.rs` IPC).
pub trait UserspaceHooks {
    fn on_start(
        &mut self,
        _dev: &Arc<Gc570dDev>,
        _opts: &Gc570dOptions,
        _res: &ResolvedResources,
    ) -> i32 {
        0
    }
    fn on_tick(&mut self, _dev: &Arc<Gc570dDev>) -> bool {
        false
    }
    fn on_stop(&mut self, _dev: &Arc<Gc570dDev>) {}
}

/// Default headless hooks used when callers want pure headless without IPC/SDL.
pub struct HeadlessHooks;

impl UserspaceHooks for HeadlessHooks {}

/// Full runtime hooks wiring `EverliveFrontend` (SDL2/X11/FrameGen/OSD) and
/// `JsonRpcServer` (`everlive-gc570d.sock` / `--ipc-socket`) into the daemon loop.
#[derive(Default)]
pub struct FullRuntimeHooks {
    state: Option<Arc<crate::everlive::EverliveState>>,
    frontend: Option<crate::everlive::EverliveFrontend>,
    rpc: Option<crate::jsonrpc::JsonRpcServer>,
}

impl UserspaceHooks for FullRuntimeHooks {
    fn on_start(
        &mut self,
        dev: &Arc<Gc570dDev>,
        opts: &Gc570dOptions,
        res: &ResolvedResources,
    ) -> i32 {
        if let Some(led_spec) = opts.led.as_deref() {
            let _ = crate::led::led_apply_spec(dev, led_spec);
        }
        let state = crate::everlive::EverliveState::new(Arc::clone(dev), opts);
        let frontend = crate::everlive::EverliveFrontend::start(Arc::clone(&state), !opts.studio);
        if !opts.ipc_disabled {
            match crate::jsonrpc::JsonRpcServer::start(
                Arc::clone(dev),
                Arc::clone(&state),
                res.ipc_socket_path.as_deref(),
            ) {
                Ok(srv) => {
                    log_msg(
                        "INFO",
                        Some(&dev.pdev.bdf),
                        &format!("JSON-RPC control socket: {}", srv.socket_path()),
                    );
                    self.rpc = Some(srv);
                }
                Err(e) => {
                    log_msg(
                        "WARN",
                        Some(&dev.pdev.bdf),
                        &format!(
                            "JSON-RPC server unavailable ({}): {}",
                            res.ipc_socket_path.as_deref().unwrap_or("<default>"),
                            e
                        ),
                    );
                }
            }
        }
        self.state = Some(state);
        self.frontend = Some(frontend);
        0
    }

    fn on_tick(&mut self, _dev: &Arc<Gc570dDev>) -> bool {
        if let Some(st) = &self.state {
            return st.quit_requested();
        }
        false
    }

    fn on_stop(&mut self, _dev: &Arc<Gc570dDev>) {
        if let Some(mut rpc) = self.rpc.take() {
            rpc.stop();
        }
        if let Some(mut fe) = self.frontend.take() {
            fe.stop();
        }
        self.state = None;
    }
}

static SIGNAL_QUIT: AtomicBool = AtomicBool::new(false);

extern "C" fn on_signal(_sig: libc::c_int) {
    SIGNAL_QUIT.store(true, Ordering::SeqCst);
}

fn install_signal_handlers() {
    SIGNAL_QUIT.store(false, Ordering::SeqCst);
    // SAFETY: valid signal handler and SIG_IGN dispositions.
    unsafe {
        libc::signal(libc::SIGINT, on_signal as *const () as libc::sighandler_t);
        libc::signal(libc::SIGTERM, on_signal as *const () as libc::sighandler_t);
        libc::signal(libc::SIGPIPE, libc::SIG_IGN);
    }
}

fn teardown_dev_hardware(dev: &Arc<Gc570dDev>) {
    dev.removing.store(true, Ordering::SeqCst);
    dev.quit.store(true, Ordering::SeqCst);
    crate::led::led_shutdown_dev(dev);
    crate::audio::audio_tap_shutdown(dev);
    stop_user_audio_streams(dev);
    stop_user_video_streams(dev);
    crate::splitter::windows_state_pump_stop(dev);
    free_irq(dev);
    crate::dmamap::dma_cache_drain(dev);
    *dev.framestore.lock().unwrap_or_else(|e| e.into_inner()) = None;
}

/// Run the GC570D userspace engine with `opts` and `hooks`.
pub fn run_with_hooks(opts: Gc570dOptions, hooks: &mut dyn UserspaceHooks) -> i32 {
    everlive_core::log::log_init();
    install_signal_handlers();
    load_config(None);

    let quit_flag = Arc::new(AtomicBool::new(false));
    let (pdev, mmio, holder) =
        match vfio_open_gc570d(opts.requested_bdf.as_deref(), Arc::clone(&quit_flag)) {
            Ok(v) => v,
            Err(e) => {
                log_msg("ERR ", None, &format!("VFIO initialization failed: {}", e));
                return 1;
            }
        };

    let bdf = pdev.bdf.clone();
    let res = resolve_resources_from_env(&opts, Some(&bdf));

    pci_enable_device_vfio(&pdev.vfio);
    let bar0_len = pdev.vfio.bar0_size as u64;
    let mut dev_inner = Gc570dDev::new(pdev, Box::new(mmio), bar0_len);
    if pci_alloc_irq_vectors(&mut dev_inner) < 0 {
        dev_inner.pdev.vfio.cleanup();
        return 1;
    }

    let c = cfg();
    dev_inner
        .video_width
        .store(c.width as u32, Ordering::SeqCst);
    dev_inner
        .video_height
        .store(c.height as u32, Ordering::SeqCst);
    dev_inner
        .video_frame_interval
        .store(166666, Ordering::SeqCst);
    dev_inner
        .video0_width
        .store(c.width as u32, Ordering::SeqCst);
    dev_inner
        .video0_height
        .store(c.height as u32, Ordering::SeqCst);
    dev_inner
        .video0_frame_interval
        .store(166666, Ordering::SeqCst);
    dev_inner
        .auto_hdmi1
        .store(!opts.no_auto_hdmi1, Ordering::SeqCst);
    dev_inner.copy_edid.store(opts.copy_edid, Ordering::SeqCst);
    dev_inner
        .hdmi1_hotplug_policy
        .store(opts.edid_policy, Ordering::SeqCst);
    crate::audio::audio_set_active_port(&dev_inner, opts.port);
    crate::audio::audio_set_volume(&dev_inner, opts.volume_pct);

    let dev = Arc::new(dev_inner);
    if request_irq(&dev) != 0 {
        log_msg("ERR ", Some(&bdf), "failed to start VFIO IRQ thread");
        if let Ok(mut d) = Arc::try_unwrap(dev) {
            pci_free_irq_vectors(&mut d);
            d.pdev.vfio.cleanup();
        }
        return 1;
    }
    crate::dev::disable_irq(&dev);

    if hdmi2_base_init(&dev) != 0 {
        log_msg("ERR ", Some(&bdf), "HDMI IN 2 base initialization failed");
        free_irq(&dev);
        if let Ok(mut d) = Arc::try_unwrap(dev) {
            pci_free_irq_vectors(&mut d);
            d.pdev.vfio.cleanup();
        }
        return 1;
    }

    let mut auto_thread = if dev.auto_hdmi1.load(Ordering::SeqCst) {
        spawn_hdmi1_auto_thread(&dev)
    } else {
        None
    };

    let fs_cfg = FrameStoreConfig {
        name: &res.shm_name,
        pci_bdf: Some(bdf.as_str()),
        port_count: 2,
        slot_count: 3,
        frame_stride: GC570D_DMA_FRAME_SIZE,
    };
    if let Some(fs) = FrameStore::create(&fs_cfg) {
        log_msg(
            "INFO",
            Some(&bdf),
            &format!("Virtual-camera frame store: /dev/shm{}", res.shm_name),
        );
        fs.set_geometry(0, c.width as u32, c.height as u32);
        fs.set_geometry(1, GC570D_WIDTH, GC570D_HEIGHT);
        *dev.framestore.lock().unwrap_or_else(|e| e.into_inner()) = Some(fs);
    } else {
        log_msg(
            "WARN",
            Some(&bdf),
            "Virtual-camera frame store unavailable; continuing without it",
        );
    }

    let r = start_user_video_streams(&dev);
    if r != 0 {
        log_msg(
            "WARN",
            Some(&bdf),
            &format!("Failed to start userspace video streams: {}", r),
        );
    }
    start_user_audio_streams(&dev);

    if opts.audio_tap.is_some() {
        let tap_rc = crate::audio::audio_tap_init(
            &dev,
            if opts.audio_tap_use_default {
                Some(bdf.as_str())
            } else {
                None
            },
        );
        if tap_rc != 0 {
            log_msg(
                "WARN",
                Some(&bdf),
                &format!("Audio tap '{}' unavailable: {}", res.audio_tap, tap_rc),
            );
        }
    }

    let mut loopback = V4l2LoopbackPump::open(&opts);
    if hooks.on_start(&dev, &opts, &res) != 0 {
        log_msg("ERR ", Some(&bdf), "Frontend/IPC hook startup failed");
    }

    let mut health = HealthWatchdog::default();
    health.arm(&dev, ktime_get_ns());
    let mut last_watchdog_ns = ktime_get_ns();

    while !SIGNAL_QUIT.load(Ordering::SeqCst)
        && !quit_flag.load(Ordering::SeqCst)
        && !dev.quit.load(Ordering::SeqCst)
    {
        if hooks.on_tick(&dev) {
            break;
        }
        loopback.tick(&dev, crate::audio::audio_active_port(&dev));

        let now_ns = ktime_get_ns();
        if now_ns.saturating_sub(last_watchdog_ns) >= NSEC_PER_SEC {
            last_watchdog_ns = now_ns;
            if health.tick(&dev, now_ns) {
                log_msg(
                    "WARN",
                    Some(&bdf),
                    "Health watchdog triggered reinit notice",
                );
            }
        }
        msleep(16);
    }

    log_msg("INFO", Some(&bdf), "Shutting down userspace driver...");
    hooks.on_stop(&dev);
    loopback.close();
    if let Some(t) = auto_thread.take() {
        dev.removing.store(true, Ordering::SeqCst);
        t.stop();
    }
    teardown_dev_hardware(&dev);

    match Arc::try_unwrap(dev) {
        Ok(mut d) => {
            pci_free_irq_vectors(&mut d);
            d.pdev.vfio.cleanup();
        }
        Err(_) => {
            log_msg(
                "WARN",
                Some(&bdf),
                "Device Arc still referenced at teardown; skipping inline VFIO cleanup",
            );
        }
    }

    if let Some(h) = holder {
        if h.pending() {
            let _ = h.release();
        } else {
            h.stop();
        }
    }

    0
}

/// Binary entrypoint for `opengc570d-userd`.
pub fn main_entry() -> i32 {
    let raw_args: Vec<String> = std::env::args().collect();
    let prog = raw_args
        .first()
        .map(|s| s.as_str())
        .unwrap_or("opengc570d-userd");
    let str_args: Vec<&str> = raw_args.iter().skip(1).map(|s| s.as_str()).collect();

    match parse_args(&str_args) {
        Ok(CliAction::Help) => {
            print_usage(prog);
            0
        }
        Ok(CliAction::Version) => {
            everlive_core::version::print_version(
                "opengc570d-userd",
                "gc570d",
                EVERLIVE_VERSION_STRING,
                "",
            );
            0
        }
        Ok(CliAction::Run(opts)) => run_with_hooks(*opts, &mut FullRuntimeHooks::default()),
        Err(msg) => {
            eprintln!("[gc570d ERR ] {}", msg);
            1
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mmio::MockMmio;
    use everlive_core::framegen::{EVERLIVE_FG_30_TO_60, EVERLIVE_FG_60_TO_120, EVERLIVE_FG_OFF};

    #[test]
    fn parse_defaults_help_and_version() {
        let Ok(CliAction::Run(opts)) = parse_args(&[]) else {
            panic!("expected Run");
        };
        assert_eq!(*opts, Gc570dOptions::default());
        assert_eq!(parse_args(&["--help"]), Ok(CliAction::Help));
        assert_eq!(parse_args(&["-h"]), Ok(CliAction::Help));
        assert_eq!(parse_args(&["--version"]), Ok(CliAction::Version));
        assert_eq!(parse_args(&["-V"]), Ok(CliAction::Version));
    }

    #[test]
    fn parse_full_cli_flags_and_aliases() {
        let Ok(CliAction::Run(opts)) = parse_args(&[
            "0000:03:00.0",
            "--sdl",
            "--parent-winid",
            "0x1a00042",
            "--ipc-socket",
            "/tmp/test.sock",
            "--fullscreen",
            "--vsync",
            "--aspect",
            "16:9",
            "--scale",
            "integer",
            "--no-osd",
            "--osd-position",
            "bottom",
            "--input",
            "2",
            "--edid-policy=renegotiate",
            "--copy-edid",
            "--no-auto-hdmi1",
            "--v4l2-out",
            "/dev/video10",
            "--v4l2-2=/dev/video11",
            "--volume",
            "0.75",
            "--audio-tap",
            "custom_tap",
            "--shm-name",
            "/custom_shm",
            "--pip",
            "--title",
            "Custom Title",
        ]) else {
            panic!("expected Run");
        };

        assert_eq!(opts.requested_bdf.as_deref(), Some("0000:03:00.0"));
        assert!(!opts.headless);
        assert_eq!(opts.parent_winid, Some(0x01a0_0042));
        assert_eq!(opts.ipc_socket.as_deref(), Some("/tmp/test.sock"));
        assert!(opts.fullscreen);
        assert!(opts.vsync);
        assert_eq!(opts.aspect, "16:9");
        assert_eq!(opts.scale, "integer");
        assert!(!opts.osd);
        assert_eq!(opts.osd_pos, "bottom");
        assert_eq!(opts.port, 1);
        assert_eq!(opts.edid_policy, GC570D_HOTPLUG_RENEGOTIATE);
        assert!(opts.copy_edid);
        assert!(opts.no_auto_hdmi1);
        assert_eq!(opts.v4l2[0].as_deref(), Some("/dev/video10"));
        assert_eq!(opts.v4l2[1].as_deref(), Some("/dev/video11"));
        assert_eq!(opts.volume_pct, 75);
        assert_eq!(opts.audio_tap.as_deref(), Some("custom_tap"));
        assert!(!opts.audio_tap_use_default);
        assert_eq!(opts.shm_name.as_deref(), Some("/custom_shm"));
        assert!(opts.pip);
        assert_eq!(opts.title, "Custom Title");

        // Headless forces vsync=false and studio hides OSD.
        let Ok(CliAction::Run(studio_opts)) = parse_args(&["--sdl", "--vsync", "--studio"]) else {
            panic!("expected Run");
        };
        assert!(studio_opts.headless);
        assert!(studio_opts.studio);
        assert!(!studio_opts.vsync);
        assert!(!studio_opts.osd);

        // Default --audio-tap followed by PCI BDF does not consume BDF as tap name.
        let Ok(CliAction::Run(tap_opts)) = parse_args(&["--audio-tap", "0000:01:00.0"]) else {
            panic!("expected Run");
        };
        assert_eq!(tap_opts.audio_tap.as_deref(), Some(AUDIO_TAP_DEFAULT));
        assert!(tap_opts.audio_tap_use_default);
        assert_eq!(tap_opts.requested_bdf.as_deref(), Some("0000:01:00.0"));
    }

    #[test]
    fn parse_framegen_combinations() {
        let Ok(CliAction::Run(opts)) = parse_args(&[
            "--framegen",
            "60to120",
            "--fg-mult",
            "4",
            "--fg-backend",
            "native",
            "--fg-dedup",
            "--fg-flow-scale",
            "0.75",
            "--fg-perf",
            "--no-fg-low-latency",
        ]) else {
            panic!("expected Run");
        };
        assert_eq!(opts.fg.mode, EVERLIVE_FG_30_TO_60);
        assert_eq!(opts.fg.multiplier, 4);
        assert!(opts.fg.native_backend);
        assert!(opts.fg_dedup);
        assert!((opts.fg.flow_scale - 0.75).abs() < 1e-6);
        assert!(opts.fg.perf_mode);
        assert!(!opts.fg.low_latency);

        // Multiplier and flow-scale clamping, plus equals-form flags.
        let Ok(CliAction::Run(clamped)) = parse_args(&[
            "--framegen=3x",
            "--fg-mult=9",
            "--fg-backend=lsfg",
            "--fg-flow-scale=0.10",
            "--no-fg-perf",
            "--fg-low-latency",
        ]) else {
            panic!("expected Run");
        };
        assert_eq!(clamped.fg.mode, EVERLIVE_FG_60_TO_120);
        assert_eq!(clamped.fg.multiplier, 4);
        assert!(!clamped.fg.native_backend);
        assert!((clamped.fg.flow_scale - 0.5).abs() < 1e-6);
        assert!(!clamped.fg.perf_mode);
        assert!(clamped.fg.low_latency);

        let Ok(CliAction::Run(off_opts)) = parse_args(&["--framegen", "off"]) else {
            panic!("expected Run");
        };
        assert_eq!(off_opts.fg.mode, EVERLIVE_FG_OFF);
    }

    #[test]
    fn parse_hub_parity_flags_and_unknown_flag_tolerance() {
        let Ok(CliAction::Run(opts)) = parse_args(&[
            "--led",
            "wave",
            "--edid",
            "copy",
            "--parent-winid",
            "44040193",
            "--no-hdr",
            "--hdr-exposure",
            "0.5",
            "--audio-channels",
            "auto",
            "--user",
            "zelda",
            "--some-future-flag",
        ]) else {
            panic!("expected Run");
        };
        assert_eq!(opts.requested_bdf, None);
        assert_eq!(opts.led.as_deref(), Some("wave"));
        assert_eq!(opts.edid.as_deref(), Some("copy"));
        assert!(opts.copy_edid);
        assert_eq!(opts.parent_winid, Some(44_040_193));
        assert!(!opts.headless);

        let Ok(CliAction::Run(eq_opts)) = parse_args(&[
            "0000:03:00.0",
            "--led=#00ccff",
            "--edid=default",
            "--parent-winid=0x2a00001",
            "--hdr-exposure=1.0",
            "--audio-channels=stereo",
            "--user=alice",
        ]) else {
            panic!("expected Run");
        };
        assert_eq!(eq_opts.requested_bdf.as_deref(), Some("0000:03:00.0"));
        assert_eq!(eq_opts.led.as_deref(), Some("#00ccff"));
        assert_eq!(eq_opts.edid.as_deref(), Some("default"));
        assert!(!eq_opts.copy_edid);
        assert_eq!(eq_opts.parent_winid, Some(0x02a0_0001));
    }

    #[test]
    fn parse_invalid_flags_return_errors() {
        assert!(parse_args(&["--unknown-flag"]).is_ok());
        assert!(parse_args(&["--led"]).is_err());
        assert!(parse_args(&["--edid"]).is_err());
        assert!(parse_args(&["--hdr-exposure"]).is_err());
        assert!(parse_args(&["--audio-channels"]).is_err());
        assert!(parse_args(&["--user"]).is_err());
        assert!(parse_args(&["--ipc-socket"]).is_err());
        assert!(parse_args(&["--parent-winid"]).is_err());
        assert!(parse_args(&["--parent-winid", "not_a_num"]).is_err());
        assert!(parse_args(&["--shm-name"]).is_err());
        assert!(parse_args(&["--framegen", "bogus"]).is_err());
        assert!(parse_args(&["--fg-mult", "abc"]).is_err());
        assert!(parse_args(&["--fg-backend", "vulkan"]).is_err());
        assert!(parse_args(&["--fg-flow-scale", "nan"]).is_err());
        assert!(parse_args(&["--edid-policy", "invalid"]).is_err());
        assert!(parse_args(&["--input", "3"]).is_err());
        assert!(parse_args(&["--osd-position", "left"]).is_err());
        assert!(parse_args(&["--aspect", "21:9"]).is_err());
        assert!(parse_args(&["--scale", "nearest"]).is_err());
    }

    #[test]
    fn resolve_resources_single_and_multi_card_bdf() {
        use std::os::unix::fs::PermissionsExt;

        struct RuntimeDirGuard {
            prev: Option<std::ffi::OsString>,
            dir: std::path::PathBuf,
        }
        impl Drop for RuntimeDirGuard {
            fn drop(&mut self) {
                match &self.prev {
                    Some(v) => std::env::set_var("XDG_RUNTIME_DIR", v),
                    None => std::env::remove_var("XDG_RUNTIME_DIR"),
                }
                let _ = std::fs::remove_dir_all(&self.dir);
            }
        }

        let dir = std::env::temp_dir().join(format!("everlive-gc570d-rt-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).unwrap();
        let _guard = RuntimeDirGuard {
            prev: std::env::var_os("XDG_RUNTIME_DIR"),
            dir: dir.clone(),
        };
        std::env::set_var("XDG_RUNTIME_DIR", &dir);

        let opts = Gc570dOptions::default();

        // Single-card (non-isolated).
        let single = resolve_resources(&opts, Some("0000:01:00.0"), false);
        assert_eq!(single.shm_name, "/gc570d_v4l2_shm");
        assert_eq!(single.audio_nodes[0], "gc570d_hdmi1_audio");
        assert_eq!(single.audio_nodes[1], "gc570d_hdmi2_audio");
        assert_eq!(single.audio_tap, AUDIO_TAP_DEFAULT);
        assert_eq!(single.handoff_card_id, "0000:01:00.0");
        assert!(single
            .ipc_socket_path
            .as_deref()
            .unwrap_or("")
            .ends_with("/everlive-gc570d.sock"));

        // Multi-card isolated by BDF.
        let multi = resolve_resources(&opts, Some("0000:01:00.0"), true);
        assert_eq!(multi.shm_name, "/gc570d-01-00-0_v4l2_shm");
        assert_eq!(multi.audio_nodes[0], "gc570d-01-00-0-hdmi1-audio");
        assert_eq!(multi.audio_nodes[1], "gc570d-01-00-0-hdmi2-audio");
        assert_eq!(multi.audio_tap, "everlive-gc570d-01-00-0-audio");
        assert!(multi
            .ipc_socket_path
            .as_deref()
            .unwrap_or("")
            .ends_with("/everlive-gc570d-01-00-0.sock"));

        // Explicit CLI overrides win.
        let mut custom = Gc570dOptions {
            shm_name: Some("/my_shm".to_string()),
            ipc_socket: Some("/tmp/my.sock".to_string()),
            audio_tap: Some("my_tap".to_string()),
            audio_tap_use_default: false,
            ..Default::default()
        };
        let resolved = resolve_resources(&custom, Some("0000:01:00.0"), true);
        assert_eq!(resolved.shm_name, "/my_shm");
        assert_eq!(resolved.ipc_socket_path.as_deref(), Some("/tmp/my.sock"));
        assert_eq!(resolved.audio_tap, "my_tap");

        // --no-ipc disables socket path.
        custom.ipc_disabled = true;
        let no_ipc = resolve_resources(&custom, Some("0000:01:00.0"), false);
        assert_eq!(no_ipc.ipc_socket_path, None);
    }

    #[test]
    fn health_watchdog_grace_stall_and_cap() {
        let mock = Box::new(MockMmio::new(0x1000));
        let dev = Gc570dDev::new(
            PciDev {
                bdf: "0000:01:00.0".to_string(),
                vfio: VfioContext::new(),
                irq_event_valid: AtomicBool::new(false),
                resource0_flags: 0,
            },
            mock,
            0x1000,
        );
        dev.video0_streaming.store(true, Ordering::SeqCst);
        dev.video0_dma_active.store(true, Ordering::SeqCst);
        dev.video0_no_signal.store(false, Ordering::SeqCst);

        let mut wd = HealthWatchdog::default();
        let t0 = 100 * NSEC_PER_SEC;
        wd.arm(&dev, t0);

        // Inside 15s grace period: never triggers.
        assert!(!wd.tick(&dev, t0 + 10 * NSEC_PER_SEC));
        // First tick after grace sets stall_since_ns.
        assert!(!wd.tick(&dev, t0 + 16 * NSEC_PER_SEC));
        // Advancing irq_dma0 clears stall timer.
        dev.irq_dma0.fetch_add(1, Ordering::SeqCst);
        assert!(!wd.tick(&dev, t0 + 22 * NSEC_PER_SEC));
        // Stalled for >= 5s -> triggers attempt 1.
        assert!(!wd.tick(&dev, t0 + 23 * NSEC_PER_SEC));
        assert!(wd.tick(&dev, t0 + 28 * NSEC_PER_SEC));
        // Cooldown (60s) suppresses immediate retry.
        assert!(!wd.tick(&dev, t0 + 40 * NSEC_PER_SEC));
    }
}
