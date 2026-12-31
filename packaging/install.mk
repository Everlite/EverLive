# SPDX-License-Identifier: GPL-2.0-only
#
# EverLive — unified install, uninstall, manifest, and staging rules.
# Included from the top-level Makefile.

MANIFEST_PATH  ?= $(EVERLIVE_LIBDIR)/install-manifest.txt
MANIFEST_OWNER ?= root:root
PACKAGE_MARKER ?= none
MANIFEST_TOOL  := $(PKG_DIR)/install-manifest.sh

HWS_BINS := hws_user_streamer hws_user_probe

APP_INSTALL_PATHS := \
	$(EVERLIVE_LIBDIR)/VERSION \
	$(EVERLIVE_LIBDIR)/play.sh \
	$(EVERLIVE_LIBDIR)/$(VIEWER_DIR)/everlive_viewer.py \
	$(addprefix $(EVERLIVE_LIBDIR)/$(VIEWER_DIR)/,$(VIEWER_PY)) \
	$(addprefix $(EVERLIVE_LIBDIR)/$(VIEWER_DIR)/,$(VIEWER_ASSETS)) \
	$(EVERLIVE_LIBDIR)/$(VIEWER_DIR)/everlive.png \
	$(EVERLIVE_LIBDIR)/$(VIEWER_DIR)/everlive.bmp \
	$(EVERLIVE_LIBDIR)/$(CAM_DIR)/everlive_camd \
	$(LIBDIR)/libeverlive-fg-native.so \
	$(BINDIR)/everlive \
	$(DATADIR)/applications/everlive.desktop \
	$(foreach sz,$(ICON_SIZES),$(DATADIR)/icons/hicolor/$(sz)x$(sz)/apps/everlive.png) \
	$(DATADIR)/icons/hicolor/scalable/apps/everlive.png \
	$(DATADIR)/pixmaps/everlive.bmp

GC553_SHARED_PY := $(EVERLIVE_LIBDIR)/$(VIEWER_DIR)/gc553g2_control.py
GC553_RULE_PATH := $(SYSLIBDIR)/udev/rules.d/70-everlive-gc553.rules

SYSTEM_INSTALL_PATHS := \
	$(addprefix $(EVERLIVE_LIBDIR)/$(GC573_DIR)/,$(GC573_BINS) vfio_pci_bind.sh) \
	$(addprefix $(EVERLIVE_LIBDIR)/$(GC570D_DIR)/,$(GC570D_BINS) gc570d-vfio-bind.sh gc570d-sleep.sh) \
	$(EVERLIVE_LIBDIR)/$(CORE_DIR)/everlive-ctl \
	$(EVERLIVE_LIBDIR)/$(CORE_DIR)/everlive-service.sh \
	$(LIBEXECDIR)/everlive-vfio-bind \
	$(LIBEXECDIR)/everlive-setcap \
	$(LIBEXECDIR)/everlive-card-env \
	$(LIBEXECDIR)/vfio_pci_bind.sh \
	$(LIBEXECDIR)/gc570d-vfio-bind.sh \
	$(LIBEXECDIR)/everlive-sleep \
	$(SYSLIBDIR)/udev/rules.d/70-everlive.rules \
	$(SYSLIBDIR)/udev/rules.d/99-gc570d-vfio.rules \
	$(SYSLIBDIR)/udev/rules.d/70-everlive-vfio.rules \
	$(SYSLIBDIR)/modprobe.d/everlive-v4l2loopback.conf \
	$(SYSLIBDIR)/modprobe.d/blacklist-everlive-legacy.conf \
	$(SYSLIBDIR)/modules-load.d/everlive-vfio.conf \
	$(SYSLIBDIR)/systemd/system-sleep/everlive-sleep.sh \
	$(SYSLIBDIR)/systemd/system-sleep/gc570d-sleep.sh \
	$(SYSLIBDIR)/systemd/user/everlive.service \
	$(SYSLIBDIR)/systemd/user/opengc570d-userd.service \
	$(SYSDATADIR)/pipewire/pipewire.conf.d/50-everlive-capture.conf \
	$(SYSDATADIR)/vulkan/implicit_layer.d/VkLayer_EVERLIVE_fg_native.json \
	$(PREFIX)/share/everlive/models/rife-v4.6/flownet.param \
	$(PREFIX)/share/everlive/models/rife-v4.6/flownet.bin \
	$(DOCDIR)/README.md \
	$(DOCDIR)/CHANGELOG.md \
	$(DOCDIR)/gc570d.conf.example

MEMLOCK_FALLBACK_PATHS := \
	$(SYSCONFDIR)/security/limits.d/99-everlive-memlock.conf \
	$(SYSLIBDIR)/systemd/user/everlive.service.d/10-memlock.conf \
	$(SYSLIBDIR)/systemd/user/opengc570d-userd.service.d/10-memlock.conf

HWS_SHARED_PATHS := \
	$(LIBEXECDIR)/everlive-vfio-bind \
	$(LIBEXECDIR)/everlive-setcap \
	$(SYSLIBDIR)/udev/rules.d/70-everlive-vfio.rules

HWS_ONLY_PATHS := \
	$(addprefix $(EVERLIVE_LIBDIR)/$(HWSUHD_DIR)/,$(HWS_BINS) hws-vfio-bind.sh) \
	$(LIBEXECDIR)/hws-vfio-bind.sh \
	$(SYSLIBDIR)/udev/rules.d/99-hwsuhd-vfio.rules

RUST_BINS := everlive-hub everlive-ctl everlive-service gc573_user_streamer \
	everlive_userd gc573_user_probe gc573_user_diag opengc570d-userd \
	hws_user_streamer hws_user_probe everlive-display everlive_camd
RUST_SHIMS := libgc573_v4l2.so libgc570d_v4l2.so libhwsuhd_v4l2.so libeverlive_cam_v4l2.so
RUST_SHIM_LINKS := libgc573-v4l2.so libgc570d-v4l2.so libhwsuhd-v4l2.so libeverlive-cam-v4l2.so

RUST_INSTALL_PATHS := \
	$(addprefix $(BINDIR)/,$(RUST_BINS)) \
	$(BINDIR)/everlive \
	$(addprefix $(EVERLIVE_LIBDIR)/,$(RUST_SHIMS) $(RUST_SHIM_LINKS)) \
	$(LIBDIR)/libeverlive-fg-native.so \
	$(LIBDIR)/libeverlive-vk-pacer.so \
	$(DATADIR)/applications/everlive.desktop \
	$(DATADIR)/licenses/everlive/FontAwesome-LICENSE.txt \
	$(DATADIR)/licenses/everlive/NotoSans-LICENSE.txt

SYSTEM_CONFIG_INSTALL_PATHS := \
	$(EVERLIVE_LIBDIR)/VERSION \
	$(LIBEXECDIR)/everlive-vfio-bind \
	$(LIBEXECDIR)/everlive-setcap \
	$(LIBEXECDIR)/everlive-card-env \
	$(LIBEXECDIR)/everlive-sleep \
	$(SYSLIBDIR)/udev/rules.d/70-everlive.rules \
	$(SYSLIBDIR)/udev/rules.d/99-gc570d-vfio.rules \
	$(SYSLIBDIR)/udev/rules.d/70-everlive-vfio.rules \
	$(SYSLIBDIR)/udev/rules.d/70-everlive-gc553.rules \
	$(SYSLIBDIR)/udev/rules.d/99-hwsuhd-vfio.rules \
	$(SYSLIBDIR)/modprobe.d/everlive-v4l2loopback.conf \
	$(SYSLIBDIR)/modprobe.d/blacklist-everlive-legacy.conf \
	$(SYSLIBDIR)/modules-load.d/everlive-vfio.conf \
	$(SYSLIBDIR)/systemd/system-sleep/everlive-sleep.sh \
	$(SYSLIBDIR)/systemd/user/everlive.service \
	$(SYSLIBDIR)/systemd/user/opengc570d-userd.service \
	$(SYSDATADIR)/pipewire/pipewire.conf.d/50-everlive-capture.conf \
	$(SYSDATADIR)/vulkan/implicit_layer.d/VkLayer_EVERLIVE_fg_native.json \
	$(foreach sz,$(ICON_SIZES),$(DATADIR)/icons/hicolor/$(sz)x$(sz)/apps/everlive.png) \
	$(DATADIR)/icons/hicolor/scalable/apps/everlive.png \
	$(DATADIR)/pixmaps/everlive.bmp \
	$(DATADIR)/everlive/icons/everlive.bmp \
	$(DOCDIR)/README.md \
	$(DOCDIR)/CHANGELOG.md \
	$(DOCDIR)/gc570d.conf.example

.PHONY: install install-legacy install-app install-system install-gc553 install-hws \
	install-rust install-system-config \
	uninstall uninstall-app uninstall-system uninstall-gc553 uninstall-hws \
	print-install-files print-install-hws-files test-install distcheck distcheck-legacy

install: install-rust install-system-config

install-legacy: legacy install-app install-system install-gc553

# Rust-native suite installation (everlive-hub, everlive-ctl, everlive-service,
# engines, V4L2 preload shims, font licenses, and VFIO cap_ipc_lock).
install-rust: rust
	install -d $(DESTDIR)$(BINDIR) $(DESTDIR)$(EVERLIVE_LIBDIR) $(DESTDIR)$(LIBDIR) $(DESTDIR)$(DATADIR)/applications $(DESTDIR)$(DATADIR)/licenses/everlive
	for b in $(RUST_BINS); do \
		install -Dm0755 $(RUST_DIR)/target/release/$$b $(DESTDIR)$(BINDIR)/$$b; \
	done
	ln -sf everlive-hub $(DESTDIR)$(BINDIR)/everlive
	for s in $(RUST_SHIMS); do \
		install -Dm0755 $(RUST_DIR)/target/release/$$s $(DESTDIR)$(EVERLIVE_LIBDIR)/$$s; \
	done
	ln -sf libgc573_v4l2.so $(DESTDIR)$(EVERLIVE_LIBDIR)/libgc573-v4l2.so
	ln -sf libgc570d_v4l2.so $(DESTDIR)$(EVERLIVE_LIBDIR)/libgc570d-v4l2.so
	ln -sf libhwsuhd_v4l2.so $(DESTDIR)$(EVERLIVE_LIBDIR)/libhwsuhd-v4l2.so
	ln -sf libeverlive_cam_v4l2.so $(DESTDIR)$(EVERLIVE_LIBDIR)/libeverlive-cam-v4l2.so
	install -Dm0644 $(NATIVE_FG_DIR)/libeverlive-fg-native.so $(DESTDIR)$(LIBDIR)/libeverlive-fg-native.so
	install -Dm0644 $(NATIVE_FG_DIR)/libeverlive-vk-pacer.so $(DESTDIR)$(LIBDIR)/libeverlive-vk-pacer.so
	install -Dm0644 $(PKG_DIR)/everlive.desktop $(DESTDIR)$(DATADIR)/applications/everlive.desktop
	install -Dm0644 $(RUST_DIR)/crates/everlive-hub/assets/fonts/LICENSE.txt $(DESTDIR)$(DATADIR)/licenses/everlive/FontAwesome-LICENSE.txt
	install -Dm0644 $(RUST_DIR)/crates/everlive-hub/assets/fonts/NotoSans-LICENSE.txt $(DESTDIR)$(DATADIR)/licenses/everlive/NotoSans-LICENSE.txt
	if [ -z "$(DESTDIR)" ] && [ "$$(id -u)" -eq 0 ] && command -v setcap >/dev/null 2>&1; then \
		for b in gc573_user_streamer opengc570d-userd hws_user_streamer; do \
			[ -x $(BINDIR)/$$b ] && $(PKG_DIR)/libexec/everlive-setcap $(BINDIR)/$$b || true; \
		done; \
	fi
	@$(MANIFEST_TOOL) record \
		--destdir "$(DESTDIR)" \
		--manifest "$(MANIFEST_PATH)" \
		--owner "$(MANIFEST_OWNER)" \
		--package "$(PACKAGE_MARKER)" \
		-- $(RUST_INSTALL_PATHS)

# System configuration for the Rust-native suite (zero dependency on legacy/).
install-system-config:
	install -Dm0644 VERSION $(DESTDIR)$(EVERLIVE_LIBDIR)/VERSION
	install -d $(DESTDIR)$(LIBEXECDIR) $(DESTDIR)$(SYSLIBDIR)/udev/rules.d
	install -m0755 $(PKG_DIR)/libexec/everlive-vfio-bind $(PKG_DIR)/libexec/everlive-setcap $(PKG_DIR)/libexec/everlive-card-env $(DESTDIR)$(LIBEXECDIR)/
	sed 's|/usr/local/libexec|$(LIBEXECDIR)|g' $(PKG_DIR)/libexec/everlive-sleep > $(DESTDIR)$(LIBEXECDIR)/everlive-sleep
	chmod 0755 $(DESTDIR)$(LIBEXECDIR)/everlive-sleep
	sed 's|/usr/local/libexec|$(LIBEXECDIR)|g' $(PKG_DIR)/70-everlive.rules > $(DESTDIR)$(SYSLIBDIR)/udev/rules.d/70-everlive.rules
	chmod 0644 $(DESTDIR)$(SYSLIBDIR)/udev/rules.d/70-everlive.rules
	sed 's|/usr/local/libexec|$(LIBEXECDIR)|g' $(GC570D_DIR)/99-gc570d-vfio.rules > $(DESTDIR)$(SYSLIBDIR)/udev/rules.d/99-gc570d-vfio.rules
	chmod 0644 $(DESTDIR)$(SYSLIBDIR)/udev/rules.d/99-gc570d-vfio.rules
	install -m0644 $(PKG_DIR)/70-everlive-vfio.rules $(DESTDIR)$(SYSLIBDIR)/udev/rules.d/70-everlive-vfio.rules
	install -m0644 $(PKG_DIR)/70-everlive-gc553.rules $(DESTDIR)$(SYSLIBDIR)/udev/rules.d/70-everlive-gc553.rules
	sed 's|/usr/local/libexec|$(LIBEXECDIR)|g' $(HWSUHD_DIR)/99-hwsuhd-vfio.rules > $(DESTDIR)$(SYSLIBDIR)/udev/rules.d/99-hwsuhd-vfio.rules
	chmod 0644 $(DESTDIR)$(SYSLIBDIR)/udev/rules.d/99-hwsuhd-vfio.rules
	install -Dm0644 $(PKG_DIR)/everlive-v4l2loopback.modprobe.conf $(DESTDIR)$(SYSLIBDIR)/modprobe.d/everlive-v4l2loopback.conf
	install -Dm0644 $(PKG_DIR)/blacklist-everlive-legacy.conf $(DESTDIR)$(SYSLIBDIR)/modprobe.d/blacklist-everlive-legacy.conf
	install -Dm0644 $(PKG_DIR)/everlive-vfio.modules-load.conf $(DESTDIR)$(SYSLIBDIR)/modules-load.d/everlive-vfio.conf
	install -d $(DESTDIR)$(SYSLIBDIR)/systemd/system-sleep $(DESTDIR)$(SYSLIBDIR)/systemd/user
	ln -sf $(LIBEXECDIR)/everlive-sleep $(DESTDIR)$(SYSLIBDIR)/systemd/system-sleep/everlive-sleep.sh
	sed 's|/usr/local/bin|$(BINDIR)|g' $(CORE_DIR)/everlive.service > $(DESTDIR)$(SYSLIBDIR)/systemd/user/everlive.service
	chmod 0644 $(DESTDIR)$(SYSLIBDIR)/systemd/user/everlive.service
	sed 's|/usr/local/bin|$(BINDIR)|g' $(GC570D_DIR)/opengc570d-userd.service > $(DESTDIR)$(SYSLIBDIR)/systemd/user/opengc570d-userd.service
	chmod 0644 $(DESTDIR)$(SYSLIBDIR)/systemd/user/opengc570d-userd.service
	install -Dm0644 $(PKG_DIR)/50-everlive-capture.conf $(DESTDIR)$(SYSDATADIR)/pipewire/pipewire.conf.d/50-everlive-capture.conf
	install -d $(DESTDIR)$(SYSDATADIR)/vulkan/implicit_layer.d
	sed 's|/usr/local/lib/libeverlive-fg-native.so|$(LIBDIR)/libeverlive-fg-native.so|g' \
		$(NATIVE_FG_DIR)/VkLayer_EVERLIVE_fg_native.json \
		> $(DESTDIR)$(SYSDATADIR)/vulkan/implicit_layer.d/VkLayer_EVERLIVE_fg_native.json
	chmod 0644 $(DESTDIR)$(SYSDATADIR)/vulkan/implicit_layer.d/VkLayer_EVERLIVE_fg_native.json
	for sz in $(ICON_SIZES); do \
		install -Dm0644 $(VIEWER_DIR)/icons/$${sz}x$${sz}/apps/everlive.png \
			$(DESTDIR)$(DATADIR)/icons/hicolor/$${sz}x$${sz}/apps/everlive.png; \
	done
	install -Dm0644 $(VIEWER_DIR)/icons/scalable/apps/everlive.png \
		$(DESTDIR)$(DATADIR)/icons/hicolor/scalable/apps/everlive.png
	install -Dm0644 $(RUST_DIR)/crates/everlive-gc573/assets/everlive.bmp $(DESTDIR)$(DATADIR)/pixmaps/everlive.bmp
	install -Dm0644 $(RUST_DIR)/crates/everlive-gc573/assets/everlive.bmp $(DESTDIR)$(DATADIR)/everlive/icons/everlive.bmp
	install -Dm0644 README.md $(DESTDIR)$(DOCDIR)/README.md
	install -Dm0644 CHANGELOG.md $(DESTDIR)$(DOCDIR)/CHANGELOG.md
	install -Dm0644 $(GC570D_DIR)/gc570d.conf.example $(DESTDIR)$(DOCDIR)/gc570d.conf.example
	@extra_files=""; \
	if [ -f "$(GC573_DIR)/models/rife-v4.6/flownet.param" ] && [ -f "$(GC573_DIR)/models/rife-v4.6/flownet.bin" ]; then \
		install -Dm0644 $(GC573_DIR)/models/rife-v4.6/flownet.param $(DESTDIR)$(PREFIX)/share/everlive/models/rife-v4.6/flownet.param; \
		install -Dm0644 $(GC573_DIR)/models/rife-v4.6/flownet.bin $(DESTDIR)$(PREFIX)/share/everlive/models/rife-v4.6/flownet.bin; \
		extra_files="$(PREFIX)/share/everlive/models/rife-v4.6/flownet.param $(PREFIX)/share/everlive/models/rife-v4.6/flownet.bin"; \
	fi; \
	if ! command -v setcap >/dev/null 2>&1; then \
		install -Dm0644 $(PKG_DIR)/99-everlive-memlock-fallback.conf $(DESTDIR)$(SYSCONFDIR)/security/limits.d/99-everlive-memlock.conf; \
		install -Dm0644 $(PKG_DIR)/10-memlock-fallback.conf $(DESTDIR)$(SYSLIBDIR)/systemd/user/everlive.service.d/10-memlock.conf; \
		install -Dm0644 $(PKG_DIR)/10-memlock-fallback.conf $(DESTDIR)$(SYSLIBDIR)/systemd/user/opengc570d-userd.service.d/10-memlock.conf; \
		extra_files="$$extra_files $(MEMLOCK_FALLBACK_PATHS)"; \
	elif [ -z "$(DESTDIR)" ] && [ "$$(id -u)" -eq 0 ]; then \
		rm -f $(SYSCONFDIR)/security/limits.d/99-everlive-memlock.conf \
			$(SYSCONFDIR)/security/limits.d/99-gc570d-memlock.conf \
			$(SYSLIBDIR)/systemd/user/everlive.service.d/10-memlock.conf \
			$(SYSLIBDIR)/systemd/user/opengc570d-userd.service.d/10-memlock.conf; \
	fi; \
	$(MANIFEST_TOOL) record \
		--destdir "$(DESTDIR)" \
		--manifest "$(MANIFEST_PATH)" \
		--owner "$(MANIFEST_OWNER)" \
		--package "$(PACKAGE_MARKER)" \
		-- $(SYSTEM_CONFIG_INSTALL_PATHS) $$extra_files

# Application runtime: Console Hub, launcher, desktop entry, icons and the
# webcam bridge.  Kept separate so callers can refresh the app without
# rewriting system configuration.
install-app: legacy
	install -Dm0644 VERSION $(L)/VERSION
	install -Dm0755 play.sh $(L)/play.sh
	install -Dm0755 $(VIEWER_DIR)/everlive_viewer.py $(L)/$(VIEWER_DIR)/everlive_viewer.py
	install -m0644 $(addprefix $(VIEWER_DIR)/,$(filter-out gc553g2_control.py,$(VIEWER_PY))) $(L)/$(VIEWER_DIR)/
	@tmp_gc553="$$(mktemp $(L)/$(VIEWER_DIR)/.gc553g2_control.py.XXXXXX)"; \
	install -m0644 $(VIEWER_DIR)/gc553g2_control.py "$$tmp_gc553"; \
	mv -f "$$tmp_gc553" $(L)/$(VIEWER_DIR)/gc553g2_control.py
	install -d $(L)/$(VIEWER_DIR)/fonts
	install -m0644 $(addprefix $(VIEWER_DIR)/,$(VIEWER_ASSETS)) $(L)/$(VIEWER_DIR)/fonts/
	install -Dm0644 $(VIEWER_DIR)/everlive.png $(L)/$(VIEWER_DIR)/everlive.png
	install -Dm0644 $(VIEWER_DIR)/everlive.bmp $(L)/$(VIEWER_DIR)/everlive.bmp
	install -Dm0755 $(CAM_DIR)/everlive_camd $(L)/$(CAM_DIR)/everlive_camd
	install -Dm0644 $(GC573_DIR)/libeverlive-fg-native.so $(DESTDIR)$(LIBDIR)/libeverlive-fg-native.so
	+$(MAKE) -C $(CAM_DIR) install-bin PREFIX=$(PREFIX) BINDIR=$(BINDIR) LIBDIR=$(LIBDIR) INCLUDEDIR=$(INCLUDEDIR) DESTDIR=$(DESTDIR)
	install -d $(DESTDIR)$(BINDIR)
	sed 's|@EVERLIVE_LIBDIR@|$(EVERLIVE_LIBDIR)|g' $(PKG_DIR)/everlive.in > $(DESTDIR)$(BINDIR)/everlive
	chmod 0755 $(DESTDIR)$(BINDIR)/everlive
	install -Dm0644 $(PKG_DIR)/everlive.desktop $(DESTDIR)$(DATADIR)/applications/everlive.desktop
	for sz in $(ICON_SIZES); do \
		install -Dm0644 $(VIEWER_DIR)/icons/$${sz}x$${sz}/apps/everlive.png \
			$(DESTDIR)$(DATADIR)/icons/hicolor/$${sz}x$${sz}/apps/everlive.png; \
	done
	install -Dm0644 $(VIEWER_DIR)/icons/scalable/apps/everlive.png \
		$(DESTDIR)$(DATADIR)/icons/hicolor/scalable/apps/everlive.png
	install -Dm0644 $(VIEWER_DIR)/everlive.bmp $(DESTDIR)$(DATADIR)/pixmaps/everlive.bmp
	@cam_files="$$($(MAKE) --no-print-directory -s -C $(CAM_DIR) print-install-files PREFIX=$(PREFIX) BINDIR=$(BINDIR) LIBDIR=$(LIBDIR) INCLUDEDIR=$(INCLUDEDIR))"; \
	$(MANIFEST_TOOL) record \
		--destdir "$(DESTDIR)" \
		--manifest "$(MANIFEST_PATH)" \
		--owner "$(MANIFEST_OWNER)" \
		--package "$(PACKAGE_MARKER)" \
		-- $(APP_INSTALL_PATHS) $$cam_files

# GC553G2 (AVerMedia Live Gamer ULTRA 2.1, USB 07ca:2553) udev rules & CLI.
install-gc553:
	install -Dm0644 $(PKG_DIR)/70-everlive-gc553.rules $(DESTDIR)$(GC553_RULE_PATH)
	install -d $(L)/$(VIEWER_DIR)
	@tmp_gc553="$$(mktemp $(L)/$(VIEWER_DIR)/.gc553g2_control.py.XXXXXX)"; \
	install -m0644 $(VIEWER_DIR)/gc553g2_control.py "$$tmp_gc553"; \
	mv -f "$$tmp_gc553" $(L)/$(VIEWER_DIR)/gc553g2_control.py
	@$(MANIFEST_TOOL) record \
		--destdir "$(DESTDIR)" \
		--manifest "$(MANIFEST_PATH)" \
		--owner "$(MANIFEST_OWNER)" \
		--package "$(PACKAGE_MARKER)" \
		-- $(GC553_RULE_PATH) $(GC553_SHARED_PY)

# System integration: C library, headers, engine binaries, CLI tools, udev,
# modprobe/modules-load, systemd units, sleep hooks, PipeWire sink, and docs.
install-system: legacy
	+$(MAKE) -C $(CORE_DIR) install-bin PREFIX=$(PREFIX) BINDIR=$(BINDIR) LIBDIR=$(LIBDIR) INCLUDEDIR=$(INCLUDEDIR) DESTDIR=$(DESTDIR)
	+$(MAKE) -C $(GC573_DIR) install-bin PREFIX=$(PREFIX) BINDIR=$(BINDIR) LIBDIR=$(LIBDIR) INCLUDEDIR=$(INCLUDEDIR) DESTDIR=$(DESTDIR)
	+$(MAKE) -C $(GC570D_DIR) install-bin PREFIX=$(PREFIX) BINDIR=$(BINDIR) LIBDIR=$(LIBDIR) INCLUDEDIR=$(INCLUDEDIR) DESTDIR=$(DESTDIR)
	install -d $(L)/$(GC573_DIR) $(L)/$(GC570D_DIR) $(L)/$(CORE_DIR)
	install -m0755 $(addprefix $(GC573_DIR)/,$(GC573_BINS)) $(GC573_DIR)/vfio_pci_bind.sh $(L)/$(GC573_DIR)/
	install -m0755 $(addprefix $(GC570D_DIR)/,$(GC570D_BINS)) $(GC570D_DIR)/gc570d-vfio-bind.sh $(L)/$(GC570D_DIR)/
	install -m0755 $(CORE_DIR)/everlive-ctl $(CORE_DIR)/everlive-service.sh $(L)/$(CORE_DIR)/
	sed 's|/usr/local/libexec|$(LIBEXECDIR)|g' $(GC570D_DIR)/gc570d-sleep.sh > $(L)/$(GC570D_DIR)/gc570d-sleep.sh
	chmod 0755 $(L)/$(GC570D_DIR)/gc570d-sleep.sh
	# Shared VFIO bind/permission helpers and udev rules.
	install -d $(DESTDIR)$(LIBEXECDIR) $(DESTDIR)$(SYSLIBDIR)/udev/rules.d
	install -m0755 $(PKG_DIR)/libexec/everlive-vfio-bind $(PKG_DIR)/libexec/everlive-setcap $(PKG_DIR)/libexec/everlive-card-env $(DESTDIR)$(LIBEXECDIR)/
	install -m0755 $(GC573_DIR)/vfio_pci_bind.sh $(GC570D_DIR)/gc570d-vfio-bind.sh $(DESTDIR)$(LIBEXECDIR)/
	sed 's|/usr/local/libexec|$(LIBEXECDIR)|g' $(PKG_DIR)/70-everlive.rules > $(DESTDIR)$(SYSLIBDIR)/udev/rules.d/70-everlive.rules
	chmod 0644 $(DESTDIR)$(SYSLIBDIR)/udev/rules.d/70-everlive.rules
	sed 's|/usr/local/libexec|$(LIBEXECDIR)|g' $(GC570D_DIR)/99-gc570d-vfio.rules > $(DESTDIR)$(SYSLIBDIR)/udev/rules.d/99-gc570d-vfio.rules
	chmod 0644 $(DESTDIR)$(SYSLIBDIR)/udev/rules.d/99-gc570d-vfio.rules
	install -m0644 $(PKG_DIR)/70-everlive-vfio.rules $(DESTDIR)$(SYSLIBDIR)/udev/rules.d/70-everlive-vfio.rules
	# Legacy /etc rules from older install.sh runs override package rules and
	# may contain the broad VFIO permission rule; remove only on live hosts.
	@if [ -z "$(DESTDIR)" ]; then \
		for f in /etc/udev/rules.d/70-everlive.rules \
		           /etc/udev/rules.d/99-gc570d-vfio.rules; do \
			if [ -f "$$f" ] && grep -q 'SUBSYSTEM=="vfio"' "$$f"; then rm -f "$$f"; fi; \
		done; \
		rm -f $(SYSLIBDIR)/modprobe.d/everlive-vfio.conf; \
		rm -f $(SYSCONFDIR)/security/limits.d/99-gc570d-memlock.conf; \
	fi
	install -Dm0644 $(PKG_DIR)/everlive-v4l2loopback.modprobe.conf $(DESTDIR)$(SYSLIBDIR)/modprobe.d/everlive-v4l2loopback.conf
	install -Dm0644 $(PKG_DIR)/blacklist-everlive-legacy.conf $(DESTDIR)$(SYSLIBDIR)/modprobe.d/blacklist-everlive-legacy.conf
	install -Dm0644 $(PKG_DIR)/everlive-vfio.modules-load.conf $(DESTDIR)$(SYSLIBDIR)/modules-load.d/everlive-vfio.conf
	# Sleep/resume hooks and per-user systemd units.
	install -d $(DESTDIR)$(SYSLIBDIR)/systemd/system-sleep $(DESTDIR)$(SYSLIBDIR)/systemd/user
	sed 's|/usr/local/libexec|$(LIBEXECDIR)|g' $(PKG_DIR)/libexec/everlive-sleep > $(DESTDIR)$(LIBEXECDIR)/everlive-sleep
	chmod 0755 $(DESTDIR)$(LIBEXECDIR)/everlive-sleep
	ln -sf $(LIBEXECDIR)/everlive-sleep $(DESTDIR)$(SYSLIBDIR)/systemd/system-sleep/everlive-sleep.sh
	ln -sf $(EVERLIVE_LIBDIR)/$(GC570D_DIR)/gc570d-sleep.sh $(DESTDIR)$(SYSLIBDIR)/systemd/system-sleep/gc570d-sleep.sh
	sed 's|/usr/local/bin|$(BINDIR)|g' $(CORE_DIR)/everlive.service > $(DESTDIR)$(SYSLIBDIR)/systemd/user/everlive.service
	chmod 0644 $(DESTDIR)$(SYSLIBDIR)/systemd/user/everlive.service
	sed 's|/usr/local/bin|$(BINDIR)|g' $(GC570D_DIR)/opengc570d-userd.service > $(DESTDIR)$(SYSLIBDIR)/systemd/user/opengc570d-userd.service
	chmod 0644 $(DESTDIR)$(SYSLIBDIR)/systemd/user/opengc570d-userd.service
	# PipeWire dedicated capture sink (EverLive Capture Audio)
	install -Dm0644 $(PKG_DIR)/50-everlive-capture.conf $(DESTDIR)$(SYSDATADIR)/pipewire/pipewire.conf.d/50-everlive-capture.conf
	# Native Vulkan framegen implicit layer manifest (gated on EVERLIVE_FG_NATIVE=1)
	install -d $(DESTDIR)$(SYSDATADIR)/vulkan/implicit_layer.d
	sed 's|/usr/local/lib/libeverlive-fg-native.so|$(LIBDIR)/libeverlive-fg-native.so|g' \
		$(GC573_DIR)/VkLayer_EVERLIVE_fg_native.json \
		> $(DESTDIR)$(SYSDATADIR)/vulkan/implicit_layer.d/VkLayer_EVERLIVE_fg_native.json
	chmod 0644 $(DESTDIR)$(SYSDATADIR)/vulkan/implicit_layer.d/VkLayer_EVERLIVE_fg_native.json
	@if [ -f "$(GC573_DIR)/models/rife-v4.6/flownet.param" ] && [ -f "$(GC573_DIR)/models/rife-v4.6/flownet.bin" ]; then \
		install -Dm0644 $(GC573_DIR)/models/rife-v4.6/flownet.param $(DESTDIR)$(PREFIX)/share/everlive/models/rife-v4.6/flownet.param; \
		install -Dm0644 $(GC573_DIR)/models/rife-v4.6/flownet.bin $(DESTDIR)$(PREFIX)/share/everlive/models/rife-v4.6/flownet.bin; \
	fi
	# Documentation
	install -Dm0644 README.md $(DESTDIR)$(DOCDIR)/README.md
	install -Dm0644 CHANGELOG.md $(DESTDIR)$(DOCDIR)/CHANGELOG.md
	install -Dm0644 $(GC570D_DIR)/gc570d.conf.example $(DESTDIR)$(DOCDIR)/gc570d.conf.example
	# cap_ipc_lock is the primary memlock mechanism.  Install a bounded
	# limits.d/unit drop-in only when setcap is unavailable on this host.
	@extra_memlock=""; \
	if ! command -v setcap >/dev/null 2>&1; then \
		install -Dm0644 $(PKG_DIR)/99-everlive-memlock-fallback.conf $(DESTDIR)$(SYSCONFDIR)/security/limits.d/99-everlive-memlock.conf; \
		install -Dm0644 $(PKG_DIR)/10-memlock-fallback.conf $(DESTDIR)$(SYSLIBDIR)/systemd/user/everlive.service.d/10-memlock.conf; \
		install -Dm0644 $(PKG_DIR)/10-memlock-fallback.conf $(DESTDIR)$(SYSLIBDIR)/systemd/user/opengc570d-userd.service.d/10-memlock.conf; \
		extra_memlock="$(MEMLOCK_FALLBACK_PATHS)"; \
	elif [ -z "$(DESTDIR)" ] && [ "$$(id -u)" -eq 0 ]; then \
		rm -f $(SYSCONFDIR)/security/limits.d/99-everlive-memlock.conf \
			$(SYSCONFDIR)/security/limits.d/99-gc570d-memlock.conf \
			$(SYSLIBDIR)/systemd/user/everlive.service.d/10-memlock.conf \
			$(SYSLIBDIR)/systemd/user/opengc570d-userd.service.d/10-memlock.conf; \
		$(LIBEXECDIR)/everlive-setcap \
			$(BINDIR)/gc573_user_streamer \
			$(BINDIR)/gc573_user_probe \
			$(BINDIR)/gc573_user_diag \
			$(BINDIR)/opengc570d-userd \
			$(L)/$(GC573_DIR)/gc573_user_streamer \
			$(L)/$(GC573_DIR)/gc573_user_probe \
			$(L)/$(GC573_DIR)/gc573_user_diag \
			$(L)/$(GC570D_DIR)/opengc570d-userd || true; \
	fi; \
	core_files="$$($(MAKE) --no-print-directory -s -C $(CORE_DIR) print-install-files PREFIX=$(PREFIX) BINDIR=$(BINDIR) LIBDIR=$(LIBDIR) INCLUDEDIR=$(INCLUDEDIR))"; \
	gc573_files="$$($(MAKE) --no-print-directory -s -C $(GC573_DIR) print-install-files PREFIX=$(PREFIX) BINDIR=$(BINDIR) LIBDIR=$(LIBDIR) INCLUDEDIR=$(INCLUDEDIR))"; \
	gc570d_files="$$($(MAKE) --no-print-directory -s -C $(GC570D_DIR) print-install-files PREFIX=$(PREFIX) BINDIR=$(BINDIR) LIBDIR=$(LIBDIR) INCLUDEDIR=$(INCLUDEDIR))"; \
	$(MANIFEST_TOOL) record \
		--destdir "$(DESTDIR)" \
		--manifest "$(MANIFEST_PATH)" \
		--owner "$(MANIFEST_OWNER)" \
		--package "$(PACKAGE_MARKER)" \
		-- $(SYSTEM_INSTALL_PATHS) $$extra_memlock $$core_files $$gc573_files $$gc570d_files

# Opt-in HWS UHD (ACASIS VS2583 / AVMatrix VC12-4K) engine and udev rules.
install-hws: hwsuhd
	+$(MAKE) -C $(HWSUHD_DIR) install-bin PREFIX=$(PREFIX) BINDIR=$(BINDIR) LIBDIR=$(LIBDIR) INCLUDEDIR=$(INCLUDEDIR) DESTDIR=$(DESTDIR)
	install -d $(L)/$(HWSUHD_DIR) $(DESTDIR)$(LIBEXECDIR) $(DESTDIR)$(SYSLIBDIR)/udev/rules.d
	install -m0755 $(addprefix $(HWSUHD_DIR)/,$(HWS_BINS)) $(HWSUHD_DIR)/hws-vfio-bind.sh $(L)/$(HWSUHD_DIR)/
	install -m0755 $(HWSUHD_DIR)/hws-vfio-bind.sh $(PKG_DIR)/libexec/everlive-vfio-bind $(PKG_DIR)/libexec/everlive-setcap $(DESTDIR)$(LIBEXECDIR)/
	sed 's|/usr/local/libexec|$(LIBEXECDIR)|g' $(HWSUHD_DIR)/99-hwsuhd-vfio.rules > $(DESTDIR)$(SYSLIBDIR)/udev/rules.d/99-hwsuhd-vfio.rules
	chmod 0644 $(DESTDIR)$(SYSLIBDIR)/udev/rules.d/99-hwsuhd-vfio.rules
	install -m0644 $(PKG_DIR)/70-everlive-vfio.rules $(DESTDIR)$(SYSLIBDIR)/udev/rules.d/70-everlive-vfio.rules
	@if [ -z "$(DESTDIR)" ] && [ "$$(id -u)" -eq 0 ] && command -v setcap >/dev/null 2>&1; then \
		$(LIBEXECDIR)/everlive-setcap \
			$(BINDIR)/hws_user_streamer \
			$(BINDIR)/hws_user_probe \
			$(L)/$(HWSUHD_DIR)/hws_user_streamer \
			$(L)/$(HWSUHD_DIR)/hws_user_probe || true; \
	fi
	@hws_files="$$($(MAKE) --no-print-directory -s -C $(HWSUHD_DIR) print-install-files PREFIX=$(PREFIX) BINDIR=$(BINDIR) LIBDIR=$(LIBDIR) INCLUDEDIR=$(INCLUDEDIR))"; \
	$(MANIFEST_TOOL) record \
		--destdir "$(DESTDIR)" \
		--manifest "$(MANIFEST_PATH)" \
		--owner "$(MANIFEST_OWNER)" \
		--package "$(PACKAGE_MARKER)" \
		-- $(HWS_ONLY_PATHS) $(HWS_SHARED_PATHS) $$hws_files

uninstall:
	@if [ -f "$(DESTDIR)$(MANIFEST_PATH)" ]; then \
		$(MANIFEST_TOOL) remove --destdir "$(DESTDIR)" --manifest "$(MANIFEST_PATH)"; \
	else \
		$(MAKE) uninstall-app uninstall-system uninstall-gc553 uninstall-hws PREFIX=$(PREFIX) DESTDIR=$(DESTDIR); \
	fi

uninstall-app:
	@if [ -f "$(DESTDIR)$(MANIFEST_PATH)" ]; then \
		cam_files="$$($(MAKE) --no-print-directory -s -C $(CAM_DIR) print-install-files PREFIX=$(PREFIX) BINDIR=$(BINDIR) LIBDIR=$(LIBDIR) INCLUDEDIR=$(INCLUDEDIR))"; \
		$(MANIFEST_TOOL) remove --destdir "$(DESTDIR)" --manifest "$(MANIFEST_PATH)" \
			--only-paths $(APP_INSTALL_PATHS) $$cam_files; \
	else \
		$(MAKE) -C $(CAM_DIR) uninstall-bin PREFIX=$(PREFIX) BINDIR=$(BINDIR) LIBDIR=$(LIBDIR) INCLUDEDIR=$(INCLUDEDIR) DESTDIR=$(DESTDIR); \
		rm -f $(addprefix $(DESTDIR),$(APP_INSTALL_PATHS)); \
		rmdir $(DESTDIR)$(EVERLIVE_LIBDIR)/$(VIEWER_DIR)/fonts \
			$(DESTDIR)$(EVERLIVE_LIBDIR)/$(VIEWER_DIR) \
			$(DESTDIR)$(EVERLIVE_LIBDIR)/$(CAM_DIR) \
			$(DESTDIR)$(EVERLIVE_LIBDIR)/tools \
			$(DESTDIR)$(EVERLIVE_LIBDIR) 2>/dev/null || true; \
	fi

uninstall-gc553:
	@if [ -f "$(DESTDIR)$(MANIFEST_PATH)" ]; then \
		extra_py=""; \
		if [ ! -e "$(DESTDIR)$(EVERLIVE_LIBDIR)/$(VIEWER_DIR)/everlive_viewer.py" ]; then \
			extra_py="$(GC553_SHARED_PY)"; \
		fi; \
		$(MANIFEST_TOOL) remove --destdir "$(DESTDIR)" --manifest "$(MANIFEST_PATH)" \
			--only-paths $(GC553_RULE_PATH) $$extra_py; \
	else \
		rm -f $(DESTDIR)$(GC553_RULE_PATH); \
		if [ ! -e "$(DESTDIR)$(EVERLIVE_LIBDIR)/$(VIEWER_DIR)/everlive_viewer.py" ]; then \
			rm -f $(DESTDIR)$(GC553_SHARED_PY); \
			rmdir $(DESTDIR)$(EVERLIVE_LIBDIR)/$(VIEWER_DIR) \
				$(DESTDIR)$(EVERLIVE_LIBDIR)/tools \
				$(DESTDIR)$(EVERLIVE_LIBDIR) 2>/dev/null || true; \
		fi; \
	fi

uninstall-system:
	@if [ -f "$(DESTDIR)$(MANIFEST_PATH)" ]; then \
		core_files="$$($(MAKE) --no-print-directory -s -C $(CORE_DIR) print-install-files PREFIX=$(PREFIX) BINDIR=$(BINDIR) LIBDIR=$(LIBDIR) INCLUDEDIR=$(INCLUDEDIR))"; \
		gc573_files="$$($(MAKE) --no-print-directory -s -C $(GC573_DIR) print-install-files PREFIX=$(PREFIX) BINDIR=$(BINDIR) LIBDIR=$(LIBDIR) INCLUDEDIR=$(INCLUDEDIR))"; \
		gc570d_files="$$($(MAKE) --no-print-directory -s -C $(GC570D_DIR) print-install-files PREFIX=$(PREFIX) BINDIR=$(BINDIR) LIBDIR=$(LIBDIR) INCLUDEDIR=$(INCLUDEDIR))"; \
		$(MANIFEST_TOOL) remove --destdir "$(DESTDIR)" --manifest "$(MANIFEST_PATH)" \
			--only-paths $(SYSTEM_INSTALL_PATHS) $(MEMLOCK_FALLBACK_PATHS) \
			$$core_files $$gc573_files $$gc570d_files; \
	else \
		$(MAKE) -C $(CORE_DIR) uninstall-bin PREFIX=$(PREFIX) BINDIR=$(BINDIR) LIBDIR=$(LIBDIR) INCLUDEDIR=$(INCLUDEDIR) DESTDIR=$(DESTDIR); \
		$(MAKE) -C $(GC573_DIR) uninstall-bin PREFIX=$(PREFIX) BINDIR=$(BINDIR) LIBDIR=$(LIBDIR) INCLUDEDIR=$(INCLUDEDIR) DESTDIR=$(DESTDIR); \
		$(MAKE) -C $(GC570D_DIR) uninstall-bin PREFIX=$(PREFIX) BINDIR=$(BINDIR) LIBDIR=$(LIBDIR) INCLUDEDIR=$(INCLUDEDIR) DESTDIR=$(DESTDIR); \
		rm -f $(addprefix $(DESTDIR),$(SYSTEM_INSTALL_PATHS) $(MEMLOCK_FALLBACK_PATHS)); \
		rmdir $(DESTDIR)$(SYSLIBDIR)/systemd/user/everlive.service.d \
			$(DESTDIR)$(SYSLIBDIR)/systemd/user/opengc570d-userd.service.d \
			$(DESTDIR)$(PREFIX)/share/everlive/models/rife-v4.6 \
			$(DESTDIR)$(PREFIX)/share/everlive/models \
			$(DESTDIR)$(PREFIX)/share/everlive \
			$(DESTDIR)$(DOCDIR) \
			$(DESTDIR)$(EVERLIVE_LIBDIR)/$(GC573_DIR) \
			$(DESTDIR)$(EVERLIVE_LIBDIR)/$(GC570D_DIR) \
			$(DESTDIR)$(EVERLIVE_LIBDIR)/$(CORE_DIR) \
			$(DESTDIR)$(EVERLIVE_LIBDIR)/tools \
			$(DESTDIR)$(EVERLIVE_LIBDIR) 2>/dev/null || true; \
	fi

uninstall-hws:
	@if [ -f "$(DESTDIR)$(MANIFEST_PATH)" ]; then \
		hws_files="$$($(MAKE) --no-print-directory -s -C $(HWSUHD_DIR) print-install-files PREFIX=$(PREFIX) BINDIR=$(BINDIR) LIBDIR=$(LIBDIR) INCLUDEDIR=$(INCLUDEDIR))"; \
		shared=""; \
		if [ ! -e "$(DESTDIR)$(SYSLIBDIR)/udev/rules.d/70-everlive.rules" ] && \
		   [ ! -e "$(DESTDIR)$(SYSLIBDIR)/udev/rules.d/99-gc570d-vfio.rules" ]; then \
			shared="$(HWS_SHARED_PATHS)"; \
		fi; \
		$(MANIFEST_TOOL) remove --destdir "$(DESTDIR)" --manifest "$(MANIFEST_PATH)" \
			--only-paths $(HWS_ONLY_PATHS) $$shared $$hws_files; \
	else \
		$(MAKE) -C $(HWSUHD_DIR) uninstall-bin PREFIX=$(PREFIX) BINDIR=$(BINDIR) LIBDIR=$(LIBDIR) INCLUDEDIR=$(INCLUDEDIR) DESTDIR=$(DESTDIR); \
		rm -f $(addprefix $(DESTDIR),$(HWS_ONLY_PATHS)); \
		if [ ! -e "$(DESTDIR)$(SYSLIBDIR)/udev/rules.d/70-everlive.rules" ] && \
		   [ ! -e "$(DESTDIR)$(SYSLIBDIR)/udev/rules.d/99-gc570d-vfio.rules" ]; then \
			rm -f $(addprefix $(DESTDIR),$(HWS_SHARED_PATHS)); \
		fi; \
		rmdir $(DESTDIR)$(EVERLIVE_LIBDIR)/$(HWSUHD_DIR) \
			$(DESTDIR)$(EVERLIVE_LIBDIR)/tools \
			$(DESTDIR)$(EVERLIVE_LIBDIR) 2>/dev/null || true; \
	fi

print-install-files:
	@extra_files=""; \
	if [ -f "$(GC573_DIR)/models/rife-v4.6/flownet.param" ] && [ -f "$(GC573_DIR)/models/rife-v4.6/flownet.bin" ]; then \
		extra_files="$(PREFIX)/share/everlive/models/rife-v4.6/flownet.param $(PREFIX)/share/everlive/models/rife-v4.6/flownet.bin"; \
	fi; \
	if ! command -v setcap >/dev/null 2>&1; then \
		extra_files="$$extra_files $(MEMLOCK_FALLBACK_PATHS)"; \
	fi; \
	printf '%s\n' \
		$(RUST_INSTALL_PATHS) \
		$(SYSTEM_CONFIG_INSTALL_PATHS) \
		$$extra_files \
		$(MANIFEST_PATH) | sed 's|//*|/|g' | LC_ALL=C sort -u

print-install-hws-files:
	@hws_files="$$($(MAKE) --no-print-directory -s -C $(HWSUHD_DIR) print-install-files PREFIX=$(PREFIX) BINDIR=$(BINDIR) LIBDIR=$(LIBDIR) INCLUDEDIR=$(INCLUDEDIR))"; \
	printf '%s\n' \
		$(HWS_ONLY_PATHS) \
		$(HWS_SHARED_PATHS) \
		$$hws_files \
		$(MANIFEST_PATH) | sed 's|//*|/|g' | LC_ALL=C sort -u

test-install:
	$(PYTHON) -m unittest tools/everlive/tests/test_install_staging.py -v

# Out-of-tree tarball build, staged install, and clean-uninstall check.
distcheck:
	@ver="$$(tr -d '[:space:]' < VERSION)"; \
	tmp="$$(mktemp -d)"; \
	trap 'rm -rf "$$tmp"' EXIT; \
	git archive --format=tar --prefix="everlive-$$ver/" HEAD | tar -x -C "$$tmp"; \
	$(MAKE) -C "$$tmp/everlive-$$ver" -j"$(JOBS)"; \
	$(MAKE) -C "$$tmp/everlive-$$ver" install DESTDIR="$$tmp/stage" PREFIX=/usr; \
	test -x "$$tmp/stage/usr/bin/everlive"; \
	test -x "$$tmp/stage/usr/bin/everlive-ctl"; \
	test -f "$$tmp/stage/usr/lib/everlive/install-manifest.txt"; \
	test -f "$$tmp/stage/usr/lib/udev/rules.d/70-everlive-gc553.rules"; \
	$(MAKE) -C "$$tmp/everlive-$$ver" uninstall DESTDIR="$$tmp/stage" PREFIX=/usr; \
	left="$$(find "$$tmp/stage" -type f -o -type l)"; \
	if [ -n "$$left" ]; then \
		echo "distcheck left files behind:" >&2; \
		echo "$$left" >&2; \
		exit 1; \
	fi; \
	echo "distcheck OK (everlive-$$ver)"

distcheck-legacy:
	@ver="$$(tr -d '[:space:]' < VERSION)"; \
	tmp="$$(mktemp -d)"; \
	trap 'rm -rf "$$tmp"' EXIT; \
	git archive --format=tar --prefix="everlive-$$ver/" HEAD | tar -x -C "$$tmp"; \
	$(MAKE) -C "$$tmp/everlive-$$ver" -j"$(JOBS)" legacy; \
	$(MAKE) -C "$$tmp/everlive-$$ver" install-legacy DESTDIR="$$tmp/stage" PREFIX=/usr; \
	test -x "$$tmp/stage/usr/bin/everlive"; \
	test -x "$$tmp/stage/usr/bin/everlive-ctl"; \
	test -f "$$tmp/stage/usr/lib/everlive/install-manifest.txt"; \
	test -f "$$tmp/stage/usr/lib/udev/rules.d/70-everlive-gc553.rules"; \
	$(MAKE) -C "$$tmp/everlive-$$ver" uninstall DESTDIR="$$tmp/stage" PREFIX=/usr; \
	left="$$(find "$$tmp/stage" -type f -o -type l)"; \
	if [ -n "$$left" ]; then \
		echo "distcheck-legacy left files behind:" >&2; \
		echo "$$left" >&2; \
		exit 1; \
	fi; \
	echo "distcheck-legacy OK (everlive-$$ver)"
