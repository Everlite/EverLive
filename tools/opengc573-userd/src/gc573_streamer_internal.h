/* SPDX-License-Identifier: GPL-2.0-only */
/*
 * gc573_streamer_internal.h — Shared definitions and module interfaces for gc573_user_streamer
 */

#ifndef GC573_STREAMER_INTERNAL_H
#define GC573_STREAMER_INTERNAL_H

#include "gc573_vfio.h"
#include "gc573_user_hw.h"
#include "gc573_user_edid.h"
#include "gc573_user_it6664.h"
#include "gc573_user_it6805.h"
#include "gc573_user_rx_eq.h"
#include "gc573_user_fpga.h"
#include "gc573_user_video.h"
#include "gc573_user_audio.h"
#include "gc573_user_bitstream.h"
#include "everlive_nosignal.h"
#include "gc573_user_ipc.h"
#include "everlive_ipc.h"
#include "everlive_card.h"
#include "everlive_audio_tap.h"
#include "everlive_v4l2out.h"
#include "gc573_user_hdr.h"
#include "everlive_framegen.h"
#include "gc573_camera.h"
#include "everlive_log.h"
#include "everlive_osd.h"
#include "everlive_handoff.h"
#include "everlive_version.h"

#include <SDL2/SDL.h>
#include <SDL2/SDL_syswm.h>
#if defined(SDL_VIDEO_DRIVER_X11)
#include "everlive_x11_embed.h"
#endif
#include <X11/keysym.h>
#include <X11/Xutil.h>
#ifdef None
#undef None
#endif
#ifdef Status
#undef Status
#endif
#include <libswscale/swscale.h>
#include <libswresample/swresample.h>
#include <libavutil/opt.h>

#include <ctype.h>
#include <dirent.h>
#include <fcntl.h>
#include <limits.h>
#include <linux/capability.h>
#include <linux/videodev2.h>
#include <math.h>
#include <pthread.h>
#include <signal.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>
#include <strings.h>
#include <sys/resource.h>
#include <sys/stat.h>
#include <sys/syscall.h>
#include <time.h>
#include <unistd.h>

#ifndef EVERLIVE_VERSION
#define EVERLIVE_VERSION "2.2.0"
#endif

#define EVERLIVE_WINDOW_TITLE	"EverLive"
#define EVERLIVE_WM_CLASS	"EverLive"
#define EVERLIVE_APP_NAME	"EverLive"

#ifndef SDL_HINT_APP_NAME
#define SDL_HINT_APP_NAME "SDL_APP_NAME"
#endif

#define DEFAULT_WINDOW_WIDTH	1280U
#define DEFAULT_WINDOW_HEIGHT	720U
#define DEFAULT_V4L2_DEVICE	"/dev/video10"

#define VIDEO_RING_720P		8U
#define VIDEO_RING_1080P	7U
#define VIDEO_RING_1440P	6U
#define VIDEO_RING_4K		3U
#define VIDEO_RING_MIN		3U
#define PREVIEW_MIN_BUFFERS	3U
#define PREVIEW_MAX_BUFFERS	4U

#define STATUS_POLL_STREAM_MS	50U
#define STATUS_POLL_WAIT_MS	200U
#define STATUS_SERVICE_MS	250U
#define VIDEO_STOP_HOT_MS	150U
#define MEMLOCK_RESERVE_BYTES	(512U * 1024U)
#define SIGNAL_CHANGE_HITS	2U

#define AUDIO_IT6805_POLL_MS	100U
#define AUDIO_DMA_POLL_MS	5U
#define AUDIO_QUEUE_LIMIT_MS	200U
#define AUDIO_CUSHION_MS	60U
#define AUDIO_LOST_STOP_MS	1000U
#define AUDIO_FORMAT_WAIT_MS	3000U
#define AUDIO_RETRY_MS		2000U
#define AUDIO_SCRATCH_BYTES	32768U
#define AUDIO_GAIN_MAX		1.5f
#define AUDIO_BITSTREAM_BYTES	16384U
#define AUDIO_LPCM_CONFIRM_BLOCKS	40U
#define AUDIO_LPCM_START_BLOCKS		4U

#define V4L2_READER_POLL_MS	500U
#define V4L2_SINK_KEEPALIVE_MS	250U

#define HANDOFF_RELEASE_TIMEOUT_MS	15000
#define HANDOFF_RESUME_GRACE_MS		2000
#define HANDOFF_RESUME_ENV		"EVERLIVE_HANDOFF_RESUME"

#define STANDBY_INTERVAL_MS	33U
#define SINK_STARTUP_GRACE_MS	600U

enum audio_channel_mode {
	AUDIO_CHANNELS_AUTO = 0,
	AUDIO_CHANNELS_STEREO,
	AUDIO_CHANNELS_5_1,
	AUDIO_CHANNELS_7_1,
};

enum present_driver {
	PRESENT_DRIVER_OPENGL = 0,
	PRESENT_DRIVER_VULKAN = 1,
};

enum stream_led_mode {
	STREAM_LED_STATIC,
	STREAM_LED_WAVE,
	STREAM_LED_RAINBOW,
};

enum stream_aspect {
	ASPECT_AUTO = 0,
	ASPECT_16_9,
	ASPECT_4_3,
	ASPECT_STRETCH,
	ASPECT_COUNT,
};

enum stream_scale {
	SCALE_FIT = 0,
	SCALE_INTEGER,
	SCALE_COUNT,
};

enum osd_position {
	OSD_POS_TOP,
	OSD_POS_BOTTOM,
	OSD_POS_COUNT,
};

enum osd_mode {
	OSD_MODE_AUTO,
	OSD_MODE_COMPACT,
	OSD_MODE_CARD,
};

struct osd_overlay {
	SDL_Texture *texture;
	int width;
	int height;
	int scale;
	char text[640];
};

struct frame_preview {
	pthread_t thread;
	pthread_mutex_t lock;
	bool lock_ready;
	bool started;
	bool stop;
	bool stalled;
	struct gc573_user_video *video;
	uint8_t *buffers[PREVIEW_MAX_BUFFERS];
	bool busy[PREVIEW_MAX_BUFFERS];
	uint64_t ts_us[PREVIEW_MAX_BUFFERS];
	unsigned int count;
	int latest;
	size_t bytes;
	unsigned int width;
	unsigned int height;
	uint64_t seq;
	uint64_t consumed;
	uint64_t dropped;
	uint64_t taken_age_us;
};

struct v4l2_pump {
	pthread_t thread;
	bool started;
	int stop;		/* __atomic */
	uint64_t frames;	/* __atomic */
	uint64_t writes;
	struct everlive_v4l2out *sink;
	unsigned int width;
	unsigned int height;
	size_t bytes;
};

struct standby_state {
	struct everlive_no_signal frame;
	SDL_Texture *texture;
	uint64_t next_push_ms;
	uint64_t pushes;
};

struct audio_playback {
	SwrContext *drift_swr;
	uint8_t *drift_buf;
	size_t drift_capacity;
	double drift_queue_ms;
	bool drift_valid;
	bool drift_failed;
	SDL_AudioDeviceID dev;
	int rate;
	int bits;
	unsigned int channels;
	unsigned int bytes_per_frame;
	uint8_t *scratch;
	size_t scratch_size;
	bool queue_error_reported;
	bool primed;
};

enum audio_bitstream_kind {
	AUDIO_BITSTREAM_NONE,
	AUDIO_BITSTREAM_AC3,
	AUDIO_BITSTREAM_DTS,
	AUDIO_BITSTREAM_OTHER,
};

struct audio_stream {
	struct gc573_user_audio dma;
	bool dma_ready;
	bool sdl_ready;
	bool streaming;
	bool non_pcm;
	bool preamble_muted;
	bool lpcm_verified;
	unsigned int clean_blocks;
	enum audio_bitstream_kind bitstream;
	uint8_t bitstream_type;
	struct gc573_bitstream_decoder bt;
	bool bt_ready;
	bool bt_playing;
	enum gc573_bitstream_codec bt_codec;
	unsigned int bt_channels;
	bool bt_error_reported;
	uint8_t *bitstream_buf;
	size_t bitstream_buf_size;
	enum gc573_bitstream_word_align word_align;
	bool word_align_known;
	uint32_t format_rate;
	unsigned int format_channels;
	unsigned int format_bits;
	uint32_t layout_seq;
	uint64_t layout_retry_ms;
	uint64_t format_lost_since;
	uint64_t format_wait_since;
	bool format_wait_reported;
	uint64_t last_it6805_poll;
	uint64_t last_dma_poll;
	uint64_t retry_after;
	uint64_t last_error_ms;
	bool unsupported_reported;
	uint64_t dma_blocks;
	uint64_t queued_blocks;
	uint64_t dropped_blocks;
	uint64_t last_dma_blocks;
	uint64_t last_queued_blocks;
	uint64_t last_dropped_blocks;
	uint64_t underruns;
	uint32_t peak;
	struct audio_playback playback;

	pthread_t worker;
	pthread_mutex_t lock;
	bool lock_ready;
	bool worker_started;
	bool worker_stop;
};

struct signal_watch {
	bool active;
	bool rate_valid;
	bool timing_diff;
	bool interlaced;
	uint32_t width;
	uint32_t height;
	uint32_t frame_rate_hz;
	uint32_t frame_rate_x100;
	uint8_t colorspace;
	unsigned int hits;
};

struct resume_ctx {
	struct gc573_vfio_ctx *vfio;
	struct gc573_user_video *video;
	struct audio_stream *audio;
	const char *pci_addr;
	const char *edid_spec;
	bool *video_ready;
	bool worker_was_running;
};

/* Inline time and bit-cast helpers */
static inline uint64_t now_us(void)
{
	struct timespec ts;

	clock_gettime(CLOCK_MONOTONIC, &ts);
	return (uint64_t)ts.tv_sec * 1000000ULL + (uint64_t)ts.tv_nsec / 1000ULL;
}

static inline uint64_t now_ms(void)
{
	return now_us() / 1000;
}

static inline uint64_t timespec_delta_ns(const struct timespec *a,
					 const struct timespec *b)
{
	int64_t sec = (int64_t)b->tv_sec - (int64_t)a->tv_sec;
	int64_t nsec = (int64_t)b->tv_nsec - (int64_t)a->tv_nsec;

	if (sec < 0 || (sec == 0 && nsec <= 0))
		return 0;
	return (uint64_t)sec * 1000000000ULL + (uint64_t)nsec;
}

static inline float float_from_bits(uint32_t bits)
{
	float value;

	memcpy(&value, &bits, sizeof(value));
	return value;
}

static inline uint32_t float_to_bits(float value)
{
	uint32_t bits;

	memcpy(&bits, &value, sizeof(bits));
	return bits;
}

/* Shared globals (defined in gc573_user_streamer.c unless noted) */
extern volatile sig_atomic_t g_running;
extern bool g_trace_mode;
extern bool g_trace_requested;
extern bool g_headless;
extern int g_mode_request;

extern struct everlive_framegen *g_framegen;
extern enum present_driver g_present_driver;
extern bool g_fg_fallback;
extern bool g_present_rebuild;
extern pthread_mutex_t g_framegen_lock;
extern struct everlive_fg_config g_fg_config;

extern int g_preview_needed;
extern int g_preview_keepalive;
extern int g_v4l2_sink_idle;
extern int g_fg_feed;

extern uint8_t g_led_r;
extern uint8_t g_led_g;
extern uint8_t g_led_b;
extern int g_led_mode_raw;
extern uint32_t g_led_packed;
#define g_led_mode \
	((enum stream_led_mode)__atomic_load_n(&g_led_mode_raw, __ATOMIC_RELAXED))

extern bool g_bitstream_enabled;
extern enum stream_scale g_scale_mode;
extern enum stream_scale g_scale_applied;
extern bool g_fullscreen;
extern bool g_vsync;
extern bool g_osd_enabled;
extern enum stream_aspect g_aspect;
extern bool g_hdr_enabled;
extern float g_hdr_exposure_ev;
extern enum gc573_hdr_type g_hdr_announced;
extern enum osd_position g_osd_pos;
extern enum osd_mode g_osd_mode;
extern int g_recording_flag;
extern enum everlive_osd_action g_hover_action;

extern volatile sig_atomic_t g_handoff_takeback;
extern int g_handoff_lease_fd;

extern uint32_t g_audio_gain_bits;
extern int g_audio_mute_flag;
extern unsigned long g_parent_winid;
extern int g_embed_last_w;
extern int g_embed_last_h;

extern struct frame_preview g_preview;
extern pthread_mutex_t g_v4l2_lock;
extern struct v4l2_pump g_v4l2_pump;
extern struct standby_state *g_standby;
extern struct everlive_v4l2out *g_standby_sink;
extern uint64_t g_loop_start_ms;
extern bool g_ever_streamed;

extern enum everlive_osd_action g_stats_hover_action;
extern bool g_stats_dirty;
extern bool g_popup_open;
extern bool g_help_overlay;
extern bool g_has_saved_win;
extern int g_saved_win_x;
extern int g_saved_win_y;
extern int g_saved_win_w;
extern int g_saved_win_h;
extern bool g_saved_win_max;

void sig_handler(int sig);

/* LED, handoff, and standby module (gc573_streamer_led.c) */
void led_mode_set(enum stream_led_mode mode);
void led_publish_rgb(void);
void handoff_request_cb(void *user);
void handoff_pause(char **argv, const char *card_id, int fd,
		   const struct everlive_handoff_peer *peer);
int handoff_claim(char **argv, const char *card_id, bool resume);
bool parse_led_color(const char *spec, uint8_t *r, uint8_t *g, uint8_t *b);
void stop_led_daemon(void);
bool start_led_daemon(struct gc573_vfio_ctx *ctx, bool handoff);
void apply_led_initial(void *bar0);
bool start_led_worker(struct gc573_vfio_ctx *ctx);
void stop_led_worker(void);
void standby_geometry(const struct everlive_v4l2out *sink, unsigned int *width,
		      unsigned int *height);
void render_standby(SDL_Window *window, SDL_Renderer *renderer, const char *text);
void standby_tick(SDL_Window *window, SDL_Renderer *renderer);

/* Audio module (gc573_streamer_audio.c) */
enum audio_channel_mode audio_channel_mode_get(void);
void audio_channel_mode_set(enum audio_channel_mode mode);
const char *audio_channel_mode_name(enum audio_channel_mode mode);
bool audio_channel_mode_parse(const char *value, enum audio_channel_mode *out);
unsigned int audio_output_channels(unsigned int source_channels);
const char *audio_channel_layout_name(unsigned int channels);
void audio_bump_layout_seq(void);
bool audio_output_muted(const struct audio_stream *as);
const char *audio_bitstream_name(enum audio_bitstream_kind kind);
const char *audio_bitstream_osd_name(enum audio_bitstream_kind kind);
void audio_stop_capture(struct audio_stream *as);
void audio_hotkey_set_gain(float delta, SDL_Window *window);
void audio_hotkey_toggle_mute(SDL_Window *window);
const char *audio_osd_text(const struct audio_stream *as, char *buf, size_t size);
void audio_poll_format(struct audio_stream *as, void *bar0, uint64_t now);
void audio_drain_dma(struct audio_stream *as);
int audio_worker_start(struct audio_stream *as);
void audio_worker_stop(struct audio_stream *as);
void audio_cleanup(struct audio_stream *as);
void stream_reset_audio(struct audio_stream *as);
void audio_log_tick(struct audio_stream *as);

/* Capture, RX EQ, preview ring, trace & resume (gc573_streamer_capture.c) */
void raise_memlock_limit(void);
void eq_state_load(void);
void eq_state_save(void);
void tune_link_eq(void *bar0);
bool signal_usable(const struct gc573_user_video_signal *sig);
bool signal_rate_changed(uint32_t hz_a, uint32_t x100_a,
			 uint32_t hz_b, uint32_t x100_b);
bool signal_parameters_equal(const struct gc573_user_video_signal *a,
			     const struct gc573_user_video_signal *b,
			     bool check_rate);
float display_aspect_for_signal(const struct gc573_user_video_signal *sig);
const char *colorspace_name(uint8_t colorspace);
int compute_output_and_buffers(const struct gc573_user_video_signal *sig,
			       unsigned int *out_width,
			       unsigned int *out_height,
			       unsigned int *num_buffers);
int configure_and_start(struct gc573_vfio_ctx *ctx,
			struct gc573_user_video *video,
			bool *video_ready,
			struct gc573_user_video_signal *sig,
			unsigned int out_width,
			unsigned int out_height,
			unsigned int num_buffers);
void preview_stop(void);
int preview_start(struct gc573_user_video *video, size_t bytes,
		  unsigned int channels);
int preview_take(void **pixels);
void preview_release(int handle);
bool watch_update(struct signal_watch *watch,
		  const struct gc573_user_video_signal *current,
		  const struct gc573_user_video_signal *probe);
void run_teardown_trace(struct gc573_vfio_ctx *ctx,
			struct gc573_user_video *video, bool video_ready,
			SDL_Window *window, SDL_Renderer *renderer,
			SDL_Texture *texture);
void resume_quiesce(struct resume_ctx *rc);
int resume_reinit(struct resume_ctx *rc);
void capture_log_ced_tick(void *bar0, uint64_t now);

/* V4L2 output & pump module (gc573_streamer_output.c) */
unsigned int v4l2_colorspace_for_signal(const struct gc573_user_video_signal *sig);
int v4l2_sink_open_guarded(struct everlive_v4l2out *sink, const char *path);
int v4l2_sink_configure_guarded(struct everlive_v4l2out *sink,
				unsigned int width, unsigned int height,
				const struct gc573_user_video_signal *sig);
void v4l2_sink_write_guarded(struct everlive_v4l2out *sink, const void *data,
			     size_t bytes, unsigned int width,
			     unsigned int height);
void v4l2_sink_close_guarded(struct everlive_v4l2out *sink);
bool v4l2_pump_running(void);
void v4l2_pump_stop(void);
int v4l2_pump_start(struct everlive_v4l2out *sink, unsigned int width,
		    unsigned int height, size_t bytes);
void v4l2_update_preview_throttle(struct everlive_v4l2out *v4l2_sink,
				  bool fg_live, bool want_pump);
void v4l2_log_sink_tick(struct everlive_v4l2out *v4l2_sink);

/* OSD, QuickNav, Toast, Help module (gc573_streamer_osd.c) */
void quicknav_wake(void);
void quicknav_force(void);
void quicknav_hide(void);
bool quicknav_is_active(void);
void quicknav_tick(void);
void quicknav_sync_cursor(void);
void toast_destroy(void);
void osd_destroy(void);
void help_destroy(void);
void osd_card_invalidate(void);
void osd_set_cards(const char *spec, int active);
void osd_position_changed(void);
void osd_note_dma_age(uint64_t age_us);
void osd_update(SDL_Renderer *renderer, SDL_Window *window,
		unsigned int width, unsigned int height,
		unsigned int out_w, unsigned int out_h,
		bool interlaced,
		uint32_t rate_x100, double fps, const char *audio_text,
		unsigned int audio_channels, unsigned int audio_rate,
		const char *hdr_label, const char *colorspace_label);
void osd_render(SDL_Renderer *renderer, SDL_Window *window);
void osd_close_popup(void);
void osd_update_hover(SDL_Window *window, int x, int y);
void osd_update_popup_hover(int x, int y);
void osd_set_hover(enum everlive_osd_action action);
bool osd_handle_mouse(SDL_Window *window, const SDL_Event *event);
void help_render(SDL_Renderer *renderer, SDL_Window *window);
void toast_trigger(const char *msg);
void toast_render(SDL_Renderer *renderer, SDL_Window *window);

/* SDL presentation & X11 embedding module (gc573_streamer_sdl.c) */
const char *scale_name(enum stream_scale mode);
bool parse_scale(const char *value, enum stream_scale *out);
void apply_scale_mode(SDL_Texture *texture, enum stream_scale mode);
const char *osd_pos_name(enum osd_position pos);
bool parse_osd_pos(const char *value, enum osd_position *out);
const char *aspect_name(enum stream_aspect aspect);
float aspect_ratio(enum stream_aspect aspect, float auto_aspect);
bool parse_aspect(const char *value, enum stream_aspect *out);
int ensure_texture(SDL_Renderer *renderer, SDL_Texture **texture,
		   uint32_t width, uint32_t height);
void embed_poll_pointer(SDL_Window *window);
void fit_destination(SDL_Rect *dst, int win_w, int win_h, float src_aspect);
void render_frame(SDL_Window *window, SDL_Renderer *renderer,
		  SDL_Texture *texture, float target_aspect,
		  int tex_w, int tex_h);
void apply_app_identity(void);
void set_window_icon(SDL_Window *window);
void embed_revert_focus(SDL_Window *window);
void embed_forward_key(SDL_Window *window, const SDL_Event *ev, KeySym fallback_sym);
bool embed_window_attach(SDL_Window *window);
void embed_window_sync_size(SDL_Window *window);
int presentation_open(SDL_Window **window, SDL_Renderer **renderer,
		      SDL_Texture **texture, uint32_t width, uint32_t height);
void presentation_destroy(SDL_Window **window, SDL_Renderer **renderer,
			  SDL_Texture **texture);
void switch_output_mode(bool want_gaming, SDL_Window **window,
			SDL_Renderer **renderer, SDL_Texture **texture,
			struct standby_state *standby);
const char *colorspace_short(uint8_t colorspace);
void sdl_present_active_frame(SDL_Window *window, SDL_Renderer *renderer,
			      SDL_Texture *texture, struct audio_stream *audio,
			      struct everlive_v4l2out *v4l2_sink,
			      const struct gc573_user_video_signal *current_sig,
			      uint32_t input_width, uint32_t input_height,
			      uint32_t input_rate_x100, uint32_t output_width,
			      uint32_t output_height, double displayed_fps,
			      float video_aspect, bool fg_live,
			      bool *have_frame);

/* Frame generation module (gc573_streamer_framegen.c) */
const char *framegen_mode_name(int mode);
enum present_driver framegen_desired_driver(void);
bool framegen_path_wanted(void);
void framegen_sync_pacer(void);
void framegen_apply_config(void);
void framegen_frame_filter(uint8_t *yuyv, uint32_t width, uint32_t height,
			   void *user);
bool framegen_prepare_vulkan(void);
void framegen_describe(char *out, size_t len);
void framegen_teardown(void);
int framegen_create_window(SDL_Window **window, Uint32 flags);
void framegen_set_source_hz(uint32_t hz_x100);
void framegen_maybe_rebuild_presentation(SDL_Window **window,
					 SDL_Renderer **renderer,
					 SDL_Texture **texture,
					 struct standby_state *standby,
					 uint32_t output_width,
					 uint32_t output_height);
void framegen_cycle_mode(void);

/* IPC & HDR module (gc573_streamer_ipc.c) */
void publish_ipc_stats(bool have_signal, bool streaming,
		       const struct gc573_user_video_signal *sig,
		       uint32_t input_width, uint32_t input_height,
		       uint32_t output_width, uint32_t output_height,
		       double fps, uint64_t frames,
		       const struct gc573_user_video *video,
		       const struct audio_stream *audio,
		       const struct everlive_v4l2out *v4l2_sink);
void hdr_apply(const struct gc573_user_video_signal *sig, bool have_signal);
void apply_ipc_command(const struct gc573_ipc_cmd *cmd, void *bar0,
		       SDL_Window *window, struct everlive_v4l2out *sink,
		       uint32_t width, uint32_t height,
		       const struct gc573_user_video_signal *sig,
		       bool have_signal);

#endif /* GC573_STREAMER_INTERNAL_H */
