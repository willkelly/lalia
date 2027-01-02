# Voice calls

Reviewed design, 2026-12-14. These are intended behaviours and release
tests. The [native platform plan](platforms.md) puts Linux first. Every
native client speaks the same protocol and uses the same mixing rules.

## Joining and leaving

Voice belongs to a chat: General, a channel or a private chat. Join it in
the chat's header or under **Voice**, which shows who is there before I
join. Voice stands above the chats in their list and stays when they
scroll. It takes a third of the list at most and then scrolls by itself.
A folded list, or the button of a hidden one, shows how many people are in
voice, in the accent colour while I am. Nobody is rung. Beside **Join**
stands what my microphone does then, and I am in one place at a time. The bar at the
bottom stays while I move between chats. It shows the place, my
microphone, the sound, mute and leave, the people with a volume for each,
and **Audio** to change devices on Linux.

There is no automatic unmute: not on a route change nor on a press that
began before. Nothing brings me back into voice by itself, neither a
restart nor waking up. No sound, transcription or notice of voice goes
into history, archives, logs or diagnostics.

### The screens on the new core

The core decides and tells everything in one frame: my part, the people of
each place and the newest notice. The app keeps only what no core can
know: which press is down, and which notice was shown. In particular it
shows my microphone only from the frame, never from what was pressed.
`app/lib/ui/voice_model.dart` holds the rules, `app/test/voice_test.dart`
draws histories of them. This table is the screen's part of table 2.5 of
the design of live sessions.

| State or event | On the screen | What the app does |
| --- | --- | --- |
| Not in voice | Join in the header and in each place in the sidebar | |
| The channel is archived | No Join, also into the room of a film there. Whoever is in it stays, and can leave | Nothing: a device that does not know of it yet may still join |
| Join pressed, no frame yet | Nothing changes | Asks once per press. The core takes a second one for the same place as nothing |
| Join asked for a device that is no member's, as a bridge | It has no screen. The others do not see or hear it, also if it says that it joined | The core refuses it like a chat that I may not write in: "no access" |
| Joined, sound starting | The bar with the state of the microphone (see "Three ways to talk") and "Starting sound…" | Tells the runner the session and join numbers so it can take the two lines once |
| Joining a second place while in one | The old place until the frame says otherwise | The core leaves the first. A key held down is let go: a press belongs to the join it was made in |
| Microphone closed | "You are muted", a crossed microphone on **Unmute** | |
| Microphone starting: its stream is asked for or open, and no sound has come yet, or its source sleeps | "Mic starting", three dots on **Mute** | Nothing. There is no limit in time. Mute closes it |
| Microphone open: sound has arrived | "Listening, not sending", or "Sending" while sound leaves (see "Three ways to talk") | |
| Nobody hears me, and I did not choose it | What is wrong, instead of "You are muted" (see "Three ways to talk") | The button stays in reach and tries again |
| Listen only | "Listen only" | The same |
| No sound device, or the sound worker ends | Not in voice, and a notice | The runner ends both lines when the worker returns. That is how the core learns of it |
| The node's network connection closes by itself | Not in voice, and "The connection was lost, so you left voice." | The core leaves at once, with this reason. The node opens another endpoint by itself, and until I join again I am in no place |
| Sound lost and back (speaker unplugged) | "Starting sound…" in the same place. The microphone is closed for as long | Nothing. The join and its lines stay, a held key stays held, and the microphone opens again with the sound |
| Sound lost, and the system has no speaker that opens | "No speaker right now. You can choose one under Audio." instead of "Starting sound…". It goes when a speaker plays | Nothing. The worker opens the next speaker that the system names, or the one that I choose |
| Every link lost | "Waiting for others" in the same place | Nothing. The people come back with the links |
| Leave pressed | The bar until the frame says I am out | Asks once per press |
| Volume of a person moved | The slider follows the hand, then the frame | Asks for each step. The core keeps the newest one |
| **Apply and mute** in Audio | The list of devices closes. "Hold F9 to talk" and "Starting sound…" when the frame says so | Asks the worker, bound to the join and the list. It ends the sound of this join for a moment, which mutes me. See "Local audio route" |
| Talk key or button down | Whatever the frame says of the microphone | `do_talk` with the number of the join on the screen, once. The core opens the microphone only in that join: right after a click on another place the bar still shows the old one, and others would hear me than those I see. Repeats and a second press do nothing |
| Talk key down in another window, then this one gets the focus | "Hold F9 to talk" | Nothing. It takes a new press here |
| Talk key still down, but the microphone is closed: it failed, or somebody muted me | "Hold F9 to talk" or what is wrong, and the button offers "Hold to talk" again | Nothing. Talking again takes a new press |
| Key or button up, Escape, window loses focus, another join, voice ends | Whatever the frame says of the microphone | `do_hush`, always and once per press |
| Notice | Its words until dismissed or until I do something else in voice | Shown once by its number, also if a later frame repeats it |
| Chats stopped, voice goes on | The bar as before, no joining | An open microphone must stay visible and closable |
| A call to the core failed | The bar as the last frame says, and "That did not reach voice. Try again." | Everything else of the same step still happens. Closing goes on |
| The core dies of a fault, also while I hold the key | No voice bar, and "Lalia has to be started again." from the app. No "Try again" | The lines of the sound worker end, and the microphone closes. Every later call is refused |
| Reading voice failed | "Voice has stopped working. You are not in voice." and **Try again** | Lets go of the key, leaves, and reads again when asked |
| No sound worker for this system (all but Linux) | Who is there, and "This version of Lalia cannot do voice yet." No joining | |
| A Linux build without the sound worker | Joining is offered until it is tried. Then the same as above, with the sentence as the notice too, instead of "The sound stopped" | The runner has no voice channel, so the app refuses the lines and the core ends the join |
| Session closed | No bar | Lets go of the key |
| App closing | The bar until the drafts are saved, then closes | Waits for the drafts first, since saving can fail and keep the window. Then leaves. The runner ends the worker |
| Computer slept | Not in voice after waking, also if I had just clicked to join | Nothing. The core compares two clocks when told of a wake and before any sound goes out or in |

A click can wait in the core while the computer goes to sleep. After
waking, what would open something is dropped, because nobody expects it
any more. What only makes things quieter, or is a setting, still counts.

| Click | From before a sleep |
| --- | --- |
| Join | Dropped |
| Talk | Dropped |
| Unmute | Dropped |
| Share a screen | Dropped |
| Watch | Dropped |
| Hush | Counts |
| Mute | Counts |
| Leave | Counts |
| Stop sharing | Counts |
| Stop watching | Counts |
| Volume | Counts, it is a setting |

A screen chosen in the desktop's dialog before a sleep is not shown after
it either, as the sleep ends the call and the share with it.

### Sleep on Windows and Mac

The core uses the same rule
for a call and for watching together. A film playing alone needs the
runner's own notice before sleep.

| What happens | What the core sees |
| --- | --- |
| First reading, even after earlier sleeps | Time since boot less time awake. This is the starting value |
| Time passes awake, the screen locks, or the time of day changes | No sleep. Neither clock follows the time of day |
| The thread stops between readings, or an older reading finishes last | Read the clock that includes sleep first, so waiting can only lower the difference. Keep the largest difference seen |
| Sleep, with no notice | The next event sees the increase. More than one second since the last sleep counted ends the join before handling the event. Exactly one second does not |
| Wake notice, even before the first poll of a wait | End every outstanding wait. Arm the next wait before checking the clocks |
| A second notice for the same sleep, or a notice without sleep | Check again. Leave a fresh join alone |
| A wait is dropped, or begins after a notice | No old notice carries over. Other waits go on |
| The system refuses notices | Warn. The clocks keep guarding each event; an idle call may show the change only then |

### Removing and moving others

Designed, not built. The owner decided on 2026-12-23 that anybody may
remove anybody from voice or drag them to another voice chat. The core's
part is the table "Removing and moving others" in 2.3 of
`design/live-sessions.md`. What a person sees and does:

| State or event | On the screen | What the app does |
| --- | --- | --- |
| Right click, long press or the menu key on somebody in a list of voice, also of a call that I am not in | A menu: **Remove from voice chat**, then **Move to** with every chat where I may join, without the one they are in and without rooms of films | Nothing yet |
| My own line | No menu. I have **Leave** and **Join** | |
| Two devices of one person | Each line has its own menu | The request names the join of that line |
| A chat that they cannot see | It stands in the menu, cannot be chosen, and says "Ada cannot see Games" | The core says for each person where they may join. The app never guesses |
| **Remove from voice chat** or a chat chosen | The menu closes. The list as before, until the frame shows them elsewhere | Asks once, with their join. Never says that it worked |
| Somebody dragged over a chat in the sidebar or its box under **Voice** | The chat is marked when it takes them. Else the pointer says no, and beside it stands why | Nothing |
| Dropped there | As when chosen in the menu | The same |
| Dropped anywhere else, Escape, or they leave voice during the drag | As before the drag | Nothing |
| They join another place while the menu is open or during the drag | The menu closes, the drag ends | Nothing. A request for the old join would find nobody anyway |
| No answer: an older version, no link, their right has just changed | They still stand where they are | Nothing. There is no waiting, so nothing can hang |
| Voice failed, the chats stopped, or no sound worker | No menu and no drag | |
| Somebody removes me | Not in voice, "Ada removed you from voice." until dismissed | As with leaving: lets go of the key |
| Somebody moves me | The bar with the new place, "Ada moved you to Games." until dismissed, and a sound | As with joining: a held key is let go. The way to talk and a mute stay |
| I am moved a second time before I dismissed that | The newest notice | |
| I am moved while another window has the focus | The same. The sound is the sign | |

Each deed and each notice is a gesture of the shared history of the
screens, on both devices, beside joining and leaving. Always true there:
the list, the bar and the core name the same place, and nobody is said to
have been moved before the core says so.

### Voice settings and places

The engine's part is in 3.8 of `design/live-sessions.md`.

The owner decided this on 2026-12-23: echo cancellation, every other
effect and positional audio each have a switch of their own, and the
places can be tuned. None of it is in the bar, which only gets the button
**Voice settings**. **Audio** keeps the devices alone. No switch changes
another, and neither a switch nor a drag touches the microphone: a press
goes on through all of it. Only another device still mutes first.

On 2026-12-24 the owner decided that echo removal is experimental and off
until somebody switches it on. A choice already saved stays. The bar no
longer warns whoever uses loudspeakers: it would say so in every call.

| State or event | On the screen | What the app does |
| --- | --- | --- |
| In voice, panel closed | **Voice settings** in the bar | |
| Not in voice | No button. The settings are kept | |
| Panel opened | Switches for echo removal (experimental), automatic volume and positional audio, and **Noise suppression**: **None**, **Simple**, **Strong**. Under echo removal: "Turn this on if others hear themselves. With headphones you don't need it. While it is on, others sound softer when you talk." Below, while positional audio is on: **Places** | Nothing. A key held down stays held |
| The worker has said nothing yet (sound starting) | The switches as they are saved | |
| Switch pressed | What the worker says is in force, so it moves once the worker has done it | Saves it on this device and sends all four together. It works in the middle of a word |
| Two switches pressed before an answer | Each moves with the answer | A press turns what was last asked for, not what is drawn. The later message holds both |
| The worker cannot switch | The switch stays, "Microphone not working" and a notice | The core closes the microphone with a reason |
| The output has one channel | Positional audio stays as it is, with "This output has one channel." | |
| Joined again, or the app started again | The switches as they were left | Sends all four at each join, before the first sound. If the saved ones are read only later, as a press |
| Sound lost and back | As before | The worker keeps them for the join |
| **Places** in the panel | In the same panel, with **Back**: me in the middle, everybody else in this place of voice at theirs, from 90 degrees left to 90 right. Below, each by name with their place in words. An own place says so, and its letters are underlined | Nothing |
| Nobody else here | "Nobody else is here." | |
| Positional audio off | No **Places** in the panel. If the places are open already: the people at theirs, greyed, and "Positional audio is off." They can still be moved | Places are kept and count once it is on |
| Person dragged | They follow the hand, and stay where it left them. The core's answer comes later | Sends each new whole degree. The core keeps the newest |
| Person moved by keys | The same. Arrows 5 degrees, with Shift 1, Home and End to the sides. A press counts from what I asked for last, also before the core has answered | The same |
| The core has not told a place or a volume that I asked for, and tells something else | What I asked for, until a frame has it. If the call failed: as the last frame says | |
| Somebody joins, leaves, or is moved on by the core during a drag | The hand keeps the person it holds | A person who left is let go, and nothing more is sent for them |
| Two people at one place | The second by name stands further in, while there is room. Then the last by name is on top. Each can be reached by keys | |
| **Reset to automatic** on a person | Offered only for an own place | Sends no degrees for that person |
| **Reset all to automatic** | Offered while anybody here has an own place | Also forgets the own places of people who are not here |
| Escape with the panel open | During a press: it ends, and the panel stays. Otherwise the panel closes | |
| A click beside the panel | It closes | Does not end a press |
| **Cancel**, a close button or a click beside any dialog, while I hold the key | It closes, as always | Does not end the press |
| Escape with a dialog open while I hold the key | The dialog stays. The next Escape closes it | Ends the press |
| Window loses the focus | The panel stays | Ends the press and a drag, as everywhere |
| Somebody taken while another window has the focus | As in a window with the focus: they follow the hand until it lets go | The same as with it |
| Voice ends, or I join elsewhere | The panel closes | A drag ends |
| Anything of the bar is open, in any window | It stands above the bar and covers nothing of it, also when a notice makes the bar higher | |

### Three ways to talk

The engine's part is in 3.10 of `design/live-sessions.md`.

The owner decided on 2026-12-23 that holding a key is one way of three
and not required, and that a new person starts with "When I speak". The
choice "Hold a key", "When I speak" or "Always on" is in **Voice
settings**, above the switches. On the same day the owner decided how a
call begins: one click and I am in, with the microphone as the way to talk
says. The way is one choice for all chats, wherever it was changed. The
core keeps it on this device like a volume, and with it whether I muted
myself. It names both in every frame, also outside a call, because they
say what the next join does.

For the core and for the others my microphone is closed, starting or open.
Whether an open one sends right now is said by the sound worker, which
counts the packets that really go out. It says "sending" before the first
one leaves. The bar has a word and a sign of its own for each state, so
that none is told by colour alone.

| Microphone in the frame | The worker says | Word | Sign | The one button for it |
| --- | --- | --- | --- | --- |
| Closed, by me or by somebody else | | "You are muted" | A crossed microphone | **Unmute** |
| Closed, "Hold a key" without a press | | "Hold F9 to talk" | A crossed microphone | None, see below |
| Closed, and the worker's list has no microphone | | "No microphone" | A crossed microphone | The same words. It tries again |
| Closed, the desktop refused it | | "Microphone not allowed" | A crossed microphone | The same words. It tries again |
| Closed, it failed for another reason | | "Microphone not working" | A crossed microphone | The same words. It tries again |
| Starting | | "Mic starting, not sending" | Three dots | **Mute** |
| Open | Nothing yet, or not sending | "Listening, not sending" | An ear | **Mute** |
| Open | Sending | "Sending" | A microphone, filled | **Mute** |

With "Hold a key" the talk button is the only one for the microphone, in
every state, and the sign beside it is none: nothing but holding opens the
microphone. A button that opens it with one click would leave it open with
nobody holding it, also in another window. A new press tries a microphone
that failed again.

A report for an earlier opening of the microphone counts for nothing. The
rule that every test checks: when sound leaves, the screen says "Sending".
The worker tells its signs only when they change, so the bar asks for the
present ones when it appears.

#### The icons at a name

The owner decided this on 2026-12-23. In every list of people in voice,
mine included, icons say who talks, is muted, streams and is heard over a
relay. Each has a place of its own at the end of the line, so a name never
moves. They differ in shape, and each has its name as a tooltip and for
screen readers.
`voiceSigns` in `app/lib/ui/voice_model.dart` gives the set. The list draws
what is in it and knows no rule. There is no Deafen: the owner dropped it.

| Fact | True when | Icon |
| --- | --- | --- |
| Talking | Packets of theirs arrive. For me: the worker sends | Sound waves |
| Muted | Nobody hears them until they do something about it: they or somebody else muted them, or their microphone is missing, not allowed or broken. A mute does not count in "Hold a key", where a press opens the microphone in spite of it | A crossed microphone |
| Over a relay | Their sound does not come directly. Never at my own name | A radio mast |
| Shares a screen | They offer pictures. Always false until screen sharing is merged | A screen with an arrow |

| Together | |
| --- | --- |
| None | They listen, or hold a key to talk and do not press it |
| My own line, when I did not choose it | No icon but words: "No microphone", "Microphone not allowed", "Microphone not working" |
| Shares a screen, or over a relay, with any of the others | Yes |
| Talking and muted, another person | Never. Their word counts, although the last packets may still arrive |
| Talking and muted, I | Never. What the worker sends counts, since sound leaves |

My own line in the list also has words when something is wrong with my
microphone.

A join can open the microphone, so it is said before the click what it will
do. The click is the consent. The words are the same for every chat, so the
list has them once, under "Voice", and each **Join** as a tooltip and for
screen readers. They do not come and go with the pointer, because the list
would move under it. In a call only the tooltip is left: above the list the
words would seem to be about the call I am in. The button at the top of a
chat has them as its tooltip. Only a call looks for microphones. After
leaving, the next **Join** warns that a microphone may open again: a
headset may have been plugged in. The hint never prevents joining.

| The next join | Words |
| --- | --- |
| The current call's device list found no microphone, in every way | "No microphone found: you can listen." |
| Before the first list or after a failed look, When I speak or Always on | "If you have a microphone, it turns on." followed by when it sends, as below. A mute still says "You join muted." |
| Before the first list or after a failed look, Hold a key | "If you have a microphone, hold F9 to talk." |
| When I speak | "You join with your microphone on. It sends when you speak." |
| Always on | "You join with your microphone on. It sends all the time." |
| Hold a key | "Your microphone is on only while you hold F9." |
| I muted myself before, in the other two ways | "You join muted." |

| State or event | On the screen | What the app does |
| --- | --- | --- |
| New person, first join | "Mic starting, not sending", then "Listening, not sending" | Nothing. The core opens the microphone with the join |
| Hold a key | The bar has the talk button, and no **Mute** or **Unmute** | As in the first table |
| When I speak, or always on | No talk button. **Mute** or **Unmute** beside the state | |
| Another way chosen, in a call or not | The choice moves with the frame, and so do the words about joining | Asks once. A press ends first |
| Another way chosen while muted | "You are muted" | The core keeps me muted, and only **Unmute** opens the microphone |
| "Hold a key" chosen while muted, or a join with it after a mute | "Hold F9 to talk", and no word of the mute | Nothing. The core keeps the mute quietly. Holding the key talks all the same and does not end it |
| Back from "Hold a key" to another way after that | "You are muted" again | Nothing. The mute counts again until **Unmute** |
| Talk key pressed in the two new ways | Nothing changes | Nothing. The core takes a press only in "Hold a key" |
| **Voice settings → Push to talk** during a call | The key works while Lalia is in front. **Change key** also explains how to use a mouse button. | Ends any current press before changing the key |
| **Use in other apps** on GNOME or niri with the GNOME portal | Explains the two-minute limit, that the desktop takes the key from other apps and, if needed, that Lalia will add itself to the app menu | Adds the disclosed menu entry, waits for the microphone to close and asks the desktop for the shortcut |
| The desktop grants a single safe key | Names the actual key, even if the desktop kept another one. “Nobody hears this.” Then “Good, let go.” | The first hold is silent. After at least 600 ms, release saves the key and checks the saved shortcut before arming it |
| Close the menu, leave, move or change mode during setup | The test ends | Ignores late grants and releases |
| The desktop refuses or saving fails | The reason and the local key | No global shortcut starts |
| “F9 works in other apps too.” | **Turn off for this call** on the bar. **Change key → Use in Lalia only** in Voice settings for later calls too | Each new call checks the exact saved shortcut |
| **Change key** for a saved desktop shortcut | The current key and “Choose the key in your desktop’s window.” | Ends any press, waits for the microphone to close and opens the desktop chooser. Voice settings stay open when focus moves to the chooser |
| The chooser closes without a choice | **Open again**, **Use in Lalia only** or **Cancel** | The desktop can close the window silently. Open again starts a fresh session. Cancel checks the previous key again |
| The desktop returns a key, even the same one | “Now hold F9 for a moment.” “Nobody hears this.” “If the key doesn’t work, choose another one.” **Change key** stays available | Only a fresh press held for at least 600 ms and released saves the key. Checks the saved shortcut again before listening |
| The desktop cannot open a chooser | The reason, **Use in Lalia only** and **Cancel** | On older GNOME desktops, change the shortcut in **GNOME Settings → Apps → Lalia → Global Shortcuts**, then test it again |
| Way changed while the key is held | As the new way says, and the key does nothing more | Lets go first, so no press is left in the core |
| Key goes up after the way was changed | Nothing changes | Its press ended with the change, so there is nothing to end |
| **Mute** | "You are muted" once the frame says so | `do_mute`, on, with the join on the screen. The device is closed |
| **Unmute** | "Mic starting, not sending", then as the way says | `do_mute`, off, with that join, so a late click opens nothing in another call. |
| A join in any chat after I changed the way in another one, also after a restart | As the way chosen last says | Nothing. The core has kept it |
| Next join after I muted myself, also after a restart | At once "You are muted" in the bar and the crossed microphone at my name | Nothing. The core has kept it, and nothing is sent before **Unmute** |
| Moving to another place while muted by me or by somebody else, or with a failed microphone | "You are muted" there too, with the reason | Nothing. A move is no way around a mute |
| Left, then a new join, after somebody muted me or the microphone failed | As the way says | Nothing. That was not my choice for later |
| Window loses focus | A local press ends. A desktop shortcut stays down until release or its two-minute limit | The bar shows the microphone state |
| Escape | The press ends | The bar shows the microphone state |
| Another microphone or speaker | Hold a key: **Apply and mute**. Otherwise **Apply**, and "Mic starting" when the frame says so | As before |
| The system changes the microphone in a call, as when a headset goes away | "Now using *name*" until dismissed or until the next change, and the state of the microphone as the frame and the worker say | Nothing. It takes the name from the worker's list |
| Somebody mutes me | "You are muted" and the notice, in every way | Nothing. Only my own click opens it again |
| The microphone that I chose is gone | "No microphone", and above it "The microphone *name* is not connected. You hear the others, but they cannot hear you. You can choose another one under Audio." | Nothing. The worker's list names it |
| It comes back | Those words go, and the microphone is as the way to talk says | Nothing. It was there when I chose it, so no click is needed |
| A sentence above the state has no room, as with large letters in a small window | The end of the bar: the state, which says it in short, and the buttons. The one about my microphone stands last above them | Scrolling the bar brings the sentence |
| No microphone in this computer | In the call. "No microphone", and above it "No microphone found. You hear the others, but they cannot hear you." Also if I had muted myself | Nothing. The worker's list says whether there is one. Before the list has come, the core's reason counts |
| A microphone comes after that | "You are muted". If I had not muted myself: "There is a microphone now. Unmute to be heard." With "Hold a key" only the first sentence | Nothing. Only my click opens it, since it was not there when I joined |
| The desktop refuses the microphone | The same, with "Your system does not let Lalia use the microphone." | The same. **Unmute** asks again |
| The desktop refuses without saying so | "Mic starting, not sending", for as long as no sound comes | Nothing. Nobody can tell it from a device that sleeps, so the words only say what is true |
| The microphone fails for another reason | The same, with "Your microphone does not work right now." No cause is named, as none is known | The same |
| Computer slept | Not in voice | Nothing. The next join does what its words say |
| Settings open, when I speak, microphone open | One track from 0 to 100: it fills as far as the detector is sure that it hears speech, and the mark on it is where sending starts | Asks the worker for levels while this is on the screen, and stops when it is not |
| The same, microphone closed | The mark, and "The microphone is off." | Nothing. The bar never opens a microphone |
| Mark moved by the hand or by keys | It follows the hand | Saves it with the switches and sends each new step |
| Mark never moved | "Mark: automatic", where the worker says that it stands | Sends no number |
| Mark moved before | "Mark: your own" and **Reset to automatic** | |
| **Reset to automatic** pressed | The mark goes where the worker says | Forgets the number |

Beside every event above, the history of the main screens draws these
three on purpose: mute and then move, a change of way with the key held,
and the headset going away while listening.

The bridge functions run in the caller's order (`#[frb(sync)]`). On the
thread pool a key up could overtake its key down, and the microphone
would stay open.

## Membership and transport

### Installed peer driver

The local `voice` operation takes `seq`, `action`, and the current
`generation` from `voice_call`. Use `dial` with `target` (`#general` or
a verified `@` account), `join` with `root` from `voice_rooms`, `move_here`
with `root` and `target` set to the exact `movable` tenure, or one
of `accept`, `decline`, `mute`, `unmute`, `leave`.
Only `unmute` must also echo the displayed `interval`: the call's
existing listening interval changes on interruption even
when the generation and route name stay the same. Reject a stale press
both in the UI and at the peer before requesting a microphone.
Reject stale generations, unknown actions and unexpected fields before
changing consent. The connected runner's snapshot reports phase,
generation, active root, output readiness and seats. A transport probe
is never a request to join. An announced room is never an invitation.

| Driver input | Transition |
| --- | --- |
| Dial | Allocate independent root and incarnation randomness. For direct calls send one invite per currently eligible addressed device; never repeat on reconnection. For General announce the signed root and digest. |
| Fresh direct invitation | Verify sender on this connection, exact root, audience and current eligibility. Record the root as seen even when busy. Only the local reducer may ring. |
| Accept or join | Sign a fresh request, send to a live issuer, retain its identity. No output until local confirmation. |
| Idle, sibling advertising its live seat | Show `movable` on the room, including a direct room for this account only. Never ring on this announcement. |
| Move here | Require that exact sibling tenure and connection, allocate fresh incarnation and local ordinal, enter Connecting under the ordinary join deadline. Sign the move request only on this local action. No capture or playback. |
| Seated, move request | Require the same verified account, current tenure, matching roster tip and fresh successor fields. Close both gates and end the old generation before signing the retirement. Send it to the requester first, then publish for reconciliation. |
| Moving, retirement | Accept only the pinned predecessor, connection, requested successor fields and roster view while consent is live. Publish both signatures, inherit the position and start listening muted. On cancellation or mismatch never sign acceptance; retirement alone still stops the predecessor. |
| Successor declines before requesting | Send nothing; the predecessor continues the call. |
| Successor cancels, times out, loses the link, crashes or sees a changed roster tip after requesting | Clear pending consent. Even an unrelated roster change invalidates the move. If the predecessor already retired, never reopen its gates automatically. Show “Moved to *device*” there and offer an explicit rejoin. |
| Predecessor withdraws during the move | Withdrawal of that exact tenure ends the successor branch, including a crossing acceptance. Offer a fresh join. |
| Two siblings request the same seat | Serialize at the predecessor. The first authorized move retires the tenure; refuse the second. Reconcile competing completed moves by retirement ID. |
| Split resolves during a move | Recheck the predecessor before retiring. An accepted move inherits the original claim and priority; on displacement close the successor gates and withdraw its exact hidden tenure. |
| Direct peer retiring | Flush its old binding immediately. Wait up to 30 seconds for the successor proof, without extending on duplicates. Withdrawal ends the call immediately. |
| Retired predecessor, no successor yet | Report `moved_to` (device endpoint) and `rejoin` (root) while a different account is reachable in the room and the retired seat has no successor. Allow `join` on that exact root for 30 seconds, including for a direct room. This is a fresh admission, never restoration of the retired seat. |
| New confirmed projection | End a displaced local tenure, flush displaced remote bindings before allocating replacements, and advertise the changed inventory. Keep unrelated ready pairs. |
| Link or grant change | Recheck pending rings, attempts, signed seat eligibility, exchange cursors and all original media permits before any further forwarding. |
| Runner or channel input | Service one event at a time, rotating the first eligible link. Process control effects and encoded frames synchronously under current authority. Never emit a UI snapshot per media packet. |
| Leave or close | Cancel pending requests. Withdraw a current seat if able, flush bindings, close output, and discard active intent. Preserve evidence for reconciliation. |

The peer owns a single monotonic clock for verification, admission,
reconciliation and pair deadlines. The runner applies the local call's
own deadline. Each connection has one index allocator; each advertised
room on it has independent inventory cursors. Superseded connections
cannot contribute input, queued media or consent.

Retain the active root and the most recent General or sibling announcement per
eligible live endpoint. Keep up to 64 additional recently used rooms
for delayed proofs and withdrawals. Forget a discarded room's link
cursors with it, retaining the session's replay filter. Only a fresh
announcement or local intent can reintroduce a forgotten room.
An inactive General room appears in the directory only while a current
eligible seated endpoint advertises it on its live voice link. Keeping
proofs for late reconciliation does not keep an old room on screen.

Each inbound room control needs at most one immediate reply. Before
consuming it, wait for one room slot without touching the eight reserved
readiness slots. Continue servicing datagrams, runner events, other
links and chat. Coalesce a blocked advertisement or refresh per room;
wake on writer capacity and recheck the audience before sending. On
departure publish a final digest even if the immediate withdrawal could
not fit or the remote party had not established its parent proof.

On projection or transport change, compare each local contact with
the currently authenticated link to that seat. Sign a down edge for an
absent link using the last witnessed connection, even after the socket
has gone. Sign an up edge for a new connection. Use the proposal's
implicit contacts while they match. Coalesce parked contact changes,
and resume at the verification meter's next available instant. An
incoming inventory pass with a parked signer continues independently;
request a fresh advertisement when capacity or missing controls arrive.

The peer's room and pair machines are independent of capture permission.
Each transition rechecks the local roster. Unlisted inputs are ignored.

| Machine and state | Event | Next state and effect |
| --- | --- | --- |
| Room absent | eligible start | Coordinating; allocate call, epoch and local seat |
| Room absent | request join | Request live; start 30-second local deadline |
| Request live | cancellation or expiry | Absent; invalidate request and ignore late proposals |
| Request live | countersigned join before deadline | Verify room and admission, sign confirmation, then Following; gossip and offer pairs |
| Room absent | stale countersignature | Remain absent; no confirmation or seat |
| Either role | eligible group join via this member | Below component limit including reservations, no pending proposal for that account: reserve and sign; otherwise refuse visibly |
| Admission pending | confirmation / cancellation or deadline | Gossip completed proof / release pending slot and send pre-signed abandonment; keep existing pairs |
| Abandoned proposal | valid confirmation crosses abandonment | Count confirmed join once; preserve intervening decisions |
| Either role | explicit device replacement | Verify successor and signed retirement together; revoke old bindings before offering new ones |
| Either role | simultaneous seats for one account | Suppress duplicate, revoke its pairs and ask that device to withdraw |
| Either role | new tenure exceeds account meter | Backpressure that account's proofs only, keep revocations flowing |
| Backpressured | capacity available | Resume proof exchange by digest |
| Either role | merge at or above limit | Keep all eligible accounts and existing pairs; close new admissions until below limit |
| Coordinating or following | local leave | Sign own withdrawal; absent locally; successor takes over automatically |
| Either role | authenticated link lost | Sign loss of that edge, gossip; pause its pair only |
| Either role | unseen valid record, including withdrawal or contact change | Union records, revalidate, recompute role and seats, gossip change; preserve unchanged pairs |
| Either role | local roster change | Revalidate all seats and publishers before accepting further changes |
| Any room | self-removal | Absent; invalidate generation and all bindings |
| Pair absent | eligible mutual membership, fresh full link or explicit rejoin | Offered only with current membership and consent; send local ready |
| Offered | matching reciprocal ready | Ready; allow only bound direction and current generation |
| Ready | fresh peer offer | Offered; flush, allocate fresh receive index and echo new offer |
| Ready | local sequence reaches `u32::MAX` | Offered; discard that frame, flush and rebind before starting from zero |
| Any active pair | receive index space exhausted | Absent; flush and disable voice until reconnect |
| Ready or offered | link lost or replaced | Paused; discard queued audio and reset decode |
| Ready or offered | control stream fails or violates framing | Paused; flush and disable voice on this connection |
| Ready or offered | pair authority disagrees | Paused; close both gates, flush and exchange roster controls |
| Paused or absent | pair authority converges on live link | Offered after revalidation and continued consent, with fresh binding |
| Paused | new full link | Offered with fresh index after revalidation |
| Paused or offered | 30 seconds elapsed | Absent; show disconnected, wait for authority convergence, a fresh link event or explicit join |
| Any pair | withdrawal, block, device replacement or call end | Revoked; never reuse this binding |
| Ready | proposed topology unsupported or missing reciprocal consent | Same path; relay signed record only |
| Ready (future negotiated topology) | both endpoints consent and new path ready | Switch this pair's path; keep both seats and discard old path buffers |

### Local audio route

`voice_call.route` describes the confirmed output of this installation.
It is not a room property. No device name, route or choice goes into
signalling, history or another participant's snapshot.

| Runner and peer | Call bar and actions |
| --- | --- |
| Waiting for output, interrupted or ended | Clear the route and `output`. Keep interruption and mute status visible. No Unmute. |
| Current Ready or matching recovery Ready | Set `output` and the route together. Ignore stale generations and recovery tokens. A ready output never grants mic consent. |
| `duplex` | A speaker and a microphone. Allow explicit Unmute when the call permits. |
| `listen_only` | Show “Listen only”. No Unmute. Keep Leave. |
| Output present but missing or unfamiliar route | Show “Audio route unknown”. Withhold new Unmute. Never hide an already confirmed mic or take away Mute and Leave on a mixed snapshot. |

For Linux device selection, keep the default path automatic. **Audio**
opens a local list of outputs and microphones, with the current route
marked. Use the existing Pulse context; listing must not open a recording
stream. Bind a selection to the displayed device and call, not a row index.

| Device event | Transition |
| --- | --- |
| Choose another output | Close capture first, discard old timings and reset processing through the existing loss/revalidation path. Keep places and switches, and resume muted. |
| Choose a microphone | Close any old gate and cancel pending preparation. Open the chosen source when the way to talk asks for a microphone. Never use another one in its place without saying so, and never the microphone of a headset that was not chosen. |
| Stream move, active port change, unplug or server loss | Interrupt the old route and recheck devices. Both choices and the switches stay as they are. What is opened next, the table below says. |
| Device enumeration fails during a choice | Keep the existing interruption and look once more on the same recovery token. If that fails too, close the call. |
| Device enumeration or subscription fails | Close the affected streams and show **Can't read audio devices** until a list has been read again, also when the call could not begin. Recheck the list before reporting any replacement ready. Never use a stale list. |
| List changes while open, call changes or stale completion | Discard invalid choices; refresh the live list or close it with the call. Mute and Leave remain reachable. |

On Linux the existing `lalia/voice` channel connects the call bar to
the audio worker. The peer only needs the resulting loss and Ready
events. The **Audio** panel is inline below the call controls. Use
the worker's current output and selected input (initially system default)
as the initial choices. Keep an edit local until **Apply and mute**. Never
offer a sink's monitor as a microphone.

**The two choices.** Which speaker and which microphone I want are two
choices. Each is a name that the system has for a device, or none, which
means the system's default. Only I change them, one without the other, and
they hold until I do, on this computer, also over a restart of the app. What
becomes of a device changes only what is open now. The main case: the
speaker is a Bluetooth headset with its music sound, the microphone is that
of the laptop. Opening the headset's microphone would turn its sound into
that of a phone call.

| Event | Speaker | Microphone |
| --- | --- | --- |
| I choose only a microphone | Opened again, still the one chosen before or the system's | The chosen one |
| I choose only a speaker | The chosen one | Still the one chosen before or the system's |
| Nothing chosen, and the system's default changes | Follows it | Follows it at the next opening, and at once if it is open. That may be a headset's: nothing else was asked for |
| The chosen device comes with another number, port or form (mono, stereo) under the same name | The same choice, opened again | The same choice, opened again |
| A chosen speaker is gone, or the system refuses to open it | The system's default, with **Selected device unavailable, using system default** | Stays chosen |
| It comes back, or comes in another form after a refusal | Opened again without a click, and the words go | Stays chosen |
| A chosen microphone that is no headset's is gone | Plays on without a break | None is opened. The bar says which one is missing and that another can be chosen under **Audio**, where it stands as "Not connected" |
| A chosen microphone of a headset is gone, as when it runs empty | As the first rows say | The system's default takes over, if that is no other headset's: **Now using** *name*, and the menu says that the chosen one is unavailable. Otherwise none, as in the row above. If the system names no default at all, the first microphone that is no headset's: PipeWire can go on saying `@DEFAULT_SOURCE@` to a program that runs, though it has a default again. While it is in use it is not changed again |
| The chosen microphone comes back | Opened again if the microphone was open or missed | Used again without a click |
| The chosen microphone is there, but the system refuses it or it breaks | Plays on | None is opened, and the bar gives the reason |
| The system's speaker fails while it is opened, and the list of devices has changed since | Tried again on the same recovery token | |
| The same, and the list is the same, at the start of a call | The call closes | |
| The same after a speaker was lost in the call: a headset that changes its form can leave none for a moment | "No speaker right now" until the system's list changes or I choose another one. Then the next one | Closed, or kept as below |

**The speaker goes while the microphone is open.** With the microphone of a
Bluetooth headset this is the normal case: opening it takes the speaker for
music away, and another one for calls comes. So the open microphone stays open
until the core has said whether it still wants one. Nothing that it hears then
is sent or kept, not even the last of it, which the system still has on the way
when the gate opens again.

| Event | Speaker | Microphone |
| --- | --- | --- |
| The speaker in use is lost, changes its form, or gives way to the chosen or next one | Lost to the core, which answers with a recovery | Stays open, the same stream for the system. The press ends inside the worker: gate shut, sound thrown away |
| The core hears of the loss | "Starting sound…" | A held key stays held, "When I speak" and "Always on" stay as they are. The next request comes before the recovery, or none if the key came up meanwhile |
| Recovery with a request | Opened | The open one takes the new number, and says ready again once the speaker runs |
| Recovery without a request | Opened | Closed. The headset may change back then, which is a loss once more, now without a microphone, and rests |
| The speaker is lost again before that | Tried again | Stays open |
| No speaker opens for now | "No speaker right now" | Stays open for the system as long as a held key, "When I speak" or "Always on" wants it, and a headset stays in its form for calls. Nobody hears it |
| The microphone is lost, or another one is to be used, at the same time | Lost to the core | Closed and opened anew after the recovery |
| The connection to the sound server is lost | Lost to the core | The same |
| I choose a device under **Audio** | Lost, chosen | The same. A headset changes twice then, and rests |
| The core opens the gate again | Plays | The sound starts afresh, with new times of both streams. What the microphone gives until the system has answered is thrown away |

**The choices are remembered** on this computer, for all windows and accounts
of this user. They are never synced: another computer has other devices.

| Event | Transition |
| --- | --- |
| I choose a device | Saved at once, so that a crash does not lose it: its name, the words for it in the menu, and whether it is a headset's |
| I choose **System default**, at the speaker or at the microphone | What was saved of that one goes. From now on the call follows the system. This is the way back, also from a chosen device that is gone for good |
| **Audio** opened | The chosen device is marked, not the one in use: a chosen one that is not there stands as "*name* · Not connected". **System default** is marked if nothing was chosen, for the speaker as for the microphone. So the device that the system uses anyway can be chosen too, and is then kept |
| The next call, in any window, also after a restart | Begins with what was chosen last on this computer. A headset's microphone that was not chosen is not opened, not even for the first press |
| Another window chooses during my call | My call stays as it is. My next one begins with it |
| The chosen device is not there when the call begins | As if it had gone during the call, with its saved name in the words |
| Nothing saved, or the file cannot be read or has something else in it | Nothing is chosen. The other choice and the gains count all the same |
| The file cannot be written | The choice holds in this window until the app is closed, and the log says why |

It comes to rest because every new opening needs a change in the system's
list or a click, and what we open or close for a chosen microphone that is no
headset's changes nothing at a headset. Whoever uses the headset for both has
one change of its form when the microphone opens and one when it closes.
A PulseAudio of its own, without PipeWire, names the speaker of a Bluetooth
headset differently in its two forms. There the other form counts as another
device, and the system's default is used.

**The four choices** (echo control, noise suppression, automatic volume,
positional audio) are not part of that choice. They belong to no device, so
they need no Apply, no interruption and no list revision:

| Event | Transition |
| --- | --- |
| Join | Tell the worker the saved choices. The first choices are echo removal off, Strong, automatic volume on and positional audio on. |
| Echo control, noise suppression or automatic volume, microphone closed | Save it with the other choices of this device. The next opening uses it. |
| The same during a press | Save it. Blend the stage in or out during the next 40 ms; keep the stream, the gate, the join and all that the stages have learned. |
| Noise suppression off | The automatic volume raises the room together with a quiet voice, by as much as the voice needs. |
| Positional audio | Everyone glides to their place, or to the middle, in at most 250 ms. Places are kept while it is off. |
| Another output or microphone | The switches stay. An output with one channel puts everyone in the middle. |
| The worker follows | It reports the switches in force. The screen shows those, not the click. |
| Settings read from disk after the join | As a switch, if they differ. |

**Noise suppression.** The selection shows the wish. Only a failure
needs words. A change glides between the sounds
without closing the microphone or ending a press.

| Wish on this device | Strong | Heard | Beside the choice |
| --- | --- | --- | --- |
| None | Idle | None | The voice detector keeps listening. |
| Simple | Idle | Simple | Neither choice starts loading or running Strong. |
| Strong | Loading | Simple | |
| Strong | Runs, waiting for a pause | Simple | |
| Strong | Runs, ready at the first block or after a pause | Strong | |
| Strong | Too slow | Simple immediately | Grey out Strong. “Using Simple. Your computer is too busy for Strong.” **Try again** |
| Strong | Broken | Simple immediately | Grey out Strong. “Using Simple. Strong is not working.” **Try again** |

**Try again** tries Strong once, even with the microphone closed. A new
join tries the saved wish again. Choosing None or Simple ends the warning
and makes Strong selectable again. Other changes never retry it.
Failure and fallback never change the saved wish. In the existing settings,
`suppressNoise: false` wins and means None. Otherwise `strongNoise: false`
means Simple. Without either restriction the wish is Strong.

Subscribe on the worker's Pulse context before inspecting devices.
Identify a device by server index, name and active port within that
context; it has two channels if it has front left and right. Volume,
mute and idle notifications alone do not change that identity. Keep
the list current by event, invalidate it on disconnect and check the
device of the actual stream against it before reporting Ready or
opening capture. A choice is only the name, and it holds across
connections. A change of either selection uses one output interruption, so
even an Unmute already in transit cannot move to the new microphone.
Retain the Pulse connection across an intentional switch.

### Signalling and media

Use authenticated [full member links](contract.md#network-direct-messages)
after controls: both endpoints have verified current grants for this
genesis, with unrestricted network sync. A text-only fallback, restricted
sync permission or withdrawn grant is a safe, limited or removed link.
A critical roster pause means the peer cannot determine current authority;
close all media gates until it can. Probe for capability on unrestricted
full sessions independently of any call or initial roster lag. The probe
and preface carry no call data. No signalling or audio on safe, limited
or removed links. Control goes on a dedicated, ordered reliable stream,
never behind a file transfer or a parked DM. Use bounded messages
(8 KiB), ordinary `requires` and
`extensions` fields, reject unknown requirements before state changes,
and ignore optional additions. No retrying a ring on reconnect.

* The initiator signs a room root with a random 256-bit call ID, initial
  seat, mesh admission limit and scope.
  Advertise a channel room only to eligible members; identify a room by
  original initiator endpoint and call ID, not its title. Concurrent rooms are
  distinct. A direct invitation goes only to the chosen account's active
  devices; the caller commits the first accepted device and cancels
  the others. One seat per stable account. A second device must explicitly
  replace the first; stop the old endpoint before enabling the new one.
  Two partitions can independently confirm joins by different devices
  of one account. A device which has not observed displacement keeps
  working. On displacement close both gates immediately, end local intent
  and withdraw the exact losing tenure even though it is hidden. A
  projection alone never reopens a device. Suppression does not depend
  on the loser staying online to deliver that withdrawal.
* Resolve overlapping claims by originating certified device: the root
  device first, then ascending device ID. A handover inherits the origin
  and its signed departure frontier. Use this priority only to select
  one claim per account; keep the usual position order for election.
  Reprovisioning under a new certificate creates a new priority slot.
  Removal never grants the old certificate a live seat. A reset starts
  a new authority term, independent of the old departure frontier.
* A join commits to the latest verified departures of higher-priority
  origins in its account and term. Use null for none, otherwise a vector
  of withdrawal or retirement IDs in priority order. Above 32 entries
  sign `[count, digest]` instead. Hash `lalia/voice/departures\0`,
  root ID and the concatenated 32-byte IDs with SHA-256. Live issuers
  reconstruct the exact vector locally. Historical readers fetch it in
  pages of 32 under the same cursor as the signed admission. Validate
  count, commitment and terminal availability before replaying roster
  history. Derive ordering and all comparison fields from the proofs.
* Compare prefixes at the first differing priority, with absence below
  presence, then by (ordinal, depth, departure ID) for that origin.
  Per origin keep the maximum (prefix, ordinal, depth, departure ID)
  over signed withdrawals and retirements. Fold from highest priority:
  ignore a stale prefix and include a matching departure. No future
  prefix can enter this fold before the evidence it names.
  The claimed prefix never supplies a verified departure. In particular
  a new H withdrawal citing a missing G departure cannot erase the
  effect of an earlier H withdrawal and revive a crashed L.
  When G defeats H and leaves, H's late withdrawal cannot disturb a
  later join by L that already observed G's departure. Never compare
  different devices' ordinals.
  A mismatched commitment cannot project a seat. Keep the proof for
  reconciliation: a missing departure can arrive later. A stale claim
  cannot match again once a newer departure has been seen. A join
  carrying a forged commitment cannot advance any watermark.
* Thus a competing device can keep talking while partitioned, but may
  lose its seat at reunion even if its rival has already left. Explain
  “Your other device joined during a network split” and offer a fresh
  join with the observed frontier, never automatic microphone access.
* Bind every control and signed record to network genesis, scope (channel
  ID or both stable accounts), call ID, type, issuing device, grant and
  seat incarnation. Validate the live sender against its authenticated
  link and verify each relayed signature independently. A room record
  authorizes **no** audio by itself: each pair must exchange `ready` on
  their own live connection after independent consent to this exact call.
  Per pair: offered → ready only after matching reciprocal `ready` on
  the authenticated link. Bind both grants and seat incarnations, call,
  direction and a digest of the two endpoints' verified scope eligibility.
  Do not bind the global roster tip or the room revision. Invalidate a
  ready proof only on a change to those facts or loss of authority. A
  mismatched pair exchanges roster controls first; never take a remote
  digest as proof. Unrelated roster edits and room additions leave pairs
  ready. A link replacement pauses that pair, drops buffered media and
  requires fresh `ready` and stream identifiers. A withdrawal revokes
  the old binding permanently. A path migration on the same connection
  only updates path limits. One-to-one calls end on either departure.
* Admission is the ID of the verified roster admission for the account;
  a seat incarnation is a fresh random token for each endpoint tenure.
  Each device signs its own join and withdrawal with its certified key.
  A group joiner sends the signed request on its full link to any seated
  member. That member can admit directly, even if the bookkeeper is
  reachable but stalled. Return the countersigned proposal, issuer seat
  proof and reciprocal contact. Only the joiner's **final signature on
  that proposal**, while the original request is live, creates a seat.
  Sign at most one confirmation per request. Duplicate delivery counts
  once. A late proposal cannot leave a ghost seat. If the issuer's signed
  abandonment crosses a confirmation, confirmation wins, even if another
  join used the released slot. Never roll back later admissions.
* **Seat invariant.** Apart from the signed root, a tenure is established
  iff the joiner's signed request and confirmation bind the same valid
  proposal by a member seated and eligible in that proposal's signed
  causal past. Verify signatures, scope, issuer seat proof and both grants
  at the referenced roster frontier. Hold incomplete proofs inert. A seat
  lasts until its own withdrawal, loss of its own grant or eligibility,
  or explicit replacement within that account. Project one device per
  account as below. Election and capacity guide new proposals only.
* A removal ends that member's seat and invalidates decisions whose
  causal past includes the removal. It never invalidates another member's
  confirmed seat, even if the removed member founded the room or admitted
  every other participant. A stale frontier cannot prove wall-clock
  order: treat a join concurrent with removal the same on both sides.
  A partitioned issuer can intentionally continue admitting until it
  learns of removal. Derive eligibility from the entire merged roster
  history: losing and later regaining a grant never revives an old tenure,
  even for a receiver that learns of both changes in a single sync.
  Independently check the joiner's **current** eligibility and every
  live link. Never accept a removed device as a current publisher or
  media endpoint. The same non-cascading rule applies when an issuer
  leaves or loses a device replacement race.
* Recovery revokes that account's pre-reset voice grants, even for a
  surviving device. Pin the latest account reset record ID in each seat's
  signed roster view (the revision ID before the first reset). Routine
  root-key rotations do not change this identity. Concurrent unresolved
  resets grant no authority, following the roster's own rule. On a changed
  identity close gates and show “Rejoin needed after account recovery”.
  A proposal seeing recovery cannot cite the issuer's old tenure. Bind the
  join request to the exact roster tip as well. Require equality with
  the proposal's reconstructed tip: a digest alone cannot prove ancestry.
  Thus a post-reset request cannot be paired with a pre-reset proposal.
  A stale or backdated
  frontier is indistinguishable from a concurrent proposal: preserve
  independently confirmed other seats, subject to the account meter
  and current eligibility. This can occupy capacity, but cannot provide
  a new joiner's consent, ring from an old root, revive the old issuer
  or give it audio.
* Sort by `(join epoch, join revision, stable account, endpoint,
  incarnation)` using the first valid admission in that order. The first
  eligible seat in each connected component keeps its books. Epochs order
  concurrent branches deterministically, **not** chronologically: more
  successions on one side can put its seats later. This affects neither
  speaking rights nor admission validity. Use **signed** contact records:
  each endpoint reports
  its own side of an authenticated link, binding both incarnations, a
  shared fresh connection ID, up/down and a per-side increasing counter.
  Keep only the maximum `(counter, record ID)` per ordered pair of
  incarnations, never per connection ID. An edge requires both
  sides up for the same ID; losing either side suffices to break it.
  Gossip changes across all reachable control links, including alternate
  paths. A missing media pair does not split a connected graph. A new
  join includes its contact with the admitting endpoint. Silence and
  migration on an existing connection are not lost contact.
* On link establishment and unseen changes exchange a digest of the sorted
  signed set, then differing ranges of keys and record hashes, then only
  missing records. Page each inventory, request and reply within 8 KiB
  including framing. Bind cursors to the advertised digest; finish a
  finite pass over that view and coalesce changes into the next pass.
  Run paging on its own lower-priority stream with at most one 8 KiB
  page outstanding per direction, behind ready, revoke and leave. On
  link replacement or a 30-second page deadline discard the cursor and
  outstanding request; resume from a digest on the next link or new
  advertisement. A stalled peer blocks only its own reconciliation.
  Limit contact publication per signer to 32 records/s with a burst of
  64; coalesce to the newest side
  while backpressured. Local gate closure never waits for gossip. Drop a
  superseded contact only after incorporating its maximum. Merge by set
  union plus these maxima. Each receiver meters new tenures per **account**
  across devices, issuers and relays: burst four, replenish four per
  minute on its monotonic clock. Backpressure only that account's new
  proofs; resume by digest on capacity. Never defer a revocation, charge
  a reconnect, or impose a lifetime join quota. A device numbers its own
  tenures monotonically in this call. For each account, signing term and
  certified origin keep the maximum independent admission by (departure
  prefix, originating ordinal, confirmation ID). Include the root as the
  first independent admission. This supersedes the whole older branch,
  even if its successor never withdrew. A higher ordinal with a stale
  prefix cannot supersede a fresher claim. A handover inherits its origin
  and never participates in this comparison. Never compare ordinals
  across devices. Discard retired contact sides. Recheck grants on publication
  and receipt. Reject a removed publisher, including delayed summaries
  after reunion.
  A summary's `(epoch, bookkeeper key, revision)` labels a view, never
  replaces records or proves authority. Start revisions at zero on
  succession with epoch one above the highest observed. A returning
  bookkeeper cannot restore a withdrawn seat.
* An explicit replacement binds the old and new incarnations of the same
  account. The old device closes its gates and signs its retirement naming
  the successor; the new device signs acceptance. The successor inherits
  the original admission position, superseding the predecessor even on
  reunion. For conflicting completed retirements of one incarnation use
  the lowest retirement record ID; revoke the losing branch's bindings
  and show “Call moved to another device” there. Require a fresh join
  if handover cannot complete. Apply retirements before resolving unrelated simultaneous
  seats for one account: keep the highest-priority matching claim, suppress the
  duplicate and ask its device to withdraw. Never auto-unmute.
  A signed withdrawal and retirement of the **same tenure** conflict.
  Withdrawal wins in either delivery order, including over a completed
  move. Keep both proofs with the handover. End that successor branch
  and show “Your other device left this call; rejoin?” there. A later
  retirement of another tenure on a returning device is not a withdrawal
  of the earlier handover: A → B → A → C is valid.
* Each partition continues reachable audio and admits against its own
  component size. Recompute on every merge or split. **Capacity limits
  new joins only.** Concurrent admissions and reunion can exceed it.
  Keep all eligible seats, ready pairs and listener angles; establish
  missing pairs normally. Accept replacements at capacity. If resources
  fail, show the affected links as disconnected, never evict an existing
  participant or pretend everyone hears them.
* Target **16 accounts** including the initiator for the mesh. Measure
  before fixing the shipping limit: 15 decoders per listener and one
  encode per speaker, 480 kbit/s per direction per device at 32 kbit/s
  before headers, relay and control costs. Measure actual uplink, CPU,
  callback headroom and loss on the slowest supported hardware, including
  a reunion above the limit. Allocate new decoder slots off the audio
  thread; do not size the room or mixer permanently to the admission cap.
* Reserve a signed `topologyChange` for a future hosted mixer. Either
  seated endpoint may propose a path for its pair, binding both current
  incarnations, parent path and exact mixer identity. Require both
  endpoints' signed consent to that path. Prefer the lowest record ID
  among concurrent proposals for that parent; endpoints may supersede
  their previous consent explicitly. Other pairs stay on their current
  paths. Unrelated membership changes and partitions do not veto a switch.
  Transfer the signed root, seat proofs, retirements, contact maxima and
  epoch evidence as a self-contained set. Separate each pair's media path
  and binding from its seat. A negotiated cutover would prepare a new
  path before switching, then flush the old path without changing seats.
  Deliver each direction on exactly one path per sample position.
  Overlap at the receiver during cutover and deduplicate on that shared
  position. A listener's mix includes only sources with a mixer path to
  that listener. A combined stream loses local per-person volume and
  individually decoded speaking indicators; disclose this before consent.
  No such switch in this protocol: keep the mesh. Retain authenticated
  unknown records opaquely within the same signed envelope, size and
  issuer limits; include them in digests and relay them without applying
  unknown requirements. A mixer that can hear audio needs explicit trust and consent;
  transport encryption to a server does not provide end-to-end privacy.
* Use Iroh QUIC datagrams on the authenticated pair connection. Its TLS
  protects audio even over a transport relay. Allocate a never-reused,
  receiver-allocated QUIC varint index (shortest encoding) per direction
  on that connection.
  A codec change requires a fresh binding. Pack the destination's index,
  32-bit sequence and one mono Opus packet in
  network byte order. Derive the sample position as sequence × 960;
  rebind before wrap. Recheck on migration; use the smaller of the path
  limit and 1,200 bytes including this header. Refuse unsupported datagrams
  rather than building up a reliable audio backlog. Reject wrong bindings,
  repeated sequences, revoked grants, invalid frame durations and excess
  traffic before decoding. Each binding has a bucket of eight packets
  total, initially full, replenished at 50 packets/s. Rebinding needs
  a fresh reciprocal exchange before the new bucket can be used.
  No wall-clock synchronization or retransmits.
* **Pair handshake.** Each full-link reader accepts one `voice_sync: true`
  subscription. The response stream starts with `lalia/voice` and a NUL,
  followed by big-endian u16-length JSON controls (8 KiB including length).
  The two subscriptions are independent of invitations. Use the TLS
  exporter `EXPORTER-lalia-voice` with the raw 32-byte genesis hash as
  context and 32 bytes of output. Refuse a duplicate subscription on its
  own stream, keeping the first. A missing preface, malformed JSON,
  oversized frame or unsupported requirement ends the voice lane, not
  chat. Ignore optional additions and unknown `op` strings after checking
  the requirements, as for other voice controls above.

  A full connection may arrive before the Linux child has authenticated
  the runner. The session owns one voice lane per connection:

  | Lane | Event | Next state and effect |
  | --- | --- | --- |
  | New full link | runner startup pending | Park at most one incoming subscription; continue normal chat and controls |
  | New or parked | runner authenticated and profile eligible | Opening; after roster sync, send one probe and answer a peer probe |
  | Opening | both prefaces complete on the current connection | Live; keep its index allocator across calls, with media gates closed until mutual readiness |
  | Any | runner unavailable, authority lost, lane failure or link retired | Closed; drop pending subscription and channel, keep unrelated chat traffic independent |
  | Closed | later call or device event | Closed; only a new connection gets a new allocator |

  Without an initial stdin request a parked subscription can wait for
  the connection's lifetime. It owns no audio resources. A local block
  may leave the transport connected; reject that account's room traffic
  before processing invitations, and suppress both directions of media.

  Each side allocates its own **receive** index starting at one. Reserve
  zero, never reset this allocator and disable voice until a new connection
  if all 2⁶²−1 indices are used.
* A `ready` control carries `call` and `commitment` (exactly 64 lowercase
  hex characters each),
  `receive` and optionally `echo` (integers). The commitment is SHA-256
  over `lalia/voice/ready\0opus/48000/mono/960\0`, the exporter output,
  network, genesis, call ID, then `direct\0` or `general\0` followed in
  the latter case by the General conversation ID, then the control sender's
  seat and the receiver's seat. Each seat contributes stable account,
  endpoint, account revision, admission, device, signing key and tenure
  incarnation, in order. Every seat field is exactly 32 raw bytes:
  revision and admission are record IDs and incarnation is the random
  tenure token, not a counter. All other IDs and keys are also raw 32
  bytes; strings are literal ASCII with the indicated NULs.
* The initial offer omits `echo`. Echo each fresh peer index alongside
  one's own. Fresh means strictly above that connection's peer high-water
  mark. Ignore lower indices. An equal index can complete only the current
  exchange: match `(own index echoed, peer index, reverse commitment)`,
  never arrival order. The echo orders the exchange; a sequential index
  is predictable and is not a nonce. A duplicate cannot restart a stream
  or extend the 30-second offer deadline. On expiry become absent, with
  no automatic retry (see the pair table). On a fresh offer while ready,
  or a fresh initial offer while awaiting an echo from a previously seen
  peer index, flush and issue a fresh local index too. Do not reuse either
  index after a pause. A mismatched commitment pauses the pair for roster
  reconciliation.
  A queued render references the binding and the local
  listening interval: a rebind cannot replay it.
* Check authority on each send and receive and before rendering queued
  frames. On removal, revocation, block or critical roster pause, revoke
  affected bindings immediately, clear pending packets and PCM, and
  discard decoder and jitter state. Never drain that audio on reconnect.
  Stop on the local roster event even if the coordinator disagrees. A
  partition can delay learning about removal; never promise retroactive
  erasure of audio someone has already heard.

### Signed room root

Use the existing canonical signed CBOR envelope. `voiceRoot` has fields
`[network, genesis, call, audience, limit, seat, frontier, requires,
extensions]`. Use raw 32-byte IDs, unsigned integers and the standard
requirements array and extensions map. `audience` is `["general",
conversation]` or `["direct", caller, recipient]` with two distinct stable
accounts in those roles. The signing device and initial seat must belong
to the caller, whose stable account is the first ID in a direct audience.
`limit` is 16 or 2 respectively. The initial
`seat` is the seven pair-commitment fields in order, followed by the
device's tenure ordinal, one. There are exactly eight fields. Join epoch
and summary revision are implicitly zero, distinct from the signed
account revision ID.

`frontier` is the sorted, exact roster history frontier witnessed when
signing. Inline 1–64 concurrent heads as a CBOR array. For more heads
sign the 32-byte CBOR byte string (`Roster::tip`) instead, and
retain the frontier separately. Use a matching local roster directly;
otherwise fetch the detached head IDs by that commitment in bounded
inventory pages. Require the reconstructed view's exact frontier and
set commitment to match; apply the roster's existing ID budget. Reject
other types, longer arrays and detached forms for 64 or fewer heads. This
keeps a root within 4,096 signed bytes, leaving room for base64 and
routing in one control. Carry the account revision and device IDs as lookup hints,
never a verification key. Look up the certified key independently and
verify before reconstructing a historical roster view.

| Input | Check | Result |
| --- | --- | --- |
| Local start | Current eligible issuer, correct device key and audience | Sign once with independently random call and incarnation IDs |
| Historical root | Valid signature, exact scope and eligible initial seat at signed frontier | Retain original bytes and record ID as admission evidence; removal ends the founder's own seat per the seat invariant above |
| Unknown frontier | Missing authenticated controls | Hold inert for reconciliation |
| Unknown requirement | Authenticated but not understood | Preserve opaque bytes; no invitation or seat |
| Direct ring | Verified direct root from original caller on a live full link, current unblocked caller and active addressed listener | Eligible for the local invitation reducer, never for playback |
| Group root, relayed direct root, wrong audience or ineligible founder | Direct ring requested | Ignore |

All dependent proofs reference that exact root record ID. A historical
proof is not a live seat. Ring delivery also requires fresh link-bound
signalling and the local offer lifetime and deduplication checks above.

### Signed admissions and reconciliation

The hop-local JSON `op: "room"` carries `root` (the signed root record
ID) and `message` (one tagged object). As with `ready`, all transport
IDs are lowercase hex. A `record` is `{revision, device, data}` with
standard padded base64 for the original signed bytes. Verify the exact
bytes, author, root and audience independently of these routing hints.
Only the outer control carries transport requirements. New independent
operations use new `op` values; don't overload an existing message.
Ignore unknown room message tags after checking the envelope. A malformed
known message is a protocol error.

| Message tag | Fields | Receiver action |
| --- | --- | --- |
| `invite` | record | Check a fresh direct ring from the original caller |
| `announce` | record, digest | Verify root for reconciliation; never ring |
| `root_fetch` | tip, offset | Return at most 64 signed-frontier head IDs for this eligible audience |
| `root_page` | tip, offset, heads, end | Match the pending root, commitment and exact next offset before adding heads |
| `refresh` | — | Request a fresh digest after deferred verification; never ring |
| `digest` | digest | Compare inventory for an already established root |
| `join`, `proposal`, `abandon` | record | Apply to the matching live attempt or reservation only |
| `move` | record | Request explicit replacement on a live same-account link; never forwarded |
| `busy`, `full` | request | Advance the matching join to the next issuer or explain refusal. A `busy` matching the signed move ID on the original sibling link ends that attempt immediately. |
| `leave`, `retire` | record | Check the withdrawal or retirement immediately, ahead of inventory |
| `replacement` | retirement, acceptance | Successor pushes the signed pair to eligible room links. Apply ordinary verification; fall back to inventory on pressure, missing ancestry or detached frontiers. |
| `left` | withdrawal | Acknowledge the verified leave record ID on this link; no membership effect |
| `fetch` | cursor | Answer from the frozen outbound view |
| `page` | cursor, page | Match the exact outstanding request before advancing |

Use a `type` tag within `message`. Cursors carry `connection`, `digest`,
`sequence` and one `ask`: `range` (null or exclusive lower key),
`statement` (`key`, `part`), `frontier` or `departures` (both `key`,
`offset`). Pages carry `range` (entries and end flag), `statement`
(record), `frontier` (IDs and end flag), `departures` (up to 32
terminal IDs), `"absent"` (statement not in this frozen view) or
`"gone"` (view expired or replaced). Discard partial assemblies on
`"gone"`; expiry alone never costs supplier credit.
Bound departure count by all witnessed certificates of the signing
revision, including retired devices, then validate against the signed
past. A range entry names its key and optional tenure
hint `[device, ordinal]`. Use inventory for the complete confirmation
and acceptance chains, not provisional messages.

On runner loss, storage suspension or orderly exit, close the local audio
gates immediately. If still authorized, sign a withdrawal for the pinned
tenure. On each eligible live lane send that leave and consume only the
matching `left` for this root and withdrawal. This keeps teardown from
resetting the writer before the other driver has applied the record.
Drain in parallel under a shared one-second shutdown deadline. After
runner failure keep the existing session's departed rooms in a
withdrawal-only mode. Freeze the retained subset of the ordinary room
cache at runner loss; it cannot grow. Advertise digests on eligible reconnects
and serve proof requests, with no new rooms, rings, joins, capture or
playout. A lost connection, unresponsive peer or abrupt
process death can prevent delivery; never infer a withdrawal from
silence or loss of connectivity.

If the initial root requires a detached frontier, keep one pending
introduction per connection, before creating a room. A fresh direct
invitation takes priority over a pending General announcement; no
duplicate introduction may restart an offer. Start at offset
zero, expire at the original 30-second deadline, bound the head count
by the local roster budget and require strict ascending order. Reverify
the original signed root and exact historical commitment on completion.
Never ring on a cached proof or restart an invitation clock. Keep eight
outgoing readiness slots separate from the eight room slots on the
same ordered stream. A full room window refuses new work without
retiring the connection or invalidating an existing media binding.

Each receiver has one meter for the network session, shared across calls,
connections and relays. One bucket per certified stable account starts
with four tokens and refills continuously at one token per 15 seconds
on the receiver's monotonic clock, capped at four. Time is an explicit
virtual-time input. On refusal return the next eligible instant for
the driver to schedule; the reducer has no timer. The signer of a root pays; for a completed
admission or replacement the new device signs the exact proposal or
retirement and its account pays once for the bundle. Authenticate all
signatures, check references and locate required controls before charging.
Charge before reconstructing history, including on reunion. An invalid
claim that reaches reconstruction consumes the token. When detached
heads come from a different account, reserve capacity from both the
supplier and signer before reconstruction. A bad frontier or tip costs
only the supplier; a matching commitment costs only the signer, even
when the resulting record is invalid. Apply the same rule to roots,
admissions and replacements. A retained proof
is a lookup, never a new reconstruction. Remember the last 256 verified
root IDs per account after dropping the room. Refuse a replay of an
evicted ID as a new ring. If needed as a reconciliation dependency,
meter reconstruction against the authenticated full-link supplier.
Beyond that bounded history old roots cost the normal signer budget.
Do not queue over-budget
records: resume by digest. Revocation, withdrawal and contact updates
never enter the historical verifier.

Use the root's envelope, size limit and ID types. Each dependent record
has fields `[root ID, body, requires, extensions]`. The root commits to
the network, genesis, call and audience. References below are signed
record IDs, never counters. The root, final confirmation or successor
acceptance identifies a tenure. Its proof pins the seat and device key
for all statements by that tenure.

| Kind | Body | Signer and transition |
| --- | --- | --- |
| `voiceJoin` | `[seat, roster tip, departure frontier]` | Joiner; one outstanding request per local device, fresh incarnation and positive unsigned ordinal above that device's high-water mark in this call. The frontier is mandatory, even when null. |
| `voiceProposal` | `[request, issuer tenure, epoch, revision, frontier, connection]` | Issuer; unsigned CBOR summary epoch and revision; reserve one slot for at most 30 seconds, with initial up contact |
| `voiceConfirm` | `[proposal]` | Joiner; only on the original live request and authenticated connection, before expiry, with matching up contact |
| `voiceAbandon` | `[proposal]` | Issuer; release its pending slot, no effect on a completed proof |
| `voiceLeave` | `[tenure]` | That device; withdraw exactly this tenure and its replacement branch |
| `voiceContact` | `[from tenure, to tenure, connection, up, counter]` | From device; replace only its own side by maximum `(counter, ID)` |
| `voiceMove` | `[old tenure, successor seat, roster tip, connection]` | Successor; request only, bound to this authenticated sibling link and exact predecessor |
| `voiceRetire` | `[old tenure, successor seat, frontier, move request ID]` | Predecessor; close the old gates before signing, even if acceptance never arrives |
| `voiceAccept` | `[retirement]` | Successor; install the new tenure at the predecessor's position |

The live issuer verifies the request on the joiner's eligible full link.
Sign both proposal and exact cancellation before installing a reservation.
Expiry then releases every due slot without needing a working signer.
Send the cancellation only on the original link, coalescing a blocked
notification per room and link. Only an unconfirmed requester holding
that exact proposal can act on it. Completed proofs always win.
Only the requester processes an unconfirmed proposal on the issuer's
matching link. Verify against current grants and a matching roster view;
on disagreement reconcile first. Debit the certified requester's bucket
at the issuer **before** reserving. Count this as payment for the
matching confirmation, never debit twice. An abandoned or expired
reservation keeps its debit. Give other accounts a turn: after release
without confirmation the same account cannot reserve at that issuer
for 15 seconds, doubling on consecutive failures to 120 seconds.
Reset on confirmation or ten minutes without another reservation.
At the ceiling a repeatedly abandoned slot is occupied for at most
30 of every 150 seconds (20% steady state). Late
confirmations crossing release still win. Keep the last four paid
proposals per account for crossings; beyond those, rebuild a forgotten
dependency at the ordinary metered rate. Free the account's pending slot
on confirmation, even via a different issuer. Keep one local request and at most one
reservation per requesting stable account per issuer, including across
devices. Duplicate requests cannot extend deadlines. Serve distinct
accounts in arrival order up to the free slots. On a busy response
try the next reachable seated issuer in election order within the
original deadline, at most once each. Never gossip provisional offers.
For direct calls commit one device only. The shared connection ID is
SHA-256 of `lalia/voice/contact` followed by a NUL, the root ID and
the voice exporter. Initial sides have counter zero; explicit reports
start at one. Only reciprocal maxima for the same connection make an edge.
Apply the 32/s, burst 64 contact budget above per signer across links
on receipt and publication. Coalesce backpressured reports to the
maximum per ordered pair, never delay local disconnection.

On reunion verify complete proofs in dependency order. The proposal's
signed past includes its issuer's establishing proof and a roster view
covering that proof's frontier. Require both grants there. A later
withdrawal, removal or replacement of the issuer does not change that
past. A missing dependency leaves the proof inert. Retirement is effective
without accepting the successor: retain the signed retirement and the
winning completed handover for each current replaced tenure. A withdrawal
or retirement needs only the known tenure's signer; it cannot trigger
roster replay. Apply signed retirements before projecting live seats,
then elect each component's minimum and derive local admission capacity.
Neither a digest nor an election grants media permission.

Reconcile independent claims before projecting their replacement chains. With
full buckets and independent, available proofs, 16 accounts each
needing k new tenures incur `15 × max(0, k − 4)` seconds of budget
delay in parallel. Serial dependencies can add those delays; there
is no finite bound under continuing churn or a missing dependency.
Show known affected seats as reconnecting until reconciliation completes.

Check the sibling account and author before authenticating a move.
Charge the shared account budget for a valid request on the predecessor
and for local acceptance on the successor. The predecessor keeps one
credit for the exact signed retirement, consumed on receiving that
acceptance in the same roster view. Historical reconstruction uses the
normal proof meter. A retirement by itself only revokes a seat; like a
withdrawal, it takes effect even with an exhausted admission budget.

### Room inventory passes

Keep the root separately. Key a complete admission by its confirmation
ID, a completed replacement by its acceptance ID and a single record by
its own ID. These keys already commit to the dependent signatures'
statements. Retain each maximum independent claim and its winning
replacement chain, including their exact signed withdrawals and
retirements. Retain the maximum departure per origin and term as well
as exact departures cited by retained claims, including the establishing
tenure of each departure.
Retain all transitive admission and replacement parents as historical
proofs. An old admission fetched again as a parent cannot become current
or revive its branch. Apply this closure before **every digest**, independent
of arrival or compaction history. Discard other tenures, their exact
tombstones and contact sides. Removal alone is not a superseding claim.

The number of independent claim and departure maxima is bounded by
certified origins and signing terms. **The proof history of a room is
not bounded by its current membership.** With one persistent issuer,
repeated independent joins and leaves of another device keep only its
latest claim and departure after compaction. Two patterns instead cost
space linear in the number of rate-limited admissions or moves:

* Moving A → B → A repeatedly keeps one tenure and retirement per
  completed move. A delayed withdrawal of any predecessor can end the
  branch, and a competing retirement can change which branch wins.
* When A admits B, leaves, rejoins through B and then admits B again,
  each new admission depends on the previous issuer's signed authority.
  Compacting the issuer's own seat does not break that proof chain.

An original claim ID alone does not prove the intervening decisions.
Never cut these chains at an arbitrary depth or discard an active seat
to meet a storage target. A checkpoint would have to let a new reader
verify the same decisions, including after a partition.
This cost lasts while the room is retained, including in the recent-room
cache and while serving departure proofs after leaving. Measure that
cache too; hanging up does not immediately free the room.

The four-account synthetic room in `sessions/splits.rs` retains these
distinct signed records after compaction, including the root and counting
each retirement once. These are encoded payload sizes, not heap usage.

| Pattern | Records | Bytes |
| --- | ---: | ---: |
| 200 turns with a persistent issuer | 8 | 2,829 |
| 200 turns alternating two siblings with a persistent issuer | 16 | 5,275 |
| 20 completed moves between two devices | 41 | 16,056 |
| 20 admissions with alternating issuers | 63 | 21,148 |

In the sibling case the latest lower-priority claim cites the preceding
higher-priority departure, including its admission. Once superseded,
that older turn drops out. The test checks both parities after warmup.
For each row a reader starting with just the signed root reconciles
from the compacted room. Each pass must reduce the missing set even
after the reader compacts. Advance its clock only on a credit refill.
Require the same elected seats and digest, then no requests on the
next advertisement.

Freeze one sorted inventory per room and link at advertisement. Keep
serving its immutable records through compaction. Each advancing fetch
renews the 30-second deadline; duplicates do not. At expiry release the
snapshot even on a silent link, including in withdrawal-only mode.
Keep the room's own proofs for the next advertisement. A
superseded digest gets “gone”; resume from the newest advertisement.
Keep one coalesced digest only. The digest is SHA-256 of
`lalia/voice/inventory`, a NUL, root ID and concatenated sorted keys.
Bind each page to this digest and an exclusive lower-bound key (absent
at the start). Return at most 32 succeeding keys, in order, with an
explicit end flag. Device and ordinal hints alone cannot establish that
an admission is superseded: a lower ordinal may have a fresher prefix. Replacements
always need checking because even a retired winner can suppress a
competing successor without a reference from a later proof. Hints can
never establish authority. Fetch a missing key's terminal record first,
then its signed references within that key (confirmation → proposal →
request, acceptance → retirement). At most three records, one per
response. An issuer tenure is another inventory key. Resolve missing
parents iteratively, metering each completed proof independently. Never
recurse through the chain; a missing parent cannot block other keys.
Page detached frontiers in 64-ID units, never buffering more heads than
the local roster has controls including genesis. Verify the assembled
dependency chain against the advertised key before applying it. These
limits leave room for base64 plus headers
within the 8 KiB frame. Unknown requirements are never active.
Keep the lowest 64 opaque IDs per currently eligible signing account
in this audience; purge ineligible authors on roster refresh. Retain
signed historical contact maxima even across removal so both delivery
orders reach the same digest. This costs at most one side per ordered
pair of retained, metered tenures and never restores media eligibility.
Number page requests from zero per pass. Duplicates cannot extend
deadlines. Incoming passes never block compaction. Check tenure and terminal IDs
against the room when needed, not a copy from the start of the pass.
If another link compacted an issuer or predecessor, fetch it again
from the frozen view before continuing its child. A parked proof and
its dependents still wait for signer credit or missing controls.

An issuer can be reachable **only** through a child we have not yet
verified. For example, a reader already knows the two latest turns of
the issuing device, but the child was admitted after six earlier moves.
Compacting those moves at each four-token stop would spend every refill
replaying the first move. During a pass, keep IDs of tenures and exact terminals actually
verified from its pages. Include these and their parents as extra roots
for storage compaction only, never for advertising or electing seats.
Do not keep old contact sides, unrelated tombstones, unverified bundles or the
reader's initial inventory on their behalf.

On a complete, digest-checked pass that ran out of signer credit, carry
this work to the next pass on that connection and digest. Bound it by
the inventory key limit. Discard the extra roots on success, cancellation,
different digest, link loss, rejection or 30 seconds without resuming.
Expiry of these roots alone never requests a new advertisement. Ordinary
room evidence survives independently, including a chain now needed by
an admitted child.

| Reconciliation state | Input | Transition |
| --- | --- | --- |
| Idle | different digest on eligible link | Request first range, set 30-second page deadline |
| Awaiting page | duplicate or wrong cursor, digest or link | Ignore without extending deadline |
| Awaiting page | newer advertisement | Coalesce to newest digest; finish this snapshot |
| Awaiting page | matching, bounded, strictly advancing range | Request missing keys, then advance cursor or finish |
| Awaiting page | page deadline, including a page arriving too late | Drop the cursor and partial proof. Ask once for a fresh digest on the same eligible link. |
| Awaiting page | “gone” | Take a coalesced advertisement immediately. Otherwise release the pass and request a fresh digest at the original page deadline, unless a new advertisement arrives first. |
| Any active pass | link replacement or loss of authority | Drop cursor and outstanding work |
| End | matching digest of all keys | Compact retired proofs and consider coalesced view |

Serving a page does not change a room. Use the advertised digest for
the sent marker and the reducer's change result for incoming pages;
do not rebuild the inventory to detect changes on every fetch. Refresh
on a failed page too: a signed retirement can already have closed the
old seat even when its successor fails verification.

The sender and reader have independent clocks. A sender can discard
its frozen view before the first request arrives. The last advertisement
may be the only notice that a participant left, even from a device
that has lost audio. Reuse the ordered refresh request and its pending
slot. Never request refresh just because an **outbound** view expired.
A peer that goes silent receives at most one refresh for the interrupted
pass. A new advertisement, even for the same digest, starts a new pass:
if the publisher repeatedly replies “gone”, each pass can request another
refresh at its original deadline. A withdrawal-only peer only serves.

### Prove the departure frontier before admission

Sign only the ordered terminal IDs or their count and digest. Never
accept signer-supplied comparison fields. A signed claim about a sibling
is not evidence that the sibling left. Neither a higher ordinal nor a
second signature on the claim changes that.

Treat each cited terminal ID as an ordinary proof dependency, like an
issuer tenure. Verify the actual withdrawal or retirement and follow
its predecessor chain back to an independent admission or the root.
Derive the account, authority term, origin certificate, origin ordinal,
handover depth and terminal ID there. Require the joiner's account
and term for each origin. The origin's own signed
frontier must equal exactly the entries preceding it in this vector.
Thus each step goes to a strictly higher priority. The vector can be
historical; comparing it only to the receiver's latest departures would
reject legitimate partitions.

| Input | Effect |
| --- | --- |
| Missing terminal, predecessor or issuer | Request that ID on the existing cursor. Keep the dependent claim out of the room, including its ordinal floor, implicit contacts and reservation effects. Continue independent keys if parked. |
| Supplier cannot serve a cited terminal | Charge the supplier, not the claimed signer. Skip that chain, continuing independent inventory keys. |
| Verified terminal with a different account, term or preceding frontier | Reject the claim. Apply the real terminal only to its own branch. |
| Complete proof | Apply the ordinary historical grant and signer checks. Only now compare independent claims and departures. Keep the live issuer's stricter current-frontier check. |
| Later withdrawal or move naming an incomplete claim | Resolve the referenced tenure first. Never retire a different tenure or suppress lower devices while waiting. |
| Partition heals | Fetch missing proofs from a fresh advertisement in either order. No age cutoff, new room, user action or microphone consent follows from reconciliation. |

Walk the existing transitive closure iteratively, adding the exact
terminal and its establishing tenure for each reference. Keep an older
terminal only while reachable, including through an issuer or pending
local proposal. A newer maximum is not a substitute. Preserve the
distinction between evidence needed to check a past statement and the
maximum used to project current seats. The smaller vector can still
retain more history when siblings alternate.

Require cold progress through a
compacted chain where a newer maximum arrives first, an older terminal
is needed only by a historical issuer, and signer credit runs out
between parent and child. A reader must not spend each refill fetching
the same discarded parent. Also test a missing reference alongside an
independent admission and a valid handover, and both orders of the
delayed sibling departure. Keep the existing live gates open throughout
unless verified evidence for that exact branch requires closing them.

## Audio graph

`backend/voice` is one Rust library shared by all native runners through
a small C ABI. Put seats, jitter, resampling, detection, dynamics and
mixing here. Allocate all buffers and codec state off the audio thread;
the callback passes fixed input/output slices and sample positions to
the same nonblocking render function tested in Rust. Declare the narrow
libopus C interface directly. Keep drift correction in Rust. Put native
and software processing behind one interface: feed render reference,
set delay, process capture, reset and report verified stereo capability.
Use a C shim around the software processor, with opaque state created
and released off the callback thread. Make the selected libraries
explicit runtime inputs in `linux-runtime.scm` and the build manifest;
transitive inclusion by GStreamer is not a dependency guarantee.

The runner owns devices and the final render clock; the Rust peer owns
membership and transport. Pass **encoded** packets and generation-tagged
controls over private bounded queues in memory. Keep audio off Dart's
event loop, JSON snapshots and disk. The peer validates which bindings
can receive the local encode. On loss of either side, close capture.
No locks, allocation, logging, socket waits or model inference on an
audio callback. Use preallocated rings and discard stale frames under
load. A stalled UI cannot sustain capture after its session closes.

UI → reducer: `dial(scope)`, `join(call)`, `accept`, `decline`, `mute`,
`unmute`, `leave`, `replace(endpoint)`. Reducer → UI:
`state(phase, call, participants, links, reason)`. Peer → runner:
`openOutput`, `prepareMic(request)`, `gate(request, open)`,
`bind(index, account, codec)`, `flush(index)`, `close`. Runner → peer:
`outputReady(route)`, `micResult(request, result)`, `interruption`,
`routeChanged(route)`, `closed`. Include generation on all messages;
each side independently closes its gate on interruption or disconnection.
Data queues carry `encoded(sequence, packet)` and
`received(index, sequence, arrival, packet)`; control takes priority.

### Native runner link

The core and the runner share one process. For each join the core makes
two lines, one for controls and one for packets. For recording a shared
app it makes one more. Dart gives the runner the session and join numbers
on `lalia/voice` (`joined`), or the session and choice numbers on
`lalia/app_sound` (`record`). The runner asks the loaded core for the
corresponding ends. Each end carries its own functions (`line.h`), so the
library that made it also frees it. `VoiceRunner` runs one join after the
other on a thread of its own.

| State or event | Result |
| --- | --- |
| Offered; wrong session or number, or null destination | Return false without writing or taking anything |
| Offered; first matching take | The runner owns both ends together, or the one recording end. Every later take fails |
| No channel, or the runner cannot take the offer | Dart refuses that number. The core drops only an outstanding matching offer |
| Worker registers a wake | Wake once for earlier changes. Replacing or removing the wake waits for any call in progress |
| Empty read or insufficient room | Return “would block”. Wake on new bytes or newly available room. Each direction holds 64 KiB. The worker writes whole frames so an app's status cannot interrupt a packet on the same line |
| Worker reaches its limit of 32 controls or 64 packets in a turn | Wake itself for another turn, with a chance for the devices in between |
| Either side stops or drops an end | Wake both sides. Writes fail; reads drain earlier bytes, then report end |
| Worker returns, or could not start | Unregister wakes before destroying their targets. The runner drops each owned end once, after the last use |
| Window closes | Stop running and queued joins and the recording. Wait for the workers before freeing their ends |

Use a big-endian u16 byte count followed by a message type byte and a
big-endian u64 generation, at most 1,280 bytes including framing. Use
u64 for request serials, runner stream IDs and monotonic arrival times
in microseconds, u32 for packet sequences, fixed 32-byte account IDs.
Do not use a connection-local receive index alone as a runner stream ID:
two links can both choose 1. Bind local encoded frames to the exact
mic request as well as generation. No reuse of stream IDs within a link
to the runner. Control queue limit 32, media at most eight packets per
stream including a partial write. Allow one live receive stream per
network route (64 total, independent of room admission limits).
On each dequeue check the current permission before forwarding.
Use independent readers and prioritize controls. Neither worker blocks
the session waiting for the other end. Test cross-link collisions,
stale generations and serials, fragmented frames, full queues, runner
loss while preparing or talking, and media held across a flush.

Both binaries come from the same installation. Share one Rust codec.
The byte count excludes the length itself. All integers are unsigned
and big endian. Booleans are a single 0 or 1. Reject unknown tags,
wrong direction or lane, trailing bytes and invalid values; never
silently reinterpret an extension. Generations, stream IDs and request
serials are nonzero counters. Only `ready` reserves serial 0 for the
first output open. A recovery token is a runner-assigned increasing
nonzero u64 loss number followed by the peer's suspension request
serial. Initial `ready` uses two zeros, never a half-zero token.
These numbers correlate work; never reconstruct a
capture or playout permit from one.

| Lane and direction | Tag (decimal) | Fields after generation |
| --- | --- | --- |
| Control to runner | 1 open | none |
| | 2 prepare | mic serial, way to talk byte (0 when I speak, 1 hold a key, 2 always on) |
| | 3 gate | mic serial, open boolean |
| | 4 bind | stream ID, 32-byte account, codec byte (1 = mono 48 kHz Opus, 20 ms) |
| | 5 flush | stream ID |
| | 6 rate | mic serial, kbit/s byte (16, 24, 32), loss percent byte (0–100). 7 is free |
| | 8 revalidate | recovery token |
| | 9 close | none |
| | 10 volume | stream ID, percent byte (0–200). A new stream starts at 100 |
| | 11 place | stream ID, degrees as one signed byte (−90 is left, 90 is right). A new stream starts at 0 |
| Control to peer | 16 ready | recovery token or initial zeros, route byte (0 listen only, 1 speaker and microphone) |
| | 17 mic state | mic serial, state byte (0 failed, 1 ready for its gate, 2 its first block has come, 3 there is none, 4 refused) |
| | 18 output lost | loss number, boolean (the person chose another device) |
| | 19 closed | none |
| Media to runner | 32 received | stream ID, monotonic µs since bind, sequence, Opus bytes |
| Media to peer | 33 encoded | mic serial, sequence, Opus bytes |

An open must strictly increase generation. Close is terminal for that generation:
discard its queued media, acknowledge once with `closed`, and ignore
late frames. Bad framing, malformed private controls or a wrong lane
close the whole link; drop stale or unbound media. A packet arrives at
the sample where the speaker is at that moment. Never match a second clock
to the speaker's: they drift apart, and every pause of the speaker adds to
the distance, until all packets lie in the future and nobody is heard.
Only forward negotiated 40, 60 or 80 byte packets below sequence
`0xffffffff`. Drop other network payloads before local framing. Media
can overtake control; discard anything not yet bound. Once a frame has
partially entered a byte stream it must finish or the link must close.
The reader rechecks permission even for a completed partial write.
On output loss or device change, independently gate and flush at the
runner before sending `output lost`. Ignore queued binds and capture
commands until the peer's `revalidate` barrier. The runner accepts
only the latest loss number, once; recheck it at device completion.
The peer accepts `ready` only for its latest outstanding token, once,
after rechecking authority; rebind with fresh stream IDs. A second
loss supersedes both outstanding operations without extending the
suspension deadline. An input-only failure reports why there is no
microphone, also after a good answer, once per request, without
interrupting playback.
Only send an open mic gate after the microphone is ready for that request.
The device drops an early gate; a later grant never replays it.
An output device that fails to open (including during revalidation)
ends the generation with `closed`; the link can accept a fresh join.
The initial output must be ready within the original join deadline.

Process 10 ms blocks at 48 kHz in floating point. Resample at device
boundaries, accounting for independent capture and render clocks.
Start a fresh input FIFO only after the capture gate opens. Prime with
30 ms of new samples (50 ms with "When I speak") without sending silence.
However long
the first block takes, that is no failure: a source may be waking up, and only
the sound system's own state of the stream says that it failed. A speaker can
wake up late as well; until it asks for its first block, keep only the newest
input. Follow the render clock
with at most ±0.5% rate correction driven by smoothed FIFO depth.
Run the echo processor on contiguous 10 ms blocks *before* this correction:
each completed capture block on the input clock, each final output block
on the render clock. Resampling first can turn a change in fragment timing
into a changing acoustic path even on a shared clock. Count only input
queued ahead of the processor in the echo delay. A press ends by letting go,
by leaving, or by the sound system saying that the stream is over, never by an
amount of time or a full queue. Every other break (an overflow, a hole, an
underrun, ten blocks without times, clocks too far apart) takes one path:
throw away what waits, start FIFO and codec prediction anew with fresh
times, and go on under the same permission. The worker counts the breaks by
their reason and logs them with the lost time when the press ends.
Before the first packet of a press there is nothing to break off. What a
speaker that starts late costs there is counted apart, and the call's sum in
the log names it.
Ask the sound system to keep 60 ms ready for the speaker. With 40 ms, a busy
computer made it run dry: on PipeWire in 14 of 25 rounds, and with 60 ms in 3
of 25. On PulseAudio it changed nothing (6 of 16, then 8 of 16). The price is
that everybody is heard 20 ms later.
Keep the input corked through preparation. Create the processor on the
first open gate and keep it for as long as microphone and speaker are the
same devices, over closed gates and breaks: a new one needs seconds to
learn the echo, the noise and the level, and takes words away until then.
In recorded speech, half of the first second of a press lost more than 6 dB
to noise suppression alone with a new processor, and 5% with a kept one.
It remembers levels, never sound: when the gate closes or the sound breaks,
run silence through it and throw the result away. Feed it only post-gate
samples of the microphone. The speaker's last 50 ms are kept while the gate
is closed and shown to the canceller when it opens, because their echo is
still in the room. No more than that: a canceller that hears the speaker
beside a silent microphone learns that there is no echo.
After that it needs a few steps to turn down, and 10 to 15 ms of echo came
through at each opening: a click. So with echo control on, the first 20 ms
behind it are silent and the next 10 ms rise.
A low cut, echo control, noise suppression and gain are separate stages in a
chain, in this order. The low cut always runs. One WebRTC processor for all
would start every effect anew when one of them is switched. A switched stage
runs unheard for 30 ms and is then blended in over 10 ms, so a switch makes no
step and ends no press.
Noise suppression is RNNoise 0.2, whose trained model is part of its source.
`noise.h` is the only place that knows it: blocks in, blocks out, 20 ms later.
It learns only from this microphone and only during the call. Of 34 computed
mixtures with recorded speech it kept nearly every word where WebRTC's
suppressor took away up to half (doc/design/live-sessions.md, 3.11).
It also says how sure it is that a block holds a voice, so it runs even while
its switch is off.
The strong one reads its model in the first call and keeps it until the app
ends, so the next call has it from the first word. All calls share the model,
and what it learns of a room stays with each call. A model that could not be
read is not kept: the next call, or the switch, tries again.
**When I speak.** With this way to talk the microphone stays open, the encoder
hears everything, and a packet only goes out while the ear says that I speak:
from the first block that is sure enough until 400 ms after the last one. The
ear hears a block before the suppressor and the queue of the microphone let it
through, and that queue is 20 ms longer in this way to talk, so the start of a
word still waits there. The numbers of the packets go on in silence. In the
other two ways everything goes out. The worker tells the node when the
microphone gave its first block, silence included, because a silent person
sends no packet that could show it.
Gain is WebRTC's slow controller with a quick compressor of ours behind it,
for the first loud words after quiet ones: above -15 dBFS, 10 dB more come out
as 1 dB more. It notices more within 10 ms and lets go within 400 ms. No
sample reaches full scale. At drawn levels the first loud second is at most
3 dB above what it settles at. A steady voice moves the compressor by 4 dB.
The slow gain climbs by 6 dB in a second of speech, so a quiet microphone
needs up to six seconds to be heard well. It keeps what it learned while the
microphone is closed, and the next call begins with it:

| What is known of the microphone | The gain begins at |
| --- | --- |
| Nothing, or what was kept cannot be read or is no gain from 0 to 30 dB | 15 dB |
| It was used in an earlier call, also before the app was started again | What it had when it closed last, at most 30 dB |
| Echo control is on, an experiment | 0 dB. More would raise what is left of the echo |
| Another microphone is chosen | What is known of that one |
| The automatic volume is off | None. Nothing is learned, and what was learned stays |
| A call or a press without 200 ms of voice, also with echo control on | Nothing is learned, and what was learned stays |
| The microphone changes and the next press ends before the new one records | Nothing is learned of the new one, and what was learned stays with the old one |

The gains are kept by the name that the system has for the microphone, in
`lalia/microphones` in the folder for state of this user. They never leave the
device. That is the one file of the runner on this device; the two choices of
devices are in it too. The gains are written when a call ends, and quitting the
app waits for that, but a crash forgets the gains of its call. Only blocks that surely hold a voice count: in a pause the controller
turns itself down when the room is loud.
Encode two blocks per Opus packet, initially 32 kbit/s mono in voice
mode. The three negotiated tiers produce exactly 80, 60 or 40 bytes;
reject other lengths in the native decoder. Use libopus 1.5 or later
with in-band FEC mode 2 when loss is nonzero, allowing the encoder to
keep tonal content in CELT. Use CBR without DTX, including during silence while unmuted;
mute and changes in bitrate remain observable. Set Opus packet loss
and in-band FEC from smoothed worst active path loss. Deliberately
prefer one encode and a common rate over per-path quality. Sample QUIC
packet loss and smoothed RTT in one-second windows. Step down one tier
(32 → 24 → 16 kbit/s) after two consecutive windows above 5% loss
or twice minimum RTT. Step up one tier after ten consecutive windows
below 1% loss and 1.25× minimum RTT. Reset counts on a step or migration,
retaining the smoothed loss estimate until another valid measurement.
Start each capture with fresh per-binding baselines on the selected
QUIC paths. Count deltas of tracked sent and lost packets, excluding
path MTU probes. Use the lowest nonzero RTT observed for that path.
Rebase on path or counter change; never interpret cumulative loss from
before the call as a burst. Apply rate changes only to the current mic
request. Missed sample windows never count as consecutive successes.
Schedule control and voice ahead of bulk streams, with bounded bulk
writes and a reserved voice budget; never queue old speech to catch up.
Per stream, adapt playout from 40 ms towards 20–120 ms using
arrival variation. The queue holds 16 packets, 320 ms, so that a network
that stood still for up to 200 ms loses no word when all of it comes at
once. Sequence advances with the capture clock through mute;
do not send empty packets. Grow and
shrink with bounded fractional resampling. Conceal short
loss using Opus FEC when the next packet is already available, otherwise
PLC, then fade to silence. With an empty queue nothing shows that the next
packet is lost, so conceal and go on waiting for it: no word is thrown away
for being late, and the delay grows by what was too short. It shrinks
again in silence: while more than the target waits, quiet frames are left
out. Speech is never cut for it. Only a speaker that stood still for more
than 100 ms lets old sound go, and starts again from the newest packets.
Time that goes by between packets while the speaker does not move tells it
from a late network, whose packets come all at once. The bound on the
delay counts from the arrival of a packet, not from when it was spoken.
Never use concealed frames to start ducking.
Bound drift correction; flush and re-prime on discontinuities. NetEq,
WebRTC's own queue, works by the same rules, but we link only WebRTC's
audio processing. The crate `neteq` is a port of it to Rust. It is not
tried yet; the test of a long call would judge it. These values are tuning proposals, not measured performance.

1. **Capture.** High-pass rumble, cancel echo, suppress residual noise,
   then estimate speech activity before gain changes. For software echo
   cancellation feed back the *actual render* after spatialization,
   ducking, volume and limiting, including all local media. Align reference
   and capture with measured output/input latency and sample positions.
   Reset delay and adaptive state on route changes; protect near-end speech
   during double talk. Use one echo canceller and one suppressor per path.
   There is one reference: the mean of both channels. With recorded speech
   it serves two different channels as well as it serves one, and a second
   reference made it worse (54% of my voice survived with one, 45% with two,
   at a strong echo). So positional audio and a film stay as they are on
   loudspeakers. Without an echo the canceller only takes words away. The
   app cannot know what somebody wears, so it never switches by itself.
   **While echo control is on, everything I hear is 6 dB softer as long as
   I speak, or for a whole press of the talk key**: 50 ms down, 200 ms up. An
   open microphone alone makes nothing softer. It leaves the
   canceller less to take, so it takes less of my voice. Recorded speech,
   both talking, 0.3 to 2 s of a press, an echo as loud as I am: 30% of my
   voice survived without it and 77% with it; what is left of the echo went
   from 14 to 21 dB below my voice. The canceller's reference is the sound
   after it, as really played. Each block of my sound asks for it anew, so
   nothing that ends a press can leave the others soft. Sound that is on its
   way to the speaker cannot be called back: in the first 0.3 s the echo is
   only about 11 dB below. My own voice then dips no film a second time.
   Never run a second gain controller over an active platform AGC or
   AGC2. Measure active speech level and gain on noise, echo and silence
   before tuning the controller.
2. **Voice dynamics.** After decode, each real talker has an independent
   soft-knee downward compressor before personal gain and pan. Start at
   −18 dBFS RMS (unit amplitude DC is 0 dBFS), 3:1, 6 dB knee,
   8 ms attack and 120 ms release. Behind it each voice is raised by 6 dB,
   because it comes at about −24 dBFS and a voice in the middle loses 3 dB in
   each ear. Three voices with a film then lose over 1 dB to the limiter in
   5 % of the time, and one at 200 % still becomes 5 dB louder. No
   automatic gain on silence. Smooth user gain changes. Protect the
   encoder against input peaks separately. Don't compress a movie as
   though it were another microphone.
3. **Places.** The node gives everybody a place, and the engine only plays
   them there. Who comes first sits in the middle, then −36° and 36°, then the
   middle of the widest gap. Nobody moves because somebody else comes, goes
   or is moved, and who returns to the same call sits where they sat. I can
   choose a place for a person, from −90° to 90°. It is kept on this device
   and never sent. Equal-power panning, and the farther ear hears up to
   30 samples later (half a sample for each degree). A move glides, 50 ms for
   the smallest and 250 ms for the widest way, and so does the switch.
   Whoever is silent is moved at once.
4. **Make space for speech.** Combine local unmuted speech activity
   and audible remote speech into one sidechain. Exclude muted sources,
   background noise and the media itself. A
   locally silenced talker contributes nothing. Require speech-band
   energy above an adaptive noise floor, spectral variation and sustained
   voiced or syllabic modulation across frames; test steady fans, tones,
   music leakage and broadband noise for false triggers. Apply a broad, smooth dip to
   the *media bus only*, initially −5 dB around 1.6 kHz, covering roughly
   350 Hz–4 kHz, with 20 ms attack, 150 ms hold and 350 ms release.
   Don't add dips for overlapping talkers. Leave bass, high treble,
   playback position and transmitted media alone. Do this for Watch
   Together and local playback of chat streams. Restore unity on leave.
5. **Output.** Sum voice and shaped media with headroom. Apply a
   stereo-linked, look-ahead true-peak limiter last (start at 5 ms,
   −1 dBTP, 8× peak estimation with 0.3 dB headroom), so loud overlaps don't pull the image
   sideways. Include its delay in video sync and the echo reference.
   Guard against non-finite samples. No independent clipping of channels.
   On revocation discard the entire 5 ms mixed delay line and re-prime
   from shaped local media and the isolated contributions of surviving
   streams. Never subtract a retired
   voice from the rounded sum or allow retired audio to drain.

### Audio state machines

Use the sample clock for these transitions. An invalidated binding
always discards its queue, decoder and activity before another render.

| Machine and state | Event | Next state and invariant |
| --- | --- | --- |
| Jitter: empty or re-priming | valid packet | Priming; buffer in sequence order, output silence |
| Priming | target reached | Playing from earliest usable sample, never regress |
| Priming | target duration elapsed without enough audio | Play available frames, conceal bounded gaps, then re-prime |
| Any jitter phase | duplicate packet, or one older than what was played or given up | Ignore; never rewind |
| Any jitter phase | overflow | Drop the oldest packet and go on from the next one, so that the queue cannot stay full |
| Any jitter phase | the speaker stood still for more than 100 ms | Keep the newest packets, up to the target |
| Playing | a quiet frame, and more waits than the target | Leave it out |
| Playing | missing packet due, a later one is there | Concealing; use FEC or PLC for that position only |
| Playing | missing packet due, queue empty | Concealing; keep the position and wait for the packet |
| Concealing | next valid frame due | Playing; a packet whose place was given up is never heard later |
| Concealing | target duration exhausted without audio | Remote silent; stop PLC, fade to zero |
| Remote silent | next valid frame | Priming from that frame; no gap replay |
| Playing or concealing | a packet far ahead of the next one, beyond what the queue holds | Re-priming; fade out and start again from that packet |
| Capture closed | current unmute request on eligible route | Preparing; no outbound samples |
| Preparing | matching permission and input ready | Open; notify Talking only with gate open |
| Open | playback underrun on unchanged devices | Discard queued input, partial frame, codec prediction and all sound inside the processor, but not what it has learned; any other break of the input does the same. Re-prime under the same permission, without sending until fresh timing and input arrive. |
| Any capture phase | mute, cancellation, failure, interruption or invalidation | Closed; discard old capture and notify call reducer |
| Rate tier | two bad windows on worst active path | Lower one tier if possible, reset counters |
| Rate tier | ten good windows on all active paths | Raise one tier if possible, reset counters |
| Rate tier | neither condition | Keep tier, reset interrupted runs |
| Duck: unity or releasing | eligible speech | Attacking from current gain; only media changes |
| Attacking | target reached | Dipped; no additional dip for overlapping speech |
| Attacking or dipped | last speech ends | Holding at current gain |
| Holding | speech resumes / hold expires | Attacking / releasing |
| Releasing | unity reached | Unity; no overshoot |
| Route: any | interruption, device change or uncertain reference | Gated; stop capture, reset AEC and invalidate prior permission request |
| Gated | speaker and microphone ready | Open; one matched render reference |
| Gated | no tested echo path on speakers | Remain gated; listen only |

### Platform boundary

Each adapter reports actual route, channel layout, latency, timestamps,
permission, interruptions and which processing is active. Never infer
echo cancellation from the OS name. Enumerate devices locally; don't
broadcast device labels. Request a microphone only on explicit use.

* **Linux:** use asynchronous libpulse capture and playback with the
  desktop PulseAudio or PipeWire Pulse server, no autospawn. So does
  [standalone playback](linux-playback.md).
  Idle devices may be suspended during preparation. Wait for output
  resume and allow a corked mic to wake on unmute. Suspension of a
  running stream is an interruption. On any other break
  rebuffer output, flush the input stream and require fresh timing on both
  streams before feeding a new echo processor. Preserve the sample clock,
  bitrate and capture permission.
  Dispatch ready Pulse events between render blocks even during refill.
  Discard untimed input during priming. Bridge at most ten missing timing
  blocks with the last valid estimate from this gate.
  When another person leaves or is silenced, drop their stream before mixing
  and let what is mixed already play out: 30 ms as measured with the buffer
  that we ask for, 280 ms with one of 500 ms. When I leave, close the app or
  choose another output, the stream is closed and the speaker stops at once
  (at most 10 ms, measured for leaving). Emptying the sink for a person who leaves would
  cut off everybody else, and can cost the microphone two packets.
  Test echo on both sides of a rebind.
  [Standalone playback](linux-playback.md#sharing-the-render-clock-with-a-call)
  ends at `autoaudiosink`. During a call, route decoded, timestamped
  audio through a `GstAudioSink` backed by the mixer render clock.
  Pause at a running-time boundary, stop the old sink, rebase the
  replacement clock at the played position, preroll and resume; reverse
  on exit. Preserve seek, pause, track-end and PTS
  behaviour; flush the media ring on seek, not the voice rings. Maintain
  one output, account for render latency, and never play both sinks.
  An unavailable server is a visible voice failure, not silent success.
* **macOS:** see [Sound on Windows and Mac](#sound-on-windows-and-mac).
* **iOS:** use the Apple voice-processing I/O path where
  available, including the mixed render reference. Coordinate
  `AVAudioSession` play-and-record, route changes, interruptions and
  background policy. Avoid system-wide ducking on top of the local EQ.
* **Android:** use communication-mode input/output and audio focus;
  probe session-bound echo and noise effects, verify enablement on each
  device, handle Bluetooth bandwidth changes and foreground capture
  restrictions. Treat vendor processing as a measured capability.
* **Windows:** see [Sound on Windows and Mac](#sound-on-windows-and-mac).
* **Web:** the current simulator gets deterministic virtual audio events,
  never mic access. A real browser adapter needs its own transport and
  AudioWorklet/device-permission review.

The checked Linux `8cb9e9d4` app closure and original pack both include
libpulse 17 (`libpulse.so.0.24.3`), libopus 1.6.1 (`libopus.so.0.11.1`)
and SpeexDSP 1.2.1 (`libspeexdsp.so.1.5.2`), even though PulseAudio
itself no longer depends on SpeexDSP. Voice does not use SpeexDSP.
The Linux software path uses freedesktop `webrtc-audio-processing` 2.1
and Abseil 20250814.1. Run the processor on a dedicated processing
worker, never on the device callback: APM can lock internally. Configure
AEC3 explicitly (mobile mode off) and AGC2 adaptive digital gain, which begins where it was for this microphone; disable AGC1 and AGC2 input-volume
control. Disable each corresponding software
stage when platform processing owns it. Start mono on speakers until
stereo convergence is verified. Compare residual echo, speech distortion,
delay, CPU and power against native processing. A denoiser cannot replace
an echo reference. New libraries or weights require approval, provenance,
model and code licensing, size and offline rebuild checks before bundling.
No cloud audio processing or automatic downloads.

### Sound on Windows and Mac

Designed on 2026-12-23, decided on 2026-12-25. The libraries build
there. The desktop trials are opt-in. In an ordinary build a person
there sees who is in voice and "This version
of Lalia cannot do voice yet.", and no button to join.

The core and the sound worker share one process. See [Native runner
link](#native-runner-link) for their queues and who owns them.

| Part | Where | On Windows and Mac |
| --- | --- | --- |
| Mixer, positions, limiter, jitter, late packets, rate, "is it speech" | `backend/voice`: `mix`, `jitter`, `rate`, `capture`, `engine.rs` | Portable. Plain Rust over blocks of 10 ms |
| Notes between core and worker | `wire.rs` | Portable. It knows bytes and no socket |
| Opus | `codec.rs`, libopus | The code is portable. The library must be built for each system |
| Echo, automatic volume | `apm.cc`, WebRTC and Abseil | The same. This is the largest build, and the first thing to try |
| Noise suppression | `noise.cc` with RNNoise (light, also the fallback), and `noise.rs` with DeepFilterNet 3 low delay (strong, the default) | RNNoise is C and must be built. The strong one is Rust with the tract crates and needs no C library, but its model file alone adds 36 MB to the download |
| Worker side of the notes | `engine/device.rs` | Borrows the two lines through `line.h` |
| Core side of the notes | `node/src/voice/worker.rs` | `voice/near.rs` wakes the task |
| Order of joins | `app/linux/runner/voice_runner.cc` | Portable |
| The rules of sound: devices, breaks, delay | `voice_worker.cc`, `voice_devices.cc`, `voice_delay.h` | Portable but for a few calls of GLib. It knows only the port, `sound.h` |
| Sound input and output, devices that come and go | `pulse_sound.cc`, `pulse_delay.h` | **Not portable.** libpulse behind the port, about 450 lines. Windows and Mac each get their own |
| Between the worker and the screens | `voice_channel.cc` | Not portable. GLib and GTK, about 240 lines. The messages stay the same |
| Permission for the microphone | | New. Mac asks the person and needs a text in the app's `Info.plist`. Windows has a switch in its settings and asks nobody. Both must end in "Microphone not allowed" |
| Sleep | `node/src/link_timer.rs` | Missing. Only Linux tells how long the computer slept; elsewhere it is always zero, and a call would go on after a sleep |
| Screens | `hasSound` in `voice_model.dart` | One condition |
| Sound of a video through the mixer | `media_bus.cc` | Later, with the player of each system |

The smallest way, for both systems at once:

| Step | What | Proof |
| --- | --- | --- |
| 1 | Build libopus, WebRTC, Abseil and the noise suppression for Windows and Mac in the GitHub run, and run `apm_test`, `engine_test` and the Rust tests with the feature `strong` there. WebRTC first. It also needs our echo settings from the library's inner header, the same file as on Linux | All green on both systems, with the test that the echo setting is in force, and a measurement whether a block is ready in time on those machines. If WebRTC does not build, everything after this needs another plan |
| 2 | On Linux, part `voice_worker.cc` in two: the rules of the worker, and the port below. libpulse stays behind that port | What the worker tests and `tool/linux-voice.py` check stays as it is. Only the planted breaks move behind the port. And the owner's ears |
| 3 | A pair of byte queues in memory instead of the sockets, on all three systems, with a wake for each side, for bytes and for room. They are bounded, and an end that is dropped is the end for the other. They belong to the core. The worker is in the program and not in the library of the core, so it gets them by the number of the join from a C function of that library. The app gets the number of the join and no file number. Not a TCP socket on this computer: other programs could reach it | The tests of `engine/device` and of the core's worker, and the whole call of `tool/linux-voice.py` |
| 4 | The port for WASAPI and for Core Audio, with the systems' own calls. In the core, not in the port: how long the computer slept, for both | The property tests of the port on all systems. Echo and delay measured with a real speaker and microphone on each system |
| 5 | The channel to the screens for each system, the permission, `hasSound` | The same screen tests, and one call between Linux and each system |

What step 1 has shown so far: the GitHub run 51636153041, "Voice
libraries", on the public snapshot 0687b8df5, green on 2026-12-24.

| | Windows (MSVC) | Mac, Intel | Mac, Apple |
| --- | --- | --- | --- |
| Opus, Abseil, WebRTC and RNNoise build with `tool/voice-libs.sh` | Yes | Yes | Yes |
| WebRTC through our echo factory, with the library's own settings: echo; voice | -27.3 dB; -0.2 dB | -27.3 dB; -0.2 dB | -27.4 dB; -0.2 dB |
| RNNoise: hiss; voice | -63.2 dB; -0.3 dB | -63.2 dB; -0.3 dB | -62.4 dB; -0.3 dB |
| DeepFilterNet 3: hiss; voice; time for 10 ms | -38.6 dB; -0.4 dB; 2.43 ms | -38.6 dB; -0.4 dB; 4.47 ms | -38.6 dB; -0.4 dB; 2.59 ms |

Those are the small programs of `tool/voice-probe`, with invented sound.
**Not run there:** our own `apm.cc` with the settings in use, `apm_test`,
`engine_test`, the Rust tests with `strong`, the app, and any sound device.
Until `apm_test` is green on each system, step 1 is not done.

**One echo canceller everywhere: WebRTC, as on Linux.** It builds and works
on Windows and on both kinds of Mac, as above. Its setting was chosen by the
owner's ears, the tests hold for it on Linux, and the noise suppression comes
after it in a fixed order. It knows only the sound that Lalia plays and not that of other
programs, as on Linux. If a Mac still echoes, its voice-processing unit is
the way out there.

**The systems' own calls, and no library.** Read in the source of
miniaudio 0.11.26 and cpal 0.18.2:

| What the worker needs | miniaudio | cpal | Own calls |
| --- | --- | --- | --- |
| Delay of the speaker and of the microphone | Tells none | Both, with times of the system | Both |
| Speaker and microphone apart | Yes | Yes | Yes |
| "The list of devices has changed" | No | No, only a stream's own device and default | Yes |
| "Not allowed" told from "broken" | Yes | On Windows no: both are one general error | Yes |
| Microphone at another rate than 48 kHz | Converts | Windows: refused. Mac: sets the rate of the person's device | Windows converts if asked. Mac: a converter of the system |

With cpal the list, the permission and the rate would still be ours, for
each system, beside a library with threads and callbacks of its own.
The own part is C++, like the worker: WASAPI, and Core Audio's output unit.

| | Windows | Mac |
| --- | --- | --- |
| Delay of the speaker | What was written less `IAudioClock`, and `GetStreamLatency` | What waits in our queue, the device's block, and the latency and safety offset of device and stream |
| Delay of the microphone | The time that comes with each packet | The time that comes with each block, and the same three |
| Who waits | The worker itself, for events of the system | The system calls from a thread that must never wait. It only fills or empties a queue without a lock and wakes the worker |
| Default device | The one for ordinary sound, not the one for calls: that would make other programs quieter and can take a headset's microphone | The system's default |

A Bluetooth headset may hold more sound than the system says. No library
knows that either.

#### The port

`voice_worker.cc` keeps every rule: which device, when to open again, what
to tell the core. The port knows no rule. One thread owns it. The worker
waits in one place, for the core, the choice of the person, the media bus
and the devices together, and then asks the port what is so. There are
three: libpulse, WASAPI, Core Audio, and a made-up one for the tests.

| The worker asks | The answer |
| --- | --- |
| Which devices are there | The list with the defaults, or "being read", or "cannot be read". For each: a name that stays the same, words for a person, whether it has two channels, and whether it is a headset. Without the last, `voice_route` cannot put another microphone in place of a headset's that is gone |
| Open a speaker or a microphone, close it | Later: ready, or failed with "gone", "not allowed" or "broken". What comes late for an earlier opening never gets out of the port |
| How much the speaker takes now; here is a block | |
| The next sound of the microphone | Samples, nothing yet, or a hole |
| How long a sound takes | Microseconds for each of the two, or "unknown" |

| State of an opening | Comes from | What the worker does | On the screen |
| --- | --- | --- | --- |
| Not asked yet for permission (Mac) | First press, or an open way to talk | The port asks the system. Listening alone never asks | "Mic starting" |
| Asked, no answer | The question stands on the screen | Waits without limit. Hush, mute or leave ends the opening; the answer is for the system to keep, and opens nothing by itself | "Mic starting" |
| Refused, or forbidden by who runs the computer | The answer, a switch in the settings, also in a call | `MIC_REFUSED`. Nothing is remembered: the next press looks again | "Your system does not let Lalia use the microphone." |
| Opening | Allowed | Waits | "Mic starting" |
| Speaker opens | A join, a new recovery, or another speaker | Waits until it is awake and the films have let go of theirs, then `DUPLEX` | "Starting sound…" |
| Open, no sound yet | A sleeping device, Bluetooth | Waits without limit | "Mic starting" |
| Runs | The first sound | `MIC_READY` for the microphone | "Listening" or "Sending" |
| Speaker ran dry, computer too busy, or a hole in the recording, while the microphone is open | The port | `REBUFFER`: same devices and permission, delay measured anew | Nothing |
| The two devices' clocks ran apart | The worker's own queue between them, not the port | The same `REBUFFER` | Nothing |
| The speaker falls asleep while it runs | The port. Today: suspended by the server | It counts as lost: `OUTPUT_LOST`, and it is opened again | "Starting sound…" |
| The microphone falls asleep while it runs | The same | It counts as ended: `MIC_FAILED` | "does not work right now" |
| The computer slept | The core alone, by its two clocks. Neither the worker nor the port looks for it | The core ends the call and the queues, and the worker closes both devices | Not in voice |
| Chosen speaker gone or refused | List, or the opening fails | `OUTPUT_LOST`, then the system's default | "Now using" its name |
| No speaker opens | The same | `OUTPUT_FAILED`. The next change of the list tries again | "No speaker right now." |
| Chosen microphone gone | List, or the opening fails | `voice_route`: another one only in place of a headset, else `MIC_MISSING` | "Now using" its name, or "is not connected" |
| The person chooses another device in a call | The panel, not the port | Closes both, `OUTPUT_CHOSEN`, and opens again after the core's recovery | "Starting sound…", muted |
| Broken |
| Changed form: rate, channels, jack | The system says so | Opens the same device again. The microphone stays open while a speaker does that | "Starting sound…" |
| The sound system itself is gone | Every call fails | The worker ends, the core hears it | Not in voice, and a notice |

The delay must come from the sound system's own numbers. On Linux the
smoothed delay of libpulse was 0 ms right after a break and climbed to
260 ms, where 30 ms was steady before. The worker therefore counts from the
server's last answer.

Steps 2 and 3 change the sound path on Linux, so they land after the first
Linux release, with `tool/linux-voice.py` green on PulseAudio and PipeWire
and the owner's ears on it once.

#### Trying the Mac port

On macOS 14 or later, `app/macos/Runner/coreaudio_sound.mm` opens two
independent HAL output units. One plays and one records. Choosing the
computer's microphone leaves the headset free to play in stereo. The
callbacks share bounded queues with the worker. The worker converts
microphone samples to 48 kHz and counts the sound held by the converter.
After a break it discards that history along with the queued input.
The microphone permission reply belongs to one opening. A reply after
mute or leave cannot start a recording.

From the source root, with `FLUTTER_MACOS` set to the full path of the
cached `FlutterMacOS.framework`, these checks need neither the audio
libraries nor a device, a window or permission:

```sh
cmake -S tool/parts/sound -B target/mac-port -DCOREAUDIO_ONLY=ON \
  -DCMAKE_OSX_DEPLOYMENT_TARGET=14.0 -DFLUTTER_MACOS="$FLUTTER_MACOS"
cmake --build target/mac-port --target coreaudio_check voice_channel_check
target/mac-port/coreaudio_check
target/mac-port/voice_channel_check
```

`coreaudio_check` also builds without Flutter. `voice_channel_check`
uses Flutter's codec and an invented offer from an already loaded library.
The real worker runs separately against invented devices in `rules_check`,
beside `runner_check` and `settings_check` in `tool/parts/sound.sh`.

For a private app build, prepare the usual Mac API library and set three
absolute paths for the same architectures: `LALIA_VOICE_LIBS` to the
prefix from `tool/voice-libs.sh`, `LALIA_VOICE_ARCHIVE` to the static
`liblalia_voice.a` built with `opus,strong`, and `LALIA_NOISE_MODEL`
to the directory holding the three ONNX files from `tool/noise-model.sh`.
From `app`, `LALIA_MAC_VOICE=1 bash macos/build-voice.sh --release`
enables the runner and Dart together. Only the trial includes the microphone
usage text and audio-input entitlement. Device choices and gains last for
the window. Its `MediaBus` is shared across joins; films and pictures have
separate trials. The checks above cannot establish how a call sounds.

On some versions of Windows a forbidden microphone may open and give
silence. Then the screen would say "Listening", and the port has to ask
Windows for the switch itself.

#### One sitting on a real computer

No test can answer these. One friend on Linux is in the call, a Bluetooth
headset and a wired one lie ready. The order needs each device once.

| | Do | Right is |
| --- | --- | --- |
| 1 | Join, listen only | The friend is heard, and nobody asks for the microphone |
| 2 | Talk. On a Mac refuse at first; on Windows turn the switch in the settings off before | "Your system does not let Lalia use the microphone.", never "Listening", and the friend is still heard |
| 3 | Allow it, talk again | The friend hears it. Write down if the app had to start again |
| 4 | Built-in speaker and microphone, echo control off and then on; both talk at once | On: the friend does not hear themselves. Write down the line "voice delay" of the log |
| 5 | Turn the Bluetooth headset on in the call, and choose the computer's own microphone | The sound moves to the headset, stays good, and other programs do not get quieter |
| 6 | Choose the headset's microphone, then the computer's own again | It works, and the good sound comes back |
| 7 | Turn the headset off while talking | The speaker takes over, and the microphone stays the computer's own |
| 8 | Plug the wired headset in and out | As the system does with other programs |
| 9 | A film in the call; pause, jump, leave the call, join again | One output at a time, picture and sound together |
| 10 | Ten minutes of talk while the computer builds or copies something | Few breaks. Write down the line "voice call" |
| 11 | Close the lid in the call, open it after a minute | Not in voice, and the microphone sign of the system is off |

## Evidence required before release

* **Departure proofs.** A device and an issuer from another account
  can both sign an admission citing a nonexistent terminal. Check that
  neither that claim nor its withdrawal can displace the same origin,
  its handover or a lower sibling, in either order and after compaction.
  A legitimate delayed terminal must release the dependent admission.
* Measure retained records and bytes after compaction for a fixed issuer,
  alternating issuers and repeated device moves. Include exact terminals,
  contacts, opaque records, provisional state and frozen outbound views.
  Check that a new reader converges and that another pass requests no
  records. The `MAX_SET_IDS` ceiling on an incoming pass is not a storage
  bound: an inventory above that ceiling cannot be reconciled in one pass.

* **Signer metering is a release gate.** The [root tests](../backend/core/src/voice/room/tests.rs)
  check authenticated account credit against independent ledgers.
  The [admission test](../backend/core/src/voice/room/tests/sessions/merging.rs)
  spends one credit in another room, then alternates historical views,
  two retired devices and two relays. The fifth proof must leave the
  cached view untouched until the exact refill instant. Withdrawals,
  retained replays and another account's admission continue. The
  [detached frontier test](../backend/core/src/voice/room/tests/sessions/gossiping.rs)
  checks supplier charges for roots, admissions and replacements.
* Hegel traces drive the reducer with explicit events and virtual sample
  clocks. Check reverse commitments against independent fixed byte vectors
  and generated reciprocal offers. Permute joins, stale permission grants, mute, block, handoffs,
  competing accepts, revocation, disconnect, reorder and loss. Assert
  no unconsented transmit, no delivery to outsiders, bounded buffers,
  stable seats and eventual teardown. Exercise real loopback Iroh links
  including an ineligible third peer and concurrent file/watch traffic.
  Partition and heal every room size: reachable pairs keep audio, one
  departure does not end a group, identical signed sets and roster
  frontiers give a total seat
  order and one merged roster and bookkeeper regardless of record arrival
  order, including a missing mesh edge, concurrent admissions over capacity
  and a removed bookkeeper publishing after heal. Vary the receiver's
  prior election, stall a live bookkeeper, admit through a follower and
  require all valid seats to survive overflow without gate interruption.
  Compare the seat invariant against an independent model of signed past
  and verified roster, including removal concurrent with admission.
  Check removal of the sole founder, late confirmations crossing
  abandonment, double retirement without cascading loss of admissions,
  convergence after a pair timeout, no flush on unrelated roster edits,
  retention through the three churn patterns above, and convergence across duplicate,
  reordered and stalled pages with opaque records. Impair one path, then
  every path; verify the shared rate follows the worst with hysteresis.
  Generate Dart event traces including permission races, checking that a
  stale response cannot enable a mic or overwrite the current call and
  that the same roster and mute state are shown after every chat switch.
  Check each prefix: at most one pending action, nondecreasing peer revision
  per generation, cancellation retained until acknowledged, active mic only
  when Talking with gate open and no pending cancellation.
* Synthetic impulses, tones, speech-shaped envelopes and room responses:
  measure each unchanged speaker's left/right transfer before and after
  joins, mono compatibility, compressor curve, EQ depth and recovery,
  maximum reconstructed peak under full-scale overlap and silence after
  leave. Verify speech-band attenuation without broadband volume changes.
  Test single and double talk, drift, noise-only, abrupt route changes and
  video sync. Gate software speakerphone on measured echo reduction and
  near-end preservation, not merely a successful API call.
* The [native engine check](../backend/voice/engine_test.cc) runs 15
  independent Opus streams and adds a sixteenth without interrupting
  local capture. Measure each tone's left and right levels before and
  after reunion. Keep every binding but drop the new speaker's packets
  and require the same audibility test to detect just that absence.
  Then require silence on the first block after all
  departures. Report CPU per 10 ms block for receive, APM, local encode,
  decode and mix. This excludes remote tone generation, spectral checks,
  device I/O and network costs. Timing is diagnostic; measure real
  callback headroom and packet loss separately.
* Dart properties, Flutter widgets and Bombadil exercise every visible transition, denied access,
  narrow windows, keyboard and screen-reader controls, chat switching
  and simultaneous Watch Together. Use synthetic audio and a private
  Linux null sink/source; verify real packet flow and rendered samples.
  On PulseAudio the very first sound of a new null sink waits for up to two
  seconds, that of `pacat` as well (1.7 to 2.0 s, with any buffer). From then
  on a call is heard after 60 to 300 ms, also from a suspended sink. So this is
  the made-up speaker, and a scene that needs sound at once wakes it first.
  Require per-platform hardware results for speaker, headset, Bluetooth,
  permissions and interruptions before claiming support on that platform.
  Include these flows in our visual review before a release.
