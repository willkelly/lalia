# One-way Discord mirror

## The new bridge, step 2

`doc/design/bridge.md` describes the bridge for the new core, and
`doc/design/bridge-channels.md` which channels it shows, and to whom. This step
shows a server live in a throw-away network on this computer, for the owner
alone. `tool/discord-trial.sh` starts it. For the real network there is
`tool/discord-bridge.sh`, and IMPORT.md goes through it step by step. `places.py` knows the channels and
threads. `mirror.py` empties the spool of `gateway.py` into `lalia-bridge`,
which holds the keys and the stores. A message leaves the spool only after
Lalia has saved it. `test_mirror.py` checks all of it against a made-up
Discord; it needs `LALIA_BRIDGE` with the path of the program, and no token.
`test_names.py` checks the names of channels against a made-up service.

A channel appears with the first message that is written after the bot could
read there. **A private channel that the bot can read is open to everybody in
the network.** The terminal names each one when the bridge first reads it.
Threads stand in their channel, as replies, and so do private threads that the
bot was invited to. A trial of an earlier version cannot go on: the script says
so and names `forget`.

Old messages come from Discord with the word `history`, or with `saved FILE`
from a file in which they were saved earlier (`saved.py`, only read). A trial
that begins with `saved FILE` needs no bot and never asks Discord.

With `files FOLDER` the bridge gives the files in place. A trial without
Discord only reads them. With Discord it also saves new attachments and
fills gaps in the dated lists (`live_files.py`, `attachments.py`). Finished
files and lists stay unchanged. `bridge-import.md` has the rules. `lines`
names each file that was not taken, with the reason.

`lalia-bridge` also holds the founder's key and signs the channels. That is
only for throw-away networks: whoever holds it can remove people.

The app and the program must come from versions of the core that understand
each other. If they do not, the app stays "Offline" and shows no message. A
message shows who wrote it on Discord, and a reply names its original.

**The bridge only reads Discord.** `request` in `rights.py` is its one way
to Discord's commands. Attachments use a separate GET without credentials
to `cdn.discordapp.com`. On the live connection it says who it is and that
it is still there. Tests in `test_gateway.py` refuse everything else.

| Right of the bot on Discord | |
|---|---|
| Message Content Intent (a switch of the bot itself) | give: else every text comes empty |
| View Channel | give: only channels with it come to Lalia |
| Read Message History | give: else old messages are missing, and those from while the bridge was off |
| Manage Threads | only for private threads to which nobody invited the bot. Discord has no smaller right for that; this one also allows changing threads, which the bridge cannot do |
| Send Messages, Manage Webhooks, Manage Channels, Manage Messages, Administrator, all others | leave off |

**May the bot read texts?** `python3 bridge/rights.py` asks for the bot's token
without showing it, sends one question to Discord, and prints two bits and yes
or no. It prints and saves no name and no token.

**What can the bot read?** `python3 -B bridge/count.py` asks for the server's ID
and the token, and counts: channels, threads, messages, how fast Discord
answers. At most 1,000 messages of each, or all with the word `all`. It saves
nothing. Ctrl+C prints what is there so far. The last block has only numbers.
"Only a line in Lalia" are messages that the bridge cannot read; those that are
too large for Lalia come on top.
A channel that Discord does not even name to the bot cannot be counted.

**Lines in place of messages.** When all old messages are there, the terminal
says how many are only a line that says that Lalia cannot show them, by the
number that Discord has for the kind of message. Such a line is signed, and can
never get its reply link back. So if there are more than 20 and more than one in
1000, the bridge stops before it writes more of them. The word `lines` prints
where up to three of each kind are on Discord. After that the next start goes on,
until there are twice as many.

**A lost bridge.** If the folder `bridge` still has the key but not its database,
the bridge reads and writes nothing until another device gave its own messages
back. If a second copy runs, the one that hears of the other stops. Never copy
the folder back from a backup: `doc/design/bridge-import.md` says why.

The profiles, the spool and the token are in one folder,
`~/.local/share/discord-trial-lalia`, which only the owner may read. The
terminal shows counts, fixed sentences and the names of channels, and `reason`,
the only log, fixed sentences. Neither holds a message, a person's name or an
ID. The script stops, with one sentence, if the token is wrong, or if Message
Content Intent is off for the bot, also when that happens later: Discord would
send every text empty. Nothing is lost by that; the next start goes on. A channel that the bot may not read is left out, and
tried again when its rights change. If a channel had messages but Discord shows
none of them, it says that Read Message
History is probably missing, and goes on. The word `token` after the command
asks for another token. The word `forget` deletes the folder after a question,
and no other: `test_trial_script.py` checks that.

Limits, faults and lost connections of Discord only make the bridge wait. What
one can read of a message becomes its text: the texts of bots, stickers, polls,
forwarded messages, and what the server itself reports. A message that cannot
be read gets one line in its place, and the next one follows. If it could be
read before, Lalia keeps the older text.

### Trying a new bridge on an older one's folder

The restart test makes a private trial with three made-up messages, no token
and five files in a dated list. It stops the first program with Ctrl+C in the
middle of a read. The next one starts with the files away, then with them
back. The test checks the notes, the messages and files in Lalia, progress
from 70 % and a last start that must write nothing.

The ordinary suite uses the current program throughout. For an upgrade, run
from the newer tree with both trees and both built programs available:

```
LALIA_OLD_TREE=/path/to/older/tree \
LALIA_OLD_BRIDGE=/path/to/older/lalia-bridge \
LALIA_BRIDGE=/path/to/newer/lalia-bridge \
python3 -B -m unittest -v \
  bridge.test_mirror.Mirror.test_a_new_bridge_continues_a_folder_stopped_among_the_files \
  bridge.test_mirror.Mirror.test_39_given_files_survive_the_upgrade_to_42
```

For the owner's version, both `LALIA_OLD_TREE` and `LALIA_OLD_BRIDGE` must
be from `de91e6c25`. The second test lets the old program give 39 files and
refuse a short one. It checks that the current program on the same synthetic
spool reads and gives only the three outstanding files, including the one
previously refused. Its API and file host are both made up. The second
restart must leave the store mark alone.

The test prints the SHA-256 of each `mirror.py` and program in order. It
accepts no existing import folder. As for the other file tests, keep the
tree outside system temporary folders: Lalia refuses to give files from them.

For the cost of opening 5,000 dated lists, set `TMPDIR` to an empty scratch
directory on local disk. This times `SavedFiles.read()` once after creating
5,000 synthetic single-file lists. The filesystem cache can be warm.

```
LALIA_TIME_LISTS=1 LALIA_BRIDGE=/path/to/lalia-bridge \
python3 -B -m unittest -v bridge.test_mirror.Mirror.test_read_5000_dated_lists
```

Everything below belongs to the old network layer, except `gateway.py`,
`channels.py` and `spool.py`, which the new one uses too.

## The old bridge

Each collector has a dedicated Ed25519 signing key. It needs neither a
member account nor a General decryption key. Keep the scope, pages, grants,
outbox and driver snapshots private. Never put message bodies, Discord IDs
or credentials in command arguments or diagnostics.

**Keep the private signing key only on the collector host.** Never put
it on a personal device or in a profile that can be copied to one. The
signer refuses to create or read keys inside recognized chat profiles.
Give the founder only the public key.

`lalia-discord KEYFILE init` creates the key; `public` reads its public
half. Review the guild and channel list with the founder and use
`network authorize-discord EXPECTED_TIP` (see `doc/contract.md`) once per
collector. A narrower grant does not invalidate a wider grant. For live
imports, a founder root change requires new grants and reprojection of
the old signed pages.
If a key is compromised, stop that collector and pipe its reviewed public
key to `network revoke-discord EXPECTED_TIP` on the founder device.
Revocation is permanent and stops display even of historical imports
from that key. Readers without level-2 founder controls switch to receive-only
until updated. Reimport affected rows from an independently trusted source. The
public control identifies the signing key, not its guild or channels.

`lalia-discord KEYFILE sign-detached` takes one private JSON line `{genesis,rows}`
at a time. Use the granted network genesis in hex and 1–64 normalized
spool rows from a single channel in ascending numeric message ID order.
Split batches on a `limit` error;
an `invalid` input needs review. Never acknowledge a failed batch.

For the [detached storage trial](../doc/storage-sqlite.md#state-transitions),
the signer returns
`{manifest,parts}`. The manifest and live parts are hex. Every signed
slot has one matching array entry; only explicit deletes use `null`.
Each new live observation uses independent OS randomness. A `random`
error means the OS randomness source failed. Keep the request pending;
retry signing when randomness is available. After success retry delivery
with the exact signed result. Spool parts separately as removable custody,
never in permanent logs or backups. Erase them on confirmed delivery or
as soon as the collector observes deletion, whichever comes first.

| Detached outbox | Action |
| --- | --- |
| Sign | Select unclaimed pending revisions. After signing recheck their original sequence tokens under the SQLite write lock. Store one manifest and separate ordered parts before any send. |
| Prepare | For a run of pages send the manifests first with all slots omitted (`prepare ` prefix). A matching `prepared` reply never clears a token. Share one background verification across the run. |
| Submit | Send each exact saved JSON line, serially. `held` with its SHA-256 records local custody only. Keep the signed bytes and tokens across restart; continue submitting new pages, even without a second device. |
| Confirm | Once local work drains, resubmit one held page with `confirm N ` before its saved JSON, where N counts all locally held pages. Only `stored` with the SHA-256 of the exact request line (including any prefix, excluding newline) releases custody. |
| New work | Send `interrupt` during confirmation. Drain the outstanding `interrupted` or racing `stored` receipt before sending new pages. The interrupt has no separate reply. No collector holds the writer lock while waiting for a peer. |
| Edit or delete | A new edit has a new token. A delete also clears every staged part for that source key immediately. Resume the redacted page with a null slot after its tombstone is held locally; confirm the tombstone before confirming the redacted page. Keep unrelated siblings. |
| Refusal | Split only for a signer limit or an exact `split` reply before admission. A matching `future_title` may quarantine only a standalone title. Disconnect, crash or ambiguous replies retain the claim. |

On a linked network `authorize-discord` records a commitment in the
founder's directory. Sync this change before importing. Only appointments
witnessed before an exposing device cut or made by a fresh root after a
reset observing the cut apply. An exposed root cannot appoint a collector
or widen an existing grant, even for deletes.

**Upgrading the trial:** register in a fresh folder for `bridgeGrants`
and `bridgeManifests`. On linked networks rerun `authorize-discord` for
each reviewed collector and sync the resulting directory. An old detached
grant alone is insufficient.

An authorized grant permanently authorizes explicit deletes for its exact
network, collector, guild and channels. Founder rotation and collector
revocation do not change this, regardless of arrival order. Live imports
require current authority. Revocation alone never deletes messages.

**Accepted risk:** a leaked collector key, even after revocation, can
suppress messages in its granted channels, including other collectors'
imports. Re-import cannot restore a suppressed message ID
in that source. The original remains on Discord. Removing one collector's
copies without a source delete allows re-import.
On a linked network an attacker's appointment already in the signed past
of the cut retains that same permanent deletion authority. Neither a code
reset nor revocation can undo it. On an unlinked network there is no
appointment fence: a leaked retired founder key can authorize a new
collector to delete in any scope.

Resending a delete is safe. If a missing General predecessor leaves a
message pending, send the signed delete again through a writer with a
complete history. A new complete carrier can settle the same message;
retrying the incomplete carrier alone does not supply the missing proof.

One designated active General writer submits both streams, serially,
as JSON lines to its local driver:
`{"op":"discord","seq":1,"chat":"#general","authorization":"…","manifest":"…","parts":["…",null]}`.
Check the matching `seq`, null `error`, writable state and explicit
`discord_preparing: false` before returning `held` for `discord_pending:
true` or `stored` for `discord_pending: false`. During confirmation the
writer waits for a pushed update and rechecks the
signed page. A General carrier acknowledgment alone cannot release a
spool entry. A matching proof from another authorized device confirms
current custody, not permanent archival storage. Even on a single-device
network, retain the export until a second authorized device confirms it.
The importer must show “Waiting for another device to hold a copy
(N pages)” using the number of outstanding claims. Continue processing
new observations and deletions while waiting. A source deletion always
redacts the staged bytes immediately.

The writer checks both
signatures and verifies each part. An exact retry reuses the same carrier.
Overlapping observations from independent collectors keep their own
parts. Split and sign smaller batches if the packed carrier exceeds
20 KiB (`error_kind:"discord_split"`). The local
runtime directory lock refuses a second writer even with another profile.
Do not run a writer on a second machine: disconnected writers cannot
guarantee one durable copy.

The `discordMirror` required extension holds a packed history frame
(raw or zstd level 3) containing a two-byte big-endian grant length,
the detached grant, then the signed body-free `discordManifest`. Ordinary General encryption,
replay and removal checks apply. Readers independently verify the grant,
network, source scope and bridge signature. A member signature alone
cannot create an import.

The default snapshot includes up to 100 Discord messages interleaved with native
General rows. The desktop requests [separate channel windows](../doc/contract.md#discord-windows)
instead. `discord:<guild>:<channel>:<message>` IDs and `origin.source = "discord"`
distinguish them from members. The latest edit wins; a deletion replaces
the text and clears attachment metadata even if an older page arrives
later. Verified suppression removes all saved revisions including their
attachment metadata. An unavailable part displays as a gap, never as a
deletion. Attachment metadata contains no download URLs.

`discord_history` contains nullable `older` and `newer` cursors. Pass the
matching opaque cursor in `{"op":"discord-history","chat":"#general",
"direction":"older","cursor":"…","seq":2}` or use `newer`. Use `latest`
without a cursor to resume following imports. This changes only the local
window. A stale cursor never moves it.

### Channel names

Collectors default to message-only operation. After upgrading signers, writer
and readers, `--channel-titles` (Ansible boolean `discord_channel_titles: true`)
also publishes verified channel names to the General audience. This includes
empty channels. A rename event requests current metadata for a configured
source; neither a message nor an event supplies the authoritative title.
The signer accepts one `{guild_id,channel_id,observed_ms,channel_name}` row
alone as a `discordChannel` observation. It has no message ID and goes through
the same grant, encryption, revocation and storage receipt checks as a page.
The latest observation wins, breaking timestamp ties by the greater UTF-8
name. Channel identity never depends on this label. Keep writer and collector
clocks synchronized: the writer refuses new observations more than five
minutes ahead of its clock. Already stored pages can still be acknowledged
after a clock correction. Replay never consults the reader's clock.
On `error_kind:"discord_future_title"`, the collector quarantines only the
refused title revision. It neither counts as stored nor sets a lower bound
on the next observation's timestamp. Correct the clocks and restart the
collector to refresh unchanged names immediately; a rename or Gateway
reconnect also refreshes them. Future observations and unsupported names
generate a warning without including the name or source ID. Message sync
continues.

`outbound.py` is an offline payload policy only. Neither the collector nor
the writer sends to Discord. The policy accepts only new native public text
on an enabled matching source, with a public sender name and no mentions or
embeds. A webhook would be the Discord author. An exporter must persist an
attempt before sending, reconcile uncertain results, and suppress its echoes
on every collector before enabling writes.

### Outbound delivery (Wave 2)

| Event | Sender and collector behavior |
| --- | --- |
| Channel enabled | Discover incoming webhooks for that channel. Reuse only a `Lalia` webhook whose `application_id` matches our bot application, or create one. Never edit a user's or another application's webhook. |
| Before sending | Persist the mapping and attempt. Store webhook tokens only in the sender's private SQLCipher state. Re-fetch a lost token using the bot. Keep tokens and webhook URLs out of logs, public history and spool exports. |
| Author label | Use `<nick>` (IRC style), reserving two of 80 UTF-16 units for the brackets. For a reserved name or explicit username rejection, use `<lalia>` and prefix the body with the full `<nick> `. Never retry an ambiguous delivery as a name rejection. Keep mentions and embeds disabled and refuse an oversized result without truncating text. |
| Gateway or history echo | Bind the application ID from the authenticated Gateway READY before ingesting this session. Discard any message with a webhook ID and that application ID, including retired webhooks, on live, forward, backward and reconciliation reads. Count its ID for pagination. Neither the author's display name, an application alone nor another app's webhook is an echo. The home sender also retains its retired IDs for reconciliation. |
| Edit with incomplete origin | Fetch the exact message via REST before accepting the edit. Only a confirmed Unknown Message or a Gateway delete supplies a tombstone. An intervening newer live event wins. |
| Webhook deleted | Rediscover or recreate it automatically. Refresh echo suppression before resuming queued sends. Reconcile an uncertain send before retrying. |
| Permission revoked | Show `Not sent to Discord: bot lacks Manage Webhooks in #channel` for the affected channel. |

## Running the pilot

Use Python 3.11 or later and the pinned `requirements.txt` on collectors.
The bot needs guild message events, the privileged **Message Content**
intent, View Channel and Read Message History in every configured channel.
Supply separate systemd credentials `token` (raw bot token, optional final
newline) and `config` (private JSON with `guild`, `genesis`, and `baselines`
mapping channel IDs to exclusive positive starting message IDs, all strings).
Both collectors cover the same channels. The exclusive baselines apply
to live events and REST history. On each fresh Gateway session, each
collector revisits all previously collected live messages above its
baselines, including those ahead of its REST cursors. It interleaves
bounded batches with forward catch-up across channels. Missing messages
require individual Unknown Message confirmation before deletion. Recovery
shares Discord rate limits with live collection. Each channel checkpoints
completed batches separately from its forward cursor. A fresh session
resumes an interrupted sweep, finishes the older tail and wraps to the
head. Live updates take precedence over stale REST responses. Changing
only the author's display name does not republish past messages.
Attachment metadata is collected without fetching attachment bytes.

### Full history on one collector

Use `collector.py --full-history` only on the collector that keeps the full history.
It can be combined with `--channel-titles`. The configured channel IDs
remain the exact allowlist; their starting IDs no longer exclude any
messages. Leave the forward-only collectors on their existing command.

| Event | Full-history transition |
| --- | --- |
| First verified channel GET | Read the newest page. Commit its rows, forward high-water mark and oldest ID together in the private spool. An empty channel starts again at the newest page on the next fresh session. |
| Older history pending | Request one `before=<oldest>` page per channel turn alongside forward catch-up and reconciliation. Commit its rows and smaller oldest ID together. Only an empty older page finishes the walk. A short page is not proof of completion. |
| Live event races a page | Stop before a queued live event. Never overwrite a later committed revision or tombstone. Accept live edits and deletes at every ID, including history not yet visited. |
| Both live and historical rows await signing | Alternate foreground and backfill pages. A new live revision or deletion moves a row to the foreground. Within each queue take the oldest arrivals for one channel, then sort that batch by message ID for signing. Held claims stay out of both queues. |
| Restart or fresh session | Resume from both committed boundaries. Reconcile known live rows down to the first ID, including edits and individually confirmed deletions during downtime. Never infer deletes from a missing history page. |
| Export waiting for another device | Keep ingesting older pages, live traffic and deletes. A local receipt alone does not release the export. |

`collector.py` runs the Gateway and REST client, a transactional spool and
a local Unix socket in its private runtime directory. `collector.py connect`
forwards this socket over stdio. Neither command needs a listening TCP port.
The outbox sends compact newline-terminated `{manifest,parts}` JSON.
Prepare up to 128 pages at a time with the `prepare ` prefix and null
slots. The reply is `prepared`, `stored`, `split` or `future_title`
(standalone titles only), a space, and lowercase SHA-256 of the exact
line including any prefix and excluding its newline.
SSH provides transport authentication. An interrupted
exchange or wrong digest retains pending rows. Acknowledgments compact only
the exact revisions offered, preserving edits received during delivery.

On the trusted local machine run `python3 -E -s -B bridge/writer.py serve CONFIG`.
Use the `lalia-peer` from an optimized desktop build. Startup verifies the
saved history before signalling readiness to the service manager.
Use a private mode-0600 JSON file with absolute `peer` and `profile` paths
and an `authorizations` object mapping each local collector label to its
own detached grant in hex. The writer opens the profile exclusively. For
each label run `python3 -E -s -B bridge/writer.py pull LABEL lalia-outbox@HOST IDENTITY_FILE`
under separate service supervision. Use the same local user and private
`XDG_RUNTIME_DIR`. Preverify both SSH host keys. Use a separate private
identity per forced-command login, as in the [home units](../deploy/discord/home/).
Pulls can fail independently.
The collectors receive no General snapshots, founder keys or member keys.

For synthetic checks, use a separate Linux test environment (CPython
3.11–3.15, x86_64 or aarch64). Install `python3 -m pip install
--require-hashes --only-binary=:all: -r bridge/requirements-test.txt`.
This adds Hegel for generated Gateway and SQLite outbox histories.
Collectors install only `bridge/requirements.txt`.

Set `LALIA_PEER` and `LALIA_DISCORD` to absolute
paths to the built binaries and run `tool/linux-loopback python3 -B -m
unittest discover -s bridge` from the repository root. The two-signer
check uses a disposable network, lost acknowledgment, restart, overlapping
pages, invalid grant and deletion. No Discord credentials are needed.
