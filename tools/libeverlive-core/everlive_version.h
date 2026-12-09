/* SPDX-License-Identifier: GPL-2.0-only */
/*
 * everlive_version.h — Uniform --version formatting for EverLive engines
 */

#ifndef EVERLIVE_VERSION_H
#define EVERLIVE_VERSION_H


#include "everlive_export.h"
#include <stddef.h>

#ifdef __cplusplus
extern "C" {
#endif

/**
 * everlive_core_version - Return the libeverlive-core version string.
 */
EVERLIVE_API const char *everlive_core_version(void);

/**
 * everlive_build_id - Return the build identifier (short git SHA or "release").
 */
EVERLIVE_API const char *everlive_build_id(void);

/**
 * everlive_format_version - Format a uniform engine --version line.
 * @buf: Destination buffer.
 * @size: Size of @buf in bytes.
 * @prog_name: Engine binary name (e.g. "gc573_user_streamer").
 * @card_slug: Canonical card slug (e.g. "gc573", "gc570d", "hwsuhd").
 * @engine_version: EverLive release version (e.g. EVERLIVE_VERSION).
 *
 * Formats:
 *   "<prog_name> <engine_version> (card=<card_slug>, core=<core>, build=<build>)"
 *
 * Returns 0 on success, -EINVAL for invalid arguments, or -ENAMETOOLONG when
 * @buf is too small.
 */
EVERLIVE_API int everlive_format_version(char *buf, size_t size, const char *prog_name,
			    const char *card_slug, const char *engine_version);

/**
 * everlive_print_version - Print the uniform engine --version line to stdout.
 */
EVERLIVE_API void everlive_print_version(const char *prog_name, const char *card_slug,
			    const char *engine_version);

#ifdef __cplusplus
}
#endif

#endif /* EVERLIVE_VERSION_H */
