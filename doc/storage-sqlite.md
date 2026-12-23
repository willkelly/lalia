# Local storage: encrypted SQLite and ciphertext blobs

**Release decision.** Register creates only encrypted SQLite profiles.
After the [production gates](#release-gates-and-removal), delete the
legacy journal and its side-file paths. There is no `use-sqlite` or trial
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
0.3.0, `fallible-streaming-iterator` 0.1.9, `hashlink` 0.12.2 (for `cache`,
which keeps statements prepared) and build dependency `vcpkg` 0.2.15 (MIT
or Apache-2.0). Disable defaults on rusqlite; test `sqlcipher`,
`modern_sqlite` (pre-generated codec bindings), `codec`, `hooks` and `cache`.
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
| Locked / reopen | Open existing only, no create or fallback. Key first via the codec API with zeroizing buffers; never argv, interpolated SQL, traces or error text. Require expected cipher/version, keyed `cipher_status`, 4 KiB pages, schema read and scope match. Enable and read back WAL, `synchronous=FULL`, foreign keys, memory temp store, `secure_delete=ON` and FTS5 secure-delete. Fail closed on missing support, wrong key or damage. |
| Clean interactive reopen | Require the exact settled witness, no WAL or SHM, and current General access. Synchronously verify the selected generation, controls, full packet prefix, note copies, settings, drafts, command maps, suppression proofs, custody masks and damage marks. Replay chat and check signing barriers before enabling sends. Until publication show “Preparing Discord history” and issue no generation, windows, fills, leases or confirmations. Check cold bodies at first use. |
| Offline open, recovery or interrupted settlement | Also verify all detached bindings, body digests and indexes synchronously before advancing a witness. A missing or changed body behind an intact binding is local damage, including during recovery. Never use the interactive shortcut for a pending successor, stale sidecars or lost General access. |
| Structural failure | A broken witness, control proof, presence chain, binding root, damage record or database integrity check suspends writes to this generation. Enter the recovery choice below. Never reset the witness in place. |
| Ready / write | Serialize one writer off the UI thread. Verify originals with pure reducers. Reserve the writer with `BEGIN IMMEDIATE`. Commit inputs, reductions, overlays, FTS changes, blob references, jobs and the previous and new commitments in that transaction. Advance the independent checkpoint and applicable private/stream barriers before ACK, send or exposure. |
| Interrupted / reopen | Require the checkpoint or its single verified successor; reconcile independent anchors without lowering any floor. Fence mismatches, missing files or uncertain commits. Never recompute an absent anchor from the DB alone. Preserve first-frame and atomic block-import rules. |
| Ready / rotate | Rewrapping the same key changes only its envelope. Changing the actual DB key costs a full rewrite and spare space. Drain leases, copy to a freshly keyed generation, verify and switch as for migration; retire old files and envelope before completion. |

### Bounded restart (v0.1 design)

The clean interactive transition above is an intermediate measurement.
Replace both its packet walk and the second General replay in the
Discord cut. Keep **one** verified reduction in the selected database.
The read-only pilot measured a useful latency target but could neither
extend a live view nor handle edits, missing parts or removals.

**Launch targets, not measured results.** On the million-message fixture
allow 100 ms from backend start to the focused pane's first verified,
writable window, then at most 100 ms per additional visible pane. Record
each absolute time too; measure first snapshot, first writable Flutter
frame and an actual send separately. Exercise two restored panes (General
and a large Discord source), both focus orders, a long unread gap and
one unavailable source. Aim for the remaining chats to be ready within
one second in the background. Keep the wider budget of five plain SQLite
scans (about 1.49 s here) for comparison, not as a foreground allowance.

| Pane state | Transition |
| --- | --- |
| Save layout | Checkpoint pane order, focus, exact chat identity, scroll anchor and last-read position locally. These are hints, never evidence of access, ordering or a read receipt. Use `#general` when no layout was saved. |
| Restore | Schedule the focused visible pane first, then every other visible pane, sharing identical reads. Restore the saved viewport and one or two pages of scrollback. For catch-up put the last-read row at the bottom of the first page and continue toward newest in bounded pages. A missing anchor seeks a verified neighbour; never substitute a different source. |
| Verify a window | Check its witnessed chat checkpoint and covered suffix, range boundaries, current policy, revisions, suppression and original locators. Recheck the requested originals, signatures and grants. Bound work by visible pages plus tail, independent of chat length or unread count. No full replica scan on this path. |
| Enable Send | Require the selected writer, verified common controls and policy, current grant, verified local sequence and causal heads, retry state and independent signing floor as well as the verified window. A window by itself cannot authorize signing. Keep the existing hold or integrity gate on shared authority failure. |
| Nonclosed history | A fork, missing ancestor, disputed grant or unwitnessed post after removal may permanently prevent a closed signing tree. A witnessed viewport from the full reducer may restore display alone. Complete ordinary replay to enable ordinary signing; never wait for the history to become closed. |
| Composer during reconciliation | Keep the composer editable. On explicit Send retain the exact draft, destination and retry ID locally as “Sending after check”. Sign only after reconciliation and all normal checks succeed for that submission. Keep later typing separate. Failed checks leave the text available; a recovery hold never queues automatic sends. |
| Scroll or switch | Promote the requested range ahead of background work. Until verified, show loading in that range, never apparent absence or unchecked rows. A slow, damaged or unsupported pane cannot delay independently verified panes or Safe sends. |
| Background | After the first writable frame, finish other ranges, audits and search outside the writer. Replay originals as oracle and fallback. Catch up to concurrent admissions and check selection, controls and head again before publication; discard stale work. Keep unaffected panes interactive during fallback. |

The current intermediate handoff below **does not** meet this contract:
it opens every General original before writer activation. A bounded
foreground needs a compact witnessed window and writer checkpoint,
including proof of absence for negative lookups. A SQL locator index
alone cannot prove that a newer row or a delete was not omitted.

The signing gate shares the first-window budget. Replace the local
maximum accumulated in General `remember` and Safe's full projection in
`signing_anchor` with witnessed, per-device highest signed sequences,
usable heads and conflict state. Check the independent stream checkpoint
against those positions, including header-only Safe entries. The common
cost may depend on controls and the verified tail, not on past sends.
Never infer an unused key from an empty pane or a missing checkpoint.

| General signing state | Inputs to the existing signing rules |
| --- | --- |
| Closed verified run | Keep the latest position and client-ID lookup per device. Supply the signer with every device tip, the addressed event if present and the local retry candidate, deduplicated in original order. Check the local maximum independently against all held signed positions. Do not infer retries from a matching ID alone. |
| Repeated ID, unobservable depth, unresolved, withheld or disputed run | Use the complete projection and original retry rules, including unsupported reservations and competing siblings. A late predecessor, changed roster or non-extending arrival invalidates the fast view. |
| Missing lookup state | Rebuild from verified inputs. A partial window is never a signing view. |

**Bounded General lookups.** The selection commits one optional ordered
map root alongside the admissions and input heads. SQL holds blocks by
level and inclusive lower bound. Each internal block commits every child
boundary and digest; leaves commit complete sorted keys and locators.
The root covers the entire key space, including the empty left interval.
Verify a block against its parent before choosing the next interval.
An empty lookup is evidence only after descending to the expected leaf.
For a page, visit consecutive intervals from the inclusive anchor back to
the limit or the authenticated beginning. SQL never decides where to stop.

| Input | Change inside the packet transaction |
| --- | --- |
| Empty prefix | Start empty only at the initial input head. Bind the semantics through the required schema and the controls through the same witness. A missing root at a nonempty prefix means unavailable. |
| Supported, active General post | Check its original, device predecessor and every observation against the witnessed positions. Retain the first event locator, writer tip and local device's client IDs, plus an ordered timeline locator for General messages. Split full blocks, changing only search paths. |
| Duplicate occurrence | Verify the occurrence; do not advance a writer or duplicate a message. |
| Opaque signed post | Preserve its verified position and an unsupported timeline placeholder. Never expose its body or invent a retry ID. Known operations disabled by current controls keep their original namespace, timeline and client ID, but cannot retry as supported posts. |
| Witnessed removal | Only a complete replay under the new roster can establish historical positions. Require the exact removal run for every former grant, and check each reopened tip against the controls. Do not infer a live grant. Newly arriving former-grant posts require replay. |
| Missing exact claim | Withhold the entire root, including signing and retry lookups. Keep its last verified state private in the locked writer. Park at most 64 distinct early posts by the first missing exact claim. Each matching arrival wakes only its dependents; check **all** claims and the current predecessor again before insertion. |
| Closing a gap | Fold parked positions and new arrivals in bounded maintenance turns. Keep the earliest locator on duplicate delivery. Publish only with no outstanding dependencies, at both current heads. If nothing is ready, wait for new input. A restart loses private work and falls back to ordinary verification. |
| Overflow, fork, uncertain authority, incompatible controls or lost admissions | Discard private work; use full replay. No negative answer, display right or signing authority follows from an unavailable map. |
| Read | Verify selection and exact coverage, then match original ordinal and digest, inner and deposit signatures, position, kind and current grant. A verified position alone is neither a display decision nor a signing barrier. A changed witness or sidecars retire pre-writer evidence. Close that connection before activating the writer. |
| Writer | Reopen each writer tip, require the local one to match the independent stream file byte for byte (or the exact unused-key marker with no local tip). On submit look up the actual client ID under the current selection. Repeated IDs require ordinary replay. |
| Compatible control extension | After comparing all old receipts, require survival of previously active grants and every exact removal path (tip, decision and admitted grants) for devices in the map. Authenticate a WRITER miss before treating a changed device as absent. The map records position and kind, never feature support. Recheck support on every read. Discord windows remain bound to their old roster tip. |
| Changed parser | Bind the block digest to the set of understood header requirements and typed body extensions. A different parser must not supply a timeline row or prove a retry miss using an older interpretation. Rebuild from the original signed bytes. |
| Lost authority or stale block | Drop the map. Restore it only from a complete, rechecked room in causal order, under the same input head. A stale derived block during append drops the map without losing the accepted post. Packet or disk errors propagate. |
| Anchored viewport | End the first page at the exact `(depth,event)`. To continue, verify that same key then read strictly after it, including any higher sibling at the same depth. Authenticate both boundary flags. Missing anchors ask replay to locate the nearest visible neighbour. |
| Addressed submission | For a reply or native post reopen the target by event ID, in addition to the writer tips and retry. Require active permission or an exact witness reachable in the signing room. Missing or unavailable addresses and longer witness chains require replay. The ordinary signer checks the target kind, authority and depth. |

Pack 46 fixed entries per block (3,726 payload bytes, fitting a 4 KiB
SQLCipher table leaf with its key and row header). Use a rowid table:
the index leaf in a `WITHOUT ROWID` table spills to overflow pages at
a much smaller payload. A flat directory would require
rewriting every boundary for a single retry-key insertion. A Bao proof
over one sorted byte stream would likewise shift the suffix on insert.
Here only the affected paths split, with at most 128 changed blocks
plus one path staged before spilling into the unpublished transaction.

**Disposable pane repair.** A complete room is usable without the pane
map. Never repair it synchronously in the launch or packet paths.

| Transition | Writer and worker |
| --- | --- |
| Full interactive fallback | Hand off the verified room immediately. Schedule maintenance after chat is active only for an absent root or an authenticated lookup that detected a stale block. Do not traverse a healthy tree. |
| Absent or stale tree | Withdraw a stale root under witness before starting. Freeze the input head, roster and admissions together. Reopen batches of up to 256 originals, stopping after 256 KiB, releasing the WAL reader between batches. Compare the whole prefix and receipts to the frozen heads before using any locator. Require the complete causal projection. Bulk sort keys and pack blocks bottom up. |
| WAL pressure | Interrupt any Discord audit before excluding read transactions for the checkpoint. Wait for at most the current maintenance batch, never a queued audit or CPU-only packing. Resume the scan at its next ordinal. Closing or replacing the writer interrupts both jobs before joining the worker. |
| Stage | Only the locked writer may install batches. Require the same source and roster and no selected map. Clear old boundaries, then install new blocks, up to 64 per command-loop turn. With no published root, interruption leaves only unreachable blocks. Share the foreground WAL barrier; a queued or active audit cannot starve staging. |
| Append during repair | From the packed prefix, stop a turn after 256 KiB or 256 originals, whichever comes first, charging at least 8 KiB per General frame including each reawakened reference. Advance the input digest and General admissions independently, extending only the private tree with ordinary predecessor, claim and retry checks. Never publish the prefix alone. |
| Safe expiry during repair | During the existing verified compaction walk, match the reader's scanned and frozen input heads against exact prefixes. Translate both to those same prefixes with Safe records removed, preserving all other ordinals and the admissions chain. Serialize this translation with each read batch through commit. A parked or staged job retains the same work. Process the new Safe suffix like any other append. A mismatched prefix abandons the disposable job. |
| Publish | Require exact equality with **both** current heads before publishing under the independent witness. A replacement, changed roster, unprovable tail or missing admissions discards the job. A staging error cannot unselect the writer. Disk I/O, selection and post-commit witness failures retain their normal handling. |
| Missing claim after restart or overflow | Discard the incomplete sort and keep one exact missing head as a wake condition only. Check the tail since the frozen prefix in bounded turns, then watch verified appends. Only its arrival requests another scan. Never publish a tree on the strength of that wake. A fork or disallowed grant does not install a wake. |
| Reschedule | Signal on a newly failed proof, withdrawal, rebind, replacement or resumed writer. Report rebuilding while active alongside other warnings. An unsupported room, cancelled job or space refusal is not a reason to loop. |

Repair working set and trust boundaries:

| State | Required transition |
| --- | --- |
| Start a scan | Create a private disposable SQLCipher file in the locked profile, with its own fresh random key, secure deletion, no journal and a 16 MiB page cache. Reserve 64 MiB for chat and limit scratch to half the remaining available bytes, leaving room to stage its packed blocks. Recheck the reserve before each staging turn. Unlink before filling. Never attach it to the profile or resume it after a crash. |
| Read a batch | Keep the same packet and receipt comparisons. Verify originals, including their current interpretation. Insert each exact device position once; reject a conflicting event at the same sequence. Keep the first occurrence on duplicate delivery. |
| Check closure | Require a matching verified head for every exact predecessor and observation, including depth. Require active permission or follow exact witnessed runs under this roster. Never release a partially reduced result. |
| Order and pack | Stream sorted keys from the private database. Authenticate completeness independently of the SQL query plan: the scratch key is unique to this run, rows are insert-only, and a strictly ordered walk must account for every inserted entry. Coalesce repeated client IDs as ambiguous. Keep a partial block per level and spill completed blocks. |
| Handoff | Stage at most 64 blocks per writer turn. A missing, changed or reordered block cannot supply a proof. Finish only at the root derived by the worker and both witnessed heads. Release the temporary database on completion, interruption or refusal. |

Linux uses unlink while open. A Windows port needs share-delete and
delete-on-close on the private handle, with reserved-name cleanup on
reopen. If private disposal is unavailable, decline optional repair
before filling the file; do not suspend chat or repeatedly reschedule.

`million_general_repair` signs and seals one million synthetic local
General posts out of order to force fallback.
With 46-entry blocks, before adding event-address lookups and bounded
cleanup of abandoned rows, the background recheck and pack took 27.398 s,
33.776 s including publication. The 1,042 writer turns took 5.00/15.35/
194.94 ms median/p95/max with the ordinary 16 MiB WAL threshold. After
close (1,258,758,144 bytes), checking the independent signing floor, tip
and latest 100 originals took 24.50 ms first, 20.53 ms warm. No eviction
request, UI, delivery or concurrent writes. Maintenance now drains at
1 MiB in a separate turn to reduce foreground stalls.

With event addresses and the smaller drain, a run with 211 concurrent
durable sends took 30.62 s to read and pack, 42.84 s through publication.
Median/p95/max in ms: 1,777 maintenance turns 5.52/10.77/44.12, 100 sends
during the read 5.80/8.07/16.39, 111 during staging 5.85/12.65/28.11,
and the latter including their preceding maintenance turn 11.02/24.53/45.94.
The closed database was 1,355,325,440 bytes. First/warm evidence including
the latest 100 originals was 35.32/31.69 ms. The process high-water mark
was 4,019,276 KiB including fixture generation. The subsequent per-table
measurement failed on the SQLCipher page-size query; the probe now uses
the cipher's text-valued pragma and records RSS by phase.

The corrected pre-scratch run passed, including the two reopens and
transactional page accounting. Of 1,355,325,440 bytes, input occupied
684,564,480, locators 293,388,288 and pane blocks 377,024,512, including
indexes. RSS in KiB: full synthetic room 2,071,952, after dropping it
1,954,888, after packing 3,587,856, after publication 3,587,920. Peak
4,020,364 was 1.97 GiB above the pre-repair sample. Read and pack took
31.05 s, publication 46.43 s cumulative. Median/p95/max in ms: 1,777
writer turns 7.53/11.19/357.67, 100 sends during read 5.58/7.92/8.66,
111 during staging 7.49/9.71/41.54. First/warm General evidence took
41.59/39.85 ms. No Flutter, network or eviction request.

The first SQLCipher scratch run (before the reserve and temporary-size
probe) used a bounded fixture signer. Generating the million signed
posts took 971.70 s. RSS in KiB: 27,356 before repair, 48,076 after
packing, 47,884 after publication. The highest sampled process HWM,
48,076 KiB, was 20.23 MiB above pre-repair. Reading and packing took
283.08 s, 302.09 s through publication. Median/p95/max in ms: 1,750
writer turns 6.94/11.30/**3,571.69**, 100 sends during read
5.48/9.07/9.78, 116 during staging 6.44/12.26/20.57, including their
preceding turn 14.07/20.85/83.24. Sampling every fifteenth turn missed
the worst stall. Both reopens matched all 100 expected posts and the
1,000,216th signing position, in 27.02/24.98 ms. The 1,355,358,208-byte
profile contained 377,057,280 bytes of blocks, 293,388,288 of locators
and 684,564,480 of input including indexes. This measures storage only.

The instrumented rerun (shared machine, other builds overlapped) reset
the fixture signer every 25 posts. Generation took 416.16 s. Of 463.48 s
scanning, 257.90 s was spent inserting scratch rows. The other 205.58 s
includes reads, decryption and verification. Packing added 13.93 s, with
850,427,904 logical scratch bytes at handoff. RSS in KiB: 24,992 before
repair, 46,060 packed, 45,812 published. Total repair: 497.50 s. Median,
p95 and maximum in ms: 1,750 turns 8.78/15.67/**1,204.65**, read sends
12.55/17.08/22.67, staging sends 8.55/17.90/373.05, including their
preceding turn 18.51/33.22/**1,219.98**. Turn 60 was staging to staging
with a 613,912-byte WAL, not a checkpoint or scratch disposal. The last
staging turn including the first tail batch took 140.94 ms. Later tail
batches took 64.63–91.98 ms. This does not identify the cause of the
earlier 3.57 s stall. Both reopens matched in 33.53/31.71 ms.

**Scan yardstick.** `TMPDIR=<session scratch> python3 tool/storage-scan.py
<absolute path to libsqlcipher.so>` creates separate synthetic databases,
reopens each and times three warm `SELECT sum(length(payload))` passes
over one million random 540-byte blobs. This counts SQLite page reads,
not delivery of a million values to the caller. No mmap; raw random keys,
page authentication enabled for all cipher runs. Machine load and OS
residency uncontrolled. One local run:

| Engine | Page bytes | HMAC | File bytes | Median seconds |
| --- | ---: | --- | ---: | ---: |
| SQLite 3.39.3 | 4096 | — | 586,620,928 | 0.2974 |
| SQLCipher 4.22 | 4096 | SHA512 | 586,653,696 | 1.3323 |
| SQLCipher 4.22 | 4096 | SHA256 | 586,653,696 | 0.8777 |
| SQLCipher 4.22 | 16384 | SHA512 | 565,362,688 | 0.8660 |
| SQLCipher 4.22 | 16384 | SHA256 | 565,362,688 | 0.5235 |

| State | Transition |
| --- | --- |
| Fresh | In the initial witnessed transaction bind the empty reduction to this selection, the supported semantics, verified roster tip and exact covered `input_head` (source, exclusive ordinal, ordered digest). Empty is valid only at the actual empty head. |
| Admit | Verify each original, including a retry. Advance the same pure reducers used by full replay. Stage changed state, exact input locators, new covered head and roots with the packet commit. Unchanged families retain their roots. Never publish staged results before independent witness settlement. |
| Ordinary extension | Extend the affected family's ordered BLAKE3 digest. One text send or 64-slot carrier must not enumerate the prior prefix, encode an entire snapshot or introduce a second sync. A fill, receipt, block batch, expiry or suppression changes the corresponding state in its own existing transaction. |
| Clean restart | Check lock, files, exact settled witness and selection, controls, current roster tip, required semantics, roots and independent writer floors before serving. Stream-check the compact state, not the original history. Check any suffix from the covered head to the witnessed input head **before** use; normally empty. An interrupted send recovered from a signing barrier goes through ordinary admission. |
| Read or hand off | Authenticate the requested range, including its boundaries and any empty result. Match original bytes to the committed locator before use. Recheck signatures and scope on released evidence and current audience at handoff. Never restore a cached permission, live lease, connection, network receipt or unwrapped key from disk. |
| Discord preparation | Use the same authenticated General positions, first locators and claims. Open source counts, title references and requested revision ranges from the checkpoint. Gate missing and suppressed slots before fetching bodies. No second replay of every carrier. A pending delete keeps its gate until witnessed settlement. |
| Roster change, backfill or unresolved dependency | Re-evaluate affected claims and all dependent positions. If the affected closure cannot be established, withdraw the affected reduction and run authoritative replay before publishing a replacement. Never extend a disputed tip as a clean successor. |
| Compaction | In the replacing transaction prove exact non-Safe subsequence preservation and rebind all affected ordinals. No old root may address the new input by coincidence. |
| Recovery | WAL/SHM, lagging witness, offline inspection, missing derived state, unsupported checkpoint semantics or incompatible roster require authoritative replay. Never use a derived page to repair original evidence. Reject unknown required input semantics. A verified source can regenerate a disposable reduction; an integrity or witness mismatch suspends writes, never a silent empty start. |

**Minimum retained state.** General and native channels share the same
positions, verified device tips, dependency and fork claims, display
order, first body and deposit locators, client IDs, receipts and grant
references. Retain the Safe expiry and pending sets, DM chain tip, block
frontier, pending delivery and custody facts. Keep derived note, calendar
and reaction state with their source positions. Discord retains ordered
source keys, all revision locators, aliases, title, gap and suppression
state. No copied attachments or permanently recoverable deleted bodies.

**Visible Discord evidence.** The writer can retain the exact bounded
slice requested for the next open from a settled cut. Store no bodies.
This is a display input only: never install it as a cut or use it to
serve, search, sign, suppress, repair or confirm custody.

| Transition | Required evidence |
| --- | --- |
| Checkpoint visible panes | Only the current settled cut, after pending damage is witnessed. Skip an ineligible reader, changed cut or absent anchor. For each requested source and inclusive anchor, take at most 100 ordered keys, with exact boundary flags and count. Keep tombstones and hidden keys, global collision status and **every** distinct signed revision, including gaps and all newest title ties. Skip a pane over 256 references rather than truncating the set. |
| Clean open | Require the same profile, roster, input head, admissions, suppression and custody roots. Check the window directory and requested chunks under the same ordered map as General. A different anchor, missing record or unavailable proof requires normal replay for that pane. |
| Display | Reopen each distinct carrier by ordinal and digest. Check its original signature, current collector authority, source, slot and message. Use the same revision reducer as the settled reader. Honour witnessed damage, and defer newly damaged bodies to the ordinary repair path before publishing. Never fall back to a superseded edit. |
| Change or interruption | Replacement, new input, control changes, settlement or custody changes invalidate old evidence. An unclean open takes the strict path. Keep loading a missing pane independently of healthy panes. |

**Why authenticate the logical state?** Someone able to replace profile
files without knowing the key can replay a saved page. SQLCipher
authenticates a physical page at its page number. An older valid image
of that same page can omit a newer edit or suppression while leaving
a current head elsewhere. Verify each compact relation in primary-key
order against its witnessed BLAKE3 digest before trusting it, including
an empty result. Do not consult unverified secondary indexes for absence.
The [flat scan probe](storage.md#checkpoint-scan-budget) leaves room for
this check without a tree. If measured reads eventually need independent
range verification, evaluate the existing Bao outboard format first.

**Packet locators.** `packetLocators` requires each step of `input_head`
to commit the prior digest, ordinal, control flag, first byte and BLAKE3
of the complete original (including that byte). A selected profile has
one `packet_locator` per occurrence. There is no second root or independent
cursor to advance. The original stream and the compact stream must each
reproduce the same witnessed head. Candidate imports retain their own
control frames and do not use the selected-profile index.

| Event | Transition |
| --- | --- |
| Append | Insert both rows and check the newly written suffix against the proposed head in the packet transaction. |
| First Discord read after a clean open | From the verified compact stream retain only General post and deposit locators. Match each requested original to its locator before opening it. Apply the authoritative suffix from the covered head through the reader's snapshot, then the ordinary live suffix at publication. |
| Replacement or new controls | Discard the initial cut. A complete replacement regenerates the locators at their new ordinals. |
| Compact Safe in a selected profile | `sparseInputs` permits gaps only as committed by the ordered input head. The peer supplies only replacement Safe records. Verify the old head and compute the non-Safe head from the originals at their **unchanged** ordinals. Delete only Safe originals and their locators, verify the surviving locator chain, then append and check the new Safe suffix. Never re-sign or reindex a General post for expiry. A mismatch rolls back and fences the writer. |
| Read a sparse prefix | The ordinal is an address, not a row count. Bind each actual ordinal, in strictly increasing order, and the exclusive end (one past the last survivor, zero if empty). Removing or inserting even one row, including in a gap, changes the commitment. Rebuild preserves addresses when copying a verified prefix. |
| Index damage | Refuse missing, extra, changed or reordered locators. Reconstruct only from originals that reproduce the old witnessed head, then bind them to the new generation. |

Locators prove occurrence, not signature or permission. Until a family
has a verified admission checkpoint, replay its originals. In particular
the startup integrity check still covers the packet bytes before opening
the writer.

**General admission boundary.** The caller supplies a root from the
independent witness, never a digest computed from the rows it is about
to read. This is a local database operation, not a peer wire format.

| Event | Transition |
| --- | --- |
| Verified input | Only after the inner signature, certified signer, body commitment and optional outer deposit verify, fold the checked event, signer, inner bytes, receipt time and the driver's locator/binding digest into an ordered BLAKE3 chain. Include every retry. |
| Clean open | Core creates a private room, matches the original inner bytes, historical grant, occurrence and retained position to the independent root and rechecks the roster. No partial room, post or header escapes. Reject a different root, including a truncated or extended prefix. |
| Interactive handoff | During pre-writer verification consume each checked General occurrence once, retaining its event, binding and original locator instead of a second copy of the sealed packet. Keep the remaining inputs in order for their own readers. Release the private room and these inputs together only on a matching selection, input head and roster. On an incompatible reduction discard the whole handoff and replay all originals. |
| Later original lookup | Read the exact ordinal and verify the digest before using any sealed bytes. Keep first-occurrence order for the feed and Discord; only the first archived occurrence can upgrade a bare forwarding record. Safe expiry leaves these addresses unchanged. A full-disk reopen discards them. |
| Restore a sender grant | Only after verifying the entire chain, use the binding on that exact sealed occurrence. Open its local epoch wrap only to check a previously unseen, available grant. Drop the key after checking the grant. For every later deposit check the complete binding, view and sequence range again. Missing or pending grants constrain the writer even when no wrap is opened. The Discord audit needs no epoch keys. |
| Retained General and native order | `generalPositions` binds the creation time, membership, device, depth, sequence, event and every exact claimed head (including the predecessor) to each admission. Only the verifier emits these facts. Use the same complete-run checks as a live extension to restore display order and tips; any unresolved claim, withheld event, missing body or fork requires the full projection. A later contradiction withdraws the shortcut. |
| Support changes | Never bind an old reader's decision about opacity. Re-evaluate required features and message kind with the current parser. After receipt verification, discard a failed restore and replay the original prefix from the beginning, including for the background audit. Propagate disk and cancellation errors. |
| Live roster extension | Withdraw the old Discord cut. If the previous in-memory roster matches the selected controls, the conversation is unchanged and all historical author grants survive, verify the compact locator and admission chains under the old tip. Fold only those immutable receipts under the new tip in the same transaction as the controls. Never carry forward visibility, supported kinds, delivery rights or a projection. Reject damaged chains. For an interrupted adoption or incompatible history reindex from the originals. |
| Missing coverage, incompatible roster or semantics | Replay original signed records. Never issue a checkpoint for an unverified occurrence, or infer a grant from an event ID. |
| Incoming, tail or release | No witness shortcut. Require full authentication and current delivery checks. |

`generalAdmissions` adds a nullable `head.admissions` to the same
selection commitment as the covered input head. Each checked General
locator stores a 32-byte receipt, the retained position and the optional
signed deposit binding (device, controls, handle and optional grant).
The receipt covers the checked post and local receipt time. Its reference
covers the ordinal, original digest and binding. Check this
compact chain before opening the writer so an exchanged receipt reaches
the recovery choice. Core independently recomputes every receipt when
opening the room. Only then may the peer use freshly unwrapped epoch keys
to restore grants, including quarantine and missing-proof constraints.
An unverifiable occurrence makes the root null and forces ordinary replay
until reindexing from originals on complete replacement, recovery or
control change. Safe expiry does not regenerate admissions.
This intermediate step still opens the original content wraps for the signed
records and body bytes. It reuses checked positions independently
of how this reader interprets the body.

**First Discord cut from an interactive room.**

| Event | Transition |
| --- | --- |
| Core finishes the checked prefix | Only for visible Discord positions, retain a private copy of its admitted positions and packet index with shared immutable bodies, first-occurrence locators and the exact covered head. No live grants, keys, delivery leases or display changes pass to the worker. |
| Worker takes the cut | Consume this prefix once. Extend only with verified originals through the worker's read transaction, recheck under the same roster and project. Later appends use the ordinary publication fence. |
| Repeated collector grant in one cut | Authenticate every manifest. With one immutable roster, reuse a successful grant check only for the same BLAKE3 digest of the full grant and the same verified signer, guild and channel. Preserve the exact result, including deletion-only authority. Drop the checks with the cut; they grant no transfer or live admission rights. |
| Live append | Stage positions from the writer's authenticated readback, with the actual locator of each occurrence. Apply them to the cut and the worker suffix only after the witness settles. A missing admission root does not waive authentication. A bare position, failed check or failed commit withdraws the cut. |
| Safe expiry with a published cut and no audit | Keep its lease and original locators. Advance the covered input head only after witness settlement. A failed compaction revokes the cut. |
| Safe expiry after interactive handoff, before audit | Recompute the snapshot boundary from surviving non-Safe ordinals inside the covered prefix. Do not advance over any unexamined tail. Reinstall the snapshot only after successful settlement. Never reuse a pending handoff containing old Safe bytes. |
| No checked room, withdrawal, full replacement, compaction during audit or new controls | Never reuse a previous room. Without an interactive room verify from the selected evidence. |

**Retained detached observations (`bridgeManifests`, `manifestDigest`).** Only the signed observation is
immutable. Its authorization, effect and local availability are not.

| Event | Transition |
| --- | --- |
| Admit a checked General occurrence | Authenticate the inner detached manifest against the network. Append BLAKE3 of the exact signed manifest wire to the counted General position under this occurrence's admission reference. Never copy the unpacked grant or manifest into the checkpoint. A malformed or unfamiliar claim supplies no shortcut. |
| Interpret a retained observation | Unpack the stamp-bound original payload within the ordinary size limits. Require an exact digest match before parsing without a signature check. This binds the bytes across the driver/core boundary, even if the unpacker changes. A boolean alone would let a caller substitute arbitrary wire. Parse failures or missing digests use ordinary manifest verification. The grant always requires a current authority check. |
| Restore a covered occurrence | Verify the complete locator and admission chains, including the presence or absence of each retained claim, before handing any claim to the audit. Neither an event ID nor another occurrence of the same event proves a match. For unsupported retained semantics re-read the original. A broken receipt chain requires structural recovery. |
| Audit or extend the cut | Determine contradictions, completeness and current visibility from the checked General history including the tail. Verify grants against the exact current roster. A historical grant can settle a complete deletion only. Incomplete deletion evidence withholds the key; a contradiction cannot erase a body. Without a usable retained claim, check the original carrier normally. |
| Change controls or discover a late fork | Withdraw affected decisions before reuse. Recompute eligibility, deletions, gaps and revision order from the new cut. Never carry forward an authorization, an old winner or a negative lookup. |
| Open, repair or transfer a slot | A witnessed claim can supply observations but cannot resolve bytes. Recheck the original carrier locator, suppression, custody and damage on the selected cut. Authenticate the original carrier, manifest and grant before the first use of a restored page. Reuse that verification only within this cut, checking the same locator on every use. Match the exact manifest, slot, length and commitment before exposure. |
| Restored claim fails first-use authentication | Immediately close leases and hide the whole cut, including search, confirmation and partial windows. On the next writer turn, including close, clear the admissions root under the witness. Prepare again from original inputs without the handoff. A failed original locator or disk read is a storage failure, not a shortcut miss. |

The `a7407bb9` `million_admitted_restart` storage baseline (1,000,000
synthetic messages) spent 4.818 of 6.094 seconds (79%, eviction requested)
and 5.137 of 5.891 seconds (87%, warm) on the first Discord cut. These
are not Flutter launch times. Measure the first writable frame separately.

Before grant reuse, a single handoff probe (15,625 deposits, 513,167,360
bytes closed) took 9.117/8.150 seconds with eviction requested/warm:
1.719/0.695 seconds opening, 88/71 ms handing off and 7.310/7.385 seconds
preparing Discord. Latest windows took 26/7 ms. First-pass RSS rose from
114,064 KiB at handoff to 298,640 KiB with Discord. Median/p95/max writes
in ms: text 8.80/14.06/23.24, carrier 9.48/14.16/20.16, 64 parts
17.82/28.11/501.18. Both totals were slower than the earlier baseline;
machine load and page residency were not controlled.

A back-to-back release run of the same million-message probe compares
the pre-grant-reuse binary with grant reuse and `bridgeManifests`. Each
generated its own synthetic fixture. Pairs are eviction requested/warm;
eviction is advisory. Neither residency nor machine load was controlled.

| Storage measurement | Before reuse | Retained observations |
| --- | ---: | ---: |
| Closed database, bytes | 513,146,880 | 570,957,824 |
| Open including General, s | 1.088/0.563 | 1.596/1.046 |
| Handoff, ms | 86/53 | 113/81 |
| First Discord cut, s | 6.535/5.365 | 1.039/0.849 |
| Total to cut, s | 7.709/5.980 | 2.748/1.977 |
| Latest window, ms | 21.43/4.75 | 17.74/7.92 |
| First-pass RSS at handoff → cut, KiB | 114,752 → 299,216 | 192,056 → 380,408 |
| Text write median/p95/max, ms | 4.06/8.99/15.23 | 4.54/5.24/15.52 |
| Carrier write median/p95/max, ms | 4.50/11.30/23.81 | 5.11/6.04/7.09 |
| 64 parts median/p95/max, ms | 7.62/17.50/24.96 | 8.70/12.51/27.33 |

With `manifestDigest`, `LALIA_SCAN_COST=1` and the original 4 KiB
HMAC-SHA512 pages, a separate release run measured 513,785,856 bytes
closed. Eviction requested/warm: open 836/547 ms, handoff 70/45 ms,
cut 830/648 ms, total 1.736/1.240 s, first window 11.35/5.76 ms.
First-pass RSS was 115,996 KiB at handoff and 304,388 KiB at cut.
Median/p95/max writes in ms: text 3.49/4.70/16.01, carrier
3.85/5.17/16.50, 64 parts 6.50/9.38/24.25.

`million_admitted_restart` with the opt-in counters counts SQLite result
rows (including schema and PRAGMA results) and pager cache misses times
page size, not unique pages or physical disk bytes. Counts matched on
both passes. The worker rebuilds a million positions in memory from
15,625 already-opened carriers: its latency is not a scan of detached
bodies. The two large foreground reads are the admissions and originals.

| Phase | Result rows | Misses | Page bytes |
| --- | ---: | ---: | ---: |
| Selection and controls | 114 | 20 | 81,920 |
| Locators and receipts | 15,626 | 1,741 | 7,131,136 |
| Original packets | 15,625 | 15,662 | 64,151,552 |
| Custody masks | 15,627 | 199 | 815,104 |
| Other evidence | 3 | 6 | 24,576 |
| Writer activation | 122 | 21 | 86,016 |
| General handoff | 13 | 0 | 0 |
| Discord worker | 97 | 14 | 57,344 |
| Cut publication | 26 | 0 | 0 |
| First 100 messages | 213 | 25 | 102,400 |

The same probe with experimental 16 KiB HMAC-SHA256 pages (250-page
auto-checkpoint) measured 499,580,928 bytes closed. Eviction requested /
warm: open 903/593 ms, handoff 89/66 ms, cut 1,150/902 ms, total
2.141/1.561 s, first window 10.35/8.63 ms. First-pass RSS at handoff /
cut was 114,772/303,516 KiB. Median/p95/max writes in ms: text
5.11/6.14/11.90, carrier 5.55/6.51/12.94, 64 parts 9.50/16.49/211.32.

| Phase (16 KiB trial) | Result rows | Misses | Page bytes |
| --- | ---: | ---: | ---: |
| Selection and controls | 115 | 15 | 245,760 |
| Locators and receipts | 15,626 | 392 | 6,422,528 |
| Original packets | 15,625 | 3,910 | 64,061,440 |
| Custody masks | 15,627 | 52 | 851,968 |
| Other evidence | 3 | 6 | 98,304 |
| Writer activation | 123 | 16 | 262,144 |
| General handoff | 13 | 0 | 0 |
| Discord worker | 98 | 10 | 163,840 |
| Cut publication | 26 | 0 | 0 |
| First 100 messages | 213 | 17 | 278,528 |

After the writes (100 General posts, 1,006,400 Discord messages), two
further opens measured cumulative storage times in both focus orders.
General first: 700 ms then Discord at 1,913 ms. Discord first: 1,764 ms
then General at 1,765 ms. No signing barrier, network or Flutter frame
in these measurements. Load was uncontrolled; don't attribute the CPU
timing difference to the cipher. Keep 4 KiB HMAC-SHA512: the faster
synthetic scan did not translate to a faster restart, and the larger
pages fetched 2.72 times as many bytes for the first window.

**4 KiB bounded General probe.** Same two-pane fixture and focus orders.
The pre-map full opens took 907 ms to General and 2,170 ms to both;
1,835 ms to Discord and 1,835 ms to both. With `paneBlocks` the measured
database grew from 513,945,600 to 517,378,048 bytes before the writes.
Full opens took 1,214 / 1,983 ms and 1,239 / 1,239 ms respectively.
The separate bounded read including lock, selection, controls, both
writer tips, the General stream checkpoint and 100 verified General
originals took 133.8 ms eviction-requested and 39.6 ms warm. SQLite
fetched 81,920 + 614,400 page bytes. This is **not** a writable launch:
no personal policy, writer activation, Discord window or Flutter frame.
The eviction-requested sample missed the 100 ms budget.

Median/p95 writes in ms (before → with map): text 5.37/6.76 →
14.38/22.76, carrier 5.95/8.49 → 15.85/27.93, 64 bodies 10.73/15.74 →
16.42/26.06. Body fills don't update pane blocks. Machine load was
uncontrolled; these samples don't isolate the cost of the map.

**Paired bounded evidence.** `million_admitted_restart`, 4 KiB/SHA512,
517,332,992 bytes before the 100 text sends and 100 × 64 new imports.
The final 1,006,400-message source took 8.24 ms to checkpoint. Check both
writer tips and the independent General floor once, then read and verify
100 originals from General and 100 live Discord rows in priority order.
Both orders fetched an estimated 790,528 SQLite page bytes in total.
Times below are cumulative milliseconds from the lock request.

| Focus → second pane | Ordinary storage replay | Bounded, eviction requested | Bounded, warm |
| --- | ---: | ---: | ---: |
| General → Discord | 894.2 → 1,745.1 | 48.8 → 55.9 | 33.0 → 36.8 |
| Discord → General | 1,114.9 → 1,115.3 | 26.5 → 58.0 | 14.9 → 36.5 |

The ordinary opens ran after the bounded reads. The bounded probe
predates title support and does not measure a writable launch, personal
policy, a send or a rendered frame. One sample per condition, uncontrolled
residency and load. The same run's median/p95 writes took 8.08/9.54 ms
for text, 7.82/9.50 ms for carriers and 5.86/7.97 ms for 64 bodies.

The interactive handoff now uses the structural verification pass instead
of rescanning the inputs. Sealed originals and epoch wraps are fetched by
locator as needed, but this pass still opens every General content wrap.
Remaining work: load the verified end state without that original scan and
restore the settled carrier, suppression, gap and custody state so the
background reader only reduces the tail. Avoid repeated signature checks in the
append builder by reusing verified ingress. Keep full replay as the oracle
for every reduction, including late contradictions and roster changes.

**Structural recovery choice.** This is distinct from earlier trials,
unsupported formats, an occupied lock, ordinary I/O failures and isolated
body damage. Preserve the damaged generation as the backup. Build its
successor separately, using the existing staged installation discipline.

| Event | Transition |
| --- | --- |
| Detect | Open read-only. Name the failed check in plain words (“The saved history doesn’t match its verification record”, “The saved device permissions couldn’t be verified”, or “The saved message index couldn’t be verified”). Show **Keep locked** and **Continue**, what can be recovered and the private backup location. Closing is Keep locked. |
| Keep locked | Exit without opening history or changing the generation. Offer the choice again on next open. Never prompt on a message or an individual send. |
| Continue | Under the profile lock, retain the untouched original as the private, timestamped backup, including the selector, seals, database, witness, any WAL and sidecars and independent signing state. Bind its path and fingerprint in the install intent, sync files and directories and never overwrite or automatically delete it. Check space for a complete new generation first. If short, state the space needed and stay locked. |
| Rebuild | In a fresh stage, reauthenticate identity, controls and original signed inputs. Recompute derived state. Mark isolated failures as damaged; never trust a bad signature, promote a stale grant, rewind a signing floor or infer that missing suppression means permission to serve. If completeness cannot be established, rebuild into the recovery hold below. |
| Publish / crash | Verify the staged selection with a fresh witness and strict reopen. Publish only a complete generation. Resume from the bound installation intent after interruption or restart from the untouched original. Show the backup path on completion and sync verified missing records from authorized peers. |
| Safe | No new prompt or send barrier for a working Safe writer. Safe requires independently valid authority, signing state and durable custody. A failed shared writer cannot acknowledge sends into the untrusted generation. |
| Disk full | No recovery choice. “Your disk is full. Lalia can't save new messages until space is freed.” On the next requested write recheck the actual durable state, settling any interrupted witness first. Retry once without restarting; no timer and no duplicate send. |
| Disk I/O failure | For EIO or SQLite I/O errors, distinguish possible media failure from failed authentication. “Lalia couldn't read or write part of your history on the disk. The disk may be failing.” Suggest copying the profile elsewhere first. Never start a rebuild on that disk automatically. |

An empty peer response plus exit status 6 (full disk or quota) or 7
(disk I/O error) carries the corresponding notice through startup. Never
infer a failed commit from the exit status after a partial response.
For a running peer, keep the original cause through route teardown.

| Full disk during chat | Transition |
| --- | --- |
| Write failed | Fence the handle, retain the exclusive lock, cancel leases and stop sharing. Warn that space is needed. Keep an explicit write available; no automatic background attempts, including on a snapshot. |
| Next requested write | Revalidate the same locked directory, selected generation, pinned database, identity and verified roster. Use strict startup recovery, including the original witness and signing barriers, before processing the request once. Never resubmit an earlier command on the user's behalf. |
| Outcome uncertain | The signed position may precede the database commit; the commit may precede the witness. Use normal startup replay to resolve both and the existing client ID for an exact retry. Do not mint a new ID or infer rollback from a failed acknowledgement. |
| Draft save ran out of space | Rotate the validated generation even on failure. Return `failed: true, full: true, generation` privately. This is permission to retry, not an acknowledgement. An automatic checkpoint after a failed post cannot start recovery. Only an explicit retry with the new token can do so. Reconcile every uncertain target with the latest editor state, including removals and edits reverted to their previous values. Reject the old token. |
| Recovery failed | If space is still short remain paused. Otherwise preserve the specific error and stop retrying on an I/O or integrity failure. No restart or retry loop. |

**Selected history rebuild.** The live files are in the locked profile
root. `profile.install-<id>` is a temporary generation, not the location
of an installed database. Recovery uses the same installation procedure;
the surrounding profile, shared media and courier spools stay in place.

| State | Transition |
| --- | --- |
| Locked | Do not create a replacement witness. Keep locked and closing leave the failed selection in place. Continue must recheck the same selected identity and generation under the lock. |
| Preparing | Check space for a fresh encrypted generation including temporary WAL space and the small independent files. Read the original through a read-only connection. Copy only primary evidence into a new schema, never secondary indexes, query results, work queues derived from packets or search shadows. |
| Authenticating | Recompute the original commitment from that evidence under the old binding. Require the independent witness or its exact one-commit successor, complete verified controls, packet prefix, suppression, ordinal bindings, damage and private roots. Rebuild presence from witnessed slots; old batch boundaries are not authority. Do not infer a missing body was never held. |
| Rebinding | Give the new database its own key, generation, packet prefix digest and witness. Reopen strictly and check signed replay and independent signing floors before authorizing a normal installation. Only a separately bound recovery hold may contain incomplete history. |
| Preserving | Before the first move, persist the authenticated intent with the old and new IDs, backup name and fingerprints of the exact files. Preserve the selector, identity and independent signing state. Rename the original `profile.db`, `profile.key`, `profile.witness` and present WAL/SHM into the private timestamped backup. Sync both directories. Do not copy the large database. |
| Interrupted | Check the intent, profile and file fingerprints before proceeding. Each pending move has exactly one authorized location. Stop on a missing, duplicate, linked, replaced or unexpected file. Complete preservation before publishing the new selector and completing `profile.install-<id>`. Sync before retiring the intent. Never treat a backup as a disposable stage, even after subsequent clean closes. |

The original selector is named `original-network.json` inside the backup
so it cannot act as a second active installation. The backup directory
name comes from the authenticated timestamp and new generation ID.
Recheck the source inodes, BLAKE3 digests and absence of optional files
after staged verification and before publishing the intent. The private
backup contains key copies and outlives later key rotation.
Closing the window after Continue cannot cancel a published intent.

Continue can replace derived tables, reconstruct a missing custody mask,
mark a missing body for peer repair, and recover damaged control rows
when the independently verified directory reproduces the exact witness.
These cases need no hold. Individual signatures cannot prove the absence
of a later block, removal or deletion.

**Recovery hold after Continue.** Use the same private backup, staged
installation and crash recovery as above. The held generation is a
separate authenticated storage scope, not a flag on a writable chat.
The `sqlite-held` selector also prevents ordinary profile commands and
older readers from using the device. The key envelope, independent
witness, SQL scope and packet chain all bind `recovery-hold` instead of
`member`. In that domain only, ordinal zero commits to both signing
checkpoints (or a zero digest for loss); surviving packets follow in their
original relative order. No admission receipts are carried forward.
Quarantined parts and suppression claims are evidence, never coverage.
The notice reads “Restored from a damaged copy; waiting to catch up with
your other devices before sending.” Always offer sign-in in a new folder.
One up-to-date authorized source (the home always-on peer or another
device of the owner) with the required verified evidence suffices. Do
not wait for every device. Warn that local blocks or deletions that never
synced may need redoing. Apply any later removals, blocks and deletions
through ordinary sync after release.

| State / event | Transition |
| --- | --- |
| Original scope or decryption key cannot be authenticated, unsupported requirements, earlier trial, I/O or space failure | Do not guess the owner or overwrite the selection. Retain the original and report the specific failure. |
| Missing input, failed witness, missing controls, suppression or signing floor | Recheck the pinned network, identity and selected encrypted generation. Recover independently verifiable records across gaps, including local Safe messages, unsent work, notes, labels, settings and drafts. Keep original order and negative evidence. A new witness binds what survived, **not** its completeness. Publish only into hold. |
| Missing latest local post | Match Safe by receipt time and authenticated local signed anchor, even if the surviving row has a body. If absent, retain only the verified body-free `network.stream` checkpoint. General may retain a complete encrypted send in `network.general.stream`. Preserve each independently, never synthesize a body or receipt, and check both floors against staged replay before release. |
| Held / reopen, offline or incomplete resync | Remain held across restarts. Local reading and generation-fenced draft edits only. Enforce Safe expiry. Hide Discord, including search, media and previews. No signing, sending, sharing, receipts, custody confirmation or queued operations. No ordinary writer, service, routing or background publication. |
| Receiving evidence | Check one current authenticated source against the pinned network and extending signed controls. Require a complete public deletion proof and current bridge authority. A changed frontier invalidates outstanding coverage. A removed installation cannot become active. |
| Designated home service only | Require the live designated installation and public reader grant. Keep every independently verified surviving block. No owner-signed baseline required. Neither the service nor an empty page attests to private policy. Never promote this incomplete policy to sibling baseline evidence. |
| Partial policy after home recovery | Warn: “Some people you blocked on this device may need blocking again.” Dismissal hides the notice only for this database generation, including across restart. It leaves coverage, restrictions and fences unchanged. A verified complete sibling view also clears the warning. A new recovery gets a new generation and warns again. |
| Home recovery commits | Append a local `block_home` barrier to the staged authenticated private chain. Retain the graph, pending restrictions and recovery fences; discard all earlier coverage claims, including signup and previous sibling views. Permit local use with partial coverage. Only a subsequently verified complete sibling view can restore baseline coverage. Never send this barrier as a block decision. |
| Home response | Check the source's current designation and public read permission both before dialing and in the extending directory. The authenticated recovery stream carries its exporter challenge, directory, detached signed General heads for the owner and settled public deletion proof, never a private view. Check observed signing positions against local replay, never as a substitute for independent floors. Any extra byte or withdrawal invalidates readiness. |
| Owner ranges after release | Blind custody holds sealed DM texts, not block decisions. Fetch them through ordinary owner-only sync after release. No stalled or unreadable DM can prevent a sibling or home response from releasing the hold. No verified range supplies a receipt or enters the delivery queue. |
| Lost signing floor | Show linked sign-in immediately, even offline. Skip all recovery pulls: peer maxima cannot rule out later undelivered signatures. Never sign with the old key again, even after recreating a missing file. |
| Verified local signing position missing from replay | After either source proves a local signature outside the recovered run, discard the stage and show linked sign-in. A bad response, missing deletion proof or storage error is not proof of signing loss. |
| Lost installation archive key | A sibling cannot replace `network.archive`. General and native-channel posts, local note copies and pending sends requiring that key cannot be opened locally. Synced history may return through peers. Preserve independently readable Safe history, drafts and settings. An unverifiable General checkpoint requires a fresh signing identity. |
| Sign in after losing a floor | Drain draft edits. Under both locks verify the same genesis and stable owner, a fresh certified endpoint, device and signing key, and an empty destination. Carry drafts, notes, settings, labels and unsent work into the new selection before publication. Preserve original files as backup. Never inherit draft tokens, the old writer or a delivery queue. Re-sign recovered work only on explicit Send. Prompt to remove the old device. |
| Choose a recovery source | After draining drafts, `keep_held` closes the reader without publishing even if readiness raced folder selection. A local-only `recover` sign-in step identifies the held folder. Verify the selected held generation, pin and stable owner before requesting the new device. Bind the canonical path, endpoint and database ID to the existing private sign-in intent. Never send them in a request to the authority. No lock spans the browser exchange. |
| Install or resume a linked recovery | Relock both folders, recheck identity and scope, and read the latest held drafts. Copy drafts and settings directly into the unpublished SQLCipher selection. Retain local copies of notes and unconfirmed text in a witnessed private recovery setting. A retry must match the original source. No original input enters the new writer, even on interrupted installation. |
| Transfer Safe work | Copy only the text of verified visible posts authored by this device and still awaiting an echo. Never copy Safe packets, witnesses, received or acknowledged messages. The new device gets available history by normal sync. Older messages held only here stay in the original folder. A missing receipt can leave a copy of an already delivered message; never retry automatically. |
| Original moved, disappeared, changed generation or failed integrity checks after authorization | Finish installing the certified device without reading from a replacement folder. Preserve any previously committed transfer in the private stage and warn that the latest work could not be copied. Leave the original alone. Lock contention and disk errors remain retryable failures. After publication, resume only the selected generation, without copying again. |
| Transferred checkpoint | Wrap the opaque checkpoint with required `linkedDraft` and a base64 `copy`. Older clients protect the target. Dart removes old post IDs from every composer and copy, keeping text, quotes, selection and unknown extensions. For notes (also read `linkedNote`), keep the outstanding edit and later typing as detached text, without a retry token or shared base. Leave unknown required fields untouched. |
| View recovered work | Show recovered text locally, with its source and a reminder to remove the old device while it remains active. Reading the copies never writes settings or schedules expiry. Copying text into a composer preserves any other draft and generates no send, receipt, subscription or custody. Isolate unreadable bundles and warn. Preserve their raw JSON (or the entire malformed archive as opaque base64 on the next transfer); keep chat and new transfers available. |
| Discard recovered work | Confirm against the displayed recovery selection. Clear only the reviewed bundles in one witnessed write. Keep drafts, live history, the old-device reminder and the original folder. Never discard unreadable bundles. Clear the review badge only on acknowledgement. Signing in again from the untouched source can copy the same work again. |
| Ready to release | Reapply removals, blocks, expiry and deletions before exposing the result. Verify replay, all signing barriers and the current evidence together, including draft edits made during recovery. Publish the complete successor under the same lock. A crash may leave a held or a verified released selection, never a writable intermediate state. |

Test missing input, missing suppression and a lost signing floor separately.
For each, preserve the original byte-for-byte, reopen held, edit a draft,
reject stale or partial evidence, and resync. Check the released view
against independent replay, including a later removal, block and deletion,
and prove a new send cannot reuse any old signing position.

**Recovery connection.** Use the full ALPN and the installed endpoint
identity, without starting a normal chat link. The held side always dials.
The server sends its existing route proof first. Instead of the normal
client proof, send the client half of a distinct recovery TLS exporter
with the pinned genesis as context. Require the matching server half
instead of a boot token. Derive the evidence challenge from an independent
portion of that exporter. No application request, device
signature, inventory, sequence, receipt or history leaves the held side.

| Event | Transition |
| --- | --- |
| Known live route, full ALPN, either endpoint order, matching recovery proof | Respond with the other half. Dispatch a recovery request only. Do not install a live link, replace a previous boot, announce online or subscribe to any feed. |
| Unknown or removed endpoint, wrong network, reflected proof, text fallback, service requesting human history or superseded route | Drop the request. A peer that only understands normal chat cannot mistake a recovery proof for chat. |
| Sibling starts later | On a permitted incoming path, authenticate the configured endpoint and its normal first full/ready proof for this network. Close without a proof reply, boot or application stream. Wake only the outbound recovery pull to that sibling. Another held reader's proof never wakes a pull. |
| Pull fails or races a wake | Keep listening. Coalesce wakes for an already dialling source into one follow-up. A failed pull task releases only that source. Address changes and relay connections wake all eligible sources. |
| Endpoint unavailable | If binding or the listener itself fails, keep the local editor alive. Watch the host network independently, recheck the signing floor and bind again on a network change. Offer reopening as a fallback. Never start a timer or use a signed directory subscription in hold. |
| Source prepares a cut | Recheck both grants and the exact roster tip. Only a healthy active human sibling may supply a private view. Bind its existing signed block view to the challenge. Public evidence requires a settled audit; an unresolved deletion is not a complete cut. |
| Recipient checks the response | Verify the extending directory at the original pin, current endpoint grants, challenge, cut, ordered records and exact end. Authenticate the originals independently. Never combine incomplete responses across connections. |
| Stream ends early, consent or authority changes, or verification fails | Discard this attempt; continue local reading and draft editing. No text or normal-protocol fallback. |
| Complete sibling response | Bind the ordered owner headers and sorted suppression keys to the sibling view challenge. Require baseline coverage. Reproduce every remote suppression from original carriers on an initially empty suppression set. Unproven local keys hide content locally only; they cannot authorize erasure, attest deletion or veto release. Reject a local signing run missing any observed local tip. Merge the sibling graph into the authenticated local chain without signing a migration decision. |
| Unproven local Discord key | `bridgeHidden` preserves only the exact message/guild/channel in `bridge_suppression` with all proof fields NULL. The witness distinguishes this state from a proved deletion. Show a gap for a matching signed row, omit its bytes from transfer and search, and refuse custody confirmation. Retain verified bytes. Never create a channel from a key alone or include it in deletion evidence. |
| Verified deletion of a hidden key | On settled replay add the authenticated proof and excise matching revisions in the same witnessed transaction. Only then include the key in recovery evidence. Preserve the independently witnessed quarantine bit. If a late cut disqualifies the only proof, return to hide-only; a key without prior quarantine returns to ordinary repair. |
| Hidden key and saved export | Confirmation covers a whole manifest page. A device hiding even one key cannot confirm that page: the export may contain the only surviving copy. Another authorized human device can confirm it, or a verified deletion can resolve the gap. Unrelated pages remain eligible. |
| Missing deletion originals | Include the signed General carriers of permanent deletions and the body-free signed headers of their predecessor runs and direct citations. Bind the exact ordered frames to the challenge. Include no epoch, user text, attachment, detached revision or note. Recheck each original, historical collector authority and the complete claim closure in an empty room. Require exactly the attested keys; reject missing, duplicate or unrelated frames. |
| Merge deletion evidence | Rewrap only missing evidence with the local archive key. A bare position carries no delivery or custody credit; a later authenticated full post can fill it. Recheck the combined cut for contradictions and signing continuity before release. |
| Live evidence | Send one bounded length-prefixed response. Keep its stream open as a lease until the reader closes. A policy change, withdrawn public cut, authority change, new request from the same reader, unexpected trailing byte or disconnect invalidates the stage. Do not wait for the network on exit. |
| Lease withdrawn | Clear readiness and discard the stage before handling EOF. Wake a fresh pull from that source on withdrawal. No polling after a failed pull. Report preparation and publication failures to the local editor, distinguishing disk failures from unverified evidence. |
| Verified stage / editor open | Keep the reader and draft generation on the held selection. On close, after the editor has drained, prefer a pending invalidation to EOF. Only with a live cut, copy the final drafts, recheck signing files and both selections, then publish. A crash before the intent leaves only disposable preparation. A crash after the intent resumes from the held or ordinary selector. Reopen chat with a new draft generation. |
| Recovered detached custody | Reconstruct each slot from a verified current carrier and signed observation before trusting its association. Excise unbound, mismatched or suppressed slots from the successor, preserving the backup. Recheck surviving bytes against the manifest; keep damaged bodies isolated. |
| Lost custody root and unverified body | An old digest cannot authenticate or disqualify a repair. Keep the signed slot and ordinal, mark it damaged with a zero local digest and no body. Only a fully resolved repair may fill that digest. Verify the old chain before recomputing it in the same witnessed transaction. Ordinary nonzero digests remain immutable. |

**Private startup exchange.** Only a desktop that requests this exchange
(`LALIA_HISTORY_RECOVERY=1`) can receive these lines on the chat pipe.
There is no endpoint, signing session or chat snapshot during the choice.

| State | Input or result | Transition |
| --- | --- | --- |
| Verifying | Structural verification fails on a selected profile | `history_recovery: locked`, with the generation, failed check and required bytes. Retain the lock. |
| Verifying | An authorized replacement cannot resume because its intent or files no longer verify | `history_recovery: unverified` and exit. Preserve both generations; never start a second replacement. |
| Locked | Startup snapshot | Keep the first for normal dispatch after successful installation. Drop duplicate requests. No other chat operations are accepted. |
| Locked | End of input, `keep`, wrong generation or malformed choice | Exit, leaving the original selected. |
| Locked | `history_recovery: continue` for this generation | Recheck identity and scope. Rebuild and inspect the candidate under lock. |
| Rebuilding | Storage, integrity or replay failure | Report `full`, `io`, `unverified` or `failed` privately and exit. For `failed`, distinguish unsupported requirements, access denial and other replacement failures. Do not interpret a lost reply as a refusal. |
| Rebuilding | Published or completed an existing intent | Reload the verified selector and open the appropriate held or ordinary journal before sending `restored` with the backup location. |

An unverified or failed result offers setup in a separate empty folder. Reject
the original folder, its descendants (including backups), links to
them and folders containing existing files. A switch from Friends shows
the recovery decision before waiting for a snapshot and abandons the
pending Message action across recovery.

**Custody presence.** A fill adds the manifest ID and a 64-bit mask of
newly held slots in the same commit as the bodies. Disjoint entries for
one manifest combine by union; an overlap is corruption. Erasure checks
the original ordered body digest and the exact victims before compacting
the surviving masks. A clean open can seed the first cut with verified
masks only if there is no deletion to settle. A held slot requires the
original matching row and signed bytes on every read, retry, handoff and
confirmation. A damaged cold body then fails at first use, never as a
gap. Strict opens compare all masks against the full custody scan.

| Custody transition | Rule |
| --- | --- |
| Fill | Group consecutive custody ordinals for the same manifest in increasing slot order. Bind the first ordinal, manifest and mask; the rank of a bit gives its exact ordinal. Start a new group on a discontinuity. Witness the last ordinal separately so an undetected missing tail cannot be reused. Never infer presence from a database lookup alone. |
| First use fails | On missing bytes, digest mismatch or failed signed resolution behind a held bit, gate only that slot and show “This message is damaged on this device”. No attribution, attachments, fallback revision, indexing, forwarding or custody confirmation. Unaffected siblings may transfer. Keep chat writable. |
| Remember and retry | The writer witnesses the sparse set of damaged `(manifest,slot)` pairs before scheduling repair, retiring the cut or closing. Seed pulls for every authorized alias on restart. Without another copy the row stays damaged indefinitely. Never confuse this with a gap, a deletion or a missing structural binding. |
| Verified replacement | Require the current grant, authenticated original carrier, signed part digest, unsuppressed key and original ordinal. In one witnessed transaction restore only that body, read back its exact binding and bytes and clear its mark. Preserve the ordered custody digest and masks unchanged: unrelated damage must not deadlock two independent repairs. Wrong bytes or a lost race roll back. |
| Erasure | A full removal scan validates the old custody chain. Derive new groups from the survivors, splitting at every hole, and replace the masks with the survivor digest in the deletion transaction. Remove any body and damage mark belonging to the victim. A missing body never vetoes its own or another message’s deletion. |

**Gates.** Compare every transition and reopened suffix with independent
replay under permutations, forks, interrupted commits and page rollback.
Exercise rejected and successful sends, stale leases, erasure, receipt
retries and missing heads. Count input reads at clean launch and first
window. Benchmark cold and warm million-message profiles, checkpoint
advance per text send and per 64-slot carrier, and queued submit through
acknowledgement (target under 100 ms). Report disk stalls separately.

### Live Linux profiles

Exercise the existing peer reducers against
encrypted `input` rows, in ordinal order. Keep the independent Safe
and General signing barriers. The single profile checkpoint commits to
command recall and every private frame in order as well. Registration
selects storage before publishing the profile. Refuse earlier trials
without changing them, even if their journals contain only controls.
This slice replays eagerly, including on clean opens; it does not expose
staging indexes as live search results.

| State | Transition |
| --- | --- |
| Unused writer | Under the member lock require unused stream markers, no private head, no packets or competing store. Prepare a private encrypted generation with the exact roster and a domain-separated empty input head. Verify and close before selection. |
| Interrupted preparation | Only `profile.preparing` is disposable, before it has a generation name. Under lock remove only private regular staging files from the reserved directory. Keep unrelated entries. Once renamed to `profile.install-<id>`, an authorized retry must recheck the unused writer and authenticate that exact generation, roster and empty input before publishing. Ambiguous staging requires inspection. |
| Select | Publish the permanent selector. Move the three synced generation files from private staging without replacement. On interruption resume only the selected generation. Refuse competing or missing pieces; never fall back to a blank writer. |
| Fresh founder enrollment | Under the signup lock, first persist the exact verified randomized signup. Prepare the empty SQLCipher generation against those controls before publishing `network.json`; the first public profile already names that generation. Never create a journal. An interrupted result delivery must verify the same signup, staged generation and exact installed selector before resending. Missing staging after publication is an error. Only after enrollment settles may ordinary open finish installing the selected files. A join request alone has no member store. |
| Fresh device sign-in | While the authorized intent fences normal opens, stage the original signed addition's control set under the profile lock. A retry must verify that exact empty generation, not create a new one from a published intent. Publish its ID with the merged directory. After removing the intent, ordinary selected open installs the generation and adopts any additional verified controls. A revoked device, legacy head or journal, missing generation or mismatched selector refuses installation. |
| Create, join or pair | Hold the profile lock from the empty-folder check or the pending request through publication. A request has no selector. Verify the invitation or approval and install certified history keys before preparing this device's own empty generation. Publish the selector with the verified directory, never in public exchange bytes. On retry reuse only matching, authenticated staging; never overwrite a published profile. |
| Offline account recovery | Build the replacement's empty generation inside the private recovery stage. After a checked TRUNCATE and close, bind the exact database, wrapped key and witness to the recovery intent along with the selector, reply and device files. Publish all by one directory rename. A retry checks the entire unpublished tree before cleanup, including any subset left by an interrupted move. Never discard a changed file, a link or a published writer. |
| Open | Authenticate the selected generation and every retained control against the local verified roster. A profile ahead of the database can only extend the control set. Replay the exact committed input through the ordinary peer checks before use. |
| Write | Append a packet or atomic import, or compact Safe in one transaction. Bind the resulting input head and complete roster to the existing checkpoint. During Safe compaction compare the ordered digest of **every** non-Safe record before and after replacement, including original tags, retries, deposits, receipts and unknown extensions. A mismatch rolls back the transaction and fences the writer until reopen. Store proofs in `controls` independently of packet compaction. |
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
| Bad entry in intact storage | Dart warns and skips the entry. New typing at that exact target replaces the unreadable body on successful save; no quarantine, implicit removal or automatic rewrite. For unknown required fields keep the original, flag new typing there as unsaved, withhold shared edits there and keep saving other targets. A database, digest or witness failure [fences the writer until verified reopen](conversation-states.md#local-history-storage). Never fall back to plaintext. |
| Managed backup | Flush the active editor and include verified private work. Resolve suppression before restoring references. Keep conflicting copies separate and strip send and automatic edit retry authority, even for a matching installation. Never import an original writer's generation as a local save acknowledgment. |

The save generation is an opaque single-use token. The locked peer
issues one after reading the checkpoint and replaces it only after a
successful save. It belongs to that open database handle: a reconnect
must read again, even if no edits intervened. An unrelated history
write does not invalidate it. Reject duplicate targets and stale tokens
before reserving the writer. Store the chat and document separately;
an empty document denotes the chat composer, never a named note.

The selected Linux peer advertises `draft_database` (hex ID) on local
snapshots. On that same pipe send `op: "drafts"`, a positive `request`
counter independent of chat `seq`, `database`, `network` (genesis), `local`
(endpoint) and `batch`. The batch is `"read"` or
`{"save":{"generation":hex,"changes":[[chat,document,base64-or-null],…]}}`.
Only an explicit null deletes. A separate `draft_reply` line echoes the
counter and returns the new `generation` and, for reads only, `entries`
in the same tuple format. A refusal returns only the counter and `failed:
true`. On storage loss also push the normal read-only snapshot. Never
retry a save with a guessed generation. The database body is one UTF-8
JSON chat or note entry; reserve `required` for mandatory extensions.

Require the feature in the selected schema. As for Notes, refuse older
trial stores and competing side files rather than merging by mtime. Test
the [desktop transitions](conversation-states.md#network-draft-checkpoint)
with a push during open, newer typing during a save, peer exit before a
reply, a lost reply after commit, and a switch with a save outstanding.
Reopen after each commit boundary and check both the recovered text and
the absence of unexpected sends.

**Private settings and display bookmarks.** Replace small member side
files with named rows in `setting`, never with public or private packets.
The existing independent witness covers the sorted names and body digests.
Verify the bytes on reopen and before use or replacement. A reader updates
only names it understands. An unknown name survives every unrelated write.

| Transition | Result |
| --- | --- |
| Select or reopen | Require `settings`. Refuse an earlier trial or a competing display file without importing, overwriting or deleting it. Fail on digest or witness mismatch before settling an interrupted commit. |
| Restore | Apply the Safe, General and native bookmarks separately to verified history. A missing row means no hint. A valid but unreadable prefix warns for that view only; never replace it. Preserve extensions after a readable prefix. |
| Display | Advance in memory only. No disk write, network receipt, author permission or delivery effect. |
| Close, including a broken output pipe | Save changed, readable hints together through the locked writer. Skip absent views and unchanged bytes. If interrupted, recover the old or new batch as a unit. A crash before close can lose recent display hints. |
| Read private account labels | Require the selected profile's genesis, uniquely sorted stable accounts and valid names. An unsupported annotation disables edits and strict listing. For decisions, warn and fall back to signed names and codes. Never sign, relay or back up a label. |
| Label or unlabel | Resolve the target under the same profile lock, verify the existing value and replace only `labels` before success. A competing `network.labels` is an earlier trial, not an import source. |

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

**Device command history.** The profile writer implements the
[recall contract](contract.md). Preserve global extensions and ordered
row maps as canonical postcard bytes. Map keys are strings, values opaque
bytes. Each visible row has UTF-8 `text` and `target` (empty bytes mean
null). Never infer a binding. Keep malformed hidden rows and unknown
fields. A nonempty `requires` or a lossy map disables recall.

| State | Rule |
| --- | --- |
| Opening | Refuse `network.commands`, `network.commands.unreadable`, `.network.commands.staging` and trials without the `commands` requirement. Verify the ordered maps against the witnessed digest before settling a pending commit. Do not index command text in chat search or send it to peers. |
| First successful correlated snapshot | Read canonical maps under the profile lock. Check visibility rather than trusting the index. Return only visible entries in order, once. Unknown requirements, unrecognized encodings or incompatible visibility in authenticated maps disable recall without losing local work or disabling unrelated chat. No earlier save, later snapshot or push can disclose the list. |
| Saving | Use the selected peer's serialized writer. Validate slash commands and exact bindings, coalesce only consecutive identical visible pairs, evict only the oldest visible row at the limit. Keep opaque maps and ordinal gaps. Commit the new digest, eviction and append together, then acknowledge after witness settlement. Packet and draft writes need only the committed digest. |
| Failure or close | Invalid input cannot change recall. On uncertain settlement suspend the writer, fail the request once and require reopen. No separate SQLite queue or connection to drain. A lost reply followed by an identical retry cannot duplicate the last visible pair. |

Carry the legacy 39 MiB file limit into SQL: the total canonical bytes
of all retained row maps (including hidden or malformed ones) and the
global map cannot exceed that bound. Count at least one byte for an
empty map. Reject overflow rather than dropping opaque state. Recall can
contain pasted secrets. Include these maps in the **encrypted** sanitized
managed backup, disclose that fact before export, and restore them only
as inert local history. Never run or resend a recalled command. Apply
suppression, erasure jobs, backup marking and deletion warnings to
command history too, including prior stores and quarantines.

**Detachable Discord observations.**

Design for the fresh-profile cutover. The pilot signs a shared author
dictionary and all the row bodies together. Removing one entry invalidates
the bridge signature, the General post and any deposit containing it.
Do not import or transcode those pages. The carrier migration and winner
checks below describe the pilot oracle; they cannot establish erasure.

| Selected General admission | Transition |
| --- | --- |
| Offered `discordPage` or `discordChannel` inside a signed carrier | Reject before storing an epoch proof, checkpoint, packet or receipt, even for a retired collector. Recognition of a retired wire kind does not depend on import authority. |
| Local replay, signing checkpoint or archive containing a pilot carrier | Refuse the incompatible history. Never seal the carrier into a new generation or install a partial archive. Preserve the source. |
| Detached or unknown claim | Preserve the signed General position under normal admission rules. Only a separately verified, authorized manifest can affect Discord custody or display. |

The deletion key is `(genesis, guild, channel, message)`, **not** a page,
an author, a signing key or a snowflake alone. A **source** means one
Discord `(guild, channel)` within that network. A delete by any authorized
collector covers every collector's revisions of the same key. A title is
a separate channel observation. Sign a required, body-free bridge manifest with a
distinct kind. Bind network, General destination, service, guild, channel,
ordered entries, requirements and extensions. Keep the strict 1–64
increasing nonzero message IDs. Each entry is either an explicit delete
or a commitment to one live revision. No shared author dictionary.
Keep names, author IDs, original timestamps, edits, references, reactions,
attachment metadata and content in that row's canonical detached bytes.
Likewise commit a title separately from its name. No inline fallback.

Commit each live row with a fresh random 32-byte salt and a domain-separated
hash of the canonical tuple of scope, message ID, salt and row. Keep the
salt with the row, never in the retained manifest. Retrying an outbox item
reuses its exact signed claim; a new observation can have a different
commitment. Compare verified revisions by value, never by salt or digest.
Bind each detached transfer to the exact manifest ID and slot. Reject
duplicate, extra, swapped or out-of-scope parts. Bound the decoded **sum**
of the manifest and its parts by the page limit before accepting a new
batch. Reject unsupported requirements without projecting a partial page.

The offline codec uses canonical history CBOR. Sign `discordManifest`
with `[genesis, "#general", "discord", guild, channel, entries, [], {}]`.
Entries are `[message]` for deletion, `[message, length, digest]` for a
live revision, or a solitary `[null, observedMs, length, digest]` for a
title. `length` charges encoded part bytes rounded up to a multiple of
256, including for missing parts. Reject zero, nonmultiples and parts
outside their exact bucket. This retains a size range after erasure,
not the exact size. Hash and transfer the unpadded bytes. A message part encodes
`[salt, authorID, authorName, ...body]` with the pilot's fixed body
columns; a title part encodes `[salt, name]`. Use the history hash with
tag `discordMessage` or `discordTitle` over `[genesis, signer, guild,
channel, message-or-observedMs, partBytes]`. Use the signed record ID
and zero-based entry index for the transfer binding. A missing part
does not change the index of later entries.

Only the scoped grant and signed manifest travel inside the required
General carrier. Keep its existing size limit. The sender checkpoint,
retry, archive and deposit must never contain a leaf, its salt or a key
that recovers it. Transfer leaves separately to authorized readers, under
current permission, with independent removable local custody. A signed
commitment permits verification, **not** fetching or display.

The founder grant authorizes the collector to import. The grant must match the exact
network, General conversation, collector, guild and channel and carry a
signature from the pinned founder or a verified successor, past or present.
Honor explicit deletes regardless of the order in which founder rotation,
collector revocation and the grant arrive. Live parts require current
founder, collector and General carrier authority.

**Fence deletes too (decided 2026-12-18).** A detached signature
has no trusted time. On linked networks require a critical founder control
(`discordMirror`, `add`, `collectorGrant`, introduction 4) committing to
the digest of the full signed grant. It binds the algorithm, signer and exact
scope without publishing guild or channel IDs. Match the signing root of
that control to the grant. Make the control durable before returning the
grant. Unlinked networks retain their existing detached format.

| Linked founder decision | Live admission and replay |
| --- | --- |
| No exact commitment, including a widened grant | Reject the claim. Do not withhold, suppress, erase or confirm any slot. Recheck after directory sync. |
| Grant witnessed in the signed past of an exposing cut | Continue honoring the appointed collector's signed deletes. The cut fences the founder, not the collector. No new live authority while fenced. |
| Appointment parallel to or following exposure under the old root | Ignore it, even if a later reset sees it. Never infer issuance order from arrival time, a timestamp or a carrier's position. |
| Exposure learned after local settlement | Recheck the witnessed appointment against the new directory. In the same witnessed transaction replace a disqualified proof with another valid deletion, or drop it. Previously erased bytes need another copy. Reopen gaps for ordinary repair; never certify the dropped proof. |
| Recovery-code reset observing the cut | The successor can appoint collectors or revoke an earlier collector's live authority. Require a fresh commitment for the successor's grant. |

An independently compromised collector can suppress imports within a
previously granted scope: revoking live access cannot date its signatures.
Keep its signing key only on the collector host, never on a personal
device or in a copyable profile.
Re-importing the same message IDs cannot undo a settled deletion.
The originals on Discord are unaffected.
The same risk applies if an attacker appointed a collector and the owner
had already synced that appointment before signing the cut. Revocation
and recovery cannot withdraw its deletion power. On unlinked networks a
leaked retired founder key can also issue new detached grants for deletes
in arbitrary scopes.

The reader's current Lalia General history permission governs delivery, including
to later members. Discord channel ACLs are not replicated. On loss of
permission cancel transfers, invalidate views and block cached access.
Loss of access alone is not evidence of a source deletion.

| State or event | Transition |
| --- | --- |
| Offered | Charge the full signed entry count per occurrence before admission, including retries. Check the exact General position, founder grant, bridge signature and scope. Require current carrier and collector authority for live parts. For deletes use historical signed evidence even if the General writer has since lost access. A malformed, unknown or out-of-scope page cannot supply a deletion proof. |
| Provisional delete | An admitted General position can still be disproved by a missing header. Require every signed head claim on the carrier and its entire predecessor chain to resolve before witnessing deletion. A citation needs the cited head, not its ancestry. Until then withhold this key's revisions as a gap, without erasing or acknowledging them. A contradiction withdraws the claim. A complete independent delete takes precedence. |
| Admitted manifest | Pin first ordinal, event, control tip and scope. Register every revision locator, including losing edits. Process authenticated deletes before any live handoff. A complete receipt requires durable custody or an independently proven deletion for every slot, with peer receipts covering manifest and parts. |
| Missing part | Record and report a gap for that key, never a tombstone or an older revision. Settle the request as incomplete, release the queue and continue later slots, pages and acknowledgements. Keep the gap separate from the ingestion cursor. Resume on new evidence or availability, without blocking other work or falsely acknowledging the missing bytes. |
| Live | Resolve a slot only from its own verified bytes. Apply the existing edit, tie and dispute rules. Before returning a window, search hit, copy, attachment, backup or transfer, recheck permission, position, suppression and the exact generation. Release SQL reads before waiting for demand. |
| Authority or position changed | Cancel outstanding work and withdraw stale views before rebuilding admission. Reject a disproved position. Revocation alone is not a delete. Apply scoped deletes even if revocation arrived first. Never resurrect from older pages, restores or another collector. Do not attribute a withdrawn claim as an active source. |
| Excise one collector's copies | Index revision and leaf locators by `(signer, manifest, slot)` as well as source key. Remove only that signer's copies and access paths, including losing revisions. Retain body-free manifests and existing deletion fences. Never add suppression for excision: a replacement bridge can re-import surviving messages. |
| Authorized delete, including before create | Gate reads immediately. Atomically witness proof and suppression, invalidate all revision and attachment locators, remove search and projected labels, mark managed backups and queue cleanup. Keep only the body-free position for this source, with no inferred author. Other sources with the same ID are independent. A late live part or edit is discarded before storage or forwarding. |
| Cleaning or interrupted | Drain prior leases. Follow deletion and media for durability and the deletion states below for cleanup. Cover every revision and locator, including spools, caches, previews, repair copies, key wraps and attachment jobs. Keep a shared blob only for a separately verified surviving reference; remove the deleted mapping and its access path. Restore suppression before serving on reopen. Missing proof, inaccessible managed copies or failed sync leave the affected cleanup report pending, without blocking unrelated work. Resume automatically on new evidence, storage recovery or media reattachment. Keep warnings for prior backups independent of live cleanup. |
| Complete | Audit the original manifest signatures, counts and General floors. Resolve every unrelated survivor without the removed leaf; try all remaining live keys against stale copies. Keep the proof and replay fence. Never infer completion from a missing file, absent search result or peer receipt. |

Gate the switch on synthetic mixed pages from two collectors (B's copies
arrive both before and after A's delete), edits and deletes in either
order, source collisions, dropped and substituted parts,
revocation during a read, stale restore and interrupted cleanup. Compare
unaffected windows with independent full replay. A manifest-only reader
must report gaps, not silently turn an unavailable body into a deletion.

**Selected suppression trial.** Require `suppression`, `bridgeGrants` and `bridgeParts`
in the profile. A trial missing any requirement needs a new folder.
`Live::discord_cut` replays the witnessed packet
prefix and rechecks General positions and importer grants. For each new
deletion key, retain the first accepted carrier ordinal at that cut,
event and manifest IDs, control tip and the appointment ID (a digest
of the verified founder key and grant commitment). The original signed evidence
remains in packet history. Safe compaction can change ordinals; never
resolve a historical proof by ordinal alone. Hash the fixed-width rows
in numeric `(message,guild,channel)` order into the witnessed head.
Validate the whole relation before settling a pending successor and
before extending it. Unrelated writes commit only the root.

Issue a fresh read generation after settlement, including on an
unchanged cut. A part must match this generation, the current controls,
packet head, first-frame digest, event, manifest and slot. Discard late
suppressed bytes before decoding them. A verified part is input to
winner selection, not permission to display a losing revision.

`network_peers::discord::stale_archive_and_original_delivery_cannot_restore_a_deleted_search_hit`
opens a pre-delete shared archive on an independent offline reader and
gets a gap with no author, text or attachment. On the writer, deletion
withdraws the search result. Importing that archive and replaying the
original signed delivery after restart cannot refill the row or search
hit. The current reader displays Discord attachment metadata only; no
preview, cache entry, file key or download job is created. Repeat this
gate for actual media custody before enabling attachment mirroring.

The collector requires DELETE journaling, EXTRA synchronization and
checked secure deletion. `bridge.test_spool` checks that deleting a row
removes staged and held revisions and attachment names after reopen,
including when a previous delete was interrupted. A sibling and a second
source with the same ID survive. This covers application-owned storage,
not another device's unobserved spool or a user's independent copy.

**Detached window.** Sort body-free slots by `(message,guild,channel)`.
Include one position even for historical suppression without a current
carrier. A provisional key is a gap unless permanently suppressed. For
each remaining position resolve all current revisions under the same
read transaction. Any missing revision makes the whole position a gap.
Otherwise use the existing edit, tie and dispute fold. Check collisions
outside the window too. Resume strictly before the full key, return up
to 100 positions oldest first and close the transaction before handoff.
On any storage fault reject the entire window, including earlier hits.

Each cut keeps one 64-bit presence mask per occupied manifest, not one
copy of the signer, manifest and source per occupied slot. A set bit
requires a lookup by the entire signed binding and verification of the
exact bytes; a missing or mismatched row is a storage fault. The aggregate
index keeps the first revision locator inline. Only additional revisions
need a list. Channel indexes store just message IDs and reconstruct the
full cursor before testing the exclusive boundary. Decode carriers one
at a time and release the replay room before building these indexes.

| Selected display | Rule |
| --- | --- |
| Channel list | Count each full key once, including gaps and deletions. Include standalone title sources even when empty. Keep only positions and title locators in the cut. |
| Title | Resolve the newest signed observation time. Break ties by exact name; if any newest contender is missing, use the numeric channel fallback. Never show an older label through a gap. |
| Subscription | Resolve only subscribed windows. Older and newer are exclusive, in the same order, and may not cross sources. Check collisions against the aggregate even for a single channel. |
| Missing revision | Render an explicit unattributed `discord_gap`, with no body, author or attachment from an earlier observation. A deletion is a distinct tombstone. |
| Cut withdrawn | Expose no cached rows or titles. Recheck current authority before serving either. |

If a collector permanently loses a part, revoke its grant so its live
revisions leave the projection, then re-import surviving observations
under a new grant. Suppression survives both operations. Network-wide
excision requires revocation and local excision on each peer. Excising
one peer's copy alone leaves the collector authorized and allows refetch.

**Detached page handoff.** Use a separate ordered array of parts with
the General event and exact manifest ID. The array must have exactly one
entry per signed slot. Null means no bytes, including for every delete.
Only accept from a current full link or local collector. The requester
cannot select a profile, control tip or generation. Both peers derive
those locally and check current General permission.

| Boundary | Action |
| --- | --- |
| Release | At handoff verify recipient, carrier and each saved part in one cut. Omit suppressed, provisional and missing bytes. Never retain a body in a work queue; re-resolve on retry. |
| Receive | Validate every slot before writing. Reject the entire delivery on invalid live bytes, a non-null delete, or an event, manifest or count mismatch. Discard bytes for suppressed and provisional keys. A gap does not prevent saving later siblings. |
| Receipt | Witness all newly accepted parts in one batch. An exact retry checks custody without rewriting. Return the indexes of remaining gaps including provisional keys. Only an empty set means complete. A null from a remote cannot remove local custody or prove suppression. |
| Interrupted | Reopen and rescan before retry. A changed generation, lost permission, damaged custody or uncertain witness yields no receipt. |

**Full-link pull (selected trial).** Use the existing independent General
request streams. `discord_parts` names the General event, `discord_manifest`
the manifest, both lowercase 32-byte hex. No proxy. The response echoes
the two raw IDs followed by a one-byte count (1–64) and that many
big-endian u32 lengths each followed by its bytes. Zero represents null.
Require an exact end and at most 256 KiB of part bytes in total before
checking signed slot charges. This is not a General archive, epoch or
delivery acknowledgment. Unsupported peers, resets and malformed replies
cannot complete a receipt. Drop outstanding work when its cut is replaced;
do not hold a database read across transport backpressure.
Reserve at most four responses, two per endpoint, until stream completion.
A full driver queue, busy provider or unavailable cut resets with
`ERR_LIMIT` (wait for new availability), distinct from `ERR_PERMISSION`
and malformed data.

| Pull scheduling | Transition |
| --- | --- |
| Cut or full link ready | Walk missing authorized event/manifest pairs once per connection, one pull per endpoint and at most four in flight. Never pull provisional, deleted or already held slots. |
| Another offer | Revisit only offered, locally missing events already passed. Coalesce duplicate offers. The ordinary General inventory is the wake-up signal; it is never proof of custody. |
| Reply | Check the same live connection, generation and permissions again. Malformed remote input cannot suspend the local writer. An incomplete batch can save valid siblings; continue other work. Re-offer newly available custody. |
| Cancel | Closing the link or withdrawing the cut discards outstanding work. No body survives in a retry queue. |

On a new cut refresh the General inventory once. A newly witnessed
part batch nudges just that carrier's feed position, including a partial
batch. Coalesce repeated nudges per live link. Recheck authority when
offering. Replaying identical custody cannot cause an offer loop.

**Local collector (selected trial).** A `discord` command supplies the
scoped `authorization` and the exact `manifest` and `parts` returned by
`sign-detached`. Reject inline pilot pages. Validate the grant, manifest,
alignment, charges and every supplied slot before signing a carrier.
Only the packed grant and manifest determine the carrier client ID. Check
title skew on a new claim, not replay. Commit the carrier first. While
`discord_preparing` is true return `discord_incomplete` and allow more
carriers to arrive. After the background scan settles suppression, push
`discord_preparing: false`. The collector can then resubmit all saved
observations under one generation. If interrupted, retry
the exact command: the same carrier can fill missing slots, never undo a
suppression. Report `discord_incomplete` while a gap remains. A complete
local receipt is not evidence of any other peer's custody.

| Collector confirmation | Transition |
| --- | --- |
| Local page complete | The serialized collector writer tracks one exact event/manifest in the current generation. Set `discord_pending: true`. New work supersedes this request. Persist no challenge, proof, or body in the peer queue. |
| Peer available | Use the same full-link pull with `discord_confirm` (fresh 32-byte lowercase hex nonce). Try once per connection; a new offer of the carrier wakes another attempt. Never scan old imports for confirmation on startup. |
| Answer | Independently recheck reader, carrier and every slot in the current cut. Any missing or provisional slot refuses confirmation. Derive a key with BLAKE3 keyed by the nonce over raw requester then responder endpoint IDs. Return only a 32-byte BLAKE3 digest keyed by this key of `lalia Discord custody`, raw event and manifest IDs, then the same count, lengths and bytes as the pull. Zero length here means verified suppression only. |
| Match | Require the same live connection, pending request, generation, current permissions and independent local digest before pushing `discord_pending: false`. A General ACK, malformed reply, ordinary null part or stale completion cannot clear it. |
| Retry | Revalidate the exact command under the same generation before acknowledging the spool. On invalidation or restart, prepare again and repeat from the saved claim. This is peer custody evidence, never a cleanup report. |

**Removable local custody (cutover gate).** Store one private part per
`(signer, manifest, slot)` in the selected encrypted database. Two carriers
of the same signed claim share custody, not authority. Index `(guild,
channel, message)` across all collectors; titles have no message key.
Neither a local ordinal nor the current winning edit identifies a part.
Use SQLCipher for local encryption. An extra key stored beside the part
would share its WAL and free pages, so deleting that key would not
shorten cleanup. The signed commitment authenticates the part; the
profile witness protects the set of stored parts and their bindings.

| Input | Transition |
| --- | --- |
| Receive | Recheck the read generation, first carrier, live authority and slot. Discard suppressed bytes before decoding. Check the signed size bucket, commitment and canonical row. Store the exact bytes including the salt, bound to the installation, source, signer, manifest and slot. |
| Retry or second carrier | Verify the existing part and its binding. Reuse it byte-for-byte. A different slot requires its own valid claim. Never refresh a stale grant via a matching manifest. |
| Read | Recheck the requesting carrier and suppression at handoff. Reauthenticate the stored part against that slot. An unfilled slot is a gap; isolate a damaged body as above. A mismatched structural locator remains a storage fault. |
| Suppression | With `secure_delete=ON`, delete every matching part and access path, including losing edits, in the witnessed transaction that records suppression and pending cleanup. Preserve unrelated slots. Drain readers and require a successful `wal_checkpoint(TRUNCATE)` and an empty WAL. Any recoverable live, staging, spool or repair copy blocks completion. |
| Reopen | Before settling a successor, check the witnessed custody relation including bindings and exact bytes. Resume pending cleanup. Rebuild permission from signed evidence before returning any part; possession never grants a new lease. |
| Managed backup and restore | Re-encrypt eligible local bridge history, including salts and signed evidence, under the independent [backup key](local-segments.md#encrypted-managed-backups). Preserve actual gaps. Verify offline recovery without the old installation or a replica. Apply known suppression before admitting parts and mark affected older snapshots; live deletion cannot erase those backups. |

**Selected custody trial.** `Live::store_discord_part` appends to
`bridge_part`. Chain the local ordinal, slot binding, source and BLAKE3
digest of the exact bytes in `bridge_slot` into `head.parts`. Separating
the binding from the body lets recovery verify the expected digest even
if that body is entirely absent. Witness `bridge_damage` in key order.
Recompute it and check both indexes on reopen before advancing a witness.
At a cut remember occupied slots, not bodies. `discord_part` with no
offered bytes reads an occupied slot and verifies it against the manifest.
An exact retry leaves the witness alone.

| Settlement | Transition |
| --- | --- |
| Prepare | During verified replay compute the exact ordered custody digest, its survivor subsequence and fingerprints of the ordinals to remove. Keep no deleted bytes. Collector excision uses the same rule without suppression. |
| Publish | Under the writer lock require the witnessed roots. Delete only planned ordinals, comparing each returned slot, binding and expected body digest to its fingerprint. Triggers are disabled. Publish the survivor root with suppression; any structural mismatch aborts and fences. Recheck the full relation before witness recovery. |
| More deletes during replay | Revoke leases and gate each new key immediately. Extend with the exact witnessed General suffix. Settle the complete prefix now, leaving suffix deletions as gaps for the next replay. Do not restart for each delete. |
| Follow-on replay | Open a fresh transfer generation for unaffected slots. No proof or release of a gated part. Extend both ordered digests from the reader's last part ordinal through newly witnessed custody before publication. Bound this work by WAL admission. On WAL cancellation fence further fills until the next successful settlement. |

A nonempty WAL is itself the durable signal to
retry truncation on verified reopen. Do not persist a second marker.
While running, a busy reader leaves `discord_cleanup_pending` true.
Retry after each successful commit until the checked truncation succeeds.
Report other checkpoint failures through the cleanup status without
rejecting an unrelated committed write. Neither a successful transaction
nor an empty WAL proves cleanup of non-SQL copies. This trial scans the
custody relation at a cut. Budget
5 seconds (about 10 worst case) for a million synthetic messages, under
200 ms for interactive pages and no stalls in chat. Keep all verification
and cancellation checks. Ordinary carriers must not require a full cut.

`live::bridge::tests::scale::million_detached_messages` (`--release
--lib -- --ignored --nocapture`, filter by test
name), Linux x86-64 on a laptop, 2026-12-18: 15,625 signed carriers,
1,000,000 detached synthetic messages without media. SQLCipher database
472,162,304 bytes. Batched fixture creation 281.14 s, reopen 5.52 s.
Full cuts 13.52 s then 12.24 s, **over budget**. Verified 100-row windows
at newest/middle/oldest 3.29/2.86/2.86 ms then 3.48/3.01/3.09 ms.
These are in-process reads, not UI latency. No cache drops. Do not run
this full cut per incoming page or on the interactive thread in production.
For v0.1 a one-off 12–13 s background audit is acceptable if chat stays
responsive and ordinary ingestion avoids a full cut per page. Measure
those independently. With the full guild mirrored, even one new page per
second could starve a reader that restarted on each arrival. Incremental
admission of ordinary carriers is therefore a v0.1 requirement.

Background rerun with a second signed chat author, 2026-12-18, same
machine and scale, with other builds running: 472,293,376 bytes, fixture
229.22 s, reopen 8.24 s. Cuts took 23.09 and 13.99 s, over budget.
During each cut, 100 General messages were composed, sealed and committed
individually. Worst send 5.92 and 6.34 ms; final writer publication
0.75 and 0.89 ms. Verified 100-row windows took 3.09–7.24 ms.
This measures concurrent in-process storage, not the UI, deletion settlement
or sustained traffic at the WAL admission limit.

WAL pressure rerun (same machine, 1M rows, 472,174,592 bytes): reopen
10.99 s, cuts 16.22/15.70 s, worst of 100 sends 153.91/5.69 ms, publication
0.57/0.51 ms, windows 3.03–3.49 ms. Three times, 1 MiB draft writes grew
the WAL past 16 MiB during preparation. The next General append, including
cancellation, join and checked truncation, took 27.48/24.45/24.46 ms and
left 12,392 bytes each time. All three cancelled results were discarded;
a fresh audit published and served a verified window.

| Background preparation | Transition |
| --- | --- |
| Start | The locked writer checks the witness and reader permission. Give one worker a query-only SQLCipher connection, the roster and fixed input identity. It cannot publish results or mutate custody. |
| Running | Replay General, check suppression and custody, and build the body-free order in one read transaction. Packet replacement, controls or excision cancel obsolete work. Coalesce invalidations until the worker releases the read. |
| Lost job | A disconnected result channel is not a failed verification. Withdraw the Discord view and leases, stop automatic preparation for this session, warn the user and refuse collector submissions. Safe, General and private chat remain writable. Reopen starts a new verification. A returned storage or integrity error still suspends the writer. |
| WAL pressure | Before admitting another write at 16 MiB, cancel the owned read and wait for its connection to close. Consume its normal completion signal without publishing a cut, then resume verification on the new prefix. An independent reader can still block TRUNCATE; never admit the write in that case. |
| Unrelated input | Safe, receipts and other non-General appends cannot move a General locator. Retain the generation and advance the witnessed input head after commit. A failed write withdraws leases. |
| Ordinary General traffic | After the witnessed commit, verify appended archive frames and derive ordinals from the new input head. Fold into the live cut and retain the checked suffix for any running reader. Ignore ordinals already in its snapshot. A failed fold prevents publication. |
| Ready | Notify the writer after releasing the reader. Retry pending WAL cleanup. Check the witness, input head, roster tip and both bridge roots before accepting a result. Unrelated witnessed draft saves need not discard a cut. |
| Publish | Only the writer can settle new suppression and survivor checks. Publish no generation until settlement succeeds. A cancelled result cannot authorize reads or deletion. |
| Close | Interrupt and join the worker before releasing the profile lock, including on an early error. |

### Live guild traffic

General signing and Discord evidence use the full causal projection.
For a complete, supported, fork-free prefix, also keep the last event
per device and omit Discord carriers from other presentation walks.
Only do this if **every** signed observation is present: a carrier can
be the only evidence of a recovery gap. After installation, extend the
projection only for one new, strictly later observation-only position
that passes ordinary header validation, cites the exact device tip and
has all dependencies. Recompute display markers. Otherwise discard the
view and replay, including on a fill, backfill, fork, contradiction,
withheld run, roster recheck or display change. Staging alone has no
effect. Compare every arrival against uncached replay. See the
[queued-chat measurements](storage.md#million-message-baseline-before-witnessed-settings).

The full cut remains the oracle. A fold is only
an extension of that verified prefix under the same roster. Use the same
General header validation and detached grant checks; never trust a hint
from the sender. Keep no extra message bodies.

| Input | Transition |
| --- | --- |
| Ordinary append, including during cold replay | Check signed archive frames in ordinal order. Require a currently authorized, observation-only position and an unoccupied device/sequence. Validate against authenticated headers and invalid positions. Track exact heads cited before arrival, even across the snapshot boundary. Rebuild on contradictions, possible forks, missing authority paths or dependencies that could settle provisional deletions. |
| Live page, edit, title or backfill | Retain the first frame of each event. An alias of an identical manifest keeps an independent transfer locator without duplicating positions. Index signed revisions by full key. Only verified parts fill gaps. Keep generation, leases and unaffected sources. Notify existing pull passes of new gaps even behind their cursors. On write failure discard the fold. |
| Delete | Cancel transfers and gate every affected key before the next read. Show only gaps there until fresh replay settles suppression or disproves the claim. Revoke custody, confirmation and affected-source searches. Unaffected windows and searches survive settlement. An ambiguous change to the old prefix withdraws the whole cut. |
| Search | Pin one source and its upper key. A new key above it or a different channel cannot invalidate the scan. A changed revision or fill in the pinned range withdraws even an exhausted result. |
| Wave 2 outbound | A Lalia-authored post belongs only to the `#discord-<guild>-<channel>` source window. Identify it by the signed local event until delivery maps it to the Discord ID. Apply the same search invalidation on mapping. No duplicate General or native row. |

Release probe on the same laptop, 18 December 2026: one rare-term search
checked a million positions while 100 signed pages arrived across 20
sources, including ten reversed pairs. Total 65.85 s, no rebuilds or
interruptions. Median/p95/max for 200 verified windows: 5.57/10.09/16.20 ms;
for 100 carrier writes including part delivery: 34.28/79.02/148.44 ms.
Cold cuts took 20.40 and 23.43 s. This measures local storage, excluding
transport, the desktop and collector signing.

Fresh-member rerun on the same machine: 472,203,264-byte source DB.
A new independent member started its own verified replay at the first
carrier. At 2.10 s it had 128 carriers and its first verified 100-row
window after 74 pulls in event-ID order. It had all 15,625 carriers
at 19.08 s and all one million bodies plus the **final** latest window
at 429.23 s. These are cumulative in-process storage times, including
resealing, verification and witnessed writes, excluding transport.
The concurrent search repeated in 81.87 s without interruption. Worst
window 12.59 ms; background append plus delivery median/p95/max
46.90/69.57/205.83 ms. That last measurement spans two transactions.
Worst General send during background replay was 22.79 ms, or 42.88 ms
when cancelling a reader for WAL admission.

`live::bridge::tests::scale::million_delete_burst` uses the same release
command and fixture size. During replay, submit four deletes interleaved
with 128 new pages and 128,000 verified scrollback positions. Record
the longest transfer fence, backlog, worst window and writer publication
time. During follow-on replay, force a fetched page across a fifth delete,
retry under fresh authority and verify all five tombstones. Compare Linux
RSS and peak RSS with glibc's aggregate in-use bytes at each boundary.
The fixture builder shares the process; the high-water mark includes it.
Distinguish reclaimable pages from live data: glibc retains unused worker
arenas after a replacement. The retired cut has no bodies, keys or database
handle. Revoke its transfer leases synchronously, then reclaim its indexes
and trim unused glibc pages on the same audit thread **before** starting
the next read. Queue at most one retirement and one read, fall back to
synchronous destruction on overload, and join before unlock.

Before compacting the cut, the four-delete run (no fifth delete) fenced
delivery for 15.76 s. All 128 queued pages drained by 18.13 s; the slowest
window took 13.87 ms. Writer publication took 163 and 216 ms. RSS was
803,424 KiB at one cut and 1,261,652 KiB with both cuts resident, with
a 1,270,616 KiB peak.

With compact revisions, narrower source keys and lazy General framing,
the five-delete run used 202/406/205 MB of live heap at one cut, two cuts
and settlement. RSS was 295,516/491,720/497,636 KiB respectively. A
diagnostic trim reduced the final reading to 238,320 KiB. Synchronous
trimming on replacement (`1c2003d2`) left 241,940 KiB resident after a
491,936 KiB overlap. All 128 pages finished by 29.81 s after a 26.80 s
initial fence; one stale page (64 parts) retried. The slowest unaffected
window took 16.31 ms. Publication took 155/349/182 ms, including
destruction and trim, versus 121/196/115 ms without trim. These are
separate runs under varying load. Keep the verified old view available
during replay; revisit disk-backed indexes in v0.2+ if needed.

With FIFO reclamation (`03478a27`), peak observed RSS was 492,688 KiB;
one cut used 297,096 KiB and settlement left 242,820 KiB. The initial
fence lasted 17.61 s. All 128 queued pages drained by 19.80 s, including
one stale page retried (64 parts); settlement finished at 46.61 s.
The slowest unaffected window took 13.72 ms. Writer publications took
10.80/57.13/7.53 ms, followed immediately by witnessed General sends
of 5.01/7.09/4.56 ms. The longest combined delay was **64.21 ms**.
These figures exclude the peer command loop and snapshot rendering.

With separate immutable slot bindings and replaceable bodies, including
rewriting survivor masks at settlement, the five-delete run fenced
transfers for 12.20 s and drained all 128 queued pages by 13.09 s. One
stale page retried; settlement finished at 35.36 s. The slowest unaffected
window took 10.70 ms. Publication took 32.76/65.39/23.88 ms; the longest
publication plus witnessed General send took **69.65 ms**. Peak RSS was
493,112 KiB and settlement left 241,420 KiB resident. This measures
ordinary erasure, not the cost of an exceptional body repair.

**Historical inline Discord carrier migration.** Keep the [bridge reduction rules](local-segments.md#bridge-reduction-at-a-cut)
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

With the Wave 3 Files overhaul, replace `network.downloads`, `network.folder`,
`network.folder-sync` and `network.blobs` together. These are independent
of the Wave 1a packet journal. Store jobs and consent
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

`download` uses the public event ID or the private keyed checkpoint as
its primary key, never the ciphertext hash. Two cards can point to the
same bytes without sharing consent. Bind the ciphertext hash and length,
and either a resume offset (with the block-policy tag for private work)
or a cache reference (no offset or policy). Recompute the ordered root
on reopen and before and after a job batch. Unrelated chat writes commit
the root without scanning the cache. A competing `network.downloads` or
`network.blobs` is an earlier trial. Never import or sweep it.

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
generation invalidation, cancellation via progress handler/interrupt, partial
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
| Reading or waiting | Serialize intervening changes before handoff. In v0.1 withdraw the whole generation when its evidence changes, including a late insertion, deletion, filled gap or authority change. Withdraw displayed claims immediately. A still-open consumer starts a new query. Per-key rechecking is deferred. |
| End | Only exhaustion with complete coverage is complete. A missing row leaves sticky partial coverage; an unreadable range terminates partial. Continue to invalidate after exhaustion. |
| Cancelled | Drop buffered hits and reject further visits, demand and stale replies. Scope loss and replacement also withdraw displayed results. Interrupt SQL and check cancellation between records and before publishing. |

The migration comparison may drive all slices synchronously in its one
audited transaction, with no consumer wait or external release. Live
handoffs require a new verified read per slice and another authority and
suppression check at use. A fallback scan of derived rows alone cannot
prove completeness.

**Selected General fallback verification.** Compare a scan of the selected
database with the caller's independent, already reduced General or native
timeline. No hits are released by this gate. Do not build or trust staging
FTS, and do not include private frames, Safe, notes or bridge carriers.

| State | Transition |
| --- | --- |
| Prepare | Under the profile lock, verify the witnessed input chain, signed posts and deposits. Reduce against the selected roster. Pin the exact reader, control tip, input head and chat. Keep only signed order keys and first frame locators with their digests after reduction. |
| Read | In a fresh read transaction, check the pin and seek each candidate by ordinal. Check the original bytes, signed order key and exact conversation before matching. Release the transaction on every offer, interruption or error. |
| Compare | Recheck the pin and cancellation before consuming the current offer, including a buffered hit. Unrelated draft commits may proceed. Compare hits in order and check final coverage against independent replay. Damage, scope drift, cancellation and failed reads cannot establish a successful comparison. |

**Selected local consumer.** One exact chat and one literal per live
profile. Use the existing verified General/native snapshot rows in signed
order, or the current detached channel's verified winners. No second
replay on the command loop. Never search a gap label, placeholder or
superseded body. Local searches stay on the device. Never put a query
in command recall, logs, diagnostics or durable work queues.

`network::history_search::general_prefix_rehash` (release)
measured a recheck after appending one newer row to 100,000 synthetic
General posts. Across eleven samples the median/worst were 30.85/51.19 ms
at 128 bytes of text per post and 144.15/160.01 ms at 1,024 bytes.
This isolates the verified-row digest, excluding projection and UI work.
Cost scales with pinned bytes on the session loop. A million native posts
would extrapolate to roughly 0.3–1.5 s per recheck, not a measurement;
the million-message Discord run uses separate detached channels. Revisit
before native timelines reach that size or rechecks approach the 200 ms
interactive budget. Have the timeline signal a revision change for edits,
backfills or slot transitions at or below the active upper key, replacing
the full digest check with a constant-time revision comparison.

| `history-search` command or event | Local effect |
| --- | --- |
| `chat`, `literal` (1–256 UTF-8 bytes) | Replace the previous search. Pin the control tip and the verified chat prefix through its current upper bound for General/native, or a single Discord source and its latest full key. Count positions once, including gaps and deletions. |
| Selected input changes | Recheck the pinned General/native prefix. Changed positions, slot states or visible text within the bound withdraw the generation. For Discord withdraw on a new revision, backfill or part fill within the bound, or unsettled deletion in that source. Other chats, carrier aliases and newer posts beyond the bound do not change the pin or total. |
| Demand | Return `history_search` with a random `generation`, `chat`, newest-first `hits` (event IDs or stable Discord row IDs), cumulative `checked`, original `total`, `unavailable`, `coverage` and an opaque single-use `next` while more remains. No body or query in search results. Only the current page is retained. |
| `more` with exact `next` | Consume at most one further slice. Stop early at a Discord window boundary. No SQL transaction or stream lives across demands. Repeated or superseded tokens cannot advance the current search. |
| `cancel` with exact `generation`, or pin no longer current | Drop the query, cursor and page. Absence of `history_search` on a snapshot invalidates **all** pages, even after completion. Stale commands cannot cancel a replacement. |

### Wave 3 search settings and coverage

The index and helper are
independent per-device choices. The same shared FTS5 index covers public
General, native and `#discord-*` sources. The offline `search_doc` schema
ties a document to one input ordinal and a unique General event; replace
that identity before indexing up to 64 positions per carrier. Bind stable
documents to the source, full order key and verified winning revision.
Rechecking hits alone cannot establish local absence.

| Local index | Transition |
| --- | --- |
| Off | Search verified history in bounded slices. On disabling, stop index work, invalidate coverage and securely remove existing documents and postings. Do not remove history. |
| On | Build newest first from verified winners, publishing only witnessed ranges. Extend on fold and part fill. On edit, deletion, excision, permission change or repair, replace or remove stale documents and invalidate affected coverage before answering. A gap is not a miss. |
| On with a disk limit | Charge documents, indexes including FTS shadow pages and retained free space against the index budget. Allow for WAL and rebuild space before admitting work. Stop or evict oldest coverage before exceeding the budget; never evict authoritative history. Report actual covered ranges. The limit is not a cap on the profile. |
| Query | Use the index only where coverage and literal semantics are proven. For uncovered ranges use a configured, explicitly permitted helper or scan locally. Merge in full-key order without duplicates. Show “Searched X of Y” during scans and “History still importing; results may restart” during backfill. Only full independent local coverage can establish absence. |

| Remote search | Transition |
| --- | --- |
| Disabled | No query leaves the device. Setting an index limit alone never enables remote search. |
| Enable | Name the helper device and disclose that it learns the query, including when covering unindexed ranges automatically. The helper must accept requests. An always-on home [reader service](personal-history.md#service-accounts) can answer; blind custody alone cannot. |
| Request | On an authenticated full link bind the request to the network, both endpoints, source, query generation, range and required query kind (`literal` in v0.1). Reject an unsupported kind before sending its payload; never reinterpret it as text. Both members must currently be able to read that public channel. Never delegate DMs, Safe or notes. Keep the literal only in memory on both devices. Bound simultaneous work and page sizes. |
| Response | Recheck both permissions before handoff. Return only `(source, key, revision)` candidates in bounded pages. On the asker verify signed evidence, current visible winner, suppression and exact literal locally before display. Discard wrong, missing, stale or repeated candidates. Never trust helper-provided text or a claim of exhaustion. |
| Display | Show verified hits exactly like local results, with no helper or coverage label. Keep partial coverage internal for any helper-dependent range, including after fallback. A helper may omit a hit; even an empty response cannot establish absence. |
| Offline, slow or disconnected | Cancel outstanding helper work and continue locally with visible progress. Resume from the last independently covered boundary, never a helper's last hit. A fresh wholly local pass can establish completeness. |
| Cancel, scope loss or supersession | Stop both sides, discard buffered results and reject late pages. Apply the same withdrawal rules to displayed hits as for local search. |

After v0.1 a semantic query could reuse this request, cancellation and
candidate path for images, video and shared files. The helper would need
read permission for the media it embeds. The asker could verify existence,
signature, revision and access, but not the helper's relevance judgement.

Measure absent indexed terms in a million-message Discord source against
the 200 ms interactive target. The [engine probe](#first-million-row-probe)
used 681 MB including text and about 259 s to build with allocator
security. Compare token costs without losing literal substring semantics;
word-only misses cannot prove substring absence. Exercise both capped
boundaries, edits, backfill, crashes, suppression and index drift against
independent replay. Include lying, silent and revoked helpers.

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

**Managed backups (v0.2+).** Follow the [full-history recovery contract](local-segments.md#encrypted-managed-backups).
v0.1 has no managed backup action. Keep third-party custody isolated now;
publication, catalog persistence, restore merge and UI follow together.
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

**Private text isolation (v0.1 selected trial).** `select_direct_texts`
tests the ownership boundary in memory. A fresh history view needs a
verified directory but no installation key, spool or profile. It is not
a complete backup. When adding managed snapshots, apply the block graph,
recovery floors, suppression, receipts and attachment policy before
exposing history.

| State | Boundary |
| --- | --- |
| Select | Require the locked selected writer, its current device certificate and a complete peer replay. Walk the witnessed input and private chain again. Require the exact private tip. Only authenticated text addressed to or sent by this account qualifies. Verify the original author, role and device even on duplicate occurrences. |
| Membership | Keep the first occurrence of each event, including unsent work, with its original signed wire, origin and receipt time. Index only event IDs from admitted texts. Exclude raw frames, transport jobs, spool files, peer ranges and storage receipts. |
| Reconstruct | Require the pinned network and owner. Check the event ID, original signature and role again. Release no partial result on failure. Return isolated history with no local retry wire or send queue; never feed restored positions to the writer. |

## Release gates and removal

Transferred checks from the retired storage experiments. Test paths below
are relative to `network_log::database::tests`; gates are required before
activating the SQLite writer.

| Property | Evidence or release gate |
| --- | --- |
| Whole batches, rollback and interruption | `writer` and `closure`: interrupt every publication boundary and both sides of the recovery WAL checkpoint, truncate an acknowledged WAL, reject skipped checkpoints. In `lalia-peer` with `--features crash-tests`, `network::paused::sqlite_crash::kill_at_commit` kills the selected writer at reservation, application, commit, witness write, sync, rename and directory sync for Safe, General, Notes, a multi-target draft change, expiry, command recall, private display bookmarks and a two-key Discord suppression batch. Check whether replay needs a new witness, reopen again and post to General. |
| Selected command recall | `database::live::command` compares retries and reopens with visible pairs, checks eviction around hidden and extended rows, distinguishes unsupported maps from damage and refuses to settle a damaged successor. `network_peers` checks first-request privacy, restart and competing legacy files. |
| Forks, gaps, withdrawal, forwarding | `input::position`, `input::forward` and `input::floor::late_contradictions_and_unsupported_siblings_preserve_the_signed_floor`. In `lalia-peer`, `network::general::live` compares the committed prefix, visible slots, signing position and offered deposits with original signed inputs and independent replay after admission, compaction and cold reopen. A late contradiction cannot free a sequence. The greatest usable event ID at equal sequence wins. |
| Discord carriers, revisions, quotas and ties | `input::bridge` checks first carriers, reorder, retry and atomic page admission. `input::bridge::requirements` rejects unsupported General headers, bodies, grants, pages and titles. Core `discord::tests` and `general_vectors` check detached signatures, grants, slot isolation and size charges offline. `lalia-discord` checks new salts on repeated observations. |
| Selected Discord suppression | `database::live::bridge` compares shuffled packets, revocation, retries and restarts with a fresh single cut and an independent deletion set. Check incomplete proofs, mixed edits, independent sources, excision and re-import, stale reads, damage, pinned WAL readers and all seven interrupted writer transitions. Gate: bounded custody, live winner and gap selection, cancellation of outstanding transfers and physical cleanup. |
| Windows, literal matches and cancellation | `input::search`, `input::position::verified_siblings_straddle_the_same_depth_window_boundary` and the `discord::storage` oracle. `database::live::search` checks cancellation, pinned evidence, WAL release and zero-hit continuation across 1,025 siblings. `network::general::live` compares selected fixed-prefix reads to independent replay. Gate: verify bounded preparation and consumer-facing invalidation. |
| Erasure | `kill_at_commit` also interrupts Safe expiry at all seven boundaries. After a clock rollback, check the committed packet set and visible rows, including an unsent Safe post, an unrelated General post and the next signing sequence. Gate: remove every revision, preview, key and recoverable source, including mixed pages. Verify after interruption and reopen, including search and copy. |
| Third-party mail | `closure::member_spool_stays_independent_of_selection_and_closure` checks isolation. `direct::storage` reopens a selected profile, checks active courier mail, quota and expiry, and verifies that only the owner's unsent DM enters the text selection, event list and fresh history. `direct::history::tests::custody` covers third-party peer ranges. Repeat against actual publication, catalog and restore in v0.2+. |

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
  are retired. Refuse orphaned `network.local` and `network.trial` entries
  before opening or initializing either store. Emergency legacy opt-out
  checks the selector without opening history or touching those entries. For
  `network_peers` run `--ignored --exact local_history::historical_writers_refuse_sqlite_profiles`
  with `LALIA_PRE_REACTION_PEER` (`223eb809`), `LALIA_LEVEL_2_PEER`
  (`d660bd18`) and `LALIA_PRE_SEGMENT_PEER` (`b724e3c4`). Each reader
  must refuse its own marked profile before touching even a repairable
  damaged journal, beside a partial or complete SQLCipher store, and
  after journal retirement. Also check the current selected writer before
  use, with an acknowledged post in the WAL after a kill, and after a
  clean reopen and drain. Repeat with fresh SQLite registration.
* The selected desktop and normal peer now use an independent synthetic
  search oracle. The special benchmark dispatch and sidecar reader are
  gone. Keep `crash-tests` out of installed builds. No fixture becomes
  an automatic migration source.
