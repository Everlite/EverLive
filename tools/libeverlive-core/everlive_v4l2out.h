/* SPDX-License-Identifier: GPL-2.0-only */
/*
 * everlive_v4l2out.h — Shared v4l2loopback YUYV output sink for EverLive engines
 *
 * Publishes YUYV frames to a v4l2loopback node (e.g. /dev/video10).  When an
 * active reader (such as OBS) has locked a different YUYV geometry, the writer
 * adopts it and rescales frames so video appears immediately, while retrying
 * native geometry periodically once no capture consumer holds buffers.
 */

#ifndef EVERLIVE_V4L2OUT_H
#define EVERLIVE_V4L2OUT_H


#include "everlive_export.h"
#include <limits.h>
#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

#ifndef EVERLIVE_V4L2OUT_RETRY_MS
#define EVERLIVE_V4L2OUT_RETRY_MS	250U
#endif
#ifndef EVERLIVE_V4L2OUT_UPGRADE_MS
#define EVERLIVE_V4L2OUT_UPGRADE_MS	2000U
#endif

struct everlive_v4l2out {
	int fd;
	char path[PATH_MAX];
	unsigned int width;
	unsigned int height;
	size_t frame_bytes;
	unsigned int target_width;
	unsigned int target_height;
	unsigned int target_colorspace;
	uint64_t last_retry_ms;
	uint64_t last_upgrade_ms;
	bool configured;
	bool scaled;
	bool format_warned;
	bool write_error_reported;
	bool reopen_error_reported;
	uint8_t *scale_buf;
	size_t scale_bytes;
	uint64_t frames;
	uint64_t dropped;
};

EVERLIVE_API int everlive_v4l2out_open(struct everlive_v4l2out *sink, const char *path);
int everlive_v4l2out_configure(struct everlive_v4l2out *sink,
			       unsigned int width, unsigned int height,
			       unsigned int colorspace);
EVERLIVE_API void everlive_v4l2out_write(struct everlive_v4l2out *sink, const void *data,
			    size_t bytes, unsigned int src_width,
			    unsigned int src_height);
EVERLIVE_API void everlive_v4l2out_close(struct everlive_v4l2out *sink);
bool everlive_v4l2out_reader_active(const char *device);

#endif /* EVERLIVE_V4L2OUT_H */
