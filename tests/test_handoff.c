// SPDX-License-Identifier: GPL-2.0-only
/*
 * test_handoff.c — Cross-user card handoff protocol (everlive_handoff.c)
 *
 * Holder and requester run as two processes of the same user, which the
 * holder always authorises; the group check needs a second account and is
 * not covered here.
 */
#include "everlive_handoff.h"

#include <assert.h>
#include <errno.h>
#include <pthread.h>
#include <signal.h>
#include <stdatomic.h>
#include <stddef.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/socket.h>
#include <sys/stat.h>
#include <sys/un.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>

static atomic_bool g_requested;

static void on_request(void *user)
{
	(void)user;
	atomic_store_explicit(&g_requested, true, memory_order_relaxed);
}

static void card_name(char *buf, size_t size, const char *tag)
{
	snprintf(buf, size, "test-%s-%d", tag, (int)getpid());
}

static void sleep_ms(int ms)
{
	struct timespec ts = { ms / 1000, (ms % 1000) * 1000000L };

	nanosleep(&ts, NULL);
}

static int connect_retry(const char *card, struct everlive_handoff_peer *peer)
{
	int fd = -ENOENT;

	for (int i = 0; i < 200 && fd == -ENOENT; i++) {
		fd = everlive_handoff_connect(card, peer);
		if (fd == -ENOENT)
			sleep_ms(10);
	}
	return fd;
}

/*
 * Holder process.  Serves @card in @role, yields when asked, then (engines
 * only) waits for the requester to finish and reports it through the exit
 * status: 0 = saw the requester leave, 3 = never asked, 4 = no lease.
 */
static pid_t spawn_holder(const char *card, const char *access_node, int role,
			  int linger_ms)
{
	pid_t pid;

	atomic_store_explicit(&g_requested, false, memory_order_relaxed);
	pid = fork();

	assert(pid >= 0);
	if (pid != 0)
		return pid;

	struct everlive_handoff h;

	if (everlive_handoff_init(&h, card) < 0)
		_exit(2);
	if (everlive_handoff_serve(&h, access_node, role, on_request, NULL) < 0) {
		everlive_handoff_destroy(&h);
		_exit(2);
	}
	for (int i = 0;
	     i < linger_ms / 10 &&
	     !atomic_load_explicit(&g_requested, memory_order_relaxed); i++)
		sleep_ms(10);
	if (!atomic_load_explicit(&g_requested, memory_order_relaxed)) {
		everlive_handoff_destroy(&h);
		_exit(3);
	}
	if (role == EVERLIVE_HANDOFF_ROLE_KEEPER) {
		/* A keeper yields by exiting; stop the server thread first so
		 * TSan does not report the intentional process exit as a leak. */
		everlive_handoff_destroy(&h);
		_exit(0);
	}

	struct everlive_handoff_peer peer;
	int fd;

	if (!everlive_handoff_pending(&h, &peer) || peer.uid != getuid()) {
		everlive_handoff_destroy(&h);
		_exit(5);
	}
	fd = everlive_handoff_release(&h);
	everlive_handoff_destroy(&h);
	if (fd < 0)
		_exit(4);
	for (int i = 0; i < 500; i++) {
		if (everlive_handoff_wait(fd, 10))
			_exit(0);
	}
	_exit(6);
}

static int reap(pid_t pid)
{
	int status = 0;

	assert(waitpid(pid, &status, 0) == pid);
	assert(WIFEXITED(status));
	return WEXITSTATUS(status);
}

static void test_no_holder(void)
{
	char card[64];

	card_name(card, sizeof(card), "none");
	assert(everlive_handoff_connect(card, NULL) == -ENOENT);
}

static void test_engine_yields_to_take(void)
{
	struct everlive_handoff_peer holder;
	char card[64];
	pid_t pid;
	int fd;

	card_name(card, sizeof(card), "take");
	pid = spawn_holder(card, NULL, EVERLIVE_HANDOFF_ROLE_ENGINE, 3000);
	fd = connect_retry(card, &holder);
	assert(fd >= 0);
	assert(holder.uid == getuid());
	assert(holder.pid == pid);
	assert(holder.name[0] != '\0');

	assert(everlive_handoff_request(fd, false, 3000) ==
	       EVERLIVE_HANDOFF_RELEASED);
	/* The name is free again for the new holder. */
	assert(everlive_handoff_connect(card, NULL) == -ENOENT);
	/* The paused engine is still there, waiting on the lease. */
	assert(everlive_handoff_wait(fd, 50) == 0);

	close(fd);
	assert(reap(pid) == 0);
}

static void test_engine_refuses_resume(void)
{
	char card[64];
	pid_t pid;
	int fd;

	card_name(card, sizeof(card), "resume");
	pid = spawn_holder(card, NULL, EVERLIVE_HANDOFF_ROLE_ENGINE, 300);
	fd = connect_retry(card, NULL);
	assert(fd >= 0);

	assert(everlive_handoff_request(fd, true, 3000) == -EBUSY);
	/* Still capturing: the watch stays quiet until the holder exits. */
	assert(everlive_handoff_wait(fd, 50) == 0);
	assert(reap(pid) == 3);
	assert(everlive_handoff_wait(fd, 1000) == 1);
	close(fd);
}

static void test_keeper_yields_to_resume(void)
{
	char card[64];
	pid_t pid;
	int fd;

	card_name(card, sizeof(card), "keeper");
	pid = spawn_holder(card, NULL, EVERLIVE_HANDOFF_ROLE_KEEPER, 3000);
	fd = connect_retry(card, NULL);
	assert(fd >= 0);

	assert(everlive_handoff_request(fd, true, 3000) ==
	       EVERLIVE_HANDOFF_GONE);
	close(fd);
	assert(reap(pid) == 0);
}

static void test_garbage_is_ignored(void)
{
	char card[64];
	pid_t pid;
	int fd;

	card_name(card, sizeof(card), "junk");
	pid = spawn_holder(card, NULL, EVERLIVE_HANDOFF_ROLE_ENGINE, 400);
	fd = connect_retry(card, NULL);
	assert(fd >= 0);
	assert(write(fd, "GIVE ME THE CARD\n", 17) == 17);
	/* Dropped without yielding. */
	assert(everlive_handoff_wait(fd, 1000) == 1);
	close(fd);
	assert(reap(pid) == 3);
}

/*
 * A foreign UID that cannot open the VFIO node must be refused before the
 * request reaches the holder.  Only root can switch credentials, so the test
 * is skipped for ordinary developers; the same-UID path is covered above.
 */
static void test_access_node_denied(void)
{
	char card[64];
	char node[] = "/tmp/everlive-handoff-node-XXXXXX";
	pid_t pid;
	int status = 0;
	int node_fd;

	printf("[*] Handoff access_node denial...\n");
	if (geteuid() != 0) {
		printf("    (skipped: requires root to requester as a foreign UID)\n");
		return;
	}

	node_fd = mkstemp(node);
	assert(node_fd >= 0);
	close(node_fd);
	assert(chmod(node, 0000) == 0);

	card_name(card, sizeof(card), "deny");
	pid = spawn_holder(card, node, EVERLIVE_HANDOFF_ROLE_ENGINE, 3000);

	pid_t req = fork();

	assert(req >= 0);
	if (req == 0) {
		struct everlive_handoff_peer holder;
		int rfd;

		if (setgid(65534) != 0 || setuid(65534) != 0)
			_exit(2);
		rfd = connect_retry(card, &holder);
		if (rfd < 0)
			_exit(3);
		if (everlive_handoff_request(rfd, false, 3000) != -EACCES)
			_exit(4);
		close(rfd);
		_exit(0);
	}

	assert(waitpid(req, &status, 0) == req);
	assert(WIFEXITED(status));
	assert(WEXITSTATUS(status) == 0);
	assert(reap(pid) == 3);
	assert(unlink(node) == 0);
	printf("    [PASS] unprivileged requester received DENIED\n");
}

/*
 * Two connections are opened before either request is sent.  The holder
 * serves exactly one, then releases the card; the queued second client must
 * see its connection go away instead of blocking forever.
 */
static void test_concurrent_clients(void)
{
	struct everlive_handoff_peer holder;
	char card[64];
	pid_t pid;
	int first;
	int second;

	printf("[*] Handoff concurrent requesters...\n");
	card_name(card, sizeof(card), "race");
	pid = spawn_holder(card, NULL, EVERLIVE_HANDOFF_ROLE_ENGINE, 3000);

	first = connect_retry(card, &holder);
	assert(first >= 0);
	second = connect_retry(card, NULL);
	assert(second >= 0);

	assert(everlive_handoff_request(first, false, 3000) ==
	       EVERLIVE_HANDOFF_RELEASED);
	assert(everlive_handoff_request(second, false, 3000) == -EAGAIN);

	close(first);
	close(second);
	assert(reap(pid) == 0);
}

/* Bind the same abstract socket name the holder uses. */
static socklen_t handoff_test_addr(struct sockaddr_un *addr, const char *card)
{
	int n;

	memset(addr, 0, sizeof(*addr));
	addr->sun_family = AF_UNIX;
	n = snprintf(addr->sun_path + 1, sizeof(addr->sun_path) - 1,
		     "everlive-handoff-%s", card);
	assert(n > 0 && (size_t)n < sizeof(addr->sun_path) - 1);
	return (socklen_t)(offsetof(struct sockaddr_un, sun_path) + 1 + (size_t)n);
}

/*
 * Run the holder in the test process itself.  Every other test forks the
 * holder, which also means gcov cannot flush the holder-side execution when
 * the child calls _exit(); this case keeps those paths in the parent.
 */
static void test_serve_in_parent(void)
{
	struct everlive_handoff h;
	struct everlive_handoff_peer peer;
	char card[64];
	pid_t pid;
	int lease;
	int fd;

	printf("[*] Handoff holder served from the test process...\n");
	card_name(card, sizeof(card), "serve");
	atomic_store_explicit(&g_requested, false, memory_order_relaxed);
	assert(everlive_handoff_init(&h, card) == 0);
	assert(strcmp(everlive_handoff_card_id(&h), card) == 0);
	assert(everlive_handoff_serve(&h, NULL, EVERLIVE_HANDOFF_ROLE_ENGINE,
				      on_request, NULL) == 0);

	pid = fork();
	assert(pid >= 0);
	if (pid == 0) {
		struct everlive_handoff_peer holder;

		fd = connect_retry(card, &holder);
		if (fd < 0)
			_exit(2);
		if (everlive_handoff_request(fd, false, 3000) !=
		    EVERLIVE_HANDOFF_RELEASED)
			_exit(3);
		close(fd);
		_exit(0);
	}

	for (int i = 0; i < 500; i++) {
		if (atomic_load_explicit(&g_requested, memory_order_relaxed))
			break;
		sleep_ms(10);
	}
	assert(atomic_load_explicit(&g_requested, memory_order_relaxed));
	assert(everlive_handoff_pending(&h, &peer));
	assert(peer.uid == getuid());

	lease = everlive_handoff_release(&h);
	assert(lease >= 0);
	assert(everlive_handoff_wait(lease, 3000) == 1);
	close(lease);

	assert(reap(pid) == 0);
	everlive_handoff_destroy(&h);
}

/*
 * A stale/other process may still hold the abstract name when the holder
 * starts.  The holder must retry the bind instead of giving up, and start
 * serving as soon as the name becomes free.
 */
static void test_rebind_after_busy_name(void)
{
	struct sockaddr_un addr;
	socklen_t addr_len;
	char card[64];
	int ready[2];
	int release[2];
	pid_t fake;
	pid_t holder;
	int fd;
	char byte;

	printf("[*] Handoff bind retry after a busy abstract name...\n");
	card_name(card, sizeof(card), "busy");
	addr_len = handoff_test_addr(&addr, card);
	assert(pipe(ready) == 0);
	assert(pipe(release) == 0);

	fake = fork();
	assert(fake >= 0);
	if (fake == 0) {
		int lfd = socket(AF_UNIX, SOCK_STREAM | SOCK_CLOEXEC, 0);

		close(ready[0]);
		close(release[1]);
		if (lfd < 0 || bind(lfd, (struct sockaddr *)&addr, addr_len) < 0 ||
		    listen(lfd, 4) < 0)
			_exit(2);
		if (write(ready[1], "r", 1) != 1)
			_exit(3);
		if (read(release[0], &byte, 1) < 0)
			_exit(4);
		close(lfd);
		_exit(0);
	}

	close(ready[1]);
	close(release[0]);
	assert(read(ready[0], &byte, 1) == 1);
	close(ready[0]);

	/* The holder forks while the name is held, so it must retry. */
	holder = spawn_holder(card, NULL, EVERLIVE_HANDOFF_ROLE_ENGINE, 3000);

	/* The first connection still reaches the fake owner. */
	fd = connect_retry(card, NULL);
	assert(fd >= 0);
	close(fd);

	assert(write(release[1], "x", 1) == 1);
	close(release[1]);
	assert(reap(fake) == 0);

	/* Once the name is free the retry loop binds it and the real holder
	 * answers. */
	fd = connect_retry(card, NULL);
	assert(fd >= 0);
	close(fd);

	assert(reap(holder) == 3);
}

static void test_state_file(void)
{
	struct everlive_handoff_peer holder = { .uid = 1234, .pid = 1 };
	char dir[] = "/tmp/everlive-handoff-test-XXXXXX";
	char path[256];
	char link[300];
	char victim[300];
	char line[128];
	bool saw_holder = false;
	struct stat st;
	FILE *f;

	assert(mkdtemp(dir) != NULL);
	setenv("XDG_RUNTIME_DIR", dir, 1);
	snprintf(holder.name, sizeof(holder.name), "someone");

	assert(everlive_handoff_state_write("0000:01:00.0", &holder) == 0);
	assert(everlive_handoff_state_path(path, sizeof(path)) == 0);
	f = fopen(path, "r");
	assert(f != NULL);
	while (fgets(line, sizeof(line), f)) {
		if (strcmp(line, "holder=someone\n") == 0)
			saw_holder = true;
	}
	fclose(f);
	assert(saw_holder);

	/* Rewriting over a stale marker (dead pid) must succeed. */
	f = fopen(path, "w");
	assert(f != NULL);
	fputs("pid=999999\nholder=ghost\n", f);
	fclose(f);
	assert(everlive_handoff_state_write("0000:01:00.0", &holder) == 0);
	f = fopen(path, "r");
	assert(f != NULL);
	saw_holder = false;
	while (fgets(line, sizeof(line), f)) {
		if (strcmp(line, "holder=someone\n") == 0)
			saw_holder = true;
	}
	fclose(f);
	assert(saw_holder);

	everlive_handoff_state_clear();
	assert(access(path, F_OK) != 0);

	/* A symlinked state path must be replaced, never followed. */
	snprintf(link, sizeof(link), "%s.link", path);
	snprintf(victim, sizeof(victim), "%s/victim", dir);
	f = fopen(victim, "w");
	assert(f != NULL);
	fputs("untouched\n", f);
	fclose(f);
	assert(symlink(victim, link) == 0);
	assert(rename(link, path) == 0);
	assert(everlive_handoff_state_write("0000:01:00.0", &holder) == 0);
	assert(lstat(path, &st) == 0);
	assert(S_ISREG(st.st_mode));
	f = fopen(victim, "r");
	assert(f != NULL);
	assert(fgets(line, sizeof(line), f) != NULL);
	assert(strcmp(line, "untouched\n") == 0);
	fclose(f);

	everlive_handoff_state_clear();
	assert(unlink(victim) == 0);
	assert(rmdir(dir) == 0);
}

static void test_init_destroy_validation(void)
{
	struct everlive_handoff h;
	struct everlive_handoff uninit = { 0 };
	char long_id[EVERLIVE_HANDOFF_CARD_ID_MAX + 8];
	char card[64];

	printf("[*] Handoff handle init/destroy validation...\n");
	assert(everlive_handoff_init(NULL, "0000:01:00.0") == -EINVAL);
	assert(everlive_handoff_init(&h, NULL) == -EINVAL);
	assert(everlive_handoff_init(&h, "") == -EINVAL);

	memset(long_id, 'a', sizeof(long_id) - 1);
	long_id[sizeof(long_id) - 1] = '\0';
	assert(everlive_handoff_init(&h, long_id) == -ENAMETOOLONG);

	/* Operations on NULL or zero-initialized handles are safe no-ops/errors. */
	assert(everlive_handoff_card_id(NULL) == NULL);
	assert(everlive_handoff_card_id(&uninit) == NULL);
	assert(everlive_handoff_serve(NULL, NULL, EVERLIVE_HANDOFF_ROLE_ENGINE,
				      NULL, NULL) == -EINVAL);
	assert(everlive_handoff_serve(&uninit, NULL,
				      EVERLIVE_HANDOFF_ROLE_ENGINE,
				      NULL, NULL) == -EINVAL);
	assert(!everlive_handoff_pending(NULL, NULL));
	assert(!everlive_handoff_pending(&uninit, NULL));
	assert(everlive_handoff_release(NULL) == -1);
	assert(everlive_handoff_release(&uninit) == -1);
	everlive_handoff_stop(NULL);
	everlive_handoff_stop(&uninit);
	everlive_handoff_destroy(NULL);
	everlive_handoff_destroy(&uninit);

	card_name(card, sizeof(card), "val");
	assert(everlive_handoff_init(&h, card) == 0);
	assert(strcmp(everlive_handoff_card_id(&h), card) == 0);
	assert(everlive_handoff_serve(&h, NULL, 99, NULL, NULL) == -EINVAL);

	/* Double serve is idempotent; stop allows re-serve on the same handle. */
	assert(everlive_handoff_serve(&h, NULL, EVERLIVE_HANDOFF_ROLE_ENGINE,
				      NULL, NULL) == 0);
	assert(everlive_handoff_serve(&h, NULL, EVERLIVE_HANDOFF_ROLE_ENGINE,
				      NULL, NULL) == 0);
	everlive_handoff_stop(&h);
	assert(everlive_handoff_serve(&h, NULL, EVERLIVE_HANDOFF_ROLE_KEEPER,
				      NULL, NULL) == 0);

	/* Double destroy is safe and clears card_id. */
	everlive_handoff_destroy(&h);
	assert(everlive_handoff_card_id(&h) == NULL);
	everlive_handoff_destroy(&h);
}

struct card_slot {
	atomic_int hits;
};

static void on_slot_request(void *user)
{
	struct card_slot *slot = user;

	atomic_fetch_add_explicit(&slot->hits, 1, memory_order_relaxed);
}

struct req_thread_args {
	const char *card;
	bool resume;
	int expected_rc;
	int fd_out;
};

static void *requester_thread(void *arg)
{
	struct req_thread_args *r = arg;
	struct everlive_handoff_peer holder;
	int fd;
	int rc;

	fd = connect_retry(r->card, &holder);
	assert(fd >= 0);
	assert(holder.uid == getuid());
	assert(holder.pid == getpid());

	rc = everlive_handoff_request(fd, r->resume, 3000);
	assert(rc == r->expected_rc);
	r->fd_out = fd;
	return NULL;
}

static void test_two_handles_same_process(void)
{
	struct everlive_handoff ha;
	struct everlive_handoff hb;
	struct card_slot slot_a = { 0 };
	struct card_slot slot_b = { 0 };
	char card_a[64];
	char card_b[64];
	struct everlive_handoff_peer peer;
	struct req_thread_args req_a;
	struct req_thread_args req_b;
	pthread_t ta;
	pthread_t tb;
	int watch_b;
	int lease_a;
	int lease_b;
	int rc;

	printf("[*] Two handoff handles in one process...\n");
	card_name(card_a, sizeof(card_a), "multi-a");
	card_name(card_b, sizeof(card_b), "multi-b");

	assert(everlive_handoff_init(&ha, card_a) == 0);
	assert(everlive_handoff_init(&hb, card_b) == 0);
	assert(everlive_handoff_serve(&ha, NULL, EVERLIVE_HANDOFF_ROLE_ENGINE,
				      on_slot_request, &slot_a) == 0);
	assert(everlive_handoff_serve(&hb, NULL, EVERLIVE_HANDOFF_ROLE_ENGINE,
				      on_slot_request, &slot_b) == 0);

	/* Register a resume watcher on card_b; it must stay BUSY while card_a yields. */
	watch_b = connect_retry(card_b, NULL);
	assert(watch_b >= 0);
	assert(everlive_handoff_request(watch_b, true, 3000) == -EBUSY);

	/* Take card_a: only slot_a fires, and card_b stays completely untouched. */
	req_a = (struct req_thread_args){
		.card = card_a,
		.resume = false,
		.expected_rc = EVERLIVE_HANDOFF_RELEASED,
		.fd_out = -1,
	};
	rc = pthread_create(&ta, NULL, requester_thread, &req_a);
	assert(rc == 0);

	for (int i = 0; i < 500; i++) {
		if (atomic_load_explicit(&slot_a.hits, memory_order_relaxed) > 0)
			break;
		sleep_ms(10);
	}
	assert(atomic_load_explicit(&slot_a.hits, memory_order_relaxed) == 1);
	assert(atomic_load_explicit(&slot_b.hits, memory_order_relaxed) == 0);
	assert(everlive_handoff_pending(&ha, &peer));
	assert(peer.uid == getuid());
	assert(!everlive_handoff_pending(&hb, NULL));

	lease_a = everlive_handoff_release(&ha);
	assert(lease_a >= 0);
	rc = pthread_join(ta, NULL);
	assert(rc == 0);
	assert(req_a.fd_out >= 0);

	/* card_a's socket name is free; card_b and its watcher are still live. */
	assert(everlive_handoff_connect(card_a, NULL) == -ENOENT);
	assert(everlive_handoff_wait(watch_b, 30) == 0);

	close(req_a.fd_out);
	assert(everlive_handoff_wait(lease_a, 3000) == 1);
	close(lease_a);

	/* Now take card_b: only slot_b fires, and watch_b sees EOF on release. */
	req_b = (struct req_thread_args){
		.card = card_b,
		.resume = false,
		.expected_rc = EVERLIVE_HANDOFF_RELEASED,
		.fd_out = -1,
	};
	rc = pthread_create(&tb, NULL, requester_thread, &req_b);
	assert(rc == 0);

	for (int i = 0; i < 500; i++) {
		if (atomic_load_explicit(&slot_b.hits, memory_order_relaxed) > 0)
			break;
		sleep_ms(10);
	}
	assert(atomic_load_explicit(&slot_b.hits, memory_order_relaxed) == 1);
	assert(everlive_handoff_pending(&hb, NULL));

	lease_b = everlive_handoff_release(&hb);
	assert(lease_b >= 0);
	rc = pthread_join(tb, NULL);
	assert(rc == 0);
	assert(req_b.fd_out >= 0);
	assert(everlive_handoff_wait(watch_b, 3000) == 1);
	close(watch_b);
	close(req_b.fd_out);
	assert(everlive_handoff_wait(lease_b, 3000) == 1);
	close(lease_b);

	/*
	 * Re-serve both handles simultaneously with mixed roles (card_a as
	 * ENGINE, card_b as KEEPER) and hand off both concurrently.
	 */
	atomic_store_explicit(&slot_a.hits, 0, memory_order_relaxed);
	atomic_store_explicit(&slot_b.hits, 0, memory_order_relaxed);
	assert(everlive_handoff_serve(&ha, NULL, EVERLIVE_HANDOFF_ROLE_ENGINE,
				      on_slot_request, &slot_a) == 0);
	assert(everlive_handoff_serve(&hb, NULL, EVERLIVE_HANDOFF_ROLE_KEEPER,
				      on_slot_request, &slot_b) == 0);

	req_a = (struct req_thread_args){
		.card = card_a,
		.resume = false,
		.expected_rc = EVERLIVE_HANDOFF_RELEASED,
		.fd_out = -1,
	};
	req_b = (struct req_thread_args){
		.card = card_b,
		.resume = true,
		.expected_rc = EVERLIVE_HANDOFF_GONE,
		.fd_out = -1,
	};
	rc = pthread_create(&ta, NULL, requester_thread, &req_a);
	assert(rc == 0);
	rc = pthread_create(&tb, NULL, requester_thread, &req_b);
	assert(rc == 0);

	for (int i = 0; i < 500; i++) {
		if (atomic_load_explicit(&slot_a.hits, memory_order_relaxed) > 0 &&
		    atomic_load_explicit(&slot_b.hits, memory_order_relaxed) > 0)
			break;
		sleep_ms(10);
	}
	assert(atomic_load_explicit(&slot_a.hits, memory_order_relaxed) == 1);
	assert(atomic_load_explicit(&slot_b.hits, memory_order_relaxed) == 1);

	lease_a = everlive_handoff_release(&ha);
	assert(lease_a >= 0);
	everlive_handoff_stop(&hb);

	rc = pthread_join(ta, NULL);
	assert(rc == 0);
	rc = pthread_join(tb, NULL);
	assert(rc == 0);
	close(req_a.fd_out);
	close(req_b.fd_out);
	assert(everlive_handoff_wait(lease_a, 3000) == 1);
	close(lease_a);

	everlive_handoff_destroy(&ha);
	everlive_handoff_destroy(&hb);
}

static void test_per_card_state_files(void)
{
	struct everlive_handoff_peer alice = { .uid = 1001, .pid = 1 };
	struct everlive_handoff_peer bob = { .uid = 1002, .pid = 2 };
	char dir[] = "/tmp/everlive-handoff-multi-XXXXXX";
	char def_path[256];
	char path_null[256];
	char path_empty[256];
	char path_a[256];
	char path_b[256];
	char line[128];
	bool saw_holder;
	FILE *f;

	printf("[*] Per-card paused-state marker files...\n");
	assert(mkdtemp(dir) != NULL);
	setenv("XDG_RUNTIME_DIR", dir, 1);

	snprintf(alice.name, sizeof(alice.name), "alice");
	snprintf(bob.name, sizeof(bob.name), "bob");

	assert(everlive_handoff_state_path(def_path, sizeof(def_path)) == 0);
	assert(everlive_handoff_state_path_for(NULL, path_null,
					       sizeof(path_null)) == 0);
	assert(everlive_handoff_state_path_for("", path_empty,
					       sizeof(path_empty)) == 0);
	assert(strcmp(def_path, path_null) == 0);
	assert(strcmp(def_path, path_empty) == 0);

	assert(everlive_handoff_state_path_for("0000:01:00.0", path_a,
					       sizeof(path_a)) == 0);
	assert(everlive_handoff_state_path_for("0000:02:00.0", path_b,
					       sizeof(path_b)) == 0);
	assert(strcmp(path_a, path_b) != 0);
	assert(strcmp(path_a, def_path) != 0);

	assert(everlive_handoff_state_path_for("../x", path_a,
					       sizeof(path_a)) == -EINVAL);
	assert(everlive_handoff_state_path_for("a/b", path_a,
					       sizeof(path_a)) == -EINVAL);
	assert(everlive_handoff_state_path_for(".", path_a,
					       sizeof(path_a)) == -EINVAL);
	assert(everlive_handoff_state_path_for("..", path_a,
					       sizeof(path_a)) == -EINVAL);

	assert(everlive_handoff_state_write_for("0000:01:00.0", &alice) == 0);
	assert(everlive_handoff_state_write_for("0000:02:00.0", &bob) == 0);

	f = fopen(path_a, "r");
	assert(f != NULL);
	saw_holder = false;
	while (fgets(line, sizeof(line), f)) {
		if (strcmp(line, "holder=alice\n") == 0)
			saw_holder = true;
	}
	fclose(f);
	assert(saw_holder);

	f = fopen(path_b, "r");
	assert(f != NULL);
	saw_holder = false;
	while (fgets(line, sizeof(line), f)) {
		if (strcmp(line, "holder=bob\n") == 0)
			saw_holder = true;
	}
	fclose(f);
	assert(saw_holder);

	everlive_handoff_state_clear_for("0000:01:00.0");
	assert(access(path_a, F_OK) != 0);
	assert(access(path_b, F_OK) == 0);

	everlive_handoff_state_clear_for("0000:02:00.0");
	assert(access(path_b, F_OK) != 0);
	assert(rmdir(dir) == 0);
}

int main(void)
{
	signal(SIGPIPE, SIG_IGN);

	test_no_holder();
	test_engine_yields_to_take();
	test_engine_refuses_resume();
	test_keeper_yields_to_resume();
	test_garbage_is_ignored();
	test_access_node_denied();
	test_concurrent_clients();
	test_serve_in_parent();
	test_rebind_after_busy_name();
	test_state_file();
	test_init_destroy_validation();
	test_two_handles_same_process();
	test_per_card_state_files();

	printf("test_handoff: OK\n");
	return 0;
}
