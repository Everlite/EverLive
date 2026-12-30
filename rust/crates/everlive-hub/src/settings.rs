// SPDX-License-Identifier: GPL-2.0-only
//! Hub settings: schema, defaults, validation and persistence.
//!
//! Port of `tools/everlive/viewer_settings.py` (`DEFAULT_SETTINGS`,
//! `load_settings`, `save_settings`). The file format is identical:
//! `~/.config/everlive/settings.json`, a flat JSON object, so the Rust
//! Hub and the Python Hub can share the same settings file during the
//! transition.

use std::path::PathBuf;

/// C `CONFIG_DIR` / `CONFIG_FILE` (viewer_settings.py:98-99).
pub fn config_dir() -> PathBuf {
    if let Ok(home) = std::env::var("HOME") {
        if !home.is_empty() {
            return PathBuf::from(home).join(".config").join("everlive");
        }
    }
    PathBuf::from(".config/everlive")
}

pub fn config_file() -> PathBuf {
    config_dir().join("settings.json")
}

/// Aspect ratio keys (ASPECT_OPTIONS).
pub const ASPECT_KEYS: [&str; 4] = ["auto", "16:9", "4:3", "stretch"];
/// Scale mode keys (SCALE_OPTIONS).
pub const SCALE_KEYS: [&str; 2] = ["fit", "integer"];
/// FrameGen mode keys (FRAMEGEN_OPTIONS).
pub const FRAMEGEN_KEYS: [&str; 4] = ["off", "2x", "3x", "4x"];
/// FrameGen backend keys (FRAMEGEN_BACKEND_OPTIONS).
pub const FG_BACKEND_KEYS: [&str; 2] = ["lsfg", "native"];
/// Audio channel layout keys (AUDIO_CHANNEL_MODES).
pub const AUDIO_CHANNEL_KEYS: [&str; 4] = ["auto", "stereo", "5.1", "7.1"];
/// EDID profile keys (EDID_PROFILES, "custom" handled separately).
pub const EDID_PROFILE_KEYS: [&str; 3] = ["default", "1440p120", "1080p240"];
/// OSD positions (OSD_POSITIONS).
pub const OSD_POSITIONS: [&str; 2] = ["top", "bottom"];
/// UI modes.
pub const UI_MODES: [&str; 2] = ["simple", "advanced"];
/// Recorder enums (everlive_recorder.py REC_*_KEYS, validated in
/// viewer_settings.py load_settings).
pub const REC_FPS_KEYS: [&str; 7] = ["auto", "240", "180", "144", "120", "60", "30"];
pub const REC_SOURCE_KEYS: [&str; 3] = ["auto", "shm", "window"];
pub const REC_ENCODER_KEYS: [&str; 6] = [
    "auto",
    "h264_vaapi",
    "hevc_vaapi",
    "h264_nvenc",
    "hevc_nvenc",
    "libx264",
];
pub const REC_QUALITY_KEYS: [&str; 3] = ["high", "ultra", "balanced"];
pub const REC_FORMAT_KEYS: [&str; 2] = ["mkv", "mp4"];
pub const REC_AUDIO_KEYS: [&str; 3] = ["everlive", "desktop", "mute"];
pub const DEFAULT_REC_DIR: &str = "~/Videos/EverLive";

/// Format a recording directory for display (`$HOME` contracted to `~`,
/// empty replaced with `DEFAULT_REC_DIR`).
pub fn format_rec_dir_display(dir: &str) -> String {
    let trimmed = dir.trim();
    if trimmed.is_empty() {
        return DEFAULT_REC_DIR.to_string();
    }
    if let Ok(home) = std::env::var("HOME") {
        let home = home.trim_end_matches('/');
        if !home.is_empty() {
            if trimmed == home {
                return "~".to_string();
            }
            if let Some(rest) = trimmed.strip_prefix(&format!("{}/", home)) {
                return format!("~/{}", rest);
            }
        }
    }
    trimmed.to_string()
}

/// Legacy FrameGen mode aliases (FRAMEGEN_ALIASES).
pub fn framegen_alias(raw: &str) -> String {
    let lower = raw.to_ascii_lowercase();
    match lower.as_str() {
        "60to120" | "30to60" | "interp" | "interpolation" | "60" | "120" | "adaptive" | "max"
        | "maxhz" | "30" | "ps5" => "2x".to_string(),
        "30to90" => "3x".to_string(),
        "30to120" => "4x".to_string(),
        "none" | "native" => "off".to_string(),
        other => other.to_string(),
    }
}

/// Legacy alias set that implies `fg_dedup = true` when the settings file
/// has no explicit `fg_dedup` key (viewer_settings.py load_settings).
pub fn alias_implies_dedup(raw: &str) -> bool {
    matches!(
        raw.to_ascii_lowercase().as_str(),
        "30to60" | "30to90" | "30to120" | "30" | "ps5" | "adaptive" | "max" | "maxhz"
    )
}

/// Normalize an OSD position (normalize_osd_position).
pub fn normalize_osd_position(pos: &str) -> &'static str {
    let mapped = match pos {
        "tr" | "tl" | "top-right" | "top-left" => "top",
        "br" | "bl" | "bottom-right" | "bottom-left" => "bottom",
        other => other,
    };
    if OSD_POSITIONS.contains(&mapped) {
        if mapped == "bottom" {
            "bottom"
        } else {
            "top"
        }
    } else {
        "top"
    }
}

/// The Hub settings, mirroring `DEFAULT_SETTINGS` key for key.
#[derive(Clone, Debug, PartialEq)]
pub struct Settings {
    pub v4l2_loopback: bool,
    pub aspect_ratio: String,
    pub osd_enabled: bool,
    pub osd_position: String,
    pub quicknav_enabled: bool,
    pub quicknav_fs_only: bool,
    pub audio_tap: bool,
    pub hdr_tonemap: bool,
    pub hdr_exposure: f64,
    pub scale_mode: String,
    pub audio_channels: String,
    pub fg_hud_preset: String,
    pub framegen_mode: String,
    pub fg_multiplier: i64,
    pub fg_backend: String,
    pub fg_dedup: bool,
    pub fg_flow_scale: f64,
    pub fg_perf_mode: bool,
    pub fg_low_latency: bool,
    pub uvc_framegen: bool,
    pub uvc_fg_backend: String,
    pub uvc_fg_multiplier: i64,
    pub uvc_fg_dedup: bool,
    pub uvc_fullscreen_stats: bool,
    pub minimize_to_tray: bool,
    pub duo_input: i64,
    pub duo_edid_bridge: bool,
    pub popout_window: bool,
    pub ui_mode: String,
    pub rec_fps: String,
    pub rec_source: String,
    pub rec_encoder: String,
    pub rec_quality: String,
    pub rec_format: String,
    pub rec_audio: String,
    pub rec_dir: String,
    // Extra keys the Python Hub reads with load_settings().get(...)
    // defaults; kept so a shared settings file round-trips losslessly.
    pub led_mode: i64,
    pub edid_profile: String,
    pub edid_custom_path: String,
    // Window & startup toggles (viewer_ui_panels.py saved_cfg keys).
    pub streamer_mode: bool,
    pub vsync: bool,
    pub fullscreen: bool,
    pub autostart: bool,
    pub reduced_motion: bool,
    // First-run onboarding state (viewer_dialogs.py saved_cfg keys).
    pub onboarding_dismissed: bool,
    pub onboarding_completed: bool,
    // Card selection & audio volume (persisted by Python Hub too).
    pub volume: f64,
    pub card_pci: String,
}

impl Default for Settings {
    /// `DEFAULT_SETTINGS` (viewer_settings.py:263) plus the extra keys the
    /// launcher reads with their Python defaults.
    fn default() -> Self {
        Settings {
            v4l2_loopback: false,
            aspect_ratio: "auto".into(),
            osd_enabled: true,
            osd_position: "top".into(),
            quicknav_enabled: true,
            quicknav_fs_only: false,
            audio_tap: false,
            hdr_tonemap: true,
            hdr_exposure: 0.0,
            scale_mode: "fit".into(),
            audio_channels: "auto".into(),
            fg_hud_preset: "auto".into(),
            framegen_mode: "off".into(),
            fg_multiplier: 2,
            fg_backend: "lsfg".into(),
            fg_dedup: false,
            fg_flow_scale: 1.0,
            fg_perf_mode: false,
            fg_low_latency: true,
            uvc_framegen: false,
            uvc_fg_backend: "native".into(),
            uvc_fg_multiplier: 2,
            uvc_fg_dedup: true,
            uvc_fullscreen_stats: true,
            minimize_to_tray: true,
            duo_input: 0,
            duo_edid_bridge: true,
            popout_window: false,
            ui_mode: "simple".into(),
            rec_fps: "auto".into(),
            rec_source: "auto".into(),
            rec_encoder: "auto".into(),
            rec_quality: "high".into(),
            rec_format: "mkv".into(),
            rec_audio: "everlive".into(),
            rec_dir: DEFAULT_REC_DIR.into(),
            led_mode: 4,
            edid_profile: "default".into(),
            edid_custom_path: String::new(),
            streamer_mode: false,
            vsync: true,
            fullscreen: false,
            autostart: false,
            reduced_motion: false,
            onboarding_dismissed: false,
            onboarding_completed: false,
            volume: 1.0,
            card_pci: String::new(),
        }
    }
}

fn get_str<'a>(json: &'a str, key: &str, scratch: &'a mut [u8]) -> Option<String> {
    let n = everlive_core::json::json_get_string(json, key, scratch)?;
    let raw = std::str::from_utf8(&scratch[..n]).ok()?;
    // The core parser returns the raw (still escaped) string body; the
    // Python Hub's json.load unescapes, so match that behavior here.
    Some(crate::ipc::json_unescape(raw))
}

/// Load and validate settings, mirroring `load_settings()` exactly:
/// unknown/missing keys fall back to defaults, wrong types are replaced,
/// enums are clamped to their key sets, numbers are range-clamped, and
/// legacy FrameGen aliases migrate.
pub fn load() -> Settings {
    load_from(&config_file())
}

/// Load settings from an explicit file path (testable without touching
/// the process-wide HOME env var).
pub fn load_from(path: &std::path::Path) -> Settings {
    let mut s = Settings::default();
    let Ok(raw) = std::fs::read_to_string(path) else {
        return s;
    };
    if raw.len() >= everlive_core::json::JSON_MAX_INPUT {
        return s;
    }
    let mut scratch = [0u8; 4096];
    let json = raw.as_str();

    // Helper macros keep the port readable; each mirrors one Python line.
    macro_rules! bool_key {
        ($field:ident, $key:literal, $default:expr) => {
            if let Some(v) = everlive_core::json::json_get_bool(json, $key) {
                s.$field = v;
            } else {
                s.$field = $default;
            }
        };
    }
    macro_rules! str_key {
        ($field:ident, $key:literal, $default:expr) => {
            if let Some(v) = get_str(json, $key, &mut scratch) {
                s.$field = v;
            } else {
                s.$field = $default.to_string();
            }
        };
    }
    macro_rules! enum_key {
        ($field:ident, $key:literal, $keys:expr, $default:expr) => {
            let mut v = $default.to_string();
            if let Some(got) = get_str(json, $key, &mut scratch) {
                if $keys.contains(&got.as_str()) {
                    v = got;
                }
            }
            s.$field = v;
        };
    }

    bool_key!(v4l2_loopback, "v4l2_loopback", false);
    enum_key!(aspect_ratio, "aspect_ratio", ASPECT_KEYS, "auto");
    bool_key!(osd_enabled, "osd_enabled", true);
    {
        let mut pos = "top".to_string();
        if let Some(got) = get_str(json, "osd_position", &mut scratch) {
            pos = normalize_osd_position(&got).to_string();
        }
        s.osd_position = pos;
    }
    bool_key!(quicknav_enabled, "quicknav_enabled", true);
    bool_key!(quicknav_fs_only, "quicknav_fs_only", false);
    bool_key!(audio_tap, "audio_tap", false);
    bool_key!(hdr_tonemap, "hdr_tonemap", true);
    s.hdr_exposure = everlive_core::json::json_get_double(json, "hdr_exposure")
        .unwrap_or(0.0)
        .clamp(-2.0, 2.0);
    enum_key!(scale_mode, "scale_mode", SCALE_KEYS, "fit");
    enum_key!(audio_channels, "audio_channels", AUDIO_CHANNEL_KEYS, "auto");
    str_key!(fg_hud_preset, "fg_hud_preset", "auto");

    // FrameGen mode with legacy alias migration (load_settings).
    let has_dedup = everlive_core::json::json_has_top_level_key(json, "fg_dedup");
    let raw_fg = get_str(json, "framegen_mode", &mut scratch)
        .unwrap_or_else(|| "off".to_string())
        .to_ascii_lowercase();
    if !has_dedup && alias_implies_dedup(&raw_fg) {
        s.fg_dedup = true;
    }
    let fg_mode = framegen_alias(&raw_fg);
    s.framegen_mode = if FRAMEGEN_KEYS.contains(&fg_mode.as_str()) {
        fg_mode
    } else {
        "off".to_string()
    };
    if s.framegen_mode.len() == 2 && s.framegen_mode.ends_with('x') {
        if let Ok(m) = s.framegen_mode[..1].parse::<i64>() {
            s.fg_multiplier = m;
        }
    } else {
        s.fg_multiplier = everlive_core::json::json_get_long(json, "fg_multiplier")
            .unwrap_or(2)
            .clamp(2, 4);
    }
    if !has_dedup {
        // keep the alias-implied value; otherwise read the key
    } else {
        bool_key!(fg_dedup, "fg_dedup", false);
    }
    s.fg_flow_scale = everlive_core::json::json_get_double(json, "fg_flow_scale")
        .unwrap_or(1.0)
        .clamp(0.5, 1.0);
    bool_key!(fg_perf_mode, "fg_perf_mode", false);
    bool_key!(fg_low_latency, "fg_low_latency", true);
    {
        let backend = get_str(json, "fg_backend", &mut scratch)
            .unwrap_or_else(|| "lsfg".to_string())
            .to_ascii_lowercase();
        s.fg_backend = if FG_BACKEND_KEYS.contains(&backend.as_str()) {
            backend
        } else {
            "lsfg".to_string()
        };
    }
    bool_key!(uvc_framegen, "uvc_framegen", false);
    {
        let backend = get_str(json, "uvc_fg_backend", &mut scratch)
            .unwrap_or_else(|| "native".to_string())
            .to_ascii_lowercase();
        s.uvc_fg_backend = if backend == "native" || backend == "lsfg" {
            backend
        } else {
            "native".to_string()
        };
    }
    s.uvc_fg_multiplier = everlive_core::json::json_get_long(json, "uvc_fg_multiplier")
        .unwrap_or(2)
        .clamp(2, 4);
    bool_key!(uvc_fg_dedup, "uvc_fg_dedup", true);
    bool_key!(uvc_fullscreen_stats, "uvc_fullscreen_stats", true);
    bool_key!(minimize_to_tray, "minimize_to_tray", true);
    s.duo_input = match everlive_core::json::json_get_long(json, "duo_input") {
        Some(0) => 0,
        Some(1) => 1,
        _ => 0,
    };
    bool_key!(duo_edid_bridge, "duo_edid_bridge", true);
    bool_key!(popout_window, "popout_window", false);
    enum_key!(ui_mode, "ui_mode", UI_MODES, "simple");
    enum_key!(rec_fps, "rec_fps", REC_FPS_KEYS, "auto");
    enum_key!(rec_source, "rec_source", REC_SOURCE_KEYS, "auto");
    enum_key!(rec_encoder, "rec_encoder", REC_ENCODER_KEYS, "auto");
    enum_key!(rec_quality, "rec_quality", REC_QUALITY_KEYS, "high");
    enum_key!(rec_format, "rec_format", REC_FORMAT_KEYS, "mkv");
    enum_key!(rec_audio, "rec_audio", REC_AUDIO_KEYS, "everlive");
    str_key!(rec_dir, "rec_dir", DEFAULT_REC_DIR);
    if s.rec_dir.trim().is_empty() {
        s.rec_dir = DEFAULT_REC_DIR.to_string();
    }
    s.led_mode = everlive_core::json::json_get_long(json, "led_mode").unwrap_or(4);
    // "bitstream" migrates to the unified default profile.
    let edid = get_str(json, "edid_profile", &mut scratch).unwrap_or_else(|| "default".to_string());
    s.edid_profile = if edid == "bitstream" {
        "default".to_string()
    } else {
        edid
    };
    str_key!(edid_custom_path, "edid_custom_path", "");
    bool_key!(streamer_mode, "streamer_mode", false);
    bool_key!(vsync, "vsync", true);
    bool_key!(fullscreen, "fullscreen", false);
    bool_key!(autostart, "autostart", false);
    bool_key!(reduced_motion, "reduced_motion", false);
    bool_key!(onboarding_dismissed, "onboarding_dismissed", false);
    bool_key!(onboarding_completed, "onboarding_completed", false);
    s.volume = everlive_core::json::json_get_double(json, "volume")
        .unwrap_or(1.0)
        .clamp(0.0, 1.5);
    str_key!(card_pci, "card_pci", "");
    s
}

fn json_escape(s: &str) -> String {
    // json_escape_into NUL-terminates and truncates at dst capacity, so
    // chunk the input and measure each chunk by scanning for the NUL.
    let mut out = String::with_capacity(s.len() + 8);
    let mut buf = [0u8; 4096];
    for chunk in s.as_bytes().chunks(buf.len() / 2) {
        let text = std::str::from_utf8(chunk).unwrap_or("");
        everlive_core::json::json_escape_into(&mut buf, text);
        let n = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
        out.push_str(std::str::from_utf8(&buf[..n]).unwrap_or(""));
    }
    out
}

/// Serialize the settings as the flat JSON object the Python Hub writes
/// (`json.dump(cur, f, indent=2)` shape: 2-space indent, one key per line).
pub fn to_json(s: &Settings) -> String {
    let mut w = String::with_capacity(2048);
    w.push_str("{\n");
    let mut first = true;
    let mut entry = |w: &mut String, key: &str, val: String| {
        if !first {
            w.push_str(",\n");
        }
        first = false;
        w.push_str(&format!("  \"{}\": {}", key, val));
    };
    let b = |v: bool| if v { "true" } else { "false" }.to_string();
    let q = |v: &str| format!("\"{}\"", json_escape(v));
    entry(&mut w, "v4l2_loopback", b(s.v4l2_loopback));
    entry(&mut w, "aspect_ratio", q(&s.aspect_ratio));
    entry(&mut w, "osd_enabled", b(s.osd_enabled));
    entry(&mut w, "osd_position", q(&s.osd_position));
    entry(&mut w, "quicknav_enabled", b(s.quicknav_enabled));
    entry(&mut w, "quicknav_fs_only", b(s.quicknav_fs_only));
    entry(&mut w, "audio_tap", b(s.audio_tap));
    entry(&mut w, "hdr_tonemap", b(s.hdr_tonemap));
    entry(&mut w, "hdr_exposure", format!("{}", s.hdr_exposure));
    entry(&mut w, "scale_mode", q(&s.scale_mode));
    entry(&mut w, "audio_channels", q(&s.audio_channels));
    entry(&mut w, "fg_hud_preset", q(&s.fg_hud_preset));
    entry(&mut w, "framegen_mode", q(&s.framegen_mode));
    entry(&mut w, "fg_multiplier", format!("{}", s.fg_multiplier));
    entry(&mut w, "fg_backend", q(&s.fg_backend));
    entry(&mut w, "fg_dedup", b(s.fg_dedup));
    entry(&mut w, "fg_flow_scale", format!("{}", s.fg_flow_scale));
    entry(&mut w, "fg_perf_mode", b(s.fg_perf_mode));
    entry(&mut w, "fg_low_latency", b(s.fg_low_latency));
    entry(&mut w, "uvc_framegen", b(s.uvc_framegen));
    entry(&mut w, "uvc_fg_backend", q(&s.uvc_fg_backend));
    entry(
        &mut w,
        "uvc_fg_multiplier",
        format!("{}", s.uvc_fg_multiplier),
    );
    entry(&mut w, "uvc_fg_dedup", b(s.uvc_fg_dedup));
    entry(&mut w, "uvc_fullscreen_stats", b(s.uvc_fullscreen_stats));
    entry(&mut w, "minimize_to_tray", b(s.minimize_to_tray));
    entry(&mut w, "duo_input", format!("{}", s.duo_input));
    entry(&mut w, "duo_edid_bridge", b(s.duo_edid_bridge));
    entry(&mut w, "popout_window", b(s.popout_window));
    entry(&mut w, "ui_mode", q(&s.ui_mode));
    entry(&mut w, "rec_fps", q(&s.rec_fps));
    entry(&mut w, "rec_source", q(&s.rec_source));
    entry(&mut w, "rec_encoder", q(&s.rec_encoder));
    entry(&mut w, "rec_quality", q(&s.rec_quality));
    entry(&mut w, "rec_format", q(&s.rec_format));
    entry(&mut w, "rec_audio", q(&s.rec_audio));
    entry(&mut w, "rec_dir", q(&s.rec_dir));
    entry(&mut w, "led_mode", format!("{}", s.led_mode));
    entry(&mut w, "edid_profile", q(&s.edid_profile));
    entry(&mut w, "edid_custom_path", q(&s.edid_custom_path));
    entry(&mut w, "streamer_mode", b(s.streamer_mode));
    entry(&mut w, "vsync", b(s.vsync));
    entry(&mut w, "fullscreen", b(s.fullscreen));
    entry(&mut w, "autostart", b(s.autostart));
    entry(&mut w, "reduced_motion", b(s.reduced_motion));
    entry(&mut w, "onboarding_dismissed", b(s.onboarding_dismissed));
    entry(&mut w, "onboarding_completed", b(s.onboarding_completed));
    entry(&mut w, "volume", format!("{:.2}", s.volume.clamp(0.0, 1.5)));
    entry(&mut w, "card_pci", q(&s.card_pci));
    w.push_str("\n}\n");
    w
}

const KNOWN_JSON_KEYS: &[&str] = &[
    "v4l2_loopback",
    "aspect_ratio",
    "osd_enabled",
    "osd_position",
    "quicknav_enabled",
    "quicknav_fs_only",
    "audio_tap",
    "hdr_tonemap",
    "hdr_exposure",
    "scale_mode",
    "audio_channels",
    "fg_hud_preset",
    "framegen_mode",
    "fg_multiplier",
    "fg_backend",
    "fg_dedup",
    "fg_flow_scale",
    "fg_perf_mode",
    "fg_low_latency",
    "uvc_framegen",
    "uvc_fg_backend",
    "uvc_fg_multiplier",
    "uvc_fg_dedup",
    "uvc_fullscreen_stats",
    "minimize_to_tray",
    "duo_input",
    "duo_edid_bridge",
    "popout_window",
    "ui_mode",
    "rec_fps",
    "rec_source",
    "rec_encoder",
    "rec_quality",
    "rec_format",
    "rec_audio",
    "rec_dir",
    "led_mode",
    "edid_profile",
    "edid_custom_path",
    "streamer_mode",
    "vsync",
    "fullscreen",
    "autostart",
    "reduced_motion",
    "onboarding_dismissed",
    "onboarding_completed",
    "volume",
    "card_pci",
];

/// Merge `s` with any unknown top-level keys from `existing` (e.g. Python-only
/// fields like `preset`, `multiview_volumes`, `pip_enabled`) so shared
/// `~/.config/everlive/settings.json` files round-trip without data loss.
pub fn merge_json(existing: Option<&str>, s: &Settings) -> String {
    let base = to_json(s);
    let Some(raw) = existing else {
        return base;
    };
    let bytes = raw.as_bytes();
    let mut parser = everlive_core::jsmn::Parser::new();
    let mut tokens = [everlive_core::jsmn::Token::UNINITIALIZED; 512];
    let count = match everlive_core::jsmn::parse(&mut parser, bytes, Some(&mut tokens)) {
        Ok(n) if n > 0 && tokens[0].typ == everlive_core::jsmn::JsmnType::Object => n,
        _ => return base,
    };

    let mut extras: Vec<(&str, &str)> = Vec::new();
    let mut i = 1usize;
    while i + 1 < count {
        let tok = tokens[i];
        if tok.parent == 0 && tok.typ == everlive_core::jsmn::JsmnType::String && tok.size == 1 {
            let ks = tok.start.max(0) as usize;
            let ke = tok.end.max(0) as usize;
            if ks <= ke && ke <= raw.len() {
                let key = &raw[ks..ke];
                let val = tokens[i + 1];
                if !KNOWN_JSON_KEYS.contains(&key) && val.start >= 0 && val.end >= val.start {
                    let (vs, ve) = if val.typ == everlive_core::jsmn::JsmnType::String {
                        (
                            (val.start as usize).saturating_sub(1),
                            (val.end as usize + 1).min(raw.len()),
                        )
                    } else {
                        (val.start as usize, (val.end as usize).min(raw.len()))
                    };
                    if vs <= ve && ve <= raw.len() {
                        extras.push((key, &raw[vs..ve]));
                    }
                }
            }
        }
        i += 1;
    }

    if extras.is_empty() {
        return base;
    }
    let mut out = base.trim_end_matches("\n}\n").to_string();
    for (k, v) in extras {
        out.push_str(&format!(",\n  \"{}\": {}", json_escape(k), v));
    }
    out.push_str("\n}\n");
    out
}

/// `save_settings(data)`: merge into the current settings file on disk and
/// write back. Failures are swallowed like the Python original.
pub fn save(s: &Settings) {
    let dir = config_dir();
    if std::fs::create_dir_all(&dir).is_err() {
        return;
    }
    let path = config_file();
    let existing = std::fs::read_to_string(&path).ok();
    let _ = std::fs::write(path, merge_json(existing.as_deref(), s));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_match_python() {
        let s = Settings::default();
        assert!(!s.v4l2_loopback);
        assert_eq!(s.aspect_ratio, "auto");
        assert!(s.osd_enabled);
        assert_eq!(s.osd_position, "top");
        assert!(s.hdr_tonemap);
        assert_eq!(s.hdr_exposure, 0.0);
        assert_eq!(s.scale_mode, "fit");
        assert_eq!(s.audio_channels, "auto");
        assert_eq!(s.framegen_mode, "off");
        assert_eq!(s.fg_multiplier, 2);
        assert_eq!(s.fg_backend, "lsfg");
        assert!(!s.fg_dedup);
        assert_eq!(s.fg_flow_scale, 1.0);
        assert!(!s.fg_perf_mode);
        assert!(s.fg_low_latency);
        assert_eq!(s.uvc_fg_backend, "native");
        assert!(s.uvc_fg_dedup);
        assert!(s.minimize_to_tray);
        assert_eq!(s.duo_input, 0);
        assert!(s.duo_edid_bridge);
        assert_eq!(s.ui_mode, "simple");
        assert_eq!(s.rec_quality, "high");
        assert_eq!(s.rec_format, "mkv");
        assert_eq!(s.led_mode, 4);
        assert_eq!(s.edid_profile, "default");
    }

    #[test]
    fn framegen_aliases_match_python() {
        assert_eq!(framegen_alias("60to120"), "2x");
        assert_eq!(framegen_alias("30to60"), "2x");
        assert_eq!(framegen_alias("30to90"), "3x");
        assert_eq!(framegen_alias("30to120"), "4x");
        assert_eq!(framegen_alias("none"), "off");
        assert_eq!(framegen_alias("native"), "off");
        assert_eq!(framegen_alias("2x"), "2x");
        assert_eq!(framegen_alias("OFF"), "off");
        assert!(alias_implies_dedup("30to60"));
        assert!(alias_implies_dedup("maxhz"));
        assert!(!alias_implies_dedup("60to120"));
        assert!(!alias_implies_dedup("2x"));
    }

    #[test]
    fn osd_position_normalization() {
        assert_eq!(normalize_osd_position("top"), "top");
        assert_eq!(normalize_osd_position("bottom"), "bottom");
        assert_eq!(normalize_osd_position("tr"), "top");
        assert_eq!(normalize_osd_position("bl"), "bottom");
        assert_eq!(normalize_osd_position("nonsense"), "top");
    }

    #[test]
    fn json_round_trip() {
        let s = Settings {
            framegen_mode: "2x".into(),
            fg_multiplier: 2,
            fg_backend: "native".into(),
            hdr_exposure: -0.5,
            led_mode: 7,
            rec_dir: "/tmp/recordings".into(),
            ..Settings::default()
        };
        let json = to_json(&s);
        // The serialized form must parse back through the core parser.
        assert!(everlive_core::json::json_has_top_level_key(
            &json,
            "framegen_mode"
        ));
        let mut scratch = [0u8; 256];
        let n = everlive_core::json::json_get_string(&json, "framegen_mode", &mut scratch)
            .expect("framegen_mode parses");
        assert_eq!(&scratch[..n], b"2x");
        assert_eq!(
            everlive_core::json::json_get_long(&json, "fg_multiplier"),
            Some(2)
        );
        assert_eq!(
            everlive_core::json::json_get_double(&json, "hdr_exposure"),
            Some(-0.5)
        );
        assert_eq!(
            everlive_core::json::json_get_bool(&json, "fg_low_latency"),
            Some(true)
        );
        let n = everlive_core::json::json_get_string(&json, "rec_dir", &mut scratch)
            .expect("rec_dir parses");
        assert_eq!(&scratch[..n], b"/tmp/recordings");
    }

    #[test]
    fn load_missing_file_returns_defaults() {
        let dir = std::env::temp_dir().join(format!("everlive-hub-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let s = load_from(&dir.join("settings.json"));
        assert_eq!(s, Settings::default());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn load_validates_and_clamps() {
        let dir = std::env::temp_dir().join(format!("everlive-hub-test2-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("settings.json");
        std::fs::write(
            &path,
            "{\n  \"hdr_exposure\": 99.0,\n  \"fg_flow_scale\": 0.1,\n  \
             \"fg_multiplier\": 99,\n  \"framegen_mode\": \"30to120\",\n  \
             \"aspect_ratio\": \"bogus\",\n  \"duo_input\": 7,\n  \
             \"osd_position\": \"br\",\n  \"edid_profile\": \"bitstream\"\n}\n",
        )
        .unwrap();
        let s = load_from(&path);
        assert_eq!(s.hdr_exposure, 2.0); // clamped
        assert_eq!(s.fg_flow_scale, 0.5); // clamped
        assert_eq!(s.framegen_mode, "4x"); // alias migrated
        assert_eq!(s.fg_multiplier, 4); // derived from mode
        assert!(s.fg_dedup); // alias implies dedup
        assert_eq!(s.aspect_ratio, "auto"); // invalid enum -> default
        assert_eq!(s.duo_input, 0); // invalid -> default
        assert_eq!(s.osd_position, "bottom"); // alias normalized
        assert_eq!(s.edid_profile, "default"); // bitstream migrated
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn merge_json_preserves_unknown_python_keys() {
        let existing = r#"{
  "volume": 0.75,
  "preset": "gaming",
  "pip_enabled": true,
  "multiview_volumes": {"0000:0a:00.0": 0.8},
  "framegen_mode": "off"
}"#;
        let s = Settings {
            framegen_mode: "2x".into(),
            volume: 1.25,
            card_pci: "0000:0a:00.0".into(),
            ..Default::default()
        };
        let merged = merge_json(Some(existing), &s);
        assert!(merged.contains("\"framegen_mode\": \"2x\""));
        assert!(merged.contains("\"volume\": 1.25"));
        assert!(merged.contains("\"card_pci\": \"0000:0a:00.0\""));
        assert!(merged.contains("\"preset\": \"gaming\""));
        assert!(merged.contains("\"pip_enabled\": true"));
        assert!(merged.contains("\"multiview_volumes\": {\"0000:0a:00.0\": 0.8}"));
    }

    #[test]
    fn empty_rec_dir_defaults_and_home_contracts() {
        let dir = std::env::temp_dir().join(format!("everlive-hub-recdir-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("settings.json");
        std::fs::write(&path, "{\"rec_dir\": \"\"}").unwrap();
        let s = load_from(&path);
        assert_eq!(s.rec_dir, DEFAULT_REC_DIR);
        std::fs::remove_dir_all(&dir).ok();

        if let Ok(home) = std::env::var("HOME") {
            let home = home.trim_end_matches('/');
            if !home.is_empty() {
                assert_eq!(
                    format_rec_dir_display(&format!("{}/Videos/EverLive", home)),
                    "~/Videos/EverLive"
                );
            }
        }
        assert_eq!(format_rec_dir_display("   "), DEFAULT_REC_DIR);
    }
}
