# Desktop apps in v0.0.3

The three desktop packs built from `f0ef730de` include voice calls, screen
sharing, the film player and extensions. The [short Linux build](../README.md#build-it)
omits those features. Neither build includes FIDO2 security keys.

## Which build to use

Start the [Desktop apps workflow](../.github/workflows/native.yml) by hand.
Use a separate run for each row and leave the other inputs empty or off.

| System | Workflow input | Pack |
| --- | --- | --- |
| Linux x86-64 | Defaults (`LALIA_MEDIA=ON` on Linux) | `lalia-linux.tar.gz` |
| Windows 10 or 11 x64 | `windows_voice=true` | `lalia-windows-films.zip` |
| macOS 14 or later, Apple silicon and Intel | `macos_media=true` | `lalia-macos-media.zip` |

The default run also produces `lalia-windows.zip` and `lalia-macos.zip`.
Both omit voice and the film player. The workflow keeps the packs and their
SHA-256 checksums as temporary artifacts for seven days.

- **Linux:** The build uses Ubuntu 22.04. The app needs glibc 2.35 or later,
  GTK 3, OpenGL and libpulse. Screen sharing uses a separate `lalia-share`
  program and needs PipeWire and a desktop portal. Start `lalia` in the
  unpacked folder. The launcher reports missing libraries.
- **Windows:** Extract the whole archive before starting `lalia.exe`.
  Keep `lalia-share.exe` and the player libraries with the app.
- **macOS:** The same `Lalia.app` contains both processor builds. It uses
  the system picker for screen sharing and has an ad hoc signature.

Each pack includes `READ ME.txt` with startup instructions, `SOURCES.txt`
with the source revision, and license notices in `LICENSE.txt`,
`THIRD-PARTY.txt` and `RUST-LIBRARY.html`.

## Extensions

Save a `.lalia` attachment in chat and choose **Review extension**. Check the
permissions before choosing **Install and turn on**. **Install only** leaves
access off. You can change access later in **Settings → Extensions**.
On Windows, remove installed extensions before deleting the app folder.

The workflow builds `lalia-highlight-worker` before the Rust library, enables
`installed-extensions` and checks that the library and worker match.
[`desktop-pack.py`](../tool/desktop-pack.py) puts the worker beside the app
on Linux and Windows and in `Contents/Helpers` on macOS.
See [Writing Lalia extensions](extensions.md) for the authoring tools.

## What the workflow checks

The default builds and the Windows film build use
[`two-copies.py`](../tool/two-copies.py) to exchange messages and files
between two local profiles, restart and check the saved messages. The Linux
build also checks the voice engine and a simulated screen share. The Windows
film build tests playback with the unpacked player library.

The Mac media build has a separate check on Apple silicon for pictures,
subtitles and playback. It doesn't run the two-window check on that pack.
These checks don't establish how well a call or screen share will work over
the Internet or with a particular microphone or graphics card.
