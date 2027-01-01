# Lalia

Lalia is a desktop chat app for a circle of friends. Your device keeps your
chat history and can catch up with other devices after time offline. Devices
connect directly when they can and use relays when they need to. Each device
signs the messages it sends. Messages are encrypted between devices, so a
relay can't read them.

For router QoS, Lalia 0.0.4 prefers local UDP ports 48100–48399 and
falls back to any free port. No firewall change is needed.

It runs on Linux, Windows and macOS, and is written in Rust (network, storage,
encryption, with [iroh](https://github.com/n0-computer/iroh)) and Flutter (the
app).

## What's in v0.0.3

- **Chat** in channels and private chats: replies, reactions, mentions, editing,
  deleting, Markdown, syntax highlighting, pictures and GIFs.
- **Files and folders**: send a file from its original location or share a
  folder for others to browse and follow.
- **Voice** with noise suppression, and sharing a window or the whole screen.
- **Watch films together** in sync. Each viewer can choose from the available
  audio tracks and subtitles.
- **Themes and layouts** you can save as files and post in chat for friends
  to try.
- **[Extensions](doc/extensions.md)**: small signed programs that somebody
  posts in a chat, such as a shared list. They run in a sandbox without access
  to files or the network.
- **[Discord bridge](bridge/README.md)** for friends who haven't moved yet. It
  copies a server's channels into Lalia and, in the code after the `v0.0.3`
  tag, can send text back. Everyone in the Lalia network can read the
  mirrored channels, even private ones the bot can read.

## This is an early version

There's no public app download for v0.0.3. To try it without an account,
build the Linux app below and [open two windows](#try-it-with-two-windows).
For normal sign-in, each network needs a separate
[service](cloudflare/README.md) that decides who can join. It uses Discord
for sign-in. The message bridge is optional.

Lalia hasn't had an independent security review. Changes to the network
protocol or stored data may break compatibility. Keep a separate copy of
anything you can't afford to lose.

## Build it

This builds a Linux x86-64 app for the two-window trial. It leaves out voice
calls, screen sharing, the film player, extensions and FIDO2 security keys.
For the full Linux, Windows and macOS builds, see [Desktop apps](doc/desktop-apps.md).

Start in the root of a fresh checkout of the `v0.0.3` tag. Use Bash with
Rust 1.98.1 (including Cargo) and Flutter 3.41.4 on your path. On Ubuntu
22.04 you also need the usual C and C++ build tools, `clang`, `cmake`,
`ninja-build`, `pkg-config` and `libgtk-3-dev`. Leave `CARGO_TARGET_DIR`
unset so the commands below can find the binaries.

    cargo build --release --locked -p lalia-api --lib --bins \
      --no-default-features --features bundled-sqlite
    cd app
    flutter pub get --enforce-lockfile
    LALIA_MEDIA=OFF flutter build linux --release --no-tree-shake-icons
    cd ..

## Try it with two windows

Stay in the same terminal on your Linux desktop. These commands create a
private folder under your home directory, start a new network and join a
second profile to it. Run them once, before opening the windows.

    trial=$(mktemp -d "$HOME/lalia-demo.XXXXXXXX")
    tool=target/release/lalia-profile
    $tool create "$trial/one" One > "$trial/network.txt"
    $tool prepare "$trial/two" Two @"$trial/network.txt" > "$trial/request.txt"
    $tool admit "$trial/one" @"$trial/request.txt" > "$trial/join.txt"
    $tool join "$trial/two" @"$trial/join.txt"

Open one window per profile. The two copies connect on this computer
without using relays. Ports 47811 and 47812 must be free.

    app=app/build/linux/x64/release/bundle/lalia
    export LALIA_V2_LOCAL_ONLY=1
    LALIA_V2_PROFILE="$trial/one" LALIA_V2_PORT=47811 LALIA_V2_PEER_PORTS=47812 $app &
    LALIA_V2_PROFILE="$trial/two" LALIA_V2_PORT=47812 LALIA_V2_PEER_PORTS=47811 $app &

Send a message in one window and reply in the other. Close both windows,
then repeat just the last block in the same terminal. Both messages should
still be there. The profiles and their keys stay in `$trial` until you
delete that folder.

## Work on it

The Rust tests run in a pinned [Guix](https://guix.gnu.org) environment, which also
has libfido2:

    guix time-machine -C channels.scm -- shell -m manifest.scm
    cargo test --workspace --locked
    cargo clippy --workspace --all-targets --locked -- -D warnings

These commands leave out the capture of a screen. Its tests need PipeWire with its
headers and a portal, which the Guix environment does not have. They make a desktop of
their own and never touch yours. Run them after a change to `backend/screen` or the copy
of moq-video, on an old and a new PipeWire:

    tool/screen-trial/run.sh cargo test -p lalia-screen --features capture,drawn \
        --test nodes -- --ignored

PipeWire 0.3.48 itself sometimes loses the picture of a screen that just changed its
size, and the test then waits in vain; `backend/vendor/moq-video/LALIA.md` has the
numbers.

`tools/landing-tests.toml` names every suite of the repository and what no landing
runs. A new test file, crate or feature has to be added there:

    python3 tools/landing_tests.py check

The app's tests run with `flutter test` in `app`. On Linux, a security key also needs
access to `/dev/hidraw*`; the package libfido2 of most systems brings the rule for it.

Other parts: [`cloudflare`](cloudflare/README.md) is the sign-in service,
[`bridge`](bridge/README.md) collects channels from Discord,
[writing extensions](doc/extensions.md) covers `lalia-kit`, and [`doc`](doc)
holds notes, many of them about the first version.

## License

Copyright (C) 2026 Will Kelly.

Lalia, including the registration service in `cloudflare/`, is free
software. You may redistribute and modify it under the terms of the
[GNU Affero General Public License](LICENSE) as published by the Free
Software Foundation, either version 3 or (at your option) any later
version (`AGPL-3.0-or-later`). It comes without any warranty, including
the implied warranties of merchantability or fitness for a particular
purpose. Third-party software and assets retain their own licenses.
The eight replacement GTK fallback drawings are also available under
[0BSD](tool/notice-supplements/gtk-drawings.txt).
