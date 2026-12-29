// SPDX-License-Identifier: GPL-2.0-only
//! Cross-user capture card handoff — faithful port of `everlive_handoff.c`.
//!
//! VFIO gives a card to exactly one process. This module lets whichever
//! process holds the card be asked to release it via an abstract Unix
//! socket named after the card, so another user (or the same user's other
//! engine) can take it over without a PCI reset.
//!
//! Wire format, newline-terminated ASCII (matches the C implementation
//! byte-for-byte so C and Rust holders/requesters interoperate):
//! ```text
//!   requester: EVERLIVE-HANDOFF 1 take|resume
//!   holder:    DENIED   peer may not access the card (connection closed)
//!              <EOF>    malformed request (connection closed, no reply)
//!              BUSY     resume refused by an Engine; connection stays
//!                       open as a watch until the holder stops (EOF)
//!              OK       take accepted; the holder thread exits and the
//!                       connection stays open as the pending fd
//!              RELEASED sent by everlive_handoff_release() once the
//!                       holder has torn the hardware down
//! ```
//!
//! Authorization (C `peer_allowed`): same real UID, root, a
//! world-readable/writable VFIO node, or membership in the node's group
//! (SO_PEERGROUPS) — approximating "could this peer open the node itself".

use std::io::Write;
use std::os::unix::io::{AsRawFd, FromRawFd, RawFd};
use std::sync::{Arc, Mutex};

pub const HANDOFF_CARD_ID_MAX: usize = 64;
pub const HANDOFF_MAX_WATCHERS: usize = 8;
pub const HANDOFF_STATE_NAME: &str = "everlive.paused";

pub const HANDOFF_RELEASED: i32 = 0;
pub const HANDOFF_GONE: i32 = 1;

const HANDOFF_PREFIX: &str = "everlive-handoff-";
const HANDOFF_MAGIC: &str = "EVERLIVE-HANDOFF 1 ";
const HANDOFF_LINE_MAX: usize = 64;
const HANDOFF_MAX_GROUPS: usize = 1024;
const HANDOFF_HELLO_MS: i32 = 3000;
const HANDOFF_REBIND_MS: i32 = 1000;
/// C falls back to `#define SO_PEERGROUPS 59` when the headers lack it.
const SO_PEERGROUPS: i32 = 59;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HandoffRole {
    Engine = 0, // Active capture: yields to "take", refuses "resume".
    Keeper = 1, // Idle holder (LED keeper): yields to every request.
}

#[derive(Debug, Clone, Default)]
pub struct HandoffPeer {
    pub uid: u32,
    pub pid: i32,
    /// Login name, or "uid <n>" (C `char name[64]`, truncated to 63 bytes).
    pub name: String,
}

fn last_errno() -> i32 {
    std::io::Error::last_os_error()
        .raw_os_error()
        .unwrap_or(libc::EIO)
}

fn close_fd(fd: RawFd) {
    // SAFETY: plain close(2) on a raw fd owned by this module.
    unsafe { libc::close(fd) };
}

/// C `fill_peer`: login name via getpwuid_r, falling back to "uid <n>";
/// truncated to the C `char name[64]` buffer (63 bytes + NUL).
fn fill_peer(uid: u32, pid: i32) -> HandoffPeer {
    let mut name = format!("uid {}", uid);
    // SAFETY: all pointers are valid for the duration of the call; pwd and
    // buf outlive the returned pw_name pointer, which is copied immediately.
    unsafe {
        let mut pwd: libc::passwd = std::mem::zeroed();
        let mut buf = [0u8; 1024];
        let mut res: *mut libc::passwd = std::ptr::null_mut();
        let r = libc::getpwuid_r(
            uid as libc::uid_t,
            &mut pwd,
            buf.as_mut_ptr() as *mut libc::c_char,
            buf.len(),
            &mut res,
        );
        if r == 0 && !res.is_null() && !(*res).pw_name.is_null() {
            let s = std::ffi::CStr::from_ptr((*res).pw_name)
                .to_string_lossy()
                .into_owned();
            if !s.is_empty() {
                name = s;
            }
        }
    }
    // C snprintf(peer->name, 64, "%s", ...) — byte-level truncation.
    if name.len() > 63 {
        name = String::from_utf8_lossy(&name.as_bytes()[..63]).into_owned();
    }
    HandoffPeer { uid, pid, name }
}

/// C `peer_cred`: SO_PEERCRED into a struct ucred.
fn peer_cred(fd: RawFd) -> Result<libc::ucred, i32> {
    let mut cred: libc::ucred = unsafe { std::mem::zeroed() };
    let mut len: libc::socklen_t = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
    // SAFETY: fd is a valid socket; cred/len are valid out-pointers.
    let ret = unsafe {
        libc::getsockopt(
            fd,
            libc::SOL_SOCKET,
            libc::SO_PEERCRED,
            &mut cred as *mut libc::ucred as *mut libc::c_void,
            &mut len,
        )
    };
    if ret < 0 {
        return Err(-last_errno());
    }
    Ok(cred)
}

/// C `send_line`: one send(2) with MSG_NOSIGNAL; short writes are errors.
fn send_line_fd(fd: RawFd, line: &str) -> Result<(), i32> {
    let bytes = line.as_bytes();
    // SAFETY: bytes is a valid buffer of bytes.len() bytes.
    let n = unsafe {
        libc::send(
            fd,
            bytes.as_ptr() as *const libc::c_void,
            bytes.len(),
            libc::MSG_NOSIGNAL,
        )
    };
    if n != bytes.len() as isize {
        return Err(-libc::EIO);
    }
    Ok(())
}

/// C `read_line`: byte-by-byte with a per-byte poll timeout so a following
/// line stays in the socket. Returns the length WITHOUT the newline,
/// Ok(0) on EOF, Err(-ETIMEDOUT) on timeout, Err(-EMSGSIZE) when the line
/// exceeds the buffer, Err(-errno) on other errors.
fn read_line_fd(fd: RawFd, buf: &mut [u8], timeout_ms: i32) -> Result<usize, i32> {
    let mut used = 0usize;
    while used + 1 < buf.len() {
        let mut pfd = libc::pollfd {
            fd,
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: pfd is a valid pollfd pointer.
        let ret = unsafe { libc::poll(&mut pfd, 1, timeout_ms) };
        if ret < 0 {
            let e = last_errno();
            if e == libc::EINTR {
                continue;
            }
            return Err(-e);
        }
        if ret == 0 {
            return Err(-libc::ETIMEDOUT);
        }
        let mut c: u8 = 0;
        // SAFETY: c is a valid 1-byte buffer.
        let n = unsafe {
            libc::recv(
                fd,
                &mut c as *mut u8 as *mut libc::c_void,
                1,
                libc::MSG_DONTWAIT,
            )
        };
        if n == 0 {
            return Ok(0); // EOF
        }
        if n < 0 {
            let e = last_errno();
            if e == libc::EINTR || e == libc::EAGAIN {
                continue;
            }
            if e == libc::ECONNRESET {
                return Ok(0);
            }
            return Err(-e);
        }
        if c == b'\n' {
            return Ok(used);
        }
        buf[used] = c;
        used += 1;
    }
    Err(-libc::EMSGSIZE)
}

/// C `handoff_addr`: abstract-namespace sockaddr_un for the card name.
/// Returns None when the name does not fit sun_path (C returns 0).
fn handoff_addr(card_id: &str) -> Option<(libc::sockaddr_un, libc::socklen_t)> {
    let name = format!("{}{}", HANDOFF_PREFIX, card_id);
    let bytes = name.as_bytes();
    // sizeof(sun_path) - 1 = 107 usable bytes after the leading NUL.
    if bytes.is_empty() || bytes.len() > 107 {
        return None;
    }
    let mut addr: libc::sockaddr_un = unsafe { std::mem::zeroed() };
    addr.sun_family = libc::AF_UNIX as libc::sa_family_t;
    // SAFETY: sun_path is [u8; 108]; bytes.len() <= 107 written at offset 1
    // stays in bounds; the rest stays zero from the zeroed init.
    unsafe {
        std::ptr::copy_nonoverlapping(
            bytes.as_ptr(),
            addr.sun_path.as_mut_ptr().add(1) as *mut u8,
            bytes.len(),
        )
    };
    // offsetof(sockaddr_un, sun_path) == sizeof(sa_family_t) on Linux.
    let len = (std::mem::size_of::<libc::sa_family_t>() + 1 + bytes.len()) as libc::socklen_t;
    Some((addr, len))
}

// ---------------------------------------------------------------------------
// Requester side
// ---------------------------------------------------------------------------

/// C `everlive_handoff_connect`: connect to the current holder and read its
/// identity. Returns the stream plus the holder's peer info.
pub fn handoff_connect(
    card_id: &str,
) -> Result<(std::os::unix::net::UnixStream, HandoffPeer), i32> {
    if card_id.is_empty() {
        return Err(-libc::EINVAL);
    }
    let (addr, len) = handoff_addr(card_id).ok_or(-libc::ENAMETOOLONG)?;

    // SAFETY: socket(2) with valid arguments; the fd is checked before use.
    let fd = unsafe { libc::socket(libc::AF_UNIX, libc::SOCK_STREAM | libc::SOCK_CLOEXEC, 0) };
    if fd < 0 {
        return Err(-last_errno());
    }
    // SAFETY: addr is a valid sockaddr_un of the given length.
    let ret = unsafe {
        libc::connect(
            fd,
            &addr as *const libc::sockaddr_un as *const libc::sockaddr,
            len,
        )
    };
    if ret < 0 {
        let e = last_errno();
        close_fd(fd);
        return Err(if e == libc::ECONNREFUSED || e == libc::ENOENT {
            -libc::ENOENT
        } else {
            -e
        });
    }
    let cred = match peer_cred(fd) {
        Ok(c) => c,
        Err(e) => {
            close_fd(fd);
            return Err(e);
        }
    };
    let peer = fill_peer(cred.uid, cred.pid);
    // SAFETY: fd is a live connected socket owned by us; ownership moves
    // into the returned UnixStream.
    let stream = unsafe { std::os::unix::net::UnixStream::from_raw_fd(fd) };
    Ok((stream, peer))
}

/// C `everlive_handoff_request`: ask the holder to release the card.
///
/// Returns Ok(HANDOFF_RELEASED) when the holder sent RELEASED (keep the
/// stream open as the lease), Ok(HANDOFF_GONE) on EOF, Err(-EBUSY) when an
/// Engine refused a resume, Err(-EACCES) when denied, Err(-ETIMEDOUT) when
/// the holder accepted but did not release in time, Err(-EAGAIN) otherwise.
pub fn handoff_request(
    stream: &mut std::os::unix::net::UnixStream,
    resume: bool,
    timeout_ms: u64,
) -> Result<i32, i32> {
    let fd = stream.as_raw_fd();
    let line = if resume {
        "EVERLIVE-HANDOFF 1 resume\n"
    } else {
        "EVERLIVE-HANDOFF 1 take\n"
    };
    if send_line_fd(fd, line).is_err() {
        return Err(-libc::EAGAIN);
    }

    let mut buf = [0u8; HANDOFF_LINE_MAX];
    let n = match read_line_fd(fd, &mut buf, HANDOFF_HELLO_MS) {
        Ok(n) => n,
        Err(_) => return Err(-libc::EAGAIN),
    };
    if n == 0 {
        return Err(-libc::EAGAIN);
    }
    let first = &buf[..n];
    if first == b"DENIED" {
        return Err(-libc::EACCES);
    }
    if first == b"BUSY" {
        return Err(-libc::EBUSY);
    }
    if first != b"OK" {
        return Err(-libc::EAGAIN);
    }

    let n = match read_line_fd(fd, &mut buf, timeout_ms as i32) {
        Ok(n) => n,
        Err(e) if e == -libc::ETIMEDOUT => return Err(-libc::ETIMEDOUT),
        Err(_) => return Err(-libc::EAGAIN),
    };
    if n == 0 {
        return Ok(HANDOFF_GONE);
    }
    if &buf[..n] != b"RELEASED" {
        return Err(-libc::EAGAIN);
    }
    Ok(HANDOFF_RELEASED)
}

/// C `everlive_handoff_wait`: true when the peer is gone (EOF or read
/// error), false on timeout, on poll error, or when data is available.
pub fn handoff_wait(
    stream: &mut std::os::unix::net::UnixStream,
    timeout_ms: u64,
) -> Result<bool, i32> {
    let fd = stream.as_raw_fd();
    let mut pfd = libc::pollfd {
        fd,
        events: libc::POLLIN,
        revents: 0,
    };
    // SAFETY: pfd is a valid pollfd pointer.
    let ret = unsafe { libc::poll(&mut pfd, 1, timeout_ms as i32) };
    // C: `if (poll(...) <= 0) return 0;` — timeout AND error both mean
    // "not gone".
    if ret <= 0 {
        return Ok(false);
    }
    let mut buf = [0u8; 64];
    // SAFETY: buf is a valid 64-byte buffer.
    let n = unsafe {
        libc::recv(
            fd,
            buf.as_mut_ptr() as *mut libc::c_void,
            buf.len(),
            libc::MSG_DONTWAIT,
        )
    };
    if n > 0 {
        return Ok(false); // data available, peer still alive
    }
    if n < 0 {
        let e = last_errno();
        if e == libc::EAGAIN || e == libc::EINTR {
            return Ok(false);
        }
    }
    Ok(true) // EOF or read error: peer gone
}

// ---------------------------------------------------------------------------
// Holder side
// ---------------------------------------------------------------------------

/// C `struct everlive_handoff` node-permission snapshot, taken from
/// stat(access_node) in everlive_handoff_serve.
#[derive(Clone, Copy, Default)]
struct NodeAccess {
    have_node: bool,
    node_any: bool,
    node_group: bool,
    node_gid: libc::gid_t,
}

fn node_access(path: Option<&str>) -> NodeAccess {
    let mut out = NodeAccess::default();
    let Some(p) = path else { return out };
    let Ok(cstr) = std::ffi::CString::new(p) else {
        return out;
    };
    let mut st: libc::stat = unsafe { std::mem::zeroed() };
    // SAFETY: cstr is a valid C string; st is a valid out-pointer.
    if unsafe { libc::stat(cstr.as_ptr(), &mut st) } == 0 {
        out.have_node = true;
        let mode = st.st_mode;
        out.node_any = (mode & (libc::S_IROTH | libc::S_IWOTH)) == (libc::S_IROTH | libc::S_IWOTH);
        out.node_group =
            (mode & (libc::S_IRGRP | libc::S_IWGRP)) == (libc::S_IRGRP | libc::S_IWGRP);
        out.node_gid = st.st_gid;
    }
    out
}

/// C `peer_allowed`: "may this peer ask for the card?" — approximated by
/// "could it open the VFIO node itself": same real UID, root, a
/// world-accessible node, or membership in the node's group.
fn peer_allowed(node: &NodeAccess, fd: RawFd, cred: &libc::ucred) -> bool {
    // C uses getuid() (real UID), not geteuid().
    let my_uid = unsafe { libc::getuid() };
    if cred.uid == my_uid || cred.uid == 0 {
        return true;
    }
    if !node.have_node {
        return false;
    }
    if node.node_any {
        return true;
    }
    if !node.node_group {
        return false;
    }
    if cred.gid == node.node_gid {
        return true;
    }
    let mut groups: [libc::gid_t; HANDOFF_MAX_GROUPS] = [0; HANDOFF_MAX_GROUPS];
    let mut len: libc::socklen_t =
        (HANDOFF_MAX_GROUPS * std::mem::size_of::<libc::gid_t>()) as libc::socklen_t;
    // SAFETY: groups/len are valid out-pointers; fd is a valid socket.
    let r = unsafe {
        libc::getsockopt(
            fd,
            libc::SOL_SOCKET,
            SO_PEERGROUPS,
            groups.as_mut_ptr() as *mut libc::c_void,
            &mut len,
        )
    };
    if r < 0 {
        return false;
    }
    let count = len as usize / std::mem::size_of::<libc::gid_t>();
    groups[..count.min(HANDOFF_MAX_GROUPS)].contains(&node.node_gid)
}

/// State shared between the holder object and its thread (C `struct
/// everlive_handoff` fields accessed across threads).
struct Shared {
    card_id: String,
    role: HandoffRole,
    node: Mutex<NodeAccess>,
    wake_fd: Mutex<Option<RawFd>>,
    listen_fd: Mutex<RawFd>,
    pending_fd: Mutex<Option<RawFd>>,
    pending_peer: Mutex<Option<HandoffPeer>>,
    watchers: Mutex<Vec<RawFd>>,
    callback: Mutex<Option<Arc<dyn Fn() + Send + Sync>>>,
}

/// C `bind_listener`: nonblocking abstract-socket listener for the card.
fn bind_listener(card_id: &str) -> Result<RawFd, i32> {
    let (addr, len) = handoff_addr(card_id).ok_or(-libc::ENAMETOOLONG)?;
    // SAFETY: socket(2) with valid arguments.
    let fd = unsafe {
        libc::socket(
            libc::AF_UNIX,
            libc::SOCK_STREAM | libc::SOCK_CLOEXEC | libc::SOCK_NONBLOCK,
            0,
        )
    };
    if fd < 0 {
        return Err(-last_errno());
    }
    // SAFETY: addr is a valid sockaddr_un of the given length.
    let ret = unsafe {
        libc::bind(
            fd,
            &addr as *const libc::sockaddr_un as *const libc::sockaddr,
            len,
        )
    };
    if ret < 0 {
        let e = last_errno();
        close_fd(fd);
        return Err(-e);
    }
    // SAFETY: fd is a valid bound socket.
    if unsafe { libc::listen(fd, 8) } < 0 {
        let e = last_errno();
        close_fd(fd);
        return Err(-e);
    }
    Ok(fd)
}

/// C `wake_requested`: poll the wake eventfd with a timeout.
fn wake_requested(shared: &Shared, timeout_ms: i32) -> bool {
    let wake = *shared.wake_fd.lock().unwrap();
    let Some(wake_fd) = wake else { return false };
    let mut pfd = libc::pollfd {
        fd: wake_fd,
        events: libc::POLLIN,
        revents: 0,
    };
    // SAFETY: pfd is a valid pollfd pointer.
    (unsafe { libc::poll(&mut pfd, 1, timeout_ms) }) > 0
}

/// C `handle_client`: returns true when a take was accepted and the holder
/// thread should exit (the connection stays open as the pending fd).
fn handle_client(fd: RawFd, shared: &Shared) -> bool {
    let cred = match peer_cred(fd) {
        Ok(c) => c,
        Err(_) => {
            close_fd(fd);
            return false;
        }
    };
    {
        let node = *shared.node.lock().unwrap();
        if !peer_allowed(&node, fd, &cred) {
            let _ = send_line_fd(fd, "DENIED\n");
            close_fd(fd);
            return false;
        }
    }

    let mut buf = [0u8; HANDOFF_LINE_MAX];
    let n = match read_line_fd(fd, &mut buf, HANDOFF_HELLO_MS) {
        Ok(n) => n,
        Err(_) => {
            close_fd(fd);
            return false;
        }
    };
    if n == 0 {
        close_fd(fd);
        return false;
    }
    let line = &buf[..n];
    if !line.starts_with(HANDOFF_MAGIC.as_bytes()) {
        close_fd(fd);
        return false;
    }
    let rest = &line[HANDOFF_MAGIC.len()..];
    let resume = if rest == b"take" {
        false
    } else if rest == b"resume" {
        true
    } else {
        close_fd(fd);
        return false;
    };

    if resume && shared.role == HandoffRole::Engine {
        // Keep capturing; the peer learns from EOF when we are done.
        if send_line_fd(fd, "BUSY\n").is_err() {
            close_fd(fd);
            return false;
        }
        let mut watchers = shared.watchers.lock().unwrap();
        if watchers.len() < HANDOFF_MAX_WATCHERS {
            watchers.push(fd);
            return false; // fd ownership moved into watchers
        }
        drop(watchers);
        close_fd(fd);
        return false;
    }

    if send_line_fd(fd, "OK\n").is_err() {
        close_fd(fd);
        return false;
    }
    {
        *shared.pending_fd.lock().unwrap() = Some(fd);
        *shared.pending_peer.lock().unwrap() = Some(fill_peer(cred.uid, cred.pid));
    }
    let cb = shared.callback.lock().unwrap().clone();
    if let Some(cb) = cb {
        cb();
    }
    true // thread exits; fd stays open as the pending fd
}

/// C `handoff_thread`.
fn holder_thread(shared: Arc<Shared>) {
    loop {
        let listen_fd = *shared.listen_fd.lock().unwrap();
        let lfd = if listen_fd < 0 {
            // The previous holder may still own the name.
            match bind_listener(&shared.card_id) {
                Ok(fd) => {
                    *shared.listen_fd.lock().unwrap() = fd;
                    fd
                }
                Err(_) => {
                    if wake_requested(&shared, HANDOFF_REBIND_MS) {
                        break;
                    }
                    continue;
                }
            }
        } else {
            listen_fd
        };

        let wake_fd = match *shared.wake_fd.lock().unwrap() {
            Some(fd) => fd,
            None => break,
        };
        let mut pfds = [
            libc::pollfd {
                fd: lfd,
                events: libc::POLLIN,
                revents: 0,
            },
            libc::pollfd {
                fd: wake_fd,
                events: libc::POLLIN,
                revents: 0,
            },
        ];
        // SAFETY: pfds is a valid 2-element pollfd array.
        let ret = unsafe { libc::poll(pfds.as_mut_ptr(), 2, -1) };
        if ret < 0 {
            if last_errno() == libc::EINTR {
                continue;
            }
            break;
        }
        if pfds[1].revents != 0 {
            break;
        }
        if pfds[0].revents & libc::POLLIN == 0 {
            continue;
        }
        // SAFETY: lfd is a valid listening socket.
        let fd = unsafe {
            libc::accept4(
                lfd,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                libc::SOCK_CLOEXEC,
            )
        };
        if fd < 0 {
            continue;
        }
        if handle_client(fd, &shared) {
            break;
        }
    }
    // C: the thread returns without closing listen_fd; stop_thread closes
    // it after joining.
}

/// Holder-side handle (C `struct everlive_handoff`).
pub struct HandoffHolder {
    shared: Arc<Shared>,
    thread: Mutex<Option<std::thread::JoinHandle<()>>>,
}

impl HandoffHolder {
    /// C `everlive_handoff_init`.
    pub fn new(card_id: &str, role: HandoffRole) -> Result<Self, i32> {
        if card_id.is_empty() {
            return Err(-libc::EINVAL);
        }
        if card_id.len() >= HANDOFF_CARD_ID_MAX || handoff_addr(card_id).is_none() {
            return Err(-libc::ENAMETOOLONG);
        }
        Ok(HandoffHolder {
            shared: Arc::new(Shared {
                card_id: card_id.to_string(),
                role,
                node: Mutex::new(NodeAccess::default()),
                wake_fd: Mutex::new(None),
                listen_fd: Mutex::new(-1),
                pending_fd: Mutex::new(None),
                pending_peer: Mutex::new(None),
                watchers: Mutex::new(Vec::new()),
                callback: Mutex::new(None),
            }),
            thread: Mutex::new(None),
        })
    }

    pub fn card_id(&self) -> &str {
        &self.shared.card_id
    }

    pub fn set_callback(&mut self, cb: Arc<dyn Fn() + Send + Sync>) {
        *self.shared.callback.lock().unwrap() = Some(cb);
    }

    /// C `everlive_handoff_serve` without an access node.
    pub fn serve(&mut self) -> Result<(), i32> {
        self.serve_with_node(None)
    }

    /// C `everlive_handoff_serve`: snapshot the access node's permission
    /// bits (used by peer_allowed) and spawn the holder thread. Calling it
    /// twice is a no-op (C: thread_running -> return 0).
    pub fn serve_with_node(&mut self, access_node: Option<&str>) -> Result<(), i32> {
        if self.thread.lock().unwrap().is_some() {
            return Ok(());
        }
        *self.shared.node.lock().unwrap() = node_access(access_node);
        // SAFETY: eventfd(2) with valid flags.
        let wake_fd = unsafe { libc::eventfd(0, libc::EFD_CLOEXEC | libc::EFD_NONBLOCK) };
        if wake_fd < 0 {
            return Err(-last_errno());
        }
        *self.shared.wake_fd.lock().unwrap() = Some(wake_fd);
        let shared = Arc::clone(&self.shared);
        let handle = std::thread::spawn(move || holder_thread(shared));
        *self.thread.lock().unwrap() = Some(handle);
        Ok(())
    }

    /// C `everlive_handoff_pending`: true once a take has been accepted.
    pub fn pending(&self) -> bool {
        self.shared.pending_fd.lock().unwrap().is_some()
    }

    /// C `everlive_handoff_pending`'s peer out-param.
    pub fn pending_peer(&self) -> Option<HandoffPeer> {
        self.shared.pending_peer.lock().unwrap().clone()
    }

    /// C `stop_thread`: wake the holder thread, join it, then close the
    /// wake fd, the listener and all watcher connections (watchers see
    /// EOF). Idempotent.
    fn stop_thread(&self) {
        let handle = self.thread.lock().unwrap().take();
        if let Some(h) = handle {
            if let Some(wake_fd) = *self.shared.wake_fd.lock().unwrap() {
                let one: u64 = 1;
                // SAFETY: one is a valid 8-byte buffer; wake_fd is a live
                // eventfd (closed only after the join below).
                unsafe {
                    libc::write(
                        wake_fd,
                        &one as *const u64 as *const libc::c_void,
                        std::mem::size_of::<u64>(),
                    )
                };
            }
            let _ = h.join();
        }
        if let Some(wake_fd) = self.shared.wake_fd.lock().unwrap().take() {
            close_fd(wake_fd);
        }
        let listen_fd = {
            let mut lfd = self.shared.listen_fd.lock().unwrap();
            std::mem::replace(&mut *lfd, -1)
        };
        if listen_fd >= 0 {
            close_fd(listen_fd);
        }
        let watchers = std::mem::take(&mut *self.shared.watchers.lock().unwrap());
        for fd in watchers {
            close_fd(fd);
        }
    }

    /// C `everlive_handoff_release`: stop the thread (freeing the socket
    /// name and EOF-ing watchers), then send RELEASED on the pending
    /// connection and return it as the lease stream (kept open by the
    /// caller across the re-exec, like C returns the fd).
    pub fn release(&self) -> Result<std::os::unix::net::UnixStream, i32> {
        self.stop_thread();
        let fd = self.shared.pending_fd.lock().unwrap().take();
        let Some(fd) = fd else {
            return Err(-libc::ENOENT);
        };
        if send_line_fd(fd, "RELEASED\n").is_err() {
            close_fd(fd);
            return Err(-libc::EIO);
        }
        // SAFETY: fd is a live connected socket owned by us; ownership
        // moves into the returned UnixStream (C returns the raw fd).
        Ok(unsafe { std::os::unix::net::UnixStream::from_raw_fd(fd) })
    }

    /// C `everlive_handoff_stop`: stop the thread and close the pending
    /// connection WITHOUT RELEASED (the requester sees EOF -> GONE).
    pub fn stop(&self) {
        self.stop_thread();
        if let Some(fd) = self.shared.pending_fd.lock().unwrap().take() {
            close_fd(fd);
        }
    }
}

impl Drop for HandoffHolder {
    fn drop(&mut self) {
        self.stop();
    }
}

// ---------------------------------------------------------------------------
// Paused-state marker for UIs
// ---------------------------------------------------------------------------

/// C `validate_state_card_id`.
fn validate_state_card_id(card_id: Option<&str>) -> i32 {
    let Some(id) = card_id else { return 0 };
    if id.is_empty() {
        return 0;
    }
    if id.contains('/') || id == "." || id == ".." {
        return -libc::EINVAL;
    }
    if id.len() >= HANDOFF_CARD_ID_MAX {
        return -libc::ENAMETOOLONG;
    }
    0
}

/// C `everlive_handoff_state_path_for`.
pub fn handoff_state_path_for(card_id: Option<&str>, buf: &mut [u8]) -> i32 {
    if buf.is_empty() {
        return -libc::EINVAL;
    }
    let ret = validate_state_card_id(card_id);
    if ret < 0 {
        return ret;
    }
    let mut dir_buf = [0u8; crate::ipc::IPC_PATH_MAX];
    let ret = crate::ipc::ipc_runtime_dir(&mut dir_buf);
    if ret != 0 {
        return ret;
    }
    let end = dir_buf
        .iter()
        .position(|&b| b == 0)
        .unwrap_or(dir_buf.len());
    let dir = String::from_utf8_lossy(&dir_buf[..end]).into_owned();
    let path = match card_id {
        Some(id) if !id.is_empty() => format!("{}/{}.{}", dir, HANDOFF_STATE_NAME, id),
        _ => format!("{}/{}", dir, HANDOFF_STATE_NAME),
    };
    let bytes = path.as_bytes();
    if bytes.len() >= buf.len() {
        return -libc::ENAMETOOLONG;
    }
    buf[..bytes.len()].copy_from_slice(bytes);
    buf[bytes.len()] = 0;
    0
}

/// C `everlive_handoff_state_path`.
pub fn handoff_state_path(buf: &mut [u8]) -> i32 {
    handoff_state_path_for(None, buf)
}

/// C `state_write_path`: write the marker via a tmp file + rename, with
/// the C content format "pid=%d\nholder_uid=%u\nholder=%s\ncard=%s\n".
fn state_write_path(
    path_card_id: Option<&str>,
    record_card_id: Option<&str>,
    holder: &HandoffPeer,
) -> i32 {
    let mut dir_buf = [0u8; crate::ipc::IPC_PATH_MAX];
    let ret = crate::ipc::ipc_prepare_runtime_dir(&mut dir_buf);
    if ret != 0 {
        return ret;
    }
    let mut path_buf = [0u8; crate::ipc::IPC_PATH_MAX + HANDOFF_CARD_ID_MAX + 32];
    let ret = handoff_state_path_for(path_card_id, &mut path_buf);
    if ret != 0 {
        return ret;
    }
    let end = path_buf
        .iter()
        .position(|&b| b == 0)
        .unwrap_or(path_buf.len());
    let path = String::from_utf8_lossy(&path_buf[..end]).into_owned();
    let tmp = format!("{}.tmp", path);
    let content = format!(
        "pid={}\nholder_uid={}\nholder={}\ncard={}\n",
        std::process::id(),
        holder.uid,
        holder.name,
        record_card_id.unwrap_or("")
    );
    // C: fopen(tmp, "we") — std files are CLOEXEC by default on Unix.
    let write_result = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .open(&tmp)
        .and_then(|mut f| f.write_all(content.as_bytes()));
    if let Err(e) = write_result {
        let _ = std::fs::remove_file(&tmp);
        return -e.raw_os_error().unwrap_or(libc::EIO);
    }
    if let Err(e) = std::fs::rename(&tmp, &path) {
        let _ = std::fs::remove_file(&tmp);
        return -e.raw_os_error().unwrap_or(libc::EIO);
    }
    0
}

/// C `everlive_handoff_state_write`: marker path WITHOUT the card suffix,
/// content records the card id.
pub fn handoff_state_write(card_id: Option<&str>, holder: &HandoffPeer) -> i32 {
    state_write_path(None, card_id, holder)
}

/// C `everlive_handoff_state_write_for`: marker path WITH the card suffix.
pub fn handoff_state_write_for(card_id: &str, holder: &HandoffPeer) -> i32 {
    state_write_path(Some(card_id), Some(card_id), holder)
}

/// C `everlive_handoff_state_clear_for` (None = the unsuffixed path, like
/// `everlive_handoff_state_clear`).
pub fn handoff_state_clear(card_id: Option<&str>) {
    let mut path_buf = [0u8; crate::ipc::IPC_PATH_MAX + HANDOFF_CARD_ID_MAX + 32];
    if handoff_state_path_for(card_id, &mut path_buf) == 0 {
        let end = path_buf
            .iter()
            .position(|&b| b == 0)
            .unwrap_or(path_buf.len());
        let path = String::from_utf8_lossy(&path_buf[..end]).into_owned();
        let _ = std::fs::remove_file(&path);
    }
}
