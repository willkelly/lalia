// Three real profiles, with no direct link between Alice and Carol.
import 'dart:io';

import 'package:flutter_test/flutter_test.dart';
import 'package:lalia/core/links.dart';
import 'package:lalia/core/process_core.dart';
import 'package:lalia/ui/model.dart';
import 'package:lalia/ui/notes_sync.dart';
import 'package:lalia/ui/store.dart';

import 'support/network_profiles.dart';
import 'support/until.dart';

final _key = noteLink('#general', 'notes');

Future<(Store, Future<void> Function())> _open(NetworkProfile profile) async {
  final core = await ProcessCore.start(
    profile.executable,
    stateFile: profile.dir,
  );
  final store = Store(core, clientId: 'notes');
  var closed = false;
  Future<void> stop() async {
    if (closed) return;
    closed = true;
    try {
      await store.close();
    } finally {
      expect(await core.close(), 0);
    }
  }

  addTearDown(stop);
  await until(store, (s) => s.baseline);
  expect(store.draftError, isNull);
  expect(
    store.state.docAt(_key)?.editable,
    isTrue,
    reason: 'New network invitations must grant General notes',
  );
  expect(store.state.doc('#safe-mode', 'notes'), isNull);
  store.dispatch(const OpenNote('#general', 'notes'));
  expect(store.state.activeChat, _key);
  return (store, stop);
}

Future<String> _append(Store store, String suffix) async {
  final text = store.state.notes[_key]!.text + suffix;
  store.dispatch(NoteInput(_key, Typed(text, text.length, text.length)));
  final token = store.state.notes[_key]!.sent!.token;
  expect(await store.flushDrafts(), isTrue, reason: store.draftError);
  await until(store, (s) => s.notes[_key]!.sent == null);
  final note = store.state.notes[_key]!;
  expect(note.atRisk, isFalse, reason: note.label);
  expect(note.facts!.lastEdit, token);
  expect(note.text, text);
  return token;
}

void main() {
  final peer = Platform.environment['LALIA_PEER'];
  test(
    'General notes merge through a relay and remember only local edit tokens',
    () async {
      final root = await Directory.systemTemp.createTemp(
        'lalia-network-notes-',
      );
      addTearDown(() => root.delete(recursive: true));
      final (:alice, :bob, :carol) = await networkProfiles(root, peer!);
      final (a, stopAlice) = await _open(alice);
      final (c, _) = await _open(carol);
      final initial = a.state.notes[_key]!.text;
      expect(c.state.notes[_key]!.text, initial);
      // Neither author can see the other's change until Bob starts.
      final aliceToken = await _append(a, 'A');
      final carolToken = await _append(c, 'C');
      for (final store in [a, c]) {
        expect(
          store.state.notes[_key]!.label,
          'Saved on this device · Waiting to sync',
        );
      }
      await stopAlice();
      final (again, _) = await _open(alice);
      expect(again.state.docAt(_key)!.lastEdit, aliceToken);
      expect(again.state.docAt(_key)!.pending, isTrue);
      final (b, _) = await _open(bob);
      final stores = [again, b, c];
      for (final store in stores) {
        await until(store, (s) {
          final doc = s.docAt(_key)!;
          return doc.text.length >= initial.length + 2 && !doc.pending;
        });
      }
      final merged = b.state.notes[_key]!.text;
      expect(merged, anyOf('${initial}AC', '${initial}CA'));
      expect(b.state.docAt(_key)!.lastEdit, isNull);
      for (final store in [again, c]) {
        expect(store.state.notes[_key]!.text, merged);
        expect(store.state.docAt(_key)!.shared, greaterThan(0));
      }
      final bobToken = await _append(b, 'B');
      for (final (store, token) in [
        (again, aliceToken),
        (b, bobToken),
        (c, carolToken),
      ]) {
        await until(
          store,
          (s) => s.notes[_key]!.text == '${merged}B' && !s.docAt(_key)!.pending,
        );
        final note = store.state.notes[_key]!;
        expect(note.facts!.lastEdit, token);
        expect(note.facts!.retained, 0);
        expect(note.facts!.selections, isEmpty);
        expect(note.atRisk, isFalse);
        expect(store.state.lastError, isNull);
        expect(store.draftError, isNull);
      }
    },
    skip: peer == null ? 'LALIA_PEER is not set' : null,
  );
}
