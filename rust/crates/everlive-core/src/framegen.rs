// SPDX-License-Identifier: GPL-2.0-only
//! Shared Vulkan frame generation glue + PS5 phase-locked 2:1 dedup.
//!
//! Port of `tools/libeverlive-core/everlive_framegen.c` / `.h` (the shared
//! FrameGen core introduced on `exp/native-framegen`, replacing the older
//! per-card `gc573_user_framegen.h`). Frame generation itself is delegated
//! to EverLive's built-in Vulkan compute layer (`libeverlive-fg-native.so` /
//! `VK_LAYER_EVERLIVE_fg_native`) or to the external lsfg-vk implicit layer;
//! this module is the shared glue:
//!
//! * [`probe_system`] — locate the lsfg-vk layer manifest + `lsfg-vk.dll`
//! * [`apply_env`] — export `EVERLIVE_FG_NATIVE_*` or `LSFGVK_*` env,
//!   materialise the native/pacer Vulkan layer JSON manifests
//! * [`write_toml`] — write `~/.config/everlive/lsfg.toml`
//! * [`FgCadence`] — PS5 30-in-60 phase-locked 2:1 deduplicator (pure CPU,
//!   f32 math identical to C)
//! * [`Framegen`] — capture-side ring + present-side take/release hand-off
//!
//! The module has no SDL, GL or Vulkan dependency of its own. Native-layer
//! entry points are resolved with `dlsym` exactly like C (`RTLD_DEFAULT` /
//! `RTLD_NOLOAD` probes); all such `unsafe` is isolated in the `dl` submodule
//! and the few call sites with explicit SAFETY comments.
//!
//! Deviations from C, all documented at the call site:
//! * Fixed `PATH_MAX` buffers become `String`s (no truncation).
//! * C's undefined behavior on short frame buffers becomes an early return
//!   (input) or a panic via slice indexing (cadence classify).
//! * `pthread_mutex`/`pthread_cond` become `Mutex`/`Condvar`; the C
//!   `lock_ready`/`cond_ready` failure flags are unrepresentable.
//! * `take`/`release` become a RAII [`TakenFrame`] guard whose `Drop`
//!   performs the C `everlive_framegen_release()` steps.

use std::io::Read;
use std::sync::{Condvar, Mutex, MutexGuard};

// ---------------------------------------------------------------------------
// Constants (everlive_framegen.h)
// ---------------------------------------------------------------------------

pub const EVERLIVE_FG_OFF: i32 = 0;
pub const EVERLIVE_FG_60_TO_120: i32 = 1;
pub const EVERLIVE_FG_30_TO_60: i32 = 2;

pub const EVERLIVE_FG_DUPLICATE: i32 = 0;
pub const EVERLIVE_FG_UNIQUE: i32 = 1;
pub const EVERLIVE_FG_SCENE_CUT: i32 = 2;

pub const EVERLIVE_FG_GRID_W: usize = 64;
pub const EVERLIVE_FG_GRID_H: usize = 36;
pub const EVERLIVE_FG_GRID_MARGIN_PCT: u32 = 12;

pub const EVERLIVE_FG_DEDUP_MIN_HZ_X100: u32 = 4500;
pub const EVERLIVE_FG_DEDUP_MAX_HZ_X100: u32 = 9000;

const FG_MAD_EMA_ALPHA: f32 = 0.20;
const FG_LOCK_RATIO: f32 = 1.60;
const FG_LOCK_BIAS: f32 = 0.15;
const FG_SLIP_MAD_FACTOR: f32 = 2.0;
const FG_SLIP_MAD_MIN: f32 = 2.0;

const FG_INPUT_SLOTS: usize = 8;
const GRID_CELLS: usize = EVERLIVE_FG_GRID_W * EVERLIVE_FG_GRID_H;

// ---------------------------------------------------------------------------
// Public data types
// ---------------------------------------------------------------------------

/// Port of `struct everlive_fg_config`.
#[derive(Clone, Copy, Debug)]
pub struct FgConfig {
    pub mode: i32,
    pub multiplier: i32,
    pub native_backend: bool,
    pub flow_scale: f32,
    pub perf_mode: bool,
    pub low_latency: bool,
}

impl Default for FgConfig {
    /// Defaults match `everlive_framegen_create(NULL)` in C.
    fn default() -> Self {
        FgConfig {
            mode: EVERLIVE_FG_OFF,
            multiplier: 2,
            native_backend: false,
            flow_scale: 1.0,
            perf_mode: false,
            low_latency: true,
        }
    }
}

/// Port of `struct everlive_fg_probe` (PATH_MAX arrays become Strings).
#[derive(Clone, Debug, Default)]
pub struct FgProbe {
    pub layer_found: bool,
    pub dll_found: bool,
    pub layer_dir: String,
    pub dll_path: String,
}

/// Port of `struct everlive_fg_stats`.
#[derive(Clone, Debug, Default)]
pub struct FgStats {
    pub mode: i32,
    pub multiplier: i32,
    pub layer_found: bool,
    pub dll_found: bool,
    pub dll_path: String,
    pub vulkan_active: bool,
    pub native_backend: bool,
    pub deduplicator_active: bool,
    pub flow_scale: f32,
    pub perf_mode: bool,
    pub low_latency: bool,
    pub present_fps: f64,
    pub output_fps: f64,
    pub raw_fps: f64,
    pub unique_fps: f64,
    pub unique_frames: u32,
    pub duplicates: u32,
    pub parity_flips: u32,
    pub input_dropped: u32,
    pub queued: u32,
}

// ---------------------------------------------------------------------------
// Small helpers
// ---------------------------------------------------------------------------

/// `fg_now_us()` — CLOCK_MONOTONIC in microseconds.
fn now_us() -> u64 {
    let mut ts = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: `ts` is a valid out-pointer; clock_gettime(CLOCK_MONOTONIC)
    // cannot fail and does not retain the pointer.
    unsafe {
        libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut ts);
    }
    ts.tv_sec as u64 * 1_000_000 + (ts.tv_nsec / 1000) as u64
}

/// Case-insensitive ASCII substring search (C: `fg_strcasestr` with the
/// default C locale's `tolower`).
fn strcasestr(hay: &str, needle: &str) -> bool {
    if needle.is_empty() {
        return true;
    }
    let h = hay.as_bytes();
    let n = needle.as_bytes();
    if n.len() > h.len() {
        return false;
    }
    (0..=(h.len() - n.len())).any(|i| {
        h[i..i + n.len()]
            .iter()
            .zip(n.iter())
            .all(|(a, b)| a.eq_ignore_ascii_case(b))
    })
}

/// `fg_readable()` — access(path, R_OK) == 0.
fn readable(path: &str) -> bool {
    let Ok(c) = std::ffi::CString::new(path) else {
        return false;
    };
    // SAFETY: `c` is a valid NUL-terminated path string; access() does not
    // retain the pointer.
    unsafe { libc::access(c.as_ptr(), libc::R_OK) == 0 }
}

/// `fg_home_dir()` — $HOME, else getpwuid(getuid())->pw_dir, else "/tmp".
fn home_dir() -> String {
    if let Ok(home) = std::env::var("HOME") {
        if !home.is_empty() {
            return home;
        }
    }
    // SAFETY: getpwuid returns a pointer to a static `passwd` (or NULL); we
    // only read `pw_dir` immediately, before any other getpwuid call.
    unsafe {
        let pw = libc::getpwuid(libc::getuid());
        if !pw.is_null() && !(*pw).pw_dir.is_null() {
            return std::ffi::CStr::from_ptr((*pw).pw_dir)
                .to_string_lossy()
                .into_owned();
        }
    }
    "/tmp".to_string()
}

/// `fg_mkdir_p()` — mkdir -p for the config directory; errors ignored like
/// the C callers do.
fn mkdir_p(path: &str) {
    let _ = std::fs::create_dir_all(path);
}

/// `fg_slurp()` — read at most `cap - 1` bytes (C: fread(buf, 1, len-1, f)).
fn slurp(path: &str, cap: usize) -> Option<Vec<u8>> {
    let f = std::fs::File::open(path).ok()?;
    let mut buf = Vec::new();
    f.take(cap.saturating_sub(1) as u64)
        .read_to_end(&mut buf)
        .ok()?;
    Some(buf)
}

/// Locale-independent "0.85" formatting used for the env and TOML
/// (C: `everlive_fg_format_scale`).
pub fn format_scale(flow_scale: f32) -> String {
    let mut s = flow_scale;
    // C-parity: if/else clamping, not f32::clamp (which panics on NaN
    // while the C comparisons are simply false for NaN).
    #[allow(clippy::manual_clamp)]
    {
        if s < 0.5 {
            s = 0.5;
        }
        if s > 1.0 {
            s = 1.0;
        }
    }
    // C: (int)(flow_scale * 100.0f + 0.5f) — f32 math, truncation to zero.
    let pct = (s * 100.0 + 0.5) as i32;
    format!("{}.{:02}", pct / 100, pct % 100)
}

/// `everlive_fg_mode_name()` — "off" | "60to120" | "30to60".
pub fn mode_name(mode: i32) -> &'static str {
    match mode {
        EVERLIVE_FG_60_TO_120 => "60to120",
        EVERLIVE_FG_30_TO_60 => "30to60",
        _ => "off",
    }
}

/// `everlive_fg_clamp_multiplier()` — clamp to [2, 4], <=1 becomes 2.
pub fn clamp_multiplier(multiplier: i32) -> i32 {
    if multiplier <= 1 {
        return 2;
    }
    if multiplier > 4 {
        return 4;
    }
    multiplier
}

/// `everlive_fg_parse_spec()` — parse a mode/multiplier spec; None when
/// unknown (C returns false).
pub fn parse_spec(name: &str) -> Option<(i32, i32)> {
    if name.is_empty() {
        return None;
    }
    let lower = name.to_ascii_lowercase();
    let (mode, mult) = match lower.as_str() {
        "off" | "none" | "native" | "0" => (EVERLIVE_FG_OFF, 2),
        "60to120" | "2x" | "60" | "120" => (EVERLIVE_FG_60_TO_120, 2),
        "3x" | "60to180" | "180" => (EVERLIVE_FG_60_TO_120, 3),
        "4x" | "60to240" | "240" => (EVERLIVE_FG_60_TO_120, 4),
        "30to60" | "30" | "ps5" => (EVERLIVE_FG_30_TO_60, 2),
        "30to90" | "90" => (EVERLIVE_FG_30_TO_60, 3),
        "30to120" => (EVERLIVE_FG_30_TO_60, 4),
        _ => return None,
    };
    Some((mode, mult))
}

/// `everlive_fg_mode_parse()` — mode only; -1 when unknown.
pub fn mode_parse(name: &str) -> i32 {
    match parse_spec(name) {
        Some((mode, _)) => mode,
        None => -1,
    }
}

// ---------------------------------------------------------------------------
// lsfg-vk installation probe
// ---------------------------------------------------------------------------

/// `fg_dir_has_lsfg()` — true when `dir` contains a JSON manifest whose name
/// or content references lsfg/lossless.
fn dir_has_lsfg(dir: &str) -> bool {
    let rd = match std::fs::read_dir(dir) {
        Ok(r) => r,
        Err(_) => return false,
    };
    for ent in rd.flatten() {
        let name = ent.file_name();
        let name = name.to_string_lossy();
        if name.starts_with('.') {
            continue;
        }
        if !strcasestr(&name, ".json") {
            continue;
        }
        let hit = if strcasestr(&name, "lsfg") {
            true
        } else {
            let path = format!("{}/{}", dir, name);
            match slurp(&path, 65536) {
                Some(buf) => {
                    let text = String::from_utf8_lossy(&buf);
                    strcasestr(&text, "lsfg") || strcasestr(&text, "lossless")
                }
                None => false,
            }
        };
        if hit {
            return true;
        }
    }
    false
}

/// `fg_resolve_lsfg_dll()` — resolve a candidate DLL path, mapping a
/// `Lossless.dll` sibling to `lsfg-vk.dll`.
fn resolve_lsfg_dll(cand: &str) -> Option<String> {
    if cand.is_empty() {
        return None;
    }
    if let Some(slash) = cand.rfind('/') {
        if cand[slash + 1..].eq_ignore_ascii_case("Lossless.dll") {
            let sibling = format!("{}/lsfg-vk.dll", &cand[..slash]);
            if readable(&sibling) {
                return Some(sibling);
            }
            return None;
        }
    }
    if readable(cand) {
        return Some(cand.to_string());
    }
    None
}

/// `fg_conf_toml_dll()` — extract the `dll = "..."` value from an lsfg-vk
/// conf.toml.
fn conf_toml_dll(path: &str) -> Option<String> {
    let buf = slurp(path, 65536)?;
    let text = String::from_utf8_lossy(&buf);
    for line in text.split('\n') {
        let key = line.trim_start_matches([' ', '\t']);
        // C: strncasecmp(key, "dll", 3) == 0
        match key.get(..3) {
            Some(prefix) if prefix.eq_ignore_ascii_case("dll") => {}
            _ => continue,
        }
        let Some(q1) = key.find('"') else { continue };
        let rest = &key[q1 + 1..];
        let Some(q2) = rest.find('"') else { continue };
        if let Some(dll) = resolve_lsfg_dll(&rest[..q2]) {
            return Some(dll);
        }
    }
    None
}

/// `fg_libraryfolders_dll()` — parse Steam's libraryfolders.vdf for a
/// "path" entry hosting Lossless Scaling.
fn libraryfolders_dll(vdf: &str) -> Option<String> {
    let buf = slurp(vdf, 65536)?;
    let text = String::from_utf8_lossy(&buf).into_owned();
    let bytes = text.as_bytes();
    let mut pos = 0usize;
    while pos < bytes.len() {
        let Some(rel) = find_strcasestr(&text[pos..], "\"path\"") else {
            break;
        };
        let mut p = pos + rel + 6;
        while p < bytes.len() && (bytes[p] == b' ' || bytes[p] == b'\t' || bytes[p] == b'\r') {
            p += 1;
        }
        if p >= bytes.len() || bytes[p] != b'"' {
            pos = p + 1;
            continue;
        }
        p += 1;
        let mut lib = String::new();
        while p < bytes.len() && bytes[p] != b'"' {
            if bytes[p] == b'\\' && p + 1 < bytes.len() && bytes[p + 1] == b'\\' {
                lib.push('/');
                p += 2;
                continue;
            }
            lib.push(bytes[p] as char);
            p += 1;
        }
        let cand = format!("{}/steamapps/common/Lossless Scaling/lsfg-vk.dll", lib);
        if readable(&cand) {
            return Some(cand);
        }
        pos = p;
    }
    None
}

/// Byte-index variant of [`strcasestr`] for the VDF scanner.
fn find_strcasestr(hay: &str, needle: &str) -> Option<usize> {
    if needle.is_empty() {
        return Some(0);
    }
    let h = hay.as_bytes();
    let n = needle.as_bytes();
    if n.len() > h.len() {
        return None;
    }
    (0..=(h.len() - n.len())).find(|&i| {
        h[i..i + n.len()]
            .iter()
            .zip(n.iter())
            .all(|(a, b)| a.eq_ignore_ascii_case(b))
    })
}

/// `fg_steam_roots_dll()` — probe the two standard Steam roots.
fn steam_roots_dll() -> Option<String> {
    let home = home_dir();
    for rel in ["/.local/share/Steam", "/.steam/steam"] {
        let cand = format!(
            "{}{}/steamapps/common/Lossless Scaling/lsfg-vk.dll",
            home, rel
        );
        if readable(&cand) {
            return Some(cand);
        }
        let vdf = format!("{}{}/steamapps/libraryfolders.vdf", home, rel);
        if let Some(dll) = libraryfolders_dll(&vdf) {
            return Some(dll);
        }
    }
    None
}

/// `everlive_fg_probe_system()` — locate the lsfg-vk layer manifest and
/// `lsfg-vk.dll`.
pub fn probe_system() -> FgProbe {
    let mut out = FgProbe::default();
    let home = home_dir();

    // --- 1. implicit-layer manifest ---
    let xdg_data = std::env::var("XDG_DATA_HOME")
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| format!("{}/.local/share", home));

    for dir in [
        "/usr/share/vulkan/implicit_layer.d",
        "/etc/vulkan/implicit_layer.d",
    ] {
        if dir_has_lsfg(dir) {
            out.layer_found = true;
            out.layer_dir = dir.to_string();
            break;
        }
    }
    if !out.layer_found {
        let dir = format!("{}/vulkan/implicit_layer.d", xdg_data);
        if dir_has_lsfg(&dir) {
            out.layer_found = true;
            out.layer_dir = dir;
        }
    }

    // --- 2. lsfg-vk.dll ---
    if let Ok(env) = std::env::var("LSFGVK_DLL_PATH") {
        if let Some(dll) = resolve_lsfg_dll(&env) {
            out.dll_found = true;
            out.dll_path = dll;
        }
    }

    if !out.dll_found {
        let xdg_cfg = std::env::var("XDG_CONFIG_HOME")
            .ok()
            .filter(|s| !s.is_empty());
        let conf = match &xdg_cfg {
            Some(x) => format!("{}/lsfg-vk/conf.toml", x),
            None => format!("{}/.config/lsfg-vk/conf.toml", home),
        };
        if let Some(dll) = conf_toml_dll(&conf) {
            out.dll_found = true;
            out.dll_path = dll;
        } else {
            let conf2 = format!("{}/.config/lsfg-vk/conf.toml", home);
            if let Some(dll) = conf_toml_dll(&conf2) {
                out.dll_found = true;
                out.dll_path = dll;
            }
        }
    }

    if !out.dll_found {
        if let Some(dll) = steam_roots_dll() {
            out.dll_found = true;
            out.dll_path = dll;
        }
    }

    out
}

// ---------------------------------------------------------------------------
// Environment helpers
// ---------------------------------------------------------------------------

/// `fg_env_append_token()` — append a colon-separated token once.
fn env_append_token(name: &str, token: &str) {
    if token.is_empty() {
        return;
    }
    let cur = std::env::var(name).unwrap_or_default();
    if cur.is_empty() {
        std::env::set_var(name, token);
        return;
    }
    if cur.split(':').any(|part| part == token) {
        return;
    }
    std::env::set_var(name, format!("{}:{}", cur, token));
}

/// `fg_env_remove_token()` — remove a colon-separated token (empty fields
/// are dropped, like C's `flen > 0` condition).
fn env_remove_token(name: &str, token: &str) {
    if token.is_empty() {
        return;
    }
    let cur = match std::env::var(name) {
        Ok(c) if !c.is_empty() => c,
        _ => return,
    };
    let kept: Vec<&str> = cur
        .split(':')
        .filter(|part| *part != token && !part.is_empty())
        .collect();
    if kept.is_empty() {
        std::env::remove_var(name);
    } else {
        std::env::set_var(name, kept.join(":"));
    }
}

/// `fg_write_json_escaped()` — escape `\` and `"` for a JSON string body.
fn json_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        if ch == '\\' || ch == '"' {
            out.push('\\');
        }
        out.push(ch);
    }
    out
}

/// `fg_resolve_layer_lib()` — find a shared object next to the executable,
/// in the in-tree engine dirs, or in the system lib dirs; canonicalized like
/// C's realpath().
fn resolve_layer_lib(soname: &str) -> Option<String> {
    let mut exe_dir = String::new();
    if let Ok(path) = std::fs::read_link("/proc/self/exe") {
        if let Some(s) = path.to_str() {
            if let Some(slash) = s.rfind('/') {
                exe_dir = s[..slash].to_string();
            }
        }
    }

    let mut candidates: Vec<String> = Vec::new();
    if !exe_dir.is_empty() {
        candidates.push(format!("{}/{}", exe_dir, soname));
        candidates.push(format!("{}/../../../native/framegen/{}", exe_dir, soname));
        candidates.push(format!("{}/../../native/framegen/{}", exe_dir, soname));
        candidates.push(format!("{}/../lib/{}", exe_dir, soname));
    }
    candidates.push(format!("native/framegen/{}", soname));
    candidates.push(format!("/usr/local/lib/{}", soname));
    candidates.push(format!("/usr/lib/{}", soname));

    for cand in candidates {
        if !readable(&cand) {
            continue;
        }
        if let Ok(resolved) = std::fs::canonicalize(&cand) {
            return Some(resolved.to_string_lossy().into_owned());
        }
    }
    None
}

// ---------------------------------------------------------------------------
// dlsym boundary (all unsafe dlopen/dlsym/transmute isolated here)
// ---------------------------------------------------------------------------

mod dl {
    use std::sync::OnceLock;

    static NATIVE_HANDLE: OnceLock<usize> = OnceLock::new();

    /// `fg_native_sym()`'s handle cache: RTLD_NOLOAD probes so we only ever
    /// attach to an already-loaded `libeverlive-fg-native.so`.
    fn native_handle() -> usize {
        *NATIVE_HANDLE.get_or_init(|| {
            // SAFETY: all dlopen calls use valid NUL-terminated strings and
            // RTLD_NOLOAD|RTLD_LAZY; handles are only compared/stored, never
            // dlclose'd (process-lifetime cache, like C's static s_handle).
            unsafe {
                let mut h = libc::dlopen(
                    b"libeverlive-fg-native.so\0".as_ptr() as *const libc::c_char,
                    libc::RTLD_NOLOAD | libc::RTLD_LAZY,
                );
                if h.is_null() {
                    let mut bases: Vec<String> = Vec::new();
                    if let Ok(path) = std::fs::read_link("/proc/self/exe") {
                        if let Some(s) = path.to_str() {
                            if let Some(slash) = s.rfind('/') {
                                let exe_dir = &s[..slash];
                                bases.push(exe_dir.to_string());
                                bases.push(format!("{}/../../../native/framegen", exe_dir));
                                bases.push(format!("{}/../../native/framegen", exe_dir));
                            }
                        }
                    }
                    bases.push("native/framegen".to_string());
                    bases.push("/usr/local/lib".to_string());
                    bases.push("/usr/lib".to_string());
                    for base in bases {
                        let cand = format!("{}/libeverlive-fg-native.so", base);
                        let Ok(c) = std::ffi::CString::new(cand) else {
                            continue;
                        };
                        h = libc::dlopen(c.as_ptr(), libc::RTLD_NOLOAD | libc::RTLD_LAZY);
                        if !h.is_null() {
                            break;
                        }
                    }
                }
                h as usize
            }
        })
    }

    /// `fg_native_sym()` — dlsym in the cached native handle, falling back
    /// to RTLD_DEFAULT when no handle was found (C: same fallback).
    pub fn native_sym(name: &str) -> *mut libc::c_void {
        let cname = std::ffi::CString::new(name).expect("symbol name without NUL");
        let handle = native_handle();
        // SAFETY: `cname` is a valid NUL-terminated symbol name; dlsym does
        // not retain it. The returned pointer is only transmuted to the
        // exact function signature published by libeverlive-fg-native.so.
        unsafe {
            if handle != 0 {
                libc::dlsym(handle as *mut libc::c_void, cname.as_ptr())
            } else {
                libc::dlsym(libc::RTLD_DEFAULT, cname.as_ptr())
            }
        }
    }

    /// dlsym(RTLD_DEFAULT, name) for symbols exported into the global scope
    /// (used by C for the pacer and the native set_config fast path).
    pub fn default_sym(name: &str) -> *mut libc::c_void {
        let cname = std::ffi::CString::new(name).expect("symbol name without NUL");
        // SAFETY: see native_sym.
        unsafe { libc::dlsym(libc::RTLD_DEFAULT, cname.as_ptr()) }
    }
}

/// `fg_prepare_native_layer()` — resolve `libeverlive-fg-native.so`, write
/// the `VkLayer_EVERLIVE_fg_native.json` manifest, export the native env.
fn prepare_native_layer(cfg: &FgConfig, out: &mut FgProbe) -> bool {
    *out = FgProbe::default();
    let Some(lib_path) = resolve_layer_lib("libeverlive-fg-native.so") else {
        return false;
    };

    let xdg_cfg = std::env::var("XDG_CONFIG_HOME")
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| format!("{}/.config", home_dir()));

    let layer_dir = format!("{}/everlive/vk_layers", xdg_cfg);
    mkdir_p(&layer_dir);
    let json_path = format!("{}/VkLayer_EVERLIVE_fg_native.json", layer_dir);

    let mult = clamp_multiplier(cfg.multiplier);
    let json = format!(
        "{{\n  \"file_format_version\": \"1.1.0\",\n  \"layer\": {{\n    \"name\": \"VK_LAYER_EVERLIVE_fg_native\",\n    \"description\": \"EverLive Native Vulkan Compute Frame Generation\",\n    \"implementation_version\": \"1\",\n    \"library_path\": \"{}\",\n    \"type\": \"GLOBAL\",\n    \"api_version\": \"1.1.0\"\n  }}\n}}\n",
        json_escape(&lib_path)
    );
    if std::fs::write(&json_path, json).is_err() {
        return false;
    }

    std::env::set_var("EVERLIVE_FG_NATIVE_MULT", mult.to_string());
    std::env::set_var(
        "EVERLIVE_FG_NATIVE_FLOW_SCALE",
        format_scale(cfg.flow_scale),
    );
    std::env::set_var(
        "EVERLIVE_FG_NATIVE_PERF",
        if cfg.perf_mode { "1" } else { "0" },
    );

    // C: dlsym(RTLD_DEFAULT, "everlive_fg_native_set_config") and call it
    // when present (no-op when the layer is not loaded into this process).
    let sym = dl::default_sym("everlive_fg_native_set_config");
    if !sym.is_null() {
        // SAFETY: the symbol is published by libeverlive-fg-native.so with
        // the exact signature `void (*)(int, float, int)`; calling it with
        // that signature matches the C call site bit-for-bit.
        let set_cfg: extern "C" fn(libc::c_int, libc::c_float, libc::c_int) =
            unsafe { std::mem::transmute(sym) };
        set_cfg(mult, cfg.flow_scale, if cfg.perf_mode { 1 } else { 0 });
    }

    // Ensure lsfg-vk does not also attach when the native backend is chosen.
    std::env::set_var("DISABLE_LSFGVK", "1");
    std::env::remove_var("DISABLE_EVERLIVE_FG_NATIVE");
    std::env::set_var("EVERLIVE_FG_NATIVE", "1");
    env_append_token("VK_ADD_LAYER_PATH", &layer_dir);
    env_append_token("VK_INSTANCE_LAYERS", "VK_LAYER_EVERLIVE_fg_native");

    out.layer_found = true;
    out.dll_found = true;
    out.layer_dir = layer_dir;
    out.dll_path = lib_path;
    true
}

/// `everlive_fg_apply_env()` — export the environment for the selected
/// backend. Returns `layer_found && dll_found` for the lsfg backend, or the
/// native layer preparation result.
pub fn apply_env(cfg: &FgConfig, out: &mut FgProbe) -> bool {
    if cfg.native_backend {
        return prepare_native_layer(cfg, out);
    }

    std::env::remove_var("EVERLIVE_FG_NATIVE");
    std::env::set_var("DISABLE_EVERLIVE_FG_NATIVE", "1");
    env_remove_token("VK_INSTANCE_LAYERS", "VK_LAYER_EVERLIVE_fg_native");

    // Re-probe: the user may have just installed lsfg-vk or the game.
    *out = probe_system();

    // Never let a stale "disable" poison the instance we are about to make.
    std::env::remove_var("DISABLE_LSFGVK");
    // FP16 acceleration stays enabled.
    std::env::remove_var("LSFGVK_NO_FP16");

    let mult = clamp_multiplier(cfg.multiplier);
    std::env::set_var("LSFGVK_ENV", "1");
    std::env::set_var("LSFGVK_MULTIPLIER", mult.to_string());
    std::env::set_var("LSFGVK_FLOW_SCALE", format_scale(cfg.flow_scale));

    if cfg.perf_mode {
        std::env::set_var("LSFGVK_PERFORMANCE_MODE", "1");
    } else {
        std::env::remove_var("LSFGVK_PERFORMANCE_MODE");
    }

    // C condition preserved verbatim (including the multiplier >= 2 term).
    if cfg.mode == EVERLIVE_FG_OFF || !cfg.low_latency || mult >= 3 || cfg.multiplier >= 2 {
        std::env::remove_var("LSFGVK_PRESERVE_SWAPCHAIN_IMAGE_COUNT");
    } else {
        std::env::set_var("LSFGVK_PRESERVE_SWAPCHAIN_IMAGE_COUNT", "1");
    }

    if out.dll_found {
        std::env::set_var("LSFGVK_DLL_PATH", &out.dll_path);
    }

    out.layer_found && out.dll_found
}

/// `everlive_fg_write_toml()` — write `~/.config/everlive/lsfg.toml`.
pub fn write_toml(cfg: &FgConfig, probe: Option<&FgProbe>) {
    let home = home_dir();
    let dir = format!("{}/.config/everlive", home);
    mkdir_p(&dir);
    let path = format!("{}/lsfg.toml", dir);

    let mut content = String::new();
    content.push_str("# Managed by EverLive - reference profile.\n");
    content.push_str("# The engine drives lsfg-vk through LSFGVK_* environment\n");
    content.push_str("# variables; this file documents and mirrors that setup.\n");
    content.push_str("version = 2\n\n");
    content.push_str("[global]\nallow_fp16 = true\n");
    if let Some(p) = probe {
        if p.dll_found {
            content.push_str(&format!("dll = \"{}\"\n", p.dll_path));
        }
    }
    content.push_str("\n[[profile]]\n");
    content.push_str("name = \"everlive\"\n");
    content.push_str("active_in = [\"gc573_user_streamer\", \"opengc570d-userd\"]\n");
    content.push_str(&format!(
        "multiplier = {}\n",
        clamp_multiplier(cfg.multiplier)
    ));
    content.push_str(&format!("flow_scale = {}\n", format_scale(cfg.flow_scale)));
    content.push_str(&format!(
        "performance_mode = {}\n",
        if cfg.perf_mode { "true" } else { "false" }
    ));
    content.push_str(&format!(
        "preserve_swapchain_image_count = {}\n",
        if cfg.low_latency { "true" } else { "false" }
    ));
    let _ = std::fs::write(&path, content);
}

// ---------------------------------------------------------------------------
// Pacer / native-layer runtime updates
// ---------------------------------------------------------------------------

/// `everlive_fg_target_output_hz()`.
pub fn target_output_hz(cfg: &FgConfig, source_hz: f64) -> f64 {
    if cfg.mode == EVERLIVE_FG_OFF {
        return 0.0;
    }
    let mut base_hz = if (20.0..=250.0).contains(&source_hz) {
        source_hz
    } else {
        60.0
    };
    if cfg.mode == EVERLIVE_FG_30_TO_60 && base_hz > 45.0 {
        base_hz *= 0.5;
    }
    base_hz * clamp_multiplier(cfg.multiplier) as f64
}

/// `everlive_fg_update_native_config()`.
pub fn update_native_config(cfg: &FgConfig) {
    if !cfg.native_backend {
        return;
    }
    let sym = dl::native_sym("everlive_fg_native_set_config");
    if !sym.is_null() {
        // SAFETY: signature published by libeverlive-fg-native.so:
        // `void everlive_fg_native_set_config(int mult, float scale, int perf)`.
        let set_cfg: extern "C" fn(libc::c_int, libc::c_float, libc::c_int) =
            unsafe { std::mem::transmute(sym) };
        let mult = if cfg.mode == EVERLIVE_FG_OFF {
            1
        } else {
            clamp_multiplier(cfg.multiplier)
        };
        set_cfg(mult, cfg.flow_scale, if cfg.perf_mode { 1 } else { 0 });
    }
}

/// `everlive_fg_update_native_ext()`.
pub fn update_native_ext(
    upscale_mode: i32,
    sharpness: f32,
    hud_preset: i32,
    bypass: i32,
    freeze: i32,
) {
    let sym = dl::native_sym("everlive_fg_native_set_ext");
    if !sym.is_null() {
        // SAFETY: signature published by libeverlive-fg-native.so:
        // `void everlive_fg_native_set_ext(int, float, int, int, int)`.
        let set_ext: extern "C" fn(
            libc::c_int,
            libc::c_float,
            libc::c_int,
            libc::c_int,
            libc::c_int,
        ) = unsafe { std::mem::transmute(sym) };
        set_ext(upscale_mode, sharpness, hud_preset, bypass, freeze);
    }
}

/// `everlive_fg_update_native_source_hz()`.
pub fn update_native_source_hz(source_hz: f64) {
    if source_hz > 0.0 {
        std::env::set_var("EVERLIVE_FG_SOURCE_HZ", format!("{:.2}", source_hz));
    } else {
        std::env::remove_var("EVERLIVE_FG_SOURCE_HZ");
    }
    let sym = dl::native_sym("everlive_fg_native_set_source_hz");
    if !sym.is_null() {
        // SAFETY: signature published by libeverlive-fg-native.so:
        // `void everlive_fg_native_set_source_hz(double)`.
        let set_hz: extern "C" fn(libc::c_double) = unsafe { std::mem::transmute(sym) };
        set_hz(source_hz);
    }
}

/// `everlive_fg_update_pacer_hz()` — export `EVERLIVE_VK_PACER_HZ` and call
/// into a globally-loaded pacer layer when present.
pub fn update_pacer_hz(target_hz: f64) {
    let buf = if target_hz > 10.0 && target_hz < 235.0 {
        // C: (int)(target_hz * 100.0 + 0.5), then "%d.%02d".
        let centihz = (target_hz * 100.0 + 0.5) as i32;
        format!("{}.{:02}", centihz / 100, centihz % 100)
    } else {
        "0".to_string()
    };
    std::env::set_var("EVERLIVE_VK_PACER_HZ", buf);

    let sym = dl::default_sym("everlive_vk_pacer_set_hz");
    if !sym.is_null() {
        // SAFETY: signature published by libeverlive-vk-pacer.so:
        // `void everlive_vk_pacer_set_hz(double)`.
        let set_hz: extern "C" fn(libc::c_double) = unsafe { std::mem::transmute(sym) };
        set_hz(target_hz);
    }
}

/// `everlive_fg_prepare_pacer()` — write the `VkLayer_EVERLIVE_pacer.json`
/// manifest and export the pacer environment. Returns false for the native
/// backend (the native layer does its own FIFO pacing) or when no target
/// Hz / no pacer library is available.
pub fn prepare_pacer(cfg: &FgConfig, source_hz: f64) -> bool {
    let target_hz = target_output_hz(cfg, source_hz);

    if cfg.native_backend {
        update_pacer_hz(0.0);
        return false;
    }
    update_pacer_hz(target_hz);
    if target_hz <= 0.0 {
        return false;
    }

    let Some(lib_path) = resolve_layer_lib("libeverlive-vk-pacer.so") else {
        return false;
    };

    let xdg_cfg = std::env::var("XDG_CONFIG_HOME")
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| format!("{}/.config", home_dir()));

    let layer_dir = format!("{}/everlive/vk_layers", xdg_cfg);
    mkdir_p(&layer_dir);
    let json_path = format!("{}/VkLayer_EVERLIVE_pacer.json", layer_dir);

    let json = format!(
        "{{\n  \"file_format_version\": \"1.1.0\",\n  \"layer\": {{\n    \"name\": \"VK_LAYER_EVERLIVE_pacer\",\n    \"description\": \"EverLive Vulkan framegen present pacer\",\n    \"implementation_version\": \"1\",\n    \"library_path\": \"{}\",\n    \"type\": \"GLOBAL\",\n    \"api_version\": \"1.4.0\"\n  }}\n}}\n",
        json_escape(&lib_path)
    );
    if std::fs::write(&json_path, json).is_err() {
        return false;
    }

    env_append_token("VK_ADD_LAYER_PATH", &layer_dir);
    env_append_token("VK_INSTANCE_LAYERS", "VK_LAYER_EVERLIVE_pacer");
    true
}

// ---------------------------------------------------------------------------
// Phase-locked 2:1 HDMI parity deduplicator
// ---------------------------------------------------------------------------

struct CadenceGrids {
    prev_raw: [u8; GRID_CELLS],
    scratch: [u8; GRID_CELLS],
}

/// Port of `struct everlive_fg_cadence`. The grid buffers are `None` when
/// C's `everlive_fg_cadence_init` returns early (width < 2 || height < 2) or
/// the calloc fails — `classify` then always reports DUPLICATE like C.
pub struct FgCadence {
    pub width: u32,
    pub height: u32,
    grids: Option<Box<CadenceGrids>>,
    pub have_prev: bool,
    pub raw_frames: u32,
    pub unique_frames: u32,
    pub duplicates: u32,
    pub parity_flips: u32,
    pub even_mad_ema: f32,
    pub odd_mad_ema: f32,
    pub active_parity: i32,
    pub locked: bool,
    pub auto_locked: bool,
    pub consecutive_60p: u32,
    pub last_mad: f32,
    pub prev_raw_mad: f32,
    pub last_unique_us: u64,
    pub dt_unique_us: u64,
    pub smoothed_dt_us: f64,
}

impl FgCadence {
    /// `everlive_fg_cadence_init()`.
    pub fn new(width: u32, height: u32) -> Self {
        let grids = if width < 2 || height < 2 {
            None
        } else {
            Some(Box::new(CadenceGrids {
                prev_raw: [0; GRID_CELLS],
                scratch: [0; GRID_CELLS],
            }))
        };
        FgCadence {
            width,
            height,
            grids,
            have_prev: false,
            raw_frames: 0,
            unique_frames: 0,
            duplicates: 0,
            parity_flips: 0,
            even_mad_ema: 0.0,
            odd_mad_ema: 0.0,
            active_parity: 0,
            locked: false,
            auto_locked: false,
            consecutive_60p: 0,
            last_mad: 0.0,
            prev_raw_mad: 0.0,
            last_unique_us: 0,
            dt_unique_us: 0,
            smoothed_dt_us: 0.0,
        }
    }

    /// `everlive_fg_cadence_reset()` (buffers keep their allocation).
    pub fn reset(&mut self) {
        self.have_prev = false;
        self.raw_frames = 0;
        self.unique_frames = 0;
        self.duplicates = 0;
        self.parity_flips = 0;
        self.even_mad_ema = 0.0;
        self.odd_mad_ema = 0.0;
        self.active_parity = 0;
        self.locked = false;
        self.auto_locked = false;
        self.consecutive_60p = 0;
        self.last_mad = 0.0;
        self.prev_raw_mad = 0.0;
        self.last_unique_us = 0;
        self.dt_unique_us = 0;
        self.smoothed_dt_us = 0.0;
    }

    /// `fg_cadence_sample()` — 4x2 box-filtered 64x36 luma grid with the
    /// letterbox/ticker margin skipped. Integer math identical to C.
    ///
    /// `yuyv` must hold at least `width * height * 2` bytes; C reads out of
    /// bounds otherwise (UB) — Rust slice indexing panics instead.
    fn sample(&mut self, yuyv: &[u8]) {
        let width = self.width;
        let height = self.height;
        let stride = (width * 2) as usize;
        let top = height * EVERLIVE_FG_GRID_MARGIN_PCT / 100;
        let active = height - top * 2;
        let Some(grids) = self.grids.as_mut() else {
            return;
        };

        for gy in 0..EVERLIVE_FG_GRID_H as u32 {
            let mut y = top + (active * (gy * 2 + 1)) / (EVERLIVE_FG_GRID_H as u32 * 2);
            if y >= height {
                y = height - 1;
            }
            let y1 = if y + 1 < height { y + 1 } else { y };
            let row0 = &yuyv[y as usize * stride..];
            let row1 = &yuyv[y1 as usize * stride..];

            for gx in 0..EVERLIVE_FG_GRID_W as u32 {
                let mut x = (width * (gx * 2 + 1)) / (EVERLIVE_FG_GRID_W as u32 * 2);
                if x >= width {
                    x = width - 1;
                }
                x &= !1;

                let mut sum: u32 = 0;
                for k in 0..4u32 {
                    let mut px = x + k * 2;
                    if px + 1 >= width {
                        px = width - 2;
                    }
                    sum += row0[px as usize * 2] as u32 + row0[px as usize * 2 + 2] as u32;
                    sum += row1[px as usize * 2] as u32 + row1[px as usize * 2 + 2] as u32;
                }

                grids.scratch[gy as usize * EVERLIVE_FG_GRID_W + gx as usize] =
                    ((sum + 8) / 16) as u8;
            }
        }
    }

    /// `fg_cadence_measure()` — mean absolute luma difference over the grid.
    fn measure(&self) -> f32 {
        let Some(grids) = self.grids.as_ref() else {
            return 0.0;
        };
        let mut total: u64 = 0;
        for i in 0..GRID_CELLS {
            let diff = grids.prev_raw[i] as i32 - grids.scratch[i] as i32;
            total += diff.unsigned_abs() as u64;
        }
        // C: (float)total / (float)cells — same rounding via `as f32`.
        total as f32 / GRID_CELLS as f32
    }

    /// `fg_cadence_relock()`.
    fn relock(&mut self) {
        let want = if self.even_mad_ema > self.odd_mad_ema * FG_LOCK_RATIO + FG_LOCK_BIAS {
            0
        } else if self.odd_mad_ema > self.even_mad_ema * FG_LOCK_RATIO + FG_LOCK_BIAS {
            1
        } else {
            return;
        };

        if !self.locked || want != self.active_parity {
            self.parity_flips += 1;
        }
        self.active_parity = want;
        self.locked = true;
    }

    /// `everlive_fg_cadence_classify()` — all f32 math mirrors the C
    /// expression structure exactly (same literals, same operation order).
    pub fn classify(&mut self, yuyv: &[u8], now_us: u64) -> i32 {
        if self.grids.is_none() {
            return EVERLIVE_FG_DUPLICATE;
        }

        self.sample(yuyv);

        if !self.have_prev {
            {
                let g = self.grids.as_mut().expect("grids checked above");
                g.prev_raw.copy_from_slice(&g.scratch);
            }
            self.have_prev = true;
            self.raw_frames = 1;
            self.active_parity = 0;
            self.locked = false;
            self.last_unique_us = now_us;
            self.unique_frames += 1;
            return EVERLIVE_FG_UNIQUE;
        }

        let parity = self.raw_frames & 1;
        let mad = self.measure();
        self.last_mad = mad;

        {
            let min_m = mad.min(self.prev_raw_mad);
            let max_m = mad.max(self.prev_raw_mad);

            if min_m > 1.1 && max_m < min_m * 2.5 + 0.6 {
                self.consecutive_60p += 1;
            } else if max_m > min_m * 3.0 + 0.8 || max_m < 0.6 {
                self.consecutive_60p = 0;
            }
        }

        // Instantaneous phase-slip recovery (A, A, A, B, B).
        if parity as i32 != self.active_parity
            && mad > self.prev_raw_mad * FG_SLIP_MAD_FACTOR
            && mad > FG_SLIP_MAD_MIN
        {
            let tmp = self.even_mad_ema;
            self.active_parity = parity as i32;
            self.parity_flips += 1;

            self.even_mad_ema = self.odd_mad_ema;
            self.odd_mad_ema = tmp;
            if parity == 0 && self.even_mad_ema < mad * 0.5 {
                self.even_mad_ema = mad * 0.5;
            }
            if parity == 1 && self.odd_mad_ema < mad * 0.5 {
                self.odd_mad_ema = mad * 0.5;
            }
        }

        if parity == 0 {
            self.even_mad_ema =
                self.even_mad_ema * (1.0 - FG_MAD_EMA_ALPHA) + mad * FG_MAD_EMA_ALPHA;
        } else {
            self.odd_mad_ema = self.odd_mad_ema * (1.0 - FG_MAD_EMA_ALPHA) + mad * FG_MAD_EMA_ALPHA;
        }

        self.relock();

        {
            let hi = self.even_mad_ema.max(self.odd_mad_ema);
            let lo = self.even_mad_ema.min(self.odd_mad_ema);

            if !self.auto_locked {
                if self.raw_frames >= 8 && self.consecutive_60p == 0 && hi > lo * 3.0 + 0.55 {
                    self.auto_locked = true;
                }
            } else if self.consecutive_60p >= 10 && hi < lo * 2.0 + 0.8 {
                self.auto_locked = false;
                self.last_unique_us = 0;
                self.smoothed_dt_us = 0.0;
            }
        }

        if parity as i32 != self.active_parity {
            self.duplicates += 1;
            self.raw_frames += 1;
            self.prev_raw_mad = mad;
            let g = self.grids.as_mut().expect("grids checked above");
            g.prev_raw.copy_from_slice(&g.scratch);
            return EVERLIVE_FG_DUPLICATE;
        }

        if self.last_unique_us != 0 && now_us > self.last_unique_us {
            let dt = now_us - self.last_unique_us;
            let mut clamped = dt as f64;
            // C-parity: if/else clamping (f64::clamp would panic on NaN).
            #[allow(clippy::manual_clamp)]
            {
                if clamped < 14000.0 {
                    clamped = 14000.0;
                }
                if clamped > 50000.0 {
                    clamped = 50000.0;
                }
            }
            if dt < 200_000 {
                self.dt_unique_us = dt;
                if self.smoothed_dt_us <= 0.0 {
                    self.smoothed_dt_us = clamped;
                } else {
                    self.smoothed_dt_us = self.smoothed_dt_us * 0.85 + clamped * 0.15;
                }
            }
        }

        self.last_unique_us = now_us;
        self.unique_frames += 1;
        self.raw_frames += 1;
        self.prev_raw_mad = mad;
        let g = self.grids.as_mut().expect("grids checked above");
        g.prev_raw.copy_from_slice(&g.scratch);
        EVERLIVE_FG_UNIQUE
    }

    /// `everlive_fg_cadence_unique_fps()`.
    pub fn unique_fps(&self) -> f64 {
        if self.smoothed_dt_us <= 0.0 {
            return 0.0;
        }
        1_000_000.0 / self.smoothed_dt_us
    }
}

// ---------------------------------------------------------------------------
// Capture ring & presentation hand-off
// ---------------------------------------------------------------------------

/// Frame filter callback (C: `everlive_fg_frame_filter`). Runs under the
/// ring lock, on the slot buffer in place.
pub type FrameFilter = Box<dyn FnMut(&mut [u8], u32, u32) + Send>;

struct Slot {
    buf: Option<Box<[u8]>>,
    ts: u64,
    used: bool,
}

struct Inner {
    cfg: FgConfig,
    width: u32,
    height: u32,
    slot_bytes: usize,
    slots: [Slot; FG_INPUT_SLOTS],
    queue: [usize; FG_INPUT_SLOTS],
    head: usize,
    tail: usize,
    count: usize,
    taken_slot: i32,
    has_unread: bool,
    in_flight: bool,
    cadence: FgCadence,
    source_hz_x100: u32,
    source_fast: bool,
    prev_raw_ts: u64,
    probe: FgProbe,
    vulkan_active: bool,
    filter: Option<FrameFilter>,
    input_dropped: u32,
    present_win_start: u64,
    present_win_count: u32,
    present_fps: f64,
    raw_win_start: u64,
    raw_win_count: u32,
    raw_fps: f64,
}

impl Inner {
    fn new(cfg: FgConfig) -> Self {
        Inner {
            cfg,
            width: 0,
            height: 0,
            slot_bytes: 0,
            slots: std::array::from_fn(|_| Slot {
                buf: None,
                ts: 0,
                used: false,
            }),
            queue: [0; FG_INPUT_SLOTS],
            head: 0,
            tail: 0,
            count: 0,
            taken_slot: -1,
            has_unread: false,
            in_flight: false,
            cadence: FgCadence::new(0, 0),
            source_hz_x100: 0,
            source_fast: false,
            prev_raw_ts: 0,
            probe: FgProbe::default(),
            vulkan_active: false,
            filter: None,
            input_dropped: 0,
            present_win_start: 0,
            present_win_count: 0,
            present_fps: 0.0,
            raw_win_start: 0,
            raw_win_count: 0,
            raw_fps: 0.0,
        }
    }

    /// `fg_slot_free_all_locked()`.
    fn slot_free_all(&mut self) {
        for slot in self.slots.iter_mut() {
            slot.buf = None;
            slot.used = false;
            slot.ts = 0;
        }
        self.head = 0;
        self.tail = 0;
        self.count = 0;
        self.slot_bytes = 0;
        self.taken_slot = -1;
        self.has_unread = false;
        self.in_flight = false;
    }
}

/// `fg_source_is_fast()` — decide whether the HDMI source looks like a
/// duplicated 60 Hz container.
fn source_is_fast(fg: &mut Inner, now: u64) -> bool {
    let fast = if fg.source_hz_x100 != 0 {
        fg.source_hz_x100 > EVERLIVE_FG_DEDUP_MIN_HZ_X100
            && fg.source_hz_x100 <= EVERLIVE_FG_DEDUP_MAX_HZ_X100
    } else if fg.prev_raw_ts != 0 && now > fg.prev_raw_ts {
        let dt = now - fg.prev_raw_ts;
        (11_000..24_000).contains(&dt)
    } else {
        true
    };
    fg.prev_raw_ts = now;
    fast
}

/// Port of `struct everlive_framegen`: capture ring + present hand-off.
///
/// Thread-safety matches C (mutex + condition variable); the condition
/// variable uses relative timeouts, which is equivalent to C's
/// CLOCK_MONOTONIC absolute deadline for a fixed timeout budget.
pub struct Framegen {
    inner: Mutex<Inner>,
    cond: Condvar,
}

impl Framegen {
    /// `everlive_framegen_create()`.
    pub fn new(cfg: Option<&FgConfig>) -> Self {
        let mut c = FgConfig::default();
        if let Some(cfg) = cfg {
            let mut mode = cfg.mode;
            if !(EVERLIVE_FG_OFF..=EVERLIVE_FG_30_TO_60).contains(&mode) {
                mode = EVERLIVE_FG_OFF;
            }
            c = *cfg;
            c.mode = mode;
            c.multiplier = clamp_multiplier(cfg.multiplier);
            // C-parity: if/else clamping (f32::clamp would panic on NaN).
            #[allow(clippy::manual_clamp)]
            {
                if c.flow_scale < 0.5 {
                    c.flow_scale = 0.5;
                }
                if c.flow_scale > 1.0 {
                    c.flow_scale = 1.0;
                }
            }
        }
        Framegen {
            inner: Mutex::new(Inner::new(c)),
            cond: Condvar::new(),
        }
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// `everlive_framegen_set_config()`.
    pub fn set_config(&self, cfg: &FgConfig) {
        let mut next = *cfg;
        if !(EVERLIVE_FG_OFF..=EVERLIVE_FG_30_TO_60).contains(&next.mode) {
            next.mode = EVERLIVE_FG_OFF;
        }
        next.multiplier = clamp_multiplier(next.multiplier);
        // C-parity: if/else clamping (f32::clamp would panic on NaN).
        #[allow(clippy::manual_clamp)]
        {
            if next.flow_scale < 0.5 {
                next.flow_scale = 0.5;
            }
            if next.flow_scale > 1.0 {
                next.flow_scale = 1.0;
            }
        }

        let mut fg = self.lock();
        let previous_mode = fg.cfg.mode;
        fg.cfg = next;

        if next.mode != previous_mode {
            for slot in fg.slots.iter_mut() {
                slot.used = false;
            }
            fg.head = 0;
            fg.tail = 0;
            fg.count = 0;
            fg.taken_slot = -1;
            fg.has_unread = false;
            fg.in_flight = false;
            fg.cadence.reset();
            fg.source_fast = true;
            fg.prev_raw_ts = 0;
        }
    }

    /// `everlive_framegen_get_config()`.
    pub fn get_config(&self) -> FgConfig {
        self.lock().cfg
    }

    /// `everlive_framegen_set_frame_filter()`. C stores the pointer without
    /// locking; Rust takes the lock (the filter is invoked under the lock in
    /// `input`, so this only removes a C data race).
    pub fn set_frame_filter(&self, filter: Option<FrameFilter>) {
        self.lock().filter = filter;
    }

    /// `everlive_framegen_set_source_hz()`.
    pub fn set_source_hz(&self, hz_x100: u32) {
        self.lock().source_hz_x100 = hz_x100;
    }

    /// `everlive_framegen_set_probe()`.
    pub fn set_probe(&self, probe: &FgProbe) {
        self.lock().probe = probe.clone();
    }

    /// `everlive_framegen_set_vulkan_active()`.
    pub fn set_vulkan_active(&self, active: bool) {
        self.lock().vulkan_active = active;
    }

    /// `everlive_framegen_resize()`.
    pub fn resize(&self, width: u32, height: u32) -> Result<(), i32> {
        let width = width & !1;
        if width < 16 || height < 16 {
            return Err(-libc::EINVAL);
        }
        let bytes = width as usize * height as usize * 2;

        let mut fg = self.lock();
        if width == fg.width && height == fg.height && fg.slot_bytes != 0 {
            return Ok(());
        }

        fg.slot_free_all();
        fg.width = width;
        fg.height = height;
        fg.slot_bytes = bytes;

        for slot in fg.slots.iter_mut() {
            slot.buf = Some(vec![0u8; bytes].into_boxed_slice());
            slot.used = false;
        }
        fg.head = 0;
        fg.tail = 0;
        fg.count = 0;
        fg.input_dropped = 0;

        fg.cadence = FgCadence::new(width, height);
        fg.source_fast = true;
        fg.prev_raw_ts = 0;

        Ok(())
    }

    /// `everlive_framegen_input()`.
    ///
    /// `yuyv` must hold at least `slot_bytes` bytes; C's `memcpy` would read
    /// out of bounds otherwise (UB) — Rust drops the frame instead.
    pub fn input(&self, yuyv: &[u8], frame_us: u64) {
        let now = if frame_us != 0 { frame_us } else { now_us() };

        let mut fg = self.lock();

        if fg.slot_bytes == 0 || fg.slots[0].buf.is_none() {
            return;
        }
        if yuyv.len() < fg.slot_bytes {
            // C: memcpy overflow read (UB). Rust: drop the frame.
            return;
        }

        fg.raw_win_count += 1;
        if fg.raw_win_start == 0 {
            fg.raw_win_start = now;
        }
        if now > fg.raw_win_start + 1_000_000 {
            fg.raw_fps = fg.raw_win_count as f64 * 1_000_000.0 / (now - fg.raw_win_start) as f64;
            fg.raw_win_start = now;
            fg.raw_win_count = 0;
        }

        fg.source_fast = source_is_fast(&mut fg, now);

        let mut accept = true;
        if fg.source_fast
            && (fg.cfg.mode == EVERLIVE_FG_30_TO_60 || fg.cfg.mode == EVERLIVE_FG_60_TO_120)
        {
            let cls = fg.cadence.classify(yuyv, now);
            if fg.cfg.mode == EVERLIVE_FG_30_TO_60 || fg.cadence.auto_locked {
                accept = cls == EVERLIVE_FG_UNIQUE;
            }
        }

        if !accept {
            return;
        }

        let mut slot = FG_INPUT_SLOTS;
        for (i, s) in fg.slots.iter().enumerate() {
            if !s.used && s.buf.is_some() {
                slot = i;
                break;
            }
        }
        if slot == FG_INPUT_SLOTS {
            let old = fg.queue[fg.tail];
            fg.slots[old].used = false;
            fg.tail = (fg.tail + 1) % FG_INPUT_SLOTS;
            fg.count -= 1;
            fg.input_dropped += 1;
            slot = old;
        }

        {
            let bytes = fg.slot_bytes;
            let buf = fg.slots[slot].buf.as_mut().expect("slot buffer present");
            buf[..bytes].copy_from_slice(&yuyv[..bytes]);
        }
        if fg.filter.is_some() {
            // Move the filter out of the ring while it runs so the slot
            // buffer borrow and the filter borrow do not overlap; input
            // holds the ring lock, so no other thread can observe the
            // transient None.
            let bytes = fg.slot_bytes;
            let width = fg.width;
            let height = fg.height;
            let mut filter = fg.filter.take().expect("checked above");
            {
                let buf = fg.slots[slot].buf.as_mut().expect("slot buffer present");
                filter(&mut buf[..bytes], width, height);
            }
            fg.filter = Some(filter);
        }

        fg.slots[slot].ts = now;
        fg.slots[slot].used = true;
        let head = fg.head;
        fg.queue[head] = slot;
        fg.head = (head + 1) % FG_INPUT_SLOTS;
        fg.count += 1;
        fg.has_unread = true;

        // C signals the condition while holding the mutex; do the same so a
        // waiter cannot miss the wakeup between predicate check and sleep.
        self.cond.notify_one();
    }

    /// `everlive_framegen_take()` — coalesces the queue to the newest frame
    /// and hands it out. The returned guard dereferences to the frame pixels
    /// and performs the C `everlive_framegen_release()` steps on drop.
    ///
    /// Contract (same as C): do not call `resize`, a mode-changing
    /// `set_config`, or drop the `Framegen` while a [`TakenFrame`] is alive.
    pub fn take(&self) -> Option<TakenFrame<'_>> {
        let mut fg = self.lock();

        if fg.count == 0 {
            return None;
        }

        while fg.count > 1 {
            let old = fg.queue[fg.tail];
            fg.tail = (fg.tail + 1) % FG_INPUT_SLOTS;
            fg.count -= 1;
            fg.slots[old].used = false;
            fg.input_dropped += 1;
        }

        let slot = fg.queue[fg.tail];
        fg.tail = (fg.tail + 1) % FG_INPUT_SLOTS;
        fg.count -= 1;
        fg.taken_slot = slot as i32;
        fg.in_flight = true;
        fg.has_unread = false;

        let (ptr, len) = {
            let buf = fg.slots[slot].buf.as_ref().expect("slot buffer present");
            (buf.as_ptr(), buf.len())
        };

        let now = now_us();
        fg.present_win_count += 1;
        if fg.present_win_start == 0 {
            fg.present_win_start = now;
        }
        if now > fg.present_win_start + 1_000_000 {
            fg.present_fps =
                fg.present_win_count as f64 * 1_000_000.0 / (now - fg.present_win_start) as f64;
            fg.present_win_start = now;
            fg.present_win_count = 0;
        }

        drop(fg);
        Some(TakenFrame { fg: self, ptr, len })
    }

    /// `everlive_framegen_release()` — also invoked automatically when a
    /// [`TakenFrame`] guard drops.
    pub fn release(&self) {
        let mut fg = self.lock();
        let taken = fg.taken_slot;
        if taken >= 0 && (taken as usize) < FG_INPUT_SLOTS {
            fg.slots[taken as usize].used = false;
        }
        fg.taken_slot = -1;
        fg.in_flight = false;
        if fg.count > 0 {
            fg.has_unread = true;
            self.cond.notify_one();
        }
    }

    /// `everlive_framegen_has_unread()`.
    pub fn has_unread(&self) -> bool {
        self.lock().count > 0
    }

    /// `everlive_framegen_wait()` — block until a frame is readable or the
    /// timeout (microseconds) expires. Returns true when a frame is ready.
    pub fn wait(&self, timeout_us: u32) -> bool {
        let mut fg = self.lock();
        if fg.has_unread && !fg.in_flight {
            return true;
        }

        let deadline =
            std::time::Instant::now() + std::time::Duration::from_micros(timeout_us as u64);

        while !fg.has_unread && !fg.in_flight {
            let now = std::time::Instant::now();
            if now >= deadline {
                break;
            }
            let remaining = deadline.saturating_duration_since(now);
            let (guard, res) = self
                .cond
                .wait_timeout(fg, remaining)
                .unwrap_or_else(|e| e.into_inner());
            fg = guard;
            if res.timed_out() {
                break;
            }
        }

        fg.has_unread && !fg.in_flight
    }

    /// `everlive_framegen_get_stats()`.
    pub fn get_stats(&self) -> FgStats {
        let fg = self.lock();
        let mut out = FgStats {
            mode: fg.cfg.mode,
            multiplier: clamp_multiplier(fg.cfg.multiplier),
            native_backend: fg.cfg.native_backend,
            layer_found: fg.probe.layer_found,
            dll_found: fg.probe.dll_found,
            dll_path: fg.probe.dll_path.clone(),
            vulkan_active: fg.vulkan_active,
            deduplicator_active: fg.source_fast
                && (fg.cfg.mode == EVERLIVE_FG_30_TO_60 || fg.cadence.auto_locked),
            flow_scale: fg.cfg.flow_scale,
            perf_mode: fg.cfg.perf_mode,
            low_latency: fg.cfg.low_latency,
            present_fps: fg.present_fps,
            raw_fps: fg.raw_fps,
            unique_fps: fg.cadence.unique_fps(),
            unique_frames: fg.cadence.unique_frames,
            duplicates: fg.cadence.duplicates,
            parity_flips: fg.cadence.parity_flips,
            input_dropped: fg.input_dropped,
            queued: fg.count as u32,
            ..Default::default()
        };

        if fg.probe.layer_found && (fg.probe.dll_found || fg.cfg.native_backend) && fg.vulkan_active
        {
            out.output_fps = fg.present_fps * out.multiplier as f64;
        } else {
            out.output_fps = fg.present_fps;
        }
        out
    }
}

/// RAII guard returned by [`Framegen::take`]; dereferences to the captured
/// frame pixels and runs the C `everlive_framegen_release()` steps on drop.
pub struct TakenFrame<'a> {
    fg: &'a Framegen,
    ptr: *const u8,
    len: usize,
}

impl<'a> std::ops::Deref for TakenFrame<'a> {
    type Target = [u8];

    fn deref(&self) -> &[u8] {
        // SAFETY: `ptr`/`len` describe a slot buffer owned by `self.fg`.
        // The allocation is stable (Box heap buffer, never reallocated while
        // sized) and the slot stays marked used — so `input` cannot overwrite
        // it — until this guard drops and runs `release()`. This mirrors the
        // C take()/release() pointer contract; callers must not resize,
        // mode-switch, or drop the Framegen while holding the guard.
        unsafe { std::slice::from_raw_parts(self.ptr, self.len) }
    }
}

impl<'a> Drop for TakenFrame<'a> {
    fn drop(&mut self) {
        self.fg.release();
    }
}
