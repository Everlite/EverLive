// SPDX-License-Identifier: GPL-2.0-only
/*
 * gc570d-jsonrpc.c — Unified JSON-RPC 2.0 control socket for the GC570D
 *
 * Transport: newline-delimited JSON-RPC 2.0 over AF_UNIX, exactly like the
 * GC573 streamer.  The daemon loop polls the listener and every connected
 * client, then calls gc570d_jsonrpc_service() to drain request lines.  No
 * extra thread is used, so hardware access stays serialized with the
 * watchdog and re-initialization paths.
 */

#include "gc570d-jsonrpc.h"

#include "gc570d.h"
#include "gc570d_everlive.h"
#include "everlive_json.h"
#include "everlive_ipc.h"
#include "everlive_ipc_server.h"

#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <strings.h>
#include <time.h>
#include <unistd.h>

#define RPC_RESULT_MAX	6144

static struct everlive_ipc_server g_srv = {
	.listen_fd = -1,
	.epoll_fd = -1,
	.stop_fd = -1,
	.lock_fd = -1,
};
static struct gc570d_dev *g_dev;
static void (*g_stats_fn)(struct gc570d_jsonrpc_stats *out);

/* Per-input FPS estimation from the monotonic frame counters. */
static uint64_t g_last_seq[2];
static uint64_t g_last_fps_ns[2];
static double g_fps[2];

/* Last LED colour applied through this interface. */
static bool g_led_valid;
static unsigned int g_led_r;
static unsigned int g_led_g;
static unsigned int g_led_b;

static uint64_t rpc_now_ns(void)
{
	struct timespec ts;

	clock_gettime(CLOCK_MONOTONIC, &ts);
	return (uint64_t)ts.tv_sec * 1000000000ULL + (uint64_t)ts.tv_nsec;
}

static void rpc_reply(int fd, const char *id, const char *result_json)
{
	(void)everlive_ipc_server_send_result(fd, id, result_json);
}

static void rpc_error(int fd, const char *id, int code, const char *message)
{
	(void)everlive_ipc_server_send_error(fd, id, code, message);
}

/* ------------------------------------------------------------------ */
/* status.get                                                          */
/* ------------------------------------------------------------------ */

static double rpc_port_fps(int port, uint64_t seq, uint64_t now)
{
	if (g_last_fps_ns[port] && now > g_last_fps_ns[port] &&
	    seq >= g_last_seq[port]) {
		g_fps[port] = (double)(seq - g_last_seq[port]) * 1000000000.0 /
			      (double)(now - g_last_fps_ns[port]);
	}
	g_last_seq[port] = seq;
	g_last_fps_ns[port] = now;
	return g_fps[port];
}

static void rpc_status(int fd, const char *id)
{
	struct gc570d_jsonrpc_stats st;
	struct everlive_fg_stats fgst;
	struct gc570d_dev *gc = g_dev;
	char result[RPC_RESULT_MAX];
	char path_esc[96];
	char fg_dll_esc[192];
	uint64_t now = rpc_now_ns();
	int port = gc570d_everlive_port();
	unsigned int src_w = 0;
	unsigned int src_h = 0;
	unsigned int out_w = 0;
	unsigned int out_h = 0;
	unsigned int rate = 0;
	unsigned int audio_rate = 48000;
	unsigned int audio_ch = 2;
	unsigned int led_r = 0;
	unsigned int led_g = 0;
	unsigned int led_b = 0;
	bool streaming = false;
	bool no_signal = true;
	bool interlaced = false;
	double fps;
	int n;

	if (port < 0 || port > 1)
		port = 0;

	memset(&st, 0, sizeof(st));
	if (g_stats_fn)
		g_stats_fn(&st);

	if (gc) {
		if (port == 0) {
			streaming = READ_ONCE(gc->video0_streaming);
			no_signal = READ_ONCE(gc->video0_no_signal);
			interlaced = READ_ONCE(gc->video0_input_interlaced);
			src_w = READ_ONCE(gc->video0_source_width);
			src_h = READ_ONCE(gc->video0_source_height);
			rate = READ_ONCE(gc->video0_source_fps);
			out_w = READ_ONCE(gc->video0_width);
			out_h = READ_ONCE(gc->video0_height);
			audio_rate = READ_ONCE(gc->audio0_rate);
			audio_ch = READ_ONCE(gc->audio0_channels);
			led_r = gc->led_subleds[0].brightness;
			led_g = gc->led_subleds[1].brightness;
			led_b = gc->led_subleds[2].brightness;
		} else {
			streaming = READ_ONCE(gc->video_streaming);
			no_signal = READ_ONCE(gc->video_no_signal);
			interlaced = READ_ONCE(gc->video_input_interlaced);
			src_w = READ_ONCE(gc->video_source_width);
			src_h = READ_ONCE(gc->video_source_height);
			rate = READ_ONCE(gc->video_source_fps);
			out_w = READ_ONCE(gc->video_width);
			out_h = READ_ONCE(gc->video_height);
			audio_rate = READ_ONCE(gc->audio_rate);
			audio_ch = READ_ONCE(gc->audio_channels);
			led_r = gc->led_subleds[0].brightness;
			led_g = gc->led_subleds[1].brightness;
			led_b = gc->led_subleds[2].brightness;
		}
	}

	if (g_led_valid) {
		led_r = g_led_r;
		led_g = g_led_g;
		led_b = g_led_b;
	}

	if (!src_w)
		src_w = out_w ? out_w : GC570D_WIDTH;
	if (!src_h)
		src_h = out_h ? out_h : GC570D_HEIGHT;
	if (!out_w)
		out_w = src_w;
	if (!out_h)
		out_h = src_h;
	if (!rate)
		rate = 60;
	if (!audio_rate)
		audio_rate = 48000;
	if (!audio_ch)
		audio_ch = 2;

	fps = rpc_port_fps(port, st.video_seq[port], now);
	everlive_json_escape_into(path_esc, sizeof(path_esc),
				  gc570d_everlive_v4l2(port));
	gc570d_everlive_get_framegen_stats(&fgst);
	everlive_json_escape_into(fg_dll_esc, sizeof(fg_dll_esc),
				  fgst.dll_path);

	n = snprintf(result, sizeof(result),
		     "{\"proto\":1,\"version\":\"%s\",\"pid\":%ld,"
		     "\"headless\":%s,\"streaming\":%s,"
		     "\"signal\":{\"locked\":%s,\"width\":%u,\"height\":%u,"
		     "\"interlaced\":%s,\"rate_hz\":%.2f,"
		     "\"pixel_clock_khz\":%u},"
		     "\"video\":{\"fps\":%.2f,\"frames\":%llu,"
		     "\"ring_buffers\":4,\"ring_channels\":4,"
		     "\"output_width\":%u,\"output_height\":%u},"
		     "\"audio\":{\"state\":\"lpcm\",\"label\":\"L-PCM 48kHz\","
		     "\"rate_hz\":%u,\"channels\":%u,\"out_channels\":%u,"
		     "\"layout\":\"stereo\",\"bits\":16,"
		     "\"gain\":%.3f,\"muted\":%s},"
		     "\"v4l2\":{\"path\":\"%s\",\"configured\":%s,"
		     "\"width\":%u,\"height\":%u,\"frames\":%llu,"
		     "\"dropped\":%llu},"
		     "\"osd\":{\"enabled\":%s,\"position\":\"%s\"},"
		     "\"aspect\":\"%s\",\"scale\":\"%s\","
		     "\"vsync\":false,\"fullscreen\":false,"
		     "\"framegen\":{\"mode\":\"%s\",\"multiplier\":%d,"
		     "\"present_fps\":%.2f,\"output_fps\":%.2f,"
		     "\"unique_fps\":%.2f,\"raw_fps\":%.2f,"
		     "\"flow_scale\":%.2f,\"perf_mode\":%s,"
		     "\"low_latency\":%s,\"layer_found\":%s,"
		     "\"dll_found\":%s,\"dll_path\":\"%s\","
		     "\"vulkan_active\":%s,\"backend\":\"%s\","
		     "\"deduplicator_active\":%s},"
		     "\"led\":{\"r\":%u,\"g\":%u,\"b\":%u},"
		     "\"clients\":1,\"age_ms\":0}",
		     g_srv.version, (long)getpid(),
		     gc570d_everlive_headless() ? "true" : "false",
		     streaming ? "true" : "false",
		     (streaming && !no_signal) ? "true" : "false",
		     src_w, src_h, interlaced ? "true" : "false",
		     (double)rate, gc570d_everlive_pixel_clock(),
		     fps, (unsigned long long)st.video_seq[port],
		     out_w, out_h,
		     audio_rate, audio_ch, audio_ch,
		     (double)gc570d_everlive_volume() / 100.0,
		     gc570d_everlive_muted() ? "true" : "false",
		     path_esc, st.v4l2_configured[port] ? "true" : "false",
		     out_w, out_h,
		     (unsigned long long)st.v4l2_frames[port],
		     (unsigned long long)st.v4l2_dropped[port],
		     gc570d_everlive_osd() ? "true" : "false",
		     gc570d_everlive_osd_pos(),
		     gc570d_everlive_aspect(), gc570d_everlive_scale(),
		     everlive_fg_mode_name(fgst.mode),
		     fgst.multiplier > 1 ? fgst.multiplier : 2,
		     fgst.present_fps, fgst.output_fps,
		     fgst.unique_fps, fgst.raw_fps,
		     (double)fgst.flow_scale,
		     fgst.perf_mode ? "true" : "false",
		     fgst.low_latency ? "true" : "false",
		     fgst.layer_found ? "true" : "false",
		     fgst.dll_found ? "true" : "false", fg_dll_esc,
		     fgst.vulkan_active ? "true" : "false",
		     fgst.native_backend ? "native" : "lsfg",
		     fgst.deduplicator_active ? "true" : "false",
		     led_r, led_g, led_b);

	if (n > 0 && (size_t)n < sizeof(result))
		rpc_reply(fd, id, result);
	else
		rpc_error(fd, id, -32603, "status serialization failed");
}

/* ------------------------------------------------------------------ */
/* Request handlers                                                    */
/* ------------------------------------------------------------------ */

static void rpc_ok(int fd, const char *id)
{
	rpc_reply(fd, id, "{\"ok\":true}");
}

static int rpc_require_dev(int fd, const char *id)
{
	if (g_dev)
		return 0;
	rpc_error(fd, id, -32603, "capture hardware unavailable");
	return -1;
}

static void rpc_hello(int fd, const char *id)
{
	char result[768];
	char path_esc[128];
	int n;

	everlive_json_escape_into(path_esc, sizeof(path_esc), g_srv.path);
	n = snprintf(result, sizeof(result),
		     "{\"proto\":1,\"app\":\"everlive\",\"version\":\"%s\","
		     "\"pid\":%ld,\"socket\":\"%s\","
		     "\"methods\":[\"hello\",\"ping\",\"status.get\","
		     "\"led.set\",\"led.mode.set\",\"audio.volume.set\","
		     "\"audio.mute.set\",\"audio.channels.set\","
		     "\"osd.set\",\"osd.position.set\",\"osd.mode.set\","
		     "\"osd.cards.set\","
		     "\"aspect.set\","
		     "\"scale.set\",\"input.set\",\"pip.set\",\"framegen.set\","
		     "\"mode.set\",\"hotplug\",\"edid.set\",\"record.state\"]}",
		     g_srv.version, (long)getpid(), path_esc);
	if (n > 0 && (size_t)n < sizeof(result))
		rpc_reply(fd, id, result);
	else
		rpc_error(fd, id, -32603, "hello serialization failed");
}

static void rpc_led_set(int fd, const char *id, const char *line)
{
	long r, g, b;
	int ret;

	if (rpc_require_dev(fd, id) < 0)
		return;
	if (!everlive_json_get_long(line, "r", &r) ||
	    !everlive_json_get_long(line, "g", &g) ||
	    !everlive_json_get_long(line, "b", &b)) {
		rpc_error(fd, id, -32602, "invalid params: r, g, b required");
		return;
	}

	r = clamp_t(long, r, 0L, 255L);
	g = clamp_t(long, g, 0L, 255L);
	b = clamp_t(long, b, 0L, 255L);

	ret = gc570d_led_set_rgb(g_dev, (u8)r, (u8)g, (u8)b);
	if (ret) {
		rpc_error(fd, id, -32603, "failed to apply LED colour");
		return;
	}

	g_led_r = (unsigned int)r;
	g_led_g = (unsigned int)g;
	g_led_b = (unsigned int)b;
	g_led_valid = true;
	rpc_ok(fd, id);
}

static void rpc_led_mode(int fd, const char *id, const char *line)
{
	char mode[24];
	const char *effect;
	int ret;

	if (rpc_require_dev(fd, id) < 0)
		return;
	if (!everlive_json_get_string(line, "mode", mode, sizeof(mode))) {
		rpc_error(fd, id, -32602, "invalid params: mode required");
		return;
	}

	if (!strcasecmp(mode, "off") || !strcasecmp(mode, "dark"))
		effect = "off";
	else if (!strcasecmp(mode, "static") || !strcasecmp(mode, "solid"))
		effect = "static";
	else if (!strcasecmp(mode, "breathing") || !strcasecmp(mode, "breathe") ||
		 !strcasecmp(mode, "wave"))
		effect = "breathing";
	else if (!strcasecmp(mode, "colorful") || !strcasecmp(mode, "rainbow") ||
		 !strcasecmp(mode, "cycle"))
		effect = "colorful";
	else {
		rpc_error(fd, id, -32602,
			  "unknown mode: off|static|breathing|colorful|wave|rainbow");
		return;
	}

	ret = gc570d_led_set_effect(g_dev, effect);
	if (ret) {
		rpc_error(fd, id, -32603, "failed to apply LED effect");
		return;
	}
	g_led_valid = false;
	rpc_ok(fd, id);
}

static void rpc_audio_volume(int fd, const char *id, const char *line)
{
	double gain;
	int pct;

	if (!everlive_json_get_double(line, "gain", &gain)) {
		rpc_error(fd, id, -32602, "invalid params: gain required");
		return;
	}
	if (gain < 0.0)
		gain = 0.0;
	if (gain > 1.5)
		gain = 1.5;

	pct = (int)(gain * 100.0 + 0.5);
	gc570d_everlive_set_volume(pct);
	rpc_ok(fd, id);
}

static void rpc_audio_mute(int fd, const char *id, const char *line)
{
	bool muted;

	if (!everlive_json_get_bool(line, "muted", &muted)) {
		rpc_error(fd, id, -32602, "invalid params: muted required");
		return;
	}
	gc570d_everlive_set_mute(muted);
	rpc_ok(fd, id);
}

static void rpc_audio_channels(int fd, const char *id, const char *line)
{
	char mode[16];

	if (!everlive_json_get_string(line, "mode", mode, sizeof(mode))) {
		rpc_error(fd, id, -32602, "invalid params: mode required");
		return;
	}
	if (strcasecmp(mode, "auto") && strcasecmp(mode, "stereo") &&
	    strcasecmp(mode, "2") && strcasecmp(mode, "2.0")) {
		rpc_error(fd, id, -32602,
			  "GC570D captures LPCM stereo only (auto|stereo)");
		return;
	}
	rpc_ok(fd, id);
}

static void rpc_osd(int fd, const char *id, const char *line)
{
	bool enabled;

	if (!everlive_json_get_bool(line, "enabled", &enabled)) {
		rpc_error(fd, id, -32602, "invalid params: enabled required");
		return;
	}
	gc570d_everlive_set_osd(enabled);
	rpc_ok(fd, id);
}

static void rpc_osd_pos(int fd, const char *id, const char *line)
{
	char pos[16];

	if (!everlive_json_get_string(line, "pos", pos, sizeof(pos))) {
		rpc_error(fd, id, -32602, "invalid params: pos required");
		return;
	}
	if (strcasecmp(pos, "top") && strcasecmp(pos, "bottom") &&
	    strcasecmp(pos, "tr") && strcasecmp(pos, "br") &&
	    strcasecmp(pos, "bl") && strcasecmp(pos, "tl") &&
	    strcasecmp(pos, "top-right") && strcasecmp(pos, "bottom-right") &&
	    strcasecmp(pos, "bottom-left") && strcasecmp(pos, "top-left")) {
		rpc_error(fd, id, -32602,
			  "unknown pos: top|bottom (legacy corners accepted)");
		return;
	}
	gc570d_everlive_set_osd_pos(pos);
	rpc_ok(fd, id);
}

static void rpc_osd_mode(int fd, const char *id, const char *line)
{
	char mode[16];

	if (!everlive_json_get_string(line, "mode", mode, sizeof(mode))) {
		rpc_error(fd, id, -32602, "invalid params: mode required");
		return;
	}
	if (strcasecmp(mode, "auto") && strcasecmp(mode, "compact") &&
	    strcasecmp(mode, "card") && strcasecmp(mode, "full")) {
		rpc_error(fd, id, -32602, "unknown mode: auto|compact|card");
		return;
	}
	gc570d_everlive_set_osd_mode(mode);
	rpc_ok(fd, id);
}

static void rpc_record_state(int fd, const char *id, const char *line)
{
	bool active;

	if (!everlive_json_get_bool(line, "active", &active)) {
		rpc_error(fd, id, -32602, "invalid params: active required");
		return;
	}
	gc570d_everlive_set_recording(active);
	rpc_ok(fd, id);
}

static void rpc_aspect(int fd, const char *id, const char *line)
{
	char mode[24];

	if (!everlive_json_get_string(line, "mode", mode, sizeof(mode))) {
		rpc_error(fd, id, -32602, "invalid params: mode required");
		return;
	}
	if (strcasecmp(mode, "auto") && strcasecmp(mode, "16:9") &&
	    strcasecmp(mode, "16/9") && strcasecmp(mode, "4:3") &&
	    strcasecmp(mode, "4/3") && strcasecmp(mode, "stretch") &&
	    strcasecmp(mode, "fill")) {
		rpc_error(fd, id, -32602,
			  "unknown mode: auto|16:9|4:3|stretch");
		return;
	}
	gc570d_everlive_set_aspect(mode);
	rpc_ok(fd, id);
}

static void rpc_scale(int fd, const char *id, const char *line)
{
	char mode[16];

	if (!everlive_json_get_string(line, "mode", mode, sizeof(mode))) {
		rpc_error(fd, id, -32602, "invalid params: mode required");
		return;
	}
	if (strcasecmp(mode, "fit") && strcasecmp(mode, "aspect") &&
	    strcasecmp(mode, "integer") && strcasecmp(mode, "nearest")) {
		rpc_error(fd, id, -32602, "unknown mode: fit|integer");
		return;
	}
	gc570d_everlive_set_scale(mode);
	rpc_ok(fd, id);
}

static void rpc_input(int fd, const char *id, const char *line)
{
	long port;

	if (!everlive_json_get_long(line, "port", &port)) {
		rpc_error(fd, id, -32602, "invalid params: port required");
		return;
	}
	/*
	 * Canonical values are 1-based (matching gc570d-ctl): 1 = HDMI 1,
	 * 2 = HDMI 2.  0 is also accepted as HDMI 1 for 0-based clients.
	 */
	if (port < 0 || port > 2) {
		rpc_error(fd, id, -32602, "port must be 1 or 2");
		return;
	}
	gc570d_everlive_set_port(port == 2 ? 1 : 0);
	rpc_ok(fd, id);
}

static void rpc_pip(int fd, const char *id, const char *line)
{
	bool enabled;

	if (!everlive_json_get_bool(line, "enabled", &enabled)) {
		rpc_error(fd, id, -32602, "invalid params: enabled required");
		return;
	}
	gc570d_everlive_set_pip(enabled);
	rpc_ok(fd, id);
}

static void rpc_hotplug(int fd, const char *id, const char *line)
{
	long port = 0;
	const char *node;
	int ret;

	if (!everlive_json_get_long(line, "port", &port))
		port = 1;
	if (port < 0 || port > 2) {
		rpc_error(fd, id, -32602, "port must be 1 or 2");
		return;
	}

	node = (port == 2) ? "it6802_hpd" : "it68051_hpd";
	ret = gc570d_user_diag_action(node, "1");
	if (ret < 0) {
		rpc_error(fd, id, -32603, "HPD pulse failed");
		return;
	}
	rpc_ok(fd, id);
}

static void rpc_edid(int fd, const char *id, const char *line)
{
	char profile[32];
	const char *node;
	int ret;

	if (!everlive_json_get_string(line, "profile", profile,
				      sizeof(profile))) {
		rpc_error(fd, id, -32602, "invalid params: profile required");
		return;
	}

	if (!strcasecmp(profile, "default") || !strcasecmp(profile, "bridge") ||
	    !strcasecmp(profile, "internal"))
		node = "splitter_windows_bridge_edid";
	else if (!strcasecmp(profile, "copy") ||
		 !strcasecmp(profile, "passthrough") ||
		 !strcasecmp(profile, "downstream"))
		node = "splitter_windows_edid_copy";
	else {
		rpc_error(fd, id, -32602,
			  "unknown profile: default|bridge|copy|passthrough");
		return;
	}

	ret = gc570d_user_diag_action(node, "1");
	if (ret < 0) {
		rpc_error(fd, id, -32603, "EDID switch failed");
		return;
	}
	rpc_ok(fd, id);
}

static void rpc_mode(int fd, const char *id, const char *line)
{
	char mode[24];
	long pwid = -1;
	bool gaming;
	int ret;

	if (!everlive_json_get_string(line, "mode", mode, sizeof(mode))) {
		rpc_error(fd, id, -32602, "invalid params: mode required");
		return;
	}

	if (!strcasecmp(mode, "gaming") || !strcasecmp(mode, "window"))
		gaming = true;
	else if (!strcasecmp(mode, "headless") ||
		 !strcasecmp(mode, "studio"))
		gaming = false;
	else {
		rpc_error(fd, id, -32602, "unknown mode: gaming|headless");
		return;
	}

	if (!everlive_json_get_long(line, "parent_winid", &pwid) || pwid < 0)
		pwid = 0;

	ret = gc570d_everlive_request_mode(gaming, (unsigned long)pwid);
	if (ret < 0) {
		rpc_error(fd, id, -32603,
			  ret == -EOPNOTSUPP ?
			  "mode.set unavailable: engine built without SDL2" :
			  "mode.set unavailable: frontend not running");
		return;
	}

	rpc_reply(fd, id, gaming ?
		  "{\"ok\":true,\"mode\":\"gaming\"}" :
		  "{\"ok\":true,\"mode\":\"headless\"}");
}

static void rpc_framegen(int fd, const char *id, const char *line)
{
	char mode_str[16];
	char backend[16];
	int mode = -1;
	int mult = -1;
	int backend_native = -1;
	int perf_mode = -1;
	int low_latency = -1;
	float flow_scale = -1.0f;
	bool flag = false;
	double val = 0.0;

	if (everlive_json_get_string(line, "mode", mode_str, sizeof(mode_str))) {
		if (!everlive_fg_parse_spec(mode_str, &mode, &mult)) {
			rpc_error(fd, id, -32602,
				  "unknown mode: off|2x|3x|4x|60to120|30to60");
			return;
		}
		if (mode == EVERLIVE_FG_OFF)
			mult = -1;
	}
	if (everlive_json_get_double(line, "multiplier", &val))
		mult = everlive_fg_clamp_multiplier((int)(val + 0.5));
	if (everlive_json_get_bool(line, "dedup", &flag)) {
		if (mode != EVERLIVE_FG_OFF)
			mode = flag ? EVERLIVE_FG_30_TO_60 : EVERLIVE_FG_60_TO_120;
	}
	if (everlive_json_get_double(line, "flow_scale", &val)) {
		if (val < 0.5)
			val = 0.5;
		if (val > 1.0)
			val = 1.0;
		flow_scale = (float)val;
	}
	if (everlive_json_get_bool(line, "perf_mode", &flag))
		perf_mode = flag ? 1 : 0;
	if (everlive_json_get_bool(line, "low_latency", &flag))
		low_latency = flag ? 1 : 0;
	if (everlive_json_get_string(line, "backend", backend, sizeof(backend))) {
		if (!strcasecmp(backend, "native") ||
		    !strcasecmp(backend, "builtin"))
			backend_native = 1;
		else if (!strcasecmp(backend, "lsfg") ||
			 !strcasecmp(backend, "lsfg-vk"))
			backend_native = 0;
		else {
			rpc_error(fd, id, -32602,
				  "unknown backend: lsfg|native");
			return;
		}
	}

	if (mode < 0 && mult < 0 && backend_native < 0 &&
	    flow_scale < 0.0f && perf_mode < 0 && low_latency < 0) {
		rpc_error(fd, id, -32602,
			  "invalid params: mode, multiplier, dedup, backend, flow_scale, perf_mode or low_latency required");
		return;
	}

	gc570d_everlive_set_framegen(mode, mult, backend_native, flow_scale,
				     perf_mode, low_latency);
	rpc_ok(fd, id);
}

static bool rpc_is_unsupported(const char *method)
{
	static const char *const unsupported[] = {
		"v4l2.set", "hdr.set", "hdr.passthrough",
		"hdr.exposure", "toast.show",
	};

	for (size_t i = 0; i < ARRAY_SIZE(unsupported); i++) {
		if (strcmp(method, unsupported[i]) == 0)
			return true;
	}
	return false;
}

static void rpc_osd_cards(int fd, const char *id, const char *line)
{
	char spec[1024] = "";
	long active = -1;

	(void)everlive_json_get_string(line, "cards", spec, sizeof(spec));
	if (!everlive_json_get_long(line, "active", &active))
		active = -1;
	gc570d_everlive_set_cards(spec, (int)active);
	rpc_ok(fd, id);
}

static bool rpc_dispatch(int fd, const char *id, const char *method,
			 const char *line, void *userdata)
{
	(void)userdata;

	if (strcmp(method, "hello") == 0)
		rpc_hello(fd, id);
	else if (strcmp(method, "ping") == 0)
		rpc_reply(fd, id, "\"pong\"");
	else if (strcmp(method, "status.get") == 0)
		rpc_status(fd, id);
	else if (strcmp(method, "led.set") == 0)
		rpc_led_set(fd, id, line);
	else if (strcmp(method, "led.mode.set") == 0)
		rpc_led_mode(fd, id, line);
	else if (strcmp(method, "audio.volume.set") == 0)
		rpc_audio_volume(fd, id, line);
	else if (strcmp(method, "audio.mute.set") == 0)
		rpc_audio_mute(fd, id, line);
	else if (strcmp(method, "audio.channels.set") == 0)
		rpc_audio_channels(fd, id, line);
	else if (strcmp(method, "osd.set") == 0)
		rpc_osd(fd, id, line);
	else if (strcmp(method, "osd.position.set") == 0)
		rpc_osd_pos(fd, id, line);
	else if (strcmp(method, "osd.mode.set") == 0)
		rpc_osd_mode(fd, id, line);
	else if (strcmp(method, "osd.cards.set") == 0)
		rpc_osd_cards(fd, id, line);
	else if (strcmp(method, "record.state") == 0)
		rpc_record_state(fd, id, line);
	else if (strcmp(method, "aspect.set") == 0)
		rpc_aspect(fd, id, line);
	else if (strcmp(method, "scale.set") == 0)
		rpc_scale(fd, id, line);
	else if (strcmp(method, "input.set") == 0)
		rpc_input(fd, id, line);
	else if (strcmp(method, "pip.set") == 0)
		rpc_pip(fd, id, line);
	else if (strcmp(method, "framegen.set") == 0)
		rpc_framegen(fd, id, line);
	else if (strcmp(method, "hotplug") == 0)
		rpc_hotplug(fd, id, line);
	else if (strcmp(method, "edid.set") == 0)
		rpc_edid(fd, id, line);
	else if (strcmp(method, "mode.set") == 0)
		rpc_mode(fd, id, line);
	else if (rpc_is_unsupported(method))
		rpc_error(fd, id, -32601,
			  "method not supported on the GC570D engine");
	else
		return false;
	return true;
}

int gc570d_jsonrpc_fill_pollfds(struct pollfd *fds, int max)
{
	return everlive_ipc_server_fill_pollfds(&g_srv, fds, max);
}

void gc570d_jsonrpc_service(void)
{
	everlive_ipc_server_service(&g_srv);
}

int gc570d_jsonrpc_init(const char *version, const char *socket_override)
{
	struct everlive_ipc_server_config cfg = {
		.version = version,
		.socket_override = socket_override,
		.log_prefix = "GC570D",
		.dispatch = rpc_dispatch,
		.userdata = NULL,
	};

	if (everlive_ipc_server_listen_fd(&g_srv) >= 0)
		return 0;
	return everlive_ipc_server_init(&g_srv, &cfg);
}

void gc570d_jsonrpc_shutdown(void)
{
	everlive_ipc_server_stop(&g_srv);
}

int gc570d_jsonrpc_listen_fd(void)
{
	return everlive_ipc_server_listen_fd(&g_srv);
}

const char *gc570d_jsonrpc_socket_path(void)
{
	return everlive_ipc_server_socket_path(&g_srv);
}

void gc570d_jsonrpc_set_stats_fn(void (*fn)(struct gc570d_jsonrpc_stats *out))
{
	g_stats_fn = fn;
}

void gc570d_jsonrpc_set_dev(struct gc570d_dev *gc)
{
	g_dev = gc;
}
