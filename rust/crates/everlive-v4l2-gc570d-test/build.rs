fn main() {
    // Mirror the C tests/Makefile test DSO rule: -Bsymbolic + RELRO/NOW but
    // NO -fvisibility=hidden and NO ABI version script, so the full
    // interposer surface (including readdir/readdir64) is exported, exactly
    // like the C test_gc573-v4l2.so / test_gc570d-v4l2.so /
    // test_hwsuhd-v4l2.so the C preload matrix runs against.
    println!("cargo:rustc-link-arg=-Wl,-Bsymbolic");
    println!("cargo:rustc-link-arg=-Wl,-z,relro,-z,now");
}
