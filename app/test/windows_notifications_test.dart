import 'dart:async';
import 'dart:convert';
import 'dart:ui' show AppExitResponse;

import 'package:flutter/material.dart' hide Row;
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:hegeltest_flutter/hegeltest_flutter.dart' show integers;
import 'package:lalia/core/core.dart';
import 'package:lalia/core/protocol.dart';
import 'package:lalia/ui/model.dart';

import 'support/app.dart';
import 'support/hegel.dart';
import 'support/player.dart';

const _channel = MethodChannel('lalia/notify');
final _windows = TargetPlatformVariant.only(TargetPlatform.windows);
final _opaque = matches(RegExp(r'^[A-Za-z0-9_-]{16}$'));
typedef _Args = Map<Object?, Object?>;

Map<String, Object> _status(String state, {bool moved = false}) => {
  'state': state,
  'installed': const {'ready', 'disabled', 'policy'}.contains(state),
  'moved': moved,
};

_Args _click(_Args show) => {
  'session': show['session'],
  'token': show['token'],
};

/// Record submissions separately from what survives in history. A missing
/// update cannot create a banner, even if Dart never heard of the dismissal.
class _Desktop {
  _Desktop(this.tester) {
    connect(true);
    addTearDown(() {
      tester.binding.defaultBinaryMessenger.setMockMethodCallHandler(
        _channel,
        null,
      );
      expect(errors, isEmpty);
    });
  }
  final WidgetTester tester;
  final errors = <Object>[];
  final calls = <(String, _Args)>[];
  final visible = <(Object?, Object?), _Args>{};
  final tokens = <Object?>{};
  String state = 'ready';
  bool moved = false;
  Completer<_Args>? holdStatus;
  Completer<bool>? holdShow;
  bool failShow = false;

  // An unhandled call to the test engine may never get a reply. Model the
  // actual missing-plugin response (a null binary envelope) explicitly.
  void connect(bool on) => tester.binding.defaultBinaryMessenger
      .setMockMethodCallHandler(_channel, (call) async {
        if (!on) throw MissingPluginException();
        try {
          return await _receive(call);
        } on PlatformException {
          rethrow;
        } on Object catch (error) {
          // The messenger turns even assertion failures into channel errors.
          errors.add(error);
          rethrow;
        }
      });

  List<_Args> sent(String method) => [
    for (final (name, args) in calls)
      if (name == method) args,
  ];
  List<_Args> get shows => sent('show');

  Future<Object?> _receive(MethodCall call) async {
    final Object? args = call.arguments;
    if (args is! _Args) fail('Expected a map for ${call.method}');
    final session = args['session'], token = args['token'];
    // A completion during a pump can synchronously start another call.
    expectSync(session, _opaque);
    calls.add((call.method, args));
    final key = (session, token);
    switch (call.method) {
      case 'status' || 'enable' || 'repair' || 'remove':
        expectSync(args.keys, ['session']);
        final hold = holdStatus;
        holdStatus = null;
        if (hold != null) return hold.future;
        return _status(state, moved: moved);
      case 'show':
        expectSync(
          args.keys,
          unorderedEquals([
            'session',
            'chat',
            'token',
            'title',
            'body',
            'fresh',
            'ring',
          ]),
        );
        expectSync(token, _opaque);
        if (args['fresh'] == true) {
          expectSync(tokens.add(token), isTrue);
        } else {
          expectSync(args['ring'], false);
          if (!visible.containsKey(key)) return false;
        }
        final hold = holdShow;
        holdShow = null;
        if (hold != null && !await hold.future) return false;
        if (failShow) throw PlatformException(code: 'delivery');
        visible[key] = args;
        return true;
      case 'close':
        expectSync(args, _click(args));
        visible.remove(key);
        return null;
      case 'detach':
        expectSync(args.keys, ['session']);
        return null;
      default:
        fail('Unexpected Windows notification method ${call.method}');
    }
  }

  Future<Object?> event(String method, Object? args) async {
    if (args is _Args && args.length == 2) {
      visible.remove((args['session'], args['token']));
    }
    final reply = await tester.binding.defaultBinaryMessenger
        .handlePlatformMessage(
          _channel.name,
          _channel.codec.encodeMethodCall(MethodCall(method, args)),
          null,
        );
    return reply == null ? null : _channel.codec.decodeEnvelope(reply);
  }
}

Map<String, Object> _message(
  int number, {
  String chat = '#dev',
  String text = 'hello',
  String? item,
  int count = 1,
}) => {
  'chat': chat,
  'number': number,
  'item': item ?? 'item $number',
  'text': text,
  'author': 'Mira',
  'count': count,
};

class _Core extends Staged {
  int revision = 0;
  void frame(
    int rings,
    List<Map<String, Object>> messages, {
    bool network = false,
    bool listed = true,
    bool alerts = true,
    List<Row> rows = const [],
  }) {
    final chats = ['#general', '#music', if (listed) '#dev'];
    out.add(
      Snapshot(
        rev: ++revision,
        online: true,
        networkId: network ? 'a' * 64 : null,
        localEndpoint: 'b' * 64,
        chats: [
          for (final id in chats)
            Chat(
              id: id,
              name: id == '#dev' ? 'Dev\n\u202eRoom' : id.substring(1),
              kind: 'channel',
              encrypted: true,
              unread: rows.where((row) => row.chat == id).length,
              alert: AlertLevel.mentions,
            ),
        ],
        rows: rows,
        extensions: {
          'channel_alert': 'mentions',
          'chat_flags': true,
          if (alerts) 'alerts': {'rings': rings, 'chats': messages},
          if (network) ...{
            'native_channels': true,
            'chat_windows': true,
            'timeline_bounds': {
              for (final id in chats) id: {'arrival': rings, 'limit': 200},
            },
          },
        },
      ),
    );
  }
}

class _Saving extends _Core implements DraftStore {
  final preferences = Completer<List<int>?>();
  final saved = Completer<bool>();
  final saving = Completer<void>();

  @override
  Future<List<int>?> loadSettings() => preferences.future;
  @override
  Future<void> saveSettings(
    List<int> settings, {
    required bool keepOld,
  }) async {}
  @override
  Future<List<SavedDraft>> loadDrafts() async => [];
  @override
  Future<void> saveDrafts(String chat, List<SavedDraft> drafts) async {}
  @override
  Future<bool> settled([Future<void> Function()? last]) {
    saving.complete();
    return saved.future;
  }
}

Future<void> _press(WidgetTester tester, String text) async {
  final button = find.text(text);
  await tester.ensureVisible(button);
  await tester.tap(button);
  await tester.pumpAndSettle();
}

void _resume(WidgetTester tester) {
  tester.binding.handleAppLifecycleStateChanged(AppLifecycleState.inactive);
  tester.binding.handleAppLifecycleStateChanged(AppLifecycleState.resumed);
}

void main() {
  testWidgets(
    'Windows calls and visible history agree after each drawn change',
    (tester) async {
      final desk = _Desktop(tester);
      final core = _Core();
      await pumpApp(tester, core: core);
      await checkProperty((tc) async {
        core.frame(0, []);
        desk.state = 'ready';
        _resume(tester);
        await tester.pump();
        var number = 0, rings = 0;
        var text = '', item = '';
        var announced = false, live = false, visible = false, ready = true;
        for (var i = 0; i < 16; i++) {
          final before = desk.calls.length;
          final expected = <String>[];
          var fresh = false, ring = false;
          void retire() {
            if (live) expected.add('close');
            live = visible = false;
          }

          switch (tc.draw(integers(min: 0, max: 8))) {
            case 0 || 1 || 2:
              number++;
              announced = true;
              text = 'post $number';
              item = '$number';
              ring = tc.draw(integers(min: 0, max: 1)) == 1;
              if (ring) rings++;
              if (ready) {
                retire();
                fresh = live = visible = true;
                expected.add('show');
              }
            case 3:
              text = '$text edited';
              if (live) {
                expected.add('show');
                live = visible;
              }
            case 4:
              announced = false;
              retire();
            case 5:
              ready = !ready;
              desk.state = ready ? 'ready' : 'policy';
              expected.add('status');
              _resume(tester);
              if (!ready) retire();
            case 6:
              if (live) {
                await desk.event('dismissed', _click(desk.shows.last));
                live = visible = false;
              }
            case 7:
              desk.visible.clear();
              visible = false;
            case 8:
              item = 'previous $i';
              retire();
          }
          core.frame(rings, [
            if (announced) _message(number, text: text, item: item),
          ]);
          await tester.pump();
          expect(desk.calls.skip(before).map((c) => c.$1), expected);
          if (expected.contains('show')) {
            final show = desk.shows.last;
            expect(show['fresh'], fresh);
            expect(show['ring'], ring);
            expect(show['body'], text);
          }
          expect(desk.visible.values.map((s) => s['body']), [
            if (visible) text,
          ]);
        }
      }, testCases: 20);
    },
    variant: _windows,
  );

  testWidgets(
    'the initial check consumes arrivals and a null frame withdraws history',
    (tester) async {
      final desk = _Desktop(tester);
      final check = desk.holdStatus = Completer<_Args>();
      final core = _Core();
      await pumpApp(tester, core: core);
      core.frame(0, []);
      core.frame(1, [_message(1)]);
      check.complete(_status('ready'));
      await tester.pump();
      core.frame(1, [_message(1, text: 'after the check')]);
      await tester.pump();
      expect(desk.shows, isEmpty);
      core.frame(1, [_message(2)]);
      await tester.pump();
      final shown = desk.shows.single;
      expect(shown['ring'], false);
      core.frame(1, [], alerts: false);
      await tester.pump();
      expect(desk.sent('close').single, _click(shown));
      expect(desk.visible, isEmpty);
      expect(await desk.event('opened', _click(shown)), false);
    },
    variant: _windows,
  );

  testWidgets(
    'only fresh calls create, edits cannot retarget or revive a notice',
    (tester) async {
      final desk = _Desktop(tester);
      final core = _Core();
      final store = await pumpApp(tester, core: core);
      core.frame(0, []);
      core.frame(1, [_message(1, text: 'A <&> ||secret||')]);
      await tester.pump();
      final first = desk.shows.single;
      expect(first['title'], contains('Dev Room'));
      expect(first['body'], 'A <&> (spoiler)');
      expect(first['ring'], true);
      core.frame(1, [_message(1, text: 'edited')]);
      await tester.pump();
      expect(desk.visible.values.single['body'], 'edited');
      expect(desk.shows.last['fresh'], false);
      expect(_click(desk.shows.last), _click(first));

      desk.visible.clear();
      core.frame(1, [_message(1, text: 'missed')]);
      await tester.pump();
      core.frame(1, [_message(1, text: 'another edit')]);
      await tester.pump();
      expect(desk.shows, hasLength(3));
      expect(desk.visible, isEmpty);
      expect(await desk.event('opened', _click(first)), false);

      core.frame(2, [_message(2)]);
      await tester.pump();
      final second = desk.visible.values.single;
      expect(second['fresh'], true);
      expect(second['token'], isNot(first['token']));
      core.frame(2, [_message(2, item: 'item 1')]);
      await tester.pump();
      expect(desk.sent('close').single, _click(second));
      expect(await desk.event('opened', _click(second)), false);
      expect(desk.visible, isEmpty);

      core.frame(3, [_message(3)]);
      await tester.pump();
      store.dispatch(SetMessageAlerts(store.state.channelScope, text: false));
      await tester.pump();
      expect(desk.shows.last['fresh'], false);
      expect(desk.visible.values.single['body'], 'New message');
      core.frame(3, []);
      core.frame(4, [_message(4, text: 'private')]);
      await tester.pump();
      expect(desk.visible.values.single['body'], 'New message');
      core.frame(5, [_message(5, text: 'private', count: 2)]);
      await tester.pump();
      expect(desk.visible.values.single['body'], '2 new messages');
      expect(desk.calls.toString(), isNot(contains('private')));
      expect(desk.calls.toString(), isNot(contains('secret')));
    },
    variant: _windows,
  );

  testWidgets(
    'Settings checks, explicit setup and stale denials never replay arrivals',
    (tester) async {
      final desk = _Desktop(tester)..state = 'absent';
      final core = _Core();
      final store = await pumpApp(tester, core: core);
      core.frame(0, []);
      store.dispatch(const OpenSettings());
      await tester.pumpAndSettle();
      expect(desk.calls.map((c) => c.$1), ['status', 'status']);
      expect(find.textContaining('Start menu'), findsOneWidget);
      final enabling = desk.holdStatus = Completer<_Args>();
      final enable = find.text('Enable notifications');
      await tester.ensureVisible(enable);
      await tester.tap(enable);
      await tester.tap(enable);
      await tester.pump();
      expect(desk.sent('enable'), hasLength(1));
      expect(find.text('Checking notifications…'), findsOneWidget);
      enabling.complete(_status('disabled'));
      await tester.pumpAndSettle();
      expect(find.textContaining('Notifications are off.'), findsOneWidget);
      expect(find.textContaining('Notifications & actions'), findsOneWidget);
      expect(find.textContaining('No sound:'), findsNothing);
      await _press(tester, 'Message sound');
      expect(store.state.channelPrefs.messageSound, false);
      core.frame(1, [_message(1)]);
      final old = desk.holdStatus = Completer<_Args>();
      await _press(tester, 'Check again');
      desk.state = 'ready';
      _resume(tester);
      await tester.pumpAndSettle();
      old.complete(_status('disabled'));
      await tester.pump();
      expect(find.textContaining('Notifications are off.'), findsNothing);
      core.frame(1, [_message(1, text: 'edited after permission')]);
      await tester.pump();
      expect(desk.shows, isEmpty);
      core.frame(2, [_message(2)]);
      await tester.pump();
      expect(desk.shows.single['ring'], false);
      expect(desk.shows.single['fresh'], true);
      desk.state = 'absent';
      await _press(tester, 'Remove notification setup');
      expect(desk.visible, isEmpty);
      expect(desk.sent('remove'), hasLength(1));
      desk.state = 'damaged';
      await _press(tester, 'Check again');
      expect(
        find.text('Remove the Start menu entry “Lalia” and try again.'),
        findsOneWidget,
      );
      expect(find.text('Use this copy'), findsNothing);
      expect(find.text('Remove notification setup'), findsNothing);
      expect(desk.shows, hasLength(1));
    },
    variant: _windows,
  );

  testWidgets(
    'a shortcut to another copy permits delivery, retargeting and removal',
    (tester) async {
      final desk = _Desktop(tester)..moved = true;
      final core = _Core();
      final store = await pumpApp(tester, core: core);
      core.frame(0, []);
      store.dispatch(const OpenSettings());
      await tester.pumpAndSettle();
      final moved = find.text('The Start menu opens another copy of Lalia.');
      expect(moved, findsOneWidget);
      expect(find.text('Remove notification setup'), findsOneWidget);
      expect(desk.sent('repair'), isEmpty);
      core.frame(1, [_message(1)]);
      await tester.pump();
      expect(desk.visible.values.single['body'], 'hello');
      desk.moved = false;
      await _press(tester, 'Use this copy');
      expect(desk.sent('repair'), hasLength(1));
      expect(moved, findsNothing);
      expect(find.text('Use this copy'), findsNothing);
      expect(desk.shows, hasLength(1));
      desk.moved = true;
      desk.state = 'disabled';
      await _press(tester, 'Check again');
      expect(moved, findsOneWidget);
      expect(find.textContaining('Notifications are off.'), findsOneWidget);
      expect(find.text('Use this copy'), findsOneWidget);
      expect(desk.visible, isEmpty);
      desk.moved = false;
      desk.state = 'absent';
      await _press(tester, 'Remove notification setup');
      expect(desk.sent('remove'), hasLength(1));
      expect(moved, findsNothing);
      expect(find.text('Enable notifications'), findsOneWidget);
    },
    variant: _windows,
  );

  testWidgets(
    'permission loss retires all IDs, including across a missing runner',
    (tester) async {
      final desk = _Desktop(tester);
      final core = _Core();
      final store = await pumpApp(tester, core: core);
      core.frame(0, []);
      store.dispatch(const OpenSettings());
      await tester.pumpAndSettle();
      var n = 0;
      for (final (state, reason) in [
        ('policy', 'Your administrator has turned off notifications.'),
        ('disabled', 'Notifications are off.'),
        ('missing', 'Notifications unavailable.'),
      ]) {
        core.frame(++n, [_message(n)]);
        await tester.pump();
        final first = desk.visible.values.single;
        final count = desk.shows.length;
        desk.state = state;
        if (state == 'missing') desk.connect(false);
        await _press(tester, 'Check again');
        expect(find.textContaining(reason), findsOneWidget);
        if (state != 'missing') expect(desk.visible, isEmpty);
        expect(find.textContaining('No sound:'), findsNothing);
        core.frame(++n, [_message(n)]);
        desk.connect(true);
        desk.state = 'ready';
        await _press(tester, 'Check again');
        expect(desk.sent('close').last, _click(first));
        expect(desk.visible, isEmpty);
        expect(await desk.event('opened', _click(first)), false);
        core.frame(n, [_message(n)]);
        core.frame(n, [_message(n, text: 'edit')]);
        await tester.pump();
        expect(desk.shows, hasLength(count));
        core.frame(n, [_message(++n)]);
        await tester.pump();
        expect(desk.shows.last['ring'], false);
        expect(desk.shows, hasLength(count + 1));
        core.frame(n, []);
        await tester.pump();
      }
    },
    variant: _windows,
  );

  testWidgets(
    'only a live failure refreshes status; failed updates remove old text',
    (tester) async {
      final desk = _Desktop(tester);
      final core = _Core();
      await pumpApp(tester, core: core);
      core.frame(0, []);
      core.frame(1, [_message(1)]);
      await tester.pump();
      final old = _click(desk.shows.single);
      core.frame(2, [_message(2)]);
      await tester.pump();
      final current = _click(desk.shows.last);
      await desk.event('failed', old);
      await desk.event('failed', {...current, 'session': 'other-session-id'});
      expect(desk.sent('status'), hasLength(1));
      await desk.event('failed', current);
      await desk.event('failed', current);
      await tester.pump();
      expect(desk.sent('status'), hasLength(2));
      expect(await desk.event('opened', current), false);
      core.frame(2, [_message(2, text: 'edited')]);
      await tester.pump();
      expect(desk.shows, hasLength(2));
      core.frame(3, [_message(3)]);
      await tester.pump();
      desk.failShow = true;
      core.frame(3, [_message(3, text: 'new text')]);
      await tester.pump();
      expect(desk.visible, isEmpty);
      expect(desk.sent('status'), hasLength(3));
      expect(desk.shows, hasLength(4));
      expect(desk.shows.last['fresh'], false);
    },
    variant: _windows,
  );

  testWidgets(
    'a held submission blocks only its chat and absorbs pending edits',
    (tester) async {
      final desk = _Desktop(tester);
      final core = _Core();
      await pumpApp(tester, core: core);
      core.frame(0, []);
      final held = desk.holdShow = Completer<bool>();
      core.frame(1, [_message(1)]);
      final other = _message(2, chat: '#music');
      core.frame(2, [_message(1, text: 'obsolete'), other]);
      core.frame(3, [_message(3), other]);
      core.frame(3, [_message(3, text: 'latest'), other]);
      await tester.pump();
      expect(desk.shows.map((s) => s['chat']), ['#dev', '#music']);
      expect(desk.visible.values.single['chat'], '#music');
      final old = _click(desk.shows.first);
      expect(await desk.event('opened', old), false);
      held.complete(true);
      await tester.pump();
      expect(desk.shows, hasLength(3));
      final last = desk.shows.last;
      expect(last['fresh'], true);
      expect(last['ring'], true);
      expect(last['body'], 'latest');
      expect(desk.sent('close').last, old);
      expect(desk.visible.values, unorderedEquals([desk.shows[1], last]));
      await desk.event('dismissed', old);
      await desk.event('dismissed', _click(last));
      core.frame(3, [_message(3, text: 'after dismissal'), other]);
      await tester.pump();
      expect(desk.shows, hasLength(3));
      expect(desk.visible.values.single['chat'], '#music');
    },
    variant: _windows,
  );

  testWidgets(
    'a new shell owns its clicks even when an old show and check finish late',
    (tester) async {
      final desk = _Desktop(tester);
      final first = _Core();
      await pumpApp(tester, core: first, key: 1);
      first.frame(0, []);
      final check = desk.holdStatus = Completer<_Args>();
      _resume(tester);
      final held = desk.holdShow = Completer<bool>();
      first.frame(1, [_message(1)]);
      await tester.pump();
      final old = _click(desk.shows.single);
      first.frame(1, []);
      await tester.pump();
      expect(desk.sent('close').single, old);
      final second = _Core();
      final store = await pumpApp(tester, core: second, key: 2);
      expect(desk.calls.last.$1, 'status');
      expect(desk.sent('detach').single['session'], old['session']);
      second.frame(0, []);
      second.frame(1, [_message(1)]);
      await tester.pump();
      final live = _click(desk.shows.last);
      expect(live['session'], isNot(old['session']));
      expect(live['token'], isNot(old['token']));
      held.complete(true);
      check.complete(_status('policy'));
      await tester.pump();
      expect(desk.sent('close').last, old);
      expect(desk.visible.values.single, desk.shows.last);
      await desk.event('dismissed', old);
      expect(await desk.event('opened', old), false);
      expect(store.state.activeChat, isNot('#dev'));
      expect(await desk.event('opened', live), true);
      expect(store.state.activeChat, '#dev');
    },
    variant: _windows,
  );

  testWidgets('an unanswered show cannot hold the window open', (tester) async {
    final desk = _Desktop(tester);
    final core = _Core();
    await pumpApp(tester, core: core, disposeAtEnd: false);
    core.frame(0, []);
    desk.holdShow = Completer<bool>();
    core.frame(1, [_message(1)]);
    await tester.pump();
    final click = _click(desk.shows.single);
    final exit = tester.binding.handleRequestAppExit();
    await tester.pump();
    expect(await exit, AppExitResponse.exit);
    expect(desk.sent('close').single, click);
    expect(desk.sent('detach').single['session'], click['session']);
    expect(await desk.event('opened', click), false);
  }, variant: _windows);

  testWidgets(
    'unknown local choices and a failed save consume arrivals without replay',
    (tester) async {
      final desk = _Desktop(tester);
      final core = _Saving();
      await pumpApp(tester, core: core);
      core.frame(0, []);
      core.frame(1, [_message(1, text: 'private')]);
      await tester.pump();
      expect(desk.shows, isEmpty);
      core.preferences.complete(utf8.encode('{"messageText":false}'));
      await tester.pump();
      core.frame(1, [_message(1, text: 'changed')]);
      await tester.pump();
      expect(desk.shows, isEmpty);
      core.frame(2, [_message(2)]);
      await tester.pump();
      final first = desk.shows.single;
      expect(first['body'], 'New message');
      final exit = tester.binding.handleRequestAppExit();
      await core.saving.future;
      expect(desk.visible, isEmpty);
      expect(await desk.event('opened', _click(first)), false);
      core.frame(3, [_message(3)]);
      core.saved.complete(false);
      await tester.pump();
      expect(await exit, AppExitResponse.cancel);
      core.frame(3, [_message(3, text: 'after refusal')]);
      await tester.pump();
      expect(desk.shows, hasLength(1));
      core.frame(4, [_message(4)]);
      await tester.pump();
      expect(desk.shows, hasLength(2));
      expect(desk.shows.last['session'], isNot(first['session']));
      expect(desk.shows.last['body'], 'New message');
      expect(desk.shows.last['ring'], true);
    },
    variant: _windows,
  );

  testWidgets(
    'only a current click uncovers chat; reading waits for focus and paint',
    (tester) async {
      final desk = _Desktop(tester);
      final core = _Core();
      final store = await pumpApp(tester, core: core);
      void focus(bool on) => tester.binding.handleAppLifecycleStateChanged(
        on ? AppLifecycleState.resumed : AppLifecycleState.inactive,
      );
      addTearDown(() => focus(true));
      _resume(tester);
      core.frame(0, [], network: true);
      store.dispatch(const SelectChat('#general'));
      store.dispatch(const SelectChat('#music', beside: true));
      store.dispatch(const FocusItem('#music'));
      await tester.pumpAndSettle();
      await tester.enterText(composer('#music'), 'keep my draft');
      Object? looking() => core.asked('looking').last.$1.args['chats'];
      focus(false);
      expect(looking(), isEmpty);
      focus(true);
      expect(looking(), unorderedEquals(['#general', '#music']));
      store.dispatch(const OpenSettings());
      expect(looking(), isEmpty);
      store.dispatch(const Escape());
      store.dispatch(const DrawerChanged(true));
      expect(looking(), isEmpty);
      store.dispatch(const DrawerChanged(false));
      focus(false);
      const row = Row(
        chat: '#dev',
        id: 'item 1',
        place: 'position',
        author: 'Mira',
        text: 'hello',
        status: 'received',
      );
      core.frame(1, [_message(1)], network: true, rows: [row]);
      await tester.pumpAndSettle();
      final click = _click(desk.shows.single);
      final nav = tester.state<NavigatorState>(find.byType(Navigator).first);
      unawaited(
        nav.push(MaterialPageRoute<void>(builder: (_) => const Text('cover'))),
      );
      await tester.pumpAndSettle();
      for (final bad in [
        '#dev',
        {'token': click['token']},
        {...click, 'session': 'other-session-id'},
        {...click, 'token': 'unrelated-token!'},
        {...click, 'chat': '#dev'},
      ]) {
        expect(await desk.event('opened', bad), false);
      }
      await tester.pumpAndSettle();
      expect(find.text('cover'), findsOneWidget);
      expect(store.state.activeChat, '#music');
      expect(await desk.event('opened', click), true);
      expect(await desk.event('opened', click), false);
      await tester.pumpAndSettle();
      expect(find.text('cover'), findsNothing);
      expect(store.state.activeChat, '#dev');
      expect(store.state.conv('#music').draft, 'keep my draft');
      expect(core.asked('displayed'), isEmpty);
      focus(true);
      expect(core.asked('displayed'), isEmpty);
      await tester.pumpAndSettle();
      expect(core.asked('displayed').single.$1.args, {
        'chat': '#dev',
        'at': 'position',
        'arrival': 1,
      });
      store.dispatch(const SelectChat('#general'));
      core.frame(2, [_message(2)], network: true);
      await tester.pump();
      final missing = _click(desk.shows.last);
      core.frame(2, [_message(2)], network: true, listed: false);
      await tester.pump();
      expect(desk.visible, isEmpty);
      expect(await desk.event('opened', missing), false);
      expect(store.state.activeChat, '#general');
    },
    variant: _windows,
  );
}
