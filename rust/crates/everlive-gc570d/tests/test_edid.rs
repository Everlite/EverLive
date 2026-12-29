// SPDX-License-Identifier: GPL-2.0-only
//! Port of `tests/test_edid.c` — unit tests for GC570D IT68051 EDID
//! bit-for-bit integrity, dynamic 1440p60 bridge EDID generation, and
//! CTA-861 block merging. Every C `check()` becomes an assertion carrying
//! the same test name; expected values are verbatim from the C suite.

use everlive_gc570d::receiver::GC570D_IT68051_EDID;
use everlive_gc570d::splitter::{build_bridge_edid, edid_validate, merge_cta_data_blocks};

/// C `calc_checksum`: sum of one 128-byte block mod 256.
fn calc_checksum(block: &[u8]) -> u8 {
    block.iter().fold(0u8, |a, &b| a.wrapping_add(b))
}

#[test]
fn it68051_edid_bit_for_bit() {
    // 1. Header
    let edid_header: [u8; 8] = [0x00, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x00];
    assert!(
        GC570D_IT68051_EDID[..8] == edid_header,
        "EDID Header 00FFFFFFFFFFFF00"
    );

    // 2. Manufacturer ID "AVT" (0x06, 0xd8), product code (0x50, 0x00)
    assert!(
        GC570D_IT68051_EDID[8] == 0x06 && GC570D_IT68051_EDID[9] == 0xd8,
        "Manufacturer ID matches AVT (06D8h)"
    );
    assert!(
        GC570D_IT68051_EDID[10] == 0x50 && GC570D_IT68051_EDID[11] == 0x00,
        "Product ID matches GC570D (0050h)"
    );

    // 3. Block 0 checksum: byte 127 must be 0x9a, sum mod 256 == 0
    assert!(
        GC570D_IT68051_EDID[127] == 0x9a,
        "Block 0 Checksum byte is 0x9a"
    );
    assert!(
        calc_checksum(&GC570D_IT68051_EDID[..128]) == 0,
        "Block 0 sum mod 256 == 0"
    );

    // 4. Block 1 tag and revision
    assert!(
        GC570D_IT68051_EDID[128] == 0x02,
        "Block 1 Tag is 0x02 (CTA-861)"
    );
    assert!(GC570D_IT68051_EDID[129] == 0x03, "Block 1 Revision is 0x03");

    // 5. Block 1 checksum: byte 255 must be 0x81, sum mod 256 == 0
    assert!(
        GC570D_IT68051_EDID[255] == 0x81,
        "Block 1 Checksum byte is 0x81 (Upstream OpenGC570D match)"
    );
    assert!(
        calc_checksum(&GC570D_IT68051_EDID[128..]) == 0,
        "Block 1 sum mod 256 == 0"
    );

    // 6. Fourth DTD is 1080p144 (starts with 0xfc, 0x7e, 0x80)
    assert!(
        GC570D_IT68051_EDID[237] == 0xfc
            && GC570D_IT68051_EDID[238] == 0x7e
            && GC570D_IT68051_EDID[239] == 0x80,
        "Fourth DTD is original 1080p144 (fc7e80h)"
    );
}

#[test]
fn bridge_edid_generation() {
    let mut bridge_edid = [0u8; 256];
    build_bridge_edid(&mut bridge_edid);

    // 1. Block 0 must be 100% bit-for-bit identical to gc570d_it68051_edid
    assert!(
        bridge_edid[..128] == GC570D_IT68051_EDID[..128],
        "Bridge EDID Block 0 unchanged"
    );

    // 2. Block 1 bytes 0..108 must be 100% identical
    assert!(
        bridge_edid[128..128 + 109] == GC570D_IT68051_EDID[128..128 + 109],
        "Bridge EDID CTA data blocks & DTDs 1-3 unchanged"
    );

    // 3. Fourth DTD (offset 237) replaced with 1440p60 (241.5 MHz = 0x5e56)
    let exp_1440p60: [u8; 18] = [
        0x56, 0x5e, 0x00, 0xa0, 0xa0, 0xa0, 0x29, 0x50, 0x30, 0x20, 0x35, 0x00, 0x55, 0x50, 0x21,
        0x00, 0x00, 0x18,
    ];
    assert!(
        bridge_edid[237..237 + 18] == exp_1440p60,
        "Fourth DTD correctly replaced with 1440p60 CVT-RB"
    );

    // 4. Recalculated checksum must be 0x88 and sum mod 256 == 0
    assert!(
        bridge_edid[255] == 0x88,
        "Bridge EDID Block 1 checksum is 0x88"
    );
    assert!(
        calc_checksum(&bridge_edid[128..]) == 0,
        "Bridge EDID Block 1 sum mod 256 == 0"
    );
}

#[test]
fn edid_validation_negatives() {
    // The bundled image is a valid two-block EDID.
    assert_eq!(
        edid_validate(Some(&GC570D_IT68051_EDID)),
        2,
        "Bundled GC570D EDID validates as two blocks"
    );

    assert_eq!(edid_validate(None), -libc::EINVAL, "NULL EDID rejected");
    assert_eq!(
        edid_validate(Some(&GC570D_IT68051_EDID[..127])),
        -libc::EINVAL,
        "Truncated base block rejected"
    );
    assert_eq!(
        edid_validate(Some(&GC570D_IT68051_EDID[..128])),
        -libc::EINVAL,
        "Missing advertised extension block rejected"
    );

    // Bad base-block checksum.
    let mut broken = [0u8; 512];
    broken[..256].copy_from_slice(&GC570D_IT68051_EDID);
    broken[64] ^= 0xff;
    assert_eq!(
        edid_validate(Some(&broken[..256])),
        -libc::EILSEQ,
        "Bad base-block checksum rejected"
    );

    // Bad base-block header.
    broken[..256].copy_from_slice(&GC570D_IT68051_EDID);
    broken[0] = 0x12;
    assert_eq!(
        edid_validate(Some(&broken[..256])),
        -libc::EILSEQ,
        "Bad base-block header rejected"
    );

    // Bad extension-block checksum.
    broken[..256].copy_from_slice(&GC570D_IT68051_EDID);
    broken[128 + 32] ^= 0xff;
    assert_eq!(
        edid_validate(Some(&broken[..256])),
        -libc::EILSEQ,
        "Bad extension-block checksum rejected"
    );

    // Oversized extension count must clamp to four blocks, not wrap.
    broken[..256].copy_from_slice(&GC570D_IT68051_EDID);
    broken[0x7e] = 0xff;
    broken[127] = 0;
    let sum = calc_checksum(&broken[..128]);
    broken[127] = 0u8.wrapping_sub(sum);
    assert_eq!(
        edid_validate(Some(&broken[..256])),
        -libc::EINVAL,
        "Oversized extension count is bounded and rejected when short"
    );

    // Four complete, checksum-correct blocks pass with count 0x03.
    let mut edid = [0u8; 512];
    edid[..256].copy_from_slice(&GC570D_IT68051_EDID);
    edid[256..384].copy_from_slice(&GC570D_IT68051_EDID[128..256]);
    edid[384..512].copy_from_slice(&GC570D_IT68051_EDID[128..256]);
    edid[0x7e] = 3;
    for block in 0..4usize {
        edid[block * 128 + 127] = 0;
        let sum = calc_checksum(&edid[block * 128..block * 128 + 128]);
        edid[block * 128 + 127] = 0u8.wrapping_sub(sum);
    }
    assert_eq!(
        edid_validate(Some(&edid)),
        4,
        "Four complete extension blocks accepted"
    );
}

/// Base destination CTA block: 1 video data block (4 bytes), d=8.
fn base_dst() -> [u8; 128] {
    let mut dst = [0u8; 128];
    dst[0] = 0x02; // CTA extension tag
    dst[1] = 0x03; // Revision
    dst[2] = 0x08; // Offset to DTDs = 8
    dst[3] = 0x00; // Flags
    dst[4] = 0x43; // Video Data Block: tag 2, len 3
    dst[5] = 0x10; // 1080p60
    dst[6] = 0x1f; // 1080p50
    dst[7] = 0x04; // 720p60
    dst
}

/// Base source CTA block: HDR Static Metadata (tag 7, ext 6, len 3).
fn base_src() -> [u8; 128] {
    let mut src = [0u8; 128];
    src[0] = 0x02;
    src[1] = 0x03;
    src[2] = 0x08;
    src[3] = 0x00;
    src[4] = 0xe3; // Tag 7, len 3
    src[5] = 0x06; // Extended tag 6: HDR Static Metadata
    src[6] = 0x05; // EOTF: Traditional SDR + SMPTE ST 2084 (HDR10)
    src[7] = 0x01; // Static Metadata Descriptor type 1
    src
}

#[test]
fn cta_block_merging() {
    let mut dst_cta = base_dst();
    let src_cta = base_src();

    merge_cta_data_blocks(&mut dst_cta, &src_cta);

    // After merge, dst_cta[2] should have expanded by 4 bytes (8 + 4 = 12)
    assert_eq!(dst_cta[2], 12, "Destination DTD offset updated to 12");
    assert!(
        dst_cta[8] == 0xe3 && dst_cta[9] == 0x06 && dst_cta[10] == 0x05,
        "HDR Static Metadata block successfully merged into destination"
    );
}

#[test]
fn cta_block_merging_malformed() {
    // Destination DTD offset below the mandatory 4-byte header.
    let mut dst = base_dst();
    let src = base_src();
    dst[2] = 0x03;
    let expected = dst;
    merge_cta_data_blocks(&mut dst, &src);
    assert!(
        dst == expected && dst[2] == 0x03,
        "Merge ignores dest DTD offset < 4"
    );

    // Source DTD offset outside the 128-byte block.
    let mut dst = base_dst();
    let mut src = base_src();
    src[2] = 0x80;
    merge_cta_data_blocks(&mut dst, &src);
    assert!(dst == base_dst(), "Merge ignores source DTD offset > 127");

    // Source data block claims more bytes than the collection holds.
    let mut dst = base_dst();
    let mut src = base_src();
    src[4] = 0x47; // tag 2, length 7 -> 8 bytes from offset 4
    merge_cta_data_blocks(&mut dst, &src);
    assert!(dst == base_dst(), "Merge stops on overflowing source block");

    // No room left in the destination for another block.
    let mut dst = base_dst();
    let src = base_src();
    dst[2] = 126;
    dst[126] = 0;
    dst[127] = 0;
    merge_cta_data_blocks(&mut dst, &src);
    assert!(
        dst[2] == 126 && dst[126] == 0 && dst[127] == 0,
        "Merge refuses to overflow the dest block"
    );

    // Source with no data blocks (DTD offset 4) must be a no-op.
    let mut dst = base_dst();
    let mut src = base_src();
    src[2] = 0x04;
    merge_cta_data_blocks(&mut dst, &src);
    assert!(
        dst == base_dst(),
        "Merge ignores a source with no data blocks"
    );
}
