// SPDX-License-Identifier: GPL-2.0-only
//! Version strings — port of `everlive_version.h` / `everlive_version.c`.

pub const EVERLIVE_VERSION_MAJOR: u32 = 0;
pub const EVERLIVE_VERSION_MINOR: u32 = 4;
pub const EVERLIVE_VERSION_PATCH: u32 = 0;
pub const EVERLIVE_VERSION_STRING: &str = "0.4.0";
pub const EVERLIVE_ABI_VERSION: u32 = 0;

pub fn version_string() -> &'static str {
    EVERLIVE_VERSION_STRING
}

pub fn abi_version() -> u32 {
    EVERLIVE_ABI_VERSION
}

/// C `everlive_format_version` (everlive_version.c). The C core version and
/// build id are baked into the core library at its build time; the Rust port
/// passes the build id in from the binary crate's build script (the core
/// version is `EVERLIVE_VERSION_STRING`, matching tools/libeverlive-core's
/// VERSION = 0.4.0). Returns Err(-EINVAL) for empty arguments like C; the
/// C -ENAMETOOLONG case (256-byte buffer) cannot occur with Rust Strings.
pub fn format_version(
    prog_name: &str,
    card_slug: &str,
    engine_version: &str,
    build_id: &str,
) -> Result<String, i32> {
    if prog_name.is_empty() || card_slug.is_empty() || engine_version.is_empty() {
        return Err(-libc::EINVAL);
    }
    Ok(format!(
        "{} {} (card={}, core={}, build={})",
        prog_name, engine_version, card_slug, EVERLIVE_VERSION_STRING, build_id
    ))
}

/// C `everlive_print_version`: print the formatted line, or the C fallback
/// line (with "everlive"/"unknown" substitutions) when formatting fails.
pub fn print_version(prog_name: &str, card_slug: &str, engine_version: &str, build_id: &str) {
    match format_version(prog_name, card_slug, engine_version, build_id) {
        Ok(s) => println!("{}", s),
        Err(_) => println!(
            "{} {} (card={}, core={}, build={})",
            if prog_name.is_empty() {
                "everlive"
            } else {
                prog_name
            },
            if engine_version.is_empty() {
                "unknown"
            } else {
                engine_version
            },
            if card_slug.is_empty() {
                "unknown"
            } else {
                card_slug
            },
            EVERLIVE_VERSION_STRING,
            build_id
        ),
    }
}
