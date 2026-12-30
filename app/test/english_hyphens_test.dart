import 'package:flutter/foundation.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:hegeltest_flutter/hegeltest_flutter.dart';
import 'package:lalia/core/english_hyphens.dart';
import 'package:lalia/core/english_patterns.dart';
import 'package:lalia/ui/licenses.dart';

import 'support/hegel.dart';

void main() {
  TestWidgetsFlutterBinding.ensureInitialized();

  test(
    'look for distinct small words in the message, with word boundaries',
    () {
      expect(looksEnglish('The landscape is beautiful.'), isTrue);
      expect(looksEnglish('What will you bring?'), isTrue);
      expect(looksEnglish('the the the'), isFalse);
      expect(looksEnglish('theatre history andante is2 their_name'), isFalse);
      expect(looksEnglish('Dit is een dag in mei.'), isFalse);
      expect(looksEnglish('Éthe andá.'), isFalse);
      expect(looksEnglish('the and ${"soleil " * 20}'), isFalse);
      expect(looksEnglish(''), isFalse);
    },
  );

  test('overlapping patterns, even suppressions and exceptions', () {
    expect(englishBreaks('conversation'), [3, 6, 8]);
    expect(englishBreaks('microphone'), [2, 5]);
    expect(englishBreaks('evening'), isEmpty);
    expect(englishBreaks('project'), isEmpty);
    expect(englishBreaks('obligatory'), [5, 6]);
    expect(englishBreaks('alphabet'), [2, 5]);
    expect(englishBreaks('dinner'), [3]);
  });

  test('only plain lower-case words of six letters or more', () {
    for (final word in [
      'paper',
      'Dinner',
      'dinNer',
      'dinner2',
      'dinner\n',
      'dinner🍽',
      'dîner',
      'a-dinner',
      'dinner_time',
      'dinner\u0301',
    ]) {
      expect(englishBreaks(word), isEmpty, reason: word);
    }
  });

  property('hyphens keep two letters before and three after', (tc) {
    final word = tc.draw(
      text(minSize: 1, maxSize: 36, minCodepoint: 97, maxCodepoint: 122),
    );
    final offsets = englishBreaks(word);
    expect(englishBreaks(word), offsets);
    expect(englishBreaks('${word}A'), isEmpty);
    if (word.length < 6) expect(offsets, isEmpty);
    var previous = 1;
    for (final offset in offsets) {
      expect(offset, greaterThan(previous));
      expect(offset, lessThanOrEqualTo(word.length - 3));
      previous = offset;
    }
  });

  test('the bundled patterns carry their notice into Licenses once', () async {
    addTearDown(LicenseRegistry.reset);
    registerFontLicenses();
    final entries = await LicenseRegistry.licenses
        .where((e) => e.packages.contains('Hyphenation patterns'))
        .toList();
    expect(
      entries.single,
      isA<LicenseEntryWithLineBreaks>().having(
        (e) => e.text,
        'notice',
        hyphenationNotice,
      ),
    );
    expect(hyphenationNotice, contains('Gerard D.C. Kuiken'));
    expect(
      hyphenationNotice,
      contains('notice and this notice are preserved.'),
    );
  });
}
