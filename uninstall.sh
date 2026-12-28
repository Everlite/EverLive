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

EVERLIVE_RUNTIME="${XDG_RUNTIME_DIR:-/run/user/${TARGET_UID}}"

run_systemctl_user() {
    command -v systemctl >/dev/null 2>&1 || return 0
    if [ "${TARGET_USER}" = "root" ] || [ "${TARGET_UID}" = "0" ]; then
        systemctl --user "$@" 2>/dev/null || true
    elif [ -S "${EVERLIVE_RUNTIME}/bus" ] || [ "${EVERLIVE_FORCE_SYSTEMCTL_USER:-0}" = "1" ]; then
        sudo -u "${TARGET_USER}" env \
            "HOME=${TARGET_HOME}" \
            "XDG_RUNTIME_DIR=${EVERLIVE_RUNTIME}" \
            "DBUS_SESSION_BUS_ADDRESS=unix:path=${EVERLIVE_RUNTIME}/bus" \
            systemctl --user "$@" 2>/dev/null || true
    fi
}

stop_and_remove_user_services() {
    local user_systemd_dir="${TARGET_HOME}/.config/systemd/user"
    local unit

    for unit in everlive.service opengc570d-userd.service everlive-userd.service; do
        run_systemctl_user stop "${unit}"
        run_systemctl_user disable "${unit}"
        rm -f "${user_systemd_dir}/${unit}" \
              "${user_systemd_dir}/default.target.wants/${unit}" 2>/dev/null || true
    done

    rm -f "${user_systemd_dir}/everlive.service.d/10-memlock.conf" \
          "${user_systemd_dir}/opengc570d-userd.service.d/10-memlock.conf" 2>/dev/null || true
    rmdir "${user_systemd_dir}/everlive.service.d" \
          "${user_systemd_dir}/opengc570d-userd.service.d" \
          "${user_systemd_dir}/default.target.wants" 2>/dev/null || true
}

stop_running_daemons() {
    local -a procs=(
        everlive_userd
        gc573_user_streamer
        opengc570d-userd
        gc570d-ctl
        hws_user_streamer
        everlive_camd
    )
    local p i alive

    if command -v pkill >/dev/null 2>&1; then
        for p in "${procs[@]}"; do
            pkill -TERM -x "${p}" 2>/dev/null || true
        done
        for ((i = 0; i < 10; i++)); do
            alive=0
            for p in "${procs[@]}"; do
                if pgrep -x "${p}" >/dev/null 2>&1; then
                    alive=1
                    break
                fi
            done
            [ "${alive}" -eq 0 ] && break
            sleep 0.1
        done
        for p in "${procs[@]}"; do
            pkill -KILL -x "${p}" 2>/dev/null || true
        done
    elif command -v killall >/dev/null 2>&1; then
        killall -TERM "${procs[@]}" 2>/dev/null || true
        sleep 0.5
        killall -KILL "${procs[@]}" 2>/dev/null || true
    fi

    rm -f "${EVERLIVE_RUNTIME}/gc570d/control.sock" \
          "${EVERLIVE_RUNTIME}/gc570d/control.sock.lock" 2>/dev/null || true
    rm -f "${EVERLIVE_RUNTIME}"/everlive*.sock \
          "${EVERLIVE_RUNTIME}"/everlive*.sock.lock \
          "${EVERLIVE_RUNTIME}"/everlive.paused* 2>/dev/null || true
    rm -f /dev/shm/gc570d_v4l2_shm \
          /dev/shm/gc573_v4l2_shm \
          /dev/shm/hwsuhd_v4l2_shm \
          /dev/shm/everlive_cam_v4l2_shm 2>/dev/null || true
}

resolve_vfio_bind_helper() {
    local cand
    for cand in \
        "${EVERLIVE_VFIO_BIND_HELPER:-}" \
        "${SCRIPT_DIR}/packaging/libexec/everlive-vfio-bind" \
        "${PREFIX}/libexec/everlive-vfio-bind" \
        /usr/local/libexec/everlive-vfio-bind \
        /usr/libexec/everlive-vfio-bind; do
        if [ -n "${cand}" ] && [ -x "${cand}" ]; then
            printf '%s\n' "${cand}"
            return 0
        fi
    done
    return 1
}

unbind_vfio_cards() {
    local vfio_helper="${1:-}"
    local sys_root="${EVERLIVE_SYS_ROOT:-/sys}"
    local state_dir="${EVERLIVE_VFIO_STATE_DIR:-/run/everlive-vfio}"
    local dev bdf v d sv sd drv override model force_flag prev

    if [ -d "${sys_root}/bus/pci/devices" ]; then
        for dev in "${sys_root}/bus/pci/devices"/*; do
            [ -d "${dev}" ] || continue
            bdf="${dev##*/}"
            v="$(cat "${dev}/vendor" 2>/dev/null || true)"
            d="$(cat "${dev}/device" 2>/dev/null || true)"
            sv="$(cat "${dev}/subsystem_vendor" 2>/dev/null || true)"
            sd="$(cat "${dev}/subsystem_device" 2>/dev/null || true)"
            drv=""
            if [ -L "${dev}/driver" ]; then
                drv="$(basename "$(readlink -f "${dev}/driver" 2>/dev/null || readlink "${dev}/driver" 2>/dev/null || true)")"
            fi
            override="$(cat "${dev}/driver_override" 2>/dev/null || true)"

            model=""
            force_flag=""
            if [ "${v}" = "0x1461" ] && [ "${d}" = "0x0055" ]; then
                model="gc573"
            elif [ "${v}" = "0x1461" ] && [ "${d}" = "0x0054" ]; then
                if [ "${sv}" = "0x1461" ] && [ "${sd}" = "0x5700" ]; then
                    model="gc570d"
                elif [ "${sv}" = "0x1461" ] && [ "${sd}" = "0x5730" ]; then
                    model="gc573"
                elif [ "${drv}" = "vfio-pci" ] || [ "${override}" = "vfio-pci" ]; then
                    model="gc573"
                    force_flag="--force"
                fi
            elif [ "${sd}" = "0x0007" ]; then
                case "${v}:${d}" in
                    0x8888:0x8581|0x8888:0x85a1|0x8888:0x8591|0x1f33:0x8581)
                        model="hwsuhd"
                        ;;
                esac
            fi

            [ -n "${model}" ] || continue
            if [ "${drv}" != "vfio-pci" ] && [ "${override}" != "vfio-pci" ]; then
                continue
            fi

            if [ -n "${vfio_helper}" ] && [ -x "${vfio_helper}" ]; then
                if [ -n "${force_flag}" ]; then
                    "${vfio_helper}" --card "${model}" --bdf "${bdf}" "${force_flag}" --unbind 2>/dev/null || true
                else
                    "${vfio_helper}" --card "${model}" --bdf "${bdf}" --unbind 2>/dev/null || true
                fi
            else
                if [ "${drv}" = "vfio-pci" ] && [ -w "${dev}/driver/unbind" ]; then
                    printf '%s\n' "${bdf}" > "${dev}/driver/unbind" 2>/dev/null || true
                fi
                if [ -w "${dev}/driver_override" ]; then
                    printf '\n' > "${dev}/driver_override" 2>/dev/null || true
                fi
                prev="$(cat "${state_dir}/${bdf}" 2>/dev/null || true)"
                if [ -n "${prev}" ] && [ "${prev}" != "none" ] && [[ "${prev}" =~ ^[A-Za-z0-9][A-Za-z0-9_-]*$ ]] && command -v modprobe >/dev/null 2>&1; then
                    modprobe "${prev}" 2>/dev/null || true
                fi
                if [ -w "${sys_root}/bus/pci/drivers_probe" ]; then
                    printf '%s\n' "${bdf}" > "${sys_root}/bus/pci/drivers_probe" 2>/dev/null || true
                fi
                rm -f "${state_dir}/${bdf}" 2>/dev/null || true
            fi
        done
    fi

    rm -rf "${state_dir}" 2>/dev/null || true
}

# Resolve the VFIO bind helper before run_manifest_uninstall removes installed files.
VFIO_BIND_HELPER="$(resolve_vfio_bind_helper || true)"

# 1. Stop/disable systemd user services first (so Restart=on-failure does not
#    respawn the daemon), then stop any remaining processes and clean IPC/SHM.
stop_and_remove_user_services
stop_running_daemons

# 2. Manifest-driven uninstall via Makefile
run_manifest_uninstall

# 3. Clean up system and legacy leftovers (only when not package-managed)
remove_unowned \
    "${PREFIX}/lib/everlive/tools/everlive/.venv" \
    /usr/lib/udev/rules.d/70-everlive.rules \
    /usr/lib/udev/rules.d/70-everlive-vfio.rules \
    /usr/lib/udev/rules.d/70-everlive-gc553.rules \
    /usr/lib/udev/rules.d/99-gc570d-vfio.rules \
    /usr/lib/udev/rules.d/99-hwsuhd-vfio.rules \
    /usr/lib/modules-load.d/everlive-vfio.conf \
    /usr/lib/modprobe.d/everlive-v4l2loopback.conf \
    /usr/lib/modprobe.d/blacklist-everlive-legacy.conf \
    /usr/lib/systemd/user/everlive.service \
    /usr/lib/systemd/user/opengc570d-userd.service \
    /usr/lib/systemd/user/everlive.service.d/10-memlock.conf \
    /usr/lib/systemd/user/opengc570d-userd.service.d/10-memlock.conf \
    /usr/lib/systemd/system-sleep/everlive-sleep.sh \
    /usr/lib/systemd/system-sleep/gc570d-sleep.sh \
    /usr/local/lib/systemd/user/everlive.service \
    /usr/local/lib/systemd/user/opengc570d-userd.service \
    /usr/share/pipewire/pipewire.conf.d/50-everlive-capture.conf \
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

rmdir /usr/lib/systemd/user/everlive.service.d \
      /usr/lib/systemd/user/opengc570d-userd.service.d \
      /etc/systemd/user/everlive.service.d \
      /etc/systemd/user/opengc570d-userd.service.d \
      "${PREFIX}/lib/everlive/tools/everlive" \
      "${PREFIX}/lib/everlive/tools" \
      "${PREFIX}/lib/everlive" 2>/dev/null || true

run_systemctl_user daemon-reload
run_systemctl_user reset-failed everlive.service opengc570d-userd.service everlive-userd.service

# 4. Remove legacy kernel driver and DKMS leftovers (if present), unbind
#    userspace VFIO from capture cards, and reload udev rules.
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
unbind_vfio_cards "${VFIO_BIND_HELPER}"
udevadm trigger --subsystem-match=misc --sysname-match=vfio 2>/dev/null || true
udevadm trigger --subsystem-match=pci --attr-match=vendor=0x1461 2>/dev/null || true
udevadm trigger --subsystem-match=pci --attr-match=vendor=0x8888 2>/dev/null || true
udevadm trigger --subsystem-match=pci --attr-match=vendor=0x1f33 2>/dev/null || true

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
        if grep -qE '^Exec=env LD_PRELOAD=.*lib(gc573|gc570d|hwsuhd)-v4l2\.so' "${desktop}" 2>/dev/null; then
            owner="$(stat -c '%u:%g' "${desktop}" 2>/dev/null || true)"
            mode="$(stat -c '%a' "${desktop}" 2>/dev/null || true)"
            sed -i -E 's|^Exec=env LD_PRELOAD=[^ ]+lib(gc573|gc570d|hwsuhd)-v4l2\.so |Exec=|' "${desktop}" || true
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
