/* SPDX-License-Identifier: GPL-2.0-only */
/*
 * everlive_ipc_server.h — Shared UNIX-domain JSON-RPC 2.0 server transport
 *
 * Owns socket-path resolution, flock() lockfile ownership, AF_UNIX listener
 * setup, SO_PEERCRED UID verification, newline-delimited framing (64 KiB cap),
 * JSON-RPC 2.0 error/result formatting, and either a background epoll thread
 * or non-blocking poll() integration for single-loop daemons.
 */

#ifndef EVERLIVE_IPC_SERVER_H
#define EVERLIVE_IPC_SERVER_H

#include "everlive_export.h"
#include "everlive_ipc.h"

#include <poll.h>
#include <pthread.h>
#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

#define EVERLIVE_IPC_SERVER_PROTO_VERSION	1
#define EVERLIVE_IPC_SERVER_MAX_CLIENTS		8
#define EVERLIVE_IPC_SERVER_MAX_FRAME		65536U
#define EVERLIVE_IPC_SERVER_REPLY_MAX		8192U
#define EVERLIVE_IPC_SERVER_ID_MAX		48U
#define EVERLIVE_IPC_SERVER_METHOD_MAX		64U

struct everlive_ipc_server;

/*
 * Per-card method dispatch callback.
 *
 * @client_fd: Connected client descriptor (pass to send_result / send_error)
 * @id:        JSON-RPC "id" token or NULL for notifications
 * @method:    Parsed "method" string
 * @raw_json:  Full request line
 * @userdata:  Opaque pointer from struct everlive_ipc_server_config
 *
 * Return true if the callback handled @method (and sent any reply), or false
 * to let the core handle built-ins ("ping") or emit -32601 "method not found".
 */
typedef bool (*everlive_ipc_dispatch_fn)(int client_fd, const char *id,
					 const char *method,
					 const char *raw_json, void *userdata);

struct everlive_ipc_server_config {
	const char *version;
	const char *socket_override;
	const char *log_prefix;
	everlive_ipc_dispatch_fn dispatch;
	void *userdata;
};

struct everlive_ipc_client {
	int fd;
	bool active;
	bool peer_gone;
	size_t inlen;
	char inbuf[EVERLIVE_IPC_SERVER_MAX_FRAME];
};

struct everlive_ipc_server {
	int listen_fd;
	int epoll_fd;
	int stop_fd;
	int lock_fd;
	pthread_t thread;
	bool thread_started;
	bool running;
	char path[EVERLIVE_IPC_PATH_MAX];
	char version[64];
	char log_prefix[32];
	everlive_ipc_dispatch_fn dispatch;
	void *userdata;
	struct everlive_ipc_client clients[EVERLIVE_IPC_SERVER_MAX_CLIENTS];
};

/*
 * Resolve the socket path, acquire the .lock file, and bind/listen on the
 * UNIX stream socket.  Returns 0 on success or negative errno.
 */
EVERLIVE_API int everlive_ipc_server_init(
	struct everlive_ipc_server *srv,
	const struct everlive_ipc_server_config *cfg);

/*
 * Spawn the background epoll thread for an initialised server.
 * Returns 0 on success or negative errno.
 */
EVERLIVE_API int everlive_ipc_server_start_thread(
	struct everlive_ipc_server *srv);

/*
 * Stop any background thread, close all clients and the listener, and unlink
 * the socket and lock file.  Idempotent and safe on zero-initialised structs.
 */
EVERLIVE_API void everlive_ipc_server_stop(struct everlive_ipc_server *srv);

/* Non-blocking event-loop integration (alternative to start_thread). */
EVERLIVE_API int everlive_ipc_server_fill_pollfds(
	const struct everlive_ipc_server *srv, struct pollfd *fds, int max);
EVERLIVE_API void everlive_ipc_server_service(struct everlive_ipc_server *srv);

/* Inspection helpers. */
EVERLIVE_API int everlive_ipc_server_listen_fd(
	const struct everlive_ipc_server *srv);
EVERLIVE_API bool everlive_ipc_server_has_clients(
	const struct everlive_ipc_server *srv);
EVERLIVE_API const char *everlive_ipc_server_socket_path(
	const struct everlive_ipc_server *srv);

/* JSON-RPC 2.0 response writers.  Safe to call from dispatch callbacks. */
EVERLIVE_API int everlive_ipc_server_send_result(int client_fd, const char *id,
						 const char *result_json);
EVERLIVE_API int everlive_ipc_server_send_error(int client_fd, const char *id,
						int code, const char *message);

#ifdef __cplusplus
}
#endif

#endif /* EVERLIVE_IPC_SERVER_H */
