# SPDX-License-Identifier: GPL-2.0-only
#
# EverLive — top-level orchestration and system-wide installation.
#
#   make                                        # build core, engines, and CLI
#   make hwsuhd                                 # HWS UHD engine (opt-in, see
#                                               # tools/openhws-userd/README.md)
#   make test                                   # run all unit tests
#   sudo make install                           # system-wide install (PREFIX=/usr/local)
#   make install DESTDIR="$pkgdir" PREFIX=/usr  # distro packaging
#   sudo make uninstall                         # remove system-wide install

PYTHON          ?= python3
PREFIX          ?= /usr/local
DESTDIR         ?=
BINDIR          ?= $(PREFIX)/bin
LIBEXECDIR      ?= $(PREFIX)/libexec
DATADIR         ?= $(PREFIX)/share
LIBDIR          ?= $(PREFIX)/lib
INCLUDEDIR      ?= $(PREFIX)/include
EVERLIVE_LIBDIR ?= $(LIBDIR)/everlive
DOCDIR          ?= $(DATADIR)/doc/everlive

# System directories (systemd, udev, kmod, pipewire, limits)
# These are always read from /usr and /etc by OS daemons regardless of PREFIX.
SYSLIBDIR       ?= /usr/lib
SYSDATADIR      ?= /usr/share
SYSCONFDIR      ?= /etc

# P2-3 / #103: static-analysis tooling.  Everything is overridable so
# contributors can point at locally installed tools.
JOBS            ?= $(shell nproc 2>/dev/null || echo 1)
LINT_TMP        ?= .lint
LINT_CC_GCC     ?= gcc
LINT_CC_CLANG   ?= clang
SCAN_BUILD      ?= $(or $(shell command -v scan-build 2>/dev/null),$(shell command -v scan-build-18 2>/dev/null),scan-build)
CPPCHECK        ?= cppcheck
CLANG_TIDY      ?= clang-tidy
INTERCEPT_BUILD ?= $(or $(shell command -v intercept-build 2>/dev/null),$(shell command -v intercept-build-18 2>/dev/null),intercept-build)
SHELLCHECK      ?= shellcheck
RUFF            ?= ruff
BANDIT          ?= bandit

# P2-3 / #103: the tree uses GNU void-pointer arithmetic (allowed by -std=gnu11)
# and the kernel-derived readl_poll_timeout() statement-expression macro, which
# cppcheck cannot expand; that one file is covered by clang/gcc uninitialised
# analysis instead.
CPPCHECK_FLAGS := --enable=warning,performance,portability \
	--error-exitcode=1 --inline-suppr --std=c11 --language=c \
	--platform=unix64 --suppress=missingIncludeSystem \
	--suppress=missingInclude --suppress=arithOperationsOnVoidPointer \
	--suppress=uninitvar:tools/opengc570d-userd/src/gc570d-audio.c \
	--quiet --template='{file}:{line}:{column}: {severity}:{id}: {message}'
CPPCHECK_INCLUDES := -I tools/libeverlive-core -I tools/libeverlive-core/osd \
	-I tools/libeverlive-core/v4l2 -I tools/opengc573-userd/src \
	-I tools/opengc570d-userd/src -I tools/opengc570d-userd \
	-I tools/openhws-userd/src -I tools/everlive
CPPCHECK_PATHS := tools/libeverlive-core tools/opengc573-userd/src \
	tools/opengc570d-userd/src tools/openhws-userd/src \
	tools/everlive-cam/src tools/everlive/everlive_display.c \
	tools/everlive/everlive_audio_probe.c tests \
	-i tools/libeverlive-core/third_party

CORE_DIR   := tools/libeverlive-core
GC573_DIR  := tools/opengc573-userd
GC570D_DIR := tools/opengc570d-userd
HWSUHD_DIR := tools/openhws-userd
CAM_DIR    := tools/everlive-cam
VIEWER_DIR := tools/everlive
TESTS_DIR  := tests
PKG_DIR    := packaging

GC573_BINS  := gc573_user_streamer everlive_userd gc573_user_probe gc573_user_diag
GC570D_BINS := opengc570d-userd gc570d-ctl
ICON_SIZES  := 16 32 48 64 128 256 512

# Python modules imported by everlive_viewer.py.
VIEWER_PY := everlive_client.py card_profile.py card_profile_data.py \
             service_manager.py app_integrations.py everlive_recorder.py \
             gc553g2_control.py ui_theme.py ui_widgets.py fa_icons.py \
             everlive_multi.py everlive_cam.py
VIEWER_ASSETS := fonts/fa-solid-900.ttf fonts/fa-brands-400.ttf \
                 fonts/LICENSE.txt fonts/chevron-down.png \
                 fonts/NotoSans-Regular.ttf fonts/NotoSans-SemiBold.ttf \
                 fonts/NotoSans-ExtraBold.ttf \
                 fonts/NotoSansMono-SemiBold.ttf \
                 fonts/NotoSans-LICENSE.txt

GC570D_RUNDIR := $(EVERLIVE_LIBDIR)/$(GC570D_DIR)
GC570D_SED := sed -e 's|/usr/local/libexec/|$(GC570D_RUNDIR)/|g' \
		  -e 's|/usr/local/bin/|$(GC570D_RUNDIR)/|g'

L := $(DESTDIR)$(EVERLIVE_LIBDIR)

.PHONY: all core gc573 gc570d hwsuhd cam test check asan tsan coverage fuzz distcheck \
	fuzz-build clean install install-app install-system uninstall uninstall-app \
	uninstall-system osd-theme lint lint-c lint-analyzer lint-tidy lint-shell \
	lint-python release-check abi-check

all: core gc573 gc570d cam

core:
	+$(MAKE) -C $(CORE_DIR)

gc573: core
	+$(MAKE) -C $(GC573_DIR)

gc570d: core
	+$(MAKE) -C $(GC570D_DIR)

# Webcam bridge (everlive_camd + libeverlive-cam-v4l2.so) for the Hub's
# picture-in-picture overlay.
cam: core
	+$(MAKE) -C $(CAM_DIR)

# Not part of `all`: the HWS UHD engine is built and installed on request.
hwsuhd: core
	+$(MAKE) -C $(HWSUHD_DIR)

test: all
	+$(MAKE) -C $(TESTS_DIR) test
	$(PYTHON) -m unittest discover -s tools/everlive/tests

osd-theme:
	$(PYTHON) tools/everlive/gen_osd_theme.py

check: test

# ---------------------------------------------------------------------------
# Static analysis (P2-3 / #103)
# ---------------------------------------------------------------------------
#
# `make lint` is deterministic: each sub-target starts from a clean tree so a
# stale object can never hide a diagnostic.  Temporary files live in
# $(LINT_TMP) and are removed before they are regenerated.
lint: lint-c lint-analyzer lint-tidy lint-shell lint-python

# Strict -Wall -Wextra -Werror builds with both compilers, including the
# opt-in HWS engine and the test binaries.
lint-c:
	+$(MAKE) clean
	+$(MAKE) STRICT=1 CC=$(LINT_CC_GCC) -j$(JOBS)
	+$(MAKE) STRICT=1 CC=$(LINT_CC_GCC) hwsuhd
	+$(MAKE) -C $(TESTS_DIR) clean
	+$(MAKE) -C $(TESTS_DIR) STRICT=1 CC=$(LINT_CC_GCC) -j$(JOBS)
	+$(MAKE) clean
	+$(MAKE) STRICT=1 CC=$(LINT_CC_CLANG) -j$(JOBS)
	+$(MAKE) STRICT=1 CC=$(LINT_CC_CLANG) hwsuhd
	+$(MAKE) -C $(TESTS_DIR) clean
	+$(MAKE) -C $(TESTS_DIR) STRICT=1 CC=$(LINT_CC_CLANG) -j$(JOBS)
	+$(MAKE) clean

# clang static analyzer (default build + hwsuhd) followed by cppcheck.
lint-analyzer:
	@rm -rf $(LINT_TMP)/scan-build
	@mkdir -p $(LINT_TMP)/scan-build
	+$(MAKE) clean
	$(SCAN_BUILD) --status-bugs -o $(LINT_TMP)/scan-build $(MAKE) -j$(JOBS)
	+$(MAKE) clean
	$(SCAN_BUILD) --status-bugs -o $(LINT_TMP)/scan-build $(MAKE) hwsuhd
	+$(MAKE) clean
	$(CPPCHECK) $(CPPCHECK_FLAGS) $(CPPCHECK_INCLUDES) $(CPPCHECK_PATHS)
	@rm -rf $(LINT_TMP)/scan-build

# clang-tidy over every non-third-party translation unit, using a compile
# database produced by intercept-build for the default and hwsuhd builds.
lint-tidy:
	@mkdir -p $(LINT_TMP)/tests
	@rm -f $(LINT_TMP)/compile_commands.json $(LINT_TMP)/tests/compile_commands.json
	+$(MAKE) clean
	$(INTERCEPT_BUILD) --cdb $(LINT_TMP)/compile_commands.json $(MAKE) -j$(JOBS)
	+$(MAKE) clean
	$(INTERCEPT_BUILD) --append --cdb $(LINT_TMP)/compile_commands.json $(MAKE) hwsuhd
	$(PYTHON) tools/run_clang_tidy.py --compdb $(LINT_TMP)/compile_commands.json \
		--clang-tidy $(CLANG_TIDY) --jobs $(JOBS)
	+$(MAKE) clean
	$(INTERCEPT_BUILD) --cdb $(LINT_TMP)/tests/compile_commands.json \
		$(MAKE) -C $(TESTS_DIR) -j$(JOBS)
	$(PYTHON) tools/run_clang_tidy.py \
		--compdb $(LINT_TMP)/tests/compile_commands.json \
		--clang-tidy $(CLANG_TIDY) --jobs $(JOBS) --only-prefix tests
	@rm -f $(LINT_TMP)/compile_commands.json
	@rm -rf $(LINT_TMP)/tests
	+$(MAKE) clean

# Tracked shell scripts plus the extensionless packaging/libexec helpers.
lint-shell:
	@set -e; \
	files=$$(git ls-files '*.sh' ':!legacy/open_gc573-kernel/**'; \
		ls packaging/libexec/*); \
	$(SHELLCHECK) -x -S warning -f gcc $$files

# Ruff (lint + formatting) and bandit with the reviewed baseline.
lint-python:
	$(RUFF) check tools
	$(RUFF) format --check tools
	$(BANDIT) -c pyproject.toml -r tools -b .bandit-baseline.json -q

release-check:
	$(PYTHON) tools/check_version_sync.py --check-binaries

abi-check: all hwsuhd
	$(PYTHON) tools/check_abi.py


asan:
	+$(MAKE) -C $(TESTS_DIR) asan

tsan:
	+$(MAKE) -C $(TESTS_DIR) tsan

# Line coverage for libeverlive-core + host-testable engine modules.  Fails
# when libeverlive-core is below 70% (see tests/coverage_report.py).
coverage:
	+$(MAKE) -C $(TESTS_DIR) coverage

# libFuzzer harnesses (clang required).  FUZZ_TIME is seconds per target.
fuzz:
	+$(MAKE) -C $(TESTS_DIR) fuzz

fuzz-build:
	+$(MAKE) -C $(TESTS_DIR) fuzz-build

clean:
	+$(MAKE) -C $(CORE_DIR) clean
	+$(MAKE) -C $(GC573_DIR) clean
	+$(MAKE) -C $(GC570D_DIR) clean
	+$(MAKE) -C $(HWSUHD_DIR) clean
	+$(MAKE) -C $(CAM_DIR) clean
	+$(MAKE) -C $(TESTS_DIR) clean

install: all install-app install-system

# Application runtime: Console Hub, launcher, desktop entry, icons and the
# webcam bridge.  Kept separate so install.sh can refresh the app without
# rewriting system configuration.
install-app: all
	install -Dm0644 VERSION $(L)/VERSION
	install -Dm0755 play.sh $(L)/play.sh
	install -Dm0755 $(VIEWER_DIR)/everlive_viewer.py $(L)/$(VIEWER_DIR)/everlive_viewer.py
	install -m0644 $(addprefix $(VIEWER_DIR)/,$(VIEWER_PY)) $(L)/$(VIEWER_DIR)/
	install -d $(L)/$(VIEWER_DIR)/fonts
	install -m0644 $(addprefix $(VIEWER_DIR)/,$(VIEWER_ASSETS)) $(L)/$(VIEWER_DIR)/fonts/
	install -Dm0644 $(VIEWER_DIR)/everlive.png $(L)/$(VIEWER_DIR)/everlive.png
	install -Dm0755 $(CAM_DIR)/everlive_camd $(L)/$(CAM_DIR)/everlive_camd
	install -Dm0755 $(CAM_DIR)/everlive_camd $(DESTDIR)$(BINDIR)/everlive_camd
	install -Dm0644 $(CAM_DIR)/libeverlive-cam-v4l2.so $(DESTDIR)$(LIBDIR)/libeverlive-cam-v4l2.so
	install -d $(DESTDIR)$(BINDIR)
	sed 's|@EVERLIVE_LIBDIR@|$(EVERLIVE_LIBDIR)|g' $(PKG_DIR)/everlive.in > $(DESTDIR)$(BINDIR)/everlive
	chmod 0755 $(DESTDIR)$(BINDIR)/everlive
	install -Dm0644 $(PKG_DIR)/everlive.desktop $(DESTDIR)$(DATADIR)/applications/everlive.desktop
	for sz in $(ICON_SIZES); do \
		install -Dm0644 $(VIEWER_DIR)/icons/$${sz}x$${sz}/apps/everlive.png \
			$(DESTDIR)$(DATADIR)/icons/hicolor/$${sz}x$${sz}/apps/everlive.png; \
	done

# System integration: C library, headers, engine binaries and CLI tools.
install-system: all
	+$(MAKE) -C $(CORE_DIR) install PREFIX=$(PREFIX) DESTDIR=$(DESTDIR)
	+$(MAKE) -C $(GC573_DIR) install PREFIX=$(PREFIX) DESTDIR=$(DESTDIR)
	+$(MAKE) -C $(GC570D_DIR) install-bin PREFIX=$(PREFIX) DESTDIR=$(DESTDIR)
	install -d $(L)/$(GC573_DIR) $(L)/$(GC570D_DIR) $(L)/$(CORE_DIR)
	install -m0755 $(addprefix $(GC573_DIR)/,$(GC573_BINS)) $(GC573_DIR)/vfio_pci_bind.sh $(L)/$(GC573_DIR)/
	install -m0755 $(addprefix $(GC570D_DIR)/,$(GC570D_BINS)) $(GC570D_DIR)/gc570d-vfio-bind.sh $(L)/$(GC570D_DIR)/
	install -m0755 $(CORE_DIR)/everlive-ctl $(CORE_DIR)/everlive-service.sh $(L)/$(CORE_DIR)/
	$(GC570D_SED) $(GC570D_DIR)/gc570d-sleep.sh > $(L)/$(GC570D_DIR)/gc570d-sleep.sh
	chmod 0755 $(L)/$(GC570D_DIR)/gc570d-sleep.sh
	# Shared VFIO bind/permission helpers and udev rules.
	install -d $(DESTDIR)$(LIBEXECDIR) $(DESTDIR)$(SYSLIBDIR)/udev/rules.d
	install -m0755 $(PKG_DIR)/libexec/everlive-vfio-bind $(PKG_DIR)/libexec/everlive-setcap $(PKG_DIR)/libexec/everlive-card-env $(DESTDIR)$(LIBEXECDIR)/
	install -m0755 $(GC573_DIR)/vfio_pci_bind.sh $(GC570D_DIR)/gc570d-vfio-bind.sh $(DESTDIR)$(LIBEXECDIR)/
	sed 's|/usr/local|$(PREFIX)|g' $(PKG_DIR)/70-everlive.rules > $(DESTDIR)$(SYSLIBDIR)/udev/rules.d/70-everlive.rules
	chmod 0644 $(DESTDIR)$(SYSLIBDIR)/udev/rules.d/70-everlive.rules
	sed 's|/usr/local|$(PREFIX)|g' $(GC570D_DIR)/99-gc570d-vfio.rules > $(DESTDIR)$(SYSLIBDIR)/udev/rules.d/99-gc570d-vfio.rules
	chmod 0644 $(DESTDIR)$(SYSLIBDIR)/udev/rules.d/99-gc570d-vfio.rules
	install -m0644 $(PKG_DIR)/70-everlive-vfio.rules $(DESTDIR)$(SYSLIBDIR)/udev/rules.d/70-everlive-vfio.rules
	# Old install.sh copies in /etc override package rules and may contain the
	# broad VFIO permission rule; remove only that generated variant.
	@for f in $(DESTDIR)/etc/udev/rules.d/70-everlive.rules \
	           $(DESTDIR)/etc/udev/rules.d/99-gc570d-vfio.rules; do \
		if [ -f "$$f" ] && grep -q 'SUBSYSTEM=="vfio"' "$$f"; then rm -f "$$f"; fi; \
	done
	install -Dm0644 $(PKG_DIR)/everlive-v4l2loopback.modprobe.conf $(DESTDIR)$(SYSLIBDIR)/modprobe.d/everlive-v4l2loopback.conf
	install -Dm0644 $(PKG_DIR)/everlive-vfio.modules-load.conf $(DESTDIR)$(SYSLIBDIR)/modules-load.d/everlive-vfio.conf
	# Do not leave the old global ID binding behind on upgrade.
	rm -f $(DESTDIR)$(SYSLIBDIR)/modprobe.d/everlive-vfio.conf
	# cap_ipc_lock is the primary memlock mechanism.  Install a bounded
	# limits.d/unit drop-in only when setcap is unavailable on this host.
	rm -f $(DESTDIR)$(SYSCONFDIR)/security/limits.d/99-gc570d-memlock.conf
	@if ! command -v setcap >/dev/null 2>&1; then \
		install -Dm0644 $(PKG_DIR)/99-everlive-memlock-fallback.conf $(DESTDIR)$(SYSCONFDIR)/security/limits.d/99-everlive-memlock.conf; \
		install -d $(DESTDIR)$(SYSLIBDIR)/systemd/user/everlive.service.d \
			$(DESTDIR)$(SYSLIBDIR)/systemd/user/opengc570d-userd.service.d; \
		printf '[Service]\nLimitMEMLOCK=1G\n' > $(DESTDIR)$(SYSLIBDIR)/systemd/user/everlive.service.d/10-memlock.conf; \
		printf '[Service]\nLimitMEMLOCK=1G\n' > $(DESTDIR)$(SYSLIBDIR)/systemd/user/opengc570d-userd.service.d/10-memlock.conf; \
	else \
		rm -f $(DESTDIR)$(SYSCONFDIR)/security/limits.d/99-everlive-memlock.conf \
			$(DESTDIR)$(SYSCONFDIR)/security/limits.d/99-gc570d-memlock.conf; \
		rm -f $(DESTDIR)$(SYSLIBDIR)/systemd/user/everlive.service.d/10-memlock.conf \
			$(DESTDIR)$(SYSLIBDIR)/systemd/user/opengc570d-userd.service.d/10-memlock.conf; \
		if [ -z "$(DESTDIR)" ] && [ "$$(id -u)" -eq 0 ]; then \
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
	fi
	# Sleep/resume hooks and per-user service
	install -d $(DESTDIR)$(SYSLIBDIR)/systemd/system-sleep $(DESTDIR)$(SYSLIBDIR)/systemd/user
	sed 's|/usr/local/libexec|$(LIBEXECDIR)|g' $(PKG_DIR)/libexec/everlive-sleep > $(DESTDIR)$(LIBEXECDIR)/everlive-sleep
	chmod 0755 $(DESTDIR)$(LIBEXECDIR)/everlive-sleep
	ln -sf $(LIBEXECDIR)/everlive-sleep $(DESTDIR)$(SYSLIBDIR)/systemd/system-sleep/everlive-sleep.sh
	ln -sf $(GC570D_RUNDIR)/gc570d-sleep.sh $(DESTDIR)$(SYSLIBDIR)/systemd/system-sleep/gc570d-sleep.sh
	$(GC570D_SED) $(GC570D_DIR)/opengc570d-userd.service > $(DESTDIR)$(SYSLIBDIR)/systemd/user/opengc570d-userd.service
	chmod 0644 $(DESTDIR)$(SYSLIBDIR)/systemd/user/opengc570d-userd.service
	# PipeWire dedicated capture sink (EverLive Capture Audio)
	install -Dm0644 $(PKG_DIR)/50-everlive-capture.conf $(DESTDIR)$(SYSDATADIR)/pipewire/pipewire.conf.d/50-everlive-capture.conf
	# Documentation
	install -Dm0644 README.md $(DESTDIR)$(DOCDIR)/README.md
	install -Dm0644 CHANGELOG.md $(DESTDIR)$(DOCDIR)/CHANGELOG.md
	install -Dm0644 $(GC570D_DIR)/gc570d.conf.example $(DESTDIR)$(DOCDIR)/gc570d.conf.example

uninstall: uninstall-app uninstall-system

uninstall-app:
	rm -rf $(L)
	rm -f $(DESTDIR)$(BINDIR)/everlive $(DESTDIR)$(BINDIR)/everlive_camd
	rm -f $(DESTDIR)$(LIBDIR)/libeverlive-cam-v4l2.so
	rm -f $(DESTDIR)$(DATADIR)/applications/everlive.desktop
	for sz in $(ICON_SIZES); do \
		rm -f $(DESTDIR)$(DATADIR)/icons/hicolor/$${sz}x$${sz}/apps/everlive.png; \
	done

uninstall-system:
	+$(MAKE) -C $(CORE_DIR) uninstall PREFIX=$(PREFIX) DESTDIR=$(DESTDIR)
	+$(MAKE) -C $(GC573_DIR) uninstall PREFIX=$(PREFIX) DESTDIR=$(DESTDIR)
	+$(MAKE) -C $(GC570D_DIR) uninstall-bin PREFIX=$(PREFIX) DESTDIR=$(DESTDIR)
	rm -f $(DESTDIR)$(LIBDIR)/libgc570d-v4l2.so \
	      $(DESTDIR)$(LIBDIR)/libgc573-v4l2.so \
	      $(DESTDIR)$(LIBDIR)/libeverlive-vk-pacer.so
	rm -f $(DESTDIR)$(SYSLIBDIR)/udev/rules.d/70-everlive.rules
	rm -f $(DESTDIR)$(SYSLIBDIR)/udev/rules.d/70-everlive-vfio.rules
	rm -f $(DESTDIR)$(SYSLIBDIR)/udev/rules.d/99-gc570d-vfio.rules
	rm -f $(DESTDIR)$(LIBEXECDIR)/everlive-vfio-bind
	rm -f $(DESTDIR)$(LIBEXECDIR)/everlive-setcap
	rm -f $(DESTDIR)$(LIBEXECDIR)/everlive-card-env
	rm -f $(DESTDIR)$(LIBEXECDIR)/vfio_pci_bind.sh
	rm -f $(DESTDIR)$(LIBEXECDIR)/gc570d-vfio-bind.sh
	rm -f $(DESTDIR)$(SYSLIBDIR)/modprobe.d/everlive-vfio.conf
	rm -f $(DESTDIR)$(SYSLIBDIR)/modprobe.d/everlive-v4l2loopback.conf
	rm -f $(DESTDIR)$(SYSLIBDIR)/modules-load.d/everlive-vfio.conf
	rm -f $(DESTDIR)$(SYSCONFDIR)/security/limits.d/99-everlive-memlock.conf
	rm -f $(DESTDIR)$(SYSLIBDIR)/systemd/user/everlive.service.d/10-memlock.conf
	rm -f $(DESTDIR)$(SYSLIBDIR)/systemd/user/opengc570d-userd.service.d/10-memlock.conf
	rmdir $(DESTDIR)$(SYSLIBDIR)/systemd/user/everlive.service.d 2>/dev/null || true
	rmdir $(DESTDIR)$(SYSLIBDIR)/systemd/user/opengc570d-userd.service.d 2>/dev/null || true
	rm -f $(DESTDIR)$(LIBEXECDIR)/everlive-sleep
	rm -f $(DESTDIR)$(SYSLIBDIR)/systemd/system-sleep/everlive-sleep.sh
	rm -f $(DESTDIR)$(SYSLIBDIR)/systemd/system-sleep/gc570d-sleep.sh
	rm -f $(DESTDIR)$(SYSLIBDIR)/systemd/user/opengc570d-userd.service
	rm -f $(DESTDIR)$(SYSDATADIR)/pipewire/pipewire.conf.d/50-everlive-capture.conf
	rm -rf $(DESTDIR)$(DOCDIR)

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
	$(MAKE) -C "$$tmp/everlive-$$ver" uninstall DESTDIR="$$tmp/stage" PREFIX=/usr; \
	left="$$(find "$$tmp/stage" -type f -o -type l)"; \
	if [ -n "$$left" ]; then \
		echo "distcheck left files behind:" >&2; \
		echo "$$left" >&2; \
		exit 1; \
	fi; \
	echo "distcheck OK (everlive-$$ver)"
