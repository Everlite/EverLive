// SPDX-License-Identifier: GPL-2.0-only
/*
 * test_log.c — everlive_log: line-buffered, timestamped stdout/stderr.
 *
 * everlive_log_init() rewrites the process-wide stdout/stderr streams, so
 * every scenario runs in a forked child whose stdout and stderr are pipes.
 * The parent inspects the captured bytes, leaving its own stdio untouched.
 */

#include <errno.h>
#include <stdbool.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/types.h>
#include <sys/wait.h>
#include <unistd.h>

#include "everlive_log.h"

#define CAP_SIZE 4096

struct capture {
	char out[CAP_SIZE];
	char err[CAP_SIZE];
	char start_time[64];
	int status;
	bool exited;
};

static int failures;

static void check(bool condition, const char *name, const char *detail)
{
	if (condition) {
		printf("  [PASS] %s\n", name);
	} else {
		printf("  [FAIL] %s: %s\n", name,
		       detail ? detail : "assertion failed");
		failures++;
	}
}

/* Read until EOF or @cap-1 bytes, then NUL-terminate. */
static size_t read_all(int fd, char *buf, size_t cap)
{
	size_t off = 0;

	while (off + 1 < cap) {
		ssize_t n = read(fd, buf + off, cap - 1 - off);

		if (n < 0) {
			if (errno == EINTR)
				continue;
			break;
		}
		if (n == 0)
			break;
		off += (size_t)n;
	}
	buf[off] = '\0';
	close(fd);
	return off;
}

/*
 * Run @body in a child with stdout/stderr redirected to capture pipes.
 * @env_value is written to EVERLIVE_LOG_TIMESTAMPS (NULL removes it).
 */
static bool run_child(const char *env_value, void (*body)(void),
		      struct capture *cap)
{
	int out_pipe[2], err_pipe[2], meta_pipe[2];
	pid_t pid;

	memset(cap, 0, sizeof(*cap));
	if (pipe(out_pipe) < 0 || pipe(err_pipe) < 0 || pipe(meta_pipe) < 0)
		return false;

	/* Do not duplicate the parent's buffered output after fork(). */
	fflush(NULL);

	pid = fork();
	if (pid < 0) {
		close(out_pipe[0]);
		close(out_pipe[1]);
		close(err_pipe[0]);
		close(err_pipe[1]);
		close(meta_pipe[0]);
		close(meta_pipe[1]);
		return false;
	}

	if (pid == 0) {
		const char *start;
		size_t len;

		close(out_pipe[0]);
		close(err_pipe[0]);
		close(meta_pipe[0]);

		if (dup2(out_pipe[1], STDOUT_FILENO) < 0 ||
		    dup2(err_pipe[1], STDERR_FILENO) < 0)
			_exit(2);
		close(out_pipe[1]);
		close(err_pipe[1]);

		if (env_value)
			setenv("EVERLIVE_LOG_TIMESTAMPS", env_value, 1);
		else
			unsetenv("EVERLIVE_LOG_TIMESTAMPS");

		everlive_log_init();

		start = everlive_log_start_time();
		len = strlen(start);
		if (len + 1 <= sizeof(cap->start_time)) {
			if (write(meta_pipe[1], start, len) != (ssize_t)len)
				_exit(3);
		}
		close(meta_pipe[1]);

		body();

		/* _exit() avoids re-flushing replaced streams; line-buffered
		 * output has already reached the pipe. */
		_exit(0);
	}

	close(out_pipe[1]);
	close(err_pipe[1]);
	close(meta_pipe[1]);

	read_all(out_pipe[0], cap->out, sizeof(cap->out));
	read_all(err_pipe[0], cap->err, sizeof(cap->err));
	read_all(meta_pipe[0], cap->start_time, sizeof(cap->start_time));

	cap->exited = waitpid(pid, &cap->status, 0) == pid &&
		      WIFEXITED(cap->status);
	return cap->exited && WEXITSTATUS(cap->status) == 0;
}

/*
 * Validate "[%4lld.%03lld] " at @s.  On success stores the prefix length in
 * @len_out and the elapsed seconds in @secs_out (either may be NULL).
 */
static bool check_prefix(const char *s, size_t *len_out, long *secs_out)
{
	size_t i = 0;
	long secs = 0;
	int digits = 0, d;

	if (s[i++] != '[')
		return false;
	while (i < 5 && s[i] == ' ')
		i++;
	while (i < CAP_SIZE && s[i] >= '0' && s[i] <= '9' && digits < 4) {
		secs = secs * 10 + (s[i] - '0');
		i++;
		digits++;
	}
	if (digits == 0 || s[i++] != '.')
		return false;
	for (d = 0; d < 3; d++) {
		if (s[i] < '0' || s[i] > '9')
			return false;
		i++;
	}
	if (s[i] != ']' || s[i + 1] != ' ')
		return false;
	i += 2;

	if (len_out)
		*len_out = i;
	if (secs_out)
		*secs_out = secs;
	return true;
}

/* Expect a timestamped line @expected (including its '\n') at *@pos. */
static bool take_prefixed_line(const char **pos, const char *expected)
{
	size_t used;

	if (!check_prefix(*pos, &used, NULL))
		return false;
	*pos += used;
	if (strncmp(*pos, expected, strlen(expected)) != 0)
		return false;
	*pos += strlen(expected);
	return true;
}

static bool is_prefixed_line(const char *s, const char *expected)
{
	const char *pos = s;

	return take_prefixed_line(&pos, expected) && *pos == '\0';
}

/* YYYY-MM-DD HH:MM:SS, with plausible field ranges. */
static bool valid_start_time(const char *s)
{
	int year, mon, day, hour, min, sec;

	if (strlen(s) != 19)
		return false;
	if (sscanf(s, "%4d-%2d-%2d %2d:%2d:%2d",
		   &year, &mon, &day, &hour, &min, &sec) != 6)
		return false;
	if (s[4] != '-' || s[7] != '-' || s[10] != ' ' ||
	    s[13] != ':' || s[16] != ':')
		return false;
	return year >= 2000 && year <= 2100 && mon >= 1 && mon <= 12 &&
	       day >= 1 && day <= 31 && hour >= 0 && hour <= 23 &&
	       min >= 0 && min <= 59 && sec >= 0 && sec <= 60;
}

static void body_streams(void)
{
	fputs("hello stdout\n", stdout);
	fputs("hello stderr\n", stderr);
}

static void body_partial_line(void)
{
	/* Two writes, one line: the prefix belongs to the first chunk only. */
	fputs("abc", stdout);
	fflush(stdout);
	fputs("def\n", stdout);
}

static void body_multiline(void)
{
	fputs("one\ntwo\nthree\n", stdout);
}

static void body_no_flush(void)
{
	/* Line buffering must flush at the newline without an explicit flush. */
	fputs("auto\n", stdout);
}

static void body_plain(void)
{
	fputs("plain stdout\n", stdout);
	fputs("plain stderr\n", stderr);
}

int main(void)
{
	struct capture cap;
	long secs = 0;
	size_t used = 0;
	const char *pos;

	printf("=== Running everlive_log tests ===\n");

	/* Default: timestamps on, both streams prefixed. */
	check(run_child(NULL, body_streams, &cap),
	      "child completed in default mode", "non-zero child exit");
	check(is_prefixed_line(cap.out, "hello stdout\n"),
	      "stdout line carries an elapsed-time prefix", cap.out);
	check(is_prefixed_line(cap.err, "hello stderr\n"),
	      "stderr line carries an elapsed-time prefix", cap.err);
	check(check_prefix(cap.out, &used, &secs) && secs >= 0 && secs < 60,
	      "prefix is [%4lld.%03lld] with seconds since start", cap.out);
	check(valid_start_time(cap.start_time),
	      "everlive_log_start_time() is YYYY-MM-DD HH:MM:SS",
	      cap.start_time);

	/* Explicit EVERLIVE_LOG_TIMESTAMPS=1 behaves like the default. */
	check(run_child("1", body_streams, &cap),
	      "child completed with EVERLIVE_LOG_TIMESTAMPS=1",
	      "non-zero child exit");
	check(is_prefixed_line(cap.out, "hello stdout\n") &&
	      is_prefixed_line(cap.err, "hello stderr\n"),
	      "EVERLIVE_LOG_TIMESTAMPS=1 keeps timestamps", cap.out);

	/* A line split over two writes gets exactly one prefix. */
	check(run_child(NULL, body_partial_line, &cap),
	      "partial-line child completed", "non-zero child exit");
	check(is_prefixed_line(cap.out, "abcdef\n"),
	      "a line split across writes carries one prefix", cap.out);

	/* Every line of a multi-line write is prefixed. */
	check(run_child(NULL, body_multiline, &cap),
	      "multi-line child completed", "non-zero child exit");
	pos = cap.out;
	check(take_prefixed_line(&pos, "one\n") &&
	      take_prefixed_line(&pos, "two\n") &&
	      take_prefixed_line(&pos, "three\n") && *pos == '\0',
	      "each line of a multi-line write is prefixed", cap.out);

	/* Line buffering flushes at '\n' with no explicit fflush(). */
	check(run_child(NULL, body_no_flush, &cap),
	      "no-flush child completed", "non-zero child exit");
	check(is_prefixed_line(cap.out, "auto\n"),
	      "output is line-buffered without fflush()", cap.out);

	/* EVERLIVE_LOG_TIMESTAMPS=0: plain, unprefixed output. */
	check(run_child("0", body_plain, &cap),
	      "child completed with EVERLIVE_LOG_TIMESTAMPS=0",
	      "non-zero child exit");
	check(strcmp(cap.out, "plain stdout\n") == 0,
	      "EVERLIVE_LOG_TIMESTAMPS=0 leaves stdout unprefixed", cap.out);
	check(strcmp(cap.err, "plain stderr\n") == 0,
	      "EVERLIVE_LOG_TIMESTAMPS=0 leaves stderr unprefixed", cap.err);

	if (failures == 0) {
		printf("\n>>> All everlive_log tests passed successfully! <<<\n");
		return 0;
	}
	printf("\n>>> %d everlive_log test(s) failed! <<<\n", failures);
	return 1;
}
