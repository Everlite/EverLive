/* SPDX-License-Identifier: GPL-2.0-only */
/*
 * everlive_log.h — Line-buffered, timestamped stdout/stderr for the
 * EverLive streamers, so streamer.log shows when each step happened.
 */

#ifndef EVERLIVE_LOG_H
#define EVERLIVE_LOG_H


#include "everlive_export.h"
#ifdef __cplusplus
extern "C" {
#endif

/**
 * everlive_log_init - Make stdout/stderr line-buffered and, unless
 * EVERLIVE_LOG_TIMESTAMPS=0, prefix every line with the time since start
 * as "[  12.345] ".  Call once from main(), after argument parsing
 * (so --help stays plain) and before the startup banner.
 */
EVERLIVE_API void everlive_log_init(void);

/** Wall-clock time everlive_log_init() ran, for the log banner. */
EVERLIVE_API const char *everlive_log_start_time(void);

#ifdef __cplusplus
}
#endif

#endif /* EVERLIVE_LOG_H */
