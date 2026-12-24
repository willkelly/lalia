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
import 'package:lalia/core/sign_in.dart';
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
/// Returns what the reason of the failed start has to say.
Future<String> _damage(TestCase tc, String profile) async {
  final identity = File('$profile/identity.cbor');
  final store = File('$profile/lalia.sqlite3');
  switch (tc.draw(
    sampled(const ['gone', 'cut', 'byte', 'store', 'lost', 'empty']),
  )) {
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
    case 'lost':
      await store.delete();
      return 'missing or empty';
    case 'empty':
      await store.writeAsBytes(const []);
      return 'missing or empty';
  }
  return 'Could not start Lalia';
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
      var reason = '';
      switch (found) {
        case _Found.nothing:
          break;
        case _Found.prepared:
          await _prepare(tmp.path, profile);
        case _Found.profile || _Found.damaged || _Found.inUse:
          final core = await foundCore(profile, memberName: 'alice');
          open.add(core);
          if (found != _Found.inUse) await core.close();
          if (found == _Found.damaged) reason = await _damage(tc, profile);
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
            final said = switch (core) {
              // The way back is the sign-in.
              LostCore(:final reason) => reason,
              FailedCore(:final reason) => reason,
              _ => null,
            };
            expect(said, contains(reason));
            expect(core is LostCore, reason == 'missing or empty');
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

  property('the last choice says which profile opens, or the start stops', (
    tc,
  ) async {
    final tmp = await Directory.systemTemp.createTemp('lalia_current_');
    try {
      final environment = {'XDG_DATA_HOME': tmp.path};
      final all = await Directory('${tmp.path}/lalia-profiles').create();
      const names = ['default', 'ab12', 'ab12-2'];
      for (final name in names) {
        if (tc.draw(booleans())) await Directory('${all.path}/$name').create();
      }
      final choices = <(int, String)>[];
      for (var n = tc.draw(integers(min: 0, max: 3)); n > 0; n--) {
        final choice = (
          tc.draw(sampled(const [1, 2, 9, 10])),
          tc.draw(sampled(names)),
        );
        choices.add(choice);
        await File('${all.path}/current-${choice.$1}-${choice.$2}').create();
      }
      final damaged = tc.draw(
        sampled(const [
          null, null, 'current', 'current-', 'current-0-ab12', //
          'current--ab12', 'current-1', 'current-1-AB12', 'current.new',
          'current-1-ab12 (1)', 'current-1234567890-ab12',
        ]),
      );
      if (damaged != null) await File('${all.path}/$damaged').create();
      // The highest number counts, and of two the later name.
      final last = choices.fold<(int, String)?>(
        null,
        (a, b) =>
            a == null || b.$1 > a.$1 || b.$1 == a.$1 && b.$2.compareTo(a.$2) > 0
            ? b
            : a,
      );
      final wrong = damaged ?? 'current-${last?.$1}-${last?.$2}';
      final before = await _tree(tmp);
      if (damaged == null && last == null) {
        expect(startProfile(environment), '${all.path}/default');
      } else if (damaged == null &&
          Directory('${all.path}/${last!.$2}').existsSync()) {
        expect(startProfile(environment), '${all.path}/${last.$2}');
      } else {
        final core = await openCore(environment: environment);
        expect(
          core,
          isA<FailedCore>().having(
            (c) => c.reason,
            'reason',
            contains('${all.path}/$wrong names'),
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

  testWidgets('a lost database leads to the sign-in', (t) async {
    await t.pumpWidget(firstScreen(LostCore('/home/a/default')));
    expect(find.textContaining('backup-'), findsOneWidget);
    expect(find.textContaining('/home/a/default'), findsOneWidget);
    expect(find.text('Sign in with Discord'), findsOneWidget);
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
