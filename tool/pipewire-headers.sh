#!/bin/bash
# lalia-share does not compile with the PipeWire headers of Ubuntu 22.04
# (0.3.48). This puts newer ones into PREFIX. The program still links the
# library of the system and runs with 0.3.48:
#
#     tool/pipewire-headers.sh PREFIX
#     export PKG_CONFIG_PATH=PREFIX/lib/pkgconfig
#     cargo build --release --locked -p lalia-screen --bin lalia-share --features capture,drawn
#
# It also needs bzip2, libpipewire-0.3-dev and libclang-dev of the system.
set -euo pipefail
prefix=$(realpath -m "$1")
work=$prefix/build
mkdir -p "$work" "$prefix/include" "$prefix/lib/pkgconfig" "$prefix/licenses/pipewire-0.3.65"
trap 'rm -rf "$work"' EXIT
# Debian's copy of the release, because that file stays the same.
source=https://deb.debian.org/debian/pool/main/p/pipewire/pipewire_0.3.65.orig.tar.bz2
sum=c78c95cdff2774418f0a9468e94a1b2800761d322f13104df6501e1a0dc92558
python3 "$(dirname "$0")/fetch.py" "$work/source.tar.bz2" "$sum" "$source" \
    https://mirrors.kernel.org/debian/pool/main/p/pipewire/pipewire_0.3.65.orig.tar.bz2
tar xjf "$work/source.tar.bz2" -C "$work" --strip-components=1
cp -r "$work/spa/include/spa" "$prefix/include/"
(cd "$work/src" && find pipewire -name '*.h' -exec cp --parents {} "$prefix/include" \;)
sed -e 's/@PIPEWIRE_VERSION_MAJOR@/0/' -e 's/@PIPEWIRE_VERSION_MINOR@/3/' \
    -e 's/@PIPEWIRE_VERSION_MICRO@/65/' -e 's/@PIPEWIRE_API_VERSION@/"0.3"/' \
    "$work/src/pipewire/version.h.in" > "$prefix/include/pipewire/version.h"
# Some of their functions are inline, so they end up in the program.
cp "$work/COPYING" "$prefix/licenses/pipewire-0.3.65/"
echo "pipewire-0.3.65: $source SHA-256 $sum" > "$prefix/licenses/SOURCES.txt"
cat > "$prefix/lib/pkgconfig/libspa-0.2.pc" <<EOF
Name: libspa
Description: headers only
Version: 0.2
Cflags: -I$prefix/include -D_REENTRANT
EOF
cat > "$prefix/lib/pkgconfig/libpipewire-0.3.pc" <<EOF
Name: libpipewire
Description: newer headers for the library of the system
Version: 0.3.65
Requires: libspa-0.2
Libs: -lpipewire-0.3
EOF
