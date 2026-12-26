#!/bin/bash
# Synthetic mono sound only. No app, audio endpoint or user files.
# Libraries: tool/voice-libs.sh
set -euo pipefail
libs=$(cygpath -m "$1")
export PKG_CONFIG_PATH="$libs/lib/pkgconfig"
export PKG_CONFIG="$libs/bin/pkgconf.exe"
tool/noise-model.sh target/model
cmake -S tool/parts/sound -B target/sound -DCMAKE_BUILD_TYPE=Release
cmake --build target/sound --config Release --target noise_compare
mkdir target/synthetic
cd target/synthetic
../sound/Release/noise_compare.exe ../model/noise
sha256sum *.f32 blocks.txt ../model/noise/*.onnx
