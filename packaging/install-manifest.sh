#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-2.0-only
#
# EverLive install manifest helper.
#
# Subcommands:
#   record --destdir DIR --manifest PATH --owner OWNER --package PKG -- PATH...
#   remove --destdir DIR --manifest PATH [--only-paths PATH...]
#
# Manifest format (tab-separated):
#   # EverLive install manifest v1
#   # Columns (tab-separated): path	mode	owner	package
#   /usr/bin/everlive	0755	root:root	none
set -euo pipefail

PROG="${0##*/}"

usage() {
    cat <<EOF
Usage:
  ${PROG} record --destdir DIR --manifest PATH --owner OWNER --package PKG -- PATH...
  ${PROG} remove --destdir DIR --manifest PATH [--only-paths PATH...]
EOF
}

die() {
    printf '%s: %s\n' "${PROG}" "$*" >&2
    exit 1
}

normalize_path() {
    local raw="$1"
    local collapsed=""
    collapsed="$(printf '%s' "${raw}" | sed 's|//*|/|g')"
    if [ "${#collapsed}" -gt 1 ]; then
        collapsed="${collapsed%/}"
    fi
    printf '%s' "${collapsed}"
}

validate_canonical_path() {
    local p="$1"
    if [ -z "${p}" ] || [[ "${p}" != /* ]]; then
        return 1
    fi
    if [[ "${p}" == *$'\t'* ]] || [[ "${p}" == *$'\n'* ]] || [[ "${p}" == *$'\r'* ]]; then
        return 1
    fi
    case "/${p}/" in
        */../*|*/./*) return 1 ;;
    esac
    return 0
}

LOCK_FILE=""

cleanup_lock() {
    exec 9>&- 2>/dev/null || true
    if [ -n "${LOCK_FILE:-}" ]; then
        rm -f "${LOCK_FILE}"
        LOCK_FILE=""
    fi
}

acquire_lock() {
    local lock_target="$1"
    if command -v flock >/dev/null 2>&1; then
        local lock_dir lock_file
        lock_dir="$(dirname "${lock_target}")"
        mkdir -p "${lock_dir}"
        lock_file="${lock_dir}/.everlive-manifest.lock"
        LOCK_FILE="${lock_file}"
        trap cleanup_lock EXIT
        exec 9>"${lock_file}"
        flock -w 30 9 || die "timed out waiting for manifest lock (${lock_file})"
    fi
}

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

write_manifest_atomic() {
    local target="$1"
    shift
    local dir tmp
    dir="$(dirname "${target}")"
    mkdir -p "${dir}"
    tmp="$(mktemp "${target}.XXXXXX")"
    {
        printf '# EverLive install manifest v1\n'
        printf '# Columns (tab-separated): path\tmode\towner\tpackage\n'
        if [ $# -gt 0 ]; then
            printf '%s\n' "$@" | LC_ALL=C sort
        fi
    } > "${tmp}"
    chmod 0644 "${tmp}"
    mv -f "${tmp}" "${target}"
}

cmd_record() {
    local destdir="" manifest="" owner="root:root" pkg="none"
    local -a raw_paths=()

    while [ $# -gt 0 ]; do
        case "$1" in
            --destdir)
                [ $# -ge 2 ] || die "--destdir requires an argument"
                destdir="$2"
                shift 2
                ;;
            --manifest)
                [ $# -ge 2 ] || die "--manifest requires an argument"
                manifest="$2"
                shift 2
                ;;
            --owner)
                [ $# -ge 2 ] || die "--owner requires an argument"
                owner="$2"
                shift 2
                ;;
            --package)
                [ $# -ge 2 ] || die "--package requires an argument"
                pkg="$2"
                shift 2
                ;;
            --)
                shift
                raw_paths+=("$@")
                break
                ;;
            -h|--help)
                usage
                exit 0
                ;;
            *)
                raw_paths+=("$1")
                shift
                ;;
        esac
    done

    [ -n "${manifest}" ] || die "--manifest is required"
    manifest="$(normalize_path "${manifest}")"
    validate_canonical_path "${manifest}" || die "invalid manifest path: ${manifest}"
    [ -n "${owner}" ] || owner="root:root"
    [ -n "${pkg}" ] || pkg="none"

    if [ -n "${destdir}" ] && [ "${destdir}" != "/" ]; then
        destdir="${destdir%/}"
    fi

    local full_manifest="${destdir}${manifest}"
    acquire_lock "${full_manifest}"
    declare -A entries=()

    if [ -f "${full_manifest}" ]; then
        local m_path m_mode m_owner m_pkg
        while IFS=$'\t' read -r m_path m_mode m_owner m_pkg; do
            case "${m_path}" in
                ''|'#'*) continue ;;
            esac
            m_path="$(normalize_path "${m_path}")"
            if validate_canonical_path "${m_path}"; then
                entries["${m_path}"]="${m_path}"$'\t'"${m_mode}"$'\t'"${m_owner}"$'\t'"${m_pkg}"
            fi
        done < "${full_manifest}"
    fi

    local p norm full_p mode
    for p in "${raw_paths[@]}"; do
        [ -n "${p}" ] || continue
        norm="$(normalize_path "${p}")"
        validate_canonical_path "${norm}" || die "invalid path in record: ${p}"
        full_p="${destdir}${norm}"
        if [ ! -e "${full_p}" ] && [ ! -L "${full_p}" ]; then
            die "recorded path does not exist: ${full_p}"
        fi
        if [ -L "${full_p}" ]; then
            mode="0777"
        else
            mode="$(stat -c '%04a' "${full_p}")"
        fi
        entries["${norm}"]="${norm}"$'\t'"${mode}"$'\t'"${owner}"$'\t'"${pkg}"
    done

    entries["${manifest}"]="${manifest}"$'\t'"0644"$'\t'"${owner}"$'\t'"${pkg}"

    local -a lines=()
    local k
    for k in "${!entries[@]}"; do
        lines+=("${entries[${k}]}")
    done

    write_manifest_atomic "${full_manifest}" "${lines[@]}"
}

prune_empty_dirs() {
    local destdir="$1"
    shift
    local -a dirs=("$@")
    local -a sorted_dirs=()
    local d parent norm_dest=""

    if [ -n "${destdir}" ] && [ "${destdir}" != "/" ]; then
        norm_dest="$(normalize_path "${destdir}")"
    fi

    [ ${#dirs[@]} -gt 0 ] || return 0

    mapfile -t sorted_dirs < <(
        printf '%s\n' "${dirs[@]}" | awk '{ print length($0) "\t" $0 }' |
            LC_ALL=C sort -rn | cut -f2- | awk '!seen[$0]++'
    )

    for d in "${sorted_dirs[@]}"; do
        while [ -n "${d}" ] && [ "${d}" != "/" ]; do
            if [ -n "${norm_dest}" ]; then
                if [ "${d}" = "${norm_dest}" ] || [[ "${d}" != "${norm_dest}"/* ]]; then
                    break
                fi
                if [ -d "${d}" ] && [ ! -L "${d}" ]; then
                    rmdir "${d}" 2>/dev/null || break
                else
                    break
                fi
            else
                case "${d}" in
                    */everlive|*/everlive/*|*/everlive.service.d|*/opengc570d-userd.service.d)
                        if [ -d "${d}" ] && [ ! -L "${d}" ]; then
                            rmdir "${d}" 2>/dev/null || break
                        else
                            break
                        fi
                        ;;
                    *)
                        break
                        ;;
                esac
            fi
            parent="$(dirname "${d}")"
            [ "${parent}" != "${d}" ] || break
            d="${parent}"
        done
    done
}

cmd_remove() {
    local destdir="" manifest=""
    local has_filter=0
    local -a only_paths=()

    while [ $# -gt 0 ]; do
        case "$1" in
            --destdir)
                [ $# -ge 2 ] || die "--destdir requires an argument"
                destdir="$2"
                shift 2
                ;;
            --manifest)
                [ $# -ge 2 ] || die "--manifest requires an argument"
                manifest="$2"
                shift 2
                ;;
            --only-paths)
                has_filter=1
                shift
                only_paths+=("$@")
                break
                ;;
            -h|--help)
                usage
                exit 0
                ;;
            *)
                die "unknown option for remove: $1"
                ;;
        esac
    done

    [ -n "${manifest}" ] || die "--manifest is required"
    manifest="$(normalize_path "${manifest}")"
    validate_canonical_path "${manifest}" || die "invalid manifest path: ${manifest}"

    if [ -n "${destdir}" ] && [ "${destdir}" != "/" ]; then
        destdir="${destdir%/}"
    fi

    local full_manifest="${destdir}${manifest}"
    acquire_lock "${full_manifest}"
    if [ ! -f "${full_manifest}" ]; then
        return 0
    fi

    declare -A filter_set=()
    local fp norm_fp
    if [ "${has_filter}" -eq 1 ]; then
        for fp in "${only_paths[@]}"; do
            [ -n "${fp}" ] || continue
            norm_fp="$(normalize_path "${fp}")"
            filter_set["${norm_fp}"]=1
        done
    fi

    local -a remaining=()
    local -a candidate_dirs=()
    local manifest_entry=""
    local non_manifest_remaining=0
    local m_path m_mode m_owner m_pkg full_p

    while IFS=$'\t' read -r m_path m_mode m_owner m_pkg; do
        case "${m_path}" in
            ''|'#'*) continue ;;
        esac
        m_path="$(normalize_path "${m_path}")"
        if ! validate_canonical_path "${m_path}"; then
            printf '%s: skipping unsafe manifest path: %s\n' "${PROG}" "${m_path}" >&2
            continue
        fi

        if [ "${m_path}" = "${manifest}" ]; then
            manifest_entry="${m_path}"$'\t'"${m_mode}"$'\t'"${m_owner}"$'\t'"${m_pkg}"
            continue
        fi

        if [ "${has_filter}" -eq 1 ] && [ -z "${filter_set[${m_path}]:-}" ]; then
            remaining+=("${m_path}"$'\t'"${m_mode}"$'\t'"${m_owner}"$'\t'"${m_pkg}")
            non_manifest_remaining=$((non_manifest_remaining + 1))
            continue
        fi

        if [ "${m_pkg}" != "none" ]; then
            printf '[*] Skipping package-owned file (%s): %s\n' "${m_pkg}" "${m_path}"
            remaining+=("${m_path}"$'\t'"${m_mode}"$'\t'"${m_owner}"$'\t'"${m_pkg}")
            non_manifest_remaining=$((non_manifest_remaining + 1))
            continue
        fi

        if { [ -z "${destdir}" ] || [ "${EVERLIVE_CHECK_PKG_OWNER:-0}" = "1" ]; } &&
           is_package_owned "${m_path}"; then
            printf '[*] Skipping package-managed file: %s\n' "${m_path}"
            remaining+=("${m_path}"$'\t'"${m_mode}"$'\t'"${m_owner}"$'\t'"${m_pkg}")
            non_manifest_remaining=$((non_manifest_remaining + 1))
            continue
        fi

        full_p="${destdir}${m_path}"
        if [ -e "${full_p}" ] || [ -L "${full_p}" ]; then
            rm -f "${full_p}"
            candidate_dirs+=("$(dirname "${full_p}")")
        fi
    done < "${full_manifest}"

    if [ "${non_manifest_remaining}" -eq 0 ]; then
        local keep_manifest=0
        if [ -n "${manifest_entry}" ]; then
            IFS=$'\t' read -r m_path m_mode m_owner m_pkg <<< "${manifest_entry}"
            if [ "${m_pkg}" != "none" ]; then
                printf '[*] Skipping package-owned file (%s): %s\n' "${m_pkg}" "${manifest}"
                keep_manifest=1
            elif { [ -z "${destdir}" ] || [ "${EVERLIVE_CHECK_PKG_OWNER:-0}" = "1" ]; } &&
                 is_package_owned "${manifest}"; then
                printf '[*] Skipping package-managed file: %s\n' "${manifest}"
                keep_manifest=1
            fi
        fi
        if [ "${keep_manifest}" -eq 1 ]; then
            write_manifest_atomic "${full_manifest}" "${manifest_entry}"
        else
            rm -f "${full_manifest}"
            candidate_dirs+=("$(dirname "${full_manifest}")")
        fi
    else
        if [ -n "${manifest_entry}" ]; then
            remaining+=("${manifest_entry}")
        fi
        write_manifest_atomic "${full_manifest}" "${remaining[@]}"
    fi

    cleanup_lock

    if [ ${#candidate_dirs[@]} -gt 0 ]; then
        prune_empty_dirs "${destdir}" "${candidate_dirs[@]}"
    fi
}

if [ $# -lt 1 ]; then
    usage >&2
    exit 2
fi

subcmd="$1"
shift

case "${subcmd}" in
    record)
        cmd_record "$@"
        ;;
    remove)
        cmd_remove "$@"
        ;;
    -h|--help)
        usage
        exit 0
        ;;
    *)
        die "unknown subcommand: ${subcmd}"
        ;;
esac
