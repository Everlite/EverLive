//! Port of `gc573_streamer_led.c` — LED worker/daemon, cross-user handoff,
//! and the standby screen.
//!
//! Deviations forced by earlier port decisions (all documented at the use
//! site):
//! - C's `g_handoff_lease_fd` is a raw fd kept open for the capture
//!   session; the Rust core handoff API uses `UnixStream`, so the stream
//!   itself is stored in `HANDOFF_LEASE` and `HANDOFF_LEASE_FD` mirrors
//!   its fd number for C-parity readers.
//! - C's `g_standby_sink` aliases the one global sink (see
//!   `streamer::output` module docs); the standby functions read the global
//!   sink under `V4L2_LOCK` in brief snapshots and never hold the lock
//!   across a guarded call (std Mutex is not reentrant).
//! - `start_led_daemon` forks; the child path uses only pre-built
//!   CStrings and libc calls (no allocation after fork), which is strictly
//!   safer than the C child (which snprintf's after fork) and
//!   behavior-identical. `execl` is replaced by `execv` with a pre-built
//!   argv array — execl only builds argv, so the exec'd image is the same.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard};

use everlive_core::handoff::{
    handoff_connect, handoff_request, handoff_state_clear, handoff_state_write, handoff_wait,
    HandoffPeer, HANDOFF_GONE, HANDOFF_RELEASED,
};
use everlive_core::nosignal::{NoSignal, NO_SIGNAL_DEFAULT_HEIGHT, NO_SIGNAL_DEFAULT_WIDTH};
use everlive_core::Bar0;

use crate::hw;
use crate::vfio::{gc573_vfio_keep_fds, gc573_vfio_prepare_inherit, Gc573VfioCtx};

use super::output::{v4l2_sink_configure_guarded, v4l2_sink_write_guarded};
use super::sdl::ensure_texture;
use super::sdl_ffi::*;
use super::{
    led_mode, now_ms, v4l2_lock, StreamLedMode, EVER_STREAMED, HANDOFF_LEASE_FD,
    HANDOFF_RESUME_GRACE_MS, HANDOFF_TAKEBACK, LED_B, LED_G, LED_MODE_RAW, LED_PACKED, LED_R,
    LOOP_START_MS, RUNNING, SINK_STARTUP_GRACE_MS, STANDBY_INTERVAL_MS,
};

const RAINBOW_SATURATION: u32 = 150;
const RAINBOW_VALUE_MIN: u32 = 150;
const RAINBOW_VALUE_MAX: u32 = 205;

/// `led_mode_set()`.
pub fn led_mode_set(mode: StreamLedMode) {
    LED_MODE_RAW.store(mode as i32, Ordering::Relaxed);
}

/// `led_publish_rgb()` — pack the current r/g/b into `g_led_packed`.
pub fn led_publish_rgb() {
    let packed = ((LED_R.load(Ordering::Relaxed) as u32) << 16)
        | ((LED_G.load(Ordering::Relaxed) as u32) << 8)
        | (LED_B.load(Ordering::Relaxed) as u32);
    LED_PACKED.store(packed, Ordering::Relaxed);
}

/// The held handoff lease (C: `g_handoff_lease_fd`). See module docs.
pub static HANDOFF_LEASE: Mutex<Option<std::os::unix::net::UnixStream>> = Mutex::new(None);

fn lease_lock() -> MutexGuard<'static, Option<std::os::unix::net::UnixStream>> {
    HANDOFF_LEASE.lock().unwrap_or_else(|e| e.into_inner())
}

/// Store the lease stream and mirror its fd into `HANDOFF_LEASE_FD`.
fn handoff_lease_store(stream: std::os::unix::net::UnixStream) {
    use std::os::unix::io::AsRawFd;
    let fd = stream.as_raw_fd();
    *lease_lock() = Some(stream);
    HANDOFF_LEASE_FD.store(fd, Ordering::Relaxed);
}

/// Take the lease stream out (drops it = close(fd)) and reset the mirror.
/// Used by the main-loop cleanup (C: `close(g_handoff_lease_fd)`).
pub fn handoff_lease_take() -> Option<std::os::unix::net::UnixStream> {
    HANDOFF_LEASE_FD.store(-1, Ordering::Relaxed);
    lease_lock().take()
}

/// `handoff_request_cb()` — the holder-side request callback: stop running.
pub extern "C" fn handoff_request_cb(_user: *mut libc::c_void) {
    RUNNING.store(0, Ordering::Relaxed);
}

extern "C" fn handoff_sig_handler(_sig: libc::c_int) {
    RUNNING.store(0, Ordering::Relaxed);
}

extern "C" fn handoff_takeback_handler(_sig: libc::c_int) {
    HANDOFF_TAKEBACK.store(1, Ordering::Relaxed);
}

/// `handoff_pause()` — wait without the card until the peer is done (or
/// SIGUSR1 asks for it back), then re-exec. Never returns.
///
/// # Safety
/// `argv` must be a valid NULL-terminated argv array (the process's original
/// main argv), exactly as C's `char **argv`.
pub unsafe fn handoff_pause(
    argv: *const *mut libc::c_char,
    card_id: &str,
    stream: std::os::unix::net::UnixStream,
    holder: &HandoffPeer,
) -> ! {
    let mut takeback = false;
    let mut grace_ms: i64 = HANDOFF_RESUME_GRACE_MS as i64;

    HANDOFF_TAKEBACK.store(0, Ordering::Relaxed);
    RUNNING.store(1, Ordering::Relaxed);
    // SAFETY: plain signal() with extern "C" handlers that only do
    // lock-free atomic stores (signal-safe on Linux).
    unsafe {
        libc::signal(libc::SIGINT, handoff_sig_handler as *const () as usize);
        libc::signal(libc::SIGTERM, handoff_sig_handler as *const () as usize);
        libc::signal(
            libc::SIGUSR1,
            handoff_takeback_handler as *const () as usize,
        );
    }

    let _ = handoff_state_write(Some(card_id), holder);
    println!(
        "[HANDOFF] Paused: the capture card is in use by user '{}'.",
        holder.name
    );
    println!(
        "[HANDOFF] Capture resumes automatically when they finish; send SIGUSR1 to take the card back now."
    );
    let _ = std::io::Write::flush(&mut std::io::stdout());

    let mut stream = stream;
    while RUNNING.load(Ordering::Relaxed) != 0 && HANDOFF_TAKEBACK.load(Ordering::Relaxed) == 0 {
        // C: `if (everlive_handoff_wait(fd, 500)) break;` — any nonzero
        // return (peer gone OR negative error) breaks the loop.
        match handoff_wait(&mut stream, 500) {
            Ok(false) => {}
            Ok(true) | Err(_) => break,
        }
    }
    if RUNNING.load(Ordering::Relaxed) != 0 && HANDOFF_TAKEBACK.load(Ordering::Relaxed) != 0 {
        takeback = true;
    }

    // The other engine often restarts right away (a Gaming <-> Studio
    // switch does). Give it a moment to come back before reclaiming.
    while RUNNING.load(Ordering::Relaxed) != 0 && !takeback && grace_ms > 0 {
        // SAFETY: plain usleep.
        unsafe { libc::usleep(100_000) };
        grace_ms -= 100;
        if HANDOFF_TAKEBACK.load(Ordering::Relaxed) != 0 {
            takeback = true;
        }
    }

    handoff_state_clear(None);
    drop(stream); // C: close(fd)
    if RUNNING.load(Ordering::Relaxed) == 0 {
        println!("[HANDOFF] Stopped while paused.");
        // SAFETY: plain exit.
        unsafe { libc::exit(0) };
    }

    if takeback {
        // SAFETY: static string.
        unsafe { libc::unsetenv(b"EVERLIVE_HANDOFF_RESUME\0".as_ptr() as *const libc::c_char) };
        println!("[HANDOFF] Taking the capture card back...");
    } else {
        // SAFETY: static strings.
        unsafe {
            libc::setenv(
                b"EVERLIVE_HANDOFF_RESUME\0".as_ptr() as *const libc::c_char,
                b"1\0".as_ptr() as *const libc::c_char,
                1,
            )
        };
        println!("[HANDOFF] Capture card is free again; resuming...");
    }
    let _ = std::io::Write::flush(&mut std::io::stdout());
    let _ = std::io::Write::flush(&mut std::io::stderr());

    // SAFETY: restore default disposition.
    unsafe { libc::signal(libc::SIGUSR1, libc::SIG_DFL) };
    mark_extra_fds_close_on_exec(-1, -1, -1);
    // SAFETY: argv contract from the function docs; /proc/self/exe is a
    // valid path while the process lives.
    unsafe {
        libc::execv(
            b"/proc/self/exe\0".as_ptr() as *const libc::c_char,
            argv as *const *const libc::c_char,
        )
    };
    // Only reached on exec failure.
    let err = std::io::Error::last_os_error();
    eprintln!("[HANDOFF] Restart failed: {}", err);
    // SAFETY: plain exit.
    unsafe { libc::exit(1) };
}

/// `handoff_claim()` — ask whoever holds `card_id` to release it.
///
/// Returns 0 when the card was handed over, -ENOENT when nobody is
/// listening and another negative errno when the holder keeps it. In
/// resume mode a refusal parks this process in `handoff_pause` instead of
/// returning.
///
/// # Safety
/// `argv` must be a valid NULL-terminated argv array (passed through to
/// `handoff_pause` on the -EBUSY path).
pub unsafe fn handoff_claim(argv: *const *mut libc::c_char, card_id: &str, resume: bool) -> i32 {
    let (mut stream, holder) = match handoff_connect(card_id) {
        Ok(v) => v,
        Err(e) => return e,
    };

    // SAFETY: plain getuid.
    let uid = unsafe { libc::getuid() } as u32;
    if holder.uid == uid && std::env::var_os("EVERLIVE_HANDOFF_SAME_USER").is_none() {
        // Same user: keep the old "second instance fails" behaviour.
        // EVERLIVE_HANDOFF_SAME_USER=1 lifts this for testing the handoff
        // with a single account.
        drop(stream);
        return -libc::EEXIST;
    }

    println!(
        "[HANDOFF] Capture card is in use by user '{}'; {}",
        holder.name,
        if resume {
            "checking whether it is free..."
        } else {
            "asking them to release it..."
        }
    );
    let _ = std::io::Write::flush(&mut std::io::stdout());

    let ret = match handoff_request(&mut stream, resume, super::HANDOFF_RELEASE_TIMEOUT_MS) {
        Ok(HANDOFF_RELEASED) => {
            handoff_lease_store(stream);
            println!("[HANDOFF] '{}' released the capture card.", holder.name);
            return 0;
        }
        Ok(HANDOFF_GONE) => {
            drop(stream);
            println!("[HANDOFF] '{}' released the capture card.", holder.name);
            return 0;
        }
        Ok(other) => other,
        Err(e) if e == -libc::EBUSY => {
            // Never returns (re-execs or exits).
            unsafe { handoff_pause(argv, card_id, stream, &holder) };
        }
        Err(e) => {
            if e == -libc::EACCES {
                eprintln!(
                    "[HANDOFF] '{}' refused: this user has no access to the card's VFIO group.",
                    holder.name
                );
            } else if e == -libc::ETIMEDOUT {
                eprintln!(
                    "[HANDOFF] '{}' did not release the card in time.",
                    holder.name
                );
            }
            e
        }
    };
    drop(stream); // C: close(fd)
    ret
}

/// Mirror of C `strtoul(hex, &end, 16)` restricted to the exact call
/// pattern in `parse_led_color`: `hex` is 6 bytes, `hex[0]` is already
/// verified to be a hex digit, and the result must consume the whole
/// string (`*end == '\0'`). glibc consumes an optional "0x"/"0X" prefix
/// when a hex digit follows it — that quirk is preserved (C accepts the
/// bare spec "0x1234" and "#0x1234").
fn c_strtoul_hex6(hex: &str) -> Option<u32> {
    let b = hex.as_bytes();
    if b.len() != 6 || !b[0].is_ascii_hexdigit() {
        return None;
    }
    let digits: &[u8] =
        if b[0] == b'0' && (b[1] == b'x' || b[1] == b'X') && b[2].is_ascii_hexdigit() {
            &b[2..]
        } else {
            b
        };
    if !digits.iter().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    // At most 6 hex digits: always fits u32.
    u32::from_str_radix(std::str::from_utf8(digits).ok()?, 16).ok()
}

/// `parse_led_color()` — parse a colour spec, setting the LED mode as a
/// side effect exactly like C. Returns the (r, g, b) on success.
pub fn parse_led_color(spec: &str) -> Option<(u8, u8, u8)> {
    const NAMES: [(&str, u8, u8, u8); 8] = [
        ("off", 0x00, 0x00, 0x00),
        ("blue", 0x00, 0x00, 0xff),
        ("green", 0x00, 0xff, 0x00),
        ("red", 0xff, 0x00, 0x00),
        ("cyan", 0x00, 0xcc, 0xff),
        ("magenta", 0xff, 0x00, 0xff),
        ("yellow", 0xff, 0xff, 0x00),
        ("white", 0xff, 0xff, 0xff),
    ];

    if spec.is_empty() {
        return None;
    }

    if spec.eq_ignore_ascii_case("wave") || spec.eq_ignore_ascii_case("softdream") {
        led_mode_set(StreamLedMode::Wave);
        return Some((0xa8, 0x55, 0xf7));
    }
    if spec.eq_ignore_ascii_case("rainbow") || spec.eq_ignore_ascii_case("cycle") {
        led_mode_set(StreamLedMode::Rainbow);
        return Some((0x00, 0xcc, 0xff));
    }
    led_mode_set(StreamLedMode::Static);

    for (name, r, g, b) in NAMES {
        if spec.eq_ignore_ascii_case(name) {
            return Some((r, g, b));
        }
    }

    let bytes = spec.as_bytes();
    let hex: &str = if bytes[0] == b'#' {
        &spec[1..]
    } else if bytes[0] == b'0' && bytes.len() > 1 && (bytes[1] == b'x' || bytes[1] == b'X') {
        &spec[2..]
    } else if bytes.len() == 6 {
        spec // bare RRGGBB is accepted too
    } else {
        return None;
    };

    let value = c_strtoul_hex6(hex)?;
    Some((
        ((value >> 16) & 0xff) as u8,
        ((value >> 8) & 0xff) as u8,
        (value & 0xff) as u8,
    ))
}

/// `run_cmd_quiet()` — posix_spawn with stdout/stderr redirected to
/// /dev/null, then waitpid (EINTR-refried), like C.
fn run_cmd_quiet(argv: &[*const libc::c_char]) {
    // SAFETY: all pointers are pre-built valid C strings / arrays; the
    // file-actions functions are used exactly per their contract.
    unsafe {
        let mut actions: libc::posix_spawn_file_actions_t = std::mem::zeroed();
        if libc::posix_spawn_file_actions_init(&mut actions) != 0 {
            return;
        }
        let devnull = b"/dev/null\0".as_ptr() as *const libc::c_char;
        if libc::posix_spawn_file_actions_addopen(
            &mut actions,
            libc::STDOUT_FILENO,
            devnull,
            libc::O_WRONLY,
            0,
        ) != 0
            || libc::posix_spawn_file_actions_addopen(
                &mut actions,
                libc::STDERR_FILENO,
                devnull,
                libc::O_WRONLY,
                0,
            ) != 0
        {
            libc::posix_spawn_file_actions_destroy(&mut actions);
            return;
        }
        let mut pid: libc::pid_t = 0;
        if libc::posix_spawnp(
            &mut pid,
            argv[0],
            &actions,
            std::ptr::null(),
            argv.as_ptr() as *const *mut libc::c_char,
            libc::environ,
        ) == 0
        {
            let mut status: libc::c_int = 0;
            while libc::waitpid(pid, &mut status, 0) < 0
                && std::io::Error::last_os_error().raw_os_error() == Some(libc::EINTR)
            {}
        }
        libc::posix_spawn_file_actions_destroy(&mut actions);
    }
}

/// `stop_led_daemon()` — best-effort stop of a systemd --user unit or a
/// directly-running daemon.
pub fn stop_led_daemon() {
    let systemctl: [*const libc::c_char; 5] = [
        b"systemctl\0".as_ptr() as *const libc::c_char,
        b"--user\0".as_ptr() as *const libc::c_char,
        b"stop\0".as_ptr() as *const libc::c_char,
        b"everlive-userd\0".as_ptr() as *const libc::c_char,
        std::ptr::null(),
    ];
    let pkill: [*const libc::c_char; 4] = [
        b"pkill\0".as_ptr() as *const libc::c_char,
        b"-x\0".as_ptr() as *const libc::c_char,
        b"everlive_userd\0".as_ptr() as *const libc::c_char,
        std::ptr::null(),
    ];
    run_cmd_quiet(&systemctl);
    run_cmd_quiet(&pkill);
}

/// `mark_extra_fds_close_on_exec()` — set FD_CLOEXEC on every inherited
/// descriptor except stdin/stdout/stderr, the /proc/self/fd directory fd
/// itself, and the three keep fds.
fn mark_extra_fds_close_on_exec(keep_a: i32, keep_b: i32, keep_c: i32) {
    // SAFETY: opendir/readdir/dirfd/fcntl/closedir used per their contracts;
    // d_name is a NUL-terminated array inside the dirent.
    unsafe {
        let dir = libc::opendir(b"/proc/self/fd\0".as_ptr() as *const libc::c_char);
        if dir.is_null() {
            return;
        }
        let dir_fd = libc::dirfd(dir);
        loop {
            let entry = libc::readdir(dir);
            if entry.is_null() {
                break;
            }
            let name = (*entry).d_name.as_ptr();
            let mut end: *mut libc::c_char = std::ptr::null_mut();
            let fd = libc::strtol(name, &mut end, 10);
            // C: `if (*end != '\0' || fd <= 2 || fd > INT_MAX) continue;`
            if *end != 0 || fd <= 2 || fd > libc::c_int::MAX as i64 {
                continue;
            }
            let fd = fd as i32;
            if fd == dir_fd || fd == keep_a || fd == keep_b || fd == keep_c {
                continue;
            }
            let flags = libc::fcntl(fd, libc::F_GETFD);
            if flags >= 0 {
                libc::fcntl(fd, libc::F_SETFD, flags | libc::FD_CLOEXEC);
            }
        }
        libc::closedir(dir);
    }
}

/// `start_led_daemon()` — fork a detached `everlive_userd --inherit` child
/// that keeps refreshing the LED after the streamer exits.
///
/// # Safety
/// `ctx` must be a live VFIO context whose fds are inherited by the child.
pub unsafe fn start_led_daemon(ctx: *mut Gc573VfioCtx, handoff: bool) -> bool {
    // Build the executable path: /proc/self/exe with the basename replaced
    // by "everlive_userd" (C: readlink + strrchr + memcpy dance).
    let mut exe_buf = vec![0u8; libc::PATH_MAX as usize];
    // SAFETY: exe_buf is a valid writable buffer of PATH_MAX bytes.
    let len = unsafe {
        libc::readlink(
            b"/proc/self/exe\0".as_ptr() as *const libc::c_char,
            exe_buf.as_mut_ptr() as *mut libc::c_char,
            exe_buf.len() - 1,
        )
    };
    if len < 0 {
        return false;
    }
    let len = len as usize;
    exe_buf[len] = 0;
    let exe_str = String::from_utf8_lossy(&exe_buf[..len]).into_owned();
    let Some(slash) = exe_str.rfind('/') else {
        return false;
    };
    // C: if ((slash - exe) + 1 + sizeof("everlive_userd") > sizeof(exe)) return false;
    if slash + 1 + "everlive_userd".len() + 1 > libc::PATH_MAX as usize {
        return false;
    }
    let exe_path = format!("{}everlive_userd", &exe_str[..slash + 1]);
    let exe_c = match std::ffi::CString::new(exe_path) {
        Ok(c) => c,
        Err(_) => return false,
    };
    // SAFETY: access() with a valid C string.
    if unsafe { libc::access(exe_c.as_ptr(), libc::X_OK) } != 0 {
        return false;
    }

    // handoff=false is the early exit path: the parent keeps its BAR, IRQ
    // and DMA mappings for another few milliseconds while the daemon starts
    // refreshing the LED. handoff=true is the late/diagnostic path: drop
    // those resources before exec so the child can own them.
    // SAFETY: ctx contract from the function docs.
    unsafe {
        if handoff {
            gc573_vfio_prepare_inherit(&mut *ctx);
        } else {
            gc573_vfio_keep_fds(&*ctx);
        }
    }

    // Pre-build every argument BEFORE fork so the child never allocates
    // (stricter than C, which snprintf's after fork; same exec'd image).
    // SAFETY: ctx contract.
    let (container_fd, group_fd, device_fd, bar_offset, bar_size) = unsafe {
        (
            (*ctx).container_fd,
            (*ctx).group_fd,
            (*ctx).device_fd,
            (*ctx).bar0_offset,
            (*ctx).bar0_size,
        )
    };
    let args_common: Vec<std::ffi::CString> = [
        "everlive_userd".to_string(),
        "--inherit".to_string(),
        format!("{}", container_fd),
        format!("{}", group_fd),
        format!("{}", device_fd),
        format!("{}", bar_offset),
        format!("{}", bar_size),
    ]
    .iter()
    .map(|s| std::ffi::CString::new(s.as_str()).expect("no interior NUL"))
    .collect();
    let mode_args: Vec<std::ffi::CString> = match led_mode() {
        StreamLedMode::Wave => vec![std::ffi::CString::new("--wave").unwrap()],
        StreamLedMode::Rainbow => vec![std::ffi::CString::new("--rainbow").unwrap()],
        StreamLedMode::Static => [
            "--color".to_string(),
            format!("{}", LED_R.load(Ordering::Relaxed)),
            format!("{}", LED_G.load(Ordering::Relaxed)),
            format!("{}", LED_B.load(Ordering::Relaxed)),
        ]
        .iter()
        .map(|s| std::ffi::CString::new(s.as_str()).expect("no interior NUL"))
        .collect(),
    };
    let mut argv: Vec<*const libc::c_char> = args_common.iter().map(|c| c.as_ptr()).collect();
    argv.extend(mode_args.iter().map(|c| c.as_ptr()));
    argv.push(std::ptr::null());

    // SAFETY: fork with a child path that only calls async-signal-safe-ish
    // libc functions on pre-built data (setsid, the /proc/self/fd scan —
    // same hazard profile as the C child, which also opendir's after fork —
    // and execv). No Rust allocation or locking in the child.
    let pid = unsafe { libc::fork() };
    if pid < 0 {
        return false;
    }
    if pid == 0 {
        // Child.
        // SAFETY: see above; all data pre-built before fork.
        unsafe {
            libc::setsid();
            mark_extra_fds_close_on_exec(container_fd, group_fd, device_fd);
            libc::execv(exe_c.as_ptr(), argv.as_ptr());
            libc::_exit(127);
        }
    }

    if handoff {
        // SAFETY: ctx contract; fds are owned by ctx and closed exactly
        // once here (C does the same and sets them to -1).
        unsafe {
            libc::close((*ctx).container_fd);
            libc::close((*ctx).group_fd);
            libc::close((*ctx).device_fd);
            (*ctx).container_fd = -1;
            (*ctx).group_fd = -1;
            (*ctx).device_fd = -1;
        }
    }
    true
}

/// `hsv_to_rgb()` — integer HSV→RGB with the C operation order and
/// integer promotions (all arithmetic in u32, truncating division).
fn hsv_to_rgb(hue: u32, sat: u8, val: u8, r: &mut u8, g: &mut u8, b: &mut u8) {
    let region = (hue >> 8) % 6;
    let rem = hue & 0xff;
    let sat = sat as u32;
    let val = val as u32;
    let p = ((val * (255 - sat)) / 255) as u8;
    let q = ((val * (255 - (sat * rem) / 255)) / 255) as u8;
    let t = ((val * (255 - (sat * (255 - rem)) / 255)) / 255) as u8;
    let val8 = val as u8;

    match region {
        0 => {
            *r = val8;
            *g = t;
            *b = p;
        }
        1 => {
            *r = q;
            *g = val8;
            *b = p;
        }
        2 => {
            *r = p;
            *g = val8;
            *b = t;
        }
        3 => {
            *r = p;
            *g = q;
            *b = val8;
        }
        4 => {
            *r = t;
            *g = p;
            *b = val8;
        }
        _ => {
            *r = val8;
            *g = p;
            *b = q;
        }
    }
}

/// `rainbow_tick()` — breathing rainbow colour for `elapsed_ms`.
fn rainbow_tick(elapsed_ms: u64, cycle_ms: u32, r: &mut u8, g: &mut u8, b: &mut u8) {
    let pos: u32 = if cycle_ms != 0 {
        (elapsed_ms % cycle_ms as u64) as u32
    } else {
        0
    };
    let hue: u32 = ((pos as u64 * 1536) / cycle_ms as u64) as u32;
    let mut half = cycle_ms / 2;
    if half == 0 {
        half = 1;
    }

    let level: u32 = (((pos % half) as u64 * 255) / half as u64) as u32;
    let breath: u32 = if level <= 127 {
        level * 2
    } else {
        (255 - level) * 2
    };
    let val: u32 = RAINBOW_VALUE_MIN + ((RAINBOW_VALUE_MAX - RAINBOW_VALUE_MIN) * breath) / 255;

    hsv_to_rgb(hue, RAINBOW_SATURATION as u8, val as u8, r, g, b);
}

/// `wave_tick()` — five zone colours offset by cycle_ms/5 each.
fn wave_tick(elapsed_ms: u64, cycle_ms: u32, colors: &mut [u32; 5]) {
    for (i, c) in colors.iter_mut().enumerate() {
        let zone_elapsed = elapsed_ms + ((i as u64) * cycle_ms as u64) / 5;
        let (mut r, mut g, mut b) = (0u8, 0u8, 0u8);
        rainbow_tick(zone_elapsed, cycle_ms, &mut r, &mut g, &mut b);
        *c = ((r as u32) << 16) | ((g as u32) << 8) | (b as u32);
    }
}

/* Differential/test hooks (C: static functions) */

#[doc(hidden)]
pub fn hsv_to_rgb_for_test(hue: u32, sat: u8, val: u8) -> (u8, u8, u8) {
    let (mut r, mut g, mut b) = (0u8, 0u8, 0u8);
    hsv_to_rgb(hue, sat, val, &mut r, &mut g, &mut b);
    (r, g, b)
}

#[doc(hidden)]
pub fn rainbow_tick_for_test(elapsed_ms: u64, cycle_ms: u32) -> (u8, u8, u8) {
    let (mut r, mut g, mut b) = (0u8, 0u8, 0u8);
    rainbow_tick(elapsed_ms, cycle_ms, &mut r, &mut g, &mut b);
    (r, g, b)
}

#[doc(hidden)]
pub fn wave_tick_for_test(elapsed_ms: u64, cycle_ms: u32) -> [u32; 5] {
    let mut colors = [0u32; 5];
    wave_tick(elapsed_ms, cycle_ms, &mut colors);
    colors
}

/* LED worker thread (C: static pthread_t g_led_thread, g_led_thread_running,
 * g_led_stop) */

static LED_STOP: AtomicBool = AtomicBool::new(false);
static LED_THREAD_RUNNING: AtomicBool = AtomicBool::new(false);
static LED_THREAD: Mutex<Option<std::thread::JoinHandle<()>>> = Mutex::new(None);

/// Send wrapper for the ctx pointer passed to the LED worker.
///
/// SAFETY: the pointer is stored before the thread is spawned and only
/// dereferenced by the worker while it runs; `stop_led_worker` joins the
/// thread before the owner (main loop) tears the VFIO context down — the
/// same contract as C's `led_worker(void *arg)`.
struct LedCtx(*mut Gc573VfioCtx);
unsafe impl Send for LedCtx {}

fn led_worker(ctx: LedCtx) {
    let start_ms = now_ms();
    let mut last_static: u32 = 0xFFFF_FFFF;
    let mut last_mode: i32 = -1;

    while !LED_STOP.load(Ordering::Acquire) && RUNNING.load(Ordering::Relaxed) != 0 {
        let mode = LED_MODE_RAW.load(Ordering::Relaxed);

        // SAFETY: ctx contract (LedCtx); bar0 is a live mapping while the
        // worker runs (joined before teardown).
        let bar0 = unsafe { Bar0::from_raw((*ctx.0).bar0, (*ctx.0).bar0_size) };

        if mode == StreamLedMode::Wave as i32 {
            let mut zone_colors = [0u32; 5];
            wave_tick(now_ms().wrapping_sub(start_ms), 3000, &mut zone_colors);
            if let Some(bar0) = bar0 {
                let _ = hw::set_led_zones(bar0, &zone_colors);
            }
        } else if mode == StreamLedMode::Rainbow as i32 {
            let (mut r, mut g, mut b) = (0u8, 0u8, 0u8);
            rainbow_tick(
                now_ms().wrapping_sub(start_ms),
                8000,
                &mut r,
                &mut g,
                &mut b,
            );
            if let Some(bar0) = bar0 {
                hw::led_refresh(bar0, r, g, b);
            }
        } else {
            let rgb = LED_PACKED.load(Ordering::Relaxed);
            // Only touch the controller when the colour actually changed.
            if mode != last_mode || rgb != last_static {
                if let Some(bar0) = bar0 {
                    hw::led_refresh(bar0, (rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8);
                }
                last_static = rgb;
            }
        }
        last_mode = mode;
        // SAFETY: plain usleep.
        unsafe { libc::usleep(50_000) };
    }
}

/// `apply_led_initial()` — push the initial colour/mode to the hardware.
pub fn apply_led_initial(bar0: Bar0) {
    match led_mode() {
        StreamLedMode::Wave => {
            let default_zones: [u32; 5] =
                [0x00ff0000, 0x00ffff00, 0x0000ff00, 0x0000ffff, 0x008000ff];
            let _ = hw::set_led_zones(bar0, &default_zones);
            println!("[LED] Multi-zone rainbow wave active");
        }
        StreamLedMode::Rainbow => {
            let _ = hw::set_led_rgb(
                bar0,
                LED_R.load(Ordering::Relaxed),
                LED_G.load(Ordering::Relaxed),
                LED_B.load(Ordering::Relaxed),
            );
            println!("[LED] Rainbow spectrum active");
        }
        StreamLedMode::Static => {
            let (r, g, b) = (
                LED_R.load(Ordering::Relaxed),
                LED_G.load(Ordering::Relaxed),
                LED_B.load(Ordering::Relaxed),
            );
            let _ = hw::set_led_rgb(bar0, r, g, b);
            println!("[LED] Active colour #{:02x}{:02x}{:02x}", r, g, b);
        }
    }
}

/// `start_led_worker()`.
///
/// # Safety
/// `ctx` must stay valid until `stop_led_worker()` returns.
pub unsafe fn start_led_worker(ctx: *mut Gc573VfioCtx) -> bool {
    if LED_THREAD_RUNNING.load(Ordering::Relaxed) {
        return true;
    }

    LED_STOP.store(false, Ordering::Release);
    let led_ctx = LedCtx(ctx);
    match std::thread::Builder::new().spawn(move || led_worker(led_ctx)) {
        Ok(h) => {
            *LED_THREAD.lock().unwrap_or_else(|e| e.into_inner()) = Some(h);
            LED_THREAD_RUNNING.store(true, Ordering::Relaxed);
            true
        }
        Err(_) => false,
    }
}

/// `stop_led_worker()`.
pub fn stop_led_worker() {
    if !LED_THREAD_RUNNING.load(Ordering::Relaxed) {
        return;
    }

    LED_STOP.store(true, Ordering::Release);
    let handle = LED_THREAD.lock().unwrap_or_else(|e| e.into_inner()).take();
    if let Some(h) = handle {
        let _ = h.join();
    }
    LED_THREAD_RUNNING.store(false, Ordering::Relaxed);
}

/* Standby screen */

/// Port of `struct standby_state`. C's `g_standby` is a pointer allocated
/// by the main loop; Rust keeps it in a mutex-guarded option.
pub struct StandbyState {
    pub frame: NoSignal,
    /// C: `SDL_Texture *texture` — owned by the main-loop thread that also
    /// owns the renderer; destroyed with SDL_DestroyTexture on teardown.
    pub texture: *mut SDL_Texture,
    pub next_push_ms: u64,
    pub pushes: u64,
}

// SAFETY: the standby state is only accessed from the main-loop thread
// (render_standby/standby_tick call sites), which also owns the SDL
// renderer the texture belongs to — mirroring C's single-threaded use.
unsafe impl Send for StandbyState {}

/// `g_standby` (C: pointer, NULL until the main loop allocates it).
pub static STANDBY: Mutex<Option<Box<StandbyState>>> = Mutex::new(None);

fn standby_lock() -> MutexGuard<'static, Option<Box<StandbyState>>> {
    STANDBY.lock().unwrap_or_else(|e| e.into_inner())
}

/// Install the main-loop standby state (C: `g_standby = &standby` in
/// gc573_user_streamer.c). Called once by the streamer main before the
/// render loop starts.
pub fn standby_install(state: StandbyState) {
    *standby_lock() = Some(Box::new(state));
}

/// Run `f` with the installed standby state, mirroring C's direct
/// `g_standby->field` accesses from the main-loop thread (the only thread
/// that touches the standby state outside this mutex).
///
/// Panics when no state was installed — C would dereference a NULL
/// `g_standby`, so reaching this without `standby_install` is a
/// programming error either way.
pub fn with_standby_mut<R>(f: impl FnOnce(&mut StandbyState) -> R) -> R {
    let mut guard = standby_lock();
    let standby = guard
        .as_mut()
        .expect("standby state installed by the streamer main loop");
    f(standby)
}

/// `standby_geometry()` — the geometry the loopback node currently
/// accepts; 1080p default before the first negotiation. Reads the global
/// sink (C: `g_standby_sink` alias) under a brief lock snapshot.
pub fn standby_geometry() -> (u32, u32) {
    let sink = v4l2_lock();
    if !sink.path.is_empty() && sink.configured && sink.width != 0 && sink.height != 0 {
        return (sink.width, sink.height);
    }
    if !sink.path.is_empty() && sink.target_width != 0 && sink.target_height != 0 {
        return (sink.target_width, sink.target_height);
    }
    (NO_SIGNAL_DEFAULT_WIDTH, NO_SIGNAL_DEFAULT_HEIGHT)
}

/// Snapshot of the sink fields `standby_present` needs (C reads them
/// lock-free; the snapshot under `V4L2_LOCK` is strictly stronger).
struct SinkSnapshot {
    path_set: bool,
    target_width: u32,
    target_height: u32,
}

fn sink_snapshot() -> SinkSnapshot {
    let sink = v4l2_lock();
    SinkSnapshot {
        path_set: !sink.path.is_empty(),
        target_width: sink.target_width,
        target_height: sink.target_height,
    }
}

/// `standby_present()` — push the standby card to the window and the
/// loopback node. `window`/`renderer` may be null (headless).
///
/// # Safety
/// `window`/`renderer` must be live SDL objects or null; the standby
/// state's texture is created/destroyed here like C.
unsafe fn standby_present(
    window: *mut SDL_Window,
    renderer: *mut SDL_Renderer,
    title: Option<&str>,
    force: bool,
) {
    let now = now_ms();

    // Throttle + title, then geometry. The standby mutex is held across
    // the whole function like C's global access (single-threaded user).
    let mut guard = standby_lock();
    let Some(standby) = guard.as_mut() else {
        return;
    };

    if !force && now < standby.next_push_ms {
        return;
    }
    standby.next_push_ms = now + STANDBY_INTERVAL_MS;

    if let (Some(title), false) = (title, window.is_null()) {
        let title_c = std::ffi::CString::new(title).unwrap_or_default();
        // SAFETY: window is live per the caller contract.
        unsafe { SDL_SetWindowTitle(window, title_c.as_ptr()) };
    }

    let (width, height) = standby_geometry();
    if standby.frame.ensure(width, height).is_err() {
        return;
    }

    // All frame uses happen inside one with_frame closure (the Rust
    // NoSignal API lends the frame slice); lock order is
    // standby-lock → nosignal-lock → V4L2_LOCK, and no path takes them in
    // reverse (the main loop is the only user of all three).
    let frame_ok = standby
        .frame
        .with_frame(|frame| {
            if frame.is_empty() {
                return false;
            }
            let bytes = frame.len();

            crate::camera::camera_publish(frame, width, height, true);

            // Feed the loopback sink even in headless sessions, so OBS shows
            // the standby card instead of a frozen last frame (C comment).
            let snap = sink_snapshot();
            if snap.path_set {
                let ever_streamed = EVER_STREAMED.load(Ordering::Relaxed);
                let loop_start = LOOP_START_MS.load(Ordering::Relaxed);
                let ready = ever_streamed
                    || (snap.target_width != 0 && snap.target_height != 0)
                    || (loop_start != 0 && now - loop_start >= SINK_STARTUP_GRACE_MS);

                if ready {
                    // Seed the target once; v4l2_sink_write() owns retry/upgrade.
                    if snap.target_width == 0 || snap.target_height == 0 {
                        let _ = v4l2_sink_configure_guarded(width, height, None);
                    }
                    // SAFETY: `frame` is valid for `bytes` inside this closure.
                    unsafe { v4l2_sink_write_guarded(frame.as_ptr(), bytes, width, height) };
                }
            }
            true
        })
        .unwrap_or(false);
    if !frame_ok {
        return;
    }

    if window.is_null() || renderer.is_null() {
        return;
    }

    // Texture upload + present. The frame borrow ended above; re-borrow
    // for the upload (C uses the same cached frame pointer throughout).
    let uploaded = standby
        .frame
        .with_frame(|frame| {
            if frame.is_empty() {
                return false;
            }
            // SAFETY: renderer/texture contracts; ensure_texture replaces the
            // texture pointer in place like C.
            if unsafe { ensure_texture(renderer, &mut standby.texture, width, height) } < 0 {
                return false;
            }
            // SAFETY: standby.texture is live after ensure_texture succeeded;
            // frame is valid for width*height*2 == frame.len().
            if unsafe {
                SDL_UpdateTexture(
                    standby.texture,
                    std::ptr::null(),
                    frame.as_ptr() as *const libc::c_void,
                    (width * 2) as libc::c_int,
                )
            } < 0
            {
                static REPORTED: AtomicBool = AtomicBool::new(false);
                if !REPORTED.swap(true, Ordering::Relaxed) {
                    // SAFETY: SDL_GetError returns a valid static string.
                    let err = unsafe { sdl_error_string() };
                    pr_warn!("Standby texture upload failed: {}", err);
                }
                return false;
            }
            true
        })
        .unwrap_or(false);
    if !uploaded {
        return;
    }

    let (mut win_w, mut win_h): (libc::c_int, libc::c_int) = (0, 0);
    // SAFETY: window is live per the caller contract.
    unsafe { SDL_GetWindowSize(window, &mut win_w, &mut win_h) };
    if win_w <= 0 || win_h <= 0 {
        return;
    }

    let mut dst = SDL_Rect::default();
    super::sdl::fit_destination(&mut dst, win_w, win_h, 16.0 / 9.0);
    // SAFETY: renderer and standby.texture are live per the contracts.
    unsafe {
        SDL_SetRenderDrawColor(renderer, 0, 0, 0, 255);
        SDL_RenderClear(renderer);
        SDL_RenderCopy(renderer, standby.texture, std::ptr::null(), &dst);
        SDL_RenderPresent(renderer);
    }
    standby.pushes += 1;
}

/// `render_standby()` — immediate standby redraw with a status title
/// (signal-loss paths).
///
/// # Safety
/// See `standby_present`.
pub unsafe fn render_standby(
    window: *mut SDL_Window,
    renderer: *mut SDL_Renderer,
    message: Option<&str>,
) {
    unsafe { standby_present(window, renderer, message, true) };
}

/// `standby_tick()` — periodic standby tick for the idle loop (~30 fps).
///
/// # Safety
/// See `standby_present`.
pub unsafe fn standby_tick(window: *mut SDL_Window, renderer: *mut SDL_Renderer) {
    unsafe { standby_present(window, renderer, None, false) };
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex as StdMutex;

    static TEST_LOCK: StdMutex<()> = StdMutex::new(());

    fn test_guard() -> std::sync::MutexGuard<'static, ()> {
        TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner())
    }

    #[test]
    fn parse_led_color_names_and_aliases() {
        let _g = test_guard();
        assert_eq!(parse_led_color("off"), Some((0, 0, 0)));
        assert_eq!(parse_led_color("BLUE"), Some((0, 0, 0xff)));
        assert_eq!(parse_led_color("Green"), Some((0, 0xff, 0)));
        assert_eq!(parse_led_color("red"), Some((0xff, 0, 0)));
        assert_eq!(parse_led_color("cyan"), Some((0, 0xcc, 0xff)));
        assert_eq!(parse_led_color("magenta"), Some((0xff, 0, 0xff)));
        assert_eq!(parse_led_color("yellow"), Some((0xff, 0xff, 0)));
        assert_eq!(parse_led_color("white"), Some((0xff, 0xff, 0xff)));
        // Aliases set the mode as a side effect (C behavior).
        assert_eq!(parse_led_color("wave"), Some((0xa8, 0x55, 0xf7)));
        assert_eq!(led_mode(), StreamLedMode::Wave);
        assert_eq!(parse_led_color("SOFTDREAM"), Some((0xa8, 0x55, 0xf7)));
        assert_eq!(led_mode(), StreamLedMode::Wave);
        assert_eq!(parse_led_color("rainbow"), Some((0x00, 0xcc, 0xff)));
        assert_eq!(led_mode(), StreamLedMode::Rainbow);
        assert_eq!(parse_led_color("cycle"), Some((0x00, 0xcc, 0xff)));
        assert_eq!(led_mode(), StreamLedMode::Rainbow);
        // Named colours force static mode.
        assert_eq!(parse_led_color("red"), Some((0xff, 0, 0)));
        assert_eq!(led_mode(), StreamLedMode::Static);
        led_mode_set(StreamLedMode::Static);
    }

    #[test]
    fn parse_led_color_hex_forms() {
        let _g = test_guard();
        assert_eq!(parse_led_color("#00ccff"), Some((0x00, 0xcc, 0xff)));
        assert_eq!(parse_led_color("#00CCFF"), Some((0x00, 0xcc, 0xff)));
        assert_eq!(parse_led_color("0x00ccff"), Some((0x00, 0xcc, 0xff)));
        assert_eq!(parse_led_color("0X00CCFF"), Some((0x00, 0xcc, 0xff)));
        assert_eq!(parse_led_color("00ccff"), Some((0x00, 0xcc, 0xff)));
        // glibc strtoul quirk (verified against C in the /tmp/strmdiff
        // differential): "#0x1234" is accepted — the '#' branch leaves
        // "0x1234" (6 chars) and strtoul consumes the 0x prefix. A bare
        // "0x1234" is REJECTED: the 0x-prefix branch wins over the bare-6
        // branch and leaves only 4 hex chars.
        assert_eq!(parse_led_color("0x1234"), None);
        assert_eq!(parse_led_color("#0x1234"), Some((0x00, 0x12, 0x34)));
        // Invalid forms.
        assert_eq!(parse_led_color(""), None);
        assert_eq!(parse_led_color("#"), None);
        assert_eq!(parse_led_color("0x"), None);
        assert_eq!(parse_led_color("#12345"), None);
        assert_eq!(parse_led_color("#1234567"), None);
        assert_eq!(parse_led_color("12345"), None);
        assert_eq!(parse_led_color("1234567"), None);
        assert_eq!(parse_led_color("#gggggg"), None);
        assert_eq!(parse_led_color("#12345g"), None);
        assert_eq!(parse_led_color("red "), None);
        assert_eq!(parse_led_color("#12 456"), None);
        assert_eq!(parse_led_color("+12345"), None);
        led_mode_set(StreamLedMode::Static);
    }

    #[test]
    fn led_publish_rgb_packs() {
        let _g = test_guard();
        LED_R.store(0x12, Ordering::Relaxed);
        LED_G.store(0x34, Ordering::Relaxed);
        LED_B.store(0x56, Ordering::Relaxed);
        led_publish_rgb();
        assert_eq!(LED_PACKED.load(Ordering::Relaxed), 0x0012_3456);
        LED_R.store(0, Ordering::Relaxed);
        LED_G.store(0, Ordering::Relaxed);
        LED_B.store(0, Ordering::Relaxed);
        led_publish_rgb();
    }

    #[test]
    fn hsv_and_ticks_match_c() {
        let _g = test_guard();
        // Spot values from the /tmp/strmdiff differential ground truth
        // (verbatim C bodies, 1144/1144 lines identical).
        let (mut r, mut g, mut b) = (0u8, 0u8, 0u8);
        hsv_to_rgb(0, 153, 204, &mut r, &mut g, &mut b);
        assert_eq!((r, g, b), (204, 81, 81));
        hsv_to_rgb(0x100, 153, 204, &mut r, &mut g, &mut b); // region 1
        assert_eq!((r, g, b), (204, 204, 81));
        hsv_to_rgb(0, 0, 0, &mut r, &mut g, &mut b);
        assert_eq!((r, g, b), (0, 0, 0));
        rainbow_tick(0, 8000, &mut r, &mut g, &mut b);
        assert_eq!((r, g, b), (150, 61, 61));
        let mut colors = [0u32; 5];
        wave_tick(0, 3000, &mut colors);
        assert_eq!(
            colors,
            [0x00963d3d, 0x00abc24f, 0x0046ac6f, 0x00466fac, 0x00ab4fc2]
        );
    }

    #[test]
    fn standby_geometry_defaults_and_sink() {
        let _g = test_guard();
        // Default with an untouched sink.
        {
            let mut sink = v4l2_lock();
            sink.path.clear();
            sink.configured = false;
            sink.width = 0;
            sink.height = 0;
            sink.target_width = 0;
            sink.target_height = 0;
        }
        assert_eq!(standby_geometry(), (1920, 1080));
        // Target geometry wins before configuration.
        {
            let mut sink = v4l2_lock();
            sink.path = "/dev/video10".to_string();
            sink.target_width = 1280;
            sink.target_height = 720;
        }
        assert_eq!(standby_geometry(), (1280, 720));
        // Configured geometry wins over target.
        {
            let mut sink = v4l2_lock();
            sink.configured = true;
            sink.width = 2560;
            sink.height = 1440;
        }
        assert_eq!(standby_geometry(), (2560, 1440));
        // Cleanup.
        {
            let mut sink = v4l2_lock();
            sink.path.clear();
            sink.configured = false;
            sink.width = 0;
            sink.height = 0;
            sink.target_width = 0;
            sink.target_height = 0;
        }
    }
}
