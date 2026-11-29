// SPDX-License-Identifier: GPL-2.0-only
/*
 * fuzz_osd_utf8.c — libFuzzer harness for the bounded UTF-8 stepper.
 *
 * The OSD walks caller-supplied strings one glyph at a time and elides long
 * text by repeatedly backing up over continuation bytes.  Both directions are
 * fuzzed here: every offset inside the NUL-terminated copy is stepped forward,
 * the full string is walked to the terminator, and elide_text()'s truncation
 * loop is replayed against a range of output buffer sizes.
 */

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include "everlive_utf8.h"

#define ARRAY_SIZE(a) (sizeof(a) / sizeof((a)[0]))

static void fail(const char *what)
{
	fprintf(stderr, "fuzz_osd_utf8: invariant violated: %s\n", what);
	abort();
}

/* The renderer measures glyph widths; the fuzzer only cares about the
 * truncation boundary, so byte length is a sufficient monotonic stand-in. */
static int fake_text_width(const char *text)
{
	return (int)strlen(text);
}

/*
 * Byte-for-byte copy of the truncation loop in elide_text(), with the font
 * metrics replaced by fake_text_width().  The ellipsis is only appended when
 * it fits, and the result must always stay NUL-terminated.
 */
static void elide_text_sim(const char *text, char *out, size_t out_size,
			   int max_width)
{
	static const char ellipsis[] = "\xE2\x80\xA6";
	size_t len;
	int ellipsis_w;

	if (!out || out_size == 0)
		return;
	if (!text) {
		out[0] = '\0';
		return;
	}
	snprintf(out, out_size, "%s", text);
	if (max_width <= 0 || fake_text_width(out) <= max_width)
		return;

	ellipsis_w = fake_text_width(ellipsis);
	len = strlen(out);
	while (len > 0) {
		len = everlive_utf8_prev(out, len);
		out[len] = '\0';
		if (fake_text_width(out) + ellipsis_w <= max_width) {
			if (strlen(out) + sizeof(ellipsis) <= out_size)
				strcat(out, ellipsis);
			return;
		}
	}
	out[0] = '\0';
}

static void exercise_forward(const char *text, size_t size)
{
	const size_t len = strlen(text);
	const char *p = text;
	size_t consumed = 0;

	/* Walking the production renderer must land exactly on the NUL. */
	while (*p) {
		size_t n = everlive_utf8_next(p);

		if (n == 0)
			fail("decoder returned 0 before the terminator");
		if (n > len - consumed)
			fail("decoder stepped past the terminator");
		consumed += n;
		if (consumed > len)
			fail("decoder over-consumed the string");
		p += n;
	}
	if (p != text + len)
		fail("walker did not land on the terminating NUL");

	/* Start a decode at every byte, including a lead immediately before the
	 * NUL and bytes beyond an embedded NUL. */
	for (size_t i = 0; i < size; i++) {
		size_t n = everlive_utf8_next(text + i);

		if (text[i] == '\0') {
			if (n != 0)
				fail("decoder returned a length at NUL");
			continue;
		}
		if (n == 0)
			fail("decoder returned 0 before NUL");
		if (n > size - i)
			fail("decoder stepped beyond the allocation");
	}

	(void)everlive_utf8_next(NULL);
}

static void exercise_backward(const char *text, size_t size)
{
	const size_t len = strlen(text);

	for (size_t i = 0; i <= len; i++) {
		size_t prev = everlive_utf8_prev(text, i);

		if (prev > i)
			fail("backward stepper moved forward");
		if (i == 0 && prev != 0)
			fail("backward stepper left the empty prefix");
		if (i > 0 && prev == i)
			fail("backward stepper made no progress");
	}

	/* The helper must ignore bytes beyond an embedded NUL only insofar as
	 * the caller passes an explicit length; passing @size is still in-bounds. */
	(void)everlive_utf8_prev(text, size);
	(void)everlive_utf8_prev(NULL, 64);
}

static void exercise_elide(const char *text, const uint8_t *data, size_t size)
{
	static const size_t out_sizes[] = { 1, 2, 3, 4, 8, 16, 64, 256 };
	char out[256];

	for (size_t i = 0; i < ARRAY_SIZE(out_sizes); i++) {
		size_t outsz = out_sizes[i];
		int max_width;

		if (outsz > sizeof(out))
			outsz = sizeof(out);
		max_width = size > i ? (int)data[i] : (int)strlen(text);

		memset(out, 0xa5, sizeof(out));
		elide_text_sim(text, out, outsz, max_width);
		if (memchr(out, '\0', outsz) == NULL)
			fail("elided text is not NUL-terminated");
		if (strlen(out) >= outsz)
			fail("elided text overran its buffer");
	}

	elide_text_sim(NULL, out, sizeof(out), 0);
	elide_text_sim(text, NULL, sizeof(out), 0);
	elide_text_sim(text, out, 0, 0);
}

int LLVMFuzzerTestOneInput(const uint8_t *data, size_t size)
{
	char *text;

	if (!data)
		return 0;

	text = malloc(size + 1);
	if (!text)
		return 0;
	memcpy(text, data, size);
	text[size] = '\0';

	exercise_forward(text, size);
	exercise_backward(text, size);
	exercise_elide(text, data, size);

	free(text);
	return 0;
}
