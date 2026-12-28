import 'dart:io';
import 'dart:ui' show ImageByteFormat;

import 'package:flutter/foundation.dart';
import 'package:flutter/rendering.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:lalia/ui/private_fonts.dart';
import 'package:yaml/yaml.dart';

/// Set LALIA_FONT_PACK to a pack from `tool/private-fonts.py pack` to run
/// a test the way the private build looks.
final String? fontPack = Platform.environment['LALIA_FONT_PACK'];

/// Registers the private faces as the app does. Call it before anything
/// reads a style of `Lalia`. Does nothing without a pack.
Future<void> loadPackedFonts() async {
  if (fontPack case final path?) {
    await loadPrivateFonts(bundle: OnePack(File(path).readAsBytesSync()));
  }
}

/// The assets of a build whose font pack is [pack], or that has none.
class OnePack extends CachingAssetBundle {
  OnePack(this.pack);

  final Uint8List? pack;

  @override
  Future<ByteData> load(String key) async => key == privatePack && pack != null
      ? ByteData.sublistView(pack!)
      : throw FlutterError('No asset $key');
}

/// The font files `pubspec.yaml` bundles, by the family it gives them.
final Map<String, List<String>> bundledFonts = switch (loadYaml(
  File('pubspec.yaml').readAsStringSync(),
)) {
  {'flutter': {'fonts': final List<Object?> families}} => {
    for (final family in families)
      if (family case {
        'family': final String name,
        'fonts': final List<Object?> fonts,
      })
        name: [
          for (final font in fonts)
            if (font case {'asset': final String asset}) asset,
        ],
  },
  _ => const {},
};

/// The ranges of characters a font file has glyphs for: its `cmap` table.
List<(int, int)> charactersIn(Uint8List font) {
  final d = ByteData.sublistView(font);
  final ranges = <(int, int)>[];
  for (var record = 12; record < 12 + 16 * d.getUint16(4); record += 16) {
    if (String.fromCharCodes(font, record, record + 4) != 'cmap') continue;
    final cmap = d.getUint32(record + 8);
    for (var i = 0; i < d.getUint16(cmap + 2); i++) {
      final table = cmap + d.getUint32(cmap + 8 + 8 * i);
      switch (d.getUint16(table)) {
        case 4:
          // Segments of 16-bit characters; the last is a U+FFFF sentinel.
          final ends = table + 14;
          final starts = ends + 2 + d.getUint16(table + 6);
          for (var k = 0; k < d.getUint16(table + 6) - 2; k += 2) {
            ranges.add((d.getUint16(starts + k), d.getUint16(ends + k)));
          }
        case 12:
          for (var k = 0; k < d.getUint32(table + 12); k++) {
            final group = table + 16 + 12 * k;
            ranges.add((d.getUint32(group), d.getUint32(group + 4)));
          }
      }
    }
  }
  return ranges;
}

final Map<String, List<(int, int)>> _coverage = {
  for (final MapEntry(key: family, value: files) in bundledFonts.entries)
    family: [for (final f in files) ...charactersIn(File(f).readAsBytesSync())],
};

/// Whether one of the bundled [families] can draw [rune].
bool drawable(int rune, Iterable<String> families) => families.any(
  (f) => (_coverage[f] ?? const []).any((r) => r.$1 <= rune && rune <= r.$2),
);

/// The characters on screen that no bundled font named by their own style
/// can draw.  Those are the ones a browser build fetches a font for: the
/// web engine looks no further than a style's family and its fallbacks,
/// and takes characters below U+00A0 as drawable.  Icons are drawn from
/// the icon font the Flutter tool bundles.
Set<String> undrawable(WidgetTester tester) {
  final missing = <String>{};
  void visit(InlineSpan span, TextStyle? inherited) {
    if (span is! TextSpan) return;
    final style = inherited?.merge(span.style) ?? span.style;
    final families = [?style?.fontFamily, ...?style?.fontFamilyFallback];
    if (!families.contains('MaterialIcons')) {
      for (final rune in (span.text ?? '').runes) {
        if (rune >= 0xA0 && !drawable(rune, families)) {
          missing.add(
            'U+${rune.toRadixString(16).toUpperCase()} in "${span.text}" '
            'drawn with $families',
          );
        }
      }
    }
    for (final child in span.children ?? const <InlineSpan>[]) {
      visit(child, style);
    }
  }

  for (final object in tester.allRenderObjects) {
    if (object is RenderParagraph) visit(object.text, null);
    if (object is RenderEditable && object.text != null) {
      visit(object.text!, null);
    }
  }
  return missing;
}

final String? _pictures = Platform.environment['LALIA_PICTURES'];

/// A test draws text in a font of plain boxes until the real ones are here.
Future<void> loadFontsForPictures() async {
  if (_pictures == null) return;
  await loadBundledFonts();
}

/// Use the app's text metrics when checking what fits in a window.
Future<void> loadBundledFonts() async {
  final icons =
      '${Platform.environment['FLUTTER_ROOT']}/bin/cache/artifacts/'
      'material_fonts/MaterialIcons-Regular.otf';
  for (final MapEntry(key: family, value: files) in {
    ...bundledFonts,
    'MaterialIcons': [icons],
  }.entries) {
    final loader = FontLoader(family);
    for (final f in files) {
      loader.addFont(
        File(f).readAsBytes().then((bytes) => bytes.buffer.asByteData()),
      );
    }
    await loader.load();
  }
}

/// Saves the window as NAME.png in the directory `LALIA_PICTURES`, if set.
/// Only for tests in real time.
Future<void> picture(WidgetTester tester, String name) async {
  if (_pictures == null) return;
  final layer = tester.binding.renderViews.single.debugLayer! as OffsetLayer;
  final image = await layer.toImage(layer.offset & tester.view.physicalSize);
  final png = await image.toByteData(format: ImageByteFormat.png);
  image.dispose();
  await File('$_pictures/$name.png').writeAsBytes(png!.buffer.asUint8List());
}
