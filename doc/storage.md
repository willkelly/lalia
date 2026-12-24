# Discord history storage

For the current selected SQLCipher writer see the [live measurements](storage-sqlite.md#live-guild-traffic)
and [desktop procedure](#measuring-the-selected-desktop-app). The earlier
journal and read-only checkpoint figures below are historical baselines.
The fixtures differ; do not compare their bytes per message directly.

On 18 December 2026 the selected SQLCipher **database alone** used
**472.20 MB** for one million short synthetic messages without media.
This [storage probe](storage-sqlite.md#live-guild-traffic) uses shorter
bodies than the desktop fixture and excludes other profile files.

For **one million synthetic messages excluding media and attachments** in the legacy run,
the member device used **136.17 MB** with one holder enabled. The
General blind holder used **124.87 MB** (decimal MB). These are
measured file lengths. Budget separately for media, backups
and filesystem overhead. A holder is an additional copy; it never
replaces the member's journal.

## Measured profiles

Linux x86-64 on a laptop, Btrfs with 4 KiB blocks, optimized
`lalia-peer`, loopback, 15 December 2026. Cumulative bytes, including
the zero-message setup. Bytes/message divide the **whole** profile by
the number of messages, rounded to one decimal.

| Messages | Member bytes | B/msg | Holder bytes | B/msg | Member allocated | Holder allocated |
| ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 0 | 12,213 | — | 11,742 | — | 61,440 | 20,480 |
| 1,000 | 155,642 | 155.6 | 138,265 | 138.3 | 208,896 | 167,936 |
| 10,000 | 1,381,449 | 138.1 | 1,262,434 | 126.2 | 1,433,600 | 1,404,928 |
| 100,000 | 13,640,482 | 136.4 | 12,506,523 | 125.1 | 13,692,928 | 13,754,368 |
| 1,000,000 | 136,170,783 | 136.2 | 124,865,070 | 124.9 | 136,220,672 | 137,195,520 |

The fixed network/control setup here was 12,213 and 11,742 bytes,
respectively. Subtracting it gives 136.3 and 124.9 incremental bytes
per message at 100k. The holder uses one file per object: block rounding
made its allocated size slightly **larger** than the member's at 100k.
At that point the 1,565 objects also accounted for 1,602,560 bytes
of quota allowance, beyond their lengths and inventory records.

| Messages | Pages | Member journal | Member inventory reader | Holder deposits | Holder inventory | Import | Through confirmation |
| ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 0 | 0 | 72 | 73 | 0 | 73 | — | — |
| 1,000 | 16 | 119,500 | 18,607 | 116,212 | 9,867 | 0.13 s | 0.26 s |
| 10,000 | 157 | 1,189,960 | 173,965 | 1,158,331 | 91,917 | 1.68 s | 2.82 s |
| 100,000 | 1,564 | 11,895,362 | 1,729,719 | 11,580,926 | 913,411 | 26.89 s | 38.42 s |
| 1,000,000 | 15,627 | 118,867,763 | 17,283,397 | 115,726,664 | 9,126,203 | 2,852.23 s | 2,991.76 s |

Import time includes generating and signing the input, submitting it
and waiting for each local command response. Uploads run concurrently.
The last column includes waiting for all holder confirmations at each
checkpoint. Both exclude setup and measuring the files. These are single
observations, not time bounds or a linear speed prediction.

The million row is a separate run of the preserved-profile fixture
below. At its own 100k boundary the member used 13,634,374 bytes and
the holder 12,500,415 bytes; import took 25.80 s and confirmation
37.54 s. Import excludes explicit waits for custody, including extra
backpressure above 100k. The nearly 50 minutes through confirmation
shows that linear growth in disk space did not imply linear import
time. The machine was shared; this run does not isolate the cause.

At one million, 121,440,000 bytes of text became 184,492,423 bytes
of signed bridge input. The holder deposits include 6,344,562 header
bytes. One 517-byte epoch manifest covered the run. The holder's
15,628 objects incurred another 16,003,072 bytes of quota allowance,
not file data. The inventory reader alone accounts for 12.7% of the
member's profile. These measurements concern local storage and a single
writer; they do not establish the cost of recovering a missing copy.

At 100k, 12,144,000 bytes of body text became 18,450,387 bytes of
signed bridge pages before packing. The holder deposits include 634,984
bytes of signed outer headers (406 per page). One 517-byte epoch manifest
served all pages. The remaining member files were 15,401 bytes and the
remaining holder files 11,669 bytes. Each additional enabled holder has
its own member-side inventory reader. Smaller pages, more writers of
General carriers, epoch rotation and membership changes raise overhead;
ordinary native posts are not batched this way.

## Reproducing the local measurement

From the repository root on Linux, with the frozen Cargo inputs available:

```sh
guix shell -m manifest.scm -- tool/linux-loopback cargo test --release \
  --frozen -p lalia --test network_peers -- --ignored --nocapture \
  discord::storage::synthetic_storage
```

Leave `LALIA_PEER` unset to run the binary built from this tree. Set
`TMPDIR` to a private directory on the filesystem being measured. The
[fixture](../backend/tests/network_peers/discord/storage.rs) creates
and removes fresh profiles, uses only loopback and needs no Discord
account, credentials, exports or existing profiles.

For the historical two-profile run above, use `62325620`. The current
fixture measures local storage only. One founder authorizes a synthetic
bridge for one channel.
The writer submits signed pages via the real `discord` JSON Lines command
with no history window subscribed. Each page contains up to 64 messages;
finish a partial page at each measurement boundary. The member verifies
the scope and signature, seals only the manifest in General and saves
detached revisions in SQLCipher. Wait for each correlated response and check the projected
message count before measuring. This measures local import
and storage, not a Discord crawl or delivery to another member.

The fixture uses 32 synthetic author names, sequential message times
and deterministic pseudorandom ASCII bodies (median 60 bytes, mean 121.44, range
8–2,000). In each hundred messages two have a reaction, one an edit
timestamp and one a reply reference. Edits are the latest observed
version only. There are no attachments, media, separately collected
versions or bridge spool files. Random letters repeat less than human
prose; compression depends on the actual text and page boundaries.

Sum the lengths of **all regular files** below each profile, including
hidden files and subdirectories. Also report allocated file blocks
(`st_blocks × 512`), which vary by filesystem and exclude directory
and inode metadata. The zero-row sample includes the keys, public
directory, controls, consent and initial database state. Network size,
membership churn and extra holders change that baseline.

## What scaled in the legacy journal

The Discord mirror and per-channel ordered indexes are reconstructed in
memory. There is no separate on-disk search database in this path.
`network.archive` is a key; the sealed history lives in `network.journal`.
An explicitly exported archive is another copy outside this measurement.
The writer also keeps its own verified holder log in `network.inventory`.

Signatures and seals are **per page**, not per Discord message. A page
uses a shared author dictionary and positional tuples. The bridge's
64-byte Ed25519 signature and detached authorization are inside the
packed payload (zstd level 3 or raw, plus a five-byte frame header).
The General carrier and its outer deposit header are separately signed.
The body uses a 12-byte nonce and a 16-byte ChaCha20-Poly1305 tag. The
outer header includes the boxed 128-byte binding and key, with another
28 bytes of authenticated-encryption overhead. A holder gets the two-byte
header length, header and ciphertext, without the member's key wraps.
There are no DM-style padding buckets here. Each holder inventory frame
also carries the stable depositor ID (32 bytes) and 40 bytes of journal
framing. The operator's additional 1 KiB quota charge per object is an
accounting allowance, not an extra file.

## Historical million-row comparison

With cold profile data and warm binaries, the first verified window
took **18.12 s with full replay** and **0.38 s with the prepared
read-only checkpoint**. Steady peer RSS went from **879 to 15 MiB**.
Flutter did not show a corresponding reduction. Warming the profile
alone did little for full replay. The checkpoint trades work at open
for work on demand: a complete verified search took **about 8 s**.

### Fresh desktop launches

Medians of three fresh processes per row (24 launches). Times in ms;
usable and first window are cumulative from launch, older and return
are subsequent intervals. RSS is peak / steady in MiB, per process.
Every launch checked the latest 100 rows, the preceding window and the
latest again. “Second” is a separately sized synthetic profile; its
count and count-bearing metrics are private.

| Profile | Path | Profile cache | Usable | First window | Older | Return | Peer RSS | Flutter RSS |
| --- | --- | --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Million | Replay | Cold | 17,909 | 18,122 | 138 | 126 | 883.1 / 878.6 | 285.4 / 280.6 |
| Million | Replay | Warm | 17,321 | 17,512 | 136 | 146 | 883.3 / 878.6 | 289.2 / 284.1 |
| Million | Browse | Cold | 292 | 378 | 67 | 47 | 15.0 / 15.0 | 293.3 / 293.3 |
| Million | Browse | Warm | 323 | 363 | 58 | 44 | 15.1 / 15.1 | 294.2 / 294.2 |
| Second | Replay | Cold | 14,263 | 14,445 | 130 | 117 | 725.1 / 721.8 | 284.6 / 276.2 |
| Second | Replay | Warm | 13,909 | 14,076 | 117 | 87 | 725.8 / 722.0 | 287.0 / 287.0 |
| Second | Browse | Cold | 244 | 317 | 51 | 49 | 15.1 / 15.1 | 294.7 / 294.7 |
| Second | Browse | Warm | 307 | 337 | 61 | 48 | 15.0 / 15.0 | 290.9 / 290.6 |

<details>
<summary>Individual launches, in run order within each cell</summary>

| Profile / path / cache | Usable ms | First window ms | Older ms | Return ms |
| --- | --- | --- | --- | --- |
| Million replay cold | 18163, 16938, 17909 | 18351, 17129, 18122 | 172, 134, 138 | 115, 133, 126 |
| Million replay warm | 17321, 17094, 17395 | 17512, 17282, 17603 | 168, 135, 136 | 146, 149, 131 |
| Million browse cold | 302, 292, 258 | 593, 378, 330 | 69, 67, 67 | 157, 46, 47 |
| Million browse warm | 323, 306, 370 | 363, 347, 491 | 54, 58, 81 | 35, 44, 54 |
| Second replay cold | 14263, 13889, 14545 | 14445, 14031, 14711 | 138, 130, 116 | 125, 100, 117 |
| Second replay warm | 13909, 13890, 15134 | 14076, 14053, 15281 | 107, 119, 117 | 122, 86, 87 |
| Second browse cold | 239, 244, 313 | 309, 317, 398 | 45, 68, 51 | 66, 49, 41 |
| Second browse warm | 307, 261, 313 | 337, 334, 374 | 61, 68, 58 | 49, 33, 48 |

| Profile / path / cache | Peer peak MiB | Peer steady MiB | Flutter peak MiB | Flutter steady MiB |
| --- | --- | --- | --- | --- |
| Million replay cold | 880.2, 883.1, 883.6 | 875.9, 878.6, 878.7 | 299.6, 285.4, 281.1 | 297.4, 280.6, 279.1 |
| Million replay warm | 883.4, 883.2, 883.3 | 878.7, 878.3, 878.6 | 292.1, 288.3, 289.2 | 286.4, 284.1, 283.3 |
| Million browse cold | 14.8, 15.2, 15.0 | 14.8, 15.2, 15.0 | 301.2, 283.6, 293.3 | 301.2, 283.6, 293.3 |
| Million browse warm | 15.1, 15.1, 15.0 | 15.1, 15.1, 15.0 | 296.6, 294.2, 283.9 | 296.6, 294.2, 283.9 |
| Second replay cold | 726.1, 724.0, 725.1 | 722.5, 720.6, 721.8 | 287.5, 284.6, 281.1 | 282.3, 276.2, 276.0 |
| Second replay warm | 726.0, 725.8, 724.8 | 722.7, 722.0, 721.8 | 280.2, 288.1, 287.0 | 275.1, 287.0, 287.0 |
| Second browse cold | 15.3, 15.1, 15.0 | 15.3, 15.1, 15.0 | 294.7, 294.8, 287.0 | 294.7, 294.8, 287.0 |
| Second browse warm | 15.2, 14.8, 15.0 | 15.2, 14.8, 15.0 | 294.1, 283.5, 290.9 | 294.1, 283.5, 290.6 |

</details>

### Why did Flutter RSS rise?

The cold median was 12.7 MiB higher for Browse, but the ranges overlap
(279.1–297.4 MiB replay, 283.6–301.2 MiB browse). The frame boundary
does not align renderer or allocator activity across launches. In all
three cold Browse runs `VmRSS` equalled `VmHWM` at the sampling point;
replay was already below its peak. Neither number measures a retained
Dart heap.

To check the effect of launch timing separately, repeat three cold
million-row triples on one private display with the same release
binaries. Hold the fast trial at its final `sampled` handshake, launch
a second trial with its peer gated on a pipe, then launch replay.
Release the gate at replay's `usable` event (`exec` the trial peer
in place), read `/proc/<pid>/smaps` and `status` at the final window,
and measure the held app again before acknowledging any of them.
This diagnostic perturbs the timings and is excluded from the table.

Median final `VmRSS` was **286.9 MiB replay, 286.7 fast, 287.1 gated**;
the held fast app measured 286.8. Median resident mappings for `libapp.so`
(7.1 MiB), LLVM (50.0), Gallium (12.6) and System V shared memory (7.0)
were alike. Anonymous resident memory in the fast app alone ranged from
153.7 to 170.6 MiB. The original difference did not reproduce; ordinary
variation in anonymous memory was larger than the difference. The
original samples cannot identify the allocating component. Budget for
the measured Flutter peaks independently of any peer savings.

### Warm literal searches

Three paired runs per profile, separate from desktop launches. Medians
in ms after open. First hit is detection inside the peer, not display.
RSS is peer peak / steady in MiB after each complete query.

| Profile | Path | First `the` | All `the` | RSS after `the` | No `!` | RSS after `!` |
| --- | --- | ---: | ---: | ---: | ---: | ---: |
| Million | In memory | 0.013 | 93.959 | 845.4 / 845.4 | 103.010 | 845.4 / 845.4 |
| Million | Lazy | 0.550 | 8,253.983 | 14.8 / 14.8 | 7,971.953 | 14.8 / 14.8 |
| Second | In memory | 0.027 | 76.745 | 693.2 / 693.2 | 87.209 | 693.2 / 693.2 |
| Second | Lazy | 3.458 | 6,742.940 | 14.9 / 14.9 | 6,861.287 | 14.9 / 14.9 |

All 24 queries agreed with the independent generator on coverage, body
bytes, hit count and ordered IDs. Each million-row scan covered
121,440,000 body bytes (3,543 hits for `the`, none for `!`). Lazy
verification unpacked 188,821,102 bytes per query. In-memory scans
needed no further unpacking. The first result was close to the newest
end in this fixture; a rare or absent term can cost a full scan.

Prioritize incremental local checkpoints and bounded windows. Stream
search results with cancellation and explicit incomplete coverage,
checking current overlays before exposing text. Measure that path
before adding a persistent search index. These local results give no
reason to change remote packaging or introduce a cloud service.

### Costs paid before opening

The one-million-message checkpoint took **17.32 s** to prepare once
and peaked at **562.7 MiB** in the preparing peer. It added **1,074,001
bytes** (0.79% of the member profile) without removing or modifying the
original journal. The suffix replayed on open was **one 7,091-byte
frame, 64 messages**. Charging that full preparation to every launch
would defeat the point. A production writer must advance the verified
state incrementally and recover the last committed cut after a crash.
The separate second preparation took 12.80 s and peaked at 462.0 MiB.

These runs used the release fixture and app entry from `4c6e6958`,
the read-only prototype from `7dbbb617` and the sampler and independent
oracle from `b76a0ab7`. Both bundles had the same `libapp.so`.
The ordinary peer retained its enabled, unreachable holder. Its local
inventory can be replayed in the session loop. The read-only path
does not open that lane. No remote history contributed to either view.

| Release artifact | SHA-256 |
| --- | --- |
| Full replay peer | `8ccd9eb4a1d4d26380aa8adb70942942f417647c0d451128ffb4e5d7ad0d00c6` |
| Trial peer | `e76e1e60f6130048931e8354463f094bcb04c15b13bdc8100f47ade12fffb938` |
| Flutter `libapp.so` | `5a403605aea3587d20d2590f4fde5f335324eb21b35585ee5e5a984136acd0f8` |

## Measuring the selected desktop app

How it was measured with the old core. The same two files now measure the
new one: see speed.md.

Use a disposable checkout (the Flutter build replaces the bundle) and
an absolute, private, short `TMPDIR` on the filesystem under test. Leave
`LALIA_PEER` and `LALIA_STORAGE_SMOKE` unset.
For a quick end-to-end check instead, export `LALIA_STORAGE_SMOKE=1`
before generation and preserve it in the measurement shell. Use a new
fixture directory on every generation. The optional private sizing
point uses `LALIA_STORAGE_INTERMEDIATE` in **both** commands; keep its
value out of shell history, logs and Git. It adds a page boundary, so
always compare copies of the same profiles.

```sh
export CARGO_TARGET_DIR="$TMPDIR/target" CARGO_BUILD_JOBS=2
export LALIA_STORAGE_FIXTURES="$TMPDIR/fixtures"
export LALIA_STORAGE_ORACLE="$TMPDIR/search-expected.json"
guix shell -m manifest.scm -- tool/linux-loopback cargo test --release \
  --frozen -p lalia --test network_peers -- \
  --ignored --nocapture discord::storage::synthetic_
guix shell -m manifest.scm -- tool/linux-loopback cargo test --release \
  --frozen -p lalia --test network_peers -- \
  --ignored --nocapture --exact discord::storage::queued_chat_during_import
guix shell -m manifest.scm -- cargo build --release --frozen -p lalia \
  --bin lalia-core --bin lalia-peer
(
  cd app
  CMAKE_BUILD_PARALLEL_LEVEL=2 guix shell -m ../manifest.scm -m ../desktop.scm -- \
    sh -c 'PATH="$PWD/tool/toolchain:$PATH" CPLUS_INCLUDE_PATH="$GUIX_ENVIRONMENT/include" \
      LDFLAGS="$(pkg-config --libs gtk+-3.0 epoxy fontconfig)" \
      flock . flutter build linux --release --no-pub --no-tree-shake-icons \
        -t tool/storage_check.dart'
)
guix shell --pure --preserve='^(TMPDIR|LALIA_STORAGE_(SMOKE|INTERMEDIATE))$' \
  -m manifest.scm -m desktop.scm iproute2 libcap xorg-server dbus at-spi2-core \
  -- tool/linux-loopback python3 -B tool/linux-storage.py --oracle "$LALIA_STORAGE_ORACLE" \
    app/build/linux/x64/release/bundle "$LALIA_STORAGE_FIXTURES"
```

Snapshots copy the quiescent member after a checked close without a WAL;
the original writer exits before measurement. Nothing is
downloaded at startup. The [sampler](../tool/linux-storage.py) runs
Xvfb at 1280×720 with software rendering and private D-Bus, AT-SPI,
home and loopback. It pre-reads the bundle. On a fresh copy for each
launch it syncs and advises `POSIX_FADV_DONTNEED` on each profile file
or faults in its pages, then requires `fincore` to report zero or all pages
resident respectively. **Cold profile data, warm binaries** does not
mean a cold machine. Never flush the machine-wide cache.

Start the monotonic clock before spawning the release app. The
[measurement entry](../app/tool/storage_check.dart) starts `ProcessCore`,
`Store` and `LaliaApp` directly. “Chat” ends at the frame after the first
baseline snapshot, independent of Discord. “Usable” ends at the Flutter framework
frame with the verified source directory and expected count; “window”
also includes opening that source and checking 100 consecutive expected
IDs with bodies and no gaps. Neither measures physical display scanout.
Older and latest are successive frame-to-frame intervals, checking all
100 positions each time. Sample Linux `/proc/<pid>/status` for the app
and its own `lalia-peer` child before acknowledging the final frame.
Peak is `VmHWM` through that point; steady is the resident `VmRSS`
with the latest window held after the round trip, not a post-GC minimum.
RSS includes shared mappings in each process. Do not add the two.
For search, start the normal peer on a separate warm copy. Wait for the
verified directory, then use `history-search` and its single-use demands.
Time the first page (possibly empty) and exhaustion for `the` and `!`.
Require complete coverage and compare counts and the SHA-256 of newest-first
big-endian 64-bit hit IDs with the independent generator. Exclude copying,
preparation and oracle generation from these timings.

For queued sends, run the normal peer against another private copy. Write
a full signed 64-row import command, immediately submit a General post
without waiting for the import response, and time the submit through its
correlated reply. Check the new source count and the acknowledged row
each time. Repeat for 100 distinct pages and posts. This includes waiting
behind the import on the same writer, not network delivery or UI rendering.

### Million-message baseline before witnessed settings

The synthetic peer imported 15,627 pages (121,440,000 text bytes,
265,583,504 signed bytes) in 3,711.94 s summed across size points.
The closed profile used 549,308,614 bytes (549,363,712 allocated), of
which 549,294,080 were `profile.db`. This earlier fixture predates the
required `settings` capability; use matching binaries on copies only.

The desktop bundle's `lalia-peer` SHA-256 was
`5bef1d7d84f63da70c1527b57db990a39acf151c7f8a57e87b471c1bcdd87bd6`.
The separate pinned `1c2003d2` queue driver was
`eec27843750b58003dfed92f3ddc484802be36a7256dd39581fb911561924dca`.
On a laptop, 2026-12-18, the six launches checked all three windows:

| Profile cache | Usable (s) | First window (s) | Older (ms) | Latest (ms) |
| --- | --- | --- | --- | --- |
| Dropped | 41.63, 38.46, 67.32 | 41.72, 38.52, 67.41 | 104, 93, 137 | 136, 64, 96 |
| Warm | 33.58, 33.80, 38.85 | 33.65, 33.86, 38.96 | 118, 107, 166 | 82, 57, 111 |

Peak RSS through those windows was at most 376,360 KiB for the peer and
325,924 KiB for Flutter. The usable frame includes verifying the source
directory; it is not a measure of how soon other chats can accept input.

At `1c2003d2` the 100 queued submits took **273/325/1,999 ms**
(median/p95/max). At the worst pair, 1,864 ms elapsed before the import
response, then 135 ms until chat acknowledgement. This misses the
200 ms target even at the median. The desktop sampler ran concurrently.

A separate instrumented run took **297/385/754 ms**. Median import and
chat inputs took 61 and 21 ms, plus 105 ms for **each** full snapshot.
General rows including projection took 65 ms of each snapshot. Median
carrier append and fold were 5 and 1.2 ms, and applying the separate
parts batch took 20 ms. WAL admission never exceeded 0.03 ms.

In the slowest traced pair, the chat waited 500 ms (392 ms import
input, 106 ms snapshot), then took 254 ms (147 ms input, 107 ms
snapshot). General acceptance alone took 325/133 ms for import/chat,
including append 16/24 ms and fold 1.1/0.7 ms. Within those appends
commit took 1.3/10 ms and witness replacement 13/12.5 ms. The separate
parts transaction spent 18 ms applying, 4.8 ms committing and 7.6 ms
replacing the witness. The uninstrumented two-second sample cannot be
attributed more precisely.

Repeating the same probe with the complete-prefix fast path (`0791857c`
on `1c2003d2`, instrumented peer SHA-256
`b164f28f72009d4067d8edfc5bb2c3641a53b885eeae565e34dfbf8adb01bf26`)
took **76/90/237 ms**. Both replies retained the complete snapshot,
now taking 1.46/1.30 ms at the median. 99 of 100 sends finished under
100 ms. In the one miss of the 200 ms goal the import reply took 66.8 ms
and chat took another 169.9 ms, including 144.6 ms to save the independent
signing checkpoint, 5.8 ms for SQLite append, 0.51 ms to fold and 0.73 ms
for the snapshot. The checkpoint interval includes file and directory
sync; keep the signing barrier even when storage stalls.

One additional **dropped-cache** trace on that same code, before
deferring the duplicate custody check, reached the first peer snapshot
at 31.80 s. Profile lookup took 2 ms, SQLCipher and witness 14 ms,
packet verification 2.12 s, other local state under 1 ms, checking all
detached parts 21.25 s, history replay 0.50 s and signed General replay
7.80 s. Activation through first snapshot took 0.10 s. The background
cut took 45.11 s, overlapping that first snapshot. The measured Flutter
directory frame arrived at 77.61 s; the 0.79 s difference from peer
publication includes process startup, pipes and rendering. The next
warm sample failed preflight (133,947 of 134,122 pages resident) and
was excluded. Instrumented peer SHA-256:
`3c8f42bc9ca0fa3fc9bae81fe455f23692f97b9f3fef9bb1b8951d90fbfb4c1a`.

The same fixture on copies with the duplicate custody scan deferred
(instrumented peer `e8a21e0c30ba8f3b65a598fc134fbcffa34a9ef613d4e04864eaae1d9efcda98`)
returned its first writable snapshot over the pipe in **8.52 s dropped,
5.33 s warm**. The verified directory with the expected million rows
arrived in 39.87/23.95 s. Neither number includes Flutter. Prefix
verification took 2.01/0.27 s, History 356/304 ms and General replay
6.02/4.68 s. The 31,258 signature checks alone took 5.07/3.96 s **within**
replay: inner restore took 2.93/2.19 s and outer binding 2.62/2.14 s,
including their respective signatures. Carrier checks took 200/142 ms,
installation 127/102 ms, roster recheck 4.1/3.5 ms and projection
64/51 ms. Rendering General rows from that projection took under 2 µs.

A second instrumented launch (`6f7e1c17f7f1571fbeb8369c88c234593ba73bcd242d1c5cac39a3692c47ff17`)
split the background cut. The first snapshot arrived at 13.87/6.32 s
dropped/warm (prefix alone 6.69/0.29 s). From worker start, 44.47/18.27 s
elapsed: 6.81/5.37 s for General, 7.82/5.74 s for manifests, 32/17 ms
for the fence, 29.39/6.80 s for detached custody, 306/259 ms for the
position index and 112/89 ms for missing slots. The complete directory
arrived at 58.30/24.55 s from spawn. This predates the presence masks.

All three warm literal search pairs matched the independently generated
hit counts, ordered IDs and complete coverage. Pair two initially failed
cache preflight (134,111 of 134,122 pages); pairs two and three used the
stricter mapped preparation. The sampler speaks to the release **peer**
directly, so these times include full command snapshots, JSON and pipes,
but no Flutter rendering. These are linear scans before the General
snapshot optimization; a fast first page does not imply fast exhaustion.

| Literal | First page (ms) | Complete (s) |
| --- | --- | --- |
| `the` | 39.33, 36.73, 29.94 | 322.91, 296.83, 417.03 |
| `!` | 29.75, 49.89, 33.81 | 269.99, 395.16, 307.36 |

### Checkpoint scan budget

On the same laptop, 2026-12-18, a separate sizing probe measured opening
SQLCipher 4.22.0 and streaming a flat BLAKE3 digest over the ordinal
(big-endian i64) and fixed-size synthetic blob of each of 15,625 rows,
one per 64-message carrier. The database used an integer primary key,
WAL, FULL sync, secure deletion and cipher memory security. Close after
building, check zero/all resident pages with `fincore` before each run
and require the digest computed on insertion. Times in ms:

| Bytes per carrier | Closed database (bytes) | Dropped | Warm |
| --- | ---: | --- | --- |
| 768 | 12,836,864 | 129, 96, 90 | 99, 88, 82 |
| 2,816 | 64,155,648 | 395, 349, 356 | 361, 326, 323 |

These are scan costs only. They exclude decoding, indexing, signatures,
other families and UI startup. The release gate measures the actual
retained state together with the first writable chat and source window.

### Witnessed General restart

Run `network_log::database::live::bridge::tests::scale::million_admitted_restart`
with `cargo test --release --locked --offline -p lalia --lib -- --ignored
--nocapture --exact` followed by the test name. This storage-only probe
uses 15,625 signed carriers with signed epoch deposits, one million
synthetic detached messages and a selected SQLCipher database. It keeps
the interactive room and sealed extensions resident during the worker's
first cut. It excludes detached grant restoration, the signing barrier,
other chat families, networking and Flutter.

On the same laptop, 2026-12-18, the closed database was 509,751,296 bytes.
The first pass requests `POSIX_FADV_DONTNEED` on that file only; cache
residency was not independently checked. One run per condition, in ms:

| Pass | Open and verify | Read originals | Restore General and seed worker | First Discord cut | Total before window | Latest 100 |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Eviction requested | 579 | 256 | 440 | 4,818 | 6,094 | 18.27 |
| Warm | 244 | 199 | 311 | 5,137 | 5,891 | 5.04 |

After the warm cut, interleave 100 single text appends, 100 single
64-slot carrier appends and their 100 detached fills. Time the witnessed
operations, excluding fixture construction and signing. Median / p95 /
max in ms: text 9.23 / 14.24 / 28.64, carrier 9.83 / 17.36 / 19.42,
fill 16.07 / 26.01 / 34.86. These include the ordinary database write;
they do not isolate the incremental cost of the admission index.

## Scope of the historical checkpoint trial

The retired opt-in peer (`7dbbb617`, `network/storage_trial.rs`)
first checks the full legacy journal, General projection and signed
bridge pages. It requires one control followed by disjoint ordered
carriers from one synthetic source. `network.trial` stores an encrypted
signed CBOR root over the member, roster tip, control, exact journal
head, prefix count, ordered group references and one tail locator.
Groups of ≤128 authenticated locators bind whole original framed bytes,
snowflake bounds and the packed payload's range in the decrypted wire.
No copied body store. The original packed pages retain their zstd-3
or raw tag. This is a fixed snapshot, not the proposed production cuts.

On open verify the directory, scope, signed root and one suffix page.
Recompute that page's contribution to the total. Verify cold groups
and original frames on demand, decrypt and check page signatures and
grants again, and use the normal `Mirror` and paginator on just the
needed carriers. Discard those bodies after each window. Preparation
remains linear and memory-intensive. The two-level root grows with
groups, up to 256. A head change requires a new preparation. No live
updates, signing, private messages, receipt refresh, holder service,
media or role changes in the trial. **Read-only browsing time is not
writer readiness.** Full replay starts the ordinary offline-capable
peer, including other services. The difference includes that work.

The optional separate warm peer scans time newest-first UTF-8 literal
matching on already-open history: `the`, then `!` (outside the
generator alphabet). Compare visited counts, bytes of body text and
the ordered hit-ID digest against a full in-memory `Mirror` and against
an independent newest-first pass over the synthetic generator. The
oracle uses a new private output file and runs outside the timings. The
lazy scan verifies one carrier at a time and reports bytes after
unpacking, including grant and page. The eager scan has already paid
for decoding at open. These are synchronous benchmark scans, not a
shipping search UI.

### Further measurements

A cold device means no local history, not an empty OS cache.

| Measurement | Start and end; report separately for full replay and segments |
| --- | --- |
| Open | Stop the writer cleanly. Start a fresh process with networking held offline. Measure spawn to first usable verified 100-row window, and to writer readiness. Count replayed records and bytes read. |
| Memory and disk | Record per-process peak resident bytes for import and fresh open separately (Linux `VmHWM` before exit or `wait4`), not the test harness's RSS. Include peak temporary space during a cut, indexes, retained evidence, loose copies and allocated blocks. |
| Scrollback | Measure command to checked 100-row response for newest, middle and oldest windows and both directions across a cut. Report seek and sequential traversal separately, cold first access and warm repeat. Compare stable IDs and bodies against the generator. |
| Search | Time first hit and completion for a fixed literal present in early and late rows. Check result IDs against a streaming generator oracle. Record visited candidates, bytes decoded, cancellation and incomplete coverage. Use the same literal semantics on the baseline in-memory mirror. |
| Full-miss search | Scan all current bodies for a literal outside the generator alphabet. Require zero hits and complete coverage. Report elapsed time, peak and steady RSS and bytes decoded, including repeated page reads. |
| Cold reconnect | Provision an authorized device and controls before generating the history. Start with its keys and a reviewed holder, no rows, checkpoint, inventory pin or cache. With author offline, compare loose deposit recovery with and without window hints. Measure from dial to first verified latest window, verified tail and exhaustive coverage separately. |
| Returning reconnect | Restore the same previously verified device cut, leave a fixed known suffix, then reconnect. Report the same milestones and check the new frontier against full replay. |

For both reconnect modes count actual bytes **in each direction** at
the transport boundary, including controls, proof and inventory traffic,
range rounding, key delivery, discarded transfers and retries. Count
Bao outboards only in a later, separately approved bundling experiment.
Distinguish application stream bytes from QUIC wire bytes; use dedicated
loopback endpoints and record both if available. Report incremental
bytes and latency for a subsequent distant scroll and complete search.
If an authorized key source is required, state which one and include its
traffic. Report blocked or unsupported scenarios rather than timing an
empty view as a success. Log aggregate synthetic metrics only. Preserve
individual observations and failures; use correctness and progress
properties, not wall-clock thresholds or retries until passing.
