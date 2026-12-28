/* SPDX-License-Identifier: GPL-2.0-only */
/*
 * gc573_user_ipc.c — Unix control socket for the EverLive userspace streamer
 *
 * Design notes:
 *  - The control thread owns the socket, the client table and all JSON
 *    handling.  It never touches VFIO, SDL or the DMA ring.
 *  - The main loop publishes a stats snapshot through a seqlock; readers retry
 *    until they observe an even, stable sequence counter.
 *  - Requests are flat JSON objects, so a small scanner is enough.  A full
 *    JSON parser would add a dependency for no benefit; unknown fields are
 *    ignored and the raw "id" token is echoed back verbatim.
 *  - Replies are small (< 4 KiB) and the peer is always local, so a single
 *    send() loop is sufficient.  A client that cannot take its reply is dropped
 *    on its next read instead of being queued indefinitely.
 */

#include "everlive_compat.h"
#include "gc573_user_ipc.h"

#include <time.h>

/* JSON-RPC scanning, escaping, and server transport live in libeverlive-core. */
#include "everlive_json.h"
#include "everlive_ipc.h"
#include "everlive_ipc_server.h"

#define IPC_REPLY_MAX		3072U

static struct everlive_ipc_server g_ipc = {
	.listen_fd = -1,
	.epoll_fd = -1,
	.stop_fd = -1,
	.lock_fd = -1,
};

/* Published by the main loop, read by the control thread. */
static struct {
	unsigned int seq;
	struct gc573_stats data;
} g_snapshot;

/*
 * Mutations travel from the control thread (producer) to the render loop
 * (consumer) through this lock-free SPSC ring.  Neither side ever blocks.
 */
static struct {
	struct gc573_ipc_cmd ring[GC573_IPC_CMD_RING];
	unsigned int head;
	unsigned int tail;
} g_cmdq;

static bool ipc_cmd_push(const struct gc573_ipc_cmd *cmd)
{
	unsigned int head = __atomic_load_n(&g_cmdq.head, __ATOMIC_RELAXED);
	unsigned int next = (head + 1U) % GC573_IPC_CMD_RING;

	if (next == __atomic_load_n(&g_cmdq.tail, __ATOMIC_ACQUIRE))
		return false;	/* ring full: the render loop is behind */

	g_cmdq.ring[head] = *cmd;
	__atomic_store_n(&g_cmdq.head, next, __ATOMIC_RELEASE);
	return true;
}

bool gc573_ipc_poll_cmd(struct gc573_ipc_cmd *out)
{
	unsigned int tail = __atomic_load_n(&g_cmdq.tail, __ATOMIC_RELAXED);

	if (tail == __atomic_load_n(&g_cmdq.head, __ATOMIC_ACQUIRE))
		return false;

	*out = g_cmdq.ring[tail];
	__atomic_store_n(&g_cmdq.tail,
			 (tail + 1U) % GC573_IPC_CMD_RING, __ATOMIC_RELEASE);
	return true;
}

/* ------------------------------------------------------------------ */
/* Small helpers                                                       */
/* ------------------------------------------------------------------ */

static uint64_t ipc_now_ms(void)
{
	struct timespec ts;

	clock_gettime(CLOCK_MONOTONIC, &ts);
	return (uint64_t)ts.tv_sec * 1000U + (uint64_t)(ts.tv_nsec / 1000000L);
}

/* ------------------------------------------------------------------ */
/* Wire I/O                                                            */
/* ------------------------------------------------------------------ */

static void ipc_reply(int c, const char *id, const char *result_json)
{
	(void)everlive_ipc_server_send_result(c, id, result_json);
}

static void ipc_error(int c, const char *id, int code, const char *message)
{
	(void)everlive_ipc_server_send_error(c, id, code, message);
}

/* ------------------------------------------------------------------ */
/* Snapshot                                                            */
/* ------------------------------------------------------------------ */

static void ipc_snapshot_read(struct gc573_stats *out)
{
	for (;;) {
		unsigned int s1, s2;

		s1 = __atomic_load_n(&g_snapshot.seq, __ATOMIC_ACQUIRE);
		if (s1 & 1U)
			continue;	/* writer active, retry */
		*out = g_snapshot.data;
		s2 = __atomic_load_n(&g_snapshot.seq, __ATOMIC_ACQUIRE);
		if (s1 == s2)
			return;
	}
}

void gc573_ipc_publish_stats(const struct gc573_stats *stats)
{
	unsigned int seq = __atomic_load_n(&g_snapshot.seq, __ATOMIC_RELAXED);

	__atomic_store_n(&g_snapshot.seq, seq + 1U, __ATOMIC_RELEASE);
	g_snapshot.data = *stats;
	__atomic_store_n(&g_snapshot.seq, seq + 2U, __ATOMIC_RELEASE);
}

/* ------------------------------------------------------------------ */
/* Request handling                                                    */
/* ------------------------------------------------------------------ */

static void ipc_send_status(struct everlive_ipc_server *s, int c,
			    const char *id)
{
	struct gc573_stats st = { 0 };
	char result[IPC_REPLY_MAX];
	char path_esc[96];
	char label_esc[64];
	char pos_esc[24];
	char aspect_esc[24];
	char dll_esc[192];
	char scale_esc[24];
	char layout_esc[16];
	uint64_t age_ms;
	int n;

	ipc_snapshot_read(&st);
	age_ms = st.timestamp_ms ? ipc_now_ms() - st.timestamp_ms : 0;

	everlive_json_escape_into(path_esc, sizeof(path_esc), st.v4l2_path);
	everlive_json_escape_into(label_esc, sizeof(label_esc), st.audio_label);
	everlive_json_escape_into(pos_esc, sizeof(pos_esc), st.osd_position);
	everlive_json_escape_into(aspect_esc, sizeof(aspect_esc), st.aspect);
	everlive_json_escape_into(dll_esc, sizeof(dll_esc), st.framegen_dll_path);
	everlive_json_escape_into(scale_esc, sizeof(scale_esc), st.scale);
	everlive_json_escape_into(layout_esc, sizeof(layout_esc), st.audio_layout);

	n = snprintf(result, sizeof(result),
		     "{\"proto\":%d,\"version\":\"%s\",\"pid\":%ld,"
		     "\"headless\":%s,\"streaming\":%s,"
		     "\"signal\":{\"locked\":%s,\"width\":%u,\"height\":%u,"
		     "\"interlaced\":%s,\"rate_hz\":%.2f,"
		     "\"pixel_clock_khz\":%u},"
		     "\"video\":{\"fps\":%.2f,\"frames\":%llu,"
		     "\"dropped\":%llu,\"latency_ms\":%.2f,"
		     "\"ring_buffers\":%u,\"ring_channels\":%u,"
		     "\"output_width\":%u,\"output_height\":%u},"
		     "\"audio\":{\"state\":\"%s\",\"label\":\"%s\","
		     "\"rate_hz\":%u,\"channels\":%u,\"out_channels\":%u,"
		     "\"layout\":\"%s\",\"bits\":%u,"
		     "\"gain\":%.3f,\"muted\":%s},"
		     "\"v4l2\":{\"path\":\"%s\",\"configured\":%s,"
		     "\"width\":%u,\"height\":%u,\"frames\":%llu,"
		     "\"dropped\":%llu},"
		     "\"osd\":{\"enabled\":%s,\"position\":\"%s\"},"
		     "\"aspect\":\"%s\",\"scale\":\"%s\","
		     "\"vsync\":%s,\"fullscreen\":%s,"
		     "\"framegen\":{\"mode\":\"%s\",\"multiplier\":%d,\"present_fps\":%.2f,"
		     "\"output_fps\":%.2f,\"unique_fps\":%.2f,"
		     "\"raw_fps\":%.2f,\"flow_scale\":%.2f,"
		     "\"perf_mode\":%s,\"low_latency\":%s,"
		     "\"layer_found\":%s,"
		     "\"dll_found\":%s,\"dll_path\":\"%s\","
		     "\"vulkan_active\":%s,\"backend\":\"%s\",\"deduplicator_active\":%s},"
		     "\"led\":{\"r\":%u,\"g\":%u,\"b\":%u},"
		     "\"clients\":%u,\"age_ms\":%llu}",
		     GC573_IPC_PROTO_VERSION, s->version, (long)getpid(),
		     st.headless ? "true" : "false",
		     st.streaming ? "true" : "false",
		     st.signal_locked ? "true" : "false",
		     st.width, st.height,
		     st.interlaced ? "true" : "false",
		     (double)st.rate_x100 / 100.0, st.pixel_clock_khz,
		     st.fps, (unsigned long long)st.frames,
		     (unsigned long long)st.preview_dropped,
		     (double)st.frame_age_us / 1000.0,
		     st.ring_buffers, st.ring_channels,
		     st.output_width, st.output_height,
		     st.audio_state, label_esc,
		     st.audio_rate, st.audio_channels, st.audio_out_channels,
		     layout_esc, st.audio_bits,
		     (double)st.audio_gain,
		     st.audio_muted ? "true" : "false",
		     path_esc, st.v4l2_configured ? "true" : "false",
		     st.v4l2_width, st.v4l2_height,
		     (unsigned long long)st.v4l2_frames,
		     (unsigned long long)st.v4l2_dropped,
		     st.osd_enabled ? "true" : "false", pos_esc,
		     aspect_esc, scale_esc, st.vsync ? "true" : "false",
		     st.fullscreen ? "true" : "false",
		     st.framegen_mode,
		     st.framegen_multiplier > 1 ? st.framegen_multiplier : 2,
		     st.framegen_present_fps,
		     st.framegen_output_fps, st.framegen_unique_fps,
		     st.framegen_raw_fps, (double)st.framegen_flow_scale,
		     st.framegen_perf_mode ? "true" : "false",
		     st.framegen_low_latency ? "true" : "false",
		     st.framegen_layer_found ? "true" : "false",
		     st.framegen_dll_found ? "true" : "false", dll_esc,
		     st.framegen_vulkan_active ? "true" : "false",
		     st.framegen_native_backend ? "native" : "lsfg",
		     st.framegen_dedup_active ? "true" : "false",
		     st.led_r, st.led_g, st.led_b,
		     (unsigned int)gc573_ipc_has_clients(),
		     (unsigned long long)age_ms);

	if (n > 0 && (size_t)n < sizeof(result))
		ipc_reply(c, id, result);
	else
		ipc_error(c, id, -32603, "status serialization failed");
}

static void ipc_send_hello(struct everlive_ipc_server *s, int c,
			   const char *id)
{
	char result[768];
	char path_esc[128];
	int n;

	everlive_json_escape_into(path_esc, sizeof(path_esc), s->path);
	n = snprintf(result, sizeof(result),
		     "{\"proto\":%d,\"app\":\"everlive\",\"version\":\"%s\","
		     "\"pid\":%ld,\"socket\":\"%s\","
		     "\"methods\":[\"hello\",\"ping\",\"status.get\","
		     "\"led.set\",\"led.mode.set\",\"audio.volume.set\","
		     "\"audio.mute.set\",\"audio.channels.set\","
		     "\"osd.set\",\"osd.position.set\",\"osd.mode.set\","
		     "\"osd.cards.set\",\"osd.quicknav.toggle\","
		     "\"record.state\","
		     "\"aspect.set\",\"mode.set\",\"v4l2.set\","
		     "\"hdr.set\",\"hdr.passthrough\",\"hdr.exposure\","
		     "\"scale.set\",\"framegen.set\",\"toast.show\","
		     "\"edid.set\",\"hotplug\"]}",
		     GC573_IPC_PROTO_VERSION, s->version, (long)getpid(),
		     path_esc);
	if (n > 0 && (size_t)n < sizeof(result))
		ipc_reply(c, id, result);
	else
		ipc_error(c, id, -32603, "hello serialization failed");
}

/* ------------------------------------------------------------------ */
/* Mutating methods (queued for the render loop)                       */
/* ------------------------------------------------------------------ */

static int parse_led_mode(const char *name)
{
	if (!strcasecmp(name, "static") || !strcasecmp(name, "solid"))
		return GC573_IPC_LED_STATIC;
	if (!strcasecmp(name, "wave"))
		return GC573_IPC_LED_WAVE;
	if (!strcasecmp(name, "rainbow") || !strcasecmp(name, "cycle"))
		return GC573_IPC_LED_RAINBOW;
	if (!strcasecmp(name, "off") || !strcasecmp(name, "dark"))
		return GC573_IPC_LED_OFF;
	return -1;
}

static int parse_osd_position(const char *name)
{
	if (!strcasecmp(name, "top") || !strcasecmp(name, "tr") ||
	    !strcasecmp(name, "tl") || !strcasecmp(name, "top-right") ||
	    !strcasecmp(name, "top-left"))
		return GC573_IPC_OSD_TOP;
	if (!strcasecmp(name, "bottom") || !strcasecmp(name, "br") ||
	    !strcasecmp(name, "bl") || !strcasecmp(name, "bottom-right") ||
	    !strcasecmp(name, "bottom-left"))
		return GC573_IPC_OSD_BOTTOM;
	return -1;
}

static int parse_osd_mode(const char *name)
{
	if (!strcasecmp(name, "auto"))
		return GC573_IPC_OSD_MODE_AUTO;
	if (!strcasecmp(name, "compact"))
		return GC573_IPC_OSD_MODE_COMPACT;
	if (!strcasecmp(name, "card") || !strcasecmp(name, "full"))
		return GC573_IPC_OSD_MODE_CARD;
	return -1;
}

static int parse_aspect_mode(const char *name)
{
	if (!strcasecmp(name, "auto"))
		return GC573_IPC_ASPECT_AUTO;
	if (!strcasecmp(name, "16:9") || !strcasecmp(name, "16/9"))
		return GC573_IPC_ASPECT_16_9;
	if (!strcasecmp(name, "4:3") || !strcasecmp(name, "4/3"))
		return GC573_IPC_ASPECT_4_3;
	if (!strcasecmp(name, "stretch") || !strcasecmp(name, "fill"))
		return GC573_IPC_ASPECT_STRETCH;
	return -1;
}

/*
 * Canonical playback layout names.  The wire protocol only accepts these four
 * spellings (case-insensitive); aliases stay a streamer-side convenience.
 */
static const char *parse_audio_layout(const char *name)
{
	if (!strcasecmp(name, "auto"))
		return "auto";
	if (!strcasecmp(name, "stereo"))
		return "stereo";
	if (!strcasecmp(name, "5.1"))
		return "5.1";
	if (!strcasecmp(name, "7.1"))
		return "7.1";
	return NULL;
}

static void ipc_push_and_reply(int c, const char *id,
			       const struct gc573_ipc_cmd *cmd)
{
	if (!ipc_cmd_push(cmd)) {
		ipc_error(c, id, -32001, "command queue full, retry");
		return;
	}
	ipc_reply(c, id, "{\"ok\":true}");
}

static void ipc_handle_led_set(int c, const char *id,
			       const char *line)
{
	struct gc573_ipc_cmd cmd = { .kind = GC573_IPC_CMD_LED_SET };
	long r, g, b;

	if (!everlive_json_get_long(line, "r", &r) || !everlive_json_get_long(line, "g", &g) ||
	    !everlive_json_get_long(line, "b", &b)) {
		ipc_error(c, id, -32602, "invalid params: r, g, b required");
		return;
	}

	cmd.a = (int32_t)clamp(r, 0L, 255L);
	cmd.b = (int32_t)clamp(g, 0L, 255L);
	cmd.c = (int32_t)clamp(b, 0L, 255L);
	ipc_push_and_reply(c, id, &cmd);
}

static void ipc_handle_led_mode(int c, const char *id,
				const char *line)
{
	struct gc573_ipc_cmd cmd = { .kind = GC573_IPC_CMD_LED_MODE };
	char mode[24];
	int code;

	if (!everlive_json_get_string(line, "mode", mode, sizeof(mode))) {
		ipc_error(c, id, -32602, "invalid params: mode required");
		return;
	}

	code = parse_led_mode(mode);
	if (code < 0) {
		ipc_error(c, id, -32602,
			  "unknown mode: static|wave|rainbow|off");
		return;
	}

	cmd.a = code;
	ipc_push_and_reply(c, id, &cmd);
}

static void ipc_handle_audio_gain(int c, const char *id,
				  const char *line)
{
	struct gc573_ipc_cmd cmd = { .kind = GC573_IPC_CMD_AUDIO_GAIN };
	double gain;

	if (!everlive_json_get_double(line, "gain", &gain)) {
		ipc_error(c, id, -32602, "invalid params: gain required");
		return;
	}

	if (gain < 0.0)
		gain = 0.0;
	if (gain > 1.5)
		gain = 1.5;

	cmd.f = (float)gain;
	ipc_push_and_reply(c, id, &cmd);
}

static void ipc_handle_audio_mute(int c, const char *id,
				  const char *line)
{
	struct gc573_ipc_cmd cmd = { .kind = GC573_IPC_CMD_AUDIO_MUTE };
	bool muted;

	if (!everlive_json_get_bool(line, "muted", &muted)) {
		ipc_error(c, id, -32602, "invalid params: muted required");
		return;
	}

	cmd.a = muted ? 1 : 0;
	ipc_push_and_reply(c, id, &cmd);
}

static void ipc_handle_audio_channels(int c, const char *id,
				      const char *line)
{
	struct gc573_ipc_cmd cmd = { .kind = GC573_IPC_CMD_AUDIO_CHANNELS };
	char mode[16];
	const char *canonical;

	if (!everlive_json_get_string(line, "mode", mode, sizeof(mode))) {
		ipc_error(c, id, -32602, "invalid params: mode required");
		return;
	}

	canonical = parse_audio_layout(mode);
	if (!canonical) {
		ipc_error(c, id, -32602, "unknown mode: auto|stereo|5.1|7.1");
		return;
	}

	snprintf(cmd.mode, sizeof(cmd.mode), "%s", canonical);
	ipc_push_and_reply(c, id, &cmd);
}

static void ipc_handle_osd_enable(int c, const char *id,
				  const char *line)
{
	struct gc573_ipc_cmd cmd = { .kind = GC573_IPC_CMD_OSD_ENABLE };
	bool enabled;

	if (!everlive_json_get_bool(line, "enabled", &enabled)) {
		ipc_error(c, id, -32602, "invalid params: enabled required");
		return;
	}

	cmd.a = enabled ? 1 : 0;
	ipc_push_and_reply(c, id, &cmd);
}

static void ipc_handle_osd_position(int c, const char *id,
				    const char *line)
{
	struct gc573_ipc_cmd cmd = { .kind = GC573_IPC_CMD_OSD_POSITION };
	char pos[24];
	int code;

	if (!everlive_json_get_string(line, "pos", pos, sizeof(pos))) {
		ipc_error(c, id, -32602, "invalid params: pos required");
		return;
	}

	code = parse_osd_position(pos);
	if (code < 0) {
		ipc_error(c, id, -32602, "unknown pos: top|bottom");
		return;
	}

	cmd.a = code;
	ipc_push_and_reply(c, id, &cmd);
}

static void ipc_handle_osd_mode(int c, const char *id,
				const char *line)
{
	struct gc573_ipc_cmd cmd = { .kind = GC573_IPC_CMD_OSD_MODE };
	char mode[16];
	int code;

	if (!everlive_json_get_string(line, "mode", mode, sizeof(mode))) {
		ipc_error(c, id, -32602, "invalid params: mode required");
		return;
	}

	code = parse_osd_mode(mode);
	if (code < 0) {
		ipc_error(c, id, -32602, "unknown mode: auto|compact|card");
		return;
	}

	cmd.a = code;
	ipc_push_and_reply(c, id, &cmd);
}

static void ipc_handle_record_state(int c, const char *id,
				    const char *line)
{
	struct gc573_ipc_cmd cmd = { .kind = GC573_IPC_CMD_RECORD_STATE };
	bool active;

	if (!everlive_json_get_bool(line, "active", &active)) {
		ipc_error(c, id, -32602, "invalid params: active required");
		return;
	}
	cmd.a = active ? 1 : 0;
	ipc_push_and_reply(c, id, &cmd);
}

static void ipc_handle_aspect(int c, const char *id,
			      const char *line)
{
	struct gc573_ipc_cmd cmd = { .kind = GC573_IPC_CMD_ASPECT };
	char mode[24];
	int code;

	if (!everlive_json_get_string(line, "mode", mode, sizeof(mode))) {
		ipc_error(c, id, -32602, "invalid params: mode required");
		return;
	}

	code = parse_aspect_mode(mode);
	if (code < 0) {
		ipc_error(c, id, -32602,
			  "unknown mode: auto|16:9|4:3|stretch");
		return;
	}

	cmd.a = code;
	ipc_push_and_reply(c, id, &cmd);
}

static void ipc_handle_scale(int c, const char *id,
			     const char *line)
{
	struct gc573_ipc_cmd cmd = { .kind = GC573_IPC_CMD_SCALE };
	char mode[16];

	if (!everlive_json_get_string(line, "mode", mode, sizeof(mode))) {
		ipc_error(c, id, -32602, "invalid params: mode required");
		return;
	}

	if (!strcasecmp(mode, "integer") || !strcasecmp(mode, "nearest"))
		cmd.a = 1;
	else if (!strcasecmp(mode, "fit") || !strcasecmp(mode, "aspect"))
		cmd.a = 0;
	else {
		ipc_error(c, id, -32602, "unknown mode: fit|integer");
		return;
	}

	ipc_push_and_reply(c, id, &cmd);
}

static void ipc_handle_hdr(int c, const char *id,
			   const char *line)
{
	struct gc573_ipc_cmd cmd = { .kind = GC573_IPC_CMD_HDR };
	char mode[16];
	double exposure = 0.0;
	bool passthrough = false;

	cmd.f = -999.0f; /* -999 means leave current exposure unchanged */

	if (!everlive_json_get_string(line, "mode", mode, sizeof(mode))) {
		ipc_error(c, id, -32602, "invalid params: mode required");
		return;
	}

	if (!strcasecmp(mode, "auto") || !strcasecmp(mode, "on")) {
		cmd.a = 1;
	} else if (!strcasecmp(mode, "passthrough")) {
		cmd.a = 1;
		cmd.b = 1;
	} else if (!strcasecmp(mode, "off") || !strcasecmp(mode, "bypass")) {
		cmd.a = 0;
	} else {
		ipc_error(c, id, -32602, "unknown mode: auto|off|passthrough");
		return;
	}

	if (everlive_json_get_bool(line, "passthrough", &passthrough))
		cmd.b = passthrough ? 1 : 0;

	if (everlive_json_get_double(line, "exposure", &exposure)) {
		if (exposure < -2.0)
			exposure = -2.0;
		if (exposure > 2.0)
			exposure = 2.0;
		cmd.f = (float)exposure;
	}

	ipc_push_and_reply(c, id, &cmd);
}

static void ipc_handle_hdr_passthrough(int c, const char *id,
				       const char *line)
{
	struct gc573_ipc_cmd cmd = { .kind = GC573_IPC_CMD_HDR };
	bool enable = false;

	cmd.f = -999.0f; /* leave exposure unchanged */

	if (!everlive_json_get_bool(line, "enabled", &enable) &&
	    !everlive_json_get_bool(line, "passthrough", &enable)) {
		char mode[16];
		if (everlive_json_get_string(line, "mode", mode, sizeof(mode)))
			enable = (!strcasecmp(mode, "on") || !strcasecmp(mode, "true") ||
				  !strcasecmp(mode, "passthrough"));
	}

	cmd.a = 1; /* keep HDR active */
	cmd.b = enable ? 1 : 0;
	ipc_push_and_reply(c, id, &cmd);
}

static void ipc_handle_framegen(int c, const char *id,
				const char *line)
{
	struct gc573_ipc_cmd cmd = { .kind = GC573_IPC_CMD_FRAMEGEN };
	char mode[16];
	char backend[16];
	bool flag;
	double scale;
	double mult;

	/* -1 / negative means "leave unchanged". */
	cmd.a = -1;
	cmd.b = -1;
	cmd.c = -1;
	cmd.d = -1;
	cmd.f = -1.0f;

	if (everlive_json_get_string(line, "mode", mode, sizeof(mode))) {
		if (!strcasecmp(mode, "off") || !strcasecmp(mode, "none"))
			cmd.a = GC573_IPC_FG_OFF;
		else if (!strcasecmp(mode, "60to120") ||
			 !strcasecmp(mode, "2x") ||
			 !strcasecmp(mode, "60") ||
			 !strcasecmp(mode, "120")) {
			cmd.a = GC573_IPC_FG_60_TO_120;
			cmd.d = 2;
		} else if (!strcasecmp(mode, "3x") ||
			   !strcasecmp(mode, "60to180") ||
			   !strcasecmp(mode, "180")) {
			cmd.a = GC573_IPC_FG_60_TO_120;
			cmd.d = 3;
		} else if (!strcasecmp(mode, "4x") ||
			   !strcasecmp(mode, "60to240") ||
			   !strcasecmp(mode, "240")) {
			cmd.a = GC573_IPC_FG_60_TO_120;
			cmd.d = 4;
		} else if (!strcasecmp(mode, "30to60") ||
			   !strcasecmp(mode, "30") ||
			   !strcasecmp(mode, "dedup"))
			cmd.a = GC573_IPC_FG_30_TO_60;
		else if (!strcasecmp(mode, "30to90") ||
			 !strcasecmp(mode, "90")) {
			cmd.a = GC573_IPC_FG_30_TO_60;
			cmd.d = 3;
		} else if (!strcasecmp(mode, "30to120")) {
			cmd.a = GC573_IPC_FG_30_TO_60;
			cmd.d = 4;
		} else {
			ipc_error(c, id, -32602,
				  "unknown mode: off|2x|3x|4x|60to120|30to60");
			return;
		}
	}

	if (everlive_json_get_double(line, "multiplier", &mult)) {
		int m = (int)(mult + 0.5);
		if (m < 2)
			m = 2;
		if (m > 4)
			m = 4;
		cmd.d = m;
	}
	if (everlive_json_get_bool(line, "dedup", &flag)) {
		if (cmd.a != GC573_IPC_FG_OFF)
			cmd.a = flag ? GC573_IPC_FG_30_TO_60
				     : GC573_IPC_FG_60_TO_120;
	}

	if (everlive_json_get_double(line, "flow_scale", &scale)) {
		if (scale < 0.5)
			scale = 0.5;
		if (scale > 1.0)
			scale = 1.0;
		cmd.f = (float)scale;
	}
	if (everlive_json_get_bool(line, "perf_mode", &flag))
		cmd.b = flag ? 1 : 0;
	if (everlive_json_get_bool(line, "low_latency", &flag))
		cmd.c = flag ? 1 : 0;
	if (everlive_json_get_string(line, "backend", backend, sizeof(backend))) {
		if (!strcasecmp(backend, "native") ||
		    !strcasecmp(backend, "builtin"))
			snprintf(cmd.mode, sizeof(cmd.mode), "native");
		else if (!strcasecmp(backend, "lsfg") ||
			 !strcasecmp(backend, "lsfg-vk"))
			snprintf(cmd.mode, sizeof(cmd.mode), "lsfg");
		else {
			ipc_error(c, id, -32602,
				  "unknown backend: lsfg|native");
			return;
		}
	}

	if (cmd.a < 0 && cmd.b < 0 && cmd.c < 0 && cmd.d < 0 &&
	    cmd.f < 0.0f && !cmd.mode[0]) {
		ipc_error(c, id, -32602,
			  "invalid params: mode, multiplier, dedup, backend, flow_scale, perf_mode or low_latency required");
		return;
	}

	ipc_push_and_reply(c, id, &cmd);
}

static void ipc_handle_mode(int c, const char *id,
			    const char *line)
{
	struct gc573_ipc_cmd cmd = { .kind = GC573_IPC_CMD_MODE };
	char mode[24];
	long pwid = -1;

	if (!everlive_json_get_string(line, "mode", mode, sizeof(mode))) {
		ipc_error(c, id, -32602, "invalid params: mode required");
		return;
	}

	if (!strcasecmp(mode, "gaming") || !strcasecmp(mode, "window")) {
		cmd.a = GC573_IPC_MODE_GAMING;
	} else if (!strcasecmp(mode, "headless") ||
		   !strcasecmp(mode, "studio")) {
		cmd.a = GC573_IPC_MODE_HEADLESS;
	} else {
		ipc_error(c, id, -32602, "unknown mode: gaming|headless");
		return;
	}

	if (everlive_json_get_long(line, "parent_winid", &pwid) && pwid >= 0) {
		snprintf(cmd.path, sizeof(cmd.path), "%lu",
			 (unsigned long)pwid);
	} else {
		(void)everlive_json_get_string(line, "parent_winid",
					       cmd.path, sizeof(cmd.path));
	}

	ipc_push_and_reply(c, id, &cmd);
}

static void ipc_handle_v4l2(int c, const char *id,
			    const char *line)
{
	struct gc573_ipc_cmd cmd = { .kind = GC573_IPC_CMD_V4L2 };
	char device[64];
	bool enabled;

	if (!everlive_json_get_bool(line, "enabled", &enabled)) {
		ipc_error(c, id, -32602, "invalid params: enabled required");
		return;
	}

	cmd.a = enabled ? 1 : 0;

	if (everlive_json_get_string(line, "device", device, sizeof(device))) {
		/* Only character devices; allowlist /dev/video[0-9]+ */
		if (strncmp(device, "/dev/video", 10) != 0) {
			ipc_error(c, id, -32602, "device must match /dev/video[0-9]+");
			return;
		}
		for (const char *p = device + 10; *p; p++) {
			if (*p < '0' || *p > '9') {
				ipc_error(c, id, -32602, "device must match /dev/video[0-9]+");
				return;
			}
		}
		snprintf(cmd.path, sizeof(cmd.path), "%s", device);
	}

	ipc_push_and_reply(c, id, &cmd);
}

static void ipc_handle_edid_set(int c, const char *id,
				const char *line)
{
	struct gc573_ipc_cmd cmd = { .kind = GC573_IPC_CMD_EDID };
	char name[64];

	if (!everlive_json_get_string(line, "profile", name, sizeof(name)) &&
	    !everlive_json_get_string(line, "name", name, sizeof(name))) {
		ipc_error(c, id, -32602, "invalid params: profile required");
		return;
	}
	if (!name[0]) {
		ipc_error(c, id, -32602, "invalid params: empty profile");
		return;
	}

	snprintf(cmd.path, sizeof(cmd.path), "%s", name);
	ipc_push_and_reply(c, id, &cmd);
}

static void ipc_handle_hotplug(int c, const char *id,
			       const char *line)
{
	struct gc573_ipc_cmd cmd = { .kind = GC573_IPC_CMD_HOTPLUG };
	bool pulse = true;
	char action[16];

	if (everlive_json_get_bool(line, "pulse", &pulse))
		cmd.a = pulse ? 1 : 0;
	if (everlive_json_get_string(line, "action", action, sizeof(action)))
		cmd.a = (strcasecmp(action, "off") != 0 &&
			 strcasecmp(action, "disable") != 0 &&
			 strcasecmp(action, "0") != 0);

	ipc_push_and_reply(c, id, &cmd);
}

static void ipc_handle_hdr_exposure(int c, const char *id,
				    const char *line)
{
	struct gc573_ipc_cmd cmd = { .kind = GC573_IPC_CMD_HDR_EV };
	double exposure = 0.0;

	if (!everlive_json_get_double(line, "exposure", &exposure) &&
	    !everlive_json_get_double(line, "ev", &exposure)) {
		ipc_error(c, id, -32602, "invalid params: exposure required");
		return;
	}

	if (exposure < -2.0)
		exposure = -2.0;
	if (exposure > 2.0)
		exposure = 2.0;
	cmd.f = (float)exposure;
	ipc_push_and_reply(c, id, &cmd);
}

static void ipc_handle_toast_show(int c, const char *id,
				   const char *line)
{
	struct gc573_ipc_cmd cmd = { .kind = GC573_IPC_CMD_TOAST };
	char msg[64] = { 0 };

	if (everlive_json_get_string(line, "message", msg, sizeof(msg)) ||
	    everlive_json_get_string(line, "text", msg, sizeof(msg))) {
		snprintf(cmd.path, sizeof(cmd.path), "%s", msg);
	} else {
		snprintf(cmd.path, sizeof(cmd.path), "Notification");
	}

	ipc_push_and_reply(c, id, &cmd);
}

static pthread_mutex_t g_osd_cards_lock = PTHREAD_MUTEX_INITIALIZER;
static char g_osd_cards_spec[1024];
static int g_osd_cards_active = -1;

void gc573_ipc_copy_osd_cards(char *buf, size_t size, int *active_out)
{
	pthread_mutex_lock(&g_osd_cards_lock);
	if (buf && size > 0)
		snprintf(buf, size, "%s", g_osd_cards_spec);
	if (active_out)
		*active_out = g_osd_cards_active;
	pthread_mutex_unlock(&g_osd_cards_lock);
}

static void ipc_handle_osd_cards(int c, const char *id, const char *line)
{
	struct gc573_ipc_cmd cmd = { .kind = GC573_IPC_CMD_OSD_CARDS };
	char spec[1024] = "";
	long active = -1;

	(void)everlive_json_get_string(line, "cards", spec, sizeof(spec));
	if (!everlive_json_get_long(line, "active", &active))
		active = -1;
	pthread_mutex_lock(&g_osd_cards_lock);
	snprintf(g_osd_cards_spec, sizeof(g_osd_cards_spec), "%s", spec);
	g_osd_cards_active = (int)active;
	pthread_mutex_unlock(&g_osd_cards_lock);
	ipc_push_and_reply(c, id, &cmd);
}

static bool ipc_dispatch(int c, const char *id, const char *method,
			 const char *line, void *userdata)
{
	struct everlive_ipc_server *s = userdata;

	if (strcmp(method, "hello") == 0) {
		ipc_send_hello(s, c, id);
	} else if (strcmp(method, "ping") == 0) {
		ipc_reply(c, id, "\"pong\"");
	} else if (strcmp(method, "status.get") == 0) {
		ipc_send_status(s, c, id);
	} else if (strcmp(method, "led.set") == 0) {
		ipc_handle_led_set(c, id, line);
	} else if (strcmp(method, "led.mode.set") == 0) {
		ipc_handle_led_mode(c, id, line);
	} else if (strcmp(method, "audio.volume.set") == 0) {
		ipc_handle_audio_gain(c, id, line);
	} else if (strcmp(method, "audio.mute.set") == 0) {
		ipc_handle_audio_mute(c, id, line);
	} else if (strcmp(method, "audio.channels.set") == 0) {
		ipc_handle_audio_channels(c, id, line);
	} else if (strcmp(method, "osd.set") == 0) {
		ipc_handle_osd_enable(c, id, line);
	} else if (strcmp(method, "osd.position.set") == 0) {
		ipc_handle_osd_position(c, id, line);
	} else if (strcmp(method, "osd.mode.set") == 0) {
		ipc_handle_osd_mode(c, id, line);
	} else if (strcmp(method, "osd.cards.set") == 0) {
		ipc_handle_osd_cards(c, id, line);
	} else if (strcmp(method, "osd.quicknav.toggle") == 0) {
		struct gc573_ipc_cmd cmd = { .kind = GC573_IPC_CMD_QUICKNAV_TOGGLE };
		ipc_push_and_reply(c, id, &cmd);
	} else if (strcmp(method, "record.state") == 0) {
		ipc_handle_record_state(c, id, line);
	} else if (strcmp(method, "aspect.set") == 0) {
		ipc_handle_aspect(c, id, line);
	} else if (strcmp(method, "mode.set") == 0) {
		ipc_handle_mode(c, id, line);
	} else if (strcmp(method, "v4l2.set") == 0) {
		ipc_handle_v4l2(c, id, line);
	} else if (strcmp(method, "hdr.set") == 0) {
		ipc_handle_hdr(c, id, line);
	} else if (strcmp(method, "hdr.passthrough") == 0) {
		ipc_handle_hdr_passthrough(c, id, line);
	} else if (strcmp(method, "hdr.exposure") == 0) {
		ipc_handle_hdr_exposure(c, id, line);
	} else if (strcmp(method, "edid.set") == 0) {
		ipc_handle_edid_set(c, id, line);
	} else if (strcmp(method, "hotplug") == 0) {
		ipc_handle_hotplug(c, id, line);
	} else if (strcmp(method, "scale.set") == 0) {
		ipc_handle_scale(c, id, line);
	} else if (strcmp(method, "framegen.set") == 0) {
		ipc_handle_framegen(c, id, line);
	} else if (strcmp(method, "toast.show") == 0) {
		ipc_handle_toast_show(c, id, line);
	} else {
		return false;
	}
	return true;
}

int gc573_ipc_start(const char *version, const char *socket_override)
{
	struct everlive_ipc_server_config cfg = {
		.version = version,
		.socket_override = socket_override,
		.log_prefix = "GC573-USER",
		.dispatch = ipc_dispatch,
		.userdata = &g_ipc,
	};
	int ret;

	if (everlive_ipc_server_listen_fd(&g_ipc) >= 0)
		return 0;

	__atomic_store_n(&g_cmdq.head, 0, __ATOMIC_RELAXED);
	__atomic_store_n(&g_cmdq.tail, 0, __ATOMIC_RELAXED);

	ret = everlive_ipc_server_init(&g_ipc, &cfg);
	if (ret < 0)
		return ret;

	ret = everlive_ipc_server_start_thread(&g_ipc);
	if (ret < 0) {
		everlive_ipc_server_stop(&g_ipc);
		return ret;
	}

	pr_info("IPC control socket: %s (JSON-RPC %d, read-only)", g_ipc.path,
		GC573_IPC_PROTO_VERSION);
	return 0;
}

void gc573_ipc_stop(void)
{
	everlive_ipc_server_stop(&g_ipc);
}

bool gc573_ipc_has_clients(void)
{
	return everlive_ipc_server_has_clients(&g_ipc);
}

const char *gc573_ipc_socket_path(void)
{
	return everlive_ipc_server_socket_path(&g_ipc);
}
