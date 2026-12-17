# Offline direct delivery

Design for review. A courier is a consenting storage device, **not** a
participant in the DM. Keep the [direct delivery](conversation-states.md#direct-messages)
queue and original `directText`. Neither a storage acknowledgement nor a
mirror makes a row sent. There are no message requests, read receipts,
or requirements for prior contact.

## Roles and disclosure

Any active network member can opt in on this installation. Default off.
`set_courier` sets a local byte budget (zero turns off); `courier_bytes`
and `courier_used` report the limit and committed usage. Enabling shows
the budget, expiry and what information passes through this device.
Turning off stops advertising immediately and removes the local relay
copies. An opt-in authorizes storing opaque objects, never forwarding
one courier's backlog to another. Neither participant's account counts
as a courier. Member couriers require unrestricted full links. Preserve
historical [operator](blind-holder.md) exposures against the same limits,
but never treat those plans as member jobs or accept late replies.
The UI omits these past exposures. Their tickets have the same 14-day
expiry as member tickets. Expiry cannot recall copies or metadata.

Couriers can see both accounts, the depositing and addressed devices,
padded size, timing, counts and custody replies. They can correlate
offers, delay, omit or replay them, but cannot read the signed text,
substitute a different recipient or forge delivery. Static device keys
do not provide forward secrecy: obtaining a device secret later can
open retained envelopes for it. A future rotating-prekey scheme must
require recipient support and bind its key identifier in the wrap
context. No plaintext fallback, including for keyless devices.

Use **opaque custody**: the courier gets the same `taken` reply after
either admission or blocked pickup. It can observe capacity returning
at 30-second resolution. Even an account-free wake can identify a writer
when only one is parked. Sustained pressure and timing can still support
inferences; this is not traffic analysis resistance.
Four senders can exhaust one recipient's handle quota until pickup and
acknowledgement or expiry; senders can infer pressure from deferrals.
Authenticate the depositing device by the live link. No third-party
signature on the ticket or receipt: the courier gets no transferable
proof. The original signed text stays inside the encrypted body.

## Local contract and UI

Proposed network snapshot extensions and commands (byte counts are
integers, per profile and installation):

```json
{"courier_bytes":16777216,"courier_used":4096,"use_couriers":true}
{"op":"set_courier","seq":31,"bytes":16777216}
{"op":"use_couriers","seq":32,"enabled":true}
```

Absence means unsupported. Storage and sending are independent switches.
“Allow offline couriers for my DMs” defaults on. Disclose in settings
and at first use that opted-in devices see both accounts, timing and
padded size, never plaintext.
Reject negative limits, limits above 256 MiB and nonzero reductions below
committed usage. Zero cancels service and deletes the spool. For either
switch, show a pending change until the correlated durable reply; on
failure show the reason and restore the last committed value. Switching
off sending stops new deposits, not pickups of previously released work.
At first use, explain who learns the participants, size, timing and
delivery, the block/capacity inference, retention and static key limits.

The client records disclosure separately with `disclosed:true` on
`use_couriers`. Persist `couriers_disclosed` even if the switch value
did not change. A switch change alone never implies disclosure.
Require both flags in the peer before preparing or releasing any deposit.
This includes retrying a journaled plan and sending earlier queued text.
Direct sync, pickup and storage for others are independent.

| UI state | Event | Result |
| --- | --- | --- |
| Composing | First valid network DM, `/msg` or retry with sending enabled | Show disclosure before sending. Keep the original draft, destination binding and selection or the exact retry event ID. Invalid commands remain inline. |
| Disclosure | Send with couriers / send directly | Save the choice and disclosure together; wait for a correlated success before submitting the same draft. Recheck the profile, target, current permission and switch. |
| Disclosure | Cancel, replacement, driver stop or stale reply | Never submit. Preserve the draft. A setting already written may persist. |
| Settings | Change sending, storage budget or discard damaged copies | One outstanding change per profile. Show committed values while saving. Turning storage off explicitly deletes this device’s held copies. |
| Saving | Refusal | Show the error, keep the draft and allow another choice. Closing a dialog never authorizes a later submission. |

Examples of optional fields on the sender's row:

```json
{"courier":{"state":"deposited","count":1,"until_ms":1800000000000}}
{"courier":{"state":"expired","count":0}}
{"courier":{"state":"unavailable","count":0}}
{"via_courier":true}
```

| From | Event | To and presentation |
| --- | --- | --- |
| Queued | First storage acknowledgement | Deposited; keep pending, show “Deposited with 1 of 2 couriers” and expiry in details |
| Deposited | Additional stores or loss of a counted endpoint | Recompute distinct acknowledged, unexpired endpoints and earliest deadline; never claim ongoing custody |
| Deposited | Last copy expires / known dropped, retired or opted out | Expired / Unavailable; “Courier copy expired” / “Courier unavailable”; direct delivery remains pending |
| Any pending | First durable recipient acceptance | Sent; show “Delivered via courier” in details only if `via_courier`, otherwise ordinary confirmation |
| Sent | More acceptances or expiry | Sent; keep first path, no pending decoration |
| Pending | Grant retired | Undeliverable takes precedence; keep existing warning that delivery may have occurred |

No reliable notification of silent loss. A deposit is a past event.
At disconnect retain that fact until its deadline; recompute on the
earliest deadline even on an idle link and on reopen. A fresh negative
storage advertisement invalidates the count immediately.

## Sealed objects

Use the [canonical record vocabulary](history.md#signed-records). All IDs
are 32 bytes. `H` is the signed-record domain-separated SHA-256 hash.
Each courier gets a separate random 32-byte handle and fresh content key. Seal
the **original** signed `directText`, prefixed by its big-endian u16
length, zero-filled to the first fitting 1, 4, 16 or 20 KiB payload
bucket plus the two-byte length. The body is a fresh 12-byte nonce,
ChaCha20-Poly1305 ciphertext and 16-byte tag. Associated data is
`H("courierBody", [network, genesis, handle])`.

Use a separate canonical CBOR ticket per destination device. This lets a courier
delete individual wraps without rewriting a list or retaining
revoked wraps. Share the body among tickets for the same handle.

```
["courierDeposit", network, genesis, handle, writerRevision, writerDevice,
                recipientStable, recipientDevice, courierEndpoint,
                expiresMs, bodyHash, recipientKeyID, wrap, requires, extensions]
```

`bodyHash = H("courierCiphertext", body)`. Wrap the key with RFC 9180
Base mode **only** to the destination's certified X25519 device key
(`network.recipient`), never General's account history key.
`recipientKeyID = H("courierKey", publicKey)`; `info` is
`H("courierWrap", [network, genesis, handle, writerRevision, writerDevice,
recipientStable, recipientDevice, courierEndpoint, expiresMs, bodyHash,
recipientKeyID, requires, extensions])`. The static-key wrap is 80 bytes. Reserve the optional
`prekey` extension for a recipient-only wrap scheme; a courier treats
key ID and wrap as opaque, while a destination must understand the
scheme and check the exact key ID before opening. A future `prekey`
is mandatory to understand at pickup, optional at storage. Storage
semantics belong in outer `requires`. Bind the extension map and
requirements after `recipientKeyID` in `info`, so a courier cannot
rewrite even an optional detail. `depositID = H("courierTicket", ticket)`
over the complete canonical array. Never disclose the inner statement ID.
Require exact scope, record kind, device grant, endpoint and field sizes.
Unknown requirements
cannot confer storage, delivery or acknowledgement. Keep optional fields
in the original bytes. Tickets are at most 1 KiB.

The courier never forwards a custody response. On the next direct sync
the writer pushes its unchanged `directText` as usual. If that device
first committed it by courier, return the normal acceptance with optional
`via_courier:true`. A blocked custody entry is **not** a committed text
and cannot cause an acceptance. Mirrors do not supply this flag. Record
the first delivery path atomically with the existing endpoint receipt.
This works even if the courier has disappeared, the ticket expired, or a
previous direct reply was lost. Until direct sync the author sees pending.

## State transitions

The shell supplies authenticated connections, current grants, block state,
time and durable results. Recheck eligibility at release as well as
selection. One transfer per direction on a separate bounded lane; a busy
recipient must not stop DM or public sync. Probe independently of queued
work after current controls. Notify on positive negotiation, a new local
post, new held work, released capacity, unblock or changed authority.
No timer polling. Ignore responses from replaced connections.

Author, per statement and courier. Offline means no current unrestricted
authenticated connection to that destination device. Choose eagerly,
at most two storage slots and four distinct exposures per statement.
Only an explicit no-storage refusal with no accepted or uncertain
transfer to that endpoint releases a slot. A lost reply may hide an
acceptance. Never reuse an accepted slot, even after expiry. Freeze the eligible offline
device set at each choice. Later additions use direct delivery. Set
`expiresMs` once from the author's Unix millisecond clock plus 14 days.
Journal the body with up to eight device wraps, then further groups
of eight with an empty body. Only the final page installs the choice;
an interrupted prefix released nothing. The next nonempty body starts
a fresh choice. Replay recreates the same per-courier append positions
even when prior jobs have completed. A complete choice recovered from
disk reserves a slot even if the process died just before sending.
The first recipient acceptance cancels remaining deposit work; other
devices can still obtain the original statement directly.

| From | Event | To and effect |
| --- | --- | --- |
| Queued | Offline destination, enabled, advertised, free slot | Prepared; journal endpoint, exact ciphertext and ticket bytes and statement mapping before release |
| Prepared | Ready | Offering; skip destinations already accepted directly |
| Offering | Accepted | Deposited; record the storage acknowledgement only |
| Offering | Deferral, interruption or restart | Prepared; advance, retry identical bytes on readiness, never reseal |
| Offering | Explicit no-storage refusal | Closed if safe to release slot, otherwise keep reserved |
| Deposited | Restart | Deposited; restore durable acknowledgement and deadline |
| Prepared, Offering or Deposited | Direct recipient acceptance, even after lost storage ACK | Accepted; persist destination acceptance and first delivery path |
| Any live | Expiry, retired grant or removal | Closed; no further release. Direct queue independent |
| Any live | Local block or temporary pause | Frozen; no release until eligible. Record crossing receipts only with current grants |

Courier, per ticket. Count distinct handles, not devices: **64 handles /
1 MiB per sender account**, **256 / 4 MiB per recipient account**, and
the local byte budget. Charge each shared body once plus a 1 KiB slot
per ticket. One ticket
per addressed device per handle. Require identical writer, recipient,
expiry and body hash on shared handles. Never evict to admit new work.
Persist the absolute deadline. Never renew on
replay. Reject already expired tickets and those over 15 days ahead,
allowing a day of clock skew. Clamp custody to the earlier of the
ticket expiry and 14 days from first local acceptance. Retain only a
charged replay marker through the residual skew interval if clamped.

| From | Event | To and effect |
| --- | --- | --- |
| Absent | Authenticated original writer, designated local courier, valid ticket and ciphertext digest, eligible destination, space | Held; persist before accepting |
| Absent | Insufficient space | Absent; defer |
| Held or Offering | Exact duplicate | Same; acknowledge without another charge |
| Held | Destination ready | Offering; send only its ticket and shared body, even with writer offline |
| Offering | Deferral or interruption | Held; apply scan rules below |
| Offering | Permanent destination refusal | Dropped for this device; do not re-offer on rewind |
| Offering | Authenticated `{"courier":"taken"}` | Dropped for this device; discard shared body after last wrap, send nothing to writer |
| Any live | Expiry, opt-out, writer loss or recipient removal | Dropped; delete all affected copies |
| Any live | Destination device revoked | Dropped for that device only |
| Any live | Temporary authority uncertainty | Frozen; resume only after verification, expiry continues |

Destination:

| From | Event | To and effect |
| --- | --- | --- |
| Unseen or Durable | Offer from designated courier | Checking; verify both active grants, scope, expiry, digest, device wrap, padding and inner statement against the same writer and accounts |
| Checking | Invalid | Refused; no acceptance |
| Checking | Already durable or in opaque custody | Same; repeat `taken` without charging, storing or notifying twice |
| Checking | New, eligible | Appending; use direct quota and pacing shared across paths |
| Appending | Successful private journal commit | Durable; issue `taken` immediately, independent of local display |
| Appending | Failed commit | Unseen; release reservation, transient failure, no receipt |
| Checking | New, blocked, capacity available | Opaque custody; durably charge the same quota without exposing text in chat and return `taken` |
| Checking | Full, blocked or not | Unseen; `{"courier":"park"}`, no reason or receipt |

Both outcomes append one sealed private journal frame and publish
both heads before replying. Blocked pickup records only the writer
account, verified event digest and byte charge, never the text or a
decryptable envelope. Frame lengths and indexing work differ, so timing
can still support inferences. Ticket validity ends at its expiry.
Keep the charge and digest until unblock, like an unread message:
otherwise even without a wake a cooperating sender could probe with
a fresh ticket just after the refund. Restart reconstructs the same
holds regardless of clock changes.

Per continuously blocked member the journal grows by at most 128
digest frames, with the shared 512 KiB charge cap. Locally unblocking
and blocking again can start a new allowance. Released digests are
candidates for future private journal compaction.
Unblocking never promotes a marker to text; only a fresh verified
transfer can admit the message.

### Independent progress

Run the same verification and quota computation before combining the block
and capacity decisions. Use one reply path with no deliberate timing
difference. Blocked custody keeps no readable row and earns no real
receipt. Release its local credit on a private boundary after unblock.
No individual offer waits on a capacity subscription. On
`park`, skip the **writer account** on this courier-to-destination link,
not the recipient or other writers. Advance past the offer and continue
other accounts and deposits. Bound the parked set by held work.
Coalesce an account-free readiness signal to affected links when pacing
credit returns, or at the next strictly later private 30-second boundary
after display or unblock. Subscribe before replying. Retain a racing
signal even if it precedes the reply. Display never signals immediately.

Use the [direct scan](conversation-states.md#delivery-scans-and-pressure)
rules with an independent cursor per link direction: new work continues
the pass, readiness and authority convergence clear parks and rewind,
disconnect drops volatile state. A broken stream records the earliest
interruption and allows one recovery probe after later work. Never echo
probes. Recheck grants and identity before each transfer and receipt;
discard replaced connections and receipts after revocation.

After one readiness rewind of both scans, coalesce further
peer-only requests (including after `later` or `full`) until 30 seconds have passed or there
is independent progress. Keep one pending wake: another writer may have
consumed the first opportunity. Do not schedule anything while quiet.
Route changes and newly freed sender slots only extend the current
pass to look for new choices. They never rearm readiness or back up
either cursor, even across a lost reply. Finish the pass before asking
for recovery; its reply uses the same coalesced readiness path.

## Verification

Generate at least 1,000 independent Hegel traces for storage counts and bytes, ticket
lifetimes, lost replies, crossed direct delivery, revocation, late receipts,
restart and unblocking. Check HPKE negatives for changed scope, wrong
device, tampered ticket, body and wrap. Exercise three real
drivers: A deposits with C while B is offline, A exits, C restarts, B
receives once, A later gets direct confirmation from B. Repeat with a removal before
pickup. Inspect C's files and snapshots for the synthetic plaintext.
Compare blocked and full responses, progress of a second writer, four
writers filling a recipient quota, duplicate deadlines and skew, four
refusals followed by a fifth candidate, later device addition, wrong
and mirror receipts, refusal of an offered ticket, and exactly one visible
row across direct and both couriers. Require every non-parked writer
to drain even with another account permanently parked on its link.
