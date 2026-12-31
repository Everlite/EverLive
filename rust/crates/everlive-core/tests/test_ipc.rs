// SPDX-License-Identifier: GPL-2.0-only
//! Port of tests/test_ipc.c — runtime directory, peer credential and lock-file tests.

use everlive_core::ipc::*;
use std::path::Path;
use std::sync::Mutex;

/// Serializes tests that manipulate process-wide environment variables.
static ENV_LOCK: Mutex<()> = Mutex::new(());

fn buf_to_string(buf: &[u8]) -> String {
    let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
    String::from_utf8_lossy(&buf[..end]).into_owned()
}

fn make_temp_dir() -> String {
    let dir = format!(
        "/tmp/everlive-ipc-rust-test-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    );
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir(&dir).unwrap();
    // Set mode 0700.
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).unwrap();
    dir
}

#[test]
fn test_private_dir_and_socket_path() {
    let _guard = ENV_LOCK.lock().unwrap();
    let dir = make_temp_dir();
    std::env::set_var("XDG_RUNTIME_DIR", &dir);

    let mut path = [0u8; IPC_PATH_MAX];
    assert_eq!(ipc_runtime_dir(&mut path), 0);
    assert_eq!(buf_to_string(&path), dir);

    assert_eq!(ipc_prepare_runtime_dir(&mut path), 0);
    assert_eq!(ipc_prepare_socket_path(&mut path, None), 0);
    assert!(buf_to_string(&path).contains("/everlive.sock"));

    // Permissive directory is rejected.
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(ipc_runtime_dir(&mut path), -libc::EACCES);
    assert_eq!(ipc_prepare_runtime_dir(&mut path), -libc::EACCES);

    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).unwrap();
    assert_eq!(ipc_runtime_dir(&mut path), 0);

    std::env::remove_var("XDG_RUNTIME_DIR");
    let _ = std::fs::remove_dir(&dir);
}

#[test]
fn test_symlink_rejected() {
    let _guard = ENV_LOCK.lock().unwrap();
    let target = make_temp_dir();
    let link = format!(
        "/tmp/everlive-ipc-rust-link-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    );
    let _ = std::fs::remove_file(&link);
    std::os::unix::fs::symlink(&target, &link).unwrap();

    std::env::set_var("XDG_RUNTIME_DIR", &link);
    let mut path = [0u8; IPC_PATH_MAX];
    assert_eq!(ipc_runtime_dir(&mut path), -libc::ELOOP);
    assert_eq!(ipc_prepare_runtime_dir(&mut path), -libc::ELOOP);

    std::env::remove_var("XDG_RUNTIME_DIR");
    let _ = std::fs::remove_file(&link);
    let _ = std::fs::remove_dir(&target);
}

#[test]
fn test_non_dir_rejected() {
    let _guard = ENV_LOCK.lock().unwrap();
    let file = format!(
        "/tmp/everlive-ipc-rust-file-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    );
    let _ = std::fs::remove_file(&file);
    std::fs::write(&file, "x").unwrap();

    std::env::set_var("XDG_RUNTIME_DIR", &file);
    let mut path = [0u8; IPC_PATH_MAX];
    assert_eq!(ipc_runtime_dir(&mut path), -libc::ENOTDIR);

    std::env::remove_var("XDG_RUNTIME_DIR");
    let _ = std::fs::remove_file(&file);
}

#[test]
fn test_subdir_create_and_validate() {
    let _guard = ENV_LOCK.lock().unwrap();
    let dir = make_temp_dir();
    std::env::set_var("XDG_RUNTIME_DIR", &dir);

    let mut sub = [0u8; IPC_PATH_MAX];
    assert_eq!(ipc_prepare_runtime_subdir("gc570d", &mut sub), 0);
    let sub_path = buf_to_string(&sub);
    assert!(sub_path.contains("/gc570d"));
    assert!(Path::new(&sub_path).is_dir());

    // Permissive subdir is rejected.
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&sub_path, std::fs::Permissions::from_mode(0o777)).unwrap();
    assert_eq!(
        ipc_prepare_runtime_subdir("gc570d", &mut sub),
        -libc::EACCES
    );

    std::fs::set_permissions(&sub_path, std::fs::Permissions::from_mode(0o700)).unwrap();
    assert_eq!(ipc_prepare_runtime_subdir("gc570d", &mut sub), 0);

    std::env::remove_var("XDG_RUNTIME_DIR");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn test_debug_control_env() {
    let _guard = ENV_LOCK.lock().unwrap();
    std::env::remove_var("EVERLIVE_DEBUG_CONTROL");
    assert!(!ipc_debug_control_enabled());
    std::env::set_var("EVERLIVE_DEBUG_CONTROL", "0");
    assert!(!ipc_debug_control_enabled());
    std::env::set_var("EVERLIVE_DEBUG_CONTROL", "1");
    assert!(ipc_debug_control_enabled());
    std::env::remove_var("EVERLIVE_DEBUG_CONTROL");
}

#[test]
fn test_peer_identity() {
    use std::os::unix::net::UnixStream;
    let (a, _b) = UnixStream::pair().unwrap();
    use std::os::unix::io::AsRawFd;
    let (uid, pid) = ipc_peer_identity(a.as_raw_fd()).unwrap();
    assert_eq!(uid, unsafe { libc::getuid() });
    assert_eq!(pid, std::process::id() as i32);
}

#[test]
fn test_socket_lock() {
    let dir = make_temp_dir();
    let socket_path = format!("{}/everlive.sock", dir);

    let lock_fd = ipc_acquire_socket_lock(&socket_path).unwrap();
    assert!(lock_fd >= 0);

    // Second lock attempt fails with EADDRINUSE.
    assert_eq!(
        ipc_acquire_socket_lock(&socket_path),
        Err(-libc::EADDRINUSE)
    );

    // SAFETY: lock_fd is valid and owned by this test.
    unsafe {
        libc::close(lock_fd);
    }
    let _ = std::fs::remove_file(format!("{}.lock", socket_path));
    let _ = std::fs::remove_dir(&dir);
}

#[test]
fn test_error_message() {
    let mut msg = [0u8; 512];
    assert_eq!(
        ipc_describe_error(-libc::EACCES, "/tmp/example", &mut msg),
        0
    );
    let s = buf_to_string(&msg);
    assert!(s.contains("/tmp/example"));
    assert!(s.contains("0700"));
}

#[test]
fn test_is_security_error() {
    assert!(ipc_is_security_error(-libc::EACCES));
    assert!(ipc_is_security_error(-libc::EPERM));
    assert!(ipc_is_security_error(-libc::ELOOP));
    assert!(ipc_is_security_error(-libc::ENOTDIR));
    assert!(ipc_is_security_error(-libc::ENOENT));
    assert!(!ipc_is_security_error(-libc::EINVAL));
    assert!(!ipc_is_security_error(0));
}

#[test]
fn test_card_socket_path() {
    let _guard = ENV_LOCK.lock().unwrap();
    let dir = make_temp_dir();
    std::env::set_var("XDG_RUNTIME_DIR", &dir);

    let mut path_a = [0u8; IPC_PATH_MAX];
    let mut path_b = [0u8; IPC_PATH_MAX];

    // Default socket for gc573.
    assert_eq!(ipc_resolve_card_socket_path("gc573", None, &mut path_a), 0);
    let expected = format!("{}/everlive.sock", dir);
    assert_eq!(buf_to_string(&path_a), expected);

    // Per-BDF socket paths differ.
    assert_eq!(
        ipc_resolve_card_socket_path("gc573", Some("0000:85:00.0"), &mut path_a),
        0
    );
    assert_eq!(
        ipc_resolve_card_socket_path("gc573", Some("0000:06:00.0"), &mut path_b),
        0
    );
    let expected_a = format!("{}/everlive-gc573-85-00-0.sock", dir);
    assert_eq!(buf_to_string(&path_a), expected_a);
    assert_ne!(buf_to_string(&path_a), buf_to_string(&path_b));

    std::env::remove_var("XDG_RUNTIME_DIR");
    let _ = std::fs::remove_dir(&dir);
}

#[test]
fn test_resolve_socket_path_override() {
    let _guard = ENV_LOCK.lock().unwrap();
    let mut path = [0u8; IPC_PATH_MAX];

    // Explicit override wins.
    assert_eq!(
        ipc_resolve_socket_path(&mut path, Some("/my/custom.sock")),
        0
    );
    assert_eq!(buf_to_string(&path), "/my/custom.sock");

    // Env var override.
    std::env::set_var("EVERLIVE_SOCKET", "/env/socket.sock");
    assert_eq!(ipc_resolve_socket_path(&mut path, None), 0);
    assert_eq!(buf_to_string(&path), "/env/socket.sock");
    std::env::remove_var("EVERLIVE_SOCKET");
}

#[test]
fn test_runtime_dir_fallback_without_xdg() {
    let _guard = ENV_LOCK.lock().unwrap();
    let prev = std::env::var_os("XDG_RUNTIME_DIR");
    std::env::remove_var("XDG_RUNTIME_DIR");

    let mut path = [0u8; IPC_PATH_MAX];
    let ret = ipc_runtime_dir(&mut path);
    if let Some(val) = prev {
        std::env::set_var("XDG_RUNTIME_DIR", val);
    }

    assert_eq!(ret, 0);
    let resolved = buf_to_string(&path);
    let euid = current_euid();
    assert!(
        resolved == format!("/run/user/{}", euid) || resolved == format!("/tmp/everlive-{}", euid),
        "unexpected fallback runtime dir: {}",
        resolved
    );
}
