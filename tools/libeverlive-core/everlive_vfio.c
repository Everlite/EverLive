/* SPDX-License-Identifier: GPL-2.0-only */
/*
 * everlive_vfio.c — Shared VFIO-PCI hardware abstraction layer
 */

#include "everlive_vfio.h"
#include "everlive_card.h"

#include <errno.h>
#include <fcntl.h>
#include <limits.h>
#include <stdarg.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/eventfd.h>
#include <sys/ioctl.h>
#include <sys/mman.h>
#include <sys/resource.h>
#include <sys/stat.h>
#include <unistd.h>

#define DEFAULT_PCI_SYSFS_ROOT "/sys/bus/pci/devices"

#ifndef ARRAY_SIZE
#define ARRAY_SIZE(arr) (sizeof(arr) / sizeof((arr)[0]))
#endif

static const char *vfio_sysfs_root(const char *override)
{
	return (override && override[0]) ? override : DEFAULT_PCI_SYSFS_ROOT;
}

static void vfio_log_v(const struct everlive_vfio_ops *ops,
		       enum everlive_vfio_log_level level,
		       const char *fmt, va_list ap)
{
	char msg[512];
	const char *tag;

	vsnprintf(msg, sizeof(msg), fmt, ap);

	if (ops && ops->log) {
		ops->log(ops->user, level, msg);
		return;
	}

	tag = (ops && ops->log_tag && ops->log_tag[0]) ?
	      ops->log_tag : "EVERLIVE-VFIO";

	switch (level) {
	case EVERLIVE_VFIO_LOG_INFO:
		printf("[%s] %s\n", tag, msg);
		break;
	case EVERLIVE_VFIO_LOG_WARN:
		printf("[%s][WARN] %s\n", tag, msg);
		break;
	case EVERLIVE_VFIO_LOG_ERR:
	default:
		fprintf(stderr, "[%s][ERROR] %s\n", tag, msg);
		break;
	}
}

__attribute__((format(printf, 3, 4)))
static void vfio_log_ops(const struct everlive_vfio_ops *ops,
			 enum everlive_vfio_log_level level,
			 const char *fmt, ...)
{
	va_list ap;

	va_start(ap, fmt);
	vfio_log_v(ops, level, fmt, ap);
	va_end(ap);
}

__attribute__((format(printf, 3, 4)))
static void vfio_log(const struct everlive_vfio_ctx *ctx,
		     enum everlive_vfio_log_level level,
		     const char *fmt, ...)
{
	va_list ap;

	va_start(ap, fmt);
	vfio_log_v(ctx ? &ctx->ops : NULL, level, fmt, ap);
	va_end(ap);
}

void everlive_vfio_ctx_init(struct everlive_vfio_ctx *ctx,
			    const struct everlive_vfio_ops *ops)
{
	if (!ctx)
		return;

	memset(ctx, 0, sizeof(*ctx));
	pthread_mutex_init(&ctx->irq_lock, NULL);
	ctx->container_fd = -1;
	ctx->group_fd = -1;
	ctx->device_fd = -1;
	ctx->irq_efd = -1;
	ctx->iommu_group = -1;
	if (ops)
		ctx->ops = *ops;
}

int everlive_vfio_read_iommu_group(const char *bdf, const char *sysfs_pci_root)
{
	char path[512];
	char link_buf[512];
	ssize_t n;
	const char *base;
	char *end = NULL;
	long val;

	if (!bdf || !bdf[0])
		return -1;

	snprintf(path, sizeof(path), "%s/%s/iommu_group",
		 vfio_sysfs_root(sysfs_pci_root), bdf);
	n = readlink(path, link_buf, sizeof(link_buf) - 1);
	if (n <= 0)
		return -1;
	link_buf[n] = '\0';

	base = strrchr(link_buf, '/');
	base = base ? (base + 1) : link_buf;
	if (!base[0])
		return -1;

	errno = 0;
	val = strtol(base, &end, 10);
	if (errno != 0 || end == base || *end != '\0' || val < 0 || val > INT_MAX)
		return -1;

	return (int)val;
}

static int everlive_vfio_find_by_slug(const struct everlive_vfio_ops *ops,
				       char *out_addr, size_t max_len,
				       int *out_group)
{
	struct everlive_device cards[8];
	const char *slug = (ops && ops->model_slug) ? ops->model_slug : NULL;
	const char *sysfs_root = ops ? ops->sysfs_pci_root : NULL;
	int fallback_idx = -1;
	int count;

	if (!slug || !slug[0]) {
		vfio_log_ops(ops, EVERLIVE_VFIO_LOG_ERR, "%s",
			     (ops && ops->not_found_msg) ? ops->not_found_msg :
			     "No PCI address or model slug specified for VFIO discovery");
		return -ENODEV;
	}

	count = everlive_detect_installed_cards(cards, ARRAY_SIZE(cards),
						sysfs_root);
	for (int i = 0; i < count; i++) {
		if (!cards[i].desc ||
		    strcmp(cards[i].desc->model_slug, slug) != 0)
			continue;
		if (cards[i].iommu_group >= 0) {
			snprintf(out_addr, max_len, "%s", cards[i].pci_bdf);
			if (out_group)
				*out_group = cards[i].iommu_group;
			return 0;
		}
		if (fallback_idx < 0)
			fallback_idx = i;
	}

	if (fallback_idx >= 0) {
		snprintf(out_addr, max_len, "%s", cards[fallback_idx].pci_bdf);
		if (out_group)
			*out_group = cards[fallback_idx].iommu_group;
		return 0;
	}

	if (ops && ops->not_found_msg)
		vfio_log_ops(ops, EVERLIVE_VFIO_LOG_ERR, "%s",
			     ops->not_found_msg);
	else
		vfio_log_ops(ops, EVERLIVE_VFIO_LOG_ERR,
			     "No %s device found on PCIe bus!", slug);
	return -ENODEV;
}

int everlive_vfio_resolve(const char *pci_addr,
			  const struct everlive_vfio_ops *ops,
			  char *bdf, size_t len, int *iommu_group)
{
	const char *sysfs_root = ops ? ops->sysfs_pci_root : NULL;

	if (!bdf || !len)
		return -EINVAL;

	if (!pci_addr || !pci_addr[0]) {
		int group = -1;
		int ret;

		if (ops && ops->find_device) {
			ret = ops->find_device(ops->user, bdf, len, &group);
			if (ret < 0 && ret == -ENODEV && ops->not_found_msg)
				vfio_log_ops(ops, EVERLIVE_VFIO_LOG_ERR, "%s",
					     ops->not_found_msg);
		} else {
			ret = everlive_vfio_find_by_slug(ops, bdf, len, &group);
		}

		if (ret == 0 && iommu_group)
			*iommu_group = group;
		return ret;
	}

	snprintf(bdf, len, "%s", pci_addr);
	if (iommu_group)
		*iommu_group = everlive_vfio_read_iommu_group(bdf, sysfs_root);
	return 0;
}

int everlive_vfio_read_sysfs_bar0_size(const char *bdf,
				       const char *sysfs_pci_root,
				       size_t *out_size)
{
	char path[512];
	unsigned long long start = 0;
	unsigned long long end = 0;
	unsigned long long flags = 0;
	struct stat st;
	const char *root;
	FILE *f;

	if (!out_size)
		return -EINVAL;
	*out_size = 0;
	if (!bdf || !bdf[0])
		return -EINVAL;

	root = vfio_sysfs_root(sysfs_pci_root);
	snprintf(path, sizeof(path), "%s/%s/resource", root, bdf);
	f = fopen(path, "r");
	if (f) {
		int matched = fscanf(f, "%llx %llx %llx", &start, &end, &flags);

		fclose(f);
		if (matched == 3 && flags != 0 && start <= end &&
		    (end - start) < SIZE_MAX) {
			*out_size = (size_t)(end - start + 1);
			return 0;
		}
	}

	/* resource0 is only present while the BAR is enabled. */
	snprintf(path, sizeof(path), "%s/%s/resource0", root, bdf);
	if (stat(path, &st) == 0 && S_ISREG(st.st_mode) && st.st_size > 0) {
		*out_size = (size_t)st.st_size;
		return 0;
	}

	return -ENODATA;
}

/*
 * Validate a VFIO-reported BAR0 size against the size advertised by sysfs.
 * Both sizes must be non-zero and page-aligned, the sysfs size must be sane
 * for a capture-card MMIO BAR, and VFIO must not claim more than sysfs says
 * exists.  @out_size receives the length that is safe to mmap().
 */
int everlive_vfio_validate_bar0_size(size_t region_size, size_t sysfs_size,
				     size_t page_size, size_t max_size,
				     size_t *out_size)
{
	if (!out_size || !page_size)
		return -EINVAL;
	if (!region_size || !sysfs_size)
		return -EINVAL;
	if (region_size % page_size || sysfs_size % page_size)
		return -EINVAL;
	if (sysfs_size > max_size)
		return -E2BIG;
	if (region_size > sysfs_size)
		return -EINVAL;

	*out_size = (region_size < sysfs_size) ? region_size : sysfs_size;
	return 0;
}

static int vfio_set_iommu(struct everlive_vfio_ctx *ctx)
{
	if (ctx->ops.flags & EVERLIVE_VFIO_F_PREFER_TYPE1V2) {
		if (ioctl(ctx->container_fd, VFIO_SET_IOMMU,
			  VFIO_TYPE1v2_IOMMU) == 0)
			return 0;
	}
	if (ioctl(ctx->container_fd, VFIO_SET_IOMMU, VFIO_TYPE1_IOMMU) < 0)
		return -errno;
	return 0;
}

int everlive_vfio_init(struct everlive_vfio_ctx *ctx, const char *pci_addr,
		       const struct everlive_vfio_ops *ops)
{
	struct rlimit rl = { RLIM_INFINITY, RLIM_INFINITY };
	const char *card_label;
	const char *bar0_label;
	int ret;

	if (!ctx)
		return -EINVAL;

	/* Raise memlock limit so VFIO can pin large frame buffers without ENOMEM */
	if (setrlimit(RLIMIT_MEMLOCK, &rl) < 0) {
		if (getrlimit(RLIMIT_MEMLOCK, &rl) == 0 &&
		    rl.rlim_cur < rl.rlim_max) {
			rl.rlim_cur = rl.rlim_max;
			(void)setrlimit(RLIMIT_MEMLOCK, &rl);
		}
	}

	everlive_vfio_ctx_init(ctx, ops);

	ret = everlive_vfio_resolve(pci_addr, &ctx->ops, ctx->pci_addr,
				    sizeof(ctx->pci_addr), &ctx->iommu_group);
	if (ret < 0)
		return ret;

	if (ctx->iommu_group < 0) {
		vfio_log(ctx, EVERLIVE_VFIO_LOG_ERR,
			 "PCI device %s has no usable IOMMU group (is the IOMMU enabled?)",
			 ctx->pci_addr);
		return -ENODEV;
	}

	card_label = (ctx->ops.card_label && ctx->ops.card_label[0]) ?
		     ctx->ops.card_label : "VFIO device";
	vfio_log(ctx, EVERLIVE_VFIO_LOG_INFO,
		 "Found %s at %s (IOMMU Group %d)",
		 card_label, ctx->pci_addr, ctx->iommu_group);

	/* 1. Open VFIO Container */
	ctx->container_fd = open("/dev/vfio/vfio", O_RDWR | O_CLOEXEC);
	if (ctx->container_fd < 0) {
		int err = errno;

		vfio_log(ctx, EVERLIVE_VFIO_LOG_ERR,
			 "Cannot open /dev/vfio/vfio: %s (Is vfio module loaded?)",
			 strerror(err));
		return -err;
	}

	int api_version = ioctl(ctx->container_fd, VFIO_GET_API_VERSION);
	if (api_version != VFIO_API_VERSION) {
		int err = errno;

		if (api_version < 0) {
			vfio_log(ctx, EVERLIVE_VFIO_LOG_ERR,
				 "ioctl(VFIO_GET_API_VERSION) failed: %s",
				 strerror(err));
			everlive_vfio_cleanup(ctx);
			return -err;
		}
		vfio_log(ctx, EVERLIVE_VFIO_LOG_ERR,
			 "Unsupported VFIO API version!");
		everlive_vfio_cleanup(ctx);
		return -EINVAL;
	}

	int have_type1 = ioctl(ctx->container_fd, VFIO_CHECK_EXTENSION,
			       VFIO_TYPE1_IOMMU);
	if (have_type1 <= 0) {
		int err = errno;

		if (have_type1 < 0) {
			vfio_log(ctx, EVERLIVE_VFIO_LOG_ERR,
				 "ioctl(VFIO_CHECK_EXTENSION) failed: %s",
				 strerror(err));
			everlive_vfio_cleanup(ctx);
			return -err;
		}
		vfio_log(ctx, EVERLIVE_VFIO_LOG_ERR,
			 "VFIO_TYPE1_IOMMU extension is not supported by kernel!");
		everlive_vfio_cleanup(ctx);
		return -EINVAL;
	}

	/* 2. Open IOMMU Group */
	char group_path[64];
	snprintf(group_path, sizeof(group_path), "/dev/vfio/%d",
		 ctx->iommu_group);
	ctx->group_fd = open(group_path, O_RDWR | O_CLOEXEC);
	if (ctx->group_fd < 0) {
		int err = errno;

		if (err == EBUSY) {
			vfio_log(ctx, EVERLIVE_VFIO_LOG_ERR,
				 "Cannot open %s: %s (another process is using the capture card)",
				 group_path, strerror(err));
		} else if (ctx->ops.bind_hint && ctx->ops.bind_hint[0]) {
			vfio_log(ctx, EVERLIVE_VFIO_LOG_ERR,
				 "Cannot open %s: %s (%s)",
				 group_path, strerror(err), ctx->ops.bind_hint);
		} else {
			vfio_log(ctx, EVERLIVE_VFIO_LOG_ERR,
				 "Cannot open %s: %s (Has vfio-pci claimed the device?)",
				 group_path, strerror(err));
		}
		everlive_vfio_cleanup(ctx);
		return -err;
	}

	struct vfio_group_status group_status = {
		.argsz = sizeof(group_status),
	};
	if (ioctl(ctx->group_fd, VFIO_GROUP_GET_STATUS, &group_status) < 0) {
		int err = errno;

		vfio_log(ctx, EVERLIVE_VFIO_LOG_ERR,
			 "ioctl(VFIO_GROUP_GET_STATUS) failed: %s",
			 strerror(err));
		everlive_vfio_cleanup(ctx);
		return -err;
	}

	if (!(group_status.flags & VFIO_GROUP_FLAGS_VIABLE)) {
		vfio_log(ctx, EVERLIVE_VFIO_LOG_ERR,
			 "IOMMU group %d is not viable! Some devices in group might lack drivers.",
			 ctx->iommu_group);
		everlive_vfio_cleanup(ctx);
		return -EBUSY;
	}

	/* Attach group to container */
	if (ioctl(ctx->group_fd, VFIO_GROUP_SET_CONTAINER,
		  &ctx->container_fd) < 0) {
		int err = errno;

		vfio_log(ctx, EVERLIVE_VFIO_LOG_ERR,
			 "ioctl(VFIO_GROUP_SET_CONTAINER) failed: %s",
			 strerror(err));
		everlive_vfio_cleanup(ctx);
		return -err;
	}

	/* Enable Type1 IOMMU */
	ret = vfio_set_iommu(ctx);
	if (ret < 0) {
		vfio_log(ctx, EVERLIVE_VFIO_LOG_ERR,
			 "ioctl(VFIO_SET_IOMMU) failed: %s", strerror(-ret));
		everlive_vfio_cleanup(ctx);
		return ret;
	}

	/* 3. Get Device Descriptor */
	ctx->device_fd = ioctl(ctx->group_fd, VFIO_GROUP_GET_DEVICE_FD,
			       ctx->pci_addr);
	if (ctx->device_fd < 0) {
		int err = errno;

		vfio_log(ctx, EVERLIVE_VFIO_LOG_ERR,
			 "ioctl(VFIO_GROUP_GET_DEVICE_FD, %s) failed: %s",
			 ctx->pci_addr, strerror(err));
		everlive_vfio_cleanup(ctx);
		return -err;
	}

	/*
	 * Query config space offset and enable PCI bus master when requested.
	 * Without bus master the FPGA can only DMA when something else happens
	 * to set the bit.
	 */
	{
		struct vfio_region_info cfg = {
			.argsz = sizeof(cfg),
			.index = VFIO_PCI_CONFIG_REGION_INDEX,
		};
		uint16_t command = 0;

		if (ioctl(ctx->device_fd, VFIO_DEVICE_GET_REGION_INFO,
			  &cfg) == 0) {
			ctx->config_offset = cfg.offset;
			if (!(ctx->ops.flags & EVERLIVE_VFIO_F_NO_BUS_MASTER) &&
			    pread(ctx->device_fd, &command, sizeof(command),
				  (off_t)(cfg.offset + 0x04)) == sizeof(command) &&
			    !(command & 0x0004)) {
				command |= 0x0006;
				if (pwrite(ctx->device_fd, &command,
					   sizeof(command),
					   (off_t)(cfg.offset + 0x04)) ==
				    sizeof(command)) {
					vfio_log(ctx, EVERLIVE_VFIO_LOG_INFO,
						 "PCI bus master enabled (command 0x%04x)",
						 command);
				}
			}
		}
	}

	/* 4. Query BAR0 MMIO Region */
	struct vfio_region_info bar0_info = {
		.argsz = sizeof(bar0_info),
		.index = VFIO_PCI_BAR0_REGION_INDEX,
	};
	if (ioctl(ctx->device_fd, VFIO_DEVICE_GET_REGION_INFO,
		  &bar0_info) < 0) {
		int err = errno;

		vfio_log(ctx, EVERLIVE_VFIO_LOG_ERR,
			 "ioctl(VFIO_DEVICE_GET_REGION_INFO, BAR0) failed: %s",
			 strerror(err));
		everlive_vfio_cleanup(ctx);
		return -err;
	}

	/*
	 * Never trust the VFIO size on its own: cross-check it against sysfs
	 * so a bad descriptor cannot make us mmap an absurd or unaligned
	 * window.  The validated length is also the one we must unmap later.
	 */
	{
		size_t sysfs_size = 0;
		size_t validated_size = 0;
		long page_size = sysconf(_SC_PAGESIZE);

		if (page_size <= 0) {
			vfio_log(ctx, EVERLIVE_VFIO_LOG_ERR,
				 "Cannot determine system page size");
			everlive_vfio_cleanup(ctx);
			return -EINVAL;
		}
		ret = everlive_vfio_read_sysfs_bar0_size(
			ctx->pci_addr, ctx->ops.sysfs_pci_root, &sysfs_size);
		if (ret < 0) {
			vfio_log(ctx, EVERLIVE_VFIO_LOG_ERR,
				 "Cannot read BAR0 size for %s from sysfs: %s",
				 ctx->pci_addr, strerror(-ret));
			everlive_vfio_cleanup(ctx);
			return ret;
		}
		ret = everlive_vfio_validate_bar0_size(
			bar0_info.size, sysfs_size, (size_t)page_size,
			EVERLIVE_VFIO_BAR0_MAX_SIZE, &validated_size);
		if (ret < 0) {
			vfio_log(ctx, EVERLIVE_VFIO_LOG_ERR,
				 "Refusing BAR0: VFIO size=%llu, sysfs size=%zu (%s)",
				 (unsigned long long)bar0_info.size, sysfs_size,
				 strerror(-ret));
			everlive_vfio_cleanup(ctx);
			return ret;
		}
		ctx->bar0_size = validated_size;
	}
	ctx->bar0_offset = bar0_info.offset;

	/* 5. Map BAR0 MMIO into Userspace Address Space */
	ctx->bar0 = mmap(NULL, ctx->bar0_size, PROT_READ | PROT_WRITE,
			 MAP_SHARED, ctx->device_fd, (off_t)ctx->bar0_offset);
	if (ctx->bar0 == MAP_FAILED) {
		int err = errno;

		vfio_log(ctx, EVERLIVE_VFIO_LOG_ERR,
			 "mmap(BAR0, size=%zu) failed: %s",
			 ctx->bar0_size, strerror(err));
		ctx->bar0 = NULL;
		everlive_vfio_cleanup(ctx);
		return -err;
	}

	bar0_label = (ctx->ops.bar0_mapped_label &&
		      ctx->ops.bar0_mapped_label[0]) ?
		     ctx->ops.bar0_mapped_label : "Mapped BAR0 MMIO";
	vfio_log(ctx, EVERLIVE_VFIO_LOG_INFO, "%s (%zu KB) at %p",
		 bar0_label, ctx->bar0_size / 1024, ctx->bar0);

	return 0;
}

static void vfio_keep_across_exec(int fd)
{
	int flags;

	if (fd < 0)
		return;
	flags = fcntl(fd, F_GETFD);
	if (flags >= 0)
		fcntl(fd, F_SETFD, flags & ~FD_CLOEXEC);
}

static void vfio_disable_irq(struct everlive_vfio_ctx *ctx)
{
	struct vfio_irq_set irq = {
		.argsz = sizeof(irq),
		.flags = VFIO_IRQ_SET_DATA_NONE | VFIO_IRQ_SET_ACTION_TRIGGER,
		.index = VFIO_PCI_MSI_IRQ_INDEX,
		.start = 0,
		.count = 0,
	};

	if (!ctx || ctx->device_fd < 0)
		return;

	if (ctx->irq_configured) {
		irq.index = ctx->irq_index;
		ioctl(ctx->device_fd, VFIO_DEVICE_SET_IRQS, &irq);
		return;
	}

	if (ioctl(ctx->device_fd, VFIO_DEVICE_SET_IRQS, &irq) < 0) {
		irq.index = VFIO_PCI_INTX_IRQ_INDEX;
		ioctl(ctx->device_fd, VFIO_DEVICE_SET_IRQS, &irq);
	}
}

void everlive_vfio_release_irq(struct everlive_vfio_ctx *ctx)
{
	if (!ctx)
		return;
	vfio_disable_irq(ctx);
	ctx->irq_configured = false;
	ctx->msi_enabled = false;
	if (ctx->irq_efd >= 0) {
		close(ctx->irq_efd);
		ctx->irq_efd = -1;
	}
}

void everlive_vfio_unmap_bar(struct everlive_vfio_ctx *ctx)
{
	if (!ctx)
		return;
	if (ctx->bar0 && ctx->bar0_size) {
		munmap(ctx->bar0, ctx->bar0_size);
		ctx->bar0 = NULL;
	}
}

/*
 * Unmap every tracked DMA region.  The loop is bounded by both the hardware
 * limit and the array size, and it always drops the entry even when the
 * kernel ioctl fails: a broken/unresponsive container must never turn
 * teardown into an infinite spin.
 */
static void vfio_unmap_all_dma(struct everlive_vfio_ctx *ctx)
{
	unsigned int n;
	int first_err = 0;

	if (!ctx)
		return;

	n = ctx->nr_dma_regions;
	if (n > EVERLIVE_VFIO_MAX_DMA_REGIONS)
		n = EVERLIVE_VFIO_MAX_DMA_REGIONS;

	for (unsigned int i = n; i > 0; i--) {
		struct everlive_vfio_dma_region *region =
			&ctx->dma_regions[i - 1];
		uint64_t iova = region->iova;
		size_t size = region->size;
		int ret = everlive_vfio_unmap_dma(ctx, iova, size);

		if (ret < 0 && !first_err)
			first_err = ret;

		memset(region, 0, sizeof(*region));
		ctx->nr_dma_regions = i - 1;
	}
	ctx->nr_dma_regions = 0;

	if (first_err)
		vfio_log(ctx, EVERLIVE_VFIO_LOG_WARN,
			 "Failed to unmap one or more IOMMU DMA regions (first error: %s)",
			 strerror(-first_err));
}

void everlive_vfio_prepare_inherit(struct everlive_vfio_ctx *ctx)
{
	if (!ctx)
		return;

	vfio_unmap_all_dma(ctx);
	everlive_vfio_release_irq(ctx);
	everlive_vfio_unmap_bar(ctx);
	everlive_vfio_keep_fds(ctx);
}

void everlive_vfio_keep_fds(struct everlive_vfio_ctx *ctx)
{
	if (!ctx)
		return;
	vfio_keep_across_exec(ctx->container_fd);
	vfio_keep_across_exec(ctx->group_fd);
	vfio_keep_across_exec(ctx->device_fd);
}

void everlive_vfio_cleanup(struct everlive_vfio_ctx *ctx)
{
	if (!ctx)
		return;

	vfio_unmap_all_dma(ctx);
	everlive_vfio_unmap_bar(ctx);

	if (ctx->irq_configured)
		everlive_vfio_release_irq(ctx);
	else if (ctx->irq_efd >= 0) {
		close(ctx->irq_efd);
		ctx->irq_efd = -1;
	}

	if (ctx->device_fd >= 0) {
		close(ctx->device_fd);
		ctx->device_fd = -1;
	}

	if (ctx->group_fd >= 0) {
		close(ctx->group_fd);
		ctx->group_fd = -1;
	}

	if (ctx->container_fd >= 0) {
		close(ctx->container_fd);
		ctx->container_fd = -1;
	}

	vfio_log(ctx, EVERLIVE_VFIO_LOG_INFO,
		 "VFIO hardware context cleaned up.");
}

int everlive_vfio_map_dma(struct everlive_vfio_ctx *ctx, void *vaddr,
			  size_t size, uint64_t iova)
{
	if (!ctx || ctx->container_fd < 0 || !vaddr || !size)
		return -EINVAL;

	struct vfio_iommu_type1_dma_map dma_map = {
		.argsz = sizeof(dma_map),
		.flags = VFIO_DMA_MAP_FLAG_READ | VFIO_DMA_MAP_FLAG_WRITE,
		.vaddr = (uint64_t)(uintptr_t)vaddr,
		.iova = iova,
		.size = size,
	};

	if (ctx->nr_dma_regions >= EVERLIVE_VFIO_MAX_DMA_REGIONS) {
		vfio_log(ctx, EVERLIVE_VFIO_LOG_ERR,
			 "Too many IOMMU DMA regions (max %u)",
			 (unsigned int)EVERLIVE_VFIO_MAX_DMA_REGIONS);
		return -ENOSPC;
	}

	if (ioctl(ctx->container_fd, VFIO_IOMMU_MAP_DMA, &dma_map) < 0) {
		int err = errno;

		vfio_log(ctx, EVERLIVE_VFIO_LOG_ERR,
			 "ioctl(VFIO_IOMMU_MAP_DMA, size=%zu, iova=0x%lx) failed: %s",
			 size, (unsigned long)iova, strerror(err));
		return -err;
	}

	ctx->dma_regions[ctx->nr_dma_regions].vaddr = vaddr;
	ctx->dma_regions[ctx->nr_dma_regions].size = size;
	ctx->dma_regions[ctx->nr_dma_regions].iova = iova;
	ctx->nr_dma_regions++;

	vfio_log(ctx, EVERLIVE_VFIO_LOG_INFO,
		 "Mapped %zu KB DMA buffer (VA: %p -> IOVA: 0x%lx)",
		 size / 1024, vaddr, (unsigned long)iova);
	return 0;
}

static bool vfio_test_fail_unmap_dma(void)
{
	const char *value = getenv("EVERLIVE_TEST_FAIL_UNMAP_DMA");

	return value && strcmp(value, "1") == 0;
}

int everlive_vfio_unmap_dma(struct everlive_vfio_ctx *ctx, uint64_t iova,
			    size_t size)
{
	if (!ctx || !size)
		return -EINVAL;

	/*
	 * Hardware-free fault injection: lets the teardown paths be exercised
	 * without a real VFIO container fd.
	 */
	if (vfio_test_fail_unmap_dma()) {
		int err = EIO;

		vfio_log(ctx, EVERLIVE_VFIO_LOG_ERR,
			 "ioctl(VFIO_IOMMU_UNMAP_DMA, iova=0x%lx) failed: %s (injected)",
			 (unsigned long)iova, strerror(err));
		return -err;
	}

	if (ctx->container_fd < 0)
		return -EINVAL;

	struct vfio_iommu_type1_dma_unmap dma_unmap = {
		.argsz = sizeof(dma_unmap),
		.flags = 0,
		.iova = iova,
		.size = size,
	};

	if (ioctl(ctx->container_fd, VFIO_IOMMU_UNMAP_DMA, &dma_unmap) < 0) {
		int err = errno;

		vfio_log(ctx, EVERLIVE_VFIO_LOG_ERR,
			 "ioctl(VFIO_IOMMU_UNMAP_DMA, iova=0x%lx) failed: %s",
			 (unsigned long)iova, strerror(err));
		return -err;
	}

	for (unsigned int i = 0; i < ctx->nr_dma_regions; i++) {
		if (ctx->dma_regions[i].iova != iova ||
		    ctx->dma_regions[i].size != size)
			continue;

		ctx->dma_regions[i] =
			ctx->dma_regions[ctx->nr_dma_regions - 1];
		ctx->nr_dma_regions--;
		break;
	}

	return 0;
}

void everlive_vfio_unmask_intx(struct everlive_vfio_ctx *ctx)
{
	if (!ctx || ctx->device_fd < 0 || !ctx->irq_configured ||
	    ctx->irq_index != VFIO_PCI_INTX_IRQ_INDEX)
		return;

	struct vfio_irq_set irq_set = {
		.argsz = sizeof(irq_set),
		.flags = VFIO_IRQ_SET_DATA_NONE | VFIO_IRQ_SET_ACTION_UNMASK,
		.index = VFIO_PCI_INTX_IRQ_INDEX,
		.start = 0,
		.count = 1,
	};
	ioctl(ctx->device_fd, VFIO_DEVICE_SET_IRQS, &irq_set);
}

int everlive_vfio_setup_msi(struct everlive_vfio_ctx *ctx)
{
	if (!ctx || ctx->device_fd < 0)
		return -EINVAL;

	if (ctx->irq_efd >= 0)
		everlive_vfio_release_irq(ctx);

	ctx->irq_efd = eventfd(0, EFD_NONBLOCK | EFD_CLOEXEC);
	if (ctx->irq_efd < 0) {
		int err = errno;

		vfio_log(ctx, EVERLIVE_VFIO_LOG_ERR,
			 "Failed to create eventfd for IRQ: %s", strerror(err));
		return -err;
	}

	union {
		struct vfio_irq_set hdr;
		uint8_t raw[sizeof(struct vfio_irq_set) + sizeof(int)];
	} irq_buf = {
		.hdr = {
			.argsz = sizeof(irq_buf),
			.flags = VFIO_IRQ_SET_DATA_EVENTFD |
				 VFIO_IRQ_SET_ACTION_TRIGGER,
			.index = VFIO_PCI_MSI_IRQ_INDEX,
			.start = 0,
			.count = 1,
		},
	};
	_Static_assert(sizeof(irq_buf) == sizeof(struct vfio_irq_set) + sizeof(int),
		       "vfio_irq_set data layout mismatch");
	memcpy(irq_buf.hdr.data, &ctx->irq_efd, sizeof(ctx->irq_efd));

	if (ioctl(ctx->device_fd, VFIO_DEVICE_SET_IRQS, &irq_buf.hdr) < 0) {
		int err = errno;

		vfio_log(ctx, EVERLIVE_VFIO_LOG_WARN,
			 "MSI interrupt setup failed, trying INTx: %s",
			 strerror(err));
		irq_buf.hdr.index = VFIO_PCI_INTX_IRQ_INDEX;
		if (ioctl(ctx->device_fd, VFIO_DEVICE_SET_IRQS, &irq_buf.hdr) < 0) {
			int intx_err = errno;

			vfio_log(ctx, EVERLIVE_VFIO_LOG_ERR,
				 "INTx interrupt setup also failed: %s",
				 strerror(intx_err));
			close(ctx->irq_efd);
			ctx->irq_efd = -1;
			ctx->irq_configured = false;
			ctx->msi_enabled = false;
			return -intx_err;
		}
		ctx->irq_index = VFIO_PCI_INTX_IRQ_INDEX;
		ctx->irq_configured = true;
		ctx->msi_enabled = false;
		everlive_vfio_unmask_intx(ctx);
		vfio_log(ctx, EVERLIVE_VFIO_LOG_INFO,
			 "Registered INTx interrupt handler on eventfd %d",
			 ctx->irq_efd);
		return 0;
	}

	ctx->irq_index = VFIO_PCI_MSI_IRQ_INDEX;
	ctx->irq_configured = true;
	ctx->msi_enabled = true;
	vfio_log(ctx, EVERLIVE_VFIO_LOG_INFO,
		 "Registered MSI interrupt handler on eventfd %d",
		 ctx->irq_efd);
	return 0;
}
