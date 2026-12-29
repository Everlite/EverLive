// SPDX-License-Identifier: GPL-2.0-only
//! Port of tests/test_json_rpc.c — unit tests for the JSON scanners.

use everlive_core::json::*;

fn buf_to_str(buf: &[u8]) -> &str {
    let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
    std::str::from_utf8(&buf[..end]).unwrap()
}

#[test]
fn test_json_get_string() {
    let mut out = [0u8; 64];
    let json = "{\"jsonrpc\":\"2.0\",\"method\":\"led.set\",\"params\":{\"mode\":\"wave\"}}";
    let json_dup_val = "{\"title\":\"mode\",\"mode\":\"wave\"}";
    let json_param_method =
        "{\"jsonrpc\":\"2.0\",\"params\":{\"text\":\"method\"},\"method\":\"led.set\"}";

    assert!(json_get_string(json, "method", &mut out).is_some());
    assert_eq!(buf_to_str(&out), "led.set");

    assert!(json_get_string(json, "mode", &mut out).is_some());
    assert_eq!(buf_to_str(&out), "wave");

    // Distinguishes object key from prior string value matching key name.
    assert!(json_get_string(json_dup_val, "mode", &mut out).is_some());
    assert_eq!(buf_to_str(&out), "wave");

    // Extracts top-level method even if params contains identical string value.
    assert!(json_get_string(json_param_method, "method", &mut out).is_some());
    assert_eq!(buf_to_str(&out), "led.set");

    // Fails cleanly on missing key.
    assert!(json_get_string(json, "missing", &mut out).is_none());
}

#[test]
fn test_json_get_long() {
    let json = "{\"id\":42,\"code\":-32700,\"zero\":0}";

    assert_eq!(json_get_long(json, "id"), Some(42));
    assert_eq!(json_get_long(json, "code"), Some(-32700));
    assert_eq!(json_get_long(json, "zero"), Some(0));
    assert_eq!(json_get_long(json, "nonexistent"), None);
}

#[test]
fn test_json_get_bool() {
    let json = "{\"active\":true,\"disabled\":false,\"num\":1}";

    assert_eq!(json_get_bool(json, "active"), Some(true));
    assert_eq!(json_get_bool(json, "disabled"), Some(false));
    assert_eq!(json_get_bool(json, "num"), None);
}

#[test]
fn test_json_get_double() {
    let json = "{\"exposure\":-1.5,\"gain\":0.85}";

    assert_eq!(json_get_double(json, "exposure"), Some(-1.5));
    let gain = json_get_double(json, "gain").unwrap();
    assert!(gain > 0.84 && gain < 0.86);
    assert_eq!(json_get_double(json, "nonexistent"), None);
    assert_eq!(json_get_double("{\"val\":NaN}", "val"), None);
    assert_eq!(json_get_double("{\"val\":Infinity}", "val"), None);
}

#[test]
fn test_json_escape_into() {
    let mut dst = [0u8; 128];

    json_escape_into(&mut dst, "Simple string");
    assert_eq!(buf_to_str(&dst), "Simple string");

    json_escape_into(&mut dst, "Hello \"World\"\\Test\nNew\tTab");
    assert_eq!(buf_to_str(&dst), "Hello \\\"World\\\"\\\\Test\\nNew\\tTab");
}

#[test]
fn test_json_format_id() {
    let mut dst = [0u8; 64];

    json_format_id(&mut dst, None);
    assert_eq!(buf_to_str(&dst), "null");

    json_format_id(&mut dst, Some("null"));
    assert_eq!(buf_to_str(&dst), "null");

    json_format_id(&mut dst, Some("1234"));
    assert_eq!(buf_to_str(&dst), "1234");

    json_format_id(&mut dst, Some("-1"));
    assert_eq!(buf_to_str(&dst), "-1");

    json_format_id(&mut dst, Some("\"client-req-99\""));
    assert_eq!(buf_to_str(&dst), "\"client-req-99\"");

    json_format_id(&mut dst, Some("raw-id"));
    assert_eq!(buf_to_str(&dst), "\"raw-id\"");

    json_format_id(&mut dst, Some("\"injection\n\""));
    assert!(buf_to_str(&dst).contains("\\n"));
}

#[test]
fn test_json_find_value() {
    let mut out = [0u8; 64];
    let json_num = "{\"jsonrpc\":\"2.0\",\"id\":42,\"method\":\"ping\"}";
    let json_str = "{\"jsonrpc\":\"2.0\",\"id\":\"req-abc\",\"method\":\"status.get\"}";
    let json_null = "{\"jsonrpc\":\"2.0\",\"id\":null,\"method\":\"led.set\"}";

    assert!(json_find_value(json_num, "method", &mut out).is_some());
    assert_eq!(buf_to_str(&out), "ping");
    assert!(json_find_value(json_num, "id", &mut out).is_some());
    assert_eq!(buf_to_str(&out), "42");

    assert!(json_find_value(json_str, "method", &mut out).is_some());
    assert_eq!(buf_to_str(&out), "status.get");
    assert!(json_find_value(json_str, "id", &mut out).is_some());
    assert_eq!(buf_to_str(&out), "req-abc");

    assert!(json_find_value(json_null, "id", &mut out).is_some());
    assert_eq!(buf_to_str(&out), "null");

    assert!(json_find_value(json_num, "missing", &mut out).is_none());
}

#[test]
fn test_json_negative_edge_cases() {
    let mut out = [0u8; 64];
    let valid_json = "{\"str\":\"hello\",\"num\":123,\"flag\":true,\"flt\":3.14}";

    // Malformed JSON input.
    assert!(json_get_string("", "str", &mut out).is_none());
    assert!(json_get_string("not json at all", "str", &mut out).is_none());
    assert!(json_get_string("{\"unclosed\":", "unclosed", &mut out).is_none());
    assert!(json_get_string("[1, 2, 3]", "str", &mut out).is_none());
    assert!(json_get_string("{unquoted_key: 1}", "unquoted_key", &mut out).is_none());

    // Type mismatches.
    assert!(json_get_string(valid_json, "num", &mut out).is_none());
    assert_eq!(json_get_long(valid_json, "str"), None);
    assert_eq!(json_get_double(valid_json, "str"), None);
    assert_eq!(json_get_bool(valid_json, "str"), None);
    assert_eq!(json_get_bool(valid_json, "num"), None);

    // Destination buffer too small for string.
    let mut small_buf = [0u8; 4];
    assert!(json_get_string(valid_json, "str", &mut small_buf).is_none());

    // Empty output buffer.
    let mut empty: [u8; 0] = [];
    assert!(json_get_string(valid_json, "str", &mut empty).is_none());
}

#[test]
fn test_json_has_top_level_key() {
    assert!(json_has_top_level_key("{\"error\":{\"code\":-1}}", "error"));
    assert!(json_has_top_level_key("{ \"error\" : {} }", "error"));
    assert!(!json_has_top_level_key(
        "{\"result\":{\"error\":1}}",
        "error"
    ));
    assert!(!json_has_top_level_key("{\"result\":{}}", "error"));
    // Fallback scan for malformed JSON.
    assert!(json_has_top_level_key("{\"error\":", "error"));
}
