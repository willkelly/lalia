# Native input checks

The [Linux typing test](first-network.md#linux-desktop) uses GTK's simple
input method on Xvfb. It checks messages at the receiving peer, not just
the visible draft. Test any engine upgrade with the actual release bundle.
The runner depends on Flutter handling keys before GTK text input and on
the default-priority GTK callbacks draining before idle work. The string
channel carries no key data, text or conversation identifiers.

The runner asks Dart to acknowledge each key press before forwarding
the next one. Only Dart knows when a shortcut moves the keyboard: even
an ordinary digit can switch conversations during an Alt+J jump. When
the target changes, the reply waits for the frame that builds the new
composer and applies the focus request. Ordinary typing and submission
need no frame. The test switches twice inside one burst and checks the
exact text in **each** conversation at the other peer.
With a dead accent pending, GTK simple drops it on a switch.
Check that returning to the first composer submits the
committed draft on the first Return, including when a selection was
temporarily covered by preedit.

Repeat with GTK's GNOME header bar. This exercises client-side key
redispatch. `python-xlib` captures actual XInput Return release times;
the test reports adjacent equal timestamps. A run with no collisions
checks the messages but does not demonstrate the same-timestamp case.
The X11 and Wayland drivers give Flutter a private AT-SPI bus for its
accessibility plug and make GLib criticals fatal in the tested application.

```sh
guix shell python python-xlib xorg-server xdotool setxkbmap xev dbus at-spi2-core -- \
  python3 tool/linux-typing.py "$bundle" --header-bar
guix shell python python-xlib xorg-server xdotool xev ibus dbus at-spi2-core -- \
  python3 tool/linux-typing.py "$bundle" --header-bar --ibus
```

On Linux a preedit belongs to the original field. Reset the input
method on Escape or a change of field, including
a move to a button or a dialog. GTK simple and IBus XKB cancel a dead
key. An engine that commits on reset, such as IBus Hangul, commits in
the original field. Type `caf`, dead acute, Alt+2, `e`, Return, Alt+1,
Return: the second chat receives `e` and the first `caf`. In a stack
the same switch into a draft `pr` must give `pre`. Staying in one
field still produces `café`.

Flutter shares one GTK input context across the view's text clients
and does not expose it on `FlView`. The runner observes GTK's public
preedit signals. The hooks are process-wide: this runner has a single
view and no other native text fields. A `GtkIMMulticontext` that starts
a preedit while the view has focus is tracked weakly until preedit-end,
even between keys. Revisit that association before
adding another native editor. Dart requests `gtk_im_context_reset`
over the key fence even for focus changes made without a key. The
reply lets it restore a selection collapsed by GTK's empty preedit.
GTK simple puts the cursor at the selection start; IBus can report
the previous preview's cursor instead, then move the cursor again
when the daemon hides the preedit. If the native client hasn't seen
the restored draft yet, that second update can repeat the temporary
deletion (`stack` → `stac`). The runner brackets Flutter's handling of
each empty change during reset and separately brackets preedit-end:
Flutter sends the full editing state again from that handler, even
when the text hasn't changed. Only the controller that restored the
selection ignores a repeat of that deletion. Close the bracket even
if Flutter sends no update and the IM keeps the preedit open: a later
cut or Backspace deleting the same text is a real edit. Observe
preedit-end after reset too, for the late cursor move. A new reset
retires the old selection even if that end never arrived.

Chat and shared notes keep the preview in the field, out of the draft
and note edits. A shared note keeps the field's original version while
composing so that the final edit can merge with changes from a peer.
If the note closes before reset replies, a confirmed replacement still
goes to that note with the original field text and drawn version.
Cancellation and unconfirmed previews produce no note edit.
Backspace goes to the IM during composition. GTK simple can send an
empty preedit and preedit-end both when cancelling and just before
committing. The runner reports the end after those signals, ahead of
the next key. If the selection is temporarily missing and no commit
replaced it, the field restores it. With `selx`, Shift+Left, dead acute,
Backspace, the field and a subsequent Return should both give `selx`.
Typing `e` instead of Return should give `sele`, as should using Escape
instead of Backspace.

Run the burst and multiline checks through a private IBus daemon and its
US keyboard engine as well. Both paths test US international dead keys;
Ctrl+Shift+U hex entry is tested on GTK simple. `--hangul` also checks
two-set Korean before and after the XKB run. It runs twice in fresh
profiles: first with stock Hanja keys, then with Hanja bound to Alt+F9
so that pressing Alt alone does not commit the syllable
before the switch. In a single pane, type `3219`, Left, Shift+Space,
`gksrmf`, Alt+2, `7`, Return, Alt+1, Return. At Alt+2, `한` is committed
and `글` is pending. Check for `321한글9` in the first chat and `7` in
the second. The driver also switches back mid-syllable: select the
`8` of `586` in the second chat, type `sk`, switch to the first chat
and back, then type `4`. Expect `5나46`. The stack check covers Backspace
and a switch with both fields mounted. The driver requires `im-ibus.so` and
checks the selected engines.

Let GTK reset before sending the old draft back to the platform.
Otherwise a late preedit update can overwrite a commit in a mounted
field. Flutter can also detach the client before delivering its final edit.
When GTK commits exactly the pending candidate during reset, the runner
reports that fact in the reply. The original draft controller can then
keep the confirmed text even if the field has gone away. A later focus
change must not release the next key before that reply arrives.

GTK 3's IBus key snooper can consume a dead key before it reaches the
view's queue. Asynchronous processing can also repost keys across a
focus change. At startup the runner sets `IBUS_DISABLE_SNOOPER=1` and
`IBUS_ENABLE_SYNC_MODE=1`, even when inherited as `0`. This keeps IBus
in GTK's regular input filter, in key order, with the user's engine and
layout. A slow daemon can delay input. For links, registration pages and
exported files the Linux `lalia/launch` channel restores both original
settings (including absence) on a dedicated GDK launch context.

```sh
guix shell python xorg-server xdotool setxkbmap xev ibus dbus at-spi2-core -- python3 tool/linux-typing.py "$bundle" --ibus
IBUS_ENABLE_SYNC_MODE=0 IBUS_DISABLE_SNOOPER=0 guix shell python xorg-server xdotool setxkbmap xev ibus ibus-hangul dbus glib:bin at-spi2-core -- python3 tool/linux-typing.py "$bundle" --hangul
```

On Wayland distinguish GTK's IBus module from a compositor running
`ibus-wayland`. Test on an isolated seat with Xwayland disabled, a
private session bus and a persistent virtual keyboard with a real
US international keymap. Check the loaded GTK module. With no external
IM the Wayland module can handle dead keys locally. With `im-ibus.so`
the GTK key filter handles composition as on X11.

`tool/linux-wayland` builds a virtual keyboard and a standalone GTK 3
control in a temporary directory and starts its own headless Sway and
D-Bus session. It needs a short temporary path for Unix sockets. On
Guix, from the checkout, run e.g.:

```sh
export VIRTUAL_KEYBOARD_XML="$(guix build -S wtype)/protocol/virtual-keyboard-unstable-v1.xml"
wl() {
  guix shell --pure --preserve='^VIRTUAL_KEYBOARD_XML$' -m desktop.scm \
    pkg-config sway python ibus ibus-hangul dbus glib:bin at-spi2-core -- \
    env CC=clang tool/linux-wayland "$@"
}
wl --entry
wl --entry --bridge
wl "$bundle" --plain
wl "$bundle" --bridge
wl "$bundle" --bridge --no-auto-ibus
wl "$bundle" --bridge --auto-ibus
wl "$bundle" --bridge --auto-ibus --hangul
wl "$bundle" --auto-ibus
wl "$bundle" --ibus-compat
wl "$bundle" --bridge --ibus
wl "$bundle" --bridge --hangul
wl "$bundle"
wl "$bundle" --ibus
wl "$bundle" --hangul
wl "$bundle" --reuse
```

`--entry` runs `tool/gtk-entry.c` without the bundle. It and `--plain`
inject `ab`, Return, `cd`, Return on plain US, followed by keypad Enter
to finish. `--bridge` tests that same burst through `ibus-wayland`.
Set `IBUS_WAYLAND` to the helper's path outside Guix if necessary.
The driver prints the compositor's key and text-input events. For the
compositor path (`--entry --bridge` or `--bridge --no-auto-ibus`), it
waits for a keyboard grab and a forwarded Control release. A merged line
fails these controls on affected versions. The other runs use US international.

`--reuse` first starts a preedit on a second multicontext and checks
that the runner releases its listener when the real context takes over
without an intervening end. The test IM keeps one preedit open. F6
starts `가`, Alt+2 resets it, F7 changes the empty preedit to `나`
without a new start, and Alt+1 must reset it too. The next digit
would otherwise commit `나` into the first chat. A nonempty change
rearms reset; an empty notification from the last reset does not.
When the module omits the new start, the multicontext tells Flutter
to start at the current selection before forwarding the change.
Otherwise the next replacement can use the previous client's range.

The final F6 starts another `가`. As soon as the test IM reports it,
a separate GtkEntry takes focus and submits `ab` and `cd`. F7 and `5`
back in Lalia must give `가나5`, not `나5`. The runner queues window
focus loss behind outstanding presses because Flutter can keep the same
focused text client across the entire window switch.

F8 starts `다`, which cancels on reset. F9 repeats the empty notification
without ending the preedit. Select the second digit of `12`, press F8,
Escape, F9 and Backspace, and submit. Repeat with `34` and Ctrl+X.
The peer must receive `1` and `3`.

With `im-wayland.so` and a compositor IM, `text-input-v3` commits
arrive separately from key events. On Sway 1.12 with GTK 3.24.52 and
IBus 1.5.34, a burst of `ab`, Return, `cd`, Return can give `abcd` at
the first Return, even in a plain `GtkEntry`. GTK applies commits while
GDK is still queuing the key events. The view's fence cannot recover
their original order. With ibus-hangul 1.5.5 the bridge also received
Return presses but forwarded only releases in Hangul mode. Check both
streams when diagnosing this path.

On Sway, Lalia prefers direct GTK IBus by default. It recognizes `sway`
in `XDG_CURRENT_DESKTOP`, falling back to `SWAYSOCK` when the desktop
is unspecified. GNOME, KDE and sessions advertising Fcitx in `XMODIFIERS`
or `QT_IM_MODULE` keep their defaults. `LALIA_WAYLAND_IBUS=0` disables
the preference and `1` requests it explicitly. Even an empty
`GTK_IM_MODULE` takes precedence.

The runner asks the existing session bus asynchronously for the process
owning `org.freedesktop.IBus`. Fcitx can own that name too. Only a
confirmed `ibus-daemon` executable (including Guix's `.ibus-daemon-real`)
qualifies. The check runs while GTK opens the display. At the first idle
dispatch, before creating the view, use the result only if the owner has
been verified via `/proc`. Never wait for the bus, start a daemon or
switch during typing.
On Wayland, only GTK's `wayland` preference changes, to `ibus:wayland`.
GTK looks up the modules in order, so a cache without IBus retains the
Wayland module. This leaves the environment of external programs intact.

`--bridge` checks that the same daemon and engine now handle letters
and Return in one queue via `im-ibus.so`, with neither override set.
The helper binds the seat but does not grab the keyboard for this
client. Add `--hangul` for both Hanja profiles. `--auto-ibus` sets
`LALIA_WAYLAND_IBUS=1`; `--ibus` explicitly sets `GTK_IM_MODULE=ibus`.
Without a daemon the driver checks for `im-wayland.so`. `--ibus-compat`
checks that same fallback with `dbus-test-tool` owning the IBus name.

In particular, GNOME Shell 49.5 with Mutter 49.4 on a headless virtual
monitor delivered plain US letters and Return as `wl_keyboard` keys,
without `commit_string`, through `im-wayland.so`. The two submissions
were separate with the Shell-started IBus daemon and with its executable
unavailable in the private mount namespace. To check this separately
from Sway, start `gnome-shell --headless --no-x11 --virtual-monitor=1400x900`
in a fresh session with private buses, home and runtime directory.
The isolated Guix check used `desktop.scm`, `gnome-shell`, `mutter`,
`gsettings-desktop-schemas`, `dbus`, `glib:bin`, `python`, `python-dbus`,
`iproute2` and `libcap`, with a GTK module cache containing both Wayland
and IBus. No X server, session manager or system services were required.
Use Mutter's RemoteDesktop session on that bus to create a keyboard,
leave overview, and inject evdev presses and releases 30, 48, 28, 46,
32, 28, 96 after keyboard focus and text-input enable. Check the loaded
GTK module, the actual daemon processes and the Wayland trace. Check the
active group in `wl_keyboard.modifiers` against `wl_keyboard.keymap`;
here group zero was English (US), with an ordinary apostrophe. A plain
layout alone doesn't mean GNOME hasn't started IBus.

Also check with the desktop's own input method. With a pair of windows:

1. Send consecutive lines immediately after the last character. Start
   the next line while Return is still down. Check both ends of each line.
2. Hold Return across a window switch. Release it, return to the original
   window and send a new line. Neither window should repeat a submission.
3. Use Shift+Return and paste multiline text. Each submission should be
   a single message. While composing, use Return to accept a candidate;
   only a later Return should send the completed draft.

Windows and macOS use different native text input paths. Run these checks
on both before publishing desktop builds for those systems. Browser and
widget tests cannot establish the native ordering.
