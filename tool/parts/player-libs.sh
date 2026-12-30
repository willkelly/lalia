#!/bin/bash
# Fills PREFIX with GStreamer's own packages for Windows and macOS, without
# installing them, and with the sources of Rubber Band and the subtitle renderer.
#
#     tool/parts/player-libs.sh PREFIX
#
# Made of: tool/fetch.py tool/parts/renderer.sh tool/parts/media-plugins.sh tool/parts/bluray-dts.patch
set -euo pipefail
mkdir -p "$1"
prefix=$(cd "$1" && pwd)
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
get() {
    python3 "$(dirname "$0")/../fetch.py" "$work/${2##*/}" "$@"
}
site=https://gstreamer.freedesktop.org/data/pkg
band=https://breakfastquay.com/files/releases/rubberband-4.0.0.tar.bz2
sum=af050313ee63bc18b35b2e064e5dce05b276aaf6d1aa2b8a82ced1fe2f8028e9
get "$sum" "$band" \
    https://distfiles.gentoo.org/distfiles/a6/rubberband-4.0.0.tar.bz2
tar xf "$work/rubberband-4.0.0.tar.bz2" -C "$work"
mv "$work/rubberband-4.0.0" "$prefix/rubberband"
case $(uname -s) in
    MINGW*)
        installer=gstreamer-1.0-msvc-x86_64-1.28.9.exe
        cache=()
        if [ "${LALIA_INSTALLER:-}" = "$installer" ]; then
            mkdir -p target
            cache=(--cache "target/$installer")
        fi
        get ce4008705e8c6fe92803535b82fb3d6551e183f438e6ef26682ac4d0aca61076 \
            "$site/windows/1.28.9/msvc/$installer" "${cache[@]}"
        # Portable: it changes nothing outside of its folder. Git Bash would
        # take the switches for paths.
        MSYS2_ARG_CONV_EXCL='*' "$work/$installer" \
            /VERYSILENT /SUPPRESSMSGBOXES /NORESTART /PORTABLE=1 /TYPE=devel \
            "/DIR=$(cygpath -w "$prefix")" "/LOG=$(cygpath -w "$work/log")" || {
            tail -n 40 "$work/log"
            exit 1
        } ;;
    Darwin)
        # Use the same upstream notices as the Linux build of this source.
        notices="$prefix/licenses/rubberband-4.0.0"
        mkdir -p "$notices"
        find "$prefix/rubberband" -maxdepth 1 -type f \
            \( -name 'LICENSE*' -o -name 'COPYING*' -o -name PATENTS -o -name 'AUTHORS*' \) \
            -exec cp {} "$notices" \;
        echo "rubberband-4.0.0: $band SHA-256 $sum" > "$prefix/licenses/SOURCES.txt"
        get 05d27c8e9b4374bbcf1788cf1604bb4b1a4bdcbdc13bc37b67d3a225c8aa86a6 \
            $site/osx/1.28.9/gstreamer-1.0-1.28.9-universal.pkg
        get 54e27ccc9af096f7f12cff32b6111b7f1b867d968cb8888e80719ad46a97c777 \
            $site/osx/1.28.9/gstreamer-1.0-devel-1.28.9-universal.pkg
        for package in "$work"/*.pkg; do
            pkgutil --expand-full "$package" "$package.d"
            for part in "$package.d"/*.pkg; do
                # One part is a framework around the others.
                if grep -q 'install-location=".*/Versions/1.0"' "$part/PackageInfo"; then
                    ditto "$part/Payload" "$prefix"
                fi
            done
        done ;;
    *) echo "FAILED: Linux has tool/player-libs.sh" >&2; exit 1 ;;
esac
# We link only the shared ones, and what is kept should be small.
find "$prefix/lib" "$prefix/bin" -type f \( -name '*.a' -o -name '*.pdb' \) -delete
"$prefix/bin/pkg-config" --modversion gstreamer-1.0
bash "$(dirname "$0")/renderer.sh" "$prefix"
bash "$(dirname "$0")/media-plugins.sh" "$prefix"
