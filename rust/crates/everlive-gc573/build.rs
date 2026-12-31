// SPDX-License-Identifier: GPL-2.0-only
//! Build script:
//! - bakes the engine version and build id into the binaries (mirroring the C Makefiles)
//! - compiles `src/bitstream_ffmpeg_shim.c` against the installed FFmpeg headers so
//!   `everlive-gc573` is portable across FFmpeg 4.4 and FFmpeg 6/7/8/9.

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::process::Command;

fn main() {
    let manifest = std::env::var("CARGO_MANIFEST_DIR").unwrap();
    let root = std::path::Path::new(&manifest)
        .join("..")
        .join("..")
        .join("..");

    let version = std::fs::read_to_string(root.join("VERSION"))
        .map(|s| s.trim().to_string())
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "2.2.0".to_string());
    println!("cargo:rustc-env=EVERLIVE_ENGINE_VERSION={}", version);

    let build_id = Command::new("git")
        .args(["rev-parse", "--short=7", "HEAD"])
        .current_dir(&root)
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "release".to_string());
    println!("cargo:rustc-env=EVERLIVE_BUILD_ID={}", build_id);

    println!("cargo:rerun-if-changed={}", root.join("VERSION").display());
    println!("cargo:rerun-if-changed=src/bitstream_ffmpeg_shim.c");

    let mut include_paths: BTreeSet<PathBuf> = BTreeSet::new();
    let mut probed_all = true;
    for lib in ["libavcodec", "libavutil", "libswresample"] {
        match pkg_config::Config::new().cargo_metadata(true).probe(lib) {
            Ok(info) => {
                for p in info.include_paths {
                    include_paths.insert(p);
                }
            }
            Err(_) => {
                probed_all = false;
            }
        }
    }
    if !probed_all {
        println!("cargo:rustc-link-lib=avcodec");
        println!("cargo:rustc-link-lib=avutil");
        println!("cargo:rustc-link-lib=swresample");
    }

    let mut build = cc::Build::new();
    build.file("src/bitstream_ffmpeg_shim.c").warnings(true);
    for inc in &include_paths {
        build.include(inc);
    }
    build.compile("everlive_gc573_ffmpeg_shim");
}
