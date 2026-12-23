# Paired calendar

One event is one meeting in an allowed chat. Its key is `(chat, organizer
endpoint ID, id)`. Choose a fresh opaque `id` for each occurrence, even
when reusing the same title and time. IDs are never parsed or used as paths.
Either endpoint can organize a meeting. The other endpoint is its guest.

## Local commands

From the organizer:

```json
{"op":"calendar","seq":1,"action":{"op":"create","chat":"#dev","id":"meet:α","title":"Planning","description":"Bring notes","start_ms":1800000000000,"end_ms":1800001800000}}
```

From the guest, after receiving the invitation:

```json
{"op":"calendar","seq":2,"action":{"op":"rsvp","chat":"#dev","id":"meet:α","revision":1,"response":"going"}}
```

From the organizer, rescheduling and later cancelling:

```json
{"op":"calendar","seq":3,"action":{"op":"edit","chat":"#dev","id":"meet:α","revision":1,"title":"Planning","start_ms":1800003600000,"end_ms":1800005400000}}
{"op":"calendar","seq":4,"action":{"op":"cancel","chat":"#dev","id":"meet:α","revision":2}}
```

`start_ms` and `end_ms` are integer Unix milliseconds UTC in Dart's
DateTime range (±8,640,000,000,000,000). End must be after start.
By default these are instants, even when both fall at midnight.

For **all-day** events, add `all_day:true` to `create` or `edit`. Encode
the **first included date** and **first excluded date** at UTC midnight
(both values divisible by 86,400,000). These are civil dates everywhere:
read their UTC year, month and day without applying a time zone. For
example, January 15 and 16, 2027, end at the start of January 17:

```json
{"op":"calendar","seq":5,"action":{"op":"create","chat":"#dev","id":"retreat","title":"Retreat","all_day":true,"start_ms":1799971200000,"end_ms":1800144000000}}
```

The editor shows the **last included day**. Choose the same date twice
for one day. For example, March 31 through April 1 sends an exclusive
April 2 boundary. The agenda compares civil dates with the viewer's
local date, without shifting an event when the viewer changes time zone.

Edit replaces the whole schedule. Include `all_day:true` again to keep
the dates, or omit it to switch to timed. Never infer the flag from the
interval's length. A cancellation retains the schedule.

Title and ID must be nonblank, each at most 512 UTF-8 bytes. Description is
optional, up to 8192 UTF-8 bytes. These fields reject control characters,
directional formatting marks and invisible line separators. Descriptions
allow LF and tab. Omitting the description on edit clears it.

`create`, `edit` and `cancel` always address the local organizer's key;
`rsvp` always addresses the remote organizer's key. No actor is supplied.
Supply the displayed `revision` for every operation except creation.
Revisions start at 1. Each edit or cancellation increments the revision
and clears the answer. Cancellation is final. Answers (`going`, `maybe`,
`declined`) can change without advancing the event revision.

If a create response is lost, retry the **same** ID and details. While
that event is at revision 1 this succeeds without saving, resending or
clearing an answer. Different details, edits and cancellations make that
key conflict. Each organizer has 512 keys across all chats in this pair,
including cancelled events and chats removed from the configuration.

The `calendar` snapshot field shows all allowed rows, including
cancellations, sorted by start time then key. After the first RSVP the
organizer sees:

```json
[{"chat":"#dev","organizer":"a","mine":true,"controls":["edit","cancel"],"id":"meet:α","title":"Planning","description":"Bring notes","start_ms":1800000000000,"end_ms":1800001800000,"revision":1,"cancelled":false,"rsvp":"going"}]
```

`mine` identifies the local organizer. The guest sees `mine:false` and
`controls:["rsvp"]`. Offer only the listed actions; a cancellation or
exhausted counter leaves `controls:[]`. `description` and `rsvp` are
null when absent.

Three optional flags describe the answer. An absent flag means false.

* `rsvp_unsupported:true`: the answer needs a newer reader. `rsvp` is
  null. The organizer can still see, edit and cancel a supported event.
* `rsvp_waiting:true`: the guest has a saved answer but is waiting for
  the organizer to repeat this invitation. Show the saved choice if
  readable. Do not present it as confirmed or delivered.
* `rsvp_reset:true`: the invitation changed and the guest's old answer
  no longer counts. `rsvp` is null. Ask the guest to review the new
  invitation before answering again. This reminder is private to the
  guest and survives further edits and restarts until a new answer or
  cancellation.

In the **local view only**, an all-day row has `all_day:true`,
`start_date_ms` and `end_date_ms` **instead of** `start_ms` and `end_ms`.
The values are the same UTC date boundaries as in the command. Older apps
ignore unknown flags; omitting the instant fields makes them report an
incomplete calendar rather than display or edit dates as local times.

## Calendar errors and recovery

| Error code | Recovery |
| --- | --- |
| `invalid_command`, `invalid_event` | Check the command shape, text and time interval. |
| `unknown_event` | Check the organizer and chat, then refresh the calendar. |
| `conflict` | Inspect the existing event. Edit the current revision or choose a fresh ID for a different occurrence. |
| `stale_revision`, `invalid_reply` | Check the updated event before editing or replying again. |
| `unsupported` | Upgrade before changing a schedule or answer that requires newer semantics. |
| `cancelled`, `exhausted` | Stop editing or answering this occurrence. A new occurrence needs its own ID. |
| `calendar_full` | Only existing keys can change. Cancelling does not free a key. |
| `wrong_peer`, `not_allowed` | Verify the paired endpoint and the allowed chats on both sides. |
| `calendar_handoff_failed` | Check peer support, chat scope and storage. Reconnect to deliver the saved change. |
| `storage`, `invalid_snapshot` | Check disk space, permissions, locks and the saved calendar. Recover an intact matching snapshot before reopening. |
| `reopen` | Restart and inspect the saved revision before retrying an uncertain write. |

Show [handoff failures](contract.md#metadata-handoff-failures) on the
matching occurrence. `handoff_errors.event` carries `reason` and the
failed `revision` (including cancellation). `handoff_errors.rsvp` carries
`reason`, `revision` and the guest's reply `serial`. Another answer to
that same revision supersedes the earlier attempt. A reschedule or
cancellation retires the old answer. Reconnect to retry the current
contribution without creating another occurrence.

An answer to a superseded revision is rejected as `stale_revision`, even
on replay. For example, a guest with a timed-only driver can answer the
old invitation after refusing its all-day replacement. The guest sees
`calendar_handoff_failed` (`reason:stale_revision`, or `rejected` on
older drivers). Upgrade if necessary, reconnect and review the current
invitation. A delayed rejection cannot mark a newer answer as failed.

## Storage and replay

`lalia-peer` keeps a locked, checksummed `calendar-<pair hash>.state`
beside chat history. A missing snapshot starts empty. Removed chats remain
private on disk, excluded from view and replay. Additional snapshot and
row fields survive writes without entering the view or wire. `reopen`
requires restarting the driver after an uncertain directory sync.

On [reconnect](contract.md#calendar-and-catalog) each side first replays
its latest organized events, including cancellations. Replay a saved
answer at most once per connection, after the authenticated organizer
repeats the identical invitation. Set `rsvp_waiting` on opening a saved
calendar and again on each connection. Missing or unreadable envelopes,
older revisions and conflicts cannot release the answer. Clear the flag
when replay sends it, even though the stored invitation did not change.
A changed event retires that answer. A fresh answer supersedes any
pending replay.

An `event` carries the full schedule and may skip revisions.
An `rsvp` names the receiver's event by chat, ID and revision, with an
increasing reply serial within that revision. Earlier schedules, older
serials on the current revision and duplicates are harmless. Conflicting
values at one counter, replies to unknown or future revisions and attempts
to reopen cancelled events are rejected. A late answer cannot apply to
another occurrence.

On disk and between peers, `event.details` includes `all_day:true` only
for date schedules, alongside `start_ms` and `end_ms`. Timed events keep
their original shape.
An older peer rejects the all-day envelope, including a cancellation,
without interrupting chat. The sender sees `calendar_handoff_failed`
with reason `unsupported`. The receiver may have a previous timed
revision until it upgrades and reconnects. Never retry by dropping
`all_day`. An older local driver rejects an all-day command and cannot
open a calendar containing dates; it leaves the file intact and chat
available. Upgrade the driver to reopen that calendar.

## Extending the protocol

The event, its `details`, the RSVP and its `reply` may each carry
optional JSON fields (up to 4096 bytes of compact JSON per extension
map, at most 16 levels per value). Keep them on the same contribution
through storage, replay and local edits. They participate in duplicate
checks. A newer remote publication replaces the entire contribution;
rescheduling retires the reply and its fields. On disk the outer RSVP
fields live in `reply.rsvp_fields`. Local commands remain strict. Actor,
control, routing and misplaced time fields cannot be extensions.

For changes a reader **must** understand, include `requires` or `kind`
on the affected record and retain the base fields. Keep and replay
these contributions under the usual authority and counter checks. A
newer unsupported invitation replaces the previous actionable one.
For an unsupported event or `details`, show `unsupported:true` with
no time fields or controls. Request an update instead of guessing the
time or offering an RSVP.
The core still accepts explicit organizer cancellation, preserving the
opaque schedule.

An unsupported RSVP or `reply`, including an unknown nonblank response
label up to 512 UTF-8 bytes, affects only the answer. Show
`rsvp_unsupported:true` and preserve the opaque answer for replay.
A guest using an older driver cannot overwrite it. A newer answer to
the same revision can replace it under the usual serial checks.

Unknown operations and unreadable base records require a compatible
driver; an unreadable base record on disk prevents opening the calendar.

## Network calendar (General)

On a network with General calendar support, `calendar` is rebuilt from
the currently visible signed General records. The key is `(#general,
organizer account, id)`. The channel identifies the signer's stable
account across devices. Each other account can answer once per revision
and replace its own answer. The paired handoff and snapshot rules above
do not apply.

Use the same strict local actions and detail validation as above with
`chat:"#general"`. For `edit`, `cancel` and `rsvp` also copy the displayed
`schedule_id` alongside `id` and `revision`. It names the exact signed
event. Both `schedule_id` and the `organizer` account ID are 64 lowercase
hexadecimal digits. A creation takes no `schedule_id`. A retry of
the current, readable revision 1 with identical details is a no-op.

### Signed operations and selection

The calendar body is JSON. General and the actor are implicit.

* `{"op":"schedule","id":"meet","details":{"title":"Planning","start_ms":0,"end_ms":60000}}`
  creates revision 1. The lowest event ID wins for each key. Admit the
  first 512 distinct keys per organizer in that order, including cancelled
  and unsupported keys.
* `{"op":"change","schedule_id":"…","revision":1,"change":{"edit":{"title":"Later","start_ms":60000,"end_ms":120000}}}`
  replaces the full schedule. Use `"change":"cancel"` for a final
  cancellation retaining the parent schedule. Only the organizer can
  change the exact current event at the stated revision. Among siblings
  cancellations precede other changes, then lowest event ID wins.
  The winner's event ID becomes the new `schedule_id`; its revision is
  the parent's plus one, up to **256** inclusive.
* `{"op":"answer","schedule_id":"…","revision":1,"serial":1,"response":"going"}`
  answers the exact readable, uncancelled schedule. The highest serial
  from each guest wins, then lowest event ID. Serials run from **1 to
  1024** inclusive per account and schedule. Each edit retires answers
  on the winning path and starts fresh serials. `rsvp_reset:true` reminds
  only a guest whose previous answer was retired, until they answer
  again or the meeting is cancelled.

Records outside these limits or with missing parents have no effect.
A cancelled parent accepts only an explicit resolving cancellation,
as described below. A losing parent can contribute only answers
to an identical proposal, as described below. Recompute on visibility
changes, including arrival of a missing parent. Duplicate deliveries count
once. At the revision limit there are no organizer controls; guests can
still answer an active invitation. At the serial limit only that guest
loses the RSVP control.
Attempts to exceed either limit return `exhausted`.

### Rows and competing devices

Each winner has `chat`, `id`, `organizer`, `mine`, `revision`,
`schedule_id`, `cancelled`, `controls`, `attendees`, `rsvp` and the
timed or all-day view details described above. `attendees` lists
`{"account":"…","response":"going"}` entries in account ID order.
`rsvp` is the viewer's own current answer or null. Unsupported rows
come first, then schedules by start time, breaking ties by organizer
and `id`. Read-only views always have `controls:[]`.

If distinct creations compete for a key or distinct organizer changes
compete for a winning parent, the winner also has `disputed:true` and
`alternatives`. Ordinary edits and cancellations leave disputes in
place: changing one parent does not attest to having seen its siblings.
Identical understood siblings share a display row. These are creations
of the same key or edits of the same signed parent with the same
revision, cancellation state and complete schedule details, including
description and all-day status. The lowest event ID still wins.

An answer stays bound to its exact signed event and revision. When
projecting the winner, include answers to its identical siblings,
choosing the highest serial per guest across them and breaking ties by
lowest answer event ID. A replacement names the winner and increments
that guest's joint serial. Never follow edits or cancellations of a
losing sibling. A new revision retires these answers even if its details
are unchanged. Opaque or differing proposals never share answers.

Each distinct alternative contributes one full row at its own revision and
event ID, with the same `mine`, `controls:[]`, `attendees:[]` and
`rsvp:null`, without nested disputes or answer flags. Show creations
first, then siblings by increasing revision, in selection order within
each revision. Show at most **8** per key; `alternatives_omitted`
counts additional siblings and is absent when zero. An undisputed
row has none of these dispute fields. Only the winner is actionable;
answers and further changes on disputed branches cannot change the
winner, its reminders or its alternatives.

### Resolving a dispute

The organizer can submit a full `edit` or a `cancel` with `resolves` alongside
the current `schedule_id`. Copy **1 to 8 distinct** `schedule_id`
values from this row's displayed, readable `alternatives`. For example:

```json
{"op":"edit","chat":"#general","id":"meet","schedule_id":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","revision":2,"title":"Planning","start_ms":60000,"end_ms":120000,"resolves":["bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"]}
{"op":"cancel","chat":"#general","id":"meet","schedule_id":"cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc","revision":3,"resolves":["dddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddd"]}
```

Omit `resolves` for an ordinary edit or first cancellation that leaves
all disputes in place. An empty list, duplicates, malformed IDs or use
on another action return `invalid_event`. An alternative no
longer displayed on that meeting returns `stale_revision`; an opaque one
returns `unsupported`. Refresh and review the new list before retrying.

A cancellation is final. If a readable cancelled row has a readable
displayed alternative and revision below 256, its organizer alone sees
`controls:["cancel"]`. All other cancelled rows have `controls:[]`.
To acknowledge remaining or late forks, cancel the current signed
cancellation again **with a nonempty `resolves`**. This advances the
revision and keeps the cancelled schedule. No edit, RSVP or ordinary
cancellation can follow a cancellation.

The signed `change` carries `resolves` in sorted order alongside
`"change":{"edit":…}` or `"change":"cancel"`. Only a winning, understood
organizer change removes alternatives. It clears answers and advances
the revision as usual.
During replay, match each ID only against readable alternatives already
on that meeting's winning path, before adding the change's own siblings.
A late fork can push a cited ID past the display limit without invalidating
the citation. Uncited alternatives remain, even at identical details under
another ID. Fill vacated slots in display order and recompute the omitted
count. Readers predating `resolves` treat a merge as an opaque change
and stop at the first cancellation.

### Newer senders

General retains the original signed bytes for replay. Keep the base
fields valid. Extension maps on an operation, its schedule details
or a new change variant have the paired size, depth and reserved-field
rules above. Also
reserve `account`, `schedule_id`, `change`, `resolves`, `details`, `serial`,
`response`, `attendees`, `cancelled` and `rsvp` outside their defined
positions. Unknown operation names and malformed base records are
ignored.

On an active parent, a malformed `resolves` on an otherwise valid signed
change makes that version opaque. It still competes, including with
cancellation precedence, but resolves nothing. Only an understood
resolving cancellation can advance a readable cancelled parent.

Any extension on a schedule or change, including nested schedule
details, makes that version opaque to this reader. So does a new
`change` variant (a label or single-key object with such a label).
Labels follow the same validation as IDs. Apply the same authority,
parent, counter and selection checks.
Show `unsupported:true` instead of details, `controls:[]`,
`attendees:[]` and `rsvp:null` on a winner or alternative. A later
readable full edit can supply details again. A cancellation of an
opaque schedule retains its opacity.

An extended answer or unfamiliar valid response label affects only
its guest. Omit it from `attendees`, show that guest
`rsvp_unsupported:true`, `rsvp:null` and no controls, and allow a
higher serial to replace it. Local attempts to act on an uncancelled
opaque schedule or overwrite an opaque answer return `unsupported`.
