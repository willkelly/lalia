# Offline account recovery

Anyone with the printed code and the public recovery context can derive
both recovery keys. Keep the code offline, separate from the directory
and any history archives. A valid checksum only helps catch transcription
errors.

## Sign up and check a network account

Every new account requires a fresh code. Signing in on another device
does not create another account or change its code. The desktop generates
the code locally. To generate one separately, use a private terminal:

```sh
lalia-peer DIR network recovery-code
```

Write down the single line printed on stdout and keep it offline. Each
invocation generates a fresh code. It neither reads nor writes the profile,
so it cannot display a previous code or tell you whether one is enrolled.

Use the saved copy to enroll. Supply the code on **stdin** through a
private pipe, never in a command argument, shell history or a chat.
Enrollment and checking accept one line (optional LF or CRLF, then EOF).
Recovery takes two lines. All reject terminal input. Check each command's exit status
before proceeding. A failure exits nonzero with a diagnostic on stderr.

### New account

Follow [Register](first-network.md#start-a-network). The peer checks the
signed service receipt and pins both recovery public keys and the
encrypted initial history key in the first signed account revision.
Before publishing, it opens the wrap and compares the exact history
key bytes. A second login authorizes membership.

**Copy recovery code** puts the secret on the system clipboard. Clear
clipboard history separately. Saving, discarding or successfully using
a code clears a matching current copy where possible. If you lost the
code during registration, **Choose an empty folder…** starts separate
setup and preserves the unfinished registration.

Save the **account fingerprint** after creating or joining the network.
This is public and safe to share. Never share your recovery code.
You can find the fingerprint again as
`account_fingerprint` in `network devices`. This public identifier stays
the same across devices, root rotations and recoveries. It is `L-` plus
six groups of four lowercase hexadecimal digits separated by hyphens:
the first 12 bytes of BLAKE3 over `lalia/network/account-fingerprint\0`
(ending in a single zero byte) followed by the raw 32-byte `network`,
`genesis`, `safe_conversation`, `initial_key` and signup revision (`account`) IDs,
in that order.

For example, give the five IDs consecutive byte values `00`–`1f`,
`20`–`3f`, `40`–`5f`, `60`–`7f` and `80`–`9f` respectively. The result is
`L-c8bb-4948-a6e0-e422-c4fb-e5fd`. Reproduce it independently from the
repository root:

```sh
guix shell --pure python python-blake3 -- python3 doc/vectors/account-fingerprint.py
```

Only a code pinned in the first account revision can authorize account
replacement after the original device is lost. A replacement rotates the
root, code and history key together. The owner explicitly chooses which
old devices receive the new history key; the default is none. Devices
already revoked cannot be selected. Earlier history keys are wrapped for
the replacement code, including both branches of a known history-key fork.

New networks reject even signed invitations lacking this initial proof.
Old networks retain their signed admission history, but the current peer
requires the proof before issuing or accepting a new invitation. Earlier
root-only history backups cannot authorize replacement.

### Check the saved code

Check after joining and **after every device removal**. Revocation
wraps the new history key using the public
recipient alone. Checking with the printed code confirms that you can
open the new wrap as well as all previous ones.

```bash
read -rs -p 'Recovery code: ' code; echo
printf '%s\n' "$code" | lalia-peer DIR network check-recovery
unset code
```

`check-recovery` uses the active device's account and the signed proofs
in its local profile. It checks both recovery public keys and opens every
certified generation without the account root or local history secrets.
Any active device can run it once it has the updated directory.
`check-recovery` is silent on success. The check
does not install keys, restore messages or certify a replacement device.

### Unlock earlier messages

An unreadable device key is different from missing earlier messages.
Check file permissions and reopen the profile, or **Choose an empty
folder…** in Network setup and sign in again.

After signing in, if no sibling can supply the keys, close chat and
choose **Unlock earlier messages** in profile setup. Enter the offline
code in the private field. The equivalent command is `network
unlock-history` with the code on stdin as above.

* **Locked → checking:** clear the field on submission or exit. Under
  the profile lock verify the active device and current roster against
  local pins. Open every certified generation before saving any. A wrong
  code, missing wrap or incompatible update leaves the keys untouched.
* **Checking → saving:** checkpoint the controls and use the same
  per-generation files as sign-in. Never replace an existing key.
  After an interruption, re-enter the code. Verify existing keys and
  fill in missing ones; report success only after all are durable.
* **Unlocked:** earlier encrypted copies can now be read when available.
  This step does not fetch messages, lift block fences, change signing
  keys or retire devices. Keep the code offline.

### Remove a lost paired device

Choose **Manage devices**, sign in at `auth.wilk.dev` and compare
fingerprints with the devices you have. Only remove a device you can
identify. If the missing device could hold your account signing key,
also [replace your account key with your recovery code](#recover-after-device-loss).

Confirm the selected device, then check the saved recovery code again
and open chat to share the change. If the directory changed during review,
review the list again. Informed peers stop sharing new keys and accepting
new posts from the retired device. Its existing copies remain, and posts
from it that this profile had not received may be lost. Revocation is
permanent. To use that device again, sign in from a new folder.

## Recover after device loss

After removing a device in **Manage devices**, sign in on a new device
if necessary. Open chat to sync the removal. If Lalia says **Replace
your account key with your recovery code**, choose **Settings → Devices &
recovery → Open account setup → Replace account key** on an active device.
Check the fingerprint and
every listed device. All will keep access, including to earlier messages.
If another is missing, remove it first and sync again.

Save the new code separately, then enter both codes in Lalia. Connect to
the internet so the service can confirm the signed change. Neither code
leaves this device. This replaces the account signing key and recovery
code, opens earlier history keys and creates a fresh history key. It does
not add a device. If interrupted, keep both codes and revisit **Replace
account key**. Choose **Finish saving key** if offered. If another device
made a change first, open chat to sync and use the code saved on the
device that completed the change. Verify it with **Check recovery code**.

### Older profiles without a service removal

You need an account with a code issued at sign-up, its current code and a
member with an up-to-date directory. Pick a helper who also has as much
of your message history as possible. Let them finish syncing, then stop
their peer. On the helper's machine, choose **Help recover an account →
Choose a member**. Check the account fingerprint with the owner. A name
alone is not proof of identity. Never ask the owner for their secret code.
The CLI equivalent uses the full `account` from `network recovery-accounts`
as `revision:HEX`, or a full endpoint from `network members`:

```sh
lalia-peer HELPER network recovery-accounts
lalia-peer HELPER network recovery-offer revision:HEX > offer.json
```

Transfer `offer.json` over a trusted channel. Compare all six groups of
hexadecimal digits in person or over a separate trusted call. Both
devices show these in the desktop wizard or as `comparison` in
`network recovery-review offer.json`. This is the first 96 bits of
the structured offer digest signed by the helper, independent of JSON
formatting. A match confirms the same offer on both screens, not
whether the helper's records are current.

The offer contains the public
directory, the helper's signed contact and signed chain tips from Safe
mode and General. The helper refuses to sign if any chains exceed the
proof budget. **Messages outside the witnessed chains of a retiring
device can disappear from sync**, including posts the helper never saw.
Neither exchange file contains message bodies or private keys.

On the replacement machine choose a new or empty `NEW` directory. Keep
both JSON files outside it. Review before entering a code:

```sh
lalia-peer NEW network recovery-review offer.json
lalia-peer NEW network recovery-code
```

Match `account_fingerprint` against **your own offline copy**. Stop if
it differs. Without a saved fingerprint, compare the full network pin
and account with your original records or a second trusted member,
outside the channel that carried the offer. The fingerprint identifies
the account; the separate `comparison` identifies this particular
offer. Neither proves the directory is current. `recovery-review` checks
only the offer and cannot detect a conflicting branch absent from it.
Independently confirm the helper endpoint and latest roster tip.
A signed directory can be stale: a reset based on it
can displace later key changes and miss their history. Save the full
`tip` value as `EXPECTED_TIP`. Write down
the **new** code offline before continuing.

`recovery-review` prints one JSON object. The `pin` has `network`,
`genesis`, `safe_conversation` and `initial_key`. The `helper` has
`endpoint` and `address` (IP:port). All IDs, including `account`, `tip`
and the endpoints, are 64 lowercase hexadecimal digits. Each object in
`devices` has an `endpoint` and a boolean `eligible` (false for revoked
or otherwise ineligible devices). `retire_by_default` is true.

**By default every old device retires.** To keep a trusted device,
append its full eligible endpoint after `EXPECTED_TIP`, once per device.
Never list a lost device. A helper from your own account must be kept.
Previously revoked devices cannot return. For example, with no survivors:

```bash
read -rs -p 'Old code: ' old; echo
read -rs -p 'New code: ' new; echo
printf '%s\n%s\n' "$old" "$new" |
  lalia-peer NEW network recover IP:PORT offer.json EXPECTED_TIP > result.json
unset old new
```

Use a concrete reachable local address and nonzero UDP port. The two
codes must be distinct. The replacement checks the offer and old code,
opens every certified recovery wrap (including concurrent generations),
and creates a fresh account root, history key and device. The new code
protects every generation. The old code can still open old copies of
the directory and sign a conflicting reset against an older view.

Check the new code with `check-recovery`. Return `result.json` privately to
the same stopped helper. Before accepting, compare the **reply comparison**
on both screens over a separate trusted call. This is a new number: the
first 96 bits of the signed reply digest, not the offer digest. Check the
account fingerprint, helper, new endpoint and address too. The CLI
equivalent is to compare `review` from the first command with the output
of the second:

```sh
lalia-peer NEW network saved-recovery-reply
lalia-peer HELPER network review-recovery-reply result.json
```

Review verifies the signature and checks that the replacement can join
the helper's current directory. It does not install the reply. If the
details match, the helper chooses **Accept recovery** or runs:

```sh
lalia-peer HELPER network accept-recovery result.json
```

The helper verifies the signed reply against their own pin, merges the
directory and saves the new direct route. Start both peers to sync.
If the replacement has synced without a conflict and you have checked
the new code, destroy the old paper code and any other copies.

**If recovery conflicts, keep your profiles, recovery codes and signed
exchange files private and intact.** Two conflicting resets freeze the
account: peers cannot tell which holder of the old code is the owner.
The [same freeze](#directory-verification-and-installation) applies if an
offline reset and a finalized code replacement independently spend the
same recovery authority. No device on the frozen account is active.

The planned resolution requires a surviving device from the account's
signed history and a fresh Discord sign-in, with attestation from
`auth.wilk.dev`. Whether a recovery code will also be required is
undecided. This resolution is not available yet.

History comes from retained peer copies or General shares; recovery does
not restore local-only files. A retired device need never reconnect.
Once it learns of retirement, it can read retained local messages but
cannot import shares, even ones created before retirement. This cannot
erase previously copied keys or messages.

If a signed founder control requires a newer reader, any member can
still replace a lost root with the pinned code and a current helper.
The replacement preserves the restriction: sending and relaying stay
paused. Members can still receive messages and check a code locally.

If output was interrupted, reopen setup for the replacement profile and
choose **Resume recovery reply**. The CLI `saved-recovery-reply` verifies
`NEW/network.recovery-result` against the installed profile and returns
the signed message as the JSON string `reply`. Send only that message.
The replacement must still be active, the reset current and the original
helper a known active contact. Retry acceptance with the same reply.
**Do not issue a second reset or send the profile directory.**

### What the signatures cover

Verify the directory and each [contact](contract.md#network-profiles)
before using their fields. Both exchange signatures use the sending
endpoint's key over a BLAKE3 digest. Start with the domain below, then
the network ID, genesis, Safe conversation, initial key, verified roster
tip, target account revision, sender endpoint and BLAKE3 of the sender's
contact statement. Append the following fields (raw 32-byte values
except the sequence; `\0` is a single zero byte):

* `lalia/network/recovery-offer\0`: for each witnessed head in order,
  device ID, sequence (unsigned 64-bit big-endian), event ID and BLAKE3
  of the header frame bytes. The helper signs its observations; the
  account reset must also verify the retiring authors' signed headers.
* `lalia/network/recovery-reply\0`: the helper endpoint. Use the
  post-pairing tip and the account certified for the new endpoint.
  The helper checks this signature against its own endpoint before
  merging with its local directory.

If the offer or reply has a `name`, verify that hex-encoded `accountName`
against the target revision and the included directory, then append its
32-byte record ID to the corresponding transcript before hashing. The
helper supplies the last public name it knows. The replacement signs it
again under the new root, starting at counter one. Offline recovery can
initialize the reset's name during a network pause. Live renaming and
name exchange remain paused. A private label is never included.
Replaying a saved reply cannot displace a later winner.

The reset signatures cover the fresh device wraps and the replacement
code's wraps for every generation. The `survivorHistory` extension of
`netAcceptRecovery` contains one 80-byte HPKE wrap per survivor and prior
generation, concatenated in ascending device ID order, then ascending
public key order within each device. Take the devices from the fresh
wraps and the public keys from the code's wraps, excluding the fresh
generation. Include the initial key and both sides of any observed fork.
Omit the extension only for an empty set of survivors.

Use the [same HPKE suite and encoding](#keys-and-history-wraps) to seal
each prior secret to the survivor's certified recipient. Set `info` to
`lalia/network/reset-past-history\0` followed by the genesis ID, pre-reset
roster tip, account revision, fresh generation public key, prior generation
public key and survivor device ID (32 bytes each). Check the opened key
against the prior public key before storing it.

## Lost code: local coordinator and peer testing

The offline flow above requires the current code. Coordinated replacement
is implemented for local testing with synthetic Discord logins. It is not
available at `auth.wilk.dev` yet. The policy is:

* Sign in again with the Discord account linked at sign-up. Confirm the
  request with the original root device (seven days) or another active
  paired device (fourteen days). The service learns the association
  between the Discord account and this network account.
* Generate the replacement code and rewrap every generation locally.
  The service signs a pending notice bound to the network, account,
  current authority, device, verified roster tip and exact replacement.
  Neither code nor private keys go to the service.
* Notify other signed-in devices. Until finalization, a device can cancel
  with a fresh matching Discord sign-in. The old code can cancel without
  Discord. An offline recovery the service learns about during the wait
  supersedes the pending request. Elapsed time alone never changes
  authority; a matching signed finalization is required.
* With neither code nor device, create a new identity. Each contact
  decides whether to recognize it. History and privileges do not transfer.

### Coordinated signup (offline testing)

Use a separate empty profile and an independently obtained service
Ed25519 public key (`SERVICE`, 64 lowercase hex digits). No production
key or enrollment endpoint is configured yet.

```sh
lalia-peer DIR network prepare-enrollment SERVICE CHALLENGE create IP:PORT [--name NAME]
lalia-peer DIR network prepare-enrollment SERVICE CHALLENGE request IP:PORT PIN [--name NAME]
lalia-peer DIR network enrollment-pending
lalia-peer DIR network enrollment-state
lalia-peer DIR network renew-enrollment SERVICE CHALLENGE
lalia-peer DIR network finish-enrollment SERVICE RECEIPT
```

Use `CHALLENGE` from your own fresh Discord sign-in. Choose `create` or
`request`. The first step saves the unfinished signup
in `network.enrollment` before emitting the signed request. Send it only
to the coordinator during your own authenticated signup. `enrollment-pending`
reproduces it after interruption. `enrollment-state` returns the request
for a draft, JSON `null` for a signed publication awaiting installation,
and an error if the profile is busy or unreadable.

If the receipt was lost, first resubmit the original request after
signing back into the same Discord account. If the challenge expired
before enrollment, get a fresh one from that account and run
`renew-enrollment` on the draft. This replaces the saved challenge and
request signature without changing any keys or receipt fields. If the
original enrollment completed in the meantime, the new request can
retrieve the same receipt during that fresh login.

Use the reply from that same exchange
as `RECEIPT`. Supply the saved recovery code on private stdin for
`finish-enrollment`. That command checks the local keys, original service
pin and reply, then publishes the ordinary genesis pin or invitation
request. Before publishing either, it saves the exact signed result for
retries. If interrupted with `network.enrollment` present, repeat
`finish-enrollment` with the same receipt, service pin and code. Once the
marker is gone, the original output is in `network.enrollment-result`.

Each field after a signature prefix is 32 raw bytes:

* The service signs `lalia/recovery/challenge\0`, the service key and
  a random nonce bound privately to this login. A different login cannot
  claim the request even if it gets a copy before enrollment.
* The root signs `lalia/recovery/enroll\0`, the **network ID** (genesis
  doesn't exist yet for a founder), initial root public key, pre-enrollment
  account revision, service key, nonce and a locally random `link`.
* The service signs `lalia/recovery/enrolled\0`, the network ID, root,
  pre-enrollment revision, service key and that exact link.

The signed `recoveryService` byte string
contains the service key, link and 64-byte service signature. The
directory contains no login nonce or Discord ID. The service keeps the private
association with the Discord identity.

Reconstruct the pre-enrollment revision by removing only `initialRecovery`
and `recoveryService`. Verify the service signature there. The code's
scope removes only `initialRecovery`, so it covers the complete service
receipt. The root signs the final account including both extensions.
Existing accounts without this link cannot add one by signing with the
root alone.

### Replacement evidence

For desktop setup, `network replacement-plan` checks the independently
configured `LALIA_RECOVERY_SERVICE`, active device and any required root.
It reports `{attempt,days,prepared}` based on signed notices saved here.
Another device may have acted since the last notice. Always check the
service's current signed status before proceeding.

```text
lalia-peer DIR network replacement-package ATTEMPT
lalia-peer DIR network approval-package ATTEMPT STATUS
lalia-peer DIR network install-replacement-status STATUS
```

Each command takes the **same new code** on private stdin. Only the
first two produce clipboard JSON for `/account#recovery`. It contains
the signed operation and public membership evidence (including the
directory and original frontier), so send it only to the configured
service. Refresh Discord sign-in separately for each approval. Return
the complete `{latest,evidence}` status from the browser to Lalia.
`approval-package` requires a signed pending status for that exact
attempt. A cancelled status can contain the same pending evidence;
it cannot authorize an approval. Installation requires the matching
finalization and rechecks the new code against all saved wraps.

After a restart, `network saved-replacement-status BINDING` returns
the verified signed status for the displayed pending or finalized attempt
on its initiating device. It is a local receipt, not a live freshness check.

For offline testing, `lalia-peer DIR network prepare-replacement ATTEMPT`
reads a fresh code on private stdin. It opens every local generation,
rewraps it, and verifies the result. It saves the ciphertexts, original
control frontier and signed request in `network.replacement-KEY-ATTEMPT`
under the profile lock before printing the public `begin` request. `KEY`
is the previous code's public signing key. Neither the printed request
nor the saved file contains a private key or code. Retrying with the
same code and attempt returns the identical request. This command does
not contact the service, start a wait or change which code works.
Keep the new code safe throughout the wait. The initial device needs
the current account root; use a different, active paired device for
the fourteen-day path.

For each approval the coordinator saves the public request and signatures
atomically with its signed notice. It also retains the initial request
frontier. `RecoveryAuthority.status({network, account, authority}, login)`
requires a fresh matching Discord login and current membership. It returns
`{latest, evidence}` for that code's most recent attempt, both null if
there is none. A failed read returns null. Read `latest` before acting:
the signed cancellation or supersession is separate from the approvals.
Individual notices are signed. Which notice is latest is a property of
the live coordinator response over authenticated transport; a saved
response cannot prove freshness. Retrieval neither consumes the login
nor renews a wait. A status response never changes the local authority.

Before displaying a transition, pass the complete status response to
`network replacement-notice STATUS`. The peer checks the pinned service,
network, account, current code, approval signatures and phase. It prints
the verified notice row plus `known_initiator` and `this_device`. A known
device may since have been revoked. A response without a signed notice
cannot clear a warning from a previously verified transition.

`network record-replacement-notice STATUS` also saves the signed
response under the current recovery key. `network replacement-alert`
rechecks the saved evidence and prints the same verified row, or null
when there is no saved notice for this authority. Chat includes the row
in `network_replacement` and reports damaged evidence as unavailable.
Replaying a pending notice after a terminal decision, changing the
pending proof for the same attempt, or reverting to an older attempt
cannot replace a saved notice. An installation that was offline can
skip directly to a later attempt.

To stop the displayed attempt, pass its exact `binding` to
`network stop-replacement BINDING` (device, fresh matching Discord
login required at submission) or `network stop-replacement-code BINDING`
(old code on private stdin, no Discord login). Submit the signed JSON to
the coordinator. Either can target an unfamiliar initiating device:
the pinned service identifies the attempt, while the coordinator checks
the cancelling key separately. With an explicit null proof it checks its
retained directory. A revocation blocks device cancellation once the
coordinator learns of it. Before then a revoked device with a fresh
matching Discord login can still stop a wait. A cancellation request
alone leaves the alert pending.
Record a fresh signed status to confirm cancellation.

On the desktop, select **Review** in chat, then close chat to open
**Replacement alerts** in Network setup. Review the device, attempt and
service times. Copy a signed cancellation request using either method
above. Only the operation
goes on the clipboard. Paste a complete signed status to update the
saved alert. An unfamiliar device may be a pairing not yet synced here.

With a configured HTTPS coordinator, the old-code option can send the
signed request directly (`network send-stop-replacement-code BINDING`,
old code on private stdin). The peer checks the signed service challenge
and reads the current status before submitting anything that can stop a
wait. It sends no directory or login. Only a verified signed cancellation
for the displayed binding replaces the saved pending notice. If a reply
is lost, retry with the same binding to retrieve the receipt or reopen
chat to check for a newer attempt.

For an active device `watchStatus` accepts a fresh signed status read
and returns a one-shot stream. The first JSON line is the status. A
new transition or changed directory sends only `{"refresh":true}` and
closes the stream. On refresh or reconnect, obtain a new challenge and
authenticate again. Even if a device was revoked while connected it
cannot receive another notice on its previous authorization. Only one
stream per device is kept. Up to 64 devices per account object can
subscribe at once. At capacity, existing devices can reconnect and a
new device can use the refused challenge for a single status read.
The code holder uses a single read instead.

`watch_directory` uses the same challenge with a distinct
[directory-read signature](personal-history.md). It serves only the
confirmed public roster to current network devices, including devices
of other accounts. A separate limit of 64 streams applies. Only a
change to the public roster wakes these subscribers. A fresh device
publishes its signed addition before watching its own account.

An active device or the current code holder can read the same status
without Discord. Obtain `CHALLENGE` from `RecoveryAuthority.statusChallenge`
and use one of these commands:

* `network replacement-status CHALLENGE` on an active device.
* `network replacement-status-code CHALLENGE OFFER EXPECTED_TIP` with
  the existing code on private stdin and an independently reviewed offer.
  This works even if the helper hasn't seen the initiating device.

Submit the signed response to `RecoveryAuthority.signedStatus`. The
coordinator checks the stored directory, permits one successful read
per challenge within five minutes and discloses no directory. An old
code cannot retrieve a finalized or superseded request. A read signature
cannot cancel or approve anything. To stop a pending attempt with the
old code, pass the returned `evidence` to `cancel-replacement-code`.
The pinned service signature identifies the exact attempt even if its
initiator isn't in the helper's directory.

The challenge signature covers `lalia/recovery/status-challenge\0`,
the service key, a random 32-byte nonce and the issuance time in Unix
milliseconds (unsigned 64-bit big-endian). The reply signature covers
`lalia/recovery/status-read\0`, the raw 64-byte challenge signature,
genesis, account revision, current code public key, then `00` for the
code holder or `01` and the device ID for a paired or original device.

The coordinator reconstructs the initiator at the original signed
frontier, so another device can retrieve the evidence for cancellation
even after the initiator is revoked. It checks the directory and latest
notice again before returning. `approvalEvidence` returns
`{request, begin, pending}` and, after finalization, `finalize` and
`finalized`. `begin` and `finalize` are signature objects. Notices
contain just `row` and `signature`; the notification queue ID is local.
The bundle proves past approvals only. Check the latest service state
for cancellation or supersession and the device's current authority
before acting on it.

With the pending bundle in `EVIDENCE`, use one of these offline commands:

* `network approve-replacement ATTEMPT EVIDENCE` on the initiating device,
  with the replacement code on private stdin. It checks the saved request,
  current directory and signed pending notice, then emits a `finalize`
  approval. Only the service can confirm that the wait has elapsed.
* `network cancel-replacement EVIDENCE` on any active device of the
  account, including a different paired device.
* `network cancel-replacement-code EVIDENCE OFFER EXPECTED_TIP` with the
  existing code on private stdin. Use an independently reviewed recovery
  offer as for a lost device. No surviving installation is required.

The first two require another matching Discord login at the coordinator.
The third works independently of Discord. Each emits only a signed public
operation; none changes the local authority.

### Directory verification and installation

`network replacement-view ATTEMPT` prints
`{network, account, membership, cursor, proof}`.
The proof contains the pin, signed membership directory and the attempt's
original frontier. Use it with `begin` and `finalize`. Omit `ATTEMPT`
for cancellation, an offline reset, or a view-only update. This discloses
membership evidence to the coordinator; it excludes local routes, chat
bodies, codes and private keys. Send it only to the pinned service.

After the coordinator accepts a view, save its `cursor` locally. Use
`network replacement-delta CURSOR [ATTEMPT]` with that cursor file for
the next upload. The resulting `proof` contains only `base` (the previous
tip), new signed `changes` and, for an approval, the original `frontier`.
The coordinator requires an exact base match and reconstructs the entire
directory from its own records for verification. A stale base requires a
full view or catch-up. An empty delta is valid at the matching tip.

The coordinator verifies the directory with the same Rust verifier as
the peer. It remembers the last verified frontier per genesis and account,
including when a device is no longer authorized. Each new view must
include the saved frontier. The service saves the signed directory and
frontier in the same transaction, so a peer that reports a change cannot
withhold the only copy needed to prove it. The device, code, required root and generation
set must agree between the original and current views. Immediately before
committing a notice the coordinator rechecks both the exact previous
notice and the verified tip. A concurrent change requires fresh verification.
Discord login consumption is a separate conditional database write. If
the notice commit fails after that write, sign in again before retrying.

An informed installation can call `RecoveryAuthority.advance` with a
current public view, without a login or a pending operation. The service
cannot detect a withheld revocation until someone sends it that evidence.
In local integration tests, configure `LALIA_RECOVERY_ORIGIN` with a
canonical HTTPS origin and `LALIA_RECOVERY_SERVICE` with the independently
trusted public key in lowercase hex. `LALIA_RECOVERY_CA` optionally
selects a private PEM root for this connection only. No address or trust
root comes from a peer. Only an active installation with a matching
enrollment contacts `/recovery/device`. On open, directory change or
service refresh it checks a signed challenge, submits the public view
and subscribes with a signed read. A saved `network.recovery-cursor`
allows delta uploads. The peer rechecks and saves each signed notice
before sending the row to the running desktop. A connection failure
leaves chat usable, keeps the last alert and marks the loss of live
status. A new peer connection, directory change or reopen reconnects.
The verifier runs both as a native process and as WebAssembly in local
`workerd` tests. The service is not deployed.

In the gated Worker, open `/account#recovery` and sign in with Discord.
Transfer the public challenge, signed sign-up request and receipt between
that page and local setup. Never enter a recovery code on the website.
To recover a lost receipt, submit the saved request unchanged after
signing in again with the original Discord account.

`POST /account/recovery` accepts only same-origin JSON from a fresh
Discord session. The Worker obtains that session from Better Auth,
and the coordinator rechecks the live provider association in D1.
The public request shapes are:

* `{kind:"challenge"}` and `{kind:"enroll",body}` for sign-up.
* `{kind:"advance",network,account,membership,proof}` for directory
  verification. Replace only `proof` with the returned `{resume}` to
  continue. A successful upload does not spend the login.
* `{kind:"catch_up",network,account}` to fetch the saved directory and
  `{kind:"status",network,account,authority}` for signed notices.
* `{kind:"apply",network,account,operation,proof}` for signed `begin`,
  `finalize` or device cancellation. Only device cancellation accepts
  a null proof. Each requires a separate fresh login.

Both routes dispatch by genesis and account, independent of the current
recovery key. The native `/recovery/device` route rejects browser origins
and credentials and accepts old-code cancellation separately.

If the service has a newer directory, `network replacement-scope` checks
the configured service pin and exports only `{network,account}`. Send
those IDs to the account page for catch-up. `RecoveryAuthority.catchUp` returns
its signed pin and directory to the linked owner after a fresh Discord
login. Use `network merge-replacement-view FILE` to check that response
against the local pin and merge the signed controls, then generate a new
view. No local control is discarded. The old code can cancel even with
an outdated or absent directory: the coordinator verifies the signature
against the authority in its saved signed directory.

After a signed finalization, run `network install-replacement EVIDENCE`
on the initiating device with the new code on private stdin. It checks
every saved wrap, revalidates the request against today's directory, and
publishes a critical `netAccount` replacement with feature `replaceRecovery`.
It uses the original signed frontier so unrelated new controls cannot give
the same approval multiple identities. The replacement key signs the
control. The payload binds the device, public code keys, ordered history
wraps, attempt, start and finalization times, both sets of client signatures
and both service signatures. Every reader reconstructs the request from
the signed parent view and verifies all these signatures and the wait.
The service signature alone is insufficient. When [additive sign-in](personal-history.md#adding-a-sending-device)
is enabled, trust the service for identity: it can enroll a device that
can then participate in replacement. Do not count a device signature as
independent protection against a compromised login service.

The command is retryable after publication. Check the new code on another
synced installation before discarding the old one. This operation changes
neither the account root nor the devices. To change those after losing the
original installation, use the separate recovery flow with the new code.

Incompatible concurrent backups suspend recovery. In particular, a
finalized `replaceRecovery` control and an offline `recoverAccount` reset
can each spend the same recovery authority without seeing the other.
Peers verify each control against its own signed parent view, keep both
histories and freeze the account when they merge. Neither arrival order
nor the service timestamp breaks the tie. The account has no active root,
device, history key or recovery code, even if the reset kept the initiating
device. Both signed controls remain available for historical verification.
A later replacement on one branch cannot resolve the conflict. Readers
reject a replacement citing both branches because there is no single
authority to replace. A reset that sees the replacement before spending
the code must use the new code and does not cause this conflict.

Run the cross-language tests from the repository root, with the project
toolchain, locked Worker dependencies and `CARGO_TARGET_DIR` configured.
Use an absolute `TMPDIR` outside the checkout. The local `workerd` test
uses synthetic logins, an ephemeral service key and a simulated clock.

```sh
cargo build --frozen -p lalia-core -p lalia --example recovery-authority --bin lalia-peer
wasm=$(tool/recovery-wasm)
LALIA_RECOVERY_WASM="$wasm" \
LALIA_PEER="$CARGO_TARGET_DIR/debug/lalia-peer" \
LALIA_RECOVERY_AUTHORITY="$CARGO_TARGET_DIR/debug/examples/recovery-authority" \
node --test cloudflare/tests/recovery-{d1,peer}.mjs

# Linux, with Dart on PATH and app packages resolved. Use a fresh path.
export LALIA_SIGN_IN="$TMPDIR/sign-in.json"
cargo test --frozen -p lalia-core --lib -- --ignored --exact \
  roster::signin::tests::service::sign_in_fixture
LALIA_PEER="$CARGO_TARGET_DIR/debug/lalia-peer" LALIA_RECOVERY_WASM="$wasm" \
  cargo test --frozen -p lalia --bin lalia-peer \
  -- --ignored --exact network::profile::sign_in::tests::linux_app_worker_and_installer
```

`tool/recovery-wasm` requires Python 3.11 or later and the Worker Node
toolchain. It stages only the project inputs in `tool/recovery-files`
so a missing source breaks the
local check as well as the recipient build. Before emitting the Wasm
path, it builds the native test adapter from the full checkout, generates
a temporary synthetic sign-in and compares native and Wasm review,
issuance and receipt checks with a non-exportable WebCrypto test key.
This runs without a login or service deployment. The verifier uses the Guix
`wasm32-unknown-unknown` sysroot, LLD and `recovery-worker` feature.
The module has no host imports. The adapter uses a fresh instance per
step, with 64 MiB linear memory, 12 MiB input and 4 MiB output limits.
It accepts up to 10 MiB of encoded pin and reconstructed directory and
512 KiB per frontier, reserving space to check a saved proof again.
Peer verification and offline recovery are independent of these limits.
The peer tests compare native verification with WebAssembly. Omitting
`LALIA_RECOVERY_WASM` for `recovery-peer.mjs` runs just the native
scenarios. The Linux test starts the Dart client with an empty profile,
the issuer and its public key. It discovers the signed directory through
a real loopback redirect, Worker handlers and Wasm. The peer executable
verifies the directory and prepares a request, then installs the single
receipt. The test reopens the profile and posts to Safe and General
without a sibling. It simulates browser login and HTTPS.

The Worker performs up to 256 new cryptographic checks per step. It
retains SHA-256 fingerprints of successful strict Ed25519 checks over
`lalia/recovery/strict-ed25519\0`, key, raw signature and exact message,
and of valid X25519 points over `lalia/recovery/canonical-x25519\0` and
key. Checkpoints use 512 KiB SQLite chunks. Only the
coordinator supplies these through a separate binary ABI. No JSON field
can supply checks. Every pass reconstructs the signed statements and
replays membership, key uniqueness, revocations and rollback checks.
For a status read, one verification checks the present reader and the
approval's original signer separately. It reconstructs a historical view
only when the approval frontier differs from the verified current one.
Historical signing authority never grants permission to read a notice.

Use `advanceStep` before submitting approvals. A public observation
can extend an existing view in a single step. Only an authenticated owner can reserve a
multi-step upload. With `advanceChallenge` from the pinned coordinator,
use `network replacement-upload CHALLENGE` on an active installation,
or `network replacement-upload-code CHALLENGE OFFER EXPECTED_TIP` with
the current code on private stdin. Send the resulting `authorization`
alongside the initial proof. Never substitute a status challenge.

The one-use, five-minute challenge uses the status encoding with domain
`lalia/recovery/advance-challenge\0`. The reply uses the status reply
encoding with domain `lalia/recovery/advance-proof\0` followed by the
32-byte admission ID and the 32-byte target directory tip. The service
checks the signature against the public keys indexed at its saved tip
before starting another verification step. Only the directory verifier
can populate that index. It never authorizes a read or operation. The
verified result must match the signed target tip on completion.
A device revoked on a branch the service hasn't seen can reserve work
but cannot bypass verification of that branch. Alternatively the trusted
coordinator can supply a fresh Discord login matching the enrollment.

Before there is a saved view, a multi-step upload requires a fresh
matching Discord sign-in. The verifier checks genesis and the exact
service-linked initial account revision, using `membership` from
`replacement-view` as a lookup hint. A signup key alone might already
have been retired. This check alone grants no membership, does not
save a directory and cannot authorize a read or change. For a small first
view a device or code holder can instead sign an upload challenge. The
service verifies the challenge before replay and checks the signer against
the fully verified resulting directory before committing the exact tip
and consuming the nonce together. It must match the private signup record.
This path cannot stage partial checks. A retired signer could present a
valid prefix from before its revocation. Until a fresh linked Discord login
submits that view or an extension, the view is provisional: it fences
rollback and permits an empty change watch, but cannot authorize a status
read, a replacement operation or an upload reservation. The service will
not return that provisional directory for catch-up. Confirmation requires
a full directory supplied independently by the linked owner; a delta or
cancellation using the stored proof cannot confirm it. When the owner
and service both lack a newer signed branch, neither can detect it until
an informed peer supplies it.
A newly paired device can extend a saved view by ordinary observation.

`advanceStep` returns `true` for a verified update, `false` for refusal,
or `{resume}` for an unfinished upload. Pass that object as the next
proof for the same network and account. One in-memory upload is retained
per account object. Another authenticated owner can replace it between
steps. A single-step public delta against the saved tip can also advance
the directory between steps, so a stalled upload cannot block that
revocation evidence. After eviction submit the proof again with fresh authentication.
The active checkpoint and reserved upload survive separately in SQLite.
Only reserved uploads may persist partial checks. They keep previous
successful checks in the first MiB of checkpoint space left over after
saving their own checks. This helps alternating devices make progress.
Completed views retain only checks used in their own proof.
No unverified network or account can allocate its own slot. An unfinished step gives no
verdict, spends no login and cannot update the saved directory. The
completed checkpoint commits atomically with the new tip and directory.
`MoreRecoveryChecks` on an operation means complete the view update
before submitting the operation again.

To run the local load check with 400 synthetic invitations and 1,600
paired-device controls, choose a new file in the scratch directory:

```sh
export LALIA_RECOVERY_LOAD="$TMPDIR/recovery-load.json"
cargo test --release --frozen -p lalia-core --lib -- --ignored recovery_load_fixture
LALIA_RECOVERY_WASM="$wasm" node --test cloudflare/tests/recovery-load.mjs
```

### Signature transcripts

The offline [Worker and peer vectors](vectors/recovery-service.json)
exercise the following protocol. The peer derives the request from the
verified directory, never from a service-supplied list of keys. All
identifiers and digest inputs are raw 32-byte values, signatures are
64 bytes, and numbers are unsigned big-endian 64-bit integers in the
JavaScript safe range. Use lowercase hexadecimal for bytes in JSON.

* `wraps` is SHA-256 of `lalia/recovery/wraps\0` followed by the generation
  public key and its new 80-byte ciphertext for each generation, in
  ascending public key order. Require exact coverage and check that each
  ciphertext opens to the local key before making the request.
* `binding` is SHA-256 of `lalia/recovery/request\0`, **genesis hash**
  (`network` on the wire), account revision, prior code signing key, device
  ID, roster tip, device signing key, current root key (all zero for a
  paired device), replacement code signing key, replacement recipient,
  `wraps`, and attempt number. Start at one; increment after cancellation.
* The device, replacement code and (for the shorter wait) root sign
  `lalia/recovery/begin\0` followed by the binding. For finalization
  they sign `lalia/recovery/finalize\0`, the binding and the pending
  service signature. Never accept a begin signature as final approval.
* Cancellation signs `lalia/recovery/cancel\0`, the binding, the pending
  service signature and either byte 0 (old code) or byte 1 and the
  cancelling device ID. Recheck this device against current membership,
  even if a different device initiated the request.
* To resume an approval, reconstruct the original frontier from the
  current verified directory. Derive the request again at both frontiers.
  Only the tip may differ: unrelated changes do not restart a wait.
  Reject missing ancestors, a changed recovery authority, a lost device
  grant, a change to a required root or any change in generation coverage.
  Cancellation instead checks the current authority and cancelling key;
  it need not rely on the initiating device remaining active.
* The separately pinned service key signs `lalia/recovery/PHASE\0`, the
  binding, start, eligibility and change times in Unix milliseconds.
  `pending` has change time equal to start. `finalized` appends the
  pending signature and cannot precede eligibility. `cancelled` appends
  one byte (0 for code, 1 for device); `superseded` appends the successor
  signing key. Recheck the exact seven- or fourteen-day interval.

The service is trusted for elapsed time and, with additive sign-in,
device enrollment. A compromised service can falsify dates and add a
device under its control. The protocol still requires the device and
replacement code signatures. Finalization replaces only the code; it does not authorize a
different account root. A subsequent reset must be signed by that
replacement code and carry the ordinary new-root proof. The offline
verifiers do not by themselves enroll a service key, authenticate a
Discord identity or install a directory change.

## Printed code

Generate 32 bytes from the system CSPRNG. Append the first three bytes of
SHA-256 of `lalia/recovery/checksum\0` followed by those 32 bytes. Here
and below, labels are ASCII, `\0` is one zero byte, and concatenation
uses raw bytes without lengths.

Read the 280 bits most significant bit first, five bits at a time. Index
`0123456789ABCDEFGHJKMNPQRSTVWXYZ` starting at zero. Print 14 groups of
four symbols separated by hyphens, without padding. On input accept
either ASCII case and, at each group boundary, one hyphen, one ASCII
space or no separator. Reject all other characters (including I, L, O
and U), wrong lengths and checksum failures. Strip any line terminator
in the input layer. The caller owns and should wipe its input buffer.

## Keys and history wraps

Authenticate the network pin, account revision, recovery public keys and
history generation public key before using them. The recovery context is
an ordered pair of 32-byte values, **salt** and **scope**:

* At sign-up the salt is `H("initialRecovery", Bytes(network))`
  and the scope is the statement ID of the original account record
  with only the `initialRecovery` extension removed. This preserves
  every other extension and avoids a circular dependency on the final
  account and genesis IDs. Use `Account::recovery_context(network)` before
  pinning. The final revision ID and, for the founder, genesis ID depend
  on the wrap itself, so they cannot be inputs to it.
* For legacy backups added after creation, the pair is the genesis ID and
  the certified account revision ID.

Once enrolled, use `Roster::recovery_context` from the verified roster
for both kinds of account, including every later history generation.

Use HKDF-SHA256 with that salt and the 32 random bytes as input key
material. Expand twice, each time to 32 bytes, with the following `info`
followed by the scope:

* `lalia/recovery/signing\0` for the Ed25519 signing seed.
* `lalia/recovery/recipient\0` for the raw X25519 recipient secret.

Seal the raw 32-byte history generation secret to the recovery recipient
using RFC 9180 Base mode (X25519/HKDF-SHA256/ChaCha20-Poly1305), a fresh
ephemeral key, sequence zero and empty AEAD associated data. The HPKE
`info` is `lalia/recovery/history\0` followed by four 32-byte values:
salt, scope, recovery recipient public key, history generation public
key. Store `enc || ciphertext || tag` (32 + 32 + 16 bytes). Base mode
does not authenticate the sender. After opening, derive the history
public key and reject a mismatch with the certified key.

Account recovery keeps the original salt and scope for the replacement
code. In addition, wrap the new history secret directly to each selected
device's certified X25519 recipient. For these wraps use the same HPKE
suite and encoding with `info` equal to `lalia/network/reset-history\0`
followed by the genesis ID, pre-reset roster tip, account revision,
new generation public key and survivor device ID (32 bytes each).
Opening a survivor's wrap requires no earlier generation.

## Independent known-answer vector

The inputs are consecutive 32-byte runs: seed `00…1f`, salt `20…3f`,
scope `40…5f`, history secret `60…7f`, and test-only ephemeral
secret `80…9f`. The expected values in `recovery::tests::independent_vector`
come from Python's Base32 and `cryptography` with the independent
[RFC 9180 implementation](vectors/general-seal.py). In order: printed
code, signing seed, recipient secret, history public key and wrap.

```text
000G-40R4-0M30-E209-185G-R38E-1W81-24GK-2GAH-C5RR-34D1-P70X-3RFH-QGRK
aa4f36687624c16c09726017181504ea3eead820e124e9a38fc38e191126c3b8
5dd244017774b346596e0c2741f7380f75749bac9079fca0d82adb128f83e778
675dd574ed7789310b3d2e7681f3790b466c773b1521fecf36577958371ea52f
493e82fc74464a59268817623d2053c5eb8e2cc4a988b4fee179ec6b010d531d00af4e8e47582d730f4bbb18b6917e71caa99cb6c8ce915342ec967d896936f5f403390d94ce1fb8e6eb8349583aca9b
```

To reproduce from the repository root:

```sh
guix shell --pure python python-cryptography python-cbor2 -- python3 - --check <<'PY'
import base64, hashlib, runpy
from cryptography.hazmat.primitives import hashes
from cryptography.hazmat.primitives.asymmetric.x25519 import X25519PrivateKey
from cryptography.hazmat.primitives.kdf.hkdf import HKDF

hpke = runpy.run_path('doc/vectors/general-seal.py')['hpke']
seed, salt, scope, history, ephemeral = [bytes(range(i, i+32)) for i in range(0, 160, 32)]
check = hashlib.sha256(b'lalia/recovery/checksum\0' + seed).digest()[:3]
alphabet = str.maketrans('ABCDEFGHIJKLMNOPQRSTUVWXYZ234567', '0123456789ABCDEFGHJKMNPQRSTVWXYZ')
s = base64.b32encode(seed + check).decode().translate(alphabet)
print('-'.join(s[i:i+4] for i in range(0, 56, 4)))

def derive(role):
    info = b'lalia/recovery/' + role + b'\0' + scope
    return HKDF(hashes.SHA256(), 32, salt, info).derive(seed)

print(derive(b'signing').hex())
print(derive(b'recipient').hex())
recipient = X25519PrivateKey.from_private_bytes(derive(b'recipient')).public_key()
public = X25519PrivateKey.from_private_bytes(history).public_key().public_bytes_raw()
print(public.hex())
info = b'lalia/recovery/history\0' + salt + scope + recipient.public_bytes_raw() + public
print(hpke(X25519PrivateKey.from_private_bytes(ephemeral), recipient, info, history).hex())
PY
```
