// SPDX-License-Identifier: GPL-2.0-only
/*
 * test_vfio_teardown.c — Shared everlive_vfio lifecycle, sysfs, BAR0, and
 * GC573 thin-wrapper tests.
 */

#include <errno.h>
#include <fcntl.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/eventfd.h>
#include <sys/mman.h>
#include <sys/stat.h>
#include <unistd.h>

#include "everlive_vfio.h"
#include "gc573_vfio.h"

#define TEST_PAGE_SIZE	4096UL

static int failures;

static void check(bool condition, const char *name, const char *detail)
{
	if (condition) {
		printf("  [PASS] %s\n", name);
	} else {
		printf("  [FAIL] %s: %s\n", name,
		       detail ? detail : "assertion failed");
		failures++;
	}
}

struct captured_logs {
	int count;
	enum everlive_vfio_log_level last_level;
	char last_msg[512];
};

static void capture_log(void *user, enum everlive_vfio_log_level level,
			const char *msg)
{
	struct captured_logs *logs = user;

	logs->count++;
	logs->last_level = level;
	snprintf(logs->last_msg, sizeof(logs->last_msg), "%s",
		 msg ? msg : "");
}

static void fill_regions(struct everlive_vfio_ctx *ctx, unsigned int count,
			 unsigned int stored_count)
{
	unsigned int i;

	for (i = 0; i < count && i < EVERLIVE_VFIO_MAX_DMA_REGIONS; i++) {
		ctx->dma_regions[i].vaddr = (void *)(uintptr_t)(0x1000 + i);
		ctx->dma_regions[i].iova = 0x10000000ULL + (uint64_t)i * 0x10000;
		ctx->dma_regions[i].size = TEST_PAGE_SIZE;
	}
	/* Deliberately overstate the count to prove the loops are bounded. */
	ctx->nr_dma_regions = stored_count;
}

static bool regions_are_clear(const struct everlive_vfio_ctx *ctx)
{
	unsigned int i;

	for (i = 0; i < EVERLIVE_VFIO_MAX_DMA_REGIONS; i++) {
		const struct everlive_vfio_dma_region *region =
			&ctx->dma_regions[i];

		if (region->vaddr || region->size || region->iova)
			return false;
	}
	return true;
}

static void check_teardown_result(struct everlive_vfio_ctx *ctx,
				  const char *operation)
{
	char detail[160];

	check(ctx->nr_dma_regions == 0,
	      "teardown zeroes nr_dma_regions",
	      operation);
	snprintf(detail, sizeof(detail), "%s left entries populated", operation);
	check(regions_are_clear(ctx), "teardown clears every DMA entry", detail);
}

static void test_teardown(const char *operation)
{
	struct everlive_vfio_ctx ctx;

	printf("\n--- everlive_vfio: %s bounded teardown ---\n", operation);

	/* NULL safety. */
	if (strcmp(operation, "prepare_inherit") == 0)
		everlive_vfio_prepare_inherit(NULL);
	else
		everlive_vfio_cleanup(NULL);
	everlive_vfio_keep_fds(NULL);
	everlive_vfio_release_irq(NULL);
	everlive_vfio_unmap_bar(NULL);

	/* Exactly full table. */
	everlive_vfio_ctx_init(&ctx, NULL);
	fill_regions(&ctx, EVERLIVE_VFIO_MAX_DMA_REGIONS,
		     EVERLIVE_VFIO_MAX_DMA_REGIONS);
	if (strcmp(operation, "prepare_inherit") == 0)
		everlive_vfio_prepare_inherit(&ctx);
	else
		everlive_vfio_cleanup(&ctx);
	check_teardown_result(&ctx, operation);

	/* Out-of-range count must be clamped, not read past the array. */
	everlive_vfio_ctx_init(&ctx, NULL);
	fill_regions(&ctx, EVERLIVE_VFIO_MAX_DMA_REGIONS,
		     EVERLIVE_VFIO_MAX_DMA_REGIONS + 7);
	if (strcmp(operation, "prepare_inherit") == 0)
		everlive_vfio_prepare_inherit(&ctx);
	else
		everlive_vfio_cleanup(&ctx);
	check_teardown_result(&ctx, operation);

	/* Empty table. */
	everlive_vfio_ctx_init(&ctx, NULL);
	if (strcmp(operation, "prepare_inherit") == 0)
		everlive_vfio_prepare_inherit(&ctx);
	else
		everlive_vfio_cleanup(&ctx);
	check_teardown_result(&ctx, operation);
}

static void test_fd_and_bar_lifecycle(void)
{
	struct everlive_vfio_ctx ctx;
	int p_container[2];
	int p_group[2];
	int p_device[2];
	void *fake_bar;

	printf("\n--- everlive_vfio: fd, BAR, and inherit lifecycle ---\n");

	everlive_vfio_ctx_init(&ctx, NULL);

	check(pipe2(p_container, O_CLOEXEC) == 0 &&
	      pipe2(p_group, O_CLOEXEC) == 0 &&
	      pipe2(p_device, O_CLOEXEC) == 0,
	      "create CLOEXEC pipe fds for lifecycle test", "pipe2 failed");
	close(p_container[1]);
	close(p_group[1]);
	close(p_device[1]);

	fake_bar = mmap(NULL, TEST_PAGE_SIZE, PROT_READ | PROT_WRITE,
			MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
	check(fake_bar != MAP_FAILED, "mmap anonymous fake BAR0", "mmap failed");

	ctx.container_fd = p_container[0];
	ctx.group_fd = p_group[0];
	ctx.device_fd = p_device[0];
	ctx.irq_efd = eventfd(0, EFD_NONBLOCK | EFD_CLOEXEC);
	ctx.irq_configured = true;
	ctx.msi_enabled = true;
	ctx.bar0 = fake_bar;
	ctx.bar0_size = TEST_PAGE_SIZE;
	ctx.bar0_offset = 0x10000ULL;

	everlive_vfio_prepare_inherit(&ctx);
	check(ctx.bar0 == NULL, "prepare_inherit unmaps BAR0", "bar0 not NULL");
	check(ctx.bar0_size == TEST_PAGE_SIZE && ctx.bar0_offset == 0x10000ULL,
	      "prepare_inherit preserves bar0_size and bar0_offset",
	      "bar0 metadata cleared");
	check(ctx.irq_efd == -1 && !ctx.irq_configured && !ctx.msi_enabled,
	      "prepare_inherit releases irq_efd and flags", "irq still set");
	check((fcntl(ctx.container_fd, F_GETFD) & FD_CLOEXEC) == 0 &&
	      (fcntl(ctx.group_fd, F_GETFD) & FD_CLOEXEC) == 0 &&
	      (fcntl(ctx.device_fd, F_GETFD) & FD_CLOEXEC) == 0,
	      "prepare_inherit clears FD_CLOEXEC on VFIO fds",
	      "FD_CLOEXEC still set");

	everlive_vfio_cleanup(&ctx);
	check(ctx.container_fd == -1 && ctx.group_fd == -1 &&
	      ctx.device_fd == -1,
	      "cleanup closes all VFIO fds", "fd not reset to -1");

	/* Exercise cleanup with active bar0, irq_efd, and irq_lock. */
	everlive_vfio_ctx_init(&ctx, NULL);
	everlive_vfio_irq_lock(&ctx);
	everlive_vfio_irq_unlock(&ctx);
	ctx.bar0 = mmap(NULL, TEST_PAGE_SIZE, PROT_READ | PROT_WRITE,
			MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
	ctx.bar0_size = TEST_PAGE_SIZE;
	ctx.irq_efd = eventfd(0, EFD_NONBLOCK | EFD_CLOEXEC);
	ctx.irq_configured = true;
	everlive_vfio_cleanup(&ctx);
	check(ctx.bar0 == NULL && ctx.irq_efd == -1 && !ctx.irq_configured,
	      "cleanup unmaps BAR0 and releases IRQ", "cleanup incomplete");
}

static void test_dma_and_irq_error_paths(void)
{
	struct everlive_vfio_ctx ctx;
	struct captured_logs logs = { 0 };
	struct everlive_vfio_ops ops = {
		.log = capture_log,
		.user = &logs,
	};
	int pfd[2];
	int ret;

	printf("\n--- everlive_vfio: DMA and IRQ error paths ---\n");

	everlive_vfio_ctx_init(&ctx, &ops);
	check(everlive_vfio_map_dma(NULL, (void *)0x1000, TEST_PAGE_SIZE, 0) == -EINVAL,
	      "map_dma rejects NULL ctx", "expected -EINVAL");
	check(everlive_vfio_map_dma(&ctx, (void *)0x1000, TEST_PAGE_SIZE, 0) == -EINVAL,
	      "map_dma rejects closed container_fd", "expected -EINVAL");
	check(everlive_vfio_unmap_dma(NULL, 0, TEST_PAGE_SIZE) == -EINVAL,
	      "unmap_dma rejects NULL ctx", "expected -EINVAL");
	check(everlive_vfio_unmap_dma(&ctx, 0x10000000ULL, 0) == -EINVAL,
	      "unmap_dma rejects zero size", "expected -EINVAL");
	check(everlive_vfio_unmap_dma(&ctx, 0x10000000ULL, TEST_PAGE_SIZE) == -EINVAL,
	      "unmap_dma rejects closed container_fd", "expected -EINVAL");
	check(everlive_vfio_setup_msi(NULL) == -EINVAL,
	      "setup_msi rejects NULL ctx", "expected -EINVAL");
	check(everlive_vfio_setup_msi(&ctx) == -EINVAL,
	      "setup_msi rejects closed device_fd", "expected -EINVAL");
	everlive_vfio_unmask_intx(NULL);
	everlive_vfio_unmask_intx(&ctx);

	check(pipe2(pfd, O_CLOEXEC) == 0, "create pipe for non-VFIO ioctl tests",
	      "pipe2 failed");
	close(pfd[1]);
	ctx.container_fd = pfd[0];
	ctx.device_fd = pfd[0];

	/* Non-VFIO fd ioctl failures preserve negative errno. */
	ret = everlive_vfio_map_dma(&ctx, (void *)0x1000, TEST_PAGE_SIZE,
				    0x10000000ULL);
	check(ret < 0 && logs.count > 0 &&
	      logs.last_level == EVERLIVE_VFIO_LOG_ERR,
	      "map_dma fails cleanly and logs error on non-VFIO fd",
	      "expected negative errno + error log");

	ret = everlive_vfio_unmap_dma(&ctx, 0x10000000ULL, TEST_PAGE_SIZE);
	check(ret < 0, "unmap_dma fails cleanly on non-VFIO fd",
	      "expected negative errno");

	ctx.nr_dma_regions = EVERLIVE_VFIO_MAX_DMA_REGIONS;
	ret = everlive_vfio_map_dma(&ctx, (void *)0x1000, TEST_PAGE_SIZE,
				    0x10000000ULL);
	check(ret == -ENOSPC, "map_dma rejects full DMA region table",
	      "expected -ENOSPC");
	ctx.nr_dma_regions = 0;

	/* setup_msi tries MSI, falls back to INTx, and cleans up eventfd. */
	ret = everlive_vfio_setup_msi(&ctx);
	check(ret < 0 && ctx.irq_efd == -1 && !ctx.irq_configured,
	      "setup_msi cleans up eventfd when MSI and INTx fail",
	      "eventfd leaked");

	/* unmask_intx handles active INTx state without crashing. */
	ctx.irq_configured = true;
	ctx.irq_index = VFIO_PCI_INTX_IRQ_INDEX;
	everlive_vfio_unmask_intx(&ctx);
	ctx.irq_configured = false;

	ctx.container_fd = -1;
	ctx.device_fd = -1;
	close(pfd[0]);
}

static void test_injected_unmap_failure(void)
{
	struct everlive_vfio_ctx ctx;

	printf("\n--- everlive_vfio: injected VFIO_IOMMU_UNMAP_DMA failure ---\n");

	everlive_vfio_ctx_init(&ctx, NULL);
	fill_regions(&ctx, 4, 4);

	check(setenv("EVERLIVE_TEST_FAIL_UNMAP_DMA", "1", 1) == 0,
	      "fault-injection hook enabled", "setenv failed");
	everlive_vfio_cleanup(&ctx);
	check_teardown_result(&ctx, "cleanup with injected failure");

	everlive_vfio_ctx_init(&ctx, NULL);
	fill_regions(&ctx, 4, 4);
	everlive_vfio_prepare_inherit(&ctx);
	check_teardown_result(&ctx, "prepare_inherit with injected failure");

	unsetenv("EVERLIVE_TEST_FAIL_UNMAP_DMA");
}

static void test_bar0_validation(void)
{
	const size_t page = TEST_PAGE_SIZE;
	const size_t bar = 16UL * 1024 * 1024;
	size_t out = 0;
	int ret;

	printf("\n--- everlive_vfio: BAR0 size validation ---\n");

	ret = everlive_vfio_validate_bar0_size(page, page, page,
					       EVERLIVE_VFIO_BAR0_MAX_SIZE,
					       &out);
	check(ret == 0 && out == page,
	      "accepts a normal page-sized BAR", "unexpected rejection");

	out = 0;
	ret = everlive_vfio_validate_bar0_size(bar, bar, page,
					       EVERLIVE_VFIO_BAR0_MAX_SIZE,
					       &out);
	check(ret == 0 && out == bar,
	      "accepts matching page-aligned sizes", "unexpected rejection");

	out = 0;
	ret = everlive_vfio_validate_bar0_size(0, bar, page,
					       EVERLIVE_VFIO_BAR0_MAX_SIZE,
					       &out);
	check(ret == -EINVAL, "rejects zero VFIO size", "expected -EINVAL");

	out = 0;
	ret = everlive_vfio_validate_bar0_size(bar, 0, page,
					       EVERLIVE_VFIO_BAR0_MAX_SIZE,
					       &out);
	check(ret == -EINVAL, "rejects zero sysfs size", "expected -EINVAL");

	out = 0;
	ret = everlive_vfio_validate_bar0_size(bar + 1, bar, page,
					       EVERLIVE_VFIO_BAR0_MAX_SIZE,
					       &out);
	check(ret == -EINVAL, "rejects non-page-aligned VFIO size",
	      "expected -EINVAL");

	out = 0;
	ret = everlive_vfio_validate_bar0_size(bar, bar + 1, page,
					       EVERLIVE_VFIO_BAR0_MAX_SIZE,
					       &out);
	check(ret == -EINVAL, "rejects non-page-aligned sysfs size",
	      "expected -EINVAL");

	out = 0;
	ret = everlive_vfio_validate_bar0_size(EVERLIVE_VFIO_BAR0_MAX_SIZE,
					       EVERLIVE_VFIO_BAR0_MAX_SIZE + page,
					       page,
					       EVERLIVE_VFIO_BAR0_MAX_SIZE,
					       &out);
	check(ret == -E2BIG, "rejects an absurdly large BAR",
	      "expected -E2BIG");

	out = 0;
	ret = everlive_vfio_validate_bar0_size(bar, bar / 2, page,
					       EVERLIVE_VFIO_BAR0_MAX_SIZE,
					       &out);
	check(ret == -EINVAL,
	      "rejects VFIO size larger than sysfs size", "expected -EINVAL");

	out = 0;
	ret = everlive_vfio_validate_bar0_size(bar / 2, bar, page,
					       EVERLIVE_VFIO_BAR0_MAX_SIZE,
					       &out);
	check(ret == 0 && out == bar / 2,
	      "accepts a VFIO window smaller than sysfs",
	      "unexpected rejection");

	out = 0;
	ret = everlive_vfio_validate_bar0_size(bar, bar, page,
					       EVERLIVE_VFIO_BAR0_MAX_SIZE,
					       NULL);
	check(ret == -EINVAL, "rejects a NULL output pointer",
	      "expected -EINVAL");

	out = 0;
	ret = everlive_vfio_validate_bar0_size(bar, bar, 0,
					       EVERLIVE_VFIO_BAR0_MAX_SIZE,
					       &out);
	check(ret == -EINVAL, "rejects a zero page size", "expected -EINVAL");
}

static void write_text_file(const char *dir, const char *name,
			    const char *content)
{
	char path[512];
	FILE *f;

	snprintf(path, sizeof(path), "%s/%s", dir, name);
	f = fopen(path, "w");
	if (f) {
		fputs(content, f);
		fclose(f);
	}
}

static int custom_find_missing(void *user, char *out_bdf, size_t max_len,
			       int *out_group)
{
	(void)user;
	(void)out_bdf;
	(void)max_len;
	(void)out_group;
	return -ENODEV;
}

static int custom_find_hit(void *user, char *out_bdf, size_t max_len,
			   int *out_group)
{
	(void)user;
	snprintf(out_bdf, max_len, "0000:99:00.0");
	if (out_group)
		*out_group = 42;
	return 0;
}

static void test_sysfs_resolve_and_init_errors(void)
{
	char tmpl[] = "/tmp/everlive-vfio-test-XXXXXX";
	char *root;
	char dev_gc570d[128];
	char dev_gc573[128];
	char link_target[256];
	char res_path[256];
	char bdf[64];
	int group = -1;
	size_t bar_size = 0;
	struct captured_logs logs = { 0 };
	struct everlive_vfio_ctx ctx;
	int ret;

	printf("\n--- everlive_vfio: sysfs, resolve, and init errors ---\n");

	root = mkdtemp(tmpl);
	check(root != NULL, "create fake sysfs root", "mkdtemp failed");
	if (!root)
		return;

	snprintf(dev_gc570d, sizeof(dev_gc570d), "%s/0000:01:00.0", root);
	snprintf(dev_gc573, sizeof(dev_gc573), "%s/0000:02:00.0", root);
	mkdir(dev_gc570d, 0755);
	mkdir(dev_gc573, 0755);

	/* 1461:0054 subsys 5700 (GC570D) without iommu_group; subsys 5730 (GC573) with group 17. */
	write_text_file(dev_gc570d, "vendor", "0x1461\n");
	write_text_file(dev_gc570d, "device", "0x0054\n");
	write_text_file(dev_gc570d, "subsystem_device", "0x5700\n");

	write_text_file(dev_gc573, "vendor", "0x1461\n");
	write_text_file(dev_gc573, "device", "0x0054\n");
	write_text_file(dev_gc573, "subsystem_device", "0x5730\n");
	write_text_file(dev_gc573, "resource",
			"0x00000000f0000000 0x00000000f0ffffff 0x0000000000040200\n");
	snprintf(link_target, sizeof(link_target), "%s/iommu_group", dev_gc573);
	check(symlink("/sys/kernel/iommu_groups/17", link_target) == 0,
	      "create fake iommu_group symlink", "symlink failed");

	/* resource0 fallback on gc570d device. */
	snprintf(res_path, sizeof(res_path), "%s/resource0", dev_gc570d);
	{
		int fd = open(res_path, O_CREAT | O_RDWR, 0600);

		check(fd >= 0 && ftruncate(fd, 8192) == 0,
		      "create fake resource0 file", "open/ftruncate failed");
		if (fd >= 0)
			close(fd);
	}

	check(everlive_vfio_read_iommu_group("0000:02:00.0", root) == 17,
	      "read_iommu_group parses symlink group 17", "wrong group");
	check(everlive_vfio_read_iommu_group("0000:01:00.0", root) == -1,
	      "read_iommu_group returns -1 when missing", "expected -1");
	check(everlive_vfio_read_iommu_group(NULL, root) == -1,
	      "read_iommu_group rejects NULL bdf", "expected -1");

	ret = everlive_vfio_read_sysfs_bar0_size("0000:02:00.0", root,
						 &bar_size);
	check(ret == 0 && bar_size == 16UL * 1024 * 1024,
	      "read_sysfs_bar0_size parses resource file", "wrong size");

	ret = everlive_vfio_read_sysfs_bar0_size("0000:01:00.0", root,
						 &bar_size);
	check(ret == 0 && bar_size == 8192,
	      "read_sysfs_bar0_size falls back to resource0", "wrong size");

	ret = everlive_vfio_read_sysfs_bar0_size("0000:99:00.0", root,
						 &bar_size);
	check(ret == -ENODATA,
	      "read_sysfs_bar0_size returns -ENODATA when missing",
	      "expected -ENODATA");

	/* Slug-based auto-discovery isolates GC573 from GC570D. */
	struct everlive_vfio_ops gc573_test_ops = {
		.model_slug = "gc573",
		.sysfs_pci_root = root,
		.log = capture_log,
		.user = &logs,
	};
	memset(bdf, 0, sizeof(bdf));
	ret = everlive_vfio_resolve(NULL, &gc573_test_ops, bdf, sizeof(bdf),
				    &group);
	check(ret == 0 && strcmp(bdf, "0000:02:00.0") == 0 && group == 17,
	      "resolve selects gc573 and skips gc570d", "wrong device");

	/* Explicit BDF resolve. */
	ret = everlive_vfio_resolve("0000:02:00.0", &gc573_test_ops, bdf,
				    sizeof(bdf), &group);
	check(ret == 0 && group == 17,
	      "resolve with explicit BDF reads iommu_group", "wrong group");

	/* Missing slug logs error and returns -ENODEV. */
	struct everlive_vfio_ops missing_ops = {
		.model_slug = "gc575",
		.not_found_msg = "No GC575 present",
		.sysfs_pci_root = root,
		.log = capture_log,
		.user = &logs,
	};
	logs.count = 0;
	ret = everlive_vfio_resolve(NULL, &missing_ops, bdf, sizeof(bdf),
				    &group);
	check(ret == -ENODEV && logs.count == 1 &&
	      strcmp(logs.last_msg, "No GC575 present") == 0,
	      "resolve logs custom not_found_msg on -ENODEV",
	      "unexpected resolve result");

	/* Custom find_device callback hit & miss. */
	struct everlive_vfio_ops cb_ops = {
		.not_found_msg = "Custom callback miss",
		.find_device = custom_find_missing,
		.log = capture_log,
		.user = &logs,
	};
	ret = everlive_vfio_resolve(NULL, &cb_ops, bdf, sizeof(bdf), &group);
	check(ret == -ENODEV, "resolve forwards custom find_device miss",
	      "expected -ENODEV");

	cb_ops.find_device = custom_find_hit;
	ret = everlive_vfio_resolve(NULL, &cb_ops, bdf, sizeof(bdf), &group);
	check(ret == 0 && strcmp(bdf, "0000:99:00.0") == 0 && group == 42,
	      "resolve forwards custom find_device hit", "expected 0000:99:00.0");

	/* init() error paths. */
	check(everlive_vfio_init(NULL, NULL, NULL) == -EINVAL,
	      "init rejects NULL ctx", "expected -EINVAL");

	ret = everlive_vfio_init(&ctx, "0000:01:00.0", &gc573_test_ops);
	check(ret == -ENODEV,
	      "init rejects device with no IOMMU group", "expected -ENODEV");

	/* Clean up temp sysfs tree. */
	unlink(res_path);
	unlink(link_target);
	{
		char p[256];
		const char *files[] = { "vendor", "device", "subsystem_device",
					"resource" };
		for (size_t i = 0; i < sizeof(files) / sizeof(files[0]); i++) {
			snprintf(p, sizeof(p), "%s/%s", dev_gc570d, files[i]);
			unlink(p);
			snprintf(p, sizeof(p), "%s/%s", dev_gc573, files[i]);
			unlink(p);
		}
	}
	rmdir(dev_gc570d);
	rmdir(dev_gc573);
	rmdir(root);
}

static void test_gc573_wrapper_smoke(void)
{
	struct gc573_vfio_ctx ctx;
	size_t out = 0;

	printf("\n--- gc573_vfio thin wrapper smoke test ---\n");

	gc573_vfio_ctx_init(&ctx);
	check(ctx.container_fd == -1 && ctx.group_fd == -1 &&
	      ctx.device_fd == -1 && ctx.irq_efd == -1,
	      "gc573_vfio_ctx_init initializes closed context",
	      "unexpected initial fd");
	check(strcmp(gc573_vfio_ops()->model_slug, "gc573") == 0 &&
	      strcmp(gc573_vfio_ops()->log_tag, "GC573-USER") == 0,
	      "gc573_vfio_ops preserves GC573 slug and log tag",
	      "ops mismatch");
	check(gc573_vfio_validate_bar0_size(TEST_PAGE_SIZE, TEST_PAGE_SIZE,
					    TEST_PAGE_SIZE,
					    GC573_VFIO_BAR0_MAX_SIZE,
					    &out) == 0 &&
	      out == TEST_PAGE_SIZE,
	      "gc573_vfio_validate_bar0_size delegates to core",
	      "validation failed");
	gc573_vfio_irq_lock(&ctx);
	gc573_vfio_irq_unlock(&ctx);
	gc573_vfio_cleanup(&ctx);
}

int main(void)
{
	printf("=== EverLive shared VFIO lifecycle/BAR0 tests ===\n");

	test_teardown("cleanup");
	test_teardown("prepare_inherit");
	test_fd_and_bar_lifecycle();
	test_dma_and_irq_error_paths();
	test_injected_unmap_failure();
	test_bar0_validation();
	test_sysfs_resolve_and_init_errors();
	test_gc573_wrapper_smoke();

	if (failures) {
		printf("\neverlive_vfio: %d failure(s)\n", failures);
		return 1;
	}
	printf("\neverlive_vfio: all tests passed\n");
	return 0;
}
