#!/bin/sh
# Xcode runs this before it signs the app. It adds the Rust library, built
# by cargo at the repository root, for every processor of this build.
set -eu
# Flutter gives Xcode a comma-separated list of base64 definitions. Match
# the entire LALIA_MAC_VOICE=true entry, including on an incremental build.
case ",${DART_DEFINES:-}," in
    *,TEFMSUFfTUFDX1ZPSUNFPXRydWU=,*) voice=1 ;;
    *) voice=0 ;;
esac
if [ "$voice" != "${LALIA_MAC_VOICE:-0}" ]; then
    echo "error: Mac voice must be enabled for both Dart and the runner. Use macos/build-voice.sh." >&2
    exit 1
fi

target=${CARGO_TARGET_DIR:-$PROJECT_DIR/../../target}
case $CONFIGURATION in Debug) profile=debug ;; *) profile=release ;; esac
frameworks=$TARGET_BUILD_DIR/$FRAMEWORKS_FOLDER_PATH
library=$frameworks/liblalia_api.dylib
set --
for arch in $ARCHS; do
    case $arch in
        arm64) set -- "$@" "$target/aarch64-apple-darwin/$profile/liblalia_api.dylib" ;;
        x86_64) set -- "$@" "$target/x86_64-apple-darwin/$profile/liblalia_api.dylib" ;;
        *) echo "error: no Rust library for $arch" >&2; exit 1 ;;
    esac
done
mkdir -p "$frameworks"
films=${LALIA_MAC_FILMS:-0}
film_define=$(printf %s LALIA_MAC_FILMS=true | base64)
case ",${DART_DEFINES:-}," in
    *,"$film_define",*) dart_films=1 ;;
    *) dart_films=0 ;;
esac
if [ "$films" != "$dart_films" ]; then
    echo "error: Mac films must be enabled for both Dart and the runner" >&2
    exit 1
fi
if [ "$films" = 1 ] && [ "$voice" != 1 ]; then
    echo "error: the Mac player requires the voice mixer" >&2
    exit 1
fi
for core in "$@"; do
    symbols=$(nm -gU "$core")
    for name in lalia_take_film_stream lalia_take_picked_sound; do
        case "$symbols" in
            *" _$name"*) endpoint=1 ;;
            *) endpoint=0 ;;
        esac
        if [ "$endpoint" != "$films" ]; then
            echo "error: mac-films must match $name in $core" >&2
            exit 1
        fi
    done
done
lipo -create "$@" -output "$library"
install_name_tool -id @rpath/liblalia_api.dylib "$library"
codesign --force --sign "${EXPANDED_CODE_SIGN_IDENTITY:--}" "$library"

starter=$TARGET_BUILD_DIR/$CONTENTS_FOLDER_PATH/Helpers/lalia-mac-start
number=$TARGET_BUILD_DIR/$UNLOCALIZED_RESOURCES_FOLDER_PATH/lalia-release-number
if [ -n "${LALIA_RELEASE:-}" ] || [ "$films" = 1 ]; then
    mkdir -p "$(dirname "$starter")" "$(dirname "$number")"
    lipo -create "$target/aarch64-apple-darwin/$profile/lalia-mac-start" \
        "$target/x86_64-apple-darwin/$profile/lalia-mac-start" -output "$starter"
    codesign --force --sign "${EXPANDED_CODE_SIGN_IDENTITY:--}" "$starter"
else
    rm -f "$starter"
fi
if [ -n "${LALIA_RELEASE:-}" ]; then
    printf '%s\n' "${LALIA_RELEASE%% *}" > "$number"
else
    rm -f "$number"
fi

# Copy the already signed universal helper unchanged before signing Lalia.
helper=$TARGET_BUILD_DIR/$CONTENTS_FOLDER_PATH/Helpers/lalia-highlight-worker
if [ -n "${LALIA_BUILD_WORKER_SHA256:-}" ]; then
    mkdir -p "$(dirname "$helper")"
    cp "$target/$profile/lalia-highlight-worker" "$helper"
    codesign --verify --strict "$helper"
    sum=$(shasum -a 256 "$helper")
    test "${sum%% *}" = "$LALIA_BUILD_WORKER_SHA256"
    # Joining the slices and signing changes the library's bytes.
    library_sum=$(shasum -a 256 "$library")
    printf '%s\n' "${sum%% *}" "${library_sum%% *}" > "$target/$profile/lalia-highlight-worker.embedded"
else
    rm -f "$helper"
fi

if [ "$films" = 1 ]; then
    python3 -B "$PROJECT_DIR/Runner/embed-player.py" "$LALIA_PLAYER_LIBS" \
        "$TARGET_BUILD_DIR/$EXECUTABLE_PATH" "$frameworks" "$LALIA_FILM_MODULES"
elif [ -d "$frameworks/LaliaPlayer" ]; then
    # This directory belongs only to embed-player.py in this build product.
    rm -rf "$frameworks/LaliaPlayer"
fi

# Keep the weights in Resources for signing. The shared Rust archive looks
# for data/noise beside the executable, so give it a bundle-relative link.
data=$TARGET_BUILD_DIR/$EXECUTABLE_FOLDER_PATH/data
noise=$TARGET_BUILD_DIR/$UNLOCALIZED_RESOURCES_FOLDER_PATH/noise
if [ "$voice" = 1 ]; then
    if [ -L "$data" ] || [ -e "$data" ]; then
        [ "$(readlink "$data")" = ../Resources ] || { echo "error: unexpected MacOS/data" >&2; exit 1; }
    else
        ln -s ../Resources "$data"
    fi
    mkdir -p "$noise"
    for part in enc erb_dec df_dec; do
        file=$LALIA_NOISE_MODEL/$part.onnx
        [ -s "$file" ] || { echo "error: missing noise model: $part.onnx" >&2; exit 1; }
        cp "$file" "$noise/"
    done
elif [ -L "$data" ] && [ "$(readlink "$data")" = ../Resources ]; then
    # A later ordinary build in the same folder must not keep the trial weights.
    rm "$data"
    rm -f "$noise/enc.onnx" "$noise/erb_dec.onnx" "$noise/df_dec.onnx"
    if [ -d "$noise" ]; then rmdir "$noise"; fi
fi
