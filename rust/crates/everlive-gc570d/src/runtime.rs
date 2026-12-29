// SPDX-License-Identifier: GPL-2.0-only
//! Userspace equivalents of the kernel primitives used by the GC570D
//! driver, ported from `gc570d-user-compat.h` + the first section of
//! `gc570d-userspace.c` (logging, waitqueues, completions, kthreads).
//!
//! Semantics are matched to the C macros exactly:
//! - wait queues sleep in 2 ms slices on a CLOCK_MONOTONIC condvar;
//! - completions count `done` and broadcast on `complete`;
//! - `read_poll_timeout` re-reads the operator one final time after the
//!   timeout expires before deciding (C quirk preserved);
//! - kthreads expose `kthread_should_stop()` through a thread-local, like
//!   the C `current->should_stop`.

use std::cell::Cell;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::Duration;

pub const NSEC_PER_MSEC: u64 = 1_000_000;
pub const NSEC_PER_SEC: u64 = 1_000_000_000;

/// C `ktime_get_ns()`: CLOCK_MONOTONIC in nanoseconds.
pub fn ktime_get_ns() -> u64 {
    let mut ts: libc::timespec = unsafe { std::mem::zeroed() };
    // SAFETY: ts is a valid out-pointer; clock_gettime cannot fail for
    // CLOCK_MONOTONIC.
    unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut ts) };
    (ts.tv_sec as u64) * NSEC_PER_SEC + (ts.tv_nsec as u64)
}

/// C `usleep_range(min_us, max_us)`: the compat layer sleeps `min_us`
/// (max is ignored).
pub fn usleep_range(min_us: u64, _max_us: u64) {
    let req = libc::timespec {
        tv_sec: (min_us / 1_000_000) as libc::time_t,
        tv_nsec: ((min_us % 1_000_000) * 1000) as libc::c_long,
    };
    // SAFETY: req is a valid timespec; nanosleep with a valid pointer.
    unsafe { libc::nanosleep(&req, std::ptr::null_mut()) };
}

/// C `msleep(msecs)`.
pub fn msleep(msecs: u32) {
    usleep_range(msecs as u64 * 1000, msecs as u64 * 1000);
}

/// C `udelay(usecs)` (userspace: a plain sleep).
pub fn udelay(usecs: u64) {
    usleep_range(usecs, usecs);
}

fn lock_unpoisoned<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/* ------------------------------------------------------------------ */
/* Wait queues                                                         */
/* ------------------------------------------------------------------ */

/// Port of `wait_queue_head_t` (pthread mutex + CLOCK_MONOTONIC condvar).
pub struct WaitQueue {
    lock: Mutex<()>,
    cond: Condvar,
}

impl Default for WaitQueue {
    fn default() -> Self {
        Self::new()
    }
}

impl WaitQueue {
    pub fn new() -> Self {
        WaitQueue {
            lock: Mutex::new(()),
            cond: Condvar::new(),
        }
    }

    /// C `wake_up_interruptible`: broadcast under the queue lock.
    pub fn wake(&self) {
        let _g = lock_unpoisoned(&self.lock);
        self.cond.notify_all();
    }

    /// C `gc570d_wq_wait_ms`: a single timed wait until the absolute
    /// deadline (no condition loop).
    pub fn wait_ms(&self, timeout_ms: u64) {
        let deadline = ktime_get_ns() + timeout_ms * NSEC_PER_MSEC;
        let now = ktime_get_ns();
        let remaining = deadline.saturating_sub(now);
        let g = lock_unpoisoned(&self.lock);
        let _ = self
            .cond
            .wait_timeout(g, Duration::from_nanos(remaining))
            .unwrap_or_else(|e| e.into_inner());
    }

    /// C `wait_event_interruptible(wq, condition)`: 2 ms timed slices
    /// until the condition holds. Always returns 0 like the C macro.
    pub fn wait_event(&self, cond: impl Fn() -> bool) {
        let mut g = lock_unpoisoned(&self.lock);
        while !cond() {
            let (ng, _) = self
                .cond
                .wait_timeout(g, Duration::from_millis(2))
                .unwrap_or_else(|e| e.into_inner());
            g = ng;
        }
    }

    /// C `wait_event_interruptible_timeout(wq, condition, timeout_ms)`.
    ///
    /// Returns the C macro's `__rem` value: the remaining milliseconds,
    /// forced to 1 when the condition holds at/after the deadline, 0 on
    /// timeout with the condition false.
    pub fn wait_event_timeout(&self, cond: impl Fn() -> bool, timeout_ms: u64) -> i64 {
        let mut rem: i64 = timeout_ms as i64;
        let deadline = ktime_get_ns() + timeout_ms * NSEC_PER_MSEC;
        let mut g = lock_unpoisoned(&self.lock);
        while !cond() {
            let now = ktime_get_ns();
            if now >= deadline {
                rem = if cond() { 1 } else { 0 };
                break;
            }
            let mut slice_ns = deadline - now;
            if slice_ns > 2 * NSEC_PER_MSEC {
                slice_ns = 2 * NSEC_PER_MSEC;
            }
            let (ng, _) = self
                .cond
                .wait_timeout(g, Duration::from_nanos(slice_ns))
                .unwrap_or_else(|e| e.into_inner());
            g = ng;
        }
        if cond() && rem <= 0 {
            rem = 1;
        }
        rem
    }
}

/* ------------------------------------------------------------------ */
/* Completions                                                          */
/* ------------------------------------------------------------------ */

/// Port of `struct completion` (mutex + condvar + `done` counter).
pub struct Completion {
    done: Mutex<u32>,
    cond: Condvar,
}

impl Default for Completion {
    fn default() -> Self {
        Self::new()
    }
}

impl Completion {
    pub fn new() -> Self {
        Completion {
            done: Mutex::new(0),
            cond: Condvar::new(),
        }
    }

    /// C `reinit_completion`.
    pub fn reinit(&self) {
        *lock_unpoisoned(&self.done) = 0;
    }

    /// C `complete`: done++ and broadcast.
    pub fn complete(&self) {
        let mut d = lock_unpoisoned(&self.done);
        *d += 1;
        self.cond.notify_all();
    }

    /// C `try_wait_for_completion`: consume one completion if pending.
    pub fn try_wait(&self) -> bool {
        let mut d = lock_unpoisoned(&self.done);
        if *d > 0 {
            *d -= 1;
            true
        } else {
            false
        }
    }

    /// C `wait_for_completion_timeout`: returns 1 when a completion was
    /// consumed, 0 on timeout.
    pub fn wait_timeout(&self, timeout_ms: u64) -> u64 {
        let deadline = ktime_get_ns() + timeout_ms * NSEC_PER_MSEC;
        let mut d = lock_unpoisoned(&self.done);
        while *d == 0 {
            let now = ktime_get_ns();
            if now >= deadline {
                break;
            }
            let remaining = deadline - now;
            let (ng, _) = self
                .cond
                .wait_timeout(d, Duration::from_nanos(remaining))
                .unwrap_or_else(|e| e.into_inner());
            d = ng;
        }
        if *d > 0 {
            *d -= 1;
            1
        } else {
            0
        }
    }
}

/* ------------------------------------------------------------------ */
/* Kernel threads                                                       */
/* ------------------------------------------------------------------ */

thread_local! {
    /// The `should_stop` flag of the kthread running on this thread
    /// (C: `current->should_stop`).
    static TLS_SHOULD_STOP: Cell<*const AtomicBool> = const { Cell::new(std::ptr::null()) };
}

/// C `kthread_should_stop()`.
pub fn kthread_should_stop() -> bool {
    TLS_SHOULD_STOP.with(|c| {
        let p = c.get();
        if p.is_null() {
            return false;
        }
        // SAFETY: the pointer targets the Arc<AtomicBool> owned by the
        // Kthread that spawned this thread; the Kthread joins the thread
        // in stop() before it can be dropped, so the flag outlives every
        // read on this thread.
        unsafe { (*p).load(Ordering::SeqCst) }
    })
}

/// Port of `struct task_struct` for the driver's kthreads.
pub struct Kthread {
    should_stop: Arc<AtomicBool>,
    handle: Mutex<Option<JoinHandle<()>>>,
}

impl Kthread {
    /// C `kthread_run`: create and wake the thread immediately.
    pub fn spawn(name: &str, f: impl FnOnce() + Send + 'static) -> std::io::Result<Kthread> {
        let should_stop = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&should_stop);
        let builder = std::thread::Builder::new().name(name.to_string());
        let handle = builder.spawn(move || {
            TLS_SHOULD_STOP.with(|c| c.set(Arc::as_ptr(&flag)));
            f();
        })?;
        Ok(Kthread {
            should_stop,
            handle: Mutex::new(Some(handle)),
        })
    }

    /// C `kthread_stop`: set should_stop and join.
    pub fn stop(&self) {
        self.should_stop.store(true, Ordering::SeqCst);
        let handle = lock_unpoisoned(&self.handle).take();
        if let Some(h) = handle {
            let _ = h.join();
        }
    }

    pub fn should_stop_flag(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.should_stop)
    }
}

/* ------------------------------------------------------------------ */
/* Bit/word helpers (gc570d-user-compat.h)                             */
/* ------------------------------------------------------------------ */

/// C `GENMASK(h, l)`.
pub const fn genmask(h: u32, l: u32) -> u32 {
    (((1u64 << (h + 1)) - 1) as u32) & !(1u32 << l).wrapping_sub(1)
}

/// C `div_u64`: returns 0 for a zero divisor.
pub fn div_u64(dividend: u64, divisor: u32) -> u64 {
    if divisor == 0 {
        0
    } else {
        dividend / divisor as u64
    }
}

/// C `lower_32_bits`.
pub fn lower_32_bits(n: u64) -> u32 {
    (n & 0xffff_ffff) as u32
}

/// C `upper_32_bits`.
pub fn upper_32_bits(n: u64) -> u32 {
    (n >> 32) as u32
}

/// C `kstrtobool_from_user`: parse a userspace bool string.
///
/// Accepts 1/y/Y/on/true (case-insensitive for the words) and
/// 0/n/N/off/false; leading spaces/tabs are skipped. Anything else is
/// -EINVAL, like the C helper.
pub fn kstrtobool_from_user(s: &str) -> Result<bool, i32> {
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() && (bytes[i] == b' ' || bytes[i] == b'\t') {
        i += 1;
    }
    let b = &bytes[i..];
    if b.is_empty() {
        return Err(-libc::EINVAL);
    }
    let c0 = b[0].to_ascii_lowercase();
    let on_word =
        b.len() >= 2 && b[0].eq_ignore_ascii_case(&b'o') && b[1].eq_ignore_ascii_case(&b'n');
    let true_word = b.len() >= 4 && b[..4].eq_ignore_ascii_case(b"true");
    if c0 == b'1' || c0 == b'y' || on_word || true_word {
        return Ok(true);
    }
    let off_word =
        b.len() >= 3 && b[0].eq_ignore_ascii_case(&b'o') && b[1].eq_ignore_ascii_case(&b'f');
    let false_word = b.len() >= 5 && b[..5].eq_ignore_ascii_case(b"false");
    if c0 == b'0' || c0 == b'n' || off_word || false_word {
        return Ok(false);
    }
    Err(-libc::EINVAL)
}

/* ------------------------------------------------------------------ */
/* Polling helpers                                                     */
/* ------------------------------------------------------------------ */

/// C `read_poll_timeout(op, val, cond, sleep_us, timeout_us, false, ...)`
/// as used through `readl_poll_timeout`.
///
/// Returns `Ok(value)` when the condition holds, `Err(-ETIMEDOUT)`
/// otherwise. Like the C macro, the operator is evaluated one final time
/// after the timeout expires before the condition is decided.
pub fn read_poll_timeout<T>(
    mut op: impl FnMut() -> T,
    cond: impl Fn(&T) -> bool,
    sleep_us: u64,
    timeout_us: u64,
) -> Result<T, i32> {
    let timeout_ns = timeout_us * 1000;
    let start_ns = ktime_get_ns();
    let mut val = op();
    loop {
        if cond(&val) {
            return Ok(val);
        }
        if timeout_us != 0 && ktime_get_ns().saturating_sub(start_ns) >= timeout_ns {
            val = op();
            break;
        }
        if sleep_us != 0 {
            usleep_range(sleep_us, sleep_us);
        }
        val = op();
    }
    if cond(&val) {
        Ok(val)
    } else {
        Err(-libc::ETIMEDOUT)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicU32;

    #[test]
    fn completion_counting_semantics() {
        let c = Completion::new();
        assert!(!c.try_wait());
        assert_eq!(c.wait_timeout(1), 0);
        c.complete();
        c.complete();
        assert!(c.try_wait());
        assert!(c.try_wait());
        assert!(!c.try_wait());
        c.complete();
        assert_eq!(c.wait_timeout(1000), 1);
        assert_eq!(c.wait_timeout(1), 0);
        c.complete();
        c.reinit();
        assert!(!c.try_wait());
    }

    #[test]
    fn completion_wakes_waiter() {
        let c = Arc::new(Completion::new());
        let c2 = Arc::clone(&c);
        let t = std::thread::spawn(move || {
            msleep(20);
            c2.complete();
        });
        assert_eq!(c.wait_timeout(2000), 1);
        t.join().unwrap();
    }

    #[test]
    fn wait_queue_timeout_returns_zero_on_expiry() {
        let wq = WaitQueue::new();
        let flag = AtomicU32::new(0);
        let start = ktime_get_ns();
        let rem = wq.wait_event_timeout(|| flag.load(Ordering::SeqCst) != 0, 30);
        let elapsed_ms = (ktime_get_ns() - start) / NSEC_PER_MSEC;
        assert_eq!(rem, 0);
        assert!(elapsed_ms >= 25, "waited only {} ms", elapsed_ms);
    }

    #[test]
    fn wait_queue_condition_true_returns_full_timeout() {
        let wq = WaitQueue::new();
        // C macro quirk: when the condition already holds, __rem is never
        // touched and the full timeout is returned.
        let rem = wq.wait_event_timeout(|| true, 30);
        assert_eq!(rem, 30);
    }

    #[test]
    fn wait_queue_wake_releases_waiter() {
        let wq = Arc::new(WaitQueue::new());
        let flag = Arc::new(AtomicU32::new(0));
        let wq2 = Arc::clone(&wq);
        let flag2 = Arc::clone(&flag);
        let t = std::thread::spawn(move || {
            msleep(20);
            flag2.store(1, Ordering::SeqCst);
            wq2.wake();
        });
        let rem = wq.wait_event_timeout(|| flag.load(Ordering::SeqCst) != 0, 2000);
        // C macro quirk: a condition that becomes true mid-wait leaves
        // __rem at its initial value (callers check > 0).
        assert_eq!(rem, 2000);
        t.join().unwrap();
    }

    #[test]
    fn kthread_should_stop_roundtrip() {
        let seen = Arc::new(AtomicU32::new(0));
        let seen2 = Arc::clone(&seen);
        let k = Kthread::spawn("gc570d-test", move || {
            while !kthread_should_stop() {
                msleep(1);
            }
            seen2.store(1, Ordering::SeqCst);
        })
        .unwrap();
        msleep(10);
        k.stop();
        assert_eq!(seen.load(Ordering::SeqCst), 1);
        // Outside a kthread the query is false.
        assert!(!kthread_should_stop());
    }

    #[test]
    fn read_poll_timeout_success_and_timeout() {
        let counter = AtomicU32::new(0);
        // Condition true immediately.
        let r = read_poll_timeout(|| counter.load(Ordering::SeqCst), |v| *v == 0, 100, 10_000);
        assert_eq!(r, Ok(0));
        // Condition never true: times out with -ETIMEDOUT.
        let start = ktime_get_ns();
        let r = read_poll_timeout(
            || counter.load(Ordering::SeqCst),
            |v| *v == 99,
            1000,
            20_000,
        );
        let elapsed_us = (ktime_get_ns() - start) / 1000;
        assert_eq!(r, Err(-libc::ETIMEDOUT));
        assert!(elapsed_us >= 15_000, "timed out after {} us", elapsed_us);
        // Condition becomes true on the third read.
        let n = AtomicU32::new(0);
        let r = read_poll_timeout(
            || n.fetch_add(1, Ordering::SeqCst) + 1,
            |v| *v >= 3,
            1000,
            1_000_000,
        );
        assert_eq!(r, Ok(3));
    }
}
