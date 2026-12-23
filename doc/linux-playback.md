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
registry, before GTK starts. The bundle of `tool/linux-build` relies on
those store paths. The [app for others](desktop-apps.md) has no player yet.
Tested combinations are WebM VP8 with and without Vorbis, WebM VP9/Opus
and Ogg Theora/Vorbis. The [Linux build](first-network.md#linux-desktop)
requires the AVI demuxer and FFmpeg via `libgstlibav.so`. The player
selects H.264, HEVC and MPEG-4 Part 2 video, and AAC, AC-3, E-AC-3,
FLAC and MP3 audio from this module. CMake checks every module path.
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

The release build that checked the player together with the older core has gone
with that core. `python3 tool/linux-player-test.py -v` still runs in the build
shell. `Transcript` checks simulated runner output. `NativeCardDelay` feeds
timestamped GStreamer samples to the watch fixture queue, including skipped
frames, clear and overflow. Neither plays media.
