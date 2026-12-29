// SPDX-License-Identifier: GPL-2.0-only
//! Build script for everlive-gc570d.
//!
//! Generates the 3000-nit HDR-to-SDR lookup table from the C driver's
//! data file (`tools/opengc570d-userd/data/gc570d_hdr_lut_3000.inc`) so the
//! Rust port consumes the exact same 512 words as `gc570d-hw.c` instead of
//! a re-typed copy.

use std::env;
use std::fs;
use std::path::Path;

fn main() {
    let manifest_dir = env::var("CARGO_MANIFEST_DIR").unwrap();
    let inc = Path::new(&manifest_dir)
        .join("../../../tools/opengc570d-userd/data/gc570d_hdr_lut_3000.inc");
    println!("cargo:rerun-if-changed={}", inc.display());

    let src = fs::read_to_string(&inc).unwrap_or_else(|e| {
        panic!("cannot read {}: {}", inc.display(), e);
    });

    // Extract every 0x... hex word from the initializer.
    let mut words: Vec<u32> = Vec::new();
    let bytes = src.as_bytes();
    let mut i = 0;
    while i + 1 < bytes.len() {
        if bytes[i] == b'0' && (bytes[i + 1] == b'x' || bytes[i + 1] == b'X') {
            let start = i + 2;
            let mut end = start;
            while end < bytes.len() && bytes[end].is_ascii_hexdigit() {
                end += 1;
            }
            if end > start {
                let hex = &src[start..end];
                if let Ok(v) = u32::from_str_radix(hex, 16) {
                    words.push(v);
                }
                i = end;
                continue;
            }
        }
        i += 1;
    }

    assert_eq!(
        words.len(),
        512,
        "gc570d_hdr_lut_3000.inc must contain exactly 512 words, found {}",
        words.len()
    );

    let mut out = String::from("pub const GC570D_HDR_LUT_3000: [u32; 512] = [\n");
    for chunk in words.chunks(8) {
        out.push_str("    ");
        for w in chunk {
            out.push_str(&format!("0x{:08x}, ", w));
        }
        out.push('\n');
    }
    out.push_str("];\n");

    let out_dir = env::var("OUT_DIR").unwrap();
    fs::write(Path::new(&out_dir).join("hdr_lut.rs"), out).unwrap();
}
