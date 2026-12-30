#!/bin/bash
# Both desktop kits need the same Blu-ray DTS patch. On Mac build
# applemedia too: vtdec needs GL, but no Vulkan textures.
#
#     bash tool/parts/media-plugins.sh PREFIX [OFFLINE_ARCHIVES]
#
# PREFIX is a private copy made by player-libs.sh, never an installed SDK.
set -euo pipefail
tool=$(cd "$(dirname "$0")" && pwd -P)
prefix=$(cd "$1" && pwd -P)
dest=$prefix/lib/lalia-plugins
mkdir "$dest"
work=$(mktemp -d "${TMPDIR:-${TEMP:?}}/media.XXXXXX")
trap 'rm -rf "$work"' EXIT
get() {
    local archive=${2##*/}
    if [[ -n ${offline:-} ]]; then
        cp "$offline/$archive" "$work/$archive"
        (cd "$work" && "${digest[@]}" -c - <<< "$1  $archive")
    else
        python3 "$tool/../fetch.py" "$work/$archive" "$1" "$2"
    fi
}
offline=${2:-}
case $(uname -s) in
    Darwin) digest=(shasum -a 256) ;;
    MINGW*) digest=(sha256sum) ;;
    *) exit 1 ;;
esac
get 4a4e0b7bf84f868378c48f143a7ac3a98923b488a5b74f1a35ba46bc3c43f6b1 \
    https://gstreamer.freedesktop.org/src/gst-plugins-bad/gst-plugins-bad-1.28.9.tar.xz
get 82c6818dc81743c96de3a458f06175776ebfde4081195ea31ea6971838f25e38 \
    https://files.pythonhosted.org/packages/e5/2b/46bda4ef5a7ae4135dbfe27fc0368c44e5a349a897a54fdf2cedb8dcb66e/meson-1.7.2-py3-none-any.whl
cd "$work"
tar xf gst-plugins-bad-1.28.9.tar.xz
git -C gst-plugins-bad-1.28.9 -c core.autocrlf=false -c core.eol=lf apply "$tool/bluray-dts.patch"
"${digest[@]}" -c - <<<"0137eed8169edc7ff2e03804d11cbf5fd872cc153308cc1ec600d5e821f30343  gst-plugins-bad-1.28.9/gst/mpegtsdemux/tsdemux.c"
options=(--buildtype=release --wrap-mode=nofallback -Dauto_features=disabled
         -Dmpegtsdemux=enabled -Dvideoparsers=enabled)
jobs=${CMAKE_BUILD_PARALLEL_LEVEL:-8}
# Both SDKs set the glib-mkenums shebang to the packager's own Python.
# Give Meson a build-only glib-2.0.pc pointing to a local launcher.
tools=$work/tools
mkdir "$tools"
if [[ $(uname -s) == MINGW* ]]; then
    sdk=$(cygpath -m "$prefix")
    tools=$(cygpath -m "$tools")
    launcher=$tools/enums.cmd
    printf '@python3 "%s/bin/glib-mkenums" %%*\r\n' "$sdk" > "$launcher"
else
    sdk=$prefix
    launcher=$tools/enums
    printf '#!/bin/bash\nexec python3 "%s/bin/glib-mkenums" "$@"\n' "$sdk" > "$launcher"
    chmod +x "$launcher"
fi
python3 -B - "$sdk" "$launcher" "$tools/glib-2.0.pc" <<'PY'
from pathlib import Path
import sys
sdk, launcher, dest = sys.argv[1:]
lines = (Path(sdk) / "lib/pkgconfig/glib-2.0.pc").read_text().splitlines()
values = {"prefix": sdk, "glib_mkenums": launcher}
Path(dest).write_text("".join(f"{key}={values[key]}\n" if key in values else line + "\n"
                              for line in lines for key in [line.partition("=")[0]]))
PY
export PKG_CONFIG="$sdk/bin/pkg-config" PKG_CONFIG_LIBDIR="$sdk/lib/pkgconfig" PKG_CONFIG_PATH="$tools"
if [[ $(uname -s) == MINGW* ]]; then
    export PKG_CONFIG="$sdk/bin/pkg-config.exe"
fi
[[ $("$PKG_CONFIG" --variable=glib_mkenums glib-2.0) == "$launcher" ]]
"$PKG_CONFIG" --exact-version=1.28.9 gstreamer-1.0
if [[ $(uname -s) == MINGW* ]]; then
    export PYTHONPATH="$(cygpath -m "$work/meson-1.7.2-py3-none-any.whl")"
    export CC=cl CXX=cl
    python3 -B -m mesonbuild.mesonmain setup win gst-plugins-bad-1.28.9 \
        --vsenv -Db_vscrt=md "${options[@]}"
    python3 -B -m mesonbuild.mesonmain compile -C win -j "$jobs" gstmpegtsdemux gstvideoparsersbad
    cp win/gst/mpegtsdemux/gstmpegtsdemux.dll win/gst/videoparsers/gstvideoparsersbad.dll "$dest/"
    exit
fi
plugin=libgstapplemedia.dylib
apple=$prefix/lib/gstreamer-1.0/$plugin
[[ -f $apple && ! -L $apple ]]
transport=(gst/mpegtsdemux/libgstmpegtsdemux.dylib gst/videoparsers/libgstvideoparsersbad.dylib)
export PYTHONPATH=$work/meson-1.7.2-py3-none-any.whl
export MACOSX_DEPLOYMENT_TARGET=14.0
# Meson asks the build machine for glib-mkenums even in a cross build.
export PKG_CONFIG_FOR_BUILD="$PKG_CONFIG" PKG_CONFIG_LIBDIR_FOR_BUILD="$PKG_CONFIG_LIBDIR"
export PKG_CONFIG_PATH_FOR_BUILD="$tools"
for arch in arm64 x86_64; do
    cat > "$arch.ini" <<END
[binaries]
c = ['clang', '-arch', '$arch']
cpp = ['clang++', '-arch', '$arch']
objc = ['clang', '-arch', '$arch']
objcpp = ['clang++', '-arch', '$arch']
ar = 'ar'
strip = 'strip'
pkg-config = '$PKG_CONFIG'
[properties]
needs_exe_wrapper = true
[host_machine]
system = 'darwin'
subsystem = 'macos'
cpu_family = '${arch/arm64/aarch64}'
cpu = '$arch'
endian = 'little'
END
    python3 -B -m mesonbuild.mesonmain setup "$arch" gst-plugins-bad-1.28.9 \
        --cross-file "$arch.ini" "${options[@]}" \
        -Dc_std=gnu11 -Dapplemedia=enabled -Dgl=enabled -Dvulkan=disabled
    # The SDK supplies codecparsers and mpegts from this same release.
    ninja -C "$arch" -j "$jobs" "sys/applemedia/$plugin" "${transport[@]}"
done
for path in "sys/applemedia/$plugin" "${transport[@]}"; do
    name=${path##*/}
    lipo -create {arm64,x86_64}/"$path" -output "$name"
    archs=$(lipo -archs "$name")
    read -r -a slices <<< "$archs"
    [[ ${slices[*]} == 'arm64 x86_64' || ${slices[*]} == 'x86_64 arm64' ]]
    otool -arch all -L "$name"
    if [[ $name == "$plugin" ]]; then mv "$name" "$apple"; else mv "$name" "$dest/"; fi
done
