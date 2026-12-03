/* SPDX-License-Identifier: GPL-2.0-only */
/*
 * everlive_v4l2out.c — Shared v4l2loopback YUYV output sink for EverLive engines
 */

#include "everlive_v4l2out.h"

#include <ctype.h>
#include <errno.h>
#include <fcntl.h>
#include <linux/videodev2.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <strings.h>
#include <sys/ioctl.h>
#include <time.h>
#include <unistd.h>

static uint64_t v4l2out_now_ms(void)
{
	struct timespec ts;

	clock_gettime(CLOCK_MONOTONIC, &ts);
	return (uint64_t)ts.tv_sec * 1000ULL + (uint64_t)ts.tv_nsec / 1000000ULL;
}

static int v4l2out_reopen(struct everlive_v4l2out *sink)
{
	int fd;

	if (!sink || !sink->path[0])
		return -EINVAL;

	sink->configured = false;

	if (sink->fd >= 0) {
		close(sink->fd);
		sink->fd = -1;
	}

	fd = open(sink->path, O_RDWR | O_NONBLOCK | O_CLOEXEC);
	if (fd < 0) {
		int err = errno;

		if (!sink->reopen_error_reported) {
			fprintf(stderr, "[V4L2][WARN] cannot reopen %s: %s\n",
				sink->path, strerror(err));
			sink->reopen_error_reported = true;
		}
		return -err;
	}

	sink->fd = fd;
	sink->reopen_error_reported = false;
	return 0;
}

static void v4l2out_fill_pix_format(struct v4l2_format *fmt,
				    unsigned int width, unsigned int height,
				    unsigned int colorspace)
{
	memset(fmt, 0, sizeof(*fmt));
	fmt->type = V4L2_BUF_TYPE_VIDEO_OUTPUT;
	fmt->fmt.pix.width = width;
	fmt->fmt.pix.height = height;
	fmt->fmt.pix.pixelformat = V4L2_PIX_FMT_YUYV;
	fmt->fmt.pix.bytesperline = width * 2U;
	fmt->fmt.pix.sizeimage = (uint32_t)((size_t)width * height * 2U);
	fmt->fmt.pix.field = V4L2_FIELD_NONE;
	fmt->fmt.pix.colorspace = colorspace;
}

static void v4l2out_fourcc_str(uint32_t fourcc, char out[5])
{
	out[0] = (char)(fourcc & 0xffU);
	out[1] = (char)((fourcc >> 8) & 0xffU);
	out[2] = (char)((fourcc >> 16) & 0xffU);
	out[3] = (char)((fourcc >> 24) & 0xffU);
	out[4] = '\0';
	for (unsigned int i = 0; i < 4; i++) {
		if (!isprint((unsigned char)out[i]))
			out[i] = '?';
	}
}

static int v4l2out_try_format(int fd, unsigned int width, unsigned int height,
			      unsigned int colorspace,
			      struct v4l2_pix_format *out)
{
	struct v4l2_format fmt;

	v4l2out_fill_pix_format(&fmt, width, height, colorspace);
	if (ioctl(fd, VIDIOC_TRY_FMT, &fmt) < 0)
		return -errno;
	if (!fmt.fmt.pix.width || !fmt.fmt.pix.height)
		return -EINVAL;
	*out = fmt.fmt.pix;
	return 0;
}

static int v4l2out_current_format(int fd, struct v4l2_pix_format *out)
{
	struct v4l2_format fmt;

	memset(&fmt, 0, sizeof(fmt));
	fmt.type = V4L2_BUF_TYPE_VIDEO_OUTPUT;
	if (ioctl(fd, VIDIOC_G_FMT, &fmt) < 0)
		return -errno;
	if (!fmt.fmt.pix.width || !fmt.fmt.pix.height)
		return -EINVAL;
	*out = fmt.fmt.pix;
	return 0;
}

static ssize_t v4l2out_sysfs_read(int fd, char *buf, size_t len)
{
#ifdef __clang_analyzer__
	(void)fd;
	(void)buf;
	(void)len;
	return -1;
#else
	return read(fd, buf, len);
#endif
}

static int v4l2out_sysfs_format(const char *device,
				struct v4l2_pix_format *out)
{
	const char *name;
	char path[PATH_MAX];
	char buf[64];
	char fourcc[5] = { 0 };
	unsigned int w = 0, h = 0;
	ssize_t n;
	int fd;

	if (!device || !out)
		return -EINVAL;
	name = strrchr(device, '/');
	name = name ? name + 1 : device;
	if (!*name)
		return -EINVAL;
	if (snprintf(path, sizeof(path),
		     "/sys/class/video4linux/%s/format", name) >= (int)sizeof(path))
		return -EINVAL;

	fd = open(path, O_RDONLY | O_CLOEXEC);
	if (fd < 0)
		return -errno;
	n = v4l2out_sysfs_read(fd, buf, sizeof(buf) - 1);
	close(fd);
	if (n <= 0)
		return -ENODATA;
	buf[n] = '\0';
	if (sscanf(buf, "%4s:%ux%u", fourcc, &w, &h) != 3 || !w || !h)
		return -EINVAL;

	memset(out, 0, sizeof(*out));
	out->width = w;
	out->height = h;
	out->bytesperline = w * 2U;
	out->sizeimage = (uint32_t)((size_t)w * h * 2U);
	out->pixelformat = v4l2_fourcc(fourcc[0], fourcc[1], fourcc[2],
				       fourcc[3]);
	return 0;
}

bool everlive_v4l2out_reader_active(const char *device)
{
	const char *name;
	char path[PATH_MAX];
	char buf[64];
	ssize_t n;
	int fd;

	if (!device || !*device)
		return false;
	name = strrchr(device, '/');
	name = name ? name + 1 : device;
	if (!*name)
		return false;

	if (snprintf(path, sizeof(path),
		     "/sys/class/video4linux/%s/state", name) <
			(int)sizeof(path)) {
		fd = open(path, O_RDONLY | O_CLOEXEC);
		if (fd >= 0) {
			const char *p = buf;

			n = v4l2out_sysfs_read(fd, buf, sizeof(buf) - 1);
			close(fd);
			if (n > 0) {
				buf[n] = '\0';
				while (*p == ' ' || *p == '\t' || *p == '\n')
					p++;
				return strncasecmp(p, "capture", 7) == 0;
			}
		}
	}

	if (snprintf(path, sizeof(path),
		     "/sys/class/video4linux/%s/buffers", name) >=
			(int)sizeof(path))
		return false;
	fd = open(path, O_RDONLY | O_CLOEXEC);
	if (fd < 0)
		return false;
	n = v4l2out_sysfs_read(fd, buf, sizeof(buf) - 1);
	close(fd);
	if (n <= 0)
		return false;
	buf[n] = '\0';
	return strtoul(buf, NULL, 10) > 0;
}

static void v4l2out_drop_scaler(struct everlive_v4l2out *sink)
{
	free(sink->scale_buf);
	sink->scale_buf = NULL;
	sink->scale_bytes = 0;
	sink->scaled = false;
}

static int v4l2out_adopt_native(struct everlive_v4l2out *sink,
				const struct v4l2_pix_format *pix)
{
	bool same = sink->configured && !sink->scaled &&
		    sink->width == pix->width && sink->height == pix->height;

	v4l2out_drop_scaler(sink);
	sink->width = pix->width;
	sink->height = pix->height;
	sink->frame_bytes = pix->bytesperline ?
			    (size_t)pix->bytesperline * pix->height :
			    (size_t)pix->width * pix->height * 2U;
	sink->configured = true;
	sink->write_error_reported = false;
	sink->format_warned = false;

	if (!same)
		fprintf(stderr, "[V4L2] %ux%u YUYV, %zu KB/frame on %s\n",
			sink->width, sink->height, sink->frame_bytes / 1024U,
			sink->path);
	return 0;
}

static int v4l2out_adopt_scaled(struct everlive_v4l2out *sink,
				const struct v4l2_pix_format *pix,
				const char *why)
{
	bool same;

	if (!pix->width || !pix->height || (pix->width & 1U))
		return -EINVAL;

	if (pix->pixelformat != V4L2_PIX_FMT_YUYV) {
		char cc[5];

		v4l2out_fourcc_str(pix->pixelformat, cc);
		if (!sink->format_warned) {
			fprintf(stderr,
				"[V4L2][WARN] %s is locked to %s %ux%u; EverLive only "
				"produces YUYV. Select YUYV in the OBS source "
				"properties (or restart OBS).\n",
				sink->path, cc, pix->width, pix->height);
			sink->format_warned = true;
		}
		sink->configured = false;
		return -EPROTO;
	}

	same = sink->configured && sink->scaled &&
	       sink->width == pix->width && sink->height == pix->height;

	sink->width = pix->width;
	sink->height = pix->height;
	sink->frame_bytes = pix->bytesperline ?
			    (size_t)pix->bytesperline * pix->height :
			    (size_t)pix->width * pix->height * 2U;
	sink->configured = true;
	sink->scaled = true;
	sink->write_error_reported = false;
	sink->format_warned = false;

	if (!same)
		fprintf(stderr,
			"[V4L2] reader holds %ux%u YUYV (%s); rescaling "
			"native %ux%u into it. Native retry every %u ms.\n",
			sink->width, sink->height, why, sink->target_width,
			sink->target_height, EVERLIVE_V4L2OUT_UPGRADE_MS);
	return 0;
}

/* Nearest-neighbour YUYV scale, two pixels (one 32-bit macropixel) at a time. */
static int v4l2out_rescale_yuyv(struct everlive_v4l2out *sink, const void *data,
				unsigned int src_width, unsigned int src_height)
{
	size_t need;
	unsigned int smp, dmp;

	if (!src_width || !src_height || (src_width & 1U) ||
	    !sink->width || !sink->height || (sink->width & 1U))
		return -EINVAL;

	need = (size_t)sink->width * sink->height * 2U;
	if (sink->scale_bytes < need) {
		uint8_t *buf = realloc(sink->scale_buf, need);

		if (!buf)
			return -ENOMEM;
		sink->scale_buf = buf;
		sink->scale_bytes = need;
	}

	smp = src_width / 2U;
	dmp = sink->width / 2U;
	for (unsigned int y = 0; y < sink->height; y++) {
		size_t sy = ((size_t)y * src_height) / sink->height;
		const uint32_t *srow = (const uint32_t *)((const uint8_t *)data +
				       sy * src_width * 2U);
		uint32_t *drow = (uint32_t *)(sink->scale_buf +
				 (size_t)y * sink->width * 2U);

		for (unsigned int x = 0; x < dmp; x++)
			drow[x] = srow[((size_t)x * smp) / dmp];
	}
	return 0;
}

int everlive_v4l2out_open(struct everlive_v4l2out *sink, const char *path)
{
	if (!sink)
		return -EINVAL;

	memset(sink, 0, sizeof(*sink));
	sink->fd = -1;
	sink->target_colorspace = V4L2_COLORSPACE_SRGB;

	if (!path || !*path)
		return -EINVAL;

	snprintf(sink->path, sizeof(sink->path), "%s", path);
	sink->fd = open(path, O_RDWR | O_NONBLOCK | O_CLOEXEC);
	if (sink->fd < 0) {
		int err = errno;

		fprintf(stderr, "[V4L2][ERROR] cannot open %s: %s\n",
			path, strerror(err));
		return -err;
	}

	fprintf(stderr, "[V4L2] %s opened\n", path);
	return 0;
}

int everlive_v4l2out_configure(struct everlive_v4l2out *sink,
			       unsigned int width, unsigned int height,
			       unsigned int colorspace)
{
	struct v4l2_format fmt;
	struct v4l2_pix_format granted = { 0 };
	unsigned int prev_target_w, prev_target_h;
	bool geometry_change;
	bool granted_valid = false;
	int err;

	if (!sink || !width || !height || (width & 1U) || !sink->path[0])
		return -EINVAL;

	if (colorspace)
		sink->target_colorspace = colorspace;

	prev_target_w = sink->target_width;
	prev_target_h = sink->target_height;

	if (sink->target_width != width || sink->target_height != height)
		sink->last_upgrade_ms = 0;
	sink->target_width = width;
	sink->target_height = height;

	geometry_change = (!sink->scaled && sink->configured &&
			   (sink->width != width || sink->height != height)) ||
			  (prev_target_w != width || prev_target_h != height);

	if (sink->fd < 0 && v4l2out_reopen(sink) < 0)
		return -EBADF;

	if (sink->configured && !sink->scaled && sink->width == width &&
	    sink->height == height)
		return 0;

	v4l2out_fill_pix_format(&fmt, width, height, sink->target_colorspace);
	if (ioctl(sink->fd, VIDIOC_S_FMT, &fmt) == 0) {
		if (fmt.fmt.pix.pixelformat == V4L2_PIX_FMT_YUYV &&
		    fmt.fmt.pix.width == width &&
		    fmt.fmt.pix.height == height)
			return v4l2out_adopt_native(sink, &fmt.fmt.pix);
		return v4l2out_adopt_scaled(sink, &fmt.fmt.pix,
					    "granted by VIDIOC_S_FMT");
	}

	err = errno;
	if (err != EBUSY) {
		sink->configured = false;
		fprintf(stderr,
			"[V4L2][ERROR] VIDIOC_S_FMT %ux%u YUYV failed on %s: %s\n",
			width, height, sink->path, strerror(err));
		return -err;
	}

	if ((geometry_change || sink->scaled) &&
	    !everlive_v4l2out_reader_active(sink->path)) {
		sink->last_upgrade_ms = v4l2out_now_ms();
		if (v4l2out_reopen(sink) != 0) {
			sink->configured = false;
			return -EBUSY;
		}
		v4l2out_fill_pix_format(&fmt, width, height,
					sink->target_colorspace);
		if (ioctl(sink->fd, VIDIOC_S_FMT, &fmt) == 0) {
			if (fmt.fmt.pix.pixelformat == V4L2_PIX_FMT_YUYV &&
			    fmt.fmt.pix.width == width &&
			    fmt.fmt.pix.height == height)
				return v4l2out_adopt_native(sink, &fmt.fmt.pix);
			return v4l2out_adopt_scaled(
				sink, &fmt.fmt.pix,
				"granted after writer reopen");
		}
		err = errno;
		if (err != EBUSY) {
			sink->configured = false;
			fprintf(stderr,
				"[V4L2][ERROR] VIDIOC_S_FMT %ux%u YUYV failed after reopen on %s: %s\n",
				width, height, sink->path, strerror(err));
			return -err;
		}
	}

	if (v4l2out_try_format(sink->fd, width, height,
			       sink->target_colorspace, &granted) == 0)
		granted_valid = true;

	if (!granted_valid ||
	    (granted.pixelformat == V4L2_PIX_FMT_YUYV &&
	     granted.width == width && granted.height == height)) {
		struct v4l2_pix_format current = { 0 };
		struct v4l2_pix_format sysfs = { 0 };
		bool have_current =
			v4l2out_current_format(sink->fd, &current) == 0;
		bool have_sysfs =
			v4l2out_sysfs_format(sink->path, &sysfs) == 0;

		if (have_sysfs &&
		    (!have_current || sysfs.width != current.width ||
		     sysfs.height != current.height ||
		     sysfs.pixelformat != current.pixelformat)) {
			granted = sysfs;
			granted_valid = true;
		} else if (have_current) {
			granted = current;
			granted_valid = true;
		}

		if (!granted_valid) {
			sink->configured = false;
			sink->last_retry_ms = v4l2out_now_ms();
			if (!sink->format_warned) {
				fprintf(stderr,
					"[V4L2][WARN] format negotiation pending on %s\n",
					sink->path);
				sink->format_warned = true;
			}
			return -EBUSY;
		}
	}

	if (granted.pixelformat == V4L2_PIX_FMT_YUYV &&
	    granted.width == width && granted.height == height)
		return v4l2out_adopt_native(sink, &granted);

	return v4l2out_adopt_scaled(sink, &granted, "held by reader");
}

void everlive_v4l2out_write(struct everlive_v4l2out *sink, const void *data,
			    size_t bytes, unsigned int src_width,
			    unsigned int src_height)
{
	ssize_t written;
	uint64_t now;

	if (!sink || !data || !sink->path[0])
		return;

	if (!sink->target_width && src_width && src_height) {
		sink->target_width = src_width;
		sink->target_height = src_height;
	}

	if (sink->fd < 0 && v4l2out_reopen(sink) < 0)
		return;

	if (sink->scaled) {
		now = v4l2out_now_ms();
		if (now - sink->last_upgrade_ms >= EVERLIVE_V4L2OUT_UPGRADE_MS) {
			sink->last_upgrade_ms = now;
			if (!everlive_v4l2out_reader_active(sink->path))
				(void)everlive_v4l2out_configure(
					sink, sink->target_width,
					sink->target_height, 0);
		}
	}

	if (!sink->configured) {
		if (!sink->target_width || !sink->target_height)
			return;

		now = v4l2out_now_ms();
		if (now - sink->last_retry_ms < EVERLIVE_V4L2OUT_RETRY_MS)
			return;
		sink->last_retry_ms = now;

		(void)everlive_v4l2out_configure(sink, sink->target_width,
						 sink->target_height, 0);
		if (!sink->configured || sink->fd < 0)
			return;
	}

	if (sink->scaled && (src_width != sink->width ||
			     src_height != sink->height)) {
		if (v4l2out_rescale_yuyv(sink, data, src_width, src_height) < 0) {
			sink->dropped++;
			return;
		}
		data = sink->scale_buf;
		bytes = sink->frame_bytes;
	}

	if (bytes != sink->frame_bytes) {
		sink->dropped++;
		return;
	}

	do {
		written = write(sink->fd, data, bytes);
	} while (written < 0 && errno == EINTR);

	if (written == (ssize_t)bytes) {
		sink->frames++;
		return;
	}

	sink->dropped++;
	if (written < 0 && errno != EAGAIN && errno != EWOULDBLOCK &&
	    !sink->write_error_reported) {
		fprintf(stderr, "[V4L2][WARN] write failed on %s: %s\n",
			sink->path, strerror(errno));
		sink->write_error_reported = true;
	}
}

void everlive_v4l2out_close(struct everlive_v4l2out *sink)
{
	if (!sink)
		return;

	v4l2out_drop_scaler(sink);
	if (sink->fd >= 0) {
		fprintf(stderr,
			"[V4L2] closing %s (%lu frames, %lu dropped)\n",
			sink->path, (unsigned long)sink->frames,
			(unsigned long)sink->dropped);
		close(sink->fd);
		sink->fd = -1;
	}
	sink->configured = false;
	sink->path[0] = '\0';
}
