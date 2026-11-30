// SPDX-License-Identifier: GPL-2.0-only
/*
 * test_ipc_server.c — Live socket-loop tests for the GC573 control server
 *
 * Unlike test_ipc.c (which only exercises the path/credential helpers), this
 * test binds the real UNIX socket served by gc573_user_ipc.c and drives it
 * over an AF_UNIX stream.  It covers the failure modes a hostile or buggy
 * local client can trigger: malformed JSON, oversized frames, disconnects in
 * the middle of a request, and peer-UID rejection.
 */

#include <assert.h>
#include <errno.h>
#include <poll.h>
#include <signal.h>
#include <stdbool.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/socket.h>
#include <sys/stat.h>
#include <sys/types.h>
#include <sys/un.h>
#include <sys/wait.h>
#include <unistd.h>

#include "gc573_user_ipc.h"

#define TEST_TIMEOUT_MS 2000

static char g_dir[108];
static char g_sock[108];

static void fail(const char *what)
{
	fprintf(stderr, "test_ipc_server: %s: %s\n", what, strerror(errno));
	exit(1);
}

static void connect_retry(int *fd_out)
{
	for (int i = 0; i < 200; i++) {
		struct sockaddr_un addr;
		int fd = socket(AF_UNIX, SOCK_STREAM | SOCK_CLOEXEC, 0);

		assert(fd >= 0);
		memset(&addr, 0, sizeof(addr));
		addr.sun_family = AF_UNIX;
		snprintf(addr.sun_path, sizeof(addr.sun_path), "%s", g_sock);
		if (connect(fd, (struct sockaddr *)&addr, sizeof(addr)) == 0) {
			*fd_out = fd;
			return;
		}
		close(fd);
		usleep(10000);
	}
	fail("connect");
}

static int connect_raw(void)
{
	struct sockaddr_un addr;
	int fd = socket(AF_UNIX, SOCK_STREAM | SOCK_CLOEXEC, 0);

	assert(fd >= 0);
	memset(&addr, 0, sizeof(addr));
	addr.sun_family = AF_UNIX;
	snprintf(addr.sun_path, sizeof(addr.sun_path), "%s", g_sock);
	if (connect(fd, (struct sockaddr *)&addr, sizeof(addr)) < 0) {
		int err = errno;

		close(fd);
		errno = err;
		return -1;
	}
	return fd;
}

/* Read one newline-terminated reply.  Returns length, 0 on EOF, -1 on error. */
static int read_line(int fd, char *buf, size_t size)
{
	size_t used = 0;

	while (used + 1 < size) {
		struct pollfd pfd = { .fd = fd, .events = POLLIN };
		ssize_t n;
		int ret = poll(&pfd, 1, TEST_TIMEOUT_MS);

		if (ret < 0 && errno == EINTR)
			continue;
		if (ret <= 0)
			return -1;
		n = recv(fd, buf + used, 1, 0);
		if (n == 0)
			return 0;
		if (n < 0) {
			if (errno == EINTR)
				continue;
			return -1;
		}
		if (buf[used] == '\n') {
			buf[used] = '\0';
			return (int)used;
		}
		used++;
	}
	return -1;
}

static void send_all(int fd, const void *data, size_t len)
{
	const char *p = data;

	while (len > 0) {
		ssize_t n = send(fd, p, len, MSG_NOSIGNAL);

		if (n < 0) {
			if (errno == EINTR)
				continue;
			fail("send");
		}
		p += n;
		len -= (size_t)n;
	}
}

static void send_line(int fd, const char *line)
{
	char buf[512];
	int n = snprintf(buf, sizeof(buf), "%s\n", line);

	assert(n > 0 && (size_t)n < sizeof(buf));
	send_all(fd, buf, (size_t)n);
}

static void assert_pong(int fd)
{
	char reply[512];
	int n;

	send_line(fd, "{\"jsonrpc\":\"2.0\",\"id\":\"alive\",\"method\":\"ping\"}");
	n = read_line(fd, reply, sizeof(reply));
	assert(n > 0);
	assert(strstr(reply, "\"id\":\"alive\"") != NULL);
	assert(strstr(reply, "\"pong\"") != NULL);
}

static void test_malformed_json_keeps_server_alive(void)
{
	char reply[4096];
	int fd;
	int n;

	printf("[*] IPC live server: malformed JSON...\n");
	connect_retry(&fd);

	/* A request object with an id but no method is a parse error, not a
	 * silent drop: the client must be able to correlate the failure. */
	send_line(fd, "{\"jsonrpc\":\"2.0\",\"id\":7}");
	n = read_line(fd, reply, sizeof(reply));
	assert(n > 0);
	assert(strstr(reply, "-32700") != NULL);

	/* Arbitrary non-JSON is dropped, but must not kill the connection. */
	send_line(fd, "this is not json");
	assert_pong(fd);

	/* A malformed line that happens to contain an id still returns a
	 * parse error; the connection then remains usable for hello. */
	send_line(fd, "{\"jsonrpc\":\"2.0\",\"id\":9");
	n = read_line(fd, reply, sizeof(reply));
	if (n > 0)
		assert(strstr(reply, "-32700") != NULL);
	send_line(fd, "{\"jsonrpc\":\"2.0\",\"id\":10,\"method\":\"hello\"}");
	n = read_line(fd, reply, sizeof(reply));
	assert(n > 0);
	assert(strstr(reply, "\"proto\"") != NULL);

	assert_pong(fd);
	close(fd);
}

static void test_oversized_frame_rejected(void)
{
	char *buf = malloc(GC573_IPC_MAX_FRAME + 4096U);
	char reply[512];
	int fd;
	int n;

	printf("[*] IPC live server: oversized frame...\n");
	assert(buf != NULL);
	memset(buf, 'x', GC573_IPC_MAX_FRAME + 4096U);

	fd = connect_raw();
	assert(fd >= 0);
	/* No newline anywhere: the server must hit its buffer cap.  The write
	 * can fail with EPIPE once the server closes, which is also fine. */
	for (size_t off = 0; off < GC573_IPC_MAX_FRAME + 4096U; ) {
		ssize_t w = send(fd, buf + off,
				 GC573_IPC_MAX_FRAME + 4096U - off,
				 MSG_NOSIGNAL);

		if (w < 0) {
			if (errno == EINTR)
				continue;
			break;
		}
		off += (size_t)w;
	}

	n = read_line(fd, reply, sizeof(reply));
	if (n > 0)
		assert(strstr(reply, "-32000") != NULL);
	/* The connection is drained/closed, either directly or after the error.
	 * A reset is expected when unread oversized input was still queued. */
	n = read_line(fd, reply, sizeof(reply));
	assert(n <= 0);
	close(fd);
	free(buf);

	/* The listener survived and accepts a fresh client. */
	connect_retry(&fd);
	assert_pong(fd);
	close(fd);
}

static void test_disconnect_mid_command(void)
{
	printf("[*] IPC live server: disconnect mid-command...\n");

	/* More iterations than GC573_IPC_MAX_CLIENTS: if a half-written
	 * request leaked its client slot, the later pings would be refused. */
	for (int i = 0; i < GC573_IPC_MAX_CLIENTS + 4; i++) {
		int fd = connect_raw();

		assert(fd >= 0);
		assert(send(fd, "{\"jsonrpc\":\"2.0\",\"id\":", 21, MSG_NOSIGNAL) > 0);
		assert(shutdown(fd, SHUT_WR) == 0);
		close(fd);
		usleep(2000);
	}

	int fd;
	connect_retry(&fd);
	assert_pong(fd);
	close(fd);
}

static void test_peer_uid_rejected(void)
{
	uid_t nobody = 65534;
	pid_t pid;
	int status = 0;

	printf("[*] IPC live server: peer UID rejection...\n");
	if (geteuid() != 0) {
		printf("    (skipped: requires root to connect as a foreign UID)\n");
		return;
	}

	pid = fork();
	assert(pid >= 0);
	if (pid == 0) {
		char reply[64];
		int fd;

		if (setgid(nobody) != 0 || setuid(nobody) != 0)
			_exit(2);
		fd = connect_raw();
		if (fd < 0)
			_exit(3);
		send_line(fd, "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"hello\"}");
		/* The server must close without dispatching.  A reset is possible
		 * when the unread request is still queued, so any non-positive
		 * result means "no reply". */
		if (read_line(fd, reply, sizeof(reply)) > 0)
			_exit(4);
		close(fd);
		_exit(0);
	}

	assert(waitpid(pid, &status, 0) == pid);
	assert(WIFEXITED(status));
	assert(WEXITSTATUS(status) == 0);
	printf("    [PASS] foreign UID %u was rejected before dispatch\n",
	       (unsigned int)nobody);
}

static void test_status_and_hello(void)
{
	char reply[4096];
	int fd;
	int n;

	printf("[*] IPC live server: hello/status round-trip...\n");
	connect_retry(&fd);

	send_line(fd, "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"hello\"}");
	n = read_line(fd, reply, sizeof(reply));
	assert(n > 0);
	assert(strstr(reply, "\"methods\"") != NULL);
	assert(strstr(reply, "\"status.get\"") != NULL);

	send_line(fd, "{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"status.get\"}");
	n = read_line(fd, reply, sizeof(reply));
	assert(n > 0);
	assert(strstr(reply, "\"signal\"") != NULL);
	assert(strstr(reply, "\"framegen\"") != NULL);

	close(fd);
}

int main(void)
{
	signal(SIGPIPE, SIG_IGN);

	printf("=== Running IPC socket-loop tests ===\n");

	snprintf(g_dir, sizeof(g_dir), "/tmp/everlive-ipc-server-XXXXXX");
	assert(mkdtemp(g_dir) != NULL);
	assert(chmod(g_dir, 0700) == 0);
	assert(setenv("XDG_RUNTIME_DIR", g_dir, 1) == 0);
	unsetenv("EVERLIVE_SOCKET");
	unsetenv("EVERLIVE_CONTROL_SOCKET");

	assert(gc573_ipc_start("test", NULL) == 0);
	snprintf(g_sock, sizeof(g_sock), "%s", gc573_ipc_socket_path());
	assert(g_sock[0] != '\0');

	test_malformed_json_keeps_server_alive();
	test_oversized_frame_rejected();
	test_disconnect_mid_command();
	test_peer_uid_rejected();
	test_status_and_hello();

	gc573_ipc_stop();
	/* The .lock file is intentionally persistent; remove it with the test
	 * runtime directory. */
	char lock_path[160];

	snprintf(lock_path, sizeof(lock_path), "%s.lock", g_sock);
	(void)unlink(lock_path);
	unsetenv("XDG_RUNTIME_DIR");
	assert(rmdir(g_dir) == 0);

	printf("=== All IPC socket-loop tests passed! ===\n");
	return 0;
}
