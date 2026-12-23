/* SPDX-License-Identifier: GPL-2.0-only */
/* gc573_streamer_output.c — V4L2 loopback sink and async pump thread */

#include "gc573_streamer_internal.h"

unsigned int v4l2_colorspace_for_signal(
				const struct gc573_user_video_signal *sig)
{
	if (sig && sig->colorimetry == GC573_USER_COLORIMETRY_BT2020)
		return V4L2_COLORSPACE_BT2020;
	if (sig && sig->height >= 720)
		return V4L2_COLORSPACE_REC709;
	if (sig)
		return V4L2_COLORSPACE_SMPTE170M;
	return V4L2_COLORSPACE_SRGB;
}

/*
 * The loopback sink can now be driven from two threads (the OpenGL render
 * thread and the asynchronous pump), while attach/detach and format changes
 * still happen on the render thread.  Every entry point that touches the fd,
 * the SwsContext or the counters takes this lock; the per-frame write paths
 * never call each other recursively.
 */
pthread_mutex_t g_v4l2_lock = PTHREAD_MUTEX_INITIALIZER;

int v4l2_sink_open_guarded(struct everlive_v4l2out *sink, const char *path)
{
	int ret;

	pthread_mutex_lock(&g_v4l2_lock);
	ret = everlive_v4l2out_open(sink, path);
	pthread_mutex_unlock(&g_v4l2_lock);
	return ret;
}

int v4l2_sink_configure_guarded(struct everlive_v4l2out *sink,
				       unsigned int width, unsigned int height,
				       const struct gc573_user_video_signal *sig)
{
	int ret;
	unsigned int cs = sig ? v4l2_colorspace_for_signal(sig) : 0;

	pthread_mutex_lock(&g_v4l2_lock);
	ret = everlive_v4l2out_configure(sink, width, height, cs);
	pthread_mutex_unlock(&g_v4l2_lock);
	return ret;
}

void v4l2_sink_write_guarded(struct everlive_v4l2out *sink, const void *data,
				    size_t bytes, unsigned int width,
				    unsigned int height)
{
	pthread_mutex_lock(&g_v4l2_lock);
	if (sink && (sink->fd >= 0 || sink->path[0]))
		everlive_v4l2out_write(sink, data, bytes, width, height);
	pthread_mutex_unlock(&g_v4l2_lock);
}

void v4l2_sink_close_guarded(struct everlive_v4l2out *sink)
{
	pthread_mutex_lock(&g_v4l2_lock);
	everlive_v4l2out_close(sink);
	pthread_mutex_unlock(&g_v4l2_lock);
}

/*
 * ------------------------------------------------------------------ *
 * Asynchronous V4L2 loopback pump
 * ------------------------------------------------------------------ *
 *
 * A 2560x1440 -> 1920x1080 sws_scale plus write() costs several milliseconds.
 * Running it on the OpenGL VSync thread right before the frame swap dragged
 * output_fps down to 94-117 FPS instead of a locked 120 and produced 1+3
 * refresh judder.  In the GL path a dedicated consumer thread now drains the
 * existing preview ring (no extra copy, no extra latency); the render thread
 * only reads a frame counter.
 */
static void *v4l2_pump_thread(void *arg);

struct v4l2_pump g_v4l2_pump;

bool v4l2_pump_running(void)
{
	return g_v4l2_pump.started;
}

void v4l2_pump_stop(void)
{
	struct v4l2_pump *pump = &g_v4l2_pump;

	if (!pump->started)
		return;

	__atomic_store_n(&pump->stop, 1, __ATOMIC_RELEASE);
	pthread_join(pump->thread, NULL);
	pump->started = false;
	pump->sink = NULL;
}

int v4l2_pump_start(struct everlive_v4l2out *sink, unsigned int width,
			   unsigned int height, size_t bytes)
{
	struct v4l2_pump *pump = &g_v4l2_pump;

	v4l2_pump_stop();
	if (!sink || !width || !height || !bytes)
		return -EINVAL;

	pump->sink = sink;
	pump->width = width;
	pump->height = height;
	pump->bytes = bytes;
	__atomic_store_n(&pump->stop, 0, __ATOMIC_RELEASE);

	if (pthread_create(&pump->thread, NULL, v4l2_pump_thread, pump) != 0) {
		pump->sink = NULL;
		return -EAGAIN;
	}

	pump->started = true;
	pr_info("V4L2 sink offloaded to its own thread (%ux%u)", width, height);
	return 0;
}

static void *v4l2_pump_thread(void *arg)
{
	struct v4l2_pump *pump = arg;

	while (!__atomic_load_n(&pump->stop, __ATOMIC_ACQUIRE)) {
		void *pixels = NULL;
		int ph = preview_take(&pixels);

		if (ph <= 0) {
			SDL_Delay(1);
			continue;
		}

		v4l2_sink_write_guarded(pump->sink, pixels, pump->bytes,
					pump->width, pump->height);
		preview_release(ph);

		__atomic_fetch_add(&pump->writes, 1, __ATOMIC_RELAXED);
		__atomic_fetch_add(&pump->frames, 1, __ATOMIC_RELAXED);
	}

	return NULL;
}


void v4l2_update_preview_throttle(struct everlive_v4l2out *v4l2_sink,
				  bool fg_live, bool want_pump)
{
	static uint64_t last_reader_poll_ms;
	bool sink_throttle = false;

	if (want_pump) {
		uint64_t nowm = now_ms();

		if (!last_reader_poll_ms ||
		    nowm - last_reader_poll_ms >= V4L2_READER_POLL_MS) {
			int was_idle = __atomic_load_n(&g_v4l2_sink_idle,
						       __ATOMIC_RELAXED);
			bool idle;

			last_reader_poll_ms = nowm;
			if (pthread_mutex_trylock(&g_v4l2_lock) == 0) {
				idle = !everlive_v4l2out_reader_active(v4l2_sink->path) &&
				       v4l2_sink->configured &&
				       !v4l2_sink->scaled;
				if (!idle && was_idle &&
				    v4l2_sink->target_width &&
				    v4l2_sink->target_height) {
					(void)everlive_v4l2out_configure(
						v4l2_sink,
						v4l2_sink->target_width,
						v4l2_sink->target_height,
						0);
				}
				pthread_mutex_unlock(&g_v4l2_lock);
				__atomic_store_n(&g_v4l2_sink_idle,
						 idle ? 1 : 0,
						 __ATOMIC_RELAXED);
			}
		}
		sink_throttle = fg_live &&
			__atomic_load_n(&g_v4l2_sink_idle, __ATOMIC_RELAXED);
	} else {
		last_reader_poll_ms = 0;
		__atomic_store_n(&g_v4l2_sink_idle, 0, __ATOMIC_RELAXED);
	}

	bool camera = gc573_camera_active();

	__atomic_store_n(&g_preview_needed,
			 ((!g_headless && !fg_live) ||
			  (want_pump && !sink_throttle) ||
			  camera) ? 1 : 0,
			 __ATOMIC_RELAXED);
	__atomic_store_n(&g_preview_keepalive,
			 sink_throttle ? 1 : 0,
			 __ATOMIC_RELAXED);
}

void v4l2_log_sink_tick(struct everlive_v4l2out *v4l2_sink)
{
	pthread_mutex_lock(&g_v4l2_lock);
	if (v4l2_sink->path[0]) {
		if (v4l2_sink->configured)
			printf("[V4L2] %ux%u YUYV%s | written %lu | dropped %lu\n",
			       v4l2_sink->width, v4l2_sink->height,
			       v4l2_sink->scaled ? " (rescaled to reader)" : "",
			       (unsigned long)v4l2_sink->frames,
			       (unsigned long)v4l2_sink->dropped);
		else
			printf("[V4L2] negotiating %ux%u YUYV on %s | dropped %lu\n",
			       v4l2_sink->target_width,
			       v4l2_sink->target_height,
			       v4l2_sink->path,
			       (unsigned long)v4l2_sink->dropped);
	}
	pthread_mutex_unlock(&g_v4l2_lock);
}
