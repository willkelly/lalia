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
if [[ $(uname -s) == Darwin ]]; then
    echo "== coreaudio_check (synthetic)"
    if cmake --build target/sound --config Release --target coreaudio_check; then
        target/sound/bin/coreaudio_check || status=1
    else
        status=1
    fi
elif [[ ${RUNNER_OS:-} == Windows || $(uname -s) == MINGW* ]]; then
    echo "== wasapi_check (synthetic)"
    if cmake --build target/sound --config Release --target wasapi_check; then
        target/sound/bin/wasapi_check.exe || status=1
    else
        status=1
    fi
fi
cmake --build target/sound --config Release
echo "== runner_check"
target/sound/bin/runner_check || status=1
echo "== settings_check"
target/sound/bin/settings_check || status=1
echo "== rules_check"
target/sound/bin/rules_check 1 600 || status=1
echo "== apm_test"
target/sound/bin/apm_test || status=1
echo "== engine_test"
target/sound/bin/engine_test || status=1
echo "== Rust"
RUSTFLAGS="-L native=$libs/lib" cargo test --release --locked -p lalia-voice \
    --features opus,strong,lalia-node/bundled-sqlite --no-fail-fast || status=1
exit $status
