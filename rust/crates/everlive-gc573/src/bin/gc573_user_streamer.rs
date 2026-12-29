// SPDX-License-Identifier: GPL-2.0-only
//! `gc573_user_streamer` — Rust port of the C GC573 userspace streamer
//! binary (`tools/opengc573-userd/src/gc573_user_streamer.c`). The whole
//! program logic lives in [`everlive_gc573::streamer::run`]; this is the
//! thin `main()` that builds the C-style argv the handoff re-exec paths
//! need and exits with the ported return code.

use everlive_gc573::streamer::run::{user_streamer_main, Argv};

fn main() {
    let argv = Argv::from_env();
    std::process::exit(user_streamer_main(&argv));
}
