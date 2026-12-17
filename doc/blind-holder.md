# Blind storage for General, courier tickets and file ciphertext

**Retired experiment.** The commands and transport below describe the
old build. Current builds refuse operator profiles without converting or
deleting them. Keep the entire operator directory and member inventories
until copies have been independently verified elsewhere. The proposed
[ordinary peer protocol](personal-history.md) replaces this role. Current
builds cannot fetch General history that exists only on an operator.

Members never dial old contacts or count their copies as delivery.
With the member stopped, `network disable-holder ENDPOINT` removes an
old local choice. Use the full 64-digit lowercase hex filename from
`network.holders/` in the member profile as `ENDPOINT`. The founder
can still issue `network retire-holder
EXPECTED_TIP ENDPOINT` to cut the key for older readers. Neither operation
removes pins, conflicts or past courier exposures.

For the upgrade check, run `network_peers` with `LALIA_PRE_RETIREMENT_PEER`
pointing to a peer built from `25def735` and `--ignored --exact
holders::upgrade_preserves_confirmed_custody_and_reader_pins_without_a_live_lane`.
It creates a confirmed synthetic deposit with the earlier binary.

## Historical design (old builds only)

A designated, always-on endpoint can keep an opaque
copy of General while readers are offline. Use the existing signed
sender-epoch manifests and deposits. This is an automatic exchange
policy, not a restriction on [voluntary copying](history.md#decisions)
or a new membership class.

## Authority

Use the critical founder `netControl` envelope with the full signed
frontier, genesis as `conversation`, scope `historyStorage`, effect
`grant` or `retire`, `critical: true`, feature `holderKey`, and the
raw 32-byte Ed25519 endpoint public key as payload. Require the exact
signed extension map `{"introduced": 3}`. This uses the existing
critical-rule boundary so older readers pause instead of interpreting a
storage endpoint as a chat device. Authenticate before dispatch, retain
unknown signed bytes. A grant **lapses on every founder signing-term
change**, including recovery, even if witnessed. Require explicit
reissue by the new founder. Union retirements authenticated at their
own signed frontiers, **including unseen branches**. Losing a branch
at succession cannot reactivate a compromised key. An old founder key
can therefore deny automatic use of a holder; it cannot authorize one.
No unique usable founder means no automatic transfers. A level-2 peer
seeing the effective new critical rule pauses network-wide sending,
serving, Safe sync, private sync and voice pending update. Preserve
readable history and continue public authority reconciliation.

The grant is an identity, not a route. The operator generates a fresh
independent endpoint secret in an empty holder profile. Export a contact
card with genesis, public key and explicit Iroh addresses (direct and/or
relay), signed by that key. The operator shares it out of band. A member
imports it locally after matching the fingerprint and current designation.
An address change requires a new card; neither a roster update nor a
contact received from another member automatically enables dialing.
Require identical grant payload, card signer, `prove` key and authenticated
QUIC endpoint ID. Never follow a redirect or accept a key by name.

| State | Input | Result |
| --- | --- | --- |
| Unknown | Effective grant for a fresh key | Designated; allow history negotiation only |
| Any | Effective retirement, even concurrent with or before grant | Retired; stop automatic exchange and discard in-flight responses. Use a fresh identity to replace it. |
| Designated | Conflict with a member key, including a historical device | Suppress storage for this key. Never infer membership or invalidate unrelated grants. |
| Designated | Founder rotation or recovery | Lapsed; stop exchange until the new term reissues the grant |
| Any | Missing or disputed authority, unsupported critical policy or local disable | Paused; cancel work and release reservations |
| Paused | Authority reconciles | Recompute from the full effective set, not arrival order or a stale historical view |
| Suspected compromise | Founder unavailable | Disable locally immediately, persist before reporting success, keep the incident visible |
| Retired | Replacement | A new, unrelated key, designation, card and local approval. Rebuild from verified member copies; never transfer trust in old heads. |

Refuse local cross-role reuse in either direction, including account,
signing, endpoint, recovery, history and device recipient keys. Retiring a
holder never frees its key for local membership. Concurrent authentic
proofs must still merge: a public X25519 key can be copied without its
secret. Never revoke a member just because another proof names a public
key. Compare both the raw Ed25519 encoding and the corresponding
Montgomery X25519 public key. Endpoint and signing certificates already
require possession. A member copying a public recipient into a signed
certificate can deny availability of that designation. Suppress it;
identify the claiming account revision in storage settings. Never infer
which party was responsible from the collision alone.

A holder process has a separate identity and directory. It never gets
an account certificate, `PostGrant`, history secret, recovery code,
recipient key, content key or sender-epoch secret. Never add its key to
the General audience or chat route table. No `lalia/chat`, Safe mode,
voice, topology changes, direct DM peering, pairing, or plaintext
compatibility path. Negotiate `courier` and `fileCiphertext` separately
on the history connection. A holder never becomes a wrap recipient.

### Offline setup

Stop the affected drivers for these commands. `network holder-directory`
exports the public pin and signed directory only. Check the genesis with
the founder independently and give the operator this file, **not** a
member profile. On the storage host:

```
lalia-peer STORE holder create DIRECTORY IP:PORT BYTES [HTTPS_RELAY]
lalia-peer STORE holder card
lalia-peer STORE holder status
lalia-peer STORE holder allow STABLE_ACCOUNT
lalia-peer STORE holder deny STABLE_ACCOUNT
lalia-peer STORE holder merge DIRECTORY
lalia-peer STORE holder serve
```

Use a fresh empty `STORE`. Creation prints the signed card; `card`
repeats it. The operator sends it back out of band. The signature covers
`H("holderContact", [genesis, endpoint, address, relay])`, with canonical
IP:port text and empty relay text for direct only. `status` lists current
stable accounts and the separate depositor allowlist. `merge` unions
public proofs, never replacing current decisions with an older view.
Run `serve` after merging the designation. It locks the profile, verifies
the inventory and stored bodies, and prints `{"ready":ENDPOINT}` after
binding the history listener. The first member connection needs a device
already known to that directory. An existing member can synchronize new
certificates, or the operator can import a newer directory offline.

```
lalia-peer MEMBER network review-holder CARD
lalia-peer MEMBER network grant-holder TIP ENDPOINT
lalia-peer MEMBER network holders
lalia-peer MEMBER network enable-holder TIP CARD DIGEST [--carry-my-dms --acknowledge-dm-metadata] [--files]
lalia-peer MEMBER network disable-holder ENDPOINT
lalia-peer MEMBER network retire-holder TIP ENDPOINT
```

Use the reviewed full fingerprint and current tip for each founder
decision. Export the updated directory for the operator. Review the
card again on each participating device after the grant; pass that
tip and digest to `enable-holder`. This records a local choice, never
a chat route. Omitted options are **off**, including when replacing
an earlier choice. `--carry-my-dms` requires the separate acknowledgment
`--acknowledge-dm-metadata` for this exact reviewed card. Reject either
flag alone. Seal the acknowledgment and the choice in one local write
under the device key, genesis and holder endpoint. A saved choice with
no acknowledgment never authorizes sending. Bind both to the founder signing
term. A successor's grant for the same key requires a fresh review,
even if both changes arrive together. Disable deletes the local choice
without requiring a healthy journal or a connection to the founder.

## Objects

* Export only a locally eligible General post with an intact, verified
  `generalEpoch` grant. Read the original archive envelope locally.
  Deposit bytes are the big-endian u16 header length, original signed
  header and original post ciphertext including nonce and tag. Do not
  export the archive wrapper, secret, decrypted inner ID or plaintext.
* The header commits to the hash and length of the ciphertext, the
  opaque sender handle, the encrypted private fields and `epochGrant`
  (the existing manifest address). Store the exact detached manifest
  once. Address a deposit by `H("generalDeposit", [genesis, bytes])`
  with the full deposit as a CBOR byte string. The manifest address
  is BLAKE3 of its exact bytes. Never deduplicate by a claimed inner ID.
* A holder can check the writer signature, manifest address, issuer,
  signed historical frontier, ciphertext length and hash without opening
  the box. Charge the live depositing member, not a claimed author.
  A valid outer signature is not evidence of a valid post.
* On the reader, authenticate the grant at its signed roster view,
  verify current authority separately, open only a certified local
  history slot, and check the signed epoch start and use range. Verify
  the original envelope, private device, controls, handle, manifest,
  inner signature, sequence and current removal cuts through the normal
  General acceptance path. A direct copy, two holders and replay must
  converge on one event. Never grant an old audience access to later
  epochs or let a historical frontier roll back the live directory.
  A removal stops new storage and triggers pruning. A recovered copy
  already in flight can establish a witnessed pre-removal position
  under the same cut as a direct copy; never re-deposit it.
* Preserve optional extensions byte-for-byte. Reserve `prekey` as a
  recipient requirement on future manifest wraps. Unknown required
  semantics cannot authorize decryption or a fallback. Static history
  keys do not provide forward secrecy. The holder learns public roster
  evidence, endpoints, IPs or relay routes, presence and churn, writer,
  epoch groupings, deposit and fetch patterns, timing and exact ciphertext
  lengths. Preserve existing signed lengths (no new General or blob
  padding); DMs use the existing padded buckets. Retirement cannot
  recall bytes, or prevent independent voluntary copying to a retired
  operator with the same ciphertext and metadata exposure.
* Courier tickets use the [same author ledger](direct-courier.md),
  expiry, recipient wraps, capacity rules, revocation, block handling
  and constant custody reply as member couriers. Require both sender
  flags. A designated, enabled holder is an alternative to a third
  account, counted in the same two slots and four exposures. Authenticate
  the depositing and fetching member endpoints on the history session.
  Offer only to the named device. Never publish these objects in the
  General inventory, issue a public receipt, or forward pickup evidence.
  Purge on retirement or member revocation; freeze under suspension.
* Store only ciphertext blobs under their BLAKE3 ciphertext digest. No
  file key, plaintext name, caption, inner event ID or public file list.
  Readers request an exact digest learned through a verified offer;
  check the hash before opening through normal file validation. Drop
  staging on mismatch. A digest is not a key. The holder learns sizes
  and matching upload/download activity.

## Courier over history

Distinguish **Member(account)** and **Holder(key)** at negotiation.
Keep the member path on full chat links with the existing third-account
check. No fallback between roles. A holder connection needs a current
unsuppressed, unlapsed designation, the locally enabled matching card,
authenticated `lalia/history` proofs and negotiated `courier`. Never
synthesize a member grant. On the holder, require the configured identity,
its current designation and a current depositing or fetching member
device. A member independently rechecks the holder, session and both
participant grants for each deposit, incoming offer and completion.
Require the ticket's courier endpoint to match that exact holder and
its recipient device to match the fetching device before opening.
One endpoint occupies at most one slot per statement across both roles,
all addresses, reconnects and founder terms.

**Carry my DMs** is off by default per holder. Enabling requires its
own durable disclosure scoped to this profile, genesis and key: an
always-on operator can correlate participants, devices, timing, sizes
and presence across the entire network's courier traffic. Only prepare
or release when this consent and both global sending flags hold.
Switching off sending preserves pickup. Disabling the contact stops
both directions. Never infer consent from a grant, a card import or
an earlier disclosure for member couriers.

Members always dial and keep the history session open while online.
Subscribe for pickup even with nothing to send. An author cannot know
whether the recipient has imported the same card; direct delivery stays
pending. The session is bidirectional; the holder pushes
offers back without opening another connection. Use the history
request nonce, mandatory feature `courier`, and the following frames:

| Frame | Direction and effect |
| --- | --- |
| `courierReady` | Member → holder subscribes this device for pickup and grants one offer; holder → member advertises deposit capacity and grants one deposit. Boolean false withdraws that direction. No account or ticket in a wake. |
| `courierDeposit` | Author → holder, exact ticket and body as byte strings. Only the certified writer endpoint can deposit. |
| `courierOffer` | Holder → destination, exact ticket and body, only on that device's subscribed session. Start scanning on subscription and extend the pass on each new durable deposit for that device. No public listing or author notification. |
| `courierResult` | Echo the request nonce. Deposit: `stored`, `full`, `later`, `refused`. Offer: `taken`, `park`, `later`, `refused`. `taken` is constant for clear admission and blocked custody. Never include a receipt or forward the result. |
| `courierProbe` | Ask for current readiness once after an interrupted pass. Never echo a probe. |

In the `[verb, request, fields]` CBOR envelope, `fields` is exactly
`[enabled]` (boolean), `[ticket, body]` (both byte strings) for either
transfer, `[result]` (text), or `[]` for a probe, respectively. A
deposit `refused` means explicit no-storage, never a transient error or
an assertion about a previous attempt.

Credit covers one bounded ticket (≤1 KiB) and one body (≤20 KiB +
30 bytes), independent of inventory data credit. A matching result
returns transfer credit, not a rewind. Match the live session, direction
and nonce to the saved position and ticket ID. Use a deposit cursor on
the author's connection and an offer cursor and parked writer set on
the holder for each destination session. Apply [the same scan rules](direct-courier.md#independent-progress):
`park` skips just that writer, subscribe before replying, wake without
account IDs on credit return, coalesce peer-only rewinds to one per
30 seconds with one pending wake. Appends never clear parks. On reconnect
rebuild both passes from durable work. Disable, lapse, conflict or
damaged spool withdraws availability; retain accepted and uncertain
slots, never infer non-storage. A permanently retired key gets no retry.

### Holder courier transitions

After the history proof and `ready`, use `courier` only if both signed
hellos advertise it. Each receiving side opens one bidirectional stream
with `courierReady`: the holder receives deposits, the member receives
offers. Keep both streams independent of the inventory stream. No
`courier` negotiation means no DM traffic. Both roles use the same
endpoint-keyed sender ledger. Bind each page of a new holder choice to
the reviewed founder term. An absent term denotes a member courier.

| State | Event | Effect |
| --- | --- | --- |
| No choice | Holder ready to accept deposits | Recheck live designation, disclosure for this key and term, both global sender flags, unblocked destination and offline recipient devices. Journal the exact body and tickets before release. |
| Prepared or uncertain | Reconnect in the same term | Retry only journalled bytes, subject to all release checks. Never treat a refusal following a lost result as evidence of no prior storage. |
| Planned or stored | Disable, term change, or retirement | Stop release and exclude the holder from visible custody when ineligible. Retain its lifetime exposure. A new term does not inherit the old plan, even after a new grant. |
| Sending enabled | Withdraw this holder's DM sending permission | Clear choice and acknowledgment immediately, including on save failure. Drop outbound DM work and pending results for this holder. Preserve General, file choice, pickup and other holders. Require fresh acknowledgment to resume. |
| Subscribed | Holder offers ciphertext | Require a current enabled contact and matching recipient device. Apply ordinary verified DM admission and opaque blocked custody, independently of sender opt-in. Never accept a deposit request at the member end of this stream. |
| In flight | Result | Match direction, live lane, position, nonce, ticket and term before changing the ledger. No offer result is relayed to an author. |

### Operator courier storage and the shared limit

Before accepting any courier work, durably add `courier_storage: true`
to `holder.json` under the operator profile lock. Old readers reject
unknown config fields: they must not spend the spool's share of the
budget on General. An absent field means no courier files. Refuse an
unmarked spool. Never remove this barrier on expiry or retirement.

Use the ordinary courier group and handle rules with `Holder(key)` as
the only local route. Store each group separately under `holder.courier`,
sealed under a purpose-specific local key derived from the operator
secret and bound to genesis and group name. This protects routing
metadata at rest; opening it exposes only sealed tickets and ciphertext
to the operator. Keep groups out of the General log and inventory.

| State | Event | Effect |
| --- | --- | --- |
| Opening | Recover | Discard interrupted staging only. Authenticate and restore every group, including residual replay markers. Reconstruct shared charges before granting any credit. Reconcile revocations, retirement and expiry before serving. |
| Ready | Eligible new group or additional wrap | Apply the ordinary courier limits independently. Under the same lock as General, check growth against both shared limits, including live reservations and protected waiting demands. Charge the stable sender for the sealed file length plus 1 KiB per group. |
| Ready | Exact duplicate | Return the ordinary duplicate result without a second allocation. |
| Ready | Insufficient credit | Return `full` before staging; do not issue a promise or evict existing work. |
| Publishing | Replace or delete | Sync the staged replacement, atomically rename or remove, then sync the parent. Replace the charge and publish the new state before another admission. Only then acknowledge or wake waiters. Account for temporary space for one bounded replacement separately. |
| Publishing or opening | Uncertain write, damage or unaccountable file | Fence new admissions across both services, withdraw courier availability and report an operator storage error. Preserve the evidence. Reopen and verify before resuming. Never answer `refused` for an uncertain publication. |
| Held | Allowlist withdrawal | Stop new deposits. Keep pickup, expiry and authenticated removal independent of depositor permission. |
| Held | Suspended or lapsed | Freeze exchange; expiry continues. Apply deadlines lazily at open, admission and pickup, without an expiry timer. On retirement purge the groups even if no history lane can open. |

## File storage

Require [the file seal](files.md): a random independent key for a new
offer, authenticated chunks, and BLAKE3 of the full ciphertext including
tags as the ID. Reusing an unchanged library object and its key makes
repeat uploads linkable. Any current member knowing the digest can
fetch ciphertext; the holder cannot check conversation access. Members
must verify the signed offer and current file permissions before
uploading, requesting or using bytes. Bind each upload to a verified
offer locally. Give the holder only an authenticated depositor's
commitment to the digest, ciphertext length, fresh erasure public key
and expiry. The holder can verify this commitment, not the hidden
offer. Reserve at most 1 GiB of ciphertext per blob, also subject to
the smaller local limit and remaining quota. Stream chunks to staging.

Each reference expires no later than 14 days after first acceptance;
duplicate puts never renew it. A depositor retains the matching erasure
secret locally and sends a signed `prune` bound to genesis, holder,
reference ID and digest on withdrawal or erasure. Verify against that
reference's erasure key, persist a tombstone through expiry before
acknowledging, and reject replay. Release expired references even
offline and before serving after restart. Erasing one reference cannot
erase a different independently retained copy.

## Discovery and evidence

Use one well-known General inventory handle per genesis,
`H("generalInventory", genesis)`, independent of sender epochs.
Every authenticated current General reader asks `heads` for this handle
with its saved index ID or null. On first use enumerate the entire log,
then only the suffix. In order of commitment, leaves identify operation
(`add` or `retire`), manifest or deposit, opaque object digest, byte
length, original signing device and (on deposits) manifest digest.
Commit the manifest before its first deposit. The reader learns every
new epoch and writer directly from this listing; no prior handles,
private event IDs or activity by the original writer are needed.

For this inventory append one change per `index`, `number = size`,
starting at one. Require `generalInventory` and include its value in
the signed extensions map: `[operation, digest, length, device,
signingKey, manifestOrNull, reasonOrNull]`. Operation is `add` or `retire`; a null
manifest denotes a `generalEpoch`, otherwise a `generalDeposit`. Use
these exact kind strings as receipt parts. A deposit must reference a
live manifest of the same device and signing key. Retire deposits before
their last manifest. Keep retired addresses as tombstones. Never reuse
an address or treat a second put as a new append.

An addition has null reason. A retirement requires either
`["cut", controlID]` for an effective membership removal or device
revocation of that certified writer, or `["prune", recordID]` for
the original writer's signed `prune`. Include the exact latter wire
in the same index's `prune` extension. Verify the signer, network,
inventory handle, target digest and part, and require the named
tombstone to be a different, already listed live deposit of that
writer. Only cuts can retire manifests. Reconstruct each transition
against local verified membership evidence. If a cited control or
writer certificate is missing, keep the previous pin, synchronize
controls and retry on new evidence. A provably invalid transition
(including a missing mandatory embedded prune) means **Storage history
conflict**: preserve the signed evidence and stop using this holder.
For a missing body without independently verified retirement show
**Copy unavailable**. In all three cases retain the gap and seek other
copies. Never build the expected object from the listing. Recompute
its digest, length, certified writer and manifest reference from a
verified copy before attributing pruning; the holder can relabel a
missing object with a removed writer's identity.
If control synchronization finishes without the cited writer or cut,
report **Storage history stalled** and the missing evidence. Resume
on new public evidence; do not keep requesting the same page.
Neither a cut nor an outer prune is an inner
erasure: never hide a message without a verified inner tombstone.

Use binary Merkle trees with 32-byte keys: **zero-based** unsigned big-endian positions
zero-extended on the left for `inventoryLog`, object digests for
`inventoryMap`. Split each non-singleton range at the most significant
bit where its first and last keys differ. For each tree tag `T` hash
`H(T + "Leaf", [key, change])` or
`H(T + "Branch", [left, right])`, with child summaries
`[firstKey, lastKey, count, digest]`. The map uses the latest change.
The proof for a contiguous suffix is the signed index wire at **each**
position: replay against the verified prefix, checking both roots at
every step. No unverified sibling hashes or separate leaf claims. Save
the exact wires, including optional fields, before advancing the pin.
The operator and every reader can reconstruct the same two trees without
any sealed body. This authenticates the listing only; object verification
and current authorization are separate checks.

Use the [signed Merkle inventory](history.md#history-transport) and the
`index` and `receipt` fields in history.md. Pin `(genesis, holder,
handle, index ID, size, entriesRoot)` durably. Verify the holder signature,
previous-index chain, monotone size, log prefix extension and ordered
inclusion proofs against that exact signed head. Commit the append log
and live address map separately as specified under **Holder evidence**.
`range` requests at most 128 consecutive positions, starting at zero
or the verified cursor. `page` must match the pinned index, start,
inclusive end and next position; reject holes, overlaps or substituted
entries. Persist the cursor only with the corresponding verified local
objects or explicit unresolved gaps. Never advance a pin past an
unverified prefix. `changed` announces another head; finish the pinned
pass before switching. A pruned body needs a verified retirement in a
later index; otherwise mark missing and request another source.

Reject rollback, nonextension and conflicting roots at equal size;
preserve signed evidence, stop using that holder and report the last
good head. A holder can still conceal an unseen suffix or present
different consistent histories to isolated readers. A first-time
reader without an independent head cannot detect tail truncation.
Check inner writer sequences and predecessors after decryption; a
verified local head never implies globally complete history.

### Reader pin journal

Keep a separate journal per holder, even after disabling or replacing a
contact. Bind it to the installation, genesis and holder key. The signed
`heads` reply fixes the target of a finite pass; journal it before
requesting pages. After interruption resume that pass first. A new head
is a hint to start another pass only after this one. A correlated empty
reply after a nonempty pin is rollback, not a reset.

| State | Input | Durable effect |
| --- | --- | --- |
| Ready | Same head or still empty | None |
| Ready | Higher signed head | Record the target, keep the existing verified prefix |
| Fetching | Matching page of 1–128 contiguous wires | Verify the entire page before committing it as one batch. Each new add is an unresolved gap until independently verified locally. At the target require the exact statement ID. |
| Fetching | Missing control or writer, unsupported requirement, transport error or stale response | Keep both prefix and target. Resume on new evidence, update or reconnect as appropriate. |
| Either | Authenticated rollback, fork or impossible signed transition | Keep the last verified prefix, target and conflicting evidence. Disable exchange, including after restart. |
| Either | Journal damage or uncertain write | Stop using this journal; reopen and verify every committed wire before resuming. |

Only an authenticated, correlated reply can establish a conflict.
An unrelated signature, a late page or a bad frame is not evidence
of equivocation. An authorization failure with a different observed
control root stalls the pass for synchronization. A set digest alone
cannot prove containment. Recheck committed evidence on roster changes;
if a prior retirement no longer verifies, report **Storage history
conflict** and keep the journal intact. A device signing-key change
leaves the old journal inaccessible; preserve it and report a storage
error, never initialize a new pin over it. A failed conflict write
fences the open handle, but a restart may recover only the earlier pin.
The local journal detects damage and incomplete writes;
restoring the entire installation from an old backup also restores its
old view. No local scheme detects that rollback without another witness.

Only `stored` plus verified inclusion of both the deposit and manifest
in the holder's address map counts toward **stored** for General.
Match a receipt only against the snapshot at its own signed head.
Check the original signer, exact object and part, index control root,
and `confirmStorage` independently of the holder's claimed authority.
Two eligible distinct keys count as **replicated**. Track last known
custody, invalidate counts on known loss, disable, lapse or retirement.
Neither status counts toward peer delivery or authorizes local deletion.
Blob storage cannot settle a post; courier custody has no signed receipt.

General deposits have no time-based expiry. A local hide or removal
from the display is not erasure. For author deletion require an
authenticated `prune` naming the exact deposit, part and tombstone
commitment per [history](history.md#signed-records). For existing
`generalDeposit` headers without a separate body erasure key use the
original certified deposit signing key. Reject other members' requests.
Record the retirement and tombstone durably before unlinking, reject
replays of the retired digest and retain evidence in the inventory.
Pruning the post does not erase independent blob references.

## Session and bounded work

Use the independent [history ALPN and framing](history.md#history-transport).
Negotiate `history.sealed` and `generalEpoch` on `lalia/history`. Never
probe on a chat connection. Pin the network and genesis, ordered
endpoint identities and fresh challenges in both proofs. Only the
dedicated holder process accepts these sessions; members initiate.
Synchronize missing public control evidence before releasing objects;
never transmit account-private profile data. Recheck the current
directory and connection before every grant, release and completion.

On the first bidirectional stream exchange `hello` then `prove`, member
first in each round. Each hello's challenge is 32 random bytes. The
holder echoes the member's request nonce in both replies. Sign
`H("historyProof", [genesis, memberEndpoint, holderEndpoint, memberHello,
holderHello])` with the transport identity; both hellos here are the
exact encoded CBOR frames excluding their four-byte lengths, as byte
strings. Prove fields are `[deviceOrNull, endpoint, signature]`; the
member cites the exact device certificate ID binding the authenticated
endpoint, the holder uses null. Require `history.sealed`, `generalEpoch`
and `generalInventory`. Reject reflection, a different network or
genesis, unknown requirements and unnegotiated operations.

The holder advertises one optional `history.boot.` followed by 32
lowercase hex digits in its supported list. Generate those 16 random
bytes once per serving process, independently of the fresh per-lane
challenge. The signed transcript binds the advertisement. Reject
malformed or duplicate boot tags. Absence means a legacy holder with
no observable restart. The tag is a reconnect hint, never a credential
or proof of a restart. Count even authenticated changes against a local
limit, since a holder can invent them.

Before any object operation, exchange `sync [controlRoot]` under a fresh
request. For different roots exchange the two public signed directories,
member first, using `directory [digest, length]` and contiguous `put`
chunks scoped to genesis, with BLAKE3 over the exact public directory
JSON and a 64 MiB limit. Verify the union independently; the received
directory cannot replace local controls, consent, addresses or the
allowlist. `ready [mergedRoot]` requires the same root at both ends.
Replace the reader session on a change to its directory. A change to
the holder's directory invalidates outstanding work on older views.
Coalesce inventory changes on a separate unidirectional stream per
`changed` hint under the sync request. A hint cannot advance a pin.

For General, `heads` returns `[handle, signedIndexOrNull]`. `page`
contains `[handle, targetID, first, last, wires, nextOrNull]`; the exact
signed wires provide the inclusion proofs. `want` for upload carries
`[handle, part, length, 1, digest, manifestOrNull]`; on download use
`get [handle, digest, length]` as one object's credit. Use `put
[handle, digest, offset, bytes]` for either direction, at most 512 KiB
per chunk. Never grant or assemble a second concurrent object in the
same direction. Reject empty chunks, gaps, overlaps and excess bytes.
Reply `stored [receipt, signedIndex]` only after commit. Capture both
at the same head, even if a concurrent upload advances the inventory
before transmission. A missing entry leaves an
unresolved gap and does not block fetching subsequent entries.
On a well-framed `want` or complete upload, `error [denied, digest]`
or `error [invalid, digest]` refuses only this object. Continue with
other objects on the same session. Never offer retired objects or
objects whose certified writer no longer has General authority. Lost
authority for the session itself, invalid framing and storage failure
remain terminal for that session.

| State | Input | Result |
| --- | --- | --- |
| Disconnected | Configured, designated endpoint and eligible member | Dial history; start fresh request IDs |
| Subscribed (even empty) | Transport closes after a successful pass | Retain the last verified custody evidence, mark offline, and allow one immediate replacement. Clear earlier claims on entering the next checking pass. |
| Replacement | Transport closes again | Re-arm on a complete authenticated pass that advanced the verified inventory or has a different advertised boot tag. Never on a repeated head, receipt, unverified hint or partial pass alone. No more than three automatic replacement dials without verified progress or a local wake. At the third changed boot without progress, report `stalled` with reason `repeated restarts` on disconnect and retain earlier custody evidence. |
| Offline or repeated restarts | New local work, changed endpoint addresses or relay connectivity returns | Reset the replacement allowance and coalesce into one fresh dial. Keep storage errors, unsupported features, conflicts and missing evidence stopped until resolved separately. |
| Negotiating | Unsupported ALPN, failed proof or lost designation | Close this lane; leave ordinary delivery independent |
| Authenticated | New local work or changed inventory | Pin a finite inventory pass; coalesce further changes into one following pass |
| Missing | Local or remote object needed | `want` the declared size and count; grant only within remaining budget |
| Granted | `put` or `get` | Check request, direction, digest, remaining credit and contiguous offsets. Stage bounded chunks outside the live inventory. |
| Receiving | Final chunk | Verify complete object, persist and publish atomically before confirming. Never advertise partial objects. |
| Receiving | Bad bytes, cancellation, disconnect or lost authority | Discard staging and release reservations; reject stale completions |
| Full | `want` exceeds remaining budget | Refuse without eviction. Resume on explicit capacity change, never timer retry. |
| Stored | Repeat or lost reply | Verify exact bytes; acknowledge idempotently without a second charge |
| Missing | Listing retires the claimed writer’s object | Keep the gap unless the exact object is independently authenticated. A local pre-cut record can supply metadata for this check even when its writer may no longer deposit; do not offer its bytes. |
| Any | Holder crash | Restart with no sessions or credit; discard uncommitted staging, verify the committed index, objects and charges before serving |
| Restart or read | Missing object or bytes no longer match the verified copy | Quarantine that address in place. Report the loss, answer `missing` and refuse new receipts for it and dependent deposits. Serve other objects. Keep the signed history and charge; a lost copy is not retirement. |
| Reading | Transient I/O failure without evidence of damage | Fail the request and close the lane without marking the object missing or changing charges. On open propagate the failure; never issue a fresh receipt on a failed read. |
| Exporting | Member cannot read one local record | Report the failed read and skip that record. Continue the pass without claiming or releasing that copy. A reserved wake must still match its exact object or close. |
| Quarantined | Restart with restored bytes | Check the restored object and its parent against the original signed entry before serving. No new inventory position or charge. |
| Restart | Missing or damaged inventory, or valid bytes contradict the signed inventory | Preserve evidence and stop serving. Restore a matching backup or replace the identity. Never silently start a new log under the old key. |
| Any | Inconsistent credit release or failed publication | Fence the store until verified reopen; do not reuse uncertain credit. |
| Active | Member removal or device retirement | Deny all new requests by that principal, cancel in-flight work and reconcile retained objects |

### Capacity wakeups

Negotiate optional `history.capacity` in the signed hellos. Without
it a `full` response ends requests for that digest until the next
session. Other objects may proceed; never wait for an unnegotiated
wake. With it,
retain one demand per lane (bounded by the session limit) and serve the
oldest fitting demand per stable account in round-robin account order.
Use the same account and shared byte limits for delayed and fresh credit.
Never promise the transient free space between releasing staging credit
and installing the final charge.

Prevent smaller requests from continually consuming partial refunds.
When a turn cannot fit **only because of outstanding reservations**,
give the first such demand priority for the next available credit.
Protect at most its requested size. Count that account's existing
charges, including reservations, against its quarter even when computing
the global protection. Thus a refund can turn a hold into protected
space, but an account cannot immobilise more than its quarter. Other
accounts can still use surplus global space. Do not block
anything for a request that would not fit even if every reservation
were returned. Recompute eligibility after a commit, refund, removal or
lane cancellation. No evictions, extra charges or advance promises;
only a full reservation earns a wake. Duplicate custody checks need
no new space and remain independent. A retry consuming credit already
held for it does not compete for that credit again.

There is no application idle timer for an upload or unredeemed wake.
Credit is released on completion or lane teardown, including transport
idle closure. A peer keeping its transport alive can hold it indefinitely;
the account cap applies for that entire interval.

| State | Event | Effect |
| --- | --- | --- |
| Sending | `capacity [handle, full]` on `want` | Park the event ID, part, digest and request nonce, not the bytes. Coalesce later uploads behind it. Continue reads, control synchronization and inventory passes. |
| Parked | Space freed or another writer committed this address | Recheck permission and reserve the exact credit (none for duplicates) before pushing `capacity [handle, available]` on a unidirectional stream under the parked nonce. No other wake authorizes resumption. |
| Available | Original event is still eligible and yields the same object | Repeat `want` for the exact object with fresh nonce. Consume the held credit only once. Check for duplicate custody and policy changes again before granting or confirming. Resume the rest of the local pass after this request. |
| Parked or available | Stale source, consent withdrawn, authority lost or connection closed | Close the lane and release its place and any credit. Never substitute an unrelated object for the parked one. |
| Any | Another account cannot fit even after all refunds | Skip it without losing its place. Do not let an account with multiple devices take several turns ahead of another waiting account. |

### Bounds and recovery

Limit frames to 1 MiB, collections to 256 entries, and one active object
per direction per session. Manifests may exceed a frame; bound assembly
by the existing 128 MiB manifest limit and local quota. Reserve before
allocation and charge metadata as well as payload. Keep inventory
entries independently recoverable after restart. A receipt proves
custody at one instant only. It is neither member delivery nor a read
receipt; a silent holder can omit data.

Check public signatures and parent bindings at admission and reopen.
Derive read checksums only from those verified bytes. Read outside the
shared inventory lock and check live authority again before release.
For a large manifest, verify its complete digest and remember a digest
per 512 KiB chunk. Release the large-read permit **before** sending
the grant. Read through the same file descriptor, checking the chunk
digest and live authority again before each `put`. Limit blocked sends
to one chunk per lane. An invalidated or changed source after a grant
closes the lane; the receiver discards incomplete data. A quarantine
does not advance the signed inventory, so a previously issued receipt
may remain visible until the next check. It attests to the earlier
verified instant, never present availability.
Stage each upload under its reservation. After the final chunk is
synced, admit at most two simultaneous upload verifications, separate
from the two large download slots. Authenticate the staged file and
any live parent outside the inventory lock against a pinned directory.
Publish only the verified file after rechecking that directory, the
connection, depositor, parent and reservation under the lock. If a
concurrent upload won the address, verify the winner like any other
repeat before issuing a receipt. Drop unused credit on every exit.
Retain at most one verified manifest at a time during a member download
pass, grouping sibling deposits to avoid fetching a large parent for
every post. A new pass retries no gap solely because it exists.

The operator sets a total byte budget. Limit each depositing stable
account to one quarter of that budget across all its devices, including
reservations, and apply the stricter courier sublimits. This is not
Sybil resistance: an inviter can admit multiple accounts to exhaust
the shared budget. Require an operator allowlist of stable depositing
accounts. Start empty; directory merges never expand it. Recheck at
reservation and commit. Removing a depositor stops new writes; neither
this list nor a grant bypasses live membership. Reserve 1 KiB
per object for accounting in addition to actual object and index storage.
Round-robin waiting accounts when space returns. Refuse reductions below
usage. No unauthenticated or removed member may get, put, list or reserve.
On an authenticated removal or device revocation, prune that author's
General deposits and unreferenced manifests from automatic storage,
and release that principal's blob references. Log retirements before
deleting last references; never delete shared bytes while live references
remain. Other members retain their witnessed history. Keep log evidence
charged. When evidence alone fills a volume, expand it or replace the
holder with a fresh identity; never rewrite old signed heads.

See [storage UI transitions](conversation-states.md#blind-storage-ui).

## Checks

Generate roster histories with independent member and holder grants,
retirement, pairing, removal, collisions and reordering. Compare the
effective set and ordinary rights with an independent ledger. Exercise
old and malformed controls, wrong keys, issuer replacement and replay.
Generate paged transfer histories with credit exhaustion, changed
inventory, duplicate results, partial writes and cancellation. Check the
stored bytes and all holder-visible frames for synthetic plaintext and
secrets. Exercise a real author → holder → reader with the author offline
at fetch, a restarted holder, a missing or corrupted manifest, duplicate
direct sync, a retired holder and post-removal epoch exclusion. Include
level-2 pause, founder split and reissue, copied recipient suppression,
invalid chat and voice dials, membership, DM-target and mixer exclusion,
inventory truncation, cross-account capacity progress, disabled storage,
offline DM pickup with only a holder online and ciphertext blob checks.
