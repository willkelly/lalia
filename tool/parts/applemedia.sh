#!/bin/bash
# Replace just the Mac SDK's applemedia plugin. vtdec uses GL, but Lalia
# consumes ordinary Core Video buffers and needs no Vulkan textures.
#
#     bash tool/parts/applemedia.sh PREFIX [OFFLINE_ARCHIVES]
#
# PREFIX is a private copy made by player-libs.sh, never an installed SDK.
set -euo pipefail
[[ $(uname -s) == Darwin ]]
prefix=$(cd "$1" && pwd -P)
plugin=libgstapplemedia.dylib
dest=$prefix/lib/gstreamer-1.0/$plugin
[[ -f $dest && ! -L $dest ]]
[[ -d ${TMPDIR:?Expected a build temporary directory} ]]
work=$(mktemp -d "$TMPDIR/applemedia.XXXXXX")
trap 'rm -rf "$work"' EXIT
get() {
    local archive=${2##*/}
    if [[ -n ${offline:-} ]]; then
        cp "$offline/$archive" "$work/$archive"
        (cd "$work" && shasum -a 256 -c - <<< "$1  $archive")
    else
        python3 "$(dirname "$0")/../fetch.py" "$work/$archive" "$1" "$2"
    fi
}
offline=${2:-}
get 4a4e0b7bf84f868378c48f143a7ac3a98923b488a5b74f1a35ba46bc3c43f6b1 \
    https://gstreamer.freedesktop.org/src/gst-plugins-bad/gst-plugins-bad-1.28.9.tar.xz
get 82c6818dc81743c96de3a458f06175776ebfde4081195ea31ea6971838f25e38 \
    https://files.pythonhosted.org/packages/e5/2b/46bda4ef5a7ae4135dbfe27fc0368c44e5a349a897a54fdf2cedb8dcb66e/meson-1.7.2-py3-none-any.whl
cd "$work"
tar xf gst-plugins-bad-1.28.9.tar.xz
export PYTHONPATH=$work/meson-1.7.2-py3-none-any.whl
export MACOSX_DEPLOYMENT_TARGET=14.0
export PKG_CONFIG="$prefix/bin/pkg-config"
export PKG_CONFIG_LIBDIR="$prefix/lib/pkgconfig" PKG_CONFIG_PATH=
"$PKG_CONFIG" --exact-version=1.28.9 gstreamer-1.0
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
        --cross-file "$arch.ini" --buildtype=release --wrap-mode=nofallback \
        -Dc_std=gnu11 -Dauto_features=disabled -Dapplemedia=enabled -Dgl=enabled -Dvulkan=disabled
    # Meson also builds codecparsers as a link dependency. Keep the SDK's
    # copy of that same library for both plugins that use it.
    ninja -C "$arch" -j "${CMAKE_BUILD_PARALLEL_LEVEL:-8}" "sys/applemedia/$plugin"
done
lipo -create {arm64,x86_64}/sys/applemedia/"$plugin" -output "$plugin"
archs=$(lipo -archs "$plugin")
read -r -a slices <<< "$archs"
[[ ${slices[*]} == 'arm64 x86_64' || ${slices[*]} == 'x86_64 arm64' ]]
otool -arch all -L "$plugin"
mv "$plugin" "$dest"
