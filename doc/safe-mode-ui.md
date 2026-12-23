# Text-only safe mode in the local protocol

On an active, incompatible paired connection the core includes
`"safe_mode":"text_only"` in **every** [snapshot](contract.md), including
pushes, command errors and registration answers. An absent field means
normal operation. The newest `rev` determines the mode; a late `seq` can
settle a request without changing it. `online` describes connectivity,
not compatibility. The app preserves unfamiliar mode strings and treats
them as restricted. Optional `update_needed` is `local` or `remote`; the
app uses it only to name the side needing an update. If absent or unknown,
the notice says “Safe mode — text only. One of the peers needs an update.”

The mode applies to the paired connection behind this window. The core
remains responsible for authorization, enforcement and queued work.
It appends the channel `#safe-mode` (name `Safe mode`) to `chats` while
restricted or when it has history there. The channel's presence alone
does not restrict other chats.

* Only the person can select **Safe mode**. Everyone on the network
  can read this channel. It has no conversation encryption. The window
  displays this disclosure even on a full connection. Only plain root
  text can be sent or retried there. URLs never trigger previews there.
* In safe mode, keep typing in ordinary channels and DMs, but block
  sending and retrying. Never move text, a reply target or a file offer
  into the network-wide channel. Keep open reviews and drafts in place.
  Discard pending preview requests and results across this transition.
* Pause replies, reactions, file sharing, watch commands, shared note
  edits and selections, and calendar and catalog changes. Keep local
  history, cached views, local file copies and registration available.
  Continue checkpointing note drafts.
* On a newer unrestricted snapshot, recheck permissions and resume
  note synchronization. A mode change alone never confirms an offer,
  sends a chat draft or approves a reviewed change. If an empty
  `#safe-mode` disappears, its open composer and unsent draft stay
  accessible, with sending disabled until it is listed again.

## Network sessions

In a network snapshot `network_id` and `local_endpoint` identify the
history. There is no `remote_endpoint`. The set of `routes` may change
without changing that identity. `online` means that at least one link
is live. A route's `safe_mode` and `update_needed` describe only the
link to that endpoint. They never pause other links or move a draft.

Reopen the last conversation chosen for this profile, network and device
if its saved `lastChat` ID appears in `chats`. Activity, mute and dim
settings do not affect that choice. Wait for the initial preferences
read, but not for later writes. Without a match, open **General** only
if the invitation supplies `"default_chat":"#general"` in the snapshot
and `chats` lists it. Otherwise leave all chats closed, keep the saved
choice and send no `displayed` command. Recheck on directory changes
without interrupting navigation or overriding a manual choice.

Show **Encrypted channel** for **General** only when its current entry in
`chats` (`#general`, kind `channel`) includes `"encrypted":true`. Otherwise
use the neutral **Channel** label. Treat a non-boolean `encrypted` as
absent and keep the snapshot. Neither the chat ID nor the invitation
establishes encryption.

Iroh provides transport encryption for both channels. General also
encrypts each post, but all network members can read it. On this device,
drafts and retry copies are stored in plaintext. File permissions protect
these copies and General’s local archive key.

If only text-only routes are online, posts queue in General until they
can travel over a compatible link. Even a snapshot-level `safe_mode`
notice on a network does not pause General or direct the person to Safe
mode. Never switch channels, move drafts or submit them on a link change.

Offer **Open Safe mode** when the channel is listed, even if it is the
only choice. Only an explicit choice or a saved one can open it. Keep
its notice visible while showing Safe mode: everyone on the network can
read the text. There is no conversation encryption in that channel,
even if its entry incorrectly says `"encrypted":true`. In an ordinary
network session, put the audience in the Safe mode pane header so it
cannot be mistaken for a warning about an adjacent encrypted channel.
Hover, tap and screen readers give the full disclosure, including local
retention. Keep connection-wide notices above the workspace.

The text composer sends and retries posts without link previews.
General offers replies, files and reactions when the core advertises
each capability. Bind replies and reactions to the signed `event_id` and
count paired devices as one person. Safe mode rows and gaps in any
channel must remain plain. Each Send button targets its own composer,
even if focus changes while saving. Near the 16,384 UTF-8 byte limit the
composer shows the current byte count. A refusal leaves the draft
available for editing in its original chat.

Explain that this device caches all accepted General text. In Safe mode
it normally keeps message bodies for about a week from first local receipt.
The core uses this device’s wall time for cleanup. It keeps queued posts
until another device confirms the full body, then applies the original
deadline.

Show `network_warning` in the scrollable notice above the chat, for
example when the core cannot save a record of removal notices sent.
Ask for no confirmation and clear the warning when the core stops
reporting it. Keep the log, keyboard focus, drafts, sending, display
receipts and sync working as usual. A separate `network_read_only`
reason can pause sending. On an update hold with `network_safe_send`
and `network_receive_only` both true, offer **Open Safe mode**, enable
plain text and retry only there, and explain that other chats need an
update. A newer snapshot withdrawing the permission disables Send
immediately. Never move a draft, switch the selected chat or submit on
the user's behalf.

The log names the original author, who need not have a direct link to
this device. A `gap` takes a place in the log but has no author, actions,
or unread count. A post marked `late` reads **Arrived late**.
`clock_skew:true` means the signed timestamp was more than five minutes
ahead at first receipt. **Check the clock** is advisory.

After painting the active log, report `displayed` with `chat`, `seq`
and the `event_id` of the last visible event in log order. A partial
row counts; cached rows outside the viewport and gaps do not. Advance
each chat's position independently, only while the window is focused and
the active log uncovered. This does not clear unread counts while reading
older history.

## Upgrade check

The [checked Linux build](linux-playback.md#native-check) runs
`text_peers_test.dart` with the bundled `LALIA_PEER` and a second
`LALIA_NEXT_PEER` built from the same sources. Only the fixture build sets
`LALIA_TEST_NEXT_CHAT` at compile time, selecting `lalia/chat/2` and
generation 2. It shares Cargo's dependency cache but writes its binary to
`$CARGO_TARGET_DIR/upgrade/release/lalia-peer`, outside the shipping bundle.
To repeat the paired tests, pass that path after the Flutter executable in
[`app/tool/linux-test --paired`](first-network.md#linux-desktop).

The test pairs temporary profiles, checks both update directions, then
reopens the older profile with the newer binary and checks ordinary
delivery, retained safe text and the unsent draft.
