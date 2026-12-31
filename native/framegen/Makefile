# SPDX-License-Identifier: GPL-2.0-only
#
# EverLive Native Vulkan Frame Generation & Pacer Layers
#
# Builds libeverlive-fg-native.so and libeverlive-vk-pacer.so with zero
# dependency on tools/.

CC ?= gcc
CXX ?= g++
GLSLC ?= glslc
CFLAGS ?= -O2 -g
FORTIFY_CFLAGS := $(if $(filter -O0 -fsanitize=%,$(CFLAGS)),,-U_FORTIFY_SOURCE -D_FORTIFY_SOURCE=3)
WARN_CFLAGS := -Wall -Wextra -Wno-unused-parameter
BASE_CFLAGS := $(CFLAGS) $(FORTIFY_CFLAGS) $(WARN_CFLAGS) -std=gnu11 -D_GNU_SOURCE
override LDFLAGS += -pthread -Wl,-z,relro,-z,now

HAS_NCNN := $(shell test -f /usr/include/ncnn/net.h && echo 1 || echo 0)
ifeq ($(HAS_NCNN),1)
NCNN_CXXFLAGS := -DHAVE_NCNN=1 -I/usr/include/ncnn
NCNN_PKG_LIBS := $(shell \
	if [ ! -f /usr/lib/libncnn.so ] && [ ! -f /usr/lib/x86_64-linux-gnu/libncnn.so ] && \
	   { [ -f /usr/lib/libncnn.a ] || [ -f /usr/lib/x86_64-linux-gnu/libncnn.a ]; }; then \
		if pkg-config --exists ncnn 2>/dev/null; then \
			pkg-config --libs --static ncnn 2>/dev/null; \
		else \
			libs=""; \
			for d in /usr/lib /usr/lib/x86_64-linux-gnu; do \
				for a in libncnn.a libglslang.a libSPIRV.a libMachineIndependent.a libOSDependent.a libGenericCodeGen.a libOGLCompiler.a libSPIRV-Tools.a libSPIRV-Tools-opt.a; do \
					[ -f "$$d/$$a" ] && libs="$$libs $$d/$$a"; \
				done; \
			done; \
			echo "-Wl,--start-group $$libs -Wl,--end-group -lvulkan"; \
		fi; \
	else \
		pkg-config --libs ncnn 2>/dev/null || echo "-lncnn"; \
	fi)
NCNN_LIBS := $(NCNN_PKG_LIBS) -lstdc++
RIFE_OBJS := everlive_fg_rife.o rife/warp.o
else
NCNN_CXXFLAGS :=
NCNN_LIBS := -lstdc++
RIFE_OBJS := everlive_fg_rife.o
endif

SHADER_SRCS := \
	shaders/fg_luma_down.comp \
	shaders/fg_flow.comp \
	shaders/fg_flow_smooth.comp \
	shaders/fg_warp_blend.comp \
	shaders/fg_rgb_down.comp \
	shaders/fg_warp_rife.comp \
	shaders/fg_ui_mask.comp
SHADER_HDRS := $(SHADER_SRCS:.comp=.spv.h)
RIFE_WARP_HDRS := rife/warp.comp.hex.h rife/warp_pack4.comp.hex.h rife/warp_pack8.comp.hex.h

TARGETS := libeverlive-fg-native.so libeverlive-vk-pacer.so

.PHONY: all clean

all: $(TARGETS)

libeverlive-vk-pacer.so: everlive_vk_pacer.c
	$(CC) $(BASE_CFLAGS) -fvisibility=hidden -shared -fPIC \
		-o $@ $< $(LDFLAGS)
	@chmod 0644 $@

HAS_GLSLC := $(shell command -v $(GLSLC) >/dev/null 2>&1 && echo 1 || echo 0)
ifeq ($(HAS_GLSLC),1)
shaders/%.spv.h: shaders/%.comp
	$(GLSLC) -O $< -o $(@:.spv.h=.spv)
	python3 -c 'import pathlib, sys; spv = pathlib.Path(sys.argv[1]).read_bytes(); sym = pathlib.Path(sys.argv[1]).stem + "_spv"; out = f"static const unsigned char {sym}[] = {{\n" + ", ".join(f"0x{b:02x}" for b in spv) + f"\n}};\nstatic const unsigned int {sym}_len = {len(spv)};\n"; pathlib.Path(sys.argv[2]).write_text(out)' $(@:.spv.h=.spv) $@
	rm -f $(@:.spv.h=.spv)
else
shaders/%.spv.h:
	@test -f $@ || { echo "Error: $@ missing and $(GLSLC) not found" >&2; exit 1; }
endif

rife/%.comp.hex.h: rife/%.comp
	python3 -c 'import pathlib, sys; b = pathlib.Path(sys.argv[1]).read_bytes(); sym = pathlib.Path(sys.argv[1]).stem + "_comp_data"; out = f"static const char {sym}[] = {{\n" + ", ".join(f"0x{x:02x}" for x in b) + "\n};\n"; pathlib.Path(sys.argv[2]).write_text(out)' $< $@

rife/warp.o: rife/warp.cpp rife/rife_ops.h $(RIFE_WARP_HDRS)
	$(CXX) -O2 -g -Wall -Wextra -Wno-unused-parameter -std=c++17 -fvisibility=hidden -fPIC $(NCNN_CXXFLAGS) -c -o $@ $<

everlive_fg_rife.o: everlive_fg_rife.cpp everlive_fg_rife.h rife/rife_ops.h
	$(CXX) -O2 -g -Wall -Wextra -std=c++17 -fvisibility=hidden -fPIC $(NCNN_CXXFLAGS) -c -o $@ $<

everlive_fg_native.o: everlive_fg_native.c everlive_fg_rife.h $(SHADER_HDRS)
	$(CC) $(BASE_CFLAGS) -fvisibility=hidden -fPIC -c -o $@ $<

libeverlive-fg-native.so: everlive_fg_native.o $(RIFE_OBJS)
	$(CC) -shared -o $@ $^ $(LDFLAGS) $(NCNN_LIBS) -lm
	@chmod 0644 $@

clean:
	rm -f *.o rife/*.o rife/*.comp.hex.h shaders/*.spv $(TARGETS)
