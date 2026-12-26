# Private macOS film trial

Off by default. Use `--features mac-films` on **lalia-api** and
`-DLALIA_MAC_FILMS=ON` in the native build together. No project, plugin
registrant or Dart app changes are needed for the checks below.

## Window integration

Include `app/macos/Films.cmake` with `LIBS` set to the absolute extracted
prefix from `tool/parts/player-libs.sh` (GStreamer runtime and devel
1.28.9, Rubber Band 4.0.0). When enabled, call `lalia_add_films(target)`
on the Objective-C++ runner target. Supply the Flutter framework,
`Runner/LaliaTexture.{h,m}` from `95f598033` (ARC), and the window's
single copy of `app/linux/runner/media_bus.cc`. The fragment links the
player and sink. It does not install, sign or relocate the SDK.

In the window's Objective-C++ owner, under `#ifdef LALIA_MAC_FILMS`:

```objc
films = [[LaliaFilms alloc] initWithMessenger:messenger
                                    registry:registry
                                       audio:bus
                                        take:takeFilmStream
                                     plugins:pluginDirectory];
```

`bus` is the `std::shared_ptr<MediaBus>` already used by voice, with its
wake callback in place. Keep that callback safe after view destruction.
Resolve `lalia_take_film_stream` in the same loaded core as Dart and keep
the module loaded until process exit. Never use the fd export here. Pass
the absolute directory containing the allowlisted `.dylib` plugins;
the corresponding SDK dylibs must resolve inside the staged application.
Initialize the player once during startup, before unrelated workers can
change the process environment. Route `lalia/window`'s Boolean `awake`
argument to `[films setAwake:on]` and return nil. Call `[films close]`
on the main thread before detaching the engine. Shutdown interrupts
outstanding reads and unregisters the textures; workers can finish later.

`ChannelPlayerDevice`, `MyFilm` and `RoomFilm` already speak these channels.
Keep the voice trial enabled for joining rooms. The player never asks
for a filesystem path. The Linux policy here is first playable sound and
no subtitle pads or language selector.

## Offline checks for the Mac operator

Use only the isolated build environment, synthetic data and loopback
transport. Run from the exported repository root. `LIBS` must name the
already staged, relocatable SDK; `BUILD` a fresh absolute scratch directory.
All of these, the tool caches, `TMPDIR` and `HOME` must be under the
approved build root. Do not install the framework system-wide. Stop on
missing artifacts, external load paths or any possible device prompt.
No Xcode project or Flutter engine is opened by the native checks.

```bash
set -eu
: "${BUILD:?}" "${LIBS:?}"
caffeinate -i cargo test --offline --locked -p lalia-api --no-default-features \
  --features bundled-sqlite,mac-films --lib film::stream::tests
caffeinate -i cargo test --offline --locked -p lalia-api --no-default-features \
  --features bundled-sqlite,mac-films --test film
caffeinate -i cargo test --offline --locked -p lalia-api --no-default-features \
  --features bundled-sqlite,mac-films --test file_in_place -- \
  the_sender_plays_and_saves_it_from_its_place it_plays_at_once after_a_failed_read
caffeinate -i cargo test --offline --locked -p lalia-api --no-default-features \
  --features bundled-sqlite --test film
caffeinate -i cargo test --offline --locked -p lalia-node --no-default-features \
  --features bundled-sqlite --lib film::tests

export GST_PLUGIN_PATH_1_0='' GST_PLUGIN_SYSTEM_PATH_1_0=''
export GST_REGISTRY_1_0="$BUILD/empty-registry.bin"
for software in ON OFF; do
  out="$BUILD/films-$software"
  caffeinate -i cmake -S app/macos/FilmChecks -B "$out" \
    -DCMAKE_BUILD_TYPE=Release -DLIBS="$LIBS" -DLALIA_MAC_FILMS=ON \
    -DLALIA_FILM_CHECK_SOFTWARE="$software" \
    -DFLUTTER_FRAMEWORKS="${FLUTTER_FRAMEWORKS:-}"
  caffeinate -i cmake --build "$out" --parallel 12
  caffeinate -i "$out/stream_check"
  caffeinate -i "$out/tempo_check" 1 12
  caffeinate -i "$out/film_check" "$LIBS/lib/gstreamer-1.0" tool/parts/player/films/*
done
```

With M3 integrated, set `FLUTTER_FRAMEWORKS` to the directory containing
the architecture's `FlutterMacOS.framework` before configuring. This also
compiles `LaliaFilms.mm` and checks the real `LaliaTexture` against an
in-memory registry. Leaving it unset omits those two checks. No hardware
sound plugin is loaded; the only audio output is the in-memory mixed sink.

The software run must cover all six fixtures. The native run must identify
the *same* IOSurface-backed pixel buffer on H.264/AAC and HEVC/AC-3.
Main 10 can fall back. Record each result, including fixed metadata type
names and sizes on conversion. The direct path relies on **private**
applemedia metadata: verify `GstCoreVideoMeta` in the pinned 1.28.9
`sys/applemedia/corevideobuffer.h` against `FilmPixels::native` before
enabling the trial. A mismatch or a converted H.264/HEVC result blocks
acceptance of zero-copy playback. Do not loosen the pointer checks.

### Colour bars, without a window or sound

Flutter 3.41.4 (`e4b8dca3f1`) treats both NV12 ranges as BT.601 in
`FlutterExternalTexture.mm`, `embedder_external_texture_metal.mm` and
`FlutterDarwinExternalTextureMetal.mm`. Require BGRA at the screen. A
`direct` result also checks the identity of the decoder's IOSurface-backed
buffer. A converter can produce BGRA too, so the format alone cannot prove it.

Run these commands from the repository root on the **approved Linux
builder**, with an absolute scratch directory `BUILD`, `TMPDIR` there
and the pinned Guix inputs cached. The encoder-equipped FFmpeg comes
from `channels.scm` (Guix `43b0611cb932939a78c697963e9d999036ed771d`).
Keep it separate from `desktop.scm`'s playback libraries. Record the
store path and version. The decoder build in `tool/player-libs.sh`
disables programs and cannot make these films.

```bash
set -eu
: "${BUILD:?}" "${TMPDIR:?}"
guix time-machine -C channels.scm -- build ffmpeg
guix time-machine -C channels.scm -- shell --pure ffmpeg -- ffmpeg -version
guix time-machine -C channels.scm -- shell --pure --preserve='^TMPDIR$' \
  python ffmpeg -- python3 -B app/macos/FilmChecks/colour.py make "$BUILD/bars"

guix time-machine -C channels.scm -- shell --pure --preserve='^TMPDIR$' \
  -m manifest.scm -m desktop.scm -- bash -eu -s -- "$BUILD" <<'SH'
export CPLUS_INCLUDE_PATH="$GUIX_ENVIRONMENT/include"
export GST_PLUGIN_PATH_1_0='' GST_PLUGIN_SYSTEM_PATH_1_0=''
export GST_REGISTRY_1_0="$1/empty-registry.bin"
modules=libgstcoreelements.so:libgstapp.so:libgstvideoconvertscale.so:libgstisomp4.so:libgstlibav.so
flags=$(pkg-config --cflags --libs gstreamer-app-1.0 gstreamer-video-1.0 \
  gstreamer-audio-1.0 gstreamer-pbutils-1.0 rubberband)
clang++ -std=c++17 -pthread -DLALIA_GST_PLUGINS="\"$modules\"" \
  app/macos/FilmChecks/LinuxColour.cc app/player/{player,tempo}.cc \
  app/linux/runner/{media_bus,media_sink}.cc $flags -o "$1/linux-colour"
python3 -B app/macos/FilmChecks/colour.py linux "$1/bars" \
  "$1/linux-colour" "$GUIX_ENVIRONMENT/lib/gstreamer-1.0"
SH
```

`make` computes planar 4:2:0 values for each matrix and range from the
same eight RGB bars. `ffprobe` checks the only stream and every decoded
frame. H.264, HEVC Main and HEVC Main 10 each cover BT.601 (SMPTE 170M)
and BT.709, both limited and full. A thirteenth film uses Main 10,
limited BT.2020 non-constant luminance and PQ. `linux` opens each MP4
with the real Linux player (`filesrc`, `qtdemux`, `avdec`, `videoconvert`,
RGBA appsink). Its private registry omits audio sinks. It checks the SDR
samples against the source and records the displayed bytes and film
hashes in `linux.json`.

Stage just the complete `bars` directory under the approved Mac build
root as `BARS`. Keep these generated files out of git. On the **Mac**,
use a fresh `BUILD`, the isolated environment and relocated `LIBS`
described above, with Python 3 available. No FFmpeg or Flutter needed.

```bash
set -eu
: "${BUILD:?}" "${LIBS:?}" "${BARS:?}"
export GST_PLUGIN_PATH_1_0='' GST_PLUGIN_SYSTEM_PATH_1_0=''
export GST_REGISTRY_1_0="$BUILD/empty-registry.bin"
for software in ON OFF; do
  out="$BUILD/films-$software"
  caffeinate -i cmake -S app/macos/FilmChecks -B "$out" \
    -DCMAKE_BUILD_TYPE=Release -DLIBS="$LIBS" -DLALIA_MAC_FILMS=ON \
    -DLALIA_FILM_CHECK_SOFTWARE="$software" -DFLUTTER_FRAMEWORKS=
  caffeinate -i cmake --build "$out" --target film_check --parallel 12
done
caffeinate -i python3 -B app/macos/FilmChecks/colour.py mac \
  "$BARS" "$BUILD" "$LIBS/lib/gstreamer-1.0"
```

`film_check --bars` uses the normal `MemoryFilm` endpoint, player open
and `FilmPixels::frame`. It stops at paused preroll, requires no audio
track, and prints the decoder format, Core Video FourCC and path. The
software build excludes applemedia; both builds exclude osxaudio.
Require direct BGRA on all eight 8-bit cases with VideoToolbox enabled.
Report any Main 10 fallback separately. Neither path starts an engine.

Record maximum absolute errors in R, G and B across nine points per
bar, at least 16 pixels from edges. The proposed limit is 6 codes out of
255 per channel for every pair, allowing codec and rounding differences
while rejecting a wrong matrix or range. Investigate any excess. For PQ
apply the same limit **only to parity with today's software output**.
This checks the bytes supplied to Flutter. It establishes nothing about
tone mapping, display colour management or HDR visual quality.

### Disc audio and channel checks

For disc audio, stage the additional synthetic fixtures from an approved
fixture builder with the repository's FFmpeg toolchain, in a fresh
`EXTRA` directory. No FFmpeg installation is needed on the Mac.

```bash
python3 - "$EXTRA" <<'PY'
from pathlib import Path
import subprocess, sys
from tool.player_films import LINUX, command
out = Path(sys.argv[1])
out.mkdir()
for name, *kind in LINUX:
    subprocess.run(command(out / name, *kind, "sine=frequency=440:sample_rate=48000",
                           seconds=1), check=True)
PY
```

On the Mac, with `EXTRA` set to that staged directory:

```bash
caffeinate -i "$BUILD/films-OFF/film_check" "$LIBS/lib/gstreamer-1.0" "$EXTRA"/*
```

Check DTS, TrueHD, PCM and MPEG-2/MP2 preroll, the 4:3 display width,
replacement seek, speed, sleep and release. A factory lookup alone cannot
prove decoding. The synthetic check stops at the first playing alignment;
it cannot attest to audible sound or sustained A/V sync.

With the approved offline Flutter test environment and generated bindings
already staged, build the trial core and check its exported symbol, then
run the existing channel and model tests with only the repository fonts:

```bash
caffeinate -i cargo build --offline --locked -p lalia-api --no-default-features \
  --features bundled-sqlite,mac-films,test-support
export LALIA_API_LIB="${CARGO_TARGET_DIR:-$PWD/target}/debug/liblalia_api.dylib"
caffeinate -i nm -gU "$LALIA_API_LIB" > "$BUILD/api-symbols"
grep ' _lalia_take_film_stream$' "$BUILD/api-symbols"
unset LALIA_FONT_PACK
cd app
caffeinate -i flutter test --no-pub test/player_channel_test.dart \
  test/film_test.dart test/folder_film_test.dart test/film_room_test.dart
```

Some widget tests select the Linux variant. `screens_history_test.dart`
is Linux-only. These cannot establish Mac window or two-device behavior.

## Further evidence before enabling

* In separate copies, force the native caps to an unsupported format
  and run `film_check` on `H264-FLAC.mkv` alone. Verify software preroll
  succeeds with only one take and prints `converted`. Force a second
  take and expect `unreadable`. Remove the retain in the texture or
  substitute a different surface and require the identity/lifetime check
  to fail. Record the exact assertion in each case.
* With explicit permission for a visible, audible trial, use two fresh
  local profiles and a synthetic long film. Start before transfer finishes,
  interrupt the giver, seek beyond the loaded range, then back into it.
  Resume delivery. Check the load indicator, current frame, speed, volume,
  and that a superseded target never reappears. Leave and rejoin a watch
  room while playing. Check both viewers' positions and that the other
  viewer cannot hear a second film through the call.
* Check playback holds off idle display sleep, pause releases it and
  sleep while opening or playing ends the film without restart on wake.
  Close the window while a read waits, reopen and check a new film.
  Device audio, microphone, display, sleep and app packaging need separate
  approval and evidence.
