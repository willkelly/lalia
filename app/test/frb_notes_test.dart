import 'dart:io';

import 'package:flutter_test/flutter_test.dart';
import 'package:hegeltest_flutter/hegeltest_flutter.dart'
    show TestCase, integers, sampled;
import 'package:lalia/core/frb/api.dart';
import 'package:lalia/core/frb_core.dart';
import 'package:lalia/core/frb_notes.dart';
import 'package:lalia/core/notes.dart';
import 'package:lalia/core/protocol.dart' show wellFormed;

import 'support/hegel.dart';
import 'support/until.dart';

// Letters of one to four bytes, a letter with its accent apart, and emoji
// that are joined from several.
const _letters = [
  'a',
  '\n',
  'ß',
  '漢',
  '字',
  'か\u3099',
  'e\u0301',
  '🧀',
  '𠮷',
  '👍🏽',
  '🇩🇪',
  '👨\u200d👩\u200d👧',
  // Half a letter becomes U+FFFD on its way, as it does in the field.
  '\ud83d',
  '\ude00',
];

/// The notes of one chat, as the app reads them.
class _Notes {
  _Notes(this.sid, this.chat);
  final BigInt sid;
  final String chat;
  var _last = BigInt.zero;
  var _rev = BigInt.from(-1);
  List<ItemRowDto> _rows = const [];

  Future<ItemRowDto> row(String note, AnswerDto after) async {
    while (_rev < after.stateRev) {
      final next = nextFrame(sessionId: sid, lastNumber: _last);
      final frame = (await traceWait(next))!;
      _last = frame.number;
      _rev = frame.stateRev;
      _rows = frame.windows.single.rows ?? _rows;
    }
    return _rows.singleWhere((row) => row.id == note);
  }
}

void main() {
  late Directory dir;
  late _Notes notes;
  var number = 0;

  setUpAll(() async {
    await ensureFrbInitialized();
    dir = Directory.systemTemp.createTempSync('lalia-notes');
    final session = await createProfile(
      dataDir: dir.path,
      memberName: 'one',
      localOnly: true,
    );
    notes = _Notes(session.sessionId, session.defaultChatIdHex);
    await showWindows(
      sessionId: notes.sid,
      showNumber: BigInt.one,
      lookingAt: const [],
      windows: [
        WindowRequestDto(
          chatIdHex: notes.chat,
          feature: FeatureDto.notes,
          limit: 1000,
        ),
      ],
    );
  });
  tearDownAll(() async {
    await closeSession(sessionId: notes.sid);
    dir.deleteSync(recursive: true);
  });

  // One entry signed with two contents can break what names say of a text.
  test('a name that now means another letter or place is a new letter', () {
    StretchDto of(int first, int len) =>
        StretchDto(entry: 'e', first: first, len: len);
    final names = [of(0, 4)];
    expect(originOf('a𠮷cd', names, 'x𠮷cd', names), [-1, 1, 2, 3, 4]);
    expect(originOf('a𠮷cd', names, 'a𠮸cd', names), [0, -1, -1, 3, 4]);
    // What stands after "c" had to come after it before.
    final turned = [of(2, 2), of(0, 2)];
    expect(originOf('a𠮷cd', names, 'cda𠮷', turned), [3, 4, -1, -1, -1]);
  });

  property('what a person types in any script is what the note becomes', (
    TestCase tc,
  ) async {
    int small(int most) => tc.draw(integers(min: 0, max: most));
    String words(int most) => [
      for (var i = small(most); i > 0; i--) tc.draw(sampled(_letters)),
    ].join();
    // A place in UTF-16 that is not inside of a character.
    int place(String text, int from) {
      final at = from + small(text.length - from);
      return splits(text, at) ? at - 1 : at;
    }

    AnswerDto saved(AnswerDto answer) {
      expect(answer.refusal, isNull, reason: answer.reason);
      return answer;
    }

    final first = words(8);
    var seen = wellFormed(first);
    var answer = saved(
      await doNewNote(
        sessionId: notes.sid,
        chatIdHex: notes.chat,
        opId: 'new ${number++}',
        text: first,
      ),
    );
    final note = answer.item!;
    var row = await notes.row(note, answer);
    final entries = <String>[];
    for (var left = 1 + small(4); left > 0; left--) {
      // The person can type on before the app has shown the last stretch.
      if (small(1) == 0) {
        row = await notes.row(note, answer);
        entries.clear();
        expect(row.body.note!.text, seen);
      }
      final at = place(seen, 0);
      final splice = Splice(at, place(seen, at) - at, words(4));
      if (splice.isEmpty) continue;
      answer = saved(
        await editNote(
          sessionId: notes.sid,
          chatIdHex: notes.chat,
          opId: 'edit ${number++}',
          noteHex: note,
          base: row.changed.toInt(),
          entries: entries,
          seen: seen,
          splice: splice,
        ),
      );
      entries.add(answer.entry!);
      seen = wellFormed(splice.apply(seen));
    }
    row = await notes.row(note, answer);
    expect(row.body.note!.text, seen);
    expect(row.body.note!.pieces, isEmpty);
  });
}
