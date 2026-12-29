// SPDX-License-Identifier: GPL-2.0-only
//! Crate-local logging with the C binary's log prefix.
//!
//! The C `tools/openhws-userd/Makefile` compiles every `hws_*.c` translation
//! unit with `-DEVERLIVE_COMPAT_LOG_PREFIX='"HWS-USER"'`, so all
//! `pr_info`/`pr_warn`/`pr_err` output from this crate must use the
//! `HWS-USER` tag (libeverlive-core code linked into the same binary keeps
//! the default `EVERLIVE` tag). These macros mirror that split; they are
//! crate-visible via `#[macro_use]` and shadow the everlive-core defaults
//! inside this crate only.

// The full pr_* set is declared up front; modules ported so far only use a
// subset, and the remaining macros light up as the streamer lands.
#![allow(dead_code, unused_macros)]

/// Log prefix mandated by the C openhws-userd Makefile.
pub(crate) const LOG_PREFIX: &str = "HWS-USER";

#[doc(hidden)]
pub fn info(args: std::fmt::Arguments) {
    everlive_core::compat::log_info_prefix(LOG_PREFIX, args);
}

#[doc(hidden)]
pub fn warn(args: std::fmt::Arguments) {
    everlive_core::compat::log_warn_prefix(LOG_PREFIX, args);
}

#[doc(hidden)]
pub fn err(args: std::fmt::Arguments) {
    everlive_core::compat::log_err_prefix(LOG_PREFIX, args);
}

/// `pr_info(fmt, ...)` with the HWS-USER prefix.
macro_rules! pr_info {
    ($($arg:tt)*) => { $crate::log::info(format_args!($($arg)*)) };
}

/// `pr_warn(fmt, ...)` with the HWS-USER prefix.
macro_rules! pr_warn {
    ($($arg:tt)*) => { $crate::log::warn(format_args!($($arg)*)) };
}

/// `pr_err(fmt, ...)` with the HWS-USER prefix.
macro_rules! pr_err {
    ($($arg:tt)*) => { $crate::log::err(format_args!($($arg)*)) };
}

/// `pr_debug(fmt, ...)` — no-op, exactly like the C macro.
macro_rules! pr_debug {
    ($($arg:tt)*) => {{}};
}
