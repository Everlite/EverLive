// SPDX-License-Identifier: GPL-2.0-only
//! Stateless JSON-RPC request helpers for everlive-ctl.
//!
//! Port of `everlive_ctl_proto.c`. Kept separate from the CLI binary so the
//! serialization and validation logic can be exercised by unit tests without
//! a control socket.

use crate::json;

/// Serialize a JSON-RPC 2.0 request.
/// Returns Ok(bytes_written) or Err(()) if the result does not fit in `out`.
pub fn ctl_build_request(method: &str, params: Option<&str>, out: &mut [u8]) -> Result<usize, ()> {
    if out.is_empty() {
        return Err(());
    }
    let params_str = match params {
        Some(p) if !p.is_empty() => p,
        _ => "{}",
    };
    let req = format!(
        "{{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"{}\",\"params\":{}}}\n",
        method, params_str
    );
    let bytes = req.as_bytes();
    if bytes.len() >= out.len() {
        return Err(());
    }
    out[..bytes.len()].copy_from_slice(bytes);
    out[bytes.len()] = 0;
    Ok(bytes.len())
}

/// Escape `input` for embedding inside a JSON string literal.
pub fn ctl_json_escape(input: &str, out: &mut [u8]) {
    json::json_escape_into(out, input);
}

/// True when the response has a top-level "error" key.
pub fn ctl_response_has_error(json_str: &str) -> bool {
    json::json_has_top_level_key(json_str, "error")
}

/// Parse a finite base-10 double, rejecting trailing garbage and NaN/Inf.
pub fn ctl_parse_double(value: &str) -> Option<f64> {
    if value.is_empty() {
        return None;
    }
    let v: f64 = value.parse().ok()?;
    if !v.is_finite() {
        return None;
    }
    // Reject values that Rust's parser accepts but strtod would not
    // (e.g. "inf", "nan" are already rejected by is_finite above;
    // Rust also accepts "1e999" as inf which is_finite catches).
    // Additionally reject leading/trailing whitespace that strtod skips
    // but the C code rejects via *end != '\0'.
    if value.trim() != value {
        return None;
    }
    Some(v)
}

/// Parse a 24-bit RRGGBB colour given in hex.
pub fn ctl_parse_hex_rgb(value: &str) -> Option<u32> {
    if value.is_empty() {
        return None;
    }
    // strtoul with base 16: allows optional leading whitespace and "0x" prefix,
    // but the C code rejects trailing garbage via *end != '\0'.
    let trimmed = value.trim_start();
    let hex_part = trimmed
        .strip_prefix("0x")
        .or_else(|| trimmed.strip_prefix("0X"))
        .unwrap_or(trimmed);
    if hex_part.is_empty() {
        return None;
    }
    // Reject negative values (strtoul would wrap, but the C code checks v > 0xffffff).
    if hex_part.starts_with('-') {
        return None;
    }
    let v = u32::from_str_radix(hex_part, 16).ok()?;
    if v > 0x00ff_ffff {
        return None;
    }
    Some(v)
}

/// Build the params object for the hdr-ev command: {"exposure":%g}
pub fn ctl_format_exposure(ev: f64, out: &mut [u8]) -> Result<usize, ()> {
    format_g_json("exposure", ev, out)
}

/// Build the params object for the volume command: {"gain":%g} where
/// gain = percent / 100.0, percent must be in [0.0, 150.0].
pub fn ctl_format_volume(percent: f64, out: &mut [u8]) -> Result<usize, ()> {
    if !(0.0..=150.0).contains(&percent) {
        return Err(());
    }
    format_g_json("gain", percent / 100.0, out)
}

/// Build the params object for the led command: {"r":N,"g":N,"b":N}
pub fn ctl_format_led(rgb: u32, out: &mut [u8]) -> Result<usize, ()> {
    if rgb > 0x00ff_ffff {
        return Err(());
    }
    if out.is_empty() {
        return Err(());
    }
    let r = (rgb >> 16) & 0xff;
    let g = (rgb >> 8) & 0xff;
    let b = rgb & 0xff;
    let s = format!("{{\"r\":{r},\"g\":{g},\"b\":{b}}}");
    let bytes = s.as_bytes();
    if bytes.len() >= out.len() {
        return Err(());
    }
    out[..bytes.len()].copy_from_slice(bytes);
    out[bytes.len()] = 0;
    Ok(bytes.len())
}

/// Format a double the way C's `%g` printf specifier does (shortest
/// representation that round-trips, switching to exponential for very
/// large/small magnitudes).
fn format_g(value: f64) -> String {
    if value == 0.0 {
        return "0".to_string();
    }
    // Rust's {} for f64 produces the shortest round-trip representation,
    // which matches %g for the value ranges used here (exposure, gain).
    // %g uses exponential when exp < -4 or exp >= precision (default 6).
    let abs = value.abs();
    if abs >= 1e6 || abs < 1e-4 {
        // Exponential format like %g: e.g. 1e+06, 1.5e-05
        let s = format!("{:e}", value);
        // Rust gives "1e6" / "1.5e-5"; C %g gives "1e+06" / "1.5e-05".
        // Convert to C style.
        if let Some(epos) = s.find('e') {
            let (mantissa, exp) = s.split_at(epos);
            let exp_val: i32 = exp[1..].parse().unwrap_or(0);
            let sign = if exp_val < 0 { '-' } else { '+' };
            format!("{}e{}{:02}", mantissa, sign, exp_val.abs())
        } else {
            s
        }
    } else {
        // Fixed notation. Rust's {} may produce "0.85" which matches %g.
        // But Rust may produce "85" for 85.0 where %g gives "85" — same.
        // Rust may produce "-0.5" where %g gives "-0.5" — same.
        let s = format!("{}", value);
        s
    }
}

fn format_g_json(key: &str, value: f64, out: &mut [u8]) -> Result<usize, ()> {
    if out.is_empty() {
        return Err(());
    }
    let s = format!("{{\"{}\":{}}}", key, format_g(value));
    let bytes = s.as_bytes();
    if bytes.len() >= out.len() {
        return Err(());
    }
    out[..bytes.len()].copy_from_slice(bytes);
    out[bytes.len()] = 0;
    Ok(bytes.len())
}
