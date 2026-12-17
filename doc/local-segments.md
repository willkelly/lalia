# Bounded local history

**Retired storage experiment.** Use [encrypted SQLite](storage-sqlite.md).
The page tree, segment writer and per-leaf key rotation were removed.
The remaining design records the original measurements, reducer rules,
search, erasure and managed backup requirements. The
[synthetic comparison](storage.md#million-row-comparison) measured full
replay against a disposable, read-only checkpoint. Keep the legacy head
authoritative until preservation, crash, erasure and downgrade checks
pass. Lazy history also requires the [search gate](#scrollback-and-search).
Blind file and courier storage are separate work; assess remote range retrieval
only after local integration. No cloud service is required.
See also [UI states](conversation-states.md#local-history-storage).

## Two costs to measure separately

* **Restart.** [`Log`](../backend/src/network_log.rs) checks the whole
  committed prefix. `History::replay` collects extensions in memory.
  `Chat::replay` reopens the sealed posts; `Messages::open` checks each
  private frame. `Mirror` holds every bridge body even to show 100 rows.
  `History::compact` rewrites the journal; it is not a state checkpoint.
  Measure first usable frame, first verified window, peak and steady
  resident memory in the peer and Flutter, scroll and full-miss search.
* **Cold recovery.** The holder client gets inventory changes in pages
  of 128, then `Pass::drive` drains missing deposits grouped by manifest
  and digest. It doesn't prioritize the viewport. Returning readers
  reuse their pins and skip matching downloads but rescan local records
  and refresh receipts. The synthetic fixture already averages about
  7.4 kB per independently authenticated, addressable 64-row page.
  Measure request count, bytes, first verified window and time to
  exhaustive coverage before changing the transport.

Start with the **member's network profile**. The paired simulator's
`store.rs` JSON snapshot plus journal is out of scope. Preserve the
independent inventory logs, command journal, spools, settings, credentials
and media stores. Do not replace them with a cross-store transaction.
Gate any general paged-tree rewrite of `History`, `Chat`, `Messages`
and `Mirror`, background scrub or operator changes on the results.
No SQLite, extra service or dependency.

### Measurement prototype

Only use newly generated private test directories. Build the checkpoint
from the verified single-source bridge projection of a frozen prefix.
Store its metadata, ordering and authenticated page locators. Keep the
original evidence. Leave a known, nonempty, bounded suffix and apply it
on each open. Verify the prefix binding, scope, controls and tail before
returning the directory. Resolve bodies by range, including after
eviction. Compare the same rows, attribution, flags, cursors and counts
to full replay. Reject a different source, changed authority, unsupported
mutation or stale head rather than timing an empty or stale projection.
Report preparation time, extra bytes and exactly which work remains
linear or is omitted. A read-only result measures browsing, not time
to safely resume signing or network service.

## Production proposal: local cuts

Assign a monotonic local ordinal to each append, independent of message
timestamps, display order or writer sequences. Close a nonempty tail
before exceeding **16,384 units or 16 MiB** of original framed input,
or after **seven days** from the first append (check on open, append
and orderly close). Count bridge observations including revisions and
at least one unit for every record, even a control or empty page. Use
monotonic elapsed time in process and the saved wall instant over
restart; clock rollback cannot defeat the two hard bounds. No idle
timer. These thresholds are initial measurement parameters.

Never split a journal frame (currently ≤65,536 payload bytes). A batch
crossing limits stages as many segments as necessary and publishes one
head. No acknowledged intermediate prefix or oversized recovery tail.
Bound staging buffers and refuse further writes if a required cut fails.
Freeze only after the projection has applied the entire committed cut.

### Authentication and layout

Use the [restricted deterministic CBOR](../backend/core/src/signed/cbor.rs)
vocabulary: one value, shortest integers, definite lengths, text map
keys in encoded order, no duplicates, floats or trailing data. Signed
milliseconds use eight big-endian two's-complement bytes. Preserve full
edit precision. Split at 1 MiB per value, depth 16 or 256 children;
do not lift decoder limits.

Use the profile's [`network.device`](../backend/src/bin/lalia-peer/network/profile.rs)
Ed25519 secret and the expected device public key, not a key asserted
by the checkpoint. Scope is `[genesis, devicePublicKey, localEndpoint,
"member"]`. Derive a local Ed25519 seed with BLAKE3 `derive_key` using
context `lalia local history signing` and the canonical pair of device
secret bytes and scope. Sign `H(kind, descriptor)` where
`H(k,v) = BLAKE3(CBOR(["lalia/local", k, v]))`. A signed object ID is
`H(kind + "/signed", [descriptor, signature])`. This attests to local
verification only, never author identity, a delivery or a storage receipt.
Missing or replaced `network.device` fences this store. Restore the
correct key or independently verify a new profile from original evidence.
Never silently reset a pin, reuse another device's checkpoint or
promise recovery from a replacement key.

| Object in `network.local/` | Committed contents |
| --- | --- |
| `head` | Signed scope, generation, last signed segment ID or null, checkpoint root, tail ID and first ordinal, committed length, record and unit counts, opening instant, rolling digest, control proof, private tip, key-table generation and pending cleanup root. |
| `segments/<id>` | One signed descriptor: scope, previous signed segment ID, contiguous ordinal interval, append instants, counts, uncompressed size, codec `zstd`, level `3`, evidence directory, time/sequence index, control proof and **full logical end-state root**. Genesis has null predecessor. |
| `pages/<digest>` | Independently sealed blocks. Parent binds kind, stored and decoded lengths, digest over exact stored bytes and key range. Leaves locate ordinals and decoded offsets. No padding requirement or external blob reference. |
| `tails/<id>` | Sequential frames binding scope, random tail ID, ordinal, preceding digest and length. Seed with cut ID and first ordinal. Only the signed head commits a prefix. |

The closed descriptor
is `[scope, previousOrNull, first, endExclusive, units, framedBytes,
openedMs, closedMs, "zstd", 3, evidenceDirectory, orderIndex,
controlProof, logicalState, requires, extensions]`. The three roots
are wrapped index links. The evidence directory commits to the ordered
leaf commitments below. Sign with kind `segment`; store the pair
`[descriptor, signature]` addressed with kind `segment/signed`. Check
the expected ID and end ordinal from the signed head or next descriptor.
Only ordinal zero has a null predecessor. Clock rollback can make
`closedMs` earlier than `openedMs`; never derive order from those fields.

The head signs `[scope, generation, segmentOrNull, checkpoint, tail,
controlProof, privateTip, keyGeneration, keyDirectory, cleanupOrNull,
requires, extensions]` with kind `head`. Checkpoint and key directory
are wrapped index links, as is the optional cleanup job. The checkpoint
is the selected descriptor's exact logical end-state link, or the
initial state before ordinal zero. The key directory also roots the
current replacement map; neither it nor pending cleanup is rolled
back to the checkpoint when replaying a tail. Generation zero is empty.
Any publication, including cleanup progress, increments the generation.
Increment the key generation exactly once when the key directory link
changes. A cleanup-only publication cannot alter the selected input
prefix, its control proof or its private tip.

Tail is `[tailID, first, records, units, framedBytes, openedMsOrNull,
storedBytes, digest, "raw"]`. An empty tail has zero counts, no opening
time and the seed `H("tail", [scope, segmentOrNull, tailID, first])`.
Each record stores a four-byte big-endian raw length, 60-byte wrapped
key and sealed raw bytes (nonce, ciphertext, tag). Bind
`[scope, tailID, ordinal, priorDigest, "raw", rawLength]` under distinct
`lalia/local/tail` and `lalia/local/tail-wrap` AEAD domains. Advance
with `H("tail/next", [priorDigest, wrappedKey, sealedBytes])`.
Only store non-content evidence or links to separately sealed evidence.
Allow at most 512 bytes over each original payload for a bounded link
or envelope. Recount original units and framed sizes from verified
evidence, independently of stored length. Replay into a private candidate
and release it only on exact committed length, count and digest agreement.
Ignore surplus bytes; never use them to repair a short committed prefix.
Before resuming writes, truncate any surplus to the verified length
and sync the truncation. Seek to that exact boundary for the next append.

`network.head` stays the legacy log's file. Never write new CBOR there.
The local-only top-level `"local_history":"segments"` in `network.json`
is a permanent refusal barrier. Historical readers reject unknown profile
fields before opening or salvaging the journal. Preserve the field on
every directory rewrite; it is not a membership control. A new filename
alone cannot prevent an old writer starting a divergent journal.

| Profile under exclusive lock | Open or interrupted publication |
| --- | --- |
| No barrier and no `network.local` entry | Legacy rules. Never infer a change from a disposable trial index. |
| No barrier but any `network.local` entry, even a broken link | Fence. Never start a legacy writer, salvage or initialize an empty replacement. |
| Barrier durable, local head absent or invalid | Fence; preserve all evidence, including a leftover legacy journal. Never clear the barrier to recover. |
| Barrier and valid local head | Only a supporting reader may proceed, after the verification and independent barriers below. |

For a fresh segmented profile publish and directory-sync the barrier
before creating `network.local`, then durably install its empty head
before permitting any writes. No private migration required. Before
enabling that path, exercise historical binaries on profiles they can
actually read, including a repairable damaged record and a profile with
neither legacy journal nor head. Require rejection without changing any
files, including on setup and explicit initialization.

Before production setup, distinguish a lost head from a setup that
never enabled writes. Absence of a head or journal is **not** proof
that a profile was unused. Publish a signed pending-setup witness under
the lock, binding the scope, a fresh nonce and the exact marked profile
digest. Sync it before publishing the marker. After verifying the
generation-zero head and its empty roots, remove the witness and sync
its directory before enabling any writes. A restart that sees no
witness must also sync that directory before writing. Do not infer
freshness from a stale witness alongside a later head, nonempty tail,
signed segment, used stream, independent tip, inventory or legacy log.

| Production setup observation | Action |
| --- | --- |
| Authenticated pending setup, matching marker, head never installed and only unused setup artifacts | Show “Setup was interrupted”. Keep all evidence. |
| Pending setup with a complete verified empty head and unused credentials | Finish the durability barrier before returning a writer. |
| Missing head without matching witness, conflicting evidence, bad signature or damaged head | Fence as damaged history; never offer automatic initialization. |
| User explicitly confirms “Start over” for interrupted setup | Under exclusive ownership move the entire profile, including the identity, to a fresh private sibling without replacement. Sync the parent before starting separate provisioning. Show the saved location and explain that it holds a device identity. Leave removal to the user. On failure preserve both locations and stop. |

See the [SQLite downgrade gate](storage-sqlite.md#release-gates-and-removal).
The guard against an orphan `network.local`
entry helps new binaries only: an old binary given a **restored unmarked**
profile or no profile cannot know about the new store. Never restore a
legacy profile over a segmented one. A fresh segmented profile has no
legacy fork point: any `network.head`, `network.journal` or
`network.journal-b` beside it fences opening with “Conflicting local
histories”. Preserve both stores; never merge or pick by modification
time. If migration is added later, allow only an exact authenticated
legacy prefix pinned at the fork. A newer or divergent legacy head
must also fence opening.

Each object declares `requires` and has an optional `extensions` map.
For example, preserve `{"extensions":{"accent":h'0102'},"requires":[]}`
exactly through repair and compaction. With `requires:["accent"]` an
unaware implementation stops before use. Unknown codecs, reducer
semantics, unclassified fields or optional bytes that cannot be retained
fail loudly. Add readers before writers. Preserve original opaque wires.

Write independent zstd-3 frames, targeting 64 KiB raw evidence blocks,
hard maximum 256 KiB including framing. Close a block before splitting
a record. Keep network seals byte-exact even where recompression adds
overhead. Verify bounds and digest, then AEAD, then one regular frame,
window and exact decoded length. Reject dictionaries, skippable frames,
concatenation and trailing bytes. Reuse [bounded decoding](../backend/src/network_archive/packed.rs)
without the automatic raw fallback. Target 16 KiB index nodes, maximum
64 KiB and tree height 32. Check order, offsets, arithmetic, fanout,
cycles and range overlap before descent. An ordinal maps to a block and
decoded range; a bridge row maps to the whole carrier and row number.

Seal indexes, state, tail frames and evidence with ChaCha20-Poly1305,
fresh random 96-bit nonces and independent random 256-bit block keys.
Authenticate scope, object ID, kind, codec and raw length as associated
data. Distinguish tail frames from pages. Wrap non-content keys under
a device-derived key (same scope derivation as signing, with context
`lalia local state wrap`). This protects indexes, authority, pins,
stream floors and surviving evidence independently of body availability.
Only bodies, edits, previews and other recoverable content need the
[erasable key table](#erasure). No plaintext excerpts in state pages.
Keep keys, names, excerpts and search terms out of filenames,
headers and diagnostics. Lengths and append cadence remain observable.

The immutable page primitive uses
`[randomPageID, kind, "zstd", 3, rawLength, storedLength, digest,
requires, extensions]` in a verified parent. `kind` is `index` or
`evidence`. The random 32-byte ID names the key independently of the
ciphertext digest. Associated data is deterministic CBOR
`["lalia/local/page", scope, randomPageID, kind, "zstd", 3, rawLength]`.
The file is nonce, ciphertext and tag; its name is lowercase hex BLAKE3
of those exact bytes. Both stored and decoded sizes must fit the kind's
limit. Leave framing and compression headroom when packing. Page
installation syncs a new file and its directory without replacing any
existing file. This does not publish a root. A state link is
`[reference, wrappedPageKey]` inside the authenticated parent. Wrap only
the outer page key under `lalia local state wrap` with a fresh nonce and
the same AEAD, binding `["lalia/local/state-wrap", scope, reference]`
including optional extensions. The reference alone cannot open a page.
Never put a detachable leaf key or its plaintext in device-recoverable
state. Stage under `pages/.staging/` and sync both directories after
publication. On open under the exclusive lock, sweep only owned scratch
files in that directory and sync removals. Never list all pages on
startup. Leave digest-named pages alone until reconciliation has established
reachability, including cleanup and repair obligations.

The signed head authenticates the latest state directly. A checkpoint
references immutable earlier data by authenticated roots, not a chain
of deltas or a full copy of all previous pages. Index prior segments
only; the current descriptor addresses its blocks without a hash cycle.
Verify the path and block before each use. Cold damage may first surface
on access or an explicit full audit. An audit checks predecessor links,
adjacent ordinals and original evidence. A coherent rollback of the
entire profile, keys and pins cannot be detected from that copy alone.

### Ordered local state indexes

Use immutable ordered trees with a distinct purpose string per key
schema. The empty tree is null. A nonempty root or child is
`[low, high, count, height, indexLink]`. Bounds are inclusive, nonempty
byte strings of at most 1 KiB in unsigned lexicographic order. Use fixed-width big-endian
integers for numeric fields, with the sign bit flipped for signed order.
Each schema must specify the complete tie-breaker; never use timestamps
alone. Count logical entries, not bytes. Height one denotes a leaf.

Each wrapped node is `[purpose, height, rows, requires, extensions]`.
Leaf rows are `[key, value]`; branch rows are child descriptors. Require
1–128 leaf rows or 1–16 children, strictly increasing leaf keys, separated child ranges, exact
parent extrema, checked sums and a height decrement of one at every
descent. Reject repeated links along a path and bound height at 32.
Check a node against its parent **before** returning results or routing
to a child. An unavailable referenced page is an error, not a missing
key. A full audit descends all branches and verifies leaf values against
the source evidence. A signed root authenticates a choice, not its
semantic completeness.

Freeze a sorted stream of changes against the last authenticated root.
Copy affected paths and any sibling needed for balancing, reusing other
descriptors. Pack leaf rows by encoded length, targeting 16 KiB; split
before reaching the fanout, CBOR or page limits. Store large values behind independently
bounded links. Never keep a detachable key or body inside an index.
Optional ordered-node and corresponding page-reference extensions
describe that node's rows. Preserve them exactly on a surviving node;
they expire with its last row. Skip balancing across such a node rather
than merging or redistributing its rows. On split, copy both extension
maps unchanged to every resulting node. Writers must use a required
feature for semantics that cannot tolerate this. Put anything that must
outlive its rows on the enclosing state root or head, or declare a
required feature. Stage new pages through the freeze builder, publish
only the final roots. Readers pin one immutable root per traversal; a resumed
range uses the complete last emitted key exclusively, in either direction.

Limit one coalesced edit to 16,384 changes and 16 MiB of key bytes
plus encoded values. Split larger deltas before publication, keeping
the entire transaction under one head. Drop empty nodes and collapse
single-child roots where extensions permit. Split ordinary branches into
groups of 8–16 children. Merge or redistribute a short branch with an
adjacent sibling, carrying single-survivor chains upward until a sibling
or the root is reached. With at least two children at a branch root,
height `h ≥ 2` needs at least `2 × 8^(h−2)` entries, even with one row
per leaf. A u64 count therefore cannot reach the hard height cap of 32.
Opaque nodes can leave sparse paths; the hard cap applies to them too.

Reserve space for both bounds at maximum length, even for short keys.
Limit purpose to 1 KiB, encoded node extensions to 8 KiB, encoded page
reference extensions to 512 bytes and decoded nodes to 56 KiB. A leaf
packs up to 16 KiB of encoded rows or a single row of up to 40 KiB. Each
child descriptor then needs at most 2 KiB of keys plus 512 bytes of
extensions and less than 256 bytes of framing and link fields. Sixteen
fit with the node header and extensions, leaving compression and seal
headroom under 64 KiB. Deletion cannot force a split by exposing longer
extrema, even next to a node that cannot be merged.

### Logical state at a cut

Reduce the exact admitted prefix with the same transition as full
replay. Keep roots for growing sets and scalar frontiers:

* Exact signed controls in journal order, directory dependencies,
  roster frontier, certified revisions, removals, cuts, suspensions,
  withdrawals, forks, pending dependencies, witnesses and expiry queues.
* Stream non-reuse floors, predecessors, gaps, per-device sequence and
  event lookup, grants, epoch commitments and use ranges, original
  signed packets, feed positions, receipts, outboxes and replay suppression.
* Channels, members, note heads, pins, display points, unread and
  mention counts, replies, file references and the overlay below.
  Preserve bridge scope, ordered aggregate and channel indexes, title
  winners, dispute flags and full-precision comparison fields.
* Private tip and predecessor, exact encrypted tag-12 frames, blocks,
  unread and blocked custody charges, durable accepted IDs, delivery
  paths, pending mirrors, exposures, incomplete plans, exact retry
  parcels and withdrawals. Uncertain custody never becomes a free slot.

Never checkpoint volatile consent, link state, pressure clocks, credit
or a fresh “Stored” claim. Recheck authority, expiry, settings and
negative evidence before use. A later control can invalidate a source:
invalidate that view first and rebuild from the signed evidence if
necessary. No saved projection authorizes release. Page background work;
do not enumerate all bodies, outboxes or expiry entries at startup.
Bounded history replay does not bound validation of a new directory.

### Backend publication and recovery

One writer under the exclusive profile lock. Writing prepares data;
Staged has synced, named candidate files; Publishing switches the head;
Published has a durable head but may owe cleanup. Fenced means no
writes, sends, ACKs or signing in the affected scope.

| From | Event | To | Action |
| --- | --- | --- | --- |
| Closed or Fenced | Open or explicit verified reopen succeeds | Live | Verify scope, head, last descriptor, state root and pins. Replay exactly the committed tail, reconcile independent heads and finish mandatory cleanup. |
| Closed or Fenced | Missing key, unsupported requirement or damaged evidence | Fenced | Preserve files. Never initialize over a store, shorten it, or drop a pin. |
| Live | Append or duplicate | Writing | Check authority and reserve space. Sync append, or confirm duplicate evidence. Retain the caller's operation until its durability barrier or explicit failure. |
| Live | Cut due | Writing | Freeze the committed generation. Reserve space and construct complete new pages, descriptor and next tail in same-filesystem staging. |
| Live | Crash | Closed | Open only the committed head. |
| Writing | Tail-only append synced or durable duplicate verified | Publishing | Check the new prefix and current pins. Sync the signed temporary head and rename over `network.local/head`. |
| Writing | Cut or cross-cut batch complete | Staged | Sync each new file, rename to final name and sync each containing directory. |
| Staged | Candidate matches frozen prefix, current generation, pins and overlays | Publishing | Sync a temporary signed head and rename over `network.local/head`. |
| Staged | Verification fails | Fenced | Preserve committed state and report failure. Never promote staging. |
| Writing, Staged, Publishing or Published | Another append | Same | Backpressure; never ACK a second in-memory tail. |
| Writing or Staged (cut only) | Verified erasure arrives | Live | Invalidate in-flight reads, discard unpublished cut and prioritize durable suppression before retrying the cut. |
| Writing or Staged (append), Publishing or Published | Verified erasure arrives | Same | Gate affected reads immediately. Finish the serialized transaction, then persist suppression before release or erasure ACK. Never discard an append, including a batch staging a cut. |
| Publishing | Head directory sync succeeds | Published | Finish independent barriers before any ACK, including a duplicate. |
| Published | Cleanup complete | Live | Remove unreachable data after read leases drain and sync removals. |
| Any writer state | Append, publication or sync error, including disk full | Fenced | Stop ACKs. Reopen to resolve ambiguous publication. Never evict to make space. |
| Writing or Staged | Crash | Closed | Old head selects the old checkpoint and entire committed tail. Ignore staging and surplus bytes. |
| Publishing | Crash at rename or directory sync | Closed | Either coherent head can survive; both include all previously acknowledged writes. |
| Published | Crash | Closed | Resume cleanup from the durable head. Never roll back to a leftover journal. |
| Live | Invalid page on access | Fenced | Invalidate affected rows. If only derived state failed, reconstruct through the same pinned tip from verified earlier state and all intervening evidence before reopening. |

Durably install the empty head before first use. Preserve directory
before control pin, `network.stream` and `network.general.stream`
non-reuse barriers. `network.direct-head` follows the shared commit:
at most one fully verified private frame may be ahead. Reconcile before
a cut. Unknown blocks fence DMs and voice. Check the original durable
acceptance on duplicates. Inventory readers retain their own pins,
targets, retirement witnesses and conflict evidence. Persist a target
before fetch; advance only on complete verified pages.

After an uncertain rename, a process restart can see the new head
**before** the directory entry is durable. Sync `network.local` again
on open under the lock before treating that selection as permission to
truncate a tail, abandon a reservation or destroy an obsolete key.
Keep signed temporary heads in the existing owned staging directory.
Sync the destination and staging directories after rename. Failure of
either sync consumes the writer and requires a verified reopen.

For a cross-cut append, start from the verified in-memory tail. Freeze
the reducer before admitting the overflowing record. Confirm that its
new descriptor covers exactly that span, names the selected predecessor
and binds the newly installed evidence, order and logical state roots.
Read each signed descriptor back by ID. Starting at the candidate head,
walk the new chain to exactly the old segment ID and first tail ordinal.
The earliest new cut must include the entire old committed tail. A
signature on a shorter branch is not proof of continuity. Publish once,
after syncing the final tail and directories. If any stage fails, discard
the in-memory reducer and reopen the old or newly selected generation.

### Replay barriers

Apply each whole record and its control and private-tip effects immediately
to the private candidate. Settle dependent projections through the exact
exclusive ordinal using the locked read view, without durable page writes:

| Boundary | Before releasing the candidate |
| --- | --- |
| Open | Verify the complete selected tail, its digest, charges, controls and private tip. Settle once before reconciling the independent anchor or sweeping claims. |
| Size, count or age cut | Settle the closing span before giving the reducer a freeze builder. Keep the overflowing input out of both the closing decisions and their evidence. |
| End of append | Settle the remaining changed tail after sync and before signing the successor. An age cut already settled its inputs. No-op appends require no new decisions. |
| Error | Reject changes to controls or private tip during settlement. On any failure discard the writer and all dependent reads, preserve the selected head and withhold acknowledgment. Preserve recoverable errors such as insufficient temporary space. |

An already settled prefix can be frozen without replaying decisions.
After a barrier the next input starts a fresh pending transition. A
later failed barrier in a batch must not make even a fully staged earlier
cut visible.

Treat a shared commit and independent confirmation as separate states.
On open, reconcile the reconstructed private tip to its independent
anchor before admitting an append or age cut. Before the first private
write, durably anchor its predecessor (including the empty tip). One
batch may advance the private tip at most once, with no cut after that
advance: a private frame ahead of its anchor must be in the active tail.
Reconcile the published tip before returning the writer, including on
duplicate confirmation. An error after the shared switch requires reopen;
it cannot turn a durable shared write into an acknowledged private write.

### Interrupted cut cleanup

Use one small signed scratch manifest per cut in `pages/.staging/`.
Before installing the new segment and empty tail, check that both names
are unused and durably reserve them. Bind the scope, random batch ID,
exact old signed head ID, old active tail ID, new segment ID, new tail ID
and optional successor head ID. Before publishing the batch head, seal
each reservation with its exact signed successor ID. A crash midway
through sealing leaves the original head selected. No manifest authorizes
publication or repair.

After verified selection, directory sync, anchor reconciliation and
reader drainage, use only the scratch directory. If the exact old head
is selected, remove the reserved segment and tail. If the exact successor
is selected, retain the segment and remove the superseded and intermediate
tails. Never remove the active tail or selected segment, follow links,
enumerate cold pages or guess from timestamps. Sync removals before
unlinking the manifest, then sync staging. Repetition is safe. Fence on
invalid authentication. If ownership or selection is ambiguous, retain
the files and report a count-free local storage diagnostic. This sweep
does not infer page ownership from links: a new cut can share old roots.

During freeze, restrict the reducer to a page builder. Each fresh
ciphertext digest gets an independent signed staging claim **before**
installation, bound to the exact original head, batch and scope. This
includes intermediate nodes and a freeze that fails before producing a
descriptor. Never claim a preexisting name. With the original head
selected, unlink only the exact newly installed ciphertext after checking
its digest and sync pages before retiring the claim. With another head
selected, release scratch claims without deleting any page: they are
not proof of non-reachability in that generation. This protocol covers
interrupted freeze, not reclamation of shared historical roots.

Apply the same page claims to cleanup transactions. Check the selected
head under the lock **before** handing a builder to the transaction.
Stage job steps, replacement tables, reverse-index paths, key directory
and progress through that builder. Only return a preparation capability
after the reservation head is published and scratch is reconciled. Read
the selected job link directly from the builder's head before provider
creation or retirement. Refuse a different job or stale progress. Any
error consumes this writer; the next verified open sweeps abandoned
pages before resuming the durable job. Keep original evidence and live
keys independent of scratch cleanup.

### Private tail spill

Tail replay has the locked state but no publication capability. A
single frame can change arbitrarily many cold decisions. Spilling via
the durable freeze builder here would create new permanent objects on
every open, before even the tail digest and private anchor agree.

| Transition | Required behavior |
| --- | --- |
| Overlay reaches its edit bound | Path-copy into a private anonymous temporary file in local staging. Use one file per spilling tree, append whole encrypted nodes, and keep only a root, bounded edits and paths in memory. Never put detachable text or keys in an index. |
| Read or edit a private root | Use the ordinary ordered-index checks. A private branch may reference durable children and earlier private children in its own file. Bind scope, offset and page reference to the ephemeral key wrap. Recheck ciphertext digest, seal and decoded bounds. No search or fallback on damage. |
| Open durable root or branch | Refuse private child descriptors. A private address requires both the live file capability and its ephemeral wrap key. It cannot be recovered from a profile or used in a durable tree. |
| Freeze | Complete pending edits. Promote only reachable private nodes, children before parents, through the selected builder and normal signed page claims. Reuse untouched durable links. Preserve node and reference extensions. Refuse to export a root until promotion succeeds. |
| Error, interruption or close | Discard the private candidate. Last release closes the anonymous file and wipes its wrap key. No staging manifest, mutable checkpoint, private acknowledgment or cleanup authority comes from this file. A subsequent open derives all edits again from the selected tail. |

The file bounds memory, not total work or temporary disk space. Discard
work queues immediately after each transition. Drop remaining private
trees on a successful freeze. Propagate storage errors before advancing
the head. Test arbitrary spill and freeze boundaries against full replay,
including removals, mixed private and durable paths, damaged or missing
scratch, and reopen with no surviving temporary file.

## Resident windows and off-screen mutations

The checkpoint is logically complete; the **startup snapshot is partial**.
Restore metadata roots and scalar totals, not all message bodies. Every
chat has a latest cursor; materialize only visible chats. Per chat load
at most **100 rows or 1 MiB decoded**, whichever comes first, within
the response limit. That matches Discord navigation and covers several
screens. A time minimum cannot bound a burst or an import. Resume by
stable cursor. Evict inactive chats in least-recently-used order, then
least recently used off-screen windows. Drop a closed pane's bodies
immediately; under pressure shorten the next response rather than
exceed a budget. Flutter retains cursors and gaps, at most one such
window per pane and 8 MiB decoded history in total, including excerpts
and search hits. Preserve the visible anchor when replacing windows.
For a visible directory entry with an unopened chat, resolve its latest
visible locator through the same overlay on demand. Charge the preview
to the row budget and omit it until verified; never persist a second body.

Budget the peer **16 MiB per profile** for decoded history: 8 MiB for
visible and nearby rows, 4 MiB for metadata and index nodes, 4 MiB for
in-flight reads and search, one search block pinned at a time. Charge
actual decoded allocations before admission. Pin the visible portion;
page even large metadata collections. Release old leases before admitting
more. Clear sensitive buffers on eviction, access loss or profile change.
These are cache limits, not process RSS predictions.

Use a durable paged map from `(chat, original ID)` to winning revision
locator, hide, delete and absorbing erasure flags, dispute markers,
reaction aggregates and actor-decision roots. Bridge identity is
`(guild, channel, message ID)`; observations point to `(carrier ordinal,
row)` so later edits still target the same message. Keep reverse revision
lookup and pending facts for not-yet-seen targets. Apply verified edits,
hides, deletes and reactions immediately even on an evicted target.
Apply pending facts **before** first visibility. Recompute with the
normal conflict rules and atomically update ordering and aggregates.

### Bridge reduction at a cut

Use the same `Message::project` and conflict transition as `Mirror`.
An input is the exact packed payload, ordinal and event ID from a
verified General carrier. First check the enclosing event, current
signing slot and roster. Bound decompression, verify the separate
scoped grant and page signature and parse **all** rows before changing
the projection. Count the original frame bytes and all verified rows,
including duplicates, even when none wins. A title or empty observation
costs one unit. Recount independently of display: a valid signed page
still costs its full row count after a grant withdrawal or when its
scope proof fails. Malformed or unsigned claims cost one unit. Rejected
payloads keep their original evidence and warning; they cannot introduce
rows. Checkpoint the roster tip and the admitted set with the roots.
A changed tip or withdrawn
position invalidates the projection before reuse. Rebuild against
the newly authorized carrier set, never infer continued access from
an old projection.

| Ordered index | Key and contents |
| --- | --- |
| `discordRows` | Three big-endian u64s `(message, guild, channel)`. Store winning origin (optional exact edit seconds and nanoseconds, optional numeric author ID, signed creation milliseconds and sanitized optional name), identity and text dispute flags, and winning locator or null for absorbing deletion. No message or attachment text. A second key under the eight-byte message prefix marks a collision in **every** source. |
| `discordOrder` | `(guild, channel, message)`, same encoding, null value. Resolve back through `discordRows`. Insert only for the first observation, keep deleted positions. |
| `discordSources` | `(guild, channel)` with checked unique position count and optional winning `(observedMs, name)`. Preserve empty sources and break title ties by exact name. |
| `discordRevisions` | `(guild, channel, message, ordinal, row)` in numeric order. Include losing and duplicate observations. Bind each locator to its exact General event and BLAKE3 of the packed payload. Preserve the carrier-to-observations direction in the evidence index. |

Stage a bounded overlay against immutable roots. Earlier rows in the
same tail participate in later comparisons. Apply author conflicts
even for older edits. On equal edit time compare exact text for the
dispute and use the full origin, content and attachment order for the
winner. Resolve a cold prior body only when required for a tie. A newer
edit clears text disputes. A delete clears the locator and text dispute
without needing either body; later observations can update attribution
but cannot restore a body. Fail a required read rather than guessing a
winner. Freeze all changed roots together; drop the private candidate
on failure. Compare arbitrary partitions and reopenings with full replay,
including deletes before first sight, tie precision, empty channels,
cross-source collisions and lost or substituted carrier bytes.

On a cold read verify current admission, the locator against the revision
index, exact payload digest, scoped grant, page signature, row number,
message key and winning origin. Recheck the current overlay before
publication. A suppressed position must never request a carrier just
to recover its text. The local locator does not make a multi-row
signature detachable; the [source erasure gate](#erasure) still applies.

#### General evidence and bridge admission

Keep three decisions separate. Inspecting a stored General packet
authenticates historical authorship. Selecting a signing position
establishes current General admission. Only the scoped bridge verifier
can turn its payload into observations.

| Input or change | Transition |
| --- | --- |
| Stored General post, including a duplicate | Parse the exact tag, receipt time, outer ID and archive framing. Open the local wrapper, verify the author's signed header under the historical certificate and check the complete committed body. Match the outer ID and any deposit signature and device. Reject damage before using even a cached event. Recount the offered payload, not the copy already installed. |
| Verified post | Keep its signed header and ordinal with the evidence. Account for each frame separately. Use the first verified body ordinal for the logical event. A later archive upgrade may change the forwarding evidence, never its original receipt, bridge position or count. A detached deposit alone grants neither permission to forward nor display authority. |
| Full replay or audit | Recheck General against the complete roster. Select only verified `Event` signing slots of type `DiscordMirror` permitted for that exact grant, event and sequence. Resolve each to its unique original ordinal, rejecting missing or reused ordinals. Fold `(ordinal, event)` in increasing **local** order, including rejected inner claims. Never use channel order as append order. |
| New admission after the last selected ordinal | Extend the independent General coverage and the bridge projection together. A duplicate frame costs units but adds no second position. |
| Older position becomes admissible, a position is withdrawn, or the roster changes | Invalidate the selection before another read. Rebuild in ordinal order. In particular a late predecessor can invalidate an earlier signed position without any change in controls or total count. |
| Resolve a locator | Require the exact selected pair, authenticate that ordinal's complete stored post again, then verify the bridge claim. Fail on missing, substituted, non-carrier or damaged evidence. Use one immutable selection through a synchronous read and recheck its generation before publication. |

An audit may derive the selection from full replay. Do not run that
scan per row or on ordinary checkpoint open. The normal reader needs a
separately authenticated General admission root at the same cut plus
verified tail changes. A bridge root cannot certify its own coverage.

Store `[rosterTip, lastOrdinalOrNull, digest, byOrdinal, byEvent,
requires, extensions]` under the **General** state root. `generalCarrier`
maps the eight-byte big-endian original ordinal to the 32-byte event ID;
`generalCarrierOrdinal` maps the event ID back to the unsigned ordinal.
Require equal counts, a matching greatest pair and zero digest for an
empty selection. Start the digest at 32 zero bytes. For each selected
pair use BLAKE3 derive-key context `lalia local discord admission` with
the previous digest, eight-byte ordinal and event ID as input. Derive
this independently from General signing slots, never from inner claims.
Verify both paths before reading a body. A missing or mismatched path
is damage, not a reason to try an earlier revision.

On full rebuild, stage these maps in bounded chunks as well as the
bridge indexes. Keep only the complete roots. On incremental replay
only a verified General transition proving a pure extension may add
new pairs. Check both keys for absence, reject repeated events, update
both roots and extend the digest. A duplicate input is charged by the
outer reducer and does not enter that transition. Reject a mismatched
roster or incomplete selection even if the requested row is untouched.
Keep the selection immutable through the read. Ordinary open verifies
root structure and the last pair; the full audit independently compares
all pairs and the digest against replay.

Link the signing, admission and bridge roots in one candidate. Bind the
admission field to the signing fact coverage digest as well as the roster
tip: a late contradiction need not move the tip. After finishing a
signing transition, compare the final service decision for every affected
carrier with both selected paths. Stage new pairs by original ordinal
in a private ordered index, not in notification order. If any pair was
withdrawn or an addition precedes the selected end, discard that delta
and derive the entire ordered selection from the refreshed signing facts.
Do the same on roster change. Preserve optional fields across rebuilds.
Fold the ordered additions into both projections, privately flushing
either as needed. Release neither projection if any proof or read fails.
Recheck signing eligibility before reading a selected stored carrier.

Use `[signing, [factDigest, admission, requires, extensions], bridge,
requires, extensions]`. Preserve both outer maps and reject unknown
requirements at every layer. Only a linked reader may resolve live rows.

Coalesce the transition over one whole replay span. The first input
consumes the linked view. While reducing, expose no bridge reader or
exportable root. Keep a bounded, spillable union of touched IDs; a roster
change discards this union and requires a full rebuild. Check only final
decisions at the barrier. Rebuild **at most once** per closed cut and
once for the final active tail, not once for each late packet in either.
Combine live inputs through the next required publication or read barrier
in the same way. Never acknowledge or serve a stale projection early.
Each independent barrier can still require a full pass over selected
carriers. Keep that work off the UI thread and cancellable by abandoning
the candidate. A stream forcing separate barriers can still produce
quadratic work; measure that workload before default adoption.

#### General signing positions across cuts

General uses `Channel::position_header`, including the predecessor in
the signed depth claims alongside at most eight observations. Apply
the **same** `Header::validate` as full replay to those bounded facts.
Do not substitute the ordinary conversation frontier algorithm. A
missing observation is not a pending General slot. A present header
is evidence even when withheld, unsupported or invalid. A mismatched
claim contradicts the referrer. Invalidity propagates only through
the author's lower-depth predecessor, never through knowledge of an
otherwise correctly cited event. Equal-sequence alternatives and
children of the same predecessor flag conflicts; neither alone
withdraws a verified position.

| Authenticated index | Contents |
| --- | --- |
| `generalFacts` | Event → verified signed header, first receipt, first body ordinal or null, authenticated body kind and locator, current forwarding locator, position decision and cause. Recheck historical signature, scope and event ID on loading a fact. Never infer kind from header text. |
| `generalClaims` | `(cited event, referrer)` → predecessor and/or observation role. Include absent targets and witnesses. Resolve the expected signed claims on the referrer itself, including multiple claims about one ID. |
| `generalRuns` | `(device, sequence, event, removal decision)` → reached or missing. Preserve each decision's own admission snapshot, stop at the first unavailable or unauthorized link, resume only from an exact reached position. The signed detached tip can establish its own predecessor edge. |
| `generalSlots` | `(depth, event)` → currently verified `Event`, `MissingBody` or `Unsupported`. Separate indexes by `(device, sequence, event)` and `(device, previous-or-null, event)` support writer tips and conflict groups. Keep the maximum non-witness signed sequence independently, including invalid rows. |

| Transition | Action before publishing or serving |
| --- | --- |
| First header or complete post | Verify the source and derive body-free facts. Resolve each distinct signed dependency by ID against the selected facts plus earlier tail changes. Absence is different from a failed read. Check all four head fields. Retain the reverse edges even for a rejected row. |
| Known event | Verify the offered bytes before deduplication. A first body fills a detached position and may create an admission; a forwarding upgrade alone does not. Never move the original receipt or lower a writer floor. |
| Late header | Recheck every direct referrer, including prior rejections whose explanation can change. When validity changes, recheck predecessor children in increasing `(depth, event)` order. Follow actual signed edges, never expand sequence ranges. Remove withdrawn slots and update both affected conflict groups. |
| Changed reachability or roster | Re-evaluate local witness status separately from current service permission. A witnessed invalid row can disprove a citation. A locally permitted slot need not authorize a bridge carrier. Recheck feature support and verified removal paths, then derive admission from the resulting slots. |
| Writer continuation | Choose the greatest `(sequence, event)` among verified slots, **not** the greatest display key. Refuse if any non-witness signed sequence is higher, or the independent stream floor is not satisfied. A cited head alone cannot advance the writer. |
| Affected set exceeds one cut | Fence reads and writer use of the candidate. Stream the work in bounded chunks over private authenticated roots, spilling the ordered work queue as needed. No partially refreshed projection, stale bridge row or intermediate acknowledgment. On interruption discard staging and replay from the selected head. |

On an ordinary append with no prior referrers or reached removal links,
only the new fact and its bounded claims, group paths and slot need
checking. On reopen use the selected roots and verified tail, not a
history scan. Compare with full replay under reordered deliveries,
unknown requirements, forks, withheld witnesses, contradictory late
claims, multiple removals and cuts through each case.

For the fact and reverse-claim roots bind the roster tip, last General
packet ordinal (null when empty), and a coverage digest. Start with 32
zero bytes. Include every verified General packet, even a duplicate,
in local order. Use BLAKE3 derive-key context `lalia local General facts`
over the previous digest, eight-byte big-endian ordinal, eight-byte
big-endian signed receipt time and event ID. Compare this fold during
full replay as well as every original locator, decision, claim role and
both index counts. The fold checks which packets entered the reducer;
the evidence directory separately binds their exact stored bytes.

The first `generalFacts` schema accepts complete General packets only.
The recorded ordinal is both first receipt and first body. A control's
detached header belongs to `generalRuns` and never occupies that slot.
Before adding header-only facts, explicitly migrate to separate initial
receipt and nullable `(body ordinal, kind)` fields. Audit the first fill
independently; an old reader must reject that required change.

For `generalRuns`, scope all rows to the exact roster tip and fact
coverage digest. Seed only from verified detached control tips, taking
the first edge from the control itself even if its packet is absent.
Key each reached position by device, sequence, event and decision. Mark
it missing until that exact packet is held. A packet at the wrong
device or sequence cannot fill it. A held but unadmitted packet ends
that path. A subsequent arrival can resume from a missing row only in
the selected authenticated index (or the private successor being built).
Check the original decision's grant snapshot again before following
the packet's own signed predecessor. Converging paths for one decision
stop at an already reached key; different decisions remain independent.
Check local and service permission separately. A roster change discards
all reachability and rebuilds from the new controls in bounded chunks.
For a full audit, trace from the controls without using cached reachability
and compare all reached and missing positions, not just visible packets.
The run rebuild, predecessor walk on arrival, contradiction cascade and
slot refresh bound memory, not work per call. One arrival can affect an entire
history. Keep them off the UI thread and fence candidate reads, writer
use and acknowledgments until the entire refresh succeeds.
The local maximum can fall when a roster change makes higher packets
witness-only. The independent signed stream floor cannot fall with it.

#### Importing a journal prefix

Under the profile lock, take ordinals from the **selected journal**,
never the extension vector, a feed, or an old compaction slot. Genesis
is part of the scope. Count each stored control and each packet once,
starting at zero, including receipts, private and unknown records.
Keep the control discriminator separate from packet bytes, even for
a 32-byte packet identical to a control ID. Require a committed head
and no unpinned controls. A verified legacy prefix is eligible; salvage,
reconstruction and an uncertain write are not. Check the selected head
before and after the scan and the complete prefix against its commitment.
Ignore bytes beyond that prefix. Discard all candidate roots on error.

#### Connecting the peer verifier

Supply the reducer with a scoped open context under the same lock.
Use it for the independently verified roster, source keys and access
policy, never as a substitute for replayed proofs. Compare genesis,
endpoint and device with the locked state before using the source key.
Keep keys out of checkpoint values. Hold a read lease through each
synchronous resolution and compare the selected signed head again
before releasing its result. An obsolete selection may not mint a new
read or supply a result. This does not replace live authority checks.

The General component consumes **verified stored frames**, keeping
receipt time and exact inner bytes together. A shared verifier for
import, replay, freeze and lookup authenticates every supplied copy
before deriving its charge. On settlement resolve the chosen ordinal
from the same candidate's evidence ranges, including the active tail.
Never use the eager channel's body cache, a forwarding upgrade or a
search for an equivalent post. Freeze evidence and the linked decision
together. Resume from the frozen linked field at the new exclusive end.

Exercise this with a disposable fixture and synthetic inputs first.
Pin its roster for the run and encode a distinct discriminator before
each original control ID or packet. Count only the original input.
Use a distinct required fixture schema and no private state. Compare
with independent replay across cuts, retries, removals, cold reads and
reopen. This fixture is not an import destination for user data:
device-reopenable legacy wrappers require the source erasure transition
before use in the production journal.

#### General forwarding position

Keep the forwarding locator **in the fact**, so removing a secondary
index cannot turn a restricted deposit into a bare packet. Distinguish
untracked (inner-only verification), bare and archived. Untracked facts
cannot supply a forwarding locator. Never mix tracked and untracked
copies of an event. Tracking requires an independently verified stored
frame, including the deposit signature and device. This is a location
decision only, not epoch validation, service permission or delivery.

| Previous | Verified input | Result |
| --- | --- | --- |
| Absent | Bare or archived | Record the first receipt and body. Use that ordinal for forwarding, with the supplied classification. |
| Bare | Bare | Keep the first ordinal. |
| Bare | Archived | Use this ordinal for forwarding only. Preserve the original ordinal, receipt, bridge row and causal decisions. |
| Archived | Either | Keep the first signed deposit, even if its grant is missing or quarantined. No fallback to a bare copy or a different deposit. |

Store the tracked decision in a required `forward` fact extension:
null for bare, otherwise the first archived ordinal between the original
and the last verified General input inclusive. Reject an unmarked
extension or a marker without its value. Keep the inner-only encoding
unchanged. Include the distinction in the independent full audit:
derive the first deposit from **all** verified frames in order, including
later copies, and compare the final choice for every fact. Continue to
count every input in fact coverage. Resolve the exact selected ordinal
under a lease and check event and archive classification again. Consult
the current slot, suppression, full binding, grant, sequence range and
recipient authority before any service. A missing or retired source
must not prompt an equivalent-copy search.

#### Original evidence ranges

Keep only volatile locators for the active tail, not a resident copy of
its payloads. On verified replay and whole-frame append pass the reducer
the record and an opaque locator for that exact frame. Bind it to the
locked session, tail ID, original ordinal, byte offset, length and **both**
rolling digests. The same prior digest can have two valid successors
after an interrupted append. Reject even a validly sealed alternative.
Mint no locator on a cut request, partial write or failed authentication.
The replay candidate stays private until the final prefix verifies.

Route by the authenticated checkpoint end. Earlier ordinals use only the
closed ranges. Later ordinals require the exact contiguous tail entry;
never consult uncommitted surplus, another tail or a fallback. Under a
read lease gate originals before lookup and after verification in either
case. Seek directly, recheck the length, seal and rolling step, reverify
source evidence and original charges and derive ordered commitments.
Keep locator storage bounded by the cut count, with no persistent cursor
or open keys. Never make a raw locator a display or publication API.

At freeze stream the closing locators in order, rechecking the stored
records and deriving commitments one frame at a time. Bound packing by
one block, one incoming record and one index edit. Compare the resulting
span with the cut. Drop those locators only after constructing the new
range root. Refuse to export the range field while locators are pending.

Freeze takes an **evidence preservation lease**, not display permission.
Check it before reading each non-content record and again after its
verification. A hide must not prevent the next cut: preserve the record
without asking for the hidden body. Erasure leaves an authenticated,
body-free commitment in the tail. Verify that commitment against the
selected replacement or retirement proof without unwrapping the original
leaf, and carry the proof forward with the cut. Retiring a leaf must not
make the record needed for this check unreadable. A source that cannot
do this is ineligible for production. If the lease changes, abandon the
candidate and reselect; never substitute display access, restore a leaf
or skip an ordinal. Neither preservation nor its verifier may return a
body. Display and search still require their own suppression gates.

The closed descriptor and logical checkpoint share the same evidence
directory link for a cut. The checkpoint's `evidenceRanges` tree maps
the eight-byte big-endian first ordinal to `[endExclusive, link]`.
Seek backwards strictly below `ordinal + 1`, check containment and
match the directory bounds. This also locates the latest cut without
putting its own segment ID in its state root. Do not follow a chain
of earlier descriptors on a cold lookup.

The directory is `["localEvidence", first, endExclusive, units,
framedBytes, records, requires, extensions]`. The `evidenceRecords`
tree maps each eight-byte big-endian ordinal in that interval to
`[blockLink, offset, length, digest, commitments]`. The block is an
evidence page. Pack the exact **stored tail records** consecutively,
target 64 KiB per block; close before the next whole record would
exceed the target. Allow one larger record within the tail bound.
Never pack decoded plaintext or a key beside its sealed leaf. Offsets
and lengths refer to decoded page bytes. Bind each nonempty range
with BLAKE3 of the exact stored record. Ordered commitments are
`[owner, binding, sealedDigest]` from the verified input, not from
the shard table. Every binding names this ordinal and occurs once.

| Event | Required checks |
| --- | --- |
| Freeze | Require the next contiguous span. Recount every original input from verified records. Check record count, units and framed bytes against the cut. Stage all pages under the batch and publish both links with the input. |
| Open | Check the authenticated range root and last interval against the checkpoint end. Require exact directory bounds, structural counts and supported requirements. Never enumerate all records to open. |
| Resolve | Check current suppression and replacements first. Verify the chosen block, checked slice bounds, digest, ordinal, ordered commitments and original source evidence before use. A missing path or mismatch is damage, never a fallback to an earlier range. |
| Audit | Walk consecutive intervals from zero; compare each link with its signed descriptor. Within each interval require consecutive ordinals, exact packing without gaps, overlap or trailing data, and complete block coverage. Independently replay and compare commitments, units and original framed bytes. |

This directory authenticates stored bytes, not their right to be
displayed. Replacements must prove coverage against the historic
commitments without requiring an erased block to remain readable.

### Releasing rows

**Render invariant:** resolve current overlay and authority before body
access and again after every cache hit, asynchronous read or decode,
before UI, search, preview, reply quote, accessibility, copy or PRIMARY
publication. Reject stale generations; invalidate earlier views and
claims first. Never substitute an original for an unavailable winning
edit. Selection spans contiguous loaded verified rows only. Pause at an
unloaded edge until the next window verifies. Losing a selected row
releases its claim.

Maintain ordered subtree counts for unread-eligible and mentioning
rows. Use the display frontier plus late and already-displayed exceptions.
Exclude hidden, deleted, erased and blocked rows. An edit replaces the
old mention contribution; hide, delete or block removes the old
contribution exactly once. A late original contributes only after
pending facts apply. Loading is not display. Until the authenticated
count root and suffix reconcile, expose counts as **unknown**, not zero.

### Scrollback and search

Index `(stream, sequence, event ID)` and `(instant, ordinal)` separately;
undated rows have their own range. Seek by conversation order regardless
of clock reversals. Bridge aggregate cursors stay `(message ID, guild,
channel)` and channel cursors use message ID. Group reads by block and
verify entire carriers, not substrings.

Search current visible bodies newest first, exact UTF-8 literal of
1–256 bytes. No persistent term database. One worker, one outstanding
result slice. Yield at 100 hits, 1,024 candidates or 4 MiB decoded
including index reads, finishing at most one bounded block. Carry partial
lookup state and a profile-, query-, generation-bound cursor even on a
zero-hit slice. A full miss is linear in candidates and decoded ranges.
Count repeat reads. Apply the render invariant, cancel on scope change,
never log or transmit the query and never advance a read receipt.

The [million-row trial](storage.md#warm-literal-searches) took about
eight seconds to verify a complete scan. **Do not make lazy history
the default with a blocking search.** The first production path must
stream verified matches and progress, including across long runs with
no hits. No work on the window or peer event loop beyond accepting,
validating and presenting a bounded slice. Prioritize interactive
history reads over the next search block.

| State | Event | Effect |
| --- | --- | --- |
| Idle | Start | Pin the authorized order root and upper bound. Allocate a fresh generation. Show “Searching…” and Cancel immediately. |
| Scanning | Verified candidate | Check the winning visible body. Emit the first hit without waiting to fill a page. Continue strictly newest first with the complete order key as the exclusive resume cursor, never an offset into a changing result list. |
| Scanning | Slice complete | Publish checked versus total candidates from the pinned root, plus matches and any unavailable ranges. Pause until the UI consumes the slice, including zero-hit slices. Retain only the bounded result window and continuation. |
| Paused | UI accepts current slice | Continue from the cursor. When the result window fills, wait for explicit demand for older hits. Refetch evicted results by order key and recheck visibility. |
| Scanning or paused | Cancel, replacement query or scope loss | Invalidate the generation immediately; release worker pins at the next block boundary. Reject outstanding replies, clear results on scope loss or replacement, and label a stopped scan incomplete. |
| Scanning or paused | Append above the pinned upper bound | Keep the cursor and generation. Offer “N newer messages” for an explicit fresh search. Continuous appends must not starve a scan. |
| Scanning or paused | Edit, hide, deletion or late arrival within bounds | Invalidate only affected rows and claims immediately. Check unvisited rows on arrival at their key. Recheck already scanned keys against the current overlay and remove, replace or insert matches by order key, never by arrival time. Do not rewind the scan. |
| Scanning or paused | Scope or authority changes | Cancel and withdraw old results. Restart only on an authorized scope with a fresh generation and order root. |
| Scanning | End | Report complete only if every range verified. Otherwise report partial coverage, including when there are no matches. Never translate damage or cancellation into “No results”. |

Before enabling by default, compare ordered streamed IDs and final
coverage with full replay, including equal timestamps, sparse hits,
zero-hit slices and edits crossing eviction. Cancel before and after
each handoff and inject a stale hit, a deletion and a missing block.
Check that a concurrent scroll can complete before another search
slice is requested and continuous appends do not prevent completion.
Measure first **displayed** hit and completion separately; the trial
measured detection inside the peer only. Use those results to evaluate
a persistent encrypted index, including its update and erasure costs.

## Window hints over existing General deposits

Proposed experiment after local measurement. **No new body store.**
An eligible writer can publish a signed epoch-sealed window map for
its own General stream. Obtain it from an authenticated member or a
negotiated `history.window` metadata object over `lalia/history`.
This would be a new holder object kind requiring separate negotiation,
inventory, retirement and holder-store review before implementation.
Absent support, continue the existing loose-deposit path. Never give
a holder a chat route, private checkpoint or epoch key.

Use the existing deterministic signed vocabulary. The `generalWindow`
payload is `[genesis, conversation, manifestDigest, device, handle,
controlTip, previousMapID, firstSequence, lastSequence, streamTip,
indexRoot, dependenciesRoot, requires, extensions]`. Split on epoch,
audience, term or handle change. For each map generate a random
256-bit metadata key. In a separate writer-signed locator, wrap that
key to each exact historical `generalEpoch` recipient using the existing
HPKE suite, binding `["generalWindow", genesis, manifestDigest, device,
handle, rootCiphertextDigest, recipientKey]` as deterministic CBOR info.
Verify the locator signature and matching historical slot before opening
a wrap. Do not widen the audience to the current roster. Keep the
signed payload and pages inside independently authenticated envelopes
binding scope and kind. Address each by BLAKE3 of its exact ciphertext.
Distribute the root locator under that same audience. For a from-now-on
boundary expose only opaque predecessor commitments, no older index,
identity, key or locator.

Ordered index nodes hold at most 128 `[low, high, digest, length]`
children; leaves at most 128 `[displayKey, sequence, eventID, manifest,
deposit, rowOrNull, dependencyPage]` entries, ≤64 KiB decoded per page.
Dependency pages identify earlier positions, revisions, moderation,
erasure and gaps by original commitments. Verify page bounds, digest,
AEAD, scope, order and parent coverage. Fetch by the **existing**
manifest and deposit addresses, not a network-supplied path. Prioritize
the current window, then explicit scroll or search demand. Group
siblings and respect existing credits; no unnegotiated pipelining.
Charge metadata to the same reservation and depositor limits; a map
never earns a deposit receipt.

| From | Event | To | Action |
| --- | --- | --- | --- |
| Idle | Authorized latest, scroll or search request | Checking | Pin the finite holder target before fetching. Verify contiguous inventory pages and current controls. |
| Checking | Valid locator and authorized historical slot | Located | Verify writer, signature, interval and extension against local witnesses. Keep competing roots; reject rollback. |
| Located | Needed page | Fetching | Resolve addresses only inside the authorized interval. Get complete original deposits and manifest through the existing history lane. |
| Fetching | Dependencies present | Checking evidence | Verify address, outer signature, historical grant, epoch, handle, commitment, slot, inner wire, writer position, admission cuts, bridge scope and signatures, revisions and visibility. |
| Checking evidence | Decoded `(device, sequence, eventID)` differs from signed leaf | Fenced | Preserve the signed map and mismatched original as conflict evidence. Do not credit the slot. |
| Checking evidence | All needed evidence verified | Partial or covered | Recheck generation and grant. Commit verified rows and sparse coverage atomically. Advance only independently proven contiguous frontiers. |
| Checking or fetching | Missing proof, hidden suffix or source failure | Partial | Show a gap; request prerequisites or use loose recovery. Never infer deletion, completeness or no matches from omission. |
| Partial | New evidence or explicit retry | Checking | Revalidate scope and request only outstanding prerequisites. |
| Covered | New head or extension | Checking | Keep proven coverage, verify extension and recheck affected rows. |
| Any except fenced | Cancellation, changed grant, conflict | Idle or fenced | Drop stale results and release credit. Retain independent pins and fork evidence. Fence proven conflicts. |
| Fenced | Independently verified resolution | Checking | Reconcile every pin and retained witness before admitting new rows. A reconnect alone never clears the fence. |

The map is a **hint**, never evidence of absence, delivery, receipt,
authority or completeness. One writer cannot prove the absence of
another writer's moderation or erasure. Check visibility through independently
witnessed heads. If that needs the entire prefix, fetch it or leave
a gap. A first-contact reader cannot detect a consistently hidden
suffix. Reuse the [blind admission path](../backend/src/bin/lalia-peer/network/general/blind.rs).
Only independently verified member evidence can settle delivery.

## Erasure

Compaction alone removes no evidence. Keep exact signed wires, controls,
sealed envelopes, conflicts and opaque records. An edit, local hide,
bridge deletion, membership cut and verified author erasure are distinct.
An erasable leaf needs a surviving signed body commitment and separate
content. Keep the immutable leaf ID and segment ancestry stable: commit
to the original ciphertext digest, not a mutable storage location.
Authorize absence only with the original commitment and durable verified
erasure proof. A current redaction map overrides **every** historic
root, including repair. Unrelated signatures and sequence floors survive.

Give each detachable body, edit and preview its own independent random
256-bit key. Seal each leaf separately **before** packing blocks.
Outer block keys protect the container only. Batch sharding groups key
table entries, never shares a content key. Remove only erased leaf keys;
surviving leaves keep their keys and byte-identical ciphertext.
Commit in the signed descriptor to the ordered list of `(ordinal,
leafID, sealedLeafDigest)` as well as the original block digest. After
erasure the signed head authenticates a replacement map keyed by that
historic block digest. It must account for every original leaf by
either its exact surviving sealed bytes in a new authenticated block
or a verified erasure proof for the exact commitment. Audit the old
descriptor and ordered commitments against those replacements, never
equate the new block digest with the old one. Reject omissions, extras,
reordering and unverifiable absences. Flatten replacements on each cut.

Keep random content keys in small separately erasable tables, sharded
by batch. Each table uses a fresh random key-encryption key (KEK).
The owner selected local on-disk rotation for v1. Never derive a KEK
from `network.device`. Retire it by removing the only live copy
after a verified selection. No fallback wrap, duplicate in the state
tree, managed backup of a live KEK or recreation after loss. Keep
recoverable policy, evidence and floors separate from detachable content.
Missing keys make their content unavailable, never authorize a reset.

This is deletion from the live installation, **not physical erasure**.
V1 relies on OS full-disk encryption for a powered-off disk. It cannot
protect old Btrfs extents, SSD remaps or filesystem snapshots from a
reader with the unlocked volume or its keys. Older [encrypted backups](#encrypted-managed-backups),
independent copies and exports can retain deleted content. Do not
promise their destruction.
If you also want an unmanaged copy, close Lalia and wait for
the writer to exit, then back up the **entire profile directory together**,
including `network.device` and `network.local/custody`. Protect this
unmanaged backup like the live profile: it contains the identity and
keys needed to open content as of that copy. Deleting a message later
does not delete it from this backup. Do not mix files from different
snapshots, run two copies as the same device or roll a writer back to
an earlier signing position.
Hardware or external key custody is post-release.

### Local custody boundary

Test with both a synthetic volatile provider and a persistent local
provider before switching writers. A random 32-byte handle
names one batch KEK. Reserve the handle durably in an authenticated
rotation intent **before** asking the provider to create it. Never reuse
a handle, even on recovery. The provider creates a fresh key for that
handle, wraps or opens one 32-byte leaf key with supplied associated
data, and confirms destruction by handle. No KEK export. Repeated
destruction of a retired handle must be safe. Retirement also seals
an unused reservation against late creation. Missing access or a
provider failure is not a destruction receipt.
Require a private provider namespace and handles unpredictable to other
local processes so no other process can pre-create a reserved key.

### On-disk custody proposal

Provision `network.local/custody` privately under the profile lock
as part of fresh setup. Bind a random 32-byte namespace ID in the
authenticated key directory and verify its sealed namespace marker
before any operation. Missing, mismatched or damaged custody is an
error. Never reconstruct it by scanning files. Use the existing scope
derivation with a distinct `lalia local custody wrap` context only for
sealing provider records. Bind the scope, namespace, operation and
handle in canonical CBOR associated data. No raw keys in CBOR, shared
page staging, receipts or logs. Zeroize the unwrapped KEK after use.

Use `["lalia/local/custody", scope, namespace, purpose, handleOrNull]`.
The `namespace` marker uses a null handle. It, the `claim` prefix and
the distinct `abandoned` and `retired` receipts are empty plaintext
seals (28 bytes each). Publish the claim exclusively and sync both
directories before appending the 60-byte `key` seal to that file.
Only key-free seals can ever enter page staging. A short candidate
append needs the entire authentic claim for abandonment; a full-length
record must also authenticate the key. Neither an abandoned receipt
nor a claim can establish retirement of a formerly live key.

| State / event | Durable action under the exclusive lock |
| --- | --- |
| Reserved, create | Verify the selected intent. Create a private, exclusive file for this handle, encrypt a fresh KEK directly into it and sync file and directory before use. Refuse every existing name, including a retirement receipt. Never retry creation under a recovered reservation. |
| Live, wrap or open | Verify the namespace and exact bounded authenticated record. Reject links, aliased files, foreign records, truncation and extra bytes. A retired record can never wrap or open. Recheck selection, authority and overlays before releasing content. |
| Abandon unused candidate | The signed job authorizes only the abandoned handle. It may not have been created or may contain an interrupted write. Seal it against late creation. A missing **formerly live** key instead requires a verified retirement receipt; absence alone is not proof. |
| Retire obsolete key | After survivor readback, lease drainage and a final head check, atomically replace only its owned file with a key-free authenticated retirement record. Stage only the receipt. Sync the directory before reporting success. Keep the receipt to deny reuse. |
| Crash during retirement | The selected job remains pending. Verify and repeat the same retirement, or authenticate the installed receipt and sync again before advancing. Never use a staged receipt as proof. A failed sync, wrong scope or uncertain ownership stops progress. |
| Backup or restore | Copy content under independent backup encryption. Never copy the provider, replace the live namespace or resurrect retired handles. Require the [backup and deletion disclosures](conversation-states.md#encrypted-managed-backups). |

Exercise interruptions at every publication boundary, replay under a
new lock, denied recreation, survivor reads, unsupported/damaged records,
namespace loss and migration from the original evidence. Repeat the
preservation, historical-reader, crash and streamed-search gates before
making this path the default.

### Encrypted managed backups

**Owner decision; design for review.** A managed backup restores the
complete local history at its snapshot, offline, including message
text, notes and drafts. No replica, original installation key or live
KEK is needed to recover the content. This is separate from [account
recovery](recovery.md), endpoint recovery, a paused DM journal export
and an unmanaged whole-profile copy. It grants no signing authority.

| Content | Restored from the encrypted snapshot | Only for work newer than the snapshot |
| --- | --- | --- |
| General and other chats | Verified local posts, revisions, bridge history and attachments, including unreplicated work | Check authorized member or holder deposits against pins and history keys. A local-only post may be lost. |
| Received DMs | Accepted text, position, original receipt and display state | A pending sender or courier delivery may arrive. Couriers are not history archives. |
| Own DMs | Sent and unsent text, original positions and verified delivery evidence, without requeueing | A sibling may have a mirror. There is no guaranteed fetch of newer local sends. |
| Notes and drafts | Saved notes and dependencies, unsynced changes, recovery copies and drafts in their original conversations | Replicated edits may be available. Newer private edits and drafts require another copy. |

| State / event | Action and durable boundary |
| --- | --- |
| Requested | Give the [disclosures](conversation-states.md#encrypted-managed-backups). Flush drafts, including the active composer and note edits. Pin one verified selection and the corresponding durable generations of the other stores under exclusive ownership. Reject incomplete saves, missing required sources or unresolved selections. |
| Copying | Stream verified bodies and evidence under a fresh independent backup key. Include received, own, unsent and unmirrored messages, edits, full note dependencies and local recovery copies, drafts with exact destination bindings, and locally held attachments. Include settings, controls, signed evidence, block graph, fences, receipts, deletion and erasure proofs, display and signing floors, pins and conflicts. Preserve existing gaps explicitly. Never include an erased body or expired content. |
| Concurrent change | A backup read is a lease. Suppression gates new reads immediately. Cancel an affected unpublished snapshot, drain leases and discard staging before cleanup. Serialize final publication against deletion: if publication won, mark the backup as below. |
| Publishing | Sync and authenticate a bounded readback of every part, verify complete coverage against the snapshot and recheck the selection. Durably register a pending catalog entry before publishing the immutable backup without replacement. Sync its directory, then commit the catalog entry before reporting success. Reconcile interrupted publication by exact identity and digest, retaining uncertain entries. |
| Delete or verified erasure | In the suppression commit record a durable obligation for every affected backup. Mark matching entries **Contains deleted content**, including backups on disconnected media. Until resolved, show **May contain deleted content**. A catalog failure cannot release a suppressed body or silently clear the warning. Resume on reopen. |
| Restore requested | Verify the backup key, scope, manifest, parts, required semantics, signed evidence and [private recovery floors](conversation-states.md#private-recovery-actions-proposed). Stage privately. Refuse a wrong account, fork, missing part, rollback of a pin or an unverifiable required dependency. Keep the working profile intact. |
| Merging | Resolve policy first. Union verified blocks and receipts, retain recovery fences, newer work and monotonic floors. Apply current **and restored** suppression, expiry, deletion and erasure records before admitting any body, preview, draft reference, search result or cached copy. A body cannot undo a tombstone. Never reinstall a retired key. Re-seal survivors under fresh local custody. Restore conflicting drafts separately with their original bindings. |
| Publishing restore | Recheck current heads and policy. Publish the verified merge under a recoverable selection witness, reopen and verify before exposing it. An interruption selects the intact old state or finishes the exact new state; otherwise fence. Repeat imports are idempotent. Restore pending sends as history only. Never retry, mirror, deposit, acknowledge or submit because of a restored position. Do not infer consent, rebind a draft or resume an old writer. |

Use one random 256-bit recovery key per profile, held by the user
separately from profile and backups. Never send it in chat, command
arguments or logs. Wrap a fresh random 256-bit data key for each backup
under that recovery key, binding its backup ID and key identifier. Before
reporting success, unwrap with the recovery key the user entered again
and test-decrypt the published manifest. Keep a failed verification
listed as unverified. Rotation changes the recovery key for future
backups only. Anyone with an old key can open all backups made with it.
Encrypt the manifest and bounded parts under the data key with the
existing AEAD, distinct purpose keys and unique nonces. Bind the random
backup ID, scope, part kind and index; authenticate the ordered lengths,
digests, snapshot roots and exact end in the manifest. Preserve unknown
optional fields. No plaintext staging. Sign the snapshot roots, scope,
backup ID and original private tip with the certified installation key
at creation. Carry independently recoverable bodies and verification
evidence even for device-bound journal records; copying their opaque
ciphertext alone does not qualify. Verify the source certificate and
historical chain against the enclosed controls. On device loss restore
into an isolated history view; require account recovery and reconciliation
before enabling live work. On an existing installation verify the
[local floors](conversation-states.md#account-private-blocks-proposed)
independently. An older snapshot may supply missing content, never
replace a newer private tip or certify the absence of later blocks.

Keep the authenticated catalog in the profile. Index included content
identities and revisions by backup ID, including derived copies. Use
opaque IDs or keyed hashes, never text. Page both directions with the
same index limits as live history. Bound work and memory per slice;
fail a new backup rather than evict tracking on quota exhaustion.
After **Forget this backup**, erase its catalog entry and reverse
references, never the independent deletion proofs or backup file. Use
that coverage to mark affected snapshots, not timestamps or file
availability. Do not rewrite old backups or delete them automatically.
An older copy restored in isolation cannot reveal later deletions;
warn even when the catalog is unavailable. A backup is never a live
fallback read path. Key retirement covers the live installation and
repair copies; separately encrypted user backups can survive it.

Test an offline restore after losing all original keys and replicas,
including unmirrored sends, unsynced notes and drafts. Compare against
the snapshot with newer suppression applied. Exercise older and newer
backups around a deletion, missing media, interrupted catalog updates,
wrong keys, swapped or truncated parts, concurrent edits, crash at
each sync and repeat restore. Check zero outbound sends across restart.

### Opening a new content shard

The wrapped key directory is `["leafDirectory", namespace, activeOrNull,
tables, reverse, replacements, requires, extensions]`. Use `leafTables`
from handle to wrapped table link, `leafByMessage` as below, and
`leafReplacements` from historic block digest to the authenticated
replacement accounting for every original leaf. At fresh setup provision
the namespace and start
with no active handle and three null roots. An active handle names a
table with room for more commitments. A missing key is never an empty
table. Open only the required paths; preserve directory extensions.

Reserve a **new empty** shard before using it for content. This also
works after a shard fills. Do not expose an unselected key for sealing.
Opening an empty shard has no effect on the input prefix or private tip.

| Selected state | Transition under the writer lock |
| --- | --- |
| No active shard, no cleanup | Check the namespace and absence of the random candidate in `leafTables`. Stage `["newShard", namespace, handle, reservationGeneration, originalKeyDirectoryLink, nextOrdinal, requires, extensions]` as the cleanup link. Select it without changing the key directory. |
| Just published, original writer | Only this writer has a single-use capability for the selected link. Recheck the exact head, generation, directory, ordinal and namespace before exclusive provider creation. Authenticate the resulting live key. Stage the empty table, insert its link and read it back. Publish the updated directory with this handle active and the job cleared. |
| Interrupted, reservation selected | No content can reference this candidate. Recheck the same bindings and table absence before sealing an `abandoned` receipt, even if creation never ran. Sync the receipt before clearing the job with the original directory unchanged. A lost response repeats abandonment, never creation. |
| Interrupted, active handle selected | Open that handle under the selected namespace. Never abandon it via a superseded job, create it again or substitute another key. A missing, damaged or retired key fences use. |
| Content append | Select new commitments, table, reverse entries and evidence with the input in one head. The append that fills the table clears `active` in that same head. A rotation affecting the active shard must also close it. |

### Extending the selected content shard

Treat one append as a private candidate under the existing profile lock.
Begin with the selected head's key directory, **not** the last cut's.
For the active handle, obtain the ordered `(owner, commitment)` pairs
from independent evidence through the selected end ordinal. Owners are
verified original message IDs. The table, its wraps and the reverse
index cannot supply or repair these inputs.

| State | Event | Action |
| --- | --- | --- |
| Selected | Begin | Require no cleanup and a live active key. Check the table against every prior commitment and check each prior owner's complete reverse row. Old ordinals must precede the selected end. |
| Preparing | New part | Bind the part to the exact next input ordinal, owner and revision. Seal with a new key and verify the result by opening it. Stage the ciphertext and commitment with the input. Refuse repeated bindings and backwards ordinals. |
| Preparing | Insufficient slots | Never split a single input or publish part of a batch. Close an underfilled active shard before retrying the whole input on a fresh one; larger atomic batches need all required reservations first. |
| Preparing | Finish | Match the independently reduced evidence through the candidate end, including the entire prior prefix. Require a nonempty extension. Change only touched reverse rows: old positions must match exactly, new owners must be absent, and appended positions must be consecutive in the table. Preserve optional fields. |
| Staged | Readback | Validate the new table, reverse rows, key directory, staged evidence and input prefix before publication. The new key generation advances once, even across a cut. Never publish the new table by cleanup alone. |
| Interrupted or rejected | Reopen | The old head selects only the prior evidence and wraps. A selected successor must carry the entire append. Never recover a leaf from an unselected page or extra tail bytes. |

Shard capacity is independent of a segment cut. A cut can bisect an
active shard **between** inputs. Reopening an old segment must use the
current handle mapping and suppression proof, never a historic table
as authority. Test interleaved owners, repeated edits, a full shard,
wrong prior positions, omitted and extra commitments, and interruption
on both sides of the single head replacement.

### Rotation and cleanup

Stage `["leafRotation", previousHandle, candidateHandle, decisions,
requires, extensions]` in a device-wrapped index page. Each decision
is `[binding, sealedDigest, keep]` in the exact original commitment
order. Publish the link under the signed head's pending cleanup root
before creating the candidate key; staging alone is not publication.
Recover only from the selected root and reconstruct the decisions from
independent evidence and erasure proofs before using either handle.

Bind a leaf to `[ordinal, leafID, part]` where `part` distinguishes
body, edit and preview. IDs identify exact revisions within their
original signed evidence. Each seal uses the page AEAD layout with
associated data `["lalia/local/leaf", scope, binding]`. Each KEK wrap
binds `["lalia/local/leaf-wrap", scope, handle, binding, sealedDigest]`.
Store only `[binding, sealedDigest, wrappedKey]` in an authenticated
table for that handle. The table and the ordered sealed-leaf commitments
must agree before opening or rewrapping. The table cannot itself
authorize a read or erasure. Recheck suppression even on a stale root.
Encode a shard as `[handle, entries, requires, extensions]`, at most
128 entries. A wrap is a fresh 12-byte nonce, encrypted leaf key and
16-byte tag. Never encode the KEK or an open leaf key in CBOR.

For a message-wide erasure resolve every matching table through the
authenticated reverse index, including older edits, independent previews
and duplicate observations. Match by the verified original message ID,
not by the latest displayed revision. Prepare all affected shards against
one frozen overlay; one selected head must cover the entire replacement.
If an old part cannot be accounted for, keep suppression and remain
pending. Process cleanup one shard at a time after selection.

Use the ordered `leafByMessage` index, keyed by the concatenation of
the 32-byte verified original message ID and the 32-byte live shard
handle. One row per pair, even for multiple revisions in that shard.
Its value is the increasing list of zero-based positions owned by the
message in the independently committed shard, including every duplicate,
edit and preview. Never derive ownership from the table being retired.
Update the handle for **every** surviving owner on rotation, and remove
the old rows in the same selection as the replacement table directory.

Scan a pinned message prefix in descending handle order to reserve and
ascending order to prepare. Skip a disjoint subtree before reading its
page, including beyond the last matching handle. A missing intersecting
page, a malformed key, a position mismatch or an incomplete range is
an error. Recompute the exact positions from independently verified
evidence on every visited handle. Reconcile the total number of target
parts with a separately maintained evidence count before releasing the
reservation; an internally consistent subset cannot authorize partial
erasure. A full preservation audit also checks the reverse direction,
from each live commitment back to its unique row and position.

Persist a single message-level job in the authenticated cleanup root.
The root owner serializes jobs affecting any common shard. Bind a fresh
random job nonce to every step. Only the original writer holds the
one-use preparation capability; recovery can only reconcile the selected
side, including retiring every unused reservation. Show progress only
from the published job, never a staged receipt.
Its immutable list names each affected old handle and intent link in
the reverse index's canonical order. Bind the message ID, count, list
root, selected side and confirmed prefix in one generation. Validate
the exact list against the frozen reverse index before publication.
Use bounded pages and a persisted continuation so a restart can resume
without listing all history. Confirm each obsolete handle's retirement
before advancing the prefix; if the receipt is lost, repeat the same
idempotent retirement. Abandoning every candidate leaves the **message**
pending. Even with every old handle retired the job still owes source
and file cleanup. Keep suppression throughout; display “Erasure pending
(k of n)” for confirmed shard retirements, not for staged replacements.

Show “Hidden, erasure pending” until old-key retirement is confirmed
and all other cleanup obligations are met. Only then show “Deleted
from live history” with the [backup warning](conversation-states.md#encrypted-managed-backups).
With synthetic volatile custody
show “Hidden; physical erasure unavailable”, never “Erased”.

| Durable selection and intent | Recovery before releasing reads |
| --- | --- |
| Old generation, no intent | Keep the old KEK. No candidate KEK may have been created. |
| Old generation, reserved candidate | Keep the old KEK. Reconcile and retire only the abandoned candidate, including after a partial rewrap. Retain suppression and resume with a fresh handle. |
| New generation, old retirement pending | Verify all survivors and replacements, retain the new KEK, drain old leases, confirm destruction of the old KEK and finish cleanup. Never roll back. |
| New generation, retirement confirmed | Keep only the selected generation. Repeating cleanup must not target its KEK. |
| Selection uncertain, mismatched or unverifiable | Fence. Preserve both generations and the intent until reconciled. |

| From | Event | To | Action |
| --- | --- | --- | --- |
| Present | Verified author erasure and exact target | Suppressed | Commit proof, affected revisions and the obligation to mark older managed backups first. Fence reads, key delivery, retries, caches, PRIMARY and stale restores. |
| Suppressed | Durability, key or evidence prerequisite unmet | Pending | Retain suppression and report incomplete erasure. Resume only on new evidence. |
| Suppressed or Pending | Prerequisites met | Rotating | Rewrap surviving keys under a new KEK. For a mixed block rewrite surviving leaves independently; never forge an author's signature. |
| Rotating | New table, locators and cleanup manifest durable | Cleaning | Switch head atomically. Drain leases. Destroy old KEKs, wraps, cached copies, temporary and managed repair files and unshared controlled media. Sync removals. |
| Rotating | Crash or failure | Pending | Open the selected head, preserve suppression and reconcile staged key generations before retiring any key. |
| Cleaning | Crash or failure | Pending | Resume from the manifest before serving affected data. Never repair from an older readable body. |
| Cleaning | Remaining live keys cannot recover any revision; replay agrees | Clean | Publish completion for live history only. Retain tombstone, signed commitments and replay barriers. Warn that older managed backups may still contain deleted content. |

**Release gaps:** current signed Discord pages contain multiple inline
bodies; the private tip binds exact ciphertext reopenable by the device;
current General deposits or archive copies can be reopened using surviving
keys. All three need detached commitments or authoritative replacements
and elimination of every surviving live decryption path. An outer wrap is
insufficient. Resolve [network durability](history.md#deletion-and-media)
before pruning. Preserve existing short-lived expiry before moving that
data. No recall of independent exports or other readers' copies.

## Compression inputs

Owner choice: **zstd level 3**, self-describing codec tag. Cached and
live source SHA-256 checked against [Cargo.lock](../Cargo.lock) on
15 December 2026. Recheck at publication.

| Source | License | SHA-256 |
| --- | --- | --- |
| [zstd 0.14.5](https://static.crates.io/crates/zstd/zstd-0.14.5.crate) | BSD-3-Clause | `465cb081cac3a28a84ef547702dba1fe0f4a9f22e4e57a0b675ceee028c2af80` |
| [zstd-safe 8.4.0](https://static.crates.io/crates/zstd-safe/zstd-safe-8.4.0.crate) | BSD-3-Clause | `9b09bddd92c53b91833f4df03e0ea07e02d8367cfcd15a3b9acda94fc273f793` |
| [zstd-sys 2.2.0+zstd.1.6.0](https://static.crates.io/crates/zstd-sys/zstd-sys-2.2.0%2Bzstd.1.6.0.crate) | BSD-3-Clause AND BSD-2-Clause | `c3f4089cda6dda4dc43c43dd9f8964140064fd2f752f3da46c3a483c3c175160` |

Bundled `zstd/lib/zstd.h` offers the BSD alternative. Keep notices
and `zstd/COPYING` per [Linux materials](linux-materials.md). Guix
`zstd:lib` exposes 1.5.7 vs the bindings' 1.6.0. `zstd-sys` requests
static linkage via `ZSTD_SYS_USE_PKG_CONFIG`. Check frame-header ABI,
symbols, bounded decoding, installed ELF and source/relink recipes
before preferring the Guix input. No linkage change for the experiment.

## Acceptance

* Hegel: at every cut, checkpoint plus tail equals full replay at the
  same clock, including future decisions, authority, pins, bytes, private
  ACKs, interrupted plans, blocked custody and inventory conflicts.
* Interleave posts, edits, reactions, hides, unhides, deletes, redactions
  and authority changes on absent and not-yet-seen targets with arbitrary
  windows, eviction, restart, cached and late reads. Every lazily loaded
  row or absence, quote, preview, search hit, selection, unread and
  mention count must equal full replay. Never resurrect deleted text.
* Crash at every write, sync, rename, cleanup, key rotation and independent
  head transition, including disk full and multi-segment batches. Preserve
  all confirmed writes; no torn batches, lost blocks, signer reuse or
  false ACK. Check idempotence and old-reader refusal.
* Damage descriptors, nonces, links, offsets, signatures, compressed
  bounds, controls and pins; swap scopes and suffixes. Detect at open,
  first use or full audit. Test erasure by attempting recovery with
  **all** remaining keys from stale copies, not plaintext grep.
* Generate validly signed false window maps, omitted tombstones, swapped
  pages, duplicate observations, pre-join epochs, cuts during fetch and
  split holder views. Compare admitted rows to verified loose replay;
  no unseen scope, new ACK, lowered pin or false completeness.
* Dart properties and Bombadil walks: cancellation, stale generations,
  progress, selection, unavailable ranges and fenced drafts. Measure
  resource use without timing assertions.

## Deferred appendix: distribution alternatives, not commitments

Only reconsider bundling if window hints over loose pages leave measured
request or filesystem costs. A possible shared General container could
pack epoch-aligned groups, separately sealed seek tables at a known
offset and independent ~64 KiB zstd-3 frames. Keep original signed
deposits and a writer-signed locator for the ciphertext root and length.
Reuse [Iroh blob grants and permission resets](../backend/src/blob_transport.rs)
and [Bao ranges](../backend/src/blob/network/blocks.rs). Verify the
whole requested range against the pinned root before decoding, then
perform every original admission check. No local checkpoint upload.
No extra holder location index, replacement receipt, padding size or
storage migration is approved. Charge any duplicate ciphertext,
outboard and staging space; do not retire a loose copy on a packer's word.

Optional opaque cloud range storage remains off, with no configuration,
deployment or uploads without owner approval. Sizes, addresses, equality,
timing and read patterns leak even with padding. Immutable copies cannot
be recalled. A future format needs independently destructible message
or batch keys, including edits, previews and media, unavailable from
long-lived epoch secrets. Resolve authorized offline key availability
first. Ciphertext, commitments, access logs and previously copied keys
can survive. A cloud copy is not a holder identity or delivery.
