# Paired catalog

A listing advertises a title to the configured peer in one allowed chat.
`listed_only: true` means the listing grants no access to media. No catalog
operation reads a source file, schedules storage, starts playback or grants
a download. A separate share has its own audience and lifetime.

## JSON lines

Review the chosen labels and audience locally before sending `publish`.
Submit one command per title. `seq` is optional. A running paired driver
answers each tagged catalog command with one snapshot bearing that `seq`,
including on refusal. This is a local result; it never waits for the
remote peer. Later delivery failures are unsolicited. A stopped driver
ends all pending requests; inspect saved state when reopening.

```json
{"op":"catalog","seq":1,"action":{"op":"publish","chat":"#dev","id":"book-1","title":"The Odyssey","edition":"Unabridged","category":"Audiobooks","offer_id":"reading-42"}}
{"op":"catalog","seq":2,"action":{"op":"browse","chat":"#dev","offset":0,"limit":25}}
{"op":"catalog","seq":3,"action":{"op":"unlist","chat":"#dev","id":"book-1"}}
```

Use an opaque `id` of 1–128 ASCII letters, digits, `-` or `_`. `title`
is required; `edition`, `episode` and `category` are optional. Labels are
nonblank and at most 512 UTF-8 bytes. Embedded slashes such as `AC/DC`
are valid. Leading slashes, backslashes, controls, directional formatting
marks and invisible line separators are rejected. Local actions reject
unknown fields so a misspelled label cannot silently clear the old one.
`publish` replaces the labels and offer hint for that chat and ID,
clearing omitted known fields.
`unlist` removes only the caller's listing. Repeating the current value is
a no-op. A later explicit publication can relist it. Each owner has 2,048
keys across this pair's chats, including unlisted titles and removed chats.

Optional `offer_id` is an opaque [file offer](files.md) ID, nonblank and
at most 1024 UTF-8 bytes without controls or directional marks. To show a
file alongside a listing, match **all three** fields in the current `files`
array: `(sender, chat, id) == (owner, chat, offer_id)`. Only that file's
`access` and `controls` determine available file actions. A missing,
revoked or expired offer grants nothing. Never match by title, filename
or ID alone. Unlisting does not revoke a separate offer.

The `chats` directory in a `lalia-peer` snapshot lists the chats configured
for this pair. When the catalog is available, every chat in that directory
can be browsed, even if no files have been shared. The `catalog` field
initially shows the first configured chat. `browse` selects a chat and a
zero-based offset (default 0) and limit (1–100, default 25) for this
process only. An unconfigured chat gives `invalid_page` for a browse
request and `not_allowed` for publish or unlist. A refusal leaves the
selected page unchanged.
Rows are ordered by `(owner, id)` and include all advertised details:

```json
{"chat":"#dev","revision":"1","offset":0,"limit":25,"total":1,"rows":[{"chat":"#dev","owner":"a","mine":false,"controls":[],"id":"book-1","title":"The Odyssey","edition":"Unabridged","episode":null,"category":"Audiobooks","offer_id":"reading-42","listed_only":true}]}
```

`mine` identifies local listings. Their `controls` normally contain
`["publish","unlist"]`; remote or exhausted rows have no controls.
`total` counts live listings in that chat, including cached titles while
the owner is offline. `revision` is an opaque string for this chat's whole
inventory. It survives restart and page changes. An off-page update or
unlisting changes it even if the visible rows stay the same. Compare it
within the same pair and chat. If it changes between pages, discard cached
offsets and browse again from zero. Browsing never sends anything.

## Catalog errors and recovery

| Error code | Recovery |
| --- | --- |
| `invalid_command`, `invalid_listing` | Check field names, ID, labels and optional offer ID. |
| `invalid_page` | Select an allowed chat and a limit from 1 to 100. |
| `wrong_peer`, `not_allowed` | Verify the paired endpoint and the allowed chats on both sides. |
| `unknown_listing` | Browse the chat and choose an existing local listing. |
| `conflicting_listing` | Check the owner's saved state before publishing a newer generation. |
| `catalog_full` | Reuse a key or reduce optional wire data. Unlisting frees neither keys nor preserved fields. |
| `exhausted` | This key cannot advance. Choose a new ID for a new listing. |
| `catalog_handoff_failed` | Check peer support, chat scope and storage. Reconnect to deliver the saved change. |
| `storage`, `invalid_snapshot` | Check disk space, permissions, locks and the saved catalog. Recover an intact matching snapshot before reopening. |
| `reopen` | Restart and inspect the saved listing before retrying an uncertain write. |

On local rows `handoff_errors.catalog` contains the last failed
`generation` and [reason](contract.md#metadata-handoff-failures).
An unlisted record has no live row. When this chat has failures,
`catalog.handoff_total` counts them (including unlistings) and
`catalog.handoff_errors` pages `{id,failure}` entries by ID using the
same offset and limit, independently of the live rows. Absent means
zero. Reconnect to retry the latest generation; do not republish a
removed listing to retry its unlisting.

## Driver and replay

On [reconnect](contract.md#calendar-and-catalog) `lalia-peer` replays
**all** allowed local records including tombstones, independent of the
selected page. It never forwards cached records or scans a private folder.
For example, the payload of a `catalog` unlisting is:

```json
{"chat":"#dev","id":"book-1","generation":2,"title":null,"edition":null,"episode":null}
```

The authenticated author owns the `(chat, owner, id)` key. Generations
start at one and advance on each change. An explicit null title is an
unlist, retained even if received first. Ignore stale and identical
messages; reject conflicting values at the same generation, including
differences in optional fields. An offline peer learns of removal on
delivery or replay.

### Mixed versions

New optional fields on a wire listing must be safe to ignore, including
on a tombstone. Readers preserve their JSON values when reserializing
the message. A newer generation from the owner replaces the full wire
value, including those fields. A local editor that does not understand
them carries them through edits, unlisting, relisting and reconnect.
They never become controls, file permissions or visible labels.

Each listing's additions must fit in a 48 KiB object with at most 64
nested arrays or objects inside it. Count the compact UTF-8 JSON object,
including names, escapes and braces. A listing without additions costs
zero bytes.
Each writer has **256 KiB** total across the pair's chats, including
tombstones and removed chats. A newer generation replaces the previous
charge for its key. Both ends check the limit before committing a change
and when opening a saved catalog for replay. Exceeding it gives
`catalog_full` without advancing a generation or dropping fields. As for
any [open failure](contract.md#calendar-and-catalog), the driver reports
`storage` if the saved catalog exceeds the limit. If delivery was
reordered, deliver the reductions first and replay.

Numbers in extensions (including nested values and private saved fields)
must be integer literals from `-9223372036854775808` through
`18446744073709551615`. Use `0` for zero. Larger integers, `-0`, fractions
and exponent notation may be decoded as rounded floating-point values
and are rejected. Encode other numeric formats as strings.

Do not extend the meaning of an existing field this way. A missing
`title` is invalid, never a deletion. `op`, `owner`, `path`, `grant`,
`blob`, `access` and `required` are reserved and rejected. A change
that cannot safely be ignored needs a distinct, explicitly supported
operation. Older strict readers may reject an extended publication;
do not retry a different value at the same generation.

Keep `catalog-<pair hash>.json` with the profile. The coordinator locks
its `.lock` sibling and atomically replaces the snapshot before releasing
sends. Removed chats remain private on disk until allowed again. Additional
snapshot and row fields survive edits without entering the view or wire.
The reserved row map `catalog_wire_fields` holds only public wire additions,
separately from those private fields. It may not shadow known fields.
Before making an optional field known or reserved, handle snapshots from
readers that already saved it in this map. Validate and migrate the public
value without changing its generation or replayed meaning, or reject the
snapshot explicitly. Never silently discard it, reinterpret it as authority,
or promote a same-named private row field. Reject ambiguous collisions.

`storage` means no commit; `reopen` means directory sync was uncertain.
Reopen before continuing in the latter case. `open` rejects invalid
snapshots rather than silently resetting generations.
