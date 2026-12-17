# Sources and notices for a Linux release

For a linked source kit, start with [Rebuild or modify](#rebuild-or-modify).
It includes `recipes/` and verified source links. `store.tar` is an internal
verification artifact, not a download. Release preparation requires
both the full internal collection and the checked linked kit.

## Collect on the builder

Collect on the builder **before garbage collection**, from the clean commit
used for the [release build and pack](../README.md#linux-desktop). Retain
the original pack store path, the Flutter SDK Git checkout (for a wrapper,
use its writable SDK, not the wrapper's directory), and a local Guix Git
checkout containing the `channels.scm` commit. `guix describe` must report
that Guix revision. Keep the two Guix font outputs in `app/fonts/README.md`
available too. `tool/linux-build` stamps `data/lalia-build.txt` with the
clean Git revision, resolved rustc, `rustc -vV`, binary SHA-256 inventory
and completed checks. The inventory covers `lalia-core`, `lalia-peer`,
the `lalia` runner, `data/icudtl.dat` and every file under `lib/`,
including the Flutter engine, `libapp.so` and plugins. The build verifies
the installed drivers against Cargo's outputs and sets their final runtime
paths **before** hashing and testing. Guix packs those bytes directly.
Each release attempt removes the previous stamp. Plain `release` records
`checks none`; local edits and exported trees build as `unverified`.
Collection, relocation and release verification recompute the inventory
and require a matching stamp from the
[checked release build](linux-playback.md#native-check) at this commit.
Collection also checks the compiler, records the pack SHA-256 and saves
the verified stamp as `notices/lalia-build.txt` in the materials.

Build the [Worker and its notices](../cloudflare/README.md#worker-notices-and-corresponding-source)
at that same clean commit first. Keep its checked output and installed
packages available. The collector runs `node notices.mjs --check` in a
pure Guix shell with Node 26.12.1 and Git from `channels.scm`. It copies
`SOURCE.json` and `THIRD-PARTY.txt` from `.cloudflare/notices/` into
`notices/worker/` in both release archives.
Never copy private configuration or build output into the source set.

```sh
archive=/gnu/store/…-lalia-tarball-pack.tar.gz
sdk=/absolute/path/to/flutter
guix_repo=/absolute/path/to/guix
work=/absolute/path/to/disk-backed-work
collect() {
  guix shell -m manifest.scm python python-pyyaml python-packaging git tar gzip nss-certs \
    -- python3 tool/linux-materials.py "$archive" "$sdk" "$guix_repo" \
    "$work/cache" "$@"
}
collect "$work/first" --notices-only
```

Use an existing work directory outside the repository. The output must be
new. This first pass downloads locked packages, missing workspace
notices and the pinned Guix sources for missing component notices.
It **exits nonzero** on
unresolved reviews, before large source downloads. Check the diagnostic:
a download or provenance failure must
be fixed, not waived. Reuse the cache with a new output path.

## Inspect before distributing

* Read `first/notices/THIRD-PARTY.txt` and `first/notices/REVIEW.json`.
  The index includes tests and all locked pub packages. Automatic recognition is
  limited to specific normalized MIT, Apache-2.0, BSD-3-Clause,
  BSD-2-Clause, ISC, 0BSD, Unlicense, CC0-1.0, Zlib and Unicode-3.0 bodies.
  A simple choice among these licenses (including historical Cargo `/`
  for OR) can use one matching text. The index names the selected license
  if other alternatives are missing. Expressions containing AND require
  all named texts. Extra or unrecognized texts need review. For pub the
  collector can infer a single recognized license from the text. Unknown,
  mixed, missing or conflicting evidence needs review.
  Speex and SpeexDSP 1.2.1 both install the Xiph BSD-3-Clause
  text; check the manual separately. For `zstd-sys` check the BSD
  alternative in `zstd/lib/zstd.h` against the library, generated
  bindings and legacy decoder grants; retain `zstd/COPYING` too.
* Guix `license` fields are hints from same-name, same-version packages
  and their replacements at the pinned revision. A private variant can
  share that name. Check the actual derivations and sources. Semicolons
  separate Guix labels without assuming AND or OR. Review GPL-2.0-only
  flags in context: code loaded into the app, a separate program, and
  data shipped alongside it may have different consequences.
* For [SQLCipher](storage-sqlite.md#engine-decision), review the mixed
  `Modified BSD; Public Domain` finding against the pinned Community
  source. The two identical `LICENSE.md` and `LICENSE.txt` files carry
  Zetetic's BSD-3-Clause terms, including the binary notice and
  non-endorsement clause. `LICENSE.sqlite` is the SQLite dedication from
  `src/sqlite.h.in`. Keep both grants, not a choice between them. Check
  the `crypto3` output against the current Guix OpenSSL replacement:
  only `libcrypto.so.3` and its Apache-2.0 `LICENSE.txt` belong there.
  The Rust bindings use that external SQLCipher build, not a second
  bundled SQLite or OpenSSL. Include the Linux test dependencies in
  the locked registry even before the drivers use the library.
* `notices/flutter` includes the **packed** `NOTICES.Z` decompressed,
  `sky_engine` and SDK notices, plus the original Material Icons font.
  The Linux build disables icon subsetting and checks the full font
  against [its pinned hash](../app/fonts/MaterialIcons.sha256). Collection
  checks the font declared in the packed `FontManifest.json` against
  both that hash and the SDK file. The remaining manifest must match the
  pubspec families exactly. Collection requires a notice for each family
  including Material Icons, checks the text fonts and notices against the
  checkout and rejects unlisted fonts. Flutter's notices must include the
  complete `lalia` license.
  `notices/fonts` covers the app's own font files. For crates missing a
  top-level license the collector looks in the GitHub workspace at the
  commit in the verified crate's `.cargo_vcs_info.json`; `origin.txt`
  identifies recovered texts. For Automerge 0.12.0 the recorded commit
  isn’t available upstream. The collector pins the workspace notice to
  the `rust/automerge-0.12.0` release commit for that exact crate SHA-256.
  All 184 original files match `rust/automerge/` there (compare
  `Cargo.toml.orig` to `Cargo.toml`, excluding Cargo’s generated manifest,
  lockfile and VCS metadata). The crate itself always comes from the lock.
  For `iroh` and `iroh-relay` 1.7.0 keep the additional Tailscale BSD
  notice from each crate **and** the project's MIT and Apache texts
  recovered from the recorded workspace commit.
  Check that the workspace terms apply.
* Review `characters` and `web` beyond their BSD code licenses. Keep
  `characters`' Unicode License v3 for its data and derived grapheme
  tables. Keep the CC BY-SA 3.0 text, contributor credits and NFD
  conversion note for the Wikimedia test samples. The release owner
  cleared the samples in `characters` 1.4.1 with these credits,
  including the embedded encyclopedia attribution. Keep `web`'s MDN
  article links, Mozilla Contributors credit and CC BY-SA 2.5 terms with
  the adapted documentation. The linked preview points to the original
  pub archives and reproduces these credits beside the links.
* Cargo uses the pinned toolchain's crates.io sparse cache. Populate it
  with `cargo fetch --locked` first. The collector resolves the workspace
  separately for `x86_64-unknown-linux-gnu` and `aarch64-unknown-linux-gnu`,
  with all features, including build and test dependencies. It collects and reviews the union
  of those crates, including Iroh and Automerge. `notices/cargo-linux.json`
  lists the archives and checksums of the local registry index files.
  Cargo needs index records for **all** locked versions to resolve the
  original lockfile, even for platforms that don't build on Linux. Only
  their metadata is included, not their archives. A later upstream yank
  can change that metadata; retain the reviewed registry with the release.
  Full collection uses
  a fresh cache to compare both frozen dependency graphs and compile
  the workspace tests with `cargo test --workspace --no-run --frozen`
  for the builder's architecture.
* For `self_cell` 1.3.0 select **Apache-2.0** from the crate's
  `Apache-2.0 OR GPL-2.0-only` declaration. Include `LICENSE-APACHE`,
  retain both texts and record this choice in the input-bound review.
* Use MIT where `futures-channel` 0.3.34 offers MIT or Apache-2.0.
  Its `src/mpsc/queue.rs` has separate BSD terms. The collector copies
  Dmitry Vyukov's entire notice to `LICENSE.queue.txt` beside the crate
  licenses in both archives. The same notice applies to the queue in
  librsvg's `futures-channel` 0.3.32 build input.
* Keep the original crate licenses, `ATTRIBUTION.txt` and the separate
  `adaptations/LICENSE-APACHE` for `sha2`, `tower` and `zlib-rs`.
  Use MIT for RustCrypto's `sha2` code; the Mbed TLS adaptations are
  Apache-2.0 and AArch64 only. Tower credits Finagle's PeakEWMA; retain
  its Apache NOTICE even though the `load` feature is off. Keep the
  zlib and zlib-ng notices, the Tokio and simd-adler32 MIT terms and
  the Vector Class Library Apache-2.0 credit with `zlib-rs`. The
  comparison releases in the credits identify the notices, not
  necessarily the exact code revisions used by each author.
  Recheck the default driver features for both targets, separately
  from the all-features source graph. The release owner accepted the
  Vector Class Library change markings in `zlib-rs` 0.6.9. Its AVX512
  source cites the library as a reference. Link the unchanged upstream
  crate.
* `netlink-packet-core` 0.9.0, `netlink-proto` 0.13.0 and `netlink-sys`
  0.9.0 declare MIT, but their `LICENSE-MIT` is MITNFA. Keep the exact
  text in each crate's notices, including the condition on bug-report
  contacts for distributions with substantial functional changes. The
  crates here are unmodified. Their `.github/workflows/license.yml`
  files are CI configuration. At the next dependency update check for
  releases incorporating the upstream corrections
  ([packet-core](https://github.com/rust-netlink/netlink-packet-core/commit/f80753bfabaf3e3bc8ec492eaa06d580deb81aba),
  [proto](https://github.com/rust-netlink/netlink-proto/commit/b9e761d28d198c6b08b5c49f84e99592e58d8510),
  [sys](https://github.com/rust-netlink/netlink-sys/commit/2a27adb65ab8dbb2bbbe5845b780940eb0ac89d5)).
* `genawaiter-0.99.1.crate` declares MIT but omits the license file.
  Lalia supplies the [standard MIT text](../tool/notice-supplements/MIT.txt)
  as `notices/cargo/genawaiter-0.99.1.crate/LICENSE.supplement`. The
  adjacent `origin.txt` credits John Simon from `Cargo.toml`'s
  `package.authors` field, without inferring a copyright holder or year.
  The collector checks the exact crate SHA-256, author and license
  declaration. Review the text and attribution together in `REVIEW.json`;
  both files are part of the review evidence.
  For `genawaiter-macro`, `genawaiter-proc-macro`, `binary-merge`,
  `enum-assoc` and `inplace-vec-builder`, the pinned archives instead
  offer MIT or Apache-2.0 without a license file. Lalia selects MIT and
  supplies the same MIT text, retaining the [Apache-2.0 alternative](../app/fonts/Roboto-LICENSE.txt)
  in `LICENSE-APACHE`. Neither text came from the crate.
  Check the individual author credits and declarations in `origin.txt`;
  the macros and `genawaiter` have different authors.
* `notices/worker/SOURCE.json` identifies the running code by its inputs
  and hashes. Review `notices/worker/THIRD-PARTY.txt` against the shipped
  chunks, including generated modules. Both the app and Worker use the
  project `LICENSE`. The collector checks the packed license, source
  instructions and all font notices against the checkout. Worker review
  is specific to each build.
* `notices/npm` covers every package contributing code to the Worker.
  The collector matches each checked `SOURCE.json` **package path** to
  `cloudflare/package-lock.json`, including nested installs and the tools
  that generate the Rolldown runtime and Cloudflare virtual entry. A
  `dev` flag does not exclude a generator. Collection and release verification
  both require the paths to match the rendered chunks' npm inputs and
  virtual generators exactly. A virtual module eliminated during rendering
  can only refer to a generator already used by a rendered module.
  The notices-only pass verifies the distinct tarballs against their
  SHA-512 pins, checks package identity and collects the license evidence,
  including top-level notices such as `THIRD-PARTY-LICENSE`. Review
  generated code and its preferred sources even when the generator's
  license text matches.
* Read `notices/guix/*-ffmpeg-*/ffmpeg-{version,L}.txt` and the adjacent
  copies of the actual license files. The pinned FFmpeg 8.1.2 builds with
  `--enable-gpl --enable-version3` for the combination with Apache-2.0
  shaderc. Its `-L` must report GPL version 3 or later. Check the linked
  codecs, gst-libav and other modules separately. `guix/relocation` under
  `notices` covers the Guix launcher sources. Resolve redistribution terms
  for the combination with Lalia's [AGPL-3.0-or-later license](../LICENSE).
  Include the [copyright and license notice](../README.md#license).
* Review dav1d 1.5.3's Alliance for Open Media Patent License 1.0,
  including the Necessary Claims condition in §1.2.1 and Defensive
  Termination in §1.3. The collector checks
  `doc/PATENTS` against the [pinned fixed input and digest](../tool/notice-supplements/dav1d.sha256).
  It copies the text to `materials/PATENTS` and
  `notices/guix/*-dav1d-1.5.3/PATENTS` in both archives. The adjacent
  `PATENTS.sha256` identifies the original path within the restored inputs.
  Both notice files enter the review digest. Review other implementations
  such as libaom and SVT-AV1 with their own patent notices.
* The runtime excludes CUPS. Collection and release verification reject
  CUPS outputs, including older client-only packs. Reassess the upstream
  `NOTICE`, changes and exceptions before reintroducing the client.
  Build-time sources can still include CUPS.
* Check the **binary** inventory separately from source inputs. The pack
  excludes desktop wallpaper and icon themes, kexec-tools, CD readers,
  Python and the Rust and GCC compilers. It needs GCC runtime libraries.
  The stamped Rust compiler remains a source root for the standard library.
  `tool/linux-runtime.scm` builds GTK with eight original fallback icons
  from `tool/gtk-icons.py`, and keeps the MIME database without its updater.
  The GTK file chooser uses local paths and omits the cloud provider
  sidebar. HarfBuzz retains GLib and Graphite support without the separate
  `harfbuzz-icu` binding, the only user of system ICU. Flutter's own
  `icudtl.dat` and its notices remain required.
  `tool/linux-pack.scm` installs the original file chooser icons from
  `tool/linux-icons` as fallbacks and retains the IBus GTK client and its
  notices; the host runs the daemon and setup tools.
* For [supplemental Guix notices](../tool/notice-supplements/guix),
  each pin file names the exact output, gives the review question and
  identifies fixed sources by store basename. Each upstream section starts with an
  archive SHA-256 or `checkout` and the original store name. Following
  lines pin a notice's SHA-256 and original path. An optional third field
  selects bytes `[start:end)` (a single number means `[0:end)`). A comma
  joins non-overlapping ranges in file order; hash the concatenation. For a
  slice from a checkout, a fourth field pins the entire source file.
  The collector copies the pins to `upstream.sha256` beside `upstream/`
  in the output's notice directory. A `supplied` section lists SHA-256s
  and filenames in the pin's sibling directory named for the output.
  These additional notices go in `supplement/`. Check grants against shipped code:
  source-wide inventories such as Mesa's also cover unbuilt components.
* GTK 3.24.52's chooser uses Emojibase Data 17.0.0. Check the editable
  locale data against `gtk/emoji/` and retain the MIT and Unicode terms.
  For IBus check the external CLDR 36, Emoji 12.0 and UCD 15.1.0 inputs;
  the installed `COPYING.unicode` alone covers older data. Retain the
  [0BSD grant for the eight fallback drawings](../tool/notice-supplements/guix/gtk+-3.24.52/Drawings.txt)
  separately from the generator and the three AGPL file chooser icons.
* AT-SPI 2.60.0 builds `atspi/atspi-gmain.c` without dbus-glib. Preserve
  the attribution and both alternatives. Use GPLv3 under the helper's
  GPL-2.0-or-later grant and check the linked combination under GPLv3
  and AGPLv3 §13. Keep the library's own LGPL notices and relinking terms.
* This product includes software developed by the University of California, Berkeley.
  Keep this acknowledgment in related materials, as in the Linux
  **Licenses and source** screen and `THIRD-PARTY.txt`. The libtiff
  pins cover `LICENSE.md` and both ends of `libtiff/tif_lzw.c`, including
  the original Regents paragraph and the Leffler, SGI and Rouault notice.
  Meet the Regents' materials clause by attribution directly, without
  relying on a later rescission of Berkeley advertising clauses.
* This software is based in part on the work of the FreeType Team.
  Portions of this software are copyright © 2024 The FreeType Project
  (www.freetype.org). All rights reserved. Keep the credit on the Linux
  **Licenses and source** screen and in `THIRD-PARTY.txt`. FreeType
  2.13.3 (August 2024) offers a choice in `LICENSE.TXT`. Use the FreeType
  License, retain `docs/FTL.TXT` unchanged and check for GPLv2-only
  combinations. Keep the separate BDF, PCF, hash table, zlib and HarfBuzz
  notices. Guix replaces the installed `freetype-config` script's absolute
  `pkg-config` path with `pkg-config`.
* Keep libmpg123's two-line Michael Hipp acknowledgment from `COPYING`
  and the LAME acknowledgment and website from `LICENSE` on the same
  screen and in `THIRD-PARTY.txt`. The Linux download lets readers filter
  the installed library notices, including the reviewed supplements.
  The direct LGPL buttons use the [pinned texts](../tool/notice-supplements/linux-licenses.sha256)
  from the FFmpeg output, including the GPLv3 text incorporated by LGPLv3.
  This does not select the LGPL for the FFmpeg build.
* util-linux 2.42.2 builds `lib/default_shell.c` into `libcommon.la`,
  linked into libmount, libblkid, libfdisk and libsmartcols. Keep their
  LGPL notices and the helper's GPL-2.0-or-later grant. Use GPLv3 for
  the helper and include the full texts. Keep the Bison exception and
  the separate libuuid and liblastlog2 terms. Link the exact util-linux
  source, including the helper, with the other library sources.
* libepoxy generates dispatch code from the Khronos registries. Its
  `COPYING` alone misses the Apache-2.0 notices in `gl.xml` and
  `glx.xml`. Retain the registry notices and full Apache terms from
  Mesa. The `egl.h` excerpt also covers byte-identical notices in the
  other API headers and dispatch sources. The WGL registry is a source
  input for Windows, not the Linux runtime.
* librsvg's loader and headers carry LGPL notices. Its two rebind
  manifests credit Sophie Herold and declare MIT; keep their own
  `LICENSE` alongside the library's `COPYING.LIB` and `AUTHORS`.
* `RUST-NOTICES.txt` and `RUST-SOURCES.json` cover the separate Rust
  inputs to librsvg and Mesa, including build, test and other-platform
  dependencies. Roles indicate possible uses, not proof of linkage.
  The Guix check follows each output through its grafts to the compile
  recipe. It compares the exact original archive names and SHA-256s,
  including the originals behind librsvg's 21 repacks. Check the repack
  recipes themselves on each update. A crate used elsewhere in the
  closure does not count as a match.

  Each index maps original files, embedded notices and supplied terms to
  numbered texts. `textsBySHA256` uses zero-based byte offsets and lengths
  in the adjacent notice file. Preserve line endings. For the six MPL 2.0
  crates, retain the retrieval instructions and original sources, including
  the tests Guix removes from `mp4parse`. The `bstr` 1.12.1 crate excludes
  `src/unicode/data/`; the README pointer refers to the upstream repository.

  this software is based in part on the work of the Independent JPEG Group

  Retain this acknowledgement in `THIRD-PARTY.txt`, the original IJG
  README and `IJG.txt` describing the `image` crate's Rust translation.
* libdrm's source headers contain distinct grants and attributions.
  Compare the target's installed headers and libraries to the inventory;
  for example the etnaviv syscall header is in the archive even when
  that driver isn't built. For SPDX-only headers the collector also
  includes MIT, GPLv2 and Linux-syscall-note texts from the pinned Mesa
  archive. Repeated notices are represented by one original excerpt.
* LLVM for Mesa includes modified versions of Henry Spencer's regular
  expression software via OpenBSD and Unicode, Inc.'s UTF conversion
  software. Keep the adaptation credits in `THIRD-PARTY.txt`, the
  `COPYRIGHT.regex` and individual file notices, and both Unicode grants.
  Use Apache-2.0 WITH LLVM-exception for LLVM project code; retain the
  legacy Illinois terms for legacy material and the separate BLAKE3,
  MD5, xxHash and Microsoft header notices. Check change markings against
  the actual recipe. The pinned Guix patches modify Clang's driver and
  library search, dsymutil's atomic linkage and libc's cfloat128 detection.
  Distribute the original checkout and the patches with their provenance.
* Mesa installs `include/EGL/eglext_angle.h` but omits the referenced
  ANGLE license. The [matching ANGLE revision](https://github.com/google/angle/tree/1cedd773c14a6afc7223fb12426f9b575c8ae4c8)
  has a byte-identical header and supplies `LICENSE` for `ANGLE.txt`.
  On 2026-12-14 Lalia disabled the Vulkan debugging overlay at build
  time and removed AMD VPE video post-processing from RadeonSI. The
  device selection layer, RadeonSI graphics and RADV remain enabled.
  Lalia uses software video decoding. `tool/mesa-no-vpe.patch` removes
  VPE and its helper libraries from the build and stops advertising the
  hardware processor. `tool/linux-runtime.scm` deletes `src/amd/vpelib`
  before configuration. Both files are in `lalia.tar.gz`.

  `tool/mesa-cache-list.patch` changes only the `Cache.List` test. The
  Guix build sandbox can deny `inotify_add_watch` even on the build
  directory. On `EACCES` the test reports a skip; other errors fail
  the test. `tool/linux-build` runs that same `util_tests` executable
  from Mesa's separate `bin` output in a fresh writable directory
  outside the sandbox. The checked stamp requires `Cache.List` to
  run and pass there. The test executable is not part of the pack.

  The original Mesa 26.2.6 tarball includes four VPE 2.2 headers with
  confidentiality notices. The release owner cleared the build with
  VPE removed and the source kit linking to Mesa's own archive.
  Removing those files at build time leaves them in `store.tar`.
  Keep `store.tar` strictly internal; never publish it. The upstream
  source still includes the overlay. Keep its ProggyClean and ProggyForever
  MIT credits and Japanese glyph attribution: ImGui combines two government lists
  (CC BY 4.0), omits U+20B9F and encodes the result as offsets. Retain
  bindgen's BSD terms for possible helper code in the generated Nouveau
  bindings. Keep the X11 and Wayland supporting-documentation notices
  for EGL, DRI, GLX, the loaders, utilities, Intel compiler and Vulkan
  display code, including the limits on advertising. Pair the dated SGI
  notices with SGI-B-2.0. Include the Regents' terms for SoftFloat and
  the derived GLSL code, Yann Collet's xxHash terms and both Fuchsia
  copyright years with the radix-sort BSD license. The Mesa pins also
  cover individual driver, compiler, utility and registry attributions.
  Repeated notices use one representative excerpt. `GL-generated.txt`
  records eight generated notices: substitute the named generators'
  tuples into `bsd_license_template` in `src/mesa/glapi/glapi/gen/license.py`.
  The driver inventory excludes the removed `vpelib`, `gmlib`, `lanczoslib`
  and `si_vpe` families. Check applicability against each build's drivers.
* `guix/relocation/` includes the [pinned channel sources](../tool/notice-supplements/guix-channel.sha256)
  for the static `wrapperR` launchers, `profile`,
  `emacs-subdirs` and `info-dir`. Check `guix/scripts/pack.scm` for
  substitutions and linking, `guix/build/profiles.scm` for `etc/profile`,
  and `guix/profiles.scm` for the hooks. The third column pins the original
  C launcher by its name in `recipes/`. Check it against the
  notices and the pinned channel revision. Match the extension
  `linux-trust.h` to the Lalia source and the Guix recipe input.
  For **each** `python-wrapper` check `gnu/packages/python.scm` against
  the generated `python-config` script and links; distinct store outputs
  can point to different interpreters of the same version. Review each
  Python target separately from the Guix generator.
* For glibc 2.41's UTF-8 locales follow `copy` and `include` under
  `localedata/locales/` from the 12 installed definitions to the 20
  additional inputs. The [pins](../tool/notice-supplements/guix/glibc-utf8-locales-2.41.sha256)
  cover the three distinct disclaimer headers (C has none), LGPL 2.1,
  glibc `LICENSES`, Unicode License v3 and data credits. The disclaimers
  concern the locale data, not glibc as a whole. Keep the UTF-8 charmap,
  Unicode 16 inputs and generators in the corresponding source.
* The voice processor links [WebRTC Audio Processing 2.1](https://freedesktop.org/software/pulseaudio/webrtc-audio-processing/webrtc-audio-processing-2.1.tar.gz)
  and [Abseil 20250814.1](https://codeload.github.com/abseil/abseil-cpp/tar.gz/refs/tags/20250814.1).
  Use `file` for the former, `tar-directory` for the latter (download
  SHA-256 `1692f77d1739bacf3f94337188b78583cf09bab7e420d2dc6c5605a4f86785a1`).
  Check the [WebRTC notices](../tool/notice-supplements/guix/webrtc-audio-processing-2.1.sha256),
  including the separate patent grant, FFT implementations, square root
  routine and RNNoise, and [Abseil's Apache-2.0 terms](../tool/notice-supplements/guix/abseil-cpp-20250814.1.sha256).
  The runtime recipe disables Abseil's GoogleTest targets and remaps the
  compiler path in WebRTC's assertions. Abseil builds
  `random_internal_distribution_test_util` as an ordinary Apache-2.0
  shared library even with testing off. Include it in the output review.
  The checked build runs the synthetic
  microphone and render test against the same processor object as the app.
* PulseAudio 17.0's installed `LICENSE` is a summary. The collector also
  extracts the full GPL and LGPL, echo cancellation and filter terms,
  and the reservation, realtime and G.711 copyright comments from the
  [pinned upstream archive](../tool/notice-supplements/guix/pulseaudio-17.0.sha256).
  Review the client libraries, including `libpulsecommon` and their
  D-Bus linkage. Keep the upstream notices even for excluded code such
  as the Adrian echo canceller. The runtime builds without the daemon,
  `libpulsecore` or server modules, including the BlueZ backend and TDB
  database. The playback test uses a separate server and monitor.

Copy the report outside the output tree:

```sh
mkdir "$work/reviews"
cp "$work/first/notices/REVIEW.json" "$work/reviews/"
```

Fill each `resolution` with the reviewed terms, applicability, evidence
and action taken. For generated entries explain which sources cover them.
Put any missing license and copyright files and their provenance under
`reviews/supplements/<entry key>/`, e.g. `reviews/supplements/cargo/foo-1.0.0.crate/`.
Only resolutions matching the exact finding and input digest carry
forward. These resolutions and supplements travel with the notices; use
public wording. Leave a decision blank if unresolved. A recorded decision
cannot make an incompatible combination distributable: change the inputs
and rebuild. Review bundled code and data even with a text match.

### Internal full-collection check

Run the full collection first. Allow space for thousands of build inputs,
Git repositories, the Guix store and another copy of the sources.

```sh
collect "$work/materials" --reviews "$work/reviews"
```

Require exit status zero. `--notices-only` cannot replace this run.
Set `TMPDIR` to an existing scratch directory outside the checkout.
Run the offline gate tests with `guix shell python python-pyyaml
python-packaging git coreutils tar util-linux -- python3 tool/linux-materials-test.py`.

Only this internal collection includes `store.tar` (fixed inputs and
recipes) and `guix.tar.gz` (the channel). To test it locally, unpack each
into a fresh directory outside `/gnu/store`. For the build below, omit
`--download`, keep `materials/cargo/` in place and use a precached SDK
with its own tool dependencies available instead of installing `tools.lock`.

Keep the original pack intact. Continue with the linked inputs below.
Never upload the internal collection or a full-collection rehearsal pair.

## Verify Guix source links

Use the builder's verified `guix.json`, the directory of recipe inputs
(`/gnu/store` on the builder, `recipes/` in the kit) and a reviewed
JSON table keyed by full fixed-output path. Each value has `url` (HTTPS),
`sha256` (lowercase hex of the download) and `format`:

* `file`: use the bytes directly, including any original compression.
* `tar-directory`: extract a gzip tarball and take its single top-level
  directory as the source tree. Absolute or escaping symlinks fail
  extraction; use a matching source NAR in that case.
* `nar-lzip` or `nar-zstd`: decompress a Guix source NAR with `xz` or
  `zstd`, then extract it with `guix archive`.

Run with Python 3.12, Guix at the channel pin, both decompressors and a
trusted CA bundle. Use a fresh log outside the checkout:

```sh
python3 tool/linux-fixed.py "$work/materials/guix.json" /gnu/store \
  "$work/guix-links.json" > "$work/guix-checks.jsonl"
```

Starting at the verified roots, the checker follows the copied recipes
and recomputes each `.drv` store path from its bytes and references.
It checks that every referenced builder, patch and module input is
listed and present. The linked kit must contain exactly those recipe
inputs. Recursive store hashes cover all files inside directory inputs,
including imported modules and icons. Only runtime roots and the compiled
app bundle are excluded from the plain recipe inputs.
It derives the required downloads, hash modes and bootstrap exclusions
from those recipes. It checks the HTTP response and archive
digest, then verifies the Guix hash of each restored tree, including
symlinks and executable bits. Require exit status zero. A failed request
or changed source requires repairing and rechecking the link before
offering that build. The log records the bytes received even on failure.
By default the checker discards each source after verification. For a
rebuild, append `--restore "$work/downloads"` to populate a new directory
with the original store basenames for `tool/linux-seed.scm`. The directory
appears only after every source has passed.

This checks the Guix portion only. The release gate also needs the full
collection and an independent comparison with the builder’s live graph.

## Prepare the linked source kit

Use the reviewed `guix-links.json` above and the pinned `flutter/deps.json`
from the full collection. Place these two tables under `$work/links/`,
keeping the `flutter/` subdirectory. From the same clean checkout:

```sh
collect "$work/approved" --notices-only --reviews "$work/reviews"
cp "$work/approved/SHA256SUMS" "$work/links/notices.sha256"
collect "$work/preview" --reviews "$work/reviews" --linked-preview "$work/links"
```

Continue with [the release gate](linux-distribution.md). It runs the
following check itself. To exercise just the linked kit privately:

```sh
guix shell -m manifest.scm python python-pyyaml python-packaging git nss-certs xz zstd \
  -- python3 tool/linux-links.py "$archive" "$sdk" "$work/preview" "$work/links" --live \
  --archive "$work/lalia-preview.tar.gz" \
  > "$work/source-checks.jsonl"
```

The preview keeps the project snapshot, notices, root `PATENTS`, Cargo
index, SDK patch, Guix recipes and source tables. `library-links.html`
points at the project snapshot and lists each library or build input.
The builder check reopens the original pack and checks the stamp, live
graph, recipe file contents, registry, SDK patch and complete rendered
page. It compares all notices and supplements with the separate reviewed
collection. `--live` checks **all** the linked sources. It restores the
channel, framework, fonts and Emojibase, follows the restored framework's
`DEPS` to check out each pinned Git tree, downloads Cargo, pub and npm
archives and resolves both Flutter's tools and the application offline.
It checks that neither lock changed and that each hosted package resolves
to the restored cache, checks both frozen Cargo graphs and compiles the
host tests.
It also checks every Guix download and recursive source hash against
the copied recipes. Allow space for the temporary checkouts and build,
and over 10 GB of downloads. Require a successful exit and retain the
JSON lines log. The downloaded inputs are discarded. `--archive` reopens
the compressed kit and verifies every member before saving it.

To check the downloads together locally, replace `--archive` and its
argument with `--rehearsal "$work/local"`. Open `index.html` in that new
private directory. It links the original diagnostic pack, the checked
`linux-preview.tar.gz`, the identical project snapshot and the library
page, with the revision and SHA-256 of each download. Check the links and
discard the directory. Do not upload it: the original pack lacks the
release notices and `SOURCE.sha256`.

For a recipient trial, follow [Rebuild or modify](#rebuild-or-modify)
and the [Guix source restore commands](#relinking-static-executables).
`linux-upstream.py` checks both Git tree IDs, including executable bits and symlinks.
The Flutter archive requires converting CRLF to LF in the 32 `.bat`,
`.ps1` and `.rc` files to recover the original Git blobs. The helper
checks that `flutter/sdk.patch` applies and leaves the framework unpatched.
It also restores `guix/`, `emojibase/` and the five relevant font and
license files in `fonts/`. Omit `--restore` to check and discard the
sources. Use `linux-flutter.py` below to fetch the exact dependency
commits. Discard the temporary inputs after checking.

The preview also includes `flutter/tools.lock`. Flutter generates this
lock locally. Check its 100 direct versions against the pinned SDK's
`packages/flutter_tools/pubspec.yaml` and its one transitive dependency
(`dtd` uses `dart_service_protocol_shared` 0.0.3) before updating
`tool/flutter-tools.sha256`. The 29 archives shared with the app have
one entry each. The other 72 are marked as tool-only on the source page.

The preview alone cannot replace the full internal collection.
Only the linked kit is included in the public release pair.

## Rebuild or modify

Verify the download hashes. Checking `SOURCE.sha256` needs only `tar`
and `sha256sum`; [full pair verification](linux-distribution.md#recheck-a-pair)
also needs Guix to read the recipe copies and a clean release checkout.
Unpack the linked source companion in a fresh directory. From that
directory use Python 3.12, Guix, a trusted CA
bundle and a private, writable Flutter 3.41.4 SDK. Precache the SDK tools
**before** changing `PUB_CACHE`. The Guix shell, SDK setup and verified
source downloads need network access.

Use the same build path as the publisher: the C++ runner and Flutter's
generated plugin registrant embed absolute paths. Bubblewrap mounts the
extracted project at `/opt/lalia` for the build only. Keep the SDK,
sources, caches and scratch space outside `/opt`, which is hidden inside
that mount namespace. The build needs unprivileged user namespaces.

```sh
set -e
src="$PWD/materials"
(cd "$src" && sha256sum -c SHA256SUMS)
mkdir lalia
tar -xf "$src/lalia.tar.gz" -C lalia
cd lalia
sdk=/absolute/path/to/flutter
"$sdk/bin/flutter" precache --linux
deps="$PWD/../dependencies"
python3 tool/linux-restore.py --download "$src" "$deps"
export CARGO_HOME="$deps/cargo" PUB_CACHE="$deps/pub"
cp "$src/flutter/tools.lock" "$sdk/packages/flutter_tools/pubspec.lock"
(cd "$sdk/packages/flutter_tools" &&
  "$sdk/bin/cache/dart-sdk/bin/dart" pub get --offline --enforce-lockfile)
guix time-machine -C channels.scm -- shell --pure \
  --preserve='^(TMPDIR|CARGO_HOME|PUB_CACHE)$' -m manifest.scm -m desktop.scm bubblewrap \
  -- bwrap --die-with-parent --unshare-net --dev-bind / / --tmpfs /opt \
     --bind "$PWD" /opt/lalia --chdir /opt/lalia \
     -- tool/linux-build "$sdk/bin/flutter" release
export LALIA_BUNDLE=app/build/linux/x64/release/bundle
guix time-machine -C channels.scm -- build -f tool/linux-pack.scm
```

Use `arm64` instead of `x64` on AArch64. Keep `$deps/sources/cargo/` at its
original location after restoration: Cargo reads this local registry
directly and checks archives against `Cargo.lock`. To replace a crate,
work on a copy and use Cargo's `[patch.crates-io]`.
See `README.md` in `lalia.tar.gz` for playback and
relocation checks. Rebuild and repack after making changes.

### Check the final binary archive

The original Guix pack is a build input. `tool/linux-distribution.py` in
`lalia.tar.gz` removes `share/info`, `share/man` and the documentation
selected by `manual()` under `share/doc` from the binary download only.
`unused_tool()` excludes the standalone `bin/` and `sbin/` utilities
of the versions listed in `TOOL_OUTPUTS`, including `rsvg-convert`,
`llvm-tblgen`, `glslc` and the FFmpeg commands. It keeps the libraries
used by GTK, Mesa and GStreamer. The PCI commands were the only users of
libpci; libpciaccess uses `share/hwdata/pci.ids.gz` directly. Keep the
database and its BSD-3-Clause terms. Only `sqlite3` and `pcre2test` used
Readline. Omit those unused libraries, headers, examples and associated loader
caches, retaining the original source inputs and notices.

`development()` matches known file types in versioned package outputs:
headers, static libraries, libtool link metadata, pkg-config, CMake and
Autoconf inputs, GIR files and typelibs. The native clients use C APIs
directly. The AT-SPI test harness loads typelibs from its own profile.
Keep plugin directories, shared libraries and notices such as LLVM's
`include/llvm/Support/LICENSE.TXT`. Omit the Vulkan 1.4.357.0 API registry
and generators, but keep the loader and Mesa's driver and layer manifests.
Assembly rejects an ELF file in the development selection or a retained
link to an omitted path. On upgrades, trace file opens in the original
pack under both relocation engines and compare against the selection.

GStreamer GL enumerates DRM devices through libgudev and libudev.
Keep both client libraries. The host runs udevd and maintains its device
database. Omit the daemon, helpers, rules and hardware database sources
from eudev 3.2.14. Only these tools and the PCI commands use libkmod, so
omit kmod 29's programs and library too. Retain both packages' notices.
Recheck consumers, paths and device detection before changing versions.
The assembler preserves the other tar records, including license and credit files,
and adds the reviewed notices and source checksum. The original Guix
outputs and corresponding sources are unchanged.

To compare a Git-free rebuild with the published download, verify both
download hashes and keep the files together under their published names.
Use the channel's Python and zlib, as the builder does: deflate output
can vary across implementations. From the extracted Lalia tree after
`tool/linux-build` above, run:

```sh
guix time-machine -C channels.scm -- shell --pure --preserve='^TMPDIR$' python -- \
    python3 -I tool/linux-distribution.py reproduce "$LALIA_BUNDLE" \
    "/path/to/$release.tar.gz" --guix "$(command -v guix)"
```

This compares every bundle file, directory and Guix mode with the
download. Guix makes the files read-only and preserves executability.
The local stamp must say `revision unverified` and `checks none`, with
the same compiler and hashes as the publisher's record. Only after
these checks does the tool copy the original record from the matching
companion into a temporary copy of the bundle, rebuild the Guix pack and
check its name and hash. It repeats final assembly, including the manual
filter, and compares the entire compressed file by SHA-256. Success
reports reproduction of the published build. The local stamp stays
unverified. For a new release run the [checked gates](linux-distribution.md).

If you already have the exact checked Guix pack, substitute
`check-rebuild "$archive" "/path/to/$release.tar.gz"` for `reproduce`
and its arguments. This checks just the final assembly; once you have
the matching Python and zlib the script itself needs no Guix store.

### Replacing a shared library

You may modify Lalia for your own use and reverse engineer it to debug
those modifications. For dynamically linked LGPL libraries, the
relocatable launchers let you run an interface-compatible modified
library without rebuilding Lalia. This is the shared-library mechanism
in LGPL 2.1 §6(b) and LGPL 3 §4(d)(1).

1. Extract a fresh copy of the binary archive into a directory you own.
   Work in **that copy**, never in the system's `/gnu/store`.
2. Find the library under `gnu/store/` in the copy. For example,
   `gnu/store/*-pulseaudio-*/lib/libpulse.so.0` names the PulseAudio
   client library. Follow the relative links **within the copy** to
   the regular file. Make its parent directory writable and replace
   that file, preserving its name and the links to it.
3. Use the same architecture, SONAME and ABI. Make sure the replacement
   can find its dependencies in the pack. For example, `libpulse` looks
   for `libpulsecommon` in `lib/pulseaudio` under its store item. Use
   the original library's search paths (`readelf -d` shows `RUNPATH`)
   or compatible paths relative to the library (`$ORIGIN`).
4. Run `bin/lalia` from the copy on a host without the original store
    items. Exercise the changed component, for example by playing a video
    with sound. The Linux voice worker links the same client `libpulse.so.0`
    directly. Check an explicit voice join, playback and microphone mute
    cycle separately from video playback when replacing this library.
    On a Guix host the launcher may find the original store
   items; see `doc/linux-relocation.md` in the project for the isolated
   test environment.

### Relinking static executables

The Guix launchers run Lalia as a separate program. The launchers,
PRoot and static Bash include glibc. To change a statically linked
library, rebuild the executable with the modified library. You may
reverse engineer it to debug your changes. Work in a writable copy of
the extracted pack, as above.

Build the static archives from the source companion. They are not in
the binary download. Use `guix.json` to find each store item's derivation.
Follow its inputs to the compiler, library outputs, patches and builder
scripts in `recipes/`. From the extracted Lalia tree, set `src` as above
and `work` to an absolute scratch directory. With Guix at the channel pin,
Git, Python 3.12, `xz`, `zstd` and a trusted CA bundle, restore the sources
and pinned Guix channel from the verified links into fresh directories:

```sh
python3 tool/linux-fixed.py "$src/guix.json" "$src/recipes" \
  "$src/guix-links.json" --restore "$work/store-inputs"
python3 tool/linux-upstream.py "$src" --restore "$work/upstream"
```

Rebuild glibc's static output (`libc.a`) and matching startup objects. Use
the matching build environment for each executable: the two Bash
builds use different glibc static outputs, including one from the
intermediate toolchain. Preserve the recipe's configure flags and
post-link steps, including stripping and store-reference removal.

* For the `wrapperR` launchers see `build-wrapper` in the pinned
  `guix/scripts/pack.scm`. It substitutes the program and store paths
  in `gnu/packages/aux-files/run-in-namespace.c`. The pack recipe calls
  `wrapped-manifest` directly and produces a profile with relative links.
  Its `launcher-compiler` in `tool/linux-pack.scm` includes
  `tool/linux-trust.h`, saves the original trust settings for external
  programs, calls `preserve_host_trust()` just before relocation and
  forwards shutdown signals while waiting for the command. Use
  `gcc-toolchain` and its `static` output from the pinned
  channel, with the include and library paths from `launcher-compiler`.
  Keep each launcher's own program and PRoot definitions.
  Neither supported engine needs fakechroot or the loader audit module.
  To select a modified `libc.a`, put `-L` followed by its directory
  before the default library search paths in the static link command.
  For each `bash-static` build do the same in `LDFLAGS` at configure
  time, keeping `-static`. Check the selected archive with a linker
  map (`-Wl,-Map,link.map`).
* PRoot also links talloc, including `lib/replace`. We use the GPLv3
  option for PRoot and remove the additional LGPLv3 permissions under
  GPLv3 §7 for the linked copy of talloc only. The original talloc
  sources remain LGPL-3.0-or-later. See the `proot-static` notices and
  `notices/guix/relocation/COPYING`.

For example, configure your edited talloc tree as in `talloc/static`
in `gnu/packages/samba.scm`. From its root, build the archive:

```sh
set -e
T=$PWD
for f in talloc.c lib/replace/replace.c; do
  gcc -c -Ibin/default -Ilib/replace -I. -Wall -g \
    -D__STDC_WANT_LIB_EXT1__=1 "$f"
done
ar rc libtalloc.a talloc.o replace.o
strip --strip-unneeded --enable-deterministic-archives libtalloc.a
```

In the same shell, change to a fresh PRoot tree with the patches
and substitutions from `proot-static` in `gnu/packages/linux.scm`.
Build with the new headers and archive first in the search paths:

```sh
C_INCLUDE_PATH="$T${C_INCLUDE_PATH:+:$C_INCLUDE_PATH}" \
LIBRARY_PATH="$T${LIBRARY_PATH:+:$LIBRARY_PATH}" \
  make -C src 'LDFLAGS = -ltalloc -static -static-libgcc'
src/proot --version
```

Finish the recipe's install and post-link steps. Replace `bin/proot`
under the extracted `gnu/store/*-proot-static-*` with your rebuilt
program. Test the PRoot engine as described in `doc/linux-relocation.md`.

### Restoring other inputs

The `linux-restore.py --download` step above checks
every archive in `registry-links.json` against its SHA-256 (Cargo and pub)
or SHA-512 (npm), logging one JSON record per request. The downloads and
a copy of the supplied Cargo index go under `$deps/sources/`. Keep that
directory in place: Cargo reads the registry there. `$deps` appears
only after all packages have been unpacked and both caches are ready.

The Linux source bundle checks both target graphs but compiles only for
the release architecture. An x86_64 release does not certify an AArch64
build. For macOS, Windows or other targets, start from the matching Git
revision (recorded in `notices/lalia-build.txt`) or its `lalia.tar.gz`
snapshot. Use a fresh Cargo home without the Linux source override and
`cargo fetch --locked` to get the additional archives using the original
checksums. Don't point `cargo build --target` for another platform at
the restored Linux registry: it lacks those platform-specific archives.

The same `lalia.tar.gz` contains the Worker, UX tools, build scripts and
both complete npm lockfiles, including exact versions and integrity hashes.
The release verifier checks the Git archive's revision and compares every
file, including its executable bit, with the tracked tree at that commit.
`$deps/sources/npm/` contains the Worker code inputs listed in `notices/worker/SOURCE.json`
under `packages`, one tarball per distinct digest. To find a tarball,
decode the base64 part of its `sha512-…` integrity value and use the
lowercase hexadecimal digest followed by `.tgz`.

**Rebuilding the Worker needs network access.** The source set omits npm
tarballs for build-only tools, optional platforms and UX tests. Run
`npm ci` in `cloudflare/` to fetch the locked dependencies, then follow
`cloudflare/README.md` for the build and local runtime checks. The Linux
desktop build above does not use npm.

* **Flutter:** `tool/linux-upstream.py` restores the framework, build
  tooling and engine under `$work/upstream/flutter`. This release's framework and engine commits have
  identical `engine/` and `DEPS` trees. Check `notices/flutter/version.json`
  and review `flutter/sdk.patch` for tracked SDK changes on the builder
  (apply with `git apply` if needed). The dependencies in `flutter/deps.json`
  include Dart, ICU, Skia and nested Vulkan sources.
  See `docs/engine/contributing/Compiling-the-engine.md` in that tree;
  retain the recorded revisions rather than updating. Prebuilt CIPD tools
  are described in `DEPS` and acquired separately.

  To restore the upstream Git sources, run the following from
  Lalia's source tree with Git, Python 3.12, PyYAML, packaging and a CA bundle.

  ```sh
  framework="$work/upstream/flutter"
  python3 tool/linux-flutter.py "$framework/DEPS" "$src/flutter/deps.json" \
    --restore "$deps/engine-sources"
  ```

  This stages checkout paths relative to the framework root, ready to
  copy into it. Omit `--restore` to check and discard the sources. Each
  path has its own repository, commit and Git tree ID. Generated Gitiles
  tarballs can change bytes even when the tree is unchanged. The checker
  fetches the pinned commits directly, without running `DEPS` or fetching
  arbitrary submodules. It checks the ten Vulkan submodule commits against
  the nested `DEPS`. When updating Flutter, review the generated index,
  including distinct revisions of the same repository, before updating
  `tool/flutter-deps.sha256` from `sha256sum flutter/deps.json` in the
  materials directory.

* **Guix:** Use the [source restore commands](#relinking-static-executables)
  above. `$work/upstream/guix` contains the pinned channel, recipes and patches.
  `guix.json` maps each actual packed store item, the pack, fonts and Rust
  compiler to their derivations (`root`). Looking at the pack derivation
  alone misses raw store references. `input` lists the derivations and
  local build inputs; `fixed` maps source derivations to their outputs,
  including the original FFmpeg, gst-libav and Rust source archives.
  `bootstrap` records excluded Guix bootstrap downloads. Look up each
  `input` by basename under `$src/recipes/` and each restored fixed source
  under `$work/store-inputs/`. The extra root `PATENTS` accompanies dav1d;
  the checkout itself is unchanged for Guix. Keep the license at the
  source root if you distribute a separate dav1d source tree.
  Follow `.drv` inputs through grafts to the original builders, flags
  and patches. For example, compare the FFmpeg
  builder with `gnu/packages/video.scm` in the channel and the captured
  `ffmpeg-version.txt`. To build modified libraries, edit the corresponding
  package definitions in the extracted channel and pass `-L /path/to/guix`
  to both `shell` and `build` after `--`.

To seed Guix from the verified downloads instead of fetching them again, run
this from `lalia` before building. It adds missing fixed-output source
files and trees via the daemon and checks their store paths. The recipes
and patches come from the pinned channel. The set is for source inspection
and rebuilding, not a bootstrapped offline host or a guarantee of identical
machine code.

```sh
guix time-machine -C channels.scm -- repl -q -- tool/linux-seed.scm \
  "$src/guix.json" "$work/store-inputs"
```
