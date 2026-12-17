# Local storage: encrypted SQLite and ciphertext blobs

**Release decision.** Register creates only encrypted SQLite profiles.
After the [production gates](#release-gates-and-removal), delete the
legacy journal, its side-file paths and `use-sqlite` together. No trial
conversion. Under the profile lock use one refusal rule for an earlier
trial layout, retired schema or competing legacy store: **Earlier trial
profile. Register in a new folder.** Preserve the original folder. Keep
storage failures and unknown future requirements distinct from this case.
The migration comparisons below are synthetic test oracles, not a
release import path.

Keep `backend/core` pure, canonical signed CBOR, network protocols, voice,
DM courier and sibling policy, and historical storage proofs. Defer remote
General repacking. No real profile writes until the gates below pass.

## Engine decision

On Guix `43b0611` the packaged `sqlcipher` 3.4.2 is SQLite 3.20.1 with
FTS3 only. It lacks FTS5 and `VACUUM INTO`. Plain SQLite is not an
encryption provider. `guix search` found neither sqlite3mc nor rusqlite.

Propose a pinned Guix recipe for [SQLCipher Community 4.22.0](https://github.com/sqlcipher/sqlcipher/releases/tag/v4.22.0)
(BSD-3-Clause, SQLite 3.55.0 public domain) with Guix OpenSSL
(Apache-2.0). At this channel `guix show` names 3.5.7; its security
replacement and the actual `libcrypto.so.3` are 3.5.9. Keep that replacement.
The [source tarball](https://codeload.github.com/sqlcipher/sqlcipher/tar.gz/refs/tags/v4.22.0)
retrieved 15 December 2026 has SHA-256
`da37fa00352b7f95fbea49edbe564bceb6279ba780fe011caf6c3bf4d9807089`.
Pin that source in [the Guix package](../tool/sqlcipher.scm) using
`channels.scm`, Tcl for amalgamation generation and OpenSSL for crypto.
Prefer upstream's reference OpenSSL provider to adding LibTomCrypt or
NSS: Guix already maintains the security replacement and its built-in
default provider has the required algorithms. Select only `libcrypto.so.3`
and its licence; keep the full OpenSSL runtime, TLS library, tools,
engines and external providers out of the pack.
Build with codec, SQLCipher extra init/shutdown, thread safety, FTS5 and
memory-only temp store. Disable loadable extensions and SQLCipher logging.
Install only the library with its own `libsqlcipher` soname, headers,
pkg-config file and licence. Check final symbol resolution in both drivers
and the installed pack; refuse plain SQLite.

Candidate Rust dependencies, source and licence checked on crates.io:
`rusqlite` 0.44.0 and `libsqlite3-sys` 0.41.0 (MIT), `fallible-iterator`
0.3.0, `fallible-streaming-iterator` 0.1.9 and build dependency `vcpkg`
0.2.15 (MIT or Apache-2.0). Disable defaults on rusqlite; test `sqlcipher`,
`modern_sqlite` (pre-generated codec bindings), `codec` and `hooks`.
No bundled engine, vendored crypto or custom VFS. Verify source hashes
through Cargo.lock and the Guix fixed output. Require the BSD notice
and disclaimer, SQLite dedication, OpenSSL and crate notices in the
installed materials, live source links and reproducible offline builds.

A scratch Guix build with these Rust features opened a keyed WAL database,
matched Unicode and quoted trigrams, removed a row, rebuilt and optimized
FTS, passed FTS and database integrity checks and truncated the WAL.
An attached `sqlcipher_export` opened with the separate destination key
and refused the live key. `VACUUM INTO` did the reverse. Wrong-key opens
logged page numbers by default; check log suppression in the packaged build.
The pinned Guix build subsequently passed 248/248 upstream SQLCipher
tests. The frozen Rust probe against the installed library repeated
the checks with no legacy provider, engines or OpenSSL configuration
available. Wrong keys failed with empty stderr. These probes exercise
the provider, not Lalia's migration or recovery.

### First million-row probe

On the same synthetic bodies as `synthetic_search_oracle`, insert increasing
integer IDs and text into a strict table and an external-content trigram
index, with secure deletion, WAL and FULL sync. Commit every 4,096 rows.
Preparation took 101.31 s and the closed DB occupied 681,144,320 bytes for
121,440,000 bytes of text. Budget for index size as well as source bytes.

Warm filesystem cache, medians of three fresh release-mode Rust processes:

| Engine operation | ms |
| --- | ---: |
| Open, key, configure and read newest ID | 2.043 |
| From open through reading 100 newest bodies | 2.097 |
| First `the` match, newest first | 0.794 |
| All 3,543 `the` matches including ordered ID digest | 35.404 |
| `zzzzzzzzzz` miss via FTS | 1.613 |
| `!` miss via full `instr` scan | 454.825 |

Median reader peak was 11.43 MiB. `the` count and ordered BLAKE3 digest,
body bytes and `!` absence matched the generator. Row IDs here happen to
follow conversation order. This measures the database alone, with default
allocator security, no witness, signatures, overlays or UI. The common
query and short miss exceed 10 ms for completion. Keep streaming.

With `cipher_memory_security=ON` and two simulated witness replacements
per batch (256-byte file, sync, rename and directory sync), preparation
took 259.11 s over 245 commits. Witness I/O took 0.829 s total and the
`COMMIT` calls 25.685 s. These measure the filesystem operations, not
signing, or the cost of an ACK barrier on every row. The database size
was unchanged at **5.6 times** the text bytes. Warm median open was
3.275 ms, first `the` 2.978 ms and all matching IDs 59.981 ms with the
same digest. The long and short misses took 64.265 ms and 708.629 ms;
median reader peak was 11.35 MiB. The two runs changed multiple settings
and ran on a shared machine.

A separate run stopped the writer after each commit reaching 16 MiB
and required `wal_checkpoint(TRUNCATE)` to return non-busy and leave a
zero-byte WAL before continuing. The same 24,991,952-byte peak recurred
within the one-batch allowance. This is an observed peak, not a bound on
larger transactions or FTS merges. For the read comparison, use the same
closed database and six fresh processes, three per allocator setting.
Check a zero-byte WAL immediately before each run. The repeated-trigram
miss `zzzzzzzzzz` took a median 44.676 ms with allocator security on
versus 1.895 ms off. `zzz` itself occurs in 3,546 documents. A genuinely
absent trigram `!!!` took 1.087 ms on versus 0.415 ms off. Allocator
security cost about 24× on this candidate-heavy phrase check, even
without WAL backlog. Keep it on. Stream hits and progress off the UI
thread and test cancellation inside expensive FTS queries.

## Ownership and schema

One private `profile.db` per profile, including its SQLite-managed WAL
and shared-memory sidecars. One `blobs/` tree keyed by BLAKE3 of exact
ciphertext. Keep identity, profile barrier, lock and independent rollback
witnesses outside both; no parallel writable history. Retired operator
profiles are separate and never eligible for personal migration.

| Tables and indexes (logical names) | Invariant |
| --- | --- |
| `scope`, `head`, `controls`, `floor`, `jobs` | Bind genesis, account, certified device, endpoint, role, required features, selected generation, evidence digest, roster and private tips. Preserve original controls, stream floors, pins and conflicts. |
| `input(ordinal, family, receipt, digest, wire)`, `event`, `claim`, `slot`, `witness`, `forward` | Preserve exact verified bytes and every occurrence including retries and opaque packets. Re-verify against historical controls. Record original receipt/body and first signed deposit separately. Only verified peer frames enter the reducer. Neither cached rows nor deposits confer authority. |
| `chat`, `position`, `revision`, `overlay`, `reaction`, `bridge`, `search_doc`, FTS5 | Index by full conversation order plus stable tie-breaker; separate time and author/sequence indexes. Preserve numeric bridge order, conflicts, pre-arrival tombstones and every winning source locator. Rebuild from evidence, never from FTS. |
| `direct`, `delivery`, `block`, `parent`, `frontier`, `fence`, `courier`, `holder`, `inventory` | Preserve private chain, ACKs, gap evidence, exposure limits, consent, unresolved receipts and custody independently. Private blocks never enter public inventories or backup disclosures to peers. |
| `note`, `operation`, `draft`, `bookmark`, `command`, `setting`, `file`, `folder`, `blob_ref`, `pin`, `backup`, `backup_item` | Bind drafts to exact targets; keep note dependencies, attachment references, durable jobs and ID-only backup membership. No keys or content in paths or logs. |

Use strict tables, checked lengths, foreign keys and unique constraints.
Store unsigned full-width counters as fixed-width big-endian blobs where
signed integers would truncate. Preserve optional CBOR fields exactly.
Unknown required semantics fence the affected writer; inspect authenticated
restrictions conservatively. SQL projections are disposable; signed evidence,
local-only work and monotonic proofs are not. Accept `VerifiedFrame`
directly for General; never trust an `archived` flag supplied by a caller.
Authenticate evidence at ingestion and on use. At full audit independently
replay the ordered input and compare indexes in both directions, including
omissions. A page MAC alone neither proves completeness nor detects rollback
to an older valid page. Check floors and selection before enabling writes;
unverified coverage cannot be reported as complete.

## State transitions

| State / event | Durable action before advancing |
| --- | --- |
| Locked / create | Under the existing profile lock generate a random 256-bit database key. Wrap it under a purpose-separated installation key bound to scope and random database ID. Sync the private envelope before creating encrypted pages. OS disk encryption protects the complete machine; a copy with the device secret can open the DB. |
| Locked / reopen | Open existing only, no create or fallback. Key first via the codec API with zeroizing buffers; never argv, interpolated SQL, traces or error text. Require expected cipher/version, keyed `cipher_status`, schema read and scope match. Enable and read back WAL, `synchronous=FULL`, foreign keys, memory temp store, `secure_delete=ON` and FTS5 secure-delete. Fail closed on missing support, wrong key or damage. |
| Ready / write | Serialize one writer off the UI thread. Verify originals with pure reducers. Reserve the writer with `BEGIN IMMEDIATE`. Commit inputs, reductions, overlays, FTS changes, blob references, jobs and the previous and new commitments in that transaction. Advance the independent checkpoint and applicable private/stream barriers before ACK, send or exposure. |
| Interrupted / reopen | Require the checkpoint or its single verified successor; reconcile independent anchors without lowering any floor. Fence mismatches, missing files or uncertain commits. Never recompute an absent anchor from the DB alone. Preserve first-frame and atomic block-import rules. |
| Ready / rotate | Rewrapping the same key changes only its envelope. Changing the actual DB key costs a full rewrite and spare space. Drain leases, copy to a freshly keyed generation, verify and switch as for migration; retire old files and envelope before completion. |

**First live Linux slice.** Exercise the existing peer reducers against
encrypted `input` rows, in ordinal order. Keep the independent Safe
and General signing barriers and the encrypted command file. The single
profile checkpoint commits to every private frame in order as well.
Run `lalia-peer DIR network use-sqlite` immediately after `create`,
`join` or `sign-in`, before opening chat. Repeating the command opens the
selected generation. Refuse used trial histories.
This slice replays eagerly, including on clean opens; it does not expose
staging indexes as live search results.

| State | Transition |
| --- | --- |
| Unused writer | Under the member lock require unused stream markers, no private head, no packets or competing store. Sign-in also requires its complete control checkpoint. Verify the exact head and entire journal against this endpoint and every verified control, including any adopted during sign-in. Prepare a private encrypted generation with the exact roster and a domain-separated empty input head. Verify and close before selection. |
| Interrupted preparation | Only `profile.preparing` is disposable, before it has a generation name. Under lock remove only private regular staging files from the reserved directory. Keep unrelated entries. Once renamed to `profile.install-<id>`, block legacy startup. Repeating `use-sqlite` must recheck the unused writer and authenticate that exact generation, roster and empty input before publishing. Ambiguous staging requires inspection. |
| Select | Publish the permanent profile selector. If replacing a control-only checkpoint, check again, retire the old head, sync, then retire its journal and sync. A remaining journal must still match the full control set exactly. Only then move the three synced generation files from private staging without replacement. On interruption resume only the selected generation. Refuse competing or missing pieces; never fall back to a blank writer. |
| Open | Authenticate the selected generation and every retained control against the local verified roster. A profile ahead of the database can only extend the control set. Replay the exact committed input through the ordinary peer checks before use. |
| Write | Append a packet or atomic import, or replace the retained packet set in one transaction. Bind the resulting input head and complete roster to the existing checkpoint. Require the identical chained private tip before and after public compaction. Store proofs in `controls` independently of packet compaction. |
| Close | Stop traffic, drain recall and complete pending saves. Checkpoint, close, sync and verify custody. Do not rewrite the marker. Every open verifies the whole prefix. |

**Local Notes recovery (selected writer).** Signed changes
already travel in General and local edit receipts already live in `input`.
Store recovery text in `profile.db` instead of `network.note-copy` files.
Keep one row per document, including displaced and predecessor documents.
Keep the sealed candidate and previous committed text:
the independent General signing checkpoint can be one post ahead of
`input`, so keeping only the candidate would lose the last saved text.
When continuing after an exclusion, include one optional third entry
in the same sealed row: the latest excluded committed edit and its ID.
Retain it across further writes until it applies or a newer exclusion
replaces it. Validate all three against local signed history.

| Event | Writer and visible result |
| --- | --- |
| New local edit | Read and verify the existing row. Replace it and append the encrypted edit receipt in one witnessed FULL transaction **before** publishing the General signing checkpoint. Only then proceed with the ordinary signed post. A no-op receipt leaves the row alone. |
| Interrupted | Before the transaction keep the previous pair. After it, only a verified local post can activate the candidate or its token. Recover a checkpointed original by normal replay; without it retain the previous committed text. Another interrupted edit must retain that same text. |
| Reopen or compact | Commit to ordered document keys and ciphertext digests with the existing marker. Check each body against its digest on open before advancing any marker, on replacement and on read. Public compaction and roster adoption preserve the relation. Never trust an event merely because it appears in a copy. |
| Displaced or withdrawn edit | Keep the existing private **Copy text** and recovery-only view. Never use this row to publish an edit, acknowledge an unapplied token, seed a continuation or occupy a shared slot. |
| Unusable private receipt or copy inside intact storage | Ignore the unusable item, warn without showing unverified text, retain independent verified copies and continue indexing later receipts. Resume editing from verified history automatically; never infer acceptance from a missing receipt. Preserve the Flutter draft. A failed database, digest or signing-floor check instead follows the ordinary storage fence. |

Require the feature in the selected schema so a previous SQLite reader
cannot silently revert to files. Reject competing files at selection
and reopen. Refuse older trial schemas with **Register in a new folder**;
never infer an empty recovery set from a missing table. No trial conversion.
Delete the trial file path with the legacy writer. These are local
copies, separate from Flutter's
unsubmitted drafts and from peer history sharing.

**Unsubmitted drafts.** The peer holding `ProfileLock` owns
the network checkpoint. Keep the Dart draft reducer and codec; remove
the network draft file, marker, timestamp check and second lock. The
installation scope and selected database ID replace the path and file
change time. Neither a directory rename nor an unrelated chat commit
changes a draft's identity. Paired and simulated histories are separate.

| Event | Peer and desktop boundary |
| --- | --- |
| Open | After identifying the network, read the checkpoint once on the local command pipe. Route its correlated reply before the desktop's startup queue; otherwise the first snapshot and draft read wait on one another. EOF or a malformed reply ends the read with a failure. Never include drafts in ordinary snapshots, diagnostics or network traffic. |
| Edit | The peer stores opaque bytes per exact chat or `(chat, document)`, including that target's ordered copies. Dart alone owns the UTF-8 JSON codec, including selection, reply event, post binding, edit token, base, retry proof and unknown fields. Dart rejects duplicate keys, lossy round trips, key/body disagreement and ambiguous post IDs across copies. |
| Save | With one write outstanding per window, send only changed entries and explicit removals in one local request. Verify scope and the last acknowledged draft generation on this connection. Apply the batch atomically and acknowledge only after the FULL commit and profile checkpoint. Preserve unopened targets. An obsolete request cannot clear or supersede a later edit. |
| Reopen | Verify ordered keys and entry digests under the same commitment as `note_copy`, including across roster changes and compaction. Resolve uncertain commits by the normal reopen rule. Dart reconciles against verified posts and Notes before deciding whether a copy is settled. A saved draft is neither a delivery instruction nor proof that a post failed. |
| Bad entry in intact storage | Dart warns, skips the entry and lets the next save for that target replace it. No quarantine or automatic rewrite. Recover other targets and allow new typing. Do not overwrite unsupported required fields. A database, digest or witness failure [fences the writer until verified reopen](conversation-states.md#local-history-storage). Never fall back to plaintext. |
| Managed backup | Flush the active editor and include verified private work. Resolve suppression before restoring references. Keep conflicting copies separate and strip send and automatic edit retry authority, even for a matching installation. Never import an original writer's generation as a local save acknowledgment. |

Require the feature in the selected schema. As for Notes, refuse older
trial stores and competing side files rather than merging by mtime. Test
the [desktop transitions](conversation-states.md#network-draft-checkpoint)
with a push during open, newer typing during a save, peer exit before a
reply, a lost reply after commit, and a switch with a save outstanding.
Reopen after each commit boundary and check both the recovered text and
the absence of unexpected sends.

Derive the envelope key from the installation secret with the distinct
BLAKE3 context `lalia profile database wrap`; use the existing AEAD with a
fresh nonce and canonical scope and database ID as associated data. Pass
the random database key in SQLCipher raw-key format to `sqlite3_key_v2`.
This is high-entropy key material, never a password. Neither keys nor SQL
parameters belong in diagnostics. A rollback of **all** local state,
including external witnesses, needs independent evidence to detect.

**Staging boundary.** Generate the candidate only in an empty owner-private
directory under `ProfileLock`. Use the independent selector's random database
ID, never an ID read from the candidate. The canonical associated data is
`[scope, databaseID]`. Member scope is `["member", genesis, stableAccount,
certifiedDevice, endpoint, signingKey]` from verified historical grants.
Bind those same bytes inside the encrypted `scope` row. This
identifies custody even after removal and grants no current authority.
`profile.key` and `profile.witness` use separate derivation contexts
(`lalia profile database wrap` and `lalia profile database witness`).
The initial witness selects the exact random empty head, after checkpoint,
close, file sync and directory sync. Reopen and check before returning the ID.
No failed creation authorizes reinitializing a nonempty directory. Reject
aliases, exposed files, conflicting stores and unknown required features.
Disable implicit last-close checkpointing until selection checks succeed;
never turn a rejected WAL into the new main file by closing the connection.

**First writer: roster staging.** The `Candidate` API is for isolated
migration staging. Refuse to open or stage alongside `network.json`,
`holder.json` or `peer.json`. Commit to a fresh random head and every `(control ID,
proof digest)` pair in ID order. This is the rollback set, not transmission
order or the sequence of original journal frames. Core [verifies genesis
and the parent graph](../backend/core/src/roster/verify.rs) from the set,
then puts genesis first in `controls()`; `relay_order()` follows parents.
Preserve journal occurrences separately by ordinal. Compare with the
verified roster, not just a count or the last ID.
Require exact prior proofs, including genesis; accept only set growth, not
replacement. No-op duplicates need no write. The sealed checkpoint
contains one 32-byte commitment. The encrypted `head` row carries the
last transaction's previous and expected commitments alongside its
random selection. Only the empty initial head lacks a predecessor.
No history of transactions or separate pre-commit intent. Under the lock:

| Boundary | Allowed recovery |
| --- | --- |
| Busy checkpoint or `BEGIN IMMEDIATE` | Return `WouldBlock` with the existing handle and checkpoint usable. |
| During the single FULL transaction | No partial set. A failed commit or uncertain sync fences the handle; discard it and reopen. |
| After commit, before checkpoint publication | No external effect. Reopen and fully verify the input prefix. Only accept a successor whose previous commitment equals the independent checkpoint and whose expected commitment matches the actual controls and input head. Checkpoint the WAL before advancing the marker. A missing checkpoint, unrelated branch, skipped generation or lost acknowledged WAL fails closed. |
| After replacing the witness and syncing its directory | The new selection only. A missing witness never authorizes reconstruction. |

A database exactly one verified batch ahead of its marker is
indistinguishable from an interrupted write, even if the marker came
from a file restore. Require full recovery in either case, including
when the previous marker indicated clean closure. A matching older
database and marker were already indistinguishable from the originals.

This operation on an isolated candidate has no network, private or signing
side effects. Extend the commitment and settlement checks with those
independent floors before accepting inputs affecting them.

**Staging journal evidence.** Only member candidates may copy a locked
`Log::import_prefix` for their certified endpoint and exact control set.
Freeze the roster on the first input. Pin the selected source proof and
commit the next ordinal and rolling digest of ordered, distinctly framed
control IDs and packets with each bounded batch. Recompute the digest from
the actual inserted rows before commit and from the full input on candidate
reopen. An interrupted prefix is staging only: resume by matching the source
proof and replaying the saved prefix, never by trusting a row count.
This is a one-shot snapshot: even an append to a fully copied source
requires a new candidate.

For each General occurrence authenticate the wrapping, signed inner event
and any deposit using the shared archive verifier. Index the first body
and its receipt time once, then fill an absent deposit locator once. Keep
all receipts including duplicates. Other packet families are opaque until
their own reducers run. Independently replay the locked source through
core's eager restore path, comparing every original byte, occurrence,
position and locator in both directions. Missing, extra or invalid evidence
blocks the comparison, even after a previously successful pass. No staging
cursor or successful General comparison authorizes display, forwarding,
signing, private acknowledgment or a profile switch.

The receipt time is local observation time, never the sender's timestamp.
Only the evidence is committed. Read derived events and receipts for use
inside the same audited SQLite snapshot, after bidirectional comparison
against the selected source. A past audit or valid page MAC is insufficient.
The eager General reducer and map of first bodies and deposits cost memory linear in
history; candidate reopen also scans the entire input. Both costs belong
only to migration or full audit. Live opening and bounded reads must use
incremental verification before the production switch.

**Device command history.** Preserve the [recall contract](contract.md)
and its one serialized worker. Migration inspects only the locked
member's `network.commands` with the installation's command-history key
and network genesis. Do not call the legacy worker's repairing open.
The profile source proof also binds absence or the length and digest of
the exact selected ciphertext. Treat growth, removal and replacement as a
changed snapshot, even if the visible commands are identical.

| State | Rule |
| --- | --- |
| Inspect | Reject aliases, non-private or oversized files. Authenticate a legacy sealed list or every frame of the bounded chain, including predecessors. Unpublished staging, torn tails and damaged or unsupported records require legacy recovery or an update, never an empty import. Preserve any unreadable quarantine separately, never as active commands. |
| Reduce | Share the legacy decoder and visibility rules. Keep global extensions and oldest-first row maps as exact canonical postcard bytes, including unknown fields, malformed hidden rows and explicit empty targets. Reject nonempty `requires` and lossy maps. Only visible rows count toward the newest 1,000. Never infer a missing target. |
| Stage | Within one witnessed transaction after complete input verification, store a singleton extension map even for empty history and one ordered row per retained map. Index visible ordinals only. Compare all maps and both visibility directions against independent locked replay, including omissions, before commit and on migration audit. Recheck the source before returning. Do not index command text in chat search or send it to peers. |
| Live | Only the initial correlated snapshot returns recall. Validate slash commands and exact bindings, coalesce only consecutive identical visible pairs, evict only the oldest visible row at the limit. Acknowledge after durable settlement; on uncertainty stop the worker and settle all outstanding requests once. Drain before backup, migration or shutdown. |

Carry the legacy 39 MiB file limit into SQL: the total canonical bytes
of all retained row maps (including hidden or malformed ones) and the
global map cannot exceed that bound. Count at least one byte for an
empty map. Reject overflow rather than dropping opaque state. Recall can
contain pasted secrets. Include these maps in the **encrypted** sanitized
managed backup, disclose that fact before export, and restore them only
as inert local history. Never run or resend a recalled command. Apply
suppression, erasure jobs, backup marking and deletion warnings to
command history too, including prior stores and quarantines.

**Discord carrier migration.** Keep the [bridge reduction rules](local-segments.md#bridge-reduction-at-a-cut)
but use SQL relations in the same encrypted database. Separate the cost of
each original occurrence from General admission and bridge authority.

| State | Transition |
| --- | --- |
| Copy | For every verified General Discord body, including retries, deposits and later withdrawals, record its input ordinal, event, packed payload BLAKE3 and observation charge. Bound decompression and check the signed page under the network genesis. Charge its full row count even if the scoped grant fails. A title, malformed claim or other journal input costs one. Stop a batch **before** exceeding either 4,096 observations or 4 MiB of framed input; never split a page. |
| Audit | Reinspect each offered original before duplicate substitution. Compare every carrier occurrence, digest and charge in ordinal order, including excluded claims. Neither a carrier nor a charge is a display decision. |
| Select | After position resolution, select the **first** carrier ordinal for each `event` slot with service permission, ordered by local ordinal. Check the complete selection against core's rechecked `discord_positions` mapped to first occurrences. Never use an archive upgrade as the first body. |
| Project | Authenticate that first frame and its exact payload again. Verify the page signature and scoped grant and project all rows before accepting any. Record rejection without rows on an invalid inner claim; fail on damaged outer evidence. Index every authorized revision by numeric `(guild,channel,message,first,row)` including losers and tombstones. Keep title-only pages. Store no message or attachment text in these tables. |
| Rebuild | Replace the projection atomically under the selected source and witness. Compare the complete relation in both directions with independent replay before commit and at audit. Changing controls or losing a position invalidates the old selection. No release before winner resolution, suppression, erasure and live authority checks. |

**Discord winners.** In that same transaction, fold accepted pages in
local ordinal order. Use the same pure `Message::merge` as eager `Mirror`.
Each source `(guild,channel)` has a count of distinct positions including
tombstones and the greatest title by `(observed_ms,name)` even if empty.
Keep one winner per `(message,guild,channel)`, indexed also in source
order. A collision in another source is a warning, never a merge.

| Observation | Winner transition |
| --- | --- |
| First | Store the exact projected origin, the two dispute flags and a locator `(first,row)` for a live body. Preserve signed milliseconds, nanosecond edit precision and full unsigned IDs. |
| Different authors | Set the identity dispute even when an older edit loses. An unattributed deletion alone does not imply a conflict. |
| Live edit | Later edit instant wins and clears text disputes. At the same instant resolve the prior live locator through its exact revision, admitted carrier, verified frame, digest, scoped grant and signed page. Compare origin, content and attachments; unequal text sets a dispute. Keep the earlier locator on equality. A failed required read aborts the transaction. |
| Either deleted | Clear the body locator and text dispute without fetching the prior body. Keep the greatest attribution. No later observation restores a locator, even if it changes the attribution. |
| Audit | Compare all winners, exact locators, disputes, counts and titles to a fresh eager fold. Compare all revision keys separately. Reject omissions and extra rows. Neither this offline comparison nor a tombstone completes physical cleanup of the mixed source. |

Treat author names in origins and titles in source rows as private
metadata. Apply suppression to labels as well as bodies, including for
empty sources and tombstones. Erasure of a label must cover projected
copies, signed pages and any keys that could recover it; a body-free
locator alone does not establish that the metadata is safe to release.

**Bridge window audit.** Seek at most 100 body-free positions either
side of an exclusive full `(message,guild,channel)` cursor. Within one
fixed source seek by message alone. Resolve collisions across **all**
sources, even outside the current window and on deleted positions.
Compare both directions to the ordered eager keys, including exact ties
across page boundaries. Resolve a live locator only after checking
current visibility, verify its exact revision, authenticated first frame,
scoped claim, source, row, message and origin. A tombstone needs no page
read. Recheck policy and selection after resolution, before handoff;
reject changes even when the resulting visible count is unchanged.
Apply the decoded byte budget separately from the position limit. The
offline comparison never hands out bodies or grants live authority.

**General signing floor at migration.** The source `network.general.stream`
is independent evidence, possibly the only copy of an interrupted send.
Read it privately under the source lock before and after full comparison.
Bind its digest to the exact source in staging. Distinguish missing evidence
from a file containing the installation's unused signing-key marker.

| Source evidence | Migration check |
| --- | --- |
| Missing, unreadable, aliased, damaged, changed or another writer | Fence. Never infer unused from an empty journal or repair the source during inspection. |
| Unused marker | Require no signed General input for this device. |
| Encrypted checkpoint | Verify the full frame and certified author. Require its exact occurrence in the selected journal, including the deposit if present. If absent, recover through the locked legacy writer before taking a new snapshot. |
| Verified journal | Recheck current roster, withheld witnesses, late contradictions and forks. Compare core's greatest usable `(sequence,event)` with the independent floor and all locally signed positions, including withdrawn ones. Never lower a sequence. A different usable sibling at the same sequence can cover a disqualified branch. Reconcile a lagging or different checkpoint before switching. |

Only `verify_general_floor` checks this barrier. Neither `stage_general`
nor `audit_general` establishes a signing floor.
After resolving positions, seek the certified device's greatest verified
`(sequence,event)` by the sequence index. Compare its first receipt time,
sequence and ID with the eager signing anchor in the same audited read.
Require that it covers the maximum over **all** of this device's signatures,
even after an unwitnessed successor leaves the admitted index. The exact
checkpoint occurrence may be a later deposit with a different local
receipt; it cannot replace the first receipt. An unused marker requires
both no indexed continuation and no prior signature.
This is an offline inspection gate. It must never sign, send, write the
legacy stream, or treat a valid historical signing position as authority.

**General claim indexes.** Preserve the author's exact signed header
separately from the detached body. Store unsigned sequence and depth as
eight-byte big-endian keys. Index the predecessor separately and keep
every claim in signed device order, including repeated targets, missing
targets and references to withheld positions. Do not require the target
to have arrived. A duplicate or deposit upgrade cannot replace these facts.

| Transition | Check |
| --- | --- |
| Stage | Extract the header and edges only from the verified first packet, in the same witnessed input batch. An edge is a claim, not proof of its target. |
| Audit | Compare the header to the exact signed statement from locked replay and independently verify it as a detached position. Check depth, predecessor, device, sequence and every forward and reverse edge, including omissions and extras. |
| Resolve | In increasing signed order compare contradictions with full projection. A missing target is different from an unreadable target. Follow each removal from its exact decision, stopping at a missing intermediate or a non-admitted link. Compare local and service permissions separately with eager replay. Check verified slot order and both fork groups (same device and sequence, or same device and predecessor). No grant, body exposure or forwarding follows from the index alone. |
| Classify | Reopen the authenticated first packet for each verified slot and apply current feature and device support. Compare Event vs Unsupported with replay. A missing body cannot pass this complete-packet migration gate. |

Before live adoption, persist and authenticate rejection causes, decisions
and removal paths (`generalRuns`), verified slots and both conflict groups,
and per-device high-water marks including positions with no usable slot.
Verify incremental refresh and bounded spill against this full comparison.

**Body-free General projection.** Resolve only after the complete locked
prefix matches. In a separate witnessed transaction for that same source,
store local admission, service permission, contradiction cause and slot
classification on each event. Keep unclassified inputs distinct from
classified non-slots. Record the set of reached `(decision, device,
sequence, event)` tuples, including missing links. These are claims,
so they cannot require a corresponding input or confer admission alone.

| State | Rule |
| --- | --- |
| Unresolved | No window or writer selection. Recompute from verified originals. |
| Building | Replace all decisions and removal paths atomically. Include every locally admitted position in the per-device maximum, even rejected positions. Index **only** verified slots in display, sibling and predecessor order. |
| Auditing | Verify secondary indexes and compare every value, missing and extra rows, both directions of slot traversal, group conflicts and per-device maxima with independent replay. The local maximum excludes witness-only rows; the independent signing floor still covers every original signature. |
| Reading | In that same audited transaction seek at most 100 positions strictly past the complete `(depth,event)` key in either direction. Resolve the two live fork groups at the cursor. These are positions, not rendered rows or permission to release bodies. |
| Interrupted or drift | Accept neither partial coverage nor a cached success. Rebuild from evidence or fence. Only a verified clean live selection can omit foreground full replay. |

**Incremental resolution within the frozen import.** Keep the complete
comparison above as an independent oracle. Rebuild in first-occurrence
order under one write transaction; no intermediate prefix can be served.
Use a keyed work table in the encrypted main database, not a recursive
query, an in-memory temporary table or a second storage engine. It carries
only `(depth,event)` and must be empty on inspection. Only a complete
rebuild from independently checked evidence may clear leftover work:
verify the work table's integrity first, then discard its contents in
the same transaction. Never resume an unexpected queue.

| Transition | Rule |
| --- | --- |
| Begin | Clear the previous decisions and paths. Seed every removal tip and its detached first edge, even without a packet. Keep concurrent decisions separate. |
| First occurrence | Advance the inclusive ordinal bound. Resolve only facts at or below it. Queue this event and all earlier claimants, including repeated, non-predecessor and wrong-depth claims. A later copy or deposit upgrade never changes the signed position. |
| Missing link arrives | Extend every reached exact `(device,sequence,event)` through that decision's own grant and strictly decreasing predecessor sequence. Stop on a gap, mismatch or already reached edge. Queue newly reached earlier packets for reclassification. |
| Drain | Take the least pending full key. Recheck the signed position, every available claim, both permissions and body support. Replace the cause even if invalidity is unchanged. Only a change in invalidity propagates to strictly deeper predecessor children. Resolve fork membership from the final verified indexes. |
| Finish | Compare with independent full replay, including missing edges and all late withdrawals, before committing. This work queue bounds transient cascade storage in Rust, not the separate migration oracle or transaction size. A roster change requires a new verified source. |

**Live read threat model (private Linux release).** Protect against
untrusted peers, loss of a database copy without installation keys,
corruption, interrupted commits and rollback relative to independently
retained witnesses. Trust the local user, kernel and filesystem to
preserve synced writes. A process with the installation user's access
can also read the secrets and replace the witnesses. Neither SQLCipher
nor another local digest tree would protect against that compromise.
SQLite alone owns storage and range indexes; do not maintain prefix
rollups. Replaying an authentic older page at the same page number can
escape a clean live read until audit. Do not infer absence of a
restriction or permission to reuse a sequence from an index miss.

| State | Rule |
| --- | --- |
| Migration or reopen | Reconcile the exact selection and independent barriers first. Run full integrity, evidence replay and bidirectional projection checks before enabling effects or exposing content. Cancellation leaves recovery pending. |
| Use | Verify signed originals, exact locators and current authority. Check independent floors, suppression, blocks, consent and other applicable policy before each effect or exposure. Fence on unknown policy. Release SQL reads before waiting on a consumer and invalidate affected windows on changes. |
| Damage | Withdraw affected rows and fence dependent work. Rebuild disposable projections only from independently verified evidence. Never replace a missing or higher independent anchor with database state. |
| Close | Drain work, readers and leases. Settle all barriers, checkpoint, close and sync. |

These are production gates. The isolated migration candidate checks
the entire input digest on reopen and requires independent replay for
each audited read, even after a successful close.

**Live checkpoint.** Publish only the 32-byte commitment in
`profile.witness`. Authenticate the entire plaintext under the witness key
with the exact scope and database ID as associated data. On a selected
profile only, accept an earlier trial's `commitment || 0x01` under the
same checks and full replay. Never use it to skip work. Reject every
other shape or tag.

The selector is the pair `"local_history":"sqlite"` and
`"database_id":<32 bytes>` in the role's own profile JSON, using the
same JSON byte-array representation as the genesis ID. The storage layer
checks these fields against the independently supplied generation,
rejecting a missing or duplicate field, an unexpected role marker, a
legacy store or a replaced main file. This is in addition to full profile
validation by the peer. The selector does not authorize activation.

| Boundary | Recovery |
| --- | --- |
| Acquire | Hold `ProfileLock` throughout. Verify the permanent store selector, generation, private files, sealed witness and envelope. Missing, malformed or mismatched independent evidence fences opening. |
| Verify | Require the exact database selection, independent anchors and policy before activation. Verify the entire prefix even without a WAL. Only a verified immediate successor needs marker replacement on open. |
| Drain | Reject new requests, cancel background reads, join workers and drain leases. Require no uncertain operation, and recheck selected custody, independent barriers and policy. Checkpoint `TRUNCATE`, close the final connection, sync the database and directory, and require absent SQLite sidecars. |

Creation reserves each final seal exclusively. A short or missing
initial seal leaves incomplete staging, never a usable selection.
Witness replacements reserve `.profile.witness.pending-` followed by
16 ASCII letters or digits in the locked directory. Never infer
selection from these files. Only after
verifying the database and settling the selected
witness may a reopen remove leftovers. Require a regular, unaliased,
owner-private file without following links. Remove even torn writes
in this namespace and sync removals. Preserve and report ambiguous
entries. Never sweep anonymous temporary files or other suffixes.

**Forwarding comparison.** Inside the audited source snapshot, resolve
the first signed deposit if any, otherwise the first bare packet. Compare
with the peer's locked replay in event order, checking every selected wire
byte, the signed event and author, sequence and current service position.
The peer separately restores **all** deposits into its proof reducer,
including retries, before checking eligibility. Only a verified binding
can supply the grant, handle and view. An exact-view deposit requires the
current tip. A grant requires the full binding, covered sequence, intact
manifest and applicable control frontier. Pending, quarantined, missing
or regressed proofs never cause fallback to a bare or later valid copy.
This comparison cannot send data. Recheck the current control set, source,
proofs, suppression and certified recipient again at actual release.

**Private chain at migration.** Bind the exact `network.direct-head`
ciphertext, including its presence, to the locked journal and stream
selection before staging. Check it again after inspection. An independent
tip is required even if the selected input contains no private frames.
There is no in-journal reset marker. A [fresh private selection](conversation-states.md)
archives the old chain separately and replaces **all** private frames in
one shared-journal switch, retaining the non-private records in order.
Reject a mixed chain; never search for a suffix that opens from zero.

| Selection | Migration check |
| --- | --- |
| Absent | No proof of unused state. Stop; the legacy bootstrap or recovery path must establish custody before a new snapshot. |
| Pending first frame, pending block import, or one ordinary append ahead | Stop without settlement or partial-file cleanup. Reconcile through legacy recovery under lock, then stage a fresh snapshot. Never admit the middle of an import. |
| Settled | Authenticate the device-bound sealed tip under this genesis. From zero, authenticate each type-12 ciphertext in committed input order against the previous tip and reproduce the exact final tip. A sealed zero proves an empty replacement, not initial signup. |
| Damaged, rolled back, changed, or unknown critical effect | Fence. Even a matching tip proves custody only. Require separate read-only peer replay of all private operations, signed block effects and complete import boundaries before adoption. Preserve opaque optional data. |

Inspection cannot advance a witness, activate a lane, apply a policy to
the running peer, acknowledge, dispatch or open a courier spool.

**Private frame locators.** Preserve the only copy of each original
ciphertext in `input`. In a separate witnessed transaction over that
complete source, build `private_frame(ordinal, previous)` and a singleton
`private_head(tip)`. The ordinal is the original input position, not a
private count. `previous` is the AEAD predecessor, starting at zero.
Skip controls and other packet families without advancing the chain.
Include every private operation, even optional records and duplicates.

| State | Check |
| --- | --- |
| Unstaged | Missing singleton is distinct from a verified empty chain. Never manufacture an independent tip from a locator. |
| Building | Require the device's settled external head. Authenticate each original in order, comparing the locked peer's exact private packets. No prefix publication, including at block import delimiters. |
| Auditing | Recompute from the full input, not the index. Compare every ordinal and predecessor, reject omissions and extras, and require the stored final tip to match both replay and the independent head. Recheck the frozen source. |
| Use | In the audited candidate snapshot, open only the exact type-12 input at the checked locator with its authenticated predecessor. A valid chain alone says nothing about support, block state, delivery or display. The peer must also reduce the whole private history without repair before accepting any semantic projection. |

**Private text and acceptance.** Keep the legacy JSON envelope inside
the authenticated device chain. Share its feature gate and the typed
text, delivered and displayed payloads with the peer. This is local
framing; the inner statement is still canonical signed `directText`.
The peer runs `Messages::reduce` over its independently loaded originals,
including all non-text operations and signed block effects. Require a
complete supported replay. Preserve skipped optional records and unknown
fields in the original ciphertext. Never reconstruct a frame from SQL.

| Record | Body-free projection |
| --- | --- |
| Text | Reverify historical signing grant, signature, genesis, accounts and device with core. Require local origin to match this account and certified device, mirror to come from another installation of this account, remote or courier to address this account. Resolve the other stable account from those roles. Keep the first original ordinal, receipt, origin, author revision, device, signed creation time and optional signed run, unsigned sequence and previous event. Never promote a later copy to local work. |
| Order | Index `(peer, created, event)` for display and local originals in first-occurrence order for recipient and mirror work. A position hint never orders the transcript. Preserve all position siblings. Reopen the checked original for client ID, body and retries. A restored row cannot continue a writer run. |
| Delivered | Require a preceding local event. Preserve every acceptance ordinal, event, endpoint, recorded recipient-vs-mirror role and courier flag. A mirror receipt never settles the recipient. Only the first recipient acceptance fixes the sent row's courier attribution. Never infer historical roles from current membership or materialize a cross product of events and devices. |
| Displayed | Require an earlier event in the same thread. Preserve every display mark in occurrence order. Advance by the maximum signed `(created,event)` through that point; later arrivals behind the watermark can still be unread. This mark stays local. |
| Compare | Atomically replace the facts under the same source and witness. Check all rows and indexes, including omissions and extras, against independent replay. Verify first-event facts and order against peer entries and threads, and acceptance against core outbox state for the observed destinations. Retain distinct repeated occurrences even where the reducer is idempotent. |

These facts do not grant display, network or retry authority. In
particular a missing receipt row cannot authorize a resend. Verify block
and recovery fences, current grants, suppression, independent private
tip and delivery state before any effect. Apply current restrictions
at each read, even for events admitted before the account was blocked;
never cache permission on an event. Courier charges without text
are custody only. Never add a command, block or custody charge to text
search. Do not index private bodies until the suppression gate is met.

**Private account blocks.** Keep original operations, signed sibling
views and their delimiters together in the authenticated private chain.
Project the signed decision graph separately from the installation's
baseline, recovery restrictions and in-flight gates. No block IDs or
account labels enter public exchange, text search or ordinary logs.
The two replays interpret frames independently but share core `Blocks`
for signature, graph and frontier semantics. Core tests supply the
independent graph oracle. Require a verified sibling import for every
non-local change, even one attached to an unknown optional operation.

| State | Check |
| --- | --- |
| Before upgrade | Replay the legacy set in order. Preserve the distinction between no account-block barrier, an empty replacement and verified signup. At the sole barrier require this installation's stable account and freeze any pending legacy targets. |
| Effects | Share the strict effect codec. After the barrier require an authenticated effect for every operation, including skipped optional records. Check unchanged roots. Restore each changed statement with core under the historical grant; require the declared target, ordered parents, decision ID when present, and exact before and after roots. A missing, duplicate or inconsistent decision fences the projection. |
| Graph | Store `(decision, ordinal, target, revision, device, blocked)` plus ordered parent edges and per-target maximal heads. Reference the original private frame, never another copy of the wire. Rebuild by ordinal with core and independently compare every statement, edge, frontier and final root to the peer. A concurrent maximal block wins. A later unblock clears only its observed ancestors. |
| Sibling import | Require the peer's full replay of the challenged signed view, known IDs and ordered new decisions through the exact matching end. No nested, partial or interleaved import. Publish only the resulting graph and coverage in one transaction, never an intermediate restriction or release. |
| Coverage | Preserve the exact contributor device set and classes, local legacy contribution, baseline, pending legacy blocks, effective durable blocks and recovery mode (`none`, `except` with explicit exceptions, `only` with residual targets). Compare membership in both directions, including inactive accounts. Replay original roster frontiers and reviewed returns; never infer a baseline from today's roster, an empty graph or possession of a key. |
| Use | No permission follows from the graph alone. Require independent custody and policy, including coverage and recovery fences, before effects. Preserve additional positive gates from interrupted live passes until their own release rules allow removal. Quiesce passes before selection; never turn partial coverage into an unrestricted default. |

An unavailable, corrupt or fenced projection restricts access. Keep
previously blocked accounts blocked for display, notification, sending,
delivery and acceptance until full verified replay clears them. Never
substitute an empty block set on error. When the prior restrictions
cannot be established, withhold all affected effects.

**Private courier state.** Derive these facts in private input order
in the transcript and block transaction. Compare against the complete
peer reduction before wall-clock expiry, spool cleanup or live work.
Never reconstruct a lost consent, exposure or acknowledgment from a
current route. Retain original encrypted frames for every occurrence.

| State | Migration and use |
| --- | --- |
| Settings | Share the strict legacy codec. Preserve the storage byte limit, purge intent, sending preference and sticky disclosure separately. Defaults are zero storage and no disclosed sending. A preference is not disclosure. Historical holder choices never enable sending. Do not open `network.courier` during this replay. |
| Blocked pickup | A charge requires a durably blocked sender and valid text byte count. Keep first active `(peer,event)` with original ordinal and bytes, in arrival order. Retain the newest `MAX_UNREAD` per peer for older journals, just as the peer does. Duplicate charges do not advance the queue. Clear on an effective committed unblock, never an intermediate sibling decision. No text, display position, direct acceptance or read credit follows from a charge. |
| Dispatch | Only a first local text creates work. Keep deadline and waiting eligibility separate. Join at most eight wraps per frame under the original event, courier, holder term and unsigned expiry. A new first page supersedes any unfinished plan. Keep the exact partial tail inert; no positions or release until completion. Store original body and wrap locators and digests, never regenerated parcels. |
| Exposure | On completion allocate contiguous positions from the courier's monotonic next position. Preserve sparse holes, reader, ticket, exposure range and flags. Member and holder choices share four lifetime exposures and two stored-or-uncertain slots per event. A crash never reconstructs the live first-attempt flag. |
| Result | Match a pending position and exact ticket. Stored consumes the slot; withdrawal removes advertised availability, not the exposure. Only a recorded first-attempt decline can free a slot; ordinary refusal retires one ticket. Never reuse positions. First recipient acceptance settles the event, cancels pending jobs and removes active choices, without resetting courier counters. Mirror receipts and courier custody cannot settle it. |
| Release | Recheck current writer, recipient and route, ticket and body binding, both consents where applicable, expiry, suppression, blocks and recovery fences at release. Compare the complete peer state and exact original bytes, including partial pages and inactive routes. A mismatch fences effects. Never retry archived or restored work. |

**Third-party mail stays in `network.courier`.** Keep the existing bounded
installation-sealed spool under the profile lock. The personal database
stores preferences, blocked pickup charges and the user's own dispatch
history. Its migration, startup, cleanup and closure never inspect, copy
or retire the spool. Refuse old experimental databases with spool tables
and refuse even partial operator profiles (`holder.key`, `holder.json`,
`holder.courier`, `inventory/` or `objects/`), including dangling links.

| State | Member courier transition |
| --- | --- |
| Switching | Drain transfers. Leave parcels, markers, pending files and quarantines in place. Preserve installation keys. |
| Reopening | After verified private replay, use the same courier open as before the switch. Restore authenticated groups and charges under the saved limit. Reconcile expiry, revocation and purge intent before granting credit. Damage pauses the courier, not personal history. |
| Serving | Recheck route, grants, expiry, ticket and ciphertext. Complete only the matching live position and ticket. No new delivery or receipt from migration. |

**Member-side holder contacts and General pins.** The member has two
independent stores. Removing a choice stops contact; it does not remove
an inventory or reset a pin. A holder's own `inventory/` and `objects/`
belong to a different role and cannot supply either of these stores.

| State | Transition under the member lock |
| --- | --- |
| Frozen | Enumerate `network.holders` (opaque choices) and `network.inventory` (one journal directory per holder) independently, including keys absent from the active roster or the other directory. Bind absence, sorted canonical holder keys, exact sealed lengths and hashes, and each selected journal head and prefix proof to the source. Check owner, no-follow paths, regular unaliased files and private profile ancestry. Require a committed selection under each inventory lock; refuse staging, damage, unknown entries or missing heads without checkpointing or salvaging. Recheck before selection. |
| Contact | Never interpret an old choice as consent or use a saved address. Removing an old choice invalidates staging without removing its pin. |
| Replaying | Walk each committed prefix in original ordinal order with the reader's device-secret and holder-derived scope and genesis. Preserve every tagged packet verbatim. Use the same pure `Index` verification as `Reader`, independently compare the locked replay and staged replay including every change and head. Reject unsupported, damaged or newly unverifiable evidence; do not truncate to an older valid pin. |
| Target | Only an authenticated larger signed claim starts an outstanding goal. Persist it separately from the verified pin. A partially downloaded range survives restart with its exact target. A goal alone never advances the pin. |
| Entry | Require an outstanding target and the exact next verified extension. Advance the pin with its ID, unsigned size, root and observed control tip. On reaching the target size require the exact goal, then clear it. Keep additions and retirements in order. An addition is a gap until independently admitted; neither an inventory nor a retired object establishes inner erasure. |
| Conflict | Retain all conflicting signed claims, including a whole conflicting page, or the explicit empty marker for a denied prior pin. Freeze the previous pin and any outstanding goal. Never accept later advances, contact replacement or re-designation as a reset. Fence service for this holder. |
| Audited | Compare both directions, including empty committed journals, absent choices, exact packets, conflicts and unfinished goals. Recheck independent pin/conflict floors. Reconstruct no sessions, custody counts, confirmations or transfer positions. |
| Switched | Retire only the witnessed sources after durable selection and verified new custody. No ordinary live open accepts competing stores. All opt-outs, including offline `disable-holder`, must address the selected store or report failure; removing a missing legacy file cannot certify a SQLite opt-out. |

Test a contact without an inventory, a disabled contact with a pin,
retired and lapsed keys, partial targets, forked pages, empty conflict
markers, altered evidence and omitted SQL rows. Fail a changed selection
or failed audit without changing the legacy files or serving a shorter pin.

**Safe signing floor at migration.** Freeze `network.stream` alongside
the General and private witnesses. Use the peer's locked `History::inspect`
replay for the usable anchor after withdrawals, expiry and promotion.
Independently scan the committed input for this certified device's signed
positions, even in withdrawn, held, witness and waiting records. Check
the signature and signed scope, never a pending hint or courier ID. A
signed position constrains reuse even without its body or former admission.

| Evidence | Gate |
| --- | --- |
| Missing, damaged, aliased or changed stream | Stop without repair. |
| Unused marker | Require the exact signing key, no usable anchor and no signed position for this device. |
| Checkpoint | Require the exact body-free header and original local receipt at the eager anchor. Reverify its historical grant and signature. Require a matching ordinary journal occurrence and coverage of the highest signed sequence. A waiting packet or private witness alone cannot supply this occurrence. |
| Ahead, behind or different usable sibling | Reconcile under the legacy lock before a new snapshot. Never synthesize a checkpoint or send from staging. |
| Promoted waiting packet or inactive archive | The SQL comparison applies roster cuts even where an inactive legacy archive skips them. It does not promote or expire packets. If the anchors disagree, or the promoted tip has no ordinary occurrence, require legacy reconciliation and compaction before restaging. Keep an unreconciled archive fenced. |

This linear migration check compares the anchors, not the entire sets of
withdrawals, holds and pending records. Those require separate semantic
replay. For both Safe and General, restoring a consistent older journal
**and** its independent stream can conceal a later signed sequence. No
local comparison of those two copies detects that rollback. Never use
an older backup to resume the old installation's writer.

Set `cipher_memory_security=ON` process-wide at initialization and verify
it before loading profile data. This requests allocator scrubbing and
best-effort locking, not guaranteed non-swappable memory. Compile out
SQLCipher logging (`SQLCIPHER_OMIT_LOG`); use `cipher_log_level=NONE`
on probe builds with logging support, before the first page read.

Coalesce already queued verified inputs in order up to 4,096 rows or
4 MiB of original framed input, whichever comes first, stopping before
the next ACK, send, read or exposure barrier. Never wait to fill a batch.
Keep atomic imports whole and account for them separately. One FULL WAL
commit and one checkpoint publication per batch. Measure both
amortized throughput and forced single-message barriers, including file
and directory syncs. Publish no intermediate projections.

Use `wal_autocheckpoint=1000` pages and `journal_size_limit=16777216`
bytes on writer connections. These trigger checkpointing and limit
retained space on reset, **not** growth under pinned readers. At 16 MiB
stop admitting new transactions, release outstanding read slices, drain
leases and require a successful truncating checkpoint before resuming.
Allow for one in-progress transaction over the threshold. Fence on a
stalled checkpoint rather than growing past that allowance. WAL frame
page payloads are encrypted; headers and the `-shm` wal-index expose
metadata, not body pages. Let SQLite handle sidecars; never separately
unlink or scrub them while open.

**Release creation.** Prepare, sync and reopen the encrypted generation
under lock. Publish `network.json` last with `"local_history":"sqlite"`
and the exact database ID. Test historical refusal including CLI and
recovery paths. Never dual-write or erase an ambiguous or user-owned file.

| Blob state | Transition under the writer lock |
| --- | --- |
| Staging | Stream ciphertext to a private exclusive file, verify length and hash, sync, install without replacement and sync the directory. Verify any existing target. Only then commit its reference in SQLite. |
| Referenced | Resolve exact digest and size under a lease. Missing or damaged data is incomplete, never an implicit deletion or a successful custody ACK. Pin in-flight publication, reads, exports, backup and repair. |
| Unreferenced | Commit removal and queued GC together. Recheck all live references, leases and durable pins before unlink, sync the directory, then clear the job. Repeat safely after a crash. Sweep verified orphans only after reconciling pending intents; serialize re-reference against GC. |

### Files and folders in a selected profile

Delete the `network.downloads`, `network.folder`, `network.folder-sync`
and `network.blobs` paths with the legacy writer. Store jobs and consent
in the same witnessed database. Keep the signed folder documents and
their existing verification and limits. Only ciphertext and its
verification data belong in `blobs/`.
Keep private temporary Open output separate and reap it on startup.
Neither a digest match nor a saved job grants access to bytes.

| Event | Durable transition |
| --- | --- |
| Attach | Pin the installed ciphertext until the post and cache reference are committed. Recheck the original target before signing. On restart reconcile a signing checkpoint ahead of the log before sweeping orphans. A staged file alone can never create or resend an offer. |
| Download | Keep the existing event checkpoint, private block-head binding and expected ciphertext digest and length. Commit intent before fetching. Record only synced, verified offsets; coalesce progress, not cancellation. Recheck the prefix on resume, discarding unverified tails. Never persist a live listing or its per-link transfer request. |
| Finish or restart | Recheck attempt, authority, exact card and bytes. Install as above, then replace intent with the cache reference in one commit. After an interrupted install verify an existing target against a still-authorized request before adopting it. Missing or damaged cached bytes withdraw Open and Save; retain the offer. |
| Cancel, block or remove | Stop work immediately. Retire the matching intent before reporting completion. On replay invalidate stale private intents against current signed policy before scheduling any work. Unblock cannot restart them. An authorized new **Download** starts a fresh intent. An update hold or incomplete policy only pauses eligible work. |
| Approve or follow | Commit the verified root binding, policy and approval before advertising. Store the signed follow preferences, destination identity, last hashes and local removals before relying on them. Recheck the watched root or original device's live listing on each run. Never restore filesystem consent from managed backups. |
| Stop, disable automatic publishing or unfollow | Withdraw the affected work first, even offline or with the root absent. Commit the deletion or stricter policy before success. On save failure keep it off in memory, report that the change was not saved and fence uncertain storage. Never claim an opt-out survived a failed write. Leave external copies alone. |

Require these tables in the selected schema and reject alternate stores.
Include ordered keys, signed document and job digests, references and
durable pins in the existing commitment. Recheck after crashes on either
side of install, commit, checkpoint and unlink. Exercise a late completion
after cancellation, two cards sharing bytes, a leased export during GC,
a private block across restart and a changed root during approval. See
[Files and folders](conversation-states.md#files-and-folders) for UI effects.

## Search, erasure and recovery

**Candidate text projection.** For the frozen migration source only, derive
General and native channel text from the audited `General` reducer, after
roster recheck, including the reader's retained channel view. Only actual
message rows qualify. Do not infer native targets from the outer transport,
index opaque operations or flatten Discord carriers. Use the first input
ordinal as a stable local document ID and the signed `(depth, event)` key
within the exact chat for order. Materialization is compiled only for
synthetic library tests. Production
migration must build search **last**, after verifying and applying every
suppression, erasure and private-policy input, including non-journal state.
Never copy previously deleted text into a new index, even temporarily.
On abort discard any indexed staging generation through the erasure path.

| State | Transition |
| --- | --- |
| Unindexed or drift | No search coverage. Derive a fresh projection from independently checked surviving inputs, replace external content and rebuild FTS in one transaction. On error the previous selection remains subject to audit. |
| Indexed | At migration audit compare all content, keys and locators against replay in both directions and run FTS external-content integrity checking. Neither a cached success nor a matching row count proves coverage. |
| Candidate query | Require that same verified snapshot. Compare ordered stable IDs internally against an independent scan of authoritative text for positive, negative, case-sensitive and short queries. This full replay path is an offline verification gate, not the live streaming reader. |

The full rebuild discards all postings before replacing external content;
it cannot rely on old text to identify stale terms. Commit under a fresh
witnessed selection of the same evidence. Optimize only offline, never on
an ordinary live update. This is one offline transaction
and can exceed the WAL admission threshold. Discard the temporary replay
and zeroize its document text after use. If any body in the selected chat
contains NUL, use the exact scan even for a long literal without NUL.

Use external-content FTS5 `trigram case_sensitive 1` over **only** visible
winning text with stable integer document IDs. Bind a double-quoted
literal with embedded quotes doubled, never raw query syntax. Recheck
exact UTF-8 substring, original evidence, authority and overlays on every hit.
Use ordered bounded scans for fewer than three code points, NUL or any case
without a proven complete index path. Preserve the [streaming contract](local-segments.md#scrollback-and-search):
one worker, first hit immediately, exclusive full-key resume, zero-hit progress,
per-key invalidation, cancellation via progress handler/interrupt, partial
coverage on damage. Release read transactions between slices; do not pin WAL
while waiting for the UI. No receipt from search.

**Ordered search handoff.** One scan owns a fresh generation for the exact
profile, authorized chat, query and pinned order. Keep the query in the
worker. The pure reducer receives only complete immutable order keys,
decoded byte charges and verified match, miss or unavailable decisions.
It holds at most one slice of keys, never bodies. For General and native
channels seek `search_order` by `(chat, depth, event)` with the exact chat
and unsigned big-endian depth. Start at the inclusive upper key and
continue strictly below the last **examined** key, including on a miss.
Never put a match filter or global FTS sort ahead of the slice limit on
this fallback path: a single step could then scan an entire conversation.

| State | Input and effect |
| --- | --- |
| Reading | Reject duplicate, ascending or out-of-range keys. Charge every candidate, including unavailable rows. Yield on the first hit, then at 100 hits, 1,024 candidates or 4 MiB per slice, finishing at most the current bounded record. |
| Waiting | Close the SQL cursor and read transaction before notifying the consumer. Offer only a generation, exclusive continuation and end flag. Demand with the exact offer consumes it once, even for zero hits. Stale demand cannot advance a scan. |
| Reading or waiting | Serialize intervening changes before handoff. Ignore keys above the pinned upper bound for this scan; check unvisited keys when reached. Remove a changed visited key from the pending slice and recheck it separately against current evidence, including late insertions, without rewinding. Invalidate displayed claims immediately. |
| End | Only exhaustion with complete coverage is complete. A missing row leaves sticky partial coverage; an unreadable range terminates partial. Recheck changes within the full scanned interval, including below the last key after exhaustion. |
| Cancelled | Drop buffered hits and reject further visits, demand and stale replies. Scope loss and replacement also withdraw displayed results. Interrupt SQL and check cancellation between records and before publishing. |

The migration comparison may drive all slices synchronously in its one
audited transaction, with no consumer wait or external release. Live
handoffs require a new verified read per slice and another authority and
suppression check at use. A fallback scan of derived rows alone cannot
prove completeness.

Only the projection writer changes `search_doc` and FTS. In one transaction
send the old ID and exact old text to FTS5's `delete` command **before**
changing or removing a content row. Insert each new visible winner in
both tables. Check external-content consistency with FTS5 `integrity-check`
and `rank=1`. At full audit also compare both directions against the
visible text and positions independently reduced from original evidence;
matching FTS and content tables can both be wrong. Fence index use on
disagreement and rebuild from verified survivors.

| Deletion state | Transition |
| --- | --- |
| Suppressed | Immediately revoke access and invalidate results, previews, quotes, copy, PRIMARY and caches. Commit the proof, backup warnings, FTS removal, affected identities and cleanup job together. Stop new leases and drain prior ones. |
| Pending | Replace every recoverable original, revision and repair copy with authorized body-free evidence. Retain verifiable signed positions and floors. Mixed signed pages, device-reopenable private records and surviving archive keys need explicit source rules. If those proofs are missing, remain hidden and pending. |
| Cleaning | Remove unused blobs. Enable FTS5 `secure-delete` separately from SQLite `secure_delete`; rebuild from verified survivors and optimize, check FTS integrity. Drain readers, require a successful non-busy `wal_checkpoint(TRUNCATE)`. Verify the live file, sidecars and managed staging; compact into a clean encrypted generation when needed. Repeat incomplete cleanup after restart. |
| Complete | Only after checking no live key/path recovers a deleted body. Report deletion from live history, never forensic erasure of SSD/CoW remnants, external copies or older backups. A busy checkpoint, failed sync or disk-full condition stays pending. |

**Backups.** Follow the [full-history recovery contract](local-segments.md#encrypted-managed-backups).
The [personal history proposal](personal-history.md) exchanges encrypted
messages with peers. It never sends the database or a backup file.
`VACUUM INTO` alone cannot select a different recovery key. Use a freshly
keyed encrypted destination, binding `ATTACH … KEY` parameters. Export only
verified eligible rows and independently recoverable bodies. Restrict
[sqlcipher_export](https://www.zetetic.net/sqlcipher/sqlcipher-api/#sqlcipher_export)
to an already sanitized source: it copies even FTS shadow tables. Never
copy live secrets, expired or erased bodies or rely on device-bound wrappers.
If compacting with `VACUUM INTO`, reopen the sanitized destination as
`main` under the backup key first. Include pinned
attachment bytes and recovery material, unsent DMs, notes and drafts offline.
Wrap a fresh data key under the user-held 256-bit recovery key. Derive
separate database, manifest and part keys from that data key. Sign
the encrypted manifest's scope, ordered part digests and exact snapshot.
Serialize publication with suppression. Sync, verify, register pending,
publish without replacement, sync directory and test-decrypt using the
re-entered recovery key before success. Reconcile interrupted catalog entries.
Warn at backup and deletion, mark affected backups even offline. Restore
policy, floors and suppression before bodies into fresh custody. Merge newer
work, preserve conflicting drafts, never requeue or send from restore.
After device loss isolate history until account recovery.

**Never export third-party custody.** `network.copies` (ordinary peer
history) and `network.courier`, including
parcels, tickets, metadata, quarantines and residual markers, is
installation-only. Never include it or other people's stored copies,
related blobs, indexes or inventories in a managed backup,
catalog of backed-up items or restore, even as opaque ciphertext. This
does not exclude the member's own DMs or their delivery evidence.

Reject `ATTACH`, `VACUUM INTO` and `sqlcipher_export` on ordinary profile
connections, including candidates. Build a distinct encrypted staging
database from a positive list of recoverable record types and verified
references. No default inclusion of new tables or extensions that carry
custody. Only the sanitized connection may attach a destination and run
bulk export. Check its schema and contents again on readback and restore;
test with live third-party parcels alongside owned unsent messages.

## Release gates and removal

Transferred checks from the retired storage experiments. Test paths below
are relative to `network_log::database::tests`; gates are required before
activating the SQLite writer.

| Property | Evidence or release gate |
| --- | --- |
| Whole batches, rollback and interruption | `writer` and `closure`: interrupt every publication boundary, truncate an acknowledged WAL, reject skipped checkpoints. |
| Forks, gaps, withdrawal, forwarding | `input::position`, `input::forward` and `input::floor::late_contradictions_and_unsupported_siblings_preserve_the_signed_floor`. The greatest event ID at equal sequence wins in either arrival order. Gate: compare the live writer, cold reopen and independent replay. |
| Discord carriers, revisions, quotas and ties | `input::bridge` checks first carriers, reorder, retry and atomic page admission. Gate: reject unknown required semantics at every layer, skip missing bodies under suppression and cancel outstanding reads on authority change. |
| Windows, literal matches and cancellation | `input::search`, `input::position::verified_siblings_straddle_the_same_depth_window_boundary` and the legacy `discord::storage` oracle. Gate: prove live SQLite results and cancellation against independent replay. |
| Erasure | Gate: remove every revision, preview, key and recoverable source, including mixed pages. Verify after interruption and reopen, including search and copy. |
| Third-party mail | `closure::member_spool_stays_independent_of_selection_and_closure` checks isolation. Gate: reopen a **selected** SQLite profile with existing `network.courier` groups, serve them, verify quota and expiry, then prove absence from managed backup, catalog and fresh restore while an owned unsent DM survives. |

* Run synthetic Hegel traces against independent replay at each commit and
  reopen. Inject failure before/after every witness sync, DB commit, WAL
  checkpoint, rename, blob install/unlink, GC, backup and restore. Check
  rollback, lost ACKs, active readers, missing keys, corrupt pages, disk full,
  concurrent deletion, historical refusal, offline restore and zero resend.
  Test Dart and Bombadil cancellation, stale hits, progress and recovery.
* First measure encrypted open and first match against a 10 ms target
  separately from full scans and UI work. Then compare the
  [million-message synthetic baseline](storage.md) with identical
  cold/warm runs, no global cache drops. Measure preparation, usable UI,
  writer readiness, first verified window, middle/old seeks, RSS, DB/WAL/FTS
  sizes, edit/delete and checkpoint costs. Time first displayed hit and
  complete search for sparse, common, Unicode, short and absent literals.
  Compare ordered IDs and coverage to the generator; inspect query plans,
  cancellation and concurrent scroll. No timing assertions or private data.
* Keep `backend/core`, profile locking and historical refusal,
  peer `network/general/import.rs` verification,
  eager replay oracles, synthetic generators, protocol and UI tests.
  Port the causal, admission, forwarding and crash properties first.
* The segmented page tree, KEK rotation and Discord checkpoint experiment
  are retired. Keep refusing orphaned `network.local` entries. For
  `network_peers` run `--ignored --exact local_history::historical_writers_refuse_sqlite_profiles`
  with `LALIA_PRE_REACTION_PEER` (`223eb809`), `LALIA_LEVEL_2_PEER`
  (`d660bd18`) and `LALIA_PRE_SEGMENT_PEER` (`b724e3c4`). Each reader
  must refuse its own marked profile before touching even a repairable
  damaged journal, beside a partial or complete SQLCipher store, and
  after journal retirement. Repeat with fresh SQLite registration.
* Replace `network/storage_trial.rs`,
  `network/storage_search.rs` and `storage-trial` only after transferring the
  benchmark oracle and release exclusion tests. Keep refusal of old fixture
  profiles. No fixture becomes an automatic migration source.
