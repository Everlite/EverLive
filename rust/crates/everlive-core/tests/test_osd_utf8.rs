// SPDX-License-Identifier: GPL-2.0-only
//! Port of `tests/test_osd_utf8.c` — bounded UTF-8 stepping for the OSD
//! glyph walker. Truncated multi-byte sequences must never make the decoder
//! step past the terminating NUL.

use everlive_core::utf8::{utf8_next, utf8_prev};

/// C-string helper: byte slice including the NUL terminator.
fn c(s: &str) -> Vec<u8> {
    let mut v = s.as_bytes().to_vec();
    v.push(0);
    v
}

fn expect_step(text: &[u8], expected: usize, name: &str) {
    assert_eq!(
        utf8_next(text),
        expected,
        "{name}: unexpected sequence length"
    );
}

/// Walking with the helper must consume exactly strlen() bytes and stop at
/// NUL without ever advancing past it.
fn expect_walk(text: &[u8], name: &str) {
    let mut p = 0usize;
    let mut steps = 0usize;
    let strlen = text.iter().position(|&b| b == 0).unwrap_or(text.len());
    while p < text.len() && text[p] != 0 {
        let n = utf8_next(&text[p..]);
        assert!(n > 0, "{name}: decoder returned 0 before NUL");
        assert!(
            n <= strlen - p,
            "{name}: decoder stepped past the terminator"
        );
        p += n;
        steps += 1;
        assert!(steps <= strlen + 1, "{name}: decoder failed to terminate");
    }
    assert_eq!(
        p, strlen,
        "{name}: walker did not land on the terminating NUL"
    );
}

#[test]
fn single_byte_and_end_of_string() {
    expect_step(&c(""), 0, "empty string returns 0");
    expect_step(&c("A"), 1, "ASCII returns 1");
    expect_step(&c("\x7f"), 1, "ASCII DEL returns 1");
}

#[test]
fn valid_multi_byte_sequences() {
    expect_step(&c("\u{e9}"), 2, "2-byte e-acute returns 2");
    expect_step(&c("\u{2026}"), 3, "3-byte ellipsis returns 3");
    expect_step(&c("\u{1F600}"), 4, "4-byte emoji returns 4");
}

#[test]
fn truncated_sequences_fall_back_to_one_byte() {
    expect_step(&[0xC3, 0], 1, "truncated 2-byte lead returns 1");
    expect_step(&[0xE2, 0x80, 0], 1, "truncated 3-byte lead returns 1");
    expect_step(&[0xF0, 0x9F, 0x98, 0], 1, "truncated 4-byte lead returns 1");
}

#[test]
fn invalid_continuations_fall_back_to_one_byte() {
    expect_step(&[0xC3, b'A', 0], 1, "2-byte lead + ASCII returns 1");
    expect_step(&[0xE2, b'A', 0xA6, 0], 1, "3-byte lead + ASCII returns 1");
    expect_step(
        &[0xF0, 0x9F, b'A', 0x80, 0],
        1,
        "4-byte lead + ASCII returns 1",
    );
    expect_step(&[0x80, 0], 1, "stray continuation byte returns 1");
    expect_step(
        &[0xF8, 0x80, 0x80, 0x80, 0],
        1,
        "invalid 5-byte lead returns 1",
    );
}

#[test]
fn full_walk_never_passes_the_terminator() {
    expect_walk(&c(""), "empty walk");
    expect_walk(&c("EverLive"), "ASCII walk");
    expect_walk(&[0xC3, 0], "truncated 2-byte walk");
    expect_walk(&[0xE2, 0x80, 0], "truncated 3-byte walk");
    expect_walk(&[0xF0, 0x9F, 0x98, 0], "truncated 4-byte walk");
    expect_walk(&c("\u{e9}\u{2026}\u{1F600}"), "mixed valid walk");
    expect_walk(
        &[b'A', 0xC3, b'B', 0xE2, 0x80, b'C', 0xF0, 0x9F, 0x98, 0],
        "truncated sequences mid-string walk",
    );
}

#[test]
fn utf8_prev_steps_back_over_continuations() {
    // "A" + 2-byte sequence: prev(len=3) must land on the lead byte (1).
    let s = [b'A', 0xC3, 0xA9, 0];
    assert_eq!(utf8_prev(&s, 3), 1);
    assert_eq!(utf8_prev(&s, 2), 1);
    assert_eq!(utf8_prev(&s, 1), 0);
    assert_eq!(utf8_prev(&s, 0), 0);
    // Prefix of only continuation bytes returns 0.
    let cont = [0x80, 0x80, 0];
    assert_eq!(utf8_prev(&cont, 2), 0);
    // ASCII steps back one byte at a time.
    let ascii = *b"abc\0";
    assert_eq!(utf8_prev(&ascii, 3), 2);
}
