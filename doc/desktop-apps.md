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

| | Built on | Needs | Left out |
| --- | --- | --- | --- |
| Linux | Ubuntu 22.04 | glibc 2.35, GTK 3, OpenGL | voice, player |
| Windows | Windows Server 2025 | Windows 10 or 11 | voice, player |
| macOS | macOS 15, Intel | macOS 10.15 | voice, player |

`desktop-pack.py` refuses an app that needs anything else, or that holds other
fonts than the source. Security keys (FIDO2) are not part of these builds.
Only the older Linux app has voice, video and screen streaming. The new
backend does not offer them yet, so no screen shows them.

GitHub often has no machine with an Apple processor: on 2026-12-23 the build
got one in 2 of 6 tries, and the check on Intel got its machine in 5 of 6. So
the app for macOS is built on an Intel one, for both processors, and
`desktop-pack.py` refuses it if any program or library in it lacks one of them.
If no Apple processor is free for the check, the run says "NOT CHECKED on an
Apple processor", and the other checks count as usual.

## What GitHub's machines have shown

The number is the last run in which the row was green on that machine. A change
to the code of a row makes it NOT CHECKED again. State of 2026-12-24; the app has
no voice yet, so that row is only about its libraries.

| | Windows | Mac, Intel | Mac, Apple |
| --- | --- | --- | --- |
| Two copies: start, messages, files, restart | 51556027919 | 51556027919 | 51556027919 |
| Log off with a sent message and unsent words (the check sends the event) | 51556027919 | 51556027919 | 51556027919 |
| A second Cmd+Q while Lalia closes | - | 51556027919 | NOT CHECKED |
| Files and pictures: paste, drop, choose | 51556027919 | 51556027919 | 51556027919 |
| Several pictures or promised files at once | NOT CHECKED | 51556027919 | 51556027919 |
| Edits of a shared file | 51556027919 | 51556027919 | 51537094145 |
| Voice libraries: Opus, echo, noise | 51530887248 | 51530887248 | 51530887248 |

## Licenses and source

Each download holds `LICENSE.txt` for Lalia, `THIRD-PARTY.txt` from
[`desktop_notices.py`](../tool/desktop_notices.py), the notices of Rust's
standard library in `RUST-LIBRARY.html`, and `SOURCES.txt` with the place of
each part's source. The app lists its Dart packages, the
Flutter engine and the fonts under Settings, "Licenses and source". Packing
stops at a program or library that the table `PARTS` does not name, and at a
Rust crate without its license text. At the end it unpacks the finished archive
and stops if the text or the source of a program, a library, a Rust crate or a
Dart package is not in it, or the text of a font.
[`desktop-notices-test.py`](../tool/desktop-notices-test.py) finds such a crate
for all three systems on any of them, so run it after a change of `Cargo.lock`.
`THIRD-PARTY.txt` and the app link the
source at the commit of the build. So an app for others is built from the
published copy.

## Starting on Linux

The program `lalia` in the download is a small static one. It runs
[`linux.sh`](../tool/start/linux.sh), which asks the system's loader what is
missing and then becomes `lalia-app`, or names the packages in a window, on the
terminal and in the log. Tried in clean containers of Ubuntu 22.04 and 24.04,
Debian 12 and 13, Fedora 45, Arch and openSUSE Tumbleweed on 2026-12-23: the
message came on the bare system, its command installed everything, and then the
app started. A real desktop with a graphics card was not part of it.

Fedora Silverblue has everything already, and nobody has to add a package. In
its unchanged official images 44 and 45 two copies exchanged messages and files
on 2026-12-23, and the app also kept running on GNOME's Wayland compositor.
NOT CHECKED there: the drawn window on Wayland, the file dialog, SELinux (a
container does not show it) and a graphics card. Kinoite and Bluefin were not
tried. Fedora builds Mesa without H.264 and H.265 for the graphics chip, so
films and shared screens must work without it.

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
public copy, in the new folder OUT and lists every file it would publish. It refuses private details and sends nothing. FILE
holds more names that must never appear, one in each line. Keep it outside the
repository. A person reads the difference, then pushes the commit to `main`
without force. Nothing starts by that. The builds start by hand:

    gh workflow run native.yml --ref main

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
All of it came as it should on Windows and on the Macs with both processors.

NOT CHECKED: no person has tried any of it. Try it on a real Windows computer and
on a real Mac, with files made for the test:

- Press the paperclip twice quickly. Only one dialog may come. Choose two files
  at once: both wait above the message field.
- Drop two files on the open chat. Both wait, in their order. A folder is refused
  in words.
- Copy a file in Explorer or Finder and paste it with Ctrl+V or Cmd+V. It waits.
- Paste a screenshot, and drag a picture out of a browser. Each waits as a
  picture.
- Drag an attachment out of a mail program, and a file out of an opened archive.
  Such files exist only inside the other program. On Windows they were tried only
  with the test's own source, never with a real program.
- Enter a full path where one is asked for: `C:\…`, `\\server\…` or `/Users/…`.
