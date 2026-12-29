// MIT License
//
// Copyright (c) 2010 Serge Zaitsev
//
// Permission is hereby granted, free of charge, to any person obtaining a copy
// of this software and associated documentation files (the "Software"), to deal
// in the Software without restriction, including without limitation the rights
// to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
// copies of the Software, and to permit persons to whom the Software is
// furnished to do so, subject to the following conditions:
//
// The above copyright notice and this permission notice shall be included in
// all copies or substantial portions of the Software.
//
// THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
// IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
// FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
// AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
// LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
// OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN
// THE SOFTWARE.

//! jsmn JSON tokenizer — Rust port of the vendored
//! `tools/libeverlive-core/third_party/jsmn.h`, configured the way the repo
//! builds it: `JSMN_PARENT_LINKS` defined, `JSMN_STRICT` **not** defined
//! (non-strict mode: every unquoted value is a primitive, `:` delimits
//! primitives).
//!
//! The port mirrors the C control flow exactly, including the two-pass
//! usage (`tokens == NULL` counts tokens without filling them) and the
//! NUL-terminator scan conditions (`js[pos] != '\0'`).

/// JSON type identifier.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum JsmnType {
    Undefined = 0,
    Object = 1,
    Array = 2,
    String = 4,
    Primitive = 8,
}

/// Parse error kinds (negative return values in C).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum JsmnError {
    /// Not enough tokens were provided (JSMN_ERROR_NOMEM = -1)
    Nomem,
    /// Invalid character inside JSON string (JSMN_ERROR_INVAL = -2)
    Inval,
    /// The string is not a full JSON packet (JSMN_ERROR_PART = -3)
    Part,
}

/// JSON token description.
#[derive(Clone, Copy, Debug)]
pub struct Token {
    pub typ: JsmnType,
    pub start: i32,
    pub end: i32,
    pub size: i32,
    pub parent: i32,
}

impl Token {
    /// All-(-1) token used to prefill token pools (mirrors calloc + the
    /// C jsmn_alloc_token initialisation).
    pub const UNINITIALIZED: Token = Token {
        typ: JsmnType::Undefined,
        start: -1,
        end: -1,
        size: 0,
        parent: -1,
    };
}

/// JSON parser state.
#[derive(Clone, Copy, Debug)]
pub struct Parser {
    pub pos: u32,
    pub toknext: u32,
    pub toksuper: i32,
}

impl Parser {
    pub fn new() -> Self {
        Parser {
            pos: 0,
            toknext: 0,
            toksuper: -1,
        }
    }
}

impl Default for Parser {
    fn default() -> Self {
        Self::new()
    }
}

/// Byte at `pos`, mirroring the C scan condition `js[pos] != '\0'`: bytes
/// past the slice end read as NUL.
#[inline]
fn byte_at(js: &[u8], pos: u32) -> u8 {
    if (pos as usize) < js.len() {
        js[pos as usize]
    } else {
        0
    }
}

impl Parser {
    /// Allocates a fresh unused token from the token pool.
    fn alloc_token<'a>(&mut self, tokens: &'a mut [Token]) -> Result<&'a mut Token, JsmnError> {
        if self.toknext as usize >= tokens.len() {
            return Err(JsmnError::Nomem);
        }
        let idx = self.toknext as usize;
        self.toknext += 1;
        tokens[idx] = Token::UNINITIALIZED;
        Ok(&mut tokens[idx])
    }

    /// Fills next available token with JSON primitive (non-strict mode).
    fn parse_primitive(
        &mut self,
        js: &[u8],
        tokens: Option<&mut [Token]>,
    ) -> Result<(), JsmnError> {
        let start = self.pos;
        let len = js.len() as u32;

        let mut found = false;
        while self.pos < len && byte_at(js, self.pos) != 0 {
            match byte_at(js, self.pos) {
                // Non-strict delimiters (JSMN_STRICT is not defined, so ':'
                // is included).
                b':' | b'\t' | b'\r' | b'\n' | b' ' | b',' | b']' | b'}' => {
                    found = true;
                    break;
                }
                c => {
                    // C: `if (c < 32 || c >= 127) return JSMN_ERROR_INVAL;`
                    if !(32..127).contains(&c) {
                        self.pos = start;
                        return Err(JsmnError::Inval);
                    }
                }
            }
            self.pos += 1;
        }
        let _ = found; // non-strict mode accepts a primitive at end of input

        let tokens = match tokens {
            None => {
                // Count-only pass: step back so the outer loop re-examines
                // the delimiter.
                self.pos = self.pos.wrapping_sub(1);
                return Ok(());
            }
            Some(t) => t,
        };
        let tok = match self.alloc_token(tokens) {
            Ok(t) => t,
            Err(e) => {
                self.pos = start;
                return Err(e);
            }
        };
        tok.typ = JsmnType::Primitive;
        tok.start = start as i32;
        tok.end = self.pos as i32;
        tok.size = 0;
        tok.parent = self.toksuper;
        self.pos = self.pos.wrapping_sub(1);
        Ok(())
    }

    /// Fills next token with JSON string.
    fn parse_string(&mut self, js: &[u8], tokens: Option<&mut [Token]>) -> Result<(), JsmnError> {
        let start = self.pos;
        let len = js.len() as u32;

        // Skip starting quote
        self.pos += 1;

        while self.pos < len && byte_at(js, self.pos) != 0 {
            let c = byte_at(js, self.pos);

            // Quote: end of string
            if c == b'"' {
                let tokens = match tokens {
                    None => return Ok(()),
                    Some(t) => t,
                };
                let tok = match self.alloc_token(tokens) {
                    Ok(t) => t,
                    Err(e) => {
                        self.pos = start;
                        return Err(e);
                    }
                };
                tok.typ = JsmnType::String;
                tok.start = start as i32 + 1;
                tok.end = self.pos as i32;
                tok.size = 0;
                tok.parent = self.toksuper;
                return Ok(());
            }

            // Backslash: quoted symbol expected
            if c == b'\\' && self.pos + 1 < len {
                self.pos += 1;
                match byte_at(js, self.pos) {
                    b'"' | b'/' | b'\\' | b'b' | b'f' | b'r' | b'n' | b't' => {}
                    b'u' => {
                        self.pos += 1;
                        let mut i = 0;
                        while i < 4 && self.pos < len && byte_at(js, self.pos) != 0 {
                            let h = byte_at(js, self.pos);
                            let is_hex = h.is_ascii_digit()
                                || (b'A'..=b'F').contains(&h)
                                || (b'a'..=b'f').contains(&h);
                            if !is_hex {
                                self.pos = start;
                                return Err(JsmnError::Inval);
                            }
                            self.pos += 1;
                            i += 1;
                        }
                        self.pos = self.pos.wrapping_sub(1);
                    }
                    _ => {
                        self.pos = start;
                        return Err(JsmnError::Inval);
                    }
                }
            }
            self.pos += 1;
        }
        self.pos = start;
        Err(JsmnError::Part)
    }
}

/// Run the JSON parser over `js`.
///
/// * `tokens == None` — count-only pass: returns the number of tokens the
///   document needs (mirrors C `jsmn_parse(..., NULL, 0)`).
/// * `tokens == Some(buf)` — fills `buf` and returns the number of tokens
///   parsed.
///
/// Returns `Err(JsmnError)` for the C negative returns (Nomem/Inval/Part).
pub fn parse(
    parser: &mut Parser,
    js: &[u8],
    tokens: Option<&mut [Token]>,
) -> Result<usize, JsmnError> {
    let len = js.len() as u32;
    let mut count: i32 = parser.toknext as i32;
    // Own the token buffer so the helper methods can take it by value.
    let mut tokens = tokens;

    while parser.pos < len && byte_at(js, parser.pos) != 0 {
        let c = byte_at(js, parser.pos);
        match c {
            b'{' | b'[' => {
                count += 1;
                if tokens.is_none() {
                    parser.pos += 1;
                    continue;
                }
                let toksuper = parser.toksuper;
                let toknext = parser.toknext;
                {
                    let buf = tokens.as_deref_mut().expect("checked above");
                    let idx = parser.toknext as usize;
                    if idx >= buf.len() {
                        return Err(JsmnError::Nomem);
                    }
                    parser.toknext += 1;
                    buf[idx] = Token::UNINITIALIZED;
                    if toksuper != -1 {
                        buf[toksuper as usize].size += 1;
                        buf[idx].parent = toksuper;
                    }
                    buf[idx].typ = if c == b'{' {
                        JsmnType::Object
                    } else {
                        JsmnType::Array
                    };
                    buf[idx].start = parser.pos as i32;
                }
                parser.toksuper = toknext as i32;
            }
            b'}' | b']' => {
                if tokens.is_none() {
                    parser.pos += 1;
                    continue;
                }
                let typ = if c == b'}' {
                    JsmnType::Object
                } else {
                    JsmnType::Array
                };
                let buf = tokens.as_deref_mut().expect("checked above");
                if parser.toknext < 1 {
                    return Err(JsmnError::Inval);
                }
                let mut idx = parser.toknext as usize - 1;
                loop {
                    let token = &mut buf[idx];
                    if token.start != -1 && token.end == -1 {
                        if token.typ != typ {
                            return Err(JsmnError::Inval);
                        }
                        token.end = parser.pos as i32 + 1;
                        parser.toksuper = token.parent;
                        break;
                    }
                    if token.parent == -1 {
                        if token.typ != typ || parser.toksuper == -1 {
                            return Err(JsmnError::Inval);
                        }
                        break;
                    }
                    idx = token.parent as usize;
                }
            }
            b'"' => {
                parser.parse_string(js, tokens.as_deref_mut())?;
                count += 1;
                if parser.toksuper != -1 {
                    if let Some(buf) = tokens.as_deref_mut() {
                        buf[parser.toksuper as usize].size += 1;
                    }
                }
            }
            b'\t' | b'\r' | b'\n' | b' ' => {}
            b':' => {
                parser.toksuper = parser.toknext as i32 - 1;
            }
            b',' => {
                if let Some(buf) = tokens.as_deref_mut() {
                    if parser.toksuper != -1 {
                        let t = buf[parser.toksuper as usize].typ;
                        if t != JsmnType::Array && t != JsmnType::Object {
                            parser.toksuper = buf[parser.toksuper as usize].parent;
                        }
                    }
                }
            }
            // Non-strict mode: every unquoted value is a primitive.
            _ => {
                parser.parse_primitive(js, tokens.as_deref_mut())?;
                count += 1;
                if parser.toksuper != -1 {
                    if let Some(buf) = tokens.as_deref_mut() {
                        buf[parser.toksuper as usize].size += 1;
                    }
                }
            }
        }
        parser.pos += 1;
    }

    if let Some(buf) = tokens.as_deref() {
        for i in (0..parser.toknext as usize).rev() {
            // Unmatched opened object or array
            if buf[i].start != -1 && buf[i].end == -1 {
                return Err(JsmnError::Part);
            }
        }
    }

    Ok(count as usize)
}
