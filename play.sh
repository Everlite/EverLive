#!/usr/bin/env bash
# ==============================================================================
# EverLive - One-Click Launcher for Console Gaming Suite
# 100% Blob-Free Userspace VFIO Engine for AVerMedia Live Gamer 4K (GC573)
# and Live Gamer DUO (GC570D)
# ==============================================================================
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"

if [ "${1:-}" = "--version" ] || [ "${1:-}" = "-V" ]; then
    EVERLIVE_VER="unknown"
    if [ -r "${SCRIPT_DIR}/VERSION" ]; then
        EVERLIVE_VER="$(tr -d '[:space:]' < "${SCRIPT_DIR}/VERSION")"
    fi
    printf 'EverLive %s\n' "${EVERLIVE_VER}"
    exit 0
fi
CORE_DIR="${SCRIPT_DIR}/tools/libeverlive-core"
CORE_CTL="${CORE_DIR}/everlive-ctl"
GC573_DIR="${SCRIPT_DIR}/tools/opengc573-userd"
GC570D_DIR="${SCRIPT_DIR}/tools/opengc570d-userd"
HWS_DIR="${SCRIPT_DIR}/tools/openhws-userd"
VIEWER="${SCRIPT_DIR}/tools/everlive/everlive_viewer.py"

# 0. Detect the installed capture card via generated everlive-card-env helper
#    (prefers everlive-ctl detect --json, with manifest-derived sysfs fallback).
CARD_ENV_SH=""
for cand in \
    "${SCRIPT_DIR}/packaging/libexec/everlive-card-env" \
    "/usr/local/libexec/everlive-card-env" \
    "/usr/libexec/everlive-card-env"; do
    if [ -r "${cand}" ]; then
        CARD_ENV_SH="${cand}"
        break
    fi
done
if [ -z "${CARD_ENV_SH}" ]; then
    echo "[!] play.sh: everlive-card-env not found." >&2
    exit 1
fi
# shellcheck source=/dev/null
. "${CARD_ENV_SH}"

# Cards are addressed by PCI BDF, or as usb:<sysfs port> (e.g. usb:3-1) for
# USB cards such as the GC553G2; the Console Hub uses the same form.
use_card() {
    local model

    if [[ "$1" =~ ^usb:([0-9]+-[0-9]+(\.[0-9]+)*)$ ]]; then
        model="$(everlive_card_model_for_usb "/sys/bus/usb/devices/${BASH_REMATCH[1]}")" || return 1
    else
        model="$(everlive_card_model_for_bdf "$1")" || return 1
    fi
    CARD_MODEL="$model"
    CARD_PCI="$1"
}

find_usb_card_of_model() {
    local dev

    for dev in /sys/bus/usb/devices/*; do
        [ "$(everlive_card_model_for_usb "$dev" || true)" = "$1" ] || continue
        echo "usb:$(basename "$dev")"
        return 0
    done
    return 1
}

select_card_explicit() {
    local pci saved settings="${HOME:-}/.config/everlive/settings.json"

    if [ -n "${EVERLIVE_CARD_PCI:-}" ]; then
        use_card "${EVERLIVE_CARD_PCI}" && return 0
        echo "[!] EVERLIVE_CARD_PCI=${EVERLIVE_CARD_PCI} is not a supported card; falling back to auto-detection." >&2
    fi
    case "${EVERLIVE_CARD:-}" in
        gc573|gc570d|hwsuhd|gc553g2)
            pci="$(everlive_find_card_of_model "${EVERLIVE_CARD}" ||
                find_usb_card_of_model "${EVERLIVE_CARD}" || true)"
            if [ -z "$pci" ]; then
                echo "[!] EVERLIVE_CARD=${EVERLIVE_CARD}, but no matching card was found." >&2
                exit 1
            fi
            use_card "$pci"
            return 0
            ;;
    esac
    if [ -r "$settings" ]; then
        saved="$(sed -n 's/^[[:space:]]*"card_pci":[[:space:]]*"\([^"]*\)".*/\1/p' "$settings" | head -n 1)"
        if [ -n "$saved" ] && use_card "$saved"; then
            return 0
        fi
    fi
    return 1
}

hub_python() {
    if [ -x "${SCRIPT_DIR}/tools/everlive/.venv/bin/python3" ]; then
        echo "${SCRIPT_DIR}/tools/everlive/.venv/bin/python3"
    elif [ -x "${SCRIPT_DIR}/tools/everlive/.venv/bin/python" ]; then
        echo "${SCRIPT_DIR}/tools/everlive/.venv/bin/python"
    else
        command -v python3
    fi
}

# --all: prepare every supported PCIe card (build, cap_ipc_lock, vfio-pci)
# by running this script once per card with --prepare-only, then start one
# engine per card with everlive_multi.py (remaining arguments go to it,
# e.g. --record, --headless, --cards 84:00.0,85:00.0).
if [ "${1:-}" = "--all" ]; then
    shift
    ALL_FOUND=0
    for dev in /sys/bus/pci/devices/*; do
        bdf="$(basename "$dev")"
        everlive_card_model_for_bdf "$bdf" >/dev/null || continue
        ALL_FOUND=1
        echo "[*] Preparing $(everlive_card_model_for_bdf "$bdf") (${bdf})..."
        EVERLIVE_CARD_PCI="$bdf" EVERLIVE_CARD="" "${BASH_SOURCE[0]}" --prepare-only || \
            echo "[!] Preparation of ${bdf} failed." >&2
    done
    if [ "$ALL_FOUND" -eq 0 ]; then
        echo "[!] No supported PCIe capture card found." >&2
        exit 1
    fi
    ulimit -S -l "$(ulimit -H -l)" 2>/dev/null || true
    if [ -x "${SCRIPT_DIR}/rust/target/release/everlive-hub" ]; then
        exec "${SCRIPT_DIR}/rust/target/release/everlive-hub" --all "$@"
    elif command -v everlive-hub >/dev/null 2>&1; then
        exec everlive-hub --all "$@"
    fi
    exec "$(hub_python)" "${SCRIPT_DIR}/tools/everlive/everlive_multi.py" "$@"
fi

CARD_MODEL=""
CARD_PCI=""
select_card_explicit || true
if [ -z "${CARD_MODEL}" ] && [ ! -x "${CORE_CTL}" ] && command -v everlive-ctl >/dev/null 2>&1; then
    CORE_CTL="$(command -v everlive-ctl)"
fi
if [ -z "${CARD_MODEL}" ]; then
    everlive_detect_primary_card "${CORE_CTL}" || true
fi
# everlive-card-env leaves CARD_PCI empty for USB cards; pass the port on so
# the Hub opens the card detected here.
if [ -n "${CARD_MODEL}" ] && [ -z "${CARD_PCI}" ]; then
    CARD_PCI="$(find_usb_card_of_model "${CARD_MODEL}" || true)"
fi
CARD_MODEL="${CARD_MODEL:-gc573}"
# The Hub opens the card prepared here.
if [ -n "$CARD_PCI" ]; then
    export EVERLIVE_CARD_PCI="$CARD_PCI"
fi

if [ "$CARD_MODEL" != "gc553g2" ]; then

if [ "$CARD_MODEL" = "gc570d" ]; then
    USERD_DIR="${GC570D_DIR}"
    STREAMER_BIN="${USERD_DIR}/opengc570d-userd"
    BIND_SCRIPT="${USERD_DIR}/gc570d-vfio-bind.sh"
    LOOPBACK_LABEL="EverLive Capture"
    LOOPBACK_LABEL_2="EverLive Capture HDMI 2"
elif [ "$CARD_MODEL" = "hwsuhd" ]; then
    USERD_DIR="${HWS_DIR}"
    STREAMER_BIN="${USERD_DIR}/hws_user_streamer"
    BIND_SCRIPT="${USERD_DIR}/hws-vfio-bind.sh"
    LOOPBACK_LABEL="EverLive Capture"
    LOOPBACK_LABEL_2=""
else
    USERD_DIR="${GC573_DIR}"
    STREAMER_BIN="${USERD_DIR}/gc573_user_streamer"
    BIND_SCRIPT="${USERD_DIR}/vfio_pci_bind.sh"
    LOOPBACK_LABEL="EverLive Capture"
    LOOPBACK_LABEL_2=""
fi
if [ ! -x "${STREAMER_BIN}" ]; then
    if [ "$CARD_MODEL" = "gc570d" ] && command -v opengc570d-userd >/dev/null 2>&1; then
        STREAMER_BIN="$(command -v opengc570d-userd)"
    elif [ "$CARD_MODEL" = "hwsuhd" ]; then
        if command -v hws_user_streamer >/dev/null 2>&1; then
            STREAMER_BIN="$(command -v hws_user_streamer)"
        fi
    elif command -v gc573_user_streamer >/dev/null 2>&1; then
        STREAMER_BIN="$(command -v gc573_user_streamer)"
    fi
fi
BIND_SCRIPT=""
for cand in "${SCRIPT_DIR}/packaging/libexec/everlive-vfio-bind" \
            /usr/local/libexec/everlive-vfio-bind \
            /usr/libexec/everlive-vfio-bind; do
    [ -x "$cand" ] && BIND_SCRIPT="$cand" && break
done
BIND_NEEDS_CARD=1
if [ -z "${BIND_SCRIPT}" ]; then
    BIND_NEEDS_CARD=0
    if [ "$CARD_MODEL" = "gc570d" ]; then
        for cand in "${USERD_DIR}/gc570d-vfio-bind.sh" \
                    /usr/local/libexec/gc570d-vfio-bind.sh \
                    /usr/libexec/gc570d-vfio-bind.sh \
                    "$(command -v gc570d-vfio-bind.sh 2>/dev/null || true)"; do
            [ -n "$cand" ] && [ -x "$cand" ] && BIND_SCRIPT="$cand" && break
        done
    elif [ "$CARD_MODEL" = "hwsuhd" ]; then
        for cand in "${USERD_DIR}/hws-vfio-bind.sh" \
                    /usr/local/libexec/hws-vfio-bind.sh \
                    /usr/libexec/hws-vfio-bind.sh; do
            [ -x "$cand" ] && BIND_SCRIPT="$cand" && break
        done
    else
        for cand in "${USERD_DIR}/vfio_pci_bind.sh" \
                    /usr/local/libexec/vfio_pci_bind.sh \
                    /usr/libexec/vfio_pci_bind.sh \
                    "$(command -v vfio_pci_bind.sh 2>/dev/null || true)"; do
            [ -n "$cand" ] && [ -x "$cand" ] && BIND_SCRIPT="$cand" && break
        done
    fi
fi

# 1. Ensure the core and userspace engine binaries are built and up to date
# (git checkout only; a system-wide install ships prebuilt binaries and no Makefile).
if [ -f "${CORE_DIR}/Makefile" ] && { [ ! -x "${CORE_CTL}" ] || ! make -q -C "${CORE_DIR}" everlive-ctl >/dev/null 2>&1; }; then
    echo "[*] Updating/compiling EverLive core library..."
    make -C "${CORE_DIR}" -j"$(nproc)"
fi
if [ -f "${USERD_DIR}/Makefile" ] && { [ ! -x "${STREAMER_BIN}" ] || ! make -q -C "${USERD_DIR}" "$(basename "${STREAMER_BIN}")" >/dev/null 2>&1; }; then
    echo "[*] Updating/compiling EverLive userspace VFIO engine..."
    make -C "${USERD_DIR}" -j"$(nproc)"
fi

# 2. Ensure cap_ipc_lock=+ep on the engine binary (rebuilding with make strips
# file capabilities).  A bounded soft-to-hard memlock raise is only a fallback
# for systems where setcap is unavailable.
ulimit -S -l "$(ulimit -H -l)" 2>/dev/null || true
if [ -f "${STREAMER_BIN}" ] && command -v setcap >/dev/null 2>&1; then
    if ! getcap "${STREAMER_BIN}" 2>/dev/null | grep -q "cap_ipc_lock"; then
        echo "[*] Granting cap_ipc_lock=+ep on $(basename "${STREAMER_BIN}") (for VFIO IOMMU DMA mapping)..."
        if ! setcap cap_ipc_lock=+ep "${STREAMER_BIN}" 2>/dev/null; then
            if command -v pkexec >/dev/null 2>&1 && [ ! -t 0 ]; then
                pkexec setcap cap_ipc_lock=+ep "${STREAMER_BIN}" || true
            else
                sudo setcap cap_ipc_lock=+ep "${STREAMER_BIN}" || true
            fi
        fi
    fi
fi

# 3. Check PCI driver binding: if not bound to vfio-pci, bind seamlessly
IS_VFIO=0
if [ -n "$CARD_PCI" ]; then
    dev="/sys/bus/pci/devices/${CARD_PCI}"
    if [ -L "$dev/driver" ]; then
        drv=$(basename "$(readlink -f "$dev/driver")")
        if [ "$drv" = "vfio-pci" ]; then
            IS_VFIO=1
        fi
    fi
fi

if [ -n "$CARD_PCI" ] && [ "$IS_VFIO" -eq 0 ]; then
    if [ -x "${BIND_SCRIPT}" ]; then
        if [ "$CARD_MODEL" = "gc570d" ]; then
            echo "[!] GC570D is not bound to vfio-pci yet. Binding to userspace driver..."
        elif [ "$CARD_MODEL" = "hwsuhd" ]; then
            echo "[!] HWS UHD card is not bound to vfio-pci yet. Binding to userspace driver..."
        else
            echo "[!] GC573 is not bound to vfio-pci yet. Binding to userspace driver..."
        fi
        BIND_ARGS=(--bind)
        [ "$BIND_NEEDS_CARD" -eq 1 ] && BIND_ARGS=(--card "$CARD_MODEL" --bind)
        [ -n "$CARD_PCI" ] && BIND_ARGS+=(--bdf "$CARD_PCI")
        if [ "$EUID" -ne 0 ]; then
            if command -v pkexec >/dev/null 2>&1 && [ ! -t 0 ]; then
                pkexec "${BIND_SCRIPT}" "${BIND_ARGS[@]}" || true
            else
                sudo "${BIND_SCRIPT}" "${BIND_ARGS[@]}" || true
            fi
        else
            "${BIND_SCRIPT}" "${BIND_ARGS[@]}" || true
        fi
    fi
fi

# --prepare-only (used by --all): the card is built, capable and bound.
if [ "${1:-}" = "--prepare-only" ]; then
    exit 0
fi

# 3b. Optional V4L2 loopback sink (--v4l2 / --loopback)
V4L2_DEV=""
V4L2_DEV_2=""
WANT_V4L2=0
NO_LOOPBACK=0
if [ "${EVERLIVE_NO_LOOPBACK:-0}" -eq 1 ]; then
    NO_LOOPBACK=1
fi
ARGS=("$@")
for ((i = 0; i < ${#ARGS[@]}; i++)); do
    arg="${ARGS[$i]}"
    case "$arg" in
        --no-loopback|--skip-loopback)
            NO_LOOPBACK=1
            ;;
        --v4l2)
            WANT_V4L2=1
            if [ $((i + 1)) -lt ${#ARGS[@]} ] && [[ "${ARGS[$((i + 1))]}" == /dev/* ]]; then
                V4L2_DEV="${ARGS[$((i + 1))]}"
            fi
            ;;
        --v4l2=*)
            WANT_V4L2=1
            V4L2_DEV="${arg#--v4l2=}"
            ;;
        --v4l2-2)
            WANT_V4L2=1
            if [ $((i + 1)) -lt ${#ARGS[@]} ] && [[ "${ARGS[$((i + 1))]}" == /dev/* ]]; then
                V4L2_DEV_2="${ARGS[$((i + 1))]}"
            fi
            ;;
        --v4l2-2=*)
            WANT_V4L2=1
            V4L2_DEV_2="${arg#--v4l2-2=}"
            ;;
        --loopback)
            WANT_V4L2=1
            if [ $((i + 1)) -lt ${#ARGS[@]} ] && [[ "${ARGS[$((i + 1))]}" == /dev/* ]]; then
                V4L2_DEV="${ARGS[$((i + 1))]}"
            fi
            ;;
        --loopback=*)
            WANT_V4L2=1
            V4L2_DEV="${arg#--loopback=}"
            ;;
        --loopback-2)
            WANT_V4L2=1
            if [ $((i + 1)) -lt ${#ARGS[@]} ] && [[ "${ARGS[$((i + 1))]}" == /dev/* ]]; then
                V4L2_DEV_2="${ARGS[$((i + 1))]}"
            fi
            ;;
        --loopback-2=*)
            WANT_V4L2=1
            V4L2_DEV_2="${arg#--loopback-2=}"
            ;;
    esac
done

if [ "$NO_LOOPBACK" -eq 1 ]; then
    WANT_V4L2=0
    V4L2_DEV=""
    V4L2_DEV_2=""
fi

# In pure module-free mode (NO_LOOPBACK=1 or when v4l2loopback is not configured),
# we do NOT auto-load v4l2loopback. If loopback devices are already active on the
# system, wire them up automatically.
if [ "$NO_LOOPBACK" -eq 0 ]; then
    if [ "$CARD_MODEL" = "gc570d" ]; then
        if [ -e "/dev/video10" ] && [ -e "/dev/video11" ]; then
            WANT_V4L2=1
            [ -z "$V4L2_DEV" ] && V4L2_DEV="/dev/video10"
            [ -z "$V4L2_DEV_2" ] && V4L2_DEV_2="/dev/video11"
        fi
    elif [ -e "/dev/video10" ]; then
        WANT_V4L2=1
        [ -z "$V4L2_DEV" ] && V4L2_DEV="/dev/video10"
    fi

    # Only attempt to auto-load the module if explicitly configured (in /etc
    # by install.sh, or in /usr/lib by the system package) and launching with
    # no arguments.
    if [ "$WANT_V4L2" -eq 0 ] && [ $# -eq 0 ]; then
        if [ -f "/etc/modprobe.d/everlive-v4l2loopback.conf" ] || [ -f "/etc/modules-load.d/everlive-v4l2loopback.conf" ] ||
           [ -f "/usr/lib/modprobe.d/everlive-v4l2loopback.conf" ]; then
            if modprobe -n v4l2loopback >/dev/null 2>&1; then
                WANT_V4L2=1
                V4L2_DEV="/dev/video10"
                [ "$CARD_MODEL" = "gc570d" ] && V4L2_DEV_2="/dev/video11"
            fi
        fi
    fi
fi

load_v4l2loopback() {
    local -a MODPROBE_ARGS=(v4l2loopback "$@")
    if [ "$EUID" -eq 0 ]; then
        modprobe "${MODPROBE_ARGS[@]}" 2>/dev/null || true
    elif command -v pkexec >/dev/null 2>&1 && [ ! -t 0 ]; then
        pkexec modprobe "${MODPROBE_ARGS[@]}" 2>/dev/null || true
    else
        sudo modprobe "${MODPROBE_ARGS[@]}" 2>/dev/null || true
    fi
}

if [ "$WANT_V4L2" -eq 1 ]; then
    if [ -z "$V4L2_DEV" ]; then
        V4L2_DEV="/dev/video10"
    fi

    if [ "$CARD_MODEL" = "gc570d" ]; then
        if [ -z "${V4L2_DEV_2:-}" ]; then
            V4L2_DEV_2="/dev/video11"
        fi
        if [ ! -e "$V4L2_DEV" ] || [ ! -e "$V4L2_DEV_2" ]; then
            if [ ! -e "/dev/video10" ] && [ ! -e "/dev/video11" ]; then
                echo "[*] V4L2 loopback nodes missing; loading v4l2loopback (video_nr=10,11)..."
                # exclusive_caps=0 keeps VIDEO_CAPTURE advertised even without
                # an active writer, so OBS never drops the devices.
                load_v4l2loopback "video_nr=10,11" \
                    "card_label=${LOOPBACK_LABEL},${LOOPBACK_LABEL_2}" \
                    "exclusive_caps=0"
                for ((try = 0; try < 15; try++)); do
                    if [ -e "$V4L2_DEV" ] && [ -e "$V4L2_DEV_2" ]; then
                        break
                    fi
                    sleep 0.1
                done
            else
                echo "[!] Only one of the DUO loopback nodes exists (${V4L2_DEV}, ${V4L2_DEV_2})." >&2
                echo "    Reload: sudo modprobe -r v4l2loopback && sudo modprobe v4l2loopback video_nr=10,11 card_label=\"${LOOPBACK_LABEL},${LOOPBACK_LABEL_2}\" exclusive_caps=0" >&2
            fi
        fi

        for pair in "${V4L2_DEV}:${LOOPBACK_LABEL}" "${V4L2_DEV_2}:${LOOPBACK_LABEL_2}"; do
            node="${pair%%:*}"
            label="${pair#*:}"
            if [ ! -e "$node" ]; then
                echo "[!] ${node} does not exist; OBS cannot receive this HDMI input." >&2
                continue
            fi
            sys_name="/sys/class/video4linux/$(basename "$node")/name"
            if [ -r "$sys_name" ]; then
                card_name="$(cat "$sys_name")"
                if [ "$card_name" != "$label" ]; then
                    echo "[!] ${node} reports as '${card_name}', expected '${label}'." >&2
                fi
            fi
        done
    else
        if [ ! -e "$V4L2_DEV" ]; then
            VIDEO_NR="${V4L2_DEV##*/video}"
            if ! [[ "$VIDEO_NR" =~ ^[0-9]+$ ]]; then
                VIDEO_NR=10
            fi
            echo "[*] V4L2 loopback ${V4L2_DEV} not found; loading v4l2loopback (video_nr=${VIDEO_NR})..."
            load_v4l2loopback "video_nr=${VIDEO_NR}" \
                "card_label=${LOOPBACK_LABEL}" "exclusive_caps=0"
            for ((try = 0; try < 10; try++)); do
                if [ -e "$V4L2_DEV" ]; then
                    break
                fi
                sleep 0.1
            done
            if [ ! -e "$V4L2_DEV" ]; then
                echo "[!] ${V4L2_DEV} still does not exist." >&2
                echo "    Check: sudo modprobe -r v4l2loopback && sudo modprobe v4l2loopback video_nr=${VIDEO_NR} card_label=\"${LOOPBACK_LABEL}\" exclusive_caps=0" >&2
                if [ $# -gt 0 ]; then
                    exit 1
                fi
            fi
        fi

        V4L2_SYS_NAME="/sys/class/video4linux/$(basename "$V4L2_DEV")/name"
        if [ -r "$V4L2_SYS_NAME" ]; then
            V4L2_CARD_NAME="$(cat "$V4L2_SYS_NAME")"
            if [ "$V4L2_CARD_NAME" != "$LOOPBACK_LABEL" ]; then
                echo "[!] ${V4L2_DEV} reports as '${V4L2_CARD_NAME}', expected '${LOOPBACK_LABEL}'." >&2
                echo "    For the expected name: sudo modprobe -r v4l2loopback && sudo modprobe v4l2loopback video_nr=10 card_label=\"${LOOPBACK_LABEL}\" exclusive_caps=0" >&2
            fi
        fi
    fi

    # A module instance loaded by an older EverLive release still hides the
    # capture caps until a writer appears, which drops the node in OBS.
    V4L2_CAPS_PARAM="/sys/module/v4l2loopback/parameters/exclusive_caps"
    if [ -r "$V4L2_CAPS_PARAM" ] && [ "$(cat "$V4L2_CAPS_PARAM")" = "1" ]; then
        echo "[!] v4l2loopback is running with exclusive_caps=1; the node disappears in OBS without an active writer." >&2
        echo "    Reload: sudo modprobe -r v4l2loopback && sudo modprobe v4l2loopback video_nr=10,11 exclusive_caps=0" >&2
    fi
fi

# 4. Direct CLI passthrough: if --cli or streamer-specific flags are passed (without --tray), launch streamer directly.
# All engines default to the SDL2 window unless --headless/--studio is passed;
# GC570D also receives --v4l2-2 when a second loopback node is configured.
streamer_exec() {
    local -a extra=()
    if [ "$CARD_MODEL" = "gc570d" ]; then
        local has_v4l2_2=0
        local a
        for a in "$@"; do
            case "$a" in
                --v4l2-2|--v4l2-2=*|--loopback-2|--loopback-2=*) has_v4l2_2=1 ;;
            esac
        done
        if [ "$WANT_V4L2" -eq 1 ] && [ "$has_v4l2_2" -eq 0 ] && [ -n "${V4L2_DEV_2:-}" ] && [ -e "$V4L2_DEV_2" ]; then
            extra+=(--v4l2-2 "$V4L2_DEV_2")
        fi
    fi
    exec "${STREAMER_BIN}" "${extra[@]}" "$@"
}

if [ "${1:-}" = "--cli" ]; then
    shift
    streamer_exec "$@"
fi

HAS_TRAY=0
for arg in "$@"; do
    case "$arg" in
        --tray|--minimized)
            HAS_TRAY=1
            break
            ;;
    esac
done

if [ "$HAS_TRAY" -eq 0 ]; then
    for arg in "$@"; do
        case "$arg" in
            --aspect|--aspect=*|--scale|--scale=*|--integer-scale|--edid|--edid=*|--v4l2|--loopback|--headless|--sdl|--v4l2-2|--loopback-2|--v4l2=*|--loopback=*|--v4l2-2=*|--loopback-2=*|--osd|--no-osd|--osd-pos|--osd-pos=*)
                streamer_exec "$@"
                ;;
            --port|--port=*|--pip|--studio|-s|--copy-edid|--no-auto-hdmi1)
                if [ "$CARD_MODEL" = "gc570d" ]; then
                    streamer_exec "$@"
                fi
                ;;
        esac
    done
fi
fi

# 5. Launch EverLive Console Hub GUI (prefer native Rust everlive-hub)
if [ -x "${SCRIPT_DIR}/rust/target/release/everlive-hub" ]; then
    exec "${SCRIPT_DIR}/rust/target/release/everlive-hub" "$@"
elif command -v everlive-hub >/dev/null 2>&1; then
    exec everlive-hub "$@"
elif [ -x "${SCRIPT_DIR}/tools/everlive/.venv/bin/python3" ]; then
    exec "${SCRIPT_DIR}/tools/everlive/.venv/bin/python3" "${VIEWER}" "$@"
elif [ -x "${SCRIPT_DIR}/tools/everlive/.venv/bin/python" ]; then
    exec "${SCRIPT_DIR}/tools/everlive/.venv/bin/python" "${VIEWER}" "$@"
else
    exec "${VIEWER}" "$@"
fi
