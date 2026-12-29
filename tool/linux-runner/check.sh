#!/bin/bash
# Do the C++ files of the Linux runner compile with the compiler of the download?
#
#   FLUTTER_ENGINE=FLUTTER/bin/cache/artifacts/engine/linux-x64 tool/linux-runner/check.sh
#
# Needs docker and the image of the Dockerfile beside this, and no network. It only reads
# the files: nothing is optimised or linked, so a missing symbol stays unseen.
# The full build also checks Flutter's plugins and the media files named below.
set -euo pipefail
root=$(cd "$(dirname "$0")/../.." && pwd)
if [ -z "${LALIA_RUNNER_CHECK:-}" ]; then
  headers=${FLUTTER_ENGINE:?the folder of the Flutter SDK that holds flutter_linux}
  [ -d "$headers/flutter_linux" ] || { echo "no flutter_linux in $headers" >&2; exit 1; }
  exec docker run --rm --pull never --network none -v "$root:/src:ro" -v "$headers:/engine:ro" \
    lalia-runner-check bash /src/tool/linux-runner/check.sh
fi
cd "$root/app/linux"
# The flags below stand for these lines.
for line in 'PUBLIC cxx_std_17)' 'PRIVATE -Wall -Werror)' '"$<$<NOT:$<CONFIG:Debug>>:NDEBUG>")'; do
  grep -qF -- "$line" CMakeLists.txt || { echo "CMakeLists.txt no longer says: $line" >&2; exit 1; }
done
id=$(sed -n 's/^set(APPLICATION_ID "\(.*\)")$/\1/p' CMakeLists.txt)
gtk=$(pkg-config --cflags gtk+-3.0)
clang++ --version | head -1
passed=0 failed=0
# CMake adds sources in several places, including libraries and target_sources.
# Check new files by default, even before they reach a target.
shopt -s dotglob
for source in runner/*.cc; do
  file=${source#runner/}
  case "$file" in
    *_test.cc) continue ;;
    media_sink.cc|player_channel.cc|video_texture.cc) continue ;; # GStreamer
    video_draw.cc|video_frame.cc|video_probe.cc) continue ;; # GStreamer, checked by tool/gpu-check
    app_sound.cc|pulse_sound.cc) continue ;; # PulseAudio
    screen_awake.cc) continue ;; # generated Wayland idle-inhibit-client.h
  esac
  # $gtk is a list of flags.
  if clang++ -std=gnu++17 -Wall -Werror -fsyntax-only -I. -I/engine -DNDEBUG "-DAPPLICATION_ID=\"$id\"" \
    -I../../backend/voice -DLALIA_VOICE_GLIB \
    "-DLALIA_LAUNCH_KEYS=\"$(paste -sd: runner/launch-keys.txt)\"" $gtk "$source"; then
    passed=$((passed + 1)); echo "ok $file"
  else
    failed=$((failed + 1)); echo "NOT OK $file"
  fi
done
# landing_tests.py reads this number.
echo "# pass $passed"
[ "$failed" = 0 ]
