// SPDX-License-Identifier: GPL-2.0-only
/*
 * fuzz_v4l2_ioctl.c — libFuzzer harness for the shared V4L2 virtual-camera
 * state machine.
 *
 * Each input is a sequence of fixed-width command frames:
 *
 *   byte 0      operation selector (index into the request table)
 *   byte 1      flags (bit 0: pass a NULL argument)
 *   byte 2..65  argument payload copied into an oversized, zeroed union
 *
 * Every handled VIDIOC_* request is reachable, including invalid ones.  The
 * handle is opened O_NONBLOCK so VIDIOC_DQBUF's poll() cannot stall the fuzzer,
 * and the entire state machine is shut down after each input so LeakSanitizer
 * does not accumulate virtual file descriptors or buffer mappings.
 */

#ifndef _GNU_SOURCE
#define _GNU_SOURCE
#endif

#include <errno.h>
#include <fcntl.h>
#include <linux/videodev2.h>
#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include "everlive_v4l2_card.h"
#include "everlive_v4l2_state.h"

#define ARRAY_SIZE(a) (sizeof(a) / sizeof((a)[0]))

#define FUZZ_ARG_BYTES	512
#define FUZZ_FRAME_BYTES	66	/* selector + flags + 64 payload bytes */

static const struct everlive_v4l2_size fuzz_sizes[] = {
	{ 160, 90 },
	{ 320, 180 },
};

static const uint32_t fuzz_fps[] = { 60, 30, 50 };

static const struct everlive_v4l2_clamp fuzz_clamps[] = {
	{ 160, 90, 160, 90 },
	{ 320, 180, 320, 180 },
};

static const struct everlive_v4l2_card fuzz_card = {
	.shm_name = "/everlive_fuzz_v4l2",
	.slug = "fuzz",
	.driver = "fuzz-user",
	.card_name = "EverLive Fuzz Camera",
	.port_names = { "Fuzz HDMI 1", "Fuzz HDMI 2" },
	.bus_suffixes = { "-hdmi1", "-hdmi2" },
	.fallback_bdf = "0000:07:00.0",
	.node_base = 70,
	.port_count = 2,
	.max_width = 320,
	.max_height = 180,
	.default_width = 320,
	.default_height = 180,
	.mmap_base = 0x60000000U,
	.mmap_stride = 0x00400000U,
	.sizes = fuzz_sizes,
	.size_count = ARRAY_SIZE(fuzz_sizes),
	.fps_denominators = fuzz_fps,
	.fps_count = ARRAY_SIZE(fuzz_fps),
	.clamps = fuzz_clamps,
	.clamp_count = ARRAY_SIZE(fuzz_clamps),
};

const struct everlive_v4l2_card *everlive_v4l2_card_descriptor(void)
{
	return &fuzz_card;
}

/* All handled requests plus a few values the state machine must reject. */
static const unsigned long fuzz_requests[] = {
	VIDIOC_QUERYCAP,
	VIDIOC_ENUM_FMT,
	VIDIOC_G_FMT,
	VIDIOC_S_FMT,
	VIDIOC_TRY_FMT,
	VIDIOC_ENUM_FRAMESIZES,
	VIDIOC_ENUM_FRAMEINTERVALS,
	VIDIOC_ENUMINPUT,
	VIDIOC_G_INPUT,
	VIDIOC_S_INPUT,
	VIDIOC_G_PARM,
	VIDIOC_S_PARM,
	VIDIOC_REQBUFS,
	VIDIOC_QUERYBUF,
	VIDIOC_QBUF,
	VIDIOC_DQBUF,
	VIDIOC_STREAMON,
	VIDIOC_STREAMOFF,
	VIDIOC_QUERYCTRL,
	VIDIOC_G_CTRL,
	VIDIOC_S_CTRL,
	0xdeadbeefUL,
	0UL,
	~0UL,
};

union fuzz_arg {
	uint64_t align;
	uint8_t raw[FUZZ_ARG_BYTES];
	struct v4l2_capability cap;
	struct v4l2_fmtdesc fmtdesc;
	struct v4l2_frmsizeenum frmsize;
	struct v4l2_frmivalenum frmival;
	struct v4l2_format fmt;
	struct v4l2_requestbuffers reqbufs;
	struct v4l2_buffer buffer;
	struct v4l2_input input;
	struct v4l2_streamparm parm;
	struct v4l2_control ctrl;
	struct v4l2_queryctrl queryctrl;
};

static void exercise_mmap(const int fd, unsigned long request,
			  const union fuzz_arg *arg)
{
	/* Touch the offset resolver around the buffer indices it knows about,
	 * including the unmapped sentinels on either side. */
	for (uint64_t i = 0; i <= EVERLIVE_V4L2_MAX_BUFS + 1; i++) {
		void *addr = everlive_v4l2_mmap_buffer(
			fd, fuzz_card.mmap_base + i * fuzz_card.mmap_stride);

		if (addr)
			(void)everlive_v4l2_munmap_buffer(addr);
	}

	(void)everlive_v4l2_mmap_buffer(fd, fuzz_card.mmap_base - 1);
	(void)everlive_v4l2_mmap_buffer(fd, UINT64_MAX);

	if ((request == VIDIOC_QUERYBUF || request == VIDIOC_QBUF ||
	     request == VIDIOC_DQBUF) &&
	    arg) {
		(void)everlive_v4l2_mmap_buffer(fd, arg->buffer.m.offset);
	}
}

int LLVMFuzzerInitialize(int *argc, char ***argv)
{
	(void)argc;
	(void)argv;
	return everlive_v4l2_state_init(everlive_v4l2_card_descriptor());
}

int LLVMFuzzerTestOneInput(const uint8_t *data, size_t size)
{
	union fuzz_arg arg;
	struct everlive_v4l2_handle *h;
	size_t off = 0;
	int fd;

	if (!data)
		return 0;

	/* Fresh state for every input: no handle or mapping survives. */
	(void)everlive_v4l2_state_init(everlive_v4l2_card_descriptor());
	fd = everlive_v4l2_open_virtual(0, O_NONBLOCK);
	if (fd < 0) {
		everlive_v4l2_state_shutdown();
		return 0;
	}
	h = everlive_v4l2_find_handle(fd);
	if (!h) {
		everlive_v4l2_state_shutdown();
		return 0;
	}

	while (off < size) {
		unsigned int selector = data[off++];
		unsigned int flags = 0;
		size_t payload;
		unsigned long request;
		void *argp;

		if (off < size)
			flags = data[off++];

		payload = size - off;
		if (payload > FUZZ_FRAME_BYTES - 2)
			payload = FUZZ_FRAME_BYTES - 2;

		memset(&arg, 0, sizeof(arg));
		if (payload)
			memcpy(&arg, data + off, payload);
		off += payload;

		request = fuzz_requests[selector %
					ARRAY_SIZE(fuzz_requests)];
		argp = (flags & 0x01) ? NULL : (void *)&arg;

		(void)everlive_v4l2_ioctl(h, request, argp);
		exercise_mmap(fd, request, (flags & 0x01) ? NULL : &arg);
	}

	everlive_v4l2_state_shutdown();
	return 0;
}
