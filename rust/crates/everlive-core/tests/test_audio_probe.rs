// SPDX-License-Identifier: GPL-2.0-only
//! Port of `tests/test_audio_probe.c` — pure routing logic: node-id/name
//! validation and the native pw-dump parser. Needs no PipeWire, no SDL and
//! no privileges.

use everlive_core::audio_probe::{
    audio_format_volume, audio_graph_find_name_by_id, audio_parse_node_id, audio_probe_graph,
    audio_validate_node_name, AUDIO_NODE_NAME_MAX, AUDIO_PROBE_MAX_JSON,
};

/// Valid GC573 source (node 41), a line-in source that must be ignored (42),
/// an unrelated sink (40) and the EverLive playback stream (77).
const GRAPH_FIXTURE: &str = concat!(
    "[",
    "{\"id\":40,\"type\":\"PipeWire:Interface:Node\",\"info\":{\"props\":{",
    "\"media.class\":\"Audio/Sink\",",
    "\"node.name\":\"alsa_output.pci-0000_00_1f.3.analog-stereo\",",
    "\"alsa.id\":\"A4K\"}}},",
    "{\"id\":41,\"type\":\"PipeWire:Interface:Node\",\"info\":{\"props\":{",
    "\"media.class\":\"Audio/Source\",",
    "\"node.name\":\"alsa_input.pci-0000_85_00.0.analog-stereo\",",
    "\"node.description\":\"AVerMedia Live Gamer 4K Pro\",",
    "\"alsa.driver_name\":\"open_gc573\",",
    "\"alsa.id\":\"A4K\",",
    "\"alsa.card_name\":\"AVerMedia Live Gamer 4K\",",
    "\"alsa.name\":\"Digital\",",
    "\"card.profile.device\":0}}},",
    "{\"id\":42,\"type\":\"PipeWire:Interface:Node\",\"info\":{\"props\":{",
    "\"media.class\":\"Audio/Source\",",
    "\"node.name\":\"alsa_input.pci-0000_85_00.0.pro-input-1\",",
    "\"node.description\":\"AVerMedia Live Gamer 4K Pro Line In\",",
    "\"alsa.driver_name\":\"open_gc573\",",
    "\"alsa.id\":\"A4K\",",
    "\"alsa.name\":\"Line In\",",
    "\"alsa.device\":1}}},",
    "{\"id\":77,\"type\":\"PipeWire:Interface:Node\",\"info\":{\"props\":{",
    "\"media.class\":\"Stream/Output/Audio\",",
    "\"node.name\":\"EverLive\",",
    "\"node.description\":\"EverLive Game Audio\",",
    "\"application.name\":\"EverLive\",",
    "\"application.id\":\"everlive\"}}}",
    "]"
);

#[test]
fn node_id() {
    assert_eq!(audio_parse_node_id("1"), Some(1), "Accepts 1");
    assert_eq!(audio_parse_node_id("42"), Some(42), "Accepts 42");
    assert_eq!(
        audio_parse_node_id("4294967295"),
        Some(u32::MAX),
        "Accepts UINT32_MAX"
    );

    assert_eq!(audio_parse_node_id(""), None, "Rejects empty");
    assert_eq!(audio_parse_node_id("0"), None, "Rejects id 0");
    assert_eq!(audio_parse_node_id("-1"), None, "Rejects negative");
    assert_eq!(audio_parse_node_id("+1"), None, "Rejects plus sign");
    assert_eq!(audio_parse_node_id(" 42"), None, "Rejects leading space");
    assert_eq!(audio_parse_node_id("42 "), None, "Rejects trailing space");
    assert_eq!(audio_parse_node_id("12abc"), None, "Rejects suffix junk");
    assert_eq!(audio_parse_node_id("0x10"), None, "Rejects hex");
    assert_eq!(audio_parse_node_id("1.0"), None, "Rejects decimal point");
    assert_eq!(
        audio_parse_node_id("1; touch /tmp/pwned"),
        None,
        "Rejects shell payload"
    );
    assert_eq!(
        audio_parse_node_id("99999999999999999999"),
        None,
        "Rejects overflow"
    );
}

#[test]
fn node_name() {
    assert!(
        audio_validate_node_name("alsa_input.pci-0000_85_00.0.analog-stereo"),
        "Accepts a real ALSA node name"
    );
    assert!(audio_validate_node_name("EverLive"), "Accepts EverLive");
    assert!(
        audio_validate_node_name("everlive-audio"),
        "Accepts everlive-audio"
    );
    assert!(
        audio_validate_node_name("gc573-audio"),
        "Accepts gc573-audio"
    );
    assert!(
        audio_validate_node_name("a_b:c.d-e+f"),
        "Accepts allowlisted punctuation"
    );

    assert!(!audio_validate_node_name(""), "Rejects empty");
    assert!(
        !audio_validate_node_name("1; touch /tmp/pwned"),
        "Rejects semicolon payload"
    );
    assert!(!audio_validate_node_name("a\"b"), "Rejects double quote");
    assert!(!audio_validate_node_name("a`b"), "Rejects backtick");
    assert!(
        !audio_validate_node_name("$(id)"),
        "Rejects command substitution"
    );
    assert!(!audio_validate_node_name("a'b"), "Rejects single quote");
    assert!(!audio_validate_node_name("a\nb"), "Rejects newline");
    assert!(!audio_validate_node_name("a b"), "Rejects whitespace");
    assert!(!audio_validate_node_name("a\\b"), "Rejects backslash");
    assert!(!audio_validate_node_name("a|b"), "Rejects pipe");
    assert!(!audio_validate_node_name("über"), "Rejects non-ASCII");

    let long_name = "a".repeat(AUDIO_NODE_NAME_MAX + 7);
    assert!(
        !audio_validate_node_name(&long_name),
        "Rejects overlong name"
    );
}

#[test]
fn volume_format() {
    assert_eq!(
        audio_format_volume(1.0, 16).as_deref(),
        Some("1.00"),
        "Formats 1.0 as 1.00"
    );
    assert_eq!(
        audio_format_volume(0.0, 16).as_deref(),
        Some("0.00"),
        "Formats 0.0 as 0.00"
    );
    assert_eq!(
        audio_format_volume(0.375, 16).as_deref(),
        Some("0.38"),
        "Rounds 0.375 to 0.38"
    );
    assert_eq!(
        audio_format_volume(1.5, 16).as_deref(),
        Some("1.50"),
        "Formats overdrive 1.5"
    );
    assert_eq!(audio_format_volume(1.0, 3), None, "Rejects tiny buffer");
    assert_eq!(
        audio_format_volume(1.0, 0),
        None,
        "Rejects zero-size buffer"
    );
}

#[test]
fn graph_probe() {
    let graph = audio_probe_graph(GRAPH_FIXTURE.as_bytes()).expect("Parses the fixture graph");
    assert!(
        graph.have_source
            && graph.source.id == 41
            && graph.source.name == "alsa_input.pci-0000_85_00.0.analog-stereo",
        "Finds the GC573 HDMI source"
    );
    assert!(
        graph.have_stream && graph.stream.id == 77 && graph.stream.name == "EverLive",
        "Finds the EverLive stream"
    );

    assert_eq!(
        audio_graph_find_name_by_id(GRAPH_FIXTURE.as_bytes(), 41).as_deref(),
        Some("alsa_input.pci-0000_85_00.0.analog-stereo"),
        "Resolves id 41 to node.name"
    );
    assert_eq!(
        audio_graph_find_name_by_id(GRAPH_FIXTURE.as_bytes(), 999),
        None,
        "Rejects unknown id"
    );
}

#[test]
fn graph_negative() {
    let line_only = concat!(
        "[{\"id\":42,\"info\":{\"props\":{",
        "\"media.class\":\"Audio/Source\",",
        "\"node.name\":\"alsa_input.pci-0000_85_00.0.pro-input-1\",",
        "\"alsa.driver_name\":\"open_gc573\",",
        "\"alsa.name\":\"Line In\",",
        "\"card.profile.device\":1}}}]"
    );
    let hostile_name = concat!(
        "[{\"id\":43,\"info\":{\"props\":{",
        "\"media.class\":\"Audio/Source\",",
        "\"node.name\":\"1; touch /tmp/pwned\",",
        "\"alsa.driver_name\":\"open_gc573\",",
        "\"card.profile.device\":0}}}]"
    );
    let quoted_name = concat!(
        "[{\"id\":44,\"info\":{\"props\":{",
        "\"media.class\":\"Audio/Source\",",
        "\"node.name\":\"alsa_input.\\\"; touch /tmp/pwned; \\\"\",",
        "\"alsa.driver_name\":\"open_gc573\",",
        "\"card.profile.device\":0}}}]"
    );
    let device_string = concat!(
        "[{\"id\":45,\"info\":{\"props\":{",
        "\"media.class\":\"Audio/Source\",",
        "\"node.name\":\"alsa_input.pci-0000_85_00.0.analog-stereo\",",
        "\"alsa.driver_name\":\"open_gc573\",",
        "\"card.profile.device\":\"0\"}}}]"
    );
    let device_absent = concat!(
        "[{\"id\":46,\"info\":{\"props\":{",
        "\"media.class\":\"Audio/Source\",",
        "\"node.name\":\"alsa_input.pci-0000_85_00.0.analog-stereo\",",
        "\"alsa.driver_name\":\"open_gc573\"}}}]"
    );
    let device_bogus = concat!(
        "[{\"id\":47,\"info\":{\"props\":{",
        "\"media.class\":\"Audio/Source\",",
        "\"node.name\":\"alsa_input.pci-0000_85_00.0.analog-stereo\",",
        "\"alsa.driver_name\":\"open_gc573\",",
        "\"card.profile.device\":\"first\"}}}]"
    );
    let device_null = concat!(
        "[{\"id\":49,\"info\":{\"props\":{",
        "\"media.class\":\"Audio/Source\",",
        "\"node.name\":\"alsa_input.pci-0000_85_00.0.analog-stereo\",",
        "\"alsa.driver_name\":\"open_gc573\",",
        "\"card.profile.device\":null}}}]"
    );
    let stream_input = concat!(
        "[{\"id\":78,\"info\":{\"props\":{",
        "\"media.class\":\"Stream/Input/Audio\",",
        "\"node.name\":\"EverLive\",",
        "\"application.name\":\"EverLive\"}}}]"
    );
    let card_name_match = concat!(
        "[{\"id\":48,\"info\":{\"props\":{",
        "\"media.class\":\"Audio/Source\",",
        "\"node.name\":\"alsa_input.pci-0000_85_00.0.analog-stereo\",",
        "\"alsa.card_name\":\"AVerMedia LIVE GAMER 4K\"}}}]"
    );
    let truncated = "[{\"id\":41,\"info\":{\"props\":{\"media.class\":\"Audio/Sou";

    let g = audio_probe_graph(line_only.as_bytes()).expect("line_only parses");
    assert!(!g.have_source, "Ignores the GC573 line-in source");

    let g = audio_probe_graph(hostile_name.as_bytes()).expect("hostile_name parses");
    assert!(!g.have_source, "Rejects a shell-payload node name");

    let g = audio_probe_graph(quoted_name.as_bytes()).expect("quoted_name parses");
    assert!(!g.have_source, "Rejects a quote-injection node name");

    let g = audio_probe_graph(device_string.as_bytes()).expect("device_string parses");
    assert!(g.have_source, "Accepts device as string \"0\"");

    let g = audio_probe_graph(device_absent.as_bytes()).expect("device_absent parses");
    assert!(g.have_source, "Accepts absent device as 0");

    let g = audio_probe_graph(device_bogus.as_bytes()).expect("device_bogus parses");
    assert!(!g.have_source, "Rejects a non-numeric device");

    let g = audio_probe_graph(device_null.as_bytes()).expect("device_null parses");
    assert!(g.have_source, "Treats a null device as 0");

    let g = audio_probe_graph(stream_input.as_bytes()).expect("stream_input parses");
    assert!(!g.have_stream, "Ignores input-side stream nodes");

    let g = audio_probe_graph(card_name_match.as_bytes()).expect("card_name_match parses");
    assert!(g.have_source, "Matches case-insensitively on card name");

    assert!(
        audio_probe_graph(truncated.as_bytes()).is_none(),
        "Rejects truncated JSON"
    );
    assert!(audio_probe_graph(b"").is_none(), "Rejects empty input");

    // Oversized input must be rejected before reading it: pass a slice that
    // claims AUDIO_PROBE_MAX_JSON + 1 bytes via a helper on the public API.
    // The public API takes a slice, so emulate the C length check with a
    // vec of the claimed size (allocation is bounded by the test machine).
    let oversized = vec![b' '; AUDIO_PROBE_MAX_JSON + 1];
    assert!(
        audio_probe_graph(&oversized).is_none(),
        "Rejects oversized input before reading it"
    );
}
