// SPDX-License-Identifier: GPL-2.0-only
//! Per-card LD_PRELOAD DSO: binds the shared interposer
//! (`everlive-v4l2-preload`) to the HWSUHD_CARD descriptor.
//!
//! Builds as `libhwsuhd_v4l2.so`; rename to the C DSO name
//! (`libhwsuhd-v4l2.so`) for a drop-in replacement.
//!
//! The interposed symbols intentionally use fixed-signature definitions for
//! the variadic libc entry points (open/openat/ioctl/...): stable Rust cannot
//! read C varargs, and the trailing argument is only used when the caller
//! actually passed it (see the `everlive-v4l2-preload` crate docs).
//!
//! The export surface omits readdir/readdir64 (`no_dirent`), matching the
//! C production DSOs and tools/libeverlive-core/abi/v4l2_shim.syms exactly
//! (48 symbols; see the `export_shims!` docs for the rationale). The
//! `everlive-v4l2-*-test` crates export the full surface for the ported
//! tests/run_v4l2_preload.sh matrix.
#![allow(invalid_runtime_symbol_definitions)]

use everlive_core::v4l2::card::HWSUHD_CARD;

everlive_v4l2_preload::export_shims!(&HWSUHD_CARD, no_dirent);
