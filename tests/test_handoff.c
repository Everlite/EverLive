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

	if (everlive_handoff_serve(card, access_node, role, on_request, NULL) < 0)
		_exit(2);
	for (int i = 0;
	     i < linger_ms / 10 &&
	     !atomic_load_explicit(&g_requested, memory_order_relaxed); i++)
		sleep_ms(10);
	if (!atomic_load_explicit(&g_requested, memory_order_relaxed)) {
		everlive_handoff_stop();
		_exit(3);
	}
	if (role == EVERLIVE_HANDOFF_ROLE_KEEPER) {
		/* A keeper yields by exiting; stop the server thread first so
		 * TSan does not report the intentional process exit as a leak. */
		everlive_handoff_stop();
		_exit(0);
	}

	struct everlive_handoff_peer peer;
	int fd;

	if (!everlive_handoff_pending(&peer) || peer.uid != getuid())
		_exit(5);
	fd = everlive_handoff_release();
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
	struct everlive_handoff_peer peer;
	char card[64];
	pid_t pid;
	int lease;
	int fd;

	printf("[*] Handoff holder served from the test process...\n");
	card_name(card, sizeof(card), "serve");
	atomic_store_explicit(&g_requested, false, memory_order_relaxed);
	assert(everlive_handoff_serve(card, NULL, EVERLIVE_HANDOFF_ROLE_ENGINE,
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
	assert(everlive_handoff_pending(&peer));
	assert(peer.uid == getuid());

	lease = everlive_handoff_release();
	assert(lease >= 0);
	assert(everlive_handoff_wait(lease, 3000) == 1);
	close(lease);

	assert(reap(pid) == 0);
	everlive_handoff_stop();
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

	printf("test_handoff: OK\n");
	return 0;
}
