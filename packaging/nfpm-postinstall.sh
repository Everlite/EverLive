#!/bin/sh
# SPDX-License-Identifier: GPL-2.0-only
set -eu

if command -v udevadm >/dev/null 2>&1; then
    udevadm control --reload-rules 2>/dev/null || true
    udevadm trigger --subsystem-match=vfio --subsystem-match=pci --subsystem-match=usb 2>/dev/null || true
fi

if command -v setcap >/dev/null 2>&1; then
    for bin in \
        /usr/bin/gc573_user_streamer \
        /usr/bin/opengc570d-userd \
        /usr/bin/hws_user_streamer \
        /usr/local/lib/everlive/gc573_user_streamer \
        /usr/local/lib/everlive/opengc570d-userd \
        /usr/local/lib/everlive/hws_user_streamer; do
        if [ -x "$bin" ]; then
            setcap cap_ipc_lock=+ep "$bin" 2>/dev/null || true
        fi
    done
fi
