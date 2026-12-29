// SPDX-License-Identifier: GPL-2.0-only
//! Native PipeWire graph probing — Rust port of
//! `tools/everlive/everlive_audio_probe.c`.
//!
//! Parses `pw-dump Node` with the vendored jsmn scanner (ported in
//! [`crate::jsmn`]). No shell, no Python, no locale-dependent text formats.
//! The parsing rules mirror the C original byte for byte so that audio
//! routing behaves identically.
//!
//! The C original works on fixed-size char buffers; the Rust port keeps the
//! same capacity limits (a decoded value is truncated at `capacity - 1`
//! bytes, which is the effective C behaviour because the destination
//! buffers are zero-prefilled).

use crate::jsmn::{self, JsmnType, Token};

/// Longest node.name we accept. PipeWire names are DNS-like and far shorter.
pub const AUDIO_NODE_NAME_MAX: usize = 256;
/// Hard cap for a `pw-dump Node` document.
pub const AUDIO_PROBE_MAX_JSON: usize = 4 * 1024 * 1024;
/// Token cap: a 4 MiB document cannot realistically exceed this.
const AUDIO_PROBE_MAX_TOKENS: usize = 1 << 20;

const AUDIO_PROP_SHORT: usize = 64;
const AUDIO_PROP_LONG: usize = 256;

/// A resolved PipeWire node (id + name).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AudioNode {
    pub id: u32,
    pub name: String,
}

/// Result of probing a `pw-dump Node` document.
#[derive(Clone, Debug, Default)]
pub struct AudioGraph {
    pub have_source: bool,
    pub source: AudioNode,
    pub have_stream: bool,
    pub stream: AudioNode,
}

/// Parses a decimal object id strictly: digits only, in (0, UINT32_MAX].
pub fn audio_parse_node_id(text: &str) -> Option<u32> {
    // Id 0 is the PipeWire core object, never a node.
    parse_decimal(text, false)
}

fn parse_decimal(text: &str, allow_zero: bool) -> Option<u32> {
    if text.is_empty() {
        return None;
    }
    let mut value: u64 = 0;
    for &b in text.as_bytes() {
        if !b.is_ascii_digit() {
            return None;
        }
        // Wrapping mirrors the C uint64_t arithmetic exactly.
        value = value.wrapping_mul(10).wrapping_add((b - b'0') as u64);
        if value > u32::MAX as u64 {
            return None;
        }
    }
    if value == 0 && !allow_zero {
        return None;
    }
    Some(value as u32)
}

/// Conservative allowlist for PipeWire node names that may be passed to an
/// external tool: [A-Za-z0-9._:+-], 1..AUDIO_NODE_NAME_MAX-1 bytes.
pub fn audio_validate_node_name(name: &str) -> bool {
    let bytes = name.as_bytes();
    if bytes.is_empty() || bytes.len() >= AUDIO_NODE_NAME_MAX {
        return false;
    }
    bytes.iter().all(|&c| {
        c.is_ascii_uppercase()
            || c.is_ascii_lowercase()
            || c.is_ascii_digit()
            || c == b'.'
            || c == b'_'
            || c == b':'
            || c == b'+'
            || c == b'-'
    })
}

/// Formats a volume for `wpctl set-volume` ("%.2f").
///
/// Returns the formatted string, or None when it would not fit in `bufsz`
/// bytes (including the NUL), mirroring the C buffer-size check.
pub fn audio_format_volume(volume: f32, bufsz: usize) -> Option<String> {
    if bufsz == 0 {
        return None;
    }
    let s = format!("{:.2}", volume as f64);
    if s.len() >= bufsz {
        return None;
    }
    Some(s)
}

// ---------------------------------------------------------------------------
// JSON helpers
// ---------------------------------------------------------------------------

/// Two-pass tokenization with the C caps. Returns the token vector and the
/// parsed count.
fn audio_json_tokens(json: &[u8]) -> Option<(Vec<Token>, usize)> {
    if json.is_empty() || json.len() > AUDIO_PROBE_MAX_JSON {
        return None;
    }

    let mut parser = jsmn::Parser::new();
    let count = match jsmn::parse(&mut parser, json, None) {
        Ok(c) => c,
        Err(_) => return None,
    };
    if count == 0 || count > AUDIO_PROBE_MAX_TOKENS {
        return None;
    }

    // A little headroom so the second pass can never hit NOMEM.
    let mut tokens = vec![Token::UNINITIALIZED; count + 8];
    let mut parser = jsmn::Parser::new();
    let parsed = match jsmn::parse(&mut parser, json, Some(&mut tokens)) {
        Ok(p) => p,
        Err(_) => return None,
    };
    if parsed == 0 {
        return None;
    }
    Some((tokens, parsed))
}

/// Returns the index of the value token for `key` inside `obj`, or None.
fn token_key(json: &[u8], tokens: &[Token], count: usize, obj: usize, key: &str) -> Option<usize> {
    if obj >= count || tokens[obj].typ != JsmnType::Object {
        return None;
    }
    let kb = key.as_bytes();
    for i in (obj + 1)..count {
        let tok = &tokens[i];
        if tok.typ != JsmnType::String || tok.parent != obj as i32 {
            continue;
        }
        if (tok.end - tok.start) as usize != kb.len() {
            continue;
        }
        let start = tok.start as usize;
        if start + kb.len() > json.len() || &json[start..start + kb.len()] != kb {
            continue;
        }
        if i + 1 < count && tokens[i + 1].parent == i as i32 {
            return Some(i + 1);
        }
        return None;
    }
    None
}

/// Decodes a JSON string token. Mirrors the C `audio_token_string`:
/// stops at the first unknown escape, non-ASCII `\u` escape, or output
/// overflow (max `outsz - 1` bytes), keeping what was decoded so far.
fn token_string_partial(json: &[u8], tok: &Token, outsz: usize) -> Vec<u8> {
    let mut out = Vec::new();
    if tok.typ != JsmnType::String || outsz == 0 {
        return out;
    }
    let mut i: i32 = tok.start;
    while i < tok.end {
        let mut c = byte_at(json, i as u32);
        i += 1;
        if c == b'\\' {
            if i >= tok.end {
                break;
            }
            c = byte_at(json, i as u32);
            i += 1;
            match c {
                b'"' => c = b'"',
                b'\\' => c = b'\\',
                b'/' => c = b'/',
                b'b' => c = 0x08,
                b'f' => c = 0x0c,
                b'n' => c = b'\n',
                b'r' => c = b'\r',
                b't' => c = b'\t',
                b'u' => {
                    let mut value: u32 = 0;
                    if i + 4 > tok.end {
                        break;
                    }
                    let mut ok = true;
                    for _ in 0..4 {
                        let h = byte_at(json, i as u32);
                        i += 1;
                        value <<= 4;
                        match h {
                            b'0'..=b'9' => value |= (h - b'0') as u32,
                            b'a'..=b'f' => value |= (h - b'a' + 10) as u32,
                            b'A'..=b'F' => value |= (h - b'A' + 10) as u32,
                            _ => {
                                ok = false;
                                break;
                            }
                        }
                    }
                    if !ok {
                        break;
                    }
                    // Keep names/properties ASCII; anything else is rejected.
                    if value == 0 || value > 0x7f {
                        break;
                    }
                    c = value as u8;
                }
                _ => break,
            }
        }
        if out.len() + 1 >= outsz {
            break;
        }
        out.push(c);
    }
    out
}

#[inline]
fn byte_at(json: &[u8], pos: u32) -> u8 {
    if (pos as usize) < json.len() {
        json[pos as usize]
    } else {
        0
    }
}

/// Decodes a string token into a String truncated at `cap` bytes (the
/// effective C fixed-buffer behaviour).
fn token_string(json: &[u8], tok: &Token, cap: usize) -> String {
    let bytes = token_string_partial(json, tok, cap + 1);
    String::from_utf8_lossy(&bytes).into_owned()
}

fn token_uint(json: &[u8], tok: &Token, allow_zero: bool) -> Option<u32> {
    if tok.typ != JsmnType::Primitive && tok.typ != JsmnType::String {
        return None;
    }
    let len = (tok.end - tok.start) as usize;
    if len == 0 || len >= 16 {
        return None;
    }
    let start = tok.start as usize;
    if start + len > json.len() {
        return None;
    }
    let text = std::str::from_utf8(&json[start..start + len]).ok()?;
    parse_decimal(text, allow_zero)
}

/// Node properties extracted from a graph object.
#[derive(Default)]
struct NodeProps {
    media_class: String,
    node_name: String,
    node_desc: String,
    driver: String,
    alsa_id: String,
    card_name: String,
    alsa_name: String,
    app_name: String,
    app_id: String,
    dev_present: bool,
    dev_ok: bool,
    dev: u32,
}

fn prop_string(
    json: &[u8],
    tokens: &[Token],
    count: usize,
    props: usize,
    key: &str,
    cap: usize,
) -> String {
    match token_key(json, tokens, count, props, key) {
        Some(tok) => token_string(json, &tokens[tok], cap),
        None => String::new(),
    }
}

fn prop_device(json: &[u8], tokens: &[Token], count: usize, props: usize, np: &mut NodeProps) {
    let mut tok = token_key(json, tokens, count, props, "card.profile.device");
    if tok.is_none() {
        tok = token_key(json, tokens, count, props, "alsa.device");
    }
    let tok = match tok {
        Some(t) => t,
        None => return,
    };
    np.dev_present = true;

    // PipeWire may emit null for an unset device; the old probe treated that
    // the same as device 0 (HDMI).
    let t = &tokens[tok];
    if t.typ == JsmnType::Primitive && t.end - t.start == 4 {
        let start = t.start as usize;
        if start + 4 <= json.len() && &json[start..start + 4] == b"null" {
            np.dev_ok = true;
            np.dev = 0;
            return;
        }
    }
    match token_uint(json, t, true) {
        Some(v) => {
            np.dev_ok = true;
            np.dev = v;
        }
        None => np.dev_ok = false,
    }
}

fn ci_contains(haystack: &str, needle: &str) -> bool {
    if needle.is_empty() {
        return true;
    }
    let h = haystack.as_bytes();
    let n = needle.as_bytes();
    if h.len() < n.len() {
        return false;
    }
    for i in 0..=(h.len() - n.len()) {
        let mut j = 0;
        while j < n.len() {
            let mut a = h[i + j];
            let mut b = n[j];
            if a.is_ascii_uppercase() {
                a += 32;
            }
            if b.is_ascii_uppercase() {
                b += 32;
            }
            if a != b {
                break;
            }
            j += 1;
        }
        if j == n.len() {
            return true;
        }
    }
    false
}

fn node_props(json: &[u8], tokens: &[Token], count: usize, obj: usize) -> NodeProps {
    let mut np = NodeProps::default();

    let info = match token_key(json, tokens, count, obj, "info") {
        Some(t) if tokens[t].typ == JsmnType::Object => t,
        _ => return np,
    };
    let props = match token_key(json, tokens, count, info, "props") {
        Some(t) if tokens[t].typ == JsmnType::Object => t,
        _ => return np,
    };

    np.media_class = prop_string(
        json,
        tokens,
        count,
        props,
        "media.class",
        AUDIO_PROP_SHORT - 1,
    );
    np.node_name = prop_string(
        json,
        tokens,
        count,
        props,
        "node.name",
        AUDIO_NODE_NAME_MAX - 1,
    );
    np.node_desc = prop_string(
        json,
        tokens,
        count,
        props,
        "node.description",
        AUDIO_PROP_LONG - 1,
    );
    np.driver = prop_string(
        json,
        tokens,
        count,
        props,
        "alsa.driver_name",
        AUDIO_PROP_SHORT - 1,
    );
    np.alsa_id = prop_string(json, tokens, count, props, "alsa.id", AUDIO_PROP_SHORT - 1);
    np.card_name = prop_string(
        json,
        tokens,
        count,
        props,
        "alsa.card_name",
        AUDIO_PROP_LONG - 1,
    );
    np.alsa_name = prop_string(json, tokens, count, props, "alsa.name", AUDIO_PROP_LONG - 1);
    np.app_name = prop_string(
        json,
        tokens,
        count,
        props,
        "application.name",
        AUDIO_PROP_SHORT - 1,
    );
    np.app_id = prop_string(
        json,
        tokens,
        count,
        props,
        "application.id",
        AUDIO_PROP_SHORT - 1,
    );
    prop_device(json, tokens, count, props, &mut np);
    np
}

/// Mirrors everlive_viewer.find_pipewire_source_node() / the old embedded
/// Python probe: GC573 identity and the HDMI (device 0) input, never line-in.
fn node_is_gc573_hdmi(np: &NodeProps) -> bool {
    if np.media_class != "Audio/Source" {
        return false;
    }
    let is_gc573 = np.driver == "open_gc573"
        || np.alsa_id == "A4K"
        || np.alsa_id == "GC573"
        || ci_contains(&np.card_name, "live gamer 4k")
        || ci_contains(&np.node_desc, "live gamer 4k")
        || ci_contains(&np.node_name, "gc573")
        || ci_contains(&np.node_desc, "gc573")
        || ci_contains(&np.alsa_name, "gc573");

    let is_hdmi = (!np.dev_present || (np.dev_ok && np.dev == 0))
        && !ci_contains(&np.node_desc, "line")
        && !ci_contains(&np.alsa_name, "line")
        && !np.node_name.contains("input-1");

    is_gc573 && is_hdmi
}

fn node_is_everlive_stream(np: &NodeProps) -> bool {
    if np.media_class != "Stream/Output/Audio" {
        return false;
    }
    if np.node_name.contains("input.") {
        return false;
    }
    if np.app_name == "EverLive" || np.app_id == "everlive" {
        return true;
    }
    ci_contains(&np.node_name, "everlive") || ci_contains(&np.node_name, "gc573-audio")
}

// ---------------------------------------------------------------------------
// Graph probing
// ---------------------------------------------------------------------------

/// Parses `pw-dump Node` JSON. Finds the first GC573 HDMI Audio/Source and
/// the first EverLive output stream. Returns None on malformed/oversized
/// input; inspect `have_source`/`have_stream` for the result.
pub fn audio_probe_graph(json: &[u8]) -> Option<AudioGraph> {
    let (tokens, count) = audio_json_tokens(json)?;
    if tokens[0].typ != JsmnType::Array {
        return None;
    }

    let mut out = AudioGraph::default();
    for i in 1..count {
        let tok = &tokens[i];
        if tok.typ != JsmnType::Object || tok.parent != 0 {
            continue;
        }
        let id_tok = match token_key(json, &tokens, count, i, "id") {
            Some(t) => t,
            None => continue,
        };
        let id = match token_uint(json, &tokens[id_tok], false) {
            Some(v) => v,
            None => continue,
        };

        let np = node_props(json, &tokens, count, i);

        if !out.have_source && node_is_gc573_hdmi(&np) && audio_validate_node_name(&np.node_name) {
            out.source = AudioNode {
                id,
                name: np.node_name.clone(),
            };
            out.have_source = true;
        }
        if !out.have_stream
            && node_is_everlive_stream(&np)
            && audio_validate_node_name(&np.node_name)
        {
            out.stream = AudioNode {
                id,
                name: np.node_name.clone(),
            };
            out.have_stream = true;
        }
        if out.have_source && out.have_stream {
            break;
        }
    }
    Some(out)
}

/// Resolves a PipeWire object id to its node.name.
pub fn audio_graph_find_name_by_id(json: &[u8], id: u32) -> Option<String> {
    let (tokens, count) = audio_json_tokens(json)?;
    if tokens[0].typ != JsmnType::Array {
        return None;
    }

    for i in 1..count {
        let tok = &tokens[i];
        if tok.typ != JsmnType::Object || tok.parent != 0 {
            continue;
        }
        let id_tok = match token_key(json, &tokens, count, i, "id") {
            Some(t) => t,
            None => continue,
        };
        let current = match token_uint(json, &tokens[id_tok], false) {
            Some(v) => v,
            None => continue,
        };
        if current != id {
            continue;
        }
        let np = node_props(json, &tokens, count, i);
        if audio_validate_node_name(&np.node_name) {
            return Some(np.node_name);
        }
        return None;
    }
    None
}
