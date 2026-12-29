// SPDX-License-Identifier: GPL-2.0-only
//! GC573 capture engine — Rust port of `tools/opengc573-userd`.
//!
//! Hardware control (VFIO/MMIO/I2C/GPIO/HDMI receivers), streaming, IPC and
//! output layers for the AVerMedia GC573, ported incrementally from the C
//! sources with exact register offsets, timings, and teardown order.
//!
//! All `unsafe` is isolated in small modules with explicit SAFETY comments;
//! MMIO access goes through the safe [`everlive_core::Bar0`] abstraction.

#[macro_use]
mod log;

pub mod audio;
pub mod bitstream;
pub mod camera;
pub mod edid;
pub mod fpga;
pub mod hdr;
pub mod hw;
pub mod i2c;
pub mod it6664;
pub mod it6805;
pub mod rx_eq;
pub mod streamer;
pub mod user_ipc;
pub mod vfio;
pub mod video;
