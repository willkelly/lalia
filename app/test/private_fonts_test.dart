// Run in the staged native tree. Compare with the chosen face alone, not
// with platform-specific golden images or the font name in a TextStyle.
import 'dart:io';
import 'dart:ui' as ui;

import 'package:flutter/foundation.dart';
import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:lalia/ui/note_figures.dart';
import 'package:lalia/ui/theme.dart';

import 'support/fonts.dart';

Future<Uint8List> _draw(
  TextStyle style, [
  String sample = 'Il01 Off 12:35',
]) async {
  final recorder = ui.PictureRecorder();
  final text = TextPainter(
    text: TextSpan(text: sample, style: style.copyWith(fontSize: 36)),
    textDirection: TextDirection.ltr,
  )..layout();
  text.paint(Canvas(recorder), Offset.zero);
  text.dispose();
  final picture = recorder.endRecording();
  final image = await picture.toImage(360, 64);
  picture.dispose();
  final bytes = await image.toByteData();
  image.dispose();
  return Uint8List.sublistView(bytes!);
}

void main() {
  TestWidgetsFlutterBinding.ensureInitialized();
  if (!Lalia.privateFonts) {
    test('ordinary builds contain only the public families', () {
      expect(Directory('private-fonts').existsSync(), isFalse);
      expect(bundledFonts.keys, isNot(contains('Triplicate')));
      expect(Lalia.sans.fontFeatures, isNull);
      expect(Lalia.chat(true), Lalia.sans);
      expect(Lalia.chat(false), Lalia.mono);
      expect(noteFigures('1/2 x^2^ H~2~O'), isEmpty);
    });
    return;
  }

  setUpAll(() async {
    for (final family in ['Concourse', 'Heliotrope', 'Triplicate']) {
      final loader = FontLoader(family);
      for (final asset in bundledFonts[family]!) {
        loader.addFont(rootBundle.load(asset));
      }
      await loader.load();
    }
  });

  test(
    'Concourse distinguishes lowercase l without changing capital I',
    () async {
      const tail = FontFeature.enable('ss15');
      final theme = Lalia.theme();
      for (final style in [
        Lalia.sans,
        theme.textTheme.bodyMedium!,
        theme.textTheme.labelLarge!,
        theme.primaryTextTheme.titleMedium!,
        theme.tooltipTheme.textStyle!,
        theme.dialogTheme.titleTextStyle!,
      ]) {
        expect(style.fontFamily, 'Concourse');
        expect(style.fontFeatures, contains(tail));
      }
      expect(Lalia.tabular.fontFeatures, contains(tail));
      for (final weight in [
        FontWeight.w400,
        FontWeight.w600,
        FontWeight.w700,
      ]) {
        final style = Lalia.sans.copyWith(fontWeight: weight);
        final plain = style.copyWith(fontFeatures: const []);
        for (final text in ['l', 'Ill Illinois', 'I']) {
          expect(
            listEquals(await _draw(style, text), await _draw(plain, text)),
            text == 'I',
            reason: '$weight: $text',
          );
        }
      }
    },
  );

  test('Triplicate Poly changes advances in all four real faces', () {
    final poly = Lalia.chat(true);
    final fixed = Lalia.chat(false);
    expect(poly.fontFamily, 'Triplicate');
    expect(fixed.fontFamily, 'Triplicate');
    expect(poly.fontFeatures, const [FontFeature.enable('ss01')]);
    expect(fixed.fontFeatures, isEmpty);
    for (final weight in [FontWeight.w400, FontWeight.w700]) {
      for (final slant in FontStyle.values) {
        double measure(TextStyle style, String sample) =>
            width(style.copyWith(fontWeight: weight, fontStyle: slant), sample);
        expect(measure(fixed, 'iiii'), measure(fixed, 'mmmm'));
        expect(
          measure(poly, 'iiii'),
          lessThan(measure(poly, 'mmmm')),
          reason: '$weight $slant',
        );
      }
    }
  });

  test('UI caps, clocks and code request only their own alternates', () {
    const caps = FontFeature.enable('case');
    expect(Lalia.capitals, const [FontFeature.enable('ss15'), caps]);
    expect(Lalia.sectionFeatures, const [
      ...Lalia.capitals,
      FontFeature.enable('c2sc'),
    ]);
    expect(Lalia.clockFeatures, const [FontFeature.enable('calt')]);
    expect(Lalia.code.fontFeatures, const [
      FontFeature.enable('ss02'),
      FontFeature.disable('liga'),
      FontFeature.disable('calt'),
    ]);
    for (final style in [
      Lalia.chat(true),
      Lalia.mono,
      Lalia.code,
      Lalia.document,
    ]) {
      expect(Lalia.caseFor(style, 'A-B').fontFeatures, [
        ...?style.fontFeatures,
        caps,
      ]);
      expect(Lalia.caseFor(style, 'A-b'), style);
    }
  });

  test('Heliotrope scopes special figures to explicit prose runs', () async {
    expect(Lalia.document.fontFeatures, const [FontFeature.oldstyleFigures()]);
    const text =
        'H~2~O x^12^ (1/2), 12/15 12/10/2026 3.1/2 a/1/2 /1/2 ~~42~~ 12';
    final spans = noteProse(text, Lalia.document);
    expect(spans.toPlainText(), text);
    final special = spans.children!.whereType<TextSpan>().where(
      (s) => s.style != null,
    );
    expect(
      special.map((s) => (s.text, s.style!.fontFeatures!.single.feature)),
      [('2', 'subs'), ('12', 'sups'), ('1/2', 'frac'), ('12/15', 'frac')],
    );
    for (final span in special) {
      final normal = Lalia.document.copyWith(fontFeatures: const []);
      final shaped = normal.merge(span.style);
      expect(
        listEquals(
          await _draw(shaped, span.text!),
          await _draw(normal, span.text!),
        ),
        isFalse,
      );
    }
  });

  for (final (family, weights) in [
    ('Triplicate', [400, 700]),
    ('Heliotrope', [400, 600]),
    ('Concourse', [400, 600, 700]),
  ]) {
    test('$family uses the real outlines for every face', () async {
      final seen = <Uint8List>[];
      for (final weight in weights) {
        for (final style in FontStyle.values) {
          if (family == 'Concourse' && style == FontStyle.italic) continue;
          final face = '$family-$weight-${style.name}';
          final loader = FontLoader(face);
          loader.addFont(rootBundle.load('private-fonts/$face.otf'));
          await loader.load();
          final reference = await _draw(TextStyle(fontFamily: face));
          final actual = await _draw(
            TextStyle(
              fontFamily: family,
              fontWeight: FontWeight.values[weight ~/ 100 - 1],
              fontStyle: style,
            ),
          );
          expect(listEquals(reference, actual), isTrue, reason: face);
          expect(
            seen.any((other) => listEquals(other, actual)),
            isFalse,
            reason: face,
          );
          seen.add(actual);
        }
      }
    });
  }

  test(
    'Triplicate Code, Heliotrope figures and Concourse small caps shape',
    () async {
      for (final (a, b, text) in [
        (Lalia.mono, Lalia.code, 'Il10O'),
        (Lalia.document, Lalia.document.copyWith(fontFeatures: []), '123456'),
        (
          Lalia.sans,
          Lalia.sans.copyWith(fontFeatures: Lalia.sectionFeatures),
          'CHANNELS',
        ),
      ]) {
        expect(
          listEquals(await _draw(a, text), await _draw(b, text)),
          isFalse,
          reason: text,
        );
      }
    },
  );

  test(
    'Triplicate and Concourse raise the colon between fixed digits',
    () async {
      const sample = '10:30';
      final clock = Lalia.mono.copyWith(fontFeatures: Lalia.clockFeatures);
      final plain = clock.copyWith(
        fontFeatures: const [FontFeature.disable('calt')],
      );
      // Isolate the punctuation; compare the top and bottom of the actual ink.
      Future<(int, int)> colon(TextStyle style) async {
        final pixels = await _draw(style, sample);
        final start = width(style, '10').ceil();
        final end = width(style, '10:').floor();
        final ink = [
          for (var y = 0; y < 64; y++)
            for (var x = start; x < end; x++)
              if (pixels[4 * (360 * y + x) + 3] > 0) y,
        ];
        return (ink.first, ink.last);
      }

      final raised = await colon(clock);
      final normal = await colon(plain);
      expect(raised.$1, lessThan(normal.$1));
      expect(raised.$2, lessThan(normal.$2));
      for (final weight in [
        FontWeight.w400,
        FontWeight.w600,
        FontWeight.w700,
      ]) {
        final style = Lalia.tabular.copyWith(fontWeight: weight);
        final contextual = Lalia.time.copyWith(fontWeight: weight);
        expect(width(contextual, sample), width(style, '11:11'));
        final before = await colon(style);
        final after = await colon(contextual);
        expect(after.$1, lessThan(before.$1), reason: '$weight');
        expect(after.$2, lessThan(before.$2), reason: '$weight');
      }
    },
  );

  test('Concourse counts and Triplicate timestamps have stable widths', () {
    expect(Lalia.tabular.fontFamily, 'Concourse');
    expect(
      Lalia.tabular.fontFeatures,
      contains(const FontFeature.tabularFigures()),
    );
    expect(width(Lalia.sans, '11:11'), isNot(width(Lalia.sans, '08:08')));
    expect(width(Lalia.tabular, '11:11'), width(Lalia.tabular, '08:08'));
    final clock = Lalia.mono.copyWith(fontFeatures: Lalia.clockFeatures);
    expect(width(clock, '11:11'), width(clock, '08:08'));
    for (final weight in [FontWeight.w400, FontWeight.w600, FontWeight.w700]) {
      final style = Lalia.tabular.copyWith(fontWeight: weight);
      expect(width(style, '111'), width(style, '888'));
    }
  });
}

double width(TextStyle style, String time) {
  final text = TextPainter(
    text: TextSpan(text: time, style: style.copyWith(fontSize: 36)),
    textDirection: TextDirection.ltr,
  )..layout();
  final result = text.width;
  text.dispose();
  return result;
}
