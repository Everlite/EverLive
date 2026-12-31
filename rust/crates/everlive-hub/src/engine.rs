// SPDX-License-Identifier: GPL-2.0-only
//! Engine launcher / process manager, ported from
//! `tools/everlive/viewer_engine_launch.py` (`_start_vfio`) and
//! `viewer_settings.py` (`_proc_running`, `_stop_vfio_daemon`,
//! `_vfio_streamer_running`, `_raise_memlock_limit`, `led_hex_for_mode`
//! from `viewer_audio.py`).
//!
//! The constructed command line is byte-identical to the Python Hub so the
//! Rust Hub drives the exact same C or Rust streamer binaries with the same
//! flags during the transition.

use std::io::Write;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use crate::settings::Settings;

/// Append one diagnostic line to the Hub log (~/.config/everlive/hub.log).
/// Launch/spawn/exit diagnostics land here so a failed engine start can be
/// diagnosed without a terminal attached.
pub fn hub_log(msg: &str) {
    let dir = crate::settings::config_dir();
    if std::fs::create_dir_all(&dir).is_err() {
        return;
    }
    let path = dir.join("hub.log");
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
    {
        let stamp = {
            // SAFETY: localtime_r with valid pointers; null-checked.
            unsafe {
                let now = libc::time(std::ptr::null_mut());
                let mut tm: libc::tm = std::mem::zeroed();
                if libc::localtime_r(&now, &mut tm).is_null() {
                    String::new()
                } else {
                    format!("{:02}:{:02}:{:02}", tm.tm_hour, tm.tm_min, tm.tm_sec)
                }
            }
        };
        let _ = writeln!(f, "[{}] {}", stamp, msg);
    }
}

/// All PIDs whose /proc/<pid>/comm starts with `name_prefix` and that are
/// owned by this user (same matching rules as proc_running).
pub fn find_pids(name_prefix: &str) -> Vec<i32> {
    let uid = unsafe { libc::getuid() };
    let mut out = Vec::new();
    let Ok(entries) = std::fs::read_dir("/proc") else {
        return out;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(pid_str) = name.to_str() else {
            continue;
        };
        if !pid_str.bytes().all(|b| b.is_ascii_digit()) {
            continue;
        }
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        {
            use std::os::unix::fs::MetadataExt;
            if meta.uid() != uid {
                continue;
            }
        }
        let Ok(comm) = std::fs::read_to_string(entry.path().join("comm")) else {
            continue;
        };
        if comm.trim().starts_with(name_prefix) {
            if let Ok(pid) = pid_str.parse::<i32>() {
                out.push(pid);
            }
        }
    }
    out
}

/// LED mode index -> "#rrggbb" (viewer_audio.py LED_RGB_VALUES /
/// led_hex_for_mode). Modes 8/9 are the wave/rainbow animations handled
/// separately by the launcher.
pub fn led_hex_for_mode(mode: i64) -> String {
    let (r, g, b): (u8, u8, u8) = match mode {
        0 => (0, 0, 0),
        1 => (0, 0, 255),
        2 => (0, 255, 0),
        3 => (255, 0, 0),
        4 => (0, 204, 255),
        5 => (255, 0, 255),
        6 => (255, 255, 0),
        7 => (255, 255, 255),
        8 => (168, 85, 247),
        9 => (0, 204, 255),
        _ => (0, 204, 255),
    };
    format!("#{:02x}{:02x}{:02x}", r, g, b)
}

/// `_proc_running(name_prefix)`: match /proc/<pid>/comm (15-char truncated)
/// for processes owned by this user.
pub fn proc_running(name_prefix: &str) -> bool {
    let uid = unsafe { libc::getuid() };
    let Ok(entries) = std::fs::read_dir("/proc") else {
        return false;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(pid_str) = name.to_str() else {
            continue;
        };
        if !pid_str.bytes().all(|b| b.is_ascii_digit()) {
            continue;
        }
        // Only this user's processes count: an engine that belongs to
        // another user releases the card on request instead.
        let Ok(meta) = entry.metadata() else { continue };
        {
            use std::os::unix::fs::MetadataExt;
            if meta.uid() != uid {
                continue;
            }
        }
        let Ok(comm) = std::fs::read_to_string(entry.path().join("comm")) else {
            continue;
        };
        if comm.trim().starts_with(name_prefix) {
            return true;
        }
    }
    false
}

/// `_vfio_streamer_running()`: any known userspace streamer of this user.
pub fn vfio_streamer_running() -> bool {
    proc_running("gc573_user_stre")
        || proc_running("opengc570d-user")
        || proc_running("hws_user_stream")
}

/// Stop specific streamer PIDs with the verified-kill pattern:
/// SIGTERM to the pid and its process group (Hub-spawned streamers use
/// process_group(0), so pgid == pid), wait out the grace period polling
/// /proc, then SIGKILL whatever survived. Returns true when all are gone.
fn stop_streamer_pids(pids: &[i32], wait: Duration) -> bool {
    for &pid in pids {
        unsafe {
            // SAFETY: kill(2) with positive pids and standard signals;
            // pids come from find_pids (same-uid /proc scan, comm-matched).
            libc::kill(pid, libc::SIGTERM);
            libc::kill(-pid, libc::SIGTERM);
        }
    }
    let deadline = Instant::now() + wait;
    loop {
        let alive: Vec<i32> = pids
            .iter()
            .copied()
            .filter(|&pid| {
                unsafe {
                    // SAFETY: kill(2) with sig 0 only probes existence.
                    libc::kill(pid, 0) == 0
                }
            })
            .collect();
        if alive.is_empty() {
            return true;
        }
        if Instant::now() >= deadline {
            for &pid in &alive {
                unsafe {
                    // SAFETY: same as above; SIGKILL after the grace period.
                    libc::kill(pid, libc::SIGKILL);
                    libc::kill(-pid, libc::SIGKILL);
                }
            }
            std::thread::sleep(Duration::from_millis(200));
            return pids.iter().all(|&pid| unsafe { libc::kill(pid, 0) != 0 });
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// `_stop_vfio_daemon()`: release BAR0/VFIO before the streamer starts.
/// Like the Python original (systemctl --user stop, then pkill) but
/// VERIFIED: the daemon must actually be gone before the streamer launches,
/// otherwise the streamer fails to open the VFIO device and exits. After
/// the grace period the remaining PIDs get SIGKILL. Returns true when no
/// standby daemon is left running. All steps are logged to hub.log.
pub fn stop_vfio_daemon(wait: Duration) -> bool {
    let before = find_pids("everlive_userd");
    let before570d = find_pids("opengc570d-user");
    if !before.is_empty() || !before570d.is_empty() {
        hub_log(&format!(
            "stop_vfio_daemon: standby daemon running (everlive_userd pids {:?}, opengc570d pids {:?})",
            before, before570d
        ));
    }
    for args in [
        vec!["systemctl", "--user", "stop", "everlive.service"],
        vec!["systemctl", "--user", "stop", "everlive-userd"],
        vec!["pkill", "-x", "everlive_userd"],
        vec!["pkill", "-x", "opengc570d-userd"],
    ] {
        let status = Command::new(args[0])
            .args(&args[1..])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
        hub_log(&format!(
            "stop_vfio_daemon: {:?} -> {:?}",
            args,
            status.map(|s| s.code())
        ));
    }
    let deadline = Instant::now() + wait;
    while Instant::now() < deadline {
        if !proc_running("everlive_userd") && !proc_running("opengc570d-user") {
            hub_log("stop_vfio_daemon: daemon gone after SIGTERM/pkill");
            return true;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    // Escalate: SIGKILL whatever is still holding the card.
    let mut leftover = find_pids("everlive_userd");
    leftover.extend(find_pids("opengc570d-user"));
    if leftover.is_empty() {
        return true;
    }
    hub_log(&format!(
        "stop_vfio_daemon: daemon still alive after {:?}, sending SIGKILL to {:?}",
        wait, leftover
    ));
    for pid in &leftover {
        unsafe {
            // SAFETY: kill(2) with a positive pid of a process we found in
            // /proc owned by this user, standard signal.
            libc::kill(*pid, libc::SIGKILL);
        }
    }
    let deadline = Instant::now() + Duration::from_millis(500);
    while Instant::now() < deadline {
        if !proc_running("everlive_userd") && !proc_running("opengc570d-user") {
            return true;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let still = find_pids("everlive_userd");
    hub_log(&format!(
        "stop_vfio_daemon: FAILED to kill daemon, still running: {:?}",
        still
    ));
    still.is_empty()
}

/// `_raise_memlock_limit()`: raise the soft RLIMIT_MEMLOCK to the hard
/// limit (bounded fallback for systems without cap_ipc_lock).
pub fn raise_memlock_limit() {
    unsafe {
        // SAFETY: getrlimit/setrlimit are called with valid pointers to
        // plain-old-data rlimit structs; no invariants beyond that.
        let mut rl = libc::rlimit {
            rlim_cur: 0,
            rlim_max: 0,
        };
        if libc::getrlimit(libc::RLIMIT_MEMLOCK, &mut rl) == 0 && rl.rlim_cur != rl.rlim_max {
            rl.rlim_cur = rl.rlim_max;
            libc::setrlimit(libc::RLIMIT_MEMLOCK, &rl);
        }
    }
}

/// Everything the launcher needs to build one streamer command line.
/// Mirrors the keyword arguments of `_start_vfio`.
#[derive(Clone, Debug)]
pub struct LaunchOptions {
    pub fullscreen: bool,
    pub vsync: bool,
    pub streamer_mode: bool,
    pub v4l2_device: Option<String>,
    pub headless: bool,
    pub aspect: String,
    pub osd: bool,
    pub osd_pos: String,
    pub audio_tap: Option<String>,
    pub hdr: bool,
    pub hdr_exposure: f64,
    pub scale: String,
    pub volume: f64,
    pub framegen: String,
    pub fg_multiplier: i64,
    pub fg_backend: String,
    pub fg_dedup: bool,
    pub fg_flow_scale: f64,
    pub fg_perf_mode: bool,
    pub fg_low_latency: bool,
    pub parent_winid: u64,
    /// Per-card control socket passed as `--ipc-socket` so the engine
    /// binds the same path the Hub polls (multi-card isolation). None
    /// leaves the engine on its default everlive.sock.
    pub ipc_socket: Option<String>,
    /// Optional 1-based HDMI input port (`--port 1|2`, GC570D dual-input).
    pub port: Option<i64>,
    /// Optional EDID mode override (`--edid default|copy`, GC570D splitter).
    pub edid_override: Option<String>,
}

impl Default for LaunchOptions {
    fn default() -> Self {
        LaunchOptions {
            fullscreen: false,
            vsync: false,
            streamer_mode: false,
            v4l2_device: None,
            headless: false,
            aspect: "auto".into(),
            osd: true,
            osd_pos: "top".into(),
            audio_tap: None,
            hdr: true,
            hdr_exposure: 0.0,
            scale: "fit".into(),
            volume: 1.0,
            framegen: "off".into(),
            fg_multiplier: 2,
            fg_backend: "lsfg".into(),
            fg_dedup: false,
            fg_flow_scale: 1.0,
            fg_perf_mode: false,
            fg_low_latency: true,
            parent_winid: 0,
            ipc_socket: None,
            port: None,
            edid_override: None,
        }
    }
}

impl LaunchOptions {
    /// Build options from the persisted Hub settings (the values the
    /// Python Hub passes at launch time).
    pub fn from_settings(s: &Settings) -> Self {
        LaunchOptions {
            aspect: s.aspect_ratio.clone(),
            osd: s.osd_enabled,
            osd_pos: s.osd_position.clone(),
            hdr: s.hdr_tonemap,
            hdr_exposure: s.hdr_exposure,
            scale: s.scale_mode.clone(),
            framegen: s.framegen_mode.clone(),
            fg_multiplier: s.fg_multiplier,
            fg_backend: s.fg_backend.clone(),
            fg_dedup: s.fg_dedup,
            fg_flow_scale: s.fg_flow_scale,
            fg_perf_mode: s.fg_perf_mode,
            fg_low_latency: s.fg_low_latency,
            audio_tap: if s.audio_tap {
                Some("everlive_tap".to_string())
            } else {
                None
            },
            v4l2_device: if s.v4l2_loopback {
                Some("/dev/video10".to_string())
            } else {
                None
            },
            volume: s.volume.clamp(0.0, 1.5),
            ..LaunchOptions::default()
        }
    }
}

/// Build the streamer command line exactly like `_start_vfio`.
/// `streamer_bin` is the resolved engine binary; `pci_bdf` is appended as
/// the first positional argument when non-empty.
pub fn build_streamer_cmd(
    streamer_bin: &str,
    pci_bdf: &str,
    opts: &LaunchOptions,
    settings: &Settings,
) -> Vec<String> {
    let mut cmd: Vec<String> = vec![streamer_bin.to_string()];
    if streamer_bin.ends_with("everlive-display") {
        if let Some(sock) = &opts.ipc_socket {
            if !sock.is_empty() {
                cmd.extend(["--ipc-socket".into(), sock.clone()]);
            }
        }
        if opts.parent_winid != 0 {
            cmd.extend(["--parent-winid".into(), opts.parent_winid.to_string()]);
        }
        if opts.headless {
            cmd.push("--headless".into());
        }
        if opts.fullscreen {
            cmd.push("--fullscreen".into());
        }
        cmd.push(if opts.vsync { "--vsync" } else { "--no-vsync" }.into());
        if opts.streamer_mode {
            cmd.push("--streamer-mode".into());
        }
        cmd.extend([
            "--volume".into(),
            format!("{:.2}", opts.volume.clamp(0.0, 1.5)),
        ]);
        cmd.extend(["--hdr".into(), if opts.hdr { "auto" } else { "off" }.into()]);
        return cmd;
    }
    if !pci_bdf.is_empty() {
        cmd.push(pci_bdf.to_string());
    }

    // LED: keep the colour selected in the GUI (modes 8/9 are animations).
    match settings.led_mode {
        8 => cmd.extend(["--led".into(), "wave".into()]),
        9 => cmd.extend(["--led".into(), "rainbow".into()]),
        m if (0..=7).contains(&m) => cmd.extend(["--led".into(), led_hex_for_mode(m)]),
        _ => cmd.extend(["--led".into(), "#00ccff".into()]),
    }

    // EDID profile advertised to the console.
    if let Some(edid) = &opts.edid_override {
        if !edid.is_empty() {
            cmd.extend(["--edid".into(), edid.clone()]);
        }
    } else if settings.edid_profile == "custom" {
        if !settings.edid_custom_path.is_empty() && Path::new(&settings.edid_custom_path).is_file()
        {
            cmd.extend(["--edid".into(), settings.edid_custom_path.clone()]);
        } else {
            cmd.extend(["--edid".into(), "default".into()]);
        }
    } else if crate::settings::EDID_PROFILE_KEYS.contains(&settings.edid_profile.as_str()) {
        cmd.extend(["--edid".into(), settings.edid_profile.clone()]);
    } else {
        cmd.extend(["--edid".into(), "default".into()]);
    }

    if let Some(port) = opts.port {
        cmd.extend(["--port".into(), port.to_string()]);
    }

    let embed_wid = if opts.parent_winid != 0 && !opts.headless {
        opts.parent_winid
    } else {
        0
    };

    if !opts.headless {
        if embed_wid > 0 {
            cmd.extend(["--parent-winid".into(), embed_wid.to_string()]);
        } else if opts.fullscreen {
            cmd.push("--fullscreen".into());
        }
        cmd.push(if opts.vsync { "--vsync" } else { "--no-vsync" }.into());
        if opts.streamer_mode {
            cmd.push("--streamer-mode".into());
        } else {
            cmd.push(if opts.osd { "--osd" } else { "--no-osd" }.into());
        }
    }
    let osd_pos = crate::settings::normalize_osd_position(&opts.osd_pos);
    cmd.extend(["--osd-pos".into(), osd_pos.to_string()]);

    let aspect = if crate::settings::ASPECT_KEYS.contains(&opts.aspect.as_str()) {
        opts.aspect.as_str()
    } else {
        "auto"
    };
    if aspect != "auto" {
        cmd.extend(["--aspect".into(), aspect.to_string()]);
    }

    let scale = if crate::settings::SCALE_KEYS.contains(&opts.scale.as_str()) {
        opts.scale.as_str()
    } else {
        "fit"
    };
    cmd.extend(["--scale".into(), scale.to_string()]);
    cmd.extend(["--volume".into(), format!("{:.2}", opts.volume)]);

    let audio_channels =
        if crate::settings::AUDIO_CHANNEL_KEYS.contains(&settings.audio_channels.as_str()) {
            settings.audio_channels.as_str()
        } else {
            "auto"
        };
    cmd.extend(["--audio-channels".into(), audio_channels.to_string()]);

    // FrameGen. Aliases migrate like the Python launcher; flow/perf/
    // latency/backend flags are passed even in mode OFF so a later live
    // toggle starts from the Hub's saved values.
    let mut framegen = opts.framegen.clone();
    if !crate::settings::FRAMEGEN_KEYS.contains(&framegen.as_str()) {
        framegen = crate::settings::framegen_alias(&framegen);
    }
    if crate::settings::FRAMEGEN_KEYS.contains(&framegen.as_str()) && framegen != "off" {
        let mult = if framegen.as_bytes()[0].is_ascii_digit() {
            // "2x"/"3x"/"4x": the digit is the multiplier.
            framegen[..1].parse::<i64>().unwrap_or(2).clamp(2, 4)
        } else {
            opts.fg_multiplier.clamp(2, 4)
        };
        let cli_fg = if opts.fg_dedup { "30to60" } else { "60to120" };
        cmd.extend([
            "--framegen".into(),
            cli_fg.to_string(),
            "--fg-mult".into(),
            mult.to_string(),
        ]);
        if opts.fg_dedup {
            cmd.push("--fg-dedup".into());
        }
    }
    cmd.extend([
        "--fg-backend".into(),
        if opts.fg_backend.eq_ignore_ascii_case("native") {
            "native".to_string()
        } else {
            "lsfg".to_string()
        },
    ]);
    cmd.extend([
        "--fg-flow-scale".into(),
        format!("{:.2}", opts.fg_flow_scale.clamp(0.5, 1.0)),
    ]);
    cmd.push(if opts.fg_perf_mode {
        "--fg-perf".into()
    } else {
        "--no-fg-perf".into()
    });
    cmd.push(if opts.fg_low_latency {
        "--fg-low-latency".into()
    } else {
        "--no-fg-low-latency".into()
    });

    if let Some(dev) = &opts.v4l2_device {
        cmd.extend(["--v4l2".into(), dev.clone()]);
    }
    if let Some(tap) = &opts.audio_tap {
        cmd.extend(["--audio-tap".into(), tap.clone()]);
    }
    if !opts.hdr {
        cmd.push("--no-hdr".into());
    } else if opts.hdr_exposure.abs() >= 0.05 {
        cmd.extend(["--hdr-exposure".into(), format!("{:.1}", opts.hdr_exposure)]);
    }
    if opts.headless {
        cmd.push("--headless".into());
    }
    if let Some(sock) = &opts.ipc_socket {
        if !sock.is_empty() {
            cmd.extend(["--ipc-socket".into(), sock.clone()]);
        }
    }
    cmd
}

/// Every directory searched for an engine binary, in order. Mirrors the
/// Python Hub's `userd_bin()`/`engine_search_paths()` plus the Rust
/// workspace target dirs: EVERLIVE_HUB_ENGINE_DIR override -> directory of
/// the running hub executable (rust/target/{release,debug}) -> the C
/// source-tree engine dirs (tools/<engine>/) -> PATH -> /usr/local/bin,
/// /usr/bin.
pub fn engine_search_dirs(model_slug: &str) -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = Vec::new();
    if let Ok(dir) = std::env::var("EVERLIVE_HUB_ENGINE_DIR") {
        if !dir.is_empty() {
            dirs.push(PathBuf::from(dir));
        }
    }
    let in_appimage = std::env::current_exe()
        .ok()
        .map(|exe| {
            crate::onboarding::is_running_in_appimage(
                &exe,
                std::env::var("APPIMAGE").ok().as_deref(),
                std::env::var("APPDIR").ok().as_deref(),
            )
        })
        .unwrap_or(false);
    if in_appimage {
        // Prefer persistent setcap-enabled binaries installed by `everlive-ctl setup-system`
        // over ephemeral `/tmp/.mount_*` AppImage FUSE paths.
        dirs.push(PathBuf::from("/usr/local/lib/everlive"));
        dirs.push(PathBuf::from("/usr/lib/everlive"));
    }
    if let Ok(exe) = std::env::current_exe() {
        // rust/target/release/everlive-hub -> rust/target/release,
        // rust/target/debug; also walk up to the repo root for the C
        // source-tree engine dirs (tools/opengc573-userd etc.).
        let mut anc = exe.parent().map(|p| p.to_path_buf());
        let mut depth = 0;
        while let Some(dir) = anc {
            dirs.push(dir.clone());
            // C source-tree engine dir for this model, when the ancestor
            // looks like a repo root (has tools/).
            let tools = dir.join("tools");
            if tools.is_dir() {
                let engine_dir = match model_slug {
                    crate::theme::MODEL_GC573 => Some("opengc573-userd"),
                    crate::theme::MODEL_GC570D => Some("opengc570d-userd"),
                    crate::theme::MODEL_HWSUHD => Some("openhws-userd"),
                    crate::theme::MODEL_GC553G2 => Some("everlive-cam"),
                    _ => None,
                };
                if let Some(ed) = engine_dir {
                    dirs.push(tools.join(ed));
                    dirs.push(tools.join(ed).join("src"));
                }
            }
            anc = dir.parent().map(|p| p.to_path_buf());
            depth += 1;
            if depth > 6 {
                break;
            }
        }
    }
    if let Ok(path_var) = std::env::var("PATH") {
        for dir in path_var.split(':') {
            if !dir.is_empty() {
                dirs.push(PathBuf::from(dir));
            }
        }
    }
    if !in_appimage {
        dirs.push(PathBuf::from("/usr/local/lib/everlive"));
        dirs.push(PathBuf::from("/usr/lib/everlive"));
    }
    dirs.push(PathBuf::from("/usr/local/bin"));
    dirs.push(PathBuf::from("/usr/bin"));
    dirs
}

static ENGINE_BIN_CACHE: std::sync::Mutex<Option<std::collections::HashMap<String, PathBuf>>> =
    std::sync::Mutex::new(None);

/// Clear the cached engine binary map (called after `everlive-ctl setup-system`).
pub fn invalidate_engine_bin_cache() {
    let mut guard = ENGINE_BIN_CACHE.lock().unwrap_or_else(|e| e.into_inner());
    *guard = None;
}

/// Resolve the engine binary for a model, mirroring `userd_bin()`.
/// Logs every candidate tried to hub.log so a "not found" is diagnosable.
/// Results are cached per model: the header draws call this every frame,
/// and logging/statting on every call flooded hub.log at 60 fps.
pub fn resolve_engine_bin(model_slug: &str) -> PathBuf {
    {
        let mut guard = ENGINE_BIN_CACHE.lock().unwrap_or_else(|e| e.into_inner());
        let map = guard.get_or_insert_with(std::collections::HashMap::new);
        if let Some(p) = map.get(model_slug) {
            return p.clone();
        }
    }
    let resolved = resolve_engine_bin_uncached(model_slug);
    let mut guard = ENGINE_BIN_CACHE.lock().unwrap_or_else(|e| e.into_inner());
    guard
        .get_or_insert_with(std::collections::HashMap::new)
        .insert(model_slug.to_string(), resolved.clone());
    resolved
}

/// Resolve a shared library (`lib*-v4l2.so`, `libeverlive-cam-v4l2.so`, etc.)
/// across sibling `lib/`, `EVERLIVE_HUB_ENGINE_DIR/../lib`, and system paths.
pub fn resolve_sibling_lib(name: &str) -> Option<PathBuf> {
    let mut dirs: Vec<PathBuf> = Vec::new();
    if let Ok(dir) = std::env::var("EVERLIVE_HUB_ENGINE_DIR") {
        let p = PathBuf::from(dir);
        dirs.push(p.clone());
        if let Some(parent) = p.parent() {
            dirs.push(parent.join("lib"));
        }
    }
    let in_appimage = std::env::current_exe()
        .ok()
        .map(|exe| {
            crate::onboarding::is_running_in_appimage(
                &exe,
                std::env::var("APPIMAGE").ok().as_deref(),
                std::env::var("APPDIR").ok().as_deref(),
            )
        })
        .unwrap_or(false);
    if in_appimage {
        dirs.push(PathBuf::from("/usr/local/lib/everlive"));
        dirs.push(PathBuf::from("/usr/lib/everlive"));
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(d) = exe.parent() {
            dirs.push(d.to_path_buf());
            if let Some(parent) = d.parent() {
                dirs.push(parent.join("lib"));
            }
        }
    }
    if !in_appimage {
        dirs.push(PathBuf::from("/usr/local/lib/everlive"));
        dirs.push(PathBuf::from("/usr/lib/everlive"));
    }
    dirs.push(PathBuf::from("/usr/local/lib"));
    for d in dirs {
        let cand = d.join(name);
        if cand.is_file() {
            return Some(cand);
        }
    }
    None
}

fn resolve_engine_bin_uncached(model_slug: &str) -> PathBuf {
    let name = crate::theme::engine_bin_name(model_slug);
    for dir in engine_search_dirs(model_slug) {
        let candidate = dir.join(name);
        if candidate.is_file() {
            hub_log(&format!(
                "resolve_engine_bin({}): found {}",
                model_slug,
                candidate.display()
            ));
            return candidate;
        }
    }
    let searched: Vec<String> = engine_search_dirs(model_slug)
        .iter()
        .map(|d| d.join(name).to_string_lossy().to_string())
        .collect();
    hub_log(&format!(
        "resolve_engine_bin({}): NOT FOUND, searched: {}",
        model_slug,
        searched.join(", ")
    ));
    // Last resort: the bare name so the error message names something.
    PathBuf::from(name)
}

/// A running engine process plus its log file.
pub struct EngineProc {
    child: Child,
    pub log_path: PathBuf,
    pub cmd_display: String,
}

impl EngineProc {
    pub fn is_running(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(None))
    }

    pub fn id(&self) -> u32 {
        self.child.id()
    }

    /// Stop the engine: SIGTERM to the process group, wait up to 3 s,
    /// then SIGKILL. Mirrors the Python Hub's stop path.
    pub fn stop(&mut self) {
        let pid = self.child.id() as i32;
        unsafe {
            // SAFETY: kill(2) with a positive pid and standard signals;
            // the process group was created via process_group(0) at spawn.
            libc::kill(-pid, libc::SIGTERM);
        }
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            match self.child.try_wait() {
                Ok(Some(_)) => return,
                Ok(None) => {
                    if Instant::now() >= deadline {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(50));
                }
                Err(_) => return,
            }
        }
        unsafe {
            // SAFETY: same as above; SIGKILL after the grace period.
            libc::kill(-pid, libc::SIGKILL);
        }
        let _ = self.child.wait();
    }

    /// Tail of the streamer log for the UI (last `max_bytes` bytes).
    pub fn log_tail(&self, max_bytes: usize) -> String {
        let Ok(meta) = std::fs::metadata(&self.log_path) else {
            return String::new();
        };
        let size = meta.len() as usize;
        let Ok(mut f) = std::fs::File::open(&self.log_path) else {
            return String::new();
        };
        use std::io::{Read, Seek, SeekFrom};
        let start = size.saturating_sub(max_bytes);
        if f.seek(SeekFrom::Start(start as u64)).is_err() {
            return String::new();
        }
        let mut buf = Vec::with_capacity(size - start);
        if f.take((size - start) as u64).read_to_end(&mut buf).is_err() {
            return String::new();
        }
        String::from_utf8_lossy(&buf).to_string()
    }
}

impl Drop for EngineProc {
    fn drop(&mut self) {
        if self.is_running() {
            self.stop();
        }
    }
}

/// Read the last lines of the streamer log for error reporting.
fn streamer_log_tail(log_path: &Path, max_lines: usize) -> String {
    let Ok(content) = std::fs::read_to_string(log_path) else {
        return String::new();
    };
    let lines: Vec<&str> = content.lines().collect();
    let start = lines.len().saturating_sub(max_lines);
    lines[start..].join(" | ")
}

/// Launch the streamer for one card. Returns Err with a human-readable
/// message on failure (missing binary, second instance, immediate exit).
/// Every step is logged to hub.log with exact paths, argv and exit codes.
pub fn launch(
    model_slug: &str,
    pci_bdf: &str,
    opts: &LaunchOptions,
    settings: &Settings,
) -> Result<EngineProc, String> {
    hub_log(&format!(
        "launch: model={} pci={} embed_winid={} headless={}",
        model_slug, pci_bdf, opts.parent_winid, opts.headless
    ));
    if vfio_streamer_running() {
        // A streamer left over from a previous Hub instance (or started
        // from a terminal) holds the VFIO context. Refusing stranded the
        // user with no in-Hub way to stop it, so stop the same-card
        // streamer with the verified-kill pattern and relaunch fresh.
        let prefix = match model_slug {
            crate::theme::MODEL_GC573 => "gc573_user_stre",
            crate::theme::MODEL_GC570D => "opengc570d-user",
            crate::theme::MODEL_HWSUHD => "hws_user_stream",
            _ => "gc573_user_stre",
        };
        let pids = find_pids(prefix);
        hub_log(&format!(
            "launch: stale streamer running pids {:?}, stopping before relaunch",
            pids
        ));
        if !pids.is_empty() && !stop_streamer_pids(&pids, Duration::from_millis(3000)) {
            hub_log("launch: ABORT, stale streamer could not be stopped");
            return Err(
                "A userspace streamer is already running and could not be stopped. Kill it manually, then retry."
                    .to_string(),
            );
        }
    }
    // Warn when the Python Hub is alive: it restarts the standby daemon
    // and will fight this Hub for the card.
    if proc_running("everlive_viewer") || proc_running("python3") && proc_running("everlive") {
        hub_log("launch: WARNING python hub process detected (may restart standby daemon)");
    }
    let bin = resolve_engine_bin(model_slug);
    if !bin.is_file() {
        hub_log(&format!("launch: binary not found: {}", bin.display()));
        return Err(format!("Userspace streamer not found: {}", bin.display()));
    }

    // everlive_userd holds the GC573's BAR0/VFIO in standby; release it
    // first and VERIFY it is gone. The HWS UHD card has no standby daemon.
    if model_slug != crate::theme::MODEL_HWSUHD {
        let gone = stop_vfio_daemon(Duration::from_millis(800));
        if !gone {
            hub_log("launch: ABORT, standby daemon could not be stopped");
            return Err(
                "The standby daemon (everlive_userd) still holds the card and could not be stopped. Close the Python Hub or kill the daemon, then retry."
                    .to_string(),
            );
        }
    }
    raise_memlock_limit();

    let mut cmd = build_streamer_cmd(&bin.to_string_lossy(), pci_bdf, opts, settings);

    let log_path = crate::settings::config_dir().join("streamer.log");
    let _ = std::fs::create_dir_all(crate::settings::config_dir());
    let log_file = std::fs::File::create(&log_path).ok();

    // Line-buffer the streamer's stdout when stdbuf is available.
    if let Ok(stdout) = Command::new("sh")
        .arg("-c")
        .arg("command -v stdbuf")
        .output()
    {
        if stdout.status.success() {
            let mut wrapped = vec!["stdbuf".to_string(), "-oL".to_string(), "-eL".to_string()];
            wrapped.append(&mut cmd);
            cmd = wrapped;
        }
    }

    let embed_wid = if opts.parent_winid != 0 && !opts.headless {
        opts.parent_winid
    } else {
        0
    };

    let mut command = Command::new(&cmd[0]);
    command.args(&cmd[1..]);
    if let Some(f) = log_file {
        // SAFETY: File -> Stdio transfer moves ownership; the child writes
        // stdout+stderr into the log file exactly like the Python Hub.
        command.stdout(Stdio::from(f.try_clone().map_err(|e| e.to_string())?));
        command.stderr(Stdio::from(f));
    } else {
        command.stdout(Stdio::null()).stderr(Stdio::null());
    }
    // start_new_session=True equivalent: the child leads a new process
    // group so stop() can signal the whole tree.
    command.process_group(0);

    if opts.fg_backend.eq_ignore_ascii_case("native") {
        let hud = match settings.fg_hud_preset.as_str() {
            "crosshair" => "1",
            "subtitles" => "2",
            "corners" => "3",
            "all" => "4",
            _ => "0",
        };
        command.env("EVERLIVE_FG_HUD_PRESET", hud);
    }
    if embed_wid > 0 {
        command.env("EVERLIVE_PARENT_WINID", embed_wid.to_string());
        command.env("SDL_VIDEODRIVER", "x11");
    } else {
        command.env_remove("EVERLIVE_PARENT_WINID");
        command.env_remove("SDL_VIDEODRIVER");
    }

    let cmd_display = cmd.join(" ");
    hub_log(&format!("launch: spawning: {}", cmd_display));
    hub_log(&format!(
        "launch: env EVERLIVE_PARENT_WINID={} SDL_VIDEODRIVER={} FG_HUD={}",
        embed_wid,
        if embed_wid > 0 { "x11" } else { "(unset)" },
        if opts.fg_backend.eq_ignore_ascii_case("native") {
            settings.fg_hud_preset.as_str()
        } else {
            "(lsfg)"
        }
    ));
    let mut child = match command.spawn() {
        Ok(c) => c,
        Err(e) => {
            hub_log(&format!("launch: SPAWN FAILED: {}", e));
            return Err(format!("Failed to launch userspace streamer: {}", e));
        }
    };
    let pid = child.id();
    hub_log(&format!("launch: spawned pid {}", pid));

    // Catch immediate failures (missing VFIO permission, unbound card).
    // Two checkpoints: 250 ms like the Python Hub, then a second chance at
    // 1.5 s because VFIO device open can take longer than 250 ms to fail.
    for (wait_ms, label) in [(250u64, "250ms"), (1250u64, "1.5s")] {
        std::thread::sleep(Duration::from_millis(wait_ms));
        match child.try_wait() {
            Ok(Some(status)) => {
                let tail = streamer_log_tail(&log_path, 6);
                hub_log(&format!(
                    "launch: EXITED at {} check: status={} log_tail={}",
                    label, status, tail
                ));
                let detail = if tail.is_empty() {
                    format!("exited with {}", status)
                } else {
                    format!("exited with {}: {}", status, tail)
                };
                return Err(format!(
                    "Userspace streamer {} at startup ({}). See {}",
                    detail,
                    label,
                    log_path.display()
                ));
            }
            Ok(None) => {
                hub_log(&format!("launch: alive at {} check (pid {})", label, pid));
            }
            Err(e) => {
                hub_log(&format!("launch: try_wait error at {}: {}", label, e));
                return Err(format!("Failed to poll userspace streamer: {}", e));
            }
        }
    }

    hub_log(&format!("launch: OK pid {} cmd: {}", pid, cmd_display));
    Ok(EngineProc {
        child,
        log_path,
        cmd_display,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn led_hex_matches_python() {
        assert_eq!(led_hex_for_mode(0), "#000000");
        assert_eq!(led_hex_for_mode(4), "#00ccff");
        assert_eq!(led_hex_for_mode(7), "#ffffff");
        assert_eq!(led_hex_for_mode(3), "#ff0000");
        assert_eq!(led_hex_for_mode(99), "#00ccff"); // fallback
    }

    #[test]
    fn cmd_builds_python_parity_baseline() {
        let s = Settings::default();
        let opts = LaunchOptions::from_settings(&s);
        let cmd = build_streamer_cmd("/usr/bin/gc573_user_streamer", "0000:01:00.0", &opts, &s);
        // Positional BDF first, then LED/EDID from settings defaults.
        assert_eq!(cmd[0], "/usr/bin/gc573_user_streamer");
        assert_eq!(cmd[1], "0000:01:00.0");
        assert!(cmd.windows(2).any(|w| w == ["--led", "#00ccff"]));
        assert!(cmd.windows(2).any(|w| w == ["--edid", "default"]));
        assert!(cmd.contains(&"--no-vsync".to_string()));
        assert!(cmd.contains(&"--osd".to_string()));
        assert!(cmd.windows(2).any(|w| w == ["--osd-pos", "top"]));
        assert!(cmd.windows(2).any(|w| w == ["--scale", "fit"]));
        assert!(cmd.windows(2).any(|w| w == ["--volume", "1.00"]));
        assert!(cmd.windows(2).any(|w| w == ["--audio-channels", "auto"]));
        // No --aspect when auto; framegen off -> no --framegen flag but
        // backend/flow/perf/latency flags are always passed.
        assert!(!cmd.contains(&"--aspect".to_string()));
        assert!(!cmd.contains(&"--framegen".to_string()));
        assert!(cmd.windows(2).any(|w| w == ["--fg-backend", "lsfg"]));
        assert!(cmd.windows(2).any(|w| w == ["--fg-flow-scale", "1.00"]));
        assert!(cmd.contains(&"--no-fg-perf".to_string()));
        assert!(cmd.contains(&"--fg-low-latency".to_string()));
        assert!(!cmd.contains(&"--headless".to_string()));
    }

    #[test]
    fn cmd_framegen_native_2x() {
        let s = Settings {
            framegen_mode: "2x".into(),
            fg_backend: "native".into(),
            fg_dedup: true,
            fg_multiplier: 2,
            ..Settings::default()
        };
        let mut opts = LaunchOptions::from_settings(&s);
        opts.framegen = "2x".into();
        opts.fg_backend = "native".into();
        opts.fg_dedup = true;
        let cmd = build_streamer_cmd("/bin/streamer", "", &opts, &s);
        // dedup -> 30to60 spelling, multiplier from the mode digit.
        assert!(cmd.windows(2).any(|w| w == ["--framegen", "30to60"]));
        assert!(cmd.windows(2).any(|w| w == ["--fg-mult", "2"]));
        assert!(cmd.contains(&"--fg-dedup".to_string()));
        assert!(cmd.windows(2).any(|w| w == ["--fg-backend", "native"]));
    }

    #[test]
    fn cmd_headless_skips_presentation_flags() {
        let s = Settings::default();
        let mut opts = LaunchOptions::from_settings(&s);
        opts.headless = true;
        opts.parent_winid = 12345; // ignored in headless mode
        let cmd = build_streamer_cmd("/bin/streamer", "", &opts, &s);
        assert!(cmd.contains(&"--headless".to_string()));
        assert!(!cmd.contains(&"--parent-winid".to_string()));
        assert!(!cmd.contains(&"--vsync".to_string()));
        assert!(!cmd.contains(&"--no-vsync".to_string()));
        assert!(!cmd.contains(&"--osd".to_string()));
        // --osd-pos is still passed (Python does this unconditionally).
        assert!(cmd.windows(2).any(|w| w == ["--osd-pos", "top"]));
    }

    #[test]
    fn cmd_embed_uses_parent_winid() {
        let s = Settings::default();
        let mut opts = LaunchOptions::from_settings(&s);
        opts.parent_winid = 0x2a00001;
        let cmd = build_streamer_cmd("/bin/streamer", "", &opts, &s);
        assert!(cmd.windows(2).any(|w| w == ["--parent-winid", "44040193"]));
        assert!(!cmd.contains(&"--fullscreen".to_string()));
    }

    #[test]
    fn cmd_ipc_socket_passed_when_set() {
        let s = Settings::default();
        let mut opts = LaunchOptions::from_settings(&s);
        // Default: no flag (engine keeps its default everlive.sock).
        let cmd = build_streamer_cmd("/bin/streamer", "", &opts, &s);
        assert!(!cmd.contains(&"--ipc-socket".to_string()));
        opts.ipc_socket = Some("/run/user/1000/everlive-gc573-0000_0a_00_0.sock".into());
        let cmd = build_streamer_cmd("/bin/streamer", "", &opts, &s);
        assert!(cmd.windows(2).any(|w| {
            w == [
                "--ipc-socket",
                "/run/user/1000/everlive-gc573-0000_0a_00_0.sock",
            ]
        }));
        // Empty string must not produce a dangling flag.
        opts.ipc_socket = Some(String::new());
        let cmd = build_streamer_cmd("/bin/streamer", "", &opts, &s);
        assert!(!cmd.contains(&"--ipc-socket".to_string()));
    }

    #[test]
    fn cmd_port_and_edid_override_for_dual_input_cards() {
        let s = Settings::default();
        let mut opts = LaunchOptions::from_settings(&s);
        let default_cmd = build_streamer_cmd("/bin/streamer", "", &opts, &s);
        assert!(!default_cmd.contains(&"--port".to_string()));
        assert!(default_cmd.windows(2).any(|w| w == ["--edid", "default"]));

        opts.port = Some(2);
        opts.edid_override = Some("copy".into());
        let duo_cmd = build_streamer_cmd("/bin/streamer", "", &opts, &s);
        assert!(duo_cmd.windows(2).any(|w| w == ["--port", "2"]));
        assert!(duo_cmd.windows(2).any(|w| w == ["--edid", "copy"]));
    }

    #[test]
    fn cmd_hdr_exposure_threshold() {
        let mut s = Settings::default();
        let mut opts = LaunchOptions::from_settings(&s);
        opts.hdr_exposure = 0.04; // below the 0.05 threshold -> no flag
        let cmd = build_streamer_cmd("/bin/streamer", "", &opts, &s);
        assert!(!cmd.contains(&"--hdr-exposure".to_string()));
        opts.hdr_exposure = -0.5;
        let cmd = build_streamer_cmd("/bin/streamer", "", &opts, &s);
        assert!(cmd.windows(2).any(|w| w == ["--hdr-exposure", "-0.5"]));
        opts.hdr = false;
        let cmd = build_streamer_cmd("/bin/streamer", "", &opts, &s);
        assert!(cmd.contains(&"--no-hdr".to_string()));
        let _ = &mut s;
    }

    #[test]
    fn cmd_led_wave_and_rainbow() {
        let mut s = Settings {
            led_mode: 8,
            ..Settings::default()
        };
        let opts = LaunchOptions::from_settings(&s);
        let cmd = build_streamer_cmd("/bin/streamer", "", &opts, &s);
        assert!(cmd.windows(2).any(|w| w == ["--led", "wave"]));
        s.led_mode = 9;
        let cmd = build_streamer_cmd("/bin/streamer", "", &opts, &s);
        assert!(cmd.windows(2).any(|w| w == ["--led", "rainbow"]));
    }

    #[test]
    fn cmd_edid_custom_missing_falls_back() {
        let s = Settings {
            edid_profile: "custom".into(),
            edid_custom_path: "/nonexistent/edid.bin".into(),
            ..Settings::default()
        };
        let opts = LaunchOptions::from_settings(&s);
        let cmd = build_streamer_cmd("/bin/streamer", "", &opts, &s);
        assert!(cmd.windows(2).any(|w| w == ["--edid", "default"]));
    }

    #[test]
    fn resolve_engine_bin_names() {
        assert_eq!(
            crate::theme::engine_bin_name("gc573"),
            "gc573_user_streamer"
        );
        assert_eq!(crate::theme::engine_bin_name("hwsuhd"), "hws_user_streamer");
        assert_eq!(crate::theme::engine_bin_name("gc570d"), "opengc570d-userd");
    }

    #[test]
    fn from_settings_forwards_tap_v4l2_and_volume() {
        let s = Settings {
            audio_tap: true,
            v4l2_loopback: true,
            volume: 0.75,
            ..Settings::default()
        };
        let opts = LaunchOptions::from_settings(&s);
        assert_eq!(opts.audio_tap.as_deref(), Some("everlive_tap"));
        assert_eq!(opts.v4l2_device.as_deref(), Some("/dev/video10"));
        assert!((opts.volume - 0.75).abs() < 1e-6);
        let cmd = build_streamer_cmd("/bin/streamer", "", &opts, &s);
        assert!(cmd.windows(2).any(|w| w == ["--audio-tap", "everlive_tap"]));
        assert!(cmd.windows(2).any(|w| w == ["--v4l2", "/dev/video10"]));
        assert!(cmd.windows(2).any(|w| w == ["--volume", "0.75"]));
    }
}
