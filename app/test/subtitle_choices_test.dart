import 'dart:convert';

import 'package:flutter_test/flutter_test.dart';
import 'package:lalia/core/player_device.dart';
import 'package:lalia/ui/channel_choices.dart';
import 'package:lalia/ui/subtitle_choices.dart';

void main() {
  const ja = SoundTrack(1, language: 'ja');
  const en = SoundTrack(2, language: 'en');
  const english = SubtitleTrack(1, language: 'en', isDefault: true);
  const signs = SubtitleTrack(2, language: 'ja', forced: true);
  const other = SubtitleTrack(3, language: 'de', forced: true);
  const hearing = SubtitleTrack(4, language: 'en', hearing: true);
  const french = SubtitleTrack(5, language: 'fr');
  const ordinary = [english, signs, other, hearing, french];
  const empty = SubtitleChoices();

  test('only a saved language can start a separate file', () {
    const us = SubtitleTrack(101, file: 'One.en-US.srt', language: 'en-US');
    const plain = SubtitleTrack(102, file: 'One.eng.ass', language: 'en');
    const forced = SubtitleTrack(
      103,
      file: 'One.ja.forced.srt',
      language: 'ja',
      forced: true,
    );
    const local = SubtitleTrack(
      151,
      file: 'Local.srt',
      language: 'en',
      local: true,
    );
    const files = [us, plain, forced, local];
    final saved = SubtitleChoices.remember(ja, us)!;
    expect(empty.start(ja, files), 0);
    expect(SubtitleChoices.remember(ja, null)!.start(ja, files), 0);
    expect(saved.start(ja, [hearing, ...files]), hearing.number);
    expect(saved.start(ja, [plain, us]), us.number);
    expect(saved.start(ja, [local]), 0);
    expect(SubtitleChoices.remember(ja, local), isNull);
    expect(
      SubtitleChoices.remember(ja, forced)!.start(ja, files),
      forced.number,
    );
  });

  test('foreign parts and Off never turn into a full track next time', () {
    expect(empty.start(ja, ordinary), 1);
    expect(empty.start(en, ordinary), 0);
    expect(empty.start(null, ordinary), 0);
    expect(
      empty.start(ja, [
        ...ordinary,
        const SubtitleTrack(6, language: 'de', isDefault: true),
      ]),
      2,
    );
    final forced = SubtitleChoices.remember(ja, other)!;
    expect(forced.start(ja, ordinary), 3);
    expect(forced.start(ja, [english, signs]), 2);
    expect(forced.start(ja, [english]), 0);
    final off = forced.withChanges(SubtitleChoices.remember(ja, null)!);
    expect(off.start(ja, ordinary), 2);
    expect(off.start(ja, [english]), 0);
    expect(off.last!.language, 'de');
  });

  test('one preference per sound, one last reading language across sounds', () {
    final both = SubtitleChoices.remember(
      ja,
      hearing,
    )!.withChanges(SubtitleChoices.remember(en, french)!);
    expect(both.start(ja, ordinary), 4);
    expect(both.start(ja, [english]), 1);
    expect(both.start(en, ordinary), 5);
    expect(both.turnOn(ja, ordinary), 5);
    expect(empty.turnOn(ja, [hearing, english]), 1);
    expect(SubtitleChoices.remember(ja, hearing)!.turnOn(en, ordinary), 4);
    expect(empty.turnOn(ja, [other, signs]), 3);
    expect(empty.turnOn(ja, [const SubtitleTrack(1, playable: false)]), 0);
    expect(SubtitleChoices.remember(null, english), isNull);
    expect(SubtitleChoices.remember(const SoundTrack(1), english), isNull);
    expect(SubtitleChoices.remember(ja, const SubtitleTrack(1)), isNull);
    expect(
      SubtitleChoices.remember(
        const SoundTrack(1, language: 'ja', commentary: true),
        english,
      ),
      isNull,
    );
    expect(
      SubtitleChoices.remember(
        ja,
        const SubtitleTrack(1, language: 'en', commentary: true),
      ),
      isNull,
    );
  });

  test('C and automatic subtitles recognise regional language tags', () {
    const arabic = SubtitleTrack(1, language: 'ar');
    const us = SubtitleTrack(2, language: 'en-US', isDefault: true);
    const ukSigns = SubtitleTrack(3, language: 'en-GB', forced: true);
    const enSigns = SubtitleTrack(4, language: 'en', forced: true);
    expect(empty.turnOn(ja, [arabic, us]), 2);
    expect(empty.turnOn(ja, [us, english]), 1);
    expect(empty.start(en, [us]), 0);
    expect(empty.start(en, [us, ukSigns]), 3);
    expect(empty.start(en, [ukSigns, enSigns]), 4);
  });

  test('regional choices stay separate and prefer the exact track', () {
    const pt = SoundTrack(1, language: 'pt');
    const br = SoundTrack(2, language: 'pt-BR');
    const portuguese = SubtitleTrack(3, language: 'pt');
    const brazilian = SubtitleTrack(2, language: 'pt-BR');
    final choices = SubtitleChoices.remember(
      pt,
      brazilian,
    )!.withChanges(SubtitleChoices.remember(br, null)!);
    final saved = SubtitleChoices.read(choices.toJson());
    expect(saved.start(pt, [portuguese, brazilian]), 2);
    expect(saved.start(br, [portuguese, brazilian]), 0);
    expect(saved.start(pt, [portuguese]), 3);
    expect(saved.turnOn(ja, [english, brazilian]), 2);
    expect(saved.turnOn(ja, [english, portuguese]), 3);
  });

  test('saving a size and a language preserves unfamiliar choices', () {
    final saved = readChoices(
      jsonEncode({
        'filmSubtitles': {
          'de': ['en', true, false, 1],
          'it': 'off',
          'new': false,
        },
      }),
    );
    final next = saved.choices.filmSubtitles
        .withChanges(SubtitleChoices.remember(ja, hearing)!)
        .withChanges(const SubtitleChoices(size: 125));
    final changes = saved.choices.copyWith(filmSubtitles: next);
    final again = readChoices(saved.encode(changes, replaceWindow: false));
    expect(again.choices.filmSubtitles.size, 125);
    expect(again.choices.filmSubtitles.start(ja, ordinary), 4);
    expect(again.fields['filmSubtitles'], {
      'de': ['en', true, false, 1],
      'it': 'off',
      'new': false,
      'ja': ['en', false, true],
      'last': ['en', false, true],
      'size': 125,
    });
    const window = '{"future":[1.234567890123456789]}';
    final newer = readChoices('{"window":$window}');
    final encoded = newer.encode(changes, replaceWindow: false);
    expect(encoded, contains('"window":$window'));
    expect(readChoices(encoded).choices.filmSubtitles.size, 125);
  });
}
