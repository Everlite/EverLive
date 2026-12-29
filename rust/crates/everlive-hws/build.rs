// SPDX-License-Identifier: GPL-2.0-only
//! Build script: bakes the engine versions and build id into the binaries,
//! mirroring the C `tools/openhws-userd/Makefile`:
//!   - EVERLIVE_ENGINE_VERSION: repo-root VERSION file (C EVERLIVE_VERSION:
//!     `tr -d '[:space:]' < ../../VERSION || echo 2.2.0`), reported by
//!     `--version` via everlive_print_version.
//!   - HWS_ENGINE_VERSION: Makefile `VERSION ?= 1.0.0` (C HWS_ENGINE_VERSION),
//!     printed in the startup banner and reported as the IPC protocol
//!     version string. Overridable via the HWS_ENGINE_VERSION environment
//!     variable, like `make VERSION=x.y.z`.
//!   - EVERLIVE_BUILD_ID: `git rev-parse --short=7 HEAD`, falling back to
//!     "release" (tools/libeverlive-core/Makefile EVERLIVE_BUILD).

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

    let hws_version = std::env::var("HWS_ENGINE_VERSION")
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "1.0.0".to_string());
    println!("cargo:rustc-env=HWS_ENGINE_VERSION={}", hws_version);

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
    println!("cargo:rerun-if-env-changed=HWS_ENGINE_VERSION");
}
