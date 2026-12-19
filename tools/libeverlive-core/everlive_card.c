/* SPDX-License-Identifier: GPL-2.0-only */
/*
 * everlive_card.c — Core Hardware Registry and Autodiscovery for EverLive
 */

#include "everlive_card.h"

#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <dirent.h>
#include <unistd.h>
#include <limits.h>
#include <errno.h>

#define DEFAULT_PCI_SYSFS_PATH "/sys/bus/pci/devices"

/* -------------------------------------------------------------------------
 * Default Hardware Operations
 *
 * The core library owns discovery and the control-plane contract; a concrete
 * backend (the GC573 streamer or the GC570D daemon) registers its vtable with
 * everlive_register_card_ops().  Until then these defaults keep the interface
 * well defined: probe() verifies the discovered identity, release() is a
 * no-op because the core owns no hardware handles, and every operation that
 * would touch real hardware reports -ENOTSUP instead of pretending success.
 * ------------------------------------------------------------------------- */
static int everlive_default_probe(struct everlive_device *dev)
{
	if (!dev || !dev->desc)
		return -EINVAL;
	if (!dev->pci_bdf[0])
		return -EINVAL;
	return 0;
}

static int everlive_default_unsupported(struct everlive_device *dev)
{
	(void)dev;
	return -ENOTSUP;
}

static int everlive_default_set_led(struct everlive_device *dev,
				    enum everlive_led_mode mode,
				    uint8_t r, uint8_t g, uint8_t b)
{
	(void)dev;
	(void)mode;
	(void)r;
	(void)g;
	(void)b;
	return -ENOTSUP;
}

static int everlive_default_set_input_port(struct everlive_device *dev, int port)
{
	(void)dev;
	(void)port;
	return -ENOTSUP;
}

static int everlive_default_set_edid_profile(struct everlive_device *dev,
					     int port,
					     const char *profile_name,
					     const uint8_t *custom_bin,
					     size_t bin_len)
{
	(void)dev;
	(void)port;
	(void)profile_name;
	(void)custom_bin;
	(void)bin_len;
	return -ENOTSUP;
}

static int everlive_default_enable_passthrough(struct everlive_device *dev,
					       bool enable)
{
	(void)dev;
	(void)enable;
	return -ENOTSUP;
}

static int everlive_default_get_telemetry(struct everlive_device *dev,
					  struct everlive_telemetry *out)
{
	(void)dev;
	if (out)
		memset(out, 0, sizeof(*out));
	return -ENOTSUP;
}

static void everlive_default_release(struct everlive_device *dev)
{
	(void)dev;
}

static const struct everlive_card_ops kEverliveDefaultOps = {
	.probe = everlive_default_probe,
	.init_hardware = everlive_default_unsupported,
	.standby = everlive_default_unsupported,
	.release = everlive_default_release,
	.set_input_port = everlive_default_set_input_port,
	.start_capture = everlive_default_unsupported,
	.stop_capture = everlive_default_unsupported,
	.set_edid_profile = everlive_default_set_edid_profile,
	.enable_passthrough = everlive_default_enable_passthrough,
	.set_led = everlive_default_set_led,
	.get_telemetry = everlive_default_get_telemetry,
};

/*
 * Backend registration table.  Discovery descriptors are immutable, so a
 * backend binds by model slug instead of mutating the static registry.
 */
#define EVERLIVE_MAX_OPS_BINDINGS 8

struct everlive_ops_binding {
	const char *model_slug;
	struct everlive_card_ops ops;   /* copied, not borrowed */
};

static struct everlive_ops_binding kEverliveOpsBindings[EVERLIVE_MAX_OPS_BINDINGS];
static size_t kEverliveOpsBindingCount;

/*
 * Registration is a single-threaded startup step.  The first lookup freezes
 * the table so a backend cannot rebind while other threads are resolving
 * operations.  This is an enforcement guard, not a substitute for locking:
 * callers must still register before starting any threads.
 */
static bool kEverliveOpsFrozen;

/* -------------------------------------------------------------------------
 * Static Hardware Registry of Supported Capture Cards
 * ------------------------------------------------------------------------- */
#include "everlive_card_registry.h"

static const struct everlive_device_desc kEverliveCardRegistry[] = {
EVERLIVE_CARD_REGISTRY_ENTRIES
	{
		.vendor_id = 0x1461,
		.device_id = 0x0057,
		.subsystem_id = 0, /* Future expansion: Live Gamer 4K 2.1 */
		.model_slug = "gc575",
		.name = "AVerMedia Live Gamer 4K 2.1 (GC575)",
		.capabilities = EVERLIVE_CAP_VIDEO_CAPTURE |
				EVERLIVE_CAP_AUDIO_CAPTURE |
				EVERLIVE_CAP_PASSTHROUGH |
				EVERLIVE_CAP_1080P60 |
				EVERLIVE_CAP_4K60 |
				EVERLIVE_CAP_1440P120 |
				EVERLIVE_CAP_HDR10 |
				EVERLIVE_CAP_RGB_LED |
				EVERLIVE_CAP_BITSTREAM_AUDIO |
				EVERLIVE_CAP_EDID_PASSTHROUGH,
		.num_input_ports = 1,
		.ops = &kEverliveDefaultOps,
	},
};

static const struct everlive_card_resources kEverliveCardResources[] = {
EVERLIVE_CARD_RESOURCE_ENTRIES
	{
		.model_slug = "gc575",
		.socket_name = "everlive-gc575.sock",
		.socket_template = "everlive-gc575-{bdf}.sock",
		.shm_name = "/gc575_v4l2_shm",
		.shm_template = "/gc575-{bdf}_v4l2_shm",
		.audio_tap = "everlive-capture-audio",
		.audio_tap_template = "everlive-gc575-{bdf}-audio",
		.audio_node_count = 0,
		.audio_nodes = { NULL, NULL },
		.audio_node_templates = { NULL, NULL },
	},
};

#define REGISTRY_COUNT (sizeof(kEverliveCardRegistry) / sizeof(kEverliveCardRegistry[0]))
#define RESOURCES_COUNT (sizeof(kEverliveCardResources) / sizeof(kEverliveCardResources[0]))

const struct everlive_device_desc *everlive_get_card_registry(size_t *out_count)
{
	if (out_count)
		*out_count = REGISTRY_COUNT;
	return kEverliveCardRegistry;
}

const struct everlive_device_desc *
everlive_find_card_by_slug(const char *model_slug)
{
	if (!model_slug || !*model_slug)
		return NULL;

	for (size_t i = 0; i < REGISTRY_COUNT; i++) {
		if (strcmp(kEverliveCardRegistry[i].model_slug, model_slug) == 0)
			return &kEverliveCardRegistry[i];
	}

	return NULL;
}

int everlive_register_card_ops(const char *model_slug,
			       const struct everlive_card_ops *ops)
{
	const struct everlive_device_desc *canonical;

	if (!model_slug || !*model_slug || !ops)
		return -EINVAL;

	canonical = everlive_find_card_by_slug(model_slug);
	if (!canonical)
		return -ENOENT;

	if (kEverliveOpsFrozen)
		return -EBUSY;

	/* Replace an existing binding for the same model. */
	for (size_t i = 0; i < kEverliveOpsBindingCount; i++) {
		if (kEverliveOpsBindings[i].model_slug == canonical->model_slug) {
			kEverliveOpsBindings[i].ops = *ops;
			return 0;
		}
	}

	if (kEverliveOpsBindingCount >= EVERLIVE_MAX_OPS_BINDINGS)
		return -ENOSPC;

	kEverliveOpsBindings[kEverliveOpsBindingCount].model_slug =
		canonical->model_slug;
	kEverliveOpsBindings[kEverliveOpsBindingCount].ops = *ops;
	kEverliveOpsBindingCount++;
	return 0;
}

const struct everlive_card_ops *
everlive_card_ops_for(const struct everlive_device_desc *desc)
{
	/* Any resolution closes the registry against further registration. */
	kEverliveOpsFrozen = true;

	if (!desc)
		return &kEverliveDefaultOps;

	for (size_t i = 0; i < kEverliveOpsBindingCount; i++) {
		if (kEverliveOpsBindings[i].model_slug == desc->model_slug ||
		    strcmp(kEverliveOpsBindings[i].model_slug,
			   desc->model_slug) == 0)
			return &kEverliveOpsBindings[i].ops;
	}

	return desc->ops ? desc->ops : &kEverliveDefaultOps;
}

/*
 * @subsystem_known is false when sysfs could not be read.  In that case an
 * exact-subsystem entry can never match and a fallback entry is never used,
 * so a missing ID file is not silently reported as a specific model.
 */
static const struct everlive_device_desc *
everlive_match_card_ex(uint16_t vendor, uint16_t device,
		       bool subsystem_known, uint16_t subsystem)
{
	/* Pass 1: exact match (vendor, device, subsystem) */
	for (size_t i = 0; i < REGISTRY_COUNT; i++) {
		const struct everlive_device_desc *d = &kEverliveCardRegistry[i];
		if (d->vendor_id == vendor && d->device_id == device &&
		    d->subsystem_id != 0 && subsystem_known &&
		    d->subsystem_id == subsystem)
			return d;
	}

	/* Pass 2: wildcard subsystem entries (match any/unknown subsystem) */
	for (size_t i = 0; i < REGISTRY_COUNT; i++) {
		const struct everlive_device_desc *d = &kEverliveCardRegistry[i];
		if (d->vendor_id == vendor && d->device_id == device &&
		    d->subsystem_id == 0)
			return d;
	}

	/* Pass 3: per-device fallback, data-driven via fallback_match.  This
	 * replaces the old hard-coded 0x0054 -> "gc573" special case.  It only
	 * applies when the subsystem is known, so an unreadable sysfs file can
	 * never turn a GC570D into a GC573.
	 */
	if (subsystem_known) {
		for (size_t i = 0; i < REGISTRY_COUNT; i++) {
			const struct everlive_device_desc *d =
				&kEverliveCardRegistry[i];
			if (d->vendor_id == vendor && d->device_id == device &&
			    d->fallback_match)
				return d;
		}
	}

	return NULL;
}

const struct everlive_device_desc *everlive_match_card(uint16_t vendor,
						       uint16_t device,
						       uint16_t subsystem)
{
	return everlive_match_card_ex(vendor, device, true, subsystem);
}

/*
 * Read a 16-bit hex value from sysfs.  Returns 0 on success and stores the
 * value in @out, or a negative errno on failure.  Callers must not confuse a
 * read failure with the legitimate value 0 (which is a wildcard sentinel).
 */
static int read_sysfs_hex16(const char *path, uint16_t *out)
{
	FILE *f;
	char buf[32];
	char *end = NULL;
	unsigned long val;

	if (!path || !out)
		return -EINVAL;

	f = fopen(path, "r");
	if (!f)
		return -errno;

	if (!fgets(buf, sizeof(buf), f)) {
		fclose(f);
		return -EIO;
	}
	fclose(f);

	errno = 0;
	val = strtoul(buf, &end, 16);
	if (end == buf || errno == ERANGE || val > 0xffff)
		return -EINVAL;

	while (*end == ' ' || *end == '\t' || *end == '\n' || *end == '\r')
		end++;
	if (*end != '\0')
		return -EINVAL;

	*out = (uint16_t)val;
	return 0;
}

static int read_iommu_group(const char *dev_dir)
{
	char path[PATH_MAX];
	char target[PATH_MAX];

	int n = snprintf(path, sizeof(path), "%s/iommu_group", dev_dir);
	if (n < 0 || (size_t)n >= sizeof(path))
		return -1;

	ssize_t len = readlink(path, target, sizeof(target) - 1);
	if (len <= 0)
		return -1;

	target[len] = '\0';
	char *slash = strrchr(target, '/');
	if (!slash)
		return -1;

	return (int)strtol(slash + 1, NULL, 10);
}

bool everlive_is_pci_vfio_bound(const char *pci_bdf, const char *sysfs_pci_root)
{
	if (!pci_bdf || !*pci_bdf)
		return false;

	const char *root = (sysfs_pci_root && *sysfs_pci_root) ?
			    sysfs_pci_root : DEFAULT_PCI_SYSFS_PATH;

	char driver_link[PATH_MAX];
	char target[PATH_MAX];

	snprintf(driver_link, sizeof(driver_link), "%s/%s/driver", root, pci_bdf);
	ssize_t len = readlink(driver_link, target, sizeof(target) - 1);
	if (len <= 0)
		return false;

	target[len] = '\0';
	char *slash = strrchr(target, '/');
	const char *driver_name = slash ? (slash + 1) : target;

	return (strcmp(driver_name, "vfio-pci") == 0);
}

int everlive_detect_installed_cards(struct everlive_device *out_devices,
				    size_t max_devices,
				    const char *sysfs_pci_root)
{
	if (!out_devices || max_devices == 0)
		return 0;

	const char *root = (sysfs_pci_root && *sysfs_pci_root) ?
			    sysfs_pci_root : DEFAULT_PCI_SYSFS_PATH;

	DIR *dir = opendir(root);
	if (!dir)
		return 0;

	size_t found_count = 0;
	struct dirent *ent;

	while ((ent = readdir(dir)) != NULL) {
		if (ent->d_name[0] == '.')
			continue;

		char dev_path[512];
		snprintf(dev_path, sizeof(dev_path), "%s/%s", root, ent->d_name);

		char vendor_path[PATH_MAX];
		char device_path[PATH_MAX];
		char subsystem_path[PATH_MAX];

		snprintf(vendor_path, sizeof(vendor_path), "%s/vendor", dev_path);
		snprintf(device_path, sizeof(device_path), "%s/device", dev_path);
		snprintf(subsystem_path, sizeof(subsystem_path), "%s/subsystem_device", dev_path);

		uint16_t vendor = 0;
		uint16_t device = 0;
		uint16_t subsystem = 0;
		bool subsystem_known;

		if (read_sysfs_hex16(vendor_path, &vendor) < 0 ||
		    read_sysfs_hex16(device_path, &device) < 0)
			continue;

		subsystem_known =
			read_sysfs_hex16(subsystem_path, &subsystem) == 0;

		const struct everlive_device_desc *desc =
			everlive_match_card_ex(vendor, device,
					       subsystem_known, subsystem);

		if (desc) {
			struct everlive_device *dev = &out_devices[found_count];
			memset(dev, 0, sizeof(*dev));
			dev->desc = desc;
			snprintf(dev->pci_bdf, sizeof(dev->pci_bdf), "%.31s", ent->d_name);
			dev->iommu_group = read_iommu_group(dev_path);
			dev->is_vfio_bound = everlive_is_pci_vfio_bound(ent->d_name, root);

			found_count++;
			if (found_count >= max_devices)
				break;
		}
	}

	closedir(dir);
	return (int)found_count;
}

const struct everlive_card_resources *
everlive_card_resources_for(const char *model_slug)
{
	if (!model_slug || !*model_slug)
		return NULL;

	for (size_t i = 0; i < RESOURCES_COUNT; i++) {
		if (strcmp(kEverliveCardResources[i].model_slug, model_slug) == 0)
			return &kEverliveCardResources[i];
	}
	return NULL;
}

int everlive_format_pci_slug(const char *pci_bdf, char *buf, size_t size)
{
	const char *p = pci_bdf;
	size_t out = 0;
	bool need_dash = false;
	bool have_alnum = false;

	if (!pci_bdf || !*pci_bdf || !buf || size == 0)
		return -EINVAL;

	if (strncasecmp(p, "0000:", 5) == 0)
		p += 5;

	for (; *p; p++) {
		unsigned char ch = (unsigned char)*p;

		if (ch >= 'A' && ch <= 'Z')
			ch = (unsigned char)(ch - 'A' + 'a');

		if ((ch >= '0' && ch <= '9') || (ch >= 'a' && ch <= 'z')) {
			if (need_dash && have_alnum) {
				if (out + 1 >= size)
					return -ENAMETOOLONG;
				buf[out++] = '-';
			}
			need_dash = false;
			have_alnum = true;
			if (out + 1 >= size)
				return -ENAMETOOLONG;
			buf[out++] = (char)ch;
		} else {
			if (have_alnum)
				need_dash = true;
		}
	}

	if (!have_alnum)
		return -EINVAL;

	buf[out] = '\0';
	return 0;
}

static int expand_bdf_template(const char *tmpl, const char *slug,
			       char *buf, size_t size)
{
	const char *p = tmpl;
	size_t out = 0;
	size_t slug_len = strlen(slug);

	if (!tmpl || !*tmpl || !buf || size == 0)
		return -EINVAL;

	while (*p) {
		if (strncmp(p, "{bdf}", 5) == 0) {
			if (out + slug_len >= size)
				return -ENAMETOOLONG;
			memcpy(buf + out, slug, slug_len);
			out += slug_len;
			p += 5;
		} else {
			if (out + 1 >= size)
				return -ENAMETOOLONG;
			buf[out++] = *p++;
		}
	}

	buf[out] = '\0';
	return 0;
}

static int resolve_card_template(const char *default_val, const char *tmpl_val,
				 const char *pci_bdf, char *buf, size_t size)
{
	char slug[64];
	int ret;

	if (!buf || size == 0)
		return -EINVAL;
	if (!default_val || !*default_val)
		return -ENOTSUP;

	if (pci_bdf && *pci_bdf) {
		if (!tmpl_val || !*tmpl_val)
			return -ENOTSUP;
		ret = everlive_format_pci_slug(pci_bdf, slug, sizeof(slug));
		if (ret < 0)
			return ret;
		return expand_bdf_template(tmpl_val, slug, buf, size);
	}

	if (strlen(default_val) >= size)
		return -ENAMETOOLONG;
	memcpy(buf, default_val, strlen(default_val) + 1);
	return 0;
}

int everlive_card_socket_name(const char *model_slug, const char *pci_bdf,
			      char *buf, size_t size)
{
	const struct everlive_card_resources *res;

	if (!model_slug || !*model_slug || !buf || size == 0)
		return -EINVAL;
	res = everlive_card_resources_for(model_slug);
	if (!res)
		return -ENOENT;
	return resolve_card_template(res->socket_name, res->socket_template,
				     pci_bdf, buf, size);
}

int everlive_card_shm_name(const char *model_slug, const char *pci_bdf,
			   char *buf, size_t size)
{
	const struct everlive_card_resources *res;
	int ret;

	if (!model_slug || !*model_slug || !buf || size == 0)
		return -EINVAL;
	res = everlive_card_resources_for(model_slug);
	if (!res)
		return -ENOENT;
	ret = resolve_card_template(res->shm_name, res->shm_template,
				    pci_bdf, buf, size);
	if (ret == 0 && strlen(buf) >= 64)
		return -ENAMETOOLONG;
	return ret;
}

int everlive_card_audio_tap_name(const char *model_slug, const char *pci_bdf,
				 char *buf, size_t size)
{
	const struct everlive_card_resources *res;

	if (!model_slug || !*model_slug || !buf || size == 0)
		return -EINVAL;
	res = everlive_card_resources_for(model_slug);
	if (!res)
		return -ENOENT;
	return resolve_card_template(res->audio_tap, res->audio_tap_template,
				     pci_bdf, buf, size);
}

int everlive_card_audio_node_name(const char *model_slug,
				  unsigned int input_index,
				  const char *pci_bdf,
				  char *buf, size_t size)
{
	const struct everlive_card_resources *res;

	if (!model_slug || !*model_slug || !buf || size == 0)
		return -EINVAL;
	res = everlive_card_resources_for(model_slug);
	if (!res)
		return -ENOENT;
	if (res->audio_node_count == 0)
		return -ENOTSUP;
	if (input_index >= res->audio_node_count)
		return -EINVAL;
	return resolve_card_template(res->audio_nodes[input_index],
				     res->audio_node_templates[input_index],
				     pci_bdf, buf, size);
}
