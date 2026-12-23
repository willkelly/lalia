# Private file review and live network folders

The folder browser is private to this session. Choosing a folder reads
directory metadata only. No command here lists a title for other people,
grants playback, archives a folder or approves retention. Closing the
browser forgets the list; it does not change previously confirmed shares.
For a whole folder, use [live network folders](#live-network-folders).

## Local commands

Only `choose` takes an absolute path. Wait for `library.busy` to return
to `null` after choosing, entering, going up, refreshing, paging or
requesting a review. The initial receipt accepts the work; check the
completion for errors before using the result.

```json
{"op":"library","seq":1,"action":{"op":"choose","path":"/home/me/Media"}}
{"op":"library","seq":2,"action":{"op":"enter","name":"Films","revision":1}}
{"op":"library","seq":3,"action":{"op":"page","offset":0,"limit":25,"sort":"size","revision":2}}
{"op":"library","seq":4,"action":{"op":"review","name":"Alpine Light.mkv","chat":"#dev","revision":2}}
```

Use the actual `library.page.revision` from each completed scan. This
session-local number identifies a folder snapshot. Successful `choose`,
`enter`, `up` and `refresh` produce a new revision. `page` preserves it,
including across sorts. Send it with `page`, `enter`, `up` and `review`
to reject commands from an earlier snapshot. Omitting it targets the
current snapshot.

`enter` accepts only the exact name of one visible `kind:"folder"` row.
`{"op":"up"}` returns to the parent, stopping at the chosen root. Both
start at offset zero with the current sort and limit. `page.breadcrumbs`
is an array of names below the root, empty at the root. No command follows
symlinks or recursively lists descendants. Only the local UI sees the
breadcrumbs; a confirmed offer uses just the file's base name.

### Pages and changes

The first page starts at zero with 50 rows. Page requests keep the current
limit (1–200) and sort unless supplied. Sort the whole list by `name`
(default, case-sensitive), `size` (largest first), `modified` (newest
first) or `kind` (alphabetical); ties break by name. Each entry has a base
`name`, byte `size`, `modified` in Unix seconds and a `kind` (`folder`,
`video`, `audio`, `audiobook`, `ebook`, `image` or `other`). Folders
have size zero; file kinds are extension hints.

`page.total` counts eligible files and folders. `page.skipped` counts
other entries, excluding `.` and `..`: symlinks, special files, sizes
outside the exact JSON integer range and unsafe names. Names must be
nonblank UTF-8 of at most 255 bytes without slashes, backslashes, colons,
control characters or bidi controls. The scan budget is 131,072 directory
records, including skipped names and any `.` and `..` records. Exceeding
it fails the scan rather than presenting a truncated list as complete.

`offset` is a zero-based position in the sorted snapshot, not a cursor.
On success `page.offset` is exactly the requested offset and `page.entries`
has up to `limit` rows. `offset == total` succeeds with an empty page;
`offset > total` fails with `invalid_page`. A rejected or failed page
request never advances the offset.

Every page request runs on a worker, including cache hits. It checks the
directory identity and timestamps, counts and an order-independent
fingerprint of eligible names and metadata. This also checks for in-place
file changes that don't touch the directory timestamp. The browser caches
up to 4,096 sorted rows. Each pass keeps at most twice that many candidates.
A distant jump can take multiple passes, advancing one window at a time.

`page.stale:false` means no change has been detected. The browser does
not watch the directory between requests. On a detected change or an
inaccessible file during review, the last page stays visible with
`page.stale:true`. Paging, entering a child and review are then blocked.

Use `refresh` to rescan at offset zero, `up` to scan the parent or
`choose` to select a new root. `up` checks the supplied revision even
when stale. It uses the saved breadcrumb and opens the parent afresh
from the root, so it works even if the child has been deleted. A failed
or cancelled `up` or `refresh` leaves the stale page in place.

### Review

`review` selects one visible regular file. In a paired chat the recipient
is the configured endpoint. In an installed network the chat and recipient
must both be the original public channel ID (`#general` or a signed
`#native-…` creation listed in `file_offer_chats`). The audience includes
**all current and future network members**, even if nobody else is online at review
time. Do not infer a single recipient from a connection or display name.
Show `library.review.filename`,
`blob.size`, `blob.id` (full lowercase BLAKE3), `chat`, `recipient` and
`retention: "separate_approval"` together. The offer lets each recipient
download and keep a copy. [Recorder approval](files.md) is
separate. Never infer consent from opening a review.

The `review` receipt starts `busy: "measuring"`. Only a matching result
on a subsequent idle push unlocks confirmation. If the push overtakes
the receipt, the two revisions must be adjacent, the same page must
remain visible and the push must be free of errors. With missing or
conflicting evidence, cancel the review and select the file again.
If another command's newer view already shows the worker idle, stop
waiting for it. That view can restore navigation, but cannot prove a
measurement. Explain why any remaining review must be cancelled.

On an explicit confirmation, echo the opaque `library.review.id`:

```json
{"op":"library","seq":5,"action":{"op":"confirm","id":"<review id>"}}
```

If `confirm` returns `file_busy`, the review remains valid. Retry with
the same review ID and a fresh sequence after the other file job finishes.
Once accepted, confirmation starts a [pending offer](files.md); use
`file` → `cancel_pending` with the confirmation sequence to stop it.

`cancel` clears the review and cancels pending browser work, keeping the last
completed page. `close` also drops the folder. Starting any scan (including
a page request) or a new review invalidates the old confirmation.

### Recovery

| Error | Next step |
| --- | --- |
| `stale_page` | The supplied revision is old. Read the current page and reselect; this error alone does not mark it stale. |
| `folder_changed`, `file_changed` | Refresh and reselect or go up. Do not continue paging from the old offset. |
| `invalid_page` | Correct the offset or limit using the current total. |
| `unknown_entry` | Select a visible folder for `enter` or a visible file for `review`. |
| `at_root` | Choose another root to browse outside this folder. |
| `no_folder`, `invalid_path` | If the current folder disappeared, try `up`. Otherwise choose an accessible absolute directory without symlink components or `..`. |
| `folder_too_large` | Choose a smaller folder. |
| `unavailable` | Access denied on `enter` leaves the parent usable. Select another entry or check permissions. If the page is stale, refresh or go up. |
| `unsupported` | Use a platform with the Unix descriptor-based reader. |
| `busy` | Wait for the current browser job or cancel it. |
| `file_busy` | Wait for the copy job, then retry the same confirmation if the review is current. |
| `stale_review` | Request a fresh review before confirming again. |
| `too_large` | Choose a file within `library.max_bytes`. |
| `invalid_chat` | Choose an allowed conversation. |
| `invalid_command` | Correct the local command fields. |

## Driver integration

The paired and network drivers share one browser implementation. Route
**local stdin only** through `Library::dispatch`. Attach `view()` as
`snapshot["library"]` only for the local UI. Keep paths, page data, review
and worker completions out of peer frames and history. Network commands
require a `seq`; when General loses publication authority, drop the folder,
pending measurements and review and omit `library`.

* Acknowledge scans immediately with `busy` set to `scanning` or `measuring`.
  The browser runs one blocking worker, keeping only the latest queued
  job. `Library::next()` starts any successor even if the old worker
  failed and discards superseded results. A failed current worker clears
  `busy` and reports `unavailable`. Emit the updated snapshot and any
  error without a second `seq`.
* Only a confirmed `Offer` can start a [file offer](files.md).
  Recheck the configured `recipient`, `chat`, policy and immutable `id`.
  Reopen `offer.path` with `library::open_file`, and verify the imported
  stream against `offer.expected` (digest **and** byte count) during
  the worker job before publishing. In General, hash the same plaintext
  chunks that are encrypted; the file card identifies the ciphertext.
  The review's plaintext digest stays local. A mismatch requires a
  fresh review. Never fall back to an unchecked path offer or substitute
  the currently focused chat.

## Live network folders

### Opening the directory from public channels

Open **Shared folders** from General or any channel members create.
Everyone in the network shares the same directory. Opening it from
`#studio` does not limit access to people using `#studio`. The directory
is unavailable in Safe mode, direct messages and imports.

| State and input | Driver | Window |
| --- | --- | --- |
| Eligible public channel → open | Advertise `folders.public_channels:true` only with live folders enabled. Reuse `file_offer_chats` and the same creation checks on `folder` commands. | Offer the directory from the header, attachments and files. Require the explicit flag for native channels. Preserve the draft. |
| Choose → pending first approval | Keep the exact `chat` of `choose` as `folders.review_chat` for the private scan and its review. No listing leaves the device. | Keep the chooser on its original channel. Closing it never approves. Reopening the same review from another public channel still uses its original ID and chat. |
| Review → confirm | Require the original chat, review ID, unchanged root and current grants. Discard an unapproved scan or review if the creation or authority disappears, even if it returns. | Recheck the original channel and the displayed review before confirming. A namesake cannot replace the original. Show the network audience and a separate automatic publishing choice. |
| Published → manage | Forget the launch channel. Use the same signed approval, listing, revision, helpers and follow preferences across the network. No new wire fields or posts. | Browse, download and stop sharing from any eligible channel. Hiding a channel or losing its creation does not stop an approved network share. |

Folder files have no channel post. Keep their existing `#general` driver
keys and exact sender, revision and file checks; never treat them as
ordinary attachments. A change to an approved root follows the existing
network-wide review rules below.

### Sharing and following

Each certified device can share one folder at a time. When you confirm,
current and future network members can see the approved folder name,
relative file paths, sizes and BLAKE3 content digests while they have
a full connection to this device. The connected count is other accounts
with a compatible subscription, not the size of the audience. A link
through an Iroh relay counts. Another member can supply a verified copy
while both devices have your live listing. They cannot forward the listing
or authorize downloads after you disconnect. Without a link, for example with contacts
only and no exchanged contact, there is no discovery through other
members. Copies people have already saved are theirs to keep.

New networks include both `generalFiles` and `generalFolders`. The
founder can enable them separately with `network enable-files` and
`network enable-folders`. Safe mode, a sharing pause and loss of General
access block sharing. There is no conversation post, offline inventory,
replay log or stop marker. Only the owner saves the last approval, in
`network.folder` in the private profile. This includes the absolute path
and object keys. It binds that path to the signed tree, network and device
on the separate `folders/approval` topic at sequence zero.

**Review on Linux.** A recursive scan reads regular files without following
symlinks. It skips dotfiles and hidden subtrees, special files and unsafe
names, counting a skipped directory once. No empty subdirectories are
listed. Limits: 4,096 files, 32 subdirectory levels, 255 UTF-8
bytes per name, 1 MiB of relative paths including visited directories and
131,072 inspected entries. Incomplete scans, including watch setup
failures, cannot be approved. Linux counts watches across applications
for your user. If you run out, close other watchers and rescan or
choose a smaller folder. First the scan counts eligible files and
their sizes, showing the folder being visited. Then it shows the current
file, completed file count, byte progress within the total and an estimate
of time left based on newly processed bytes. The device builds a private
manifest entry and verification index for each measured file without
importing the library into its blob store. If the tree changes mid-scan,
the new traversal can reuse completed measurements whose full file stamps
still match. A partial manifest is never offered or saved as an approval.

The scan records files and directories together in component order
(`a/b` before `a!`), then sorts the inline manifest in its original flat
wire order. It sorts roughly 1 MiB of paths and stamps at a time. Larger
scans merge up to eight runs at once using unnamed files on the profile
drive. Each 16 KiB block is authenticated for its pass and position.
Rechecking validates each parent before descent, then compares the final
merge with the original table in order. This catches duplicates and
omissions even when two paths point to the same file. The merge needs
room for both input and output runs alongside any retained scan. A failed
index check stops the scan; rescan to rebuild it. Every file needs a watch:
an edit through a hard link elsewhere can bypass directory watches.

The scanner keeps up to 1 MiB of verification tables in memory, at most
4 KiB per file. Larger tables share one unnamed scratch file in the
private profile. Above 1,024 files, each scan retains its measurements
in a separate unnamed file. It reserves 160 bytes per path, including
directories, with two status bits per path in memory. Object keys and
digests are encrypted and authenticated for that scan and position.
Rescans merge the two path tables in order, matching the path and full
stamp before copying a measurement to its new position. A reader can
keep an old scan alive until its transfer finishes.

Large files also need about 96 MiB per TiB of originals for Bao hashes
and keyed checks of individual plaintext blocks. Each block must pass
its check before the device can reuse the original encryption key. For
one ciphertext group the authenticated whole-file digest suffices. The
device rebuilds these tables after a restart or a failed verification.
An index error never counts as an edit to publish.

After startup or a filesystem notification the device scans again.
Check added, changed and removed files before confirming an update.
Changed rows appear before unchanged rows. A stale review cannot be
confirmed. A change withdraws the live listing during the scan. Only
unchanged approved entries return before review, even if you dismiss the
review. This also withdraws offers from helpers. The owner's view retains
the previous approval for comparison. If a scan fails,
check access and limits and rescan. Stop sharing first to switch roots.
Stopping also works offline and removes the saved approval.

**Publish changes automatically** is off by default. Enable it only if
future additions under this root can also be shared with the network. It
requires matching file stamps across two complete scans under one
uninterrupted set of file and directory watches, a check for open
writers and a stable directory identity including birth time. Replacing
the folder requires a fresh review. Other members see **Updates published
without review** while this is enabled.

**Download folder** saves the whole subtree under `~/Downloads/Lalia`
or the directory you choose in **Settings → Downloads folder**. To save
individual files, filter the current page, check the files and choose
**Download**. You can browse elsewhere or close the list while they save.
The staged tree also needs room for one encrypted file at a time in the
profile.

**Existing subscriptions.** Under **Following** you can manage one-way
syncs started in earlier clients. A signed local preference in
`network.folder-sync` remembers the original device, folder name, subtree,
destination directory identity and last local file digests. It never grants access. Each run
requires the original device's current listing. Unchanged files are reused,
local edits stop conflicting updates, and replaced or removed originals are
kept under `.lalia-backups/replaced/` or
`.lalia-backups/removed/` by relative path. New backup directories start
with owner-only access (0700). You can change their permissions or use
directory symlinks for backups. You must own the link and its target.
Lalia checks the target before downloading and pauses if a new link
appears or redirects the backup elsewhere. Check the path before choosing
**Retry sync**. Keep the target on the same filesystem as
the synced files: if Lalia can’t move a file atomically, sync pauses.
You can delete individual backups or the whole `.lalia-backups` directory,
even during sync. Lalia creates directories again as needed.

Before downloading a folder, Lalia checks whether the destination can
distinguish sibling names, including subfolders. For example, `Art` and
`art` may name the same directory on your drive. Sync also checks names
from the previous copy and your removal choices. If names collide, the
message identifies both paths. Download a new copy to a destination
that distinguishes them. **Stop following** keeps the old files but
forgets removal choices.

Deleting a synced file affects only your copy. **Check now** or the next
sync marks it **Removed here**. It stays removed even if the source edits,
removes or republishes the file. Use **Get it again** to fetch the current
copy or **Restore all removed** for all available files in that follow.
If a file is in the way, Lalia skips it and restores the others. Move your
file aside and choose **Get it again** to restore that one too.
Files the source no longer lists stay removed.

Deleting a whole subfolder also skips **new** files anywhere inside it.
They appear under **Removed here** without downloading. Getting one file
or all available files recreates the folders they need and resumes updates
to those files only. Choose **Get folder again** to restore the available
files in that subfolder and start receiving new ones there too. This
works even when the sharer no longer has any files in that subfolder.
Emptying a subfolder but keeping the directory lets new files arrive.
On the first sync after upgrading, Lalia uses the paths it remembers:
an already missing parent directory counts as a removed subfolder.

If the whole destination is missing or has been replaced, Lalia pauses
instead of recording every file as removed. Reconnect the original folder
and choose **Retry sync**. A remounted drive or restored backup can have
a different directory identity. If you recognize the folder at the displayed
path, choose **Use this folder…** and confirm. Check the drive first,
especially if the folder is empty. Lalia downloads missing files again
and keeps your **Removed here** choices. It doesn’t use the old folder’s
file digests to overwrite or retire files on the new drive.

For each path, Lalia keeps the most recently replaced file and the most
recently removed file across restarts. It also keeps edited backups and
any copies it can’t verify, including older backups without a receipt
from this device. If copies accumulate for a path in either group, sync
pauses before adding another
when there are eight files or the files other than the largest total at
least 1 GiB. Move older copies you want to keep outside `.lalia-backups`
and choose **Retry sync** under **Following** to resume. A single backup
can be any size. Copy a backup out before editing it: Lalia checks for
active writers before pruning, but a concurrent open can resolve the name
just before the move and reach the inode after its final lease check.
Updates publish file by file; after interruption the next sync checks the results by
digest. Stopping sync leaves your copy in place. In **Settings**, turn off **Reshare downloaded
files** to stop helping others download your copies, including received
public channel attachments and Watch Together blocks.

**Local driver.** Use `{"op":"folder","seq":N,"action":{...}}` with
`chat` in every action. Use `#general` or, with `folders.public_channels`,
the exact eligible channel ID. For `review` and `confirm` use
`folders.review_chat` when present. IDs, revisions and sender endpoints
are lowercase 64-digit hex. Operations:

| `action.op` | Other fields | Result |
| --- | --- | --- |
| `choose` | absolute `path` | Start a private scan. |
| `rescan` | — | Check the selected folder again. |
| `review` | review `id`, `offset` | Page through the proposed changes. |
| `confirm` | review `id`, optional `auto_publish` | Approve the exact tree and choose how to publish changes. |
| `auto_publish` | `revision`, `enabled` | Change automatic publication for this root. |
| `cancel` | — | Cancel a scan or dismiss its review. |
| `stop` | current `revision` | Withdraw the local share. |
| `browse` | `sender`, `revision`, `offset`, optional `prefix` | List children of `prefix` (empty for root); omit for a flat list. |
| `download` | `sender`, `revision`, `prefix`, `file` | Save a file or subtree under a vacant name. |
| `follow` | `sender`, `revision`, `prefix` | Sync this subtree. |
| `retry` | `sender`, `revision`, `prefix` | When `folders.can_retry` is true, retry a failed sync in place with the same local edit checks. |
| `rebind` | `sender`, `revision`, `prefix`, `replacement` | Confirm the exact replacement directory offered on a failed follow. |
| `check` | `sender`, `revision`, `prefix` | Check the current follow for local changes. |
| `restore` | `sender`, `revision`, `prefix`, optional `path` | Restore one removed file relative to this follow. Omit `path` for all currently available removals. |
| `restore_folder` | `sender`, `revision`, `prefix`, `path` | Restore available files and resume additions under this exact removed subfolder. |
| `unfollow` | `sender`, `name`, `prefix` | Stop syncing, even when offline. |
| `destination` | absolute `path` | Choose an existing directory for future downloads. |
| `reshare` | `enabled` | Allow or stop serving verified downloads. |
| `save` | `sender`, `revision`, absolute `path` | Download into a **new** directory. |
| `cancel_save` | — | Discard the pending directory. |

`check` and `restore` require `folders.can_restore` and a current follow.
Each follow's `removed` rows give its relative `path` and whether the file
is `available`. The signed local `previous` map reserves an all-zero digest
for a removal. It grants no permission to overwrite an existing file.
`restore_folder` requires `folders.can_restore_folder`, a current follow
and a relative path from its `removed_folders` list. Signed `directories`
tracks observed parents independently from removed subtrees: a newly
skipped file need never have existed on disk. An individual restore or
a manually recreated directory does not clear a subtree exclusion.
Existing follows acquire the destination identity on the next successful
sync. If all formerly tracked files are missing on that first check,
Lalia pauses for confirmation. A failed follow can offer `replacement`,
a local 64-digit hex identity, and `replacement_empty`. The driver
rechecks both before saving the identity, and checks the identity again
before syncing. Earlier experimental drivers that
reject unknown preference fields will pause automatic downloads when
they see `root_id` or `directories`. The same applies to `refill`,
which remembers individual exceptions under a removed folder until
the first successful sync on the replacement drive.

While `folders.busy` is true, the optional local `folders.scan` reports
the root `name`, relative `path` (empty for the root), `count` and `bytes`.
For `phase: "discover"` these are the totals found so far. For `"measure"`
they are the whole tree; `done` counts complete files and `done_bytes`
includes partial work, counting each file only once across verification
and sealing. `seconds` is an optional remaining-time estimate, excluding
cache hits from the rate. `"verify"` is the automatic publisher's final
recheck. Reports are coalesced and may skip phases.
`folders.busy` ends with an unsolicited update. Check `folders.problem`
for scan or save failure. `folders.review` and `folders.page` include
`offset`, `total` and at most 25 entries. For one file, use the page's
`id` with the matching `folder:true` card and ordinary `file` actions.
Such a card has no post or watch permission. Its transfer intent expires
with the listing. A whole-folder save reports `folders.save.done` out of
`count`. It verifies and decrypts one staged file at a time into a private
tree. Only after a final check of the current share does a no-replace
rename publish the directory. The completion snapshot includes the local
path in `folders.saved`. Nothing received from another device chooses a
destination or authorizes a download.

**Link protocol.** Subscribe once on an authenticated, end-to-end encrypted
full link with `{"chat_live":{"topic":"folders","challenge":HEX},"folder_features":true}`.
This opts into large entries and the signed `80 01` manifest prefix for
automatic updates. For older subscribers omit the prefix. If any entry
exceeds their 8 GiB limit, withdraw the entire share on that link so a
growing file cannot appear to have been deleted.

**Paged manifest negotiation.** A subscriber that can consume paged
trees adds the top-level boolean `folder_pages:true` alongside
`folder_features:true`. A publisher must withdraw a paged share in
full on any other subscription. The current desktop accepts this
capability from subscribers but does not yet request or publish pages.
Trees of at most 4,096 files and at most 1 MiB of relative file paths
must retain their exact inline encoding and revision. The page protocol
accepts up to 16,777,216 files; that is a validation ceiling, not a
request to allocate that many entries or download all their pages.

After the optional automatic-publication prefix, `80 02` introduces a
nonempty tree: a byte-length UTF-8 root name, one directory descriptor
and up to 4,096 bytes of optional root metadata records.
The descriptor commits to a SHA-256 page digest (domain
`lalia/folders/page` followed by NUL), four big-endian u64 totals
(immediate children, recursive files, plaintext bytes and relative file
path bytes including slash separators), and the maximum
number of subdirectories on a path to a file (one byte, at most 32).
Follow sorted directory links from that root, checking the digest,
prefix, counts and depth at every hop, including cache hits. Never
treat an unavailable or inconsistent page as a deletion. Preserve
the authenticated bytes of optional metadata; reject unknown critical
fields. See `backend/core/src/folders/pages.rs` for the byte layout.

**Directory page reads.** Only on the same full connection that subscribed
with `folder_pages:true`, send one request per bidirectional stream:
`{"folder_page":"REVISION","folder_hash":"HASH","folder_path":"Album","folder_row":42}`.
The IDs are 32 bytes each in lowercase hex. A zero-based row addresses a
directory's immediate children (empty path for the root); omit the row to
look up a named entry. The origin verifies that the requested page lies on
that route from its current announced root. A successful response contains
just the exact page bytes through end of stream (at most 50,307 bytes).
An empty, reset, oversized or unverifiable response fails the lookup.
Only the verified tree can show that a name is absent. A revision change
or lost subscription invalidates outstanding requests and cached routes.
Reset code `0x474f4e45` means the requested revision is no longer
available on that subscription. Wait for a current signed announcement
and replan. A missing or corrupt index page withdraws the local offer.

Before reconciling a paged directory, resolve its exact prefix, then
verify every descendant under that one grant. Keep the original page
bytes in a private, space-budgeted generation. Identical subtrees at
different paths each count toward the selection. A missing directory,
change of type, incomplete walk or exhausted budget yields no selection.
Recheck pages on replay and the live grant before publishing local changes.

**Update stream.**
Use a fresh random 32-byte challenge on each connection. Each response
frame has a four-byte big-endian length (at most 2 MiB of payload), then
a device-signed update bound to the network genesis, endpoint, challenge,
topic and consecutive sequence starting at one. An empty manifest withdraws
the share. A bad signature, crossed challenge, sequence gap, end of stream
or disconnect clears the remote listing. On reconnect learn only the
current state. File requests bind the author's endpoint, approved revision
and entry index; a digest by itself grants nothing. Check the original's
identity and plaintext blocks before encryption. Verify ciphertext size,
Bao proofs, authenticated decryption and the approved plaintext digest
before accepting a download.
