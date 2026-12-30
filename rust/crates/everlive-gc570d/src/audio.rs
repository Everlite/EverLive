// SPDX-License-Identifier: GPL-2.0-only
//! Audio DMA capture, recovery, userspace PCM rings, and PipeWire tap
//! integration for both HDMI inputs (48 kHz stereo S16_LE).
//!
//! Port of `tools/opengc570d-userd/src/gc570d-audio.c` and the audio
//! publication/control path of `gc570d-userspace.c` / `gc570d_everlive.c`.
//! Linux debugfs `file_operations` (`gc570d_audio_dma_*_fops`) are omitted.

use std::sync::atomic::Ordering;
use std::sync::Arc;

use everlive_core::audio_tap::{
    audio_tap_active, audio_tap_set_format, audio_tap_start, audio_tap_stop, audio_tap_write,
    AUDIO_TAP_DEFAULT,
};
use everlive_core::card::{card_audio_node_name, card_audio_tap_name};

use crate::dev::{dev_info, dev_warn, Gc570dDev};
use crate::dmamap::DmaBuffer;
use crate::regs::{
    GC570D_AUDIO0_BUFFER0, GC570D_AUDIO0_BUFFER1, GC570D_AUDIO0_CHANNEL, GC570D_AUDIO0_FORMAT,
    GC570D_AUDIO0_IRQ, GC570D_AUDIO0_RATE, GC570D_AUDIO0_START_BIT, GC570D_AUDIO0_TERM_IRQ,
    GC570D_AUDIO_BUFFER0, GC570D_AUDIO_BUFFER1, GC570D_AUDIO_BUFFER_SIZE, GC570D_AUDIO_CHANNEL,
    GC570D_AUDIO_CHANNELS, GC570D_AUDIO_FORMAT, GC570D_AUDIO_GLOBAL_FORMAT, GC570D_AUDIO_IRQ,
    GC570D_AUDIO_PCM_BUFFER_MAX, GC570D_AUDIO_PERIOD_BYTES, GC570D_AUDIO_PERIOD_FRAMES,
    GC570D_AUDIO_RATE, GC570D_AUDIO_RATE_HZ, GC570D_AUDIO_SENTINEL, GC570D_AUDIO_STAGING_SIZE,
    GC570D_AUDIO_START, GC570D_AUDIO_START_BIT, GC570D_AUDIO_TERM_IRQ, GC570D_REG_IRQ_STATUS,
};
use crate::runtime::{ktime_get_ns, read_poll_timeout, usleep_range, Kthread, NSEC_PER_MSEC};

/// Userspace audio ring capacity per port (gc570d-userspace.c:960).
pub const GC570D_AUDIO_RING_CAPACITY: usize = 32 * 1024;
/// Maximum OSD/RPC volume percentage (gc570d_everlive.h:33).
pub const GC570D_AUDIO_VOLUME_MAX: i32 = 150;
/// Audio DMA descriptor index register (gc570d-audio.c:191).
pub const GC570D_AUDIO_DESC_INDEX: u32 = 0x0014;

/* ALSA trigger commands (sound/pcm.h / gc570d-user-compat.h). */
pub const SNDRV_PCM_TRIGGER_STOP: i32 = 0;
pub const SNDRV_PCM_TRIGGER_START: i32 = 1;
pub const SNDRV_PCM_TRIGGER_PAUSE_PUSH: i32 = 3;
pub const SNDRV_PCM_TRIGGER_PAUSE_RELEASE: i32 = 4;
pub const SNDRV_PCM_TRIGGER_SUSPEND: i32 = 5;
pub const SNDRV_PCM_TRIGGER_RESUME: i32 = 6;

const AUDIO_SENTINEL_WORD: u64 = 0x5a5a_5a5a_5a5a_5a5a;

/// C `gc570d_audio_update_start_bit` (gc570d-audio.c:17).
pub fn audio_update_start_bit(dev: &Gc570dDev, mask: u32, enable: bool) {
    let _g = dev.audio_pcm_lock.lock().unwrap_or_else(|e| e.into_inner());
    let mut control = dev.mmio.readl(GC570D_AUDIO_START);
    if enable {
        control |= mask;
    } else {
        control &= !mask;
    }
    dev.mmio.writel(GC570D_AUDIO_START, control);
}

/// C `gc570d_audio_is_no_signal_error` (gc570d-audio.c:31).
pub fn audio_is_no_signal_error(ret: i32) -> bool {
    ret == -libc::ENOLINK
        || ret == -libc::ENODATA
        || ret == -libc::ERANGE
        || ret == -libc::EINVAL
        || ret == -libc::EILSEQ
        || ret == -libc::EOPNOTSUPP
}

/// C `gc570d_audio_take_period` (gc570d-audio.c:37): scan both 48 KiB
/// staging buffers starting at `*cursor` for the first period with at
/// least half of its bytes overwritten by DMA (no longer sentinel `0x5a`),
/// copy it into `destination`, refill the slot with `GC570D_AUDIO_SENTINEL`,
/// and advance `*cursor`.
pub fn audio_take_period(
    buffers: &mut [&mut [u8]; 2],
    cursor: &mut u32,
    destination: &mut [u8],
) -> i32 {
    let period_bytes = GC570D_AUDIO_PERIOD_BYTES as usize;
    let slots_per_buf = (GC570D_AUDIO_STAGING_SIZE as usize) / period_bytes;
    let total_slots = 2 * slots_per_buf;
    if destination.len() < period_bytes
        || buffers[0].len() < GC570D_AUDIO_STAGING_SIZE as usize
        || buffers[1].len() < GC570D_AUDIO_STAGING_SIZE as usize
    {
        return -libc::EINVAL;
    }

    std::sync::atomic::fence(Ordering::Acquire); // dma_rmb()

    let mut best_slot: usize = 0;
    let mut best_changed: usize = 0;
    let start = (*cursor as usize) % total_slots;

    for step in 0..total_slots {
        let slot = (start + step) % total_slots;
        let descriptor = slot / slots_per_buf;
        let offset = (slot % slots_per_buf) * period_bytes;
        let chunk = &buffers[descriptor][offset..offset + period_bytes];
        let mut changed = 0usize;
        for w in chunk.chunks_exact(8) {
            let word = u64::from_ne_bytes([w[0], w[1], w[2], w[3], w[4], w[5], w[6], w[7]]);
            if word != AUDIO_SENTINEL_WORD {
                changed += 8;
            }
        }
        if changed > best_changed {
            best_changed = changed;
            best_slot = slot;
            if best_changed == period_bytes {
                break;
            }
        }
    }

    if best_changed < period_bytes / 2 {
        return -libc::ENODATA;
    }

    let descriptor = best_slot / slots_per_buf;
    let offset = (best_slot % slots_per_buf) * period_bytes;
    destination[..period_bytes]
        .copy_from_slice(&buffers[descriptor][offset..offset + period_bytes]);
    buffers[descriptor][offset..offset + period_bytes].fill(GC570D_AUDIO_SENTINEL);
    *cursor = ((best_slot + 1) % total_slots) as u32;

    std::sync::atomic::fence(Ordering::Release); // dma_wmb()
    0
}

fn audio_take_period_dma(
    bufs: &[Option<DmaBuffer>; 2],
    cursor: &mut u32,
    destination: &mut [u8],
) -> i32 {
    let (Some(b0), Some(b1)) = (bufs[0], bufs[1]) else {
        return -libc::ENODEV;
    };
    let req = GC570D_AUDIO_BUFFER_SIZE as usize;
    if b0.vaddr.is_null() || b1.vaddr.is_null() || b0.aligned_size < req || b1.aligned_size < req {
        return -libc::ENODEV;
    }
    // SAFETY: `b0.vaddr` and `b1.vaddr` are distinct live coherent DMA
    // allocations of at least `GC570D_AUDIO_BUFFER_SIZE` bytes, exclusively
    // accessed here while the caller holds the channel's `audio*_pcm_buffers` lock.
    let (s0, s1) = unsafe {
        (
            std::slice::from_raw_parts_mut(b0.vaddr, req),
            std::slice::from_raw_parts_mut(b1.vaddr, req),
        )
    };
    let mut slices = [s0, s1];
    audio_take_period(&mut slices, cursor, destination)
}

/* ------------------------------------------------------------------ */
/* PipeWire node/tap naming, volume/mute, and ring publication         */
/* ------------------------------------------------------------------ */

/// Resolve the PipeWire audio node name for `port` (0 = HDMI IN 1, 1 = HDMI IN 2).
pub fn audio_node_name(port: usize, pci_bdf: Option<&str>) -> String {
    let env_key = if port == 0 {
        "EVERLIVE_AUDIO_NODE_1"
    } else {
        "EVERLIVE_AUDIO_NODE_2"
    };
    if let Ok(v) = std::env::var(env_key) {
        if !v.is_empty() {
            return v;
        }
    }
    let mut buf = [0u8; 96];
    if let Ok(len) = card_audio_node_name("gc570d", port, pci_bdf, &mut buf) {
        if let Ok(s) = std::str::from_utf8(&buf[..len]) {
            return s.to_string();
        }
    }
    if port == 0 {
        "gc570d_hdmi1_audio".to_string()
    } else {
        "gc570d_hdmi2_audio".to_string()
    }
}

/// Resolve the PipeWire audio tap sink name (`everlive-capture-audio` or
/// BDF-isolated variant).
pub fn audio_tap_name(pci_bdf: Option<&str>) -> String {
    let mut buf = [0u8; 96];
    if let Ok(len) = card_audio_tap_name("gc570d", pci_bdf, &mut buf) {
        if let Ok(s) = std::str::from_utf8(&buf[..len]) {
            return s.to_string();
        }
    }
    AUDIO_TAP_DEFAULT.to_string()
}

/// Start `everlive_core::audio_tap` for GC570D (48 kHz stereo S16_LE).
pub fn audio_tap_init(dev: &Gc570dDev, pci_bdf: Option<&str>) -> i32 {
    let name = audio_tap_name(pci_bdf);
    let ret = audio_tap_start(Some(&name));
    if ret == 0 {
        audio_tap_set_format(GC570D_AUDIO_RATE_HZ, GC570D_AUDIO_CHANNELS);
        dev.audio_tap_enabled.store(true, Ordering::SeqCst);
    }
    ret
}

/// Stop `everlive_core::audio_tap`.
pub fn audio_tap_shutdown(dev: &Gc570dDev) {
    dev.audio_tap_enabled.store(false, Ordering::SeqCst);
    audio_tap_stop();
}

pub fn audio_set_active_port(dev: &Gc570dDev, port: u8) {
    dev.audio_active_port
        .store(if port == 0 { 0 } else { 1 }, Ordering::SeqCst);
}

pub fn audio_active_port(dev: &Gc570dDev) -> usize {
    usize::from(dev.audio_active_port.load(Ordering::SeqCst) != 0)
}

pub fn audio_set_volume(dev: &Gc570dDev, volume_pct: i32) {
    let clamped = volume_pct.clamp(0, GC570D_AUDIO_VOLUME_MAX);
    dev.audio_volume_pct.store(clamped, Ordering::SeqCst);
}

pub fn audio_volume(dev: &Gc570dDev) -> i32 {
    dev.audio_volume_pct.load(Ordering::SeqCst)
}

pub fn audio_set_muted(dev: &Gc570dDev, muted: bool) {
    dev.audio_muted.store(muted, Ordering::SeqCst);
}

pub fn audio_muted(dev: &Gc570dDev) -> bool {
    dev.audio_muted.load(Ordering::SeqCst)
}

/// Scale interleaved S16_LE PCM by `volume_pct` (0..=150) with saturation.
pub fn audio_scale_s16le(src: &[u8], dst: &mut [u8], volume_pct: i32) -> usize {
    let samples = (src.len().min(dst.len())) / 2;
    for i in 0..samples {
        let s = i16::from_le_bytes([src[i * 2], src[i * 2 + 1]]) as i32;
        let scaled = ((s * volume_pct) / 100).clamp(i16::MIN as i32, i16::MAX as i32) as i16;
        let bytes = scaled.to_le_bytes();
        dst[i * 2] = bytes[0];
        dst[i * 2 + 1] = bytes[1];
    }
    samples * 2
}

/// Publish a captured period to `dev.audio_streams[port]` and, when `port`
/// is active and unmuted, forward it to `everlive_core::audio_tap`.
pub fn audio_push_period(dev: &Gc570dDev, port: usize, period: &[u8]) {
    if port >= 2 || period.is_empty() {
        return;
    }
    let period_bytes = GC570D_AUDIO_PERIOD_BYTES as usize;
    let max_buf = GC570D_AUDIO_PCM_BUFFER_MAX as usize;
    if port == 0 {
        let prev = dev.audio0_pcm_pos.load(Ordering::SeqCst);
        dev.audio0_pcm_pos
            .store((prev + period.len()) % max_buf, Ordering::SeqCst);
    } else {
        let prev = dev.audio_pcm_pos.load(Ordering::SeqCst);
        dev.audio_pcm_pos
            .store((prev + period.len()) % max_buf, Ordering::SeqCst);
    }

    {
        let mut st = dev.audio_streams[port]
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if st.ring.len() < GC570D_AUDIO_RING_CAPACITY {
            st.ring.resize(GC570D_AUDIO_RING_CAPACITY, 0);
        }
        if st.fill > 8 * period_bytes {
            let target = 4 * period_bytes;
            let excess = st.fill - target;
            st.tail = (st.tail + excess) % GC570D_AUDIO_RING_CAPACITY;
            st.fill = target;
        }
        if st.fill + period.len() > GC570D_AUDIO_RING_CAPACITY {
            let drop = (st.fill + period.len()).min(GC570D_AUDIO_RING_CAPACITY * 2)
                - GC570D_AUDIO_RING_CAPACITY;
            let drop = drop.min(st.fill);
            st.tail = (st.tail + drop) % GC570D_AUDIO_RING_CAPACITY;
            st.fill -= drop;
        }
        let chunk = if period.len() > GC570D_AUDIO_RING_CAPACITY {
            &period[period.len() - GC570D_AUDIO_RING_CAPACITY..]
        } else {
            period
        };
        let head = st.head;
        let first = (GC570D_AUDIO_RING_CAPACITY - head).min(chunk.len());
        st.ring[head..head + first].copy_from_slice(&chunk[..first]);
        if chunk.len() > first {
            let rem = chunk.len() - first;
            st.ring[..rem].copy_from_slice(&chunk[first..]);
        }
        st.head = (head + chunk.len()) % GC570D_AUDIO_RING_CAPACITY;
        st.fill += chunk.len();
        st.periods_published += 1;
    }

    if port == audio_active_port(dev)
        && dev.audio_tap_enabled.load(Ordering::SeqCst)
        && !audio_muted(dev)
        && audio_tap_active()
    {
        let vol = audio_volume(dev);
        if vol <= 0 {
            return;
        }
        if vol == 100 {
            audio_tap_write(period, 16);
        } else {
            let mut scaled = [0u8; 4096];
            let capped = period.len().min(scaled.len());
            let written = audio_scale_s16le(&period[..capped], &mut scaled, vol);
            if written > 0 {
                audio_tap_write(&scaled[..written], 16);
            }
        }
    }
}

/// Drain up to `dst.len()` bytes from `dev.audio_streams[port]`.
pub fn audio_read_ring(dev: &Gc570dDev, port: usize, dst: &mut [u8]) -> usize {
    if port >= 2 || dst.is_empty() {
        return 0;
    }
    let mut st = dev.audio_streams[port]
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let to_copy = st.fill.min(dst.len());
    if to_copy == 0 {
        return 0;
    }
    let tail = st.tail;
    let first = (GC570D_AUDIO_RING_CAPACITY - tail).min(to_copy);
    dst[..first].copy_from_slice(&st.ring[tail..tail + first]);
    if to_copy > first {
        let rem = to_copy - first;
        dst[first..to_copy].copy_from_slice(&st.ring[..rem]);
    }
    st.tail = (tail + to_copy) % GC570D_AUDIO_RING_CAPACITY;
    st.fill -= to_copy;
    to_copy
}

/* ------------------------------------------------------------------ */
/* DMA programming, allocation, and recovery                           */
/* ------------------------------------------------------------------ */

struct AudioRegs {
    format: u32,
    rate: u32,
    buffer0: u32,
    buffer1: u32,
}

const AUDIO_REGS: [AudioRegs; 2] = [
    AudioRegs {
        format: GC570D_AUDIO0_FORMAT,
        rate: GC570D_AUDIO0_RATE,
        buffer0: GC570D_AUDIO0_BUFFER0,
        buffer1: GC570D_AUDIO0_BUFFER1,
    },
    AudioRegs {
        format: GC570D_AUDIO_FORMAT,
        rate: GC570D_AUDIO_RATE,
        buffer0: GC570D_AUDIO_BUFFER0,
        buffer1: GC570D_AUDIO_BUFFER1,
    },
];

fn program_audio_dma_regs(dev: &Gc570dDev, port: usize, bufs: &[Option<DmaBuffer>; 2]) -> i32 {
    let (Some(b0), Some(b1)) = (bufs[0], bufs[1]) else {
        return -libc::ENODEV;
    };
    let size = GC570D_AUDIO_BUFFER_SIZE as usize;
    if b0.vaddr.is_null() || b1.vaddr.is_null() || b0.aligned_size < size || b1.aligned_size < size
    {
        return -libc::ENODEV;
    }
    for buf in [b0, b1] {
        // SAFETY: `buf.vaddr` is a live coherent DMA allocation of at least
        // `GC570D_AUDIO_BUFFER_SIZE` bytes owned by the channel's buffer mutex.
        unsafe {
            std::ptr::write_bytes(buf.vaddr, GC570D_AUDIO_SENTINEL, size);
        }
    }
    let regs = &AUDIO_REGS[port];
    dev.mmio.writel(regs.format, 0);
    dev.mmio.writel(GC570D_AUDIO_GLOBAL_FORMAT, 0);
    dev.mmio.writel(regs.rate, GC570D_AUDIO_PERIOD_FRAMES);
    dev.mmio.writel(regs.buffer0, b0.iova as u32);
    dev.mmio.writel(regs.buffer0 + 4, (b0.iova >> 32) as u32);
    dev.mmio.writel(regs.buffer1, b1.iova as u32);
    dev.mmio.writel(regs.buffer1 + 4, (b1.iova >> 32) as u32);
    std::sync::atomic::fence(Ordering::Release); // dma_wmb()
    0
}

fn free_audio_dma_buffers(
    dev: &Gc570dDev,
    buffers_mutex: &std::sync::Mutex<[Option<DmaBuffer>; 2]>,
) {
    let slots = {
        let mut g = buffers_mutex.lock().unwrap_or_else(|e| e.into_inner());
        std::mem::take(&mut *g)
    };
    for buf in slots.into_iter().flatten() {
        crate::dmamap::dma_free_coherent(dev, GC570D_AUDIO_BUFFER_SIZE as usize, buf);
    }
}

fn alloc_audio_dma_buffers(
    dev: &Gc570dDev,
    buffers_mutex: &std::sync::Mutex<[Option<DmaBuffer>; 2]>,
) -> i32 {
    let size = GC570D_AUDIO_BUFFER_SIZE as usize;
    let mut allocated = [None, None];
    for slot in &mut allocated {
        let Some(buf) = crate::dmamap::dma_alloc_coherent(dev, size) else {
            for b in allocated.into_iter().flatten() {
                crate::dmamap::dma_free_coherent(dev, size, b);
            }
            return -libc::ENOMEM;
        };
        // SAFETY: `buf.vaddr` is a newly allocated coherent buffer of
        // `buf.aligned_size >= size` bytes.
        unsafe {
            std::ptr::write_bytes(buf.vaddr, GC570D_AUDIO_SENTINEL, size);
        }
        *slot = Some(buf);
    }
    *buffers_mutex.lock().unwrap_or_else(|e| e.into_inner()) = allocated;
    0
}

/// C `gc570d_audio_recover_locked` (gc570d-audio.c:695): caller holds
/// `capture_lock`. Returns `1` on recovery, `0` if not applicable, or a
/// negative errno.
pub fn audio_recover_locked(dev: &Gc570dDev) -> i32 {
    if !dev.audio_prepared.load(Ordering::SeqCst)
        || !dev.audio_running.load(Ordering::SeqCst)
        || !dev.audio_recovering.load(Ordering::SeqCst)
    {
        return 0;
    }

    let ret = crate::receiver::it6802_audio_output_set(dev, true);
    if ret != 0 {
        return ret;
    }

    audio_update_start_bit(dev, GC570D_AUDIO_START_BIT, false);
    dev.mmio.writel(
        GC570D_REG_IRQ_STATUS,
        GC570D_AUDIO_IRQ | GC570D_AUDIO_TERM_IRQ,
    );
    crate::dma::reset_audio_channel(dev, GC570D_AUDIO_CHANNEL);

    {
        let bufs = dev
            .audio_pcm_buffers
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let r = program_audio_dma_regs(dev, 1, &bufs);
        if r != 0 {
            return r;
        }
    }
    dev.audio_pcm_cursor.store(0, Ordering::SeqCst);
    dev.audio_irq_pending.store(0, Ordering::SeqCst);
    dev.mmio.writel(
        GC570D_REG_IRQ_STATUS,
        GC570D_AUDIO_IRQ | GC570D_AUDIO_TERM_IRQ,
    );
    dev.audio_term_baseline.store(
        dev.irq_audio_term.load(Ordering::SeqCst) as u64,
        Ordering::SeqCst,
    );
    dev.audio_stop_pending.store(true, Ordering::SeqCst);
    if !dev.audio_running.load(Ordering::SeqCst) {
        return -libc::ESHUTDOWN;
    }
    audio_update_start_bit(dev, GC570D_AUDIO_START_BIT, true);
    dev.audio_thread_error.store(0, Ordering::SeqCst);
    dev.audio_recovering.store(false, Ordering::SeqCst);
    dev.audio_wait.wake();

    dev_info(
        dev.dev_name(),
        "HDMI IN 2 audio signal stable; restarted the open PCM capture",
    );
    1
}

/// C `gc570d_audio0_recover_locked` (gc570d-audio.c:1171): caller holds
/// `capture_lock`. Returns `1` on recovery, `0` if not applicable, or a
/// negative errno.
pub fn audio0_recover_locked(dev: &Gc570dDev) -> i32 {
    if dev.suspended.load(Ordering::SeqCst)
        || !dev.audio0_prepared.load(Ordering::SeqCst)
        || !dev.audio0_running.load(Ordering::SeqCst)
        || !dev.audio0_recovering.load(Ordering::SeqCst)
    {
        return 0;
    }

    if !dev.video0_streaming.load(Ordering::SeqCst) {
        let ret = crate::receiver::it68051_video_output_on(dev);
        if ret != 0 {
            return ret;
        }
    }
    let ret = crate::receiver::it68051_audio_output_set(dev, true);
    if ret != 0 {
        return ret;
    }

    audio_update_start_bit(dev, GC570D_AUDIO0_START_BIT, false);
    dev.mmio.writel(
        GC570D_REG_IRQ_STATUS,
        GC570D_AUDIO0_IRQ | GC570D_AUDIO0_TERM_IRQ,
    );
    crate::dma::reset_audio_channel(dev, GC570D_AUDIO0_CHANNEL);

    {
        let bufs = dev
            .audio0_pcm_buffers
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let r = program_audio_dma_regs(dev, 0, &bufs);
        if r != 0 {
            return r;
        }
    }
    dev.audio0_pcm_cursor.store(0, Ordering::SeqCst);
    dev.audio0_irq_pending.store(0, Ordering::SeqCst);
    dev.mmio.writel(
        GC570D_REG_IRQ_STATUS,
        GC570D_AUDIO0_IRQ | GC570D_AUDIO0_TERM_IRQ,
    );
    dev.audio0_term_baseline.store(
        dev.irq_audio0_term.load(Ordering::SeqCst) as u64,
        Ordering::SeqCst,
    );
    dev.audio0_stop_pending.store(true, Ordering::SeqCst);
    if !dev.audio0_running.load(Ordering::SeqCst) {
        return -libc::ESHUTDOWN;
    }
    audio_update_start_bit(dev, GC570D_AUDIO0_START_BIT, true);
    dev.audio0_thread_error.store(0, Ordering::SeqCst);
    dev.audio0_recovering.store(false, Ordering::SeqCst);
    dev.audio0_wait.wake();

    dev_info(
        dev.dev_name(),
        "HDMI IN 1 audio signal stable; restarted the open PCM capture",
    );
    1
}

/* ------------------------------------------------------------------ */
/* PCM capture threads                                                 */
/* ------------------------------------------------------------------ */

/// C `gc570d_audio_pcm_thread` (gc570d-audio.c:748) — HDMI IN 2.
pub fn audio_pcm_thread(dev: Arc<Gc570dDev>) {
    let dev = &*dev;
    let mut period = vec![0u8; GC570D_AUDIO_PERIOD_BYTES as usize];
    let mut next_recovery_ns: u64 = 0;

    while !crate::runtime::kthread_should_stop() {
        dev.audio_wait.wait_event(|| {
            crate::runtime::kthread_should_stop() || dev.audio_running.load(Ordering::SeqCst)
        });
        if crate::runtime::kthread_should_stop() {
            break;
        }

        if dev.video_no_signal.load(Ordering::SeqCst) || dev.audio_recovering.load(Ordering::SeqCst)
        {
            if !dev.audio_recovering.load(Ordering::SeqCst) {
                dev.audio_recovering.store(true, Ordering::SeqCst);
                dev.audio_irq_pending.store(0, Ordering::SeqCst);
                audio_update_start_bit(dev, GC570D_AUDIO_START_BIT, false);
                dev.mmio.writel(GC570D_REG_IRQ_STATUS, GC570D_AUDIO_IRQ);
            }
            period.fill(0);
            audio_push_period(dev, 1, &period);

            let now = ktime_get_ns();
            if !dev.video_no_signal.load(Ordering::SeqCst) && now >= next_recovery_ns {
                if let Ok(guard) = dev.capture_lock.try_lock() {
                    let ret = audio_recover_locked(dev);
                    drop(guard);
                    next_recovery_ns = ktime_get_ns() + 250 * NSEC_PER_MSEC;
                    if ret > 0 {
                        continue;
                    }
                }
            }
            usleep_range(10_000, 11_000);
            continue;
        }

        let waited = dev.audio_wait.wait_event_timeout(
            || {
                crate::runtime::kthread_should_stop()
                    || !dev.audio_running.load(Ordering::SeqCst)
                    || dev.video_no_signal.load(Ordering::SeqCst)
                    || dev.audio_recovering.load(Ordering::SeqCst)
                    || dev.audio_irq_pending.load(Ordering::SeqCst) != 0
                    || (dev.mmio.readl(GC570D_REG_IRQ_STATUS) & GC570D_AUDIO_IRQ) != 0
            },
            200,
        );
        if crate::runtime::kthread_should_stop() {
            break;
        }
        if !dev.audio_running.load(Ordering::SeqCst)
            || dev.video_no_signal.load(Ordering::SeqCst)
            || dev.audio_recovering.load(Ordering::SeqCst)
        {
            continue;
        }
        if waited <= 0 {
            dev.audio_thread_error
                .store(-libc::ETIMEDOUT, Ordering::SeqCst);
            dev.audio_recovering.store(true, Ordering::SeqCst);
            dev.audio_irq_pending.store(0, Ordering::SeqCst);
            audio_update_start_bit(dev, GC570D_AUDIO_START_BIT, false);
            dev.mmio.writel(GC570D_REG_IRQ_STATUS, GC570D_AUDIO_IRQ);
            dev_warn(
                dev.dev_name(),
                "HDMI IN 2 audio DMA paused; keeping the open PCM alive with silence until the signal returns",
            );
            continue;
        }

        dev.audio_irq_pending.store(0, Ordering::SeqCst);
        dev.mmio.writel(GC570D_REG_IRQ_STATUS, GC570D_AUDIO_IRQ);

        let index = (dev.mmio.readl(GC570D_AUDIO_DESC_INDEX) >> (GC570D_AUDIO_CHANNEL * 2)) & 0x03;
        if !(1..=2).contains(&index) {
            dev.audio_thread_error.store(-libc::EIO, Ordering::SeqCst);
            dev.audio_running.store(false, Ordering::SeqCst);
            dev.audio_recovering.store(false, Ordering::SeqCst);
            dev.audio_irq_pending.store(0, Ordering::SeqCst);
            audio_update_start_bit(dev, GC570D_AUDIO_START_BIT, false);
            dev.mmio.writel(GC570D_REG_IRQ_STATUS, GC570D_AUDIO_IRQ);
            continue;
        }

        loop {
            let mut cursor = dev.audio_pcm_cursor.load(Ordering::SeqCst);
            let ret = {
                let bufs = dev
                    .audio_pcm_buffers
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                audio_take_period_dma(&bufs, &mut cursor, &mut period)
            };
            dev.audio_pcm_cursor.store(cursor, Ordering::SeqCst);
            if ret == 0 {
                audio_push_period(dev, 1, &period);
                continue;
            }
            if ret != -libc::ENODATA {
                dev.audio_thread_error.store(ret, Ordering::SeqCst);
                dev.audio_running.store(false, Ordering::SeqCst);
                dev.audio_recovering.store(false, Ordering::SeqCst);
                dev.audio_irq_pending.store(0, Ordering::SeqCst);
                audio_update_start_bit(dev, GC570D_AUDIO_START_BIT, false);
                dev.mmio.writel(GC570D_REG_IRQ_STATUS, GC570D_AUDIO_IRQ);
            }
            break;
        }
    }
}

/// C `gc570d_audio0_pcm_thread` (gc570d-audio.c:1254) — HDMI IN 1.
pub fn audio0_pcm_thread(dev: Arc<Gc570dDev>) {
    let dev = &*dev;
    let mut period = vec![0u8; GC570D_AUDIO_PERIOD_BYTES as usize];
    let mut next_recovery_ns: u64 = 0;

    while !crate::runtime::kthread_should_stop() {
        dev.audio0_wait.wait_event(|| {
            crate::runtime::kthread_should_stop() || dev.audio0_running.load(Ordering::SeqCst)
        });
        if crate::runtime::kthread_should_stop() {
            break;
        }

        if dev.video0_no_signal.load(Ordering::SeqCst)
            || dev.audio0_recovering.load(Ordering::SeqCst)
        {
            if !dev.audio0_recovering.load(Ordering::SeqCst) {
                dev.audio0_recovering.store(true, Ordering::SeqCst);
                dev.audio0_irq_pending.store(0, Ordering::SeqCst);
                audio_update_start_bit(dev, GC570D_AUDIO0_START_BIT, false);
                dev.mmio.writel(GC570D_REG_IRQ_STATUS, GC570D_AUDIO0_IRQ);
            }
            period.fill(0);
            audio_push_period(dev, 0, &period);

            let now = ktime_get_ns();
            if (!dev.video0_streaming.load(Ordering::SeqCst)
                || (!dev.video0_no_signal.load(Ordering::SeqCst)
                    && dev.video0_receiver_output_valid.load(Ordering::SeqCst)))
                && now >= next_recovery_ns
            {
                if let Ok(guard) = dev.capture_lock.try_lock() {
                    let ret = audio0_recover_locked(dev);
                    drop(guard);
                    next_recovery_ns = ktime_get_ns() + 250 * NSEC_PER_MSEC;
                    if ret > 0 {
                        continue;
                    }
                }
            }
            usleep_range(10_000, 11_000);
            continue;
        }

        let waited = dev.audio0_wait.wait_event_timeout(
            || {
                crate::runtime::kthread_should_stop()
                    || !dev.audio0_running.load(Ordering::SeqCst)
                    || dev.video0_no_signal.load(Ordering::SeqCst)
                    || dev.audio0_recovering.load(Ordering::SeqCst)
                    || dev.audio0_irq_pending.load(Ordering::SeqCst) != 0
                    || (dev.mmio.readl(GC570D_REG_IRQ_STATUS) & GC570D_AUDIO0_IRQ) != 0
            },
            100,
        );
        if crate::runtime::kthread_should_stop() {
            break;
        }
        if !dev.audio0_running.load(Ordering::SeqCst)
            || dev.video0_no_signal.load(Ordering::SeqCst)
            || dev.audio0_recovering.load(Ordering::SeqCst)
        {
            continue;
        }
        if waited <= 0 {
            dev.audio0_thread_error
                .store(-libc::ETIMEDOUT, Ordering::SeqCst);
            dev.audio0_recovering.store(true, Ordering::SeqCst);
            dev.audio0_irq_pending.store(0, Ordering::SeqCst);
            audio_update_start_bit(dev, GC570D_AUDIO0_START_BIT, false);
            dev.mmio.writel(GC570D_REG_IRQ_STATUS, GC570D_AUDIO0_IRQ);
            dev_warn(
                dev.dev_name(),
                "HDMI IN 1 audio DMA paused; keeping the open PCM alive with silence until the signal returns",
            );
            continue;
        }

        dev.audio0_irq_pending.store(0, Ordering::SeqCst);
        dev.mmio.writel(GC570D_REG_IRQ_STATUS, GC570D_AUDIO0_IRQ);

        let index = dev.mmio.readl(GC570D_AUDIO_DESC_INDEX) & 0x03;
        if !(1..=2).contains(&index) {
            dev.audio0_thread_error.store(-libc::EIO, Ordering::SeqCst);
            dev.audio0_running.store(false, Ordering::SeqCst);
            dev.audio0_recovering.store(false, Ordering::SeqCst);
            dev.audio0_irq_pending.store(0, Ordering::SeqCst);
            audio_update_start_bit(dev, GC570D_AUDIO0_START_BIT, false);
            dev.mmio.writel(GC570D_REG_IRQ_STATUS, GC570D_AUDIO0_IRQ);
            continue;
        }

        loop {
            let mut cursor = dev.audio0_pcm_cursor.load(Ordering::SeqCst);
            let ret = {
                let bufs = dev
                    .audio0_pcm_buffers
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                audio_take_period_dma(&bufs, &mut cursor, &mut period)
            };
            dev.audio0_pcm_cursor.store(cursor, Ordering::SeqCst);
            if ret == 0 {
                audio_push_period(dev, 0, &period);
                continue;
            }
            if ret != -libc::ENODATA {
                dev.audio0_thread_error.store(ret, Ordering::SeqCst);
                dev.audio0_running.store(false, Ordering::SeqCst);
                dev.audio0_recovering.store(false, Ordering::SeqCst);
                dev.audio0_irq_pending.store(0, Ordering::SeqCst);
                audio_update_start_bit(dev, GC570D_AUDIO0_START_BIT, false);
                dev.mmio.writel(GC570D_REG_IRQ_STATUS, GC570D_AUDIO0_IRQ);
            }
            break;
        }
    }
}

/* ------------------------------------------------------------------ */
/* PCM stream lifecycle (prepare / trigger / hw_free / start / stop)   */
/* ------------------------------------------------------------------ */

/// C `gc570d_audio_finish_stop` (gc570d-audio.c:892).
pub fn audio_finish_stop(dev: &Gc570dDev) {
    let mut ret = 0;
    if dev.audio_stop_pending.load(Ordering::SeqCst) {
        let baseline = dev.audio_term_baseline.load(Ordering::SeqCst);
        let res = read_poll_timeout(
            || dev.mmio.readl(GC570D_REG_IRQ_STATUS),
            |status| {
                (status & GC570D_AUDIO_TERM_IRQ) != 0
                    || (dev.irq_audio_term.load(Ordering::SeqCst) as u64) != baseline
            },
            100,
            100_000,
        );
        match res {
            Ok(status) => {
                if status & GC570D_AUDIO_TERM_IRQ != 0 {
                    dev.irq_audio_term.fetch_add(1, Ordering::SeqCst);
                }
            }
            Err(e) => ret = e,
        }
        dev.audio_stop_pending.store(false, Ordering::SeqCst);
    }

    dev.mmio.writel(
        GC570D_REG_IRQ_STATUS,
        GC570D_AUDIO_IRQ | GC570D_AUDIO_TERM_IRQ,
    );
    if ret != 0 {
        dev_warn(
            dev.dev_name(),
            "audio DMA termination was not observed before release",
        );
    }
}

/// C `gc570d_audio0_finish_stop` (gc570d-audio.c:1402).
pub fn audio0_finish_stop(dev: &Gc570dDev) {
    let mut ret = 0;
    if dev.audio0_stop_pending.load(Ordering::SeqCst) {
        let baseline = dev.audio0_term_baseline.load(Ordering::SeqCst);
        let res = read_poll_timeout(
            || dev.mmio.readl(GC570D_REG_IRQ_STATUS),
            |status| {
                (status & GC570D_AUDIO0_TERM_IRQ) != 0
                    || (dev.irq_audio0_term.load(Ordering::SeqCst) as u64) != baseline
            },
            100,
            100_000,
        );
        match res {
            Ok(status) => {
                if status & GC570D_AUDIO0_TERM_IRQ != 0 {
                    dev.irq_audio0_term.fetch_add(1, Ordering::SeqCst);
                }
            }
            Err(e) => ret = e,
        }
        dev.audio0_stop_pending.store(false, Ordering::SeqCst);
    }

    dev.mmio.writel(
        GC570D_REG_IRQ_STATUS,
        GC570D_AUDIO0_IRQ | GC570D_AUDIO0_TERM_IRQ,
    );
    if ret != 0 {
        dev_warn(
            dev.dev_name(),
            "HDMI IN 1 audio DMA termination was not observed before release",
        );
    }
}

/// C `gc570d_audio_pcm_prepare` (gc570d-audio.c:955) — HDMI IN 2.
pub fn audio_pcm_prepare(dev: &Arc<Gc570dDev>) -> i32 {
    let _guard = dev.capture_lock.lock().unwrap_or_else(|e| e.into_inner());
    if dev.suspended.load(Ordering::SeqCst) {
        return -libc::EBUSY;
    }
    if dev.audio_prepared.load(Ordering::SeqCst) {
        audio_update_start_bit(dev, GC570D_AUDIO_START_BIT, false);
        crate::dma::reset_audio_channel(dev, GC570D_AUDIO_CHANNEL);
        dev.mmio.writel(
            GC570D_REG_IRQ_STATUS,
            GC570D_AUDIO_IRQ | GC570D_AUDIO_TERM_IRQ,
        );
        let bufs = dev
            .audio_pcm_buffers
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let r = program_audio_dma_regs(dev, 1, &bufs);
        if r != 0 {
            return r;
        }
        dev.audio_pcm_pos.store(0, Ordering::SeqCst);
        dev.audio_pcm_cursor.store(0, Ordering::SeqCst);
        return 0;
    }

    let mut no_signal = false;
    if !dev.video_streaming.load(Ordering::SeqCst) {
        let mut r = crate::receiver::it6802_output_enable(dev);
        if r != 0 && !audio_is_no_signal_error(r) {
            return r;
        }
        if r != 0 {
            no_signal = true;
        } else {
            r = crate::receiver::it6802_format_init(dev);
            if r != 0 && !audio_is_no_signal_error(r) {
                return r;
            }
            no_signal = r != 0;
        }
    } else if dev.video_no_signal.load(Ordering::SeqCst) {
        no_signal = true;
    }
    if !no_signal {
        let r = crate::receiver::it6802_audio_output_set(dev, true);
        if r != 0 && !audio_is_no_signal_error(r) {
            return r;
        }
        no_signal = r != 0;
    }

    let ret = alloc_audio_dma_buffers(dev, &dev.audio_pcm_buffers);
    if ret != 0 {
        return ret;
    }

    crate::dma::reset_audio_channel(dev, GC570D_AUDIO_CHANNEL);
    dev.mmio.writel(
        GC570D_REG_IRQ_STATUS,
        GC570D_AUDIO_IRQ | GC570D_AUDIO_TERM_IRQ,
    );
    {
        let bufs = dev
            .audio_pcm_buffers
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let r = program_audio_dma_regs(dev, 1, &bufs);
        if r != 0 {
            drop(bufs);
            free_audio_dma_buffers(dev, &dev.audio_pcm_buffers);
            return r;
        }
    }

    dev.audio_pcm_pos.store(0, Ordering::SeqCst);
    dev.audio_pcm_cursor.store(0, Ordering::SeqCst);
    dev.audio_thread_error.store(0, Ordering::SeqCst);
    dev.audio_recovering.store(no_signal, Ordering::SeqCst);
    dev.audio_irq_pending.store(0, Ordering::SeqCst);
    dev.audio_prepared.store(true, Ordering::SeqCst);
    crate::dmamap::pci_set_master(dev);
    crate::hw::video_irq_get_locked(dev);
    dev.audio_irq_active.store(true, Ordering::SeqCst);

    let dev2 = Arc::clone(dev);
    let thread = match Kthread::spawn("gc570d-audio1", move || audio_pcm_thread(dev2)) {
        Ok(t) => t,
        Err(e) => {
            let err = -e.raw_os_error().unwrap_or(libc::EIO);
            dev.audio_prepared.store(false, Ordering::SeqCst);
            dev.audio_recovering.store(false, Ordering::SeqCst);
            if dev.audio_irq_active.load(Ordering::SeqCst) {
                crate::hw::video_irq_put_locked(dev);
                dev.audio_irq_active.store(false, Ordering::SeqCst);
            }
            if !dev.video_streaming.load(Ordering::SeqCst)
                && !dev.video0_streaming.load(Ordering::SeqCst)
                && !dev.audio0_prepared.load(Ordering::SeqCst)
            {
                crate::dmamap::pci_clear_master(dev);
            }
            free_audio_dma_buffers(dev, &dev.audio_pcm_buffers);
            return err;
        }
    };
    *dev.audio_thread_handle
        .lock()
        .unwrap_or_else(|e| e.into_inner()) = Some(thread);
    0
}

/// C `gc570d_audio0_pcm_prepare` (gc570d-audio.c:1463) — HDMI IN 1.
pub fn audio0_pcm_prepare(dev: &Arc<Gc570dDev>) -> i32 {
    let _guard = dev.capture_lock.lock().unwrap_or_else(|e| e.into_inner());
    if dev.suspended.load(Ordering::SeqCst) {
        return -libc::EBUSY;
    }
    if dev.audio0_prepared.load(Ordering::SeqCst) {
        audio_update_start_bit(dev, GC570D_AUDIO0_START_BIT, false);
        crate::dma::reset_audio_channel(dev, GC570D_AUDIO0_CHANNEL);
        dev.mmio.writel(
            GC570D_REG_IRQ_STATUS,
            GC570D_AUDIO0_IRQ | GC570D_AUDIO0_TERM_IRQ,
        );
        let bufs = dev
            .audio0_pcm_buffers
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let r = program_audio_dma_regs(dev, 0, &bufs);
        if r != 0 {
            return r;
        }
        dev.audio0_pcm_pos.store(0, Ordering::SeqCst);
        dev.audio0_pcm_cursor.store(0, Ordering::SeqCst);
        return 0;
    }

    let mut no_signal = false;
    if !dev.video0_streaming.load(Ordering::SeqCst) {
        let r = crate::receiver::it68051_video_output_on(dev);
        if r != 0 && !audio_is_no_signal_error(r) {
            return r;
        }
        no_signal = r != 0;
    } else if dev.video0_no_signal.load(Ordering::SeqCst)
        || !dev.video0_receiver_output_valid.load(Ordering::SeqCst)
    {
        no_signal = true;
    }
    if !no_signal {
        let r = crate::receiver::it68051_audio_output_set(dev, true);
        if r != 0 && !audio_is_no_signal_error(r) {
            return r;
        }
        no_signal = r != 0;
    }

    let ret = alloc_audio_dma_buffers(dev, &dev.audio0_pcm_buffers);
    if ret != 0 {
        return ret;
    }

    crate::dma::reset_audio_channel(dev, GC570D_AUDIO0_CHANNEL);
    dev.mmio.writel(
        GC570D_REG_IRQ_STATUS,
        GC570D_AUDIO0_IRQ | GC570D_AUDIO0_TERM_IRQ,
    );
    {
        let bufs = dev
            .audio0_pcm_buffers
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let r = program_audio_dma_regs(dev, 0, &bufs);
        if r != 0 {
            drop(bufs);
            free_audio_dma_buffers(dev, &dev.audio0_pcm_buffers);
            return r;
        }
    }

    dev.audio0_pcm_pos.store(0, Ordering::SeqCst);
    dev.audio0_pcm_cursor.store(0, Ordering::SeqCst);
    dev.audio0_thread_error.store(0, Ordering::SeqCst);
    dev.audio0_recovering.store(no_signal, Ordering::SeqCst);
    dev.audio0_irq_pending.store(0, Ordering::SeqCst);
    dev.audio0_prepared.store(true, Ordering::SeqCst);
    crate::dmamap::pci_set_master(dev);
    crate::hw::video_irq_get_locked(dev);
    dev.audio0_irq_active.store(true, Ordering::SeqCst);

    let dev2 = Arc::clone(dev);
    let thread = match Kthread::spawn("gc570d-audio0", move || audio0_pcm_thread(dev2)) {
        Ok(t) => t,
        Err(e) => {
            let err = -e.raw_os_error().unwrap_or(libc::EIO);
            dev.audio0_prepared.store(false, Ordering::SeqCst);
            dev.audio0_recovering.store(false, Ordering::SeqCst);
            if dev.audio0_irq_active.load(Ordering::SeqCst) {
                crate::hw::video_irq_put_locked(dev);
                dev.audio0_irq_active.store(false, Ordering::SeqCst);
            }
            if !dev.video0_streaming.load(Ordering::SeqCst)
                && !dev.video_streaming.load(Ordering::SeqCst)
                && !dev.audio_prepared.load(Ordering::SeqCst)
            {
                crate::dmamap::pci_clear_master(dev);
            }
            free_audio_dma_buffers(dev, &dev.audio0_pcm_buffers);
            return err;
        }
    };
    *dev.audio0_thread_handle
        .lock()
        .unwrap_or_else(|e| e.into_inner()) = Some(thread);
    0
}

/// C `gc570d_audio_pcm_trigger` (gc570d-audio.c:1098) — HDMI IN 2.
pub fn audio_pcm_trigger(dev: &Gc570dDev, command: i32) -> i32 {
    match command {
        SNDRV_PCM_TRIGGER_START | SNDRV_PCM_TRIGGER_RESUME | SNDRV_PCM_TRIGGER_PAUSE_RELEASE => {
            if !dev.audio_prepared.load(Ordering::SeqCst) {
                return -libc::EIO;
            }
            dev.audio_irq_pending.store(0, Ordering::SeqCst);
            dev.mmio.writel(
                GC570D_REG_IRQ_STATUS,
                GC570D_AUDIO_IRQ | GC570D_AUDIO_TERM_IRQ,
            );
            dev.audio_term_baseline.store(
                dev.irq_audio_term.load(Ordering::SeqCst) as u64,
                Ordering::SeqCst,
            );
            dev.audio_stop_pending.store(true, Ordering::SeqCst);
            dev.audio_running.store(true, Ordering::SeqCst);
            if !dev.audio_recovering.load(Ordering::SeqCst)
                && !dev.video_no_signal.load(Ordering::SeqCst)
            {
                audio_update_start_bit(dev, GC570D_AUDIO_START_BIT, true);
            }
            dev.audio_wait.wake();
            0
        }
        SNDRV_PCM_TRIGGER_STOP | SNDRV_PCM_TRIGGER_SUSPEND | SNDRV_PCM_TRIGGER_PAUSE_PUSH => {
            dev.audio_running.store(false, Ordering::SeqCst);
            dev.audio_irq_pending.store(0, Ordering::SeqCst);
            audio_update_start_bit(dev, GC570D_AUDIO_START_BIT, false);
            dev.mmio.writel(GC570D_REG_IRQ_STATUS, GC570D_AUDIO_IRQ);
            dev.audio_wait.wake();
            0
        }
        _ => -libc::EINVAL,
    }
}

/// C `gc570d_audio0_pcm_trigger` (gc570d-audio.c:1607) — HDMI IN 1.
pub fn audio0_pcm_trigger(dev: &Gc570dDev, command: i32) -> i32 {
    match command {
        SNDRV_PCM_TRIGGER_START | SNDRV_PCM_TRIGGER_RESUME | SNDRV_PCM_TRIGGER_PAUSE_RELEASE => {
            if !dev.audio0_prepared.load(Ordering::SeqCst) {
                return -libc::EIO;
            }
            dev.audio0_irq_pending.store(0, Ordering::SeqCst);
            dev.mmio.writel(
                GC570D_REG_IRQ_STATUS,
                GC570D_AUDIO0_IRQ | GC570D_AUDIO0_TERM_IRQ,
            );
            dev.audio0_term_baseline.store(
                dev.irq_audio0_term.load(Ordering::SeqCst) as u64,
                Ordering::SeqCst,
            );
            dev.audio0_stop_pending.store(true, Ordering::SeqCst);
            dev.audio0_running.store(true, Ordering::SeqCst);
            if !dev.audio0_recovering.load(Ordering::SeqCst)
                && !dev.video0_no_signal.load(Ordering::SeqCst)
            {
                audio_update_start_bit(dev, GC570D_AUDIO0_START_BIT, true);
            }
            dev.audio0_wait.wake();
            0
        }
        SNDRV_PCM_TRIGGER_STOP | SNDRV_PCM_TRIGGER_SUSPEND | SNDRV_PCM_TRIGGER_PAUSE_PUSH => {
            dev.audio0_running.store(false, Ordering::SeqCst);
            dev.audio0_irq_pending.store(0, Ordering::SeqCst);
            audio_update_start_bit(dev, GC570D_AUDIO0_START_BIT, false);
            dev.mmio.writel(GC570D_REG_IRQ_STATUS, GC570D_AUDIO0_IRQ);
            dev.audio0_wait.wake();
            0
        }
        _ => -libc::EINVAL,
    }
}

/// C `gc570d_audio_pcm_hw_free` (gc570d-audio.c:919) — HDMI IN 2.
pub fn audio_pcm_hw_free(dev: &Gc570dDev) -> i32 {
    dev.audio_running.store(false, Ordering::SeqCst);
    dev.audio_recovering.store(false, Ordering::SeqCst);
    dev.audio_irq_pending.store(0, Ordering::SeqCst);
    audio_update_start_bit(dev, GC570D_AUDIO_START_BIT, false);
    dev.mmio.writel(GC570D_REG_IRQ_STATUS, GC570D_AUDIO_IRQ);
    dev.audio_wait.wake();

    let thread = dev
        .audio_thread_handle
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take();
    if let Some(t) = thread {
        t.stop();
    }

    let _guard = dev.capture_lock.lock().unwrap_or_else(|e| e.into_inner());
    audio_finish_stop(dev);
    free_audio_dma_buffers(dev, &dev.audio_pcm_buffers);
    if dev.audio_irq_active.load(Ordering::SeqCst) {
        crate::hw::video_irq_put_locked(dev);
        dev.audio_irq_active.store(false, Ordering::SeqCst);
    }
    dev.audio_prepared.store(false, Ordering::SeqCst);
    if !dev.video_streaming.load(Ordering::SeqCst)
        && !dev.video0_streaming.load(Ordering::SeqCst)
        && !dev.audio0_prepared.load(Ordering::SeqCst)
    {
        crate::dmamap::pci_clear_master(dev);
    }
    0
}

/// C `gc570d_audio0_pcm_hw_free` (gc570d-audio.c:1429) — HDMI IN 1.
pub fn audio0_pcm_hw_free(dev: &Gc570dDev) -> i32 {
    dev.audio0_running.store(false, Ordering::SeqCst);
    dev.audio0_recovering.store(false, Ordering::SeqCst);
    dev.audio0_irq_pending.store(0, Ordering::SeqCst);
    audio_update_start_bit(dev, GC570D_AUDIO0_START_BIT, false);
    dev.mmio.writel(GC570D_REG_IRQ_STATUS, GC570D_AUDIO0_IRQ);
    dev.audio0_wait.wake();

    let thread = dev
        .audio0_thread_handle
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take();
    if let Some(t) = thread {
        t.stop();
    }

    let _guard = dev.capture_lock.lock().unwrap_or_else(|e| e.into_inner());
    audio0_finish_stop(dev);
    free_audio_dma_buffers(dev, &dev.audio0_pcm_buffers);
    if dev.audio0_irq_active.load(Ordering::SeqCst) {
        crate::hw::video_irq_put_locked(dev);
        dev.audio0_irq_active.store(false, Ordering::SeqCst);
    }
    dev.audio0_prepared.store(false, Ordering::SeqCst);
    if !dev.video0_streaming.load(Ordering::SeqCst)
        && !dev.video_streaming.load(Ordering::SeqCst)
        && !dev.audio_prepared.load(Ordering::SeqCst)
    {
        crate::dmamap::pci_clear_master(dev);
    }
    0
}

/// Prepare and trigger HDMI IN 2 audio capture (userspace `gc570d_start_user_audio_streams`).
pub fn audio_start(dev: &Arc<Gc570dDev>) -> i32 {
    let ret = audio_pcm_prepare(dev);
    if ret != 0 {
        return ret;
    }
    audio_pcm_trigger(dev, SNDRV_PCM_TRIGGER_START)
}

/// Stop and free HDMI IN 2 audio capture.
pub fn audio_stop(dev: &Gc570dDev) {
    let _ = audio_pcm_trigger(dev, SNDRV_PCM_TRIGGER_STOP);
    let _ = audio_pcm_hw_free(dev);
}

/// Prepare and trigger HDMI IN 1 audio capture (userspace `gc570d_start_user_audio_streams`).
pub fn audio0_start(dev: &Arc<Gc570dDev>) -> i32 {
    let ret = audio0_pcm_prepare(dev);
    if ret != 0 {
        return ret;
    }
    audio0_pcm_trigger(dev, SNDRV_PCM_TRIGGER_START)
}

/// Stop and free HDMI IN 1 audio capture.
pub fn audio0_stop(dev: &Gc570dDev) {
    let _ = audio0_pcm_trigger(dev, SNDRV_PCM_TRIGGER_STOP);
    let _ = audio0_pcm_hw_free(dev);
}

/// C `gc570d_audio_pcm_status_show` (gc570d-audio.c:1804).
pub fn audio_pcm_status_show(dev: &Gc570dDev) -> String {
    format!(
        "prepared={} running={} thread_error={} position={} control=0x{:08x} recovering={}\n",
        u8::from(dev.audio_prepared.load(Ordering::SeqCst)),
        u8::from(dev.audio_running.load(Ordering::SeqCst)),
        dev.audio_thread_error.load(Ordering::SeqCst),
        dev.audio_pcm_pos.load(Ordering::SeqCst),
        dev.mmio.readl(GC570D_AUDIO_START),
        u8::from(dev.audio_recovering.load(Ordering::SeqCst)),
    )
}

/// C `gc570d_audio0_pcm_status_show` (gc570d-audio.c:1823).
pub fn audio0_pcm_status_show(dev: &Gc570dDev) -> String {
    format!(
        "prepared={} running={} thread_error={} position={} control=0x{:08x} recovering={}\n",
        u8::from(dev.audio0_prepared.load(Ordering::SeqCst)),
        u8::from(dev.audio0_running.load(Ordering::SeqCst)),
        dev.audio0_thread_error.load(Ordering::SeqCst),
        dev.audio0_pcm_pos.load(Ordering::SeqCst),
        dev.mmio.readl(GC570D_AUDIO_START),
        u8::from(dev.audio0_recovering.load(Ordering::SeqCst)),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dev::PciDev;
    use crate::mmio::MockMmio;
    use crate::regs::{
        GC570D_I2C_ADDRESS, GC570D_I2C_COMMAND, GC570D_I2C_READ_COMMAND, GC570D_I2C_READ_FIFO,
        GC570D_I2C_READ_OK, GC570D_I2C_STATUS, GC570D_I2C_WRITE_COMMAND, GC570D_I2C_WRITE_FIFO,
        GC570D_I2C_WRITE_OK, GC570D_IRQ_I2C0, GC570D_IRQ_I2C1, GC570D_REG_I2C0_BASE,
        GC570D_REG_I2C1_BASE, GC570D_REG_RESET_STATUS,
    };
    use everlive_core::audio_tap::{
        audio_tap_drain_ring_for_test, audio_tap_reset_for_test, audio_tap_set_running_for_test,
    };
    use everlive_core::vfio::VfioContext;
    use std::collections::HashMap;
    use std::sync::atomic::{AtomicBool, AtomicU32};
    use std::sync::{Arc, Mutex};

    struct ArcMmio(Arc<MockMmio>);
    impl crate::mmio::Mmio for ArcMmio {
        fn readl(&self, offset: u32) -> u32 {
            self.0.readl(offset)
        }
        fn writel(&self, offset: u32, val: u32) {
            self.0.writel(offset, val)
        }
        fn len(&self) -> usize {
            self.0.len()
        }
    }

    struct AudioRig {
        dev: Arc<Gc570dDev>,
        mock: Arc<MockMmio>,
        i2c0: Arc<Mutex<HashMap<u8, u8>>>,
        i2c1: Arc<Mutex<HashMap<u8, u8>>>,
    }

    fn make_audio_rig() -> AudioRig {
        let mock = Arc::new(MockMmio::new(0x2000));
        let i2c0 = Arc::new(Mutex::new(HashMap::new()));
        let i2c1 = Arc::new(Mutex::new(HashMap::new()));
        let prev_start = Arc::new(AtomicU32::new(0));

        let r0 = Arc::clone(&i2c0);
        let r1 = Arc::clone(&i2c1);
        let ps = Arc::clone(&prev_start);

        mock.set_hook(Some(Box::new(move |m: &MockMmio, off: u32, val: u32| {
            // I2C0 (IT68051) & I2C1 (IT6802)
            for (base, irq, map) in [
                (GC570D_REG_I2C0_BASE, GC570D_IRQ_I2C0, &r0),
                (GC570D_REG_I2C1_BASE, GC570D_IRQ_I2C1, &r1),
            ] {
                if (base..base + 0x40).contains(&off) {
                    if off == base + GC570D_I2C_COMMAND && val == GC570D_I2C_READ_COMMAND {
                        let addr = m.get_reg(base + GC570D_I2C_ADDRESS) as u8;
                        let v = map.lock().unwrap().get(&addr).copied().unwrap_or(0);
                        m.set_reg(base + GC570D_I2C_STATUS, GC570D_I2C_READ_OK);
                        m.set_reg(base + GC570D_I2C_READ_FIFO, v as u32);
                        m.raise_irq(irq);
                    } else if off == base + GC570D_I2C_COMMAND && val == GC570D_I2C_WRITE_COMMAND {
                        let addr = m.get_reg(base + GC570D_I2C_ADDRESS) as u8;
                        let v = m.get_reg(base + GC570D_I2C_WRITE_FIFO) as u8;
                        map.lock().unwrap().insert(addr, v);
                        m.set_reg(base + GC570D_I2C_STATUS, GC570D_I2C_WRITE_OK);
                        m.raise_irq(irq);
                    }
                    return;
                }
            }
            // Audio reset bits (bit 8 -> ch0, bit 9 -> ch1)
            if off == GC570D_REG_RESET_STATUS && (val & ((1 << 8) | (1 << 9))) != 0 {
                m.set_reg(GC570D_REG_RESET_STATUS, val);
            }
            // Raise termination IRQ when start bits transition 1 -> 0.
            if off == GC570D_AUDIO_START {
                let prev = ps.swap(val, Ordering::SeqCst);
                if (prev & GC570D_AUDIO_START_BIT) != 0 && (val & GC570D_AUDIO_START_BIT) == 0 {
                    m.raise_irq(GC570D_AUDIO_TERM_IRQ);
                }
                if (prev & GC570D_AUDIO0_START_BIT) != 0 && (val & GC570D_AUDIO0_START_BIT) == 0 {
                    m.raise_irq(GC570D_AUDIO0_TERM_IRQ);
                }
            }
        })));

        let dev = Arc::new(Gc570dDev::new(
            PciDev {
                bdf: String::new(),
                vfio: VfioContext::new(),
                irq_event_valid: AtomicBool::new(false),
                resource0_flags: 0,
            },
            Box::new(ArcMmio(Arc::clone(&mock))),
            0x2000,
        ));
        AudioRig {
            dev,
            mock,
            i2c0,
            i2c1,
        }
    }

    #[test]
    fn audio_take_period_extracts_refills_and_wraps() {
        let period_bytes = GC570D_AUDIO_PERIOD_BYTES as usize;
        let slots_per_buf = (GC570D_AUDIO_STAGING_SIZE as usize) / period_bytes;
        let total_slots = 2 * slots_per_buf;
        assert_eq!(slots_per_buf, 24);
        assert_eq!(total_slots, 48);

        let mut b0 = vec![GC570D_AUDIO_SENTINEL; GC570D_AUDIO_BUFFER_SIZE as usize];
        let mut b1 = vec![GC570D_AUDIO_SENTINEL; GC570D_AUDIO_BUFFER_SIZE as usize];
        let mut dst = vec![0u8; period_bytes];
        let mut cursor = 0u32;

        // All sentinel -> -ENODATA.
        {
            let mut bufs = [b0.as_mut_slice(), b1.as_mut_slice()];
            assert_eq!(
                audio_take_period(&mut bufs, &mut cursor, &mut dst),
                -libc::ENODATA
            );
            assert_eq!(cursor, 0);
        }

        // Less than half changed -> -ENODATA.
        b0[..period_bytes / 4].fill(0x11);
        {
            let mut bufs = [b0.as_mut_slice(), b1.as_mut_slice()];
            assert_eq!(
                audio_take_period(&mut bufs, &mut cursor, &mut dst),
                -libc::ENODATA
            );
        }
        b0[..period_bytes].fill(GC570D_AUDIO_SENTINEL);

        // Full period in slot 2 (buffer 0), cursor starts at 0.
        let off2 = 2 * period_bytes;
        for i in 0..period_bytes {
            b0[off2 + i] = (i & 0xff) as u8;
        }
        {
            let mut bufs = [b0.as_mut_slice(), b1.as_mut_slice()];
            assert_eq!(audio_take_period(&mut bufs, &mut cursor, &mut dst), 0);
        }
        assert_eq!(cursor, 3);
        assert_eq!(dst[0], 0);
        assert_eq!(dst[1], 1);
        assert!(b0[off2..off2 + period_bytes]
            .iter()
            .all(|&b| b == GC570D_AUDIO_SENTINEL));

        // Wrap-around from last slot (47 = slot 23 of buffer 1) back to 0.
        cursor = (total_slots - 1) as u32;
        let off_last = (slots_per_buf - 1) * period_bytes;
        b1[off_last..off_last + period_bytes].fill(0x42);
        {
            let mut bufs = [b0.as_mut_slice(), b1.as_mut_slice()];
            assert_eq!(audio_take_period(&mut bufs, &mut cursor, &mut dst), 0);
        }
        assert_eq!(cursor, 0);
        assert!(dst.iter().all(|&b| b == 0x42));
        assert!(b1[off_last..off_last + period_bytes]
            .iter()
            .all(|&b| b == GC570D_AUDIO_SENTINEL));
    }

    #[test]
    fn no_signal_error_and_start_bit_updates() {
        assert!(audio_is_no_signal_error(-libc::ENOLINK));
        assert!(audio_is_no_signal_error(-libc::ENODATA));
        assert!(audio_is_no_signal_error(-libc::ERANGE));
        assert!(audio_is_no_signal_error(-libc::EINVAL));
        assert!(audio_is_no_signal_error(-libc::EILSEQ));
        assert!(audio_is_no_signal_error(-libc::EOPNOTSUPP));
        assert!(!audio_is_no_signal_error(-libc::EIO));

        let rig = make_audio_rig();
        audio_update_start_bit(&rig.dev, GC570D_AUDIO0_START_BIT, true);
        assert_eq!(
            rig.mock.get_reg(GC570D_AUDIO_START),
            GC570D_AUDIO0_START_BIT
        );
        audio_update_start_bit(&rig.dev, GC570D_AUDIO_START_BIT, true);
        assert_eq!(
            rig.mock.get_reg(GC570D_AUDIO_START),
            GC570D_AUDIO0_START_BIT | GC570D_AUDIO_START_BIT
        );
        audio_update_start_bit(&rig.dev, GC570D_AUDIO0_START_BIT, false);
        assert_eq!(rig.mock.get_reg(GC570D_AUDIO_START), GC570D_AUDIO_START_BIT);
    }

    #[test]
    fn node_tap_names_volume_mute_and_ring_delivery() {
        let _g = crate::dmamap::test_serial_lock();
        audio_tap_reset_for_test();

        assert_eq!(audio_node_name(0, None), "gc570d_hdmi1_audio");
        assert_eq!(audio_node_name(1, None), "gc570d_hdmi2_audio");
        assert_eq!(audio_tap_name(None), AUDIO_TAP_DEFAULT);
        assert_eq!(
            audio_node_name(0, Some("0000:01:00.0")),
            "gc570d-01-00-0-hdmi1-audio"
        );

        let rig = make_audio_rig();
        let dev = &rig.dev;
        dev.audio_tap_enabled.store(true, Ordering::SeqCst);
        audio_tap_set_running_for_test(true, 2);

        // Volume scaling & clamping.
        let src_sample = 10_000i16.to_le_bytes();
        let mut scaled = [0u8; 2];
        audio_set_volume(dev, 200);
        assert_eq!(audio_volume(dev), GC570D_AUDIO_VOLUME_MAX);
        audio_scale_s16le(&src_sample, &mut scaled, 50);
        assert_eq!(i16::from_le_bytes(scaled), 5_000);

        // Push to active port 0 -> reaches both audio_streams[0] and audio_tap.
        audio_set_active_port(dev, 0);
        audio_set_volume(dev, 100);
        audio_set_muted(dev, false);
        let period = vec![0x22u8; GC570D_AUDIO_PERIOD_BYTES as usize];
        audio_push_period(dev, 0, &period);

        let mut out = vec![0u8; GC570D_AUDIO_PERIOD_BYTES as usize];
        assert_eq!(audio_read_ring(dev, 0, &mut out), period.len());
        assert_eq!(out, period);

        let mut tap_out = vec![0u8; GC570D_AUDIO_PERIOD_BYTES as usize];
        assert_eq!(audio_tap_drain_ring_for_test(&mut tap_out), period.len());
        assert_eq!(tap_out, period);

        // Muted -> still reaches audio_streams[0], skipped on audio_tap.
        audio_set_muted(dev, true);
        audio_push_period(dev, 0, &period);
        assert_eq!(audio_tap_drain_ring_for_test(&mut tap_out), 0);
        assert_eq!(audio_read_ring(dev, 0, &mut out), period.len());

        audio_tap_reset_for_test();
    }

    #[test]
    fn audio_recover_locked_transitions() {
        let _g = crate::dmamap::test_serial_lock();
        let rig = make_audio_rig();
        let dev = &rig.dev;

        // Guard: not prepared -> 0.
        assert_eq!(audio_recover_locked(dev), 0);

        assert_eq!(alloc_audio_dma_buffers(dev, &dev.audio_pcm_buffers), 0);
        dev.audio_prepared.store(true, Ordering::SeqCst);
        dev.audio_running.store(true, Ordering::SeqCst);
        dev.audio_recovering.store(true, Ordering::SeqCst);

        // Invalid audio (0xaa = 0) -> -ENODATA, recovering stays true.
        rig.i2c1.lock().unwrap().insert(0xaa, 0x00);
        assert_eq!(audio_recover_locked(dev), -libc::ENODATA);
        assert!(dev.audio_recovering.load(Ordering::SeqCst));

        // Valid LPCM 48 kHz 2ch on IT6802 (0xaa = 0x80, 0xab = 0x00, 0xae = 0x02).
        {
            let mut m = rig.i2c1.lock().unwrap();
            m.insert(0xaa, 0x80);
            m.insert(0xab, 0x00);
            m.insert(0xae, 0x02);
        }
        assert_eq!(audio_recover_locked(dev), 1);
        assert!(!dev.audio_recovering.load(Ordering::SeqCst));
        assert_ne!(
            rig.mock.get_reg(GC570D_AUDIO_START) & GC570D_AUDIO_START_BIT,
            0
        );

        free_audio_dma_buffers(dev, &dev.audio_pcm_buffers);
        crate::dmamap::dma_cache_drain(dev);
    }

    #[test]
    fn audio0_recover_locked_transitions() {
        let _g = crate::dmamap::test_serial_lock();
        let rig = make_audio_rig();
        let dev = &rig.dev;

        assert_eq!(audio0_recover_locked(dev), 0);

        assert_eq!(alloc_audio_dma_buffers(dev, &dev.audio0_pcm_buffers), 0);
        dev.video0_streaming.store(true, Ordering::SeqCst);
        dev.audio0_prepared.store(true, Ordering::SeqCst);
        dev.audio0_running.store(true, Ordering::SeqCst);
        dev.audio0_recovering.store(true, Ordering::SeqCst);

        // No SCDT -> -ENODATA.
        rig.i2c0.lock().unwrap().insert(0x19, 0x00);
        assert_eq!(audio0_recover_locked(dev), -libc::ENODATA);
        assert!(dev.audio0_recovering.load(Ordering::SeqCst));

        // Valid IT68051 48 kHz 2ch LPCM: reg19[7]=1, regb1[7]=1, regb0=0, regb5=0x02, regb6=0.
        {
            let mut m = rig.i2c0.lock().unwrap();
            m.insert(0x19, 0x80);
            m.insert(0xb0, 0x00);
            m.insert(0xb1, 0x80);
            m.insert(0xb5, 0x02);
            m.insert(0xb6, 0x00);
        }
        assert_eq!(audio0_recover_locked(dev), 1);
        assert!(!dev.audio0_recovering.load(Ordering::SeqCst));
        assert_ne!(
            rig.mock.get_reg(GC570D_AUDIO_START) & GC570D_AUDIO0_START_BIT,
            0
        );

        free_audio_dma_buffers(dev, &dev.audio0_pcm_buffers);
        crate::dmamap::dma_cache_drain(dev);
    }

    #[test]
    fn start_stop_no_signal_and_live_period_lifecycle() {
        let _g = crate::dmamap::test_serial_lock();
        let rig = make_audio_rig();
        let dev = &rig.dev;

        // Suspended -> -EBUSY.
        dev.suspended.store(true, Ordering::SeqCst);
        assert_eq!(audio_start(dev), -libc::EBUSY);
        assert_eq!(audio0_start(dev), -libc::EBUSY);
        dev.suspended.store(false, Ordering::SeqCst);

        // HDMI IN 2: no-signal start -> silence periods published -> clean stop.
        rig.i2c1.lock().unwrap().insert(0x0a, 0x00);
        assert_eq!(audio_start(dev), 0);
        assert!(dev.audio_prepared.load(Ordering::SeqCst));
        assert!(dev.audio_running.load(Ordering::SeqCst));
        assert!(dev.audio_recovering.load(Ordering::SeqCst));
        assert_eq!(dev.video_irq_users.load(Ordering::SeqCst), 1);

        let deadline = ktime_get_ns() + 2 * crate::runtime::NSEC_PER_SEC;
        while dev.audio_streams[1].lock().unwrap().periods_published < 1
            && ktime_get_ns() < deadline
        {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(dev.audio_streams[1].lock().unwrap().periods_published >= 1);

        audio_stop(dev);
        assert!(!dev.audio_prepared.load(Ordering::SeqCst));
        assert!(!dev.audio_running.load(Ordering::SeqCst));
        assert!(!dev.audio_recovering.load(Ordering::SeqCst));
        assert!(dev.audio_thread_handle.lock().unwrap().is_none());
        assert!(dev
            .audio_pcm_buffers
            .lock()
            .unwrap()
            .iter()
            .all(|b| b.is_none()));
        assert_eq!(dev.video_irq_users.load(Ordering::SeqCst), 0);

        // HDMI IN 1: live DMA period delivery + clean stop.
        dev.video0_streaming.store(true, Ordering::SeqCst);
        dev.video0_no_signal.store(false, Ordering::SeqCst);
        dev.video0_receiver_output_valid
            .store(true, Ordering::SeqCst);
        {
            let mut m = rig.i2c0.lock().unwrap();
            m.insert(0x19, 0x80);
            m.insert(0xb0, 0x00);
            m.insert(0xb1, 0x80);
            m.insert(0xb5, 0x02);
            m.insert(0xb6, 0x00);
        }
        assert_eq!(audio0_start(dev), 0);
        assert!(dev.audio0_prepared.load(Ordering::SeqCst));
        assert!(dev.audio0_running.load(Ordering::SeqCst));
        assert!(!dev.audio0_recovering.load(Ordering::SeqCst));

        // Write a non-sentinel period into buffer 0 and signal audio0 IRQ.
        let period_bytes = GC570D_AUDIO_PERIOD_BYTES as usize;
        {
            let bufs = dev.audio0_pcm_buffers.lock().unwrap();
            let b0 = bufs[0].unwrap();
            // SAFETY: b0 is a live coherent DMA buffer of GC570D_AUDIO_BUFFER_SIZE bytes.
            unsafe {
                std::ptr::write_bytes(b0.vaddr, 0x33, period_bytes);
            }
        }
        rig.mock.set_reg(GC570D_AUDIO_DESC_INDEX, 1);
        dev.audio0_irq_pending.store(1, Ordering::SeqCst);
        dev.audio0_wait.wake();

        let deadline = ktime_get_ns() + 2 * crate::runtime::NSEC_PER_SEC;
        while dev.audio_streams[0].lock().unwrap().periods_published < 1
            && ktime_get_ns() < deadline
        {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let mut got = vec![0u8; period_bytes];
        assert_eq!(audio_read_ring(dev, 0, &mut got), period_bytes);
        assert!(got.iter().all(|&b| b == 0x33));

        audio0_stop(dev);
        assert!(!dev.audio0_prepared.load(Ordering::SeqCst));
        assert!(!dev.audio0_running.load(Ordering::SeqCst));
        assert!(dev.audio0_thread_handle.lock().unwrap().is_none());
        assert!(dev
            .audio0_pcm_buffers
            .lock()
            .unwrap()
            .iter()
            .all(|b| b.is_none()));
        assert_eq!(dev.video_irq_users.load(Ordering::SeqCst), 0);
        crate::dmamap::dma_cache_drain(dev);
    }
}
