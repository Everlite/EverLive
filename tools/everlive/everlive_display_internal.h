// SPDX-License-Identifier: GPL-2.0-only
/*
 * everlive_display_internal.h - Shared state and module interfaces for everlive_display
 */

#ifndef EVERLIVE_DISPLAY_INTERNAL_H
#define EVERLIVE_DISPLAY_INTERNAL_H

#ifndef _GNU_SOURCE
#define _GNU_SOURCE 1
#endif

#include <errno.h>
#include <linux/videodev2.h>
#include <poll.h>
#include <stdatomic.h>
#include <stdbool.h>
#include <stdint.h>
#include <SDL.h>
#ifndef GL_GLEXT_PROTOTYPES
#define GL_GLEXT_PROTOTYPES 1
#endif
#include <GL/gl.h>
#include <GL/glext.h>
#include <time.h>

#include "everlive_audio_probe.h"

#define BUFFER_COUNT 8

/*
 * Lock-free atomics shared between the signal handlers, the audio supervisor
 * thread, and the render loop.  Kept as macros so the memory ordering is
 * explicit at every access site without obscuring the read/write itself.
 */
#define RELAXED_LOAD(var) atomic_load_explicit(&(var), memory_order_relaxed)
#define RELAXED_STORE(var, value) atomic_store_explicit(&(var), (value), memory_order_relaxed)
#define RELEASE_STORE(var, value) atomic_store_explicit(&(var), (value), memory_order_release)
#define ACQ_REL_EXCHANGE(var, value) atomic_exchange_explicit(&(var), (value), memory_order_acq_rel)

static inline uint64_t diff_timespec_us(const struct timespec *end, const struct timespec *start)
{
    int64_t sec = (int64_t)end->tv_sec - (int64_t)start->tv_sec;
    int64_t nsec = (int64_t)end->tv_nsec - (int64_t)start->tv_nsec;
    int64_t total_us = sec * 1000000LL + nsec / 1000LL;
    return (total_us > 0) ? (uint64_t)total_us : 0;
}

struct v4l2_mmap_buffer {
    void *start;
    size_t length;
};

struct stream_ctx {
    int fd;
    bool active;
    uint32_t width;
    uint32_t height;
    uint32_t preferred_pixelformat;
    uint32_t pixelformat;
    uint32_t bytesperline;
    uint32_t sdl_format;
    bool interlaced;
    bool is_hdr;
    bool is_hlg;
    bool is_full_range;
    struct v4l2_mmap_buffer buffers[BUFFER_COUNT];
    unsigned int buffer_count;
    SDL_Texture *texture;
    GLuint gl_prog;
    GLuint gl_tex_y;
    GLuint gl_tex_uv;
    GLint u_loc_tex_y;
    GLint u_loc_tex_uv;
    GLint u_loc_resolution;
    GLint u_loc_fmt_type;
    GLint u_loc_is_hdr;
    GLint u_loc_is_hlg;
    GLint u_loc_is_full_range;
    GLint u_loc_exposure;
    GLint u_loc_tonemap_mode;
    bool gl_ready;
};

/* Shared display state (defined in everlive_display.c) */
extern _Atomic bool g_running;
extern bool g_fullscreen;
extern _Atomic bool g_muted;
extern _Atomic float g_volume;
extern _Atomic int g_audio_dirty;
extern _Atomic bool g_show_stats;
extern bool g_hud_visible;
extern bool g_streamer_mode;
extern uint32_t g_last_mouse_time;
extern uint32_t g_volume_toast_time;
extern char g_toast_custom[64];
extern uint32_t g_toast_time;
extern uintptr_t g_embed_wid;
extern uint32_t g_preferred_fmt;
extern int g_hdr_mode;
extern float g_hdr_exposure;
extern _Atomic int g_need_geom_check;

/* Audio supervisor state (defined in everlive_display_audio.c) */
extern _Atomic int g_audio_resync_needed;
extern char g_pw_override_name[AUDIO_NODE_NAME_MAX];
extern uint32_t g_pw_override_id;
extern bool g_pw_override_is_id;

/* Capture module (everlive_display_capture.c) */
const char *detect_vdev(void);
const char *detect_adev(void);
const char *get_chroma_desc(uint32_t fourcc);
void stream_stop(struct stream_ctx *ctx);
void stream_reset_device(struct stream_ctx *ctx, struct pollfd *pfd);
bool stream_start(struct stream_ctx *ctx, SDL_Renderer *renderer);
void display_capture_probe_initial_size(int fd, uint32_t *w, uint32_t *h);
void display_capture_trigger_hpd_resync(struct stream_ctx *ctx);
void display_capture_try_reconnect(struct stream_ctx *ctx, SDL_Renderer *renderer,
                                   struct pollfd *pfd,
                                   const struct v4l2_event_subscription *sub,
                                   const char **vdev, bool vdev_pinned,
                                   uint32_t *last_frame_ticks);
bool display_capture_handle_source_change(struct stream_ctx *ctx);
bool display_capture_dequeue_frame(struct stream_ctx *ctx, struct pollfd *pfd,
                                   double live_fps, struct v4l2_buffer *buf_out,
                                   uint64_t *now_us_out, double *lat_ms_out,
                                   uint32_t now_ticks_poll, uint32_t *last_frame_ticks,
                                   struct timespec *t_dq_end);

/* Audio module (everlive_display_audio.c) */
void *audio_supervisor_thread(void *arg);

/* GL / OSD module (everlive_display_gl.c) */
void update_fullscreen(SDL_Window *window, bool enable);
void cleanup_gl_pipeline(struct stream_ctx *ctx);
bool init_gl_pipeline(struct stream_ctx *ctx);
bool display_gl_create_window_and_renderer(uint32_t init_w, uint32_t init_h,
                                           bool start_fullscreen, bool enable_vsync,
                                           SDL_Window **window_out,
                                           SDL_Renderer **renderer_out);
void display_gl_sync_embedded_geom(SDL_Window *window, SDL_Renderer *renderer);
bool display_gl_upload_frame(struct stream_ctx *ctx, const struct v4l2_buffer *buf);
void display_gl_render_frame(struct stream_ctx *ctx, SDL_Renderer *renderer,
                             int cur_w, int cur_h, bool *active_hdr_out);
void display_gl_render_standby(SDL_Window *window, SDL_Renderer *renderer,
                               int cur_w, int cur_h, int hud_x, int hud_y,
                               int hud_w, int hud_h, SDL_Rect slider_rect,
                               uint32_t now_ticks, uint32_t *last_title_time);
void display_gl_render_overlays(const struct stream_ctx *ctx, SDL_Renderer *renderer,
                                int cur_w, int hud_x, int hud_y,
                                int hud_w, int hud_h, SDL_Rect slider_rect,
                                double live_fps, double lat_ms, uint32_t live_jitter,
                                bool active_hdr, uint32_t now_ticks);

#endif /* EVERLIVE_DISPLAY_INTERNAL_H */
