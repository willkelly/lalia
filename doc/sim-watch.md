# Watch together in the simulator (W03)

`lalia-core` starts with `watch_stream: "ready"`, `watch_available: true`,
`watch_can_retry: false` and `watch: null`. `watch_chats` lists all
eligible chat IDs in directory order (all channels and `@mira` in the
default simulation), including on errors and while disconnected.
The viewer and Mira use the
[paired watch commands and views](watch.md) in
memory. A request and its reply complete in the same input line. Watch
connectivity is independent of chat `online`. Restarting forgets the room.
Session IDs are deterministic fixtures. Discard old player callbacks and
session state when restarting the simulator, even if the same ID recurs.
Neither endpoint opens media or sends anything over the network.

Use `{"op":"watch","action":{…}}` for viewer actions. A non-object
action or invalid `seq` returns `invalid_command` without affecting the
room. Only a valid sequence number is echoed. Copy the current
`session` and `revision` from `watch` as in the paired protocol. To exercise
the player without loading media, send `ready` with the current `target`
when `syncing`. Browsing, returning to chat and reopening the player send
no watch command.

These extra **top-level** commands are for the simulator only:

| Command | Effect |
| --- | --- |
| `{"op":"watch_offer"}` | Mira hosts *Alpine Light* in `#dev`, seeks to 12:48 and plays. You see a preview. Optional `chat` selects a simulator channel or `@mira`. |
| `{"op":"watch_join"}` | Mira joins your room. |
| `{"op":"watch_leave"}` | Mira leaves. If she is the host this ends the room. |
| `{"op":"watch_escape"}` | Mira stops watch locally. The simulator delivers the deliberate stop signal: `reason:"peer_escaped"`. |
| `{"op":"watch_request"}` | Mira asks for control. Answer with `grant` or `decline` using `watch.peer` as `member`. |
| `{"op":"watch_grant"}` | Mira grants your pending `request`. |
| `{"op":"watch_advance","ms":5000}` | Advance the shared monotonic clock by five seconds. |
| `{"op":"watch_finish"}` | The current controller seeks to the duration. Playback stops with `ended_at_end: true`; the room stays open. |
| `{"op":"watch_end"}` | The host leaves, even if control has changed hands. The room ends with `reason: "host_left"`. |
| `{"op":"watch_disconnect"}` | Interrupt the watch stream. `watch_available` becomes false. |
| `{"op":"watch_negotiate"}` | Interrupt the old stream and install one waiting for its preface. `watch_stream` becomes `negotiating`. |
| `{"op":"watch_ready"}` | Deliver the preface. A late preface after abandonment returns `stale_request`. |

Only `watch_advance` changes the clock. `ms` is a nonnegative integer;
the clock starts at zero and cannot exceed 2⁵³−1 ms. Snapshots use the
same `as_of_ms`, `position_ms`, `group_position_ms`, optional
`play_from_ms` (moving target's original position), `playing` and
`rate_milli` fields as paired playback. Use the client's monotonic receipt
time for between-snapshot projection, never as the simulator's clock.

To check local pause, offer, join and report ready. Send `pause_for_me`
at 768000 ms, switch to `@mira`, then advance 5000 ms. The room remains
`paused_here` at 768000 while the group reaches 773000. `rejoin` follows
the group again; report ready for the new target. `leave` returns you to
preview. `dismiss` hides it without ending Mira's room.

After disconnect or `escape`, `{"op":"watch","action":{"op":"retry"}}`
immediately reconnects watch. If you hosted an interrupted room, `resume`
offers a fresh session at the saved position. Mira must join again. If
Mira hosted, use `watch_offer` for a new preview.

To simulate a stalled preface, send `watch_negotiate`. Advancing time
does not finish negotiation. A `retry` now returns `busy`. Either send
`watch_ready` or use `{"op":"watch","action":{"op":"abandon"}}` and
then `retry`. Abandonment leaves the interrupted room intact.

To test competing offers, host a clip, send `watch_disconnect`, `retry`
and then `watch_offer`. Mira gets `room_active`; the simulator reports
that error alongside your saved room with `peer_wants_to_host:true`.
Use `resume` to keep hosting or `dismiss` and send a new `watch_offer`
to preview Mira's film. The simulator has no transport races or packet
loss; a real deliberate stop signal can be missed.
