// SPDX-License-Identifier: GPL-2.0-only
//! Build script: bakes the engine version and build id into the binaries,
//! mirroring the C Makefiles:
//!   - engine version: repo-root VERSION file (tools/opengc573-userd/Makefile:
//!     `tr -d '[:space:]' < ../../VERSION || echo 2.2.0`)
//!   - build id: `git rev-parse --short=7 HEAD`, falling back to "release"
//!     (tools/libeverlive-core/Makefile EVERLIVE_BUILD).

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
}
