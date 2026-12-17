// A real file, from the card through the local player to a hosted room.
import 'dart:convert';

import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:lalia/ui/app.dart';
import 'package:lalia/ui/model.dart';
import 'package:lalia/ui/store.dart';
import 'package:lalia/ui/watch.dart' show ActionPressed;

import 'support/app.dart';
import 'support/player.dart';
import 'support/room.dart' show focusedId, tabTo;

const FileKey film = (chat: '#general', sender: 'mira', id: 'f1');
const stamp = 'SECRET stamp';
final digest = 'aB39' * 16;
final media = 'blake3:${digest.toLowerCase()}';
const watch = 'file-watch:#general:mira:f1';
const length = 61501;

Map<String, Object?> card({bool here = true, String? blob}) => {
  ...fileJson(here: here),
  if (here) 'controls': ['open', 'export', 'verify'],
  'filename': 'Sunrise.webm',
  'blob': {'id': blob ?? digest, 'size': 10},
};

const post = {
  'rows': [
    {
      'chat': '#general',
      'id': 'mira:post',
      'author': 'mira',
      'text': 'Sunrise.webm',
      'file': {'sender': 'mira', 'id': 'f1'},
      'status': 'received',
      'peer': true,
      'device': false,
      'history': false,
      'attempt': 1,
      'reactions': <String, Object?>{},
    },
  ],
};

(Store, Staged, FakePlayer) start({int duration = length}) {
  final core = Staged();
  final device = FakePlayer(Pipeline(() => 1000, durationMs: duration));
  final store = Store(
    core,
    clientId: 't',
    clock: () => 1000,
    player: device,
    launch: (_) async => fail('The preview must never launch another app'),
  );
  addTearDown(store.dispose);
  core.show(files: [card()], extra: post);
  return (store, core, device);
}

void answer(Staged core, {String? withStamp = stamp}) => core.show(
  seq: core.asked('file').last.$2,
  path: secretPath,
  stamp: withStamp,
);

/// The file has been measured and confirmed; the host reply is due.
Future<(Store, Staged, FakePlayer)> hosting() async {
  final (store, core, device) = start();
  store.hostFile(film);
  answer(core);
  device.finish();
  await pumpEventQueue();
  store.confirmHost();
  return (store, core, device);
}

bool canConfirm(WidgetTester tester) => tester
    .widget<FilledButton>(
      find.descendant(
        of: byId('host-confirm'),
        matching: find.byType(FilledButton),
      ),
    )
    .enabled;

void main() {
  testWidgets('the card asks first; only confirmation sends the measured '
      'offer, and only alignment of that player sends ready', (tester) async {
    final (store, core, device) = start();
    await tester.pumpWidget(LaliaApp(store: store));
    await tester.pumpAndSettle();
    expect(core.asked('file'), isEmpty);
    await tester.tap(byId(watch));
    await tester.pump();
    expect(find.text('Opening the file…'), findsOneWidget);
    expect(canConfirm(tester), isFalse);
    // Only the modal barrier may take a click without taking focus.
    expect(clickedWithoutFocus(tester), ['Close']);
    final (open, seq) = core.asked('file').single;
    expect(open.args['action'], {
      'op': 'open',
      'chat': '#general',
      'sender': 'mira',
      'id': 'f1',
    });
    core.show(
      extra: {
        'file_pending': {
          'op': 'open',
          'chat': '#general',
          'sender': 'mira',
          'id': 'f1',
          'seq': seq,
          'phase': 'verifying',
        },
      },
    );
    store.confirmHost();
    expect(device.pipe.calls, isEmpty);
    answer(core);
    expect(device.pipe.calls.single.$2, {
      'player': 1,
      'revision': 1,
      'path': secretPath,
      'stamp': stamp,
    });
    store.confirmHost();
    device.finish(width: 480, height: 640);
    await tester.pumpAndSettle();
    expect(canConfirm(tester), isTrue);
    expect(find.text('Title Sunrise.webm'), findsOneWidget);
    expect(
      find.text('In ${store.state.chat('#general')!.name}'),
      findsOneWidget,
    );
    expect(find.text('Length 01:01.501'), findsOneWidget);
    // The digest names the media in the host command, not to the person.
    for (final text in [digest, digest.toLowerCase(), 'SECRET']) {
      expect(
        find.descendant(
          of: byId('dialog'),
          matching: find.textContaining(text, findRichText: true),
        ),
        findsNothing,
      );
    }
    final picture = tester.getSize(find.byType(Texture));
    expect(picture.width / picture.height, closeTo(0.75, 0.01));
    expect(device.pipe.calls.single.$1, 'open');
    expect(core.asked('watch'), isEmpty);
    expect(jsonEncode(store.state.toJson()), isNot(contains('SECRET')));
    await tester.tap(byId('host-confirm'));
    await tester.pump();
    expect(byId('dialog'), findsNothing);
    expect(byId('watch'), findsOneWidget);
    store.confirmHost();
    final (host, request) = core.asked('watch').single;
    expect(host.args, {
      'action': {
        'op': 'host',
        'chat': '#general',
        'media_id': media,
        'title': 'Sunrise.webm',
        'duration_ms': length,
      },
    });
    core.show(); // An unrelated push before the room arrives.
    expect(device.pipe.calls.single.$1, 'open');
    // The host is already the first member, syncing on the initial
    // target, while the other side has yet to answer the offer.
    final room = {
      ...roomJson(media: media, durationMs: length, token: '0:0:0'),
      'revision': 0,
      'title': 'Sunrise.webm',
      'host': 'me',
      'controller': 'me',
      'members': [
        {'id': 'me', 'me': true, 'host': true},
      ],
    };
    core.show(
      watch: {
        ...room,
        'pending': true,
        'controls': ['pause_for_me', 'ready', 'escape'],
      },
    );
    expect(store.watch.room!.status, 'syncing');
    expect(device.pipe.calls.map((c) => c.$1), ['open', 'target']);
    expect(core.asked('watch'), hasLength(1));
    core.show(seq: request, watch: room);
    expect(core.asked('file'), hasLength(1));
    expect(device.pipe.calls.map((c) => c.$1), ['open', 'target']);
    expect(core.asked('watch'), hasLength(1));
    device.say(device.pipe.align());
    await tester.pump();
    expect(core.asked('watch').last.$1.args['action'], {
      'op': 'ready',
      'target': '0:0:0',
    });
    expect(tester.widget<Texture>(find.byType(Texture)).textureId, 7);
    for (final (command, _) in core.sent) {
      expect(command.encode(), isNot(contains('SECRET')));
    }
  });

  testWidgets('one Cancel after a jump closes the preview and its player', (
    tester,
  ) async {
    final (store, core, device) = start();
    await tester.pumpWidget(LaliaApp(store: store));
    await tester.pumpAndSettle();
    store.dispatch(const JumpStart());
    expect(store.state.jump, isNotNull);
    await tester.pump();
    await tester.tap(byId(watch));
    answer(core);
    device.finish();
    await tester.pumpAndSettle();
    expect(device.pipe.count, 1);
    expect(find.byType(Texture), findsOneWidget);
    await tester.tap(byId('host-cancel'));
    await tester.pump();
    expect(store.state.dialog, isNull);
    expect(store.state.jump, isNull);
    expect(store.hostShown, isNull);
    expect(device.pipe.count, 0);
    expect(core.asked('watch'), isEmpty);
  });

  testWidgets('Tab reaches Cancel while opening; measuring the file '
      'does not move focus to Watch together', (tester) async {
    final (store, core, device) = start();
    await tester.pumpWidget(LaliaApp(store: store));
    await tester.pumpAndSettle();
    await tester.tap(byId(watch));
    await tester.pumpAndSettle();
    expect(typingIn(tester), isEmpty);
    expect(await tabTo(tester, 'host-cancel'), isNot(contains('host-confirm')));
    answer(core);
    device.finish();
    await tester.pumpAndSettle();
    expect(canConfirm(tester), isTrue);
    expect(focusedId(), 'host-cancel');
    await chord(tester, LogicalKeyboardKey.tab);
    expect(focusedId(), 'host-confirm');
    await chord(tester, LogicalKeyboardKey.tab, shift: true);
    await chord(tester, LogicalKeyboardKey.enter);
    expect(store.state.dialog, isNull);
    expect(store.hostShown, isNull);
    expect(device.pipe.calls.map((c) => c.$1), ['open', 'close']);
    expect(core.asked('watch'), isEmpty);
  });

  testWidgets('a busy card waits; cancel holds the card until the old reply '
      'and Escape closes an opening player', (tester) async {
    final (store, core, device) = start();
    store.dispatch(const FileAct(film, 'verify'));
    await tester.pumpWidget(LaliaApp(store: store));
    await tester.pumpAndSettle();
    final button = find.descendant(
      of: byId(watch),
      matching: find.byType(TextButton),
    );
    expect(tester.widget<TextButton>(button).enabled, isFalse);
    store.hostFile(film);
    expect(store.state.dialog, isNull);
    core.show(seq: core.asked('file').single.$2, extra: post);
    await tester.pump();
    await tester.tap(byId(watch));
    await tester.pump();
    await tester.tap(byId('host-cancel'));
    await tester.pump();
    expect(store.state.dialog, isNull);
    expect(store.hostShown, isNull);
    expect(tester.widget<TextButton>(button).enabled, isFalse);
    store.hostFile(film);
    store.dispatch(const FileAct(film, 'open'));
    expect(core.asked('file'), hasLength(2));
    answer(core);
    expect(device.pipe.calls, isEmpty);
    store.dispatch(const ShowFiles('#general'));
    await tester.pump();
    await tester.tap(byId('shared-watch:#general:mira:f1'));
    answer(core);
    await tester.pump();
    await chord(tester, LogicalKeyboardKey.escape);
    expect(store.state.dialog, isA<FilesDialog>());
    expect(byId('shared-watch:#general:mira:f1'), findsOneWidget);
    expect(device.pipe.calls.map((c) => c.$1), ['open', 'close']);
    expect(core.asked('watch'), isEmpty);
  });

  test('an invitation closes our preview before our host reply', () async {
    final (store, core, device) = await hosting();
    final request = core.asked('watch').single.$2;
    core.show(
      watch: {
        ...roomJson(
          status: 'preview',
          media: media,
          durationMs: length,
          token: null,
        ),
        'members': [
          {'id': 'mira', 'host': true},
        ],
        'controls': ['join', 'dismiss', 'escape'],
      },
    );
    expect(store.watch.outstanding.values, ['host']);
    expect(store.watch.room!.status, 'preview');
    expect(device.pipe.calls.map((c) => c.$1), ['open', 'close']);
    expect(store.playerShown, isNull);
    core.show(seq: request, error: 'room_active');
    expect(device.pipe.count, 0);
    expect(core.asked('file'), hasLength(1));
    expect(core.asked('watch'), hasLength(1));
  });

  test('waiting for Stop watching does not keep a refused host preview '
      'alive', () async {
    final (store, core, device) = await hosting();
    final request = core.asked('watch').single.$2;
    // A clock error offers escape but is not an answer to the host.
    core.show(
      watch: const {
        'error': 'clock',
        'session': 's1',
        'online': true,
        'pending': true,
        'controls': ['escape'],
      },
    );
    expect(device.pipe.calls.single.$1, 'open');
    store.watching(const ActionPressed('escape', nowMs: 1000));
    core.show(seq: request, error: 'disconnected', noRoom: true);
    expect(store.watch.outstanding.values, ['escape']);
    expect(store.watch.busy, isTrue);
    expect(device.pipe.calls.map((c) => c.$1), ['open', 'close']);
  });

  testWidgets('unsupported video, stale confirmation and a host refusal '
      'each say what happened', (tester) async {
    final (store, core, device) = start();
    await tester.pumpWidget(LaliaApp(store: store));
    store.hostFile(film);
    answer(core);
    device.refuse('unsupported');
    await tester.pumpAndSettle();
    expect(
      find.text('This device cannot play this kind of video.'),
      findsOneWidget,
    );
    expect(canConfirm(tester), isFalse);
    await tester.tap(byId('host-cancel'));
    store.hostFile(film);
    answer(core);
    device.finish();
    await tester.pumpAndSettle();
    expect(canConfirm(tester), isTrue);
    core.show(
      extra: const {
        'watch_chats': ['#dev'],
      },
    );
    store.confirmHost();
    core.show(); // Eligibility coming back cannot resurrect that question.
    await tester.pump();
    expect(find.textContaining('no longer available to host'), findsOneWidget);
    expect(canConfirm(tester), isFalse);
    expect(find.byType(Texture), findsNothing);
    expect(core.asked('watch'), isEmpty);
    await tester.tap(byId('host-cancel'));
    store.hostFile(film);
    answer(core);
    device.finish();
    await tester.pumpAndSettle();
    await tester.tap(byId('host-confirm'));
    core.show(seq: core.asked('watch').single.$2, error: 'room_active');
    await tester.pumpAndSettle();
    expect(
      find.textContaining('The other side still has a room.'),
      findsOneWidget,
    );
    expect(device.pipe.count, 0);
    expect(core.asked('watch'), hasLength(1));
  });

  test('no automatic fetch or open; no hosting from an invitation, a '
      'missing copy, a bad digest or during another disk job', () {
    final (store, core, device) = start();
    core.show(
      watch: roomJson(status: 'preview', media: media),
    );
    store.hostFile(film);
    core.show(noRoom: true, files: [card(here: false)]);
    store.hostFile(film);
    core.show(files: [card(blob: '/not-a-digest')]);
    store.hostFile(film);
    core.show(
      files: [card()],
      extra: const {
        'file_pending': {'op': 'export', 'chat': '#dev', 'id': 'f2'},
      },
    );
    store.hostFile(film);
    expect(store.state.dialog, isNull);
    expect(core.asked('file'), isEmpty);
    expect(core.asked('watch'), isEmpty);
    expect(device.pipe.calls, isEmpty);
  });

  test('a changed card, arriving preview or lost route invalidates even '
      'a successful locate before the device sees it', () {
    for (final change in [
      {
        'files': [card(blob: 'c' * 64)],
      },
      {
        'files': [card(here: false)],
      },
      {'watch': roomJson(status: 'preview', media: media)},
      {'watch_available': false},
    ]) {
      final (store, core, device) = start();
      store.hostFile(film);
      core.show(
        seq: core.asked('file').single.$2,
        path: secretPath,
        extra: change,
      );
      store.confirmHost();
      expect(device.pipe.calls, isEmpty);
      expect(core.asked('watch'), isEmpty);
    }
  });

  test('only the matching room takes the player over; even a millisecond '
      'of difference requires opening the file afresh', () async {
    for (final (change, here) in [
      ({'media_id': 'blake3:${'0' * 64}'}, false),
      ({'chat': '#dev'}, false),
      ({'duration_ms': length + 1}, true),
      ({'host': 'mira'}, true),
    ]) {
      final (_, core, device) = await hosting();
      core.show(
        seq: core.asked('watch').single.$2,
        watch: {
          ...roomJson(media: media, durationMs: length),
          'host': 'me',
          ...change,
        },
      );
      expect(device.pipe.calls.map((c) => c.$1), ['open', 'close']);
      expect(core.asked('file'), hasLength(here ? 2 : 1));
      if (here) {
        answer(core);
        device.finish();
        await pumpEventQueue();
        expect(device.pipe.calls.map((c) => c.$1), [
          'open',
          'close',
          'open',
          'target',
        ]);
      }
      expect(core.asked('watch'), hasLength(1));
    }
  });

  test('the core stopping releases a measured preview', () async {
    final (store, core, device) = start();
    store.hostFile(film);
    answer(core);
    device.finish();
    await pumpEventQueue();
    expect(store.hostShown!.canConfirm, isTrue);
    await core.close();
    store.confirmHost();
    expect(device.pipe.count, 0);
    expect(core.asked('watch'), isEmpty);
  });

  test('the core stopping while host is outstanding closes the player '
      'on either side of handoff', () async {
    for (final joined in [false, true]) {
      final (store, core, device) = await hosting();
      if (joined) {
        core.show(
          watch: {
            ...roomJson(media: media, durationMs: length),
            'host': 'me',
            'pending': true,
          },
        );
      }
      expect(store.watch.outstanding.values, ['host']);
      expect(device.pipe.count, 1);
      final late = device.pipe.align();
      expect(late != null, joined);
      await core.close();
      expect(store.state.coreStopped, isNotNull);
      expect(store.watch.outstanding, isEmpty);
      expect(device.pipe.count, 0);
      device.say(late);
      expect(device.pipe.calls.map((c) => c.$1), [
        'open',
        if (joined) 'target',
        'close',
      ]);
      expect(core.asked('watch'), hasLength(1));
      expect(core.asked('file'), hasLength(1));
    }
  });

  test('only a successful absolute path, usable stamp and measured length '
      'permit a host command', () async {
    for (final bad in [
      {'error': 'busy', 'file_error': 'file_busy'},
      {'file_path': 'film.webm'},
      {'file_stamp': null},
      {'file_stamp': ''},
      {'file_stamp': 5},
    ]) {
      final (store, core, device) = start();
      store.hostFile(film);
      core.show(
        seq: core.asked('file').single.$2,
        path: secretPath,
        extra: bad,
      );
      expect(store.hostShown!.failed, isTrue);
      if (bad.containsKey('error')) {
        expect(store.hostShown!.note, contains('Another file'));
      }
      store.confirmHost();
      expect(device.pipe.calls, isEmpty);
      expect(core.asked('watch'), isEmpty);
    }
    for (final duration in [0, 9007199254740992]) {
      final (store, core, device) = start(duration: duration);
      store.hostFile(film);
      answer(core, withStamp: null); // Older core.
      device.finish();
      await pumpEventQueue();
      expect(store.hostShown!.canConfirm, isFalse);
      store.confirmHost();
      expect(core.asked('watch'), isEmpty);
    }
  });

  test('a stamped mismatch gets one fresh resolution and cannot downgrade '
      'to unstamped playback', () async {
    for (final next in [null, 'SECRET new']) {
      final (store, core, device) = start();
      store.hostFile(film);
      answer(core);
      device.refuse('unreadable');
      await pumpEventQueue();
      expect(core.asked('file'), hasLength(2));
      answer(core, withStamp: next);
      if (next == null) {
        expect(device.pipe.calls, hasLength(1));
      } else {
        expect(device.pipe.calls.last.$2['stamp'], next);
        device.refuse('unreadable');
        await pumpEventQueue();
      }
      expect(core.asked('file'), hasLength(2));
      expect(store.hostShown!.failed, isTrue);
      store.confirmHost();
      expect(core.asked('watch'), isEmpty);
    }
  });
}
