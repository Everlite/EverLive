// SPDX-License-Identifier: GPL-2.0-only
/*
 * test_compat.c — Unit tests for shared everlive_compat.h and third_party/font8x8.h.
 */

#include "everlive_compat.h"
#include "third_party/font8x8.h"

#include <endian.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include <time.h>
#include <unistd.h>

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

static uint64_t mono_ns(void)
{
	struct timespec ts;

	clock_gettime(CLOCK_MONOTONIC, &ts);
	return (uint64_t)ts.tv_sec * 1000000000ULL + (uint64_t)ts.tv_nsec;
}

static int bump(int *val)
{
	(*val)++;
	return *val;
}

static void test_bit_and_math_macros(void)
{
	int arr[5] = { 10, 20, 30, 40, 50 };
	int a = 2;
	int b = 6;
	int v = 11;
	int lo = -1;
	int hi = 9;
	int min_res;
	int max_res;
	int clamp_res;

	printf("\n--- bit/array/math macros ---\n");
	check(BIT(0) == 1UL, "BIT(0) == 1", "unexpected value");
	check(BIT(31) == (1UL << 31), "BIT(31)", "unexpected value");
	check(GENMASK(3, 0) == 0xFUL, "GENMASK(3, 0) == 0xF", "unexpected mask");
	check(GENMASK(7, 4) == 0xF0UL, "GENMASK(7, 4) == 0xF0", "unexpected mask");
	check(GENMASK(63, 60) == (0xFUL << 60), "GENMASK(63, 60)", "unexpected mask");
	check(ARRAY_SIZE(arr) == 5U, "ARRAY_SIZE == 5", "unexpected size");

	min_res = min(bump(&a), bump(&b));
	check(min_res == 3 && a == 3 && b == 7,
	      "min() evaluates arguments once", "double evaluation or wrong result");
	max_res = max(bump(&a), bump(&b));
	check(max_res == 8 && a == 4 && b == 8,
	      "max() evaluates arguments once", "double evaluation or wrong result");
	clamp_res = clamp(bump(&v), bump(&lo), bump(&hi));
	check(clamp_res == 10 && v == 12 && lo == 0 && hi == 10,
	      "clamp() evaluates arguments once", "double evaluation or wrong result");
	check(clamp(-5, -2, 10) == -2, "clamp() lower bound", "unexpected value");
	check(clamp(4, -2, 10) == 4, "clamp() in-range", "unexpected value");
}

static void test_kernel_types(void)
{
	_Static_assert(sizeof(u8) == 1 && sizeof(s8) == 1, "u8/s8 must be 1 byte");
	_Static_assert(sizeof(u16) == 2 && sizeof(s16) == 2, "u16/s16 must be 2 bytes");
	_Static_assert(sizeof(u32) == 4 && sizeof(s32) == 4, "u32/s32 must be 4 bytes");
	_Static_assert(sizeof(u64) == 8 && sizeof(s64) == 8, "u64/s64 must be 8 bytes");
	_Static_assert(sizeof(dma_addr_t) == 8, "dma_addr_t must be 8 bytes");
	_Static_assert(sizeof(resource_size_t) == 8, "resource_size_t must be 8 bytes");
	_Static_assert((s8)-1 < 0, "s8 must be signed");
	_Static_assert((s16)-1 < 0, "s16 must be signed");
	_Static_assert((s32)-1 < 0, "s32 must be signed");
	_Static_assert((s64)-1 < 0, "s64 must be signed");
	_Static_assert((u8)-1 > 0, "u8 must be unsigned");
	_Static_assert((u16)-1 > 0, "u16 must be unsigned");
	_Static_assert((u32)-1 > 0, "u32 must be unsigned");
	_Static_assert((u64)-1 > 0, "u64 must be unsigned");

	printf("\n--- kernel integer aliases ---\n");
	check(true, "u8..u64, s8..s64, dma_addr_t, resource_size_t static assertions",
	      NULL);
}

static void test_mmio_accessors(void)
{
	u8 buf8 = 0;
	u16 buf16 = 0;
	u32 buf32 = 0;

	printf("\n--- MMIO accessors ---\n");
	writeb(0xA5U, &buf8);
	check(readb(&buf8) == 0xA5U, "writeb/readb roundtrip", "value mismatch");

	writew(0xBEEFU, &buf16);
	check(buf16 == htole16(0xBEEFU) && readw(&buf16) == 0xBEEFU,
	      "writew/readw little-endian roundtrip", "value mismatch");

	writel(0xCAFEBABEU, &buf32);
	check(buf32 == htole32(0xCAFEBABEU) && readl(&buf32) == 0xCAFEBABEU,
	      "writel/readl little-endian roundtrip", "value mismatch");
}

static void test_sleep_and_mutex(void)
{
	uint64_t t0;
	uint64_t t1;
	mutex_t mtx;

	printf("\n--- sleep helpers & mutex wrapper ---\n");
	t0 = mono_ns();
	udelay(100);
	usleep_range(100, 200);
	msleep(1);
	t1 = mono_ns();
	check(t1 > t0, "udelay/usleep_range/msleep advance monotonic clock",
	      "clock did not advance");

	check(mutex_init(&mtx) == 0, "mutex_init", "init failed");
	check(mutex_lock(&mtx) == 0, "mutex_lock", "lock failed");
	check(mutex_unlock(&mtx) == 0, "mutex_unlock", "unlock failed");
	check(mutex_destroy(&mtx) == 0, "mutex_destroy", "destroy failed");
}

static void test_log_prefixes(void)
{
	int out_pipe[2];
	int err_pipe[2];
	int saved_out;
	int saved_err;
	char out_buf[512];
	char err_buf[512];
	ssize_t n_out;
	ssize_t n_err;

	printf("\n--- log prefix formatting ---\n");
	fflush(stdout);
	fflush(stderr);

	if (pipe(out_pipe) != 0 || pipe(err_pipe) != 0) {
		check(false, "pipe() for log capture", "pipe failed");
		return;
	}

	saved_out = dup(STDOUT_FILENO);
	saved_err = dup(STDERR_FILENO);
	if (saved_out < 0 || saved_err < 0) {
		if (saved_out >= 0)
			close(saved_out);
		if (saved_err >= 0)
			close(saved_err);
		close(out_pipe[0]);
		close(out_pipe[1]);
		close(err_pipe[0]);
		close(err_pipe[1]);
		check(false, "dup() for log capture", "dup failed");
		return;
	}
	dup2(out_pipe[1], STDOUT_FILENO);
	dup2(err_pipe[1], STDERR_FILENO);
	close(out_pipe[1]);
	close(err_pipe[1]);

	pr_info("hello %d", 1);
	pr_warn("caution %s", "two");
	pr_err("fault %x", 3);
	pr_debug("hidden %d", 4);
	dev_info(NULL, "dev %s", "info");
	dev_warn(NULL, "dev %s", "warn");
	dev_err(NULL, "dev %s", "err");
	dev_dbg(NULL, "dev %s", "dbg");

	fflush(stdout);
	fflush(stderr);
	dup2(saved_out, STDOUT_FILENO);
	dup2(saved_err, STDERR_FILENO);
	close(saved_out);
	close(saved_err);

	n_out = read(out_pipe[0], out_buf, sizeof(out_buf) - 1);
	n_err = read(err_pipe[0], err_buf, sizeof(err_buf) - 1);
	close(out_pipe[0]);
	close(err_pipe[0]);

	out_buf[n_out > 0 ? n_out : 0] = '\0';
	err_buf[n_err > 0 ? n_err : 0] = '\0';

	check(strcmp(out_buf,
		     "[TEST-COMPAT] hello 1\n"
		     "[TEST-COMPAT][WARN] caution two\n"
		     "[TEST-COMPAT] dev info\n"
		     "[TEST-COMPAT][WARN] dev warn\n") == 0,
	      "pr_info/pr_warn/dev_info/dev_warn golden prefixes",
	      out_buf);
	check(strcmp(err_buf,
		     "[TEST-COMPAT][ERROR] fault 3\n"
		     "[TEST-COMPAT][ERROR] dev err\n") == 0,
	      "pr_err/dev_err golden prefixes",
	      err_buf);
}

static void test_font8x8_table(void)
{
	unsigned int row;
	uint8_t space_or = 0;
	uint8_t a_or = 0;

	printf("\n--- canonical third_party/font8x8.h ---\n");
	check(ARRAY_SIZE(font8x8_basic) == 128U,
	      "font8x8_basic has 128 ASCII glyphs", "unexpected glyph count");
	for (row = 0; row < 8U; row++) {
		space_or |= font8x8_basic[' '][row];
		a_or |= font8x8_basic['A'][row];
	}
	check(space_or == 0U, "space glyph is blank", "non-zero pixel in space");
	check(a_or != 0U, "'A' glyph is non-empty", "blank 'A' glyph");
}

int main(void)
{
	printf("=== EverLive compat & font8x8 tests ===\n");

	test_bit_and_math_macros();
	test_kernel_types();
	test_mmio_accessors();
	test_sleep_and_mutex();
	test_log_prefixes();
	test_font8x8_table();

	if (failures) {
		printf("\ntest_compat: %d failure(s)\n", failures);
		return 1;
	}
	printf("\ntest_compat: all tests passed\n");
	return 0;
}
