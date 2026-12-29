// SPDX-License-Identifier: GPL-2.0-only
//! Runtime configuration for the GC570D userspace driver.
//!
//! Port of `tools/opengc570d-userd/src/gc570d-config.c` / `.h`. The C
//! original keeps a mutable global `gc570d_cfg`; this module mirrors it
//! with a process-global `RwLock` (the daemon loads the config once at
//! startup before the streaming threads start).

use std::sync::{OnceLock, RwLock};

use crate::regs::{GC570D_HEIGHT, GC570D_WIDTH};

/// C `struct gc570d_config` (gc570d-config.h).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Gc570dConfig {
    /// Default video width (1920).
    pub width: i32,
    /// Default video height (1080).
    pub height: i32,
    /// HDMI1 DMA poll interval (ms).
    pub hdmi1_poll_ms: i32,
    /// HDMI2 DMA poll interval (ms).
    pub hdmi2_poll_ms: i32,
    /// Enable LED handling.
    pub enable_led: bool,
    /// Enable ALSA/PipeWire audio capture.
    pub enable_audio: bool,
    /// Default to internal EDID bridge (true) or clone (false).
    pub edid_bridge_mode: bool,
}

impl Default for Gc570dConfig {
    /// C `gc570d_cfg` initializer (gc570d-config.c:12).
    fn default() -> Self {
        Gc570dConfig {
            width: GC570D_WIDTH as i32,
            height: GC570D_HEIGHT as i32,
            hdmi1_poll_ms: 50,
            hdmi2_poll_ms: 50,
            enable_led: true,
            enable_audio: true,
            edid_bridge_mode: true,
        }
    }
}

fn global() -> &'static RwLock<Gc570dConfig> {
    static CFG: OnceLock<RwLock<Gc570dConfig>> = OnceLock::new();
    CFG.get_or_init(|| RwLock::new(Gc570dConfig::default()))
}

/// Read the current configuration (C reads of `gc570d_cfg` fields).
pub fn cfg() -> Gc570dConfig {
    *global().read().unwrap_or_else(|e| e.into_inner())
}

/// Replace the whole configuration (test helper; the daemon only ever
/// mutates fields through `load_config`).
#[doc(hidden)]
pub fn set_cfg(c: Gc570dConfig) {
    *global().write().unwrap_or_else(|e| e.into_inner()) = c;
}

/// C `parse_int` (gc570d-config.c:21): strict strtol with range check.
/// Returns `Some(value)` on success; warns and returns `None` otherwise.
fn parse_int(val: &str, min_val: i64, max_val: i64, key: &str) -> Option<i64> {
    if val.is_empty() {
        return None;
    }
    let parsed: Result<i64, _> = val.parse();
    let v = match parsed {
        Ok(v) => v,
        Err(_) => {
            eprintln!(
                "[gc570d-config] WARNING: invalid numeric value '{}' for '{}'",
                val, key
            );
            return None;
        }
    };
    // C strtol rejects trailing garbage; Rust's parse does too.
    if v < min_val || v > max_val {
        eprintln!(
            "[gc570d-config] WARNING: value {} for '{}' out of range [{}, {}]",
            v, key, min_val, max_val
        );
        return None;
    }
    Some(v)
}

/// C `parse_bool` (gc570d-config.c:44).
fn parse_bool(val: &str, default_val: bool, key: &str) -> bool {
    if val.is_empty() {
        return default_val;
    }
    if val == "1"
        || val.eq_ignore_ascii_case("true")
        || val.eq_ignore_ascii_case("yes")
        || val.eq_ignore_ascii_case("on")
    {
        return true;
    }
    if val == "0"
        || val.eq_ignore_ascii_case("false")
        || val.eq_ignore_ascii_case("no")
        || val.eq_ignore_ascii_case("off")
    {
        return false;
    }
    eprintln!(
        "[gc570d-config] WARNING: unrecognized boolean value '{}' for '{}' (keeping default {})",
        val,
        key,
        if default_val { "true" } else { "false" }
    );
    default_val
}

/// C `trim_str` (gc570d-config.c:63).
fn trim_str(s: &str) -> &str {
    s.trim()
}

/// C `gc570d_load_config` (gc570d-config.c:76). `path` of `None` searches
/// the standard locations (`GC570D_CONF`, `$HOME/.config/everlive/gc570d.conf`,
/// `/etc/gc570d.conf`). Returns 0 on success or when no config file is
/// present (defaults retained), like C.
pub fn load_config(path: Option<&str>) -> i32 {
    let mut content: Option<String> = None;

    if let Some(p) = path {
        if !p.is_empty() {
            content = std::fs::read_to_string(p).ok();
        }
    } else {
        if let Ok(env_path) = std::env::var("GC570D_CONF") {
            if !env_path.is_empty() {
                content = std::fs::read_to_string(&env_path).ok();
            }
        }
        if content.is_none() {
            if let Ok(home) = std::env::var("HOME") {
                if !home.is_empty() {
                    let p = format!("{}/.config/everlive/gc570d.conf", home);
                    content = std::fs::read_to_string(&p).ok();
                }
            }
        }
        if content.is_none() {
            content = std::fs::read_to_string("/etc/gc570d.conf").ok();
        }
    }

    let Some(content) = content else {
        // No config file found; retain default settings.
        return 0;
    };

    let mut c = cfg();
    for line in content.lines() {
        let p = trim_str(line);
        if p.is_empty() || p.starts_with('#') || p.starts_with(';') {
            continue;
        }
        let Some(eq) = p.find('=') else {
            continue;
        };
        let key = trim_str(&p[..eq]);
        let val = trim_str(&p[eq + 1..]);

        if key.eq_ignore_ascii_case("width") {
            if let Some(v) = parse_int(val, 640, 3840, key) {
                c.width = v as i32;
            }
        } else if key.eq_ignore_ascii_case("height") {
            if let Some(v) = parse_int(val, 480, 2160, key) {
                c.height = v as i32;
            }
        } else if key.eq_ignore_ascii_case("hdmi1_poll_ms") {
            if let Some(v) = parse_int(val, 5, 1000, key) {
                c.hdmi1_poll_ms = v as i32;
            }
        } else if key.eq_ignore_ascii_case("hdmi2_poll_ms") {
            if let Some(v) = parse_int(val, 5, 1000, key) {
                c.hdmi2_poll_ms = v as i32;
            }
        } else if key.eq_ignore_ascii_case("enable_led") {
            c.enable_led = parse_bool(val, c.enable_led, key);
        } else if key.eq_ignore_ascii_case("enable_audio") {
            c.enable_audio = parse_bool(val, c.enable_audio, key);
        } else if key.eq_ignore_ascii_case("edid_bridge")
            || key.eq_ignore_ascii_case("edid_bridge_mode")
        {
            c.edid_bridge_mode = parse_bool(val, c.edid_bridge_mode, key);
        }
    }
    set_cfg(c);
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Serializes tests that touch the process-global config.
    fn lock() -> std::sync::MutexGuard<'static, ()> {
        static LOCK: OnceLock<std::sync::Mutex<()>> = OnceLock::new();
        LOCK.get_or_init(|| std::sync::Mutex::new(()))
            .lock()
            .unwrap_or_else(|e| e.into_inner())
    }

    #[test]
    fn defaults_match_c_initializer() {
        let _g = lock();
        set_cfg(Gc570dConfig::default());
        let c = cfg();
        assert_eq!(c.width, 1920);
        assert_eq!(c.height, 1080);
        assert_eq!(c.hdmi1_poll_ms, 50);
        assert_eq!(c.hdmi2_poll_ms, 50);
        assert!(c.enable_led);
        assert!(c.enable_audio);
        assert!(c.edid_bridge_mode);
    }

    #[test]
    fn load_config_missing_file_keeps_defaults() {
        let _g = lock();
        set_cfg(Gc570dConfig::default());
        assert_eq!(load_config(Some("/nonexistent/gc570d.conf")), 0);
        assert_eq!(cfg(), Gc570dConfig::default());
    }

    #[test]
    fn load_config_parses_keys_and_ranges() {
        let _g = lock();
        set_cfg(Gc570dConfig::default());
        let dir = std::env::temp_dir().join(format!("gc570d-cfg-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("gc570d.conf");
        std::fs::write(
            &path,
            "# comment\n; another\nwidth = 1280\nheight=720\nhdmi2_poll_ms = 25\n\
             enable_led = off\nenable_audio = 0\nedid_bridge = false\n\
             width = 99999\nheight = abc\nunknown_key = 1\nnoequals\n",
        )
        .unwrap();
        assert_eq!(load_config(Some(path.to_str().unwrap())), 0);
        let c = cfg();
        assert_eq!(c.width, 1280); // out-of-range 99999 rejected, first value kept
        assert_eq!(c.height, 720); // "abc" rejected
        assert_eq!(c.hdmi2_poll_ms, 25);
        assert!(!c.enable_led);
        assert!(!c.enable_audio);
        assert!(!c.edid_bridge_mode);
        assert_eq!(c.hdmi1_poll_ms, 50); // untouched
        std::fs::remove_dir_all(&dir).ok();
        set_cfg(Gc570dConfig::default());
    }

    #[test]
    fn parse_bool_accepts_c_word_forms() {
        assert!(parse_bool("1", false, "k"));
        assert!(parse_bool("TRUE", false, "k"));
        assert!(parse_bool("Yes", false, "k"));
        assert!(parse_bool("on", false, "k"));
        assert!(!parse_bool("0", true, "k"));
        assert!(!parse_bool("False", true, "k"));
        assert!(!parse_bool("NO", true, "k"));
        assert!(!parse_bool("off", true, "k"));
        // Unrecognized keeps the default.
        assert!(parse_bool("maybe", true, "k"));
        assert!(!parse_bool("maybe", false, "k"));
        assert!(parse_bool("", true, "k"));
    }

    #[test]
    fn parse_int_rejects_garbage_and_range() {
        assert_eq!(parse_int("640", 640, 3840, "k"), Some(640));
        assert_eq!(parse_int("3840", 640, 3840, "k"), Some(3840));
        assert_eq!(parse_int("639", 640, 3840, "k"), None);
        assert_eq!(parse_int("3841", 640, 3840, "k"), None);
        assert_eq!(parse_int("12x", 0, 100, "k"), None);
        assert_eq!(parse_int("", 0, 100, "k"), None);
        assert_eq!(parse_int("-5", 0, 100, "k"), None);
    }
}
