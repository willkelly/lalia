# Desktop apps for friends

The workflow [`native.yml`](../.github/workflows/native.yml) builds the
apps for Linux (x86-64), Windows (x86-64) and macOS (Apple and Intel
processors). It starts only by hand and has read-only rights. Each app is an
artifact of the run, with its SHA-256. The same run unpacks each app on a
fresh machine and starts two copies with
[`two-copies.py`](../tool/two-copies.py). They exchange messages over
127.0.0.1, close, start again, and must still have the messages. Pictures and
logs are kept as the artifact `check-…`. No relay is contacted.

| | Built on | Needs | Left out |
| --- | --- | --- | --- |
| Linux | Ubuntu 22.04 | glibc 2.35, GTK 3, OpenGL ES (EGL) | voice, player |
| Windows | Windows Server 2025 | Windows 10 or 11 | voice, player |
| macOS | macOS 15 | macOS 10.15 | voice, player |

`desktop-pack.py` refuses an app that needs anything else, or that holds other
fonts than the source. Security keys (FIDO2) are not part of these builds.
Only the older Linux app has voice, video and screen streaming. The new
backend does not offer them yet, so no screen shows them.

## Starting an app that is not signed

The text for friends is in [`tool/start`](../tool/start), and each download
holds its own as `READ ME.txt`. In short: on Windows choose "More info", then
"Run anyway". On macOS open the app once, then choose "Open Anyway" in
Privacy & Security. Smart App Control on Windows 11 has no such button. There
the app needs a signature.

Lalia can reach whatever you can reach on your computer, on all three systems;
on macOS it does not run inside Apple's sandbox.

## Source snapshot

    python3 tool/public-snapshot.py OUT --words FILE

makes a repository with one commit in the new folder OUT and lists every file
it would publish. It refuses private details and sends nothing. FILE
holds more names that must never appear, one in each line. Keep it outside the
repository.

## Windows under Wine

    tool/wine-copies.sh APP_FOLDER PROFILE_TOOL OUT

runs the same check under Wine with its own prefix, display and sound server,
and removes the prefix at the end. Wine cannot show screen capture (Desktop
Duplication, Windows Graphics Capture), the sound of a single program,
hardware video, or keys pressed while another window has the focus.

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

At the end press Windows+R, enter `%LOCALAPPDATA%\Lalia` and send the file
`profile-log.txt`. It holds times, numbers and places in the program, but no
messages, names, keys or addresses. Never send the folder `profile`.
