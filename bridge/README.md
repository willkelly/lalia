# One-way Discord mirror

Each collector has a dedicated Ed25519 signing key. It needs neither a
member account nor a General decryption key. Keep the scope, pages, grants,
outbox and driver snapshots private. Never put message bodies, Discord IDs
or credentials in command arguments or diagnostics.

`lalia-discord KEYFILE init` creates the key; `public` reads its public
half. Review the guild and channel list with the founder and use
`network authorize-discord EXPECTED_TIP` (see `doc/contract.md`) once per
collector. A narrower grant does not invalidate a wider grant. A founder
root change requires new grants and reprojection of the old signed pages.
If a key is compromised, stop that collector and pipe its reviewed public
key to `network revoke-discord EXPECTED_TIP` on the founder device.
Revocation is permanent and invalidates even historical pages from that
key. Readers without level-2 founder controls switch to receive-only
until updated. Reimport affected rows from an independently trusted source. The
public control identifies the signing key, not its guild or channels.

`lalia-discord KEYFILE sign` takes one private JSON line `{genesis,rows}`
at a time. Use the granted network genesis in hex and 1–64 normalized
spool rows from a single channel in ascending numeric message ID order.
On success it returns `{signed}` in hex. Split batches on a `limit` error;
an `invalid` input needs review. Never acknowledge a failed batch.

One designated active General writer submits both streams, serially,
as JSON lines to its local driver:
`{"op":"discord","seq":1,"chat":"#general","authorization":"…","signed":"…"}`.
Check the matching `seq`, null `error`, writable state and explicit
`discord_pending: false` before returning a storage receipt. While any
visible local Discord carrier lacks a General peer acknowledgment,
the writer waits for a pushed update and rechecks the signed page before
acknowledging it. Offline collectors retain pending rows on disk. A peer
receipt does not promise permanent archival storage. Before appending,
the writer checks both signatures and compares each revision with its
verified local projection. Already covered pages succeed without an
append. Split and sign smaller batches on partial overlap or if the
packed carrier exceeds 20 KiB (`error_kind:"discord_split"`). The local
runtime directory lock refuses a second writer even with another profile.
Do not run a writer on a second machine: disconnected writers cannot
guarantee one durable copy.

The `discordMirror` required extension holds a packed history frame
(raw or zstd level 3) containing a two-byte big-endian grant length,
the detached grant, then the signed page. Ordinary General encryption,
replay and removal checks apply. Readers independently verify the grant,
network, source scope and bridge signature. A member signature alone
cannot create an import.

The default snapshot includes up to 100 Discord messages interleaved with native
General rows. The desktop requests [separate channel windows](../doc/contract.md#discord-windows)
instead. `discord:<guild>:<channel>:<message>` IDs and `origin.source = "discord"`
distinguish them from members. The latest edit wins; a deletion replaces
the text and clears attachment metadata even if an older page arrives
later. This is a display change; old signed evidence remains sealed.
Attachment metadata contains no download URLs. **Pilot only:** erasure of
the earlier content before giving new members history is a prerequisite
for importing the full archive.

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

`collector.py` runs the Gateway and REST client, a transactional spool and
a local Unix socket in its private runtime directory. `collector.py connect`
forwards this socket over stdio. Neither command needs a listening TCP port.
The outbox sends only newline-terminated signed hex pages; the reply is
`stored`, `split` or `future_title` (standalone titles only), a space,
and lowercase SHA-256 of the exact hex line excluding its newline.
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
