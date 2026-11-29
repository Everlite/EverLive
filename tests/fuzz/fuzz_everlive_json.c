// SPDX-License-Identifier: GPL-2.0-only
/*
 * fuzz_everlive_json.c — libFuzzer harness for the flat JSON-RPC scanners.
 *
 * The wire protocol is newline-delimited JSON-RPC 2.0.  Every getter takes a
 * NUL-terminated document, so the fuzz input is copied into a heap buffer with
 * a trailing NUL and then fed to the full public surface with a mix of fixed
 * and fuzzed keys plus deliberately tiny output buffers.
 */

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include "everlive_json.h"

#define ARRAY_SIZE(a) (sizeof(a) / sizeof((a)[0]))

static void fail(const char *what)
{
	fprintf(stderr, "fuzz_everlive_json: invariant violated: %s\n", what);
	abort();
}

/* Every formatter promises a terminator inside the buffer. */
static void expect_terminated(const char *buf, size_t size)
{
	if (size == 0)
		return;
	if (memchr(buf, '\0', size) == NULL)
		fail("output buffer is not NUL-terminated");
}

/* Build a short, printable key from the front of the input.  Static keys cover
 * the protocol fields; fuzzed keys reach the token-matching edge cases. */
static void make_fuzzed_key(const uint8_t *data, size_t size, char *key,
			    size_t keysz)
{
	size_t n = size < keysz - 1 ? size : keysz - 1;

	for (size_t i = 0; i < n; i++) {
		unsigned char c = data[i];

		/* Keep the key a plausible JSON field name; a stray NUL would
		 * hide the rest of the buffer from strlen(). */
		key[i] = (c == '\0') ? 'x' : (char)c;
	}
	key[n] = '\0';
}

static void exercise_getters(const char *doc, const char *key)
{
	static const size_t out_sizes[] = { 0, 1, 2, 3, 8, 16, 64, 256 };
	char out[256];
	long lval;
	double dval;
	bool bval;

	for (size_t i = 0; i < ARRAY_SIZE(out_sizes); i++) {
		size_t outsz = out_sizes[i];

		memset(out, 0xa5, sizeof(out));
		(void)everlive_json_get_string(doc, key, out, outsz);
		memset(out, 0xa5, sizeof(out));
		(void)everlive_json_get_raw(doc, key, out, outsz);
		memset(out, 0xa5, sizeof(out));
		(void)everlive_json_find_value(doc, key, out, outsz);
	}

	(void)everlive_json_get_long(doc, key, &lval);
	(void)everlive_json_get_double(doc, key, &dval);
	(void)everlive_json_get_bool(doc, key, &bval);
	(void)everlive_json_has_top_level_key(doc, key);

	/* NULL arguments are part of the contract and must not crash. */
	(void)everlive_json_get_string(NULL, key, out, sizeof(out));
	(void)everlive_json_get_raw(doc, NULL, out, sizeof(out));
	(void)everlive_json_get_long(doc, key, NULL);
	(void)everlive_json_get_double(doc, key, NULL);
	(void)everlive_json_get_bool(doc, key, NULL);
	(void)everlive_json_find_value(NULL, key, out, sizeof(out));
	(void)everlive_json_has_top_level_key(doc, NULL);
	(void)everlive_json_has_top_level_key(doc, "");
}

static void exercise_formatters(const char *src, const uint8_t *data,
				size_t size)
{
	static const size_t dst_sizes[] = { 0, 1, 2, 3, 4, 8, 16, 48, 64, 256 };
	char dst[256];
	char id[EVERLIVE_JSON_ID_MAX + 1];

	for (size_t i = 0; i < ARRAY_SIZE(dst_sizes); i++) {
		size_t dstsz = dst_sizes[i];

		memset(dst, 0xa5, sizeof(dst));
		everlive_json_escape_into(dst, dstsz, src);
		expect_terminated(dst, dstsz);

		memset(dst, 0xa5, sizeof(dst));
		everlive_json_escape_into(dst, dstsz, NULL);
		expect_terminated(dst, dstsz);

		memset(dst, 0xa5, sizeof(dst));
		everlive_json_format_id(dst, dstsz, src);
		expect_terminated(dst, dstsz);
	}

	/* NULL destination is documented as a no-op. */
	everlive_json_escape_into(NULL, 64, src);
	everlive_json_format_id(NULL, 64, src);

	/* Fixed ids cover canonical integers, quoted strings and "null". */
	everlive_json_format_id(dst, sizeof(dst), NULL);
	everlive_json_format_id(dst, sizeof(dst), "");
	everlive_json_format_id(dst, sizeof(dst), "null");
	everlive_json_format_id(dst, sizeof(dst), "0");
	everlive_json_format_id(dst, sizeof(dst), "-42");
	everlive_json_format_id(dst, sizeof(dst), "007");
	everlive_json_format_id(dst, sizeof(dst), "\"quoted\\\"id\"");
	everlive_json_format_id(dst, 3, "\"quoted\\\"id\"");
	everlive_json_format_id(dst, 2, "\"quoted\\\"id\"");

	/* An over-long id is truncated into the internal scratch buffer. */
	memset(id, '"', sizeof(id));
	id[sizeof(id) - 1] = '\0';
	everlive_json_format_id(dst, sizeof(dst), id);

	/* Derive an id from the raw input too, without the terminator. */
	{
		size_t n = size < sizeof(id) - 1 ? size : sizeof(id) - 1;

		memcpy(id, data, n);
		id[n] = '\0';
		everlive_json_format_id(dst, sizeof(dst), id);
	}
}

int LLVMFuzzerTestOneInput(const uint8_t *data, size_t size)
{
	static const char *const keys[] = {
		"method", "id", "params", "error", "result", "jsonrpc", "",
	};
	char *doc;
	char fuzzed_key[32];
	size_t len;

	if (!data)
		return 0;

	/*
	 * Clamp the copy to the documented input limit.  A document at exactly
	 * EVERLIVE_JSON_MAX_INPUT bytes still reaches the scanner's rejection
	 * path because the getters compare strlen() against the limit.
	 */
	len = size > (size_t)EVERLIVE_JSON_MAX_INPUT ? (size_t)EVERLIVE_JSON_MAX_INPUT : size;
	doc = malloc(len + 1);
	if (!doc)
		return 0;
	memcpy(doc, data, len);
	doc[len] = '\0';

	for (size_t i = 0; i < ARRAY_SIZE(keys); i++)
		exercise_getters(doc, keys[i]);

	make_fuzzed_key(data, size, fuzzed_key, sizeof(fuzzed_key));
	exercise_getters(doc, fuzzed_key);

	exercise_formatters(doc, data, len);

	free(doc);
	return 0;
}
