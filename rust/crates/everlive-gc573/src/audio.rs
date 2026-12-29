// SPDX-License-Identifier: GPL-2.0-only
//! Userspace VFIO HDMI audio DMA for the GC573.
//!
//! Faithful port of `tools/opengc573-userd/src/gc573_user_audio.c`
//! (exp/native-framegen), mirroring the ping-pong buffer layout of
//! open_gc573/gc573-dma.c. The IT6805 feeds L-PCM into the FPGA audio
//! engine, which writes completed 20 ms periods into one of two host
//! buffers and raises `GC573_DMA_IRQ_AUDIO_COMPLETE`. This module only
//! captures those periods; SDL playback is handled by the streamer.
//!
//! Differences from C, all semantics-preserving:
//! - The C struct holds `struct gc573_vfio_ctx *vfio` and `void *bar0`;
//!   the Rust methods take `ctx: &Gc573VfioCtx` as a parameter and store
//!   `bar0: Option<Bar0>`, which models the C null checks on `bar0`.
//! - C null checks on `audio`/`vfio`/`data`/`bytes` are structurally
//!   impossible in Rust (references); only the `bar0`/`mapped` state
//!   checks remain.
//! - `poll` keeps the C out-parameter contract (`data`/`bytes`) because
//!   the streamer consumes it that way (`audio_drain_dma`).
//! - Register offsets that the C file #defines locally but that are
//!   shared with the video engine (`GC573_DMA_INTERRUPT_STATUS`,
//!   `GC573_DMA_INTERRUPT_ENABLE`, `GC573_DMA_RESET`,
//!   `GC573_DMA_IRQ_AUDIO_COMPLETE`) come from [`fpga`] (identical
//!   values); the audio-specific offsets stay local like in C.

use std::sync::atomic::Ordering;

use everlive_core::compat::{bit, msleep, usleep_range};
use everlive_core::Bar0;

use crate::fpga;
use crate::vfio::{self, Gc573VfioCtx};

/// `GC573_USER_AUDIO_BUFFER_COUNT`.
pub const BUFFER_COUNT: u32 = 2;
/// `GC573_USER_AUDIO_BUFFER_CAPACITY` (same as GC555_AUDIO_BUFFER_CAPACITY
/// in the kernel driver).
pub const BUFFER_CAPACITY: u32 = 0xc000;
/// `GC573_USER_AUDIO_MAP_SIZE`.
pub const MAP_SIZE: usize = (BUFFER_COUNT * BUFFER_CAPACITY) as usize;
/// `GC573_USER_AUDIO_IOVA`.
pub const IOVA: u64 = 0x3000_0000;

// Audio-engine register offsets local to gc573_user_audio.c.
const DMA_AUDIO_STREAM_CONTROL: usize = 0x00008;
const DMA_AUDIO_CHANNEL_STATUS: usize = 0x00014;
const DMA_AUDIO_FORMAT: usize = 0x0200;
const DMA_AUDIO_BUFFER_DWORDS: usize = 0x0204;
const DMA_AUDIO_BUFFER0_LOW: usize = 0x0208;
const DMA_AUDIO_BUFFER0_HIGH: usize = 0x020c;
const DMA_AUDIO_BUFFER1_LOW: usize = 0x0210;
const DMA_AUDIO_BUFFER1_HIGH: usize = 0x0214;
const DMA_AUDIO_BUFFER_CONTROL: usize = 0x0218;
const DMA_AUDIO_RATE: usize = 0x021c;
const DMA_AUDIO_MAP0: usize = 0x02b4;
const DMA_AUDIO_MAP1: usize = 0x02b8;
const DMA_AUDIO_MAP2: usize = 0x02bc;
const DMA_AUDIO_MAP3: usize = 0x02c0;
const BRIDGE_AUDIO_DIVISOR: usize = 0x010a0;

const DMA_AUDIO_ENGINE_RESET: u32 = bit(8) as u32;
const DMA_AUDIO_STREAM_ENABLE: u32 = bit(1) as u32;

const AUDIO_CLOCK_HZ: u32 = 100_000_000;
const AUDIO_RATE_STEP_HZ: u32 = 100;
const AUDIO_RATE_ATTEMPTS: u32 = 5;
const AUDIO_PERIOD_UNITS: u32 = 2;

/// Port of `struct gc573_user_audio`. The C `vfio` pointer is passed to
/// each method as `ctx` instead (see module docs); `bar0` is an Option
/// modeling the C null checks. `Default` mirrors the post-`init` state
/// (C: memset to zero, then `last_buffer = -1`).
pub struct Audio {
    pub bar0: Option<Bar0>,
    /// Ping-pong mapping; null when unmapped (C: `void *vaddr`).
    pub vaddr: *mut u8,
    pub map_size: usize,
    pub iova: u64,
    pub mapped: bool,

    pub rate_hz: u32,
    pub channels: u32,
    pub dma_channels: u32,
    pub sample_bits: u32,
    pub sample_bytes: u32,
    pub buffer_bytes: u32,
    pub frames_per_block: u32,

    pub last_buffer: i32,
    pub blocks: u64,
    pub streaming: bool,
}

// SAFETY: `Audio` owns the raw pointer to its own mmap'd ping-pong page;
// that mapping stays alive until `cleanup` (which takes `&mut self`), and
// every method takes `&mut self`. The C streamer serializes all
// `gc573_user_audio_*` calls with its `as->lock` mutex (the audio worker
// thread and the render loop never race); the Rust streamer port must
// keep the same discipline.
unsafe impl Send for Audio {}

impl Default for Audio {
    fn default() -> Self {
        Audio {
            bar0: None,
            vaddr: std::ptr::null_mut(),
            map_size: 0,
            iova: 0,
            mapped: false,
            rate_hz: 0,
            channels: 0,
            dma_channels: 0,
            sample_bits: 0,
            sample_bytes: 0,
            buffer_bytes: 0,
            frames_per_block: 0,
            last_buffer: -1,
            blocks: 0,
            streaming: false,
        }
    }
}

/// Port of `gc573_user_audio_read_rate`: measure the FPGA audio sample
/// rate from the bridge divisor, rounded to the nearest 100 Hz.
fn read_rate(bar0: Bar0, rate_hz: &mut u32) -> i32 {
    for _ in 0..AUDIO_RATE_ATTEMPTS {
        let divisor = bar0.readl(BRIDGE_AUDIO_DIVISOR);
        if divisor == 0 {
            continue;
        }

        let measured = AUDIO_CLOCK_HZ / divisor;
        let rounded =
            ((measured + AUDIO_RATE_STEP_HZ / 2) / AUDIO_RATE_STEP_HZ) * AUDIO_RATE_STEP_HZ;
        match rounded {
            32000 | 44100 | 48000 | 96000 | 192000 => {
                *rate_hz = rounded;
                return 0;
            }
            _ => {}
        }
    }

    -libc::EAGAIN
}

/// Port of `gc573_user_audio_format_valid`.
#[doc(hidden)] // exposed for differential test harnesses
pub fn format_valid(rate_hz: u32, channels: u32, sample_bits: u32) -> bool {
    let rate_valid = rate_hz == 32000 || rate_hz == 44100 || rate_hz == 48000;
    let channels_valid = channels == 2 || channels == 6 || channels == 8;

    rate_valid && channels_valid && (sample_bits == 16 || sample_bits == 24)
}

/// Port of `gc573_user_audio_clear_interrupt`. Callers hold a valid
/// `bar0` (C dereferences `audio->bar0` unconditionally here too).
fn clear_interrupt(bar0: Bar0, ctx: &Gc573VfioCtx) {
    let _guard = vfio::gc573_vfio_irq_lock(ctx);
    let pending = bar0.readl(fpga::DMA_INTERRUPT_STATUS);
    if (pending & fpga::DMA_IRQ_AUDIO_COMPLETE) != 0 {
        bar0.writel(fpga::DMA_INTERRUPT_STATUS, fpga::DMA_IRQ_AUDIO_COMPLETE);
    }
}

impl Audio {
    pub fn new() -> Self {
        Self::default()
    }

    /// Port of `gc573_user_audio_init`: allocate and map the two audio
    /// ping-pong buffers. The engine is left stopped; call [`Audio::start`]
    /// once the IT6805 reports a valid audio format.
    pub fn init(&mut self, ctx: &mut Gc573VfioCtx, bar0: Bar0) -> Result<(), i32> {
        // C: `if (!audio || !vfio || !bar0) return -EINVAL;` — references
        // make the null cases unrepresentable in Rust.
        *self = Audio::default();
        self.bar0 = Some(bar0);
        self.map_size = MAP_SIZE;
        self.iova = IOVA;

        // SAFETY: mmap with a null hint and no fd; the returned pointer is
        // checked for MAP_FAILED before use. The mapping is owned by this
        // Audio and freed in `cleanup`.
        let vaddr = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                MAP_SIZE,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_PRIVATE | libc::MAP_ANONYMOUS | libc::MAP_POPULATE,
                -1,
                0,
            )
        };
        if vaddr == libc::MAP_FAILED {
            self.vaddr = std::ptr::null_mut();
            return Err(-std::io::Error::last_os_error()
                .raw_os_error()
                .unwrap_or(libc::EIO));
        }
        self.vaddr = vaddr as *mut u8;

        // SAFETY: `vaddr` is a fresh writable mapping of MAP_SIZE bytes;
        // the memset covers exactly that range.
        unsafe {
            std::ptr::write_bytes(vaddr, 0, MAP_SIZE);
        }

        // SAFETY: `vaddr` is a live writable mapping of MAP_SIZE bytes
        // owned by this Audio; the IOMMU mapping is torn down in `cleanup`
        // before the pages are munmap'd.
        if let Err(e) = vfio::gc573_vfio_map_dma(ctx, vaddr as *mut u8, MAP_SIZE, IOVA) {
            // SAFETY: live mapping created above; the IOMMU mapping failed
            // so there is nothing to unmap on the VFIO side.
            unsafe {
                libc::munmap(vaddr, MAP_SIZE);
            }
            self.vaddr = std::ptr::null_mut();
            return Err(e);
        }
        self.mapped = true;

        pr_info!(
            "Audio DMA: {} x {} KB ping-pong buffers mapped at IOVA 0x{:x}",
            BUFFER_COUNT,
            BUFFER_CAPACITY / 1024,
            self.iova
        );
        Ok(())
    }

    /// Port of `gc573_user_audio_start`: program the FPGA audio engine and
    /// start capture. Programs the same registers and ordering as
    /// gc555_dma_start_audio(): two 20 ms periods, two fixed buffers, map
    /// slots 0..3, audio completion IRQ enable, then stream enable.
    pub fn start(
        &mut self,
        ctx: &Gc573VfioCtx,
        rate_hz: u32,
        channels: u32,
        sample_bits: u32,
    ) -> Result<(), i32> {
        let bar0 = match self.bar0 {
            Some(b) => b,
            None => return Err(-libc::EINVAL),
        };
        if !self.mapped {
            return Err(-libc::EINVAL);
        }
        if !format_valid(rate_hz, channels, sample_bits) {
            return Err(-libc::EINVAL);
        }
        if self.streaming {
            return Err(-libc::EBUSY);
        }

        /*
         * 5.1 uses the eight FPGA slots just like the kernel driver, so the
         * DMA layout stays identical for 2.0, 5.1 and 7.1. Slots 0..5 carry
         * FL/FR/FC/LFE/SL/SR; slots 6/7 add the rear pair in 7.1 mode.
         */
        let dma_channels = if channels == 6 { 8 } else { channels };
        let sample_bytes = sample_bits / 8;
        let buffer_bytes = rate_hz / 100 * AUDIO_PERIOD_UNITS * dma_channels * sample_bytes;
        if buffer_bytes == 0 || (buffer_bytes & 3) != 0 || buffer_bytes > BUFFER_CAPACITY {
            return Err(-libc::EINVAL);
        }

        let mut observed_rate: u32 = 0;
        let ret = read_rate(bar0, &mut observed_rate);
        if ret == 0 && observed_rate != rate_hz {
            pr_warn!(
                "Audio DMA: observed FPGA rate {} Hz differs from requested {} Hz",
                observed_rate,
                rate_hz
            );
        }

        // Same quiesce order as the kernel before (re)programming.
        let control = bar0.readl(DMA_AUDIO_STREAM_CONTROL);
        bar0.writel(DMA_AUDIO_STREAM_CONTROL, control & !DMA_AUDIO_STREAM_ENABLE);
        {
            let _guard = vfio::gc573_vfio_irq_lock(ctx);
            let enable = bar0.readl(fpga::DMA_INTERRUPT_ENABLE);
            bar0.writel(
                fpga::DMA_INTERRUPT_ENABLE,
                enable & !fpga::DMA_IRQ_AUDIO_COMPLETE,
            );
        }
        clear_interrupt(bar0, ctx);

        // SAFETY: `self.vaddr` is the live MAP_SIZE mapping owned by this
        // Audio (`mapped` was checked above); the memset covers exactly
        // `self.map_size` bytes.
        unsafe {
            std::ptr::write_bytes(self.vaddr, 0, self.map_size);
        }

        bar0.writel(
            DMA_AUDIO_FORMAT,
            (if dma_channels == 8 { 2 } else { 0 }) | (if sample_bits == 24 { 1 } else { 0 }),
        );
        bar0.writel(DMA_AUDIO_MAP0, 0);
        bar0.writel(DMA_AUDIO_MAP1, 1);
        bar0.writel(DMA_AUDIO_MAP2, 2);
        bar0.writel(DMA_AUDIO_MAP3, 3);
        bar0.writel(DMA_AUDIO_BUFFER_DWORDS, buffer_bytes / 4);
        bar0.writel(DMA_AUDIO_RATE, rate_hz / 100 * AUDIO_PERIOD_UNITS);
        bar0.writel(DMA_AUDIO_BUFFER0_LOW, self.iova as u32);
        bar0.writel(DMA_AUDIO_BUFFER0_HIGH, (self.iova >> 32) as u32);
        bar0.writel(
            DMA_AUDIO_BUFFER1_LOW,
            (self.iova + BUFFER_CAPACITY as u64) as u32,
        );
        bar0.writel(
            DMA_AUDIO_BUFFER1_HIGH,
            ((self.iova + BUFFER_CAPACITY as u64) >> 32) as u32,
        );
        bar0.writel(DMA_AUDIO_BUFFER_CONTROL, 0);

        // Publish buffer contents before enabling the engine
        // (C: __sync_synchronize(), a full memory barrier).
        std::sync::atomic::fence(Ordering::SeqCst);

        {
            let _guard = vfio::gc573_vfio_irq_lock(ctx);
            let pending = bar0.readl(fpga::DMA_INTERRUPT_ENABLE);
            bar0.writel(
                fpga::DMA_INTERRUPT_ENABLE,
                pending | fpga::DMA_IRQ_AUDIO_COMPLETE,
            );
        }

        /*
         * The kernel keeps the completion IRQ armed for 100 ms before it
         * releases the stream. Keep the same guard time.
         */
        msleep(100);

        self.rate_hz = rate_hz;
        self.channels = channels;
        self.dma_channels = dma_channels;
        self.sample_bits = sample_bits;
        self.sample_bytes = sample_bytes;
        self.buffer_bytes = buffer_bytes;
        self.frames_per_block = buffer_bytes / (dma_channels * sample_bytes);
        self.last_buffer = -1;
        self.blocks = 0;
        self.streaming = true;

        let control = bar0.readl(DMA_AUDIO_STREAM_CONTROL);
        bar0.writel(DMA_AUDIO_STREAM_CONTROL, control | DMA_AUDIO_STREAM_ENABLE);

        pr_info!(
            "Audio DMA: started {} Hz, {} ch ({} DMA slots), {}-bit, {} bytes/period",
            rate_hz,
            channels,
            dma_channels,
            sample_bits,
            buffer_bytes
        );
        Ok(())
    }

    /// Port of `gc573_user_audio_poll`: drain one completed audio period.
    ///
    /// Returns 1 when a block was completed (with `data`/`bytes` set), 0
    /// when no new block is available, and a negative errno on invalid
    /// arguments. The returned memory is owned by the audio context and
    /// remains valid until the next start/cleanup.
    pub fn poll(&mut self, ctx: &Gc573VfioCtx, data: &mut *const u8, bytes: &mut usize) -> i32 {
        let bar0 = match self.bar0 {
            Some(b) => b,
            None => return -libc::EINVAL,
        };
        if !self.streaming {
            return 0;
        }

        let status;
        let channel_status;
        {
            let _guard = vfio::gc573_vfio_irq_lock(ctx);
            status = bar0.readl(fpga::DMA_INTERRUPT_STATUS);
            channel_status = bar0.readl(DMA_AUDIO_CHANNEL_STATUS);

            if (status & fpga::DMA_IRQ_AUDIO_COMPLETE) != 0 {
                bar0.writel(fpga::DMA_INTERRUPT_STATUS, fpga::DMA_IRQ_AUDIO_COMPLETE);
            }
        }

        /*
         * The audio and video completions share one status register. The
         * IRQ lock keeps the read/acknowledge pairs from interleaving, and
         * the video path masks BIT(5) out of its acknowledge, so a fresh
         * audio interrupt is always visible here. The channel-status buffer
         * number still identifies the completed period; ignore a repeated
         * value unless a fresh audio IRQ was observed.
         */
        let code = channel_status & 0x3;
        if !(1..=BUFFER_COUNT).contains(&code) {
            return 0;
        }
        let index = code as i32 - 1;
        if index == self.last_buffer {
            return 0;
        }

        std::sync::atomic::fence(Ordering::SeqCst);

        self.last_buffer = index;
        self.blocks += 1;
        // SAFETY: `streaming` implies `mapped` (start requires it and stop
        // clears streaming before cleanup unmaps), so `self.vaddr` is a
        // live mapping of MAP_SIZE bytes; `index` is in 0..BUFFER_COUNT and
        // BUFFER_COUNT * BUFFER_CAPACITY == MAP_SIZE, so the computed
        // pointer stays inside the mapping.
        *data = unsafe { self.vaddr.add(index as usize * BUFFER_CAPACITY as usize) };
        *bytes = self.buffer_bytes as usize;
        1
    }

    /// Port of `gc573_user_audio_stop`: quiesce the audio engine and reset
    /// it. Mirrors gc555_dma_quiesce_audio_locked().
    pub fn stop(&mut self, ctx: &Gc573VfioCtx) {
        let bar0 = match self.bar0 {
            Some(b) => b,
            None => return,
        };
        // C: `uint32_t status = 0;` — the initializer is never read (the
        // loop always assigns before reading), so Rust uses deferred init.
        let mut status: u32;
        let mut reset_seen = false;

        self.streaming = false;

        let control = bar0.readl(DMA_AUDIO_STREAM_CONTROL);
        bar0.writel(DMA_AUDIO_STREAM_CONTROL, control & !DMA_AUDIO_STREAM_ENABLE);
        {
            let _guard = vfio::gc573_vfio_irq_lock(ctx);
            let enable = bar0.readl(fpga::DMA_INTERRUPT_ENABLE);
            bar0.writel(
                fpga::DMA_INTERRUPT_ENABLE,
                enable & !fpga::DMA_IRQ_AUDIO_COMPLETE,
            );
        }
        clear_interrupt(bar0, ctx);

        // Mirror gc555_dma_quiesce_audio_locked(): reset the audio engine.
        bar0.writel(fpga::DMA_RESET, DMA_AUDIO_ENGINE_RESET);
        for _ in 0..11 {
            usleep_range(1000, 2000);
            status = bar0.readl(fpga::DMA_RESET);
            if (status & DMA_AUDIO_ENGINE_RESET) != 0 {
                reset_seen = true;
                break;
            }
        }
        msleep(30);
        if !reset_seen {
            pr_debug!("Audio DMA: reset bit not observed, status 0x{:08x}", status);
        }

        self.last_buffer = -1;
    }

    /// Port of `gc573_user_audio_cleanup`: stop the engine and unmap its
    /// buffers.
    pub fn cleanup(&mut self, ctx: &mut Gc573VfioCtx) {
        self.stop(ctx);
        if !self.vaddr.is_null() {
            if self.mapped {
                let _ = vfio::gc573_vfio_unmap_dma(ctx, self.iova, self.map_size);
            }
            // SAFETY: `self.vaddr` is the live mapping created in `init`;
            // the IOMMU mapping was removed above (when mapped) and the
            // pointer is nulled afterwards so this runs at most once.
            unsafe {
                libc::munmap(self.vaddr as *mut libc::c_void, self.map_size);
            }
            self.vaddr = std::ptr::null_mut();
            self.mapped = false;
        }
    }
}

// ---------------------------------------------------------------------------
// Tests (format validation, rate rounding and register programming against
// fake mmap'd pages; no hardware)
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    /// Fake BAR0: an anonymous mapping large enough to cover the highest
    /// register offset used by this module (BRIDGE_AUDIO_DIVISOR 0x10a0).
    struct FakeBar0 {
        ptr: *mut u8,
        len: usize,
    }

    impl FakeBar0 {
        fn new() -> Self {
            // SAFETY: anonymous mmap with no fd; checked for MAP_FAILED.
            let ptr = unsafe {
                libc::mmap(
                    std::ptr::null_mut(),
                    0x11000,
                    libc::PROT_READ | libc::PROT_WRITE,
                    libc::MAP_PRIVATE | libc::MAP_ANONYMOUS,
                    -1,
                    0,
                )
            };
            assert_ne!(ptr, libc::MAP_FAILED);
            FakeBar0 {
                ptr: ptr as *mut u8,
                len: 0x11000,
            }
        }

        fn bar0(&self) -> Bar0 {
            // SAFETY: the mapping is live for the lifetime of the test and
            // `len` covers every offset this module touches.
            unsafe { Bar0::from_raw(self.ptr, self.len) }.expect("fake BAR0")
        }

        fn write_reg(&self, offset: usize, value: u32) {
            // SAFETY: `offset` is within the mapping (callers use the
            // module's register constants, all < 0x11000).
            unsafe {
                std::ptr::write_volatile(self.ptr.add(offset) as *mut u32, value);
            }
        }

        fn read_reg(&self, offset: usize) -> u32 {
            // SAFETY: same contract as write_reg.
            unsafe { std::ptr::read_volatile(self.ptr.add(offset) as *const u32) }
        }
    }

    impl Drop for FakeBar0 {
        fn drop(&mut self) {
            // SAFETY: the mapping was created in `new` and is freed here
            // exactly once.
            unsafe {
                libc::munmap(self.ptr as *mut libc::c_void, self.len);
            }
        }
    }

    #[test]
    fn format_valid_matrix() {
        // Valid combinations.
        for rate in [32000u32, 44100, 48000] {
            for channels in [2u32, 6, 8] {
                for bits in [16u32, 24] {
                    assert!(format_valid(rate, channels, bits));
                }
            }
        }
        // Invalid rates (96000/192000 are measurable but not startable).
        assert!(!format_valid(96000, 2, 16));
        assert!(!format_valid(192000, 2, 16));
        assert!(!format_valid(0, 2, 16));
        assert!(!format_valid(47999, 2, 16));
        // Invalid channel counts.
        assert!(!format_valid(48000, 0, 16));
        assert!(!format_valid(48000, 4, 16));
        assert!(!format_valid(48000, 7, 16));
        // Invalid container widths.
        assert!(!format_valid(48000, 2, 8));
        assert!(!format_valid(48000, 2, 20));
        assert!(!format_valid(48000, 2, 32));
    }

    #[test]
    fn read_rate_rounding() {
        let fake = FakeBar0::new();
        let bar0 = fake.bar0();
        let mut rate: u32 = 0;

        // Divisor 0: every attempt skips, -EAGAIN.
        assert_eq!(read_rate(bar0, &mut rate), -libc::EAGAIN);

        // 100 MHz / 3125 = 32000 exactly.
        fake.write_reg(BRIDGE_AUDIO_DIVISOR, 3125);
        assert_eq!(read_rate(bar0, &mut rate), 0);
        assert_eq!(rate, 32000);

        // 100 MHz / 2268 = 44092 -> rounds to 44100.
        fake.write_reg(BRIDGE_AUDIO_DIVISOR, 2268);
        assert_eq!(read_rate(bar0, &mut rate), 0);
        assert_eq!(rate, 44100);

        // 100 MHz / 2083 = 48007 -> rounds to 48000.
        fake.write_reg(BRIDGE_AUDIO_DIVISOR, 2083);
        assert_eq!(read_rate(bar0, &mut rate), 0);
        assert_eq!(rate, 48000);

        // 100 MHz / 1042 = 95969 -> rounds to 96000 (measurable).
        fake.write_reg(BRIDGE_AUDIO_DIVISOR, 1042);
        assert_eq!(read_rate(bar0, &mut rate), 0);
        assert_eq!(rate, 96000);

        // 100 MHz / 1000000 = 100 -> rounds to 100, not a known rate.
        fake.write_reg(BRIDGE_AUDIO_DIVISOR, 1_000_000);
        assert_eq!(read_rate(bar0, &mut rate), -libc::EAGAIN);
    }

    /// Build an Audio over fake pages, mirroring the post-init state.
    fn fake_audio(fake: &FakeBar0) -> (Audio, *mut u8) {
        // SAFETY: anonymous mmap of MAP_SIZE bytes; checked for MAP_FAILED.
        let vaddr = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                MAP_SIZE,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_PRIVATE | libc::MAP_ANONYMOUS,
                -1,
                0,
            )
        };
        assert_ne!(vaddr, libc::MAP_FAILED);
        let mut audio = Audio::new();
        audio.bar0 = Some(fake.bar0());
        audio.vaddr = vaddr as *mut u8;
        audio.map_size = MAP_SIZE;
        audio.iova = IOVA;
        audio.mapped = true;
        (audio, vaddr as *mut u8)
    }

    // SAFETY: freed exactly once at the end of each test that uses it.
    unsafe fn free_fake(vaddr: *mut u8) {
        unsafe {
            libc::munmap(vaddr as *mut libc::c_void, MAP_SIZE);
        }
    }

    #[test]
    fn start_programs_registers_and_fields() {
        let fake = FakeBar0::new();
        let (mut audio, vaddr) = fake_audio(&fake);
        let ctx = vfio::gc573_vfio_ctx_init();

        // 48 kHz stereo 16-bit: 480 * 2 * 2 * 2 = 3840 bytes/period.
        assert_eq!(audio.start(&ctx, 48000, 2, 16), Ok(()));
        assert!(audio.streaming);
        assert_eq!(audio.rate_hz, 48000);
        assert_eq!(audio.channels, 2);
        assert_eq!(audio.dma_channels, 2);
        assert_eq!(audio.sample_bits, 16);
        assert_eq!(audio.sample_bytes, 2);
        assert_eq!(audio.buffer_bytes, 3840);
        assert_eq!(audio.frames_per_block, 3840 / (2 * 2));
        assert_eq!(audio.last_buffer, -1);
        assert_eq!(audio.blocks, 0);

        // Register programming (C ordering and values).
        assert_eq!(fake.read_reg(DMA_AUDIO_FORMAT), 0); // 2 slots, 16-bit
        assert_eq!(fake.read_reg(DMA_AUDIO_MAP0), 0);
        assert_eq!(fake.read_reg(DMA_AUDIO_MAP1), 1);
        assert_eq!(fake.read_reg(DMA_AUDIO_MAP2), 2);
        assert_eq!(fake.read_reg(DMA_AUDIO_MAP3), 3);
        assert_eq!(fake.read_reg(DMA_AUDIO_BUFFER_DWORDS), 3840 / 4);
        assert_eq!(fake.read_reg(DMA_AUDIO_RATE), 48000 / 100 * 2);
        assert_eq!(fake.read_reg(DMA_AUDIO_BUFFER0_LOW), IOVA as u32);
        assert_eq!(fake.read_reg(DMA_AUDIO_BUFFER0_HIGH), (IOVA >> 32) as u32);
        assert_eq!(
            fake.read_reg(DMA_AUDIO_BUFFER1_LOW),
            (IOVA + BUFFER_CAPACITY as u64) as u32
        );
        assert_eq!(
            fake.read_reg(DMA_AUDIO_BUFFER1_HIGH),
            ((IOVA + BUFFER_CAPACITY as u64) >> 32) as u32
        );
        assert_eq!(fake.read_reg(DMA_AUDIO_BUFFER_CONTROL), 0);
        // Stream enabled and audio completion IRQ armed.
        assert_ne!(
            fake.read_reg(DMA_AUDIO_STREAM_CONTROL) & DMA_AUDIO_STREAM_ENABLE,
            0
        );
        assert_ne!(
            fake.read_reg(fpga::DMA_INTERRUPT_ENABLE) & fpga::DMA_IRQ_AUDIO_COMPLETE,
            0
        );

        // Already streaming: -EBUSY.
        assert_eq!(audio.start(&ctx, 48000, 2, 16), Err(-libc::EBUSY));

        // Stop quiesces: stream enable and IRQ enable cleared, engine reset.
        audio.stop(&ctx);
        assert!(!audio.streaming);
        assert_eq!(audio.last_buffer, -1);
        assert_eq!(
            fake.read_reg(DMA_AUDIO_STREAM_CONTROL) & DMA_AUDIO_STREAM_ENABLE,
            0
        );
        assert_eq!(
            fake.read_reg(fpga::DMA_INTERRUPT_ENABLE) & fpga::DMA_IRQ_AUDIO_COMPLETE,
            0
        );
        // The fake page reads the reset bit back (we wrote it), so the
        // reset wait observes it on the first attempt.
        assert_ne!(fake.read_reg(fpga::DMA_RESET) & DMA_AUDIO_ENGINE_RESET, 0);

        // SAFETY: vaddr was mapped in fake_audio and is freed here once.
        unsafe {
            free_fake(vaddr);
        }
    }

    #[test]
    fn start_51_uses_eight_dma_slots() {
        let fake = FakeBar0::new();
        let (mut audio, vaddr) = fake_audio(&fake);
        let ctx = vfio::gc573_vfio_ctx_init();

        // 48 kHz 5.1 24-bit: dma_channels 8, 480 * 2 * 8 * 3 = 23040 bytes.
        assert_eq!(audio.start(&ctx, 48000, 6, 24), Ok(()));
        assert_eq!(audio.dma_channels, 8);
        assert_eq!(audio.sample_bytes, 3);
        assert_eq!(audio.buffer_bytes, 23040);
        assert_eq!(audio.frames_per_block, 23040 / (8 * 3));
        // FORMAT: bit1 = 8 slots, bit0 = 24-bit container.
        assert_eq!(fake.read_reg(DMA_AUDIO_FORMAT), 2 | 1);

        // SAFETY: vaddr was mapped in fake_audio and is freed here once.
        unsafe {
            free_fake(vaddr);
        }
    }

    #[test]
    fn start_validation_errors() {
        let fake = FakeBar0::new();
        let (mut audio, vaddr) = fake_audio(&fake);
        let ctx = vfio::gc573_vfio_ctx_init();

        // Invalid format combinations return -EINVAL before any MMIO.
        assert_eq!(audio.start(&ctx, 96000, 2, 16), Err(-libc::EINVAL));
        assert_eq!(audio.start(&ctx, 48000, 4, 16), Err(-libc::EINVAL));
        assert_eq!(audio.start(&ctx, 48000, 2, 20), Err(-libc::EINVAL));
        assert!(!audio.streaming);

        // Not mapped: -EINVAL.
        let mut unmapped = Audio::new();
        unmapped.bar0 = Some(fake.bar0());
        assert_eq!(unmapped.start(&ctx, 48000, 2, 16), Err(-libc::EINVAL));

        // No bar0: -EINVAL.
        let mut nobar = Audio::new();
        nobar.mapped = true;
        assert_eq!(nobar.start(&ctx, 48000, 2, 16), Err(-libc::EINVAL));

        // SAFETY: vaddr was mapped in fake_audio and is freed here once.
        unsafe {
            free_fake(vaddr);
        }
    }

    #[test]
    fn poll_state_machine() {
        let fake = FakeBar0::new();
        let (mut audio, vaddr) = fake_audio(&fake);
        let ctx = vfio::gc573_vfio_ctx_init();
        let mut data: *const u8 = std::ptr::null();
        let mut bytes: usize = 0;

        // Not streaming: 0 (after the bar0 check).
        assert_eq!(audio.poll(&ctx, &mut data, &mut bytes), 0);

        // No bar0: -EINVAL.
        let mut nobar = Audio::new();
        assert_eq!(nobar.poll(&ctx, &mut data, &mut bytes), -libc::EINVAL);

        // Start streaming on the fake engine (divisor 0 -> no rate warn).
        assert_eq!(audio.start(&ctx, 48000, 2, 16), Ok(()));

        // No completion pending: channel status code 0 -> 0.
        assert_eq!(audio.poll(&ctx, &mut data, &mut bytes), 0);
        assert_eq!(audio.blocks, 0);

        // Fresh audio IRQ with buffer code 1 -> block 0.
        fake.write_reg(fpga::DMA_INTERRUPT_STATUS, fpga::DMA_IRQ_AUDIO_COMPLETE);
        fake.write_reg(DMA_AUDIO_CHANNEL_STATUS, 1);
        assert_eq!(audio.poll(&ctx, &mut data, &mut bytes), 1);
        assert_eq!(data, vaddr as *const u8);
        assert_eq!(bytes, 3840);
        assert_eq!(audio.last_buffer, 0);
        assert_eq!(audio.blocks, 1);
        // The IRQ was acknowledged (write-one-to-clear on the fake page:
        // the written value is what reads back).
        assert_eq!(
            fake.read_reg(fpga::DMA_INTERRUPT_STATUS),
            fpga::DMA_IRQ_AUDIO_COMPLETE
        );

        // Repeated buffer code without a fresh completion: ignored.
        fake.write_reg(fpga::DMA_INTERRUPT_STATUS, 0);
        assert_eq!(audio.poll(&ctx, &mut data, &mut bytes), 0);
        assert_eq!(audio.blocks, 1);

        // Buffer code 2 -> block 1 at vaddr + BUFFER_CAPACITY.
        fake.write_reg(fpga::DMA_INTERRUPT_STATUS, fpga::DMA_IRQ_AUDIO_COMPLETE);
        fake.write_reg(DMA_AUDIO_CHANNEL_STATUS, 2);
        assert_eq!(audio.poll(&ctx, &mut data, &mut bytes), 1);
        assert_eq!(data, unsafe { vaddr.add(BUFFER_CAPACITY as usize) }
            as *const u8);
        assert_eq!(audio.last_buffer, 1);
        assert_eq!(audio.blocks, 2);

        // Out-of-range codes 0 and 3: ignored.
        fake.write_reg(DMA_AUDIO_CHANNEL_STATUS, 0);
        assert_eq!(audio.poll(&ctx, &mut data, &mut bytes), 0);
        fake.write_reg(DMA_AUDIO_CHANNEL_STATUS, 3);
        assert_eq!(audio.poll(&ctx, &mut data, &mut bytes), 0);
        assert_eq!(audio.blocks, 2);

        // Ping-pong back to buffer 0 is a fresh block again.
        fake.write_reg(DMA_AUDIO_CHANNEL_STATUS, 1);
        assert_eq!(audio.poll(&ctx, &mut data, &mut bytes), 1);
        assert_eq!(audio.blocks, 3);

        // Stop resets last_buffer so the same code is accepted again.
        audio.stop(&ctx);
        assert_eq!(audio.last_buffer, -1);
        assert_eq!(audio.poll(&ctx, &mut data, &mut bytes), 0); // not streaming

        // SAFETY: vaddr was mapped in fake_audio and is freed here once.
        unsafe {
            free_fake(vaddr);
        }
    }

    #[test]
    fn cleanup_unmaps_and_nulls() {
        let fake = FakeBar0::new();
        let (mut audio, vaddr) = fake_audio(&fake);
        let mut ctx = vfio::gc573_vfio_ctx_init();

        // mapped=true would call unmap_dma on a ctx without a container;
        // use mapped=false so cleanup only munmaps (the VFIO unmap path is
        // covered by the hardware smoke).
        audio.mapped = false;
        audio.cleanup(&mut ctx);
        assert!(audio.vaddr.is_null());
        assert!(!audio.mapped);
        assert!(!audio.streaming);

        // Cleanup on a fresh Audio is a no-op.
        let mut fresh = Audio::new();
        fresh.cleanup(&mut ctx);

        // SAFETY: vaddr was already munmap'd by cleanup above; nothing left
        // to free.
        let _ = vaddr;
    }
}
