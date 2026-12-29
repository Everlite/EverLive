// SPDX-License-Identifier: GPL-2.0-only
//! Port of tests/test_gc573_edid.c — bounds and validation tests for the
//! GC573 userspace EDID parser, plus profile-selection state tests.
//!
//! The C test stubs the hardware paths (gpio/i2c/it6805_set_bank); the Rust
//! port under test (`edid_validate`, `edid_select`) never touches hardware
//! either, so no stubs are needed. The C NULL-buffer case is
//! unrepresentable with slices and is omitted (noted in the C original).
//!
//! Tests are serialized through SUITE_LOCK because profile selection mutates
//! process-global state (as in C) and cargo runs tests in threads.

use std::sync::{Mutex, MutexGuard};

use everlive_gc573::edid;

static SUITE_LOCK: Mutex<()> = Mutex::new(());

fn suite() -> MutexGuard<'static, ()> {
    SUITE_LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

fn fix_checksum(block: &mut [u8]) {
    let sum = block[..127].iter().fold(0u8, |a, &b| a.wrapping_add(b));
    block[127] = (0x100u16 - sum as u16) as u8;
}

/// Build a minimal but valid 256-byte EDID: base block plus one CTA-861
/// extension with no data blocks and no DTDs.
fn build_valid_edid(edid: &mut [u8]) {
    for b in edid.iter_mut() {
        *b = 0;
    }
    edid[0] = 0x00;
    edid[1] = 0xff;
    edid[2] = 0xff;
    edid[3] = 0xff;
    edid[4] = 0xff;
    edid[5] = 0xff;
    edid[6] = 0xff;
    edid[7] = 0x00;
    edid[126] = 1; // one extension block

    edid[128] = 0x02; // CTA-861 extension tag
    edid[129] = 0x03; // revision
    edid[130] = 0x04; // no data blocks, DTDs start at offset 4

    let (base, ext) = edid.split_at_mut(128);
    fix_checksum(base);
    fix_checksum(ext);
}

fn expect_reject(edid: &[u8], name: &str) {
    assert!(
        edid::edid_validate(edid).is_err(),
        "{}: validator accepted a malformed image",
        name
    );
}

fn expect_accept(edid: &[u8], name: &str) {
    assert!(
        edid::edid_validate(edid).is_ok(),
        "{}: validator rejected a valid image",
        name
    );
}

#[test]
fn test_lengths() {
    let _g = suite();
    let mut edid = [0u8; edid::GC573_EDID_SIZE];
    build_valid_edid(&mut edid);

    // C: expect_reject(NULL, 0) — unrepresentable with slices.
    expect_reject(&edid[..0], "zero-length buffer rejected");
    expect_reject(&edid[..127], "127-byte buffer rejected");
    expect_reject(&edid[..128], "single 128-byte block rejected");
    expect_reject(&edid[..255], "255-byte buffer rejected");
    expect_accept(&edid[..], "256-byte image accepted");
}

#[test]
fn test_block_count() {
    let _g = suite();
    let mut edid = [0u8; edid::GC573_EDID_SIZE];
    let mut three = [0u8; 384];

    build_valid_edid(&mut edid);
    edid[126] = 0;
    fix_checksum(&mut edid[..128]);
    expect_reject(&edid[..], "edid[126] == 0 rejected for a 256-byte image");

    build_valid_edid(&mut edid);
    edid[126] = 0xff;
    fix_checksum(&mut edid[..128]);
    expect_reject(&edid[..], "edid[126] == 0xff rejected");

    build_valid_edid(&mut three[..256]);
    three[126] = 2;
    fix_checksum(&mut three[..128]);
    fix_checksum(&mut three[128..256]);
    fix_checksum(&mut three[256..384]);
    expect_reject(
        &three[..],
        "three-block image exceeds supported block count",
    );
}

#[test]
fn test_header_and_tags() {
    let _g = suite();
    let mut edid = [0u8; edid::GC573_EDID_SIZE];

    build_valid_edid(&mut edid);
    edid[0] = 0x01;
    fix_checksum(&mut edid[..128]);
    expect_reject(&edid[..], "bad base-block header rejected");

    build_valid_edid(&mut edid);
    edid[128] = 0x03; // video timing extension, not CTA-861
    fix_checksum(&mut edid[128..]);
    expect_reject(&edid[..], "bad extension tag rejected");

    build_valid_edid(&mut edid);
    edid[10] ^= 0x01;
    expect_reject(&edid[..], "corrupt block 0 checksum rejected");

    build_valid_edid(&mut edid);
    edid[140] ^= 0x01;
    expect_reject(&edid[..], "corrupt block 1 checksum rejected");
}

#[test]
fn test_cta_bounds() {
    let _g = suite();
    let mut edid = [0u8; edid::GC573_EDID_SIZE];

    build_valid_edid(&mut edid);
    edid[130] = 0x03;
    fix_checksum(&mut edid[128..]);
    expect_reject(&edid[..], "CTA DTD offset < 4 rejected");

    build_valid_edid(&mut edid);
    edid[130] = 0x80; // 128, outside the 128-byte block
    fix_checksum(&mut edid[128..]);
    expect_reject(&edid[..], "CTA DTD offset > 127 rejected");

    // Valid collection with one 4-byte Video Data Block.
    build_valid_edid(&mut edid);
    edid[130] = 0x08;
    edid[132] = 0x43; // tag 2 (video), length 3
    edid[133] = 0x10;
    edid[134] = 0x1f;
    edid[135] = 0x04;
    fix_checksum(&mut edid[128..]);
    expect_accept(&edid[..], "well-formed CTA data block accepted");

    // Same block now claims 7 payload bytes but only 3 remain.
    build_valid_edid(&mut edid);
    edid[130] = 0x08;
    edid[132] = 0x47; // tag 2, length 7
    fix_checksum(&mut edid[128..]);
    expect_reject(&edid[..], "overflowing CTA data-block length rejected");

    // A zero-length block is legal and must still terminate.
    build_valid_edid(&mut edid);
    edid[130] = 0x05;
    edid[132] = 0x00;
    fix_checksum(&mut edid[128..]);
    expect_accept(&edid[..], "zero-length CTA data block accepted");
}

// ---------------------------------------------------------------------------
// File loading (port of test_file_loading)
// ---------------------------------------------------------------------------

fn write_temp_edid(data: &[u8]) -> std::path::PathBuf {
    let path = std::env::temp_dir().join(format!(
        "everlive-edid-rust-{}-{}",
        std::process::id(),
        data.len()
    ));
    std::fs::write(&path, data).unwrap();
    path
}

#[test]
fn test_file_loading() {
    let _g = suite();
    let mut edid = [0u8; edid::GC573_EDID_SIZE];
    build_valid_edid(&mut edid);

    // Truncated 255-byte file rejected.
    let path = write_temp_edid(&edid[..255]);
    assert!(
        edid::edid_select(None, path.to_str()).is_err(),
        "truncated 255-byte file rejected"
    );
    let _ = std::fs::remove_file(&path);

    // Oversized 257-byte file rejected (not silently truncated).
    let mut oversized = [0u8; 384];
    oversized[..256].copy_from_slice(&edid);
    let path = write_temp_edid(&oversized[..257]);
    assert!(
        edid::edid_select(None, path.to_str()).is_err(),
        "oversized 257-byte file rejected"
    );
    let _ = std::fs::remove_file(&path);

    // Three-block file rejected.
    let path = write_temp_edid(&oversized[..]);
    assert!(
        edid::edid_select(None, path.to_str()).is_err(),
        "three-block file rejected"
    );
    let _ = std::fs::remove_file(&path);

    // Valid 256-byte file accepted.
    let path = write_temp_edid(&edid[..]);
    assert!(
        edid::edid_select(None, path.to_str()).is_ok(),
        "valid 256-byte file accepted"
    );
    let _ = std::fs::remove_file(&path);
}

// ---------------------------------------------------------------------------
// Profile selection state (beyond the C test: exercises the ported state
// machine, unified profile builds, and bitstream detection)
// ---------------------------------------------------------------------------

#[test]
fn test_profile_selection() {
    let _g = suite();

    // Built-in profiles and aliases (case-insensitive like strcasecmp).
    for name in ["default", "auto", "4k60", "DEFAULT", "Default"] {
        assert!(
            edid::edid_select(Some(name), None).is_ok(),
            "profile {}",
            name
        );
        assert_eq!(edid::edid_active_name(), "default");
    }
    for name in ["1440p120", "1440p", "1440P120"] {
        assert!(
            edid::edid_select(Some(name), None).is_ok(),
            "profile {}",
            name
        );
        assert_eq!(edid::edid_active_name(), "1440p120");
    }
    for name in ["1080p240", "1080p", "1080P240"] {
        assert!(
            edid::edid_select(Some(name), None).is_ok(),
            "profile {}",
            name
        );
        assert_eq!(edid::edid_active_name(), "1080p240");
    }
    // Legacy bitstream aliases resolve to the unified default.
    for name in ["bitstream", "ac3", "dts"] {
        assert!(
            edid::edid_select(Some(name), None).is_ok(),
            "profile {}",
            name
        );
        assert_eq!(edid::edid_active_name(), "default");
    }
    // Empty / None profile selects the default.
    assert!(edid::edid_select(None, None).is_ok());
    assert!(edid::edid_select(Some(""), None).is_ok());
    assert_eq!(edid::edid_active_name(), "default");

    // Unknown profile rejected.
    assert_eq!(
        edid::edid_select(Some("nonexistent-profile"), None),
        Err(-libc::EINVAL)
    );

    // Something that looks like a file is treated as a custom EDID path.
    assert!(edid::edid_select(Some("/nonexistent/edid.bin"), None).is_err());
    assert!(edid::edid_select(Some("missing.edid"), None).is_err());
}

#[test]
fn test_unified_profiles_are_valid_and_advertise_bitstream() {
    let _g = suite();

    for (profile, canonical) in [
        ("default", "default"),
        ("1440p120", "1440p120"),
        ("1080p240", "1080p240"),
    ] {
        edid::edid_select(Some(profile), None).unwrap();
        assert_eq!(edid::edid_active_name(), canonical);

        let table = edid::edid_data();
        assert!(
            edid::edid_validate(&table).is_ok(),
            "unified {} table must validate",
            profile
        );
        // Every built-in profile advertises AC-3/DTS next to L-PCM.
        assert!(
            edid::edid_advertises_bitstream(),
            "unified {} must advertise compressed audio",
            profile
        );
        // The unified audio block carries the three SADs (LPCM + AC-3 + DTS).
        // Compare against the selected table: identical buffer, no mismatches.
        let mut mismatches = 99u32;
        let mut first = 99u32;
        assert_eq!(
            edid::edid_compare(&table, Some(&mut mismatches), Some(&mut first)),
            0
        );
        assert_eq!(mismatches, 0);
    }
}

#[test]
fn test_edid_compare_detects_mismatch() {
    let _g = suite();
    edid::edid_select(Some("default"), None).unwrap();
    let table = edid::edid_data();

    let mut corrupted = table;
    corrupted[10] ^= 0x01;
    let mut mismatches = 0u32;
    let mut first = 0u32;
    assert_eq!(
        edid::edid_compare(&corrupted, Some(&mut mismatches), Some(&mut first)),
        -libc::EIO
    );
    assert_eq!(mismatches, 1);
    assert_eq!(first, 10);

    // Checksum bytes are excluded from comparison (IT6805 generates them).
    let mut checksum_only = table;
    checksum_only[127] ^= 0xff;
    checksum_only[255] ^= 0xff;
    assert_eq!(edid::edid_compare(&checksum_only, None, None), 0);

    // Bad size rejected.
    assert_eq!(edid::edid_compare(&table[..255], None, None), -libc::EINVAL);
}

#[test]
fn test_raw_custom_keeps_file_bit_exact() {
    let _g = suite();
    let mut edid = [0u8; edid::GC573_EDID_SIZE];
    build_valid_edid(&mut edid);
    let path = write_temp_edid(&edid[..]);

    // Without --raw-edid the loader tries to inject the unified audio block;
    // this minimal EDID has no audio block and no room issues, so the
    // unified block is appended and the result differs from the file.
    edid::edid_set_raw_custom(false);
    edid::edid_select(None, path.to_str()).unwrap();
    let unified = edid::edid_data();
    assert_ne!(unified, edid, "unification should modify the minimal EDID");
    assert!(edid::edid_validate(&unified).is_ok());
    assert!(edid::edid_advertises_bitstream());

    // With raw custom the file is loaded bit-exact.
    edid::edid_set_raw_custom(true);
    edid::edid_select(None, path.to_str()).unwrap();
    assert_eq!(edid::edid_data(), edid, "raw custom must be bit-exact");
    assert!(
        !edid::edid_advertises_bitstream(),
        "minimal EDID has no compressed audio SADs"
    );
    edid::edid_set_raw_custom(false);

    let _ = std::fs::remove_file(&path);
}
