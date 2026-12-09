/* SPDX-License-Identifier: GPL-2.0-only */
/*
 * everlive_vfio.h — Shared VFIO-PCI hardware abstraction layer
 *
 * Unifies VFIO container/group/device setup, sysfs BAR0 size validation and
 * MMIO mapping, IOMMU DMA region tracking/teardown, MSI/INTx eventfd IRQ
 * wiring, and fd inheritance across all EverLive PCIe capture engines.
 */

#ifndef EVERLIVE_VFIO_H
#define EVERLIVE_VFIO_H


#include "everlive_export.h"
#include <linux/vfio.h>
#include <pthread.h>
#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

#define EVERLIVE_VFIO_MAX_DMA_REGIONS	64

/* Upper bound for a capture-card BAR0 MMIO window. */
#define EVERLIVE_VFIO_BAR0_MAX_SIZE	(256ULL * 1024 * 1024)

/* Policy flags for struct everlive_vfio_ops.flags */
#define EVERLIVE_VFIO_F_NO_BUS_MASTER	(1U << 0)
#define EVERLIVE_VFIO_F_PREFER_TYPE1V2	(1U << 1)

enum everlive_vfio_log_level {
	EVERLIVE_VFIO_LOG_INFO = 0,
	EVERLIVE_VFIO_LOG_WARN = 1,
	EVERLIVE_VFIO_LOG_ERR = 2,
};

struct everlive_vfio_ops {
	const char *log_tag;		/* Default: "EVERLIVE-VFIO" */
	const char *model_slug;		/* Registry slug for default discovery */
	const char *card_label;		/* Label for "Found <label> at ..." */
	const char *not_found_msg;	/* Error text when discovery fails */
	const char *bind_hint;		/* Hint when /dev/vfio/<group> fails */
	const char *bar0_mapped_label;	/* Default: "Mapped BAR0 MMIO" */
	const char *sysfs_pci_root;	/* Optional sysfs override for tests */
	uint32_t flags;
	int (*find_device)(void *user, char *out_bdf, size_t max_len,
			   int *out_group);
	void (*log)(void *user, enum everlive_vfio_log_level level,
		    const char *msg);
	void *user;
};

struct everlive_vfio_dma_region {
	void *vaddr;
	size_t size;
	uint64_t iova;
};

struct everlive_vfio_ctx {
	int container_fd;
	int group_fd;
	int device_fd;
	int iommu_group;
	char pci_addr[64];

	/* PCI config space offset within device_fd */
	uint64_t config_offset;

	/* BAR0 MMIO mapping */
	void *bar0;
	size_t bar0_size;
	uint64_t bar0_offset;

	/* Userspace DMA regions mapped into the IOMMU */
	struct everlive_vfio_dma_region dma_regions[EVERLIVE_VFIO_MAX_DMA_REGIONS];
	unsigned int nr_dma_regions;

	/* Interrupts */
	int irq_efd;
	uint32_t irq_index;
	bool irq_configured;
	bool msi_enabled;

	/*
	 * The DMA interrupt status register is shared by the video completion
	 * and audio period engines.  Both run in different threads in the
	 * streamer, so every read/acknowledge pair must be serialized or a W1C
	 * write can swallow the other engine's pending bit.
	 */
	pthread_mutex_t irq_lock;

	struct everlive_vfio_ops ops;
};

static inline void everlive_vfio_irq_lock(struct everlive_vfio_ctx *ctx)
{
	pthread_mutex_lock(&ctx->irq_lock);
}

static inline void everlive_vfio_irq_unlock(struct everlive_vfio_ctx *ctx)
{
	pthread_mutex_unlock(&ctx->irq_lock);
}

/**
 * everlive_vfio_ctx_init - Reset a VFIO context to safe closed defaults
 * @ctx: Context structure to initialize
 * @ops: Optional card-specific ops/policy hooks (copied by value)
 */
EVERLIVE_API void everlive_vfio_ctx_init(struct everlive_vfio_ctx *ctx,
			    const struct everlive_vfio_ops *ops);

/**
 * everlive_vfio_read_iommu_group - Read the IOMMU group ID for a PCI BDF
 * @bdf: PCI BDF address (e.g. "0000:0a:00.0")
 * @sysfs_pci_root: Optional sysfs root override (NULL for /sys/bus/pci/devices)
 *
 * Returns the non-negative IOMMU group number, or -1 if unavailable.
 */
EVERLIVE_API int everlive_vfio_read_iommu_group(const char *bdf, const char *sysfs_pci_root);

/**
 * everlive_vfio_read_sysfs_bar0_size - Read BAR0 size from sysfs
 * @bdf: PCI BDF address
 * @sysfs_pci_root: Optional sysfs root override (NULL for /sys/bus/pci/devices)
 * @out_size: Receives the BAR0 byte length
 *
 * Returns 0 on success, negative errno on failure.
 */
EVERLIVE_API int everlive_vfio_read_sysfs_bar0_size(const char *bdf,
				       const char *sysfs_pci_root,
				       size_t *out_size);

/**
 * everlive_vfio_validate_bar0_size - Validate a BAR0 size against sysfs
 * @region_size: Size reported by VFIO_DEVICE_GET_REGION_INFO
 * @sysfs_size: Size derived from /sys/bus/pci/devices/<bdf>/resource
 * @page_size: System page size
 * @max_size: Largest acceptable BAR0 size
 * @out_size: Receives the validated mappable length
 *
 * Returns 0 on success, or a negative errno if either size is zero,
 * unaligned, implausible, or VFIO claims more than sysfs advertises.
 */
EVERLIVE_API int everlive_vfio_validate_bar0_size(size_t region_size, size_t sysfs_size,
				     size_t page_size, size_t max_size,
				     size_t *out_size);

/**
 * everlive_vfio_resolve - Find the card without opening it
 * @pci_addr: PCI BDF address, or NULL for auto-detect
 * @ops: Optional discovery/logging hooks
 * @bdf: Receives the PCI BDF address
 * @len: Size of @bdf
 * @iommu_group: Optional; receives the IOMMU group or -1
 *
 * Returns 0 on success, negative errno on failure.
 */
EVERLIVE_API int everlive_vfio_resolve(const char *pci_addr,
			  const struct everlive_vfio_ops *ops,
			  char *bdf, size_t len, int *iommu_group);

/**
 * everlive_vfio_init - Initialize VFIO container, group, device, and BAR0
 * @ctx: Context structure to fill
 * @pci_addr: PCI BDF address (e.g. "0000:0a:00.0" or NULL for auto-detect)
 * @ops: Optional policy/discovery/logging hooks
 *
 * Returns 0 on success, negative errno on failure.
 */
EVERLIVE_API int everlive_vfio_init(struct everlive_vfio_ctx *ctx, const char *pci_addr,
		       const struct everlive_vfio_ops *ops);

/**
 * everlive_vfio_cleanup - Unmap memory and close all VFIO descriptors
 * @ctx: Context structure
 */
EVERLIVE_API void everlive_vfio_cleanup(struct everlive_vfio_ctx *ctx);

/**
 * everlive_vfio_prepare_inherit - Drop DMA, IRQs and the BAR mapping, but keep
 * the VFIO fds open across exec. Closing the last device fd function-resets
 * the FPGA.
 * @ctx: Context structure
 */
EVERLIVE_API void everlive_vfio_prepare_inherit(struct everlive_vfio_ctx *ctx);

/**
 * everlive_vfio_keep_fds - Clear FD_CLOEXEC on the VFIO descriptors only
 * @ctx: Context structure
 *
 * Used for an early daemon handoff: the parent keeps using its DMA, IRQ and
 * BAR while the child inherits the VFIO context.
 */
EVERLIVE_API void everlive_vfio_keep_fds(struct everlive_vfio_ctx *ctx);

/**
 * everlive_vfio_release_irq - Disable the device IRQ and close its eventfd
 * @ctx: Context structure
 */
EVERLIVE_API void everlive_vfio_release_irq(struct everlive_vfio_ctx *ctx);

/**
 * everlive_vfio_unmap_bar - Unmap BAR0 but keep the VFIO descriptors open
 * @ctx: Context structure
 */
EVERLIVE_API void everlive_vfio_unmap_bar(struct everlive_vfio_ctx *ctx);

/**
 * everlive_vfio_map_dma - Map userspace virtual buffer into IOMMU for DMA
 * @ctx: Context structure
 * @vaddr: Virtual address of memory buffer (must be page-aligned)
 * @size: Size of buffer (must be multiple of PAGE_SIZE)
 * @iova: Desired IOVA address (e.g. 0x10000000)
 *
 * Returns 0 on success, negative errno on failure.
 */
EVERLIVE_API int everlive_vfio_map_dma(struct everlive_vfio_ctx *ctx, void *vaddr,
			  size_t size, uint64_t iova);

/**
 * everlive_vfio_unmap_dma - Unmap DMA buffer from IOMMU
 * @ctx: Context structure
 * @iova: IOVA address
 * @size: Size of mapped buffer
 *
 * Returns 0 on success, negative errno on failure.
 */
EVERLIVE_API int everlive_vfio_unmap_dma(struct everlive_vfio_ctx *ctx, uint64_t iova,
			    size_t size);

/**
 * everlive_vfio_setup_msi - Setup MSI/INTx interrupt delivery to eventfd
 * @ctx: Context structure
 *
 * Returns 0 on success, negative errno on failure.
 */
EVERLIVE_API int everlive_vfio_setup_msi(struct everlive_vfio_ctx *ctx);

/**
 * everlive_vfio_unmask_intx - Unmask level-triggered INTx interrupt if active
 * @ctx: Context structure
 */
EVERLIVE_API void everlive_vfio_unmask_intx(struct everlive_vfio_ctx *ctx);

#ifdef __cplusplus
}
#endif

#endif /* EVERLIVE_VFIO_H */
