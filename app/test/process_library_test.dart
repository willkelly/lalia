import 'dart:convert';
import 'dart:io';

import 'package:flutter_test/flutter_test.dart';
import 'package:lalia/core/process_core.dart';
import 'package:lalia/core/protocol.dart';
import 'package:lalia/ui/model.dart';
import 'package:lalia/ui/store.dart';

import 'support/paired_profiles.dart';
import 'support/until.dart';

void main() {
  final executable = Platform.environment['LALIA_PEER'];
  test(
    'paired browsing and review are private until one measured file is confirmed',
    () async {
      final root = await Directory.systemTemp.createTemp('lalia-library');
      addTearDown(() => root.delete(recursive: true));
      final (:dirs, :ids) = await pairedProfiles(executable!, root);
      Future<Store> start(int i) async {
        final core = await ProcessCore.start(executable, stateFile: dirs[i]);
        final store = Store(core, clientId: 'test-$i');
        addTearDown(() async {
          store.dispose();
          await core.close();
        });
        return store;
      }

      final a = await start(0);
      final b = await start(1);
      for (final store in [a, b]) {
        await until(store, (s) => s.online);
      }
      final folder = await Directory('${root.path}/private').create();
      for (var i = 0; i < 300; i++) {
        await File('${folder.path}/title-$i.epub').writeAsString('$i');
      }
      const chat = '#dev';
      LibraryDialog dialog() => switch (a.state.dialog) {
        final LibraryDialog d => d,
        _ => fail('Missing browser: ${a.state.lastError}'),
      };
      LibraryPage page() => a.state.core.library!.page!;
      Future<void> ask(LibraryAction action, {bool refused = false}) async {
        a.dispatch(LibraryAct(dialog(), action));
        expect(dialog().sent, isNotNull, reason: action.op);
        var sawWorker = false;
        await until(a, (s) {
          if (s.core.library?.busy != null) sawWorker = true;
          return s.dialog is! LibraryDialog || dialog().pending == null;
        });
        if (action is! LibraryCancel) expect(sawWorker, isTrue);
        expect(dialog().problem, refused ? isNotNull : isNull);
        expect(a.state.lastError, isNull);
      }

      a.dispatch(const AttachFile(chat));
      a.dispatch(const BrowseLibrary());
      await ask(LibraryChoose(await folder.resolveSymbolicLinks()));
      expect(page().total, 300);
      expect(page().entries, hasLength(50));
      final revision = page().revision;
      await ask(LibraryPageTo(page(), 50, sort: LibrarySort.size));
      expect(page().revision, revision);
      expect(page().offset, 50);
      expect(page().sort, 'size');
      final child = await Directory('${folder.path}/Films').create();
      final source = await File(
        '${child.path}/café.mp4',
      ).writeAsString('first');
      await ask(LibraryPageTo(page(), 100), refused: true);
      expect(page().stale, isTrue);
      expect(page().offset, 50);
      await ask(const LibraryRefresh());
      expect(page().total, 301);
      await ask(LibraryPageTo(page(), 0, sort: LibrarySort.name));
      await ask(LibraryEnter(page(), 'Films'));
      expect(page().breadcrumbs, ['Films']);
      await ask(LibraryUp(page()));
      expect(page().breadcrumbs, isEmpty);
      await ask(LibraryEnter(page(), 'Films'));
      await ask(LibraryMeasure(page(), 'café.mp4', chat));
      final cancelled = dialog().review!;
      expect(cancelled.recipient, ids[1]);
      await ask(const LibraryCancel());
      expect(dialog().review, isNull);
      await ask(LibraryMeasure(page(), 'café.mp4', chat));
      final review = dialog().review!;
      expect(review.id, isNot(cancelled.id));
      expect(review.blob.size, 5);
      final blobs = Directory('${dirs[0]}/blobs-${ids[0]}-${ids[1]}');
      Future<List<String>> installed() => blobs
          .list()
          .map((f) => f.uri.pathSegments.last)
          .where((n) => RegExp(r'^[0-9a-f]{64}$').hasMatch(n))
          .toList();
      expect(await installed(), isEmpty);
      expect(a.state.filesOf(chat), isEmpty);
      expect(b.state.filesOf(chat), isEmpty);

      // Replacing the bytes after review must not fall back to a path offer.
      await source.writeAsString('other');
      a.dispatch(LibraryAct(dialog(), LibraryConfirm(review.id)));
      await until(a, (s) => s.offering.isEmpty);
      expect(dialog().problem, isNotNull);
      expect(await installed(), isEmpty);
      expect(a.state.filesOf(chat), isEmpty);
      await ask(const LibraryRefresh());
      await ask(LibraryMeasure(page(), 'café.mp4', chat));
      final selected = dialog().review!;
      expect(selected.blob.id, isNot(review.blob.id));
      a.dispatch(LibraryAct(dialog(), LibraryConfirm(selected.id)));
      var copying = false;
      await until(a, (s) {
        if (s.fileWork(chat)?.id == selected.id) copying = true;
        return s.offering.isEmpty && s.browsing.isEmpty;
      });
      expect(copying, isTrue);
      expect(a.state.dialog, isNull);
      expect(a.state.core.library!.page, isNull);
      expect(await installed(), [selected.blob.id]);
      await source.delete();
      await until(
        b,
        (s) => s.filesOf(chat).isNotEmpty && s.rowsOf(chat).isNotEmpty,
      );
      final received = b.state.filesOf(chat).single;
      expect(received.filename, 'café.mp4');
      expect(received.blob.toJson(), selected.blob.toJson());
      expect(received.id, selected.id);
      expect(received.retention, 'unrequested');
      expect(b.state.core.library!.page, isNull);
      final remote = jsonEncode(b.state.core);
      for (final secret in [folder.path, 'Films', 'title-', cancelled.id]) {
        expect(remote, isNot(contains(secret)));
      }
    },
    skip: executable == null ? 'LALIA_PEER is not set' : null,
  );
}
