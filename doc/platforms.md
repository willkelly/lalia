# Native platforms

Plan for review, 2026-12-12. Flutter runners exist for Linux, macOS,
Windows, iPhone and Android. Only Linux has the integrated player, packaged
drivers and native input checks. The web build is a simulator.

**Desktop first.** Embed the Rust core on every native platform, starting
on **Linux**. Proposed order after proving parity there: **macOS** to
exercise the Apple player and sandbox, then **Windows** to test independent
path, input and installer assumptions. Take each through chat and recovery,
playback and signed updates (sections 2–4). Start the signing and licence
questions in section 4 before packaging.

**Phones follow desktop.** Try **Android** first with a sideloaded APK
from the Linux build host, then **iPhone** reusing the Apple player.
Both require push notifications. Run the same gates plus the phone checks
below. The gates describe proposed work, not results.

## 1. Prove both adapters on Linux

Keep the shipped Linux processes as the baseline. Run `app/tool/test` with
both [driver paths](../README.md#linux-desktop) (`LALIA_CORE`, `LALIA_PEER`);
skipped driver tests don't count. Keep the Rust Hegel suites, including
`backend/tests/stateful.rs` and `backend/tests/journal_traces.rs`, green.

1. **Simulator first.** Wrap the `Simulator` used by `backend/src/main.rs`
   in an in-memory adapter. Extend `app/test/differential_test.dart`,
   `setup_differential_test.dart` and `watch_differential_test.dart` to
   feed each Hegel trace to the child, the embedding and the Dart model.
   Require identical Rust JSON Lines for deterministic inputs, including
   malformed commands, errors, full and windowed snapshots. Keep the
   existing model comparisons and note splice checks. See the
   [opt-in simulator check](#opt-in-simulator-check).
2. **Make the peer replayable, then extract it.**

   **2a. Replay the baseline.** Give the existing child repeatable test
   profiles, identities, clocks and randomness. Drive input, network
   deliveries and disconnects in a recorded order, advancing at explicit
   events. Include an unsolicited push and a chat command buffered behind
   invitation acceptance. Proceed only when independent runs from fresh
   copies consume the whole trace and produce byte-identical flushed records,
   including `seq` and `rev`, without dropping fields or sorting replies.

   **2b. Extract the peer.** The paired loop is in the binary
   `backend/src/bin/lalia-peer.rs` and modules under `backend/src/bin/lalia-peer/`.
   Move setup and `run` behind a library entry point using its existing
   buffered input and output callback. Leave CLI parsing and stdio in the
   binary. Require the new child and embedding to reproduce the 2a records
   exactly, including the answer to the buffered command.
3. **Exercise the real boundary.** Keep Flutter's `Core.send`, `snapshots`,
   `close` and setup handoff. Use a Rust worker thread owning a Tokio runtime,
   bounded UTF-8 record queues and a Dart native port to signal available
   output. Apply backpressure off the UI thread. If `send` cannot enqueue,
   stop visibly; on normal close drain accepted input before EOF.
   Extend `app/test/peers_test.dart` to run process/process, mixed and
   embedded/embedded pairs. Require stream order, correlated replies, receipts,
   offline send and restart without duplicate delivery. Hold the reader
   until the output queue signals full, request close, release the reader
   and require drain through EOF. In separate traces cancel setup with a
   full queue and inject malformed output. Drive the test executor to
   completion or quiescence: fail if no event can advance a pending close.
   Require one terminal notification, worker exit and successful profile
   reopen, with no spurious acknowledgements.

Use an unwinding Rust build. Guard FFI entry points and the worker with
[`catch_unwind`](https://doc.rust-lang.org/std/panic/fn.catch_unwind.html);
supervise spawned tasks too. Inject a panic during a write and in a task:
expect one stopped state, no late replies and no reuse of the failed
session. Join workers, release the profile lock and reopen from durable
state; every acknowledged write must survive. An abort kills the app;
test cold restart separately. `panic=abort` cannot pass the stopped-state gate.

**Done when** both adapters pass the replay, live-pair and failure checks
on Linux and the existing model and driver suites pass with both drivers.
Then run the Linux app with the embedded core for the remaining gates.
Keep the process drivers for comparison.

### Opt-in simulator check

On 64-bit Linux with Dart API DL 2, run this from the repository root
in the Rust development shell with Flutter and Dart on `PATH`:

```sh
app/tool/embedded-test
```

The gate builds `lalia-core` and the separate `lalia-sim` crate against
the installed Dart SDK headers, runs the Rust adapter and worker tests,
then requires both drivers in the Flutter comparisons. It sets absolute
driver paths itself. Set `DART_SDK` to override SDK discovery.

For a local debug simulator run set `LALIA_EMBEDDED_SIM` to the absolute
path to `target/debug/liblalia_sim.so`. The simulator accepts `LALIA_STATE`
or `LALIA_SIMULATE_SETUP=1` or `2`. Real profiles use the peer process.
Release builds ignore this variable. The library is not bundled.

Send a single record without LF. The UI stages bursts while it waits for
credit from the 32-record native queue. The staging budget is 8 MiB of
encoded bytes plus a charge of 64 bytes per record, with room for any
one record on its own. Exceeding the budget or bad framing stops the
session visibly. Rust posts up to four copied replies to the Dart port
before waiting for reader credit. Pausing the reader withholds these
acknowledgements but allows input credits and the worker's exit status
through. A normal close drains
accepted commands; cancellation discards pending replies. A supervisor
joins the worker before posting the terminal status. This simulator check
does not exercise peer replay, network tasks or mobile lifecycle events.

## 2. Pair a real device with Linux

Start with registration, one conversation and a restart on each target.
Test the existing external browser launch in `app/lib/ui/store.dart` with
the registry's passkey flow on each OS. Follow [profile registration](contract.md#profile-registration):
open only the validated private page, verify the full endpoint, return
for status and code entry. Refuse a wrong origin; recover from cancellation,
launch failure and process death without logging the ticket. Keep passkeys
in the browser initially. Native sign-in would need a registry owner for
[Apple associated domains](https://developer.apple.com/documentation/xcode/supporting-associated-domains)
and [Android Digital Asset Links](https://developer.android.com/identity/credential-manager/prerequisites).

* **macOS:** try Application Support and Keychain. The [release entitlements](../app/macos/Runner/Release.entitlements)
  enable App Sandbox and network client only. Test signed inbound and outbound
  QUIC after adding [`network.server`](https://developer.apple.com/documentation/bundleresources/entitlements/com.apple.security.network.server).
  Test [user-selected read/write access and security-scoped bookmarks](https://developer.apple.com/documentation/security/accessing-files-from-the-macos-app-sandbox).
  Revoke a grant and require reselection.
* **Windows:** try per-user local app data and [DPAPI](https://learn.microsoft.com/en-us/windows/win32/api/dpapi/nf-dpapi-cryptprotectdata)-wrapped keys. Replace
  POSIX assumptions in `app/lib/ui/path.dart`; check drive and UNC paths,
  refusal of a second writer and recovery after interrupted replacement.
* **Android:** try a shared library per supported ABI. Test wrapping
  keys with Android Keystore and keeping the
  profile under [`getNoBackupFilesDir()`](https://developer.android.com/identity/data/autobackup).
  Test backup restore and device transfer: neither may clone the identity.
  On either phone, unavailable keys must never trigger a fresh identity.
* **iPhone:** try a static library, Keychain and [complete file protection](https://developer.apple.com/documentation/foundation/fileprotectiontype/complete)
  for the profile and drafts. Lock mid-write; when protected data becomes
  unavailable, pause access and resume on `protectedDataDidBecomeAvailableNotification`
  after checking availability. Test the
  [local network prompt](https://developer.apple.com/documentation/technotes/tn3179-understanding-local-network-privacy)
  on first LAN use and denial with and without a configured relay.

### Delivery and storage

**History on every client.** Restore the recent window first. Fetch older
authorized history from consolidated Iroh blobs as needed. Test with the
original sender offline and a [history holder](history.md) available.
Verify the records and exercise overlapping pages at the window boundary:
no gaps, duplicates, re-sends or invented receipts. A missing or invalid
blob must leave a visible gap and the recent window usable. Never depend
on a phone as an always-on holder or sole recovery device.

**Note drafts.** Test first with the Linux process driver and `LALIA_STATE`.
Give the embedded client the same draft store through the profile,
independent of a child process or Linux file APIs. On each OS use the
profile's private storage and access protection. Keep a single-writer
checkpoint separate from the committed journal, caches and device transfer.
Bind it to stable profile and history identities, chat and document, not
a path or revision alone. Save the base text and revision, latest draft,
kept copies, refusals and enough edit history to distinguish later typing.
Before sending, durably record the one outstanding submission's exact
base, text, token and evidence of token support. Serialize writes off the
UI thread. Flush the new checkpoint before atomic replacement and make
the replacement durable (on Linux, sync the containing directory). A
failed write must be visible and block the dependent send.

Reconcile with a fresh snapshot using the [shared notes contract](contract.md#shared-notes).
On a matching `last_edit`, rebase later typing on the committed note.
Otherwise retry only the original submission, with a single writer and
known token support at both ends of the gap. If history or acceptance is
uncertain, keep an unsent copy for manual recovery. Surface missing notes
and let the person set aside an unreadable checkpoint without overwriting it.
Kill before replacement, after saving but before sending, and after commit
before reply. Restart with concurrent peer edits: recover the last durable
typing once, retain the peer's text and never send into a reset history.

### Phone delivery

**Push is required.** Prove foreground catch-up first, then exercise a
real notification while suspended. Persist drafts, signed outbox changes
and transfer progress as they change. On backgrounding release textures
and withdraw readiness. Kill without callbacks and test
[Android Doze](https://developer.android.com/training/monitoring-device-state/doze-standby).
On return recheck grants, reconnect, reconcile pending work and measure
playback anew. Measure idle battery use without keepalive loops.

**Owner decisions:** who operates the sender: a holder or the registry
Worker? Decide who keeps [APNs](https://developer.apple.com/documentation/usernotifications/setting-up-a-remote-notification-server)
and [FCM](https://firebase.google.com/docs/cloud-messaging/server) credentials,
maps and expires device tokens, and sees notification metadata. Test denied,
late and missing pushes. Carry no message content in the payload;
a wake-up hint is never a receipt.
With complete protection a wake cannot update the locked journal. Can
message retrieval wait for unlock, or must it work while locked? The latter
needs an explicit decision about which files and keys may remain available
after first unlock, plus tests before and after that first unlock.

### Input ordering

Only Linux currently sends `lalia/key-fence`. On macOS, Windows and phones
provide equivalent ordering between native input and Dart. Deliver each
key once in arrival order. Wait for the input method's decision and any
resulting edit before a later Send can pass it. After a focus-changing
shortcut, wait for Dart to build and focus the destination before delivering
the next key. Keep the event loop free to deliver those callbacks. Bind
soft keyboard edits and composition to their originating text client;
finish or cancel preedit there. Candidate acceptance must never send, nor
may a delayed commit land in the next field.

Repeat the [native burst checks](native-input.md) with AppKit/Command,
Windows IME/Ctrl and phone hardware keyboards. Without pauses, type
through chat → note → chat, switch twice in a burst, and move focus
mid-composition. Check exact text and order at the other peer and inspect
inactive drafts for stray edits. Android Back should dismiss the keyboard,
then close `state.dialog`, returning typing to the active composer.
At 320 logical pixels with large type, safe areas and keyboard visible,
require reachable 48 × 48 logical touch targets, screen-reader labels and
tap alternatives for drag and drop.

**Done per target** when a real device registers, pairs with Linux, sends
and receives in order, passes the input and storage checks, then catches
up after suspension and cold restart with the same identity and no lost
or duplicated acknowledged work. Each phone must also pass both the
suspended push test and catch-up with notifications disabled.

## 3. Verify a file and watch it together

Start phones with single-file import. Copy the selected bytes into private
storage; never infer a path from a URI. Budget another file's worth of space
for a large video; test low space, revoked access and cancellation with no
partial publication. Verify the installed bytes and use the **copy's**
[`file_stamp`](files.md), checked against the held descriptor. Where unavailable,
pass a handle to the verified open file rather than trusting a reopened path.
Reject a substituted copy.

**Owner decision:** is single-file import enough for the first phone
release, or is [folder review](library.md) required too? If required,
test that Android
[document trees](https://developer.android.com/training/data-storage/shared/documents-files)
and the [iOS folder picker](https://developer.apple.com/documentation/uikit/providing-access-to-directories)
enforce the chosen root and reject stale selections.

Use **Apple's built-in decoders** on macOS and iPhone. **Owner decision
for Windows and Android:** require FFmpeg, or allow system decoders for
hardware acceleration and accept different format support? Compare the
same [Linux GStreamer/FFmpeg fixtures](linux-playback.md#native-check) on each device with
hardware and software decoding where available. For Apple try [AVPlayer
with zero seek tolerances](https://developer.apple.com/documentation/avfoundation/avplayer/seek(to:tolerancebefore:toleranceafter:completionhandler:)),
for Android [Media3 EXACT](https://developer.android.com/reference/androidx/media3/exoplayer/SeekParameters),
and on Windows [Media Foundation](https://learn.microsoft.com/en-us/windows/win32/api/mfreadwrite/nf-mfreadwrite-imfsourcereader-setcurrentposition)
with decode forward from the preceding keyframe. Record supported container,
video and audio combinations per device. Probe the verified copy before
hosting or joining; on failure show which format is unsupported, disable
that action and leave chat usable.

Keep the [player contract](linux-playback.md#flutter-boundary). Pair each
backend with Linux. Encode a unique frame number in high-contrast blocks
on each test card. After a seek between keyframes read it from both paused
surfaces and compare with the expected frame at that timestamp. Compare
frame numbers, not pixel values across colour conversions. Convert
samples to the local monotonic clock: require current player, revision and
[room target](watch.md), matching rate and play state and
**less than 250 ms** error against the projected room target. A seek callback,
stale sample or exactly 250 ms must never establish readiness. Check direct
resume, moving targets, audio interruption, completion and texture release.

**Done per target** when every advertised format plays locally and both
host and guest pass verified import, paused frame and moving alignment
checks with Linux for every shared format. Substitution and unsupported
formats must fail safely, and any required folder access must survive
revalidation or prompt for a new grant.

## 4. Qualify updates before distribution

**Project licence: [AGPL-3.0-or-later](../LICENSE).** It requires a modified
program supporting remote network interaction to offer its corresponding
source to those users. Third-party obligations also apply.
The [Guix build](linux-playback.md)
uses GPL-enabled FFmpeg including x264 and x265. Check the [actual linked
libraries](https://ffmpeg.org/legal.html), licence compatibility, corresponding
source and notices for each package. Check channel terms, including
TestFlight, against redistribution rights before shipping. If incompatible,
revisit the decoder build or channel with the owner. Inventory Rust and
Dart dependencies as well as native libraries. For Apple distribution,
check whether the owner can separately license all shipped code; that
cannot be assumed after outside contributions or if third-party copyleft
code ships. On Google Play verify that signing, delivery and store terms
permit redistribution and installation of modified builds. The Worker in
`cloudflare/` shares the project licence. Provide
the running revision's corresponding source to remote users.

**Owner decisions: channels and updates.** Who controls the signing keys,
arranges recovery and rotation, publishes updates and covers enrolment
and signing costs? For direct downloads, choose between announcements
with a manual release page and an in-app update check. For the latter,
decide whether to check at launch or only on request, and who hosts
the feed. Test discovery from an older installation. Show the new build and
release notes; verify signed release metadata and the package digest
against a trusted release key before replacement, plus platform signatures
where applicable. Reject substituted or older builds. An unavailable feed
or interrupted download must leave the installed app usable.

* Linux: keep the Guix archive, [relocation gate](linux-relocation.md) and
  native input and playback checks. Ship the bundled process drivers until
  section 1 passes; then qualify an archive using the embedded core.
  Test unpacking a replacement separately from the profile.
* macOS and iPhone: build on a Mac; record Xcode and SDK versions separately
  from Guix. The owner needs to arrange [paid Apple Developer Program
  membership](https://developer.apple.com/programs/enroll/) for TestFlight
  and Developer ID distribution. For macOS try a Developer ID signed,
  [notarized app](https://developer.apple.com/documentation/security/notarizing-macos-software-before-distribution)
  replaced by verified direct download.
* Windows: choose a [signed MSIX](https://learn.microsoft.com/en-us/windows/msix/package/signing-package-overview)
  or a conventional signed installer on Windows. For direct distribution
  the owner would obtain a code-signing certificate from a trusted CA
  after identity verification or enrol in a trusted managed signing
  service. Budget for signing and renewal. Test SmartScreen prompts and
  the actual per-user profile location across updates, including any
  MSIX app-data redirection. Neither format may create a second identity.
* Android: pin SDK and NDK on Linux. Start with signed APKs and direct
  updates. Plan for a possible move to Google Play before the first
  sideload: keep the application ID and arrange [signing continuity](https://developer.android.com/studio/publish/app-signing)
  so a Play build can update the APK in place. Test that upgrade on a
  device. [Google Play testing](https://support.google.com/googleplay/android-developer/answer/9845334?hl=en)
  allows up to 100 internal testers per app, or a wider closed test by
  email list or Google Group. Share the opt-in link with invitees.
* iPhone: is [TestFlight](https://developer.apple.com/testflight/) the
  only channel? It allows 100 eligible internal and 10,000 external testers;
  the first external build requires review. Builds last [up to 90 days](https://developer.apple.com/help/app-store-connect/test-a-beta-version/testflight-overview/).
  If chosen, agree a replacement cadence (proposed: submit by day 60)
  and verify testers receive and install the next build before expiry.

**Done per channel** when a clean install and a discovered, verified
upgrade across a skipped build pass on device. Interrupt installation and
profile migration separately; recover a complete app and profile before
resuming writes. Upgrade with a pending post and an outstanding note edit
plus later typing. Require the same identity, one delivery and the draft
recovery results from section 2. Preserve unknown profile and draft fields
on rewrite or refuse the write visibly without losing the original.
Pair old and new releases in both roles: an unsupported watch or history
feature must leave chat working. Record the tested builds, release owner,
signing and renewal arrangements, licence review and source distribution
with the results before releasing.
