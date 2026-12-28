# Lifetime of a local mark

Synthetic comparison only. One filter, one activation, one eligible
arrival at a time in this table. A mark is optional decoration of the
native text. The message, its visibility and its alerts belong to the
host throughout. Nothing here sends text to a worker. The trial guest
still returns a whole-post vote.

Read the table **after** the host has checked the event's identity.
An ask is for an eligible, current arrival while the worker is alive
and the original 50 ms budget remains. A good reply is a matching,
timely mark. A decline, fault or invalid range from that same request is
a bad reply. Foreign, duplicate, superseded and late replies do nothing.
Expiry is a separate host event, including when no reply ever comes.

| State | Ask | Good | Bad | Foreign/late | Expire | Evict | Replace | Worker gone | Edit | Delete | Close |
|---|---|---|---|---|---|---|---|---|---|---|---|
| Plain P | A | P | P | P | P | P | R | W | E | D | C |
| Asked A | A | S | T | A | T | P | R | W | E | D | C |
| Shown S | S | S | S | S | S | P | R | W | E | D | C |
| Stale T | T | T | T | T | T | T | R | W | E | D | C |
| Replaced R | R | R | R | R | R | R | R | W | E | D | C |
| Worker gone W | W | W | W | W | W | W | W | W | E | D | C |
| Text edited E | E | E | E | E | E | E | E | W | E | D | C |
| Message deleted D | D | D | D | D | D | D | D | D | D | D | C |
| Chat closed C | C | C | C | C | C | C | C | C | C | C | C |

Only A retains a question; only S supplies decoration. Repeated Ask in A
keeps the original question. T ends work for this arrival. R includes a
replacement winner, filter or grant, even with identical bytes. Editing
back to the initial text cannot revive its old answer. Deletion and close
reflect native actions alone. A new activation or new eligible post starts
separately in P. Never backfill edits or replay on reopen.

The host binds an unforgeable local handle to the question and keeps
the exact source revision and text with it. The worker supplies neither
identity nor a new deadline. Test range replies as half-open UTF-8 byte
intervals: nonempty, in bounds, both ends on character boundaries, sorted
and disjoint. Touching is fine. Reject the whole answer on any error.

* At most 64 resident questions and answers combined, following the
  trial queue limit. Evict the oldest resident on overflow and release
  its question or decoration. On demand recompute from the original
  eligible arrival with a fresh handle, only within its original budget.
  This is a cache experiment; it does not change trial dispatch or
  permit a second disclosure of the post to a guest.
* At most 16 ranges per message. This bounds layout work even for a
  repeated single character. The limit is for the synthetic range
  experiment; the whole-post trial needs just one mark.

Check every table cell, drawn sequences, UTF-8 boundaries, saturation
and late replies after reuse. Plant separate faults in identity, expiry,
invalidation, bounds and ordering; require the relevant assertion.
