# Conversation transitions

Design for review. The [wire contract](contract.md#network-direct-messages)
describes the implemented subset. Each table is a reducer: take an event
and a snapshot, return state and effects. Only the shell reads clocks,
calls the network, persists or moves focus. Feed completion events back
with their original profile, operation and identity. Ignore stale results;
an unlisted transition has no effect. Never use a displayed name as a key.

## Linux window close

| State | Event | Next state and effect |
| --- | --- | --- |
| Visible | Window close | Saving; coalesce exit requests, flush drafts and preferences. Keep the window visible. |
| Saving | Save blocked | Visible; cancel exit and offer draft review. Preserve the existing explicit discard decision. |
| Saving | Exit committed | Draining; detach input, stop local media and voice capture and hide the GTK window. Close peer input. Keep the host alive until the peer finishes. |
| Draining | EOF at peer | Drop pending holder work and dials, close voice and routes, checkpoint bookmarks, drain final acknowledgments and close the transport gracefully. |
| Draining | Peer exited | Finish application shutdown. Do not wait for the transport to drain before hiding the window. |
| Draining | Same profile relaunched | Show “Closing previous session…” and wait on the profile's advisory drain lock before launching a peer. No polling. A visible active session still reports the ordinary busy error. |
| Draining | Logout or system shutdown | Capture and playback are already stopped. The window host listens for SIGTERM during the drain, suppressing its default termination. If the drain hangs the session manager can still send SIGKILL at the end of its grace period. Forced process exit releases process-owned locks; recover from durable records on next open. |
| Visible | Switch to setup or rebind voice | Remain visible. Wait for saves and the old peer's actual exit before reusing the profile. Do not interpret this as consent to discard. |

Measure peer EOF to exit with an unreachable enabled holder separately
from visible window close. Assert ordering and successful persistence,
not a wall-clock budget. The transport can spend several seconds draining
an unsuccessful handshake even after its dial future has been dropped.
Acquire the drain lock before hiding, after local saves. Hold it through
peer exit. Use a separate empty `network.draining` file, never a timer,
PID or stale flag. Its existence means nothing without the lock. If it
cannot be locked, keep the window visible through normal shutdown.
The ordinary peer directory lock remains authoritative. Close the voice
link and stop local media before hiding; there is no camera capture.

## Network draft checkpoint

[Encrypted storage](storage-sqlite.md#state-transitions). Keep
one save queue for the window. A reply belongs to its original peer,
profile, request and submitted generation, never the focused pane.

| State and event | Desktop transition |
| --- | --- |
| Opening → peer identifies network | Load drafts before exposing the first baseline. Queue intervening pushes in order. A failed read releases the queue with an unsaved warning, never an empty replacement checkpoint. |
| Editing → changed | Save in the background. Coalesce further typing while saving. A successful reply advances only the submitted generation; it never replaces the editor contents. |
| Saving → permission, history or note frontier changes | Recheck at release. Withhold a disallowed post at its original target. Require a durable frontier for shared edits; on a moving frontier save the guarded copy without automatic retry proof. Keep private typing during a Notes pause. |
| Save fails | Retain typing and show unsaved work. An explicit Send may proceed after a draft-only error if the peer can still sign. A storage fence disables sending. Never release a shared edit on a failed save. |
| Reopen → damaged entry in intact storage | Dart warns that some saved work could not be read. Skip that entry, show verified drafts and resume saving automatically. The next save for that target replaces the unreadable entry. A failed storage commitment follows the [storage fence](#local-history-storage) instead. |
| Reopen → draft recovered | Match exact post and edit evidence. Keep uncertain chat copies as **May already be posted**. Keep a moved or inaccessible note as a local copy. Do not retarget a reply or populate a missing quote from a draft. |
| Close, switch, reconnect or back up | Drain the queue before closing the peer or pinning a backup. A failed save cancels the switch or backup. Only the existing explicit close decision permits losing unsaved typing. Reject late results after replacement. |

## Direct messages

Backend, per signed statement and destination device. The sending device
owns one immutable statement. Fan out to eligible recipient devices and
the author's other devices; never include the author endpoint. The local
row is queued after durable append, sent after the first durable recipient
acknowledgment, never on a mirror acknowledgment or a display event.

| State | Event | Next state and effect |
| --- | --- | --- |
| Absent | valid submit | Persisting; sign once and append locally |
| Persisting | commit / failure | Queued per endpoint and wake links / Absent and refuse submission |
| Queued | full ready writable link, current grants | In flight; push one statement |
| In flight | deferred or temporary refusal | Parked at this statement, service other eligible work |
| Parked | authority converges, capacity returns or reconnect | Queued; wake the affected direction |
| In flight | disconnect before acknowledgment | Queued; resume on link readiness with the same statement |
| In flight | matching acceptance | Recording; persist the acknowledgment |
| Recording | commit / failure | Accepted / Queued with storage warning |
| Queued, parked or in flight | block, pause or endpoint removal | Frozen; cancel sends but finish recording any accepted ack |
| Frozen | unblocked and current bindings eligible | Queued; wake this direction |
| Frozen | matching acceptance from previous flight | Recording; persist ack, do not reopen sending |
| Unacknowledged | original grant no longer valid | Undeliverable; say that delivery may have occurred, never automatically re-sign |
| Any | new eligible device | Add a queued endpoint only if the original statement is still authorized |

Offline work stays queued pending an eligible link. A [courier
deposit](direct-courier.md) does not settle any destination. Receiver per statement:

| State | Event | Next state and effect |
| --- | --- | --- |
| Unseen or durable | authenticated push | Checking; revalidate even a duplicate |
| Checking | invalid signature or wrong participants | Rejected; never append |
| Checking | incomplete authority | Deferred; signal sender |
| Deferred | authority converges | Notify sender to rescan; check again on push |
| Checking | already durable and authorized | Durable; acknowledge without charging twice |
| Checking | blocked or full | Parked without admission |
| Parked | unblock or capacity | Checking; revalidate before proceeding |
| Checking | new and admissible | Appending; reserve quota by account, not link |
| Appending | success / failure | Durable and acknowledge / unseen, release reservation and report failure |
| Durable | local display | Durable; update this device's display point immediately, batch the return of admission credit |
| Rejected | replay | Rejected, no side effect |

Restart rebuilds durable state and never invents an ack.

### Account-private blocks (proposed)

The block belongs to the stable **owner account in this genesis**, not
to a device, a name or a particular revision of the target. Only the
owner's installations get its settings. This replaces the old
device-local rule. A block applies to every device of the target. Public
chat membership and previously accepted history do not change.

Use a signed `directBlock` statement with the network, genesis, stable
owner, signing revision, admission, certified device, stable target,
blocked boolean, fresh 16-byte OS nonce, sorted distinct parent statement
IDs, requirements and extensions. Use the existing deterministic signed
encoding. No wall time. Preserve original signed bytes including unknown
optional detail. Parents are the **entire observed frontier for this
target** when the user made the decision. Require the same genesis,
owner and target throughout the ancestry. Never use an ID from a
different target as evidence that a block was seen.

Reduce the authenticated graph by set union. Keep the maximal statements
(those with no verified successor). **Any maximal block wins.** An
unblock supersedes exactly the blocks in its ancestry. Thus a concurrent
block beats an unblock; merging two concurrent unblocks does not restore
an older block. An explicit unblock after seeing both resolves the race.
An installation counter cannot order another installation, and neither
clock skew nor restoring a writer from backup can give a stale unblock
priority. The nonce distinguishes a repeated decision from a replay.
The graph expresses causal order without trusting a writer's claim that
it saw a whole counter prefix.

Bound a statement to `MAX_WIRE` and 128 parents. To join a larger
frontier, first sign bounded joins carrying the block-wins result of
their named parents; persist them before the final statement. A partial
join cannot weaken the previous result. Walk dependencies iteratively,
deduplicate by signed ID and bound each transfer page and outstanding
request. Never truncate a frontier to fit. Missing predecessors, cycles,
unknown requirements or an incomplete page cannot authorize an unblock.

| Backend state / event | Transition and effects |
| --- | --- |
| First installation, no prior owner devices or private state | Establish the empty baseline under the profile lock. Absence of a journal alone on a paired or recovered device does not prove this case. |
| Upgrade with a verified legacy journal | Replay the **final** local setting per target. Convert each remaining block into a parentless signed block once, in a recoverable migration. A legacy absence or unblock cannot clear another installation's block. Persist a required tag-12 barrier before relying on account-level state so old readers pause. Preserve the legacy bytes. |
| All existing installations upgrading together | Each can certify its own complete legacy migration without first receiving a sibling baseline. Join their signed contributions, using the union of blocks. A complete migration of the existing active device set establishes the first shared baseline. An empty newly paired profile cannot impersonate an existing device's contribution. Recheck the device set at publication. |
| New, paired or restored without a baseline or verified legacy history | Bootstrap over an authenticated link to a current installation of the same stable account or from a verified matching backup. Keep known blocks effective. Fence unknown targets until covered. Report unavailable peers rather than reporting an empty list. A legacy-only peer must upgrade before it can supply a baseline. |
| User blocks / unblocks | Recheck current owner grant and exact target. Immediately gate new work for a block. Commit before success, resumed traffic, sync or receipt. An uncertain write fences both lanes until reopen. Never suppress an explicit block merely because a recovery fence is already active. |
| Negotiation or reconnect | Only on a full link after control convergence and positive private capability negotiation **between distinct current devices of the same account**. Exchange a frozen frontier, then missing signed dependencies in pages, then changes since the freeze. No target, capability hint about blocked status, digest or statement on an unrelated link, public feed, holder, courier, route or log. |
| Receiving a page | Bind the exchange to its connection, current grants, owner, genesis and challenge. Verify each original signature and ancestry. Stage incomplete evidence separately; gate its affected targets. Atomically commit before acknowledging. Duplicates have no effect. Do not let a missing parent or quota refusal block the control lane. |
| Device retired, removed, suspended, disputed or account replaced | Stop that link immediately and discard uncommitted work. Keep previously admitted history and blocks. A historical grant alone cannot authorize new work. Accept retired ancestry on a new device only under a current sibling's signed adoption of the exact frontier after checking historical signatures. A retired key cannot introduce a new unblock. Never transfer state between different stable accounts. |
| Effective block changes | Recheck queued sends, mirrors, courier deposits and pickup, voice invitations, discovery and existing calls as for a local block. Stop affected sends; retain crossing durable receipts. Unblocking wakes eligible work after commit. Never tell the target why a request parked. |
| Disconnection or offline edits | Keep durable local decisions, queue private reconciliation and show pending sync. No connected device can prove that a disconnected writer has no newer decision. Recheck authority on every page and completion; do not call a partial exchange up to date. |

#### Sibling exchange and adoption (proposed)

Use a separate, bounded exchange in each direction on the existing full
link. Check both current grants and a shared stable owner **before**
probing. Do not extend the ordinary cross-account DM probe. An offer is
not an ACK. The reader supplies a fresh 32-byte OS challenge for this
connection and pass. The writer signs `directBlockView` with the same
six scope and grant fields as `directBlock`, followed by the reader's
certified device ID, challenge, frozen map root, exact statement count,
coverage kind, requirements and extensions. The signature adopts the
complete ancestor closure of the named root, including previously
admitted statements by retired installations. It never gives a retired
device the ability to answer a new challenge.

| Exchange state / event | Effect |
| --- | --- |
| Ready / challenge | Freeze the append-order high-water mark and root after completing legacy migration. Report `baseline` only for a verified complete source, `legacy` only for a verified existing installation's contribution and `partial` otherwise. None may bypass an unresolved fence. |
| Verify view | Match the exact source, reader, owner, active grant, network, genesis and outstanding challenge. Equal local root and count already establish possession. A changed root starts a separate candidate; never clear restrictions while waiting for proof. |
| Different graphs | Send parent-first inventory pages of at most 128 statement IDs, with one outstanding page. Request only missing signed bytes and signer hints, one bounded statement per reply. Reuse locally verified evidence for known IDs. Bind page and offset to this view. Never preallocate from a peer count or follow more than `MAX_SET_IDS` distinct IDs. |
| Interrupted or invalid | Preserve current decisions. Treat newly learned targets as unresolved during staging. A duplicate position with different bytes, wrong ID, impossible count, missing parent or final root mismatch rejects this candidate. Do not turn partial evidence into a baseline. |
| Complete | Reconstruct the offered graph independently of concurrent local edits, check exact root and count and recheck both grants. Only then may the receiver admit adopted ancestry. Merge into the **current** graph by union. Publish as one logical unit: persist a required import fence before any intermediate effects and release it only after verified completion. A crash with that fence keeps private traffic paused until verified resumption. Acknowledge only the committed view. |
| Concurrent publication | Queue another pass on a changed root. A receipt covers just the frozen prefix and never marks newer decisions synchronized. A reconnect uses a new challenge. |

If the closure exceeds `MAX_SET_IDS` (1,048,576 distinct statements) or
64 MiB of signed decisions, report **Partial — block history exceeds the
sync limit** locally and to the verified sibling. Do not truncate, sign
a smaller map as complete or discard local edits. Bound sealed staging
to 128 MiB including references and framing; report quota failures
separately. Stage one complete verified import at a time under the
profile lock.

**Atomic journal import.** Use the shared journal's existing atomic
`append_batch` for the entire import, rather than a second file of
decisions and individually committed intermediate roots. Keep a required
begin record with the exact signed view, one changed effect per missing
decision and a matching end record. Check the complete sequence before
publishing; apply policy and custody changes only at the end. An empty
delta need not append anything to prove possession. Coverage changes
require their own durable evidence even when the graph already matches.

| Publication state | Selection and recovery |
| --- | --- |
| Prepared | Seal the exact ordered batch in memory, extending the current private tip. Recheck the current grants. No disk write or receipt on rejection. |
| Fenced | Atomically replace and directory-sync the sealed private head with a pending witness binding genesis, installation, view ID and **exactly two** tips: the old tip and the complete batch tip. Historical readers must refuse this head. |
| Publishing | Append and sync the sealed packets and publish one shared head. The selected journal contains either no import or the whole import. Unselected surplus is subject to normal journal truncation and erasure rules. No independent scratch file to discover or delete. |
| Reopen with witness | Authenticate the selected private chain. Accept only the exact old tip (nothing admitted) or the exact final tip with the matching completed view. Never combine a pending witness with the ordinary one-frame-ahead allowance. Reject every intermediate prefix, fork or extra successor. Unsupported inspection writes nothing. |
| Committed | Replace and directory-sync the private head with the selected single tip before enabling work or acknowledging the import. Any uncertain publication suspends the writer until reopen. Neither recovery outcome requires a live sibling. If the old tip wins, the import was not committed and must be requested again on reconnection. |

**Live sibling lane.** One `block_sync` operation per encrypted full-link
stream. The authenticated connection owns both independent passes. A
dedicated bounded reader handles at most one waiting request while the
writer waits for its reply. The ordinary DM probe and unread queue are
independent. Non-siblings see only the ordinary unsupported response to
an unsolicited probe. They never receive a probe, even for an empty map.

| State / event | Effect |
| --- | --- |
| Current controls sent / policy changed | Coalesce changes. Ask the driver to check both active grants, local signing key and same stable account before sending a probe. On an early deferral, the first authorized reverse probe after convergence wakes the writer. No timer or unconditional probe echo. |
| Probe received | Issue a fresh challenge, replacing this connection's previous incoming pass. Only a challenge authorizes sending a view. Complete migration before freezing or accepting a view. Use `partial` until independent bootstrap evidence is available. |
| Offer | Check signature, challenge and grants. A matching graph permits an immediate committed receipt for possession alone. Otherwise request the first page. |
| Page / statement | Bind replies to the view ID and exact offset. Consume cached statements in order, requesting the first missing position, then the next. Never serve arbitrary ID lookups. Verify historical signatures and stage the statement in the independent graph. Temporarily gate newly learned targets, including courier pickup and voice, without generating durable custody for a speculative block. |
| End | Verify full candidate, recheck current source and destination, commit and reply with the exact view ID. Release this pass's temporary restrictions; other passes' restrictions and durable blocks remain. A receipt acknowledges graph possession, not complete recovery coverage. |
| Invalid, cancelled, replaced or disconnected | Discard the affected pass and release speculative restrictions. Within this session retain the gate for a new positive block signed by the sending installation's **current** grant until its next complete verified pass or loss of that grant. Do not admit partial evidence to the journal. Recheck on a new connection or control revision. The last committed policy stays effective. Report unsupported, staging quota and history limits separately from a confirmed receipt. |

**Proving coverage.** Back up the exact signed graph, its accepted
frontiers including unblocks, the certified grants, and the local
authenticated coverage evidence with the encrypted private journal.
Every new private frame must have a separately understandable block
effect in its authenticated outer payload, even when the inner operation
requires a newer reader. Bind that effect to the preceding and resulting
block-state roots. An unchanged root is an explicit no-change statement,
not an inference from failing to parse a record. The root commits to
the complete sorted map of stable targets and their maximal IDs. Keep
the independently readable changes needed to reconstruct that map;
an opaque digest alone is not a recovery source.

This is a forward-compatibility rule for **every writer** after the
migration barrier. Put `block_effect` alongside `critical`, `requires`
and `record` **inside the sealed tag-12 plaintext**, outside the inner
operation. Read it independently, not by decoding the inner operation.
An unchanged effect names the cached root once, O(1) per ordinary frame.
A change carries the old root, target, exact signed decision and new
root. Keep the signed bytes once, in the effect; the operation refers
to its ID. An upgraded reader must authenticate a future required inner
operation's effect even when it cannot apply that operation. A missing
or unintelligible effect has unbounded scope; never treat it as unchanged.
Test both cases with the same unknown required inner operation.

Use a canonical compressed binary trie of stable 256-bit target IDs.
Hash the empty map, a leaf (target and ordered frontier commitment) and
a fork (first differing bit, left and right hashes) in distinct signed
hash domains. Commit large frontiers with the same trie over statement
IDs in a separate domain. Skip unary branches; shape is independent of
insertion order. Recompute only touched paths, at most 256 forks per
changed key, O(targets + maximal IDs) resident nodes. No scan of other
targets on append. Rebuild incrementally from sealed effects on replay.

**Local bootstrap evidence (proposed).** Keep the device's own origin
separate from the strongest complete view admitted from each certified
sibling. Both survive compaction. A device may receive a baseline without
ever having been a legacy contributor. Count devices, not endpoints,
links, account names, number of messages or the number of imports.

| Evidence / event | Local rule |
| --- | --- |
| First installation | Verify the active signing grant is a signup certificate and there is no other historical device of this stable account, including retired devices. After migrating the final local block set, seal that fact under the private tip before relying on it for a sibling. When approving a first pairing, do this under the same profile lock **before** publishing the new grant. Reissuing an approval cannot manufacture first-installation evidence. |
| Legacy contributor | Accept a verified pre-barrier private history of this installation, or a verified signup frontier sealed at first initialization, before any existing private head. A paired or recovered device with no such history starts `partial`. Start fresh installs a sealed replacement head before opening the writer; retaining the signup key does not count. Neither its new barrier nor subsequent local edits, text or imported views count as a legacy history. Establish origin before enabling any new private traffic. Never infer it from possession of the account root: recovery can move the root. |
| Upgraded contributor with unavailable siblings | Enforce the migrated local set and every verified merge. Continue ordinary DM and voice service even if another device is offline, lost or retired. Availability is not proof of account coverage: advertise `legacy`, never `baseline`, until the proof below commits. A sibling that has not upgraded cannot supply this evidence. |
| No baseline yet | A `legacy` writer certifies only its own completed migration. To form a shared baseline require at least two current devices, this installation's contribution and a verified contribution for every other currently active device. Recheck the whole set against current controls immediately before sealing. Do not infer a first installation merely because all other devices retired. Unclassifiable empty paired profiles require another source or explicit partial recovery. |
| Baseline from a sibling | Verify the fresh grant, signed view and closure. Persist a coverage advance even at an identical root. Recompute the local result from the union, keeping local restrictions and recovery floors. Do not promote a partial-recovery decision to an account-wide baseline. |
| Local promotion | A required sealed `block_baseline` record binds the owner, roster frontier and basis (sole signup, completed contributor set or verified sibling view). It has an unchanged block effect. A crash after importing a contribution but before this record resumes the check; the contribution alone does not release any fence. After publication wake sibling writers even if the graph root did not change. Match receipts to both the root and the offered coverage. |
| Waiting without a legacy contribution or baseline | Keep public chat and the private policy exchange available. Hold new text, mirror, pickup, dispatch and voice work for unresolved accounts. An explicit positive decision is always allowed under current authority. Do not create custody from a provisional restriction. Paused or damaged private history takes precedence over bootstrap; inspection never initializes, migrates or promotes. |

| Recovery evidence | What it establishes |
| --- | --- |
| Current local history | Authenticate all committed ciphertext in order through the selected journal and sealed private tip, including a verified one-frame-ahead suffix. Read the block effects even beyond an unsupported inner operation. Never skip an unaccounted frame or repair an unsupported tip as a side effect of inspection. |
| Same-installation backup | Require the same genesis and installation key, authenticated private chain and sealed tip. Match the current final private tip or demonstrate that it is an ancestor, not merely a higher count or later file time. Verify the block graph, too. |
| Another current installation | Verify its fresh challenge-bound signed complete frontier and dependency closure, including adopted historical evidence. Its **private journal tip is unrelated**. For each target require every local floor ID to be present or an authenticated ancestor of the recovered frontier. Merge concurrent evidence; never replace a known block with an older or unrelated unblock. A complete map proves absence only with complete local coverage. |
| Missing target evidence | Keep a recovery fence for just that target. A valid positive block always restricts; silence, age, membership and delivery receipts never permit. Unknown legacy required semantics with no independent effect can affect any target; they provide no narrower bound. Damaged chains remain paused. |
| Fresh device with no local floor | Require a complete signed baseline from a bootstrapped current sibling or a matching authenticated backup. Merge all available sources. Show remaining offline installations and reconcile on contact. Do not use another unbootstrapped device to certify an empty baseline. |

The evidence proves coverage of **known** decisions, not global
freshness against coherent rollback or a malicious authorized writer.
There is no existing account block backup on blind holders. Legacy
author mirrors carry text only. No new holder or remote storage format
is involved.

| UI state / event | Transition and effects |
| --- | --- |
| Block action | Name the account and network. Explain that the change applies to DMs and voice on this account's devices as they sync. Keep chat history and the draft. Show saving, then saved locally / pending other devices, or a storage error. |
| Bootstrap or recovery | Show “Checking blocks on your other devices…” with [per-device status](contract.md#network-direct-messages) distinguishing checking, unavailable, update needed and incomplete coverage. Keep public chat usable. List unresolved accounts as “Blocked after reset” separately from verified blocks. No automatic unblock on a late reply after an explicit recovery decision. |
| Checking a device | Offer **Stop waiting for this device** for an active incoming pass. Explain that checking resumes on reconnect. Only the peer’s next snapshot can remove that wait; never time out, change blocks or continue automatically. A superseded action cannot stop a later pass. |
| Other installations unavailable | Offer **Continue without my other devices**. Confirm: “Keep the blocks we verified? Anyone whose settings we couldn’t check will stay blocked for direct messages and voice until you unblock them individually. We’ll check again when your other devices reconnect.” Cancel returns to checking. |
| Reviewing block settings | Announce the review heading and focus Cancel. Cancel returns to the originating list or DM. A new available source invalidates partial recovery. While saving keep the review open, including on Escape, until the correlated result, a scope change or a stopped core. |
| Confirm partial recovery | Recheck that no device is checking. Seal the verified frontier, unresolved coverage and individual decisions before resuming. Unknown targets remain locally fenced, including newly discovered historical accounts. Do not sign speculative blocks on behalf of the whole account. Reconcile returning siblings normally: an unseen concurrent block wins; a late unblock cannot clear a recovery fence. A fresh explicit unblock clears just that fence and causally supersedes the known blocks for that target. |
| First encounter after partial recovery | A target outside the verified coverage stays fenced even if newly admitted or never messaged: a disconnected installation could already know it. Show “Blocked after reset: unblock to message” with the individual action when opening that conversation. |
| Conflicting edits | Show the resulting block and allow an explicit unblock after the competing decisions are known. Recheck the frontier at confirmation; if changed, refresh rather than silently clearing a new block. |
| Profile change, stale completion or device retirement | Discard the old request and any loaded list before exposing the replacement profile. |

**Continuing with partial coverage (proposed).** For a newly paired or
recovered installation without a baseline, the local fence is a default
rule with explicit exceptions, not a copy of today's membership list.
It is independent of the signed account graph and of temporary gates.

| Event | Durable rule and UI |
| --- | --- |
| Review | Show the verified blocks and the unavailable devices in Members. Bind confirmation to the local endpoint, genesis, stable owner, current controls, graph root and local recovery state. A changed review must be shown again. An interrupted tentative view never authorizes a relaxation. |
| Continue | Only while checking a supported, writable journal with partial coverage, append required `block_recovery` binding the owner and reviewed state under an unchanged effect. Acknowledge only after the private head is durable. On replay the preceding sealed records supply the exact verified evidence. There are initially no exceptions. |
| New member or late view | Project every other known account without an exception as restricted, including new admissions before any private work. A verified block takes precedence in the display. A late unblock may reveal the underlying fence but cannot remove it. A later verified baseline may be relayed as such; it does not overwrite this local decision. Never count a fence as a block for courier custody or include it in a sibling view. |
| Review unblock | Show the account, network and effect on DM and voice. Echo the reviewed state with the target. If the frontier has changed, the target is under inspection, or the grant has changed, refuse and refresh. Never apply a confirmation to a newer decision. |
| Explicit individual unblock | Sign an ordinary account unblock even for a fenced target with no previous statement. Only its final decision, in a required local `block_resolve` record referencing that exact changed effect, adds the exception. Intermediate joins and imported statements cannot add exceptions. Verify local authorship, target, negative decision and complete observed parent set on replay. A concurrent or later block still wins. |
| A sibling returns with complete coverage | Offer one review when its authenticated baseline matches the complete merged graph, including the local floors. If union changed its root, wait for a matching pass. “Your other device is back. Apply its block list? N people will be unblocked; M stay blocked.” Count distinct current accounts, excluding self and already resolved targets. Preview the exact two groups. Cancel leaves all fences in place. |
| Confirm returned baseline | Require that same current source, admitted signed view ID, graph root, control frontier and local recovery state, with no pending restrictions. A single required `block_apply` with unchanged effect binds the evidence and exact roster frontier. Derive the same groups on replay from the historical roster and graph at this record. Lift only the reviewed unblocked group's fences. Keep existing blocks and the remaining known targets' fences. In the same record establish baseline service and end the default fence for future admissions; those accounts now follow signed decisions normally. A concurrent block still wins. |
| Saving or failure | Keep restrictions in force until the correlated durable reply. Preserve the draft and selected chat; surface refusal in the review. Cancellation sends no command. Discard reviews on profile change. |

Generate permutations of two or more writers, duplicate and reversed
pages, missing parents, crossed block/unblock, same-key rollback, old
signers, late retirement, mixed legacy readers, interrupted migration,
backup forks and missing suffixes. Compare with an independent
reachability oracle. Check wire isolation with a third account and a
holder, including reconnect. Dart and Bombadil should exercise pending,
concurrent changes, unknown targets, recovery and stale confirmations.

### Direct message gaps (proposed)

Use the existing signed `directText` extensions map. Add `"run"` (16 fresh
random bytes per numbering run), `"seq"` (positive CBOR u64) and `"prev"`
(null at one, otherwise the 32-byte signed statement ID at `seq - 1`)
together, without a requirement. Scope by genesis, stable sender, stable
recipient, certified author device and run. A different recipient
must not learn about sends to another thread. Count one original statement,
not pushes, recipient devices, mirrors or courier tickets. This is unrelated
to command `seq`, transport cursors and the installation's private tip.
Preserve the exact signed bytes, including unknown extensions, through
storage, retry, forwarding inside sealed parcels and replay.

| Backend event | Transition and effects |
| --- | --- |
| First new local submit after verified open | Generate a separate run for this conversation and writer. Start at `(1, null)`. Unnumbered history makes no claim and is never counted. |
| Further local submit | Take the checked successor of the last committed local claim and link its ID, even across clock rollback. Sign once. Advance only on the existing private commit. Never publish speculative bytes. |
| Retry, duplicate client ID or uncertain commit | Reuse the original statement for a retry. Resolve uncertain storage by verified reopen before signing again. Never derive the floor from a peer, receipt or display order. |
| Explicit reset, conflicting local claims or lost continuity | End the old run. A failed verification or pin mismatch keeps the existing safety fence; a new run never bypasses it. Only after authorized recovery and verified reopen can a new run start. |
| Counter exhausted | Omit all three hints for further sends in this run. Never wrap or block ordinary sends because of a hint. |
| Direct, mirror or sealed pickup | Require the existing signature, authority, private admission and commit checks first. Apply a claim only on first durable installation. Preserve duplicate handling and ACKs. |
| Missing hint, wrong type or length, zero or wrong predecessor shape | No ordering claim. Keep the otherwise valid text. An unknown **required** feature retains its existing refusal semantics. |
| New observed position | Insert by unsigned sequence in that scope. Compare both present adjacent links, including the successor on late insertion. A missing predecessor alone is not a conflict. |
| Distinct statements at one position or an adjacent ID mismatch | Keep both signed records. Suppress numeric gaps for this scope and show one “Message order unavailable” notice. Never select a winner by arrival order or count one sequence twice. |
| Verified deletion, erasure or expiry | Retain the body-free position and ID when authenticated. It counts as accounted for even if the body never arrived. Suppress its content. Carry any gap notice forward to the next visible observed position in the same run. An unlocated deletion cannot fill an arbitrary slot. Courier storage expiry alone proves no message loss. |

The private head detects a truncated journal, but a backup can roll back
both using the same device key. Until there is a rollback pin independent
of that backup, start a fresh run on **every** writer open. Replay restores
old claims and retry bytes, never the right to extend an old run. With an
independent pin, continuing a run requires matching the verified floor and
predecessor against that pin. Never infer a missing suffix between runs.
This trades detection of trailing loss across restarts for avoiding false
forks on restored devices.

Keep one index entry per **observed** position with event identity, link
and conflict evidence; never allocate for a missing number. For highest
observed sequence `H`, set `L = max(1, H - 255)` (saturating subtraction).
Track individual holes only from `L` through `H`. Within this window annotate
the first observed successor of each contiguous hole with its length.
Keep just one older count, `(L - 1) - distinct positions below L`, using
checked arithmetic. Compute by rank or incrementally as positions leave
the window; a new distinct late position below `L` reduces it once.
Moving the window takes at most 256 slot visits regardless of the jump.
While the older count is nonzero, show “Earlier message history
unavailable” at the first observed position in the window in place of
any numeric annotation there. This folds the leading run into the
summary without presenting a truncated count. Other runs inside the
window retain their own markers. Thus a lone `2^63` costs one
record and one summary. Never send a missing range, start a timer, infer
loss from silence or block any traffic. A signature authenticates a
writer's claim, not proof that the writer sent the intervening texts.
Store runs sparsely: a new run costs one observed record and scalar
metadata, not a preallocated window. Conflict notices affect only that run.
Combine missing counts carried to the same position, using “Earlier
message history unavailable” if any part is unavailable or the sum exceeds
255. A conflict replaces all counts at the lowest visible position (break
ties by event ID). Omit a notice with no visible successor until one arrives.

A newly linked or partially restored device can receive earlier eligible
statements. Show the same counts or “Earlier message history unavailable”
there, relative to what **this device** has received. There is no trusted
join-time sequence floor. Backfill clears the markers. A later signed
position can reveal that a deleted message existed before delivery; the
marker never identifies it or recovers its contents.

Rebuild from verified private records on the current journal.
For [local checkpoints](local-segments.md#logical-state-at-a-cut)
use extensions of the private state root for the writer floor, observed
position index, bounded window and summary. Preserve suppression evidence
and the last signed ID through body eviction. No new head or independent
commit. An older projection without these fields needs verified replay
before using hints, never a guessed empty floor.

| Transcript event | UI transition |
| --- | --- |
| A gap becomes visible | Before its successor show “1 earlier message from this device not received” or “N earlier messages from this device not received”. Break grouping. Use the successor's stable event ID, never a synthetic post, unread credit, notification or selectable body. |
| Late arrival or suppression | Shrink, split or remove the affected marker in place. Insert actual text once at its ordinary `(createdMs, eventID)` position, even on clock skew. Keep the same visible event and pixel offset, selection and display point. Do not reorder existing rows, jump to a gap or mark the new text read. |
| Window moves, conflict or summary clears | Recompute annotations for this device only. Expose notices to accessibility without hidden content. Never use a count from one device to fill another's gap. |

Hegel: compare arbitrary permutations of the same retained subset with
an independent sorted ledger, including duplicates, drops, multiple
devices and recipients, legacy posts, tampering, forks, clock skew,
suppression before arrival, 255/256/257 boundaries and u64 extremes.
Compare final text order and annotations, not arrival-dependent `late`
flags. Interrupt at every private commit boundary, reopen at each prefix
and compare the next send, gaps, ACK and unread state with full replay
under the same run draws. Restore a coherent old profile with the same key:
retries keep their bytes and new sends cannot collide with the lost suffix.
Repeat for checkpoint plus tail before switching heads. Dart and Bombadil:
hold an anchor and selection across gap changes, fill holes while sending,
and check grouping, copy, accessibility and narrow layout.

### Direct text retention and snapshot costs (proposed)

Retain a local author's verified `directText` once behind a shared
immutable byte slice (`Arc<Zeroizing<Vec<u8>>>` owns the original buffer
and wipes it on last drop). Locate the body by the canonical CBOR field boundary
inside those exact bytes, never by searching for a matching substring.
Validate the range and UTF-8 against the verified text before discarding
the decoded copy. Keep the range paired with its allocation. A push
shares the allocation until its exchange ends. A courier seals the same
bytes; neither path re-signs. Received and mirrored posts need only the
decoded body in memory. The encrypted journal retains all original wires.
Temporary verification, serialization and transport buffers are separate
from retained history.

Treat each in-flight push or seal as a read lease. When a local text
is removed, erased or expires, prevent new leases immediately, invalidate
the projection and drop its owner reference. Cancel or finish outstanding
exchanges and drain all leases, including queued sends and their encoded
request buffers, before acknowledging cleanup. Zeroize owned plaintext
buffers on release. This is not a guarantee about copies already sent,
the allocator, crash dumps or physical storage. A member losing posting
authority or a courier ticket expiring does not itself delete local text.

**Open Stage 3 item: local DM deletion.** Specify and implement the
local action, durable suppression, retry cancellation, body-free position
retention and restart behavior. Test deletion before arrival, during a
send and after replay. Keep the [erasure gates](local-segments.md) for
physical cleanup: the legacy journal can recover the original signed
text. Local deletion cannot recall a recipient's copy.

Cache the ordered **body-free** row data per thread. Its revision is
local to that thread and this session. An empty cache means dirty.
Never retain another body in a JSON template. Keep thread names, current
permissions, removal and rejection reasons, holder terms, transfer
eligibility, courier counts and expiry outside the cache. Evaluate them
from the current snapshot inputs, even on a cache hit. A new snapshot
still has to emit every visible body under the full-snapshot contract.

| Event | Thread state and projection |
| --- | --- |
| Open, replay or profile replacement | Start dirty. Do not serialize the cache or share it between profiles. |
| First durable text, late insert, gap change, suppression or row removal | Invalidate the affected thread. Rebuild in `(createdMs, eventID)` order, including duplicate-client ID disambiguation: a late insertion can change a later row's presentation ID. |
| First recipient receipt or display advance including late unread credit | Invalidate the affected thread. A duplicate or mirror-only receipt cannot change delivery status. |
| Roster or author mapping change | Revalidate the cached device-to-endpoint bindings before use. Invalidate on a change, refuse a missing author, and use current authority for pending rows. |
| Dirty snapshot | Build a private candidate, publish the cache only on success. Emit text after checking current visibility. A failed projection cannot fall back to an older view. |
| Unchanged thread, unrelated push or command | Reuse the projection. Apply the same visibility, delivery and courier checks as a cold projection. Do not advance display, credit, ACKs or the writer. |
| UI receives either path | Same wire rows, same revision and command handling as an uncached snapshot. Keep the existing event anchors, selection, unread and draft rules. |

Compare cold and warm output after each generated operation, including
late duplicate client IDs, grant changes, receipts, blocked pickup,
display, withdrawal, expiry, reopen, failed saves and erasure while a
push holds a lease. Check immediate suppression, no new lease, and last
drop before cleanup on both cancellation and completion. Count rebuilt
threads rather than timing the machine. Exercise maximum-size UTF-8,
repeated body bytes in other signed fields and unknown extensions; verify
that retained text and exact retry bytes agree after restart.

### Delivery scans and pressure

The durable index is sparse: store accepted endpoints, never the product
of every row and every possible device. Rebuild each endpoint's accepted
position ranges from its receipts, separately for the recipient thread
and the author's mirror log. Merge adjacent ranges, including across a
late acceptance. A logical rewind to zero jumps over the entire accepted
prefix and skips accepted islands even when an earlier row is blocked.
For `u` unacknowledged rows and `r` accepted runs, a full pass examines
at most `u` rows with `O((u + 1) log(r + 2))` index work, independent of
the length of the accepted runs. A new device with no receipts must
consider its whole backlog. Derive eligibility from the
current grants, block list and original signed participants on every
selection. The original writer scans the recipient's outgoing thread
for a recipient endpoint and the union of its outgoing threads for an
author mirror. A direct acknowledgement belongs to that exact push on
that authenticated connection. A courier never forwards a receipt.
Only the destination confirms prior delivery via courier, in its reply
to the same direct push. Require current grants at receipt time;
never count mirrors. A local block prevents new sends, but cannot
erase a crossing acceptance. Discard results from replaced connections.

Keep one cursor and at most one interrupted position per direction. A
cursor is a local index into append order, not a receipt. Transport holds
one selected push across the exchange. The session serializes its
acceptance before the next selection; an I/O failure suspends the writer.

| Link event | Next scan and effects |
| --- | --- |
| Connected, no positive probe reply | Wait for current controls and probe. No private payload. A local publish or retry can restart an interrupted probe. An explicit unsupported reply ends probing for this link. |
| Successful probe, peer readiness, controls convergence, retry or unblock | Rewind to zero. Check for still-eligible, unacknowledged statements. Never echo a peer probe. |
| New local post | Continue at the cursor, or rewind to the earliest interrupted position if earlier. |
| Selected push accepted | Advance past this position; send the exact statement ID to the driver to record the destination. |
| Explicit deferral or rejection | Advance past this position for this pass only. Authority convergence or a renewed readiness signal revisits it. |
| Interrupted exchange on an open connection | Remember the earliest interrupted position. Keep scanning later statements. At the end, if no wake is pending, request one fresh capability probe even on an otherwise quiet link. Its success rewinds. |
| Recovery probe fails or the renewed pass is interrupted too | Show pending until independent work or reconnect. A failed probe invalidates negotiation. Only local publication, explicit retry, unblock, new controls or a clean pass with an acceptance renews the one-probe allowance; the peer's probes alone cannot cause a loop. |
| Incoming work slot full | Return a bounded deferral. Coalesce a readiness probe when the slot drains; continue handling other lanes and probes. |
| Controls invalidated, link lost or session replaced | Stop sending. Reselection needs a current successful negotiation. No ack inferred from a lost reply. |

The receiver's pure admission decision takes an authenticated origin,
duplicate status, byte count, local block and monotonic time. Mirrors
and authenticated duplicates consume no unread or pacing credit. For
new remote text, enforce 128 unread and 512 KiB per sender account,
burst 16 then ten per second. Only a committed new row charges credit.
The shell holds one capacity subscription while parked. Local display
updates the UI immediately but neither wakes the link nor emits readiness.
Keep displayed credit charged, including for a second device or a new
connection, until the next fixed 30-second boundary on the session's
monotonic clock, with an independent random phase per session so the
boundaries do not track connection or probe times. Schedule just that
boundary when credit is outstanding.
Then revalidate parked requests. Unblock and earned pacing credit also
permit revalidation, never early use of displayed credit. The readiness
probe for a full **transport queue** observes a freed queue slot only,
not the user's display point. A sender hitting the 128-message or
512 KiB limit can infer from a later acceptance that capacity returned.
Batching coarsens that signal to a 30-second interval; it cannot remove
it. No display point or read receipt is sent. Restart rebuilds actual unread
positions and bytes, releasing batched credit, with a fresh burst of 16.

Generate Hegel traces against a separate per-statement and per-device
ledger. Vary publication, link changes, acceptance and lost replies,
refusals, block/unblock, removals, mirrors, late display, clock advances
and restart. Check no ineligible release, no duplicate admission or
charge, no mirror-only sent status, no skipped interrupted position,
and complete draining of the eligible backlog after a healthy rewind.
Exercise the racing wakes and interrupted QUIC streams on real links too.

### Authenticating the private journal

Under the profile lock, traverse private extensions in original order.
The first previous tip is 32 zero bytes. Fold each ciphertext (including
nonce and tag) into the tip with BLAKE3 over `lalia/direct/tip\0`, the
previous tip and the ciphertext. New frames authenticate the previous tip
and genesis as local-frame associated data, using the installation's
direct key. Keep tag 12: a reader that cannot verify a new frame must
pause rather than skip a possible block. Reject unchained frames,
including genesis-only private records from earlier trials. Preserve
original bytes and ordering through public history compaction.

On selected SQLite profiles, the independent `profile.witness` covers
the entire ordered input, including chained private frames. Commit an
import in one FULL transaction and publish the checkpoint before any
effects. Public compaction must preserve the same private tip. A fresh
empty chain can bootstrap only under the usual original-device rule.
An unexpected legacy head or partial file fences private activity;
never repair it from the database.

On legacy journals keep `network.direct-head` separately: a sealed tip under a distinct
installation key, bound to genesis. Never put a tip or receipt on the
public feed. The head detects dropping the end even if the public
journal is replaced with an otherwise valid shorter copy. This detects
accidental damage, partial copies and sync conflicts. The keys share
the profile: it does not defend against a profile writer, coordinated
rollback of journal and anchor, or deletion of both.

| Event | Transition |
| --- | --- |
| No head and no private frames | Empty. Before the first private append durably publish the zero tip. |
| Head matches final tip | Ready. Replay texts, blocks, receipts and display points; rebuild sparse delivery and actual unread credit. |
| Head matches the immediate predecessor of a verified final chained frame | Interrupted commit. Adopt that one extension and finish publishing its tip before enabling private traffic. Never require an acknowledgement to replay it. |
| Append | Seal against the current tip. Durably append to the shared journal, then atomically replace and directory-sync the sealed head. Only then install in memory, acknowledge, or release dependent work. |
| Crash before the shared `network.head` commits the append | The shared log ignores the entire uncommitted tail, torn or complete, and truncates it on the next append. Never reinterpret a malformed **committed** extension as an uncommitted tail. |
| Storage error during append or publication | Suspend the writer. Reopen under the lock to resolve which prefix committed. Never append a second frame against an uncertain tip. |
| Unknown optional operation or extra detail | Warn, preserve exact bytes, advance the authenticated tip. |
| Unsupported required operation, damaged frame, absent head for chained frames, invalid or mismatched head | Keep the original files in place. Show only verified, understood history up to the fault. Disable private delivery, block edits and voice. Reopening after an upgrade or restoring the matching local files reruns verification; never reset the block list or overwrite unknown data to resume. |

Generate crash images from real appends at byte cuts, file syncs and
head publication boundaries. Require exactly the prefix committed by
`network.head`, including every acknowledged statement. A crash between
durable publication and the reply may retain one unacknowledged statement;
its retransmission must be idempotent.

### Private recovery actions (proposed)

Keep public chat available. The first unknown required private operation
stops **application** of the journal. A separate read-only pass may
authenticate the rest of the envelope chain and evaluate independent
block effects. It cannot advance the private head, enable a lane or
mutate consent. A damaged suffix overrides an unsupported warning.

| UI state / event | Effect |
| --- | --- |
| Paused, unsupported | Show the reason, **Update Lalia**, **Export encrypted journal**, and **Start fresh DM state**. Explain that voice is paused because block settings may be incomplete. |
| Paused, damaged or missing anchor | Offer storage and matching-backup guidance and export of recoverable encrypted records explicitly labelled incomplete. No fresh switch from a corrupt or unverified selection. |
| Update Lalia | Explain how to obtain the newer build from the same distributor, close and reopen this profile. Never download or install automatically. Reopen reruns normal verification. |
| Export encrypted journal | Write a new private, non-replacing archive, report its exact path and explain that the original installation key is needed to read it. A failed or cancelled export leaves the profile paused. Do not send it over a peer link. |
| Start fresh DM state | Check sibling and backup coverage first. Show verified blocks, unresolved targets and the partial-recovery choice above. Explain that old conversations and pending sends leave this view, copies already sent may arrive, and encrypted history stays on disk. Cancel is the default. Bind confirmation to this profile, private tip and reviewed block state. |
| Confirm / close / interruption | Show saving until durable completion. Do not send drafts, retry queued text or transfer selections to a new conversation. Show the retained location and reopen before any new private traffic. Ignore stale results after switching profiles. |

The archive contains **only** the exact ordered private tag-12 packets
including unknown bytes, the original sealed private head and a sealed
manifest binding scope, count, framing and digest. Never export the
shared journal (it can contain unrelated plaintext), signing secret or
command history. Keep `network.device` in the profile, neither erased
nor rotated by reset. An upgraded reader with that key can verify the
archive. Without the key the archive cannot restore the messages. Put
managed archives under the same deletion and erasure gates as live
history. List them under “Unreferenced files kept”; external exports are
independent copies and cannot be recalled.

| Backend state / event | Transition and durable boundary |
| --- | --- |
| Paused / export | Under the profile lock stream a verified selection into a fresh private sibling. Sync contents, verify exact lengths, bytes and scope by rereading, then publish without replacement and directory-sync. Never silently skip a missing frame. |
| Paused / fresh requested | Require `paused_unsupported`, a writable, verified shared selection, complete private ciphertext chain and matching anchor or its single authenticated successor. Recheck all scope and coverage bindings. Reject stale requests. |
| Pending send or courier work | Stop admission, drain or cancel outstanding leases, retain accepted receipts in the old selection and recheck its tip. Do not requeue old sends. Preserve already held third-party deposits separately and disable service until explicit review; no silent purge or renewal of consent. Disable global and per-holder DM sending independently of General storage. |
| Confirmed / archiving | Create and verify a managed archive even if a user export exists. Do not alter the old selection on failure. Prepare a new chain from zero with a required fresh-state barrier, recovered block graph and local fences. Never expose an empty unfenced interval. |
| Prepared / switching | Sync a sealed pending witness binding both private tips, exact old and new selections, archive and reviewed decisions. Under exclusive ownership stream the shared journal through atomic replacement, preserving **every** non-private packet in order, all controls and pins. Commit the new private frames in that same selection. Publish and sync their sealed private tip, then retire and directory-sync the witness before reopening. |
| Crash before shared switch | The old private selection is authoritative. Keep the archive. Allow cancel or explicit resume after revalidation. Neither an archive nor a missing head authorizes a switch. |
| Crash after shared switch | Only a matching pending witness, intact archive and exact verified replacement permit finishing the new private tip. Otherwise remain fenced. Before new writes allow the user to return to the archived paused selection by the same guarded replacement. Never roll back non-private work, newer blocks or confirmed sends. |
| Complete | Reopen and verify the selected state under the lock. Fresh numbering runs, empty pending queue, recovered restrictions and no inherited courier permissions. Reconcile newly available siblings normally. |
| Archived DM history / upgraded reader | List managed archives and their locations. Offer **Restore archived messages** only after verifying scope, manifest, complete chain, historical grants and all required semantics. Otherwise keep the archive and explain which update or matching backup is needed. |
| Restore / merging | Merge into the current state under the same guarded publication protocol. Deduplicate by signed event ID, retaining exact bytes, original positions and `(createdMs, eventID)` ordering. Merge block graphs by causal union with block-wins. Never clear an explicit recovery fence implicitly. Preserve suppression, deletion and expiry ahead of any restored body. Union verified receipts by role and endpoint, advance display floors monotonically and preserve late unread exceptions. |
| Restore / interrupted or complete | Archived pending sends are history only: no retries, mirrors, deposits, inherited consent or new ACKs. Keep current independent work. Publish once, verify by reopening and make repeat imports idempotent. Keep the archive intact until commit, then offer the normal retention and erasure choice. |

Inject failures before and after each sync and replacement, including
reopen with the wrong key, unrelated public writes, expired consent,
missing archives, legacy readers and a changed block frontier. Require
either the verified old state or the verified new one and no premature
DM, voice or courier release. Exercise the confirmation and cancellation
in Dart and at both browser widths.

### Direct conversation UI

| UI state | Event | Next state and effect |
| --- | --- | --- |
| Chat | Message or `/query` for one eligible account | Open that DM; no submit, leave the source's unrelated draft intact |
| Editing | valid `/msg` or Send | Pending by sequence and destination; `/msg` opens the DM and keeps its pre-existing draft separate |
| Editing | bad syntax, ambiguous, changed, blocked or unavailable destination | Editing with inline reason; preserve text, selection and focus |
| Pending | durable local row / refusal | Show delivery state / recover the submitted draft without overwriting later edits |
| Queued | recipient ack / terminal failure | Sent / show reason and suppress retry |
| Open | incoming authorized row | Append once; no approval step and no display message to peers |
| Open | removal or block | Retain history and draft, disable sending, describe the cause |

Capability is distinct from permission. Opening a DM for an active,
unblocked member is valid even during a write pause. A write pause stops
submission, unlike simply lacking a current connection.

## Blind storage UI

Use a separate **Blind storage** list in network settings, never Friends.
Bind each command and pending choice to the profile, exact endpoint key
and displayed authority. One correlated write at a time. Recheck on
completion and keep the last committed values on refusal.

| State | Action or evidence | Result |
| --- | --- | --- |
| Founder | Grant a new storage key | Show full fingerprint and warning: older clients may pause sharing until updated. Readers with the frozen Safe protocol keep plain text available. Explain metadata before signing. |
| Designated, disabled locally | Import a matching operator card and enable | Show key, addresses, IP/relay, presence, writer, timing, fetch pattern, exact General and blob lengths, DM accounts/devices and padded sizes. Explain static keys and independent DM sender switch. |
| Enabled | Enable “Carry my DMs” (default off per key) | Explain network-wide correlation and that the recipient may not use this holder, then save disclosure and choice together. Check both global sender flags separately. Pickup is independent. |
| Carry my DMs | Turn off for this key | Stop sending immediately. Keep pickup and other services. Clear the disclosure acknowledgment; require a new one before resuming. Show a failed save even though the switch stays off for this session. |
| Enabled | Enable file ciphertext | Explain repeat-upload linkability, retrieval by any member with the digest and limits of erasure. |
| File offer | Ciphertext exceeds 1 GiB | Show “Too large for blind storage”; the ordinary offer remains available. |
| Held file | Last reference expires | Show “Copy unavailable”. Explain the 14-day limit; General posts do not expire with their files. |
| DM deposited | Lapse, disable or damaged spool | Remove that key from the count; if last, show “Courier unavailable”. Show “Needs new founder grant”, “Disabled here” or “Holder storage damaged” in details when known. Keep direct delivery pending. |
| Enabled | Disable here, including during suspected compromise | Immediately stop local transfers and close history; persist the choice even without founder access. A failed save must be visible before restart. |
| Founder | Retire key | Confirm permanent retirement by fingerprint. Explain that copied bytes cannot be recalled. Replacement requires a fresh key and contact. |
| Designated | Founder succession, void authority or conflict | Show “Needs new founder grant”, “Authority paused” or “Key also used by account revision …”, with full key and revision details. No automatic transfer. |
| Older client | Unsupported critical policy | Existing update-required state, history readable and public controls reconciling |
| General pending | Eligible verified storage proof | Show “Stored” or “Replicated” separately from delivery, with endpoint and commit details |
| General pending | One or more individual refusals | Show “Some copies refused”. Keep independent confirmations, including others from that same holder. |
| Confirmed | Idle connection lost | Keep last verified custody for this profile run, marked offline. Recheck from fresh receipts on reconnect or restart. Never reconstruct custody from a saved listing. |
| Offline | Automatic replacements exhausted after repeated restarts | Show “Storage stalled: repeated restarts”. Wait for new work, a changed path or explicit reconnection. |
| Confirmed | Authority changes, evidence failure, disabled contact, known loss or verified retirement | Withdraw affected proofs. A second holder counts only for the same authenticated deposit and manifest. Recompute on every affected row. |
| General pending | Capacity refusal, missing object, rollback or damaged log | Show “Holder full”, “Copy unavailable” or “Storage history conflict” with key and last verified head. Preserve local history. |
| Settings | Driver stops, profile changes or stale response | Stop waiting; never apply to another profile or key |

Generate reordered replies, profile changes, pending retirement and
authority changes. Walk setup, disable and warning recovery at narrow
and wide sizes. [Blind storage protocol](blind-holder.md).

## Workspace and transcript presentation

| Input | Display and effect |
| --- | --- |
| Named space | Use its chosen name in Overview, Move and activity. |
| Name cleared or never set | Describe the space in Overview and Move by its first conversation and the count of other items. Leave the title bar unnamed. Announce the unread conversation itself in activity. No positional “Space N” label. |
| Empty destination | Offer “New space”; it has no editable name until it contains a column. |
| Wide message | Hang wrapped text and consecutive posts at the first word. Keep the exact timestamp and attribution available to selection and assistive technology. |
| Narrow message | Keep a short message beside the nick, where it may wrap onto a second line. Give a longer paragraph, or a message with line breaks, the whole width under the nick, leaving only the time gutter. Preserve the same alignment through a run; never hide the first visible attribution. |
| Card or preview | Place the block at that post, under its attribution when narrow. The enclosing row owns the menu and selection, the original card owns its permissions and actions. Imported Discord content stays inert. |
| Width, text scale or font changes | Reflow without changing the selected conversation, source text, selection endpoints or scroll anchor. |

Review wide and narrow windows under light and dark **system** settings.
Lalia uses the same dark forest palette in both. Check native dialogs
and pickers separately from the Flutter surfaces.

## Workspace composer

The chat strip has one input below all its columns. Leave the sidebar and
Watch panel outside that strip. All columns end at the same height, with
canvas between the rounded panes and the input. A destination chip names
the active chat and opens the picker. Give the chip a distinct DM treatment
and keep the full destination in its accessible label at narrow widths.

| State and input | UI transition |
| --- | --- |
| No active item or a focused note | Leave the entire strip to the panes. Keep chat drafts; the note uses its own editor. |
| Focus a chat, including by shortcut, picker or stack change | Bind the chip, field, selection, undo, reply, file actions and Send to that chat together. Restore its own draft. Never move draft text between targets. |
| Click or drop in the input under another column | Keep the displayed destination. Only a gesture on the pane itself can address that column. A file drop still needs review. |
| Resize, stack, unfold or open Watch | Keep the same input across the available chat width. Reserve one minimum input height for the whole strip. Preserve log anchors and the six-line minimum of every unfolded stack item. |
| Draft grows or an accessory appears | Use spare height across all columns, then scroll within the bar. Do not fold stacks or change focus to make room. |
| Picker, drawer or dialog opens | Suspend composer input. Cancelling restores the original target and selection. Recheck delayed operations against their original target. |
| Target unavailable, blocked or paused | Keep the existing per-chat draft and disabled-action explanation. Never redirect a submission to a different chat, including Safe. |

The backend receives the same explicitly addressed commands and checks
the same grants. Window geometry never selects an audience.

## Local slash history

One journal per profile and local device, shared by all its conversations.
Entries are `(exact text, bound destination or null)`, oldest first.
Admit a leading single slash only, including arguments. Exclude plain
messages, `//`, IME preedit and programmatic recovery. No sync, exports,
UI diagnostic serialization or logging. Consecutive equality includes
the binding. Keep the latest 1,000 admitted entries.

| Backend state | Event | Next state and effect |
| --- | --- | --- |
| Closed | open | Loading; read and authenticate with device-local key and genesis binding |
| Loading | missing or valid | Ready with empty or restored list |
| Loading | torn final append | Ready with authenticated prefix, warn and compact on next change |
| Loading | unsupported authenticated data | Unavailable, warn and leave file in place |
| Loading | damaged base or interior frame | Keep one private backup intact, warn, then Ready with empty list |
| Loading | read or quarantine failure | Unavailable; surface warning and preserve original |
| Ready | eligible new command | Saving; coalesce, bound, seal and append or atomically compact |
| Saving | success / failure | Ready with new list / unavailable, report failure and preserve disk |
| Saving | another command or close | Serialize after the pending operation |
| Unavailable | submit | Run the command without persisting it or overwriting the file |
| Ready or unavailable | close | Closed; restore only on next initial local snapshot |

**Worker boundary (proposed).** Own one operation at a time. Move the
cache into a blocking worker for initial open and for each eligible save,
including compaction, file validation, non-Unix ciphertext hashing,
backup, staging, replacement and sync. Pass only the command-history
key, genesis, private directory and validated request. The worker has
no network, UI, public history or other signing authority. Keep the
profile lock alive until it has actually stopped, even if the session
fails. Never abandon a blocking task holding a pending write.

| Driver event | Effect |
| --- | --- |
| First correlated successful snapshot request | Start opening; hold this correlation, not the chat loop. Only its completion carries restored history. Unsolicited updates cannot consume the result. |
| New eligible remember request | Transfer cache, retain exact sequence and wait for completion before reporting success. Consecutive duplicates need no write. |
| Active operation | Serialize only history operations. Allow up to 1,000 outstanding `remember_command` requests including the active save (the entire UI recall window); explicitly reject overflow. Later snapshot requests proceed without recall. Continue chat sends, DMs, blocks, network, voice, media, transfer and expiry work. Never publish speculative entries. |
| Worker completion | Return cache only after success. Complete the original correlation once against current view state. On failure or panic disable persistence, fail queued saves, discard the peer cache and preserve disk. Show the existing warning without echoing arguments. The UI keeps its session-local list for Up/Down, including commands accepted during a failed open. |
| EOF, driver failure or profile change | Drain the current worker before releasing ownership. Never forward stale results to another session. |

Keep UI ordering and exact binding rules unchanged. Gate tests on
progress: deliberately hold a worker at a barrier, service unrelated
events, then release it and verify one correlated completion, durable
restart and profile exclusion. Exercise failure and shutdown, not a
wall-clock latency budget.

| UI state | Event | Next state and effect |
| --- | --- | --- |
| Editing | Up with entries | Browsing newest; save original draft, selection, quote and binding |
| Browsing | Up / Down | Older bounded at oldest / newer, restoring the saved draft past newest |
| Browsing | edit | Editing a copy; leave the journal intact |
| Browsing | switch conversation | End browsing and restore the original composer before leaving it; never restore into another conversation |
| Either | submit a command | Editing; remember once, independently run the command against live permission and the original binding |
| Either | active preedit or selection navigation | Leave editor keys to the platform |
| Either | change profile | Drop the old list and cursor before exposing another profile |

Never rebind a recalled or restored name to a different account. If it
cannot be verified, require an explicit destination edit. Storage errors
do not resubmit a command.

## Local history storage

Proposed with [local checkpoints](local-segments.md). Bind every
result to profile, network, conversation, request and view generation.
Only already verified data may be drawn, searched, copied or announced
to accessibility clients. Keep ordinary typing independent of paging.

| From | Event | To | Display and action |
| --- | --- | --- | --- |
| Opening | Authenticated metadata and tail ready | Ready | Replace “Opening history…” with verified channels. Until the [count root and suffix](local-segments.md#resident-windows-and-off-screen-mutations) verify, unread and mentions are unknown, not zero. |
| Ready | Background cut | Ready | Keep the draft, scroll position, date dividers and selection by message identity. No modal or change to delivery. |
| Ready | Scroll or follow a search hit | Loading | Read the required local ranges. Show an unselectable loading row at that edge. Preserve the visible anchor. |
| Loading | Current window verified | Ready | Swap windows within the cache budget. Apply pending edits, hides, reactions and deletions before rendering. |
| Loading | Range unavailable | Ready | Retain anchor and verified rows, show an explicit gap and allow retry. Verification failures fence the affected scope. |
| Ready | Start selection | Selecting | Anchor at a verified loaded row. |
| Selecting | Release | Ready | Keep the verified contiguous selection until invalidated. |
| Ready | Submit local search | Searching | Bind the query to the current view and generation. |
| Searching | Cancel | Ready | Release pinned blocks and reject late hits. |
| Ready | Eviction or changed evidence | Ready | Keep cursors and updated counts. Invalidate affected rows, hits, excerpts, selections, PRIMARY and pending links. Show “Hidden, erasure pending” until verified cleanup, then “Deleted from live history” with the backup warning below. |
| Selecting | Drag crosses unloaded edge | Loading | Pause at the last loaded row. Continue only after admission; never copy through gaps or fetch just for a clipboard read. |
| Searching | Local slice | Searching or ready | Show matches and progress. Allow cancellation. “No matches” requires complete checked coverage. |
| Opening or ready | Repairable state damage | Fenced | “Rebuilding history…” Keep verified rows and show progress. |
| Any | Unsupported state, conflicting evidence or storage failure | Fenced | Distinguish “Update required”, “Storage history conflict” and “Could not save history”. Keep drafts editable, mark unsaved text, disable send and retries including slash commands; never silently queue or discard a submit. |
| Fenced | Reopen verifies the pinned tip | Ready | Re-enable authorized actions. Do not auto-send a draft. |
| Any | Profile, pane or query changes | Opening or ready | Cancel obsolete work, release credit, discard late results and clear stale caches. |

**Deferred remote reads.** Connecting without trusted state shows
“Checking recent history…”. Fetching leaves an explicit gap until verified;
distinguish missing access from “Copy unavailable”. Remote search explains
access-pattern exposure, never transmits the query and reports incomplete
coverage as “No matches in checked history”.

### Encrypted managed backups

Proposed [backup and restore states](local-segments.md#encrypted-managed-backups).
For fresh sign-in from peers, see the separate
[message history states](personal-history.md).
Bind reviews and progress to the exact profile and snapshot. Announce
warnings to accessibility clients. Default to Cancel.

| Event | Display and action |
| --- | --- |
| Before backup | “This encrypted backup includes your messages, private conversations, notes and drafts. If you delete something later, it can still be read from this backup. Keep the backup key separate and safe. You’ll need it to restore.” Explain how to save and verify the key before proceeding. |
| Backup in progress | Show saving, copying and verification. Ask the user to re-enter the recovery key and test-decrypt the manifest before reporting success. Distinguish cancellation, unverified keys, a changed snapshot and an incomplete backup. Never present a partial copy as complete. |
| When deleting | Show **“Older backups may still contain what you delete.”** with the delete action and retain the warning on completion. Link to the backup list. Do not delay suppression for a backup check. |
| Backup list | Label affected snapshots **Contains deleted content**, including offline ones. Show **May contain deleted content** when coverage is uncertain. Do not imply that deleting from live history recalled a copy. |
| Rotate backup key | “Future backups will use a new key. Keep your old key to open earlier backups.” Verify the new key before switching. |
| Forget this backup | “This removes the backup from this list and stops tracking later deletions. It does not delete the backup file.” Require explicit confirmation. |
| Before restore | Identify the backup, account and network. Show its warning and explain: “This restores messages, notes and drafts. Nothing will be sent. Known deletions stay in effect. If this is your only copy, it may bring back things you deleted after the backup.” |
| Restore in progress or failed | Show verification and merge progress. Preserve current work. Explain missing parts, a wrong key or conflicting history without showing unverified content. No destructive replacement. |
| Restore complete | Show recovered conversations and notes, separate conflicting drafts and identify historical unsent items. Keep gaps visible. Do not treat restored text as a new send or proof of delivery. |

Keep the separate whole-profile guidance available: “For an independent
copy, fully quit Lalia and back up the entire profile directory together.
Protect that copy: it contains your identity and keys, and later deletions
won’t remove messages from it.”

## Transcript dates

| State | Event | Display and copy |
| --- | --- | --- |
| No preceding dated message | First loaded message with a valid timestamp | Show a centered divider above it in the owner’s chosen format: `Tuesday, 15 December 2026`. Private builds use Concourse with tabular figures and `case` only for uppercase labels. |
| Dated message | Next message | Compare local calendar dates at the two instants. Show a divider and restart attribution exactly when they differ, including midnight and backwards jumps. Never reorder messages. |
| Any | Gap, absent or out-of-range timestamp | No invented date. The next dated message starts a new run. Always repeat the divider after a gap, even on the same day. |
| Any | History prepend, replacement, new day or timezone change | Derive dividers from the new neighbours and each instant’s local offset, including DST. Dates are absolute, so midnight alone does not rename yesterday. Refresh on local zone notification and foregrounding. |
| Selecting | Pointer on a divider | No selection starts there. A divider is decoration of the following row, never a log position, action or highlight. Preserve message anchors through prepends. |
| Selected | Copy multiple messages | Insert `-- Tuesday, 15 December 2026 --` at a new dated run between selected posts, never before the first. Use ordinary `:` in copied clocks regardless of shaping. |
| Selected or retained | Local timezone changes | Reformat the same range for future copies and refresh the offered text only if GTK still owns that PRIMARY claim. Do not take ownership back or rewrite CLIPBOARD. |

Check random forward and backward sequences across spring and autumn
offset changes, and prepend while dragging across midnight.

## Transcript selection

Selection is local to one visible log in one profile. Keep the composer
and its draft focused. Use message identities and log order, not painted
text fragments: the list recycles rows and hides repeated attributions.

| State | Event | Next state and effect |
| --- | --- | --- |
| Idle | Primary mouse drag wins over a tap | Selecting; anchor the message and body offset, activate its pane |
| Idle | Single primary mouse click on a link | Open after release and expiry of the double-click interval, only if still in the same context. A separate click in the same log does not cancel it. Keyboard and touch activation remain immediate. |
| Idle or selected | Second mouse press on the same text within the double-click interval (press to press) and five logical pixels | Selecting; cancel the matching pending link open and select the Unicode word under the pointer, including in a nick or link. Dragging extends by whole words in either direction, keeping the last extent over a history gap. |
| Selected | Third matching press | Selecting; select one rendered message body, including wrapped lines and all paragraph breaks, without time or nick. A file card has no selectable body; its nick cannot expose hidden text. Dragging extends by whole messages. |
| Selecting by word or block | Release, with or without dragging | Selected; claim PRIMARY on GTK as for an ordinary drag. Across messages keep attribution and log order; word drags trim the outer bodies to word boundaries. |
| Selecting | Move, including dragging beyond the viewport | Selecting; highlight a body substring within one post, or whole messages between the two rows, in either direction. Scroll at the edges. |
| Selecting | Release | Selected if nonempty, otherwise idle. On GTK put the selected text in PRIMARY only. |
| Selected or copied | Ctrl+C, platform Copy shortcut, or right-click → Copy | Copied; write the highlighted text to the clipboard and keep the highlight for another copy |
| Selecting | Wheel or edge scroll | Extend to the row now under the pointer; dragging a scrollbar thumb scrolls normally |
| Selected or copied | Wheel scroll or window deactivation | Keep the selection, including PRIMARY for pasting into another app |
| Selecting | Window deactivation or pointer cancellation | Idle; cancel the unfinished drag |
| Selected or copied | Type, move the caret, click outside the log or cover it with a dialog | Give Copy back to the editor and clear the highlight. Keep GTK PRIMARY and track its source range. |
| Any | Middle click in a GTK composer | Paste PRIMARY as text at the click only if the same profile, chat and editor are current when the read finishes. Keep PRIMARY for repeated pastes. Never attach or submit. |
| Any tracked range | History inserted above | Remap the same messages by identity, including the drag anchor |
| Any tracked range | Selected message edited or deleted, or insertion inside the selection | Idle; drop the invalid range and release owned PRIMARY |
| Any | Primary click in the log, new composer selection, chat, pane or profile switch, or core stop | Idle; clear the highlight and release owned PRIMARY |
| Any | Another application claims PRIMARY | GTK transfers ownership and discards the old text. Never reclaim it without a new selection. |
| Composer | Mouse selection ends with a nonempty range on GTK | Claim PRIMARY for exactly the selected draft text. Release that claim if the selection changes, the draft changes, the profile or chat changes or the core stops. |

On X11, other clients can read PRIMARY. Selecting text with the mouse
can expose an unsent draft, including a secret, without an explicit Copy.
Keyboard-only draft selection does not offer text to PRIMARY.

Copy a body substring verbatim. For whole messages use one line per
message, `HH:MM <nick> text`, with the local clock when available, the
same names and reply markers as the log, and filenames in place of file
cards. Keep brackets and edit markers for Discord imports. Fold embedded
line breaks, skip history gaps, and omit controls, delivery labels and
reaction counts. Never insert a new arrival into an existing selection.
Release only the original GTK claim; never clear another application's
selection or the explicit clipboard.
Test forward and reverse drags over varying numbers of grouped messages,
both copy paths, scrolling, stale paste, and the original per-post actions.

## Shared content in a conversation (proposed)

Use the same transitions for each supported conversation. The network
driver supports [files and previews](files.md#public-channel-posts),
[Watch Together](watch.md#other-public-channels) and one
[live folder directory](library.md#live-network-folders) in General and
other public channels. DMs have [private files and previews](files.md#direct-messages).
Shared notes currently use General. An action belongs
to the network, local account and conversation where it started. Changing
focus never changes that target. Show the destination and audience before
publishing. Check the relevant grant, full link where required, and
current visibility again in the driver. Safe stays text-only. Never use
a General grant, key or fallback destination to share a private item.

### Files and folders

| State and input | Driver transition | UI transition |
| --- | --- | --- |
| Idle → paste files, drop or attach | Check `file_offer_chats` for public targets or `direct_files` and current private policy for a DM. Review local names and sizes privately. | Show the target, files and cancel action. Keep the text draft. |
| Review → confirm | Recheck the source and authority, seal each file independently, commit the signed offer only after installing verified ciphertext. | Show pending work at its original target. A cancelled or failed file must not appear as posted. |
| Visible offer → download | Bind work to conversation, signed event, sender and ciphertext digest. Resume only a verified prefix. | Keep progress and cancel on the original card. An offer receipt does not mean downloaded. |
| Receiving → complete | Verify length, root and tags before making the cache entry available. | Show Open and Save. Render inline media only from verified bytes of a currently visible offer. |
| Available → open, save or serve | Recheck the offer and integrity. Serving also needs current audience and sharing permission; saving needs a new destination. | Report errors on the card. Never open a peer-supplied path. |
| Any → withdrawal, loss of access or update hold | Stop affected network work. Invalidate pending results and previews that lost authority. | Remove unavailable actions and stale inline content. Keep unrelated transfers active. |
| Files → Share a folder | Scan locally, binding the review to root identity and revision. | Offer this action alongside attaching a file. Show the audience, exclusions and changes before confirmation. |
| Reviewed → publish | Check revision and identity; advertise only approved entries on eligible live links. | Show what is shared and how to stop. Automatic publication needs separate consent. |
| Live → filesystem change or restart | Withdraw during rescan. Restore unchanged approved entries; require review for changes unless automatic checks pass. | Keep the prior approval for comparison. Explain a failed scan and offer Rescan. |
| Live → disconnect or Stop | A lost link invalidates its listing and helper access. Stop also removes the owner's approval, including offline. | Mark follows unavailable. Keep saved copies and local edits. Never replay a listing as a post. |
| Reopen → interrupted download | [Reconcile stored intent and bytes](storage-sqlite.md#files-and-folders-in-a-selected-profile) before reporting readiness. | Resume authorized work on its original card. Show Download for a missing local copy without an active request. A new Download starts a fresh intent; never revive a cancelled private transfer. |
| Stop, disable automatic publishing or unfollow → save fails | Stop the affected work for this session. | Explain that the change was not saved and may revert on restart. Never show a successful stop while a durable approval may remain. |

The [file protocol](files.md#general-network-files) and [live folder
rules](library.md#live-network-folders) define transfer and filesystem
checks. A stale review or completion cannot select a newer file at the
same path.

### Watch Together

| State and input | Driver transition | UI transition |
| --- | --- | --- |
| Full link → mutually ready | Authenticate the link and correlate a clock sample before accepting room state. | Enable eligible file actions. An unresponsive peer cannot hold up chat or another watch link. |
| Idle → host | Check the exact visible video offer and streaming or local source on confirmation. Start a new session paused. | Preview the title and audience first. Real sessions use the file card; sample titles are simulator-only. |
| Idle → invitation | Accept only the authenticated host's valid state. Do not fetch any video. | Show a live invitation at the relevant file, with Join and Dismiss. Do not add a durable message or steal focus. |
| Preview → join | Recheck session, revision, offer and permissions. Start a visit only on host acceptance. | Show pending until the matching answer. Only then open the player. |
| Joined → action | The host orders group actions. Bind replies to the visit and request. Only the current controller may change group playback. | Distinguish group actions from private pause, volume, mute and fullscreen. Keep Leave available during a pending action. |
| Joined → leave, route loss or invalid reply | End the affected visit, release its control and discard pending actions. Do not replay a command whose outcome is unknown. | Stop following the host. A later invitation needs a fresh Join. Other guests stay in the room. |
| Host → explicit end | Freeze the final position for joined guests. Recheck the source before starting another session. | Offer solo playback or a new paused party. Never transfer old invitations or control. |
| Solo → access lost | Restrict an already verified player to local bytes. No new network reads, reload or hosting. | Stop at a missing block. Dismiss releases the player. |

Keep the [watch protocol](watch.md#room-transport) independent of the
window and chat selection. Closing a panel does not end a visit.

### Shared Markdown notes

| State and input | Driver transition | UI transition |
| --- | --- | --- |
| List → create | Allocate a fresh document ID in the selected conversation. Commit a signed creation before advertising it. | Select the new note only in its original conversation. Equal titles are allowed. |
| List → open | Select by conversation and document ID, never by title or row number. | Restore that document's draft and selection. Start in Split when both views fit, Write otherwise. |
| Write ↔ Split ↔ Preview | No edit. | Keep the same text and selection. Preview takes no typing. Returning to the editor restores its input connection without taking focus from another pane. |
| Resize | No edit. | Collapse Split to Write when narrow. Widening a narrow preview brings back the editor alongside it. Keep an explicit Write choice. |
| Saving → saved here → shared | Use the current document's receipts only. | Keep one fixed-width status icon with exact details on hover and for screen readers. Surface sustained waits, offline work and failures without moving the editor on each keystroke. |
| List → hide or show | Local preference only. Keep the signed history, editor state and authority checks. | Hide from this device's sidebar. Show hidden notes from General to reverse the choice. |
| Last creation slot used | Count first appearances in verified order: 16 per stable account, 31 named notes in General. The original `notes` is always reserved. | Explain which limit was reached. Keep editing available. |
| Editing → rename | Edit the first heading through the ordinary change path; retain identity and history. | Update the title without moving the draft or opening another note. |
| Editing → save | Verify access, document ID, base and edit token. Merge with concurrent edits. Commit before reporting saved. | At most one edit in flight per document. Keep subsequent typing separate and apply returned splices to the matching editor. |
| Pending → restart or late response | Reconcile the last committed token for that document before any retry. A remote edit is not an acknowledgement. | Preserve unconfirmed text separately if the result cannot be established. Distinguish saved here from shared. |
| Create → lost reply | The same last local token and original heading return the same ID, even at capacity. Never append another edit. Reject ambiguous or changed requests. | Only the matching command sequence can select the new note. |
| Listed → displaced → listed | Retire every old revision when a document leaves the verified prefix. A returning document starts above that floor in this session. | Preserve drafts separately if their base cannot be established. On restart check the actual text and receipt as well as the local revision. |
| Displaced with committed local text | Offer the sealed local copy read-only outside the shared slots. Do not grant edit access, confirm creation or project an omitted peer edit. | Label it as a local copy. Keep recovery text separate from the shared editor. |
| Synced → missing dependency or conflicting actor position | Keep independent edits. Exclude the disputed suffix and dependent changes; retain competing evidence. | Show incomplete status and alternatives. Do not replace the draft with an empty document. |
| Own edit excluded → continue editing | Start new changes from the verified merge on fresh actor branches, including on a restored writer. A pending original may integrate when its dependencies arrive; a disputed suffix stays excluded. | Keep the latest excluded local text available to copy separately across saves and restart. Retire the copy if the original integrates. Never insert it into the editor automatically. |
| Less than one maximum edit left → Continue notes | Recheck the displayed General prefix and grant. Commit one signed link covering the shared budget. Give every listed note its own new ID, seeded from its merged Markdown. Preserve slot owners. | Only show the remaining edit budget when continuation is available. Explain that all General notes continue together. Until commit keep the current notes and drafts. |
| Continuation committed or received | Freeze the covered notes and start fresh actor positions and prefix counters. Never accept a predecessor edit against its successor. | List only current notes in the sidebar. Open the previous version from the note menu as rendered Markdown with read-only source, Copy and Open current. |
| Reconstructing a continuation | Derive every seed from the verified predecessor on a worker. Recheck the roster and ordered history before display. | Show “Continuing notes…”. Hide cached titles and bodies, preserve drafts and pause their release. Chat remains usable. |
| Reconstruction failed or worker stopped | Discard the partial projection, retaining revision floors. Retry on a different verified note order or roster, not on unrelated messages. | Show “Notes unavailable” in place of progress. Keep private drafts and the same visibility guards. Safe, General and DMs continue. |
| Offline edit or concurrent continuation returns | Use the first valid link in verified order. Keep signed originals and the local copy of a displaced edit. Never replay it as a successor edit. | Keep typing and unconfirmed text as a separate local unsaved draft: “This note moved; reapply your changes.” Show the same direction beside a displaced committed copy. |
| Any → access change | Recheck each document and stop unauthorized publication. | Disable editing safely; never move a private draft to another conversation. |

In General, **New note** starts with a title. Show the audience before
sharing. Create the initial `# Title` as a normal signed edit. Select
the new ID only after its local commit, without waiting for a peer.
If the user has switched away, leave the new note in the original list.
Keep `notes` as the default document. Hiding a note does not delete
any content or release a slot. A rejected creation keeps the title.

Index private receipts once in journal order. Only an applied event from
this installation can activate a bound token. Recheck that condition on
withdrawal and return. Reload a private copy when its latest committed
local event changes. An unrelated post may reveal a contradiction, so
compare the exact ordered note prefix before reusing a projection.

The [edit contract](contract.md#shared-notes) has a 524,288-operation
budget cumulative over the accepted prefix, not a per-edit bound.
Because the budget is shared, a single signed continuation moves the
whole set. No old change or draft crosses the boundary. Test old
writers returning and interruption on both sides of publication.

## Friends

Each profile's backend projects the existing authenticated roster:
unopened → loading → ready on a verified snapshot; ready → ready on a
newer roster, names or link event; ready → unavailable on shutdown or
loss of authority. Forget the directory on profile close. Group devices
by stable account **within the network**. Links annotate rows, never
establish membership. Preserve the network and local account alongside
each selection. Do not infer a cross-network identity from matching names.

For a live account, combine only its active devices. A current online
route wins, preferring direct over relay. A missing route is not evidence
of an offline person. Without a live link say “Not connected”; when the
core stops or cannot interpret a route, show status unavailable. The
local endpoint is “This device”, never a connection to ourselves.
Use that same result in Friends, Members, the DM list and header. Keep
per-device route detail behind disclosure. A transport link is neither
readiness to receive audio nor membership in a Watch room.

| UI state | Event | Next state and effect |
| --- | --- | --- |
| Chat | Friends | Directory; park chat focus and retain pane layout, scroll and drafts |
| Directory | search or expand | Directory with filter and per-account detail; no automatic recipient |
| Directory | roster changed | Recompute matches and remove stale actions, keeping the query |
| Directory | Message in current profile | Check the current roster and block state, then open that account's DM, or remain with a reason |
| Directory | Message in another available profile | Switching; request that exact profile, without sending any text |
| Switching | profile ready | Chat on matching network, local identity and eligible recipient; otherwise directory with a reason |
| Switching | failure or cancellation | Return to directory with the original profile and a reason |
| Directory | Chat or Escape | Restore the prior chat focus and draft |

### Linux: other networks in Friends

Keep one running chat, audio runner and player. **Add network…** in
Friends selects an installed profile folder. Remember only explicitly
added folders and their reviewed network, endpoint and account in a
private local preference under `$XDG_STATE_HOME/lalia` (default
`~/.local/state/lalia`). Never scan for profiles, sync this list or include
it in a profile or managed backup. Keep the return path after a switch
in this window only unless explicitly added. Hide the current profile
from the saved sections; switching never edits the preference.
The extra section shows the network and
local identity, identifies the roster as saved rather than live, and
shares the search box. Distinguish equal names and IDs across sections.
Only the active profile can show presence, change blocks or start calls.

| Backend input | Check and result |
| --- | --- |
| `network friends` | Take the ordinary profile lock; check the installed signing grant, selected history and roster. Project the live member map and names limited to those endpoints. Check DM eligibility against private replay and the independent head, without running delivery, reconciliation or network services. Return only directory fields and restrictions for active accounts, never posts, routes, credentials, historical names or nonmember blocks. |
| Busy, unverifiable or incomplete profile | Fail the lookup. If only DM eligibility is unknown, omit Message. Never initialize an empty profile. |
| `network open NETWORK ENDPOINT ACCOUNT` | Under the chat lock require all three reviewed IDs and the current local grant before running the usual chat. Never fall through to pairing. The recipient is local UI state, not a command-line argument. |

| Friends input | Transition |
| --- | --- |
| Enter Friends | Read the preference and verify each saved binding again under the profile lock. Show the active installation only once, even through another path; remove its shortcut by the exact saved binding. A changed or unavailable folder offers only **Remove**. Forget the projection when leaving Friends. |
| Add network, then choose a folder | Load a saved directory. Ignore cancellation or verification results after leaving this visit. Refuse duplicate profiles. Commit the reviewed binding before showing it as saved. |
| Remove | Forget only this exact shortcut, including a temporary return path. Never edit the profile. |
| Preference edit | Under a local lock, reread, apply just this change and atomically replace. Preserve unrelated edits by other windows. On failure explain inline; never substitute another binding. |
| Local state directory admits other users | Under the directory lock restore owner-only permissions before reading shortcuts. Never follow a link in place of the directory. If the permission change is refused, leave the contents alone. |
| Unreadable preference on load or edit | Under the same lock move the entry itself, without following links, into a fresh private `friends.bad-*` directory. Sync before continuing with an empty list and applying any edit. Show “Saved network folders could not be read and were reset” once inline. If isolation fails, leave the entry alone and report the error. |
| Message in a saved section | Bind the exact folder, network, local endpoint and account, and recipient. Refuse during a call, pending voice consent or playback. Drain drafts and release the old profile as for setup; a blocked save keeps the original chat. |
| New chat ready | Recheck the full identity and current Message eligibility, including blocks, before opening that DM. Never transfer text, focus callbacks or pending commands between Stores. |
| Failed or changed destination | Close the attempted peer, reopen the original by its own exact binding, restore Friends and its query, and explain the failure. If the original also fails, show a reopen error. Never choose a different profile or recipient. |

## Property checks

Drive Hegel and Flutter properties with event sequences and check each
prefix, including interrupted writes, restart, two devices per account,
renames, name reuse, late acknowledgments, block and removal. Check the
outgoing effects as well as visible state. Bombadil walks should exercise
New message, Friends, device expansion, search, Message, block/unblock,
invalid commands with continued typing, history across conversations and
restoring the unfinished draft. No walk may require private data.
