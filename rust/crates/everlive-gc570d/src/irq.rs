// SPDX-License-Identifier: GPL-2.0-only
//! Interrupt handling for the GC570D bridge.
//!
//! Port of `gc570d_irq_handler` (gc570d-hw.c) and of the
//! `vfio_irq_thread_fn` loop (gc570d-userspace.c).
//!
//! The handler runs on the dedicated IRQ thread and decodes the
//! write-1-to-clear IRQ status register exactly like C, including its
//! quirks (e.g. `irq_audio` is incremented for both audio IRQs; the
//! per-pass `irq_total` increment happens for every non-zero status
//! read, even when nothing ends up handled).

use std::sync::atomic::Ordering;
use std::sync::Arc;

use crate::dev::Gc570dDev;
use crate::regs::*;
use crate::runtime::usleep_range;

/// Known IRQ bits (everything the handler explicitly decodes).
const KNOWN_IRQS: u32 = GC570D_DMA0_FRAME_IRQ
    | GC570D_DMA_FRAME_IRQ
    | GC570D_AUDIO0_IRQ
    | GC570D_AUDIO_IRQ
    | GC570D_VIDEO_TERM_IRQS
    | GC570D_AUDIO_TERM_IRQS
    | GC570D_IRQ_XILINX_INTC
    | GC570D_I2C_IRQS;

impl Gc570dDev {
    /// C `gc570d_irq_handler`. Returns true when anything was handled
    /// (C: IRQ_HANDLED vs IRQ_NONE).
    pub fn irq_handler(&self) -> bool {
        let mut any_handled = false;

        for _pass in 0..8 {
            let status = self.mmio.readl(GC570D_REG_IRQ_STATUS);
            if status == 0 {
                break;
            }
            let control_status = status & (GC570D_IRQ_XILINX_INTC | GC570D_I2C_IRQS);
            let unknown = status & !KNOWN_IRQS;
            let mut handled = false;

            self.irq_total.fetch_add(1, Ordering::SeqCst);

            if status & GC570D_AUDIO_IRQ != 0 {
                self.irq_audio.fetch_add(1, Ordering::SeqCst);
                self.audio_irq_pending.store(1, Ordering::SeqCst);
                self.mmio.writel(GC570D_REG_IRQ_STATUS, GC570D_AUDIO_IRQ);
                self.audio_wait.wake();
                handled = true;
            }
            if status & GC570D_AUDIO0_IRQ != 0 {
                // C quirk: irq_audio is incremented for the audio0 IRQ too.
                self.irq_audio.fetch_add(1, Ordering::SeqCst);
                self.irq_audio0.fetch_add(1, Ordering::SeqCst);
                self.audio0_irq_pending.store(1, Ordering::SeqCst);
                self.mmio.writel(GC570D_REG_IRQ_STATUS, GC570D_AUDIO0_IRQ);
                self.audio0_wait.wake();
                handled = true;
            }
            if status & (GC570D_VIDEO_TERM_IRQS | GC570D_AUDIO_TERM_IRQS) != 0 {
                self.irq_audio_term.fetch_add(1, Ordering::SeqCst);
                if status & GC570D_AUDIO0_TERM_IRQ != 0 {
                    self.irq_audio0_term.fetch_add(1, Ordering::SeqCst);
                }
                self.mmio.writel(
                    GC570D_REG_IRQ_STATUS,
                    status & (GC570D_VIDEO_TERM_IRQS | GC570D_AUDIO_TERM_IRQS),
                );
                handled = true;
            }
            if control_status != 0 {
                self.control_irq_seen
                    .fetch_or(control_status as i32, Ordering::SeqCst);
                self.mmio.writel(GC570D_REG_IRQ_STATUS, control_status);
                handled = true;
            }
            if unknown != 0 {
                self.irq_other.fetch_add(1, Ordering::SeqCst);
                self.irq_other_status
                    .fetch_or(unknown as i32, Ordering::SeqCst);
                self.mmio.writel(GC570D_REG_IRQ_STATUS, unknown);
                handled = true;
            }

            if status & (GC570D_DMA0_FRAME_IRQ | GC570D_DMA_FRAME_IRQ) != 0 {
                let video_status = status & (GC570D_DMA0_FRAME_IRQ | GC570D_DMA_FRAME_IRQ);
                let mut complete_dma0 = false;

                self.irq_dma.fetch_add(1, Ordering::SeqCst);
                if video_status & GC570D_DMA0_FRAME_IRQ != 0 {
                    self.irq_dma0.fetch_add(1, Ordering::SeqCst);
                    self.dma0_irq_status.store(status, Ordering::SeqCst);
                    if self.video0_streaming.load(Ordering::SeqCst) {
                        let index = self.mmio.readl(GC570D_DMA0_DESC_INDEX) & 7;
                        let mut ring = self.video0_qlock.lock().unwrap_or_else(|e| e.into_inner());
                        if (1..=GC570D_DMA_BURST_FRAMES as u32).contains(&index) {
                            let next = (ring.head + 1) % 16;
                            if next == ring.tail {
                                ring.overflow = true;
                            } else {
                                let head = ring.head as usize;
                                ring.events[head] = (index - 1) as u8;
                                ring.head = next;
                            }
                        } else {
                            ring.overflow = true;
                        }
                        drop(ring);
                        self.video0_wait.wake();
                    } else {
                        if !self.dma0_continuous.load(Ordering::SeqCst) {
                            self.mmio.writel(GC570D_DMA0_DESC_CONTROL, 0);
                        }
                        complete_dma0 = true;
                    }
                }
                if video_status & GC570D_DMA_FRAME_IRQ != 0 {
                    self.irq_dma1.fetch_add(1, Ordering::SeqCst);
                    self.mmio.writel(GC570D_DMA_DESC_CONTROL, 0);
                    self.dma_irq_status.store(status, Ordering::SeqCst);
                }
                self.mmio.writel(GC570D_REG_IRQ_STATUS, video_status);
                if complete_dma0 {
                    self.dma0_completion.complete();
                }
                if video_status & GC570D_DMA_FRAME_IRQ != 0 {
                    self.dma_completion.complete();
                }
                handled = true;
            }

            if !handled {
                break;
            }
            any_handled = true;

            // C: readl(gc->bar0 + GC570D_REG_IRQ_STATUS); — dummy read.
            let _ = self.mmio.readl(GC570D_REG_IRQ_STATUS);
        }

        any_handled
    }
}

/// C `vfio_irq_thread_fn`: the dedicated IRQ thread.
///
/// - MSI/eventfd mode: poll the eventfd (100 ms timeout), drain it, run
///   the handler when enabled, then unmask INTx.
/// - INTx / no eventfd: INTx is level-triggered so the eventfd stays
///   silent while the line is asserted; poll the MMIO status every 2 ms
///   instead (the handler is a no-op when the status register is clear).
pub fn vfio_irq_thread_fn(dev: Arc<Gc570dDev>) {
    while !dev.irq_thread_stop.load(Ordering::SeqCst) {
        let mut triggered = false;

        if dev.pdev.irq_event_valid.load(Ordering::SeqCst) && dev.pdev.vfio.msi_enabled {
            let efd = dev.pdev.vfio.irq_efd;
            let mut pfd = libc::pollfd {
                fd: efd,
                events: libc::POLLIN,
                revents: 0,
            };
            // SAFETY: pfd is a valid pollfd; poll with a 100 ms timeout.
            let pr = unsafe { libc::poll(&mut pfd, 1, 100) };

            if dev.irq_thread_stop.load(Ordering::SeqCst) {
                break;
            }
            if pr > 0 && (pfd.revents & libc::POLLIN) != 0 {
                // Drain the eventfd counter.
                loop {
                    let mut cnt: u64 = 0;
                    // SAFETY: plain read from a valid eventfd.
                    let n =
                        unsafe { libc::read(efd, &mut cnt as *mut u64 as *mut libc::c_void, 8) };
                    if n != 8 {
                        break;
                    }
                }
                triggered = true;
            }
        } else {
            usleep_range(2000, 2000);
            triggered = true;
        }

        if !triggered {
            continue;
        }

        if dev.irq_enabled.load(Ordering::SeqCst) {
            let _g = dev.irq_sync.lock().unwrap_or_else(|e| e.into_inner());
            if dev.irq_enabled.load(Ordering::SeqCst) {
                dev.irq_handler();
            }
        }
        if dev.pdev.irq_event_valid.load(Ordering::SeqCst) {
            dev.pdev.vfio.unmask_intx();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dev::PciDev;
    use crate::mmio::{Mmio, MockMmio};
    use everlive_core::vfio::VfioContext;
    use std::sync::atomic::AtomicBool;
    use std::sync::Arc;

    /// Share the Arc<MockMmio> as the device's Mmio trait object while
    /// keeping a mock handle for the tests.
    struct ArcMmio(Arc<MockMmio>);
    impl Mmio for ArcMmio {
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

    fn test_dev() -> (Arc<Gc570dDev>, Arc<MockMmio>) {
        let mock = Arc::new(MockMmio::new(0x2000));
        let pdev = PciDev {
            bdf: "0000:01:00.0".to_string(),
            vfio: VfioContext::new(),
            irq_event_valid: AtomicBool::new(false),
            resource0_flags: crate::dev::IORESOURCE_MEM,
        };
        let dev = Arc::new(Gc570dDev::new(
            pdev,
            Box::new(ArcMmio(Arc::clone(&mock))),
            0x2000,
        ));
        (dev, mock)
    }

    #[test]
    fn handler_acks_and_counts_audio_irq() {
        let (dev, mock) = test_dev();
        mock.raise_irq(GC570D_AUDIO_IRQ);
        assert!(dev.irq_handler());
        assert_eq!(dev.irq_total.load(Ordering::SeqCst), 1);
        assert_eq!(dev.irq_audio.load(Ordering::SeqCst), 1);
        assert_eq!(dev.audio_irq_pending.load(Ordering::SeqCst), 1);
        assert_eq!(dev.mmio.readl(GC570D_REG_IRQ_STATUS), 0);
    }

    #[test]
    fn handler_audio0_increments_audio_and_audio0() {
        let (dev, mock) = test_dev();
        mock.raise_irq(GC570D_AUDIO0_IRQ);
        assert!(dev.irq_handler());
        // C quirk: both counters move.
        assert_eq!(dev.irq_audio.load(Ordering::SeqCst), 1);
        assert_eq!(dev.irq_audio0.load(Ordering::SeqCst), 1);
        assert_eq!(dev.audio0_irq_pending.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn handler_control_irq_sets_seen_and_acks() {
        let (dev, mock) = test_dev();
        mock.raise_irq(GC570D_IRQ_I2C0 | GC570D_IRQ_XILINX_INTC);
        assert!(dev.irq_handler());
        assert_eq!(
            dev.control_irq_seen.load(Ordering::SeqCst) as u32,
            GC570D_IRQ_I2C0 | GC570D_IRQ_XILINX_INTC
        );
        assert_eq!(dev.mmio.readl(GC570D_REG_IRQ_STATUS), 0);
    }

    #[test]
    fn handler_unknown_bits_go_to_other() {
        let (dev, mock) = test_dev();
        mock.raise_irq(1 << 7);
        assert!(dev.irq_handler());
        assert_eq!(dev.irq_other.load(Ordering::SeqCst), 1);
        assert_eq!(dev.irq_other_status.load(Ordering::SeqCst), 1 << 7);
        assert_eq!(dev.mmio.readl(GC570D_REG_IRQ_STATUS), 0);
    }

    #[test]
    fn handler_term_irqs_count_once_per_pass() {
        let (dev, mock) = test_dev();
        mock.raise_irq(GC570D_AUDIO0_TERM_IRQ | GC570D_AUDIO_TERM_IRQ);
        assert!(dev.irq_handler());
        assert_eq!(dev.irq_audio_term.load(Ordering::SeqCst), 1);
        assert_eq!(dev.irq_audio0_term.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn handler_dma0_frame_not_streaming_completes() {
        let (dev, mock) = test_dev();
        mock.raise_irq(GC570D_DMA0_FRAME_IRQ);
        assert!(dev.irq_handler());
        assert_eq!(dev.irq_dma.load(Ordering::SeqCst), 1);
        assert_eq!(dev.irq_dma0.load(Ordering::SeqCst), 1);
        // Not streaming and not continuous: descriptor control cleared and
        // the completion fired.
        assert_eq!(dev.mmio.readl(GC570D_DMA0_DESC_CONTROL), 0);
        assert!(dev.dma0_completion.try_wait());
    }

    #[test]
    fn handler_dma0_frame_streaming_pushes_event() {
        let (dev, mock) = test_dev();
        dev.video0_streaming.store(true, Ordering::SeqCst);
        mock.set_reg(GC570D_DMA0_DESC_INDEX, 2);
        mock.raise_irq(GC570D_DMA0_FRAME_IRQ);
        assert!(dev.irq_handler());
        let ring = dev.video0_qlock.lock().unwrap();
        assert_eq!(ring.head, 1);
        assert_eq!(ring.events[0], 1); // index - 1
        assert!(!ring.overflow);
        drop(ring);
        // Streaming: no completion, no descriptor-control write.
        assert!(!dev.dma0_completion.try_wait());
    }

    #[test]
    fn handler_dma0_event_ring_overflow() {
        let (dev, mock) = test_dev();
        dev.video0_streaming.store(true, Ordering::SeqCst);
        {
            let mut ring = dev.video0_qlock.lock().unwrap();
            ring.head = 15;
            ring.tail = 0;
        }
        mock.set_reg(GC570D_DMA0_DESC_INDEX, 1);
        mock.raise_irq(GC570D_DMA0_FRAME_IRQ);
        assert!(dev.irq_handler());
        let ring = dev.video0_qlock.lock().unwrap();
        assert!(ring.overflow);
        assert_eq!(ring.head, 15); // unchanged on overflow
    }

    #[test]
    fn handler_dma1_frame_clears_control_and_completes() {
        let (dev, mock) = test_dev();
        mock.set_reg(GC570D_DMA_DESC_CONTROL, 0xffff);
        mock.raise_irq(GC570D_DMA_FRAME_IRQ);
        assert!(dev.irq_handler());
        assert_eq!(dev.irq_dma1.load(Ordering::SeqCst), 1);
        assert_eq!(dev.mmio.readl(GC570D_DMA_DESC_CONTROL), 0);
        assert!(dev.dma_completion.try_wait());
        assert_eq!(
            dev.dma_irq_status.load(Ordering::SeqCst),
            GC570D_DMA_FRAME_IRQ
        );
    }

    #[test]
    fn handler_no_status_is_not_handled() {
        let (dev, _mock) = test_dev();
        assert!(!dev.irq_handler());
        assert_eq!(dev.irq_total.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn handler_multi_bit_pass() {
        let (dev, mock) = test_dev();
        // Several bits raised together are all handled in one pass.
        mock.raise_irq(GC570D_AUDIO_IRQ | GC570D_IRQ_I2C1);
        assert!(dev.irq_handler());
        assert_eq!(dev.irq_audio.load(Ordering::SeqCst), 1);
        assert_eq!(
            dev.control_irq_seen.load(Ordering::SeqCst) as u32,
            GC570D_IRQ_I2C1
        );
        assert_eq!(dev.mmio.readl(GC570D_REG_IRQ_STATUS), 0);
    }
}
