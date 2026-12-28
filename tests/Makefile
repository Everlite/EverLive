# SPDX-License-Identifier: GPL-2.0-only
#
# EverLive unit tests: libeverlive-core, GC570D, and GC573.
# Core tests link libeverlive_core.a; engine tests compile only the modules
# they exercise.

CC ?= gcc
PYTHON ?= python3
CFLAGS ?= -O2 -g
# P2-3 / #103: test stubs and kernel-style callbacks intentionally leave
# parameters unused, so keep this suppression repo-wide for the test binaries.
WARN_CFLAGS := -Wall -Wextra -Wno-unused-parameter
ifeq ($(STRICT),1)
WARN_CFLAGS += -Werror
endif
override CFLAGS += $(WARN_CFLAGS) -std=gnu11 -D_GNU_SOURCE
DEPFLAGS := -MMD -MP

CORE_DIR   := ../tools/libeverlive-core
CORE_V4L2_DIR := $(CORE_DIR)/v4l2
GC573_DIR  := ../tools/opengc573-userd
GC570D_DIR := ../tools/opengc570d-userd
GC570D_SRC := $(GC570D_DIR)/src
HWS_DIR    := ../tools/openhws-userd
HWS_SRC    := $(HWS_DIR)/src
EVERLIVE_DIR := ../tools/everlive
V4L2_TEST_DSOS := test_gc573-v4l2.so test_gc570d-v4l2.so test_hwsuhd-v4l2.so

INCLUDES := -I$(CORE_DIR) -I$(CORE_DIR)/osd -I$(GC570D_SRC) \
            -I$(GC570D_DIR) -I$(GC573_DIR)/src -I$(HWS_SRC)
DEFS_GC570D := -DGC570D_USERSPACE

CORE_LIB := $(CORE_DIR)/libeverlive_core.a
JSMN_SRC := $(CORE_DIR)/third_party/jsmn.c
AUDIO_PROBE_SRC := $(EVERLIVE_DIR)/everlive_audio_probe.c

# One sanitizer switch drives the compiler flags, the runtime preload, and the
# post-build instrumentation check.  Values: none (default), address, thread.
sanitize ?= none

ASAN_FLAGS := -fsanitize=address,undefined -fno-omit-frame-pointer
TSAN_FLAGS := -fsanitize=thread -fno-omit-frame-pointer

ifeq ($(filter $(sanitize),none address thread),)
$(error unknown sanitize='$(sanitize)' (expected none, address, or thread))
endif

ifeq ($(sanitize),address)
SANITIZE_CFLAGS := $(ASAN_FLAGS)
else ifeq ($(sanitize),thread)
SANITIZE_CFLAGS := $(TSAN_FLAGS)
else
SANITIZE_CFLAGS :=
endif

override CFLAGS += $(SANITIZE_CFLAGS)

# `make coverage` instruments every translation unit (including the core
# archive, which is rebuilt with the same CFLAGS) and then runs the suite.
COVERAGE ?= 0
ifeq ($(COVERAGE),1)
override CFLAGS += --coverage -O0
endif

# Strict sanitizer runtime options.  ?= lets callers override them temporarily
# for debugging, and exporting makes them reach every test subshell (including
# run_v4l2_preload.sh).
ASAN_OPTIONS ?= detect_leaks=1:abort_on_error=1:strict_string_checks=1
UBSAN_OPTIONS ?= halt_on_error=1:print_stacktrace=1
TSAN_OPTIONS ?= halt_on_error=1
# The framestore seqlock is intentionally racy; see tests/tsan.supp.
ifeq ($(findstring suppressions=,$(TSAN_OPTIONS)),)
override TSAN_OPTIONS := $(TSAN_OPTIONS):suppressions=$(abspath tsan.supp)
endif
export ASAN_OPTIONS
export UBSAN_OPTIONS
export TSAN_OPTIONS

SANITIZER_RUNTIME :=
ifneq (,$(findstring -fsanitize=address,$(CFLAGS)))
SANITIZER_RUNTIME := $(shell $(CC) -print-file-name=libasan.so)
else ifneq (,$(findstring -fsanitize=thread,$(CFLAGS)))
SANITIZER_RUNTIME := $(shell $(CC) -print-file-name=libtsan.so)
endif

# ---------------------------------------------------------------------------
# libFuzzer harnesses (tests/fuzz/)
# ---------------------------------------------------------------------------
#
# The core archive must be compiled with -fsanitize=fuzzer-no-link and then
# cleaned again after the harnesses are linked, exactly like the sanitizer
# flow above.  Otherwise instrumented .o/.a files could leak into a normal
# `make test` or `make` run.
FUZZ_CC       ?= clang
FUZZ_TIME     ?= 15
FUZZ_JOBS     ?= 1
FUZZ_SANITIZE := address,undefined
FUZZ_CFLAGS   := -O2 -g -fsanitize=fuzzer,$(FUZZ_SANITIZE) \
                 -fno-omit-frame-pointer -Wall -Wextra \
                 -Wno-unused-parameter -std=gnu11 -D_GNU_SOURCE
FUZZ_CORE_CFLAGS := -O1 -g -fsanitize=fuzzer-no-link,$(FUZZ_SANITIZE) \
                    -fno-omit-frame-pointer -Wall -Wextra \
                    -Wno-unused-parameter -std=gnu11 -D_GNU_SOURCE
FUZZ_DIR      := fuzz
FUZZ_TARGETS  := everlive_json everlive_ctl_proto edid v4l2_ioctl osd_utf8
FUZZ_BINS     := $(addprefix $(FUZZ_DIR)/fuzz_,$(FUZZ_TARGETS))
FUZZ_JOBS_FLAG := $(if $(filter 1,$(FUZZ_JOBS)),,-jobs=$(FUZZ_JOBS))

TARGETS := test_card_registry test_compat test_frame_convert test_framestore test_ctl_proto \
           test_json_rpc test_v4l2_shim test_v4l2_preload test_handoff \
           test_ipc test_ipc_server test_edid test_config test_framegen \
           test_audio_probe test_log test_nosignal test_version \
           test_vfio \
           test_gc573_edid test_osd_utf8 test_osd_layout test_sigpipe test_doctor

# Every target here is host-testable (no capture hardware required), so the
# whole suite can run under TSan.  The V4L2 DSOs are included explicitly so the
# interposer is instrumented as well.
TSAN_TARGETS := $(TARGETS) $(V4L2_TEST_DSOS)
V4L2_TSAN_TARGETS := test_v4l2_shim test_v4l2_preload $(V4L2_TEST_DSOS)

all: $(TARGETS)

# Build only the static archive: the shared library and everlive-ctl are not
# needed by the tests, and the core Makefile's shared link step does not take
# CFLAGS.  Passing CC/CFLAGS keeps the archive instrumented for sanitizer runs.
$(CORE_LIB): FORCE
	$(MAKE) -C $(CORE_DIR) libeverlive_core.a CC="$(CC)" CFLAGS="$(CFLAGS)"

.PHONY: FORCE

# --- libeverlive-core ---------------------------------------------------
test_card_registry: test_card_registry.c $(CORE_LIB)
	$(CC) $(CFLAGS) $(INCLUDES) $(DEPFLAGS) -o $@ $< $(CORE_LIB)

test_compat: test_compat.c $(CORE_DIR)/everlive_compat.h $(CORE_DIR)/third_party/font8x8.h
	$(CC) $(CFLAGS) $(INCLUDES) -DEVERLIVE_COMPAT_LOG_PREFIX='"TEST-COMPAT"' \
		$(DEPFLAGS) -o $@ test_compat.c -pthread

test_frame_convert: test_frame_convert.c $(CORE_LIB)
	$(CC) $(CFLAGS) $(INCLUDES) $(DEPFLAGS) -o $@ $< $(CORE_LIB)

test_nosignal: test_nosignal.c $(CORE_DIR)/everlive_nosignal.h $(CORE_LIB)
	$(CC) $(CFLAGS) $(INCLUDES) $(DEPFLAGS) -o $@ test_nosignal.c $(CORE_LIB) -pthread -lm

test_framestore: test_framestore.c $(CORE_LIB)
	$(CC) $(CFLAGS) $(INCLUDES) $(DEPFLAGS) -o $@ $< $(CORE_LIB) -pthread

test_ctl_proto: test_ctl_proto.c $(CORE_LIB)
	$(CC) $(CFLAGS) $(INCLUDES) $(DEPFLAGS) -o $@ $< $(CORE_LIB)

test_json_rpc: test_json_rpc.c $(CORE_LIB)
	$(CC) $(CFLAGS) $(INCLUDES) $(DEPFLAGS) -o $@ $< $(CORE_LIB)

test_v4l2_shim: test_v4l2_shim.c \
		$(CORE_V4L2_DIR)/everlive_v4l2_card.h \
		$(CORE_V4L2_DIR)/everlive_v4l2_state.h \
		$(CORE_V4L2_DIR)/everlive_v4l2_state.c $(CORE_LIB)
	$(CC) $(CFLAGS) $(INCLUDES) -I$(CORE_V4L2_DIR) \
		-DEVERLIVE_V4L2_TESTING $(DEPFLAGS) \
		-o $@ $< $(CORE_V4L2_DIR)/everlive_v4l2_state.c \
		$(CORE_LIB) -pthread

test_v4l2_preload: test_v4l2_preload.c $(CORE_LIB)
	$(CC) $(CFLAGS) $(INCLUDES) $(DEPFLAGS) -o $@ $< $(CORE_LIB) \
		-ldl -lrt -pthread

# Build test-local DSOs so sanitizer runs instrument the interposer as well.
# The production DSOs are still built by their normal engine Makefiles.
test_gc573-v4l2.so: $(GC573_DIR)/src/gc573-v4l2.c \
		$(CORE_V4L2_DIR)/everlive_v4l2_card.h \
		$(CORE_V4L2_DIR)/everlive_v4l2_state.h \
		$(CORE_V4L2_DIR)/everlive_v4l2_state.c \
		$(CORE_V4L2_DIR)/everlive_v4l2_preload.c $(CORE_LIB)
	$(CC) $(CFLAGS) $(INCLUDES) -I$(CORE_V4L2_DIR) $(DEPFLAGS) \
		-shared -fPIC -Wl,-Bsymbolic -o $@ \
		$(GC573_DIR)/src/gc573-v4l2.c \
		$(CORE_V4L2_DIR)/everlive_v4l2_state.c \
		$(CORE_V4L2_DIR)/everlive_v4l2_preload.c \
		$(CORE_LIB) -ldl -lrt -pthread

test_gc570d-v4l2.so: $(GC570D_DIR)/src/gc570d-v4l2.c \
		$(CORE_V4L2_DIR)/everlive_v4l2_card.h \
		$(CORE_V4L2_DIR)/everlive_v4l2_state.h \
		$(CORE_V4L2_DIR)/everlive_v4l2_state.c \
		$(CORE_V4L2_DIR)/everlive_v4l2_preload.c $(CORE_LIB)
	$(CC) $(CFLAGS) $(INCLUDES) -I$(CORE_V4L2_DIR) $(DEPFLAGS) \
		-shared -fPIC -Wl,-Bsymbolic -o $@ \
		$(GC570D_DIR)/src/gc570d-v4l2.c \
		$(CORE_V4L2_DIR)/everlive_v4l2_state.c \
		$(CORE_V4L2_DIR)/everlive_v4l2_preload.c \
		$(CORE_LIB) -ldl -lrt -pthread

test_hwsuhd-v4l2.so: $(HWS_SRC)/hwsuhd-v4l2.c \
		$(CORE_V4L2_DIR)/everlive_v4l2_card.h \
		$(CORE_V4L2_DIR)/everlive_v4l2_state.h \
		$(CORE_V4L2_DIR)/everlive_v4l2_state.c \
		$(CORE_V4L2_DIR)/everlive_v4l2_preload.c $(CORE_LIB)
	$(CC) $(CFLAGS) $(INCLUDES) -I$(CORE_V4L2_DIR) $(DEPFLAGS) \
		-shared -fPIC -Wl,-Bsymbolic -o $@ \
		$(HWS_SRC)/hwsuhd-v4l2.c \
		$(CORE_V4L2_DIR)/everlive_v4l2_state.c \
		$(CORE_V4L2_DIR)/everlive_v4l2_preload.c \
		$(CORE_LIB) -ldl -lrt -pthread

v4l2-preload: test_v4l2_preload $(V4L2_TEST_DSOS)
	@./run_v4l2_preload.sh ./test_v4l2_preload \
		"$(abspath test_gc573-v4l2.so)" \
		"$(abspath test_gc570d-v4l2.so)" \
		"$(abspath test_hwsuhd-v4l2.so)" \
		"$(SANITIZER_RUNTIME)"

test_handoff: test_handoff.c $(CORE_LIB)
	$(CC) $(CFLAGS) $(INCLUDES) $(DEPFLAGS) -o $@ $< $(CORE_LIB) -pthread

test_log: test_log.c $(CORE_DIR)/everlive_log.h $(CORE_LIB)
	$(CC) $(CFLAGS) $(INCLUDES) $(DEPFLAGS) -o $@ test_log.c $(CORE_LIB)

test_version: test_version.c $(CORE_DIR)/everlive_version.h $(CORE_LIB)
	$(CC) $(CFLAGS) $(INCLUDES) $(DEPFLAGS) -o $@ test_version.c $(CORE_LIB)

test_ipc: test_ipc.c $(CORE_LIB)
	$(CC) $(CFLAGS) $(INCLUDES) $(DEPFLAGS) -o $@ $< $(CORE_LIB)

# Drive the real GC573 control socket over AF_UNIX.  The server module is
# host-testable on its own: its control thread never touches VFIO or SDL.
test_ipc_server: test_ipc_server.c $(GC573_DIR)/src/gc573_user_ipc.c \
		$(GC573_DIR)/src/gc573_user_ipc.h $(CORE_LIB)
	$(CC) $(CFLAGS) $(INCLUDES) -DEVERLIVE_COMPAT_LOG_PREFIX='"GC573-USER"' \
		$(DEPFLAGS) -o $@ \
		test_ipc_server.c $(GC573_DIR)/src/gc573_user_ipc.c \
		$(CORE_LIB) -pthread

# --- GC570D -------------------------------------------------------------
# These two provide their own kernel-shim stubs, so they must compile the
# engine modules directly and must NOT link the core archive.
# P2-3 / #103: kernel-derived DUO sources use signed Linux types in unsigned
# loop bounds; keep -Wno-sign-compare scoped to this test's compile line.
test_edid: TEST_CFLAGS_EXTRA := -Wno-sign-compare
test_edid: test_edid.c $(GC570D_SRC)/gc570d-receiver.c \
                        $(GC570D_SRC)/gc570d-splitter.c
	$(CC) $(CFLAGS) $(TEST_CFLAGS_EXTRA) $(INCLUDES) $(DEFS_GC570D) -o $@ $^

test_config: test_config.c $(GC570D_SRC)/gc570d-config.c
	$(CC) $(CFLAGS) $(INCLUDES) $(DEFS_GC570D) -o $@ $^

# --- everlive_display ----------------------------------------------------
# The audio probe is pure parsing/validation: no SDL, no PipeWire, no root.
test_audio_probe: test_audio_probe.c $(AUDIO_PROBE_SRC) $(JSMN_SRC)
	$(CC) $(CFLAGS) -o $@ test_audio_probe.c $(AUDIO_PROBE_SRC) $(JSMN_SRC)

# --- GC573 --------------------------------------------------------------
PACER_LIB := $(GC573_DIR)/libeverlive-vk-pacer.so

$(PACER_LIB): FORCE
	$(MAKE) -C $(GC573_DIR) libeverlive-vk-pacer.so

test_framegen: test_framegen.c $(GC573_DIR)/src/gc573_user_framegen.c $(PACER_LIB)
	$(CC) $(CFLAGS) $(INCLUDES) -o $@ test_framegen.c $(GC573_DIR)/src/gc573_user_framegen.c -pthread -lm -ldl

# --- VFIO lifecycle ------------------------------------------------------
test_vfio: test_vfio_teardown.c $(CORE_LIB)
	$(CC) $(CFLAGS) $(INCLUDES) $(DEPFLAGS) \
		-o $@ test_vfio_teardown.c $(CORE_LIB) -pthread

# EDID validation is pure parsing; the hardware entry points are stubbed by
# the test so no VFIO/I2C device is required.
test_gc573_edid: test_gc573_edid.c $(GC573_DIR)/src/gc573_user_edid.c \
		$(GC573_DIR)/src/gc573_user_edid.h
	$(CC) $(CFLAGS) $(INCLUDES) -DEVERLIVE_COMPAT_LOG_PREFIX='"GC573-USER"' \
		$(DEPFLAGS) -o $@ \
		test_gc573_edid.c $(GC573_DIR)/src/gc573_user_edid.c

# The UTF-8 decoder lives in an SDL-free header so it can run under ASan
# without a font/renderer.
test_osd_utf8: test_osd_utf8.c $(CORE_DIR)/osd/everlive_utf8.h
	$(CC) $(CFLAGS) $(INCLUDES) $(DEPFLAGS) -o $@ test_osd_utf8.c

test_osd_layout: test_osd_layout.c $(CORE_DIR)/osd/everlive_osd.c \
		$(CORE_DIR)/osd/everlive_osd.h $(CORE_DIR)/osd/everlive_osd_theme.h \
		$(CORE_DIR)/osd/everlive_utf8.h
	$(CC) $(CFLAGS) $(INCLUDES) $(shell pkg-config --cflags sdl2 SDL2_ttf) \
		$(DEPFLAGS) -o $@ test_osd_layout.c $(CORE_DIR)/osd/everlive_osd.c \
		$(shell pkg-config --libs sdl2 SDL2_ttf) -lm

# Reproduces the daemons' SIGPIPE contract with a real closed pipe.
test_sigpipe: test_sigpipe.c
	$(CC) $(CFLAGS) $(DEPFLAGS) -o $@ test_sigpipe.c

test_doctor: test_doctor.c $(CORE_DIR)/everlive_doctor.c $(CORE_DIR)/everlive_doctor.h $(CORE_LIB)
	$(CC) $(CFLAGS) $(INCLUDES) $(DEPFLAGS) -o $@ \
		test_doctor.c $(CORE_DIR)/everlive_doctor.c $(CORE_LIB)

# --- libFuzzer harnesses --------------------------------------------------
# The stamp forces a fresh instrumented archive for every fuzz link and is
# removed (together with the archive objects) once the binaries exist.
FUZZ_CORE_STAMP := $(FUZZ_DIR)/.core-built

$(FUZZ_CORE_STAMP): FORCE
	$(MAKE) -C $(CORE_DIR) clean
	$(MAKE) -C $(CORE_DIR) libeverlive_core.a CC="$(FUZZ_CC)" \
		CFLAGS="$(FUZZ_CORE_CFLAGS)"
	@touch $@

$(FUZZ_DIR)/fuzz_everlive_json: $(FUZZ_DIR)/fuzz_everlive_json.c $(FUZZ_CORE_STAMP)
	$(FUZZ_CC) $(FUZZ_CFLAGS) $(INCLUDES) -o $@ $< $(CORE_LIB)

$(FUZZ_DIR)/fuzz_everlive_ctl_proto: $(FUZZ_DIR)/fuzz_everlive_ctl_proto.c $(FUZZ_CORE_STAMP)
	$(FUZZ_CC) $(FUZZ_CFLAGS) $(INCLUDES) -o $@ $< $(CORE_LIB)

$(FUZZ_DIR)/fuzz_v4l2_ioctl: $(FUZZ_DIR)/fuzz_v4l2_ioctl.c \
		$(CORE_V4L2_DIR)/everlive_v4l2_state.c $(FUZZ_CORE_STAMP)
	$(FUZZ_CC) $(FUZZ_CFLAGS) $(INCLUDES) -I$(CORE_V4L2_DIR) \
		-o $@ $(FUZZ_DIR)/fuzz_v4l2_ioctl.c \
		$(CORE_V4L2_DIR)/everlive_v4l2_state.c $(CORE_LIB) -pthread

$(FUZZ_DIR)/fuzz_edid: $(FUZZ_DIR)/fuzz_edid.c \
		$(GC573_DIR)/src/gc573_user_edid.c \
		$(GC570D_SRC)/gc570d-receiver.c \
		$(GC570D_SRC)/gc570d-splitter.c $(FUZZ_CORE_STAMP)
	$(FUZZ_CC) $(FUZZ_CFLAGS) $(INCLUDES) $(DEFS_GC570D) \
		-DEVERLIVE_COMPAT_LOG_PREFIX='"GC573-USER"' \
		-Wno-sign-compare -o $@ \
		$(FUZZ_DIR)/fuzz_edid.c \
		$(GC573_DIR)/src/gc573_user_edid.c \
		$(GC570D_SRC)/gc570d-receiver.c \
		$(GC570D_SRC)/gc570d-splitter.c

$(FUZZ_DIR)/fuzz_osd_utf8: $(FUZZ_DIR)/fuzz_osd_utf8.c \
		$(CORE_DIR)/osd/everlive_utf8.h $(FUZZ_CORE_STAMP)
	$(FUZZ_CC) $(FUZZ_CFLAGS) $(INCLUDES) -o $@ \
		$(FUZZ_DIR)/fuzz_osd_utf8.c

fuzz-build: $(FUZZ_BINS)
	$(MAKE) -C $(CORE_DIR) clean
	@rm -f $(FUZZ_CORE_STAMP)

# Fuzz each target for FUZZ_TIME seconds.  New inputs are written to an
# ignored generated/ corpus so the committed seed corpus stays curated;
# crashes land in tests/fuzz/.
fuzz: fuzz-build
	@set -e; \
	mkdir -p $(addprefix $(FUZZ_DIR)/generated/,$(FUZZ_TARGETS)); \
	for t in $(FUZZ_TARGETS); do \
		echo "=== fuzzing $$t for $(FUZZ_TIME)s ==="; \
		./$(FUZZ_DIR)/fuzz_$$t \
			$(FUZZ_DIR)/generated/$$t \
			$(FUZZ_DIR)/corpus/$$t \
			$(FUZZ_DIR)/regressions/$$t \
			-max_total_time=$(FUZZ_TIME) \
			$(FUZZ_JOBS_FLAG) \
			-close_fd_mask=3 \
			-artifact_prefix=$(FUZZ_DIR)/; \
	done

# Deterministic corpus + regression replay for unit-test/ASan CI runs.
fuzz-regressions: fuzz-build
	@set -e; \
	for t in $(FUZZ_TARGETS); do \
		echo "=== replaying $$t corpus and regressions ==="; \
		ASAN_OPTIONS="$(ASAN_OPTIONS)" UBSAN_OPTIONS="$(UBSAN_OPTIONS)" \
		./$(FUZZ_DIR)/fuzz_$$t -runs=0 \
			-max_len=65536 \
			$(FUZZ_DIR)/corpus/$$t \
			$(FUZZ_DIR)/regressions/$$t \
			-artifact_prefix=$(FUZZ_DIR)/; \
	done

-include $(TARGETS:=.d)

test: all
	@echo "=== libeverlive-core ==="
	@./test_card_registry
	@./test_compat
	@./test_frame_convert
	@./test_framestore
	@./test_ctl_proto
	@./test_json_rpc
	@./test_v4l2_shim
	@$(MAKE) --no-print-directory v4l2-preload
	@./test_handoff
	@./test_ipc
	@./test_ipc_server
	@./test_doctor
	@./test_log
	@./test_nosignal
	@./test_version
	@echo "=== everlive_display ==="
	@./test_audio_probe
	@echo "=== GC570D (Live Gamer DUO) ==="
	@./test_edid
	@./test_config
	@echo "=== GC573 (Live Gamer 4K) ==="
	@./test_framegen
	@./test_gc573_edid
	@echo "=== VFIO lifecycle ==="
	@./test_vfio
	@echo "=== shared parsers ==="
	@./test_osd_utf8
	@./test_osd_layout
	@echo "=== signal handling ==="
	@./test_sigpipe
	@echo "=== All EverLive tests passed ==="

# Line coverage for libeverlive-core and the host-testable engine modules.
# The tree is cleaned before and after so .gcno/.gcda never leak into a
# normal build; the report fails when libeverlive-core drops below 70%.
coverage:
	+$(MAKE) clean
	+@status=0; \
	$(MAKE) COVERAGE=1 all && \
	$(MAKE) COVERAGE=1 test && \
	$(PYTHON) coverage_report.py --tests-dir . --core-dir $(CORE_DIR) \
		|| status=$$?; \
	$(MAKE) -C $(CORE_DIR) clean; \
	$(MAKE) clean; \
	exit $$status

# Shared sanitizer flow:
#   $(1) sanitizer kind (address|thread)
#   $(2) build targets
#   $(3) test entry point (default: test)
# The core is cleaned before and after so an instrumented archive never leaks
# into a normal build and the objects are always compiled with active flags.
define run-sanitized
+$(MAKE) clean
+@status=0; \
	$(MAKE) sanitize=$(1) $(2) && \
	$(MAKE) sanitize=$(1) verify-sanitizer && \
	$(MAKE) sanitize=$(1) $(if $(3),$(3),test) || status=$$?; \
	$(MAKE) -C $(CORE_DIR) clean; \
	exit $$status
endef

asan:
	$(call run-sanitized,address,all,test)

tsan:
	$(call run-sanitized,thread,$(TSAN_TARGETS),test)

# TSan-only V4L2 subset, kept as direct entry points.
tsan-v4l2:
	$(call run-sanitized,thread,$(V4L2_TSAN_TARGETS),v4l2-tsan-run)

v4l2-tsan:
	$(call run-sanitized,thread,$(V4L2_TSAN_TARGETS),v4l2-tsan-run)

v4l2-tsan-run: test_v4l2_shim test_v4l2_preload $(V4L2_TEST_DSOS)
	@./test_v4l2_shim
	@./run_v4l2_preload.sh ./test_v4l2_preload \
		"$(abspath test_gc573-v4l2.so)" \
		"$(abspath test_gc570d-v4l2.so)" \
		"$(abspath test_hwsuhd-v4l2.so)" \
		"$(SANITIZER_RUNTIME)"

# Fail loudly if the core archive was not actually instrumented by the
# selected sanitizer.  nm is cheap and catches flag-plumbing regressions.
verify-sanitizer: $(CORE_LIB)
ifeq ($(sanitize),address)
	@echo "==> Verifying ASan/UBSan instrumentation in $(CORE_LIB)"
	@nm -A $(CORE_LIB) | grep -q '__asan_' || \
		{ echo "ERROR: $(CORE_LIB) is not ASan-instrumented" >&2; exit 1; }
	@nm -A $(CORE_LIB) | grep -q '__ubsan_' || \
		{ echo "ERROR: $(CORE_LIB) is not UBSan-instrumented" >&2; exit 1; }
	@echo "OK: $(CORE_LIB) contains ASan/UBSan instrumentation"
else ifeq ($(sanitize),thread)
	@echo "==> Verifying TSan instrumentation in $(CORE_LIB)"
	@nm -A $(CORE_LIB) | grep -q '__tsan_' || \
		{ echo "ERROR: $(CORE_LIB) is not TSan-instrumented" >&2; exit 1; }
	@echo "OK: $(CORE_LIB) contains TSan instrumentation"
else
	@echo "ERROR: verify-sanitizer needs sanitize=address or sanitize=thread" >&2
	@exit 1
endif

clean:
	rm -f $(TARGETS) $(TARGETS:=.d) $(V4L2_TEST_DSOS) \
		$(V4L2_TEST_DSOS:.so=.d) $(FUZZ_BINS) $(FUZZ_DIR)/*.d \
		$(FUZZ_CORE_STAMP) *.gcno *.gcda *.gcov *.profraw *.profdata
	$(MAKE) -C $(CORE_DIR) clean

.PHONY: all test asan tsan tsan-v4l2 v4l2-preload v4l2-tsan v4l2-tsan-run \
	verify-sanitizer fuzz fuzz-build fuzz-regressions coverage clean
