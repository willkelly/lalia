# Lalia app

The Flutter client. It draws what the core tells it and keeps window
state, personal channel options and network chat drafts of its own.

## Layout

- `lib/core/` — the protocol to the core (`doc/contract.md`).
  `FrbCore` runs the node inside the app; `ReferenceMachine` is the old
  core in pure Dart, used by older tests.
- `lib/ui/model.dart` — the window as a pure state machine:
  `step(state, event)` gives the next state and the effects to carry out.
  Every interaction rule lives here.
- `lib/ui/account.dart` — the account screen as a second pure state
  machine, `accountStep(state, event)`; see "Account" below.
- `lib/ui/watch.dart` — the watch room as a third pure state machine,
  `watchStep(state, event)`, and its view, `watchView`; see "Watch
  together" below.
- `lib/ui/player.dart` — the room's player on this device as a fourth
  pure state machine, `playerStep(state, input)`; `player_channel.dart`
  is the runner's player behind `lib/core/player_device.dart`. See "The
  player" below.
- `lib/ui/store.dart` — holds the four states and carries out effects.
- `lib/ui/*.dart` — widgets. They render `Store.state` and dispatch
  events; they decide nothing.

## Window layout

The window model (`UiState` in `lib/ui/model.dart`) holds **spaces**,
top to bottom; the last one is always empty and waits for a column, and
no other one is. A space has a strip of **columns** and remembers which
one has focus and how far the strip is scrolled. A column is a stack of
one to three **items**, one above the other, and remembers which has
focus and each item's share of the height. An item is one open
conversation with its visit history. A conversation is open in at most
one place, so widgets and events name an item by its chat id.

The active item, where typing goes, is the focused item of the focused
column of the space on screen. What is on screen (`visibleItems`)
follows from two measurements the shell reports with `ViewportChanged`:

- `fit`, how many columns fit side by side: one at or below 955 px of
  window width, otherwise one for each 480 px and at least two. A strip
  normally shows up to `fit` neighbours. Alt+Left and Alt+Right move
  focus along it (`FocusColumn`) and it scrolls only as far as brings
  the focused column in; a wheel turned sideways, or turned with Shift
  held, scrolls it a column for each 100 px (`ScrollStrip`), and focus
  then moves only as far as keeps it on screen. With a `fit` of one,
  only the active item shows, at full width. On wider screens, click
  the sliver at either edge to bring the next column into view. A
  sliver is a button, not another open log or editor.
- `lines`, the lines of log a column shows when it holds one item: the
  height above the shared input in lines of the log, less `itemChromeLines`
  for the item's one-line header, divider and the log's padding, which
  together normally take that many lines, so that an item promised
  six lines shows six one-line messages. A line is 25 px at the usual
  text size and as high as the text at the person's own (`lineScale` in
  `lib/ui/pane.dart`), and the header, composer, divider and padding
  grow with it, as do the rows of the list, the title bar and the
  cards of Overview: nothing with text in it has a height of its own.
  A row of the log too narrow at that text size for the time, the name
  and as much again for what was said leaves the time out, and a link
  longer than its line is cut short there and whole in its tooltip. A
  file's card is whole lines too: one each for its name, each line of
  what is said of it, its progress and each run of its buttons, and one
  of margin and padding around them; where the window is too narrow for
  its words they wrap, and nothing in it has a height of its own to cut
  them. Every icon is a `Glyph`. Icons and icon-only buttons grow with
  a line of the log (`iconScale`), from their usual size to at most
  150%. A pane header reserves room for the name first. Commands that
  don't fit go into “More actions”, a scrollable menu reachable by Tab
  and Enter. On phones the header keeps its buttons at least 48 × 48.
  At small text sizes the strip reserves any extra height for those
  targets across the nine lines of a minimum-size item before counting
  lines. One composer spans the visible strip and follows the focused
  conversation. A mint edge marks the active pane among several.
  A message's menu stays one line high. Each further item of a stack
  takes `itemChromeLines` more, and every item keeps at least six
  (`heights`); a column too short for that shows only its focused item,
  whose header then says where it is in the stack.

Click a channel or private message to visit it in place, keeping
back and forward history. Shift+click, **Open beside** in the sidebar
context menu, or Shift+Enter in the switcher adds a column to the right
without taking focus. Choosing an already open item goes to it instead.

Alt+W or **Cycle column width** in the pane's ⋮ menu changes the focused
column's width on wide screens. Automatic shares the strip equally, so a
lone column fills it. The other stops are half (skipped
if already sharing equally in two slots), two thirds where space permits,
and full. Each column remembers its setting when focus moves. Opening a
neighbour beside a full column switches it to half.

The shell (`lib/ui/app.dart`) draws each column as a stack of items at
the model's heights with a draggable divider between them. A pane keeps
its log when it moves between columns. The active
chat's composer shows the destination and opens the conversation picker
when pressed there. Switching chats swaps editors, keeping each draft,
selection and reply separate. A column dragged by the name in one of its headers and
dropped on the lower edge of another is stacked under it. The active
item's header has the buttons for stacking its column under the one on
its left and for moving the item out to a column of its own; all three
are offered where columns show side by side.
The title bar shows the current space's name only if you gave it one.
It lists conversations with
unread messages in other spaces by shortcut number, or by name when
the two-digit shortcuts run out. The grid button or Ctrl+Space opens
Overview (`lib/ui/dialogs.dart`). Click a card to jump, × to close it
or Escape to return. Drag a grip onto another column to reorder, or
use **Move column** to reorder or create a space. With multiple spaces,
each has its own row and editable label. Drag across rows to move a
whole stack. Cards indicate unsent drafts without showing their text.

Choose **Licenses and source** in Settings or on the pairing
screen to read Lalia's [AGPL-3.0-or-later license](LICENSE) and the
package and font notices offline. It links the source of the build. Each
download also holds `THIRD-PARTY.txt`, see
[Desktop apps](../doc/desktop-apps.md#licenses-and-source).

The keyboard follows the active item at
the start of the next frame, before the frame is built, so that in a
browser the old input stops being listened to and the new one starts
in the same frame. In a browser (`LaliaApp.passOn`) the rule until
then is: every edit made in the composer being left is made instead
in the active item's draft, at its caret, as if the keyboard were
already there, and the draft being left stays as it was, selection
included. What is put in (a letter, a paste, what an input method
commits) replaces the selection there; BackSpace and Delete delete
there, BackSpace first taking back what was just passed on; Enter
sends the active chat's draft. On other platforms the runner keeps keys in order around a change of focus and
nothing is passed on. A late focus
change while the keyboard is on its way cannot undo that move.
A click never leaves it anywhere but in an input: a click on nothing
keeps it in the composer, and a click on a button, which in a browser
moves the page's focus to that button, gives it back to the active
composer once the button has been pressed, or once the menu it opened
has closed. Focus that Tab or an arrow key moved stays where it was
put. For this to work in a browser, whatever the semantics tree offers
to press must also be able to take focus there (`Pressable` in
`lib/ui/sidebar.dart`); a click on a button that cannot moves the
page's focus behind Flutter's back, and what is typed next is lost.
A button that is off cannot take focus, and a browser still gives it
an element that takes the pointer: a click on it would take the page's
focus from the composer for good, as a click on the composer does not
bring back a keyboard Flutter never knew was gone. Such a button lets
the click through to the window instead (`OffButton` beside
`Pressable`), where it does nothing.
The same holds on the account screen while its state is for typing a
code: a click on one of its buttons gives the keyboard back to the
code. While a request is under way the keyboard is on Cancel. A dialog has
the keyboard while it is open, in its input if it has one, and its
closing gives it back to the composer.

Enter sends what is in the composer when its key event arrives, so the
text must be there first. On a desktop it need not be: the engine owns
a field's text, offers each key to the framework before typing it, and
hears of the emptied field in a message; left alone, Enter overtakes
the characters typed just before it and the characters after it
overtake the emptying. The Linux runner (`linux/runner`) therefore
holds keys back at Enter and asks on the `lalia/key-fence` channel,
which `lib/ui/key_fence.dart` answers, before it passes Enter on and
again after, releasing the keys when each answer comes. A browser needs
no fence: there the page's own input holds the text and takes each key
in turn, which is reasoning from Flutter's web engine and what the
browser walk shows, not a proof. Windows and macOS are not built yet;
their engines trade text the same way as Linux's and will need the
same fence.

## Network chat drafts

On Linux, the window saves network drafts by chat in the profile's
`network-GENESIS-LOCAL.lock.drafts/saved`. The private checkpoint binds
the canonical profile path, genesis statement ID and local endpoint.
It is separate from the network journal. Opening a
profile never posts a chat draft.

The window reopens the last conversation you chose on this network and
device if it appears in the profile's current chat list. Otherwise it
opens **General** if your invitation names it as the default and it is
available. Without either match the window waits for a choice or an
updated chat list. Use **Find a conversation** or **Open Safe mode**.

The window labels **General** “Encrypted channel” only when the core
confirms conversation encryption. “Channel” alone makes no claim either
way. If all links are offline or text-only, your posts queue in General.

Use **+** beside **Channels** to create an encrypted text channel on a
network with the [channel grant](../doc/contract.md#member-created-channels).
The picker accepts the name, shortcut number or channel ID. If more than
one name matches, choose the exact destination in the list.

Everyone on the network can read **General**, member-created channels and
**Safe mode**. Connections between devices are encrypted. General and
member-created channels also encrypt each post. Safe mode has no
conversation encryption. On this
device, drafts and retry copies are saved in plaintext. File permissions
protect those files and General’s local archive key.

Each channel keeps its own drafts. Send uses the destination shown in
the shared composer. A queued submission stays bound to that chat even
if you switch before the core answers. [Discord windows](../doc/contract.md#discord-windows)
are incoming only. Local commands such as `/join` work there, and local
drafts remain available if an import grant is revoked.
A withdrawn member-created channel likewise keeps local drafts under its
stable ID. A new channel with the same name cannot claim those drafts.

The draft worker tries to save a local copy before releasing a post to
the core. If recovery or saving fails, the window warns you and Send
continues to work. Copy unsaved typing before closing. Retrying a save
never submits a message.

Only a matching reply with the outgoing message confirms it. If the
window closes without that evidence, the copy may already have been
posted. Check the history before using **Next draft** to put it back in
the composer. Newer typing stays separate. Read-only mode allows local
editing and copying; a return to normal service never sends a draft.

`lib/ui/store_drafts.dart` waits for recovery before showing the first
snapshot. A worker isolate owns the file and checks and writes one
checkpoint at a time; the window keeps only the latest changes waiting
behind it. Closing the window normally waits for outstanding writes.

`lib/ui/drafts_io.dart` keeps the checkpoint. Treat it as private text
(directory mode 0700, file mode 0600).
An exclusive directory lock covers the window's lifetime. A save flushes
`next`, renames it over `saved` and syncs the directory. A crash before
rename leaves the previous checkpoint authoritative. The file starts with
the hex SHA-256 of the UTF-8 JSON after the first newline. It keeps
unknown JSON fields, and checks that a new checkpoint can be read back
before replacing the old one.

For a damaged checkpoint, **Review drafts** lets you move the original to
a private `recovery-*/saved` beside it and start fresh, and shows where it
is. After a temporary write failure, fix the disk or permissions: the next
change saves everything again, and so does closing the window. If the
checkpoint changed externally, reopen the window instead.

## Personal channel options

Use **Chat font on this device** (the text icon next to **Channels**) to
switch between **Monospace chat** (the default) and **Variable-width chat**.
This changes the log and composer across conversations in this profile,
including Discord. Commands and code use a fixed-width face. The choice
doesn't send a preference to other devices.
See [bundled fonts](fonts/README.md) for the faces and build options.

Open **All channels** or press Ctrl+K, search for a channel, then use
**⋮** beside its name (Tab and Enter). You can change either option
without opening the channel. Use the same menu to undo it.

- **Dim in sidebar** greys the name in the sidebar and picker. The
  channel keeps its place, number and shortcuts.
- **Notifications** says what is announced: nothing, mentions and replies,
  or everything. Private chats have the choice as well. A channel without
  its own choice follows the one in Settings. A chat that you set to
  **Nothing** has a crossed bell in the sidebar, picker, Overview and pane
  headers.

Where nothing is announced, the unread number is grey. It does not count
in the total of the folded **Archived** channels, the space activity dot in
Overview or the other-space buttons in the title bar. Drafts and send
failures remain visible, and Alt+A visits these chats like all others.
Dimming alone never suppresses activity.

These choices are local to the device. They never change membership or
routing. The chat font and the picker’s per-channel choices share `LOCAL-REMOTE.channels`
for a pairing, `network-NETWORK-LOCAL.channels` for a network, or
`STATE.channels` for a persistent simulator. Changing the set of live
links does not change the network's preferences.
The browser and simulations without a state file keep them for the session.
DMs have no channel options. Muting the Safe mode channel leaves its
network-wide disclosure and update notice in place.

The window applies each choice immediately. A serial queue reads and
atomically replaces the local file off the UI thread, preserving unknown
fields. A choice made during loading overrides only that control, even
if the channel was already muted on disk. Switching profiles keeps each
pending save with its original file; only the current opening can update
the window. Normal close waits for pending writes. An unreadable file is
left intact and the picker reports when changes are session-only.

There is no OS message notification service yet. Future desktop and push
delivery should consult the same profile, network and channel preference
before presenting an alert, independently of sync and unread accounting.

## Account

Where the peer has a registration service (`account` in its snapshots,
"Profile registration" in `doc/contract.md`), the sidebar's foot has an
Account button, marked while this device is not registered. It opens
the account screen as a dialog (`lib/ui/account_screen.dart`), which
draws `AccountView` and decides nothing.

| State | Shown | Offered (the first has the keyboard) |
| --- | --- | --- |
| `unknown` | Registration not checked yet | Check again |
| `unregistered` | This device is not registered | Register this device, Check again |
| `pending` | Confirm in your browser | code and Submit code, Reopen in browser, Check again |
| `code_required` | Enter the code | code and Submit code, Reopen in browser, Check again |
| `retry` | Registration needs another go | Start again, Check again |
| `registered` | This device is registered, as whom ("last known" if only from the last run) | Check again |
| any other | Update Lalia to continue | Check again |

Register, Reopen in browser and Start again send `register_begin`,
Check again `register_status` and Submit code `register_finish`. While
a registration is under way a begin starts nothing new: the service
gives the same page and leaves a code and its guesses as they were, and
while a code is good the page gives no other, which the screen says. One of these is
outstanding at a time; while it is, the screen says what is under way
and offers only Cancel (`register_cancel`), whose answer is followed by
a status check, as cancelling undoes nothing the service did. A status
check is also sent once at startup, when the first snapshot shows an
account, cached or not. Nothing else is sent unasked: no retries, no
polling, no countdown. And once the service has said to wait
(`rate_limited`) nothing at all is, the check after a cancel included,
until it has answered a request the person pressed: the screen keeps
what the service said and leaves Check again to them.

The code field takes digits, eight at most, and Enter or Submit code
sends them once there are eight. Typing is taken whenever the field is
there, a request under way or not. What was typed survives a status
check, a reopened page and a failure that leaves the state; a code sent
before the browser confirmed (`code_unavailable`) is kept through
`retry`, where Check again picks the registration up again. The digits
are for one attempt and go with it. In `retry` they stay through the
failures that leave the attempt as it was (`registration_cancelled`,
`registration_busy`, `rate_limited`, `overloaded`, `server_error`,
`transport_error`, `clock_error`, `clock_skew`), so that nobody types
them again because the network blinked; any other answer drops them
(`unknown_attempt` for an attempt that ran out, say, or a code this
version does not know), and so do Start again and an account for
another device or service, so that none is sent against the next
attempt.

The core reports a failure once, so the screen keeps the last one until
a request succeeds or it is dismissed. Only the answer to a later
request replaces it: a browser that turns out not to have opened, or a
page nobody asked for, is told only when nothing newer is showing. Each code has its sentence and
one way out (`_problems` in `account.dart`): the button that gets the
keyboard, or the operator to contact, in which case the keyboard goes
to Check again and never to a button that would try again
(`account_disabled`). `rate_limited` says "Try again in
about N minutes" from `retry_after` and leaves the button enabled. A
code this version does not know reads "Registration did not work. Check
again."

The page that confirms a registration comes on the answer to
`register_begin` only and is handed to the system browser at once,
through the same `launch` as links in messages. It is opened only if it
is exactly the service's origin, `/register/open` and one ticket of 64
hex digits after `#ticket=` or `?ticket=`; anything else is refused and
reported. It is never drawn, never part of the state and never in an
error: if the browser does not open, the way out is to ask for it
again. `Snapshot` keeps it apart from the account, in `answer`, with
the error and the delay that one answer alone says; the window's model
is only ever given snapshots without it (`CoreSnapshot`), and the store
hands it to the account machine alone.

A simulator's page leads nowhere, so with a core that reports
`simulated` no browser is opened: the screen says so and offers the
simulation's own controls instead.

Registration commands take their `seq` from the same counter as every
other command. The store hands their answers to the account machine and
shows the window the same snapshot as one that answers nothing, so a
registration failure is never the chat's status line.

The simulator has an account of its own (`doc/sim-account.md`), which
the reference machine mirrors (`SimulatedRegistry` in
`lib/core/reference_account.dart`) and `differential_test.dart` holds
to the core's: the service `https://registry.invalid`, one ticket, the
account `sim-account` and the code `01234567`. The account screen then
has "Simulate browser confirmation" (`account_confirm`) and "Fail next
request…" (`account_error`: offline, rate limited with or without a
delay, account disabled; `account_expire`). These go through the account
machine like its requests (`SimulatePressed`), so their answers are
kept from the chat in the same way, and what the simulation refuses,
a confirmation with the guesses spent, say, is told on the account
screen.

## Calendar

Open **Calendar** in the active chat’s header (or **More actions**).
In paired chats and General, the next event appears below the header
within 48 hours. Open it to see the agenda or dismiss its reminder.
The list opens at the first ongoing or upcoming event. Scroll up for
earlier events, including past and cancelled events. All-day
events come before timed events on the same local date. Times use this
device’s time zone and 12- or 24-hour clock. Tap a card for the full
title, description, exact times, organizer and event ID.

Choose **Going**, **Maybe** or **Decline** on an invitation to reply
immediately. Only a saved answer is highlighted. Choose another answer
on the card to change it. The organizer
can edit or cancel an event when the core allows it. Both actions clear
the guest’s reply; cancellation is final.

**New event** and **Edit** open a short form. Pick local dates and times.
New events default to one hour. If the clock repeats an hour, choose
which occurrence you mean. For **All day**, **Last day** is inclusive;
use the same date for one day. **Save** submits the form.
**Discard draft** returns to the list. Tab moves between controls, Space
toggles **All day**, and Enter activates a focused button. Escape or
Close leaves the calendar.

If a save fails, the form keeps what you typed. If the outcome is
unknown, reopening the calendar requests a fresh view without repeating
the write. A local save and delivery to the peer are separate.
On reconnect a saved reply may be waiting for the
organizer to confirm the invitation. If the schedule changed, the old
reply no longer counts. Check the latest event and reply again.

**Update needed** marks a read-only event this version can’t interpret.
If only the guest’s reply needs an update, the organizer can still see
the schedule and edit or cancel the event. See the
[paired calendar protocol](../doc/calendar.md).

## Files

A shared file is drawn from its card in `files[]` (`doc/files.md`):
`fileCard` in `lib/ui/file_card.dart` says what the card shows, and
`lib/ui/file_view.dart` draws it. Each file action needs its matching
control. The in-app player also uses `open` for "Watch together".

The file the core keeps is its only copy, and the path it answers an
`open` with is that file's, which another program could write over.
Only the in-app player receives that path. For an external application,
"Open a copy…" asks where a copy is to be saved, has the core
`export` it there, and hands that copy to the system once the core has
answered that it is saved. A card whose controls have `open` without
`export`, as a sender's own has, offers no external opening.
The dialog stays open until the core has answered the `export`, as
the one for attaching does: it says that a copy is being saved, with
"Stop", a refusal is said in it over the path as typed, and a copy
saved closes it. The path is kept in that dialog alone; what waits for
an answer (`filing`) has the card's key and the control, never a
path. The copy is opened from the dialog's path when the answer comes,
so a dialog closed before then leaves the copy saved and unopened.

On Linux, choose a file, a destination for a new copy or a private folder
in the desktop chooser, or type its path. The chooser fills in the local
review only. It never suggests a name supplied by a peer. Cancel keeps
the current text. A destination already in use, even by a dangling
symbolic link, leaves **Save a copy** off and asks for a new name.
GTK checks a chosen name; Lalia checks a typed one asynchronously.
Confirm in Lalia to share, save or browse. The core saves without
replacing anything, even if the name was taken after the check.

Only a full path is sent (`pathProblem` in `lib/ui/path.dart`): the core
would take any other from the folder its process runs in. A full path
starts with `/`; Windows path forms are not taken.
`~` is not replaced by the home folder and
is refused with those words. A path with a `.` or `..` part or with
`//` is refused: the core follows such parts as the system does, a
`file:` address is made without them, and after a link to another
folder the copy saved and the copy opened would be two files. So is
whatever else does not come back from its address as typed, which in
practice is half a surrogate pair. `%`, `#`, `?` and dots within a
name are a name's characters like any other. Nothing typed is trimmed or changed, as a
name may end in a space; the dialog shows the path between quotation
marks before it is sent, and until it is a full path the button is off
and the reason stands in its place.

A file of this device is shared from the composer's "Attach a file"
(`AttachFile`, `ConfirmOffer` in `lib/ui/model.dart`), which is there
in the chats the core lists in `file_offer_chats` and in no other; a
core that does not send that key, an older one or the simulator, has
it wherever it lists `files`. The button, the event and the dialog's
go-ahead all ask the same question (`canAttachIn`): a dialog whose
chat leaves the list says that the chat no longer takes files, keeps
the path and sends nothing. With an empty list and a `file_error`, no
chat has the button and the active pane says once, over its composer,
that files cannot be shared from this device (`file-offer-notice`):
for `storage`, that its storage is unavailable; for a code the app
does not know, no more than that. With a paired core it asks for the
file's full path, by the rule above, says what offering does (the name,
size and digest are shared at once, the bytes go to the paired device
when it downloads them, and withdrawing takes back no saved copy), and sends `{"op":"file","action":{"op":"offer",
"chat","id","path"}}` once, with an id made as a message's is. The
core names the file by the last part of its path; the app sends no
name. The dialog stays open until the core answers: it shows how far
the reading is, with "Stop", and the path cannot be changed meanwhile;
a file taken closes it, and a refusal is said in it, in words with
what to do (`fileErrorText`), over the path as typed, to be sent again
or changed. The path is kept in the dialog alone and goes with it: of
an offer in flight the state keeps the `seq` and nothing more, and the
dialog closes with its chat and with the core. Until the offer is
answered there is no card: with the dialog closed, the snapshot's
`file_pending` is drawn over the chat's composer (`FileWork`), with
how much is read and "Stop", which sends `cancel_pending` with the
offer's `seq` and nothing else. A card whose `open` or `export` is on
the core's disk has the same "Stop" among its buttons
(`file-action:cancel_pending:…`). Stop is off once the phase is
`finishing` and while a stop has no answer; a stop the core refuses
(`stale_pending`) is said as not having stopped anything, and the card
goes on saying what the core does. No second file is asked
for while one is on the core's disk, as the core would refuse it
(`file_busy`). A simulator reads no path: there the button says
so and points to the Simulate bar's "Share file". None of this has
run against a real peer: `test/file_offer_test.dart` plays the core
from a script of the contract (`test/support/scripted_peer.dart`).

A card does not depend on its post. The header's "Shared files" lists
every card of the chat, with or without a post, each drawn as in the
chat with all its controls: an offer whose post could not be made is
still authorised and can only be withdrawn there, and a file received
without a post, which may be late, refused or not recognised, can only
be fetched there. With a post it also has "View in #chat".

Whose a file is comes from the core alone (`fileParty` in
`lib/ui/model.dart`): this device is the snapshot's `local_endpoint`,
or for a core that gives none the sender of a card that is `outgoing`
and the recipient of one that is not. No table of names decides it. A
paired peer names the sides by ids of 64 hex digits; the other side is
shown by the name of its conversation, or by the first eight digits.

A card says everything the core says of its file, each beside the
others: that it is lost and that it is no longer shared; what the peer
did not take of a request (`handoff_errors`), first, and never "Saving
a copy" for an approval that did not arrive; that the peer refused the
file's post (`post_rejected`), with the row's reason. The command the
core is carrying out on disk (`file_pending`) is the card's by chat,
sender and id; a core that names no sender has an `offer` shown on the
sender's card, an `export` on the recipient's, and an `open` on neither
where both sides have a card of that chat and id. The `cancel` of a
copy being kept for the sender reads "Stop, and never keep a copy",
as the core then refuses every later approval of that offer. A copy the peer declined by `policy`
is said as declined with no reason given, as the sender is not told
whether the peer keeps none, is full or is busy.

### Catalog

In a paired chat, open **Shared files → Browse catalog** even if no files
have been shared. A [listing](../doc/catalog.md) shows the other device
the labels you review and publish. It grants no file access. Unlisting a
title leaves any separate file offer and saved copies in place.

Each chat can have **one unpublished catalog draft** in this window.
“Keep draft” or Escape keeps your edits private while you browse or chat.
Resume and publish the draft, or discard it, before starting another edit
or listing a new title in that chat. You can still unlist your titles.
If you unlist the one you were editing, “Use as new listing” opens your
draft under a new ID. You can review it before publishing. Catalog drafts
do not survive closing the window.

## Watch together

Where the core says anything of watching together (`watch` in its
snapshots, `doc/watch.md`; in the simulator `doc/sim-watch.md`), the
header of the active conversation and the sidebar's foot have a "Watch
together" button: in the chats the core lists as ones a room can be
hosted in (`watch_chats`), or in every chat with an older core that
omits that field. The foot's also leads back to a room there is, from
any chat. The room is the core's: every snapshot says what it is
and which actions it takes now (`controls`), and the panel offers those
and no others. The window adds only whether the panel is open, the title
being chosen, the commands not yet answered, the last refusal and when
the playhead was last sampled (`WatchUi` in `lib/ui/watch.dart`).

The panel (`lib/ui/room.dart`) is one more column beside the chat where
two columns fit, and stands above the chat where one does; the chat
stays on screen and keeps the keyboard. Closing it ("Return to chat")
sends nothing and leaves the room as it is. For as long as there is a
room to return to, the title bar has a chip with its title and state
("Alpine Light · In sync") that opens the panel. An invitation shows in
the conversation it is for, with Join and Dismiss, and takes nothing
over.

| `status` | Says | Offered, where `controls` lists it |
| --- | --- | --- |
| no room | "No room" and how to choose a file (sample titles on the simulator); "Not connected"; or "Connecting" while `watch_stream` is `negotiating` | Watch together (`host`, once confirmed); Retry connection; Stop connecting (`abandon`) |
| `preview` | invitation in the chat: "Mira is watching Alpine Light · 12:48"; "You left…" after leaving | Join (Join again), Dismiss |
| `syncing` | "Syncing to the group…" with the simulator, whose target is reported `ready` at once; with a real core what the player says (see "The player"), and `ready` only once it is in place | as `in_sync` |
| `in_sync` | "In sync · 2 watching" | Pause for me, Leave (End for everyone when hosting), Request control or Cancel request; with control: Play or Pause for everyone, the seek bar, Speed, Give control back; Give control or Decline while asked; Take control back as host |
| `paused_here` | "Paused here" and the group's position in amber | Play jumps to the group's current position (`rejoin`); the other controls stay available as in `in_sync` |
| `interrupted` | "The connection was lost. The room is paused…"; "Mira stopped watching…" for `reason: peer_escaped`; "Mira wants to host…" while `peer_wants_to_host` | Retry connection, or Stop connecting while the stream is being set up; Resume, Host again and Discard room (`dismiss`) for the room's host; Offer to host (`host`) and Dismiss for its guest |
| `ended` | "Mira ended the room." | Watch something else, Dismiss |
| `dismissed` | "Mira is watching Alpine Light" in the chat | Reopen preview |
| `error` set | "Watching together stopped (…)" | Stop watching here, Retry connection |
| any other | "Update Lalia to continue…" | only Leave, Dismiss, Stop watching here, Retry connection, Stop connecting |

During playback, viewers have one Pause button, which stops only their
own picture. Controllers have two: the person controls their picture,
the globe controls playback for everyone. Each turns into Play
independently. While the group is stopped, there is no private Pause.
The same controls appear in fullscreen.

`ready` is never a button. "Stop watching here" (`escape`) shows only
while something is under way, or where a room one is in cannot be left
properly. While a command awaits the other side (`pending`, or an
answer not yet come) every button is disabled under "Waiting for
Mira…" but that one and those that are this device's alone (Pause for
me, jump to the group). A button is sent with the `session` and `revision`
of the view it was pressed on. Ending one's own room as host dismisses
what is left of it at once.

**Hosting a file.** On a real core, choose "Watch together" on the
file's card or in Shared files. The chat must allow hosting and the
watch stream must be ready, with no room or with `host` in the controls
of an ended or interrupted room. The file must have `open`; the card
does not say whether it is a video. The button waits for any command
on the card and for the disk worker. Nothing is downloaded.

This first press asks the core to verify the local copy and opens it
paused, as below. The dialog shows the first frame, the title (the
filename made into a single line of at most 1024 UTF-8 bytes), the chat
and the measured length. Only a second press, with a playable video
of known length, sends `host` with that title, chat, `duration_ms` and
`media_id` (`blake3:` and the lowercase digest). It offers an invitation;
neither side can tell from the card whether the other can play it.
Cancel or Escape releases the player, returns to Shared files if opened
there, and ignores any late answer. A
changed file or loss of permission closes the player too and leaves
an explanation. A failed open says why in the dialog; a refused host
command says why in the room panel.

Only the simulator offers the sample collection. Picking a title there
sends nothing; the room starts on the button under it.

`host` is an offer: the other side is asked, and may still have a room
it hosted and can resume. Over such a room the button reads "Offer to
host", and the refusal `room_active` says to ask them to dismiss or
resume theirs. Putting away an interrupted room of one's own gives up
resuming it, so there the button reads "Discard room".

`ready` tells the others that this device's player has loaded the
target and is in place. The simulator's player is the placeholder
surface, so with a simulated core each new target is reported once,
unasked. With a real core it is reported when this device's player says
it has reached the place, and not before (see "The player"); until then
the room stays "Syncing" here and says why.

The core reports a refusal once, so the panel keeps the last one until
an action succeeds or it is dismissed (`_problems` in `watch.dart`: a
sentence for each code of `doc/watch.md` and the one action that leads
on, if the room lists it). A code this version does not know reads
"That did not work (code)." A watch command's refusal is never the
chat's status line.

**The playhead.** Without a player the surface shows no picture, only
where the playhead is. `Baseline` in `lib/ui/watch.dart` is the one place that says how
time passes for it. The simulator's clock moves only by `watch_advance`
and every move comes with a snapshot, so with a simulated core the
playhead is where the last snapshot put it, however long ago. A real
core's `group_position_ms`, `playing` and `rate_milli` are sampled on a
clock that runs; the store notes when each snapshot came on this
device's monotonic clock (`Store.now`), and the position drawn at a
later moment is `min(duration, position + floor(elapsed × rate / 1000))`
while playing (`Playhead.at`, the rate held within 250 to 4000), so it
never runs backwards, never passes the end, and stops there by itself
with "The end" and without Play or Pause, as no snapshot comes for it. `position_ms` stands still while
paused here. One rule says when a new snapshot of a real core replaces
the sample (`Baseline.rebased`): not when it says the same of the playhead as the
last one, so a snapshot about something else moves nothing; not when
both play towards the same `target` at the same speed and the new
position is less than 250 ms (`driftToleranceMs`) from where the display
already is, which is drift between two clocks; and otherwise always and
exactly, from the moment it came. The core gives a new `target` for
every seek, pause and speed, so a seek is taken exactly however short it
is, and is never guessed from how far the playhead moved. A `Ticker` redraws the
surface while it moves and decides nothing; there is no timer.

Everything of the room can be done from the keyboard. Tab reaches the
ways in, the chip, the way back, the titles, the surface, the seek bar
and every button, in the order they are read; Enter and Space press;
each shows when it has the keyboard. With the keyboard on the surface,
Space plays or pauses for everyone where that is offered, and otherwise
pauses or rejoins for this device alone, and the left and right arrows
seek ten seconds where seeking is offered. A drag of the seek bar sends
one `seek`, when it is let go; an arrow key on it sends one at once. No
click in the room takes the keyboard from the composer: the surface is
not an input, and takes the keyboard only by Tab. At twice the text
size and in a window 320 wide the buttons wrap and nothing is cut.

### The player

In a room it has joined on a real core, this device plays the room's
file itself. `lib/ui/player.dart` is a fourth pure machine,
`playerStep(state, input)`: it is shown the room after every snapshot,
hears what the player says, and answers with what to ask of the core
and of the player. It reads no clock and has no timer; every moment it
knows came with an input. It decides nothing about the room: hosting,
control and what may be pressed stay the core's. `Store` carries its
effects out through a `PlayerDevice` (`lib/core/player_device.dart`):
`ChannelPlayerDevice` in the app, `FakePlayer` in tests.

**Which file.** A room names a file as `blake3:` and the lowercase id of
its blob, within the room's chat (`doc/files.md`). `mediaOf` finds that
card among the core's `files`. If the card lists `open`, the core is
asked for its verified copy (`file` `open`, as for any card), and the
`file_path` of the answer, with the `file_stamp` beside it if the core
gave one, goes to the player's `open` and nowhere else: neither is kept
in any state, shown, logged or sent, and the answer opens nothing
outside the app. Only an answer with no `file_stamp` key is a core that
gives none: one whose stamp is null, empty or no string has not said
what the file is, and the file is not opened at all ("Not playable on
this device: what the core said of the file could not be used.").
Each asking is numbered and no number is used twice: the answer to one
given up (the room left, and joined again over the same file before the
core answered) opens nothing. A target the player would not take loses
the player only while it is the newest. If the card is there but the file is not on this
device, the room says "This title is not on this device yet" with "Show
the file", which puts its card first in Shared files even if there is
no post for it in view. Fetching it is the person's to ask
for there, and nothing is ever fetched for a room. Media that is no file
in the chat (the demo titles are none) reads "Not playable on this
device: this title is not a file shared in this conversation."

**With the simulator nothing changes**: it has no files on disk and
answers `open` without a path, so no player is opened and nothing is
asked; its placeholder reports `ready` as before. A remote `preview`
never opens a player. The only player outside a joined room is the
explicit local preview above. It gets no target until this device
joins as host with the same chat, digest and measured length. That
room reuses the open player and waits for alignment as usual.
One player at a time, which the runner
does not enforce (it has two texture slots): the one there is is closed
before another is opened, when the room goes, when it watches something
else, and when the window closes.

**The boundary** to the runner (`doc/linux-playback.md`), which
`ChannelPlayerDevice` speaks and `Pipeline` in `test/support/player.dart`
answers as the runner's source does. Both channels carry maps of the
standard codec; a key not known is ignored either way.

| | | |
| --- | --- | --- |
| method channel `lalia/player` | `open {player, path, revision, stamp}` | answers `{texture, width, height, duration_ms}` and perhaps `audio`, after the first frame, paused. `player` is a positive number never used twice; `revision` is a floor for the targets after it. `stamp` is the core's `file_stamp`, as it came, and is left out (never null, never empty) when the core gave none |
| | `target {player, revision, position_ms, rate_milli, playing}` | answers `null`: taken, not reached. One call replaces seek, play, pause and speed; every one is an exact flushing seek, so it always carries the position wanted. Revisions grow; an older or equal one is ignored by the runner. `busy` before `open` has answered, `invalid` past the file's end or outside 250 to 4000 |
| | `close {player}` | answers `null`, also for a player already gone |
| errors | `PlatformException.code` | `unreadable`, `unsupported`, `invalid`, `busy`, `closed`, `playback`; whatever comes with the code is dropped |
| event channel `lalia/player/events` | `{event, player, revision, position_ms, at_us, rate_milli, playing}` | `event` is `aligned`, `position`, `stalled`, `resumed` or `ended`; `revision` is the newest target taken; `position_ms` is where the player is, not where it was asked to be; `at_us` is `CLOCK_MONOTONIC` in microseconds |
| | `{event: error, player, revision, kind}` | the player is gone |

The store listens to the events from its start until the window closes,
whether or not there is a player: the runner opens nothing for nobody,
closes every player when nobody listens, and keeps nothing said to
nobody. An event this version does not know is heard as no more than
that its player said something (of no player, it is ignored); one with a
value of the wrong type is a failure of the player. A runner without a
player (an older one, or the web) answers no method at all: that is "No
player on this device yet", as it read before there could be one, and
not an error.

**One clock.** `Store.now` is the clock for the room's playhead and for
what a player says. Its origin is read once from `Timeline.now` of
`dart:developer`, which in the Dart VM is `Timeline_getTraceClock` =
`OS::GetCurrentMonotonicMicros()` (`runtime/lib/timeline.cc`), on Linux
`clock_gettime(CLOCK_MONOTONIC)` (`runtime/vm/os_linux.cc`): the clock
and origin of the runner's `g_get_monotonic_time`. A `Stopwatch`, which
runs on the same clock from its own start, carries it forward. That the
two share an origin is not assumed: if a player says something at a
moment that has not come yet, or from before the store started, its
clock is taken not to be ours for the rest of the session
(`PlayerUi.foreign`), and from then on its moments are only compared
with each other, never with `Store.now` (see Drift). Tests give the
store a clock of their own.

**Targets.** `desiredTarget(basis, nowMs)` is where the player belongs:
where `doc/watch.md` projects the group from the last sample
(`min(duration, position + floor(elapsed × rate / 1000))`, the rate
within 250 to 4000), or standing where "Pause for me" left it, and
never past the end of the file the player actually has. Pause for me
is a target with `playing: false`; the room is told nothing by the
player. A new target, with a new revision, is given when the player
opens; when the core asks anew to be told (below); when the room has a
new `target` of its own, which is every seek however short; when what
the player should be doing changed (playing or not, the speed, a
position while paused); and when the room now puts a playing group
250 ms or more from where the sample the last target was made from
does. A snapshot about something else gives none. No target is sent
while an `open` is unanswered.

**Drift.** `doc/watch.md` has it so:

> For a following player, align on a new target and apply play, pause
> and rate changes immediately. On subsequent player position or
> buffering-end events compare the actual position with the current
> projection. As a starting threshold, correct drift of **250 ms or
> more** with a local player seek, never a group `seek`. Avoid repeated
> seeks while one is in flight. This is a client policy, not a protocol
> tolerance. Keep `position_ms` fixed when `paused_here`; never start a
> player in preview.

Here drift is judged only when a `position` (or `resumed`) arrives for
the newest target, after that target's `aligned`, and never from
`aligned` itself or from silence. The first such event after `aligned`
is not judged; it marks the moment. A player that has just begun to
play may still be starting its sound and trail the clock by that much.
From the second on, the position said is compared with the projection
at the event's `at_us`: 250 ms or more either way gives one new target,
less gives none. After a correction the same holds again: the next
`aligned`, one event to mark, then judging. The new target of a playing
group is aimed ahead by as much as the player was found behind (summed
over corrections, 2 s at most), so that a correction is not undone by
the same late start that caused it. Nothing is judged between `stalled`
and `resumed`, and what is said of an older revision, or by a player
that is closed, is ignored entirely. The speed is never nudged. On a
clock that is not ours the moment of an event is when the marking event
was heard plus what the player's own clock says has passed since.

**`ready`.** The core asks to be told while its view has a `target`
token and lists `ready`. It is told once for each token of a session,
and only on an `aligned` whose revision is that of the newest target,
given out since the core asked, and by which the player is in place:
it does what the target said (plays, or stands; exactly at the end of
its file, `position_ms` equal to the measured duration, it stands
whatever it was told), and it is within 250 ms of where the room has
the playhead at the moment the event speaks of (`at_us`; the moment it
was heard, on a clock that is not ours), not merely of where it was
sent: a room that plays has moved on while the player sought. A player
that is not in place is said so with "Try again", and is brought there
as any drift is. A file whose measured length differs from the room's
`duration_ms` by 250 ms or more is not the room's media: the core is
told nothing, the room reads "This copy is not the same length as the
video the room is playing.", and nothing is clamped into seeming in
sync; the host's metadata has to be right. The core cannot be told that
a player it was told of is gone, so the room may go on counting this
device as in sync after its player broke or was reloaded: this device
then shows "Syncing", not "In sync", until a player says again that it
is in place. An `error` ends the player it names whatever revision it
carries; every other event counts only with the newest revision. An `aligned` from before a seek, a pause or a new request tells
the core nothing. A target that is never answered tells it nothing
either: the room stays "Syncing" and says so, with no timer anywhere
to call the silence a failure.

**Failures** are said in words, and Leave and "Stop watching here" stay
as they are. `unsupported` reads "This device cannot play this kind of
video."; `unreadable`, said only once the bounded recovery below is
spent where the file came with a stamp, reads "This device could not
read its copy of the video. Try saving it again."; `busy`, `closed`,
`playback` and a file the core will not open read "Not playable on this
device: …"; `invalid` and a kind this version does not know both read
"This device could not play this video.", and neither is shown as it
came. There is one bounded recovery: a player that breaks while playing
loses its picture at once (a texture is a slot the runner uses again),
and a stamped file the runner finds changed (`unreadable`) is no longer
the one the core checked; either way the core is asked for the file
again, with its stamp, and it is opened again, once. After that it says
why and offers manual playback recovery. Nothing is opened in a loop
or without its stamp.

**Opening afresh.** While the player is out of place, the local Play
button can reopen the video (`watch-player-reload`), even if a target
is never answered. On evidence of a problem, not just time passing,
the same button retries (`watch-player-retry`). A private pause takes
precedence: Play first returns to the group. A file
with sound on a device with nothing to play it on (`audio: silent`)
reads "No sound on this device" under the picture; any other word on
sound shows nothing.

**The picture** is `Texture` in its own shape (`width` over `height` of
`open`'s answer) within the 16:9 surface, with the time over its corner
and a spinner while it loads, seeks or waits for data. The surface is
no input with a picture either: Tab reaches it, a click does not take
the keyboard.

**Elsewhere.** Programs the app starts must not inherit
`GST_PLUGIN_PATH`, `GST_PLUGIN_PATH_1_0`, `GST_PLUGIN_SYSTEM_PATH`,
`GST_PLUGIN_SYSTEM_PATH_1_0` or `GST_REGISTRY_1_0`, which the runner
sets for its own player; the code that hands a file to another program
strips them. That is not done here.

**Not verified.** None of this has been run against the runner: the
native player was read (`doc/linux-playback.md` and its sources at
`f86cc4c`, and what its reviews say of later commits), not built, and
everything above is tested against the fake. Not seen: a real picture
or sound, real seek and start-up times (so whether aiming ahead settles
in one correction), `file_stamp` from a real core, and `Timeline.now`
inside a Flutter Linux build; it was measured against `CLOCK_MONOTONIC`
only in the standalone Dart VM and an AOT executable, and the SDK
sources named above were read at the head of its main branch, not at
the pinned version. The web build has no player and was not built.

In the simulation bar, "Mira invites to watch", "Mira joins", "Mira
leaves", "Mira stops watching", "Mira requests control", "Mira grants",
"Connection drops", "Connection stalls", "Connection ready", "Host
ends", "Media ends" and "Advance 10 s" are the simulator's watch
events. Its clock moves only with the last of them.

## Shared notes

The note button in a chat's header opens the notes of that chat in a
dialog: a list, and one note at a time to write in. What is typed goes
to the core piece by piece, and an unfinished piece lies in the store of
the profile until then. `lib/core/note_model.dart` is the text of an
open note, `lib/core/note_desk.dart` the order of drafts, sends and rows,
`lib/ui/notes_screen.dart` the screen and `lib/ui/note_field.dart` its
text field. The states are in the design.

## Running

    flutter run -d linux

On Linux, a plain launch opens the profile in
`$XDG_DATA_HOME/lalia-profiles/default` (normally
`~/.local/share/lalia-profiles/default`), or the one that
`LALIA_V2_PROFILE` names. If it has not joined a network, the window
offers to sign in.

Click an HTTP or HTTPS link to open it in the system handler. Right-click
an address to copy it. The app never asks for the page of a link by itself.

The fonts are in `fonts/` (see `fonts/README.md`). A character that they
lack draws as a box.

## Tests

    tool/test

`tool/test` is `flutter test` with `libgcc_s` on the library path, which
the Hegel engine needs under a Guix-provided Flutter.

Run **one Flutter command at a time per checkout**. Flutter 3.41.4
copies Linux native assets in place. A second test or build can overwrite
`libhegel.so` while the first test has it mapped and crash `flutter_tester`.
`tool/test`, `tool/linux-test` and the repository's `tool/linux-build`
take the same advisory lock on the `app` directory. From `app/`, use
`flock . flutter test …` or `flock . flutter build …` for direct
invocations. Use separate checkouts for concurrent Flutter commands.

- `protocol_test.dart` — what the app accepts as a snapshot, full or
  windowed, and the lines it sends for history.
- `history_test.dart` — the cache of windowed history
  (`lib/core/history.dart`) against the full view of the same machine:
  what it holds is true, nothing unfinished or in the window is
  missing, no gap is shown as continuous, paging back reaches the start, and
  a lost answer or a core started again asks for a new subscription.
- `notes_test.dart` — what changed between two texts of a note, and
  the caret after a change.
- `note_model_test.dart` — random typing, answers, refusals, crashes and
  other people's words against the text of an open note.
- `note_field_test.dart` — its text field, with input methods.
- `keyboard_test.dart` — focus changes with and without a tap, and
  typing between frames.
- `model_test.dart` — random events against the window state machine,
  with the core's answers delayed and replayed, plus each "Check" from
  the interaction reference and each row of N02 (stacks) and N03
  (spaces). `support/invariants.dart` states what must hold of the
  layout after every event.
- `watch_test.dart` — the room's view for any room a core could show,
  known to this version or not: buttons only from `controls`, a state
  always said, the playhead within the media and never backwards; the
  rule for replacing the playhead's sample; and, with the store on the
  reference core, random presses, keys and simulated events: nothing
  offered is refused, the chip is there exactly while a room is, opening
  and closing the panel change nothing, and no draft is touched.
- `player_test.dart` — the player's machine against a pipeline that
  answers as the runner does, under random rooms, clock, answers and
  events that come late, twice and out of order: `ready` only on the
  newest target's `aligned` and once, every target where the room has
  the player then, drift corrected from 250 ms and not below, nothing
  said to or heard from a closed player, one player at a time, the path
  nowhere but in `open`; a paused preview handed to its own room only
  after confirmation; and the store carrying it out.
- `host_test.dart` — from the card through verification and confirmation
  to the room, cancellation, competing commands and stale or failed opens.
- `player_channel_test.dart` — the channels as the boundary has them,
  every refusal, a runner without a player, events of every kind.
- `player_room_test.dart` — the picture's shape in windows of three
  widths at twice the text size, and that typing stays in the composer
  whatever the player does.
- `keys_test.dart` — what each window-level shortcut means, and which
  key presses are left to whatever has focus.
- `widget_test.dart`, `ux_property_test.dart` — the widgets, by example
  and under random clicks, keys, typing, dragging and resizing.
  `checkScreen` in `support/app.dart` states what the screen must show
  for a given state.
- `stack_test.dart`, `space_test.dart` — each row and "Check" of N02 and
  N03 in the window, with keys, clicks and drags, and that nothing
  overflows from 320 to 1600 px wide.
- `ident_test.dart` — every name on screen means one thing, whatever
  characters the ids hold.
- `fonts_test.dart` — every font the theme names is bundled, and so is
  one for every character on screen; the other widget tests check the
  second at each step.

Property tests use Hegel through `package:hegeltest_flutter`, a
third-party binding that bundles a prebuilt engine.

`tool/linux-test [flutter test flags]` builds the desktop app and runs
`integration_test/` inside its window. It needs the development shell
(`manifest.scm` and `desktop.scm`), a display, and the cargo binaries
already built, which the build bundles beside the app; see the
repository README. It ignores `LALIA_CORE` and `LALIA_STATE`.

- `app_test.dart` — a message typed in the window, through the bundled
  simulator.

## Semantics identifiers

Stable names for tests and assistive tools. `<chat>` is a chat id such as
`#dev`; `<msg>` is a message id. Ids are opaque, so inside an id a colon
is written `%3A` and a percent sign `%25` (`ident` in `lib/ui/ident.dart`):
message `peer:m1` in `#dev` is `msg:#dev:peer%3Am1`. Different ids then
never share a name, and an id with neither character is spelled as it is.

| Identifier | What |
| --- | --- |
| `sidebar`, `presence`, `status` | regions; `presence` is the sidebar's "Chat online" line, `status` the title-bar message |
| `find`, `all-channels` | sidebar buttons that open the picker: the "Find channel or person…" field and "All channels…" |
| `chat:<chat>` | sidebar row (button, selected when active; label includes send failures, drafts, dimming, and muted status or unread count as applicable) |
| `channel-options:<chat>` | personal mute and dim menu beside a channel in the picker |
| `chat-font` | chat typeface menu in the sidebar |
| `quiet`, `archived` | the lines that fold the quiet and the archived channels (the label says how many, and the unread count that is hidden) |
| `space` | the title bar's name for the space on screen, if named |
| `activity:<chat>` | title-bar button for a conversation with unread messages in another space; goes there (label carries the count and the space) |
| `pane:<chat>` | an open conversation that is on screen |
| `pane-actions:<chat>` | “More actions” for the header commands that don't fit beside the name; those commands keep their identifiers in the menu |
| `calendar:<chat>` | the active chat's Calendar command |
| `event:<chat>:<organizer>:<id>` | an event in that chat, keyed by organizer and occurrence |
| `divider:<chat>` | the divider under that conversation in a stack (adjustable; value is its lines of log) |
| `destination:<chat>` | the active chat's destination and conversation picker |
| `compose:<chat>` | the shared input addressed to that chat |
| `send:<chat>` | send or run the command in that input |
| `quote:<chat>` | the reply being composed |
| `drafts:<chat>` | other unsent drafts and the first one's text |
| `next-draft:<chat>` | cycle drafts, preserving each reply and selection |
| `copy-draft:<chat>` | copy the next draft without switching |
| `latest:<chat>` | "N new messages" / "Jump to latest" |
| `msg:<chat>:<msg>` | a message line |
| `preview:<chat>:<msg>` | the linked page’s title and description |
| `delivery:<chat>:<msg>` | its delivery label |
| `actions:<chat>:<msg>` | its react/reply menu |
| `excerpt:<chat>:<msg>` | a reply's excerpt of the message it answers; jumps there |
| `reaction:<chat>:<msg>:<emoji>` | a reaction chip |
| `dialog` | the open dialog; `overview:<chat>`, `picker-query`, `picker:<chat>` inside |
| `licenses` | “Licenses and source” in Settings and on the pairing screen |
| `account` | sidebar button that opens the account screen (label says "not registered" when so); absent without a registration service |
| `account-begin`, `account-check`, `account-cancel`, `account-submit` | the account screen's buttons |
| `account-code` | its code field |
| `account-error`, `account-dismiss` | the remembered failure and the button that lets it go |
| `overview`, `peek:<chat>` | the grid button and the button for an off-screen neighbour |
| `space:<n>` | in Overview, the row of the n-th space from the top (label carries its name, "on screen" and "activity"); the empty row appears only with multiple spaces |
| `space-name:<n>` | its label, a text field that names it |
| `overview-column:<chat>` | in Overview, the grip of the column whose top item is `<chat>`; drag it to another column or row |
| `move:<chat>` | that column's "Move column" menu |
| `new-note` | in the notes of a chat, the button for a new one |
| `note-entry:<id>` | a note in the list |
| `note-text` | the text field of the open note |
| `file:<chat>:<sender>:<id>` | the card of a shared file, at its post; its key is the card's in `files[]` |
| `file-action:<op>:<chat>:<sender>:<id>` | a button of the card: one for each of the core's `controls` (`download`, `cancel`, `open`, `export`, `verify`, `approve`, `revoke`, `expire`) and for nothing else; `open` only beside `export` |
| `file-watch:<chat>:<sender>:<id>`, `shared-watch:<chat>:<sender>:<id>` | open a local preview from the card or Shared files |
| `host-title`, `host-chat`, `host-length`, `host-note`, `host-cancel`, `host-confirm` | the confirmation dialog for hosting a file |
| `file-progress:<chat>:<sender>:<id>` | its progress bar; the value is the whole percent that is here |
| `files:<chat>` | the header's "Shared files" button, there when the chat has a file or the core reports a catalog or catalog error |
| `catalog:<chat>` | browse the paired catalog from Shared files, marked when the chat has an unpublished draft |
| `shared-file:<chat>:<sender>:<id>` | in the "Shared files" dialog, a file's card again, with `shared-file-action:<op>:…` and `shared-file-progress:…` as in the chat |
| `shared-file-from:<chat>:<sender>:<id>` | under it, whose it is, and that it has no post if it has none |
| `file-view:<chat>:<sender>:<id>` | its "View in #chat": closes the dialog and brings the card into view |
| `file-notice` | in that dialog, what the core says is wrong with files as things stand |
| `file-export-path`, `file-export-save` | with a paired core, where to save a copy; under the field `file-export-problem`, why the path cannot be sent, or `file-export-shown`, the path as it will be; once sent, `file-export-working` and `file-export-stop`, and after a refusal `file-export-refused` |
| `attach:<chat>` | in the composer, the way to share a file of this device, in the chats the core takes one in |
| `file-offer-notice` | over the active pane's composer, that no file can be shared from this device, while the core lists no chat for it and says what is wrong |
| `file-offer-path`, `file-offer-problem`, `file-offer-shown`, `file-offer-save` | with a paired core, which file to share; once sent, `file-offer-working` and `file-offer-stop`, and after a refusal `file-offer-refused` |
| `file-work:<chat>` | over the composer, the file the core is reading to offer it, with `file-work-progress:<chat>` and `file-work-stop:<chat>` |
| `sim:<name>` | simulation controls: `online`, `dm`, `hidden`, `two`, `link`, `react`, `note`, `timeout`, `confirm`, `history`; `account-confirm` and `account-error` on the account screen; for files `file` (Mira offers `case.zip` in `#dev`, or shows it again), `file-step` (8 MB more), `file-finish`, `file-lost` and `file-back` (the source), and for a file of one's own `file-share` (offers `notes.zip` to Mira in `#dev`, or shows it again), `file-kept-step` (Mira has saved 8 MB more), `file-kept` and `file-refused`; for watching `watch-offer`, `watch-join`, `watch-leave`, `watch-request`, `watch-grant`, `watch-drop`, `watch-end`, `watch-finish`, `watch-advance`, `watch-escape`, `watch-stall`, `watch-ready` |
| `watch-open:<chat>`, `watch-open` | "Watch together" in the active conversation's header, and in the sidebar's foot |
| `watch` | the room's panel; `watch-status`, `watch-banner`, `watch-surface`, `watch-seek` and `watch-member:<id>` inside; of the player `watch-player` (what it says in place of a picture), `watch-player-sound`, `watch-player-reload`, `watch-player-retry` and `watch-fetch` |
| `watch-action:<op>` | a button of the room or of an invitation, by the action of `doc/watch.md` it sends (`join`, `leave`, `pause_for_me`, …); `close` returns to the chat |
| `watch-title:<media>`, `watch-hint` | a simulator title to choose from; on a real core, how to choose a file |
| `watch-invite:<chat>` | the invitation shown in that conversation |
| `watch-chip` | the room in the title bar (label carries its title and state) |
| `watch-error`, `watch-dismiss` | the remembered refusal and the button that lets it go |
