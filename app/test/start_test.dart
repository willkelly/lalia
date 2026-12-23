// What a start of the app does with the folder that it finds.
import 'dart:async';
import 'dart:io';
import 'dart:typed_data';

import 'package:flutter/widgets.dart' show EditableText, SizedBox;
import 'package:flutter_test/flutter_test.dart';
import 'package:hegeltest_flutter/hegeltest_flutter.dart';
import 'package:lalia/core/core.dart';
import 'package:lalia/core/frb/api.dart';
import 'package:lalia/core/frb_core.dart';
import 'package:lalia/core/open_io.dart';
import 'package:lalia/core/protocol.dart';
import 'package:lalia/core/sign_in_io.dart';
import 'package:lalia/main.dart' show LaliaStart, firstScreen;

import 'support/hegel.dart';
import 'support/profiles.dart';

enum _Found { nothing, prepared, profile, damaged, inUse }

/// A profile whose device is in the network, or not.
class _Profile implements Core {
  _Profile({required bool removed})
    : _view = Snapshot(
        rev: 1,
        online: true,
        chats: const [generalChannel],
        rows: const [],
        networkReadOnly: removed ? notInNetwork : null,
      );

  final Snapshot _view;
  bool closed = false;

  @override
  Stream<Snapshot> get snapshots => Stream.value(_view);

  @override
  void send(Command command, int seq) {}

  @override
  Future<void> close() async => closed = true;
}

/// Every path under [root] with its kind, mode, last change and content.
Future<Map<String, String>> _tree(Directory root) async {
  final tree = <String, String>{};
  await for (final entry in root.list(recursive: true, followLinks: false)) {
    final stat = await entry.stat();
    final content = entry is File ? await entry.readAsBytes() : null;
    tree[entry.path] =
        '${stat.type} ${stat.modeString()} '
        '${stat.modified.microsecondsSinceEpoch} $content';
  }
  return tree;
}

/// What earlier versions left in the folder `lalia`.
Future<void> _oldData(TestCase tc, String data) async {
  for (final name in const [
    'default/network.json',
    'default/identity',
    'default/identity.cbor',
    'default/lalia.sqlite3',
    'default/network.draining',
    'discord-history/general.json',
  ]) {
    if (!tc.draw(booleans())) continue;
    final file = await File('$data/lalia/$name').create(recursive: true);
    await file.writeAsBytes(tc.draw(bytes(maxSize: 40)));
  }
}

/// Spoils one file so that it cannot pass for what it was.
Future<void> _damage(TestCase tc, String profile) async {
  final identity = File('$profile/identity.cbor');
  final store = File('$profile/lalia.sqlite3');
  switch (tc.draw(sampled(const ['gone', 'cut', 'byte', 'store']))) {
    case 'gone':
      await identity.delete();
    case 'cut':
      final bytes = await identity.readAsBytes();
      final kept = tc.draw(integers(min: 0, max: bytes.length - 1));
      await identity.writeAsBytes(bytes.sublist(0, kept));
    case 'byte':
      final bytes = Uint8List.fromList(await identity.readAsBytes());
      final at = tc.draw(integers(min: 0, max: bytes.length - 1));
      bytes[at] ^= 1 << tc.draw(integers(min: 0, max: 7));
      await identity.writeAsBytes(bytes);
    case 'store':
      final bytes = Uint8List.fromList(await store.readAsBytes());
      bytes.fillRange(0, 16, 0x2a);
      await store.writeAsBytes(bytes);
  }
}

Future<void> _prepare(String root, String profile) async {
  final founder = await foundCore('$root/founder', memberName: 'bob');
  try {
    await prepareJoin(
      dataDir: profile,
      memberName: 'alice',
      join: await exportJoin(sessionId: founder.opened.sessionId),
    );
  } finally {
    await founder.close();
  }
}

void main() {
  property('a start opens its own profile and leaves the old folder alone', (
    tc,
  ) async {
    final tmp = await Directory.systemTemp.createTemp('lalia_start_');
    final open = <Core>[];
    try {
      final home = '${tmp.path}/home';
      final (data, environment) = switch (tc.draw(
        sampled(const ['home', 'relative', 'xdg']),
      )) {
        'xdg' => (
          '${tmp.path}/My Data',
          {'HOME': home, 'XDG_DATA_HOME': '${tmp.path}/My Data'},
        ),
        'relative' => (
          '$home/.local/share',
          {'HOME': home, 'XDG_DATA_HOME': 'data'},
        ),
        _ => ('$home/.local/share', {'HOME': home}),
      };
      environment['LALIA_V2_LOCAL_ONLY'] = '1';
      final profile = '$data/lalia-profiles/default';
      final old = await Directory('$data/lalia').create(recursive: true);
      await _oldData(tc, data);
      final before = await _tree(old);

      final found = tc.draw(sampled(_Found.values));
      switch (found) {
        case _Found.nothing:
          break;
        case _Found.prepared:
          await _prepare(tmp.path, profile);
        case _Found.profile || _Found.damaged || _Found.inUse:
          final core = await foundCore(profile, memberName: 'alice');
          open.add(core);
          if (found != _Found.inUse) await core.close();
          if (found == _Found.damaged) await _damage(tc, profile);
      }
      final folder = Directory(profile);
      final spoiled = found == _Found.damaged ? await _tree(folder) : null;

      // A second start must find what the first one found.
      for (var start = 0; start < 2; start++) {
        final waiting = Completer<void>();
        final opening = openCore(
          environment: environment,
          onDraining: waiting.complete,
        );
        if (found == _Found.inUse) {
          // A start that fails instead of waiting must not hang here.
          await Future.any([waiting.future, opening]);
          expect(waiting.isCompleted, isTrue);
          await open.last.close();
        }
        final core = await opening;
        expect(waiting.isCompleted, found == _Found.inUse);
        if (core != null) open.add(core);
        switch (found) {
          case _Found.nothing:
            expect(core, isNull);
            final files = await folder.list().toList();
            expect(files.single.path, '$profile/lalia.sqlite3.writer');
          case _Found.prepared:
            expect(core, isNull);
          case _Found.profile || _Found.inUse:
            expect(core, isA<FrbCore>());
            final frames = <Snapshot>[];
            final heard = core!.snapshots.listen(frames.add);
            final view = await core.snapshots.first;
            expect(view.chats.map((c) => c.id), contains('#general'));
            // In use: the next start waits for this one.
            if (found == _Found.profile) await core.close();
            await heard.cancel();
            // Never said at an ordinary start, not even for a moment.
            expect(frames, isNotEmpty);
            expect(frames.map((f) => f.networkReadOnly), everyElement(isNull));
          case _Found.damaged:
            expect(core, isA<FailedCore>());
            final after = await _tree(folder);
            for (final MapEntry(:key, :value) in spoiled!.entries) {
              expect(after[key], value, reason: key);
            }
        }
      }
      expect(await _tree(old), before);
    } finally {
      for (final core in open) {
        await core.close();
      }
      await tmp.delete(recursive: true);
    }
  }, testCases: 40);

  test('a start without any folder says what is missing', () async {
    expect(
      await openCore(environment: const {'XDG_DATA_HOME': 'data'}),
      isA<FailedCore>().having((c) => c.reason, 'reason', contains('HOME')),
    );
  });

  property('the saved name says which profile opens, or the start stops', (
    tc,
  ) async {
    final tmp = await Directory.systemTemp.createTemp('lalia_current_');
    try {
      final environment = {'XDG_DATA_HOME': tmp.path};
      final all = await Directory('${tmp.path}/lalia-profiles').create();
      final current = '${all.path}/current';
      for (final name in ['default', 'ab12', 'ab12-2']) {
        if (tc.draw(booleans())) await Directory('${all.path}/$name').create();
      }
      final name = tc.draw(sampled(const ['default', 'ab12', 'ab12-2']));
      final there = Directory('${all.path}/$name').existsSync();
      final kind = tc.draw(
        sampled(const ['none', 'name', 'other', 'folder', 'link']),
      );
      switch (kind) {
        case 'name':
          await File(current).writeAsString('$name\n');
        case 'other':
          final other = tc.draw(
            sampled([
              '', name, '$name\n\n', '../$name\n', '/etc\n', ' $name\n', //
              '$name\n$name\n', 'NAME\n', '\u0000\n', '${'a' * 81}\n',
            ]),
          );
          await File(current).writeAsString(other);
        case 'folder':
          await Directory(current).create();
        case 'link':
          await File('${tmp.path}/elsewhere').writeAsString('$name\n');
          await Link(current).create('${tmp.path}/elsewhere');
      }
      final before = await _tree(tmp);
      if (kind == 'none') {
        expect(startProfile(environment), '${all.path}/default');
      } else if (kind == 'name' && there) {
        expect(startProfile(environment), '${all.path}/$name');
      } else {
        final core = await openCore(environment: environment);
        expect(
          core,
          isA<FailedCore>().having(
            (c) => c.reason,
            'reason',
            contains(current),
          ),
        );
      }
      expect(await _tree(tmp), before);
      // A folder chosen for one start does not need it.
      environment['LALIA_V2_PROFILE'] = '${tmp.path}/mine';
      expect(startProfile(environment), '${tmp.path}/mine');
    } finally {
      await tmp.delete(recursive: true);
    }
  });

  testWidgets('without a network the window offers to sign in', (t) async {
    await t.pumpWidget(firstScreen(null));
    expect(find.text('Sign in with Discord'), findsOneWidget);
    expect(find.byType(EditableText), findsOneWidget);
    expect(find.text('Back to your chats'), findsNothing);
  });

  testWidgets('a removed device can sign in again or go back', (t) async {
    final first = _Profile(removed: true);
    final next = _Profile(removed: false);
    await t.pumpWidget(
      LaliaStart(
        first,
        port: () {
          expect(
            first.closed,
            isTrue,
            reason: 'signing in may need its folder',
          );
          return SignInIo(environment: const {});
        },
        open: () async => next,
      ),
    );
    await t.pumpAndSettle();
    expect(find.text(notInNetwork), findsOneWidget);
    await t.tap(find.text('Sign in again'));
    await t.pumpAndSettle();
    expect(find.text('Sign in with Discord'), findsOneWidget);
    await t.tap(find.text('Back to your chats'));
    await t.pumpAndSettle();
    expect(find.text('Sign in with Discord'), findsNothing);
    // In the network there is nothing to say.
    expect(find.text('Sign in again'), findsNothing);
    expect(next.closed, isFalse);
    await t.pumpWidget(const SizedBox());
  });

  testWidgets('a failed start shows its reason', (t) async {
    await t.pumpWidget(firstScreen(FailedCore('Could not start Lalia: why')));
    await t.pump();
    expect(find.textContaining('Could not start Lalia: why'), findsWidgets);
  });
}
