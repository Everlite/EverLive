// SPDX-License-Identifier: GPL-2.0-only
//! GC570D capture engine — Rust port of `tools/opengc570d-userd`.
//!
//! The C engine reuses the OpenGC570D kernel driver in userspace through
//! `gc570d-user-compat.h` (BAR0 MMIO + IOMMU DMA via stock vfio-pci,
//! PipeWire audio/video publication). The Rust port follows the same
//! module layout; hardware access goes through the safe
//! [`everlive_core::Bar0`] abstraction and shared `everlive-core` modules
//! (vfio, ipc, framestore, framegen, card registry) instead of duplicated
//! core logic.
//!
//! Port status (incremental, strangler-fig):
//! - `regs`: all register/constant definitions and bus tables of gc570d.h
//! - `runtime`: kernel-primitive equivalents (wait queues, completions,
//!   kthreads, poll helpers) from gc570d-user-compat.h / gc570d-userspace.c
//! - `mmio`: the readl/writel access layer (real BAR0 + test mock)
//! - `dev`: the device model and the IRQ control plane
//! - `irq`: gc570d_irq_handler + the VFIO IRQ thread
//! - `i2c`: gc570d-i2c.c (receiver/splitter/LED bus transactions)
//! - `hw`: gc570d-hw.c (control IRQs, Xilinx access, HDR LUT, diagnostics)
//! - `splitter`: the EDID bridge/validate/merge slice (with the ported
//!   `tests/test_edid.c` suite)
//! - `receiver`: the IT68051 EDID table and receiver setup
//! - `video`: Channel 0 (`video0_*`) and Channel 1 (`video_*`) streaming
//! - `audio`: dual-channel stereo PCM capture, recovery, and PipeWire tap
//! - `led`: enclosure RGB LED controller (`gc570d-led.c`)
//! - `everlive`: SDL2/X11/Vulkan presentation, OSD, and `everlive_core::framegen`
//! - `jsonrpc`: JSON-RPC 2.0 Unix domain socket control plane
//! - `userspace`: CLI, VFIO/handoff probe, SHM framestore, loopback, lifecycle
//!
//! All GC570D engine modules are ported.

pub mod audio;
pub mod config;
pub mod dev;
pub mod dma;
pub mod dmamap;
pub mod everlive;
pub mod hw;
pub mod i2c;
pub mod irq;
pub mod jsonrpc;
pub mod led;
pub mod mmio;
pub mod receiver;
pub mod receiver_tables;
pub mod regs;
pub mod runtime;
pub mod splitter;
pub mod userspace;
pub mod video;
