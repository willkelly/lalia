import 'dart:async';

import 'package:flutter/gestures.dart' show kDoubleTapTimeout;
import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:lalia/core/core.dart';
import 'package:lalia/core/player_device.dart';
import 'package:lalia/core/protocol.dart';
import 'package:lalia/core/talk_portal.dart';
import 'package:lalia/core/voice.dart';
import 'package:lalia/ui/app.dart';
import 'package:lalia/ui/desktop_media.dart';
import 'package:lalia/ui/film_view.dart';
import 'package:lalia/ui/media_controls.dart'
    show FullscreenMic, showFullscreen;
import 'package:lalia/ui/model.dart';
import 'package:lalia/ui/share.dart';
import 'package:lalia/ui/store.dart';
import 'package:lalia/ui/talk_setting.dart';
import 'package:lalia/ui/talk_status.dart';
import 'package:lalia/ui/theme.dart';

import 'support/app.dart' show byHint, byId;
import 'support/film_player.dart';
import 'support/fonts.dart';
import 'support/voice.dart';
import 'support/voice_model.dart';

const _choice = (key: 19, trigger: 'Press F19');
const _off = 'Turn off for this call';

class _Desktop implements TalkPortal {
  final _events = StreamController<TalkPortalEvent>.broadcast(sync: true);
  final requests =
      <
        ({
          int key,
          int id,
          String? saved,
          bool configure,
          Completer<TalkAssignment> reply,
        })
      >[];
  final released = <int>[];
  int get id => requests.last.id;

  @override
  Stream<TalkPortalEvent> get events => _events.stream;

  @override
  Future<TalkAssignment> bind({
    required int generation,
    required int functionKey,
    String? restoreTrigger,
    bool configure = false,
  }) {
    final reply = Completer<TalkAssignment>();
    requests.add((
      key: functionKey,
      id: generation,
      saved: restoreTrigger,
      configure: configure,
      reply: reply,
    ));
    return reply.future;
  }

  @override
  Future<void> unbind(int generation) async => released.add(generation);

  void say(
    TalkPortalKind kind, {
    int? generation,
    int us = 0,
    String? reason,
    int? changedKey,
  }) {
    _events.add(
      TalkPortalEvent(
        generation: generation ?? id,
        kind: kind,
        monotonicMicros: us,
        reason: reason,
        changedKey: changedKey,
      ),
    );
  }
}

class _Computer extends StagedVoice implements DraftStore {
  List<int>? saved;
  bool refuseHush = false;
  bool full = false;
  int writes = 0;
  Completer<void>? writing;

  @override
  Future<List<SavedDraft>> loadDrafts() async => [];
  @override
  Future<void> saveDrafts(String chat, List<SavedDraft> drafts) async {}
  @override
  Future<bool> settled([Future<void> Function()? last]) async {
    await last?.call();
    return true;
  }

  @override
  Future<List<int>?> loadSettings() async => saved;
  @override
  Future<void> saveSettings(List<int> settings, {required bool keepOld}) async {
    writes++;
    await writing?.future;
    if (full) throw StateError('full');
    saved = settings;
  }

  @override
  void doVoice(VoiceDeed deed) {
    super.doVoice(deed);
    if (refuseHush && deed is Hush) throw StateError('stop not delivered');
  }
}

void main() {
  final chat = generalChannel.id;
  late _Desktop desktop;
  late _Computer core;
  late FilmRunner runner;
  late Store store;

  // Wait for the store's settings queue, then verify it detached from
  // every stream. The fakes have no asynchronous cleanup of their own.
  void closeCore(StagedVoice peer) {
    expect(peer.out.hasListener, isFalse);
    expect(peer.told.hasListener, isFalse);
    unawaited(peer.close());
    unawaited(peer.told.close());
  }

  void desktopTest(String name, WidgetTesterCallback body) {
    testWidgets(name, (tester) async {
      desktop = _Desktop();
      core = _Computer();
      runner = FilmRunner();
      store = Store(
        core,
        clientId: 'talk',
        talkPortal: desktop,
        player: runner,
      );
      try {
        core.out.add(network({chat: 'General'}));
        await tester.pump();
        await store.flushChannelPreferences();
        await body(tester);
      } finally {
        await store.close();
        closeCore(core);
        expect(desktop._events.hasListener, isFalse);
        unawaited(desktop._events.close());
      }
    }, variant: TargetPlatformVariant.only(TargetPlatform.linux));
  }

  Future<void> join(WidgetTester tester, {bool grant = true}) async {
    expect(
      await store.saveTalkChoice(store.state.channelScope, _choice),
      isTrue,
    );
    expect(desktop.requests, isEmpty);
    core.told.add(inVoice(chat));
    expect(desktop.requests.single.saved, _choice.trigger);
    if (grant) {
      desktop.requests.single.reply.complete(_choice);
      await tester.pump();
      expect(store.state.globalTalk, isTrue);
    }
  }

  const menu = MethodChannel('lalia/app_menu');

  testWidgets('the Linux channel reserves configuration for explicit changes', (
    tester,
  ) async {
    const channel = MethodChannel('org.lalia.lalia/talk_portal');
    final messenger = tester.binding.defaultBinaryMessenger;
    final calls = <MethodCall>[];
    final grant = Completer<List<Object>>();
    messenger.setMockMethodCallHandler(channel, (call) async {
      calls.add(call);
      return call.method == 'configure' ? grant.future : null;
    });
    addTearDown(() => messenger.setMockMethodCallHandler(channel, null));
    final portal = LinuxTalkPortal.instance;
    final events = <TalkPortalEvent>[];
    final subscription = portal.events.listen(events.add);
    addTearDown(subscription.cancel);
    final choice = portal.bind(generation: 1, functionKey: 9, configure: true);
    await tester.pump();
    expect(calls.single.method, 'configure');
    expect(calls.single.arguments, [1, 9, null]);
    for (final id in [0, 1]) {
      await messenger.handlePlatformMessage(
        channel.name,
        channel.codec.encodeMethodCall(
          MethodCall('choosing', [id, 1, null, 9]),
        ),
        (_) {},
      );
    }
    expect(events.single.kind, TalkPortalKind.choosing);
    expect(events.single.changedKey, 9);
    grant.complete([19, 'Press F19']);
    expect(await choice, _choice);
    await portal.unbind(1);
    expect(calls.last.method, 'unbind');
    await expectLater(
      portal.bind(
        generation: 2,
        functionKey: 19,
        restoreTrigger: _choice.trigger,
        configure: true,
      ),
      throwsA(isA<TalkPortalException>()),
    );
    expect(calls, hasLength(2));
  });

  desktopTest('a desktop change needs its own silent hold, save and restore', (
    tester,
  ) async {
    await join(tester);
    final before = core.writes;
    final call = desktop.id;
    store.talk.choose();
    expect(desktop.released, [call]);
    expect(desktop.requests.last.configure, isTrue);
    expect(desktop.requests.last.saved, isNull);
    desktop.say(TalkPortalKind.choosing, changedKey: 19);
    desktop.say(TalkPortalKind.down);
    const changed = (key: 9, trigger: 'Press F9');
    desktop.requests.last.reply.complete(changed);
    await tester.pump(const Duration(seconds: 1));
    desktop.say(TalkPortalKind.up, us: 1000000);
    expect(core.writes, before);
    expect(store.state.globalTalk, isFalse);
    desktop.say(TalkPortalKind.down);
    await tester.pump(const Duration(milliseconds: 600));
    desktop.say(TalkPortalKind.up, us: 599999);
    expect(core.writes, before);
    desktop.say(TalkPortalKind.down);
    await tester.pump(const Duration(milliseconds: 600));
    expect(store.talk.held, isTrue);
    desktop.say(TalkPortalKind.up, us: 600000);
    await store.flushChannelPreferences();
    await tester.pump();
    expect(core.done, isEmpty);
    expect(core.writes, before + 1);
    expect(store.state.channelPrefs.talk, changed);
    expect(desktop.requests.last.configure, isFalse);
    expect(desktop.requests.last.saved, changed.trigger);
    expect(store.state.globalTalk, isFalse);
    desktop.requests.last.reply.complete(changed);
    await tester.pump();
    expect(store.state.globalTalk, isTrue);
    store.dispatch(const VoiceEnded());
    core.told.add(inVoice(chat, join: 2));
    expect(desktop.requests.last.saved, changed.trigger);
    expect(desktop.requests.last.configure, isFalse);
  });

  for (final saved in [false, true]) {
    desktopTest('local choice survives a different grant (saved: $saved)', (
      tester,
    ) async {
      if (saved) {
        await join(tester);
        store.talk.choose();
      } else {
        core.told.add(inVoice(chat));
        expect(store.state.talkLabel, 'F9');
        store.talk
          ..choose()
          ..select(19)
          ..testKey();
      }
      final request = desktop.requests.last;
      expect(request.configure, saved);
      expect(request.key, 19);
      request.reply.complete((key: 9, trigger: 'Press F9'));
      await tester.pump();
      expect(store.talk.assignment?.key, 9);
      store.talk.saveLocal();
      await store.flushChannelPreferences();
      await tester.pump();
      expect(store.state.channelPrefs.talk, (key: 19, trigger: null));
      expect(desktop.released.last, request.id);
      expect(store.state.globalTalk, isFalse);
      expect(core.done, isEmpty);
    });
  }

  desktopTest('local choice stays available after a second change', (
    tester,
  ) async {
    await join(tester);
    store.talk.choose();
    desktop.requests.last.reply.complete(_choice);
    await tester.pump();
    desktop.say(TalkPortalKind.lost, reason: 'changed', changedKey: 9);
    expect(store.talk.canReopen, isTrue);
    expect(
      store.talk.setupProblem,
      'Your desktop now uses F9. Press Change key to test it.',
    );
    expect(store.state.globalTalk, isFalse);
    expect(core.done, isEmpty);
  });

  desktopTest('cancel and desktop errors preserve the saved shortcut', (
    tester,
  ) async {
    await join(tester);
    final saved = core.saved;
    for (final reason in [
      'silent',
      'register',
      'unavailable',
      'denied',
      'unsupported',
      'unsupportedGnome',
      'configureFailed',
      'unassigned',
      'bindFailed',
      'changed',
    ]) {
      store.talk.choose();
      final request = desktop.requests.last;
      expect(request.configure, isTrue);
      if (reason == 'silent') {
        desktop.say(TalkPortalKind.choosing, changedKey: 19);
      } else {
        request.reply.completeError(TalkPortalException(reason));
        await tester.pump();
        expect(
          store.talk.canReopen,
          const {
            'configureFailed',
            'unassigned',
            'bindFailed',
            'changed',
          }.contains(reason),
        );
        expect(store.talk.setupProblem, isNotEmpty);
        expect(
          store.talk.setupProblem!.contains('GNOME Settings'),
          reason == 'unsupportedGnome',
        );
        if (reason == 'unassigned') {
          expect(
            store.talk.setupProblem,
            'Your desktop didn’t assign a key. Choose another one.',
          );
        }
      }
      expect(store.state.choosingTalk, isTrue);
      store.talk.cancel();
      expect(desktop.requests.last.saved, _choice.trigger);
      expect(desktop.requests.last.configure, isFalse);
      if (reason == 'silent') request.reply.complete(_choice);
      desktop.requests.last.reply.complete(_choice);
      await tester.pump();
      expect(core.saved, saved);
      expect(store.state.globalTalk, isTrue);
      expect(core.done, isEmpty);
    }
  });

  desktopTest('losing the shortcut or a failed save ends a silent change', (
    tester,
  ) async {
    await join(tester);
    final saved = core.saved;
    for (final reason in ['locked', 'sleep', 'full']) {
      store.talk.choose();
      desktop.requests.last.reply.complete((key: 9, trigger: 'Press F9'));
      await tester.pump();
      desktop.say(TalkPortalKind.down);
      await tester.pump(const Duration(seconds: 1));
      if (reason == 'full') {
        core.full = true;
      } else {
        desktop.say(TalkPortalKind.lost, reason: reason);
      }
      desktop.say(TalkPortalKind.up, us: 1000000);
      await store.flushChannelPreferences();
      await tester.pump();
      expect(store.state.choosingTalk, isFalse);
      expect(store.state.globalTalk, isFalse);
      expect(store.talk.setupProblem, isNotEmpty);
      expect(store.state.channelPrefs.talk, _choice);
      expect(core.saved, saved);
      expect(core.done, isEmpty);
    }
  });

  for (final width in [1100, 320]) {
    desktopTest('talk setup in Voice settings at $width', (tester) async {
      await tester.runAsync(loadBundledFonts);
      tester.view.devicePixelRatio = 1;
      tester.view.physicalSize = Size(
        width.toDouble(),
        width == 320 ? 480 : 760,
      );
      addTearDown(tester.view.reset);
      var added = 0;
      tester.binding.defaultBinaryMessenger.setMockMethodCallHandler(menu, (
        call,
      ) async {
        if (call.method == 'setEnabled') {
          expect(call.arguments, isTrue);
          added++;
        }
        return added == 0 ? 'absent' : 'installed';
      });
      core.told.add(inVoice(chat));
      await tester.pumpWidget(LaliaApp(store: store));
      await tester.pumpAndSettle();
      await tester.tap(byHint('Voice settings'));
      await tester.pumpAndSettle();

      Future<void> show(String state, String words) async {
        await tester.pumpAndSettle();
        expect(find.text(words).hitTestable(), findsOne);
        await tester.runAsync(() => picture(tester, 'talk-$state-$width'));
      }

      const use = 'Use in other apps';
      await show('local', 'Works only while Lalia is in front.');
      expect(find.textContaining('F9 can open your microphone'), findsOne);
      expect(find.text(use).hitTestable(), findsOne);
      expect(find.textContaining('For a mouse button'), findsNothing);
      expect(find.text('This also adds Lalia to your app menu.'), findsOne);
      expect(added, 0);
      await tester.tap(find.text(use));
      await tester.pumpAndSettle();
      expect(added, 1);
      expect(desktop.requests.single.key, 9);
      expect(desktop.requests.single.configure, isFalse);
      const grant = (key: 9, trigger: 'Press F9');
      desktop.requests.single.reply.complete(grant);
      await show('ready', 'Now hold F9 for a moment.');
      expect(find.text('Nobody hears this.'), findsOne);
      desktop.say(TalkPortalKind.down);
      await tester.pump(const Duration(milliseconds: 650));
      expect(find.text('Good, let go.'), findsOne);
      desktop.say(TalkPortalKind.up, us: 650000);
      await store.flushChannelPreferences();
      await tester.pumpAndSettle();
      expect(store.state.channelPrefs.talk, grant);
      expect(desktop.requests.last.saved, grant.trigger);
      expect(find.text('F9 works in other apps too.'), findsNothing);
      desktop.requests.last.reply.complete(grant);
      await show('saved', 'F9 works in other apps too.');
      expect(core.done, isEmpty);
      expect(find.text(_off), findsOne);
      expect(find.text('Use in Lalia only'), findsNothing);
      await tester.tap(find.text('Change key'));
      await tester.pumpAndSettle();
      final first = desktop.requests.last;
      expect(first.configure, isTrue);
      expect(first.saved, isNull);
      expect(first.key, 9);
      expect(find.text('Saved key: F9.'), findsOne);
      expect(find.byType(DropdownButton<int>), findsNothing);
      void window(AppLifecycleState state) =>
          tester.binding.handleAppLifecycleStateChanged(state);
      addTearDown(() => window(AppLifecycleState.resumed));
      window(AppLifecycleState.inactive);
      desktop.say(TalkPortalKind.choosing, changedKey: 9);
      await tester.pumpAndSettle();
      expect(store.state.windowFocused, isFalse);
      expect(find.text('Desktop key: F9.'), findsOne);
      expect(
        find.text('Choose the key in your desktop’s window.').hitTestable(),
        findsOne,
      );
      expect(find.textContaining('GNOME Settings'), findsNothing);
      expect(store.state.choosingTalk, isTrue);
      expect(store.state.globalTalk, isFalse);
      window(AppLifecycleState.resumed);
      await tester.pumpAndSettle();
      expect(store.state.windowFocused, isTrue);
      await tester.ensureVisible(find.text('Open again'));
      await tester.pumpAndSettle();
      await tester.tap(find.text('Open again'));
      await tester.pumpAndSettle();
      expect(desktop.released.last, first.id);
      expect(desktop.requests.last.configure, isTrue);
      expect(desktop.id, greaterThan(first.id));
      first.reply.complete(_choice);
      desktop.say(
        TalkPortalKind.choosing,
        generation: first.id,
        changedKey: 19,
      );
      await tester.pump();
      expect(store.talk.assignment, isNull);
      expect(store.talk.desktopKey, isNull);
      desktop.say(TalkPortalKind.choosing, changedKey: 9);
      desktop.requests.last.reply.complete(_choice);
      await tester.pumpAndSettle();
      expect(find.text('Now hold F19 for a moment.').hitTestable(), findsOne);
      expect(
        find.text('If the key doesn’t work, choose another one.'),
        findsOne,
      );
      expect(store.state.channelPrefs.talk, grant);
      await tester.ensureVisible(find.text('Change key'));
      await tester.pumpAndSettle();
      await tester.tap(find.text('Change key'));
      await tester.pumpAndSettle();
      expect(desktop.requests.last.configure, isTrue);
      await tester.ensureVisible(find.text('Use in Lalia only'));
      await tester.pumpAndSettle();
      await tester.tap(find.text('Use in Lalia only'));
      await store.flushChannelPreferences();
      await tester.pumpAndSettle();
      await tester.tap(find.text(use));
      desktop.requests.last.reply.completeError(
        const TalkPortalException('denied'),
      );
      await show('failure', 'The desktop did not allow that shortcut.');
      expect(find.text(use).hitTestable(), findsOne);
      expect(find.byType(DropdownButton<int>), findsNothing);
      expect(find.text('Works only while Lalia is in front.'), findsOne);
      expect(store.state.choosingTalk, isFalse);
      store.dispatch(const HoldTalk.key('F9'));
      store.dispatch(const LetGo('F9'));
      expect(core.done, [isA<Talk>(), isA<Hush>()]);
      expect(added, 1);
      expect(store.state.globalTalk, isFalse);
      expect(store.state.channelPrefs.talk.trigger, isNull);
      await tester.pumpWidget(const SizedBox());
    });
  }

  desktopTest('setup tests a sustained press and a release without talking', (
    tester,
  ) async {
    core.told.add(inVoice(chat));
    tester.binding.defaultBinaryMessenger.setMockMethodCallHandler(
      menu,
      (_) async => 'installed',
    );
    await tester.pumpWidget(
      MaterialApp(
        home: Scaffold(
          body: SingleChildScrollView(
            child: ListenableBuilder(
              listenable: store,
              builder: (_, _) => TalkSetting(store),
            ),
          ),
        ),
      ),
    );
    await tester.tap(find.text('Change key'));
    await tester.pumpAndSettle();
    expect(find.text('Mic off'), findsNothing);
    expect(find.text('Add Lalia to the app menu first.'), findsNothing);
    await tester.tap(find.byType(DropdownButton<int>));
    await tester.pumpAndSettle();
    await tester.ensureVisible(find.text('F19').last);
    await tester.pumpAndSettle();
    await tester.tap(find.text('F19').last);
    await tester.pumpAndSettle();
    await tester.tap(find.text('Use in other apps'));
    expect(desktop.requests.single.key, 19);
    expect(desktop.requests.single.saved, isNull);
    desktop.say(TalkPortalKind.down);
    desktop.requests.single.reply.complete(_choice);
    await tester.pump(const Duration(seconds: 1));
    expect(find.text('Now hold F19 for a moment.'), findsOneWidget);
    desktop.say(TalkPortalKind.up, us: 1000000);
    expect(store.talk.saving, isFalse);
    store.dispatch(const HoldTalk.key('local'));
    store.dispatch(const HoldTalk(7));
    desktop.say(TalkPortalKind.down);
    await tester.pump(const Duration(seconds: 1));
    expect(find.text('Good, let go.'), findsOneWidget);
    desktop.say(TalkPortalKind.up, us: 3000);
    await tester.pump();
    expect(
      find.text('Hold the key a little longer, then release it.'),
      findsOne,
    );
    expect(store.state.channelPrefs.talk, initialTalkChoice);
    desktop.say(TalkPortalKind.down);
    await tester.pump(const Duration(seconds: 1));
    desktop.say(TalkPortalKind.up, us: 1000000);
    expect(store.talk.saving, isTrue);
    expect(core.done, isEmpty);
    await store.flushChannelPreferences();
    await tester.pumpAndSettle();
    expect(store.state.channelPrefs.talk, _choice);
    expect(core.saved, isNotEmpty);
    expect(desktop.released, [desktop.requests.first.id]);
    expect(desktop.requests.last.saved, _choice.trigger);
    expect(desktop.requests, hasLength(2));
    expect(core.done, isEmpty);
    desktop.requests.last.reply.complete(_choice);
    await tester.pumpAndSettle();
    expect(find.text('F19 works in other apps too.'), findsOneWidget);
    final saved = core.saved;
    await tester.tap(find.text('Change key'));
    await tester.pumpAndSettle();
    expect(desktop.requests, hasLength(3));
    expect(desktop.requests.last.configure, isTrue);
    await tester.tap(find.text('Use in Lalia only'));
    await store.flushChannelPreferences();
    await tester.pumpAndSettle();
    expect(desktop.released.last, desktop.id);
    expect(store.state.channelPrefs.talk, (key: 19, trigger: null));
    expect(core.saved, isNot(equals(saved)));
    store.dispatch(const VoiceEnded());
    core.told.add(inVoice(chat));
    expect(desktop.requests, hasLength(3));
    expect(store.state.globalTalk, isFalse);
  });

  desktopTest('a chat error retires the shortcut but voice can continue', (
    tester,
  ) async {
    await join(tester);
    desktop.say(TalkPortalKind.down);
    store.dispatch(const CoreStopped('Chat stopped'));
    expect(desktop.released, [desktop.id]);
    expect(core.done, [isA<Talk>(), isA<Hush>()]);
    expect(store.state.globalTalk, isFalse);
    desktop.say(TalkPortalKind.down);
    store.dispatch(const HoldTalk.key('F19'));
    expect(core.done.whereType<Talk>().last.press.source, HoldSource.key);
    store.dispatch(const VoiceEnded());
    expect(core.done, [isA<Talk>(), isA<Hush>(), isA<Talk>(), isA<Hush>()]);
    store.dispatch(const HoldTalk.key('F19'));
    expect(core.done, hasLength(4));
  });

  desktopTest('the button keeps working across a chat error', (tester) async {
    await join(tester);
    store.dispatch(const HoldTalk(7));
    store.dispatch(const CoreStopped('Chat stopped'));
    expect(desktop.released, [desktop.id]);
    expect(core.done, [isA<Talk>()]);
    store.dispatch(const LetGo(7));
    expect(core.done.whereType<Hush>().single.press.source, HoldSource.button);
  });

  desktopTest('choosing Hold again ends the press but keeps the key', (
    tester,
  ) async {
    await join(tester);
    desktop.say(TalkPortalKind.down);
    store.dispatch(const DoVoice(ChooseWay(VoiceWayDto.hold)));
    desktop.say(TalkPortalKind.down);
    desktop.say(TalkPortalKind.up);
    expect(core.done, [isA<Talk>(), isA<Hush>(), isA<ChooseWay>()]);
    final first = core.done.whereType<Talk>().single.press;
    expect(core.done.whereType<Hush>().single.press, same(first));
    expect(store.state.talking, isNull);
    expect(store.state.globalTalk, isTrue);
    expect(desktop.requests, hasLength(1));
    desktop.say(TalkPortalKind.down);
    expect(core.done.last, isA<Talk>());
    expect(core.done.whereType<Talk>().last.press, isNot(same(first)));
    desktop.say(TalkPortalKind.up);
  });

  desktopTest('speak and Hold can share a single answer', (tester) async {
    await join(tester);
    final old = desktop.id;
    desktop.say(TalkPortalKind.down);
    store.dispatch(const DoVoice(ChooseWay(VoiceWayDto.speak)));
    store.dispatch(const DoVoice(ChooseWay(VoiceWayDto.hold)));
    core.told.add(inVoice(chat));
    expect(desktop.released, [old]);
    expect(desktop.requests, hasLength(2));
    expect(desktop.requests.last.saved, _choice.trigger);
    desktop.requests.last.reply.complete(_choice);
    await tester.pump();
    expect(store.state.globalTalk, isTrue);
    desktop.say(TalkPortalKind.down, generation: old);
    expect(core.done, [
      isA<Talk>(),
      isA<Hush>(),
      isA<ChooseWay>(),
      isA<ChooseWay>(),
    ]);
    desktop.say(TalkPortalKind.down);
    desktop.say(TalkPortalKind.up, generation: old);
    expect(core.done.last, isA<Talk>());
    desktop.say(TalkPortalKind.up);
    expect(core.done.last, isA<Hush>());
  });

  desktopTest('changing mode retires even an unanswered request', (
    tester,
  ) async {
    await join(tester, grant: false);
    store.dispatch(const DoVoice(ChooseWay(VoiceWayDto.speak)));
    expect(desktop.released, [desktop.id]);
    desktop.requests.single.reply.complete(_choice);
    await tester.pump();
    desktop.say(TalkPortalKind.down);
    expect(core.done, [isA<ChooseWay>()]);
    expect(store.state.globalTalk, isFalse);
  });

  desktopTest('a late save cannot arm a call that has ended', (tester) async {
    await join(tester);
    store.talk.choose();
    expect(desktop.requests.last.configure, isTrue);
    desktop.requests.last.reply.complete((key: 8, trigger: 'Press F8'));
    await tester.pumpAndSettle();
    expect(store.talk.assignment, (key: 8, trigger: 'Press F8'));
    desktop.say(TalkPortalKind.down);
    await tester.pump(const Duration(seconds: 1));
    final writing = core.writing = Completer<void>();
    desktop.say(TalkPortalKind.up, us: 1000000);
    expect(store.talk.saving, isTrue);
    await tester.pump();
    writing.complete();
    store.talk.cancel();
    store.dispatch(const VoiceEnded());
    await store.flushChannelPreferences();
    await tester.pump();
    expect(desktop.released, desktop.requests.map((r) => r.id));
    expect(desktop.requests, hasLength(2));
    expect(store.state.globalTalk, isFalse);
    expect(core.done, isEmpty);
    core.told.add(inVoice(chat));
    expect(desktop.requests.last.saved, 'Press F8');
    expect(desktop.requests, hasLength(3));
  });

  desktopTest(
    'late grants, lost sessions and rejoining never transfer a press',
    (tester) async {
      await join(tester, grant: false);
      final old = desktop.id;
      store.dispatch(const DoVoice(LeaveVoice()));
      expect(desktop.released, [old]);
      core.told.add(inVoice(chat));
      expect(desktop.requests, hasLength(1));
      store.dispatch(const VoiceEnded());
      core.told.add(inVoice(chat));
      expect(desktop.id, greaterThan(old));
      expect(desktop.requests.last.saved, _choice.trigger);
      desktop.requests.first.reply.complete(_choice);
      await tester.pump();
      expect(store.state.globalTalk, isFalse);
      desktop.requests.last.reply.complete(_choice);
      await tester.pump();
      desktop.say(TalkPortalKind.down, generation: old);
      store.dispatch(const HoldTalk.key('F19'));
      expect(core.done, [isA<LeaveVoice>()]);
      desktop.say(TalkPortalKind.down, us: 123);
      store.dispatch(const WindowFocusChanged(false));
      desktop.say(TalkPortalKind.up, generation: old);
      final down = core.done.whereType<Talk>().single;
      expect(down.downUs, 123);
      expect(core.done.whereType<Hush>(), isEmpty);
      desktop.say(TalkPortalKind.lost, reason: 'locked');
      expect(core.done.whereType<Hush>().single.press, same(down.press));
      expect(desktop.released.last, desktop.id);
      core.told.add(inVoice(chat));
      expect(desktop.requests, hasLength(2));
      expect(store.state.globalTalk, isFalse);
      expect(store.state.channelPrefs.talk, _choice);
      store.dispatch(const WindowFocusChanged(true));
      store.dispatch(const HoldTalk.key('F19'));
      expect(core.done.whereType<Talk>().last.press.source, HoldSource.key);
    },
  );

  for (final reason in [
    'lost',
    'closed',
    'register',
    'unavailable',
    'locked',
    'sleep',
    'denied',
    'unassigned',
    'bindFailed',
    'layout',
    'changed',
  ]) {
    desktopTest('restoring the saved key after $reason', (tester) async {
      const retest = {'denied', 'layout', 'changed', 'unassigned'};
      final keep = !retest.contains(reason);
      final refused = const {
        'register',
        'unavailable',
        'denied',
        'unassigned',
        'bindFailed',
      }.contains(reason);
      await join(tester, grant: !refused);
      final saved = core.saved;
      if (refused) {
        final error = TalkPortalException(reason);
        desktop.requests.single.reply.completeError(error);
      } else {
        desktop.say(TalkPortalKind.down);
        desktop.say(TalkPortalKind.lost, reason: reason);
        expect(core.done, [isA<Talk>(), isA<Hush>()]);
      }
      await tester.pump();
      await store.flushChannelPreferences();
      core.told.add(inVoice(chat));
      expect(desktop.requests, hasLength(1));
      expect(store.state.globalTalk, isFalse);
      expect(store.talk.problem, isNotEmpty);
      final trigger = store.state.channelPrefs.talk.trigger;
      expect(trigger, keep ? _choice.trigger : null);
      expect(core.saved, keep ? equals(saved) : isNot(equals(saved)));
      store.dispatch(const VoiceEnded());
      core.told.add(inVoice(chat));
      expect(desktop.requests, hasLength(keep ? 2 : 1));
      if (keep) {
        expect(desktop.requests.last.saved, _choice.trigger);
        desktop.requests.last.reply.complete(_choice);
        await tester.pump();
        expect(store.talk.problem, isNull);
      }
      expect(store.state.globalTalk, keep);
    });
  }

  desktopTest('an assignment change requires another test even on rejoin', (
    tester,
  ) async {
    await join(tester, grant: false);
    desktop.requests.single.reply.complete((key: 19, trigger: 'Changed'));
    await tester.pump();
    expect(store.state.globalTalk, isFalse);
    expect(store.state.channelPrefs.talk.trigger, isNull);
    expect(store.talk.problem, contains('Test it'));
    store.dispatch(const VoiceEnded());
    core.told.add(inVoice(chat));
    expect(desktop.requests, hasLength(1));
    expect(core.done, isEmpty);
  });

  desktopTest('a new desktop key works only after its own hold and release', (
    tester,
  ) async {
    await join(tester, grant: false);
    desktop.requests.single.reply.completeError(
      const TalkPortalException('changed', 8),
    );
    await tester.pump();
    await store.flushChannelPreferences();
    tester.binding.defaultBinaryMessenger.setMockMethodCallHandler(
      menu,
      (_) async => 'installed',
    );
    await tester.pumpWidget(
      MaterialApp(
        home: Scaffold(
          body: SingleChildScrollView(
            child: ListenableBuilder(
              listenable: store,
              builder: (_, _) => Column(
                children: [
                  TalkStatus(store, onlyShortcut: true),
                  TalkSetting(store),
                ],
              ),
            ),
          ),
        ),
      ),
    );
    core.told.add(inVoice(chat, outgoing: VoiceOutgoingDto.stopped));
    await tester.pump();
    final shortcut = find.textContaining('Your desktop now uses F8');
    expect(store.state.mic, MicShown.listening);
    expect(tester.widget<Text>(shortcut).style?.color, Look.standard.text);
    core.told.add(inVoice(chat));
    await tester.pump();
    expect(store.state.mic, MicShown.off);
    expect(store.state.talkLabel, 'F19');
    await tester.tap(find.text('Use in other apps'));
    await tester.pumpAndSettle();
    expect(store.state.dialog, isNull);
    expect(desktop.requests.last.key, 19);
    expect(desktop.requests.last.saved, isNull);
    desktop.requests.last.reply.complete((key: 8, trigger: 'Press F8'));
    await tester.pumpAndSettle();
    expect(store.talk.assignment, (key: 8, trigger: 'Press F8'));
    expect(
      find.text('Your desktop keeps F8 for Lalia. Hold it for a moment.'),
      findsOne,
    );
    expect(desktop.requests, hasLength(2));
    expect(store.state.talkLabel, 'F19');
    desktop.say(TalkPortalKind.down);
    await tester.pump(const Duration(seconds: 1));
    expect(find.text('Good, let go.'), findsOneWidget);
    expect(store.state.globalTalk, isFalse);
    desktop.say(TalkPortalKind.up, us: 1000000);
    await tester.pump();
    expect(core.done, isEmpty);
    await store.flushChannelPreferences();
    await tester.pumpAndSettle();
    expect(desktop.requests.last.saved, 'Press F8');
    desktop.requests.last.reply.complete((key: 8, trigger: 'Press F8'));
    await tester.pump();
    expect(store.state.globalTalk, isTrue);
    expect(store.state.talkLabel, 'F8');
    expect(store.state.channelPrefs.talk, (key: 8, trigger: 'Press F8'));
    expect(core.done, isEmpty);
  });

  desktopTest(
    'a live change to a reserved key stops sending and offers a choice',
    (tester) async {
      await join(tester);
      desktop.say(TalkPortalKind.down);
      desktop.say(TalkPortalKind.lost, reason: 'changed', changedKey: 10);
      await tester.pump();
      expect(core.done, [isA<Talk>(), isA<Hush>()]);
      expect(store.state.globalTalk, isFalse);
      expect(store.talk.problem, 'Lalia uses F10 itself. Choose another key.');
      store.talk.choose();
      expect(store.talk.choosing, isTrue);
      expect(store.talk.key, 19);
      expect(desktop.requests, hasLength(1));
      store.talk.testKey();
      desktop.requests.last.reply.completeError(
        const TalkPortalException('changed', 1),
      );
      await tester.pump();
      expect(
        store.talk.setupProblem,
        'Lalia uses F1 itself. Choose another key.',
      );
      expect(store.state.globalTalk, isFalse);
      expect(desktop.requests.map((r) => r.key), [19, 19]);
    },
  );

  desktopTest('full screen shows the actual mic, deadline and immediate off', (
    tester,
  ) async {
    await tester.runAsync(loadFontsForPictures);
    tester.view.devicePixelRatio = 1;
    addTearDown(tester.view.reset);
    await join(tester);
    store.playFilm(
      'Test',
      (_) async => (
        session: 1,
        id: 1,
        size: 2048,
        drop: () {},
        gone: Completer<void>().future,
        loads: const Stream<FilmLoad>.empty(),
      ),
    );
    await tester.pump();
    final deck = runner.decks.values.single;
    deck.opening.complete(
      const PlayerSurface(
        texture: 7,
        durationMs: filmMs,
        width: 640,
        height: 360,
        audio: 'available',
      ),
    );
    await tester.pump();
    deck.there = true;
    runner.say(deck, PlayerAligned.new);
    runner.say(deck, PlayerPosition.new);
    await tester.pumpWidget(
      MaterialApp(
        home: Builder(
          builder: (context) => TextButton(
            onPressed: () => showFullscreen(
              context,
              FilmView(store, store.film!, place: FilmPlace.fullscreen),
            ),
            child: const Text('Full screen'),
          ),
        ),
      ),
    );
    await tester.tap(find.text('Full screen'));
    await tester.pumpAndSettle();
    final picture = byId('film-picture');
    Future<void> toggle() async {
      await tester.tap(picture);
      await tester.pump(kDoubleTapTimeout);
      await tester.pumpAndSettle();
    }

    for (final size in [const Size(1280, 720), const Size(320, 480)]) {
      tester.view.physicalSize = size;
      await tester.pumpAndSettle();
      expect(tester.getSize(picture), size);
      expect(find.textContaining('also in other apps'), findsOneWidget);
      expect(find.text(_off).hitTestable(), findsOneWidget);
      await tester.pump(filmRest);
      expect(byId('film-position'), findsNothing);
      expect(find.textContaining('also in other apps'), findsNothing);
      expect(find.text(_off), findsNothing);
      expect(find.byIcon(Icons.mic_off_outlined), findsNothing);
      core.told.add(inVoice(chat, outgoing: VoiceOutgoingDto.sending));
      await tester.pump();
      expect(find.byIcon(Icons.mic), findsOneWidget);
      final label = find.bySemanticsLabel('Sending · F19, also in other apps');
      expect(label, findsOneWidget);
      expect(find.textContaining('Sending'), findsNothing);
      expect(tester.getSize(picture), size);
      for (final entry in {
        VoiceOutgoingDto.alone: 'Nobody else here',
        VoiceOutgoingDto.noConnection: 'No connection',
        VoiceOutgoingDto.stopped: 'Sound stopped',
      }.entries) {
        core.told.add(inVoice(chat, outgoing: entry.key));
        await tester.pump();
        final line = find.textContaining('Mic open · ${entry.value}');
        expect(
          tester.widget<Text>(line).style?.color,
          entry.key == VoiceOutgoingDto.alone
              ? Look.standard.text
              : Look.standard.warning,
        );
        expect(find.textContaining('Sending'), findsNothing);
        expect(tester.getSize(picture), size);
      }
      store.dispatch(const VoiceCapture(2));
      await tester.pump();
      expect(find.textContaining('Sound stopped'), findsNothing);
      expect(
        tester.widget<Icon>(find.byIcon(Icons.mic_none)).color,
        Look.standard.text,
      );
      store.dispatch(const VoiceCapture(0));
      core.told.add(inVoice(chat));
      await tester.pump();
      expect(find.byIcon(Icons.mic), findsNothing);
      await toggle();
    }
    core.clock = () => 119000;
    desktop.say(TalkPortalKind.down);
    await tester.pump();
    expect(find.textContaining('Mic off'), findsOneWidget);
    expect(find.textContaining('Sending'), findsNothing);
    store.dispatch(const VoiceCapture(2));
    await tester.pump();
    expect(find.textContaining('Listening, not sending'), findsOneWidget);
    expect(find.textContaining('Sending'), findsNothing);
    store.dispatch(const VoiceCapture(0));
    core.told.add(inVoice(chat, outgoing: VoiceOutgoingDto.sending));
    await tester.pump();
    expect(find.textContaining('Sending'), findsOneWidget);
    await toggle();
    expect(byId('film-position'), findsNothing);
    core.told.add(inVoice(chat));
    await tester.pump(const Duration(seconds: 1));
    expect(find.textContaining('Release and press again'), findsOneWidget);
    desktop.say(TalkPortalKind.down);
    expect(core.done.whereType<Talk>(), hasLength(1));
    desktop.say(TalkPortalKind.up);
    await tester.pump();
    expect(find.textContaining('Release and press again'), findsNothing);
    await toggle();
    desktop.say(TalkPortalKind.down, us: 119000000);
    core.full = true;
    final writes = core.writes;
    await tester.tap(find.text(_off));
    expect(desktop.released, [desktop.id]);
    expect(store.state.globalTalk, isFalse);
    expect(core.done, [isA<Talk>(), isA<Hush>(), isA<Talk>(), isA<Hush>()]);
    await tester.pumpAndSettle();
    expect(find.textContaining('Could not save'), findsNothing);
    expect(core.writes, writes);
    expect(store.state.channelPrefs.talk, _choice);
    expect(find.byType(TalkStatus), findsOneWidget);
    expect(find.textContaining('also in other apps'), findsNothing);
    core.told.add(inVoice(chat));
    expect(desktop.requests, hasLength(1));
    store.dispatch(const VoiceEnded());
    core.told.add(inVoice(chat));
    expect(desktop.requests, hasLength(2));
    expect(desktop.requests.last.saved, _choice.trigger);
    desktop.requests.last.reply.complete(_choice);
    await tester.pump();
    expect(store.state.globalTalk, isTrue);
    expect(store.talk.problem, isNull);
  });

  desktopTest('a large share keeps the talk controls off the picture', (
    tester,
  ) async {
    await join(tester);
    VoiceView sharing(VoiceOutgoingDto? outgoing) => viewOf((
      mine: (
        join: 1,
        place: chat,
        mic: outgoing == null ? Mic.off : Mic.on,
        opening: outgoing == null ? null : 1,
        unheard: null,
        muted: false,
        sound: Sound.running,
        share: null,
        shareSound: null,
      ),
      people: {
        chat: [const Person('Jo', shares: Shares.playing, appVolume: 100)],
      },
      volumes: const {},
      places: const {},
      notice: null,
      way: Way.hold,
      muted: false,
    ), outgoing: outgoing ?? VoiceOutgoingDto.quiet);
    core.told.add(sharing(null));
    await tester.pumpWidget(
      MaterialApp(
        home: Scaffold(
          body: ScreenTiles(
            store: store,
            pictures: core.staged,
            appSound: AppCapture.app,
            height: 400,
            soundMenu: MenuController(),
          ),
        ),
      ),
    );
    await tester.tap(byHint('Large view'));
    await tester.pumpAndSettle();
    final corner = find.byType(FullscreenMic);
    Finder over(Finder what) => find.descendant(of: corner, matching: what);
    expect(corner, findsOneWidget);
    expect(over(find.byType(Text)), findsNothing);
    expect(over(find.byType(Icon)), findsNothing);
    expect(find.text('Stop watching').hitTestable(), findsOneWidget);
    expect(find.text(_off).hitTestable(), findsOneWidget);
    desktop.say(TalkPortalKind.down);
    store.dispatch(const VoiceCapture(1));
    await tester.pump();
    expect(over(find.byIcon(Icons.mic_none)), findsOneWidget);
    expect(over(find.byIcon(Icons.mic)), findsNothing);
    core.told.add(sharing(VoiceOutgoingDto.sending));
    await tester.pump();
    expect(over(find.byIcon(Icons.mic)), findsOneWidget);
    expect(over(find.byType(Text)), findsNothing);
    expect(find.textContaining('also in other apps'), findsOneWidget);
    desktop.say(TalkPortalKind.lost, reason: 'closed');
    store.dispatch(const VoiceCapture(0));
    core.told.add(sharing(null));
    await tester.pump();
    final words = find.textContaining('The desktop shortcut ended');
    expect(over(words), findsOneWidget);
    expect(words, findsOneWidget);
    expect(find.text(_off), findsNothing);
    await tester.tap(find.text('Back to the chat'));
    await tester.pumpAndSettle();
  });

  desktopTest('lost release delivery leaves the call and retires the key', (
    tester,
  ) async {
    await join(tester);
    desktop.say(TalkPortalKind.down);
    core.refuseHush = true;
    desktop.say(TalkPortalKind.up);
    expect(core.done, [isA<Talk>(), isA<Hush>(), isA<LeaveVoice>()]);
    expect(desktop.released, [desktop.id]);
    expect(store.state.globalTalk, isFalse);
  });

  desktopTest('closing Voice settings or the app never waits for a chooser', (
    tester,
  ) async {
    final adding = Completer<String>();
    tester.binding.defaultBinaryMessenger.setMockMethodCallHandler(menu, (
      call,
    ) async {
      if (call.method == 'setEnabled') return adding.future;
      return adding.isCompleted ? 'installed' : 'absent';
    });
    core.told.add(inVoice(chat));
    await tester.pumpWidget(LaliaApp(store: store));
    await tester.pumpAndSettle();
    for (final installing in [true, false]) {
      await tester.tap(byHint('Voice settings'));
      await tester.pumpAndSettle();
      await tester.tap(find.text('Use in other apps'));
      await tester.pumpAndSettle();
      expect(store.talk.requesting, isTrue);
      await tester.sendKeyEvent(LogicalKeyboardKey.escape);
      await tester.pumpAndSettle();
      expect(store.state.choosingTalk, isFalse);
      expect(find.byType(TalkSetting), findsNothing);
      if (installing) {
        adding.complete('installed');
        await tester.pumpAndSettle();
        expect(desktop.requests, isEmpty);
      }
    }
    expect(desktop.released, [desktop.id]);
    await tester.pumpWidget(const SizedBox());
    store.talk
      ..choose()
      ..testKey();
    await store.close();
    expect(desktop.released, desktop.requests.map((r) => r.id));
    for (final request in desktop.requests) {
      request.reply.complete((key: 9, trigger: 'Press F9'));
    }
    await tester.pump();
    expect(core.done, [isA<LeaveVoice>()]);
  });

  desktopTest('only this silent call can finish setting up its key', (
    tester,
  ) async {
    for (final end in ['leave', 'move', 'mode', 'mic', 'full']) {
      core.told.add(inVoice(chat, outgoing: VoiceOutgoingDto.sending));
      final before = desktop.requests.length;
      await store.talk.testKey();
      expect(desktop.requests, hasLength(before));
      core.told.add(inVoice(chat));
      expect(desktop.requests, hasLength(before + 1));
      desktop.requests.last.reply.complete(_choice);
      await tester.pump();
      desktop.say(TalkPortalKind.down);
      await tester.pump(const Duration(seconds: 1));
      switch (end) {
        case 'leave':
          store.dispatch(const DoVoice(LeaveVoice()));
        case 'move':
          core.told.add(inVoice(chat, join: 2));
        case 'mode':
          store.dispatch(const DoVoice(ChooseWay(VoiceWayDto.speak)));
        case 'mic':
          core.told.add(inVoice(chat, outgoing: VoiceOutgoingDto.sending));
        case 'full':
          core.full = true;
      }
      desktop.say(TalkPortalKind.up, us: 1000000);
      await store.flushChannelPreferences();
      await tester.pump();
      if (end == 'full') {
        expect(store.talk.setupProblem, contains('Could not save'));
      }
      expect(desktop.released.last, desktop.id);
      expect(store.state.choosingTalk, isFalse);
      expect(store.state.globalTalk, isFalse);
      expect(store.state.channelPrefs.talk, initialTalkChoice);
      expect(core.done.whereType<Talk>(), isEmpty);
      store.dispatch(const VoiceEnded());
    }
  });

  desktopTest('a failed or foreign menu entry leaves local keys available', (
    tester,
  ) async {
    core.told.add(inVoice(chat));
    for (final result in ['failed', 'conflict']) {
      tester.binding.defaultBinaryMessenger.setMockMethodCallHandler(
        menu,
        (_) async => result,
      );
      await store.talk.testKey(addToMenu: true);
      expect(
        store.talk.setupProblem,
        contains(result == 'failed' ? 'could not add' : 'left it alone'),
      );
      expect(store.state.choosingTalk, isFalse);
      expect(desktop.requests, isEmpty);
    }
    store.talk
      ..choose()
      ..select(8)
      ..saveLocal();
    await store.flushChannelPreferences();
    await tester.pump();
    expect(store.state.channelPrefs.talk, (key: 8, trigger: null));
    expect(desktop.requests, isEmpty);
  });

  desktopTest('no settings storage never requests a desktop shortcut', (
    tester,
  ) async {
    final other = StagedVoice();
    final local = Store(other, clientId: 'local', talkPortal: desktop);
    other.show();
    other.told.add(inVoice(chat));
    local.talk
      ..choose()
      ..testKey();
    expect(local.talk.problem, contains('cannot save'));
    expect(desktop.requests, isEmpty);
    await local.close();
    closeCore(other);
  });
}
