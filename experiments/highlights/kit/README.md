# Write a shared list in Rust

This Linux trial runs a signed extension on invented data. The list starts
with a name. Anyone who can write in the channel can rename it, tick an
item, edit it in place or remove it. The app has no installation pin for
the author example.

## Build the tools

Use Rust 1.98.1 with the `wasm32-unknown-unknown` target, the Linux
[trial dependencies](../README.md) and OpenSSH. From the repository
root, build the worker first. The kit checks the executable beside it
against the digest supplied at compile time.

```sh
export CARGO_TARGET_DIR="$PWD/target/author"
cargo build --locked --manifest-path experiments/highlights/Cargo.toml --bin lalia-highlight-worker
worker="$CARGO_TARGET_DIR/debug/lalia-highlight-worker"
pin=$(sha256sum "$worker")
LALIA_BUILD_WORKER_SHA256="${pin%% *}" cargo build --locked --manifest-path experiments/highlights/kit/Cargo.toml
export PATH="$CARGO_TARGET_DIR/debug:$PATH"
unset CARGO_TARGET_DIR
```

## Try the example

In an empty scratch directory, make a disposable signing key. Keep both
key files outside the project. Only build source you trust: Cargo can
run build scripts on your computer.

```sh
ssh-keygen -t ed25519 -f publisher
lalia-kit new picnic
cd picnic
cargo test --locked --workspace
lalia-kit build --key ../publisher
lalia-kit test picnic.lalia
```

The last command uses the signed file. It compares the controls against
`model.json`, splits generated histories between writers, and checks
reunion, restart and a fresh reader on loopback. On a reduction mismatch,
keep the signed file and the small `reduction-….json` case together.
Run the printed `lalia-kit replay` command before rebuilding.

## Make a change

Try changing “Add item” in `src/lib.rs` and rebuilding. The model should
report the old and new labels. Update the expected controls in `model.json`
and test the same signed file again. A control describes its role, label,
operation, target position and checked state. A missing target is `null`;
position zero names the first entry in that history.

Each creation starts its own group. The example starts with a selection
of list titles. **Open** selects a title and the items linked to it.
Each **Add item** field supplies one link, leaving 896 UTF-8 bytes for
the item. **Edit** targets that item directly and allows 1,016 bytes.
A button supplies its own bytes and links. Omit the initial selection
effect for a pane that starts with all groups. The kit checks the handles
and compares drawings across splits and restart.
Pages include at most 48 groups beside the pin and 255 visible records
in total. The 16 KiB data budget includes the pin; the first unpinned
group can exceed this byte budget.

* `draw` receives the visible entries and returns rows of controls. Derive
  each control key from the item's ID so a row can move. Name the item on
  its own Remove button so an edit also invalidates a press on the old name.
* `reduce` sees one original followed by changes in signed order. Return
  the positions to keep, whether to draw each and any sort keys or intervals.
  A removed item keeps both the original and its removal hidden. A late
  edit cannot revive it. Only offer positions in `free` that are safe
  to erase permanently, even if another device erases a newer change.
* `pane.json` uses the same two signed lines for every project. List the
  places, formats with their kinds, commands and optional `cleanup` in
  `declarations`, and the requested access in `rights`. Separate words
  with one space. The `operations` describe example inputs for model tests.
  Set `retained` on each original kind to the most inputs its group
  needs, including the original (1–254, default 254). Try lowering the
  item's bound from 3 to 2 and running `test` on the same signed file.
  Keeping both the newest Set and Edit with the item must exceed 2.
  The kit checks 300 changes per kind, reunion and restart.
  Omit `cleanup` to forbid automatic erasure. Drawing and reduction never
  save anything.

## Arrange people and channels

From the scratch directory containing `publisher`:

```sh
lalia-kit new neighbours --directory
cd neighbours
cargo test --locked --workspace
lalia-kit build --key ../publisher
lalia-kit test neighbours.lalia
```

`draw` in `src/lib.rs` returns the destinations to show, once each, in
display order. Use references from this page only. Two people can have
the same name. Lalia supplies their visible labels and handles navigation.
The component gets no messages or private chats and cannot save changes.

Ask for the least information you need. For example, set `rights` in
`pane.json` to `"people"` for names alone, then rebuild. People and
channels can be granted separately. `Access::Withheld` means the detail
was omitted; `Unknown` means it was requested and granted but unavailable.
`Known(0)` is an actual unread count. The test exercises permission
subsets and changes the references on restart. See the
directory rules.

## Make a shared calendar

Start in the scratch directory containing `publisher`:

```sh
lalia-kit new dates --calendar
cd dates
cargo test --locked --workspace
lalia-kit build --key ../publisher
lalia-kit test dates.lalia
```

`FIELDS` in `src/lib.rs` declares a required title and an optional
description. Keep their positions stable when you add fields. An older
editor can then preserve newer fields. Remove `save-on-press` from
`pane.json` for a read-only calendar. The signed file requests access;
each person decides whether to grant it for a particular channel.

`reduce` chooses the winning edit before the host checks overlap.
`draw` orders the month by local date, with all-day events first.
Timed entries use Unix milliseconds, so a repeated hour can contain
two different instants. All-day entries use days since 1 January 1970.
Both kinds include the start and exclude the end. For example, an all-day
event on 12 March starts on 12 March and ends on 13 March. A month includes
events that started earlier and continue into it.
The dated pane rules
describe how simultaneous changes and removals work.

The CLI checks the signed drawing with up to 255 events, then repeats
the questions with new references in a fresh worker. For a package that
requests saving, it also opens throwaway profiles on loopback. Two
members edit the same event offline. The test compares both calendars
with the winning signed edit, restarts one, adds a fresh reader and
checks that a removal hides the event for everyone. This trial has no
installation pin, automatic cleanup or reminders.
