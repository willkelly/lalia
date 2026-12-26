#!/bin/bash
# Our own sound code, with its tests, on this system. No microphone and no
# loudspeaker. See .github/workflows/part.yml.
# Libraries: tool/voice-libs.sh
set -euo pipefail
libs=$1
export PKG_CONFIG_PATH=$libs/lib/pkgconfig
export LALIA_NOISE_MODEL=$libs/../noise/noise
[ -d "$LALIA_NOISE_MODEL" ] || tool/noise-model.sh "$libs/../noise"
if [ -x "$libs/bin/pkgconf.exe" ]; then export PKG_CONFIG=$libs/bin/pkgconf.exe; fi
status=0
cmake -S tool/parts/sound -B target/sound -DCMAKE_BUILD_TYPE=Release \
    -DCMAKE_RUNTIME_OUTPUT_DIRECTORY_RELEASE="$PWD/target/sound/bin"
cmake --build target/sound --config Release
echo "== apm_test"
target/sound/bin/apm_test || status=1
echo "== engine_test"
target/sound/bin/engine_test || status=1
echo "== Rust"
RUSTFLAGS="-L native=$libs/lib" cargo test --release --locked -p lalia-voice \
    --features opus,strong,lalia-node/bundled-sqlite --no-fail-fast || status=1
exit $status
