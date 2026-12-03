// SPDX-License-Identifier: GPL-2.0-only
/*
 * Unit tests for everlive_nosignal (procedural YUYV "NO HDMI SIGNAL" generator).
 */

#include <assert.h>
#include <errno.h>
#include <pthread.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include "everlive_nosignal.h"

static void check_bt601_and_contrast(const uint8_t *yuyv, unsigned int w,
				     unsigned int h, bool expect_contrast)
{
	uint8_t min_y = 255;
	uint8_t max_y = 0;
	size_t pixels = (size_t)w * h;

	for (size_t i = 0; i < pixels; i += 2U) {
		uint8_t y0 = yuyv[i * 2U + 0U];
		uint8_t u  = yuyv[i * 2U + 1U];
		uint8_t y1 = yuyv[i * 2U + 2U];
		uint8_t v  = yuyv[i * 2U + 3U];

		assert(y0 >= 16U && y0 <= 235U);
		assert(y1 >= 16U && y1 <= 235U);
		assert(u >= 16U && u <= 240U);
		assert(v >= 16U && v <= 240U);

		if (y0 < min_y)
			min_y = y0;
		if (y0 > max_y)
			max_y = y0;
		if (y1 < min_y)
			min_y = y1;
		if (y1 > max_y)
			max_y = y1;
	}

	if (expect_contrast)
		assert((unsigned int)(max_y - min_y) > 100U);
}

static void test_defaults_and_null_safety(void)
{
	struct everlive_no_signal empty = { .lock = PTHREAD_MUTEX_INITIALIZER };
	size_t bytes = 1234U;

	_Static_assert(EVERLIVE_NO_SIGNAL_DEFAULT_WIDTH == 1920U,
		       "default width must be 1920");
	_Static_assert(EVERLIVE_NO_SIGNAL_DEFAULT_HEIGHT == 1080U,
		       "default height must be 1080");

	assert(everlive_no_signal_ensure(NULL, 1920U, 1080U) == -EINVAL);
	assert(everlive_no_signal_frame(NULL, &bytes) == NULL);
	assert(everlive_no_signal_frame(NULL, NULL) == NULL);
	assert(everlive_no_signal_width(NULL) == 0U);
	assert(everlive_no_signal_height(NULL) == 0U);
	everlive_no_signal_destroy(NULL);

	assert(everlive_no_signal_frame(&empty, &bytes) == NULL);
	assert(bytes == 0U);
	assert(everlive_no_signal_width(&empty) == 0U);
	assert(everlive_no_signal_height(&empty) == 0U);
	everlive_no_signal_destroy(&empty);
}

static void test_invalid_geometry(void)
{
	struct everlive_no_signal ns = { .lock = PTHREAD_MUTEX_INITIALIZER };
	const void *before;
	size_t bytes = 0;

	assert(everlive_no_signal_ensure(&ns, 0U, 1080U) == -EINVAL);
	assert(everlive_no_signal_ensure(&ns, 14U, 1080U) == -EINVAL);
	assert(everlive_no_signal_ensure(&ns, 1920U, 14U) == -EINVAL);
	assert(everlive_no_signal_ensure(&ns, 17U, 16U) == -EINVAL);
	assert(everlive_no_signal_ensure(&ns, 1919U, 1080U) == -EINVAL);
	assert(everlive_no_signal_ensure(&ns, 7682U, 1080U) == -EINVAL);
	assert(everlive_no_signal_ensure(&ns, 1920U, 4322U) == -EINVAL);

	assert(everlive_no_signal_ensure(&ns, 320U, 240U) == 0);
	before = everlive_no_signal_frame(&ns, &bytes);
	assert(before != NULL);
	assert(bytes == (size_t)320U * 240U * 2U);

	/* Invalid ensure() must leave the cached frame intact. */
	assert(everlive_no_signal_ensure(&ns, 1919U, 1080U) == -EINVAL);
	assert(everlive_no_signal_ensure(&ns, 7682U, 1080U) == -EINVAL);
	assert(everlive_no_signal_frame(&ns, &bytes) == before);
	assert(bytes == (size_t)320U * 240U * 2U);
	assert(everlive_no_signal_width(&ns) == 320U);
	assert(everlive_no_signal_height(&ns) == 240U);

	everlive_no_signal_destroy(&ns);
}

static void test_caching_resize_and_destroy(void)
{
	static const struct {
		unsigned int w;
		unsigned int h;
		bool expect_contrast;
	} cases[] = {
		{ 1920U, 1080U, true },
		{ 1280U, 720U, true },
		{ 640U, 360U, true },
		{ 320U, 240U, true },
		{ 16U, 16U, false },
	};
	struct everlive_no_signal ns = { .lock = PTHREAD_MUTEX_INITIALIZER };
	const void *first_ptr;
	size_t bytes = 0;

	for (size_t i = 0; i < sizeof(cases) / sizeof(cases[0]); i++) {
		unsigned int w = cases[i].w;
		unsigned int h = cases[i].h;
		uint64_t gen_before = ns.generation;
		const void *p1;
		const void *p2;

		assert(everlive_no_signal_ensure(&ns, w, h) == 0);
		assert(ns.generation == gen_before + 1U);
		assert(everlive_no_signal_width(&ns) == w);
		assert(everlive_no_signal_height(&ns) == h);

		p1 = everlive_no_signal_frame(&ns, &bytes);
		assert(p1 != NULL);
		assert(bytes == (size_t)w * h * 2U);
		assert(everlive_no_signal_frame(&ns, NULL) == p1);

		/* Repeated ensure() with same geometry is a cached no-op. */
		assert(everlive_no_signal_ensure(&ns, w, h) == 0);
		assert(ns.generation == gen_before + 1U);
		p2 = everlive_no_signal_frame(&ns, &bytes);
		assert(p2 == p1);

		check_bt601_and_contrast((const uint8_t *)p1, w, h,
					 cases[i].expect_contrast);
	}

	everlive_no_signal_destroy(&ns);
	assert(ns.pixels == NULL);
	assert(everlive_no_signal_width(&ns) == 0U);
	assert(everlive_no_signal_height(&ns) == 0U);
	assert(everlive_no_signal_frame(&ns, &bytes) == NULL);
	assert(bytes == 0U);

	/* Can be reused after destroy(). */
	assert(everlive_no_signal_ensure(&ns, 640U, 360U) == 0);
	first_ptr = everlive_no_signal_frame(&ns, &bytes);
	assert(first_ptr != NULL);
	assert(bytes == (size_t)640U * 360U * 2U);
	everlive_no_signal_destroy(&ns);
}

static void test_determinism(void)
{
	struct everlive_no_signal a = { .lock = PTHREAD_MUTEX_INITIALIZER };
	struct everlive_no_signal b = { .lock = PTHREAD_MUTEX_INITIALIZER };
	size_t ba = 0;
	size_t bb = 0;
	const void *pa;
	const void *pb;

	assert(everlive_no_signal_ensure(&a, 640U, 360U) == 0);
	assert(everlive_no_signal_ensure(&b, 640U, 360U) == 0);

	pa = everlive_no_signal_frame(&a, &ba);
	pb = everlive_no_signal_frame(&b, &bb);
	assert(pa != NULL && pb != NULL);
	assert(ba == bb && ba == (size_t)640U * 360U * 2U);
	assert(memcmp(pa, pb, ba) == 0);

	everlive_no_signal_destroy(&a);
	everlive_no_signal_destroy(&b);
}

static void *worker_fn(void *arg)
{
	struct everlive_no_signal *ns = arg;

	for (int i = 0; i < 16; i++) {
		size_t bytes = 0;
		const void *p;

		assert(everlive_no_signal_ensure(ns, 640U, 360U) == 0);
		p = everlive_no_signal_frame(ns, &bytes);
		assert(p != NULL);
		assert(bytes == (size_t)640U * 360U * 2U);
	}
	return NULL;
}

static void test_concurrent_access(void)
{
	struct everlive_no_signal ns = { .lock = PTHREAD_MUTEX_INITIALIZER };
	pthread_t threads[4];

	for (size_t i = 0; i < 4U; i++)
		assert(pthread_create(&threads[i], NULL, worker_fn, &ns) == 0);

	for (size_t i = 0; i < 4U; i++)
		assert(pthread_join(threads[i], NULL) == 0);

	assert(everlive_no_signal_width(&ns) == 640U);
	assert(everlive_no_signal_height(&ns) == 360U);
	assert(ns.generation == 1U);
	everlive_no_signal_destroy(&ns);
}

int main(void)
{
	test_defaults_and_null_safety();
	test_invalid_geometry();
	test_caching_resize_and_destroy();
	test_determinism();
	test_concurrent_access();
	printf("test_nosignal: all assertions passed\n");
	return 0;
}
