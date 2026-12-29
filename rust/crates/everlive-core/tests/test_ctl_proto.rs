// SPDX-License-Identifier: GPL-2.0-only
//! Port of tests/test_ctl_proto.c — unit tests for everlive-ctl request helpers.

use everlive_core::ctl_proto::*;

fn buf_to_str(buf: &[u8]) -> &str {
    let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
    std::str::from_utf8(&buf[..end]).unwrap()
}

#[test]
fn test_build_request() {
    let mut req = [0u8; 512];
    let mut tiny = [0u8; 8];

    // status.get request is well formed.
    assert!(ctl_build_request("status.get", Some("{}"), &mut req).is_ok());
    assert_eq!(
        buf_to_str(&req),
        "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"status.get\",\"params\":{}}\n"
    );

    // hotplug request preserves params.
    assert!(ctl_build_request("hotplug", Some("{\"pulse\":true}"), &mut req).is_ok());
    let s = buf_to_str(&req);
    assert!(s.contains("\"method\":\"hotplug\""));
    assert!(s.contains("\"params\":{\"pulse\":true}"));

    // NULL / empty params become an empty JSON object.
    assert!(ctl_build_request("status.get", None, &mut req).is_ok());
    assert!(buf_to_str(&req).contains("\"params\":{}"));

    // Truncation must be reported, not silently accepted.
    assert!(ctl_build_request("status.get", Some("{}"), &mut tiny).is_err());
}

#[test]
fn test_parse_double() {
    assert_eq!(ctl_parse_double("85"), Some(85.0));
    assert_eq!(ctl_parse_double("-0.5"), Some(-0.5));
    assert_eq!(ctl_parse_double("1e3"), Some(1000.0));

    // NaN, infinity and overflow rejected.
    assert_eq!(ctl_parse_double("nan"), None);
    assert_eq!(ctl_parse_double("inf"), None);
    assert_eq!(ctl_parse_double("-inf"), None);
    assert_eq!(ctl_parse_double("1e999"), None);

    // Garbage and embedded JSON rejected.
    assert_eq!(ctl_parse_double("abc"), None);
    assert_eq!(ctl_parse_double("12abc"), None);
    assert_eq!(ctl_parse_double("\"; rm -rf /"), None);
    assert_eq!(ctl_parse_double(""), None);
}

#[test]
fn test_parse_hex_rgb() {
    assert_eq!(ctl_parse_hex_rgb("FF8020"), Some(0xff8020));
    assert_eq!(ctl_parse_hex_rgb("ff8020"), Some(0xff8020));
    assert_eq!(ctl_parse_hex_rgb("0"), Some(0));

    // Garbage, overflow and negative values rejected.
    assert_eq!(ctl_parse_hex_rgb("GGGGGG"), None);
    assert_eq!(ctl_parse_hex_rgb("1000000"), None);
    assert_eq!(ctl_parse_hex_rgb("-1"), None);
    assert_eq!(ctl_parse_hex_rgb(""), None);
}

#[test]
fn test_json_escape() {
    let mut out = [0u8; 128];
    let mut tiny = [0u8; 8];

    ctl_json_escape("plain", &mut out);
    assert_eq!(buf_to_str(&out), "plain");

    ctl_json_escape("a\"b\\c\nd\te", &mut out);
    assert_eq!(buf_to_str(&out), "a\\\"b\\\\c\\nd\\te");

    ctl_json_escape("\x01", &mut out);
    assert_eq!(buf_to_str(&out), "\\u0001");

    // Truncated output stays NUL-terminated.
    ctl_json_escape("abcdefghijklmnop", &mut tiny);
    assert!(tiny.contains(&0));
}

#[test]
fn test_response_has_error() {
    assert!(ctl_response_has_error(
        "{\"jsonrpc\":\"2.0\",\"error\":{\"code\":-1}}"
    ));
    assert!(ctl_response_has_error("{ \"error\" : {} }"));
    assert!(ctl_response_has_error("{\"error\":null}"));

    // The word "error" inside a value must not count as a failure.
    assert!(!ctl_response_has_error(
        "{\"result\":{\"message\":\"No error detected\"}}"
    ));
    assert!(!ctl_response_has_error(
        "{\"result\":{\"status\":\"error\"}}"
    ));
    assert!(!ctl_response_has_error("{\"result\":{}}"));
}

#[test]
fn test_command_payloads() {
    let mut params = [0u8; 256];
    let mut req = [0u8; 512];

    // hdr-ev: parse then format.
    let ev = ctl_parse_double("-0.5").unwrap();
    assert!(ctl_format_exposure(ev, &mut params).is_ok());
    assert_eq!(buf_to_str(&params), "{\"exposure\":-0.5}");
    assert!(ctl_build_request("hdr.exposure", Some(buf_to_str(&params)), &mut req).is_ok());
    assert!(buf_to_str(&req).contains("\"exposure\":-0.5"));

    // volume: 85% -> 0.85 gain.
    let percent = ctl_parse_double("85").unwrap();
    assert!(ctl_format_volume(percent, &mut params).is_ok());
    assert_eq!(buf_to_str(&params), "{\"gain\":0.85}");
    assert!(ctl_format_volume(150.0, &mut params).is_ok());
    assert!(ctl_format_volume(-1.0, &mut params).is_err());
    assert!(ctl_format_volume(151.0, &mut params).is_err());

    // led: FF8020 -> 255,128,32.
    let rgb = ctl_parse_hex_rgb("FF8020").unwrap();
    assert!(ctl_format_led(rgb, &mut params).is_ok());
    assert_eq!(buf_to_str(&params), "{\"r\":255,\"g\":128,\"b\":32}");
}
