# Lalia

A peer-to-peer chat and collaboration prototype. In a
[network](#start-a-network), members can pass signed text along to other
members, even when the author is offline. **General** and the channels
members create support encrypted text, [on-demand file transfers](doc/files.md#general-network-files)
and [watch parties](doc/watch.md#general-watch-parties). They share one
[live folder directory](doc/library.md#live-network-folders). General also
supports replies, reactions, shared notes and a calendar. All channels,
including the text-only **Safe mode**, are public to the network.

Separate [two-peer profiles](#chat-between-two-paired-peers) support
ordinary chat, previews, replies, reactions, offline shared notes,
[verified file transfers](doc/files.md) and
[synchronized playback controls](doc/watch.md).
See [native platforms](doc/platforms.md) for current support and port plans.

## Native build checks

[GitHub Actions](.github/workflows/native.yml) tests the Rust core,
encrypted storage and selected Flutter suites on Ubuntu, then checks the
Linux app with both drivers. The macOS, Windows, iOS and Android jobs
compile the Flutter runners in release mode. Those four ports still need
the native peer and media integration described in [the platform plan](doc/platforms.md).
The iOS check skips signing; the Android project uses a debug key.
These checks do not upload binaries, publish releases or deploy services.

For a distributable Linux build use the [pinned Guix release process](doc/linux-distribution.md).
It also checks relocation, playback, notices and the matching source kit.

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
[0BSD](tool/notice-supplements/guix/gtk+-3.24.52/Drawings.txt).

## Rust backend

From the repository root, enter the pinned Guix environment:

```sh
guix time-machine -C channels.scm -- shell -m manifest.scm
cargo build --locked
cargo test --workspace --locked
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo fmt --all --check
```

If already on that revision, use `guix shell -m manifest.scm` instead.
Cargo fetches the locked dependencies on the first build.

With Flutter and Dart on `PATH`, run `app/tool/embedded-test` for the
[Linux simulator gate](doc/platforms.md#opt-in-simulator-check). It builds
the child and experimental library and requires both in the Dart suites.

Try the [JSON Lines protocol](doc/contract.md) with an in-memory session:

```sh
target/debug/lalia-core <<'EOF'
{"op":"submit","chat":"#dev","id":"m42","text":"Meet at six?"}
{"op":"online","value":true}
{"op":"timeout","chat":"#dev","id":"m42","attempt":1}
{"op":"retry","chat":"#dev","id":"m42"}
{"op":"receipt","chat":"#dev","id":"m42","kind":"history"}
{"op":"receipt","chat":"#dev","id":"m42","kind":"peer"}
{"op":"edit","chat":"#dev","id":"notes","base":0,"text":"Bring a cable"}
{"op":"edited","chat":"#dev","id":"notes","author":"mira","at":13,"delete":0,"insert":" and a charger"}
EOF
```

Pass a path to a new file to keep the local outbox between sessions.
The parent directory must exist. An empty file is treated as possible
truncation, never reset. Once the store has a journal, **keep the state
file and its `.journal` sibling together**. Stop the driver before
copying them. Older single-file snapshots migrate on the next change.
Use `{"op":"snapshot"}` to inspect it after restarting. The default
driver accepts simulated network events; it never sends messages on
its own.

Run `target/debug/lalia-core --setup` without a state file to exercise
[invitation review and pairing](doc/contract.md#simulated-setup) offline.
Use `lalia:invite/demo` for the direct route, `lalia:invite/registered`
to require a trusted registrar, or `lalia:invite/expired` to test refusal.
For two independent identities, run a second simulator with `--setup --other`.
In Flutter, launch one window with `LALIA_SIMULATE_SETUP=1` and another
with `LALIA_SIMULATE_SETUP=2`. You can exchange links between these windows;
their chats are separate simulations.

The `lalia-core` Rust library has no network or async runtime dependencies. Its `State::step`
takes one typed input and returns a candidate state and
send effects. No clocks, disk access or networking run inside a transition.
`Driver` owns the state, locks the store and commits before releasing
effects. After an initial snapshot it appends changed rows and note deltas, syncs
the journal, then atomically publishes its length and checksum. Recovery
ignores an uncommitted tail and refuses damaged committed data. Clients
can request per-chat history windows. Hegel generates command traces that interleave
two audiences, retries, late receipts and replayed reactions. Other properties
check Unicode edits and convergence when two authors work offline. The Iroh
adapter tests use local endpoints and explicit application acknowledgments.

## Start a network

Lalia is unreleased. The network format is still under development;
the two-peer fixture is not the future network format.

This example sets up Alice—Bob—Carol on one machine. Alice and Carol
exchange posts through Bob without a direct connection.
**Everyone in the network can read every public channel**, including new members
catching up on retained posts. General and member-created channels encrypt
each post separately and share its key only over compatible authenticated
links. Safe mode uses
only Iroh's connection encryption and works between different generations.
You must choose Safe mode explicitly.

On Linux, open Lalia and choose **Create or join a network**. A founder
chooses **Start a network**. A guest chooses **Paste network pin** with
the pin copied by an existing member under **Invite a member**. Write
down the recovery code and retype it when prompted. A guest can reopen
the same profile later to finish joining. Stop the app before using the
same profile elsewhere. To set up a separate profile on the same computer,
launch with `LALIA_PAIR_PROFILE` set to a new, empty directory.

In an empty General channel, **Invite someone or pair a device** opens
the setup confirmation. Once you have other members, **View connections**
shows your device links while offline. You can also reach both from
**Devices & recovery…** in the sidebar.

For profiles on one computer or using a [shared relay](#connect-across-nat),
select **Choose a local port**. This fills in a loopback address using a
currently available UDP port. Check the address before continuing. For a
direct connection between computers, enter a reachable IP and port instead.

For command-line setup, use a new, empty directory per device. Run these
commands from the repository root after building. They prepare the
profiles offline. Each
new account needs its own [recovery code](doc/recovery.md). In a private
Bash terminal, write down each code when shown and type it back from
your copy. Stop if any command fails.

```bash
peer=target/debug/lalia-peer
demo=$(mktemp -d "$HOME/lalia-demo.XXXXXXXX")
signup() {
  local profile=$1 code copy
  shift
  code=$("$peer" "$profile" network recovery-code) || return 1
  printf 'Save this code offline for %s:\n%s\n' "$profile" "$code" >&2
  read -rs -p 'Retype the code: ' copy || return 1
  echo >&2
  [[ $code == "$copy" ]] || { echo 'Codes differ.' >&2; return 1; }
  printf '%s\n' "$copy" | "$peer" "$profile" network "$@"
}
signup "$demo/alice" create 127.0.0.1:48101 --name Alice > "$demo/pin.json"
signup "$demo/bob" request 127.0.0.1:48102 "$demo/pin.json" --name Bob > "$demo/bob-request.json"
"$peer" "$demo/alice" network invite "$demo/bob-request.json" > "$demo/bob-invitation.json"
"$peer" "$demo/bob" network join "$demo/bob-invitation.json"

signup "$demo/carol" request 127.0.0.1:48103 "$demo/pin.json" --name Carol > "$demo/carol-request.json"
"$peer" "$demo/bob" network invite "$demo/carol-request.json" > "$demo/carol-invitation.json"
"$peer" "$demo/carol" network join "$demo/carol-invitation.json"
echo "$demo"
```

On separate machines, use reachable local IP addresses and fixed UDP
ports or [configure a shared relay](#connect-across-nat). Exchange only
the redirected JSON files over a trusted channel.
The inviter supplies the original network pin before `request`. Verify who sent each
request or invitation and check its `contact.endpoint` and `contact.address`.
**`invite` admits the account immediately** and saves the direct route.
Any active member can invite. Return the invitation to the requester to
`join` in the same directory used for `request`. The files disclose public
keys and contacts; the invitation includes membership proofs. Keep the
profile directories private. The keys are unencrypted. After device loss,
use the saved code and [a current member's signed offer](doc/recovery.md#recover-after-device-loss)
to install a replacement in an empty profile.

Stop the driver before issuing membership commands, including `invite`.
With member links off, a member with one contact depends on that contact
for all traffic.

Start `target/debug/lalia-peer "$demo/alice"` in one terminal. In two
others, set `demo` to the printed path and start the `bob` and `carol`
profiles the same way. Send `{"op":"snapshot","seq":1}` to each. Check
that `network_id` matches and that Bob has two online `routes`. On
Alice, send:

```json
{"op":"submit","seq":2,"chat":"#general","id":"a1","text":"Hello Carol"}
```

On Carol's terminal, look for Alice's `local_endpoint` as the author.
Alice's `sent` means a direct peer accepted the post, not that Carol has
it. Bob can forward it later, even across a restart. Each device caches all
accepted General text on disk. Safe mode normally keeps bodies for about a
week after first local receipt, protecting unsent originals until another
device confirms the full body. EOF stops each process.
To use Flutter instead, launch the [desktop app](#linux-desktop) with
`LALIA_PROFILE` set to the device directory. A fresh invitation opens General.

With both drivers stopped, Bob can give Carol a copy of General history
without Alice being online:

```sh
"$peer" "$demo/bob" network share-archive "$demo/history"
"$peer" "$demo/carol" network read-archive "$demo/history"
```

The share is encrypted for current General accounts with certified
history keys. The exporter reports how many accounts lack a key and
refuses to create a share with no recipients. Readers need their own
profile keys and the membership records used by the exporter.
For a [private checkpoint](doc/history.md#sender-epochs) that also
preserves this device's receipts, use `archive` and `restore-archive`.
Keep the profile keys separately. If a post lacks its signed archive
envelope or sender grant, the exporter saves the available subset,
reports skipped posts and exits with an error. Sync with an up-to-date
peer and export to a new directory to fill the gaps.

The [history recovery plan](doc/history.md#proposed-topology) uses always-on
peers to serve years of sealed history. A new device would show recent
messages first, fill in older text in the background and fetch attachments
and media on demand, including from search results.

Each profile has one local bind and one address per direct contact.
By default, connections use direct UDP and must start at the configured
IP and port. There is no automatic address update.
Learning a membership proof adds no address. Each device supports
**64 active links**. At that limit, ask another member to
invite a friend. The network itself can have more members.

### Connect across NAT

New, paired and recovered network devices start on **Lalia relays**.
They try direct UDP and use `relay1.wilk.dev` and `relay2.wilk.dev`.
If both are unavailable, Lalia uses the public Iroh relays. The operator
relays currently accept only the test network's approved devices.

In this mode, Lalia publishes your endpoint ID and home relay in n0's
public Iroh directory. The listing contains no direct IP addresses,
member list or chat content. n0 can see the connection's source IP and
the endpoint IDs you look up. Lalia accepts only known relay URLs from
signed results. It checks the member's identity and network on connection.
If a member uses public fallback, Lalia can try public Iroh relays for
that member even when your own operator connection works. An offline
member can also trigger this attempt. Direct-only and custom modes skip
both public lookup and automatic public fallback.

To change this, open **Connection settings** in desktop setup. From chat
use **Devices & recovery…** to get there. For a custom relay choose
**Direct and relay** or **Relay only**, enter the same trusted HTTPS
Iroh relay URL on both devices and select **Save connection**.

**Connect to other members** is on by default for all
relay modes. This lets you keep syncing when the computer that paired or
invited you is offline. Both devices must have this setting on and know
each other's signed membership. For example, after
pairing a laptop, let your original computer sync the new membership with
your friend before taking it offline. The laptop and your friend can then
reach each other without exchanging IP addresses by hand.

This includes future members. Clear the checkbox to connect only to
exchanged contacts. Editing the URL or switching between relay modes
keeps your choice. **Upgrading:** older profiles that omitted the relay
setting now use Lalia relays. Older writers could omit a member opt-out
or a direct-only choice; omitted choices now use the defaults.
To opt out, clear the checkbox and save again.

Each device can connect to up to four devices on each of six nearby
accounts and four of your other devices. Larger networks may need an
intermediate peer. With this option on, you can add up to 36 active
exchanged contacts. Turn it off if you need more. If a membership
change brings back enough contacts to exceed 36, Lalia pauses additional
chat links to keep those contacts within the 64-link limit.

Every mode except **Relay only** can expose your IP address to
the other endpoint, including during a removal notice. **Relay only**
skips direct UDP; it does not change the contact addresses exchanged
during setup. **Direct only** connects only to exchanged addresses and
persists across restarts. The setting belongs to one installation. It never travels
in an invitation, pairing approval or recovery exchange.

With the peer stopped, the CLI equivalent is:

```sh
"$peer" "$demo/alice" network connection
# Use the revision from that command to save one of these settings.
"$peer" "$demo/alice" network set-connection REVISION lalia
"$peer" "$demo/alice" network set-connection REVISION automatic https://relay.example.org/
"$peer" "$demo/alice" network set-connection REVISION relay-only https://relay.example.org/
# Append --no-members to any relay mode to opt out, or --members to re-enable.
"$peer" "$demo/alice" network set-connection REVISION relay-only https://relay.example.org/ --no-members
"$peer" "$demo/alice" network set-connection REVISION direct
```

For a single launch on a profile using Lalia relays:

```sh
LALIA_RELAY=https://relay.example.org/ "$peer" "$demo/alice"
# Or skip relays for this launch:
LALIA_RELAY=direct "$peer" "$demo/alice"
```

A custom URL enables that relay alongside direct UDP, preserving the member choice.
The relay can see endpoint IDs, IP addresses and traffic patterns, even
when a direct path is available. Iroh encrypts traffic between devices.
To opt out, save a connection with member links off before using the
launcher. A matching launcher respects the saved setting.

The sidebar shows **Online via relay** when all connections use relays,
**Online** for other connections and **Offline** when no other device
is connected. Hover over that status to see the number using each path. Select
it to see live device connections without closing chat. Expand a device
to compare its full endpoint ID. A member can have several devices.

To prevent direct UDP, set `LALIA_RELAY_ONLY=1` as well. Provisioning
still requires an address and port, but the active peer skips the UDP
bind. For a private relay, `LALIA_RELAY_CA` can name one DER-encoded CA
certificate to use instead of Iroh's built-in roots. The relay certificate
must match the URL. For example:

```sh
LALIA_RELAY=https://relay.example.org/ LALIA_RELAY_ONLY=1 \
  LALIA_RELAY_CA=/path/to/ca.der "$peer" "$demo/alice"
```

The launch variables do not edit the profile. If they conflict with a
saved custom or direct-only mode, startup fails. Unset them to use the
saved setting. Older builds may reject profiles with explicit settings.

### Add another device to your account

Stop the network app on the computer with the current account root key.
After [account recovery](doc/recovery.md#recover-after-device-loss), use
the replacement computer as the approving computer in the steps below.
Use a **new, empty directory** on the other device. Each device signs
its own posts and can stay online while the other is in use. Pairing
gives the new device access to the account's history. The approving
computer keeps the account root.

On the desktop, open **Devices & recovery…** on the approving computer
and select **Create offer**. On the new computer, open Lalia. Send the offer to
that device privately and choose **Paste offer**. Return its request,
then send the reveal back. Read the 12 characters from the new screen
and type them on the approving computer. Copy the approval back to
the new device and select **Join network**. If you use a relay, configure
it on the new device before opening chat.

For example, using Alice's profile above and a second local port, run
the `alice` commands on the original computer and the `laptop` commands
on the new one. On separate computers, use reachable addresses or a
[shared relay](#connect-across-nat) and
transfer just the JSON files privately after each step.

```sh
"$peer" "$demo/alice" network pair-offer > "$demo/offer.json"
"$peer" "$demo/laptop" network pair-request 127.0.0.1:48104 "$demo/offer.json" > "$demo/request.json"
"$peer" "$demo/alice" network pair-reveal "$demo/request.json" > "$demo/reveal.json"
"$peer" "$demo/laptop" network pair-code "$demo/reveal.json"
```

Read the **12 hexadecimal digits** directly from the new device's
screen and type them followed by Enter when `pair-approve` waits for input
on the original computer.
Never use a code sent alongside the files. The original computer
checks the code before granting access.

```sh
"$peer" "$demo/alice" network pair-approve "$demo/request.json" > "$demo/approval.json"
"$peer" "$demo/laptop" network pair-join "$demo/approval.json"
```

Before approval you can repeat `pair-offer`, recover the request with
`network pair-pending` on the new device and repeat `pair-reveal` for
that same request. To start over, run `network pair-cancel` on each
device. A wrong code already cancels the original computer's offer:
cancel the pending request on the new device and start with a fresh offer.

Approval takes effect immediately. Cancellation cannot revoke access.
If you lose the approval, repeat `pair-approve` with the same request
and code **before** starting another offer. Start both profiles to sync
prior messages. By default the new device connects only to the approving
computer. To reach other devices, see [Connect across NAT](#connect-across-nat).
It can also read General shares made for the account before
pairing.

To [remove a lost paired device](doc/recovery.md#remove-a-lost-paired-device),
open **Devices** in profile setup on the computer holding the account root.
From the command line, stop the driver and run `lalia-peer PROFILE network
devices`. Use the full endpoint ID and the reviewed directory tip with
`lalia-peer PROFILE network revoke-device ENDPOINT EXPECTED_TIP`.
This rotates the account history key and distributes it to the remaining
devices as they sync. The removed device keeps its earlier copies.

### Rotate your account signing key

Routine rotation cannot protect against a copied root key. If you think
the root was copied, use the [offline recovery code](doc/recovery.md)
issued at sign-up to replace the account keys and retire lost devices.

Stop the peer on the device holding the account root and run
`lalia-peer PROFILE network rotate-root`. The command generates a fresh
key locally and is silent on success. Your account, paired devices,
names and message history stay the same. Restart the peer to share the
signed change.

If interrupted, keep `network.root` and `network.root.pending` private
and in place. Run the command again to finish the pending rotation before
pairing or making other changes that require the root. Once it succeeds,
running it again starts a new rotation.

### Manage membership

Stop the founder's driver before making changes. Use the member's full
public endpoint ID from their snapshot, verified independently. These
commands act on the **whole account**, even for an indirect contact once
the founder has received its membership proof:

```text
lalia-peer DIRECTORY network members
lalia-peer FOUNDER_DIRECTORY network trust ENDPOINT
lalia-peer FOUNDER_DIRECTORY network withdraw-trust ENDPOINT
lalia-peer FOUNDER_DIRECTORY network remove ENDPOINT
```

`members` lists certified account revisions and their endpoints, including
historical ones. If an endpoint appears under multiple revisions, replace
`ENDPOINT` with `revision:` followed by the full revision ID. `trust` makes
an ordinary member a trustee. Use `withdraw-trust` for each trusted revision
before removing the whole account. The founder can act directly, or
[three trustees can sign together](doc/trustees.md).

Restart to share changes. Peers that learn a removal drop the affected
routes and stop sharing posts outside the witnessed history. A removed device reconnecting to a
direct contact can receive proof of its removal, but no further messages.
See the
[network profile and snapshot contract](doc/contract.md#network-profiles).

## Linux desktop

The matching `…-linux-<architecture>-src.tar.gz` is a
[Linux source bundle](doc/linux-materials.md#rebuild-or-modify). It includes
the full Lalia checkout and a local Cargo registry for x86_64 and AArch64
GNU/Linux. Other targets use the same Git revision and original lockfiles
with their own platform dependencies.

Install Flutter 3.41.4 and make it available on `PATH`. From the repository
root, populate the dependency caches once (requires network access):

```sh
guix time-machine -C channels.scm -- shell -m manifest.scm -- cargo fetch --locked
flutter precache --linux
(cd app && flutter pub get --enforce-lockfile)
```

The Guix channel is pinned. Flutter is supplied separately; the build
checks its version and uses cached Cargo and pub dependencies. On systems
with RAM-backed temporary storage, set `TMPDIR` to a disk-backed directory
before building or testing.

```sh
guix time-machine -C channels.scm -- shell --pure --preserve='^TMPDIR$' \
  -m manifest.scm -m desktop.scm \
  -- tool/linux-build "$(command -v flutter)"
bundle=app/build/linux/x64/debug/bundle
"$bundle/lalia"
```

Use `arm64` instead of `x64` on AArch64. For a release bundle append
`release` after the Flutter path and replace `debug` by `release` in
the bundle path. These binaries use the build environment's Guix store
libraries. The bundle contains the Flutter
app and both Rust drivers. A plain launch uses `$XDG_DATA_HOME/lalia/default`
(normally `~/.local/share/lalia/default`). It resumes setup or reopens
chat there. **Try the offline demo** on first launch or run
`lalia --offline-demo` any time for an in-memory simulation.
To run the simulator directly, set `LALIA_CORE` to the path
of `lalia-core`; `LALIA_STATE` names its optional state file. To open a
[network profile](#start-a-network), stop its command-line driver and run:

```sh
LALIA_PROFILE="$demo/alice" "$bundle/lalia"
```

`LALIA_PROFILE` opens an installed network (`network.json`) straight
in chat. A two-peer profile (`peer.json`) or an empty directory opens
two-peer setup. Having both files is an error. Use `LALIA_PAIR_PROFILE`
to finish a pending network request. Do not combine
`LALIA_PROFILE` with `LALIA_SIMULATE_SETUP=1` or `2`.

### Chat in several conversations

Shift-click a conversation to open it beside the current one. The input
below the active column shows where you're typing. Click its destination or press
Ctrl+K to find a conversation by name, ID or shortcut number. Clicking
another pane restores its draft, selection and reply. Choosing **Reply**
also changes the destination; reacting to a message doesn't.
Keyboard switches take effect immediately: the next key, including Enter,
goes to the selected conversation even before the screen redraws.

On a new network, click **+** beside **Channels** to create an encrypted
text channel. All members can post there, including while offline. The
channel stays in Lalia. If two channels have the same name, a short code
distinguishes them. The founder of an older network can enable channels
with `lalia-peer DIR network enable-channels` while the app is closed.
Older clients can relay the history, but show a placeholder in General
for every channel creation and post. Update to see the separate channels.

Use `/join #channel` to open a listed channel, `/reply text` after
selecting a reply, and `/help` to see the commands. Start a message with
`//` for a literal slash.
Use `/nick Sam Lee` on the device holding your account root to change
your public name across the network. Older names remain in the signed
directory. A member's private label for you takes precedence.

On a network, choose **New message…** or **Members** and click the
message button next to a person. `/query Bob Lee` opens a conversation;
`/msg "Bob Lee" hello` sends a private message. Use the whole name shown
in Members or the full account ID. If a name is ambiguous, has changed
hands, or was restored in an unsent draft, check the destination and
re-enter it. Paired chats use their existing direct conversations.

Private text waits on the sending device until it connects to the
recipient's devices. **Sent** means at least one has saved a copy.
Other devices on your account get copies from the sending device too.
There are no read receipts. Expand a person in **Members** to block or
unblock direct messages on this device. Blocking keeps existing history;
queued messages can arrive after unblocking.

**Members** groups devices by account. A connection is evidence of a
link to a device, not of someone's availability. Each
mirrored Discord channel or thread has its own incoming-only history.
Renaming it keeps the same history and local draft.

### Share files and watch together in General

* **Post a file:** Paste files into the composer, drop them on the chat
  or use the paperclip. Review the names and confirm. The post stays in
  history and refers to that copy, even if you edit the original later.
* **Share a live folder:** Open **Shared files → Shared folders → Share
  a folder…**. Check the scan before sharing. Lalia asks you to review
  changes unless you select **Automatically publish future changes**.
  Other members can browse the folder only while connected to your device.
* **Get a copy:** In **Shared folders**, check the size and free space.
  **Download folder** saves a one-time copy under `Downloads/Lalia` or
  your chosen location. Check **Follow** on a folder or subfolder to keep
  it up to date. Unchecking it keeps your files. **Reshare downloaded
  files** is on by default and also covers chat downloads and video blocks.
* **Restore a file you deleted:** Deleting a synced file removes only your
  copy. Under **Following**, choose **Check now** to update **Removed here**,
  then **Get it again** to download the latest version. Deleting a subfolder
  also skips new files inside it. Restoring one file keeps that rule;
  **Get folder again** resumes the whole subfolder.
* **Watch a video:** Choose **Watch together** on a General file, check
  the preview and select **Host in General**. Viewers stream the parts
  you play and can request control. Volume and mute are local.
  Escape exits fullscreen without leaving the room. If the host ends
  the party, choose **Continue on my own** to keep watching privately
  or **Start a watch party** to invite others. The new party starts
  paused where the previous host stopped.

### Test the desktop

Run the [Flutter tests](app/README.md#tests) with both drivers to include
the Rust/Dart differential properties, restart and real pairing tests:

```sh
LALIA_CORE="$PWD/$bundle/lalia-core" LALIA_PEER="$PWD/$bundle/lalia-peer" \
  app/tool/test
```

To run just the paired chat and calendar gate after building, use the
same checkout and bundle. It needs unprivileged user namespaces but no
display. Flutter and both peers share a private loopback with no external
network access.

```sh
guix time-machine -C channels.scm -- shell --pure --preserve='^TMPDIR$' \
  -m manifest.scm -m desktop.scm iproute2 libcap \
  -- app/tool/linux-test --paired "$bundle" "$(command -v flutter)"
```

To exercise the built app with its bundled simulator, and with its
bundled peer against a second peer on loopback, run the integration
tests from a graphical session after building the Rust drivers:

```sh
guix time-machine -C channels.scm -- shell -m manifest.scm -m desktop.scm \
  -- app/tool/linux-test
```

On Sway with IBus running, Lalia prefers the GTK IBus module to keep
rapid Return presses in order with the text. GNOME and KDE keep their
normal input path. Set `LALIA_WAYLAND_IBUS=0` to disable the preference
or `LALIA_WAYLAND_IBUS=1` to request it on another Wayland desktop.
An explicit `GTK_IM_MODULE` takes precedence.

To check native keyboard input on a built bundle, use a private X display
and two fresh loopback profiles. This types at different speeds and checks
the exact lines received by the second peer, including a zero-delay burst,
dead keys, switching conversations and Return during composition. Flutter
widget tests bypass the GTK input method and cannot check its ordering
against Enter. The Linux runner uses the `lalia/key-fence` channel to keep
typing in order when sending a draft or changing conversations. See
[native input checks](doc/native-input.md).

```sh
guix shell python xorg-server xdotool setxkbmap xev -- python3 tool/linux-typing.py "$bundle"
```

Also run the [GNOME header-bar and private IBus checks](doc/native-input.md)
on the release bundle. The `--header-bar` checks need `python-xlib`.

For distribution, set `LALIA_TEST_RELAY` to the absolute path of
`iroh-relay` 1.7.0 and `LALIA_PRE_REACTION_PEER` to the absolute path of
`lalia-peer` from `223eb809`. Set `LALIA_LEVEL_2_PEER` to the absolute
path of `lalia-peer` from `d660bd18` and `LALIA_PRE_IMPORT_PEER` to the
absolute path of `lalia-peer` from `b724e3c4`. Run the [checked release build](doc/linux-playback.md#native-check):
`tool/linux-build FLUTTER release --check-playback`. It checks signed text,
history, rosters and network sync in Rust, including a private TLS relay,
a three-peer chain across restarts, General reactions through an older
courier and an incompatible upgrade.
It runs the paired chat, calendar and
[upgrade](doc/safe-mode-ui.md#upgrade-check) tests against the bundled
peer, requires the [frontend properties](#browser-properties) in both
Flutter and Chromium, then verifies rendered pixels, timing,
shutdown and synchronized playback in separate test builds. Only after
all checks pass does it stamp the bundle with the SHA-256 hashes of the
drivers, Flutter runner, libraries and ICU data for collection and release.
Plain `release` builds are for development.

### Relocatable Linux archive

To include the Guix runtime libraries, loader and selected GStreamer
modules with the release bundle, run from the repository root:

```sh
export LALIA_BUNDLE=app/build/linux/x64/release/bundle
guix time-machine -C channels.scm -- build -f tool/linux-pack.scm
```

Before distributing, run the [relocation gate](doc/linux-relocation.md)
(`tool/linux-pack-check`, both user namespaces and PRoot) on the exact
archive printed by `guix pack`.
It tests each launcher with the builder's store hidden, including
desktop link handling, peer input and H.264/AAC playback startup.
From the same clean revision, [collect and review notices and corresponding
source](doc/linux-materials.md) for that archive before garbage collection.
Ship the [verified pair](doc/linux-distribution.md) together: the app
with its notices and the matching `<release>-src.tar.gz`, including
the Worker, recipes and verified upstream links. Never publish the full
builder collection or `store.tar`. Repeat the relocation gate on the
final binary archive.
Unresolved license findings block distribution.

On a Linux machine
of the same architecture, extract into an empty directory and run
`./bin/lalia` from there. Keep the extracted `gnu` directory beside
`bin`. Guix's relocatable launchers use user namespaces or fall back to
PRoot. To request PRoot explicitly, run
`GUIX_EXECUTION_ENGINE=proot ./bin/lalia`. The archive includes the
FFmpeg playback modules, GTK input methods and image loaders. GTK uses
your desktop's icon theme or its built-in fallback icons.
Links and files open with the desktop's default application. The launcher
restores the host's GTK settings for external programs. To use a real
profile, set `LALIA_PROFILE` to its directory before launching.

Registration uses the host's trusted certificates. For a nonstandard
PEM bundle, set `SSL_CERT_FILE` before starting Lalia. This also selects
the bundle for HTTPS link previews. Without an explicit bundle, previews
honor `SSL_CERT_DIR` if set. On Guix hosts, the launcher preserves trust
roots that the archive's own `/gnu/store` would otherwise hide.

## Register a profile

Registration is optional for two-peer profiles. Network profiles use
their own membership proofs and do not support these commands.
First sign-in requires Discord membership and the configured server role.
Visit `/account` on the [registration service](cloudflare/README.md) to
add a passkey, link Google or set up a local username and password.

Use your trusted registry's canonical HTTPS origin (no trailing slash)
in place of the example. Registration uses the profile's Iroh `identity`
and does not require `peer.json`.

```sh
profile="$HOME/.local/share/lalia/a"
target/debug/lalia-peer "$profile" register begin https://auth.example.org
# After checking the account and endpoint in the browser:
target/debug/lalia-peer "$profile" register finish https://auth.example.org
# Type the eight-digit code from your browser on stdin, then press Enter.
target/debug/lalia-peer "$profile" register status https://auth.example.org
```

Each request prints one JSON object with the full `endpoint`. If `begin`
returns `status: "pending"`, open its private `browser_url` in your system
browser. Never log or forward it. Confirm only if **all 64 characters**
of the endpoint match and the Discord ID is yours. Each additional device
links to the same account only after `finish` submits the code. Keep it private;
never pass it as a command-line argument or save it in shell history.
`status` reports `pending`, `code_required`, `retry` or `registered` with
an opaque `account_id`. Registration uses the system proxy settings and
does not follow redirects.

Keep the profile's `registration-*.attempt` files with `identity`. After
uncertain delivery, check `status` or repeat `finish` with the same code.
On `code_required` or `invalid_code`, use `finish` with the code from your
browser. Codes expire within two minutes or after five wrong guesses.
On `retry`, `unknown_attempt`, `code_exhausted` or `code_unavailable`,
repeat `begin` with the same profile and origin. An active code cannot
be replaced before it expires or is exhausted. Requests that fail exit
nonzero; an `error` field gives the reason when a request was made.

For registration during a paired session, add `registration_origin` to
that profile's `peer.json`, alongside the normal pairing settings:

```json
{"remote":"PUBLIC_ID_OF_B","relay":"https://relay.example.org/","registration_origin":"https://auth.example.org"}
```

Restart `lalia-peer` and send the [local JSON Lines commands](doc/contract.md#profile-registration)
`register_begin`, `register_status` and `register_finish`. The profile's
configured origin is the only registration destination. The peer makes
no registration requests until asked. Omit the field to disable this
interface. Treat registration input and output as private.

## Back up or restore an endpoint offline

These commands are for profiles without `network.json`. They back up
**only the Iroh identity** of an existing profile. The backup does
not include chat history, notes, files, pairing settings or registration
attempts. Neither operation contacts a server. Account recovery cannot
replace a lost archive or code.

**Restore does not revoke the original key or any copy.** Use it only
when you know the old device and key are secure. After theft or suspected
compromise, [replace the endpoint](#replace-a-compromised-endpoint) instead.

Choose new paths on separate private storage, then run:

```sh
(
  umask 077
  set -C  # Don't truncate an existing code file.
  target/debug/lalia-peer "$profile" recovery export /media/backup/endpoint.lalia > /media/keys/endpoint.code
)
```

Each export prints one fresh 256-bit recovery key as 64 hex digits on
stdout. Terminal output is refused. Keep the code out of logs and shell
history. Check that export succeeded before relying on the backup.
AES-256-GCM encrypts the endpoint ID and identity together. Older archives
with a visible endpoint ID can also be restored.
**Anyone with both pieces can act as you.**

Restore to a fresh profile before starting it. Redirect or pipe the code
on stdin; terminal input is refused to prevent echo.

```sh
target/debug/lalia-peer "$HOME/.local/share/lalia/restored" recovery restore /media/backup/endpoint.lalia < /media/keys/endpoint.code
```

Restore checks the authentication tag and derives the public ID from
the decrypted key before installing a private `identity` file. It never
replaces an existing identity. Use the restored profile in place of the
original, not as a second device.

If you used registration, check `lalia-peer RESTORED_PROFILE register status
https://auth.example.org` at your original trusted origin. A completed link
returns `registered` even without the old attempt file. For `unknown_attempt`,
start again with `register begin`. For `attempt_in_progress`, let the old
attempt expire (ten minutes from its start) before beginning again. The
old browser code cannot finish a new attempt.

### Replace a compromised endpoint

1. Tell each peer over an independent trusted channel to stop using the old
   endpoint. If registered, sign in again at the registry's `/account` and
   use **Remove endpoint** for the old ID. This removes the account link;
   it cannot disable the key or stop direct pairings.
2. On a trusted device, run `lalia-peer NEW_PROFILE` with a new directory
   to generate a fresh identity. [Register the new endpoint](#register-a-profile)
   if you use a registry.
3. [Pair again on both sides](#chat-between-two-paired-peers). Verify the
   new public ID independently. Configure the new profile with the peer's
   ID and have the peer replace the old `remote` ID in `peer.json`. Restart
   both peers. Make a new backup with a new code.

## Chat between two paired peers

This is a separate `peer.json` profile, not a step in joining a network.
Its Safe mode wire fixture cannot forward posts into a network. A pair
has two endpoint IDs, a route and a shared list of
channels and DMs. It defaults to one `#dev` conversation.
By default it uses direct UDP without discovery or relay services.

### Pair by invitation

Use two fresh directories. This example exchanges links on one machine;
on separate machines, use reachable LAN addresses and send each link
to the other person. The first two commands create private identities
and print **public endpoint IDs**. Keep the identity files private. Get
each sender's full ID over an independent trusted channel, not from the
link or its inspection output.

```bash
peer=target/debug/lalia-peer
a="$HOME/.local/share/lalia/a"
b="$HOME/.local/share/lalia/b"
"$peer" "$a"
"$peer" "$b"
read -r -p "Verified endpoint ID of A: " id_a
read -r -p "Verified endpoint ID of B: " id_b

from_a=$("$peer" "$a" invite create '{"addresses":["127.0.0.1:48101"]}')
"$peer" "$b" invite inspect "$from_a"
"$peer" "$b" invite accept "$from_a" "$id_a" 127.0.0.1:48102

from_b=$("$peer" "$b" invite create)
"$peer" "$a" invite inspect "$from_b"
"$peer" "$a" invite accept "$from_b" "$id_b" 127.0.0.1:48101
```

`accept LINK EXPECTED_SENDER [LOCAL_BIND]` checks the supplied 64-digit
hex endpoint ID before displaying the signed proposal. Check the routes,
conversations and expiry. Establish the trusted registration service
independently of the link. Enter its **exact canonical HTTPS origin**
without a trailing slash, or `none` only if registration is absent and
you approve that absence (as in this example), then press
Enter. Anything else cancels. Acceptance creates `peer.json`
without replacing an existing pairing or reusing history for this pair.
All invitation commands are offline. Start each peer separately as in
step 3 below to connect.

For direct routes, `addresses` lists up to eight distinct concrete UDP
addresses of the **sender**, including LAN addresses. The final argument
in the example is the **recipient's** local bind. Acceptance probes that
UDP address before saving. If unavailable, free it or choose another
local address and port and try again. IPv4-mapped IPv6 routes
and binds are stored as IPv4 (`[::ffff:127.0.0.1]:48101` becomes
`127.0.0.1:48101`); the two spellings count as the same route.
With no JSON argument, `invite create` uses the profile's concrete bind,
relay, registration origin and chats, so B can send a compatible reply.
Invitation relays must use HTTPS. For relay-only pairing omit the bind
on both `accept` commands and use a policy like this on A, substituting
services you trust:

```json
{"relay":"https://relay.example.org/","registration_origin":"https://auth.example.org","chats":[{"id":"#team","name":"Team","kind":"channel"}]}
```

Omit `registration_origin` to disable registration commands in the local
client. Registration requires a separate request. Omitting `chats` or
setting it to `null` selects one channel with ID and name `#dev`.
Otherwise supply 1–64 chats with unique IDs and only `id`, `name` and
`kind` (`channel` or `dm`). IDs and names must be visible text, at most
128 UTF-8 bytes each. Use ordinary spaces only, between words. Controls,
formatting and hidden characters are rejected, with two exceptions for
display names only: emoji variation selector VS16 after a pictograph
(`❤️`) and zero-width joiners between pictographs (`👩🏽‍💻`).

Links expire 24 hours after creation by default. To choose a different
deadline, include `expires` (Unix seconds) in the creation policy. The
deadline must be in the future and at most 30 days away on each device's
clock. `accept` checks before prompting and again just before saving.
If refused, compare the UTC deadline and local clock in the error. For an
expired link or one without a signed expiry, request a new link. Expiry
does not disconnect an existing pair.

**The entire policy is signed but unencrypted.** Anyone with the link
can read the endpoint, addresses, relay, origin, expiry and conversation
IDs, names and kinds, even after expiry. Share links privately; command
arguments may also be visible in process listings or shell history. Links
carry no private key or recorder settings. The format is
`lalia:invite/ENDPOINT/HEX_JSON.HEX_SIGNATURE`, signed over everything
before the dot. Links and individual invitation arguments are capped at
32 KiB.

#### Pair from Flutter or another client

Start `lalia-peer PROFILE setup` and send `{"op":"snapshot","seq":1}`.
If the reply has `setup.state:"unpaired"`, show the local public
`setup.endpoint`. To send a link, request `invite_create` with a `seq`
and public `policy` object, or `policy:null` to reply after pairing.
Give `invite_created.link` and `invite_created.expires` only to the
requesting UI. To receive one, use `invite_inspect` to review it, then
`invite_accept` with the reviewed hash, independently verified sender,
trusted origin (or JSON `null`) and local bind (or `null` for relay only).
After `setup.state:"accepted"`, ask for a new snapshot on the same stream.
An already paired profile starts the usual driver directly. See the
[JSON Lines setup contract](doc/contract.md#peer-setup).
Without `setup`, a profile with neither configuration file prints its
endpoint ID and exits.

For a one-off check, `lalia-peer PROFILE invite inspect --json LINK` verifies
the signature and policy offline without reading the profile. Read one JSON object on stdout
and check the exit status. Failures include `error_kind`; a valid expired
link succeeds with `expired:true`. Inspection never implies consent.
See the [machine contract](doc/contract.md#offline-invitations-cli-only)
for fields, errors and how a UI can confirm the exact reviewed link,
independently verified sender and trusted registration origin.

### Pair manually

1. Run `target/debug/lalia-peer "$HOME/.local/share/lalia/a"` once.
   Repeat with `b` on the other side. Each profile creates a private
   `identity` file and prints the public endpoint ID. Exchange the
   **public IDs** with each other.
2. In profile `a`, create `peer.json` as below, substituting B's ID.
   In `b`, swap ports and use A's ID. This example uses two terminals
   on one machine. For two machines, use the corresponding LAN addresses.

   ```json
   {"bind":"127.0.0.1:48101","remote":"PUBLIC_ID_OF_B","address":"127.0.0.1:48102"}
   ```

3. Run both commands again and send `{"op":"snapshot"}` to each.
   Submit `{"op":"submit","chat":"#dev","id":"a1","text":"Hello"}` on A.
   A should see `sending` then `sent`; B should see `received`. B can
   respond with `{"op":"submit","chat":"#dev","id":"b1","text":"Hi","reply":"A_PUBLIC_ID:a1"}`.
   Use the full ID from B's incoming row. EOF stops each process.
   To react on A, use `{"op":"react","chat":"#dev","msg":"a1","emoji":"👍","want":true,"opid":"r1"}`.
   Remove the reaction with `want:false` and a fresh operation ID.

To offer a file from A, send
`{"op":"file","action":{"op":"offer","chat":"#dev","id":"f1","path":"/home/me/photo.jpg"}}`.
On B, send `{"op":"file","action":{"op":"download","chat":"#dev","id":"f1"}}`.
When the card shows `download:"cached"`, save a verified copy with
`{"op":"file","action":{"op":"export","chat":"#dev","id":"f1","path":"/home/you/photo.jpg"}}`.
The destination must be new. Downloading a copy does not request recorder
retention. See [file policy and approval](doc/files.md) for that separate step.

For several known addresses, use `addresses` instead of or alongside
`address`. Incoming direct connections must start at a listed address.

```json
{"bind":"0.0.0.0:48101","remote":"PUBLIC_ID_OF_B","addresses":["192.168.1.20:48102","10.0.0.20:48102"]}
```

To connect without a fixed IP or UDP port, configure both sides with
the same Iroh relay, each with the other's public ID. Use a relay you
run or trust in place of the example:

```json
{"remote":"PUBLIC_ID_OF_B","relay":"https://relay.example.org/"}
```

Omit `bind` and the direct addresses for relay-only operation. Adding
`relay` to a direct profile enables both paths. This contacts the relay
even when a direct route works. It can observe endpoint IDs, IP addresses
and traffic timing. Peers authenticate each other and encrypt their
messages end to end.

To choose conversations, add a `chats` array to both `peer.json` files:

```json
{"chats":[{"id":"#dev","name":"Development","kind":"channel"},{"id":"dm:12","name":"Private","kind":"dm"}]}
```

Use the same IDs and kinds on both sides; names are local. Each profile
refuses to load a history containing chats missing from its configuration.
For DMs the paired endpoint explicitly confirms device delivery. To
record history on B and count those receipts on A, set `"recorder":true`
on B and `"trust_recorder":true` on A. This trusts B's acknowledgment
of a local save, not a guarantee against future loss.
To run B unattended with a file budget, see the
[paired recorder service](doc/recorder.md).

The receiver uses the authenticated endpoint ID as the author and
acknowledges only after a local save. Each pair gets its own state file.
Messages have a 64 KiB limit on the encoded envelope. A peer receipt
doesn't imply long-term retention, a read receipt or delivery to a
specific DM device.

## Browser properties

On Linux with Flutter 3.41.4 on `PATH`, enter the pinned shell from the
repository root. Populate the caches once with network access, and again
when the SDK or lockfiles change:

```sh
guix time-machine -C channels.scm -- shell --pure --preserve='^TMPDIR$' \
  -E FLUTTER="$(command -v flutter)" -m browser.scm
"$FLUTTER" precache --web
(cd app && "$FLUTTER" pub get --enforce-lockfile)
(cd ux && npm ci --ignore-scripts --no-audit --no-fund)
```

In that shell, run the build and test offline:

```sh
sh ux/offline
```

This requires unprivileged user namespaces. Only loopback is available
while the runner installs the locked npm and pub dependencies from cache,
builds the semantics-enabled web client as anyone would, checks that the
build carries every font the app bundles, and runs the local Bombadil
0.8.1 headlessly for up to three minutes. Bombadil prints the path of its
trace in temporary storage. Pass `--output-path /path/to/trace.bin` to
choose the location. To replay the recorded actions against a fresh
local build, run `sh ux/offline --reproduce /path/to/trace.bin`. Replay
is best effort: timing or UI changes can make the actions diverge. It
stops at the recorded actions and isn't a fresh coverage check.

The page must ask nothing of any host but the one that served it: no CDN
for the renderer and no font server, at startup or for an emoji or a
script the bundled fonts lack. The server that serves the build is also
the browser's proxy for every other host, and the run fails, naming the
hosts, if a request arrives that way. The simulated “Receive link” message
points to the bundled `example.html` on the web, so even clicking it
exercises the link launcher without leaving the local server.

The time limits cap exploration. The properties count observations of the
page instead of elapsed time. A step or a pending send may go unchanged
for 24 observations, including waits and repeated clicks; startup allows
512 while Bombadil instruments the bundle. The checks also bound the
number of observations between completed walks. Bombadil can finish a
finite trace with an `eventually` property undecided, so the runner reads
the trace and fails if the required walks didn't finish. It reports the
last step and any pending send; a partial extra walk doesn't count.

The web client uses the Dart reference machine. Bombadil opens the
Conversations drawer in a narrow window and dismisses it by clicking
over the composer. It then types “Hello Lalia” and presses Enter.
The composer must clear and the text must appear
in its own pane. Reconnecting, timing out, retrying and confirming must
preserve that single message. The browser adds a reaction to another
member's chip, receives two more messages, replies to the first, checks
the quote on the new row, then joins and leaves a watch invitation.
It downloads a sample in another channel, checks partial progress and
verifies that the demo explains why no copy was saved, then checks
commands and literal slashes in a channel and a direct conversation.
Random exploration gives reactions, reply menus, file transfers and
watch actions extra weight alongside typing, keyboard actions and
resizes. Properties check pane limits, message, reaction and file
ownership, quote placement and mutually exclusive playback controls.
Between stretches of exploration, the test returns to a composer,
types a marker, switches conversations and checks that the draft and
keyboard focus return together. The initial walk and at least two such
draft round trips must finish.

Run `sh ux/offline --network` for the second browser check, also required
by the Linux release build. It runs for up to one minute with a scripted
network directory and the regular Flutter UI. It searches Friends, expands
two devices under one member, blocks and unblocks that account, corrects
an invalid command in place and opens a DM from New message. It checks
that `/msg` keeps the recipient's draft, Up and Down restore it after
command recall and Enter keeps an incoming-only Discord draft local.
It creates a Lalia channel and posts there. The draft must stay with
its original Discord history even after a rename. Between stretches of
random clicks, typing, Enter and resizes, the test returns to that draft,
switches to General or the new channel and types into the existing
keyboard focus.
Both the new post and a separate simulated incoming message must appear
once in that pane. Random posts carry the original typing destination,
which the fixture checks independently of the displayed result. The
trace must show completed exchanges in both General and the new channel.
Put `--network` before replay options for a trace of this check.

The release checks also ask Hegel for 500 window-model histories of up to
12 layout changes and 60 events, including reordered answers, and 150
real-widget walks of up to 10 layout changes and 25 interactions.
For screens that require a network profile or desktop services, Hegel
generates cases against the real Flutter widgets and state transitions.
These cover Discord attribution, disputed replies and reactions, relay
settings, file confirmation and save paths, live folder revisions,
streaming consent, calendar edits, notes, accounts, Safe mode, the
sidebar, gaps in history, Markdown rendering and display scaling.
After `flutter pub get`, run them with:

```sh
guix shell -m manifest.scm -m desktop.scm iproute2 libcap \
  -- app/tool/linux-test --properties "$(command -v flutter)"
```

The paired gate exercises the pairing screen, including generated
confirmation and retry sequences, and compares the bundled Rust core
against the Dart reference machine. The checked build requires both
`ui-properties` and `bombadil` in its stamp. The browser, npm tooling
and generated web build are test inputs only.
