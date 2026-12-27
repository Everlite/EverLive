# SPDX-License-Identifier: GPL-2.0-only
#
# EverLive GC573 (Live Gamer 4K) userspace VFIO engine.
#
# Sources live in src/.  Binaries stay in this directory: play.sh, install.sh,
# uninstall.sh and the systemd units resolve them by path.

CC ?= gcc
PKG_CONFIG ?= pkg-config
DEPFLAGS := -MMD -MP
EVERLIVE_VERSION := $(shell tr -d '[:space:]' < ../../VERSION 2>/dev/null || echo 2.2.0)

# Flags every translation unit needs.  $(CFLAGS) comes first so callers can
# override the optimisation level, and STRICT=1 adds -Werror for lint builds
# without breaking normal builds on newer compilers.
CFLAGS ?= -O2 -g
FORTIFY_CFLAGS := $(if $(filter -O0 -fsanitize=%,$(CFLAGS)),,-U_FORTIFY_SOURCE -D_FORTIFY_SOURCE=3)
# P2-3 / #103: callback and V4L2-style parameters are unused by design.
WARN_CFLAGS := -Wall -Wextra -Wno-unused-parameter
ifeq ($(STRICT),1)
WARN_CFLAGS += -Werror
endif
BASE_CFLAGS := $(CFLAGS) $(FORTIFY_CFLAGS) $(WARN_CFLAGS) -std=gnu11 -D_GNU_SOURCE -DEVERLIVE_VERSION='"$(EVERLIVE_VERSION)"' \
	-DEVERLIVE_COMPAT_LOG_PREFIX='"GC573-USER"'
BASE_CFLAGS += -Isrc -I../libeverlive-core -I../libeverlive-core/osd
override LDFLAGS += -pthread -Wl,-z,relro,-z,now

SDL_CFLAGS := $(shell $(PKG_CONFIG) --cflags sdl2 2>/dev/null)
SDL_LIBS   := $(shell $(PKG_CONFIG) --libs sdl2 2>/dev/null)
SDL_TTF_CFLAGS := $(shell $(PKG_CONFIG) --cflags SDL2_ttf 2>/dev/null)
SDL_TTF_LIBS   := $(shell $(PKG_CONFIG) --libs SDL2_ttf 2>/dev/null)
X11_CFLAGS := $(shell $(PKG_CONFIG) --cflags x11 2>/dev/null)
X11_LIBS   := $(shell $(PKG_CONFIG) --libs x11 2>/dev/null)
AV_CFLAGS  := $(shell $(PKG_CONFIG) --cflags libavcodec libavutil libswresample libswscale 2>/dev/null)
AV_LIBS    := $(shell $(PKG_CONFIG) --libs libavcodec libavutil libswresample libswscale 2>/dev/null)
PW_CFLAGS  := $(shell $(PKG_CONFIG) --cflags libpipewire-0.3 2>/dev/null)
PW_LIBS    := $(shell $(PKG_CONFIG) --libs libpipewire-0.3 2>/dev/null)

CORE_LIB := ../libeverlive-core/libeverlive_core.a
CORE_V4L2_DIR := ../libeverlive-core/v4l2
OSD_DIR := ../libeverlive-core/osd
OSD_OBJ := $(OSD_DIR)/everlive_osd-gc573.o
AUDIO_TAP_OBJ := ../libeverlive-core/everlive_audio_tap-gc573.o

# Hardware / register layer: no SDL, no FFmpeg, no PipeWire.
HW_OBJS := \
	src/gc573_user_i2c.o \
	src/gc573_user_hw.o \
	src/gc573_user_edid.o \
	src/gc573_user_it6805.o \
	src/gc573_user_it6664.o \
	src/gc573_user_rx_eq.o

# Capture / presentation pipeline.
STREAM_OBJS := \
	src/gc573_user_fpga.o \
	src/gc573_user_video.o \
	src/gc573_user_audio.o \
	src/gc573_user_bitstream.o \
	src/gc573_user_ipc.o \
	src/gc573_user_hdr.o \
	src/gc573_camera.o \
	src/gc573_user_framegen.o

STREAMER_OBJS := \
	src/gc573_streamer_capture.o \
	src/gc573_streamer_output.o \
	src/gc573_streamer_audio.o \
	src/gc573_streamer_osd.o \
	src/gc573_streamer_sdl.o \
	src/gc573_streamer_ipc.o \
	src/gc573_streamer_framegen.o \
	src/gc573_streamer_led.o

ENTRY_OBJS := \
	src/gc573_user_probe.o \
	src/gc573_user_streamer.o \
	$(STREAMER_OBJS) \
	src/everlive_userd.o \
	src/gc573_user_diag.o

TARGETS := gc573_user_probe gc573_user_streamer everlive_userd gc573_user_diag \
           libgc573-v4l2.so libeverlive-vk-pacer.so libeverlive-fg-native.so

GLSLC ?= glslc
CXX ?= g++
HAS_NCNN := $(shell test -f /usr/include/ncnn/net.h && echo 1 || echo 0)
ifeq ($(HAS_NCNN),1)
NCNN_CXXFLAGS := -DHAVE_NCNN=1 -I/usr/include/ncnn
NCNN_LIBS := -lncnn -lstdc++
RIFE_OBJS := src/everlive_fg_rife.o src/rife/warp.o
else
NCNN_CXXFLAGS :=
NCNN_LIBS := -lstdc++
RIFE_OBJS := src/everlive_fg_rife.o
endif
SHADER_SRCS := src/shaders/fg_luma_down.comp src/shaders/fg_flow.comp src/shaders/fg_flow_smooth.comp src/shaders/fg_warp_blend.comp src/shaders/fg_rgb_down.comp src/shaders/fg_warp_rife.comp src/shaders/fg_ui_mask.comp
SHADER_HDRS := $(SHADER_SRCS:.comp=.spv.h)
RIFE_WARP_HDRS := src/rife/warp.comp.hex.h src/rife/warp_pack4.comp.hex.h src/rife/warp_pack8.comp.hex.h

all: $(TARGETS)

gc573_user_probe: src/gc573_user_probe.o $(HW_OBJS) $(CORE_LIB)
	$(CC) $(BASE_CFLAGS) -o $@ $^ $(LDFLAGS)

gc573_user_streamer: src/gc573_user_streamer.o $(STREAMER_OBJS) $(HW_OBJS) $(STREAM_OBJS) $(OSD_OBJ) $(AUDIO_TAP_OBJ) $(CORE_LIB)
	$(CC) $(BASE_CFLAGS) -o $@ $^ $(LDFLAGS) $(SDL_LIBS) $(SDL_TTF_LIBS) $(X11_LIBS) $(AV_LIBS) $(PW_LIBS) -lm -ldl

everlive_userd: src/everlive_userd.o $(HW_OBJS) $(CORE_LIB)
	$(CC) $(BASE_CFLAGS) -o $@ $^ $(LDFLAGS)

gc573_user_diag: src/gc573_user_diag.o $(HW_OBJS) $(CORE_LIB)
	$(CC) $(BASE_CFLAGS) -o $@ $^ $(LDFLAGS)

libgc573-v4l2.so: src/gc573-v4l2.c \
		$(CORE_V4L2_DIR)/everlive_v4l2_card.h \
		$(CORE_V4L2_DIR)/everlive_v4l2_state.h \
		$(CORE_V4L2_DIR)/everlive_v4l2_state.c \
		$(CORE_V4L2_DIR)/everlive_v4l2_preload.c \
		../libeverlive-core/everlive_framestore.h \
		$(CORE_LIB)
	$(CC) $(BASE_CFLAGS) -fvisibility=hidden -shared -fPIC -Wl,-Bsymbolic -Wl,--exclude-libs,ALL \
		-Isrc -I../libeverlive-core -I$(CORE_V4L2_DIR) \
		-o $@ src/gc573-v4l2.c \
		$(CORE_V4L2_DIR)/everlive_v4l2_state.c \
		$(CORE_V4L2_DIR)/everlive_v4l2_preload.c \
		$(CORE_LIB) $(LDFLAGS) -ldl -lrt
	@chmod 0644 $@

libeverlive-vk-pacer.so: src/everlive_vk_pacer.c
	$(CC) $(BASE_CFLAGS) -fvisibility=hidden -shared -fPIC \
		-o $@ $< $(LDFLAGS)
	@chmod 0644 $@

HAS_GLSLC := $(shell command -v $(GLSLC) >/dev/null 2>&1 && echo 1 || echo 0)
ifeq ($(HAS_GLSLC),1)
src/shaders/%.spv.h: src/shaders/%.comp
	$(GLSLC) -O $< -o $(@:.spv.h=.spv)
	python3 -c 'import pathlib, sys; spv = pathlib.Path(sys.argv[1]).read_bytes(); sym = pathlib.Path(sys.argv[1]).stem + "_spv"; out = f"static const unsigned char {sym}[] = {{\n" + ", ".join(f"0x{b:02x}" for b in spv) + f"\n}};\nstatic const unsigned int {sym}_len = {len(spv)};\n"; pathlib.Path(sys.argv[2]).write_text(out)' $(@:.spv.h=.spv) $@
	rm -f $(@:.spv.h=.spv)
else
src/shaders/%.spv.h:
	@test -f $@ || { echo "Error: $@ missing and $(GLSLC) not found" >&2; exit 1; }
endif

src/rife/%.comp.hex.h: src/rife/%.comp
	python3 -c 'import pathlib, sys; b = pathlib.Path(sys.argv[1]).read_bytes(); sym = pathlib.Path(sys.argv[1]).stem + "_comp_data"; out = f"static const char {sym}[] = {{\n" + ", ".join(f"0x{x:02x}" for x in b) + "\n};\n"; pathlib.Path(sys.argv[2]).write_text(out)' $< $@

src/rife/warp.o: src/rife/warp.cpp src/rife/rife_ops.h $(RIFE_WARP_HDRS)
	$(CXX) -O2 -g -Wall -Wextra -Wno-unused-parameter -std=c++17 -fvisibility=hidden -fPIC $(NCNN_CXXFLAGS) -c -o $@ $<

src/everlive_fg_rife.o: src/everlive_fg_rife.cpp src/everlive_fg_rife.h src/rife/rife_ops.h
	$(CXX) -O2 -g -Wall -Wextra -std=c++17 -fvisibility=hidden -fPIC $(NCNN_CXXFLAGS) -c -o $@ $<

src/everlive_fg_native.o: src/everlive_fg_native.c src/everlive_fg_rife.h $(SHADER_HDRS)
	$(CC) $(BASE_CFLAGS) -fvisibility=hidden -fPIC -c -o $@ $<

libeverlive-fg-native.so: src/everlive_fg_native.o $(RIFE_OBJS)
	$(CC) -shared -o $@ $^ $(LDFLAGS) $(NCNN_LIBS) -lm
	@chmod 0644 $@

$(CORE_LIB):
	$(MAKE) -C ../libeverlive-core

# Headless/hardware TUs: base flags only.
$(HW_OBJS) src/gc573_user_probe.o src/gc573_user_diag.o src/everlive_userd.o: \
		src/%.o: src/%.c
	$(CC) $(BASE_CFLAGS) $(DEPFLAGS) -c -o $@ $<

# Capture pipeline: FFmpeg libav* and PipeWire headers.
$(STREAM_OBJS): src/%.o: src/%.c
	$(CC) $(BASE_CFLAGS) $(AV_CFLAGS) $(PW_CFLAGS) $(DEPFLAGS) -c -o $@ $<

# Only the SDL2 renderer/streamer modules need SDL headers.
src/gc573_user_streamer.o $(STREAMER_OBJS): src/%.o: src/%.c
	$(CC) $(BASE_CFLAGS) $(SDL_CFLAGS) $(SDL_TTF_CFLAGS) $(X11_CFLAGS) $(AV_CFLAGS) $(PW_CFLAGS) $(DEPFLAGS) -c -o $@ $<

$(OSD_OBJ): $(OSD_DIR)/everlive_osd.c $(OSD_DIR)/everlive_osd.h \
	    $(OSD_DIR)/everlive_osd_theme.h
	$(CC) $(BASE_CFLAGS) $(SDL_CFLAGS) $(SDL_TTF_CFLAGS) $(DEPFLAGS) -c -o $@ $<

$(AUDIO_TAP_OBJ): ../libeverlive-core/everlive_audio_tap.c ../libeverlive-core/everlive_audio_tap.h
	$(CC) $(BASE_CFLAGS) $(PW_CFLAGS) $(DEPFLAGS) -c -o $@ $<

# The framegen cadence test now lives in tests/; forward the legacy target.
test selftest:
	$(MAKE) -C ../../tests test

framegen-selftest:
	$(MAKE) -C ../../tests test_framegen
	cd ../../tests && ./test_framegen

-include $(HW_OBJS:.o=.d) $(STREAM_OBJS:.o=.d) $(ENTRY_OBJS:.o=.d) $(OSD_OBJ:.o=.d) $(AUDIO_TAP_OBJ:.o=.d)

clean:
	rm -f src/*.o src/*.d src/rife/*.o src/rife/*.comp.hex.h src/shaders/*.spv $(OSD_OBJ) $(OSD_OBJ:.o=.d) $(AUDIO_TAP_OBJ) $(AUDIO_TAP_OBJ:.o=.d) $(TARGETS)

PREFIX     ?= /usr/local
DESTDIR    ?=
BINDIR     ?= $(PREFIX)/bin
LIBDIR     ?= $(PREFIX)/lib

install-bin: all
	install -d $(DESTDIR)$(BINDIR) $(DESTDIR)$(LIBDIR)
	install -m 0755 gc573_user_streamer everlive_userd gc573_user_probe gc573_user_diag $(DESTDIR)$(BINDIR)/
	install -m 0644 libgc573-v4l2.so libeverlive-vk-pacer.so libeverlive-fg-native.so $(DESTDIR)$(LIBDIR)/

uninstall-bin:
	rm -f $(DESTDIR)$(BINDIR)/gc573_user_streamer \
		$(DESTDIR)$(BINDIR)/everlive_userd \
		$(DESTDIR)$(BINDIR)/gc573_user_probe \
		$(DESTDIR)$(BINDIR)/gc573_user_diag \
		$(DESTDIR)$(LIBDIR)/libgc573-v4l2.so \
		$(DESTDIR)$(LIBDIR)/libeverlive-vk-pacer.so \
		$(DESTDIR)$(LIBDIR)/libeverlive-fg-native.so

print-install-files:
	@printf '%s\n' \
		$(BINDIR)/gc573_user_streamer \
		$(BINDIR)/everlive_userd \
		$(BINDIR)/gc573_user_probe \
		$(BINDIR)/gc573_user_diag \
		$(LIBDIR)/libgc573-v4l2.so \
		$(LIBDIR)/libeverlive-vk-pacer.so \
		$(LIBDIR)/libeverlive-fg-native.so

.PHONY: all test selftest framegen-selftest clean install-bin uninstall-bin print-install-files
