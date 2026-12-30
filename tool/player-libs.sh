#!/bin/bash
# Builds what the player needs, so that it works on every system without its
# plug-ins. PLUGINS names the files, one per line:
#
#     tool/player-libs.sh PREFIX app/linux/runner/gst-plugins.txt
#     export PKG_CONFIG_PATH=PREFIX/lib/pkgconfig
#
# PREFIX/bundle/lib is for the app: the libraries of GStreamer, and these
# plug-ins in gstreamer-1.0. The plug-in and subtitles share FFmpeg.
# For kept.sh, everything it reads:
# Made of: tool/fetch.py tool/subtitle-libs.c tool/parts/bluray-dts.patch app/linux/runner/gst-plugins.txt
# Made of: tool/picture-libs.cc app/player/picture_track.h app/player/video_limits.h
set -euo pipefail
tool=$(realpath "$(dirname "$0")")
plugins=$(realpath "$2")
prefix=$(realpath -m "$1")
# Always the same place, because its name ends up in the libraries.
work=$prefix/build
[ ! -e "$work" ] || { echo "FAILED: $work is there already"; exit 1; }
mkdir -p "$work" "$prefix/licenses"
trap 'rm -rf "$work"' EXIT
get() { # SHA-256 URL [MIRROR]
    python3 "$tool/fetch.py" "$work/${2##*/}" "$@"
    echo "$2 SHA-256 $1" >> "$work/sources"
}
gst=https://gstreamer.freedesktop.org/src
buildroot=https://sources.buildroot.net
gentoo=https://distfiles.gentoo.org/distfiles
get 6dbf744f583131a34845cc641e803843766a9ba80ce00378a9043fd6d8d5fb38 \
    $gst/gstreamer/gstreamer-1.28.9.tar.xz $buildroot/gstreamer1/gstreamer-1.28.9.tar.xz
get c1fda668b520e6aef763c0eb962c032c9fe52bce322e8b00c69b4e9e847bddc1 \
    $gst/gst-plugins-base/gst-plugins-base-1.28.9.tar.xz $buildroot/gst1-plugins-base/gst-plugins-base-1.28.9.tar.xz
get e518cd97483706a252e95e60312a22d23dec6f5e7673af6f5bde719c3a9ca7f4 \
    $gst/gst-plugins-good/gst-plugins-good-1.28.9.tar.xz $buildroot/gst1-plugins-good/gst-plugins-good-1.28.9.tar.xz
get 4a4e0b7bf84f868378c48f143a7ac3a98923b488a5b74f1a35ba46bc3c43f6b1 \
    $gst/gst-plugins-bad/gst-plugins-bad-1.28.9.tar.xz
get 4b3df21fa70972a80891d2298cf32c14a62c3db4483d545c7ac018230399186b \
    $gst/gst-libav/gst-libav-1.28.9.tar.xz $buildroot/gst1-libav/gst-libav-1.28.9.tar.xz
get 7ec912ab59af3cc97874c456a56a8ae1eec520c385ec447e8a102b2bd122c90c \
    $gst/orc/orc-0.4.42.tar.xz $gentoo/a6/orc-0.4.42.tar.xz
get 464beb5e7bf0c311e68b45ae2f04e9cc2af88851abb4082231742a74d97b524c \
    https://ffmpeg.org/releases/ffmpeg-8.1.2.tar.xz $gentoo/5f/ffmpeg-8.1.2.tar.xz
get 2dca25c0e0c837ddf00b52011b3f82cac1e4ddd3ad018227806b0c2288864acc \
    https://github.com/libass/libass/releases/download/0.17.5/libass-0.17.5.tar.xz \
    $buildroot/libass/libass-0.17.5.tar.xz
get ac0dcc96c395bc86ff7f86f6b91d8b45bc8c39db775f3f1e73f947a11520737b \
    https://github.com/adah1972/libunibreak/releases/download/libunibreak_8_0_1/libunibreak-8.0.1.tar.gz
get 1020f184046187baa2985dbde38e0691f49c44088bca7a1842b0236c6081dc0a \
    https://github.com/webmproject/libvpx/archive/refs/tags/v1.17.0.tar.gz \
    https://deb.debian.org/debian/pool/main/libv/libvpx/libvpx_1.17.0.orig.tar.gz
xiph=https://downloads.xiph.org/releases
get 5c8253428e181840cd20d41f3ca16557a9cc04bad4a3d04cce84808677fa1061 \
    $xiph/ogg/libogg-1.3.6.tar.xz $gentoo/f6/libogg-1.3.6.tar.xz
get b33cc4934322bcbf6efcbacf49e3ca01aadbea4114ec9589d1b1e9d20f72954b \
    $xiph/vorbis/libvorbis-1.3.7.tar.xz $gentoo/7d/libvorbis-1.3.7.tar.xz
get ebdf77a8f5c0a8f7a9e42323844fa09502b34eb1d1fece7b5f54da41fe2122ec \
    $xiph/theora/libtheora-1.2.0.tar.xz $gentoo/5f/libtheora-1.2.0.tar.xz
# Only inside a player plug-in, for films. The one for voice is that of voice-libs.sh.
get 65c1d2f78b9f2fb20082c38cbe47c951ad5839345876e46941612ee87f9a7ce1 \
    $xiph/opus/opus-1.5.2.tar.gz $gentoo/57/opus-1.5.2.tar.gz
# Films keep their pitch at another speed. Version and options of tool/linux-runtime.scm.
get af050313ee63bc18b35b2e064e5dce05b276aaf6d1aa2b8a82ced1fe2f8028e9 \
    https://breakfastquay.com/files/releases/rubberband-4.0.0.tar.bz2 $gentoo/a6/rubberband-4.0.0.tar.bz2
# The Meson of Ubuntu 22.04 is too old for GStreamer.
get 82c6818dc81743c96de3a458f06175776ebfde4081195ea31ea6971838f25e38 \
    https://files.pythonhosted.org/packages/e5/2b/46bda4ef5a7ae4135dbfe27fc0368c44e5a349a897a54fdf2cedb8dcb66e/meson-1.7.2-py3-none-any.whl \
    https://mirrors.tuna.tsinghua.edu.cn/pypi/web/packages/e5/2b/46bda4ef5a7ae4135dbfe27fc0368c44e5a349a897a54fdf2cedb8dcb66e/meson-1.7.2-py3-none-any.whl
cd "$work"
for archive in *.tar.*; do tar xf "$archive"; done
export PKG_CONFIG_PATH=$prefix/lib/pkgconfig PYTHONPATH=$work/meson-1.7.2-py3-none-any.whl

static=(--prefix="$prefix" --libdir="$prefix/lib" --disable-shared --enable-static --with-pic)
(cd libunibreak-8.0.1 && ./configure "${static[@]}" && make -j"$(nproc)" install)
(cd libogg-1.3.6 && ./configure "${static[@]}" && make -j"$(nproc)" install)
(cd libvorbis-1.3.7 && ./configure "${static[@]}" --disable-examples --disable-docs && make -j"$(nproc)" install)
(cd libtheora-1.2.0 && ./configure "${static[@]}" --disable-examples --disable-doc --disable-spec && make -j"$(nproc)" install)
(cd opus-1.5.2 && ./configure "${static[@]}" --disable-doc --disable-extra-programs && make -j"$(nproc)" install)
(cd libvpx-1.17.0 && ./configure --prefix="$prefix" --target=x86_64-linux-gcc --enable-pic --disable-shared --enable-static \
    --disable-examples --disable-tools --disable-docs --disable-unit-tests && make -j"$(nproc)" install)
# Only what the player uses, all of it FFmpeg's own code under the LGPL.
# Distinct SONAMEs and symbol versions even if the system loads its own
# FFmpeg. gst-libav asks pkg-config for the ordinary module names.
(cd ffmpeg-8.1.2 && ./configure --prefix="$prefix" --enable-pic --enable-shared --disable-static --build-suffix=-lalia \
    --disable-programs --disable-doc --disable-avdevice \
    --disable-autodetect --disable-network --disable-everything \
    --enable-decoder=h264,hevc,vc1,mpeg4,mpeg2video,aac,ac3,eac3,flac,mp2float,mp3,dca,truehd,subrip,ass,ssa,webvtt,movtext,pgssub,dvdsub \
    && make -j"$(nproc)" VERSION_SCRIPT_POSTPROCESS_CMD='sed s/^LIB/LALIA_LIB/' install)
for pc in "$prefix"/lib/pkgconfig/lib*-lalia.pc; do
    ln -s "${pc##*/}" "${pc%-lalia.pc}.pc"
done

meson_install() { # SOURCE [OPTION...]
    python3 -m mesonbuild.mesonmain setup "$1-build" "$1" --prefix="$prefix" --libdir=lib --buildtype=release \
        --wrap-mode=nodownload --auto-features=disabled "${@:2}"
    ninja -C "$1-build" install
}
meson_install orc-0.4.42 --default-library=static -Dorc-test=disabled -Dtools=enabled
# Its own Fourier transform and resampler, so it needs no other library. It goes into the app itself.
meson_install rubberband-4.0.0 --default-library=static -Dfft=builtin -Dresampler=builtin \
    -D{cmdline,ladspa,lv2,vamp,jni,tests}=disabled
meson_install libass-0.17.5 --default-library=static -Dfontconfig=enabled -Dasm=enabled -Dlibunibreak=enabled
# The other codecs stay private to the plug-in that holds them. A static library
# does not know what it needs, so pkg-config says that too.
export PKG_CONFIG="pkg-config --static" LDFLAGS="-Wl,--exclude-libs,ALL"
meson_install gstreamer-1.28.9 -Dregistry=true -Dtools=disabled
meson_install gst-plugins-base-1.28.9 -Dorc=enabled -Dtools=disabled \
    -D{app,videoconvertscale,audioconvert,audioresample,volume,ogg,theora,vorbis,opus}=enabled
meson_install gst-plugins-good-1.28.9 -Dorc=enabled -D{audioparsers,autodetect,avi,isomp4,matroska,pulse,vpx}=enabled
git -C gst-plugins-bad-1.28.9 -c core.autocrlf=false -c core.eol=lf apply "$tool/parts/bluray-dts.patch"
sha256sum -c - <<<"0137eed8169edc7ff2e03804d11cbf5fd872cc153308cc1ec600d5e821f30343  gst-plugins-bad-1.28.9/gst/mpegtsdemux/tsdemux.c"
meson_install gst-plugins-bad-1.28.9 -D{mpegtsdemux,videoparsers}=enabled
meson_install gst-libav-1.28.9

bundle=$prefix/bundle/lib
mkdir -p "$bundle/gstreamer-1.0"
while read -r plugin || [ -n "$plugin" ]; do
    install -m 644 "$prefix/lib/gstreamer-1.0/$plugin" "$bundle/gstreamer-1.0/"
    patchelf --set-rpath '$ORIGIN/..' "$bundle/gstreamer-1.0/$plugin"
done < "$plugins"
# Each library of GStreamer and FFmpeg that one of them or the player needs, and what that one needs.
todo=(libgst{app,video,audio,pbutils,tag}-1.0.so.0)
for plugin in "$bundle"/gstreamer-1.0/*.so; do todo+=($(patchelf --print-needed "$plugin")); done
while [ ${#todo[@]} -gt 0 ]; do
    name=${todo[0]} todo=("${todo[@]:1}")
    case $name in
        # Every system with GTK 3 and sound has these.
        libc.so.6|libm.so.6|libmvec.so.1|libz.so.1) ;;
        libglib-2.0.so.0|libgobject-2.0.so.0|libgmodule-2.0.so.0|libpulse.so.0) ;;
        libgst*|libav*-lalia.so.*|libsw*-lalia.so.*)
            [ ! -e "$bundle/$name" ] || continue
            install -m 644 "$prefix/lib/$name" "$bundle/"
            patchelf --set-rpath '$ORIGIN' "$bundle/$name"
            todo+=($(patchelf --print-needed "$bundle/$name")) ;;
        *) echo "FAILED: $name is neither ours nor known as a part of the system"; exit 1 ;;
    esac
done
strip --strip-unneeded "$bundle"/*.so.* "$bundle"/gstreamer-1.0/*.so
# Link every libass object against this desktop's four text libraries.
# Resolve all imports now, using the stripped FFmpeg that will ship.
text=$(pkg-config --libs fontconfig freetype2 fribidi harfbuzz)
cc "$tool/subtitle-libs.c" -I"$prefix/include" -L"$prefix/lib" -Wl,-z,now \
    -Wl,--whole-archive "$prefix/lib/libass.a" -Wl,--no-whole-archive \
    -lunibreak -lavcodec-lalia -lavutil-lalia $text -lm \
    -o subtitle-libs
LD_LIBRARY_PATH="$bundle" LD_BIND_NOW=1 ./subtitle-libs
clang++ -std=c++17 "$tool/picture-libs.cc" $(pkg-config --cflags --libs gstreamer-1.0) -o picture-libs
GST_PLUGIN_PATH_1_0= GST_PLUGIN_SYSTEM_PATH_1_0= GST_REGISTRY_1_0="$work/registry.bin" \
    LD_LIBRARY_PATH="$bundle" LD_BIND_NOW=1 ./picture-libs "$bundle"/gstreamer-1.0/*.so
# desktop_notices.py passes these texts and places on with the app.
rm -f "$prefix/licenses/SOURCES.txt"
for archive in *.tar.*; do
    library=$(tar tf "$archive" | sed -n '1s|/.*||p')
    mkdir -p "$prefix/licenses/$library"
    (cd "$library" && find . -maxdepth 1 -type f \( -name 'LICENSE*' -o -name LICENCE -o -name 'COPYING*' -o -name PATENTS -o -name 'AUTHORS*' \) \
        -exec cp {} "$prefix/licenses/$library" \;)
    # Built without its GPL parts and without version 3, FFmpeg has only the LGPL 2.1.
    case $library in
        ffmpeg-*) rm "$prefix/licenses/$library"/COPYING.{GPLv2,GPLv3,LGPLv3} ;;
        gst-plugins-bad-*)
            cp "$library"/gst-libs/gst/codecparsers/dboolhuff.{AUTHORS,LICENSE,PATENTS} "$prefix/licenses/$library/" ;;
    esac
    [ -n "$(ls "$prefix/licenses/$library")" ] || { echo "FAILED: $library has no license text"; exit 1; }
    echo "$library: $(grep -F "/$archive " sources)" >> "$prefix/licenses/SOURCES.txt"
done
