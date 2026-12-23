# Watch together (W03)

`lalia-peer` exposes `watch_stream`, `watch_available`, `watch_can_retry`
and `watch` on every snapshot, even without a room. Command failures set
`error` and `error_kind`. Playback itself belongs to the client.

## General watch parties

The host needs a full connection to each viewer. In an Alice—Bob—Carol
chain Bob can host both viewers; Alice and Carol can also connect if
they are neighbors and both use a shared relay with member links enabled
(the default for either relay mode).
Iroh relay-only links work. Parties do not traverse other chat clients.
Watch parties use the General permissions and
file grants. Existing networks can add them with `network enable-watch`
and `network enable-files` on the founder's device.

Choose a video shared in General or [another public channel](#other-public-channels), check the preview
and confirm hosting. This starts paused. Viewers can dismiss the preview
or explicitly join. Joining starts on-demand playback on a streaming
desktop. Receiving a room preview does not fetch video. A separate
download is only needed to keep the complete file or use an older player.
The host orders changes; a viewer can request control, and the current
controller can grant or decline a specific request. The host can always
reclaim control. Pausing for yourself does not pause the group.
Use **Fullscreen** to expand the picture. Press Escape or **Exit fullscreen**
to return to the room without leaving it. Volume and mute affect only your
device, including when another member controls playback.

When the host chooses **End for everyone**, guests who were watching
keep the video paused at the group's final position, even after a
private pause. **Continue on my own** resumes at the same speed without
inviting anyone. **Start a watch party** opens a fresh, paused party
in the same channel at that point. Everyone else must join again and request
control again. A stream still needs a source for any missing blocks.
Closing the panel keeps your place. **Dismiss** releases the video.
If another invitation arrives first, **Leave this video and view invitation** releases
the video and shows the new preview without joining it.
If several people start parties, **Next invitation** cycles through
available previews. Only **Join** starts a visit.

Use the JSON Lines commands below with a `seq`, the original `chat` from
`watch_chats` on `host`, and `media_id:"general:EVENT:DIGEST"` where `EVENT` is the file's
signed event ID and `DIGEST` its ciphertext `blob.id`, both 64 lowercase
hex digits. Recheck both against a current file card. For playback, use
the stamped result of a local `file` `stream` (or legacy `open`) command,
never the host title or any peer-supplied path. In `members` identify requests by `requesting`
and address them by endpoint `id`, not by name or by the paired `peer`
field. The host's roster reports other viewers' participation; it is not
independent proof of their actions.

### On-demand playback

When `watch_streaming` is true, request `{"op":"file","seq":N,"action":
{"op":"stream","chat":"#general","id":"EVENT","sender":"ENDPOINT"}}`.
Use the file card's exact `chat` in place of `#general` for other channels.
Check the returned `file_stamp` (`stream:` followed by the exact decimal
plaintext size). `file_path` is the name of a one-use local Linux abstract
socket, `lalia-stream:` followed by 64 random lowercase hex digits. Never
log, persist or launch it. Both ends check the peer UID. For each read,
send a little-endian u64 absolute plaintext offset and u32 byte count
(1 to 1 MiB, within the file) and read exactly that many bytes before the
next request. Closing the player cancels the read. Seeking does not require
reading the prefix or writing a decrypted file.

On a full link, `{"chat_block":"EVENT","index":N}` requests one zero-based
1 MiB plaintext block of a signed General file. Optional hop metadata is
ignored; required extensions, offsets and proxy routes are refused.
Each full block corresponds
to 16 encrypted 64 KiB chunks with 16-byte tags. Request the Bao range
covering those ciphertext bytes rounded out to 1 KiB chunk boundaries.
The response is the bounded proof and ciphertext without a size prefix,
terminated by FIN. Verify against the signed ciphertext root, remove the
rounding bytes, and authenticate the chunks at their original indices.
Tags alone cannot prove authorship: every reader has the file key.

Members can supply a complete local source or one of the last 32 verified
block responses in memory. They do not proxy misses. The same membership,
file, watch and event checks apply to either source. Turning off **Reshare
downloaded files** also stops sharing received playback blocks. A block
cache never marks the movie as downloaded.

### Room transport

One ordered unidirectional QUIC stream each way follows the network
handshake. The `lalia/general/watch` preface plus NUL and a correlated
four-timestamp clock sample precede any room metadata. Keep the sample
with the smallest round trip after subtracting remote processing time.
Report availability only on a mutually enabled link. Each link queues
at most 32 outgoing frames, with at most 32 KiB of JSON per message.
Each link starts with credit for 50 incoming frames and regains one
per 20 ms, up to 50. Clock requests and replies count too. A full shared
event queue holds readers in line for the next free slot. Time actually
blocked on that queue can refill credit up to 100 frames to cover a
backlog. Readers spend the extra credit first; any unused extra expires
after a 20 ms gap. Excess, malformed or oversized frames stop only that
peer's watch stream. After a transport reset on a negotiated stream,
allow one fresh watch handshake per full connection. A new handshake
keeps the request watermark, but never restores a visit or playback
control. Rejecting malformed or excessive traffic does not start one.
An older peer need not respond; ordinary chat sync proceeds independently.

Only the host's authenticated link supplies room state. A successful
guest action returns the host's updated state and the matching request
number, distinct from the caller's local `seq`. On Join the guest's
visit sequence starts at zero. Only a matching answer can advance it,
by exactly one, or end that visit on Leave. A broadcast can grant or
decline a request but cannot consume a guest action. An inconsistent
answer interrupts this watch link, just like a malformed frame.
A guest disconnect
ends its visit and returns any control it held to the host. Loss of
the host interrupts the room; another offer requires an explicit join.
Stopping locally (`escape`) stops participation even with a request
outstanding. The paired stream recovery commands `retry`, `abandon`
and `resume` do not apply. Rooms never enter chat history.

On an explicit end, only a joined guest gets the `solo` control.
`rehost` also requires a ready watch peer and a cached file or verified
stream. Both local actions take the ended session and revision, never a
replacement file, title or timestamp. Each creates a new session. The
`solo:true` player accepts local transport controls even without a watch
link; it sends no room state and accepts no guest inputs. `leave` closes
it. File authorization and ordinary block-sharing preferences still apply.
If access ends during private playback, an already verified Linux player
keeps only its local file and previously verified blocks. `local_only:true`
means no further network reads, sharing from that player, reload or
hosting, even if access returns. The first missing block stops playback.
Losing access before choosing either continuation closes the video.

### Other public channels

Can we reuse General's room and player? Yes. The signed [file event](files.md#public-channel-posts)
already commits to its channel. Keep `general:EVENT:DIGEST` and the same
full-link messages, one current room and at most one queued invitation per
host. The `general` prefix is a historical namespace, not a destination.
Derive the chat locally from the exact authorized file card. Never infer it
from the host's title, a matching digest or the focused conversation.
Older peers without a matching
card cannot show the invitation.

| State and input | Driver transition | UI transition |
| --- | --- | --- |
| Ready → choose a video | List writable public file destinations in `watch_chats` only with Watch enabled. Require the channel creation and both file and channel grants for a native post. | Offer Watch on that file. Show the original channel and the network audience before hosting. |
| Review → host | Match `host.chat` to the signed offer as well as checking the event, digest and source. Pin that chat in the room. | Retire the question on withdrawal. A namesake, another post of the same video or a focus change cannot retarget it. |
| Invitation before post or creation | Keep only the host's current preview on its ready link. Resolve it when the verified card appears, without fetching video. | Show Join and Dismiss only on the matching card, with a shortcut in that channel. Never fall back to General. |
| Preview → Join, Next invitation or Dismiss | Use the existing session and revision checks. Each selected invitation gets its own verified chat. | Do not switch chats or join automatically. Retire callbacks for the old room. |
| Joined → play, end or rehost | Recheck the exact offer and creation on stream and block requests. Keep the chat through handoff and rehosting. | A new party starts paused on the original post. Do not transfer visits or control. |
| Offer, creation or permission withdrawn | Stop the affected room and its pending work. Apply the existing local-only exception solely to an already verified solo player. | Retire the invitation and player controls that need network access. A returning card cannot resume a visit. |

Local Hide is not withdrawal. Safe, imports, live folder entries and
direct messages are not public Watch destinations in the pilot.

### Wave 3: stream announcements and party voice

Treat a watch party as a video stream announcement with synchronized
playback controls. Bind the announcement to its host, audience, source
and session. A future screen or game stream need not have a seekable
source or support playback commands.

| State and input | Required transition |
| --- | --- |
| Browse another member's shared folder → choose Watch | Resolve the exact authorized video revision and verify Bao blocks on demand. Preview the source and audience. Neither a complete download nor ownership of the folder is required. Recheck access on each read; a replacement at the same path cannot retarget the party. |
| Preview → Join party | Start video only. Offer a separate **Join voice muted** action naming this party. Never join or announce into the channel's normal voice room. |
| Watching → Join voice muted | Scope voice to this party session. Use the [one-call reducer](voice.md#joining-and-leaving), with explicit switching from any other call. Keep positional tracks separate by speaker. Transmit only after explicit unmute. |
| Leave voice | Continue watching. Leaving, ending or losing the party retires its voice generation and pending join. Rehosting creates a fresh room; no inherited microphone state. |
| Seek, change speed or switch output | Preserve pitch with librubberband, bypass at 1× and discard old buffered samples on seek. Keep the media clock and video aligned. Route the rendered samples through the [shared media bus](linux-playback.md#sharing-the-render-clock-with-a-call) for in-call mixing and echo cancellation. |

Check simultaneous channel and party conversations for audience isolation,
including late callbacks after rehosting. Test synthetic music and speech
at each speed, 1× passthrough, accurate seeks and call handoff. Include
librubberband in the Guix runtime, source kit and license notices.

## Paired profiles

One authenticated pair can share a playback target. `media_id` is an
opaque identifier, never a path or a URL to open. The protocol carries
metadata and controls only. Browsing, closing a preview and navigating
between conversations send nothing. Both endpoints check the configured
chat audience before creating a room, including on a received offer.
`title` and `media_id` must be nonblank and at most 1024 UTF-8 bytes
each. Use a single-line title without controls, bidi formatting or hidden
separators. Display it as plain text. `duration_ms` is 1 to 2⁵³−1.

## Local JSON Lines

Use the [local protocol](contract.md) envelope. Hosting explicitly joins
the host and offers the other peer a **preview**, paused at zero. Only
the other user's `join` adds that user. The host assigns a fresh session
ID. For subsequent actions copy `session` and `revision` from the view the
user acted on. For example, on the host:

```json
{"op":"watch","seq":1,"action":{"op":"host","chat":"#dev","media_id":"collection:42","title":"Alpine Light","duration_ms":1690000}}
```

On the guest, substituting the returned ID and current revisions:

```json
{"op":"watch","seq":2,"session":"…","revision":0,"action":{"op":"join"}}
{"op":"watch","seq":3,"session":"…","revision":1,"action":{"op":"pause_for_me","position_ms":0}}
{"op":"watch","seq":4,"session":"…","revision":1,"action":{"op":"rejoin"}}
{"op":"watch","seq":5,"session":"…","revision":1,"action":{"op":"leave"}}
```

`pause_for_me` freezes the supplied displayed position locally. `rejoin`
resumes following the moving target. These and `ready` are local to the
current session and membership. They work across group revision changes,
while awaiting a reply, and without a route while membership exists.
They never join a viewer or change group playback. A privately paused
controller keeps control: label group actions distinctly from local ones.

Guest `leave` returns to preview with `reason:"left"`; a first invitation
has `reason:null`. Show **Join again** after leaving. Host `leave` ends
the room for both.
`dismiss` locally hides a preview, ended or interrupted room, even offline,
once no operation is pending. A dismissed preview silently follows pushes.
`reopen` restores the latest preview locally without joining. The room slot
remains occupied until the host ends it or the stream closes.

The controller can `play`, `pause`, `seek` (`position_ms`), and `set_rate`
(`rate_milli`, 250–4000; 1000 is normal). Use `request`/`cancel` to ask
for control, `grant`/`decline` with `member` set to the requesting endpoint
ID to answer, `release` to hand back control and `reclaim` as host. Control
never transfers authority over the session.

On disconnect the room becomes `interrupted`, paused with no members.
After reconnection the host can `resume` from its saved position and rate
under a fresh session ID. Rejection restores the interrupted room, including
its saved position and rate. Until the host dismisses that interruption,
an incoming offer gets `room_active` instead of replacing it. The host
can also choose to host new media. The guest gets another preview on
acceptance and must join again. A process restart forgets local watch
state; a surviving peer observes interruption. There is no durable room
or pending outbox.

If the guest tries to host while the host has a saved interruption, the
first valid offer sets `watch.peer_wants_to_host:true` on the host and
pushes a snapshot. Show “Your peer wants to host” with the normal
`dismiss` and `resume` choices. The notice carries no proposed media and
does not change playback or revision. Repeated offers produce no extra
notice. Dismissing, starting a new room or losing the stream clears it.
The guest sees `room_active` with `host` and `dismiss` in the restored
interrupted view. Dismissal is local: ask the host to confirm in chat
before offering again. No offer is queued or accepted automatically.

### Recovery controls for Flutter

Drive room buttons from `watch.controls`. Ignore unknown snapshot fields
and controls. Check for these cases before parsing a full player view:

* `watch_chats`: eligible conversation IDs in directory order. Only show
  hosting in these chats. A ready stream allows a hosting **offer**;
  the other peer may still have a saved interruption (see `room_active`).
* `watch: null`: no visible room. Offer `host` if `watch_available` and
  the current chat is in `watch_chats`.
* `watch.status:"dismissed"`: show **Reopen preview** in `chat` instead
  of **Host**. The small view includes `session`, `title`, `host` (endpoint
  ID), `online`, `pending:false` and `controls:["reopen","escape"]` but
  no playback fields. Network rooms also retain `media_id` so Reopen stays
  on the exact signed file card. The view disappears when the room closes.
* `watch.error:"clock"`: stop projecting, discard the player target and
  show the error. Use the supplied `session` and `controls` to offer
  `escape` even if `pending`. This is a view failure, not a completion.

**Stop watching locally** (`escape`) is available even while a command
is pending, including a host `leave` that already shows `ended`. Keep it
enabled in the pending UI. It forgets this room, closes only the watch
stream and needs no reply. The other peer may have already applied the
pending command. Its local `seq` completes with `disconnected`, separately
from the successful `escape` seq. A peer that observes the deliberate
stop sees `status:"interrupted"` with `reason:"peer_escaped"` and the
usual recovery controls. Use ordinary `leave` for a graceful exit.
`escape` and `reopen` need the current session but no revision.

Use `watch_stream` independently of chat connectivity:

| Stream | Controls |
| --- | --- |
| `negotiating` | Waiting for the watch handshake. Show **Stop connecting** (`abandon`) even with `watch:null`. Both availability flags are false. |
| `offline` | Offer **Retry watch** (`retry`) when `watch_can_retry`. |
| `ready` | `watch_available` is true. Use the current room controls or offer `host` if there is no room. |

`abandon` needs no session. It drops only the negotiating watch streams,
retains the saved room and makes retry available. No timer triggers it.
If negotiation finished first, `abandon` returns `busy` and leaves the
ready stream alone. Retrying during negotiation also returns `busy`.
`retry` opens fresh watch streams on the existing connection. Chat and
file transfers continue. Without a route it wakes the normal connection
logic like other local activity. Use it only on explicit user intent.
Success means the request was made; wait for `watch_available` before
offering `resume` or `host`. Never loop on failure or replay old commands.

Example actions, each for its corresponding state:

```json
{"op":"watch","seq":6,"session":"…","action":{"op":"reopen"}}
{"op":"watch","seq":7,"session":"…","action":{"op":"escape"}}
{"op":"watch","seq":8,"action":{"op":"abandon"}}
{"op":"watch","seq":9,"action":{"op":"retry"}}
```

## View and playback

Call `decorate(snapshot, now_ms, stream)` on each snapshot, using
the current `StreamState` even immediately after reconnect. `view(now_ms)`
uses the last watch event's connectivity. A full view includes:

* `session`, `revision`, `pending`, `chat`, `media_id`, `title`, `duration_ms`;
* `online`, `me`, `host`, `peer`, `controller` (null outside an active
  room), `can_control`, `member_count`, `request_count`, `requesting` and
  `peer_requesting`. `members` lists joined endpoints with `id`, a display
  `label` (“You”, the configured DM name or a short endpoint ID) and
  booleans `me`, `host` and `requesting`.
  Address commands by ID, never by label;
* `status` (`preview`, `syncing`, `in_sync`, `paused_here`, `interrupted`,
  `ended`), `reason` (`left` for a guest who left, `disconnected` or
  `peer_escaped` for interruption, `host_left` for ended, otherwise null),
  `peer_wants_to_host` and `controls`, the list of available action names.
  Show the applicable play/pause and request/cancel action. A pending
  command or unavailable route suppresses group actions;
* `target`, an opaque local player token, null outside the room. When the
  player has actually loaded and aligned with the target, send the local
  action `{"op":"ready","target":"…"}` with the session and revision.
  A callback from before a seek, local pause or new visit cannot establish
  `in_sync` for the new target;
* `position_ms` (local target), `group_position_ms`, `playing` and
  `rate_milli` (group transport), sampled at `as_of_ms` on the driver's
  monotonic clock. `ended_at_end` means the group reached `duration_ms`;
  this is distinct from a pause or the host ending the room. Seek back
  before playing again;
* optional `play_from_ms`, the position from which this moving target
  started, before projecting onto the local clock. It is null when the
  group is standing still. A settled player paused there at the same
  rate may resume directly if the projection is less than 125 ms away.
  This leaves half the 250 ms drift budget for decoder startup.
  Ignore a missing or invalid hint. Always check readiness against the
  current projection, never against the origin. This is a local snapshot
  field; the peer stream already carries the original playback command.

In the deterministic simulator use only `watch_advance` to advance playback.
For a real peer record the **client's monotonic receipt time** for each snapshot. While
playing, project the group position locally as
`min(duration_ms, group_position_ms + floor(elapsed_ms * rate_milli / 1000))`
using elapsed time since receipt. Replace the baseline on each new
snapshot. Do not poll or subtract driver timestamps from client clocks.
There is no snapshot scheduled for the end of media. When the projection
reaches `duration_ms`, locally show `ended_at_end:true`, stop the following
player and hide play/pause even if the last snapshot said `playing:true`.
Keep the room open and allow a controller to seek back. Do not send a
group pause or leave.

For a following player, align on a new target and apply play, pause and
rate changes immediately. On subsequent player position or buffering-end
events compare the actual position with the current projection. As a
starting threshold, correct drift of **250 ms or more** with a local
player seek, never a group `seek`. Avoid repeated seeks while one is
in flight. This is a client policy, not a protocol tolerance. Keep
`position_ms` fixed when `paused_here`; never start a player in preview.

## Completions and recovery

Use distinct `seq` values. Local actions and immediate failures complete
on the same event. A network command's enqueue event is unsolicited; the
reply or disconnect resolves the original `seq`. Use the serialized
`Effects.error` string or null. Coalesce seeks locally during scrubbing:
keep only the latest desired position and send on release when `seek`
is available. If a seek is pending, wait for its completion and check
session, control and current intent before submitting a new position.

| Error code | Recovery |
| --- | --- |
| `busy` | Wait for the outstanding command or escape locally. Retry is unavailable on a negotiating or ready stream. |
| `room_active` | Reopen a dismissed preview or use the existing room. A peer with a saved host room must dismiss it before accepting your offer. |
| `disconnected`, `interrupted` | Wait for a route or retry explicitly; the host can offer a fresh session or resume. |
| `ended`, `no_session`, `wrong_session`, `not_joined` | Close obsolete controls. Join only from a current preview. |
| `stale_revision`, `future_revision`, `stale_membership`, `stale_grant`, `stale_request`, `stale_response`, `no_request` | Discard stale intent and use the current view. Ignore obsolete player callbacks. |
| `not_host`, `not_controller` | Follow `controls`; request control when offered. |
| `not_allowed`, `invalid_actor` | Check the pairing and chat audience. |
| `invalid_command`, `invalid_session`, `invalid_rate`, `invalid_position` | Correct the action, media metadata, speed or position. |
| `unsupported` | The peer cannot interpret this operation or result. Use mutually supported actions. |
| `clock`, `exhausted` | Reset the watch connection and start a fresh driver with a monotonic clock. |

## Transport

Construct `Coordinator::new(peer, boot)` from the configured `Peer` and a
fresh process nonce. `step(event, now_ms)` is deterministic and emits
`Effects { seq, error, send, reset, silent }`. The individual entry points
are equivalent.
Pass `line(bytes, stream, now_ms)` input before the chat driver; `None`
means pass through. Use `Offline` for no watch channel, `Negotiating`
until the watch handshake completes, then `Ready`.
Deliver `Effects.send` messages in order on a dedicated
bounded, reliable duplex stream. Dispatch `receive(message, now_ms)` only
for the authenticated remote, current connection and current stream
attempt. Enqueue its reply on that same stream, in order with locally
originated requests.
Read both directions even while awaiting a reply. On stream failure, route
loss or replacement, call `disconnect(now_ms)` and discard the old queue.
Never journal, resend or restore a watch command.

`Reset::Escape { interrupted }` drops the watch stream and its queue. Emit
`disconnected` for any `interrupted` seq before the normal local completion.
Signal escape best-effort with QUIC RESET_STREAM and STOP_SENDING code
`0x57415443` on the outgoing and incoming watch streams respectively.
Either direction can report it first. This carries no playback command
and requires no writable stream or acknowledgement. `Reset::Abandon`
just drops the unfinished streams without an escape signal.
`Reset::Retry` starts a watch proposal. Only local actions produce resets.
Neither failure nor a remote frame can trigger a reconnect loop. Drop both
queues on cancellation, failure or route replacement, including any queued
readiness or close notification.

After boot, each side opens one unidirectional stream starting with the
original `lalia/watch\n` bytes, followed directly by frames. Accept that
preface only during initial negotiation. On explicit retry, first exchange
`{"probe":"watch_retry"}` on a separate bidirectional metadata stream.
The ordinary `accepted` acknowledgment indicates support, not membership.
Older peers reject this unknown envelope, ending negotiation with an
unsolicited `unsupported` error and leaving chat and file transfers online.
The rejection has `seq:null`, `error:"unsupported"` and
`error_kind:"unsupported"`. On this connection that and all subsequent
snapshots show `watch_can_retry:false` and `watch_retry_error:"unsupported"`.
Explain that the peer cannot reconnect watch independently. Another local
`retry` returns `unsupported` with its own `seq` without probing again.
Route replacement clears that capability decision.
Neither the boot identifier nor the initial preface changes.

Only the unsolicited snapshot reporting a failed probe carries
`watch_retry_notice`, repeating its `error_kind` (`unsupported`, `busy`
or `disconnected`). Never infer the source of another error from the
standing `watch_retry_error` capability. See the
[shared examples](vectors/watch-retry.json). Older cores omit the notice.

After acceptance, a retry opens a new unidirectional stream with
`lalia/retry\n` and two big-endian u64s: a nonzero, increasing attempt
number scoped to this sender and connection, and `responding_to`. Zero
in the second field marks a proposal: finish that stream after the header.
If it overtakes the previous pair's reset, hold only the newest proposal
until the old pair closes, including by a local escape. A proposal alone
cannot interrupt a healthy pair. Either peer can reconnect watch, but this
never rejoins the room. A separate per-connection budget admits a burst
of 50 retry probes and replenishes one per 20 ms. An excess probe gets
`deferred` with the fixed wire code `reason:"watch_retry_busy"`: the
requester returns to `offline` with an unsolicited `busy` notice and
can try again. Other
deferrals (including `session closed`) report `disconnected`. Accepted
probes reserve up to 50 proposals. An unreserved proposal consumes the
same budget or is ignored if exhausted. Reservations are paid for at
probe time. After a full refill, up to 50 delayed headers can therefore
arrive alongside 50 new ones. This does not add credit to the separate
frame budget or increase the number of partial headers kept in memory.

Both sides then open a stream with their own attempt number and the
other side's number in `responding_to`. Use the current local proposal's
number if there is one, otherwise allocate a new number when answering.
Crossed proposals thus produce the same pair of addressed streams as a
one-sided retry. Until the addressed reply arrives a crossed proposal is
provisional: a newer answer to our proposal supersedes it. Ignore answers
for retired attempts. Never restore room membership on a new pair.

On each paired retry stream, write the peer's attempt number as one more
big-endian u64, then read and verify the echo of the local number before
accepting frames. This confirms both ends are participating even when a
cancelled proposal arrives late. At most two partial headers wait alongside
the active pair. Only a third **incomplete** header supersedes the oldest
one. `abandon` works even if a peer stalls during the probe or handshake.
Unclassified headers can still deliver a peer's own proposal; addressed
answers to the abandoned attempt cannot restore it.

On `silent`, send any wire reply but skip the client snapshot (refusals
without a new notice, obsolete replies and hidden playback changes).
Queue failure still interrupts the stream. The reader allows a burst of
50 frames and replenishes one per 20 ms. Excess traffic closes only watch.

Requests have increasing per-sender IDs; only the pending ID can complete
a command. `offer` creates the preview. A host `push` carries the original
core input and host sample. The host applies it provisionally; rejection
restores the prior group state and invalidates provisional player tokens.
A guest `apply` carries the input captured from
its observed state. Only the host decides it, returning an error or the
host sample at acceptance. The guest then replays exactly that pending
input. FIFO delivery puts accepted inputs before later pushes. If a host
change crossed the guest's input, the old revision is refused. No incoming
message supplies the actor or replaces the membership list.

Core `Input.seq` is a separate increasing counter per membership. For a
batch from one snapshot, allocate successive numbers with `sequenced`;
the one-at-a-time coordinator uses `input`. Replays cannot repeat a seek,
and the `seen` revision still binds grant/decline to the original request.
Allow additive fields alongside the single `request` or `reply` tag
and alongside `id` inside either envelope. Refuse unknown fields inside a
replicated request, including media, input and command, just like unknown
operations: dropping one could change replay semantics. Decode the envelope
and its `id` independently of the body. Reply to an undecodable request with
`unsupported` under the same ID; an explicit refusal with an unknown
error name also completes as `unsupported`. If the envelope or result
is unreadable, fail only the watch stream and interrupt the visit.
Write `ok` and `err`; accept `Ok` and
`Err` as well. Example request, acceptance and refusal (alternative replies):

```json
{"request":{"id":1,"request":{"apply":{"session":"s","instance":null,"seq":0,"grant":0,"seen":0,"command":{"op":"join"}}}}}
{"reply":{"id":1,"result":{"ok":1200}}}
{"reply":{"id":1,"result":{"err":"unsupported"}}}
```

An accepted `offer` or `push` returns `{"ok":null}`. Only `apply` takes
a host sample.

| Paired reply | Coordinator | Window |
| --- | --- | --- |
| Obsolete ID | Ignore it; never settle another request. | No change. |
| Explicit refusal | Roll back provisional changes and complete the request once. | Keep the last agreed room. |
| Matching success | Apply the host sample or commit the provisional change. | Follow the accepted state. |
| Matching success of the wrong shape, or impossible replay | The peer may already have applied it. Interrupt the visit and close only the watch streams. Never replay the command. | Complete the original request once with `stale_response` or the replay error. Show the interrupted state and require a fresh session. |

Supply monotonic milliseconds from one local origin for all calls. For a
guest request sent at `s` and answered at `r`, the host sample `h` maps
to `h + (r - s) / 2` at local time `r`, an estimate assuming symmetric
latency. Calibrate from the minimum successful round trip per session.
Before a direct sample, pushes use half the host's minimum round trip.
Later pushes and slower replies retain the guest's calibration, bounded
below by the host sample. Projection uses elapsed local time, no wall
clock or timer.

`clock` indicates invalid time arithmetic: for example a reply before
its send time, a host command before the last accepted sample, projection
before an anchor, overflow, or a replay estimate above 2⁵³−1 ms. An offer
with an out-of-range initial sample instead fails as `invalid_session`.
Use one monotonic origin throughout the driver lifetime, across reconnects.

Clock offset between devices is expected. With outbound and return delays
of 80 and 20 ms, the midpoint estimate adds 50 ms instead of 20 ms: 30 ms
ahead, or 60 ms of media at 2×. In general the initial time error is half
the difference between the two legs, rounded down to whole milliseconds.
Queueing, clock drift after calibration and delivery to the player can add
further error. `in_sync` reports player readiness, not a measured bound on
that skew.

## Remaining limits

There is one ephemeral room per pair. Both players need their own copy
of the same media; the driver cannot check that the content matches or
observe decoding, buffering or player drift. No periodic clock samples
or automatic recovery run in the background. A silent peer can keep a
preface or reply outstanding indefinitely. `abandon` stops a stalled
preface and `escape` stops a pending room command. Older peers, competing
stream failures or a lost route can turn an escape into an ordinary
`disconnected` interruption. The signal is advisory, not proof that the
peer saw a pending command. Older hosts may refuse offers without a notice.
