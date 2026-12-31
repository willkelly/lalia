# Desktop apps for friends

The workflow [`native.yml`](../.github/workflows/native.yml) builds the apps
for Linux (x86-64), Windows (x86-64) and macOS (Apple and Intel processors). It
starts only by hand and has read-only rights. Each app is an artifact of the
run, with its SHA-256. The same run unpacks each app on a fresh machine and
starts two copies with [`two-copies.py`](../tool/two-copies.py). The first
window must fit on the screen. The copies exchange messages over 127.0.0.1,
close, start again, and must still have the messages. Before and after the new
start, each copy pastes a file and the other one downloads it. Pictures and logs are
kept for a week as the artifact `check-…`, also when the check fails. No relay
is contacted.

Each Windows pack also has a separate `symbols-windows` or
`symbols-windows-films` artifact for seven days. Save it by the SHA-256 of
the ZIP in the artifact's checksum file. Keep it out of the public release.
The trial's `lalia.pdb` includes voice, which is linked into `lalia.exe`.
Anyone signed in can download artifacts of a public run. The PDBs can
contain source paths on the build machine, including the runner's home.

| | Built on | Needs | Left out |
| --- | --- | --- | --- |
| Linux | Ubuntu 22.04 | glibc 2.35, GTK 3, OpenGL, libpulse. PipeWire to share a screen | nothing |
| Windows | Windows Server 2025 | Windows 10 or 11 | voice, player |
| macOS | macOS 15, Intel | macOS 14 | voice, player |

`desktop-pack.py` refuses an app that needs anything else, or that holds other
fonts than the source. `hook_check.py` finds the hooks for our tests in a
finished program; one of them makes every key known. The packing of every
program that leaves our machines calls it, also of a phone app once we build one.
Security keys (FIDO2) are not part of these builds.
Those for Windows and macOS have no sound worker, so they show who is in voice
and say that this version cannot join, and nobody can share a screen with them.
On Linux the program `lalia-share` lies beside the app and does that. It alone
needs PipeWire, 0.3.48 or newer; without it the app works, and sharing says why it
does not. [`share-check.py`](../tool/share-check.py) starts it with an invented
screen in every finished app. `tool/linux-build` builds and checks it too.

## Extensions

Save the `.lalia` attachment in chat and choose **Review extension** on
the file. Review the access it asks for. An extension cannot open files,
connect to the internet or access other extensions. Edit the suggested
choices before **Install and turn on**. **Install only** saves them
with access off. Under **Settings → Extensions**, you can turn it on
or change the access and channel later. You can also
compare the publisher key and package SHA-256 under **Details**.
Removing an extension clears its permissions and leaves shared entries
in the channel. On Windows remove extensions before deleting the app.
To write, build, and test extensions locally, see
[Writing Lalia extensions](extensions.md).

Each desktop build uses `installed-extensions`. It checks the signature,
component digest and requested access before running a package. The worker
`lalia-highlight-worker` goes beside `lalia-app` on Linux, beside
`lalia.exe` with the `.exe` suffix on Windows, and in `Contents/Helpers`
on Mac. Build and sign the universal Mac worker before compiling either
library. `desktop-pack.py` checks the worker digest in each library and
checks the pair again after unpacking.

GitHub often has no machine with an Apple processor: on 2026-12-23 the build
got one in 2 of 6 tries, and the check on Intel got its machine in 5 of 6. So
the app for macOS is built on an Intel one, for both processors, and
`desktop-pack.py` refuses it if any program or library in it lacks one of them.
If no Apple processor is free for the check, the run says "NOT CHECKED on an
Apple processor", and the other checks count as usual.

NOT CHECKED on macOS (2026-12-26): that the app needs no newer system than
14.0, that it ends on the ordinary request to quit, and that a second Cmd+Q
while it says goodbye also gets a cancellation reply.

NOT CHECKED on Windows (2026-12-26): that `lalia_api.dll` loads Media
Foundation (`mfplat.dll`) only at its first use and that the voice list
works without a sound worker.

NOT CHECKED: Windows N, which has no Media Foundation. The app should start there
and use OpenH264 for the picture. GitHub's Windows Server has it, so a green run
does not show this. `desktop-pack.py` only refuses an app that needs a library
which such a Windows lacks.

## Voice in the downloads

Agreed on 2026-12-24. Linux comes first. The
downloads for Windows and macOS have no voice yet. "Linux" is the build in
Ubuntu 22.04.

| | Linux | Windows | macOS, Apple and Intel |
| --- | --- | --- | --- |
| Opus, WebRTC's echo canceller with Abseil, RNNoise | `tool/voice-libs.sh`, static | The same script, green on GitHub | The same script, green on GitHub for both |
| Strong noise suppression | Rust, from `media.cmake` | Rust, only in `voice-probe` | Rust, only in `voice-probe` |
| Its model, 36 MB | `tool/noise-model.sh`, by checksum, with its license | The same | The same |
| Sound input and output | libpulse of the system. PulseAudio or PipeWire answers | Not built: steps 2 to 5 of "Sound on Windows and Mac" in [voice](voice.md) | Not built: the same steps |
| Player | Comes with it: `LALIA_MEDIA` needs GStreamer, from `tool/player-libs.sh` | None | None |
| Who builds | Libraries and pack: the author of the downloads. App and checks: the author of the voice screens. Sound worker: the author of the voice engine | Sound input and output: the author of the voice engine, after the echo repair and after voice for Linux has landed. Until then voice is visibly off there | The same |
| What proves it | `check_voice` in the build, and a call between two packed apps (below) | `voice-probe` for the libraries. For the app nothing yet | The same |

`LALIA_NOISE_MODEL` names the folder of the model for the build and for
`check_voice`. Without it both take the one of the Guix shell.
`check_voice` needs no sound server. `tool/linux-voice.py` needs private ones,
but it runs `worker_check`, the worker with test hooks, and not the packed app.
`tool/linux-sound.py` needs them too. It runs `sound_check` against made-up apps:
the recording of a shared app hears that app and nothing else.

`tool/voice-trial-check.py` calls between two packed apps in two containers, with
PulseAudio, PipeWire or the unchanged image of Fedora Silverblue. No real
microphone, loudspeaker or graphics card was part of it, and no relay.

## Licenses and source

Each download holds `LICENSE.txt` for Lalia, `THIRD-PARTY.txt` from
[`desktop_notices.py`](../tool/desktop_notices.py), the notices of Rust's
standard library in `RUST-LIBRARY.html`, and `SOURCES.txt` with the place of
each part's source. The app lists its Dart packages, the
Flutter engine and the fonts under Settings, "Licenses and source". Packing
stops at a program or library that the table `PARTS` does not name, and at a
Rust crate or a library of voice and the player without its license text or its
source.
[`desktop-notices-test.py`](../tool/desktop-notices-test.py) finds such a crate
for all three systems on any of them, so run it after a change of `Cargo.lock`.
`THIRD-PARTY.txt` and the app link the
source at the commit of the build. So an app for others is built from the
published copy.

On Linux, [linux.txt](../tool/notice-supplements/linux.txt) lists the packages
for voice, playback and screen sharing, including code inside other libraries.
Each line gives the SHA-256 of the upstream notices as printed by `text_of`
in file order, the package and the license. When changing a package, check its
source and the files built into the app before updating the line. The packer
compares both the build folders and the finished download with this list.
It also checks the entry for each program and shared library in the download.

Rubber Band 4.0.0 permits version 2 or later of the GPL. We use version 3
and include its text from Ubuntu alongside the upstream `COPYING`. The `dca`
and `truehd` decoders are part of FFmpeg 8.1.2 (`libavcodec/dcadec.c` and
`mlpdec.c`, LGPL-2.1-or-later). The gst-libav plug-in uses shared FFmpeg
libraries. `tool/player-libs.sh` gives them the suffix `-lalia` and their
exported symbols the version prefix `LALIA_`. Keep these names when
rebuilding a replacement library. The same script builds libass 0.17.5
and libunibreak 8.0.1 statically and includes their ISC and zlib notices.

## Starting on Linux

The program `lalia` in the download is a small static one,
[`linux.c`](../tool/start/linux.c). It chooses the version in `versions`, and goes
back to the one before if the first run of a new one goes wrong
(the rules). An app never replaces it, so run
`python3 tool/start/linux-test.py --faults` after each change of it;
`linux-app-test.py` tries it with the packed app. The version starts with
[`linux.sh`](../tool/start/linux.sh), which asks the system's loader what is
missing and then becomes `lalia-app`, or names the packages in a window, on the
terminal and in the log. Tried in clean containers of Ubuntu 22.04 and 24.04,
Debian 12 and 13, Fedora 45, Arch and openSUSE Tumbleweed on 2026-12-23: the
message came on the bare system, its command installed everything, and then the
app started. A real desktop with a graphics card was not part of it.

Fedora Silverblue has everything already, and nobody has to add a package. In
its unchanged official images 44 and 45 two copies exchanged messages and files
on 2026-12-26 with [`silverblue.py`](../tool/silverblue.py), and with OpenGL ES
taken away Lalia named the command. One earlier run on 44 ended before Lalia
started, because the test's own window manager did not come up; why is unknown.
An older app also kept running on GNOME's Wayland compositor on 2026-12-23.
NOT CHECKED there: the drawn window on Wayland, the file dialog, SELinux (a
container does not show it) and a graphics card. Kinoite and Bluefin were not
tried. Fedora builds Mesa without H.264 and H.265 for the graphics chip, so
films and shared screens must work without it.

## Older profiles

From the first download for friends on, every newer Lalia opens every older
profile. `two-copies.py` and `silverblue.py` check that with `--old`: an older
app writes two made-up profiles, the new one opens them and must have the same
messages, and an old and a new copy talk to each other. The first copy opens its
profile alone, so nobody can send again what got lost. Both apps need the same
features for it. No older app saves in today's way yet, so on 2026-12-26 the same
pack was the old and the new one. That shows only that the check runs, not that a
changed table is carried over. The first download for friends will be kept as the
old one.

## Starting an app that is not signed

The text for friends is in [`tool/start`](../tool/start), and each download
holds its own as `READ ME.txt`. In short: on Windows choose "More info", then
"Run anyway". On macOS open the app once, then choose "Open Anyway" in
Privacy & Security. Smart App Control on Windows 11 has no such button. There
the app needs a signature.

Lalia can reach whatever you can reach on your computer, on all three systems;
on macOS it does not run inside Apple's sandbox.

## A trial on two computers

    tool/two-computers.sh APP.tar.gz LALIA_PROFILE_BINARY OUT

makes one Linux archive for each computer. They hold the app and two synthetic
profiles that already know each other, so nobody has to sign in. Unpack each on
one computer and run `start` in it: it prints the line to enter on the other
computer. Each of the two needs the address of the other one. Started like that
on the same network, they ask no relay. With `start relays` they find each other
through the relays on the Internet.

## Source snapshot

    python3 tool/public-snapshot.py OUT --words FILE --on REPOSITORY

makes one commit on top of the branch `main` of REPOSITORY, the address of the
public copy, in the new folder OUT. It names every file that is new, changed or
gone, and writes the difference into OUT.diff. It refuses private details and sends nothing. FILE
holds more names that must never appear, one in each line. Keep it outside the
repository. A person reads the difference, then pushes the commit to `main`
without force. Nothing starts by that. The builds start by hand:

    gh workflow run native.yml --ref main

## One part on real machines

    gh workflow run part.yml --ref main -f part=sound -f system=windows-2025

builds one part of the app on GitHub's Windows or Macs and runs its tests, without
the rest of the app. [`part.yml`](../.github/workflows/part.yml) says how a part is
added in `tool/parts`. The libraries and what Cargo built are kept for the next
run. `native.yml` keeps nothing and builds everything anew.

| Part | What it shows |
| --- | --- |
| `core` | The Rust library of the app compiles, and the tests of files and folders that differ between systems |
| `sound` | Our own sound code with the chosen settings, on invented sound: `apm_test`, `engine_test` and the Rust tests |
| `player` | GStreamer's own packages play every format that we promise, with the plug-ins of our player only |

## Libraries for voice

The workflow [`voice.yml`](../.github/workflows/voice.yml) builds only what
voice needs, on Windows and both kinds of Mac: Opus, the echo canceller of
WebRTC and RNNoise with [`voice-libs.sh`](../tool/voice-libs.sh), and the
strong noise suppression DeepFilterNet 3. [`voice-probe`](../tool/voice-probe)
then gives each of them invented sound and looks at what comes out. It says
nothing about real microphones and loudspeakers, and keeps no files. The Mac
with an Intel processor also builds them for Apple processors, but only the
other Mac can run those.

`voice-libs.sh` is also the way for the Linux download, because Guix cannot
build for the oldest system we support. Our own app from `tool/linux-build`
takes the libraries of [`linux-runtime.scm`](../tool/linux-runtime.scm).
[`voice-libs-test.py`](../tool/voice-libs-test.py) in the shell for it fails
when the two differ in a version.

    gh workflow run voice.yml --ref main

## Windows under Wine

    tool/wine-copies.sh APP_FOLDER PROFILE_TOOL OUT

runs the same check under Wine with its own prefix, display and sound server,
and removes the prefix at the end. Wine cannot show screen capture (Desktop
Duplication, Windows Graphics Capture), the sound of a single program,
hardware video, or keys pressed while another window has the focus. Playing
sound, recording it, recording everything that plays, and decoding H.264 do
work there. The app for Windows does none of that yet.

## What a Windows machine offers

[`windows-probe`](../tool/windows-probe/probe.cc) answers with YES or NO and a
number whether a machine can capture a window, record the sound of a single
program, see a key while another window has the focus, and encode H.264. The
workflow runs it on Windows and keeps the answers in `windows-probe.txt`. It
records only its own window and tones, and presses F8 and F9 itself.

## Test on a real Windows computer

About 20 minutes, one sitting. It is for a build that already passed on GitHub
and under Wine. Download one zip file, extract it, and start `lalia.exe`. A
second person sits at another computer. Skip a step when the build does not
have that part yet, and write "not there".

1. **Start.** What did Windows say before the window came up? Take a photo.
2. **Chat.** Send a message, and one with an accent and an emoji. Do both
   arrive, and do the answers?
3. **Restart.** Close Lalia and start it again. Is everything still there?
   Does a message arrive that was sent while it was closed?
4. **Sleep.** Close the lid for a minute. Do messages arrive afterwards?
5. **Sound.** Talk for a minute with a headset, then unplug it. Is there an
   echo, a gap or silence?
6. **Push-to-talk.** Hold the key inside a full-screen game, and with another
   window in front. Does the microphone show open only while it is held?
7. **Watch a stream** for two minutes. Is it smooth, and does the sound fit?
8. **Show a stream** of a game, then of one window. Does the other person see
   the right window and hear the game, but not themselves?
9. **Files**, as in the next section.

At the end press Windows+R, enter `%LOCALAPPDATA%\lalia-profiles` and send
the newest file whose name ends in `-log.txt`. It holds times, numbers and places in the program, but no
messages, names, keys or addresses. Never send a
folder from there.

## Files on Windows and macOS: checked in part

On 2026-12-24 two copies pasted files, sent them to each other and downloaded
them, before and after a restart, on GitHub's Windows and on its Macs with an
Intel and with an Apple processor.

The workflow also pastes, drops and chooses files and pictures in the real
window (`tool/desktop-files.py`), with a core that only writes down what comes.
On 24 December all of it came as it should on Windows and on the Macs with both
processors, in an older form of this check and of the app.

NOT CHECKED: no person has tried any of it. Try it on a real Windows computer and
on a real Mac, with files made for the test:

- Press the paperclip twice quickly. Only one dialog may come. Choose two files
  at once: both wait above the message field.
- Drop two files on the open chat. Both wait, in their order. A folder is refused
  in words.
- Copy a file in Explorer or Finder and paste it with Ctrl+V or Cmd+V. It waits.
- Paste a screenshot, and drag a picture out of a browser. Each waits as a
  picture.
- Enter a full path where one is asked for: `C:\…`, `\\server\…` or `/Users/…`.
