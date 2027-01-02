# Local highlight trial

Use disposable profiles and the supplied examples only. This experiment
compares Wasm recommendations with Lalia's ordinary alerts. It cannot
change delivery. The Windows and Mac download recipes include a pinned
worker. The normal app still builds with the extension host disabled.
Packaging alone cannot establish confinement on either system.
The [mark lifetime table](marks.md) is a synthetic host experiment only.
The session table and
`tests/session.rs` cover whole-message marks, including edits, scrolling,
revocation and a worker stopping while a result is pending.

For writing, building, and testing Rust extensions, see the
[extension developer guide](../../doc/extensions.md).
The handwritten components here also serve as compatibility fixtures.

From the repository root use Rust 1.98.1, Python 3.11+ and on Linux the
libraries in `manifest.scm`. Windows needs Visual Studio with C++; macOS
needs Xcode. Use `python` for `python3` on Windows. The core bundles
SQLite on all three systems: Ubuntu 24.04's SQLite is too old for the
store. The script leaves out libfido2 on Windows and macOS.

```sh
cargo fetch --locked
cargo fetch --locked --manifest-path experiments/highlights/Cargo.toml
python3 -B experiments/highlights/check.py
```

On Linux the script uses OpenSSH `ssh-keygen` for the disposable author.
It also needs Clippy to check the installed launcher, passive host and
trial API separately against `tools/clippy-known.txt`. A new finding
stops the run before the worker tests.

The script builds the worker in its own workspace. It supplies the
absolute worker path to the API tests via `LALIA_HIGHLIGHT_WORKER`. The tests run
two [draw and reduce](reducing.wit) components on a disposable network:
`friends.wat` (highlight the substring `film`) and `quiet.wat` (simulate
a veto for direct mentions in the developer comparison only).
The existing alert model checks the actual frames and rings. The guest
sees only new eligible text and two facts in one chat. Closing the session
ends the grant. Reopening starts without a filter.

On Linux run `test_linux.py` without `CAP_SYS_RESOURCE` or `CAP_SYS_PTRACE`.
The test gives
one child a hard address-space limit below the worker's required limit.
Setup must fail without advancing the shared input file offset. The
test reads `/proc` on a normal launch after the compile handshake. It
needs `Seccomp_filters` in `/proc/PID/status` (Linux 5.9 or later) and
access to the child's limits. Once the worker has disabled dumps the
ordinary parent must lose access to the child's executable via `/proc`.
An inherited filter alone does not count. The test passes an extra open
pipe and checks for EOF while the worker is running.
A separate stand-in, `examples/streams.rs`, uses the developer launcher
and reports whether it has an empty environment, `/` as its working
directory, stderr on the null device and two separate pipes. It runs
no guest and receives no messages from the app.

The desktop crate exports path-based launch only with `developer`.
The disposable tests select both `developer` and `installed`. The
`highlight-trial` API selects only `developer`. Building the desktop
crate with `installed` alone gives callers no choice of worker path.

On Linux and Mac the disposable installation check builds the helper
and stand-in with `--release`. The first successful check reports the
digest time (including reading), final identity check and launch to `A`,
and `A` to `S` (including host checks, transfer and compilation). Total
time includes preparation and the sealed copy on Linux. Times are in
microseconds. If startup fails, the check prints the completed phases
and marks the others `incomplete` before failing. The original five-second
deadline covers the entire start. Only the example prints timings.

On Mac `check_macos.py` runs the installed stand-in in a disposable
`Trial.app/Contents/MacOS` with the pinned worker in `Contents/Helpers`.
It checks missing, redirected, changed and substituted helpers, a real
highlight and removal of the temporary files. The unconfined control
must succeed at the same four operations that Seatbelt must deny. The
lifetime tests keep stdin open while closing the last lifetime writer,
including a deliberately duplicated writer. See desktop startup.
This does not enable the Mac backend or change the app bundle.

`examples/capacity.rs` reserves the process limit of workers and one
separate installation check. It releases cancelled preparations and
times out a worker while a second continues to answer. A caller must use
`Running::shutdown`
and confirm success before publishing. Failed cleanup retains the
reservation. `Owner::cleanup()` collects just that runner’s workers.
`cleanup()` collects installation checks and workers whose owner is gone.
Run both outside the frame lock. A later cleanup never changes the outcome
of a failed check.
A separate test checks that Linux terminates a child with `SIGSYS` when
it calls `getpid` after installing the worker's filter.

### Disposable Linux installation

The Linux suite also needs Linux 6.3 or later with executable `memfd`
support. It builds the worker first and compiles its SHA-256 into the
desktop crate's optional `installed` launcher. `examples/installed.rs`
uses that launcher as a stand-in for `versions/7/lalia-app`. The test
moves the folder, runs from elsewhere and supplies misleading environment
variables. The stand-in looks only beside the running executable. It uses
the exact worker that was hashed, even if a second build would differ.

The stand-in checks that the file is regular and executable, copies at
most 128 MiB plus one byte, seals the copy and verifies its digest. It
rejects a changed file identity or change time before launch. A later
rename cannot change the sealed image. Only the supplied `friends.wat`
and a synthetic post run. Missing files, a mismatched build, an unavailable
`/proc` or a Linux policy that denies executable memory files or their
execution leave highlights unavailable. There is no alternate launch path.
The test requires a successful run on the test host and checks refusal
with a file descriptor limit. This does not establish compatibility with
a particular SELinux policy or a signed download.

The disposable app also accepts `?` at its test barrier. While it waits
before launch, the test checks the sealed image and digest in the host.
It holds the source open for writing during launch so Linux would refuse
to execute it directly. Before sending a post it checks confinement on the
running child. This requires `/proc/PID/task/PID/children`.
After a comparison or cancellation the app waits again so the test can
check for a child or pipes left behind before the app exits.

The Linux run also checks `lalia-api/desktop-extensions` separately with
GNU `nm` and Cargo. This optional host has no worker: it can review a
saved card and remove a package, including a damaged one. Installation
is disabled. The [review screen](review.md) renders text and exercises
the removal buttons in a disposable test only. Build it separately
from `highlight-trial`. The trial renders the separate install, approval,
start and result screens using the signed `friends` fixture. These are
text tests with synthetic posts. The app displays no marks.

The [desktop packs](../../doc/desktop-apps.md#extensions) select
`installed-extensions`, which uses only the pinned launcher. A verified
package from any publisher can request a supported list, directory,
message filter or command. Cards and local dates are unavailable.
The two `list` examples have different publishers. Remove one before
installing the other.
Extensions start off unless you select **Install and turn on**. Check this
build with `cargo build -p lalia-api --lib --features
installed-extensions`. API tests enable `test-support`, which this
build rejects. The default Cargo build selects neither extension feature.

`installation.py` links two callers with `rustc`. The first saves
invented attachments and closes the profile. The second reopens offline
with the installed API. A new publisher can install a package but cannot
replace another publisher's copy. A missing worker leaves
the same panel usable for another inspection. The check restores the
worker, installs the example, replaces it after reopening, then removes
it after another restart with the worker absent. With the worker back,
it checks both `list` collisions, runs a list alongside `friends`,
and checks that a drawing leaves the highlight view out of the next
frame. After removing the two extensions independently,
it exercises the list drawing
through the session, including a withheld permission, stale input,
off-screen changes and a fresh run. Fresh keys sign a different filter,
a list, commands and directories. The caller also checks that signed
but unsupported requests are refused and old copies can be removed.

`parallel.py` signs three siblings of `list` with a disposable key. It
links a temporary copy of the API against the installed build's libraries.
Only this copy can hold a submitted save
before the writer, and can expire the next two drawing deadlines. It fills
the worker limit with panes and reservations. The caller checks admission
order, displacement, stale input, receipts, usage, and chat and a sibling
save across both a timeout and a trap inside the signed guest.
The siblings use the flat format 3 checklist. Create a record, restart,
reject a creation confirmation on a targeted action and remove the
restored record with its own button.

### Linux window exercise

Use a fresh absolute directory for `inputs` and an executable temporary
filesystem with room for a private copy of the Flutter SDK. With the
app's pinned Flutter dependencies available offline:

```sh
(cd app && flutter test --no-pub test/extension_dialog_test.dart test/extension_adapter.dart test/extension_layout_test.dart)
python3 -B experiments/highlights/window.py prepare "$inputs"
python3 -B experiments/highlights/window.py ordinary "$inputs"
python3 -B experiments/highlights/window.py installed "$inputs"
```

The first command checks the dialog and the adapter, including a refused
exit while saving a draft and cancellation of a pending confirmation.
It compares the row and message body bounds with and without marks at
320 and 1280 logical pixels. The mock frames use different extension
names to check the tooltip, screen reader label and automatic stop
message. At 320 and 1100 pixels the same layout test records what
crosses the bridge while typing, submitting, closing, hiding and losing
access. Set `LALIA_PICTURES` to an existing directory to save both
windows. These tests create no new signed packages.
`prepare` stages the two normal libraries, the pinned worker, the
synthetic files and a separate profile maker. Each exercise makes a
new profile, closes it and opens it through the in-process bridge in
Flutter. The ordinary build must hide Review extension. The installed
build checks the saved file card, a bad signature, a different publisher,
a missing worker, Install, Turn on, a local mark on Mira’s message,
Settings, Turn off, a change of permission, Replace and Remove. It then
installs the list, adds an item, checks it, removes it and closes and
reopens the pane with unsubmitted text.
The private copy of `flutter_tester` is essential: the installed host
only looks for the worker beside the running executable. This exercise
starts real workers in a disposable profile with invented messages.

### Disposable Wayland demo

Run `demo_build.py` only on the separate demo branch with the GTK
profile guard and `LALIA_EXTENSION_DEMO` application ID. Those runner
changes stay off the integration branch. Use the same Linux tools image
as the private trial. It builds a media-free Flutter app with a separate
application ID, and pins the worker before building the installed API.
The normal starter and library checks apply. Keep it private: no release
metadata, signing, distribution archive or private fonts.

For an offline build, mount the pinned SDK's `hosted` and `hosted-hashes`
directories read-only under `$HOME/.pub-cache`. Supply the matching
Linux GTK artifacts and a private, persistent `CARGO_TARGET_DIR`.
Keep the image's own `impellerc` and `font-subset`. A copy of these
tools from a Guix SDK can require a loader absent from the image. In a
fresh trial image Flutter may try to update its own packages before
honoring the app's `--offline` flag. Prepare the tool itself first
using the SDK's lockfile and a writable copy of the SDK:

```sh
(cd /flutter/packages/flutter_tools &&
  FLUTTER_ROOT=/flutter /flutter/bin/cache/dart-sdk/bin/dart pub get --offline --enforce-lockfile)
(cd app && flutter --no-version-check --suppress-analytics pub get --offline --enforce-lockfile)
```

Use a fresh absolute output directory and the full revision as arguments.
After the window exercise, run `python3 -B experiments/highlights/window.py
seed "$inputs" --originals "$output/originals"` on the test machine.
It mounts the new directory at `/demo/profiles` in a private loopback
namespace with just the signed example copied there as `friends.lalia`.
The profile maker and its test hooks stay outside the demo. The
[launcher](demo/start) uses the same mount point, so a
saved attachment remains usable after moving the folder. See the
[walkthrough](demo/README.md).

### Private Silverblue check

The Linux suite checks the folder inventory. **No suite builds the
archive.** This separate, offline diagnostic is for a disposable x86-64
Linux guest. Use a clean source tree with the dependencies already cached,
the Guix toolchain above, GNU binutils and an executable build directory:

```sh
CARGO_TARGET_DIR="$PWD/target" python3 -B experiments/highlights/linux_folder.py \
    "$(git rev-parse HEAD)" "$PWD/diagnostic.tar.gz"
```

The script builds a release worker with source paths remapped, strips
it, then compiles its SHA-256 into the stand-in. It measures sizes before
and after stripping and with gzip, checks the Linux loader and libraries,
and refuses home paths. It uses only local license files. For crates
with no separate text, check the reported uses of the Wasmtime license
and LLVM exception from the same source revision. The dependency list is
an estimate from Cargo metadata. Rust toolchain notices, system libraries
and the full source offer need separate distribution review. Matching
builds with a shared cache do not establish reproducibility with a clean
cache or a different home directory.

Compare the archive's SHA-256 against the builder's result before unpacking
it in a new writable directory. The enclosed checksums catch copying
errors; they do not authenticate the archive. As an ordinary user run:

```sh
python3 -I highlights/silverblue.py
```

The guest needs Python 3.11+, the system loader, glibc and the GCC runtime.
It needs no network, elevated privileges, Lalia installation or changes to
policy. The command reports SELinux mode and `vm.memfd_noexec` when
readable, checks the folder and exercises the embedded `friends.wat` on
`film`, a missing worker and a changed worker. It reports matching denials
visible in the user's journal. An empty result cannot rule out a denial.

On 2026-12-26 the offline Fedora Silverblue 45 rehearsal ran this check
after both trial apps had closed. The archive from `cb67017ee` had SHA-256
`b5f180a1b63b5d4f72fbb4e30662d80f57d2cecafa60476bc962481b443a18d3`.
The inventory, `film` match and both worker refusals passed (exit 0)
with SELinux enforcing and `vm.memfd_noexec=0`. The journal query returned
1, so visibility was inconclusive. This check covers the disposable
launcher on that guest. Stricter executable-memory policies and a packaged
application remain untested.

## Share the example as a file

For manual OpenSSH `lalia-extension` signing, packing with
`target/debug/examples/highlights`, and sharing `.lalia` files, see
[Manual packaging outside `lalia-kit`](../../doc/extensions.md#manual-packaging-outside-lalia-kit)
and [Give it to your friends](../../doc/extensions.md#give-it-to-your-friends).

In this local trial, a developer can install the exact `friends.wat` example
by confirming its digest and setting `LALIA_HIGHLIGHT_WORKER` to the trusted
worker's absolute path. Use a new disposable library directory. The CLI worker
gets only synthetic cases. Other components are available for inspection only.
An install never grants live access.

## Mutation checks

On Linux the script also checks 18 faults in the [synthetic mark
model](marks.md), 24 in stopping one extension,
ten in the [passive review](review.md), 18 in consent,
14 in the host policy and example guest, eight in the
signed package reader and 48 in the library and its review dialog. Only
the guest tests need a worker. Each fault must fail the expected assertion.
The unchanged controls run before and after each group of faults. To run
those checks alone after fetching dependencies:

```sh
python3 -B experiments/highlights/mutations.py
```

On Windows the same command checks three faults in the worker's rule
against new machine code (`src/dynamic_code.rs`), on Mac three in its memory
ceiling (`src/memory.rs`) and three in the probe of its signature
(`src/hardened.rs`). `check.py` runs them there. Each needs the
system that enforces the rule.

The **Desktop highlight trial** workflow runs Linux on relevant pull
requests. Manual dispatch includes Windows x64 and both Mac architectures.
A passing run exercises the examples and failure paths; assessing OS
confinement requires separate native review.
