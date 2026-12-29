// SPDX-License-Identifier: GPL-2.0-only
//! `hws_user_streamer` — EverLive engine for the HWS UHD capture family.
//!
//! Thin binary wrapper; the entire engine lives in
//! [`everlive_hws::streamer`] (port of `hws_user_streamer.c`).

use std::process::ExitCode;

fn main() -> ExitCode {
    ExitCode::from(everlive_hws::streamer::run() as u8)
}
