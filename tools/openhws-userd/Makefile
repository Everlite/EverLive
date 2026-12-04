# SPDX-License-Identifier: GPL-2.0-only
#
# EverLive HWS UHD (ACASIS VS2583 / AVMatrix VC12-4K) userspace VFIO engine.
#
# Self-contained: only libeverlive-core (frame store, JSON-RPC helpers, socket
# path resolver, V4L2 preload engine) is shared with the other engines.

CC ?= gcc
PKG_CONFIG ?= pkg-config
DEPFLAGS := -MMD -MP

CORE_DIR      := ../libeverlive-core
CORE_LIB      := $(CORE_DIR)/libeverlive_core.a
CORE_V4L2_DIR := $(CORE_DIR)/v4l2
OSD_DIR       := $(CORE_DIR)/osd
OSD_OBJ       := $(OSD_DIR)/everlive_osd-hws.o
AUDIO_TAP_OBJ := $(CORE_DIR)/everlive_audio_tap-hws.o

VERSION ?= 1.0.0
EVERLIVE_VERSION := $(shell tr -d '[:space:]' < ../../VERSION 2>/dev/null || echo 2.0.3)

CFLAGS ?= -O2 -g
FORTIFY_CFLAGS := $(if $(filter -O0 -fsanitize=%,$(CFLAGS)),,-U_FORTIFY_SOURCE -D_FORTIFY_SOURCE=3)
# P2-3 / #103: callback and V4L2-style parameters are unused by design.
WARN_CFLAGS := -Wall -Wextra -Wno-unused-parameter
ifeq ($(STRICT),1)
WARN_CFLAGS += -Werror
endif
BASE_CFLAGS := $(CFLAGS) $(FORTIFY_CFLAGS) $(WARN_CFLAGS) -std=gnu11 -D_GNU_SOURCE \
	-DHWS_ENGINE_VERSION='"$(VERSION)"' -DEVERLIVE_VERSION='"$(EVERLIVE_VERSION)"' \
	-DEVERLIVE_COMPAT_LOG_PREFIX='"HWS-USER"' \
	-Isrc -I$(CORE_DIR) -I$(CORE_DIR)/osd
override LDFLAGS += -pthread -Wl,-z,relro,-z,now

SDL_CFLAGS := $(shell $(PKG_CONFIG) --cflags sdl2 2>/dev/null)
SDL_LIBS   := $(shell $(PKG_CONFIG) --libs sdl2 2>/dev/null)
SDL_TTF_CFLAGS := $(shell $(PKG_CONFIG) --cflags SDL2_ttf 2>/dev/null)
SDL_TTF_LIBS   := $(shell $(PKG_CONFIG) --libs SDL2_ttf 2>/dev/null)
X11_CFLAGS := $(shell $(PKG_CONFIG) --cflags x11 2>/dev/null)
X11_LIBS   := $(shell $(PKG_CONFIG) --libs x11 2>/dev/null)
PW_CFLAGS  := $(shell $(PKG_CONFIG) --cflags libpipewire-0.3 2>/dev/null)
PW_LIBS    := $(shell $(PKG_CONFIG) --libs libpipewire-0.3 2>/dev/null)

STREAMER_CFLAGS := $(BASE_CFLAGS) $(PW_CFLAGS)
STREAMER_LIBS   := $(PW_LIBS) -lm
ifneq ($(strip $(SDL_LIBS)),)
STREAMER_CFLAGS += -DHAVE_SDL2 $(SDL_CFLAGS) $(SDL_TTF_CFLAGS)
STREAMER_LIBS   += $(SDL_LIBS) $(SDL_TTF_LIBS)
endif
ifneq ($(strip $(X11_LIBS)),)
STREAMER_CFLAGS += -DHAVE_X11 $(X11_CFLAGS)
STREAMER_LIBS   += $(X11_LIBS)
endif

HW_OBJS := src/hws_user_hw.o
STREAM_OBJS := src/hws_capture.o src/hws_camera.o src/hws_ipc.o

TARGETS := hws_user_probe hws_user_streamer libhwsuhd-v4l2.so

all: $(TARGETS)

hws_user_probe: src/hws_user_probe.o $(HW_OBJS) $(CORE_LIB)
	$(CC) $(BASE_CFLAGS) -o $@ $^ $(LDFLAGS) -lm

hws_user_streamer: src/hws_user_streamer.o $(STREAM_OBJS) $(HW_OBJS) $(OSD_OBJ) $(AUDIO_TAP_OBJ) $(CORE_LIB)
	$(CC) $(STREAMER_CFLAGS) -o $@ $^ $(LDFLAGS) $(STREAMER_LIBS) -lrt

libhwsuhd-v4l2.so: src/hwsuhd-v4l2.c \
		$(CORE_V4L2_DIR)/everlive_v4l2_card.h \
		$(CORE_V4L2_DIR)/everlive_v4l2_state.h \
		$(CORE_V4L2_DIR)/everlive_v4l2_state.c \
		$(CORE_V4L2_DIR)/everlive_v4l2_preload.c \
		$(CORE_DIR)/everlive_framestore.h \
		$(CORE_LIB)
	$(CC) $(BASE_CFLAGS) -fvisibility=hidden -shared -fPIC -Wl,-Bsymbolic -Wl,--exclude-libs,ALL \
		-Isrc -I$(CORE_DIR) -I$(CORE_V4L2_DIR) \
		-o $@ src/hwsuhd-v4l2.c \
		$(CORE_V4L2_DIR)/everlive_v4l2_state.c \
		$(CORE_V4L2_DIR)/everlive_v4l2_preload.c \
		$(CORE_LIB) $(LDFLAGS) -ldl -lrt
	@chmod 0644 $@

$(CORE_LIB):
	$(MAKE) -C $(CORE_DIR)

$(OSD_OBJ): $(OSD_DIR)/everlive_osd.c $(OSD_DIR)/everlive_osd.h \
	    $(OSD_DIR)/everlive_osd_theme.h
	$(CC) $(BASE_CFLAGS) $(SDL_CFLAGS) $(SDL_TTF_CFLAGS) $(DEPFLAGS) -c -o $@ $<

$(AUDIO_TAP_OBJ): $(CORE_DIR)/everlive_audio_tap.c $(CORE_DIR)/everlive_audio_tap.h
	$(CC) $(STREAMER_CFLAGS) $(DEPFLAGS) -c -o $@ $<

src/hws_user_streamer.o: CFLAGS_EXTRA = $(STREAMER_CFLAGS)
src/%.o: src/%.c
	$(CC) $(if $(CFLAGS_EXTRA),$(CFLAGS_EXTRA),$(BASE_CFLAGS)) $(DEPFLAGS) -c -o $@ $<

-include $(wildcard src/*.d) $(OSD_OBJ:.o=.d) $(AUDIO_TAP_OBJ:.o=.d)

PREFIX ?= /usr/local
DESTDIR ?=
BINDIR := $(DESTDIR)$(PREFIX)/bin
LIBDIR := $(DESTDIR)$(PREFIX)/lib
LIBEXECDIR := $(DESTDIR)$(PREFIX)/libexec
UDEV_RULES_DIR := $(DESTDIR)/etc/udev/rules.d

install-bin: all
	install -d $(BINDIR) $(LIBDIR) $(LIBEXECDIR)
	install -m 0755 hws_user_streamer hws_user_probe $(BINDIR)/
	@if [ -x ../../packaging/libexec/everlive-setcap ]; then \
		../../packaging/libexec/everlive-setcap \
			$(BINDIR)/hws_user_streamer \
			$(BINDIR)/hws_user_probe 2>/dev/null || true; \
	elif command -v setcap >/dev/null 2>&1; then \
		setcap cap_ipc_lock=+ep $(BINDIR)/hws_user_streamer $(BINDIR)/hws_user_probe 2>/dev/null || true; \
	fi
	install -m 0644 libhwsuhd-v4l2.so $(LIBDIR)/
	install -m 0755 hws-vfio-bind.sh ../../packaging/libexec/everlive-vfio-bind ../../packaging/libexec/everlive-setcap $(LIBEXECDIR)/

install-system:
	install -d $(UDEV_RULES_DIR)
	sed 's|/usr/local|$(PREFIX)|g' 99-hwsuhd-vfio.rules > $(UDEV_RULES_DIR)/99-hwsuhd-vfio.rules
	chmod 0644 $(UDEV_RULES_DIR)/99-hwsuhd-vfio.rules
	install -m 0644 ../../packaging/70-everlive-vfio.rules $(UDEV_RULES_DIR)/70-everlive-vfio.rules

install: install-bin install-system

uninstall-bin:
	rm -f $(BINDIR)/hws_user_streamer $(BINDIR)/hws_user_probe
	rm -f $(LIBDIR)/libhwsuhd-v4l2.so $(LIBEXECDIR)/hws-vfio-bind.sh
	@if [ ! -e $(LIBEXECDIR)/vfio_pci_bind.sh ] && [ ! -e $(LIBEXECDIR)/gc570d-vfio-bind.sh ]; then \
		rm -f $(LIBEXECDIR)/everlive-vfio-bind $(LIBEXECDIR)/everlive-setcap; \
	fi

uninstall-system:
	rm -f $(UDEV_RULES_DIR)/99-hwsuhd-vfio.rules
	@if [ ! -e $(UDEV_RULES_DIR)/70-everlive.rules ] && [ ! -e $(UDEV_RULES_DIR)/99-gc570d-vfio.rules ]; then \
		rm -f $(UDEV_RULES_DIR)/70-everlive-vfio.rules; \
	fi

uninstall: uninstall-bin uninstall-system

clean:
	rm -f src/*.o src/*.d $(OSD_OBJ) $(OSD_OBJ:.o=.d) $(AUDIO_TAP_OBJ) $(AUDIO_TAP_OBJ:.o=.d) $(TARGETS)

.PHONY: all clean install install-bin install-system uninstall uninstall-bin uninstall-system
