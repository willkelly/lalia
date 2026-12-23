# Publish a Linux release pair

Every `<release>.tar.gz` goes with `<release>-src.tar.gz`. Build both from
the same clean Git checkout as the original [Guix pack](first-network.md#relocatable-linux-archive).
First [collect the sources and resolve the reviews](linux-materials.md).
Require both a successful **full** collection in `$work/materials` and
the [linked kit](linux-materials.md#prepare-the-linked-source-kit)
in `$work/preview` with reviewed tables in `$work/links`. Use the same
Flutter SDK checkout and original pack for both. Keep the full collection
and any `--internal` rehearsal pair private. **Never publish `store.tar`**
or any archive containing it. Older full-collection pairs are not releases.

From the repository root, with `archive` and `work` as in the collection
instructions, choose a **new directory** whose name includes the target
architecture. Keep the inputs unchanged. Use an existing work directory
outside the checkout and the materials. Allow room for both downloads,
an unpacked binary, temporary source downloads and a private compressed
copy of the full collection (about 11 GiB on the x86-64 rehearsal).
The builder needs Guix, GNU coreutils, network access, permission to
execute files on the work filesystem and the [relocation gate's host
prerequisites](linux-relocation.md).

```sh
set -e
release=lalia-$(git rev-parse --short HEAD)-linux-$(uname -m)
tool/linux-release "$archive" "$work/materials" "$work/$release" \
  "$sdk" "$work/preview" "$work/links" > "$work/$release.log"
```

`tool/linux-release` creates private staging and `TMPDIR` on the output
filesystem. It runs both offline test suites, downloads and checks the
linked sources with `linux-links.py --live` and reopens the compact
archive against the reviewed file set. Both downloads use Python and
zlib from `channels.scm` in pure Guix shells. It separately verifies the full
collection under private staging, requires matching notices and Guix
roots, binds the binary to the compact archive's exact SHA-256, then
runs `tool/linux-pack-check` on the original Guix pack and on the final
binary. Each check runs **both** user namespaces and PRoot in the pinned
Guix shell. It verifies the pair again, reconstructs the Guix
source plan from the live builder store and requires the two hashes to
match the ones from assembly. Keep the collection's Guix revision and
store derivations available until this check passes. It catches inputs
omitted from both `materials/guix.json` and `materials/store.tar`.
Finally `check-rebuild` repeats binary assembly using the notices from
the finished source archive and requires the same binary SHA-256.

Only after all checks pass does a single rename make `$work/$release/`
available. An existing destination blocks the release. Keep the log.
After approval, publish only these two files together with the SHA-256
hashes printed at the end of the log:

* `$release.tar.gz` omits the Guix outputs' `share/info`, `share/man`
  and manual pages, examples and generated assets under `share/doc`.
  It also omits [unused tools and development files](linux-materials.md#check-the-final-binary-archive)
  and keeps license texts, credits and change notices. The assembler copies
  retained tar records verbatim and adds `notices/` and `SOURCE.sha256`
  at the top level. The latter gives the exact filename
  and SHA-256 of the source download. The hash in `notices/THIRD-PARTY.txt`
  identifies the **original** Guix pack used for collection.
  The assembler also hard-links the build record, `notices/guix/` and
  `notices/supplements/guix/` under the installed app's `share/notices/`.
  Both relocation engines can then read them from the mounted store.
  Verification checks each link against the companion's notice inventory.
  If Guix runs an already installed store copy instead, choose the extracted
  `notices/` directory in **Licenses and source**. The build records must match.
* `$release-src.tar.gz` contains the linked kit under `materials/`:
  project and Worker sources in `lalia.tar.gz`, notices, Guix recipes,
  the Cargo index, SDK patch, locks and verified source links. Start
  with `materials/BUILD.md` and `materials/library-links.html`. The
  reviewed notices are identical in both archives.

Include the release architecture and Git commit in the release notes.
The Linux source set resolves both GNU/Linux targets but only certifies
compilation on the release architecture. For macOS or Windows, use the
same Git revision and `cargo fetch --locked` for platform-specific inputs.

The assembler checks the original pack against the collector's index.
Verification checks the completed reviews, the archived files against
`materials/SHA256SUMS` and the Git commit inside `materials/lalia.tar.gz`.
It recomputes the [binary SHA-256 inventory](linux-materials.md) in the
pack and requires the full checked build stamp to match the copy in
`materials/notices/lalia-build.txt`. Cargo, pub and both npm lockfiles must
match the checkout. In the internal collection the Linux source registry
must match the collected archive list, locked crate hashes and index
hashes in the release evidence.
The index must include every locked registry version, even for other
targets. The hosted pub archives must match `app/pubspec.lock` exactly.
The npm archives must match the exact set of Worker inputs in
`materials/notices/worker/SOURCE.json` and their locked SHA-512 hashes.
Verification regenerates `materials/registry-links.json` from the locks,
Linux Cargo selection and Worker inputs and compares its exact bytes.
The Flutter dependency index must match `tool/flutter-deps.sha256`.
Each indexed Git revision needs an archive in the internal collection
and a verified source link in the compact kit.
The internal check verifies the pinned dav1d `doc/PATENTS` in `store.tar`
and both source-root copies. Public verification checks the kit's root
`PATENTS`, component notice and provenance, derives the fixed inputs
from the supplied recipes with Guix, regenerates the source page and
rejects `store.tar` in either download. It unpacks the compact kit into
temporary storage; the full collection is streamed.
With the same inputs, basename and Python/zlib toolchain, staging file
dates, permissions and the location of the work directory do not affect
the result.

## First public client release

Wait for the complete set of client binaries. Port and test the native
engine on Windows and macOS and qualify the mobile clients on devices.
A Flutter runner compile check alone does not qualify a client. Review
each platform's packaging, signing, notices and source offer.

Obtain approval for the exact files and hashes before publishing. Serve
the approved files from Cloudflare R2 through a download path on
`auth.wilk.dev`, linked from the site. Display the SHA-256 next to each
file, including the companion source archive. Check the downloaded bytes
against the approved hashes. Keep private fonts and internal collections
out of the bucket.

## Recheck a pair

Full verification requires Guix to read the recipes, including the
recursive hashes of directory inputs. From the same clean checkout,
verify a copy against the release log:

```sh
guix shell python python-pyyaml python-packaging git -- python3 tool/linux-distribution.py verify \
  "$work/$release/$release.tar.gz"
```

Use the pinned Guix on `PATH` to read the recipes. On the original
builder, append `--guix "$(command -v guix)"` to repeat
the live store comparison. The release command always does this.

After checking the published hashes, a recipient without Guix can check
the binary's reference to the companion from the download directory:

```sh
tar -xOf "$release.tar.gz" SOURCE.sha256 > SOURCE.sha256
sha256sum -c SOURCE.sha256
```

## Run the offline tests separately

The distribution tests use stand-ins for the external gates in a tiny
checkout. The release command runs the real gates.

```sh
(
  set -e
  TMPDIR=$(mktemp -d "$work/tests.XXXXXXXX")
  export TMPDIR
  trap 'rm -rf -- "$TMPDIR"' EXIT
  guix shell python python-pyyaml python-packaging git coreutils tar util-linux -- python3 tool/linux-materials-test.py
  guix shell python python-pyyaml python-packaging git coreutils -- python3 tool/linux-distribution-test.py
)
```
