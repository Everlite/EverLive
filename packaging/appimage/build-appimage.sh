#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-2.0-only
# Build EverLive-<version>-x86_64.AppImage from a staged PREFIX=/usr tree.
set -euo pipefail

STAGE_DIR="${1:?usage: build-appimage.sh <stage_dir> <out_dir> [version]}"
OUT_DIR="${2:?usage: build-appimage.sh <stage_dir> <out_dir> [version]}"
VERSION="${3:-$(tr -d '[:space:]' < VERSION)}"
REQUIRE_FRAMEGEN="${REQUIRE_FRAMEGEN:-0}"

APPDIR="${OUT_DIR}/AppDir"
rm -rf "${APPDIR}"
mkdir -p \
    "${APPDIR}/usr/bin" \
    "${APPDIR}/usr/lib" \
    "${APPDIR}/usr/lib-sdl2-fallback" \
    "${APPDIR}/usr/share/applications" \
    "${APPDIR}/usr/share/icons/hicolor/256x256/apps"

# Copy staged binaries, V4L2 shims, and FrameGen layers.
cp -a "${STAGE_DIR}/usr/bin/." "${APPDIR}/usr/bin/"
cp -a "${STAGE_DIR}/usr/lib/everlive/." "${APPDIR}/usr/bin/"
for fg_lib in libeverlive-fg-native.so libeverlive-vk-pacer.so; do
    fg_src="${STAGE_DIR}/usr/lib/${fg_lib}"
    if [ -f "${fg_src}" ]; then
        cp -a "${fg_src}" "${APPDIR}/usr/lib/"
    elif [ "${REQUIRE_FRAMEGEN}" = "1" ]; then
        echo "ERROR: required FrameGen library missing from stage: ${fg_src}" >&2
        exit 1
    else
        echo "WARN: optional FrameGen library not found in stage: ${fg_src}" >&2
    fi
done

# Desktop entry and icon for AppImage integration.
cp -a "${STAGE_DIR}/usr/share/applications/everlive.desktop" "${APPDIR}/everlive.desktop"
cp -a "${STAGE_DIR}/usr/share/applications/everlive.desktop" "${APPDIR}/usr/share/applications/everlive.desktop"
cp -a "${STAGE_DIR}/usr/share/icons/hicolor/256x256/apps/everlive.png" "${APPDIR}/everlive.png"
cp -a "${STAGE_DIR}/usr/share/icons/hicolor/256x256/apps/everlive.png" "${APPDIR}/usr/share/icons/hicolor/256x256/apps/everlive.png"
ln -sf "everlive.png" "${APPDIR}/.DirIcon"

# Bundle portable multimedia libraries while excluding core host-provided and
# display/system libraries so the AppImage never shadows host xkbcommon, GL,
# Vulkan, X11, Wayland, PipeWire, or DBus/GLib stacks.
is_excluded_lib() {
    case "$1" in
        libc.so*|libm.so*|libdl.so*|libpthread.so*|librt.so*|ld-linux*|libgcc_s.so*|libstdc++.so*|\
        libresolv.so*|libnss_*|libnsl.so*|libutil.so*|libanl.so*|libcrypt.so*|libcap.so*|libz.so*|\
        libGL*|libEGL*|libOpenGL*|libvulkan*|libdrm*|libgbm*|libX*|libxcb*|libxkbcommon*|libwayland-*|libdecor*|\
        libdbus*|libsystemd*|libudev*|libglib-*|libgobject-*|libgio-*|libgmodule-*|libfontconfig*|libexpat*|\
        libasound*|libpulse*|libpipewire*|libjack*|libsndio*)
            return 0
            ;;
        *)
            return 1
            ;;
    esac
}

bundle_direct_libs() {
    local bin="$1"
    local line libname libpath
    while IFS= read -r line; do
        libname="${line%% => *}"
        libname="${libname#"${libname%%[![:space:]]*}"}"
        libpath="${line#* => }"
        libpath="${libpath%% (*}"
        [ -n "${libpath}" ] && [ -f "${libpath}" ] || continue
        if is_excluded_lib "${libname}"; then
            continue
        fi
        case "${libname}" in
            libSDL2-2.0.so*)
                # Stage SDL2 in a fallback directory so AppRun only appends it
                # when the host has no libSDL2-2.0.so.0 (preserving sdl2-compat
                # for Vulkan FrameGen on Arch/CachyOS/Fedora).
                if [ ! -e "${APPDIR}/usr/lib-sdl2-fallback/${libname}" ]; then
                    cp -L "${libpath}" "${APPDIR}/usr/lib-sdl2-fallback/${libname}"
                fi
                ;;
            libSDL2_ttf-2.0.so*|libusb-1.0.so*|\
            libavcodec.so*|libavutil.so*|libswresample.so*)
                if [ ! -e "${APPDIR}/usr/lib/${libname}" ]; then
                    cp -L "${libpath}" "${APPDIR}/usr/lib/${libname}"
                fi
                ;;
        esac
    done < <(ldd "${bin}" 2>/dev/null || true)
}

bundle_transitive_libs() {
    local changed=1
    local lib line libname libpath
    while [ "${changed}" -eq 1 ]; do
        changed=0
        for lib in "${APPDIR}/usr/lib/"*.so* "${APPDIR}/usr/lib-sdl2-fallback/"*.so*; do
            [ -f "${lib}" ] || continue
            while IFS= read -r line; do
                libname="${line%% => *}"
                libname="${libname#"${libname%%[![:space:]]*}"}"
                libpath="${line#* => }"
                libpath="${libpath%% (*}"
                [ -n "${libpath}" ] && [ -f "${libpath}" ] || continue
                if is_excluded_lib "${libname}"; then
                    continue
                fi
                case "${libname}" in
                    libSDL2-2.0.so*)
                        continue
                        ;;
                esac
                if [ ! -e "${APPDIR}/usr/lib/${libname}" ]; then
                    cp -L "${libpath}" "${APPDIR}/usr/lib/${libname}"
                    changed=1
                fi
            done < <(ldd "${lib}" 2>/dev/null || true)
        done
    done
}

for b in \
    "${APPDIR}/usr/bin/everlive-hub" \
    "${APPDIR}/usr/bin/everlive-display" \
    "${APPDIR}/usr/bin/everlive-uvc" \
    "${APPDIR}/usr/bin/gc573_user_streamer" \
    "${APPDIR}/usr/bin/opengc570d-userd" \
    "${APPDIR}/usr/bin/hws_user_streamer" \
    "${APPDIR}/usr/bin/everlive_camd"; do
    if [ -x "${b}" ]; then
        bundle_direct_libs "${b}"
    fi
done
bundle_transitive_libs

cat > "${APPDIR}/AppRun" <<'EOF'
#!/usr/bin/env bash
set -euo pipefail
HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
export PATH="${HERE}/usr/bin:${PATH}"
export LD_LIBRARY_PATH="${HERE}/usr/lib:${LD_LIBRARY_PATH:-}"

has_host_sdl2() {
    if command -v ldconfig >/dev/null 2>&1 && ldconfig -p 2>/dev/null | grep -Fq 'libSDL2-2.0.so.0'; then
        return 0
    fi
    local dir
    for dir in /usr/lib /usr/lib64 /usr/lib/x86_64-linux-gnu /lib/x86_64-linux-gnu; do
        if [ -e "${dir}/libSDL2-2.0.so.0" ]; then
            return 0
        fi
    done
    return 1
}

if [ "${EVERLIVE_FORCE_BUNDLED_SDL2:-0}" = "1" ] || ! has_host_sdl2; then
    export LD_LIBRARY_PATH="${LD_LIBRARY_PATH}:${HERE}/usr/lib-sdl2-fallback"
fi

export EVERLIVE_HUB_ENGINE_DIR="${HERE}/usr/bin"
exec "${HERE}/usr/bin/everlive-hub" "$@"
EOF
chmod 0755 "${APPDIR}/AppRun"

APPIMAGETOOL="${APPIMAGETOOL:-appimagetool}"
OUT_IMAGE="${OUT_DIR}/EverLive-${VERSION}-x86_64.AppImage"
ARCH=x86_64 "${APPIMAGETOOL}" --no-appstream "${APPDIR}" "${OUT_IMAGE}"
chmod 0755 "${OUT_IMAGE}"
echo "Built ${OUT_IMAGE}"
