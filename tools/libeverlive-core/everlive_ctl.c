/* SPDX-License-Identifier: GPL-2.0-only */
/*
 * everlive_ctl.c — Unified Control & Diagnostic CLI for EverLive Capture Cards
 */

#include "everlive_card.h"
#include "everlive_card_registry.h"
#include "everlive_ctl.h"
#include "everlive_doctor.h"
#include "everlive_ipc.h"

#include <dirent.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>
#include <limits.h>
#include <errno.h>
#include <fcntl.h>
#include <sys/socket.h>
#include <sys/un.h>
#include <sys/wait.h>

static int ctl_connect(char *path, size_t path_size);

static void print_capabilities(uint32_t caps)
{
	printf("    Capabilities: ");
	bool first = true;
#define CHECK_CAP(cap, name) \
	if (caps & (cap)) { \
		printf("%s%s", first ? "" : ", ", (name)); \
		first = false; \
	}
	CHECK_CAP(EVERLIVE_CAP_VIDEO_CAPTURE, "Video-Capture");
	CHECK_CAP(EVERLIVE_CAP_AUDIO_CAPTURE, "Audio-Capture");
	CHECK_CAP(EVERLIVE_CAP_PASSTHROUGH, "Passthrough");
	CHECK_CAP(EVERLIVE_CAP_EDID_PASSTHROUGH, "EDID-Passthrough");
	CHECK_CAP(EVERLIVE_CAP_4K60, "4K60");
	CHECK_CAP(EVERLIVE_CAP_4K120, "4K120");
	CHECK_CAP(EVERLIVE_CAP_1440P120, "1440p120");
	CHECK_CAP(EVERLIVE_CAP_1080P240, "1080p240");
	CHECK_CAP(EVERLIVE_CAP_1080P60, "1080p60");
	CHECK_CAP(EVERLIVE_CAP_HDR10, "HDR10");
	CHECK_CAP(EVERLIVE_CAP_DUAL_INPUT, "Dual-Input");
	CHECK_CAP(EVERLIVE_CAP_RGB_LED, "RGB-LED");
	CHECK_CAP(EVERLIVE_CAP_BITSTREAM_AUDIO, "Bitstream-Audio (AC3/DTS)");
	CHECK_CAP(EVERLIVE_CAP_FRAMEGEN, "Lossless Scaling (lsfg-vk)");
	CHECK_CAP(EVERLIVE_CAP_HARDWARE_SPLITTER, "Hardware-Splitter");
#undef CHECK_CAP
	if (first)
		printf("None");
	printf("\n");
}

/*
 * Execute argv directly (no shell) and return its exit code, or -1 if it could
 * not be spawned or reaped.  When @quiet is true, stderr is discarded.
 */
static int run_command(const char *const argv[], bool quiet)
{
	pid_t pid;
	int status;

	pid = fork();
	if (pid < 0)
		return -1;

	if (pid == 0) {
		if (quiet) {
			int devnull = open("/dev/null", O_WRONLY);

			if (devnull >= 0) {
				dup2(devnull, STDERR_FILENO);
				if (devnull > STDERR_FILENO)
					close(devnull);
			}
		}
		execvp(argv[0], (char *const *)argv);
		_exit(127);
	}

	while (waitpid(pid, &status, 0) < 0) {
		if (errno != EINTR)
			return -1;
	}

	return WIFEXITED(status) ? WEXITSTATUS(status) : 1;
}

static bool systemctl_unit_active(const char *unit)
{
	const char *const argv[] = {
		"systemctl", "--user", "is-active", "--quiet", unit, NULL
	};

	return run_command(argv, true) == 0;
}

static const struct everlive_usb_desc kEverliveUsbRegistry[] = {
	EVERLIVE_GENERATED_USB_REGISTRY_ENTRIES
};

#define USB_REGISTRY_COUNT \
	(sizeof(kEverliveUsbRegistry) / sizeof(kEverliveUsbRegistry[0]))

struct detected_usb_card {
	const struct everlive_usb_desc *desc;
	char usb_dev[64];
};

static int read_sysfs_hex16_ctl(const char *path, uint16_t *out)
{
	FILE *f = fopen(path, "r");
	char buf[32];
	char *end = NULL;
	unsigned long val;

	if (!f)
		return -1;
	if (!fgets(buf, sizeof(buf), f)) {
		fclose(f);
		return -1;
	}
	fclose(f);
	errno = 0;
	val = strtoul(buf, &end, 16);
	if (end == buf || errno == ERANGE || val > 0xffff)
		return -1;
	*out = (uint16_t)val;
	return 0;
}

static void read_pci_extra(const char *bdf, char *driver_out, size_t driver_sz,
			   char *mode_out, size_t mode_sz,
			   char *subsys_out, size_t subsys_sz,
			   const char *model_slug)
{
	const char *env_pci = getenv("EVERLIVE_SYSFS_PCI");
	const char *root = (env_pci && *env_pci) ? env_pci : "/sys/bus/pci/devices";
	char path[PATH_MAX];
	char target[PATH_MAX];
	ssize_t len;
	uint16_t sub = 0;

	snprintf(driver_out, driver_sz, "%s", "");
	snprintf(mode_out, mode_sz, "%s", "unknown");
	snprintf(subsys_out, subsys_sz, "%s", "");

	snprintf(path, sizeof(path), "%s/%s/driver", root, bdf);
	len = readlink(path, target, sizeof(target) - 1);
	if (len > 0) {
		char *slash;
		const char *drv;

		target[len] = '\0';
		slash = strrchr(target, '/');
		drv = slash ? (slash + 1) : target;
		snprintf(driver_out, driver_sz, "%.63s", drv);
		if (strcmp(drv, "vfio-pci") == 0)
			snprintf(mode_out, mode_sz, "%s", "vfio");
		else if (strcmp(model_slug, "hwsuhd") != 0 &&
			 (strcmp(drv, "open_gc573") == 0 ||
			  strcmp(drv, "gc570d") == 0))
			snprintf(mode_out, mode_sz, "%s", "kernel");
	}

	snprintf(path, sizeof(path), "%s/%s/subsystem_device", root, bdf);
	if (read_sysfs_hex16_ctl(path, &sub) == 0)
		snprintf(subsys_out, subsys_sz, "0x%04x", sub);
}

static int detect_usb_cards(struct detected_usb_card *out, int max_cards)
{
	const char *env_usb = getenv("EVERLIVE_SYSFS_USB");
	const char *root = (env_usb && *env_usb) ? env_usb : "/sys/bus/usb/devices";
	DIR *dir;
	struct dirent *ent;
	int count = 0;

	if (!out || max_cards <= 0)
		return 0;
	dir = opendir(root);
	if (!dir)
		return 0;

	while ((ent = readdir(dir)) != NULL && count < max_cards) {
		char vpath[PATH_MAX];
		char ppath[PATH_MAX];
		uint16_t vid = 0;
		uint16_t pid = 0;

		if (ent->d_name[0] == '.')
			continue;
		snprintf(vpath, sizeof(vpath), "%s/%s/idVendor", root, ent->d_name);
		snprintf(ppath, sizeof(ppath), "%s/%s/idProduct", root, ent->d_name);
		if (read_sysfs_hex16_ctl(vpath, &vid) < 0 ||
		    read_sysfs_hex16_ctl(ppath, &pid) < 0)
			continue;
		for (size_t i = 0; i < USB_REGISTRY_COUNT; i++) {
			if (kEverliveUsbRegistry[i].vendor_id == vid &&
			    kEverliveUsbRegistry[i].product_id == pid) {
				out[count].desc = &kEverliveUsbRegistry[i];
				snprintf(out[count].usb_dev,
					 sizeof(out[count].usb_dev),
					 "%.63s", ent->d_name);
				count++;
				break;
			}
		}
	}
	closedir(dir);
	return count;
}

static void print_json_str(const char *s)
{
	putchar('"');
	for (; s && *s; s++) {
		unsigned char c = (unsigned char)*s;
		if (c == '"' || c == '\\')
			printf("\\%c", c);
		else if (c == '\n')
			printf("\\n");
		else if (c >= 0x20)
			putchar(c);
	}
	putchar('"');
}

static void print_json_capabilities(uint32_t caps)
{
	static const struct {
		uint32_t flag;
		const char *slug;
	} table[] = {
		{ EVERLIVE_CAP_VIDEO_CAPTURE, "video" },
		{ EVERLIVE_CAP_AUDIO_CAPTURE, "audio" },
		{ EVERLIVE_CAP_PASSTHROUGH, "passthrough" },
		{ EVERLIVE_CAP_EDID_PASSTHROUGH, "edid" },
		{ EVERLIVE_CAP_4K60, "4k60" },
		{ EVERLIVE_CAP_4K120, "4k120" },
		{ EVERLIVE_CAP_1440P120, "1440p120" },
		{ EVERLIVE_CAP_1080P240, "1080p240" },
		{ EVERLIVE_CAP_1080P60, "1080p60" },
		{ EVERLIVE_CAP_HDR10, "hdr" },
		{ EVERLIVE_CAP_DUAL_INPUT, "dual_input" },
		{ EVERLIVE_CAP_RGB_LED, "rgb_led" },
		{ EVERLIVE_CAP_BITSTREAM_AUDIO, "bitstream_audio" },
		{ EVERLIVE_CAP_FRAMEGEN, "framegen" },
		{ EVERLIVE_CAP_HARDWARE_SPLITTER, "hardware_splitter" },
	};
	bool first = true;

	putchar('[');
	for (size_t i = 0; i < sizeof(table) / sizeof(table[0]); i++) {
		if (caps & table[i].flag) {
			if (!first)
				putchar(',');
			print_json_str(table[i].slug);
			first = false;
		}
	}
	putchar(']');
}

static int cmd_detect(bool json_mode)
{
	struct everlive_device cards[8];
	struct detected_usb_card usb_cards[4];
	int pci_count = everlive_detect_installed_cards(cards, 8, NULL);
	int usb_count = detect_usb_cards(usb_cards, 4);

	if (json_mode) {
		bool first = true;
		printf("{\"cards\":[");
		for (int i = 0; i < pci_count; i++) {
			const struct everlive_device *dev = &cards[i];
			char drv[64];
			char mode[16];
			char subsys[16];

			read_pci_extra(dev->pci_bdf, drv, sizeof(drv),
				       mode, sizeof(mode),
				       subsys, sizeof(subsys),
				       dev->desc->model_slug);
			if (!first)
				putchar(',');
			first = false;
			printf("{\"model\":");
			print_json_str(dev->desc->model_slug);
			printf(",\"name\":");
			print_json_str(dev->desc->name);
			printf(",\"bus\":\"pci\",\"pci\":");
			print_json_str(dev->pci_bdf);
			printf(",\"usb\":null,\"iommu_group\":%d,\"driver\":",
			       dev->iommu_group);
			if (drv[0])
				print_json_str(drv);
			else
				printf("null");
			printf(",\"mode\":");
			print_json_str(mode);
			printf(",\"subsystem\":");
			if (subsys[0])
				print_json_str(subsys);
			else
				printf("null");
			printf(",\"input_ports\":%d,\"capabilities\":",
			       dev->desc->num_input_ports);
			print_json_capabilities(dev->desc->capabilities);
			putchar('}');
		}
		for (int i = 0; i < usb_count; i++) {
			const struct everlive_usb_desc *u = usb_cards[i].desc;
			if (!first)
				putchar(',');
			first = false;
			printf("{\"model\":");
			print_json_str(u->model_slug);
			printf(",\"name\":");
			print_json_str(u->name);
			printf(",\"bus\":\"usb\",\"pci\":null,\"usb\":");
			print_json_str(usb_cards[i].usb_dev);
			printf(",\"iommu_group\":-1,\"driver\":\"uvcvideo\",\"mode\":\"usb\",\"subsystem\":null,\"input_ports\":%d,\"capabilities\":",
			       u->num_input_ports);
			print_json_capabilities(u->capabilities);
			putchar('}');
		}
		printf("]}\n");
		return 0;
	}

	int total = pci_count + usb_count;
	printf("=== EverLive Capture Card Discovery ===\n");
	if (total <= 0) {
		printf("No supported EverLive capture cards detected.\n");
		return 1;
	}

	printf("Found %d supported capture card%s:\n\n", total, total > 1 ? "s" : "");
	for (int i = 0; i < pci_count; i++) {
		const struct everlive_device *dev = &cards[i];
		printf("[%d] %s\n", i + 1, dev->desc->name);
		printf("    Model Slug:   %s\n", dev->desc->model_slug);
		printf("    PCI BDF:      %s\n", dev->pci_bdf);
		printf("    IOMMU Group:  %d\n", dev->iommu_group);
		printf("    Driver Bound: %s\n", dev->is_vfio_bound ? "vfio-pci (Ready)" : "Kernel driver (Needs bind)");
		printf("    Input Ports:  %d\n", dev->desc->num_input_ports);
		print_capabilities(dev->desc->capabilities);
		printf("\n");
	}
	for (int i = 0; i < usb_count; i++) {
		const struct everlive_usb_desc *u = usb_cards[i].desc;
		printf("[%d] %s\n", pci_count + i + 1, u->name);
		printf("    Model Slug:   %s\n", u->model_slug);
		printf("    USB Device:   %s\n", usb_cards[i].usb_dev);
		printf("    Driver Bound: uvcvideo (USB)\n");
		printf("    Input Ports:  %d\n", u->num_input_ports);
		print_capabilities(u->capabilities);
		printf("\n");
	}
	return 0;
}

static void print_usage(const char *prog)
{
	printf("Usage: %s <command> [arguments]\n\n"
	       "Hardware & Diagnostics:\n"
	       "  detect [--json]         List all installed capture cards and capabilities\n"
	       "  doctor [--json] [--verbose]\n"
	       "                          Check IOMMU, VFIO, permissions, PipeWire & binaries\n"
	       "  list-models             Display all supported card models in EverLive registry\n"
	       "  status                  Display capture daemon status and active hardware\n\n"
	       "Runtime control (JSON-RPC to the running engine):\n"
	       "  runtime status          Engine status (signal, audio, V4L2, HDR...)\n"
	       "  runtime led <RRGGBB|off>\n"
	       "  runtime led-mode <static|wave|rainbow|off>\n"
	       "  runtime edid <profile|/path.edid>\n"
	       "  runtime hdr <auto|off|passthrough>\n"
	       "  runtime hdr-ev <-2.0..2.0>\n"
	       "  runtime hdr-passthrough <0|1>\n"
	       "  runtime hotplug         Pulse HDMI HPD and replay the EDID\n"
	       "  runtime toast <text>\n"
	       "  runtime volume <0..150>\n"
	       "  runtime mute <0|1>\n"
	       "  runtime osd <0|1>\n"
	       "  runtime osd-mode <auto|compact|card>\n"
	       "  runtime mode <gaming|headless> [winid]\n\n"
	       "Service & Bringup:\n"
	       "  init                    Initialize capture card in background (passthrough/audio)\n"
	       "  service status          Show systemd user service status\n"
	       "  service start           Start the background capture service\n"
	       "  service stop            Stop the background capture service\n"
	       "  service enable          Enable background capture service at user login\n"
	       "  service disable         Disable background capture autostart\n"
	       "  help                    Show this help message\n\n", prog);
}

static int cmd_status(void)
{
	char path[108];
	int fd;

	printf("=== EverLive Background Engine Status ===\n");

	/* The engine is running when its JSON-RPC control socket answers. */
	fd = ctl_connect(path, sizeof(path));
	if (fd >= 0) {
		close(fd);
		printf("Active Process:   EverLive engine (running at %s)\n",
		       path);
	} else {
		printf("Active Process:   None (Engine is idle/standby)\n");
	}

	/* Check systemd user service */
	printf("Service State:    ");
	if (systemctl_unit_active("everlive.service") ||
	    systemctl_unit_active("opengc570d-userd.service"))
		printf("active\n");
	else
		printf("inactive\n");

	/* Also report detected card */
	printf("\n");
	cmd_detect(false);
	return 0;
}

/*
 * Locate the background service script.  Prefer one sitting next to the
 * running everlive-ctl binary (true for both an installed tree and a source
 * build), then the installed locations, then the legacy CWD-relative path.
 */
static bool resolve_service_script(char *out, size_t out_size)
{
	static const char *const candidates[] = {
		"/usr/local/bin/everlive-service",
		"/usr/local/bin/everlive-service.sh",
		"./tools/libeverlive-core/everlive-service.sh",
	};
	char exe_path[PATH_MAX];
	ssize_t len;

	len = readlink("/proc/self/exe", exe_path, sizeof(exe_path) - 1);
	if (len > 0) {
		char *slash;

		exe_path[len] = '\0';
		slash = strrchr(exe_path, '/');
		if (slash) {
			int n;

			*slash = '\0';
			n = snprintf(out, out_size, "%s/everlive-service",
				     exe_path);
			if (n > 0 && (size_t)n < out_size &&
			    access(out, X_OK) == 0)
				return true;
			n = snprintf(out, out_size, "%s/everlive-service.sh",
				     exe_path);
			if (n > 0 && (size_t)n < out_size &&
			    access(out, X_OK) == 0)
				return true;
		}
	}

	for (size_t i = 0; i < sizeof(candidates) / sizeof(candidates[0]); i++) {
		int n = snprintf(out, out_size, "%s", candidates[i]);

		if (n > 0 && (size_t)n < out_size && access(out, X_OK) == 0)
			return true;
	}

	return false;
}

/*
 * Launch @path detached from the terminal.  A pipe with O_CLOEXEC tells the
 * parent whether exec() actually succeeded: EOF means success, four bytes
 * mean the child failed with that errno.  The parent does not wait, so the
 * service is not tied to the lifetime of this CLI.
 */
static int spawn_detached(const char *path)
{
	int pipefd[2];
	pid_t pid;
	int err = 0;
	ssize_t n;

	if (pipe2(pipefd, O_CLOEXEC) < 0)
		return -1;

	pid = fork();
	if (pid < 0) {
		int saved = errno;

		close(pipefd[0]);
		close(pipefd[1]);
		errno = saved;
		return -1;
	}

	if (pid == 0) {
		int devnull;

		close(pipefd[0]);
		if (setsid() < 0)
			goto fail;

		devnull = open("/dev/null", O_RDWR);
		if (devnull >= 0) {
			dup2(devnull, STDIN_FILENO);
			dup2(devnull, STDOUT_FILENO);
			dup2(devnull, STDERR_FILENO);
			if (devnull > STDERR_FILENO)
				close(devnull);
		}

		execl(path, path, (char *)NULL);
fail:
		err = errno;
		(void)!write(pipefd[1], &err, sizeof(err));
		_exit(127);
	}

	close(pipefd[1]);
	do {
		n = read(pipefd[0], &err, sizeof(err));
	} while (n < 0 && errno == EINTR);

	if (n < 0) {
		int saved = errno;

		close(pipefd[0]);
		errno = saved;
		return -1;
	}
	close(pipefd[0]);

	/* Any data means the child failed before exec(); EOF means success. */
	if (n > 0) {
		errno = err;
		return -1;
	}

	return 0;
}

static int cmd_init(void)
{
	const char *const everlive_enabled[] = {
		"systemctl", "--user", "is-enabled", "--quiet",
		"everlive.service", NULL
	};
	const char *const gc570d_enabled[] = {
		"systemctl", "--user", "is-enabled", "--quiet",
		"opengc570d-userd.service", NULL
	};
	const char *const everlive_start[] = {
		"systemctl", "--user", "start", "everlive.service", NULL
	};
	const char *const gc570d_start[] = {
		"systemctl", "--user", "start",
		"opengc570d-userd.service", NULL
	};
	char script_path[PATH_MAX];
	char path[108];
	int fd;

	printf("[*] Initializing EverLive capture hardware in background...\n");

	/* The engine is already up if its control socket answers. */
	fd = ctl_connect(path, sizeof(path));
	if (fd >= 0) {
		close(fd);
		printf("[+] Capture engine is already running and hardware is initialized.\n");
		return 0;
	}

	/* Try starting via systemd if a user unit is installed. */
	if (run_command(everlive_enabled, true) == 0 ||
	    run_command(gc570d_enabled, true) == 0) {
		printf("[*] Starting via systemd user service...\n");
		if (run_command(everlive_start, true) == 0 ||
		    run_command(gc570d_start, false) == 0) {
			printf("[+] EverLive background service started.\n");
			return 0;
		}
		fprintf(stderr,
			"Failed to start the EverLive systemd user service.\n");
		return 1;
	}

	/* Direct script invocation */

	if (!resolve_service_script(script_path, sizeof(script_path))) {
		fprintf(stderr,
			"Could not locate everlive-service; install it or run from the source tree.\n");
		return 1;
	}

	printf("[*] Spawning %s...\n", script_path);
	if (spawn_detached(script_path) < 0) {
		fprintf(stderr, "Failed to launch %s: %s\n",
			script_path, strerror(errno));
		return 1;
	}

	printf("[+] EverLive background service launched successfully.\n");
	return 0;
}

static int cmd_service(int argc, char **argv)
{
	const char *action;

	if (argc < 3)
		action = "status";
	else
		action = argv[2];

	if (strcmp(action, "status") == 0) {
		const char *const status_argv[] = {
			"systemctl", "--user", "status", "everlive.service",
			"opengc570d-userd.service", NULL
		};

		return run_command(status_argv, true);
	}

	if (strcmp(action, "start") == 0) {
		const char *const everlive[] = {
			"systemctl", "--user", "start", "everlive.service", NULL
		};
		const char *const gc570d[] = {
			"systemctl", "--user", "start",
			"opengc570d-userd.service", NULL
		};

		if (run_command(everlive, true) == 0)
			return 0;
		return run_command(gc570d, false);
	}

	if (strcmp(action, "stop") == 0) {
		const char *const stop_argv[] = {
			"systemctl", "--user", "stop", "everlive.service",
			"opengc570d-userd.service", NULL
		};

		return run_command(stop_argv, true);
	}

	if (strcmp(action, "enable") == 0) {
		const char *const everlive[] = {
			"systemctl", "--user", "enable", "--now",
			"everlive.service", NULL
		};
		const char *const gc570d[] = {
			"systemctl", "--user", "enable", "--now",
			"opengc570d-userd.service", NULL
		};

		if (run_command(everlive, true) == 0)
			return 0;
		return run_command(gc570d, false);
	}

	if (strcmp(action, "disable") == 0) {
		const char *const disable_argv[] = {
			"systemctl", "--user", "disable", "--now",
			"everlive.service", "opengc570d-userd.service", NULL
		};

		return run_command(disable_argv, true);
	}

	fprintf(stderr, "Unknown service action: %s\n", action);
	return 1;
}

static int cmd_list_models(void)
{
	size_t count = 0;
	const struct everlive_device_desc *reg = everlive_get_card_registry(&count);

	printf("=== EverLive Supported Card Registry ===\n");
	for (size_t i = 0; i < count; i++) {
		printf("- %s (%s)\n", reg[i].name, reg[i].model_slug);
		printf("  PCI ID: 0x%04x:0x%04x (Subsystem: 0x%04x)\n",
		       reg[i].vendor_id, reg[i].device_id, reg[i].subsystem_id);
		print_capabilities(reg[i].capabilities);
	}
	for (size_t i = 0; i < USB_REGISTRY_COUNT; i++) {
		printf("- %s (%s)\n", kEverliveUsbRegistry[i].name,
		       kEverliveUsbRegistry[i].model_slug);
		printf("  USB ID: 0x%04x:0x%04x\n",
		       kEverliveUsbRegistry[i].vendor_id,
		       kEverliveUsbRegistry[i].product_id);
		print_capabilities(kEverliveUsbRegistry[i].capabilities);
	}
	return 0;
}

static int ctl_resolve_socket(char *buf, size_t size)
{
	return everlive_ipc_resolve_socket_path(buf, size, NULL) == 0 ? 0 : -1;
}

/*
 * Resolve and connect to the engine control socket.  Returns the fd on
 * success, or -1 with errno set.
 */
static int ctl_connect(char *path, size_t path_size)
{
	struct sockaddr_un addr;
	int fd;
	int saved;

	if (ctl_resolve_socket(path, path_size) < 0) {
		errno = ENAMETOOLONG;
		return -1;
	}

	fd = socket(AF_UNIX, SOCK_STREAM | SOCK_CLOEXEC, 0);
	if (fd < 0)
		return -1;

	memset(&addr, 0, sizeof(addr));
	addr.sun_family = AF_UNIX;
	snprintf(addr.sun_path, sizeof(addr.sun_path), "%s", path);

	if (connect(fd, (struct sockaddr *)&addr, sizeof(addr)) < 0) {
		saved = errno;
		close(fd);
		errno = saved;
		return -1;
	}

	return fd;
}

static int ctl_call(const char *method, const char *params)
{
	char path[108] = "";
	char request[2048];
	char response[8192];
	size_t off = 0;
	size_t request_len;
	int fd;

	fd = ctl_connect(path, sizeof(path));
	if (fd < 0) {
		if (errno == ENAMETOOLONG) {
			fprintf(stderr,
				"EverLive control socket path is too long\n");
		} else {
			fprintf(stderr,
				"Cannot connect to the EverLive engine at %s: %s\n"
				"Is the capture engine running?\n",
				path, strerror(errno));
		}
		return 1;
	}

	if (everlive_ctl_build_request(method, params, request,
				       sizeof(request)) < 0) {
		fprintf(stderr, "Request too long\n");
		close(fd);
		return 1;
	}

	request_len = strlen(request);

	while (off < request_len) {
		/*
		 * Use MSG_NOSIGNAL so a server that closes mid-request yields
		 * EPIPE here instead of killing the CLI with SIGPIPE.
		 */
		ssize_t n = send(fd, request + off, request_len - off,
				 MSG_NOSIGNAL);

		if (n < 0) {
			if (errno == EINTR)
				continue;
			fprintf(stderr, "write: %s\n", strerror(errno));
			close(fd);
			return 1;
		}
		if (n == 0) {
			fprintf(stderr, "write: no progress\n");
			close(fd);
			return 1;
		}
		off += (size_t)n;
	}

	off = 0;
	for (;;) {
		ssize_t n;

		if (off + 1 >= sizeof(response)) {
			fprintf(stderr, "Response too large\n");
			close(fd);
			return 1;
		}
		n = read(fd, response + off, sizeof(response) - off - 1);
		if (n < 0) {
			if (errno == EINTR)
				continue;
			fprintf(stderr, "read: %s\n", strerror(errno));
			close(fd);
			return 1;
		}
		if (n == 0)
			break;
		off += (size_t)n;
		if (memchr(response, '\n', off))
			break;
	}
	close(fd);

	response[off] = '\0';
	while (off > 0 && (response[off - 1] == '\n' || response[off - 1] == '\r'))
		response[--off] = '\0';

	printf("%s\n", response);
	return everlive_ctl_response_has_error(response) ? 1 : 0;
}

static int parse_switch(const char *value)
{
	if (!value)
		return -1;
	if (!strcasecmp(value, "on") || !strcasecmp(value, "true") ||
	    !strcasecmp(value, "1") || !strcasecmp(value, "yes") ||
	    !strcasecmp(value, "enable") || !strcasecmp(value, "enabled"))
		return 1;
	if (!strcasecmp(value, "off") || !strcasecmp(value, "false") ||
	    !strcasecmp(value, "0") || !strcasecmp(value, "no") ||
	    !strcasecmp(value, "disable") || !strcasecmp(value, "disabled"))
		return 0;
	return -1;
}

static int cmd_runtime(int argc, char **argv)
{
	char params[1536];
	char escaped[512];

	if (argc < 3) {
		fprintf(stderr, "Usage: everlive-ctl runtime <topic> [value]\n"
			"  status                     Show the engine JSON status\n"
			"  led <RRGGBB|off>           Set the static LED colour\n"
			"  led-mode <static|wave|rainbow|off>\n"
			"  edid <default|1440p120|1080p240|bitstream|/path.edid>\n"
			"  hdr <auto|off|passthrough> Toggle HDR processing\n"
			"  hdr-ev <-2.0..2.0>         Set tonemap exposure in EV\n"
			"  hdr-passthrough <0|1>      Toggle BT.2020 HDR passthrough\n"
			"  hotplug                    Pulse HDMI HPD / replay EDID\n"
			"  toast <text>               Show an on-screen notification\n"
			"  volume <0..150>            Set desktop audio volume %%\n"
			"  mute <0|1>                 Mute/unmute desktop audio\n"
			"  osd <0|1>                  Toggle the on-screen overlay\n"
			"  mode <gaming|headless> [winid]\n"
			"                             Open/dock or close the preview window\n");
		return 1;
	}

	const char *topic = argv[2];

	if (strcmp(topic, "status") == 0)
		return ctl_call("status.get", "{}");

	if (strcmp(topic, "led") == 0) {
		unsigned long rgb;

		if (argc < 4) {
			fprintf(stderr, "runtime led needs RRGGBB or off\n");
			return 1;
		}
		if (strcasecmp(argv[3], "off") == 0)
			return ctl_call("led.mode.set", "{\"mode\":\"off\"}");
		if (everlive_ctl_parse_hex_rgb(argv[3], &rgb) < 0 ||
		    everlive_ctl_format_led(rgb, params, sizeof(params)) < 0) {
			fprintf(stderr, "runtime led needs RRGGBB or off\n");
			return 1;
		}
		return ctl_call("led.set", params);
	}

	if (strcmp(topic, "led-mode") == 0) {
		if (argc < 4) {
			fprintf(stderr, "runtime led-mode needs static|wave|rainbow|off\n");
			return 1;
		}
		everlive_ctl_json_escape(argv[3], escaped, sizeof(escaped));
		snprintf(params, sizeof(params), "{\"mode\":\"%s\"}", escaped);
		return ctl_call("led.mode.set", params);
	}

	if (strcmp(topic, "edid") == 0) {
		if (argc < 4) {
			fprintf(stderr, "runtime edid needs a profile name or path\n");
			return 1;
		}
		everlive_ctl_json_escape(argv[3], escaped, sizeof(escaped));
		snprintf(params, sizeof(params), "{\"profile\":\"%s\"}", escaped);
		return ctl_call("edid.set", params);
	}

	if (strcmp(topic, "hdr") == 0) {
		const char *mode = argc >= 4 ? argv[3] : "auto";

		everlive_ctl_json_escape(mode, escaped, sizeof(escaped));
		snprintf(params, sizeof(params), "{\"mode\":\"%s\"}", escaped);
		return ctl_call("hdr.set", params);
	}

	if (strcmp(topic, "hdr-ev") == 0) {
		double ev;

		if (argc < 4) {
			fprintf(stderr, "runtime hdr-ev needs an EV value\n");
			return 1;
		}
		if (everlive_ctl_parse_double(argv[3], &ev) < 0 ||
		    everlive_ctl_format_exposure(ev, params, sizeof(params)) < 0) {
			fprintf(stderr, "runtime hdr-ev needs a numeric EV value\n");
			return 1;
		}
		return ctl_call("hdr.exposure", params);
	}

	if (strcmp(topic, "hdr-passthrough") == 0) {
		int on = parse_switch(argc >= 4 ? argv[3] : NULL);

		if (on < 0) {
			fprintf(stderr, "runtime hdr-passthrough needs 0 or 1\n");
			return 1;
		}
		snprintf(params, sizeof(params),
			 "{\"enabled\":%s}", on ? "true" : "false");
		return ctl_call("hdr.passthrough", params);
	}

	if (strcmp(topic, "hotplug") == 0)
		return ctl_call("hotplug", "{\"pulse\":true}");

	if (strcmp(topic, "toast") == 0) {
		if (argc < 4) {
			fprintf(stderr, "runtime toast needs text\n");
			return 1;
		}
		everlive_ctl_json_escape(argv[3], escaped, sizeof(escaped));
		snprintf(params, sizeof(params), "{\"message\":\"%s\"}", escaped);
		return ctl_call("toast.show", params);
	}

	if (strcmp(topic, "volume") == 0) {
		double percent;

		if (argc < 4) {
			fprintf(stderr, "runtime volume needs 0..150\n");
			return 1;
		}
		if (everlive_ctl_parse_double(argv[3], &percent) < 0 ||
		    everlive_ctl_format_volume(percent, params,
					       sizeof(params)) < 0) {
			fprintf(stderr,
				"runtime volume needs a number in 0..150\n");
			return 1;
		}
		return ctl_call("audio.volume.set", params);
	}

	if (strcmp(topic, "mute") == 0) {
		int on = parse_switch(argc >= 4 ? argv[3] : NULL);

		if (on < 0) {
			fprintf(stderr, "runtime mute needs 0 or 1\n");
			return 1;
		}
		snprintf(params, sizeof(params),
			 "{\"muted\":%s}", on ? "true" : "false");
		return ctl_call("audio.mute.set", params);
	}

	if (strcmp(topic, "osd") == 0) {
		int on = parse_switch(argc >= 4 ? argv[3] : NULL);

		if (on < 0) {
			fprintf(stderr, "runtime osd needs 0 or 1\n");
			return 1;
		}
		snprintf(params, sizeof(params),
			 "{\"enabled\":%s}", on ? "true" : "false");
		return ctl_call("osd.set", params);
	}

	if (strcmp(topic, "osd-mode") == 0) {
		const char *mode = argc >= 4 ? argv[3] : NULL;

		if (!mode ||
		    (strcasecmp(mode, "auto") != 0 &&
		     strcasecmp(mode, "compact") != 0 &&
		     strcasecmp(mode, "card") != 0 &&
		     strcasecmp(mode, "full") != 0)) {
			fprintf(stderr,
				"runtime osd-mode needs auto, compact or card\n");
			return 1;
		}
		snprintf(params, sizeof(params),
			 "{\"mode\":\"%s\"}", mode);
		return ctl_call("osd.mode.set", params);
	}

	if (strcmp(topic, "mode") == 0) {
		const char *mode = argc >= 4 ? argv[3] : NULL;
		unsigned long winid = 0;
		char *end = NULL;

		if (!mode ||
		    (strcasecmp(mode, "gaming") != 0 &&
		     strcasecmp(mode, "window") != 0 &&
		     strcasecmp(mode, "headless") != 0 &&
		     strcasecmp(mode, "studio") != 0)) {
			fprintf(stderr, "runtime mode needs gaming or headless\n");
			return 1;
		}
		if (argc >= 5) {
			winid = strtoul(argv[4], &end, 0);
			if (!end || *end) {
				fprintf(stderr,
					"runtime mode winid must be a number\n");
				return 1;
			}
		}
		snprintf(params, sizeof(params),
			 "{\"mode\":\"%s\",\"parent_winid\":%lu}",
			 mode, winid);
		return ctl_call("mode.set", params);
	}

	fprintf(stderr, "Unknown runtime topic: %s\n", topic);
	return 1;
}

int main(int argc, char **argv)
{
	if (argc < 2) {
		return cmd_detect(false);
	}

	const char *cmd = argv[1];
	if (strcmp(cmd, "detect") == 0 || strcmp(cmd, "-d") == 0) {
		bool json_mode = false;
		for (int i = 2; i < argc; i++) {
			if (strcmp(argv[i], "--json") == 0) {
				json_mode = true;
			} else {
				fprintf(stderr, "Unknown detect option: %s\n",
					argv[i]);
				return 1;
			}
		}
		return cmd_detect(json_mode);
	} else if (strcmp(cmd, "doctor") == 0) {
		bool json_mode = false;
		bool verbose = false;
		for (int i = 2; i < argc; i++) {
			if (strcmp(argv[i], "--json") == 0) {
				json_mode = true;
			} else if (strcmp(argv[i], "--verbose") == 0 ||
				   strcmp(argv[i], "-v") == 0) {
				verbose = true;
			} else {
				fprintf(stderr, "Unknown doctor option: %s\n", argv[i]);
				return 1;
			}
		}
		return everlive_doctor_run(NULL, json_mode, verbose, stdout);
	} else if (strcmp(cmd, "status") == 0 || strcmp(cmd, "-s") == 0) {
		return cmd_status();
	} else if (strcmp(cmd, "init") == 0 || strcmp(cmd, "-i") == 0) {
		return cmd_init();
	} else if (strcmp(cmd, "service") == 0) {
		return cmd_service(argc, argv);
	} else if (strcmp(cmd, "list-models") == 0) {
		return cmd_list_models();
	} else if (strcmp(cmd, "runtime") == 0 || strcmp(cmd, "ctl") == 0) {
		return cmd_runtime(argc, argv);
	} else if (strcmp(cmd, "help") == 0 || strcmp(cmd, "-h") == 0 || strcmp(cmd, "--help") == 0) {
		print_usage(argv[0]);
		return 0;
	} else {
		fprintf(stderr, "Unknown command: %s\n\n", cmd);
		print_usage(argv[0]);
		return 1;
	}
}
