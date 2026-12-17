import 'dart:io';

import 'package:flutter_test/flutter_test.dart';
import 'package:lalia/core/process_core.dart';
import 'package:lalia/ui/file_card.dart';
import 'package:lalia/ui/model.dart';
import 'package:lalia/ui/store.dart';

import 'support/paired_profiles.dart';
import 'support/until.dart';

void main() {
  final executable = Platform.environment['LALIA_PEER'];
  test(
    'paired cards export an independent copy and withdraw by sender',
    () async {
      final root = await Directory.systemTemp.createTemp('lalia-files');
      addTearDown(() => root.delete(recursive: true));
      final (:dirs, :ids) = await pairedProfiles(executable!, root);
      final launches = <Uri>[];
      Future<Store> start(int i) async {
        final core = await ProcessCore.start(executable, stateFile: dirs[i]);
        final store = Store(
          core,
          // Deliberately exercise the same generated offer ID both ways.
          clientId: 'same',
          launch: (uri) async {
            launches.add(uri);
            return true;
          },
        );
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
      const chat = '#dev';
      // The same chat and id in opposite directions must stay independent.
      for (final (i, store) in [a, b].indexed) {
        final source = await File(
          '${dirs[i]}/café #1 %.bin',
        ).writeAsString('from $i');
        store.dispatch(const AttachFile(chat));
        expect(store.state.dialog, isA<FileOfferDialog>());
        store.dispatch(OfferPath(source.path));
        store.dispatch(const ConfirmOffer());
        expect(store.state.offering, isNotEmpty);
        var sawPending = false;
        await until(store, (s) {
          if (s.fileWork(chat) != null) sawPending = true;
          return s.offering.isEmpty;
        });
        expect(store.state.lastError, isNull);
        expect(sawPending, isTrue);
        expect(store.state.fileWork(chat), isNull);
        final own = store.state.filesOf(chat).singleWhere((f) => f.outgoing);
        expect(own.filename, 'café #1 %.bin');
        await source.delete();
      }
      final id = a.state.filesOf(chat).singleWhere((f) => f.outgoing).id;
      final first = (chat: chat, sender: ids[0], id: id);
      final second = (chat: chat, sender: ids[1], id: id);
      for (final store in [a, b]) {
        await until(
          store,
          (s) => s.filesOf(chat).length == 2 && s.rowsOf(chat).length == 2,
        );
        for (final key in [first, second]) {
          final card = store.state.file(key)!;
          expect(store.state.filePost(card)?.file?.sender, key.sender);
          expect(store.state.fileTwin(card), isTrue);
        }
      }
      b.dispatch(const ShowFiles(chat));
      b.dispatch(FileAct(first, 'download'));
      await until(
        b,
        (s) => s.file(first)?.download == 'cached' || s.lastError != null,
      );
      expect(b.state.lastError, isNull);

      Future<void> confirm() async {
        b.dispatch(const ConfirmExport());
        expect(b.state.filing, isNotEmpty);
        await until(b, (s) => s.filing.isEmpty);
      }

      final copy = File('${root.path}/copy #1 %.bin');
      await copy.writeAsString('existing');
      b.dispatch(FileAct(first, 'open'));
      b.dispatch(ExportPath(copy.path));
      await confirm();
      expect(b.state.lastError, isNull);
      expect(
        b.state.dialog,
        isA<FileExportDialog>()
            .having((d) => d.path, 'destination', copy.path)
            .having((d) => d.open, 'open after saving', isTrue)
            .having((d) => d.sent, 'pending', isNull)
            .having(
              (d) => d.refused,
              'refusal',
              fileErrorText('destination_exists'),
            ),
      );
      expect(launches, isEmpty);
      expect(await copy.readAsString(), 'existing');
      await copy.delete();
      // Retry in the same dialog without typing the destination again.
      await confirm();
      expect(b.state.dialog, isNull);
      expect(b.state.lastError, isNull);
      expect(launches, [copy.uri]);
      expect(await copy.readAsString(), 'from 0');
      await copy.writeAsString('edited externally');

      a.dispatch(const ShowFiles(chat));
      a.dispatch(FileAct(first, 'revoke'));
      await until(b, (s) => s.file(first)?.access == 'revoked');
      expect(b.state.file(second)?.access, 'open');
      final another = File('${root.path}/another.bin');
      b.dispatch(FileAct(first, 'export'));
      b.dispatch(ExportPath(another.path));
      await confirm();
      expect(b.state.dialog, isNull);
      expect(b.state.lastError, isNull);
      expect(await another.readAsString(), 'from 0');
      expect(await copy.readAsString(), 'edited externally');
      expect(launches, [copy.uri]);
    },
    skip: executable == null ? 'LALIA_PEER is not set' : null,
  );
}
