#!/bin/bash
# The same pinned sources and notices as the Linux player. The desktop
# CMake build compiles these into the private subtitle library.
set -euo pipefail
prefix=$(cd "$1" && pwd -P)
work=$(mktemp -d "${TMPDIR:-${TEMP:?}}/renderer.XXXXXX")
trap 'rm -rf "$work"' EXIT
fetch() {
    local file=${2##*/}
    if [[ -n ${3:-} ]]; then
        cp "$3/$file" "$work/$file"
        (cd "$work" && shasum -a 256 -c - <<<"$1  $file")
    else
        python3 "$(dirname "$0")/../fetch.py" "$work/$file" "$1" "$2"
    fi
    tar xf "$work/$file" -C "$work"
}
fetch 2dca25c0e0c837ddf00b52011b3f82cac1e4ddd3ad018227806b0c2288864acc \
    https://github.com/libass/libass/releases/download/0.17.5/libass-0.17.5.tar.xz "${2:-}"
fetch ac0dcc96c395bc86ff7f86f6b91d8b45bc8c39db775f3f1e73f947a11520737b \
    https://github.com/adah1972/libunibreak/releases/download/libunibreak_8_0_1/libunibreak-8.0.1.tar.gz "${2:-}"
mkdir "$prefix/renderer"
for name in libass-0.17.5 libunibreak-8.0.1; do
    notices="$prefix/subtitle-licenses/$name"
    mkdir -p "$notices"
    find "$work/$name" -maxdepth 1 -type f \
        \( -name 'LICENSE*' -o -name LICENCE -o -name 'COPYING*' -o -name PATENTS -o -name 'AUTHORS*' \) \
        -exec cp {} "$notices" \;
done
mv "$work/libass-0.17.5/libass" "$prefix/renderer/ass"
mv "$work/libunibreak-8.0.1/src" "$prefix/renderer/unibreak"
