// SPDX-License-Identifier: GPL-2.0-only
//! Recording pipeline, ported from `tools/everlive/everlive_recorder.py`.
//!
//! The Python Hub records by driving `ffmpeg` (or `gpu-screen-recorder`
//! for window capture) completely independently of the GUI toolkit. This
//! module ports that logic 1:1:
//!
//! - pure decision functions (fps/source/encoder resolution, output path,
//!   PiP geometry, duration/size formatting) — unit-tested without
//!   external processes via injectable probe hooks;
//! - `build_recording_plan` — the exact ffmpeg/gsr argv construction;
//! - `Recorder` — the child-process manager (start/poll/stop with the
//!   same 'q'-stdin + signal escalation teardown as the Python original).
//!
//! External-process probes (ffmpeg encoder test, version parse, pactl,
//! pw-link) take injectable runner closures so the unit tests never
//! spawn real processes.

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use crate::settings::Settings;

/// `REC_FPS_OPTIONS` labels/keys in display order.
pub const REC_FPS_OPTIONS: [(&str, &str); 7] = [
    ("Auto (Match Source)", "auto"),
    ("240 FPS", "240"),
    ("180 FPS", "180"),
    ("144 FPS", "144"),
    ("120 FPS", "120"),
    ("60 FPS", "60"),
    ("30 FPS", "30"),
];

pub const REC_SOURCE_OPTIONS: [(&str, &str); 3] = [
    ("Auto (SHM / Viewport)", "auto"),
    ("Direct Hardware (SHM)", "shm"),
    ("Gaming Viewport (FG / OSD)", "window"),
];

pub const REC_ENCODER_OPTIONS: [(&str, &str); 6] = [
    ("Auto (GPU → CPU)", "auto"),
    ("H.264 · VAAPI (AMD / Intel)", "h264_vaapi"),
    ("HEVC · VAAPI (AMD / Intel)", "hevc_vaapi"),
    ("H.264 · NVENC (NVIDIA)", "h264_nvenc"),
    ("HEVC · NVENC (NVIDIA)", "hevc_nvenc"),
    ("H.264 · x264 (CPU)", "libx264"),
];

pub const REC_QUALITY_OPTIONS: [(&str, &str); 3] = [
    ("High (CQP 18)", "high"),
    ("Ultra (CQP 14)", "ultra"),
    ("Balanced (CQP 22)", "balanced"),
];

pub const REC_AUDIO_OPTIONS: [(&str, &str); 3] = [
    ("EverLive HDMI Only", "everlive"),
    ("Full Desktop Audio", "desktop"),
    ("Muted (Video Only)", "mute"),
];

pub const REC_FORMAT_OPTIONS: [(&str, &str); 2] = [("MKV", "mkv"), ("MP4", "mp4")];

/// `_QUALITY_QP`: (qp, crf) per quality key.
pub fn quality_qp(qual: &str) -> (i64, i64) {
    match qual {
        "ultra" => (14, 14),
        "high" => (18, 18),
        "balanced" => (22, 21),
        _ => (18, 18),
    }
}

pub const PIP_CORNERS: [&str; 4] = ["br", "bl", "tr", "tl"];

/// `PipOverlay` — webcam picture-in-picture description.
#[derive(Clone, Debug, PartialEq)]
pub struct PipOverlay {
    pub node: String,
    pub preload_library: Option<String>,
    pub corner: String,
    pub size_pct: i64,
    pub fps: i64,
    pub margin_pct: f64,
    /// Exact (x, y, w, h) in recorded pixels; overrides corner/size.
    pub rect: Option<(i64, i64, i64, i64)>,
}

impl Default for PipOverlay {
    fn default() -> Self {
        PipOverlay {
            node: "/dev/video65".to_string(),
            preload_library: None,
            corner: "br".to_string(),
            size_pct: 25,
            fps: 30,
            margin_pct: 2.5,
            rect: None,
        }
    }
}

/// `pip_geometry`: (x, y, w, h) of the overlay inside a width x height frame.
pub fn pip_geometry(
    pip: &PipOverlay,
    width: i64,
    height: i64,
    cam_aspect: f64,
) -> (i64, i64, i64, i64) {
    let pct = pip.size_pct.clamp(5, 50);
    let w = ((width * pct / 100) & !1).max(2);
    let h = (((w as f64 / cam_aspect).round() as i64) & !1).max(2);
    let margin = (width as f64 * pip.margin_pct / 100.0).round() as i64;
    let corner = if PIP_CORNERS.contains(&pip.corner.as_str()) {
        pip.corner.as_str()
    } else {
        "br"
    };
    let x = if corner == "br" || corner == "tr" {
        width - w - margin
    } else {
        margin
    };
    let y = if corner == "br" || corner == "bl" {
        height - h - margin
    } else {
        margin
    };
    (x, y, w, h)
}

/// `fps_options_for_refresh`: filter REC_FPS_OPTIONS to rates the display
/// supports (limit = round(max_hz) + 2).
pub fn fps_options_for_refresh(max_hz: f64) -> Vec<(&'static str, &'static str)> {
    if max_hz <= 0.0 {
        return REC_FPS_OPTIONS.to_vec();
    }
    let limit = max_hz.round() as i64 + 2;
    let filtered: Vec<(&'static str, &'static str)> = REC_FPS_OPTIONS
        .iter()
        .copied()
        .filter(|(_, key)| *key == "auto" || key.parse::<i64>().is_ok_and(|v| v <= limit))
        .collect();
    if filtered.len() <= 1 {
        return vec![
            ("Auto (Match Source)", "auto"),
            ("60 FPS", "60"),
            ("30 FPS", "30"),
        ];
    }
    filtered
}

/// `resolve_recording_fps`: target fps clamped to [24, 240].
pub fn resolve_recording_fps(
    fps_setting: &str,
    source_fps: f64,
    framegen_mode: &str,
    fg_multiplier: i64,
) -> i64 {
    let setting = fps_setting.trim().to_ascii_lowercase();
    if setting != "auto" {
        if let Ok(explicit) = setting.parse::<f64>() {
            return (explicit as i64).clamp(24, 240);
        }
    }
    let mut base = if source_fps >= 24.0 {
        source_fps.round() as i64
    } else {
        60
    };
    let fg = framegen_mode.trim().to_ascii_lowercase();
    if fg != "off" && !fg.is_empty() && fg != "none" && (2..=4).contains(&fg_multiplier) {
        base *= fg_multiplier;
    }
    base.clamp(24, 240)
}

/// `resolve_capture_source`: choose 'shm' (direct hardware) or 'window'.
pub fn resolve_capture_source(
    source_setting: &str,
    framegen_active: bool,
    window_id: Option<u64>,
    display: Option<&str>,
) -> &'static str {
    let setting = source_setting.trim().to_ascii_lowercase();
    let disp = display
        .map(|d| d.to_string())
        .or_else(|| std::env::var("DISPLAY").ok())
        .unwrap_or_default();
    let win_ok = window_id.is_some_and(|w| w > 0) && !disp.is_empty();
    match setting.as_str() {
        "window" => {
            if win_ok {
                "window"
            } else {
                "shm"
            }
        }
        "shm" => "shm",
        _ => {
            if framegen_active && win_ok {
                "window"
            } else {
                "shm"
            }
        }
    }
}

/// `find_vaapi_device`: first DRM render node, or None.
pub fn find_vaapi_device() -> Option<String> {
    find_vaapi_device_in("/dev/dri")
}

fn find_vaapi_device_in(dir: &str) -> Option<String> {
    let mut nodes: Vec<String> = Vec::new();
    if let Ok(entries) = std::fs::read_dir(dir) {
        for e in entries.flatten() {
            let name = e.file_name().to_string_lossy().to_string();
            if name.starts_with("renderD") && e.path().exists() {
                nodes.push(e.path().to_string_lossy().to_string());
            }
        }
    }
    nodes.sort();
    nodes.into_iter().next()
}

/// `re_sub_slug`: uppercase alnum model slug for filenames.
pub fn re_sub_slug(model: &str) -> String {
    let cleaned: String = model
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .map(|c| c.to_ascii_uppercase())
        .collect();
    if cleaned.is_empty() {
        "CAPTURE".to_string()
    } else {
        cleaned
    }
}

/// `_read_xdg_videos_dir`: XDG_VIDEOS_DIR env, then ~/.config/user-dirs.dirs,
/// then ~/Videos.
pub fn read_xdg_videos_dir() -> String {
    if let Ok(env_dir) = std::env::var("XDG_VIDEOS_DIR") {
        let trimmed = env_dir.trim();
        if !trimmed.is_empty() {
            return expand_home(trimmed);
        }
    }
    if let Some(home) = home_dir() {
        let user_dirs = PathBuf::from(&home).join(".config/user-dirs.dirs");
        if let Ok(content) = std::fs::read_to_string(&user_dirs) {
            for raw in content.lines() {
                let line = raw.trim();
                if line.is_empty() || line.starts_with('#') {
                    continue;
                }
                if !line.starts_with("XDG_VIDEOS_DIR=") {
                    continue;
                }
                let val = line.split_once('=').map(|(_, v)| v).unwrap_or("").trim();
                // shlex.split equivalent for the simple quoted forms used
                // in user-dirs.dirs: strip surrounding quotes.
                let unquoted = val.trim_matches('"').trim_matches('\'');
                let expanded = unquoted.replace("$HOME", &home);
                let expanded = expand_home(&expanded);
                if !expanded.is_empty() {
                    return expanded;
                }
            }
        }
        return format!("{}/Videos", home);
    }
    "~/Videos".to_string()
}

fn home_dir() -> Option<String> {
    std::env::var("HOME").ok().filter(|h| !h.is_empty())
}

pub fn expand_home(path: &str) -> String {
    if let Some(rest) = path.strip_prefix("~/") {
        if let Some(home) = home_dir() {
            return format!("{}/{}", home, rest);
        }
    }
    if path == "~" {
        if let Some(home) = home_dir() {
            return home;
        }
    }
    path.to_string()
}

/// `default_recording_dir`: <XDG videos>/EverLive.
pub fn default_recording_dir() -> String {
    format!("{}/EverLive", read_xdg_videos_dir())
}

/// `_unique_output_path` with an injectable existence check (tests use a
/// fake filesystem; production passes `Path::exists`).
pub fn unique_output_path_with(
    directory: &str,
    model: &str,
    fps: i64,
    ext: &str,
    filename: Option<&str>,
    stamp: &str,
    exists: impl Fn(&str) -> bool,
) -> String {
    let base_dir = if directory.is_empty() {
        default_recording_dir()
    } else {
        expand_home(directory)
    };
    let slug = re_sub_slug(model);
    let ext_clean = if ext.eq_ignore_ascii_case("mp4") {
        "mp4"
    } else {
        "mkv"
    };
    let candidate = match filename {
        Some(name) if !name.is_empty() => {
            let has_ext = name
                .rsplit('.')
                .next()
                .is_some_and(|e| e.len() < name.len() && name.contains('.'));
            let name = if has_ext {
                name.to_string()
            } else {
                format!("{}.{}", name, ext_clean)
            };
            format!("{}/{}", base_dir, name)
        }
        _ => format!(
            "{}/EverLive_{}_{}_{}fps.{}",
            base_dir, slug, stamp, fps, ext_clean
        ),
    };
    if !exists(&candidate) {
        return candidate;
    }
    // Split stem/suffix at the last '.' after the last '/'.
    let (stem, suffix) = match candidate.rfind('.') {
        Some(dot) if candidate[dot..].find('/').is_none() => {
            (candidate[..dot].to_string(), candidate[dot..].to_string())
        }
        _ => (candidate.clone(), String::new()),
    };
    for idx in 1..1000 {
        let alt = format!("{}_{}{}", stem, idx, suffix);
        if !exists(&alt) {
            return alt;
        }
    }
    candidate
}

/// `datetime.now().strftime("%Y%m%d_%H%M%S")` without external crates.
fn chrono_free_timestamp() -> String {
    // SAFETY: localtime_r is called with a valid time_t pointer and a
    // valid out-struct pointer; the returned pointer is checked for null.
    unsafe {
        let now = libc::time(std::ptr::null_mut());
        let mut tm: libc::tm = std::mem::zeroed();
        if libc::localtime_r(&now, &mut tm).is_null() {
            return "19700101_000000".to_string();
        }
        format!(
            "{:04}{:02}{:02}_{:02}{:02}{:02}",
            tm.tm_year + 1900,
            tm.tm_mon + 1,
            tm.tm_mday,
            tm.tm_hour,
            tm.tm_min,
            tm.tm_sec
        )
    }
}

/// `format_duration` (MM:SS or HH:MM:SS).
pub fn format_duration(seconds: f64) -> String {
    let total = (seconds.max(0.0)) as i64;
    let hours = total / 3600;
    let rem = total % 3600;
    let mins = rem / 60;
    let secs = rem % 60;
    if hours > 0 {
        format!("{:02}:{:02}:{:02}", hours, mins, secs)
    } else {
        format!("{:02}:{:02}", mins, secs)
    }
}

/// `format_bytes` (B/KB/MB/GB/TB with the Python rounding rules).
pub fn format_bytes(size: i64) -> String {
    let mut val = size.max(0) as f64;
    for unit in ["B", "KB", "MB", "GB", "TB"] {
        if val < 1024.0 || unit == "TB" {
            if unit == "B" || unit == "KB" {
                return format!("{} {}", val as i64, unit);
            }
            return format!("{:.1} {}", val, unit);
        }
        val /= 1024.0;
    }
    format!("{} B", size)
}

/// Encoder probe cache: (encoder, vaapi_device) -> available.
static ENCODER_PROBE_CACHE: Mutex<Option<std::collections::HashMap<(String, String), bool>>> =
    Mutex::new(None);

/// Input-queue support cache: ffmpeg binary -> supports -thread_queue_size.
static INPUT_QUEUE_SUPPORT: Mutex<Option<std::collections::HashMap<String, bool>>> =
    Mutex::new(None);

fn cache_get<K: std::hash::Hash + Eq + Clone, V: Copy>(
    cache: &Mutex<Option<std::collections::HashMap<K, V>>>,
    key: &K,
) -> Option<V> {
    let guard = cache.lock().unwrap_or_else(|e| e.into_inner());
    guard.as_ref().and_then(|m| m.get(key).copied())
}

fn cache_put<K: std::hash::Hash + Eq, V>(
    cache: &Mutex<Option<std::collections::HashMap<K, V>>>,
    key: K,
    val: V,
) {
    let mut guard = cache.lock().unwrap_or_else(|e| e.into_inner());
    guard
        .get_or_insert_with(std::collections::HashMap::new)
        .insert(key, val);
}

/// Which ffmpeg binary to probe (PATH lookup like shutil.which).
pub fn which(bin: &str) -> Option<String> {
    if bin.contains('/') {
        let p = Path::new(bin);
        if p.is_file() {
            return Some(bin.to_string());
        }
        return None;
    }
    if let Ok(path_var) = std::env::var("PATH") {
        for dir in path_var.split(':') {
            let candidate = format!("{}/{}", dir, bin);
            if Path::new(&candidate).is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

/// `probe_encoder_available` with an injectable 1-frame test runner.
/// The runner receives the ffmpeg argv and returns true when the encoder
/// opened successfully.
pub fn probe_encoder_available_with(
    encoder: &str,
    vaapi_device: Option<&str>,
    run_probe: impl Fn(&[String]) -> bool,
) -> bool {
    let enc = encoder.trim();
    if enc.is_empty() {
        return false;
    }
    let Some(ffmpeg) = which("ffmpeg") else {
        return false;
    };
    let dev = vaapi_device
        .map(|d| d.to_string())
        .or_else(find_vaapi_device);
    let key = (enc.to_string(), dev.clone().unwrap_or_default());
    if let Some(cached) = cache_get(&ENCODER_PROBE_CACHE, &key) {
        return cached;
    }
    let mut cmd: Vec<String> = vec![
        ffmpeg,
        "-hide_banner".into(),
        "-loglevel".into(),
        "error".into(),
    ];
    if enc.ends_with("_vaapi") {
        let node = dev
            .clone()
            .unwrap_or_else(|| "/dev/dri/renderD128".to_string());
        cmd.extend([
            "-init_hw_device".into(),
            format!("vaapi=va:{}", node),
            "-filter_hw_device".into(),
            "va".into(),
        ]);
    }
    cmd.extend([
        "-f".into(),
        "lavfi".into(),
        "-i".into(),
        "color=red:size=64x64:duration=0.04:rate=25".into(),
        "-frames:v".into(),
        "1".into(),
        "-c:v".into(),
        enc.to_string(),
        "-f".into(),
        "null".into(),
        "-".into(),
    ]);
    let ok = run_probe(&cmd);
    cache_put(&ENCODER_PROBE_CACHE, key, ok);
    ok
}

/// `probe_encoder_available` production wrapper (spawns ffmpeg).
pub fn probe_encoder_available(encoder: &str, vaapi_device: Option<&str>) -> bool {
    probe_encoder_available_with(encoder, vaapi_device, |cmd| {
        Command::new(&cmd[0])
            .args(&cmd[1..])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .map(|s| s.success())
            .unwrap_or(false)
    })
}

/// `resolve_encoder` with injectable probe (HW → SW fallback chain).
pub fn resolve_encoder_with(
    requested: &str,
    vaapi_device: Option<&str>,
    probe: impl Fn(&str, Option<&str>) -> bool,
) -> String {
    let req = requested.trim();
    let dev = vaapi_device
        .map(|d| d.to_string())
        .or_else(find_vaapi_device);
    if req != "auto"
        && crate::settings::REC_ENCODER_KEYS.contains(&req)
        && probe(req, dev.as_deref())
    {
        return req.to_string();
    }
    for cand in ["h264_nvenc", "h264_vaapi", "libx264"] {
        if probe(cand, dev.as_deref()) {
            return cand.to_string();
        }
    }
    "libx264".to_string()
}

/// `resolve_encoder` production wrapper.
pub fn resolve_encoder(requested: &str, vaapi_device: Option<&str>) -> String {
    resolve_encoder_with(requested, vaapi_device, probe_encoder_available)
}

/// `_supports_input_thread_queue` with an injectable version-output runner.
/// FFmpeg 9 moved the option and rejects it on input URLs; older releases
/// accept it (version parse: `ffmpeg version n?(\d+)` < 9).
pub fn supports_input_thread_queue_with(
    ffmpeg_bin: &str,
    version_output: impl Fn(&str) -> Option<String>,
) -> bool {
    if let Some(cached) = cache_get(&INPUT_QUEUE_SUPPORT, &ffmpeg_bin.to_string()) {
        return cached;
    }
    let mut supported = false;
    if let Some(out) = version_output(ffmpeg_bin) {
        supported = parse_ffmpeg_major(&out).is_some_and(|major| major < 9);
    }
    cache_put(&INPUT_QUEUE_SUPPORT, ffmpeg_bin.to_string(), supported);
    supported
}

/// Extract the major version from `ffmpeg version n?N...` output.
pub fn parse_ffmpeg_major(output: &str) -> Option<i64> {
    let rest = output.split("ffmpeg version").nth(1)?.trim_start();
    let rest = rest.strip_prefix('n').unwrap_or(rest);
    let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
    digits.parse().ok()
}

/// `_supports_input_thread_queue` production wrapper.
pub fn supports_input_thread_queue(ffmpeg_bin: &str) -> bool {
    supports_input_thread_queue_with(ffmpeg_bin, |bin| {
        Command::new(bin)
            .args(["-hide_banner", "-version"])
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()
            .ok()
            .map(|o| String::from_utf8_lossy(&o.stdout).to_string())
    })
}

/// `find_gpu_screen_recorder`.
pub fn find_gpu_screen_recorder() -> Option<String> {
    which("gpu-screen-recorder")
}

/// `RecordingPlan` — a complete recording command + environment.
#[derive(Clone, Debug)]
pub struct RecordingPlan {
    pub cmd: Vec<String>,
    pub env: Vec<(String, String)>,
    pub output_path: String,
    pub fps: i64,
    pub source: String,
    pub encoder: String,
    pub width: i64,
    pub height: i64,
    pub audio_source: Option<String>,
    pub pip: Option<PipOverlay>,
    /// Signal used to stop the recorder (Some(SIGINT) for gsr; None means
    /// write 'q' to ffmpeg's stdin).
    pub stop_signal: Option<i32>,
}

/// Inputs for `build_recording_plan` (the Python kwargs).
pub struct PlanInput<'a> {
    pub output_dir: &'a str,
    pub model: &'a str,
    pub duo_input: i64,
    pub vfio_mode: bool,
    pub v4l2_device: Option<&'a str>,
    pub preload_library: Option<&'a str>,
    pub shm_name: Option<&'a str>,
    pub width: i64,
    pub height: i64,
    pub source_fps: f64,
    pub fps_setting: &'a str,
    pub source_setting: &'a str,
    pub framegen_mode: &'a str,
    pub fg_multiplier: i64,
    pub encoder_setting: &'a str,
    pub quality_setting: &'a str,
    pub container_format: &'a str,
    pub window_id: Option<u64>,
    pub window_rect: Option<(i64, i64, i64, i64)>,
    pub display: Option<&'a str>,
    pub audio_source: Option<String>,
    pub vaapi_device: Option<String>,
    pub resolved_encoder: Option<String>,
    pub filename: Option<&'a str>,
    pub ffmpeg_bin: &'a str,
    pub gsr_bin: Option<String>,
    pub pip: Option<PipOverlay>,
    /// Default V4L2 node when vfio_mode is false and no device given.
    pub default_v4l2_node: &'a str,
    /// Preload (SHM) node candidates for vfio_mode without an explicit
    /// device; selected by `duo_input` like Python's default_preload_node.
    pub preload_nodes: &'a [&'a str],
    /// SHM env vars (name, value) published for the preload library.
    pub shm_env: Vec<(String, String)>,
}

/// `build_recording_plan` with injectable environment probes so tests
/// never spawn ffmpeg or touch the real /dev/dri.
pub fn build_recording_plan_with(
    input: &PlanInput<'_>,
    resolve_enc: impl Fn(&str, Option<&str>) -> String,
    queue_ok: impl Fn(&str) -> bool,
    vaapi_dev: impl Fn() -> Option<String>,
    gsr_available: impl Fn() -> Option<String>,
    exists: impl Fn(&str) -> bool,
    stamp: &str,
) -> RecordingPlan {
    let even_w = (input.width.max(2)) & !1;
    let even_h = (input.height.max(2)) & !1;
    let fps = resolve_recording_fps(
        input.fps_setting,
        input.source_fps,
        input.framegen_mode,
        input.fg_multiplier,
    );
    let fg = input.framegen_mode.trim().to_ascii_lowercase();
    let framegen_active = fg != "off" && !fg.is_empty() && fg != "none";
    let source = resolve_capture_source(
        input.source_setting,
        framegen_active,
        input.window_id,
        input.display,
    );
    let vdev = input.vaapi_device.clone().or_else(vaapi_dev);
    let encoder = input
        .resolved_encoder
        .clone()
        .unwrap_or_else(|| resolve_enc(input.encoder_setting, vdev.as_deref()));
    let qual = input.quality_setting.trim().to_ascii_lowercase();
    let (qp_val, crf_val) = quality_qp(&qual);
    let container = if input.container_format.eq_ignore_ascii_case("mp4") {
        "mp4"
    } else {
        "mkv"
    };
    let out_path = unique_output_path_with(
        input.output_dir,
        input.model,
        fps,
        container,
        input.filename,
        stamp,
        &exists,
    );

    let gsr = input.gsr_bin.clone().or_else(|| {
        if source == "window" && input.window_rect.is_some() {
            gsr_available()
        } else {
            None
        }
    });

    // gpu-screen-recorder path (window capture with a known rect).
    if source == "window" {
        if let (Some(rect), Some(gsr)) = (input.window_rect, gsr) {
            let (rx, ry, rw0, rh0) = rect;
            let rw = (rw0.max(2)) & !1;
            let rh = (rh0.max(2)) & !1;
            let gsr_codec = if encoder.contains("hevc") {
                "hevc"
            } else {
                "h264"
            };
            let gsr_qual = if qual == "ultra" {
                "ultra"
            } else if qual == "balanced" {
                "medium"
            } else {
                "high"
            };
            let mut cmd: Vec<String> = vec![
                gsr,
                "-w".into(),
                format!("{}x{}+{}+{}", rw, rh, rx, ry),
                "-c".into(),
                container.to_string(),
                "-f".into(),
                fps.to_string(),
                "-k".into(),
                gsr_codec.to_string(),
                "-q".into(),
                gsr_qual.to_string(),
                "-cursor".into(),
                "no".into(),
            ];
            if let Some(audio) = &input.audio_source {
                cmd.extend(["-a".into(), audio.clone()]);
            }
            cmd.extend(["-o".into(), out_path.clone()]);
            return RecordingPlan {
                cmd,
                env: Vec::new(),
                output_path: out_path,
                fps,
                source: source.to_string(),
                encoder: format!("gsr:{}", gsr_codec),
                width: rw,
                height: rh,
                audio_source: input.audio_source.clone(),
                pip: input.pip.clone(),
                stop_signal: Some(libc::SIGINT),
            };
        }
    }

    // ffmpeg path.
    let mut env: Vec<(String, String)> = Vec::new();
    let mut cmd: Vec<String> = vec![
        input.ffmpeg_bin.to_string(),
        "-hide_banner".into(),
        "-loglevel".into(),
        "warning".into(),
    ];
    let queue_args: Vec<String> = if queue_ok(input.ffmpeg_bin) {
        vec!["-thread_queue_size".into(), "1024".into()]
    } else {
        Vec::new()
    };

    if encoder == "h264_vaapi" || encoder == "hevc_vaapi" {
        let va_node = vdev
            .clone()
            .unwrap_or_else(|| "/dev/dri/renderD128".to_string());
        cmd.extend([
            "-init_hw_device".into(),
            format!("vaapi=va:{}", va_node),
            "-filter_hw_device".into(),
            "va".into(),
        ]);
    }

    if source == "window" {
        let disp = input
            .display
            .map(|d| d.to_string())
            .or_else(|| std::env::var("DISPLAY").ok())
            .unwrap_or_else(|| ":0".to_string());
        cmd.extend(["-f".into(), "x11grab".into()]);
        cmd.extend(queue_args.iter().cloned());
        cmd.extend([
            "-draw_mouse".into(),
            "0".into(),
            "-framerate".into(),
            fps.to_string(),
            "-window_id".into(),
            input.window_id.unwrap_or(0).to_string(),
            "-i".into(),
            disp,
        ]);
    } else if input.vfio_mode {
        let node = match input.v4l2_device {
            Some(dev) if !dev.is_empty() => dev.to_string(),
            _ => {
                // default_preload_node(model, input_index): clamp the
                // duo input index into the node list (CAM_NODE fallback
                // when the list is empty).
                if input.preload_nodes.is_empty() {
                    "/dev/video65".to_string()
                } else {
                    let idx = (input.duo_input.max(0) as usize).min(input.preload_nodes.len() - 1);
                    input.preload_nodes[idx].to_string()
                }
            }
        };
        if let Some(lib) = input.preload_library {
            env.push(("LD_PRELOAD".to_string(), lib.to_string()));
        }
        if input.shm_name.is_some() {
            env.extend(input.shm_env.iter().cloned());
        }
        cmd.extend(["-f".into(), "v4l2".into()]);
        cmd.extend(queue_args.iter().cloned());
        cmd.extend([
            "-input_format".into(),
            "yuyv422".into(),
            "-framerate".into(),
            fps.to_string(),
            "-video_size".into(),
            format!("{}x{}", even_w, even_h),
            "-i".into(),
            node,
        ]);
    } else {
        let node = match input.v4l2_device {
            Some(dev) if !dev.is_empty() => dev.to_string(),
            _ => input.default_v4l2_node.to_string(),
        };
        cmd.extend(["-f".into(), "v4l2".into()]);
        cmd.extend(queue_args.iter().cloned());
        cmd.extend([
            "-framerate".into(),
            fps.to_string(),
            "-video_size".into(),
            format!("{}x{}", even_w, even_h),
            "-i".into(),
            node,
        ]);
    }

    // PiP webcam input.
    if let Some(pip) = &input.pip {
        if let Some(lib) = &pip.preload_library {
            let merged = match env.iter().find(|(k, _)| k == "LD_PRELOAD") {
                Some((_, v)) if !v.is_empty() => format!("{}:{}", v, lib),
                _ => lib.clone(),
            };
            env.retain(|(k, _)| k != "LD_PRELOAD");
            env.push(("LD_PRELOAD".to_string(), merged));
        }
        cmd.extend(["-f".into(), "v4l2".into()]);
        cmd.extend(queue_args.iter().cloned());
        cmd.extend([
            "-input_format".into(),
            "yuyv422".into(),
            "-framerate".into(),
            pip.fps.max(1).to_string(),
            "-i".into(),
            pip.node.clone(),
        ]);
    }

    if let Some(audio) = &input.audio_source {
        cmd.extend(["-f".into(), "pulse".into()]);
        cmd.extend(queue_args.iter().cloned());
        cmd.extend(["-i".into(), audio.clone()]);
    }

    // Video filter chain (with optional PiP overlay graph).
    let video_filter = |chain: &str, use_vaapi_overlay: bool| -> Vec<String> {
        let Some(pip) = &input.pip else {
            return vec!["-vf".into(), chain.to_string()];
        };
        let (ox, oy, pw, ph) = match pip.rect {
            Some((rx, ry, rw, rh)) => {
                let pw = (rw.max(2)) & !1;
                let ph = (rh.max(2)) & !1;
                (rx.max(0), ry.max(0), pw, ph)
            }
            None => {
                let (_x, _y, pw0, ph0) = pip_geometry(pip, even_w, even_h, 16.0 / 9.0);
                let pw = (pw0.max(2)) & !1;
                let ph = (ph0.max(2)) & !1;
                let margin = (even_w as f64 * pip.margin_pct / 100.0).round() as i64;
                let corner = if PIP_CORNERS.contains(&pip.corner.as_str()) {
                    pip.corner.as_str()
                } else {
                    "br"
                };
                let ox = if corner == "br" || corner == "tr" {
                    (even_w - pw - margin).max(0)
                } else {
                    margin
                };
                let oy = if corner == "br" || corner == "bl" {
                    (even_h - ph - margin).max(0)
                } else {
                    margin
                };
                (ox, oy, pw, ph)
            }
        };
        let scale = format!("{}:{}", pw, ph);
        let graph = if use_vaapi_overlay {
            format!(
                "[0:v]setpts=PTS-STARTPTS,{}[main];[1:v]setpts=PTS-STARTPTS,scale={},format=nv12,hwupload[pip];[main][pip]overlay_vaapi=x={}:y={}:eof_action=pass[v]",
                chain, scale, ox, oy
            )
        } else {
            format!(
                "[0:v]setpts=PTS-STARTPTS[main];[1:v]setpts=PTS-STARTPTS,scale={}[pip];[main][pip]overlay=x={}:y={}:eof_action=pass:shortest=0:repeatlast=1,{}[v]",
                scale, ox, oy, chain
            )
        };
        let mut args = vec!["-filter_complex".into(), graph, "-map".into(), "[v]".into()];
        if input.audio_source.is_some() {
            args.extend(["-map".into(), "2:a".into()]);
        }
        args
    };

    if encoder == "h264_vaapi" || encoder == "hevc_vaapi" {
        cmd.extend(video_filter(
            "scale=trunc(iw/2)*2:trunc(ih/2)*2,format=nv12,hwupload",
            true,
        ));
        cmd.extend([
            "-c:v".into(),
            encoder.clone(),
            "-qp".into(),
            qp_val.to_string(),
        ]);
    } else if encoder == "h264_nvenc" || encoder == "hevc_nvenc" {
        cmd.extend(video_filter(
            "scale=trunc(iw/2)*2:trunc(ih/2)*2,format=yuv420p",
            false,
        ));
        cmd.extend([
            "-c:v".into(),
            encoder.clone(),
            "-preset".into(),
            "p4".into(),
            "-rc".into(),
            "constqp".into(),
            "-qp".into(),
            qp_val.to_string(),
        ]);
    } else {
        cmd.extend(video_filter(
            "scale=trunc(iw/2)*2:trunc(ih/2)*2,format=yuv420p",
            false,
        ));
        cmd.extend([
            "-c:v".into(),
            encoder.clone(),
            "-preset".into(),
            "veryfast".into(),
            "-crf".into(),
            crf_val.to_string(),
        ]);
    }

    cmd.extend(["-r".into(), fps.to_string()]);

    if input.audio_source.is_some() {
        cmd.extend([
            "-c:a".into(),
            "aac".into(),
            "-b:a".into(),
            "192k".into(),
            "-ar".into(),
            "48000".into(),
        ]);
    }

    if container == "mp4" {
        cmd.extend(["-movflags".into(), "+faststart".into()]);
    }

    cmd.extend(["-y".into(), out_path.clone()]);

    RecordingPlan {
        cmd,
        env,
        output_path: out_path,
        fps,
        source: source.to_string(),
        encoder,
        width: even_w,
        height: even_h,
        audio_source: input.audio_source.clone(),
        pip: input.pip.clone(),
        stop_signal: None,
    }
}

/// `build_recording_plan` production wrapper.
pub fn build_recording_plan(input: &PlanInput<'_>) -> RecordingPlan {
    let stamp = chrono_free_timestamp();
    build_recording_plan_with(
        input,
        resolve_encoder,
        supports_input_thread_queue,
        find_vaapi_device,
        find_gpu_screen_recorder,
        |p| Path::new(p).exists(),
        &stamp,
    )
}

/// `EverLiveRecorder` — ffmpeg child-process manager with the Python
/// start/poll/stop semantics ('q' stdin, then SIGINT/SIGTERM/SIGKILL
/// escalation, log tail on failure).
pub struct Recorder {
    proc: Option<Child>,
    plan: Option<RecordingPlan>,
    started_at: Option<Instant>,
    log_path: PathBuf,
    pub last_error: String,
}

impl Recorder {
    pub fn new(log_path: PathBuf) -> Self {
        Recorder {
            proc: None,
            plan: None,
            started_at: None,
            log_path,
            last_error: String::new(),
        }
    }

    pub fn is_recording(&mut self) -> bool {
        match &mut self.proc {
            Some(p) => matches!(p.try_wait(), Ok(None)),
            None => false,
        }
    }

    pub fn elapsed_seconds(&self) -> f64 {
        match (self.started_at, &self.proc) {
            (Some(t), Some(_)) => t.elapsed().as_secs_f64(),
            _ => 0.0,
        }
    }

    pub fn file_size_bytes(&self) -> i64 {
        self.plan
            .as_ref()
            .and_then(|p| std::fs::metadata(&p.output_path).ok())
            .map(|m| m.len() as i64)
            .unwrap_or(0)
    }

    pub fn output_path(&self) -> Option<&str> {
        self.plan.as_ref().map(|p| p.output_path.as_str())
    }

    fn read_log_tail(&self, max_lines: usize) -> String {
        let Ok(content) = std::fs::read_to_string(&self.log_path) else {
            return String::new();
        };
        let lines: Vec<&str> = content
            .lines()
            .map(|l| l.trim())
            .filter(|l| !l.is_empty())
            .collect();
        let start = lines.len().saturating_sub(max_lines);
        lines[start..].join(" | ")
    }

    /// `start()`: spawn the recorder, catch immediate startup failures.
    pub fn start(&mut self, plan: RecordingPlan, startup_check: Duration) -> (bool, String) {
        if self.is_recording() {
            return (true, "Recording is already running.".to_string());
        }
        let ffmpeg_bin = plan.cmd.first().cloned().unwrap_or_else(|| "ffmpeg".into());
        if which(&ffmpeg_bin).is_none() {
            self.last_error = "ffmpeg was not found in PATH.".to_string();
            return (false, self.last_error.clone());
        }
        self.last_error = String::new();
        if let Some(parent) = Path::new(&plan.output_path).parent() {
            if !parent.as_os_str().is_empty() {
                if let Err(e) = std::fs::create_dir_all(parent) {
                    self.last_error = format!("Could not create recording directory: {}", e);
                    return (false, self.last_error.clone());
                }
            }
        }
        if let Some(parent) = self.log_path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let log_file = std::fs::File::create(&self.log_path).ok();

        let mut command = Command::new(&plan.cmd[0]);
        command
            .args(&plan.cmd[1..])
            .stdin(Stdio::piped())
            .stdout(Stdio::null());
        match log_file {
            Some(f) => {
                command.stderr(Stdio::from(f));
            }
            None => {
                command.stderr(Stdio::null());
            }
        }
        for (k, v) in &plan.env {
            command.env(k, v);
        }
        // start_new_session=True equivalent.
        {
            use std::os::unix::process::CommandExt;
            command.process_group(0);
        }

        let mut child = match command.spawn() {
            Ok(c) => c,
            Err(e) => {
                self.last_error = format!("Failed to launch ffmpeg: {}", e);
                return (false, self.last_error.clone());
            }
        };
        self.started_at = Some(Instant::now());

        if !startup_check.is_zero() {
            std::thread::sleep(startup_check);
        }
        match child.try_wait() {
            Ok(Some(status)) => {
                let tail = self.read_log_tail(8);
                self.last_error = if tail.is_empty() {
                    format!("ffmpeg exited immediately with code {}", status)
                } else {
                    tail
                };
                self.proc = None;
                self.plan = None;
                (false, self.last_error.clone())
            }
            Ok(None) => {
                self.proc = Some(child);
                self.plan = Some(plan);
                let name = self
                    .plan
                    .as_ref()
                    .and_then(|p| Path::new(&p.output_path).file_name())
                    .map(|n| n.to_string_lossy().to_string())
                    .unwrap_or_default();
                (true, format!("Recording started → {}", name))
            }
            Err(e) => {
                self.last_error = format!("Failed to poll ffmpeg: {}", e);
                (false, self.last_error.clone())
            }
        }
    }

    /// `poll()`: true while recording; records errors if it died.
    pub fn poll(&mut self) -> bool {
        let Some(p) = &mut self.proc else {
            return false;
        };
        match p.try_wait() {
            Ok(None) => true,
            Ok(Some(status)) => {
                if !status.success() {
                    let tail = self.read_log_tail(8);
                    self.last_error = if tail.is_empty() {
                        format!("ffmpeg exited unexpectedly (code {})", status)
                    } else {
                        tail
                    };
                }
                self.proc = None;
                false
            }
            Err(_) => {
                self.proc = None;
                false
            }
        }
    }

    /// `stop()`: gracefully finalize so container headers flush — write
    /// 'q' to ffmpeg's stdin (or send the plan's stop_signal), wait 4 s,
    /// then escalate SIGINT → SIGTERM → SIGKILL like the Python original.
    pub fn stop(&mut self) -> (bool, String) {
        let Some(mut proc) = self.proc.take() else {
            return (false, "No active recording.".to_string());
        };
        let plan = self.plan.take();
        let stop_signal = plan.as_ref().and_then(|p| p.stop_signal);

        if matches!(proc.try_wait(), Ok(None)) {
            let pid = proc.id() as i32;
            if let Some(sig) = stop_signal {
                unsafe {
                    // SAFETY: kill(2) with the child's own process group
                    // (created via process_group(0) at spawn) and a
                    // standard signal number.
                    libc::kill(-pid, sig);
                }
            } else if let Some(mut stdin) = proc.stdin.take() {
                use std::io::Write;
                // Writing 'q' lets ffmpeg write the MKV cue / MP4 moov
                // atom cleanly.
                let _ = stdin.write_all(b"q\n");
                let _ = stdin.flush();
            }
            let deadline = Instant::now() + Duration::from_secs(4);
            loop {
                match proc.try_wait() {
                    Ok(Some(_)) => break,
                    Ok(None) => {
                        if Instant::now() >= deadline {
                            break;
                        }
                        std::thread::sleep(Duration::from_millis(50));
                    }
                    Err(_) => break,
                }
            }
            if matches!(proc.try_wait(), Ok(None)) {
                for sig in [libc::SIGINT, libc::SIGTERM] {
                    unsafe {
                        // SAFETY: same process-group contract as above.
                        libc::kill(-pid, sig);
                    }
                    let deadline = Instant::now() + Duration::from_secs(2);
                    loop {
                        match proc.try_wait() {
                            Ok(Some(_)) => break,
                            Ok(None) => {
                                if Instant::now() >= deadline {
                                    break;
                                }
                                std::thread::sleep(Duration::from_millis(50));
                            }
                            Err(_) => break,
                        }
                    }
                    if !matches!(proc.try_wait(), Ok(None)) {
                        break;
                    }
                }
            }
            if matches!(proc.try_wait(), Ok(None)) {
                unsafe {
                    // SAFETY: last-resort kill of the recorder's own
                    // process group after the grace periods expired.
                    libc::kill(-pid, libc::SIGKILL);
                }
                let _ = proc.wait();
            }
        }

        let path = plan
            .as_ref()
            .map(|p| p.output_path.clone())
            .unwrap_or_default();
        let size_txt = format_bytes(self.file_size_bytes());
        if !path.is_empty() && Path::new(&path).is_file() {
            let name = Path::new(&path)
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_default();
            (true, format!("Saved {} ({})", name, size_txt))
        } else {
            (true, "Recording stopped.".to_string())
        }
    }
}

impl Drop for Recorder {
    fn drop(&mut self) {
        if self.proc.is_some() {
            self.stop();
        }
    }
}

/// Live capture parameters for `plan_input_from_hub` (bundled to keep
/// the argument count sane; mirrors the Python kwargs).
pub struct HubRecordParams<'a> {
    pub model: &'a str,
    pub width: i64,
    pub height: i64,
    pub source_fps: f64,
    pub framegen_mode: &'a str,
    pub fg_multiplier: i64,
    pub window_id: Option<u64>,
    pub audio_source: Option<String>,
    pub v4l2_device: Option<&'a str>,
    pub preload_library: Option<&'a str>,
    pub shm_name: Option<&'a str>,
    pub default_v4l2_node: &'a str,
    pub preload_nodes: &'a [&'a str],
    pub shm_env: Vec<(String, String)>,
}

/// Build a PlanInput from the current Hub state (settings + telemetry).
/// The media node parameters come from the card profile; the caller
/// fills them per selected card.
pub fn plan_input_from_hub<'a>(
    settings: &'a Settings,
    params: HubRecordParams<'a>,
) -> PlanInput<'a> {
    PlanInput {
        output_dir: &settings.rec_dir,
        model: params.model,
        duo_input: settings.duo_input,
        vfio_mode: true,
        v4l2_device: params.v4l2_device,
        preload_library: params.preload_library,
        shm_name: params.shm_name,
        width: params.width,
        height: params.height,
        source_fps: params.source_fps,
        fps_setting: &settings.rec_fps,
        source_setting: &settings.rec_source,
        framegen_mode: params.framegen_mode,
        fg_multiplier: params.fg_multiplier,
        encoder_setting: &settings.rec_encoder,
        quality_setting: &settings.rec_quality,
        container_format: &settings.rec_format,
        window_id: params.window_id,
        window_rect: None,
        display: None,
        audio_source: params.audio_source,
        vaapi_device: None,
        resolved_encoder: None,
        filename: None,
        ffmpeg_bin: "ffmpeg",
        gsr_bin: None,
        pip: None,
        default_v4l2_node: params.default_v4l2_node,
        preload_nodes: params.preload_nodes,
        shm_env: params.shm_env,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fps_resolution_matches_python() {
        // Explicit values clamp to [24, 240].
        assert_eq!(resolve_recording_fps("60", 60.0, "off", 2), 60);
        assert_eq!(resolve_recording_fps("10", 60.0, "off", 2), 24);
        assert_eq!(resolve_recording_fps("999", 60.0, "off", 2), 240);
        // Auto follows the source rate.
        assert_eq!(resolve_recording_fps("auto", 59.94, "off", 2), 60);
        assert_eq!(resolve_recording_fps("auto", 30.0, "off", 2), 30);
        // Auto with FrameGen multiplies.
        assert_eq!(resolve_recording_fps("auto", 60.0, "2x", 2), 120);
        assert_eq!(resolve_recording_fps("auto", 60.0, "4x", 4), 240);
        // FrameGen off/None does not multiply.
        assert_eq!(resolve_recording_fps("auto", 60.0, "off", 2), 60);
        assert_eq!(resolve_recording_fps("auto", 60.0, "none", 2), 60);
        // Low source fps falls back to 60.
        assert_eq!(resolve_recording_fps("auto", 10.0, "off", 2), 60);
        // Garbage setting falls through to auto behavior.
        assert_eq!(resolve_recording_fps("bogus", 60.0, "off", 2), 60);
    }

    #[test]
    fn capture_source_resolution_matches_python() {
        // Explicit shm always wins.
        assert_eq!(
            resolve_capture_source("shm", true, Some(1), Some(":0")),
            "shm"
        );
        // Explicit window requires a valid window + display.
        assert_eq!(
            resolve_capture_source("window", false, Some(1), Some(":0")),
            "window"
        );
        assert_eq!(
            resolve_capture_source("window", false, None, Some(":0")),
            "shm"
        );
        assert_eq!(
            resolve_capture_source("window", false, Some(1), Some("")),
            "shm"
        );
        // Auto: window only when framegen active and window valid.
        assert_eq!(
            resolve_capture_source("auto", true, Some(1), Some(":0")),
            "window"
        );
        assert_eq!(
            resolve_capture_source("auto", false, Some(1), Some(":0")),
            "shm"
        );
        assert_eq!(
            resolve_capture_source("auto", true, None, Some(":0")),
            "shm"
        );
    }

    #[test]
    fn fps_options_filter_by_refresh() {
        // 60 Hz display: limit = 62 -> auto/60/30 remain.
        let opts = fps_options_for_refresh(60.0);
        let keys: Vec<&str> = opts.iter().map(|(_, k)| *k).collect();
        assert_eq!(keys, vec!["auto", "60", "30"]);
        // 144 Hz display: limit 146 -> auto/144/120/60/30.
        let opts = fps_options_for_refresh(144.0);
        let keys: Vec<&str> = opts.iter().map(|(_, k)| *k).collect();
        assert_eq!(keys, vec!["auto", "144", "120", "60", "30"]);
        // No refresh info: all options.
        assert_eq!(fps_options_for_refresh(0.0).len(), 7);
        // Very low refresh degrades to the fallback triple.
        let opts = fps_options_for_refresh(1.0);
        let keys: Vec<&str> = opts.iter().map(|(_, k)| *k).collect();
        assert_eq!(keys, vec!["auto", "60", "30"]);
    }

    #[test]
    fn slug_and_output_path_match_python() {
        assert_eq!(re_sub_slug("gc573"), "GC573");
        assert_eq!(re_sub_slug("gc570d"), "GC570D");
        assert_eq!(re_sub_slug(""), "CAPTURE");
        assert_eq!(re_sub_slug("hws-uhd!"), "HWSUHD");

        // Unique path: no collision -> plain name.
        let p = unique_output_path_with(
            "/tmp/rec",
            "gc573",
            60,
            "mkv",
            None,
            "20240101_120000",
            |_| false,
        );
        assert_eq!(p, "/tmp/rec/EverLive_GC573_20240101_120000_60fps.mkv");
        // Collision -> _1 suffix.
        let p = unique_output_path_with(
            "/tmp/rec",
            "gc573",
            60,
            "mkv",
            None,
            "20240101_120000",
            |path| path.ends_with("60fps.mkv"),
        );
        assert_eq!(p, "/tmp/rec/EverLive_GC573_20240101_120000_60fps_1.mkv");
        // Explicit filename without extension gets the container ext.
        let p =
            unique_output_path_with("/tmp/rec", "gc573", 60, "mp4", Some("clip"), "s", |_| false);
        assert_eq!(p, "/tmp/rec/clip.mp4");
        // mp4 ext clean; anything else -> mkv.
        let p = unique_output_path_with("/tmp/rec", "gc573", 60, "MP4", None, "s", |_| false);
        assert!(p.ends_with(".mp4"));
        let p = unique_output_path_with("/tmp/rec", "gc573", 60, "avi", None, "s", |_| false);
        assert!(p.ends_with(".mkv"));
    }

    #[test]
    fn pip_geometry_matches_python() {
        let pip = PipOverlay::default(); // br, 25%, margin 2.5%
        let (x, y, w, h) = pip_geometry(&pip, 1920, 1080, 16.0 / 9.0);
        assert_eq!(w, 480); // 1920*25/100 = 480 (even)
        assert_eq!(h, 270); // 480/(16/9) = 270 (even)
        let margin = (1920.0f64 * 2.5 / 100.0).round() as i64; // 48
        assert_eq!(x, 1920 - 480 - margin);
        assert_eq!(y, 1080 - 270 - margin);
        // Top-left corner.
        let pip_tl = PipOverlay {
            corner: "tl".into(),
            ..PipOverlay::default()
        };
        let (x, y, _, _) = pip_geometry(&pip_tl, 1920, 1080, 16.0 / 9.0);
        assert_eq!((x, y), (margin, margin));
        // Invalid corner falls back to br; size clamps to [5, 50].
        let pip_bad = PipOverlay {
            corner: "middle".into(),
            size_pct: 90,
            ..PipOverlay::default()
        };
        let (x, y, w, _) = pip_geometry(&pip_bad, 1920, 1080, 16.0 / 9.0);
        assert_eq!(w, 960); // clamped to 50%
        assert_eq!(x, 1920 - 960 - margin); // br fallback
        assert!(y > 0);
    }

    #[test]
    fn duration_and_size_formatting_match_python() {
        assert_eq!(format_duration(0.0), "00:00");
        assert_eq!(format_duration(65.0), "01:05");
        assert_eq!(format_duration(3661.0), "01:01:01");
        assert_eq!(format_duration(-5.0), "00:00");
        assert_eq!(format_bytes(0), "0 B");
        assert_eq!(format_bytes(512), "512 B");
        assert_eq!(format_bytes(2048), "2 KB");
        assert_eq!(format_bytes(5 * 1024 * 1024), "5.0 MB");
        assert_eq!(format_bytes(3 * 1024 * 1024 * 1024), "3.0 GB");
    }

    #[test]
    fn ffmpeg_version_parsing() {
        assert_eq!(
            parse_ffmpeg_major("ffmpeg version 6.1.1 Copyright (c) 2000-2023"),
            Some(6)
        );
        assert_eq!(
            parse_ffmpeg_major("ffmpeg version n6.0-3ubuntu1 Copyright"),
            Some(6)
        );
        assert_eq!(parse_ffmpeg_major("ffmpeg version 9.0 Copyright"), Some(9));
        assert_eq!(parse_ffmpeg_major("no version here"), None);
        // Queue support: < 9 true, >= 9 false, unparseable false.
        assert!(supports_input_thread_queue_with("ffmpeg-test-a", |_| {
            Some("ffmpeg version 6.1.1".into())
        }));
        assert!(!supports_input_thread_queue_with("ffmpeg-test-b", |_| {
            Some("ffmpeg version 9.0".into())
        }));
        assert!(!supports_input_thread_queue_with("ffmpeg-test-c", |_| None));
    }

    #[test]
    fn encoder_resolution_fallback_chain() {
        // Requested encoder available -> used.
        let enc = resolve_encoder_with("h264_nvenc", None, |e, _| e == "h264_nvenc");
        assert_eq!(enc, "h264_nvenc");
        // Requested unavailable -> fallback chain order nvenc, vaapi, x264.
        let enc = resolve_encoder_with("h264_nvenc", None, |e, _| e == "libx264");
        assert_eq!(enc, "libx264");
        // Auto picks the first available in chain order.
        let enc = resolve_encoder_with("auto", None, |e, _| e == "h264_vaapi" || e == "libx264");
        assert_eq!(enc, "h264_vaapi");
        // Nothing available -> libx264 last resort.
        let enc = resolve_encoder_with("auto", None, |_, _| false);
        assert_eq!(enc, "libx264");
        // Unknown requested key is treated like auto.
        let enc = resolve_encoder_with("bogus", None, |e, _| e == "libx264");
        assert_eq!(enc, "libx264");
    }

    fn base_plan_input<'a>() -> PlanInput<'a> {
        PlanInput {
            output_dir: "/tmp/rec",
            model: "gc573",
            duo_input: 0,
            vfio_mode: true,
            v4l2_device: Some("/dev/video2"),
            preload_library: Some("/usr/lib/everlive-preload.so"),
            shm_name: Some("everlive_framestore"),
            width: 1920,
            height: 1080,
            source_fps: 60.0,
            fps_setting: "auto",
            source_setting: "shm",
            framegen_mode: "off",
            fg_multiplier: 2,
            encoder_setting: "auto",
            quality_setting: "high",
            container_format: "mkv",
            window_id: None,
            window_rect: None,
            display: Some(":0"),
            audio_source: Some("everlive-capture-audio.monitor".into()),
            vaapi_device: None,
            resolved_encoder: Some("libx264".into()),
            filename: None,
            ffmpeg_bin: "ffmpeg",
            gsr_bin: None,
            pip: None,
            default_v4l2_node: "/dev/video0",
            preload_nodes: &["/dev/video65"],
            shm_env: vec![("EVERLIVE_SHM_NAME".into(), "everlive_framestore".into())],
        }
    }

    fn no_probe_plan(input: &PlanInput<'_>) -> RecordingPlan {
        build_recording_plan_with(
            input,
            |_, _| "libx264".to_string(),
            |_| true,
            || None,
            || None,
            |_| false,
            "20240101_120000",
        )
    }

    #[test]
    fn plan_builds_vfio_shm_ffmpeg_cmd() {
        let input = base_plan_input();
        let plan = no_probe_plan(&input);
        let cmd = plan.cmd.join(" ");
        // Header + v4l2 SHM input with preload env.
        assert!(cmd.starts_with("ffmpeg -hide_banner -loglevel warning"));
        assert!(cmd.contains("-thread_queue_size 1024"), "{}", cmd);
        assert!(cmd.contains("-f v4l2"), "{}", cmd);
        assert!(cmd.contains("-input_format yuyv422"), "{}", cmd);
        assert!(cmd.contains("-video_size 1920x1080"), "{}", cmd);
        assert!(cmd.contains("-i /dev/video2"), "{}", cmd);
        // x264 software encoder path with crf.
        assert!(
            cmd.contains("-c:v libx264 -preset veryfast -crf 18"),
            "{}",
            cmd
        );
        assert!(cmd.contains("-r 60"), "{}", cmd);
        // Pulse audio input + aac.
        assert!(cmd.contains("-f pulse"), "{}", cmd);
        assert!(cmd.contains("-i everlive-capture-audio.monitor"), "{}", cmd);
        assert!(cmd.contains("-c:a aac -b:a 192k -ar 48000"), "{}", cmd);
        // Output.
        assert!(
            cmd.contains("-y /tmp/rec/EverLive_GC573_20240101_120000_60fps.mkv"),
            "{}",
            cmd
        );
        // Env: LD_PRELOAD + SHM env published.
        assert!(plan.env.contains(&(
            "LD_PRELOAD".to_string(),
            "/usr/lib/everlive-preload.so".to_string()
        )));
        assert!(plan.env.contains(&(
            "EVERLIVE_SHM_NAME".to_string(),
            "everlive_framestore".to_string()
        )));
        assert_eq!(plan.fps, 60);
        assert_eq!(plan.source, "shm");
        assert_eq!(plan.encoder, "libx264");
        assert_eq!((plan.width, plan.height), (1920, 1080));
        assert!(plan.stop_signal.is_none());
    }

    #[test]
    fn plan_vaapi_and_nvenc_encoder_args() {
        let mut input = base_plan_input();
        input.resolved_encoder = Some("h264_vaapi".into());
        input.vaapi_device = Some("/dev/dri/renderD128".into());
        let plan = no_probe_plan(&input);
        let cmd = plan.cmd.join(" ");
        assert!(
            cmd.contains("-init_hw_device vaapi=va:/dev/dri/renderD128 -filter_hw_device va"),
            "{}",
            cmd
        );
        assert!(cmd.contains("format=nv12,hwupload"), "{}", cmd);
        assert!(cmd.contains("-c:v h264_vaapi -qp 18"), "{}", cmd);

        let mut input = base_plan_input();
        input.resolved_encoder = Some("hevc_nvenc".into());
        let plan = no_probe_plan(&input);
        let cmd = plan.cmd.join(" ");
        assert!(
            cmd.contains("-c:v hevc_nvenc -preset p4 -rc constqp -qp 18"),
            "{}",
            cmd
        );
    }

    #[test]
    fn plan_window_capture_uses_x11grab() {
        let mut input = base_plan_input();
        input.source_setting = "window";
        input.window_id = Some(0x2a00001);
        input.framegen_mode = "2x";
        let plan = no_probe_plan(&input);
        let cmd = plan.cmd.join(" ");
        assert!(cmd.contains("-f x11grab"), "{}", cmd);
        assert!(cmd.contains("-draw_mouse 0"), "{}", cmd);
        assert!(cmd.contains("-window_id 44040193"), "{}", cmd);
        assert!(cmd.contains("-i :0"), "{}", cmd);
        // FrameGen 2x doubles the auto fps.
        assert_eq!(plan.fps, 120);
        assert!(cmd.contains("-framerate 120"), "{}", cmd);
    }

    #[test]
    fn plan_gsr_path_when_available() {
        let mut input = base_plan_input();
        input.source_setting = "window";
        input.window_id = Some(1);
        input.window_rect = Some((100, 50, 1281, 721)); // odd -> evened
        input.gsr_bin = Some("/usr/bin/gpu-screen-recorder".into());
        input.resolved_encoder = Some("hevc_nvenc".into());
        input.quality_setting = "balanced";
        let plan = no_probe_plan(&input);
        let cmd = plan.cmd.join(" ");
        assert!(
            cmd.starts_with("/usr/bin/gpu-screen-recorder -w 1280x720+100+50"),
            "{}",
            cmd
        );
        assert!(cmd.contains("-k hevc -q medium -cursor no"), "{}", cmd);
        assert!(cmd.contains("-a everlive-capture-audio.monitor"), "{}", cmd);
        assert_eq!(plan.encoder, "gsr:hevc");
        assert_eq!(plan.stop_signal, Some(libc::SIGINT));
        assert_eq!((plan.width, plan.height), (1280, 720));
    }

    #[test]
    fn plan_pip_overlay_graph() {
        let mut input = base_plan_input();
        input.pip = Some(PipOverlay::default());
        let plan = no_probe_plan(&input);
        let cmd = plan.cmd.join(" ");
        // Second v4l2 input for the webcam.
        assert!(cmd.contains("-framerate 30 -i /dev/video65"), "{}", cmd);
        // filter_complex overlay graph with mapped video + audio.
        assert!(cmd.contains("-filter_complex"), "{}", cmd);
        assert!(cmd.contains("overlay=x="), "{}", cmd);
        assert!(cmd.contains("-map [v] -map 2:a"), "{}", cmd);
    }

    #[test]
    fn plan_mp4_faststart_and_no_queue_when_unsupported() {
        let mut input = base_plan_input();
        input.container_format = "mp4";
        let plan = build_recording_plan_with(
            &input,
            |_, _| "libx264".to_string(),
            |_| false, // ffmpeg 9: no -thread_queue_size
            || None,
            || None,
            |_| false,
            "20240101_120000",
        );
        let cmd = plan.cmd.join(" ");
        assert!(!cmd.contains("-thread_queue_size"), "{}", cmd);
        assert!(cmd.contains("-movflags +faststart"), "{}", cmd);
        assert!(plan.output_path.ends_with(".mp4"));
    }

    #[test]
    fn plan_non_vfio_uses_plain_v4l2_node() {
        let mut input = base_plan_input();
        input.vfio_mode = false;
        input.v4l2_device = None;
        let plan = no_probe_plan(&input);
        let cmd = plan.cmd.join(" ");
        assert!(cmd.contains("-i /dev/video0"), "{}", cmd);
        assert!(!cmd.contains("-input_format yuyv422"), "{}", cmd);
        assert!(plan.env.is_empty());
    }

    #[test]
    fn plan_duo_input_selects_preload_node_by_index() {
        // default_preload_node(model, input_index): clamped index into
        // the node list (gc570d has two: video60/video61).
        let mut input = base_plan_input();
        input.v4l2_device = None;
        input.preload_nodes = &["/dev/video60", "/dev/video61"];
        input.duo_input = 0;
        let plan = no_probe_plan(&input);
        assert!(plan.cmd.join(" ").contains("-i /dev/video60"));
        input.duo_input = 1;
        let plan = no_probe_plan(&input);
        assert!(plan.cmd.join(" ").contains("-i /dev/video61"));
        // Out-of-range index clamps to the last node.
        input.duo_input = 7;
        let plan = no_probe_plan(&input);
        assert!(plan.cmd.join(" ").contains("-i /dev/video61"));
        // Negative clamps to the first.
        input.duo_input = -3;
        let plan = no_probe_plan(&input);
        assert!(plan.cmd.join(" ").contains("-i /dev/video60"));
        // Empty list falls back to CAM_NODE.
        input.preload_nodes = &[];
        input.duo_input = 0;
        let plan = no_probe_plan(&input);
        assert!(plan.cmd.join(" ").contains("-i /dev/video65"));
    }

    #[test]
    fn recorder_lifecycle_with_fake_ffmpeg() {
        // A fake "ffmpeg" that sleeps: verifies start/poll/stop plumbing
        // without touching real hardware. The script ignores 'q' and
        // exits on SIGTERM.
        let dir = std::env::temp_dir().join(format!("everlive-hub-rec-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let fake = dir.join("fake-ffmpeg.sh");
        std::fs::write(
            &fake,
            "#!/bin/sh\ntrap 'exit 0' TERM INT\nwhile true; do sleep 0.1; done\n",
        )
        .unwrap();
        {
            use std::os::unix::fs::PermissionsExt;
            let mut perms = std::fs::metadata(&fake).unwrap().permissions();
            perms.set_mode(0o755);
            std::fs::set_permissions(&fake, perms).unwrap();
        }
        let out = dir.join("out.mkv");
        let plan = RecordingPlan {
            cmd: vec![
                fake.to_string_lossy().to_string(),
                "-y".into(),
                out.to_string_lossy().to_string(),
            ],
            env: Vec::new(),
            output_path: out.to_string_lossy().to_string(),
            fps: 60,
            source: "shm".into(),
            encoder: "libx264".into(),
            width: 1920,
            height: 1080,
            audio_source: None,
            pip: None,
            stop_signal: None,
        };
        let mut rec = Recorder::new(dir.join("recorder.log"));
        let (ok, msg) = rec.start(plan, Duration::from_millis(100));
        assert!(ok, "start failed: {}", msg);
        assert!(rec.is_recording());
        assert!(rec.poll());
        let (ok, _msg) = rec.stop();
        assert!(ok);
        assert!(!rec.is_recording());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn recorder_start_fails_without_ffmpeg() {
        let dir = std::env::temp_dir().join(format!("everlive-hub-rec2-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let plan = RecordingPlan {
            cmd: vec!["/nonexistent/ffmpeg-xyz".into()],
            env: Vec::new(),
            output_path: dir.join("out.mkv").to_string_lossy().to_string(),
            fps: 60,
            source: "shm".into(),
            encoder: "libx264".into(),
            width: 1920,
            height: 1080,
            audio_source: None,
            pip: None,
            stop_signal: None,
        };
        let mut rec = Recorder::new(dir.join("recorder.log"));
        let (ok, msg) = rec.start(plan, Duration::ZERO);
        assert!(!ok);
        assert!(msg.contains("not found"), "{}", msg);
        std::fs::remove_dir_all(&dir).ok();
    }
}
