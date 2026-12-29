// SPDX-License-Identifier: GPL-2.0-only
//! Line-buffered, timestamped stdout/stderr logging.
//!
//! Port of `everlive_log.c`. Unless `EVERLIVE_LOG_TIMESTAMPS=0`, every line
//! is prefixed with the time since start as "[  12.345] ".

use std::io::Write;
use std::sync::OnceLock;
use std::time::Instant;

static START_TIME: OnceLock<Instant> = OnceLock::new();
static START_WALL: OnceLock<String> = OnceLock::new();
static TIMESTAMPS_ENABLED: OnceLock<bool> = OnceLock::new();

/// Make stdout/stderr line-buffered and record the start time.
/// Call once from main(), after argument parsing.
pub fn log_init() {
    let _ = START_TIME.set(Instant::now());
    let wall = {
        // Format wall-clock start time for the log banner.
        let now = std::time::SystemTime::now();
        let duration = now
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default();
        let secs = duration.as_secs();
        // Simple UTC formatting without external deps.
        let days = secs / 86400;
        let secs_of_day = secs % 86400;
        let hour = secs_of_day / 3600;
        let min = (secs_of_day % 3600) / 60;
        let sec = secs_of_day % 60;
        // Civil date from days since epoch (Howard Hinnant's algorithm).
        let z = days as i64 + 719468;
        let era = if z >= 0 { z } else { z - 146096 } / 146097;
        let doe = (z - era * 146097) as u64;
        let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
        let y = yoe as i64 + era * 400;
        let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
        let mp = (5 * doy + 2) / 153;
        let d = doy - (153 * mp + 2) / 5 + 1;
        let m = if mp < 10 { mp + 3 } else { mp - 9 };
        let year = if m <= 2 { y + 1 } else { y };
        format!(
            "{:04}-{:02}-{:02} {:02}:{:02}:{:02} UTC",
            year, m, d, hour, min, sec
        )
    };
    let _ = START_WALL.set(wall);
    let enabled = std::env::var("EVERLIVE_LOG_TIMESTAMPS")
        .map(|v| v != "0")
        .unwrap_or(true);
    let _ = TIMESTAMPS_ENABLED.set(enabled);
}

/// Wall-clock time `log_init()` ran, for the log banner.
pub fn log_start_time() -> &'static str {
    START_WALL.get().map(|s| s.as_str()).unwrap_or("")
}

/// Prefix for log lines: "[  12.345] " or empty when timestamps disabled.
pub fn log_prefix() -> String {
    let enabled = TIMESTAMPS_ENABLED.get().copied().unwrap_or(true);
    if !enabled {
        return String::new();
    }
    let start = match START_TIME.get() {
        Some(t) => t,
        None => return String::new(),
    };
    let elapsed = start.elapsed();
    let secs = elapsed.as_secs();
    let millis = elapsed.subsec_millis();
    format!("[{:6}.{:03}] ", secs, millis)
}

/// Write a timestamped line to stderr.
pub fn log_err(msg: &str) {
    let prefix = log_prefix();
    let stderr = std::io::stderr();
    let mut handle = stderr.lock();
    let _ = writeln!(handle, "{}{}", prefix, msg);
}

/// Write a timestamped line to stdout.
pub fn log_out(msg: &str) {
    let prefix = log_prefix();
    let stdout = std::io::stdout();
    let mut handle = stdout.lock();
    let _ = writeln!(handle, "{}{}", prefix, msg);
}
