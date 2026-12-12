#!/usr/bin/env bash
# ==============================================================================
# EverLive - Uninstaller
# ==============================================================================
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
PREFIX="${PREFIX:-/usr/local}"
DESTDIR="${DESTDIR:-}"
PURGE=0

usage() {
    cat <<EOF
Usage: sudo ./uninstall.sh [OPTIONS]

  --prefix=<dir>
      Uninstall from the given prefix (default: /usr/local). Respects DESTDIR.

  --purge
      Also remove user configuration, logs, state, and cache directories
      (~/.config/everlive, ~/.local/state/everlive, ~/.cache/everlive,
      ~/.local/share/everlive). Without --purge, user data is preserved.

  --non-interactive
      Run without interactive prompts.

  -h, --help
      Show this help and exit.
EOF
}

while [ $# -gt 0 ]; do
    case "$1" in
        --prefix=*)
            PREFIX="${1#--prefix=}"
            ;;
        --prefix)
            shift
            if [ $# -eq 0 ]; then
                echo "--prefix requires a directory argument" >&2
                exit 2
            fi
            PREFIX="$1"
            ;;
        --purge)
            PURGE=1
            ;;
        --non-interactive)
            ;;
        -h|--help)
            usage
            exit 0
            ;;
        *)
            echo "Unknown option: $1" >&2
            usage >&2
            exit 2
            ;;
    esac
    shift
done

if [ -z "${DESTDIR}" ] && [ "$EUID" -ne 0 ]; then
    echo "[everlive] ERROR: Please run with sudo: sudo ./uninstall.sh" >&2
    exit 1
fi

TARGET_USER="${EVERLIVE_TARGET_USER:-${SUDO_USER:-${USER:-$(id -un)}}}"
TARGET_UID="$(id -u "${TARGET_USER}" 2>/dev/null || echo 0)"
# Resolve the home directory without eval-ing user-controlled text.
TARGET_HOME="${EVERLIVE_TARGET_HOME:-}"
if [ -z "${TARGET_HOME}" ]; then
    TARGET_HOME="$(getent passwd "${TARGET_USER}" 2>/dev/null | cut -d: -f6 || true)"
fi
[ -n "${TARGET_HOME}" ] || TARGET_HOME="${HOME:-/home/${TARGET_USER}}"

MANIFEST_PATH="${PREFIX}/lib/everlive/install-manifest.txt"

# Remove distribution-package files only when no package owns them, so
# uninstall.sh never leaves a package with missing files.
is_package_owned() {
    local path="$1"

    if command -v pacman >/dev/null 2>&1 && pacman -Qqo "${path}" >/dev/null 2>&1; then
        return 0
    fi
    if command -v dpkg >/dev/null 2>&1 && dpkg -S "${path}" >/dev/null 2>&1; then
        return 0
    fi
    if command -v rpm >/dev/null 2>&1 && rpm -qf "${path}" >/dev/null 2>&1; then
        return 0
    fi
    return 1
}

remove_unowned() {
    local path

    for path in "$@"; do
        if [ ! -e "${path}" ] && [ ! -L "${path}" ]; then
            continue
        fi
        if is_package_owned "${path}"; then
            echo "[everlive] Keeping package-managed file: ${path}"
            continue
        fi
        rm -rf "${path}"
    done
}

run_manifest_uninstall() {
    if [ -f "${SCRIPT_DIR}/Makefile" ]; then
        make -C "${SCRIPT_DIR}" uninstall PREFIX="${PREFIX}" DESTDIR="${DESTDIR}"
    elif [ -x "${SCRIPT_DIR}/packaging/install-manifest.sh" ] &&
         [ -f "${DESTDIR}${MANIFEST_PATH}" ]; then
        "${SCRIPT_DIR}/packaging/install-manifest.sh" remove \
            --destdir "${DESTDIR}" \
            --manifest "${MANIFEST_PATH}"
    fi
}

purge_user_data() {
    local home_dir="$1"
    [ -n "${home_dir}" ] || return 0
    rm -rf \
        "${home_dir}/.config/everlive" \
        "${home_dir}/.config/everlive-experimental" \
        "${home_dir}/.local/state/everlive" \
        "${home_dir}/.cache/everlive" \
        "${home_dir}/.local/share/everlive"
    if [ -z "${DESTDIR}" ]; then
        for xdg_var in XDG_CONFIG_HOME XDG_STATE_HOME XDG_CACHE_HOME XDG_DATA_HOME; do
            local val="${!xdg_var:-}"
            if [ -n "${val}" ] && [ -d "${val}/everlive" ]; then
                rm -rf "${val}/everlive"
            fi
        done
    fi
}

echo "[everlive] Uninstalling EverLive..."

if [ -n "${DESTDIR}" ]; then
    run_manifest_uninstall
    if [ "${PURGE}" -eq 1 ] && [ -n "${EVERLIVE_TARGET_HOME:-}" ]; then
        purge_user_data "${EVERLIVE_TARGET_HOME}"
    fi
    echo "[everlive] EverLive cleanly uninstalled from ${DESTDIR}."
    exit 0
fi

# 1. Stop running daemons
killall -9 everlive_userd gc573_user_streamer opengc570d-userd gc570d-ctl \
    hws_user_streamer everlive_camd 2>/dev/null || true
EVERLIVE_RUNTIME="${XDG_RUNTIME_DIR:-/run/user/${TARGET_UID}}"
rm -f "${EVERLIVE_RUNTIME}/gc570d/control.sock" \
      "${EVERLIVE_RUNTIME}/gc570d/control.sock.lock" 2>/dev/null || true
rm -f "${EVERLIVE_RUNTIME}/everlive.sock" "${EVERLIVE_RUNTIME}/everlive.sock.lock" 2>/dev/null || true
rm -f /dev/shm/gc570d_v4l2_shm \
      /dev/shm/gc573_v4l2_shm \
      /dev/shm/hwsuhd_v4l2_shm \
      /dev/shm/everlive_cam_v4l2_shm 2>/dev/null || true

# 2. Manifest-driven uninstall via Makefile
run_manifest_uninstall

# 3. Clean up legacy leftovers (only when not package-managed)
remove_unowned \
    "${PREFIX}/lib/everlive/tools/everlive/.venv" \
    /etc/udev/rules.d/99-gc573-vfio.rules \
    /etc/udev/rules.d/70-everlive.rules \
    /etc/udev/rules.d/70-everlive-vfio.rules \
    /etc/udev/rules.d/99-gc570d-vfio.rules \
    /etc/udev/rules.d/99-hwsuhd-vfio.rules \
    /etc/security/limits.d/99-gc570d-memlock.conf \
    /etc/security/limits.d/99-everlive-memlock.conf \
    /etc/systemd/user/everlive.service.d/10-memlock.conf \
    /etc/systemd/user/opengc570d-userd.service.d/10-memlock.conf \
    /etc/gc570d.conf.example \
    /etc/modules-load.d/everlive.conf \
    /etc/modules-load.d/everlive-vfio.conf \
    /etc/modules-load.d/everlive-v4l2loopback.conf \
    /etc/modprobe.d/everlive-vfio.conf \
    /etc/modprobe.d/everlive-v4l2loopback.conf \
    /etc/modprobe.d/blacklist-everlive-legacy.conf \
    /etc/pipewire/pipewire.conf.d/50-everlive-capture.conf \
    /usr/lib/modprobe.d/everlive-vfio.conf \
    /usr/local/bin/vfio_pci_bind.sh \
    /usr/local/bin/gc570d-vfio-bind.sh \
    /usr/local/bin/everlive-audio \
    /usr/local/share/applications/everlive.desktop \
    /usr/local/share/pixmaps/everlive.bmp \
    /usr/share/applications/everlive.desktop \
    /usr/share/pixmaps/everlive.bmp

remove_unowned /usr/local/share/icons/hicolor/*/apps/everlive.png \
    /usr/share/icons/hicolor/*/apps/everlive.png

rmdir /etc/systemd/user/everlive.service.d \
      /etc/systemd/user/opengc570d-userd.service.d \
      "${PREFIX}/lib/everlive/tools/everlive" \
      "${PREFIX}/lib/everlive/tools" \
      "${PREFIX}/lib/everlive" 2>/dev/null || true

# 4. Remove legacy kernel driver and DKMS leftovers (if present)
rmmod open_gc573 2>/dev/null || true
rm -rf "/lib/modules/$(uname -r)/updates/open_gc573" 2>/dev/null || true
depmod -a "$(uname -r)" 2>/dev/null || true
if command -v dkms >/dev/null 2>&1; then
    dkms remove -m everlive --all 2>/dev/null || true
    rm -rf /usr/src/everlive-* 2>/dev/null || true
fi

# Unload Virtual Camera (the v4l2loopback package itself stays installed).
modprobe -r v4l2loopback 2>/dev/null || true

udevadm control --reload-rules 2>/dev/null || true
udevadm trigger 2>/dev/null || true

# 5. Remove user desktop entries and icons
APPS_DIR="${TARGET_HOME}/.local/share/applications"
rm -f "${APPS_DIR}/everlive.desktop" \
      "${APPS_DIR}/everlive-experimental.desktop" \
      "${APPS_DIR}/everlive-intern.desktop"

# Remove reversible "(EverLive Camera)" LD_PRELOAD shortcuts and strip the
# injection from same-name launcher overrides created by older installers.
if [ -d "${APPS_DIR}" ]; then
    for desktop in "${APPS_DIR}"/*.desktop; do
        [ -f "${desktop}" ] || continue
        if grep -q '^X-EverLive-Preload=true' "${desktop}" 2>/dev/null; then
            rm -f "${desktop}"
            continue
        fi
        if grep -qE '^Exec=env LD_PRELOAD=.*libgc(573|570d)-v4l2\.so' "${desktop}" 2>/dev/null; then
            owner="$(stat -c '%u:%g' "${desktop}" 2>/dev/null || true)"
            mode="$(stat -c '%a' "${desktop}" 2>/dev/null || true)"
            sed -i -E 's|^Exec=env LD_PRELOAD=[^ ]+libgc(573|570d)-v4l2\.so |Exec=|' "${desktop}" || true
            if [ -n "${owner}" ]; then chown "${owner}" "${desktop}" 2>/dev/null || true; fi
            if [ -n "${mode}" ]; then chmod "${mode}" "${desktop}" 2>/dev/null || true; fi
        fi
    done
fi
rm -f "${TARGET_HOME}/.config/autostart/everlive.desktop"
rmdir "${TARGET_HOME}/.config/everlive-experimental" 2>/dev/null || true
rm -f "${TARGET_HOME}/.local/share/icons/hicolor/"*/apps/everlive.png

for cache in "${TARGET_HOME}/.local/share/applications/mimeinfo.cache" \
             "${TARGET_HOME}/.local/share/applications/intent.cache" \
             "${TARGET_HOME}/.local/share/icons/hicolor/icon-theme.cache"; do
    if [ -e "${cache}" ]; then
        chown "${TARGET_USER}:${TARGET_USER}" "${cache}" 2>/dev/null || true
    fi
done
if command -v update-desktop-database >/dev/null 2>&1; then
    if [ "${TARGET_USER}" != "root" ]; then
        sudo -u "${TARGET_USER}" env "HOME=${TARGET_HOME}" \
            update-desktop-database "${TARGET_HOME}/.local/share/applications" 2>/dev/null || true
    else
        update-desktop-database "${TARGET_HOME}/.local/share/applications" 2>/dev/null || true
    fi
    for dir in /usr/local/share/applications /usr/share/applications; do
        if [ -d "${dir}" ]; then
            update-desktop-database "${dir}" 2>/dev/null || true
        fi
    done
fi
if command -v gtk-update-icon-cache >/dev/null 2>&1; then
    if [ "${TARGET_USER}" != "root" ]; then
        sudo -u "${TARGET_USER}" env "HOME=${TARGET_HOME}" \
            gtk-update-icon-cache -f -t "${TARGET_HOME}/.local/share/icons/hicolor" 2>/dev/null || true
    else
        gtk-update-icon-cache -f -t "${TARGET_HOME}/.local/share/icons/hicolor" 2>/dev/null || true
    fi
    for dir in /usr/local/share/icons/hicolor /usr/share/icons/hicolor; do
        if [ -d "${dir}" ]; then
            gtk-update-icon-cache -f -t "${dir}" 2>/dev/null || true
        fi
    done
fi
if command -v kbuildsycoca6 >/dev/null 2>&1; then
    if [ "${TARGET_USER}" != "root" ]; then
        sudo -u "${TARGET_USER}" env "HOME=${TARGET_HOME}" \
            kbuildsycoca6 --noincremental >/dev/null 2>&1 || true
    else
        kbuildsycoca6 --noincremental >/dev/null 2>&1 || true
    fi
elif command -v kbuildsycoca5 >/dev/null 2>&1; then
    if [ "${TARGET_USER}" != "root" ]; then
        sudo -u "${TARGET_USER}" env "HOME=${TARGET_HOME}" \
            kbuildsycoca5 --noincremental >/dev/null 2>&1 || true
    else
        kbuildsycoca5 --noincremental >/dev/null 2>&1 || true
    fi
fi

# 6. Optional: remove user data and logs (--purge)
if [ "${PURGE}" -eq 1 ]; then
    purge_user_data "${TARGET_HOME}"
    echo "[everlive] Removed user configuration and logs (--purge)."
fi

echo "[everlive] EverLive uninstalled cleanly."
