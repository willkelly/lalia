#!/bin/sh
# Xcode runs this before it signs the app. It adds the Rust library, built
# by cargo at the repository root, for every processor of this build.
set -eu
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
lipo -create "$@" -output "$library"
install_name_tool -id @rpath/liblalia_api.dylib "$library"
codesign --force --sign "${EXPANDED_CODE_SIGN_IDENTITY:--}" "$library"
