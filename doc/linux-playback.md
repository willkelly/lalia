# Local video on Linux

The Flutter runner decodes verified media with GStreamer. A film of the
core comes as the number of a `session` and a `film`, and its `size`. The
runner takes the socket behind them from the core itself, once
(`backend/api/src/film.rs`), so no descriptor passes through Dart. It
asks for `offset, length` and gets exactly those bytes, probes the header
asynchronously and uses seekable `appsrc` byte requests.
Closing interrupts the socket, including while a seek is in flight.
When the computer goes to sleep every player closes, with the error
`asleep`. Without logind nobody announces the sleep, and a film alone
goes on after waking. A call ends in any case, by the core's clocks.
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
those store paths. The [Linux desktop pack](desktop-apps.md) includes the
player and its libraries.
Tested combinations are WebM VP8 with and without Vorbis, WebM VP9/Opus
and Ogg Theora/Vorbis. The [Linux build](first-network.md#linux-desktop)
requires the AVI demuxer and FFmpeg via `libgstlibav.so`. The player
selects H.264, HEVC, MPEG-4 Part 2 and MPEG-1/2 video, and AAC, AC-3,
E-AC-3, DTS, TrueHD, FLAC, MP2 and MP3 audio from this module, and takes
uncompressed sound as it is. DTS-HD and DTS:X tracks begin with an ordinary
DTS layer, and libav also adds the lossless rest of DTS-HD. The heights and
objects of DTS:X and Atmos are not played. A system whose libav lacks H.264
(Fedora's own) plays it with `openh264dec` behind `h264parse`: Baseline,
Main and High with B-frames, but not interlaced, 10-bit, 4:2:2 or 4:4:4
films. If no decoder is there, or OpenH264 cannot open the film, the
player fails with `decoder`, and the app names the packages to install.

The Ubuntu pack brings the `vc1` decoder and every module in
[gst-plugins.txt](../app/linux/runner/gst-plugins.txt). The Guix build
omits `mpegtsdemux` and `videoparsersbad`.
VC-1 in `.m2ts` or `.mts` is unsupported: the parser cannot turn start-code
streams into what the decoder takes. In MKV the Ubuntu player handles VC-1
with or without the ASF binding byte. The Guix build refuses transport streams.
Each pack loads only its listed
modules and fails with `package` if one is missing. A build with
`LALIA_PLUGINS_BESIDE=1` loads them from `lib/gstreamer-1.0` beside the program, wherever that lies. They need
libavcodec, libavformat, libavfilter and libavutil with the decoders `h264`,
`hevc`, `mpeg4`, `mpeg2video`, `aac`, `ac3`, `eac3`, `dca`, `truehd`, `flac`,
`mp2float` and `mp3`, all without GPL parts.
Such a bundle's check runs from another folder, and a copy without a module
must refuse to play.

An interlaced film, as many DVDs and some Blu-ray discs of television are,
plays without being repaired: both half pictures stand in one frame, so
whatever moves has fine comb teeth at its edges. Still pictures look right.
Pixels that are not square, as on every DVD, are shown at their true width.

H.264, and H.265 with 8 and 10 bit, are required on every system (section 6
of watch together).
CMake checks every module path.
The pitch of other speeds is kept by
[Rubber Band 4.0.0](https://breakfastquay.com/files/releases/rubberband-4.0.0.tar.bz2),
GPL-2.0-or-later, used under GPLv3 beside Lalia's AGPLv3 (§13). It is built with
its own Fourier transform and resampler, so neither FFTW nor libsamplerate
comes along. The Linux download carries its `COPYING` and the text of GPLv3.
The grant of version 2 or later is in `src/RubberBandStretcher.cpp` and
`meson.build` in the source archive.

The Guix runtime's FFmpeg build uses GPLv3 or later. Its H.264, HEVC, WebP and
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
There is no ALSA sink: a system without its library would play no film at all,
because one plug-in that does not load stops the player.

The pitch check sends 100 ms of silence to its private sink before
starting the player, so the recorder can hear the beginning of the tone.
The player itself adds no silence. NOT CHECKED: whether a sleeping sound
card loses the first tenth of a second after Play or a seek. The private
sink has no hardware to wake.

During a call, GStreamer mixes the film down to stereo, including the
low-frequency effects channel (LFE). Outside a call the sound server
chooses how to mix the channels. It may omit LFE on speakers without a
subwoofer, so the playback check requires dialogue and surround sound
but allows the LFE tone to be absent.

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
decoding is used. Only the first video and the chosen sound track get
decoders. `open` takes an optional `sound` (one-based number), `language`
and `skip_N: true` for each failed track N. It returns the tracks in
file order, `sound` if one was linked, and `audio` for the output device.
If a decoder fails, the `sound` error gives the failed number, both in
an `open` refusal and in a later event. In either case the app can
open a fresh stream without that track. See `design/subtitles.md` 4.2.
They share a multiqueue so one can grow while the other waits for data.
Normally each queue takes five buffers. Its byte limit is 64 MiB, enough
for four seconds at 120 Mbit/s with room for key frames. The last packet
can take the queue past the limit. During an accurate seek the decoder
may still be working from an earlier key frame. Let it drain the queue.

Opening or seeking fails with `apart` only if the full track's sink has
prerolled and the other track has run out of input without prerolling.
A serialized event after the other track's last packet distinguishes
that case from a packet still being decoded. The log reports this
condition and GStreamer error domains and codes without file names.
Video dimensions must be present and within bounds on the
encoded track, the decoded output and the mapped planes. These checks
do not cap internal codec allocations: coded dimensions may differ from
container metadata.

### Embedded text

Open **Sound and subtitles** beside the speed control, or in its menu in
a narrow pane. Choose a track, then a size from 75% to 200%. **C** turns
subtitles off and brings them back. This works for you alone, including
in a room. Lalia remembers the subtitle language and kind for each sound
language on this device. Off applies to the whole film. On the next film
a track marked “foreign parts only” can appear again.

The Linux player reads embedded SubRip, WebVTT, MP4 timed text and
ASS/SSA. A worker draws into a second texture at the displayed picture's
size. It uses the app's reading face or DejaVu Sans for plain text and
respects named ASS styles. Only installed fonts and verified app assets
are available. The first request for a track list logs
`Subtitles: reading face` or `Subtitles: public face`. Missing characters
can show as boxes.

After a jump, a line already in progress can be missing if the file
doesn't index it or those bytes haven't arrived. The picture and sound
continue independently. See `design/subtitles.md` for the selection
rules, memory limits and later work on picture subtitles and files.

### Drawing films and shared screens

The film appsink receives the decoder's native picture. A watched screen
can supply packed I420 through `lalia_take_frame`; the original feed
accessor supplies RGBA to older runners. The Linux texture keeps the
latest picture and uploads it only when Flutter asks for a draw. Clearing
or replacing the source invalidates a draw already in progress.

The shader converts I420, NV12, I420 10-bit and P010 using the picture's
colour matrix, range and chroma location. For PQ and HLG it preserves the
transfer function and primaries, as `videoconvert` does by default. HDR
tone mapping is a separate, future step.

The streaming thread passes these samples through unchanged. It converts
other formats, unsupported colour matrices and interlaced pictures to
RGBA before handing them to the window. The appsink has already waited
for the clock, so this conversion can make the picture late relative to
the sound. On the Linux builder a 3840 × 2160 frame took up to 29.7 ms
in the synthetic 4:2:2, 4:4:4 and 12-bit checks (one frame at 24 fps is
41.7 ms). This is a measurement of conversion alone, not a timing bound.

If GL cannot draw planes, the raster thread converts the current picture
so that even a paused film can be seen. The film's streaming thread then
converts subsequent pictures, including after seeks. A new film tries
planes again. Losing the GL context itself can leave the picture dark
until it is reopened.

The `drawing` suite runs the texture and dimension checks and reads
back synthetic bars under llvmpipe. It needs no physical GPU or display.
Hardware measurements with `tool/gpu-baseline.py` are separate.

### Speed without a change of pitch

`tempo` is an element of ours in each player's audio track, after the
decoder and the conversion of the samples and before the volume. So both
routes, the system's sound output and the call's mix, get sound that already
has its speed, and the echo canceller hears what is really played. It
stretches with Rubber Band. The sinks get segments with rate 1 that name the
speed as `applied_rate`: they resample nothing, and positions stay film time.

The speed is the rate of the seek. At normal speed a film never goes through
the stretcher. The later gentle return to the group's line, a few percent, is
plain resampling behind it (`design/watch-together.md`, 3.1): it smears no
voice. For the chosen speeds the owner preferred Rubber Band's finer engine
by ear (2026-12-23). Left and right are stretched together: apart, a stereo
film loses its middle. Below 0.6x the library is rough on pure tones.

`tempo_check` guards the element: time, order, channels, and nothing left
over. It cannot tell how good a voice sounds. That is judged by ear, with
samples: at 0.75x its numbers are fine, and the owner still hears some
damage in a voice there.

The delay of the stretcher is no delay of the sound. The first samples that
it gives out belong before the first one put in and are dropped, and each
buffer carries the running time of the film sample it was made from. Only
the preroll takes a little longer.

| State | Event | Action |
| --- | --- | --- |
| Empty | Segment | Refuse a speed under 0.25 or over 4. At speed 1 Pass, else Stretch. Make the stretcher for this speed, sample rate and channel count. |
| Empty | Buffer that begins before the segment | Cut it at the start of the segment. After an accurate seek, decoders begin earlier. |
| Pass | Buffer | Send it on as it is, bit for bit. |
| Stretch | Buffer that follows the last one | Put it in, and send on what has come out. |
| Pass or Stretch | Flush, by a seek, a change of the group's speed or a change of route | Empty. Discard the stretcher with all that it holds. The next segment decides anew. |
| Stretch | Hole or overlap in the track of 40 ms and more | Send on what the stretcher still holds, start anew at the time of the buffer. Smaller ones are rounding of the container. |
| Pass or Stretch | New segment without a flush, or another sound format | Send on what is left, then as from Empty. |
| Stretch | End of the track | Send on what is left, cut at the length that the film has at this speed, then the end. |
| Stretch | Memory runs out | Playback error. No exception leaves the element. |
| Stretch | Its work takes longer than the sound that it makes, and it is a second behind | Say `slow` once, until the next flush. |
| Any | The stretcher cannot be made | Playback error, as with a missing decoder. Never play at another pitch without a word. |

### Decoder process boundary

Keep the pipeline in the desktop process for this release. A file stamp
identifies a file; it does not make the file safe to decode. Playing a
peer's video now also reaches the selected FFmpeg parsers. A decoder
bug could crash the app or run code with access to the user's files and
keys. The fixed module and track lists, dimension checks and two-thread
limit for FFmpeg video reduce resource use but do not isolate the player.
The texture holds a read mapping until the frame is uploaded or replaced.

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

* `open {player, revision, path, stamp?, sound?, language?, skip_N?}` (or
  `session, film, size` in place of `path, stamp`) returns `{texture, width,
  height, duration_ms, audio, tracks, sound?}` after the first decoded frame,
  paused. `tracks` is the count (0 to 100). For each number N starting at
  one the answer also has fields prefixed by `track_N_`: `playable`, `default`,
  `commentary` and, where known, `format`, `language`, `name`, `title` and
  `channels`. `audio` is `available`, `silent` (no output device),
  `none` (no playable track), or unknown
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
`unreadable`, `unsupported`, `decoder`, `package`, `sound`, `apart`, `asleep` or
`playback`. For `sound`, `details` is the track number. For an unsupported
format it names the format. Events carry `player`, `revision` and `event`.
A terminal `error` carries `kind`: `playback`, `sound`, `apart` or `asleep`.
For `sound` it also carries the failed track number in `sound`.
`aligned`, `position`, `stalled`, `resumed`, `slow` and `ended` carry
`position_ms`, `at_us`, `rate_milli` and `playing`. `slow` says that this
computer cannot keep up with the sound at this speed; the player goes on,
with holes, and the app is expected to go back to 1000. `at_us` is Linux monotonic time in
microseconds (`Timeline.now` in Dart, not relative `Stopwatch.elapsed`).
Buffering notifications depend on the pipeline; a quiet stream alone
does not prove a stall.

The runner serializes transitions: pause, accurate flushing seek, then
optionally play. When the room's [play origin](watch.md) matches a
settled pause, the client can request that exact position and rate.
This reuses the preroll instead of decoding the same frames a second time.
Only the latest unapplied target is kept. A superseded seek neither
publishes its preroll nor emits `aligned`. The
client must match player **and** revision and check the actual alignment
against its room before reporting readiness. Position is queried on frame
notifications and state changes. There is no polling clock.

### Replacing a seek while loading

With 384 KiB of a fast-start film here and the giver away, a jump to
32 s can wait indefinitely for its first picture. Jumping back to 240 ms
must cancel that read and align while the giver is **still away**.
Sending a seek and waiting for its preroll are separate states for a
film on a socket. Local files keep their existing order.

| State | Newer target | What advances the player |
|---|---|---|
| Paused | Send the flushing seek on the existing pool unless reusing the settled preroll | The player is now sending |
| Sending | Replace the desired target; never start a second call alongside the first | On the worker's reply, send the latest target if superseded. Otherwise check for preroll |
| Waiting for preroll | Send the replacement immediately. Its flush cancels the pending pull and discards the previous sample | Once the pipeline is paused, present or start playing |
| Closed, including listener cancellation | No player to command | Remove the bus watch and shut down the socket. A worker in the call keeps only the playback alive |

Older and duplicate revisions have no effect. A pipeline `ASYNC_DONE`
can arrive before the worker's reply or belong to a previous flush. It
only prompts a nonblocking check of the current state. While sending,
the reply will make that check. Each player has its own bus.

## Native check

The release build that checked the player together with the older core has gone
with that core. `python3 tool/linux-player-test.py -v` still runs in the build
shell. `Transcript` checks simulated runner output. `NativeCardDelay` feeds
timestamped GStreamer samples to the watch fixture queue, including skipped
frames, clear and overflow. Neither plays media.

`python3 tool/linux-player.py BUNDLE --stream` runs just the replacement
case with a `tool/player_check.dart` bundle. Run under the build's time
limit: a missing flush leaves the reader waiting. The check hands the
player a socket through a stand-in `liblalia_api.so` built in scratch.
It serves only the first 384 KiB of a generated H.264/DTS MP4. Each
blocked read (32 s, then 44 s) triggers the next jump. Both reads must
be cancelled on the socket; only the final jump to 240 ms may align.

The switch between playback alone and playback in a call is checked
without a device by `worker_check --handoff`; a call beside a real player
is not checked here since the runner lost its rendezvous.

`tool/linux-film.py BUNDLE` checks a real player beside a real call. Build
the bundle with `-t tool/film_check.dart` around a `liblalia_api.so` with
the feature `test-support`. Two apps in one network run on a private
display and sound server; the film, the friend and I have tones of their
own. It checks that the film has one output before and after the handover to the
call, with less than a second of silence between, that its clock never goes
back there, that a change of sound keeps the place and mute setting and
only the new tone is heard after unmuting and leaving the call,
that with echo removal switched on (it is off at first) the
friend does not hear it from my microphone, and that the signal for sleep
ends the film. The call goes on then, as it looks at the clocks instead,
and the computer of the check does not sleep. It does not show how well a
real loudspeaker is cancelled, or that the system's delay before sleep is
long enough. It is not part of the gate yet.
