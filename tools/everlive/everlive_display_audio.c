// SPDX-License-Identifier: GPL-2.0-only
/*
 * everlive_display_audio.c - PipeWire / ALSA audio pipeline and supervisor thread
 */

#include "everlive_display_internal.h"

#include <fcntl.h>
#include <signal.h>
#include <spawn.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/wait.h>
#include <unistd.h>

#define AUDIO_CMD_TIMEOUT_MS 2000
#define AUDIO_PROBE_TIMEOUT_MS 3000
#define AUDIO_BACKOFF_MIN_MS 500
#define AUDIO_BACKOFF_MAX_MS 5000

static pid_t g_audio_pid = 0;   /* loopback, or arecord in the ALSA fallback */
static pid_t g_audio_pid2 = 0;  /* pw-play in the ALSA fallback */
_Atomic int g_audio_resync_needed = 0;

/* Validated --pw-node override (node name or numeric object id). */
char g_pw_override_name[AUDIO_NODE_NAME_MAX];
uint32_t g_pw_override_id = 0;
bool g_pw_override_is_id = false;

static bool audio_debug_enabled(void)
{
    return getenv("EVERLIVE_AUDIO_DEBUG") != NULL;
}

static int64_t audio_now_ms(void)
{
    struct timespec ts;

    clock_gettime(CLOCK_MONOTONIC, &ts);
    return (int64_t)ts.tv_sec * 1000 + ts.tv_nsec / 1000000;
}

/* Reaps @pid without blocking longer than @timeout_ms. */
static bool audio_reap(pid_t pid, int timeout_ms, int *status_out, bool *timed_out)
{
    int64_t deadline = audio_now_ms() + timeout_ms;
    int status = 0;
    pid_t r;

    for (;;) {
        r = waitpid(pid, &status, WNOHANG);
        if (r == pid) {
            if (status_out) *status_out = status;
            if (timed_out) *timed_out = false;
            return true;
        }
        if (r < 0 && errno != EINTR) {
            if (status_out) *status_out = 0;
            if (timed_out) *timed_out = false;
            return false;
        }
        if (audio_now_ms() >= deadline)
            break;
        usleep(5000);
    }

    kill(pid, SIGTERM);
    for (int i = 0; i < 10; i++) {
        usleep(20000);
        r = waitpid(pid, &status, WNOHANG);
        if (r == pid) {
            if (status_out) *status_out = status;
            if (timed_out) *timed_out = true;
            return true;
        }
    }

    kill(pid, SIGKILL);
    while (waitpid(pid, &status, 0) < 0 && errno == EINTR) {
    }
    if (status_out) *status_out = status;
    if (timed_out) *timed_out = true;
    return true;
}

/* Spawns an argv array (no shell).  stdin_fd/stdout_fd may be -1 to inherit.
 * When @silence is set, streams that are not redirected go to /dev/null. */
static int audio_spawn(char *const argv[], int stdin_fd, int stdout_fd,
                       bool silence, bool new_group, pid_t *pid_out)
{
    posix_spawn_file_actions_t actions;
    posix_spawnattr_t attr;
    posix_spawnattr_t *attrp = NULL;
    pid_t pid = 0;
    int rc;

    posix_spawn_file_actions_init(&actions);

    if (stdin_fd >= 0)
        posix_spawn_file_actions_adddup2(&actions, stdin_fd, STDIN_FILENO);
    if (stdout_fd >= 0)
        posix_spawn_file_actions_adddup2(&actions, stdout_fd, STDOUT_FILENO);

    if (silence) {
        if (stdout_fd < 0)
            posix_spawn_file_actions_addopen(&actions, STDOUT_FILENO,
                                             "/dev/null", O_WRONLY, 0);
        if (!audio_debug_enabled())
            posix_spawn_file_actions_addopen(&actions, STDERR_FILENO,
                                             "/dev/null", O_WRONLY, 0);
    }

    if (new_group) {
        posix_spawnattr_init(&attr);
        posix_spawnattr_setflags(&attr, POSIX_SPAWN_SETPGROUP);
        posix_spawnattr_setpgroup(&attr, 0);
        attrp = &attr;
    }

    rc = posix_spawnp(&pid, argv[0], &actions, attrp, argv, environ);

    if (new_group)
        posix_spawnattr_destroy(&attr);
    posix_spawn_file_actions_destroy(&actions);

    if (rc != 0)
        return rc;

    *pid_out = pid;
    return 0;
}

/* Runs argv and captures stdout through a pipe.
 * Returns 0 on exit code 0, a positive exit code on tool failure, -1 on spawn
 * error, -2 on timeout and -3 when the output cap is exceeded. */
static int audio_capture(char *const argv[], char **out, size_t *out_len,
                         size_t max_out, int timeout_ms, const char *label)
{
    posix_spawn_file_actions_t actions;
    int fds[2];
    pid_t pid = 0;
    char *buf;
    size_t used = 0;
    bool child_done = false;
    bool eof = false;
    bool overflow = false;
    bool timed_out = false;
    int child_status = 0;
    int rc;
    int64_t deadline;

    if (!out || !out_len || max_out == 0)
        return -1;

    *out = NULL;
    *out_len = 0;

    buf = malloc(max_out + 1);
    if (!buf)
        return -1;

    if (pipe(fds) < 0) {
        free(buf);
        return -1;
    }
    fcntl(fds[0], F_SETFD, FD_CLOEXEC);
    fcntl(fds[1], F_SETFD, FD_CLOEXEC);

    posix_spawn_file_actions_init(&actions);
    posix_spawn_file_actions_adddup2(&actions, fds[1], STDOUT_FILENO);
    posix_spawn_file_actions_addclose(&actions, fds[0]);
    posix_spawn_file_actions_addclose(&actions, fds[1]);
    if (!audio_debug_enabled())
        posix_spawn_file_actions_addopen(&actions, STDERR_FILENO,
                                         "/dev/null", O_WRONLY, 0);
    rc = posix_spawnp(&pid, argv[0], &actions, NULL, argv, environ);
    posix_spawn_file_actions_destroy(&actions);

    close(fds[1]);
    if (rc != 0) {
        close(fds[0]);
        free(buf);
        if (label)
            fprintf(stderr, "[Audio] Failed to start %s: %s\n",
                    label, strerror(rc));
        return -1;
    }

    fcntl(fds[0], F_SETFL, fcntl(fds[0], F_GETFL, 0) | O_NONBLOCK);
    deadline = audio_now_ms() + timeout_ms;

    while (!(eof && child_done)) {
        for (;;) {
            char tmp[8192];
            ssize_t n = read(fds[0], tmp, sizeof(tmp));

            if (n > 0) {
                size_t copy = (size_t)n;

                if (copy > max_out - used) {
                    copy = max_out - used;
                    overflow = true;
                }
                if (copy > 0) {
                    memcpy(buf + used, tmp, copy);
                    used += copy;
                }
                continue;
            }
            if (n == 0) {
                eof = true;
                break;
            }
            if (errno == EINTR)
                continue;
            break; /* EAGAIN */
        }

        if (!child_done) {
            int status;
            pid_t r = waitpid(pid, &status, WNOHANG);

            if (r == pid) {
                child_done = true;
                child_status = status;
            } else if (r < 0 && errno != EINTR) {
                child_done = true;
            }
        }

        if (eof && child_done)
            break;
        if (audio_now_ms() >= deadline) {
            timed_out = true;
            break;
        }
        usleep(5000);
    }

    close(fds[0]);

    if (!child_done || timed_out) {
        bool killed_timeout = false;

        audio_reap(pid, 200, &child_status, &killed_timeout);
        timed_out = true;
    }

    buf[used] = '\0';

    if (timed_out) {
        if (label)
            fprintf(stderr, "[Audio] %s timed out (%d ms)\n", label, timeout_ms);
        free(buf);
        return -2;
    }
    if (overflow) {
        if (label)
            fprintf(stderr, "[Audio] %s output exceeded %zu bytes\n", label, max_out);
        free(buf);
        return -3;
    }
    if (!WIFEXITED(child_status)) {
        if (label)
            fprintf(stderr, "[Audio] %s terminated abnormally\n", label);
        free(buf);
        return -1;
    }

    rc = WEXITSTATUS(child_status);
    if (rc != 0) {
        if (label)
            fprintf(stderr, "[Audio] %s failed (status %d)\n", label, rc);
        free(buf);
        return rc;
    }

    *out = buf;
    *out_len = used;
    return 0;
}

/* Runs argv, discards output and returns its exit code (-1 spawn error). */
static int audio_run(char *const argv[], int timeout_ms, const char *label)
{
    pid_t pid = 0;
    int status = 0;
    bool timed_out = false;
    int rc = audio_spawn(argv, -1, -1, true, false, &pid);

    if (rc != 0) {
        if (audio_debug_enabled())
            fprintf(stderr, "[Audio] Failed to start %s: %s\n",
                    label, strerror(rc));
        return -1;
    }

    if (!audio_reap(pid, timeout_ms, &status, &timed_out))
        return -1;
    if (timed_out) {
        if (label && audio_debug_enabled())
            fprintf(stderr, "[Audio] %s timed out (%d ms)\n", label, timeout_ms);
        return -2;
    }
    if (!WIFEXITED(status))
        return -1;

    return WEXITSTATUS(status);
}

static void stop_audio_pipeline(void)
{
    pid_t leader = g_audio_pid;
    pid_t second = g_audio_pid2;

    g_audio_pid = 0;
    g_audio_pid2 = 0;

    if (leader <= 0 && second <= 0)
        return;

    if (leader > 0) {
        kill(-leader, SIGTERM);
        kill(leader, SIGTERM);
    }
    if (second > 0)
        kill(second, SIGTERM);

    /* audio_reap() escalates to SIGKILL itself. */
    if (leader > 0)
        audio_reap(leader, 200, NULL, NULL);
    if (second > 0)
        audio_reap(second, 200, NULL, NULL);
}

/* Reads the PipeWire graph with `pw-dump Node` and parses it natively.
 * When a numeric --pw-node override is active, resolves it to a node.name. */
static bool audio_probe_fetch(struct audio_graph *graph,
                              char *override_name, size_t override_sz,
                              bool *have_override, bool quiet)
{
    char *json = NULL;
    size_t json_len = 0;
    char *argv[] = { (char *)"pw-dump", (char *)"Node", NULL };
    int rc;

    memset(graph, 0, sizeof(*graph));
    if (have_override)
        *have_override = false;

    rc = audio_capture(argv, &json, &json_len, AUDIO_PROBE_MAX_JSON,
                       AUDIO_PROBE_TIMEOUT_MS, quiet ? NULL : "pw-dump");
    if (rc != 0)
        return false;

    if (!audio_probe_graph(json, json_len, graph)) {
        free(json);
        return false;
    }

    if (g_pw_override_is_id && override_name && override_sz > 0) {
        if (audio_graph_find_name_by_id(json, json_len, g_pw_override_id,
                                        override_name, override_sz)) {
            if (have_override)
                *have_override = true;
        } else {
            fprintf(stderr, "[Audio] --pw-node ID %u not found, using auto-detection\n",
                    g_pw_override_id);
        }
    }

    free(json);
    return true;
}

static const char *audio_loop_bin(void)
{
    static char local_bin[600];
    char exe_path[512];
    ssize_t len = readlink("/proc/self/exe", exe_path, sizeof(exe_path) - 1);

    if (access("/usr/local/bin/everlive-audio", X_OK) == 0)
        return "/usr/local/bin/everlive-audio";

    if (len > 0) {
        char *slash;

        exe_path[len] = '\0';
        slash = strrchr(exe_path, '/');
        if (slash)
            *slash = '\0';
        snprintf(local_bin, sizeof(local_bin), "%s/everlive-audio", exe_path);
        if (access(local_bin, X_OK) == 0)
            return local_bin;
    }

    return "pw-loopback";
}

static bool start_audio_pipeline(const char *adev, const char *target_node)
{
    if (g_audio_pid > 0 || g_audio_pid2 > 0)
        return true;

    if (target_node && target_node[0] != '\0') {
        const char *loop_bin = audio_loop_bin();
        char input_props[1024];
        char output_props[1200];
        char *argv[14];
        pid_t pid = 0;
        int rc;

        printf("[Audio] Starting PipeWire audio pipeline...\n");
        printf("[Audio] Note: set console audio to 2-channel Linear PCM (stereo) to avoid dropouts/crackling.\n");

        snprintf(input_props, sizeof(input_props),
                 "{ target.object = \"%s\" resample.disable = false application.name = \"EverLive\" application.icon-name = \"everlive\" application.id = \"everlive\" }",
                 target_node);
        snprintf(output_props, sizeof(output_props),
                 "{ node.virtual = false resample.disable = false resample.quality = 4 application.name = \"EverLive\" application.icon-name = \"everlive\" application.id = \"everlive\" application.process.id = %d application.process.binary = \"everlive_display\" node.name = \"EverLive\" node.description = \"EverLive Game Audio\" media.name = \"EverLive\" media.role = \"Game\" }",
                 (int)getpid());

        argv[0] = (char *)loop_bin;
        argv[1] = (char *)"-n";
        argv[2] = (char *)"EverLive";
        argv[3] = (char *)"-g";
        argv[4] = (char *)"EverLive";
        argv[5] = (char *)"-C";
        argv[6] = (char *)target_node;
        argv[7] = (char *)"-i";
        argv[8] = input_props;
        argv[9] = (char *)"-l";
        argv[10] = (char *)"60";
        argv[11] = (char *)"-o";
        argv[12] = output_props;
        argv[13] = NULL;

        rc = audio_spawn(argv, -1, -1, true, true, &pid);
        if (rc != 0) {
            fprintf(stderr, "[Audio] Failed to start %s: %s\n",
                    loop_bin, strerror(rc));
            return false;
        }

        g_audio_pid = pid;
        return true;
    }

    /* ALSA fallback: arecord | pw-play, both explicit argv (no shell). */
    {
        char plug_dev[300];
        const char *dev = adev ? adev : "default";
        char play_props[1024];
        int fds[2];
        pid_t arec = 0;
        pid_t play = 0;
        int rc;

        if (strncmp(dev, "hw:", 3) == 0) {
            snprintf(plug_dev, sizeof(plug_dev), "plughw:%s", dev + 3);
            dev = plug_dev;
        }

        snprintf(play_props, sizeof(play_props),
                 "{ node.virtual = false application.name = \"EverLive\" application.icon-name = \"everlive\" application.id = \"everlive\" application.process.id = %d application.process.binary = \"everlive_display\" node.name = \"EverLive\" node.description = \"EverLive Game Audio\" media.name = \"EverLive\" media.role = \"Game\" }",
                 (int)getpid());

        {
            char *arecord_argv[] = {
                (char *)"arecord", (char *)"-D", (char *)dev,
                (char *)"-t", (char *)"wav", (char *)"-f", (char *)"S16_LE",
                (char *)"-c", (char *)"2", (char *)"-r", (char *)"48000",
                (char *)"--period-time=20000", (char *)"--buffer-time=250000",
                (char *)"-q", NULL
            };
            char *play_argv[] = {
                (char *)"pw-play", (char *)"--latency=60ms",
                (char *)"-P", play_props, (char *)"-", NULL
            };

            printf("[Audio] Starting ALSA fallback: arecord (%s) -> pw-play\n", dev);

            if (pipe(fds) < 0) {
                fprintf(stderr, "[Audio] pipe() failed: %s\n", strerror(errno));
                return false;
            }
            fcntl(fds[0], F_SETFD, FD_CLOEXEC);
            fcntl(fds[1], F_SETFD, FD_CLOEXEC);

            rc = audio_spawn(arecord_argv, -1, fds[1], true, true, &arec);
            close(fds[1]);
            if (rc != 0) {
                close(fds[0]);
                fprintf(stderr, "[Audio] Failed to start arecord: %s\n",
                        strerror(rc));
                return false;
            }

            rc = audio_spawn(play_argv, fds[0], -1, true, false, &play);
            close(fds[0]);
            if (rc != 0) {
                fprintf(stderr, "[Audio] Failed to start pw-play: %s\n",
                        strerror(rc));
                kill(-arec, SIGTERM);
                kill(arec, SIGTERM);
                audio_reap(arec, 200, NULL, NULL);
                return false;
            }
        }

        g_audio_pid = arec;
        g_audio_pid2 = play;
        return true;
    }
}

static void audio_apply_volume(uint32_t source_id, uint32_t stream_id,
                               float volume, bool muted)
{
    char id[16];
    char vol[16];

    if (muted) {
        if (source_id > 0) {
            char *argv[] = { (char *)"wpctl", (char *)"set-mute", id, (char *)"1", NULL };

            snprintf(id, sizeof(id), "%u", source_id);
            (void)audio_run(argv, AUDIO_CMD_TIMEOUT_MS, "wpctl set-mute");
        }
        if (stream_id > 0) {
            char *argv[] = { (char *)"wpctl", (char *)"set-mute", id, (char *)"1", NULL };

            snprintf(id, sizeof(id), "%u", stream_id);
            (void)audio_run(argv, AUDIO_CMD_TIMEOUT_MS, "wpctl set-mute");
        }
        return;
    }

    if (audio_format_volume(volume, vol, sizeof(vol)) == 0)
        snprintf(vol, sizeof(vol), "1.00");

    if (source_id > 0) {
        char *unmute[] = { (char *)"wpctl", (char *)"set-mute", id, (char *)"0", NULL };
        char *setvol[] = { (char *)"wpctl", (char *)"set-volume", id, vol, NULL };

        snprintf(id, sizeof(id), "%u", source_id);
        if (audio_run(unmute, AUDIO_CMD_TIMEOUT_MS, "wpctl set-mute") == 0)
            (void)audio_run(setvol, AUDIO_CMD_TIMEOUT_MS, "wpctl set-volume");
    }

    if (stream_id > 0) {
        char *unmute[] = { (char *)"wpctl", (char *)"set-mute", id, (char *)"0", NULL };
        char *setvol[] = { (char *)"wpctl", (char *)"set-volume", id, vol, NULL };

        snprintf(id, sizeof(id), "%u", stream_id);
        if (audio_run(unmute, AUDIO_CMD_TIMEOUT_MS, "wpctl set-mute") == 0)
            (void)audio_run(setvol, AUDIO_CMD_TIMEOUT_MS, "wpctl set-volume");
    }
}

static bool audio_stream_alive(uint32_t id)
{
    char idbuf[16];
    char *argv[] = { (char *)"wpctl", (char *)"inspect", idbuf, NULL };
    int rc;

    snprintf(idbuf, sizeof(idbuf), "%u", id);
    rc = audio_run(argv, AUDIO_CMD_TIMEOUT_MS, "wpctl inspect");

    /* A missing/broken wpctl must not tear down a working stream. */
    if (rc < 0)
        return true;

    return rc == 0;
}

void *audio_supervisor_thread(void *arg)
{
    const char *adev = (const char *)arg;
    struct audio_graph graph;
    char override_name[AUDIO_NODE_NAME_MAX] = "";
    bool have_override = false;
    const char *target_node = NULL;
    uint32_t stream_node_id = 0;
    uint32_t source_node_id = 0;
    float last_vol = -1.0f;
    bool last_muted = false;
    int fail_count = 0;
    time_t last_start_time = time(NULL);
    int64_t next_stream_probe;
    int stream_backoff = AUDIO_BACKOFF_MIN_MS;
    bool probed;

    /* Probe in the audio thread only: the video window must never wait for it. */
    probed = audio_probe_fetch(&graph, override_name, sizeof(override_name),
                               &have_override, false);

    if (!have_override && !g_pw_override_is_id && g_pw_override_name[0] != '\0') {
        snprintf(override_name, sizeof(override_name), "%s", g_pw_override_name);
        have_override = true;
    }

    if (!probed && !have_override)
        fprintf(stderr, "[Audio] PipeWire query failed, using ALSA fallback\n");

    if (have_override)
        target_node = override_name;
    else if (graph.have_source)
        target_node = graph.source.name;

    /* Keep the hardware source id even with an explicit --pw-node override so
     * volume/mute still reach the capture source. */
    if (graph.have_source)
        source_node_id = graph.source.id;

    if (target_node)
        printf("[Audio] Native PipeWire loopback active (source: %s)\n", target_node);
    else
        printf("[Audio] No PipeWire source found, ALSA fallback (%s)\n",
               adev ? adev : "default");

    if (graph.have_stream)
        stream_node_id = graph.stream.id;

    start_audio_pipeline(adev, target_node);
    RELEASE_STORE(g_audio_dirty, 1);
    next_stream_probe = audio_now_ms() + stream_backoff;

    while (RELAXED_LOAD(g_running)) {
        /* Explicit re-sync request (resolution change, stall recovery, hotkey) */
        if (ACQ_REL_EXCHANGE(g_audio_resync_needed, 0)) {
            printf("[Audio] Re-syncing audio stream...\n");
            stop_audio_pipeline();
            usleep(100000);
            stream_node_id = 0;
            next_stream_probe = 0;
            stream_backoff = AUDIO_BACKOFF_MIN_MS;
            if (RELAXED_LOAD(g_running)) {
                last_start_time = time(NULL);
                start_audio_pipeline(adev, target_node);
                RELEASE_STORE(g_audio_dirty, 1);
            }
        }

        /* Reap and restart a dead pipeline (either process of the pair). */
        {
            int status = 0;
            pid_t exited = 0;

            if (g_audio_pid > 0 && waitpid(g_audio_pid, &status, WNOHANG) == g_audio_pid) {
                exited = g_audio_pid;
                g_audio_pid = 0;
            } else if (g_audio_pid2 > 0 &&
                       waitpid(g_audio_pid2, &status, WNOHANG) == g_audio_pid2) {
                exited = g_audio_pid2;
                g_audio_pid2 = 0;
            }

            if (exited > 0) {
                printf("[Audio] Audio pipeline exited (PID %d, status %d), restarting...\n",
                       (int)exited, status);
                /* The exited pid was already reaped; only stop the survivor. */
                stop_audio_pipeline();
                stream_node_id = 0;
                next_stream_probe = 0;
                stream_backoff = AUDIO_BACKOFF_MIN_MS;

                time_t now = time(NULL);
                if (now - last_start_time > 5)
                    fail_count = 0;
                fail_count++;

                /* Back off to prevent fork loops and speaker pops. */
                int backoff_sec = 1;
                if (fail_count > 5)
                    backoff_sec = 10;
                else if (fail_count > 2)
                    backoff_sec = 4;
                for (int s = 0; s < backoff_sec && RELAXED_LOAD(g_running); s++)
                    sleep(1);

                if (RELAXED_LOAD(g_running)) {
                    last_start_time = time(NULL);
                    start_audio_pipeline(adev, target_node);
                    RELEASE_STORE(g_audio_dirty, 1);
                }
            }
        }

        /* Audio flow watchdog: is the stream node still reachable? */
        static int watchdog_counter = 0;
        if (stream_node_id > 0 && (++watchdog_counter % 80 == 0)) {
            if (!audio_stream_alive(stream_node_id)) {
                printf("[Audio] Stream node %u invalid (format change/disconnect), resyncing...\n",
                       stream_node_id);
                stream_node_id = 0;
                next_stream_probe = 0;
                RELEASE_STORE(g_audio_resync_needed, 1);
            }
        }

        /* Discover the EverLive playback stream; back off on repeated misses. */
        if (stream_node_id == 0 && g_audio_pid > 0 &&
            audio_now_ms() >= next_stream_probe) {
            struct audio_graph refresh;

            if (audio_probe_fetch(&refresh, NULL, 0, NULL, true)) {
                if (source_node_id == 0 && refresh.have_source)
                    source_node_id = refresh.source.id;
                if (refresh.have_stream) {
                    stream_node_id = refresh.stream.id;
                    printf("[Audio] PipeWire audio stream active (node ID: %u)\n",
                           stream_node_id);
                    RELEASE_STORE(g_audio_dirty, 1);
                    stream_backoff = AUDIO_BACKOFF_MIN_MS;
                }
            }

            if (stream_node_id == 0) {
                next_stream_probe = audio_now_ms() + stream_backoff;
                stream_backoff *= 2;
                if (stream_backoff > AUDIO_BACKOFF_MAX_MS)
                    stream_backoff = AUDIO_BACKOFF_MAX_MS;
            }
        }

        /* Apply volume or mute updates. */
        if (stream_node_id > 0 || source_node_id > 0) {
            bool dirty = ACQ_REL_EXCHANGE(g_audio_dirty, 0) != 0;
            float volume = RELAXED_LOAD(g_volume);
            bool muted = RELAXED_LOAD(g_muted);

            if (dirty || volume != last_vol || muted != last_muted) {
                last_vol = volume;
                last_muted = muted;
                audio_apply_volume(source_node_id, stream_node_id, volume, muted);
            }
        }

        usleep(25000);
    }

    stop_audio_pipeline();
    return NULL;
}
