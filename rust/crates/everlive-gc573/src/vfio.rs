// SPDX-License-Identifier: GPL-2.0-only
//! Thin GC573 wrapper over `everlive_core::vfio`.
//!
//! Port of `tools/opengc573-userd/src/gc573_vfio.h`. The C header is a set
//! of `static inline` forwarders plus one static ops table; the Rust port
//! provides the same ops table and forwarders over [`VfioContext`].

use everlive_core::vfio::{
    resolve, VfioContext, VfioOps, VFIO_BAR0_MAX_SIZE, VFIO_MAX_DMA_REGIONS,
};

pub const GC573_VFIO_MAX_DMA_REGIONS: usize = VFIO_MAX_DMA_REGIONS;
pub const GC573_VFIO_BAR0_MAX_SIZE: u64 = VFIO_BAR0_MAX_SIZE;

/// The GC573 context type (C: `#define gc573_vfio_ctx everlive_vfio_ctx`).
pub type Gc573VfioCtx = VfioContext;

/// Port of `gc573_vfio_ops()`: the static GC573 policy/discovery ops table.
pub fn gc573_vfio_ops() -> VfioOps {
    VfioOps {
        log_tag: Some("GC573-USER".to_string()),
        model_slug: Some("gc573".to_string()),
        card_label: Some("GC573".to_string()),
        not_found_msg: Some(
            "No AVerMedia GC573 device (1461:0054/0055) found on PCIe bus!".to_string(),
        ),
        bind_hint: Some(
            "Has vfio-pci claimed the device? Run /usr/local/libexec/everlive-vfio-bind --card gc573 --bind or everlive-ctl doctor"
                .to_string(),
        ),
        bar0_mapped_label: Some("Successfully mapped GC573 BAR0 MMIO".to_string()),
        ..Default::default()
    }
}

/// Port of `gc573_vfio_ctx_init`: a context pre-loaded with the GC573 ops.
pub fn gc573_vfio_ctx_init() -> Gc573VfioCtx {
    let mut ctx = VfioContext::new();
    ctx.ops = gc573_vfio_ops();
    ctx
}

/// Port of `gc573_vfio_init`.
pub fn gc573_vfio_init(ctx: &mut Gc573VfioCtx, pci_addr: Option<&str>) -> Result<(), i32> {
    ctx.ops = gc573_vfio_ops();
    ctx.init(pci_addr)
}

/// Port of `gc573_vfio_validate_bar0_size` (delegates to core).
pub fn gc573_vfio_validate_bar0_size(
    region_size: usize,
    sysfs_size: usize,
    page_size: usize,
    max_size: usize,
) -> Result<usize, i32> {
    VfioContext::validate_bar0_size(region_size, sysfs_size, page_size, max_size)
}

/// Port of `gc573_vfio_resolve`.
pub fn gc573_vfio_resolve(pci_addr: Option<&str>) -> Result<(String, i32), i32> {
    resolve(pci_addr, &gc573_vfio_ops())
}

/// Port of `gc573_vfio_cleanup`.
pub fn gc573_vfio_cleanup(ctx: &mut Gc573VfioCtx) {
    ctx.cleanup();
}

/// Port of `gc573_vfio_prepare_inherit`.
pub fn gc573_vfio_prepare_inherit(ctx: &mut Gc573VfioCtx) {
    ctx.prepare_inherit();
}

/// Port of `gc573_vfio_keep_fds`.
pub fn gc573_vfio_keep_fds(ctx: &Gc573VfioCtx) {
    ctx.keep_fds();
}

/// Port of `gc573_vfio_release_irq`.
pub fn gc573_vfio_release_irq(ctx: &mut Gc573VfioCtx) {
    ctx.release_irq();
}

/// Port of `gc573_vfio_unmap_bar`.
pub fn gc573_vfio_unmap_bar(ctx: &mut Gc573VfioCtx) {
    ctx.unmap_bar();
}

/// Port of `gc573_vfio_map_dma`.
///
/// # SAFETY
/// Same contract as [`VfioContext::map_dma`].
pub fn gc573_vfio_map_dma(
    ctx: &mut Gc573VfioCtx,
    vaddr: *mut u8,
    size: usize,
    iova: u64,
) -> Result<(), i32> {
    ctx.map_dma(vaddr, size, iova)
}

/// Port of `gc573_vfio_unmap_dma`.
pub fn gc573_vfio_unmap_dma(ctx: &mut Gc573VfioCtx, iova: u64, size: usize) -> Result<(), i32> {
    ctx.unmap_dma(iova, size)
}

/// Port of `gc573_vfio_setup_msi`.
pub fn gc573_vfio_setup_msi(ctx: &mut Gc573VfioCtx) -> Result<(), i32> {
    ctx.setup_msi()
}

/// Port of `gc573_vfio_irq_lock` (C: `pthread_mutex_lock(&ctx->irq_lock)`
/// via everlive_vfio_irq_lock). Returns the mutex guard; dropping it
/// unlocks, which is the Rust equivalent of `gc573_vfio_irq_unlock`.
/// Poisoning is recovered like the C code, which has no poison concept.
pub fn gc573_vfio_irq_lock(ctx: &Gc573VfioCtx) -> std::sync::MutexGuard<'_, ()> {
    ctx.irq_lock.lock().unwrap_or_else(|e| e.into_inner())
}
