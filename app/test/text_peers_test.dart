// Run an actual upgrade against a different full-protocol generation.
// Both executables speak the same local JSON Lines and lalia/text.
import 'dart:io';

import 'package:flutter_test/flutter_test.dart';
import 'package:lalia/core/process_core.dart';
import 'package:lalia/ui/model.dart';
import 'package:lalia/ui/store.dart';

import 'support/paired_profiles.dart';
import 'support/until.dart';

void main() {
  final current = Platform.environment['LALIA_PEER'];
  final newer = Platform.environment['LALIA_NEXT_PEER'];
  const safe = '#safe-mode';
  const normal = '#dev';
  test(
    'incompatible peers share only explicit safe text until upgrade',
    () async {
      final root = await Directory.systemTemp.createTemp('lalia-upgrade');
      addTearDown(() => root.delete(recursive: true));
      final (:dirs, :ids) = await pairedProfiles(current!, root);
      Future<(ProcessCore, Store)> open(int i, String program) async {
        final core = await ProcessCore.start(program, stateFile: dirs[i]);
        final store = Store(core, clientId: 'c$i');
        addTearDown(() async {
          await core.close();
          store.dispose();
        });
        await until(store, (s) => s.activeChat != null);
        return (core, store);
      }

      void submit(Store store, String chat, String text) {
        store.dispatch(SelectChat(chat));
        store.dispatch(DraftChanged(chat, text, text.length, text.length));
        store.dispatch(Submit(chat));
      }

      final (before, a) = await open(0, current);
      submit(a, normal, 'queued before contact');
      await until(a, (s) => s.rowsOf(normal).isNotEmpty);
      final (_, b) = await open(1, newer!);
      for (final store in [a, b]) {
        await until(store, (s) => s.online);
        expect(store.state.core.safeMode, 'text_only');
        expect(store.state.activeChat, normal);
        expect(store.state.hasSafeChannel, isTrue);
      }
      expect(a.state.core.updateNeeded, 'local');
      expect(b.state.core.updateNeeded, 'remote');
      submit(b, normal, 'keep this draft');
      expect(b.state.conv(normal).draft, 'keep this draft');
      submit(a, safe, 'which version?');
      await until(b, (s) => s.rowsOf(safe).isNotEmpty);
      expect(b.state.activeChat, normal);
      expect(b.state.rowsOf(safe).single.author, ids[0]);
      expect(b.state.rowsOf(normal), isEmpty);
      submit(b, safe, 'upgrade now');
      await until(a, (s) => s.rowsOf(safe).length == 2);
      await until(b, (s) => s.rowsOf(safe).last.status == 'sent');
      expect(a.state.rowsOf(safe).last.text, 'upgrade now');
      expect(a.state.rowsOf(normal).single.status, 'queued');
      expect(await before.close(), 0);
      await until(b, (s) => !s.online);
      expect(b.state.core.safeMode, isNull);

      final (_, upgraded) = await open(0, newer);
      await until(b, (s) => s.rowsOf(normal).isNotEmpty);
      await until(upgraded, (s) => s.rowsOf(normal).single.status == 'sent');
      for (final store in [b, upgraded]) {
        expect(store.state.core.safeMode, isNull);
        expect(store.state.core.updateNeeded, isNull);
        expect(store.state.rowsOf(normal).single.text, 'queued before contact');
        expect(store.state.rowsOf(safe).map((row) => row.text), [
          'which version?',
          'upgrade now',
        ]);
      }
      expect(b.state.conv(normal).draft, 'keep this draft');
      b.dispatch(const SelectChat(normal));
      b.dispatch(const Submit(normal));
      await until(upgraded, (s) => s.rowsOf(normal).length == 2);
      expect(upgraded.state.rowsOf(normal).last.text, 'keep this draft');
    },
    skip: current == null || newer == null
        ? 'Requires LALIA_PEER and an incompatible LALIA_NEXT_PEER'
        : null,
  );
}
