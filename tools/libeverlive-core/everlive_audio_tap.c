/* SPDX-License-Identifier: GPL-2.0-only */
/*
 * everlive_audio_tap.c — Shared PipeWire capture tap for EverLive engines
 *
 * Architecture
 * ------------
 *  audio worker ──(SPSC ring)──> PipeWire RT thread ──> "EverLive Capture Audio"
 *
 * The audio worker owns the write side, the PipeWire data-loop thread the read
 * side.  No mutex is taken on the audio path; the control plane (node lookup,
 * stream connect) runs under the PipeWire thread-loop lock and only ever from
 * the audio worker at a format change.
 *
 * The sink itself is expected to come from a PipeWire config drop-in installed
 * by install.sh ("EverLive Capture Audio").  If the node is missing, the
 * adapter module is loaded at runtime so a source build still works.
 */

#include "everlive_audio_tap.h"

#include <errno.h>
#include <fcntl.h>
#include <pipewire/pipewire.h>
#include <spa/param/audio/format-utils.h>
#include <spa/utils/result.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/wait.h>
#include <unistd.h>

#define TAP_RING_BYTES		65536U	/* power of two, ~340 ms at 48 kHz stereo */
#define TAP_SAMPLE_BYTES	2U
#define TAP_MAX_CHANNELS	8U

struct everlive_audio_tap {
	int running;
	char node_name[96];
	int rate;
	/* Interleaved S16 channel count the stream is published with. */
	unsigned int channels;
	int pending_seq;

	struct pw_thread_loop *loop;
	struct pw_context *context;
	struct pw_core *core;
	struct pw_registry *registry;
	struct pw_stream *stream;

	struct spa_hook core_listener;
	struct spa_hook registry_listener;
	struct spa_hook stream_listener;

	unsigned long target_seen;
	unsigned long written_bytes;
	unsigned long dropped_bytes;
};

static struct everlive_audio_tap g_tap;

/* Written by the audio worker, read by the PipeWire RT thread. */
static uint8_t g_ring[TAP_RING_BYTES];
static uint64_t g_ring_head;
static uint64_t g_ring_tail;

/* S32 -> S16 conversion buffer, audio worker only. */
static uint8_t g_convert[65536];

static bool g_pw_initialized;

/* ------------------------------------------------------------------ */
/* Lock-free ring                                                      */
/* ------------------------------------------------------------------ */

static void tap_ring_write(const void *data, size_t bytes)
{
	uint64_t head = __atomic_load_n(&g_ring_head, __ATOMIC_RELAXED);
	uint64_t tail = __atomic_load_n(&g_ring_tail, __ATOMIC_ACQUIRE);
	size_t offset = (size_t)(head & (TAP_RING_BYTES - 1U));
	size_t first;

	if (bytes > (size_t)(TAP_RING_BYTES - (head - tail))) {
		/* Never stall the audio path for a slow reader. */
		__atomic_add_fetch(&g_tap.dropped_bytes, bytes, __ATOMIC_RELAXED);
		return;
	}

	first = TAP_RING_BYTES - offset;
	if (first > bytes)
		first = bytes;

	memcpy(g_ring + offset, data, first);
	memcpy(g_ring, (const uint8_t *)data + first, bytes - first);

	__atomic_store_n(&g_ring_head, head + bytes, __ATOMIC_RELEASE);
	__atomic_add_fetch(&g_tap.written_bytes, bytes, __ATOMIC_RELAXED);
}

static size_t tap_ring_read(void *dst, size_t bytes)
{
	uint64_t tail = __atomic_load_n(&g_ring_tail, __ATOMIC_RELAXED);
	uint64_t head = __atomic_load_n(&g_ring_head, __ATOMIC_ACQUIRE);
	size_t avail = (size_t)(head - tail);
	size_t offset = (size_t)(tail & (TAP_RING_BYTES - 1U));
	size_t first;

	if (bytes > avail)
		bytes = avail;
	if (!bytes)
		return 0;

	first = TAP_RING_BYTES - offset;
	if (first > bytes)
		first = bytes;

	memcpy(dst, g_ring + offset, first);
	memcpy((uint8_t *)dst + first, g_ring, bytes - first);

	__atomic_store_n(&g_ring_tail, tail + bytes, __ATOMIC_RELEASE);
	return bytes;
}

/* ------------------------------------------------------------------ */
/* PipeWire callbacks                                                  */
/* ------------------------------------------------------------------ */

static void tap_process(void *userdata)
{
	struct everlive_audio_tap *tap = userdata;
	struct pw_buffer *pwbuf;
	struct spa_buffer *buf;
	struct spa_data *data;
	unsigned int channels;
	size_t frame_bytes;
	size_t n;

	if (!tap->stream)
		return;

	pwbuf = pw_stream_dequeue_buffer(tap->stream);
	if (!pwbuf)
		return;

	buf = pwbuf->buffer;
	if (!buf || buf->n_datas == 0) {
		pw_stream_queue_buffer(tap->stream, pwbuf);
		return;
	}

	data = &buf->datas[0];
	if (!data->data) {
		pw_stream_queue_buffer(tap->stream, pwbuf);
		return;
	}

	channels = tap->channels ? tap->channels : 2U;
	frame_bytes = (size_t)channels * TAP_SAMPLE_BYTES;

	n = data->maxsize;
	n -= n % frame_bytes;
	n = tap_ring_read(data->data, n);
	if (data->chunk) {
		data->chunk->offset = 0;
		data->chunk->size = (uint32_t)n;
		data->chunk->stride = (int32_t)frame_bytes;
	}

	pw_stream_queue_buffer(tap->stream, pwbuf);
}

static void tap_stream_state_changed(void *userdata,
				     enum pw_stream_state old,
				     enum pw_stream_state state,
				     const char *error)
{
	struct everlive_audio_tap *tap = userdata;

	(void)old;
	if (state == PW_STREAM_STATE_ERROR)
		fprintf(stderr, "[AUDIO-TAP][WARN] stream error: %s\n",
			error ? error : "unknown");
	else if (state == PW_STREAM_STATE_STREAMING)
		fprintf(stderr, "[AUDIO-TAP] connected to '%s' at %d Hz S16 %u ch\n",
			tap->node_name, tap->rate,
			tap->channels ? tap->channels : 2U);
}

static const struct pw_stream_events tap_stream_events = {
	PW_VERSION_STREAM_EVENTS,
	.state_changed = tap_stream_state_changed,
	.process = tap_process,
};

static void tap_core_done(void *userdata, uint32_t id, int seq)
{
	struct everlive_audio_tap *tap = userdata;

	if (id == PW_ID_CORE && seq == tap->pending_seq)
		pw_thread_loop_signal(tap->loop, false);
}

static const struct pw_core_events tap_core_events = {
	PW_VERSION_CORE_EVENTS,
	.done = tap_core_done,
};

static void tap_registry_global(void *userdata, uint32_t id,
				uint32_t permissions, const char *type,
				uint32_t version, const struct spa_dict *props)
{
	struct everlive_audio_tap *tap = userdata;
	const char *name;

	(void)id;
	(void)permissions;
	(void)type;
	(void)version;

	if (!props)
		return;

	name = spa_dict_lookup(props, PW_KEY_NODE_NAME);
	if (name && strcmp(name, tap->node_name) == 0)
		__atomic_store_n(&tap->target_seen, 1, __ATOMIC_RELAXED);
}

static const struct pw_registry_events tap_registry_events = {
	PW_VERSION_REGISTRY_EVENTS,
	.global = tap_registry_global,
};

/* ------------------------------------------------------------------ */
/* Lifecycle                                                           */
/* ------------------------------------------------------------------ */

static void tap_pw_init_once(void)
{
	if (g_pw_initialized)
		return;

	{
		int argc = 0;
		char *argv_data[] = { NULL };
		char **argv = argv_data;

		pw_init(&argc, &argv);
	}
	g_pw_initialized = true;
}

/* Caller must hold the thread-loop lock. */
static void tap_teardown_locked(struct everlive_audio_tap *tap)
{
	if (tap->stream) {
		pw_stream_disconnect(tap->stream);
		pw_stream_destroy(tap->stream);
		tap->stream = NULL;
	}
	if (tap->registry) {
		pw_proxy_destroy((struct pw_proxy *)tap->registry);
		tap->registry = NULL;
	}
	if (tap->core) {
		pw_core_disconnect(tap->core);
		tap->core = NULL;
	}
	if (tap->context) {
		pw_context_destroy(tap->context);
		tap->context = NULL;
	}
}

static void format_sink_description(const char *node_name, char *buf,
				    size_t size)
{
	if (!node_name || !*node_name ||
	    strcmp(node_name, EVERLIVE_AUDIO_TAP_DEFAULT) == 0) {
		snprintf(buf, size, "EverLive Capture Audio");
		return;
	}
	snprintf(buf, size, "EverLive Capture Audio (%.64s)", node_name);
	for (char *p = buf; *p; p++) {
		if (*p == '"' || *p == '{' || *p == '}' || *p == '\\')
			*p = '_';
	}
}

/*
 * Create the sink in-process when the config drop-in is not installed.
 *
 * We try `pactl load-module module-null-sink` first: modules loaded through
 * the PulseAudio server protocol remain persistent across client lifecycles
 * within the user's session daemon.  If pactl is not available, fall back to
 * pw-cli.
 */
static void tap_ensure_sink(struct everlive_audio_tap *tap)
{
	char sink_arg[128];
	char sink_desc[128];
	char sink_props[192];
	char args[512];
	pid_t pid;

	if (__atomic_load_n(&tap->target_seen, __ATOMIC_RELAXED))
		return;

	snprintf(sink_arg, sizeof(sink_arg), "sink_name=%s", tap->node_name);
	format_sink_description(tap->node_name, sink_desc, sizeof(sink_desc));
	snprintf(sink_props, sizeof(sink_props),
		 "sink_properties=device.description=\"%s\"", sink_desc);

	/* 1. Try pactl */
	pid = fork();
	if (pid == 0) {
		int devnull = open("/dev/null", O_RDWR);

		if (devnull >= 0) {
			dup2(devnull, STDOUT_FILENO);
			dup2(devnull, STDERR_FILENO);
			if (devnull > STDERR_FILENO)
				close(devnull);
		}
		execlp("pactl", "pactl", "load-module",
		       "module-null-sink", sink_arg,
		       "channels=6",
		       "channel_map=front-left,front-right,front-center,lfe,rear-left,rear-right",
		       sink_props,
		       (char *)NULL);
		_exit(127);
	}

	if (pid > 0) {
		int status = 0;

		if (waitpid(pid, &status, 0) > 0 &&
		    WIFEXITED(status) && WEXITSTATUS(status) == 0) {
			fprintf(stderr,
				"[AUDIO-TAP] created persistent sink '%s' via pactl\n",
				tap->node_name);
			return;
		}
	}

	/* 2. Fallback to pw-cli */
	snprintf(args, sizeof(args),
		 "{ factory.name = support.null-audio-sink "
		 "node.name = %s "
		 "node.description = \"%s\" "
		 "media.class = Audio/Sink "
		 "audio.position = [ FL FR FC LFE RL RR ] "
		 "monitor.channel-volumes = true "
		 "node.virtual = false }",
		 tap->node_name, sink_desc);

	pid = fork();
	if (pid == 0) {
		int devnull = open("/dev/null", O_RDWR);

		if (devnull >= 0) {
			dup2(devnull, STDOUT_FILENO);
			dup2(devnull, STDERR_FILENO);
			if (devnull > STDERR_FILENO)
				close(devnull);
		}
		execlp("pw-cli", "pw-cli", "load-module",
		       "libpipewire-module-adapter", args, (char *)NULL);
		_exit(127);
	}

	if (pid > 0) {
		int status = 0;

		if (waitpid(pid, &status, 0) > 0 &&
		    WIFEXITED(status) && WEXITSTATUS(status) == 0) {
			fprintf(stderr,
				"[AUDIO-TAP] created sink '%s' via pw-cli\n",
				tap->node_name);
			return;
		}
	}

	fprintf(stderr,
		"[AUDIO-TAP][WARN] sink '%s' not found; install the PipeWire "
		"drop-in (sudo ./install.sh) for a persistent node\n",
		tap->node_name);
}

int everlive_audio_tap_start(const char *node_name)
{
	struct everlive_audio_tap *tap = &g_tap;
	int ret = 0;

	if (tap->loop)
		return 0;

	memset(tap, 0, sizeof(*tap));
	tap->channels = 2;
	snprintf(tap->node_name, sizeof(tap->node_name), "%s",
		 node_name && *node_name ? node_name : EVERLIVE_AUDIO_TAP_DEFAULT);

	__atomic_store_n(&g_ring_head, 0, __ATOMIC_RELAXED);
	__atomic_store_n(&g_ring_tail, 0, __ATOMIC_RELAXED);

	tap_pw_init_once();

	tap->loop = pw_thread_loop_new("everlive-audio-tap", NULL);
	if (!tap->loop)
		return -ENOMEM;

	if (pw_thread_loop_start(tap->loop) < 0) {
		pw_thread_loop_destroy(tap->loop);
		tap->loop = NULL;
		return -EIO;
	}

	pw_thread_loop_lock(tap->loop);

	tap->context = pw_context_new(pw_thread_loop_get_loop(tap->loop),
				      NULL, 0);
	if (!tap->context) {
		ret = -ENOMEM;
		goto fail;
	}

	tap->core = pw_context_connect(tap->context, NULL, 0);
	if (!tap->core) {
		ret = -EIO;
		goto fail;
	}

	pw_core_add_listener(tap->core, &tap->core_listener,
			     &tap_core_events, tap);

	tap->registry = pw_core_get_registry(tap->core, PW_VERSION_REGISTRY, 0);
	if (tap->registry)
		pw_registry_add_listener(tap->registry, &tap->registry_listener,
					 &tap_registry_events, tap);

	/*
	 * Round-trip so the registry is fully populated before we decide
	 * whether the drop-in sink exists.
	 */
	tap->pending_seq = pw_core_sync(tap->core, PW_ID_CORE, 0);
	if (pw_thread_loop_timed_wait(tap->loop, 2) != 0)
		fprintf(stderr,
			"[AUDIO-TAP][WARN] PipeWire did not answer the registry sync\n");

	tap_ensure_sink(tap);

	__atomic_store_n(&tap->running, 1, __ATOMIC_RELEASE);
	pw_thread_loop_unlock(tap->loop);

	fprintf(stderr, "[AUDIO-TAP] '%s' ready (%s)\n", tap->node_name,
		__atomic_load_n(&tap->target_seen, __ATOMIC_RELAXED) ?
		"sink from PipeWire config" : "runtime sink");
	return 0;

fail:
	tap_teardown_locked(tap);
	pw_thread_loop_unlock(tap->loop);
	pw_thread_loop_stop(tap->loop);
	pw_thread_loop_destroy(tap->loop);
	tap->loop = NULL;
	return ret;
}

/*
 * Speaker positions for the published layout.  5.1 uses the canonical
 * FL/FR/FC/LFE/RL/RR order, 7.1 adds the side pair in SPA's default order
 * (FL FR FC LFE RL RR SL SR), which is what the playback buffer carries.
 */
static void tap_set_positions(struct spa_audio_info_raw *info,
			      unsigned int channels)
{
	unsigned int i;

	for (i = 0; i < channels && i < SPA_AUDIO_MAX_CHANNELS; i++)
		info->position[i] = SPA_AUDIO_CHANNEL_UNKNOWN;

	info->position[0] = SPA_AUDIO_CHANNEL_FL;
	info->position[1] = SPA_AUDIO_CHANNEL_FR;
	if (channels >= 6) {
		info->position[2] = SPA_AUDIO_CHANNEL_FC;
		info->position[3] = SPA_AUDIO_CHANNEL_LFE;
		info->position[4] = SPA_AUDIO_CHANNEL_RL;
		info->position[5] = SPA_AUDIO_CHANNEL_RR;
	}
	if (channels >= 8) {
		info->position[6] = SPA_AUDIO_CHANNEL_SL;
		info->position[7] = SPA_AUDIO_CHANNEL_SR;
	}
}

void everlive_audio_tap_set_format(unsigned int rate_hz, unsigned int channels)
{
	struct everlive_audio_tap *tap = &g_tap;
	struct spa_audio_info_raw info;
	uint8_t buffer[1024];
	struct spa_pod_builder builder;
	const struct spa_pod *params[1];
	struct pw_properties *props;
	int res;

	if (!tap->loop || !tap->core)
		return;
	if (!rate_hz)
		rate_hz = 48000;
	if (channels != 2 && channels != 6 && channels != 8)
		channels = 2;

	if (tap->stream && tap->rate == (int)rate_hz &&
	    tap->channels == channels)
		return;

	/*
	 * Drop whatever is still queued in the old layout; the new stream uses a
	 * different frame size and would otherwise play the tail as garbage.
	 * Safe here: the RT thread is stopped under the thread-loop lock below.
	 */
	__atomic_store_n(&g_ring_tail,
			 __atomic_load_n(&g_ring_head, __ATOMIC_ACQUIRE),
			 __ATOMIC_RELEASE);

	pw_thread_loop_lock(tap->loop);

	if (tap->stream) {
		pw_stream_disconnect(tap->stream);
		pw_stream_destroy(tap->stream);
		tap->stream = NULL;
	}

	tap->rate = (int)rate_hz;
	__atomic_store_n(&tap->channels, channels, __ATOMIC_RELAXED);

	{
		char stream_name[128];
		char stream_desc[128];

		if (strcmp(tap->node_name, EVERLIVE_AUDIO_TAP_DEFAULT) == 0) {
			snprintf(stream_name, sizeof(stream_name),
				 "everlive-capture-tap");
			snprintf(stream_desc, sizeof(stream_desc),
				 "EverLive Capture Tap");
		} else {
			snprintf(stream_name, sizeof(stream_name),
				 "%.90s-tap", tap->node_name);
			snprintf(stream_desc, sizeof(stream_desc),
				 "EverLive Capture Tap (%.64s)",
				 tap->node_name);
		}

		props = pw_properties_new(PW_KEY_MEDIA_TYPE, "Audio",
					  PW_KEY_MEDIA_CATEGORY, "Capture",
					  PW_KEY_MEDIA_ROLE, "Production",
					  PW_KEY_APP_NAME, "EverLive-Capture",
					  PW_KEY_APP_ICON_NAME, "everlive",
					  PW_KEY_NODE_NAME, stream_name,
					  PW_KEY_NODE_DESCRIPTION, stream_desc,
					  PW_KEY_NODE_VIRTUAL, "true",
					  PW_KEY_TARGET_OBJECT, tap->node_name,
					  "node.dont-reconnect", "true",
					  NULL);
		if (!props) {
			pw_thread_loop_unlock(tap->loop);
			return;
		}

		tap->stream = pw_stream_new(tap->core, stream_desc, props);
	}
	if (!tap->stream) {
		pw_thread_loop_unlock(tap->loop);
		return;
	}

	pw_stream_add_listener(tap->stream, &tap->stream_listener,
			       &tap_stream_events, tap);

	spa_zero(info);
	info.format = SPA_AUDIO_FORMAT_S16_LE;
	info.rate = rate_hz;
	info.channels = channels;
	tap_set_positions(&info, channels);

	spa_pod_builder_init(&builder, buffer, sizeof(buffer));
	params[0] = spa_format_audio_raw_build(&builder, SPA_PARAM_EnumFormat,
					       &info);

	res = pw_stream_connect(tap->stream, PW_DIRECTION_OUTPUT, PW_ID_ANY,
				PW_STREAM_FLAG_AUTOCONNECT |
				PW_STREAM_FLAG_DONT_RECONNECT |
				PW_STREAM_FLAG_MAP_BUFFERS |
				PW_STREAM_FLAG_RT_PROCESS,
				params, 1);

	pw_thread_loop_unlock(tap->loop);

	if (res < 0)
		fprintf(stderr, "[AUDIO-TAP][WARN] connect failed (%s)\n",
			spa_strerror(res));
	else
		fprintf(stderr, "[AUDIO-TAP] publishing %u Hz S16 %u ch to '%s'\n",
			rate_hz, channels, tap->node_name);
}

void everlive_audio_tap_write(const void *data, size_t bytes,
			      unsigned int sample_bits)
{
	const uint8_t *src = data;
	unsigned int channels;
	size_t frame_bytes;

	if (!__atomic_load_n(&g_tap.running, __ATOMIC_RELAXED) ||
	    !data || !bytes)
		return;

	channels = __atomic_load_n(&g_tap.channels, __ATOMIC_RELAXED);
	if (channels < 2 || channels > TAP_MAX_CHANNELS)
		channels = 2;
	frame_bytes = (size_t)channels * TAP_SAMPLE_BYTES;

	if (sample_bits > 16) {
		/*
		 * The streamer hands us left-aligned S32LSB (S24_3LE was widened
		 * for SDL), so the top 16 bits are exactly the S16 sample.
		 */
		size_t samples = bytes / 4U;
		size_t i;

		samples -= samples % channels;
		if (samples * 2U > sizeof(g_convert)) {
			samples = sizeof(g_convert) / 2U;
			samples -= samples % channels;
		}

		for (i = 0; i < samples; i++) {
			int32_t v;
			uint16_t out;

			memcpy(&v, src + i * 4U, sizeof(v));
			out = (uint16_t)((uint32_t)v >> 16);
			memcpy(g_convert + i * 2U, &out, sizeof(out));
		}

		tap_ring_write(g_convert, samples * 2U);
	} else {
		/* Whole frames only: never split a channel group. */
		bytes -= bytes % frame_bytes;
		tap_ring_write(src, bytes);
	}
}

void everlive_audio_tap_stop(void)
{
	struct everlive_audio_tap *tap = &g_tap;

	if (!tap->loop)
		return;

	__atomic_store_n(&tap->running, 0, __ATOMIC_RELEASE);

	pw_thread_loop_lock(tap->loop);
	tap_teardown_locked(tap);
	pw_thread_loop_unlock(tap->loop);

	pw_thread_loop_stop(tap->loop);
	pw_thread_loop_destroy(tap->loop);
	tap->loop = NULL;
	tap->node_name[0] = '\0';
	tap->rate = 0;
	tap->channels = 0;
}

bool everlive_audio_tap_active(void)
{
	return __atomic_load_n(&g_tap.running, __ATOMIC_RELAXED) != 0;
}
