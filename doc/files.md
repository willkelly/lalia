# File transfers

## Sharing again

The identity of a share is the offer, not its content. Sharing the
same file again with a fresh offer ID creates a separate card and post
in the same chat, even when the stored bytes are reused. Replaying an
existing offer ID for the same sender in that chat keeps its original
post, timestamp and delivery state. Never infer this match from a
filename, digest or occupied chat row alone.

## General network files

In the Linux desktop, paste files into the composer, drop them on the
chat, or use the paperclip. Check the names before confirming the posts.
The [private folder browser](library.md) can also review a file for
General or another [public channel](#public-channel-posts). Only explicit
confirmation releases an offer. Every current and future network member
can download and keep the shared file.

An offer is a signed, sealed General post. It reaches other members with
the rest of their history, including on late join. The file itself moves
only on request. A post receipt does not confirm anyone saved the file.
Keep a copy online if you want other members to be able to download it.

Only show the attach control for chats in `file_offer_chats`. The driver
reports free cache space in `file_free_bytes` when known. There is no
application size cap. `file_max_bytes` describes the largest representable
file given signed filesystem offsets and, for General, authentication tags.
For example, with fresh command sequence numbers:

```json
{"op":"file","seq":1,"action":{"op":"offer","chat":"#general","id":"local-42","path":"/home/me/hello.txt"}}
{"op":"file","seq":2,"action":{"op":"download","chat":"#general","id":"EVENT_ID","sender":"ENDPOINT"}}
{"op":"file","seq":3,"action":{"op":"export","chat":"#general","id":"EVENT_ID","path":"/home/me/copy.txt"}}
```

Replace `EVENT_ID` with the **signed event ID**, not the client ID used
to offer it. `ENDPOINT` is the author's full endpoint ID. Match a row's
`file` to `files` by chat, sender and event ID. The card's `post_id` is
the row's local ID. Use only the listed `controls`. `cancel` stops a
download; `open` returns a verified local copy in `file_path`; `export`
requires a new destination. `file_pending` describes local disk work.
The card's `blob.id` is the BLAKE3 digest of the ciphertext, but `blob.size`
and `bytes` are user-facing plaintext counts. No key appears in a card.

New networks grant `generalFiles = ["#general", ["offer", "fetch", "serve"]]`
in signed genesis. On a text-only General network, stop the founding
device's driver and run `lalia-peer PROFILE network enable-files` there.
The founder's root signs an additive grant. Restart the driver to share it
with other members. Repeating the command does not replace the grant.
General text permission alone does not grant file access. The signed body is
`[clientID, filename, ["file"], {"file": [digest, size, key]}]`.
Both digest and key are 32-byte strings. Unknown requirements and old
unkeyed offers are opaque. Safe mode has no file operations.

Generate an independent random key for each offer. Split the plaintext
into 65,536-byte chunks, with one empty chunk for an empty file. Encrypt
each with ChaCha20-Poly1305, appending its 16-byte tag. Use zero-based
chunk numbers and unsigned big-endian 64-bit integers:

```
nonce = 0x00000000 | chunkNumber
AAD   = "lalia/network/file\0" | plaintextSize | chunkNumber
```

Hash the concatenated ciphertext and tags. The signed post carries the
key inside the sealed General frame.
Every General reader can read that post, including a forwarding member.
An Iroh relay or a holder of only the ciphertext cannot decrypt the file.

On a full link, `{"chat_file":"EVENT_ID","offset":0,"via":["ENDPOINT"]}`
requests a Bao suffix at a block-aligned **ciphertext** offset. `via`
contains one to eight unique endpoint IDs. Only its last entry, the
authenticated sender, establishes identity. Earlier entries help avoid
loops. Recheck membership and the post's authorization before serving.
An intermediate member can stream the response without caching it.
Persist download intent and verified offsets in `network.downloads`.
Check Bao blocks, length, clean stream end, whole ciphertext digest and
chunk tags before reporting a cached download. Recheck integrity when
opening or exporting. The content-addressed files in `network.blobs`
are ciphertext. An explicit open creates a private decrypted temporary
file there, removed on the next open or profile startup.

For a cached file, losing the network route does not by itself remove
local access. Losing the card does. If the signed event or live folder
entry disappears during preparation, cancel the copy even if the same
card later returns. Save becomes final when the driver accepts the
verified export for publication (`finishing`); report the actual result
after that point. Open can discard a temporary copy until the driver
hands back its path. Never launch a withdrawn card's late result.

### Inline image preview

| State and input | Driver transition | UI transition |
| --- | --- | --- |
| Cached → inline image | Verify the authorized post's local bytes in memory. Reply once to the requesting sequence. | Bind each request to its exact file card and digest. |
| Verifying → result | Withdraw the work if the card or permission disappears, even if it returns. | Decode only the current successful answer within the limits below. Show the first frame or an inline failure. |
| Showing → Hide, replacement or withdrawal | No durable change. | Drop the preview and ignore stale replies and late frames. |

For cached General posts, the transcript asks the existing disk worker
to verify each eligible PNG or JPEG again. The command is `file` with action
`{"op":"preview","chat":"#general","id":"EVENT_ID","sender":"ENDPOINT"}`.
Require the exact sender, active grant and signed file event. Offer this
control only for nonempty `.png`, `.jpg` or `.jpeg` posts up to 2 MiB,
not live folder entries. A name suggests a format; it proves nothing.
The limit applies only to previews. Download and Save work independently.

Decrypt into memory and check every tag, length, EOF and digest as for
Open. No temporary plaintext file, network fetch or desktop launch.
Return `file_preview` (lowercase hex of the verified file, at most
4 MiB in JSON) only in the matching successful local reply. Do not put
the result in history. The worker wipes its byte buffer on drop. The
JSON string, desktop copies and decoded pixels are released normally;
they are not securely wiped.

Check the same card, digest, size and permission on the desktop before
decoding. Require PNG or JPEG magic, dimensions at most 4096 on either
axis and at most eight million pixels. Show the first frame only, sized
to the card. Bypass the global image cache. A decode failure affects
only the preview, never the verified file or its other controls. The web
build supports PNG previews only: it checks the leading IHDR dimensions
because Flutter Web cannot read the descriptor size before decoding.

Verify one image at a time and retain at most eight replies for mounted
rows. Leaving the log window, losing authority, withdrawing the card or
stopping the core retires a preview, including any outstanding reply or
decode. A returning card needs fresh verification. **Hide image** keeps
the file collapsed in this window until **Show image** is chosen.

Right-click, long-press or use the image menu for actions. **Copy image**
on GTK copies the first frame at original resolution. **Open** and
**Save as** export a new copy. Only after a successful export can **Show
in folder** open the chosen directory. Keep the directory in this session
only, never the peer's private cache path.

### Public channel posts

Can we reuse General's file path? Yes. A public channel
has the **same audience** and uses the same signed stream. Only the
timeline changes. Require **both** `generalChannels` and `generalFiles`
on that stream. Use the existing independent file key, ciphertext cache,
transfer, resume and preview rules. No extra roster action, transfer
protocol, store or permission is needed.

| State and input | Driver transition | UI transition |
| --- | --- | --- |
| Authorized channel → attach | List the exact `#native-…` creation in `file_offer_chats` only if writable and forwardable. | Show the destination and explain that everyone in the network can get the file. Keep the draft. |
| Review → confirm | Pin the original chat through preparation. Recheck both grants and that exact creation before signing. On failure discard the prepared import. | Never follow a focus or title change to another channel. Report failure at the original target. |
| Receive → missing creation | Keep the signed offer in ordinary history. Request its creation by ID within the bounded window below. No card or blob access. | Never show the filename in General or a namesake. |
| Verified creation → visible post | Project only in that channel at a strictly later signed depth. Match work by chat, sender and file event. | Use the ordinary card, including Download, Save and inline images. |
| Card or creation withdrawn, including any future channel deletion or archival | Stop transfers and retire previews as for General. Recheck both events before serving. | No stale action, returning post or late reply may revive a preview. |

At each sync projection, request at most 64 distinct missing creations
across text and files, newest local receipts first, for four weeks
after the last newly received reference. This bounds extra lookups,
not ordinary predecessor repair or history. A creation arriving later
through normal sync still resolves its posts. Locally hiding a channel
is a display preference, not archival.

The new General body is `[clientID, filename, ["channelFile"],
{"channelFile": [creationID, digest, size, key]}]`. All three IDs or
keys are 32-byte strings. As with channel text, the creation must be a
visible signed creation, and the client ID shares the ordinary post
namespace. Replay with a different scope or file is not a retry. An
older reader sees an unsupported body, never a General file. Existing
`file` posts keep their original encoding. Requests still name the signed
file event, which commits to the channel and ciphertext; a matching
digest in another channel confers no authority.

This binding is for public posts only. Safe and imported timelines
cannot accept offers. A DM needs its own private envelope and access
checks. A public channel file grants no folder or Watch permission.

### Direct messages

The offer is one ordinary signed `directText` between two stable accounts.
Use the filename as text, require `directFile` and put
`"directFile": [ciphertextDigest, plaintextSize, key]` beside the usual
writer position in the signed extensions. Use the same filename, size,
fresh key and chunk rules as a channel file. Only the required feature
can grant access: unknown optional data on an old text message cannot turn
it into a file. Reject a missing or malformed required value. Older readers
cannot accept this offer. No General grant or public record is involved.

| State and input | Driver transition | UI transition |
| --- | --- | --- |
| Writable DM → attach | Advertise `direct_files:true` with private messaging and file storage available. Require the exact `@account`, current DM grants and resolved, unrestricted policy, even before the first message. Keep `file_offer_chats` for public destinations. | Show the recipient and explain that both accounts' devices can get and keep a copy. Apply the first-send courier disclosure. Keep the text draft. No live folders or Watch. |
| Confirm → import | Reject duplicate client IDs before starting work and again before installing ciphertext. Recheck the destination before signing. Remember the local copy before committing the private event. Use the same writer positions and delivery queue as text. | Keep work at its original destination. Cancellation or lost authority during import prevents posting, even if the grant returns. |
| Receive or recover | Verify the original offer as for text. The private mirror, courier and encrypted history carry the signed offer, never the file bytes. Recovery does not requeue or ACK. | Show the file only on the matching DM row. Delivery refers to the message, not a download. |
| Download → waiting or receiving | Request the signed event only from current devices of the sending account or this installation's own account on authenticated full links. No third-party fallback. Resume verified ciphertext as above. | Wait for a device with the file. Keep progress, cancellation and failures on the card. |
| Incoming `chat_file` | Require the exact authorized DM event, a single hop from the authenticated requester and a verified local cache entry. Serve to own siblings or from the sender's account to the recipient's. Never forward a request. | No read or download receipt. |
| Cached → inline image, Open or Save | Recheck the card, sender, account and policy. Use the same local verification and preview limits as above. | No public media lookup, player, invitation or automatic download. |
| Unresolved policy or update hold | Stop affected work immediately. Keep download intent for resumption or cancellation. A route loss alone leaves permitted local copies usable. | Retire previews and pending offers. Preserve ordinary DM history and independent public access. |
| Block or removal | Also clear the affected download requests. Never restart them on unblock. An exact cancel remains harmless after withdrawal. | Require a new Download after unblock. |

As for public files, withdrawal cancels Save during preparation. Once
the driver accepts publication, report the actual result even after a
block. Discard withdrawn Open and preview results until handoff.

Neither side sends a private event ID to a public helper. In the local
download index use an installation-keyed digest of the conversation,
author and event. Address the private stage by the same digest so a
delayed Cancel can discard it even without the decrypted post. Bind
requests to an opaque tag of the peer and its signed block heads. A
stale download list cannot revive an old request after an unblock.
A checkpoint never grants access.
An offline recipient can receive the offer before any source of bytes is
reachable. A courier holding the envelope cannot supply the file.
Show who needs to come online while waiting. A possible next step is an
optional, quota-bound ciphertext deposit with the courier or history
copy. That requires a private lookup: do not publish the event or digest
to discover providers.

## Paired files

An offer shares one immutable file with the configured peer, in an allowed
chat. The key is `(chat, sender endpoint ID, id)`. Reusing that key with a
different name, size or BLAKE3 digest is a conflict. A listing, a chat post
and a chat history receipt grant no access to files.
Each committed offer creates one ordinary timeline post. Its `text` is
the filename, `ts` the sender's posting time and `file` is `{sender,id}`.
Join `rows` and `extra` to `files` by `(row.chat, row.file.sender,
row.file.id)`. The post and offer can arrive separately. Show the fallback
text until the matching card arrives. Use the card's `filename` for all
file actions even if the post says something else. Replies, reactions, paging and chat
receipts use the **post** ID. Retention, download and revocation use the
**offer** ID. A closed card keeps its original place in history.

A card with a matching post includes `post_id` (the local row ID) and
`ts` (the post timestamp). To reveal a post outside the current window,
send `{"op":"snapshot","chat":"#dev","limit":50,"through":"POST_ID","seq":9}`
with the card's chat and `post_id`. The one-shot page ends **with** that
post. A missing `post_id` means there is no matching local row yet; do
not infer the ID from the filename or the presence of a remote offer.

The post carries `lalia_file_id` on the wire; its sender comes from the
authenticated author. The primary wire ID is `file-` plus the 64 lowercase
hex digits of BLAKE3 of the UTF-8 offer ID. If a legacy message occupies
that ID in the same chat, try eight alternatives in order: hash the same
bytes prefixed by two bytes, zero and the slot number (1 through 8), and
use the same `file-` prefix. All these IDs are reserved. The receiver
checks the ID against the same candidates without needing the sender's
legacy history. An ID alone never links a post. The first valid post for
the chat, authenticated sender and offer ID keeps the link. Older peers
that recognize only primary IDs display a fallback post as plain text.
Keep incoming cards accessible independently of the timeline: a missing
link cannot distinguish delay, refusal and an unrecognized post ID.

After a crash between the offer and post commits, reopening the profile
inserts missing posts once, timestamped at recovery. This includes older
profiles' closed offers. Existing posts keep their IDs and timestamps.
If all nine IDs are occupied, the offer remains in `files` without a
`post_id`; other offers can still be posted.

An outgoing card with `post_rejected:true` keeps its `post_id` and `ts`.
Show that the peer refused the **chat post**, along with the matching
row's `reason` from `rows` or `extra`. Do not retry or replace the post.
The offer is independent; continue to use its `controls`. A late
acceptance clears `post_rejected` (absent means false). This is a
per-card fact, not a global storage warning. For example, a peer may
refuse a post whose ID conflicts with a different message it has saved.

If the profile's file metadata
cannot be opened, snapshots show `file_error:"storage"` and `files:[]`.
Chat remains available. Repair the store and reopen the profile; in this
state an empty list does not mean that offers have been deleted.

## Local commands

Send these JSON lines to `lalia-peer`. `seq` is optional. Use the card's
`chat`, `id` and `sender` for every action. `sender` is required for
`open`, and may be omitted for actions specific to one direction. A
conflicting sender is rejected. On the sender:

```json
{"op":"file","seq":1,"action":{"op":"offer","chat":"#dev","id":"f1","path":"/home/me/case.zip"}}
{"op":"file","seq":2,"action":{"op":"approve","chat":"#dev","id":"f1"}}
```

Only `offer` reads a local path. It accepts a single regular file and
hashes it as it copies the bytes into private staging. The paired
driver accepts files in a chat listed in `file_offer_chats`.
The other device receives the display name, byte size and content digest,
never the source path. It can download the file as soon as it receives
the offer. `approve` separately authorizes recorder retention.

The last path component becomes the display name. Use at most 255 UTF-8
bytes, with at least one character other than whitespace or U+FEFF.
The names `.` and `..` are invalid. Avoid `/`, `\`, `:`, control characters
and bidi controls (U+061C, U+200E–200F, U+202A–202E and U+2066–2069).
The driver rejects these as `invalid_filename`.

`revoke` and `expire` take the same arguments as
`approve`; both end future access without erasing existing downloads.
Use `revoke` to withdraw access and `expire` when the sharing period
ends. They are explicit, terminal actions. A recipient who was offline
may first see the card in its closed state.

`file_max_bytes` gives the local byte limit. Each card has `controls`,
the allowed actions from `approve`, `revoke`, `expire`, `download`,
`cancel`, `verify`, `export` and `open`. Use those names rather than inferring
permissions from progress. The [private folder browser](library.md)
can also produce an offer after local review and confirmation.

On the recipient:

```json
{"op":"file","seq":3,"action":{"op":"download","chat":"#dev","id":"f1"}}
{"op":"file","seq":4,"action":{"op":"cancel","chat":"#dev","id":"f1"}}
{"op":"file","seq":5,"action":{"op":"export","chat":"#dev","id":"f1","path":"/home/me/Downloads/case.zip"}}
```

An ordinary download never acknowledges retention. With file recording
enabled, a matching approval also starts a transfer or promotes a verified
local copy. Cancelling an in-progress recorder save refuses further
recording for this offer, even after restart or a new sender approval.
The recipient may still request an ordinary local download.
Turning recording off refuses pending saves and revokes existing leases on
startup. This leaves verified downloads available for ordinary local use.
While access is open the sender can explicitly `approve` again after a
policy or source refusal, revocation or expiry of a lease. The recipient
checks its current policy on each new lease. Replaying the old approval
cannot renew it.

Use `download` again to retry a failed route at the verified offset, or to
retry local measurement and publication after a disk failure. After a denial,
the same authenticated sender must first advertise the exact open offer
again. That enables an explicit retry (`retryable` becomes true while
waiting); neither the offer nor reconnection retries the denied source.
The next `download` or newly accepted recording request consumes that
evidence. Revoked and expired offers stay closed.

If cached bytes disappear or fail verification, the card loses its `open`
and `export` controls and any active receipt expires. An open offer can
download again from zero. A closed one stays closed. Other offers continue
to work, including after a restart. Startup and reconnect check installed
files in the background. A card may initially show the last committed
state. `open` and `export` always verify their own reads. A new install
stays `publishing` until its installed bytes pass verification.
`checking:true` identifies a queued or running check. `last_check` is
`verified`, `unverifiable`, `lost` or null (no completed check for this
attempt since startup). Only a committed receipt confirms retention.
`verify` takes
the same arguments as `download` but checks an installed copy without
requesting a replacement. Its reply acknowledges scheduling. A transient
read error or interrupted worker returns `storage` without declaring a
copy lost; retry with `verify` for a cache or `download` for a pending
publication. A later reconnect also rechecks caches and retries deferred
publication, including unattended recorder saves. On Unix background
checks reuse a successful hash within this process only when device,
inode, length, modification and change timestamps all match. Explicit
checks and new installations read the bytes. Publishing and recording
take priority over routine background checks.

`export` requires a `cached` download. It verifies the bytes and saves
them at a new path chosen locally, refusing an occupied destination with
`destination_exists`. Never use a received name as a path. This works
offline and after revocation, since the recipient already has the bytes.

For **desktop** in-app playback, send
`{"op":"file","seq":6,"action":{"op":"open","chat":"#dev","sender":"ENDPOINT","id":"f1"}}`.
The successful reply alone includes `file_path`, an absolute path to the
verified private content-addressed file. Unix peers also supply `file_stamp`,
an opaque, nonempty string to pass unchanged to the local player with that
path. Older cores and non-Unix peers omit it. This private value is not
a digest or a substitute for verification. Its fixed representation for
native readers is colon-separated decimal device, inode, byte length,
mtime seconds, mtime nanoseconds, ctime seconds and ctime nanoseconds.
Compare with the opened descriptor. Even a permissions change may alter
ctime; on mismatch resolve again rather than ignoring the stamp.

Treat the store's own file as read-only. Open it immediately, never
send it to a peer, and resolve again after a restart. Revocation does
not remove a local copy or invalidate an open reader. Use `export` to
edit a separate copy. For watch sessions identify the media as
`blake3:` followed by the lowercase `blob.id` within the same chat;
no media identifier grants access. Path commands need filesystem access
on the same machine as the driver.

`offer`, `open`, `export` and folder confirmation share one asynchronous
disk worker. Until the final reply, snapshots include `file_pending` with
`{seq, op, chat, sender, id, filename, phase, bytes, total}`. Match the
card by `(chat, sender, id)`: either endpoint can open its copy and
both may use the same ID. Confirmation uses `op:"offer"`. `filename`
is the display name, never the export path.
`phase` starts as `copying` for offers and exports or `verifying` for
`open`. For an unreviewed offer `total` is null until the worker measures
the source length. It reports that length immediately, including zero.

`bytes` counts copied or verified bytes. Progress advances by at least
the larger of 1 MiB and `ceil(total / 100)` except for the final partial
step. Updates can coalesce. Even `bytes == total` is not success: only
the final result echoes the request's `seq` at the top level. Other chat
activity continues.

Give each request a fresh `seq`. To stop a pending export with `seq:5`:

```json
{"op":"file","seq":7,"action":{"op":"cancel_pending","seq":5}}
```

The reply to `7` acknowledges cancellation. `file_pending` then includes
`cancelling:true`. Repeated cancels for `5` also succeed until the original
result (`seq:5`, `file_error:"file_cancelled"`). Wait for that result before
starting another copy: the slot stays busy through cleanup. An unnumbered
job cannot be targeted. `cancel` on a card instead stops a network download.

Cancellation or shutdown discards even a fully prepared copy awaiting
acceptance by the chat loop. Once accepted, `phase:"finishing"` means
cancellation is too late (`stale_pending`). For an export the worker now
publishes the copy without overwriting a competing destination and syncs
its directory. Closing the session at this point cannot stop publication.
The destination can already exist before the final reply, even if the sync
fails. The slot remains busy while finishing.

### Errors and notices

`file_error` identifies a file failure. For a file refusal, `error` and
`error_kind` repeat that exact code. A different or absent `error` means
`file_error` is a standing notice, even alongside an unrelated refusal.
Unsolicited notices have `seq:null`.

| Code | Next step |
| --- | --- |
| `file_busy` | Wait for the other disk operation. |
| `file_post_failed` | Persistent warning while an outgoing card lacks `post_id`. The offer is saved; do not offer again. Storage failures retry on the next successful chat write, reconnect or reopen. A more specific `file_error` takes precedence for that response. |
| `file_cancelled` | The local operation stopped. Start a new request if needed. |
| `stale_pending` | No cancellable job matches that sequence. Check the original result. |
| `invalid_path`, `invalid_filename`, `too_large` | Choose a regular file with a safe display name under the limit, or a valid destination. |
| `file_changed` | Review the file again; its contents changed. |
| `destination_exists` | Choose an unused export path. |
| `unavailable` | The copy has not been installed or failed verification. Check local storage. |
| `unknown_offer`, `closed`, `not_trusted` | Refresh the card and its available controls. |
| `wrong_peer`, `not_sender`, `not_recipient` | Check the chat and sender on the original card. |
| `invalid_offer`, `conflicting_offer`, `invalid_recorder` | Check the audience and choose a fresh ID for a new file. |
| `file_handoff_failed` | Inspect `handoff` and the card's `handoff_errors` below. |
| `storage`, `reopen`, `invalid_stage`, `invalid_snapshot` | Check profile permissions, space and integrity; reopen before retrying. |
| `invalid_command`, `invalid_message`, `wrong_evidence`, `progress_out_of_bounds`, `attempts_exhausted` | Check client compatibility and the offer identity. |

In `peer.json` the sender may set `trust_file_recorder: true` and the
recipient `file_recorder: true`. Both default to false and are independent
of chat recording. Only an explicit `approve` requests retention.

### When a control fails

Show [handoff failures](contract.md#metadata-handoff-failures) separately
from `failure` (local transfer), `refusal` (recorder policy or source) and
`retention`. An outgoing card can have both `handoff_errors.offer`
(`reason`, `access`, including closure) and `handoff_errors.approve`
(`reason`, `lease`). An incoming card can have `handoff_errors.retention`
(`reason`, `lease`) if reporting to the sender failed.

For example, `{"approve":{"reason":"unsupported","lease":1}}` means
the renewed approval was not accepted. Show “Approval not delivered.
Check both peers support lease renewal, then reconnect.” Replay uses the
committed lease; never strip it or re-offer the file. Accepting the offer
does not clear a failed approval. A card may still say `saving`: do not
present that as a successful save. Even acceptance of the approval itself
does not prove retention. Only verified retention evidence can do that.
Reporting a cached retained copy again requires a fresh cache check.

## Driver contract

Open once per pair, on a blocking thread:

```rust
let mut files = files::Coordinator::open(
    dir, peer.clone(), &local_id, &remote_id, store.clone(),
    files::Policy { max_bytes, recorder, trust_recorder },
)?;
```

`dir` is the existing profile directory. Use the same local and remote IDs
as `Peer::new`. `store` is an `Arc<blob::BlobStore>`, shared with the blob
transport. Set both file policy flags independently from chat configuration:
`recorder` accepts approved saves here; `trust_recorder` lets us request and
count saves by the paired endpoint. In paired mode the recipient may be the
explicitly approved recorder; the sender cannot be its own recorder. The
only network download source in this adapter is the original sender.

* Immediately after `open`, call `recover_stages()` on the pair's dedicated
  store. This sweeps orphaned stages, preserves archived stages, and checks
  visible checkpoint lengths against disk. A busy or unreadable checkpoint
  fails only that download. Process the returned transfers even when offline.
  The worker remeasures a full checkpoint, including a blob already renamed
  into place just before a crash. Also schedule `check_caches()` on startup.
  Complete reconciliation before connecting or receiving frames;
  `invalid_stage` indicates outstanding or invalid reconciliation. Do not
  wait for file measurements before accepting traffic.
* Run each startup job and each `Effects.checks` job once on a bounded
  blocking pool (two concurrent checks in `lalia-peer`). Pass `job.run()`'s
  result to `checked` on the coordinator thread and process its effects.
  Reconnect, duplicate approval and `download` can share a pending read of
  the same attempt. Only a current result can complete publication or
  confirm a retained lease, including replay. A failed metadata commit
  discards the proof; retrying publication checks the bytes again.
* Call `connected()` on installation of the authenticated route and
  `disconnected()` before replacing or losing it. Send `Effects.send` in
  order as serialized `files::Message` values. Reconnection replays the
  current offers, approvals, closures and receipts. Offline sends may be
  dropped. Ignore superseded sessions. For every received frame, call
  `receive(&connection.remote_id().to_string(), message)`. The driver
  supplies identity, never the frame. Exact authenticated evidence arriving
  before approval is stored privately per recorder. It cannot establish
  retention or make a source available until the sender approves that copy.
  A transport acknowledgment is not a receipt. Approvals and retention
  reports carry the same per-share, per-recorder `lease` number. Missing
  means zero; the initial exchange omits it for older peers. An explicit
  re-approval after a lease ends increments it. Reconnection reuses the committed
  number, and stale reports cannot prove or refuse a new lease. A terminal
  report before the first approval retires only that lease number, so the
  sender can approve a fresh one. Both peers need lease support to renew.
  Unsupported fields on an operation or its file reference are refused:
  they might restrict what the recipient is allowed to do.
* On each inbound blob request, use `authorized(&authenticated_id)` to
  select the exact `blob::Blob` for the GET. Refuse anything else. The
  transport must check the paired endpoint, digest and range and verify
  the content before serving. Re-evaluate authorization for each request.
  Removing the last grant for those bytes also resets active GETs. Another
  open offer for the same bytes to that peer keeps the grant alive. A new
  grant after revocation requires a new GET; it cannot revive an old one.
  Revocation cannot recall bytes already sent.
* Process `Effects.transfers` in order. Keep one private `Staged` per `Key`.
  `Fetch { key, attempt, blob, offset }` starts a reader at that absolute
  offset. **At `offset == blob.size`, remeasure locally without a GET**,
  including for an empty file. Keep a complete stage on disk failure and
  retry with a fresh attempt. Pass only verified block boundaries to `progress(&key, attempt,
  bytes)`, and the final local whole-file measurement to `measured(&key,
  attempt, actual)`. `Stop { key, blob, attempt, discard }` invalidates the
  reader; keep staging unless `discard` is true. Only `Publish { key,
  attempt, blob }` permits installing the measured staging file. Call
  `published(&key, attempt)` after successful `Staged::publish` and schedule
  the returned cache check. Use
  `stage_failed(&key, attempt)` for loss of local staging while fetching,
  and `failed(&key, attempt, error.kind())` for reader or publish errors. Drain the
  returned effects from callbacks too. In recorder service mode, after
  a terminal failure or denial, drain pending writes and close the stage
  before reporting the result, then call `stage_closed(&key, attempt)`.
  Also call it after finishing a discard, even if removal failed. A stop
  request alone cannot release capacity. Never expose callbacks as JSONL.
* Attach `view()` as the snapshot's `files` array. Forward `Effects.seq`
  and `Effects.error` on the command response. Errors serialize as stable
  codes such as `invalid_filename`, `too_large`, `conflicting_offer`,
  `wrong_peer`, `not_trusted`, `wrong_evidence`, `storage` and `reopen`.
  A `reopen` error means a metadata rename could not be confirmed; reopen
  the coordinator before resuming. A failed metadata commit releases no
  transfer or receipt. If a terminal worker result could not be saved,
  `download` retries that result after storage recovers.

Rows include `chat`, `id`, `sender`, `recipient`, `filename`, `blob`
(`id` in lowercase hex and `size`), `access`, `download`, `bytes`,
`waiting_for`, `retryable`, `source_status`, `sender_online`, `recorder`,
`recorder_online`, `retention`, `saved_bytes`, `refusal`, `failure`,
`outgoing` and `can_approve`. The snapshot's `file_peer` is the remote endpoint.

* `access`: `open`, `revoked` or `expired`.
* On incoming rows, `download`: `offered`, `waiting`, `fetching`, `verifying`,
  `publishing`, `cached`, `failed` or `closed`. `failure` is `integrity`,
  `disk` or null. `source_status` is `allowed`, `failed` or `denied`;
  `waiting_for` is `reachability`, `retention`, `source_failed`, `source_denied`
  or null. `retryable` indicates when `download` can retry a failure.
* `retention`: `unrequested`, `saving`, `retained`, `refused`, `revoked`
  or `expired`. `saved_bytes` counts reported progress during `saving`;
  only `retained` proves verified installation and a committed lease.
  `refusal` is `policy`, `cancelled`, `source_denied` or null.

Pair-specific `files-*.in` and `files-*.out` snapshots carry checksummed
core state. Keep both with the private blob store. Reopening validates
the configured pair, policy and shares before checking cached bytes
asynchronously. Existing PascalCase
books are accepted. Unknown record fields survive rewriting; invalid phases
and impossible states fail closed. Each share keeps its ordered recorder
list; changes to the core's recorder defaults affect future offers. Removed
chats and shares incompatible with local file policy are archived. They
cannot be viewed, served or replayed while inaccessible, and reappear
when reopened under a compatible policy. A live route change keeps the
verified prefix. A restart invalidates old attempts and reconciles staging
before issuing a fresh attempt.
