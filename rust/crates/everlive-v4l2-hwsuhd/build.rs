fn main() {
    // Mirror the C Makefiles: each preload DSO binds its own descriptor and
    // state (-Bsymbolic) so co-loaded DSOs never resolve each other's
    // symbols, and is linked with full RELRO + immediate binding.
    //
    // The dynamic export surface is controlled at the source level (the
    // `export_shims!` invocation in src/lib.rs): rustc generates its own
    // cdylib version script from the crate's `#[no_mangle]` symbols and
    // lld gives it precedence over user-supplied --version-script link
    // args, so a linker version script cannot be used here. Production
    // crates invoke `export_shims!(&CARD, no_dirent)`, which omits the
    // readdir/readdir64 wrappers so the export surface equals
    // tools/libeverlive-core/abi/v4l2_shim.syms exactly (the set
    // tools/check_abi.py enforces, matching the C production DSOs built
    // with -fvisibility=hidden).
    println!("cargo:rustc-link-arg=-Wl,-Bsymbolic");
    println!("cargo:rustc-link-arg=-Wl,-z,relro,-z,now");
}
