// SPDX-License-Identifier: GPL-2.0-only
//! Port of `tests/run_v4l2_preload.sh`: runs `everlive-v4l2-preload-helper`
//! (the Rust port of `tests/test_v4l2_preload.c`) under `LD_PRELOAD` with
//! the Rust per-card cdylibs, replicating the full C test matrix.
//!
//! Like the C script — which runs against the *test* DSOs built by
//! `tests/Makefile` (`test_gc573-v4l2.so` etc., no -fvisibility=hidden, so
//! they also export readdir/readdir64) — the matrix here runs against the
//! `everlive-v4l2-*-test` cdylibs. The production cdylibs
//! (`everlive-v4l2-gc573` etc.) restrict their export surface to the
//! project's ABI contract via a linker version script and are validated by
//! [`production_dso_abi_and_hardening`] (a port of `tools/check_abi.py`).
//!
//! `cargo test` does not build cdylib artifacts, so each test first runs
//! `cargo build -p <cdylib crates>` (profile-matched) on demand; cargo
//! no-ops when everything is fresh. All cases are serialised through a
//! mutex because several of them share the same /dev/shm store names,
//! exactly like the sequential C shell script.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Mutex;

/// Serialises the matrix (shared /dev/shm names between cases).
static SERIAL: Mutex<()> = Mutex::new(());

fn serial() -> std::sync::MutexGuard<'static, ()> {
    SERIAL.lock().unwrap_or_else(|e| e.into_inner())
}

/// `<repo>/rust` (the Cargo workspace root).
fn workspace_root() -> PathBuf {
    // CARGO_MANIFEST_DIR = <rust>/crates/everlive-v4l2-preload-tests
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("crate lives at <rust>/crates/<name>")
        .to_path_buf()
}

/// Repository root (parent of the `rust/` workspace).
fn repo_root() -> PathBuf {
    workspace_root()
        .parent()
        .expect("rust/ lives at the repo root")
        .to_path_buf()
}

fn profile_dir() -> &'static str {
    if cfg!(debug_assertions) {
        "debug"
    } else {
        "release"
    }
}

/// Build the per-card cdylibs in the profile matching this test binary.
fn ensure_cdylibs_built() {
    let mut cmd = Command::new(env!("CARGO"));
    cmd.current_dir(workspace_root())
        .arg("build")
        .arg("-p")
        .arg("everlive-v4l2-gc573")
        .arg("-p")
        .arg("everlive-v4l2-gc570d")
        .arg("-p")
        .arg("everlive-v4l2-hwsuhd")
        .arg("-p")
        .arg("everlive-v4l2-cam")
        .arg("-p")
        .arg("everlive-v4l2-gc573-test")
        .arg("-p")
        .arg("everlive-v4l2-gc570d-test")
        .arg("-p")
        .arg("everlive-v4l2-hwsuhd-test");
    if !cfg!(debug_assertions) {
        cmd.arg("--release");
    }
    let status = cmd.status().expect("failed to spawn cargo build");
    assert!(status.success(), "cargo build of the cdylibs failed");
}

fn dso(name: &str) -> PathBuf {
    workspace_root()
        .join("target")
        .join(profile_dir())
        .join(name)
}

fn helper_bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_everlive-v4l2-preload-helper"))
}

/// One `run_preload` invocation from the C script:
/// `timeout 20 env LD_PRELOAD=<chain> EVERLIVE_V4L2_TARGET=<helper> <bin> <args>`
fn run_preload(chain: &[&str], extra_env: &[(&str, &str)], args: &[&str]) {
    let _guard = serial();
    ensure_cdylibs_built();

    let preload = chain
        .iter()
        .map(|name| dso(name).to_str().expect("UTF-8 path").to_string())
        .collect::<Vec<_>>()
        .join(":");

    let mut cmd = Command::new("timeout");
    cmd.arg("20")
        .arg("env")
        .arg(format!("LD_PRELOAD={}", preload))
        .arg("EVERLIVE_V4L2_TARGET=everlive-v4l2-preload-helper");
    for (k, v) in extra_env {
        cmd.arg(format!("{}={}", k, v));
    }
    cmd.arg(helper_bin()).args(args);

    let output = cmd.output().expect("failed to spawn the helper");
    assert!(
        output.status.success(),
        "preload case failed: chain={:?} args={:?} status={:?}\n--- stdout ---\n{}\n--- stderr ---\n{}",
        chain,
        args,
        output.status.code(),
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

// Test-build DSOs (full interposer exports, like the C test DSOs).
const GC573: &str = "libtest_gc573_v4l2.so";
const GC570D: &str = "libtest_gc570d_v4l2.so";
const HWSUHD: &str = "libtest_hwsuhd_v4l2.so";

#[test]
fn preload_init_gc573() {
    run_preload(&[GC573], &[], &["init"]);
}

#[test]
fn preload_dirent_gc570d() {
    run_preload(&[GC570D], &[], &["dirent"]);
}

#[test]
fn preload_dup_gc573() {
    run_preload(&[GC573], &[], &["dup"]);
}

#[test]
fn preload_coload_gc573_first() {
    run_preload(&[GC573, GC570D], &[], &["coload", "gc573"]);
}

#[test]
fn preload_coload_gc570d_first() {
    run_preload(&[GC570D, GC573], &[], &["coload", "gc573"]);
}

#[test]
fn preload_coload_hwsuhd_first() {
    run_preload(&[HWSUHD, GC570D], &[], &["coload", "hwsuhd"]);
}

#[test]
fn preload_coload_hwsuhd_second() {
    run_preload(&[GC570D, HWSUHD], &[], &["coload", "hwsuhd"]);
}

#[test]
fn preload_framestore_gc573() {
    run_preload(&[GC573], &[], &["framestore", "gc573"]);
}

#[test]
fn preload_framestore_gc570d() {
    run_preload(&[GC570D], &[], &["framestore", "gc570d"]);
}

#[test]
fn preload_framestore_hwsuhd() {
    run_preload(&[HWSUHD], &[], &["framestore", "hwsuhd"]);
}

#[test]
fn preload_framestore_pair_gc573_first() {
    run_preload(&[GC573, GC570D], &[], &["framestore", "gc573:gc570d"]);
}

#[test]
fn preload_framestore_pair_gc570d_first() {
    run_preload(&[GC570D, GC573], &[], &["framestore", "gc573:gc570d"]);
}

#[test]
fn preload_framestore_pair_hwsuhd_first() {
    run_preload(&[HWSUHD, GC570D], &[], &["framestore", "gc570d:hwsuhd"]);
}

#[test]
fn preload_framestore_pair_hwsuhd_second() {
    run_preload(&[GC570D, HWSUHD], &[], &["framestore", "gc570d:hwsuhd"]);
}

#[test]
fn preload_framestore_isolated_shm_gc573_gc570d() {
    run_preload(
        &[GC573, GC570D],
        &[
            ("EVERLIVE_SHM_GC570D", "/gc570d-0b-00-0_v4l2_shm"),
            ("EVERLIVE_SHM_GC573", "/gc573-0a-00-0_v4l2_shm"),
        ],
        &["framestore", "gc573:gc570d"],
    );
}

#[test]
fn preload_framestore_isolated_shm_hwsuhd_gc570d() {
    run_preload(
        &[HWSUHD, GC570D],
        &[
            ("EVERLIVE_SHM_GC570D", "/gc570d-0b-00-0_v4l2_shm"),
            ("EVERLIVE_SHM_HWSUHD", "/hwsuhd-0c-00-0_v4l2_shm"),
        ],
        &["framestore", "gc570d:hwsuhd"],
    );
}

// ---------------------------------------------------------------------------
// Production DSO ABI + hardening conformance (port of tools/check_abi.py)
// ---------------------------------------------------------------------------

fn exported_symbols(path: &Path) -> BTreeSet<String> {
    let out = Command::new("nm")
        .arg("-D")
        .arg("--defined-only")
        .arg(path)
        .output()
        .expect("spawn nm");
    assert!(out.status.success(), "nm failed on {}", path.display());
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|l| l.split_whitespace().last())
        .map(str::to_string)
        .collect()
}

/// Port of `tools/check_abi.py` for the four production shim DSOs: the
/// export surface must equal `tools/libeverlive-core/abi/v4l2_shim.syms`
/// exactly (no missing, no unexpected symbols) and the ELF hardening
/// (GNU_RELRO + BIND_NOW) must be present.
#[test]
fn production_dso_abi_and_hardening() {
    let _guard = serial();
    ensure_cdylibs_built();

    let syms_path = repo_root().join("tools/libeverlive-core/abi/v4l2_shim.syms");
    let expected: BTreeSet<String> = std::fs::read_to_string(&syms_path)
        .expect("read v4l2_shim.syms")
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .map(str::to_string)
        .collect();
    assert_eq!(expected.len(), 48, "unexpected ABI contract size");

    for name in [
        "libgc573_v4l2.so",
        "libgc570d_v4l2.so",
        "libhwsuhd_v4l2.so",
        "libeverlive_cam_v4l2.so",
    ] {
        let path = dso(name);
        assert!(path.exists(), "missing build artifact: {}", path.display());

        let actual = exported_symbols(&path);
        let missing: Vec<_> = expected.difference(&actual).collect();
        let extra: Vec<_> = actual.difference(&expected).collect();
        assert!(
            missing.is_empty() && extra.is_empty(),
            "{}: ABI symbol mismatch\n  missing: {:?}\n  unexpected: {:?}",
            name,
            missing,
            extra
        );

        let ph = Command::new("readelf")
            .arg("-lW")
            .arg(&path)
            .output()
            .expect("spawn readelf");
        assert!(
            String::from_utf8_lossy(&ph.stdout).contains("GNU_RELRO"),
            "{}: missing GNU_RELRO segment",
            name
        );

        let dyn_ = Command::new("readelf")
            .arg("-d")
            .arg(&path)
            .output()
            .expect("spawn readelf");
        let dyn_text = String::from_utf8_lossy(&dyn_.stdout);
        assert!(
            dyn_text.contains("BIND_NOW") || dyn_text.contains("NOW"),
            "{}: missing BIND_NOW (-Wl,-z,now)",
            name
        );
    }
}
