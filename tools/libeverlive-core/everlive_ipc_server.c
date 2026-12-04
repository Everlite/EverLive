// SPDX-License-Identifier: GPL-2.0-only
/*
 * everlive_ipc_server.c — Shared UNIX-domain JSON-RPC 2.0 server transport
 */

#include "everlive_ipc_server.h"
#include "everlive_json.h"

#include <errno.h>
#include <stdio.h>
#include <string.h>
#include <sys/epoll.h>
#include <sys/eventfd.h>
#include <sys/socket.h>
#include <sys/stat.h>
#include <sys/un.h>
#include <unistd.h>

static int send_raw_fd(int fd, const char *data, size_t len)
{
	while (len > 0) {
		ssize_t n = send(fd, data, len, MSG_NOSIGNAL);

		if (n < 0) {
			if (errno == EINTR)
				continue;
			if (errno == EPIPE || errno == ECONNRESET ||
			    errno == ENOTCONN)
				return -EPIPE;
			return -errno;
		}
		if (n == 0)
			return 0;
		data += n;
		len -= (size_t)n;
	}
	return 0;
}

int everlive_ipc_server_send_result(int client_fd, const char *id,
				    const char *result_json)
{
	char esc_id[EVERLIVE_IPC_SERVER_ID_MAX * 2];
	char buf[EVERLIVE_IPC_SERVER_REPLY_MAX];
	int n;

	if (client_fd < 0 || !result_json)
		return -EINVAL;

	everlive_json_format_id(esc_id, sizeof(esc_id), id);
	n = snprintf(buf, sizeof(buf),
		     "{\"jsonrpc\":\"2.0\",\"id\":%s,\"result\":%s}\n",
		     esc_id, result_json);
	if (n <= 0 || (size_t)n >= sizeof(buf))
		return -EMSGSIZE;
	return send_raw_fd(client_fd, buf, (size_t)n);
}

int everlive_ipc_server_send_error(int client_fd, const char *id, int code,
				   const char *message)
{
	char esc_id[EVERLIVE_IPC_SERVER_ID_MAX * 2];
	char esc_msg[256];
	char buf[512];
	int n;

	if (client_fd < 0)
		return -EINVAL;

	everlive_json_format_id(esc_id, sizeof(esc_id), id);
	everlive_json_escape_into(esc_msg, sizeof(esc_msg),
				  message ? message : "error");
	n = snprintf(buf, sizeof(buf),
		     "{\"jsonrpc\":\"2.0\",\"id\":%s,"
		     "\"error\":{\"code\":%d,\"message\":\"%s\"}}\n",
		     esc_id, code, esc_msg);
	if (n <= 0 || (size_t)n >= sizeof(buf))
		return -EMSGSIZE;
	return send_raw_fd(client_fd, buf, (size_t)n);
}

static struct everlive_ipc_client *find_client(struct everlive_ipc_server *s,
					       int fd)
{
	for (unsigned int i = 0; i < EVERLIVE_IPC_SERVER_MAX_CLIENTS; i++) {
		if (s->clients[i].active && s->clients[i].fd == fd)
			return &s->clients[i];
	}
	return NULL;
}

static struct everlive_ipc_client *free_slot(struct everlive_ipc_server *s)
{
	for (unsigned int i = 0; i < EVERLIVE_IPC_SERVER_MAX_CLIENTS; i++) {
		if (!s->clients[i].active)
			return &s->clients[i];
	}
	return NULL;
}

static void close_client(struct everlive_ipc_server *s,
			 struct everlive_ipc_client *c)
{
	if (!c->active)
		return;
	if (s->epoll_fd >= 0)
		(void)epoll_ctl(s->epoll_fd, EPOLL_CTL_DEL, c->fd, NULL);
	close(c->fd);
	c->fd = -1;
	__atomic_store_n(&c->active, false, __ATOMIC_RELEASE);
	c->peer_gone = false;
	c->inlen = 0;
}

static void handle_line(struct everlive_ipc_server *s,
			struct everlive_ipc_client *c, const char *line)
{
	char id[EVERLIVE_IPC_SERVER_ID_MAX];
	char method[EVERLIVE_IPC_SERVER_METHOD_MAX];
	bool has_id = everlive_json_find_value(line, "id", id, sizeof(id)) &&
		      strcmp(id, "null") != 0;
	const char *reply_id = has_id ? id : NULL;

	if (!everlive_json_get_string(line, "method", method, sizeof(method))) {
		if (has_id) {
			if (everlive_ipc_server_send_error(
				    c->fd, id, -32700,
				    "parse error: missing method") == -EPIPE)
				c->peer_gone = true;
		}
		return;
	}

	if (s->dispatch &&
	    s->dispatch(c->fd, reply_id, method, line, s->userdata))
		return;

	if (strcmp(method, "ping") == 0) {
		if (everlive_ipc_server_send_result(c->fd, reply_id,
						    "\"pong\"") == -EPIPE)
			c->peer_gone = true;
		return;
	}

	if (everlive_ipc_server_send_error(c->fd, reply_id, -32601,
					   "method not found") == -EPIPE)
		c->peer_gone = true;
}

static void drain_lines(struct everlive_ipc_server *s,
			struct everlive_ipc_client *c)
{
	size_t consumed = 0;

	while (consumed < c->inlen) {
		char *line = c->inbuf + consumed;
		size_t avail = c->inlen - consumed;
		char *nl = memchr(line, '\n', avail);
		size_t len;

		if (!nl)
			break;
		len = (size_t)(nl - line);
		*nl = '\0';
		if (len > 0 && line[len - 1] == '\r')
			line[len - 1] = '\0';
		if (line[0] != '\0')
			handle_line(s, c, line);
		consumed += len + 1U;
		if (c->peer_gone) {
			close_client(s, c);
			return;
		}
		if (!c->active)
			return;
	}

	if (consumed > 0) {
		memmove(c->inbuf, c->inbuf + consumed, c->inlen - consumed);
		c->inlen -= consumed;
	}
	c->inbuf[c->inlen] = '\0';
}

static void client_read(struct everlive_ipc_server *s,
			struct everlive_ipc_client *c)
{
	for (;;) {
		size_t space = sizeof(c->inbuf) - c->inlen - 1U;
		ssize_t n;

		if (space == 0) {
			(void)everlive_ipc_server_send_error(
				c->fd, NULL, -32000, "frame too large");
			close_client(s, c);
			return;
		}

		n = recv(c->fd, c->inbuf + c->inlen, space, MSG_DONTWAIT);
		if (n == 0) {
			close_client(s, c);
			return;
		}
		if (n < 0) {
			if (errno == EINTR)
				continue;
			if (errno == EAGAIN || errno == EWOULDBLOCK)
				return;
			close_client(s, c);
			return;
		}

		c->inlen += (size_t)n;
		c->inbuf[c->inlen] = '\0';
		drain_lines(s, c);
		if (!c->active)
			return;
	}
}

static void accept_all(struct everlive_ipc_server *s)
{
	for (;;) {
		uid_t peer_uid = (uid_t)-1;
		pid_t peer_pid = -1;
		struct everlive_ipc_client *c;
		int fd = accept4(s->listen_fd, NULL, NULL,
				 SOCK_NONBLOCK | SOCK_CLOEXEC);

		if (fd < 0) {
			if (errno == EINTR)
				continue;
			return;
		}

		if (everlive_ipc_peer_identity(fd, &peer_uid, &peer_pid) < 0 ||
		    peer_uid != geteuid()) {
			fprintf(stderr,
				"[%s][WARN] IPC client rejected: uid=%u pid=%d\n",
				s->log_prefix, (unsigned int)peer_uid,
				(int)peer_pid);
			close(fd);
			continue;
		}

		c = free_slot(s);
		if (!c) {
			close(fd);
			continue;
		}

		c->fd = fd;
		c->peer_gone = false;
		c->inlen = 0;
		c->inbuf[0] = '\0';
		__atomic_store_n(&c->active, true, __ATOMIC_RELEASE);

		if (s->epoll_fd >= 0) {
			struct epoll_event ev;

			ev.events = EPOLLIN;
			ev.data.fd = fd;
			if (epoll_ctl(s->epoll_fd, EPOLL_CTL_ADD, fd, &ev) < 0) {
				__atomic_store_n(&c->active, false,
						 __ATOMIC_RELEASE);
				c->fd = -1;
				close(fd);
			}
		}
	}
}

static void *ipc_thread(void *arg)
{
	struct everlive_ipc_server *s = arg;
	struct epoll_event events[EVERLIVE_IPC_SERVER_MAX_CLIENTS + 2];

	while (__atomic_load_n(&s->running, __ATOMIC_ACQUIRE)) {
		int n = epoll_wait(s->epoll_fd, events,
				   (int)(sizeof(events) / sizeof(events[0])),
				   500);

		if (n < 0) {
			if (errno == EINTR)
				continue;
			break;
		}

		for (int i = 0; i < n; i++) {
			int fd = events[i].data.fd;

			if (fd == s->stop_fd)
				return NULL;
			if (fd == s->listen_fd) {
				accept_all(s);
				continue;
			}
			struct everlive_ipc_client *c = find_client(s, fd);

			if (c)
				client_read(s, c);
		}
	}
	return NULL;
}

int everlive_ipc_server_init(struct everlive_ipc_server *srv,
			     const struct everlive_ipc_server_config *cfg)
{
	struct sockaddr_un addr;
	const char *stage = "resolve path";
	int ret;

	if (!srv || !cfg)
		return -EINVAL;

	memset(srv, 0, sizeof(*srv));
	srv->listen_fd = -1;
	srv->epoll_fd = -1;
	srv->stop_fd = -1;
	srv->lock_fd = -1;
	srv->dispatch = cfg->dispatch;
	srv->userdata = cfg->userdata;
	snprintf(srv->version, sizeof(srv->version), "%s",
		 cfg->version && *cfg->version ? cfg->version : "unknown");
	snprintf(srv->log_prefix, sizeof(srv->log_prefix), "%s",
		 cfg->log_prefix && *cfg->log_prefix ? cfg->log_prefix
						     : "EVERLIVE-IPC");

	ret = everlive_ipc_prepare_socket_path(srv->path, sizeof(srv->path),
					       cfg->socket_override);
	if (ret < 0)
		goto fail;

	stage = "lock file";
	ret = everlive_ipc_acquire_socket_lock(srv->path, &srv->lock_fd);
	if (ret < 0)
		goto fail;

	if (access(srv->path, F_OK) == 0)
		(void)unlink(srv->path);

	stage = "bind socket";
	memset(&addr, 0, sizeof(addr));
	addr.sun_family = AF_UNIX;
	memcpy(addr.sun_path, srv->path, strlen(srv->path) + 1);

	srv->listen_fd =
		socket(AF_UNIX, SOCK_STREAM | SOCK_NONBLOCK | SOCK_CLOEXEC, 0);
	if (srv->listen_fd < 0) {
		ret = -errno;
		goto fail;
	}

	{
		mode_t old_umask = umask(077);
		int bind_ret = bind(srv->listen_fd, (struct sockaddr *)&addr,
				    sizeof(addr));
		int bind_err = errno;

		(void)umask(old_umask);
		if (bind_ret < 0) {
			ret = -bind_err;
			goto fail;
		}
	}

	(void)chmod(srv->path, 0600);

	stage = "listen";
	if (listen(srv->listen_fd, 16) < 0) {
		ret = -errno;
		goto fail;
	}

	return 0;

fail:
	fprintf(stderr, "[%s][WARN] IPC server %s failed (%s): %s\n",
		srv->log_prefix, stage,
		srv->path[0] ? srv->path : "<unresolved>", strerror(-ret));
	everlive_ipc_server_stop(srv);
	return ret;
}

int everlive_ipc_server_start_thread(struct everlive_ipc_server *srv)
{
	struct epoll_event ev;
	int ret;

	if (!srv || srv->listen_fd < 0)
		return -EINVAL;
	if (__atomic_load_n(&srv->running, __ATOMIC_ACQUIRE))
		return 0;

	srv->epoll_fd = epoll_create1(EPOLL_CLOEXEC);
	if (srv->epoll_fd < 0)
		return -errno;

	srv->stop_fd = eventfd(0, EFD_NONBLOCK | EFD_CLOEXEC);
	if (srv->stop_fd < 0) {
		ret = -errno;
		close(srv->epoll_fd);
		srv->epoll_fd = -1;
		return ret;
	}

	ev.events = EPOLLIN;
	ev.data.fd = srv->listen_fd;
	if (epoll_ctl(srv->epoll_fd, EPOLL_CTL_ADD, srv->listen_fd, &ev) < 0) {
		ret = -errno;
		goto fail_epoll;
	}

	ev.events = EPOLLIN;
	ev.data.fd = srv->stop_fd;
	if (epoll_ctl(srv->epoll_fd, EPOLL_CTL_ADD, srv->stop_fd, &ev) < 0) {
		ret = -errno;
		goto fail_epoll;
	}

	__atomic_store_n(&srv->running, true, __ATOMIC_RELEASE);
	if (pthread_create(&srv->thread, NULL, ipc_thread, srv) != 0) {
		ret = -errno;
		__atomic_store_n(&srv->running, false, __ATOMIC_RELEASE);
		goto fail_epoll;
	}
	srv->thread_started = true;
	return 0;

fail_epoll:
	close(srv->stop_fd);
	srv->stop_fd = -1;
	close(srv->epoll_fd);
	srv->epoll_fd = -1;
	return ret;
}

void everlive_ipc_server_stop(struct everlive_ipc_server *srv)
{
	if (!srv)
		return;

	if (srv->thread_started) {
		__atomic_store_n(&srv->running, false, __ATOMIC_RELEASE);
		if (srv->stop_fd >= 0) {
			uint64_t one = 1;

			if (write(srv->stop_fd, &one, sizeof(one)) < 0) {
				/* Best-effort wakeup; epoll times out at 500ms. */
			}
		}
		pthread_join(srv->thread, NULL);
		srv->thread_started = false;
	}

	for (unsigned int i = 0; i < EVERLIVE_IPC_SERVER_MAX_CLIENTS; i++)
		close_client(srv, &srv->clients[i]);

	if (srv->stop_fd >= 0) {
		close(srv->stop_fd);
		srv->stop_fd = -1;
	}
	if (srv->epoll_fd >= 0) {
		close(srv->epoll_fd);
		srv->epoll_fd = -1;
	}
	if (srv->listen_fd >= 0) {
		close(srv->listen_fd);
		srv->listen_fd = -1;
	}
	if (srv->path[0]) {
		char lock_path[EVERLIVE_IPC_PATH_MAX + 8];

		(void)unlink(srv->path);
		snprintf(lock_path, sizeof(lock_path), "%s.lock", srv->path);
		(void)unlink(lock_path);
		srv->path[0] = '\0';
	}
	if (srv->lock_fd >= 0) {
		close(srv->lock_fd);
		srv->lock_fd = -1;
	}
}

int everlive_ipc_server_fill_pollfds(const struct everlive_ipc_server *srv,
				     struct pollfd *fds, int max)
{
	int n = 0;

	if (!srv || !fds || max <= 0)
		return 0;

	if (srv->listen_fd >= 0 && n < max) {
		fds[n].fd = srv->listen_fd;
		fds[n].events = POLLIN;
		fds[n].revents = 0;
		n++;
	}

	for (unsigned int i = 0; i < EVERLIVE_IPC_SERVER_MAX_CLIENTS && n < max;
	     i++) {
		if (!__atomic_load_n(&srv->clients[i].active, __ATOMIC_ACQUIRE))
			continue;
		fds[n].fd = srv->clients[i].fd;
		fds[n].events = POLLIN;
		fds[n].revents = 0;
		n++;
	}

	return n;
}

void everlive_ipc_server_service(struct everlive_ipc_server *srv)
{
	struct pollfd pfd[1 + EVERLIVE_IPC_SERVER_MAX_CLIENTS];
	int map[1 + EVERLIVE_IPC_SERVER_MAX_CLIENTS];
	int n = 0;

	if (!srv || srv->listen_fd < 0)
		return;

	pfd[n].fd = srv->listen_fd;
	pfd[n].events = POLLIN;
	pfd[n].revents = 0;
	map[n] = -1;
	n++;

	for (unsigned int i = 0; i < EVERLIVE_IPC_SERVER_MAX_CLIENTS; i++) {
		if (!srv->clients[i].active)
			continue;
		pfd[n].fd = srv->clients[i].fd;
		pfd[n].events = POLLIN;
		pfd[n].revents = 0;
		map[n] = (int)i;
		n++;
	}

	if (n == 0 || poll(pfd, (nfds_t)n, 0) <= 0)
		return;

	for (int i = 0; i < n; i++) {
		if (!(pfd[i].revents & (POLLIN | POLLHUP | POLLERR)))
			continue;
		if (map[i] < 0)
			accept_all(srv);
		else
			client_read(srv, &srv->clients[map[i]]);
	}
}

int everlive_ipc_server_listen_fd(const struct everlive_ipc_server *srv)
{
	return srv ? srv->listen_fd : -1;
}

bool everlive_ipc_server_has_clients(const struct everlive_ipc_server *srv)
{
	if (!srv)
		return false;
	for (unsigned int i = 0; i < EVERLIVE_IPC_SERVER_MAX_CLIENTS; i++) {
		if (__atomic_load_n(&srv->clients[i].active, __ATOMIC_ACQUIRE))
			return true;
	}
	return false;
}

const char *everlive_ipc_server_socket_path(
	const struct everlive_ipc_server *srv)
{
	return srv ? srv->path : "";
}
