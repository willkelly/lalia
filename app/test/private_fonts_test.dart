// The pack's rules run everywhere. With LALIA_FONT_PACK the rest compares
// each style with the chosen face alone, not with platform-specific golden
// images or the font name in a TextStyle.
import 'dart:convert';
import 'dart:io';
import 'dart:typed_data';
import 'dart:ui' as ui;

import 'package:crypto/crypto.dart';
import 'package:flutter/foundation.dart';
import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:lalia/ui/note_figures.dart';
import 'package:lalia/ui/private_fonts.dart';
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

/// Writes a pack independently of tool/private-fonts.py.
Uint8List _pack(List<(String, Uint8List)> faces) {
  final content = BytesBuilder();
  for (final (family, file) in faces) {
    content
      ..addByte(family.length)
      ..add(ascii.encode(family))
      ..add(Uint8List(4)..buffer.asByteData().setUint32(0, file.length))
      ..add(file);
  }
  final key = base64.decode('n1u0S6eR8c0mZk5yVbQ3x7Jr2Hd9TgLwApXfOeMiCsE=');
  final bytes = content.takeBytes();
  return Uint8List.fromList([
    ...ascii.encode('LALIATF1'),
    ...sha256.convert(bytes).bytes,
    for (final (i, byte) in bytes.indexed) byte ^ key[i % key.length],
  ]);
}

/// The weight and slant a font states in its OS/2 table.
(int, FontStyle) _face(Uint8List font) {
  final d = ByteData.sublistView(font);
  for (var record = 12; ; record += 16) {
    if (ascii.decode(font.sublist(record, record + 4)) != 'OS/2') continue;
    final table = d.getUint32(record + 8);
    final italic = d.getUint16(table + 62) & 1 == 1;
    return (
      d.getUint16(table + 4),
      italic ? FontStyle.italic : FontStyle.normal,
    );
  }
}

void main() {
  TestWidgetsFlutterBinding.ensureInitialized();
  test('a pack returns every face, and any changed byte refuses it', () {
    final faces = [
      ('Concourse', Uint8List.fromList([0, 1, 0, 0, 7])),
      ('Concourse', Uint8List(300)),
      ('Heliotrope', Uint8List.fromList([9])),
      ('Triplicate', Uint8List(0)),
    ];
    final pack = _pack(faces);
    final read = unpackFonts(pack)!;
    expect(
      [
        for (final MapEntry(key: family, value: files) in read.entries)
          for (final file in files) (family, base64.encode(file)),
      ],
      [for (final (family, file) in faces) (family, base64.encode(file))],
    );
    for (var i = 0; i < pack.length; i++) {
      final changed = Uint8List.fromList(pack)..[i] ^= 1;
      expect(unpackFonts(changed), isNull, reason: 'byte $i');
      expect(unpackFonts(Uint8List.sublistView(pack, 0, i)), isNull);
    }
    expect(unpackFonts(_pack(faces.sublist(1, 3))), isNull);
  });

  if (fontPack == null) {
    test('only the checked reading faces reach the subtitle player', () async {
      final messenger =
          TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger;
      const channel = MethodChannel('lalia/player');
      final calls = <MethodCall>[];
      messenger.setMockMethodCallHandler(channel, (call) async {
        calls.add(call);
        return null;
      });
      addTearDown(() {
        messenger.setMockMethodCallHandler(channel, null);
        Lalia.privateFonts = false;
      });
      final plain = File('fonts/Roboto-Regular.ttf').readAsBytesSync();
      final bold = File('fonts/Roboto-Bold.ttf').readAsBytesSync();
      final pack = _pack([
        ('Concourse', plain),
        ('Concourse', bold),
        ('Heliotrope', plain),
        ('Triplicate', plain),
      ]);
      await loadPrivateFonts(bundle: OnePack(Uint8List(10)));
      expect(calls, isEmpty);
      await loadPrivateFonts(bundle: OnePack(pack));
      expect(calls.single.method, 'readingFaces');
      expect(calls.single.arguments, [plain, bold]);
    });

    test('no pack and a damaged pack leave the public fonts', () async {
      for (final pack in [null, Uint8List(0), Uint8List(4096)]) {
        await loadPrivateFonts(bundle: OnePack(pack));
        expect(Lalia.privateFonts, isFalse);
      }
      expect(bundledFonts.keys, isNot(contains('Triplicate')));
      expect(Lalia.sans.fontFamily, 'Roboto');
      expect(Lalia.sans.fontFeatures, isNull);
      expect(Lalia.chat(true), Lalia.sans);
      expect(Lalia.chat(false), Lalia.mono);
      expect(noteFigures('1/2 x^2^ H~2~O'), isEmpty);
    });
    return;
  }

  setUpAll(() async {
    await loadPackedFonts();
    expect(Lalia.privateFonts, isTrue);
  });

  test(
    'Concourse distinguishes lowercase l without changing capital I',
    () async {
      const tail = FontFeature.enable('ss15');
      final theme = Look.standard.theme();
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
    expect(Lalia.sectionFeatures, [
      ...Lalia.capitals,
      const FontFeature.enable('c2sc'),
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
      final faces = {
        for (final file in unpackFonts(
          File(fontPack!).readAsBytesSync(),
        )![family]!)
          _face(file): file,
      };
      expect(faces, hasLength(family == 'Concourse' ? 3 : 4));
      final seen = <Uint8List>[];
      for (final weight in weights) {
        for (final style in FontStyle.values) {
          if (family == 'Concourse' && style == FontStyle.italic) continue;
          final face = '$family-$weight-${style.name}';
          final loader = FontLoader(face);
          loader.addFont(
            Future.value(ByteData.sublistView(faces[(weight, style)]!)),
          );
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
