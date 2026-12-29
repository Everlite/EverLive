// SPDX-License-Identifier: GPL-2.0-only
//! Shared UNIX-domain JSON-RPC 2.0 server transport.
//!
//! Faithful port of `everlive_ipc_server.c`. Owns socket-path resolution,
//! flock() lockfile ownership, AF_UNIX listener setup, SO_PEERCRED UID
//! verification, newline-delimited framing (64 KiB cap), and JSON-RPC 2.0
//! error/result formatting.
//!
//! Like the C original, the server runs a single background epoll thread that
//! owns the client table; the per-card dispatch callback runs on that thread
//! and replies through the raw client fd. `has_clients()` is safe to call from
//! any thread (it only reads the atomic `active` flags).
//!
//! Deviations from C, both benign and documented:
//! - C closes the client fds from `stop()` after joining the thread; here the
//!   thread closes its own clients before exiting. After `stop()` returns the
//!   observable state is identical; only a `has_clients()` call racing with
//!   `stop()` could observe the difference.
//! - `init()` on a live server stops the old instance first (C memsets the
//!   struct and leaks the fds).
//! - Request lines are decoded with `String::from_utf8_lossy` before JSON
//!   scanning; valid UTF-8 (all real traffic) is passed through unchanged.
//!
//! Not yet ported (no current user): `everlive_ipc_server_fill_pollfds` /
//! `everlive_ipc_server_service` (poll()-loop integration for single-loop
//! daemons). Add them when a card needs the no-thread mode.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;

use crate::ipc::IPC_PATH_MAX;

pub const IPC_SERVER_PROTO_VERSION: u32 = 1;
pub const IPC_SERVER_MAX_CLIENTS: usize = 8;
pub const IPC_SERVER_MAX_FRAME: usize = 65536;
pub const IPC_SERVER_REPLY_MAX: usize = 8192;
pub const IPC_SERVER_ID_MAX: usize = 48;
pub const IPC_SERVER_METHOD_MAX: usize = 64;

const VERSION_MAX: usize = 64;
const LOG_PREFIX_MAX: usize = 32;

/// Read-only view of the server passed to the dispatch callback.
///
/// Replaces the C `userdata` pointer (which pointed back at the server
/// struct); `version` and `path` are immutable after `init`, exactly like
/// the C fields the callbacks read.
pub struct DispatchCtx<'a> {
    pub version: &'a str,
    pub path: &'a str,
}

/// Per-card method dispatch callback.
///
/// Arguments mirror the C `everlive_ipc_dispatch_fn`: raw client fd, the
/// JSON-RPC `id` token (`None` for notifications), the parsed `method`
/// string, and the full request line. Returns true when the callback handled
/// the method (and sent any reply); false lets the core handle the built-in
/// `ping` or emit -32601.
pub type DispatchFn =
    Arc<dyn Fn(i32, Option<&str>, &str, &str, &DispatchCtx) -> bool + Send + Sync>;

#[derive(Default)]
pub struct IpcServerConfig {
    /// Empty maps to "unknown" (C: `cfg->version && *cfg->version`).
    pub version: String,
    pub socket_override: Option<String>,
    /// Empty maps to "EVERLIVE-IPC".
    pub log_prefix: String,
    pub dispatch: Option<DispatchFn>,
}

/// One connected client. Only the epoll thread touches these fields; the
/// `active` flag is mirrored into `IpcServer::clients_active` for lock-free
/// `has_clients()` readers.
struct IpcClient {
    fd: i32,
    peer_gone: bool,
    inlen: usize,
    inbuf: Box<[u8]>,
}

impl IpcClient {
    fn new() -> Self {
        IpcClient {
            fd: -1,
            peer_gone: false,
            inlen: 0,
            inbuf: vec![0u8; IPC_SERVER_MAX_FRAME].into_boxed_slice(),
        }
    }
}

pub struct IpcServer {
    listen_fd: i32,
    epoll_fd: i32,
    stop_fd: i32,
    lock_fd: i32,
    path: [u8; IPC_PATH_MAX],
    version: [u8; VERSION_MAX],
    log_prefix: [u8; LOG_PREFIX_MAX],
    dispatch: Option<DispatchFn>,
    running: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
    clients_active: Arc<[AtomicBool; IPC_SERVER_MAX_CLIENTS]>,
}

impl Default for IpcServer {
    /// Mirrors the C static initializer (`listen_fd = -1` etc.).
    fn default() -> Self {
        IpcServer {
            listen_fd: -1,
            epoll_fd: -1,
            stop_fd: -1,
            lock_fd: -1,
            path: [0; IPC_PATH_MAX],
            version: [0; VERSION_MAX],
            log_prefix: [0; LOG_PREFIX_MAX],
            dispatch: None,
            running: Arc::new(AtomicBool::new(false)),
            thread: None,
            clients_active: Arc::new([
                AtomicBool::new(false),
                AtomicBool::new(false),
                AtomicBool::new(false),
                AtomicBool::new(false),
                AtomicBool::new(false),
                AtomicBool::new(false),
                AtomicBool::new(false),
                AtomicBool::new(false),
            ]),
        }
    }
}

fn errno() -> i32 {
    // SAFETY: __errno_location returns a valid thread-local pointer.
    unsafe { *libc::__errno_location() }
}

fn strerror(e: i32) -> String {
    // SAFETY: strerror returns a valid static C string for any errnum.
    unsafe {
        let p = libc::strerror(e);
        if p.is_null() {
            return format!("errno {}", e);
        }
        std::ffi::CStr::from_ptr(p).to_string_lossy().into_owned()
    }
}

/// C-string view of a NUL-terminated buffer.
fn buf_str(buf: &[u8]) -> &str {
    let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
    std::str::from_utf8(&buf[..end]).unwrap_or("")
}

/// snprintf("%s", src) into a fixed buffer: truncate to `buf.len() - 1`.
fn copy_trunc(buf: &mut [u8], src: &str) {
    let n = src.len().min(buf.len() - 1);
    buf[..n].copy_from_slice(&src.as_bytes()[..n]);
    buf[n] = 0;
}

/// send(2) loop with MSG_NOSIGNAL, mirroring C `send_raw_fd`.
fn send_raw_fd(fd: i32, data: &[u8]) -> i32 {
    let mut off = 0usize;
    while off < data.len() {
        // SAFETY: `data[off..]` is a valid buffer of `data.len() - off` bytes;
        // `fd` is owned by the caller (the server thread).
        let n = unsafe {
            libc::send(
                fd,
                data[off..].as_ptr() as *const libc::c_void,
                data.len() - off,
                libc::MSG_NOSIGNAL,
            )
        };
        if n < 0 {
            let e = errno();
            if e == libc::EINTR {
                continue;
            }
            if e == libc::EPIPE || e == libc::ECONNRESET || e == libc::ENOTCONN {
                return -libc::EPIPE;
            }
            return -e;
        }
        if n == 0 {
            return 0;
        }
        off += n as usize;
    }
    0
}

/// JSON-RPC 2.0 result response on a raw client fd.
///
/// Mirrors `everlive_ipc_server_send_result`: the reply is formatted into a
/// fixed `IPC_SERVER_REPLY_MAX` buffer and fails with -EMSGSIZE when it would
/// be truncated.
pub fn send_result(client_fd: i32, id: Option<&str>, result_json: &str) -> i32 {
    if client_fd < 0 {
        return -libc::EINVAL;
    }
    let mut esc_id = [0u8; IPC_SERVER_ID_MAX * 2];
    crate::json::json_format_id(&mut esc_id, id);
    let response = format!(
        "{{\"jsonrpc\":\"2.0\",\"id\":{},\"result\":{}}}\n",
        buf_str(&esc_id),
        result_json
    );
    if response.len() >= IPC_SERVER_REPLY_MAX {
        return -libc::EMSGSIZE;
    }
    send_raw_fd(client_fd, response.as_bytes())
}

/// JSON-RPC 2.0 error response on a raw client fd.
///
/// Mirrors `everlive_ipc_server_send_error`: fixed 512-byte reply buffer and
/// 256-byte escaped-message buffer, -EMSGSIZE on truncation.
pub fn send_error(client_fd: i32, id: Option<&str>, code: i32, message: &str) -> i32 {
    if client_fd < 0 {
        return -libc::EINVAL;
    }
    let mut esc_id = [0u8; IPC_SERVER_ID_MAX * 2];
    crate::json::json_format_id(&mut esc_id, id);
    let mut esc_msg = [0u8; 256];
    crate::json::json_escape_into(&mut esc_msg, message);
    let response = format!(
        "{{\"jsonrpc\":\"2.0\",\"id\":{},\"error\":{{\"code\":{},\"message\":\"{}\"}}}}\n",
        buf_str(&esc_id),
        code,
        buf_str(&esc_msg)
    );
    if response.len() >= 512 {
        return -libc::EMSGSIZE;
    }
    send_raw_fd(client_fd, response.as_bytes())
}

impl IpcServer {
    pub fn new() -> Self {
        Self::default()
    }

    /// Mirror of `everlive_ipc_server_init`. Unlike C (which memsets and
    /// leaks), calling this on a live server stops the old instance first.
    pub fn init(&mut self, cfg: &IpcServerConfig) -> i32 {
        let dispatch = cfg.dispatch.clone();
        // Drops (and therefore stops) any previous instance.
        *self = IpcServer::new();
        self.dispatch = dispatch;

        let version = if cfg.version.is_empty() {
            "unknown"
        } else {
            cfg.version.as_str()
        };
        copy_trunc(&mut self.version, version);
        let log_prefix = if cfg.log_prefix.is_empty() {
            "EVERLIVE-IPC"
        } else {
            cfg.log_prefix.as_str()
        };
        copy_trunc(&mut self.log_prefix, log_prefix);

        let mut stage = "resolve path";
        let ret =
            crate::ipc::ipc_prepare_socket_path(&mut self.path, cfg.socket_override.as_deref());
        if ret < 0 {
            return self.fail(stage, ret);
        }

        stage = "lock file";
        match crate::ipc::ipc_acquire_socket_lock(buf_str(&self.path)) {
            Ok(fd) => self.lock_fd = fd,
            Err(e) => return self.fail(stage, e),
        }

        // Remove a stale socket file (C: access(F_OK) + unlink).
        let path_c = std::ffi::CString::new(buf_str(&self.path)).unwrap_or_default();
        // SAFETY: path_c is a valid NUL-terminated string.
        if unsafe { libc::access(path_c.as_ptr(), libc::F_OK) } == 0 {
            // SAFETY: path_c is a valid NUL-terminated string.
            unsafe { libc::unlink(path_c.as_ptr()) };
        }

        stage = "bind socket";
        // SAFETY: no arguments; returns a new fd or -1 with errno set.
        let listen_fd = unsafe {
            libc::socket(
                libc::AF_UNIX,
                libc::SOCK_STREAM | libc::SOCK_NONBLOCK | libc::SOCK_CLOEXEC,
                0,
            )
        };
        if listen_fd < 0 {
            return self.fail(stage, -errno());
        }
        self.listen_fd = listen_fd;

        // SAFETY: addr is a valid sockaddr_un; the path fits sun_path because
        // ipc_prepare_socket_path enforces IPC_PATH_MAX. The umask is restored
        // before any early return.
        let bind_ret = unsafe {
            let mut addr: libc::sockaddr_un = std::mem::zeroed();
            addr.sun_family = libc::AF_UNIX as libc::sa_family_t;
            let p = buf_str(&self.path).as_bytes();
            for (i, &b) in p.iter().enumerate() {
                addr.sun_path[i] = b as libc::c_char;
            }
            addr.sun_path[p.len()] = 0;
            let old_umask = libc::umask(0o077);
            let r = libc::bind(
                self.listen_fd,
                &addr as *const libc::sockaddr_un as *const libc::sockaddr,
                std::mem::size_of::<libc::sockaddr_un>() as libc::socklen_t,
            );
            let bind_err = errno();
            libc::umask(old_umask);
            if r < 0 {
                *libc::__errno_location() = bind_err;
            }
            r
        };
        if bind_ret < 0 {
            return self.fail(stage, -errno());
        }

        // SAFETY: path_c is a valid NUL-terminated string.
        unsafe { libc::chmod(path_c.as_ptr(), 0o600) };

        stage = "listen";
        // SAFETY: listen_fd is a valid bound socket.
        if unsafe { libc::listen(self.listen_fd, 16) } < 0 {
            return self.fail(stage, -errno());
        }

        0
    }

    /// Common init failure path: warn on stderr, stop, return the error.
    fn fail(&mut self, stage: &str, ret: i32) -> i32 {
        let path = buf_str(&self.path);
        let shown = if path.is_empty() {
            "<unresolved>"
        } else {
            path
        };
        eprintln!(
            "[{}] IPC server {} failed ({}): {}",
            buf_str(&self.log_prefix),
            stage,
            shown,
            strerror(-ret)
        );
        self.stop();
        ret
    }

    /// Mirror of `everlive_ipc_server_start_thread`.
    pub fn start_thread(&mut self) -> i32 {
        if self.listen_fd < 0 {
            return -libc::EINVAL;
        }
        if self.running.load(Ordering::Acquire) {
            return 0;
        }

        // SAFETY: no arguments; returns a new fd or -1 with errno set.
        let epoll_fd = unsafe { libc::epoll_create1(libc::EPOLL_CLOEXEC) };
        if epoll_fd < 0 {
            return -errno();
        }
        self.epoll_fd = epoll_fd;

        // SAFETY: no arguments; returns a new fd or -1 with errno set.
        let stop_fd = unsafe { libc::eventfd(0, libc::EFD_NONBLOCK | libc::EFD_CLOEXEC) };
        if stop_fd < 0 {
            let ret = -errno();
            // SAFETY: epoll_fd is valid and owned by self.
            unsafe { libc::close(self.epoll_fd) };
            self.epoll_fd = -1;
            return ret;
        }
        self.stop_fd = stop_fd;

        // SAFETY: epoll_fd is valid; ev points to a valid epoll_event.
        let ctl_listen = unsafe {
            let mut ev: libc::epoll_event = std::mem::zeroed();
            ev.events = libc::EPOLLIN as u32;
            ev.u64 = self.listen_fd as u64;
            libc::epoll_ctl(self.epoll_fd, libc::EPOLL_CTL_ADD, self.listen_fd, &mut ev)
        };
        if ctl_listen < 0 {
            return self.fail_epoll(-errno());
        }

        // SAFETY: same as above, for stop_fd.
        let ctl_stop = unsafe {
            let mut ev: libc::epoll_event = std::mem::zeroed();
            ev.events = libc::EPOLLIN as u32;
            ev.u64 = self.stop_fd as u64;
            libc::epoll_ctl(self.epoll_fd, libc::EPOLL_CTL_ADD, self.stop_fd, &mut ev)
        };
        if ctl_stop < 0 {
            return self.fail_epoll(-errno());
        }

        self.running.store(true, Ordering::Release);

        let running = Arc::clone(&self.running);
        let clients_active = Arc::clone(&self.clients_active);
        let dispatch = self.dispatch.clone();
        let version = self.version;
        let path = self.path;
        let log_prefix = self.log_prefix;
        let listen_fd = self.listen_fd;
        let stop_fd = self.stop_fd;
        let epoll_fd = self.epoll_fd;

        let spawn = std::thread::Builder::new().spawn(move || {
            ipc_thread(
                listen_fd,
                stop_fd,
                epoll_fd,
                running,
                clients_active,
                dispatch,
                &version,
                &path,
                &log_prefix,
            );
        });
        match spawn {
            Ok(handle) => {
                self.thread = Some(handle);
                0
            }
            Err(e) => {
                self.running.store(false, Ordering::Release);
                self.fail_epoll(-e.raw_os_error().unwrap_or(libc::EIO))
            }
        }
    }

    fn fail_epoll(&mut self, ret: i32) -> i32 {
        if self.stop_fd >= 0 {
            // SAFETY: stop_fd is valid and owned by self.
            unsafe { libc::close(self.stop_fd) };
            self.stop_fd = -1;
        }
        if self.epoll_fd >= 0 {
            // SAFETY: epoll_fd is valid and owned by self.
            unsafe { libc::close(self.epoll_fd) };
            self.epoll_fd = -1;
        }
        ret
    }

    /// Mirror of `everlive_ipc_server_stop`. Idempotent.
    pub fn stop(&mut self) {
        if let Some(handle) = self.thread.take() {
            self.running.store(false, Ordering::Release);
            if self.stop_fd >= 0 {
                let one: u64 = 1;
                // Best-effort wakeup; epoll times out at 500 ms anyway.
                // SAFETY: stop_fd is valid; `one` is a valid 8-byte buffer.
                unsafe { libc::write(self.stop_fd, &one as *const u64 as *const libc::c_void, 8) };
            }
            let _ = handle.join();
        }

        // The epoll thread closed its own clients before exiting (see module
        // docs); clear the flags for the case where the thread never started.
        for flag in self.clients_active.iter() {
            flag.store(false, Ordering::Release);
        }

        if self.stop_fd >= 0 {
            // SAFETY: stop_fd is valid and owned by self.
            unsafe { libc::close(self.stop_fd) };
            self.stop_fd = -1;
        }
        if self.epoll_fd >= 0 {
            // SAFETY: epoll_fd is valid and owned by self.
            unsafe { libc::close(self.epoll_fd) };
            self.epoll_fd = -1;
        }
        if self.listen_fd >= 0 {
            // SAFETY: listen_fd is valid and owned by self.
            unsafe { libc::close(self.listen_fd) };
            self.listen_fd = -1;
        }
        if self.path[0] != 0 {
            let path = buf_str(&self.path).to_string();
            let _ = std::fs::remove_file(&path);
            let _ = std::fs::remove_file(format!("{}.lock", path));
            self.path[0] = 0;
        }
        if self.lock_fd >= 0 {
            // SAFETY: lock_fd is valid and owned by self.
            unsafe { libc::close(self.lock_fd) };
            self.lock_fd = -1;
        }
    }

    pub fn listen_fd(&self) -> i32 {
        self.listen_fd
    }

    /// True when at least one client is attached. Safe from any thread.
    pub fn has_clients(&self) -> bool {
        self.clients_active
            .iter()
            .any(|f| f.load(Ordering::Acquire))
    }

    /// Shared handle to the client active flags, so callers that cannot hold
    /// a reference to the server (e.g. a dispatch callback running on the
    /// server thread while another thread stops it) can still query
    /// `has_clients()` without locking.
    pub fn clients_active_handle(&self) -> Arc<[AtomicBool; IPC_SERVER_MAX_CLIENTS]> {
        Arc::clone(&self.clients_active)
    }

    /// Path of the bound socket, or "" when not running.
    pub fn socket_path(&self) -> &str {
        buf_str(&self.path)
    }
}

impl Drop for IpcServer {
    fn drop(&mut self) {
        self.stop();
    }
}

/// The background epoll thread. Owns the client table for its whole lifetime.
#[allow(clippy::too_many_arguments)]
fn ipc_thread(
    listen_fd: i32,
    stop_fd: i32,
    epoll_fd: i32,
    running: Arc<AtomicBool>,
    clients_active: Arc<[AtomicBool; IPC_SERVER_MAX_CLIENTS]>,
    dispatch: Option<DispatchFn>,
    version: &[u8; VERSION_MAX],
    path: &[u8; IPC_PATH_MAX],
    log_prefix: &[u8; LOG_PREFIX_MAX],
) {
    let mut clients: Vec<IpcClient> = (0..IPC_SERVER_MAX_CLIENTS)
        .map(|_| IpcClient::new())
        .collect();
    // SAFETY: epoll_event is plain-old-data; all-zero is a valid event.
    let mut events: [libc::epoll_event; IPC_SERVER_MAX_CLIENTS + 2] = unsafe { std::mem::zeroed() };

    while running.load(Ordering::Acquire) {
        // SAFETY: epoll_fd is valid; events is a valid writable array.
        let n =
            unsafe { libc::epoll_wait(epoll_fd, events.as_mut_ptr(), events.len() as i32, 500) };
        if n < 0 {
            if errno() == libc::EINTR {
                continue;
            }
            break;
        }

        for ev in events.iter().take(n as usize) {
            let fd = ev.u64 as i32;
            if fd == stop_fd {
                close_all_clients(&mut clients, &clients_active, epoll_fd);
                return;
            }
            if fd == listen_fd {
                accept_all(
                    listen_fd,
                    epoll_fd,
                    &mut clients,
                    &clients_active,
                    log_prefix,
                );
                continue;
            }
            let found = clients
                .iter()
                .enumerate()
                .find(|(i, c)| c.fd == fd && clients_active[*i].load(Ordering::Acquire))
                .map(|(i, _)| i);
            if let Some(i) = found {
                client_read(
                    epoll_fd,
                    &mut clients,
                    &clients_active,
                    i,
                    &dispatch,
                    version,
                    path,
                );
            }
        }
    }

    close_all_clients(&mut clients, &clients_active, epoll_fd);
}

fn close_all_clients(
    clients: &mut [IpcClient],
    clients_active: &[AtomicBool; IPC_SERVER_MAX_CLIENTS],
    epoll_fd: i32,
) {
    for (i, c) in clients.iter_mut().enumerate() {
        if clients_active[i].load(Ordering::Acquire) {
            close_client(epoll_fd, c, &clients_active[i]);
        }
    }
}

fn close_client(epoll_fd: i32, c: &mut IpcClient, active: &AtomicBool) {
    if !active.load(Ordering::Acquire) {
        return;
    }
    if epoll_fd >= 0 {
        // SAFETY: epoll_fd is valid; DEL with a null event pointer.
        unsafe { libc::epoll_ctl(epoll_fd, libc::EPOLL_CTL_DEL, c.fd, std::ptr::null_mut()) };
    }
    // SAFETY: c.fd is owned by this client slot.
    unsafe { libc::close(c.fd) };
    c.fd = -1;
    active.store(false, Ordering::Release);
    c.peer_gone = false;
    c.inlen = 0;
}

fn accept_all(
    listen_fd: i32,
    epoll_fd: i32,
    clients: &mut [IpcClient],
    clients_active: &[AtomicBool; IPC_SERVER_MAX_CLIENTS],
    log_prefix: &[u8; LOG_PREFIX_MAX],
) {
    loop {
        // SAFETY: listen_fd is a valid listening socket; null addr pointers.
        let fd = unsafe {
            libc::accept4(
                listen_fd,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                libc::SOCK_NONBLOCK | libc::SOCK_CLOEXEC,
            )
        };
        if fd < 0 {
            if errno() == libc::EINTR {
                continue;
            }
            return;
        }

        let (peer_uid, peer_pid) = crate::ipc::ipc_peer_identity(fd).unwrap_or((u32::MAX, -1));
        // SAFETY: geteuid takes no arguments.
        if peer_uid != unsafe { libc::geteuid() } {
            eprintln!(
                "[{}][WARN] IPC client rejected: uid={} pid={}",
                buf_str(log_prefix),
                peer_uid,
                peer_pid
            );
            // SAFETY: fd is owned by us and not stored anywhere.
            unsafe { libc::close(fd) };
            continue;
        }

        let idx = match clients_active
            .iter()
            .position(|f| !f.load(Ordering::Acquire))
        {
            Some(i) => i,
            None => {
                // SAFETY: fd is owned by us and not stored anywhere.
                unsafe { libc::close(fd) };
                continue;
            }
        };

        {
            let c = &mut clients[idx];
            c.fd = fd;
            c.peer_gone = false;
            c.inlen = 0;
            c.inbuf[0] = 0;
        }
        clients_active[idx].store(true, Ordering::Release);

        if epoll_fd >= 0 {
            // SAFETY: epoll_fd is valid; ev is a valid epoll_event.
            let ctl = unsafe {
                let mut ev: libc::epoll_event = std::mem::zeroed();
                ev.events = libc::EPOLLIN as u32;
                ev.u64 = fd as u64;
                libc::epoll_ctl(epoll_fd, libc::EPOLL_CTL_ADD, fd, &mut ev)
            };
            if ctl < 0 {
                clients_active[idx].store(false, Ordering::Release);
                clients[idx].fd = -1;
                // SAFETY: fd is owned by this slot and being discarded.
                unsafe { libc::close(fd) };
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn client_read(
    epoll_fd: i32,
    clients: &mut [IpcClient],
    clients_active: &[AtomicBool; IPC_SERVER_MAX_CLIENTS],
    idx: usize,
    dispatch: &Option<DispatchFn>,
    version: &[u8; VERSION_MAX],
    path: &[u8; IPC_PATH_MAX],
) {
    loop {
        let inlen = clients[idx].inlen;
        let space = IPC_SERVER_MAX_FRAME - inlen - 1;
        if space == 0 {
            send_error(clients[idx].fd, None, -32000, "frame too large");
            close_client(epoll_fd, &mut clients[idx], &clients_active[idx]);
            return;
        }

        // SAFETY: inbuf has IPC_SERVER_MAX_FRAME bytes; the write range
        // [inlen, inlen + space) is inside the buffer.
        let n = unsafe {
            libc::recv(
                clients[idx].fd,
                clients[idx].inbuf[inlen..].as_mut_ptr() as *mut libc::c_void,
                space,
                libc::MSG_DONTWAIT,
            )
        };
        if n == 0 {
            close_client(epoll_fd, &mut clients[idx], &clients_active[idx]);
            return;
        }
        if n < 0 {
            let e = errno();
            if e == libc::EINTR {
                continue;
            }
            if e == libc::EAGAIN || e == libc::EWOULDBLOCK {
                return;
            }
            close_client(epoll_fd, &mut clients[idx], &clients_active[idx]);
            return;
        }

        let new_len = inlen + n as usize;
        clients[idx].inlen = new_len;
        clients[idx].inbuf[new_len] = 0;
        drain_lines(
            epoll_fd,
            clients,
            clients_active,
            idx,
            dispatch,
            version,
            path,
        );
        if !clients_active[idx].load(Ordering::Acquire) {
            return;
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn drain_lines(
    epoll_fd: i32,
    clients: &mut [IpcClient],
    clients_active: &[AtomicBool; IPC_SERVER_MAX_CLIENTS],
    idx: usize,
    dispatch: &Option<DispatchFn>,
    version: &[u8; VERSION_MAX],
    path: &[u8; IPC_PATH_MAX],
) {
    let mut consumed = 0usize;

    while consumed < clients[idx].inlen {
        let line_start = consumed;
        let avail = clients[idx].inlen - consumed;
        let nl = match clients[idx].inbuf[line_start..line_start + avail]
            .iter()
            .position(|&b| b == b'\n')
        {
            Some(p) => line_start + p,
            None => break,
        };
        let len = nl - line_start;
        let mut effective = len;
        if effective > 0 && clients[idx].inbuf[line_start + effective - 1] == b'\r' {
            effective -= 1;
        }
        if effective > 0 {
            // Valid UTF-8 (all real traffic) passes through unchanged; see
            // the module docs for the lossy-decode deviation.
            let line =
                String::from_utf8_lossy(&clients[idx].inbuf[line_start..line_start + effective])
                    .into_owned();
            handle_line(clients, idx, &line, dispatch, version, path);
        }
        consumed += len + 1;
        if clients[idx].peer_gone {
            close_client(epoll_fd, &mut clients[idx], &clients_active[idx]);
            return;
        }
        if !clients_active[idx].load(Ordering::Acquire) {
            return;
        }
    }

    if consumed > 0 {
        let inlen = clients[idx].inlen;
        let remaining = inlen - consumed;
        clients[idx].inbuf.copy_within(consumed..inlen, 0);
        clients[idx].inlen = remaining;
    }
    let inlen = clients[idx].inlen;
    clients[idx].inbuf[inlen] = 0;
}

fn handle_line(
    clients: &mut [IpcClient],
    idx: usize,
    line: &str,
    dispatch: &Option<DispatchFn>,
    version: &[u8; VERSION_MAX],
    path: &[u8; IPC_PATH_MAX],
) {
    let fd = clients[idx].fd;

    let mut id_buf = [0u8; IPC_SERVER_ID_MAX];
    let id_token =
        crate::json::json_find_value(line, "id", &mut id_buf).map(|_| buf_str(&id_buf).to_string());
    let has_id = match &id_token {
        Some(t) => t != "null",
        None => false,
    };
    let reply_id: Option<&str> = if has_id { id_token.as_deref() } else { None };

    let mut method_buf = [0u8; IPC_SERVER_METHOD_MAX];
    if crate::json::json_get_string(line, "method", &mut method_buf).is_none() {
        if has_id && send_error(fd, reply_id, -32700, "parse error: missing method") == -libc::EPIPE
        {
            clients[idx].peer_gone = true;
        }
        return;
    }
    let method = buf_str(&method_buf);

    let ctx = DispatchCtx {
        version: buf_str(version),
        path: buf_str(path),
    };
    if let Some(d) = dispatch {
        if d(fd, reply_id, method, line, &ctx) {
            return;
        }
    }

    if method == "ping" {
        if send_result(fd, reply_id, "\"pong\"") == -libc::EPIPE {
            clients[idx].peer_gone = true;
        }
        return;
    }

    if send_error(fd, reply_id, -32601, "method not found") == -libc::EPIPE {
        clients[idx].peer_gone = true;
    }
}
