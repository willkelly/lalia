# Lalia

Lalia is a chat app for a circle of friends. The apps talk to each other
directly, without a server that reads along. Messages are encrypted from device
to device and signed by the device that wrote them. Every device keeps its own
copy, and devices that were offline get what they missed from the others.

It is written in Rust (network, storage, encryption, with
[iroh](https://github.com/n0-computer/iroh)) and Flutter (the app), and is meant
for Linux, Windows and macOS first.

## This is an early version

- Things change without notice, also the network format and the stored data.
  Don't keep anything in it that you can't lose.
- It has not had an independent security review.
- What works now: channels and private chats with text, replies, reactions,
  editing and deleting. The app has no screen yet for making or joining a
  network; a small command does that (below).
- Voice works on Linux, in an app that is built with the parts for sound (below).
- Files, shared notes and watching together existed in the
  [first version](doc/first-network.md) and are being rebuilt.
- There are no releases to download, and we can't promise support.

## Build it

You need Flutter 3.41.4, Rust 1.98.1 and a C compiler. On Linux also clang,
CMake, Ninja, pkg-config and the GTK 3 development files; on Windows Visual
Studio with C++; on macOS Xcode.

    cargo build --release --locked -p lalia-api --lib --bins \
      --no-default-features --features bundled-sqlite
    cd app
    flutter pub get --enforce-lockfile
    LALIA_MEDIA=OFF flutter build linux --release --no-tree-shake-icons

Use `windows` or `macos` in place of `linux`. For macOS build the library for both
processors first, as [the workflow](.github/workflows/native.yml) does. It is the
exact recipe for all three systems and starts only by hand. What each app needs
is in [Desktop apps](doc/desktop-apps.md).

`LALIA_MEDIA=OFF` leaves out calls, screen sharing and the video player. They need
more libraries, which `desktop.scm` lists.
`--no-default-features` leaves out security keys, which need libfido2.

## Try it with two windows

`lalia-profile` makes profiles while the app is closed. Each file below is one
line of text and holds no secret key.

    tool=target/release/lalia-profile
    $tool create ~/lalia-anna Anna > network.txt
    $tool prepare ~/lalia-ben Ben @network.txt > request.txt
    $tool admit ~/lalia-anna @request.txt > join.txt
    $tool join ~/lalia-ben @join.txt

Then start the app once for each. These settings keep both on this computer:

    app=app/build/linux/x64/release/bundle/lalia
    export LALIA_V2_LOCAL_ONLY=1
    LALIA_V2_PROFILE=~/lalia-anna LALIA_V2_PORT=47811 LALIA_V2_PEER_PORTS=47812 $app &
    LALIA_V2_PROFILE=~/lalia-ben LALIA_V2_PORT=47812 LALIA_V2_PEER_PORTS=47811 $app &

Without them the app also uses relays on the Internet to reach other devices.
[`tool/two-copies.py`](tool/two-copies.py) does all of this by itself and checks
that messages arrive and survive a restart.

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
