// SPDX-License-Identifier: GPL-2.0-only
//! `opengc570d-userd` — Rust userspace VFIO engine for AVerMedia Live Gamer DUO (GC570D).

fn main() {
    std::process::exit(everlive_gc570d::userspace::main_entry());
}
