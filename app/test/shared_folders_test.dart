import 'dart:async';

import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:lalia/core/protocol.dart' show FileUse, FileUseState, NamedFile;
import 'package:lalia/ui/model.dart';

import 'support/app.dart';
import 'support/player.dart';
import 'support/staged_folders.dart';

class _Folders extends Staged with StagedFolders {}

void main() {
  late _Folders core;

  Finder says(Pattern text) => find.textContaining(text, findRichText: true);

  testWidgets('saving into a shared folder says so first', (tester) async {
    core = _Folders()..sharedPaths.add('/mnt/films');
    final store = await pumpApp(tester, core: core);
    core.show();
    await tester.pumpAndSettle();
    store.dispatch(
      SaveElsewhere(
        FileUse(
          chat: 'general',
          item: 'e1',
          part: 0,
          file: NamedFile(hash: 'b' * 64, size: 1, name: 'a.txt'),
          state: FileUseState.cannotSave,
        ),
      ),
    );
    await tester.pumpAndSettle();
    final path = find.bySemanticsIdentifier('save-elsewhere-path');
    final field = find.descendant(of: path, matching: find.byType(TextField));
    core.sent.clear();
    await tester.enterText(field, '/mnt/films');
    await tester.pumpAndSettle();
    await tester.tap(find.text('Save here'));
    await tester.pumpAndSettle();
    expect(core.asked('save_file'), isEmpty);
    expect(says('This folder is shared.'), findsOneWidget);
    await tester.tap(find.text('Save here'));
    await tester.pumpAndSettle();
    expect(core.asked('save_file'), hasLength(1));
  });

  for (final waits in [true, false]) {
    testWidgets('a disk that does not answer holds up no saving, '
        'the person waits: $waits', (tester) async {
      core = _Folders()..disk = Completer();
      final store = await pumpApp(tester, core: core);
      core.show();
      await tester.pumpAndSettle();
      store.dispatch(
        SaveElsewhere(
          FileUse(
            chat: 'general',
            item: 'e1',
            part: 0,
            file: NamedFile(hash: 'b' * 64, size: 1, name: 'a.txt'),
            state: FileUseState.cannotSave,
          ),
        ),
      );
      await tester.pumpAndSettle();
      final path = find.bySemanticsIdentifier('save-elsewhere-path');
      final field = find.descendant(of: path, matching: find.byType(TextField));
      core.sent.clear();
      await tester.enterText(field, '/mnt/gone');
      await tester.pumpAndSettle();
      await tester.tap(find.text('Save here'));
      await tester.pumpAndSettle();
      expect(core.asked('save_file'), isEmpty);
      expect(says('asking the disk'), findsOneWidget);
      if (!waits) {
        await tester.tap(find.text('Save here'));
        await tester.pumpAndSettle();
        expect(core.asked('save_file'), hasLength(1));
      }
      core.disk!.complete();
      await tester.pumpAndSettle();
      expect(core.asked('save_file'), hasLength(1));
    });
  }

  testWidgets('an answer that came for another path is asked for again', (
    tester,
  ) async {
    core = _Folders()
      ..disk = Completer()
      ..sharedPaths.add('/mnt/films');
    final store = await pumpApp(tester, core: core);
    core.show();
    await tester.pumpAndSettle();
    store.dispatch(
      SaveElsewhere(
        FileUse(
          chat: 'general',
          item: 'e1',
          part: 0,
          file: NamedFile(hash: 'b' * 64, size: 1, name: 'a.txt'),
          state: FileUseState.cannotSave,
        ),
      ),
    );
    await tester.pumpAndSettle();
    final path = find.bySemanticsIdentifier('save-elsewhere-path');
    final field = find.descendant(of: path, matching: find.byType(TextField));
    core.sent.clear();
    await tester.enterText(field, '/mnt/films');
    await tester.pumpAndSettle();
    await tester.tap(find.text('Save here'));
    await tester.pumpAndSettle();
    await tester.enterText(field, '/mnt/other');
    await tester.pumpAndSettle();
    core.disk!.complete();
    await tester.pumpAndSettle();
    await tester.enterText(field, '/mnt/films');
    await tester.pumpAndSettle();
    expect(says('asking the disk'), findsNothing);
    await tester.tap(find.text('Save here'));
    await tester.pumpAndSettle();
    expect(core.asked('save_file'), isEmpty);
    expect(says('This folder is shared.'), findsOneWidget);
  });
}
