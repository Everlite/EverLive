// SPDX-License-Identifier: GPL-2.0-only
//! Video streaming helpers for both HDMI inputs.
//!
//! Port of `tools/opengc570d-userd/src/gc570d-video.c`. Covered:
//! rate/field selection, no-signal slate generation and pacing, the
//! buffer-queue machinery (queue/done/return, no-signal complete,
//! switch-to-no-signal, missed-DMA claim, queue_setup/buffer_prepare),
//! and both Channel 1 (`video_*`) and Channel 0 (`video0_*`) streaming
//! threads, recovery, and start/stop control.
//! Still to land: the V4L2 ioctl layer.

use std::sync::atomic::Ordering;

use crate::dev::Gc570dDev;
use crate::regs::{
    GC570D_DMA0_DESC_ADDRESS, GC570D_DMA0_DESC_CONTROL, GC570D_DMA0_DESC_INDEX,
    GC570D_DMA0_FRAME_IRQ, GC570D_DMA_BURST_FRAMES, GC570D_DMA_CHANNEL, GC570D_DMA_DESC_ADDRESS,
    GC570D_DMA_DESC_CONTROL, GC570D_DMA_DESC_INDEX, GC570D_DMA_FRAME_IRQ, GC570D_DMA_SG_SIZE,
    GC570D_DMA_STREAM_SG_FLAGS, GC570D_REG_IRQ_STATUS, GC570D_VIP0_EVENT_STATUS,
};
use crate::runtime::{div_u64, ktime_get_ns, usleep_range, NSEC_PER_MSEC, NSEC_PER_SEC};

/// C `NSEC_PER_USEC` (linux/time64.h).
const NSEC_PER_USEC: u64 = 1_000;

/* Timing constants (gc570d-video.c:12-21). */
pub const GC570D_HDMI2_LINK_POLL_NS: u64 = 250 * NSEC_PER_MSEC;
pub const GC570D_HDMI2_HPD_DELAY_POLLS: u32 = 4;
pub const GC570D_HDMI2_HPD_RETRY_NS: u64 = 5 * NSEC_PER_SEC;
pub const GC570D_HDMI2_SCDT_STABLE_POLLS: u32 = 2;
pub const GC570D_HDMI2_DMA_TIMEOUT_MS: u64 = 2000;
pub const GC570D_HDMI2_DMA_POLL_MS: u64 = 50;
pub const GC570D_HDMI1_LINK_POLL_NS: u64 = 250 * NSEC_PER_MSEC;
pub const GC570D_HDMI1_STABLE_POLLS: u32 = 2;
pub const GC570D_HDMI1_DMA_TIMEOUT_MS: u64 = 1000;
pub const GC570D_HDMI1_DMA_POLL_MS: u64 = 50;

/* V4L2 field values (linux/videodev2.h). */
pub const V4L2_FIELD_NONE: u32 = 1;
pub const V4L2_FIELD_INTERLACED: u32 = 4;

/* V4L2 pixel format and colorspace constants (gc570d-user-compat.h:893-901). */
pub const V4L2_PIX_FMT_YUYV: u32 = 0x5659_5559;
pub const V4L2_COLORSPACE_SMPTE170M: u32 = 1;
pub const V4L2_COLORSPACE_REC709: u32 = 3;
pub const V4L2_YCBCR_ENC_601: u32 = 1;
pub const V4L2_YCBCR_ENC_709: u32 = 2;
pub const V4L2_QUANTIZATION_LIM_RANGE: u32 = 2;
pub const V4L2_XFER_FUNC_709: u32 = 2;

/* No-signal slate geometry (gc570d.h:152-153). */
pub const GC570D_NO_SIGNAL_WIDTH: u32 = 640;
pub const GC570D_NO_SIGNAL_HEIGHT: u32 = 360;

/// The 640x360 YUYV "no signal" slate, extracted byte-for-byte from
/// `tools/opengc570d-userd/data/gc570d_no_signal_640x360.inc` (generated
/// by scripts/generate-no-signal-asset.sh; do not edit).
pub static GC570D_NO_SIGNAL_YUYV: &[u8; 460_800] =
    include_bytes!("../data/gc570d_no_signal_640x360.bin");

/// C `gc570d_video_is_no_signal_error` (gc570d-video.c:21).
pub fn video_is_no_signal_error(ret: i32) -> bool {
    ret == -libc::ENOLINK
        || ret == -libc::ENODATA
        || ret == -libc::ERANGE
        || ret == -libc::EINVAL
        || ret == -libc::EILSEQ
        || ret == -libc::EOPNOTSUPP
}

/// C `gc570d_video_interval_rate` (gc570d-video.c:27).
pub fn video_interval_rate(frame_interval: u32) -> u16 {
    if frame_interval == 200000 {
        50
    } else {
        60
    }
}

/// C `gc570d_video_source_rate` (gc570d-video.c:38): prefer the measured
/// source rate; the negotiated interval is only a fallback. HDMI IN 1
/// (hdmi0) caps at 60 fps.
pub fn video_source_rate(dev: &Gc570dDev, hdmi0: bool) -> u16 {
    if hdmi0 {
        let mut rate = dev.video0_input_frame_rate.load(Ordering::SeqCst) as u16;
        if rate == 0 || dev.video0_no_signal.load(Ordering::SeqCst) {
            rate = video_interval_rate(dev.video0_frame_interval.load(Ordering::SeqCst));
        }
        // VIP0 capture is capped at 60 fps even for higher-rate inputs.
        if rate > 60 {
            rate = 60;
        }
        rate
    } else {
        let mut rate = dev.video_input_frame_rate.load(Ordering::SeqCst) as u16;
        if rate == 0 || dev.video_no_signal.load(Ordering::SeqCst) {
            rate = video_interval_rate(dev.video_frame_interval.load(Ordering::SeqCst));
        }
        rate
    }
}

/// C `gc570d_video_field` (gc570d-video.c:62): HDMI IN 1 keeps both
/// fields in a woven 1080-line buffer (advertised interlaced); HDMI IN 2
/// reconstructs progressive frames in VIP1.
pub fn video_field(dev: &Gc570dDev, hdmi0: bool) -> u32 {
    if hdmi0
        && !dev.video0_no_signal.load(Ordering::SeqCst)
        && dev.video0_input_interlaced.load(Ordering::SeqCst)
    {
        V4L2_FIELD_INTERLACED
    } else {
        V4L2_FIELD_NONE
    }
}

/// C `gc570d_no_signal_frame_create` (gc570d-video.c:69): build a
/// letterbox/pillarbox YUYV slate of `width`x`height` from the 640x360
/// source with nearest-neighbour scaling. Returns `Err(-EINVAL)` for
/// invalid geometry (C returns `ERR_PTR(-EINVAL)`) and `Err(-ENOMEM)` on
/// allocation failure.
pub fn no_signal_frame_create(width: u16, height: u16) -> Result<Vec<u8>, i32> {
    let source_width = GC570D_NO_SIGNAL_WIDTH;
    let source_height = GC570D_NO_SIGNAL_HEIGHT;

    if width == 0
        || height == 0
        || (width & 1) != 0
        || GC570D_NO_SIGNAL_YUYV.len() != (source_width * source_height * 2) as usize
    {
        return Err(-libc::EINVAL);
    }

    let width = width as u32;
    let height = height as u32;
    let frame_size = width as usize * height as usize * 2;
    let mut frame = vec![0u8; frame_size];

    // Limited-range Rec.709 black for the letterbox/pillarbox area.
    for y in 0..height as usize {
        let line = &mut frame[y * width as usize * 2..(y + 1) * width as usize * 2];
        for x in (0..width as usize).step_by(2) {
            line[x * 2] = 16;
            line[x * 2 + 1] = 128;
            line[x * 2 + 2] = 16;
            line[x * 2 + 3] = 128;
        }
    }

    let (scaled_width, scaled_height) = if width * source_height <= height * source_width {
        (width, width * source_height / source_width)
    } else {
        (height * source_width / source_height, height)
    };
    let scaled_width = scaled_width & !1;
    if scaled_width == 0 || scaled_height == 0 {
        return Err(-libc::EINVAL);
    }
    let x_offset = ((width - scaled_width) / 2) & !1;
    let y_offset = (height - scaled_height) / 2;

    let src = GC570D_NO_SIGNAL_YUYV.as_slice();
    // Nearest-neighbour scaling preserves crisp edges in this status slate.
    for y in 0..scaled_height {
        let source_y = y * source_height / scaled_height;
        let source = &src[source_y as usize * source_width as usize * 2..];
        let dest_start = ((y + y_offset) as usize) * width as usize * 2 + x_offset as usize * 2;
        let destination = &mut frame[dest_start..dest_start + scaled_width as usize * 2];

        for x in (0..scaled_width).step_by(2) {
            let source_x0 = x * source_width / scaled_width;
            let source_x1 = (x + 1) * source_width / scaled_width;
            let chroma_x = ((source_x0 + source_x1) / 2) & !1;
            let source_pair0 = (source_x0 & !1) * 2;
            let source_pair1 = (source_x1 & !1) * 2;
            let chroma_pair = chroma_x * 2;

            let xi = x as usize;
            destination[xi * 2] =
                source[(source_pair0 + if source_x0 & 1 != 0 { 2 } else { 0 }) as usize];
            destination[xi * 2 + 1] = source[(chroma_pair + 1) as usize];
            destination[xi * 2 + 2] =
                source[(source_pair1 + if source_x1 & 1 != 0 { 2 } else { 0 }) as usize];
            destination[xi * 2 + 3] = source[(chroma_pair + 3) as usize];
        }
    }

    Ok(frame)
}

/// C `gc570d_no_signal_pace` (gc570d-video.c:163): advance the frame
/// deadline by one frame interval and sleep until it.
pub fn no_signal_pace(frame_interval: u32, deadline_ns: &mut u64) {
    let interval_ns = frame_interval as u64 * 100;
    let now = ktime_get_ns();

    if *deadline_ns == 0 || *deadline_ns < now {
        *deadline_ns = now;
    }
    *deadline_ns += interval_ns;
    if *deadline_ns <= now {
        return;
    }

    let delay_us = div_u64(*deadline_ns - now, NSEC_PER_USEC as u32);
    if delay_us != 0 {
        usleep_range(delay_us, delay_us + 200);
    }
}

/// C `gc570d_video_frame_size` (gc570d-video.c:200).
pub fn video_frame_size(dev: &Gc570dDev) -> usize {
    dev.video_width.load(Ordering::SeqCst) as usize
        * dev.video_height.load(Ordering::SeqCst) as usize
        * 2
}

/* ------------------------------------------------------------------ */
/* Buffer queue machinery (gc570d-video.c:147-253, 675-717;            */
/* gc570d-userspace.c:1875-1922 vb2_buffer_done emulation)             */
/* ------------------------------------------------------------------ */

/// C `enum vb2_buffer_state` (gc570d-user-compat.h:919).
pub const VB2_BUF_STATE_DEQUEUED: i32 = 0;
pub const VB2_BUF_STATE_QUEUED: i32 = 1;
pub const VB2_BUF_STATE_ACTIVE: i32 = 2;
pub const VB2_BUF_STATE_DONE: i32 = 3;
pub const VB2_BUF_STATE_ERROR: i32 = 4;

use crate::dev::{snd_jack_report, Gc570dBuffer, SND_JACK_LINEIN};

/// Queue lock for a port (C `video_qlock`/`video0_qlock` + list head).
fn queue(
    dev: &Gc570dDev,
    port: usize,
) -> &std::sync::Mutex<std::collections::VecDeque<Gc570dBuffer>> {
    if port == 0 {
        &dev.video0_buffers
    } else {
        &dev.video_qlock
    }
}

/// C `gc570d_video_buffer_queue` (gc570d-video.c:706, 1882): append to
/// the port's buffer queue and wake the port's streaming thread.
pub fn video_buffer_queue(dev: &Gc570dDev, port: usize, buffer: Gc570dBuffer) {
    queue(dev, port)
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .push_back(buffer);
    if port == 0 {
        dev.video0_wait.wake();
    } else {
        dev.video_wait.wake();
    }
}

/// C `vb2_buffer_done` userspace emulation (gc570d-userspace.c:1875):
/// publish a completed frame to the port's latest-frame slot and the
/// everlive framestore, then re-queue the buffer while the queue is
/// streaming. ERROR/QUEUED states only drop the buffer.
pub fn video_buffer_done(dev: &Gc570dDev, port: usize, buffer: Gc570dBuffer, state: i32) {
    if port >= 2 {
        return;
    }
    if state == VB2_BUF_STATE_DONE
        && !buffer.vaddr().is_null()
        && buffer.payload > 0
        && !dev.quit.load(Ordering::SeqCst)
    {
        // C uses the fixed GC570D_WIDTH/HEIGHT for port 1 and the
        // negotiated video0 geometry for port 0.
        let (frame_w, frame_h) = if port == 0 {
            (
                dev.video0_width.load(Ordering::SeqCst),
                dev.video0_height.load(Ordering::SeqCst),
            )
        } else {
            (crate::regs::GC570D_WIDTH, crate::regs::GC570D_HEIGHT)
        };
        {
            let mut latest = dev.video_latest[port]
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if buffer.payload <= latest.data.len() {
                if frame_w as usize * frame_h as usize * 2 == buffer.payload {
                    if let Some(src) = buffer.as_slice() {
                        latest.data[..buffer.payload].copy_from_slice(&src[..buffer.payload]);
                        latest.width = frame_w;
                        latest.height = frame_h;
                    }
                }
                latest.seq += 1;
                latest.ts_ns = buffer.timestamp;
            }
        }
        // Framestore publication (C: g_framestore && payload <= stride).
        let fs = dev.framestore.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(fs) = fs.as_ref() {
            if buffer.payload <= fs.frame_stride() as usize
                && frame_w as usize * frame_h as usize * 2 == buffer.payload
            {
                let no_signal = if port == 0 {
                    dev.video0_no_signal.load(Ordering::SeqCst)
                } else {
                    dev.video_no_signal.load(Ordering::SeqCst)
                };
                if let Some(src) = buffer.as_slice() {
                    fs.publish(
                        port as u32,
                        &src[..buffer.payload],
                        frame_w,
                        frame_h,
                        no_signal,
                        true,
                    );
                }
            }
        }
        drop(fs);

        // Re-queue back to the hardware capture thread while streaming.
        if dev.queue_streaming[port].load(Ordering::SeqCst) {
            video_buffer_queue(dev, port, buffer);
        }
    }
}

/// C `gc570d_video_return_buffers` (gc570d-video.c:180): drain the port's
/// queue, completing every buffer with `state`.
pub fn video_return_buffers(dev: &Gc570dDev, port: usize, state: i32) {
    loop {
        let buffer = {
            let mut q = queue(dev, port).lock().unwrap_or_else(|e| e.into_inner());
            q.pop_front()
        };
        match buffer {
            Some(b) => video_buffer_done(dev, port, b, state),
            None => break,
        }
    }
}

/// C `gc570d_no_signal_complete` (gc570d-video.c:147): copy the
/// placeholder frame into the buffer and stamp it.
pub fn no_signal_complete(buffer: &mut Gc570dBuffer, frame: &[u8], sequence: u32) -> i32 {
    let Some(dst) = buffer.as_mut_slice() else {
        return -libc::EFAULT;
    };
    if dst.len() < frame.len() {
        return -libc::EFAULT;
    }
    dst[..frame.len()].copy_from_slice(frame);
    buffer.sequence = sequence;
    buffer.field = V4L2_FIELD_NONE;
    buffer.timestamp = ktime_get_ns();
    buffer.payload = frame.len();
    0
}

/// C `gc570d_video_switch_to_no_signal` (gc570d-video.c:205): retire the
/// HDMI IN 2 DMA path and switch the open stream to the built-in
/// placeholder frame.
pub fn video_switch_to_no_signal(dev: &Gc570dDev) -> i32 {
    let frame = match no_signal_frame_create(
        dev.video_width.load(Ordering::SeqCst) as u16,
        dev.video_height.load(Ordering::SeqCst) as u16,
    ) {
        Ok(f) => f,
        Err(e) => return e,
    };

    let _guard = dev.capture_lock.lock().unwrap_or_else(|e| e.into_inner());
    if dev.video_stopping.load(Ordering::SeqCst)
        || !dev.video_streaming.load(Ordering::SeqCst)
        || dev.video_no_signal.load(Ordering::SeqCst)
    {
        return -libc::ESHUTDOWN;
    }

    dev.mmio.writel(GC570D_DMA_DESC_CONTROL, 0);
    dev.mmio.writel(GC570D_REG_IRQ_STATUS, GC570D_DMA_FRAME_IRQ);
    let _ = dev.mmio.readl(GC570D_DMA_DESC_CONTROL);
    if dev.video_irq_active.load(Ordering::SeqCst) {
        crate::hw::video_irq_put_locked(dev);
        dev.video_irq_active.store(false, Ordering::SeqCst);
    }
    crate::dma::reset_video_channel(dev, GC570D_DMA_CHANNEL);
    {
        let mut sg = dev.video_sg.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(b) = sg.take() {
            crate::dmamap::dma_free_coherent(dev, GC570D_DMA_SG_SIZE as usize, b);
        }
    }
    *dev.video_no_signal_frame
        .lock()
        .unwrap_or_else(|e| e.into_inner()) = Some(frame);
    dev.video_dma_active.store(false, Ordering::SeqCst);
    dev.video_no_signal.store(true, Ordering::SeqCst);
    if !dev.audio_prepared.load(Ordering::SeqCst)
        && !dev.audio0_prepared.load(Ordering::SeqCst)
        && !dev.video0_streaming.load(Ordering::SeqCst)
    {
        crate::dmamap::pci_clear_master(dev);
    }
    drop(_guard);
    snd_jack_report(&dev.hdmi2_jack, 0); // reported outside the lock
    dev.audio_wait.wake();
    0
}

/// C `gc570d_video_claim_missed_dma` (gc570d-video.c:419): retire a
/// completed DMA descriptor the shared INTx handler missed. Returns true
/// when a completion was claimed (the caller re-reads the hardware
/// index afterwards, exactly like C).
pub fn video_claim_missed_dma(dev: &Gc570dDev) -> bool {
    // Let an already-running shared-INTx handler publish its completion.
    crate::dev::synchronize_irq(dev);
    if dev.dma_completion.try_wait() {
        return true;
    }

    let hardware_index = dev.mmio.readl(GC570D_DMA_DESC_INDEX) & 7;
    let irq_status = dev.mmio.readl(GC570D_REG_IRQ_STATUS);
    if hardware_index != 1 || irq_status & GC570D_DMA_FRAME_IRQ == 0 {
        return false;
    }

    // The GC570D can leave the DMA W1C bit asserted without delivering a
    // fresh shared INTx edge; the descriptor itself is the authoritative
    // completion record, so retire it exactly as the ISR does.
    dev.mmio.writel(GC570D_DMA_DESC_CONTROL, 0);
    dev.dma_irq_status.store(irq_status, Ordering::SeqCst);
    dev.mmio.writel(GC570D_REG_IRQ_STATUS, GC570D_DMA_FRAME_IRQ);
    let _ = dev.mmio.readl(GC570D_REG_IRQ_STATUS);
    dev.irq_dma.fetch_add(1, Ordering::SeqCst);
    dev.irq_dma1.fetch_add(1, Ordering::SeqCst);
    crate::dev::dev_warn_ratelimited(
        dev.dev_name(),
        &format!(
            "HDMI IN 2 recovered completed DMA descriptor after missed INTx: index={} irq=0x{:08x}\n",
            hardware_index, irq_status
        ),
    );
    true
}

/// C `gc570d_video_queue_setup` (gc570d-video.c:675).
pub fn video_queue_setup(dev: &Gc570dDev, num_planes: &mut u32, sizes: &mut [usize]) -> i32 {
    let frame_size = video_frame_size(dev);
    if *num_planes != 0 {
        if sizes.is_empty() || sizes[0] < frame_size {
            return -libc::EINVAL;
        }
        return 0;
    }
    *num_planes = 1;
    if !sizes.is_empty() {
        sizes[0] = frame_size;
    }
    0
}

/// C `gc570d_video_buffer_prepare` (gc570d-video.c:695).
pub fn video_buffer_prepare(dev: &Gc570dDev, buffer: &mut Gc570dBuffer) -> i32 {
    let frame_size = video_frame_size(dev);
    if buffer.plane_size < frame_size {
        return -libc::EINVAL;
    }
    buffer.payload = frame_size;
    0
}

/* ------------------------------------------------------------------ */
/* Live recovery, streaming thread and stream control                  */
/* (gc570d-video.c:254-674, 719-922)                                   */
/* ------------------------------------------------------------------ */

/// C `DIV_ROUND_UP` (u64::div_ceil, stable since Rust 1.73 > MSRV 1.75).
fn div_round_up(n: u64, d: u64) -> u64 {
    n.div_ceil(d)
}

/// C `vb2_queue_error` userspace emulation (gc570d-userspace.c:1870): a
/// no-op.
pub fn vb2_queue_error(_dev: &Gc570dDev, _port: usize) {}

/// `out_link_changed`/`out_warn` tail of `gc570d_video_try_recover_live`:
/// reset the stable-poll counter, swallow no-signal errors silently, and
/// rate-limit-warn about anything else. Always returns 0.
fn recover_link_changed(dev: &Gc570dDev, scdt_stable_polls: &mut u32, ret: i32) -> i32 {
    *scdt_stable_polls = 0;
    if video_is_no_signal_error(ret) {
        return 0;
    }
    crate::dev::dev_warn_ratelimited(
        dev.dev_name(),
        &format!("HDMI IN 2 automatic live recovery deferred: {}\n", ret),
    );
    0
}

/// C `gc570d_video_try_recover_live` (gc570d-video.c:254). Returns 1 when
/// the stream transitioned from the placeholder to live VIP1/DMA capture,
/// 0 otherwise. Callers pass the poll state across invocations.
pub fn video_try_recover_live(
    dev: &Gc570dDev,
    no_scdt_polls: &mut u32,
    scdt_stable_polls: &mut u32,
    hpd_retry_ns: &mut u64,
) -> i32 {
    let guard = match dev.capture_lock.try_lock() {
        Ok(g) => g,
        Err(_) => return 0,
    };
    if dev.suspended.load(Ordering::SeqCst)
        || dev.video_stopping.load(Ordering::SeqCst)
        || !dev.video_streaming.load(Ordering::SeqCst)
        || !dev.video_no_signal.load(Ordering::SeqCst)
    {
        drop(guard);
        return 0;
    }

    let (mut source_5v, mut scdt) = (false, false);
    let ret = crate::receiver::it6802_link_status(dev, &mut source_5v, &mut scdt);
    if ret != 0 {
        crate::dev::dev_warn_ratelimited(
            dev.dev_name(),
            &format!("HDMI IN 2 link-status poll failed: {}\n", ret),
        );
        drop(guard);
        return ret;
    }

    let now = ktime_get_ns();
    if !source_5v {
        *no_scdt_polls = 0;
        *scdt_stable_polls = 0;
        *hpd_retry_ns = 0;
        drop(guard);
        return 0;
    }

    if !scdt {
        *scdt_stable_polls = 0;
        if *no_scdt_polls < GC570D_HDMI2_HPD_DELAY_POLLS {
            *no_scdt_polls += 1;
        }
        if *no_scdt_polls < GC570D_HDMI2_HPD_DELAY_POLLS
            || (*hpd_retry_ns != 0 && now < *hpd_retry_ns)
        {
            drop(guard);
            return 0;
        }
        let ret = crate::receiver::it6802_pulse_hpd(dev);
        if ret != 0 {
            crate::dev::dev_warn_ratelimited(
                dev.dev_name(),
                &format!("HDMI IN 2 automatic HPD pulse failed: {}\n", ret),
            );
            drop(guard);
            return ret;
        }
        *no_scdt_polls = 0;
        *hpd_retry_ns = ktime_get_ns() + GC570D_HDMI2_HPD_RETRY_NS;
        crate::dev::dev_info(
            dev.dev_name(),
            "HDMI IN 2 source 5 V detected without SCDT; automatic HPD pulse completed\n",
        );
        drop(guard);
        return 0;
    }

    *no_scdt_polls = 0;
    *hpd_retry_ns = 0;
    let (mut live_w, mut live_h, mut live_i) = (0u16, 0u16, false);
    let ret = crate::dma::dma_detect_vip1_format(
        dev,
        Some(&mut live_w),
        Some(&mut live_h),
        Some(&mut live_i),
    );
    if ret != 0 {
        let ret = recover_link_changed(dev, scdt_stable_polls, ret);
        drop(guard);
        return ret;
    }
    if *scdt_stable_polls > 0
        && (live_w as u32 != dev.video_input_width.load(Ordering::SeqCst)
            || live_h as u32 != dev.video_input_height.load(Ordering::SeqCst)
            || live_i != dev.video_input_interlaced.load(Ordering::SeqCst))
    {
        *scdt_stable_polls = 0;
    }
    dev.video_input_width.store(live_w as u32, Ordering::SeqCst);
    dev.video_input_height
        .store(live_h as u32, Ordering::SeqCst);
    dev.video_input_interlaced.store(live_i, Ordering::SeqCst);
    *scdt_stable_polls += 1;
    if *scdt_stable_polls < GC570D_HDMI2_SCDT_STABLE_POLLS {
        drop(guard);
        return 0;
    }

    // Reapply StableOutput and the physical bus format before VIP1.
    let ret = crate::receiver::it6802_output_enable(dev);
    if ret != 0 {
        let ret = recover_link_changed(dev, scdt_stable_polls, ret);
        drop(guard);
        return ret;
    }
    let ret = crate::receiver::it6802_format_init(dev);
    if ret != 0 {
        let ret = recover_link_changed(dev, scdt_stable_polls, ret);
        drop(guard);
        return ret;
    }
    // StableOutput mutes the receiver; restore an independently open PCM.
    if dev.audio_recovering.load(Ordering::SeqCst) {
        let audio_ret = crate::audio::audio_recover_locked(dev);
        if audio_ret < 0 {
            crate::dev::dev_warn_ratelimited(
                dev.dev_name(),
                &format!(
                    "HDMI IN 2 video recovered but audio recovery is pending: {}\n",
                    audio_ret
                ),
            );
        }
    } else if dev.audio_prepared.load(Ordering::SeqCst) {
        let audio_ret = crate::receiver::it6802_audio_output_set(dev, true);
        if audio_ret != 0 {
            crate::dev::dev_warn_ratelimited(
                dev.dev_name(),
                &format!(
                    "HDMI IN 2 video recovered but audio restore is pending: {}\n",
                    audio_ret
                ),
            );
        }
    }
    let ret = crate::dma::vip_init(dev);
    if ret != 0 {
        let ret = recover_link_changed(dev, scdt_stable_polls, ret);
        drop(guard);
        return ret;
    }
    if dev.mmio.readl(GC570D_DMA_DESC_CONTROL) & 0x1f != 0 {
        crate::dev::dev_warn_ratelimited(
            dev.dev_name(),
            &format!(
                "HDMI IN 2 automatic live recovery deferred: {}\n",
                -libc::EBUSY
            ),
        );
        drop(guard);
        return 0;
    }

    let sg = match crate::dmamap::dma_alloc_coherent(dev, GC570D_DMA_SG_SIZE as usize) {
        Some(b) => b,
        None => {
            crate::dev::dev_warn_ratelimited(
                dev.dev_name(),
                &format!(
                    "HDMI IN 2 automatic live recovery deferred: {}\n",
                    -libc::ENOMEM
                ),
            );
            drop(guard);
            return 0;
        }
    };
    // SAFETY: the mapping is live and exclusively owned; SG_SIZE bytes.
    unsafe { std::ptr::write_bytes(sg.vaddr, 0, GC570D_DMA_SG_SIZE as usize) };
    *dev.video_sg.lock().unwrap_or_else(|e| e.into_inner()) = Some(sg);
    crate::dmamap::pci_set_master(dev);
    crate::hw::video_irq_get_locked(dev);
    dev.video_irq_active.store(true, Ordering::SeqCst);
    dev.video_dma_active.store(true, Ordering::SeqCst);
    let placeholder = dev
        .video_no_signal_frame
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take();
    dev.video_no_signal.store(false, Ordering::SeqCst);
    drop(guard);
    snd_jack_report(&dev.hdmi2_jack, SND_JACK_LINEIN);
    drop(placeholder);
    crate::dev::dev_info(
        dev.dev_name(),
        "HDMI IN 2 signal stable; switched the open V4L2 stream from the built-in placeholder to VIP1/DMA capture\n",
    );
    1
}

/// C `gc570d_video_thread` (gc570d-video.c:452). Runs on a `Kthread`;
/// takes an `Arc` because the thread outlives the start_streaming call.
pub fn video_thread(dev: std::sync::Arc<Gc570dDev>) {
    let dev = &*dev;
    let mut no_signal_deadline: u64 = 0;
    let mut next_link_poll_ns: u64 = 0;
    let mut next_format_poll_ns: u64 = 0;
    let mut hpd_retry_ns: u64 = 0;
    let mut no_scdt_polls: u32 = 0;
    let mut scdt_stable_polls: u32 = 0;
    let mut format_change_polls: u32 = 0;

    while !crate::runtime::kthread_should_stop() {
        dev.video_wait.wait_event(|| {
            crate::runtime::kthread_should_stop()
                || dev.video_stopping.load(Ordering::SeqCst)
                || !dev
                    .video_qlock
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .is_empty()
        });
        if dev.video_stopping.load(Ordering::SeqCst) || crate::runtime::kthread_should_stop() {
            break;
        }

        if dev.video_no_signal.load(Ordering::SeqCst) && ktime_get_ns() >= next_link_poll_ns {
            let ret = video_try_recover_live(
                dev,
                &mut no_scdt_polls,
                &mut scdt_stable_polls,
                &mut hpd_retry_ns,
            );
            next_link_poll_ns = ktime_get_ns() + GC570D_HDMI2_LINK_POLL_NS;
            if ret > 0 {
                no_signal_deadline = 0;
                format_change_polls = 0;
                next_format_poll_ns = ktime_get_ns() + 2 * GC570D_HDMI2_LINK_POLL_NS;
            }
        }

        let buffer = {
            let mut q = dev.video_qlock.lock().unwrap_or_else(|e| e.into_inner());
            q.pop_front()
        };
        let Some(mut buffer) = buffer else {
            continue;
        };

        if dev.video_no_signal.load(Ordering::SeqCst) {
            no_signal_pace(
                dev.video_frame_interval.load(Ordering::SeqCst),
                &mut no_signal_deadline,
            );
            if dev.video_stopping.load(Ordering::SeqCst) || crate::runtime::kthread_should_stop() {
                video_buffer_done(dev, 1, buffer, VB2_BUF_STATE_ERROR);
                break;
            }
            let frame_size = video_frame_size(dev);
            let sequence = dev.video_sequence.fetch_add(1, Ordering::SeqCst);
            let ret = {
                let frame = dev
                    .video_no_signal_frame
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                match frame.as_ref() {
                    Some(f) if f.len() >= frame_size => {
                        no_signal_complete(&mut buffer, &f[..frame_size], sequence)
                    }
                    // DEVIATION: C would memcpy from a NULL/stale frame
                    // pointer here; the Rust port fails the buffer
                    // instead of reading out of bounds.
                    _ => -libc::EFAULT,
                }
            };
            if ret != 0 {
                video_buffer_done(dev, 1, buffer, VB2_BUF_STATE_ERROR);
                vb2_queue_error(dev, 1);
                break;
            }
            video_buffer_done(dev, 1, buffer, VB2_BUF_STATE_DONE);
            continue;
        }

        // Live DMA path: publish one descriptor for this buffer.
        let frame_size = video_frame_size(dev);
        let frame_dma = buffer.dma_addr;
        let sg_iova = {
            let sg = dev.video_sg.lock().unwrap_or_else(|e| e.into_inner());
            match sg.as_ref() {
                Some(b) => {
                    // SAFETY: the mapping is live and GC570D_DMA_SG_SIZE
                    // bytes; the descriptor is the first 16 bytes.
                    unsafe {
                        let p = b.vaddr as *mut u32;
                        *p = frame_dma as u32;
                        *p.add(1) = (frame_dma >> 32) as u32;
                        *p.add(2) = (frame_size / 4) as u32;
                        *p.add(3) = 0x8000_6000;
                    }
                    b.iova
                }
                // DEVIATION: C would dereference a NULL video_sg_cpu;
                // the Rust port takes the DMA-failure recovery path.
                None => 0,
            }
        };

        let mut completed: u64 = 0;
        if sg_iova != 0 {
            dev.mmio.writel(GC570D_REG_IRQ_STATUS, GC570D_DMA_FRAME_IRQ);
            dev.mmio.writel(GC570D_DMA_DESC_ADDRESS, sg_iova as u32);
            dev.mmio
                .writel(GC570D_DMA_DESC_ADDRESS + 4, (sg_iova >> 32) as u32);
            dev.mmio.writel(GC570D_DMA_DESC_ADDRESS + 8, 1);
            dev.dma_completion.reinit();
            dev.dma_irq_status.store(0, Ordering::SeqCst);
            dev.mmio.writel(GC570D_DMA_DESC_CONTROL, 1 << 1);
            std::sync::atomic::fence(Ordering::SeqCst); // wmb()
            dev.mmio.writel(GC570D_DMA_DESC_CONTROL, (1 << 1) | 1);

            let poll_ms = {
                let c = crate::config::cfg().hdmi2_poll_ms;
                if c > 0 {
                    c as u64
                } else {
                    GC570D_HDMI2_DMA_POLL_MS
                }
            };
            let polls = div_round_up(GC570D_HDMI2_DMA_TIMEOUT_MS, poll_ms);
            for _ in 0..polls {
                completed = dev.dma_completion.wait_timeout(poll_ms);
                if completed != 0
                    || dev.video_stopping.load(Ordering::SeqCst)
                    || crate::runtime::kthread_should_stop()
                {
                    break;
                }
                if video_claim_missed_dma(dev) {
                    completed = 1;
                    break;
                }
            }
        }
        if dev.video_stopping.load(Ordering::SeqCst) || crate::runtime::kthread_should_stop() {
            video_buffer_done(dev, 1, buffer, VB2_BUF_STATE_ERROR);
            break;
        }

        let hardware_index = dev.mmio.readl(GC570D_DMA_DESC_INDEX) & 7;
        if completed == 0
            || hardware_index != 1
            || dev.dma_irq_status.load(Ordering::SeqCst) & GC570D_DMA_FRAME_IRQ == 0
        {
            crate::dev::dev_warn(
                dev.dev_name(),
                &format!(
                    "HDMI IN 2 DMA timeout snapshot: index={} irq=0x{:08x} saved_irq=0x{:08x} control=0x{:08x}\n",
                    hardware_index,
                    dev.mmio.readl(GC570D_REG_IRQ_STATUS),
                    dev.dma_irq_status.load(Ordering::SeqCst),
                    dev.mmio.readl(GC570D_DMA_DESC_CONTROL)
                ),
            );
            let ret = video_switch_to_no_signal(dev);
            if ret == -libc::ESHUTDOWN {
                video_buffer_done(dev, 1, buffer, VB2_BUF_STATE_ERROR);
                break;
            }
            if ret == 0 {
                no_signal_deadline = 0;
                next_link_poll_ns = 0;
                hpd_retry_ns = 0;
                no_scdt_polls = 0;
                scdt_stable_polls = 0;
                no_signal_pace(
                    dev.video_frame_interval.load(Ordering::SeqCst),
                    &mut no_signal_deadline,
                );
                let sequence = dev.video_sequence.fetch_add(1, Ordering::SeqCst);
                let complete_ret = {
                    let frame = dev
                        .video_no_signal_frame
                        .lock()
                        .unwrap_or_else(|e| e.into_inner());
                    match frame.as_ref() {
                        Some(f) if f.len() >= frame_size => {
                            no_signal_complete(&mut buffer, &f[..frame_size], sequence)
                        }
                        _ => -libc::EFAULT,
                    }
                };
                if complete_ret == 0 {
                    video_buffer_done(dev, 1, buffer, VB2_BUF_STATE_DONE);
                    continue;
                }
            }
            dev.mmio.writel(GC570D_DMA_DESC_CONTROL, 0);
            video_buffer_done(dev, 1, buffer, VB2_BUF_STATE_ERROR);
            if ret != -libc::ESHUTDOWN {
                vb2_queue_error(dev, 1);
            }
            break;
        }

        // Match the proven diagnostic rearm boundary in process context.
        dev.mmio.writel(GC570D_REG_IRQ_STATUS, GC570D_DMA_FRAME_IRQ);
        dev.mmio.writel(GC570D_DMA_DESC_CONTROL, 0);
        let _ = dev.mmio.readl(GC570D_DMA_DESC_CONTROL);

        std::sync::atomic::fence(Ordering::Acquire); // dma_rmb()
        buffer.sequence = dev.video_sequence.fetch_add(1, Ordering::SeqCst);
        buffer.field = video_field(dev, false);
        buffer.timestamp = ktime_get_ns();
        buffer.payload = frame_size;
        video_buffer_done(dev, 1, buffer, VB2_BUF_STATE_DONE);

        if ktime_get_ns() >= next_format_poll_ns {
            if let Ok(guard) = dev.capture_lock.try_lock() {
                let (mut live_w, mut live_h, mut live_i) = (0u16, 0u16, false);
                let mut live_rate: u16 = 0;
                let fmt_ret = crate::dma::dma_detect_vip1_format(
                    dev,
                    Some(&mut live_w),
                    Some(&mut live_h),
                    Some(&mut live_i),
                );
                let rate_ret = if fmt_ret != 0 {
                    fmt_ret
                } else {
                    crate::receiver::it6802_frame_rate(dev, &mut live_rate)
                };
                drop(guard);
                next_format_poll_ns = ktime_get_ns() + 2 * GC570D_HDMI2_LINK_POLL_NS;
                if rate_ret == 0 {
                    dev.video_input_frame_rate
                        .store(live_rate as u32, Ordering::SeqCst);
                }
                if fmt_ret != 0
                    || live_w as u32 != dev.video_input_width.load(Ordering::SeqCst)
                    || live_h as u32 != dev.video_input_height.load(Ordering::SeqCst)
                    || live_i != dev.video_input_interlaced.load(Ordering::SeqCst)
                {
                    format_change_polls += 1;
                    if format_change_polls >= 2 {
                        format_change_polls = 0;
                        let ret = video_switch_to_no_signal(dev);
                        if ret == 0 {
                            no_signal_deadline = 0;
                            next_link_poll_ns = 0;
                            hpd_retry_ns = 0;
                            no_scdt_polls = 0;
                            scdt_stable_polls = 0;
                        }
                    }
                } else {
                    format_change_polls = 0;
                }
            }
        }
    }
}

/// C `gc570d_video_start_streaming` (gc570d-video.c:719).
pub fn video_start_streaming(dev: &std::sync::Arc<Gc570dDev>) -> i32 {
    let mut no_signal = false;
    let ret: i32;

    let guard = dev.capture_lock.lock().unwrap_or_else(|e| e.into_inner());
    'out: {
        if dev.suspended.load(Ordering::SeqCst) {
            ret = -libc::EBUSY;
            break 'out;
        }
        // HDMI IN 2 video DMA1 is independent of HDMI IN 1 video DMA0.
        if dev.video_stopping.load(Ordering::SeqCst) || dev.video_streaming.load(Ordering::SeqCst) {
            ret = -libc::EBUSY;
            break 'out;
        }
        let mut r = crate::receiver::it6802_output_enable(dev);
        if r != 0 && !video_is_no_signal_error(r) {
            ret = r;
            break 'out;
        }
        if r != 0 {
            no_signal = true;
        }
        if !no_signal {
            r = crate::receiver::it6802_format_init(dev);
            if r != 0 && !video_is_no_signal_error(r) {
                ret = r;
                break 'out;
            }
            no_signal = r != 0;
        }
        if !no_signal && dev.audio_prepared.load(Ordering::SeqCst) {
            let audio_ret = crate::receiver::it6802_audio_output_set(dev, true);
            if audio_ret != 0 {
                crate::dev::dev_warn_ratelimited(
                    dev.dev_name(),
                    &format!(
                        "HDMI IN 2 video started but audio restore is pending: {}\n",
                        audio_ret
                    ),
                );
            }
        }
        if !no_signal {
            r = crate::dma::vip_init(dev);
            if r != 0 && !video_is_no_signal_error(r) {
                ret = r;
                break 'out;
            }
            no_signal = r != 0;
        }

        if no_signal {
            let frame = match no_signal_frame_create(
                dev.video_width.load(Ordering::SeqCst) as u16,
                dev.video_height.load(Ordering::SeqCst) as u16,
            ) {
                Ok(f) => f,
                Err(e) => {
                    ret = e;
                    break 'out;
                }
            };
            *dev.video_no_signal_frame
                .lock()
                .unwrap_or_else(|e| e.into_inner()) = Some(frame);
        } else {
            if dev.mmio.readl(GC570D_DMA_DESC_CONTROL) & 0x1f != 0 {
                ret = -libc::EBUSY;
                break 'out;
            }
            let sg = match crate::dmamap::dma_alloc_coherent(dev, GC570D_DMA_SG_SIZE as usize) {
                Some(b) => b,
                None => {
                    ret = -libc::ENOMEM;
                    break 'out;
                }
            };
            // SAFETY: live, exclusively owned mapping.
            unsafe { std::ptr::write_bytes(sg.vaddr, 0, GC570D_DMA_SG_SIZE as usize) };
            *dev.video_sg.lock().unwrap_or_else(|e| e.into_inner()) = Some(sg);
        }
        dev.video_sequence.store(0, Ordering::SeqCst);
        dev.video_source_width
            .store(crate::regs::GC570D_WIDTH, Ordering::SeqCst);
        dev.video_source_height
            .store(crate::regs::GC570D_HEIGHT, Ordering::SeqCst);
        dev.video_source_fps.store(60, Ordering::SeqCst);
        dev.video_source_profile
            .store(crate::dma::Video0Profile::SdrRgb as u8, Ordering::SeqCst);
        dev.video_stopping.store(false, Ordering::SeqCst);
        dev.video_streaming.store(true, Ordering::SeqCst);
        dev.video_no_signal.store(no_signal, Ordering::SeqCst);
        dev.video_dma_active.store(!no_signal, Ordering::SeqCst);
        dev.video_irq_active.store(false, Ordering::SeqCst);
        if !dev.video0_streaming.load(Ordering::SeqCst) {
            dev.irq_total.store(0, Ordering::SeqCst);
            dev.irq_dma.store(0, Ordering::SeqCst);
            dev.irq_dma0.store(0, Ordering::SeqCst);
            dev.irq_dma1.store(0, Ordering::SeqCst);
            dev.irq_audio.store(0, Ordering::SeqCst);
            dev.irq_other.store(0, Ordering::SeqCst);
            dev.irq_other_status.store(0, Ordering::SeqCst);
        }
        if !no_signal {
            crate::dmamap::pci_set_master(dev);
            crate::hw::video_irq_get_locked(dev);
            dev.video_irq_active.store(true, Ordering::SeqCst);
        }

        let dev2 = std::sync::Arc::clone(dev);
        let thread =
            match crate::runtime::Kthread::spawn("gc570d-video1", move || video_thread(dev2)) {
                Ok(t) => t,
                Err(e) => {
                    ret = -e.raw_os_error().unwrap_or(libc::EIO);
                    dev.video_streaming.store(false, Ordering::SeqCst);
                    dev.video_no_signal.store(false, Ordering::SeqCst);
                    dev.video_dma_active.store(false, Ordering::SeqCst);
                    if dev.video_irq_active.load(Ordering::SeqCst) {
                        crate::hw::video_irq_put_locked(dev);
                        dev.video_irq_active.store(false, Ordering::SeqCst);
                    }
                    if !dev.audio_prepared.load(Ordering::SeqCst)
                        && !dev.audio0_prepared.load(Ordering::SeqCst)
                        && !dev.video0_streaming.load(Ordering::SeqCst)
                    {
                        crate::dmamap::pci_clear_master(dev);
                    }
                    if let Some(b) = dev
                        .video_sg
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .take()
                    {
                        crate::dmamap::dma_free_coherent(dev, GC570D_DMA_SG_SIZE as usize, b);
                    }
                    *dev.video_no_signal_frame
                        .lock()
                        .unwrap_or_else(|e| e.into_inner()) = None;
                    break 'out;
                }
            };
        *dev.video_thread_handle
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(thread);
        drop(guard);
        dev.video_wait.wake();
        if no_signal {
            crate::dev::dev_info(
                dev.dev_name(),
                &format!(
                    "HDMI IN 2 has no usable signal; streaming the built-in {}x{} placeholder at {} fps\n",
                    dev.video_width.load(Ordering::SeqCst),
                    dev.video_height.load(Ordering::SeqCst),
                    video_source_rate(dev, false)
                ),
            );
        }
        return 0;
    }
    drop(guard);
    video_return_buffers(dev, 1, VB2_BUF_STATE_QUEUED);
    ret
}

/// C `gc570d_video_stop_streaming` (gc570d-video.c:853).
pub fn video_stop_streaming(dev: &std::sync::Arc<Gc570dDev>) {
    let dma_active;
    let thread = {
        let _guard = dev.capture_lock.lock().unwrap_or_else(|e| e.into_inner());
        dev.video_stopping.store(true, Ordering::SeqCst);
        dma_active = dev.video_dma_active.load(Ordering::SeqCst);
        if dma_active {
            dev.mmio.writel(GC570D_DMA_DESC_CONTROL, 0);
            dev.dma_completion.complete();
        }
        dev.video_wait.wake();
        dev.video_thread_handle
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
    };

    if let Some(t) = thread {
        t.stop();
    }

    {
        let _guard = dev.capture_lock.lock().unwrap_or_else(|e| e.into_inner());
        if dma_active {
            crate::dma::reset_video_channel(dev, GC570D_DMA_CHANNEL);
        }
        dev.video_streaming.store(false, Ordering::SeqCst);
        dev.video_stopping.store(false, Ordering::SeqCst);
        dev.video_no_signal.store(false, Ordering::SeqCst);
        dev.video_dma_active.store(false, Ordering::SeqCst);
        dev.video_input_width.store(0, Ordering::SeqCst);
        dev.video_input_height.store(0, Ordering::SeqCst);
        dev.video_input_frame_rate.store(0, Ordering::SeqCst);
        dev.video_input_interlaced.store(false, Ordering::SeqCst);
        if dev.video_irq_active.load(Ordering::SeqCst) {
            crate::hw::video_irq_put_locked(dev);
            dev.video_irq_active.store(false, Ordering::SeqCst);
        }
        if !dev.audio_prepared.load(Ordering::SeqCst)
            && !dev.audio0_prepared.load(Ordering::SeqCst)
            && !dev.video0_streaming.load(Ordering::SeqCst)
        {
            crate::dmamap::pci_clear_master(dev);
        }
        if let Some(b) = dev
            .video_sg
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
        {
            crate::dmamap::dma_free_coherent(dev, GC570D_DMA_SG_SIZE as usize, b);
        }
        *dev.video_no_signal_frame
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = None;
    }

    video_return_buffers(dev, 1, VB2_BUF_STATE_ERROR);
}

/* ------------------------------------------------------------------ */
/* Channel 0 / HDMI IN 1 (video0_*) format table and helpers           */
/* (gc570d-video.c:914-974, 1224-1251)                                 */
/* ------------------------------------------------------------------ */

/// C `struct gc570d_video0_format` (gc570d.h:273).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Video0Format {
    pub width: u16,
    pub height: u16,
    pub frame_interval: u32,
}

/// Exact YUY2 geometries and default intervals from GC570D table
/// `0x1400f7620` (gc570d-video.c:914-921).
pub const GC570D_VIDEO0_FORMATS: [Video0Format; 6] = [
    Video0Format {
        width: 1920,
        height: 1080,
        frame_interval: 166666,
    },
    Video0Format {
        width: 640,
        height: 480,
        frame_interval: 166666,
    },
    Video0Format {
        width: 720,
        height: 480,
        frame_interval: 166666,
    },
    Video0Format {
        width: 720,
        height: 576,
        frame_interval: 200000,
    },
    Video0Format {
        width: 1024,
        height: 768,
        frame_interval: 166666,
    },
    Video0Format {
        width: 1280,
        height: 720,
        frame_interval: 166666,
    },
];

/// C `struct v4l2_pix_format` (gc570d-user-compat.h:1019).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct V4l2PixFormat {
    pub width: u32,
    pub height: u32,
    pub pixelformat: u32,
    pub field: u32,
    pub bytesperline: u32,
    pub sizeimage: u32,
    pub colorspace: u32,
    pub ycbcr_enc: u32,
    pub quantization: u32,
    pub xfer_func: u32,
}

/// Frame rate for a negotiated Channel 0 `frame_interval`.
pub fn video0_interval_rate(frame_interval: u32) -> u16 {
    video_interval_rate(frame_interval)
}

/// C `gc570d_video0_find_format` (gc570d-video.c:923): select the closest
/// supported YUY2 geometry by Manhattan distance (defaulting to 1080p when
/// either dimension is 0).
pub fn video0_find_format(width: u32, height: u32) -> &'static Video0Format {
    let mut best = &GC570D_VIDEO0_FORMATS[0];
    if width == 0 || height == 0 {
        return best;
    }
    let mut best_distance = u32::MAX;
    for candidate in &GC570D_VIDEO0_FORMATS {
        let distance = width
            .abs_diff(candidate.width as u32)
            .saturating_add(height.abs_diff(candidate.height as u32));
        if distance < best_distance {
            best = candidate;
            best_distance = distance;
        }
    }
    best
}

/// C `gc570d_video0_fill_format` (gc570d-video.c:945): populate
/// `v4l2_pix_format` for the packed YUY2 capture buffer.
pub fn video0_fill_format(
    dev: &Gc570dDev,
    pix: &mut V4l2PixFormat,
    width: u16,
    height: u16,
    hdmi0: bool,
) {
    let sd = width <= 720 && height <= 576;

    pix.width = width as u32;
    pix.height = height as u32;
    pix.pixelformat = V4L2_PIX_FMT_YUYV;
    pix.field = video_field(dev, hdmi0);
    pix.bytesperline = width as u32 * 2;
    pix.sizeimage = width as u32 * height as u32 * 2;
    pix.colorspace = if sd {
        V4L2_COLORSPACE_SMPTE170M
    } else {
        V4L2_COLORSPACE_REC709
    };
    pix.ycbcr_enc = if sd {
        V4L2_YCBCR_ENC_601
    } else {
        V4L2_YCBCR_ENC_709
    };
    pix.quantization = V4L2_QUANTIZATION_LIM_RANGE;
    pix.xfer_func = V4L2_XFER_FUNC_709;
}

/// C `gc570d_video0_frame_size` (gc570d-video.c:1224).
pub fn video0_frame_size(dev: &Gc570dDev) -> usize {
    dev.video0_width.load(Ordering::SeqCst) as usize
        * dev.video0_height.load(Ordering::SeqCst) as usize
        * 2
}

/// C `gc570d_video0_note_source` (gc570d-video.c:1230): snapshot the
/// detected HDMI IN 1 source for the EverLive OSD / status log.
pub fn video0_note_source(dev: &Gc570dDev, signal: &crate::dma::Video0Signal) {
    dev.video0_source_width
        .store(signal.detected_width as u32, Ordering::SeqCst);
    dev.video0_source_height
        .store(signal.detected_height as u32, Ordering::SeqCst);
    dev.video0_source_fps
        .store(signal.frame_rate as u32, Ordering::SeqCst);
    dev.video0_source_profile
        .store(signal.profile as u8, Ordering::SeqCst);
}

/// C `gc570d_video0_work_pending` (gc570d-video.c:1239).
pub fn video0_work_pending(dev: &Gc570dDev) -> bool {
    if dev.video0_stopping.load(Ordering::SeqCst) {
        return true;
    }
    {
        let ring = dev.video0_qlock.lock().unwrap_or_else(|e| e.into_inner());
        if ring.overflow || ring.head != ring.tail {
            return true;
        }
    }
    let no_signal = dev.video0_no_signal.load(Ordering::SeqCst);
    if !no_signal
        && (!dev.video0_receiver_output_valid.load(Ordering::SeqCst)
            || dev.video0_reconfigure_pending.load(Ordering::SeqCst))
    {
        return true;
    }
    no_signal
        && !dev
            .video0_buffers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_empty()
}

/* ------------------------------------------------------------------ */
/* Channel 0 SG DMA ring, event ring, recovery, and streaming thread   */
/* (gc570d-video.c:1253-1848)                                          */
/* ------------------------------------------------------------------ */

fn video0_reset_events(dev: &Gc570dDev) {
    let mut ring = dev.video0_qlock.lock().unwrap_or_else(|e| e.into_inner());
    ring.head = 0;
    ring.tail = 0;
    ring.overflow = false;
}

/// C `gc570d_video0_fill_sg` (gc570d-video.c:1253): populate the 1080-line
/// (or `video0_height`-line) ascending scanline scatter-gather table for
/// `slot`.
pub fn video0_fill_sg(dev: &Gc570dDev, slot: usize) {
    if slot >= GC570D_DMA_BURST_FRAMES {
        return;
    }
    let width = dev.video0_width.load(Ordering::SeqCst) as usize;
    let height = dev.video0_height.load(Ordering::SeqCst) as usize;
    let Some(frame_dma) = ({
        let dma = dev.video0_dma.lock().unwrap_or_else(|e| e.into_inner());
        dma[slot].map(|b| b.iova)
    }) else {
        return;
    };
    let sg_vaddr = {
        let sg = dev.video0_sg.lock().unwrap_or_else(|e| e.into_inner());
        sg[slot].map(|b| b.vaddr)
    };
    let Some(sg_vaddr) = sg_vaddr else {
        return;
    };
    match height.checked_mul(16) {
        Some(bytes) if bytes <= GC570D_DMA_SG_SIZE as usize => {}
        _ => return,
    }

    let line_bytes = width * 2;
    let line_dwords = (line_bytes / 4) as u32;
    for line in 0..height {
        let line_dma = frame_dma + (line * line_bytes) as u64;
        // SAFETY: `sg_vaddr` points to a live coherent mapping of
        // `GC570D_DMA_SG_SIZE` bytes, and `height * 16 <= GC570D_DMA_SG_SIZE`
        // was verified above.
        unsafe {
            let entry = (sg_vaddr as *mut u32).add(line * 4);
            *entry = (line_dma as u32).to_le();
            *entry.add(1) = ((line_dma >> 32) as u32).to_le();
            *entry.add(2) = line_dwords.to_le();
            *entry.add(3) = GC570D_DMA_STREAM_SG_FLAGS.to_le();
        }
    }
    std::sync::atomic::fence(Ordering::Release); // dma_wmb()
}

/// C `gc570d_video0_publish_slot` (gc570d-video.c:1278).
pub fn video0_publish_slot(dev: &Gc570dDev, slot: usize, rearm: bool) {
    if slot >= GC570D_DMA_BURST_FRAMES {
        return;
    }
    let Some(sg_iova) = ({
        let sg = dev.video0_sg.lock().unwrap_or_else(|e| e.into_inner());
        sg[slot].map(|b| b.iova)
    }) else {
        return;
    };
    let address = GC570D_DMA0_DESC_ADDRESS + (slot as u32) * 0x0c;
    dev.mmio.writel(address, sg_iova as u32);
    dev.mmio.writel(address + 4, (sg_iova >> 32) as u32);
    dev.mmio
        .writel(address + 8, dev.video0_height.load(Ordering::SeqCst));
    if rearm {
        let ctrl = dev.mmio.readl(GC570D_DMA0_DESC_CONTROL);
        dev.mmio
            .writel(GC570D_DMA0_DESC_CONTROL, ctrl | (1u32 << (slot + 1)));
    }
}

/// C `gc570d_video0_pop_event` (gc570d-video.c:1294).
pub fn video0_pop_event(dev: &Gc570dDev, slot: &mut usize) -> i32 {
    let mut ring = dev.video0_qlock.lock().unwrap_or_else(|e| e.into_inner());
    if ring.overflow {
        ring.overflow = false;
        return -libc::EOVERFLOW;
    }
    if ring.tail != ring.head {
        let tail = ring.tail as usize;
        *slot = ring.events[tail] as usize;
        ring.tail = ((tail + 1) % ring.events.len()) as u8;
        return 1;
    }
    0
}

/// C `gc570d_video0_claim_missed_dma` (gc570d-video.c:1312).
pub fn video0_claim_missed_dma(dev: &Gc570dDev) -> bool {
    // Own the shared line briefly so the ISR cannot publish the same slots.
    crate::dev::disable_irq(dev);
    {
        let ring = dev.video0_qlock.lock().unwrap_or_else(|e| e.into_inner());
        if ring.overflow || ring.head != ring.tail {
            drop(ring);
            crate::dev::enable_irq(dev);
            return true;
        }
    }

    let irq_status = dev.mmio.readl(GC570D_REG_IRQ_STATUS);
    if irq_status & GC570D_DMA0_FRAME_IRQ == 0 {
        crate::dev::enable_irq(dev);
        return false;
    }
    let index = dev.mmio.readl(GC570D_DMA0_DESC_INDEX) & 7;
    let control = dev.mmio.readl(GC570D_DMA0_DESC_CONTROL);

    let dma_present: [bool; GC570D_DMA_BURST_FRAMES] = {
        let dma = dev.video0_dma.lock().unwrap_or_else(|e| e.into_inner());
        std::array::from_fn(|i| dma[i].is_some())
    };

    let mut recovered: u32 = 0;
    {
        let mut ring = dev.video0_qlock.lock().unwrap_or_else(|e| e.into_inner());
        if ring.overflow || ring.head != ring.tail {
            drop(ring);
            crate::dev::enable_irq(dev);
            return true;
        }
        let ring_len = ring.events.len();
        for (slot, &present) in dma_present.iter().enumerate() {
            if !present || (control & (1u32 << (slot + 1))) != 0 {
                continue;
            }
            let next = ((ring.head as usize + 1) % ring_len) as u8;
            if next == ring.tail {
                ring.overflow = true;
                break;
            }
            let head = ring.head as usize;
            ring.events[head] = slot as u8;
            ring.head = next;
            recovered += 1;
        }
        if recovered == 0
            && (1..=GC570D_DMA_BURST_FRAMES as u32).contains(&index)
            && dma_present[(index - 1) as usize]
        {
            let next = ((ring.head as usize + 1) % ring_len) as u8;
            if next == ring.tail {
                ring.overflow = true;
            } else {
                let head = ring.head as usize;
                ring.events[head] = (index - 1) as u8;
                ring.head = next;
                recovered = 1;
            }
        }
    }

    if recovered == 0 {
        crate::dev::enable_irq(dev);
        return false;
    }

    dev.dma0_irq_status.store(irq_status, Ordering::SeqCst);
    dev.mmio
        .writel(GC570D_REG_IRQ_STATUS, GC570D_DMA0_FRAME_IRQ);
    let _ = dev.mmio.readl(GC570D_REG_IRQ_STATUS);
    crate::dev::enable_irq(dev);
    dev.irq_dma.fetch_add(recovered as i64, Ordering::SeqCst);
    dev.irq_dma0.fetch_add(recovered as i64, Ordering::SeqCst);
    dev.video0_wait.wake();
    crate::dev::dev_warn_ratelimited(
        dev.dev_name(),
        &format!(
            "HDMI IN 1 recovered {} completed DMA0 descriptor(s) after missed INTx: index={} irq=0x{:08x} control=0x{:08x}\n",
            recovered, index, irq_status, control
        ),
    );
    true
}

/// C `gc570d_video0_free_sg` (gc570d-video.c:1591).
pub fn video0_free_sg(dev: &Gc570dDev) {
    let prev_size = dev.video0_dma_size.load(Ordering::SeqCst);
    let frame_size = if prev_size != 0 {
        prev_size
    } else {
        video0_frame_size(dev)
    };
    let dma_slots = {
        let mut dma = dev.video0_dma.lock().unwrap_or_else(|e| e.into_inner());
        std::mem::replace(&mut *dma, [None; GC570D_DMA_BURST_FRAMES])
    };
    for buf in dma_slots.into_iter().flatten() {
        crate::dmamap::dma_free_coherent(dev, frame_size, buf);
    }
    let sg_slots = {
        let mut sg = dev.video0_sg.lock().unwrap_or_else(|e| e.into_inner());
        std::mem::replace(&mut *sg, [None; GC570D_DMA_BURST_FRAMES])
    };
    for buf in sg_slots.into_iter().flatten() {
        crate::dmamap::dma_free_coherent(dev, GC570D_DMA_SG_SIZE as usize, buf);
    }
    dev.video0_dma_size.store(0, Ordering::SeqCst);
}

/// C `gc570d_video0_alloc_sg_locked` (gc570d-video.c:1615).
pub fn video0_alloc_sg_locked(dev: &Gc570dDev) -> i32 {
    let frame_size = video0_frame_size(dev);
    if frame_size == 0 {
        return -libc::EINVAL;
    }
    let prev_size = dev.video0_dma_size.load(Ordering::SeqCst);
    if prev_size != 0 && prev_size != frame_size {
        video0_free_sg(dev);
    }

    for slot in 0..GC570D_DMA_BURST_FRAMES {
        let need_sg = {
            let sg = dev.video0_sg.lock().unwrap_or_else(|e| e.into_inner());
            sg[slot].is_none()
        };
        if need_sg {
            let Some(buf) = crate::dmamap::dma_alloc_coherent(dev, GC570D_DMA_SG_SIZE as usize)
            else {
                video0_free_sg(dev);
                return -libc::ENOMEM;
            };
            let mut sg = dev.video0_sg.lock().unwrap_or_else(|e| e.into_inner());
            sg[slot] = Some(buf);
        }
        {
            let sg = dev.video0_sg.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(buf) = sg[slot] {
                // SAFETY: `buf` is a live coherent mapping of at least
                // `GC570D_DMA_SG_SIZE` bytes owned by `video0_sg[slot]`.
                unsafe { std::ptr::write_bytes(buf.vaddr, 0, GC570D_DMA_SG_SIZE as usize) };
            }
        }

        let need_dma = {
            let dma = dev.video0_dma.lock().unwrap_or_else(|e| e.into_inner());
            dma[slot].is_none()
        };
        if need_dma {
            let Some(buf) = crate::dmamap::dma_alloc_coherent(dev, frame_size) else {
                video0_free_sg(dev);
                return -libc::ENOMEM;
            };
            let mut dma = dev.video0_dma.lock().unwrap_or_else(|e| e.into_inner());
            dma[slot] = Some(buf);
        }
        video0_fill_sg(dev, slot);
    }

    dev.video0_dma_size.store(frame_size, Ordering::SeqCst);
    0
}

/// C `gc570d_video0_switch_to_no_signal` (gc570d-video.c:1647): retire the
/// HDMI IN 1 DMA0 path and switch the open stream to the built-in
/// placeholder frame, retaining the coherent SG and bounce slots.
pub fn video0_switch_to_no_signal(dev: &Gc570dDev) -> i32 {
    let frame = match no_signal_frame_create(
        dev.video0_width.load(Ordering::SeqCst) as u16,
        dev.video0_height.load(Ordering::SeqCst) as u16,
    ) {
        Ok(f) => f,
        Err(e) => return e,
    };

    let guard = dev.capture_lock.lock().unwrap_or_else(|e| e.into_inner());
    if dev.video0_stopping.load(Ordering::SeqCst)
        || !dev.video0_streaming.load(Ordering::SeqCst)
        || dev.video0_no_signal.load(Ordering::SeqCst)
    {
        return -libc::ESHUTDOWN;
    }

    dev.mmio.writel(GC570D_DMA0_DESC_CONTROL, 0);
    dev.mmio
        .writel(GC570D_REG_IRQ_STATUS, GC570D_DMA0_FRAME_IRQ);
    let _ = dev.mmio.readl(GC570D_DMA0_DESC_CONTROL);
    dev.dma0_continuous.store(false, Ordering::SeqCst);
    if dev.video0_irq_active.load(Ordering::SeqCst) {
        crate::hw::video_irq_put_locked(dev);
        dev.video0_irq_active.store(false, Ordering::SeqCst);
    }
    crate::runtime::msleep(35);
    crate::dma::reset_video_channel(dev, 0);

    video0_reset_events(dev);

    // Retain coherent SG and bounce buffers across signal drops to avoid
    // Order-10 coherent reallocation failures on fragmented systems.
    *dev.video0_no_signal_frame
        .lock()
        .unwrap_or_else(|e| e.into_inner()) = Some(frame);
    dev.video0_dma_active.store(false, Ordering::SeqCst);
    dev.video0_receiver_output_valid
        .store(false, Ordering::SeqCst);
    dev.video0_reconfigure_pending
        .store(false, Ordering::SeqCst);
    dev.video0_no_signal.store(true, Ordering::SeqCst);
    if !dev.video_dma_active.load(Ordering::SeqCst)
        && !dev.audio_prepared.load(Ordering::SeqCst)
        && !dev.audio0_prepared.load(Ordering::SeqCst)
    {
        crate::dmamap::pci_clear_master(dev);
    }
    drop(guard);
    snd_jack_report(&dev.hdmi1_jack, 0);
    dev.video0_wait.wake();
    dev.audio0_wait.wake();
    0
}

fn video0_recover_signal_err(dev: &Gc570dDev, stable_polls: &mut u32, ret: i32) -> i32 {
    *stable_polls = 0;
    if !video_is_no_signal_error(ret) {
        crate::dev::dev_warn_ratelimited(
            dev.dev_name(),
            &format!("HDMI IN 1 automatic signal check failed: {}\n", ret),
        );
    }
    0
}

fn video0_recover_deferred(dev: &Gc570dDev, ret: i32) -> i32 {
    crate::dev::dev_warn_ratelimited(
        dev.dev_name(),
        &format!("HDMI IN 1 automatic live recovery deferred: {}\n", ret),
    );
    0
}

/// C `gc570d_video0_try_recover_live` (gc570d-video.c:1699). Returns 1 when
/// the stream transitioned from the placeholder to live VIP0/DMA0 capture,
/// 0 otherwise.
pub fn video0_try_recover_live(dev: &Gc570dDev, stable_polls: &mut u32) -> i32 {
    let guard = match dev.capture_lock.try_lock() {
        Ok(g) => g,
        Err(_) => return 0,
    };
    if dev.suspended.load(Ordering::SeqCst)
        || dev.video0_stopping.load(Ordering::SeqCst)
        || !dev.video0_streaming.load(Ordering::SeqCst)
        || !dev.video0_no_signal.load(Ordering::SeqCst)
        || (dev.auto_hdmi1.load(Ordering::SeqCst) && !dev.hdmi1_auto_ready.load(Ordering::SeqCst))
    {
        drop(guard);
        return 0;
    }

    let ret = crate::receiver::it68051_video_output_on(dev);
    if ret != 0 {
        drop(guard);
        return video0_recover_signal_err(dev, stable_polls, ret);
    }
    let mut signal = crate::dma::Video0Signal::default();
    let ret = crate::dma::vip0_detect_signal(dev, &mut signal);
    if ret != 0 {
        drop(guard);
        return video0_recover_signal_err(dev, stable_polls, ret);
    }
    video0_note_source(dev, &signal);
    *stable_polls += 1;
    if *stable_polls < GC570D_HDMI1_STABLE_POLLS {
        drop(guard);
        return 0;
    }

    if dev.mmio.readl(GC570D_DMA0_DESC_CONTROL) & 0x1f != 0 {
        drop(guard);
        return video0_recover_deferred(dev, -libc::EBUSY);
    }
    let out_w = dev.video0_width.load(Ordering::SeqCst) as u16;
    let out_h = dev.video0_height.load(Ordering::SeqCst) as u16;
    let ret = crate::dma::xilinx_prepare_video0(dev, &signal, out_w, out_h);
    if ret != 0 {
        drop(guard);
        return video0_recover_deferred(dev, ret);
    }
    if signal.profile == crate::dma::Video0Profile::HdrBt2020 {
        let ret = crate::hw::xilinx_load_hdr_lut_3000(dev);
        if ret != 0 {
            drop(guard);
            return video0_recover_deferred(dev, ret);
        }
    }
    let ret = crate::dma::xilinx_prepare_video0(dev, &signal, out_w, out_h);
    if ret != 0 {
        drop(guard);
        return video0_recover_deferred(dev, ret);
    }

    let ret = video0_alloc_sg_locked(dev);
    if ret != 0 {
        if !dev.video_dma_active.load(Ordering::SeqCst)
            && !dev.audio_prepared.load(Ordering::SeqCst)
            && !dev.audio0_prepared.load(Ordering::SeqCst)
        {
            crate::dmamap::pci_clear_master(dev);
        }
        drop(guard);
        return video0_recover_deferred(dev, ret);
    }

    video0_reset_events(dev);

    crate::dmamap::pci_set_master(dev);
    dev.mmio
        .writel(GC570D_REG_IRQ_STATUS, GC570D_DMA0_FRAME_IRQ);
    for slot in 0..GC570D_DMA_BURST_FRAMES {
        video0_publish_slot(dev, slot, false);
        let ctrl = dev.mmio.readl(GC570D_DMA0_DESC_CONTROL);
        dev.mmio
            .writel(GC570D_DMA0_DESC_CONTROL, ctrl | (1u32 << (slot + 1)));
    }
    dev.dma0_continuous.store(true, Ordering::SeqCst);
    crate::hw::video_irq_get_locked(dev);
    dev.video0_irq_active.store(true, Ordering::SeqCst);
    std::sync::atomic::fence(Ordering::SeqCst); // wmb()
    let ctrl = dev.mmio.readl(GC570D_DMA0_DESC_CONTROL);
    dev.mmio.writel(GC570D_DMA0_DESC_CONTROL, ctrl | 1);
    dev.video0_dma_active.store(true, Ordering::SeqCst);
    if (dev.mmio.readl(GC570D_VIP0_EVENT_STATUS) & 0x3) == 0x3 {
        dev.mmio.writel(GC570D_VIP0_EVENT_STATUS, 1 << 1);
    }
    let ret = crate::dma::vip0_program_yuy2(
        dev,
        &signal,
        out_w,
        out_h,
        dev.video0_frame_interval.load(Ordering::SeqCst),
    );
    if ret != 0 {
        dev.mmio.writel(GC570D_DMA0_DESC_CONTROL, 0);
        dev.mmio
            .writel(GC570D_REG_IRQ_STATUS, GC570D_DMA0_FRAME_IRQ);
        dev.dma0_continuous.store(false, Ordering::SeqCst);
        if dev.video0_irq_active.load(Ordering::SeqCst) {
            crate::hw::video_irq_put_locked(dev);
            dev.video0_irq_active.store(false, Ordering::SeqCst);
        }
        crate::dma::reset_video_channel(dev, 0);
        dev.video0_dma_active.store(false, Ordering::SeqCst);
        video0_free_sg(dev);
        if !dev.video_dma_active.load(Ordering::SeqCst)
            && !dev.audio_prepared.load(Ordering::SeqCst)
            && !dev.audio0_prepared.load(Ordering::SeqCst)
        {
            crate::dmamap::pci_clear_master(dev);
        }
        drop(guard);
        return video0_recover_deferred(dev, ret);
    }

    if dev.audio0_recovering.load(Ordering::SeqCst) {
        let audio_ret = crate::audio::audio0_recover_locked(dev);
        if audio_ret < 0 {
            crate::dev::dev_warn_ratelimited(
                dev.dev_name(),
                &format!("HDMI IN 1 audio recovery deferred: {}\n", audio_ret),
            );
        }
    }

    let placeholder = dev
        .video0_no_signal_frame
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take();
    dev.video0_reconfigure_pending
        .store(false, Ordering::SeqCst);
    dev.video0_no_signal.store(false, Ordering::SeqCst);
    drop(guard);
    snd_jack_report(&dev.hdmi1_jack, SND_JACK_LINEIN);
    drop(placeholder);
    dev.video0_wait.wake();

    let profile_str = match signal.profile {
        crate::dma::Video0Profile::HdrBt2020 => "BT.2020 HDR-to-SDR",
        crate::dma::Video0Profile::SdrRgb => "RGB SDR",
        crate::dma::Video0Profile::SdrYuv420Bt709 => "BT.709 YCbCr420 SDR",
    };
    crate::dev::dev_info(
        dev.dev_name(),
        &format!(
            "HDMI IN 1 signal stable; switched the open V4L2 stream from the built-in placeholder to {}x{} {} capture at {}x{} with four private DMA0 slots\n",
            signal.detected_width, signal.detected_height, profile_str, out_w, out_h
        ),
    );
    1
}

/// C `gc570d_video0_thread` (gc570d-video.c:1422). Runs on a `Kthread`.
pub fn video0_thread(dev: std::sync::Arc<Gc570dDev>) {
    let dev = &*dev;
    let mut no_signal_deadline: u64 = 0;
    let mut next_link_poll_ns: u64 = 0;
    let mut stable_polls: u32 = 0;
    let mut dma_idle_polls: u32 = 0;

    while !crate::runtime::kthread_should_stop() {
        let poll_ms = {
            let c = crate::config::cfg().hdmi1_poll_ms;
            if c > 0 {
                c as u64
            } else {
                GC570D_HDMI1_DMA_POLL_MS
            }
        };
        let mut wait_ret = dev.video0_wait.wait_event_timeout(
            || crate::runtime::kthread_should_stop() || video0_work_pending(dev),
            poll_ms,
        );
        if crate::runtime::kthread_should_stop() || dev.video0_stopping.load(Ordering::SeqCst) {
            break;
        }
        if !dev.video0_no_signal.load(Ordering::SeqCst)
            && (!dev.video0_receiver_output_valid.load(Ordering::SeqCst)
                || dev.video0_reconfigure_pending.load(Ordering::SeqCst))
        {
            let ret = video0_switch_to_no_signal(dev);
            dma_idle_polls = 0;
            stable_polls = 0;
            no_signal_deadline = 0;
            next_link_poll_ns = 0;
            if ret == 0 {
                continue;
            }
            if ret == -libc::ESHUTDOWN {
                break;
            }
            vb2_queue_error(dev, 0);
            break;
        }
        if wait_ret == 0 && !dev.video0_no_signal.load(Ordering::SeqCst) {
            if video0_claim_missed_dma(dev) {
                dma_idle_polls = 0;
                wait_ret = 1;
            } else {
                dma_idle_polls += 1;
                if (dma_idle_polls as u64) < div_round_up(GC570D_HDMI1_DMA_TIMEOUT_MS, poll_ms) {
                    continue;
                }
            }
        }
        if wait_ret == 0 && !dev.video0_no_signal.load(Ordering::SeqCst) {
            let (head, tail) = {
                let ring = dev.video0_qlock.lock().unwrap_or_else(|e| e.into_inner());
                (ring.head, ring.tail)
            };
            crate::dev::dev_warn(
                dev.dev_name(),
                &format!(
                    "HDMI IN 1 DMA0 timeout snapshot: index={} irq=0x{:08x} saved_irq=0x{:08x} control=0x{:08x} events={}/{}\n",
                    dev.mmio.readl(GC570D_DMA0_DESC_INDEX) & 7,
                    dev.mmio.readl(GC570D_REG_IRQ_STATUS),
                    dev.dma0_irq_status.load(Ordering::SeqCst),
                    dev.mmio.readl(GC570D_DMA0_DESC_CONTROL),
                    head,
                    tail
                ),
            );
            let ret = video0_switch_to_no_signal(dev);
            dma_idle_polls = 0;
            stable_polls = 0;
            no_signal_deadline = 0;
            next_link_poll_ns = 0;
            if ret == 0 {
                continue;
            }
            if ret == -libc::ESHUTDOWN {
                break;
            }
            vb2_queue_error(dev, 0);
            break;
        }
        if wait_ret > 0 && !dev.video0_no_signal.load(Ordering::SeqCst) {
            dma_idle_polls = 0;
        }
        if dev.video0_no_signal.load(Ordering::SeqCst) && ktime_get_ns() >= next_link_poll_ns {
            let ret = video0_try_recover_live(dev, &mut stable_polls);
            next_link_poll_ns = ktime_get_ns() + GC570D_HDMI1_LINK_POLL_NS;
            if ret > 0 {
                no_signal_deadline = 0;
                stable_polls = 0;
            }
        }

        if dev.video0_no_signal.load(Ordering::SeqCst) {
            let buffer = {
                let mut q = dev.video0_buffers.lock().unwrap_or_else(|e| e.into_inner());
                q.pop_front()
            };
            let Some(mut buffer) = buffer else {
                continue;
            };

            no_signal_pace(
                dev.video0_frame_interval.load(Ordering::SeqCst),
                &mut no_signal_deadline,
            );
            if dev.video0_stopping.load(Ordering::SeqCst) || crate::runtime::kthread_should_stop() {
                video_buffer_done(dev, 0, buffer, VB2_BUF_STATE_ERROR);
                break;
            }
            let frame_size = video0_frame_size(dev);
            let sequence = dev.video0_sequence.fetch_add(1, Ordering::SeqCst);
            let ret = {
                let frame = dev
                    .video0_no_signal_frame
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                match frame.as_ref() {
                    Some(f) if f.len() >= frame_size => {
                        no_signal_complete(&mut buffer, &f[..frame_size], sequence)
                    }
                    _ => -libc::EFAULT,
                }
            };
            if ret != 0 {
                video_buffer_done(dev, 0, buffer, VB2_BUF_STATE_ERROR);
                vb2_queue_error(dev, 0);
                break;
            }
            video_buffer_done(dev, 0, buffer, VB2_BUF_STATE_DONE);
            continue;
        }

        let mut slot: usize = 0;
        let pop_ret = video0_pop_event(dev, &mut slot);
        if pop_ret < 0 {
            crate::dev::dev_err(dev.dev_name(), "HDMI IN 1 DMA0 completion queue overflow\n");
            dev.mmio.writel(GC570D_DMA0_DESC_CONTROL, 0);
            vb2_queue_error(dev, 0);
            break;
        }
        if pop_ret > 0 {
            let buffer = {
                let mut q = dev.video0_buffers.lock().unwrap_or_else(|e| e.into_inner());
                q.pop_front()
            };
            if let Some(mut buffer) = buffer {
                let frame_size = video0_frame_size(dev);
                std::sync::atomic::fence(Ordering::Acquire); // dma_rmb()
                let copy_ok = {
                    let dma = dev.video0_dma.lock().unwrap_or_else(|e| e.into_inner());
                    let src_buf = dma.get(slot).and_then(|s| *s);
                    match (src_buf, buffer.as_mut_slice()) {
                        (Some(src), Some(dst))
                            if src.aligned_size >= frame_size && dst.len() >= frame_size =>
                        {
                            // SAFETY: `src.vaddr` is a live coherent DMA mapping of
                            // `src.aligned_size >= frame_size` bytes and `dst` is an
                            // exclusively owned mutable slice of at least `frame_size` bytes.
                            let src_slice =
                                unsafe { std::slice::from_raw_parts(src.vaddr, frame_size) };
                            dst[..frame_size].copy_from_slice(src_slice);
                            true
                        }
                        _ => false,
                    }
                };
                if !copy_ok {
                    video_buffer_done(dev, 0, buffer, VB2_BUF_STATE_ERROR);
                    dev.mmio.writel(GC570D_DMA0_DESC_CONTROL, 0);
                    vb2_queue_error(dev, 0);
                    break;
                }
                buffer.sequence = dev.video0_sequence.fetch_add(1, Ordering::SeqCst);
                buffer.field = video_field(dev, true);
                buffer.timestamp = ktime_get_ns();
                buffer.payload = frame_size;
                video_buffer_done(dev, 0, buffer, VB2_BUF_STATE_DONE);
                video0_publish_slot(dev, slot, true);
            } else {
                dev.video0_sequence.fetch_add(1, Ordering::SeqCst);
                crate::dev::dev_dbg_ratelimited(
                    dev.dev_name(),
                    "HDMI IN 1 consumer has no queued buffer; dropped one DMA0 frame\n",
                );
                video0_publish_slot(dev, slot, true);
            }

            let vip_event = dev.mmio.readl(GC570D_VIP0_EVENT_STATUS);
            if (vip_event & 0x3) == 0x3 {
                dev.mmio.writel(GC570D_VIP0_EVENT_STATUS, 1 << 1);
            }
        }
    }
}

/* ------------------------------------------------------------------ */
/* Channel 0 queue helpers and stream control                          */
/* (gc570d-video.c:1564-1589, 1850-2147)                               */
/* ------------------------------------------------------------------ */

/// C `gc570d_video0_queue_setup` (gc570d-video.c:1850).
pub fn video0_queue_setup(dev: &Gc570dDev, num_planes: &mut u32, sizes: &mut [usize]) -> i32 {
    let frame_size = video0_frame_size(dev);
    if *num_planes != 0 {
        if sizes.is_empty() || sizes[0] < frame_size {
            return -libc::EINVAL;
        }
        return 0;
    }
    *num_planes = 1;
    if !sizes.is_empty() {
        sizes[0] = frame_size;
    }
    0
}

/// C `gc570d_video0_buffer_prepare` (gc570d-video.c:1871).
pub fn video0_buffer_prepare(dev: &Gc570dDev, buffer: &mut Gc570dBuffer) -> i32 {
    let frame_size = video0_frame_size(dev);
    if buffer.plane_size < frame_size {
        return -libc::EINVAL;
    }
    buffer.payload = frame_size;
    0
}

/// C `gc570d_video0_buffer_queue` (gc570d-video.c:1882).
pub fn video0_buffer_queue(dev: &Gc570dDev, buffer: Gc570dBuffer) {
    video_buffer_queue(dev, 0, buffer);
}

/// C `gc570d_video0_return_buffers` (gc570d-video.c:1564): clear the
/// event ring and drain all queued Channel 0 buffers with `state`.
pub fn video0_return_buffers(dev: &Gc570dDev, state: i32) {
    video0_reset_events(dev);
    video_return_buffers(dev, 0, state);
}

/// C `gc570d_video0_start_no_signal_locked` (gc570d-video.c:1895):
/// `capture_lock` is held and no DMA0 resources have been published.
fn video0_start_no_signal_locked(dev: &std::sync::Arc<Gc570dDev>) -> i32 {
    let ret = video0_alloc_sg_locked(dev);
    if ret != 0 {
        return ret;
    }

    let frame = match no_signal_frame_create(
        dev.video0_width.load(Ordering::SeqCst) as u16,
        dev.video0_height.load(Ordering::SeqCst) as u16,
    ) {
        Ok(f) => f,
        Err(e) => {
            video0_free_sg(dev);
            return e;
        }
    };
    *dev.video0_no_signal_frame
        .lock()
        .unwrap_or_else(|e| e.into_inner()) = Some(frame);

    dev.video0_sequence.store(0, Ordering::SeqCst);
    video0_reset_events(dev);
    dev.video0_stopping.store(false, Ordering::SeqCst);
    dev.video0_streaming.store(true, Ordering::SeqCst);
    dev.video0_no_signal.store(true, Ordering::SeqCst);
    dev.video0_dma_active.store(false, Ordering::SeqCst);
    dev.video0_irq_active.store(false, Ordering::SeqCst);
    dev.video0_receiver_output_valid
        .store(false, Ordering::SeqCst);
    dev.dma0_continuous.store(false, Ordering::SeqCst);

    let dev2 = std::sync::Arc::clone(dev);
    let thread = match crate::runtime::Kthread::spawn("gc570d-video0", move || video0_thread(dev2))
    {
        Ok(t) => t,
        Err(e) => {
            let err = -e.raw_os_error().unwrap_or(libc::EIO);
            dev.video0_streaming.store(false, Ordering::SeqCst);
            dev.video0_no_signal.store(false, Ordering::SeqCst);
            *dev.video0_no_signal_frame
                .lock()
                .unwrap_or_else(|e| e.into_inner()) = None;
            video0_free_sg(dev);
            return err;
        }
    };
    *dev.video0_thread_handle
        .lock()
        .unwrap_or_else(|e| e.into_inner()) = Some(thread);
    0
}

/// C `gc570d_video0_start_streaming` (gc570d-video.c:1945).
pub fn video0_start_streaming(dev: &std::sync::Arc<Gc570dDev>) -> i32 {
    let mut ret: i32;
    let mut no_signal = false;

    let mut guard = dev.capture_lock.lock().unwrap_or_else(|e| e.into_inner());
    'out_unlock: {
        if dev.suspended.load(Ordering::SeqCst) {
            ret = -libc::EBUSY;
            break 'out_unlock;
        }
        if dev.video0_stopping.load(Ordering::SeqCst) || dev.video0_streaming.load(Ordering::SeqCst)
        {
            ret = -libc::EBUSY;
            break 'out_unlock;
        }
        if dev.mmio.readl(GC570D_DMA0_DESC_CONTROL) & 0x1f != 0 {
            ret = -libc::EBUSY;
            break 'out_unlock;
        }

        if dev.auto_hdmi1.load(Ordering::SeqCst) && !dev.hdmi1_auto_ready.load(Ordering::SeqCst) {
            no_signal = true;
            ret = 0;
            break 'out_unlock;
        }

        let r = crate::receiver::it68051_video_output_on(dev);
        if r != 0 && video_is_no_signal_error(r) {
            no_signal = true;
            ret = 0;
            break 'out_unlock;
        }
        if r != 0 {
            ret = r;
            break 'out_unlock;
        }

        let mut signal = crate::dma::Video0Signal::default();
        let r = crate::dma::vip0_detect_signal(dev, &mut signal);
        if r != 0 && video_is_no_signal_error(r) {
            no_signal = true;
            ret = 0;
            break 'out_unlock;
        }
        if r != 0 {
            ret = r;
            break 'out_unlock;
        }
        video0_note_source(dev, &signal);

        let out_w = dev.video0_width.load(Ordering::SeqCst) as u16;
        let out_h = dev.video0_height.load(Ordering::SeqCst) as u16;
        let r = crate::dma::xilinx_prepare_video0(dev, &signal, out_w, out_h);
        if r != 0 {
            ret = r;
            break 'out_unlock;
        }
        if signal.profile == crate::dma::Video0Profile::HdrBt2020 {
            let r = crate::hw::xilinx_load_hdr_lut_3000(dev);
            if r != 0 {
                ret = r;
                break 'out_unlock;
            }
        }
        let r = crate::dma::xilinx_prepare_video0(dev, &signal, out_w, out_h);
        if r != 0 {
            ret = r;
            break 'out_unlock;
        }

        let r = video0_alloc_sg_locked(dev);
        if r != 0 {
            ret = r;
            break 'out_unlock;
        }

        dev.video0_sequence.store(0, Ordering::SeqCst);
        video0_reset_events(dev);
        dev.video0_stopping.store(false, Ordering::SeqCst);
        dev.video0_streaming.store(true, Ordering::SeqCst);
        dev.video0_no_signal.store(false, Ordering::SeqCst);
        dev.video0_reconfigure_pending
            .store(false, Ordering::SeqCst);
        dev.video0_dma_active.store(false, Ordering::SeqCst);
        dev.video0_irq_active.store(false, Ordering::SeqCst);
        dev.dma0_continuous.store(true, Ordering::SeqCst);

        let dev2 = std::sync::Arc::clone(dev);
        let thread =
            match crate::runtime::Kthread::spawn("gc570d-video0", move || video0_thread(dev2)) {
                Ok(t) => t,
                Err(e) => {
                    ret = -e.raw_os_error().unwrap_or(libc::EIO);
                    dev.video0_streaming.store(false, Ordering::SeqCst);
                    dev.dma0_continuous.store(false, Ordering::SeqCst);
                    video0_free_sg(dev);
                    break 'out_unlock;
                }
            };
        *dev.video0_thread_handle
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(thread);

        if !dev.video_streaming.load(Ordering::SeqCst) {
            dev.irq_total.store(0, Ordering::SeqCst);
            dev.irq_dma.store(0, Ordering::SeqCst);
            dev.irq_dma0.store(0, Ordering::SeqCst);
            dev.irq_dma1.store(0, Ordering::SeqCst);
            dev.irq_other.store(0, Ordering::SeqCst);
            dev.irq_other_status.store(0, Ordering::SeqCst);
        }
        crate::dmamap::pci_set_master(dev);
        dev.mmio
            .writel(GC570D_REG_IRQ_STATUS, GC570D_DMA0_FRAME_IRQ);
        for slot in 0..GC570D_DMA_BURST_FRAMES {
            video0_publish_slot(dev, slot, false);
            let ctrl = dev.mmio.readl(GC570D_DMA0_DESC_CONTROL);
            dev.mmio
                .writel(GC570D_DMA0_DESC_CONTROL, ctrl | (1u32 << (slot + 1)));
        }
        crate::hw::video_irq_get_locked(dev);
        dev.video0_irq_active.store(true, Ordering::SeqCst);
        std::sync::atomic::fence(Ordering::SeqCst); // wmb()
        let ctrl = dev.mmio.readl(GC570D_DMA0_DESC_CONTROL);
        dev.mmio.writel(GC570D_DMA0_DESC_CONTROL, ctrl | 1);
        dev.video0_dma_active.store(true, Ordering::SeqCst);
        if (dev.mmio.readl(GC570D_VIP0_EVENT_STATUS) & 0x3) == 0x3 {
            dev.mmio.writel(GC570D_VIP0_EVENT_STATUS, 1 << 1);
        }

        let r = crate::dma::vip0_program_yuy2(
            dev,
            &signal,
            out_w,
            out_h,
            dev.video0_frame_interval.load(Ordering::SeqCst),
        );
        if r != 0 {
            ret = r;
            dev.video0_stopping.store(true, Ordering::SeqCst);
            dev.mmio.writel(GC570D_DMA0_DESC_CONTROL, 0);
            dev.video0_wait.wake();
            let thread = dev
                .video0_thread_handle
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .take();
            // Drop capture_lock before joining video0_thread so it cannot
            // deadlock on capture_lock during exit.
            drop(guard);
            if let Some(t) = thread {
                t.stop();
            }
            guard = dev.capture_lock.lock().unwrap_or_else(|e| e.into_inner());
            if dev.video0_irq_active.load(Ordering::SeqCst) {
                crate::hw::video_irq_put_locked(dev);
                dev.video0_irq_active.store(false, Ordering::SeqCst);
            }
            crate::dma::reset_video_channel(dev, 0);
            dev.video0_dma_active.store(false, Ordering::SeqCst);
            dev.video0_streaming.store(false, Ordering::SeqCst);
            dev.video0_stopping.store(false, Ordering::SeqCst);
            dev.video0_no_signal.store(false, Ordering::SeqCst);
            if !dev.video_streaming.load(Ordering::SeqCst)
                && !dev.audio_prepared.load(Ordering::SeqCst)
                && !dev.audio0_prepared.load(Ordering::SeqCst)
            {
                crate::dmamap::pci_clear_master(dev);
            }
            dev.dma0_continuous.store(false, Ordering::SeqCst);
            video0_free_sg(dev);
            break 'out_unlock;
        }

        if dev.audio0_recovering.load(Ordering::SeqCst) {
            let audio_ret = crate::audio::audio0_recover_locked(dev);
            if audio_ret < 0 {
                crate::dev::dev_warn_ratelimited(
                    dev.dev_name(),
                    &format!("HDMI IN 1 audio recovery deferred: {}\n", audio_ret),
                );
            }
        }

        drop(guard);
        dev.video0_wait.wake();
        let profile_str = match signal.profile {
            crate::dma::Video0Profile::HdrBt2020 => "BT.2020 HDR",
            crate::dma::Video0Profile::SdrRgb => "RGB SDR",
            crate::dma::Video0Profile::SdrYuv420Bt709 => "BT.709 YCbCr420 SDR",
        };
        crate::dev::dev_info(
            dev.dev_name(),
            &format!(
                "HDMI IN 1 V4L2 DMA0 private ring started: {}x{} {} to {}x{} YUYV at {} fps\n",
                signal.detected_width,
                signal.detected_height,
                profile_str,
                out_w,
                out_h,
                video0_interval_rate(dev.video0_frame_interval.load(Ordering::SeqCst))
            ),
        );
        return 0;
    }

    if no_signal {
        ret = video0_start_no_signal_locked(dev);
        if ret == 0 {
            drop(guard);
            dev.video0_wait.wake();
            crate::dev::dev_info(
                dev.dev_name(),
                &format!(
                    "HDMI IN 1 has no usable signal; streaming the built-in {}x{} placeholder at {} fps\n",
                    dev.video0_width.load(Ordering::SeqCst),
                    dev.video0_height.load(Ordering::SeqCst),
                    video0_interval_rate(dev.video0_frame_interval.load(Ordering::SeqCst))
                ),
            );
            return 0;
        }
    }

    drop(guard);
    video0_return_buffers(dev, VB2_BUF_STATE_QUEUED);
    ret
}

/// C `gc570d_video0_stop_streaming` (gc570d-video.c:2099).
pub fn video0_stop_streaming(dev: &std::sync::Arc<Gc570dDev>) {
    let dma_active;
    let thread = {
        let _guard = dev.capture_lock.lock().unwrap_or_else(|e| e.into_inner());
        dev.video0_stopping.store(true, Ordering::SeqCst);
        dma_active = dev.video0_dma_active.load(Ordering::SeqCst);
        if dma_active {
            dev.mmio.writel(GC570D_DMA0_DESC_CONTROL, 0);
            dev.mmio
                .writel(GC570D_REG_IRQ_STATUS, GC570D_DMA0_FRAME_IRQ);
        }
        dev.video0_wait.wake();
        dev.video0_thread_handle
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
    };

    if let Some(t) = thread {
        t.stop();
    }

    {
        let _guard = dev.capture_lock.lock().unwrap_or_else(|e| e.into_inner());
        if dma_active {
            crate::dma::reset_video_channel(dev, 0);
        }
        dev.dma0_continuous.store(false, Ordering::SeqCst);
        dev.video0_streaming.store(false, Ordering::SeqCst);
        dev.video0_stopping.store(false, Ordering::SeqCst);
        dev.video0_no_signal.store(false, Ordering::SeqCst);
        dev.video0_dma_active.store(false, Ordering::SeqCst);
        dev.video0_reconfigure_pending
            .store(false, Ordering::SeqCst);
        dev.video0_input_frame_rate.store(0, Ordering::SeqCst);
        dev.video0_input_interlaced.store(false, Ordering::SeqCst);
        if dev.video0_irq_active.load(Ordering::SeqCst) {
            crate::hw::video_irq_put_locked(dev);
            dev.video0_irq_active.store(false, Ordering::SeqCst);
        }
        if !dev.video_streaming.load(Ordering::SeqCst)
            && !dev.audio_prepared.load(Ordering::SeqCst)
            && !dev.audio0_prepared.load(Ordering::SeqCst)
        {
            crate::dmamap::pci_clear_master(dev);
        }
        video0_free_sg(dev);
        *dev.video0_no_signal_frame
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = None;
    }

    video0_return_buffers(dev, VB2_BUF_STATE_ERROR);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dev::{BufferBacking, PciDev};
    use crate::mmio::MockMmio;
    use everlive_core::vfio::VfioContext;
    use std::collections::HashMap;
    use std::sync::atomic::AtomicBool;
    use std::sync::{Arc, Mutex};

    /// Mmio wrapper sharing a MockMmio handle with the test (the dma.rs
    /// tests use the same pattern).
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

    fn make_dev() -> Arc<Gc570dDev> {
        make_dev_mock().0
    }

    /// Rig with an I2C1 receiver model (IT6802, bus 1): reads/writes are
    /// answered from a register map, like the dma.rs `make_rig` hook.
    struct Rig {
        dev: Arc<Gc570dDev>,
        mock: Arc<MockMmio>,
        i2c1: Arc<Mutex<HashMap<u8, u8>>>,
    }

    fn make_rig() -> Rig {
        let mock = Arc::new(MockMmio::new(0x1000));
        let i2c1 = Arc::new(Mutex::new(HashMap::new()));
        let r2 = Arc::clone(&i2c1);
        mock.set_hook(Some(Box::new(move |m: &MockMmio, off: u32, val: u32| {
            let base = crate::regs::GC570D_REG_I2C1_BASE;
            if !(base..base + 0x40).contains(&off) {
                return;
            }
            if off == base + crate::regs::GC570D_I2C_COMMAND
                && val == crate::regs::GC570D_I2C_READ_COMMAND
            {
                let addr = m.get_reg(base + crate::regs::GC570D_I2C_ADDRESS) as u8;
                let v = r2.lock().unwrap().get(&addr).copied().unwrap_or(0);
                m.set_reg(
                    base + crate::regs::GC570D_I2C_STATUS,
                    crate::regs::GC570D_I2C_READ_OK,
                );
                m.set_reg(base + crate::regs::GC570D_I2C_READ_FIFO, v as u32);
                m.raise_irq(crate::regs::GC570D_IRQ_I2C1);
            } else if off == base + crate::regs::GC570D_I2C_COMMAND
                && val == crate::regs::GC570D_I2C_WRITE_COMMAND
            {
                let addr = m.get_reg(base + crate::regs::GC570D_I2C_ADDRESS) as u8;
                let v = m.get_reg(base + crate::regs::GC570D_I2C_WRITE_FIFO) as u8;
                r2.lock().unwrap().insert(addr, v);
                m.set_reg(
                    base + crate::regs::GC570D_I2C_STATUS,
                    crate::regs::GC570D_I2C_WRITE_OK,
                );
                m.raise_irq(crate::regs::GC570D_IRQ_I2C1);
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
            0x1000,
        ));
        Rig { dev, mock, i2c1 }
    }

    fn make_dev_mock() -> (Arc<Gc570dDev>, Arc<MockMmio>) {
        let rig = make_rig();
        (rig.dev, rig.mock)
    }

    #[test]
    fn is_no_signal_error_classification() {
        assert!(video_is_no_signal_error(-libc::ENOLINK));
        assert!(video_is_no_signal_error(-libc::ENODATA));
        assert!(video_is_no_signal_error(-libc::ERANGE));
        assert!(video_is_no_signal_error(-libc::EINVAL));
        assert!(video_is_no_signal_error(-libc::EILSEQ));
        assert!(video_is_no_signal_error(-libc::EOPNOTSUPP));
        assert!(!video_is_no_signal_error(-libc::EIO));
        assert!(!video_is_no_signal_error(-libc::ETIMEDOUT));
        assert!(!video_is_no_signal_error(0));
    }

    #[test]
    fn interval_rate_mapping() {
        assert_eq!(video_interval_rate(200000), 50);
        assert_eq!(video_interval_rate(166666), 60);
        assert_eq!(video_interval_rate(0), 60);
    }

    #[test]
    fn source_rate_prefers_measured_and_caps_hdmi0() {
        let dev = make_dev();
        // No measured rate, no no-signal: fall back to the interval.
        dev.video0_frame_interval.store(200000, Ordering::SeqCst);
        assert_eq!(video_source_rate(&dev, true), 50);
        dev.video_frame_interval.store(166666, Ordering::SeqCst);
        assert_eq!(video_source_rate(&dev, false), 60);
        // Measured rate wins over the interval.
        dev.video0_input_frame_rate.store(50, Ordering::SeqCst);
        dev.video0_frame_interval.store(166666, Ordering::SeqCst);
        assert_eq!(video_source_rate(&dev, true), 50);
        // HDMI0 caps at 60 fps.
        dev.video0_input_frame_rate.store(120, Ordering::SeqCst);
        assert_eq!(video_source_rate(&dev, true), 60);
        // HDMI1 (hdmi0=false) does not cap.
        dev.video_input_frame_rate.store(120, Ordering::SeqCst);
        assert_eq!(video_source_rate(&dev, false), 120);
        // no_signal forces the interval fallback.
        dev.video0_no_signal.store(true, Ordering::SeqCst);
        dev.video0_frame_interval.store(200000, Ordering::SeqCst);
        assert_eq!(video_source_rate(&dev, true), 50);
    }

    #[test]
    fn field_advertises_interlaced_only_for_live_hdmi0() {
        let dev = make_dev();
        assert_eq!(video_field(&dev, true), V4L2_FIELD_NONE);
        dev.video0_input_interlaced.store(true, Ordering::SeqCst);
        assert_eq!(video_field(&dev, true), V4L2_FIELD_INTERLACED);
        // no_signal forces progressive advertisement.
        dev.video0_no_signal.store(true, Ordering::SeqCst);
        assert_eq!(video_field(&dev, true), V4L2_FIELD_NONE);
        // HDMI IN 2 is always progressive.
        dev.video0_no_signal.store(false, Ordering::SeqCst);
        assert_eq!(video_field(&dev, false), V4L2_FIELD_NONE);
    }

    #[test]
    fn no_signal_frame_rejects_bad_geometry() {
        assert_eq!(no_signal_frame_create(0, 1080), Err(-libc::EINVAL));
        assert_eq!(no_signal_frame_create(1920, 0), Err(-libc::EINVAL));
        assert_eq!(no_signal_frame_create(1921, 1080), Err(-libc::EINVAL));
    }

    #[test]
    fn no_signal_frame_full_frame_16x9() {
        // 1920x1080 has the same 16:9 aspect as the 640x360 source:
        // the slate fills the whole frame (no black borders).
        let frame = no_signal_frame_create(1920, 1080).expect("create");
        assert_eq!(frame.len(), 1920 * 1080 * 2);
        // First output pair: source_x1 = 1*640/1920 = 0 (integer
        // division), so the second luma repeats source[0] — exactly what
        // the C nearest-neighbour loop produces.
        assert_eq!(&frame[0..4], &[0x1f, 0x83, 0x1f, 0x7e]);
        // No Rec.709 black border anywhere in the first row.
        assert!(frame[0..1920 * 2]
            .chunks(4)
            .any(|px| px != [16, 128, 16, 128]));
    }

    #[test]
    fn no_signal_frame_letterboxes_4x3() {
        // 640x480 (4:3) letterboxes the 16:9 slate: 640x360 image with
        // 60-line black bars top and bottom.
        let frame = no_signal_frame_create(640, 480).expect("create");
        assert_eq!(frame.len(), 640 * 480 * 2);
        // Top bar is Rec.709 black.
        assert!(frame[0..640 * 2]
            .chunks(4)
            .all(|px| px == [16, 128, 16, 128]));
        // Row 60 (first slate row) carries source data.
        let row60 = &frame[60 * 640 * 2..61 * 640 * 2];
        assert!(row60.chunks(4).any(|px| px != [16, 128, 16, 128]));
        // Bottom bar (row 420+) is black again.
        let bottom = &frame[420 * 640 * 2..];
        assert!(bottom.chunks(4).all(|px| px == [16, 128, 16, 128]));
    }

    #[test]
    fn no_signal_frame_pillarboxes_ultrawide() {
        // 2560x1080 pillarboxes: 1920x1080 image centered with 320-pixel
        // black bars left and right.
        let frame = no_signal_frame_create(2560, 1080).expect("create");
        assert_eq!(frame.len(), 2560 * 1080 * 2);
        let row = &frame[0..2560 * 2];
        // Left bar black.
        assert!(row[0..320 * 2].chunks(4).all(|px| px == [16, 128, 16, 128]));
        // Center carries source data.
        assert!(row[320 * 2..(320 + 1920) * 2]
            .chunks(4)
            .any(|px| px != [16, 128, 16, 128]));
        // Right bar black.
        assert!(row[(320 + 1920) * 2..]
            .chunks(4)
            .all(|px| px == [16, 128, 16, 128]));
    }

    #[test]
    fn no_signal_pace_advances_deadline() {
        // First call (deadline 0): re-based onto now, advanced one
        // interval, then slept until it.
        let mut deadline: u64 = 0;
        let before = ktime_get_ns();
        no_signal_pace(166666, &mut deadline);
        assert!(deadline >= before + 166666 * 100);

        // A deadline far in the past is re-based onto now first.
        let before2 = ktime_get_ns();
        deadline = 1;
        no_signal_pace(200000, &mut deadline);
        assert!(deadline >= before2 + 200000 * 100);

        // A live future deadline is advanced by exactly one interval
        // (no re-base) and the call sleeps until it.
        let prior = ktime_get_ns() + 50_000_000; // 50 ms out
        deadline = prior;
        no_signal_pace(166666, &mut deadline);
        assert_eq!(deadline, prior + 166666 * 100);
    }

    #[test]
    fn video_frame_size_uses_negotiated_geometry() {
        let dev = make_dev();
        assert_eq!(video_frame_size(&dev), 0);
        dev.video_width.store(1920, Ordering::SeqCst);
        dev.video_height.store(1080, Ordering::SeqCst);
        assert_eq!(video_frame_size(&dev), 1920 * 1080 * 2);
    }
    /* ---- Buffer queue machinery ---- */

    fn make_buffer(index: u32, size: usize) -> Gc570dBuffer {
        Gc570dBuffer {
            index,
            plane_size: size,
            backing: BufferBacking::Owned(vec![0u8; size]),
            ..Default::default()
        }
    }

    #[test]
    fn buffer_queue_and_return_buffers() {
        let dev = make_dev();
        video_buffer_queue(&dev, 1, make_buffer(0, 64));
        video_buffer_queue(&dev, 1, make_buffer(1, 64));
        assert_eq!(dev.video_qlock.lock().unwrap().len(), 2);
        // QUEUED state: buffers are dropped without publication.
        video_return_buffers(&dev, 1, VB2_BUF_STATE_QUEUED);
        assert_eq!(dev.video_qlock.lock().unwrap().len(), 0);
        assert_eq!(dev.video_latest[1].lock().unwrap().seq, 0);
    }

    #[test]
    fn buffer_done_publishes_and_requeues_when_streaming() {
        let dev = make_dev();
        // The latest-frame slot must be pre-sized like
        // video_register_device does (GC570D_DMA_FRAME_SIZE).
        dev.video_latest[1].lock().unwrap().data = vec![0u8; 256];
        dev.queue_streaming[1].store(true, Ordering::SeqCst);

        let mut buf = make_buffer(0, 256);
        buf.payload = 8;
        buf.timestamp = 12345;
        {
            let dst = buf.as_mut_slice().unwrap();
            dst[..8].copy_from_slice(&[1, 2, 3, 4, 5, 6, 7, 8]);
        }
        video_buffer_done(&dev, 1, buf, VB2_BUF_STATE_DONE);

        // Published to the latest slot... but only when the payload
        // matches frame_w*frame_h*2 (port 1 uses the fixed 1920x1080),
        // so an 8-byte payload updates seq/ts but not the pixels.
        let latest = dev.video_latest[1].lock().unwrap();
        assert_eq!(latest.seq, 1);
        assert_eq!(latest.ts_ns, 12345);
        drop(latest);
        // Re-queued while streaming.
        assert_eq!(dev.video_qlock.lock().unwrap().len(), 1);

        // ERROR state: dropped, not re-queued, not published.
        let buf = make_buffer(1, 256);
        video_buffer_done(&dev, 1, buf, VB2_BUF_STATE_ERROR);
        assert_eq!(dev.video_qlock.lock().unwrap().len(), 1);
        assert_eq!(dev.video_latest[1].lock().unwrap().seq, 1);

        // Not streaming: DONE publishes but does not re-queue.
        dev.queue_streaming[1].store(false, Ordering::SeqCst);
        let mut buf = make_buffer(2, 256);
        buf.payload = 8;
        video_buffer_done(&dev, 1, buf, VB2_BUF_STATE_DONE);
        assert_eq!(dev.video_qlock.lock().unwrap().len(), 1);
        assert_eq!(dev.video_latest[1].lock().unwrap().seq, 2);
    }

    #[test]
    fn buffer_done_copies_pixels_on_geometry_match() {
        let dev = make_dev();
        // Port 0 uses the negotiated video0 geometry.
        dev.video0_width.store(2, Ordering::SeqCst);
        dev.video0_height.store(2, Ordering::SeqCst);
        dev.video_latest[0].lock().unwrap().data = vec![0u8; 64];
        let mut buf = make_buffer(0, 64);
        buf.payload = 8; // 2*2*2
        buf.as_mut_slice().unwrap()[..8].copy_from_slice(&[9, 9, 9, 9, 9, 9, 9, 9]);
        video_buffer_done(&dev, 0, buf, VB2_BUF_STATE_DONE);
        let latest = dev.video_latest[0].lock().unwrap();
        assert_eq!(latest.width, 2);
        assert_eq!(latest.height, 2);
        assert_eq!(&latest.data[..8], &[9, 9, 9, 9, 9, 9, 9, 9]);
    }

    #[test]
    fn buffer_done_skips_when_quit() {
        let dev = make_dev();
        dev.video_latest[1].lock().unwrap().data = vec![0u8; 256];
        dev.quit.store(true, Ordering::SeqCst);
        dev.queue_streaming[1].store(true, Ordering::SeqCst);
        let mut buf = make_buffer(0, 256);
        buf.payload = 8;
        video_buffer_done(&dev, 1, buf, VB2_BUF_STATE_DONE);
        assert_eq!(dev.video_latest[1].lock().unwrap().seq, 0);
        assert_eq!(dev.video_qlock.lock().unwrap().len(), 0);
    }

    #[test]
    fn no_signal_complete_stamps_buffer() {
        let dev = make_dev();
        let _ = dev;
        let mut buf = make_buffer(0, 64);
        let frame = vec![0xabu8; 32];
        assert_eq!(no_signal_complete(&mut buf, &frame, 7), 0);
        assert_eq!(buf.sequence, 7);
        assert_eq!(buf.field, V4L2_FIELD_NONE);
        assert_eq!(buf.payload, 32);
        assert!(buf.timestamp > 0);
        assert_eq!(&buf.as_slice().unwrap()[..32], &frame[..]);
        // No backing -> -EFAULT.
        let mut empty = Gc570dBuffer::default();
        assert_eq!(no_signal_complete(&mut empty, &frame, 0), -libc::EFAULT);
        // Too-small backing -> -EFAULT.
        let mut small = make_buffer(0, 8);
        assert_eq!(no_signal_complete(&mut small, &frame, 0), -libc::EFAULT);
    }

    #[test]
    fn switch_to_no_signal_requires_live_stream() {
        let _g = crate::dmamap::test_serial_lock();
        let dev = make_dev();
        dev.video_width.store(64, Ordering::SeqCst);
        dev.video_height.store(64, Ordering::SeqCst);
        // Not streaming -> -ESHUTDOWN.
        assert_eq!(video_switch_to_no_signal(&dev), -libc::ESHUTDOWN);
        // Already in no-signal -> -ESHUTDOWN.
        dev.video_streaming.store(true, Ordering::SeqCst);
        dev.video_no_signal.store(true, Ordering::SeqCst);
        assert_eq!(video_switch_to_no_signal(&dev), -libc::ESHUTDOWN);
    }

    #[test]
    fn switch_to_no_signal_happy() {
        let _g = crate::dmamap::test_serial_lock();
        let dev = make_dev();
        dev.video_width.store(64, Ordering::SeqCst);
        dev.video_height.store(64, Ordering::SeqCst);
        dev.video_streaming.store(true, Ordering::SeqCst);
        dev.video_dma_active.store(true, Ordering::SeqCst);
        dev.video_irq_active.store(true, Ordering::SeqCst);
        dev.hdmi2_jack
            .status
            .store(SND_JACK_LINEIN, Ordering::SeqCst);
        // A live SG mapping to release.
        let sg = crate::dmamap::dma_alloc_coherent(&dev, GC570D_DMA_SG_SIZE as usize).unwrap();
        *dev.video_sg.lock().unwrap() = Some(sg);

        assert_eq!(video_switch_to_no_signal(&dev), 0);
        assert!(dev.video_no_signal.load(Ordering::SeqCst));
        assert!(!dev.video_dma_active.load(Ordering::SeqCst));
        assert!(!dev.video_irq_active.load(Ordering::SeqCst));
        assert!(dev.video_sg.lock().unwrap().is_none());
        let frame = dev.video_no_signal_frame.lock().unwrap();
        assert_eq!(frame.as_ref().unwrap().len(), 64 * 64 * 2);
        drop(frame);
        // Jack unplug reported outside the lock.
        assert_eq!(dev.hdmi2_jack.status.load(Ordering::SeqCst), 0);
        crate::dmamap::dma_cache_drain(&dev);
    }

    #[test]
    fn claim_missed_dma_completion_path() {
        let dev = make_dev();
        // A pending completion is claimed immediately.
        dev.dma_completion.complete();
        assert!(video_claim_missed_dma(&dev));
        // Nothing pending and no descriptor record -> false.
        assert!(!video_claim_missed_dma(&dev));
    }

    #[test]
    fn claim_missed_dma_descriptor_path() {
        let (dev, mock) = make_dev_mock();
        // Descriptor index 1 with the frame IRQ bit asserted. The mock
        // emulates IRQ_STATUS as write-1-to-clear, so raise the bit.
        mock.set_reg(GC570D_DMA_DESC_INDEX, 1);
        mock.raise_irq(GC570D_DMA_FRAME_IRQ);
        assert!(video_claim_missed_dma(&dev));
        assert_eq!(
            dev.dma_irq_status.load(Ordering::SeqCst),
            GC570D_DMA_FRAME_IRQ
        );
        assert_eq!(dev.irq_dma.load(Ordering::SeqCst), 1);
        assert_eq!(dev.irq_dma1.load(Ordering::SeqCst), 1);
        assert_eq!(dev.mmio.readl(GC570D_DMA_DESC_CONTROL), 0);
        // Index != 1 -> not claimed.
        mock.set_reg(GC570D_DMA_DESC_INDEX, 2);
        mock.raise_irq(GC570D_DMA_FRAME_IRQ);
        assert!(!video_claim_missed_dma(&dev));
    }

    #[test]
    fn queue_setup_and_buffer_prepare_validate_sizes() {
        let dev = make_dev();
        dev.video_width.store(1920, Ordering::SeqCst);
        dev.video_height.store(1080, Ordering::SeqCst);
        let frame = 1920 * 1080 * 2;

        let mut planes: u32 = 0;
        let mut sizes = [0usize; 1];
        assert_eq!(video_queue_setup(&dev, &mut planes, &mut sizes), 0);
        assert_eq!(planes, 1);
        assert_eq!(sizes[0], frame);

        // Existing plane count with a too-small size -> -EINVAL.
        let mut planes: u32 = 1;
        let mut sizes = [frame - 2];
        assert_eq!(
            video_queue_setup(&dev, &mut planes, &mut sizes),
            -libc::EINVAL
        );
        let mut sizes = [frame];
        assert_eq!(video_queue_setup(&dev, &mut planes, &mut sizes), 0);

        let mut buf = make_buffer(0, frame - 2);
        assert_eq!(video_buffer_prepare(&dev, &mut buf), -libc::EINVAL);
        let mut buf = make_buffer(0, frame);
        assert_eq!(video_buffer_prepare(&dev, &mut buf), 0);
        assert_eq!(buf.payload, frame);
    }
    /* ---- Live recovery, streaming thread, stream control ---- */

    #[test]
    fn try_recover_live_returns_zero_when_lock_held() {
        let rig = make_rig();
        let _guard = rig.dev.capture_lock.lock().unwrap();
        let (mut a, mut b, mut c) = (0u32, 0u32, 0u64);
        assert_eq!(video_try_recover_live(&rig.dev, &mut a, &mut b, &mut c), 0);
    }

    #[test]
    fn try_recover_live_requires_no_signal_stream() {
        let rig = make_rig();
        let (mut a, mut b, mut c) = (0u32, 0u32, 0u64);
        // Not streaming.
        assert_eq!(video_try_recover_live(&rig.dev, &mut a, &mut b, &mut c), 0);
        // Streaming but live (not no-signal).
        rig.dev.video_streaming.store(true, Ordering::SeqCst);
        assert_eq!(video_try_recover_live(&rig.dev, &mut a, &mut b, &mut c), 0);
        // Suspended.
        rig.dev.video_no_signal.store(true, Ordering::SeqCst);
        rig.dev.suspended.store(true, Ordering::SeqCst);
        assert_eq!(video_try_recover_live(&rig.dev, &mut a, &mut b, &mut c), 0);
    }

    #[test]
    fn try_recover_live_no_source_5v_resets_polls() {
        let rig = make_rig();
        rig.dev.video_streaming.store(true, Ordering::SeqCst);
        rig.dev.video_no_signal.store(true, Ordering::SeqCst);
        // reg 0x0a = 0: no source 5 V, no SCDT.
        rig.i2c1.lock().unwrap().insert(0x0a, 0x00);
        let (mut a, mut b, mut c) = (3u32, 2u32, 12345u64);
        assert_eq!(video_try_recover_live(&rig.dev, &mut a, &mut b, &mut c), 0);
        assert_eq!((a, b, c), (0, 0, 0));
    }

    #[test]
    fn try_recover_live_hpd_pulse_after_delay_polls() {
        let rig = make_rig();
        rig.dev.video_streaming.store(true, Ordering::SeqCst);
        rig.dev.video_no_signal.store(true, Ordering::SeqCst);
        // Source 5 V present, no SCDT.
        rig.i2c1.lock().unwrap().insert(0x0a, 0x01);
        let (mut a, mut b, mut c) = (0u32, 0u32, 0u64);
        // First HPD_DELAY_POLLS-1 calls just count.
        for expected in 1..GC570D_HDMI2_HPD_DELAY_POLLS {
            assert_eq!(video_try_recover_live(&rig.dev, &mut a, &mut b, &mut c), 0);
            assert_eq!(a, expected);
            assert_eq!(c, 0);
        }
        // The next call pulses HPD and arms the retry deadline.
        assert_eq!(video_try_recover_live(&rig.dev, &mut a, &mut b, &mut c), 0);
        assert_eq!(a, 0);
        assert!(c > ktime_get_ns());
        // While the retry deadline is pending, no further pulse.
        let armed = c;
        assert_eq!(video_try_recover_live(&rig.dev, &mut a, &mut b, &mut c), 0);
        assert_eq!(c, armed);
    }

    #[test]
    fn video_thread_streams_placeholder_frames() {
        let _g = crate::dmamap::test_serial_lock();
        let rig = make_rig();
        let dev = &rig.dev;
        dev.video_width.store(64, Ordering::SeqCst);
        dev.video_height.store(64, Ordering::SeqCst);
        dev.video_frame_interval.store(166666, Ordering::SeqCst);
        dev.video_streaming.store(true, Ordering::SeqCst);
        dev.video_no_signal.store(true, Ordering::SeqCst);
        dev.queue_streaming[1].store(true, Ordering::SeqCst);
        *dev.video_no_signal_frame.lock().unwrap() = Some(no_signal_frame_create(64, 64).unwrap());
        dev.video_latest[1].lock().unwrap().data = vec![0u8; 64 * 64 * 2];
        // No source 5 V: recover polls exit immediately.
        rig.i2c1.lock().unwrap().insert(0x0a, 0x00);

        let dev2 = Arc::clone(dev);
        let thread = crate::runtime::Kthread::spawn("test-video1", move || video_thread(dev2))
            .expect("spawn");

        for i in 0..3 {
            video_buffer_queue(dev, 1, make_buffer(i, 64 * 64 * 2));
        }
        // Wait until at least 3 frames were published.
        let deadline = ktime_get_ns() + 3 * NSEC_PER_SEC;
        while dev.video_latest[1].lock().unwrap().seq < 3 && ktime_get_ns() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let seq = dev.video_latest[1].lock().unwrap().seq;
        assert!(seq >= 3, "seq={}", seq);
        assert!(dev.video_sequence.load(Ordering::SeqCst) >= 3);

        // Stop: the thread exits and stop_streaming drains the queue.
        dev.video_stopping.store(true, Ordering::SeqCst);
        dev.video_wait.wake();
        thread.stop();
        video_return_buffers(dev, 1, VB2_BUF_STATE_ERROR);
        assert!(dev.video_qlock.lock().unwrap().is_empty());
    }

    #[test]
    fn start_streaming_error_paths() {
        let _g = crate::dmamap::test_serial_lock();
        let rig = make_rig();
        // Suspended -> -EBUSY.
        rig.dev.suspended.store(true, Ordering::SeqCst);
        assert_eq!(video_start_streaming(&rig.dev), -libc::EBUSY);
        rig.dev.suspended.store(false, Ordering::SeqCst);
        // Already streaming -> -EBUSY.
        rig.dev.video_streaming.store(true, Ordering::SeqCst);
        assert_eq!(video_start_streaming(&rig.dev), -libc::EBUSY);
        rig.dev.video_streaming.store(false, Ordering::SeqCst);
    }

    #[test]
    fn start_streaming_no_signal_lifecycle() {
        let _g = crate::dmamap::test_serial_lock();
        let rig = make_rig();
        let dev = &rig.dev;
        dev.video_width.store(64, Ordering::SeqCst);
        dev.video_height.store(64, Ordering::SeqCst);
        dev.video_frame_interval.store(166666, Ordering::SeqCst);
        dev.video_latest[1].lock().unwrap().data = vec![0u8; 64 * 64 * 2];
        // No SCDT: output_enable returns -ENOLINK -> placeholder path.
        rig.i2c1.lock().unwrap().insert(0x0a, 0x00);

        assert_eq!(video_start_streaming(dev), 0);
        assert!(dev.video_streaming.load(Ordering::SeqCst));
        assert!(dev.video_no_signal.load(Ordering::SeqCst));
        assert!(!dev.video_dma_active.load(Ordering::SeqCst));
        assert!(dev.video_no_signal_frame.lock().unwrap().is_some());
        assert!(dev.video_thread_handle.lock().unwrap().is_some());
        assert_eq!(dev.video_source_fps.load(Ordering::SeqCst), 60);

        // The thread produces placeholder frames once buffers arrive.
        dev.queue_streaming[1].store(true, Ordering::SeqCst);
        video_buffer_queue(dev, 1, make_buffer(0, 64 * 64 * 2));
        let deadline = ktime_get_ns() + 3 * NSEC_PER_SEC;
        while dev.video_latest[1].lock().unwrap().seq < 1 && ktime_get_ns() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(dev.video_latest[1].lock().unwrap().seq >= 1);

        video_stop_streaming(dev);
        assert!(!dev.video_streaming.load(Ordering::SeqCst));
        assert!(!dev.video_no_signal.load(Ordering::SeqCst));
        assert!(dev.video_thread_handle.lock().unwrap().is_none());
        assert!(dev.video_no_signal_frame.lock().unwrap().is_none());
        assert!(dev.video_qlock.lock().unwrap().is_empty());
        crate::dmamap::dma_cache_drain(dev);
    }

    /* ---- Channel 0 / HDMI IN 1 (video0_*) ---- */

    struct Video0Rig {
        dev: Arc<Gc570dDev>,
        mock: Arc<MockMmio>,
    }

    fn make_video0_rig() -> Video0Rig {
        let mock = Arc::new(MockMmio::new(0x2000));
        mock.set_hook(Some(Box::new(move |m: &MockMmio, off: u32, val: u32| {
            if off == crate::regs::GC570D_REG_I2C3_COMMAND
                && val == crate::regs::GC570D_I2C_WRITE_COMMAND
            {
                m.set_reg(
                    crate::regs::GC570D_REG_I2C3_STATUS,
                    crate::regs::GC570D_I2C_WRITE_OK,
                );
                m.raise_irq(crate::regs::GC570D_IRQ_I2C3);
            } else if off == crate::regs::GC570D_REG_RESET_STATUS && (val & 1) != 0 {
                m.set_reg(crate::regs::GC570D_REG_RESET_STATUS, crate::regs::bit(3));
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
        Video0Rig { dev, mock }
    }

    #[test]
    fn video0_find_format_exact_and_clamping() {
        assert_eq!(GC570D_VIDEO0_FORMATS.len(), 6);
        assert_eq!(video0_find_format(0, 0), &GC570D_VIDEO0_FORMATS[0]);
        assert_eq!(video0_find_format(0, 720), &GC570D_VIDEO0_FORMATS[0]);
        assert_eq!(video0_find_format(1920, 0), &GC570D_VIDEO0_FORMATS[0]);

        for fmt in &GC570D_VIDEO0_FORMATS {
            assert_eq!(video0_find_format(fmt.width as u32, fmt.height as u32), fmt);
        }

        // Clamping by Manhattan distance.
        assert_eq!(video0_find_format(1900, 1070), &GC570D_VIDEO0_FORMATS[0]); // 1920x1080
        assert_eq!(video0_find_format(641, 480), &GC570D_VIDEO0_FORMATS[1]); // 640x480
        assert_eq!(video0_find_format(720, 490), &GC570D_VIDEO0_FORMATS[2]); // 720x480
        assert_eq!(video0_find_format(720, 570), &GC570D_VIDEO0_FORMATS[3]); // 720x576
        assert_eq!(video0_find_format(1024, 760), &GC570D_VIDEO0_FORMATS[4]); // 1024x768
        assert_eq!(video0_find_format(1280, 725), &GC570D_VIDEO0_FORMATS[5]); // 1280x720
        assert_eq!(video0_interval_rate(200000), 50);
        assert_eq!(video0_interval_rate(166666), 60);
    }

    #[test]
    fn video0_fill_format_hd_vs_sd_and_interlaced() {
        let dev = make_dev();
        let mut pix = V4l2PixFormat::default();

        // HD live progressive.
        video0_fill_format(&dev, &mut pix, 1920, 1080, true);
        assert_eq!(pix.width, 1920);
        assert_eq!(pix.height, 1080);
        assert_eq!(pix.pixelformat, V4L2_PIX_FMT_YUYV);
        assert_eq!(pix.field, V4L2_FIELD_NONE);
        assert_eq!(pix.bytesperline, 1920 * 2);
        assert_eq!(pix.sizeimage, 1920 * 1080 * 2);
        assert_eq!(pix.colorspace, V4L2_COLORSPACE_REC709);
        assert_eq!(pix.ycbcr_enc, V4L2_YCBCR_ENC_709);
        assert_eq!(pix.quantization, V4L2_QUANTIZATION_LIM_RANGE);
        assert_eq!(pix.xfer_func, V4L2_XFER_FUNC_709);

        // SD live interlaced on hdmi0.
        dev.video0_input_interlaced.store(true, Ordering::SeqCst);
        video0_fill_format(&dev, &mut pix, 720, 576, true);
        assert_eq!(pix.field, V4L2_FIELD_INTERLACED);
        assert_eq!(pix.colorspace, V4L2_COLORSPACE_SMPTE170M);
        assert_eq!(pix.ycbcr_enc, V4L2_YCBCR_ENC_601);

        // no_signal forces V4L2_FIELD_NONE even when input_interlaced is set.
        dev.video0_no_signal.store(true, Ordering::SeqCst);
        video0_fill_format(&dev, &mut pix, 720, 480, true);
        assert_eq!(pix.field, V4L2_FIELD_NONE);
    }

    #[test]
    fn video0_helpers_and_work_pending() {
        let dev = make_dev();
        assert_eq!(video0_frame_size(&dev), 0);
        dev.video0_width.store(1280, Ordering::SeqCst);
        dev.video0_height.store(720, Ordering::SeqCst);
        assert_eq!(video0_frame_size(&dev), 1280 * 720 * 2);

        let sig = crate::dma::Video0Signal {
            profile: crate::dma::Video0Profile::HdrBt2020,
            detected_width: 3840,
            detected_height: 2160,
            frame_rate: 60,
            ..Default::default()
        };
        video0_note_source(&dev, &sig);
        assert_eq!(dev.video0_source_width.load(Ordering::SeqCst), 3840);
        assert_eq!(dev.video0_source_height.load(Ordering::SeqCst), 2160);
        assert_eq!(dev.video0_source_fps.load(Ordering::SeqCst), 60);
        assert_eq!(
            dev.video0_source_profile.load(Ordering::SeqCst),
            crate::dma::Video0Profile::HdrBt2020 as u8
        );

        // Idle when live + receiver output valid + no events.
        dev.video0_receiver_output_valid
            .store(true, Ordering::SeqCst);
        assert!(!video0_work_pending(&dev));

        // Reconfigure pending wakes thread.
        dev.video0_reconfigure_pending.store(true, Ordering::SeqCst);
        assert!(video0_work_pending(&dev));
        dev.video0_reconfigure_pending
            .store(false, Ordering::SeqCst);

        // Event ring entry wakes thread.
        {
            let mut ring = dev.video0_qlock.lock().unwrap();
            ring.head = 1;
        }
        assert!(video0_work_pending(&dev));
        video0_reset_events(&dev);
        assert!(!video0_work_pending(&dev));

        // No-signal + queued buffer wakes thread; return_buffers drains both.
        dev.video0_no_signal.store(true, Ordering::SeqCst);
        assert!(!video0_work_pending(&dev));
        video0_buffer_queue(&dev, make_buffer(0, 1280 * 720 * 2));
        assert!(video0_work_pending(&dev));
        video0_return_buffers(&dev, VB2_BUF_STATE_QUEUED);
        assert!(!video0_work_pending(&dev));

        // Queue setup & buffer prepare.
        let mut planes = 0u32;
        let mut sizes = [0usize; 1];
        assert_eq!(video0_queue_setup(&dev, &mut planes, &mut sizes), 0);
        assert_eq!(planes, 1);
        assert_eq!(sizes[0], 1280 * 720 * 2);
        let mut bad = make_buffer(0, 64);
        assert_eq!(video0_buffer_prepare(&dev, &mut bad), -libc::EINVAL);
        let mut good = make_buffer(0, 1280 * 720 * 2);
        assert_eq!(video0_buffer_prepare(&dev, &mut good), 0);
        assert_eq!(good.payload, 1280 * 720 * 2);
    }

    #[test]
    fn video0_sg_alloc_fill_publish_and_free() {
        let _g = crate::dmamap::test_serial_lock();
        let rig = make_video0_rig();
        let dev = &rig.dev;
        dev.video0_width.store(64, Ordering::SeqCst);
        dev.video0_height.store(4, Ordering::SeqCst);

        assert_eq!(video0_alloc_sg_locked(dev), 0);
        assert_eq!(dev.video0_dma_size.load(Ordering::SeqCst), 64 * 4 * 2);

        // Verify ascending scanline descriptors in slot 0.
        let dma0_iova = dev.video0_dma.lock().unwrap()[0].unwrap().iova;
        let sg0_vaddr = dev.video0_sg.lock().unwrap()[0].unwrap().vaddr;
        for line in 0..4usize {
            let expected_dma = dma0_iova + (line * 64 * 2) as u64;
            // SAFETY: sg0_vaddr is a live coherent SG mapping of GC570D_DMA_SG_SIZE bytes.
            let words: [u32; 4] = unsafe {
                let p = (sg0_vaddr as *const u32).add(line * 4);
                [
                    u32::from_le(*p),
                    u32::from_le(*p.add(1)),
                    u32::from_le(*p.add(2)),
                    u32::from_le(*p.add(3)),
                ]
            };
            assert_eq!(words[0], expected_dma as u32);
            assert_eq!(words[1], (expected_dma >> 32) as u32);
            assert_eq!(words[2], (64 * 2) / 4);
            assert_eq!(words[3], GC570D_DMA_STREAM_SG_FLAGS);
        }

        // Publish slot 2 with rearm.
        let sg2_iova = dev.video0_sg.lock().unwrap()[2].unwrap().iova;
        video0_publish_slot(dev, 2, true);
        let addr2 = GC570D_DMA0_DESC_ADDRESS + 2 * 0x0c;
        assert_eq!(rig.mock.get_reg(addr2), sg2_iova as u32);
        assert_eq!(rig.mock.get_reg(addr2 + 4), (sg2_iova >> 32) as u32);
        assert_eq!(rig.mock.get_reg(addr2 + 8), 4);
        assert_ne!(rig.mock.get_reg(GC570D_DMA0_DESC_CONTROL) & (1 << 3), 0);

        video0_free_sg(dev);
        assert_eq!(dev.video0_dma_size.load(Ordering::SeqCst), 0);
        assert!(dev.video0_sg.lock().unwrap().iter().all(|s| s.is_none()));
        assert!(dev.video0_dma.lock().unwrap().iter().all(|d| d.is_none()));
        crate::dmamap::dma_cache_drain(dev);
    }

    #[test]
    fn video0_start_streaming_error_paths() {
        let _g = crate::dmamap::test_serial_lock();
        let rig = make_video0_rig();
        let dev = &rig.dev;

        // Suspended -> -EBUSY (and queued buffers returned).
        dev.suspended.store(true, Ordering::SeqCst);
        video0_buffer_queue(dev, make_buffer(0, 64));
        assert_eq!(video0_start_streaming(dev), -libc::EBUSY);
        assert!(dev.video0_buffers.lock().unwrap().is_empty());
        dev.suspended.store(false, Ordering::SeqCst);

        // Already streaming -> -EBUSY.
        dev.video0_streaming.store(true, Ordering::SeqCst);
        assert_eq!(video0_start_streaming(dev), -libc::EBUSY);
        dev.video0_streaming.store(false, Ordering::SeqCst);

        // Stopping -> -EBUSY.
        dev.video0_stopping.store(true, Ordering::SeqCst);
        assert_eq!(video0_start_streaming(dev), -libc::EBUSY);
        dev.video0_stopping.store(false, Ordering::SeqCst);

        // Busy DMA0 descriptor control -> -EBUSY.
        rig.mock.set_reg(GC570D_DMA0_DESC_CONTROL, 0x01);
        assert_eq!(video0_start_streaming(dev), -libc::EBUSY);
        rig.mock.set_reg(GC570D_DMA0_DESC_CONTROL, 0x00);
    }

    #[test]
    fn video0_start_stop_no_signal_lifecycle() {
        let _g = crate::dmamap::test_serial_lock();
        let rig = make_video0_rig();
        let dev = &rig.dev;
        dev.video0_width.store(64, Ordering::SeqCst);
        dev.video0_height.store(64, Ordering::SeqCst);
        dev.video0_frame_interval.store(166666, Ordering::SeqCst);
        dev.video_latest[0].lock().unwrap().data = vec![0u8; 64 * 64 * 2];
        dev.auto_hdmi1.store(true, Ordering::SeqCst);
        dev.hdmi1_auto_ready.store(false, Ordering::SeqCst);

        assert_eq!(video0_start_streaming(dev), 0);
        assert!(dev.video0_streaming.load(Ordering::SeqCst));
        assert!(dev.video0_no_signal.load(Ordering::SeqCst));
        assert!(!dev.video0_dma_active.load(Ordering::SeqCst));
        assert!(dev.video0_no_signal_frame.lock().unwrap().is_some());
        assert!(dev.video0_thread_handle.lock().unwrap().is_some());
        assert!(dev.video0_sg.lock().unwrap().iter().all(|s| s.is_some()));
        assert!(dev.video0_dma.lock().unwrap().iter().all(|d| d.is_some()));

        dev.queue_streaming[0].store(true, Ordering::SeqCst);
        video0_buffer_queue(dev, make_buffer(0, 64 * 64 * 2));
        let deadline = ktime_get_ns() + 3 * NSEC_PER_SEC;
        while dev.video_latest[0].lock().unwrap().seq < 1 && ktime_get_ns() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let latest = dev.video_latest[0].lock().unwrap();
        assert!(latest.seq >= 1);
        assert_eq!(latest.width, 64);
        assert_eq!(latest.height, 64);
        drop(latest);

        video0_stop_streaming(dev);
        assert!(!dev.video0_streaming.load(Ordering::SeqCst));
        assert!(!dev.video0_no_signal.load(Ordering::SeqCst));
        assert!(dev.video0_thread_handle.lock().unwrap().is_none());
        assert!(dev.video0_no_signal_frame.lock().unwrap().is_none());
        assert!(dev.video0_buffers.lock().unwrap().is_empty());
        assert!(dev.video0_sg.lock().unwrap().iter().all(|s| s.is_none()));
        assert!(dev.video0_dma.lock().unwrap().iter().all(|d| d.is_none()));
        assert_eq!(dev.video0_dma_size.load(Ordering::SeqCst), 0);
        crate::dmamap::dma_cache_drain(dev);
    }

    #[test]
    fn video0_event_ring_pop_overflow_and_claim() {
        let _g = crate::dmamap::test_serial_lock();
        let rig = make_video0_rig();
        let dev = &rig.dev;
        dev.video0_width.store(64, Ordering::SeqCst);
        dev.video0_height.store(4, Ordering::SeqCst);

        // Empty ring -> 0.
        let mut slot = 99usize;
        assert_eq!(video0_pop_event(dev, &mut slot), 0);

        // Push & pop with wrap-around.
        {
            let mut ring = dev.video0_qlock.lock().unwrap();
            ring.head = 15;
            ring.tail = 15;
            ring.events[15] = 3;
            ring.head = 0;
        }
        assert_eq!(video0_pop_event(dev, &mut slot), 1);
        assert_eq!(slot, 3);
        assert_eq!(video0_pop_event(dev, &mut slot), 0);

        // Overflow -> -EOVERFLOW and clears flag.
        {
            let mut ring = dev.video0_qlock.lock().unwrap();
            ring.overflow = true;
        }
        assert_eq!(video0_pop_event(dev, &mut slot), -libc::EOVERFLOW);
        assert_eq!(video0_pop_event(dev, &mut slot), 0);

        // Missed DMA recovery across slots when IRQ bit is set.
        assert_eq!(video0_alloc_sg_locked(dev), 0);
        rig.mock.raise_irq(GC570D_DMA0_FRAME_IRQ);
        // Slots 0 and 2 completed (bits 1 and 3 cleared in DESC_CONTROL), 1 and 3 active.
        rig.mock
            .set_reg(GC570D_DMA0_DESC_CONTROL, (1 << 2) | (1 << 4));
        assert!(video0_claim_missed_dma(dev));
        assert_eq!(dev.irq_dma0.load(Ordering::SeqCst), 2);
        assert_eq!(video0_pop_event(dev, &mut slot), 1);
        assert_eq!(slot, 0);
        assert_eq!(video0_pop_event(dev, &mut slot), 1);
        assert_eq!(slot, 2);

        video0_free_sg(dev);
        crate::dmamap::dma_cache_drain(dev);
    }

    #[test]
    fn video0_thread_overflow_and_recovery_transitions() {
        let _g = crate::dmamap::test_serial_lock();
        let rig = make_video0_rig();
        let dev = &rig.dev;
        dev.video0_width.store(64, Ordering::SeqCst);
        dev.video0_height.store(64, Ordering::SeqCst);
        dev.video0_frame_interval.store(166666, Ordering::SeqCst);
        dev.video_latest[0].lock().unwrap().data = vec![0u8; 64 * 64 * 2];

        // 1) Event-ring overflow exits thread and clears DESC_CONTROL.
        rig.mock.set_reg(GC570D_DMA0_DESC_CONTROL, 0x1f);
        dev.video0_streaming.store(true, Ordering::SeqCst);
        dev.video0_no_signal.store(false, Ordering::SeqCst);
        dev.video0_receiver_output_valid
            .store(true, Ordering::SeqCst);
        {
            let mut ring = dev.video0_qlock.lock().unwrap();
            ring.overflow = true;
        }
        let dev2 = Arc::clone(dev);
        let t = crate::runtime::Kthread::spawn("test-video0-ovf", move || video0_thread(dev2))
            .expect("spawn");
        let deadline = ktime_get_ns() + 2 * NSEC_PER_SEC;
        while rig.mock.get_reg(GC570D_DMA0_DESC_CONTROL) != 0 && ktime_get_ns() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert_eq!(rig.mock.get_reg(GC570D_DMA0_DESC_CONTROL), 0);
        t.stop();

        // 2) Live stream with video0_reconfigure_pending switches to no-signal
        //    and emits placeholder frames into video_latest[0].
        assert_eq!(video0_alloc_sg_locked(dev), 0);
        dev.video0_no_signal.store(false, Ordering::SeqCst);
        dev.video0_dma_active.store(true, Ordering::SeqCst);
        dev.video0_receiver_output_valid
            .store(true, Ordering::SeqCst);
        dev.video0_reconfigure_pending.store(true, Ordering::SeqCst);
        dev.hdmi1_jack
            .status
            .store(SND_JACK_LINEIN, Ordering::SeqCst);
        dev.queue_streaming[0].store(true, Ordering::SeqCst);
        video0_buffer_queue(dev, make_buffer(0, 64 * 64 * 2));

        let dev2 = Arc::clone(dev);
        let t = crate::runtime::Kthread::spawn("test-video0-rec", move || video0_thread(dev2))
            .expect("spawn");
        *dev.video0_thread_handle.lock().unwrap() = Some(t);

        let deadline = ktime_get_ns() + 3 * NSEC_PER_SEC;
        while dev.video_latest[0].lock().unwrap().seq < 1 && ktime_get_ns() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(dev.video0_no_signal.load(Ordering::SeqCst));
        assert!(!dev.video0_dma_active.load(Ordering::SeqCst));
        assert!(!dev.video0_reconfigure_pending.load(Ordering::SeqCst));
        assert_eq!(dev.hdmi1_jack.status.load(Ordering::SeqCst), 0);
        assert!(dev.video_latest[0].lock().unwrap().seq >= 1);

        video0_stop_streaming(dev);
        crate::dmamap::dma_cache_drain(dev);
    }

    #[test]
    fn video0_try_recover_live_guards() {
        let rig = make_video0_rig();
        let dev = &rig.dev;
        let mut stable_polls = 0u32;

        // capture_lock held -> 0.
        {
            let _g = dev.capture_lock.lock().unwrap();
            assert_eq!(video0_try_recover_live(dev, &mut stable_polls), 0);
        }
        // Not streaming -> 0.
        assert_eq!(video0_try_recover_live(dev, &mut stable_polls), 0);
        // Streaming, not no-signal -> 0.
        dev.video0_streaming.store(true, Ordering::SeqCst);
        assert_eq!(video0_try_recover_live(dev, &mut stable_polls), 0);
        // auto_hdmi1 && !hdmi1_auto_ready -> 0.
        dev.video0_no_signal.store(true, Ordering::SeqCst);
        dev.auto_hdmi1.store(true, Ordering::SeqCst);
        dev.hdmi1_auto_ready.store(false, Ordering::SeqCst);
        assert_eq!(video0_try_recover_live(dev, &mut stable_polls), 0);
        // Suspended -> 0.
        dev.hdmi1_auto_ready.store(true, Ordering::SeqCst);
        dev.suspended.store(true, Ordering::SeqCst);
        assert_eq!(video0_try_recover_live(dev, &mut stable_polls), 0);
    }
}
