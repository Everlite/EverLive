// SPDX-License-Identifier: GPL-2.0-only
//! Shared control-socket path resolution for EverLive.
//!
//! Port of `everlive_ipc.c`. Runtime directories are private security
//! boundaries: an existing directory must be a real directory (not a
//! symlink), owned by geteuid(), with mode 0700.

use std::ffi::CString;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;

pub const IPC_SOCKET_NAME: &str = "everlive.sock";
pub const IPC_PATH_MAX: usize = 108; // sizeof sun_path

fn geteuid() -> u32 {
    // SAFETY: geteuid() is always safe to call, no preconditions.
    unsafe { libc::geteuid() }
}

fn getpid() -> i32 {
    // SAFETY: getpid() is always safe to call.
    unsafe { libc::getpid() }
}

/// Validate that `path` is a real directory (not a symlink), owned by
/// geteuid(), with mode 0700. Returns 0 or a negative errno.
fn validate_private_dir(path: &Path) -> i32 {
    let c_path = match CString::new(path.as_os_str().as_bytes()) {
        Ok(c) => c,
        Err(_) => return -libc::EINVAL,
    };
    let mut st: libc::stat = unsafe { std::mem::zeroed() };
    // SAFETY: c_path is a valid NUL-terminated string; st is a valid out-pointer.
    let ret = unsafe { libc::lstat(c_path.as_ptr(), &mut st) };
    if ret != 0 {
        return -std::io::Error::last_os_error()
            .raw_os_error()
            .unwrap_or(libc::EIO);
    }
    if st.st_mode & libc::S_IFMT != libc::S_IFDIR {
        // Check if it's a symlink for -ELOOP.
        if st.st_mode & libc::S_IFMT == libc::S_IFLNK {
            return -libc::ELOOP;
        }
        return -libc::ENOTDIR;
    }
    if st.st_uid != geteuid() {
        return -libc::EACCES;
    }
    if st.st_mode & 0o7777 != 0o700 {
        return -libc::EACCES;
    }
    0
}

/// Runtime directory, without touching the socket:
///   $XDG_RUNTIME_DIR   (must be a private 0700 directory)
///   /run/user/<euid>   (if it exists and is private)
///   /tmp/everlive-<euid> (validated if it exists)
pub fn ipc_runtime_dir(buf: &mut [u8]) -> i32 {
    if buf.is_empty() {
        return -libc::EINVAL;
    }

    // 1. $XDG_RUNTIME_DIR
    if let Ok(xdg) = std::env::var("XDG_RUNTIME_DIR") {
        if !xdg.is_empty() {
            let path = Path::new(&xdg);
            let ret = validate_private_dir(path);
            if ret != 0 {
                return ret;
            }
            return copy_str(&xdg, buf);
        }
    }

    // 2. /run/user/<euid>
    let run_user = format!("/run/user/{}", geteuid());
    if Path::new(&run_user).exists() {
        let ret = validate_private_dir(Path::new(&run_user));
        if ret != 0 {
            return ret;
        }
        return copy_str(&run_user, buf);
    }

    // 3. /tmp/everlive-<euid>
    let tmp_dir = format!("/tmp/everlive-{}", geteuid());
    if Path::new(&tmp_dir).exists() {
        let ret = validate_private_dir(Path::new(&tmp_dir));
        if ret != 0 {
            return ret;
        }
        return copy_str(&tmp_dir, buf);
    }

    -libc::ENOENT
}

/// Same as runtime_dir(), but create the fallback directory when missing.
pub fn ipc_prepare_runtime_dir(buf: &mut [u8]) -> i32 {
    if buf.is_empty() {
        return -libc::EINVAL;
    }

    // 1. $XDG_RUNTIME_DIR (must already exist and be private)
    if let Ok(xdg) = std::env::var("XDG_RUNTIME_DIR") {
        if !xdg.is_empty() {
            let path = Path::new(&xdg);
            if !path.exists() {
                return -libc::ENOENT;
            }
            let ret = validate_private_dir(path);
            if ret != 0 {
                return ret;
            }
            return copy_str(&xdg, buf);
        }
    }

    // 2. /run/user/<euid>
    let run_user = format!("/run/user/{}", geteuid());
    if Path::new(&run_user).exists() {
        let ret = validate_private_dir(Path::new(&run_user));
        if ret != 0 {
            return ret;
        }
        return copy_str(&run_user, buf);
    }

    // 3. /tmp/everlive-<euid> — create if missing.
    let tmp_dir = format!("/tmp/everlive-{}", geteuid());
    let path = Path::new(&tmp_dir);
    if !path.exists() {
        // Create with umask 077 -> mode 0700.
        let c_path = match CString::new(tmp_dir.as_bytes()) {
            Ok(c) => c,
            Err(_) => return -libc::EINVAL,
        };
        // SAFETY: c_path is valid; mkdir with mode 0700.
        let ret = unsafe { libc::mkdir(c_path.as_ptr(), 0o700) };
        if ret != 0 {
            let err = std::io::Error::last_os_error()
                .raw_os_error()
                .unwrap_or(libc::EIO);
            if err != libc::EEXIST {
                return -err;
            }
        }
    }
    let ret = validate_private_dir(path);
    if ret != 0 {
        return ret;
    }
    copy_str(&tmp_dir, buf)
}

/// Engine-specific subdirectory: <runtime_dir>/<name>
pub fn ipc_runtime_subdir(name: &str, buf: &mut [u8]) -> i32 {
    if name.is_empty() || buf.is_empty() {
        return -libc::EINVAL;
    }
    let mut dir_buf = [0u8; IPC_PATH_MAX];
    let ret = ipc_runtime_dir(&mut dir_buf);
    if ret != 0 {
        // Fall back to /tmp/<name>-<euid> when no runtime dir exists.
        if ret == -libc::ENOENT {
            let fallback = format!("/tmp/{}-{}", name, geteuid());
            let path = Path::new(&fallback);
            if path.exists() {
                let vret = validate_private_dir(path);
                if vret != 0 {
                    return vret;
                }
                return copy_str(&fallback, buf);
            }
            return copy_str(&fallback, buf);
        }
        return ret;
    }
    let dir = c_str_to_string(&dir_buf);
    let subdir = format!("{}/{}", dir, name);
    let path = Path::new(&subdir);
    if path.exists() {
        let vret = validate_private_dir(path);
        if vret != 0 {
            return vret;
        }
    }
    copy_str(&subdir, buf)
}

/// Create and validate an engine-specific subdirectory.
pub fn ipc_prepare_runtime_subdir(name: &str, buf: &mut [u8]) -> i32 {
    if name.is_empty() || buf.is_empty() {
        return -libc::EINVAL;
    }
    let mut dir_buf = [0u8; IPC_PATH_MAX];
    let ret = ipc_prepare_runtime_dir(&mut dir_buf);
    if ret != 0 {
        return ret;
    }
    let dir = c_str_to_string(&dir_buf);
    let subdir = format!("{}/{}", dir, name);
    let path = Path::new(&subdir);
    if !path.exists() {
        let c_path = match CString::new(subdir.as_bytes()) {
            Ok(c) => c,
            Err(_) => return -libc::EINVAL,
        };
        // SAFETY: c_path is valid; mkdir with mode 0700.
        let mret = unsafe { libc::mkdir(c_path.as_ptr(), 0o700) };
        if mret != 0 {
            let err = std::io::Error::last_os_error()
                .raw_os_error()
                .unwrap_or(libc::EIO);
            if err != libc::EEXIST {
                return -err;
            }
        }
    }
    let vret = validate_private_dir(path);
    if vret != 0 {
        return vret;
    }
    copy_str(&subdir, buf)
}

/// Pure path resolution:
///   1. override_path
///   2. $EVERLIVE_SOCKET          (full path)
///   3. $EVERLIVE_CONTROL_SOCKET  (legacy full path)
///   4. <runtime_dir>/everlive.sock
pub fn ipc_resolve_socket_path(buf: &mut [u8], override_path: Option<&str>) -> i32 {
    if buf.is_empty() {
        return -libc::EINVAL;
    }

    if let Some(p) = override_path {
        if !p.is_empty() {
            return copy_str(p, buf);
        }
    }

    if let Ok(env_sock) = std::env::var("EVERLIVE_SOCKET") {
        if !env_sock.is_empty() {
            return copy_str(&env_sock, buf);
        }
    }

    if let Ok(env_sock) = std::env::var("EVERLIVE_CONTROL_SOCKET") {
        if !env_sock.is_empty() {
            return copy_str(&env_sock, buf);
        }
    }

    let mut dir_buf = [0u8; IPC_PATH_MAX];
    let ret = ipc_runtime_dir(&mut dir_buf);
    if ret != 0 {
        return ret;
    }
    let dir = c_str_to_string(&dir_buf);
    let sock_path = format!("{}/{}", dir, IPC_SOCKET_NAME);
    copy_str(&sock_path, buf)
}

/// Resolve a manifest-driven socket path for a specific card model and
/// optional PCI BDF: <runtime_dir>/<socket_or_expanded_template>.
pub fn ipc_resolve_card_socket_path(
    model_slug: &str,
    pci_bdf: Option<&str>,
    buf: &mut [u8],
) -> i32 {
    if model_slug.is_empty() || buf.is_empty() {
        return -libc::EINVAL;
    }
    let mut name_buf = [0u8; 256];
    let ret = crate::card::card_socket_name(model_slug, pci_bdf, &mut name_buf);
    let name = match ret {
        Ok(_) => c_str_to_string(&name_buf),
        Err(e) => return e,
    };
    let mut dir_buf = [0u8; IPC_PATH_MAX];
    let ret = ipc_runtime_dir(&mut dir_buf);
    if ret != 0 {
        return ret;
    }
    let dir = c_str_to_string(&dir_buf);
    let sock_path = format!("{}/{}", dir, name);
    copy_str(&sock_path, buf)
}

/// Same as resolve, then ensures the parent directory exists.
pub fn ipc_prepare_socket_path(buf: &mut [u8], override_path: Option<&str>) -> i32 {
    let ret = ipc_resolve_socket_path(buf, override_path);
    if ret != 0 {
        return ret;
    }
    // If an explicit override was given, only create a missing parent 0700.
    if let Some(p) = override_path {
        if !p.is_empty() {
            if let Some(parent) = Path::new(p).parent() {
                if !parent.exists() {
                    let c_parent = match CString::new(parent.as_os_str().as_bytes()) {
                        Ok(c) => c,
                        Err(_) => return -libc::EINVAL,
                    };
                    // SAFETY: c_parent is valid; mkdir with mode 0700.
                    unsafe {
                        libc::mkdir(c_parent.as_ptr(), 0o700);
                    }
                }
            }
            return 0;
        }
    }
    // Auto-resolved: ensure the runtime dir exists and is private.
    let mut dir_buf = [0u8; IPC_PATH_MAX];
    ipc_prepare_runtime_dir(&mut dir_buf)
}

/// Open and lock <socket_path>.lock with O_CREAT|O_RDWR|O_CLOEXEC|O_NOFOLLOW.
/// Returns Ok(lock_fd) or Err(negative_errno).
pub fn ipc_acquire_socket_lock(socket_path: &str) -> Result<i32, i32> {
    let lock_path = format!("{}.lock", socket_path);
    let c_path = CString::new(lock_path.as_bytes()).map_err(|_| -libc::EINVAL)?;
    // SAFETY: c_path is a valid NUL-terminated string.
    let fd = unsafe {
        libc::open(
            c_path.as_ptr(),
            libc::O_CREAT | libc::O_RDWR | libc::O_CLOEXEC | libc::O_NOFOLLOW,
            0o600,
        )
    };
    if fd < 0 {
        return Err(-std::io::Error::last_os_error()
            .raw_os_error()
            .unwrap_or(libc::EIO));
    }

    // Verify it's a regular file owned by us.
    let mut st: libc::stat = unsafe { std::mem::zeroed() };
    // SAFETY: fd is valid; st is a valid out-pointer.
    if unsafe { libc::fstat(fd, &mut st) } != 0 {
        // SAFETY: fd is valid.
        unsafe { libc::close(fd) };
        return Err(-std::io::Error::last_os_error()
            .raw_os_error()
            .unwrap_or(libc::EIO));
    }
    if st.st_mode & libc::S_IFMT != libc::S_IFREG || st.st_uid != geteuid() {
        // SAFETY: fd is valid.
        unsafe { libc::close(fd) };
        return Err(-libc::EACCES);
    }

    // chmod 0600.
    // SAFETY: fd is valid.
    if unsafe { libc::fchmod(fd, 0o600) } != 0 {
        // SAFETY: fd is valid.
        unsafe { libc::close(fd) };
        return Err(-std::io::Error::last_os_error()
            .raw_os_error()
            .unwrap_or(libc::EIO));
    }

    // flock LOCK_EX|LOCK_NB.
    // SAFETY: fd is valid.
    if unsafe { libc::flock(fd, libc::LOCK_EX | libc::LOCK_NB) } != 0 {
        let err = std::io::Error::last_os_error()
            .raw_os_error()
            .unwrap_or(libc::EIO);
        // SAFETY: fd is valid.
        unsafe { libc::close(fd) };
        if err == libc::EWOULDBLOCK {
            return Err(-libc::EADDRINUSE);
        }
        return Err(-err);
    }

    Ok(fd)
}

/// Read SO_PEERCRED from a connected Unix socket.
/// Returns Ok((uid, pid)) or Err(negative_errno).
pub fn ipc_peer_identity(fd: i32) -> Result<(u32, i32), i32> {
    let mut cred: libc::ucred = unsafe { std::mem::zeroed() };
    let mut len: libc::socklen_t = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
    // SAFETY: fd is a valid socket; cred and len are valid pointers.
    let ret = unsafe {
        libc::getsockopt(
            fd,
            libc::SOL_SOCKET,
            libc::SO_PEERCRED,
            &mut cred as *mut libc::ucred as *mut libc::c_void,
            &mut len,
        )
    };
    if ret != 0 {
        return Err(-std::io::Error::last_os_error()
            .raw_os_error()
            .unwrap_or(libc::EIO));
    }
    Ok((cred.uid, cred.pid))
}

/// True only when EVERLIVE_DEBUG_CONTROL=1.
pub fn ipc_debug_control_enabled() -> bool {
    std::env::var("EVERLIVE_DEBUG_CONTROL")
        .map(|v| v == "1")
        .unwrap_or(false)
}

/// True for errors that mean the runtime directory is unsafe or misconfigured.
pub fn ipc_is_security_error(err: i32) -> bool {
    err == -libc::EACCES
        || err == -libc::EPERM
        || err == -libc::ELOOP
        || err == -libc::ENOTDIR
        || err == -libc::ENOENT
}

/// Format an actionable diagnostic for a failed runtime-dir operation.
pub fn ipc_describe_error(err: i32, path: &str, buf: &mut [u8]) -> i32 {
    if buf.is_empty() {
        return -libc::EINVAL;
    }
    let msg = if err == -libc::EACCES {
        format!(
            "{} is not a private 0700 directory owned by uid {}",
            path,
            geteuid()
        )
    } else if err == -libc::ELOOP {
        format!("{} is a symlink; refusing to use it", path)
    } else if err == -libc::ENOTDIR {
        format!("{} is not a directory", path)
    } else if err == -libc::ENOENT {
        format!("{} does not exist", path)
    } else {
        format!("{}: error {}", path, err)
    };
    copy_str(&msg, buf)
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

fn copy_str(s: &str, buf: &mut [u8]) -> i32 {
    let bytes = s.as_bytes();
    if bytes.len() >= buf.len() {
        return -libc::ENAMETOOLONG;
    }
    buf[..bytes.len()].copy_from_slice(bytes);
    buf[bytes.len()] = 0;
    0
}

fn c_str_to_string(buf: &[u8]) -> String {
    let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
    String::from_utf8_lossy(&buf[..end]).into_owned()
}

/// Current effective UID (exposed for tests and callers).
pub fn current_euid() -> u32 {
    geteuid()
}

/// Current process ID (exposed for tests and callers).
pub fn current_pid() -> i32 {
    getpid()
}
