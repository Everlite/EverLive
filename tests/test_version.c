// SPDX-License-Identifier: GPL-2.0-only
/*
 * test_version.c — Unit tests for libeverlive-core's uniform version formatter
 */

#include "everlive_version.h"

#include <assert.h>
#include <errno.h>
#include <stdio.h>
#include <string.h>
#include <unistd.h>

static void test_core_and_build_nonempty(void)
{
	const char *core = everlive_core_version();
	const char *build = everlive_build_id();

	assert(core && *core);
	assert(build && *build);
}

static void test_format_version_valid(void)
{
	char buf[256];
	char expected[256];
	int rc;

	rc = everlive_format_version(buf, sizeof(buf), "gc573_user_streamer",
				     "gc573", "2.0.3");
	assert(rc == 0);

	snprintf(expected, sizeof(expected),
		 "gc573_user_streamer 2.0.3 (card=gc573, core=%s, build=%s)",
		 everlive_core_version(), everlive_build_id());
	assert(strcmp(buf, expected) == 0);
}

static void test_format_version_validation(void)
{
	char buf[256];

	assert(everlive_format_version(NULL, sizeof(buf), "p", "c", "1.0.0") ==
	       -EINVAL);
	assert(everlive_format_version(buf, 0, "p", "c", "1.0.0") == -EINVAL);
	assert(everlive_format_version(buf, sizeof(buf), NULL, "c", "1.0.0") ==
	       -EINVAL);
	assert(everlive_format_version(buf, sizeof(buf), "", "c", "1.0.0") ==
	       -EINVAL);
	assert(everlive_format_version(buf, sizeof(buf), "p", NULL, "1.0.0") ==
	       -EINVAL);
	assert(everlive_format_version(buf, sizeof(buf), "p", "", "1.0.0") ==
	       -EINVAL);
	assert(everlive_format_version(buf, sizeof(buf), "p", "c", NULL) ==
	       -EINVAL);
	assert(everlive_format_version(buf, sizeof(buf), "p", "c", "") ==
	       -EINVAL);
}

static void test_format_version_truncation_boundary(void)
{
	char full[256];
	char exact[256];
	char tiny[256];
	size_t need;

	assert(everlive_format_version(full, sizeof(full), "opengc570d-userd",
				       "gc570d", "2.0.3") == 0);
	need = strlen(full);
	assert(need < sizeof(exact));

	/* Exact fit: need + 1 bytes succeeds. */
	assert(everlive_format_version(exact, need + 1, "opengc570d-userd",
				       "gc570d", "2.0.3") == 0);
	assert(strcmp(exact, full) == 0);

	/* One byte short: fails with -ENAMETOOLONG. */
	assert(everlive_format_version(tiny, need, "opengc570d-userd",
				       "gc570d", "2.0.3") == -ENAMETOOLONG);
}

static void test_print_version_stdout(void)
{
	int pipefd[2];
	int saved_stdout;
	char out[256];
	char expected[256];
	ssize_t n;

	assert(pipe(pipefd) == 0);
	fflush(stdout);
	saved_stdout = dup(STDOUT_FILENO);
	assert(saved_stdout >= 0);
	assert(dup2(pipefd[1], STDOUT_FILENO) >= 0);
	close(pipefd[1]);

	everlive_print_version("hws_user_streamer", "hwsuhd", "2.0.3");
	fflush(stdout);

	assert(dup2(saved_stdout, STDOUT_FILENO) >= 0);
	close(saved_stdout);

	n = read(pipefd[0], out, sizeof(out) - 1);
	close(pipefd[0]);
	assert(n > 0);
	out[n] = '\0';

	snprintf(expected, sizeof(expected),
		 "hws_user_streamer 2.0.3 (card=hwsuhd, core=%s, build=%s)\n",
		 everlive_core_version(), everlive_build_id());
	assert(strcmp(out, expected) == 0);
}

int main(void)
{
	test_core_and_build_nonempty();
	test_format_version_valid();
	test_format_version_validation();
	test_format_version_truncation_boundary();
	test_print_version_stdout();
	printf("test_version: all assertions passed\n");
	return 0;
}
