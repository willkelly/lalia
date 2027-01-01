# Writing Lalia extensions

A Lalia extension is a signed `.lalia` file containing a small WebAssembly
component with two pure exports—`reduce` and `draw`—and zero imports. It has no
access to files, the network, the clock, other extensions, or host APIs. Lalia
runs it inside a confined worker, renders native controls from its output,
checks permissions, and signs and syncs any saved records across peers.

The authoring kit (`lalia-kit`) runs on Linux today; the finished `.lalia` file
works on Linux, Windows, and macOS.

## What runs in v0.0.3

Each extension uses one source at a time:

* **Supported in v0.0.3:**
  * **Shared-record panes** (such as shared lists, with or without `cleanup`)
  * **Directory panes** (sorting or filtering people and channels)
  * **Marks beside messages** (`beside`)
  * **Slash commands** (`/command`, including optional randomness and posting)
* **Later (not in v0.0.3):**
  * **Shared calendars** (`--calendar` / `local-date`)
  * **Message cards** (`card`)

Any package requesting an unsupported or unknown declaration or right shows
**This extension needs a newer Lalia.**

## Build the tools

You need Rust 1.98.1 with the `wasm32-unknown-unknown` target, OpenSSH
(`ssh-keygen`), and the Linux libraries listed in `manifest.scm` (see the
[trial dependencies](../experiments/highlights/README.md)).

From the repository root, build `lalia-highlight-worker` first, then build
`lalia-kit` with that worker's SHA-256 pinned at compile time. The kit checks
the worker executable beside it against that digest before running any guest
bytes.

```sh
export CARGO_TARGET_DIR="$PWD/target/author"
cargo build --locked --manifest-path experiments/highlights/Cargo.toml --bin lalia-highlight-worker
worker="$CARGO_TARGET_DIR/debug/lalia-highlight-worker"
pin=$(sha256sum "$worker")
LALIA_BUILD_WORKER_SHA256="${pin%% *}" cargo build --locked --manifest-path experiments/highlights/kit/Cargo.toml
export PATH="$CARGO_TARGET_DIR/debug:$PATH"
unset CARGO_TARGET_DIR
```

## Quick start

In an empty scratch directory, create an Ed25519 signing key outside your
project directory, scaffold the shared-list example, run its unit tests, build
the signed `.lalia` file, and test it:

```sh
ssh-keygen -t ed25519 -f publisher
lalia-kit new picnic
cd picnic
cargo test --locked --workspace
lalia-kit build --key ../publisher
lalia-kit test picnic.lalia
```

Keep both key files outside the project, out of the component, and out of test
profiles; only the signing step in `lalia-kit build` reads the private key.
Only build Rust source you trust, because Cargo can run build scripts on your
machine.

### Commands

* **`lalia-kit new NAME [--directory | --calendar | --dice]`** — creates a Cargo project
  in `NAME/` with the locked `lalia-pane` guest library, `src/lib.rs`,
  `src/tests.rs`, `pane.json`, `.gitignore` (`/target/`, `/*.lalia`), and (for
  shared-record panes) `model.json`. [Dice](#roll-dice) adds `src/dice.rs`
  and `cases.json`. Package names must be 1–32 lowercase
  ASCII letters, digits, or hyphens, starting with a letter.
* **`lalia-kit build --key PATH`** — compiles release Rust (`--offline
  --locked`) for `wasm32-unknown-unknown` with an 8 MiB linear memory cap
  (`--max-memory=8388608`), wraps the module as a component with
  [`reducing.wit`](../experiments/highlights/reducing.wit), checks exports,
  imports, size (≤ 1 MiB), and an empty probe in the real worker, signs the
  header with OpenSSH in the `lalia-extension` namespace, verifies the finished
  `NAME.lalia`, and prints its byte size, publisher key, and whole-file
  SHA-256. A failed build leaves any previous `.lalia` file intact.
* **`lalia-kit test FILE.lalia`** — verifies that exact signed file against
  `pane.json` (no private key needed) and exercises it in the real confined
  worker. For commands it checks `cases.json` with fixed inputs and no posting.
  For shared-record panes it checks `model.json`, splits generated
  histories between offline writers, checks reunion, restart, growth bounds,
  and a fresh reader on loopback, and reports the digest, seed, covered kinds,
  first difference, and a minimized replay if anything fails.
* **`lalia-kit replay FILE.lalia reduction-….json`** — replays a saved
  reduction mismatch. When `lalia-kit test` finds a reduction disagreement, it
  writes a small `reduction-….json` case in the project directory containing
  the digest, seed, pane, minimized group in signed order, and split bitmask
  (bit *i* selects change *i* for the first reduction; both sides have original
  0, and the remaining changes are delivered in reverse order and then again in
  order, merging by signed position). Keep the signed `.lalia` file and its
  `reduction-….json` case together and run the printed `lalia-kit replay`
  command before rebuilding.

## Project anatomy

### `pane.json` and requesting rights

Every project uses `pane.json` to supply the signed package header:

```json
{
  "name": "picnic",
  "declarations": "pane:home format:3:0,1,2,3,4,5 cleanup",
  "rights": "read-own save-on-press",
  "operations": [
    { "kind": 0, "value": "text",  "target": null, "retained": 2 },
    { "kind": 1, "value": "text",  "target": null, "retained": 3 },
    { "kind": 2, "value": "check", "target": 1 },
    { "kind": 3, "value": "empty", "target": 1 },
    { "kind": 4, "value": "text",  "target": 1 },
    { "kind": 5, "value": "text",  "target": 0 }
  ]
}
```

* **`name`** — the package name (`1–32` lowercase ASCII letters, digits, or
  hyphens, starting with a letter).
* **`declarations`** — space-separated declarations of places, record formats
  with their kinds (`format:<format>:<kind,...>`), commands, and optional
  `cleanup`. Omit `cleanup` to forbid automatic erasure. Omit unused parts.
* **`rights`** — space-separated access requests. A place by itself grants
  nothing; Lalia enforces what the package may do, and each person controls
  what to grant.
* **`operations`** *(shared-record panes, test model only)* — describes example
  inputs for `lalia-kit test`: `kind`, `value` (`"text"`, `"check"`, or
  `"empty"`), `target` (`null` for an original, or an original kind number for
  a change), and optional `retained` on each original kind (`1–254`, default
  `254`, counting the original itself). `operations` and `retained` never enter
  the signed header and do not change what Lalia accepts.

**How Lalia presents rights:** on a first install, Lalia ticks the rights the
file asks for in advance and the person can untick any of them. On an update,
too, a newly requested right is ticked in advance (marked as new), while
anything the person unticked before stays unticked. Ask only for the rights
your extension really needs, and make sure it still works cleanly when a box is
unticked.

#### Supported `declarations` and `rights` combinations (v0.0.3)

| Extension kind | `declarations` | `rights` |
| --- | --- | --- |
| Shared-record pane | `pane:home format:<id>:<k,...>` (optional `cleanup`) | `read-own` (optional `save-on-press`; `cleanup` requires `save-on-press`) |
| Directory pane | `pane:home` | Any subset of `people`, `presence` (needs `people`), `channels`, `unread` (needs `channels`) |
| Beside-a-message mark | `beside` | `shown-text mark` |
| Slash command | `answer command:<word>` | `argument` (optional `random`, optional `post`) |

Format `<id>` must be a positive `u32` (non-zero). Command `<word>` follows the
same naming rule as package names (`[a-z][a-z0-9-]{0,31}`) and cannot override
built-in commands (`/reply`, `/msg`, `/join`, `/query`, `/nick`, `/help`,
`/me`, `/poll`).

### The `lalia-pane` guest library and `src/lib.rs`

The locked `guest/` crate (`lalia-pane`) handles definite-length CBOR
encoding/decoding, wire bounds, ignoring extra trailing request fields, and the
common UI tree (`View`, `Entry`, `Change`, `Reduction`, `Drawing`, `Leaf`,
`Control`, `Selection`, `Effect`, `Access`, `Source`, `Destination`, `Field`,
and `Local`).

In `src/lib.rs`, you supply two pure functions:

* `pub fn reduce(format: u32, entries: &[Change<'_>]) -> Reduction`
* `pub fn draw(view: &View<'_>) -> Drawing`

Neither function can make host calls, read a clock, or save data.

### `model.json` and making a first change

Shared-record projects include `model.json`, an independent list of test
expectations so two broken empty panes cannot vacuously agree. Each entry pairs
a `history` with expected `controls`, where each control is
`[role, label, kind, target_position, checked]`:

* `role`: `1` = Button, `2` = Checkbox, `3` = Field
* `target_position`: `null` for a missing target, or the zero-based index of
  the targeted entry in that history
* `checked`: boolean for checkboxes, `null` otherwise

To verify the feedback loop on the `picnic` template:

1. Change `"Add item"` in `src/lib.rs` and run `lalia-kit build --key ../publisher`.
2. Run `lalia-kit test picnic.lalia`. The model check reports the old and new
   labels.
3. Update the expected label in `model.json` and run `lalia-kit test picnic.lalia`
   again on the same signed file.

You can also test the `retained` growth bound: lower kind `1`'s `retained`
value in `pane.json` from `3` to `2` and re-run `lalia-kit test picnic.lalia`
on the same signed file. Keeping both the newest `Set` and `Edit` alongside the
item requires 3 retained entries, so the test fails as expected.

## Shared-record panes

### Groups, selections, and paging

* Each creation (record with `target == 0`) starts its own group. Direct
  changes to that original belong to the same group.
* Both `reduce` and `draw` receive an opaque `author: u32` (equal across one
  member's devices, fixed at acceptance; compare only for equality) and
  `mine: bool` (covering all of the viewer's devices). Record handles and
  author numbers are scoped to a run—never store them in saved record data.
* On the initial empty installation/startup probe, `view.selection` is `None`.
  Return `Effect::Initial(Selection::Kind(k))` to open on one original kind
  (as `picnic` does for list titles), or omit the effect to start with all
  groups.
* `Leaf::Page(key, label, enabled, state, Selection::Linked(id))` switches
  selection and local pane state without saving: it pins that visible original
  and shows groups whose originals link directly to it. **More** and **First**
  paging buttons are supplied natively by Lalia.
* Each page holds at most **48 groups beside the pin** and **255 visible
  records** in total. The **16 KiB** visible data budget includes the pin,
  though the first unpinned group may exceed 16 KiB so the page can advance.

### Links and byte budgets

* A record may link to up to **8** visible originals of the same package in the
  same channel. A change cannot link to its own grouping original.
* The whole record body—including links—must fit in **1,024 bytes**. In
  `picnic`, an **Add item** field attaches one link to its list, leaving **896
  UTF-8 bytes** for the item text; **Edit** targets the item directly with no
  link and allows **1,016 bytes**. A button supplies its own CBOR bytes and
  links.
* Missing linked targets appear as `None` in `entry.links` (render as
  **Missing**). Link handles never authorize actions.

### Writing `draw`

* **Columns and leaves:** return `Drawing::rows(rows)` (1 column) or up to 8
  nonempty columns (which stack on narrow screens). Supported leaves for a
  shared-record pane are `Leaf::Text`, `Leaf::Button`, `Leaf::Checkbox`,
  `Leaf::Field`, `Leaf::Author(id)`, `Leaf::Time(id)`, `Leaf::Cell(symbol,
  tone, spoken)` (tone `0` default, `1` accent, `2` warning, `3` dim), and
  `Leaf::Page`.
* **Stable control keys:** derive each positive control key from the item's
  `id` (for example `id * 4 + offset`), never from row position. Focus and
  in-progress drafts follow the key when rows move.
* **Name the item on destructive buttons:** put the item's current label on its
  Remove button (for example `Remove milk`, with a placeholder and a key tied
  to the name entry if the label is blank). A concurrent rename then changes
  the button leaf and invalidates an in-flight press on the old name.
* **Native fields and metadata:** only Submit sends field text. The host binds
  a press to its focused pane and exact target, even across a redraw. Use
  `Leaf::Author(id)` and `Leaf::Time(id)` to display native member names and
  local timestamps without exposing them to guest code.

### Writing `reduce`

* `reduce` receives one original at index `0`, followed by its exact direct
  changes in signed `(stamp, device, event)` order (even if the original's
  clock ran ahead), up to 255 inputs per group.
* Return `Reduction { keep, free }`:
  * `keep` lists strictly increasing `(position, show, Option<Key>)` entries,
    where `Key` is `Key::Sort(i64)` or `Key::Interval(i64, i64)`. Retaining any
    change requires retaining `0`; showing any change requires showing `0`.
  * `free` lists strictly increasing positions safe to erase permanently. It
    must be empty unless `cleanup` is declared in `pane.json`.
* **Associativity (split law):** `reduce(reduce(A) + B)` must agree with
  `reduce(A + B)` on exact retained identities, `show` flags, and keys when
  merged in signed order (if `reduce(A)` is empty, compare with
  `reduce(original + B)`). Winners and `free` offers must not depend on the
  viewer (`mine`).
* **Removals:** a removed item must keep both its original (`0`) and its
  removal in `keep` with `show = false` so a late edit cannot revive it.
* **Drop vs. `free`:** omitting a change from `keep` leaves it on disk. Only
  put a position in `free` if erasing it permanently is safe even if another
  device erases a newer change (for example, do not free an older `Set` or
  `Edit` if erasing the current winner could make it matter again). Only offer
  `0` in `free` when the group is permanently over. When space reaches 80% of
  the channel allowance, the next saving press asks Lalia to permanently erase
  disposable entries saved from this device before saving the new record.
* **What `lalia-kit test` checks:** for generated cuts and arrival orders
  (including repeated delivery, changes before their target, simultaneous
  renames, and deletions), it verifies the split law and compares visible
  drawings, actions, and selections against a cold read. To check growth before
  a removal can hide it, it adds **300 changes per kind** one at a time, then
  splits even and odd changes and merges in signed order, checking `retained`
  at each step (for example, at most 2 inputs for a list title, 3 for a list
  item, and 2 for a calendar event), followed by a late removal and a fresh
  worker. Passing these finite histories does not prove a bound for every
  possible input an author might accept.

## Directory panes

A directory pane sorts or filters people and channels without touching message
history or saving records.

From the scratch directory containing `publisher`:

```sh
lalia-kit new neighbours --directory
cd neighbours
cargo test --locked --workspace
lalia-kit build --key ../publisher
lalia-kit test neighbours.lalia
```

* Declare `pane:home` with no record format; `reduce` returns
  `Reduction::default()`.
* Each page holds at most **64 entries**. `draw` receives `view.directory`
  (`Destination` rows with `name`, `source`, and an opaque 16-byte `reference`)
  and returns one column of single-leaf rows (`row.leaf()`, producing
  `Leaf::Destination`), each at most once, in display order, with empty local
  state.
* Use references from the current page only—leaving the page, hiding the pane,
  or changing grants expires them. A wrong source, stale reference, extra
  caption, or trailing data invalidates the whole reply.
* Two people can have the same name (missing names fall back to "Unnamed
  member" or "Unnamed channel"). Lalia supplies visible labels, opens
  destinations, and provides **More** and **First page**. A change in who or
  which channels belong in the granted directory returns to the first page. The
  component receives no messages or private chats and cannot save changes.
* The starter template orders connected people first, then other people, unread
  channels, other channels, and finally archived channels, sorting by name
  within each group. You can change the order or omit rows in `draw`.
* Request only the rights you need from `people`, `presence`, `channels`, and
  `unread` (for example, set `rights` in `pane.json` to `"people"` for names
  alone, then rebuild). People and channels can be granted separately.
* Handle partial grants using `Access<T>`:
  * `Access::Withheld` — detail was omitted (not requested or not granted).
  * `Access::Unknown` — requested and granted, but currently unavailable.
  * `Access::Known(v)` — known value (for example, `Known(0)` is an actual
    unread count).
* `lalia-kit test` sends invented pages for every subset of requested rights,
  validates the returned references, and repeats the questions with fresh
  references in a new worker on restart.

## Marks beside messages and slash commands

Both places use the same two-export component interface
([`reducing.wit`](../experiments/highlights/reducing.wit)) with zero imports,
an empty `reduce`, and empty local state.

### Marks beside messages (`beside`)

* **Header:** `declarations: beside`, `rights: shown-text mark`.
* **`draw` input:** `Place::Beside { text, names_me, answers_me }` with no
  records or sources. Installed extensions always receive `false` for
  `names_me` and `answers_me`; Lalia skips the user's own messages and
  spoilers.
* **`draw` output:** either an empty tree (do not mark; CBOR `83 80 40 f6`) or
  one column containing one row with a single `Leaf::Mark` (mark locally; CBOR
  `83 81 81 81 81 04 40 f6`).
* Marks stay local to this device; the extension cannot read other channels,
  send messages, or change notifications.

### Slash commands (`answer command:<word>`)

* **Header:** `declarations: answer command:<word>`, `rights: argument` (plus
  optional `random` and/or `post`).
* **`draw` input:** `Place::Answer { argument, random }` with no records or
  sources. `argument` is single-line UTF-8 of at most 1,024 bytes.
* **`draw` output:** one column of single `Leaf::Text` rows—a title (≤ 128
  bytes) followed by 1–8 lines (≤ 1,024 bytes combined). Plain text only: no
  control characters or Unicode bidirectional overrides.
* **Randomness (`random`):** on the first call (`random: None`), a command may
  either return a normal answer (for example help text) or return empty columns
  with `Effect::Random(size, maximum)` (`1..=1024` random bytes, `1..=1031`
  maximum joined answer bytes). If the user granted randomness, Lalia calls
  `draw` once more with that random block and enforces the `maximum` byte bound
  on the reply. For a command requesting `random`, an answer on the first
  call stays private even with posting enabled. Use it for help and errors.
* **Posting (`post`):** without `post` granted, only the submitting person sees
  the answer privately (with an option to copy it into the composer). With
  `post` granted, a completed command posts the joined lines once in that
  channel labelled with the extension's name and publisher (without triggering
  `@mentions`).

### Roll dice

After [building the tools](#build-the-tools) from this checkout, start in
an empty directory. Keep the publisher key outside the generated project.

```sh
ssh-keygen -t ed25519 -f publisher
lalia-kit new dice --dice
cd dice
cargo test --locked --workspace
lalia-kit build --key ../publisher
lalia-kit test dice.lalia
```

[Install `dice.lalia`](#give-it-to-your-friends) in a channel. Allow the
submitted argument and **Use random numbers**. Untick **May post the answer
as my message** to try it privately. Submit `/roll 4d6kh3 + 2` there. With
posting enabled, everyone can read a result like this without installing Dice:

> Dice 1: 4d6kh3 + 2 → 6 (2) 5 4 → 17

`kh3` keeps the highest three. Parentheses mark discards; earlier dice win
ties. Try `/roll 2d20kl1` to keep the lower die, or `/roll 2d6 - d4 + 3 fire`.
`d4` means `1d4`. Dice accepts `2D20KL1` too, prints the notation in
lowercase and preserves the label. Semicolons separate groups of faces in
request order.
Use 1–200 dice in total, 2–1,000 sides per die, and optionally one final
word as a label. Dice rejects overflow and rolls that might exceed 1,024
UTF-8 bytes before asking for randomness.

`src/dice.rs` uses rejection sampling on the random block supplied by Lalia.
Friends can check the arithmetic from the faces shown. The roll happens on
the device of the person who types it, so the package label cannot prove
the roll was fair.

For your own command, edit `pane.json`, `src/lib.rs` and `cases.json`.
Each case gives the literal `argument`, expected `title` and `answer`
(join multiple lines with `\n`). Include `random` as a hex prefix, padded
with zero bytes to the requested size, only if you expect a second call.
For example, `"0500010004000300"` supplies the four little-endian words
5, 1, 4 and 3 for the example above. Cases stay outside the signed package.

### Manual packaging outside `lalia-kit`

A `.lalia` file consists of three parts concatenated in order:

1. Six newline-terminated UTF-8 lines (≤ 8 KiB together with the signature):
   `<ssh-ed25519 public key>`, `<name>`, `<declarations>`, `<rights>`,
   `<component byte length>`, `<lowercase hex SHA-256 of component>`.
2. The OpenSSH armored signature of those exact six lines in the
   `lalia-extension` namespace (`ssh-keygen -Y sign -n lalia-extension`).
3. The unmodified WebAssembly component bytes (1 B to 1 MiB).

To package a handwritten component without `lalia-kit`, you can build the
`highlights` example in the local trial crate
(`target/debug/examples/highlights --help`): it generates the six-line header
from your **public** Ed25519 key, lets you sign that header with OpenSSH, and
packs the header, signature, and component into a `.lalia` file without ever
reading your private key.

## Shared calendars (later)

`lalia-kit` already includes a `--calendar` starter so you can experiment with
dated panes locally, though desktop v0.0.3 does not yet enable `local-date`
(installing a calendar package shows **This extension needs a newer Lalia.**).

From the scratch directory containing `publisher`:

```sh
lalia-kit new dates --calendar
cd dates
cargo test --locked --workspace
lalia-kit build --key ../publisher
lalia-kit test dates.lalia
```

* The starter manifest declares `pane:home format:2:0,1,2` (`0` = Create, `1` =
  Edit, `2` = Remove with empty data) and requests `read-own save-on-press
  local-date`. Remove `save-on-press` for a read-only calendar.
* `FIELDS` in `src/lib.rs` declares the native form fields (by default a
  required `Title` and an optional multiline `Description`, up to 8 fields).
  Keep existing field positions stable when adding new fields so older editors
  preserve newer fields. The native editor encodes Create and Edit payloads as
  CBOR `[all_day, start, end, fields]` within the 1,024-byte body limit.
* `reduce` selects the winning edit (using signed order) and returns
  `Key::Interval(start, end)` before the host tests month overlap. `draw` emits
  `Leaf::Form(&FIELDS)` followed by `Leaf::Date(id)` ordered by local date,
  with all-day events first.
* **Time representation:**
  * **Timed events** use Unix milliseconds, so a repeated daylight-saving hour
    can hold two distinct instants.
  * **All-day events** use civil days since 1970-01-01.
  * Both kinds include `start` and exclude `end` (`start < end`). For example,
    an all-day event on 12 March starts on 12 March and ends on 13 March.
  * A month includes events that started earlier and continue into it.
* `lalia-kit test` exercises the signed drawing with up to 255 events and
  repeats with fresh references in a new worker. When `save-on-press` is
  requested, it also starts throwaway loopback profiles where two members edit
  the same event offline, compares both calendars against the winning signed
  edit, restarts one peer, adds a fresh reader, and checks that a removal hides
  the event for everyone. The calendar starter does not include automatic
  cleanup or reminders.

## Limits

| Limit | Value |
| --- | --- |
| Signed header + signature | ≤ 8 KiB |
| Wasm component size | ≤ 1 MiB (zero imports) |
| Guest linear memory | ≤ 8 MiB (`--max-memory=8388608`) |
| Turn time (including IPC) | 50 ms, one outstanding call |
| `beside` filter | Stops after 3 consecutive timeouts or 8 in the last 64 completed questions |
| Startup handshake | 5 seconds |
| Request / reply CBOR | ≤ 512 KiB request, ≤ 64 KiB reply (definite-length CBOR) |
| Drawing tree | ≤ 8 columns, ≤ 64 rows, ≤ 256 leaves, ≤ 8 leaves/row; text ≤ 1,024 B |
| Local pane state | ≤ 4,096 bytes (in memory only, never saved to disk) |
| Record body | ≤ 1,024 bytes including up to 8 links |
| Inputs per group in `reduce` | ≤ 255 |
| Page size (records / directory) | ≤ 48 groups beside pin, ≤ 255 visible records, 16 KiB data / ≤ 64 directory rows |
| Save rate / channel space | 120 saves/minute per `(publisher, name)`; 50 MB default per channel |

## Give it to your friends

Post the `.lalia` file in a chat. Your friends choose **Download** on the
attachment, then **Review extension**. They check the channel if one is
shown, untick any access they don’t want, and choose **Install and turn on**.
They can also choose **Install only** to save their choices and turn it on
later in **Settings → Extensions**.

Lalia enforces the sandbox, rights, and limits for every signed extension; the
publisher key and whole-file SHA-256 are also available under **Details** if
someone wants to confirm which copy they received.

To ship a **new version** of your extension, sign it with the **same key and
package name**. Keep your signing key safe: losing the key means publishing a
separate extension whose old shared entries stay behind in the channel.
