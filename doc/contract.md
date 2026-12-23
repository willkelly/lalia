# Lalia local chat protocol

The desktop app sends UTF-8 JSON objects, one per line, over a trusted
local interface. Start with `{"op":"snapshot","seq":1}`. Read flushed
JSON lines from stdout, logs from stderr. EOF on stdin ends the session.
Match replies by `seq`; unsolicited snapshots can arrive first.

* With `LALIA_PROFILE` the app requires an installed network and runs
  `lalia-peer PROFILE`. Use `LALIA_PAIR_PROFILE` for registration,
  sign-in or recovery in a separate folder.
* On Linux, plain startup opens network setup or runs `lalia-peer PROFILE`
  for the installed default profile under `$XDG_DATA_HOME/lalia/default`.
  Exit 4 with empty stdout reports a busy network profile, including
  when opening it through `setup` or requesting a stopped-profile edit.
  Exit 5 with empty stdout means the retired SQLite trial schema:
  **Earlier trial profile. Register in a new folder.** Never parse stderr
  or give that advice for unknown future features or damaged storage.
* The simulator runs `lalia-core [--setup | STATE_FILE]`. This test
  driver starts offline and accepts simulated network events. Without
  a file its state lasts for this process. Show scenario controls only
  for `simulated:true`. [Simulated setup](#simulated-setup) is separate
  from real profiles.

## Network profiles

Desktop [registration](first-network.md#start-a-network) and
[sign-in](personal-history.md#native-login-and-one-receipt) use
`lalia-peer PROFILE network …` with the profile stopped. Each command
is a separate process. Pass JSON by private file path. Check exit
status before using stdout. `SERVICE` is the independently configured
public key. Never pass a bearer link or OAuth credentials to the peer.

| Arguments after `network` | Effect | stdout on success |
| --- | --- | --- |
| `prepare-enrollment SERVICE CHALLENGE request IP:PORT PIN [--name NAME]` | Verify the service challenge and save a fresh linked signup draft for this pin. | Signed enrollment request |
| `enrollment-state` | Check for an interrupted signup. | Saved request or `null` for signed publication |
| `renew-enrollment SERVICE CHALLENGE PIN` | Renew the same draft with a fresh challenge and matching pin. | Signed request |
| `finish-enrollment SERVICE RECEIPT` | Read the code on stdin. Verify the service receipt or resume an already signed publication with JSON `null`. | Linked signup |
| `admission-revision SERVICE` | Check a fresh signup before requesting founder readmission. | Account ID |
| `invite-link SERVICE [EXPECTED_TIP DIGEST [PREDECESSOR GUEST]]` | Review eligible returns or sign a single-use delegation at the reviewed tip. | Review or signed packet |
| `prepare-admission SERVICE OFFER` | Check the founder view and save the attempt and local key binding. | Public signed request |
| `pending-admission SERVICE` | Verify the saved request and local keys. | Public request or `null` |
| `finish-admission SERVICE LOCATION` | Check the committed membership and original device before installing. | None |
| `sign-in SERVICE STEP LOCATION` | Prepare or finish a new installation against the verified directory. | Request if a grant is needed, otherwise none |
| `replace-account-key EXPECTED_TIP` | On a surviving device with `replace_account_key` and no `finish_account_key` in `devices`, read old and new codes as two lines on private stdin. Preserve all active devices. Commit the signed reset at the pinned service before publishing it locally. | None |
| `finish-account-key EXPECTED_TIP` | If `devices` reports `finish_account_key`, finish the exact staged change at that tip. Retry an unconfirmed reset through the service; an already published key needs only local installation. | None |
| `recovery-code` | Generate a fresh offline secret without opening a profile. | One private line |
| `check-recovery` | Check a code on any active device. Read one code from stdin and verify every generation. | None |
| `recovery-accounts` | List eligible signup revisions with local display hints. | `{accounts:[{account,account_fingerprint,name}]}` |
| `recovery-offer TARGET` | A stopped member witnesses retained message chains for an endpoint or `revision:HEX`. | Signed offer with pin, directory, account, contact and headers |
| `recovery-review FILE` | Verify the offer without creating a profile. | [JSON review](recovery.md#recover-after-device-loss) with pin, account, helper, roster tip and eligibility by endpoint |
| `recover IP:PORT FILE EXPECTED_TIP [SURVIVOR_ENDPOINT ...]` | Read the old and new codes on separate stdin lines. Replace the root and install a fresh device; retire unlisted devices. | Signed directory and contact for the helper |
| `saved-recovery-reply` | Verify the replacement's saved reply and identify the helper by signature. | `{review,reply}` with the signed message encoded as a string |
| `review-recovery-reply FILE` | On the original helper, verify the reply and preview the merge without installing it. | `{account,account_fingerprint,helper,endpoint,address,comparison}` |
| `accept-recovery FILE` | Verify the reply against the helper's pin, merge the proofs and add the replacement's direct route. | None |
| `devices` | Review this account's active devices at the signed tip. `local` is this endpoint; `signup` marks an original certificate. `replace_account_key` requests an offline-code reset; `finish_account_key` identifies a resumable attempt. For linked accounts manage devices at auth.wilk.dev; the legacy local `can_revoke` and `revocable` fields are always false. | `{local,account_fingerprint,tip,replace_account_key,finish_account_key,can_revoke,devices:[{endpoint,device,signup,revocable}]}` |
| `connection` | Review this installation's local connection policy and launch overrides. | `{connection,bind,revision,managed,custom_ca}` |
| `set-connection REVISION MODE [URL] [--no-members\|--members]` | Save `direct` without a URL or flags, `lalia` without a URL, or `automatic` or `relay-only` with a canonical HTTPS Iroh URL. Member links default on for a new relay. Without a flag, edits keep the saved choice. Refuse a changed revision or a launcher-managed connection. | Same format as `connection` |
| `authorize-discord EXPECTED_TIP` | On the founder device, read private JSON `{bridge,guild,channels}` from stdin: lowercase hex Ed25519 public key, decimal guild string and 1–4096 numerically increasing decimal channel strings. Authorize ongoing creates, edits and deletes into General. | Private JSON `{genesis,authorization}` in hex. On linked networks publish the grant commitment in the directory first. Repeating the same grant at the current tip is idempotent. |
| `revoke-discord EXPECTED_TIP` | On the founder device, read the exact reviewed bridge public key as 64 lowercase hex digits from stdin, optional final newline. Irreversibly revoke this key for all its scopes on this network. | Publishes a founder control. Affected pages are hidden on verification. |
| `enable-files` | Enable [file transfers](files.md#general-network-files) in an existing General channel using the founder's root. | None |
| `enable-notes` | Enable shared notes in an existing General channel using the founder's root. | None |
| `enable-calendar` | Enable schedules and RSVPs in an existing General channel using the founder's root. | None |
| `enable-reactions` | Enable reactions in an existing General channel using the founder's root. | None |
| `enable-replies` | Enable replies in an existing General channel using the founder's root. | None |
| `enable-watch` | Enable [watch parties](watch.md#general-watch-parties) with the founder's root. Files need their own grant. | None |
| `enable-channels` | Grant all members public channel creation and text posting with the founder's root. | None |
| `enable-folders` | Enable [live network folders](library.md#live-network-folders) with the founder's root. Files need their own grant. | None |
| `members` | List certified revisions, including historical and disputed ones. | Revision IDs and endpoints |
| `trust TARGET` | Give an ordinary member the trustee role. | None |
| `withdraw-trust TARGET` | End the selected revision's trustee role, retaining membership. | None |
| `remove TARGET` | Remove an ordinary member across all revisions and record the witnessed public name and run tips per device and conversation. | None |

Registration requires a new or empty directory. It creates a fresh
account with one device. The optional `--name` sets the account's
public, signed `displayName` (up to 128 UTF-8 bytes). Two people can use
the same name; names are never a substitute for certified IDs.
Keep the identity keys together:
`identity` (Iroh endpoint), `network.root` (account) and `network.device`
(post and invitation signing). The device certificate binds all three
public keys. These commands do not add a device to an existing account.
The pin contains `network`, `safe_conversation`, `initial_key` and
`genesis` as 32-byte arrays. Obtain the pin from the configured service
before enrollment. A contact signs `lalia/network/contact` followed by a zero
byte, the raw genesis ID and the socket address in Rust `SocketAddr`
display form, using the endpoint key. Check the sender independently:
a valid signature proves neither a person's identity nor reachability.

The last three commands use the founder's account key. `TARGET` is a
full endpoint ID unique to one certified revision, or `revision:HEX`
with the full revision ID. Listing a revision does not grant it authority.
An account cannot invite itself. The founder cannot be a target. Three
distinct eligible trustees other than the subject can instead use the
[offline joint signing flow](trustees.md) to review and sign the same
proposal on their own devices. Each remover signs the control snapshot
and every separate run tip they hold on the target account's devices under
admissions in that snapshot. In each conversation accept the exact tips
and their authenticated predecessors under the same removal's admissions.
Never infer a missing link or accept another event by number alone.
As peers learn the change they
recheck history, withhold posts outside that cut and stop ineligible routes.
On an existing connection to a removed device, stop synchronization and
offer the frozen control proofs once, without redialing. A device that
receives and verifies its removal stops sending and connecting. It keeps
its own saved copies until normal expiry, including posts outside the cut.
For a previously configured contact that reconnects after removal,
accept only a request to learn the removal and its cited ancestors.
Do not start history sync or disclose subsequent controls on this path.

`network.notices` remembers successful handoffs across restarts. Only
an exact match for this device, genesis, former contact and verified
removal stops another attempt. Keep unmatched tags on roster changes
and later writes: a different removal may take effect as proofs arrive.
The file holds 1 to 1,048,576 strictly increasing 32-byte tags. A missing
file means no receipts. Leave unreadable or malformed files intact and
report a `network_warning`. If the file is full or a write fails, warn
without blocking chat or discarding older tags. The next successful save
in this session includes earlier unsaved deliveries and clears the warning.

Each trustee signs canonical CBOR
`["lalia/history/trustee-approval", decisionID]`. For trust and withdrawal
`decisionID` is the 32-byte record ID of the complete unsigned control
and the proof tag is `lalia/history/trustee-quorum`. For removal use
`lalia/history/device-quorum` and compute each signer's `decisionID` with
only that signer's device positions.
The proof is `[tag, [signature1, signature2, signature3]]`, with exactly
three 64-byte Ed25519 signatures in ascending account root key order.
The final removal ID commits to all three position lists in that order.
Reconstruct the statement from its control fields and canonical
set commitments and check its ID before treating an unknown proof tag as
unsupported. Reject ordinary signed envelopes and dated signature pairs
for trustee decisions. Neither partial approvals nor completed quorums
expire with time.

### Startup and routes

With `network.json`, both `lalia-peer PROFILE` and
`lalia-peer PROFILE setup` start network sync directly. `peer.json`
alongside it is an error. The CLI subcommands for two-peer setup, recording,
registration and endpoint recovery are unavailable. Finish admission or
sign-in before launching. An unfinished trial pairing is not an installed
profile. Keep the original and sign in from a new folder.

The driver checks the pinned directory, takes an exclusive profile lock,
checks the saved control IDs and requires a certificate matching the
local endpoint and device signing key. It replays committed history and
checks local bookmarks before the first snapshot. Stop the driver
before copying the directory or issuing membership commands. Keep
`network.head` with its journals (`network.journal` and, during or after
compaction, `network.journal-b`). A missing head with a journal, damaged
control evidence or a mismatched identity can prevent startup. If the
scope and control history verify but a packet is damaged, preserve the
damaged files and replace the journal under the exclusive lock. These
private `network.damaged-*` repair copies can contain old text. Discard
them one week after repair and clean up incomplete copies on startup. Only
independently verified messages on either side of the damage can return
to sync. An online peer can supply missing packets. If repair fails,
show the recovered messages offline. Preserve unknown local record kinds
as opaque bytes during replacement; never put those records on the wire.
Legacy logs require an intact checksum. Unreadable
bookmark data produces a warning instead. Keep `network.stream` with
the device key: it records the last signed position before journal append,
without retaining a second copy of the text. A shorter journal can recover
the body by event ID. When a retry exactly matches a still-live body
commitment, it fills that position without signing a duplicate. Restore
a missing, damaged or stale checkpoint from the highest verified
position signed by this device in the journal or recovered from a peer.
Without a verified position or the original unused-key marker, signing
stays paused. A courier's claim about a position is insufficient.
The local keys are unencrypted 32-byte files. Losing `identity` or
`network.device` prevents opening this profile; losing `network.root`
prevents root-authorized actions including founder administration.
`network.general.stream` checkpoints the latest locally authored encrypted
object before journal append. Restore it with the device's keys to recover
an interrupted send without signing a second post at the same position.
`network.archive` wraps General content and sender epoch keys and seals
the offline checkpoint index. Preserve it
with the journal. Losing it prevents local
General replay. The Safe channel remains independently readable.
New profiles also have two unencrypted 32-byte X25519 secrets:
`network.recipient` for device provisioning and `network.history-key`
for the account's General shares
and live sender keys. Pairing transfers
the account key encrypted for the new device. Never copy the device key,
signing positions, local archive key or `network.root` to that device.
Preserve `network.epochs/` with the journal. It contains signed grants
addressed by BLAKE3. Losing a grant leaves local text accessible but
prevents forwarding its epoch until a peer supplies the grant again.
With a [recovery code pinned at creation](recovery.md#recover-after-device-loss),
recover account history keys and replace the lost device in a fresh
profile. This does not restore local archive keys. The lock is on the directory
on Unix and on `network.lock` on other platforms.

Use local wall time for Safe mode receipts and cleanup, including at
startup. Ignore any old `network.clock` file. A change to the system
time can make cleanup earlier or later. It triggers no warning, catch-up
step or special wakeup.

`network.json` contains `pin`, `directory`, `bind`, `routes`, an optional
local `relay` object and an optional `names` array. Each name entry pairs
an account revision ID with the hex-encoded original signed `accountName`.
Recheck every record against the verified directory and reject duplicate
accounts. This local snapshot is replaced atomically, including on root
changes. Names have a separate 64 MiB budget in addition to the 64 MiB
directory limit. They are not part of the roster tip or journal.

The local bind is also the advertised address: use a concrete `IPv4:port` or
`[IPv6]:port` with a nonzero UDP port. Provisioning does not reserve it.
By default an active driver binds at startup even without contacts.
The initial direct source IP and port must match
the one socket address configured for that endpoint.

`connection` defaults to `{"mode":"lalia","members":true}` when
`relay` is absent, including on older profiles which omitted direct-only
settings. This mode combines direct UDP and the two Lalia operator relays.
Publish only the endpoint ID and home relay to n0 using Pkarr. Resolve
signed hints over HTTPS, discarding direct addresses and all but locally
approved operator or public relay URLs. Discovery does not grant membership.
The local Iroh network report and home connection status drive fallback
to the public Iroh relay set. `network_public_relays:true` in a live
snapshot indicates local home fallback, independent of fallback attempts
for individual members. Only a timeout or missing address permits a
second dial via the public set. A refusal or failed handshake does not.
Offline archives do not publish. Live removal or a storage failure stops
further publication; a previously published record may remain cached.
The switch preserves authenticated links,
updates redial and removal routes and never edits the profile.
`{"mode":"direct"}` is an explicit saved choice. Custom modes
(`automatic` or `relay-only`) have `url` and a boolean `members`.
An omitted `members` in an older profile
now means true, including when an older writer omitted an explicit off
choice. Always serialize both true and false: older readers interpreted
omission as false, and a new opt-out must survive reopening. Builds that
predate relay settings reject profiles with a relay rather than bypassing
a restriction. Flutter sends `--members` for on and `--no-members` for off
in all relay modes and neither for direct. Use a matching driver: older
drivers reject `--no-members`. Treat `revision` as opaque
and refresh after each edit. `managed` means the launcher selects the
mode. `custom_ca` reports a launcher-supplied trust root. No certificate
path is returned or saved. `member_links_full:true` means more than 36
exchanged contacts are active. Refuse enabling additional member links
in that case, but permit opting out. With member links on, refuse adding a
37th active contact. If a signed roster change makes more than 36
existing contacts active, pause additional live routes and warn until
capacity returns. Never refuse the roster change to enforce a local limit.

The local startup environment can [enable an Iroh relay](first-network.md#connect-across-nat)
instead of the Lalia set. A matching launcher preserves
the saved member choice, including false. A conflicting mode or URL is an error:

- `LALIA_RELAY=direct` requests exchanged contacts over direct UDP only.
- Otherwise `LALIA_RELAY` selects one HTTPS URL without credentials, query or
  fragment. Both devices must approve the same relay. Iroh can use the
  relay immediately, keep direct UDP and open additional UDP sockets
  for NAT traversal. No default public relays or peer discovery are enabled.
- `LALIA_RELAY_ONLY=1` requires that URL and disables UDP transports,
  including the profile bind. Omit this flag or set it to `0` to allow
  direct paths. Other values are errors.
- `LALIA_RELAY_CA` requires a saved or launcher URL and names one DER root certificate.
  It replaces the built-in roots on this Iroh endpoint only. HTTPS
  certificate and hostname checks remain mandatory.
- `LALIA_TRACE_RELAY_IGNORE=ENDPOINT` optionally prints one diagnostic
  to stderr when the listener ignores a relay request for that endpoint
  because no route permits it. This is a pre-TLS hint, not proof of identity
  or presence. It does not change which requests the listener accepts.

This policy applies to all configured contacts, including passive removal
notices. Signed contacts, pairing messages and recovery exchanges never
set relay policy. Initial relay admission requires the configured relay URL and
contact endpoint ID. Verify the authenticated endpoint, network proof
and protocol on either path before sync. Only active devices
become live routes; membership sync never adds addresses. At most 64
routes may be active. An invitation exceeding that limit fails before publication.
The bound limits simultaneous routes, not membership: if a roster change
makes more contacts eligible, select the first 64 by endpoint ID.

Direct mode and `members:false` use only exchanged contacts. With `members:true`,
reserve 28 slots for active certified endpoints, using only the local
relay URL and no initial IP address. Select neighbors **before** excluding
exchanged contacts so different private address books yield the same pairs:

- On the sorted ring of stable active account IDs, take three predecessors
  and three successors of your account, skipping self and duplicates.
- For each such pair of accounts, select up to four devices per side:
  the two endpoints before and after the opposite account ID on that
  side's sorted endpoint ring. Connect each selected device on one side
  to every selected device on the other.
- Within your own account, take two endpoints on either side of your
  device, skipping self. All rings wrap and ignore duplicates.

Account IDs are derived from keys. This bounds one account's share of
the extra links, but several separately admitted accounts can still
occupy nearby positions. Exchanged contacts remain independent of them.

Recompute both the inbound allowlist and the dial list on signed directory
changes. A link between devices without exchanged contacts requires both
ends to select each other. Direct connections can reveal IP addresses,
including during automatic hole punching. Relay-only skips direct UDP.
A mandatory founder update suspends these additional links.
Removed devices can only request their final proof, through a separate
passive route with at most 64 concurrent proofs; they never occupy a live
slot.

Links start independently and can reconnect on loss or a new announcement.
Local address changes, accepted new posts or controls and successful `submit` and `retry` commands wake
offline links. Neither `snapshot` nor `displayed` does.

### Network snapshots

Use a fresh unsigned integer `seq` per command. Every reply or push is
a full view with increasing process-local `rev`, `seq` (null on pushes
or without a valid sequence), `error` (null on success), `simulated:false`,
`reactions` (boolean), `local_endpoint`, `network_id`, `online`, `routes`,
`chats` and `rows`. `network_id` is the lowercase hex **genesis statement
ID**, not the pin's `network` field. Scope history by network and local
endpoint. There is no `remote_endpoint`, top-level `safe_mode` or
`update_needed`. `routes` maps direct endpoint IDs to [link status and
update hints](#text-only-connections); it is not a roster. An empty map
is valid. `online` means at least one live link. An online route's optional
`path` reports `direct` or `relay` as selected by Iroh when the snapshot
was taken. A change in the selected path triggers a fresh view even
without chat traffic. Updates can coalesce; this is not a transition log.
Optional `network_read_only` explains why sending is paused or membership
has ended. Optional `network_warning` reports a recoverable local problem.
Both are human-readable strings independent of command errors.
`network_receive_only: true` with `network_read_only` indicates that an
older reader can still sync incoming messages and keep local drafts.
Only `network_safe_send: true` alongside that pair permits plain-text
`submit` and `retry` in `#safe-mode` during the hold. Missing or unfamiliar
values leave sending paused. The core checks current membership, storage
and stream integrity again on each command. Keep other outgoing work
paused. Never infer this mode by matching warning text.

Paired and simulated chats have in-memory recall only. On a network,
only the first successful `snapshot` reply may include `command_history`:
`[[text, boundChatIdOrNull], ...]`, oldest first. Even `[]` advertises
support. Send `{"op":"remember_command","seq":42,"text":"/help","target":null}`
to append one single-line slash command (never plain text or `//`), with
its original chat ID if bound. Limit recall to 32 KiB of UTF-8 per command
including arguments and 256 bytes per target; skip longer entries without
truncating or changing command execution. Keep the latest 1,000, collapsing
only consecutive identical text and target pairs. No later reply or push
echoes the list. Selected SQLite profiles store these entries only in
the device's encrypted database, under the same lock and durable commit
as other local work. They never enter shared history or message search.
Reject a competing command file without repairing or removing it.
Only the Linux network peer currently provides persistent recall. Other
platforms must not infer support from a successful chat snapshot.

Send an explicit `target` even when null. Reject missing bindings. Preserve
unknown fields and skip malformed saved entries without guessing a target.
Unsupported authenticated maps disable recall alone. A failed integrity
check or uncertain commit suspends the profile writer. See
[device command history](storage-sqlite.md#state-transitions).

Optional `network_members` maps active certified endpoint IDs to stable
account IDs in lowercase hex. `network_member_count` counts distinct active
accounts, including this device's account while active. Group devices by
account; a link is not a presence indication. Do not infer membership from
historical names when the map is absent.

Optional `network_names` maps certified endpoint IDs to display hints,
including for relayed posts and former members. Prefer `{"local_label":"Sam"}`
from this profile's [private labels](trustees.md#recognize-accounts), then
`{"self_name":"Sam"}` from a signed account revision. Omit a hint if the
endpoint's certificates disagree about its owner; a disputed revision
cannot supply a self-name. Show the name plainly, without a source label
or added quotation marks. The optional `account` field is the stable
account ID in lowercase hex. Include it even without a name or label so
the UI can recognize paired devices and calendar replies. Group namesakes
by account, so a second device does not introduce another person.
For non-ASCII names the driver supplies an optional `collision_key`
computed from the displayed label or name by NFKC, lowercasing and removal
of default-ignorable characters. Without it compare lowercased names.
Use this key for grouping and search, never as display text or an identifier.
It does not equate visually similar letters from different scripts.
For distinct namesakes, number people within each name, ordered by
account ID (endpoint ID when no account is known). Devices on one
account share a number for that name. Without a name, show **Unnamed
member**, **This device** or **Other device**. The numbers are local
to the current view. Keep the full signing ID available from the message.
Keep names in the local view only. Never use them as row or routing keys
or include them in outgoing messages.

Optional `network_sign_in` reports one outstanding sibling addition as
`{grant,endpoint,issued_ms}`. Both IDs are complete lowercase hex. The
timestamp is the signed service issuance time in Unix milliseconds.
`{"op":"recognize_sign_in","seq":42,"grant":"…"}` acknowledges only
the currently displayed grant on this installation. A stale or failed
request does not dismiss it. Follow the next snapshot for outstanding
notices. Acknowledging never authorizes a device or sends a message.

**Proposed release setup:** require [registration](personal-history.md#device-management-at-authwilkdev)
for founders and invited members alike. No local-only registration,
device admission or root removal commands. Existing verified devices
can chat when the site is unreachable. In **History sharing** distinguish
pending [always-on coverage](personal-history.md#always-on-dm-placement)
from successful delivery. Show aggregate storage pressure only to the
store owner and verified founder.

Offer **Manage devices** in account setup and on the notice. Reach
setup via **Settings → Devices & recovery → Open account setup**.
When setup is unavailable, offer **Manage devices** directly instead.
Open the fixed [account page](https://auth.wilk.dev/account#devices)
without sending any driver command or dismissing the notice. Learn the
result through the [verified directory](personal-history.md#device-management-at-authwilkdev).
The driver omits `remove_at` and rejects `remove_sign_in`. A verified
service cut retires the targeted installation with `network_read_only`
set to **This device was removed**. On surviving or new devices,
`network_replace_account_key:true` means show **Replace your account
key with your recovery code** independently of pending code changes.
Signing in or unlocking history does not clear this warning.

On a writable network, `can_set_self_name:true` indicates that this
installation holds the current account root. Send
`{"op":"set_self_name","seq":42,"name":"Sam Lee"}`. No chat or target
account is accepted. The driver rechecks the root and signs a replaceable
public name. Success confirms local persistence and echoes the exact
input as `self_name_set` on that sequence only. A concurrent name can
win after sync. Use `network_names` for display, including NFC
normalization and private labels. Preserve the draft on uncertainty;
repeating the effective name makes no new record.

New networks include `{"id":"#general","name":"General","kind":"channel","encrypted":true}`
and `default_chat:"#general"` from the invitation's signed genesis policy.
Use this default when no available conversation was saved. General posts
are encrypted, readable by all members, and retained across restarts. They
queue offline and travel only over authenticated full-generation links.
Profiles without this grant omit General and `default_chat`.
An unfamiliar signed default policy also sets `network_warning` to
request an update. An absent policy on an older profile does not.

#### Network direct messages

Optional `direct_messages:true` advertises two-account text, independently
of `network_read_only`, General and the availability of a link. With this
flag, offer every distinct account in `network_members` except the one
mapped from `local_endpoint`. A chat ID is `@` followed by the **other**
stable account ID (64 lowercase hex digits). It differs on the two sides.
Opening an empty conversation needs no command. Only threads with local
history appear in `chats`, with `kind:"dm"`, `encrypted:true` and `name`
equal to `@` followed by the current local label, self-name or first eight
account digits. Apply the usual namesake disambiguation in the client.
The flag describes support, not permission. While `network_read_only`
is present, history remains visible but `submit`, `retry` and private
sync are suspended. Local display and block changes require writable
storage. A send also requires an active, unblocked peer.

Use `submit` with `chat`, `id` and nonblank `text` (at most 16,384 UTF-8
bytes). The client ID is nonblank, colon-free, at most 256 UTF-8 bytes
and unique per author device **within this chat**. `reply` may only be
null; the driver supplies the timestamp. No replies, reactions or edits.
Use `retry` with `chat`
and the original `id` to wake delivery without signing another event.
Use `displayed` with `chat` and `event_id` for a local read point.
No read receipts are sent. Normal message rows have stable `event_id`s;
order by signed creation milliseconds then event ID. The time does not
prove delivery, identity or eligibility. The writing device shows `queued`
until one recipient device acknowledges durable acceptance, then `sent`
and `peer:true`. A copy on another author device shows the original
endpoint, `received` and `already_displayed:true`; it is not a receipt.
If the original signing grant is retired or the recipient removed, an
unacknowledged row shows `status:"rejected"`, `undeliverable:true` and
a `reason`. Do not offer retry. The original may have arrived before an
acknowledgment was lost. Never sign a replacement on the user's behalf.

With `direct_messages:true` and `direct_files:true`, a writable, unblocked
DM also accepts [private file offers](files.md#direct-messages), including
as its first message. Use `file` with `action:{"op":"offer","chat":"@…",
"id":"…","path":"…"}`. The client ID shares the text namespace. Apply
the same first-send courier choice; couriers carry only the signed offer.
For subsequent actions use the exact local chat, sender endpoint and
signed event ID from the card. Neither public `file_offer_chats` nor
Watch, folder or General permissions authorize a private file.

`blocked_accounts` lists effective blocked stable account IDs, without `@`.
The optional `pending_blocks` subset marks temporary restrictions pending
verification of another installation's view. Report changes to this subset
even when the account is already blocked after reset: an individual
unblock must wait for inspection of that account. A new push waits for
the restriction to lift before it can be admitted and counted as unread.
Send `{"op":"set_dm_block","seq":42,"account":"…","blocked":true}`
or `false` to resume. An unblock must echo the reviewed snapshot's
opaque `block_review` as `review`; refresh on refusal. This device stops accepting new direct messages
from that account and stops sending to it. Existing history remains.
Blocking does not close the public link. The [account-private block
transition](conversation-states.md#account-private-blocks-proposed)
propagates signed decisions to this account's other installations as
they sync. Legacy readers have only this device's local settings and
must pause on the required migration record.
The normal capability probe stays available. A new blocked push parks
without a reply, just like a push waiting for unread capacity. No block
reason or false acceptance is sent. A sender can notice a lack of
progress. Only excess concurrent requests can get a transport-queue
deferral; that check is independent of the block list.

**Private delivery.** On an authenticated full link only, after sending
controls, probe `{"direct_sync":true}` independently of any messages.
Only `{"direct_ready":true}` enables pushes in that direction. Use one
JSON stream per operation as in [public sync](#public-network-sync).
`{"direct_text":"…"}` carries lowercase hex of one signed `directText`
record (at most 20 KiB before hex encoding), confidential on the encrypted
endpoint-to-endpoint connection. There is no public inventory, channel key,
archive or text-mode fallback. Only the original
author device can push, to active devices on **either** account, including
later additions. Delivery needs a direct authenticated link to each such
device, possibly via an Iroh transport relay. Copies do not forward.

**Private block sync.** On a full connection between two current
installations of the same stable account, after sending current controls,
use a separate `block_sync` request and `block_reply` response. Never
combine either with a text probe. The payload is one operation name or
a one-key object with its argument or ordered argument tuple. IDs are
32-byte arrays; signed records are lowercase hex, at most 20 KiB before
encoding. Unknown requirements fail closed.

| Request | Response |
| --- | --- |
| `"probe"` | `{"challenge":nonce}` for this connection and pass only. Non-siblings receive the ordinary unsupported response. |
| `{"view":signedView}` | `{"page":[viewID,0]}` or `{"committed":viewID}` for an already held graph with no coverage change. |
| `{"page":[viewID,offset,ids]}` | Send the next 128 IDs or all remaining IDs. `{"want":[viewID,index]}` requests one missing statement within this page. `{"page":[viewID,nextOffset]}` advances after the whole page. |
| `{"statement":[viewID,index,revision,device,signedDecision]}` | Next `want` or `page` after verifying ID, scope, signature and ancestry. |
| `{"finish":viewID}` at the exact count | `{"committed":viewID}` only after verifying and committing the complete union. |
| `"limit"` after a challenge | `"history_limit"`; `"staging_limit"` reports insufficient import space. `"deferred"` stops an invalid or interrupted pass. |

Local `block_sync` snapshot state is `pending`, `partial` (see the
warning), or `mirrored` after receiving each current sibling's complete
view and its receipt for our current graph **and coverage**. It does not establish
bootstrap coverage. Omit it on accounts
without siblings. A new connection needs a new receipt.

`block_coverage` is `baseline` for established account coverage, `legacy`
for a complete local migration awaiting sibling contributions, or `partial`
for a device without either proof. With `direct_state:"checking_blocks"`,
keep public chat and private policy exchange active. Omit `direct_messages`
and hold DM, mirror, courier and voice work. Permit an explicit block, but
not an unblock. A verified legacy contributor keeps ordinary service.

While checking, `block_sources` maps each other active installation
of this account to `checking` (a live incoming pass from probe through
commit), `unavailable` (no usable link, idle or deferred exchange), `unsupported`
(the probe was refused), or `incomplete` (a limit or a completed view
that could not establish a baseline). A new incoming pass takes
precedence over a prior failure. A connection or our outgoing pass
alone cannot promise a reciprocal probe. This is local session state, not
evidence. A missing or unknown status is not proof of unavailability.
Offer partial recovery only if no source is checking and every sibling
is known unable to supply a baseline now, including the case of no
siblings. Recheck availability at confirmation, not on journal replay.

For each checking sibling, `block_waits` maps its endpoint to an
opaque 32-byte hex token for the incoming pass. Only while checking
may `{"op":"stop_block_wait","seq":42,"endpoint":"…","wait":"…"}`
cancel that exact pass. Recheck membership, link and token. Discard
the candidate, retaining verified positive gates as on interruption.
Report this source as unavailable and defer further incoming passes on
this connection, even across control refreshes. A new connection starts
normally. This local action changes neither the journal nor coverage and
does not authorize continuing, unblocking or accepting messages.

After confirmation, `{"op":"continue_dm_recovery","seq":43,"review":"…"}`
switches from checking to `block_recovery:"partial"` with a local
default restriction. `blocked_after_reset` is the subset of
`blocked_accounts` held by a recovery fence without a verified block.
These fences do not enter sibling views. A returned, current sibling's
matching complete baseline enables `block_return` with a `view` ID and
the exact `unblock` and `keep` account lists. To accept the reviewed
groups, send `{"op":"apply_dm_baseline","seq":44,"review":"…","view":"…"}`.
The source, view, graph, roster and recovery state must still match.
Success ends the default restriction for new admissions. Neither late
views nor imported unblocks remove local fences automatically.

**Courier settings.** Storage for others defaults off on each installation.
`{"op":"set_courier","seq":17,"bytes":16777216}` sets the opaque
payload budget up to 256 MiB; zero opts out and clears the local spool.
Nonzero reductions below usage fail. `{"op":"use_couriers","seq":18,
"enabled":false}` independently opts out of sending offline copies
(default on). Both settings are private to this network profile.
The network snapshot reports `courier_bytes`, `courier_used` (one
shared ciphertext plus 1 KiB reserved per destination ticket, or a
1 KiB replay marker), and `use_couriers`. Missing usage means storage
is unavailable, not that the spool is empty. A storage warning does
not grant permission to discard damaged files. Explicit opt-out
persists before deletion; interrupted cleanup resumes on reopen.
Quarantine up to eight files that fail local authentication and report
skipped files. Quarantine is outside the payload budget. With storage
enabled, `{"op":"discard_damaged_couriers","seq":19}` removes those
quarantined copies and invalid or oversized group files, preserving
authenticated copies and unknown files. An authenticated but unsupported
group pauses storage: update, or explicitly opt out to purge all groups.
A missing or rolled-back spool file is undetectable:
custody may be lost or a taken ticket offered again. The original
direct queue and recipient deduplication remain authoritative. The
client records first-use disclosure per profile with `disclosed:true`
on `use_couriers`. This sets the durable `couriers_disclosed` flag
independently of the switch value. Until both flags are true, the
peer neither prepares nor releases courier deposits, even for earlier
queued messages. Direct sync and pickup remain available.
Optional `courier_warning:true`
identifies storage problems without parsing warning text.
Only active third-party members on full links can carry new deposits.
Historical [operator](blind-holder.md) exposures remain charged but
never contribute to the current deposit count or authorize a retry.
There is no operator lane or live holder status.

See [offline delivery](direct-courier.md) for the separate sealed
transfer and pickup states.

The optional full-link courier lane probes after controls with
`{"courier_sync":false}`. Its `{"courier_ready":true}` reply enables
transfers; each boolean independently advertises storage on the device
that sent it. False supports pickup but declines storage. Each
`courier_deposit` or `courier_offer` string holds lowercase hex of a
big-endian u16 ticket length, canonical ticket (1–1024 bytes), then
the sealed body. Keep one outgoing transfer outstanding; the incoming
lane has one processing slot plus one bounded waiting slot.
`{"courier":"stored"}` confirms storage only. `full` refuses storage;
`later` defers and `refused` permanently declines that transfer.
`park` skips the offered writer on this link until readiness; `taken`
releases the addressed copy without distinguishing blocked custody.
Neither response goes back to the author.

Only the recipient's own `direct_text` reply can confirm courier delivery:
`{"result":"accepted","via_courier":true}` when this device first
committed the text on pickup. Omit the flag for ordinary direct delivery
and author mirrors. The sender records the first recipient's path in
the same private commit as the acceptance. `via_courier:true` on a sent
row is for delivery details only. Later acceptances never change it.
Pending outgoing rows may carry `courier:{"state":"deposited","count":1,
"until_ms":1800000000000}`. Count distinct acknowledged endpoints
(one or two) with no known loss. This records a past deposit; it is
not evidence that the copy is still held. `expired` and `unavailable`
have count zero. Recipient acceptance or rejection replaces this detail.

Use the signed record format with fields
`[network, genesisID, senderStable, recipientStable, authorRevision,
admissionID, authorDeviceID, createdMs, clientID, text, requires,
extensions]`. Sign with the certified author device key. Check the exact
network, genesis, admission path and grant against the pinned roster,
the authenticated source against that device and the local account against
the signed participants. Require distinct active accounts. Revalidate on
every admission, including duplicates; deduplicate by statement ID.
The optional signed extension triple `run` (16 bytes), `seq` (positive
u64) and `prev` (null at one, else the previous statement ID) describes
one author's numbering run in one DM. Missing or malformed hints make
no ordering claim. See [direct message gaps](conversation-states.md#direct-message-gaps-proposed).
In snapshots a real DM row can carry `direct_gap:{"missing":N}` (1–255),
`{"unavailable":true}` or `{"conflict":true}` for a notice before this
row. This is independent of `gap` placeholders and never changes the
message's identity, ordering, delivery or display status.

Reply with the ordinary acceptance only after persistence. Keep one push
outstanding per link direction. For each remote sender account on this
installation allow 128 unread messages and 512 KiB unread text, and pace
bursts above 16 new messages at ten per second. At capacity or while
blocked, park the request until capacity, unblock or disconnect. Display
updates this device immediately. Return its admission credit only at the
next strictly later 30-second boundary with a random per-session phase, never by sending
a display notification. A sender at the limit can infer when capacity
returns at that resolution. Reopening restores actual unread state and
a fresh burst. Public sync continues. On reconnect the original sender
resumes from durable per-endpoint acknowledgments.
Deferral or rejection skips just that statement for this pass, not later
work. After each new controls pass, repeat the capability probe even if
there are no outgoing messages. Either side's renewed readiness triggers
a fresh scan for unacknowledged statements, without polling or echoing
the other side's probe. Duplicate delivery returns the same acceptance
without consuming unread capacity or another pacing token.
When an individual push stream breaks but its connection survives,
remember the earliest interrupted position. Continue later pushes and
revisit it on the next local publish, even one racing the broken stream.
With no other work pending, request one capability probe at the end
of the interrupted pass. A successful reply rescans. Repeated stream
failures cannot keep generating probes without independent progress.
A publish can also restart an interrupted capability probe. A positive
reply grants only the controls pass that prompted it. If overlapping
pushes fill the transport queue, defer excess requests and repeat the
probe when a slot drains. A refusal is never a delivery receipt.

The retained history is the offline queue, without expiry. Private
journal extensions encrypt original signed records, delivery state,
block settings and display points with ChaCha20-Poly1305 under a separate
key derived from this installation's `network.device` secret. Each frame
authenticates the genesis and previous private tip. On SQLite, wait for
the FULL commit and independent profile checkpoint covering the entire
input before acknowledging. On legacy profiles keep the separately
sealed `network.direct-head` with `network.head` and its selected journal.
Only acknowledge after publishing both heads. See [private commit
recovery](conversation-states.md#authenticating-the-private-journal).
This catches accidental damage and incomplete copies, not coordinated
rollback of the profile. Earlier unchained trial frames fail closed.
New encrypted payloads contain a JSON object with `critical`, `requires`
and a single-operation `record`. Before the first signed block change,
commit a critical `account_blocks` barrier naming the stable owner.
From that frame onward require `account-blocks` and include a sealed
`block_effect` on every frame. `unchanged` gives the current root;
`changed` binds the before and after roots, target, signer revision,
device and exact signed bytes. An `account_block` operation references
the statement ID. Never accept another legacy `block` after the barrier.
Until each final legacy block has its own signed decision, retain its
restriction from the verified prefix and resume migration before edits.
Establish the barrier before new private traffic. Only recognized private
history before it, or a `signup` frontier sealed at first initialization
and verified against the original device certificate, can prove a local
contribution. A replacement journal starts with a sealed empty head.
Keeping the device key does not qualify that journal for signup.
Before the very first private append, seal `first-frame\0` followed by
the exact intended first tip instead of a zero-tip head. Only an empty
chain (initialization may resume) or the matching single frame (settle
that tip before writing) can satisfy this witness.
Seal a critical `block_baseline` with the stable owner, exact control
frontier and basis (`signup`, `contributors` or `{"sibling":deviceID}`)
and an unchanged effect before serving a baseline. Replay checks the
basis against the authenticated roster at that frontier and the preceding
migration and view records. Pair approval seals a sole signup's baseline
under the profile lock before publishing the second grant.

Critical `block_recovery` binds the local owner, control frontier and
reviewed state with an unchanged effect. An explicit individual unblock
under a fence uses `block_resolve` in place of `account_block` only for
the final signed decision. Critical `block_apply` binds the reviewed
state, frontier and exact signed sibling proof with an unchanged effect.
Recheck the historical source and merged root and derive the exceptions
from that historical roster, never today's membership.

A sibling import starts with critical `block_import` (both historical
grant paths and the exact signed `directBlockView`). In the writer's
parent-first order, `block_known` reuses up to 128 existing IDs and
`account_block` adds one missing decision. `block_import_end` names the
verified view ID. Reconstruct its closure and check the count and root
independently of the union. Never release custody on an intermediate
unblock. Record stronger coverage per certified writer even with an
unchanged graph: reuse the verified IDs with `block_known`, or just
begin and end for an empty graph. A partial view cannot lower a recorded
baseline. These frames publish in one journal batch. While publishing,
the sealed private head contains `block-import` followed by NUL, the
prior tip, final tip and view ID (32 bytes each). Only the two exact
selections described in [sibling exchange](conversation-states.md#sibling-exchange-and-adoption-proposed)
can settle the witness. Normal heads contain just the 32-byte tip.

Retain unknown details verbatim and
warn; skip unsupported optional operations. When `direct_state` is
`paused_unsupported`, update Lalia and reopen the profile. When it is
`damaged`, check storage and reopen before restoring a matching backup. In both
cases the original files stay in place, `direct_messages` is absent and
both private delivery and voice are paused. Protect the whole profile:
anyone with that secret and journal
can read the copies. Removal or device revocation stops further delivery
on informed devices; a critical pause also suspends private sync. Neither
withdraws already accepted text nor rotates away the local decryption
key. Private heads do not enter public removal proofs. Disconnected
devices can act on stale authority until they learn the change.

#### Member-created channels

New network snapshots advertise `native_channels:true`. An explicit
`false` keeps the directory and history readable while the local General
writer is paused. Older networks need the founder's signed
`generalChannels` grant. The usual read-only
restrictions apply. Send a bare single-line name (up to 128 UTF-8 bytes):

```json
{"op":"create_channel","seq":2,"id":"channel-1","name":"Book club"}
```

The response's `created_channel` is the new entry's `id` in `chats`:
`#native-` followed by the 64 lowercase hex digits of the signed creation
event. Use the same operation ID and name after a lost answer. Names
are labels, including the leading `#` in the directory. Equal labels get
distinguishing suffixes. Neither a label nor an operation ID is a route.
Omit surrounding whitespace, leading `#` or `@`, controls and directional
formatting marks. General, Safe mode, safe-mode and the `native-` and
`discord-` prefixes are reserved, ignoring case. For new creations the
writer also checks Unicode compatibility spellings (NFKC, lowercase,
ignoring default-ignorable characters). Display collisions get suffixes;
the comparison key never replaces a signed name or selects a destination.
For non-ASCII native and Discord channel titles the optional `search_key`
in `chats` applies that comparison to the final displayed name, including
the `#` and any distinguishing suffix. Show these extra search results
after literal matches. A match on this key alone requires explicit selection.
When a native title is qualified, `creation_key` gives the comparison
key of the original bare name for duplicate warnings. Do not strip
suffixes from displayed names: the creator may have typed one literally.

Use the exact chat ID with `submit`, `displayed`, `retry` and
[`file`](files.md#public-channel-posts). `submit` takes plain text.
A post's client ID is committed to its original scope;
changing the scope on retry fails. No channel creation or post is shown
in General. Each channel records its own displayed positions.
If the signed channel creation is readable locally but its sender grant
is missing, posting and retries require repair first.

#### Local history search

On a selected SQLite peer, `{"op":"history-search","seq":7,
"chat":"#general","literal":"plum"}` replaces the current search. Use
General, a native channel or one exact Discord source. The peer matches
a case-sensitive substring (1–256 UTF-8 bytes), never placeholder text.
This local command sends no receipt and does not enter command recall.

`history_search` on each snapshot is the **current page**, not an append
event. `generation` identifies the search, `chat` its scope and `hits`
its newest-first event IDs (Discord: full `discord:guild:channel:message`
row IDs). `checked` and `unavailable` are cumulative. `total`, if present,
is the number of positions at the original upper bound, including gaps
and tombstones. Show “Searched X of Y” even for zero-hit progress. Newer
posts do not increase Y. For `coverage:more`
send `{"op":"history-search","seq":8,"more":"<next>"}` with the single-use
`next` token, even on a zero-hit page. `partial` means some evidence was
unavailable; only `complete` establishes exhaustion with full coverage.
Cancel with `{"op":"history-search","seq":9,"cancel":"<generation>"}`.
Both tokens are opaque 64-digit lowercase hex strings.

Discard **all** results on absence, generation change or disconnection,
including after exhaustion. A push can invalidate a buffered result
before it is displayed. Resolve text from the current authorized rows;
never cache a previous body. See [search transitions](storage-sqlite.md).

#### Local pane restart

| Transition | Local action |
| --- | --- |
| Selected chat opens | `pane_layout: null` offers checkpointing without a saved choice. An object supplies the previous visible columns and focused chat. Absence means unsupported, held or protected. Use only chats in the current directory. |
| Empty window, before manual navigation | Restore available panes together in layout order. Prefer saved focus, then the first available pane. Refit the strip to this window. Subscribe to visible sources in focus order. Keep the ordinary initial-chat choice if no saved pane is available. |
| Partial directory | Keep available panes usable. Typing or sending fixes focus in that pane while the remaining saved panes load. Manual navigation or layout changes cancel pending restoration. Never move a draft, infer permission, mark a row read or send a command on the strength of a hint. |
| Scrollback | Match the exact event or Discord row in that chat before restoring its viewport offset. Missing anchors fall back to the current page. Reading bookmarks remain independent. |
| Previously following | If newer messages arrived, align the last displayed event with the bottom of the viewport. Preserve unread messages until the reader reaches them. For Discord reopen through the saved last snowflake even when it was the newest at close. Follow live only when nothing newer exists. |
| Clean close | Before EOF the UI sends one private `{"op":"pane-layout","database":…,"layout":…}` line without a sequence or reply. The selected writer checkpoints it alongside display bookmarks. No per-scroll writes. A stale database, missing command, invalid layout or unsupported saved field leaves the previous setting intact. |

The Linux process client opts into early display with `LALIA_OPENING_PANES=1`.
These private lines precede the first ordinary snapshot. They never answer
a command, open drafts, advance a receipt or authorize a send.

| Opening | Action |
| --- | --- |
| Clean member selection | After checking the independent floors, witness, roster and access, read `display.panes`. Visit focus first, then the remaining visible chats in layout order. With no saved choice try General. |
| General | Read through the exact `(depth,event)` in `display.general`, even with more than 100 unread. For an explicit scroll offset reopen the addressed event and include subsequent rows instead. A missing proof or anchor defers that pane to replay. |
| Discord | Require the saved source and inclusive end under the current settled coverage. No unverified directory entries, links, custody or search results. |
| Verified page | Immediately flush a private `opening_pane` update for that chat, bound to network, device and selected database. Do not wait for the next read. A page is at most 100 rows; missing panes are loading. |
| Opening read fails | Omit the failed page or the whole preview. A malformed display update discards the preview; a mixed command or changed writer identity is a protocol error. Only the ordinary open decides whether to recover. A broken output pipe stops publication. A disk refusal before the ordinary snapshot retains its specific exit status, even after a preview. |
| Recovery, failure or ordinary snapshot | Discard the display-only view. Recovery choices remain available until the ordinary snapshot identifies the writer. Only ordinary snapshots can start draft restore and command processing. |

`layout` is `{focus,panes}`. `focus` names a pane. `panes` contains up to
32 unique chats in strip order, each `{chat,column,weight,selected}`.
Columns start at zero and have one to three items, one selected per
column (including the focused item). Optional `anchor:{id,top}` gives
the first visible signed event ID or Discord row ID and its signed
logical-pixel offset. Never include bodies, visit history or draft text.

#### Discord windows

`{"op":"snapshot","seq":1,"discord_channels":[]}` opts the local session
into a directory of verified [Discord imports](../bridge/README.md).
Replace the list with up to 32 visible chat IDs on each change of view.
The choice persists across pushes and ordinary snapshots. Older drivers
omit the response field and show aggregate history in General.

| Visible panes change | Local subscription |
| --- | --- |
| Open, focus or reorder | Send the focused Discord source first, then remaining visible sources in layout order. A different order is a change even with the same IDs. Load in request order without changing directory order or resetting page boundaries. |
| Fold or hide | Omit hidden items. If the focused pane is not a Discord source, use layout order. An empty list keeps the directory without loading any pages. |
| Repeated or stale ID | Use the first occurrence. Skip a source absent from the verified directory. Reject malformed commands before changing any view. |

While `discord_preparing` is true, show **Preparing Discord history**.
Do not wait for the directory to enable unrelated chats. Use only the
current snapshot's verified windows. Absence or false clears the notice.

Each source in `chats` has the stable network-local ID
`#discord-<guild>-<channel>` (canonical decimal IDs), even after renaming.
The snapshot's `discord_channels` object maps each such ID to
`{count,loaded,older,newer}`. The count includes tombstones. Only loaded
windows include rows (up to 100 each) and can have non-null cursors.
Use `discord-history` with the source chat ID, direction `older` or `newer`
and the corresponding opaque cursor; `latest` omits the cursor. A cursor
cannot cross sources. Hidden windows retain their position locally.
Rows come from authorized encrypted General carriers and are displayed
only in their source chat. These channels accept no native posts.

#### General replies

`replies:true` enables replies in General when this device can write and
the network has the signed `generalReplies` grant. Omission means false.
Use a visible text post, reply or file post as the parent:

```json
{"op":"submit","seq":12,"chat":"#general","id":"a2","text":"See you there","reply":"0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"}
```

Use the parent's 64-digit lowercase hex **`event_id`**. Bind the draft
and any uncertain submission to that ID. A received General reply has
`reply_event` with this value; the paired protocol's `reply` stays null.
Resolve the excerpt and author locally by `event_id` in the same channel.
If `reply_unavailable:true` or the parent is absent, show a placeholder
beside the reply text. Recheck each snapshot. Never fall back to a row
`id`, client ID or supplied quote. A missing target or lost permission
pauses a quoted draft until restored or explicitly detached.
Two authentic posts at the same signed position can each be quoted.
Include the target's disputed order notice in the excerpt and composer;
the reply itself need not be disputed.

`reactions:true` permits changes on visible General text, reply and file posts
only. It requires a signed `generalReactions` grant for this network's
General channel and a writable local device. Never offer reactions on
gaps or in Safe mode. Preserve received reactions when sending is paused.

```json
{"op":"react","seq":11,"chat":"#general","msg":"0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef","emoji":"🎉","want":true,"opid":"change1"}
```

Use the original **`event_id`** as `msg`, not the row `id`. Set `want`
to false to remove your account's reaction. Use a fresh nonblank,
colon-free `opid` (up to 256 UTF-8 bytes) per change; retry the exact
command with a new `seq` and the original `opid`. Don't supply a member
or a timestamp. The driver signs and queues changes even when offline.
Each row's `reactions` maps keys to `{"members":["will"],"pending":true}`.
Members are stable account IDs in lowercase hex, except `"will"` for the
local account including its other devices. `pending` means this device
is waiting for a peer receipt for its current change, including a removal
with no members left. Omit empty, settled keys.

Every network includes `{"id":"#safe-mode","name":"Safe mode","kind":"channel"}`.
Require explicit selection and disclose the audience: **everyone in the
network**, with no conversation encryption. Never move a draft into this
channel or reinterpret queued work. The driver accepts the following
commands offline for either channel. Only Safe posts cross text-only routes:

```json
{"op":"snapshot","seq":1}
{"op":"submit","seq":10,"chat":"#general","id":"a1","text":"Hello"}
{"op":"submit","seq":2,"chat":"#safe-mode","id":"m1","text":"Hello"}
{"op":"retry","seq":3,"chat":"#safe-mode","id":"m1"}
{"op":"displayed","seq":4,"chat":"#safe-mode","event_id":"0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"}
```

* `snapshot` ignores window and paging arguments. Replace the view on
  each new revision. Changes to links, membership, posts, receipts and
  expiry can push snapshots.
* `submit` signs a text post. Use a fresh nonblank colon-free `id`
  (up to 256 UTF-8 bytes) and nonblank `text` (up to 16,384 UTF-8 bytes).
  Omit `reply` or set it to null for root posts and always in Safe mode.
  Extra submit fields are rejected.
  `ts` defaults to the driver's current Unix time in milliseconds and is
  part of the signed event. A successful submit confirms local storage;
  keep the draft on refusal.
* `retry` takes the original client `id` of a local post in the current
  log. It refreshes the inventory for sync rather than signing a new
  event. An unknown local message is an error.
* `file` offers, downloads, cancels, previews, opens or exports a
  [public channel attachment](files.md#general-network-files). Only offer
  files where `file_offer_chats` permits it. Follow-up commands use
  the exact chat and signed event ID from the card.
* `edit` requires a listed `docs` entry for `#general` with the exact
  document ID. Do not infer a destination from the title or list order.
  Use that device's `revision` as `base` and a fresh `edit_token`. The
  local `last_edit` confirms the saved command, not delivery. Other
  devices on the account share the text but not that token. Network
  documents do not support `doc_selection`. Keep local drafts when a
  document disappears or becomes read-only.
* When `can_create_note` is true, `{"op":"create_note","chat":"#general",
  "title":"Rehearsal","edit_token":"new-21","seq":21}` commits a new
  document starting with `# Rehearsal` and a blank line. Check the
  returned `created_note` against that reply's `docs`, token and original
  network. This does not wait for a peer. A retry with the same title
  and still-current local token returns the same ID, even if a peer
  has renamed the note. Creation is separate from
  `edit`: a stale editor cannot recreate a missing document.
* `calendar` requires a `calendar` array, possibly empty. Use the
  [calendar commands](calendar.md) in General, including the current
  `schedule_id` (lowercase signed event ID) on every action except create.
  `organizer` and `attendees[].account` are stable accounts. Each attendee
  has one `response`; `rsvp` is this account's answer. Editing retires
  replies. A refusal sets `error` and `error_kind` (e.g. `stale_revision`)
  on the command reply. `calendar_error` describes problems reading the
  calendar itself, not rejected changes.
* `displayed` takes the **`event_id` from the row**, replacing the
  example value. After painting the active log, report the last visible
  non-gap event in log order when it changes. A partially visible row
  counts; off-screen rows do not. A stale or missing event can fail.
  This advances a position in memory only. It writes nothing, signs
  nothing and sends no read receipt. On clean shutdown the driver
  atomically replaces changed bookmarks in `network.display` (Safe mode),
  `network.general.display` (General) and `network.channels.display`
  (member-created channels, keyed by creation ID). Each chat needs just
  one `(depth, event_id)` pair. A local checksum binds the file to this
  device, network and purpose. The driver derives a separate BLAKE3 key
  for bookmarks and preserves authenticated trailing fields on replacement.
  It also reads the older signed snapshots and compact checksums and
  replaces them on shutdown, including when the UI pipe closes with an
  error. After a crash the last session's advances may be lost.
  See [network UI](safe-mode-ui.md#network-sessions).

Notes, schedules and reactions travel as sealed General events. They do not create
chat rows, unread messages or display receipts. An unrecognized feature
does not authorize an editor. None of these features is available in Safe mode.

Keep the supplied order (verified posts by signed depth, then event ID).
Every row, **including a gap**, has a 64-digit lowercase hex `event_id`.
Use it to follow a position across snapshots. A late insertion can shift
indices; a gap can move, disappear or become a post with a different `id`.
Neither arrival order nor `ts` orders the log.

* Local posts have `author:"will"` and normally the client `id`. They
  are `queued` until another device confirms the full body, then `sent`
  with `peer:true`. This proves neither delivery to all members nor retention.
  Other posts are `received`, with the original signing device's endpoint
  as `author` and an `endpoint:` prefix on `id`, even through a courier.
  Reused client IDs can appear as `event:EVENT_ID` under the same prefix
  rules. `attempt` is zero; `history` and `device` are false.
* A placeholder has `id:"gap:EVENT_ID"` and `gap` set to `missing`,
  `pending`, `unsupported` or `author`. It carries empty `author` and
  `text`, null `ts` and no receipts. Despite `status:"received"` it is
  not a delivered message. Never attribute it, count it as unread or
  report it as displayed. A reference is only a hint about the missing
  event, not proof of its author or position.
* `late:true` marks a position established behind the furthest event
  already displayed on this device. Advancing that point records which
  positions were already known; scrolling back does not lower it or
  clear existing markers. Simply receiving a snapshot never advances it.
  On restart, replayed messages through the saved position form the
  settled baseline. Only subsequent insertions can earn a new badge.
  `already_displayed:true` means the message was in that baseline or
  present when the display passed its position. Do not count it as new if it
  reappears after a temporary withdrawal. A gap carries no such mark.
  `disputed:true` flags a signed General or Safe mode text where the device
  signed different posts at one position. Show both texts and warn on each, without
  marking unrelated later messages.
  `clock_skew:true` separately flags a signed time more than five minutes
  ahead of first local receipt. This is advisory only. These flags
  default to false.

## Paired profiles

With `peer.json` only, `lalia-peer PROFILE` reports the public
`local_endpoint` and `remote_endpoint` IDs in each paired snapshot,
even when registration is disabled. It starts offline with `simulated:false` and
the profile's configured directory (`#dev` by default). It accepts
`snapshot`, `submit`, `retry`, `preview`, `react`, `edit`, `doc_selection`,
the [watch commands](watch.md), [file commands](files.md),
[calendar](calendar.md), [catalog](catalog.md), [invite_create](#peer-setup)
and the registration commands below.
Configured chat IDs
are unique, nonblank UTF-8 strings of at most 1024 bytes, with no control
characters or leading or trailing whitespace. Colons are allowed.
An authenticated connection drives `online`. Local IDs cannot contain
colons. Incoming IDs are `endpoint:id`; replies use the target row's
ID exactly as shown in the local snapshot. This lets both authors
independently submit the same ID.
An unsolicited `peer` receipt means the paired endpoint saved the message.

## Files

| State | Action | Result |
| --- | --- | --- |
| Already shared | Share the same bytes as a fresh offer | New card and timeline post; the original remains independent |
| Already posted | Repeat the same offer, including a simulation sample | Show the existing post and original time. Restore the simulation card after restart. |
| Posted | Reuse the same offer key with a different filename | `conflicting_offer`; do not replace the post |

Every paired snapshot includes `file_peer`, `file_max_bytes`, `files`
and `file_offer_chats`. The latter lists chat IDs where a local offer
is supported, including while offline. It is empty when the file book
could not be opened. Older drivers omit it. Check `file_pending` separately
before starting work.
Join `rows[].file` or `extra[].file` to a card by chat, sender and offer
ID. A matching card carries the local `post_id` and `ts` even outside
the subscribed window. Use this ID verbatim: legacy collisions can
require a fallback ID. [Folder review](library.md) uses `library`.
Local `file` commands echo `seq` on completion. Until then, `file_pending`
identifies the local disk command and its card (`chat`, `sender`, `id`)
and reports `phase` (`copying`,
`verifying` or `finishing`), `bytes` and `total` (null until known).
Progress is coalesced and arrives unsolicited, as do remote offers.
`cancel_pending` targets the original `seq`; after acknowledgment,
`cancelling:true` appears in `file_pending` and repeats succeed until
the original `file_cancelled` result. `finishing` is uncancellable
(`stale_pending`); an accepted export can finish even after shutdown.
Wait for the original result before starting another disk command
(`file_busy`). Successful `open` returns `file_path` and, on Unix, `file_stamp`
only in that response. `error_kind` and `error` report command failures;
`file_error` can also warn about storage independently of a successful
command. `file_post_failed` persists while any outgoing card lacks its
post, unless another file error takes precedence. Check each outgoing
card for a missing `post_id` even when a different error is present.
A rejected post remains linked and sets `post_rejected:true` on that
card only; show its row's `reason`
without resubmitting the offer. An incoming card can arrive before its
post without a warning. See [paired files](files.md) and the
[file simulator](sim-files.md).

## Calendar and catalog

Paired snapshots include a `calendar` array and a `catalog` page.
Commands echo `seq`. Success confirms a local commit; a remote change
pushes an unsolicited snapshot. Rejections set `error` and `error_kind`.
If the other side refuses or cannot save a publication, the sender
gets `calendar_handoff_failed` or `catalog_handoff_failed` without a
`seq`. The local record remains eligible for replay on reconnect.
If a snapshot cannot be opened, only that feature is disabled: its view
is null and `calendar_error` or `catalog_error` is `storage`.

Each authenticated full chat connection replays the current local
contributions, including cancellations and unlistings. Each record uses
its own JSON exchange (`{"calendar":…}` or `{"catalog":…}`, at most
64 KiB including the wrapper). The receiver checks the current connection and
chat, derives authorship from the authenticated endpoint, and accepts a
change only after saving it. Duplicates push a snapshot only if the
local view changes, as when an invitation releases a waiting answer.
Neither feature scans a private folder or publishes files.

[Calendar rows](calendar.md) have three optional boolean flags (absent
means false). These describe local state, not fields sent to the peer:

* `rsvp_unsupported`: the answer is opaque. `rsvp` is null. Unlike an
  `unsupported` invitation, this leaves the schedule and the organizer's
  controls available. The guest cannot overwrite the unreadable answer.
* `rsvp_waiting`: on opening a saved calendar and on each connection,
  the guest holds the answer until the authenticated organizer repeats
  the identical invitation. `rsvp` retains a readable choice; an opaque
  choice can be both waiting and unsupported. Missing or unreadable
  envelopes do not release it. Replay or a fresh answer clears the flag
  without implying delivery.
* `rsvp_reset`: a changed invitation retired the guest's previous answer.
  `rsvp` is null. The reminder survives further edits and restarts until
  a new answer or cancellation. Editing a never-answered invitation
  does not set it.

## Metadata handoff failures

For files, calendar and catalog, a successful command confirms local state.
A later `file_handoff_failed`, `calendar_handoff_failed` or
`catalog_handoff_failed` notice has `seq:null` and identifies the attempted
control in `handoff`, for example:

```json
{"op":"approve","chat":"#dev","id":"f1","failure":{"reason":"unsupported","lease":1}}
```

Show `row.handoff_errors[op]` on the affected row even after the notice
has passed. Its value is the `failure` object. A missing entry means no
known failure, not confirmed delivery. The operation identifies direction:
`offer`, `approve`, `event` and `catalog` concern local records; `retention`
and `rsvp` answer the peer's records.

| `reason` | Next step before reconnecting to retry |
| --- | --- |
| `unsupported` | Check peer versions. The receiver reported an unsupported or oversized envelope. |
| `rejected` | Check the paired endpoints, allowed chats and record identity. |
| `deferred` | Ask the peer to check storage and reopen its profile. |
| `unconfirmed` | The stream failed or the acknowledgment was unreadable. Check connectivity. |

Diagnostics are local to this driver process. They survive other commands,
disconnection and replay. For each current operation the last failure
remains visible while a replacement is in flight; only acceptance of the
latest attempt on the current connection clears it. Retired operations
(for example an answer invalidated by a reschedule) no longer apply.
Reopening the driver rebuilds diagnostics from fresh exchanges.

Replay reports the first changed failure per feature and coalesces further
changes into a closing snapshot. Identical results and ordinary successes
need no notice. Read the rows rather than counting notices. No diagnostic
itself initiates another send.

## Shared playback

Every paired snapshot carries `watch_chats` (locally eligible conversation
IDs in directory order, even offline), `watch_stream` (`offline`, `negotiating` or
`ready`), `watch_available` (ready), `watch_can_retry` and `watch` (null
or a [room view](watch.md)). The view's optional `play_from_ms` hints
where a moving target started; ignore it if absent or invalid. It never
replaces `group_position_ms` for readiness. Invitations allow 1–64 chats; hand-written
profiles require a nonempty list but have no separate count limit.
During negotiation the viewer can `abandon`
watch without closing chat. Commands are at
most 32 KiB per line. A local action completes with its `seq`; a network
action first produces an unsolicited pending snapshot and completes with
its `seq` on reply or interruption. Watch failures set top-level `error`
and `error_kind` to the same code. Failures without a `seq` are notices.
Remote changes, stream readiness and interruptions also push unsolicited
snapshots. A failed watch stream leaves chat available.

## Profile registration

For `lalia-core`, see [simulated registration](sim-account.md).
Network sessions have no registration origin or `account` view. Registration
commands there report `registration_unconfigured`. A registry account hint
cannot establish network membership.

Set the optional `registration_origin` in `peer.json` to a trusted canonical
HTTPS origin such as `https://auth.example.org` (no credentials, trailing
slash, path, query or fragment). The local client cannot choose or override
it. When configured, **every** paired snapshot includes `account`. Check
status once on startup, even when a cached registration is available.
Without a cached account the first state looks like this:

```json
{"origin":"https://auth.example.org","endpoint":"445d8349eac884b12b1ecd103f94285f052431602522dd413f87c22306f6c0a9","state":"unknown"}
```

Otherwise snapshots omit `account`; registration commands on an unconfigured
peer fail with top-level `error:"registration_unconfigured"`.

```json
{"op":"register_begin","seq":10}
{"op":"register_status","seq":11}
{"op":"register_finish","code":"01234567","seq":12}
{"op":"register_cancel","seq":13}
```

Each command produces one fresh snapshot with the original `seq` when the
request completes. Wait for it before the next registration command. Chat
and other snapshots continue in the meantime and can overtake that reply.
A concurrent request gets `registration_busy` immediately. The exception
is `register_cancel`: abort the outstanding request, reply to **its** `seq`
with `registration_cancelled`, then acknowledge the cancel's own `seq`
successfully. If nothing is in flight, only the cancel acknowledgment is
sent. EOF aborts outstanding work without waiting for a network reply.
Neither cancellation nor EOF undoes a server action. A finish may have
completed at the registry or updated the cache just as it was cancelled.
Use `register_status` after cancellation or uncertain delivery. There is
no automatic retry or polling.

* `unknown` means no registration state is available yet. Check with
  `register_status`.
* `unregistered` means no active registration is known. A status check
  finding no attempt from `unknown`, `unregistered` or `registered` succeeds
  in this state. Use `register_begin` to start.
* `pending` on `register_begin` includes a private `account.browser_url`
  **only on that reply**. It is exactly the trusted origin followed by
  `/register/open#ticket=` (also accepting legacy `/register/open?ticket=`)
  and 64 lowercase hex digits. Open it in the system browser. Check the entire
  endpoint against your own device before confirming. Use `register_status`
  on return, or go directly to `register_finish` if you already have the
  code. Repeat `register_begin` if the link was lost. Until expiry this
  returns the same ticket and `pending`, without extending its lifetime
  or resetting a live code or its guess count. A status check will show
  `code_required` again. Finishing before confirmation returns
  `code_unavailable`; the browser can still confirm that pending attempt.
* `code_required` means submit the browser code via `register_finish` as a
  string of exactly eight ASCII digits including leading zeros. Malformed
  codes fail locally with `invalid_code_format`. `invalid_code` allows another
  guess. Only a signed finish can bind a new device.
* `retry` means start again with `register_begin`, subject to the recovery
  instructions below.
* `registered` includes `account.account_id`, an opaque identifier of 1–128
  ASCII letters, digits, `_` or `-`. It is not a Discord ID. On restart
  the last registered ID is available offline with `account.cached:true`.
  This is a display hint, not evidence of authorization. A fresh confirmation
  omits `cached`. Removal or suspension clears the stored ID when detected.

Registration failures appear once on the correlated snapshot. Top-level
`error` and `error_kind` contain the same code as `account.error` (the
`account` object is absent when unconfigured). The closed set is:

| Code | State after error | Recovery |
| --- | --- | --- |
| `invalid seq` | unchanged | Send a nonnegative integer `seq`; the rejected command has `seq:null`. Viewer commands (`op:"watch"`) report `invalid_command` instead. |
| `registration_unconfigured` | absent | Configure a trusted `registration_origin` and restart. |
| `registration_busy` | unchanged | Wait for the outstanding reply or cancel it. |
| `registration_cancelled` | unchanged | Check status before resuming. |
| `invalid_code_format` | unchanged | Enter exactly eight ASCII digits as a string. |
| `invalid_code` | `code_required` | Check the code and try again. |
| `code_exhausted`, `code_unavailable`, `unknown_attempt` | `retry` | Begin again. A missing attempt on an initial status check succeeds as above. |
| `attempt_taken` | `retry` | Another key owns that attempt. The peer has replaced it locally; begin again. |
| `attempt_in_progress` | `retry` | Resume from the original profile or wait for its attempt to expire before beginning again. |
| `account_disabled` | `unregistered` | Contact the operator before retrying. |
| `rate_limited` | unchanged | Wait at least `account.retry_after` seconds before retrying. This optional integer appears only on this reply when HTTP 429 includes a single valid delay (0–4294967295 seconds). If absent, try later. |
| `overloaded`, `server_error` | unchanged | Try status later; the registry is busy or unavailable. |
| `transport_error` | unchanged | Check connectivity and TLS, then check status. |
| `clock_error`, `clock_skew` | unchanged | Correct the device clock before retrying. |
| `wrong_origin` | unchanged | Verify the trusted origin with the operator and correct the configuration. |
| `invalid_request`, `invalid_proof`, `invalid_response` | unchanged | Check client/server compatibility, profile and origin with the operator before retrying. |
| `client_error` | unchanged | Check the local HTTPS client configuration and restart. |
| `attempt_storage_error` | unchanged | Check profile permissions, free space and file integrity, then check status. |
| `account_storage_error` | `unknown` | Repair local storage, then check status before proceeding. |

Transport and server failures preserve the last state. Never log commands,
browser URLs or codes. The profile stores its identity and, per trusted
origin and endpoint key, a random attempt and the last registered account
ID. Registration never enters the chat journal or travels to the paired peer.

## Chat snapshots

This section and [validation and replay](#validation-and-replay) describe
the simulator and paired driver. For a `network_id` use the
[network snapshot rules](#network-snapshots) instead.

Every paired snapshot, even offline or paged, advertises `reactions:true`
at the top level. On a peer, offer `react` only when this boolean is true
and the post is not `rejected`. Older peers omit the flag. The simulator
also omits it and accepts `react` on all rows via `simulated:true`.
In paired mode a reaction is pending until the peer acknowledges its
latest value. Reversing an unsent change cancels it. If an earlier value
may have reached the peer, even a removal must be acknowledged.

Each input produces a snapshot (full by default). Network events may also produce
unsolicited snapshots. `rev` increases from 1 within the process, including
errors and no-ops. `seq` echoes the caller's optional nonnegative integer
(null if absent, invalid, unparseable or unsolicited). A lone surrogate
in a string rejects the command but preserves a readable top-level `seq`.
The Rust drivers accept unsigned 64-bit `seq`; use 0 through 2⁶³−1 on
native Dart and at most 2⁵³−1 on the web. Always send `seq`
to correlate errors as well as successes. A command's `error` describes
only that command, even without `seq`. Unsolicited notices appear once
in `error` with `seq:null` and do not resolve any pending command.

Drivers emit snapshots in revision order. Use a fresh `seq` for each
request on a connection. As a defensive measure the UI can settle a
still-outstanding request when a newer view overtakes its receipt. Only
the matching receipt can report the command's outcome. A late receipt
cannot replace the view, restore superseded permissions or trigger the
same operation twice. Use `seq` and the command error, the outgoing
row as evidence of a submitted post, and the document's `last_edit` as
evidence of an accepted edit. Judge calendar and file actions against
the latest view. A [folder review](library.md#review) needs both the
measurement receipt and the worker's completion.

When a save fails, the failing snapshot reports the reason in `error`
and in an optional top-level string `storage_error`. Every subsequent
snapshot in this process, including history pages and unsolicited updates,
carries the latest `storage_error` until a durable write succeeds. That
write's snapshot omits the field. Queries, no-ops, disconnects and failed
retries do not clear it. Show `storage_error` independently of the current
command's result; a successful query can have `error:null` and a storage
warning. Validation errors and reaction refusals do not set `storage_error`.

Except for Safe mode submits and the strict
[setup and invitation commands](#peer-setup), unknown
fields in commands are ignored; unknown operations and malformed inputs
return an error without changing state. The app can ignore new snapshot
fields. It never writes snapshots back.
The core writes every field shown below, null included. A reader takes an
absent `seq`, `error`, `reply`, `ts` or `reason` as null and an absent
`simulated` as false. A row omits `preview` until metadata is attached.
Any other absent field in the example response makes the snapshot invalid.

```json
{"op":"snapshot","seq":1}
{"op":"submit","chat":"#dev","id":"m42","text":"hi","reply":null,"seq":2}
{"op":"online","value":true}
{"op":"timeout","chat":"#dev","id":"m42","attempt":1}
{"op":"retry","chat":"#dev","id":"m42"}
{"op":"receipt","chat":"#dev","id":"m42","kind":"peer"}
{"op":"incoming","chat":"@mira","id":"m43","author":"mira","text":"Need a lift?","reply":null}
{"op":"react","chat":"@mira","msg":"m43","emoji":"❤️","want":true,"opid":"r1"}
{"op":"reacted","chat":"@mira","msg":"m43","emoji":"❤️","member":"mira","want":true,"opid":"r2"}
{"op":"submit","chat":"#dev","id":"m44","text":"See https://example.org/"}
{"op":"preview","chat":"#dev","id":"m44","url":"https://example.org/","title":"Example","description":"A site"}
```

Example response to the first submit (directory abbreviated):

```json
{"rev":2,"seq":2,"error":null,"online":false,"simulated":true,"chats":[{"id":"#dev","name":"#dev","kind":"channel"},{"id":"@mira","name":"@mira","kind":"dm"}],"rows":[{"chat":"#dev","id":"m42","author":"will","text":"hi","reply":null,"ts":null,"status":"queued","attempt":0,"reason":null,"peer":false,"history":false,"device":false,"reactions":{}}]}
```

* Chat IDs are opaque. The directory follows wireframe order, omitting
  rooms. Message IDs are caller-supplied unique strings. Rows keep first
  appearance order. Replaying a `(chat,id)` with the same payload is a
  no-op; a conflicting payload is an error. `reply` is optional and names
  a message in that chat. Unknown chats, missing reaction or reply targets
  and other missing row references are errors. Optional `ts` on submit or
  incoming is an integer (epoch milliseconds) echoed unchanged, otherwise
  null. It does not determine ordering. `will` is local; incoming rows
  are `received` and must name a different author.
* Whitespace-only submits do nothing. The submitted text must stay
  recoverable by the app until its row is observed with `error:null`. A string
  error leaves the previous snapshot intact.
* `preview` attaches sender-generated metadata to an existing local post
  or a simulated incoming post. The row gains
  `"preview":{"url":"https://example.org/","title":"Example","description":"A site"}`.
  All three strings are required, limited to 4096, 1024 and 2048 UTF-8
  bytes respectively. The title cannot be blank. The URL must be a whole
  HTTP(S) link token in the text, including the original spelling but
  excluding sentence punctuation and unmatched closing brackets.
  Identical replays do nothing; different metadata is an error. Previews
  never change the post, delivery facts, attempt number or composer draft.
  The simulator sends no preview frames.
* Offline submissions are `queued`. A paired reply may also be `queued`
  while online, waiting for its parent's receipt. Going online sends
  eligible queued rows.
  Every post send increments `attempt`; `timeout` applies only to the current
  `sending` attempt and gives `unconfirmed`. Only that status permits
  `retry`, which queues when offline. In the simulator, disconnecting leaves in-flight
  attempts sending; reconnecting leaves unconfirmed rows unconfirmed.
  `{"op":"reject","chat":"#dev","id":"m42","attempt":1,"reason":"not a member"}`
  gives `rejected` for a matching outstanding attempt. On restart,
  interrupted sends return to the queue; attempt numbers survive.
* Receipt kinds `peer`, `history`, `device` set independent, permanent
  facts on outgoing rows. Device receipts only apply to DMs. Any fact
  supersedes timeout or rejection; success priority is `delivered`
  (device), `retained` (history), `sent` (peer). Never infer one fact
  from another. Duplicate receipts and late failures are harmless.
* `react` sets local membership; the simulator's `reacted` sets another
  member's. Both commands apply each string `opid` once per member per message.
  Replaying an applied ID does nothing, even with a different emoji or
  intent. Removing an unknown key records just the ID: there is no
  membership to change. A local validation error leaves the ID available.
  Members keep their first-add order per emoji across removal and re-addition.
  Example: `"reactions":{"❤️":{"members":["will"],"pending":true}}`.
  Pending means local membership differs from the last simulated online one.
  Reversing a change offline cancels it; reconnect settles it. An empty
  membership with no pending change is omitted. A pending removal
  with no other members has `members:[]`.
* No product quota applies to reactions. A frame size limit alone cannot
  bound the map a peer can build on one row: every new key costs space
  in memory and in each subsequent journal update. For admission only,
  budget 1 MiB per row, charging each distinct key its UTF-8 bytes plus
  128 bytes for membership and generation bookkeeping. Keep the original
  nonblank strings, including compound emoji. Removed keys still count.
  Refuse a new key that would exceed the budget with a command error or
  a rejected handoff. Existing keys remain usable, including on replay
  and in older profiles already over budget. This bounds the key map,
  not journal history or the local command `opid` log.

## Validation and replay

* Errors are human-readable strings; compare presence, not wording.
  A negative or non-integer `seq` is an error with `seq:null`.
* Check submit field types, chat existence and nonblank ID before ignoring blank
  text. Then check ID and payload conflicts before resolving a reply.
  Blank means Unicode whitespace including U+FEFF. Message IDs,
  authors, member names, emoji, operation IDs and incoming text
  must be nonblank.
* `receipt`, `retry`, `timeout` and `reject` on incoming messages
  are errors, as are device receipts on channels and negative attempts.
  A rejection only applies to a matching `sending` or `unconfirmed`
  attempt. `reason` is null unless the current status is `rejected`.
* Repeating the current `online` value does nothing.
* `retry` on an outgoing row other than `unconfirmed` is a no-op.
  A receipt names the logical message, not the local attempt. A verified
  receipt even on a queued row with attempt zero records success and
  prevents a redundant send on reconnect.

## Direct peer streams

For each direct link, the lower endpoint ID dials for chat. The higher ID
announces itself on `lalia/ready`. Both authenticate the endpoint ID
before sending application data. On both connections
the higher ID sends the same random 16-byte boot token on a unidirectional
stream followed by FIN. A new boot supersedes an old connection; an
announcement for the current boot leaves a healthy chat alone.

### Text-only connections

Keep the dial direction, `lalia/ready` announcement, fixed boot token,
authorization and encrypted Iroh transport above across protocol changes.
Offer `lalia/chat` first, **then** `lalia/text`. The listener's first
common ALPN wins. The upgrade fixture built with `LALIA_TEST_NEXT_CHAT`
uses `lalia/chat/2` (generation 2) instead of `lalia/chat` (generation 1).
This is a compile-time setting, not a profile option. Incompatible
full protocols need distinct names and generations. A failed handshake
or no common ALPN leaves the link offline, not in text-only mode.

For a network profile, before boot on both chat and announcement
connections, each side exports 64 bytes from TLS with label
`EXPORTER-lalia-network-route` and the pinned 32-byte genesis statement
ID as context. The lower endpoint sends the first half on one
unidirectional stream followed by FIN; the higher sends the second half.
Both write before reading. Require the exact opposite half. This binds
the route to genesis; separately require the authenticated endpoint in
the active roster and in the local direct-contact list. Address hints
alone never authorize the peer. The two-peer fixture skips the genesis
exchange.

On `lalia/text` only, after the boot stream each endpoint opens a
unidirectional stream, writes its full protocol generation as exactly
four unsigned big-endian bytes and FIN, then reads the other's. Today's
generation is `00 00 00 01`. Reject a malformed preamble without
installing a route. The numbers identify
which endpoint reports an older generation. They are self-reported
advice, never authority for permissions or proof of installed software.
In `routes`, keyed by endpoint hex, report `status:"online"` or
`"offline"`. Only a text route carries
`safe_mode:"text_only"` and `update_needed:"local"` or `"remote"` for
the lower generation. Never downgrade unrelated links.
If equal omit `update_needed` and explain that one peer needs an update.
Recompute the mode per authenticated connection; omit both fields on
full connections and while offline. A paired snapshot reports these
hints at the top level for its one link.

#### Public network sync

Network profiles use the same multi-hop `safeEvent` protocol on full
and text links. A member can store a signed post and pass it on later
without a direct route to its author. Each hop checks the original
signature and membership. Authenticated full links can also carry
encrypted ordinary posts on a separate network lane. This lane does
not use the [paired chat](#ordinary-chat) format. A text link never
advertises ordinary IDs, accepts ordinary packets or serves requests
for them, even when the other endpoint asks explicitly.

The network format is under development. The normative [network vectors](vectors/safe-event.json)
pin two grants, signed `safeEvent` packets, and the expected relay and
display results. The [generator](vectors/safe-event.py) uses CBOR and
Ed25519 implementations independent of the Rust channel. Check the bytes
and run the channel against them from the repository root:

```sh
guix time-machine -C channels.scm -- shell --pure python python-cbor2 python-pynacl -- \
    python3 doc/vectors/safe-event.py --check
guix time-machine -C channels.scm -- shell -m manifest.scm -- \
    cargo test --frozen -p lalia-core --test safe_event_vectors
```

To regenerate, replace `--check` with `> doc/vectors/safe-event.json`.
The paired driver's `text_wire_vectors_survive_full_protocol_changes`
exercises the separate [development fixture](vectors/text.json).

Each bidirectional stream carries one UTF-8 JSON object of at most
65,536 bytes followed by FIN in each direction. Both sides can request
at the same time.
Before offering history, send `{"controls":[…]}` pages with at most
64 control IDs in dependency order, excluding the pinned genesis.
Reply `{"want":[…]}` naming only missing IDs. Supply those proofs
in the original order even if the reply reordered the IDs. Each
`{"control":"…"}` carries the lowercase hex encoding of a JSON proof
bundle including the original signed bytes. Issuer IDs and detached
inputs are hints: check the signed statement, dependencies and authority
against the pinned roster. The current controls are `netInvite`,
`netTrust`, `netWithdrawTrust` and `netRemove`. For a proof longer than
61,440 hex digits, send successive `{"control_part":"…"}` streams of
that size and the last nonempty suffix as `control`.
A part receipt only acknowledges buffering;
authorize nothing until verifying and persisting the whole proof.
The assembly limit is 8 MiB of hex digits per link. An intervening
`fetch` or independent ordinary operation does not discard the buffered
parts.
If a reader answers the inventory with `deferred` and reason
`unsupported network packet`, supply proofs directly in dependency order.
Other unexpected inventory replies pause the writer until a refresh.

On connection and change send `{"offer":[…]}` pages in reverse local
publication order, independent of display order. Reply
`{"want":[…]}` naming only missing IDs from that page, without duplicates.
Each list has at most 64 lowercase hex statement IDs. Send requested
packets one by one, waiting for each acknowledgment before continuing.
For an isolated reference `{"fetch":"…"}` asks for one retained statement
by ID; return its `safe` packet or `deferred`. On each link the driver
requests one missing reference at a time, prioritizing the newest gaps
and missing bodies in a window of 64. An unsupported lookup leaves
ordinary inventory exchange running. Authenticate the result and check
its statement ID before admission. This is a peer exchange, not a JSON Lines
command. A refused control cannot prevent delivery of independently
authorized posts. Only `{"result":"accepted"}` for the full packet
confirms handoff to that peer. An acknowledgment for the header alone
cannot confirm a later body, even though the event ID is the same.
A `deferred` result or a `want` list alone confirms nothing. Recovering
one's own verified body from another peer also proves another copy existed.

After controls, an authenticated full link may probe with `{"name_sync":false}`.
Only `{"name_want":[]}` enables sending current names. A refusal leaves
other lanes running. After a controls refresh send `{"name_sync":true}`
to request a fresh inventory in the other direction too; answering a
rescan does not itself request one. Subscribe before scanning. Offer
`{"name_offer":[[revision,term,counter,id],…]}` in pages of at most 64
distinct revisions and statement IDs. IDs are 32 bytes in lowercase
hex; counters are positive unsigned 64-bit JSON integers. Reply with
`{"name_want":[…]}` naming a subset of those statement IDs without
duplicates. Ignore unknown terms until controls catch up. An offer is
only a hint; absence never deletes a value.

Send one requested record at a time, awaiting its receipt. Skip
superseded offers and coalesce changes by account for the next pass.
`{"name":[id,hex]}` carries the complete original signed `accountName`
bytes in lowercase hex. A new names probe or inventory replaces the
previous request list. These operations leave control and chat assemblies
intact. Verify the signature and all four offered fields against the
current roster and signed bytes before merging.

After controls, a full link can send `{"chat_offer":[…]}` and receive
`{"chat_want":[…]}`. Use the same 64-ID page limit, newest-first order
and subset rule as Safe. IDs are 32 bytes in lowercase hex; neither list
may repeat an ID. Only `chat_offer` may have a sibling `chat_archived`:
exactly 16 lowercase hex digits encoding a 64-bit mask. A set bit says
the sender holds the signed archive envelope and any referenced sender
grant for that ID. Bit 0 (the
least significant bit) names the first ID, bit 1 the second, and so on,
including on reoffers. Bits beyond the offered list must be zero.
Omission means no envelopes advertised; older readers ignore the field.
A reader missing an advertised envelope can request that ID even if it
already holds the post. The mask is a hint, not proof.

Only a reader with its account history key advertises `"chat_hpke":true`
alongside `chat_want` or `chat_fetch`. Without this opt-in, send only
the encrypted post wrapped for this authorized full link. Never send
the epoch secret or its grant to a reader without a certified history
key. A rejection or failed decryption does not change the opt-in.

Readers that understand per-revision slots
also send `"chat_slots":true` on each HPKE request, including epoch chunk
lookups. Both flags are optional booleans, false when absent. For a grant
with bit 30 set, require both flags to send the archive envelope and grant.
Otherwise send only the individual post wrapped for the link, after the
same authorization and grant checks. Never use this fallback for a missing
or unverified grant. Other grant formats need only `chat_hpke`; a hold on
one account does not disable HPKE for other eligible readers.

For each requested ID, in offer order, send
`{"chat":["ID","packet"]}`. The second string is lowercase hex of
1–30,720 encrypted bytes prepared for this link. For compatible, opted-in readers
with a certified history key, new posts include
`"chat_archive":"…"` alongside `chat` on pushes and lookup replies:
1–768 bytes of lowercase-hex archive envelope.
It is optional for older posts. Verify the envelope when present and the packet
against the supplied ID before accepting it. Only a receipt on this
packet's stream acknowledges it. A `deferred` unsupported-operation
reply to the inventory stops ordinary offers on this link; Safe and
controls continue. The two writers have independent cursors and each
holds at most one page and one packet. A new publication wakes its
writer; a controls refresh revisits both inventories.

On the same full link, push a detached sender grant before its first
referencing post using `{"chat_epoch":["DIGEST",offset,total,"HEX"]}`.
`DIGEST` is the lowercase BLAKE3 hex of the complete grant. Use contiguous
30 KiB chunks (short final chunk), starting at byte offset zero, and
the same total byte length throughout (1–128 MiB). Send the grant digest
as `chat_epoch_id` alongside `chat`. Verify the assembled grant against
the address in the signed deposit before accepting the post. A chunk
receipt only acknowledges assembly. After the post is accepted, the
sender can omit the chunks and hint for subsequent posts under the same
grant on this link. The signed address remains mandatory for reuse.

On a full link, `{"chat_fetch":"id:ID"}` asks for one missing General
event. The selector is the literal `id:` followed by 64 lowercase hex
digits. Reply with the same `{"chat":["ID","packet"]}` as above, for
that exact ID and sealed for this link, or `deferred` (`code:"not_held"`
if unavailable). Apply the same relay and admission checks as for an
offered post. Verify the original signature, event ID and authority,
including the removal cut. This lets a reader follow signed predecessor
IDs even when it saw the journal in reverse order. A lookup sends no
handoff receipt.
When a lookup reply names `chat_epoch_id`, request the corresponding
chunks with `{"chat_fetch":"epoch:ID:DIGEST:OFFSET","chat_hpke":true,"chat_slots":true}`.
Use a decimal byte offset. Recheck authorization, the event and its grant
on every request. Assemble the same `chat_epoch` replies independently
of any concurrent push.

For General, index one entry per distinct current missing ID, shared by
all links. Take turns among missing witnesses, sender-grant repairs,
reply parents and position gaps, newest references first for parents and
positions. A reply contributes at most one parent; never expand a sequence
number into a range of requests. Rebuilding the index uses temporary
space proportional to the distinct gaps, independent of link count.
Drop withdrawn entries immediately and place newly discovered IDs after
pending work, even if the display order changes.

Each full link keeps a cursor and requests one ID at a time, once while
that ID remains missing. Advance past misses even across a full 64-ID
page. At the end wait for a change; repeating a snapshot does not retry
misses. A new link starts its own pass. Discard stale or mismatched
replies, including a reply to a withdrawn request whose ID has since
reappeared. An unsupported lookup stops only these requests on this link.
Older readers may refuse the selector; never fall back to Safe or
plaintext for a General event.

After deferring a packet, a receiver can send `{"fetch":"deferred"}`
for Safe or `{"chat_fetch":"deferred"}` for ordinary posts on that link
when a control change or explicit retry refreshes its feed. Safe mode
expiry can also refresh the Safe feed.
The sender tracks deferred and permanently rejected positions in sparse
per-link, per-lane bit sets, reoffering only outstanding deferred positions.
Malformed packets are rejected. Age is not a reason to reject a post.
A member can request one pass at a time over posts it deferred, up to
the sender's retained feed, just as it could by reconnecting.
The response acknowledges this replay pass, never the posts. Crossed
requests leave both readers available. Only an unsupported selector or
legacy rejection disables the hint. Busy or interrupted requests wait
for another local change.

If an offered packet names this network and channel but its device
admission is missing, answer `deferred`. For Safe mode, stage at most
1,024 unverified packets and 4 MiB including receipt records, with at
most 16 packets and 64 KiB per authenticated courier across restarts.
At capacity, defer new packets without evicting old ones. Never display,
offer or serve staged packets. An unverified statement ID with a matching
body can suppress repeat requests only to that same courier, never to
another peer.
Retry verification at startup and after membership changes, using the
original local receipt time. A change can also withdraw a
previously verified post: keep that copy separately, outside the staging
allowance, while withholding it from display and relay. Both queues keep
the original local receipt deadline. A withdrawn, unacknowledged local
send stays private until its grant returns. Keep the full body until a
peer confirms it. The journal marks such a hold with byte `7`
instead of `3`; byte `6` remains reserved. Removing a courier does
not discard other authors' pending packets it delivered. A rejected packet from a
known grant outside a removal cut is not new staging evidence.

If a withdrawn post disproves another signed post's claimed position,
keep the needed header as a private proof even after the body expires.
This proof grants no posting or relay authority. Quarantine the disproven
post and dependent claims without deleting their bodies early. Exclude
them from inventories and isolated lookups, including after a restart.

Reserve the top-level `safe` key on both routes:
no ordinary packet may contain it. A safe post is exactly `{"safe":"…"}`. The
string is lowercase hexadecimal of the following deterministic CBOR array:

```
["lalia/safe", signedRecordBytes, [bodyBytes, ...], ...]
safeEvent = [network, conversation, admissionID, accountID, deviceID,
             sequence, previous, observations, depth, created, bodyDigest, requires, extensions]
body = [clientID, text, requires, extensions]
```

Treat unverified `safeEvent` fields only as lookup hints. Resolve the
device and admission against local grants. Verify the original signature
with the certified device key, the account revision ID, the network and
Safe mode conversation from genesis, and authority to post. Check the
removal cut even for a valid signature.
The kind implies a root post without attachments or replies. Find its
detached body by `H("body", bytes)`; never interpret or attribute extra
objects or trailing packet fields. To compose or show text require a nonblank, colon-free
client ID up to 256 UTF-8 bytes, nonblank text up to 16,384 UTF-8 bytes
and a mandatory creation time of eight signed big-endian bytes of Unix
milliseconds. An authenticated commitment to an unsupported body,
including invalid text or client ID, can be retained and relayed as
opaque bytes; it never becomes a readable post.

Keep text for about a week from first local receipt. Neither the signed
timestamp nor a courier's receipt time determines expiry. Keep this
device's own queued messages until another device confirms the full
body, then apply the original deadline, including across restarts.

After expiry, keep just the signed header as a local replay guard until
eight weeks after first local receipt. Neither a duplicate nor a later
body restarts either period. Never offer a header kept only as a replay
guard. Preserve order anchors and evidence as needed. A header with an
empty object list cannot replace a body.
Stop requesting missing Safe history from a removal proof eight weeks
after the earliest local receipt in that device's witnessed runs.
A later tip packet cannot restart the lookup.
Keep asking for links that could reconnect a live withheld body on that
device. This lookup limit does not change which signed posts are valid.
If the clock is corrected after early cleanup, a retained header can
recover its body within the original week, without restarting that week.

Even if retained locally for longer, stop offering and serving a body
four weeks after first local receipt. This includes single-ID lookups.
Exempt this device's own queued posts until another device confirms delivery.

The client ID is for local submission correlation, not ordering or
cross-route deduplication.

Use the history order with bounded
observations instead of a cumulative frontier. Name the previous event
in this device's stream as `[eventID, depth]` (null at sequence one)
and up to eight other observed device heads,
`[deviceID, sequence, eventID, depth]` sorted by unique device ID. A
composer prefers the greatest `(depth, eventID)` heads; the verifier
cannot know what else it had seen. Depth is one plus the maximum
of the cited depths, including the predecessor (zero for no citations).
There is no periodic full-frontier requirement on `safeEvent`.

The relay preserves the exact signed record and committed body, including
unsupported required features. Changes to body semantics must declare a
requirement. Never interpret unsupported content or relay unsigned padding.
Deduplicate by the
signed event ID. The same signature, proof and causal checks apply on
recovery, even for one's own messages. A courier can never sign on
behalf of the original author.

#### Paired development fixture

The paired driver's `text_wire_vectors_survive_full_protocol_changes`
checks [two-endpoint wire vectors](vectors/text.json). These cover a
different signed record, `safePost`, directly hex-encoded in `safe`.
They are **not** vectors for the public multi-hop packet above. The
[three-peer test](../backend/tests/network_peers.rs) exercises network
sync, restart and removal; the release gate builds `LALIA_NEXT_PEER` from
the same revision with a different full-protocol generation. This checks
ALPN negotiation, not compatibility with a previous release. Neither the
network format nor a release is frozen; the pair fixture will not be the
released wire format.
The pair-scoped payload is:

```
[network, id, text, timestamp, requires, extensions]
```

In this fixture only, `network` is `H("safe-pair", [a, b])` where `a`
and `b` are the two pinned 32-byte endpoint public keys sorted by bytes.
Verify against the configured remote key, never an authority learned
from a message. Require a nonblank colon-free string ID scoped to the
signer and nonblank text. `timestamp` is null or eight bytes holding
signed big-endian Unix milliseconds. `requires` is an array of text
strings; defer any required feature not understood (today, any at all).
`extensions` is a map of optional signed metadata. Preserve the entire
original record for retries and storage, including unknown map entries.
Use only the signed record grammar even in
extensions: encode floats, negative numbers and other unrecognized
types inside a byte string. With the compact JSON wrapper (11 bytes)
and two hex digits per byte the limit is 32,762 record bytes. For
`m1` with an eight-byte timestamp and no extensions that leaves 32,587
UTF-8 bytes for text.
Recheck both the signature and the displayed fields on restart. The
`post` in the vectors is a local projection, never a wire alternative.
Defer unsigned safe posts on either route. Defer unfamiliar signing keys
and network identities pending independent evidence of membership; never
accept, display, attribute or forward a post on that basis. Reject malformed
signatures. Verify every supplied signature before deduplicating. An
alternate valid signature on the same statement leaves the original
stored record intact. A different statement (including a changed optional
extension) under the same author and text ID conflicts.

If the original signer and pair commitment are verified but a required
feature is unfamiliar, retain the first wire per statement in a separate
`.safe-pending` inbox (64 records, at most 4 MiB of frames plus JSON
delimiters). Report `safe_pending` as a count and show a local update
notice even on a working full connection. Never project the unknown
fields, reserve a visible ID, or acknowledge delivery. At capacity leave
additional records with the sender. A damaged inbox sets `safe_pending_error`
without replacing it or blocking ordinary chat. Do not retain records
from unrecognized networks or signers. Pair-scoped records never enter
a network. A full paired connection supports [ordinary chat](#ordinary-chat)
as well. On a text-only connection hold other chats, files, watch, notes,
publications, replies, previews and reactions for a full reconnect.
Keep drafts in place and recheck permissions before resuming work.

Never strip a requirement, protection or attachment to produce text. Apply the
same persistence, deduplication, conflict and reconnect rules as ordinary
posts. `{"result":"accepted"}` confirms peer delivery only. Never send
or honor elevated receipt flags on this connection. `deferred` and
`rejected` use the same string `reason` and retry semantics as below.

### Ordinary chat

Both sides act at startup and on connection loss. While offline, new
input or a change in the endpoint's addresses can wake them again.
Only one outgoing handshake per endpoint may be outstanding. After a
failed save, reconnect once; if storage fails again, close with application
code 1 and wait for external activity before resuming. A snapshot or
duplicate receipt is not evidence that storage recovered.
A new authenticated connection sends eligible queued and unconfirmed posts;
disconnect requeues outstanding attempts. Each bidirectional stream
carries one JSON envelope followed by FIN. The peer infers `author`
from the connection. `will` is reserved for local chat authorship and
cannot be the remote endpoint of a paired chat.

Replies and reactions reference an ID in the sender's view. A bare ID
names the sender's post, which may arrive later in this chat even if the
same ID exists in another chat. Defer until it arrives. A qualified ID
names the receiver's own post: it must already be stored in this chat,
since the receiver saves before sending. Reject an absent local target
rather than attaching to a future use of that ID. Defer while its peer
receipt is outstanding and reject a reference to a rejected post.

If a reply or reaction overtakes the receipt for the receiver's own
post, the online driver may hold one response stream per connection.
First commit one independent replay of the exact parent, even when it
is `sending`: a manual retry may be behind a crossing reply on the
ordinary stream. Serve a second inbound stream while an answer is
parked. The replay result or an earlier acceptance wakes the
held reference. Recheck and commit it before answering. A lost replay
response, an offline driver or a full slot defers the reference.
Disconnect discards the slot; the sender retains the work.

Locally, refuse new replies and reactions to rejected posts. Keep a
reply to an outstanding local post queued until the peer accepts the
parent, including across restarts. If the parent is refused, show its
waiting descendants as `rejected` with a `reason` explaining the parent
refusal. This does not consume a send attempt; `attempt` may be zero.
A late acceptance lifts this block and releases only the direct replies.

For reactions the stream instead carries
`{"reaction":{"chat":"#dev","msg":"m42","emoji":"👍","want":true,"generation":1}}`.
The sender waits for the post to be accepted first. `msg` uses the same
namespace as a reply. The authenticated endpoint sets only its own
membership. Each change advances a durable generation per row, emoji
and endpoint. Save the highest generation even on removal; acknowledge
older replays without applying them. Only acceptance of the current
generation settles a local change. Reconnect resends pending values.
After a deferred or missing reply, the next successful handoff also
resends that value. An explicit refusal restores the last settled
membership and reports the reason in an unsolicited error snapshot.

Unlike `reacted`, a peer frame carries a generation, not an operation
ID. Even the first frame for a key can be a removal that overtook an
add. The receiver must store and charge that key or the delayed add
could resurrect it. A peer can therefore exhaust a row's space with
removals alone, blocking new keys for everyone on that row. Retaining
the replay protection takes priority over reclaiming those entries.

Each endpoint admits keys independently. Older builds may have no
budget, and even identical builds can retain different keys. Local
admission is not a promise of delivery. A full receiver rejects the
new key without storing it: hiding it would not bound storage. On
refusal of the current generation the sender clears the pending change
and reports the reason once, as above. A never-settled add disappears
without a retry on reconnect; the post and other reactions are unaffected.
The sender already applied the command, so its `opid` stays used.

For previews the stream carries
`{"preview":{"chat":"#dev","id":"m44","url":"https://example.org/","title":"Example","description":"A site"}}`.
The same validation and replay rules apply. Only the authenticated
author can attach a preview, using the post's unqualified ID. The original
post envelope never includes this metadata. The sender waits for peer
acceptance of the post and skips rejected posts. A reconnect resends
pending previews, including those with deferred or missing responses.
The next successful handoff also retries deferred or unanswered previews.
Unknown fields inside the preview are kept and compared on replay.
Acceptance of any issued attempt or explicit refusal of the current attempt
ends retries without removing local metadata or changing the post's
delivery status. An older refusal cannot cancel a newer retry.

The response is JSON followed by FIN. `{"result":"accepted"}` confirms
the handoff. Optional booleans `device` and `history` default to false.
Only honor `device` when both sides classify the chat as a DM (the
receiver only sends it for DMs, the sender checks its own directory),
and `history` from a configured trusted
recorder. `{"result":"rejected","reason":"…"}` means an explicit
refusal, including malformed or oversized envelopes. The
receiver accepts an identical post replay but rejects a different post
under the same chat, author and ID, even if its reply target is missing.
A post cannot reply to itself. Defer an otherwise valid post with blank
text or with extension fields in place of `text`: a newer receiver may
understand it. This does not relax pairing, ID or field type checks.
Nonblank posts preserve
unknown fields and compare them on replay, along with `text`, `ts` and
`reply`. Later reactions and previews are not part of this comparison.
A rejected message is not retried. `{"result":"deferred","reason":"…"}`,
malformed responses and interrupted streams provide no confirmation.
Accepting the parent releases queued or unconfirmed replies.

## History scaling

These windows are for paired and simulated histories only.

`{"op":"snapshot","limit":50}` subscribes to the latest 50 rows **per
chat**. Every subsequent response, including unsolicited events, has
`windows` keyed by chat ID with `start` (the zero-based index of the
first returned row in that chat) and `total` (the chat's history length).
`rows` keeps first-appearance order. `extra` carries rows outside the
windows that changed since the last response or have unfinished delivery
(queued, sending, unconfirmed, rejected, or with pending reactions or previews).
Both arrays include a per-chat `index` on each row and `quoted` with
`author` and `text` on replies. Merge by chat and index. On a gap in
`rev` or process restart, discard the cache and resubscribe. A plain
`snapshot` resumes full snapshots.

In paired mode, a pending outgoing preview keeps an out-of-window row
in `extra` on every response, even if the post is already `sent`.
The receiving peer and the simulator have no preview to send. They
include an out-of-window row in `extra` when its preview first appears,
but the preview alone does not keep it there. Merge `extra` from every
response, including an older page or an error. Reconnecting without
restarting preserves the subscription and the sender's pending preview.
Replaying an already received preview does not repeat the update.

`{"op":"snapshot","chat":"#dev","limit":50,"after":"m80","seq":9}`
requests one page without changing the subscription. Use a positive
integer limit and exactly one cursor. Copy the row `id` from that chat
verbatim, including the author prefix on a paired remote row. A file
card's `post_id` is such an ID.

* `before` returns up to `limit` rows immediately **before** the cursor.
  Continue with the first returned ID until `start` is zero.
* `through` ends the page **with** the cursor, counting it toward the
  limit. Use this to reveal a particular post.
* `after` returns up to `limit` rows immediately **after** the cursor, oldest
  first. Continue with the last returned ID until `start` plus the
  number of `rows` equals `total`. After the newest row the page is
  empty with `start == total`. New arrivals do not shift old indices.

Identify the page by `seq` **and** `error:null`; `windows` then covers
only the requested chat. An ID absent from that chat, even if present
in another chat, gives `error_kind:"unknown_cursor"`; refresh the tail
to find a new anchor. An invalid limit, missing chat or cursor,
non-string chat or cursor (including null), or multiple cursors gives
`error_kind:"invalid_page"`; correct the request before retrying.
In particular, `{"op":"snapshot","chat":"#dev"}` is invalid. Omit
`chat` for a full snapshot or a tail subscription.
On error the response uses the current subscription's shape. Merge
`rows` and `extra` on pages and errors, but advance the cursor only
from a successful page's `rows`. Paging does not evict history.

## Shared notes

Numeric `^2^` and `~2~` runs are literal text in this Markdown dialect.
Keep the delimiters visible in both the editor and the reading view,
independent of installed fonts. Shaping a digit or an isolated fraction
changes neither the source, selection offsets nor copied text. Every
standalone `digits/digits` pair, including `12/15`, is eligible for
fraction glyphs. For a plain slash write `12\/15` in Markdown; the
reading view shows `12/15` with the slash unshaped.

Every snapshot, including a history page, may include `docs`, a list
of documents keyed by `(chat,id)`. A missing `docs` means this core
does not support shared notes. Paired and simulated chats start with
one empty note:

```json
{"chat":"#dev","id":"notes","title":"Meetup notes","text":"","revision":0,"saved":true,"pending":false,"shared":0,"retained":0,"editable":true,"editors":["will","mira"],"edit_tokens":true,"selections":[],"from":0,"splices":[]}
```

On a network, only General supports notes. Its `notes` entry is the
original document. A named note
has ID `note-` followed by 32 lowercase hex digits. Bind the creation
reply to `seq`, `created_note` and `last_edit` in that same snapshot.
The title must be a visible single-line label of at most 128 UTF-8 bytes.
It need not be unique. A name change never changes the link.

`note_budget` reports the remaining named slots in General (`documents`),
this account's remaining allowance (`account_documents`), signed
edits (`events`), signed body `bytes` and Automerge `operations` across
General. Zero in either slot count prevents creation only. `omitted` means
other document IDs exceeded the listing limit. `full` makes every note
read-only, including when less than one full envelope remains. Keep
the text available for copying. Hiding a note is a local sidebar
preference; it does not remove the document, its drafts or its history.

When `note_budget.continue` is present, **Continue notes** can send
`{"op":"continue_notes","chat":"#general","prefix":"…"}` echoing that
exact digest. Offer this when full or fewer than 32,768 operations
remain. A stale command cannot move a later prefix. The budget and slot
counts describe only the live notes. An earlier document has
`editable:false` and `successor` naming the next document in General;
follow only listed, unambiguous links. Keep the old document, its
receipts and unsent text under its own ID. A copy outside the winning
prefix is private recovery text, never a successor edit.
During reconstruction `notes_continuing:true` replaces the Notes listing.
Show **Continuing notes…** and withhold editor actions and cached text.
Preserve private drafts. Other commands, including Safe, General and DMs,
continue to receive their own replies. A push supplies the verified
listing when ready. Only a correlated response completes a local request.

The reply to a committed continuation can itself carry
`notes_continuing:true`. This is progress, not withdrawal of a grant.
Hold draft submissions until the verified listing returns. An edit
answer without its matching document cannot prove acceptance.
If reconstruction fails, replace progress with `notes_unavailable:true`
and an empty listing. Show **Notes unavailable**, keeping the same draft
and display guards. Retry automatically when the verified note order or
roster changes. Neither state is a chat error.

If a named document falls outside the verified prefix, this device may
also list its own last committed `recovery_text` as `recovery_only:true`.
This entry uses no shared slot, has no editors, shared text or receipt,
and is read-only. Show only the local copy and any separate unsent drafts.
Never use it as a base for publishing, even if the document returns.

`revision` increases once per change integrated here, including changes by
other people. Submitting unchanged text relative to its base commits the
token without a new change or revision. Revisions are local to this device.
`saved` means the core has committed this copy (in memory in an ephemeral
simulation).
It is always true for these drivers, which commit before answering. On
failure the snapshot describes the last committed copy, not the draft.
`pending` means at least one local edit lacks a handoff. `shared` and
`retained` are the highest local edit revisions acknowledged by a peer
and a history recorder, respectively, or zero. A remote edit is not a
receipt. These facts are independent of chat delivery.

```json
{"op":"edit","chat":"#dev","id":"notes","base":0,"text":"Bring a cable","edit_token":"draft-72","seq":1}
{"op":"edited","chat":"#dev","id":"notes","author":"mira","at":13,"delete":0,"insert":"\nMeet at six"}
{"op":"doc_receipt","chat":"#dev","id":"notes","revision":1,"kind":"peer"}
{"op":"doc_access","chat":"#dev","id":"notes","editable":false}
```

For restart recovery, keep at most one local `edit` in flight per document
and give each a fresh `edit_token` (1–128 ASCII letters, digits, `_` or
`-`; invalid strings return `error_kind:"edit_token"`). `docs[].last_edit`
is that document's most recent successfully committed local token, even
when the text was unchanged. An untagged local edit clears it. It survives
restart, peer changes and receipts, and is never sent to peers. After a
lost response compare the token before deciding whether to resubmit the
draft. Reusing `last_edit`, even with different text, is rejected with
`error_kind:"edit_token"`. Older tokens are not tracked. No tagged last
edit means `last_edit` is absent. `edit_tokens:true` advertises support
even before the first tagged edit. Older drivers may omit this field.
For an automatic retry require evidence of token support both at submission
and at recovery (`edit_tokens:true` or a `last_edit` string). Otherwise
keep a separate unsent copy as in step 4 below.

`text` is the Markdown source, including indentation, blank lines, table
delimiters and trailing spaces. Store and edit that exact string; rendered
blocks are views, never a second copy of the document. An unpaired surrogate
in `edit.text` fails JSON decoding before validation: expect `error` with
the echoed valid `seq`, no `error_kind` and no committed edit. Offsets always refer
to source text. If the first nonblank line starts with exactly `# `, its
trimmed, nonempty remainder supplies the display title. Changing it does
not change the document ID. Without that
heading, use `Notes` in a paired chat or General and `Meetup notes` in the simulator.

`edit` replaces the text as it stood at `base`. The core computes the
change relative to that revision and merges it with concurrent edits.
Concurrent insertions at the same position can appear in either order.
Replicas integrating the same changes agree on that order. This also
applies to a stale draft from the same author. Use the merged text in
the reply rather than relying on a predicted order.
Without concurrent edits the result is exactly `text`. Distant edits
preserve the identity of unchanged text between them, even when lines
shift or the edits share a long line. A concurrent deletion there stays
deleted. In a dense rewrite, a changed region may be treated as one
paste; repeated text can admit more than one alignment. A moved block
may be deleted and reinserted rather than retaining its identity. Dart mirrors
the observable editing and merge behavior, not a particular diff
algorithm or its work limits. Peer changes are self-contained.
Keep the editor draft until success. Unknown documents, unavailable
bases and edits without permission are errors (`error_kind` is respectively
`unknown_document`, `base` or `permission`). A local draft is limited to
16 KiB of UTF-8 (`size`); concurrent edits can merge into a longer text,
which can still be shortened. Validation checks document, token, permission,
size and base in that order. The size check rejects a draft only if it
exceeds 16 KiB and is no smaller than the current text. The encoded
change must fit one peer frame.
`edited`, `doc_access` and `doc_receipt` are simulation only. `mira` may
edit even when `will` cannot. A `peer` or `history` receipt settles only
the named local revision and clears its pending flag, even when received
out of order.

`splices` transforms the **previous snapshot's** text into this one,
including when that snapshot was a page, an error or an unsolicited update.
Apply the splices in list order. Each `{"at":0,"delete":0,"insert":"Hi"}` replaces
`delete` UTF-16 code units starting at `at`, never splitting a surrogate
pair. `from` names the local document revision these splices apply to.
The first snapshot and any snapshot with no intervening change both
have `from == revision` and `splices:[]`. On first load, a gap or a
mismatched `from`, replace the **committed cache** with `text`.

Keep the draft separate from that cache:

1. Remember the draft's original committed text and local `base`. If
   **nothing from this draft has been submitted** and typing spans a gap
   or a remote change, keep it and submit the
   whole draft against that original base. The core retains old revisions
   of the same document. A different profile or history is not that base.
2. Keep the submitted text, token and `seq` while typing continues. On
   refusal preserve the draft. After a lost reply, check `last_edit` in a
   fresh snapshot: a matching token means success. Otherwise, with known
   token support and a single writer, retry the original submission with
   the same token, base and text. Never submit a newer draft against the
   pre-submission base: it could insert the same text twice. Keep just one
   request outstanding because a second success erases the first token.
3. On success take the **merged** `text` and `revision` from the matching
   reply or recovery snapshot. Never apply the reply's splices to the
   submitted text: they may include the very change just submitted.
4. Compute `over` by diffing submitted against merged text. With no
   further typing, map the selection through this diff. Otherwise collapse
   the edits since submission into one splice (`mine`) against the submitted
   text and rebase it over `over`, preserving the selection. Use the merged
   revision as the next base and a new token for the next submission.
   Follow the examples even for overlapping insertions and deletions
   when the alignment is clear. If multiple alignments change the result
   (e.g. repeated text or separate edits collapsed across a concurrent
   change), show the committed note and a separate unsent copy of the draft.
   Let the person copy from it into the current note or discard it. Never
   submit that copy whole: the old base could duplicate accepted typing
   and the merged base could erase concurrent changes.

The [shared editor examples](vectors/notes.json) illustrate this operation:
`mine` and `over` start from the same text; applying `splices` after `over`
gives `result`. Equivalent splice sequences are valid. `first` illustrates
two possible tie orders, not an ordering rule for the next core reply.

```json
{"op":"doc_selection","chat":"#dev","id":"notes","base":1,"anchor":13,"head":8,"seq":2}
{"op":"doc_selection","chat":"#dev","id":"notes","base":1,"anchor":null,"head":null,"seq":3}
```

An editor can share a selection in the Markdown source at `base`. Both
fields are required. Each is a UTF-16 offset on a scalar boundary from
zero through the source length, or both are null to clear on blur. Equal
offsets show a caret. Preserve direction: `head` is the moving end. The
same document, base and permission checks apply as for `edit`. Invalid
boundaries report `error_kind:"offset"`. For a changed draft, submit the
edit first, wait for its `seq`, map the caret through any concurrent
changes when reconciling the draft, then send offsets in that revision's
text. Simulated drivers validate and discard selections.

`selections` lists only remote selections, for example
`[{"member":"Mira","anchor":13,"head":8}]`. `member` is the authenticated
peer's editor label. Both offsets refer to **this snapshot's** `text`,
including concurrent edits. Treat an absent array as empty. A change
can produce an unsolicited snapshot without changing `revision`, `splices`
or any delivery facts. Selection handoffs produce no sender notices.

The peer frame is `{"selection":{"chat":"#dev","id":"notes","cursors":["AQI=","AQI="]}}`
for a caret on empty text, or `cursors:null` for blur. The pair is anchor
then head, each the base64 encoding of Automerge `Cursor::to_bytes()`
at the sender's historical heads. Left edges and internal carets follow
the next character. Right edges and nonempty end carets use `Before` on
the preceding scalar and resolve immediately after it, or at its deletion
gap. Appending text does not extend a peer's selection.
Selections wait for the edits through their base; blur need not wait.
Only one selection per note is outstanding. While waiting, keep only the
latest value. The stream response releases that slot, never confirming a
save or triggering retries. Neither endpoint stores selections on disk;
disconnect drops remote selections and outstanding attempts. The latest
local selection, including one placed offline, is reoffered automatically
on connection. A missing or refused answer permits a later identical
command to try again. Restart clears all presence.

Both paired endpoints may edit the note in each configured chat. Editor
labels are for display. A change's author is the authenticated **endpoint**
ID, distinct even for two devices belonging to one person. The frame is
`{"note":{"chat":"#dev","id":"notes","edit":{"author":"…","change":"…"}}}`.
`change` is one base64-encoded Automerge change to the shared text object.
The receiver checks the actor, defers missing dependencies and accepts
identical replays without writing again. Edits are sent in dependency
order, one outstanding per note. A missing or deferred reply from an old
connection cannot schedule a second copy of a live retry. An acceptance
from either connection confirms sharing and, only
for a trusted recorder reporting `history`, retention. A refusal keeps
the pending branch for reconnect. The optional `refused` reason persists
until that edit is accepted. Only a new reason raises an unsolicited error.

Revisions are reconstructed from the ordered journal. It currently keeps
all bases. A compacted baseline must include the covered change hashes,
local revision offset and pending edits and receipts. It must reject drafts
against retired bases with `error_kind:"base"` so the user can recover
their text rather than reinterpret it against a different revision.

## Peer setup

With `network.json`, `lalia-peer PROFILE setup` goes directly to
[network sync](#startup-and-routes). Without it, the same command runs
one JSON Lines process from initial pairing through chat. A profile
with `peer.json` starts the paired driver immediately. Otherwise the
process creates or loads its identity and
waits offline. Send `{"op":"snapshot","seq":1}` first. There is no
unsolicited greeting. An unpaired response looks like:

```json
{"rev":1,"seq":1,"error":null,"online":false,"simulated":false,"chats":[],"rows":[],"docs":[],"setup":{"state":"unpaired","endpoint":"445d8349eac884b12b1ecd103f94285f052431602522dd413f87c22306f6c0a9","reviewed":null}}
```

`setup.endpoint` is the local public ID. Each setup input gets one
flushed snapshot with increasing `rev` and the caller's `seq`. `snapshot`
allows an optional `seq` and `limit` (no history subscription until paired).
While `setup` is present, **including the acceptance reply**, all paired
fields are optional: `local_endpoint`, `account`, `reactions`, `windows`,
`extra`, `watch_chats`, `watch_stream`, `watch_available`, `watch_can_retry`,
`watch_retry_error`, `watch`, `file_peer`,
`file_max_bytes`, `file_offer_chats`, `files`, `library`, `file_pending`, `file_path`, `file_stamp`,
`file_error`, `calendar`, `calendar_error`, `catalog` and `catalog_error`.
Use `setup.endpoint` and wait for a paired snapshot before enabling those
features. Invitation commands require a nonnegative integer `seq` and
exactly the fields shown. Replace illustrative values before sending.

```json
{"op":"invite_create","seq":2,"policy":{"addresses":["127.0.0.1:48101"]}}
{"op":"invite_inspect","seq":3,"link":"lalia:invite/…"}
{"op":"invite_accept","seq":4,"link_hash":"630dcd2966c4336691125448bbb25b4ff412a49c732db2c8abc1b8581bd710dd","expected_sender":"b39e7774a8837211a9f7ef468693a92604b99cca686d1320275f0ca33f5018fa","trusted_origin":null,"bind":"127.0.0.1:48102"}
{"op":"invite_create","seq":5,"policy":null}
```

- `invite_create` works before and after pairing. Pass the same public
  policy object as [CLI creation](first-network.md#pair-by-invitation)
  (`addresses`, `relay`, `registration_origin`, `chats`, `expires` only).
  Explicit `null` exports the paired profile's public policy like CLI
  creation without arguments: the local bind for direct routes, relay,
  registration origin and chats, never the remote ID, remote addresses
  or recorder flags. Creation does not pair or change the profile.
- Only the successful creation reply includes the top-level field
  `"invite_created":{"link":"lalia:invite/…","expires":1800000000}`.
  The deadline is the signed Unix time in seconds. Route this field by
  `seq` to the requester and strip it **before** broadcasting or caching
  snapshots. Never log it. The link is signed, unencrypted and private;
  share it only with the intended recipient. The peer never sends it to
  the other endpoint or repeats it on subsequent snapshots.
- Only a successful inspection reply includes `setup.invite`, the exact
  [public inspection object](#offline-invitations-cli-only) below. Review
  the routes and chats and keep its `link_hash`. An expired invitation
  can be inspected. Each inspection replaces the preceding review, even
  on failure. `setup.reviewed` is the hash of the retained link, or `null`
  without a review. Snapshots, creation, unrelated commands (even rejected
  ones) and failed acceptance preserve it. Discard a displayed review if
  the hash changes or clears. Acceptance or EOF discards the in-memory link.
- Acceptance takes **no link**. The process checks the hash against its
  last review and verifies those exact bytes again. Obtain `expected_sender`
  (all 64 hex digits) over an independent authenticated channel. Separately
  establish which registrar you trust. `trusted_origin` must match that
  exact canonical HTTPS origin (no trailing slash), or be explicit JSON
  `null` only when the proposal omits registration and you approve that
  absence. Never derive either trust decision from the link or inspection.
  `bind` must be a concrete local IP:port string for direct routes or
  explicit `null` for relay only. The peer probes the local UDP bind
  before writing anything and rechecks expiry just before publishing
  `peer.json` without overwrite.
- A successful acceptance replies with `setup.state:"accepted"` and
  `error:null` **before** opening history or starting Iroh. The probe
  cannot reserve the address across startup. If startup fails, fix the
  local problem and restart the saved profile. Otherwise send `snapshot`
  again, with the desired `limit`, on the same stream. Paired snapshots
  omit `setup`, continue `rev` and
  may include unsolicited events as usual.

Failures set top-level `error` and `error_kind` to the same code. Retry
acceptance only while `setup.reviewed` matches the displayed proposal.

| `error_kind` | Recovery |
| --- | --- |
| `invalid_command` | Correct the operation, `seq`, field names and types. Include required nullable fields explicitly. |
| `policy_required` | Supply a public policy object for a fresh profile. |
| `invalid_policy` | Correct the creation policy or request a corrected signed link. |
| `invalid_link`, `invalid_signature`, `missing_expiry` | Ask the verified sender for a new, complete link. |
| `clock`, `expired`, `expiry_too_far` | Check the system clock and deadline. Create or request a fresh link within 30 days. |
| `link_changed` | Inspect the intended link again and obtain fresh approval. |
| `wrong_sender`, `origin_mismatch` | Stop. Recheck the other endpoint (not your own) and trusted origin independently. Reject mismatches. |
| `bind_required`, `bind_invalid` | Choose a concrete local IPv4:port or [IPv6]:port with a nonzero port. |
| `bind_unavailable` | Free the UDP port or choose an available local address and port. No pairing was saved. |
| `bind_not_allowed` | Send `bind:null` for a relay-only proposal. |
| `already_paired` | Inspection and acceptance are unavailable on a paired driver. Reopen the existing pairing or use a fresh profile; never overwrite history. |
| `no_identity` | Stop and check the profile and key. Restart and verify the local ID before continuing. |
| `storage` | Check permissions, free space and profile integrity. Reopen to check whether publication succeeded before retrying. |

Setup repeats `storage_error:"storage"` until successful acceptance.
On an unknown error or interrupted reply, reopen and check the profile
before assuming success. Unpaired EOF exits without creating a pairing.

### Simulated setup

`lalia-core --setup` starts unpaired and takes no state file. It uses the
[setup protocol](#peer-setup) with `simulated:true`, a fixed clock of
1800000000 Unix seconds and a local ID of `ab` repeated 32 times. There is
no profile, socket probe, signing key or network traffic. Restart to reset.
`lalia-core --setup --other` selects a second identity (`cd` repeated
32 times). All named fixtures come from this second sender. Try them in
the first simulator; `--other` can inspect them but cannot pair with
itself. To pair `--other`, paste a link created by the first simulator.
The three fixtures in this table use address
`127.0.0.1:48102`, `relay:null` and `chats:null`.

| Inspection input | Trusted origin for this exercise | Deadline |
| --- | --- | --- |
| `lalia:invite/demo` | explicit `null` | 1800086400 |
| `lalia:invite/registered` | `https://registry.invalid` | 1800086400 |
| `lalia:invite/expired` | explicit `null` | 1800000000 (review only) |

Additional `lalia:invite/` examples:

- `relay` requires a null bind; `mixed` includes loopback, LAN, IPv6,
  an HTTPS relay, an Arabic channel name and a direct conversation.
- `expires-on-accept` passes inspection but expires before acceptance.
  `storage`, `no-identity` and `already-paired` each fail once per process,
  when acceptance first reaches that check. Retry the same review to
  exercise recovery. `127.0.0.1:48102` (including IPv4-mapped IPv6) as a
  local bind simulates `bind_unavailable`.
- `invalid-signature`, `invalid-policy`, `missing-expiry`, `expiry-too-far`
  and `clock` fail inspection with the corresponding error kind.

Unknown links give `invalid_link` and clear the review. Use these fixture
values as the independent trust inputs; never fill either from inspection.
For example, send these lines in order, checking the displayed proposal
and its hash before accepting:

```json
{"op":"snapshot","seq":1}
{"op":"invite_inspect","seq":2,"link":"lalia:invite/demo"}
{"op":"invite_accept","seq":3,"link_hash":"3ae7c44037b9079a5ff128721d877fadf4f1c496af3beb48d57acdf7a956d851","expected_sender":"cdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcd","trusted_origin":null,"bind":"127.0.0.1:48101"}
{"op":"snapshot","seq":4,"limit":50}
{"op":"invite_create","seq":5,"policy":null}
```

Revision 3 acknowledges acceptance. Revision 4 starts chat, files and
watch with the reviewed conversations (default `#dev`), `local_endpoint`
and `remote_endpoint`. Only a pairing that approved the fixture registrar
has an `account`; otherwise registration returns `registration_unconfigured`.
`invite_create` checks the public policy and deadline before returning a
one-reply `lalia:invite/simulated/<sender>/<hex policy>` token. It is
unsigned and works only in the simulator. Paste it into the opposite
simulator and check the creator's ID. A simulator can inspect its own link
but cannot accept it. `file_peer` matches `remote_endpoint`; use endpoint
IDs for file senders. The watch and note actors remain `will` and `mira`.
The only supported registrar is `https://registry.invalid`.
After pairing, `policy:null` uses the local bind and reviewed policy.

## Offline invitations (CLI only)

Run `lalia-peer PROFILE invite inspect --json LINK` as a separate process.
It verifies the signature and policy without opening `PROFILE` or using the
network. Read one UTF-8 JSON object followed by LF on stdout and check the
exit status. Ignore additional fields. A successful inspection (exit 0)
looks like this:

```json
{"sender":"b39e7774a8837211a9f7ef468693a92604b99cca686d1320275f0ca33f5018fa","expires":1800000000,"expired":false,"addresses":["127.0.0.1:48101"],"relay":null,"registration_origin":null,"chats":null,"link_hash":"630dcd2966c4336691125448bbb25b4ff412a49c732db2c8abc1b8581bd710dd"}
```

- `sender` is the full 64-hex-digit endpoint ID. Verify it independently.
- `expires` is an integer Unix timestamp in seconds. `expired` is true
  when the local clock has reached or passed the deadline. Show expired
  links for review only. Creation defaults to 24 hours; creation and
  acceptance require `0 < expires - now <= 2592000` (30 days).
- `addresses` lists sender UDP socket strings (IPv4 or bracketed IPv6,
  with mapped IPv4 shown as IPv4). An empty array means relay only.
  `relay` is an HTTPS URL or `null`. `registration_origin` is a canonical
  HTTPS origin or `null` for disabled registration.
- `chats` is a nonempty list of `{id,name,kind}` objects (`kind` is
  `channel` or `dm`). `null` means exactly
  `[{"id":"#dev","name":"#dev","kind":"channel"}]`, not an empty list.
- `link_hash` is the lowercase hex BLAKE3 digest of the exact link argument
  including its signature. Keep this value with the displayed proposal.

Inspection failures exit nonzero with a diagnostic on stderr and an object
such as `{"error_kind":"invalid_link","error":"expected a lalia:invite/ link"}`
on stdout. Branch on `error_kind`, never on diagnostic text:
`usage` (wrong arguments), `invalid_link` (encoding, size, structure or
sender), `invalid_signature`, `invalid_policy`, `missing_expiry` (legacy
link), `expiry_too_far` (over 30 days ahead) or `clock` (local time
before the Unix epoch). Treat unknown errors and absent output as failure.

After explicit approval of the displayed routes and chats, a UI may run:

```text
lalia-peer PROFILE invite accept LINK EXPECTED_SENDER [LOCAL_BIND] --confirm TRUSTED_ORIGIN_OR_NONE LINK_HASH
```

Pass the reviewed link and its **original** `link_hash`, the independently
verified endpoint ID, and the exact trusted origin or literal `none` for
its absence. Never populate either trust decision from the link. Supply
a concrete recipient bind only for direct routes. This mode reads no
stdin. It verifies the link again, checks the deadline before acceptance
and publication, and creates only `peer.json` in an initialized profile,
without replacing a pairing or reusing this pair's history. It does not
start the peer or register a device. Check the exit status; diagnostics
go to stderr. Omitting `--confirm` selects the [interactive
flow](first-network.md#pair-by-invitation).

## Offline endpoint recovery (CLI only)

This restores endpoint identity only. See the history recovery design
for the proposed recovery of signed posts and encrypted conversations.

Recovery is not a JSON Lines operation. Never send recovery codes to the
driver or registry. `lalia-peer PROFILE recovery export FILE` creates an
encrypted archive and writes a fresh 64-hex-digit code plus LF to stdout.
`lalia-peer PROFILE recovery restore FILE` reads that code from stdin
(either case, optional LF or CRLF, then EOF) and writes nothing on success.
The code stream must be redirected or piped in either direction. Check the
exit status: failures exit nonzero with a diagnostic on stderr.

Only `identity` is restored, without overwriting an existing key. No chat
history, pairing settings or registration attempts are included. Restore
does not revoke any copy. See [offline recovery](first-network.md#back-up-or-restore-an-endpoint-offline)
for storage, registration after restore and replacing a compromised key.
