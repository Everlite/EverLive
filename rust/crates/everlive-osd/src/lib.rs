// SPDX-License-Identifier: GPL-2.0-only
//! Shared SDL2 OSD rendering stack — Rust port of
//! `tools/libeverlive-core/osd/everlive_osd.c` plus the thin hand-written
//! SDL2 / SDL2_ttf / X11 FFI bindings the renderers need.
//!
//! This is a separate crate (not part of `everlive-core`) on purpose: the
//! `#[link(name = "SDL2")]` / `SDL2_ttf` / `X11` directives propagate to every
//! final artifact that links the crate, and core consumers such as
//! `everlive-ctl`/`doctor` and the V4L2 preload DSOs must stay linkable on
//! headless machines without SDL2 installed. Engines that present a window
//! (`everlive-gc573`, `everlive-hws`) link this crate explicitly — the same
//! way the C Makefiles compile `everlive_osd.c` into each engine binary.
//!
//! Layout mirrors the C sources:
//! - [`sdl_ffi`], [`ttf_ffi`], [`x11_ffi`]: raw `extern "C"` declarations only.
//! - [`osd_render`]: the `everlive_osd_*` build/render/destroy functions
//!   operating on the [`everlive_core::osd`] types.

pub mod osd_render;
pub mod sdl_ffi;
pub mod ttf_ffi;
pub mod x11_ffi;
