# Bundled fonts

Public builds use these files on every platform. A
Flutter web build otherwise fetches Roboto from Google's font server when
it starts, and a Noto font for each character the bundled fonts lack, such
as an emoji; `pubspec.yaml` declares the files and `lib/ui/theme.dart`
names the families. `test/fonts_test.dart` holds the two together.

Each text font in this directory is an unmodified copy.

| File | Family | From | Licence |
| --- | --- | --- | --- |
| `Roboto-Regular.ttf`, `Roboto-Bold.ttf` | Roboto 2.137 | Flutter 3.41.4, `bin/cache/artifacts/material_fonts` (`flutter_infra_release/flutter/fonts/3012db47f3130e62f7cc0beabff968a33cbec8d8/fonts.zip`) | Apache 2.0, `Roboto-LICENSE.txt` |
| `DejaVuSansMono.ttf`, `DejaVuSansMono-Bold.ttf`, `DejaVuSans.ttf` | DejaVu Sans Mono, DejaVu Sans 2.37 | Guix `font-dejavu` 2.37, `/gnu/store/1vc2a5gprmmjii7k58br898dfz846lz3-font-dejavu-2.37` | Bitstream Vera licence, changes in the public domain, `DejaVu-LICENSE.txt` |
| `NotoColorEmoji.ttf` | Noto Color Emoji 2.051 | Guix `font-google-noto-emoji` 2.051, `/gnu/store/1crvp6an7i47pyaww3ldrqqhnih49cgl-font-google-noto-emoji-2.051` | SIL Open Font License 1.1, `NotoColorEmoji-LICENSE.txt` |

Roboto is the text face. The web engine downloads a family of that name
unless the app bundles one, whatever the theme asks for. DejaVu Sans Mono
stands in for the wireframe's monospace stack. DejaVu Sans supplies the
symbols and scripts Roboto lacks, and the variation selector that follows
an emoji such as ❤️, which none of the others has.

A character none of them has, such as Chinese, draws as a box on web:
`web/flutter_bootstrap.js` leaves the engine no font server to ask.

## Optional private desktop build

The licensed MB Type originals are separate from the open sources. Ordinary
builds, web builds and Guix packs use only the public fonts above. A private
native build keeps those fonts as fallbacks, with colour emoji first.

| Role | OT family and grades | Shaping |
| --- | --- | --- |
| Variable-width chat (default) | Triplicate A regular and bold, including italics | Poly (`ss01`) |
| Fixed-width chat and IRC metadata | Triplicate A regular and bold | Monospaced; `calt` raises the colon in chat timestamps |
| Code, slash commands and command help | Triplicate A, including italics | Code forms (`ss02`), no `liga` or `calt` |
| Notes and Markdown prose | Heliotrope 4 and 6, including italics | Oldstyle figures (`onum`), tabular figures (`tnum`) in tables |
| UI | Concourse 4, 6 and 7 | Tailed lowercase l (`ss15`), tabular counts (`tnum`), raised colon in times (`calt`), small-cap section labels (`c2sc`) |

By owner choice, chat clocks use Triplicate's raised colon between
fixed-width digits. This is shaping only: copying still gives `10:30`
with an ordinary ASCII colon. Concourse uses the same contextual form in
calendar times, courier expiry and Watch Together times. Prose keeps
the engine's normal kerning and ligature shaping. These are display choices:
notes save as Markdown. Don't embed the fonts in exported documents.

### Features of the pinned desktop faces

The table lists the union of GSUB and GPOS tags, including defaults and
unused alternatives. Ranges include both endpoints. Each row applies to
every weight and slant in the family unless qualified.

| Faces | Tags | Use |
| --- | --- | --- |
| All | `case` | All-cap labels, sections and uppercase runs in chat and rendered notes, including code |
| All | `c2sc` | Concourse sidebar sections only; keep ordinary capitals in chat and notes |
| All | `calt` | Explicitly enabled in Triplicate chat clocks and Concourse times; off in other tabular UI and code; otherwise the font default |
| All | `locl` | Leave localization to the shaping engine |
| All | `onum` | Owner choice: old-style figures in Heliotrope prose, including the note editor |
| All | `frac`, `sups`, `subs` | Heliotrope only: any standalone `digits/digits` pair (`1/2`, `12/15`), numeric superscripts (`x^2^`) and subscripts (`H~2~O`). Both views retain the script markers. `frac` changes glyphs only; the text is identical across builds. Write `12\/15` for a plain slash in Markdown. |
| All | `dnom`, `numr`, `sinf`, `ordn` | No separate denominator, numerator, scientific inferior or ordinal style |
| All | `lnum`, `hist` | Default lining figures outside prose; no historical spelling variants |
| Concourse, upright Triplicate and upright Heliotrope | `smcp` | No conversion of lowercase to small caps |
| Concourse and Heliotrope | `kern`, `liga` | Default kerning and ligatures |
| Concourse and Heliotrope | `tnum`, `pnum` | Tabular UI counts and numeric columns, and Heliotrope tables by owner choice. No forced proportional figures. |
| Concourse | `ss15` | Tailed lowercase l in every weight |
| Concourse | `ss01`–`ss14`, `ss16`–`ss19` | Unused aesthetic alternatives, subject to owner preference |
| Triplicate | `ss01`, `ss02` | Poly and Code respectively, never combined. Code disables `liga` defensively for fallback fonts; Triplicate has no `liga` or `tnum` tag. |
| Triplicate italic | `ss03`–`ss05`, `swsh` | Unused alternative forms and swashes |
| Upright Heliotrope | `ss01` | Unused aesthetic alternative |
| Heliotrope | `ss02` | Alternative ampersand, unused by preference |
| Triplicate and Heliotrope | `ss08`–`ss10` | Unused aesthetic alternatives |

### Staging and verification

Only a trusted release job should have read access to the private GitHub
font repository. Use a pinned revision and the `+ OT family` directory of
the OTF distribution as `OT`. Never expose it to PRs, forks or unreviewed
code. Keep the checkout, temporary files and all build products on a
private, disposable volume outside Git, shared caches and the Guix store.
Use an approved clean Lalia commit: `stage` exports **HEAD**, omits the web
target and adds the complete, unmodified files listed in
[`private-fonts.sha256`](../../tool/private-fonts.sha256). The pins, not
the names alone, select the faces. `inspect` reports the weights, styles,
OpenType tags, the `ss15` lowercase l substitution and SHA-256 of candidate
files for review. Staging and verification require `l.lalt` in every
pinned Concourse weight and check the required features of each face.

For a Linux test build, use the normal desktop build environment with
Flutter 3.41.4 and matching release drivers in `$CARGO_TARGET_DIR/release`.
The helper uses Python with tar extraction filters, fontTools 4.59.2 and
PyYAML 6.0.3. The stage includes `LICENSE`, `app` without `web`, and the
frozen Cargo workspace (`Cargo.toml`, `Cargo.lock` and all of `backend`,
including sibling crates and tests) because the runner compiles
`backend/voice`. In the same desktop shell,
`python3 -B tool/private-fonts.py check-linux` configures a disposable
stage and builds the native voice targets using only public assets.
From the repository root, with absolute paths:

```sh
set -eu
umask 077
work=$(mktemp -d "$PRIVATE_VOLUME/lalia.XXXXXXXX")
export TMPDIR="$work"
export CPLUS_INCLUDE_PATH="$GUIX_ENVIRONMENT/include"
export LDFLAGS="$(pkg-config --libs gtk+-3.0 epoxy fontconfig)"
python3 -B tool/private-fonts.py stage "$OT" "$work/stage"
(
  cd "$work/stage/app"
  export PATH="$PWD/tool/toolchain:$PATH"
  flutter pub get --offline --enforce-lockfile
  flutter test --no-pub --concurrency=1 --dart-define=LALIA_PRIVATE_FONTS=true \
    test/private_fonts_test.dart test/licenses_test.dart test/channel_preferences_test.dart
  flutter build linux --release --no-pub --no-tree-shake-icons \
    --dart-define=LALIA_PRIVATE_FONTS=true
)
python3 -B tool/private-fonts.py verify "$OT" \
  "$work/stage/app/build/linux/x64/release/bundle/data/flutter_assets"
```

Verification checks Flutter's weight and style assignments and compares
every font byte. **Licenses and source** lists the font notices. The
assets are extractable; the resulting bundle is private. This test build
isn't a checked release. Distribution requires separate approval and
authenticated access through `auth.wilk.dev`. Never include the staged tree
in the source archive, a public artifact or a cache. Dispose of the volume
after use.

## Material Icons

[Material Icons](https://material.io/resources/icons), Copyright 2019
Google LLC. All Rights Reserved. The font's `name` table supplies this
attribution. The accompanying license is Creative Commons Attribution 4.0
International (CC BY 4.0). [MaterialIcons-LICENSE.txt](MaterialIcons-LICENSE.txt)
is a verbatim copy of `MaterialIcons_LICENSE.txt` beside
`MaterialIcons-Regular.otf` in Flutter 3.41.4's `bin/cache/artifacts/material_fonts`
(the same SDK archive as Roboto). Its SHA-256 is
`be698262aecd042c0de6f886cc0af622f8def446462026992cc530275d8a9e74`.
Both the attribution and the license
are available offline under **Licenses and source → Material Icons**.

`uses-material-design: true` adds the SDK font to the bundle under the
family `MaterialIcons`. [The Linux build](../../tool/linux-build) passes
`--no-tree-shake-icons` to keep the full, unmodified font and checks its
[SHA-256](MaterialIcons.sha256) before stamping a release. The Linux
collector also compares the packed bytes with the builder's SDK.

Flutter's default release build modifies the font: it finds the code
points referenced by constant `IconData` values and runs `font-subset`
to drop unused glyphs. See `asset.dart` and
`build_system/targets/icon_tree_shaker.dart` under
`packages/flutter_tools/lib/src` in the pinned SDK.
