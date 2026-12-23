// SPDX-License-Identifier: GPL-2.0-only
/*
 * everlive_display_gl.c - OpenGL/SDL2 window creation, frame upload, HDR shader, and HUD/OSD
 */

#include "everlive_display_internal.h"
#include "third_party/font8x8.h"

#include <SDL_syswm.h>
#include <X11/Xlib.h>
#include <X11/Xutil.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>

/* 8x8 Bitmap Text Rendering (horizontal run-length batched for high performance) */
static void draw_char(SDL_Renderer *r, char c, int x, int y, int scale, SDL_Color color)
{
    uint8_t uc = (uint8_t)c;
    if (uc > 127) uc = '?';
    const uint8_t *bitmap = font8x8_basic[uc];
    SDL_SetRenderDrawColor(r, color.r, color.g, color.b, color.a);
    for (int row = 0; row < 8; row++) {
        uint8_t b = bitmap[row];
        int col = 0;
        while (col < 8) {
            if ((b >> col) & 1) {
                int start_col = col;
                while (col < 8 && ((b >> col) & 1))
                    col++;
                SDL_Rect rc = { x + start_col * scale, y + row * scale, (col - start_col) * scale, scale };
                SDL_RenderFillRect(r, &rc);
            } else {
                col++;
            }
        }
    }
}

static void draw_string(SDL_Renderer *r, const char *str, int x, int y, int scale, SDL_Color color)
{
    while (*str) {
        draw_char(r, *str, x, y, scale, color);
        x += 8 * scale;
        str++;
    }
}

static void draw_string_centered(SDL_Renderer *r, const char *str, int center_x, int y, int scale, SDL_Color color)
{
    int len = 0;
    const char *p = str;
    while (*p++) len++;
    int total_w = len * 8 * scale;
    draw_string(r, str, center_x - total_w / 2, y, scale, color);
}

void update_fullscreen(SDL_Window *window, bool enable)
{
    g_fullscreen = enable;
    if (enable) {
        SDL_SetHint(SDL_HINT_VIDEO_X11_NET_WM_BYPASS_COMPOSITOR, "1");
        SDL_SetWindowFullscreen(window, SDL_WINDOW_FULLSCREEN_DESKTOP);
    } else {
        SDL_SetHint(SDL_HINT_VIDEO_X11_NET_WM_BYPASS_COMPOSITOR, "0");
        SDL_SetWindowFullscreen(window, 0);
    }
}

static const char *g_hdr_vs_src =
    "#version 130\n"
    "in vec2 in_pos;\n"
    "in vec2 in_uv;\n"
    "out vec2 v_uv;\n"
    "void main() {\n"
    "    gl_Position = vec4(in_pos, 0.0, 1.0);\n"
    "    v_uv = in_uv;\n"
    "}\n";

static const char *g_hdr_fs_src =
    "#version 130\n"
    "uniform sampler2D u_tex_y;\n"
    "uniform sampler2D u_tex_uv;\n"
    "uniform vec2 u_resolution;\n"
    "uniform int u_fmt_type;\n"       // 0 = YUYV, 1 = NV12, 2 = RGB
    "uniform int u_is_hdr;\n"         // 1 = HDR active
    "uniform int u_is_hlg;\n"         // 1 = HLG, 0 = PQ (HDR10)
    "uniform int u_is_full_range;\n"  // 1 = Full Range [0..255], 0 = Limited [16..235]
    "uniform float u_exposure;\n"     // Tone mapping scale
    "uniform int u_tonemap_mode;\n"   // 0 = SDR Tonemap (ACES), 1 = HDR Monitor Passthrough (Native)
    "in vec2 v_uv;\n"
    "out vec4 frag_color;\n"
    "\n"
    "vec3 pq_to_linear(vec3 N) {\n"
    "    const float m1 = 0.1593017578125;\n"
    "    const float m2 = 78.84375;\n"
    "    const float c1 = 0.8359375;\n"
    "    const float c2 = 18.8515625;\n"
    "    const float c3 = 18.6875;\n"
    "    vec3 N_inv_m2 = pow(clamp(N, 0.0, 1.0), vec3(1.0 / m2));\n"
    "    vec3 num = max(N_inv_m2 - c1, 0.0);\n"
    "    vec3 den = max(c2 - c3 * N_inv_m2, 0.00001);\n"
    "    return pow(num / den, vec3(1.0 / m1));\n"
    "}\n"
    "\n"
    "vec3 hlg_to_linear(vec3 E) {\n"
    "    const float a = 0.17883277;\n"
    "    const float b = 0.28466892;\n"
    "    const float c = 0.55991073;\n"
    "    vec3 lin;\n"
    "    for (int i = 0; i < 3; i++) {\n"
    "        float v = clamp(E[i], 0.0, 1.0);\n"
    "        if (v <= 0.5) lin[i] = (v * v) / 3.0;\n"
    "        else lin[i] = (exp((v - c) / a) + b) / 12.0;\n"
    "    }\n"
    "    return lin;\n"
    "}\n"
    "\n"
    "vec3 tonemap_aces(vec3 x) {\n"
    "    const float a = 2.51;\n"
    "    const float b = 0.03;\n"
    "    const float c = 2.43;\n"
    "    const float d = 0.59;\n"
    "    const float e = 0.14;\n"
    "    return clamp((x * (a * x + b)) / (x * (c * x + d) + e), 0.0, 1.0);\n"
    "}\n"
    "\n"
    "void main() {\n"
    "    if (u_fmt_type == 2) {\n"
    "        vec3 col = texture(u_tex_y, v_uv).rgb;\n"
    "        frag_color = vec4(col, 1.0);\n"
    "        return;\n"
    "    }\n"
    "\n"
    "    float y = 0.0, u = 0.5, v = 0.5;\n"
    "    if (u_fmt_type == 0) {\n"
    "        int col_idx = int(v_uv.x * u_resolution.x);\n"
    "        int row_idx = int(v_uv.y * u_resolution.y);\n"
    "        vec4 texel = texelFetch(u_tex_y, ivec2(col_idx >> 1, row_idx), 0);\n"
    "        y = ((col_idx & 1) == 0) ? texel.r : texel.b;\n"
    "        u = texel.g;\n"
    "        v = texel.a;\n"
    "    } else if (u_fmt_type == 1) {\n"
    "        y = texture(u_tex_y, v_uv).r;\n"
    "        vec2 uv = texture(u_tex_uv, v_uv).rg;\n"
    "        u = uv.r;\n"
    "        v = uv.g;\n"
    "    }\n"
    "\n"
    "    float y_norm, u_norm, v_norm;\n"
    "    if (u_is_full_range != 0) {\n"
    "        y_norm = clamp(y, 0.0, 1.0);\n"
    "        u_norm = clamp(u - 0.5, -0.5, 0.5);\n"
    "        v_norm = clamp(v - 0.5, -0.5, 0.5);\n"
    "    } else {\n"
    "        y_norm = clamp((y - (16.0 / 255.0)) / (219.0 / 255.0), 0.0, 1.0);\n"
    "        u_norm = clamp((u - (128.0 / 255.0)) / (224.0 / 255.0), -0.5, 0.5);\n"
    "        v_norm = clamp((v - (128.0 / 255.0)) / (224.0 / 255.0), -0.5, 0.5);\n"
    "    }\n"
    "\n"
    "    if (u_is_hdr == 0) {\n"
    "        vec3 rgb;\n"
    "        rgb.r = y_norm + 1.57480 * v_norm;\n"
    "        rgb.g = y_norm - 0.18732 * u_norm - 0.46812 * v_norm;\n"
    "        rgb.b = y_norm + 1.85560 * u_norm;\n"
    "        frag_color = vec4(clamp(rgb, 0.0, 1.0), 1.0);\n"
    "        return;\n"
    "    }\n"
    "\n"
    "    vec3 rgb_2020;\n"
    "    rgb_2020.r = y_norm + 1.47460 * v_norm;\n"
    "    rgb_2020.g = y_norm - 0.16455 * u_norm - 0.57135 * v_norm;\n"
    "    rgb_2020.b = y_norm + 1.88140 * u_norm;\n"
    "    rgb_2020 = clamp(rgb_2020, 0.0, 1.0);\n"
    "\n"
    "    if (u_tonemap_mode == 1) {\n"
    "        frag_color = vec4(rgb_2020, 1.0);\n"
    "        return;\n"
    "    }\n"
    "\n"
    "    vec3 lin_2020;\n"
    "    if (u_is_hlg != 0) {\n"
    "        lin_2020 = hlg_to_linear(rgb_2020);\n"
    "    } else {\n"
    "        lin_2020 = pq_to_linear(rgb_2020);\n"
    "    }\n"
    "\n"
    "    const mat3 mat_bt2020_to_bt709 = mat3(\n"
    "         1.6605, -0.1246, -0.0182,\n"
    "        -0.5876,  1.1329, -0.1006,\n"
    "        -0.0728, -0.0083,  1.1187\n"
    "    );\n"
    "    vec3 lin_709 = max(mat_bt2020_to_bt709 * lin_2020, vec3(0.0));\n"
    "    vec3 mapped = tonemap_aces(lin_709 * u_exposure);\n"
    "    vec3 sdr = pow(mapped, vec3(1.0 / 2.2));\n"
    "    frag_color = vec4(clamp(sdr, 0.0, 1.0), 1.0);\n"
    "}\n";

void cleanup_gl_pipeline(struct stream_ctx *ctx)
{
    if (ctx->gl_tex_y) {
        glDeleteTextures(1, &ctx->gl_tex_y);
        ctx->gl_tex_y = 0;
    }
    if (ctx->gl_tex_uv) {
        glDeleteTextures(1, &ctx->gl_tex_uv);
        ctx->gl_tex_uv = 0;
    }
    if (ctx->gl_prog) {
        glDeleteProgram(ctx->gl_prog);
        ctx->gl_prog = 0;
    }
    ctx->gl_ready = false;
}

bool init_gl_pipeline(struct stream_ctx *ctx)
{
    if (ctx->gl_ready) return true;

    GLuint vs = glCreateShader(GL_VERTEX_SHADER);
    glShaderSource(vs, 1, &g_hdr_vs_src, NULL);
    glCompileShader(vs);
    GLint ok = 0;
    glGetShaderiv(vs, GL_COMPILE_STATUS, &ok);
    if (!ok) {
        glDeleteShader(vs);
        return false;
    }

    GLuint fs = glCreateShader(GL_FRAGMENT_SHADER);
    glShaderSource(fs, 1, &g_hdr_fs_src, NULL);
    glCompileShader(fs);
    glGetShaderiv(fs, GL_COMPILE_STATUS, &ok);
    if (!ok) {
        glDeleteShader(vs);
        glDeleteShader(fs);
        return false;
    }

    ctx->gl_prog = glCreateProgram();
    glAttachShader(ctx->gl_prog, vs);
    glAttachShader(ctx->gl_prog, fs);
    glBindAttribLocation(ctx->gl_prog, 0, "in_pos");
    glBindAttribLocation(ctx->gl_prog, 1, "in_uv");
    glLinkProgram(ctx->gl_prog);
    glDeleteShader(vs);
    glDeleteShader(fs);

    glGetProgramiv(ctx->gl_prog, GL_LINK_STATUS, &ok);
    if (!ok) {
        glDeleteProgram(ctx->gl_prog);
        ctx->gl_prog = 0;
        return false;
    }

    if (ctx->pixelformat == V4L2_PIX_FMT_YUYV) {
        glGenTextures(1, &ctx->gl_tex_y);
        glBindTexture(GL_TEXTURE_2D, ctx->gl_tex_y);
        glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MIN_FILTER, GL_NEAREST);
        glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MAG_FILTER, GL_NEAREST);
        glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_WRAP_S, GL_CLAMP_TO_EDGE);
        glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_WRAP_T, GL_CLAMP_TO_EDGE);
        glTexImage2D(GL_TEXTURE_2D, 0, GL_RGBA8, (GLsizei)(ctx->width / 2), (GLsizei)ctx->height, 0, GL_RGBA, GL_UNSIGNED_BYTE, NULL);
    } else if (ctx->pixelformat == V4L2_PIX_FMT_NV12) {
        glGenTextures(1, &ctx->gl_tex_y);
        glBindTexture(GL_TEXTURE_2D, ctx->gl_tex_y);
        glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MIN_FILTER, GL_LINEAR);
        glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MAG_FILTER, GL_LINEAR);
        glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_WRAP_S, GL_CLAMP_TO_EDGE);
        glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_WRAP_T, GL_CLAMP_TO_EDGE);
        glTexImage2D(GL_TEXTURE_2D, 0, GL_R8, (GLsizei)ctx->width, (GLsizei)ctx->height, 0, GL_RED, GL_UNSIGNED_BYTE, NULL);

        glGenTextures(1, &ctx->gl_tex_uv);
        glBindTexture(GL_TEXTURE_2D, ctx->gl_tex_uv);
        glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MIN_FILTER, GL_LINEAR);
        glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MAG_FILTER, GL_LINEAR);
        glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_WRAP_S, GL_CLAMP_TO_EDGE);
        glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_WRAP_T, GL_CLAMP_TO_EDGE);
        glTexImage2D(GL_TEXTURE_2D, 0, GL_RG8, (GLsizei)(ctx->width / 2), (GLsizei)(ctx->height / 2), 0, GL_RG, GL_UNSIGNED_BYTE, NULL);
    } else {
        glGenTextures(1, &ctx->gl_tex_y);
        glBindTexture(GL_TEXTURE_2D, ctx->gl_tex_y);
        glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MIN_FILTER, GL_LINEAR);
        glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MAG_FILTER, GL_LINEAR);
        glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_WRAP_S, GL_CLAMP_TO_EDGE);
        glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_WRAP_T, GL_CLAMP_TO_EDGE);
        GLenum internal = (ctx->pixelformat == V4L2_PIX_FMT_RGB32) ? GL_RGBA8 : GL_RGB8;
        GLenum fmt = (ctx->pixelformat == V4L2_PIX_FMT_RGB32) ? GL_BGRA : GL_BGR;
        glTexImage2D(GL_TEXTURE_2D, 0, (GLint)internal, (GLsizei)ctx->width, (GLsizei)ctx->height, 0, fmt, GL_UNSIGNED_BYTE, NULL);
    }

    ctx->u_loc_tex_y = glGetUniformLocation(ctx->gl_prog, "u_tex_y");
    ctx->u_loc_tex_uv = glGetUniformLocation(ctx->gl_prog, "u_tex_uv");
    ctx->u_loc_resolution = glGetUniformLocation(ctx->gl_prog, "u_resolution");
    ctx->u_loc_fmt_type = glGetUniformLocation(ctx->gl_prog, "u_fmt_type");
    ctx->u_loc_is_hdr = glGetUniformLocation(ctx->gl_prog, "u_is_hdr");
    ctx->u_loc_is_hlg = glGetUniformLocation(ctx->gl_prog, "u_is_hlg");
    ctx->u_loc_is_full_range = glGetUniformLocation(ctx->gl_prog, "u_is_full_range");
    ctx->u_loc_exposure = glGetUniformLocation(ctx->gl_prog, "u_exposure");
    ctx->u_loc_tonemap_mode = glGetUniformLocation(ctx->gl_prog, "u_tonemap_mode");

    ctx->gl_ready = true;
    printf("[*] Zero-Latency GPU HDR Pipeline active (HDR Passthrough & ACES Tone-Mapping ready)\n");
    return true;
}

bool display_gl_create_window_and_renderer(uint32_t init_w, uint32_t init_h,
                                           bool start_fullscreen, bool enable_vsync,
                                           SDL_Window **window_out,
                                           SDL_Renderer **renderer_out)
{
    SDL_SetHint(SDL_HINT_APP_NAME, "EverLive");
    if (g_embed_wid > 0) {
        setenv("SDL_VIDEODRIVER", "x11", 1);
    }
    if (SDL_Init(SDL_INIT_VIDEO) < 0) {
        fprintf(stderr, "[Error] SDL_Init failed: %s\n", SDL_GetError());
        return false;
    }

    /* Hints for lowest latency on Wayland & X11 */
    SDL_SetHint(SDL_HINT_RENDER_VSYNC, enable_vsync ? "1" : "0");
    SDL_SetHint(SDL_HINT_RENDER_DRIVER, "opengl");
    SDL_SetHint(SDL_HINT_RENDER_BATCHING, "1");
    SDL_SetHint("SDL_VIDEO_WAYLAND_TEARING", enable_vsync ? "0" : "1");
    SDL_SetHint("SDL_VIDEO_WAYLAND_ALLOW_DATACONTROL", "1");
    if (start_fullscreen) {
        SDL_SetHint(SDL_HINT_VIDEO_X11_NET_WM_BYPASS_COMPOSITOR, "1");
    } else {
        SDL_SetHint(SDL_HINT_VIDEO_X11_NET_WM_BYPASS_COMPOSITOR, "0");
    }
    SDL_SetHint(SDL_HINT_RENDER_SCALE_QUALITY, "0");
    SDL_SetHint("SDL_X11_WM_CLASS", "EverLive");
    SDL_SetHint("SDL_VIDEO_WAYLAND_WM_CLASS", "EverLive");

    SDL_Window *window = NULL;
    if (g_embed_wid > 0) {
        window = SDL_CreateWindowFrom((void *)g_embed_wid);
    } else {
        int win_w = (int)init_w;
        int win_h = (init_w == 3840 && init_h == 1080) ? 2160 : (int)init_h;
        if (init_w == 1440 && (init_h == 480 || init_h == 576)) {
            win_w = 720;
        } else if (init_w == 2880 && init_h == 240) {
            win_w = 640;
            win_h = 480;
        } else if (init_w == 1440 && init_h == 240) {
            win_w = 640;
            win_h = 480;
        } else if (init_w == 1920 && init_h == 240) {
            win_w = 640;
            win_h = 480;
        }
        Uint32 win_flags = SDL_WINDOW_SHOWN | SDL_WINDOW_RESIZABLE | SDL_WINDOW_ALLOW_HIGHDPI | SDL_WINDOW_OPENGL;
        if (start_fullscreen) {
            win_flags |= SDL_WINDOW_FULLSCREEN_DESKTOP;
            g_fullscreen = true;
        }

        /* In multi-monitor setups, select matching display */
        int target_display = 0;
        int num_displays = SDL_GetNumVideoDisplays();
        for (int d = 0; d < num_displays; d++) {
            SDL_DisplayMode dm;
            if (SDL_GetCurrentDisplayMode(d, &dm) == 0) {
                if ((uint32_t)dm.w == init_w && (uint32_t)dm.h == init_h) {
                    target_display = d;
                    break;
                }
            }
        }

        /* In windowed mode, ensure window fits inside display without overflowing */
        if (!start_fullscreen) {
            SDL_Rect bounds;
            if (SDL_GetDisplayBounds(target_display, &bounds) == 0) {
                int max_w = bounds.w * 85 / 100;
                int max_h = bounds.h * 85 / 100;
                if (win_w > max_w || win_h > max_h) {
                    float aspect = (float)win_w / (float)win_h;
                    if ((float)max_w / aspect <= (float)max_h) {
                        win_w = max_w;
                        win_h = (int)((float)max_w / aspect);
                    } else {
                        win_h = max_h;
                        win_w = (int)((float)max_h * aspect);
                    }
                }
            }
        }

        window = SDL_CreateWindow(
            "EverLive - Console Gaming Screen [INTERN TEST - EXPERIMENTAL]",
            SDL_WINDOWPOS_CENTERED_DISPLAY(target_display), SDL_WINDOWPOS_CENTERED_DISPLAY(target_display),
            win_w, win_h,
            win_flags
        );
        if (window) {
            char exe_dir[512] = "";
            ssize_t len = readlink("/proc/self/exe", exe_dir, sizeof(exe_dir) - 1);
            if (len > 0) {
                exe_dir[len] = '\0';
                char *slash = strrchr(exe_dir, '/');
                if (slash) *slash = '\0';
            }
            char icon_path[600];
            snprintf(icon_path, sizeof(icon_path), "%s/everlive.bmp", exe_dir);
            SDL_Surface *icon = SDL_LoadBMP(icon_path);
            if (!icon) {
                icon = SDL_LoadBMP("tools/everlive/everlive.bmp");
            }
            if (icon) {
                SDL_SetWindowIcon(window, icon);
                SDL_FreeSurface(icon);
            }

            /* Explicitly set X11 WM_CLASS to 'EverLive' to match everlive.desktop in Dock and App Switcher */
            SDL_SysWMinfo wmInfo;
            SDL_VERSION(&wmInfo.version);
            if (SDL_GetWindowWMInfo(window, &wmInfo) && wmInfo.subsystem == SDL_SYSWM_X11) {
                XClassHint hint;
                hint.res_name = (char *)"everlive";
                hint.res_class = (char *)"EverLive";
                XSetClassHint(wmInfo.info.x11.display, wmInfo.info.x11.window, &hint);
            }
        }
        if (start_fullscreen && window) {
            update_fullscreen(window, true);
        }
    }
    if (!window) {
        fprintf(stderr, "[Error] Window creation failed: %s\n", SDL_GetError());
        SDL_Quit();
        return false;
    }

    Uint32 rflags = SDL_RENDERER_ACCELERATED;
    if (enable_vsync) {
        rflags |= SDL_RENDERER_PRESENTVSYNC;
    }
    SDL_Renderer *renderer = SDL_CreateRenderer(window, -1, rflags);
    if (!renderer) {
        fprintf(stderr, "[Error] SDL_CreateRenderer failed: %s\n", SDL_GetError());
        SDL_DestroyWindow(window);
        SDL_Quit();
        return false;
    }

    /* Set swap interval: 1 if VSync is enabled, or 0 (unthrottled) for lowest input lag */
    SDL_GL_SetSwapInterval(enable_vsync ? 1 : 0);

    SDL_SetRenderDrawColor(renderer, 13, 17, 23, 255);
    SDL_RenderClear(renderer);
    SDL_RenderPresent(renderer);
    if (g_embed_wid == 0) {
        SDL_RaiseWindow(window);
    }

    *window_out = window;
    *renderer_out = renderer;
    return true;
}

void display_gl_sync_embedded_geom(SDL_Window *window, SDL_Renderer *renderer)
{
    if (RELAXED_LOAD(g_need_geom_check) <= 0)
        return;

    atomic_fetch_sub_explicit(&g_need_geom_check, 1, memory_order_relaxed);
    if (g_embed_wid > 0) {
        Display *x_dpy = XOpenDisplay(NULL);
        if (x_dpy) {
            Window root;
            int rx = 0, ry = 0;
            unsigned int gw = 0, gh = 0, b = 0, d = 0;
            if (XGetGeometry(x_dpy, (Window)g_embed_wid, &root, &rx, &ry, &gw, &gh, &b, &d) && gw > 0 && gh > 0) {
                int win_w = 0, win_h = 0;
                SDL_GetWindowSize(window, &win_w, &win_h);
                if ((int)gw != win_w || (int)gh != win_h) {
                    SDL_SetWindowSize(window, (int)gw, (int)gh);
                    SDL_RenderSetViewport(renderer, NULL);
                }
            }
            XCloseDisplay(x_dpy);
        }
    }
}

bool display_gl_upload_frame(struct stream_ctx *ctx, const struct v4l2_buffer *buf)
{
    bool upload_ok = true;
    GLenum gl_upload_error = GL_NO_ERROR;

    if (ctx->gl_ready) {
        /* Drop any stale error from earlier drawing before validating upload. */
        (void)glGetError();
        glPixelStorei(GL_UNPACK_ALIGNMENT, 4);

        if (ctx->pixelformat == V4L2_PIX_FMT_YUYV) {
            glBindTexture(GL_TEXTURE_2D, ctx->gl_tex_y);
            glPixelStorei(GL_UNPACK_ROW_LENGTH, (int)(ctx->bytesperline / 4));
            glTexSubImage2D(GL_TEXTURE_2D, 0, 0, 0, (int)(ctx->width / 2), (int)ctx->height,
                            GL_RGBA, GL_UNSIGNED_BYTE, ctx->buffers[buf->index].start);
            glPixelStorei(GL_UNPACK_ROW_LENGTH, 0);
        } else if (ctx->pixelformat == V4L2_PIX_FMT_NV12) {
            const uint8_t *pixels = (const uint8_t *)ctx->buffers[buf->index].start;
            glBindTexture(GL_TEXTURE_2D, ctx->gl_tex_y);
            glPixelStorei(GL_UNPACK_ROW_LENGTH, (int)ctx->bytesperline);
            glTexSubImage2D(GL_TEXTURE_2D, 0, 0, 0, (int)ctx->width, (int)ctx->height,
                            GL_RED, GL_UNSIGNED_BYTE, pixels);
            glBindTexture(GL_TEXTURE_2D, ctx->gl_tex_uv);
            glPixelStorei(GL_UNPACK_ROW_LENGTH, (int)(ctx->bytesperline / 2));
            glTexSubImage2D(GL_TEXTURE_2D, 0, 0, 0, (int)(ctx->width / 2), (int)(ctx->height / 2),
                            GL_RG, GL_UNSIGNED_BYTE, pixels + (size_t)ctx->bytesperline * ctx->height);
            glPixelStorei(GL_UNPACK_ROW_LENGTH, 0);
        } else if (ctx->pixelformat == V4L2_PIX_FMT_BGR24) {
            glBindTexture(GL_TEXTURE_2D, ctx->gl_tex_y);
            glPixelStorei(GL_UNPACK_ALIGNMENT, 1);
            glPixelStorei(GL_UNPACK_ROW_LENGTH, (int)(ctx->bytesperline / 3));
            glTexSubImage2D(GL_TEXTURE_2D, 0, 0, 0, (int)ctx->width, (int)ctx->height,
                            GL_BGR, GL_UNSIGNED_BYTE, ctx->buffers[buf->index].start);
            glPixelStorei(GL_UNPACK_ROW_LENGTH, 0);
            glPixelStorei(GL_UNPACK_ALIGNMENT, 4);
        } else if (ctx->pixelformat == V4L2_PIX_FMT_RGB32) {
            glBindTexture(GL_TEXTURE_2D, ctx->gl_tex_y);
            glPixelStorei(GL_UNPACK_ROW_LENGTH, (int)(ctx->bytesperline / 4));
            glTexSubImage2D(GL_TEXTURE_2D, 0, 0, 0, (int)ctx->width, (int)ctx->height,
                            GL_BGRA, GL_UNSIGNED_BYTE, ctx->buffers[buf->index].start);
            glPixelStorei(GL_UNPACK_ROW_LENGTH, 0);
        }

        gl_upload_error = glGetError();
        if (gl_upload_error != GL_NO_ERROR)
            upload_ok = false;
    } else {
        if (ctx->sdl_format == SDL_PIXELFORMAT_NV12) {
            const Uint8 *pixels = (const Uint8 *)ctx->buffers[buf->index].start;
            if (SDL_UpdateNVTexture(ctx->texture, NULL,
                                    pixels, (int)ctx->bytesperline,
                                    pixels + (size_t)ctx->bytesperline * ctx->height,
                                    (int)ctx->bytesperline) < 0)
                upload_ok = false;
        } else {
            if (SDL_UpdateTexture(ctx->texture, NULL, ctx->buffers[buf->index].start,
                                  (int)ctx->bytesperline) < 0)
                upload_ok = false;
        }
    }

    if (!upload_ok) {
        if (ctx->gl_ready)
            fprintf(stderr, "[*] GPU texture upload failed (GL error 0x%04x), resetting stream...\n",
                    gl_upload_error);
        else
            fprintf(stderr, "[*] SDL texture upload failed (%s), resetting stream...\n",
                    SDL_GetError());
    }
    return upload_ok;
}

void display_gl_render_frame(struct stream_ctx *ctx, SDL_Renderer *renderer,
                             int cur_w, int cur_h, bool *active_hdr_out)
{
    /* Aspect-ratio preserving letterboxed scaling */
    SDL_Rect dest_rect;
    if (ctx->width > 0 && ctx->height > 0 && cur_w > 0 && cur_h > 0) {
        /* 3840x1080 is an anamorphic half-vertical 4K120 signal (e.g. RetroTINK 4K Pro)
         * that requires 2x vertical stretching to restore the intended 16:9 aspect ratio.
         * 1440x480 / 1440x576 are 2x pixel-repeated SD signals (CEA-861 VIC 6/21)
         * 2880x240 is 4x/8x pixel-repeated 240p (RetroTINK 4K).
         * 720x400 / 640x400 are classic DOS VGA modes displayed on 4:3 CRT monitors.
         * These require 4:3 aspect ratio display (effective width = 720 or 320 or 533). */
        int eff_w = ctx->width;
        int eff_h = ctx->height;
        if (ctx->width == 3840 && ctx->height == 1080) {
            eff_h = ctx->height * 2;
        } else if (ctx->width == 1440 && (ctx->height == 480 || ctx->height == 576)) {
            eff_w = 720;
        } else if (ctx->width == 2880 && ctx->height == 240) {
            eff_w = 320;
        } else if (ctx->width == 1440 && ctx->height == 240) {
            eff_w = 320;
        } else if (ctx->width == 1920 && ctx->height == 240) {
            eff_w = 320;
        } else if ((ctx->width == 720 || ctx->width == 640) && ctx->height == 400) {
            eff_w = (ctx->height * 4) / 3;
        }
        double scale_w = (double)cur_w / (double)eff_w;
        double scale_h = (double)cur_h / (double)eff_h;
        double scale = (scale_w < scale_h) ? scale_w : scale_h;
        dest_rect.w = (int)(eff_w * scale);
        dest_rect.h = (int)(eff_h * scale);
        dest_rect.x = (cur_w - dest_rect.w) / 2;
        dest_rect.y = (cur_h - dest_rect.h) / 2;
    } else {
        dest_rect.x = 0;
        dest_rect.y = 0;
        dest_rect.w = cur_w;
        dest_rect.h = cur_h;
    }

    static int last_dest_w = 0, last_dest_h = 0;
    if (dest_rect.w != last_dest_w || dest_rect.h != last_dest_h) {
        glClearColor(0.0f, 0.0f, 0.0f, 1.0f);
        glClear(GL_COLOR_BUFFER_BIT);
        last_dest_w = dest_rect.w;
        last_dest_h = dest_rect.h;
    }

    bool active_hdr = (g_hdr_mode == 1) || (g_hdr_mode == 0 && ctx->is_hdr);
    *active_hdr_out = active_hdr;

    if (ctx->gl_ready) {
        GLint prev_prog = 0;
        GLint prev_array_buf = 0;
        glGetIntegerv(GL_CURRENT_PROGRAM, &prev_prog);
        glGetIntegerv(GL_ARRAY_BUFFER_BINDING, &prev_array_buf);

        glDisable(GL_DEPTH_TEST);
        glDisable(GL_CULL_FACE);
        glDisable(GL_BLEND);

        glUseProgram(ctx->gl_prog);

        int gl_y = cur_h - (dest_rect.y + dest_rect.h);
        glViewport(dest_rect.x, gl_y, dest_rect.w, dest_rect.h);

        glActiveTexture(GL_TEXTURE0);
        glBindTexture(GL_TEXTURE_2D, ctx->gl_tex_y);
        glUniform1i(ctx->u_loc_tex_y, 0);

        if (ctx->pixelformat == V4L2_PIX_FMT_NV12) {
            glActiveTexture(GL_TEXTURE1);
            glBindTexture(GL_TEXTURE_2D, ctx->gl_tex_uv);
            glUniform1i(ctx->u_loc_tex_uv, 1);
        }

        glUniform2f(ctx->u_loc_resolution, (float)ctx->width, (float)ctx->height);
        glUniform1i(ctx->u_loc_is_hdr, active_hdr ? 1 : 0);
        glUniform1i(ctx->u_loc_is_hlg, (active_hdr && ctx->is_hlg) ? 1 : 0);
        glUniform1i(ctx->u_loc_is_full_range, ctx->is_full_range ? 1 : 0);
        glUniform1f(ctx->u_loc_exposure, g_hdr_exposure);
        glUniform1i(ctx->u_loc_tonemap_mode, (g_hdr_mode == 1) ? 1 : 0);

        int fmt_type = 0;
        if (ctx->pixelformat == V4L2_PIX_FMT_NV12) fmt_type = 1;
        else if (ctx->pixelformat == V4L2_PIX_FMT_BGR24 || ctx->pixelformat == V4L2_PIX_FMT_RGB32) fmt_type = 2;
        glUniform1i(ctx->u_loc_fmt_type, fmt_type);

        static const float quad_verts[] = {
            -1.0f, -1.0f,  0.0f, 1.0f,
             1.0f, -1.0f,  1.0f, 1.0f,
            -1.0f,  1.0f,  0.0f, 0.0f,
             1.0f,  1.0f,  1.0f, 0.0f,
        };

        glBindBuffer(GL_ARRAY_BUFFER, 0);
        glEnableVertexAttribArray(0);
        glEnableVertexAttribArray(1);
        glVertexAttribPointer(0, 2, GL_FLOAT, GL_FALSE, 4 * sizeof(float), &quad_verts[0]);
        glVertexAttribPointer(1, 2, GL_FLOAT, GL_FALSE, 4 * sizeof(float), &quad_verts[2]);

        glDrawArrays(GL_TRIANGLE_STRIP, 0, 4);

        glDisableVertexAttribArray(0);
        glDisableVertexAttribArray(1);

        // Restore state for SDL2 2D HUD rendering
        glBindBuffer(GL_ARRAY_BUFFER, prev_array_buf);
        glUseProgram(prev_prog);
        glViewport(0, 0, cur_w, cur_h);
    } else {
        SDL_RenderCopy(renderer, ctx->texture, NULL, &dest_rect);
    }
}

void display_gl_render_standby(SDL_Window *window, SDL_Renderer *renderer,
                               int cur_w, int cur_h, int hud_x, int hud_y,
                               int hud_w, int hud_h, SDL_Rect slider_rect,
                               uint32_t now_ticks, uint32_t *last_title_time)
{
    SDL_SetRenderDrawColor(renderer, 13, 17, 23, 255);
    SDL_RenderClear(renderer);

    int card_w = 560;
    int card_h = 180;
    int card_x = (cur_w - card_w) / 2;
    int card_y = (cur_h - card_h) / 2 - 20;
    int center_x = card_x + card_w / 2;

    SDL_Rect card_rect = { card_x, card_y, card_w, card_h };
    SDL_SetRenderDrawBlendMode(renderer, SDL_BLENDMODE_BLEND);
    /* Card body: sleek dark studio background */
    SDL_SetRenderDrawColor(renderer, 18, 22, 32, 245);
    SDL_RenderFillRect(renderer, &card_rect);
    /* Card outline: subtle dark slate border */
    SDL_SetRenderDrawColor(renderer, 35, 45, 65, 255);
    SDL_RenderDrawRect(renderer, &card_rect);

    /* Top accent line (2px royal blue) */
    SDL_Rect top_accent = { card_x + 1, card_y + 1, card_w - 2, 2 };
    SDL_SetRenderDrawColor(renderer, 59, 130, 246, 200);
    SDL_RenderFillRect(renderer, &top_accent);

    /* Texts - automatically, perfectly centered */
    draw_string_centered(renderer, "EVERLIVE GAMING SCREEN", center_x, card_y + 26, 2, (SDL_Color){248, 250, 252, 255});
    draw_string_centered(renderer, "Waiting for HDMI signal...", center_x, card_y + 72, 1, (SDL_Color){234, 179, 8, 255});
    draw_string_centered(renderer, "Power on console or video source", center_x, card_y + 100, 1, (SDL_Color){148, 163, 184, 255});
    draw_string_centered(renderer, "[H] Re-Sync   *   [S] Streamer Mode   *   [Esc] Exit", center_x, card_y + 134, 1, (SDL_Color){96, 165, 250, 255});

    /* Draw HUD so volume and controls remain usable in standby */
    if (g_hud_visible && !g_streamer_mode) {
        SDL_Rect hud_bg = { hud_x, hud_y, hud_w, hud_h };
        SDL_SetRenderDrawColor(renderer, 15, 18, 26, 215);
        SDL_RenderFillRect(renderer, &hud_bg);
        SDL_SetRenderDrawColor(renderer, 50, 65, 95, 230);
        SDL_RenderDrawRect(renderer, &hud_bg);

        SDL_Rect btn_vol = { hud_x + 10, hud_y + 10, 48, 24 };
        bool muted = RELAXED_LOAD(g_muted);
        float volume = RELAXED_LOAD(g_volume);
        SDL_SetRenderDrawColor(renderer, muted ? 180 : 35, muted ? 40 : 45, muted ? 40 : 60, 200);
        SDL_RenderFillRect(renderer, &btn_vol);
        draw_string(renderer, muted ? "MUTE" : "VOL", hud_x + 14, hud_y + 14, 1, (SDL_Color){255, 255, 255, 255});

        SDL_SetRenderDrawColor(renderer, 35, 42, 56, 255);
        SDL_RenderFillRect(renderer, &slider_rect);
        int filled_w = (int)(slider_rect.w * (volume / 1.5f));
        if (filled_w > slider_rect.w) filled_w = slider_rect.w;
        if (filled_w > 0 && !muted) {
            SDL_Rect fill_rect = { slider_rect.x, slider_rect.y, filled_w, slider_rect.h };
            SDL_SetRenderDrawColor(renderer, 56, 139, 253, 255);
            SDL_RenderFillRect(renderer, &fill_rect);
        }
        int handle_x = slider_rect.x + filled_w - 4;
        if (handle_x < slider_rect.x) handle_x = slider_rect.x;
        if (handle_x > slider_rect.x + slider_rect.w - 6) handle_x = slider_rect.x + slider_rect.w - 6;
        SDL_Rect handle_rect = { handle_x, slider_rect.y - 3, 7, 16 };
        SDL_SetRenderDrawColor(renderer, 240, 246, 252, 255);
        SDL_RenderFillRect(renderer, &handle_rect);

        char vol_txt[16];
        if (muted) snprintf(vol_txt, sizeof(vol_txt), "OFF");
        else snprintf(vol_txt, sizeof(vol_txt), "%3d%%", (int)(volume * 100.0f));
        draw_string(renderer, vol_txt, hud_x + 202, hud_y + 18, 1, (SDL_Color){200, 215, 235, 255});

        draw_string(renderer, "STANDBY", hud_x + 260, hud_y + 18, 1, (SDL_Color){210, 153, 34, 255});

        SDL_Rect sep = { hud_x + 460, hud_y + 10, 1, 24 };
        SDL_SetRenderDrawColor(renderer, 50, 65, 95, 180);
        SDL_RenderFillRect(renderer, &sep);

        SDL_Rect btn_full = { hud_x + 534, hud_y + 10, 54, 24 };
        SDL_SetRenderDrawColor(renderer, 28, 35, 48, 200);
        SDL_RenderFillRect(renderer, &btn_full);
        draw_string(renderer, g_fullscreen ? "WNDW" : "FULL", hud_x + 539, hud_y + 18, 1, (SDL_Color){220, 230, 245, 255});

        if (g_embed_wid == 0) {
            SDL_Rect btn_exit = { hud_x + 596, hud_y + 10, 48, 24 };
            SDL_SetRenderDrawColor(renderer, 150, 30, 30, 200);
            SDL_RenderFillRect(renderer, &btn_exit);
            draw_string(renderer, "EXIT", hud_x + 603, hud_y + 18, 1, (SDL_Color){255, 255, 255, 255});
        }
    }

    if (now_ticks - *last_title_time >= 1000) {
        *last_title_time = now_ticks;
        if (g_embed_wid == 0) {
            char title[180];
            snprintf(title, sizeof(title), "EverLive - Waiting for HDMI signal... | Vol: %d%%",
                     RELAXED_LOAD(g_muted) ? 0 : (int)(RELAXED_LOAD(g_volume) * 100.0f));
            SDL_SetWindowTitle(window, title);
        }
    }

    SDL_RenderPresent(renderer);
    SDL_Delay(16);
}

void display_gl_render_overlays(const struct stream_ctx *ctx, SDL_Renderer *renderer,
                                int cur_w, int hud_x, int hud_y,
                                int hud_w, int hud_h, SDL_Rect slider_rect,
                                double live_fps, double lat_ms, uint32_t live_jitter,
                                bool active_hdr, uint32_t now_ticks)
{
    /* 1. Draw On-Screen Display HUD if active */
    if (g_hud_visible && !g_streamer_mode) {
        bool hud_muted = RELAXED_LOAD(g_muted);
        float hud_volume = RELAXED_LOAD(g_volume);
        bool hud_stats = RELAXED_LOAD(g_show_stats);

        SDL_SetRenderDrawBlendMode(renderer, SDL_BLENDMODE_BLEND);

        /* Main HUD Panel Bar */
        SDL_Rect hud_bg = { hud_x, hud_y, hud_w, hud_h };
        SDL_SetRenderDrawColor(renderer, 15, 18, 26, 215);
        SDL_RenderFillRect(renderer, &hud_bg);
        SDL_SetRenderDrawColor(renderer, 50, 65, 95, 230);
        SDL_RenderDrawRect(renderer, &hud_bg);

        /* Mute / Vol Button */
        SDL_Rect btn_vol = { hud_x + 10, hud_y + 10, 48, 24 };
        SDL_SetRenderDrawColor(renderer, hud_muted ? 180 : 35, hud_muted ? 40 : 45, hud_muted ? 40 : 60, 200);
        SDL_RenderFillRect(renderer, &btn_vol);
        draw_string(renderer, hud_muted ? "MUTE" : "VOL", hud_x + 14, hud_y + 14, 1, (SDL_Color){255, 255, 255, 255});

        /* Volume Slider Track */
        SDL_SetRenderDrawColor(renderer, 35, 42, 56, 255);
        SDL_RenderFillRect(renderer, &slider_rect);

        /* Volume Filled Bar */
        int filled_w = (int)(slider_rect.w * (hud_volume / 1.5f));
        if (filled_w > slider_rect.w) filled_w = slider_rect.w;
        if (filled_w > 0 && !hud_muted) {
            SDL_Rect fill_rect = { slider_rect.x, slider_rect.y, filled_w, slider_rect.h };
            SDL_SetRenderDrawColor(renderer, 56, 139, 253, 255);
            SDL_RenderFillRect(renderer, &fill_rect);
        }

        /* Volume Slider Handle */
        int handle_x = slider_rect.x + filled_w - 4;
        if (handle_x < slider_rect.x) handle_x = slider_rect.x;
        if (handle_x > slider_rect.x + slider_rect.w - 6) handle_x = slider_rect.x + slider_rect.w - 6;
        SDL_Rect handle_rect = { handle_x, slider_rect.y - 3, 7, 16 };
        SDL_SetRenderDrawColor(renderer, 240, 246, 252, 255);
        SDL_RenderFillRect(renderer, &handle_rect);

        /* Volume Text (Percentage) */
        char vol_txt[16];
        if (hud_muted)
            snprintf(vol_txt, sizeof(vol_txt), "OFF");
        else
            snprintf(vol_txt, sizeof(vol_txt), "%3d%%", (int)(hud_volume * 100.0f));
        draw_string(renderer, vol_txt, hud_x + 202, hud_y + 18, 1, (SDL_Color){200, 215, 235, 255});

        /* Signal Info Badge */
        char sig_txt[48];
        snprintf(sig_txt, sizeof(sig_txt), "%ux%u%c@%.2f %s", ctx->width, ctx->height, ctx->interlaced ? 'i' : 'p', live_fps > 0.0 ? live_fps : 60.0, get_chroma_desc(ctx->pixelformat));
        draw_string(renderer, sig_txt, hud_x + 250, hud_y + 18, 1, (SDL_Color){63, 185, 80, 255});

        /* Separator */
        SDL_Rect sep = { hud_x + 460, hud_y + 10, 1, 24 };
        SDL_SetRenderDrawColor(renderer, 50, 65, 95, 180);
        SDL_RenderFillRect(renderer, &sep);

        /* Stats Button */
        SDL_Rect btn_stats = { hud_x + 472, hud_y + 10, 54, 24 };
        SDL_SetRenderDrawColor(renderer, hud_stats ? 40 : 25, hud_stats ? 60 : 32, hud_stats ? 80 : 45, 200);
        SDL_RenderFillRect(renderer, &btn_stats);
        draw_string(renderer, "STATS", hud_x + 477, hud_y + 18, 1, (SDL_Color){220, 230, 245, 255});

        /* Fullscreen Button */
        SDL_Rect btn_full = { hud_x + 534, hud_y + 10, 54, 24 };
        SDL_SetRenderDrawColor(renderer, 28, 35, 48, 200);
        SDL_RenderFillRect(renderer, &btn_full);
        draw_string(renderer, g_fullscreen ? "WNDW" : "FULL", hud_x + 539, hud_y + 18, 1, (SDL_Color){220, 230, 245, 255});

        /* Exit Button (only in standalone window) */
        if (g_embed_wid == 0) {
            SDL_Rect btn_exit = { hud_x + 596, hud_y + 10, 48, 24 };
            SDL_SetRenderDrawColor(renderer, 150, 30, 30, 200);
            SDL_RenderFillRect(renderer, &btn_exit);
            draw_string(renderer, "EXIT", hud_x + 603, hud_y + 18, 1, (SDL_Color){255, 255, 255, 255});
        }
    }

    /* 2. Top-Right Stats HUD Overlay (if enabled) */
    if (RELAXED_LOAD(g_show_stats) && !g_streamer_mode) {
        SDL_SetRenderDrawBlendMode(renderer, SDL_BLENDMODE_BLEND);
        int box_w = 200;
        bool active_hdr_badge = active_hdr || ctx->is_hdr;
        int box_h = active_hdr_badge ? 95 : 75;
        int box_x = cur_w - box_w - 20;
        int box_y = 20;

        SDL_Rect stats_bg = { box_x, box_y, box_w, box_h };
        SDL_SetRenderDrawColor(renderer, 12, 15, 22, 200);
        SDL_RenderFillRect(renderer, &stats_bg);
        SDL_SetRenderDrawColor(renderer, 45, 55, 80, 220);
        SDL_RenderDrawRect(renderer, &stats_bg);

        char line1[32], line2[32], line3[32], line4[32];
        snprintf(line1, sizeof(line1), "FPS: %.2f (%.2fms)", live_fps > 0.0 ? live_fps : 60.0, live_fps > 0.0 ? (1000.0 / live_fps) : 16.67);
        snprintf(line2, sizeof(line2), "LAG: %.1f ms", lat_ms);
        snprintf(line3, sizeof(line3), "JITTER: %u/s", live_jitter);
        if (active_hdr) {
            if (g_hdr_mode == 1) {
                snprintf(line4, sizeof(line4), "HDR: %s (Passthrough)", ctx->is_hlg ? "HLG" : "PQ");
            } else {
                snprintf(line4, sizeof(line4), "HDR: %s (Tonemap)", ctx->is_hlg ? "HLG" : "PQ");
            }
        } else if (ctx->is_hdr) {
            snprintf(line4, sizeof(line4), "HDR: Off (SDR Bypass)");
        }

        draw_string(renderer, line1, box_x + 12, box_y + 12, 1, (SDL_Color){63, 185, 80, 255});
        draw_string(renderer, line2, box_x + 12, box_y + 32, 1, (SDL_Color){88, 166, 255, 255});
        draw_string(renderer, line3, box_x + 12, box_y + 52, 1, (live_jitter > 5) ? (SDL_Color){248, 81, 73, 255} : (SDL_Color){139, 148, 158, 255});
        if (active_hdr) {
            draw_string(renderer, line4, box_x + 12, box_y + 72, 1, (SDL_Color){255, 215, 0, 255});
        } else if (ctx->is_hdr) {
            draw_string(renderer, line4, box_x + 12, box_y + 72, 1, (SDL_Color){160, 175, 195, 255});
        }
    }

    /* 3. Center Toast (pops up on scroll/key volume changes or HDMI re-sync) */
    if (!g_streamer_mode && (now_ticks - g_volume_toast_time < 1200 || now_ticks - g_toast_time < 1200)) {
        SDL_SetRenderDrawBlendMode(renderer, SDL_BLENDMODE_BLEND);
        int tw = 220;
        int th = 40;
        int tx = (cur_w - tw) / 2;
        int ty = 40;

        SDL_Rect t_rect = { tx, ty, tw, th };
        SDL_SetRenderDrawColor(renderer, 15, 18, 26, 230);
        SDL_RenderFillRect(renderer, &t_rect);
        SDL_SetRenderDrawColor(renderer, 56, 139, 253, 240);
        SDL_RenderDrawRect(renderer, &t_rect);

        char toast_msg[64];
        if (now_ticks - g_toast_time < 1200 && g_toast_custom[0]) {
            snprintf(toast_msg, sizeof(toast_msg), "%s", g_toast_custom);
        } else if (RELAXED_LOAD(g_muted)) {
            snprintf(toast_msg, sizeof(toast_msg), "AUDIO: MUTED");
        } else {
            snprintf(toast_msg, sizeof(toast_msg), "VOLUME: %3d%%", (int)(RELAXED_LOAD(g_volume) * 100.0f));
        }

        draw_string(renderer, toast_msg, tx + 20, ty + 16, 1, (SDL_Color){240, 246, 252, 255});
    }
}
