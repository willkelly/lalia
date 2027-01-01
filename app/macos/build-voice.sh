#!/bin/bash
# Private trial. From app: LALIA_MAC_VOICE=1 bash macos/build-voice.sh --release
# Stage tool/voice-libs.sh, the opus,strong static archive and the three
# files of tool/noise-model.sh for the same build before invoking Flutter.
# With LALIA_MAC_FILMS=1 run tool/parts/player-libs.sh. Compile the core
# with mac-films and set FLUTTER_ROOT to the pinned Flutter SDK.
set -euo pipefail
if [[ ${LALIA_MAC_VOICE:-} != 1 ]]; then
    echo "Set LALIA_MAC_VOICE=1 for the Mac voice trial" >&2
    exit 1
fi
: "${LALIA_VOICE_LIBS:?Set the prefix of tool/voice-libs.sh}"
: "${LALIA_VOICE_ARCHIVE:?Set the path of liblalia_voice.a}"
: "${LALIA_NOISE_MODEL:?Set the directory of the three ONNX files}"
for path in "$LALIA_VOICE_LIBS" "$LALIA_VOICE_ARCHIVE" "$LALIA_NOISE_MODEL"; do
    if [[ $path != /* ]]; then
        echo "Use absolute paths for the staged Mac voice files" >&2
        exit 1
    fi
done

# Like tool/parts/sound. Resolve the static dependencies (including Apple's
# frameworks) from this prefix alone, before Xcode plans the build.
flags() {
    PKG_CONFIG_PATH= PKG_CONFIG_LIBDIR="$LALIA_VOICE_LIBS/lib/pkgconfig" \
        pkg-config --static "$1" 'webrtc-audio-processing-2 >= 2.1' absl_base 'opus >= 1.5' rnnoise
}
cflags=$(flags --cflags)
libs=$(flags --libs)
archs=$(lipo -archs "$LALIA_VOICE_ARCHIVE")

# xcodebuild reads this for the lifetime of the command. No option is
# written to the project, the scheme or a developer's Xcode preferences.
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
export XCODE_XCCONFIG_FILE="$work/Voice.xcconfig"
cat > "$XCODE_XCCONFIG_FILE" <<EOF
ARCHS = $archs
LALIA_BUILD_WORKER_SHA256 = ${LALIA_BUILD_WORKER_SHA256:-}
LALIA_RELEASE = ${LALIA_RELEASE:-}
LALIA_MAC_VOICE = 1
LALIA_VOICE_ARCHIVE = $LALIA_VOICE_ARCHIVE
LALIA_VOICE_CFLAGS = $cflags
LALIA_VOICE_LIBS_FLAGS = $libs
LALIA_NOISE_MODEL = $LALIA_NOISE_MODEL
EOF
case ${LALIA_MAC_FILMS:-0} in
    0) ;;
    1)
        set -- "$@" --dart-define=LALIA_MAC_FILMS=true
        : "${LALIA_PLAYER_LIBS:?Set the extracted GStreamer and Rubber Band prefix}"
        : "${FLUTTER_ROOT:?Set the root of the pinned Flutter SDK}"
        engine="$FLUTTER_ROOT/bin/cache/artifacts/engine/darwin-x64"
        frameworks=("$engine"/FlutterMacOS.xcframework/macos-*/FlutterMacOS.framework)
        [[ ${#frameworks[@]} == 1 && -d ${frameworks[0]} ]] || {
            echo "Expected one cached macOS Flutter framework under $engine" >&2
            exit 1
        }
        cmake -S macos/FilmRunner -B "$work/player" -DCMAKE_BUILD_TYPE=Release \
            -DCMAKE_OSX_DEPLOYMENT_TARGET=14.0 -DCMAKE_OSX_ARCHITECTURES="${archs// /;}" \
            -DLALIA_MAC_FILMS=ON -DLIBS="$LALIA_PLAYER_LIBS" -DFLUTTER_MACOS="${frameworks[0]}"
        cmake --build "$work/player" --parallel "${CMAKE_BUILD_PARALLEL_LEVEL:-8}"
        checks="$PWD/../target/player/bin"
        mkdir -p "$checks"
        cp "$work/player"/{picture_libs,subtitle_libs,subtitle_text_check,subtitle_layer_check,film_check} "$checks"
        cat >> "$XCODE_XCCONFIG_FILE" <<EOF
LALIA_MAC_FILMS = 1
LALIA_PLAYER_LIBS = $LALIA_PLAYER_LIBS
ENABLE_DEBUG_DYLIB = NO
#include "player/Film.xcconfig"
EOF
        ;;
    *) echo "Use LALIA_MAC_FILMS=0 or 1" >&2; exit 1 ;;
esac
flutter build macos "$@" --dart-define=LALIA_MAC_VOICE=true
