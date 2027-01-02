// What a narrow screen must not take away, at any size of the text.
import 'package:flutter/material.dart' hide Row;
import 'package:flutter/rendering.dart' show RenderParagraph;
import 'package:flutter/services.dart' show LogicalKeyboardKey;
import 'package:flutter_test/flutter_test.dart';
import 'package:hegeltest_flutter/hegeltest_flutter.dart'
    show booleans, integers, sampled;
import 'package:lalia/core/core.dart' show FileRoom, FilmStore;
import 'package:lalia/core/frb/api.dart' show FileStateDto;
import 'package:lalia/core/player_device.dart' show Film;
import 'package:lalia/core/protocol.dart';
import 'package:lalia/core/search.dart';
import 'package:lalia/ui/ident.dart';
import 'package:lalia/ui/message_file.dart' show FileName, MessageFile;
import 'package:lalia/ui/model.dart';
import 'package:lalia/ui/pane.dart' show lineScale, reactionChoices;

import 'support/app.dart';
import 'support/film_player.dart';
import 'support/fonts.dart';
import 'support/hegel.dart';
import 'support/staged_folders.dart';
import 'support/voice.dart';

const _general = '#general', _word = 'lantern';
const _film = 'Night train to the coast.mkv';

/// With few words only the file decides whether the name stands above.
Row _saying(String text) => Row(
  chat: _general,
  id: 'said',
  eventId: 'e' * 64,
  author: 'd' * 64,
  text: text,
  ts: 1767812400000,
  status: 'received',
  files: [NamedFile(hash: 'f' * 64, size: 1000, name: 'hut.pdf')],
);
final _said = _saying(
  'It has two stoves and no light, so we need a $_word and matches.',
);

class _Core extends StagedVoice
    with StagedFolders
    implements SearchingCore, FileRoom, FilmStore {
  @override
  Future<Film> film(String chat, String item, int part, Future<void> closed) =>
      throw UnsupportedError('nothing plays here');
  @override
  MatchWindow get matchWindow => referenceMatches;
  @override
  Future<FoundPage?> findMessages(
    SearchQuestion question, {
    required bool more,
  }) async {
    final at = _said.text.indexOf(_word);
    return FoundPage(
      more: false,
      hits: [
        (
          row: _said,
          files: const [],
          marks: [(start: at, end: at + _word.length)],
        ),
      ],
    );
  }

  @override
  Future<({int? limit, int own})> fileRoom() async => (limit: 50, own: 3);
  @override
  Future<void> setFileLimit(int? bytes) async {}
}

void main() {
  final linux = TargetPlatformVariant.only(TargetPlatform.linux);
  testWidgets('a narrow screen keeps names, signs and words readable', (
    tester,
  ) async {
    await tester.runAsync(loadBundledFonts);
    addTearDown(tester.platformDispatcher.clearTextScaleFactorTestValue);
    var run = 0;
    final plays = <bool>{};
    await checkProperty((tc) async {
      final width = tc.draw(integers(min: 320, max: 560)).toDouble();
      final scale = tc.draw(sampled(const [1.0, 1.25, 1.5, 2.0]));
      final comes = tc.draw(booleans());
      final brief = tc.draw(booleans());
      final why =
          '$width wide, text at $scale, ${comes ? 'loading' : 'new'}, '
          '${brief ? 'few' : 'many'} words';
      tester.platformDispatcher.textScaleFactorTestValue = scale;
      final core = _Core()
        ..shares.add(
          StagedFolder(
            'f1',
            files: [
              StagedFile(
                _film,
                size: 3 << 30,
                use: comes ? FileStateDto.fetching : null,
                done: 1 << 30,
              ),
            ],
          ),
        );
      final store = await pumpApp(
        tester,
        core: core,
        player: FilmRunner(),
        key: 'narrow ${run++}',
        size: Size(width, 900),
        disposeAtEnd: false,
      );
      Future<void> go(UiEvent event) async {
        store.dispatch(event);
        await tester.pumpAndSettle();
      }

      Future<void> escape() async {
        await tester.sendKeyEvent(LogicalKeyboardKey.escape);
        await tester.pumpAndSettle();
      }

      core.out.add(
        Snapshot(
          rev: 1,
          online: true,
          reactions: true,
          chats: const [generalChannel],
          rows: [brief ? _saying('Look:') : _said],
          defaultChat: _general,
          localEndpoint: '1' * 64,
          networkId: '0' * 64,
          extensions: const {'finds_messages': true, 'chat_windows': true},
        ),
      );
      core.change(() {});
      await tester.pumpAndSettle();

      // A file stands beside the name only if its button has room there too.
      final file = tester.getRect(find.byType(MessageFile));
      final button = tester.getRect(byHint('Download'));
      final nick = tester.getRect(find.textContaining('<'));
      final inLine = button.top < tester.getRect(find.byType(FileName)).bottom;
      if (nick.bottom > file.top) {
        expect(inLine, isTrue, reason: 'a file beside the name, $why');
      } else {
        // As wide as it is now, but beside the name.
        expect(
          file.width - nick.width - 8,
          lessThan(160 * scale.clamp(1, 1.5) + 96),
          reason: 'the file would fit beside the name, $why',
        );
      }

      await tester.tap(byId(ident('actions', _general, 'said')));
      await tester.pumpAndSettle();
      final cells = <Rect>[];
      for (final sign in reactionChoices) {
        final cell = tester.getRect(find.bySemanticsLabel('React $sign'));
        // Its box ends at the cell, also if what is drawn does not.
        final glyph = tester.renderObject<RenderParagraph>(
          find.descendant(
            of: find.text(sign).last,
            matching: find.byType(RichText),
          ),
        );
        expect(
          glyph.getMaxIntrinsicWidth(double.infinity),
          lessThanOrEqualTo(cell.width),
          reason: '$sign stays in its cell, $why',
        );
        expect(cells.where(cell.deflate(.5).overlaps), isEmpty, reason: why);
        cells.add(cell);
      }
      await escape();

      await go(const OpenPicker(filter: PickerFilter.messages));
      await go(const PickerQuery(_word, filter: PickerFilter.messages));
      final found = tester
          .renderObjectList<RenderParagraph>(
            find.descendant(
              of: byId('dialog'),
              matching: find.byType(RichText),
            ),
          )
          .where((p) => p.text.toPlainText().contains('$_word and'))
          .single;
      final at = found.text.toPlainText().indexOf(_word);
      final boxes = found.getBoxesForSelection(
        TextSelection(baseOffset: at, extentOffset: at + _word.length),
      );
      expect(boxes, isNotEmpty, reason: 'the found word, $why');
      for (final box in boxes) {
        expect(box.right, lessThanOrEqualTo(found.size.width + 1), reason: why);
        expect(box.bottom, lessThanOrEqualTo(found.size.height + 1));
      }
      await escape();

      await go(const OpenSettings());
      expect(
        tester.getSize(find.textContaining('When it is full')).width,
        greaterThan(tester.getSize(byId('file-limit')).width * .55),
        reason: 'what the room for files is, $why',
      );
      expect(
        tester
            .getRect(byId('file-limit'))
            .contains(tester.getCenter(find.byType(DropdownButton<(int?,)>))),
        isTrue,
      );
      await escape();

      await go(OpenFiles(folderPane('f1')));
      final name = find.byType(FileName);
      final isWhole = find.text(_film).evaluate().isNotEmpty;
      final play = find.descendant(
        of: byId(ident('files-row', 'f1', _film)),
        matching: find.byIcon(Icons.play_arrow),
      );
      final least = 90 * lineScale(tester.element(name));
      if (play.evaluate().isNotEmpty) {
        plays.add(true);
        expect(
          isWhole ||
              tester
                          .getRect(
                            find.ancestor(
                              of: play,
                              matching: find.byType(IconButton),
                            ),
                          )
                          .left -
                      8 -
                      tester.getRect(name).left >=
                  least - .01,
          isTrue,
          reason: 'the name beside Play, $why',
        );
      } else {
        plays.add(false);
        expect(
          tester.getSize(name).width - 36,
          lessThan(least),
          reason: 'Play has room, $why',
        );
      }
      await tester.pumpWidget(const SizedBox());
      await tester.pump(Duration.zero);
      store.dispose();
    });
    expect(plays, {true, false});
  }, variant: linux);
}
