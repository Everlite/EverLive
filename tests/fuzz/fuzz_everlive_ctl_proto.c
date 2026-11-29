// SPDX-License-Identifier: GPL-2.0-only
/*
 * fuzz_everlive_ctl_proto.c — libFuzzer harness for everlive-ctl request
 * serialization and validation helpers.
 *
 * The input is copied into a NUL-terminated string which is then reused as a
 * method, a params object, a response body and a numeric/hex argument.  Every
 * formatter is also driven with tiny output buffers so truncation handling is
 * covered.
 */

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include "everlive_ctl.h"

#define ARRAY_SIZE(a) (sizeof(a) / sizeof((a)[0]))

static void fail(const char *what)
{
	fprintf(stderr, "fuzz_everlive_ctl_proto: invariant violated: %s\n",
		what);
	abort();
}

static void expect_terminated(const char *buf, size_t size)
{
	if (size == 0)
		return;
	if (memchr(buf, '\0', size) == NULL)
		fail("output buffer is not NUL-terminated");
}

static void exercise_request(const char *method, const char *params)
{
	static const size_t out_sizes[] = { 0, 1, 2, 3, 8, 64, 512 };
	char out[512];

	for (size_t i = 0; i < ARRAY_SIZE(out_sizes); i++) {
		size_t outsz = out_sizes[i];
		int ret;

		memset(out, 0xa5, sizeof(out));
		ret = everlive_ctl_build_request(method, params, out, outsz);
		if (ret == 0)
			expect_terminated(out, outsz);
	}

	(void)everlive_ctl_build_request(NULL, params, out, sizeof(out));
	(void)everlive_ctl_build_request(method, NULL, out, sizeof(out));
	(void)everlive_ctl_build_request(method, params, NULL, sizeof(out));
	(void)everlive_ctl_build_request(method, params, out, 0);
}

static void exercise_numbers(const char *value, const uint8_t *data,
			     size_t size)
{
	static const size_t out_sizes[] = { 0, 1, 2, 3, 8, 32, 256 };
	char out[256];
	unsigned long rgb = 0;
	double parsed = 0.0;
	double derived = 0.0;

	(void)everlive_ctl_parse_double(value, &parsed);
	(void)everlive_ctl_parse_hex_rgb(value, &rgb);

	if (size >= sizeof(derived))
		memcpy(&derived, data, sizeof(derived));
	else if (size > 0) {
		/* Short inputs still influence the formatter value. */
		derived = (double)data[0] / 7.0;
	}

	for (size_t i = 0; i < ARRAY_SIZE(out_sizes); i++) {
		size_t outsz = out_sizes[i];
		int ret;

		memset(out, 0xa5, sizeof(out));
		ret = everlive_ctl_format_exposure(derived, out, outsz);
		if (ret == 0)
			expect_terminated(out, outsz);

		memset(out, 0xa5, sizeof(out));
		ret = everlive_ctl_format_volume(parsed, out, outsz);
		if (ret == 0)
			expect_terminated(out, outsz);

		memset(out, 0xa5, sizeof(out));
		ret = everlive_ctl_format_led(rgb, out, outsz);
		if (ret == 0)
			expect_terminated(out, outsz);
	}

	/* Explicitly cover both sides of the LED range check. */
	(void)everlive_ctl_format_led(rgb & 0xffffffUL, out, sizeof(out));
	(void)everlive_ctl_format_led(rgb | 0x1000000UL, out, sizeof(out));

	/* Special numeric values that strtod() accepts but JSON does not. */
	(void)everlive_ctl_format_exposure(0.0, out, sizeof(out));
	(void)everlive_ctl_format_volume(0.0, out, sizeof(out));
	(void)everlive_ctl_format_volume(150.0, out, sizeof(out));
	(void)everlive_ctl_format_volume(-1.0, out, sizeof(out));
}

int LLVMFuzzerTestOneInput(const uint8_t *data, size_t size)
{
	static const char *const methods[] = {
		"status.get", "hotplug", "hdr.exposure", "volume.set",
		"led.set", "",
	};
	char *text;
	size_t len;

	if (!data)
		return 0;

	/* Keep the derived strings small enough for the fixed test buffers. */
	len = size > 4095 ? 4095 : size;
	text = malloc(len + 1);
	if (!text)
		return 0;
	memcpy(text, data, len);
	text[len] = '\0';

	for (size_t i = 0; i < ARRAY_SIZE(methods); i++) {
		exercise_request(methods[i], text);
		exercise_request(text, methods[i]);
	}
	exercise_request(text, text);

	(void)everlive_ctl_response_has_error(text);
	(void)everlive_ctl_response_has_error(NULL);

	exercise_numbers(text, data, size);

	for (size_t i = 0; i < ARRAY_SIZE(methods); i++)
		(void)everlive_ctl_parse_double(methods[i], &(double){ 0 });

	free(text);
	return 0;
}
