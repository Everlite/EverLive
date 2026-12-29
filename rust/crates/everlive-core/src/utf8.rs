// SPDX-License-Identifier: GPL-2.0-only
//! Bounded UTF-8 stepping shared by the OSD renderer and its unit tests —
//! Rust port of `tools/libeverlive-core/osd/everlive_utf8.h`.
//!
//! The OSD walks user-supplied strings one glyph at a time. A naive
//! first-byte-only decoder can return a sequence length that runs past the
//! terminating NUL when the string is truncated, which makes the following
//! copy/advance read out of bounds. [`utf8_next`] verifies every expected
//! continuation byte first and falls back to a single byte for truncated or
//! malformed input.
//!
//! The functions operate on NUL-terminated C strings (`&[u8]` slices that
//! include the terminator), mirroring the C semantics exactly: a NUL byte
//! ends the string.

/// Length of the UTF-8 sequence starting at `s[0]`.
///
/// Returns 0 at the end of the string (NULL or NUL first byte). Invalid,
/// overlong or truncated sequences (including a NUL before the expected
/// continuation bytes) consume exactly one byte so callers can never step
/// past the terminator.
pub fn utf8_next(s: &[u8]) -> usize {
    if s.is_empty() || s[0] == 0 {
        return 0;
    }
    if s[0] < 0x80 {
        return 1;
    }
    let n = if (s[0] & 0xe0) == 0xc0 {
        2
    } else if (s[0] & 0xf0) == 0xe0 {
        3
    } else if (s[0] & 0xf8) == 0xf0 {
        4
    } else {
        return 1; // stray continuation byte or invalid lead
    };

    for i in 1..n {
        // Mirror the C read of s[i]: bytes past the slice end read as NUL,
        // which fails the continuation check and falls back to one byte.
        let b = if i < s.len() { s[i] } else { 0 };
        if b == 0 || (b & 0xc0) != 0x80 {
            return 1;
        }
    }
    n
}

/// Byte offset of the previous UTF-8 code point.
///
/// Returns the largest offset < `len` that does not point at a continuation
/// byte, so truncating a NUL-terminated string at the result never splits a
/// multi-byte sequence. Returns 0 for `len == 0`, an empty slice, or when the
/// prefix consists only of continuation bytes.
pub fn utf8_prev(s: &[u8], len: usize) -> usize {
    if s.is_empty() || len == 0 {
        return 0;
    }
    let mut len = len;
    loop {
        len -= 1;
        // Bytes past the slice end read as NUL (not a continuation byte).
        let b = if len < s.len() { s[len] } else { 0 };
        if !(len > 0 && (b & 0xc0) == 0x80) {
            break;
        }
    }
    len
}

// ---------------------------------------------------------------------------
// Tests — port of tests/test_osd_utf8.c. C string literals become byte
// slices that include the terminating NUL (the functions' C contract).
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    fn expect_step(text: &[u8], expected: usize, name: &str) {
        assert_eq!(utf8_next(text), expected, "{}", name);
    }

    /// Walking with the helper must consume exactly strlen() bytes and
    /// stop at the NUL without ever advancing past it.
    fn expect_walk(text: &[u8], name: &str) {
        // `text` includes the terminating NUL; strlen(text) = len - 1.
        let strlen = text.len() - 1;
        let mut p = 0usize;
        let mut steps = 0usize;

        while text[p] != 0 {
            let n = utf8_next(&text[p..]);
            assert!(n != 0, "{}: decoder returned 0 before NUL", name);
            // C: n > strlen(p) -> stepped past the terminator.
            assert!(
                n <= strlen - p,
                "{}: decoder stepped past the terminator",
                name
            );
            p += n;
            steps += 1;
            assert!(steps <= strlen + 1, "{}: decoder failed to terminate", name);
        }
        assert_eq!(p, strlen, "{}: walker did not land on the NUL", name);
    }

    #[test]
    fn single_byte_and_end_of_string() {
        expect_step(b"\0", 0, "empty string returns 0");
        expect_step(b"A\0", 1, "ASCII returns 1");
        expect_step(b"\x7f\0", 1, "ASCII DEL returns 1");
    }

    #[test]
    fn valid_multibyte_sequences() {
        expect_step(b"\xC3\xA9\0", 2, "2-byte e-acute returns 2");
        expect_step(b"\xE2\x80\xA6\0", 3, "3-byte ellipsis returns 3");
        expect_step(b"\xF0\x9F\x98\x80\0", 4, "4-byte emoji returns 4");
    }

    #[test]
    fn truncated_sequences_fall_back_to_one_byte() {
        expect_step(b"\xC3\0", 1, "truncated 2-byte lead returns 1");
        expect_step(b"\xE2\x80\0", 1, "truncated 3-byte lead returns 1");
        expect_step(b"\xF0\x9F\x98\0", 1, "truncated 4-byte lead returns 1");
    }

    #[test]
    fn invalid_continuations_fall_back_to_one_byte() {
        expect_step(b"\xC3\x41\0", 1, "2-byte lead + ASCII returns 1");
        expect_step(b"\xE2\x41\xA6\0", 1, "3-byte lead + ASCII returns 1");
        expect_step(b"\xF0\x9F\x41\x80\0", 1, "4-byte lead + ASCII returns 1");
        expect_step(b"\x80\0", 1, "stray continuation byte returns 1");
        expect_step(b"\xF8\x80\x80\x80\0", 1, "invalid 5-byte lead returns 1");
    }

    #[test]
    fn full_walk_never_passes_the_terminator() {
        expect_walk(b"\0", "empty walk");
        expect_walk(b"EverLive\0", "ASCII walk");
        expect_walk(b"\xC3\0", "truncated 2-byte walk");
        expect_walk(b"\xE2\x80\0", "truncated 3-byte walk");
        expect_walk(b"\xF0\x9F\x98\0", "truncated 4-byte walk");
        expect_walk(
            b"\xC3\xA9\xE2\x80\xA6\xF0\x9F\x98\x80\0",
            "mixed valid walk",
        );
        expect_walk(
            b"A\xC3B\xE2\x80C\xF0\x9F\x98\0",
            "truncated sequences mid-string walk",
        );
    }

    #[test]
    fn utf8_prev_steps_back_over_continuations() {
        // "A" + 2-byte e-acute + "B": prev from the end lands on the
        // lead byte of the last code point.
        let s = b"A\xC3\xA9B";
        assert_eq!(utf8_prev(s, s.len()), 3); // 'B' at offset 3
        assert_eq!(utf8_prev(s, 3), 1); // lead of e-acute at offset 1
        assert_eq!(utf8_prev(s, 1), 0); // 'A' at offset 0
        assert_eq!(utf8_prev(s, 0), 0);
        assert_eq!(utf8_prev(b"", 0), 0);
        // Prefix of only continuation bytes -> 0.
        assert_eq!(utf8_prev(b"\x80\x80", 2), 0);
    }
}
