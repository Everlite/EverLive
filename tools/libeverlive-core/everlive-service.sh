#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-2.0-only
# ==============================================================================
# everlive-service.sh — Universal Background Capture Service for EverLive
#
# Automatically detects the installed card (GC570D, GC573), ensures vfio-pci
# binding, ensures cap_ipc_lock, and runs the capture engine in headless mode.
# Keeps HDMI passthrough, PipeWire audio, and virtual cameras active at all times.
# ==============================================================================
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_DIR="$(cd "${SCRIPT_DIR}/../.." && pwd)"

CTL_BIN="${SCRIPT_DIR}/everlive-ctl"
if [ ! -x "${CTL_BIN}" ]; then
    CTL_BIN="$(command -v everlive-ctl 2>/dev/null || true)"
fi

CARD_MODEL=""
CARD_PCI=""
IS_BOUND=0

# 1. Detect the installed card via generated everlive-card-env helper
#    (prefers everlive-ctl detect --json, with manifest-derived sysfs fallback).
CARD_ENV_SH=""
for cand in \
    "${REPO_DIR}/packaging/libexec/everlive-card-env" \
    "/usr/local/libexec/everlive-card-env" \
    "/usr/libexec/everlive-card-env"; do
    if [ -r "${cand}" ]; then
        CARD_ENV_SH="${cand}"
        break
    fi
done
if [ -z "${CARD_ENV_SH}" ]; then
    echo "[!] everlive-service: everlive-card-env not found." >&2
    exit 1
fi
# shellcheck source=/dev/null
. "${CARD_ENV_SH}"

use_card() {
    local model

    model="$(everlive_card_model_for_bdf "$1")" || return 1
    CARD_MODEL="$model"
    CARD_PCI="$1"
}

select_card_explicit() {
    local pci saved settings="${HOME:-}/.config/everlive/settings.json"

    if [ -n "${EVERLIVE_CARD_PCI:-}" ]; then
        use_card "${EVERLIVE_CARD_PCI}" && return 0
        echo "[!] EVERLIVE_CARD_PCI=${EVERLIVE_CARD_PCI} is not a supported card; falling back to auto-detection." >&2
    fi
    case "${EVERLIVE_CARD:-}" in
        gc573|gc570d|hwsuhd)
            pci="$(everlive_find_card_of_model "${EVERLIVE_CARD}" || true)"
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

select_card_explicit || true

if [ -z "$CARD_MODEL" ]; then
    everlive_detect_primary_card "${CTL_BIN}" || true
fi
case "${CARD_MODEL}" in
    gc573|gc570d|hwsuhd) ;;
    *) CARD_MODEL="" ;;
esac

if [ -n "$CARD_PCI" ]; then
    driver_link="/sys/bus/pci/devices/${CARD_PCI}/driver"
    if [ -L "$driver_link" ] &&
       [ "$(basename "$(readlink -f "$driver_link")")" = "vfio-pci" ]; then
        IS_BOUND=1
    fi
fi

if [ -z "$CARD_MODEL" ]; then
    echo "[!] everlive-service: No supported EverLive capture card detected." >&2
    exit 1
fi

echo "[*] everlive-service: Initializing ${CARD_MODEL} (${CARD_PCI:-unknown BDF})..."

# 2. Select binaries and paths
if [ "$CARD_MODEL" = "hwsuhd" ]; then
    if [ -x "${REPO_DIR}/tools/openhws-userd/hws_user_streamer" ]; then
        ENGINE_BIN="${REPO_DIR}/tools/openhws-userd/hws_user_streamer"
    else
        ENGINE_BIN="$(command -v hws_user_streamer 2>/dev/null || echo /usr/local/bin/hws_user_streamer)"
    fi
    BIND_SCRIPT=""
    BIND_NEEDS_CARD=1
    for candidate in \
        "${REPO_DIR}/packaging/libexec/everlive-vfio-bind" \
        "/usr/local/libexec/everlive-vfio-bind" \
        "/usr/libexec/everlive-vfio-bind"; do
        [ -x "${candidate}" ] && BIND_SCRIPT="${candidate}" && break
    done
    if [ -z "${BIND_SCRIPT}" ]; then
        BIND_NEEDS_CARD=0
        for candidate in \
            "${REPO_DIR}/tools/openhws-userd/hws-vfio-bind.sh" \
            "/usr/local/libexec/hws-vfio-bind.sh" \
            "/usr/libexec/hws-vfio-bind.sh"; do
            [ -x "${candidate}" ] && BIND_SCRIPT="${candidate}" && break
        done
    fi
    ENGINE_ARGS=(--headless)
elif [ "$CARD_MODEL" = "gc570d" ]; then
    if [ -x "${REPO_DIR}/tools/opengc570d-userd/opengc570d-userd" ]; then
        ENGINE_BIN="${REPO_DIR}/tools/opengc570d-userd/opengc570d-userd"
    elif [ -x "/usr/local/bin/opengc570d-userd" ]; then
        ENGINE_BIN="/usr/local/bin/opengc570d-userd"
    else
        ENGINE_BIN="$(command -v opengc570d-userd 2>/dev/null || echo /usr/local/bin/opengc570d-userd)"
    fi
    BIND_SCRIPT=""
    BIND_NEEDS_CARD=1
    for candidate in \
        "${REPO_DIR}/packaging/libexec/everlive-vfio-bind" \
        "/usr/local/libexec/everlive-vfio-bind" \
        "/usr/libexec/everlive-vfio-bind"; do
        [ -x "${candidate}" ] && BIND_SCRIPT="${candidate}" && break
    done
    if [ -z "${BIND_SCRIPT}" ]; then
        BIND_NEEDS_CARD=0
        for candidate in \
            "${REPO_DIR}/tools/opengc570d-userd/gc570d-vfio-bind.sh" \
            "/usr/local/libexec/gc570d-vfio-bind.sh" \
            "/usr/local/bin/gc570d-vfio-bind.sh" \
            "/usr/libexec/gc570d-vfio-bind.sh" \
            "/usr/bin/gc570d-vfio-bind.sh"; do
            [ -x "${candidate}" ] && BIND_SCRIPT="${candidate}" && break
        done
    fi
    ENGINE_ARGS=(--headless)
else
    if [ -x "${REPO_DIR}/tools/opengc573-userd/gc573_user_streamer" ]; then
        ENGINE_BIN="${REPO_DIR}/tools/opengc573-userd/gc573_user_streamer"
    elif [ -x "/usr/local/bin/gc573_user_streamer" ]; then
        ENGINE_BIN="/usr/local/bin/gc573_user_streamer"
    else
        ENGINE_BIN="$(command -v gc573_user_streamer 2>/dev/null || echo /usr/local/bin/gc573_user_streamer)"
    fi
    BIND_SCRIPT=""
    BIND_NEEDS_CARD=1
    for candidate in \
        "${REPO_DIR}/packaging/libexec/everlive-vfio-bind" \
        "/usr/local/libexec/everlive-vfio-bind" \
        "/usr/libexec/everlive-vfio-bind"; do
        [ -x "${candidate}" ] && BIND_SCRIPT="${candidate}" && break
    done
    if [ -z "${BIND_SCRIPT}" ]; then
        BIND_NEEDS_CARD=0
        for candidate in \
            "${REPO_DIR}/tools/opengc573-userd/vfio_pci_bind.sh" \
            "/usr/local/libexec/vfio_pci_bind.sh" \
            "/usr/local/bin/vfio_pci_bind.sh" \
            "/usr/libexec/vfio_pci_bind.sh" \
            "/usr/bin/vfio_pci_bind.sh"; do
            [ -x "${candidate}" ] && BIND_SCRIPT="${candidate}" && break
        done
    fi
    ENGINE_ARGS=(--headless)
fi

SERVICE_ENV_FILE="${XDG_CONFIG_HOME:-${HOME:-}/.config}/everlive/service.env"

append_service_args() {
    local -a raw_args=()
    local i=0 arg dev env_val

    if [ -f "${SERVICE_ENV_FILE}" ]; then
        env_val="$(sed -n 's/^[[:space:]]*EVERLIVE_SERVICE_ARGS=//p' "${SERVICE_ENV_FILE}" | head -n 1 || true)"
        env_val="${env_val%\"}"
        env_val="${env_val#\"}"
        env_val="${env_val%\'}"
        env_val="${env_val#\'}"
        if [ -n "${env_val}" ]; then
            read -r -a raw_args <<< "${env_val}"
        fi
    elif [ -e /dev/video10 ]; then
        # Feed /dev/video10 out of the box when v4l2loopback is loaded so OBS
        # never opens an empty /dev/video10 node before service.env is written.
        raw_args=(--v4l2 /dev/video10)
    fi

    while [ "$i" -lt "${#raw_args[@]}" ]; do
        arg="${raw_args[$i]}"
        case "$arg" in
            --v4l2)
                if [ $((i + 1)) -lt "${#raw_args[@]}" ]; then
                    dev="${raw_args[$((i + 1))]}"
                    if [ -e "${dev}" ]; then
                        ENGINE_ARGS+=(--v4l2 "${dev}")
                    else
                        echo "[!] everlive-service: Skipping --v4l2 ${dev} (device not present)." >&2
                    fi
                    i=$((i + 2))
                    continue
                fi
                ;;
            --v4l2=*)
                dev="${arg#--v4l2=}"
                if [ -e "${dev}" ]; then
                    ENGINE_ARGS+=("${arg}")
                else
                    echo "[!] everlive-service: Skipping ${arg} (device not present)." >&2
                fi
                i=$((i + 1))
                continue
                ;;
            --audio-tap)
                if [ $((i + 1)) -lt "${#raw_args[@]}" ]; then
                    ENGINE_ARGS+=(--audio-tap "${raw_args[$((i + 1))]}")
                    i=$((i + 2))
                    continue
                fi
                ;;
            --audio-tap=*)
                ENGINE_ARGS+=("${arg}")
                i=$((i + 1))
                continue
                ;;
            *)
                ENGINE_ARGS+=("${arg}")
                ;;
        esac
        i=$((i + 1))
    done
}

append_service_args

if [ "$CARD_MODEL" = "gc570d" ]; then
    has_port_arg=0
    for arg in "${ENGINE_ARGS[@]}" "$@"; do
        case "$arg" in
            --port|--port=*)
                has_port_arg=1
                break
                ;;
        esac
    done
    if [ "$has_port_arg" -eq 0 ]; then
        settings_file="${XDG_CONFIG_HOME:-${HOME:-}/.config}/everlive/settings.json"
        if [ -r "$settings_file" ]; then
            saved_duo_input="$(sed -nE 's/(^|.*[{,[:space:]])"duo_input"[[:space:]]*:[[:space:]]*([0-9]+).*/\2/p' "$settings_file" | head -n 1 || true)"
            if [ "$saved_duo_input" = "1" ]; then
                ENGINE_ARGS+=(--port 2)
            fi
        fi
    fi
fi

# 3. Ensure PCI device is bound to vfio-pci
if [ "$IS_BOUND" -eq 0 ] && [ -n "$CARD_PCI" ]; then
    driver_link="/sys/bus/pci/devices/${CARD_PCI}/driver"
    if [ ! -L "$driver_link" ] || [ "$(basename "$(readlink -f "$driver_link")")" != "vfio-pci" ]; then
        echo "[*] everlive-service: Device not bound to vfio-pci. Executing bind script..."
        if [ -x "${BIND_SCRIPT}" ]; then
            BIND_ARGS=(--bind)
            [ "${BIND_NEEDS_CARD:-0}" -eq 1 ] && BIND_ARGS=(--card "$CARD_MODEL" --bind)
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
fi

# 4. Raise soft memlock to the existing hard limit as a bounded fallback.
# cap_ipc_lock below is the primary mechanism; never request an unlimited
# limit here.
ulimit -S -l "$(ulimit -H -l)" 2>/dev/null || true

# 5. Ensure cap_ipc_lock on engine binary
if [ -f "${ENGINE_BIN}" ] && command -v setcap >/dev/null 2>&1; then
    if ! getcap "${ENGINE_BIN}" 2>/dev/null | grep -q "cap_ipc_lock"; then
        echo "[*] everlive-service: Granting cap_ipc_lock=+ep to $(basename "${ENGINE_BIN}")..."
        if [ "$EUID" -eq 0 ]; then
            setcap cap_ipc_lock=+ep "${ENGINE_BIN}" || true
        elif command -v pkexec >/dev/null 2>&1 && [ ! -t 0 ]; then
            pkexec setcap cap_ipc_lock=+ep "${ENGINE_BIN}" || true
        else
            sudo setcap cap_ipc_lock=+ep "${ENGINE_BIN}" || true
        fi
    fi
fi

# 6. Execute engine daemon
echo "[+] everlive-service: Launching ${ENGINE_BIN} ${ENGINE_ARGS[*]}..."
exec "${ENGINE_BIN}" "${ENGINE_ARGS[@]}" "$@"
