/* SPDX-License-Identifier: GPL-2.0-only */
/*
 * gc573_vfio.h — Thin GC573 wrapper over libeverlive-core/everlive_vfio
 */

#ifndef GC573_VFIO_H
#define GC573_VFIO_H

#include "gc573-user-compat.h"
#include "everlive_vfio.h"

#define GC573_VFIO_MAX_DMA_REGIONS	EVERLIVE_VFIO_MAX_DMA_REGIONS
#define GC573_VFIO_BAR0_MAX_SIZE	EVERLIVE_VFIO_BAR0_MAX_SIZE

#define gc573_vfio_dma_region		everlive_vfio_dma_region
#define gc573_vfio_ctx			everlive_vfio_ctx

static inline const struct everlive_vfio_ops *gc573_vfio_ops(void)
{
	static const struct everlive_vfio_ops ops = {
		.log_tag = "GC573-USER",
		.model_slug = "gc573",
		.card_label = "GC573",
		.not_found_msg =
			"No AVerMedia GC573 device (1461:0054/0055) found on PCIe bus!",
		.bind_hint =
			"Has vfio-pci claimed the device? Run /usr/local/libexec/everlive-vfio-bind --card gc573 --bind or everlive-ctl doctor",
		.bar0_mapped_label = "Successfully mapped GC573 BAR0 MMIO",
	};

	return &ops;
}

static inline void gc573_vfio_ctx_init(struct gc573_vfio_ctx *ctx)
{
	everlive_vfio_ctx_init(ctx, gc573_vfio_ops());
}

static inline void gc573_vfio_irq_lock(struct gc573_vfio_ctx *ctx)
{
	everlive_vfio_irq_lock(ctx);
}

static inline void gc573_vfio_irq_unlock(struct gc573_vfio_ctx *ctx)
{
	everlive_vfio_irq_unlock(ctx);
}

static inline int gc573_vfio_init(struct gc573_vfio_ctx *ctx,
				  const char *pci_addr)
{
	return everlive_vfio_init(ctx, pci_addr, gc573_vfio_ops());
}

static inline int gc573_vfio_validate_bar0_size(size_t region_size,
						size_t sysfs_size,
						size_t page_size,
						size_t max_size,
						size_t *out_size)
{
	return everlive_vfio_validate_bar0_size(region_size, sysfs_size,
						page_size, max_size, out_size);
}

static inline int gc573_vfio_resolve(const char *pci_addr, char *bdf,
				     size_t len, int *iommu_group)
{
	return everlive_vfio_resolve(pci_addr, gc573_vfio_ops(), bdf, len,
				     iommu_group);
}

static inline void gc573_vfio_cleanup(struct gc573_vfio_ctx *ctx)
{
	everlive_vfio_cleanup(ctx);
}

static inline void gc573_vfio_prepare_inherit(struct gc573_vfio_ctx *ctx)
{
	everlive_vfio_prepare_inherit(ctx);
}

static inline void gc573_vfio_keep_fds(struct gc573_vfio_ctx *ctx)
{
	everlive_vfio_keep_fds(ctx);
}

static inline void gc573_vfio_release_irq(struct gc573_vfio_ctx *ctx)
{
	everlive_vfio_release_irq(ctx);
}

static inline void gc573_vfio_unmap_bar(struct gc573_vfio_ctx *ctx)
{
	everlive_vfio_unmap_bar(ctx);
}

static inline int gc573_vfio_map_dma(struct gc573_vfio_ctx *ctx, void *vaddr,
				     size_t size, uint64_t iova)
{
	return everlive_vfio_map_dma(ctx, vaddr, size, iova);
}

static inline int gc573_vfio_unmap_dma(struct gc573_vfio_ctx *ctx,
				       uint64_t iova, size_t size)
{
	return everlive_vfio_unmap_dma(ctx, iova, size);
}

static inline int gc573_vfio_setup_msi(struct gc573_vfio_ctx *ctx)
{
	return everlive_vfio_setup_msi(ctx);
}

#endif /* GC573_VFIO_H */
