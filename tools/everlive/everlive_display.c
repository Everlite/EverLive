// SPDX-License-Identifier: GPL-2.0-only
/*
 * everlive_display.c - Dedicated Zero-Latency Direct V4L2/SDL2 Console Display & Audio Companion
 *
 * Thin CLI, signal, and event-loop wiring over:
 *   - everlive_display_capture.c (V4L2 discovery, stream lifecycle, dequeue)
 *   - everlive_display_audio.c   (PipeWire / ALSA audio supervisor)
 *   - everlive_display_gl.c      (OpenGL HDR shader, SDL2 window, HUD/OSD)
 */

#include "everlive_display_internal.h"

#include <fcntl.h>
#include <pthread.h>
#include <signal.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/ioctl.h>
#include <unistd.h>

_Atomic bool g_running = true;
bool g_fullscreen = false;
_Atomic bool g_muted = false;
_Atomic float g_volume = 1.0f;
_Atomic int g_audio_dirty = 1;
_Atomic bool g_show_stats = true;
bool g_hud_visible = true;
bool g_streamer_mode = false;
uint32_t g_last_mouse_time = 0;
uint32_t g_volume_toast_time = 0;
char g_toast_custom[64] = "";
uint32_t g_toast_time = 0;
uintptr_t g_embed_wid = 0;
uint32_t g_preferred_fmt = 0;
int g_hdr_mode = 0;
float g_hdr_exposure = 50.0f;
_Atomic int g_need_geom_check = 30;

static void sig_handler(int sig)
{
    (void)sig;
    atomic_store_explicit(&g_running, false, memory_order_relaxed);
}

static void sigwinch_handler(int sig)
{
    (void)sig;
    atomic_store_explicit(&g_need_geom_check, 30, memory_order_relaxed);
}

static void sigusr1_handler(int sig)
{
    (void)sig;
    bool current = atomic_load_explicit(&g_show_stats, memory_order_relaxed);
    atomic_store_explicit(&g_show_stats, !current, memory_order_relaxed);
}

static void handle_sdl_events(SDL_Window *window, struct stream_ctx *ctx,
                              int hud_x, int hud_y, int hud_h,
                              SDL_Rect slider_rect, bool *dragging_volume,
                              bool *enable_vsync, uint32_t *last_retry_time)
{
    SDL_Event ev;
    while (SDL_PollEvent(&ev)) {
        if (ev.type == SDL_QUIT) {
            RELAXED_STORE(g_running, false);
        } else if (ev.type == SDL_MOUSEMOTION) {
            g_last_mouse_time = SDL_GetTicks();
            SDL_ShowCursor(g_streamer_mode ? SDL_DISABLE : SDL_ENABLE);

            if (*dragging_volume && !g_streamer_mode) {
                int mx = ev.motion.x;
                float ratio = (float)(mx - slider_rect.x) / (float)slider_rect.w;
                if (ratio < 0.0f) ratio = 0.0f;
                if (ratio > 1.0f) ratio = 1.0f;
                RELAXED_STORE(g_volume, ratio * 1.5f);
                RELAXED_STORE(g_muted, false);
                RELEASE_STORE(g_audio_dirty, 1);
                g_volume_toast_time = SDL_GetTicks();
            }
        } else if (ev.type == SDL_MOUSEBUTTONDOWN) {
            g_last_mouse_time = SDL_GetTicks();
            SDL_ShowCursor(g_streamer_mode ? SDL_DISABLE : SDL_ENABLE);

            if (ev.button.button == SDL_BUTTON_LEFT) {
                if (ev.button.clicks == 2 && g_embed_wid == 0) {
                    update_fullscreen(window, !g_fullscreen);
                } else if (!g_streamer_mode && g_hud_visible &&
                           ev.button.y >= hud_y && ev.button.y <= hud_y + hud_h) {
                    int bx = ev.button.x;
                    if (bx >= hud_x + 10 && bx <= hud_x + 58) {
                        RELAXED_STORE(g_muted, !RELAXED_LOAD(g_muted));
                        RELEASE_STORE(g_audio_dirty, 1);
                        g_volume_toast_time = SDL_GetTicks();
                    } else if (bx >= slider_rect.x && bx <= slider_rect.x + slider_rect.w) {
                        *dragging_volume = true;
                        float ratio = (float)(bx - slider_rect.x) / (float)slider_rect.w;
                        RELAXED_STORE(g_volume, ratio * 1.5f);
                        RELAXED_STORE(g_muted, false);
                        RELEASE_STORE(g_audio_dirty, 1);
                        g_volume_toast_time = SDL_GetTicks();
                    } else if (bx >= hud_x + 475 && bx <= hud_x + 530) {
                        RELAXED_STORE(g_show_stats, !RELAXED_LOAD(g_show_stats));
                    } else if (bx >= hud_x + 535 && bx <= hud_x + 590) {
                        if (g_embed_wid == 0) {
                            update_fullscreen(window, !g_fullscreen);
                        }
                    } else if (bx >= hud_x + 595 && bx <= hud_x + 645) {
                        if (g_embed_wid == 0) {
                            RELAXED_STORE(g_running, false);
                        }
                    }
                }
            }
        } else if (ev.type == SDL_MOUSEBUTTONUP) {
            if (ev.button.button == SDL_BUTTON_LEFT) {
                *dragging_volume = false;
            }
        } else if (ev.type == SDL_MOUSEWHEEL) {
            g_last_mouse_time = SDL_GetTicks();
            if (!g_streamer_mode) {
                SDL_ShowCursor(SDL_ENABLE);
            }

            if (ev.wheel.y > 0) {
                float volume = RELAXED_LOAD(g_volume);
                RELAXED_STORE(g_volume, (volume < 1.45f) ? volume + 0.05f : 1.5f);
                RELAXED_STORE(g_muted, false);
            } else if (ev.wheel.y < 0) {
                float volume = RELAXED_LOAD(g_volume);
                RELAXED_STORE(g_volume, (volume > 0.05f) ? volume - 0.05f : 0.0f);
            }
            RELEASE_STORE(g_audio_dirty, 1);
            if (!g_streamer_mode) {
                g_volume_toast_time = SDL_GetTicks();
            }
        } else if (ev.type == SDL_KEYDOWN) {
            g_last_mouse_time = SDL_GetTicks();
            if (!g_streamer_mode) {
                SDL_ShowCursor(SDL_ENABLE);
            }

            if ((ev.key.keysym.sym == SDLK_ESCAPE || ev.key.keysym.sym == SDLK_q) && g_embed_wid == 0) {
                RELAXED_STORE(g_running, false);
            } else if ((ev.key.keysym.sym == SDLK_f || ev.key.keysym.sym == SDLK_F11) && g_embed_wid == 0) {
                update_fullscreen(window, !g_fullscreen);
            } else if (ev.key.keysym.sym == SDLK_s || ev.key.keysym.sym == SDLK_F10) {
                g_streamer_mode = !g_streamer_mode;
                if (g_streamer_mode) {
                    SDL_ShowCursor(SDL_DISABLE);
                    printf("[*] Streamer Mode (Clean Feed) ENABLED: overlays and cursor hidden\n");
                } else {
                    g_last_mouse_time = SDL_GetTicks();
                    SDL_ShowCursor(SDL_ENABLE);
                    printf("[*] Streamer Mode DISABLED: normal OSD mode active\n");
                }
            } else if (ev.key.keysym.sym == SDLK_m) {
                RELAXED_STORE(g_muted, !RELAXED_LOAD(g_muted));
                RELEASE_STORE(g_audio_dirty, 1);
                if (!g_streamer_mode) g_volume_toast_time = SDL_GetTicks();
            } else if (ev.key.keysym.sym == SDLK_0 || ev.key.keysym.sym == SDLK_UP || ev.key.keysym.sym == SDLK_PLUS) {
                float volume = RELAXED_LOAD(g_volume);
                RELAXED_STORE(g_volume, (volume < 1.45f) ? volume + 0.05f : 1.5f);
                RELAXED_STORE(g_muted, false);
                RELEASE_STORE(g_audio_dirty, 1);
                if (!g_streamer_mode) g_volume_toast_time = SDL_GetTicks();
            } else if (ev.key.keysym.sym == SDLK_9 || ev.key.keysym.sym == SDLK_DOWN || ev.key.keysym.sym == SDLK_MINUS) {
                float volume = RELAXED_LOAD(g_volume);
                RELAXED_STORE(g_volume, (volume > 0.05f) ? volume - 0.05f : 0.0f);
                RELEASE_STORE(g_audio_dirty, 1);
                if (!g_streamer_mode) g_volume_toast_time = SDL_GetTicks();
            } else if (ev.key.keysym.sym == SDLK_TAB || ev.key.keysym.sym == SDLK_i) {
                RELAXED_STORE(g_show_stats, !RELAXED_LOAD(g_show_stats));
            } else if (ev.key.keysym.sym == SDLK_h) {
                g_hdr_mode = (g_hdr_mode + 1) % 3;
                if (g_hdr_mode == 0)
                    snprintf(g_toast_custom, sizeof(g_toast_custom), "HDR: AUTO (SDR MONITOR TONEMAP)");
                else if (g_hdr_mode == 1)
                    snprintf(g_toast_custom, sizeof(g_toast_custom), "HDR: PASSTHROUGH (HDR MONITOR NATIVE)");
                else
                    snprintf(g_toast_custom, sizeof(g_toast_custom), "HDR: OFF (SDR DIRECT BYPASS)");
                g_toast_time = SDL_GetTicks();
            } else if (ev.key.keysym.sym == SDLK_RIGHTBRACKET) {
                g_hdr_exposure = (g_hdr_exposure < 150.0f) ? g_hdr_exposure + 5.0f : 150.0f;
                snprintf(g_toast_custom, sizeof(g_toast_custom), "HDR TONEMAP EXPOSURE: %.1f", g_hdr_exposure);
                g_toast_time = SDL_GetTicks();
            } else if (ev.key.keysym.sym == SDLK_LEFTBRACKET) {
                g_hdr_exposure = (g_hdr_exposure > 10.0f) ? g_hdr_exposure - 5.0f : 10.0f;
                snprintf(g_toast_custom, sizeof(g_toast_custom), "HDR TONEMAP EXPOSURE: %.1f", g_hdr_exposure);
                g_toast_time = SDL_GetTicks();
            } else if (ev.key.keysym.sym == SDLK_v) {
                *enable_vsync = !*enable_vsync;
                SDL_GL_SetSwapInterval(*enable_vsync ? 1 : 0);
                snprintf(g_toast_custom, sizeof(g_toast_custom), "VSYNC: %s",
                         *enable_vsync ? "ON (SMOOTH 120Hz/60Hz)" : "OFF (UNTHROTTLED)");
                g_toast_time = SDL_GetTicks();
            } else if (ev.key.keysym.sym == SDLK_r) {
                display_capture_trigger_hpd_resync(ctx);
                *last_retry_time = SDL_GetTicks() - 100;
            }
        } else if (ev.type == SDL_WINDOWEVENT) {
            if (ev.window.event == SDL_WINDOWEVENT_RESIZED ||
                ev.window.event == SDL_WINDOWEVENT_SIZE_CHANGED ||
                ev.window.event == SDL_WINDOWEVENT_EXPOSED ||
                ev.window.event == SDL_WINDOWEVENT_MOVED) {
                RELAXED_STORE(g_need_geom_check, 30);
            }
        }
    }
}

int main(int argc, char *argv[])
{
    const char *vdev = NULL;
    const char *adev = NULL;
    bool start_fullscreen = false;
    bool enable_vsync = true;

    for (int i = 1; i < argc; i++) {
        if (!strcmp(argv[i], "-f") || !strcmp(argv[i], "--fullscreen"))
            start_fullscreen = true;
        else if (!strcmp(argv[i], "--vsync"))
            enable_vsync = true;
        else if (!strcmp(argv[i], "--no-vsync"))
            enable_vsync = false;
        else if (!strcmp(argv[i], "-s") || !strcmp(argv[i], "--streamer-mode") || !strcmp(argv[i], "--clean"))
            g_streamer_mode = true;
        else if (!strcmp(argv[i], "-d") && i + 1 < argc)
            vdev = argv[++i];
        else if (!strcmp(argv[i], "-a") && i + 1 < argc)
            adev = argv[++i];
        else if ((!strcmp(argv[i], "-w") || !strcmp(argv[i], "--wid")) && i + 1 < argc)
            g_embed_wid = (uintptr_t)strtoull(argv[++i], NULL, 0);
        else if ((!strcmp(argv[i], "-v") || !strcmp(argv[i], "--volume")) && i + 1 < argc) {
            float v = strtof(argv[++i], NULL);
            if (v >= 0.0f && v <= 1.5f) {
                RELAXED_STORE(g_volume, v);
            }
        } else if (!strcmp(argv[i], "--pw-node") && i + 1 < argc) {
            const char *node = argv[++i];
            uint32_t node_id = 0;

            if (audio_parse_node_id(node, &node_id)) {
                g_pw_override_id = node_id;
                g_pw_override_is_id = true;
            } else if (audio_validate_node_name(node)) {
                snprintf(g_pw_override_name, sizeof(g_pw_override_name), "%s", node);
            } else {
                fprintf(stderr, "[Audio] Invalid --pw-node value '%s' ignored "
                                "(allowed: [A-Za-z0-9._:+-] or numeric ID)\n", node);
            }
        } else if (!strcmp(argv[i], "--no-audio") || !strcmp(argv[i], "-n"))
            adev = "none";
        else if ((!strcmp(argv[i], "-F") || !strcmp(argv[i], "--format")) && i + 1 < argc) {
            const char *f = argv[++i];
            if (!strcasecmp(f, "yuyv") || !strcasecmp(f, "yuy2"))
                g_preferred_fmt = V4L2_PIX_FMT_YUYV;
            else if (!strcasecmp(f, "nv12"))
                g_preferred_fmt = V4L2_PIX_FMT_NV12;
            else if (!strcasecmp(f, "bgr24") || !strcasecmp(f, "bgr3") || !strcasecmp(f, "rgb"))
                g_preferred_fmt = V4L2_PIX_FMT_BGR24;
            else if (!strcasecmp(f, "rgb32") || !strcasecmp(f, "rgb4") || !strcasecmp(f, "bgrx") || !strcasecmp(f, "rgba"))
                g_preferred_fmt = V4L2_PIX_FMT_RGB32;
        } else if (!strcmp(argv[i], "--hdr") && i + 1 < argc) {
            const char *h = argv[++i];
            if (!strcasecmp(h, "off") || !strcasecmp(h, "sdr") || !strcasecmp(h, "0"))
                g_hdr_mode = 2;
            else if (!strcasecmp(h, "on") || !strcasecmp(h, "1"))
                g_hdr_mode = 1;
            else
                g_hdr_mode = 0;
        } else if (!strcmp(argv[i], "--exposure") && i + 1 < argc) {
            float exp_val = strtof(argv[++i], NULL);
            if (exp_val >= 1.0f && exp_val <= 40.0f) {
                g_hdr_exposure = exp_val;
            }
        } else if (!strcmp(argv[i], "-h") || !strcmp(argv[i], "--help")) {
            printf("Usage: %s [-f|--fullscreen] [--vsync] [-s|--streamer-mode] [--hdr auto|on|off] [--exposure 1.0-40.0] [-F yuyv|nv12|bgr24|rgb32] [-d /dev/videoX] [-a hw:CARD,DEV|none] [--pw-node name|id] [-w wid] [--no-audio]\n", argv[0]);
            return 0;
        }
    }

    bool vdev_pinned = (vdev != NULL);

    /* Mesa / AMD Radeon GPU optimization */
    setenv("vblank_mode", enable_vsync ? "1" : "0", 1);
    setenv("mesa_glthread", "true", 1);

    if (g_embed_wid > 0) {
        setenv("SDL_VIDEODRIVER", "x11", 1);
        g_hud_visible = false;
        RELAXED_STORE(g_show_stats, true); /* Keep stats HUD visible so user sees real-time FPS/Lag/Jitter */
    }

    if (!vdev)
        vdev = detect_vdev();
    if (!vdev) {
        fprintf(stderr, "[Error] No GC573 V4L2 device found. Verify that the capture engine or loopback device is active.\n");
        return 1;
    }
    if (!adev)
        adev = detect_adev();

    /* Audio routing is probed in the audio thread so the window never waits
     * for pw-dump.  Only the validated override is reported here. */
    if (adev && strcmp(adev, "none") != 0) {
        if (g_pw_override_is_id)
            printf("[Audio] Node-ID override: %u\n", g_pw_override_id);
        else if (g_pw_override_name[0] != '\0')
            printf("[Audio] Node override: %s\n", g_pw_override_name);
    }

    /* Applied to every PipeWire client we spawn (pw-loopback / pw-play). */
    setenv("PIPEWIRE_PROPS",
           "{ application.name = \"EverLive\" application.icon-name = \"everlive\" application.id = \"everlive\" }",
           1);

    signal(SIGINT, sig_handler);
    signal(SIGTERM, sig_handler);
    signal(SIGUSR1, sigusr1_handler);
    signal(SIGWINCH, sigwinch_handler);
    /* Audio/control pipes may close before the render loop notices. */
    signal(SIGPIPE, SIG_IGN);

    int fd = open(vdev, O_RDWR | O_NONBLOCK);
    if (fd < 0) {
        fprintf(stderr, "[Error] Failed to open V4L2 device '%s': %s\n", vdev, strerror(errno));
        return 1;
    }

    uint32_t init_w = 1920, init_h = 1080;
    display_capture_probe_initial_size(fd, &init_w, &init_h);

    SDL_Window *window = NULL;
    SDL_Renderer *renderer = NULL;
    if (!display_gl_create_window_and_renderer(init_w, init_h, start_fullscreen,
                                               enable_vsync, &window, &renderer)) {
        close(fd);
        return 1;
    }

    struct stream_ctx ctx = { .fd = fd, .preferred_pixelformat = g_preferred_fmt };
    if (!stream_start(&ctx, renderer)) {
        printf("[*] No HDMI signal at launch - standby mode active (waiting for signal)...\n");
    }

    /* Setup Audio Pipeline (PipeWire 10ms with native surround mixing) */
    bool enable_audio = adev && strcmp(adev, "none") != 0;
    pthread_t audio_tid;
    if (enable_audio) {
        pthread_create(&audio_tid, NULL, audio_supervisor_thread, (void *)adev);
    }

    printf("[+] Direct Display active! Hotkeys: [F11/f] Fullscreen, [m] Mute, [Scroll] Volume, [Tab] Stats, [h/r] Re-Sync, [Esc/q] Exit\n");

    /* Subscribe to driver resolution change events for seamless auto-switching */
    struct v4l2_event_subscription sub = {};
    sub.type = V4L2_EVENT_SOURCE_CHANGE;
    ioctl(ctx.fd, VIDIOC_SUBSCRIBE_EVENT, &sub);

    struct pollfd pfd = { .fd = ctx.fd, .events = POLLIN | POLLPRI };
    uint64_t frame_count = 0;
    uint32_t last_title_time = SDL_GetTicks();
    uint32_t last_retry_time = SDL_GetTicks();
    uint32_t last_frame_ticks = SDL_GetTicks();
    g_last_mouse_time = SDL_GetTicks();

    double lat_ms = 0.0;
    double live_fps = 0.0;
    uint32_t live_jitter = 0;
    uint32_t jitter_count = 0;

    uint64_t sum_poll_us = 0;
    uint64_t sum_dqbuf_us = 0;
    uint64_t sum_upload_us = 0;
    uint64_t sum_draw_us = 0;
    uint64_t sum_present_us = 0;
    uint32_t perf_samples = 0;

    bool dragging_volume = false;
    int cur_w = 0, cur_h = 0;

    while (RELAXED_LOAD(g_running)) {
        uint32_t now_ticks = SDL_GetTicks();
        display_gl_sync_embedded_geom(window, renderer);

        SDL_GetRendererOutputSize(renderer, &cur_w, &cur_h);
        if (cur_w <= 0 || cur_h <= 0) {
            cur_w = ctx.width > 0 ? (int)ctx.width : (int)init_w;
            cur_h = ctx.height > 0 ? (int)ctx.height : (int)init_h;
        }

        int hud_w = 660;
        int hud_h = 44;
        int hud_x = (cur_w - hud_w) / 2;
        int hud_y = cur_h - 58;
        SDL_Rect slider_rect = { hud_x + 64, hud_y + 16, 130, 10 };

        handle_sdl_events(window, &ctx, hud_x, hud_y, hud_h, slider_rect,
                          &dragging_volume, &enable_vsync, &last_retry_time);

        /* If no active stream, attempt reconnect and render standby UI */
        if (!ctx.active) {
            if (now_ticks - last_retry_time >= 300) {
                last_retry_time = now_ticks;
                display_capture_try_reconnect(&ctx, renderer, &pfd, &sub, &vdev,
                                              vdev_pinned, &last_frame_ticks);
            }
            if (!ctx.active) {
                display_gl_render_standby(window, renderer, cur_w, cur_h,
                                          hud_x, hud_y, hud_w, hud_h, slider_rect,
                                          now_ticks, &last_title_time);
                continue;
            }
        }

        struct timespec t_poll_start, t_poll_end, t_dq_end, t_up_end, t_draw_end, t_pres_end;
        clock_gettime(CLOCK_MONOTONIC, &t_poll_start);
        pfd.revents = 0;
        int poll_ret = poll(&pfd, 1, 50);
        clock_gettime(CLOCK_MONOTONIC, &t_poll_end);
        uint32_t now_ticks_poll = SDL_GetTicks();
        uint32_t elapsed_since_frame = (now_ticks_poll >= last_frame_ticks) ? (now_ticks_poll - last_frame_ticks) : 0;

        if (poll_ret < 0) {
            if (errno == EINTR)
                continue;
            printf("[*] poll() failed (%s), resetting capture device...\n", strerror(errno));
            stream_reset_device(&ctx, &pfd);
            continue;
        }

        if (poll_ret > 0 && (pfd.revents & (POLLERR | POLLHUP | POLLNVAL))) {
            printf("[*] HDMI device disconnected (poll revents 0x%x), switching to standby...\n",
                   pfd.revents);
            stream_reset_device(&ctx, &pfd);
            continue;
        }

        if (poll_ret > 0 && (pfd.revents & POLLPRI)) {
            if (display_capture_handle_source_change(&ctx))
                continue;
        }

        if (poll_ret == 0 || !(pfd.revents & POLLIN)) {
            if (ctx.active && elapsed_since_frame > 2500) {
                printf("[*] HDMI Frame-Stall detected (%u ms without frame), switching to standby...\n",
                       elapsed_since_frame);
                stream_stop(&ctx);
            }
            continue;
        }

        struct v4l2_buffer buf = {};
        uint64_t now_us = 0;
        if (!display_capture_dequeue_frame(&ctx, &pfd, live_fps, &buf, &now_us, &lat_ms,
                                           now_ticks_poll, &last_frame_ticks, &t_dq_end)) {
            continue;
        }

        if (!display_gl_upload_frame(&ctx, &buf)) {
            stream_stop(&ctx);
            continue;
        }

        /* Immediately return buffer to driver DMA queue so next frame can capture without starvation */
        if (ioctl(ctx.fd, VIDIOC_QBUF, &buf) < 0 && errno != EAGAIN) {
            printf("[*] VIDIOC_QBUF failed (%s), resetting capture device...\n", strerror(errno));
            stream_reset_device(&ctx, &pfd);
            continue;
        }
        clock_gettime(CLOCK_MONOTONIC, &t_up_end);

        bool active_hdr = false;
        display_gl_render_frame(&ctx, renderer, cur_w, cur_h, &active_hdr);

        frame_count++;

        static uint64_t last_now_us = 0;
        uint64_t frame_delta_us = last_now_us ? (now_us - last_now_us) : 8333;
        last_now_us = now_us;

        uint64_t expected = (frame_delta_us < 12500) ? 8333 : 16666;
        int64_t diff = (int64_t)frame_delta_us - (int64_t)expected;
        if (diff < 0) diff = -diff;
        if (diff > 5500) {
            jitter_count++;
        }

        now_ticks = SDL_GetTicks();

        /* Auto-hide HUD and cursor on idle */
        if (g_streamer_mode) {
            g_hud_visible = false;
            SDL_ShowCursor(SDL_DISABLE);
        } else if (now_ticks - g_last_mouse_time > 2500 && !dragging_volume) {
            g_hud_visible = false;
            SDL_ShowCursor(SDL_DISABLE);
        } else {
            g_hud_visible = true;
        }

        display_gl_render_overlays(&ctx, renderer, cur_w,
                                   hud_x, hud_y, hud_w, hud_h, slider_rect,
                                   live_fps, lat_ms, live_jitter, active_hdr, now_ticks);

        clock_gettime(CLOCK_MONOTONIC, &t_draw_end);
        SDL_RenderPresent(renderer);
        clock_gettime(CLOCK_MONOTONIC, &t_pres_end);

        sum_poll_us += diff_timespec_us(&t_poll_end, &t_poll_start);
        sum_dqbuf_us += diff_timespec_us(&t_dq_end, &t_poll_end);
        sum_upload_us += diff_timespec_us(&t_up_end, &t_dq_end);
        sum_draw_us += diff_timespec_us(&t_draw_end, &t_up_end);
        sum_present_us += diff_timespec_us(&t_pres_end, &t_draw_end);
        perf_samples++;

        if (now_ticks - last_title_time >= 1000) {
            uint32_t elapsed_ms = now_ticks - last_title_time;
            live_fps = (double)frame_count * 1000.0 / (double)elapsed_ms;
            live_jitter = jitter_count;
            double avg_poll = perf_samples ? (double)sum_poll_us / perf_samples / 1000.0 : 0.0;
            double avg_dqbuf = perf_samples ? (double)sum_dqbuf_us / perf_samples / 1000.0 : 0.0;
            double avg_upload = perf_samples ? (double)sum_upload_us / perf_samples / 1000.0 : 0.0;
            double avg_draw = perf_samples ? (double)sum_draw_us / perf_samples / 1000.0 : 0.0;
            double avg_present = perf_samples ? (double)sum_present_us / perf_samples / 1000.0 : 0.0;
            frame_count = 0;
            jitter_count = 0;
            sum_poll_us = sum_dqbuf_us = sum_upload_us = sum_draw_us = sum_present_us = 0;
            perf_samples = 0;
            last_title_time = now_ticks;

            char title[180];
            snprintf(title, sizeof(title), "EverLive - %ux%u%c @ %.2f FPS [%s%s] | Latency: %.1f ms | Vol: %d%%%s",
                     ctx.width, ctx.height, ctx.interlaced ? 'i' : 'p', live_fps,
                     get_chroma_desc(ctx.pixelformat),
                     ctx.is_hdr ? (ctx.is_hlg ? " HLG" : " HDR10") : "",
                     lat_ms, RELAXED_LOAD(g_muted) ? 0 : (int)(RELAXED_LOAD(g_volume) * 100.0f),
                     g_streamer_mode ? " [STREAMER MODE]" : "");
            if (g_embed_wid == 0) {
                SDL_SetWindowTitle(window, title);
            }
            printf("[*] Stream: %ux%u%c @ %.2f FPS [%s%s] | Latency: %.1f ms | Jitter: %u/s | Perf(ms): Poll=%.2f DQ=%.2f Up=%.2f Draw=%.2f Pres=%.2f%s\n",
                   ctx.width, ctx.height, ctx.interlaced ? 'i' : 'p', live_fps,
                   get_chroma_desc(ctx.pixelformat),
                   ctx.is_hdr ? (ctx.is_hlg ? " HLG" : " HDR10") : "",
                   lat_ms, live_jitter,
                   avg_poll, avg_dqbuf, avg_upload, avg_draw, avg_present,
                   g_streamer_mode ? " [STREAMER MODE]" : "");
            fflush(stdout);
        }
    }

    /* Cleanup */
    if (enable_audio) {
        pthread_join(audio_tid, NULL);
    }

    stream_stop(&ctx);
    if (ctx.fd >= 0)
        close(ctx.fd);

    SDL_DestroyRenderer(renderer);
    SDL_DestroyWindow(window);
    SDL_Quit();

    printf("[+] Exited.\n");
    return 0;
}
