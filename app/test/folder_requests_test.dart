import 'dart:async';

import 'package:flutter_test/flutter_test.dart';
import 'package:lalia/core/frb/api.dart' show FileKeyDto;
import 'package:lalia/core/frb/api/files.dart'
    show FilmDto, FilmOpenDto, FilmOutcomeDto;
import 'package:lalia/core/frb/api/folders.dart';
import 'package:lalia/core/frb/frb_generated.dart';
import 'package:lalia/core/frb_core.dart';

import 'support/quiet_bridge.dart';

// Delay the first request on its way to the node. A second call would
// arrive before it, and the first would replace those newer views.
class _Bridge extends QuietBridge {
  final openings = <Completer<FilmOpenDto>>[];
  final dropped = <int>[];

  @override
  int crateApiFilesDoPrepareFilm({
    required BigInt sessionId,
    required FileKeyDto key,
  }) {
    openings.add(Completer<FilmOpenDto>());
    return openings.length;
  }

  @override
  Future<FilmOpenDto> crateApiFilesDoFilm({
    required BigInt sessionId,
    required int id,
  }) => openings[id - 1].future;

  @override
  void crateApiFilesDropFilm({required BigInt sessionId, required int id}) {
    dropped.add(id);
  }

  final first = Completer<void>();
  final received = <List<FolderViewAskDto>>[];
  var calls = 0;

  @override
  Future<void> crateApiFoldersDoShowFolderViews({
    required BigInt sessionId,
    required List<FolderViewAskDto> views,
  }) async {
    if (++calls == 1) await first.future;
    received.add(List.of(views));
  }
}

FolderViewAskDto _view(String key, String words) => FolderViewAskDto(
  key: key,
  question: FolderQuestionDto(
    place: FolderPlaceDto.all,
    path: '',
    words: words,
    notHere: false,
    order: FolderOrderDto.name,
    descending: false,
  ),
  limit: 500,
);

Future<FrbCore> _open(_Bridge bridge) {
  RustLib.initMock(api: bridge);
  return FrbCore.openLocal(dataDir: 'unused');
}

void main() {
  tearDown(RustLib.dispose);
  testWidgets('closing before the node claims a film ends only that wait', (
    tester,
  ) async {
    final bridge = _Bridge();
    final core = await _open(bridge);
    final closed = Completer<void>();
    final playing = Completer<void>();
    final first = core.film(quietChat, 'folder:01', 0, closed.future);
    final next = core.film(quietChat, 'folder:01', 0, playing.future);
    closed.complete();
    await tester.pump();
    expect(bridge.dropped, [1]);
    final error = StateError('unknown film opening');
    bridge.openings.first.completeError(error);
    expect(await first, isNull);
    bridge.openings.last.completeError(error);
    await expectLater(next, throwsA(same(error)));
    expect(bridge.dropped, [1, 2]);

    final replaced = Completer<void>();
    final ready = core.film(quietChat, 'folder:01', 0, replaced.future);
    replaced.complete();
    await tester.pump();
    bridge.openings.last.complete(
      FilmOpenDto(
        outcome: FilmOutcomeDto.ready,
        film: FilmDto(id: 3, size: BigInt.one),
      ),
    );
    expect(await ready, isNull);
    expect(bridge.dropped, [1, 2, 3]);

    final last = core.film(quietChat, 'folder:01', 0, playing.future);
    await core.close();
    bridge.openings.last.completeError(error);
    expect(await last, isNull);
  });

  final first = [_view('files:found', 'a')];
  final newest = [_view('all', ''), _view('files:found', 'abc')];

  for (final clear in [false, true]) {
    testWidgets('only the newest folder views follow a slow request '
        '(clear: $clear)', (tester) async {
      final bridge = _Bridge();
      final core = await _open(bridge);
      final last = clear ? <FolderViewAskDto>[] : newest;
      final views = [...last];
      core
        ..showFolderViews(first)
        ..showFolderViews([_view('files:found', 'ab')])
        ..showFolderViews(views);
      views.clear();
      await tester.pump();
      bridge.first.complete();
      await tester.pump();
      expect(bridge.received, [first, last]);

      core.showFolderViews(first);
      await tester.pump();
      expect(bridge.received, [first, last, first]);
      await core.close();
    });
  }

  for (final fails in [false, true]) {
    testWidgets('a slow folder request cannot hold up or change the next '
        'session (fails: $fails)', (tester) async {
      final old = _Bridge();
      final core = await _open(old);
      core
        ..showFolderViews(first)
        ..showFolderViews(newest);
      var closed = false;
      unawaited(core.close().then((_) => closed = true));
      await tester.pump();
      expect(closed, isTrue);
      expect(old.calls, 1);

      RustLib.dispose();
      final next = _Bridge()..first.complete();
      final reopened = await _open(next);
      reopened.showFolderViews(first);
      await tester.pump();
      expect(next.received, [first]);
      core.showFolderViews(const []);
      if (fails) {
        old.first.completeError('session gone');
      } else {
        old.first.complete();
      }
      await tester.pump();
      expect(old.calls, 1);
      expect(next.received, [first]);
      await reopened.close();
    });
  }

  testWidgets('a failed folder request stops the session', (tester) async {
    final bridge = _Bridge();
    final core = await _open(bridge);
    final errors = <Object>[];
    core.snapshots.listen(null, onError: errors.add);
    core
      ..showFolderViews(first)
      ..showFolderViews(newest);
    bridge.first.completeError('invalid question');
    await tester.pump();
    expect(errors, ['Lalia has to be started again.']);
    core.showFolderViews(const []);
    await tester.pump();
    expect(bridge.calls, 1);
    await core.close();
  });
}
