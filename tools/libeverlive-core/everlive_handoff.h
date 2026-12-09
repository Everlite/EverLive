/* SPDX-License-Identifier: GPL-2.0-only */
/*
 * everlive_handoff.h — Cross-user capture card handoff
 *
 * VFIO gives a card to exactly one process.  When two users on the same
 * machine both want to capture, the second one would otherwise have to ask
 * the first to shut everything down by hand.  This module lets whichever
 * process holds the card be asked to release it:
 *
 *   - The holder listens on an abstract Unix socket named after the card
 *     ("everlive-handoff-<pci bdf>").  Abstract names need no shared
 *     directory and vanish with the process.
 *   - A requester connects and sends one line.  The holder checks the peer
 *     with SO_PEERCRED / SO_PEERGROUPS: only users who could open the card's
 *     VFIO node themselves may ask.
 *   - An engine that yields keeps the connection open.  The requester holds
 *     its end for as long as it captures, so EOF on that connection — clean
 *     exit or crash alike — tells the paused engine the card is free again.
 *
 * Two request modes exist.  "take" is a user starting capture: an engine
 * yields to it.  "resume" is a paused engine coming back by itself: an engine
 * that is actively capturing refuses it and the caller keeps waiting, so an
 * automatic resume never interrupts somebody else's session.  An idle keeper
 * (LED daemon) yields to both by exiting.
 *
 * Wire format, newline-terminated ASCII:
 *
 *     requester: EVERLIVE-HANDOFF 1 take|resume
 *     holder:    OK          then later RELEASED (or EOF when it exits)
 *                BUSY        resume refused; connection stays open as a watch
 *                DENIED      peer may not access the card
 */
#ifndef EVERLIVE_HANDOFF_H
#define EVERLIVE_HANDOFF_H


#include "everlive_export.h"
#include <pthread.h>
#include <stdbool.h>
#include <stddef.h>
#include <sys/types.h>

#ifdef __cplusplus
extern "C" {
#endif

#define EVERLIVE_HANDOFF_CARD_ID_MAX	64
#define EVERLIVE_HANDOFF_MAX_WATCHERS	8
#define EVERLIVE_HANDOFF_STATE_NAME	"everlive.paused"

enum everlive_handoff_role {
	/* Active capture: yields to "take", refuses "resume". */
	EVERLIVE_HANDOFF_ROLE_ENGINE = 0,
	/* Idle holder (LED keeper): yields to every request. */
	EVERLIVE_HANDOFF_ROLE_KEEPER = 1,
};

/* everlive_handoff_request() results (>= 0); errors are negative errno. */
#define EVERLIVE_HANDOFF_RELEASED	0	/* card free; fd is the lease */
#define EVERLIVE_HANDOFF_GONE		1	/* card free; holder exited */

struct everlive_handoff_peer {
	unsigned int uid;
	int pid;
	char name[64];	/* login name, or "uid <n>" */
};

/*
 * Called once from the handoff thread when a request has been accepted.
 * Keep it async-safe in spirit: set a flag and return.
 */
typedef void (*everlive_handoff_cb)(void *user);

/* Per-card holder state; callers must treat fields as private. */
struct everlive_handoff {
	pthread_mutex_t lock;
	bool initialized;
	pthread_t thread;
	bool thread_running;
	int listen_fd;
	int wake_fd;
	int role;
	char card_id[EVERLIVE_HANDOFF_CARD_ID_MAX];
	bool have_node;
	bool node_any;
	bool node_group;
	gid_t node_gid;
	everlive_handoff_cb cb;
	void *user;
	int pending_fd;
	struct everlive_handoff_peer pending_peer;
	int watchers[EVERLIVE_HANDOFF_MAX_WATCHERS];
	unsigned int nr_watchers;
};

/* ---- Holder side ------------------------------------------------------ */

/**
 * everlive_handoff_init - Initialise a per-card handoff handle
 * @h: Handle to initialise
 * @card_id: Stable card identifier (PCI BDF)
 *
 * Returns 0, -EINVAL for invalid arguments, or -ENAMETOOLONG if @card_id
 * exceeds the socket or buffer limit.
 */
EVERLIVE_API int everlive_handoff_init(struct everlive_handoff *h, const char *card_id);

/**
 * everlive_handoff_destroy - Stop serving and release handle resources
 * @h: Handle previously passed to everlive_handoff_init()
 *
 * Safe to call on an uninitialised or already-destroyed handle, or NULL.
 */
EVERLIVE_API void everlive_handoff_destroy(struct everlive_handoff *h);

/**
 * everlive_handoff_card_id - Return the card identifier bound to @h
 * @h: Initialised handoff handle
 *
 * Returns the NUL-terminated card id, or NULL when @h is NULL/uninitialised.
 */
EVERLIVE_API const char *everlive_handoff_card_id(const struct everlive_handoff *h);

/**
 * everlive_handoff_serve - Start answering handoff requests for a card
 * @h: Initialised handoff handle
 * @access_node: Device node whose permissions decide who may ask
 *               (e.g. "/dev/vfio/30"); NULL restricts to the own UID
 * @role: enum everlive_handoff_role
 * @cb: Invoked when a request was accepted
 * @user: Opaque pointer for @cb
 *
 * If the socket name is still held (a predecessor that is shutting down),
 * the thread keeps retrying once per second.  Returns 0 or a negative errno;
 * a failure only means this process cannot be asked to yield.
 */
EVERLIVE_API int everlive_handoff_serve(struct everlive_handoff *h, const char *access_node,
			   int role, everlive_handoff_cb cb, void *user);

/**
 * everlive_handoff_pending - True once a request has been accepted
 * @h: Initialised handoff handle
 * @peer: Optional; receives the requester's identity
 */
EVERLIVE_API bool everlive_handoff_pending(struct everlive_handoff *h,
			      struct everlive_handoff_peer *peer);

/**
 * everlive_handoff_release - Tell the requester the card is free
 * @h: Initialised handoff handle
 *
 * Call after the hardware has been closed.  Frees the socket name for the
 * new holder and returns the connection to the requester (wait on it with
 * everlive_handoff_wait()), or -1 when no request was pending.
 */
EVERLIVE_API int everlive_handoff_release(struct everlive_handoff *h);

/**
 * everlive_handoff_stop - Stop serving and drop every connection
 * @h: Initialised handoff handle
 *
 * Safe to call when never started and safe to call twice.
 */
EVERLIVE_API void everlive_handoff_stop(struct everlive_handoff *h);

/* ---- Requester side --------------------------------------------------- */

/**
 * everlive_handoff_connect - Find the current holder of a card
 *
 * Returns a connected fd and fills @holder, -ENOENT when nobody is
 * listening, or another negative errno.
 */
EVERLIVE_API int everlive_handoff_connect(const char *card_id,
			     struct everlive_handoff_peer *holder);

/**
 * everlive_handoff_request - Ask the holder to release the card
 * @fd: From everlive_handoff_connect()
 * @resume: Use the non-preempting "resume" mode
 * @timeout_ms: How long to wait for the release after it was accepted
 *
 * Returns
 *   EVERLIVE_HANDOFF_RELEASED  keep @fd open for as long as the card is used
 *   EVERLIVE_HANDOFF_GONE      holder exited; close @fd
 *   -EBUSY      resume refused; @fd stays valid, EOF on it means "try again"
 *   -EACCES     not permitted
 *   -EAGAIN     holder is already yielding to someone else, or went away
 *   -ETIMEDOUT  holder accepted but did not release in time
 * The caller closes @fd in every case except RELEASED and -EBUSY.
 */
EVERLIVE_API int everlive_handoff_request(int fd, bool resume, int timeout_ms);

/**
 * everlive_handoff_wait - Wait for the other end of a handoff connection
 *
 * Returns 1 when the peer is gone, 0 on timeout or when interrupted by a
 * signal (so callers can re-check their flags).
 */
EVERLIVE_API int everlive_handoff_wait(int fd, int timeout_ms);

/* ---- Paused-state marker for UIs --------------------------------------- */

/*
 * A paused engine publishes <runtime_dir>/everlive.paused (or
 * <runtime_dir>/everlive.paused.<card_id> via the _for helpers) so the
 * Control Hub can show who has the card and offer to take it back (SIGUSR1
 * to @pid).
 */
EVERLIVE_API int everlive_handoff_state_path(char *buf, size_t size);
int everlive_handoff_state_write(const char *card_id,
				 const struct everlive_handoff_peer *holder);
EVERLIVE_API void everlive_handoff_state_clear(void);

EVERLIVE_API int everlive_handoff_state_path_for(const char *card_id, char *buf,
				    size_t size);
EVERLIVE_API int everlive_handoff_state_write_for(const char *card_id,
				     const struct everlive_handoff_peer *holder);
EVERLIVE_API void everlive_handoff_state_clear_for(const char *card_id);

#ifdef __cplusplus
}
#endif

#endif /* EVERLIVE_HANDOFF_H */
