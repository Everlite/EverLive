// SPDX-License-Identifier: GPL-2.0-only
//! Test-build LD_PRELOAD DSO for the HWSUHD card: full interposer export
//! surface (including readdir/readdir64), mirroring the C
//! `tests/Makefile` `test_hwsuhd-v4l2.so` rule (no -fvisibility=hidden, no
//! ABI version script). Used by the ported `tests/run_v4l2_preload.sh`
//! matrix; the production DSO is the `everlive-v4l2-hwsuhd` crate.
//!
//! The interposed symbols intentionally use fixed-signature definitions for
//! the variadic libc entry points (open/openat/ioctl/...): stable Rust cannot
//! read C varargs, and the trailing argument is only used when the caller
//! actually passed it (see the `everlive-v4l2-preload` crate docs).
#![allow(invalid_runtime_symbol_definitions)]

use everlive_core::v4l2::card::HWSUHD_CARD;

everlive_v4l2_preload::export_shims!(&HWSUHD_CARD);
