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

#include "everlive_ipc_server.h"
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
	assert(strstr(reply, "\"osd.cards.set\"") != NULL);

	send_line(fd, "{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"status.get\"}");
	n = read_line(fd, reply, sizeof(reply));
	assert(n > 0);
	assert(strstr(reply, "\"signal\"") != NULL);
	assert(strstr(reply, "\"framegen\"") != NULL);

	send_line(fd, "{\"jsonrpc\":\"2.0\",\"id\":3,\"method\":\"osd.cards.set\",\"params\":{\"cards\":\"0000:03:00.0|GC570D|GC570D · 03:00.0|0000:03:00.0\",\"active\":0}}");
	n = read_line(fd, reply, sizeof(reply));
	assert(n > 0);
	assert(strstr(reply, "\"ok\":true") != NULL);
	{
		char spec[256] = "";
		int active = -1;
		struct gc573_ipc_cmd cmd;

		gc573_ipc_copy_osd_cards(spec, sizeof(spec), &active);
		assert(active == 0);
		assert(strstr(spec, "0000:03:00.0|GC570D|") != NULL);
		assert(gc573_ipc_poll_cmd(&cmd));
		assert(cmd.kind == GC573_IPC_CMD_OSD_CARDS);
	}

	close(fd);
}

static bool test_core_dispatch(int client_fd, const char *id,
			       const char *method, const char *raw_json,
			       void *userdata)
{
	int *calls = userdata;

	(void)raw_json;
	(*calls)++;
	if (strcmp(method, "echo") == 0) {
		everlive_ipc_server_send_result(client_fd, id, "{\"ok\":true}");
		return true;
	}
	if (strcmp(method, "custom_err") == 0) {
		everlive_ipc_server_send_error(client_fd, id, -32001,
					       "custom failure");
		return true;
	}
	return false;
}

static void pump_core_server(struct everlive_ipc_server *srv)
{
	struct pollfd fds[1 + EVERLIVE_IPC_SERVER_MAX_CLIENTS];

	for (int i = 0; i < 8; i++) {
		int n = everlive_ipc_server_fill_pollfds(srv, fds,
							 (int)(sizeof(fds) /
							       sizeof(fds[0])));
		assert(n >= 1);
		if (poll(fds, (nfds_t)n, 5) <= 0)
			break;
		everlive_ipc_server_service(srv);
	}
}

static void test_core_poll_mode_and_dispatch_fallback(void)
{
	char poll_sock[108];
	char lock_path[128];
	char reply[512];
	struct sockaddr_un addr;
	struct everlive_ipc_server srv = {
		.listen_fd = -1,
		.epoll_fd = -1,
		.stop_fd = -1,
		.lock_fd = -1,
	};
	int dispatch_calls = 0;
	struct everlive_ipc_server_config cfg = {
		.version = "0.3.0-test",
		.socket_override = poll_sock,
		.log_prefix = "TEST-CORE",
		.dispatch = test_core_dispatch,
		.userdata = &dispatch_calls,
	};
	int fd;
	int n;

	snprintf(poll_sock, sizeof(poll_sock), "%.80s/core-poll.sock", g_dir);
	assert(everlive_ipc_server_init(&srv, &cfg) == 0);
	assert(everlive_ipc_server_listen_fd(&srv) >= 0);
	assert(strcmp(everlive_ipc_server_socket_path(&srv), poll_sock) == 0);
	assert(!everlive_ipc_server_has_clients(&srv));

	fd = socket(AF_UNIX, SOCK_STREAM | SOCK_CLOEXEC, 0);
	assert(fd >= 0);
	memset(&addr, 0, sizeof(addr));
	addr.sun_family = AF_UNIX;
	snprintf(addr.sun_path, sizeof(addr.sun_path), "%s", poll_sock);
	assert(connect(fd, (struct sockaddr *)&addr, sizeof(addr)) == 0);
	pump_core_server(&srv);
	assert(everlive_ipc_server_has_clients(&srv));

	/* 1. Custom dispatch result */
	const char *req_echo = "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"echo\"}\n";
	assert(write(fd, req_echo, strlen(req_echo)) == (ssize_t)strlen(req_echo));
	pump_core_server(&srv);
	n = read_line(fd, reply, sizeof(reply));
	assert(n > 0);
	assert(strstr(reply, "\"id\":1") != NULL);
	assert(strstr(reply, "\"ok\":true") != NULL);

	/* 2. Custom dispatch error */
	const char *req_err = "{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"custom_err\"}\n";
	assert(write(fd, req_err, strlen(req_err)) == (ssize_t)strlen(req_err));
	pump_core_server(&srv);
	n = read_line(fd, reply, sizeof(reply));
	assert(n > 0);
	assert(strstr(reply, "-32001") != NULL);
	assert(strstr(reply, "custom failure") != NULL);

	/* 3. Core built-in ping fallback */
	const char *req_ping = "{\"jsonrpc\":\"2.0\",\"id\":3,\"method\":\"ping\"}\n";
	assert(write(fd, req_ping, strlen(req_ping)) == (ssize_t)strlen(req_ping));
	pump_core_server(&srv);
	n = read_line(fd, reply, sizeof(reply));
	assert(n > 0);
	assert(strstr(reply, "\"pong\"") != NULL);

	/* 4. Unhandled method -> -32601 */
	const char *req_unk = "{\"jsonrpc\":\"2.0\",\"id\":4,\"method\":\"no.such.method\"}\n";
	assert(write(fd, req_unk, strlen(req_unk)) == (ssize_t)strlen(req_unk));
	pump_core_server(&srv);
	n = read_line(fd, reply, sizeof(reply));
	assert(n > 0);
	assert(strstr(reply, "-32601") != NULL);
	assert(dispatch_calls == 4);

	close(fd);
	pump_core_server(&srv);
	assert(!everlive_ipc_server_has_clients(&srv));

	everlive_ipc_server_stop(&srv);
	/* Stop must be idempotent */
	everlive_ipc_server_stop(&srv);
	assert(everlive_ipc_server_listen_fd(&srv) == -1);

	snprintf(lock_path, sizeof(lock_path), "%s.lock", poll_sock);
	(void)unlink(lock_path);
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
	test_core_poll_mode_and_dispatch_fallback();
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
