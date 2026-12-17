# Recovering a conversation from peers

Design for review, revised 2026-12-12. The [paired recorder](recorder.md) and
[endpoint backup](contract.md#offline-endpoint-recovery-cli-only) exist
today. Neither recovers a conversation onto a new device. The experimental
paired catch-up path only restores some posts from their original author.
The [network driver](contract.md#network-profiles) implements a signed
roster and multi-hop catch-up for General and Safe mode text. The separate
`event` fixture verifies posts and replies under pinned grants. Neither
implements the general recovery guarantee described here.
The decisions below are requirements; the mechanisms are proposals
unless explicitly described as implemented.

General now uses [sender epochs and offline checkpoints](#sender-epochs).
An existing profile can recover its text from content-addressed sealed
objects, including [a share from another reader](#sharing-general-history).
An [offline code pinned at creation](recovery.md#recover-after-device-loss) and a
member's signed offer can restore account keys in a fresh profile.
Always-on storage peers, cloud storage and the private membership protocol
below are planned.

## What a person should get back

* Recover **every accepted, retained message**, including one's own
  posts. Every network member belongs to every public channel, with
  all prior ordinary history. Safe mode has a one-week retention window.
  In a private conversation the inviter chooses whether to share prior
  history with the new participant.
  Every client restores a recent window first, then caches all authorized
  ordinary text locally, including on a replacement device.
  Show a channel directory. Let each person turn off notifications,
  hide a channel or grey it out locally. Membership and sync continue.
  Calendar entries and watch parties belong to a conversation: everyone
  in the network for public channels, only participants for private
  conversations. An old party need not appear in the active list.
* Any peer can keep and serve encrypted history, including that of a
  conversation it cannot read. By default clients neither receive nor
  store history for conversations they do not participate in. Sign all
  native messages, including public posts, private group messages and
  direct messages (DMs).
  Recovering old keys sacrifices forward secrecy for the archive.
* Keep attachment cards with the text. Fetch attachment and media bytes
  on demand, including from search results. Evict cached media by size
  and use. Leave personal libraries and saved copies under their owners'
  control. Imported messages identify the importer who signed them.
* Local storage preferences are reversible. Write a persistent history
  binding only with the first publication or saved checkpoint. Opening
  the profile, inspecting storage preferences and declining an offer
  must not bind it.
* Keep verified history readable with keys already held after leaving
  or removal. Others still see a removed member's accepted history.
  If new evidence undermines a message's authorship or authorization,
  hide the row and its effects from the verified view, retaining the
  evidence. Two authentic texts signed at one position are an ordering
  conflict: show both with a warning. Prune erased bodies but retain
  evidence of erasure.
* Keep compatible generations working together. Breaking changes should
  be rare. If the peers cannot speak a common full protocol, keep basic
  text messaging available in **safe mode** and explain the need to update.
  A missing optional history feature alone does not trigger safe mode.
  Both protocols honor the [critical control pause](#critical-founder-controls).

## Example: replacing Alice's device

Alice restores her account keys from a backup and authorizes a new device.
She asks Bob and a recorder for the history of their conversation. Bob has
Alice's first message; the recorder has both that message and Bob's reply.
Alice's device decrypts both copies of her message, verifies her old
device's signature and shows it once as **sent by Alice**. It verifies
Bob's reply independently and connects it to that message. The recorder
learns neither the text nor the reply relationship. Restoring a sent
message does not put it back in the send queue or manufacture a receipt.

If Bob replied today to a post from years ago, show his reply immediately
with a placeholder for Alice's post. Fetch that post by ID without waiting
for the years in between. If no holder has the file behind an attachment,
show the attachment and its missing bytes separately. A successful request
to one holder does not establish that the conversation is complete.

## Decisions

**Storage is voluntary.** Anyone, even a nonmember, can store, copy and
serve ciphertext. No role, invitation, approval or holder list is
required. A peer opts in to receive other conversations'
encrypted records, chooses how much storage to provide and can decline a
transfer. Storage conveys no decryption or posting rights. Others can
copy the archive and take over without its operator's signature.
Volunteers may learn device and conversation IDs and message order.
Storage alone must not reveal content. See [sealed history](#sealed-history)
for the proposed wire exposure.

**Storage confirmation.** A signed confirmation from one eligible
holder chosen by the sender suffices for **stored**. The capability
`confirmStorage` is open network-wide to all holders by default,
including nonmembers, for both history and recovery bundles.
Restricting it to peers that prove
reliability must not prevent others from storing or serving ciphertext.

**Opaque relay.** Peers can pass along sealed history without decrypting
it. Preserve the original bytes, including extensions a relay does not
understand. Relaying a record neither endorses it nor permits applying
an unknown operation.

**Ordering.** Live and recovered messages share one order, independent
of arrival time. Show one gap placeholder per known missing message.
Fill it in place if its position is verified; a provisional position
can move. Insert messages where they belong and preserve the reader's
place. Mark any message inserted above a message already displayed
on **this device** as **Arrived late**.

**Reading requires keys.** Network admission includes keys for all
retained public history. Any current member of a private
conversation may invite another person, including to a DM. Let the
inviter choose **From now on** or **Include previous history**.
Tell all members who invited whom and which choice
was made. A member can already disclose what they can read; private
confidentiality depends on every participant. Never imply an inviter
can supply keys they lack. Distinguish an incomplete key set from an
empty history. Adding a reader cannot make them an author of past work.

**Membership.** Any current network member can invite a friend using
an everyday certified device. Trust the inviter for the genesis record
ID. Public channels need no separate invitation. Anyone can
leave a private conversation, including a DM.
Rotate keys for the remaining members; the departing account gets no
later keys. Nobody can remove another person from a private conversation.
To exclude someone who has not left, start a different conversation.

**Member connections.** Each installation starts with direct UDP and
the operator relay set, with public Iroh fallback. Invitations,
pairing and recovery never supply a relay URL or mode. With a
[locally configured relay](../README.md#connect-across-nat),
member connections default on in all relay modes,
including for older relay settings with no member preference. An explicit
off choice limits links to exchanged contacts. Otherwise, devices that
mutually select each other from the active certified roster can sync even
when the inviter is offline. This grants no additional history access or
storage rights.

**Network authority.** Will Kelly is the founder and initial administrator.
One administrator alone or **three distinct currently trusted accounts**
co-signing the same action can grant or withdraw another member's
trusted status or remove an ordinary member from the network. The
subject cannot count toward the three. Nobody can remove the sitting
administrator. To reject that authority, fork with a separate genesis.
For a compromised login service with an intact founder root, see
[recovery onto a new network](#recovery-onto-a-new-network).

**Administrator succession.** Send a signed heartbeat automatically
each week. A heartbeat or any administrator operation resets the silence
clock. Warn at 21 days. After 30 days of silence, three distinct,
currently trusted accounts other than the administrator may jointly
propose a successor. Allow seven days for the old key to cancel.
The same three must still be trusted when they finalize.

Finalization spends the old authority. The successor becomes
administrator and the previous administrator remains an ordinary
member. Show old-key activity revealed later as audit evidence only;
backdating cannot undo succession. Conflicting finalizations of the
same authority void both. Require explicit resolution citing both;
ordinary chat continues throughout.

**Network removal** ends participation everywhere, including private
conversations. In the recovery design it fixes the accepted heads for
the removed account's devices. Drop posts beyond those heads, even if
written earlier but unseen at removal. Removal cannot recall keys or copies or prevent
storage of ciphertext. A person may return with a fresh identity and
a new invitation; that does not restore prior roles or private access.

**Capabilities.** In ordinary conversations, including private groups
and DMs, record and check explicit grants from the first membership.
A role such as moderator is a named set of capabilities. By default
everyone has all ordinary capabilities, including posting, replying,
editing one's own posts, reacting and inviting. No channel role can
expel a member, confer network administration or authorize erasing
another author's message.

**Moderation.** By default everyone in an ordinary public channel, group
or DM can hide a message or undo anyone's hide. Both actions can be
casual, expressive and frequent: make them cheap, reversible and
attributed, with no separate toggle cap. Readers can reveal a hidden
message locally without sending `unhide`.

**Window handoff.** Start the recent window with one signed summary
from a named, authorized existing member, preferably one also serving
as an eligible holder. Include ordering, membership and active hides
with their actors. Never replay historical toggles to a newcomer.
Storage alone confers no authority to summarize.

**Authorship.** Authors sign their own messages. Only the author can
sign an erasure of a message. No moderation capability overrides this.
A witness can establish inclusion, not authorship.

**Private proof.** A participant must be able to prove to an outsider
what was said in a private group or DM. Disclose the selected original
signed event and body, device certificate, account chain and membership
proof at that revision. With an independently verified binding between
the person and account key, the outsider checks the device's authority,
signature and body commitment. Without that binding the proof identifies
an account, not a person. Share no conversation keys or other message
bodies. The proof can expose metadata and can itself be passed on.

**Reactions.** Keep the shared technical budget per message. One person
can exhaust it for everyone. This is an accepted tradeoff, not a product
quota or a per-person allocation.

For a future revision, consider keeping current reaction state rather
than a permanent history of every change. The proposed set of allowed
reactions is a per-network table, possibly with a personal overlay.
The format and policy are undecided.

**Live state.** A shared folder is transient, per-device state. Its
listing and withdrawal do not belong in the conversation log, history
snapshots or offline replay. The same model is proposed for small apps.
Their executable modules may need a durable content-addressed home,
possibly R2 with an adapter announcing available WebAssembly modules.
Separately, a future NAS service could cache popular files by digest
without copying files it already holds. Neither service is part of a
folder share.

**Compatibility.** Only the incompatible link degrades to text. Name
the side reporting the lower generation as needing an update. If the
generations match, say one peer needs to update without guessing which.
Pass each `#safe-mode` post along to everyone in the network with the
original author's signature. The live channel has no conversation
encryption. Never downgrade a protected send into it.

**Safe mode.** Plain text posts only, never replies. Limit text to
**16,384 UTF-8 bytes** and show the byte count and limit in the composer.
Keep the body for about a week from first local receipt. Keep unsent
local posts until another device confirms the full body, then apply the
original deadline. Use signed time for display only. Flag times more than
five minutes ahead of first local receipt; never reject a post because of
its age or skew.

Peers receive the same post at different times. To stop them passing
expired text back around, keep its signed header locally until **eight
weeks from first local receipt**. Neither duplicates nor a detached body
fill restart either clock. A replay guard alone is never offered to peers.
Relay bare headers only for device continuation or evidence, and keep
those as needed.

Even a helper retaining text indefinitely stops offering or serving its
body four weeks after first local receipt. Exempt the author's own queued
original until another device confirms the body. A chain of fresh recipients
can outlive the guard; once it expires a surviving copy can be recovered.

**Imports.** Retire the operator's temporary import key at closure.
It is neither the Worker's key nor a permanent network root.

## Public channels

With the exact `generalChannels = ["#general", ["create", "post"]]`
grant, an active General writer can create public channels and post text
in them. With `generalFiles` the writer can also post files. These
channels share General's audience, sealed history, device
sequences, removal witnesses and archives. They have no independent keys.

New networks grant both operations to every member. On an older network
the founder can add the same grant with a signed `generalFeature` control,
as for replies and reactions. This is a network-wide default. There is
no per-member override or control to withdraw it yet. Future restrictions
need a higher-level, must-understand control so readers that cannot enforce
them stop sending. See [proposed capability commitments](#proposed-capability-commitments).

Renaming and archiving are pending. Give each its own explicit capability
and signed operation targeting the original creation ID. Neither operation
should change that ID or require rewriting posts, drafts or read positions.

The signed General body requires exactly one matching typed extension:
`channelCreate: true` with the bare name as text, `channelText: bytes`
with the 32-byte creation event ID as its value, or
[`channelFile`](files.md#public-channel-posts) with the same ID before
the file fields. Older couriers retain the
required extensions as opaque bodies. A post is visible only with a
verified, authorized creation at a strictly lower signed depth. Request
recent missing creations by ID, including when a post observes only newer
heads. Text and files share the same bounded lookup window.
Withdrawing a creation hides the dependent posts from active readers
without deleting evidence or moving the posts into General. As with
General, a removed member keeps a local view of the history already on
that device. This view grants no signing or forwarding authority.

## Pending policy

Before enabling the affected operations, settle:

* Evidence of elapsed time and clock disagreement during succession,
  secure automatic heartbeat signing and resolution authority when
  finalizations conflict.
* Concurrent changes to trust and actions relying on disputed grants.
* Voluntary network departure, readmission of the same removed account,
  direct removal of a trusted member, administrator appointments, other
  powers and directory governance.
* Who may create a private channel and authorize its initial membership? Who
  may change roles or reconcile competing changes? Do network
  administrators have any additional channel rights?
* Treatment of accepted moderation by someone later removed; tombstone
  durability and recovery of erasure keys.
* Safe mode summary grants under the network roster.
* Budgets for gaps and their proofs.
* How to establish reliability and restrict confirmation eligibility.
* Import approval and unset cutoffs.
* Scope and number of vouches and their effect on identity recovery.
* Any forced-update policy.

**Separate follow-up:** design client-side rate limits and rejection
rules, with server-side storage of preferences. Enforce blocks both on
clients and on relays we operate. Relays refuse to forward traffic or
broker hole punching between blocked keys. Clients refuse connections,
delivery and forwarding even over direct links that bypass those relays.
The host and protocol remain open questions. These
rules are independent of how much history a device keeps.

## Proposed topology

A holder is any peer providing storage, possibly headless. The
backend supplies immutable put-if-absent, verified read, durable conditional
head replacement and deletion of unreferenced bodies. Each holder signs
its own receipts. A directory may advertise its key, routes and capacity;
that list is not an allowlist. Sync every conversation the account
belongs to. Other conversations require explicit storage opt-in.

Devices persist locally before sending and queue deposits to willing
holders. A holder can forward opaque objects or addressed batches to
another. Show **stored** for complete qualifying receipts from one
chosen holder. Proposed **replicated** means two distinct such holders.
Count holders, not backend copies. Without qualifying confirmation
show **local only**, even after delivery. Ordinary readers help fill gaps.
When replacing a holder, compare opaque inventory and verify read-back
at the destination. An authorized reader checks recovery
against saved heads before retiring the source. An unavailable holder
is a degraded state, not permission to evict history.

Plan for always-on peers to store and serve years of sealed ordinary
history, including [signed Discord imports](#migration-and-imports).
Fetch the recent window first, then fill the local text cache from older
ranges of consolidated Iroh blobs in the background. Give scroll-back,
search and missing reply targets priority over that background work.
Verify each range against the historical cut and membership evidence.
For imports, also verify the bridge's authorization, signature and
inclusion in the approved manifest. Keep Safe mode separate: neither
forwarding nor restoring a copy restarts its local retention window.

### Consolidation and coverage

An **authorized reader**, possibly also volunteering storage, verifies
and consolidates each stream in 64-event ranges (1–64, 65–128, …).
Split at handle or epoch changes; close a short range on a witnessed
cut. Keep the live tail as individual deposits. In sequence order pack
length-prefixed original sealed deposits into immutable Iroh blobs,
separating headers from prunable bodies. Do not re-sign authors' work
or re-encrypt deposits. Distinguish gaps from verified erasure, Safe
mode expiry and [compacted moderation history](#moderation).

The reader signs and seals a `segment` manifest. It binds the stream,
range, part, blob hash and length, and an ordered map from sequence and
inner record ID to deposit ID, offset and length (or gap, erasure or
compaction evidence). Publish it through the reader's encrypted
manifest chain.
Outside, a `batch` lists only the information needed to address and
check the sealed objects. A holder verifies the batch bytes and outer
commitments, stores them and serves objects or blob ranges by address.
It neither builds nor certifies conversation ranges.

Readers check the Iroh range proof, both maps, bounds, original
signatures, membership, dependencies and continuity against known
heads. A packer's signature does not replace any of these checks.
Different packers, seals or valid signatures may yield different blobs.
Union by verified inner ID, retaining fork evidence. A holder can prove
coverage of a named inventory of deposits; only a reader can report
recoverable messages at named heads with available keys, proofs and
bodies. A missing blob is a gap, never an empty conversation.

### Reading a window

Proposed initial window: the newest 64 authorized, retained originals
per conversation in display order, or all if fewer. Include hidden and
muted channels.
Count `post` and `reply` (only plain `safeEvent` in Safe mode). Include
all operations from the first selected post through the advertised
heads; edits, reactions and moderation do not consume slots. The cut
immediately precedes that first post, not necessarily admission.

Fetch one sealed `window` with the messages. Check its signed network,
conversation, `readerAccountID`, coverage and `handoffRevision` against
the request. At that revision verify the existing member's device,
`summarize` grant and both parties' read access. Use the conversation
membership ID for this revision, or the network control root for Safe
mode, distinct from the admission ID on each `safeEvent`.

**From now on** sets a lower bound even for a short window. Build all
indexes and proofs within the grant, including neighboring leaves.
For earlier dependencies use only opaque position witnesses from the
coordinator's signed admission `boundary`. Never disclose or fetch
earlier messages, authors, moderation or archive locations.

**Rendering.** Check each row's original signature, body commitment,
grant and visibility. Supply position and inclusion witnesses with
the window for every cross-cut predecessor, target and head cited by
a frontier delta. Missing order evidence alone, including a missing
frontier, permits provisional display with **position not yet verified**.
Missing authority or visibility evidence leaves a gap instead. Neither
case blocks other rows.

**Settlement.** Trust the named signer for pre-cut state, never another
author's words. Independent settlement requires auditing the underlying
signed headers or resuming from a locally verified boundary. Neither a
summary nor provisional display advances that cursor. Today's public
fixture keeps prefix headers in memory and accepts only local,
same-scope boundaries.

**Old targets.** Render the reply with a missing-parent placeholder.
For each readable target outside the window, fetch only its signed
original and body by ID, with grant and inclusion proofs. Check scope,
authorship, visibility and erasure before filling the placeholder.
Coalesce requests by network, conversation and ID; bound outstanding
IDs and bytes per peer and overall. Never wait for the target or chase
its own dependencies to render recent messages.

#### Proposed window commitments

These roots belong to `window` only; never substitute roots with the
same field names on other records. Use the [record hash](#signed-records)
`H(tag, [level, entries])` with the text tag below. Level zero contains
`[key, value]` leaves strictly sorted by deterministic CBOR key bytes.
Higher levels contain `[firstKey, lastKey, leafCount, childHash]` for disjoint,
ordered children one level down. Pack 256 entries per page from the
left except the final page at each level. Stop at one root page; an
empty set uses `H(tag, [0, []])`. Fetch pages by hash, not nested
trees. Check paths, levels, bounds and counts. Prove a range with
all its leaves and both neighbors or tree edges, even for absence.

| Field | Tag | Key → value | Check against |
| --- | --- | --- | --- |
| `cutRoot` | `window.cut` | `membershipIDAtCut` (null in Safe mode) → `networkRootAtCut` (one leaf) | Signed controls and ancestry to handoff |
| `headsRoot` | `window.heads` | `stream` → `[sequence, headID, depth, frontierRoot]` at cut | Known tips, checkpoint and frontier deltas |
| `coverageRoot` | `window.coverage` | `[epoch, stream, first]` → `[last, lastID]` through handoff | Both grants; inclusive, nonoverlapping ranges and advertised end heads |
| `activeRoot` | `window.active` | `[messageID, hideID]` → `[actorAccountID, membershipIDAtHide]` | [Original hides and grants](#moderation) |
| `positionsRoot` | `window.positions` | `eventID` → `[stream, sequence, previous, depth, frontierRoot]` | Head inclusion, dependencies and available signed headers |

`positionsRoot` indexes covered pre-cut events. For each cross-cut ID
prove its position, covering range and stream head against the three
corresponding roots. `frontierRoot` commits the frontier after
that event, using the same paging under `window.frontier` with
`stream` → `[sequence, headID, depth]`. Supply the last authorized
checkpoint and subsequent deltas needed to resume each cut head,
starting at the admission boundary if later. Check extensions from
that frontier, including unchanged entries at the next checkpoint.

Paths prove inclusion in the signed claim, not actual chain ancestry.
Verify controls, grants, original signatures and available links
independently. Trust the signer for unseen prefix continuity, positions,
frontiers, completeness of coverage and unreversed hides until audited.
Resolve locations through authenticated manifests: repacking changes
addresses, never event identity or position.

**Comparing summaries.** Validate each signed scope and handoff revision
first. Compare facts only on overlapping authorized ranges in the same
conversation and network. For different cuts or revisions, prove ancestry
and apply verified intervening changes before comparing state. A later
reversal alone is not a contradiction. Keep incomparable cuts separate.
On contradiction, retain both proofs, mark disputed state **unknown**
and withdraw dependent positions and effects. Hide rows whose authority
or visibility is in doubt. A repeated sequence alone does not call
either into question. Recompute from signed evidence, never arrival
order; stop settlement at the last undisputed boundary.

#### Recovery from an earlier device

**Proposed recovery boundary.** On closing a 64-event segment or a
short final range, stage the verified cut for the next encrypted recovery
bundle. Include the last verified checkpoint and the remaining deltas
through that segment's tip. Authenticate the cut with
the device's certified signing key and bind its digest to the account's
signed bundle generation. Include network, conversation, applicable
control roots and, for each stream, the verified tip ID, sequence, depth
and frontier. Commit to a range index of prior header facts and quarantine
decisions so a reply, competing branch or frontier proof that crosses the
cut can fetch just its evidence. Store the encrypted index nodes as
content-addressed blobs with the bundle's holders. The recovering
account trusts its own prior verification, not a new authority for
other readers.
Validate the device certificate and authority at the cut and the bundle
chain before use.
Discard cuts from subsequently revoked devices and recheck affected
rows. A compromised device can lie until its revocation is known.
Use a cut covering another only after checking ancestry and consistent
control roots. For incomparable cuts start at the last common verified
boundary, fetching both sets of evidence; never take per-stream maxima
or combine independent quarantine decisions.

Without a usable boundary, still fetch recent rows first. Show
**position not yet verified** for missing position evidence. Never
apply pending effects or advance a settlement cursor past a gap.
Discover encrypted manifests through inventory pages. Use Iroh blob
ranges for requested pages and individual deposits for isolated targets.

A sleeping phone is never counted as infrastructure. Persist cursors,
pending sends and verified heads across suspension. Resume text catch-up
from durable state on foreground or transport events. Under storage
pressure, evict cached media and retain ordinary text. Never evict the
only known copy.
Phones will also need push; a wake-up is a hint, never message evidence.

## Wire proposal

### Compatibility and text safe mode

Freeze the [network text protocol](contract.md#text-only-connections)
before first release. The paired development fixture is not that protocol,
and its two-party statements never enter a network. A full-only
binary cannot fall back retroactively. Preserve boot and announcement
streams. Offer compatible full ALPNs first (today `lalia/chat`), then
`lalia/text`. Give incompatible full protocols distinct names. Install
**Safe mode — text only** on a link only after authenticated negotiation
of `lalia/text`, authorization and a valid generation exchange. If ALPN
negotiation finds no match, the handshake times out, the preamble is
malformed or either security check fails, leave the link offline.

The full-protocol generations are self-reported update hints. Name
the lower-generation side as needing an update: **this device** or
**the other peer**. If equal, explain that one peer needs an update.
Neither value proves software version, capabilities or intent.
Only that link degrades. Keep other drafts and queued work until a full
reconnect and fresh permission checks. Never strip attachments, flatten
replies or convert a sealed DM to get a message through.

`#safe-mode` is a **channel**, distinct from the link state. Make the
same channel available to every network member over full routes as
well as text routes. Require explicit selection and its own draft.
Before typing, show the network audience and lack of conversation
encryption. Keep authenticated encrypted Iroh transport and membership
checks. Acknowledgment by a courier means only that peer accepted the
post. It does not prove that everyone received it or that a qualified
holder has issued a storage receipt.

**Implemented network path.** Members offer verified posts across full
and text links, including to peers with no direct link to the author.
Check membership and the original author's
certified device signature at every hop. Forward the same signed event;
never substitute the relay's identity. Use the [network packet](contract.md#text-only-connections)
with a signed `safeEvent` in the Safe mode conversation from genesis.
Use the author's admission record as membership evidence. Bind the signing
device to the network roster; a signature alone never grants membership.
Preserve the exact signed bytes across hops, including optional fields.
Never forward a pair-scoped record into a larger network.
Deduplicate by verified event ID across routes to stop forwarding loops.

Restore Safe mode on either link from retained packets within the
serving window. Offer recent arrivals first, including the recipient's own
previous posts. Project them in signed depth and ID order, leaving
placeholders for known gaps. Never re-author restored text. Keep this
short-lived public channel out of permanent ordinary-history archives.
For Safe mode only, two otherwise valid signed posts at one device
position remain readable with a conflict warning. This channel has no
moderation, reply or administrative effects to settle. A later post
does not inherit the warning. Continue from the greatest known device
sequence, using the greatest event ID to break ties deterministically.
This chooses a predecessor, not the truth of either message. Retain
the witness needed while a conflicting body survives and one signed
continuation header per writer after expiry.

### History transport

**Implemented:** [Safe mode sync](contract.md#public-network-sync)
serves a retained `safeEvent` by ID on either route. Membership proofs
travel separately. **Proposed for sealed history:** resolve the signed
ID through the authenticated index to an outer deposit ID or blob range;
holders need no inner IDs.

Use a separate Iroh connection with ALPN `lalia/history`. Offer it to
configured peers independently of `lalia/chat`. An old endpoint rejects
the new ALPN without ever seeing a new chat frame. Cache that result for
this connection only. Never infer support from an app version.

Each frame is a four-byte unsigned big-endian length then one deterministic
CBOR array `[verb, request, fields]`. Use RFC 8949 core deterministic
encoding, unsigned integers, byte strings, UTF-8 strings, arrays, maps
with unique text keys, booleans and null only. No indefinite lengths,
tags, floats, duplicate keys or alternate encodings. Reject a length over
1 MiB before allocation, depth over 16, or more than 256 entries in one
collection. Split large indexes into authenticated pages. Media uses the
file transport. A request is a fresh 16-byte nonce, echoed on every
reply; a reconnect invalidates outstanding requests.

| Verb | Fields in order |
| --- | --- |
| `hello` | network, endpoint, challenge, supported features, required features |
| `prove` | device certificate, storage peer key or recovery key, signature of both hellos (dialer first) |
| `heads` | handle, known index root or null |
| `range` | handle, pinned index ID, inclusive first and last inventory positions |
| `page` | handle, pinned index ID, entries, inclusion proofs, continuation or null |
| `get` | handle, object or page digests |
| `want` | handle, operation, requested byte and object counts |
| `grant` | original request, byte and object credit |
| `put` | handle, deposit or batch descriptor, detached bytes or Iroh blob reference |
| `prune` | signed prune instruction, tombstone commitment and custody proofs |
| `stored` | signed receipt |
| `changed` | handle, new signed root |
| `cancel` | original request |
| `capacity` | handle, `available`, `queued` or `full` |
| `courierReady`, `courierProbe` | [Negotiated courier](blind-holder.md#courier-over-history) only: account-free direction readiness or probe |
| `courierDeposit`, `courierOffer` | Negotiated courier only: opaque ticket and body, never entered in an inventory |
| `courierResult` | Negotiated courier only: request nonce and bounded result; no forwarding |
| `error` | `unsupported`, `denied`, `missing`, `invalid` or `stale`, relevant digest or null |

Sign both hellos and the ordered transport endpoint IDs with the key
proved by each side. Storage peers need only their own identities;
validate authorship and membership separately when interpreting a
record. Features
are independent names such as `history.signed`, `history.sealed` and
`history.import`. Use the intersection. A missing requirement blocks
the operation and anything that depends on it. Unknown verbs get `unsupported`.
Unknown optional signed fields travel unchanged. For an unknown required
field retain the opaque object, show a gap and do not apply it. Serve
an older representation only when the request accepts its exact format.

`want` registers demand once. `grant` is flow control only. Reserve
credit before sending data in either direction; a receiver grants
more as it commits or frees space.
`queued` parks the request with zero credit until a `grant` arrives.
Bound the waiting set per principal; combine further local demand behind
one waiting request. On disk exhaustion push `full` to affected sessions
and alert the operator. Show **local only — holder full**. On restored
capacity push `available` and issue grants fairly to parked requests.
`denied` ends only this request. It says nothing about congestion or
the requester's right to read history. Keep control capacity independent
of data credit. Cancellation, disconnection and loss of authorization
for a transfer free unused credit. Never timer-retry an exhausted grant.
Pin continuations to the root and inventory range; require contiguous
positions or explicit gaps. A new head does not invalidate a pinned
proof. Erased bytes can become unavailable even for a pinned read.

### Signed records

In the following layouts `H(tag, x)` means SHA-256 of the deterministic
CBOR array `["lalia/history", tag, x]`. A signed record is `[algorithm,
signers, kind, bytes, signatures]`. The initial algorithm is the text
`Ed25519`; kind is text. `signers` is a strictly byte-sorted array of
1 to 256 public keys, further restricted by kind and authority.
Require exactly one signature per key, in the same
order, over the same encoded array
`["lalia/history/sign", algorithm, signers, kind, bytes]`, where `bytes`
is the byte string containing the original encoded fields. Verify those
bytes, never a decoder's projection. Record ID =
`H("record", [algorithm, signers, kind, bytes])`. The ID names the
statement, not its signatures. At each layer verify every supplied
wire, even for a known ID, before admitting it at that layer. Keep the
first verified wire for that ID. Re-signing the same statement does
not create a second event. Recheck duplicate wires and part commitments
before returning evidence. An individual receipt names the outer
statement ID and part, not a signature encoding; a blob hash commits
to the exact packed bytes. Holders cannot verify inner wires.

The initial suite names SHA-256 and Ed25519; digests and public signing
keys are 32 bytes, signatures 64. Require canonical point encodings,
non-identity prime-order public key and R, canonical S below the group
order and the uncofactored verification equation. Pin rejection vectors
across implementations. Negotiate other suites explicitly. An unknown
algorithm cannot establish custody. Charge opaque storage to the
requester. A valid outer signature conveys no inner rights. Readers
check the exact signer set and authority for each operation, retaining
unknown kinds as unsupported evidence only. Require exactly one signer
unless explicitly stated otherwise. No signature can be added or
stripped after signing.

All signed field arrays end in `requires, extensions` (feature names
and a map), omitted below for readability. Arity is fixed per kind.
Add data inside the extensions map, never by inserting or appending
positional fields. Even an opaque record must use the bounded canonical
grammar; wrap a new representation in a byte string with a named
requirement. [Founder controls](#founder-controls) instead carry new
semantics entirely inside their existing payload and use a critical
bit. Changes to the grammar or signature suite require separate
negotiation. An algorithm change changes the statement ID. Migrate via
explicitly authorized links to old IDs; never rewrite an existing chain
or treat two signatures from different suites as the same record merely
because the payload matches. Counters start at one; the
first predecessor is null. Pinned keys, not names returned by a holder,
determine trust.

**Implemented network records** ([roster](../backend/core/src/roster/records.rs)
and [Safe mode](contract.md#public-network-sync)):

```
account          network, account, number, previous, root, deviceListRoot, archiveKeysRoot
device           network, account, incarnation, endpoint, signingKey, wrappingKey, devicePurposes
genesis          network, initialAdminAccountID, directoryRoot, safeConversation
netInvite        network, parentsRoot, inviterAccountID, inviteeAccountID
deviceRequest    network, genesis, initialKey, safeConversation, accountID, incarnation,
                 endpoint, signingKey, recipient, devicePurposes
netDevice        network, parentsRoot, accountID, deviceID
netDeviceAfter   network, parentsRoot, accountID, deviceID, admissionID
netSignInDevice  network, parentsRoot, accountID, deviceID, admissionID, grant
netRevokeDevice  network, parentsRoot, accountID, parentTip, deviceID, historyPublic,
                 survivorWraps, positions
netTrust         network, parentsRoot, authorityAccountIDs, subjectAccountID
netWithdrawTrust network, parentsRoot, authorityAccountIDs, subjectAccountID
netRemove        network, parentsRoot, authorityAccountIDs, removedAccount, removedRevisionID, positions
netControl       network, parentsRoot, issuerAccountID, conversation, scope, effect, critical,
                 feature, payload
netAccount       network, parentsRoot, issuerAccountID, effect, critical, feature, payload
safeEvent        network, conversation, admissionID, accountID, deviceID, sequence,
                 previous, observations, depth, created, bodyDigest
```

**Recovery design** (`event` also has a [bounded fixture](#events-and-evidence)):

```
heartbeat  network, parentsRoot, authorityID, adminAccountID
propose    network, parentsRoot, authorityID, lastActivityID, proposerAccountIDs, successorAccountID
cancel     network, parentsRoot, proposalID, adminAccountID
finalize   network, parentsRoot, proposalID, proposerAccountIDs
appoint    network, parentsRoot, adminAccountID, appointeeAccountID
invite     network, conversation, networkRoot, membershipID, inviterDeviceID,
           inviteeAccountID, historyChoice, coverageRoot
membership network, conversation, networkRoot, parentsRoot, invitesRoot, visibility,
           membersRoot, rolesRoot, cutRoot, coordinatorDeviceID, epoch, recipientsRoot, wrapsRoot
roleChange network, conversation, membershipID, signerDeviceID, definitionsRoot, assignmentsRoot
boundary   network, conversation, membershipID, headsRoot, signerDeviceID
window     network, conversation, readerAccountID, handoffRevision, signerDeviceID, cutRoot,
           headsRoot, coverageRoot, activeRoot, positionsRoot
event      network, conversation, membershipID, accountID, deviceID, sequence,
           previous, frontierDeltaRoot, checkpointRoot, depth, operation, targets,
           bodyDigest, attachmentRoot, legacyPosition
index      network, handle, signer, number, previous, size, entriesRoot, observedControlRoot
receipt    network, holder, handle, depositor, objectID, part, indexID, observedControlRoot
delivered  network, conversation, recipientDevice, eventID
revoke     network, account, deviceID, previousAccountID, acceptedHeadsRoot, witnessRoot
manifest   network, conversation, epoch, deviceID, number, previous, headsRoot, entriesRoot
segment    network, conversation, epoch, deviceID, stream, first, last, part,
           blobHash, length, entriesRoot
batch      network, handle, packerKey, part, blobHash, length, addressesRoot
prune      network, handle, depositID, part, tombstoneDepositID
import     network, authorizationID, source, sourceConversation, destination, sourceMessage, claimedAuthor,
           claimedTime, bodyDigest
closure    network, authorizationID, importer, source, destination, cutoff, manifestRoot, count
```

`network` and `conversation` are independent random 32-byte identifiers,
not key hashes or display names. A key change never renames a network.
`account` is the digest of the initial root key under tag `account`;
`accountID` names a particular signed account revision. A device ID
is the account-certified device record ID. Check that a device signing
for the account is active at the applicable revision.

**Signatures.** The current account root signs `account` and `revoke`;
a root rotation needs exactly the old and new roots on the successor
`account`. Use the issuing account root at the cited revision for
`genesis` and `appoint`.

| Record | Required signing key |
| --- | --- |
| `device` | all three: account root, endpoint key and device signing key |
| `deviceRequest` | endpoint key and device signing key |
| `netAccount`, `netDevice`, `netDeviceAfter` | affected account's root |
| `netSignInDevice` | new everyday key with the exact service receipt |
| `netRevokeDevice` | affected account's root, or an older sibling only for `remove-sign-in` |
| `netInvite` | inviter's active certified device signing key, not the account root |
| `heartbeat`, `cancel` | incumbent administrator's account root |
| `propose`, `finalize` | the same three eligible proposers' account roots |
| `netTrust`, `netWithdrawTrust`, `netRemove` | founder's account root or three distinct other eligible trustees' roots |
| `safeEvent` | author's certified device signing key at the cited admission |
| `invite` | inviting device of a member with `invite` |
| `roleChange` | named certified device authorized at the parent membership; no eligible signer until policy is settled |
| `membership`, `boundary` | verified coordinator device |
| `window` | named certified device of an existing member with `summarize` at handoff |
| `event` | author device, authorized for that operation |
| `delivered` | recipient device |
| `manifest`, `segment` | named reader device authorized for that epoch |
| `index`, `receipt` | named storage peer |
| `batch` | packer's outer key |
| `deposit` | depositing device |
| `prune` | original deposit's body erasure key |
| `import` | scoped importer |
| `closure` | independently authorized approver |

Verify authority back to pinned roots. Missing control evidence stalls
the affected operation; missing order evidence alone delays settlement,
not [rendering](#reading-a-window). Neither the Worker, the fixture
authority nor a holder obtains membership powers by authenticating,
witnessing or storing anything.

### Implemented Safe mode roster

Only account revision 1 is implemented (`previous = null`).
`devicePurposes` is `["invite", "post"]`. `deviceListRoot` commits to
1–256 device record IDs under `devices`. New certificates keep the
legacy `wrappingKey = null` and `archiveKeysRoot = H("archiveKeys", [])`.
The signed noncritical `device` extension `x25519Recipient` holds a
separately generated 32-byte X25519 provisioning public key. The signed
`account` extension `x25519History` holds the account's distinct 32-byte
X25519 history public key. Older readers can verify and relay the records
without interpreting either extension. Legacy accounts lack both. Readers
also accept interim certificates with positional device keys and an
`archiveKeys` commitment to the history key, but never mix the formats.
The founder is the account pinned at genesis;
`directoryRoot` is `H("directory", [initialAdminAccountID])`.

`netSignInDevice` requires exactly `["sign-in-device"]`. `genesis` and
the remaining `net…` controls except `netControl` and `netAccount` require
`["channel-roles", "network-trust"]`. For those controls append
`"paged-id-sets"` with more than 256 parents. Append `"witnessed-runs"`
for `netRemove` and `netRevokeDevice`, then `"witnessed-names"` if
`netRemove` includes a name observation or `"remove-sign-in"` for a
sibling-signed `netRevokeDevice`. `netControl` and `netAccount`
(even with paged parents), `account`, `deviceRequest` and `device`
require `[]`; current `safeEvent` writers also use `[]` on event and body.
The verifier checks these signed genesis extensions exactly, preserving
additional optional entries without granting authority:

| Extension | Value |
| --- | --- |
| `memberCapabilities` | `["invite"]` |
| `founderCapabilities`, `trustedCapabilities` | `["remove", "trust", "withdrawTrust"]` |
| `trustedThreshold` | `3` |
| `safeCapabilities` | `["edit", "hide", "invite", "post", "react", "reply", "summarize", "unhide"]` |

Only plain root posts are implemented on the `safeEvent` path.
The [ordinary role and holder defaults](#proposed-capability-commitments),
including `calendar`, `watch` and `confirmStorage`, are proposals.

**ID commitments.** Sort IDs strictly by bytes. Through 256 IDs use
`H(tag, ids)`. For larger sets (up to 2²⁰ IDs), hash consecutive pages
with `H("id-page", page)`, then groups of digests with
`H("id-branch", group)` until at most 256 remain. Pack 256 entries per
group except the last at each level. The paged root is
`H(tag, ["pages", originalCount, remainingDigests])`.

**Admissions and cuts.** `parentsRoot` uses tag `parents`. For `netInvite`
its only parent is the inviter's admission ID (`genesis` for the founder,
otherwise a `netInvite` ID). The detached device ID selects a certificate
to verify the signer. A `safeEvent` cites its author's admission directly.
Keep all valid admissions for replay; use the bytewise first for new work.
An account cannot invite another revision of itself. Governance signs
the sorted tips of the observed control graph. Verify the ancestor closure
back to genesis; older complete parent lists remain valid. The roster
tip commits to all control IDs under `network`, not
just graph tips. `authorityAccountIDs` are sorted revision IDs; signatures
are ordered by public key. The [offline trustee commands](trustees.md)
combine three independent signatures on the same proposal in a
[tagged quorum proof](contract.md). Approvals have no date or deadline.
Check the original snapshot and the trustees' terms when combining them.
The founder can also issue a decision directly.

**Pairing.** A new device generates fresh endpoint, signing and recipient
keys. Its `deviceRequest` ID becomes its device ID. The two signatures
prove possession, not membership. After the [independent code
check](contract.md), the account root certifies this exact ID under an
existing admission. `netDevice` cites that admission as its sole parent.
After a history key rotation `netDeviceAfter` cites the observed frontier
and names the admission explicitly. Pairing does not change the account
revision, issue another network invitation or copy the account root.
The approving device signs the ordered HPKE transfer of every certified
history generation to the new device. Each wrap binds the revealed
pairing transcript, resulting control tip and generation's public key.
The new device verifies the complete list and each recovered public key
before publishing its profile.

**Removing a device.** `netRevokeDevice` signs the observed
frontier, the tip of its ancestor closure, the exact device and the new
account history public key together. `positions` is one byte string of
the same triples used by `netRemove`, restricted to this device. Only
the cited posts and their verified predecessor chains survive the cut
on informed active devices. This can exclude work the revoker never saw.
The command refuses to omit held runs to fit the record budget.

`survivorWraps` concatenates, in strictly ascending device ID order, a
32-byte device ID and an 80-byte HPKE wrap of the fresh 32-byte history
secret for each remaining eligible device, and nobody else. Use the
device's certified provisioning key and this HPKE info:

```
"lalia/network/rekey\0" | genesisID | parentTip | accountID |
    revokedDeviceID | historyPublic | survivingDeviceID
```

Informed writers start a fresh epoch and address the new generation.
Earlier keys and copies remain readable. A disconnected writer can use
the old audience until it learns the cut; there is no time bound on
this delay. A concurrent pairing absent from the new audience is
suspended. Incomparable rotations suspend the account instead of
arbitrarily choosing a key. The root command cannot retire the signup
device before a code-authorized reset.

The only non-root variant requires the signed `remove-sign-in` extension
`[grant, siblingDevice]`. Verify the everyday signer in both the service
addition's parent and the cut's parent on the same account revision.
Require every original admission proof for this grant in the cut's past,
at least one surviving grant path for this active target and the normal
survivor and recovery wraps. See [sign-in](personal-history.md#adding-a-sending-device).
These audience checks are part of the frozen Safe reader starting at
`4a32f69c`. Earlier builds that understand sign-in but require a root
signature for every cut cannot apply this removal. They can continue
to send Safe text to the removed device. Upgrade those readers before
enabling sign-in.

### Service-managed devices

**Proposed replacement for the linked-account trial.** See the
[roster transitions](personal-history.md#device-management-at-authwilkdev).
Use signed changes, not replaceable device lists. The issuer is the
service key pinned by the verified enrollment in the signed parent view,
never a key returned by the site. For additions use the signed receipt
itself as the control: it commits to the parent tip and the exact
dual-signed request. Derive all surviving admission paths there. No
second, client-signed publication step. For removal use `netRevokeDevice`
with a required service-authority extension binding genesis and
enrollment. The service signs the exact parent, revision, device,
positions, fresh history public key and survivor and recovery wraps.
Never accept a sibling signature as a service decision.

**Always-on preference.** In the same serialized directory, let the
authenticated founder choose a bounded, sorted set of existing device
IDs. Sign the genesis, founder enrollment, parent tip and exact set
with the pinned service key. Verify founder identity in the parent;
ignore absent or no-longer-active devices. A later descendant replaces
the set, not a replay or an unsigned address. On issuer conflict use
only undisputed preferences and show incomplete coverage. This is a
[placement preference](personal-history.md#always-on-dm-placement),
never a grant, a disk allocation or a change to the Safe audience.
Do not reissue retired `holderKey` controls or change genesis to move
the preference. The independent founder root is not needed for this.

The verified parent closure is the ordering, not a timestamp or a
second counter. Serialize issuance per linked account; every change
descends from the previous committed change. Commit before releasing a
signature. Merge verified evidence by ID, persist the union and reject
rollback against independent floors. An old response cannot replace
the union. Never reuse a retired device or keys. Park missing ancestry
and fetch it through normal directory catch-up, without stalling the
last verified view. Incomparable service decisions are evidence of
issuer failure, not a normal concurrent click; preserve both and never
send to an audience that ignores a known cut.

Compile the peer's Rust HPKE wraps and labels to Wasm for the site;
check both builds against the same golden vectors. In the owner's
browser generate a fresh random history secret and wrap
it to exactly the verified survivors and existing recovery public key
using the ordinary labels above. Send only public material and wraps;
discard the secret. No code, old keys or online sibling needed. Rebuild
wraps if the parent changes. The issuer checks exact coverage and
recipient eligibility. Removing the last device leaves only the
recovery wrap. A compromised site can subvert its own code;
this separation does not protect against a malicious issuer.

**Witnesses.** Include only the latest verified public channel head
triples of the owner's own devices in authenticated owner directory
sync. Commit only the target's positions observed before removal.
Never supply other members' heads, message bodies, DM
positions or private policy. This reveals public activity metadata to
the service. A disconnected writer's unwitnessed suffix can be lost;
show incomplete coverage before confirmation. A directory tip alone
does not witness messages. Test with the writer and owner offline and
with missing heads before enabling this. As with other cuts, upgrade
all audience verifiers, including Safe, before switching authority.

### Recovery onto a new network

**Feasibility only.** After a full auth compromise the independently
pinned founder root could sign a known-good pre-compromise cut and a
new genesis with a different service key or none. Surviving devices
could prove their existing keys; later additions and removals would
not carry over. Retained signed originals, pins, directory proofs and
wraps verify offline; no live service, login or service-held secret is
needed. Each owner can open covered history with their own device keys
or recovery code and matching wraps, not another member's DMs. A code
alone neither fetches copies nor unlocks a peer's local database.

Fully synced, entitled always-on members keep retained channel history.
Safe expires. Encrypted DM ranges target two other peers within their
adjustable 100 MB budgets. The release design reserves one always-on
copy; the trial has no such guarantee. Missing copies, proofs, keys or wraps,
never-copied drafts and offline DM file bytes can leave gaps. A fork
cannot recall disclosed data.

### Removing an account

`netRemove` names both the stable `account` being removed and the selected
revision. `positions` is an array of observations, one per signer in
ascending root-key order. The original observation is a byte string;
a name-aware signer uses `[byteString, accountNameID or null]`. Each
string concatenates strictly increasing
72-byte triples: 32-byte device ID, unsigned 8-byte big-endian sequence,
32-byte event ID. The proposal digest uses an empty array. At signing,
each remover considers every locally held post across revisions under
admissions in the proposal, including posts received since review. In
each conversation keep every tip: a post is superseded only by a held,
eligible successor naming its exact ID as the same device's predecessor
at the preceding sequence. Gaps and forks can require several tips.
Supply an empty string if there are none. The final control ID commits
to one observation for the founder or all three for trustees. The
proposal has no name requirement. Each trustee signs the single-element
array with `"witnessed-names"` only for a pair; the combined statement
requires it if any observation is a pair.

The detached JSON `Remove.names` array follows the same order. Use
`"Absent"` for null or `{"Record":{"id":…,"wire":…}}` for the first
occurrence of an ID (both fields are byte arrays). Later occurrences
must use `{"Shared":id}` in that removal only. A contribution's `name`
contains the full choice, never a reference. An original byte-string
vote omits `name` and takes `"Legacy"` in a mixed list; omit `names`
entirely for all-original removals. Reserve space for a full envelope
per name-aware signer before selecting tips, even when records coincide.

An author can manufacture more disconnected runs than a single control
can hold. Budget all channels together. Each trustee reserves one third
of both the signed entry limit and remaining control bytes, independent
of the others' observations. First take one longest run per conversation
and device, giving normal signed records (up to 4 KiB) priority over
unusually large ones. Then fit the other runs. In each pass take the
longest runs first, breaking ties by ascending tip event ID. Count verified
links, not the claimed sequence. Skip tips that do not fit, report the
number skipped by conversation and device and sort
the selected triples before signing. Never trim a signed approval.

Each triple requires the exact detached, body-free signed header in the
Safe or General frame. In the JSON proof, a later trustee must refer to
an identical earlier witness by its bare 32-byte event ID. Resolve it
within that removal only, at most once per list, before checking the
signed triples. Verify network, conversation grant, certificate,
admission, sequence and event ID. An ordinary header alone is evidence,
not an ordinary post. Follow only authenticated predecessor links from
these tips. A missing predecessor can be fetched by ID; until verified
it gives no authority for earlier posts. A lower number or an identical
position on a different branch or channel proves nothing. Keep the
intermediate Safe headers needed to establish a retained body's path.
A removed device can reopen its own local copies offline.

**Concurrent decisions.** The
[verifier](../backend/core/src/roster/projection.rs) checks governance
authority at the cited parents, then recomputes effects over the union
of authentic controls. Rank concurrent effective removals separately in
each conversation. If a founder witnessed any run there, use only founder
cuts there. Otherwise use the trustees' runs in that conversation.
Take the union of the selected runs. Every step must cite an original,
surviving admission observed by that same decision. Never combine a tip
from one removal with an admission known only to another.
A causally later removal cannot loosen an earlier one. An otherwise valid
invitation by the removed member survives if any effective concurrent
remover witnessed it, regardless of tier or whether its cut was empty.

A removal citing a currently trusted target remains ineffective: withdraw
trust first and then issue a separate removal. Unwitnessed paths are parked;
a new admission cannot revive an old grant or undo removal. Conflicting key
bindings disable the disputed device, not its siblings or previously
authorized decisions. An ambiguous root disables that account’s current
authority except for the independently pinned founder. Earlier accepted
posts remain locally visible through a dispute. Withdraw trust for each
trusted revision before removing the stable account. An effective withdrawal
preserves votes it witnessed and vetoes concurrent votes by that trustee.
A later grant cannot validate an earlier vote. Mutual vetoes confer
no disputed power and apply no disputed expulsion.

**Account controls.** The sole issuer of `netAccount` is the account
revision whose root signs it. Commit to the sorted tips of the observed
graph. Check admission and root authority there, before considering
concurrent removals, key disputes or rotations. Verify the network, ID,
signature and every detached input, including the `Account` action's
`effect`, Boolean `critical`, `feature` and `payload`, even on replay.
Effect and feature are each 1–64 UTF-8 bytes; payload is an opaque byte
string of at most 256 KiB. Preserve optional signed extensions without
granting rights, as for [founder controls](#founder-controls). Use the
same 4 MiB proof budget, reserving 1 KiB for escaped text instead of
4 KiB.

An unknown noncritical `add` has no effect. A critical control or any
other effect freezes the issuing revision alone until the reader can
interpret it. Keep historical certificates and existing trust terms,
but suspend live links, new posts, provisioning and delegation. Independent
administrators can still withdraw trust and remove the account.

The earlier noncritical `add` feature `displayName` carried the UTF-8 name
under the same rules as signup. Keep malformed
optional claims for relay but ignore them for display. Within a revision,
take the causally maximal usable claims from effective controls; greatest
signed ID breaks concurrent ties. For a removed member only claims
witnessed by an effective removal qualify. Fall back to the original
signup name. These older records move the signed frontier like any other
directory change. New writers use [current names](#current-names).

Keep independently authenticated controls in the graph even when they
depend on frozen authority. Park their effects: no invitation, pairing,
rotation or governance decision by a frozen issuer, and no new trust
grant to a frozen revision. Only decisions witnessed by every applicable
first freeze survive, so omitting a concurrent freeze cannot restore
authority. A parked trust grant cannot support a vote or withdrawal.
A parked pairing cannot authorize an invitation or supply a post to a
removal cut. Retain the original proofs and IDs for relay, rollback
checks and history views. A later decision can cite a parked tip and
use independent evidence in its ancestry. Recompute these restrictions
at each frontier and on reopen.

### Current names

Joining a network costs at most one live name per account, whether someone
has renamed once or a million times. Each name is a signed, replaceable
value outside the control graph. A rename
changes neither the roster tip nor any grant, pending removal, recovery
approval or transfer. There is no rename quota and no required name log.
The account, not its name, identifies the author of every post.

**Authority.** Use the [signed record](#signed-records) envelope:

```
accountName  network, genesis, account, revision, authority, counter, name
```

`account` is the stable ID; `revision` is the exact admitted account
record ID. `authority` identifies the start of the current signing term:
the revision ID initially, then the ID of the effective root rotation
or account reset. The revision alone would let a displaced root compete
with its successor. Resolve the term and its sole signer from the same
verified roster decision as the current account root. Pairing a device,
replacing a lost recovery code and changing a history key do not start
a new signing term. Neither a courier nor a device key can issue a name.
Use the signup name grammar, requiring NFC and at most 128 UTF-8 bytes.
The entire signed `accountName` envelope, including optional extensions
and signature, must fit in 4,096 bytes so three distinct names can be
witnessed together. The counter is a positive unsigned 64-bit integer.

**Selection.** Check the pin, account binding, term, signature and name
before comparing anything. Within one eligible term keep the greatest
`(counter, record ID)` in unsigned numeric and then byte order. There is
no predecessor or clock. Only a verified winner can advance the counter.
Revalidate on reopen and on every relevant roster change, including a
late merge. Never break an authority dispute with a name's counter.
While the account is frozen or disputed, suppress its register and
reject new claims. Keep the verified winner locally across restarts
while its signing term remains unique. If the same revision and term
become eligible again, continue from that counter. Discard the winner
on removal or loss of that term. Removal applies across all revisions.

For example, two offline copies rename at 12. After exchange both show
the same winner, and either copy can supersede it at 13. After a root
rotation the new signer starts at 1; even an old-root claim at 14 loses.
When rotating or resetting a root, have the successor re-sign the last
verified public name at counter 1 as part of the same local operation.
Stage it with the transition so the new term opens with that name even
after a restart. It remains a separate record. If no name is available,
use the verified signup name where eligible, then the ID code.
Private labels still take precedence and never enter a signed record.
As today, omit ambiguous endpoint hints.

**Removal.** Keep the last chosen name on old posts. A counter cannot
prove what a remover witnessed. Each signer commits to the ID of the
winning `accountName` they saw at signing, or null if none qualifies,
alongside their witnessed runs. Bind each choice to its own signature
and the ordered list to the final removal ID. Preserve the original
signed bytes once per distinct ID in the removal proof. Budget space
before selecting run tips. Show the chosen public name in review; never
substitute the reviewer's private label.

Verify each witness against the removed account and the authority
resolved at that decision's parents, not the post-removal roster.
Reject a missing, mismatched or known-ineligible witness. If an unknown
requirement or an opaque account freeze prevents interpreting an otherwise
authenticated witness, preserve its exact bytes and count it as null for
display. Apply the valid removal. For a disputed
account with no unique authority, commit null rather than selecting a
root by name. A disconnected signer cannot attest to a rename it did
not see. Within a removal, take the greatest verified `(counter, record ID)`
across its signers, ignoring nulls. Among effective concurrent removals
consider only witnessed
names, preferring successor terms over their ancestors. Within one term
use the usual maximum. If incomparable terms remain, prefer a founder
decision, then the greatest decision ID. This picks display text only,
never a root or a set of surviving posts. Use the signup name or ID code
if all witnesses are null. Later gossip, even with a higher counter,
cannot rename a removed member. Late joiners need only the removal
proof, not a rename history.

**Local writes.** Under the profile writer lock, recheck eligibility and
the installed root. Repeating the effective public name is a no-op.
Otherwise increment the greatest known counter in this term, starting
at one. Never wrap or silently reset an exhausted unsigned 64-bit counter.
Atomically replace the winning record on disk before acknowledging it
or notifying the UI or peers. On uncertain persistence, suspend writes
until reopen; do not discard a damaged winner and sign from zero.
A restored copy can be behind. A local receipt confirms persistence,
not global order; after reconciliation a person can rename again.
Keep at most one current signed value per account, separate from the
roster, chat journal and private labels. No read needs to replay renames.

**Exchange.** Negotiate an optional names capability on authenticated
full links. After control sync, subscribe to changes **before** capturing
the current inventory. Offer bounded pages of revision, term, counter
and record ID. Request missing or newer winners and verify their original
signed bytes independently of the advertised metadata. A page is a
hint, never proof of a newer name or permission to erase a missing one.
Coalesce changes by account during and after the scan. Allow one page of
64 offers and one record in flight per direction per link; give other accounts
and chat traffic a turn before sending another update. Recheck link and
account eligibility at delivery. Repeat on reconnect and after authority
changes; defer unknown terms to control sync. A newly paired or restored
device can start with signup names and learn the current values from
any supporting peer, even after the original signer goes offline.

Keep the ordinary lanes usable without this capability. Use the existing
signed extension and requirement rules, preserving optional bytes and
declining unsupported semantics without acting on them. No dual writes,
conversion of earlier test networks or forwarding through an older
application courier is required. Never excise a control from an existing
signed ancestry. Test new networks separately from legacy fixtures.

**Acceptance.** Generate reorderings, duplicate and conflicting claims,
restarts, stale restores, concurrent cuts, freezes and root changes.
Compare peers after reconciliation, including a late join through a
courier. Check that an invalid high counter cannot suppress a valid
update, and that a change during initial inventory reaches the reader.
Remove an account while trustees hold different winners. Check that a
fresh reader and a peer holding an unwitnessed later rename show the
same witnessed name, including after restart and reordered decisions.
After repeated alternating renames, check retained bytes, bootstrap
traffic and verified record counts against the number of accounts, and
require unchanged control IDs, signed frontier and live transfer grants.

### Proposed membership and rotation

Pin the exact `genesis` **record ID** supplied by the inviter. No
independent founder-key check is required. Verify the signed record
against that pin, its network and initial administrator, then verify
each admission back to it. An admission ID is the admitting `netInvite`
record ID, or the genesis ID for the founder. A `parentsRoot` commits
to sorted parent record IDs; `networkRoot` commits to current tips. Fetch
missing ancestors before using a transition. Exchange signed controls
and compare tips on connection and change. Keep private membership,
cuts and wraps out of the network directory; deliver changes to the
affected readers over authenticated channels and back them up sealed.

* `netInvite` adds just the named account. Cite the inviter's admission,
  not a snapshot of all tips. Verify the signing device belongs to
  that admitted account and check its network `invite` grant. Record
  `genesis.extensions["memberCapabilities"] = ["invite"]`. Verify
  the invitee's account chain and device signature on the invitation
  ID, endpoints and fresh challenge before delivering secrets.
  Concurrent additions commute: union verified admissions by account,
  retaining their proofs. Unrelated admissions cannot invalidate one
  another or require re-signing.
* Reserve `appoint` for administrator appointments pending policy.
  Granting trusted status never appoints an administrator.
* Identify the incumbent authority by the `genesis` or uncontested
  `finalize` record ID. Check `propose` against that authority and its
  last known activity (initially the authority record). Verify silence,
  the cancellation interval and the same three accounts' eligibility
  at proposal and finalization. A timely `cancel` defeats the proposal.
  Do not infer elapsed time from a signer's timestamp alone.
* Apply a finalization once. A replay is not a conflict. For competing
  valid finalizations, retain both IDs and suspend actions depending on
  the disputed authority until a resolution names both. Neither branch
  wins by arrival. Late evidence from a spent key cannot authorize
  another action or reverse the transfer.
* For `netTrust`, `netWithdrawTrust` and `netRemove` verify the exact
  signer set against `authorityAccountIDs` at the parents and recheck
  current eligibility.
  Require one administrator or three distinct trusted accounts signing
  the same proposal with their own observations. Count accounts, never
  devices or revisions.
  Exclude the subject from the three. Granting or withdrawing trust
  changes only trusted status, never membership. Reject `netRemove` against
  an administrator regardless of signers. Allow removal only of an
  ordinary member; defer disputed authority or target status. None
  of these controls authorizes channel expulsion.
* **Extending removal to private conversations.** Preserve the
  [exact witnessed runs](#implemented-safe-mode-roster) for each device,
  including separate witnessed siblings. A remover need not be able to read a private
  conversation for its participants to retain their earlier messages.
  Keep private stream names and proofs out of the directory.
* **Proposed conflict rule:** removal dominates concurrent invitations
  **of** that account. Replaying an invitation cannot readmit it.
  Preserve invitations **by** a subsequently removed inviter proved in the
  removal's ancestry or witnessed cut (including by opening a pre-cut
  commitment to a private invitation); do not cascade removal to those
  invitees. Reject new invitations from a removed account.
  Park concurrent or unwitnessed old-branch invitations from that
  inviter, including private ones, until independently reissued by a
  current eligible member. Stop further wraps on that evidence alone;
  if keys escaped, reconcile and rotate as below. Disputed grants
  cannot authorize further actions. Never choose by clock or arrival.

`invite` is private only. Require both accounts in the network and
check the inviter's `invite` capability at `membershipID`. Add just
the named account in that conversation. Bind the history choice and
actual epoch/key commitments available for sharing.
**From now on** supplies only the new epoch; **Include
previous history** also supplies all prior coverage the inviter can
provide. Report missing keys explicitly.

For `#safe-mode`, derive the roster directly from network membership.
The `safeEvent` field `admissionID` names its author's admission, not a changing
network tip. Check removals independently. For ordinary public channels,
including newly created ones, require a separate `membership` with
exactly the accounts at `networkRoot` and all historical epochs.
Reject extra or missing accounts and attempts to deny coverage through
roles, local preferences or omitted key recipients.

**Private departure proposal.** Require signed evidence that the
departing member chose to leave this conversation at the cited
membership revision. Bind that evidence into the membership transition.
Verify the signer against the departing account, not just the
coordinator's signature on the new roster. Leaving ends participation
for all of that account's devices in this conversation only. It needs
no other member's approval and cannot recall earlier keys or copies.

**DM expansion proposal:** keep the conversation ID and signed past;
show the resulting group, inviter and disclosure choice before sharing.
After the addition, present it as a group to everyone. Warn stale
composers of the new audience and require confirmation before sending
old drafts. A new two-person exchange needs a distinct conversation.

For each change, verify `membership` against **all** cited parents,
signed invitations, departures, role changes and network controls.
Recompute member leaves, role definitions, visibility, cut, exact
recipient accounts and active key IDs. Reject unrelated changes to
roles, visibility or coverage. For one private invitation the inviter
coordinates and supplies history as authorized. For concurrent
invitations, union valid additions and preserve each disclosure boundary.
Deduplicate identical invitations. For conflicting choices for one
invitee, defer additional disclosure
pending an explicit reconciled invitation. Never infer access to a
sibling epoch from membership on another branch. Record any keys
already released. The coordinator signs the result, not permission
to override any input.

#### Proposed capability commitments

Use the bounded deterministic arrays below. Each root is `H(tag, leaves)`,
including for `[]`. Sort leaves strictly by their first field: raw
account bytes or UTF-8 role ID bytes. Sort role IDs, capability names
and required features by UTF-8 bytes, epochs by unsigned value, all
strictly increasing. Use `[], {}` for empty `required, extensions`.
Reject duplicates or more than 256 entries per array; larger sets
need a negotiated paged commitment.

| Root | Tag | Leaf |
| --- | --- | --- |
| `rolesRoot`, `definitionsRoot` | `"roles"` | `[roleID, capabilities, required, extensions]` |
| `membersRoot` | `"members"` | `[account, roleIDs, capabilities, readableEpochs, required, extensions]` |
| `assignmentsRoot` | `"assignments"` | `[account, roleIDs, required, extensions]` |

Start with one conversation-local role `member` listing `calendar`,
`edit`, `hide`, `invite`, `post`, `react`, `reply`, `summarize`,
`unhide`, `watch`. Assign it to each initial and newly admitted
account. Use the same leaves and grants
in private groups and DMs. Require all referenced definitions and
check each member's capabilities equal their union. An unfamiliar role
ID is usable with a verified definition. No null roots, wildcards or
grants inferred from role names or administrator status.

Record `genesis.extensions["holderCapabilities"] = ["confirmStorage"]`.
This network-wide policy explicitly grants that one capability to every
holder key, including for recovery bundles outside any conversation.
It grants no membership or future capabilities. Reserve the required
feature `restricted-confirmation` for any future eligibility restriction.
Readers unable to verify the policy cannot count affected receipts.

For each role-controlled event, live or recovered, require the exact
`event.operation` in the account's capabilities at the cited membership.
Independently check `devicePurposes` permits signing for that operation.
Neither check substitutes for the other. `post` cannot grant `reply`;
`edit` and `react` only affect one's own post or reaction.
Channel `invite` cannot authorize `netInvite`. Erasure, private departure
and network administration retain their separate authority checks.
Bind calendar entries, watch parties and their updates to the source
conversation and membership. Check its audience on delivery and restore.
There is no channel removal capability, including via extensions.
Preserve unknown names without granting authority. A new action needs
an explicit grant under a required feature, never an implicit expansion
of `member` on upgrade.

**Role transitions.** A role-only successor commits the signed
`roleChange` ID in `membership.extensions["roleChangeID"]`. Require
its `membershipID` to be the sole parent committed by `parentsRoot`
in the same network and conversation. Check signer authority against
that parent, never the proposed grants. Match `definitionsRoot` to the
successor's `rolesRoot`. Verify `assignmentsRoot` over one assignment
per account in the unchanged roster. Recompute `membersRoot` with
those roles, keeping read coverage unchanged.
Otherwise omit `roleChangeID` and preserve definitions and continuing
members' assignments. No change signer is eligible until policy is
settled; the proposed proof of concept needs only the fixed initial role.

If role changes race each other or a roster transition, retain all
tips and suspend affected operations pending authorized reconciliation.
Never union grants, pick by arrival or silently restore defaults.
List `channel-roles` in `requires` on genesis, every membership and
dependent events and invitations.
Reserve a distinct required feature `role-change-authority` for
`roleChange`, the resulting memberships and all dependent events and
invitations. A client lacking either required feature retains opaque
evidence, shows **Update needed** and withholds dependent sends, rows
and effects, including on restore. Never fall back to earlier grants.

#### Rotation

Network admission alone needs no rotation: update each public roster
and give the new member wraps for current keys, retained historical
keys and handle material. Rotate affected epoch keys and handles on
network removal, private admission or departure, device revocation and merges
of competing epochs. For a transition without a single eligible
inviter, propose the bytewise first active device ID among continuing
members common to the parents as coordinator. This rule does not
authorize the initial membership. With the same evidence
all readers derive the same coordinator and recipients. Persist one
proposal per parent and input set. If competing epochs circulated,
retain their authorized histories separately. Stop new sends on either
branch and sign a `membership` with **all** tips in `parentsRoot`, the
reconciled `invitesRoot`, merged cut and fresh key commitments. Verify
the union and parent proofs before activation. Never reuse a branch key
or take the highest counter. If no coordinator is available or authority conflicts,
hold sends and show the cause; silence confers no authority. Coordinator
replacement is pending. See [key activation](#recovering-the-keys).

**Private departure and network removal take time.** In each affected
conversation an informed peer immediately ends the account's member
sessions, cancels queued deliveries and key releases, and blocks sends
until rotation excluding all its devices and recovery keys.
Recheck authority before releasing any wrap, even on a resumed transfer.
An uninformed peer can continue sending under the old epoch or share
keys until notified. On learning of the change, stop, reconcile controls
and cuts, and rotate again if a branch exposed a key to an excluded
account. Flag possible disclosure; never promise retroactive secrecy.
For network removal apply the signed head limits even to late arrivals.
For private departure check witnessed inclusion, not receipt time.
Storage of opaque bytes remains open to everyone.

### Events and evidence

The public `event` fixture below is separate from the live `safeEvent`
format, which uses up to eight observations and no frontier checkpoints.
For the fixture, IDs are 32-byte strings. Use the exact text
`post` with `targets = []`, or `reply` with `targets = [eventID]`. Both
use a body digest, null attachment root and null legacy position. A
fixture authorization pins network, conversation, membership ID, account
revision ID, device ID and its sole signing key with the `post` device
purpose. This fixture covers posts and replies, not the proposed
per-operation membership checks. Later operations
`edit`, `erase`, `hide`, `unhide` and `react` each name a single event;
they require separate authorization and projection tests before use.
Within `event`, requirements can affect content but cannot change the
meaning of scope, stream, predecessor, target dependencies, frontier
or depth. A change to ordering needs a different kind. With a valid
header and unsupported content, retain the signed bytes and show an
unsupported gap. Use its position only where ordering and authority
can be verified independently. Every native target ID counts
toward depth, including those of unsupported operations.

An event ID is its record ID, independent of body availability. The body
is a separate byte string committed with `H("body", bytes)`. An attachment
leaf commits to the file digest, length and metadata. A stream is
`(network, conversation, deviceID)`. Membership is evidence on an event,
not part of its stream key. The immediate predecessor carries forward
the prior frontier. Add only changed heads of other streams as sorted
unique `[stream, sequence, eventID, depth]` leaves. A delta must advance
the cited sequence and extend its old head; a sibling is fork evidence,
never a replacement. A missing path blocks settlement. At sequences 1, 65,
129 and every 64 thereafter require `checkpointRoot` of the complete
post-delta frontier (other streams only); otherwise require null.
Verify each checkpoint against the preceding checkpoint and deltas.
Never treat an author's checkpoint alone as proof of coverage.
For this bounded fixture use `H("frontier", leaves)` for either root,
where `leaves` is the sorted array above and `stream` the three-element
array. The empty frontier hashes an empty array, not null. A full
checkpoint includes unchanged heads. Reject more than 256 leaves here;
larger deployments require a negotiated paged commitment. A missing
mandatory root or a wrong checkpoint invalidates the stream suffix
just like false depth. Missing detached frontier evidence permits
provisional rendering, not settlement.

**Holder evidence.** Use an append-only Merkle inventory per holder
and handle, with a signed size, root and previous index ID. Log object
and part, batch locations, replacements and retirements. Prove prefix
extension from a saved root. Commit the log and current address map as
`entriesRoot = H("entries", [logRoot, addressesRoot])`. Hash leaves and
branches under distinct tags; branches commit child key bounds, counts and
digests. Copy only the affected path on insertion, with up to 128 entries
per node. Check ordering and bounds across nodes.

Require `receipt.observedControlRoot` to equal `observedControlRoot` in the
referenced signed index: the `networkRoot` the holder reports having
seen at that commit, or null when unknown. Check holder, network,
handle, depositing key, object ID, part and inclusion at that index.
Use the original deposit or batch signer's key as `depositor`, even
when a different peer forwards it.
The receipt asserts custody then, not current availability, approval
of a sender, a private membership root or proof of pre-removal timing.
A holder need not track control to store data. For a batch receipt
verify inclusion of each claimed constituent in its signed address map.
Separately, the sender checks `confirmStorage` for the signing holder
under the verified network policy before counting custody.
The holder's reported root is not that proof. A valid but ineligible
receipt cannot establish **stored**, **replicated** or safe eviction.

**Reader evidence.** Build the stream, sequence **and ID** index after
decryption so a fork cannot overwrite a sibling. A cut records
**witnessed** heads, not a claim to know every offline head. A reader
using an inventory witness proves inclusion of the deposit at an index
committed in the cut, then verifies its binding to the inner event.

**Proposed continuity check.** From the cited revisions through the
first witnessed inclusion, or the latest verified controls if unwitnessed,
check continuous membership, the exact grant and signing authority
across every intervening cut. Recheck on new evidence, including for
invitations and moderation. A later regrant cannot bridge a lapse.
For network removal retain only verified posts in the signed accepted
prefixes. Withdraw excluded rows and effects even if previously visible.
A timestamp, holder receipt or later witness cannot extend those heads.
For other lapses withhold disputed effects pending resolution.

A forward-only newcomer gets a `boundary` signed by the verified
transition coordinator. It commits to opaque prior heads and depths
instead of earlier text. Check it against
the membership cut; it attests positions, not the hidden authors' words.
A late private event sealed under an earlier epoch
remains in that epoch; expose it only to readers with that epoch's keys.

Require authority at the cited membership and account revisions. A reply
cites a parent in the same conversation; only authors edit their posts;
reactions change only the actor's own state. Check
[erasure](#deletion-and-media) and [moderation](#moderation)
independently.
Order native events by signed causal depth, then
bytewise event ID. Require `depth = 1 + max(0, direct depths)` without
overflow. Direct dependencies are the predecessor, targets and changed
frontier heads. Check each against its own signed header, including
each leaf's sequence, stream and depth. For display, a certified private
boundary or authenticated `window` witness can supply covered facts.
Pending this one-hop check, label the position provisional; never
require the parent's body to display a reply. A false depth rejects
the event and its stream suffix. Do not invalidate another stream merely
for observing the bad header; quarantine replies targeting it. Keep
the verified prefix, quarantine dependent effects, and let the author
resume on a fresh certified
incarnation from the last valid heads. Show the signed but quarantined
work separately with the cause. Never renumber signed records. Distinct
verified event IDs at one device's stream sequence establish a fork at
the first divergence. A pending sibling alone is not a verified branch;
retain it and its gaps and recheck the earlier branch when evidence
arrives.
Resolve concurrent edits by that order; verified erasure wins over edits.
Display time is descriptive. A settled header fixes the position even
when the body is missing or unsupported. A pending header gives only
a provisional position. Reserve one gap per absent ID in the window.
An agreed, earlier depth in signed frontier deltas from other devices
can provisionally place it. Otherwise group the gap just before its
first reference. Never allocate rows from a claimed sequence range.
Charge pending records and references to bounded per-peer and total
budgets; page additional gaps. When sources are exhausted, leave the
gap visible as unavailable until new evidence or an explicit refresh.
Fill by ID. Evidence can move provisional rows and gaps without changing
settled order. On insertion mark **Arrived late** if a message
below it has already been displayed on this device. The badge explains
a live insertion and lasts for this session. Save only the furthest
displayed position per conversation on clean close. Treat replayed
history through that position as settled, then flag new insertions
above it. Neither a sealed depth nor another device's view advances
the position. Reading must not cause disk writes.
Keep the first visible row and its screen offset stable across insertion
and height changes unless the reader is following the live end.
Keep missing references visible. Withhold changes to an unverified
target, not the referring message. A later frontier, mapped receipt,
certified device list or saved head exposes a withheld stream or tail.
No scheme can detect a tail omitted by **every** source with no surviving
witness. State coverage relative to named heads, never “all history”
on the strength of an empty page.

## Keys, changes of device and compromise

The account root signs the account chain and co-signs device certificates.
**Planned:** keep it encrypted at rest, unlocked for root operations via a
recovery factor or explicit approval from an unlocked trusted device.
Daily signing and wrapping keys live in the device keystore. Neither
is the Iroh transport identity key. Verify account chains from their
admissions under the inviter's genesis pin. Rotate
by co-signing the next account revision with old and new roots. If the
root is compromised, freeze automatic continuity and re-pair against a
new independently checked identity. For a new installation, including
a detected profile copy, provision a fresh random incarnation and keys
even if the transport identity was copied. Restoring the entire profile
on the same installation can roll back both the journal and its writer
checkpoint without any local evidence. A consistent restore permits
posting; the next exchange with another holder can reveal a conflict.

Publish a signed device revocation with the new account revision. Push
it to members, end the revoked device's member sessions, stop issuing
it keys and rotate affected archive epochs before further sends.
Check the latest known control state on every protected operation.
Store revocations sealed like other evidence. Revocation cannot recall
keys, plaintext or copies already made.

Unlike `netRemove`, a device revocation's heads are a **lower bound**.
A recovering device may lack evidence. Collect signed, pre-cut holder
index roots in `witnessRoot`. Accept a longer continuous prefix if its
head is proved in a witnessed index or a verified peer frontier committed
before the cut. A stale holder's date or an author's own clock is not a
witness. New evidence outside the cut needs explicit signed resolution.
When a device signs different texts at one sequence in the same
conversation, **show both and mark each disputed** in General and Safe
mode. Keep both proofs. This applies even if one text has already been
displayed or a predecessor is missing. Continuing the stream does not
resolve the conflict. Do not hide or flag a later text merely because
it follows or cites a disputed position. Never claim undisputed coverage
across the fork. Ordinary authorization, witnessed removals and Safe
expiry still apply. A fork of the account root is a separate identity
dispute.

In the proposed history protocol, replies, edits, erasures, moderation
and reactions target the exact event ID, never the ambiguous sequence.
Evaluate each against that event's capabilities and show the target's
dispute alongside the effect. A signed freeze by the founder or three
trusted people can settle which branch to extend. Settlement alone
neither erases an authentic message nor overrides a removal.

## Implemented General channel

New genesis records carry `defaultChannel = ["#general", ["read", "post"]]`
in their signed extensions. The conversation ID is `H("general", genesisID)`.
Grant these capabilities only for that exact policy and only to admitted
members. Older genesis records with no `defaultChannel` open Safe mode
alone. Any other signed value, including a read-only or post-only grant,
is an unsupported policy. Report it, keep the original signed bytes for
relay and allow Safe mode alone. Never infer read access from permission
to post.

General uses the same causal fields as Safe mode but a distinct `channelPost`
signature kind, `lalia/channel` inner frame tag, conversation, writer stream
and local bookmark. Each object must include the committed body; its
event ID, author and admission must verify even on redelivery. No Safe
sequence number authorizes a General event. Keep verified local copies
after removal and suspend sharing the removed author's posts pending
conversation-specific witness proofs.

**Replies.** New networks grant `generalReplies = ["#general", ["reply"]]`.
Existing networks can add this independently by founder control.
Use the required typed body
`[clientID, text, ["reply"], {"reply": Bytes(parentEventID)}]`.
Keep the reference inside the sealed body. Do not embed quoted text,
names or mutable row IDs. A reply is a timeline post: it shares the
client ID namespace, delivery and display rules of text and file posts.
The reply target is part of the body commitment for exact retries.

Sign a new reply only to a visible text post, file or reply at a strictly
lower depth in this channel. Render the reply's own verified text even
when the parent is missing. Alternate missing parent IDs with ordinary
position gaps, newest references first and once per lookup page. Resolve
attribution only against an earlier verified row, rechecking on recovery
or a change to the cut.
Otherwise leave the excerpt unavailable. An older reader without this
feature retains the signed bytes as an unsupported position. Safe mode
never interprets replies.

**Live folders.** New networks grant
`generalFolders = ["#general", ["list", "fetch", "serve", "stop"]]`.
On older networks the founder can use `enable-folders`. This grant
and `generalFiles` are both required. The device grants access to one
approved tree while connected. Neither a listing nor its withdrawal
creates a history position. See [live network folders](library.md#live-network-folders).

**Watch parties.** New networks grant
`generalWatch = ["#general", ["host", "join", "control"]]`. On older
networks the founder may add this independently with `enable-watch`.
This is permission to use an ephemeral room, not a new history body.
For General files also require `generalFiles`, a current shareable
file post and its matching ciphertext digest. Recheck permissions as
membership or history changes. Never advertise a party in Safe mode,
during a sharing pause or to a removed device.

* `host` allows an active certified device to offer a preview on existing
  authenticated full links and order changes for a fresh session ID.
  It initially controls playback. A host's departure ends its authority.
* `join` lets another active device explicitly join that session. Receiving
  a preview neither joins nor downloads anything. The host learns the
  joining endpoint and its group actions. Recipients of the preview see
  the host's roster of joined devices, control requests and playback
  target. Private pauses, local paths and player readiness stay local.
  Existing connection preferences apply. Direct and automatic paths may
  reveal IP addresses to the other endpoint of each link, including the
  host. Joining does not exchange addresses with the other viewers.
  Relay-only binds no direct UDP socket.
* `control` permits requests, not unilateral changes. The host accepts
  group playback changes only from the current controller. The controller
  can grant a particular pending request; the host can reclaim control.
  Bind actions to the authenticated sending device, session, visit,
  sequence, observed revision and control grant. Rate-limit incoming
  traffic. Check every participant against current signed admissions
  and removals; disconnection ends that visit. Only host-accepted changes
  on the live link count. A reconnect requires another explicit join.

Each device has one local room slot. A host can have at most 64 connected
guests (65 participants including itself). A watch stream accepts 50
frames per second with a 50-frame burst, counting clock samples and
responses too. A local group command must name the exact revision shown.
The host rejects future revisions; a concurrent, older observed revision
can still authorize an independent action from the same visit. Reject
stale sequences and superseded requests, including a grant to someone
who has since cancelled and asked again. Changes to the playback target
also require the current control grant. See [watch parties](watch.md).

**Shared documents, schedules and reactions.** New networks grant
`generalNotes = ["#general", ["edit"]]`,
`generalCalendar = ["#general", ["create", "edit", "cancel", "rsvp"]]` and
`generalReactions = ["#general", ["react"]]`.
An existing General network can acquire each grant independently
through a signed founder upgrade. Interpret a body only when its required
feature and sole known typed extension agree. Keep the original signed
bytes for rechecking and relay. Use the same witnessed removal cut,
sequence, epoch and ciphertext protections as for text. Do not issue chat
rows or display receipts for these operations; retain missing predecessor gaps.

```
[clientID, documentID, ["note"],     {"note": Bytes(rawAutomergeChange)}]
[clientID, "calendar", ["calendar"], {"calendar": Bytes(utf8OperationJSON)}]
[opID, "reaction", ["reaction"], {"reaction": [Bytes(targetEventID), emoji, want]}]
```

The signed document ID is `notes` (the original document) or `note-`
followed by 32 lowercase hex digits from 16 random bytes. The first
signed change creates the note; a rename edits the first heading.
Readers expecting literal `notes` show an unsupported gap for other
IDs. Never send them as plain text. Partition by document ID before
checking actor positions, deduplication, forks or dependencies: the
same author may start at sequence one in each document.

The note actor is an eight-byte big-endian branch number followed by
the certified endpoint's lowercase hex. Only verified changes release
dependencies. Revision numbers, delivery state and last-edit tokens are
device-local. Journal tag `11` contains an archive-key AEAD of JSON
`[eventIDOrNull, tokenOrNull]` with AAD `"lalia/general/local-edit\0" |
genesisID`. Write it before the signing checkpoint. Only an applied local
event activates its token; a no-op needs no event. An encrypted copy
binds the last authored text to its event, keeping the previous committed
copy across an interrupted write. SQLite stores it in `note_copy` in
the receipt transaction; legacy trials use `network.note-copy`. Its AAD is
`"lalia/general/note-copy\0" | genesisID`. Named documents use tag `15`
with `[documentID, eventIDOrNull, tokenOrNull]` under the same token
seal. A creation records `{"create":token}` in place of the ordinary
edit token string. Only that receipt can confirm a retried creation,
even when another edit or no-op leaves the same heading. Keep their
copies separately, binding the document ID inside
the seal and checking it before exposing recovery text. Never treat
a named token or copy as a default one. Neither private record travels
in history shares.

Select the first 16,384 note events or 16 MiB of signed note bodies
across all documents, whichever runs out first, in verified channel
order. Reserve one slot for `notes` and take up to 31 more distinct
IDs in that order. Count a named ID against the stable account of its
first signed edit, across all devices. Allow at most 16 per account so
two members can use all the slots but one cannot fill the list. An
omitted ID stays omitted even when a different member edits it.
At either limit, refuse new local creation but keep existing documents
editable. Retain excess signed events for relay
and report incomplete coverage; never merge them into another note.
A change must be uncompressed, at most 32 KiB, with at most 256
dependencies and 32,768
operations. Check these limits before expanding runs. Apply at most
524,288 operations in total. Charge the default note first, then named
documents in order of first appearance, each in verified channel order.
At exhaustion freeze editing and report incomplete coverage. Check the
16 KiB UTF-8 text limit at the author's causal revision: concurrent edits may merge into
a longer note, which may then be shortened.

An identical change hash at the same actor and sequence counts once.
Different hashes there make the note `disputed`: exclude that actor's
changes from the earliest conflict onward and keep the signed originals.
All authorized writers, including the restored device, can continue
from the undisputed merge. If a local position is disputed or an own
edit is unapplied, use a fresh random nonzero actor branch at sequence
one for each new edit. Check against known positions before signing.
Do the same for a stale base: revision numbers can repeat across restores.
This does not relax the General signing checkpoint, grant or budget.
`alternatives` shows up to eight distinct
changes at the first conflict on each branch, in verified channel order,
with event ID, endpoint and the author's causal text. Use null text if the
change cannot be verified or its view exceeds 64 KiB. Count further
versions in `alternatives_omitted`. Rebuild when the authorized set shrinks. Report
`incomplete` for missing dependencies, invalid changes or a reached
limit. If the latest committed local edit no longer applies, offer its
`recovery_text` for private copying, even after further shared edits.
An edit waiting on a missing dependency can still integrate on arrival;
then retire its recovery notice. Never automatically publish a recovery
copy or treat it as a receipt.

**Linked continuations.** The original prefix uses `note` as above.
Use a required `noteRun` extension in General for a continuation and
subsequent changes, under the same notes grant. Older readers see an
unsupported body. In `[clientID, documentID, ["noteRun"], {"noteRun": …}]`
the value is one of:

* `[previous, digest, tips]` with document ID `notes`: sign the boundary
  of a full prefix (also allowed with less than one maximum change of
  operations left). `previous` is null initially, then the preceding
  run ID. `tips` is a byte string of sorted distinct 32-byte event IDs,
  the last included note edit per endpoint. Also close the prefix at
  896 distinct endpoints so the signed frame fits the channel transport.
  Reconstruct the ordered prefix through those tips, excluding later
  edits and other endpoints. Require the exact digest, the same work
  bounds and an exhausted budget. Missing or withdrawn evidence does
  not authorize a continuation.
* `[runID, Bytes(rawAutomergeChange)]`: an edit in the new prefix.
  Only project edits for the winning run. Apply the usual document
  and actor checks within that prefix.

`digest` is `H("noteRun", [previous, Bytes(concatenated ordered edit IDs)])`.
Choose the first valid boundary in verified channel order. Identical
boundaries produce the same successors regardless of signer. Derive each
new ID as `note-` plus the first 16 bytes in lowercase hex of
`H("noteNext", [runID, oldDocumentID])`. Preserve the original slot order
and account charges. Seed each new document by inserting its predecessor's
merged Markdown at zero on the empty document under branch zero and
the non-endpoint author `seed:` followed by the old document ID.
For empty text keep the initial head. `runID` is the digest itself. The
signer supplies neither seed data nor a seed hash that could strand a
valid prefix. This keeps even 32 full notes in one atomic publication,
including concurrent merges larger than a single change.

Like the initial text object, the exact seed change is part of the
required `noteRun` feature. Freeze the Automerge 0.12.0 UTF-16 text
transaction: one `splice_text` at zero deleting nothing, no message or
timestamp override, no normalization. The Linux release gate checks
[golden heads](../backend/core/src/document.rs)
for empty, Unicode, full-length and over-limit merged text. Preserve
these heads on library upgrades. A different construction requires a new
required extension so old readers withhold it as unsupported.

Start fresh actor sequences;
never copy actor positions, edit tokens, disputed alternatives or local
drafts. Start fresh limits for later edits. Keep predecessor evidence
and text read-only; there is no compaction or automatic cross-boundary
merge. Recheck on changes to verified history, including removals.
Recheck the exact covered IDs before reusing a verified run. A changed
winner retires the local revision ranges of both the displaced run and
its archived predecessors before making any of those IDs editable again.
An unwitnessed proposal is withdrawn with the signer's other unwitnessed
events. Removal alone does not erase a witnessed proposal.

Keep the session responsive during reconstruction. Give one worker the
verified Notes inputs and arrival order, never the writer or signing key.
Check the roster and ordered events again before exposing its output.
On a local continuation recheck the requested prefix, edit authority and
storage before signing. Commit the link before acknowledging it. Construct
seeds on the worker exactly as for a received link or a restart.

Resolve calendar authority from the signed admission's stable account,
never a name or identifier supplied in the operation. A change or answer
references the exact schedule event and its revision. A cancellation
wins over a competing edit. See [calendar](calendar.md) for the commands
and projection.

**Packet.** Seal the entire signed `lalia/channel` frame once under a
fresh random 32-byte content key. Wrap that key for each transfer or
local archive. Both layers use ChaCha20-Poly1305 (RFC 8439) with a
32-byte key, a fresh random 12-byte nonce per encryption and a 16-byte
tag. Draw the content key and nonces from the system CSPRNG. Below,
`|` concatenates raw bytes without lengths or separators, quoted strings
are ASCII, `\0` is one zero byte and each ID is 32 bytes.

```
post AAD = "lalia/general/post\0" | genesisID | eventID
post     = postNonce | encryptedFrame | postTag
wrap AAD = "lalia/general/wrap\0" | genesisID | eventID | SHA-256(post)
wrapper  = wrapNonce | encryptedContentKey | wrapTag
packet   = wrapper | post
```

Hash the whole `post`, including its nonce and tag. Only the 60-byte
wrapper changes on retry, forwarding or archiving. The packet is 89 to
30,720 bytes inclusive (88 bytes overhead). The sync request carries
`{"chat":[eventID,packet]}` with both values in lowercase hex. Take the
genesis ID from the pinned network. Authenticate both layers, then
verify the Ed25519 signature and compare the [signed record](#signed-records)
ID to the supplied event ID. A valid wrapper alone proves neither
authorship nor admission.

**Link key.** Require the authenticated full chat ALPN (`lalia/chat`),
never `lalia/text`. Check the live connection and both endpoints' active
membership at release and receipt. Use 32 bytes from that connection's
TLS exporter (RFC 8446 §7.5), with ASCII label
`EXPORTER-lalia-general-wrap` (no terminator) and 96-byte context
`genesisID | senderEndpointID | receiverEndpointID`. These are the Iroh
endpoint public keys on this hop, independent of the author and who
dialled. Use local then authenticated remote on send, remote then local
on receive. Reversing direction or reconnecting changes the key.

**Local storage.** The journal payloads, with one-byte record tags, are:

* `8 | firstReceipt | eventID | packet` — signed 64-bit big-endian Unix
  milliseconds and a packet wrapped under the local archive key.
* `9 | eventID` — delivery evidence for a local post (peer acceptance or
  receiving the verified post back), not a read receipt. If an inventory
  includes an unacknowledged local event, request the body even if it is
  already present locally. A matching ID by itself proves no delivery.

The event IDs, receipt times and lengths are visible in the journal.
The random 32-byte archive key stays on this device **in plaintext** in
`network.archive`. A journal alone does not expose General bodies, but
a copy of the profile including that file does. Losing the key makes
the local packets unreadable. Peers receive per-post and sender epoch
keys bound to their link and account as described below. File permissions
protect the local archive key, account
and device signing keys, and the app's plaintext drafts and retry copies.

There is no per-packet algorithm tag. An incompatible link wrap needs a
new full-chat ALPN and generation. A different archive format needs a
new journal record type; never reinterpret type 8. The earlier exporter
context without the receiver was used only in disposable development
tests, including the cross-region trial. It was never released.

**Access.** Every admitted reader can decrypt, retain and relay posts,
including available history from before admission. Relays can correlate
the stable ciphertext. Once a peer learns of a removal it stops sharing
with the removed member. It cannot erase copies or prevent a reader
from disclosing them. A peer that has not yet learned about a removal
may still release keys and send under its earlier epoch.

The [seal vectors](vectors/general-seal.json) use fixed keys and nonces
and an opaque test payload. They pin both AADs, archive and link packets
and tampering cases. The fixture link key stands in for exporter output;
the peer test checks the label and both directional contexts on a live
connection. Check the [independent generator](vectors/general-seal.py)
from the repository root:

```
guix shell --pure python python-cryptography python-cbor2 -- python3 doc/vectors/general-seal.py --check
```

### Sender epochs

Each General writer generates an independent random 32-byte group secret.
Rotate before the next new post whenever the verified control set changes
(including removal), on restart and after 65,536 deposits. Never activate
a received or restored secret for writing. This lets disconnected writers
post without waiting for a coordinator. Readers can use an earlier secret
for its original deposits, including after removal. Other epochs require
separate keys. The control commitment identifies the writer's view; it
does not grant the author or relay any authority.

Use the same nonce, cipher and tag conventions as for the packet above.
`seal` includes the nonce and tag. `controls` is the writer's `Roster::tip`
and `device` the certified signing device ID. `post` is the unchanged
ciphertext, including its nonce and tag. Hash with SHA-256. `derive(info)`
is 32 bytes of HKDF-SHA256 with salt `genesisID`, input key material
`secret` and the indicated info:

```
handle  = derive("lalia/general/handle\0" | device | controls)
boxKey  = derive("lalia/general/box-key\0" | handle)
boxAAD  = "lalia/general/box\0" | genesisID | handle | hash(post)
box     = seal(boxKey, boxAAD, device | controls | eventID | contentKey)
header  = signed generalDeposit [handle, box, hash(post), length(post), [],
                                 {"epochGrant": BLAKE3(grant)}]
keyAAD  = "lalia/general/epoch\0" | genesisID | eventID | hash(header)
archive = seal(wrappingKey, keyAAD, secret) | header
deposit = u16be(length(header)) | header | post
```

The signer of the header must be the certified signing key of the
verified inner post. Recompute the handle, check both IDs and the content
key against the packet, and check the exact ciphertext length and hash.
Checkpoints preserve `deposit` byte for byte by reconstruction. Neither a
device-local nor a connection-specific wrapper belongs in the reusable blob.
Use `network.archive` for `wrappingKey` locally. Journal tag `10` carries
`firstReceipt | eventID | u16be(length(archive)) | archive | packet`.
Legacy packets without an archive envelope retain tag `8`. Upgrade them
on receipt of a verified envelope for that exact event, preserving its
first local receipt. Never replace a signed deposit with a bare packet.

**Sender grant.** Before the first post under a fresh key, the writer
issues a detached `generalEpoch` grant in the [share format](#sharing-general-history)
below. Use the device's first signed sequence in that epoch as its number;
the handle distinguishes forks and restored writers even at the same
number. Use `"lalia/general/epoch-recipient\0"` instead of the share
label and `generalEpoch` instead of `generalShare`. Wrap the sender
secret itself to each eligible account, including the writer. In place
of `sealedIndex` use these bytes:

```
numberKey = derive("lalia/general/number\0" | handle)
payload = handle | seal(numberKey, handle, u64be(firstSequence))
```

Store the grant by its BLAKE3 address in `network.epochs` before
publishing the post. Include one copy per referenced grant in `epochs/`
on export. The original sender signs both the grant and its address in
the deposit. Check its exact historical authority, the audience, the
boxed control commitment, handle, device and signed position. It must
fall within the 65,536 positions starting at `firstSequence`. Rotate
even with fewer deposits if recovering an own post advances the writer
beyond this interval. A
relay must know every control in the writer's view before releasing
these keys. A shared index must include those controls in its own
signed view, even when the reader has since learned more. A missing
local grant prevents re-sharing but does not hide saved text; request
the proof again from a peer. An earlier deposit with no `epochGrant`
has no frontier proof: require an exact control commitment for sharing.

For each device compare the signed sequence of every post against the
signed starts of its grants, independently of delivery order. If a grant
starting at or before that position includes a control absent from the
post's view, retain the authenticated text and warn, but withhold the
post from forwarding and shared exports. This includes reusing an older
epoch after a removal. A delayed grant can establish the conflict after
the fact. This catches stale writers once they have signed evidence of
a newer view. It cannot recall keys or copies already received, detect
knowledge never committed by the writer, or prevent a current member
from disclosing plaintext.

**Live transfer.** After controls, a full link to a certified reader sends
`chat_archive = HPKE(recipient, info, secret) | header`. Use RFC 9180
Base mode, X25519/HKDF-SHA256/ChaCha20-Poly1305, empty AEAD associated
data, sequence zero. Each wrap uses a fresh encapsulation and takes 80
bytes (32-byte encapsulated key, 32-byte ciphertext, 16-byte tag).
`recipient` is the active account history key. `link` is the directional
exporter above. Use the following context and key for the packet wrapper:

```
info = "lalia/general/recipient\0" | genesisID | eventID | hash(link) | hash(header)
packetKey = derive("lalia/general/hop\0" | link)
```

This binds both ciphertexts to the current connection. Stripping the
envelope from this packet makes it unreadable. When the post has no
deposit, the reader lacks a certified key or the request does not opt in
to the verified grant's format (`chat_hpke` and, for bit 30, `chat_slots`),
send just the packet with its content key wrapped by `link`. Never send
an epoch secret that way or bypass verification of a referenced grant.
Accept an older sender's exporter packet only if the packet itself
authenticates directly under `link`. Discard any accompanying exporter
archive envelope. Such text can be checkpointed once another reader
supplies a verified signed deposit.
The recipient can rewrap an old epoch for a newly admitted General reader.
Previously obtained secrets work on their original deposits indefinitely;
they cannot open new epochs after an informed writer rotates.

**Offline checkpoint.** With the app stopped, run
`lalia-peer PROFILE network archive NEW_DIRECTORY`. This exports General
only. Report the ID and position of each skipped post missing a signed
deposit or grant, save the usable subset and exit nonzero. Refuse to
overwrite a directory. Group the held posts by device in sequence
order. Split at missing links, forks, changes of key, and boundaries
between groups of 64 positions. Name each blob by the lowercase hex BLAKE3
of the entire **sealed** blob, compatible with Iroh's raw blob address.

**Packed ranges.** Compress the exact signed post bytes together, before
sealing. Retain each original signed deposit header, which already boxes
the event ID and content key, and the original 12-byte post nonce. Do not
decode and reserialize the signed bytes. In sequence order encode:

```
record = u16be(length(header)) | header | postNonce | signedPost
plain  = (u32be(length(record)) | record)*
frame  = codec | u32be(length(plain)) | payload
```

Use one zstd frame at level 3 (`codec` byte 1), or the raw bytes (0) if
shorter. Limit each record to 1–65,536 bytes, the range to 1–64 records
and both plaintext and zstd window to 4,194,560 bytes. Require exactly
one regular zstd frame or the exact raw length. Reject extra data,
unknown codecs, size mismatches and outputs exceeding the advertised size.

Seal under the original epoch secret using `derive` above. `count` is
one byte and `signer` the writer's 32-byte signing public key:

```
id  = derive("lalia/general/segment-id\0" | signer | count | hash(frame))
key = derive("lalia/general/segment-key\0" | id)
aad = "lalia/general/segment\0" | genesisID | signer | count
blob = count | id[0:20] | seal(key, aad, frame)  # use id[20:32] as nonce
```

The 32-byte synthetic ID commits to the exact encoded frame, so changes
to compression also change the key and nonce. Identical encodings give
identical blobs across readers, private backups and new grants. Different
zstd builds may encode the same posts differently and thus change the
blob address. A holder can observe equality, count and compressed size.
Reading even one post may require fetching the entire packed range
(at most 4,194,614 bytes). Check its address, authenticate the seal and
recompute the ID **before** decompressing; check the decoded record
count. A zero first byte instead identifies a legacy sequence of
`u32be(length(deposit)) | deposit` (same record and count bounds).
Never retry a failed packed seal as legacy data.

For each packed record verify and open the signed header, then reproduce
the original post ciphertext and tag with the recovered content key,
original nonce, original post AAD and exact signed bytes. Accept only if
the signed length and SHA-256 match, as for a legacy deposit. A valid
segment seal proves knowledge of the epoch secret, **not** authorship.
Verify the inner signature, event, sender, grant and membership evidence
as usual. Never use the recovered key and nonce to publish a changed post.

The final `general.index` is sealed with the profile's `network.archive`
and AAD `"lalia/general/index\0" | genesisID`. Its plaintext concatenates,
for each blob, the raw 32-byte address, signing public key, epoch secret
and one `firstReceipt | delivered` per deposit (signed big-endian i64
milliseconds and a byte, 1 only for confirmed local posts). The verified
blob determines the count. The encrypted index is limited to 64 MiB.

`lalia-peer PROFILE network restore-archive DIRECTORY` needs this profile's
keys and membership evidence. It checks the index, every address and
both signatures before appending missing posts and receipts. Publish
one journal head for the complete batch. An interrupted append can be
retried by repeating the command. Reapply the current
removal evidence on replay. This recovers records from a checkpoint;
it does not back up credentials, grant access, or replace missing controls.

### Storage measurements

A local General journal sample with 128 UTF-8 bytes of text, a 20-byte
client ID, a predecessor and no observed heads occupied 1,196 bytes:

| Component | Bytes |
| --- | ---: |
| Body (including 8 bytes of CBOR framing) | 156 |
| Channel frame | 19 |
| Signed `channelPost` (126 envelope + 258 fields) | 384 |
| Signed `generalDeposit` (129 envelope + 277 fields) | 406 |
| Post nonce and tag, plus two 60-byte key wraps | 148 |
| Local metadata | 43 |
| Journal marker, length and BLAKE3 checksum | 40 |

Each signature takes 64 bytes and its public key 32. At the sampled
integer widths each observed head adds 73 bytes. The detached epoch
grant, 73-byte delivery receipt and display state are separate. The
1,156-byte writer checkpoint is replaced, not appended for every post.
These are live journal costs before range packing. In particular, the
predecessor chain alone does not authenticate each deposit's binding
to a grant. A holder merging ranges must preserve that evidence.

### Sharing General history

`network share-archive NEW_DIRECTORY` uses the same blobs, but writes
`general.share` instead of the private index. With the app stopped, any
active General reader with the necessary membership proofs and a key in
the signed audience can run `network read-archive DIRECTORY`. The original
writer and the exporter can both be offline. A holder needs neither key.
For each segment, encrypt its address, signer and epoch secret (96 bytes)
in the index. Omit receipt times and delivery status. Seal this index as
above under a fresh random key. One share can cover multiple epochs.

The issuer is the exporting device. Reconstruct its exact roster by
expanding the supplied sorted control frontier against locally verified
records, never adopting that snapshot as the current roster. Require an
authorized issuer in that view. Enumerate accounts with a usable General
device in ascending revision ID order, deduplicating repeated admissions
and devices. Count and exclude accounts without a certified history key.
Refuse to create a share with no recipients.

```
audience = hash("lalia/general/accounts\0" | (revisionID | historyPublicKey)*)
info = "lalia/general/share\0" | genesisID | rosterTip | issuerDeviceID |
       audience | revisionID | hash(sealedIndex)
manifest = issuerDeviceID | u32be(flags OR frontierCount) | frontierIDs |
           decisions | HPKEwraps
signature = signed generalShare [genesisID, rosterTip, audience,
                                hash(manifest), hash(sealedIndex), [], {}]
general.share = manifest | u16be(length(signature)) | signature | sealedIndex
```

For both `generalShare` and `generalEpoch`, collect the distinct revision
IDs issuing `netAccount` controls with `critical` set or an effect other
than `add` in this signed view. Include removed revisions. If none, use
zero flags and empty `decisions`. Otherwise set only bit 30 and encode
one decision per such revision, in ascending ID order:

* `00`: the writer cannot interpret this revision and withheld its slot.
  Never allow this for the issuer's own revision.
* `01`: no eligible General device with a certified history key.
* `02 | historyPublicKey`: one slot, with the 32-byte key shown.

The frontier fixes the count and order, independent of feature support.
Check every understood revision against the reconstructed audience;
only a signed `00` for a revision above can withhold an eligible slot.
For a locally frozen revision, use a signed `02` only to reconstruct
the audience hash and number the wraps. Never use it to open a slot,
authorize a sender or recipient, or issue a new wrap. Other accounts
continue to exchange HPKE envelopes. Verify the original signature over
the entire manifest, including all opaque slots, on upgrade as well.

Older grants use zero flags and no decisions, or only bit 31 with
`u32be(count) | heldRevisionIDs` instead of decisions. Require 1–1,048,576
strictly increasing IDs for that list, each eligible for `00`. Every
locally frozen revision must be explicitly held in these older forms;
never guess a missing recipient or skip the audience check.

Each wrap uses the live-transfer HPKE suite with the indicated `info`
and the index key as plaintext. The genesis pins General; the sealed
index commits to every included epoch secret and blob, and each blob to
the original signed deposits. Recheck every post against **current**
membership, newest position first per device, so an old share cannot
undo a removal. Report exclusions. Keep original event timestamps, use
local first receipt and never credit a shared index as a delivery receipt.
The grant authenticates its included ranges, not completeness. A new
member needs a fresh grant from a current reader. Removing an issuer
does not invalidate their previously signed grants. The CLI refuses to
import shares for a removed local account, but members keep their old
keys and can decrypt any prior share that included them. Neither the
issuer nor the membership protocol can revoke a copy.

## Sealed history

For fresh-device range retrieval, see [personal history](personal-history.md).
It tightens the handle-only access proposed below for private history.

The following is a proposal for general-purpose storage peers and private
history, separate from the implemented General checkpoint above.

Seal public-channel and private history before storage. The signed
public fixture tests inner records only. Use independent archive
encryption keys per conversation and epoch. Wrap archive material
separately for each authorized account's devices and recovery bundle.
Use fresh random handle material per epoch. The storage handle is
`H("handle", [network, conversation, epoch, material])`. Possessing a
handle permits requesting bytes, not decrypting them.

**Discovery.** Deliver handle material with each authorized epoch key
via the invitation, authenticated member sync or encrypted recovery
bundle. Save holder keys, routes and inventory heads there too. Start
with those routes, peer referrals or voluntary capacity advertisements.
Ask willing peers for `heads` by handle, compare pinned inventories,
then fetch manifest deposits and their predecessors by **outer** ID.
If a manifest is missing, scan unaccounted deposits under that handle
and rebuild the reader index from verified contents. After a nonmember
volunteer opts in, the depositing reader or a forwarding holder gives
it the handle for the inventory to copy, without the handle material
or any decryption key.
Do not publish a handle-to-conversation directory. If all known routes
fail, seek referrals and show a discovery gap. A lost handle cannot
be reconstructed from a channel name.

**Proposed storage exposure.** A query reveals the handle and requester
endpoint to the queried peer. A holder sees the network, handle, epoch,
depositing device ID, outer signing keys, object IDs, parts, nonces,
sizes, digests, wrap commitments, erasure public keys and pruning links.
It sees timing, inventory order, batch grouping, offsets and order
within each batch. A batch packed in stream order reveals relative
order, not necessarily the merged conversation order.

This layout uses a handle for lookup and seals the conversation ID,
stream positions, causal depth, inner message IDs, authorship proofs,
targets, manifest contents and message bodies. Do not rely on anonymity
or secret ordering: a volunteer may know the conversation ID, infer
participants and order, or link epochs via repeated identities. Rotation
changes the lookup value; it cannot unlink traffic or make a known
handle secret again. A holder that is also a reader learns content
through its separate read access.

For each header, body, manifest, inner index page and file key use a separate
random object nonce and 256-bit content key. Proposed primitives for
independent review: ChaCha20-Poly1305 with a fresh 96-bit nonce and
RFC 9180 base HPKE (X25519/HKDF-SHA256/ChaCha20-Poly1305). Associated
data is the encoded array `["lalia/history/sealed", network, handle,
epoch, objectNonce, part]`. Encrypt `[conversation, epoch, signedID,
part, bytes]`; use the same context plus ciphertext digest and recipient
key ID as HPKE info. Wrap the content key to the epoch encryption key;
wrap the epoch secret to every current participant, **including the
sender**. A history-inclusive invite can thus supply old epoch secrets
without rewriting signed deposits. Encrypt file bytes separately;
keep filenames, keys, plaintext commitments, references and inner
signatures inside. A holder cannot rewrite the recipient set:

```
deposit    network, handle, epoch, depositorDevice, objectNonce, part,
           nonce, ciphertextDigest, ciphertextLength, wrapsRoot, erasureKey
```

The depositing device signs this record; its ID names the stored object.
`erasureKey` is null for non-prunable parts.
Verify the outer signature with the supplied signer key, length, wrap
commitments and ciphertext digest before accepting it. This check needs
no membership lookup. Replicate the original bytes. Readers verify the
signer's device binding and authority. After decryption recompute
the handle from the inner conversation and epoch, check part, ID, inner
signature and body commitment. Never count outer authentication as proof
of authorship. Each writing device owns a separate append-only
encrypted `manifest` chain per epoch mapping inner heads and ranges
to deposits and segment manifests. Its `previous` names the preceding
manifest deposit ID. Enumerate the outer manifest part
in inventory pages; readers find the tips after opening it. Keep
conflicting successors as evidence. Forward the **original** deposit;
re-sealing yields a different ID and is an explicit operation, never a
gap-fill strategy. Readers deduplicate verified inner IDs. Holders can
only deduplicate exact deposits and must charge distinct ciphertexts.

For `batch`, `addressesRoot` commits to ordered leaves
`[depositID, offset, length]`. Verify exact non-overlapping coverage
including length prefixes, common handle and part, each deposit, and
the complete blob hash and length before receipting. Use detached
authenticated pages and Iroh transfers for large objects. A batch is
an additional location for those deposits. Retain individual lookup
by ID. Verify replacement coverage before retiring the old locations.

### Recovering the keys

**Account continuity.** General implements the first account history
key generation, certified device provisioning keys and signed sender
grants. Holders may serve these records without receiving plaintext
secrets. The profile-local checkpoint alone does not provide this access.
Pairing transfers all certified generations to a new device. Single-device
revocation and [offline account recovery](recovery.md#recover-after-device-loss)
each start a fresh generation for the surviving devices.

**Device pairing.** Before seeing a request the approving device saves
a fresh, cryptographically random 32-byte nonce privately. Its offer
includes only the commitment to that nonce: BLAKE3 of
`lalia/network/pair-commitment`, a zero byte and the nonce. The new
device creates independent keys and a fresh random incarnation after
receiving the offer. Neither the request nor its saved copy supplies
a comparison code.

Compute the request digest with BLAKE3 over `lalia/network/pair` and
a zero byte, then the network, genesis, Safe conversation, initial key,
account revision, commitment and verified device request ID. Append,
for the approving contact then the new contact, its endpoint key and
BLAKE3 of its signed contact statement. All fields after the domain are
32 bytes. Verify both contacts and the device proof. The approving
device checks the offer against its own profile and, under the exclusive
profile lock, durably binds the offer to this digest **before** revealing
the nonce. An exact retry may recover that reveal. A different request
cannot use it, even after restart. This prevents choosing a replacement
request after learning the nonce. No grant is signed at reveal.

Check that the nonce opens the commitment. The full revealed transcript
digest is BLAKE3 of `lalia/network/pair-code`, a zero byte, the request
digest and the nonce. Display its first six bytes as 12 lowercase hex
digits on the new device. The owner types those digits on the approving
device, which independently recomputes them for the locked request.
On mismatch discard the offer permanently. Never accept a code computed
from a request alone.

The new device creates its own endpoint, signing key, provisioning key,
stream checkpoints and local archive key. For the account history
generation, wrap its 32-byte secret to the certified device recipient
with HPKE Base. The info is `lalia/network/pair-history` and a zero byte,
then the full revealed transcript digest, verified roster tip and certified
generation public key. The approval carries the nonce. Check it against
the saved commitment and recompute the revealed transcript digest from
the local request. The approving endpoint signs BLAKE3 of
`lalia/network/pair-approval` and a zero byte, the full revealed transcript
digest, roster tip, then each generation public key and its 80-byte wrap in order.
Require exactly the certified generation, verify both devices' active
account and the new public keys, check that signature, then unwrap and
recompute the public key. Publish the network profile only after all
these checks and durable key installation. No account root crosses the
link. Reissuing a lost approval requires another explicit comparison.

On approved pairing or authenticated recovery, transfer **all** historical
generations available to that account, encrypted to the new device.
Revoking a device requires a new history key distributed only to surviving
devices and a fresh sender epoch from each informed writer. Removal excludes
the entire account. Neither operation can revoke a previously obtained copy.
When a new member joins General, a current reader can grant historical
epochs to the new account by signing additional wraps under the current
membership proof. The original deposits and sender statements stay intact.
Check each historical post against the current removal evidence. In private
conversations extend access only to epochs explicitly covered by the
invitation. Recovering an identity by vouch alone grants no prior keys.

Prefer another trusted device, then a passkey-derived secret (WebAuthn
PRF where available), then a high-entropy printed recovery code. These
are independent wraps of a random bundle key, domain-separated by
account, factor and purpose. Ordinary passkey sign-in alone is not a PRF
result. A trusted device verifies the new device out of band and wraps
to its fresh key. The registry and holders store only encrypted recovery
data and signed commitments. The bundle includes the protected root,
archive epochs, trusted roots, directory and membership proofs, handle material,
device chain, latest known heads and receipt roots. Back up the author's
per-body erasure secrets in the encrypted bundle before relying on them.

For recovery without a device certificate, enroll a separate read-only
key per factor. Derive it with a distinct label from the high-entropy
factor output. Keep its locator, public salt, pinned root and holder
routes with the recovery instructions. `prove` under this key identifies
a requester fetching the encrypted bundle, its wraps and signed manifest
chain. The encrypted bundle can be mirrored like other ciphertext.
The recovery transport key never signs
chat or registers a device. A printed code can work without the registry.
A passkey may need its relying-party origin and PRF support; test an
actual restore before counting it. A synced PRF-capable passkey extends
trust to that sync account and its recovery mechanisms.

Each recipient account supplies fresh public wrapping material
committed by its signed account revision and backed up by that account.
Prepublish backed-up keys so an offline member need not countersign
another member's invitation. Readiness attests recoverability of a
wrapping key, not approval of a roster.
Check `recipientsRoot` and `wrapsRoot` against the proposed membership
before activation. Keep affected messages as local drafts and show
whose setup is pending until the new epoch is usable.

1. **Prepare:** retain the last usable bundle. Build a new encrypted
   generation with an account-root-signed `bundle` record
   `[network, account, number, previous, ciphertextDigest, wrapsRoot]`
   and persist the pending transition locally.
2. **Back up:** deposit on configured holders and at the sign-in service.
   Proposed activation minimum: one qualifying receipt and verified
   read-back per account. Record progress per destination. On failure show “backup
   pending”; resume on reconnect, a storage notification or explicit
   retry. Each recipient's certified device signs a `ready` record
   `[network, accountID, deviceID, wrappingKeyID, bundleID]`.
3. **Activate:** verify readiness for the exact recipient keys and
   durably back up the matching epoch wraps and handle material encrypted
   to those keys. Recheck controls. If superseded, abandon this transition
   and rotate afresh. Otherwise atomically advance the local manifest
   and queue publication of the epoch and proofs. Retain historical
   keys for authorized reads. A crash before activation resumes the
   pending transition; after it, republish the same commitment. Update
   head checkpoints on deposits independently of key rotation.
4. **Restore:** compare the local high-water mark, trusted devices,
   registry and available holders. Validate the manifest chain from the pinned
   root; reject rollback below any proved head. A missing newer generation
   means partial recovery; conflicting successors stop activation. Without
   an independent witness, freshness is unknown. A missing key is a gap,
   not an empty channel.

With no recovery factor, a person can claim a new key. A peer's
account root signs
`[network, oldAccount, newRoot, scope, voucher, claimNonce]` after
checking the person. **Proposal:** each contact chooses whether to
accept each link; network admission is a separate decision. No number
of vouchers automatically grants private access.
Network admission supplies retained public history; **old DMs may
be lost forever**.

A DM partner who can still decrypt may explicitly select a conversation
and range, verify the new fingerprint, and send a fresh encrypted copy
to that key. Show that the key is vouched for, not recovered, and how
much history will be disclosed. Preserve the original signed records,
add partner-device-signed resend provenance (network, conversation,
partner, recipient and original IDs), and
check them in their original context. Do not send archive keys. The
recipient may separately mark the old identity as theirs locally. That
affects display only; it cannot sign, revoke, or convince a third party
on the old key's behalf. Holders perform neither action. Deposit the
resend with its provenance in the new recipient's recoverable archive.
Each voucher's account root can sign a withdrawal naming the claim ID.
Stop relying on withdrawn evidence for future decisions. A reappearing
old key does not merge identities: show both fingerprints, suspend automatic mapping,
and ask contacts to verify again. Neither withdrawal nor reappearance
can retrieve plaintext already shared.

## Replication state machines

* **Publish:** draft → admitted and locally committed → pending custody
  → stored once → replicated. Persist the signed bytes, stream head and
  durable outbox together. Acknowledgments for chat delivery, holder
  storage and media availability are independent. Deduplicate receipts
  by holder and ID.
  A `delivered` record is a recipient device's signature after durable
  live receipt; seal it with the conversation. A restored row cannot cause
  one to be issued. No receipt is evidence that a human read the post.
* **Hold:** offered → checked → durable → receipted → forwarded. Authenticate
  before reserving space. Limit outstanding bytes, new deposits and read
  bandwidth per depositor/requester, with separate capacity for other
  peers and control traffic. Reject malformed data, park exhausted
  requests for credit and release reservations on cancellation. Never evict
  ordinary messages to admit new ones. Install immutable objects, then atomically
  advance the index before signing receipts. A crash can leave orphan
  objects; replay completes the index or garbage collection removes
  uncommitted bytes. A repeated deposit returns evidence without another
  charge. Forwarding is idempotent; no recursive forwarding of receipts.
* **Restore:** idle → discover → compare → fetch → verify → install →
  covered at named heads, or partial with a list of missing proofs.
  Union independent manifests and saved heads; translate missing stream
  ranges locally into blob ranges and individual deposit IDs. Resolve
  missing control evidence by digest from authorized sources. Use
  at most two outstanding pages per holder and round-robin conversations
  behind control and live chat. A changed root starts a fresh comparison;
  retain verified objects. Stop superseded requests, discard late replies.
  New peer, permission, key, `changed` notification or explicit refresh resumes
  partial work. No polling.
* **Verify:** bounded parse → check commitments → decrypt if needed →
  check signatures, authority and visibility → render eligible rows.
  Quarantine invalid objects, park missing dependencies by digest and
  wake dependents on installation. Persist the page cursor with rows,
  summary provenance and gaps. Advance the separate settlement cursor
  only after independent checks. Merge live and restored IDs once.
  Restore never writes the send queue or marks delivery.

| Input | Durable transition | Effect after commit |
| --- | --- | --- |
| Publish confirmed | bind if needed; append event, head, pending destinations | request credit once from each |
| Transfer credit received | retain pending IDs until receipted | send only within granted budget |
| Holder commits | append object and advance authenticated index | return receipt, notify subscribers, release credit |
| Receipt verified | record opaque custody at that index | count only eligible confirmations; no chat acknowledgment |
| Page verified | install evidence, page cursor, gaps and pending dependencies together | render eligible rows; prioritize requested ranges and targets over background catch-up |
| Private departure, network removal or device revocation | suspend affected work; apply cuts and retain accepted history and existing keys | cancel affected member requests and queued key releases |
| Authorship or authorization disputed | quarantine the row and dependent effects | withdraw them from the verified view pending resolution |
| Two authorized texts at one device sequence | retain both signed events | show both texts and flag the disputed order on each |
| Connection lost | retain pending IDs and verified cursor, discard session credit | wait for a new connection |

### Reactions

Today's [chat contract](contract.md#chat-snapshots) budgets 1 MiB per
message for admission of distinct reaction keys. Charge each key its
UTF-8 length plus 128 bytes. Removed keys still count. Refuse a new key
that would exceed the budget; keep existing keys usable even on older
rows already over budget. The limit bounds the key map, not the history
of changes. Use the same budget for signed General reactions. Ignore the
effect of an over-budget key but keep the authenticated event for chain
verification. Rebuild from history on recovery or changes to the cut.

For General, `emoji` is an exact nonblank single-line text key up to
16,384 UTF-8 bytes with the same control exclusions as publication labels.
`want` is a boolean. The actor is the certified signer's stable account.
In ascending verified `(depth, event ID)` order, take the first occurrence
of each `(device, reaction opID)` and set membership for that account,
target and key. The latest eligible set wins, including a removal. Two
devices of one account therefore count once. Neither wall time nor arrival
order breaks ties. Only visible text posts, replies and files in this conversation
at a lower depth are eligible targets. Recover missing events and
reevaluate before displaying the result.

### Moderation

**Proposed moderation.** Apply the same capability and continuity checks
live and on restore. The public fixture implements neither operation.
`hide` targets exactly one original `post` or `reply` ID in the same
conversation. It covers all edits, including later ones. `unhide`
targets exactly one verified `hide` ID there, regardless of who hid
the message. Reject other target kinds. Show **Hidden by** with the
active actors and attribute reversals too. Each hide remains active
until reversed; reversing it twice has no extra effect. A local reveal
shows the latest verified version only to that reader, without changing
shared state. Neither action prunes bytes or overrides erasure.

Propose keeping moderation effects within the actor's accepted
prefix after network removal. Another member can undo a surviving hide.

**Window state.** Use the same [window summary](#reading-a-window)
for moderation. Prove each requested message's pre-cut hide set
against `activeRoot` on demand. For each active hide supply the original
signed `hide` with inclusion and grant proofs. Check actor, target and
authority at issuance.
Install state and frontier together. Fold verified changes since the
cut into the displayed state without replaying toggles. Each surviving
hide remains individually reversible.

**Trust and disputes.** The signer vouches for completeness and the
absence of a later `unhide` through that cut. Missing or contradictory
evidence leaves the state **unknown**. Compare [window commitments](#proposed-window-commitments)
at a common frontier. Retained signed headers can prove a false claim;
without them a dispute may remain unresolved.

**Optional compaction.** Older chunks may drop superseded toggles
after durable read-back of the summary and replacement proofs.
`positionsRoot` binds per-stream sequence, ID, predecessor, depth and
frontier facts for covered toggles. Verify chain continuity, order and
cross-cut references without the dropped records. Reject rollback,
ignore covered duplicates and flag forks. Retaining headers preserves
independent audit and dispute resolution.

### Deletion and media

**Proposed author erasure.** `erase` targets the original message and
requires a signature from a certified device of its author. Verify the
inner signature and exact target before suppressing the message and
all edits, even on stale restore. An unhide cannot override erasure.

**Proposed pruning protocol.** For ordinary history retain signed headers,
commitments, verified moderation state and erasure tombstones indefinitely.
Index targets to the actual evidence. For public and private history the author
commits a fresh per-body erasure public key in the original deposit.
Seal and replicate the signed `erase` first. For each prunable deposit,
issue `prune` signed by its erasure key, binding the network, handle,
deposit ID, part and sealed tombstone deposit ID. A holder verifies
that exact outer authorization, tombstone commitment and required
durability evidence. It cannot interpret the tombstone. This exposes
a link between deposits, potentially across handles. A compromised
erasure key can destroy that body, not sign an author's erasure.
Until the durability rule is settled, defer physical pruning.

Block reinstallation of a pruned deposit by ID, including via stale
batches. For each affected blob, first make every surviving deposit
durable and addressable individually or in a verified replacement.
An authorized reader can repack and publish a new encrypted manifest;
a storage-only peer can instead extract the surviving original opaque
objects using the address map. Atomically retire old locations, retain
proofs and prune markers, then unlink old blobs and loose copies.
Never remove unrelated objects or count an obsolete batch as available.
Readers fall back to deposit IDs and check inner evidence; missing
message bodies without a verified tombstone are a gap, not proof of erasure.

Include attachment keys, wraps, local copies and recoverable resends
in reader pruning. A missing tombstone can only be detected against a
witness; report incomplete coverage while reconciling. Neither erasure
nor revocation can recall exports or force independent peers to comply.

Default proposal: fetch attachment and media bytes when requested, including
from a search result, or under an approved recording policy. Never mirror
a library. Each peer, including permanent holders, sets a media cache
byte budget. Proposed recency rule: count local viewing
and playback, and on a headless holder a completed authorized fetch.
An unsolicited reference never refreshes recency.
Persist accounting, reserve space before transfers, cap each depositor's
share, and reconcile reservations after restart. Pin active transfers and
players until release. A saved/exported file and an owner's library are
outside this cache. Retain the signed card and digest; distinguish not
downloaded, source offline, and unavailable from all checked sources.
Verify a returning copy against its original commitment.

## Migration and imports

Keep a separate history store. The binding is the durable association
of a local profile, network, account and conversation with its history
namespace. First publication or checkpoint commits it atomically with
the record. Opening a profile, negotiating, changing a local storage
preference or failing the first write creates no binding. Older binaries
can use the existing chat journal without parsing or rewriting history records.
Do not migrate prior test-pair data. Leave its journals separate;
neither paired signatures nor experimental catch-up establish network
history. Do not re-sign or enqueue those rows. `legacyPosition` stays
null for native events. Preserve unknown history records without
rewriting them or requiring a full archive re-hash to open chat.

**Proposed Discord bridge.** Authenticate the bridge as a scoped importer.
It signs one page of up to 64 messages from one source channel. Commit
to the source, guild, channel, covered message IDs, author dictionary
and ordered entries, including each entry's author ID and name, under
the destination and importer authorization. This authenticates the
bridge's claim about the source author, not a native post signed by
that person. Preserve that distinction on restore and in search results.

An independently authorized import approver (policy pending) signs
a final closure binding the importer public key, scoped authorization,
source, destination, cutoff and exact manifest root and count.
Pin it in the control history independently of the import key and retire
that key. Quarantine conflicting closures for an authorization; never pick the
latest by date. Until closure, a stolen key can forge arbitrary imports.
Require inclusion under the approved immutable closure; a stolen key
cannot then extend the set by backdating another signature. An importer signs
the source service, conversation, message and author
IDs, original time, body commitment, destination and importer authorization.
Proposed default: require both the closure and a scoped authentication-key
authorization for that source and destination with an exclusive source-time cutoff.
Readers can disable it or choose other keys and cutoffs. With no cutoff,
require explicit trust. The cutoff limits claimed dates; the independently
approved manifest limits which records count. A source author mapping is a claim,
never a native Lalia signature. Show `[name]` for Discord and `<name>` for
native members. Colour imported names by Discord author ID and give the full
“name on Discord, via bridge” attribution on hover, tap and in speech. Group identical
attestations by source identity and digest, expose competing digests
without silently choosing one. This design does not authorize running
an import.

**Offline sizing experiment, not a wire format.** A private snapshot
of 815,634 messages yielded 12,773 single-channel pages, each limited
to 64 entries and 256 KiB before compression. The largest measured
page was 48,220 bytes. The experiment stored author IDs and names,
text, timestamps and edits, type, flags, references, reactions, pins
and metadata for 24,329 attachments. It omitted attachment contents,
rich embeds, nested quotes and full user objects.

| Representation | Total bytes |
| --- | ---: |
| UTF-8 message text alone | 33,888,355 |
| Compact canonical CBOR pages | 96,766,438 |
| Pages compressed independently with zstd level 3 | 41,482,550 |
| With one Ed25519 header per page and ChaCha20-Poly1305 sealing | 44,905,684 |
| With one 32-byte address per sealed page | 45,314,420 |

Each page was reopened, its signature verified and its decompressed
bytes compared with the original. The last row averages 55.56 bytes
per message before search indexes, manifests, key grants or replication.
The compact pages are a projection; keep the original source separately.

## Acceptance before deployment

These are acceptance criteria, not a report of passing tests. Compare
the signed **public** fixture against an independent complete-set oracle
under permutations, duplicates, missing ranges, forks and unknown
extensions. Require byte-identical opaque relay and rejection of
noncanonical encodings. Exercise Publish, Hold and Restore on one
channel with a separate store and ALPN; compare chat traces with a peer
lacking the ALPN. A public-only pass is insufficient for private deployment.

* **Window:** interleave edits and reactions with 65 posts and replies;
  require the last 64 originals and all operations since the cut.
  Have several recent replies cite one old reply whose own
  parent is unavailable. Withhold the target. Render the recent replies
  from one signed summary and their witnesses before the fetch completes.
  Require one bounded by-ID lookup with grant proofs, no intervening
  pages or recursive fetch. Supply the target and check the placeholder
  fills. Withhold a predecessor and a frontier delta across the cut;
  require provisional display without settlement, including on restart.
  Reject a wrong frontier or inclusion proof. Exercise isolated Safe
  text lookup on a text-only route.
* **Summary proofs:** pin all tags and layouts, including empty sets
  and pages spanning 256 and 257 leaves. Reject swapped roots, omitted
  range edges and mismatched handoff revisions. Compare overlapping
  coverage at different cuts before and after a reversal. Audit against
  retained headers; retract contradicted facts. Repack without moving
  rows. With **From now on**, check a short window, proof neighbors
  and by-ID requests for leaks across admission.
* **Ordering:** require exactly one placeholder per known missing ID.
  Fill gaps before and after a cut, including conflicting provisional
  positions. Show a message on only one of two devices, restart both
  and insert above it.
  Require **Arrived late** only there, even at equal depth. Restart
  again and require the label to be gone. Check scroll
  anchoring and that neither a sealed cut alone nor a live append
  triggers the label.
* **Compatibility:** before a breaking release, exercise full,
  text-capable and old full-only peers in both directions. Test failed
  handshakes, malformed preambles, equal and misleading generations,
  supersession, mixed queues and attempted downgrades. Check local,
  remote and indeterminate update notices. Keep a second compatible
  link fully functional. Check explicit channel selection, audience
  warning and draft isolation on full and text routes.
* **Signed text:** add golden vectors for the signed `#safe-mode`
  envelope, exact author-signed bytes, signature and event ID across
  full and text routes. Include rejection vectors for changed text,
  ID, timestamp or signer. Bridge both routes in a three-peer chain.
  Require everyone to see each `#safe-mode` post once under its original
  author's signature, even when a second route opens. Reject unsigned
  relays and changed envelopes. Check sealed custody, offline catch-up,
  a new member and a replacement device: recover the retained signed
  order without replaying delivery. Reject replies on both routes.
  Check multibyte text at 16,384 and 16,385 bytes. Test expiry with
  signed times before and after receipt, including stale replay.
  Flag skew only above five minutes ahead without rejecting the post.
  Check the one-week body deadline, four-week serving cutoff (including
  by ID) and eight-week replay guard from first local receipt. Neither
  duplicates nor body fills reset them. Keep queued originals through
  restart until another device confirms the body. Exclude prior test-pair
  data.
* **Catch-up:** restore years of sealed history from an always-on peer
  with the authors offline. Show recent posts before older ranges arrive.
  After catch-up, disconnect and search all authorized ordinary text.
  Check the Discord bridge attribution and reject imports outside the
  signed closure. Reconnect and open one attachment from a search result;
  no other media should have downloaded.
* **Storage:** start without membership or storage opt-in. Have an unlisted
  nonmember opt in, receive a handle from a reader, mirror opaque
  inventory and serve a replacement device without any reader key.
  Repeat with a forwarding holder supplying the handle. Verify that
  one chosen nonmember's signed confirmation suffices for **stored**
  by default for history and for a recovery bundle. With a restricted
  test policy, an ineligible holder can store and serve the same bytes
  but its receipt cannot count. Test unsupported restrictions too.
  Check exposed device IDs, handles and batch order. Even given the
  conversation ID and order, the holder must not recover text, reply
  targets or file keys. Test discovery with only the bundle and a
  referral, then without the handle. Restore 63, 64 and 65 events,
  split an epoch mid-range and race two reader packers. Corrupt offsets, proofs,
  manifests and a single inner signature independently. Reject mismatched
  receipt roots; a valid null root or complete opaque inventory must
  never establish reader coverage.
* **Admission:** start with just the inviter's genesis record ID. Reject
  a different genesis under the same key, missing device co-signatures
  and root-only `netInvite`. Permute concurrent invitations and verify
  identical rosters and stable Safe mode admission references.
* **Authority:** grant and withdraw trust and remove ordinary members
  by one administrator or three trusted accounts together. Reject two,
  repeated accounts, the subject among the three, stale grants, mixed
  statements and attempts to remove the administrator or a trusted member.
* **Succession:** check weekly heartbeats and resets by administrator
  actions, the day-21 warning and day-30 proposal threshold. Test
  cancellation, premature finalization and lost trust during the seven
  days. Finalize once; verify the old administrator stays an ordinary
  member and late old-key activity is visible only for audit. Deliver
  conflicting finalizations in both orders: neither grants authority,
  resolution must cite both and ordinary chat continues.
* **Membership:** reject wrong networks, extra or missing public members
  and channel expulsions. Check access to retained public history on
  admission without rotating keys. Verify
  continued sync after local muting, hiding or greying out.
  Check public and private calendar and watch-party audiences live
  and on restore; exclude nonparticipants from private activity.
  Exercise both private choices and
  expansion of a DM with an offline draft. Permute concurrent network
  and private invitations, conflicting history choices, competing
  rotations, trust grants and network removal.
  Compare pre-cut, concurrent and post-removal invitations **by** and
  **of** the removed account. Partition peers across removal; check
  old-key exposure, queued wraps, blocked sends, cuts, convergence and
  exclusion from every new affected epoch once informed. Check accepted
  prefixes on multiple devices, a missing proof, an omitted stream,
  a competing branch and an unseen earlier post above the cut.
  Reinvite a fresh identity without restoring private rights.
* **Private departure:** leave a DM and a group without approval.
  Reject a forged leave or one replayed from another conversation.
  Check rotation before further sends, including after a partition:
  no later key reaches the departing account via another device, a
  queued wrap or recovery. Earlier keys and other memberships survive.
* **Private proof:** have an outsider verify a selected DM and a private
  group post without decryption keys or unrelated bodies. Reject altered
  text, a substituted account and a wrong-scope membership proof.
* **Capabilities:** pin root and leaf vectors. Reject duplicate or
  unsorted entries, missing definitions, broadened grants, wrong device
  purposes and cross-conversation proofs. Exercise each grant separately;
  upgrading must not grant a newly understood operation by default.
  Test wrong parents, self-authorization, concurrent changes and a lapse
  followed by a regrant. A reader supporting only fixed grants must
  show **Update needed** and withhold events dependent on role changes.
* **Moderation and erasure:** in a public channel, group and DM, let
  two members hide a reply, then have its author edit it. Keep it
  hidden until each member undoes the other's hide. While hidden,
  reveal it locally without emitting an event or changing another
  reader's view. Check attribution, repeated reversals, network removal
  of a hider and reordered restore. Reject wrong targets, forged
  reversals, administrator status alone and attempts to expel
  someone or erase another author's post through roles. Race signed
  author erasure with unhide; erasure wins. Reject cross-body
  prune proofs. Crash during batch replacement with and without a
  reader online; recover every survivor, reject stale reinstallation
  and distinguish an unproved missing body from a verified tombstone.
* **Moderation handoff:** repeat ten hide/unhide cycles per message
  across chunks, leaving independent hides active. Admit a reader from
  the signed window summary without replay. Reject a storage-only
  signer, wrong cut or missing hide proof. Present conflicts in both
  orders; require **unknown** until retained headers prove the false
  claim. After compaction verify order, undo a surviving hide and replay
  stale chunks without resurrecting it.
* **Reactions:** let one user fill the shared budget, then remove
  reactions. Reject another user's new key that would exceed the
  limit. Check that existing keys, duplicate replay, recovery and
  reactions on another message still work.

Require independent cryptographic and protocol review, including shared
machine-readable acceptance and rejection vectors for canonical encoding,
signatures (including two valid wires for one ID), key wraps and signed
control transitions. For every kind test omitted, extra, reordered,
wrong-scope and invalid signatures, including duplicates of known IDs.
Generate histories with independent authors, rotations, network
admissions and removals, private invitations and departures, forks,
conflicting imports and mixed capabilities. Let holders omit whole
streams or tails, truncate, reorder, duplicate, oversize and corrupt
pages. Crash at each durable boundary, replay against a stale registry,
and permute page order. Assert identical verified views for identical
evidence, no display without verified authorship and access, no
resurrection after observed deletion, no recovery sends, no binding
on a failed first commit and no loss of ordinary chat. Check old
binaries against a bound profile.

Run Alice's example on independent peers with both participants offline
during replication. Restore each side, then repeat with a missing epoch,
a lost holder, a withheld tombstone, a compromised device, a peer-vouched
replacement and an explicit resend. Check that the holder can serve a
DM but cannot decrypt it, and that losing all media leaves history intact.

## Founder controls

New founder operations, including General feature upgrades, use one
[signed record](#signed-records) kind, `netControl`, with this fixed
field array:

```
[network, parentsRoot, issuerAccountID, conversation,
 scope, effect, critical, feature, payload, requires, extensions]
```

The sole signer is the pinned founder root. The only issuer is its
genesis account revision. Check the pinned network and verify the
complete ancestry back to the pinned genesis. Commit to the strictly
sorted causal tips under `parents`, using the usual ID paging rules.
`conversation` is a signed 32-byte ID whose interpretation depends on
the scope. Neither a General channel nor a direct genesis parent is
required by the envelope.

The detached JSON action is `{"Control":{…}}` with `conversation`, `scope`,
`effect`, `critical`, `feature` and `payload`. As with the detached issuer
and parent lists, check every field against the signed statement and
verify its ID, even for an unknown feature or a duplicate.

Require a Boolean `critical` and, as an exception to the older `net…`
layouts, `requires = []`. Scope and effect are text, each bounded to
64 UTF-8 bytes. `feature` is a case-sensitive text discriminator of
1–64 UTF-8 bytes. `payload` is an opaque byte string of at most 256 KiB.
Only decode it for a recognized operation. Put all new control-specific
data and extensions inside `payload`; leave `requires` empty even for
critical controls and paged parent sets. Preserve any optional entries
in the signed `extensions` map without granting rights.

The signed record and detached inputs must fit one 4 MiB JSON proof.
Reserve 1 KiB for framing and IDs, 130 bytes per parent and 4 KiB for
escaped text. Charge four bytes per byte of the signed wire and per
byte of the detached payload, in addition to the normal record limits.

### Additive General feature controls

Only `scope = "generalFeature"`, `effect = "add"` may be sent with
`critical = false`. For this noncritical operation require exactly
`[genesisID]` as parents and the authorized General conversation
`H("general", genesisID)` opened by that genesis. This makes retries
independent of admissions and other concurrent upgrades. For the
following names require the deterministic CBOR encoding shown:

| Feature | Exact value encoded inside `payload` |
| --- | --- |
| `generalFiles` | `["#general", ["offer", "fetch", "serve"]]` |
| `generalNotes` | `["#general", ["edit"]]` |
| `generalCalendar` | `["#general", ["create", "edit", "cancel", "rsvp"]]` |
| `generalReactions` | `["#general", ["react"]]` |
| `generalReplies` | `["#general", ["reply"]]` |
| `generalWatch` | `["#general", ["host", "join", "control"]]` |
| `generalFolders` | `["#general", ["list", "fetch", "serve", "stop"]]` |

Reject a different grant for a recognized name as unsupported. For an
unknown name retain and relay the authenticated bytes, include the ID in
the roster tip and reconstruct history frontiers through it, but apply
no permissions. Future features use new names. This scope cannot change
membership, revocations, governance, channel identity or existing rights.

Genesis grants keep their original encoding. Continue to verify
`netEnableGeneralFiles`, `netEnableGeneralNotes` and
`netEnableGeneralCalendar` with their original proof actions, signed
requirements and exact grant in the corresponding extension. Count old
and new statements separately by ID, apply their grants by union and
never translate or re-sign a historical proof.

### Critical founder controls

For a new scope or non-additive effect, set `critical = true` and put
`introduced` in the signed `netControl` extension map. This positive
unsigned 32-bit integer is the first founder-policy level implementing
the rule. It is not the writer's app version or transport generation.
This reader implements level 3. An unfamiliar scope or effect is
critical even if the verified founder omitted the bit. Never grant a
feature from an opaque critical rule, even if its name and payload
match the table. A detached hint, ordinary member signature, failed
verification or unsupported requirement cannot set the restriction.

Level 2 adds network-wide Discord bridge revocation. Require the genesis
ID as `conversation`, scope `discordMirror`, effect `revoke`, `critical =
true`, feature `bridgeKey` and the raw 32-byte Ed25519 public key as
`payload`. Require exactly `introduced: 2` in the signed extensions.
Union the keys from effective founder controls across branches. Refuse
new grants for a revoked key and stop displaying even older imports from
that key. This does not erase sealed history. A founder succession keeps
witnessed revocations; as with other controls, a displaced founder cannot
add restrictions from a branch unseen at succession. The new founder
must issue new grants.

Level 3 records the retired [designated storage](blind-holder.md) experiment.
Require the genesis ID, `historyStorage`, `grant` or `retire`, `critical =
true`, `holderKey`, the raw Ed25519 endpoint key and exactly
`introduced: 3`. Grants lapse on founder rotation or recovery. Unlike
bridge cuts, authentic retirements from **any** founder branch dominate
all grants for that key, even across an unseen succession.
Exclude conflicts with member keys, including the corresponding X25519
recipient. Keep verifying these records and their cuts. Historical grants
do not enable storage, confer membership or change voluntary copying rights.

Include the original proof in relay and storage and its ID in the roster
tip and rollback checks. If the authenticated level exceeds the reader's
level, require an update even after another control cites it as a parent.
Otherwise an unrecognized critical rule indicates a possible bug: ignore
its effect, keep sharing and show the founder's identity and a record ID
prefix to report. A missing or malformed level does not establish that
the reader is old. Reconstruct this decision from the proofs on reopen
and at each historical frontier. An older frontier can verify earlier
history but cannot replace the current set.

### Safe chat during an update

Safe is the fixed plain-text help channel. An update hold stops outgoing
General, private messages, key grants, files, voice and feature changes.
Keep saved history readable, continue exchanging signed controls and
**send, retry, advertise, serve and receive Safe text**. Show “Update
Lalia to keep sending in other chats. Safe mode is available.” Keep
drafts in their original chats. Never move text into Safe automatically.
An update hold is not a storage failure, a removal or lost authority.
Those still prevent signing. Apply normal retention and witnessed cuts.

Freeze the audience rules as well as the packets. Audit of the existing
required controls:

* Genesis, invitations, pairing (including post-rotation pairing) and
  sign-in certify members or devices. Sign-in also affects key conflicts
  and subsequent admissions. **Keep their verification in the base
  reader**, even in builds without the corresponding setup feature.
  Ignoring a new device is unsafe: a later cut can depend on it.
* Trust, withdrawal, removal, device cuts, witnessed positions and
  names, root succession, recovery, reset, code replacement and account
  freezes can affect those paths or their issuers. Keep the complete
  authority, dispute and rekey checks. An unverifiable account is not
  an authorized Safe endpoint.
* General grants, Discord bridge retirement and holder designation or
  retirement confer no Safe rights. Keep holder reservations when
  verifying sign-in. No future feature may narrow Safe access by a rule
  older readers cannot apply. Express changes through the frozen controls.

For a future required action with no audience effect, authenticate its
signed envelope under the founder authority in its parent view, including
the network, parent commitment, issuer and record ID. Preserve original
wire bytes, ID and ancestry for relay and replay, and pause other sending.
Never treat malformed known actions, unsigned JSON, unknown issuers or
missing parents as authenticated extensions. Use the existing signed
`netControl` envelope, with a later `introduced` level and `critical`
set. Put new data in its payload, not in a new JSON action variant or
outer `requires` field. Keep per-account actions in `netAccount`; a
member cannot impose a network-wide hold. A reader predating this
contract can fail earlier.

Keep receiving. Request offered posts, seek missing ones, and verify,
save, display and acknowledge incoming posts as usual, including those
already in flight. Use known membership and the exact signed audience
when checking epoch evidence. Recognizing an incoming grant is distinct
from permission to issue a new one. A peer reporting a rejected post
can trigger a warning, never a moderation action. Do not display arbitrary
remote error text. After an update, exchange retained posts only if the
new rules permit them; never automatically submit an unfinished draft.
