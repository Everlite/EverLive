#!/usr/bin/env bash
# ==============================================================================
# EverLive - Installer for AVerMedia Live Gamer 4K (GC573) & DUO (GC570D)
# ==============================================================================
# Installs the 100% blob-free userspace VFIO engine, udev hardware permissions,
# cap_ipc_lock for the capture engines, and the EverLive Console Hub.
#
# No DKMS, no kernel headers, and no kernel rebuild required for EverLive itself.
# Optional (Virtual Camera only): v4l2loopback from the distribution repository.
# 100% Secure Boot and anti-cheat (EAC v2) compatible.
# ==============================================================================
set -euo pipefail

EXIT_OK=0
EXIT_FAILED=1
EXIT_USAGE=2
EXIT_REBOOT_REQUIRED=3

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
USERD_DIR="${SCRIPT_DIR}/tools/opengc573-userd"
GC570D_DIR="${SCRIPT_DIR}/tools/opengc570d-userd"
HWS_DIR="${SCRIPT_DIR}/tools/openhws-userd"
VIEWER_DIR="${SCRIPT_DIR}/tools/everlive"

PREFIX="${PREFIX:-/usr/local}"
DESTDIR="${DESTDIR:-}"
DRY_RUN=0
NON_INTERACTIVE=0
NO_DEPS=0
LOG_LEVEL=1 # 0=quiet, 1=normal, 2=verbose

WANT_LOOPBACK=1
WANT_LSFG="ask"
WANT_PRELOAD="ask"
WANT_HWS=0

APP_LIBDIR="${PREFIX}/lib/everlive"
APP_BINDIR="${PREFIX}/bin"
APP_VIEWER_DIR="${APP_LIBDIR}/tools/everlive"
LIBEXECDIR="${PREFIX}/libexec"

if [ -t 1 ] && [ -z "${NO_COLOR:-}" ]; then
    GREEN='\033[0;32m'
    BLUE='\033[0;34m'
    YELLOW='\033[1;33m'
    RED='\033[0;31m'
    NC='\033[0m'
else
    GREEN=''
    BLUE=''
    YELLOW=''
    RED=''
    NC=''
fi

declare -a CLEANUP_PATHS=()

register_cleanup() {
    local path="${1:-}"
    [ -n "${path}" ] || return 0
    CLEANUP_PATHS+=("${path}")
}

cleanup() {
    local rc=$?
    local path
    if [ "${#CLEANUP_PATHS[@]}" -gt 0 ]; then
        for path in "${CLEANUP_PATHS[@]}"; do
            if [ -e "${path}" ] || [ -L "${path}" ]; then
                rm -rf -- "${path}" 2>/dev/null || true
            fi
        done
    fi
    exit "${rc}"
}

trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

log_info() {
    if [ "${LOG_LEVEL}" -ge 1 ]; then
        printf '%b\n' "[everlive] $*"
    fi
}

log_ok() {
    if [ "${LOG_LEVEL}" -ge 1 ]; then
        printf '%b\n' "${GREEN}[everlive] $*${NC}"
    fi
}

log_step() {
    if [ "${LOG_LEVEL}" -ge 1 ]; then
        printf '%b\n' "${BLUE}[everlive] $*${NC}"
    fi
}

log_warn() {
    printf '%b\n' "${YELLOW}[everlive] WARN: $*${NC}" >&2
}

log_err() {
    printf '%b\n' "${RED}[everlive] ERROR: $*${NC}" >&2
}

log_debug() {
    if [ "${LOG_LEVEL}" -ge 2 ]; then
        printf '%b\n' "[everlive] DEBUG: $*"
    fi
}

log_dry() {
    printf '%b\n' "${BLUE}[everlive] DRY-RUN:${NC} $*"
}

EVERLIVE_VERSION="unknown"
if [ -r "${SCRIPT_DIR}/VERSION" ]; then
    EVERLIVE_VERSION="$(tr -d '[:space:]' < "${SCRIPT_DIR}/VERSION")"
fi

usage() {
    cat <<EOF
Usage: sudo ./install.sh [OPTIONS]

Options:
  --dry-run, -n
      Run preflight checks and list every path and action that would be touched
      without modifying the system or building binaries.

  --non-interactive
      Never prompt; use non-interactive defaults (skip optional lsfg-vk and
      LD_PRELOAD launchers unless explicitly enabled).

  --quiet, -q
      Suppress informational output (errors and warnings are still shown).

  --verbose, -v
      Print detailed diagnostic output during preflight and installation.

  --no-deps
      Skip distribution package installation and Python venv setup (assumes
      build and runtime dependencies are already installed).

  --prefix=<dir>, --prefix <dir>
      Install prefix (default: /usr/local; e.g. --prefix=/usr). Respects
      DESTDIR for staged installs.

  --with-hws
      Build and install the optional HWS UHD (ACASIS VS2583 / AVMatrix
      VC12-4K) userspace VFIO engine and its udev rules.

  --with-preload, --preload-apps
      Create reversible "(EverLive Camera)" application-menu launchers for
      Discord, OBS, Chrome, Chromium, Brave, Firefox, and Zoom.

  --no-preload, --skip-preload
      Skip LD_PRELOAD app launchers without prompting.

  --no-lsfg, --no-framegen, --skip-framegen
      Skip installing the optional lsfg-vk 2.0 Vulkan layer without prompting.

  --with-lsfg, --with-framegen
      Install the optional lsfg-vk 2.0 Vulkan layer for 2x Console Frame
      Generation (60->120 / 30->60 FPS) without prompting.

  --no-loopback, --skip-loopback
      Do not install or configure v4l2loopback. The optional Virtual Camera
      (/dev/video10 and /dev/video11) stays disabled and no DKMS module is added.

  --with-loopback
      Install and configure the optional v4l2loopback virtual camera (default).

  -h, --help
      Show this help and exit.

Exit codes:
  0  Installation (or dry-run) completed successfully
  1  Installation failed
  2  Invalid CLI usage or arguments
  3  Installation succeeded, but a reboot or logout/login is required
EOF
}

parse_args() {
    while [ $# -gt 0 ]; do
        local arg="$1"
        case "${arg}" in
            --dry-run|-n)
                DRY_RUN=1
                ;;
            --non-interactive)
                NON_INTERACTIVE=1
                ;;
            --quiet|-q)
                LOG_LEVEL=0
                ;;
            --verbose|-v)
                LOG_LEVEL=2
                ;;
            --no-deps)
                NO_DEPS=1
                ;;
            --prefix=*)
                PREFIX="${arg#--prefix=}"
                ;;
            --prefix)
                shift
                if [ $# -eq 0 ]; then
                    log_err "--prefix requires a directory argument"
                    exit "${EXIT_USAGE}"
                fi
                PREFIX="$1"
                ;;
            --with-hws)
                WANT_HWS=1
                ;;
            --with-preload|--preload-apps)
                WANT_PRELOAD=1
                ;;
            --no-preload|--skip-preload)
                WANT_PRELOAD=0
                ;;
            --no-lsfg|--no-framegen|--skip-framegen)
                WANT_LSFG=0
                ;;
            --with-lsfg|--with-framegen)
                WANT_LSFG=1
                ;;
            --no-loopback|--skip-loopback)
                WANT_LOOPBACK=0
                ;;
            --with-loopback)
                WANT_LOOPBACK=1
                ;;
            -h|--help)
                usage
                exit "${EXIT_OK}"
                ;;
            *)
                log_err "Unknown option: ${arg}"
                usage >&2
                exit "${EXIT_USAGE}"
                ;;
        esac
        shift
    done

    if [ -z "${PREFIX}" ] || [[ "${PREFIX}" != /* ]]; then
        log_err "--prefix must be an absolute path (got: '${PREFIX}')"
        usage >&2
        exit "${EXIT_USAGE}"
    fi
    if [ "${PREFIX}" != "/" ]; then
        PREFIX="${PREFIX%/}"
    fi

    if [ "${NON_INTERACTIVE}" -eq 1 ] || [ "${DRY_RUN}" -eq 1 ]; then
        [ "${WANT_LSFG}" = "ask" ] && WANT_LSFG=0
        [ "${WANT_PRELOAD}" = "ask" ] && WANT_PRELOAD=0
    fi

    APP_LIBDIR="${PREFIX}/lib/everlive"
    APP_BINDIR="${PREFIX}/bin"
    APP_VIEWER_DIR="${APP_LIBDIR}/tools/everlive"
    LIBEXECDIR="${PREFIX}/libexec"
}

# Parse CLI flags before privilege escalation so --help and --dry-run do not require sudo.
parse_args "$@"

# 1. Privilege check / sudo re-exec (skipped for staged DESTDIR or --dry-run)
if [ -z "${DESTDIR}" ] && [ "${DRY_RUN}" -eq 0 ] && [ "${EUID}" -ne 0 ]; then
    log_warn "Root privileges are required for system and hardware permission setup."
    log_info "Re-launching with sudo..."
    if ! command -v sudo >/dev/null 2>&1; then
        log_err "sudo is not installed. Please run this installer as root."
        exit "${EXIT_FAILED}"
    fi
    exec sudo env \
        "EVERLIVE_TARGET_USER=${USER:-$(id -un)}" \
        "EVERLIVE_TARGET_HOME=${HOME:-}" \
        bash -- "$0" "$@"
fi

# Resolve the target non-root user safely without failing on containers or unset env vars.
CURRENT_USER="$(id -un)"
TARGET_USER="${EVERLIVE_TARGET_USER:-${SUDO_USER:-$(logname 2>/dev/null || true)}}"
if [ -z "${TARGET_USER}" ] || { [ "${TARGET_USER}" = "root" ] && \
        [ -z "${EVERLIVE_TARGET_USER:-}" ] && [ -z "${SUDO_USER:-}" ]; }; then
    CHECKOUT_OWNER="$(stat -c '%U' "${SCRIPT_DIR}" 2>/dev/null || true)"
    if [ -n "${CHECKOUT_OWNER}" ] && [ "${CHECKOUT_OWNER}" != "root" ] && \
            [ "${CHECKOUT_OWNER}" != "UNKNOWN" ] && \
            id -u "${CHECKOUT_OWNER}" >/dev/null 2>&1; then
        TARGET_USER="${CHECKOUT_OWNER}"
    fi
fi
[ -n "${TARGET_USER}" ] || TARGET_USER="${CURRENT_USER}"
if ! id -u "${TARGET_USER}" >/dev/null 2>&1; then
    TARGET_USER="${CURRENT_USER}"
fi

TARGET_HOME="${EVERLIVE_TARGET_HOME:-}"
if [ -z "${TARGET_HOME}" ]; then
    TARGET_HOME="$(getent passwd "${TARGET_USER}" 2>/dev/null | cut -d: -f6 || true)"
fi
[ -n "${TARGET_HOME}" ] || TARGET_HOME="${HOME:-/root}"

run_as_target() {
    if [ "${TARGET_USER}" = "${CURRENT_USER}" ]; then
        env "HOME=${TARGET_HOME}" "$@"
    elif command -v sudo >/dev/null 2>&1; then
        sudo -u "${TARGET_USER}" -- env "HOME=${TARGET_HOME}" "$@"
    elif command -v runuser >/dev/null 2>&1; then
        runuser -u "${TARGET_USER}" -- env "HOME=${TARGET_HOME}" "$@"
    else
        log_err "Cannot switch to user '${TARGET_USER}' (neither sudo nor runuser is available)."
        return 1
    fi
}

# Read-only host inspection paths (test overrides are ignored for live privileged installs).
if [ -n "${DESTDIR}" ] || [ "${DRY_RUN}" -eq 1 ] || [ "${EUID}" -ne 0 ]; then
    OS_RELEASE_FILE="${EVERLIVE_OS_RELEASE:-/etc/os-release}"
    SYS_ROOT="${EVERLIVE_SYS_ROOT:-/sys}"
    DEV_ROOT="${EVERLIVE_DEV_ROOT:-/dev}"
    UDEV_CONTROL="${EVERLIVE_UDEV_CONTROL:-/run/udev/control}"
    ETC_ROOT="${EVERLIVE_ETC_ROOT:-/etc}"
else
    OS_RELEASE_FILE="/etc/os-release"
    SYS_ROOT="/sys"
    DEV_ROOT="/dev"
    UDEV_CONTROL="/run/udev/control"
    ETC_ROOT="/etc"
fi

USER_APPS_DIR="${TARGET_HOME}/.local/share/applications"
USER_ICONS_BASE="${TARGET_HOME}/.local/share/icons/hicolor"
SYSTEM_DESKTOP="${PREFIX}/share/applications/everlive.desktop"

LEGACY_CLEANUP_PATHS=(
    "${ETC_ROOT}/modules-load.d/everlive.conf"
    "${ETC_ROOT}/modules-load.d/everlive-vfio.conf"
    "${ETC_ROOT}/modules-load.d/everlive-v4l2loopback.conf"
    "${ETC_ROOT}/modprobe.d/everlive-vfio.conf"
    "/usr/lib/modprobe.d/everlive-vfio.conf"
    "${ETC_ROOT}/modprobe.d/blacklist-everlive-legacy.conf"
    "${ETC_ROOT}/pipewire/pipewire.conf.d/50-everlive-capture.conf"
    "${ETC_ROOT}/udev/rules.d/70-everlive.rules"
    "${ETC_ROOT}/udev/rules.d/70-everlive-vfio.rules"
    "${ETC_ROOT}/udev/rules.d/99-gc570d-vfio.rules"
    "${ETC_ROOT}/udev/rules.d/99-hwsuhd-vfio.rules"
    "${APP_BINDIR}/vfio_pci_bind.sh"
    "${APP_BINDIR}/gc570d-vfio-bind.sh"
)

USER_SHADOW_DESKTOP_PATHS=(
    "${USER_APPS_DIR}/everlive.desktop"
    "${USER_APPS_DIR}/everlive-experimental.desktop"
    "${USER_APPS_DIR}/everlive-intern.desktop"
)

log_step "==================================================================="
log_step "  EverLive (${EVERLIVE_VERSION}) - Userspace VFIO Installer"
log_step "==================================================================="
log_info "Target user  : ${TARGET_USER}"
log_info "Target home  : ${TARGET_HOME}"
log_info "Install prefix: ${PREFIX}${DESTDIR:+ (DESTDIR=${DESTDIR})}"
log_info "Kernel       : $(uname -r)"

# ------------------------------------------------------------------------------
# 2. Preflight detection & reporting
# ------------------------------------------------------------------------------
DETECTED_DISTRO="unknown"
DETECTED_DISTRO_ID="unknown"
DETECTED_PKG_MGR="none"
DETECTED_SECURE_BOOT="unknown"
DETECTED_IOMMU="disabled or unavailable"
DETECTED_IOMMU_GROUPS=0
DETECTED_GROUPS_STATUS="unknown"
declare -a MISSING_GROUPS=()
declare -a STALE_ITEMS=()
declare -a CONFLICTING_VIDEO_NODES=()
declare -a EXISTING_VIDEO_NODES=()
declare -a DETECTED_PCIE_CARDS=()

_strip_os_release_value() {
    local val="$1"
    if [[ "${val}" == \"*\" ]] && [ "${#val}" -ge 2 ]; then
        val="${val:1:${#val}-2}"
    elif [[ "${val}" == \'*\' ]] && [ "${#val}" -ge 2 ]; then
        val="${val:1:${#val}-2}"
    fi
    printf '%s' "${val}"
}

detect_distro() {
    local line key val pretty="" name="" id_val=""
    if [ -r "${OS_RELEASE_FILE}" ]; then
        while IFS= read -r line || [ -n "${line}" ]; do
            case "${line}" in
                ''|'#'*) continue ;;
                *=*)
                    key="${line%%=*}"
                    val="${line#*=}"
                    case "${key}" in
                        PRETTY_NAME) pretty="$(_strip_os_release_value "${val}")" ;;
                        NAME)        name="$(_strip_os_release_value "${val}")" ;;
                        ID)          id_val="$(_strip_os_release_value "${val}")" ;;
                    esac
                    ;;
            esac
        done < "${OS_RELEASE_FILE}"
    fi
    DETECTED_DISTRO="${pretty:-${name:-unknown}}"
    DETECTED_DISTRO_ID="${id_val:-unknown}"
}

detect_pkg_mgr() {
    if command -v pacman >/dev/null 2>&1; then
        DETECTED_PKG_MGR="pacman"
    elif command -v apt-get >/dev/null 2>&1; then
        DETECTED_PKG_MGR="apt"
    elif command -v dnf >/dev/null 2>&1; then
        DETECTED_PKG_MGR="dnf"
    else
        DETECTED_PKG_MGR="none"
    fi
}

detect_secure_boot() {
    local efivar="" sb_byte="" mok_out=""
    for efivar in "${SYS_ROOT}"/firmware/efi/efivars/SecureBoot-*; do
        if [ -r "${efivar}" ]; then
            sb_byte="$(od -An -tx1 -j4 -N1 "${efivar}" 2>/dev/null | tr -d '[:space:]' || true)"
            case "${sb_byte}" in
                01) DETECTED_SECURE_BOOT="enabled"; return 0 ;;
                00) DETECTED_SECURE_BOOT="disabled"; return 0 ;;
            esac
        fi
    done
    if command -v mokutil >/dev/null 2>&1; then
        mok_out="$(mokutil --sb-state 2>/dev/null || true)"
        case "${mok_out}" in
            *SecureBoot\ enabled*)  DETECTED_SECURE_BOOT="enabled"; return 0 ;;
            *SecureBoot\ disabled*) DETECTED_SECURE_BOOT="disabled"; return 0 ;;
        esac
    fi
    if [ -d "${SYS_ROOT}/firmware/efi" ]; then
        DETECTED_SECURE_BOOT="unknown (EFI present)"
    else
        DETECTED_SECURE_BOOT="disabled (legacy BIOS or container)"
    fi
}

detect_iommu() {
    local group_dir="${SYS_ROOT}/kernel/iommu_groups"
    local count=0
    local entry
    if [ -d "${group_dir}" ]; then
        for entry in "${group_dir}"/*; do
            [ -e "${entry}" ] || continue
            count=$((count + 1))
        done
    fi
    DETECTED_IOMMU_GROUPS="${count}"
    if [ "${count}" -gt 0 ]; then
        DETECTED_IOMMU="enabled (${count} groups)"
    else
        DETECTED_IOMMU="disabled or unavailable"
    fi
}

detect_user_groups() {
    MISSING_GROUPS=()
    if [ "${TARGET_USER}" = "root" ]; then
        DETECTED_GROUPS_STATUS="root (privileged)"
        return 0
    fi
    local user_groups
    user_groups=" $(id -nG "${TARGET_USER}" 2>/dev/null || true) "
    local grp
    for grp in video audio; do
        if [[ "${user_groups}" != *" ${grp} "* ]]; then
            MISSING_GROUPS+=("${grp}")
        fi
    done
    if [ "${#MISSING_GROUPS[@]}" -eq 0 ]; then
        DETECTED_GROUPS_STATUS="video, audio (ok)"
    else
        DETECTED_GROUPS_STATUS="missing: ${MISSING_GROUPS[*]}"
    fi
}

detect_stale_install() {
    STALE_ITEMS=()
    local p other_prefix other_ver current_ver
    for p in "${LEGACY_CLEANUP_PATHS[@]}" "${USER_SHADOW_DESKTOP_PATHS[@]}"; do
        if [ -e "${p}" ] || [ -L "${p}" ]; then
            STALE_ITEMS+=("${p}")
        fi
    done
    if [ -d "${SYS_ROOT}/module/open_gc573" ]; then
        STALE_ITEMS+=("kernel module: open_gc573")
    fi
    for p in /usr/src/everlive-*; do
        if [ -e "${p}" ]; then
            STALE_ITEMS+=("${p}")
        fi
    done
    if [ "${PREFIX}" = "/usr/local" ]; then
        other_prefix="/usr"
    else
        other_prefix="/usr/local"
    fi
    if [ -e "${other_prefix}/bin/everlive" ]; then
        STALE_ITEMS+=("other prefix install: ${other_prefix}/bin/everlive")
    fi
    if [ -r "${DESTDIR}${APP_LIBDIR}/VERSION" ]; then
        other_ver="$(tr -d '[:space:]' < "${DESTDIR}${APP_LIBDIR}/VERSION")"
        current_ver="${EVERLIVE_VERSION}"
        if [ -n "${other_ver}" ] && [ "${other_ver}" != "${current_ver}" ]; then
            STALE_ITEMS+=("existing version ${other_ver} at ${APP_LIBDIR}")
        fi
    fi
}

detect_conflicting_video_nodes() {
    CONFLICTING_VIDEO_NODES=()
    EXISTING_VIDEO_NODES=()
    local nr node sys_node label conf mod_line
    for nr in 10 11; do
        node="${DEV_ROOT}/video${nr}"
        sys_node="${SYS_ROOT}/class/video4linux/video${nr}"
        if [ -e "${node}" ] || [ -d "${sys_node}" ]; then
            label=""
            if [ -r "${sys_node}/name" ]; then
                label="$(tr -d '\r\n' < "${sys_node}/name")"
            fi
            if [[ "${label}" == EverLive\ Capture* ]]; then
                EXISTING_VIDEO_NODES+=("/dev/video${nr} (${label})")
            else
                CONFLICTING_VIDEO_NODES+=("/dev/video${nr} (owner: ${label:-unknown})")
            fi
        fi
    done
    if [ -d "${ETC_ROOT}/modprobe.d" ]; then
        for conf in "${ETC_ROOT}"/modprobe.d/*.conf; do
            [ -r "${conf}" ] || continue
            [ "${conf##*/}" = "everlive-v4l2loopback.conf" ] && continue
            while IFS= read -r mod_line || [ -n "${mod_line}" ]; do
                case "${mod_line}" in
                    ''|'#'*) continue ;;
                    *v4l2loopback*video_nr*)
                        if printf '%s\n' "${mod_line}" | grep -qE 'video_nr=[^[:space:]]*\b(10|11)\b'; then
                            CONFLICTING_VIDEO_NODES+=("${conf} (v4l2loopback video_nr conflict)")
                        fi
                        ;;
                esac
            done < "${conf}"
        done
    fi
}

detect_pcie_capture_cards() {
    DETECTED_PCIE_CARDS=()
    local pci_dir="${SYS_ROOT}/bus/pci/devices"
    local dev vendor device subsys
    [ -d "${pci_dir}" ] || return 0
    for dev in "${pci_dir}"/*; do
        [ -d "${dev}" ] || continue
        vendor="$(tr -d '[:space:]' < "${dev}/vendor" 2>/dev/null || true)"
        device="$(tr -d '[:space:]' < "${dev}/device" 2>/dev/null || true)"
        subsys="$(tr -d '[:space:]' < "${dev}/subsystem_device" 2>/dev/null || true)"
        if [ "${vendor}" = "0x1461" ] && { [ "${device}" = "0x0054" ] || [ "${device}" = "0x0055" ]; }; then
            DETECTED_PCIE_CARDS+=("${dev##*/}")
        elif [ "${WANT_HWS}" -eq 1 ] && [ "${subsys}" = "0x0007" ] && \
             { { [ "${vendor}" = "0x8888" ] && { [ "${device}" = "0x8581" ] || [ "${device}" = "0x85a1" ] || [ "${device}" = "0x8591" ]; }; } || \
               { [ "${vendor}" = "0x1f33" ] && [ "${device}" = "0x8581" ]; }; }; then
            DETECTED_PCIE_CARDS+=("${dev##*/}")
        fi
    done
}

detect_host_environment() {
    detect_distro
    detect_pkg_mgr
    detect_secure_boot
    detect_iommu
    detect_user_groups
    detect_stale_install
    detect_conflicting_video_nodes
    detect_pcie_capture_cards
}

report_preflight() {
    log_step "Preflight host checks:"
    log_info "  Distro          : ${DETECTED_DISTRO} (${DETECTED_DISTRO_ID})"
    log_info "  Package manager : ${DETECTED_PKG_MGR}"
    log_info "  Secure Boot     : ${DETECTED_SECURE_BOOT}"
    log_info "  IOMMU           : ${DETECTED_IOMMU}"
    log_info "  User groups     : ${DETECTED_GROUPS_STATUS}"
    if [ "${#STALE_ITEMS[@]}" -eq 0 ]; then
        log_info "  Stale install   : none"
    else
        log_info "  Stale install   : ${#STALE_ITEMS[@]} item(s) detected"
        if [ "${LOG_LEVEL}" -ge 2 ]; then
            local item
            for item in "${STALE_ITEMS[@]}"; do
                log_debug "  stale: ${item}"
            done
        fi
    fi
    if [ "${#CONFLICTING_VIDEO_NODES[@]}" -gt 0 ]; then
        log_info "  Video nodes     : conflict detected (${CONFLICTING_VIDEO_NODES[*]})"
        log_warn "Conflicting /dev/videoNN detected: ${CONFLICTING_VIDEO_NODES[*]}. Virtual camera (/dev/video10, /dev/video11) may conflict."
    elif [ "${#EXISTING_VIDEO_NODES[@]}" -gt 0 ]; then
        log_info "  Video nodes     : ${EXISTING_VIDEO_NODES[*]}"
    else
        log_info "  Video nodes     : no conflicting /dev/video10 or /dev/video11"
    fi

    if [ "${DETECTED_SECURE_BOOT}" = "enabled" ] && [ "${WANT_LOOPBACK}" -eq 1 ]; then
        log_warn "Secure Boot is enabled: v4l2loopback DKMS modules require MOK signing (EverLive's VFIO engine itself needs no kernel module)."
    fi
    if [ "${DETECTED_IOMMU_GROUPS}" -eq 0 ] && [ -z "${DESTDIR}" ]; then
        log_warn "IOMMU appears disabled or unavailable. PCIe VFIO capture requires VT-d/AMD-Vi and iommu=pt (see docs/INSTALL.md)."
    fi
    log_debug "Detected PCIe capture cards: ${DETECTED_PCIE_CARDS[*]:-none}"
}

detect_host_environment
report_preflight

# ------------------------------------------------------------------------------
# 3. Interactive prompts (TTY only, skipped for --non-interactive / --dry-run)
# ------------------------------------------------------------------------------
ask_virtual_camera() {
    if [ "${WANT_LOOPBACK}" -ne 1 ] || [ "${NON_INTERACTIVE}" -eq 1 ] || [ "${DRY_RUN}" -eq 1 ] || [ ! -t 0 ]; then
        return 0
    fi
    local answer=""
    read -r -p "[everlive] Install optional Virtual Camera (/dev/video10 for OBS) via distribution v4l2loopback? [Y/n] " answer || true
    case "${answer:-y}" in
        [nN]*) WANT_LOOPBACK=0 ;;
    esac
}

ask_lsfg() {
    if [ "${WANT_LSFG}" != "ask" ]; then
        return 0
    fi
    if [ "${NON_INTERACTIVE}" -eq 1 ] || [ "${DRY_RUN}" -eq 1 ] || [ ! -t 0 ]; then
        WANT_LSFG=0
        return 0
    fi
    local answer=""
    read -r -p "[everlive] Install optional 2x Frame Generation layer (lsfg-vk 2.0 for 60->120 / 30->60 FPS)? [y/N] " answer || true
    case "${answer:-n}" in
        [yY]*) WANT_LSFG=1 ;;
        *)     WANT_LSFG=0 ;;
    esac
}

ask_preload() {
    if [ "${WANT_PRELOAD}" != "ask" ]; then
        return 0
    fi
    if [ "${NON_INTERACTIVE}" -eq 1 ] || [ "${DRY_RUN}" -eq 1 ] || [ ! -t 0 ]; then
        WANT_PRELOAD=0
        return 0
    fi
    local answer=""
    read -r -p "[everlive] Create LD_PRELOAD camera launchers for Discord, OBS, and browsers? [y/N] " answer || true
    case "${answer:-n}" in
        [yY]*) WANT_PRELOAD=1 ;;
        *)     WANT_PRELOAD=0 ;;
    esac
}

ask_virtual_camera
if [ "${WANT_LOOPBACK}" -eq 0 ]; then
    log_ok "Virtual Camera installation skipped. EverLive remains 100% module-free."
fi

ask_lsfg
if [ "${WANT_LSFG}" -eq 0 ]; then
    log_ok "Optional lsfg-vk Frame Generation skipped."
fi

ask_preload
if [ "${WANT_PRELOAD}" -eq 0 ]; then
    log_ok "LD_PRELOAD app launchers skipped."
fi

# ------------------------------------------------------------------------------
# 4. Dependency & optional component helpers
# ------------------------------------------------------------------------------
has_lsfg_vk_layer() {
    [ -f "/usr/share/vulkan/implicit_layer.d/VkLayer_LSFGVK_frame_generation.json" ] ||
    [ -f "/etc/vulkan/implicit_layer.d/VkLayer_LSFGVK_frame_generation.json" ] ||
    [ -f "${TARGET_HOME}/.local/share/vulkan/implicit_layer.d/VkLayer_LSFGVK_frame_generation.json" ]
}

check_steam_lsfg_dll() {
    LSFG_STEAM_STATUS="missing"
    LSFG_STEAM_DLL_PATH=""

    local -a roots=(
        "${TARGET_HOME}/.local/share/Steam"
        "${TARGET_HOME}/.steam/steam"
    )
    local -a libs=()
    local root vdf line lib game_dir

    for root in "${roots[@]}"; do
        [ -d "${root}" ] && libs+=("${root}")
        vdf="${root}/steamapps/libraryfolders.vdf"
        if [ -r "${vdf}" ]; then
            while IFS= read -r line; do
                lib="$(printf '%s\n' "${line}" | sed -n 's/.*"path"[[:space:]]*"\([^"]*\)".*/\1/p' | sed 's/\\\\/\//g')"
                [ -n "${lib}" ] && libs+=("${lib}")
            done < "${vdf}"
        fi
    done

    for lib in "${libs[@]+"${libs[@]}"}"; do
        game_dir="${lib}/steamapps/common/Lossless Scaling"
        if [ -r "${game_dir}/lsfg-vk.dll" ]; then
            LSFG_STEAM_STATUS="ready"
            LSFG_STEAM_DLL_PATH="${game_dir}/lsfg-vk.dll"
            return 0
        fi
        if [ -r "${game_dir}/Lossless.dll" ]; then
            LSFG_STEAM_STATUS="wrong_branch"
        fi
    done
    return 0
}

# Pinned optional lsfg-vk release (always update version + SHA-256 together; see docs/INSTALL.md)
LSFG_VK_VERSION="2.0.0"
LSFG_VK_ARCHIVE="lsfg-vk-${LSFG_VK_VERSION}.tar.xz"
LSFG_VK_URL="https://builds.lsfg-vk.dev/${LSFG_VK_ARCHIVE}"
LSFG_VK_SHA256="08bdbdf373a111022df87dac7aa87e3b564bb841f961552e3ca85fea12b5aa74"

_install_pinned_lsfg_vk() {
    local archive_url="${LSFG_VK_URL}"
    local expected_sha="${LSFG_VK_SHA256}"
    local archive_name="${LSFG_VK_ARCHIVE}"
    local tmp_dir=""
    local tmp_tar=""
    local tar_list=""

    if ! [[ "${expected_sha}" =~ ^[a-fA-F0-9]{64}$ ]]; then
        echo -e "${RED}[everlive] ERROR: Invalid pinned SHA-256 checksum for ${archive_name} — skipping lsfg-vk.${NC}" >&2
        return 1
    fi

    if ! command -v sha256sum >/dev/null 2>&1; then
        echo -e "${YELLOW}[everlive] WARN: sha256sum unavailable — skipping unverified download of ${archive_name}.${NC}" >&2
        return 1
    fi

    tmp_dir="$(mktemp -d)"
    chmod 700 "${tmp_dir}"
    if declare -F register_cleanup >/dev/null 2>&1; then
        register_cleanup "${tmp_dir}"
    fi
    trap 'rm -rf -- "${tmp_dir}"' RETURN
    tmp_tar="${tmp_dir}/${archive_name}"

    echo -e "[everlive] Downloading pinned lsfg-vk package (${archive_name})..."
    if ! curl --proto '=https' --tlsv1.2 --fail --location --silent --show-error \
            --max-time 60 "${archive_url}" -o "${tmp_tar}"; then
        echo -e "${YELLOW}[everlive] WARN: Download of ${archive_name} failed — skipping lsfg-vk.${NC}" >&2
        return 1
    fi

    if ! printf '%s  %s\n' "${expected_sha}" "${tmp_tar}" | sha256sum -c - >/dev/null 2>&1; then
        echo -e "${RED}[everlive] ERROR: SHA-256 verification failed for ${archive_name} — skipping lsfg-vk.${NC}" >&2
        return 1
    fi

    if ! tar_list="$(tar -tJf "${tmp_tar}" 2>/dev/null)" || [ -z "${tar_list}" ] ||
       printf '%s\n' "${tar_list}" | grep -qE '(^/|(^|/)\.\.(/|$))'; then
        echo -e "${RED}[everlive] ERROR: ${archive_name} contains invalid archive paths — skipping lsfg-vk.${NC}" >&2
        return 1
    fi

    if [ "${TARGET_USER}" != "root" ]; then
        chown -R "${TARGET_USER}" "${tmp_dir}"
        sudo -u "${TARGET_USER}" -- mkdir -p "${TARGET_HOME}/.local"
        sudo -u "${TARGET_USER}" -- tar --no-same-owner --no-same-permissions -xJf "${tmp_tar}" -C "${TARGET_HOME}/.local"
    else
        mkdir -p "${TARGET_HOME}/.local"
        tar --no-same-owner --no-same-permissions -xJf "${tmp_tar}" -C "${TARGET_HOME}/.local"
    fi
}

ensure_v4l2loopback() {
    log_step "Checking Virtual Camera module (v4l2loopback)..."

    if modinfo v4l2loopback >/dev/null 2>&1; then
        log_ok "v4l2loopback is already available."
        return 0
    fi

    if command -v pacman >/dev/null 2>&1; then
        if pacman -Si v4l2loopback-dkms >/dev/null 2>&1; then
            local -a V4L2_PKGS=(v4l2loopback-dkms)
            local kernel_pkg
            for kernel_pkg in linux linux-lts linux-zen linux-hardened; do
                if pacman -Q "${kernel_pkg}" >/dev/null 2>&1 &&
                   ! pacman -Q "${kernel_pkg}-headers" >/dev/null 2>&1 &&
                   pacman -Si "${kernel_pkg}-headers" >/dev/null 2>&1; then
                    V4L2_PKGS+=("${kernel_pkg}-headers")
                fi
            done
            pacman -S --needed --noconfirm "${V4L2_PKGS[@]}" || true
        elif [ "${TARGET_USER}" != "root" ] && command -v yay >/dev/null 2>&1; then
            run_as_target yay -S --needed --noconfirm v4l2loopback-dkms || true
        elif [ "${TARGET_USER}" != "root" ] && command -v paru >/dev/null 2>&1; then
            run_as_target paru -S --needed --noconfirm v4l2loopback-dkms || true
        fi
    elif command -v apt-get >/dev/null 2>&1; then
        local -a V4L2_PKGS=(v4l2loopback-dkms v4l2loopback-utils)
        if apt-cache show "linux-headers-$(uname -r)" >/dev/null 2>&1; then
            V4L2_PKGS+=("linux-headers-$(uname -r)")
        fi
        env DEBIAN_FRONTEND=noninteractive apt-get install -y "${V4L2_PKGS[@]}" || true
    elif command -v dnf >/dev/null 2>&1; then
        dnf install -y akmod-v4l2loopback || true
    fi

    if modinfo v4l2loopback >/dev/null 2>&1; then
        log_ok "v4l2loopback installed."
        return 0
    fi

    log_warn "Could not install v4l2loopback automatically."
    log_warn "EverLive runs without it, though Virtual Camera (/dev/video10) remains disabled."
    log_warn "  Debian/Ubuntu: sudo apt install v4l2loopback-dkms v4l2loopback-utils linux-headers-\$(uname -r)"
    log_warn "  Fedora:        sudo dnf install akmod-v4l2loopback (RPM Fusion)"
    log_warn "  Arch:          yay -S v4l2loopback-dkms"
    return 0
}

ensure_lsfg_vk() {
    log_step "Checking optional Frame Generation layer (lsfg-vk ${LSFG_VK_VERSION})..."

    if has_lsfg_vk_layer; then
        log_ok "lsfg-vk 2.0 Vulkan layer is already installed."
    else
        if command -v pacman >/dev/null 2>&1; then
            pacman -S --needed --noconfirm vulkan-icd-loader curl xz >/dev/null 2>&1 || true
        elif command -v apt-get >/dev/null 2>&1; then
            env DEBIAN_FRONTEND=noninteractive apt-get install -y libvulkan1 curl xz-utils >/dev/null 2>&1 || true
        elif command -v dnf >/dev/null 2>&1; then
            dnf install -y vulkan-loader curl xz >/dev/null 2>&1 || true
        fi

        if command -v pacman >/dev/null 2>&1; then
            if pacman -Si lsfg-vk >/dev/null 2>&1; then
                log_info "Installing lsfg-vk from distribution repository..."
                pacman -S --needed --noconfirm lsfg-vk || true
            elif [ "${TARGET_USER}" != "root" ] && command -v yay >/dev/null 2>&1; then
                log_info "Installing lsfg-vk via yay (AUR)..."
                run_as_target yay -S --needed --noconfirm lsfg-vk-bin ||
                run_as_target yay -S --needed --noconfirm lsfg-vk || true
            elif [ "${TARGET_USER}" != "root" ] && command -v paru >/dev/null 2>&1; then
                log_info "Installing lsfg-vk via paru (AUR)..."
                run_as_target paru -S --needed --noconfirm lsfg-vk-bin ||
                run_as_target paru -S --needed --noconfirm lsfg-vk || true
            fi
        fi

        if ! has_lsfg_vk_layer && command -v curl >/dev/null 2>&1 && command -v tar >/dev/null 2>&1; then
            _install_pinned_lsfg_vk || true
        fi

        if has_lsfg_vk_layer; then
            log_ok "lsfg-vk 2.0 Vulkan layer installed."
        else
            log_warn "Could not set up lsfg-vk 2.0 automatically."
            log_warn "Manual instructions: https://lsfg-vk.dev/docs/installation/"
            return 0
        fi
    fi

    check_steam_lsfg_dll
    case "${LSFG_STEAM_STATUS}" in
        ready)
            log_ok "Found Steam shader: ${LSFG_STEAM_DLL_PATH}"
            ;;
        wrong_branch)
            log_warn "Lossless Scaling found in Steam, but 'lsfg-vk.dll' is missing."
            log_warn "In Steam: Right-click 'Lossless Scaling' -> Properties -> Betas -> select 'lsfg-vk'."
            ;;
        *)
            log_info "Hint for Frame Generation: install 'Lossless Scaling' in Steam and select the 'lsfg-vk' beta branch."
            ;;
    esac
    return 0
}

collect_missing_pkgs() {
    MISSING_PKGS=()
    if command -v pacman >/dev/null 2>&1; then
        ! command -v gcc >/dev/null 2>&1 && MISSING_PKGS+=(base-devel)
        ! command -v sdl2-config >/dev/null 2>&1 && MISSING_PKGS+=(sdl2)
        ! pkg-config --exists SDL2_ttf >/dev/null 2>&1 && MISSING_PKGS+=(sdl2_ttf)
        ! pkg-config --exists libavcodec libswresample libswscale >/dev/null 2>&1 && MISSING_PKGS+=(ffmpeg)
        ! pkg-config --exists libpipewire-0.3 >/dev/null 2>&1 && MISSING_PKGS+=(pipewire)
        ! command -v setcap >/dev/null 2>&1 && MISSING_PKGS+=(libcap)
        ! command -v wpctl >/dev/null 2>&1 && MISSING_PKGS+=(wireplumber)
        ! pacman -Q xcb-util-cursor >/dev/null 2>&1 && MISSING_PKGS+=(xcb-util-cursor)
        ! run_as_target python3 -c 'import PySide6' >/dev/null 2>&1 && MISSING_PKGS+=(pyside6)
    elif command -v apt-get >/dev/null 2>&1; then
        ! command -v gcc >/dev/null 2>&1 && MISSING_PKGS+=(build-essential pkg-config)
        ! command -v sdl2-config >/dev/null 2>&1 && MISSING_PKGS+=(libsdl2-dev)
        ! pkg-config --exists SDL2_ttf >/dev/null 2>&1 && MISSING_PKGS+=(libsdl2-ttf-dev)
        ! pkg-config --exists libavcodec libswresample libswscale >/dev/null 2>&1 && MISSING_PKGS+=(libavcodec-dev libswresample-dev libswscale-dev libavutil-dev)
        ! pkg-config --exists libpipewire-0.3 >/dev/null 2>&1 && MISSING_PKGS+=(libpipewire-0.3-dev)
        ! command -v setcap >/dev/null 2>&1 && MISSING_PKGS+=(libcap2-bin)
        ! command -v wpctl >/dev/null 2>&1 && MISSING_PKGS+=(wireplumber)
        ! dpkg -s libxcb-cursor0 >/dev/null 2>&1 && MISSING_PKGS+=(libxcb-cursor0)
        ! dpkg -s python3-pip >/dev/null 2>&1 && MISSING_PKGS+=(python3-pip)
        ! dpkg -s python3-venv >/dev/null 2>&1 && MISSING_PKGS+=(python3-venv)
    elif command -v dnf >/dev/null 2>&1; then
        ! command -v gcc >/dev/null 2>&1 && MISSING_PKGS+=(gcc make pkgconf-pkg-config)
        ! command -v sdl2-config >/dev/null 2>&1 && MISSING_PKGS+=(SDL2-devel)
        ! pkg-config --exists SDL2_ttf >/dev/null 2>&1 && MISSING_PKGS+=(SDL2_ttf-devel)
        ! pkg-config --exists libavcodec libswresample libswscale >/dev/null 2>&1 && MISSING_PKGS+=(ffmpeg-devel)
        ! pkg-config --exists libpipewire-0.3 >/dev/null 2>&1 && MISSING_PKGS+=(pipewire-devel)
        ! command -v setcap >/dev/null 2>&1 && MISSING_PKGS+=(libcap)
        ! command -v wpctl >/dev/null 2>&1 && MISSING_PKGS+=(wireplumber)
        ! rpm -q xcb-util-cursor >/dev/null 2>&1 && MISSING_PKGS+=(xcb-util-cursor)
        ! run_as_target python3 -c 'import PySide6' >/dev/null 2>&1 && MISSING_PKGS+=(python3-pyside6)
    fi
    return 0
}

detect_and_install_deps() {
    log_step "[1/5] Checking software dependencies..."
    collect_missing_pkgs

    if [ "${#MISSING_PKGS[@]}" -gt 0 ]; then
        log_warn "Missing packages: ${MISSING_PKGS[*]}"
        if command -v pacman >/dev/null 2>&1; then
            pacman -S --needed --noconfirm "${MISSING_PKGS[@]}"
        elif command -v apt-get >/dev/null 2>&1; then
            env DEBIAN_FRONTEND=noninteractive apt-get update &&
            env DEBIAN_FRONTEND=noninteractive apt-get install -y "${MISSING_PKGS[@]}"
        elif command -v dnf >/dev/null 2>&1; then
            dnf install -y "${MISSING_PKGS[@]}"
        fi
    fi
    log_ok "Required libraries are present."

    if [ "${WANT_LOOPBACK}" -eq 1 ]; then
        ensure_v4l2loopback
    fi

    if [ "${WANT_LSFG}" -eq 1 ]; then
        ensure_lsfg_vk
    fi
}

# ------------------------------------------------------------------------------
# 5. Dry-run mode (--dry-run)
# ------------------------------------------------------------------------------
run_dry_run() {
    local -a make_targets=(print-install-files)
    if [ "${WANT_HWS}" -eq 1 ]; then
        make_targets+=(print-install-hws-files)
    fi

    local raw_paths
    raw_paths="$(make --no-print-directory -s -C "${SCRIPT_DIR}" "${make_targets[@]}" PREFIX="${PREFIX}")"

    local p norm
    while IFS= read -r p; do
        [ -n "${p}" ] || continue
        norm="$(printf '%s%s' "${DESTDIR}" "${p}" | sed 's|//*|/|g')"
        log_dry "[install] ${norm}"
    done < <(printf '%s\n' "${raw_paths}" | LC_ALL=C sort -u)

    if [ -z "${DESTDIR}" ]; then
        if command -v setcap >/dev/null 2>&1; then
            local -a checkout_bins=(
                "${USERD_DIR}/gc573_user_streamer"
                "${USERD_DIR}/gc573_user_probe"
                "${USERD_DIR}/gc573_user_diag"
                "${GC570D_DIR}/opengc570d-userd"
            )
            if [ "${WANT_HWS}" -eq 1 ]; then
                checkout_bins+=("${HWS_DIR}/hws_user_streamer" "${HWS_DIR}/hws_user_probe")
            fi
            for p in "${checkout_bins[@]}"; do
                log_dry "[setcap] ${p}"
            done
        fi

        for p in "${LEGACY_CLEANUP_PATHS[@]}" "${USER_SHADOW_DESKTOP_PATHS[@]}"; do
            if [ -e "${p}" ] || [ -L "${p}" ]; then
                log_dry "[remove] ${p}"
            fi
        done
        if [ "${WANT_LOOPBACK}" -eq 0 ] && [ -e "${ETC_ROOT}/modprobe.d/everlive-v4l2loopback.conf" ]; then
            log_dry "[remove] ${ETC_ROOT}/modprobe.d/everlive-v4l2loopback.conf"
        fi
        if command -v setcap >/dev/null 2>&1; then
            for p in \
                "${ETC_ROOT}/security/limits.d/99-everlive-memlock.conf" \
                "${ETC_ROOT}/security/limits.d/99-gc570d-memlock.conf" \
                "/usr/lib/systemd/user/everlive.service.d/10-memlock.conf" \
                "/usr/lib/systemd/user/opengc570d-userd.service.d/10-memlock.conf"; do
                if [ -e "${p}" ]; then
                    log_dry "[remove] ${p}"
                fi
            done
        fi

        if [ "${NO_DEPS}" -eq 0 ] && [ "${TARGET_USER}" != "root" ] &&
           ! run_as_target python3 -c 'import PySide6' >/dev/null 2>&1; then
            log_dry "[create] ${APP_VIEWER_DIR}/.venv"
            log_dry "[symlink] ${VIEWER_DIR}/.venv"
        fi

        if [ "${WANT_LSFG}" -eq 1 ] && ! has_lsfg_vk_layer; then
            log_dry "[install] ${TARGET_HOME}/.local (pinned ${LSFG_VK_ARCHIVE}, sha256=${LSFG_VK_SHA256})"
        fi

        if [ "${WANT_PRELOAD}" -eq 1 ] && command -v python3 >/dev/null 2>&1; then
            local dry_launchers
            dry_launchers="$(run_as_target env "EVERLIVE_VIEWER_DIR=${VIEWER_DIR}" python3 - <<'PY' 2>/dev/null || true
import os
import sys

sys.path.insert(0, os.environ["EVERLIVE_VIEWER_DIR"])
try:
    import app_integrations
except Exception:
    sys.exit(0)

for app in app_integrations.find_camera_apps():
    if not app.sandboxed and not app_integrations.launcher_exists(app):
        print(app_integrations.launcher_path(app))
PY
            )"
            if [ -n "${dry_launchers}" ]; then
                while IFS= read -r p; do
                    [ -n "${p}" ] || continue
                    log_dry "[create] ${p}"
                done <<< "${dry_launchers}"
            fi
        fi

        if command -v update-desktop-database >/dev/null 2>&1; then
            for p in "${USER_APPS_DIR}" "${PREFIX}/share/applications" /usr/local/share/applications /usr/share/applications; do
                [ -d "${p}" ] && log_dry "[refresh] ${p}"
            done
        fi
        if command -v gtk-update-icon-cache >/dev/null 2>&1; then
            for p in "${USER_ICONS_BASE}" "${PREFIX}/share/icons/hicolor" /usr/local/share/icons/hicolor /usr/share/icons/hicolor; do
                [ -d "${p}" ] && log_dry "[refresh] ${p}"
            done
        fi
    fi

    if [ "${NO_DEPS}" -eq 0 ]; then
        collect_missing_pkgs
        if [ "${#MISSING_PKGS[@]}" -gt 0 ]; then
            log_dry "[action] install missing packages: ${MISSING_PKGS[*]}"
        fi
    fi
    if [ -z "${DESTDIR}" ] && [ "${#MISSING_GROUPS[@]}" -gt 0 ]; then
        log_dry "[action] add ${TARGET_USER} to group(s): ${MISSING_GROUPS[*]}"
    fi
    if [ -z "${DESTDIR}" ]; then
        log_dry "[action] reload udev rules and bind detected capture cards"
        if [ "${WANT_LOOPBACK}" -eq 1 ]; then
            log_dry "[action] ensure v4l2loopback virtual camera (/dev/video10, /dev/video11)"
        fi
    fi

    log_ok "Dry-run complete. No files were modified."
    exit "${EXIT_OK}"
}

if [ "${DRY_RUN}" -eq 1 ]; then
    run_dry_run
fi

# ------------------------------------------------------------------------------
# 6. Dependency installation, build & packaging/install.mk install
# ------------------------------------------------------------------------------
if [ "${NO_DEPS}" -eq 0 ]; then
    detect_and_install_deps
else
    log_ok "--no-deps: skipping distribution package installation."
    if [ "${WANT_LSFG}" -eq 1 ]; then
        ensure_lsfg_vk
    fi
fi

log_step "[2/5] Building and installing EverLive userspace VFIO engines..."
BUILD_TARGETS=(legacy)
if [ "${WANT_HWS}" -eq 1 ]; then
    BUILD_TARGETS+=(hwsuhd)
fi

UDEV_BEFORE=""
if [ -z "${DESTDIR}" ]; then
    for f in \
        /usr/lib/udev/rules.d/70-everlive.rules \
        /usr/lib/udev/rules.d/70-everlive-gc553.rules \
        /usr/lib/udev/rules.d/70-everlive-vfio.rules \
        /usr/lib/udev/rules.d/99-gc570d-vfio.rules \
        /usr/lib/udev/rules.d/99-hwsuhd-vfio.rules; do
        if [ -f "${f}" ]; then
            UDEV_BEFORE+="${f}:$(cksum "${f}" 2>/dev/null || echo present);"
        fi
    done
fi

if [ "${TARGET_USER}" = "${CURRENT_USER}" ]; then
    make -C "${SCRIPT_DIR}" -j"$(nproc)" "${BUILD_TARGETS[@]}"
elif ! run_as_target make -C "${SCRIPT_DIR}" -j"$(nproc)" "${BUILD_TARGETS[@]}"; then
    make -C "${SCRIPT_DIR}" -j"$(nproc)" "${BUILD_TARGETS[@]}"
fi

# Single source of truth: all file installation goes through packaging/install.mk.
make -C "${SCRIPT_DIR}" install PREFIX="${PREFIX}" DESTDIR="${DESTDIR}"
if [ "${WANT_HWS}" -eq 1 ]; then
    make -C "${SCRIPT_DIR}" install-hws PREFIX="${PREFIX}" DESTDIR="${DESTDIR}"
fi

if [ "${TARGET_USER}" != "root" ]; then
    find "${SCRIPT_DIR}" -xdev -user root \
        -exec chown "${TARGET_USER}:${TARGET_USER}" {} + 2>/dev/null || true
fi

if [ -z "${DESTDIR}" ]; then
    if [ -x "${SCRIPT_DIR}/packaging/libexec/everlive-setcap" ]; then
        CHECKOUT_SETCAP_BINS=(
            "${USERD_DIR}/gc573_user_streamer"
            "${USERD_DIR}/gc573_user_probe"
            "${USERD_DIR}/gc573_user_diag"
            "${GC570D_DIR}/opengc570d-userd"
        )
        if [ "${WANT_HWS}" -eq 1 ]; then
            CHECKOUT_SETCAP_BINS+=(
                "${HWS_DIR}/hws_user_streamer"
                "${HWS_DIR}/hws_user_probe"
            )
        fi
        "${SCRIPT_DIR}/packaging/libexec/everlive-setcap" "${CHECKOUT_SETCAP_BINS[@]}" 2>/dev/null || true
    fi
fi
log_ok "Userspace VFIO engines built and installed."

# Python GUI environment (PySide6) — never run pip as root.
log_step "Checking Python GUI environment (PySide6)..."
if [ -n "${DESTDIR}" ]; then
    log_ok "Staged DESTDIR install: skipping PySide6 venv setup."
elif [ "${NO_DEPS}" -eq 1 ]; then
    log_ok "--no-deps: skipping PySide6 venv setup."
elif ! run_as_target python3 -c 'import PySide6' >/dev/null 2>&1; then
    if [ "${TARGET_USER}" = "root" ]; then
        log_warn "PySide6 is not installed and target user is root; refusing to run pip as root."
        log_warn "Install python3-pyside6 / pyside6 from your distribution repository."
    else
        log_warn "PySide6 not found system-wide. Creating venv for ${TARGET_USER}..."
        if [ -L "${APP_VIEWER_DIR}/.venv" ] && [ ! -e "${APP_VIEWER_DIR}/.venv" ]; then
            rm -f -- "${APP_VIEWER_DIR}/.venv"
        fi
        if [ ! -d "${APP_VIEWER_DIR}/.venv" ]; then
            if run_as_target python3 -m venv "${APP_VIEWER_DIR}/.venv" 2>/dev/null; then
                chown -R "${TARGET_USER}:${TARGET_USER}" "${APP_VIEWER_DIR}/.venv" 2>/dev/null || true
            else
                mkdir -p "${APP_VIEWER_DIR}/.venv"
                chown -R "${TARGET_USER}:${TARGET_USER}" "${APP_VIEWER_DIR}/.venv" 2>/dev/null || true
                run_as_target python3 -m venv "${APP_VIEWER_DIR}/.venv" || true
            fi
        fi
        if [ -x "${APP_VIEWER_DIR}/.venv/bin/pip" ]; then
            run_as_target "${APP_VIEWER_DIR}/.venv/bin/pip" install --upgrade pip PySide6 || \
                log_warn "PySide6 venv installation failed; install python3-pyside6 manually."
        fi
        if [ -L "${VIEWER_DIR}/.venv" ] && [ ! -e "${VIEWER_DIR}/.venv" ]; then
            rm -f -- "${VIEWER_DIR}/.venv"
        fi
        if [ ! -e "${VIEWER_DIR}/.venv" ] && [ -d "${APP_VIEWER_DIR}/.venv" ]; then
            ln -sfn "${APP_VIEWER_DIR}/.venv" "${VIEWER_DIR}/.venv" 2>/dev/null || true
        fi
    fi
fi
log_ok "Python GUI check complete."

# ------------------------------------------------------------------------------
# 7. Legacy cleanup, virtual camera, udev, groups & reboot/logout tracking
# ------------------------------------------------------------------------------
declare -a REBOOT_REASONS=()
NEED_REBOOT=0
NEED_LOGOUT=0

log_step "[3/5] Cleaning legacy artifacts and configuring Virtual Camera..."
if [ -z "${DESTDIR}" ]; then
    stale_udev_removed=0
    for stale_path in "${LEGACY_CLEANUP_PATHS[@]}"; do
        if [ -e "${stale_path}" ] || [ -L "${stale_path}" ]; then
            case "${stale_path}" in
                */udev/rules.d/*) stale_udev_removed=1 ;;
            esac
            rm -f -- "${stale_path}"
        fi
    done

    if command -v dkms >/dev/null 2>&1; then
        dkms remove -m everlive --all 2>/dev/null || true
        rm -rf -- /usr/src/everlive-* 2>/dev/null || true
    fi

    if [ -d "${SYS_ROOT}/module/open_gc573" ]; then
        modprobe -r open_gc573 2>/dev/null || rmmod open_gc573 2>/dev/null || true
        if [ -d "${SYS_ROOT}/module/open_gc573" ]; then
            NEED_REBOOT=1
            REBOOT_REASONS+=("module: legacy open_gc573 kernel module is still loaded")
        fi
    fi
    log_ok "Legacy kernel module and /etc overrides cleaned."

    if [ "${WANT_LOOPBACK}" -eq 0 ]; then
        rm -f -- /etc/modprobe.d/everlive-v4l2loopback.conf
        log_ok "v4l2loopback configuration removed (module-free setup)."
        if [ -d "${SYS_ROOT}/module/v4l2loopback" ]; then
            if ! modprobe -r v4l2loopback 2>/dev/null; then
                NEED_REBOOT=1
                REBOOT_REASONS+=("module: v4l2loopback is still loaded in memory")
            fi
        fi
    elif modinfo v4l2loopback >/dev/null 2>&1; then
        if [ ! -d "${SYS_ROOT}/module/v4l2loopback" ]; then
            modprobe v4l2loopback 2>/dev/null || true
        fi
        if [ -e "${DEV_ROOT}/video10" ] && [ -e "${DEV_ROOT}/video11" ]; then
            if [ "$(cat "${SYS_ROOT}/module/v4l2loopback/parameters/exclusive_caps" 2>/dev/null || echo 0)" = "1" ]; then
                log_warn "/dev/video10 and /dev/video11 exist, but the running v4l2loopback instance uses exclusive_caps=1."
                NEED_REBOOT=1
                REBOOT_REASONS+=("module: v4l2loopback is running with exclusive_caps=1")
            else
                log_ok "/dev/video10 'EverLive Capture' and /dev/video11 'EverLive Capture HDMI 2' ready."
            fi
        elif [ -e "${DEV_ROOT}/video10" ]; then
            log_warn "/dev/video10 exists, but /dev/video11 (DUO HDMI 2) is missing."
            NEED_REBOOT=1
            REBOOT_REASONS+=("module: v4l2loopback needs reload for /dev/video10 and /dev/video11")
        else
            log_warn "v4l2loopback is installed, but /dev/video10 and /dev/video11 are not active yet."
            NEED_REBOOT=1
            REBOOT_REASONS+=("module: v4l2loopback nodes (/dev/video10, /dev/video11) are not active")
        fi
    else
        log_warn "v4l2loopback is not installed; Virtual Camera remains disabled."
    fi

    if [ "${#DETECTED_PCIE_CARDS[@]}" -gt 0 ] &&
       [ ! -d "${SYS_ROOT}/module/vfio_pci" ] &&
       [ ! -d "${SYS_ROOT}/bus/pci/drivers/vfio-pci" ]; then
        modprobe vfio-pci 2>/dev/null || true
        if [ ! -d "${SYS_ROOT}/module/vfio_pci" ] &&
           [ ! -d "${SYS_ROOT}/bus/pci/drivers/vfio-pci" ]; then
            NEED_REBOOT=1
            REBOOT_REASONS+=("module: vfio-pci kernel module is not loaded for detected PCIe capture card")
        fi
    fi
else
    log_ok "Staged DESTDIR install: skipping live host migration and v4l2loopback probing."
fi

log_step "[4/5] Activating VFIO hardware permissions (udev) & user groups..."
if [ -z "${DESTDIR}" ]; then
    UDEV_AFTER=""
    for f in \
        /usr/lib/udev/rules.d/70-everlive.rules \
        /usr/lib/udev/rules.d/70-everlive-gc553.rules \
        /usr/lib/udev/rules.d/70-everlive-vfio.rules \
        /usr/lib/udev/rules.d/99-gc570d-vfio.rules \
        /usr/lib/udev/rules.d/99-hwsuhd-vfio.rules; do
        if [ -f "${f}" ]; then
            UDEV_AFTER+="${f}:$(cksum "${f}" 2>/dev/null || echo present);"
        fi
    done

    UDEV_RULES_CHANGED=0
    if [ "${UDEV_BEFORE}" != "${UDEV_AFTER}" ] || [ "${stale_udev_removed:-0}" -eq 1 ]; then
        UDEV_RULES_CHANGED=1
    fi

    if [ -S "${UDEV_CONTROL}" ] && command -v udevadm >/dev/null 2>&1; then
        udev_reload_failed=0
        udevadm control --reload-rules 2>/dev/null || udev_reload_failed=1
        udevadm trigger --action=add --subsystem-match=pci --attr-match=vendor=0x1461 2>/dev/null || \
            udevadm trigger 2>/dev/null || true
        udevadm settle 2>/dev/null || true

        "${LIBEXECDIR}/everlive-vfio-bind" --card gc573 --bind 2>/dev/null || true
        "${LIBEXECDIR}/everlive-vfio-bind" --card gc570d --bind 2>/dev/null || true
        if [ "${WANT_HWS}" -eq 1 ]; then
            "${LIBEXECDIR}/everlive-vfio-bind" --card hwsuhd --bind 2>/dev/null || true
        fi

        if [ "${UDEV_RULES_CHANGED}" -eq 1 ] && [ "${udev_reload_failed}" -eq 1 ]; then
            NEED_REBOOT=1
            REBOOT_REASONS+=("udev: udev rules updated but live reload failed")
        elif [ "${#DETECTED_PCIE_CARDS[@]}" -gt 0 ]; then
            local_unbound=0
            for bdf in "${DETECTED_PCIE_CARDS[@]}"; do
                drv_link="$(readlink "${SYS_ROOT}/bus/pci/devices/${bdf}/driver" 2>/dev/null || true)"
                if [ "${drv_link##*/}" != "vfio-pci" ]; then
                    local_unbound=1
                fi
            done
            if [ "${local_unbound}" -eq 1 ]; then
                NEED_REBOOT=1
                REBOOT_REASONS+=("udev: detected PCIe capture card is not yet bound to vfio-pci")
            fi
        fi
    else
        log_info "Skipping live udev reload (no running udev daemon at ${UDEV_CONTROL})."
        if [ "${UDEV_RULES_CHANGED}" -eq 1 ] && [ "${#DETECTED_PCIE_CARDS[@]}" -gt 0 ]; then
            NEED_REBOOT=1
            REBOOT_REASONS+=("udev: udev rules installed for detected capture card without active udevd")
        fi
    fi

    if [ "${TARGET_USER}" != "root" ] && [ "${#MISSING_GROUPS[@]}" -gt 0 ]; then
        declare -a EXISTING_MISSING_GROUPS=()
        for grp in "${MISSING_GROUPS[@]}"; do
            if getent group "${grp}" >/dev/null 2>&1; then
                EXISTING_MISSING_GROUPS+=("${grp}")
            fi
        done
        if [ "${#EXISTING_MISSING_GROUPS[@]}" -gt 0 ]; then
            joined_groups="$(IFS=,; printf '%s' "${EXISTING_MISSING_GROUPS[*]}")"
            if usermod -aG "${joined_groups}" "${TARGET_USER}" 2>/dev/null; then
                NEED_LOGOUT=1
                REBOOT_REASONS+=("groups: added ${TARGET_USER} to ${joined_groups}")
            else
                log_warn "Could not add ${TARGET_USER} to group(s): ${joined_groups}"
            fi
        fi
    fi
fi

# ------------------------------------------------------------------------------
# 8. Desktop caches & optional LD_PRELOAD launchers
# ------------------------------------------------------------------------------
log_step "[5/5] Updating desktop entries and caches..."

refresh_desktop_caches() {
    local dir cache

    for cache in "${USER_APPS_DIR}/mimeinfo.cache" "${USER_APPS_DIR}/intent.cache" \
                 "${USER_ICONS_BASE}/icon-theme.cache"; do
        if [ -e "${cache}" ]; then
            chown "${TARGET_USER}:${TARGET_USER}" "${cache}" 2>/dev/null || true
        fi
    done

    if command -v update-desktop-database >/dev/null 2>&1; then
        if [ -d "${USER_APPS_DIR}" ]; then
            run_as_target update-desktop-database "${USER_APPS_DIR}" >/dev/null 2>&1 || true
        fi
        for dir in "${PREFIX}/share/applications" /usr/local/share/applications /usr/share/applications; do
            if [ -d "${dir}" ]; then
                update-desktop-database "${dir}" >/dev/null 2>&1 || true
            fi
        done
    fi

    if command -v gtk-update-icon-cache >/dev/null 2>&1; then
        if [ -d "${USER_ICONS_BASE}" ]; then
            run_as_target gtk-update-icon-cache -f -t "${USER_ICONS_BASE}" >/dev/null 2>&1 || true
        fi
        for dir in "${PREFIX}/share/icons/hicolor" /usr/local/share/icons/hicolor /usr/share/icons/hicolor; do
            if [ -d "${dir}" ]; then
                gtk-update-icon-cache -f -t "${dir}" >/dev/null 2>&1 || true
            fi
        done
    fi

    if command -v kbuildsycoca6 >/dev/null 2>&1; then
        run_as_target kbuildsycoca6 --noincremental >/dev/null 2>&1 || true
    elif command -v kbuildsycoca5 >/dev/null 2>&1; then
        run_as_target kbuildsycoca5 --noincremental >/dev/null 2>&1 || true
    fi
}

if [ -z "${DESTDIR}" ]; then
    rm -f -- "${USER_SHADOW_DESKTOP_PATHS[@]}" 2>/dev/null || true
    rmdir "${TARGET_HOME}/.config/everlive-experimental" 2>/dev/null || true
    refresh_desktop_caches
fi

install_preload_launchers() {
    log_step "Configuring LD_PRELOAD camera launchers (Discord, OBS, browsers)..."

    local py_bin="python3"
    if [ -x "${VIEWER_DIR}/.venv/bin/python" ]; then
        py_bin="${VIEWER_DIR}/.venv/bin/python"
    fi

    if ! run_as_target env \
            "EVERLIVE_VIEWER_DIR=${VIEWER_DIR}" \
            "EVERLIVE_PREFIX=${PREFIX}" \
            "EVERLIVE_PRELOAD_LIB=${EVERLIVE_PRELOAD_LIB:-}" \
            "${py_bin}" - <<'PY'
import os
import sys

sys.path.insert(0, os.environ["EVERLIVE_VIEWER_DIR"])
import app_integrations
import card_profile

override = os.environ.get("EVERLIVE_PRELOAD_LIB", "").strip()
prefix = os.environ.get("EVERLIVE_PREFIX", "/usr/local")
profile = card_profile.detect_card_profile()
if not override and (getattr(profile, "is_uvc", False) or not profile.preload_library):
    print(
        f"[everlive] {profile.display_name} is a native USB/UVC device — "
        "LD_PRELOAD launchers are not needed."
    )
    sys.exit(0)
system_lib = os.path.join(prefix, "lib", profile.preload_library)
library = override
if not library and os.path.isfile(system_lib):
    library = system_lib
if not library:
    library = app_integrations.find_preload_library(profile) or ""
if not library or not os.path.isfile(library):
    print("[everlive] WARN: EverLive preload library not found. Build/install it first.")
    sys.exit(3)

apps = app_integrations.find_camera_apps()
if not apps:
    print("[everlive] No supported native apps found (Discord, OBS, Chrome, Chromium, Brave, Firefox, Zoom).")
    sys.exit(0)

created = 0
for app, ok, message in app_integrations.install_launchers(library):
    tag = "OK" if ok else "SKIP"
    print(f"[everlive] [{tag}] {app.name}: {message}")
    if ok and message.startswith("Created"):
        created += 1
print(f"[everlive] {library} -> {created} new launcher(s).")
PY
    then
        log_warn "Could not configure camera launchers automatically; EverLive remains functional."
        log_info "Manual usage: LD_PRELOAD=${PREFIX}/lib/lib<card>-v4l2.so <app>"
        return 0
    fi
}

print_manual_preload_hint() {
    log_info "Module-free camera launch examples:"
    log_info "  GC573 : LD_PRELOAD=${PREFIX}/lib/libgc573-v4l2.so obs"
    log_info "  GC570D: LD_PRELOAD=${PREFIX}/lib/libgc570d-v4l2.so obs"
}

if [ -z "${DESTDIR}" ]; then
    if [ "${WANT_PRELOAD}" -eq 1 ]; then
        install_preload_launchers
    else
        print_manual_preload_hint
    fi
fi

INSTALLED_VERSION="unknown"
if [ -r "${DESTDIR}${APP_LIBDIR}/VERSION" ]; then
    INSTALLED_VERSION="$(tr -d '[:space:]' < "${DESTDIR}${APP_LIBDIR}/VERSION")"
elif [ -n "${EVERLIVE_VERSION}" ] && [ "${EVERLIVE_VERSION}" != "unknown" ]; then
    INSTALLED_VERSION="${EVERLIVE_VERSION}"
fi

log_ok "==================================================================="
log_ok "  EverLive v${INSTALLED_VERSION} installed successfully!"
log_ok "==================================================================="
log_info "Launch   : ${APP_BINDIR}/everlive (or ./play.sh from checkout)"
log_info "Desktop  : ${SYSTEM_DESKTOP}"
log_info "Manifest : ${APP_LIBDIR}/install-manifest.txt"
log_info "Config   : ~/.config/everlive/"
log_info "Socket   : \$XDG_RUNTIME_DIR/everlive.sock"

if [ -z "${DESTDIR}" ] && command -v pgrep >/dev/null 2>&1 &&
   pgrep -f "tools/everlive/everlive_viewer.py" >/dev/null 2>&1; then
    log_warn "An EverLive instance is still running. Restart it to load the updated UI."
fi

finalize_reboot_status() {
    if [ "${#REBOOT_REASONS[@]}" -eq 0 ]; then
        return "${EXIT_OK}"
    fi
    local reason
    if [ "${NEED_REBOOT}" -eq 1 ]; then
        log_warn "Reboot required to complete hardware/module activation:"
    elif [ "${NEED_LOGOUT}" -eq 1 ]; then
        log_warn "Log out and back in to apply user group changes:"
    else
        log_warn "Reboot or log out and back in to apply changes:"
    fi
    for reason in "${REBOOT_REASONS[@]}"; do
        log_warn "  - ${reason}"
    done
    log_info "Exiting with status ${EXIT_REBOOT_REQUIRED} (reboot/logout required)."
    return "${EXIT_REBOOT_REQUIRED}"
}

finalize_reboot_status
exit $?
