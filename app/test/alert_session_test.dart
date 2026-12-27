// The only desktop here is a method-channel recorder. Feed whole frames
// from an in-memory core, independently of what the recorder still shows.
import 'dart:async';
import 'dart:convert';

import 'package:flutter/material.dart' hide Row;
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:hegeltest_flutter/hegeltest_flutter.dart' show integers;
import 'package:lalia/core/core.dart';
import 'package:lalia/core/protocol.dart';
import 'package:lalia/ui/app.dart';
import 'package:lalia/ui/channel_choices.dart';
import 'package:lalia/ui/model.dart';

import 'support/app.dart';
import 'support/hegel.dart';
import 'support/player.dart';

const _channel = MethodChannel('lalia/notify');
const _ready = {
  'state': 'ready',
  'banners': true,
  'history': true,
  'sound': true,
};
const _off = {'state': 'off'};
const _undecided = {'state': 'undecided'};
typedef _Data = Map<Object?, Object?>;

_Data _id(_Data show) => {'session': show['session'], 'token': show['token']};

class _Desktop {
  _Desktop(this.tester) {
    final messenger = tester.binding.defaultBinaryMessenger;
    messenger.setMockMethodCallHandler(_channel, _handle);
    addTearDown(() => messenger.setMockMethodCallHandler(_channel, null));
  }

  final WidgetTester tester;
  final calls = <String>[];
  final shows = <_Data>[];
  final closes = <_Data>[];
  final visible = <Object?, _Data>{};
  Object? status = _ready;
  final prompt = Completer<Object?>();
  Completer<bool>? hold;
  bool accept = true;
  bool missing = false;

  Future<Object?> _handle(MethodCall call) async {
    calls.add(call.method);
    if (missing) throw MissingPluginException();
    final data = call.arguments;
    if (data is! _Data) fail('Expected a session on ${call.method}');
    switch (call.method) {
      case 'status':
        return status;
      case 'enable':
        return prompt.future;
      case 'show':
        shows.add(data);
        final pending = hold;
        hold = null;
        if (pending != null) return pending.future;
        if (accept) visible[data['token']] = data;
        return accept;
      case 'close':
        closes.add(data);
        visible.remove(data['token']);
        return true;
      case 'detach':
        return true;
      default:
        fail('Unexpected ${call.method}');
    }
  }

  Future<Object?> open(Object args) async {
    final reply = await tester.binding.defaultBinaryMessenger
        .handlePlatformMessage(
          _channel.name,
          _channel.codec.encodeMethodCall(MethodCall('opened', args)),
          null,
        );
    return _channel.codec.decodeEnvelope(reply!);
  }

  Future<void> resume() async {
    tester.binding.handleAppLifecycleStateChanged(AppLifecycleState.inactive);
    tester.binding.handleAppLifecycleStateChanged(AppLifecycleState.resumed);
    await tester.pumpAndSettle();
  }
}

Map<String, Object?> _alert(
  int number, {
  String chat = '#dev',
  String? item,
  int count = 1,
  String text = 'A <&> ||secret||',
}) => {
  'chat': chat,
  'number': number,
  'count': count,
  'item': item ?? 'item-$number',
  'author': 'Mira\n\u202eWriter',
  'text': text,
};

void _frame(Staged core, int rings, List<Map<String, Object?>> chats) =>
    core.show(
      extra: {
        'alerts': {'rings': rings, 'chats': chats},
      },
    );

class _Saving extends Staged implements DraftStore {
  final choices = Completer<List<int>?>();
  final saved = Completer<bool>();
  List<int>? written;
  @override
  Future<List<int>?> loadSettings() async => written ?? await choices.future;
  @override
  Future<void> saveSettings(List<int> settings, {required bool keepOld}) async {
    written = settings;
  }

  @override
  Future<List<SavedDraft>> loadDrafts() async => [];
  @override
  Future<void> saveDrafts(String chat, List<SavedDraft> drafts) async {}
  @override
  Future<bool> settled([Future<void> Function()? last]) => saved.future;
}

void main() {
  final mac = TargetPlatformVariant.only(TargetPlatform.macOS);
  const offer = 'Get desktop alerts for new messages.';
  const enable = 'Enable notifications';
  const dismiss = 'Don’t ask again';

  testWidgets('a fresh call before the first status can offer, never replay', (
    tester,
  ) async {
    final first = Completer<Object?>();
    final desk = _Desktop(tester)..status = first.future;
    final core = Staged();
    await pumpApp(tester, core: core);
    _frame(core, 0, []);
    _frame(core, 1, [_alert(1)]);
    _frame(core, 1, [_alert(1, text: 'edited')]);
    await tester.pump();
    expect(find.text(offer), findsNothing);
    expect(desk.calls, ['status']);
    first.complete(_undecided);
    await tester.pumpAndSettle();
    expect(find.text(offer), findsOneWidget);
    expect(desk.calls, ['status']);
    await tester.tap(find.text(enable));
    desk.prompt.complete(_ready);
    await tester.pumpAndSettle();
    _frame(core, 1, [_alert(1, text: 'again')]);
    expect(find.text(offer), findsNothing);
    expect(desk.shows, isEmpty);
    _frame(core, 2, [_alert(2)]);
    expect(desk.shows.single['ring'], true);
  }, variant: mac);

  testWidgets('a newer answer can discard the startup offer', (tester) async {
    final first = Completer<Object?>();
    final desk = _Desktop(tester)..status = first.future;
    final core = Staged();
    await pumpApp(tester, core: core);
    _frame(core, 0, []);
    _frame(core, 1, [_alert(1)]);
    desk.status = _ready;
    await desk.resume();
    first.complete(_undecided);
    await tester.pumpAndSettle();
    expect(find.text(offer), findsNothing);
    expect(desk.shows, isEmpty);
    desk.status = _undecided;
    await desk.resume();
    expect(find.text(offer), findsNothing);
    _frame(core, 2, [_alert(2)]);
    await tester.pump();
    expect(find.text(offer), findsOneWidget);
  }, variant: mac);

  testWidgets('only a fresh eligible call offers notifications', (
    tester,
  ) async {
    final desk = _Desktop(tester)..status = _off;
    final core = Staged();
    final store = await pumpApp(tester, core: core);
    _frame(core, 1, [_alert(1)]);
    await tester.pump();
    expect(find.text(offer), findsNothing);
    desk.status = _undecided;
    await desk.resume();
    _frame(core, 1, [_alert(1, text: 'edited'), _alert(2, chat: '#absent')]);
    await tester.pump();
    expect(find.text(offer), findsNothing);
    _frame(core, 1, [_alert(3)]);
    _frame(core, 1, [_alert(3)]);
    await tester.pump();
    expect(find.text(offer), findsOneWidget);
    expect(find.text(dismiss), findsOneWidget);
    expect(find.textContaining('secret'), findsNothing);
    expect(desk.calls, ['status', 'status']);
    store.dispatch(const OpenSettings());
    await tester.pumpAndSettle();
    expect(find.text(offer), findsNothing);
    expect(find.text(enable), findsOneWidget);
    store.dispatch(const Escape());
    await tester.pumpAndSettle();
    expect(find.text(offer), findsOneWidget);
    await tester.tap(find.text(enable));
    await tester.tap(find.text(enable));
    await tester.pump();
    expect(desk.calls.where((m) => m == 'enable'), hasLength(1));
    expect(find.text(offer), findsNothing);
    _frame(core, 2, [_alert(4)]);
    desk.prompt.complete(_ready);
    await tester.pumpAndSettle();
    _frame(core, 2, [_alert(4, text: 'another edit')]);
    expect(desk.shows, isEmpty);
    _frame(core, 3, [_alert(5)]);
    expect(desk.shows.single['ring'], true);
  }, variant: mac);

  testWidgets('dismissal survives a check, a save and reopening this profile', (
    tester,
  ) async {
    final desk = _Desktop(tester)..status = _undecided;
    final core = _Saving();
    final store = await pumpApp(tester, core: core);
    _frame(core, 1, [_alert(1)]);
    core.choices.complete(utf8.encode('{"messageText":false,"future":[9]}'));
    await tester.pumpAndSettle();
    expect(find.text(offer), findsNothing);
    _frame(core, 2, [_alert(2)]);
    await tester.pump();
    expect(find.text(offer), findsOneWidget);
    final earlier = Completer<Object?>();
    desk.status = earlier.future;
    await desk.resume();
    final button = find.widgetWithText(TextButton, enable);
    expect(tester.widget<TextButton>(button).onPressed, isNull);
    await tester.tap(find.text(dismiss));
    store.dispatch(SetMessageAlerts(store.state.channelScope, sound: false));
    earlier.complete(_undecided);
    await tester.pumpAndSettle();
    await store.flushChannelPreferences();
    expect(find.text(offer), findsNothing);
    final saved = readChoices(utf8.decode(core.written!));
    expect(saved.choices.hideNotificationOffer, true);
    expect(saved.choices.messageText, false);
    expect(saved.choices.messageSound, false);
    expect(saved.fields['future'], [9]);

    desk.status = _undecided;
    final again = _Saving()..choices.complete(core.written);
    final reopened = await pumpApp(tester, core: again);
    _frame(again, 0, []);
    await tester.pumpAndSettle();
    _frame(again, 1, [_alert(1)]);
    await tester.pump();
    expect(find.text(offer), findsNothing);
    reopened.dispatch(const OpenSettings());
    await tester.pumpAndSettle();
    expect(find.text(enable), findsOneWidget);
    await tester.ensureVisible(find.text(enable));
    await tester.tap(find.text(enable));
    desk.prompt.complete(_ready);
    await tester.pumpAndSettle();
    expect(desk.shows, isEmpty);
    _frame(again, 2, [_alert(2)]);
    expect(desk.shows.single['body'], 'New message');
    expect(desk.shows.single['ring'], false);
  }, variant: mac);

  testWidgets('a retired offer cannot enable or dismiss for another profile', (
    tester,
  ) async {
    final desk = _Desktop(tester)..status = _undecided;
    final old = Staged();
    await pumpApp(tester, core: old);
    _frame(old, 1, [_alert(1)]);
    await tester.pump();
    VoidCallback action(String text) => tester
        .widget<TextButton>(find.widgetWithText(TextButton, text))
        .onPressed!;
    final oldEnable = action(enable), oldDismiss = action(dismiss);
    final late = Completer<Object?>();
    desk.status = late.future;
    await desk.resume();
    desk.status = _undecided;
    final core = Staged();
    await pumpApp(tester, core: core);
    _frame(core, 0, []);
    await tester.pump();
    expect(find.text(offer), findsNothing);
    _frame(core, 1, [_alert(1)]);
    oldDismiss();
    oldEnable();
    late.complete(_ready);
    await tester.pumpAndSettle();
    expect(find.text(offer), findsOneWidget);
    expect(desk.calls, isNot(contains('enable')));
    expect(desk.shows, isEmpty);
    desk.status = _off;
    await desk.resume();
    expect(find.text(offer), findsNothing);
    desk.status = _undecided;
    await desk.resume();
    expect(find.text(offer), findsNothing);
  }, variant: mac);

  test('old choices omit the offer and future representations survive', () {
    final old = readChoices('{"messageSound":false}');
    expect(old.choices.hideNotificationOffer, false);
    final unchanged = writeChoices(old.fields, old.choices);
    expect(unchanged, isNot(contains('hideNotificationOffer')));
    final future = readChoices('{"hideNotificationOffer":{"mode":"later"}}');
    final next = future.choices.copyWith(hideNotificationOffer: true);
    final kept = readChoices(writeChoices(future.fields, next));
    expect(kept.fields['hideNotificationOffer'], {'mode': 'later'});
  });

  testWidgets('one sound, opaque targets and withdrawal on every edit', (
    tester,
  ) async {
    final desk = _Desktop(tester);
    final core = Staged();
    final store = await pumpApp(tester, core: core);
    _frame(core, 4, []);
    final pair = [_alert(5), _alert(6, chat: '#music')];
    _frame(core, 7, pair);
    _frame(core, 7, pair);
    await tester.pump();
    expect(desk.shows.map((s) => s['ring']), [false, true]);
    expect(desk.visible, hasLength(2));
    final a = desk.shows.first;
    expect(a['body'], 'A <&> (spoiler)');
    expect(a['title'], isNot(contains(RegExp('[\n\u202e]'))));
    expect(
      a.keys,
      unorderedEquals([
        'session',
        'token',
        'chat',
        'title',
        'body',
        'fresh',
        'ring',
      ]),
    );
    for (final key in ['session', 'token']) {
      expect(a[key], matches(RegExp(r'^[a-zA-Z0-9_-]{16}$')));
    }
    // A different target with exactly the same words is also a withdrawal.
    _frame(core, 7, [_alert(5, item: 'earlier'), pair.last]);
    expect(desk.closes.single, _id(a));
    expect(desk.visible, hasLength(1));
    expect(await desk.open(_id(a)), false);
    desk.visible.clear(); // Dismiss without telling the app.
    _frame(core, 7, [_alert(6, chat: '#music', text: 'edit')]);
    expect(desk.visible, isEmpty);
    expect(desk.shows, hasLength(2));
    final scope = store.state.channelScope;
    store.dispatch(SetMessageAlerts(scope, sound: false, text: false));
    _frame(core, 8, [_alert(7, chat: '#music')]);
    store.dispatch(SetMessageAlerts(scope, sound: true));
    expect(desk.shows.last['body'], 'New message');
    expect(desk.shows.last['ring'], false);
    _frame(core, 9, [_alert(8, chat: '#music', count: 2)]);
    expect(desk.shows, hasLength(4));
    expect(desk.shows.last['body'], '2 new messages');
    expect(desk.shows.last['ring'], true);
    expect(desk.shows.map((s) => s['token']).toSet(), hasLength(4));
    core.show(); // No alerts frame at all.
    expect(desk.visible, isEmpty);
  }, variant: mac);

  testWidgets('only Enable asks; denial and late replies never replay', (
    tester,
  ) async {
    final desk = _Desktop(tester)..status = {'state': 'undecided'};
    final core = Staged();
    final store = await pumpApp(tester, core: core);
    _frame(core, 0, []);
    store.dispatch(const OpenSettings());
    await tester.pumpAndSettle();
    expect(desk.calls, ['status', 'status']);
    final enable = find.text('Enable notifications');
    await tester.ensureVisible(enable);
    await tester.tap(enable);
    await tester.tap(enable);
    await tester.pump();
    expect(desk.calls.where((m) => m == 'enable'), hasLength(1));
    expect(find.text('Checking notifications…'), findsOneWidget);
    desk.prompt.complete(_off);
    await tester.pumpAndSettle();
    expect(find.textContaining('Notifications are off.'), findsOneWidget);
    expect(find.textContaining('No sound:'), findsNothing);
    final sound = find.text('Message sound');
    await tester.ensureVisible(sound);
    await tester.tap(sound);
    await tester.pumpAndSettle();
    expect(store.state.channelPrefs.messageSound, false);
    _frame(core, 1, [_alert(1)]);
    final old = Completer<Object?>();
    desk.status = old.future;
    final check = find.text('Check again');
    await tester.ensureVisible(check);
    await tester.tap(check);
    desk.status = _ready;
    await desk.resume();
    old.complete(_off);
    await tester.pumpAndSettle();
    expect(find.textContaining('Notifications are off.'), findsNothing);
    _frame(core, 1, [_alert(1, text: 'edit')]);
    expect(desk.shows, isEmpty);
    _frame(core, 2, [_alert(2)]);
    expect(desk.shows.single['ring'], false);
    expect(store.state.channelPrefs.messageSound, false);
  }, variant: mac);

  testWidgets('loss, restore, quiet delivery and failed submission', (
    tester,
  ) async {
    final desk = _Desktop(tester);
    final core = Staged();
    final store = await pumpApp(tester, core: core);
    _frame(core, 0, []);
    _frame(core, 1, [_alert(1)]);
    expect(desk.visible, hasLength(1));
    desk.missing = true;
    store.dispatch(const OpenSettings());
    await tester.pumpAndSettle();
    expect(find.text('Notifications unavailable.'), findsOneWidget);
    // Without a handler, forget the target but keep its ID for cleanup.
    expect(desk.visible, hasLength(1));
    expect(await desk.open(_id(desk.shows.single)), false);
    _frame(core, 2, [_alert(2)]);
    desk.missing = false;
    desk.status = {..._ready, 'sound': false};
    await desk.resume();
    expect(desk.visible, isEmpty);
    _frame(core, 2, [_alert(2)]);
    expect(desk.shows, hasLength(1));
    expect(find.textContaining('sounds are off'), findsOneWidget);
    _frame(core, 3, [_alert(3)]);
    expect(desk.shows.last['ring'], false);
    expect(store.state.channelPrefs.messageSound, true);
    desk.accept = false;
    desk.status = _off;
    _frame(core, 4, [_alert(4)]);
    await tester.pumpAndSettle();
    expect(desk.calls.last, 'status');
    expect(find.textContaining('Notifications are off.'), findsOneWidget);
    expect(desk.visible, isEmpty);
    expect(await desk.open(_id(desk.shows.last)), false);
  }, variant: mac);

  testWidgets('dismissal and edits never create or transfer a sound', (
    tester,
  ) async {
    final desk = _Desktop(tester);
    final core = Staged();
    final store = await pumpApp(tester, core: core);
    var rings = 0;
    await checkProperty((tc) {
      _frame(core, rings, []);
      var visible = true, allowed = store.state.channelPrefs.messageSound;
      var text = 'first', item = 'last';
      var number = ++rings;
      _frame(core, rings, [_alert(number, item: item, text: text)]);
      expect(desk.visible, hasLength(1));
      for (var i = tc.draw(integers(min: 1, max: 24)); i > 0; i--) {
        final before = desk.shows.length;
        var fresh = false;
        switch (tc.draw(integers(min: 0, max: 5))) {
          case 0 || 1:
            number = ++rings;
            fresh = true;
            visible = true;
          case 2:
            desk.visible.clear();
            visible = false;
          case 3:
            text += ' edit';
            visible = false;
          case 4:
            item += ' earlier';
            visible = false;
          case 5:
            allowed = !allowed;
            store.dispatch(
              SetMessageAlerts(store.state.channelScope, sound: allowed),
            );
        }
        _frame(core, rings, [_alert(number, item: item, text: text)]);
        if (fresh) {
          expect(desk.shows, hasLength(before + 1));
          expect(desk.shows.last['ring'], allowed);
        } else {
          expect(desk.shows, hasLength(before));
        }
        expect(desk.visible, hasLength(visible ? 1 : 0));
      }
    }, testCases: 10);
  }, variant: mac);

  testWidgets('an old shell cannot uncover a route or take a new click', (
    tester,
  ) async {
    final desk = _Desktop(tester);
    final old = Staged();
    await pumpApp(tester, core: old);
    _frame(old, 1, [_alert(1)]);
    expect(desk.shows.single['ring'], false);
    final stale = _id(desk.shows.single);
    final core = Staged();
    final store = await pumpApp(tester, core: core);
    _frame(core, 1, [_alert(1)]);
    final live = _id(desk.shows.last);
    expect(stale['session'], isNot(live['session']));
    expect(desk.closes, [stale]);
    store.dispatch(const SelectChat('#general'));
    store.dispatch(const DraftChanged('#general', 'draft', 5, 5));
    tester.binding.handleAppLifecycleStateChanged(AppLifecycleState.inactive);
    addTearDown(
      () => tester.binding.handleAppLifecycleStateChanged(
        AppLifecycleState.resumed,
      ),
    );
    final routes = tester.state<NavigatorState>(find.byType(Navigator).first);
    unawaited(
      routes.push(MaterialPageRoute<void>(builder: (_) => const Text('cover'))),
    );
    await tester.pumpAndSettle();
    for (final invalid in [
      '#dev',
      stale,
      {...live, 'session': stale['session']},
      {...live, 'chat': '#dev'},
    ]) {
      expect(await desk.open(invalid), false);
      expect(find.text('cover'), findsOneWidget);
      expect(store.state.activeChat, '#general');
    }
    expect(await desk.open(live), true);
    expect(await desk.open(live), false);
    await tester.pumpAndSettle();
    expect(find.text('cover'), findsNothing);
    expect(store.state.activeChat, '#dev');
    expect(store.state.conv('#general').draft, 'draft');
    expect(core.asked('displayed'), isEmpty);
  }, variant: mac);

  testWidgets('only a painted row after actual focus reports a read', (
    tester,
  ) async {
    final desk = _Desktop(tester);
    final core = Staged();
    final store = await pumpApp(tester, core: core);
    final beside = 'c' * 64, target = 'd' * 64;
    void frame(int rev) => core.out.add(
      Snapshot(
        rev: rev,
        online: true,
        networkId: 'a' * 64,
        localEndpoint: 'b' * 64,
        extensions: {
          'native_channels': true,
          'chat_windows': true,
          'timeline_bounds': {
            target: {'arrival': rev, 'limit': 200},
          },
          'alerts': {
            'rings': rev,
            'chats': [if (rev == 2) _alert(2, chat: target)],
          },
        },
        chats: [
          generalChannel,
          Chat(id: beside, name: 'Music', kind: 'channel'),
          Chat(
            id: target,
            name: 'Design',
            kind: 'channel',
            unread: rev == 2 ? 1 : 0,
          ),
        ],
        rows: [
          if (rev == 2)
            Row(
              chat: target,
              author: 'Mira',
              id: 'item-2',
              eventId: 'item-2',
              place: 'position',
              text: 'Fresh words',
              status: 'sent',
            ),
        ],
      ),
    );
    frame(1);
    await tester.pumpAndSettle();
    store.dispatch(const SelectChat('#general'));
    store.dispatch(SelectChat(beside, beside: true));
    Object? looking() => core.asked('looking').last.$1.args['chats'];
    expect(looking(), unorderedEquals(['#general', beside]));
    store.dispatch(const OpenSettings());
    expect(looking(), isEmpty);
    store.dispatch(const Escape());
    store.dispatch(const DrawerChanged(true));
    expect(looking(), isEmpty);
    store.dispatch(const DrawerChanged(false));
    tester.binding.handleAppLifecycleStateChanged(AppLifecycleState.inactive);
    addTearDown(
      () => tester.binding.handleAppLifecycleStateChanged(
        AppLifecycleState.resumed,
      ),
    );
    expect(looking(), isEmpty);
    frame(2);
    expect(await desk.open(_id(desk.shows.single)), true);
    await tester.pumpAndSettle();
    expect(store.state.activeChat, target);
    expect(core.asked('displayed'), isEmpty);
    tester.binding.handleAppLifecycleStateChanged(AppLifecycleState.resumed);
    expect(looking(), contains(target));
    expect(core.asked('displayed'), isEmpty);
    await tester.pumpAndSettle();
    expect(core.asked('displayed').single.$1.args, {
      'chat': target,
      'at': 'position',
      'arrival': 2,
    });
  }, variant: mac);

  testWidgets('held choices and a refused exit consume intervening frames', (
    tester,
  ) async {
    final desk = _Desktop(tester);
    final core = _Saving();
    final store = await pumpApp(tester, core: core);
    _frame(core, 1, [_alert(1)]);
    await tester.pump();
    expect(desk.shows, isEmpty);
    core.choices.complete(utf8.encode('{"messageText":false}'));
    await tester.pumpAndSettle();
    expect(desk.shows, isEmpty);
    final pending = Completer<bool>();
    desk.hold = pending;
    _frame(core, 2, [_alert(2)]);
    expect(desk.shows.single['body'], 'New message');
    final close = leaveChats(
      store,
      'Switch',
      () => fail('Switch after a refused save'),
      restart: 'Restart',
    );
    await tester.pump();
    expect(desk.closes.single, _id(desk.shows.single));
    expect(desk.calls.last, 'detach');
    _frame(core, 3, [_alert(3)]);
    core.saved.complete(false);
    await close;
    await tester.pumpAndSettle();
    pending.complete(false);
    _frame(core, 3, [_alert(3, text: 'edited')]);
    expect(desk.shows, hasLength(1));
    _frame(core, 4, [_alert(4)]);
    expect(desk.shows, hasLength(2));
    expect(desk.shows.last['ring'], true);
    expect(desk.shows.last['body'], 'New message');
  }, variant: mac);
}
