// SPDX-License-Identifier: GPL-2.0-only
//! Userspace VFIO video DMA ring for the GC573.
//!
//! Faithful port of `tools/opengc573-userd/src/gc573_user_video.c`
//! (exp/native-framegen), mirroring the descriptor/channel handling of
//! open_gc573/gc573-video-dma.c but keeping one descriptor page per frame
//! buffer and running the completion loop in userspace.
//!
//! Allocates page-aligned userspace frame buffers (packed YUYV, 2
//! bytes/pixel), maps them into the VFIO IOMMU and drives the FPGA video
//! DMA channels with chunked descriptors.
//!
//! Differences from C, all semantics-preserving:
//! - The C struct holds `struct gc573_vfio_ctx *vfio`; the Rust methods
//!   take `ctx: &mut Gc573VfioCtx` as a parameter instead of storing a
//!   pointer (avoids self-referential lifetimes).
//! - `frames` and `frame_ready_us` are `AtomicU64` (Relaxed): C accesses
//!   them from multiple threads with only `frames` explicitly atomic;
//!   atomics model the same x86-64 behavior without Rust data races.
//! - `poll` returns the C int protocol directly (buffer index >= 0, -1
//!   timeout, -2 stall, -EINVAL) because the value is the API contract.

use std::sync::atomic::{AtomicU64, Ordering};

use everlive_core::compat::{bit, usleep_range};
use everlive_core::Bar0;

use crate::fpga;
use crate::vfio::{self, Gc573VfioCtx};

pub const MAX_BUFFERS: usize = 8;
pub const MAX_CHANNELS: usize = 4;

pub const DESC_IOVA: u64 = 0x1000_0000;
pub const FRAME_IOVA: u64 = 0x2000_0000;
/// One descriptor page per frame buffer, also pinned against
/// RLIMIT_MEMLOCK.
pub const DESC_TABLE_SIZE: usize = 32 * 1024;

const PAGE_SIZE: usize = 4096;
/// The frame IOVA is one contiguous mapping. A 4 KB descriptor list is
/// ~1800 entries at 1440p and the engine cannot finish a frame inside an
/// 8 ms period, so 120 Hz input comes out near 60. 128 KB stays inside a
/// 16-bit dword length and cuts the list to a few dozen entries.
const DESC_CHUNK: usize = 128 * 1024;
const MAX_DESCRIPTORS: u32 = 2048;
const STALL_MS: u64 = 2000;
const STOP_WAIT_MS: u32 = 2000;

/// Port of `struct gc573_user_dma_desc`. The C struct is
/// `__attribute__((packed))`, but with four u32 members the packed and
/// natural layouts are identical (16 bytes, 4-byte alignment, no padding).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct DmaDesc {
    pub address_low: u32,
    pub address_high: u32,
    pub length_dwords: u32,
    pub control: u32,
}

/// Port of `struct gc573_user_video_buffer`.
#[derive(Clone, Copy)]
pub struct VideoBuffer {
    /// Frame mapping; null when unmapped (C: `void *vaddr`).
    pub vaddr: *mut u8,
    pub map_size: usize,
    pub iova: u64,
    pub desc_iova: u64,
    /// Descriptor page; null when unmapped (C: `struct gc573_user_dma_desc *desc`).
    pub desc: *mut u8,
    pub channel: i32,
    pub mapped: bool,
    pub desc_mapped: bool,
}

impl Default for VideoBuffer {
    fn default() -> Self {
        VideoBuffer {
            vaddr: std::ptr::null_mut(),
            map_size: 0,
            iova: 0,
            desc_iova: 0,
            desc: std::ptr::null_mut(),
            channel: -1,
            mapped: false,
            desc_mapped: false,
        }
    }
}

/// Port of `struct gc573_user_video`. The C `vfio` pointer is passed to
/// each method as `ctx` instead (see module docs); `bar0` is an Option
/// modeling the C null checks.
pub struct Video {
    pub bar0: Option<Bar0>,
    pub width: u32,
    pub height: u32,
    pub frame_bytes: u32,
    pub num_buffers: u32,
    pub num_channels: u32,
    pub buffers: [VideoBuffer; MAX_BUFFERS],
    pub channel_buf: [i32; MAX_CHANNELS],
    pub free_stack: [i32; MAX_BUFFERS],
    pub free_count: u32,
    pub ready_queue: [i32; MAX_BUFFERS],
    pub ready_head: u32,
    pub ready_tail: u32,
    pub ready_count: u32,
    pub streaming: bool,
    /// C: `__atomic_fetch_add(&video->frames, 1, __ATOMIC_RELAXED)`.
    pub frames: AtomicU64,
    pub last_complete_ms: u64,
    /// Monotonic completion time of the frame currently in each buffer.
    /// Atomic because C readers cross threads without a lock.
    pub frame_ready_us: [AtomicU64; MAX_BUFFERS],
}

// SAFETY: `Video` owns raw pointers to its own mmap'd buffer pages; those
// pages stay alive until `unmap`/`cleanup` (which take `&mut self`), and
// all cross-thread reads go through the AtomicU64 fields. This mirrors the
// C usage: one polling thread mutates, other threads only read `frames` /
// `frame_ready_us`.
unsafe impl Send for Video {}
// SAFETY: see Send. All `&self` methods only perform atomic loads and
// reads of fields that are immutable after `init` (`num_buffers`).
unsafe impl Sync for Video {}

impl Default for Video {
    fn default() -> Self {
        Video {
            bar0: None,
            width: 0,
            height: 0,
            frame_bytes: 0,
            num_buffers: 0,
            num_channels: 0,
            buffers: [VideoBuffer::default(); MAX_BUFFERS],
            channel_buf: [-1; MAX_CHANNELS],
            free_stack: [0; MAX_BUFFERS],
            free_count: 0,
            ready_queue: [0; MAX_BUFFERS],
            ready_head: 0,
            ready_tail: 0,
            ready_count: 0,
            streaming: false,
            frames: AtomicU64::new(0),
            last_complete_ms: 0,
            frame_ready_us: Default::default(),
        }
    }
}

/// CLOCK_MONOTONIC in microseconds (`gc573_now_us`).
fn now_us() -> u64 {
    let mut ts = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: `ts` is a valid out-pointer; CLOCK_MONOTONIC is always valid.
    unsafe {
        libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut ts);
    }
    (ts.tv_sec as u64) * 1_000_000 + (ts.tv_nsec as u64) / 1_000
}

/// CLOCK_MONOTONIC in milliseconds (`gc573_now_ms`).
fn now_ms() -> u64 {
    now_us() / 1000
}

fn irq_ack(bar0: Bar0, status: u32) {
    let ack = status & fpga::DMA_IRQ_VIDEO_ACK_MASK;
    if ack != 0 {
        bar0.writel(fpga::DMA_INTERRUPT_STATUS, ack);
    }
}

fn clear_controls(bar0: Bar0) {
    let value = bar0.readl(fpga::DMA_CONTROL);
    bar0.writel(fpga::DMA_CONTROL, value & !0x1f);
    let value = bar0.readl(fpga::DMA_CHROMA_CONTROL);
    bar0.writel(fpga::DMA_CHROMA_CONTROL, value & !0x1f);
    let value = bar0.readl(fpga::DMA_THIRD_CONTROL);
    bar0.writel(fpga::DMA_THIRD_CONTROL, value & !0x1f);
}

impl Video {
    pub fn new() -> Self {
        Self::default()
    }

    #[inline]
    fn bar0(&self) -> Option<Bar0> {
        self.bar0
    }

    fn channel_idle(&self, channel: usize) -> bool {
        self.channel_buf[channel] < 0
    }

    /// Port of `gc573_video_arm_channel`: build the descriptor list for one
    /// frame buffer and enable the channel.
    fn arm_channel(&mut self, channel: usize, index: usize) {
        let bar0 = match self.bar0() {
            Some(b) => b,
            None => return,
        };
        let table = fpga::DMA_TABLE_BASE + channel * 0x0c;
        let mut remaining: usize = self.frame_bytes as usize;
        let mut curr_iova: u64 = self.buffers[index].iova;
        let mut desc_count: u32 = 0;
        let desc_ptr = self.buffers[index].desc;

        while remaining > 0 && desc_count < MAX_DESCRIPTORS {
            let chunk = if remaining > DESC_CHUNK {
                DESC_CHUNK
            } else {
                remaining
            };

            // SAFETY: `desc_ptr` is the buffer's descriptor page mapped in
            // `init` (DESC_TABLE_SIZE = 32 KiB); `desc_count` is bounded by
            // MAX_DESCRIPTORS = 2048 and 2048 * size_of::<DmaDesc>() = 32 KiB,
            // so every write stays inside the page. The page stays alive
            // until `unmap` (&mut self).
            unsafe {
                let desc = desc_ptr.add(desc_count as usize * std::mem::size_of::<DmaDesc>())
                    as *mut DmaDesc;
                std::ptr::write(
                    desc,
                    DmaDesc {
                        address_low: curr_iova as u32,
                        address_high: (curr_iova >> 32) as u32,
                        length_dwords: (chunk / 4) as u32,
                        control: fpga::DMA_DESCRIPTOR_CONTROL,
                    },
                );
            }

            curr_iova += chunk as u64;
            remaining -= chunk;
            desc_count += 1;
        }

        // Publish descriptor contents before the DMA engine sees them
        // (C: __sync_synchronize(), a full memory barrier).
        std::sync::atomic::fence(Ordering::SeqCst);

        let desc_iova = self.buffers[index].desc_iova;
        bar0.writel(table, desc_iova as u32);
        bar0.writel(table + 4, (desc_iova >> 32) as u32);
        bar0.writel(table + 8, desc_count);

        let control = bar0.readl(fpga::DMA_CONTROL);
        bar0.writel(
            fpga::DMA_CONTROL,
            control | (bit(channel as u32 + 1) as u32),
        );

        self.channel_buf[channel] = index as i32;
        self.buffers[index].channel = channel as i32;
    }

    /// Port of `gc573_video_arm_idle_channels`.
    fn arm_idle_channels(&mut self) {
        for channel in 0..self.num_channels as usize {
            if self.free_count == 0 {
                break;
            }
            if !self.channel_idle(channel) {
                continue;
            }

            self.free_count -= 1;
            let index = self.free_stack[self.free_count as usize];
            self.arm_channel(channel, index as usize);
        }
    }

    /// Port of `gc573_video_push_ready` (pure queue mechanics).
    fn push_ready(&mut self, index: i32) {
        if self.ready_count >= self.num_buffers {
            return;
        }

        self.ready_queue[self.ready_tail as usize] = index;
        self.ready_tail = (self.ready_tail + 1) % self.num_buffers;
        self.ready_count += 1;
    }

    /// Port of `gc573_video_pop_ready` (pure queue mechanics).
    fn pop_ready(&mut self) -> i32 {
        if self.ready_count == 0 {
            return -1;
        }

        let index = self.ready_queue[self.ready_head as usize];
        self.ready_head = (self.ready_head + 1) % self.num_buffers;
        self.ready_count -= 1;
        index
    }

    /// Port of `gc573_video_retire`.
    fn retire(&mut self, channel: usize, index: usize) {
        let bar0 = match self.bar0() {
            Some(b) => b,
            None => return,
        };
        let control = bar0.readl(fpga::DMA_CONTROL);
        bar0.writel(
            fpga::DMA_CONTROL,
            control & !(bit(channel as u32 + 1) as u32),
        );
        self.channel_buf[channel] = -1;
        self.buffers[index].channel = -1;
        // C makes two separate clock_gettime calls here.
        self.last_complete_ms = now_ms();
        self.frame_ready_us[index].store(now_us(), Ordering::Relaxed);
        self.frames.fetch_add(1, Ordering::Relaxed);
        self.push_ready(index as i32);
    }

    /// Port of `gc573_video_process_irq`: drain and acknowledge the video
    /// IRQ bits under the shared IRQ lock (serialize with the audio worker;
    /// the status register is write-one-to-clear and shared).
    fn process_irq(&mut self, ctx: &Gc573VfioCtx) {
        let bar0 = match self.bar0() {
            Some(b) => b,
            None => return,
        };

        let _guard = vfio::gc573_vfio_irq_lock(ctx);

        for _ in 0..8 {
            let status = bar0.readl(fpga::DMA_INTERRUPT_STATUS);
            let ack = status & fpga::DMA_IRQ_VIDEO_ACK_MASK;

            if ack == 0 {
                break;
            }

            if (status & fpga::DMA_IRQ_COMPLETE) != 0 {
                let channel_status = bar0.readl(fpga::DMA_VIDEO_CHANNEL);
                let code = channel_status & 0x7;
                if code >= 1 && code <= self.num_channels {
                    let channel = (code - 1) as usize;
                    let index = self.channel_buf[channel];
                    if index >= 0 {
                        self.retire(channel, index as usize);
                    }
                }
            }

            // Acknowledge exactly the bits sampled above. BIT(5) belongs to
            // the audio engine and is excluded from this mask. Channels are
            // retired only for a real completion IRQ with a valid channel
            // code; DMA_CONTROL is never used as a completion oracle.
            bar0.writel(fpga::DMA_INTERRUPT_STATUS, ack);
        }
    }

    /// Port of `gc573_video_process_ready`.
    fn process_ready(&mut self, ctx: &Gc573VfioCtx) -> i32 {
        self.process_irq(ctx);
        self.arm_idle_channels();
        self.pop_ready()
    }

    /// Port of `gc573_user_video_init`: allocate and map frame buffers and
    /// descriptor pages. Buffers are packed YUYV (2 bytes/pixel).
    pub fn init(
        &mut self,
        ctx: &mut Gc573VfioCtx,
        bar0: Bar0,
        width: u32,
        height: u32,
        num_buffers: u32,
    ) -> Result<(), i32> {
        if width == 0 || height == 0 || (width & 1) != 0 {
            return Err(-libc::EINVAL);
        }
        if num_buffers < 1 || num_buffers > MAX_BUFFERS as u32 {
            return Err(-libc::EINVAL);
        }

        *self = Video::default();
        self.bar0 = Some(bar0);
        self.width = width;
        self.height = height;
        self.num_buffers = num_buffers;
        self.num_channels = if num_buffers > 1 { num_buffers - 1 } else { 1 };
        if self.num_channels > MAX_CHANNELS as u32 {
            self.num_channels = MAX_CHANNELS as u32;
        }

        let frame_bytes: usize = width as usize * height as usize * 2;
        let map_size: usize = (frame_bytes + PAGE_SIZE - 1) & !(PAGE_SIZE - 1);
        self.frame_bytes = frame_bytes as u32;

        let mut ret: i32 = 0;
        for (i, buffer) in self
            .buffers
            .iter_mut()
            .enumerate()
            .take(num_buffers as usize)
        {
            let desc_iova: u64 = DESC_IOVA + (i as u64) * (DESC_TABLE_SIZE as u64);
            let frame_iova: u64 = FRAME_IOVA + (i as u64) * (map_size as u64);

            buffer.channel = -1;
            buffer.map_size = map_size;
            buffer.iova = frame_iova;
            buffer.desc_iova = desc_iova;

            // SAFETY: mmap with a null hint and no fd; the returned pointer
            // is checked for MAP_FAILED before use. The mapping is owned by
            // this Video and freed in `unmap`.
            let vaddr = unsafe {
                libc::mmap(
                    std::ptr::null_mut(),
                    map_size,
                    libc::PROT_READ | libc::PROT_WRITE,
                    libc::MAP_PRIVATE | libc::MAP_ANONYMOUS | libc::MAP_POPULATE,
                    -1,
                    0,
                )
            };
            if vaddr == libc::MAP_FAILED {
                buffer.vaddr = std::ptr::null_mut();
                ret = -std::io::Error::last_os_error()
                    .raw_os_error()
                    .unwrap_or(libc::EIO);
                break;
            }
            buffer.vaddr = vaddr as *mut u8;

            // SAFETY: same contract as the frame mmap above.
            let desc = unsafe {
                libc::mmap(
                    std::ptr::null_mut(),
                    DESC_TABLE_SIZE,
                    libc::PROT_READ | libc::PROT_WRITE,
                    libc::MAP_PRIVATE | libc::MAP_ANONYMOUS | libc::MAP_POPULATE,
                    -1,
                    0,
                )
            };
            if desc == libc::MAP_FAILED {
                buffer.desc = std::ptr::null_mut();
                ret = -std::io::Error::last_os_error()
                    .raw_os_error()
                    .unwrap_or(libc::EIO);
                break;
            }
            buffer.desc = desc as *mut u8;
            // SAFETY: `desc` is a fresh writable mapping of DESC_TABLE_SIZE
            // bytes; the memset covers exactly that range.
            unsafe {
                std::ptr::write_bytes(desc, 0, DESC_TABLE_SIZE);
            }

            // SAFETY: `vaddr` is a live writable mapping of `map_size`
            // bytes owned by this Video; the IOMMU mapping is torn down in
            // `unmap` before the pages are munmap'd.
            ret = match vfio::gc573_vfio_map_dma(ctx, vaddr as *mut u8, map_size, frame_iova) {
                Ok(()) => 0,
                Err(e) => e,
            };
            if ret < 0 {
                break;
            }
            buffer.mapped = true;

            // SAFETY: same contract as the frame map_dma above.
            ret = match vfio::gc573_vfio_map_dma(ctx, desc as *mut u8, DESC_TABLE_SIZE, desc_iova) {
                Ok(()) => 0,
                Err(e) => e,
            };
            if ret < 0 {
                break;
            }
            buffer.desc_mapped = true;
        }

        if ret < 0 {
            self.cleanup(ctx);
            return Err(ret);
        }

        for (i, slot) in self
            .free_stack
            .iter_mut()
            .enumerate()
            .take(num_buffers as usize)
        {
            *slot = i as i32;
        }
        self.free_count = num_buffers;

        for slot in self.frame_ready_us.iter() {
            slot.store(0, Ordering::Relaxed);
        }

        for slot in self.channel_buf.iter_mut().take(self.num_channels as usize) {
            *slot = -1;
        }

        pr_info!(
            "Video DMA: {}x{} YUYV, {} buffers, {} channels, {} KB/frame",
            width,
            height,
            num_buffers,
            self.num_channels,
            frame_bytes / 1024
        );

        Ok(())
    }

    /// Port of `gc573_user_video_start`: arm the DMA channels and enable
    /// VIP output. The VIP must already be configured with
    /// [`fpga::configure`].
    pub fn start(&mut self, ctx: &mut Gc573VfioCtx) -> Result<(), i32> {
        let bar0 = match self.bar0() {
            Some(b) => b,
            None => return Err(-libc::EINVAL),
        };
        if self.streaming {
            return Ok(());
        }

        // Make sure the VIP is not pushing pixels while we arm the ring.
        fpga::set_output_enabled(bar0, false)?;

        clear_controls(bar0);

        {
            let _guard = vfio::gc573_vfio_irq_lock(ctx);
            let pending = bar0.readl(fpga::DMA_INTERRUPT_STATUS);
            if (pending & fpga::DMA_IRQ_VIDEO_ACK_MASK) != 0 {
                bar0.writel(
                    fpga::DMA_INTERRUPT_STATUS,
                    pending & fpga::DMA_IRQ_VIDEO_ACK_MASK,
                );
            }

            let control = bar0.readl(fpga::DMA_INTERRUPT_ENABLE);
            bar0.writel(fpga::DMA_INTERRUPT_ENABLE, control | fpga::DMA_IRQ_MASK);
        }

        for i in 0..self.num_buffers as usize {
            self.buffers[i].channel = -1;
            self.free_stack[i] = i as i32;
        }
        self.free_count = self.num_buffers;
        self.ready_head = 0;
        self.ready_tail = 0;
        self.ready_count = 0;
        self.frames.store(0, Ordering::Relaxed);
        self.last_complete_ms = now_ms();

        for slot in self.frame_ready_us.iter() {
            slot.store(0, Ordering::Relaxed);
        }

        for slot in self.channel_buf.iter_mut().take(self.num_channels as usize) {
            *slot = -1;
        }

        self.arm_idle_channels();
        if self.free_count == self.num_buffers {
            pr_err!("Video DMA: no channel could be armed");
            return Err(-libc::EIO);
        }

        let control = bar0.readl(fpga::DMA_CONTROL);
        bar0.writel(fpga::DMA_CONTROL, control | (bit(0) as u32));

        self.streaming = true;
        fpga::set_output_enabled(bar0, true)
    }

    /// Port of `gc573_user_video_poll`: wait for a completed frame.
    ///
    /// Returns a buffer index (>= 0), -1 when no frame arrived before the
    /// timeout, -2 when the DMA engine appears stalled, or -EINVAL.
    pub fn poll(&mut self, ctx: &Gc573VfioCtx, timeout_ms: i32) -> i32 {
        let bar0 = match self.bar0() {
            Some(b) => b,
            None => return -libc::EINVAL,
        };
        let _ = bar0;

        if !self.streaming {
            return -1;
        }

        let mut index = self.process_ready(ctx);
        if index >= 0 {
            return index;
        }

        if ctx.irq_efd >= 0 {
            let mut pfd = libc::pollfd {
                fd: ctx.irq_efd,
                events: libc::POLLIN,
                revents: 0,
            };
            // SAFETY: `pfd` is a valid pollfd array of one element;
            // `ctx.irq_efd` is a live fd owned by the context (or -1, which
            // is excluded by the branch condition).
            let ret = unsafe { libc::poll(&mut pfd, 1, timeout_ms) };
            if ret > 0 && (pfd.revents & libc::POLLIN) != 0 {
                let mut count: u64 = 0;
                // SAFETY: `count` is a valid 8-byte out-buffer; the fd is
                // the context's live eventfd. C models this read for the
                // clang analyzer only; runtime behavior is a plain read(2).
                let n = unsafe {
                    libc::read(
                        ctx.irq_efd,
                        &mut count as *mut u64 as *mut libc::c_void,
                        std::mem::size_of::<u64>(),
                    )
                };
                if n < 0 {
                    let err = std::io::Error::last_os_error().raw_os_error().unwrap_or(0);
                    if err != libc::EAGAIN {
                        pr_warn!(
                            "Video DMA: eventfd read failed: {}",
                            std::io::Error::from_raw_os_error(err)
                        );
                    }
                }
            }
        } else if timeout_ms > 0 {
            // No MSI/INTx: fall back to polling the IRQ status register.
            // SAFETY: null fd array with nfds 0 is a pure sleep.
            unsafe {
                libc::poll(std::ptr::null_mut(), 0, timeout_ms);
            }
        }

        index = self.process_ready(ctx);
        if index >= 0 {
            return index;
        }

        if self.streaming && now_ms().wrapping_sub(self.last_complete_ms) > STALL_MS {
            return -2;
        }

        -1
    }

    /// Port of `gc573_user_video_release`: return a displayed buffer to the
    /// DMA pool.
    pub fn release(&mut self, ctx: &Gc573VfioCtx, index: i32) {
        if index < 0 || index >= self.num_buffers as i32 {
            return;
        }
        let _ = ctx;

        if self.free_count >= self.num_buffers {
            return;
        }

        self.free_stack[self.free_count as usize] = index;
        self.free_count += 1;
        if self.streaming {
            self.arm_idle_channels();
        }
    }

    /// Port of `gc573_user_video_frame_time_us`: completion timestamp of a
    /// ready frame, or 0 when the index is invalid or the buffer has not
    /// completed yet.
    pub fn frame_time_us(&self, index: i32) -> u64 {
        if index < 0 || index >= self.num_buffers as i32 {
            return 0;
        }

        self.frame_ready_us[index as usize].load(Ordering::Relaxed)
    }

    /// Port of `gc573_user_video_stop_timeout`: stop DMA with a bounded
    /// termination wait. Mirrors the kernel stop order: stop the VIP output
    /// first — the DMA engine only reports TERMINATED after the pixel source
    /// is quiet.
    pub fn stop_timeout(&mut self, ctx: &Gc573VfioCtx, timeout_ms: u32) {
        let bar0 = match self.bar0() {
            Some(b) => b,
            None => return,
        };
        let mut timeout_ms = timeout_ms;
        let mut status: u32 = 0;
        let mut terminated = false;

        if timeout_ms == 0 {
            timeout_ms = STOP_WAIT_MS;
        }

        let was_streaming = self.streaming;
        self.streaming = false;
        if was_streaming {
            let _ = fpga::set_output_enabled(bar0, false);
            for _ in 0..timeout_ms {
                status = bar0.readl(fpga::DMA_INTERRUPT_STATUS);
                if (status & fpga::DMA_IRQ_TERMINATED) != 0 {
                    terminated = true;
                    break;
                }
                usleep_range(1000, 2000);
            }
            if !terminated {
                status = bar0.readl(fpga::DMA_INTERRUPT_STATUS);
                terminated = (status & fpga::DMA_IRQ_TERMINATED) != 0;
            }
            if !terminated {
                pr_warn!("Video DMA: termination timed out after {} ms", timeout_ms);
            } else {
                pr_info!("Video DMA: terminated cleanly");
            }
        }
        if status != 0 {
            let _guard = vfio::gc573_vfio_irq_lock(ctx);
            irq_ack(bar0, status);
        }

        {
            let _guard = vfio::gc573_vfio_irq_lock(ctx);
            let control = bar0.readl(fpga::DMA_INTERRUPT_ENABLE);
            bar0.writel(fpga::DMA_INTERRUPT_ENABLE, control & !fpga::DMA_IRQ_MASK);
        }

        clear_controls(bar0);

        for slot in self.channel_buf.iter_mut().take(self.num_channels as usize) {
            *slot = -1;
        }
        for i in 0..self.num_buffers as usize {
            self.buffers[i].channel = -1;
            self.free_stack[i] = i as i32;
            self.frame_ready_us[i].store(0, Ordering::Relaxed);
        }
        self.free_count = self.num_buffers;
        self.ready_head = 0;
        self.ready_tail = 0;
        self.ready_count = 0;
    }

    /// Port of `gc573_user_video_stop`.
    pub fn stop(&mut self, ctx: &Gc573VfioCtx) {
        self.stop_timeout(ctx, STOP_WAIT_MS);
    }

    /// Port of `gc573_user_video_unmap`: release frame buffers from the
    /// IOMMU. Separate from `stop` so diagnostics can distinguish stopping
    /// the engine from tearing down its mappings.
    pub fn unmap(&mut self, ctx: &mut Gc573VfioCtx) {
        for buffer in self.buffers.iter_mut() {
            if !buffer.desc.is_null() {
                if buffer.desc_mapped {
                    let _ = vfio::gc573_vfio_unmap_dma(ctx, buffer.desc_iova, DESC_TABLE_SIZE);
                }
                // SAFETY: `desc` is the live mapping created in `init`;
                // the IOMMU mapping was removed above (when mapped) and the
                // pointer is nulled afterwards so this runs at most once.
                unsafe {
                    libc::munmap(buffer.desc as *mut libc::c_void, DESC_TABLE_SIZE);
                }
                buffer.desc = std::ptr::null_mut();
                buffer.desc_mapped = false;
            }
            if !buffer.vaddr.is_null() {
                if buffer.mapped {
                    let _ = vfio::gc573_vfio_unmap_dma(ctx, buffer.iova, buffer.map_size);
                }
                // SAFETY: same contract as the descriptor munmap above.
                unsafe {
                    libc::munmap(buffer.vaddr as *mut libc::c_void, buffer.map_size);
                }
                buffer.vaddr = std::ptr::null_mut();
                buffer.mapped = false;
            }
        }
    }

    /// Port of `gc573_user_video_cleanup`.
    pub fn cleanup(&mut self, ctx: &mut Gc573VfioCtx) {
        self.stop(ctx);
        self.unmap(ctx);
    }
}

// ---------------------------------------------------------------------------
// Tests (pure queue/stack mechanics; no hardware)
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    fn test_video(num_buffers: u32) -> Video {
        let mut v = Video::new();
        v.num_buffers = num_buffers;
        v.num_channels = if num_buffers > 1 { num_buffers - 1 } else { 1 };
        v.free_count = num_buffers;
        for (i, slot) in v
            .free_stack
            .iter_mut()
            .enumerate()
            .take(num_buffers as usize)
        {
            *slot = i as i32;
        }
        v
    }

    #[test]
    fn ready_queue_fifo_and_wraparound() {
        let mut v = test_video(3);
        assert_eq!(v.pop_ready(), -1); // empty

        v.push_ready(0);
        v.push_ready(1);
        v.push_ready(2);
        // Full queue: further pushes are dropped (C guard).
        v.push_ready(7);
        assert_eq!(v.ready_count, 3);

        assert_eq!(v.pop_ready(), 0);
        assert_eq!(v.pop_ready(), 1);
        // Wrap-around: tail wrapped to 0 after 3 pushes.
        v.push_ready(5);
        assert_eq!(v.pop_ready(), 2);
        assert_eq!(v.pop_ready(), 5);
        assert_eq!(v.pop_ready(), -1);
    }

    #[test]
    fn free_stack_lifo() {
        let mut v = test_video(4);
        // Pop order mirrors arm_idle_channels: 3, 2, 1, 0.
        assert_eq!(v.free_stack[3], 3);
        v.free_count -= 1;
        assert_eq!(v.free_stack[v.free_count as usize], 3);
        v.free_count -= 1;
        assert_eq!(v.free_stack[v.free_count as usize], 2);
    }

    #[test]
    fn release_bounds_and_refill() {
        let mut v = test_video(2);
        let ctx = vfio::gc573_vfio_ctx_init();
        // Out-of-range indices are ignored.
        v.release(&ctx, -1);
        v.release(&ctx, 2);
        assert_eq!(v.free_count, 2);
        // Full pool: release is a no-op (C guard).
        v.release(&ctx, 0);
        assert_eq!(v.free_count, 2);
        // Make room, then release refills the stack.
        v.free_count = 1;
        v.release(&ctx, 1);
        assert_eq!(v.free_count, 2);
        assert_eq!(v.free_stack[1], 1);
    }

    #[test]
    fn frame_time_us_bounds() {
        let v = test_video(2);
        assert_eq!(v.frame_time_us(-1), 0);
        assert_eq!(v.frame_time_us(2), 0);
        assert_eq!(v.frame_time_us(0), 0); // not completed yet
        v.frame_ready_us[1].store(123456, Ordering::Relaxed);
        assert_eq!(v.frame_time_us(1), 123456);
    }

    #[test]
    fn dma_desc_layout_matches_c() {
        // C: struct { u32 x4 } __attribute__((packed)) — 16 bytes.
        assert_eq!(std::mem::size_of::<DmaDesc>(), 16);
        assert_eq!(std::mem::align_of::<DmaDesc>(), 4);
        // 2048 descriptors exactly fill the 32 KiB descriptor page.
        assert_eq!(
            MAX_DESCRIPTORS as usize * std::mem::size_of::<DmaDesc>(),
            DESC_TABLE_SIZE
        );
    }

    #[test]
    fn poll_not_streaming_returns_minus_one() {
        let mut v = Video::new();
        let ctx = vfio::gc573_vfio_ctx_init();
        // No bar0 -> -EINVAL (C: !video->bar0).
        assert_eq!(v.poll(&ctx, 0), -libc::EINVAL);
        // With a bar0 but not streaming -> -1. Use a dummy zeroed page as
        // a stand-in mapping; poll returns before touching it.
        let page = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                4096,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_PRIVATE | libc::MAP_ANONYMOUS,
                -1,
                0,
            )
        };
        assert_ne!(page, libc::MAP_FAILED);
        // SAFETY: fresh anonymous page, wrapped as a Bar0 for the
        // not-streaming early return only; never dereferenced here.
        v.bar0 = unsafe { Bar0::from_raw(page as *mut u8, 4096) };
        assert_eq!(v.poll(&ctx, 0), -1);
        // SAFETY: undo the stand-in mapping. `v` still holds the (now
        // dangling) Bar0 copy, but Video has no Drop impl and the test
        // ends here, so nothing dereferences it.
        unsafe {
            libc::munmap(page, 4096);
        }
    }
}
