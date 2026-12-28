# SPDX-License-Identifier: GPL-2.0-only
#
# EverLive core library: card registry, frame conversion, JSON-RPC helpers,
# control-socket resolution, and the everlive-ctl CLI.

CC ?= gcc
AR ?= ar
CFLAGS ?= -O2 -g -Wall -Wextra -Wno-unused-parameter
FORTIFY_CFLAGS := $(if $(filter -O0 -fsanitize=%,$(CFLAGS)),,-U_FORTIFY_SOURCE -D_FORTIFY_SOURCE=3)
override CFLAGS += -std=gnu11 -D_GNU_SOURCE -fPIC -fvisibility=hidden $(FORTIFY_CFLAGS)
HARDEN_LDFLAGS := -Wl,-z,relro,-z,now
ifeq ($(STRICT),1)
override CFLAGS += -Werror
endif
DEPFLAGS := -MMD -MP

SOVERSION   := 0
VERSION     := 0.4.0
EVERLIVE_BUILD ?= $(shell git rev-parse --short=7 HEAD 2>/dev/null || echo release)
CORE_DEFS   := -DEVERLIVE_CORE_VERSION='"$(VERSION)"' -DEVERLIVE_BUILD='"$(EVERLIVE_BUILD)"'
SONAME      := libeverlive_core.so.$(SOVERSION)
SHARED_REAL := libeverlive_core.so.$(VERSION)

TARGET_STATIC := libeverlive_core.a
TARGET_SHARED := libeverlive_core.so
TARGET_CLI    := everlive-ctl

CORE_OBJS := everlive_card.o everlive_frame.o everlive_framegen.o everlive_framestore.o \
             everlive_json.o everlive_ipc.o everlive_ipc_server.o \
             everlive_ctl_proto.o everlive_handoff.o everlive_log.o \
             everlive_nosignal.o everlive_vfio.o everlive_v4l2out.o \
             everlive_version.o third_party/jsmn.o

CTL_OBJS  := everlive_ctl.o everlive_doctor.o

INCLUDES := -I.

PREFIX     ?= /usr/local
DESTDIR    ?=
BINDIR     ?= $(PREFIX)/bin
LIBDIR     ?= $(PREFIX)/lib
INCLUDEDIR ?= $(PREFIX)/include

CORE_HEADERS := everlive_card.h everlive_compat.h everlive_export.h everlive_frame.h everlive_framegen.h everlive_framestore.h \
	everlive_ctl.h everlive_json.h everlive_ipc.h everlive_ipc_server.h everlive_handoff.h \
	everlive_log.h everlive_nosignal.h everlive_v4l2out.h everlive_vfio.h everlive_version.h

all: $(TARGET_STATIC) $(TARGET_SHARED) $(TARGET_CLI)

$(TARGET_STATIC): $(CORE_OBJS)
	$(AR) rcs $@ $^

$(SHARED_REAL): $(CORE_OBJS)
	$(CC) -shared -Wl,-soname,$(SONAME) $(HARDEN_LDFLAGS) -o $@ $^ -lm -pthread -ldl

$(SONAME): $(SHARED_REAL)
	ln -sf $(SHARED_REAL) $@

$(TARGET_SHARED): $(SONAME)
	ln -sf $(SONAME) $@

$(TARGET_CLI): $(CTL_OBJS) $(TARGET_STATIC)
	$(CC) $(CFLAGS) $(HARDEN_LDFLAGS) -o $@ $(CTL_OBJS) $(TARGET_STATIC)

third_party/jsmn.o: third_party/jsmn.c third_party/jsmn.h
	$(CC) $(CFLAGS) $(INCLUDES) $(DEPFLAGS) -c -o $@ $<

%.o: %.c
	$(CC) $(CFLAGS) $(CORE_DEFS) $(INCLUDES) $(DEPFLAGS) -c -o $@ $<

-include $(CORE_OBJS:.o=.d) $(CTL_OBJS:.o=.d)

test selftest: all
	$(MAKE) -C ../../tests test

install-bin: all
	install -d $(DESTDIR)$(BINDIR) $(DESTDIR)$(LIBDIR) $(DESTDIR)$(INCLUDEDIR)
	install -m 0755 $(TARGET_CLI) $(DESTDIR)$(BINDIR)/$(TARGET_CLI)
	install -m 0755 everlive-service.sh $(DESTDIR)$(BINDIR)/everlive-service
	install -m 0644 $(SHARED_REAL) $(DESTDIR)$(LIBDIR)/$(SHARED_REAL)
	ln -sf $(SHARED_REAL) $(DESTDIR)$(LIBDIR)/$(SONAME)
	ln -sf $(SONAME) $(DESTDIR)$(LIBDIR)/$(TARGET_SHARED)
	install -m 0644 $(TARGET_STATIC) $(DESTDIR)$(LIBDIR)/$(TARGET_STATIC)
	install -m 0644 $(CORE_HEADERS) $(DESTDIR)$(INCLUDEDIR)/

uninstall-bin:
	rm -f $(DESTDIR)$(BINDIR)/$(TARGET_CLI) \
		$(DESTDIR)$(BINDIR)/everlive-service \
		$(DESTDIR)$(LIBDIR)/$(SHARED_REAL) \
		$(DESTDIR)$(LIBDIR)/$(SONAME) \
		$(DESTDIR)$(LIBDIR)/$(TARGET_SHARED) \
		$(DESTDIR)$(LIBDIR)/$(TARGET_STATIC) \
		$(addprefix $(DESTDIR)$(INCLUDEDIR)/,$(CORE_HEADERS))

print-install-files:
	@printf '%s\n' \
		$(BINDIR)/$(TARGET_CLI) \
		$(BINDIR)/everlive-service \
		$(LIBDIR)/$(SHARED_REAL) \
		$(LIBDIR)/$(SONAME) \
		$(LIBDIR)/$(TARGET_SHARED) \
		$(LIBDIR)/$(TARGET_STATIC) \
		$(addprefix $(INCLUDEDIR)/,$(CORE_HEADERS))

clean:
	rm -f $(CORE_OBJS) $(CTL_OBJS) $(CORE_OBJS:.o=.d) $(CTL_OBJS:.o=.d) \
		$(TARGET_STATIC) $(TARGET_SHARED) $(SONAME) $(SHARED_REAL) \
		$(TARGET_CLI) *.gcno *.gcda *.gcov

.PHONY: all test selftest install-bin uninstall-bin print-install-files clean
