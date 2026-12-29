// SPDX-License-Identifier: GPL-2.0-only
//! Tests for the shared `compat` module (port of everlive_compat.h) and the
//! `Bar0` MMIO abstraction. MMIO tests run against anonymous private mappings
//! standing in for a BAR0 — no hardware required.

use everlive_core::compat::{bit, genmask, Bar0};

/// GENMASK values verified against the C macro with gcc (see /tmp/gm.c).
#[test]
fn test_bit_and_genmask() {
    assert_eq!(bit(0), 1);
    assert_eq!(bit(3), 8);
    assert_eq!(bit(31), 0x8000_0000);
    assert_eq!(bit(63), 0x8000_0000_0000_0000);

    assert_eq!(genmask(3, 0), 0xf);
    assert_eq!(genmask(7, 4), 0xf0);
    assert_eq!(genmask(15, 8), 0xff00);
    assert_eq!(genmask(31, 16), 0xffff_0000);
    assert_eq!(genmask(63, 0), 0xffff_ffff_ffff_ffff);
}

/// Map `len` bytes of anonymous memory to stand in for a BAR0 mapping.
///
/// # SAFETY
/// The returned pointer is a valid anonymous mapping of `len` bytes; the
/// caller must munmap it when done (handled by the helper below).
fn fake_bar(len: usize) -> (*mut u8, Bar0) {
    // SAFETY: anonymous mmap with valid arguments; checked for MAP_FAILED.
    let ptr = unsafe {
        libc::mmap(
            std::ptr::null_mut(),
            len,
            libc::PROT_READ | libc::PROT_WRITE,
            libc::MAP_PRIVATE | libc::MAP_ANONYMOUS,
            -1,
            0,
        )
    };
    assert_ne!(ptr, libc::MAP_FAILED, "fake BAR mmap failed");
    // SAFETY: ptr..ptr+len is the live anonymous mapping created above.
    let bar0 = unsafe { Bar0::from_raw(ptr as *mut u8, len) }.expect("non-null fake BAR");
    (ptr as *mut u8, bar0)
}

/// # SAFETY
/// `ptr`/`len` must come from `fake_bar` and not be unmapped yet.
unsafe fn free_bar(ptr: *mut u8, len: usize) {
    // SAFETY: Caller contract; munmap of our own anonymous mapping.
    unsafe {
        libc::munmap(ptr as *mut libc::c_void, len);
    }
}

#[test]
fn test_bar0_read_write_roundtrip() {
    let len = 4096;
    let (ptr, bar0) = fake_bar(len);

    bar0.writel(0x40, 0xdead_beef);
    assert_eq!(bar0.readl(0x40), 0xdead_beef);

    bar0.writew(0x44, 0x1234);
    assert_eq!(bar0.readw(0x44), 0x1234);
    // Little-endian byte order within the dword.
    assert_eq!(bar0.readb(0x44), 0x34);
    assert_eq!(bar0.readb(0x45), 0x12);

    bar0.writeb(0x48, 0xab);
    assert_eq!(bar0.readb(0x48), 0xab);

    // SAFETY: ptr/len from fake_bar, still mapped.
    unsafe { free_bar(ptr, len) };
}

#[test]
fn test_bar0_from_raw_rejects_null_and_zero_len() {
    // SAFETY: null pointer is explicitly rejected by from_raw.
    assert!(unsafe { Bar0::from_raw(std::ptr::null_mut(), 4096) }.is_none());
    let mut byte: u8 = 0;
    // SAFETY: valid pointer but zero length is rejected.
    assert!(unsafe { Bar0::from_raw(&mut byte as *mut u8, 0) }.is_none());
}

#[test]
#[should_panic(expected = "outside BAR0 mapping")]
fn test_bar0_out_of_bounds_panics() {
    let len = 4096;
    let (ptr, bar0) = fake_bar(len);
    // Offset 4092 + width 4 fits; 4093 does not.
    bar0.writel(4092, 1);
    bar0.readl(4093);
    // SAFETY: ptr/len from fake_bar, still mapped (unwind skips this).
    unsafe { free_bar(ptr, len) };
}

#[test]
fn test_bar0_last_valid_offset() {
    let len = 4096;
    let (ptr, bar0) = fake_bar(len);
    bar0.writel(4092, 0xa5a5_5a5a);
    assert_eq!(bar0.readl(4092), 0xa5a5_5a5a);
    // SAFETY: ptr/len from fake_bar, still mapped.
    unsafe { free_bar(ptr, len) };
}
