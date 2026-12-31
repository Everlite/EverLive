#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-2.0-only
# Build EverLive-<version>-x86_64.AppImage from a staged PREFIX=/usr tree.
set -euo pipefail

STAGE_DIR="${1:?usage: build-appimage.sh <stage_dir> <out_dir> [version]}"
OUT_DIR="${2:?usage: build-appimage.sh <stage_dir> <out_dir> [version]}"
VERSION="${3:-$(tr -d '[:space:]' < VERSION)}"

APPDIR="${OUT_DIR}/AppDir"
rm -rf "${APPDIR}"
mkdir -p "${APPDIR}/usr/bin" "${APPDIR}/usr/lib" "${APPDIR}/usr/share/applications" "${APPDIR}/usr/share/icons/hicolor/256x256/apps"

# Copy staged binaries, V4L2 shims, and FrameGen layers.
cp -a "${STAGE_DIR}/usr/bin/." "${APPDIR}/usr/bin/"
cp -a "${STAGE_DIR}/usr/lib/everlive/." "${APPDIR}/usr/bin/"
cp -a "${STAGE_DIR}/usr/lib/libeverlive-fg-native.so" "${APPDIR}/usr/lib/"
cp -a "${STAGE_DIR}/usr/lib/libeverlive-vk-pacer.so" "${APPDIR}/usr/lib/"

# Desktop entry and icon for AppImage integration.
cp -a "${STAGE_DIR}/usr/share/applications/everlive.desktop" "${APPDIR}/everlive.desktop"
cp -a "${STAGE_DIR}/usr/share/applications/everlive.desktop" "${APPDIR}/usr/share/applications/everlive.desktop"
cp -a "${STAGE_DIR}/usr/share/icons/hicolor/256x256/apps/everlive.png" "${APPDIR}/everlive.png"
cp -a "${STAGE_DIR}/usr/share/icons/hicolor/256x256/apps/everlive.png" "${APPDIR}/usr/share/icons/hicolor/256x256/apps/everlive.png"
ln -sf "everlive.png" "${APPDIR}/.DirIcon"

# Bundle portable multimedia libraries while excluding host-coupled libs
# (libc, libm, libpthread, libdl, libX11, libXext, libGL, libEGL, libvulkan,
# libpipewire, libdrm, libwayland-*).
is_excluded_lib() {
    case "$1" in
        libc.so*|libm.so*|libpthread.so*|libdl.so*|librt.so*|ld-linux*|libgcc_s.so*|libstdc++.so*|\
        libX11*|libXext*|libxcb*|libGL*|libEGL*|libGLX*|libGLdispatch*|libvulkan*|libpipewire*|\
        libdrm*|libwayland-*|libasound*)
            return 0
            ;;
        *)
            return 1
            ;;
    esac
}

bundle_ldd_libs() {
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
            libSDL2-2.0.so*|libSDL2_ttf-2.0.so*|libusb-1.0.so*)
                cp -L -n "${libpath}" "${APPDIR}/usr/lib/${libname}" || true
                ;;
        esac
    done < <(ldd "${bin}" 2>/dev/null || true)
}

for b in "${APPDIR}/usr/bin/everlive-hub" "${APPDIR}/usr/bin/everlive-display" "${APPDIR}/usr/bin/gc573_user_streamer"; do
    if [ -x "${b}" ]; then
        bundle_ldd_libs "${b}"
    fi
done

cat > "${APPDIR}/AppRun" <<'EOF'
#!/usr/bin/env bash
set -euo pipefail
HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
export PATH="${HERE}/usr/bin:${PATH}"
export LD_LIBRARY_PATH="${HERE}/usr/lib:${LD_LIBRARY_PATH:-}"
export EVERLIVE_HUB_ENGINE_DIR="${HERE}/usr/bin"
exec "${HERE}/usr/bin/everlive-hub" "$@"
EOF
chmod 0755 "${APPDIR}/AppRun"

APPIMAGETOOL="${APPIMAGETOOL:-appimagetool}"
OUT_IMAGE="${OUT_DIR}/EverLive-${VERSION}-x86_64.AppImage"
ARCH=x86_64 "${APPIMAGETOOL}" --no-appstream "${APPDIR}" "${OUT_IMAGE}"
chmod 0755 "${OUT_IMAGE}"
echo "Built ${OUT_IMAGE}"
