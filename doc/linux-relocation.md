# Check a relocatable Linux archive

Run this on the builder, from the repository root. The [release
command](linux-distribution.md) runs it on both the original [Guix
pack](first-network.md#relocatable-linux-archive) and the final binary archive.
Use a machine of the target architecture with unprivileged user namespaces
and enough space in `TMPDIR` for an unpacked copy. Run both launcher
engines. The outer test harness itself needs user namespaces, so even
a passing PRoot run does not qualify a host that forbids them.

```sh
archive=/path/to/lalia-tarball-pack.tar.gz
export TMPDIR=/path/to/existing/scratch/directory
guix time-machine -C channels.scm -- shell --pure --preserve='^TMPDIR$' \
  python python-pyyaml python-xlib python-pygobject gobject-introspection glib \
  bubblewrap xorg-server xdotool setxkbmap dbus at-spi2-core \
  ffmpeg openssl coreutils tar gzip bash-static git \
  -- tool/linux-pack-check "$archive"
```

The default runs `userns` then `proot`, in separate roots. To diagnose
one engine, append its name. The optional Guix `performance` setting
has no fakechroot fallback in this build. This check uses GTK simple and no host locale;
run the separate IBus and desktop checks below as well.

Running `bin/lalia` directly on the builder can succeed even when the
archive lacks runtime files. The check extracts a fresh copy, requires
the [checked build](linux-playback.md#native-check) stamp for the checkout's
Git commit and checks the stamp's SHA-256 inventory against the extracted
drivers, runner, Flutter libraries and ICU data. It verifies the license,
source instructions and font notices.
It checks the `lalia` license entry in `NOTICES.Z`, compares the font
manifest with the app declarations and Material Icons, and verifies
all font bytes before running any launcher. It rejects extra font files.
The same checks run on the tar members
during [collection](linux-materials.md).

The harness mounts the copy read-only at `/pack`. Bubblewrap gives
the test tools a private loopback,
process tree, home, runtime directory and `/tmp`. Each packed entry point
gets a second, empty root with just `/pack`, that private `/tmp`, `/dev`
and `/proc`. The builder's `/gnu/store` is available to the test tools
only. Before running a launcher the gate puts a static Bash in private
`/tmp`, outside `PATH`, to check that `/pack/gnu/store` exists and
`/gnu/store` does not. The manifest builds Guix's relocatable launchers
directly. For the certificate checks only, the harness also mounts a
synthetic CA under a different store path to simulate a Guix host.

The gate requires all of these results:

1. `Relocated simulator passed.` The packaged `lalia-core` answered a
   tagged JSON Lines snapshot as a simulator.
   For the assembled download, `Relocated Linux library notices passed.`
   verifies that the app loads the matching notice files, offers both
   LGPL versions and opens LGPLv3 from **Licenses and source**.
   `Relocated registration and certificate checks passed.` A synthetic
   HTTPS service receives a registration request with a host profile
   symlink, a CA directory or a system bundle pointing into the host store.
   OpenSSL must verify the server using only the relocated directory's
   subject-hash links.
   With missing or incorrect trust roots it must receive no HTTP request.
   The gate sends TERM, INT and HUP to separate running simulator
   launchers and checks that each removes its private CA snapshot.
2. `Relocated HTTPS launch passed` for both `unset` and `overridden`.
   Each run starts `/pack/bin/lalia` on its own simulator state. AT-SPI
   activates an HTTPS link to `lalia.invalid` in the conversation. GIO
   must pass that exact URI to a private desktop handler, which uses the
   static shell to report its arguments and environment through a FIFO.
   No desktop preferences or real browser are involved.

   The check reads the runner's [launch keys](../app/linux/runner/launch-keys.txt).
   The first run leaves the keys unset and supplies stale `LALIA_HOST_*`
   values that the generated wrapper must discard. The second sets
   paths containing spaces, a store-backed `SSL_CERT_FILE` symlink,
   explicitly empty `GUIX_LOCPATH`,
   `IBUS_ENABLE_SYNC_MODE=0` and `IBUS_DISABLE_SNOOPER=0`.
   The handler must see the original values
   or absence, with no `LALIA_PACKED` or `LALIA_HOST_*` markers. This
   checks GIO's direct launch path, not a specific browser or portal.
   The handler runs inside the launcher's namespace. Separately check a
   real browser on each host: a confined package, setuid helper or nested
   sandbox may not start in that environment, particularly under PRoot.
3. `Relocated peers connected.` Two fresh `lalia-peer` profiles paired on
   loopback. With only `LALIA_PROFILE` set, the app found its sibling
   peer. The check activates **Open chat** through AT-SPI on Xvfb with
   private session and accessibility buses, software rendering and fatal
   GTK criticals. `Relocated file chooser passed.` The harness types a
   local path with a space in the GTK chooser, checks the name and full
   path in Lalia's review, confirms, and verifies the other peer receives
   the file name in `#dev`. `Relocated save destination checks passed.`
   The app downloads a file offered back by the second peer. In the GTK
   save chooser the harness alternates a new name with an existing file
   and a dangling symlink. Both occupied names must give the “already
   exists” note and disable **Save a copy** in the review.
4. `Relocated typing passed.` The other peer received `café` composed
   with a dead key, a zero-delay burst of 60 messages in `#dev`, and
   `other` in `#other` after a keyboard switch. The check compares the
   received text and order in both conversations.
5. `Relocated playback preview passed.` Before launching the paired app the
   harness generates a four-second H.264/AAC clip, offers it from the
   host profile and deletes the original. Through AT-SPI it activates
   **Watch together** on the file card, then confirms once the packed
   player has opened the staged copy and measured its length. The other
   peer must receive a paused preview for that chat, title, content hash
   and duration. This checks decoder startup, not audible sound or
   continuous playback.
6. `Relocated offline demo and window close passed.` The first-run button
   and `--offline-demo` must show the offline banner. Explicit demo mode
   must ignore inherited profile and simulator settings. Neither path may
   create a profile or simulator state. Every desktop check closes the
   window normally and requires a clean exit. After verifying the room
   preview, the gate starts playback and requests closure when the host
   pulls its first regular video frame. The pinned GStreamer appsink logs
   this separately from the paused preview's preroll.

Require exit status zero. Keep the archive path, byte count and stage
diagnostics with the release log. The gate enables GStreamer warnings,
reports the last accessibility labels after a minute without an expected
UI update, and has a five-minute watchdog after extraction.
The gate uses the release entry points as shipped; run the
broader [native input](native-input.md) and [playback](linux-playback.md#native-check)
checks on the bundle before packing.
