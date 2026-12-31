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
CARGO           ?= cargo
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
DOCS_CHECK_EXTERNAL ?= 0
DOCS_CHECK_TIMEOUT  ?= 5

# P2-3 / #103: the tree uses GNU void-pointer arithmetic (allowed by -std=gnu11)
# and the kernel-derived readl_poll_timeout() statement-expression macro, which
# cppcheck cannot expand; that one file is covered by clang/gcc uninitialised
# analysis instead.
CPPCHECK_FLAGS := --enable=warning,performance,portability \
	--error-exitcode=1 --inline-suppr --std=c11 --language=c \
	--platform=unix64 --suppress=missingIncludeSystem \
	--suppress=missingInclude --suppress=arithOperationsOnVoidPointer \
	--suppress=uninitvar:tools/opengc570d-userd/src/gc570d-audio.c \
	--suppress=CastIntegerToAddressAtReturn:tools/opengc573-userd/src/everlive_fg_native.c \
	--suppress=syntaxError:tools/opengc573-userd/src/rife/rife_ops.h \
	--quiet --template='{file}:{line}:{column}: {severity}:{id}: {message}'
CPPCHECK_INCLUDES := -I tools/libeverlive-core -I tools/libeverlive-core/osd \
	-I tools/libeverlive-core/v4l2 -I tools/opengc573-userd/src \
	-I tools/opengc570d-userd/src -I tools/opengc570d-userd \
	-I tools/openhws-userd/src -I tools/everlive
CPPCHECK_PATHS := tools/libeverlive-core tools/opengc573-userd/src \
	tools/opengc570d-userd/src tools/openhws-userd/src \
	tools/everlive-cam/src tools/everlive/everlive_display.c \
	tools/everlive/everlive_display_capture.c \
	tools/everlive/everlive_display_audio.c \
	tools/everlive/everlive_display_gl.c \
	tools/everlive/everlive_audio_probe.c tests \
	-i tools/libeverlive-core/third_party \
	-i tools/opengc573-userd/src/rife

CORE_DIR   := tools/libeverlive-core
GC573_DIR  := tools/opengc573-userd
GC570D_DIR := tools/opengc570d-userd
HWSUHD_DIR := tools/openhws-userd
CAM_DIR    := tools/everlive-cam
VIEWER_DIR := tools/everlive
TESTS_DIR  := tests
PKG_DIR       := packaging
NATIVE_FG_DIR := native/framegen
RUST_DIR      := rust

GC573_BINS  := gc573_user_streamer everlive_userd gc573_user_probe gc573_user_diag
GC570D_BINS := opengc570d-userd gc570d-ctl
ICON_SIZES  := 16 32 48 64 128 256 512

# Python modules imported by everlive_viewer.py.
VIEWER_PY := everlive_client.py card_profile.py card_profile_data.py \
             service_manager.py app_integrations.py everlive_recorder.py \
             gc553g2_control.py ui_theme.py ui_widgets.py fa_icons.py \
             everlive_multi.py everlive_cam.py everlive_onboarding.py \
             viewer_settings.py viewer_audio.py viewer_engine_launch.py \
             viewer_engine.py viewer_ipc.py viewer_preview.py \
             viewer_recorder.py viewer_card_ui.py viewer_telemetry.py \
             viewer_ui_stage.py viewer_ui_panels.py viewer_dialogs.py
VIEWER_ASSETS := fonts/fa-solid-900.ttf fonts/fa-brands-400.ttf \
                 fonts/LICENSE.txt fonts/chevron-down.png \
                 fonts/NotoSans-Regular.ttf fonts/NotoSans-SemiBold.ttf \
                 fonts/NotoSans-ExtraBold.ttf \
                 fonts/NotoSansMono-SemiBold.ttf \
                 fonts/NotoSans-LICENSE.txt

GC570D_RUNDIR := $(EVERLIVE_LIBDIR)/$(GC570D_DIR)

L := $(DESTDIR)$(EVERLIVE_LIBDIR)

.PHONY: all legacy core gc573 gc570d fg-native hwsuhd cam test test-legacy check asan tsan coverage fuzz \
	fuzz-build clean osd-theme lint lint-c lint-analyzer lint-tidy lint-shell \
	lint-python release-check abi-check bench docs-check docs-check-external \
	rust rust-test rust-fmt rust-clippy rust-check

all: rust

legacy: core gc573 gc570d cam

core:
	+$(MAKE) -C $(CORE_DIR)

fg-native:
	+$(MAKE) -C $(NATIVE_FG_DIR)

gc573: core
	+$(MAKE) -C $(GC573_DIR)

gc570d: core fg-native
	+$(MAKE) -C $(GC570D_DIR)

# Webcam bridge (everlive_camd + libeverlive-cam-v4l2.so) for the Hub's
# picture-in-picture overlay.
cam: core
	+$(MAKE) -C $(CAM_DIR)

# Not part of `all`: the HWS UHD engine is built and installed on request.
hwsuhd: core
	+$(MAKE) -C $(HWSUHD_DIR)

test: rust-test

test-legacy: legacy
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
	+$(MAKE) STRICT=1 CC=$(LINT_CC_GCC) -j$(JOBS) legacy
	+$(MAKE) STRICT=1 CC=$(LINT_CC_GCC) hwsuhd
	+$(MAKE) -C $(TESTS_DIR) clean
	+$(MAKE) -C $(TESTS_DIR) STRICT=1 CC=$(LINT_CC_GCC) -j$(JOBS)
	+$(MAKE) clean
	+$(MAKE) STRICT=1 CC=$(LINT_CC_CLANG) -j$(JOBS) legacy
	+$(MAKE) STRICT=1 CC=$(LINT_CC_CLANG) hwsuhd
	+$(MAKE) -C $(TESTS_DIR) clean
	+$(MAKE) -C $(TESTS_DIR) STRICT=1 CC=$(LINT_CC_CLANG) -j$(JOBS)
	+$(MAKE) clean

# clang static analyzer (default build + hwsuhd) followed by cppcheck.
lint-analyzer:
	@rm -rf $(LINT_TMP)/scan-build
	@mkdir -p $(LINT_TMP)/scan-build
	+$(MAKE) clean
	$(SCAN_BUILD) --status-bugs -o $(LINT_TMP)/scan-build $(MAKE) -j$(JOBS) legacy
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
	$(INTERCEPT_BUILD) --cdb $(LINT_TMP)/compile_commands.json $(MAKE) -j$(JOBS) legacy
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
	files=$$(git ls-files '*.sh'; \
		ls packaging/libexec/*); \
	$(SHELLCHECK) -x -S warning -f gcc $$files

# Ruff (lint + formatting) and bandit with the reviewed baseline.
lint-python:
	$(RUFF) check tools
	$(RUFF) format --check tools
	$(BANDIT) -c pyproject.toml -r tools -b .bandit-baseline.json -q

release-check:
	$(PYTHON) tools/check_version_sync.py --check-binaries

docs-check:
	$(PYTHON) tools/check_docs.py $(if $(filter 1 true yes,$(DOCS_CHECK_EXTERNAL)),--check-external --external-timeout $(DOCS_CHECK_TIMEOUT),)

docs-check-external:
	$(PYTHON) tools/check_docs.py --check-external --external-timeout $(DOCS_CHECK_TIMEOUT)

abi-check: rust
	$(PYTHON) tools/check_abi.py

bench:
	$(PYTHON) tools/qa/perf_bench.py --offscreen --check --markdown

# Experimental Rust workspace (`exp/rust` — see rust/STATUS.md).
rust: fg-native
	$(CARGO) build --manifest-path $(RUST_DIR)/Cargo.toml --release --workspace
	ln -sf libgc573_v4l2.so $(RUST_DIR)/target/release/libgc573-v4l2.so
	ln -sf libgc570d_v4l2.so $(RUST_DIR)/target/release/libgc570d-v4l2.so
	ln -sf libhwsuhd_v4l2.so $(RUST_DIR)/target/release/libhwsuhd-v4l2.so
	ln -sf libeverlive_cam_v4l2.so $(RUST_DIR)/target/release/libeverlive-cam-v4l2.so

rust-fmt:
	$(CARGO) fmt --manifest-path $(RUST_DIR)/Cargo.toml --check

rust-clippy:
	$(CARGO) clippy --manifest-path $(RUST_DIR)/Cargo.toml --workspace --all-targets -- -D warnings

rust-test:
	$(CARGO) test --manifest-path $(RUST_DIR)/Cargo.toml --workspace

rust-check: rust-fmt rust-clippy rust-test rust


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
	+$(MAKE) -C $(NATIVE_FG_DIR) clean
	+$(MAKE) -C $(CORE_DIR) clean
	+$(MAKE) -C $(GC573_DIR) clean
	+$(MAKE) -C $(GC570D_DIR) clean
	+$(MAKE) -C $(HWSUHD_DIR) clean
	+$(MAKE) -C $(CAM_DIR) clean
	+$(MAKE) -C $(TESTS_DIR) clean

include $(PKG_DIR)/install.mk
