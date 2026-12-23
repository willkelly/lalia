# Voice calls

Reviewed design, 2026-12-14. These are intended behaviours and release
tests. The [native platform plan](platforms.md) puts Linux first. Every
native client speaks the same protocol and uses the same mixing rules.

## Joining and leaving

Start a one-to-one call from Friends or a DM. Join a group from **Voice**
in the sidebar, attached to General or a native network channel. Show the
audience before joining: the two accounts for a call, or all current
members eligible for that channel for a room. Watching a stream never
joins voice. A call stays visible while moving between chats. The footer
shows the room, mic state, mute, deafen and leave. Open the participant
count to message someone, or **Audio** to change devices on Linux.
**Hold to talk** uses the same permission as Unmute. Hold the button
or focus it and hold Space; release, Escape or loss of window focus
requests mute even while permission is pending.

Planned: local volume per person and noise control.
Show who is speaking from locally decoded audio, never from a peer's
claim. Don't use colour or hover as the only indication.

One call per installation. A pure reducer in `backend/core/src/voice.rs`,
driven by the peer, owns a local generation. Every
permission result, stream, device callback and UI action carries it.

| State | Event | Result |
| --- | --- | --- |
| Idle | eligible invitation | Ringing; no capture or playback of remote media |
| Idle | dial or join | Connecting; ask for a seat, muted |
| Ringing | accept | Connecting |
| Ringing | decline, cancellation, expiry, block or link loss | Idle; invalidate offer |
| Connecting | seat confirmed | Listening; show missing pairs as disconnected |
| Connecting | refused, full, cancelled or expired | Idle; show why |
| Listening | explicit unmute, current interval and eligible route, no unanswered outgoing invitation | Permission pending; request mic and start the selected input with transmission gated |
| Listening | unmute on gated route | Listening; explain route limitation |
| Talking or permission pending | route gated | Listening; close gate and invalidate request before changing device |
| Permission pending | permission and input ready for this generation and request | Talking; open the capture gate |
| Permission pending | cancel, denial or input failure | Listening; invalidate the request |
| Permission pending | permission timer expires (30 seconds) | Listening; invalidate the request, show how to try again |
| Talking | mute, input lost, permission revoked or interruption | Close the capture gate immediately, drop queued input and return to Listening |
| Joined | deafen | Deafened; mute, cancel pending capture, silence incoming voice, keep media controls independent |
| Deafened | undeafen | Listening, still muted |
| Deafened | unmute | Deafened; require undeafen first |
| Any non-idle | invite | Same phase; decline busy, do not ring |
| Joined | output or audio focus lost | Suspended; close capture and flush |
| Suspended | newer output loss | Stay suspended; revalidate the new loss under the same suspension request and original deadline |
| Suspended | route and authority revalidated / failure or 30 seconds elapsed | Listening or Deafened / Idle |
| Suspended | deafen or unmute | Suspended; remember deafen, refuse unmute |
| Joined or suspended | peer endpoint replaced | Same phase; deliver replacement to the pair reducer, keeping suspended media gated |
| Any | runnerClosed | Idle; close all gates, invalidate generation and notify peers |
| Any | leave, replaced locally, local removal, invalid authority, profile change or shutdown | Invalidate generation, stop devices, flush queues, close bindings, return to Idle |

Joined means Listening, Permission pending, Talking or Deafened. Suspended
remembers the deafen setting. A join or invitation has a 30-second lifetime
from local issuance or first receipt, never extended by duplication; each
side cancels its own pending operation on expiry. Accept once only while
both are live. Admit at most one ring per account per minute and three
total per minute per listener; collapse simultaneous devices, and don't
queue a ring while busy. The shell delivers `timer(kind, generation,
operation)` events from a monotonic clock. Ignore superseded timers,
including those for earlier requests within the same generation.

Cancel also works while permission is pending. A denied mic leaves
listen-only usable. No automatic unmute on reconnect, route change,
foregrounding or permission grant after cancellation. No call restoration
on restart. Ignore stale events, including late accepts. A local block
suppresses invitations and bidirectional media with that account, not
other participants. No call audio, transcriptions or invitations in
history, archives, logs or diagnostics.

## Membership and transport

### Installed peer driver

The local `voice` operation takes `seq`, `action`, and the current
`generation` from `voice_call`. Use `dial` with `target` (`#general` or
a verified `@` account), `join` with `root` from `voice_rooms`, `move_here`
with `root` and `target` set to the exact `movable` tenure, or one
of `accept`, `decline`, `mute`, `unmute`, `deafen`, `undeafen`, `leave`.
Only `unmute` must also echo the displayed `interval`: the call's
existing listening interval changes on interruption or deafen even
when the generation and route name stay the same. Reject a stale press
both in the UI and at the peer before requesting a microphone.
Reject stale generations, unknown actions and unexpected fields before
changing consent. The connected runner's snapshot reports phase,
generation, active root, output readiness and seats. A transport probe
is never a request to join. An announced room is never an invitation.

| Driver input | Transition |
| --- | --- |
| Dial | Allocate independent root and incarnation randomness. For direct calls send one invite per currently eligible addressed device; never repeat on reconnection. For General announce the signed root and digest. |
| Fresh direct invitation | Verify sender on this connection, exact root, audience and current eligibility. Record the root as seen even when busy. Only the local reducer may ring. |
| Accept or join | Sign a fresh request, send to a live issuer, retain its identity. No output until local confirmation. |
| Idle, sibling advertising its live seat | Show `movable` on the room, including a direct room for this account only. Never ring on this announcement. |
| Move here | Require that exact sibling tenure and connection, allocate fresh incarnation and local ordinal, enter Connecting under the ordinary join deadline. Sign the move request only on this local action. No capture or playback. |
| Seated, move request | Require the same verified account, current tenure, matching roster tip and fresh successor fields. Close both gates and end the old generation before signing the retirement. Send it to the requester first, then publish for reconciliation. |
| Moving, retirement | Accept only the pinned predecessor, connection, requested successor fields and roster view while consent is live. Publish both signatures, inherit the position and start listening muted. On cancellation or mismatch never sign acceptance; retirement alone still stops the predecessor. |
| Successor declines before requesting | Send nothing; the predecessor continues the call. |
| Successor cancels, times out, loses the link, crashes or sees a changed roster tip after requesting | Clear pending consent. Even an unrelated roster change invalidates the move. If the predecessor already retired, never reopen its gates automatically. Show “Moved to *device*” there and offer an explicit rejoin. |
| Predecessor withdraws during the move | Withdrawal of that exact tenure ends the successor branch, including a crossing acceptance. Offer a fresh join. |
| Two siblings request the same seat | Serialize at the predecessor. The first authorized move retires the tenure; refuse the second. Reconcile competing completed moves by retirement ID. |
| Split resolves during a move | Recheck the predecessor before retiring. An accepted move inherits the original claim and priority; on displacement close the successor gates and withdraw its exact hidden tenure. |
| Direct peer retiring | Flush its old binding immediately. Wait up to 30 seconds for the successor proof, without extending on duplicates. Withdrawal ends the call immediately. |
| Retired predecessor, no successor yet | Report `moved_to` (device endpoint) and `rejoin` (root) while a different account is reachable in the room and the retired seat has no successor. Allow `join` on that exact root for 30 seconds, including for a direct room. This is a fresh admission, never restoration of the retired seat. |
| New confirmed projection | End a displaced local tenure, flush displaced remote bindings before allocating replacements, and advertise the changed inventory. Keep unrelated ready pairs. |
| Link or grant change | Recheck pending rings, attempts, signed seat eligibility, exchange cursors and all original media permits before any further forwarding. |
| Runner or channel input | Service one event at a time, rotating the first eligible link. Process control effects and encoded frames synchronously under current authority. Never emit a UI snapshot per media packet. |
| Leave or close | Cancel pending requests. Withdraw a current seat if able, flush bindings, close output, and discard active intent. Preserve evidence for reconciliation. |

The peer owns a single monotonic clock for verification, admission,
reconciliation and pair deadlines. The runner applies the local call's
own deadline. Each connection has one index allocator; each advertised
room on it has independent inventory cursors. Superseded connections
cannot contribute input, queued media or consent.

Retain the active root and the most recent General or sibling announcement per
eligible live endpoint. Keep up to 64 additional recently used rooms
for delayed proofs and withdrawals. Forget a discarded room's link
cursors with it, retaining the session's replay filter. Only a fresh
announcement or local intent can reintroduce a forgotten room.
An inactive General room appears in the directory only while a current
eligible seated endpoint advertises it on its live voice link. Keeping
proofs for late reconciliation does not keep an old room on screen.

Each inbound room control needs at most one immediate reply. Before
consuming it, wait for one room slot without touching the eight reserved
readiness slots. Continue servicing datagrams, runner events, other
links and chat. Coalesce a blocked advertisement or refresh per room;
wake on writer capacity and recheck the audience before sending. On
departure publish a final digest even if the immediate withdrawal could
not fit or the remote party had not established its parent proof.

On projection or transport change, compare each local contact with
the currently authenticated link to that seat. Sign a down edge for an
absent link using the last witnessed connection, even after the socket
has gone. Sign an up edge for a new connection. Use the proposal's
implicit contacts while they match. Coalesce parked contact changes,
and resume at the verification meter's next available instant. An
incoming inventory pass with a parked signer continues independently;
request a fresh advertisement when capacity or missing controls arrive.

The peer's room and pair machines are independent of capture permission.
Each transition rechecks the local roster. Unlisted inputs are ignored.

| Machine and state | Event | Next state and effect |
| --- | --- | --- |
| Room absent | eligible start | Coordinating; allocate call, epoch and local seat |
| Room absent | request join | Request live; start 30-second local deadline |
| Request live | cancellation or expiry | Absent; invalidate request and ignore late proposals |
| Request live | countersigned join before deadline | Verify room and admission, sign confirmation, then Following; gossip and offer pairs |
| Room absent | stale countersignature | Remain absent; no confirmation or seat |
| Either role | eligible group join via this member | Below component limit including reservations, no pending proposal for that account: reserve and sign; otherwise refuse visibly |
| Admission pending | confirmation / cancellation or deadline | Gossip completed proof / release pending slot and send pre-signed abandonment; keep existing pairs |
| Abandoned proposal | valid confirmation crosses abandonment | Count confirmed join once; preserve intervening decisions |
| Either role | explicit device replacement | Verify successor and signed retirement together; revoke old bindings before offering new ones |
| Either role | simultaneous seats for one account | Suppress duplicate, revoke its pairs and ask that device to withdraw |
| Either role | new tenure exceeds account meter | Backpressure that account's proofs only, keep revocations flowing |
| Backpressured | capacity available | Resume proof exchange by digest |
| Either role | merge at or above limit | Keep all eligible accounts and existing pairs; close new admissions until below limit |
| Coordinating or following | local leave | Sign own withdrawal; absent locally; successor takes over automatically |
| Either role | authenticated link lost | Sign loss of that edge, gossip; pause its pair only |
| Either role | unseen valid record, including withdrawal or contact change | Union records, revalidate, recompute role and seats, gossip change; preserve unchanged pairs |
| Either role | local roster change | Revalidate all seats and publishers before accepting further changes |
| Any room | self-removal | Absent; invalidate generation and all bindings |
| Pair absent | eligible mutual membership, fresh full link or explicit rejoin | Offered only with current membership and consent; send local ready |
| Offered | matching reciprocal ready | Ready; allow only bound direction and current generation |
| Ready | fresh peer offer | Offered; flush, allocate fresh receive index and echo new offer |
| Ready | local sequence reaches `u32::MAX` | Offered; discard that frame, flush and rebind before starting from zero |
| Any active pair | receive index space exhausted | Absent; flush and disable voice until reconnect |
| Ready or offered | link lost or replaced | Paused; discard queued audio and reset decode |
| Ready or offered | control stream fails or violates framing | Paused; flush and disable voice on this connection |
| Ready or offered | pair authority disagrees | Paused; close both gates, flush and exchange roster controls |
| Paused or absent | pair authority converges on live link | Offered after revalidation and continued consent, with fresh binding |
| Paused | new full link | Offered with fresh index after revalidation |
| Paused or offered | 30 seconds elapsed | Absent; show disconnected, wait for authority convergence, a fresh link event or explicit join |
| Any pair | withdrawal, block, device replacement or call end | Revoked; never reuse this binding |
| Ready | proposed topology unsupported or missing reciprocal consent | Same path; relay signed record only |
| Ready (future negotiated topology) | both endpoints consent and new path ready | Switch this pair's path; keep both seats and discard old path buffers |

Flutter projects the peer phase, never infers it from a local click.
Track the latest peer revision and at most one outstanding action ID.

| UI state | Event | Next state and effect |
| --- | --- | --- |
| Any local link | absent or unknown status, read-only, restricted or stopped profile | Hide local voice controls and reconnection |
| Any local link | incomplete replay of the local block list | Disable voice, including discovery and invitations, and explain the pause in the journal warning. Optional details that do not affect blocking are safe to skip. |
| Local link connecting | pending peer launch | Show connecting in Devices & recovery; no restart |
| Local link connected | both lanes authenticated | Show connected; no automatic join or unmute |
| Local link unavailable | eligible profile, launch or link failed | Show notice and offer Reconnect voice in Devices & recovery |
| Unavailable | explicit Reconnect voice | Reconnecting; stop accepting actions, save drafts, close chat and release the profile |
| Reconnecting | draft save blocked | Keep chat open for draft review, require another explicit attempt |
| Reconnecting | profile released | Open fresh child and link with capture closed; restore drafts |
| Reconnecting | open failed | Show setup with open-chat error and manual retry |
| Idle or ringing | dial, join or accept | Pending; send once, display muted |
| Listening | unmute | Pending; send once, display muted |
| Pending | repeat action | Pending; no effect |
| Pending | matching completion or refusal | Project confirmed phase and any refusal reason |
| Pending or joined | cancel, mute, deafen or leave | Close gate first, supersede pending action, show muted until confirmed |
| Any | newer authoritative state | Update phase and participants; retain an outstanding cancellation until acknowledged |
| Joined | component reaches or exceeds join limit | Same phase and controls; indicate room full, keep existing participants audible |
| Any | stale generation, revision or superseded completion | No change |
| Any | session closed | Idle; clear controls and participants |

Only a current `Talking` plus an open gate and no pending cancellation
displays an active mic. The sidebar
projects a recessed room tile with the confirmed participants, including
disconnected peers marked as such; changing chats cannot change the call.

### Addressing the Linux call controls

The peer supplies `voice_rooms[].target` from the signed root: `#general`
or `@` followed by the **other** stable account. The two participants
are the original caller's account and the signed recipient, even before
answer, while moving devices or while only one seat is visible. Never
infer the caller from a display name, current chat, first seat or live
link. Include the exact `rejoin` room for the displaced device, without
advertising it to others. Report the audience's `limit` and distinguish
an outgoing `dialing` invitation from an established call waiting for a
replacement seat. These are local snapshot fields only.

| Screen and input | Check and effect |
| --- | --- |
| Idle → Call from a DM or Friends | Address the displayed account in this profile. Explain the two-account audience and muted start before dialing. Never create a DM or move its draft. |
| Idle → Voice in sidebar | Show General's network audience, current rooms and participants. Start a new room or join the selected root explicitly. A full room refuses new joins, not moves. |
| Incoming call | Show the verified caller above Chat and Friends with Answer and Decline. Keep the keyboard where it is. Answer starts muted. |
| Move here or rejoin | Name the verified audience. Require the reviewed root and exact sibling tenure for a move, or the current explicit rejoin offer. Never dial a substitute. |
| Live call | Show the target independently of focus. Distinguish calling, connecting, listening muted, preparing the mic, mic on, deafened and interrupted. Keep Mute available during preparation and Leave during connection. |
| Pending command | Match profile, generation, action and command sequence. Never replay an uncertain command. Safety actions can supersede pending consent. A late answer cannot restore old controls or change a newer call. |
| Cancel before the peer reports a start | Retain cancellation against that request. Leave once on the first confirmed non-ringing call in the immediate successor generation with matching scope and no conflicting root or audience. Never guess a generation, decline a crossing invitation or carry cancellation to a later call. |
| Missing or inconsistent room | Never offer consent against a guessed audience. Retain safe controls for a known live generation. A disconnected runner follows the recovery flow above. |

### Local audio route

`voice_call.route` describes the confirmed output of this installation.
It is not a room property. No device name, route or choice goes into
signalling, history or another participant's snapshot.

| Runner and peer | Call bar and actions |
| --- | --- |
| Waiting for output, interrupted or ended | Clear the route and `output`. Keep interruption and mute status visible. No Unmute. |
| Current Ready or matching recovery Ready | Set `output` and the route together. Ignore stale generations and recovery tokens. A ready output never grants mic consent. |
| `mono_aec` | Show “Mono (echo control)”. Allow explicit Unmute when the call permits. Suggest headphones for spatial audio only once the adapter can select them. |
| `headphones` | Show “Spatial audio”. Same consent checks as mono. |
| `listen_only` | Show “Listen only”. No Unmute. Keep Deafen and Leave. |
| Output present but missing or unfamiliar route | Show “Audio route unknown”. Withhold new Unmute. Never hide an already confirmed mic or take away Mute and Leave on a mixed snapshot. |

For Linux device selection, keep the default path automatic. **Audio**
opens a local list of outputs and microphones, with the current route
marked. Use the existing Pulse context; listing must not open a recording
stream. Bind a selection to the displayed device and call, not a row index.
Show **Use headphones for spatial audio** only on a stereo output.

| Device event | Transition |
| --- | --- |
| Choose another output or change the headphones override | Warn before leaving headphones. Cancel keeps the current route. On confirmation close capture first, discard old timings and reset processing through the existing loss/revalidation path. Keep seats and resume muted. |
| Choose a microphone | Close any old gate and cancel pending preparation. Wait for explicit Unmute before opening the chosen source. Never silently substitute another source. |
| Stream move, active port change, unplug or server loss | Invalidate the selection and override, interrupt the old route, and recheck devices. Never reuse old consent or auto-enable spatial output on a new port. |
| Selected device fails before Ready, including while awaiting revalidation | Keep the existing interruption. Try the system default once on the same recovery token, without spatial audio. Resume muted and show **Selected device unavailable, using system default**. If the default also fails, close the call. |
| Device enumeration or subscription fails | Close the affected streams and show **Can't read audio devices** for this call, including on establishment failure. Recheck the list before reporting any replacement ready. Never use a stale list. |
| List changes while open, call changes or stale completion | Discard invalid choices; refresh the live list or close it with the call. Mute and Leave remain reachable. |

On Linux the existing `lalia/voice` channel connects the call bar to
the audio worker. The peer only needs the resulting loss and Ready
events. The **Audio** panel is inline below the call controls. Use
the worker's current output and selected input (initially system default)
as the initial choices. Keep an edit local until **Apply and mute**;
show the headphones warning beside that action. No saved preference
survives Leave. Never offer a sink's monitor as a microphone.

Subscribe on the worker's Pulse context before inspecting devices.
Identify a device by server index, name and active port within that
context; require front left and right for the stereo option. Volume,
mute and idle notifications alone do not change that identity. Keep
the list current by event, invalidate it on disconnect and check the
chosen device against the actual stream before reporting Ready or
opening capture. A change of either selection uses one output
interruption, so even an Unmute already in transit cannot move to the
new microphone. Retain the Pulse connection across an intentional
switch; never apply a previous server's choice on a new connection.

### Signalling and media

Use authenticated [full member links](contract.md#network-direct-messages)
after controls: both endpoints have verified current grants for this
genesis, with unrestricted network sync. A text-only fallback, restricted
sync permission or withdrawn grant is a safe, limited or removed link.
A critical roster pause means the peer cannot determine current authority;
close all media gates until it can. Probe for capability on unrestricted
full sessions independently of any call or initial roster lag. The probe
and preface carry no call data. No signalling or audio on safe, limited
or removed links. Control goes on a dedicated, ordered reliable stream,
never behind a file transfer or a parked DM. Use bounded messages
(8 KiB), ordinary `requires` and
`extensions` fields, reject unknown requirements before state changes,
and ignore optional additions. No retrying a ring on reconnect.

* The initiator signs a room root with a random 256-bit call ID, initial
  seat, mesh admission limit and scope.
  Advertise a channel room only to eligible members; identify a room by
  original initiator endpoint and call ID, not its title. Concurrent rooms are
  distinct. A direct invitation goes only to the chosen account's active
  devices; the caller commits the first accepted device and cancels
  the others. One seat per stable account. A second device must explicitly
  replace the first; stop the old endpoint before enabling the new one.
  Two partitions can independently confirm joins by different devices
  of one account. A device which has not observed displacement keeps
  working. On displacement close both gates immediately, end local intent
  and withdraw the exact losing tenure even though it is hidden. A
  projection alone never reopens a device. Suppression does not depend
  on the loser staying online to deliver that withdrawal.
* Resolve overlapping claims by originating certified device: the root
  device first, then ascending device ID. A handover inherits the origin
  and its signed departure frontier. Use this priority only to select
  one claim per account; keep the usual position order for election.
  Reprovisioning under a new certificate creates a new priority slot.
  Removal never grants the old certificate a live seat. A reset starts
  a new authority term, independent of the old departure frontier.
* A join commits to the latest verified departures of higher-priority
  origins in its account and term. Use null for none, otherwise a vector
  of withdrawal or retirement IDs in priority order. Above 32 entries
  sign `[count, digest]` instead. Hash `lalia/voice/departures\0`,
  root ID and the concatenated 32-byte IDs with SHA-256. Live issuers
  reconstruct the exact vector locally. Historical readers fetch it in
  pages of 32 under the same cursor as the signed admission. Validate
  count, commitment and terminal availability before replaying roster
  history. Derive ordering and all comparison fields from the proofs.
* Compare prefixes at the first differing priority, with absence below
  presence, then by (ordinal, depth, departure ID) for that origin.
  Per origin keep the maximum (prefix, ordinal, depth, departure ID)
  over signed withdrawals and retirements. Fold from highest priority:
  ignore a stale prefix and include a matching departure. No future
  prefix can enter this fold before the evidence it names.
  The claimed prefix never supplies a verified departure. In particular
  a new H withdrawal citing a missing G departure cannot erase the
  effect of an earlier H withdrawal and revive a crashed L.
  When G defeats H and leaves, H's late withdrawal cannot disturb a
  later join by L that already observed G's departure. Never compare
  different devices' ordinals.
  A mismatched commitment cannot project a seat. Keep the proof for
  reconciliation: a missing departure can arrive later. A stale claim
  cannot match again once a newer departure has been seen. A join
  carrying a forged commitment cannot advance any watermark.
* Thus a competing device can keep talking while partitioned, but may
  lose its seat at reunion even if its rival has already left. Explain
  “Your other device joined during a network split” and offer a fresh
  join with the observed frontier, never automatic microphone access.
* Bind every control and signed record to network genesis, scope (channel
  ID or both stable accounts), call ID, type, issuing device, grant and
  seat incarnation. Validate the live sender against its authenticated
  link and verify each relayed signature independently. A room record
  authorizes **no** audio by itself: each pair must exchange `ready` on
  their own live connection after independent consent to this exact call.
  Per pair: offered → ready only after matching reciprocal `ready` on
  the authenticated link. Bind both grants and seat incarnations, call,
  direction and a digest of the two endpoints' verified scope eligibility.
  Do not bind the global roster tip or the room revision. Invalidate a
  ready proof only on a change to those facts or loss of authority. A
  mismatched pair exchanges roster controls first; never take a remote
  digest as proof. Unrelated roster edits and room additions leave pairs
  ready. A link replacement pauses that pair, drops buffered media and
  requires fresh `ready` and stream identifiers. A withdrawal revokes
  the old binding permanently. A path migration on the same connection
  only updates path limits. One-to-one calls end on either departure.
* Admission is the ID of the verified roster admission for the account;
  a seat incarnation is a fresh random token for each endpoint tenure.
  Each device signs its own join and withdrawal with its certified key.
  A group joiner sends the signed request on its full link to any seated
  member. That member can admit directly, even if the bookkeeper is
  reachable but stalled. Return the countersigned proposal, issuer seat
  proof and reciprocal contact. Only the joiner's **final signature on
  that proposal**, while the original request is live, creates a seat.
  Sign at most one confirmation per request. Duplicate delivery counts
  once. A late proposal cannot leave a ghost seat. If the issuer's signed
  abandonment crosses a confirmation, confirmation wins, even if another
  join used the released slot. Never roll back later admissions.
* **Seat invariant.** Apart from the signed root, a tenure is established
  iff the joiner's signed request and confirmation bind the same valid
  proposal by a member seated and eligible in that proposal's signed
  causal past. Verify signatures, scope, issuer seat proof and both grants
  at the referenced roster frontier. Hold incomplete proofs inert. A seat
  lasts until its own withdrawal, loss of its own grant or eligibility,
  or explicit replacement within that account. Project one device per
  account as below. Election and capacity guide new proposals only.
* A removal ends that member's seat and invalidates decisions whose
  causal past includes the removal. It never invalidates another member's
  confirmed seat, even if the removed member founded the room or admitted
  every other participant. A stale frontier cannot prove wall-clock
  order: treat a join concurrent with removal the same on both sides.
  A partitioned issuer can intentionally continue admitting until it
  learns of removal. Derive eligibility from the entire merged roster
  history: losing and later regaining a grant never revives an old tenure,
  even for a receiver that learns of both changes in a single sync.
  Independently check the joiner's **current** eligibility and every
  live link. Never accept a removed device as a current publisher or
  media endpoint. The same non-cascading rule applies when an issuer
  leaves or loses a device replacement race.
* Recovery revokes that account's pre-reset voice grants, even for a
  surviving device. Pin the latest account reset record ID in each seat's
  signed roster view (the revision ID before the first reset). Routine
  root-key rotations do not change this identity. Concurrent unresolved
  resets grant no authority, following the roster's own rule. On a changed
  identity close gates and show “Rejoin needed after account recovery”.
  A proposal seeing recovery cannot cite the issuer's old tenure. Bind the
  join request to the exact roster tip as well. Require equality with
  the proposal's reconstructed tip: a digest alone cannot prove ancestry.
  Thus a post-reset request cannot be paired with a pre-reset proposal.
  A stale or backdated
  frontier is indistinguishable from a concurrent proposal: preserve
  independently confirmed other seats, subject to the account meter
  and current eligibility. This can occupy capacity, but cannot provide
  a new joiner's consent, ring from an old root, revive the old issuer
  or give it audio.
* Sort by `(join epoch, join revision, stable account, endpoint,
  incarnation)` using the first valid admission in that order. The first
  eligible seat in each connected component keeps its books. Epochs order
  concurrent branches deterministically, **not** chronologically: more
  successions on one side can put its seats later. This affects neither
  speaking rights nor admission validity. Use **signed** contact records:
  each endpoint reports
  its own side of an authenticated link, binding both incarnations, a
  shared fresh connection ID, up/down and a per-side increasing counter.
  Keep only the maximum `(counter, record ID)` per ordered pair of
  incarnations, never per connection ID. An edge requires both
  sides up for the same ID; losing either side suffices to break it.
  Gossip changes across all reachable control links, including alternate
  paths. A missing media pair does not split a connected graph. A new
  join includes its contact with the admitting endpoint. Silence and
  migration on an existing connection are not lost contact.
* On link establishment and unseen changes exchange a digest of the sorted
  signed set, then differing ranges of keys and record hashes, then only
  missing records. Page each inventory, request and reply within 8 KiB
  including framing. Bind cursors to the advertised digest; finish a
  finite pass over that view and coalesce changes into the next pass.
  Run paging on its own lower-priority stream with at most one 8 KiB
  page outstanding per direction, behind ready, revoke and leave. On
  link replacement or a 30-second page deadline discard the cursor and
  outstanding request; resume from a digest on the next link or new
  advertisement. A stalled peer blocks only its own reconciliation.
  Limit contact publication per signer to 32 records/s with a burst of
  64; coalesce to the newest side
  while backpressured. Local gate closure never waits for gossip. Drop a
  superseded contact only after incorporating its maximum. Merge by set
  union plus these maxima. Each receiver meters new tenures per **account**
  across devices, issuers and relays: burst four, replenish four per
  minute on its monotonic clock. Backpressure only that account's new
  proofs; resume by digest on capacity. Never defer a revocation, charge
  a reconnect, or impose a lifetime join quota. A device numbers its own
  tenures monotonically in this call. For each account, signing term and
  certified origin keep the maximum independent admission by (departure
  prefix, originating ordinal, confirmation ID). Include the root as the
  first independent admission. This supersedes the whole older branch,
  even if its successor never withdrew. A higher ordinal with a stale
  prefix cannot supersede a fresher claim. A handover inherits its origin
  and never participates in this comparison. Never compare ordinals
  across devices. Discard retired contact sides. Recheck grants on publication
  and receipt. Reject a removed publisher, including delayed summaries
  after reunion.
  A summary's `(epoch, bookkeeper key, revision)` labels a view, never
  replaces records or proves authority. Start revisions at zero on
  succession with epoch one above the highest observed. A returning
  bookkeeper cannot restore a withdrawn seat.
* An explicit replacement binds the old and new incarnations of the same
  account. The old device closes its gates and signs its retirement naming
  the successor; the new device signs acceptance. The successor inherits
  the original admission position, superseding the predecessor even on
  reunion. For conflicting completed retirements of one incarnation use
  the lowest retirement record ID; revoke the losing branch's bindings
  and show “Call moved to another device” there. Require a fresh join
  if handover cannot complete. Apply retirements before resolving unrelated simultaneous
  seats for one account: keep the highest-priority matching claim, suppress the
  duplicate and ask its device to withdraw. Never auto-unmute.
  A signed withdrawal and retirement of the **same tenure** conflict.
  Withdrawal wins in either delivery order, including over a completed
  move. Keep both proofs with the handover. End that successor branch
  and show “Your other device left this call; rejoin?” there. A later
  retirement of another tenure on a returning device is not a withdrawal
  of the earlier handover: A → B → A → C is valid.
* Each partition continues reachable audio and admits against its own
  component size. Recompute on every merge or split. **Capacity limits
  new joins only.** Concurrent admissions and reunion can exceed it.
  Keep all eligible seats, ready pairs and listener angles; establish
  missing pairs normally. Accept replacements at capacity. If resources
  fail, show the affected links as disconnected, never evict an existing
  participant or pretend everyone hears them.
* Target **16 accounts** including the initiator for the mesh. Measure
  before fixing the shipping limit: 15 decoders per listener and one
  encode per speaker, 480 kbit/s per direction per device at 32 kbit/s
  before headers, relay and control costs. Measure actual uplink, CPU,
  callback headroom and loss on the slowest supported hardware, including
  a reunion above the limit. Allocate new decoder slots off the audio
  thread; do not size the room or mixer permanently to the admission cap.
* Reserve a signed `topologyChange` for a future hosted mixer. Either
  seated endpoint may propose a path for its pair, binding both current
  incarnations, parent path and exact mixer identity. Require both
  endpoints' signed consent to that path. Prefer the lowest record ID
  among concurrent proposals for that parent; endpoints may supersede
  their previous consent explicitly. Other pairs stay on their current
  paths. Unrelated membership changes and partitions do not veto a switch.
  Transfer the signed root, seat proofs, retirements, contact maxima and
  epoch evidence as a self-contained set. Separate each pair's media path
  and binding from its seat. A negotiated cutover would prepare a new
  path before switching, then flush the old path without changing seats.
  Deliver each direction on exactly one path per sample position.
  Overlap at the receiver during cutover and deduplicate on that shared
  position. A listener's mix includes only sources with a mixer path to
  that listener. A combined stream loses local per-person volume and
  individually decoded speaking indicators; disclose this before consent.
  No such switch in this protocol: keep the mesh. Retain authenticated
  unknown records opaquely within the same signed envelope, size and
  issuer limits; include them in digests and relay them without applying
  unknown requirements. A mixer that can hear audio needs explicit trust and consent;
  transport encryption to a server does not provide end-to-end privacy.
* Use Iroh QUIC datagrams on the authenticated pair connection. Its TLS
  protects audio even over a transport relay. Allocate a never-reused,
  receiver-allocated QUIC varint index (shortest encoding) per direction
  on that connection.
  A codec change requires a fresh binding. Pack the destination's index,
  32-bit sequence and one mono Opus packet in
  network byte order. Derive the sample position as sequence × 960;
  rebind before wrap. Recheck on migration; use the smaller of the path
  limit and 1,200 bytes including this header. Refuse unsupported datagrams
  rather than building up a reliable audio backlog. Reject wrong bindings,
  repeated sequences, revoked grants, invalid frame durations and excess
  traffic before decoding. Each binding has a bucket of eight packets
  total, initially full, replenished at 50 packets/s. Rebinding needs
  a fresh reciprocal exchange before the new bucket can be used.
  No wall-clock synchronization or retransmits.
* **Pair handshake.** Each full-link reader accepts one `voice_sync: true`
  subscription. The response stream starts with `lalia/voice` and a NUL,
  followed by big-endian u16-length JSON controls (8 KiB including length).
  The two subscriptions are independent of invitations. Use the TLS
  exporter `EXPORTER-lalia-voice` with the raw 32-byte genesis hash as
  context and 32 bytes of output. Refuse a duplicate subscription on its
  own stream, keeping the first. A missing preface, malformed JSON,
  oversized frame or unsupported requirement ends the voice lane, not
  chat. Ignore optional additions and unknown `op` strings after checking
  the requirements, as for other voice controls above.

  A full connection may arrive before the Linux child has authenticated
  the runner. The session owns one voice lane per connection:

  | Lane | Event | Next state and effect |
  | --- | --- | --- |
  | New full link | runner startup pending | Park at most one incoming subscription; continue normal chat and controls |
  | New or parked | runner authenticated and profile eligible | Opening; after roster sync, send one probe and answer a peer probe |
  | Opening | both prefaces complete on the current connection | Live; keep its index allocator across calls, with media gates closed until mutual readiness |
  | Any | runner unavailable, authority lost, lane failure or link retired | Closed; drop pending subscription and channel, keep unrelated chat traffic independent |
  | Closed | later call or device event | Closed; only a new connection gets a new allocator |

  Without an initial stdin request a parked subscription can wait for
  the connection's lifetime. It owns no audio resources. A local block
  may leave the transport connected; reject that account's room traffic
  before processing invitations, and suppress both directions of media.

  Each side allocates its own **receive** index starting at one. Reserve
  zero, never reset this allocator and disable voice until a new connection
  if all 2⁶²−1 indices are used.
* A `ready` control carries `call` and `commitment` (exactly 64 lowercase
  hex characters each),
  `receive` and optionally `echo` (integers). The commitment is SHA-256
  over `lalia/voice/ready\0opus/48000/mono/960\0`, the exporter output,
  network, genesis, call ID, then `direct\0` or `general\0` followed in
  the latter case by the General conversation ID, then the control sender's
  seat and the receiver's seat. Each seat contributes stable account,
  endpoint, account revision, admission, device, signing key and tenure
  incarnation, in order. Every seat field is exactly 32 raw bytes:
  revision and admission are record IDs and incarnation is the random
  tenure token, not a counter. All other IDs and keys are also raw 32
  bytes; strings are literal ASCII with the indicated NULs.
* The initial offer omits `echo`. Echo each fresh peer index alongside
  one's own. Fresh means strictly above that connection's peer high-water
  mark. Ignore lower indices. An equal index can complete only the current
  exchange: match `(own index echoed, peer index, reverse commitment)`,
  never arrival order. The echo orders the exchange; a sequential index
  is predictable and is not a nonce. A duplicate cannot restart a stream
  or extend the 30-second offer deadline. On expiry become absent, with
  no automatic retry (see the pair table). On a fresh offer while ready,
  or a fresh initial offer while awaiting an echo from a previously seen
  peer index, flush and issue a fresh local index too. Do not reuse either
  index after a pause. A mismatched commitment pauses the pair for roster
  reconciliation.
  A queued render references the binding and the local
  listening interval: neither a rebind nor an undeafen can replay it.
* Check authority on each send and receive and before rendering queued
  frames. On removal, revocation, block or critical roster pause, revoke
  affected bindings immediately, clear pending packets and PCM, and
  discard decoder and jitter state. Never drain that audio on reconnect.
  Stop on the local roster event even if the coordinator disagrees. A
  partition can delay learning about removal; never promise retroactive
  erasure of audio someone has already heard.

### Signed room root

Use the existing canonical signed CBOR envelope. `voiceRoot` has fields
`[network, genesis, call, audience, limit, seat, frontier, requires,
extensions]`. Use raw 32-byte IDs, unsigned integers and the standard
requirements array and extensions map. `audience` is `["general",
conversation]` or `["direct", caller, recipient]` with two distinct stable
accounts in those roles. The signing device and initial seat must belong
to the caller, whose stable account is the first ID in a direct audience.
`limit` is 16 or 2 respectively. The initial
`seat` is the seven pair-commitment fields in order, followed by the
device's tenure ordinal, one. There are exactly eight fields. Join epoch
and summary revision are implicitly zero, distinct from the signed
account revision ID.

`frontier` is the sorted, exact roster history frontier witnessed when
signing. Inline 1–64 concurrent heads as a CBOR array. For more heads
sign the 32-byte CBOR byte string (`Roster::tip`) instead, and
retain the frontier separately. Use a matching local roster directly;
otherwise fetch the detached head IDs by that commitment in bounded
inventory pages. Require the reconstructed view's exact frontier and
set commitment to match; apply the roster's existing ID budget. Reject
other types, longer arrays and detached forms for 64 or fewer heads. This
keeps a root within 4,096 signed bytes, leaving room for base64 and
routing in one control. Carry the account revision and device IDs as lookup hints,
never a verification key. Look up the certified key independently and
verify before reconstructing a historical roster view.

| Input | Check | Result |
| --- | --- | --- |
| Local start | Current eligible issuer, correct device key and audience | Sign once with independently random call and incarnation IDs |
| Historical root | Valid signature, exact scope and eligible initial seat at signed frontier | Retain original bytes and record ID as admission evidence; removal ends the founder's own seat per the seat invariant above |
| Unknown frontier | Missing authenticated controls | Hold inert for reconciliation |
| Unknown requirement | Authenticated but not understood | Preserve opaque bytes; no invitation or seat |
| Direct ring | Verified direct root from original caller on a live full link, current unblocked caller and active addressed listener | Eligible for the local invitation reducer, never for playback |
| Group root, relayed direct root, wrong audience or ineligible founder | Direct ring requested | Ignore |

All dependent proofs reference that exact root record ID. A historical
proof is not a live seat. Ring delivery also requires fresh link-bound
signalling and the local offer lifetime and deduplication checks above.

### Signed admissions and reconciliation

The hop-local JSON `op: "room"` carries `root` (the signed root record
ID) and `message` (one tagged object). As with `ready`, all transport
IDs are lowercase hex. A `record` is `{revision, device, data}` with
standard padded base64 for the original signed bytes. Verify the exact
bytes, author, root and audience independently of these routing hints.
Only the outer control carries transport requirements. New independent
operations use new `op` values; don't overload an existing message.
Ignore unknown room message tags after checking the envelope. A malformed
known message is a protocol error.

| Message tag | Fields | Receiver action |
| --- | --- | --- |
| `invite` | record | Check a fresh direct ring from the original caller |
| `announce` | record, digest | Verify root for reconciliation; never ring |
| `root_fetch` | tip, offset | Return at most 64 signed-frontier head IDs for this eligible audience |
| `root_page` | tip, offset, heads, end | Match the pending root, commitment and exact next offset before adding heads |
| `refresh` | — | Request a fresh digest after deferred verification; never ring |
| `digest` | digest | Compare inventory for an already established root |
| `join`, `proposal`, `abandon` | record | Apply to the matching live attempt or reservation only |
| `move` | record | Request explicit replacement on a live same-account link; never forwarded |
| `busy`, `full` | request | Advance the matching join to the next issuer or explain refusal. A `busy` matching the signed move ID on the original sibling link ends that attempt immediately. |
| `leave`, `retire` | record | Check the withdrawal or retirement immediately, ahead of inventory |
| `replacement` | retirement, acceptance | Successor pushes the signed pair to eligible room links. Apply ordinary verification; fall back to inventory on pressure, missing ancestry or detached frontiers. |
| `left` | withdrawal | Acknowledge the verified leave record ID on this link; no membership effect |
| `fetch` | cursor | Answer from the frozen outbound view |
| `page` | cursor, page | Match the exact outstanding request before advancing |

Use a `type` tag within `message`. Cursors carry `connection`, `digest`,
`sequence` and one `ask`: `range` (null or exclusive lower key),
`statement` (`key`, `part`), `frontier` or `departures` (both `key`,
`offset`). Pages carry `range` (entries and end flag), `statement`
(record), `frontier` (IDs and end flag), `departures` (up to 32
terminal IDs), `"absent"` (statement not in this frozen view) or
`"gone"` (view expired or replaced). Discard partial assemblies on
`"gone"`; expiry alone never costs supplier credit.
Bound departure count by all witnessed certificates of the signing
revision, including retired devices, then validate against the signed
past. A range entry names its key and optional tenure
hint `[device, ordinal]`. Use inventory for the complete confirmation
and acceptance chains, not provisional messages.

On runner loss, storage suspension or orderly exit, close the local audio
gates immediately. If still authorized, sign a withdrawal for the pinned
tenure. On each eligible live lane send that leave and consume only the
matching `left` for this root and withdrawal. This keeps teardown from
resetting the writer before the other driver has applied the record.
Drain in parallel under a shared one-second shutdown deadline. After
runner failure keep the existing session's departed rooms in a
withdrawal-only mode. Freeze the retained subset of the ordinary room
cache at runner loss; it cannot grow. Advertise digests on eligible reconnects
and serve proof requests, with no new rooms, rings, joins, capture or
playout. A lost connection, unresponsive peer or abrupt
process death can prevent delivery; never infer a withdrawal from
silence or loss of connectivity.

If the initial root requires a detached frontier, keep one pending
introduction per connection, before creating a room. A fresh direct
invitation takes priority over a pending General announcement; no
duplicate introduction may restart an offer. Start at offset
zero, expire at the original 30-second deadline, bound the head count
by the local roster budget and require strict ascending order. Reverify
the original signed root and exact historical commitment on completion.
Never ring on a cached proof or restart an invitation clock. Keep eight
outgoing readiness slots separate from the eight room slots on the
same ordered stream. A full room window refuses new work without
retiring the connection or invalidating an existing media binding.

Each receiver has one meter for the network session, shared across calls,
connections and relays. One bucket per certified stable account starts
with four tokens and refills continuously at one token per 15 seconds
on the receiver's monotonic clock, capped at four. Time is an explicit
virtual-time input. On refusal return the next eligible instant for
the driver to schedule; the reducer has no timer. The signer of a root pays; for a completed
admission or replacement the new device signs the exact proposal or
retirement and its account pays once for the bundle. Authenticate all
signatures, check references and locate required controls before charging.
Charge before reconstructing history, including on reunion. An invalid
claim that reaches reconstruction consumes the token. When detached
heads come from a different account, reserve capacity from both the
supplier and signer before reconstruction. A bad frontier or tip costs
only the supplier; a matching commitment costs only the signer, even
when the resulting record is invalid. Apply the same rule to roots,
admissions and replacements. A retained proof
is a lookup, never a new reconstruction. Remember the last 256 verified
root IDs per account after dropping the room. Refuse a replay of an
evicted ID as a new ring. If needed as a reconciliation dependency,
meter reconstruction against the authenticated full-link supplier.
Beyond that bounded history old roots cost the normal signer budget.
Do not queue over-budget
records: resume by digest. Revocation, withdrawal and contact updates
never enter the historical verifier.

Use the root's envelope, size limit and ID types. Each dependent record
has fields `[root ID, body, requires, extensions]`. The root commits to
the network, genesis, call and audience. References below are signed
record IDs, never counters. The root, final confirmation or successor
acceptance identifies a tenure. Its proof pins the seat and device key
for all statements by that tenure.

| Kind | Body | Signer and transition |
| --- | --- | --- |
| `voiceJoin` | `[seat, roster tip, departure frontier]` | Joiner; one outstanding request per local device, fresh incarnation and positive unsigned ordinal above that device's high-water mark in this call. The frontier is mandatory, even when null. |
| `voiceProposal` | `[request, issuer tenure, epoch, revision, frontier, connection]` | Issuer; unsigned CBOR summary epoch and revision; reserve one slot for at most 30 seconds, with initial up contact |
| `voiceConfirm` | `[proposal]` | Joiner; only on the original live request and authenticated connection, before expiry, with matching up contact |
| `voiceAbandon` | `[proposal]` | Issuer; release its pending slot, no effect on a completed proof |
| `voiceLeave` | `[tenure]` | That device; withdraw exactly this tenure and its replacement branch |
| `voiceContact` | `[from tenure, to tenure, connection, up, counter]` | From device; replace only its own side by maximum `(counter, ID)` |
| `voiceMove` | `[old tenure, successor seat, roster tip, connection]` | Successor; request only, bound to this authenticated sibling link and exact predecessor |
| `voiceRetire` | `[old tenure, successor seat, frontier, move request ID]` | Predecessor; close the old gates before signing, even if acceptance never arrives |
| `voiceAccept` | `[retirement]` | Successor; install the new tenure at the predecessor's position |

The live issuer verifies the request on the joiner's eligible full link.
Sign both proposal and exact cancellation before installing a reservation.
Expiry then releases every due slot without needing a working signer.
Send the cancellation only on the original link, coalescing a blocked
notification per room and link. Only an unconfirmed requester holding
that exact proposal can act on it. Completed proofs always win.
Only the requester processes an unconfirmed proposal on the issuer's
matching link. Verify against current grants and a matching roster view;
on disagreement reconcile first. Debit the certified requester's bucket
at the issuer **before** reserving. Count this as payment for the
matching confirmation, never debit twice. An abandoned or expired
reservation keeps its debit. Give other accounts a turn: after release
without confirmation the same account cannot reserve at that issuer
for 15 seconds, doubling on consecutive failures to 120 seconds.
Reset on confirmation or ten minutes without another reservation.
At the ceiling a repeatedly abandoned slot is occupied for at most
30 of every 150 seconds (20% steady state). Late
confirmations crossing release still win. Keep the last four paid
proposals per account for crossings; beyond those, rebuild a forgotten
dependency at the ordinary metered rate. Free the account's pending slot
on confirmation, even via a different issuer. Keep one local request and at most one
reservation per requesting stable account per issuer, including across
devices. Duplicate requests cannot extend deadlines. Serve distinct
accounts in arrival order up to the free slots. On a busy response
try the next reachable seated issuer in election order within the
original deadline, at most once each. Never gossip provisional offers.
For direct calls commit one device only. The shared connection ID is
SHA-256 of `lalia/voice/contact` followed by a NUL, the root ID and
the voice exporter. Initial sides have counter zero; explicit reports
start at one. Only reciprocal maxima for the same connection make an edge.
Apply the 32/s, burst 64 contact budget above per signer across links
on receipt and publication. Coalesce backpressured reports to the
maximum per ordered pair, never delay local disconnection.

On reunion verify complete proofs in dependency order. The proposal's
signed past includes its issuer's establishing proof and a roster view
covering that proof's frontier. Require both grants there. A later
withdrawal, removal or replacement of the issuer does not change that
past. A missing dependency leaves the proof inert. Retirement is effective
without accepting the successor: retain the signed retirement and the
winning completed handover for each current replaced tenure. A withdrawal
or retirement needs only the known tenure's signer; it cannot trigger
roster replay. Apply signed retirements before projecting live seats,
then elect each component's minimum and derive local admission capacity.
Neither a digest nor an election grants media permission.

Reconcile independent claims before projecting their replacement chains. With
full buckets and independent, available proofs, 16 accounts each
needing k new tenures incur `15 × max(0, k − 4)` seconds of budget
delay in parallel. Serial dependencies can add those delays; there
is no finite bound under continuing churn or a missing dependency.
Show known affected seats as reconnecting until reconciliation completes.

Check the sibling account and author before authenticating a move.
Charge the shared account budget for a valid request on the predecessor
and for local acceptance on the successor. The predecessor keeps one
credit for the exact signed retirement, consumed on receiving that
acceptance in the same roster view. Historical reconstruction uses the
normal proof meter. A retirement by itself only revokes a seat; like a
withdrawal, it takes effect even with an exhausted admission budget.

### Room inventory passes

Keep the root separately. Key a complete admission by its confirmation
ID, a completed replacement by its acceptance ID and a single record by
its own ID. These keys already commit to the dependent signatures'
statements. Retain each maximum independent claim and its winning
replacement chain, including their exact signed withdrawals and
retirements. Retain the maximum departure per origin and term as well
as exact departures cited by retained claims, including the establishing
tenure of each departure.
Retain all transitive admission and replacement parents as historical
proofs. An old admission fetched again as a parent cannot become current
or revive its branch. Apply this closure before **every digest**, independent
of arrival or compaction history. Discard other tenures, their exact
tombstones and contact sides. Removal alone is not a superseding claim.

The number of independent claim and departure maxima is bounded by
certified origins and signing terms. **The proof history of a room is
not bounded by its current membership.** With one persistent issuer,
repeated independent joins and leaves of another device keep only its
latest claim and departure after compaction. Two patterns instead cost
space linear in the number of rate-limited admissions or moves:

* Moving A → B → A repeatedly keeps one tenure and retirement per
  completed move. A delayed withdrawal of any predecessor can end the
  branch, and a competing retirement can change which branch wins.
* When A admits B, leaves, rejoins through B and then admits B again,
  each new admission depends on the previous issuer's signed authority.
  Compacting the issuer's own seat does not break that proof chain.

An original claim ID alone does not prove the intervening decisions.
Never cut these chains at an arbitrary depth or discard an active seat
to meet a storage target. A checkpoint would have to let a new reader
verify the same decisions, including after a partition.
This cost lasts while the room is retained, including in the recent-room
cache and while serving departure proofs after leaving. Measure that
cache too; hanging up does not immediately free the room.

The four-account synthetic room in `sessions/splits.rs` retains these
distinct signed records after compaction, including the root and counting
each retirement once. These are encoded payload sizes, not heap usage.

| Pattern | Records | Bytes |
| --- | ---: | ---: |
| 200 turns with a persistent issuer | 8 | 2,829 |
| 200 turns alternating two siblings with a persistent issuer | 16 | 5,275 |
| 20 completed moves between two devices | 41 | 16,056 |
| 20 admissions with alternating issuers | 63 | 21,148 |

In the sibling case the latest lower-priority claim cites the preceding
higher-priority departure, including its admission. Once superseded,
that older turn drops out. The test checks both parities after warmup.
For each row a reader starting with just the signed root reconciles
from the compacted room. Each pass must reduce the missing set even
after the reader compacts. Advance its clock only on a credit refill.
Require the same elected seats and digest, then no requests on the
next advertisement.

Freeze one sorted inventory per room and link at advertisement. Keep
serving its immutable records through compaction. Each advancing fetch
renews the 30-second deadline; duplicates do not. At expiry release the
snapshot even on a silent link, including in withdrawal-only mode.
Keep the room's own proofs for the next advertisement. A
superseded digest gets “gone”; resume from the newest advertisement.
Keep one coalesced digest only. The digest is SHA-256 of
`lalia/voice/inventory`, a NUL, root ID and concatenated sorted keys.
Bind each page to this digest and an exclusive lower-bound key (absent
at the start). Return at most 32 succeeding keys, in order, with an
explicit end flag. Device and ordinal hints alone cannot establish that
an admission is superseded: a lower ordinal may have a fresher prefix. Replacements
always need checking because even a retired winner can suppress a
competing successor without a reference from a later proof. Hints can
never establish authority. Fetch a missing key's terminal record first,
then its signed references within that key (confirmation → proposal →
request, acceptance → retirement). At most three records, one per
response. An issuer tenure is another inventory key. Resolve missing
parents iteratively, metering each completed proof independently. Never
recurse through the chain; a missing parent cannot block other keys.
Page detached frontiers in 64-ID units, never buffering more heads than
the local roster has controls including genesis. Verify the assembled
dependency chain against the advertised key before applying it. These
limits leave room for base64 plus headers
within the 8 KiB frame. Unknown requirements are never active.
Keep the lowest 64 opaque IDs per currently eligible signing account
in this audience; purge ineligible authors on roster refresh. Retain
signed historical contact maxima even across removal so both delivery
orders reach the same digest. This costs at most one side per ordered
pair of retained, metered tenures and never restores media eligibility.
Number page requests from zero per pass. Duplicates cannot extend
deadlines. Incoming passes never block compaction. Check tenure and terminal IDs
against the room when needed, not a copy from the start of the pass.
If another link compacted an issuer or predecessor, fetch it again
from the frozen view before continuing its child. A parked proof and
its dependents still wait for signer credit or missing controls.

An issuer can be reachable **only** through a child we have not yet
verified. For example, a reader already knows the two latest turns of
the issuing device, but the child was admitted after six earlier moves.
Compacting those moves at each four-token stop would spend every refill
replaying the first move. During a pass, keep IDs of tenures and exact terminals actually
verified from its pages. Include these and their parents as extra roots
for storage compaction only, never for advertising or electing seats.
Do not keep old contact sides, unrelated tombstones, unverified bundles or the
reader's initial inventory on their behalf.

On a complete, digest-checked pass that ran out of signer credit, carry
this work to the next pass on that connection and digest. Bound it by
the inventory key limit. Discard the extra roots on success, cancellation,
different digest, link loss, rejection or 30 seconds without resuming.
Expiry of these roots alone never requests a new advertisement. Ordinary
room evidence survives independently, including a chain now needed by
an admitted child.

| Reconciliation state | Input | Transition |
| --- | --- | --- |
| Idle | different digest on eligible link | Request first range, set 30-second page deadline |
| Awaiting page | duplicate or wrong cursor, digest or link | Ignore without extending deadline |
| Awaiting page | newer advertisement | Coalesce to newest digest; finish this snapshot |
| Awaiting page | matching, bounded, strictly advancing range | Request missing keys, then advance cursor or finish |
| Awaiting page | page deadline, including a page arriving too late | Drop the cursor and partial proof. Ask once for a fresh digest on the same eligible link. |
| Awaiting page | “gone” | Take a coalesced advertisement immediately. Otherwise release the pass and request a fresh digest at the original page deadline, unless a new advertisement arrives first. |
| Any active pass | link replacement or loss of authority | Drop cursor and outstanding work |
| End | matching digest of all keys | Compact retired proofs and consider coalesced view |

Serving a page does not change a room. Use the advertised digest for
the sent marker and the reducer's change result for incoming pages;
do not rebuild the inventory to detect changes on every fetch. Refresh
on a failed page too: a signed retirement can already have closed the
old seat even when its successor fails verification.

The sender and reader have independent clocks. A sender can discard
its frozen view before the first request arrives. The last advertisement
may be the only notice that a participant left, even from a device
that has lost audio. Reuse the ordered refresh request and its pending
slot. Never request refresh just because an **outbound** view expired.
A peer that goes silent receives at most one refresh for the interrupted
pass. A new advertisement, even for the same digest, starts a new pass:
if the publisher repeatedly replies “gone”, each pass can request another
refresh at its original deadline. A withdrawal-only peer only serves.

### Prove the departure frontier before admission

Sign only the ordered terminal IDs or their count and digest. Never
accept signer-supplied comparison fields. A signed claim about a sibling
is not evidence that the sibling left. Neither a higher ordinal nor a
second signature on the claim changes that.

Treat each cited terminal ID as an ordinary proof dependency, like an
issuer tenure. Verify the actual withdrawal or retirement and follow
its predecessor chain back to an independent admission or the root.
Derive the account, authority term, origin certificate, origin ordinal,
handover depth and terminal ID there. Require the joiner's account
and term for each origin. The origin's own signed
frontier must equal exactly the entries preceding it in this vector.
Thus each step goes to a strictly higher priority. The vector can be
historical; comparing it only to the receiver's latest departures would
reject legitimate partitions.

| Input | Effect |
| --- | --- |
| Missing terminal, predecessor or issuer | Request that ID on the existing cursor. Keep the dependent claim out of the room, including its ordinal floor, implicit contacts and reservation effects. Continue independent keys if parked. |
| Supplier cannot serve a cited terminal | Charge the supplier, not the claimed signer. Skip that chain, continuing independent inventory keys. |
| Verified terminal with a different account, term or preceding frontier | Reject the claim. Apply the real terminal only to its own branch. |
| Complete proof | Apply the ordinary historical grant and signer checks. Only now compare independent claims and departures. Keep the live issuer's stricter current-frontier check. |
| Later withdrawal or move naming an incomplete claim | Resolve the referenced tenure first. Never retire a different tenure or suppress lower devices while waiting. |
| Partition heals | Fetch missing proofs from a fresh advertisement in either order. No age cutoff, new room, user action or microphone consent follows from reconciliation. |

Walk the existing transitive closure iteratively, adding the exact
terminal and its establishing tenure for each reference. Keep an older
terminal only while reachable, including through an issuer or pending
local proposal. A newer maximum is not a substitute. Preserve the
distinction between evidence needed to check a past statement and the
maximum used to project current seats. The smaller vector can still
retain more history when siblings alternate.

Require cold progress through a
compacted chain where a newer maximum arrives first, an older terminal
is needed only by a historical issuer, and signer credit runs out
between parent and child. A reader must not spend each refill fetching
the same discarded parent. Also test a missing reference alongside an
independent admission and a valid handover, and both orders of the
delayed sibling departure. Keep the existing live gates open throughout
unless verified evidence for that exact branch requires closing them.

## Audio graph

`backend/voice` is one Rust library shared by all native runners through
a small C ABI. Put seats, jitter, resampling, detection, dynamics and
mixing here. Allocate all buffers and codec state off the audio thread;
the callback passes fixed input/output slices and sample positions to
the same nonblocking render function tested in Rust. Declare the narrow
libopus C interface directly. Keep drift correction in Rust. Put native
and software processing behind one interface: feed render reference,
set delay, process capture, reset and report verified stereo capability.
Use a C shim around the software processor, with opaque state created
and released off the callback thread. Make the selected libraries
explicit runtime inputs in `linux-runtime.scm` and the build manifest;
transitive inclusion by GStreamer is not a dependency guarantee.

The runner owns devices and the final render clock; the Rust peer owns
membership and transport. Pass **encoded** packets and generation-tagged
controls over a private bounded local channel (connected Unix sockets
on Linux, equivalent queues when embedded). Keep audio off Dart's
event loop, JSON snapshots and disk. The peer validates which bindings
can receive the local encode. On loss of either side, close capture.
No locks, allocation, logging, socket waits or model inference on an
audio callback. Use preallocated rings and discard stale frames under
load. A stalled UI cannot sustain capture after its session closes.

UI → reducer: `dial(scope)`, `join(call)`, `accept`, `decline`, `mute`,
`unmute`, `deafen(bool)`, `leave`, `replace(endpoint)`. Reducer → UI:
`state(phase, call, participants, links, reason)`. Peer → runner:
`openOutput`, `prepareMic(request)`, `gate(request, open)`,
`bind(index, account, codec)`, `flush(index)`, `close`. Runner → peer:
`outputReady(route)`, `micResult(request, result)`, `interruption`,
`routeChanged(route)`, `closed`. Include generation on all messages;
each side independently closes its gate on interruption or disconnection.
Data queues carry `encoded(sequence, packet)` and
`received(index, sequence, arrival, packet)`; control takes priority.

### Native runner link

Dart's `Process.start` owns stdin, stdout and stderr and cannot pass an
extra socket pair. On Linux the runner prepares two nonblocking abstract
Unix stream listeners under a fresh random 128-bit rendezvous name, one
each for controls and packets. Pass the name only in the network child's
environment, never on the command line. Dart hands the runner the
actual child PID and signals `Process.exitCode` for this launch, then leaves the
data path. Check kernel peer credentials in both directions: same UID
and exact child / parent PID. Never send audio or enable a subscription
based on knowing a name. Close the listeners once paired. The simulator,
setup tool, restricted profiles and a standalone peer get no link.

| Link | Event | Action |
| --- | --- | --- |
| Absent | launch network profile | Prepare listeners; capture closed |
| Pending | both sockets and child identity match | Connected, await output open; no automatic join |
| Pending | wrong UID or PID on accept | Reject only that connection, keep the original deadline and any matched lane |
| Pending | spawn failure, cancellation, child exit or 30-second monotonic deadline | Drop listeners and partial links, stay text-only |
| Connected | new generation opens output | Flush previous generation, listen muted |
| Connected | control for old generation or stale mic request | Ignore without opening a gate |
| Connected | bind on a live pair | Assign a fresh runner-local stream ID, keyed to link and index |
| Connected | flush, rebind or permission loss | Retire that stream ID and discard queued audio before rendering |
| Connected | stale packet | Drop it; no backfill |
| Connected | full transmit queue for a stream | Replace the oldest unstarted packet with the newest arrival |
| Connected | malformed frame, control overflow, EOF on either stream, child exit or UI teardown | Close capture locally, shut down both streams, end any call |

Drain accepts immediately and reject all arrivals until Dart reports
the PID. The child waits for its first ordinary stdin request before
connecting; Dart sends that only after the runner has acknowledged
the PID. This avoids holding unverified sockets or rejecting an early
child when the backlog fills. Scope launch and exit events
to the rendezvous name so late notifications cannot affect a replacement.
Use `pidfd_open` (Linux 5.3+) at identification and check it on each
matched accept. The PID comes from Dart; a PID recycled between spawn
and identification is not distinguishable by number alone. Both sockets
must also match the UID and fresh launch name. If pidfds are unavailable
or the listener exhausts descriptors, drop the link and keep chat open.
On link loss offer a user-driven **Reconnect voice** action: cleanly
reopen the profile with a fresh child and rendezvous, retaining drafts.
Never restart capture or rejoin automatically. A pending child that
sees the wrong parent credentials closes its own link immediately.
Exercise wrong-UID, wrong-PID and backlog floods before the child, child exit
during pairing and actual peer credentials in both userns and PRoot
pack smoke tests.

Use a big-endian u16 byte count followed by a message type byte and a
big-endian u64 generation, at most 1,280 bytes including framing. Use
u64 for request serials, runner stream IDs and monotonic arrival times
in microseconds, u32 for packet sequences, fixed 32-byte account IDs.
Do not use a connection-local receive index alone as a runner stream ID:
two links can both choose 1. Bind local encoded frames to the exact
mic request as well as generation. No reuse of stream IDs within a link
to the runner. Control queue limit 32, media at most eight packets per
stream including a partial write. Allow one live receive stream per
network route (64 total, independent of room admission limits).
On each dequeue check the current permission before forwarding.
Use independent readers and prioritize controls. Neither worker blocks
the session waiting for the other end. Test cross-link collisions,
stale generations and serials, fragmented frames, full queues, runner
loss while preparing or talking, and media held across a flush.

Both binaries come from the same installation. Share one Rust codec.
The byte count excludes the length itself. All integers are unsigned
and big endian. Booleans are a single 0 or 1. Reject unknown tags,
wrong direction or lane, trailing bytes and invalid values; never
silently reinterpret an extension. Generations, stream IDs and request
serials are nonzero counters. Only `ready` reserves serial 0 for the
first output open. A recovery token is a runner-assigned increasing
nonzero u64 loss number followed by the peer's suspension request
serial. Initial `ready` uses two zeros, never a half-zero token.
These numbers correlate work; never reconstruct a
capture or playout permit from one.

| Lane and direction | Tag (decimal) | Fields after generation |
| --- | --- | --- |
| Control to runner | 1 open | genesis and call ID, 32 bytes each |
| | 2 prepare | mic serial |
| | 3 gate | mic serial, open boolean |
| | 4 bind | stream ID, 32-byte account, codec byte (1 = mono 48 kHz Opus, 20 ms) |
| | 5 flush | stream ID |
| | 6 rate | mic serial, kbit/s byte (16, 24, 32), loss percent byte (0–100) |
| | 7 deafen | deafened boolean |
| | 8 revalidate | recovery token |
| | 9 close | none |
| Control to peer | 16 ready | recovery token or initial zeros, route byte (0 listen only, 1 headphones, 2 mono echo controlled) |
| | 17 mic result | mic serial, success boolean |
| | 18 output lost | loss number |
| | 19 closed | none |
| Media to runner | 32 received | stream ID, monotonic µs since bind, sequence, Opus bytes |
| Media to peer | 33 encoded | mic serial, sequence, Opus bytes |

An open must strictly increase generation. Never replace the call or
genesis of a live generation. Close is terminal for that generation:
discard its queued media, acknowledge once with `closed`, and ignore
late frames. Bad framing, malformed private controls or a wrong lane
close the whole link; drop stale or unbound media. Anchor the first
arrival of each stream to the runner's local sample clock and preserve
relative times thereafter; the two monotonic epochs need not match.
Only forward negotiated 40, 60 or 80 byte packets below sequence
`0xffffffff`. Drop other network payloads before local framing. Media
can overtake control; discard anything not yet bound. Once a frame has
partially entered a byte stream it must finish or the link must close.
The reader rechecks permission even for a completed partial write.
On output loss or device change, independently gate and flush at the
runner before sending `output lost`. Ignore queued binds and capture
commands until the peer's `revalidate` barrier. The runner accepts
only the latest loss number, once; recheck it at device completion.
The peer accepts `ready` only for its latest outstanding token, once,
after rechecking authority; rebind with fresh stream IDs. A second
loss supersedes both outstanding operations without extending the
suspension deadline. An input-only failure reports a negative mic
result even after a successful one, once per request, without
interrupting playback.
Only send an open mic gate after the positive result for that request.
The device drops an early gate; a later grant never replays it.
An output device that fails to open (including during revalidation)
ends the generation with `closed`; the link can accept a fresh join.
The initial output must be ready within the original join deadline.
The peer reports `voice_runner` in network snapshots for installed Linux
launches: `connecting`, `connected` or `unavailable`. Connected describes
the private link only, not a joined call, working output or mic permission.

Process 10 ms blocks at 48 kHz in floating point. Resample at device
boundaries, accounting for independent capture and render clocks.
Start a fresh input FIFO only after the capture gate opens. Prime with
30 ms of new samples without sending silence. Fail the mic if no
capture block is ready after one second of render progress. Follow the render clock
with at most ±0.5% rate correction driven by smoothed FIFO depth.
Run the echo processor on contiguous 10 ms blocks *before* this correction:
each completed capture block on the input clock, each final output block
on the render clock. Resampling first can turn a change in fragment timing
into a changing acoustic path even on a shared clock. Count only input
queued ahead of the processor in the echo delay. An overflow, hole or underrun
after priming retires this request, its FIFO, APM and encoder.
Keep the input corked through preparation. Create APM on the open gate
and feed it only post-gate samples. Never warm it with pre-gate
audio or share its internal history between requests.
Encode two blocks per Opus packet, initially 32 kbit/s mono in voice
mode. The three negotiated tiers produce exactly 80, 60 or 40 bytes;
reject other lengths in the native decoder. Use libopus 1.5 or later
with in-band FEC mode 2 when loss is nonzero, allowing the encoder to
keep tonal content in CELT. Use CBR without DTX, including during silence while unmuted;
mute and changes in bitrate remain observable. Set Opus packet loss
and in-band FEC from smoothed worst active path loss. Deliberately
prefer one encode and a common rate over per-path quality. Sample QUIC
packet loss and smoothed RTT in one-second windows. Step down one tier
(32 → 24 → 16 kbit/s) after two consecutive windows above 5% loss
or twice minimum RTT. Step up one tier after ten consecutive windows
below 1% loss and 1.25× minimum RTT. Reset counts on a step or migration,
retaining the smoothed loss estimate until another valid measurement.
Start each capture with fresh per-binding baselines on the selected
QUIC paths. Count deltas of tracked sent and lost packets, excluding
path MTU probes. Use the lowest nonzero RTT observed for that path.
Rebase on path or counter change; never interpret cumulative loss from
before the call as a burst. Apply rate changes only to the current mic
request. Missed sample windows never count as consecutive successes.
Schedule control and voice ahead of bulk streams, with bounded bulk
writes and a reserved voice budget; never queue old speech to catch up.
Per stream, adapt playout from 40 ms towards 20–120 ms using
arrival variation, with a hard queue limit of target plus two packets
(eight at most). Sequence advances with the capture clock through mute;
do not send empty packets. Grow and
shrink with bounded fractional resampling. Conceal short
loss using Opus FEC when the next packet is already available, otherwise
PLC, then fade to silence. Never use concealed frames to start ducking.
Bound drift correction; flush and re-prime on discontinuities. These
values are tuning proposals, not measured performance.

1. **Capture.** High-pass rumble, cancel echo, suppress residual noise,
   then estimate speech activity before gain changes. For software echo
   cancellation feed back the *actual render* after spatialization,
   ducking, volume and limiting, including all local media. Align reference
   and capture with measured output/input latency and sample positions.
   Reset delay and adaptive state on route changes; protect near-end speech
   during double talk. Use one echo canceller and one suppressor per path.
   With unverified stereo AEC on any non-headphone or uncertain route, render
   mono (including media) and use that single reference. Apply the same
   rule to platform AEC without verified stereo support. Label this mode
   “Mono (echo control)” and suggest headphones for spatial audio. Provide a
   headphones override for ambiguous routes; clear it on device change.
   Never run a second gain controller over an active platform AGC or
   AGC2. Measure active speech level and gain on noise, echo and silence
   before tuning the controller.
2. **Voice dynamics.** After decode, each real talker has an independent
   soft-knee downward compressor before personal gain and pan. Start at
   −18 dBFS RMS (unit amplitude DC is 0 dBFS), 3:1, 6 dB knee,
   8 ms attack and 120 ms release. No
   automatic gain on silence. Smooth user gain changes. Protect the
   encoder against input peaks separately. Don't compress a movie as
   though it were another microphone.
3. **Stable spatial audio.** Assign a seat once per listener, keyed by
   `(genesis, call ID, stable account)`. Keep a live seat across silence, rename,
   device handoff and rejoining the same call. First reserved remote
   account at centre, irrespective of who speaks first;
   then choose the free position furthest from occupied positions in a
   shallow front arc (start at 0° and ±36°, then bisect the widest
   interval, deterministic account tie-break; verify separation on
   headphones). Keep subdividing on overflow. Never renormalize existing
   angles as people join or leave. Reserve vacated angles for returning
   people until the call ends. Use equal-power stereo
   panning, with a small interaural delay on headphones only. Mono and
   accessibility downmix use the original un-delayed signal at matched
   loudness. A route change changes rendering, not seats.
4. **Make space for speech.** Combine local unmuted speech activity
   and audible remote speech into one sidechain. Exclude muted sources,
   background noise and the media itself. Deafening clears the sidechain;
   a locally silenced talker contributes nothing. Require speech-band
   energy above an adaptive noise floor, spectral variation and sustained
   voiced or syllabic modulation across frames; test steady fans, tones,
   music leakage and broadband noise for false triggers. Apply a broad, smooth dip to
   the *media bus only*, initially −5 dB around 1.6 kHz, covering roughly
   350 Hz–4 kHz, with 20 ms attack, 150 ms hold and 350 ms release.
   Don't add dips for overlapping talkers. Leave bass, high treble,
   playback position and transmitted media alone. Do this for Watch
   Together and local playback of chat streams. Restore unity on leave.
5. **Output.** Sum voice and shaped media with headroom. Apply a
   stereo-linked, look-ahead true-peak limiter last (start at 5 ms,
   −1 dBTP, 8× peak estimation with 0.3 dB headroom), so loud overlaps don't pull the image
   sideways. Include its delay in video sync and the echo reference.
   Guard against non-finite samples. No independent clipping of channels.
   On revocation discard the entire 5 ms mixed delay line and re-prime
   from shaped local media and the isolated contributions of surviving
   streams. On deafen only local media remains. Never subtract a retired
   voice from the rounded sum or allow retired audio to drain.

### Audio state machines

Use the sample clock for these transitions. An invalidated binding
always discards its queue, decoder and activity before another render.

| Machine and state | Event | Next state and invariant |
| --- | --- | --- |
| Jitter: empty or re-priming | valid packet | Priming; buffer in sequence order, output silence |
| Priming | target reached | Playing from earliest usable sample, never regress |
| Priming | target duration elapsed without enough audio | Play available frames, conceal bounded gaps, then re-prime |
| Any jitter phase | late or duplicate packet | Ignore; never rewind |
| Any jitter phase | overflow | Drop furthest future packet; retain nearest playable frames |
| Playing | missing packet due | Concealing; use FEC or PLC for that position only |
| Concealing | next valid frame due | Playing, never render late originals |
| Concealing | target duration exhausted without audio | Remote silent; stop PLC, fade to zero |
| Remote silent | next valid frame | Priming from that frame; no gap replay |
| Playing or concealing | missed target or forward sequence jump beyond target | Re-priming; flush, fade and seed with the new packet if present |
| Capture closed | current unmute request on eligible route | Preparing; no outbound samples |
| Preparing | matching permission and input ready | Open; notify Talking only with gate open |
| Open | playback underrun on unchanged devices | Discard queued input, APM, partial frame and codec prediction. Re-prime under the same permission, without sending until fresh timing and input arrive. A second underrun cannot extend priming. |
| Any capture phase | mute, cancellation, failure, interruption or invalidation | Closed; discard old capture and notify call reducer |
| Rate tier | two bad windows on worst active path | Lower one tier if possible, reset counters |
| Rate tier | ten good windows on all active paths | Raise one tier if possible, reset counters |
| Rate tier | neither condition | Keep tier, reset interrupted runs |
| Duck: unity or releasing | eligible speech | Attacking from current gain; only media changes |
| Attacking | target reached | Dipped; no additional dip for overlapping speech |
| Attacking or dipped | last speech ends | Holding at current gain |
| Holding | speech resumes / hold expires | Attacking / releasing |
| Releasing | unity reached | Unity; no overshoot |
| Any duck phase | deafen or leave | Release to unity, clear activity |
| Route: any | interruption, device change or uncertain reference | Gated; stop capture, reset AEC and invalidate prior permission request |
| Gated | verified headphones or tested stereo AEC | Stereo; listen muted until explicit unmute |
| Gated | tested mono AEC only | Mono; one matched render reference, same stored seats |
| Gated | no tested echo path on speakers | Remain gated; listen only |

### Platform boundary

Each adapter reports actual route, channel layout, latency, timestamps,
permission, interruptions and which processing is active. Never infer
echo cancellation from the OS name. Enumerate devices locally; don't
broadcast device labels. Request a microphone only on explicit use.
Warn before changing from headphones to speakers. Gate transmission if
the new route lacks a tested echo path; offer headphones or listen-only.

* **Linux:** use asynchronous libpulse capture and playback with the
  desktop PulseAudio or PipeWire Pulse server, no autospawn. Keep the
  existing ALSA fallback for [standalone playback](linux-playback.md).
  Idle devices may be suspended during preparation. Wait for output
  resume and allow a corked mic to wake on unmute. Suspension of a
  running stream is an interruption. On an ordinary playback underrun
  rebuffer output, flush the input stream and require fresh timing on both
  streams before feeding a new echo processor. Preserve the sample clock,
  bitrate and capture permission, with the same 100-block priming bound.
  Dispatch ready Pulse events between render blocks even during refill.
  Discard untimed input during priming. Bridge at most ten missing timing
  blocks with the last valid estimate from this gate.
  When removing a remote stream, flush the sink queue and refill its
  outstanding target with silence in chunks. Support negotiated queues
  up to the echo processor's 500 ms delay limit. Reset the echo processor
  to discard the replaced reference, but keep the device clocks and the
  same bounded timing bridge. Test echo on both sides of a rebind,
  including the first second after the flush. Refilling by
  mixing extra blocks would consume microphone samples twice as fast.
  [Standalone playback](linux-playback.md#sharing-the-render-clock-with-a-call)
  ends at `autoaudiosink`. During a call, route decoded, timestamped
  audio through a `GstAudioSink` backed by the mixer render clock.
  Pause at a running-time boundary, stop the old sink, rebase the
  replacement clock at the played position, preroll and resume; reverse
  on exit. Preserve seek, pause, track-end and PTS
  behaviour; flush the media ring on seek, not the voice rings. Maintain
  one output, account for render latency, and never play both sinks.
  An unavailable server is a visible voice failure, not silent success.
* **iOS and macOS:** use the Apple voice-processing I/O path where
  available, including the mixed render reference. On iOS coordinate
  `AVAudioSession` play-and-record, route changes, interruptions and
  background policy. Avoid system-wide ducking on top of the local EQ.
* **Android:** use communication-mode input/output and audio focus;
  probe session-bound echo and noise effects, verify enablement on each
  device, handle Bluetooth bandwidth changes and foreground capture
  restrictions. Treat vendor processing as a measured capability.
* **Windows:** use event-driven WASAPI, communications endpoints and
  reported system effects. Handle privacy denial and default-device
  replacement. Use software processing where system effects are absent.
* **Web:** the current simulator gets deterministic virtual audio events,
  never mic access. A real browser adapter needs its own transport and
  AudioWorklet/device-permission review.

The checked Linux `8cb9e9d4` app closure and original pack both include
libpulse 17 (`libpulse.so.0.24.3`), libopus 1.6.1 (`libopus.so.0.11.1`)
and SpeexDSP 1.2.1 (`libspeexdsp.so.1.5.2`), even though PulseAudio
itself no longer depends on SpeexDSP. Voice does not use SpeexDSP.
The Linux software path uses freedesktop `webrtc-audio-processing` 2.1
and Abseil 20250814.1. Run the processor on a dedicated processing
worker, never on the device callback: APM can lock internally. Configure
AEC3 explicitly (mobile mode off), `NoiseSuppression::Level::kModerate`
and AGC2 adaptive digital gain starting at unity; disable AGC1 and AGC2 input-volume
control. Disable each corresponding software
stage when platform processing owns it. Start mono on speakers until
stereo convergence is verified. Compare residual echo, speech distortion,
delay, CPU and power against native processing. Evaluate a local denoiser
such as DeepFilterNet separately if needed. A denoiser cannot replace
an echo reference. New libraries or weights require approval, provenance,
model and code licensing, size and offline rebuild checks before bundling.
No cloud audio processing or automatic downloads.

## Evidence required before release

* **Departure proofs.** A device and an issuer from another account
  can both sign an admission citing a nonexistent terminal. Check that
  neither that claim nor its withdrawal can displace the same origin,
  its handover or a lower sibling, in either order and after compaction.
  A legitimate delayed terminal must release the dependent admission.
* Measure retained records and bytes after compaction for a fixed issuer,
  alternating issuers and repeated device moves. Include exact terminals,
  contacts, opaque records, provisional state and frozen outbound views.
  Check that a new reader converges and that another pass requests no
  records. The `MAX_SET_IDS` ceiling on an incoming pass is not a storage
  bound: an inventory above that ceiling cannot be reconciled in one pass.

* **Signer metering is a release gate.** The [root tests](../backend/core/src/voice/room/tests.rs)
  check authenticated account credit against independent ledgers.
  The [admission test](../backend/core/src/voice/room/tests/sessions/merging.rs)
  spends one credit in another room, then alternates historical views,
  two retired devices and two relays. The fifth proof must leave the
  cached view untouched until the exact refill instant. Withdrawals,
  retained replays and another account's admission continue. The
  [detached frontier test](../backend/core/src/voice/room/tests/sessions/gossiping.rs)
  checks supplier charges for roots, admissions and replacements.
* Hegel traces drive the reducer with explicit events and virtual sample
  clocks. Check reverse commitments against independent fixed byte vectors
  and generated reciprocal offers. Permute joins, stale permission grants, mute, block, handoffs,
  competing accepts, revocation, disconnect, reorder and loss. Assert
  no unconsented transmit, no delivery to outsiders, bounded buffers,
  stable seats and eventual teardown. Exercise real loopback Iroh links
  including an ineligible third peer and concurrent file/watch traffic.
  Partition and heal every room size: reachable pairs keep audio, one
  departure does not end a group, identical signed sets and roster
  frontiers give a total seat
  order and one merged roster and bookkeeper regardless of record arrival
  order, including a missing mesh edge, concurrent admissions over capacity
  and a removed bookkeeper publishing after heal. Vary the receiver's
  prior election, stall a live bookkeeper, admit through a follower and
  require all valid seats to survive overflow without gate interruption.
  Compare the seat invariant against an independent model of signed past
  and verified roster, including removal concurrent with admission.
  Check removal of the sole founder, late confirmations crossing
  abandonment, double retirement without cascading loss of admissions,
  convergence after a pair timeout, no flush on unrelated roster edits,
  retention through the three churn patterns above, and convergence across duplicate,
  reordered and stalled pages with opaque records. Impair one path, then
  every path; verify the shared rate follows the worst with hysteresis.
  Generate Dart event traces including permission races, checking that a
  stale response cannot enable a mic or overwrite the current call and
  that the same roster and mute state are shown after every chat switch.
  Check each prefix: at most one pending action, nondecreasing peer revision
  per generation, cancellation retained until acknowledged, active mic only
  when Talking with gate open and no pending cancellation.
* Synthetic impulses, tones, speech-shaped envelopes and room responses:
  measure each unchanged speaker's left/right transfer before and after
  joins, mono compatibility, compressor curve, EQ depth and recovery,
  maximum reconstructed peak under full-scale overlap and silence after
  leave. Verify speech-band attenuation without broadband volume changes.
  Test single and double talk, drift, noise-only, abrupt route changes and
  video sync. Gate software speakerphone on measured echo reduction and
  near-end preservation, not merely a successful API call.
* The [native engine check](../backend/voice/engine_test.cc) runs 15
  independent Opus streams and adds a sixteenth without interrupting
  local capture. Measure each tone's left and right levels before and
  after reunion. Keep every binding but drop the new speaker's packets
  and require the same audibility test to detect just that absence.
  Then require silence on the first block after all
  departures. Report CPU per 10 ms block for receive, APM, local encode,
  decode and mix. This excludes remote tone generation, spectral checks,
  device I/O and network costs. Timing is diagnostic; measure real
  callback headroom and packet loss separately.
* Dart properties, Flutter widgets and Bombadil exercise every visible transition, denied access,
  narrow windows, keyboard and screen-reader controls, chat switching
  and simultaneous Watch Together. Use synthetic audio and a private
  Linux null sink/source; verify real packet flow and rendered samples.
  Require per-platform hardware results for speaker, headset, Bluetooth,
  permissions and interruptions before claiming support on that platform.
  Include these flows in our visual review before a release.
