import 'dart:async';

import 'package:flutter/gestures.dart' show kDoubleTapTimeout;
import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:lalia/core/core.dart';
import 'package:lalia/core/player_device.dart';
import 'package:lalia/core/protocol.dart';
import 'package:lalia/core/talk_portal.dart';
import 'package:lalia/core/voice.dart';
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

import 'support/app.dart' show byId;
import 'support/film_player.dart';
import 'support/fonts.dart';
import 'support/voice.dart';
import 'support/voice_model.dart';

const _choice = (key: 19, trigger: 'Press F19');
const _off = 'Turn off for this call';

class _Desktop implements TalkPortal {
  final _events = StreamController<TalkPortalEvent>.broadcast(sync: true);
  final requests =
      <({int key, int id, String? saved, Completer<String> reply})>[];
  final released = <int>[];
  int get id => requests.last.id;

  @override
  Stream<TalkPortalEvent> get events => _events.stream;

  @override
  Future<String> bind({
    required int generation,
    required int functionKey,
    String? restoreTrigger,
  }) {
    final reply = Completer<String>();
    requests.add((
      key: functionKey,
      id: generation,
      saved: restoreTrigger,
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
      desktop.requests.single.reply.complete(_choice.trigger);
      await tester.pump();
      expect(store.state.globalTalk, isTrue);
    }
  }

  desktopTest('setup tests a sustained press and a release without talking', (
    tester,
  ) async {
    core.told.add(inVoice(chat));
    store.dispatch(const OpenSettings());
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
    desktop.requests.single.reply.complete(_choice.trigger);
    await tester.pump(const Duration(seconds: 1));
    expect(find.text('Your desktop gave Lalia: Press F19'), findsOneWidget);
    desktop.say(TalkPortalKind.up, us: 1000000);
    expect(store.talk.confirmed, isFalse);
    store.dispatch(const HoldTalk.key('local'));
    store.dispatch(const HoldTalk(7));
    desktop.say(TalkPortalKind.down);
    await tester.pump(const Duration(seconds: 1));
    expect(find.text('Held. Release the key.'), findsOneWidget);
    desktop.say(TalkPortalKind.up, us: 3000);
    await tester.pump();
    expect(
      tester.widget<FilledButton>(find.byType(FilledButton)).onPressed,
      isNull,
    );
    desktop.say(TalkPortalKind.down);
    await tester.pump(const Duration(seconds: 1));
    desktop.say(TalkPortalKind.up, us: 1000000);
    await tester.pump();
    expect(store.talk.confirmed, isTrue);
    expect(store.state.channelPrefs.talk, initialTalkChoice);
    expect(core.done, isEmpty);
    await tester.tap(find.text('Save'));
    await store.flushChannelPreferences();
    await tester.pumpAndSettle();
    expect(store.state.channelPrefs.talk, _choice);
    expect(core.saved, isNotEmpty);
    expect(desktop.released, [desktop.requests.first.id]);
    expect(desktop.requests.last.saved, _choice.trigger);
    expect(desktop.requests, hasLength(2));
    expect(core.done, isEmpty);
    desktop.requests.last.reply.complete(_choice.trigger);
    await tester.pumpAndSettle();
    expect(find.text('F19, also in other apps during a call'), findsOneWidget);
    final saved = core.saved;
    await tester.tap(find.text('Use in Lalia only'));
    await store.flushChannelPreferences();
    await tester.pumpAndSettle();
    expect(desktop.released.last, desktop.id);
    expect(store.state.channelPrefs.talk, (key: 19, trigger: null));
    expect(core.saved, isNot(equals(saved)));
    store.dispatch(const VoiceEnded());
    core.told.add(inVoice(chat));
    expect(desktop.requests, hasLength(2));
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
    desktop.requests.last.reply.complete(_choice.trigger);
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
    desktop.requests.single.reply.complete(_choice.trigger);
    await tester.pump();
    desktop.say(TalkPortalKind.down);
    expect(core.done, [isA<ChooseWay>()]);
    expect(store.state.globalTalk, isFalse);
  });

  desktopTest('a late save cannot arm a call that has ended', (tester) async {
    await join(tester);
    store.dispatch(const OpenSettings());
    store.talk
      ..choose()
      ..select(8)
      ..testKey();
    desktop.requests.last.reply.complete('Press F8');
    await tester.pump();
    desktop.say(TalkPortalKind.down);
    await tester.pump(const Duration(seconds: 1));
    desktop.say(TalkPortalKind.up, us: 1000000);
    expect(store.talk.confirmed, isTrue);
    final writing = core.writing = Completer<void>();
    final saved = store.talk.save();
    await tester.pump();
    writing.complete();
    store.dispatch(const Escape());
    store.dispatch(const VoiceEnded());
    await saved;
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
      desktop.requests.first.reply.complete(_choice.trigger);
      await tester.pump();
      expect(store.state.globalTalk, isFalse);
      desktop.requests.last.reply.complete(_choice.trigger);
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
    'layout',
    'changed',
  ]) {
    desktopTest('restoring the saved key after $reason', (tester) async {
      const retest = {'denied', 'layout', 'changed'};
      final keep = !retest.contains(reason);
      final refused = {'register', 'unavailable', 'denied'}.contains(reason);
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
        desktop.requests.last.reply.complete(_choice.trigger);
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
    desktop.requests.single.reply.complete('Press F8');
    await tester.pump();
    expect(store.state.globalTalk, isFalse);
    expect(store.state.channelPrefs.talk.trigger, isNull);
    expect(store.talk.problem, contains('changed'));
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
    await tester.pumpWidget(
      MaterialApp(
        home: Scaffold(
          body: SingleChildScrollView(
            child: ListenableBuilder(
              listenable: store,
              builder: (_, _) => store.state.dialog is SettingsDialog
                  ? TalkSetting(store)
                  : TalkStatus(store, onlyShortcut: true),
            ),
          ),
        ),
      ),
    );
    core.told.add(inVoice(chat, outgoing: VoiceOutgoingDto.stopped));
    await tester.pump();
    final shortcut = find.text('Your desktop now uses F8 for this.');
    expect(store.state.mic, MicShown.listening);
    expect(tester.widget<Text>(shortcut).style?.color, Lalia.text);
    core.told.add(inVoice(chat));
    await tester.pump();
    expect(store.state.mic, MicShown.off);
    expect(store.state.talkLabel, 'F19');
    await tester.tap(find.text('Use F8'));
    await tester.pumpAndSettle();
    expect(store.state.dialog, isA<SettingsDialog>());
    expect(desktop.requests.last.key, 8);
    expect(desktop.requests.last.saved, isNull);
    desktop.requests.last.reply.complete('Press F8');
    await tester.pump();
    desktop.say(TalkPortalKind.down);
    await tester.pump(const Duration(seconds: 1));
    expect(find.text('Held. Release the key.'), findsOneWidget);
    expect(
      tester.widget<FilledButton>(find.byType(FilledButton)).onPressed,
      isNull,
    );
    desktop.say(TalkPortalKind.up, us: 1000000);
    await tester.pump();
    expect(core.done, isEmpty);
    await tester.tap(find.text('Save'));
    await store.flushChannelPreferences();
    await tester.pumpAndSettle();
    expect(desktop.requests.last.saved, 'Press F8');
    desktop.requests.last.reply.complete('Press F8');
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
      expect(store.talk.changeAction, 'Change key');
      store.talk.changeKey();
      expect(store.talk.choosing, isTrue);
      expect(store.talk.key, 19);
      expect(desktop.requests, hasLength(1));
      store.talk.testKey();
      desktop.requests.last.reply.completeError(
        const TalkPortalException('changed', 1),
      );
      await tester.pump();
      expect(store.talk.problem, 'Lalia uses F1 itself. Choose another key.');
      expect(store.talk.changeAction, 'Change key');
      expect(desktop.requests.map((r) => r.key), [19, 19]);
    },
  );

  desktopTest('full screen shows the actual mic, deadline and immediate off', (
    tester,
  ) async {
    await loadFontsForPictures();
    tester.view.devicePixelRatio = 1;
    addTearDown(tester.view.reset);
    await join(tester);
    store.playFilm(
      'Test',
      () async => (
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
          entry.key == VoiceOutgoingDto.alone ? Lalia.text : Lalia.warning,
        );
        expect(find.textContaining('Sending'), findsNothing);
        expect(tester.getSize(picture), size);
      }
      store.dispatch(const VoiceCapture(2));
      await tester.pump();
      expect(find.textContaining('Sound stopped'), findsNothing);
      expect(
        tester.widget<Icon>(find.byIcon(Icons.mic_none)).color,
        Lalia.text,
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
    desktop.requests.last.reply.complete(_choice.trigger);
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
    await tester.tap(find.byTooltip('Large view'));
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

  desktopTest('closing Settings or the app never waits for a chooser', (
    tester,
  ) async {
    store.dispatch(const OpenSettings());
    store.talk
      ..choose()
      ..testKey();
    store.dispatch(const Escape());
    expect(desktop.released, [desktop.id]);
    expect(store.state.choosingTalk, isFalse);
    store.dispatch(const OpenSettings());
    store.talk
      ..choose()
      ..testKey();
    await store.close();
    expect(desktop.released, desktop.requests.map((r) => r.id));
    for (final request in desktop.requests) {
      request.reply.complete('Press F9');
    }
    await tester.pump();
    expect(core.done, [isA<LeaveVoice>()]);
  });

  desktopTest('no settings storage never requests a desktop shortcut', (
    tester,
  ) async {
    final other = StagedVoice();
    final local = Store(other, clientId: 'local', talkPortal: desktop);
    other.show();
    local.dispatch(const OpenSettings());
    local.talk
      ..choose()
      ..testKey();
    expect(local.talk.problem, contains('cannot save'));
    expect(desktop.requests, isEmpty);
    await local.close();
    closeCore(other);
  });
}
