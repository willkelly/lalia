#!/bin/bash
# Whether GStreamer's own packages play every format that Lalia promises, with
# the plug-ins of our player and no others, and whether our code compiles here.
# No screen and no loudspeaker. See .github/workflows/part.yml.
# Libraries: tool/parts/player-libs.sh
set -euo pipefail
libs=$1 kind=()
if [[ $(uname -s) == MINGW* ]]; then
    libs=$(cygpath -m "$libs")
    export PATH="$(cygpath -u "$libs")/bin:$PATH"
    # Clang of Visual Studio. Microsoft's compiler does not know g_autoptr.
    kind=(-T ClangCL "-DLALIA_WINDOWS_FILMS=${LALIA_WINDOWS_FILMS:-OFF}")
fi
export PKG_CONFIG=$libs/bin/pkg-config PKG_CONFIG_PATH=$libs/lib/pkgconfig
bin=$PWD/target/player/bin status=0
cmake -S tool/parts/player -B target/player ${kind[@]+"${kind[@]}"} -DLIBS="$libs" \
    -DCMAKE_BUILD_TYPE=Release -DCMAKE_RUNTIME_OUTPUT_DIRECTORY="$bin" \
    -DCMAKE_RUNTIME_OUTPUT_DIRECTORY_RELEASE="$bin"
cmake --build target/player --config Release
echo "== films"
"$bin/player_probe" app/linux/runner/gst-plugins.txt "$libs/lib/gstreamer-1.0" "$libs/lib/lalia-plugins" \
    tool/parts/player/films/* || status=1
echo "== tempo"
"$bin/tempo_check" 1 12 || status=1
exit $status
