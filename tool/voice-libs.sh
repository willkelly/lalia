#!/bin/bash
# Builds the libraries for voice, which most systems lack, into PREFIX, on Linux,
# Windows (Git Bash, Visual Studio) and macOS. They are static, so they end up
# inside the app. On a Mac, ARCH is the processor to build for:
#
#     tool/voice-libs.sh PREFIX [arm64|x86_64]
#     export PKG_CONFIG_PATH=PREFIX/lib/pkgconfig
#
# Windows has no pkg-config: there it is PREFIX/bin/pkgconf.exe.
# For kept.sh, everything it reads:
# Made of: tool/fetch.py tool/echo-factory.sh tool/rnnoise.cmake backend/voice/echo_factory.cc backend/voice/echo_factory.h
set -euo pipefail
tool=$(cd "$(dirname "$0")" && pwd)
mkdir -p "$1"
prefix=$(cd "$1" && pwd)
system=$(uname -s)
case $system in
    # Programs of Windows do not know the paths of Git Bash.
    MINGW*) system=Windows prefix=$(cygpath -m "$prefix") ;;
esac
# Always the same place, because its name ends up in the libraries.
work=$prefix/build
mkdir -p "$work"
trap 'rm -rf "$work"' EXIT
get() { # SHA-256 URL MIRROR
    python3 "$tool/fetch.py" "$work/${2##*/}" "$1" "$2" "$3"
    echo "$2 SHA-256 $1" >> "$work/sources"
}
# The versions of tool/linux-runtime.scm: voice-libs-test.py compares them.
get 6ffcb593207be92584df15b32466ed64bbec99109f007c82205f0194572411a1 \
    https://downloads.xiph.org/releases/opus/opus-1.6.1.tar.gz \
    https://distfiles.gentoo.org/distfiles/cb/opus-1.6.1.tar.gz
# The version that the last one names itself.
get f50e5ac311a81382da7fa75b97310e4b9006474f9560ac46f54a9967f07d4ae3 \
    https://github.com/abseil/abseil-cpp/releases/download/20240722.0/abseil-cpp-20240722.0.tar.gz \
    https://distfiles.alpinelinux.org/distfiles/v3.21/abseil-cpp-20240722.0.tar.gz
get ae9302824b2038d394f10213cab05312c564a038434269f11dbf68f511f9f9fe \
    https://freedesktop.org/software/pulseaudio/webrtc-audio-processing/webrtc-audio-processing-2.1.tar.xz \
    https://distfiles.gentoo.org/distfiles/8e/webrtc-audio-processing-2.1.tar.xz
# The Meson of Ubuntu 22.04 is too old for the last one.
get 82c6818dc81743c96de3a458f06175776ebfde4081195ea31ea6971838f25e38 \
    https://files.pythonhosted.org/packages/e5/2b/46bda4ef5a7ae4135dbfe27fc0368c44e5a349a897a54fdf2cedb8dcb66e/meson-1.7.2-py3-none-any.whl \
    https://mirrors.tuna.tsinghua.edu.cn/pypi/web/packages/e5/2b/46bda4ef5a7ae4135dbfe27fc0368c44e5a349a897a54fdf2cedb8dcb66e/meson-1.7.2-py3-none-any.whl
get 90fce4b00b9ff24c08dbfe31b82ffd43bae383d85c5535676d28b0a2b11c0d37 \
    https://github.com/xiph/rnnoise/releases/download/v0.2/rnnoise-0.2.tar.gz \
    https://sources.buildroot.net/rnnoise/rnnoise-0.2.tar.gz
if [ $system = Windows ]; then
    get e7906bb5ec1d0d074e397466075a8545f1c50cb11710768644f222ba8acebc7f \
        https://files.pythonhosted.org/packages/e2/53/37ee781984b17e16c9b09726c438a327b242721166213411623814b89ddf/pkgconf-3.0.7.post0-py3-none-win_amd64.whl \
        https://mirrors.tuna.tsinghua.edu.cn/pypi/web/packages/e2/53/37ee781984b17e16c9b09726c438a327b242721166213411623814b89ddf/pkgconf-3.0.7.post0-py3-none-win_amd64.whl
fi
cd "$work"
for archive in *.tar.*; do cmake -E tar xf "$archive"; done
export MACOSX_DEPLOYMENT_TARGET=${MACOSX_DEPLOYMENT_TARGET:-14.0}
common=(-DCMAKE_BUILD_TYPE=Release -DCMAKE_POSITION_INDEPENDENT_CODE=ON
    -DCMAKE_INSTALL_PREFIX="$prefix" -DCMAKE_INSTALL_LIBDIR=lib)
webrtc=()
case $system in
    # CMake finds Visual Studio by itself.
    Windows)
        python3 -m zipfile -e pkgconf-*.whl pkgconf
        mkdir -p "$prefix/bin"
        cp pkgconf/pkgconf/.bin/* "$prefix/bin/"
        export PKG_CONFIG=$prefix/bin/pkgconf.exe
        # Two of its files name fields as only C++20 may; other compilers let them.
        webrtc+=(--vsenv -Dcpp_std=c++20) ;;
    Darwin)
        arch=${2:-$(uname -m)}
        common+=(-G Ninja -DCMAKE_OSX_ARCHITECTURES="$arch"
            -DCMAKE_SYSTEM_NAME=Darwin -DCMAKE_SYSTEM_PROCESSOR="$arch")
        cat > mac.ini <<END
[binaries]
c = ['clang', '-arch', '$arch']
cpp = ['clang++', '-arch', '$arch']
ar = 'ar'
strip = 'strip'
pkg-config = 'pkg-config'
[host_machine]
system = 'darwin'
cpu_family = '${arch/arm64/aarch64}'
cpu = '$arch'
endian = 'little'
END
        webrtc+=(--cross-file mac.ini) ;;
    *) common+=(-G Ninja) ;;
esac
library() { # SOURCE [OPTION...]
    local source=$1
    shift
    cmake -S "$source" -B "$source-build" "${common[@]}" "$@"
    cmake --build "$source-build" --config Release --parallel --target install
}
library opus-1.6.1
library abseil-cpp-20240722.0 -DCMAKE_CXX_STANDARD=17 -DABSL_PROPAGATE_CXX_STD=ON
# Its headers must mean the same to C++17 and C++20: 2 would let each choose.
options=$prefix/include/absl/base/options.h
grep -q '^#define ABSL_OPTION_USE_STD_' "$options"
! grep -E '^#define ABSL_OPTION_USE_STD_[A-Z_]+ 2' "$options" || exit 1
cp "$tool/rnnoise.cmake" rnnoise-0.2/CMakeLists.txt
library rnnoise-0.2
# A static library has to name the frameworks of macOS that its parts need.
base=webrtc-audio-processing-2.1/webrtc/rtc_base/meson.build
sed 's/^    link_with: libbase$/    link_with: libbase, dependencies: base_os_deps/' $base > base.new
grep -q 'dependencies: base_os_deps$' base.new
mv base.new $base
"$tool/echo-factory.sh" webrtc-audio-processing-2.1 "$tool/../backend/voice"
export PYTHONPATH=$work/meson-1.7.2-py3-none-any.whl
meson=(python3 -m mesonbuild.mesonmain)
"${meson[@]}" setup webrtc webrtc-audio-processing-2.1 --prefix="$prefix" --libdir=lib \
    -Dpkg_config_path="$prefix/lib/pkgconfig" --buildtype=release --default-library=static \
    --wrap-mode=nodownload ${webrtc[@]+"${webrtc[@]}"}
# -k 0 shows every error at once.
"${meson[@]}" compile -C webrtc --ninja-args=-k,0
"${meson[@]}" install -C webrtc --no-rebuild
# These texts and places must go with every app that has the libraries in it.
rm -f "$prefix/licenses/SOURCES.txt"
for library in opus-1.6.1 abseil-cpp-20240722.0 webrtc-audio-processing-2.1 rnnoise-0.2; do
    texts=$(cd "$library" && find . -type f \( -name 'LICENSE*' -o -name COPYING -o -name PATENTS -o -name AUTHORS \))
    [ -n "$texts" ] || { echo "FAILED: $library has no license text" >&2; exit 1; }
    mkdir -p "$prefix/licenses/$library"
    tar cf - -C "$library" -T - <<< "$texts" | tar xf - -C "$prefix/licenses/$library"
    echo "$library: $(grep -F "/$library.tar." sources)" >> "$prefix/licenses/SOURCES.txt"
done
