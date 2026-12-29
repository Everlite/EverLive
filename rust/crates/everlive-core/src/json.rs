// SPDX-License-Identifier: GPL-2.0-only
//! Flat-object JSON-RPC 2.0 scanners — pure-Rust port of `everlive_json.c`.
//!
//! The C implementation uses the vendored jsmn tokenizer with
//! `JSMN_PARENT_LINKS` (and without `JSMN_STRICT`). This module reimplements
//! the same token model and scanning semantics in safe Rust so wire behavior
//! (including edge cases like duplicate keys, nested key shadowing, and
//! malformed-JSON fallback) is bit-for-bit identical.
//!
//! Wire protocol: newline-delimited JSON-RPC 2.0 over AF_UNIX. Requests are
//! flat objects; unknown fields are ignored and the raw "id" token is echoed
//! back verbatim.

pub const JSON_MAX_TOKENS: usize = 256;
pub const JSON_RESPONSE_TOKENS: usize = 512;
pub const JSON_MAX_INPUT: usize = 64 * 1024;
pub const JSON_ID_MAX: usize = 48;

// ---------------------------------------------------------------------------
// jsmn-equivalent tokenizer (JSMN_PARENT_LINKS, non-strict mode)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JsonType {
    Undefined,
    Object,
    Array,
    String,
    Primitive,
}

#[derive(Debug, Clone, Copy)]
pub struct JsonToken {
    pub kind: JsonType,
    pub start: i32,
    pub end: i32,
    pub size: i32,
    pub parent: i32,
}

impl JsonToken {
    const fn new() -> Self {
        JsonToken {
            kind: JsonType::Undefined,
            start: -1,
            end: -1,
            size: 0,
            parent: -1,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JsonError {
    NoMem,
    Invalid,
    Part,
}

pub struct JsonParser {
    pos: usize,
    tok_next: usize,
    toksuper: i32,
}

impl Default for JsonParser {
    fn default() -> Self {
        Self::new()
    }
}

impl JsonParser {
    pub fn new() -> Self {
        JsonParser {
            pos: 0,
            tok_next: 0,
            toksuper: -1,
        }
    }

    fn alloc_token(&mut self, tokens: &mut [JsonToken]) -> Result<usize, JsonError> {
        if self.tok_next >= tokens.len() {
            return Err(JsonError::NoMem);
        }
        let idx = self.tok_next;
        tokens[idx] = JsonToken::new();
        self.tok_next += 1;
        Ok(idx)
    }

    /// Parse a primitive (number, true, false, null, or any unquoted value in
    /// non-strict mode). Mirrors jsmn_parse_primitive exactly.
    fn parse_primitive(&mut self, json: &[u8], tokens: &mut [JsonToken]) -> Result<(), JsonError> {
        let start = self.pos;

        while self.pos < json.len() && json[self.pos] != 0 {
            match json[self.pos] {
                // Non-strict mode: ':' is also a delimiter.
                b':' | b'\t' | b'\r' | b'\n' | b' ' | b',' | b']' | b'}' => {
                    self.fill_primitive_token(tokens, start)?;
                    return Ok(());
                }
                c if !(32..127).contains(&c) => {
                    self.pos = start;
                    return Err(JsonError::Invalid);
                }
                _ => {}
            }
            self.pos += 1;
        }

        // Reached end of input (non-strict mode accepts this).
        self.fill_primitive_token(tokens, start)?;
        Ok(())
    }

    /// Allocate and fill a primitive token from `start` to `self.pos`.
    /// Mirrors the `found:` label in jsmn_parse_primitive.
    fn fill_primitive_token(
        &mut self,
        tokens: &mut [JsonToken],
        start: usize,
    ) -> Result<(), JsonError> {
        let idx = self.alloc_token(tokens)?;
        tokens[idx].kind = JsonType::Primitive;
        tokens[idx].start = start as i32;
        tokens[idx].end = self.pos as i32;
        tokens[idx].size = 0;
        tokens[idx].parent = self.toksuper;
        Ok(())
    }

    /// Parse a JSON string. Mirrors jsmn_parse_string exactly.
    fn parse_string(&mut self, json: &[u8], tokens: &mut [JsonToken]) -> Result<(), JsonError> {
        let start = self.pos;
        self.pos += 1; // skip opening quote

        while self.pos < json.len() && json[self.pos] != 0 {
            let c = json[self.pos];

            if c == b'"' {
                // End of string.
                let idx = self.alloc_token(tokens)?;
                tokens[idx].kind = JsonType::String;
                tokens[idx].start = (start + 1) as i32;
                tokens[idx].end = self.pos as i32;
                tokens[idx].size = 0;
                tokens[idx].parent = self.toksuper;
                return Ok(());
            }

            if c == b'\\' && self.pos + 1 < json.len() {
                self.pos += 1;
                match json[self.pos] {
                    b'"' | b'/' | b'\\' | b'b' | b'f' | b'r' | b'n' | b't' => {}
                    b'u' => {
                        self.pos += 1;
                        for _ in 0..4 {
                            if self.pos >= json.len() || json[self.pos] == 0 {
                                break;
                            }
                            let h = json[self.pos];
                            if !h.is_ascii_hexdigit() {
                                self.pos = start;
                                return Err(JsonError::Invalid);
                            }
                            self.pos += 1;
                        }
                        self.pos = self.pos.saturating_sub(1);
                    }
                    _ => {
                        self.pos = start;
                        return Err(JsonError::Invalid);
                    }
                }
            }
            self.pos += 1;
        }

        self.pos = start;
        Err(JsonError::Part)
    }

    /// Main parse loop. Mirrors jsmn_parse exactly (non-strict, parent links).
    pub fn parse(&mut self, json: &[u8], tokens: &mut [JsonToken]) -> Result<usize, JsonError> {
        let mut count = self.tok_next;

        while self.pos < json.len() && json[self.pos] != 0 {
            let c = json[self.pos];
            match c {
                b'{' | b'[' => {
                    count += 1;
                    let idx = self.alloc_token(tokens)?;
                    if self.toksuper != -1 {
                        let super_idx = self.toksuper as usize;
                        tokens[super_idx].size += 1;
                        tokens[idx].parent = self.toksuper;
                    }
                    tokens[idx].kind = if c == b'{' {
                        JsonType::Object
                    } else {
                        JsonType::Array
                    };
                    tokens[idx].start = self.pos as i32;
                    // end remains -1 (open).
                    self.toksuper = (self.tok_next - 1) as i32;
                    self.pos += 1;
                }
                b'}' | b']' => {
                    let kind = if c == b'}' {
                        JsonType::Object
                    } else {
                        JsonType::Array
                    };
                    if self.tok_next < 1 {
                        return Err(JsonError::Invalid);
                    }
                    let mut idx = self.tok_next - 1;
                    loop {
                        if tokens[idx].start != -1 && tokens[idx].end == -1 {
                            if tokens[idx].kind != kind {
                                return Err(JsonError::Invalid);
                            }
                            tokens[idx].end = self.pos as i32 + 1;
                            self.toksuper = tokens[idx].parent;
                            break;
                        }
                        if tokens[idx].parent == -1 {
                            if tokens[idx].kind != kind || self.toksuper == -1 {
                                return Err(JsonError::Invalid);
                            }
                            break;
                        }
                        idx = tokens[idx].parent as usize;
                    }
                    self.pos += 1;
                }
                b'"' => {
                    self.parse_string(json, tokens)?;
                    count += 1;
                    if self.toksuper != -1 {
                        tokens[self.toksuper as usize].size += 1;
                    }
                    self.pos += 1;
                }
                b'\t' | b'\r' | b'\n' | b' ' => {
                    self.pos += 1;
                }
                b':' => {
                    self.toksuper = (self.tok_next - 1) as i32;
                    self.pos += 1;
                }
                b',' => {
                    if self.toksuper != -1 {
                        let super_idx = self.toksuper as usize;
                        if tokens[super_idx].kind != JsonType::Array
                            && tokens[super_idx].kind != JsonType::Object
                        {
                            self.toksuper = tokens[super_idx].parent;
                        }
                    }
                    self.pos += 1;
                }
                _ => {
                    // Non-strict mode: every unquoted value is a primitive.
                    self.parse_primitive(json, tokens)?;
                    count += 1;
                    if self.toksuper != -1 {
                        tokens[self.toksuper as usize].size += 1;
                    }
                    // parse_primitive leaves pos at the delimiter; the main
                    // loop's pos++ would skip it, so we don't advance here.
                    // Actually jsmn does parser->pos-- at the end of
                    // parse_primitive, then the for loop does pos++.
                    // Net effect: pos stays at the delimiter.
                    // Our parse_primitive leaves pos AT the delimiter, and
                    // we don't advance, so the delimiter is processed next.
                }
            }
        }

        // Check for unmatched open tokens.
        for i in (0..self.tok_next).rev() {
            if tokens[i].start != -1 && tokens[i].end == -1 {
                return Err(JsonError::Part);
            }
        }

        Ok(count)
    }
}

// ---------------------------------------------------------------------------
// Key lookup (mirrors json_token_find_key in everlive_json.c)
// ---------------------------------------------------------------------------

/// Find a key in the JSON token tree. Direct children of the root object are
/// matched first so a value string that happens to equal the key name can
/// never shadow the real top-level key.
fn token_find_key(tokens: &[JsonToken], tok_count: usize, key: &str, json: &[u8]) -> Option<usize> {
    let klen = key.len();
    let key_bytes = key.as_bytes();

    // Pass 1: keys of the root object (token 0).
    for (i, token) in tokens.iter().enumerate().take(tok_count).skip(1) {
        if token.kind != JsonType::String || token.parent != 0 {
            continue;
        }
        let len = (token.end - token.start) as usize;
        if len == klen {
            let start = token.start as usize;
            if start + len <= json.len()
                && &json[start..start + len] == key_bytes
                && i + 1 < tok_count
            {
                return Some(i + 1);
            }
        }
    }

    // Pass 2: keys of any nested object (e.g. inside "params").
    for (i, token) in tokens.iter().enumerate().take(tok_count).skip(1) {
        if token.kind != JsonType::String {
            continue;
        }
        let parent = token.parent;
        if parent <= 0 {
            continue;
        }
        let pidx = parent as usize;
        if pidx >= tok_count || tokens[pidx].kind != JsonType::Object {
            continue;
        }
        let len = (token.end - token.start) as usize;
        if len == klen {
            let start = token.start as usize;
            if start + len <= json.len()
                && &json[start..start + len] == key_bytes
                && i + 1 < tok_count
            {
                return Some(i + 1);
            }
        }
    }

    None
}

// ---------------------------------------------------------------------------
// Typed getters
// ---------------------------------------------------------------------------

fn token_to_string(tok: &JsonToken, json: &[u8], out: &mut [u8]) -> bool {
    if tok.kind != JsonType::String {
        return false;
    }
    let len = (tok.end - tok.start) as usize;
    if len >= out.len() {
        return false;
    }
    let start = tok.start as usize;
    if start + len > json.len() {
        return false;
    }
    out[..len].copy_from_slice(&json[start..start + len]);
    out[len] = 0;
    true
}

fn token_to_long(tok: &JsonToken, json: &[u8]) -> Option<i64> {
    if tok.kind != JsonType::Primitive {
        return None;
    }
    let len = (tok.end - tok.start) as usize;
    if len == 0 || len >= 64 {
        return None;
    }
    let start = tok.start as usize;
    if start + len > json.len() {
        return None;
    }
    let s = std::str::from_utf8(&json[start..start + len]).ok()?;
    // strtol semantics: reject floats/exponents for long parsing.
    if s.contains('.') || s.contains('e') || s.contains('E') {
        return None;
    }
    s.parse::<i64>().ok()
}

fn token_to_double(tok: &JsonToken, json: &[u8]) -> Option<f64> {
    if tok.kind != JsonType::Primitive {
        return None;
    }
    let len = (tok.end - tok.start) as usize;
    if len == 0 || len >= 64 {
        return None;
    }
    let start = tok.start as usize;
    if start + len > json.len() {
        return None;
    }
    let s = std::str::from_utf8(&json[start..start + len]).ok()?;
    let val = s.parse::<f64>().ok()?;
    if !val.is_finite() {
        return None;
    }
    Some(val)
}

fn token_to_bool(tok: &JsonToken, json: &[u8]) -> Option<bool> {
    if tok.kind != JsonType::Primitive {
        return None;
    }
    let len = (tok.end - tok.start) as usize;
    let start = tok.start as usize;
    if start + len > json.len() {
        return None;
    }
    let slice = &json[start..start + len];
    if slice == b"true" {
        Some(true)
    } else if slice == b"false" {
        Some(false)
    } else {
        None
    }
}

fn token_to_raw(tok: &JsonToken, json: &[u8], out: &mut [u8]) -> bool {
    let len = (tok.end - tok.start) as usize;
    if len >= out.len() {
        return false;
    }
    let start = tok.start as usize;
    if start + len > json.len() {
        return false;
    }
    out[..len].copy_from_slice(&json[start..start + len]);
    out[len] = 0;
    true
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum GetType {
    Str,
    Long,
    Double,
    Bool,
    Raw,
}

fn json_parse_request(
    input: &[u8],
    key: &str,
    out: &mut [u8],
    get_type: GetType,
) -> Option<JsonValue> {
    if input.len() >= JSON_MAX_INPUT {
        return None;
    }
    let mut parser = JsonParser::new();
    let mut tokens = [JsonToken::new(); JSON_MAX_TOKENS];
    let tok_count = match parser.parse(input, &mut tokens) {
        Ok(n) => n,
        Err(_) => return None,
    };
    if tok_count < 1 || tokens[0].kind != JsonType::Object {
        return None;
    }
    let val_idx = token_find_key(&tokens, tok_count, key, input)?;
    let val = &tokens[val_idx];
    match get_type {
        GetType::Str => {
            if token_to_string(val, input, out) {
                let len = (val.end - val.start) as usize;
                Some(JsonValue::Str(len))
            } else {
                None
            }
        }
        GetType::Long => token_to_long(val, input).map(JsonValue::Long),
        GetType::Double => token_to_double(val, input).map(JsonValue::Double),
        GetType::Bool => token_to_bool(val, input).map(JsonValue::Bool),
        GetType::Raw => {
            if token_to_raw(val, input, out) {
                let len = (val.end - val.start) as usize;
                Some(JsonValue::Raw(len))
            } else {
                None
            }
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub enum JsonValue {
    Str(usize),
    Long(i64),
    Double(f64),
    Bool(bool),
    Raw(usize),
}

// ---------------------------------------------------------------------------
// Public API (mirrors everlive_json.h)
// ---------------------------------------------------------------------------

/// Extract a string value for `key`. Returns the byte length written to `out`
/// (excluding NUL), or None on failure.
pub fn json_get_string(json: &str, key: &str, out: &mut [u8]) -> Option<usize> {
    if out.is_empty() {
        return None;
    }
    match json_parse_request(json.as_bytes(), key, out, GetType::Str) {
        Some(JsonValue::Str(len)) => Some(len),
        _ => None,
    }
}

pub fn json_get_long(json: &str, key: &str) -> Option<i64> {
    let mut scratch = [0u8; 1];
    match json_parse_request(json.as_bytes(), key, &mut scratch, GetType::Long) {
        Some(JsonValue::Long(v)) => Some(v),
        _ => None,
    }
}

pub fn json_get_double(json: &str, key: &str) -> Option<f64> {
    let mut scratch = [0u8; 1];
    match json_parse_request(json.as_bytes(), key, &mut scratch, GetType::Double) {
        Some(JsonValue::Double(v)) => Some(v),
        _ => None,
    }
}

pub fn json_get_bool(json: &str, key: &str) -> Option<bool> {
    let mut scratch = [0u8; 1];
    match json_parse_request(json.as_bytes(), key, &mut scratch, GetType::Bool) {
        Some(JsonValue::Bool(v)) => Some(v),
        _ => None,
    }
}

pub fn json_get_raw(json: &str, key: &str, out: &mut [u8]) -> Option<usize> {
    if out.is_empty() {
        return None;
    }
    match json_parse_request(json.as_bytes(), key, out, GetType::Raw) {
        Some(JsonValue::Raw(len)) => Some(len),
        _ => None,
    }
}

/// Compatibility helper used by IPC dispatchers: "method" is extracted as an
/// unquoted string, every other key as its raw token.
pub fn json_find_value(json: &str, key: &str, out: &mut [u8]) -> Option<usize> {
    if out.is_empty() {
        return None;
    }
    if key == "method" {
        json_get_string(json, key, out)
    } else {
        json_get_raw(json, key, out)
    }
}

/// Quote-then-colon scan used only when the tokenizer cannot fit the document.
fn json_scan_key(json: &str, key: &str) -> bool {
    let bytes = json.as_bytes();
    let klen = key.len();
    let key_bytes = key.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'"' {
            i += 1;
            if i + klen < bytes.len() && &bytes[i..i + klen] == key_bytes && bytes[i + klen] == b'"'
            {
                let mut q = i + klen + 1;
                while q < bytes.len() && matches!(bytes[q], b' ' | b'\t' | b'\n' | b'\r') {
                    q += 1;
                }
                if q < bytes.len() && bytes[q] == b':' {
                    return true;
                }
            }
        } else {
            i += 1;
        }
    }
    false
}

/// True when the root object has `key` as a direct child.
pub fn json_has_top_level_key(json: &str, key: &str) -> bool {
    if key.is_empty() {
        return false;
    }
    let input = json.as_bytes();
    let mut parser = JsonParser::new();
    let mut tokens = [JsonToken::new(); JSON_RESPONSE_TOKENS];
    let tok_count = match parser.parse(input, &mut tokens) {
        Ok(n) => n,
        Err(_) => return json_scan_key(json, key),
    };
    if tok_count < 1 || tokens[0].kind != JsonType::Object {
        return json_scan_key(json, key);
    }
    let klen = key.len();
    let key_bytes = key.as_bytes();
    for token in tokens.iter().take(tok_count).skip(1) {
        if token.kind != JsonType::String || token.parent != 0 {
            continue;
        }
        let len = (token.end - token.start) as usize;
        if len == klen {
            let start = token.start as usize;
            if start + len <= input.len() && &input[start..start + len] == key_bytes {
                return true;
            }
        }
    }
    false
}

/// Escape `src` as the body of a JSON string literal into `dst`.
/// Always NUL-terminates and never writes past `dst.len() - 1`.
pub fn json_escape_into(dst: &mut [u8], src: &str) {
    if dst.is_empty() {
        return;
    }
    let src_bytes = src.as_bytes();
    let mut o = 0usize;
    let dstsz = dst.len();
    let mut i = 0usize;
    while i < src_bytes.len() {
        let c = src_bytes[i];
        let esc: Option<&[u8]> = match c {
            b'"' => Some(b"\\\""),
            b'\\' => Some(b"\\\\"),
            b'\n' => Some(b"\\n"),
            b'\r' => Some(b"\\r"),
            b'\t' => Some(b"\\t"),
            _ => None,
        };
        if let Some(e) = esc {
            if o + 2 >= dstsz {
                break;
            }
            dst[o] = e[0];
            dst[o + 1] = e[1];
            o += 2;
        } else if c < 0x20 {
            if o + 6 >= dstsz {
                break;
            }
            let ubuf = format!("\\u{:04x}", c);
            dst[o..o + 6].copy_from_slice(ubuf.as_bytes());
            o += 6;
        } else {
            if o + 1 >= dstsz {
                break;
            }
            dst[o] = c;
            o += 1;
        }
        i += 1;
    }
    dst[o] = 0;
}

/// Canonical JSON integer: -?(0|[1-9][0-9]*).
fn is_canonical_int(s: &str) -> bool {
    let bytes = s.as_bytes();
    if bytes.is_empty() {
        return false;
    }
    let mut i = 0;
    if bytes[i] == b'-' {
        i += 1;
    }
    if i >= bytes.len() {
        return false;
    }
    if bytes[i] == b'0' {
        return i + 1 == bytes.len();
    }
    if !bytes[i].is_ascii_digit() || bytes[i] == b'0' {
        return false;
    }
    i += 1;
    while i < bytes.len() {
        if !bytes[i].is_ascii_digit() {
            return false;
        }
        i += 1;
    }
    true
}

/// snprintf(dst, dstsz, "null"): truncate to dstsz - 1, always NUL-terminate.
fn write_null_literal(dst: &mut [u8]) {
    let n = 4usize.min(dst.len() - 1);
    dst[..n].copy_from_slice(b"null");
    dst[n] = 0;
}

/// Normalise a JSON-RPC "id" token for echoing.
pub fn json_format_id(dst: &mut [u8], id: Option<&str>) {
    if dst.is_empty() {
        return;
    }
    let dstsz = dst.len();
    let id_str = match id {
        None => {
            write_null_literal(dst);
            return;
        }
        Some(s) if s.is_empty() || s == "null" => {
            write_null_literal(dst);
            return;
        }
        Some(s) => s,
    };

    if is_canonical_int(id_str) {
        let bytes = id_str.as_bytes();
        let n = bytes.len().min(dstsz - 1);
        dst[..n].copy_from_slice(&bytes[..n]);
        dst[n] = 0;
        return;
    }

    if dstsz < 3 {
        write_null_literal(dst);
        return;
    }

    let bytes = id_str.as_bytes();
    let body: &[u8] = if bytes.len() >= 2 && bytes[0] == b'"' && bytes[bytes.len() - 1] == b'"' {
        let inner_len = (bytes.len() - 2).min(JSON_ID_MAX - 1);
        &bytes[1..1 + inner_len]
    } else {
        bytes
    };

    // Build: '"' + escaped(body) + '"' + NUL
    dst[0] = b'"';
    let body_str = String::from_utf8_lossy(body);
    json_escape_into(&mut dst[1..dstsz - 1], &body_str);
    // Find the NUL written by json_escape_into.
    let mut elen = 1;
    while elen < dstsz - 1 && dst[elen] != 0 {
        elen += 1;
    }
    if elen < dstsz - 1 {
        dst[elen] = b'"';
        dst[elen + 1] = 0;
    } else {
        dst[dstsz - 1] = 0;
    }
}
