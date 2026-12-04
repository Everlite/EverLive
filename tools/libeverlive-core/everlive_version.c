// SPDX-License-Identifier: GPL-2.0-only
/*
 * everlive_version.c — Uniform --version formatting for EverLive engines
 */

#include "everlive_version.h"

#include <errno.h>
#include <stdio.h>

#ifndef EVERLIVE_CORE_VERSION
#define EVERLIVE_CORE_VERSION "0.2.0"
#endif

#ifndef EVERLIVE_BUILD
#define EVERLIVE_BUILD "release"
#endif

const char *everlive_core_version(void)
{
	return EVERLIVE_CORE_VERSION;
}

const char *everlive_build_id(void)
{
	return EVERLIVE_BUILD;
}

int everlive_format_version(char *buf, size_t size, const char *prog_name,
			    const char *card_slug, const char *engine_version)
{
	int n;

	if (!buf || size == 0 || !prog_name || !*prog_name ||
	    !card_slug || !*card_slug || !engine_version || !*engine_version)
		return -EINVAL;

	n = snprintf(buf, size, "%s %s (card=%s, core=%s, build=%s)",
		     prog_name, engine_version, card_slug,
		     everlive_core_version(), everlive_build_id());
	if (n < 0)
		return -EINVAL;
	if ((size_t)n >= size)
		return -ENAMETOOLONG;

	return 0;
}

void everlive_print_version(const char *prog_name, const char *card_slug,
			    const char *engine_version)
{
	char buf[256];

	if (everlive_format_version(buf, sizeof(buf), prog_name, card_slug,
				    engine_version) == 0) {
		printf("%s\n", buf);
		return;
	}

	printf("%s %s (card=%s, core=%s, build=%s)\n",
	       prog_name && *prog_name ? prog_name : "everlive",
	       engine_version && *engine_version ? engine_version : "unknown",
	       card_slug && *card_slug ? card_slug : "unknown",
	       everlive_core_version(), everlive_build_id());
}
