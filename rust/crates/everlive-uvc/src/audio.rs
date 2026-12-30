// SPDX-License-Identifier: GPL-2.0-only
//! PipeWire / ALSA audio state for `everlive-display`.

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

static AUDIO_MUTED: AtomicBool = AtomicBool::new(false);
static AUDIO_GAIN_BITS: AtomicU32 = AtomicU32::new(0x3F80_0000); // 1.0f

pub fn set_muted(muted: bool) {
    AUDIO_MUTED.store(muted, Ordering::Relaxed);
}

pub fn is_muted() -> bool {
    AUDIO_MUTED.load(Ordering::Relaxed)
}

pub fn set_gain(gain: f32) {
    let clamped = gain.clamp(0.0, 1.5);
    AUDIO_GAIN_BITS.store(clamped.to_bits(), Ordering::Relaxed);
}

pub fn gain() -> f32 {
    f32::from_bits(AUDIO_GAIN_BITS.load(Ordering::Relaxed))
}
