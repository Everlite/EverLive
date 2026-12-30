// SPDX-License-Identifier: GPL-2.0-only
//! `everlive-display` binary entrypoint.

fn main() {
    std::process::exit(everlive_uvc::display::run());
}
