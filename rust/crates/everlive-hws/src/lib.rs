// SPDX-License-Identifier: GPL-2.0-only
//! HWS UHD capture engine — Rust port of `tools/openhws-userd`.
//!
//! Userspace VFIO engine for the HWS UHD capture family (ACASIS VS2583 /
//! AVMatrix VC12-4K and siblings, PCI 8888:8581 et al.): an Artix-7 behind
//! a Xilinx AXI-PCIe bridge. Three threads in C — capture (`hws_capture.c`),
//! output (frame store + v4l2loopback) and main (SDL window or headless +
//! control socket); the CLI accepts the GC573 streamer's options so the
//! Console Hub can launch either engine the same way.
//!
//! The port reuses the shared `everlive-core` modules (vfio, ipc, card
//! registry, framestore, v4l2out, audio_tap, osd, log) instead of
//! duplicating core logic, and keeps all `unsafe` isolated behind the safe
//! [`everlive_core::Bar0`] MMIO abstraction with explicit SAFETY comments.
//!
//! Port status (incremental): `regs` + `hw` (BAR0 hardware layer) are
//! ported; capture, ipc, camera and the streamer main loop land next.

#[macro_use]
mod log;

pub mod camera;
pub mod capture;
pub mod getopt;
pub mod hw;
pub mod ipc;
pub mod regs;
pub mod streamer;
