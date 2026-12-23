// SPDX-License-Identifier: GPL-2.0-only
/*
 * everlive_display_capture.c - V4L2 device discovery, stream lifecycle, and frame dequeue
 */

#include "everlive_display_internal.h"
#include "everlive_card.h"

#include <fcntl.h>
#include <glob.h>
#include <libgen.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/ioctl.h>
#include <sys/mman.h>
#include <unistd.h>

static bool read_v4l2_node_name(const char *name_path, char *out, size_t out_sz)
{
    FILE *f;
    size_t len;

    if (!name_path || !out || out_sz == 0)
        return false;

    f = fopen(name_path, "r");
    if (!f)
        return false;
    if (!fgets(out, (int)out_sz, f)) {
        fclose(f);
        return false;
    }
    fclose(f);

    len = strlen(out);
    while (len > 0 && (out[len - 1] == '\n' || out[len - 1] == '\r'))
        out[--len] = '\0';
    return len > 0;
}

/* Extracts /dev/videoN from a .../video<N>/name sysfs path and verifies we may use it. */
static bool vdev_node_from_sysfs_name(const char *name_path, char *out, size_t out_sz)
{
    char path_copy[512];
    char dev[64];
    char *dir;
    char *node;

    if (!name_path || !out || out_sz == 0)
        return false;
    if (snprintf(path_copy, sizeof(path_copy), "%s", name_path) >= (int)sizeof(path_copy))
        return false;

    dir = dirname(path_copy);
    if (!dir)
        return false;
    node = basename(dir);
    if (!node || strncmp(node, "video", 5) != 0)
        return false;
    if (snprintf(dev, sizeof(dev), "/dev/%s", node) >= (int)sizeof(dev))
        return false;
    if (access(dev, R_OK | W_OK) != 0)
        return false;

    snprintf(out, out_sz, "%s", dev);
    return true;
}

static int vdev_name_registry_score(const char *name,
                                    const struct everlive_device_desc *desc)
{
    if (!name || !desc)
        return 0;

    if (desc->name && desc->name[0]) {
        if (strcasestr(name, desc->name))
            return 3;
        /* Sysfs names usually carry the short marketing name rather than the
         * full registry description, so accept that direction as well. */
        if (strlen(name) >= 4 && strcasestr(desc->name, name))
            return 3;
    }

    if (desc->model_slug && desc->model_slug[0] &&
        strcasestr(name, desc->model_slug))
        return 2;

    return 0;
}

static bool vdev_name_is_known_fallback(const char *name)
{
    return strcasestr(name, "Live Gamer 4K") ||
           strcasestr(name, "GC573") ||
           strcasestr(name, "GC570D") ||
           strcasestr(name, "open_gc573");
}

const char *detect_vdev(void)
{
    static char buf[64];
    glob_t g;

    /* 1. Primary: Direct sysfs driver link for open_gc573 */
    if (glob("/sys/bus/pci/drivers/open_gc573/*/video4linux/video*", 0, NULL, &g) == 0) {
        if (g.gl_pathc > 0) {
            char *base = strrchr(g.gl_pathv[0], '/');
            if (base) {
                snprintf(buf, sizeof(buf), "/dev/%s", base + 1);
                if (access(buf, R_OK | W_OK) == 0) {
                    globfree(&g);
                    return buf;
                }
            }
        }
        globfree(&g);
    }

    /* 2. Registry-aware scan of /sys/class/video4linux/video<N>/name.
     * Registry matches win over the generic fallback substrings, and a
     * full friendly-name match wins over a model-slug match. */
    if (glob("/sys/class/video4linux/video*/name", 0, NULL, &g) != 0)
        return NULL;

    size_t reg_count = 0;
    const struct everlive_device_desc *registry = everlive_get_card_registry(&reg_count);
    char best[64] = "";
    int best_score = 0;

    for (size_t i = 0; i < g.gl_pathc; i++) {
        char name[128];
        char dev[64];
        int score = 0;

        if (!read_v4l2_node_name(g.gl_pathv[i], name, sizeof(name)))
            continue;
        if (!vdev_node_from_sysfs_name(g.gl_pathv[i], dev, sizeof(dev)))
            continue;

        for (size_t j = 0; j < reg_count; j++) {
            int s = vdev_name_registry_score(name, &registry[j]);
            if (s > score)
                score = s;
            if (score >= 3)
                break;
        }
        if (score == 0 && vdev_name_is_known_fallback(name))
            score = 1;
        if (score > best_score) {
            best_score = score;
            snprintf(best, sizeof(best), "%s", dev);
            if (score >= 3)
                break;
        }
    }
    globfree(&g);

    if (best_score > 0) {
        snprintf(buf, sizeof(buf), "%s", best);
        return buf;
    }
    return NULL;
}

const char *detect_adev(void)
{
    static char buf[64];
    FILE *f = fopen("/proc/asound/cards", "r");
    if (f) {
        char line[256];
        while (fgets(line, sizeof(line), f)) {
            if (strstr(line, "GC573") || strstr(line, "Live Gamer 4K") || strstr(line, "A4K")) {
                char *open_br = strchr(line, '[');
                char *close_br = strchr(line, ']');
                if (open_br && close_br && close_br > open_br) {
                    *close_br = '\0';
                    char *id = open_br + 1;
                    while (*id == ' ') id++;
                    char *end = id + strlen(id) - 1;
                    while (end > id && *end == ' ') *end-- = '\0';
                    snprintf(buf, sizeof(buf), "hw:CARD=%s,DEV=0", id);
                    fclose(f);
                    return buf;
                }
            }
        }
        fclose(f);
    }
    return "hw:CARD=A4K,DEV=0";
}

const char *get_chroma_desc(uint32_t fourcc)
{
    switch (fourcc) {
    case V4L2_PIX_FMT_BGR24:
        return "RGB 4:4:4";
    case V4L2_PIX_FMT_RGB32:
        return "RGB 4:4:4";
    case V4L2_PIX_FMT_YUYV:
        return "YUV 4:2:2";
    case V4L2_PIX_FMT_NV12:
        return "YUV 4:2:0";
    case V4L2_PIX_FMT_P010:
        return "P010 4:2:0";
    default:
        return "YUV 4:2:2";
    }
}

void stream_stop(struct stream_ctx *ctx)
{
    if (!ctx) return;
    cleanup_gl_pipeline(ctx);
    if (ctx->active) {
        enum v4l2_buf_type type = V4L2_BUF_TYPE_VIDEO_CAPTURE;
        if (ctx->fd >= 0)
            ioctl(ctx->fd, VIDIOC_STREAMOFF, &type);
        ctx->active = false;
    }
    for (unsigned int i = 0; i < ctx->buffer_count; i++) {
        if (ctx->buffers[i].start && ctx->buffers[i].start != MAP_FAILED) {
            munmap(ctx->buffers[i].start, ctx->buffers[i].length);
            ctx->buffers[i].start = NULL;
        }
    }
    if (ctx->buffer_count > 0) {
        struct v4l2_requestbuffers req = {};
        req.count = 0;
        req.type = V4L2_BUF_TYPE_VIDEO_CAPTURE;
        req.memory = V4L2_MEMORY_MMAP;
        if (ctx->fd >= 0)
            ioctl(ctx->fd, VIDIOC_REQBUFS, &req);
        ctx->buffer_count = 0;
    }
    if (ctx->texture) {
        SDL_DestroyTexture(ctx->texture);
        ctx->texture = NULL;
    }
}

/* Tears down the stream and closes the device so the standby path can reopen
 * it (unplug/replug, fatal poll or ioctl errors). */
void stream_reset_device(struct stream_ctx *ctx, struct pollfd *pfd)
{
    stream_stop(ctx);
    if (ctx->fd >= 0) {
        close(ctx->fd);
        ctx->fd = -1;
    }
    if (pfd)
        pfd->fd = -1;
}

bool stream_start(struct stream_ctx *ctx, SDL_Renderer *renderer)
{
    stream_stop(ctx);

    /* Hardware DV-Timings query and synchronization */
    struct v4l2_dv_timings dv = {};
    bool dv_interlaced = false;
    if (ioctl(ctx->fd, VIDIOC_QUERY_DV_TIMINGS, &dv) == 0 && dv.bt.width > 0 && dv.bt.height > 0) {
        dv_interlaced = (dv.bt.interlaced == V4L2_DV_INTERLACED);
        ioctl(ctx->fd, VIDIOC_S_DV_TIMINGS, &dv);
        struct v4l2_format sfmt = {};
        sfmt.type = V4L2_BUF_TYPE_VIDEO_CAPTURE;
        sfmt.fmt.pix.width = dv.bt.width;
        sfmt.fmt.pix.height = dv.bt.height;
        sfmt.fmt.pix.pixelformat = ctx->preferred_pixelformat ? ctx->preferred_pixelformat : V4L2_PIX_FMT_YUYV;
        sfmt.fmt.pix.field = dv_interlaced ? V4L2_FIELD_INTERLACED : V4L2_FIELD_NONE;
        ioctl(ctx->fd, VIDIOC_S_FMT, &sfmt);
    } else {
        /* Timings not locked yet - stay in standby, do not attempt streaming with stale format */
        return false;
    }

    struct v4l2_format fmt = {};
    fmt.type = V4L2_BUF_TYPE_VIDEO_CAPTURE;
    if (ioctl(ctx->fd, VIDIOC_G_FMT, &fmt) < 0) {
        return false;
    }

    ctx->width = fmt.fmt.pix.width;
    ctx->height = fmt.fmt.pix.height;
    ctx->pixelformat = fmt.fmt.pix.pixelformat;
    ctx->bytesperline = fmt.fmt.pix.bytesperline;
    ctx->interlaced = dv_interlaced ||
                      fmt.fmt.pix.field == V4L2_FIELD_INTERLACED ||
                      fmt.fmt.pix.field == V4L2_FIELD_INTERLACED_TB ||
                      fmt.fmt.pix.field == V4L2_FIELD_INTERLACED_BT;
    ctx->is_hdr = (fmt.fmt.pix.colorspace == V4L2_COLORSPACE_BT2020 ||
                   fmt.fmt.pix.xfer_func == V4L2_XFER_FUNC_SMPTE2084);
    ctx->is_hlg = (fmt.fmt.pix.colorspace == V4L2_COLORSPACE_BT2020 &&
                   fmt.fmt.pix.xfer_func != V4L2_XFER_FUNC_SMPTE2084);
    ctx->is_full_range = (fmt.fmt.pix.quantization == V4L2_QUANTIZATION_FULL_RANGE);

    if (ctx->width == 0 || ctx->height == 0) {
        return false;
    }

    if (ctx->pixelformat == V4L2_PIX_FMT_YUYV)
        ctx->sdl_format = SDL_PIXELFORMAT_YUY2;
    else if (ctx->pixelformat == V4L2_PIX_FMT_NV12)
        ctx->sdl_format = SDL_PIXELFORMAT_NV12;
    else if (ctx->pixelformat == V4L2_PIX_FMT_BGR24)
        ctx->sdl_format = SDL_PIXELFORMAT_BGR24;
    else if (ctx->pixelformat == V4L2_PIX_FMT_RGB32)
        ctx->sdl_format = SDL_PIXELFORMAT_ARGB8888;
    else
        ctx->sdl_format = SDL_PIXELFORMAT_YUY2;

    struct v4l2_requestbuffers req = {};
    req.count = BUFFER_COUNT;
    req.type = V4L2_BUF_TYPE_VIDEO_CAPTURE;
    req.memory = V4L2_MEMORY_MMAP;
    if (ioctl(ctx->fd, VIDIOC_REQBUFS, &req) < 0 || req.count == 0) {
        return false;
    }
    if (req.count > BUFFER_COUNT) {
        /* The driver must never hand out more buffers than we can track. */
        struct v4l2_requestbuffers reset = {};
        reset.type = V4L2_BUF_TYPE_VIDEO_CAPTURE;
        reset.memory = V4L2_MEMORY_MMAP;
        ioctl(ctx->fd, VIDIOC_REQBUFS, &reset);
        fprintf(stderr, "[Error] Driver returned %u buffers (max %d)\n",
                req.count, BUFFER_COUNT);
        return false;
    }
    ctx->buffer_count = req.count;

    for (unsigned int i = 0; i < req.count; i++) {
        struct v4l2_buffer buf = {};
        buf.type = V4L2_BUF_TYPE_VIDEO_CAPTURE;
        buf.memory = V4L2_MEMORY_MMAP;
        buf.index = i;
        if (ioctl(ctx->fd, VIDIOC_QUERYBUF, &buf) < 0) {
            stream_stop(ctx);
            return false;
        }
        ctx->buffers[i].length = buf.length;
        ctx->buffers[i].start = mmap(NULL, buf.length, PROT_READ | PROT_WRITE, MAP_SHARED, ctx->fd, buf.m.offset);
        if (ctx->buffers[i].start == MAP_FAILED) {
            stream_stop(ctx);
            return false;
        }
        if (ioctl(ctx->fd, VIDIOC_QBUF, &buf) < 0) {
            stream_stop(ctx);
            return false;
        }
    }

    enum v4l2_buf_type type = V4L2_BUF_TYPE_VIDEO_CAPTURE;
    if (ioctl(ctx->fd, VIDIOC_STREAMON, &type) < 0) {
        stream_stop(ctx);
        return false;
    }

    /* Mark active as soon as DMA starts so every later failure unwinds the
     * stream (STREAMOFF + REQBUFS(0)), not just the mapped buffers. */
    ctx->active = true;

    ctx->texture = SDL_CreateTexture(
        renderer,
        ctx->sdl_format,
        SDL_TEXTUREACCESS_STREAMING,
        (int)ctx->width, (int)ctx->height
    );
    if (!ctx->texture) {
        fprintf(stderr, "[Error] SDL_CreateTexture failed: %s\n", SDL_GetError());
        stream_stop(ctx);
        return false;
    }

    if (!init_gl_pipeline(ctx)) {
        SDL_RendererInfo rinfo;
        bool gl_renderer = SDL_GetRendererInfo(renderer, &rinfo) == 0 &&
                           rinfo.name && strstr(rinfo.name, "opengl");

        if (gl_renderer) {
            fprintf(stderr, "[Error] OpenGL upload pipeline initialization failed\n");
            stream_stop(ctx);
            return false;
        }
        fprintf(stderr, "[*] OpenGL pipeline unavailable, falling back to SDL texture uploads\n");
    }

    /* Drain any stale buffers from V4L2 queue for minimal latency */
    struct v4l2_buffer drain_buf = {};
    drain_buf.type = V4L2_BUF_TYPE_VIDEO_CAPTURE;
    drain_buf.memory = V4L2_MEMORY_MMAP;
    while (ioctl(ctx->fd, VIDIOC_DQBUF, &drain_buf) == 0) {
        ioctl(ctx->fd, VIDIOC_QBUF, &drain_buf);
        memset(&drain_buf, 0, sizeof(drain_buf));
        drain_buf.type = V4L2_BUF_TYPE_VIDEO_CAPTURE;
        drain_buf.memory = V4L2_MEMORY_MMAP;
    }

    ctx->active = true;
    printf("[+] HDMI Stream active: %ux%u%c [%s%s%s] (%u bytes/line)\n",
           ctx->width, ctx->height, ctx->interlaced ? 'i' : 'p',
           get_chroma_desc(ctx->pixelformat),
           ctx->is_hdr ? (ctx->is_hlg ? " HLG" : " HDR10") : "",
           ctx->is_full_range ? " FullRange" : " LimitedRange",
           ctx->bytesperline);
    return true;
}

void display_capture_probe_initial_size(int fd, uint32_t *w, uint32_t *h)
{
    /* Query an initial signal to size the default window cleanly. */
    uint32_t init_w = 1920, init_h = 1080;
    struct v4l2_dv_timings init_dv = {};
    if (ioctl(fd, VIDIOC_QUERY_DV_TIMINGS, &init_dv) == 0 && init_dv.bt.width > 0 && init_dv.bt.height > 0) {
        init_w = init_dv.bt.width;
        init_h = init_dv.bt.height;
        ioctl(fd, VIDIOC_S_DV_TIMINGS, &init_dv);
    } else {
        struct v4l2_format init_fmt = {};
        init_fmt.type = V4L2_BUF_TYPE_VIDEO_CAPTURE;
        if (ioctl(fd, VIDIOC_G_FMT, &init_fmt) == 0 && init_fmt.fmt.pix.width > 0 && init_fmt.fmt.pix.height > 0) {
            init_w = init_fmt.fmt.pix.width;
            init_h = init_fmt.fmt.pix.height;
        }
    }
    *w = init_w;
    *h = init_h;
}

void display_capture_trigger_hpd_resync(struct stream_ctx *ctx)
{
    glob_t hg;
    if (glob("/sys/bus/pci/drivers/open_gc573/*/hpd_pulse", 0, NULL, &hg) == 0 && hg.gl_pathc > 0) {
        FILE *hf = fopen(hg.gl_pathv[0], "w");
        if (hf) {
            fputs("1\n", hf);
            fclose(hf);
            printf("[*] Hardware HDMI HPD re-sync pulse triggered\n");
        }
        globfree(&hg);
    }
    stream_stop(ctx);
    RELEASE_STORE(g_audio_resync_needed, 1);
    snprintf(g_toast_custom, sizeof(g_toast_custom), "HDMI RE-SYNC");
    g_toast_time = SDL_GetTicks();
}

void display_capture_try_reconnect(struct stream_ctx *ctx, SDL_Renderer *renderer,
                                   struct pollfd *pfd,
                                   const struct v4l2_event_subscription *sub,
                                   const char **vdev, bool vdev_pinned,
                                   uint32_t *last_frame_ticks)
{
    /* The device vanished (unplug): retry open before streaming. */
    if (ctx->fd < 0) {
        if (!vdev_pinned) {
            const char *detected = detect_vdev();
            if (detected)
                *vdev = detected;
        }
        if (*vdev) {
            int new_fd = open(*vdev, O_RDWR | O_NONBLOCK);
            if (new_fd >= 0) {
                ctx->fd = new_fd;
                ioctl(ctx->fd, VIDIOC_SUBSCRIBE_EVENT, sub);
                pfd->fd = ctx->fd;
                pfd->events = POLLIN | POLLPRI;
                pfd->revents = 0;
                printf("[*] Reopened V4L2 device %s\n", *vdev);
            }
        }
    }

    if (ctx->fd >= 0 && stream_start(ctx, renderer)) {
        printf("[+] HDMI signal detected and locked: %ux%u%c!\n",
               ctx->width, ctx->height, ctx->interlaced ? 'i' : 'p');
        snprintf(g_toast_custom, sizeof(g_toast_custom), "SIGNAL LOCKED");
        g_toast_time = SDL_GetTicks();
        *last_frame_ticks = SDL_GetTicks();
    }
}

bool display_capture_handle_source_change(struct stream_ctx *ctx)
{
    bool stream_reconfiguring = false;
    struct v4l2_event ev = {};
    while (ioctl(ctx->fd, VIDIOC_DQEVENT, &ev) == 0) {
        if (ev.type == V4L2_EVENT_SOURCE_CHANGE) {
            struct v4l2_format chk_fmt = {};
            chk_fmt.type = V4L2_BUF_TYPE_VIDEO_CAPTURE;
            if (ioctl(ctx->fd, VIDIOC_G_FMT, &chk_fmt) == 0) {
                /* Check if resolution or pixelformat genuinely changed */
                if (chk_fmt.fmt.pix.width != ctx->width ||
                    chk_fmt.fmt.pix.height != ctx->height ||
                    chk_fmt.fmt.pix.pixelformat != ctx->pixelformat) {
                    printf("[*] Hardware resolution change: %ux%u -> %ux%u. Re-synchronizing stream...\n",
                           ctx->width, ctx->height, chk_fmt.fmt.pix.width, chk_fmt.fmt.pix.height);
                    stream_stop(ctx);
                    RELEASE_STORE(g_audio_resync_needed, 1);
                    stream_reconfiguring = true;
                } else {
                    /* Format/resolution unchanged: dynamically update HDR/color properties without dropping any frames! */
                    ctx->bytesperline = chk_fmt.fmt.pix.bytesperline;
                    ctx->is_full_range = (chk_fmt.fmt.pix.quantization == V4L2_QUANTIZATION_FULL_RANGE);
                    ctx->is_hdr = (chk_fmt.fmt.pix.colorspace == V4L2_COLORSPACE_BT2020) ||
                                  (chk_fmt.fmt.pix.xfer_func == V4L2_XFER_FUNC_SMPTE2084);
                    ctx->is_hlg = (chk_fmt.fmt.pix.xfer_func == 10);
                    RELEASE_STORE(g_audio_resync_needed, 1);
                }
            }
        }
    }
    return stream_reconfiguring;
}

bool display_capture_dequeue_frame(struct stream_ctx *ctx, struct pollfd *pfd,
                                   double live_fps, struct v4l2_buffer *buf_out,
                                   uint64_t *now_us_out, double *lat_ms_out,
                                   uint32_t now_ticks_poll, uint32_t *last_frame_ticks,
                                   struct timespec *t_dq_end)
{
    uint32_t elapsed_since_frame = (now_ticks_poll >= *last_frame_ticks) ?
                                   (now_ticks_poll - *last_frame_ticks) : 0;

    struct v4l2_buffer buf = {};
    buf.type = V4L2_BUF_TYPE_VIDEO_CAPTURE;
    buf.memory = V4L2_MEMORY_MMAP;
    if (ioctl(ctx->fd, VIDIOC_DQBUF, &buf) < 0) {
        if (errno == EAGAIN || errno == EINTR) {
            if (ctx->active && elapsed_since_frame > 2500) {
                printf("[*] HDMI Frame-Stall (EAGAIN/EINTR > 2500 ms), switching to standby...\n");
                stream_stop(ctx);
            }
            return false;
        }
        printf("[*] Video buffer invalid (%s), resetting capture device...\n", strerror(errno));
        stream_reset_device(ctx, pfd);
        return false;
    }
    clock_gettime(CLOCK_MONOTONIC, t_dq_end);

    if (buf.index >= ctx->buffer_count || !ctx->buffers[buf.index].start) {
        printf("[*] Invalid capture buffer index %u (count %u), switching to standby...\n",
               buf.index, ctx->buffer_count);
        stream_stop(ctx);
        return false;
    }

    *last_frame_ticks = now_ticks_poll;

    /* Calculate exact capture-to-display latency */
    struct timespec now_ts;
    clock_gettime(CLOCK_MONOTONIC, &now_ts);
    uint64_t now_us = (uint64_t)now_ts.tv_sec * 1000000ULL + now_ts.tv_nsec / 1000ULL;
    uint64_t buf_time_us = (uint64_t)buf.timestamp.tv_sec * 1000000ULL + buf.timestamp.tv_usec;
    int64_t lat_us = (int64_t)(now_us - buf_time_us);
    if (lat_us < 0) lat_us = 0;

    /* Low-Latency Backlog Catch-Up:
     * Trigger catch-up if latency exceeds > 2 full frame periods (> 18 ms at 120Hz or > 32 ms at 60Hz).
     * At most ONE frame is dropped per iteration so latency decays gradually and the
     * presentation cadence (VSync) stays uniform - a while-loop burst drain of whole frame
     * batches here causes single huge skips/judder every time the queue fills up. */
    uint64_t stale_thresh_us = (live_fps > 90.0) ? 18000 : 32000;
    if ((uint64_t)lat_us > stale_thresh_us) {
        struct v4l2_buffer next_buf = {};
        next_buf.type = V4L2_BUF_TYPE_VIDEO_CAPTURE;
        next_buf.memory = V4L2_MEMORY_MMAP;
        if (ioctl(ctx->fd, VIDIOC_DQBUF, &next_buf) == 0) {
            if (next_buf.index >= ctx->buffer_count || !ctx->buffers[next_buf.index].start) {
                printf("[*] Invalid catch-up buffer index %u (count %u), switching to standby...\n",
                       next_buf.index, ctx->buffer_count);
                stream_stop(ctx);
                return false;
            }
            ioctl(ctx->fd, VIDIOC_QBUF, &buf);
            buf = next_buf;
            buf_time_us = (uint64_t)buf.timestamp.tv_sec * 1000000ULL + buf.timestamp.tv_usec;
            lat_us = (int64_t)(now_us - buf_time_us);
            if (lat_us < 0) lat_us = 0;
        }
    }

    *buf_out = buf;
    *now_us_out = now_us;
    *lat_ms_out = (double)lat_us / 1000.0;
    return true;
}
