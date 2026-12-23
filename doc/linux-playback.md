# Local video on Linux

The Flutter runner decodes verified media with GStreamer. For
[General streams](watch.md#on-demand-playback), pass the single-use
socket name and matching size stamp from the local driver. The runner
probes the header asynchronously and uses seekable `appsrc` byte requests.
Closing interrupts the socket, including while a seek is in flight.
For a local copy, pass the **absolute `file_path` from a successful file
open**. Never pass a chat link, offer label or room media ID as a path.
The runner opens a regular file read-only and holds the descriptor through
playback. Pass the opaque `file_stamp` from the same reply as `stamp`.
On Linux this identifies the verified file by device, inode, length and
modification and change timestamps. The runner compares the stamp with
the opened descriptor before decoding. A mismatch returns `unreadable`;
resolve the file again rather than dropping the stamp. Only omit it for
older cores. Explicit `null` or another non-string value returns `invalid`.
The native format is fixed (see [files](files.md)); even changing permissions
can change the stamp. This assumes no outside writer modifies store files
in place during playback. The runner does not hash the bytes again.
No file name is interpolated into a GStreamer pipeline. Only local
demuxers, parsers and decoders are selected. There is no playlist or
external player handoff.

The pinned desktop shell includes GStreamer, base, good and gst-libav. The
runner loads individual modules from the Guix store, with a private
registry, before GTK starts. The bundle relies on those store paths.
Tested combinations are WebM VP8 with and without Vorbis, WebM VP9/Opus
and Ogg Theora/Vorbis. The [Linux build](first-network.md#linux-desktop)
requires the AVI demuxer and FFmpeg via `libgstlibav.so`. The player
selects H.264, HEVC and MPEG-4 Part 2 video, and AAC, AC-3, E-AC-3,
FLAC and MP3 audio from this module. CMake checks every module path;
the pack checks the runner's embedded list and its runtime dependencies.
The runtime FFmpeg build uses GPLv3 or later. Its H.264, HEVC, WebP and
MPEG-4 Part 2 decoders are built in. Only the separate test fixture generator
needs x264 and x265. The runtime omits those encoders, Xvid, vidstab,
TwoLAME, the alternate AV1 libraries (keeping dav1d), Blu-ray and CD
inputs, and the GStreamer CD reader and libvisual plug-in. GStreamer
handles output, so FFmpeg needs neither SDL's `ffplay` window nor libcaca's
text display. The runtime also omits the external WebP encoders, OpenAL
capture and the `libgme` game music demuxer. The player selects its video
containers through GStreamer and never opens game music files.
Watch Together delivers bytes through `appsrc`; local files use `filesrc`.
Neither passes a URL to FFmpeg. Build FFmpeg without network protocols,
GnuTLS or SRT. Peer networking and opening links in the desktop browser
are independent of FFmpeg.

GStreamer's `pulsesink` connects with `PA_CONTEXT_NOAUTOSPAWN`. Ship the
PulseAudio client libraries for the desktop's existing PulseAudio or
PipeWire Pulse server. The desktop handles Bluetooth devices. The separate
server and `parec` in the build shell are for the null-sink test only.
The runner also loads the ALSA sink.

### Sharing the render clock with a call

The player and the [voice worker](voice.md#platform-boundary) share a
media bus per Flutter view. Only the GTK thread drives player transitions.
The worker requests a route change and waits asynchronously for any
standalone playback to stop before reporting output ready. It never waits
for a decoder, a stream read or a GTK callback on teardown.

| State | Event | Action |
| --- | --- | --- |
| Idle | Open file or stream | Preroll paused, with no permission to start standalone playback. Report texture, duration and audio availability. |
| Paused | Play same position and rate | Reuse preroll if the route matches. Otherwise re-preroll at this target. |
| Playing or paused | Seek, pause or rate change | Pause first if playing. Seek accurately through the video sink, preroll both tracks, then start only if the latest target says playing. |
| Standalone | Pulse output ready | Enter handoff. Prevent new audio starts. Pause any playing audio track and save the actual position, rate and playing flag. Release standalone ownership as soon as the pause has stopped output, even if a starving decoder cannot finish preroll. |
| Handoff | Player ready to play | Hold the prerolled player paused. No mixed writer starts before the local render clock is live. A newer target supersedes this start. |
| Handoff | Last standalone output stops | Mark the device ready locally. On the next worker dispatch, publish Mixed only if the same output is live. This does not wait for another peer or a socket write. |
| Handoff | Output fails or call closes | Publish Standalone instead. In either case wake held players and recheck the route before starting. |
| Opening, starting or seeking | Route changes | Finish the in-flight transition. Apply the latest route before starting or continuing playback. A newer user target wins over a saved position. |
| Paused | Wrong sink at start or after pausing | Stop and unlink the old sink, link the new one, flush-seek through video and preroll at the saved target. Preserve the existing demuxer, source and volume element. |
| Mixed | Audio clock requests samples | GStreamer converts segment times and playback rates to interleaved 48 kHz float stereo. Each player has eight 10 ms GStreamer segments and a four-block device queue. Consume one 480-frame block per player at each voice render, adding silence for missing samples. |
| Mixed | Seek, pause or close | Wake any blocked writer and discard that player's pending media. Keep the other player and voice bindings running. |
| Mixed | Leave, suspension or worker exit | Close the voice output. Freeze the clock at the played position until GTK pauses each playing track, releases its writer and switches it back to `autoaudiosink`. |
| Mixed | Playback underrun | Keep the same clock and seats. Rebuffer the device and re-prime echo processing without seeking the player. |
| Mixed | Voice binding flushed or replaced | Revoke that source immediately. The current Pulse flush replaces already queued output with silence, so previously mixed media can be lost. Preserving its timing and content across revocation is pending Watch work. |
| Playing | Both tracks at EOS | Report ended, release standalone ownership and retain the last picture. The idle sink may remain connected until a new target or close; do not restart on a route change. |
| Any | Error, close or view destruction | Report playback error on failure. Interrupt reads, stop both tracks and release their clock and bus registration. |

Without a call, the voice worker opens no devices. Each view's two players
share one media sum, one speech dip and the call's final limiter; separate
views do not share samples. The in-call `GstAudioSink` provides the pipeline
`GstAudioClock`, counting played frames by subtracting queue depth, device
delay and 240 samples of limiter lookahead from written frames. Video
slaves to that clock. Only the final mixed output feeds the echo reference;
media is never an encoder input. A silent or video-only track must not
hold up the call. A failed sink transition is a player error.

Video must have a known positive duration and fit within 4096 × 4096. Audio uses
the default sink, or a clocked silent sink if no output device can open.
Audio-only files are not supported.

The first twelve bytes select an explicit demuxer (EBML, `OggS`, MP4
with a leading `ftyp` box, or `RIFF` with form type `AVI `).
No generic container probing or recursive
decoding is used. Only the first video and first audio track get decoders.
They share a multiqueue so one can grow while the other waits for data.
If a compressed track fills the 10 MiB queue during preroll, opening
fails with `unsupported` or a seek fails with `playback`. The log reports
this condition and GStreamer error domains and codes without file names.
Video dimensions must be present and within bounds on the
encoded track, the decoded output and the RGBA texture. These checks
do not cap internal codec allocations: coded dimensions may differ from
container metadata.

### Decoder process boundary

Keep the pipeline in the desktop process for this release. A file stamp
identifies a file; it does not make the file safe to decode. Playing a
peer's video now also reaches the selected FFmpeg parsers. A decoder
bug could crash the app or run code with access to the user's files and
keys. The fixed module and track lists, dimension checks and two-thread
limit for FFmpeg video reduce resource use but do not isolate the player.
The current path hands a mapped frame to the
texture and copies rows only when the stride requires packing.

An isolated decoder would need the verified descriptor, restricted
access to audio and plugins, and a channel for targets, events and
shared frame slots. One extra RGBA copy at 1920 × 1080 and 30 fps moves
about 237 MiB/s per player, or 949 MiB/s at 3840 × 2160. These are byte
counts, not measured costs. Shared buffers could avoid that copy, but
would need validated strides, ownership until the raster thread releases
each frame, and cleanup on seek, cancellation and child exit. Audio and
video must share a clock; the app would also have to discard late frames
by revision and account for transit time within the 250 ms alignment
limit. That is a second playback transport, not a small change to where
GStreamer runs. For example, a paired HEVC test took over 1.7 seconds
to align after unnecessarily seeking again at Play, even in-process.
Reusing the paused frame matters more here than the bandwidth estimate.

A separate process alone would inherit file and network access. A
restricted mount namespace (e.g. via bubblewrap) and a system call
filter would also need to allow plugin loading and audio output and
work under both the archive's nested namespaces and its PRoot fallback.
Neither isolation path nor its seek latency has been validated.

## Flutter boundary

Subscribe to `lalia/player/events` before invoking `lalia/player`. Both
channels use the standard method codec and maps. Use positive, unique
integer `player` IDs and nonnegative integer `revision`s. Unknown fields
are ignored and unknown methods return not implemented.

* `open {player, revision, path, stamp?}` returns `{texture, width, height,
  duration_ms, audio}` after the first decoded frame, paused. `audio` is
  `available`, `silent` (no output device), `none` (no track), or unknown
  if absent or unrecognized. At most two players
  can be open or opening. Remove the `Texture` when its player closes:
  texture slots are reusable, not player identities.
* `target {player, revision, position_ms, rate_milli, playing}` replaces
  the whole target. The revision must exceed the opening revision and
  each previous target; duplicates and older revisions are ignored.
  Position is in `[0, duration_ms]` and rate in `[250, 4000]`.
  Success (`null`) acknowledges the command, not alignment. A direct
  seek to the end clears the picture and stays paused. A playing target
  at `duration_ms` emits `ended` after `aligned`. Seeking into an
  audio-only tail clears the picture but still plays the remaining audio
  when requested. Natural completion leaves the last picture visible.
* `volume {player, level, muted}` sets a percentage (integer 0–100) and
  independent boolean mute state. This is local to the player. The window
  channel `lalia/window` accepts `fullscreen` with a boolean argument.
  Neither command changes room state or requires control of the room.
* `close {player}` also cancels a pending open or seek. Returns `null`,
  including for a player already closed. Cancelling the events subscription
  closes all players. An open without a listener fails with `closed`.

Method errors use `PlatformException.code`: `invalid`, `busy`, `closed`,
`unreadable`, `unsupported` or `playback`. Events carry `player`,
`revision` and `event`. A terminal `error` carries `kind: playback`.
`aligned`, `position`, `stalled`, `resumed` and `ended` carry `position_ms`,
`at_us`, `rate_milli` and `playing`. `at_us` is Linux monotonic time in
microseconds (`Timeline.now` in Dart, not relative `Stopwatch.elapsed`).
Buffering notifications depend on the pipeline; a quiet stream alone
does not prove a stall.

The runner serializes transitions: pause, accurate flushing seek, then
optionally play. When the room's [play origin](watch.md) matches a
settled pause, the client can request that exact position and rate.
This reuses the preroll instead of decoding the same frames a second time.
A superseded seek finishes without publishing its preroll
or emitting `aligned`. Only the latest unapplied target is kept. The
client must match player **and** revision and check the actual alignment
against its room before reporting readiness. Position is queried on frame
notifications and state changes. There is no polling clock.

## Native check

Use an absolute, disk-backed `TMPDIR` and the Guix manifests below.
Populate the [browser caches](first-network.md#browser-properties) first.
The release check regenerates
the [Safe mode vectors](vectors/safe-event.json) in memory, rejects drift
and checks the Rust implementation against them. It also runs the Rust
core's `signed`, `history`, `roster` and `folders` tests, including
the paged folder codec and generated edit properties.
It builds the [incompatible upgrade peer](safe-mode-ui.md#upgrade-check)
separately, then the shipping drivers and chat app. After setting the
drivers' final runtime paths, it hashes the installed binaries and runs:

* The Rust `lalia` library, `lalia-peer`, `text_only`, `text_routes`, `network_governance`,
  `network_peers` and `network_sync` tests. `network_governance` exercises
  trustee approvals through the bundled peer. `network_peers` exercises relay, restart and
  membership removal first with three copies of the bundled `LALIA_PEER`,
  then with `LALIA_NEXT_PEER` as the third peer. `network_sync` exercises
  paged synchronization over real loopback links. The other Rust checks
  run in Cargo's test executables built from that revision. Empty suites
  and missing core, blob, encrypted database or network sync test groups
  fail the gate.
* The `sqlcipher` check runs `packaged_sqlcipher` against the Guix shared
  library with OpenSSL configuration, external providers and engines
  disabled. Verify 4 KiB AES-256-CBC pages with HMAC-SHA512, reject tag
  damage, page substitution and wrong keys, check trigram search and WAL
  truncation, and distinguish
  independent-key export from same-key `VACUUM INTO`.
* The `reaction-courier` check runs the otherwise ignored `network_peers`
  test `ordinary::an_older_courier_forwards_the_grant_and_opaque_reaction`.
  Two bundled peers communicate through a pre-reaction peer. After a
  restart, that courier must forward the grants, the opaque General
  reaction and reply, a channel creation and its scoped text, and a
  subsequent readable text post. It has no current-name capability.
* The [paired chat, calendar and upgrade tests](../app/README.md#tests)
  and three real Flutter Stores against the bundled peer and the same
  upgrade fixture, with both all-current and mixed-generation routes.
  Differential tests compare generated commands on the bundled core
  and the Dart reference machine.
* [Frontend properties](first-network.md#browser-properties) in Flutter and
  Bombadil in headless Chromium, each with only loopback networking. The
  browser exercises the semantics-enabled web build of the same sources.
  Both headless Flutter runs require complete test reports, with no
  skipped tests and at least one passing test in each requested suite.
* Separate Flutter playback builds in scratch, installing the drivers
  from the chat bundle and leaving the shipping app in place.

Before releasing the saved-relay profile change, run the additional
compatibility check with `LALIA_PRE_RELAY_PEER` set to the absolute path
of a peer built at `f4dd392d` and `LALIA_PEER` set to the new peer:
`tool/linux-loopback cargo test --frozen -p lalia --test network_peers --
relay_preferences_are_local`. Check that the test runs and passes. The
previous peer must read a legacy profile with no relay field and reject
all explicitly saved settings, including managed and direct. The source archive does
not include historical binaries or a Git checkout.

For `--check-playback`, set `LALIA_PRE_REACTION_PEER` to the absolute
path of an executable `lalia-peer` built at `223eb809`. From a Git
checkout containing that commit, after [populating the Cargo cache](first-network.md#linux-desktop),
build it in scratch outside the checkout and release materials:

```sh
older=$(mktemp -d "$TMPDIR/lalia-pre-reaction.XXXXXXXX")
git archive --format=tar -o "$older/source.tar" 223eb80958b5e400b2a51497e0b2ac276cc56b8c
tar -xf "$older/source.tar" -C "$older"
guix time-machine -C "$older/channels.scm" -- shell --pure \
  --preserve='^(TMPDIR|CARGO_BUILD_JOBS)$' -m "$older/manifest.scm" \
  -- cargo build --frozen --release --manifest-path "$older/Cargo.toml" \
     --target-dir "$older/target" --bin lalia-peer
export LALIA_PRE_REACTION_PEER="$older/target/release/lalia-peer"
```

Repeat in a new directory with `d660bd1836b9dc80cd04ee03e084877daec29418`
and export that executable as `LALIA_LEVEL_2_PEER`. The checked build
requires it to pause on a holder grant, then reopens the profile on the
shipping driver. Repeat with `b724e3c48d1b367f8cb22c149028e25e196e3442`
as `LALIA_PRE_IMPORT_PEER`. The `block-import` check requires that reader
to accept an ordinary empty private head, then pause on a pending sibling
import without replacing the sealed head. `named-notes` uses that same
reader to edit the original General note while a named one is an
unsupported gap, then reopens both with the shipping driver. The
`sqlcipher` gate also checks all three historical writers against their
own profiles marked for SQLite. They must refuse before touching an
interrupted install, attempting journal repair or creating a new store.
Keep all three fixtures out of the app and source archives.
Debug and plain `release` builds need neither them nor the relay.
`native-stage` also configures the desktop stage from Git and builds the
voice targets with public assets; no private fonts or font tools are needed.

Before release, record the revisions and hashes of the three additional
historical fixtures `LALIA_ACCOUNT_READER` (per-revision slots without
root succession), `LALIA_PRE_SLOT_READER` (neither feature), and
`LALIA_PRE_SIGNIN_PEER` (`336f4e78a355f6629a994dc6a10a742c385060e2`,
before additive sign-in). Using
the installed `LALIA_PEER`, run `tool/linux-loopback cargo test --frozen
-p lalia --test network_peers -- --ignored pairing::recovery::` with
all three paths exported. Require upgrade and catch-up to pass, including
refusal of the sign-in proof before merge and of the upgraded profile
after merge, with both profiles preserved byte for byte. Also supply
`LALIA_BASE_SIGNIN_PEER` for the Safe regression in that suite. This
is a **synthetic base reader**, distinct from `336f4e78`. Build a
separate copy with the sign-in service and local request/signing
methods omitted, retaining receipt verification and projection. In
that copy `Roster::requires_update` also returns true for a nonempty
verified `sign_ins` map. Use the ordinary chat transport. Require
the reader to learn the addition over a full link, refuse General,
exchange Safe text both ways, learn a `remove-sign-in` cut, keep
exchanging Safe text, preserve the cut and tip on disk and resume
General on upgrade.

For service-managed devices, build `LALIA_PRE_SERVICE_PEER` at
`805e13273a491e8bb22da828406bc7ed5393a3ff` (the linked signup reader
before `service-add`). With that path and the current `LALIA_PEER`,
`LALIA_RECOVERY_AUTHORITY` and `LALIA_RECOVERY_WASM` exported, run
`../tool/linux-loopback node --test --test-name-pattern='pre-service reader'
tests/recovery-peer.mjs` from `cloudflare/`. Require independent refusal
of an addition and a last-device removal at genesis, both at merge and
on opening a published profile. Check the profile bytes after each refusal.

Check the release relay log for three passes: `live_member_relay`,
`asymmetric_member_relays` and `managed_member_relays`.

The release gate uses `LALIA_TEST_RELAY`, the absolute path to a
separately built `iroh-relay` 1.7.0 executable. It is a test tool only.
To run just the relay member discovery test, use
`tool/linux-loopback python3 tool/test-member-relay.py /path/to/iroh-relay`
with Iroh Relay 1.7.0, OpenSSL 3, Cargo and the same `LALIA_PEER` as
above. The check uses a disposable private certificate and two local HTTPS
relays. It checks default member links, one-sided opt-out, message delivery
without the approving device, revocation and a mandatory founder update.
The route check uses separate homes with no direct path, including READY
and removal callbacks in both endpoint orderings.

After the checks pass, the build rechecks the binary hashes and Git
revision before writing the [build stamp](linux-materials.md).
The checks require unprivileged user namespaces. They run with their
own loopback and PID namespace so terminating the supervisor also stops
the runner, X server and peers. Each private X display gets its own D-Bus
session and runtime directory. The check starts AT-SPI there so GTK can
embed Flutter's accessibility tree. The pinned GTK shell supplies `dbus` and
`at-spi2-core`. GTK criticals abort the run; the harness disables core
dumps so they cannot retain recording data.

For a release, start with a fresh checkout and use stable build paths.
Rust diagnostics, C++ source locations and Flutter's generated plugin
registrant can embed absolute file names in the shipping binaries. These
private mounts give the checkout and Cargo cache fixed names for this
command only. The release build also remaps Rust's workspace and crate
paths to `/lalia` and `/cargo/src`. Even with a fixed Cargo home, the
restored local registry and crates.io use different source subdirectories.
The mounts hide `/opt` inside the build, so keep the SDK, fixtures
and scratch directories elsewhere. Use an absolute `CARGO_TARGET_DIR`
outside the checkout, or leave it unset.
Before testing the app the release gate checks the installed programs,
libraries, Flutter assets and AOT data for builder paths. ELF search paths must refer
to the adjacent bundle or the Guix store.

```sh
export LALIA_TEST_RELAY=/absolute/path/to/iroh-relay
guix time-machine -C channels.scm -- shell --pure \
  --preserve='^(TMPDIR|CARGO_TARGET_DIR|CARGO_BUILD_JOBS|CMAKE_BUILD_PARALLEL_LEVEL|LALIA_TEST_RELAY|LALIA_PRE_REACTION_PEER|LALIA_LEVEL_2_PEER|LALIA_PRE_IMPORT_PEER)$' \
  -m manifest.scm -m desktop.scm -m browser.scm xorg-server xwd openssl \
  ffmpeg bubblewrap \
  -- bwrap --dev-bind / / --tmpfs /opt \
     --bind "$PWD" /opt/lalia --chdir /opt/lalia --setenv LALIA_CHECKOUT "$PWD" \
     --bind "${CARGO_HOME:-$HOME/.cargo}" /opt/cargo --setenv CARGO_HOME /opt/cargo \
     -- tool/linux-build "$(command -v flutter)" release --check-playback
```

Before building the smoke entry points, the gate runs
`python3 tool/linux-player-test.py -v` in the build shell. `Transcript`
checks simulated runner output. `NativeCardDelay` feeds timestamped
GStreamer samples to the watch fixture queue, including skipped frames,
clear and overflow. Neither plays media.

The check generates H.264/AAC MP4,
HEVC/AC-3, H.264/E-AC-3 and H.264/FLAC Matroska, and MPEG-4/MP3 AVI
with FFmpeg. The player must decode both tracks of each file. A private
URI handler checks the GTK, locale and IBus environment received by an
external application with host values absent, empty and explicitly set.
The check also generates extensionless WebM test cards. For a card with
a Vorbis tone, the player must report audio available and deliver sustained
non-silent PCM through `pulsesink` to a private PulseAudio null sink.
`parec` reads only that sink's monitor. During playback a muted synthetic
peer joins through the runner rendezvous. Hold back a decoded video buffer
and require the voice ready response while the pipeline is still waiting
for its asynchronous pause to finish. Release the buffer and check the
actual pipeline clock,
displayed frame timestamps, sustained tone, a single PulseAudio sink input
with two players, a pause, seek, rate change and EOS on the second player,
and continuing standalone playback after leave. The separate device test
varies the microphone and media levels and compares live encoded bytes
with and without playback. Other cards check video without audio
and seeks and playback in both audio-only and video-only tails with the
silent fallback. The check rejects an excessively
skewed file, reads back the private display during playback,
compares elapsed time with media progress at 1.5×, replaces pending
targets, seeks after completion, closes while mounted and while opening,
and checks player capacity and error replies. It does not test speakers.

`tool/voice_check.dart` runs twice against the installed `lalia-peer`
through the ordinary `openCore` and `ChannelVoiceRunner` launch path.
`tool/linux-player.py --voice` provisions synthetic members using the
public CLI and gives each view a separate PulseAudio server, microphone
stimulus and speaker monitor. The check requires a General join, audible
speech in both directions, mute, local pair revocation while the sender
keeps talking, a fresh audible binding on unblock and both leaves.
For revocation, check the entire monitor tail from the block reply. Allow
at most 100 ms in this fixture (80 ms requested maximum playback buffer
plus a 20 ms monitor fragment), then require exact zero samples. This
measures the null-sink path including already submitted audio; it is not
a bound on hardware latency. The separate transport checks cover removal
from the roster and old datagrams after rebind.

The watch check pairs two bundled `lalia-peer` processes over loopback, transfers a VP8
card and opens each verified private copy with its own stamp. Opening the
identical original file with the copy's stamp must fail. Both players
must align to the joined room, advance during group play, and align
again after group pause. The check compares their measured positions
at a common monotonic instant, with less than 250 ms of skew. The fixture
starts black, so neither player's first frame can pass the paused color
check. At every pause the check compares presentation timestamps and
SHA-256 digests of the complete decoded RGBA rows, excluding stride
padding. Only the watch check build exposes that evidence. The harness
also compares the same 160 × 90 centre crop of each paused picture
pixel by pixel, without scaling. It uses the app's target calculation
and checks native preroll reuse against the position actually requested.
For the first Play the guest waits for 300 ms of host progress, then must
seek to the moving projection with lead. At half a second and one second
of resumed playback, the last frame copied by Flutter on each player
must advance and its presentation timestamp in stream time must be less
than 250 ms from that player's measured position and the other player's
displayed timestamp, projected to the same monotonic readback instant.
The log separates time since the last new picture was copied (`ageUs`)
from its PTS minus the sink position projected back to the copy instant
(`copyOffsetNs`). Only the readback determines freshness. Two negative
runs hold the host's rendered preroll or delay its VP8 card while both
clocks advance. The latter queues pictures by PTS, since one GTK update
can cover several frames. A 160 ms delay must pass the ordinary paired
checks and measure at least 150 ms late at copy. The nominal delay leaves
90 ms before the strict 250 ms limit, or 50 ms after one 40 ms frame
at 25 fps. At one second the delay increases to 280 ms; two advancing
host pictures must then be 250–400 ms late at copy and readback while
the guest stays fresh. Each run must fail on the identified stale host
PTS after both peers report `in_sync`.
After a fresh raster pass, a separate 320 × 180 view of each full test card
must change at both samples. The check repeats
with a lossless H.264 card whose centre stays still while its border
moves. Both players must then finish before the host leaves.

The host check runs the production Flutter store, process drivers and
native player channel with two loopback peers and one player. It checks
that the host reuses its measured preview, only reports readiness after
alignment within 250 ms, sees the guest join and finishes playback after
a shared pause and resume. The host-check runner reports the revisions
that reused preroll; they must match both playing readiness reports.
This check observes channel and room events;
the two-player check above verifies the rendered pictures.

To check your own recordings, append absolute video paths after
`--check-playback`. Use supported files at least four seconds long.
Each recording is copied into scratch
under a neutral name, transferred over private loopback and opened from
both peers' verified stores. Allow space for three copies. After playing
and pausing together the peers seek to the midpoint, compare the rendered
pictures, resume for two displayed timestamp samples, pause again, then
seek to the last three seconds and play to completion. Choose recordings
with a non-uniform centre at the midpoint. A recording can show identical
pictures as timestamps advance. The harness always checks this case with
eight seconds of lossless, stationary colour bars. It directs recording
audio to the silent fallback. Its two-minute watchdog
adds a second per MiB for transfer, then resets at download completion.
