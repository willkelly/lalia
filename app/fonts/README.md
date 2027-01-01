# Bundled fonts and app icon

The bird in the desktop app icon was generated with Google AI.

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
builds, web builds and Guix packs use only the public fonts above. With the
private faces those fonts stay as fallbacks, with colour emoji first.

| Role | OT family and grades | Shaping |
| --- | --- | --- |
| Variable-width chat (default) | Triplicate A regular and bold, including italics | Poly (`ss01`) |
| Fixed-width chat and IRC metadata | Triplicate A regular and bold | Monospaced; `calt` raises the colon in chat timestamps |
| Code, slash commands and command help | Triplicate A, including italics | Code forms (`ss02`), no `liga` or `calt` |
| Notes and Markdown prose | Heliotrope 4 and 6, including italics | Oldstyle figures (`onum`), tabular figures (`tnum`) in tables |
| UI | Concourse 4, 6 and 7 | Tailed lowercase l (`ss15`), tabular counts (`tnum`), raised colon in times (`calt`), small-cap section labels (`c2sc`) |

Chat clocks use Triplicate's raised colon between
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
| All | `onum` | Old-style figures in Heliotrope prose, including the note editor |
| All | `frac`, `sups`, `subs` | Heliotrope only: any standalone `digits/digits` pair (`1/2`, `12/15`), numeric superscripts (`x^2^`) and subscripts (`H~2~O`). Both views retain the script markers. `frac` changes glyphs only; the text is identical across builds. Write `12\/15` for a plain slash in Markdown. |
| All | `dnom`, `numr`, `sinf`, `ordn` | No separate denominator, numerator, scientific inferior or ordinal style |
| All | `lnum`, `hist` | Default lining figures outside prose; no historical spelling variants |
| Concourse, upright Triplicate and upright Heliotrope | `smcp` | No conversion of lowercase to small caps |
| Concourse and Heliotrope | `kern`, `liga` | Default kerning and ligatures |
| Concourse and Heliotrope | `tnum`, `pnum` | Tabular UI counts and numeric columns, and Heliotrope tables as well. No forced proportional figures. |
| Concourse | `ss15` | Tailed lowercase l in every weight |
| Concourse | `ss01`–`ss14`, `ss16`–`ss19` | Unused aesthetic alternatives, open to taste |
| Triplicate | `ss01`, `ss02` | Poly and Code respectively, never combined. Code disables `liga` defensively for fallback fonts; Triplicate has no `liga` or `tnum` tag. |
| Triplicate italic | `ss03`–`ss05`, `swsh` | Unused alternative forms and swashes |
| Upright Heliotrope | `ss01` | Unused aesthetic alternative |
| Heliotrope | `ss02` | Alternative ampersand, unused by preference |
| Triplicate and Heliotrope | `ss08`–`ss10` | Unused aesthetic alternatives |

### One packed file

The same compiled app serves both builds. At start, before anything draws,
`lib/ui/private_fonts.dart` looks for `flutter_assets/typefaces.pack`,
checks its SHA-256 and registers the faces in memory. Without a pack, or
with a damaged one, the app uses the public fonts. The pack holds all faces
in one file, XORed with a fixed key, as Word does with fonts inside a
document: this is not secret, but no font file lies in the app folder and
none is ever written out. `tool/private-fonts.py` describes the layout.

**The pack is as private as the fonts.** Never put it, or an app that
contains it, into Git, GitHub, a public artifact, a shared cache or the Guix
store. The tool refuses to write inside a checkout. GitHub builds only the
public app; the private one is made from it on a trusted computer:

```sh
umask 077
fonts() { guix time-machine -C channels.scm -- shell python python-fonttools -- \
    python3 -B tool/private-fonts.py "$@"; }
fonts add "$OT" "$APP"     # APP: the unpacked Linux, Windows or macOS app
fonts verify "$OT" "$APP"  # also refuses loose private fonts
```

`OT` is the `+ OT family` directory of the OTF distribution. The pins in
`private-fonts.sha256` select the faces,
not their names alone, and the tool checks the features the app uses.
`inspect` reports the weight, style, OpenType tags, the `ss15` lowercase l
substitution and the SHA-256 of candidate files. Changing a file inside a
macOS app breaks its signature: `add` prints the command that signs it again
on a Mac.

To test with the real faces, write a pack outside the checkout and name it:

```sh
fonts pack "$OT" "$PRIVATE/typefaces.pack"
LALIA_FONT_PACK="$PRIVATE/typefaces.pack" flutter test --no-pub \
    test/private_fonts_test.dart test/licenses_test.dart \
    test/markdown_view_test.dart test/channel_preferences_test.dart
```

**Licenses and source** lists the font notices.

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
`--no-tree-shake-icons` to keep the full, unmodified font, and so does the
workflow for the desktop apps. Its packer checks the
[SHA-256](MaterialIcons.sha256).

Flutter's default release build modifies the font: it finds the code
points referenced by constant `IconData` values and runs `font-subset`
to drop unused glyphs. See `asset.dart` and
`build_system/targets/icon_tree_shaker.dart` under
`packages/flutter_tools/lib/src` in the pinned SDK.
