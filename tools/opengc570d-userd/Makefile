# SPDX-License-Identifier: GPL-2.0-only
#
# EverLive GC570D (Live Gamer DUO) userspace VFIO engine.
#
# The hardware sources are derived from neoyagami/OpenGC570D and the
# PolygonPrincess/OpenGC570D-Userspace userspace port.  See NOTICE.md.

CC ?= gcc
PKG_CONFIG ?= pkg-config
CFLAGS ?= -O2 -g
FORTIFY_CFLAGS := $(if $(filter -O0 -fsanitize=%,$(CFLAGS)),,-U_FORTIFY_SOURCE -D_FORTIFY_SOURCE=3)
LDFLAGS ?= -pthread
DEPFLAGS := -MMD -MP
EVERLIVE_VERSION := $(shell tr -d '[:space:]' < ../../VERSION 2>/dev/null || echo 2.0.3)

# P2-3 / #103: callback and V4L2-style parameters are unused by design.
WARN_CFLAGS := -Wall -Wextra -Wno-unused-parameter
ifeq ($(STRICT),1)
WARN_CFLAGS += -Werror
endif

CORE_DIR := ../libeverlive-core
CORE_LIB := $(CORE_DIR)/libeverlive_core.a
CORE_V4L2_DIR := $(CORE_DIR)/v4l2

USER_CFLAGS := $(CFLAGS) $(FORTIFY_CFLAGS) $(WARN_CFLAGS) -std=gnu11 \
	-D_GNU_SOURCE -DGC570D_USERSPACE -DGC570D_DEVELOPER_DEBUGFS \
	-DEVERLIVE_VERSION='"$(EVERLIVE_VERSION)"' \
	-Isrc -I. -I$(CORE_DIR) -I$(CORE_DIR)/osd
override LDFLAGS += -pthread -Wl,-z,relro,-z,now
USER_LDFLAGS := $(LDFLAGS) -lm -lrt

# P2-3 / #103: these two files are kernel-derived and compare signed Linux
# types against unsigned loop bounds; keep the suppression scoped to them.
src/gc570d-receiver.o src/gc570d-splitter.o: USER_CFLAGS += -Wno-sign-compare

SDL_CFLAGS := $(shell $(PKG_CONFIG) --cflags sdl2 2>/dev/null)
SDL_LIBS   := $(shell $(PKG_CONFIG) --libs sdl2 2>/dev/null)
SDL_TTF_CFLAGS := $(shell $(PKG_CONFIG) --cflags SDL2_ttf 2>/dev/null)
SDL_TTF_LIBS   := $(shell $(PKG_CONFIG) --libs SDL2_ttf 2>/dev/null)
X11_CFLAGS := $(shell $(PKG_CONFIG) --cflags x11 2>/dev/null)
X11_LIBS   := $(shell $(PKG_CONFIG) --libs x11 2>/dev/null)
PW_CFLAGS  := $(shell $(PKG_CONFIG) --cflags libpipewire-0.3 2>/dev/null)
PW_LIBS    := $(shell $(PKG_CONFIG) --libs libpipewire-0.3 2>/dev/null)

ifneq ($(strip $(SDL_LIBS)),)
USER_CFLAGS += -DHAVE_SDL2 $(SDL_CFLAGS) $(SDL_TTF_CFLAGS) $(X11_CFLAGS)
USER_LDFLAGS += $(SDL_LIBS) $(SDL_TTF_LIBS) $(X11_LIBS)
endif

ifneq ($(strip $(PW_LIBS)),)
USER_CFLAGS += -DHAVE_LIBPIPEWIRE $(PW_CFLAGS)
USER_LDFLAGS += $(PW_LIBS)
AUDIO_TAP_DEPS := $(CORE_DIR)/everlive_audio_tap-gc570d.o
else
AUDIO_TAP_DEPS :=
endif

USERD_SRCS := \
	src/gc570d-userspace.c \
	src/gc570d-config.c \
	src/gc570d-main.c \
	src/gc570d-hw.c \
	src/gc570d-i2c.c \
	src/gc570d-led.c \
	src/gc570d-receiver.c \
	src/gc570d-splitter.c \
	src/gc570d-dma.c \
	src/gc570d-audio.c \
	src/gc570d-video.c \
	src/gc570d_everlive.c \
	src/gc570d-jsonrpc.c

USERD_OBJS := $(USERD_SRCS:.c=.o)
OSD_DIR := $(CORE_DIR)/osd
OSD_OBJ := $(OSD_DIR)/everlive_osd-gc570d.o
AUDIO_TAP_OBJ := $(CORE_DIR)/everlive_audio_tap-gc570d.o

USER_HEADERS := \
	src/gc570d.h \
	src/gc570d-config.h \
	src/gc570d-user-compat.h \
	src/gc570d_everlive.h \
	src/gc570d-jsonrpc.h \
	data/gc570d_hdr_lut_3000.inc \
	data/gc570d_no_signal_640x360.inc

TARGETS := opengc570d-userd gc570d-ctl libgc570d-v4l2.so

all: $(TARGETS)

opengc570d-userd: $(USERD_OBJS) $(OSD_OBJ) $(AUDIO_TAP_DEPS) $(CORE_LIB)
	$(CC) $(USER_CFLAGS) -o $@ $(USERD_OBJS) $(OSD_OBJ) $(AUDIO_TAP_DEPS) $(USER_LDFLAGS) $(LDFLAGS) $(CORE_LIB)
	@chmod 0755 $@

$(CORE_LIB):
	$(MAKE) -C $(CORE_DIR)

src/%.o: src/%.c $(USER_HEADERS)
	$(CC) $(USER_CFLAGS) $(DEPFLAGS) -c -o $@ $<

$(OSD_OBJ): $(OSD_DIR)/everlive_osd.c $(OSD_DIR)/everlive_osd.h \
	    $(OSD_DIR)/everlive_osd_theme.h
	$(CC) $(USER_CFLAGS) $(DEPFLAGS) -c -o $@ $<

$(AUDIO_TAP_OBJ): $(CORE_DIR)/everlive_audio_tap.c $(CORE_DIR)/everlive_audio_tap.h
	$(CC) $(USER_CFLAGS) $(DEPFLAGS) -c -o $@ $<

gc570d-ctl: src/gc570d-ctl.c $(CORE_LIB)
	$(CC) $(CFLAGS) $(FORTIFY_CFLAGS) $(WARN_CFLAGS) -std=gnu11 -D_GNU_SOURCE \
		-I$(CORE_DIR) -o $@ src/gc570d-ctl.c $(CORE_LIB) $(LDFLAGS)
	@chmod 0755 $@

libgc570d-v4l2.so: src/gc570d-v4l2.c \
		$(CORE_V4L2_DIR)/everlive_v4l2_card.h \
		$(CORE_V4L2_DIR)/everlive_v4l2_state.h \
		$(CORE_V4L2_DIR)/everlive_v4l2_state.c \
		$(CORE_V4L2_DIR)/everlive_v4l2_preload.c \
		$(CORE_DIR)/everlive_framestore.h \
		$(CORE_LIB)
	$(CC) $(CFLAGS) $(FORTIFY_CFLAGS) $(WARN_CFLAGS) -std=gnu11 -D_GNU_SOURCE \
		-fvisibility=hidden -shared -fPIC -Wl,-Bsymbolic -Wl,--exclude-libs,ALL \
		-Isrc -I$(CORE_DIR) -I$(CORE_V4L2_DIR) \
		-o $@ src/gc570d-v4l2.c \
		$(CORE_V4L2_DIR)/everlive_v4l2_state.c \
		$(CORE_V4L2_DIR)/everlive_v4l2_preload.c \
		$(CORE_LIB) $(LDFLAGS) -ldl -lrt
	@chmod 0644 $@

test selftest:
	$(MAKE) -C ../../tests test

-include $(USERD_OBJS:.o=.d) $(OSD_OBJ:.o=.d) $(AUDIO_TAP_DEPS:.o=.d)

PREFIX ?= /usr/local
DESTDIR ?=
BINDIR := $(DESTDIR)$(PREFIX)/bin
LIBDIR := $(DESTDIR)$(PREFIX)/lib
LIBEXECDIR := $(DESTDIR)$(PREFIX)/libexec
SYSTEMD_USER_DIR := $(DESTDIR)$(PREFIX)/lib/systemd/user
SYSTEM_SLEEP_DIR := $(DESTDIR)/usr/lib/systemd/system-sleep
UDEV_RULES_DIR := $(DESTDIR)/etc/udev/rules.d

install-bin: all
	install -d $(BINDIR) $(LIBDIR)
	install -m 0755 opengc570d-userd gc570d-ctl $(BINDIR)/
	@if [ -x ../../packaging/libexec/everlive-setcap ]; then \
		../../packaging/libexec/everlive-setcap $(BINDIR)/opengc570d-userd 2>/dev/null || true; \
	elif command -v setcap >/dev/null 2>&1; then \
		setcap cap_ipc_lock=+ep $(BINDIR)/opengc570d-userd 2>/dev/null || true; \
	fi
	install -m 0644 libgc570d-v4l2.so $(LIBDIR)/

install-system:
	install -d $(LIBEXECDIR) $(SYSTEMD_USER_DIR) $(SYSTEM_SLEEP_DIR) $(UDEV_RULES_DIR)
	install -m 0755 gc570d-vfio-bind.sh ../../packaging/libexec/everlive-vfio-bind ../../packaging/libexec/everlive-setcap $(LIBEXECDIR)/
	sed 's|/usr/local|$(PREFIX)|g' gc570d-sleep.sh > $(LIBEXECDIR)/gc570d-sleep.sh
	chmod 0755 $(LIBEXECDIR)/gc570d-sleep.sh
	install -m 0755 $(LIBEXECDIR)/gc570d-sleep.sh $(SYSTEM_SLEEP_DIR)/gc570d-sleep.sh
	sed 's|/usr/local|$(PREFIX)|g' 99-gc570d-vfio.rules > $(UDEV_RULES_DIR)/99-gc570d-vfio.rules
	chmod 0644 $(UDEV_RULES_DIR)/99-gc570d-vfio.rules
	install -m 0644 ../../packaging/70-everlive-vfio.rules $(UDEV_RULES_DIR)/70-everlive-vfio.rules
	sed 's|/usr/local|$(PREFIX)|g' opengc570d-userd.service > $(SYSTEMD_USER_DIR)/opengc570d-userd.service
	chmod 0644 $(SYSTEMD_USER_DIR)/opengc570d-userd.service
	install -m 0644 gc570d.conf.example $(DESTDIR)/etc/gc570d.conf.example

install: install-bin install-system

uninstall-bin:
	rm -f $(BINDIR)/opengc570d-userd $(BINDIR)/gc570d-ctl
	rm -f $(LIBDIR)/libgc570d-v4l2.so

uninstall-system:
	rm -f $(LIBEXECDIR)/gc570d-vfio-bind.sh $(LIBEXECDIR)/gc570d-sleep.sh
	@if [ ! -e $(LIBEXECDIR)/vfio_pci_bind.sh ] && [ ! -e $(LIBEXECDIR)/hws-vfio-bind.sh ]; then \
		rm -f $(LIBEXECDIR)/everlive-vfio-bind $(LIBEXECDIR)/everlive-setcap; \
	fi
	rm -f $(SYSTEM_SLEEP_DIR)/gc570d-sleep.sh
	rm -f $(UDEV_RULES_DIR)/99-gc570d-vfio.rules
	@if [ ! -e $(UDEV_RULES_DIR)/70-everlive.rules ] && [ ! -e $(UDEV_RULES_DIR)/99-hwsuhd-vfio.rules ]; then \
		rm -f $(UDEV_RULES_DIR)/70-everlive-vfio.rules; \
	fi
	rm -f $(SYSTEMD_USER_DIR)/opengc570d-userd.service
	rm -f $(DESTDIR)/etc/gc570d.conf.example

uninstall: uninstall-bin uninstall-system

clean:
	rm -f $(USERD_OBJS) $(USERD_OBJS:.o=.d) $(OSD_OBJ) $(OSD_OBJ:.o=.d) \
		$(AUDIO_TAP_OBJ) $(AUDIO_TAP_OBJ:.o=.d) $(TARGETS)

.PHONY: all clean test selftest install uninstall
